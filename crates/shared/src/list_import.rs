use std::collections::BTreeSet;
use std::io::{self, BufRead};

use crate::domain::normalize_domain;

pub const DEFAULT_MAX_DOMAINS: usize = 10_000;
pub const LARGE_LIST_WARNING_THRESHOLD: usize = 5_000;
/// Chunk size for `Request::ImportDomains` so every frame stays well below the
/// 64 KB Named Pipe message limit.
pub const IMPORT_CHUNK_SIZE: usize = 250;

const HOSTS_BOILERPLATE: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "local",
    "broadcasthost",
    "ip6-localhost",
    "ip6-loopback",
    "ip6-localnet",
    "ip6-mcastprefix",
    "ip6-allnodes",
    "ip6-allrouters",
    "ip6-allhosts",
    "0.0.0.0",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportParseResult {
    pub new_domains: Vec<String>,
    pub skipped_duplicates: usize,
    pub skipped_invalid: usize,
    pub skipped_cap: usize,
    pub warning: Option<String>,
}

pub fn large_list_warning(total_blocked: usize, max_domains: usize, hit_cap: bool) -> Option<String> {
    if hit_cap {
        Some(format!(
            "Reached safety cap of {max_domains} blocked domains; remaining entries were skipped. Large Windows hosts files can slow down Dnscache — for 100k+ lists, use -EnableSafeDns (CleanBrowsing) or a filtering DNS like NextDNS or Control D."
        ))
    } else if total_blocked >= LARGE_LIST_WARNING_THRESHOLD {
        Some(format!(
            "Total blocklist is large ({total_blocked} domains). Very large Windows hosts files can slow down Dnscache; consider -EnableSafeDns (CleanBrowsing) or NextDNS/Control D for 100k+ lists."
        ))
    } else {
        None
    }
}

fn is_hosts_ip_prefix(token: &str) -> bool {
    matches!(token, "0.0.0.0" | "127.0.0.1" | "::" | "::1")
}

/// Streams a plain domain list or standard `hosts`-format file line by line,
/// stripping `#` comments, IP sinkhole prefixes (`0.0.0.0`, `127.0.0.1`, `::`),
/// whitespace, and invalid/wildcard entries while enforcing `max_total`.
pub fn parse_import_stream<R: BufRead>(
    reader: R,
    existing: &BTreeSet<String>,
    max_total: usize,
) -> io::Result<ImportParseResult> {
    let mut seen = existing.clone();
    let mut new_domains = Vec::new();
    let mut skipped_duplicates = 0usize;
    let mut skipped_invalid = 0usize;
    let mut skipped_cap = 0usize;

    for line_res in reader.lines() {
        let line = line_res?;
        // Strip inline `#` comments and outer whitespace.
        let without_comment = match line.find('#') {
            Some(pos) => &line[..pos],
            None => &line,
        };
        let trimmed = without_comment.trim();
        if trimmed.is_empty() {
            continue;
        }

        let mut tokens = trimmed.split_whitespace();
        let Some(first) = tokens.next() else {
            continue;
        };

        let candidates: Vec<&str> = if is_hosts_ip_prefix(first) {
            tokens.collect()
        } else {
            // Plain domain/URL list line (may also contain comma-separated items).
            trimmed
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect()
        };

        if candidates.is_empty() {
            continue;
        }

        for raw in candidates {
            let lower = raw.to_ascii_lowercase();
            if HOSTS_BOILERPLATE.contains(&lower.as_str()) {
                continue;
            }
            match normalize_domain(raw) {
                Ok(canonical) => {
                    if HOSTS_BOILERPLATE.contains(&canonical.as_str()) {
                        continue;
                    }
                    if seen.contains(&canonical) {
                        skipped_duplicates += 1;
                        continue;
                    }
                    if seen.len() >= max_total {
                        skipped_cap += 1;
                        continue;
                    }
                    seen.insert(canonical.clone());
                    new_domains.push(canonical);
                }
                Err(_) => {
                    skipped_invalid += 1;
                }
            }
        }
    }

    let warning = large_list_warning(seen.len(), max_total, skipped_cap > 0);
    Ok(ImportParseResult {
        new_domains,
        skipped_duplicates,
        skipped_invalid,
        skipped_cap,
        warning,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn parses_mixed_hosts_and_plain_formats_with_comments_and_dedup() {
        let input = "\
# Full comment line
0.0.0.0 localhost
127.0.0.1 localhost.localdomain
0.0.0.0 example.com # inline comment
:: example.com
127.0.0.1 foo.org bar.net
https://www.Example.com/path
*.wildcard.com
192.168.1.1
alpha.test, beta.test
existing.com
";
        let mut existing = BTreeSet::new();
        existing.insert("existing.com".to_string());

        let res = parse_import_stream(Cursor::new(input), &existing, 100).unwrap();
        assert_eq!(
            res.new_domains,
            vec!["example.com", "foo.org", "bar.net", "alpha.test", "beta.test"]
        );
        assert_eq!(res.skipped_duplicates, 3); // :: example.com, www.Example.com, existing.com
        assert_eq!(res.skipped_invalid, 2); // *.wildcard.com, 192.168.1.1
        assert_eq!(res.skipped_cap, 0);
        assert!(res.warning.is_none());
    }

    #[test]
    fn enforces_max_total_safety_cap_and_emits_warning() {
        let mut lines = String::new();
        for i in 0..15 {
            lines.push_str(&format!("0.0.0.0 site{i}.example\n"));
        }
        let mut existing = BTreeSet::new();
        existing.insert("preexisting.example".to_string());

        let res = parse_import_stream(Cursor::new(lines), &existing, 5).unwrap();
        assert_eq!(res.new_domains.len(), 4);
        assert_eq!(res.skipped_cap, 11);
        assert!(res.warning.as_deref().unwrap().contains("Dnscache"));
    }

    #[test]
    fn warns_when_large_list_threshold_reached() {
        assert!(large_list_warning(4999, 10_000, false).is_none());
        assert!(large_list_warning(5000, 10_000, false)
            .unwrap()
            .contains("NextDNS"));
    }
}
