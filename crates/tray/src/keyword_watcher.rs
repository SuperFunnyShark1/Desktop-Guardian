use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use shared::ipc::{Request, RequestEnvelope, Response};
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
    paused: bool,
}

fn refresh_policy(pipe_name: &str) -> Option<WatcherPolicy> {
    match send_request(pipe_name, &RequestEnvelope::new(Request::Status)) {
        Ok(reply) => match reply.response {
            Response::Status(st) => Some(WatcherPolicy {
                keywords: st.blocked_keywords,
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
pub fn spawn_keyword_watcher(pipe_name: String, stop_flag: Arc<AtomicBool>) -> thread::JoinHandle<()> {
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

    use shared::keywords::match_keyword;
    use windows::core::VARIANT;
    use windows::Win32::Foundation::HWND as WinHwnd;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationValuePattern, TreeScope_Descendants,
        UIA_ControlTypePropertyId, UIA_EditControlTypeId, UIA_ValuePatternId,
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
        is_browser_exe, log_event, refresh_policy, should_close_with_cooldown, CLOSE_COOLDOWN_MS,
        POLL_INTERVAL_MS, STATUS_REFRESH_SECS,
    };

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

    fn read_address_bar_via_uia(uia: &IUIAutomation, hwnd: HWND) -> Option<String> {
        unsafe {
            let root = uia.ElementFromHandle(WinHwnd(hwnd)).ok()?;
            let edit_var = VARIANT::from(UIA_EditControlTypeId.0);
            let cond = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &edit_var)
                .ok()?;

            // Prefer the focused edit element if it belongs to this browser window
            // (fast path while typing in the address bar).
            if let Ok(focused) = uia.GetFocusedElement() {
                if let Ok(ctrl_type) = focused.CurrentControlType() {
                    if ctrl_type == UIA_EditControlTypeId {
                        if let Ok(pattern) =
                            focused.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                        {
                            if let Ok(val) = pattern.CurrentValue() {
                                let s = val.to_string();
                                if !s.trim().is_empty() {
                                    return Some(s);
                                }
                            }
                        }
                    }
                }
            }

            // Fallback: find the first Edit descendant exposing ValuePattern (address bar).
            let found = root.FindFirst(TreeScope_Descendants, &cond).ok()?;
            let pattern = found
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
    }

    pub fn run_loop(pipe_name: &str, stop_flag: &AtomicBool) {
        let com_ok = unsafe { CoInitializeEx(Some(ptr::null()), COINIT_APARTMENTTHREADED) };
        let _com_guard = if com_ok.is_ok() {
            Some(ComGuard)
        } else {
            None
        };

        let uia: Option<IUIAutomation> = unsafe {
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()
        };
        if uia.is_none() {
            log_event("UI Automation unavailable; falling back to window-title checks only.");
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

            if !policy.paused && !policy.keywords.is_empty() {
                let hwnd = unsafe { GetForegroundWindow() };
                if !hwnd.is_null() {
                    if let Some(exe) = process_exe_name(hwnd) {
                        if is_browser_exe(&exe) {
                            let url_text = uia
                                .as_ref()
                                .and_then(|u| read_address_bar_via_uia(u, hwnd));
                            let title_text = window_title(hwnd);

                            let hit = url_text
                                .as_deref()
                                .and_then(|u| match_keyword(u, &policy.keywords))
                                .or_else(|| match_keyword(&title_text, &policy.keywords));

                            if let Some(matched) = hit {
                                if should_close_with_cooldown(
                                    &mut last_closed,
                                    hwnd as isize,
                                    now,
                                    cooldown,
                                ) {
                                    log_event(&format!(
                                        "Matched keyword '{matched}' in {exe} (hwnd={hwnd:p}); sending WM_CLOSE."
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
        assert!(is_browser_exe(r"C:\Program Files\Vivaldi\Application\Vivaldi.EXE"));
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
