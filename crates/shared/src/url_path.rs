use crate::domain::normalize_domain;

/// Maximum numbered entries per browser `URLBlocklist` / `WebsiteFilter\Block` key.
pub const MAX_URL_BLOCKLIST_ENTRIES: usize = 1_000;

/// Default Steam Store URL-path blocks keeping the rest of
/// `store.steampowered.com` (games, downloads, library) fully reachable.
pub const STEAM_URL_PATH_PRESET: &[&str] = &[
    "store.steampowered.com/adultonly",
    "store.steampowered.com/account/preferences",
    "store.steampowered.com/category/hentai",
];

/// Returns `true` if `canonical_path` is one of the built-in hidden default
/// URL-path blocks (`STEAM_URL_PATH_PRESET`).
pub fn is_hidden_default_url_path(canonical_path: &str) -> bool {
    let norm = canonical_path.trim().to_ascii_lowercase();
    STEAM_URL_PATH_PRESET.iter().any(|p| *p == norm)
}

/// Normalizes a `host/path` (or full `http(s)://host/path?query#frag`) entry
/// into canonical lowercase `<host>/<path>`.
///
/// Rejects bare hostnames (no path), wildcards (`*`), control characters, and
/// invalid hostnames so callers cannot accidentally block an entire domain
/// (like `store.steampowered.com`) via URL-path rules.
pub fn normalize_url_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL path is empty".to_string());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("URL path must not contain control characters".to_string());
    }
    if trimmed.contains('*') {
        return Err("wildcards ('*') are not supported in URL path entries".to_string());
    }

    let without_scheme = if let Some(pos) = trimmed.find("://") {
        let scheme = trimmed[..pos].to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(format!("unsupported scheme '{scheme}' (use http/https or omit scheme)"));
        }
        &trimmed[pos + 3..]
    } else {
        trimmed
    };

    // Strip query string and fragment
    let no_query = match without_scheme.find(['?', '#']) {
        Some(pos) => &without_scheme[..pos],
        None => without_scheme,
    };

    let Some(slash_pos) = no_query.find('/') else {
        return Err(
            "URL path must include a non-empty path after the host (e.g. example.com/section)"
                .to_string(),
        );
    };

    let raw_host = &no_query[..slash_pos];
    let host = normalize_domain(raw_host).map_err(|e| format!("invalid host: {e}"))?;

    let raw_path = &no_query[slash_pos + 1..];
    let path_clean = raw_path.trim_matches('/').to_ascii_lowercase();
    if path_clean.is_empty() {
        return Err(
            "URL path must include a non-empty path after '/' (refusing to block entire host)"
                .to_string(),
        );
    }
    if path_clean.contains(char::is_whitespace) {
        return Err("URL path must not contain whitespace".to_string());
    }

    Ok(format!("{host}/{path_clean}"))
}

/// Formats a canonical `<host>/<path>` entry for Chromium `URLBlocklist`
/// (Chrome, Edge, Brave, Vivaldi). Prefix-matches trailing slashes and query
/// strings automatically.
pub fn to_chromium_url_pattern(canonical: &str) -> String {
    canonical.to_string()
}

/// Formats a canonical `<host>/<path>` entry as a Firefox WebExtension match
/// pattern for `WebsiteFilter\Block` (e.g. `*://store.steampowered.com/adultonly/*`).
pub fn to_firefox_match_pattern(canonical: &str) -> String {
    format!("*://{canonical}/*")
}

/// Returns `true` when `url` matches a canonical `<host>/<path>` entry
/// (ignoring scheme, `www.` prefix, query strings like `?l=spanish`, and
/// fragments, while respecting path segment boundaries so `/adultonly` does not
/// falsely match `/adultonlyother`).
pub fn url_matches_blocked_path(url: &str, canonical_path: &str) -> bool {
    let Ok(target) = normalize_url_path(canonical_path) else {
        return false;
    };
    let Some((t_host, t_path)) = target.split_once('/') else {
        return false;
    };

    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let without_scheme = if let Some(pos) = trimmed.find("://") {
        &trimmed[pos + 3..]
    } else {
        trimmed
    };
    let no_query = match without_scheme.find(['?', '#']) {
        Some(pos) => &without_scheme[..pos],
        None => without_scheme,
    };
    let Some(slash_pos) = no_query.find('/') else {
        return false;
    };
    let host_part = &no_query[..slash_pos];
    let host_part = host_part.rsplit('@').next().unwrap_or(host_part);
    let host_part = host_part.split(':').next().unwrap_or(host_part);
    let host_lower = host_part.trim_end_matches('.').to_ascii_lowercase();
    let host_norm = host_lower.strip_prefix("www.").unwrap_or(&host_lower);
    if host_norm != t_host {
        return false;
    }

    let path_norm = no_query[slash_pos + 1..]
        .trim_matches('/')
        .to_ascii_lowercase();
    if path_norm == t_path {
        return true;
    }
    path_norm
        .strip_prefix(t_path)
        .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_url_paths_and_rejects_bare_hosts_or_wildcards() {
        assert_eq!(
            normalize_url_path("HTTPS://www.Store.Steampowered.com/AdultOnly/?l=spanish#top"),
            Ok("store.steampowered.com/adultonly".to_string())
        );
        assert_eq!(
            normalize_url_path("store.steampowered.com/account/preferences/"),
            Ok("store.steampowered.com/account/preferences".to_string())
        );
        assert!(normalize_url_path("store.steampowered.com").is_err());
        assert!(normalize_url_path("https://store.steampowered.com/").is_err());
        assert!(normalize_url_path("store.steampowered.com/adult*").is_err());
        assert!(normalize_url_path("ftp://store.steampowered.com/adultonly").is_err());
        assert!(normalize_url_path("   ").is_err());
    }

    #[test]
    fn converts_to_chromium_and_firefox_patterns() {
        let p = normalize_url_path("store.steampowered.com/adultonly").unwrap();
        assert_eq!(to_chromium_url_pattern(&p), "store.steampowered.com/adultonly");
        assert_eq!(
            to_firefox_match_pattern(&p),
            "*://store.steampowered.com/adultonly/*"
        );
    }

    #[test]
    fn matches_query_strings_and_subpaths_without_false_positives() {
        let rule = "store.steampowered.com/adultonly";
        assert!(url_matches_blocked_path(
            "https://store.steampowered.com/adultonly",
            rule
        ));
        assert!(url_matches_blocked_path(
            "https://store.steampowered.com/adultonly/?l=spanish",
            rule
        ));
        assert!(url_matches_blocked_path(
            "https://www.store.steampowered.com/adultonly/tags/123",
            rule
        ));
        assert!(!url_matches_blocked_path(
            "https://store.steampowered.com/app/570/Dota_2/",
            rule
        ));
        assert!(!url_matches_blocked_path(
            "https://store.steampowered.com/adultonlyother",
            rule
        ));
        assert!(!url_matches_blocked_path(
            "https://example.com/adultonly/",
            rule
        ));

        let cat_rule = "store.steampowered.com/category/hentai";
        assert!(STEAM_URL_PATH_PRESET.contains(&cat_rule));
        assert!(url_matches_blocked_path(
            "https://store.steampowered.com/category/hentai",
            cat_rule
        ));
        assert!(url_matches_blocked_path(
            "https://store.steampowered.com/category/hentai/?l=spanish",
            cat_rule
        ));
        assert!(!url_matches_blocked_path(
            "https://store.steampowered.com/app/570/Dota_2/",
            cat_rule
        ));
    }

    #[test]
    fn hidden_default_url_path_matches_preset_case_insensitively() {
        for entry in STEAM_URL_PATH_PRESET {
            assert!(is_hidden_default_url_path(entry));
            assert!(is_hidden_default_url_path(&entry.to_ascii_uppercase()));
        }
        assert!(!is_hidden_default_url_path("example.com/section"));
        assert!(!is_hidden_default_url_path("store.steampowered.com/app/570"));
    }
}
