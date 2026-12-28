use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use shared::ipc::{Request, RequestEnvelope, Response};
use shared::keywords::match_keyword;
use shared::pipe::send_request;
use shared::schema::unix_now_secs;
use shared::youtube::{extract_youtube_video_id, YoutubeBudgetStatus, YoutubeEvalRecord};

pub const POLL_INTERVAL_MS: u64 = 500;
pub const STATUS_REFRESH_SECS: u64 = 5;
pub const CLOSE_COOLDOWN_MS: u64 = 2_500;
pub const YT_PENDING_TTL_SECS: u64 = 30;
pub const YT_VERDICT_TTL_SECS: u64 = 60 * 60; // 1 hour; refreshed while actively playing
pub const YT_ERROR_TTL_SECS: u64 = 15;
pub const YT_RETRY_SOON_TTL_SECS: u64 = 3;
pub const YT_TAB_CLOSE_DELAY_MS: u64 = 1_200;
pub const YT_WIN_CLOSE_DELAY_MS: u64 = 2_000;
pub const YT_WATCH_FLUSH_SECS: u64 = 3;
pub const YT_MAX_TICK_CREDIT_MS: u128 = 2_000;

/// Snapshot of one browser Windows SMTC media session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserMediaSnapshot {
    pub app_id: String,
    pub playing: bool,
    pub title: String,
    pub artist: String,
}

/// Cached unproductive video candidate used to match against SMTC media sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnproductiveCandidate {
    pub video_id: String,
    pub title: Option<String>,
    pub channel_name: Option<String>,
}

const BROWSER_AUMID_TOKENS: &[&str] = &[
    "vivaldi", "chrome", "msedge", "brave", "firefox", "mozilla", "opera",
];

/// Returns `true` when an SMTC `SourceAppUserModelId` belongs to a supported
/// browser (strictly excluding Steam).
pub fn is_browser_aumid(aumid: &str) -> bool {
    let lower = aumid.to_ascii_lowercase();
    if lower.contains("steam") {
        return false;
    }
    BROWSER_AUMID_TOKENS.iter().any(|tok| lower.contains(tok))
}

/// Normalizes a media session or YouTube video title for comparison:
/// trims, lowercases, strips a leading `"(N) "` badge, strips trailing
/// `" - youtube"`, and collapses whitespace.
pub fn normalize_media_title(s: &str) -> String {
    let mut t = s.trim().to_lowercase();
    if let Some(rest) = t.strip_prefix('(') {
        if let Some(close_idx) = rest.find(')') {
            let inside = &rest[..close_idx];
            if !inside.is_empty() && inside.bytes().all(|b| b.is_ascii_digit()) {
                t = rest[close_idx + 1..].trim_start().to_string();
            }
        }
    }
    if let Some(stripped) = t.strip_suffix(" - youtube") {
        t = stripped.trim_end().to_string();
    }
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Returns `true` when a normalized SMTC session title matches a YouTube video title.
pub fn media_titles_match(session_title: &str, video_title: &str) -> bool {
    let a = normalize_media_title(session_title);
    let b = normalize_media_title(video_title);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let min_chars = a.chars().count().min(b.chars().count());
    min_chars >= 10 && (a.contains(&b) || b.contains(&a))
}

fn artist_matches_channel(artist: &str, channel: &str) -> bool {
    let a = artist.trim().to_lowercase();
    let c = channel.trim().to_lowercase();
    if a.is_empty() || c.is_empty() {
        return false;
    }
    if a == c {
        return true;
    }
    a.chars().count().min(c.chars().count()) >= 3 && (a.contains(&c) || c.contains(&a))
}

fn app_id_matches_exe(app_id: &str, exe_name: &str) -> bool {
    let base = exe_name
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(exe_name)
        .trim()
        .to_ascii_lowercase();
    let stem = base.strip_suffix(".exe").unwrap_or(&base);
    !stem.is_empty() && app_id.to_ascii_lowercase().contains(stem)
}

/// Finds an actively **playing** browser SMTC session matching any cached
/// unproductive video candidate. Paused/stopped sessions are strictly ignored.
/// Returns `Some((video_id, session_index))` if found.
pub fn find_playing_unproductive_video(
    sessions: &[BrowserMediaSnapshot],
    candidates: &[UnproductiveCandidate],
    foreground_video_id: Option<&str>,
    foreground_browser_exe: Option<&str>,
) -> Option<(String, usize)> {
    let mut best: Option<(u8, String, usize)> = None;

    for (sess_idx, sess) in sessions.iter().enumerate() {
        if !sess.playing {
            continue;
        }
        let sess_title = sess.title.trim();
        if !sess_title.is_empty() {
            for cand in candidates {
                let Some(cand_title) = cand.title.as_deref() else {
                    continue;
                };
                if !media_titles_match(sess_title, cand_title) {
                    continue;
                }
                let mut score: u8 = 1;
                if foreground_video_id == Some(cand.video_id.as_str()) {
                    score += 4;
                }
                if let Some(ch) = cand.channel_name.as_deref() {
                    if artist_matches_channel(&sess.artist, ch) {
                        score += 2;
                    }
                }
                if best.as_ref().is_none_or(|(b_score, _, _)| score > *b_score) {
                    best = Some((score, cand.video_id.clone(), sess_idx));
                }
            }
        }
    }

    if let Some((_, vid, idx)) = best {
        return Some((vid, idx));
    }

    // Fallback when a playing browser session reports an empty media title:
    // match the foreground unproductive video only if the playing session belongs
    // to that same browser executable.
    if let (Some(fg_vid), Some(fg_exe)) = (foreground_video_id, foreground_browser_exe) {
        if candidates.iter().any(|c| c.video_id == fg_vid) {
            if let Some((sess_idx, _)) = sessions.iter().enumerate().find(|(_, s)| {
                s.playing && s.title.trim().is_empty() && app_id_matches_exe(&s.app_id, fg_exe)
            }) {
                return Some((fg_vid.to_string(), sess_idx));
            }
        }
    }

    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchTickAction {
    Accumulate,
    Flush {
        elapsed_secs: u64,
        video_id: String,
    },
    BlockNow,
}

/// Accumulates sub-second unproductive YouTube watch ticks and decides when to
/// flush whole seconds to `guard-service` or trigger blocking immediately.
#[derive(Debug, Default)]
pub struct UnproductiveWatchAccumulator {
    pending_ms: u128,
    last_video_id: Option<String>,
}

impl UnproductiveWatchAccumulator {
    pub fn on_unproductive_tick(
        &mut self,
        video_id: &str,
        tick_delta: Duration,
        budget: &YoutubeBudgetStatus,
        now_unix: u64,
    ) -> WatchTickAction {
        if budget.is_blocking_at(now_unix) {
            self.pending_ms = 0;
            self.last_video_id = None;
            return WatchTickAction::BlockNow;
        }

        let credit = tick_delta.as_millis().min(YT_MAX_TICK_CREDIT_MS);
        self.pending_ms = self.pending_ms.saturating_add(credit);
        self.last_video_id = Some(video_id.to_string());

        let (effective_used, _, _) = budget.effective_at(now_unix);
        let pending_secs = (self.pending_ms / 1000) as u64;
        if pending_secs >= YT_WATCH_FLUSH_SECS
            || (pending_secs >= 1
                && effective_used.saturating_add(pending_secs) >= budget.limit_secs)
        {
            self.pending_ms %= 1000;
            WatchTickAction::Flush {
                elapsed_secs: pending_secs,
                video_id: video_id.to_string(),
            }
        } else {
            WatchTickAction::Accumulate
        }
    }

    pub fn on_not_watching_unproductive(&mut self) -> Option<(u64, Option<String>)> {
        let pending_secs = (self.pending_ms / 1000) as u64;
        if pending_secs >= 1 {
            self.pending_ms %= 1000;
            let vid = self.last_video_id.take();
            Some((pending_secs, vid))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YoutubeBlockAction {
    NavigateBack,
    CloseTab,
    CloseWindow,
}

/// Pure state-machine helper determining the next progressive block action when
/// a browser window remains on an unproductive YouTube video.
pub fn decide_youtube_block_action(
    attempts: u8,
    elapsed_since_last: Duration,
) -> Option<YoutubeBlockAction> {
    match attempts {
        0 => Some(YoutubeBlockAction::NavigateBack),
        1 if elapsed_since_last >= Duration::from_millis(YT_TAB_CLOSE_DELAY_MS) => {
            Some(YoutubeBlockAction::CloseTab)
        }
        2 if elapsed_since_last >= Duration::from_millis(YT_WIN_CLOSE_DELAY_MS) => {
            Some(YoutubeBlockAction::CloseWindow)
        }
        _ => None,
    }
}

pub const BROWSER_EXES: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "brave.exe",
    "vivaldi.exe",
    "firefox.exe",
    "opera.exe",
];

/// Domains where the keyword watcher must never trigger `WM_CLOSE` (e.g., AI
/// chat interfaces or repository management pages). Matches exact host or
/// subdomain.
pub const DEFAULT_ALLOWLISTED_DOMAINS: &[&str] = &["gemini.google.com", "github.com"];

/// Returns `true` only for known browser executable basenames (case-insensitive).
/// Non-browser windows (such as `guard-gui.exe`, VS Code, or PowerShell) are
/// never matched or closed.
pub fn is_browser_exe(exe_name: &str) -> bool {
    let base = exe_name
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(exe_name)
        .trim();
    BROWSER_EXES.iter().any(|b| base.eq_ignore_ascii_case(b))
}

/// Returns `true` for `vivaldi.exe` (basename, case-insensitive).
/// Vivaldi renders its browser chrome—including the real address bar—inside an
/// outer HTML UI `Document` (`RootWebArea`), while webpage inputs live inside
/// a nested `webview-container` / `webpageview` `Document`.
pub fn is_vivaldi_exe(exe_name: &str) -> bool {
    let base = exe_name
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(exe_name)
        .trim();
    base.eq_ignore_ascii_case("vivaldi.exe")
}

/// Returns `true` when UIA metadata matches Vivaldi's language-independent
/// address bar (`urlFieldInput` / `vivaldi-addressfield` / `UrlBar-UrlField`).
pub fn is_vivaldi_address_bar_meta(auto_id: &str, class_name: &str) -> bool {
    let cls_lower = class_name.to_ascii_lowercase();
    auto_id.eq_ignore_ascii_case("urlfieldinput")
        || cls_lower.contains("vivaldi-addressfield")
        || cls_lower.contains("urlbar-urlfield")
}

/// Decides whether an `Edit` element belongs to a webpage (and must be ignored)
/// given its ancestor summary.
pub fn is_webpage_input_from_ancestors(
    is_vivaldi: bool,
    is_vivaldi_addr_elem: bool,
    doc_count: usize,
    in_webview: bool,
    in_vivaldi_addr_toolbar: bool,
) -> bool {
    if !is_vivaldi {
        return doc_count > 0 || in_webview;
    }
    if in_webview || doc_count >= 2 {
        return true;
    }
    if doc_count <= 1 && (is_vivaldi_addr_elem || in_vivaldi_addr_toolbar) {
        return false;
    }
    doc_count >= 1
}

/// Extracts the lowercased hostname from a browser address-bar string
/// (handles optional scheme, userinfo, port, path/query/fragment, trailing dot).
pub fn extract_url_host(raw: &str) -> Option<String> {
    let mut s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s.contains(char::is_whitespace) {
        return None;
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
        return None;
    }
    if let Some(pos) = s.rfind(':') {
        let port = &s[pos + 1..];
        if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
            s.truncate(pos);
        }
    }
    let host = s.trim_end_matches('.');
    if host.is_empty() || !host.contains('.') {
        None
    } else {
        Some(host.to_string())
    }
}

/// Returns `true` when `url` resolves to an allowlisted domain or subdomain.
pub fn is_allowlisted_url(url: &str, allowlist: &[&str]) -> bool {
    let Some(host) = extract_url_host(url) else {
        return false;
    };
    allowlist.iter().any(|entry| {
        let e = entry.trim().trim_end_matches('.').to_ascii_lowercase();
        !e.is_empty() && (host == e || host.ends_with(&format!(".{e}")))
    })
}

/// Returns `true` when a window title looks like a search-engine results page
/// (used only as a conservative fallback when UI Automation cannot read the
/// actual address bar).
pub fn is_search_page_title(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    lower.contains(" - google search")
        || lower.contains(" - search")
        || lower.contains(" at duckduckgo")
        || lower.contains(" - bing")
        || lower.contains(" - brave search")
}

/// Decides whether the foreground browser window should be closed.
///
/// - If the address bar URL is readable:
///   - Allowlisted domains (e.g., `gemini.google.com`, `github.com`) immediately
///     return `None`.
///   - Otherwise ONLY the URL text is checked; tab titles are NEVER checked so
///     chat boxes and non-search UI titles cannot cause false positives.
/// - If the address bar URL is unreadable (`None`):
///   - Checks `title_text` ONLY when it clearly looks like a search results page.
pub fn evaluate_browser_check(
    url_text: Option<&str>,
    title_text: &str,
    keywords: &[String],
    allowlist: &[&str],
) -> Option<String> {
    if keywords.is_empty() {
        return None;
    }

    if let Some(url) = url_text {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            if is_allowlisted_url(trimmed, allowlist) {
                return None;
            }
            return match_keyword(trimmed, keywords).map(ToOwned::to_owned);
        }
    }

    if is_search_page_title(title_text) {
        return match_keyword(title_text, keywords).map(ToOwned::to_owned);
    }

    None
}

/// Returns `true` when `window_title` looks like a YouTube watch page and
/// matches `expected_video_title` (if known), used as a fallback when the
/// browser hides the address bar (e.g., YouTube Fullscreen).
pub fn title_matches_youtube_video(
    window_title: &str,
    expected_video_title: Option<&str>,
) -> bool {
    let win_lower = window_title.to_ascii_lowercase();
    if !win_lower.contains(" - youtube") {
        return false;
    }
    let Some(expected) = expected_video_title.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let exp_lower = expected.to_lowercase();
    let prefix: String = exp_lower.chars().take(12).collect();
    win_lower.contains(&prefix)
}

/// Checks whether a browser HWND is outside its close cooldown window, updating
/// the timestamp when allowed.
pub fn should_close_with_cooldown(
    last_closed: &mut HashMap<isize, Instant>,
    hwnd_key: isize,
    now: Instant,
    cooldown: Duration,
) -> bool {
    if let Some(&prev) = last_closed.get(&hwnd_key) {
        if now.duration_since(prev) < cooldown {
            return false;
        }
    }
    last_closed.insert(hwnd_key, now);
    true
}

fn log_event(msg: &str) {
    let path: PathBuf = std::env::temp_dir().join("guard-tray.log");
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{ts}] [keyword-watcher] {msg}");
    }
}

struct WatcherPolicy {
    keywords: Vec<String>,
    paused: bool,
    youtube_guard_enabled: bool,
    youtube_budget: YoutubeBudgetStatus,
    recent_evals: Vec<YoutubeEvalRecord>,
}

impl Default for WatcherPolicy {
    fn default() -> Self {
        Self {
            keywords: Vec::new(),
            paused: false,
            youtube_guard_enabled: true,
            youtube_budget: YoutubeBudgetStatus::default(),
            recent_evals: Vec::new(),
        }
    }
}

fn refresh_policy(pipe_name: &str) -> Option<WatcherPolicy> {
    match send_request(pipe_name, &RequestEnvelope::new(Request::Status)) {
        Ok(reply) => match reply.response {
            Response::Status(st) => Some(WatcherPolicy {
                keywords: st.blocked_keywords,
                paused: st.paused,
                youtube_guard_enabled: st.youtube_guard_enabled,
                youtube_budget: st.youtube_budget,
                recent_evals: st.youtube_recent_evals,
            }),
            _ => None,
        },
        Err(_) => None,
    }
}

fn record_youtube_watch_time(
    pipe_name: &str,
    elapsed_secs: u64,
    video_id: Option<String>,
) -> Option<YoutubeBudgetStatus> {
    match send_request(
        pipe_name,
        &RequestEnvelope::new(Request::RecordYoutubeWatchTime {
            elapsed_secs,
            video_id,
        }),
    ) {
        Ok(reply) => match reply.response {
            Response::YoutubeBudget(status) => Some(status),
            _ => None,
        },
        Err(e) => {
            log_event(&format!("[youtube] Failed to record watch time: {e}"));
            None
        }
    }
}

/// Spawns the Session 1 foreground browser keyword watcher (NO `WH_KEYBOARD_LL`
/// global keyboard hook). Polls every ~500 ms only when the active foreground
/// window belongs to an allowlisted browser executable.
pub fn spawn_keyword_watcher(
    pipe_name: String,
    stop_flag: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        #[cfg(windows)]
        win_watcher::run_loop(&pipe_name, &stop_flag);
        #[cfg(not(windows))]
        let _ = (pipe_name, stop_flag);
    })
}

#[cfg(windows)]
mod win_watcher {
    use std::collections::{HashMap, VecDeque};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use shared::ipc::{Request, RequestEnvelope, Response};
    use shared::pipe::send_request;
    use windows::core::VARIANT;
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession,
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus,
    };
    use windows::Win32::Foundation::HWND as WinHwnd;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationValuePattern,
        TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_DocumentControlTypeId,
        UIA_EditControlTypeId, UIA_ToolBarControlTypeId, UIA_ValuePatternId,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, HWND};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        VK_CONTROL, VK_MENU, VK_SHIFT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
        PostMessageW, WM_CLOSE,
    };

    use super::{
        decide_youtube_block_action, evaluate_browser_check, extract_url_host,
        extract_youtube_video_id, find_playing_unproductive_video, is_browser_aumid,
        is_browser_exe, is_vivaldi_address_bar_meta, is_vivaldi_exe,
        is_webpage_input_from_ancestors, log_event, record_youtube_watch_time, refresh_policy,
        should_close_with_cooldown, title_matches_youtube_video, unix_now_secs,
        BrowserMediaSnapshot, UnproductiveCandidate, UnproductiveWatchAccumulator,
        WatchTickAction, YoutubeBlockAction, CLOSE_COOLDOWN_MS, DEFAULT_ALLOWLISTED_DOMAINS,
        POLL_INTERVAL_MS, STATUS_REFRESH_SECS, YT_ERROR_TTL_SECS, YT_PENDING_TTL_SECS,
        YT_RETRY_SOON_TTL_SECS, YT_VERDICT_TTL_SECS,
    };

    const MAX_CHROME_BFS_NODES: usize = 300;
    const SLOW_UIA_WARN_MS: u128 = 300;

    const WM_APPCOMMAND: u32 = 0x0319;
    const APPCOMMAND_BROWSER_BACKWARD: isize = 1;
    const VK_W: u16 = 0x57;
    const VK_BROWSER_BACK: u16 = 0xA6;

    #[derive(Clone)]
    enum YoutubeCacheEntry {
        Pending(Instant),
        Allowed {
            decided_at: Instant,
            title: Option<String>,
        },
        Unproductive {
            decided_at: Instant,
            reason: String,
            prob_bps: Option<u16>,
            title: Option<String>,
            channel_name: Option<String>,
        },
        RetrySoon(Instant),
        Error(Instant),
    }

    pub(crate) fn init_smtc_manager() -> Option<GlobalSystemMediaTransportControlsSessionManager> {
        GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .ok()
            .and_then(|op| op.get().ok())
    }

    pub(crate) fn read_browser_media_sessions(
        mgr: &GlobalSystemMediaTransportControlsSessionManager,
    ) -> Vec<(BrowserMediaSnapshot, GlobalSystemMediaTransportControlsSession)> {
        let Ok(sessions) = mgr.GetSessions() else {
            return Vec::new();
        };
        let count = sessions.Size().unwrap_or(0);
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(sess) = sessions.GetAt(i) else {
                continue;
            };
            let app_id = sess
                .SourceAppUserModelId()
                .map(|s| s.to_string())
                .unwrap_or_default();
            if !is_browser_aumid(&app_id) {
                continue;
            }
            let playing = sess
                .GetPlaybackInfo()
                .and_then(|info| info.PlaybackStatus())
                .map(|st| st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
                .unwrap_or(false);
            let (title, artist) = sess
                .TryGetMediaPropertiesAsync()
                .ok()
                .and_then(|op| op.get().ok())
                .map(|props| {
                    (
                        props.Title().map(|s| s.to_string()).unwrap_or_default(),
                        props.Artist().map(|s| s.to_string()).unwrap_or_default(),
                    )
                })
                .unwrap_or_default();
            out.push((
                BrowserMediaSnapshot {
                    app_id,
                    playing,
                    title,
                    artist,
                },
                sess,
            ));
        }
        out
    }

    fn seed_cache_from_recent(
        cache: &Arc<Mutex<HashMap<String, YoutubeCacheEntry>>>,
        recent_evals: &[shared::youtube::YoutubeEvalRecord],
    ) {
        if recent_evals.is_empty() {
            return;
        }
        if let Ok(mut map) = cache.lock() {
            let now = Instant::now();
            for rec in recent_evals {
                if rec.error_code.is_some()
                    || rec.reason == "engine_not_ready"
                    || rec.reason == "paused"
                    || rec.reason == "disabled"
                {
                    continue;
                }
                if map.get(&rec.video_id).is_some_and(|e| e.is_fresh(now)) {
                    continue;
                }
                let entry = if rec.block {
                    YoutubeCacheEntry::Unproductive {
                        decided_at: now,
                        reason: rec.reason.clone(),
                        prob_bps: rec.final_prob_bps,
                        title: rec.title.clone(),
                        channel_name: rec.channel_name.clone(),
                    }
                } else {
                    YoutubeCacheEntry::Allowed {
                        decided_at: now,
                        title: rec.title.clone(),
                    }
                };
                map.insert(rec.video_id.clone(), entry);
            }
        }
    }

    impl YoutubeCacheEntry {
        fn is_fresh(&self, now: Instant) -> bool {
            match self {
                Self::Pending(ts) => {
                    now.duration_since(*ts) < Duration::from_secs(YT_PENDING_TTL_SECS)
                }
                Self::Allowed { decided_at, .. } => {
                    now.duration_since(*decided_at) < Duration::from_secs(YT_VERDICT_TTL_SECS)
                }
                Self::Unproductive { decided_at, .. } => {
                    now.duration_since(*decided_at) < Duration::from_secs(YT_VERDICT_TTL_SECS)
                }
                Self::RetrySoon(ts) => {
                    now.duration_since(*ts) < Duration::from_secs(YT_RETRY_SOON_TTL_SECS)
                }
                Self::Error(ts) => now.duration_since(*ts) < Duration::from_secs(YT_ERROR_TTL_SECS),
            }
        }
    }

    fn send_browser_back(hwnd: HWND) {
        unsafe {
            if GetForegroundWindow() == hwnd
                && (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) == 0
                && (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) == 0
                && (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) == 0
            {
                let inputs = [
                    key_input(VK_BROWSER_BACK, false),
                    key_input(VK_BROWSER_BACK, true),
                ];
                let sent = SendInput(
                    inputs.len() as u32,
                    inputs.as_ptr(),
                    std::mem::size_of::<INPUT>() as i32,
                );
                if sent == inputs.len() as u32 {
                    return;
                }
            }
            let lparam = (APPCOMMAND_BROWSER_BACKWARD) << 16;
            PostMessageW(hwnd, WM_APPCOMMAND, hwnd as usize, lparam);
        }
    }

    fn key_input(vk: u16, key_up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn send_ctrl_w_if_safe(hwnd: HWND) -> bool {
        unsafe {
            if GetForegroundWindow() != hwnd {
                return false;
            }
            // Avoid sending Ctrl+Shift+W / Ctrl+Alt+W if user holds modifier keys.
            if (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0
                || (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0
            {
                return false;
            }
            let inputs = [
                key_input(VK_CONTROL, false),
                key_input(VK_W, false),
                key_input(VK_W, true),
                key_input(VK_CONTROL, true),
            ];
            let sent = SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
            sent == inputs.len() as u32
        }
    }

    fn spawn_youtube_worker(
        pipe_name: String,
        cache: Arc<Mutex<HashMap<String, YoutubeCacheEntry>>>,
    ) -> mpsc::Sender<String> {
        let (tx, rx) = mpsc::channel::<String>();
        let _ = thread::Builder::new()
            .name("yt-eval-worker".to_string())
            .spawn(move || {
                while let Ok(video_id) = rx.recv() {
                    let entry = match send_request(
                        &pipe_name,
                        &RequestEnvelope::new(Request::EvaluateYoutubeVideo {
                            video_id: video_id.clone(),
                        }),
                    ) {
                        Ok(reply) => match reply.response {
                            Response::YoutubeVerdict(rec) => {
                                if let Some(code) = rec.error_code {
                                    log_event(&format!(
                                        "[youtube] Video '{video_id}' error [{code}]: {}; fail-safe allow.",
                                        rec.error_message.as_deref().unwrap_or("unknown")
                                    ));
                                    YoutubeCacheEntry::Error(Instant::now())
                                } else if rec.reason == "engine_not_ready" {
                                    YoutubeCacheEntry::RetrySoon(Instant::now())
                                } else if rec.reason == "paused" || rec.reason == "disabled" {
                                    YoutubeCacheEntry::Error(Instant::now())
                                } else if rec.block {
                                    log_event(&format!(
                                        "[youtube] Verdict UNPRODUCTIVE for '{video_id}' (p={:?} bps, reason={}, title={:?})",
                                        rec.final_prob_bps, rec.reason, rec.title
                                    ));
                                    YoutubeCacheEntry::Unproductive {
                                        decided_at: Instant::now(),
                                        reason: rec.reason,
                                        prob_bps: rec.final_prob_bps,
                                        title: rec.title,
                                        channel_name: rec.channel_name,
                                    }
                                } else {
                                    log_event(&format!(
                                        "[youtube] Verdict ALLOW for '{video_id}' (p={:?} bps, reason={})",
                                        rec.final_prob_bps, rec.reason
                                    ));
                                    YoutubeCacheEntry::Allowed {
                                        decided_at: Instant::now(),
                                        title: rec.title,
                                    }
                                }
                            }
                            other => {
                                log_event(&format!(
                                    "[youtube] Unexpected IPC response for '{video_id}': {other:?}"
                                ));
                                YoutubeCacheEntry::Error(Instant::now())
                            }
                        },
                        Err(e) => {
                            log_event(&format!(
                                "[youtube] IPC failed evaluating '{video_id}': {e}"
                            ));
                            YoutubeCacheEntry::Error(Instant::now())
                        }
                    };

                    if let Ok(mut map) = cache.lock() {
                        if map.len() > 512 {
                            let now = Instant::now();
                            map.retain(|_, v| v.is_fresh(now));
                        }
                        map.insert(video_id, entry);
                    }
                }
            });
        tx
    }

    struct ComGuard;
    impl Drop for ComGuard {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }

    fn process_exe_name(hwnd: HWND) -> Option<String> {
        let mut pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == 0 {
            return None;
        }
        let proc_h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if proc_h.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 512];
        let mut size = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(proc_h, 0, buf.as_mut_ptr(), &mut size) };
        unsafe {
            CloseHandle(proc_h);
        }
        if ok == 0 || size == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        Some(full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string())
    }

    fn window_title(hwnd: HWND) -> String {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..copied.max(0) as usize])
    }

    /// Returns `true` if `elem` is located inside a web-page `Document` tree or
    /// renderer widget (e.g., Gemini chat box, YouTube comment input).
    ///
    /// On Vivaldi, the browser chrome itself (including the real address bar
    /// `urlFieldInput` / `vivaldi-addressfield`) sits inside one outer HTML UI
    /// `Document` (`RootWebArea`), while webpage inputs sit inside a nested
    /// `webview-container` / `webpageview` `Document` (2+ `Document` ancestors).
    unsafe fn is_inside_webpage_document(
        uia: &IUIAutomation,
        elem: &IUIAutomationElement,
        is_vivaldi: bool,
    ) -> bool {
        let Ok(walker) = uia.ControlViewWalker() else {
            return true; // fail safe
        };

        let elem_auto_id = elem
            .CurrentAutomationId()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let elem_cls = elem
            .CurrentClassName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let is_vivaldi_addr_elem = is_vivaldi && is_vivaldi_address_bar_meta(&elem_auto_id, &elem_cls);

        let mut doc_count = 0usize;
        let mut in_webview = false;
        let mut in_vivaldi_addr_toolbar = false;
        let mut cur = elem.clone();
        for _ in 0..20 {
            let Ok(parent) = walker.GetParentElement(&cur) else {
                break;
            };
            let ct = parent.CurrentControlType().ok();
            if ct == Some(UIA_DocumentControlTypeId) {
                doc_count += 1;
            }
            let cls = parent
                .CurrentClassName()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let auto_id = parent
                .CurrentAutomationId()
                .map(|s| s.to_string())
                .unwrap_or_default();

            if cls.eq_ignore_ascii_case("Chrome_RenderWidgetHostHWND")
                || auto_id.eq_ignore_ascii_case("webview-container")
                || cls.to_ascii_lowercase().contains("webpageview")
            {
                in_webview = true;
            }
            if is_vivaldi
                && ct == Some(UIA_ToolBarControlTypeId)
                && cls.to_ascii_lowercase().contains("toolbar-addressbar")
            {
                in_vivaldi_addr_toolbar = true;
            }
            cur = parent;
        }

        is_webpage_input_from_ancestors(
            is_vivaldi,
            is_vivaldi_addr_elem,
            doc_count,
            in_webview,
            in_vivaldi_addr_toolbar,
        )
    }

    /// Returns `true` when the element's UIA metadata matches a browser chrome
    /// address bar / omnibox (Chrome, Edge, Brave, Vivaldi, Firefox, Opera).
    unsafe fn looks_like_address_bar(elem: &IUIAutomationElement) -> bool {
        let name = elem
            .CurrentName()
            .map(|s| s.to_string().to_ascii_lowercase())
            .unwrap_or_default();
        let auto_id = elem
            .CurrentAutomationId()
            .map(|s| s.to_string().to_ascii_lowercase())
            .unwrap_or_default();
        let cls = elem
            .CurrentClassName()
            .map(|s| s.to_string())
            .unwrap_or_default();

        is_vivaldi_address_bar_meta(&auto_id, &cls)
            || name.contains("address")
            || name.contains("omnibox")
            || name.contains("location")
            || name.contains("url")
            || name.contains("search with")
            || auto_id.contains("urlbar")
            || auto_id == "view_1012"
            || auto_id.contains("addressedit")
            || auto_id.contains("omnibox")
    }

    unsafe fn read_value_pattern(elem: &IUIAutomationElement) -> Option<String> {
        let pattern = elem
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()?;
        let val = pattern.CurrentValue().ok()?;
        let s = val.to_string();
        if s.trim().is_empty() {
            None
        } else {
            Some(s)
        }
    }

    /// Bounded breadth-first search over browser chrome UIA elements that
    /// explicitly PRUNES webpage subtrees (`webview-container`, `webpageview`,
    /// `Chrome_RenderWidgetHostHWND`, and webpage `Document`s) so UIA never
    /// stalls traversing a playing YouTube video's DOM.
    unsafe fn bfs_find_chrome_address_bar(
        uia: &IUIAutomation,
        root: &IUIAutomationElement,
        is_vivaldi: bool,
    ) -> Option<IUIAutomationElement> {
        let walker = uia.ControlViewWalker().ok()?;
        let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
        queue.push_back((root.clone(), 0));

        let mut visited = 0usize;
        let mut fallback: Option<IUIAutomationElement> = None;

        while let Some((node, doc_depth)) = queue.pop_front() {
            visited += 1;
            if visited > MAX_CHROME_BFS_NODES {
                break;
            }

            let mut child = walker.GetFirstChildElement(&node).ok();
            while let Some(c) = child {
                let next_sibling = walker.GetNextSiblingElement(&c).ok();

                let ct = c.CurrentControlType().ok();
                let cls = c
                    .CurrentClassName()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let auto_id = c
                    .CurrentAutomationId()
                    .map(|s| s.to_string())
                    .unwrap_or_default();

                let is_webview_node = cls.eq_ignore_ascii_case("Chrome_RenderWidgetHostHWND")
                    || auto_id.eq_ignore_ascii_case("webview-container")
                    || cls.to_ascii_lowercase().contains("webpageview");
                if is_webview_node {
                    child = next_sibling;
                    continue;
                }

                let is_doc = ct == Some(UIA_DocumentControlTypeId);
                let next_doc_depth = if is_doc { doc_depth + 1 } else { doc_depth };

                // Never enter any Document on Chromium/Firefox, and never enter
                // a 2nd-level (webpage) Document on Vivaldi.
                if (!is_vivaldi && is_doc) || (is_vivaldi && next_doc_depth >= 2) {
                    child = next_sibling;
                    continue;
                }

                if ct == Some(UIA_EditControlTypeId) {
                    if !is_inside_webpage_document(uia, &c, is_vivaldi) {
                        if looks_like_address_bar(&c) {
                            return Some(c);
                        }
                        if fallback.is_none()
                            && read_value_pattern(&c)
                                .as_deref()
                                .and_then(extract_url_host)
                                .is_some()
                        {
                            fallback = Some(c);
                        }
                    }
                } else {
                    queue.push_back((c, next_doc_depth));
                }

                child = next_sibling;
            }
        }

        fallback
    }

    pub(crate) fn find_address_bar_element(
        uia: &IUIAutomation,
        hwnd: HWND,
        is_vivaldi: bool,
    ) -> Option<IUIAutomationElement> {
        unsafe {
            let root = uia.ElementFromHandle(WinHwnd(hwnd)).ok()?;

            // Fast path: focused element ONLY if it is browser chrome's actual
            // address bar (NEVER a chat box / form input inside a webpage).
            if let Ok(focused) = uia.GetFocusedElement() {
                if let Ok(ctrl_type) = focused.CurrentControlType() {
                    if ctrl_type == UIA_EditControlTypeId
                        && !is_inside_webpage_document(uia, &focused, is_vivaldi)
                        && looks_like_address_bar(&focused)
                    {
                        return Some(focused);
                    }
                }
            }

            // Vivaldi fast path: direct FindFirst on `urlFieldInput` hits
            // `#app > ToolBar(Address) > Edit(urlFieldInput)` BEFORE entering
            // `webview-container`.
            if is_vivaldi {
                let id_var = VARIANT::from("urlFieldInput");
                if let Ok(cond) =
                    uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &id_var)
                {
                    if let Ok(elem) = root.FindFirst(TreeScope_Descendants, &cond) {
                        if !is_inside_webpage_document(uia, &elem, true) {
                            return Some(elem);
                        }
                    }
                }
            }

            // Pruned chrome-only BFS fallback (never enters webpage DOMs).
            bfs_find_chrome_address_bar(uia, &root, is_vivaldi)
        }
    }

    #[cfg(test)]
    pub(crate) fn read_address_bar_via_uia(
        uia: &IUIAutomation,
        hwnd: HWND,
        is_vivaldi: bool,
    ) -> Option<String> {
        let elem = find_address_bar_element(uia, hwnd, is_vivaldi)?;
        unsafe { read_value_pattern(&elem) }
    }

    pub fn run_loop(pipe_name: &str, stop_flag: &AtomicBool) {
        // MTA is required for UIA client worker threads without a Win32 message loop.
        let com_ok = unsafe { CoInitializeEx(Some(ptr::null()), COINIT_MULTITHREADED) };
        let _com_guard = if com_ok.is_ok() {
            Some(ComGuard)
        } else {
            None
        };

        let uia: Option<IUIAutomation> =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() };
        if uia.is_none() {
            log_event("UI Automation unavailable; falling back to search-page titles only.");
        }

        let smtc_mgr = init_smtc_manager();
        log_event(&format!(
            "SMTC media session tracking: {}",
            if smtc_mgr.is_some() {
                "enabled"
            } else {
                "unavailable (falling back to foreground tracking)"
            }
        ));

        let mut policy = refresh_policy(pipe_name).unwrap_or_default();
        log_event(&format!(
            "Browser watcher started (youtube_guard_enabled={}, keywords={}, seeded_evals={}).",
            policy.youtube_guard_enabled,
            policy.keywords.len(),
            policy.recent_evals.len()
        ));
        let mut next_refresh = Instant::now() + Duration::from_secs(STATUS_REFRESH_SECS);
        let mut last_policy_refresh = Instant::now();
        let mut last_closed: HashMap<isize, Instant> = HashMap::new();
        let mut cached_addr_bar: HashMap<isize, IUIAutomationElement> = HashMap::new();
        let mut last_seen_yt: HashMap<isize, (String, Option<String>, Instant)> = HashMap::new();
        let mut yt_block_state: HashMap<(isize, String), (u8, Instant)> = HashMap::new();
        let mut watch_acc = UnproductiveWatchAccumulator::default();
        let mut prev_loop_tick = Instant::now();
        let yt_cache: Arc<Mutex<HashMap<String, YoutubeCacheEntry>>> =
            Arc::new(Mutex::new(HashMap::new()));
        seed_cache_from_recent(&yt_cache, &policy.recent_evals);
        let yt_tx = spawn_youtube_worker(pipe_name.to_string(), Arc::clone(&yt_cache));
        let cooldown = Duration::from_millis(CLOSE_COOLDOWN_MS);
        let poll = Duration::from_millis(POLL_INTERVAL_MS);

        while !stop_flag.load(Ordering::SeqCst) {
            let now = Instant::now();
            let tick_delta = now.duration_since(prev_loop_tick);
            prev_loop_tick = now;
            let now_unix = unix_now_secs();
            let mut watching_unproductive_this_tick = false;
            let mut foreground_unproductive: Option<(HWND, isize, String, String, String, Option<u16>, Option<String>)> = None;
            let mut foreground_video_id: Option<String> = None;
            let mut foreground_browser_exe: Option<String> = None;
            if now >= next_refresh {
                if let Some(updated) = refresh_policy(pipe_name) {
                    seed_cache_from_recent(&yt_cache, &updated.recent_evals);
                    policy = updated;
                    last_policy_refresh = now;
                }
                next_refresh = now + Duration::from_secs(STATUS_REFRESH_SECS);
            }

            // Steam (steam.exe / steamwebhelper.exe) is strictly excluded from
            // UI Automation to avoid latching Chromium/CEF into full
            // accessibility mode (which stalls scrolling until restart).
            // Steam URL blocking lives exclusively in the CEF DevTools watcher.
            if !policy.paused && (!policy.keywords.is_empty() || policy.youtube_guard_enabled) {
                let hwnd = unsafe { GetForegroundWindow() };
                if !hwnd.is_null() {
                    if let Some(exe) = process_exe_name(hwnd) {
                        if is_browser_exe(&exe) {
                            let hwnd_key = hwnd as isize;
                            let is_vivaldi = is_vivaldi_exe(&exe);
                            let uia_start = Instant::now();

                            let url_text = if let Some(u) = uia.as_ref() {
                                // Cached element fast path: reads ValuePattern directly (~1-5 ms, zero tree walk).
                                let cached_val = cached_addr_bar
                                    .get(&hwnd_key)
                                    .and_then(|el| unsafe { read_value_pattern(el) });
                                if cached_val.is_some() {
                                    cached_val
                                } else {
                                    cached_addr_bar.remove(&hwnd_key);
                                    if let Some(el) = find_address_bar_element(u, hwnd, is_vivaldi)
                                    {
                                        let val = unsafe { read_value_pattern(&el) };
                                        if val.is_some() {
                                            if cached_addr_bar.len() > 32 {
                                                cached_addr_bar.clear();
                                            }
                                            cached_addr_bar.insert(hwnd_key, el);
                                        }
                                        val
                                    } else {
                                        None
                                    }
                                }
                            } else {
                                None
                            };

                            let uia_ms = uia_start.elapsed().as_millis();
                            if uia_ms >= SLOW_UIA_WARN_MS {
                                log_event(&format!(
                                    "[youtube] Slow UIA read ({uia_ms}ms) on {exe}"
                                ));
                            }

                            let mut closed_by_keyword = false;
                            let mut cached_title: Option<String> = None;

                            if !policy.keywords.is_empty() {
                                let title_text = cached_title
                                    .get_or_insert_with(|| window_title(hwnd))
                                    .clone();
                                if let Some(matched) = evaluate_browser_check(
                                    url_text.as_deref(),
                                    &title_text,
                                    &policy.keywords,
                                    DEFAULT_ALLOWLISTED_DOMAINS,
                                ) {
                                    if should_close_with_cooldown(
                                        &mut last_closed,
                                        hwnd_key,
                                        now,
                                        cooldown,
                                    ) {
                                        let src = url_text
                                            .as_deref()
                                            .unwrap_or("<search-title>");
                                        log_event(&format!(
                                            "Matched keyword '{matched}' in {exe} (hwnd={hwnd:p}, source=\"{src}\"); sending WM_CLOSE."
                                        ));
                                        unsafe {
                                            PostMessageW(hwnd, WM_CLOSE, 0, 0);
                                        }
                                        closed_by_keyword = true;
                                    }
                                }
                            }

                            if !closed_by_keyword && policy.youtube_guard_enabled {
                                let active_video_id = match url_text.as_deref() {
                                    Some(url) => {
                                        let vid = extract_youtube_video_id(url);
                                        if let Some(ref id) = vid {
                                            let existing_title = last_seen_yt
                                                .get(&hwnd_key)
                                                .filter(|(old_id, _, _)| old_id == id)
                                                .and_then(|(_, t, _)| t.clone());
                                            last_seen_yt
                                                .insert(hwnd_key, (id.clone(), existing_title, now));
                                            // Clear stale block state for OTHER video IDs on this HWND
                                            // so reopening a previously blocked video starts at Browser Back.
                                            yt_block_state
                                                .retain(|(h, old_id), _| *h != hwnd_key || old_id == id);
                                        } else {
                                            // Navigated away from any YouTube video.
                                            last_seen_yt.remove(&hwnd_key);
                                            yt_block_state.retain(|(h, _), _| *h != hwnd_key);
                                        }
                                        vid
                                    }
                                    None => {
                                        // Fullscreen / hidden address bar fallback: check window title
                                        // against the last-seen YouTube video on this HWND (allowed or
                                        // unproductive) so long fullscreen videos keep being tracked.
                                        let title_text = cached_title
                                            .get_or_insert_with(|| window_title(hwnd))
                                            .as_str();
                                        last_seen_yt.get_mut(&hwnd_key).and_then(
                                            |(id, saved_title, ts)| {
                                                if now.duration_since(*ts)
                                                    > Duration::from_secs(YT_VERDICT_TTL_SECS)
                                                {
                                                    return None;
                                                }
                                                if saved_title.is_none() {
                                                    if let Ok(map) = yt_cache.lock() {
                                                        if let Some(
                                                            YoutubeCacheEntry::Unproductive {
                                                                title,
                                                                ..
                                                            }
                                                            | YoutubeCacheEntry::Allowed {
                                                                title,
                                                                ..
                                                            },
                                                        ) = map.get(id)
                                                        {
                                                            if title.is_some() {
                                                                *saved_title = title.clone();
                                                            }
                                                        }
                                                    }
                                                }
                                                if title_matches_youtube_video(
                                                    title_text,
                                                    saved_title.as_deref(),
                                                ) {
                                                    *ts = now;
                                                    Some(id.clone())
                                                } else {
                                                    None
                                                }
                                            },
                                        )
                                    }
                                };

                                if let Some(video_id) = active_video_id {
                                    foreground_video_id = Some(video_id.clone());
                                    foreground_browser_exe = Some(exe.clone());
                                    let cached_entry = yt_cache.lock().ok().and_then(|mut map| {
                                        match map.get(&video_id) {
                                            Some(entry) if entry.is_fresh(now) => {
                                                Some(entry.clone())
                                            }
                                            _ => {
                                                map.insert(
                                                    video_id.clone(),
                                                    YoutubeCacheEntry::Pending(now),
                                                );
                                                None
                                            }
                                        }
                                    });

                                    match cached_entry {
                                        None => {
                                            log_event(&format!(
                                                "[youtube] Detected video '{video_id}' in {exe}; querying CatGuard AI pipeline."
                                            ));
                                            let _ = yt_tx.send(video_id);
                                        }
                                        Some(YoutubeCacheEntry::Allowed { title, .. }) => {
                                            if title.is_some() {
                                                if let Some((saved_id, saved_title, _)) =
                                                    last_seen_yt.get_mut(&hwnd_key)
                                                {
                                                    if *saved_id == video_id {
                                                        *saved_title = title;
                                                    }
                                                }
                                            }
                                        }
                                        Some(YoutubeCacheEntry::Unproductive {
                                            reason,
                                            prob_bps,
                                            title,
                                            ..
                                        }) => {
                                            if title.is_some() {
                                                if let Some((saved_id, saved_title, _)) =
                                                    last_seen_yt.get_mut(&hwnd_key)
                                                {
                                                    if *saved_id == video_id {
                                                        *saved_title = title.clone();
                                                    }
                                                }
                                            }
                                            foreground_unproductive = Some((
                                                hwnd,
                                                hwnd_key,
                                                exe.clone(),
                                                video_id,
                                                reason,
                                                prob_bps,
                                                title,
                                            ));
                                        }
                                        Some(YoutubeCacheEntry::Pending(_))
                                        | Some(YoutubeCacheEntry::RetrySoon(_))
                                        | Some(YoutubeCacheEntry::Error(_)) => {}
                                    }
                                } else if yt_block_state.len() > 64 {
                                    yt_block_state.retain(|_, (_, ts)| {
                                        now.duration_since(*ts) < Duration::from_secs(60)
                                    });
                                }
                            }
                        }
                    }
                }
            }

            // Track actual playback state across ALL browser windows using Windows SMTC
            // (Paused videos never count; unfocused/fullscreen/PiP playing videos DO count).
            if !policy.paused && policy.youtube_guard_enabled {
                let candidates: Vec<UnproductiveCandidate> = yt_cache
                    .lock()
                    .ok()
                    .map(|map| {
                        map.iter()
                            .filter_map(|(vid, entry)| match entry {
                                YoutubeCacheEntry::Unproductive {
                                    title,
                                    channel_name,
                                    ..
                                } => Some(UnproductiveCandidate {
                                    video_id: vid.clone(),
                                    title: title.clone(),
                                    channel_name: channel_name.clone(),
                                }),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                let active_playing_vid = if let Some(mgr) = smtc_mgr.as_ref() {
                    if !candidates.is_empty() {
                        let media_sessions = read_browser_media_sessions(mgr);
                        let snapshots: Vec<BrowserMediaSnapshot> =
                            media_sessions.iter().map(|(s, _)| s.clone()).collect();
                        if let Some((playing_vid, sess_idx)) = find_playing_unproductive_video(
                            &snapshots,
                            &candidates,
                            foreground_video_id.as_deref(),
                            foreground_browser_exe.as_deref(),
                        ) {
                            if let Ok(mut map) = yt_cache.lock() {
                                if let Some(YoutubeCacheEntry::Unproductive {
                                    decided_at, ..
                                }) = map.get_mut(&playing_vid)
                                {
                                    *decided_at = now;
                                }
                            }
                            if policy.youtube_budget.is_blocking_at(now_unix)
                                && !policy
                                    .youtube_budget
                                    .is_video_overridden_at(&playing_vid, now_unix)
                            {
                                if now.duration_since(last_policy_refresh) >= Duration::from_secs(2)
                                {
                                    if let Some(updated) = refresh_policy(pipe_name) {
                                        seed_cache_from_recent(&yt_cache, &updated.recent_evals);
                                        policy = updated;
                                        last_policy_refresh = now;
                                    }
                                }
                                if policy.youtube_budget.is_blocking_at(now_unix)
                                    && !policy
                                        .youtube_budget
                                        .is_video_overridden_at(&playing_vid, now_unix)
                                {
                                    let _ = media_sessions[sess_idx].1.TryPauseAsync();
                                }
                            }
                            Some(playing_vid)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    // Fallback only if SMTC failed to initialize.
                    foreground_unproductive
                        .as_ref()
                        .map(|(_, _, _, vid, _, _, _)| vid.clone())
                };

                if let Some(playing_vid) = active_playing_vid {
                    watching_unproductive_this_tick = true;
                    match watch_acc.on_unproductive_tick(
                        &playing_vid,
                        tick_delta,
                        &policy.youtube_budget,
                        now_unix,
                    ) {
                        WatchTickAction::BlockNow | WatchTickAction::Accumulate => {}
                        WatchTickAction::Flush {
                            elapsed_secs,
                            video_id: flushed_vid,
                        } => {
                            if let Some(updated) = record_youtube_watch_time(
                                pipe_name,
                                elapsed_secs,
                                Some(flushed_vid.clone()),
                            ) {
                                policy.youtube_budget = updated;
                                log_event(&format!(
                                    "[youtube] Watch +{elapsed_secs}s for '{flushed_vid}' (total={}s / {}s, blocking={})",
                                    policy.youtube_budget.used_secs,
                                    policy.youtube_budget.limit_secs,
                                    policy.youtube_budget.blocking_active
                                ));
                            }
                        }
                    }
                }

                // Progressive blocking on the foreground browser window when the 40m limit is active.
                if let Some((hwnd, hwnd_key, exe, video_id, reason, prob_bps, title)) =
                    foreground_unproductive
                {
                    let is_overridden = policy
                        .youtube_budget
                        .is_video_overridden_at(&video_id, now_unix);
                    if !is_overridden && policy.youtube_budget.is_blocking_at(now_unix) {
                        let key = (hwnd_key, video_id.clone());
                        let (attempts, elapsed) = match yt_block_state.get(&key) {
                            Some((a, ts)) => (*a, now.duration_since(*ts)),
                            None => (0, Duration::MAX),
                        };
                        let mut allow_override_skip = false;
                        if attempts == 0
                            && now.duration_since(last_policy_refresh) >= Duration::from_secs(2)
                        {
                            if let Some(updated) = refresh_policy(pipe_name) {
                                seed_cache_from_recent(&yt_cache, &updated.recent_evals);
                                policy = updated;
                                last_policy_refresh = now;
                            }
                            if policy
                                .youtube_budget
                                .is_video_overridden_at(&video_id, now_unix)
                                || !policy.youtube_budget.is_blocking_at(now_unix)
                            {
                                yt_block_state.remove(&key);
                                allow_override_skip = true;
                            }
                        }
                        if !allow_override_skip {
                            if let Some(action) = decide_youtube_block_action(attempts, elapsed) {
                                let prob_str = prob_bps
                                    .map(|b| format!("{:.1}%", b as f32 / 100.0))
                                    .unwrap_or_else(|| "n/a".to_string());
                                let title_str = title.as_deref().unwrap_or("<unknown>");
                                match action {
                                    YoutubeBlockAction::NavigateBack => {
                                        log_event(&format!(
                                            "[youtube] Blocking '{video_id}' in {exe} (limit reached, p={prob_str}, reason={reason}, title=\"{title_str}\") -> Browser Back."
                                        ));
                                        send_browser_back(hwnd);
                                        yt_block_state.insert(key, (1, now));
                                    }
                                    YoutubeBlockAction::CloseTab => {
                                        if send_ctrl_w_if_safe(hwnd) {
                                            log_event(&format!(
                                                "[youtube] Blocking '{video_id}' in {exe} (still open) -> Ctrl+W close tab."
                                            ));
                                            yt_block_state.insert(key, (2, now));
                                        } else {
                                            yt_block_state.insert(key, (1, now));
                                        }
                                    }
                                    YoutubeBlockAction::CloseWindow => {
                                        if should_close_with_cooldown(
                                            &mut last_closed,
                                            hwnd_key,
                                            now,
                                            cooldown,
                                        ) {
                                            log_event(&format!(
                                                "[youtube] Blocking '{video_id}' in {exe} (still open) -> WM_CLOSE fallback."
                                            ));
                                            unsafe {
                                                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                                            }
                                            yt_block_state.remove(&key);
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        yt_block_state.remove(&(hwnd_key, video_id));
                    }
                }
            }

            if !watching_unproductive_this_tick {
                if let Some((elapsed_secs, vid)) = watch_acc.on_not_watching_unproductive() {
                    if let Some(updated) = record_youtube_watch_time(pipe_name, elapsed_secs, vid) {
                        policy.youtube_budget = updated;
                    }
                }
            }

            // Sleep in short slices so shutdown is responsive.
            let mut slept = Duration::ZERO;
            while slept < poll && !stop_flag.load(Ordering::SeqCst) {
                let step = Duration::from_millis(100).min(poll - slept);
                thread::sleep(step);
                slept += step;
            }
        }

        if let Some((elapsed_secs, vid)) = watch_acc.on_not_watching_unproductive() {
            let _ = record_youtube_watch_time(pipe_name, elapsed_secs, vid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_allowlisted_browsers() {
        assert!(is_browser_exe("chrome.exe"));
        assert!(is_browser_exe(
            r"C:\Program Files\Vivaldi\Application\Vivaldi.EXE"
        ));
        assert!(is_browser_exe("msedge.exe"));
        assert!(is_browser_exe("brave.exe"));
        assert!(is_browser_exe("firefox.exe"));
        assert!(is_browser_exe("opera.exe"));

        assert!(!is_browser_exe("guard-gui.exe"));
        assert!(!is_browser_exe("Code.exe"));
        assert!(!is_browser_exe("powershell.exe"));
        assert!(!is_browser_exe("explorer.exe"));
    }

    #[test]
    fn extract_url_host_and_allowlist() {
        assert_eq!(
            extract_url_host("https://gemini.google.com/app/12345"),
            Some("gemini.google.com".to_string())
        );
        assert_eq!(
            extract_url_host("github.com/SuperFunnyShark1/Desktop-Guardian"),
            Some("github.com".to_string())
        );
        assert_eq!(extract_url_host("just typing words"), None);

        assert!(is_allowlisted_url(
            "https://gemini.google.com/app",
            DEFAULT_ALLOWLISTED_DOMAINS
        ));
        assert!(is_allowlisted_url(
            "https://gist.github.com/foo/bar",
            DEFAULT_ALLOWLISTED_DOMAINS
        ));
        assert!(!is_allowlisted_url(
            "https://example.com/search?q=test",
            DEFAULT_ALLOWLISTED_DOMAINS
        ));
    }

    #[test]
    fn gemini_url_and_title_never_trigger_close() {
        let keywords = vec!["testdecoy".to_string()];
        // Allowlisted URL with banned keyword in URL or tab title -> MUST NOT close
        assert_eq!(
            evaluate_browser_check(
                Some("https://gemini.google.com/app?q=testdecoy"),
                "testdecoy - Google Gemini - Vivaldi",
                &keywords,
                DEFAULT_ALLOWLISTED_DOMAINS,
            ),
            None
        );
        assert_eq!(
            evaluate_browser_check(
                Some("https://github.com/owner/repo/issues?q=testdecoy"),
                "testdecoy issue - Google Search",
                &keywords,
                DEFAULT_ALLOWLISTED_DOMAINS,
            ),
            None
        );
    }

    #[test]
    fn readable_url_does_not_fall_back_to_tab_title() {
        let keywords = vec!["testdecoy".to_string()];
        // Non-allowlisted URL that is clean, while tab title mentions the keyword -> MUST NOT close
        assert_eq!(
            evaluate_browser_check(
                Some("https://example.com/article"),
                "Discussion about testdecoy - Vivaldi",
                &keywords,
                DEFAULT_ALLOWLISTED_DOMAINS,
            ),
            None
        );
        // Non-allowlisted URL that contains the keyword -> MUST close
        assert_eq!(
            evaluate_browser_check(
                Some("https://www.google.com/search?q=testdecoy"),
                "Vivaldi",
                &keywords,
                DEFAULT_ALLOWLISTED_DOMAINS,
            ),
            Some("testdecoy".to_string())
        );
    }

    #[test]
    fn unreadable_url_only_checks_search_page_titles() {
        let keywords = vec!["testdecoy".to_string()];
        // Non-search UI title when URL is unavailable -> ignored
        assert_eq!(
            evaluate_browser_check(
                None,
                "My Chat with testdecoy - Google Gemini",
                &keywords,
                DEFAULT_ALLOWLISTED_DOMAINS,
            ),
            None
        );
        // Search results title when URL is unavailable -> matched
        assert_eq!(
            evaluate_browser_check(
                None,
                "testdecoy - Google Search - Vivaldi",
                &keywords,
                DEFAULT_ALLOWLISTED_DOMAINS,
            ),
            Some("testdecoy".to_string())
        );
    }

    #[test]
    fn steam_exes_are_excluded_from_uia_browser_list() {
        assert!(!is_browser_exe("steam.exe"));
        assert!(!is_browser_exe("STEAM.EXE"));
        assert!(!is_browser_exe("steamwebhelper.exe"));
        assert!(!is_browser_exe(
            r"C:\Program Files (x86)\Steam\bin\cef\cef.win7x64\steamwebhelper.exe"
        ));
    }

    #[test]
    fn cooldown_prevents_spam_closes() {
        let mut map = HashMap::new();
        let t0 = Instant::now();
        let cd = Duration::from_millis(2500);

        assert!(should_close_with_cooldown(&mut map, 42, t0, cd));
        assert!(!should_close_with_cooldown(
            &mut map,
            42,
            t0 + Duration::from_millis(1000),
            cd
        ));
        assert!(should_close_with_cooldown(
            &mut map,
            42,
            t0 + Duration::from_millis(2600),
            cd
        ));
        // Different window HWND is independent.
        assert!(should_close_with_cooldown(&mut map, 99, t0, cd));
    }

    #[test]
    fn vivaldi_address_bar_detection_and_webpage_exclusion() {
        assert!(is_vivaldi_exe("vivaldi.exe"));
        assert!(is_vivaldi_exe(r"C:\Program Files\Vivaldi\Application\Vivaldi.EXE"));
        assert!(!is_vivaldi_exe("chrome.exe"));

        assert!(is_vivaldi_address_bar_meta(
            "urlFieldInput",
            "UrlBar-UrlField url vivaldi-addressfield uifocusstop"
        ));
        assert!(is_vivaldi_address_bar_meta("", "vivaldi-addressfield"));
        assert!(!is_vivaldi_address_bar_meta("simplebox-placeholder", "ytd-comment-simplebox"));

        // Vivaldi real address bar sits inside 1 outer RootWebArea Document + toolbar-addressbar -> ALLOWED
        assert!(!is_webpage_input_from_ancestors(true, true, 1, false, true));
        assert!(!is_webpage_input_from_ancestors(true, true, 1, false, false));
        assert!(!is_webpage_input_from_ancestors(true, false, 1, false, true));

        // Vivaldi webpage inputs (YouTube comment box, Gemini chat) sit inside webview-container / 2+ Documents -> BLOCKED
        assert!(is_webpage_input_from_ancestors(true, false, 3, true, false));
        assert!(is_webpage_input_from_ancestors(true, false, 2, false, false));
        assert!(is_webpage_input_from_ancestors(true, false, 1, false, false));
        // Even if a malicious webpage fakes auto_id="urlFieldInput", webview/doc_count>=2 rejects it
        assert!(is_webpage_input_from_ancestors(true, true, 2, true, false));

        // Non-Vivaldi browsers keep the strict doc_count == 0 rule
        assert!(!is_webpage_input_from_ancestors(false, false, 0, false, false));
        assert!(is_webpage_input_from_ancestors(false, false, 1, false, false));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "read-only live check against an open Vivaldi window"]
    fn live_vivaldi_uia_reads_address_bar() {
        use std::ptr;
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
        use windows_sys::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
        };

        unsafe extern "system" fn find_vivaldi(hwnd: HWND, lparam: LPARAM) -> BOOL {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 {
                return 1;
            }
            let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if proc_h.is_null() {
                return 1;
            }
            let mut buf = vec![0u16; 512];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(proc_h, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(proc_h);
            if ok != 0 {
                let full = String::from_utf16_lossy(&buf[..len as usize]);
                if is_vivaldi_exe(&full) {
                    let out = &mut *(lparam as *mut Option<HWND>);
                    *out = Some(hwnd);
                    return 0;
                }
            }
            1
        }

        unsafe {
            let _ = CoInitializeEx(Some(ptr::null()), COINIT_APARTMENTTHREADED);
            let mut found: Option<HWND> = None;
            EnumWindows(Some(find_vivaldi), (&mut found as *mut Option<HWND>) as LPARAM);
            let hwnd = found.expect("no visible vivaldi.exe window found");
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).expect("UIA init");
            let url = win_watcher::read_address_bar_via_uia(&uia, hwnd, true);
            CoUninitialize();
            println!("Live Vivaldi UIA URL: {url:?}");
            assert!(url.is_some(), "failed to read address bar from live Vivaldi window");
        }
    }

    #[test]
    fn title_matches_youtube_video_checks_suffix_and_prefix() {
        assert!(title_matches_youtube_video(
            "Hitman VR Speedruns Are Hilarious - YouTube - Vivaldi",
            Some("Hitman VR Speedruns Are Hilarious")
        ));
        assert!(title_matches_youtube_video(
            "Fui a la ciudad con MÁS NIEVE del mundo - YouTube - Vivaldi",
            Some("Fui a la ciudad con MÁS NIEVE del mundo (impactante)")
        ));
        assert!(title_matches_youtube_video("Some Video - YouTube", None));
        assert!(!title_matches_youtube_video(
            "GitHub - SuperFunnyShark1/Desktop-Guardian",
            Some("Hitman VR Speedruns Are Hilarious")
        ));
        assert!(!title_matches_youtube_video(
            "Linear Algebra Explained - YouTube - Vivaldi",
            Some("Hitman VR Speedruns Are Hilarious")
        ));
    }

    #[test]
    fn youtube_progressive_block_state_machine() {
        assert_eq!(
            decide_youtube_block_action(0, Duration::ZERO),
            Some(YoutubeBlockAction::NavigateBack)
        );
        assert_eq!(
            decide_youtube_block_action(1, Duration::from_millis(500)),
            None
        );
        assert_eq!(
            decide_youtube_block_action(1, Duration::from_millis(YT_TAB_CLOSE_DELAY_MS)),
            Some(YoutubeBlockAction::CloseTab)
        );
        assert_eq!(
            decide_youtube_block_action(2, Duration::from_millis(1000)),
            None
        );
        assert_eq!(
            decide_youtube_block_action(2, Duration::from_millis(YT_WIN_CLOSE_DELAY_MS)),
            Some(YoutubeBlockAction::CloseWindow)
        );
        assert_eq!(
            decide_youtube_block_action(3, Duration::from_secs(60)),
            None
        );
    }

    #[test]
    fn unproductive_watch_accumulator_flushes_clamps_and_blocks() {
        let mut acc = UnproductiveWatchAccumulator::default();
        let mut budget = YoutubeBudgetStatus::default();
        let t0 = 10_000u64;

        // 500ms ticks accumulate and flush at YT_WATCH_FLUSH_SECS (3s)
        for _ in 0..5 {
            assert_eq!(
                acc.on_unproductive_tick("dQw4w9WgXcQ", Duration::from_millis(500), &budget, t0),
                WatchTickAction::Accumulate
            );
        }
        assert_eq!(
            acc.on_unproductive_tick("dQw4w9WgXcQ", Duration::from_millis(500), &budget, t0),
            WatchTickAction::Flush {
                elapsed_secs: YT_WATCH_FLUSH_SECS,
                video_id: "dQw4w9WgXcQ".to_string()
            }
        );

        // Sleep spike clamped to 2s max per tick
        assert_eq!(
            acc.on_unproductive_tick("dQw4w9WgXcQ", Duration::from_secs(3600), &budget, t0),
            WatchTickAction::Accumulate
        );
        // Switching away flushes the 2 clamped seconds
        assert_eq!(
            acc.on_not_watching_unproductive(),
            Some((2, Some("dQw4w9WgXcQ".to_string())))
        );
        assert_eq!(acc.on_not_watching_unproductive(), None);

        // Immediate flush when crossing the 40m threshold
        budget.used_secs = budget.limit_secs - 1;
        budget.resets_at = Some(t0 + 3600);
        assert_eq!(
            acc.on_unproductive_tick("dQw4w9WgXcQ", Duration::from_millis(1200), &budget, t0),
            WatchTickAction::Flush {
                elapsed_secs: 1,
                video_id: "dQw4w9WgXcQ".to_string()
            }
        );

        // When limit is reached and window active -> BlockNow
        budget.used_secs = budget.limit_secs;
        budget.blocking_active = true;
        assert_eq!(
            acc.on_unproductive_tick("dQw4w9WgXcQ", Duration::from_millis(500), &budget, t0),
            WatchTickAction::BlockNow
        );

        // Once 6h window expires -> unblocks and accumulates again
        assert_eq!(
            acc.on_unproductive_tick(
                "dQw4w9WgXcQ",
                Duration::from_millis(500),
                &budget,
                t0 + 3600
            ),
            WatchTickAction::Accumulate
        );
    }

    #[test]
    fn browser_aumid_matching() {
        assert!(is_browser_aumid("Vivaldi.U3PT4LEUVEMEM374AJ777ZKDDU"));
        assert!(is_browser_aumid("Chrome"));
        assert!(is_browser_aumid("MSEdge"));
        assert!(is_browser_aumid("Brave.1234"));
        assert!(is_browser_aumid("308046B0AF4A39CB.MozillaFirefox"));
        assert!(is_browser_aumid("OperaStable"));
        assert!(!is_browser_aumid("Spotify.exe"));
        assert!(!is_browser_aumid("Steam.exe"));
        assert!(!is_browser_aumid("VLC.MediaPlayer"));
    }

    #[test]
    fn media_title_matching_and_unproductive_selection() {
        assert!(media_titles_match(
            "(2) I Survived Britain's Cheapest Sleeper Train | Ft. @CDawgVA",
            "I Survived Britain's Cheapest Sleeper Train | Ft. @CDawgVA"
        ));
        assert!(media_titles_match(
            "Hitman VR Speedruns Are Hilarious - YouTube",
            "Hitman VR Speedruns Are Hilarious"
        ));
        assert!(!media_titles_match("Paused Music", "Completely Different Video"));

        let candidates = vec![UnproductiveCandidate {
            video_id: "UO4X2oKmi68".to_string(),
            title: Some("I Survived Britain's Cheapest Sleeper Train | Ft. @CDawgVA".to_string()),
            channel_name: Some("Abroad in Japan".to_string()),
        }];

        // Paused session must NOT count.
        let paused = vec![BrowserMediaSnapshot {
            app_id: "Vivaldi.U3PT4LEUVEMEM374AJ777ZKDDU".to_string(),
            playing: false,
            title: "I Survived Britain's Cheapest Sleeper Train | Ft. @CDawgVA".to_string(),
            artist: "Abroad in Japan".to_string(),
        }];
        assert_eq!(
            find_playing_unproductive_video(&paused, &candidates, Some("UO4X2oKmi68"), Some("vivaldi.exe")),
            None
        );

        // Playing session counts even when browser is NOT foreground.
        let playing = vec![BrowserMediaSnapshot {
            app_id: "Vivaldi.U3PT4LEUVEMEM374AJ777ZKDDU".to_string(),
            playing: true,
            title: "I Survived Britain's Cheapest Sleeper Train | Ft. @CDawgVA".to_string(),
            artist: "Abroad in Japan".to_string(),
        }];
        assert_eq!(
            find_playing_unproductive_video(&playing, &candidates, None, None),
            Some(("UO4X2oKmi68".to_string(), 0))
        );

        // Empty-title fallback requires foreground browser match.
        let empty_title = vec![BrowserMediaSnapshot {
            app_id: "Vivaldi.U3PT4LEUVEMEM374AJ777ZKDDU".to_string(),
            playing: true,
            title: String::new(),
            artist: String::new(),
        }];
        assert_eq!(
            find_playing_unproductive_video(
                &empty_title,
                &candidates,
                Some("UO4X2oKmi68"),
                Some("vivaldi.exe")
            ),
            Some(("UO4X2oKmi68".to_string(), 0))
        );
        assert_eq!(
            find_playing_unproductive_video(
                &empty_title,
                &candidates,
                Some("UO4X2oKmi68"),
                Some("chrome.exe")
            ),
            None
        );
    }

    #[test]
    fn youtube_override_spares_only_target_video() {
        let mut budget = YoutubeBudgetStatus::default();
        let t0 = 50_000u64;
        budget.used_secs = budget.limit_secs;
        budget.blocking_active = true;
        budget.resets_at = Some(t0 + 21_600);
        budget.override_video_id = Some("UO4X2oKmi68".to_string());

        assert!(budget.is_blocking_at(t0));
        assert!(budget.is_video_overridden_at("UO4X2oKmi68", t0));
        assert!(!budget.is_video_overridden_at("dQw4w9WgXcQ", t0));
        // After 6h window expires, exemption clears too
        assert!(!budget.is_video_overridden_at("UO4X2oKmi68", t0 + 21_600));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "read-only live check against Windows SMTC browser media sessions"]
    fn live_smtc_reads_browser_sessions() {
        use std::ptr;
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        unsafe {
            let _ = CoInitializeEx(Some(ptr::null()), COINIT_MULTITHREADED);
            let mgr = win_watcher::init_smtc_manager().expect("SMTC manager init failed");
            let sessions = win_watcher::read_browser_media_sessions(&mgr);
            println!("Live browser SMTC sessions: {}", sessions.len());
            for (s, _) in &sessions {
                println!(
                    "  app_id={} playing={} title={:?} artist={:?}",
                    s.app_id, s.playing, s.title, s.artist
                );
            }
            CoUninitialize();
        }
    }
}
