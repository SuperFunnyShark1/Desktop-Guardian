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

pub const POLL_INTERVAL_MS: u64 = 500;
pub const STATUS_REFRESH_SECS: u64 = 10;
pub const CLOSE_COOLDOWN_MS: u64 = 2_500;

pub const BROWSER_EXES: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "brave.exe",
    "vivaldi.exe",
    "firefox.exe",
    "opera.exe",
];

pub const STEAM_EXES: &[&str] = &["steam.exe", "steamwebhelper.exe"];

/// Returns `true` for Steam desktop client / embedded browser executables.
/// Steam is NEVER terminated via `TerminateProcess`; matching pages trigger a
/// non-destructive browser-back navigation command instead.
pub fn is_steam_exe(exe_name: &str) -> bool {
    let base = exe_name
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(exe_name)
        .trim();
    STEAM_EXES.iter().any(|b| base.eq_ignore_ascii_case(b))
}

/// Pure, unit-testable guard for Steam foreground windows.
///
/// Matches:
/// - Any URL matching an active `blocked_url_paths` entry (including query
///   strings like `?l=spanish`).
/// - Adult Only hub titles (`"adult only"`, `"solo para adultos"`) when
///   `store.steampowered.com/adultonly` is blocked.
/// - Store Preferences titles (`"store preferences"`, `"preferencias de la tienda"`)
///   when `store.steampowered.com/account/preferences` is blocked.
///
/// Normal Steam Store pages (e.g., `store.steampowered.com/app/570/Dota_2/`)
/// return `None`.
pub fn evaluate_steam_check(
    url_text: Option<&str>,
    title_text: &str,
    blocked_url_paths: &[String],
) -> Option<String> {
    if blocked_url_paths.is_empty() {
        return None;
    }

    if let Some(url) = url_text {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            for rule in blocked_url_paths {
                if shared::url_path::url_matches_blocked_path(trimmed, rule) {
                    return Some(rule.clone());
                }
            }
        }
    }

    let lower_title = title_text.to_ascii_lowercase();
    let adult_blocked = blocked_url_paths
        .iter()
        .any(|p| p.eq_ignore_ascii_case("store.steampowered.com/adultonly"));
    if adult_blocked
        && (lower_title.contains("adult only") || lower_title.contains("solo para adultos"))
    {
        return Some("store.steampowered.com/adultonly".to_string());
    }

    let prefs_blocked = blocked_url_paths
        .iter()
        .any(|p| p.eq_ignore_ascii_case("store.steampowered.com/account/preferences"));
    if prefs_blocked
        && (lower_title.contains("store preferences")
            || lower_title.contains("preferencias de la tienda"))
    {
        return Some("store.steampowered.com/account/preferences".to_string());
    }

    None
}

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

#[derive(Default)]
struct WatcherPolicy {
    keywords: Vec<String>,
    blocked_url_paths: Vec<String>,
    paused: bool,
}

fn refresh_policy(pipe_name: &str) -> Option<WatcherPolicy> {
    match send_request(pipe_name, &RequestEnvelope::new(Request::Status)) {
        Ok(reply) => match reply.response {
            Response::Status(st) => Some(WatcherPolicy {
                keywords: st.blocked_keywords,
                blocked_url_paths: st.blocked_url_paths,
                paused: st.paused,
            }),
            _ => None,
        },
        Err(_) => None,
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
    use std::collections::HashMap;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows::core::VARIANT;
    use windows::Win32::Foundation::HWND as WinHwnd;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationValuePattern,
        TreeScope_Descendants, UIA_ControlTypePropertyId, UIA_DocumentControlTypeId,
        UIA_EditControlTypeId, UIA_ValuePatternId,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, HWND};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
        PostMessageW, WM_CLOSE,
    };

    use super::{
        evaluate_browser_check, evaluate_steam_check, extract_url_host, is_browser_exe,
        is_steam_exe, log_event, refresh_policy, should_close_with_cooldown, CLOSE_COOLDOWN_MS,
        DEFAULT_ALLOWLISTED_DOMAINS, POLL_INTERVAL_MS, STATUS_REFRESH_SECS,
    };

    const WM_APPCOMMAND: u32 = 0x0319;
    const APPCOMMAND_BROWSER_BACKWARD: isize = 1;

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
    /// renderer widget (e.g., Gemini chat box, search input inside a webpage).
    unsafe fn is_inside_document(uia: &IUIAutomation, elem: &IUIAutomationElement) -> bool {
        let Ok(walker) = uia.ControlViewWalker() else {
            return true; // fail safe
        };
        let mut cur = elem.clone();
        for _ in 0..16 {
            let Ok(parent) = walker.GetParentElement(&cur) else {
                break;
            };
            if let Ok(ct) = parent.CurrentControlType() {
                if ct == UIA_DocumentControlTypeId {
                    return true;
                }
            }
            if let Ok(cls) = parent.CurrentClassName() {
                if cls.to_string().eq_ignore_ascii_case("Chrome_RenderWidgetHostHWND") {
                    return true;
                }
            }
            cur = parent;
        }
        false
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

        name.contains("address")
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

    fn read_address_bar_via_uia(uia: &IUIAutomation, hwnd: HWND) -> Option<String> {
        unsafe {
            let root = uia.ElementFromHandle(WinHwnd(hwnd)).ok()?;

            // Fast path: focused element ONLY if it is browser chrome's actual
            // address bar (NEVER a chat box / form input inside Document).
            if let Ok(focused) = uia.GetFocusedElement() {
                if let Ok(ctrl_type) = focused.CurrentControlType() {
                    if ctrl_type == UIA_EditControlTypeId
                        && !is_inside_document(uia, &focused)
                        && looks_like_address_bar(&focused)
                    {
                        if let Some(val) = read_value_pattern(&focused) {
                            return Some(val);
                        }
                    }
                }
            }

            // Descendant scan: skip every Edit inside Document; prefer named
            // address-bar / omnibox controls, falling back only to a chrome-level
            // Edit whose value parses as a URL/host.
            let edit_var = VARIANT::from(UIA_EditControlTypeId.0);
            let cond = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &edit_var)
                .ok()?;
            let all = root.FindAll(TreeScope_Descendants, &cond).ok()?;
            let count = all.Length().ok()?;

            let mut fallback_url: Option<String> = None;
            for i in 0..count.min(48) {
                let Ok(elem) = all.GetElement(i) else {
                    continue;
                };
                if is_inside_document(uia, &elem) {
                    continue;
                }
                let Some(val) = read_value_pattern(&elem) else {
                    continue;
                };
                if looks_like_address_bar(&elem) {
                    return Some(val);
                }
                if fallback_url.is_none() && extract_url_host(&val).is_some() {
                    fallback_url = Some(val);
                }
            }

            fallback_url
        }
    }

    pub fn run_loop(pipe_name: &str, stop_flag: &AtomicBool) {
        let com_ok = unsafe { CoInitializeEx(Some(ptr::null()), COINIT_APARTMENTTHREADED) };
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

        let mut policy = refresh_policy(pipe_name).unwrap_or_default();
        let mut next_refresh = Instant::now() + Duration::from_secs(STATUS_REFRESH_SECS);
        let mut last_closed: HashMap<isize, Instant> = HashMap::new();
        let cooldown = Duration::from_millis(CLOSE_COOLDOWN_MS);
        let poll = Duration::from_millis(POLL_INTERVAL_MS);

        while !stop_flag.load(Ordering::SeqCst) {
            let now = Instant::now();
            if now >= next_refresh {
                if let Some(updated) = refresh_policy(pipe_name) {
                    policy = updated;
                }
                next_refresh = now + Duration::from_secs(STATUS_REFRESH_SECS);
            }

            if !policy.paused
                && (!policy.keywords.is_empty() || !policy.blocked_url_paths.is_empty())
            {
                let hwnd = unsafe { GetForegroundWindow() };
                if !hwnd.is_null() {
                    if let Some(exe) = process_exe_name(hwnd) {
                        if !policy.blocked_url_paths.is_empty() && is_steam_exe(&exe) {
                            let url_text = uia
                                .as_ref()
                                .and_then(|u| read_address_bar_via_uia(u, hwnd));
                            let title_text = window_title(hwnd);
                            if let Some(matched_path) = evaluate_steam_check(
                                url_text.as_deref(),
                                &title_text,
                                &policy.blocked_url_paths,
                            ) {
                                if should_close_with_cooldown(
                                    &mut last_closed,
                                    hwnd as isize,
                                    now,
                                    cooldown,
                                ) {
                                    let src = url_text.as_deref().unwrap_or(title_text.as_str());
                                    log_event(&format!(
                                        "Steam guard matched '{matched_path}' in {exe} (hwnd={hwnd:p}, source=\"{src}\"); sending APPCOMMAND_BROWSER_BACKWARD (never TerminateProcess)."
                                    ));
                                    unsafe {
                                        PostMessageW(
                                            hwnd,
                                            WM_APPCOMMAND,
                                            hwnd as usize,
                                            APPCOMMAND_BROWSER_BACKWARD << 16,
                                        );
                                    }
                                }
                            }
                        } else if !policy.keywords.is_empty() && is_browser_exe(&exe) {
                            let url_text = uia
                                .as_ref()
                                .and_then(|u| read_address_bar_via_uia(u, hwnd));
                            let title_text = window_title(hwnd);

                            if let Some(matched) = evaluate_browser_check(
                                url_text.as_deref(),
                                &title_text,
                                &policy.keywords,
                                DEFAULT_ALLOWLISTED_DOMAINS,
                            ) {
                                if should_close_with_cooldown(
                                    &mut last_closed,
                                    hwnd as isize,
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
                                }
                            }
                        }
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
    fn steam_guard_matches_adult_only_and_preferences_only() {
        assert!(is_steam_exe("steam.exe"));
        assert!(is_steam_exe(r"C:\Program Files (x86)\Steam\bin\cef\cef.win7x64\steamwebhelper.exe"));
        assert!(!is_steam_exe("chrome.exe"));

        let rules = vec![
            "store.steampowered.com/adultonly".to_string(),
            "store.steampowered.com/account/preferences".to_string(),
        ];

        // Adult Only URL (with query string) & English/Spanish titles -> matched
        assert_eq!(
            evaluate_steam_check(
                Some("https://store.steampowered.com/adultonly/?l=spanish"),
                "Steam",
                &rules
            ),
            Some("store.steampowered.com/adultonly".to_string())
        );
        assert_eq!(
            evaluate_steam_check(None, "Adult Only Sexual Content - Steam", &rules),
            Some("store.steampowered.com/adultonly".to_string())
        );
        assert_eq!(
            evaluate_steam_check(None, "Solo para adultos - Steam", &rules),
            Some("store.steampowered.com/adultonly".to_string())
        );

        // Store Preferences -> matched when in rules
        assert_eq!(
            evaluate_steam_check(None, "Store Preferences", &rules),
            Some("store.steampowered.com/account/preferences".to_string())
        );

        // Normal Steam store page -> MUST NOT match
        assert_eq!(
            evaluate_steam_check(
                Some("https://store.steampowered.com/app/570/Dota_2/"),
                "Dota 2 on Steam",
                &rules
            ),
            None
        );

        // Preferences removed from rules -> Store Preferences allowed
        let adult_only = vec!["store.steampowered.com/adultonly".to_string()];
        assert_eq!(
            evaluate_steam_check(None, "Store Preferences", &adult_only),
            None
        );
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
}
