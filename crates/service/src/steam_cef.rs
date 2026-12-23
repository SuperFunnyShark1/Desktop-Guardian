use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use shared::hmac_util::generate_nonce_hex;
use shared::url_path::url_matches_blocked_path;

pub const DEFAULT_STEAM_CEF_PORT: u16 = 8080;
pub const STEAM_STORE_HOME: &str = "https://store.steampowered.com/";
pub const CEF_DEBUG_MARKER: &str = ".cef-enable-remote-debugging";
pub const IO_TIMEOUT_MS: u64 = 500;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct CefTarget {
    #[serde(default)]
    pub id: String,
    #[serde(default, rename = "type")]
    pub target_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default, rename = "webSocketDebuggerUrl")]
    pub web_socket_debugger_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CefRedirectEvent {
    pub target_url: String,
    pub matched_rule: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamCefSnapshot {
    pub port: u16,
    pub reachable: bool,
    pub status: String,
    pub redirects: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CefFileState {
    DryRunSkipped,
    AlreadyPresent(PathBuf),
    Created(PathBuf),
    SteamDirNotFound,
}

/// Detects the Steam installation directory without modifying any registry keys
/// or reading `localconfig.vdf`/credentials.
pub fn detect_steam_install_dir(override_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = override_dir {
        return Some(dir.to_path_buf());
    }

    #[cfg(windows)]
    {
        for subkey in [
            r"SOFTWARE\WOW6432Node\Valve\Steam",
            r"SOFTWARE\Valve\Steam",
        ] {
            if let Some(p) = read_hklm_string(subkey, "InstallPath") {
                let path = PathBuf::from(p);
                if path.exists() {
                    return Some(path);
                }
            }
        }
    }

    for candidate in [r"C:\Program Files (x86)\Steam", r"C:\Program Files\Steam"] {
        let path = PathBuf::from(candidate);
        if path.exists() {
            return Some(path);
        }
    }

    None
}

#[cfg(windows)]
fn read_hklm_string(subkey: &str, value_name: &str) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE,
        REG_SZ,
    };

    let subkey_w: Vec<u16> = OsStr::new(subkey).encode_wide().chain(Some(0)).collect();
    let mut hkey: HKEY = ptr::null_mut();
    let st = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) };
    if st != ERROR_SUCCESS {
        return None;
    }

    let name_w: Vec<u16> = OsStr::new(value_name).encode_wide().chain(Some(0)).collect();
    let mut val_type = 0u32;
    let mut data_len = 0u32;
    let q1 = unsafe { RegQueryValueExW(hkey, name_w.as_ptr(), ptr::null(), &mut val_type, ptr::null_mut(), &mut data_len) };
    if q1 != ERROR_SUCCESS || val_type != REG_SZ || data_len == 0 {
        unsafe { RegCloseKey(hkey) };
        return None;
    }

    let mut buf = vec![0u8; data_len as usize];
    let q2 = unsafe { RegQueryValueExW(hkey, name_w.as_ptr(), ptr::null(), &mut val_type, buf.as_mut_ptr(), &mut data_len) };
    unsafe { RegCloseKey(hkey) };
    if q2 != ERROR_SUCCESS {
        return None;
    }

    let u16s: Vec<u16> = buf[..data_len as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&ch| ch != 0)
        .collect();
    let s = String::from_utf16_lossy(&u16s);
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Ensures `<steam_dir>\.cef-enable-remote-debugging` exists when live Steam
/// CEF watching is enabled. Skipped cleanly in dry-run mode or when Steam is
/// absent.
pub fn ensure_cef_debug_file(steam_dir: Option<&Path>, dry_run: bool) -> io::Result<CefFileState> {
    if dry_run {
        return Ok(CefFileState::DryRunSkipped);
    }
    let Some(dir) = steam_dir else {
        return Ok(CefFileState::SteamDirNotFound);
    };
    if !dir.exists() {
        return Ok(CefFileState::SteamDirNotFound);
    }
    let marker = dir.join(CEF_DEBUG_MARKER);
    if marker.exists() {
        return Ok(CefFileState::AlreadyPresent(marker));
    }
    fs::write(&marker, b"")?;
    Ok(CefFileState::Created(marker))
}

pub fn parse_cef_targets(raw_json: &str) -> Result<Vec<CefTarget>, String> {
    serde_json::from_str::<Vec<CefTarget>>(raw_json)
        .map_err(|e| format!("invalid CEF /json payload: {e}"))
}

pub fn find_matching_targets<'a>(
    targets: &'a [CefTarget],
    blocked_url_paths: &[String],
) -> Vec<(&'a CefTarget, String)> {
    let mut matches = Vec::new();
    for target in targets {
        if !target.target_type.is_empty() && !target.target_type.eq_ignore_ascii_case("page") {
            continue;
        }
        if target.url.trim().is_empty() || target.web_socket_debugger_url.trim().is_empty() {
            continue;
        }
        for rule in blocked_url_paths {
            if url_matches_blocked_path(&target.url, rule) {
                matches.push((target, rule.clone()));
                break;
            }
        }
    }
    matches
}

/// Parses a WebSocket URL and strictly enforces loopback-only (`127.0.0.1` or
/// `localhost`) so the watcher can never connect to a remote host.
pub fn parse_loopback_ws_url(ws_url: &str) -> Result<(SocketAddr, String, String), String> {
    let rest = ws_url
        .trim()
        .strip_prefix("ws://")
        .ok_or_else(|| format!("unsupported WebSocket scheme in '{ws_url}' (expected ws://)"))?;

    let (authority, path) = match rest.find('/') {
        Some(pos) => (&rest[..pos], rest[pos..].to_string()),
        None => (rest, "/".to_string()),
    };

    let (host, port_str) = authority
        .rsplit_once(':')
        .ok_or_else(|| format!("missing port in WebSocket URL '{ws_url}'"))?;
    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("invalid port in WebSocket URL '{ws_url}'"))?;

    let is_loopback = host.eq_ignore_ascii_case("127.0.0.1") || host.eq_ignore_ascii_case("localhost");
    if !is_loopback {
        return Err(format!(
            "refusing non-loopback WebSocket host '{host}' in '{ws_url}'"
        ));
    }

    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    Ok((addr, authority.to_string(), path))
}

fn decode_chunked_body(raw: &[u8]) -> String {
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < raw.len() {
        let Some(rel_end) = raw[idx..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = String::from_utf8_lossy(&raw[idx..idx + rel_end]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        if chunk_len == 0 {
            break;
        }
        let start = idx + rel_end + 2;
        let end = start.saturating_add(chunk_len).min(raw.len());
        out.extend_from_slice(&raw[start..end]);
        idx = end.saturating_add(2);
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Fetches a loopback HTTP/1.1 JSON document with strict timeouts.
pub fn http_get_json(port: u16, path: &str, timeout: Duration) -> io::Result<String> {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes())?;
    stream.flush()?;

    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let Some(hdr_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete HTTP response from Steam CEF port",
        ));
    };

    let headers = String::from_utf8_lossy(&raw[..hdr_end]);
    let status_line = headers.lines().next().unwrap_or("");
    if !status_line.contains(" 200") {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("unexpected HTTP status from Steam CEF: {status_line}"),
        ));
    }

    let body = &raw[hdr_end + 4..];
    let is_chunked = headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    if is_chunked {
        Ok(decode_chunked_body(body))
    } else {
        Ok(String::from_utf8_lossy(body).to_string())
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn build_ws_masked_text_frame(payload: &[u8], mask_key: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x81); // FIN + text opcode
    if payload.len() <= 125 {
        frame.push(0x80 | (payload.len() as u8));
    } else if payload.len() <= u16::MAX as usize {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask_key);
    for (i, &b) in payload.iter().enumerate() {
        frame.push(b ^ mask_key[i % 4]);
    }
    frame
}

fn random_bytes_16() -> [u8; 16] {
    let mut out = [0u8; 16];
    if let Ok(hex) = generate_nonce_hex() {
        for (i, pair) in hex.as_bytes().chunks_exact(2).take(16).enumerate() {
            if let Ok(s) = std::str::from_utf8(pair) {
                if let Ok(v) = u8::from_str_radix(s, 16) {
                    out[i] = v;
                }
            }
        }
    }
    out
}

/// Sends a CDP `Page.navigate` command over a loopback RFC 6455 WebSocket.
pub fn send_cdp_navigate(ws_url: &str, destination: &str, timeout: Duration) -> io::Result<()> {
    let (addr, authority, path) =
        parse_loopback_ws_url(ws_url).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;

    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;

    let key_bytes = random_bytes_16();
    let ws_key = base64_encode(&key_bytes);

    let handshake = format!(
        "GET {path} HTTP/1.1\r\n\
         Host: {authority}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {ws_key}\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(handshake.as_bytes())?;
    stream.flush()?;

    // Read HTTP 101 response headers
    let mut hdr_buf = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    while hdr_buf.len() < 4096 {
        let n = stream.read(&mut byte)?;
        if n == 0 {
            break;
        }
        hdr_buf.push(byte[0]);
        if hdr_buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let hdr_text = String::from_utf8_lossy(&hdr_buf);
    let status_line = hdr_text.lines().next().unwrap_or("");
    if !status_line.contains(" 101") {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("WebSocket upgrade failed: {status_line}"),
        ));
    }

    let cdp_cmd = serde_json::json!({
        "id": 1,
        "method": "Page.navigate",
        "params": { "url": destination }
    })
    .to_string();

    let mask_seed = random_bytes_16();
    let mask = [mask_seed[0], mask_seed[1], mask_seed[2], mask_seed[3]];
    let frame = build_ws_masked_text_frame(cdp_cmd.as_bytes(), mask);
    stream.write_all(&frame)?;
    stream.flush()?;

    // Best-effort read of CDP reply so Chromium processes the navigate cleanly.
    let mut reply = [0u8; 256];
    let _ = stream.read(&mut reply);
    Ok(())
}

pub struct SteamCefWatcher {
    enabled: bool,
    port: u16,
    reachable: bool,
    redirects: u64,
    last_status: String,
    timeout: Duration,
}

impl SteamCefWatcher {
    pub fn new(enabled: bool, port: u16) -> Self {
        let last_status = if enabled {
            format!("idle (port {port}, waiting for Steam)")
        } else {
            "disabled (--no-steam-cef)".to_string()
        };
        Self {
            enabled,
            port,
            reachable: false,
            redirects: 0,
            last_status,
            timeout: Duration::from_millis(IO_TIMEOUT_MS),
        }
    }

    pub fn snapshot(&self) -> SteamCefSnapshot {
        SteamCefSnapshot {
            port: self.port,
            reachable: self.reachable,
            status: self.last_status.clone(),
            redirects: self.redirects,
        }
    }

    pub fn poll(
        &mut self,
        steam_running: bool,
        paused: bool,
        blocked_url_paths: &[String],
    ) -> Vec<CefRedirectEvent> {
        if !self.enabled {
            self.reachable = false;
            self.last_status = "disabled (--no-steam-cef)".to_string();
            return Vec::new();
        }
        if paused {
            self.last_status = format!("paused (port {})", self.port);
            return Vec::new();
        }
        if !steam_running {
            self.reachable = false;
            self.last_status = format!("idle (Steam not running, port {})", self.port);
            return Vec::new();
        }
        if blocked_url_paths.is_empty() {
            self.last_status = format!("idle (no URL-path rules, port {})", self.port);
            return Vec::new();
        }

        let json = match http_get_json(self.port, "/json", self.timeout) {
            Ok(body) => body,
            Err(_) => {
                self.reachable = false;
                self.last_status = format!(
                    "unreachable (port {} — restart Steam after creating {CEF_DEBUG_MARKER})",
                    self.port
                );
                return Vec::new();
            }
        };

        self.reachable = true;
        let targets = match parse_cef_targets(&json) {
            Ok(t) => t,
            Err(e) => {
                self.last_status = format!("parse error (port {}): {e}", self.port);
                return Vec::new();
            }
        };

        let matched = find_matching_targets(&targets, blocked_url_paths);
        let mut events = Vec::new();
        for (target, rule) in matched {
            match send_cdp_navigate(&target.web_socket_debugger_url, STEAM_STORE_HOME, self.timeout)
            {
                Ok(()) => {
                    self.redirects += 1;
                    events.push(CefRedirectEvent {
                        target_url: target.url.clone(),
                        matched_rule: rule,
                        error: None,
                    });
                }
                Err(e) => {
                    events.push(CefRedirectEvent {
                        target_url: target.url.clone(),
                        matched_rule: rule,
                        error: Some(e.to_string()),
                    });
                }
            }
        }

        self.last_status = format!(
            "reachable (port {}, {} target(s), {} redirect(s))",
            self.port,
            targets.len(),
            self.redirects
        );
        events
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::*;

    fn unmask_ws_text_frame(buf: &[u8]) -> String {
        assert!(buf.len() >= 6);
        assert_eq!(buf[0], 0x81);
        let len_byte = buf[1] & 0x7F;
        let (len, offset) = if len_byte <= 125 {
            (len_byte as usize, 2)
        } else if len_byte == 126 {
            (u16::from_be_bytes([buf[2], buf[3]]) as usize, 4)
        } else {
            panic!("unexpected extended payload length in test");
        };
        let mask = &buf[offset..offset + 4];
        let payload = &buf[offset + 4..offset + 4 + len];
        let decoded: Vec<u8> = payload
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ mask[i % 4])
            .collect();
        String::from_utf8(decoded).unwrap()
    }

    #[test]
    fn matches_adult_only_and_preferences_and_spares_app_pages() {
        let rules = vec![
            "store.steampowered.com/adultonly".to_string(),
            "store.steampowered.com/account/preferences".to_string(),
        ];
        let targets = vec![
            CefTarget {
                id: "1".into(),
                target_type: "page".into(),
                title: "Steam".into(),
                url: "https://store.steampowered.com/adultonly/?l=spanish".into(),
                web_socket_debugger_url: "ws://127.0.0.1:8080/devtools/page/1".into(),
            },
            CefTarget {
                id: "2".into(),
                target_type: "page".into(),
                title: "Dota 2".into(),
                url: "https://store.steampowered.com/app/570/Dota_2/".into(),
                web_socket_debugger_url: "ws://127.0.0.1:8080/devtools/page/2".into(),
            },
            CefTarget {
                id: "3".into(),
                target_type: "page".into(),
                title: "Prefs".into(),
                url: "https://www.store.steampowered.com/account/preferences/".into(),
                web_socket_debugger_url: "ws://127.0.0.1:8080/devtools/page/3".into(),
            },
        ];

        let matched = find_matching_targets(&targets, &rules);
        assert_eq!(matched.len(), 2);
        assert_eq!(matched[0].0.id, "1");
        assert_eq!(matched[1].0.id, "3");
    }

    #[test]
    fn rejects_non_loopback_websocket_urls() {
        assert!(parse_loopback_ws_url("ws://127.0.0.1:8080/devtools/page/1").is_ok());
        assert!(parse_loopback_ws_url("ws://localhost:8080/devtools/page/1").is_ok());
        assert!(parse_loopback_ws_url("ws://192.168.1.5:8080/devtools/page/1").is_err());
        assert!(parse_loopback_ws_url("wss://evil.example/devtools/page/1").is_err());
    }

    #[test]
    fn mock_server_parses_targets_and_sends_cdp_navigate() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let received_cdp = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = Arc::clone(&received_cdp);

        let server = thread::spawn(move || {
            // Connection 1: HTTP GET /json
            let (mut s1, _) = listener.accept().unwrap();
            let mut req1 = [0u8; 512];
            let _ = s1.read(&mut req1);
            let json_body = serde_json::json!([
                {
                    "id": "bad",
                    "type": "page",
                    "title": "Steam",
                    "url": "https://store.steampowered.com/adultonly/?l=spanish",
                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/bad")
                },
                {
                    "id": "ok",
                    "type": "page",
                    "title": "Dota 2",
                    "url": "https://store.steampowered.com/app/570/Dota_2/",
                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/ok")
                }
            ])
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                json_body.len(),
                json_body
            );
            s1.write_all(resp.as_bytes()).unwrap();
            s1.flush().unwrap();

            // Connection 2: WebSocket upgrade + CDP frame for target "bad"
            let (mut s2, _) = listener.accept().unwrap();
            let mut req2 = Vec::new();
            let mut b = [0u8; 1];
            while req2.len() < 4096 {
                if s2.read(&mut b).unwrap() == 0 {
                    break;
                }
                req2.push(b[0]);
                if req2.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let req2_str = String::from_utf8_lossy(&req2);
            assert!(req2_str.contains("GET /devtools/page/bad "));
            s2.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            )
            .unwrap();
            s2.flush().unwrap();

            let mut frame = vec![0u8; 512];
            let n = s2.read(&mut frame).unwrap();
            let decoded = unmask_ws_text_frame(&frame[..n]);
            captured.lock().unwrap().push(decoded);
        });

        let mut watcher = SteamCefWatcher::new(true, port);
        let rules = vec!["store.steampowered.com/adultonly".to_string()];
        let events = watcher.poll(true, false, &rules);
        server.join().unwrap();

        assert_eq!(events.len(), 1);
        assert!(events[0].error.is_none());
        assert_eq!(events[0].matched_rule, "store.steampowered.com/adultonly");
        assert!(watcher.snapshot().reachable);
        assert_eq!(watcher.snapshot().redirects, 1);

        let msgs = received_cdp.lock().unwrap();
        assert_eq!(msgs.len(), 1);
        let parsed: serde_json::Value = serde_json::from_str(&msgs[0]).unwrap();
        assert_eq!(parsed["method"], "Page.navigate");
        assert_eq!(parsed["params"]["url"], STEAM_STORE_HOME);
    }

    #[test]
    fn ensure_debug_file_respects_dry_run_and_creates_in_live_mode() {
        let nonce = generate_nonce_hex().unwrap();
        let dir = std::env::temp_dir().join(format!("dg-cef-test-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        let marker = dir.join(CEF_DEBUG_MARKER);

        // Dry-run leaves directory untouched
        assert_eq!(
            ensure_cef_debug_file(Some(&dir), true).unwrap(),
            CefFileState::DryRunSkipped
        );
        assert!(!marker.exists());

        // Live creates marker, second call reports AlreadyPresent
        assert_eq!(
            ensure_cef_debug_file(Some(&dir), false).unwrap(),
            CefFileState::Created(marker.clone())
        );
        assert!(marker.exists());
        assert_eq!(
            ensure_cef_debug_file(Some(&dir), false).unwrap(),
            CefFileState::AlreadyPresent(marker.clone())
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
