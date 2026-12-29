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

const VPN_ADAPTER_KEYWORDS: &[&str] = &[
    "cloudflarewarp",
    "warp",
    "wireguard",
    "mullvad",
    "protonvpn",
    "nordlynx",
    "nordvpn",
    "openvpn",
    "wintun",
    "tailscale",
    "expressvpn",
    "surfshark",
    "windscribe",
    "zerotier",
    "softether",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsStatus {
    pub servers: Vec<String>,
    pub classification: String,
    pub warnings: Vec<String>,
}

impl Default for DnsStatus {
    fn default() -> Self {
        Self {
            servers: Vec::new(),
            classification: "Not yet checked".to_string(),
            warnings: Vec::new(),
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
            warnings: Vec::new(),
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
        warnings: Vec::new(),
    }
}

fn contains_vpn_keyword(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    for &kw in VPN_ADAPTER_KEYWORDS {
        if kw == "warp" {
            if lower.contains("cloudflare") && lower.contains("warp") {
                return Some("cloudflare-warp");
            }
            continue;
        }
        if lower.contains(kw) {
            return Some(kw);
        }
    }
    None
}

/// Scans `ipconfig /all` output for active (non-disconnected) VPN or WARP
/// tunnel adapters that may route DNS/traffic around host or ISP filtering.
pub fn detect_vpn_adapters_from_ipconfig(output: &str) -> Vec<String> {
    let mut active_vpns = BTreeSet::new();
    let mut cur_adapter: Option<String> = None;
    let mut cur_disconnected = false;
    let mut cur_vpn_hit = false;

    let flush = |adapter: &mut Option<String>,
                 disconnected: bool,
                 vpn_hit: bool,
                 out: &mut BTreeSet<String>| {
        if let Some(name) = adapter.take() {
            if vpn_hit && !disconnected {
                out.insert(name);
            }
        }
    };

    for raw_line in output.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Top-level adapter header has no leading whitespace and ends with ':'
        if !raw_line.starts_with(char::is_whitespace) && trimmed.ends_with(':') {
            flush(
                &mut cur_adapter,
                cur_disconnected,
                cur_vpn_hit,
                &mut active_vpns,
            );
            let raw_header = trimmed.trim_end_matches(':').trim();
            let name = raw_header
                .strip_prefix("Unknown adapter ")
                .or_else(|| raw_header.strip_prefix("Ethernet adapter "))
                .or_else(|| raw_header.strip_prefix("Wireless LAN adapter "))
                .or_else(|| raw_header.strip_prefix("Tunnel adapter "))
                .unwrap_or(raw_header)
                .trim()
                .to_string();
            cur_vpn_hit = contains_vpn_keyword(&name).is_some();
            cur_disconnected = false;
            cur_adapter = Some(name);
            continue;
        }

        if let Some((label, value)) = raw_line.split_once(':') {
            let label_lc = label.trim().to_ascii_lowercase();
            let val_lc = value.trim().to_ascii_lowercase();
            if label_lc.starts_with("media state") && val_lc.contains("disconnected") {
                cur_disconnected = true;
            } else if label_lc.starts_with("description") && contains_vpn_keyword(&val_lc).is_some()
            {
                cur_vpn_hit = true;
            }
        }
    }

    flush(
        &mut cur_adapter,
        cur_disconnected,
        cur_vpn_hit,
        &mut active_vpns,
    );

    active_vpns.into_iter().collect()
}

/// Evaluates Windows 11 OS-level DoH (Private DNS equivalent) configuration.
pub fn evaluate_windows_doh_state(
    policy_val: Option<u32>,
    auto_doh: Option<u32>,
    active_interface_doh_count: usize,
) -> Vec<String> {
    let mut warnings = Vec::new();
    // Policy 1 = Prohibit DoH completely
    if policy_val == Some(1) {
        return warnings;
    }
    if policy_val == Some(3) {
        warnings.push(
            "Windows Policy requires OS DoH (may bypass upstream DNS filtering)".to_string(),
        );
    } else if auto_doh == Some(2) || active_interface_doh_count > 0 {
        warnings.push(
            "Windows OS DoH (Private DNS) enabled on adapter(s) — may bypass upstream DNS filter (hosts file still applies)"
                .to_string(),
        );
    }
    warnings
}

#[cfg(windows)]
fn detect_windows_doh_warnings() -> Vec<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, REG_DWORD,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn read_dword(subkey: &str, name: &str) -> Option<u32> {
        let sub_w = to_wide(subkey);
        let mut hkey: HKEY = ptr::null_mut();
        let st = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                sub_w.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if st != ERROR_SUCCESS || hkey.is_null() {
            return None;
        }
        let name_w = to_wide(name);
        let mut val_type: u32 = 0;
        let mut val: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as u32;
        let q = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                ptr::null(),
                &mut val_type,
                (&mut val as *mut u32).cast(),
                &mut len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        (q == ERROR_SUCCESS && val_type == REG_DWORD && len == 4).then_some(val)
    }

    fn count_active_doh_interfaces() -> usize {
        let base = r"SYSTEM\CurrentControlSet\Services\Dnscache\InterfaceSpecificParameters";
        let base_w = to_wide(base);
        let mut hkey: HKEY = ptr::null_mut();
        let st = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                base_w.as_ptr(),
                0,
                KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if st != ERROR_SUCCESS || hkey.is_null() {
            return 0;
        }

        let mut count = 0usize;
        let mut index = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let er = unsafe {
                RegEnumKeyExW(
                    hkey,
                    index,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            if er != ERROR_SUCCESS {
                break;
            }
            let sub = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let doh_subkey = format!(r"{base}\{sub}\DohInterfaceSettings");
            let v4 = read_dword(&doh_subkey, "Doh").unwrap_or(0);
            let v6 = read_dword(&doh_subkey, "Doh6").unwrap_or(0);
            if v4 > 0 || v6 > 0 {
                count += 1;
            }
            index += 1;
        }
        unsafe {
            RegCloseKey(hkey);
        }
        count
    }

    let policy_val = read_dword(r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient", "DoHPolicy");
    let auto_doh = read_dword(
        r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters",
        "EnableAutoDoh",
    );
    let iface_count = count_active_doh_interfaces();
    evaluate_windows_doh_state(policy_val, auto_doh, iface_count)
}

#[cfg(not(windows))]
fn detect_windows_doh_warnings() -> Vec<String> {
    Vec::new()
}

/// Queries active DNS resolvers, VPN tunnel adapters, and Windows OS DoH
/// settings via `ipconfig /all` + read-only registry inspection.
pub fn detect_active_dns() -> DnsStatus {
    let mut cmd = Command::new("ipconfig");
    cmd.arg("/all");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut status = match cmd.output() {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            let servers = parse_ipconfig_dns_servers(&text);
            let mut st = classify_dns_servers(&servers);
            for vpn in detect_vpn_adapters_from_ipconfig(&text) {
                st.warnings.push(format!(
                    "Active VPN/tunnel adapter '{vpn}' may bypass local DNS filtering"
                ));
            }
            st
        }
        Ok(out) => DnsStatus {
            servers: Vec::new(),
            classification: format!("DNS check failed (status={})", out.status),
            warnings: Vec::new(),
        },
        Err(e) => DnsStatus {
            servers: Vec::new(),
            classification: format!("DNS check error: {e}"),
            warnings: Vec::new(),
        },
    };

    status.warnings.extend(detect_windows_doh_warnings());
    if !status.warnings.is_empty() {
        status.classification = format!(
            "{} [{} warning(s)]",
            status.classification,
            status.warnings.len()
        );
    }
    status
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

    #[test]
    fn detects_active_vpn_adapters_and_skips_disconnected() {
        let sample = "\
Unknown adapter CloudflareWARP:
   Connection-specific DNS Suffix  . :
   Description . . . . . . . . . . . : Cloudflare WARP
   Physical Address. . . . . . . . . :

Unknown adapter WireGuardDisconnected:
   Media State . . . . . . . . . . . : Media disconnected
   Description . . . . . . . . . . . : WireGuard Tunnel

Ethernet adapter Ethernet:
   Description . . . . . . . . . . . : Realtek PCIe GbE Family Controller
";
        let active = detect_vpn_adapters_from_ipconfig(sample);
        assert_eq!(active, vec!["CloudflareWARP".to_string()]);
    }

    #[test]
    fn evaluates_windows_doh_warnings_correctly() {
        assert!(evaluate_windows_doh_state(None, None, 0).is_empty());
        assert!(evaluate_windows_doh_state(Some(1), Some(2), 2).is_empty());
        assert_eq!(
            evaluate_windows_doh_state(Some(3), None, 0).len(),
            1
        );
        assert_eq!(
            evaluate_windows_doh_state(None, Some(2), 0).len(),
            1
        );
        assert_eq!(
            evaluate_windows_doh_state(None, None, 1).len(),
            1
        );
    }
}
