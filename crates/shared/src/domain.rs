use std::collections::BTreeSet;
use std::fmt;
use std::net::Ipv4Addr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainError {
    Empty,
    WildcardNotSupported,
    IpLiteralNotSupported,
    MissingDot,
    TooLong,
    InvalidLabel(String),
    InvalidPort,
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DomainError::Empty => write!(f, "domain is empty"),
            DomainError::WildcardNotSupported => {
                write!(f, "wildcards are not supported by the Windows hosts file")
            }
            DomainError::IpLiteralNotSupported => {
                write!(f, "IP addresses are not supported; provide a domain name")
            }
            DomainError::MissingDot => write!(f, "domain must contain at least one dot"),
            DomainError::TooLong => write!(f, "domain exceeds maximum length of 253 characters"),
            DomainError::InvalidLabel(label) => write!(f, "invalid domain label: '{label}'"),
            DomainError::InvalidPort => write!(f, "invalid port in domain input"),
        }
    }
}

impl std::error::Error for DomainError {}

/// Normalizes a domain or URL into a canonical lowercase ASCII hostname.
///
/// - Trims whitespace and lowercases ASCII characters.
/// - Strips URL scheme (`http://`, `https://`, etc.), userinfo (`user@`),
///   path/query/fragment, port, trailing dots, and leading `www.`.
/// - Rejects wildcards (Windows `hosts` does not support them), IP literals,
///   empty strings, and malformed labels.
pub fn normalize_domain(raw: &str) -> Result<String, DomainError> {
    let mut s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(DomainError::Empty);
    }

    // Strip scheme if present (e.g., https://example.com)
    if let Some(pos) = s.find("://") {
        s = s[pos + 3..].to_string();
    }

    // Strip path, query, and fragment
    if let Some(pos) = s.find(['/', '?', '#']) {
        s.truncate(pos);
    }

    // Strip userinfo if present (e.g., user:pass@example.com)
    if let Some(pos) = s.rfind('@') {
        s = s[pos + 1..].to_string();
    }

    // Reject bracketed IPv6 literals
    if s.starts_with('[') || s.contains(']') {
        return Err(DomainError::IpLiteralNotSupported);
    }

    // Strip port if present
    if let Some(pos) = s.rfind(':') {
        let port = &s[pos + 1..];
        if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
            return Err(DomainError::InvalidPort);
        }
        s.truncate(pos);
    }

    // Strip trailing dot(s) from FQDNs
    let s = s.trim_end_matches('.');
    if s.is_empty() {
        return Err(DomainError::Empty);
    }

    // Reject wildcards explicitly
    if s.contains('*') {
        return Err(DomainError::WildcardNotSupported);
    }

    // Reject IPv4 literals
    if s.parse::<Ipv4Addr>().is_ok() {
        return Err(DomainError::IpLiteralNotSupported);
    }

    // Canonicalize by stripping leading "www." (hosts patcher emits www. variants)
    let canonical = s.strip_prefix("www.").unwrap_or(s);

    if canonical.is_empty() {
        return Err(DomainError::Empty);
    }
    if canonical.len() > 253 {
        return Err(DomainError::TooLong);
    }

    let labels: Vec<&str> = canonical.split('.').collect();
    if labels.len() < 2 {
        return Err(DomainError::MissingDot);
    }

    for label in &labels {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(DomainError::InvalidLabel((*label).to_string()));
        }
    }

    // Reject purely numeric TLDs (catches things like "999.999")
    if let Some(tld) = labels.last() {
        if tld.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DomainError::InvalidLabel((*tld).to_string()));
        }
    }

    Ok(canonical.to_string())
}

/// Normalizes, filters invalid entries, sorts, and deduplicates a collection of domains.
pub fn normalize_and_dedup<I, S>(domains: I) -> Result<Vec<String>, DomainError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut set = BTreeSet::new();
    for raw in domains {
        set.insert(normalize_domain(raw.as_ref())?);
    }
    Ok(set.into_iter().collect())
}

/// Core Tor Project domains used by the optional `add-preset tor` command and
/// the GUI `Add Tor Domains` button (no challenge required).
pub const TOR_PRESET_DOMAINS: &[&str] = &[
    "torproject.org",
    "dist.torproject.org",
    "download.torproject.org",
    "bridges.torproject.org",
    "gettor.torproject.org",
    "snowflake.torproject.org",
    "check.torproject.org",
    "gitlab.torproject.org",
];

/// Looks up a named domain preset (case-insensitive).
pub fn preset_domains(name: &str) -> Option<&'static [&'static str]> {
    if name.trim().eq_ignore_ascii_case("tor") {
        Some(TOR_PRESET_DOMAINS)
    } else {
        None
    }
}

/// Common generic and country-code TLDs used by the optional mirror/TLD variant
/// helper (`add-variants` CLI and GUI checkbox).
pub const COMMON_MIRROR_TLDS: &[&str] = &[
    "com", "net", "org", "de", "es", "ru", "tv", "me", "cc", "to", "io", "xxx", "adult", "porn",
];

/// Generates common TLD mirror variants for a base name, domain, or URL
/// (e.g., `erome` or `https://www.erome.de/foo` -> `erome.com`, `erome.net`, ..., `erome.porn`).
///
/// Rejects wildcards, IP literals, empty inputs, and malformed labels.
pub fn generate_tld_variants(input: &str) -> Result<Vec<String>, DomainError> {
    let mut s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(DomainError::Empty);
    }
    if s.contains('*') {
        return Err(DomainError::WildcardNotSupported);
    }
    if let Some(pos) = s.find("://") {
        s = s[pos + 3..].to_string();
    }
    if let Some(pos) = s.find(['/', '?', '#']) {
        s.truncate(pos);
    }
    if let Some(pos) = s.rfind('@') {
        s = s[pos + 1..].to_string();
    }
    if s.starts_with('[') || s.contains(']') {
        return Err(DomainError::IpLiteralNotSupported);
    }
    if let Some(pos) = s.rfind(':') {
        let port = &s[pos + 1..];
        if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
            return Err(DomainError::InvalidPort);
        }
        s.truncate(pos);
    }
    let s = s.trim_end_matches('.');
    if s.is_empty() {
        return Err(DomainError::Empty);
    }
    if s.parse::<Ipv4Addr>().is_ok() {
        return Err(DomainError::IpLiteralNotSupported);
    }
    let stripped = s.strip_prefix("www.").unwrap_or(s);
    // If input already includes a TLD (e.g. `erome.com`), replace the final label.
    let base = match stripped.rfind('.') {
        Some(dot) => &stripped[..dot],
        None => stripped,
    };
    if base.is_empty() {
        return Err(DomainError::Empty);
    }

    let mut out = Vec::with_capacity(COMMON_MIRROR_TLDS.len());
    for tld in COMMON_MIRROR_TLDS {
        let candidate = format!("{base}.{tld}");
        let canonical = normalize_domain(&candidate)?;
        if !out.contains(&canonical) {
            out.push(canonical);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_urls_and_casing() {
        assert_eq!(
            normalize_domain("  HTTPS://WWW.Example.COM:443/path?a=1#frag. "),
            Ok("example.com".to_string())
        );
        assert_eq!(
            normalize_domain("http://sub.domain.org/foo"),
            Ok("sub.domain.org".to_string())
        );
        assert_eq!(
            normalize_domain("user:pass@Example.NET:8080/"),
            Ok("example.net".to_string())
        );
        assert_eq!(
            normalize_domain("example.co.uk."),
            Ok("example.co.uk".to_string())
        );
    }

    #[test]
    fn rejects_invalid_inputs() {
        assert_eq!(normalize_domain(""), Err(DomainError::Empty));
        assert_eq!(normalize_domain("   "), Err(DomainError::Empty));
        assert_eq!(
            normalize_domain("*.example.com"),
            Err(DomainError::WildcardNotSupported)
        );
        assert_eq!(
            normalize_domain("127.0.0.1"),
            Err(DomainError::IpLiteralNotSupported)
        );
        assert_eq!(
            normalize_domain("[::1]"),
            Err(DomainError::IpLiteralNotSupported)
        );
        assert_eq!(normalize_domain("localhost"), Err(DomainError::MissingDot));
        assert!(matches!(
            normalize_domain("-bad.example.com"),
            Err(DomainError::InvalidLabel(_))
        ));
        assert!(matches!(
            normalize_domain("bad-.example.com"),
            Err(DomainError::InvalidLabel(_))
        ));
        assert!(matches!(
            normalize_domain("bad host.com"),
            Err(DomainError::InvalidLabel(_))
        ));
        assert!(matches!(
            normalize_domain("example.123"),
            Err(DomainError::InvalidLabel(_))
        ));
        assert_eq!(
            normalize_domain("example.com:abc"),
            Err(DomainError::InvalidPort)
        );
        let long_label = format!("{}.com", "a".repeat(64));
        assert!(matches!(
            normalize_domain(&long_label),
            Err(DomainError::InvalidLabel(_))
        ));
    }

    #[test]
    fn deduplicates_and_sorts() {
        let out = normalize_and_dedup([
            "www.Example.com",
            "https://example.com/",
            "alpha.org",
            "ALPHA.ORG.",
        ])
        .unwrap();
        assert_eq!(out, vec!["alpha.org", "example.com"]);
    }

    #[test]
    fn tor_preset_domains_are_valid_and_unique() {
        let preset = preset_domains("TOR").expect("tor preset should exist");
        assert_eq!(preset.len(), 8);
        let normalized = normalize_and_dedup(preset.iter().copied()).unwrap();
        assert_eq!(normalized.len(), preset.len());
        assert!(normalized.contains(&"torproject.org".to_string()));
        assert!(normalized.contains(&"snowflake.torproject.org".to_string()));
        assert!(normalized.contains(&"gitlab.torproject.org".to_string()));
        assert!(preset_domains("unknown").is_none());
    }

    #[test]
    fn generates_tld_variants_and_rejects_wildcards_or_ips() {
        let from_bare = generate_tld_variants("erome").unwrap();
        assert_eq!(from_bare.len(), COMMON_MIRROR_TLDS.len());
        assert!(from_bare.contains(&"erome.com".to_string()));
        assert!(from_bare.contains(&"erome.de".to_string()));
        assert!(from_bare.contains(&"erome.porn".to_string()));

        let from_url = generate_tld_variants("HTTPS://www.erome.de/a/b?x=1").unwrap();
        assert_eq!(from_url, from_bare);

        assert_eq!(
            generate_tld_variants("*.erome"),
            Err(DomainError::WildcardNotSupported)
        );
        assert_eq!(
            generate_tld_variants("127.0.0.1"),
            Err(DomainError::IpLiteralNotSupported)
        );
        assert_eq!(generate_tld_variants("   "), Err(DomainError::Empty));
    }
}
