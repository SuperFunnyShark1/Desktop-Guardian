#![cfg_attr(windows, windows_subsystem = "windows")]

//! Ultra-lightweight Desktop Guardian taskbar tray launcher.
//!
//! Keeps idle RAM minimal by delegating all dashboard UI to `guard-gui.exe`
//! (launched on demand beside this executable, exits completely when closed).
//! - Left-click cat icon: launch or focus `guard-gui.exe`.
//! - Right-click cat icon: tiny 2-item native Win32 menu (`Open Desktop Guardian`, `Quit Tray`).

mod keyword_watcher;

#[cfg(windows)]
mod win_app {
    use std::collections::VecDeque;
    use std::ffi::OsStr;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::process::Command;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH};

    use shared::ipc::{Request, RequestEnvelope, Response, DEFAULT_PIPE_NAME};
    use shared::pipe::send_request;
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
        POINT, WPARAM,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
        DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, LoadIconW, PostMessageW,
        PostQuitMessage, RegisterClassW, SetForegroundWindow, ShowWindow, TrackPopupMenu,
        TranslateMessage, MF_SEPARATOR, MF_STRING, MSG, SW_RESTORE, TPM_BOTTOMALIGN, TPM_NONOTIFY,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_NULL, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    const WM_DG_TRAY_EVENT: u32 = WM_APP + 1;
    const WM_DG_OPEN_GUI: u32 = WM_APP + 2;
    const WM_DG_AUTHORIZED_QUIT: u32 = WM_APP + 3;

    const MENU_CMD_OPEN: usize = 1;
    const MENU_CMD_QUIT: usize = 2;

    const MSG_WND_CLASS: &str = "DesktopGuardianTrayMsgWnd";
    const GUI_WINDOW_TITLE: &str = "Desktop Guardian";
    const SINGLE_INSTANCE_MUTEX: &str = r"Local\DesktopGuardianTray";

    const ICON_32_RGBA: &[u8] = include_bytes!("../../../assets/tray_32.rgba");

    static TRAY_QUEUE: OnceLock<Mutex<VecDeque<TrayIconEvent>>> = OnceLock::new();
    static DEBUG_LOG_PATH: OnceLock<Mutex<PathBuf>> = OnceLock::new();
    static PIPE_NAME: OnceLock<String> = OnceLock::new();
    static MENU_OPEN: OnceLock<Mutex<bool>> = OnceLock::new();
    static TRAY_HANDLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    fn debug_log(msg: &str) {
        let Some(lock) = DEBUG_LOG_PATH.get() else {
            return;
        };
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        if let Ok(path) = lock.lock() {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&*path) {
                let _ = writeln!(f, "[{ts}] {msg}");
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn parse_args() -> (String, bool) {
        let mut pipe = DEFAULT_PIPE_NAME.to_string();
        let mut debug = false;
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--pipe" => {
                    if let Some(val) = args.next() {
                        pipe = val;
                    }
                }
                "--debug-log" => debug = true,
                _ => {}
            }
        }
        (pipe, debug)
    }

    fn focus_existing_gui() -> bool {
        let title_w = to_wide(GUI_WINDOW_TITLE);
        let hwnd = unsafe { FindWindowW(ptr::null(), title_w.as_ptr()) };
        if !hwnd.is_null() {
            unsafe {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
            debug_log(&format!("Focused existing guard-gui window hwnd={hwnd:p}"));
            return true;
        }
        false
    }

    fn open_gui_with_arg(extra_arg: Option<&str>) {
        if extra_arg.is_none() && focus_existing_gui() {
            return;
        }

        let Ok(exe) = std::env::current_exe() else {
            debug_log("Failed to resolve current_exe path.");
            return;
        };
        let Some(dir) = exe.parent() else {
            return;
        };
        let gui_path = dir.join("guard-gui.exe");
        let pipe = PIPE_NAME
            .get()
            .map(String::as_str)
            .unwrap_or(DEFAULT_PIPE_NAME);

        let mut cmd = Command::new(&gui_path);
        if pipe != DEFAULT_PIPE_NAME {
            cmd.arg("--pipe").arg(pipe);
        }
        if let Some(arg) = extra_arg {
            cmd.arg(arg);
        }

        match cmd.spawn() {
            Ok(child) => {
                debug_log(&format!(
                    "Spawned '{}' {:?} (pid={})",
                    gui_path.display(),
                    extra_arg,
                    child.id()
                ));
            }
            Err(e) => {
                debug_log(&format!("Failed to spawn '{}': {e}", gui_path.display()));
            }
        }
    }

    fn open_or_focus_gui() {
        open_gui_with_arg(None);
    }

    fn request_quit_tray() {
        let pipe = PIPE_NAME
            .get()
            .map(String::as_str)
            .unwrap_or(DEFAULT_PIPE_NAME);
        let active = match send_request(pipe, &RequestEnvelope::new(Request::Status)) {
            Ok(reply) => match reply.response {
                Response::Status(st) => !st.paused,
                _ => false,
            },
            // Allow direct exit if service is unreachable so dev cleanup isn't stuck.
            Err(_) => false,
        };

        if active {
            debug_log("Protection is active; launching guard-gui --quit-tray for challenge gate.");
            open_gui_with_arg(Some("--quit-tray"));
        } else {
            debug_log("Protection paused or service offline; exiting tray directly.");
            TRAY_HANDLE.store(false, Ordering::SeqCst);
            unsafe {
                PostQuitMessage(0);
            }
        }
    }

    fn show_context_menu(hwnd: HWND) {
        let lock = MENU_OPEN.get_or_init(|| Mutex::new(false));
        {
            let Ok(mut open) = lock.lock() else {
                return;
            };
            if *open {
                debug_log("Context menu skipped (already open)");
                return;
            }
            *open = true;
        }

        let hmenu = unsafe { CreatePopupMenu() };
        if !hmenu.is_null() {
            let open_w = to_wide("Open Desktop Guardian");
            let quit_w = to_wide("Quit Tray");
            unsafe {
                AppendMenuW(hmenu, MF_STRING, MENU_CMD_OPEN, open_w.as_ptr());
                AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
                AppendMenuW(hmenu, MF_STRING, MENU_CMD_QUIT, quit_w.as_ptr());
            }

            let mut pt = POINT { x: 0, y: 0 };
            let got_pos = unsafe { GetCursorPos(&mut pt) };
            let fg_ok = unsafe { SetForegroundWindow(hwnd) };
            debug_log(&format!(
                "TrackPopupMenu start: cursor=({}, {}), got_pos={got_pos}, SetForegroundWindow={fg_ok}",
                pt.x, pt.y
            ));

            let cmd = unsafe {
                TrackPopupMenu(
                    hmenu,
                    TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    ptr::null(),
                )
            };
            let err = if cmd == 0 {
                unsafe { GetLastError() }
            } else {
                0
            };
            unsafe {
                PostMessageW(hwnd, WM_NULL, 0, 0);
                DestroyMenu(hmenu);
            }
            debug_log(&format!("TrackPopupMenu returned cmd={cmd}, GetLastError={err}"));

            if let Ok(mut open) = lock.lock() {
                *open = false;
            }

            match cmd as usize {
                MENU_CMD_OPEN => open_or_focus_gui(),
                MENU_CMD_QUIT => request_quit_tray(),
                _ => {}
            }
        } else if let Ok(mut open) = lock.lock() {
            *open = false;
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_DG_OPEN_GUI => {
                debug_log("WM_DG_OPEN_GUI received from duplicate tray launch");
                open_or_focus_gui();
                return 0;
            }
            WM_DG_AUTHORIZED_QUIT => {
                debug_log("WM_DG_AUTHORIZED_QUIT received after challenge passed; exiting tray.");
                TRAY_HANDLE.store(false, Ordering::SeqCst);
                PostQuitMessage(0);
                return 0;
            }
            WM_DG_TRAY_EVENT => {
                let events: Vec<TrayIconEvent> = TRAY_QUEUE
                    .get()
                    .and_then(|q| q.lock().ok())
                    .map(|mut q| q.drain(..).collect())
                    .unwrap_or_default();

                let mut want_open = false;
                let mut want_menu = false;
                for ev in events {
                    if let TrayIconEvent::Click {
                        button,
                        button_state,
                        ..
                    } = ev
                    {
                        debug_log(&format!(
                            "TrayIconEvent::Click button={button:?}, state={button_state:?}"
                        ));
                        if button_state == MouseButtonState::Up {
                            match button {
                                MouseButton::Left => want_open = true,
                                MouseButton::Right => want_menu = true,
                                _ => {}
                            }
                        }
                    }
                }

                if want_menu {
                    show_context_menu(hwnd);
                } else if want_open {
                    open_or_focus_gui();
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub fn run() {
        let (pipe, debug) = parse_args();
        if debug {
            let path = std::env::temp_dir().join("guard-tray.log");
            let _ = DEBUG_LOG_PATH.set(Mutex::new(path));
            debug_log(&format!(
                "=== guard-tray launcher starting (pid={}, pipe='{pipe}') ===",
                std::process::id()
            ));
        }

        let mutex_name = to_wide(SINGLE_INSTANCE_MUTEX);
        let mutex = unsafe { CreateMutexW(ptr::null(), 0, mutex_name.as_ptr()) };
        if !mutex.is_null() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            debug_log("Single-instance mutex already exists; forwarding open-gui signal and exiting.");
            let cls_w = to_wide(MSG_WND_CLASS);
            let existing = unsafe { FindWindowW(cls_w.as_ptr(), ptr::null()) };
            if !existing.is_null() {
                unsafe {
                    PostMessageW(existing, WM_DG_OPEN_GUI, 0, 0);
                }
            }
            unsafe {
                CloseHandle(mutex);
            }
            return;
        }
        let _mutex_guard = HandleGuard(mutex);

        let _ = PIPE_NAME.set(pipe);
        let _ = TRAY_QUEUE.set(Mutex::new(VecDeque::new()));

        let cls_w = to_wide(MSG_WND_CLASS);
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
        let hicon = unsafe { LoadIconW(hinst, 1usize as *const u16) };
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: hicon,
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: cls_w.as_ptr(),
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }

        // Invisible top-level tool window (NOT HWND_MESSAGE) so SetForegroundWindow
        // and TrackPopupMenu work cleanly on Windows 11.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                cls_w.as_ptr(),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            debug_log(&format!("Failed to create owner window (err={})", unsafe {
                GetLastError()
            }));
            return;
        }

        let hwnd_val = hwnd as usize;
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let Some(q) = TRAY_QUEUE.get() {
                if let Ok(mut guard) = q.lock() {
                    guard.push_back(event);
                }
            }
            unsafe {
                PostMessageW(hwnd_val as HWND, WM_DG_TRAY_EVENT, 0, 0);
            }
        }));

        let icon = Icon::from_rgba(ICON_32_RGBA.to_vec(), 32, 32)
            .expect("valid embedded 32x32 RGBA icon");
        let _tray: TrayIcon = match TrayIconBuilder::new()
            .with_menu_on_left_click(false)
            .with_menu_on_right_click(false)
            .with_tooltip("Desktop Guardian — click to open")
            .with_icon(icon)
            .build()
        {
            Ok(t) => t,
            Err(e) => {
                debug_log(&format!("TrayIconBuilder::build failed: {e}"));
                return;
            }
        };
        TRAY_HANDLE.store(true, std::sync::atomic::Ordering::SeqCst);

        let watcher_stop = Arc::new(AtomicBool::new(false));
        let watcher_pipe = PIPE_NAME
            .get()
            .cloned()
            .unwrap_or_else(|| DEFAULT_PIPE_NAME.to_string());
        let watcher_handle =
            super::keyword_watcher::spawn_keyword_watcher(watcher_pipe, Arc::clone(&watcher_stop));

        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            let ret = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
            if ret <= 0 || !TRAY_HANDLE.load(Ordering::SeqCst) {
                break;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        watcher_stop.store(true, Ordering::SeqCst);
        watcher_handle.thread().unpark();
        let _ = watcher_handle.join();
        debug_log("guard-tray exited cleanly.");
    }
}

fn main() {
    #[cfg(windows)]
    win_app::run();
}
