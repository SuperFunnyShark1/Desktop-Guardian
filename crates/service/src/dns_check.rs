use std::collections::BTreeSet;
use std::net::IpAddr;
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const CLEANBROWSING_ADULT_IPS: &[&str] = &[
    "185.228.168.10",
    "185.228.169.11",
    "2a0d:2a00:1::1",
    "2a0d:2a00:2::1",
];

const CLEANBROWSING_FAMILY_IPS: &[&str] = &[
    "185.228.168.168",
    "185.228.169.168",
    "2a0d:2a00:1::",
    "2a0d:2a00:2::",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsStatus {
    pub servers: Vec<String>,
    pub classification: String,
}

impl Default for DnsStatus {
    fn default() -> Self {
        Self {
            servers: Vec::new(),
            classification: "Not yet checked".to_string(),
        }
    }
}

/// Parses DNS server IP addresses from `ipconfig /all` output (works cleanly
/// across Windows versions and skips disconnected adapters).
pub fn parse_ipconfig_dns_servers(output: &str) -> Vec<String> {
    let mut servers = BTreeSet::new();
    let mut in_dns_block = false;

    for raw_line in output.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            in_dns_block = false;
            continue;
        }

        if let Some((label, value)) = raw_line.split_once(':') {
            let label_lc = label.trim().to_ascii_lowercase();
            if label_lc.starts_with("dns servers") {
                in_dns_block = true;
                if let Some(ip) = clean_ip_token(value) {
                    servers.insert(ip);
                }
                continue;
            }
            // Any new labeled field ends the multi-line DNS Servers section
            // (except continuation IPv6 lines which contain colons with no label).
            let looks_like_ip = clean_ip_token(trimmed).is_some();
            if in_dns_block && looks_like_ip {
                if let Some(ip) = clean_ip_token(trimmed) {
                    servers.insert(ip);
                }
                continue;
            }
            in_dns_block = false;
            continue;
        }

        if in_dns_block {
            if let Some(ip) = clean_ip_token(trimmed) {
                servers.insert(ip);
            } else {
                in_dns_block = false;
            }
        }
    }

    servers.into_iter().collect()
}

fn clean_ip_token(raw: &str) -> Option<String> {
    let tok = raw
        .trim()
        .split('%')
        .next()
        .unwrap_or("")
        .trim();
    tok.parse::<IpAddr>().ok().map(|ip| ip.to_string())
}

pub fn classify_dns_servers(servers: &[String]) -> DnsStatus {
    if servers.is_empty() {
        return DnsStatus {
            servers: Vec::new(),
            classification: "Unfiltered / No active DNS detected".to_string(),
        };
    }

    let has_adult = servers
        .iter()
        .any(|s| CLEANBROWSING_ADULT_IPS.contains(&s.as_str()));
    let has_family = servers
        .iter()
        .any(|s| CLEANBROWSING_FAMILY_IPS.contains(&s.as_str()));
    let all_adult = servers
        .iter()
        .all(|s| CLEANBROWSING_ADULT_IPS.contains(&s.as_str()));
    let all_family = servers
        .iter()
        .all(|s| CLEANBROWSING_FAMILY_IPS.contains(&s.as_str()));

    let classification = if all_family {
        "CleanBrowsing Family Filter (active)".to_string()
    } else if all_adult {
        "CleanBrowsing Adult Filter (active)".to_string()
    } else if has_family || has_adult {
        format!(
            "Mixed DNS (filtering + other: {}) — check for DHCP drift",
            servers.join(", ")
        )
    } else {
        format!("Unfiltered / DHCP or Custom DNS ({})", servers.join(", "))
    };

    DnsStatus {
        servers: servers.to_vec(),
        classification,
    }
}

/// Queries active DNS resolvers via `ipconfig /all` (silent, read-only).
pub fn detect_active_dns() -> DnsStatus {
    let mut cmd = Command::new("ipconfig");
    cmd.arg("/all");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    match cmd.output() {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            let servers = parse_ipconfig_dns_servers(&text);
            classify_dns_servers(&servers)
        }
        Ok(out) => DnsStatus {
            servers: Vec::new(),
            classification: format!("DNS check failed (status={})", out.status),
        },
        Err(e) => DnsStatus {
            servers: Vec::new(),
            classification: format!("DNS check error: {e}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cleanbrowsing_adult_and_ipv6_from_ipconfig() {
        let sample = "\
Ethernet adapter Ethernet:
   IPv4 Address. . . . . . . . . . . : 192.168.1.42(Preferred)
   DNS Servers . . . . . . . . . . . : 2a0d:2a00:1::1
                                       2a0d:2a00:2::1
                                       185.228.168.10
                                       185.228.169.11
   NetBIOS over Tcpip. . . . . . . . : Enabled
";
        let servers = parse_ipconfig_dns_servers(sample);
        assert_eq!(servers.len(), 4);
        let st = classify_dns_servers(&servers);
        assert!(st.classification.contains("CleanBrowsing Adult Filter"));
    }

    #[test]
    fn detects_cleanbrowsing_family_and_dhcp_drift() {
        let family = classify_dns_servers(&[
            "185.228.168.168".to_string(),
            "185.228.169.168".to_string(),
        ]);
        assert!(family.classification.contains("CleanBrowsing Family Filter"));

        let mixed = classify_dns_servers(&[
            "185.228.168.10".to_string(),
            "192.168.1.1".to_string(),
        ]);
        assert!(mixed.classification.contains("Mixed DNS"));

        let dhcp = classify_dns_servers(&["192.168.1.1".to_string()]);
        assert!(dhcp.classification.contains("Unfiltered / DHCP"));
    }
}
