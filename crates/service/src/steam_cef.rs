use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Deserialize;
use shared::hmac_util::generate_nonce_hex;
use shared::schema::unix_now_secs;
use shared::url_path::url_matches_blocked_path;

pub const DEFAULT_STEAM_CEF_PORT: u16 = 8080;
pub const STEAM_STORE_HOME: &str = "https://store.steampowered.com/";
pub const CEF_DEBUG_MARKER: &str = ".cef-enable-remote-debugging";
pub const IO_TIMEOUT_MS: u64 = 500;
pub const RECONNECT_BACKOFF_MIN_SECS: u64 = 3;
pub const RECONNECT_BACKOFF_MAX_SECS: u64 = 5;
const TARGET_REDIRECT_COOLDOWN_MS: u64 = 2_000;
const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;
const WS_READ_SLICE_MS: u64 = 500;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct CefVersionInfo {
    #[serde(default, rename = "webSocketDebuggerUrl")]
    pub web_socket_debugger_url: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct CefTargetInfo {
    #[serde(default, rename = "targetId")]
    pub target_id: String,
    #[serde(default, rename = "type")]
    pub target_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CefRedirectEvent {
    pub target_url: String,
    pub matched_rule: String,
    pub timestamp: u64,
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

/// Extracts the browser-level `webSocketDebuggerUrl` from `/json/version` and
/// validates that it points to loopback (`127.0.0.1` or `localhost`).
pub fn parse_version_ws_url(raw_json: &str) -> Result<String, String> {
    let info: CefVersionInfo = serde_json::from_str(raw_json)
        .map_err(|e| format!("invalid CEF /json/version payload: {e}"))?;
    let ws_url = info.web_socket_debugger_url.trim().to_string();
    if ws_url.is_empty() {
        return Err("CEF /json/version missing webSocketDebuggerUrl".to_string());
    }
    parse_loopback_ws_url(&ws_url)?;
    Ok(ws_url)
}

/// Matches a single CDP `TargetInfo` against `blocked_url_paths`.
/// Only `"page"` targets (or empty `type`) are inspected; normal URLs return `None`.
pub fn match_target_info(
    info: &CefTargetInfo,
    blocked_url_paths: &[String],
) -> Option<String> {
    if !info.target_type.is_empty() && !info.target_type.eq_ignore_ascii_case("page") {
        return None;
    }
    if info.target_id.trim().is_empty() || info.url.trim().is_empty() {
        return None;
    }
    for rule in blocked_url_paths {
        if url_matches_blocked_path(&info.url, rule) {
            return Some(rule.clone());
        }
    }
    None
}

/// Parsed subset of incoming CDP messages handled by the browser-level WebSocket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CdpIncoming {
    TargetEvent {
        event: String,
        target_info: CefTargetInfo,
    },
    TargetsList {
        id: u64,
        targets: Vec<CefTargetInfo>,
    },
    AttachResult {
        id: u64,
        session_id: String,
    },
    CommandError {
        id: u64,
        message: String,
    },
    Ignored,
}

/// Parses a raw CDP JSON message received on the browser-level WebSocket.
pub fn parse_cdp_message(raw_json: &str) -> Result<CdpIncoming, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|e| format!("invalid CDP JSON: {e}"))?;

    if let Some(method) = val.get("method").and_then(|v| v.as_str()) {
        if method == "Target.targetCreated" || method == "Target.targetInfoChanged" {
            let Some(ti_val) = val.get("params").and_then(|p| p.get("targetInfo")) else {
                return Ok(CdpIncoming::Ignored);
            };
            let target_info: CefTargetInfo = serde_json::from_value(ti_val.clone())
                .map_err(|e| format!("invalid targetInfo in {method}: {e}"))?;
            return Ok(CdpIncoming::TargetEvent {
                event: method.to_string(),
                target_info,
            });
        }
        return Ok(CdpIncoming::Ignored);
    }

    let Some(id) = val.get("id").and_then(|v| v.as_u64()) else {
        return Ok(CdpIncoming::Ignored);
    };

    if let Some(err) = val.get("error") {
        let message = err
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown CDP error")
            .to_string();
        return Ok(CdpIncoming::CommandError { id, message });
    }

    if let Some(result) = val.get("result") {
        if let Some(session_id) = result.get("sessionId").and_then(|s| s.as_str()) {
            return Ok(CdpIncoming::AttachResult {
                id,
                session_id: session_id.to_string(),
            });
        }
        if let Some(arr) = result.get("targetInfos") {
            let targets: Vec<CefTargetInfo> = serde_json::from_value(arr.clone())
                .map_err(|e| format!("invalid targetInfos in Target.getTargets: {e}"))?;
            return Ok(CdpIncoming::TargetsList { id, targets });
        }
    }

    Ok(CdpIncoming::Ignored)
}

pub fn build_set_discover_targets_cmd(id: u64) -> String {
    serde_json::json!({
        "id": id,
        "method": "Target.setDiscoverTargets",
        "params": { "discover": true }
    })
    .to_string()
}

pub fn build_get_targets_cmd(id: u64) -> String {
    serde_json::json!({
        "id": id,
        "method": "Target.getTargets"
    })
    .to_string()
}

pub fn build_attach_to_target_cmd(id: u64, target_id: &str) -> String {
    serde_json::json!({
        "id": id,
        "method": "Target.attachToTarget",
        "params": {
            "targetId": target_id,
            "flatten": true
        }
    })
    .to_string()
}

pub fn build_page_navigate_cmd(id: u64, session_id: &str, destination: &str) -> String {
    serde_json::json!({
        "id": id,
        "sessionId": session_id,
        "method": "Page.navigate",
        "params": { "url": destination }
    })
    .to_string()
}

pub fn build_detach_from_target_cmd(id: u64, session_id: &str) -> String {
    serde_json::json!({
        "id": id,
        "method": "Target.detachFromTarget",
        "params": { "sessionId": session_id }
    })
    .to_string()
}

#[derive(Debug, Clone)]
struct PendingAttach {
    target_id: String,
    target_url: String,
    matched_rule: String,
    timestamp: u64,
}

/// Pure, deterministic protocol state machine driving the persistent
/// browser-level CDP WebSocket session.
#[derive(Default)]
pub struct CdpSessionState {
    next_id: u64,
    get_targets_id: Option<u64>,
    pending_attaches: HashMap<u64, PendingAttach>,
    in_flight_targets: HashMap<String, u64>,
    recent_redirects: HashMap<String, (String, Instant)>,
}

impl CdpSessionState {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            get_targets_id: None,
            pending_attaches: HashMap::new(),
            in_flight_targets: HashMap::new(),
            recent_redirects: HashMap::new(),
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    /// Returns the initial discovery commands to send right after WebSocket upgrade.
    pub fn initial_commands(&mut self) -> Vec<String> {
        let discover_id = self.alloc_id();
        let get_id = self.alloc_id();
        self.get_targets_id = Some(get_id);
        vec![
            build_set_discover_targets_cmd(discover_id),
            build_get_targets_cmd(get_id),
        ]
    }

    fn evaluate_target(
        &mut self,
        info: &CefTargetInfo,
        blocked_url_paths: &[String],
        now: Instant,
        commands: &mut Vec<String>,
    ) {
        let Some(matched_rule) = match_target_info(info, blocked_url_paths) else {
            // If a previously redirected target moved to an allowed URL, clear its cooldown.
            self.recent_redirects.remove(&info.target_id);
            return;
        };

        if self.in_flight_targets.contains_key(&info.target_id) {
            return;
        }

        let cooldown = Duration::from_millis(TARGET_REDIRECT_COOLDOWN_MS);
        if let Some((prev_url, prev_at)) = self.recent_redirects.get(&info.target_id) {
            if prev_url.eq_ignore_ascii_case(&info.url) && now.duration_since(*prev_at) < cooldown {
                return;
            }
        }

        let attach_id = self.alloc_id();
        self.in_flight_targets
            .insert(info.target_id.clone(), attach_id);
        self.pending_attaches.insert(
            attach_id,
            PendingAttach {
                target_id: info.target_id.clone(),
                target_url: info.url.clone(),
                matched_rule,
                timestamp: unix_now_secs(),
            },
        );
        commands.push(build_attach_to_target_cmd(attach_id, &info.target_id));
    }

    /// Feeds one incoming CDP JSON text message into the session state machine.
    /// Returns outgoing CDP command frames to send and any redirect events to record.
    pub fn handle_message(
        &mut self,
        raw_json: &str,
        blocked_url_paths: &[String],
        now: Instant,
    ) -> Result<(Vec<String>, Vec<CefRedirectEvent>), String> {
        let incoming = parse_cdp_message(raw_json)?;
        let mut commands = Vec::new();
        let mut events = Vec::new();

        // Opportunistically prune expired redirect cooldown entries.
        let cooldown = Duration::from_millis(TARGET_REDIRECT_COOLDOWN_MS);
        self.recent_redirects
            .retain(|_, (_, at)| now.duration_since(*at) < cooldown);

        match incoming {
            CdpIncoming::TargetEvent { target_info, .. } => {
                self.evaluate_target(&target_info, blocked_url_paths, now, &mut commands);
            }
            CdpIncoming::TargetsList { id, targets } => {
                if self.get_targets_id == Some(id) {
                    self.get_targets_id = None;
                }
                for info in targets {
                    self.evaluate_target(&info, blocked_url_paths, now, &mut commands);
                }
            }
            CdpIncoming::AttachResult { id, session_id } => {
                if let Some(pending) = self.pending_attaches.remove(&id) {
                    self.in_flight_targets.remove(&pending.target_id);
                    self.recent_redirects
                        .insert(pending.target_id.clone(), (pending.target_url.clone(), now));

                    let nav_id = self.alloc_id();
                    let detach_id = self.alloc_id();
                    commands.push(build_page_navigate_cmd(nav_id, &session_id, STEAM_STORE_HOME));
                    commands.push(build_detach_from_target_cmd(detach_id, &session_id));

                    events.push(CefRedirectEvent {
                        target_url: pending.target_url,
                        matched_rule: pending.matched_rule,
                        timestamp: pending.timestamp,
                        error: None,
                    });
                }
            }
            CdpIncoming::CommandError { id, message } => {
                if self.get_targets_id == Some(id) {
                    self.get_targets_id = None;
                }
                if let Some(pending) = self.pending_attaches.remove(&id) {
                    self.in_flight_targets.remove(&pending.target_id);
                    events.push(CefRedirectEvent {
                        target_url: pending.target_url,
                        matched_rule: pending.matched_rule,
                        timestamp: pending.timestamp,
                        error: Some(message),
                    });
                }
            }
            CdpIncoming::Ignored => {}
        }

        Ok((commands, events))
    }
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

fn parse_content_length(headers: &str) -> Option<usize> {
    for line in headers.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                return value.trim().parse::<usize>().ok();
            }
        }
    }
    None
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

    let mut raw = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let mut hdr_end: Option<usize> = None;
    let mut content_len: Option<usize> = None;
    let mut is_chunked = false;

    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&chunk[..n]);
                if hdr_end.is_none() {
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        hdr_end = Some(pos);
                        let headers = String::from_utf8_lossy(&raw[..pos]);
                        content_len = parse_content_length(&headers);
                        is_chunked = headers
                            .to_ascii_lowercase()
                            .contains("transfer-encoding: chunked");
                    }
                }
                if let (Some(pos), Some(expected)) = (hdr_end, content_len) {
                    if raw.len() >= pos + 4 + expected {
                        break;
                    }
                }
                if raw.len() > 1024 * 1024 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "HTTP response from Steam CEF exceeded 1 MiB",
                    ));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if hdr_end.is_some()
                    && matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) =>
            {
                break;
            }
            Err(e) => return Err(e),
        }
    }

    let Some(pos) = hdr_end else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete HTTP response from Steam CEF port",
        ));
    };

    let headers = String::from_utf8_lossy(&raw[..pos]);
    let status_line = headers.lines().next().unwrap_or("");
    if !status_line.contains(" 200") {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("unexpected HTTP status from Steam CEF: {status_line}"),
        ));
    }

    let body = &raw[pos + 4..];
    if is_chunked {
        Ok(decode_chunked_body(body))
    } else if let Some(expected) = content_len {
        let end = expected.min(body.len());
        Ok(String::from_utf8_lossy(&body[..end]).to_string())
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

fn build_ws_masked_frame(opcode: u8, payload: &[u8], mask_key: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | (opcode & 0x0F)); // FIN + opcode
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

fn random_mask() -> [u8; 4] {
    let seed = random_bytes_16();
    [seed[0], seed[1], seed[2], seed[3]]
}

fn ws_send_frame<W: Write>(writer: &mut W, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let frame = build_ws_masked_frame(opcode, payload, random_mask());
    writer.write_all(&frame)?;
    writer.flush()
}

fn ws_send_text<W: Write>(writer: &mut W, text: &str) -> io::Result<()> {
    ws_send_frame(writer, 0x1, text.as_bytes())
}

enum WsEvent {
    Idle,
    Text(String),
    Ping(Vec<u8>),
    Closed,
}

fn read_exact_retrying<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<()> {
    let mut filled = 0usize;
    let mut timeouts = 0u32;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "WebSocket closed mid-frame",
                ));
            }
            Ok(n) => {
                filled += n;
                timeouts = 0;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)
                    && timeouts < 10 =>
            {
                timeouts += 1;
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Reads the next complete WebSocket message (handling fragmentation and
/// interleaved control frames). Returns `WsEvent::Idle` only on a clean read
/// timeout before a frame begins.
fn ws_read_message<RW: Read + Write>(
    stream: &mut RW,
    frag_buf: &mut Vec<u8>,
) -> io::Result<WsEvent> {
    loop {
        let mut first = [0u8; 1];
        match stream.read(&mut first) {
            Ok(0) => return Ok(WsEvent::Closed),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                return Ok(WsEvent::Idle);
            }
            Err(e) => return Err(e),
        }

        let mut second = [0u8; 1];
        read_exact_retrying(stream, &mut second)?;

        let fin = (first[0] & 0x80) != 0;
        let opcode = first[0] & 0x0F;
        let masked = (second[0] & 0x80) != 0;
        let len_code = second[0] & 0x7F;

        let payload_len: usize = match len_code {
            0..=125 => len_code as usize,
            126 => {
                let mut ext = [0u8; 2];
                read_exact_retrying(stream, &mut ext)?;
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                read_exact_retrying(stream, &mut ext)?;
                let len_u64 = u64::from_be_bytes(ext);
                if len_u64 > MAX_WS_FRAME_BYTES as u64 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "WebSocket frame exceeded max allowed size",
                    ));
                }
                len_u64 as usize
            }
            _ => unreachable!(),
        };

        if payload_len > MAX_WS_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WebSocket frame exceeded max allowed size",
            ));
        }

        let mask = if masked {
            let mut m = [0u8; 4];
            read_exact_retrying(stream, &mut m)?;
            Some(m)
        } else {
            None
        };

        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 {
            read_exact_retrying(stream, &mut payload)?;
            if let Some(m) = mask {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
        }

        match opcode {
            0x8 => return Ok(WsEvent::Closed),
            0x9 => return Ok(WsEvent::Ping(payload)),
            0xA => continue, // Pong
            0x1 => {
                if fin {
                    frag_buf.clear();
                    let text = String::from_utf8(payload).map_err(|e| {
                        io::Error::new(io::ErrorKind::InvalidData, format!("invalid UTF-8: {e}"))
                    })?;
                    return Ok(WsEvent::Text(text));
                }
                frag_buf.clear();
                frag_buf.extend_from_slice(&payload);
            }
            0x0 => {
                if frag_buf.len().saturating_add(payload.len()) > MAX_WS_FRAME_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "fragmented WebSocket message exceeded max allowed size",
                    ));
                }
                frag_buf.extend_from_slice(&payload);
                if fin {
                    let full = std::mem::take(frag_buf);
                    let text = String::from_utf8(full).map_err(|e| {
                        io::Error::new(io::ErrorKind::InvalidData, format!("invalid UTF-8: {e}"))
                    })?;
                    return Ok(WsEvent::Text(text));
                }
            }
            _ => continue, // ignore binary/unknown frames
        }
    }
}

fn connect_ws_stream(ws_url: &str, connect_timeout: Duration) -> io::Result<TcpStream> {
    let (addr, authority, path) =
        parse_loopback_ws_url(ws_url).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;

    let mut stream = TcpStream::connect_timeout(&addr, connect_timeout)?;
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(connect_timeout))?;
    stream.set_write_timeout(Some(connect_timeout))?;

    let ws_key = base64_encode(&random_bytes_16());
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

    // Read HTTP 101 headers one byte at a time so we never consume bytes from
    // the first incoming WebSocket frame.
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

    stream.set_read_timeout(Some(Duration::from_millis(WS_READ_SLICE_MS)))?;
    Ok(stream)
}

#[derive(Default)]
struct SharedState {
    stop: bool,
    steam_running: bool,
    paused: bool,
    blocked_url_paths: Vec<String>,
    reachable: bool,
    redirects: u64,
    status: String,
    events: VecDeque<CefRedirectEvent>,
}

fn should_stay_connected(st: &SharedState) -> bool {
    !st.stop && st.steam_running && !st.paused && !st.blocked_url_paths.is_empty()
}

fn update_idle_status(st: &mut SharedState, port: u16) {
    st.reachable = false;
    if st.paused {
        st.status = format!("paused (port {port})");
    } else if !st.steam_running {
        st.status = format!("idle (Steam not running, port {port})");
    } else if st.blocked_url_paths.is_empty() {
        st.status = format!("idle (no URL-path rules, port {port})");
    }
}

fn wait_backoff_or_change(
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
    duration: Duration,
) -> bool {
    let (lock, cv) = &**shared;
    let deadline = Instant::now() + duration;
    let mut guard = match lock.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    while should_stay_connected(&guard) {
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let remain = (deadline - now).min(Duration::from_millis(250));
        let (next_guard, _) = match cv.wait_timeout(guard, remain) {
            Ok(res) => res,
            Err(_) => return false,
        };
        guard = next_guard;
    }
    false
}

fn worker_loop(shared: Arc<(Mutex<SharedState>, Condvar)>, port: u16, io_timeout: Duration) {
    let (lock, cv) = &*shared;
    let mut backoff = Duration::from_secs(RECONNECT_BACKOFF_MIN_SECS);

    loop {
        // Wait until active (Steam running, not paused, at least one rule).
        {
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while !guard.stop && !should_stay_connected(&guard) {
                update_idle_status(&mut guard, port);
                guard = match cv.wait(guard) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if guard.stop {
                return;
            }
        }

        // Fetch /json/version ONLY to discover the browser-level WebSocket URL.
        let ws_url = match http_get_json(port, "/json/version", io_timeout)
            .map_err(|e| e.to_string())
            .and_then(|body| parse_version_ws_url(&body))
        {
            Ok(url) => url,
            Err(_) => {
                if let Ok(mut guard) = lock.lock() {
                    guard.reachable = false;
                    if should_stay_connected(&guard) {
                        guard.status = format!(
                            "unreachable (port {port} — restart Steam after creating {CEF_DEBUG_MARKER})"
                        );
                    } else {
                        update_idle_status(&mut guard, port);
                    }
                }
                if !wait_backoff_or_change(&shared, backoff) {
                    backoff = Duration::from_secs(RECONNECT_BACKOFF_MIN_SECS);
                    continue;
                }
                backoff = Duration::from_secs(RECONNECT_BACKOFF_MAX_SECS);
                continue;
            }
        };

        let mut stream = match connect_ws_stream(&ws_url, io_timeout) {
            Ok(s) => s,
            Err(_) => {
                if let Ok(mut guard) = lock.lock() {
                    guard.reachable = false;
                    if should_stay_connected(&guard) {
                        guard.status = format!("ws connect failed (port {port}, retrying)");
                    }
                }
                if !wait_backoff_or_change(&shared, backoff) {
                    backoff = Duration::from_secs(RECONNECT_BACKOFF_MIN_SECS);
                    continue;
                }
                backoff = Duration::from_secs(RECONNECT_BACKOFF_MAX_SECS);
                continue;
            }
        };

        // Connected: reset retry backoff and enable passive target discovery.
        backoff = Duration::from_secs(RECONNECT_BACKOFF_MIN_SECS);
        let mut session = CdpSessionState::new();
        let mut init_ok = true;
        for cmd in session.initial_commands() {
            if ws_send_text(&mut stream, &cmd).is_err() {
                init_ok = false;
                break;
            }
        }
        if !init_ok {
            let _ = wait_backoff_or_change(&shared, backoff);
            continue;
        }

        if let Ok(mut guard) = lock.lock() {
            guard.reachable = true;
            guard.status = format!(
                "connected (port {port}, persistent WS, {} redirect(s))",
                guard.redirects
            );
        }

        let mut frag_buf = Vec::new();
        let mut disconnected_unexpectedly = false;

        loop {
            let rules = match lock.lock() {
                Ok(guard) => {
                    if !should_stay_connected(&guard) {
                        break;
                    }
                    guard.blocked_url_paths.clone()
                }
                Err(_) => return,
            };

            match ws_read_message(&mut stream, &mut frag_buf) {
                Ok(WsEvent::Idle) => continue,
                Ok(WsEvent::Ping(payload)) => {
                    if ws_send_frame(&mut stream, 0xA, &payload).is_err() {
                        disconnected_unexpectedly = true;
                        break;
                    }
                }
                Ok(WsEvent::Text(text)) => {
                    let now = Instant::now();
                    if let Ok((cmds, events)) = session.handle_message(&text, &rules, now) {
                        for cmd in cmds {
                            if ws_send_text(&mut stream, &cmd).is_err() {
                                disconnected_unexpectedly = true;
                                break;
                            }
                        }
                        if !events.is_empty() {
                            if let Ok(mut guard) = lock.lock() {
                                for ev in events {
                                    if ev.error.is_none() {
                                        guard.redirects += 1;
                                    }
                                    guard.events.push_back(ev);
                                }
                                guard.status = format!(
                                    "connected (port {port}, persistent WS, {} redirect(s))",
                                    guard.redirects
                                );
                            }
                        }
                        if disconnected_unexpectedly {
                            break;
                        }
                    }
                }
                Ok(WsEvent::Closed) | Err(_) => {
                    disconnected_unexpectedly = true;
                    break;
                }
            }
        }

        // Best-effort RFC 6455 clean close frame.
        let _ = ws_send_frame(&mut stream, 0x8, &[]);
        drop(stream);

        if let Ok(mut guard) = lock.lock() {
            if !should_stay_connected(&guard) {
                update_idle_status(&mut guard, port);
                backoff = Duration::from_secs(RECONNECT_BACKOFF_MIN_SECS);
                continue;
            }
            guard.reachable = false;
            guard.status = format!("disconnected (port {port}, reconnecting)");
        }

        if disconnected_unexpectedly {
            let _ = wait_backoff_or_change(&shared, backoff);
            backoff = Duration::from_secs(RECONNECT_BACKOFF_MAX_SECS);
        }
    }
}

pub struct SteamCefWatcher {
    enabled: bool,
    port: u16,
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl SteamCefWatcher {
    pub fn new(enabled: bool, port: u16) -> Self {
        let initial_status = if enabled {
            format!("idle (port {port}, waiting for Steam)")
        } else {
            "disabled (--no-steam-cef)".to_string()
        };
        let state = SharedState {
            status: initial_status,
            ..SharedState::default()
        };
        let shared = Arc::new((Mutex::new(state), Condvar::new()));
        let worker = if enabled {
            let shared_bg = Arc::clone(&shared);
            let timeout = Duration::from_millis(IO_TIMEOUT_MS);
            Some(thread::spawn(move || worker_loop(shared_bg, port, timeout)))
        } else {
            None
        };

        Self {
            enabled,
            port,
            shared,
            worker,
        }
    }

    pub fn snapshot(&self) -> SteamCefSnapshot {
        let (lock, _) = &*self.shared;
        match lock.lock() {
            Ok(guard) => SteamCefSnapshot {
                port: self.port,
                reachable: guard.reachable,
                status: guard.status.clone(),
                redirects: guard.redirects,
            },
            Err(_) => SteamCefSnapshot {
                port: self.port,
                reachable: false,
                status: "error (state lock poisoned)".to_string(),
                redirects: 0,
            },
        }
    }

    /// Updates watcher run state (non-blocking) and drains any redirect events
    /// emitted by the persistent browser-level WebSocket thread.
    pub fn poll(
        &mut self,
        steam_running: bool,
        paused: bool,
        blocked_url_paths: &[String],
    ) -> Vec<CefRedirectEvent> {
        if !self.enabled {
            return Vec::new();
        }

        let (lock, cv) = &*self.shared;
        let mut events = Vec::new();
        let mut notify = false;

        if let Ok(mut guard) = lock.lock() {
            if guard.steam_running != steam_running
                || guard.paused != paused
                || guard.blocked_url_paths != blocked_url_paths
            {
                guard.steam_running = steam_running;
                guard.paused = paused;
                guard.blocked_url_paths = blocked_url_paths.to_vec();
                if !should_stay_connected(&guard) && !guard.reachable {
                    update_idle_status(&mut guard, self.port);
                }
                notify = true;
            }
            while let Some(ev) = guard.events.pop_front() {
                events.push(ev);
            }
        }

        if notify {
            cv.notify_all();
        }
        events
    }
}

impl Drop for SteamCefWatcher {
    fn drop(&mut self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.stop = true;
        }
        cv.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;

    use super::*;

    fn unmask_ws_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut hdr = [0u8; 2];
        stream.read_exact(&mut hdr).unwrap();
        let opcode = hdr[0] & 0x0F;
        let masked = (hdr[1] & 0x80) != 0;
        let len_code = hdr[1] & 0x7F;
        let len = match len_code {
            0..=125 => len_code as usize,
            126 => {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext).unwrap();
                u16::from_be_bytes(ext) as usize
            }
            _ => panic!("unexpected extended payload length in test"),
        };
        let mask = if masked {
            let mut m = [0u8; 4];
            stream.read_exact(&mut m).unwrap();
            Some(m)
        } else {
            None
        };
        let mut payload = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut payload).unwrap();
            if let Some(m) = mask {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
        }
        (opcode, payload)
    }

    fn send_unmasked_server_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
        let mut frame = Vec::with_capacity(payload.len() + 4);
        frame.push(0x80 | (opcode & 0x0F));
        if payload.len() <= 125 {
            frame.push(payload.len() as u8);
        } else if payload.len() <= u16::MAX as usize {
            frame.push(126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            panic!("payload too large for test helper");
        }
        frame.extend_from_slice(payload);
        stream.write_all(&frame).unwrap();
        stream.flush().unwrap();
    }

    #[test]
    fn parses_version_ws_url_and_rejects_non_loopback() {
        let ok = r#"{"Browser":"Chrome/126","webSocketDebuggerUrl":"ws://127.0.0.1:8080/devtools/browser/abc"}"#;
        assert_eq!(
            parse_version_ws_url(ok).unwrap(),
            "ws://127.0.0.1:8080/devtools/browser/abc"
        );
        assert!(parse_loopback_ws_url("ws://localhost:8080/devtools/browser/abc").is_ok());

        let remote = r#"{"webSocketDebuggerUrl":"ws://192.168.1.5:8080/devtools/browser/abc"}"#;
        assert!(parse_version_ws_url(remote).is_err());

        let wss = r#"{"webSocketDebuggerUrl":"wss://evil.example/devtools/browser/abc"}"#;
        assert!(parse_version_ws_url(wss).is_err());

        assert!(parse_version_ws_url(r#"{"Browser":"Chrome/126"}"#).is_err());
    }

    #[test]
    fn parses_target_created_and_info_changed_and_ignores_app_urls() {
        let rules = vec![
            "store.steampowered.com/adultonly".to_string(),
            "store.steampowered.com/account/preferences".to_string(),
        ];
        let mut session = CdpSessionState::new();
        let init = session.initial_commands();
        assert_eq!(init.len(), 2);
        let init_discover: serde_json::Value = serde_json::from_str(&init[0]).unwrap();
        assert_eq!(init_discover["method"], "Target.setDiscoverTargets");
        assert_eq!(init_discover["params"]["discover"], true);
        let init_get: serde_json::Value = serde_json::from_str(&init[1]).unwrap();
        assert_eq!(init_get["method"], "Target.getTargets");

        let now = Instant::now();

        // Normal /app/... URL via Target.targetCreated -> MUST NOT call attachToTarget
        let app_created = serde_json::json!({
            "method": "Target.targetCreated",
            "params": {
                "targetInfo": {
                    "targetId": "tgt-app",
                    "type": "page",
                    "title": "Dota 2 on Steam",
                    "url": "https://store.steampowered.com/app/570/Dota_2/"
                }
            }
        })
        .to_string();
        let (cmds, events) = session.handle_message(&app_created, &rules, now).unwrap();
        assert!(cmds.is_empty(), "normal /app/ URL must not trigger attachToTarget");
        assert!(events.is_empty());

        // Normal /app/... URL via Target.targetInfoChanged -> MUST NOT call attachToTarget
        let app_changed = serde_json::json!({
            "method": "Target.targetInfoChanged",
            "params": {
                "targetInfo": {
                    "targetId": "tgt-app",
                    "type": "page",
                    "title": "CS2",
                    "url": "https://store.steampowered.com/app/730/CounterStrike_2/"
                }
            }
        })
        .to_string();
        let (cmds, events) = session.handle_message(&app_changed, &rules, now).unwrap();
        assert!(cmds.is_empty(), "normal /app/ URL must not trigger attachToTarget");
        assert!(events.is_empty());

        // Non-page target with blocked URL -> ignored
        let worker_created = serde_json::json!({
            "method": "Target.targetCreated",
            "params": {
                "targetInfo": {
                    "targetId": "tgt-sw",
                    "type": "service_worker",
                    "title": "sw",
                    "url": "https://store.steampowered.com/adultonly/"
                }
            }
        })
        .to_string();
        let (cmds, _) = session.handle_message(&worker_created, &rules, now).unwrap();
        assert!(cmds.is_empty());

        // Blocked /adultonly/ via Target.targetInfoChanged -> attachToTarget(flatten: true)
        let blocked_changed = serde_json::json!({
            "method": "Target.targetInfoChanged",
            "params": {
                "targetInfo": {
                    "targetId": "tgt-bad",
                    "type": "page",
                    "title": "Adult Only",
                    "url": "https://store.steampowered.com/adultonly/?l=spanish"
                }
            }
        })
        .to_string();
        let (cmds, events) = session.handle_message(&blocked_changed, &rules, now).unwrap();
        assert_eq!(cmds.len(), 1);
        assert!(events.is_empty());
        let attach: serde_json::Value = serde_json::from_str(&cmds[0]).unwrap();
        assert_eq!(attach["method"], "Target.attachToTarget");
        assert_eq!(attach["params"]["targetId"], "tgt-bad");
        assert_eq!(attach["params"]["flatten"], true);
        let attach_id = attach["id"].as_u64().unwrap();

        // Attach response -> Page.navigate with flat sessionId + Target.detachFromTarget
        let attach_reply = serde_json::json!({
            "id": attach_id,
            "result": { "sessionId": "sess-flat-42" }
        })
        .to_string();
        let (cmds, events) = session.handle_message(&attach_reply, &rules, now).unwrap();
        assert_eq!(cmds.len(), 2);
        let nav: serde_json::Value = serde_json::from_str(&cmds[0]).unwrap();
        assert_eq!(nav["method"], "Page.navigate");
        assert_eq!(nav["sessionId"], "sess-flat-42");
        assert_eq!(nav["params"]["url"], STEAM_STORE_HOME);

        let detach: serde_json::Value = serde_json::from_str(&cmds[1]).unwrap();
        assert_eq!(detach["method"], "Target.detachFromTarget");
        assert_eq!(detach["params"]["sessionId"], "sess-flat-42");

        assert_eq!(events.len(), 1);
        assert_eq!(events[0].matched_rule, "store.steampowered.com/adultonly");
        assert_eq!(
            events[0].target_url,
            "https://store.steampowered.com/adultonly/?l=spanish"
        );
        assert!(events[0].error.is_none());
        assert!(events[0].timestamp > 0);
    }

    #[test]
    fn get_targets_catches_preopened_blocked_tab_and_ignores_normal_tab() {
        let rules = vec!["store.steampowered.com/account/preferences".to_string()];
        let mut session = CdpSessionState::new();
        let init = session.initial_commands();
        let get_id = serde_json::from_str::<serde_json::Value>(&init[1]).unwrap()["id"]
            .as_u64()
            .unwrap();

        let reply = serde_json::json!({
            "id": get_id,
            "result": {
                "targetInfos": [
                    {
                        "targetId": "ok-1",
                        "type": "page",
                        "title": "Dota 2",
                        "url": "https://store.steampowered.com/app/570/Dota_2/"
                    },
                    {
                        "targetId": "prefs-1",
                        "type": "page",
                        "title": "Preferences",
                        "url": "https://www.store.steampowered.com/account/preferences/"
                    }
                ]
            }
        })
        .to_string();

        let (cmds, _) = session
            .handle_message(&reply, &rules, Instant::now())
            .unwrap();
        assert_eq!(cmds.len(), 1);
        let attach: serde_json::Value = serde_json::from_str(&cmds[0]).unwrap();
        assert_eq!(attach["method"], "Target.attachToTarget");
        assert_eq!(attach["params"]["targetId"], "prefs-1");
        assert_eq!(attach["params"]["flatten"], true);
    }

    #[test]
    fn persistent_ws_uses_only_json_version_and_handles_multiple_events() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let http_requests = Arc::new(AtomicUsize::new(0));
        let json_list_polled = Arc::new(AtomicBool::new(false));
        let got_pong = Arc::new(AtomicBool::new(false));
        let sent_cmds = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));

        let http_req_srv = Arc::clone(&http_requests);
        let json_list_srv = Arc::clone(&json_list_polled);
        let got_pong_srv = Arc::clone(&got_pong);
        let sent_cmds_srv = Arc::clone(&sent_cmds);

        let server = thread::spawn(move || {
            // Connection 1: HTTP GET /json/version ONLY
            let (mut s1, _) = listener.accept().unwrap();
            s1.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut req1 = [0u8; 512];
            let n = s1.read(&mut req1).unwrap();
            let req1_str = String::from_utf8_lossy(&req1[..n]);
            http_req_srv.fetch_add(1, Ordering::SeqCst);
            assert!(
                req1_str.starts_with("GET /json/version "),
                "expected GET /json/version, got: {req1_str}"
            );
            if req1_str.starts_with("GET /json ") || req1_str.starts_with("GET /json/list ") {
                json_list_srv.store(true, Ordering::SeqCst);
            }
            let body = serde_json::json!({
                "Browser": "Chrome/126",
                "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/browser/test-id")
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            s1.write_all(resp.as_bytes()).unwrap();
            s1.flush().unwrap();

            // Connection 2: single persistent browser-level WebSocket
            let (mut s2, _) = listener.accept().unwrap();
            s2.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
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
            assert!(String::from_utf8_lossy(&req2).contains("GET /devtools/browser/test-id "));
            s2.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            )
            .unwrap();
            s2.flush().unwrap();

            // Expect Target.setDiscoverTargets and Target.getTargets
            let (op1, p1) = unmask_ws_frame(&mut s2);
            assert_eq!(op1, 0x1);
            let v1: serde_json::Value = serde_json::from_slice(&p1).unwrap();
            sent_cmds_srv.lock().unwrap().push(v1);

            let (op2, p2) = unmask_ws_frame(&mut s2);
            assert_eq!(op2, 0x1);
            let v2: serde_json::Value = serde_json::from_slice(&p2).unwrap();
            let get_targets_id = v2["id"].as_u64().unwrap();
            sent_cmds_srv.lock().unwrap().push(v2);

            // Return one pre-opened normal /app/ page -> must NOT attach
            let targets_reply = serde_json::json!({
                "id": get_targets_id,
                "result": {
                    "targetInfos": [{
                        "targetId": "ok-app",
                        "type": "page",
                        "url": "https://store.steampowered.com/app/570/Dota_2/"
                    }]
                }
            })
            .to_string();
            send_unmasked_server_frame(&mut s2, 0x1, targets_reply.as_bytes());

            // Send Ping -> expect Pong
            send_unmasked_server_frame(&mut s2, 0x9, b"hi");
            let (op_pong, p_pong) = unmask_ws_frame(&mut s2);
            assert_eq!(op_pong, 0xA);
            assert_eq!(p_pong, b"hi");
            got_pong_srv.store(true, Ordering::SeqCst);

            // Event 1: blocked /adultonly/ via targetCreated
            let ev1 = serde_json::json!({
                "method": "Target.targetCreated",
                "params": {
                    "targetInfo": {
                        "targetId": "bad-1",
                        "type": "page",
                        "url": "https://store.steampowered.com/adultonly/?l=spanish"
                    }
                }
            })
            .to_string();
            send_unmasked_server_frame(&mut s2, 0x1, ev1.as_bytes());

            let (_, p_att1) = unmask_ws_frame(&mut s2);
            let att1: serde_json::Value = serde_json::from_slice(&p_att1).unwrap();
            assert_eq!(att1["method"], "Target.attachToTarget");
            assert_eq!(att1["params"]["targetId"], "bad-1");
            assert_eq!(att1["params"]["flatten"], true);
            sent_cmds_srv.lock().unwrap().push(att1.clone());

            let att1_reply = serde_json::json!({
                "id": att1["id"],
                "result": { "sessionId": "s-1" }
            })
            .to_string();
            send_unmasked_server_frame(&mut s2, 0x1, att1_reply.as_bytes());

            let (_, p_nav1) = unmask_ws_frame(&mut s2);
            let nav1: serde_json::Value = serde_json::from_slice(&p_nav1).unwrap();
            sent_cmds_srv.lock().unwrap().push(nav1);

            let (_, p_det1) = unmask_ws_frame(&mut s2);
            let det1: serde_json::Value = serde_json::from_slice(&p_det1).unwrap();
            sent_cmds_srv.lock().unwrap().push(det1);

            // Event 2 on SAME persistent WS: /account/preferences via targetInfoChanged
            let ev2 = serde_json::json!({
                "method": "Target.targetInfoChanged",
                "params": {
                    "targetInfo": {
                        "targetId": "bad-2",
                        "type": "page",
                        "url": "https://store.steampowered.com/account/preferences/"
                    }
                }
            })
            .to_string();
            send_unmasked_server_frame(&mut s2, 0x1, ev2.as_bytes());

            let (_, p_att2) = unmask_ws_frame(&mut s2);
            let att2: serde_json::Value = serde_json::from_slice(&p_att2).unwrap();
            assert_eq!(att2["method"], "Target.attachToTarget");
            assert_eq!(att2["params"]["targetId"], "bad-2");
            sent_cmds_srv.lock().unwrap().push(att2.clone());

            let att2_reply = serde_json::json!({
                "id": att2["id"],
                "result": { "sessionId": "s-2" }
            })
            .to_string();
            send_unmasked_server_frame(&mut s2, 0x1, att2_reply.as_bytes());

            let (_, p_nav2) = unmask_ws_frame(&mut s2);
            let nav2: serde_json::Value = serde_json::from_slice(&p_nav2).unwrap();
            sent_cmds_srv.lock().unwrap().push(nav2);

            let (_, p_det2) = unmask_ws_frame(&mut s2);
            let det2: serde_json::Value = serde_json::from_slice(&p_det2).unwrap();
            sent_cmds_srv.lock().unwrap().push(det2);

            // Wait briefly for close frame when client pauses
            let _ = s2.set_read_timeout(Some(Duration::from_secs(3)));
            let (op_close, _) = unmask_ws_frame(&mut s2);
            assert_eq!(op_close, 0x8);
        });

        let mut watcher = SteamCefWatcher::new(true, port);
        let rules = vec![
            "store.steampowered.com/adultonly".to_string(),
            "store.steampowered.com/account/preferences".to_string(),
        ];

        let mut collected = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while collected.len() < 2 && Instant::now() < deadline {
            collected.extend(watcher.poll(true, false, &rules));
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(collected.len(), 2);
        assert_eq!(collected[0].matched_rule, "store.steampowered.com/adultonly");
        assert_eq!(
            collected[1].matched_rule,
            "store.steampowered.com/account/preferences"
        );
        assert!(watcher.snapshot().reachable);
        assert_eq!(watcher.snapshot().redirects, 2);

        // Pausing cleanly closes the persistent WebSocket.
        let _ = watcher.poll(true, true, &rules);
        server.join().unwrap();

        assert_eq!(http_requests.load(Ordering::SeqCst), 1);
        assert!(!json_list_polled.load(Ordering::SeqCst));
        assert!(got_pong.load(Ordering::SeqCst));

        let cmds = sent_cmds.lock().unwrap();
        assert_eq!(cmds[0]["method"], "Target.setDiscoverTargets");
        assert_eq!(cmds[0]["params"]["discover"], true);
        assert_eq!(cmds[1]["method"], "Target.getTargets");
        assert_eq!(cmds[3]["method"], "Page.navigate");
        assert_eq!(cmds[3]["sessionId"], "s-1");
        assert_eq!(cmds[4]["method"], "Target.detachFromTarget");
        assert_eq!(cmds[4]["params"]["sessionId"], "s-1");
        assert_eq!(cmds[6]["method"], "Page.navigate");
        assert_eq!(cmds[6]["sessionId"], "s-2");
        assert_eq!(cmds[7]["method"], "Target.detachFromTarget");
        assert_eq!(cmds[7]["params"]["sessionId"], "s-2");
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
