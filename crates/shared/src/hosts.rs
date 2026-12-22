use std::collections::BTreeSet;

use crate::domain::normalize_domain;

pub const BEGIN_MARKER: &str = "# BEGIN DESKTOP-GUARDIAN MANAGED BLOCK";
pub const END_MARKER: &str = "# END DESKTOP-GUARDIAN MANAGED BLOCK";

fn detect_line_ending(input: &str) -> &'static str {
    if input.contains("\r\n") {
        "\r\n"
    } else if input.contains('\n') {
        "\n"
    } else {
        "\r\n"
    }
}

/// Strips any managed section (including orphaned or duplicate markers) while
/// preserving all non-managed lines and their original line endings.
pub fn remove_managed_section(original: &str) -> String {
    let mut out = String::with_capacity(original.len());
    let mut in_managed = false;
    let mut start = 0;

    while start < original.len() {
        let remaining = &original[start..];
        let (line, line_with_ending, next_start) = match remaining.find('\n') {
            Some(pos) => {
                let with_nl = &remaining[..=pos];
                let content = with_nl
                    .strip_suffix("\r\n")
                    .or_else(|| with_nl.strip_suffix('\n'))
                    .unwrap_or(with_nl);
                (content, with_nl, start + pos + 1)
            }
            None => (remaining, remaining, original.len()),
        };

        let trimmed = line.trim();
        if trimmed == BEGIN_MARKER {
            in_managed = true;
            start = next_start;
            continue;
        }
        if trimmed == END_MARKER {
            in_managed = false;
            start = next_start;
            continue;
        }
        if !in_managed {
            out.push_str(line_with_ending);
        }

        start = next_start;
    }

    out
}

/// Builds the managed hosts entries for the supplied domains.
///
/// Emits both `0.0.0.0 <domain>` and `:: <domain>` along with deduplicated
/// `www.` variants. Windows `hosts` does not support wildcards, so any invalid
/// or wildcard entries are skipped.
pub fn build_managed_lines(domains: &[String]) -> Vec<String> {
    let mut normalized = BTreeSet::new();
    for raw in domains {
        if let Ok(domain) = normalize_domain(raw) {
            normalized.insert(domain);
        }
    }

    let mut hostnames = BTreeSet::new();
    for domain in normalized {
        hostnames.insert(domain.clone());
        let www = format!("www.{domain}");
        hostnames.insert(www);
    }

    let mut lines = Vec::with_capacity(hostnames.len() * 2);
    for host in hostnames {
        lines.push(format!("0.0.0.0 {host}"));
        lines.push(format!(":: {host}"));
    }
    lines
}

/// Patches a Windows `hosts` file content idempotently with a managed block.
///
/// - Preserves all non-managed lines, comments, and line endings.
/// - Handles missing trailing newlines safely.
/// - Handles orphaned or duplicate marker lines safely.
/// - Removes the managed block cleanly if `domains` yields no valid entries.
pub fn patch_hosts(original: &str, domains: &[String]) -> String {
    let eol = detect_line_ending(original);
    let base = remove_managed_section(original);
    let entries = build_managed_lines(domains);

    if entries.is_empty() {
        return base;
    }

    let mut result = String::with_capacity(base.len() + entries.len() * 32 + 128);
    result.push_str(&base);

    if !result.is_empty() && !result.ends_with('\n') {
        result.push_str(eol);
    }

    result.push_str(BEGIN_MARKER);
    result.push_str(eol);
    for entry in entries {
        result.push_str(&entry);
        result.push_str(eol);
    }
    result.push_str(END_MARKER);
    result.push_str(eol);

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_ipv4_ipv6_and_www_deduplicated() {
        let domains = vec![
            "example.com".to_string(),
            "www.example.com".to_string(),
            "HTTPS://EXAMPLE.COM/test".to_string(),
        ];
        let lines = build_managed_lines(&domains);
        assert_eq!(
            lines,
            vec![
                "0.0.0.0 example.com",
                ":: example.com",
                "0.0.0.0 www.example.com",
                ":: www.example.com",
            ]
        );
    }

    #[test]
    fn patch_is_idempotent_and_preserves_existing_lines() {
        let original = "# Windows hosts file\r\n127.0.0.1 localhost\r\n# Custom comment\r\n";
        let domains = vec!["example.com".to_string(), "reddit.com".to_string()];

        let once = patch_hosts(original, &domains);
        let twice = patch_hosts(&once, &domains);

        assert_eq!(once, twice);
        assert!(once.starts_with(original));
        assert!(once.contains("0.0.0.0 example.com\r\n"));
        assert!(once.contains(":: example.com\r\n"));
        assert!(once.contains("0.0.0.0 www.example.com\r\n"));
        assert!(once.contains(":: www.example.com\r\n"));
        assert!(once.contains("0.0.0.0 reddit.com\r\n"));
        assert!(once.contains(":: reddit.com\r\n"));
        assert_eq!(once.matches(BEGIN_MARKER).count(), 1);
        assert_eq!(once.matches(END_MARKER).count(), 1);
    }

    #[test]
    fn handles_missing_trailing_newline_and_lf_endings() {
        let original = "127.0.0.1 localhost\n10.0.0.1 dev.local";
        let domains = vec!["blocked.test".to_string()];

        let patched = patch_hosts(original, &domains);
        assert!(patched.starts_with("127.0.0.1 localhost\n10.0.0.1 dev.local\n"));
        assert!(patched.contains("0.0.0.0 blocked.test\n"));
        assert!(patched.ends_with(&format!("{END_MARKER}\n")));
    }

    #[test]
    fn removes_managed_section_cleanly() {
        let original = "127.0.0.1 localhost\r\n# Keep me\r\n";
        let domains = vec!["example.com".to_string()];
        let patched = patch_hosts(original, &domains);
        let restored = patch_hosts(&patched, &[]);
        assert_eq!(restored, original);
    }

    #[test]
    fn recovers_from_duplicate_or_orphaned_markers() {
        let corrupted = format!(
            "127.0.0.1 localhost\n{BEGIN_MARKER}\n0.0.0.0 stale.com\n{END_MARKER}\n# keep this\n{BEGIN_MARKER}\n0.0.0.0 orphan.com\n{END_MARKER}\n"
        );
        let domains = vec!["fresh.com".to_string()];
        let fixed = patch_hosts(&corrupted, &domains);

        assert!(fixed.contains("127.0.0.1 localhost\n"));
        assert!(fixed.contains("# keep this\n"));
        assert!(!fixed.contains("stale.com"));
        assert!(!fixed.contains("orphan.com"));
        assert!(fixed.contains("0.0.0.0 fresh.com\n"));
        assert_eq!(fixed.matches(BEGIN_MARKER).count(), 1);
        assert_eq!(fixed.matches(END_MARKER).count(), 1);
    }
}
