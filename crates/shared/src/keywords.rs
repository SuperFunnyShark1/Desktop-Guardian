pub const MIN_KEYWORD_LEN: usize = 2;
pub const MAX_KEYWORD_LEN: usize = 64;

/// Normalizes a keyword/phrase for browser address-bar & title matching.
///
/// Trims outer whitespace, collapses internal whitespace runs, lowercases, and
/// rejects empty strings, control characters, or entries outside `[2, 64]` chars.
pub fn normalize_keyword(raw: &str) -> Result<String, String> {
    if raw.chars().any(char::is_control) {
        return Err("keyword must not contain control characters".to_string());
    }
    let collapsed = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let len = collapsed.chars().count();
    if len < MIN_KEYWORD_LEN {
        return Err(format!(
            "keyword must be at least {MIN_KEYWORD_LEN} characters long"
        ));
    }
    if len > MAX_KEYWORD_LEN {
        return Err(format!(
            "keyword must be at most {MAX_KEYWORD_LEN} characters long"
        ));
    }
    Ok(collapsed)
}

fn is_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// Checks whether `text` contains any keyword on an ASCII word boundary.
///
/// Non-alphanumeric separators (`/`, `.`, `-`, `?`, `=`, `&`, whitespace) act
/// as boundaries, so `"sex"` matches `sex.com`, `?q=sex`, and `best-sex-tips`,
/// without false-positiving on `"Sussex"` or `"Essex"`.
pub fn match_keyword<'a>(text: &str, keywords: &'a [String]) -> Option<&'a str> {
    if text.is_empty() || keywords.is_empty() {
        return None;
    }

    let haystack = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let hb = haystack.as_bytes();

    for kw in keywords {
        let needle = kw.to_lowercase();
        let nb = needle.as_bytes();
        if nb.is_empty() || nb.len() > hb.len() {
            continue;
        }

        let mut offset = 0usize;
        while let Some(rel) = haystack[offset..].find(&needle) {
            let start = offset + rel;
            let end = start + nb.len();

            let left_ok = start == 0 || !is_word_char(hb[start - 1]);
            let right_ok = end == hb.len() || !is_word_char(hb[end]);
            if left_ok && right_ok {
                return Some(kw.as_str());
            }

            // Advance by at least one valid UTF-8 char boundary.
            let next_char_len = haystack[start..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
            offset = start + next_char_len;
            if offset >= haystack.len() {
                break;
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_validates_keywords() {
        assert_eq!(normalize_keyword("  Adult   Video  ").unwrap(), "adult video");
        assert_eq!(normalize_keyword("TestWord").unwrap(), "testword");
        assert!(normalize_keyword("").is_err());
        assert!(normalize_keyword("a").is_err());
        assert!(normalize_keyword("bad\nword").is_err());
        assert!(normalize_keyword(&"x".repeat(65)).is_err());
    }

    #[test]
    fn matches_on_word_boundaries_without_false_positives() {
        let keywords = vec![
            "sex".to_string(),
            "decoyword".to_string(),
            "adult video".to_string(),
        ];

        assert_eq!(match_keyword("https://www.sex.com/home", &keywords), Some("sex"));
        assert_eq!(match_keyword("https://search.example/?q=sex&safe=off", &keywords), Some("sex"));
        assert_eq!(match_keyword("best-sex-tips", &keywords), Some("sex"));
        assert_eq!(match_keyword("Sussex County weather", &keywords), None);
        assert_eq!(match_keyword("Essex University portal", &keywords), None);
        assert_eq!(match_keyword("Look up   ADULT   video  now", &keywords), Some("adult video"));
        assert_eq!(match_keyword("decoyword - Google Search", &keywords), Some("decoyword"));
        assert_eq!(match_keyword("completely normal page", &keywords), None);
    }
}
