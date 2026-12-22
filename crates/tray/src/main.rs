#![cfg_attr(windows, windows_subsystem = "windows")]

use shared::domain::normalize_domain;

/// Splits comma-, semicolon-, or newline-separated domain input into trimmed
/// non-empty entries.
pub fn parse_domain_entries(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c == ';' || c == '\n' || c == '\r')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Evaluates whether a raw keyboard/mouse shortcut in the challenge input box
/// must be blocked as a copy/paste/cut attempt.
#[cfg(windows)]
pub fn is_blocked_edit_shortcut(vk: u32, ctrl_down: bool, shift_down: bool) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_C, VK_INSERT, VK_V, VK_X};

    if ctrl_down && (vk == VK_V as u32 || vk == VK_C as u32 || vk == VK_X as u32) {
        return true;
    }
    if (shift_down || ctrl_down) && vk == VK_INSERT as u32 {
        return true;
    }
    false
}

/// Validates and normalizes user-entered domains for preview/reporting without
/// contacting the service yet.
pub fn classify_domain_entries(
    raw: &str,
    existing: &[String],
) -> (Vec<String>, Vec<String>, Vec<(String, String)>) {
    let mut to_add = Vec::new();
    let mut already_blocked = Vec::new();
    let mut invalid = Vec::new();

    for item in parse_domain_entries(raw) {
        match normalize_domain(&item) {
            Ok(canonical) => {
                if existing.contains(&canonical) || to_add.contains(&canonical) {
                    if !already_blocked.contains(&canonical) {
                        already_blocked.push(canonical);
                    }
                } else {
                    to_add.push(canonical);
                }
            }
            Err(e) => invalid.push((item, e.to_string())),
        }
    }

    (to_add, already_blocked, invalid)
}

#[cfg(windows)]
mod win_app {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::ptr;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Instant;

    use shared::challenge::{ChallengePrompt, ProtectedAction};
    use shared::ipc::{Request, RequestEnvelope, Response, ServiceStatus, DEFAULT_PIPE_NAME};
    use shared::pipe::send_request;
    use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::Foundation::{
        GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        CreateFontW, DeleteObject, GetStockObject, COLOR_WINDOW, HFONT, DEFAULT_GUI_FONT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        EnableWindow, GetKeyState, SetFocus, VK_CONTROL, VK_SHIFT,
    };
    use windows_sys::Win32::UI::Shell::{
        DefSubclassProc, DragAcceptFiles, SetWindowSubclass, ShellExecuteW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW, KillTimer, LoadIconW,
        MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW,
        SetForegroundWindow, SetTimer, SetWindowTextW, ShowWindow, TranslateMessage, CB_ADDSTRING,
        CB_SETCURSEL, CBS_DROPDOWN, CBS_HASSTRINGS, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE,
        ES_NUMBER, HWND_MESSAGE, ICON_BIG, ICON_SMALL, MB_ICONERROR, MB_ICONINFORMATION,
        MB_ICONWARNING, MB_OK, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WM_APP, WM_CHAR, WM_CLOSE,
        WM_COMMAND, WM_CONTEXTMENU, WM_COPY, WM_CUT, WM_DROPFILES, WM_KEYDOWN, WM_PASTE,
        WM_SETFONT, WM_SETICON, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION,
        WS_CHILD, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
    };

    const SS_LEFT: u32 = 0x0000_0000;
    const SS_NOPREFIX: u32 = 0x0000_0080;

    use super::{classify_domain_entries, is_blocked_edit_shortcut};

    const WM_DG_TRAY_EVENT: u32 = WM_APP + 1;
    const WM_DG_MENU_EVENT: u32 = WM_APP + 2;

    const ID_OK: isize = 1001;
    const ID_CANCEL: isize = 1002;
    const ID_EDIT: isize = 1003;
    const ID_STATUS_LABEL: isize = 1004;
    const ID_TIMER_LABEL: isize = 1005;
    const TIMER_ID: usize = 1;

    static TRAY_QUEUE: OnceLock<Mutex<VecDeque<TrayIconEvent>>> = OnceLock::new();
    static MENU_QUEUE: OnceLock<Mutex<VecDeque<MenuEvent>>> = OnceLock::new();

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn pipe_name() -> String {
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            if arg == "--pipe" {
                if let Some(val) = args.next() {
                    return val;
                }
            }
        }
        DEFAULT_PIPE_NAME.to_string()
    }

    fn call_pipe(pipe: &str, req: Request) -> Result<Response, String> {
        let env = RequestEnvelope::new(req);
        send_request(pipe, &env)
            .map(|reply| reply.response)
            .map_err(|e| format!("Could not reach Desktop Guardian service on '{pipe}':\n{e}"))
    }

    fn show_msg(title: &str, body: &str, flags: u32) {
        let title_w = to_wide(title);
        let body_w = to_wide(body);
        unsafe {
            MessageBoxW(ptr::null_mut(), body_w.as_ptr(), title_w.as_ptr(), flags);
        }
    }

    fn create_ui_font() -> HFONT {
        let face = to_wide("Segoe UI");
        let font = unsafe {
            CreateFontW(
                -14,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                face.as_ptr(),
            )
        };
        if font.is_null() {
            unsafe { GetStockObject(DEFAULT_GUI_FONT) as HFONT }
        } else {
            font
        }
    }

    fn set_control_font(hwnd: HWND, font: HFONT) {
        unsafe {
            SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 1);
        }
    }

    fn get_window_text(hwnd: HWND) -> String {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..copied.max(0) as usize])
    }

    fn set_window_text(hwnd: HWND, text: &str) {
        let w = to_wide(text);
        unsafe {
            SetWindowTextW(hwnd, w.as_ptr());
        }
    }

    fn center_pos(width: i32, height: i32) -> (i32, i32) {
        let sw = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let sh = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        (((sw - width) / 2).max(0), ((sh - height) / 2).max(0))
    }

    /// Loads the embedded 32x32 RGBA guardian cat icon for the Windows taskbar tray.
    fn build_app_icon() -> Icon {
        const RGBA: &[u8] = include_bytes!("../../../assets/tray_32.rgba");
        Icon::from_rgba(RGBA.to_vec(), 32, 32).expect("valid embedded 32x32 RGBA icon")
    }

    fn apply_window_icon(hwnd: HWND) {
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
        let hicon = unsafe { LoadIconW(hinst, 1usize as *const u16) };
        if !hicon.is_null() {
            unsafe {
                SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, hicon as LPARAM);
                SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, hicon as LPARAM);
            }
        }
    }

    fn ensure_class_registered(class_name: &str, wndproc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT) -> Vec<u16> {
        let wide = to_wide(class_name);
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
        let hicon = unsafe { LoadIconW(hinst, 1usize as *const u16) };
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: hicon,
            hCursor: ptr::null_mut(),
            hbrBackground: (COLOR_WINDOW + 1) as _,
            lpszMenuName: ptr::null(),
            lpszClassName: wide.as_ptr(),
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }
        wide
    }

    // -------------------------------------------------------------------------
    // Anti-copy-paste subclass for challenge EDIT control
    // -------------------------------------------------------------------------

    unsafe extern "system" fn anti_paste_subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id_subclass: usize,
        _ref_data: usize,
    ) -> LRESULT {
        match msg {
            WM_PASTE | WM_CUT | WM_COPY | WM_CONTEXTMENU | WM_DROPFILES => return 0,
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let ctrl = (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
                let shift = (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
                if is_blocked_edit_shortcut(wparam as u32, ctrl, shift) {
                    return 0;
                }
            }
            WM_CHAR => {
                // Block ASCII control chars for Ctrl+C (0x03), Ctrl+V (0x16), Ctrl+X (0x18).
                if matches!(wparam, 0x03 | 0x16 | 0x18) {
                    return 0;
                }
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    // -------------------------------------------------------------------------
    // Simple modal dialog helpers
    // -------------------------------------------------------------------------

    #[derive(Default)]
    struct SimpleDialogState {
        done: bool,
        accepted: bool,
        value: String,
        edit: HWND,
    }

    thread_local! {
        static SIMPLE_STATE: RefCell<Option<SimpleDialogState>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn simple_dialog_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_COMMAND => {
                let id = (wparam & 0xFFFF) as isize;
                if id == ID_OK {
                    SIMPLE_STATE.with(|cell| {
                        if let Some(st) = cell.borrow_mut().as_mut() {
                            st.value = get_window_text(st.edit);
                            st.accepted = true;
                            st.done = true;
                        }
                    });
                    DestroyWindow(hwnd);
                    return 0;
                }
                if id == ID_CANCEL {
                    SIMPLE_STATE.with(|cell| {
                        if let Some(st) = cell.borrow_mut().as_mut() {
                            st.accepted = false;
                            st.done = true;
                        }
                    });
                    DestroyWindow(hwnd);
                    return 0;
                }
            }
            WM_CLOSE => {
                SIMPLE_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.accepted = false;
                        st.done = true;
                    }
                });
                DestroyWindow(hwnd);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn run_modal_loop(is_done: impl Fn() -> bool) {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        while !is_done() {
            let ret = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
            if ret <= 0 {
                break;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn show_multiline_input_dialog(title: &str, instructions: &str, ok_label: &str) -> Option<String> {
        let cls = ensure_class_registered("DesktopGuardianSimpleDlg", simple_dialog_proc);
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
        let font = create_ui_font();
        let (w, h) = (480, 290);
        let (x, y) = center_pos(w, h);

        let title_w = to_wide(title);
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                cls.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
                x,
                y,
                w,
                h,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        apply_window_icon(hwnd);

        let static_cls = to_wide("STATIC");
        let edit_cls = to_wide("EDIT");
        let btn_cls = to_wide("BUTTON");

        let instr_w = to_wide(instructions);
        let lbl = unsafe {
            CreateWindowExW(
                0,
                static_cls.as_ptr(),
                instr_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | SS_LEFT | SS_NOPREFIX,
                16,
                14,
                w - 48,
                44,
                hwnd,
                ID_STATUS_LABEL as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(lbl, font);

        let edit = unsafe {
            CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE as u32) | (ES_AUTOVSCROLL as u32),
                16,
                64,
                w - 48,
                130,
                hwnd,
                ID_EDIT as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(edit, font);

        let ok_w = to_wide(ok_label);
        let ok_btn = unsafe {
            CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                ok_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                w - 220,
                208,
                100,
                30,
                hwnd,
                ID_OK as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(ok_btn, font);

        let cancel_w = to_wide("Cancel");
        let cancel_btn = unsafe {
            CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                cancel_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                w - 110,
                208,
                78,
                30,
                hwnd,
                ID_CANCEL as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(cancel_btn, font);

        SIMPLE_STATE.with(|cell| {
            *cell.borrow_mut() = Some(SimpleDialogState {
                done: false,
                accepted: false,
                value: String::new(),
                edit,
            });
        });

        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(edit);
        }

        run_modal_loop(|| SIMPLE_STATE.with(|cell| cell.borrow().as_ref().map_or(true, |s| s.done)));

        unsafe {
            DeleteObject(font as _);
        }

        SIMPLE_STATE.with(|cell| cell.borrow_mut().take().filter(|s| s.accepted).map(|s| s.value))
    }

    fn show_single_line_dialog(title: &str, instructions: &str, default_value: &str, numeric_only: bool) -> Option<String> {
        let cls = ensure_class_registered("DesktopGuardianSimpleDlg", simple_dialog_proc);
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
        let font = create_ui_font();
        let (w, h) = (400, 185);
        let (x, y) = center_pos(w, h);

        let title_w = to_wide(title);
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                cls.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
                x,
                y,
                w,
                h,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        apply_window_icon(hwnd);

        let static_cls = to_wide("STATIC");
        let edit_cls = to_wide("EDIT");
        let btn_cls = to_wide("BUTTON");

        let instr_w = to_wide(instructions);
        let lbl = unsafe {
            CreateWindowExW(
                0,
                static_cls.as_ptr(),
                instr_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | SS_LEFT | SS_NOPREFIX,
                16,
                14,
                w - 48,
                36,
                hwnd,
                ID_STATUS_LABEL as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(lbl, font);

        let def_w = to_wide(default_value);
        let mut style = WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | (ES_AUTOHSCROLL as u32);
        if numeric_only {
            style |= ES_NUMBER as u32;
        }
        let edit = unsafe {
            CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                def_w.as_ptr(),
                style,
                16,
                56,
                w - 48,
                28,
                hwnd,
                ID_EDIT as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(edit, font);

        let ok_w = to_wide("Continue");
        let ok_btn = unsafe {
            CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                ok_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                w - 210,
                98,
                92,
                30,
                hwnd,
                ID_OK as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(ok_btn, font);

        let cancel_w = to_wide("Cancel");
        let cancel_btn = unsafe {
            CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                cancel_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                w - 110,
                98,
                78,
                30,
                hwnd,
                ID_CANCEL as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(cancel_btn, font);

        SIMPLE_STATE.with(|cell| {
            *cell.borrow_mut() = Some(SimpleDialogState {
                done: false,
                accepted: false,
                value: String::new(),
                edit,
            });
        });

        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(edit);
        }

        run_modal_loop(|| SIMPLE_STATE.with(|cell| cell.borrow().as_ref().map_or(true, |s| s.done)));

        unsafe {
            DeleteObject(font as _);
        }

        SIMPLE_STATE.with(|cell| cell.borrow_mut().take().filter(|s| s.accepted).map(|s| s.value))
    }

    fn show_domain_picker_dialog(domains: &[String]) -> Option<String> {
        let cls = ensure_class_registered("DesktopGuardianSimpleDlg", simple_dialog_proc);
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
        let font = create_ui_font();
        let (w, h) = (440, 200);
        let (x, y) = center_pos(w, h);

        let title_w = to_wide("Remove Domain");
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                cls.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
                x,
                y,
                w,
                h,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        apply_window_icon(hwnd);

        let static_cls = to_wide("STATIC");
        let combo_cls = to_wide("COMBOBOX");
        let btn_cls = to_wide("BUTTON");

        let instr_w = to_wide("Select or type the blocked domain to remove (challenge required):");
        let lbl = unsafe {
            CreateWindowExW(
                0,
                static_cls.as_ptr(),
                instr_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | SS_LEFT | SS_NOPREFIX,
                16,
                14,
                w - 48,
                36,
                hwnd,
                ID_STATUS_LABEL as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(lbl, font);

        let combo = unsafe {
            CreateWindowExW(
                0,
                combo_cls.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | (CBS_DROPDOWN as u32) | (CBS_HASSTRINGS as u32),
                16,
                56,
                w - 48,
                220,
                hwnd,
                ID_EDIT as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(combo, font);
        for d in domains {
            let dw = to_wide(d);
            unsafe {
                SendMessageW(combo, CB_ADDSTRING, 0, dw.as_ptr() as LPARAM);
            }
        }
        if !domains.is_empty() {
            unsafe {
                SendMessageW(combo, CB_SETCURSEL, 0, 0);
            }
        }

        let ok_w = to_wide("Continue");
        let ok_btn = unsafe {
            CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                ok_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                w - 210,
                110,
                92,
                30,
                hwnd,
                ID_OK as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(ok_btn, font);

        let cancel_w = to_wide("Cancel");
        let cancel_btn = unsafe {
            CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                cancel_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                w - 110,
                110,
                78,
                30,
                hwnd,
                ID_CANCEL as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(cancel_btn, font);

        SIMPLE_STATE.with(|cell| {
            *cell.borrow_mut() = Some(SimpleDialogState {
                done: false,
                accepted: false,
                value: String::new(),
                edit: combo,
            });
        });

        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(combo);
        }

        run_modal_loop(|| SIMPLE_STATE.with(|cell| cell.borrow().as_ref().map_or(true, |s| s.done)));

        unsafe {
            DeleteObject(font as _);
        }

        SIMPLE_STATE.with(|cell| cell.borrow_mut().take().filter(|s| s.accepted).map(|s| s.value))
    }

    // -------------------------------------------------------------------------
    // Anti-copy-paste Challenge Dialog with live min_seconds countdown
    // -------------------------------------------------------------------------

    struct ChallengeDialogState {
        done: bool,
        token: Option<String>,
        pipe: String,
        challenge_id: String,
        min_seconds: u64,
        started_at: Instant,
        edit: HWND,
        timer_label: HWND,
        submit_btn: HWND,
        status_label: HWND,
    }

    thread_local! {
        static CHALLENGE_STATE: RefCell<Option<ChallengeDialogState>> = const { RefCell::new(None) };
    }

    fn format_timer_text(elapsed: u64, min_seconds: u64) -> String {
        if min_seconds == 0 || elapsed >= min_seconds {
            format!("Reflection timer complete ({elapsed}s elapsed). You may submit.")
        } else {
            let rem = min_seconds - elapsed;
            format!("Reflection timer: {elapsed}s / {min_seconds}s ({rem}s remaining)")
        }
    }

    unsafe extern "system" fn challenge_dialog_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TIMER if wparam == TIMER_ID => {
                CHALLENGE_STATE.with(|cell| {
                    if let Some(st) = cell.borrow().as_ref() {
                        let elapsed = st.started_at.elapsed().as_secs();
                        set_window_text(st.timer_label, &format_timer_text(elapsed, st.min_seconds));
                        let ready = elapsed >= st.min_seconds;
                        EnableWindow(st.submit_btn, if ready { 1 } else { 0 });
                    }
                });
                return 0;
            }
            WM_COMMAND => {
                let id = (wparam & 0xFFFF) as isize;
                if id == ID_OK {
                    let payload = CHALLENGE_STATE.with(|cell| {
                        cell.borrow().as_ref().map(|st| {
                            (
                                st.pipe.clone(),
                                st.challenge_id.clone(),
                                get_window_text(st.edit),
                                st.started_at.elapsed().as_secs(),
                                st.min_seconds,
                                st.status_label,
                            )
                        })
                    });

                    if let Some((pipe, cid, response, elapsed, min_secs, status_lbl)) = payload {
                        if elapsed < min_secs {
                            let rem = min_secs - elapsed;
                            set_window_text(
                                status_lbl,
                                &format!("Please wait {rem} more second(s) before submitting."),
                            );
                            return 0;
                        }

                        match call_pipe(
                            &pipe,
                            Request::VerifyChallenge {
                                challenge_id: cid,
                                response,
                            },
                        ) {
                            Ok(Response::TokenIssued(issued)) => {
                                CHALLENGE_STATE.with(|cell| {
                                    if let Some(st) = cell.borrow_mut().as_mut() {
                                        st.token = Some(issued.token);
                                        st.done = true;
                                    }
                                });
                                KillTimer(hwnd, TIMER_ID);
                                DestroyWindow(hwnd);
                            }
                            Ok(Response::Error { code, message }) => {
                                if message.starts_with("please wait ") {
                                    set_window_text(status_lbl, &message);
                                } else {
                                    show_msg(
                                        "Challenge Failed",
                                        &format!("[{code}] {message}"),
                                        MB_OK | MB_ICONWARNING,
                                    );
                                    CHALLENGE_STATE.with(|cell| {
                                        if let Some(st) = cell.borrow_mut().as_mut() {
                                            st.done = true;
                                        }
                                    });
                                    KillTimer(hwnd, TIMER_ID);
                                    DestroyWindow(hwnd);
                                }
                            }
                            Ok(other) => {
                                show_msg(
                                    "Challenge Error",
                                    &format!("Unexpected response: {other:?}"),
                                    MB_OK | MB_ICONERROR,
                                );
                                CHALLENGE_STATE.with(|cell| {
                                    if let Some(st) = cell.borrow_mut().as_mut() {
                                        st.done = true;
                                    }
                                });
                                KillTimer(hwnd, TIMER_ID);
                                DestroyWindow(hwnd);
                            }
                            Err(err) => {
                                show_msg("IPC Error", &err, MB_OK | MB_ICONERROR);
                                CHALLENGE_STATE.with(|cell| {
                                    if let Some(st) = cell.borrow_mut().as_mut() {
                                        st.done = true;
                                    }
                                });
                                KillTimer(hwnd, TIMER_ID);
                                DestroyWindow(hwnd);
                            }
                        }
                    }
                    return 0;
                }
                if id == ID_CANCEL {
                    CHALLENGE_STATE.with(|cell| {
                        if let Some(st) = cell.borrow_mut().as_mut() {
                            st.done = true;
                        }
                    });
                    KillTimer(hwnd, TIMER_ID);
                    DestroyWindow(hwnd);
                    return 0;
                }
            }
            WM_CLOSE => {
                CHALLENGE_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.done = true;
                    }
                });
                KillTimer(hwnd, TIMER_ID);
                DestroyWindow(hwnd);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn run_challenge_dialog(pipe: &str, action: ProtectedAction) -> Option<String> {
        let prompt: ChallengePrompt = match call_pipe(pipe, Request::RequestChallenge { action }) {
            Ok(Response::ChallengeIssued(p)) => p,
            Ok(Response::Error { code, message }) => {
                show_msg("Challenge Error", &format!("[{code}] {message}"), MB_OK | MB_ICONERROR);
                return None;
            }
            Ok(other) => {
                show_msg("Challenge Error", &format!("Unexpected response: {other:?}"), MB_OK | MB_ICONERROR);
                return None;
            }
            Err(err) => {
                show_msg("IPC Error", &err, MB_OK | MB_ICONERROR);
                return None;
            }
        };

        let cls = ensure_class_registered("DesktopGuardianChallengeDlg", challenge_dialog_proc);
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
        let font = create_ui_font();
        let (w, h) = (580, 380);
        let (x, y) = center_pos(w, h);

        let title_text = if prompt.title.is_empty() {
            "Desktop Guardian — Challenge".to_string()
        } else {
            format!("Desktop Guardian — {}", prompt.title)
        };
        let title_w = to_wide(&title_text);
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                cls.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
                x,
                y,
                w,
                h,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            show_msg(
                "UI Error",
                &format!("Failed to create challenge dialog (error {}).", unsafe { GetLastError() }),
                MB_OK | MB_ICONERROR,
            );
            return None;
        }

        apply_window_icon(hwnd);

        let static_cls = to_wide("STATIC");
        let edit_cls = to_wide("EDIT");
        let btn_cls = to_wide("BUTTON");

        // Static non-selectable label prevents highlighting/copying the prompt.
        let prompt_display = format!(
            "{}\r\n\r\n(Copy, paste, cut, context menu, and drag-and-drop are disabled.)",
            prompt.prompt.replace('\n', "\r\n")
        );
        let prompt_w = to_wide(&prompt_display);
        let prompt_lbl = unsafe {
            CreateWindowExW(
                0,
                static_cls.as_ptr(),
                prompt_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | SS_LEFT | SS_NOPREFIX,
                16,
                14,
                w - 48,
                104,
                hwnd,
                0 as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(prompt_lbl, font);

        let timer_w = to_wide(&format_timer_text(0, prompt.min_seconds));
        let timer_lbl = unsafe {
            CreateWindowExW(
                0,
                static_cls.as_ptr(),
                timer_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | SS_LEFT | SS_NOPREFIX,
                16,
                122,
                w - 48,
                22,
                hwnd,
                ID_TIMER_LABEL as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(timer_lbl, font);

        let edit = unsafe {
            CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE as u32) | (ES_AUTOVSCROLL as u32),
                16,
                148,
                w - 48,
                110,
                hwnd,
                ID_EDIT as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(edit, font);

        unsafe {
            DragAcceptFiles(edit, 0);
            SetWindowSubclass(edit, Some(anti_paste_subclass), 1, 0);
        }

        let status_lbl = unsafe {
            CreateWindowExW(
                0,
                static_cls.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | SS_LEFT | SS_NOPREFIX,
                16,
                264,
                w - 48,
                22,
                hwnd,
                ID_STATUS_LABEL as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(status_lbl, font);

        let submit_w = to_wide("Submit");
        let submit_btn = unsafe {
            CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                submit_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                w - 220,
                296,
                100,
                32,
                hwnd,
                ID_OK as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(submit_btn, font);
        if prompt.min_seconds > 0 {
            unsafe {
                EnableWindow(submit_btn, 0);
            }
        }

        let cancel_w = to_wide("Cancel");
        let cancel_btn = unsafe {
            CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                cancel_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                w - 110,
                296,
                78,
                32,
                hwnd,
                ID_CANCEL as _,
                hinst,
                ptr::null(),
            )
        };
        set_control_font(cancel_btn, font);

        CHALLENGE_STATE.with(|cell| {
            *cell.borrow_mut() = Some(ChallengeDialogState {
                done: false,
                token: None,
                pipe: pipe.to_string(),
                challenge_id: prompt.challenge_id,
                min_seconds: prompt.min_seconds,
                started_at: Instant::now(),
                edit,
                timer_label: timer_lbl,
                submit_btn,
                status_label: status_lbl,
            });
        });

        unsafe {
            SetTimer(hwnd, TIMER_ID, 250, None);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(edit);
        }

        run_modal_loop(|| {
            CHALLENGE_STATE.with(|cell| cell.borrow().as_ref().map_or(true, |s| s.done))
        });

        unsafe {
            DeleteObject(font as _);
        }

        CHALLENGE_STATE.with(|cell| cell.borrow_mut().take().and_then(|s| s.token))
    }

    // -------------------------------------------------------------------------
    // Menu actions
    // -------------------------------------------------------------------------

    fn fetch_status(pipe: &str) -> Result<ServiceStatus, String> {
        match call_pipe(pipe, Request::Status)? {
            Response::Status(st) => Ok(st),
            Response::Error { code, message } => Err(format!("[{code}] {message}")),
            other => Err(format!("Unexpected response: {other:?}")),
        }
    }

    fn action_status(pipe: &str) {
        match fetch_status(pipe) {
            Ok(st) => {
                let state_str = if st.paused {
                    format!(
                        "PAUSED until {} (unix epoch)",
                        st.paused_until.unwrap_or_default()
                    )
                } else {
                    "ACTIVE".to_string()
                };
                let steam = if st.steam_running {
                    format!("Running (pids: {:?})", st.steam_pids)
                } else {
                    "Not running".to_string()
                };
                let body = format!(
                    "State: {}\nMode: {} (dry_run={})\nBlocked domains: {}\nHMAC valid: {}\nHosts target: {}\nHosts status: {}\nDoH status: {}\nSteam watcher: {}",
                    state_str,
                    st.mode,
                    st.dry_run,
                    st.blocked_count,
                    st.config_hmac_valid,
                    st.hosts_target,
                    st.hosts_status,
                    st.doh_status,
                    steam
                );
                show_msg("Desktop Guardian — Status", &body, MB_OK | MB_ICONINFORMATION);
            }
            Err(err) => show_msg("Desktop Guardian — Error", &err, MB_OK | MB_ICONERROR),
        }
    }

    fn action_add_domain(pipe: &str) {
        let existing = fetch_status(pipe)
            .map(|st| st.blocked_domains)
            .unwrap_or_default();

        let Some(raw) = show_multiline_input_dialog(
            "Add Domain(s) — Desktop Guardian",
            "Enter one or more domains to block immediately (comma- or newline-separated).\nNo challenge required. Wildcards (e.g., *.example.com) are rejected.",
            "Add Domain(s)",
        ) else {
            return;
        };

        let (to_add, already, invalid) = classify_domain_entries(&raw, &existing);
        if to_add.is_empty() && already.is_empty() && invalid.is_empty() {
            return;
        }

        let mut added = Vec::new();
        let mut errors = Vec::new();
        let mut total_blocked = existing.len();

        for domain in to_add {
            match call_pipe(pipe, Request::AddDomain { domain: domain.clone() }) {
                Ok(Response::DomainAdded { domain: d, total_blocked: total }) => {
                    added.push(d);
                    total_blocked = total;
                }
                Ok(Response::Error { code, message }) => {
                    errors.push(format!("{domain}: [{code}] {message}"));
                }
                Ok(other) => errors.push(format!("{domain}: unexpected response {other:?}")),
                Err(err) => {
                    errors.push(err);
                    break;
                }
            }
        }

        let mut lines = Vec::new();
        if !added.is_empty() {
            lines.push(format!("Added ({}): {}", added.len(), added.join(", ")));
        }
        if !already.is_empty() {
            lines.push(format!("Already blocked ({}): {}", already.len(), already.join(", ")));
        }
        for (item, reason) in invalid {
            lines.push(format!("Rejected '{item}': {reason}"));
        }
        for err in errors {
            lines.push(format!("Error: {err}"));
        }
        lines.push(format!("\nTotal blocked domains: {total_blocked}"));

        let flags = if lines.iter().any(|l| l.starts_with("Rejected") || l.starts_with("Error")) {
            MB_OK | MB_ICONWARNING
        } else {
            MB_OK | MB_ICONINFORMATION
        };
        show_msg("Add Domain Result", &lines.join("\n"), flags);
    }

    fn action_pause(pipe: &str) {
        let Some(min_str) = show_single_line_dialog(
            "Pause Protection",
            "Enter pause duration in minutes (1–1440).\nA timed anti-copy-paste challenge will follow.",
            "15",
            true,
        ) else {
            return;
        };

        let minutes: u32 = match min_str.trim().parse() {
            Ok(m) if (1..=1440).contains(&m) => m,
            _ => {
                show_msg(
                    "Invalid Duration",
                    "Please enter a whole number of minutes between 1 and 1440.",
                    MB_OK | MB_ICONWARNING,
                );
                return;
            }
        };

        let Some(token) = run_challenge_dialog(pipe, ProtectedAction::Pause { minutes }) else {
            return;
        };

        match call_pipe(pipe, Request::Pause { minutes, token }) {
            Ok(Response::Paused { paused_until, .. }) => {
                show_msg(
                    "Protection Paused",
                    &format!("Desktop Guardian is paused for {minutes} minute(s) (until unix epoch {paused_until}).\nProtection will resume automatically when the timer expires."),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            Ok(Response::Error { code, message }) => {
                show_msg("Pause Failed", &format!("[{code}] {message}"), MB_OK | MB_ICONERROR);
            }
            Ok(other) => show_msg("Pause Failed", &format!("Unexpected response: {other:?}"), MB_OK | MB_ICONERROR),
            Err(err) => show_msg("IPC Error", &err, MB_OK | MB_ICONERROR),
        }
    }

    fn action_remove_domain(pipe: &str) {
        let domains = match fetch_status(pipe) {
            Ok(st) => st.blocked_domains,
            Err(err) => {
                show_msg("Desktop Guardian — Error", &err, MB_OK | MB_ICONERROR);
                return;
            }
        };

        let Some(domain) = show_domain_picker_dialog(&domains) else {
            return;
        };
        let domain = domain.trim().to_string();
        if domain.is_empty() {
            return;
        }

        let Some(token) = run_challenge_dialog(
            pipe,
            ProtectedAction::RemoveDomain {
                domain: domain.clone(),
            },
        ) else {
            return;
        };

        match call_pipe(pipe, Request::RemoveDomain { domain, token }) {
            Ok(Response::DomainRemoved { domain: d, total_blocked }) => {
                show_msg(
                    "Domain Removed",
                    &format!("Removed '{d}'.\nTotal blocked domains: {total_blocked}"),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            Ok(Response::Error { code, message }) => {
                show_msg("Remove Failed", &format!("[{code}] {message}"), MB_OK | MB_ICONERROR);
            }
            Ok(other) => show_msg("Remove Failed", &format!("Unexpected response: {other:?}"), MB_OK | MB_ICONERROR),
            Err(err) => show_msg("IPC Error", &err, MB_OK | MB_ICONERROR),
        }
    }

    fn find_uninstall_script() -> Option<PathBuf> {
        let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
        let candidates = [
            exe_dir.join("scripts").join("uninstall.ps1"),
            exe_dir.join("uninstall.ps1"),
        ];
        candidates.into_iter().find(|p| p.exists())
    }

    fn action_uninstall(pipe: &str) {
        let Some(token) = run_challenge_dialog(pipe, ProtectedAction::Uninstall) else {
            return;
        };

        match call_pipe(pipe, Request::UninstallToken { token }) {
            Ok(Response::UninstallAuthorized {
                stand_down_file,
                expires_at,
                ..
            }) => {
                let Some(script) = find_uninstall_script() else {
                    show_msg(
                        "Uninstall Authorized",
                        &format!(
                            "Uninstall stand-down written to:\n{stand_down_file}\nExpires at: {expires_at}\n\nCould not locate uninstall.ps1 next to guard-tray.exe. Run scripts\\uninstall.ps1 as Administrator."
                        ),
                        MB_OK | MB_ICONWARNING,
                    );
                    return;
                };

                let ps_args = format!(
                    "-NoProfile -ExecutionPolicy Bypass -File \"{}\" -RemoveManagedHosts -RemoveDoHPolicies -RemoveData",
                    script.display()
                );
                let verb = to_wide("runas");
                let file = to_wide("powershell.exe");
                let params = to_wide(&ps_args);
                let rc = unsafe {
                    ShellExecuteW(
                        ptr::null_mut(),
                        verb.as_ptr(),
                        file.as_ptr(),
                        params.as_ptr(),
                        ptr::null(),
                        SW_SHOW,
                    )
                };
                if (rc as isize) <= 32 {
                    show_msg(
                        "Elevation Cancelled",
                        &format!(
                            "Stand-down state was written to:\n{stand_down_file}\n\nRun manually as Administrator:\npowershell.exe {ps_args}"
                        ),
                        MB_OK | MB_ICONWARNING,
                    );
                }
            }
            Ok(Response::Error { code, message }) => {
                show_msg("Uninstall Error", &format!("[{code}] {message}"), MB_OK | MB_ICONERROR);
            }
            Ok(other) => show_msg("Uninstall Error", &format!("Unexpected response: {other:?}"), MB_OK | MB_ICONERROR),
            Err(err) => show_msg("IPC Error", &err, MB_OK | MB_ICONERROR),
        }
    }

    // -------------------------------------------------------------------------
    // Hidden message-only window + main event loop
    // -------------------------------------------------------------------------

    struct MenuIds {
        status: MenuId,
        add: MenuId,
        pause: MenuId,
        remove: MenuId,
        uninstall: MenuId,
        quit: MenuId,
    }

    struct AppContext {
        pipe: String,
        ids: MenuIds,
        _tray: TrayIcon,
    }

    thread_local! {
        static APP_CTX: RefCell<Option<AppContext>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn message_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_DG_TRAY_EVENT => {
                let events: Vec<TrayIconEvent> = TRAY_QUEUE
                    .get()
                    .and_then(|q| q.lock().ok())
                    .map(|mut q| q.drain(..).collect())
                    .unwrap_or_default();
                for ev in events {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: tray_icon::MouseButtonState::Up,
                        ..
                    } = ev
                    {
                        let pipe =
                            APP_CTX.with(|cell| cell.borrow().as_ref().map(|ctx| ctx.pipe.clone()));
                        if let Some(p) = pipe {
                            action_status(&p);
                        }
                    }
                }
                return 0;
            }
            WM_DG_MENU_EVENT => {
                let events: Vec<MenuEvent> = MENU_QUEUE
                    .get()
                    .and_then(|q| q.lock().ok())
                    .map(|mut q| q.drain(..).collect())
                    .unwrap_or_default();
                for ev in events {
                    let action_info = APP_CTX.with(|cell| {
                        cell.borrow().as_ref().map(|ctx| {
                            let p = ctx.pipe.clone();
                            let kind = if ev.id == ctx.ids.status {
                                "status"
                            } else if ev.id == ctx.ids.add {
                                "add"
                            } else if ev.id == ctx.ids.pause {
                                "pause"
                            } else if ev.id == ctx.ids.remove {
                                "remove"
                            } else if ev.id == ctx.ids.uninstall {
                                "uninstall"
                            } else if ev.id == ctx.ids.quit {
                                "quit"
                            } else {
                                ""
                            };
                            (p, kind)
                        })
                    });

                    if let Some((pipe, kind)) = action_info {
                        match kind {
                            "status" => action_status(&pipe),
                            "add" => action_add_domain(&pipe),
                            "pause" => action_pause(&pipe),
                            "remove" => action_remove_domain(&pipe),
                            "uninstall" => action_uninstall(&pipe),
                            "quit" => {
                                APP_CTX.with(|cell| {
                                    *cell.borrow_mut() = None;
                                });
                                PostQuitMessage(0);
                            }
                            _ => {}
                        }
                    }
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub fn run() {
        let pipe = pipe_name();
        let _ = TRAY_QUEUE.set(Mutex::new(VecDeque::new()));
        let _ = MENU_QUEUE.set(Mutex::new(VecDeque::new()));

        let cls = ensure_class_registered("DesktopGuardianTrayMsgWnd", message_wnd_proc);
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
        let msg_hwnd = unsafe {
            CreateWindowExW(
                0,
                cls.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                hinst,
                ptr::null(),
            )
        };
        if msg_hwnd.is_null() {
            show_msg(
                "Desktop Guardian Tray",
                "Failed to initialize hidden tray message window.",
                MB_OK | MB_ICONERROR,
            );
            return;
        }

        let hwnd_val = msg_hwnd as usize;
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

        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            if let Some(q) = MENU_QUEUE.get() {
                if let Ok(mut guard) = q.lock() {
                    guard.push_back(event);
                }
            }
            unsafe {
                PostMessageW(hwnd_val as HWND, WM_DG_MENU_EVENT, 0, 0);
            }
        })));

        let menu = Menu::new();
        let item_status = MenuItem::new("Status", true, None);
        let item_add = MenuItem::new("Add Domain...", true, None);
        let item_pause = MenuItem::new("Pause Protection...", true, None);
        let item_remove = MenuItem::new("Remove Domain...", true, None);
        let item_uninstall = MenuItem::new("Uninstall...", true, None);
        let item_quit = MenuItem::new("Quit Tray", true, None);

        let _ = menu.append(&item_status);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_add);
        let _ = menu.append(&item_pause);
        let _ = menu.append(&item_remove);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_uninstall);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let ids = MenuIds {
            status: item_status.id().clone(),
            add: item_add.id().clone(),
            pause: item_pause.id().clone(),
            remove: item_remove.id().clone(),
            uninstall: item_uninstall.id().clone(),
            quit: item_quit.id().clone(),
        };

        let tray = match TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Desktop Guardian")
            .with_icon(build_app_icon())
            .build()
        {
            Ok(t) => t,
            Err(e) => {
                show_msg(
                    "Desktop Guardian Tray",
                    &format!("Failed to create tray icon: {e}"),
                    MB_OK | MB_ICONERROR,
                );
                return;
            }
        };

        APP_CTX.with(|cell| {
            *cell.borrow_mut() = Some(AppContext {
                pipe,
                ids,
                _tray: tray,
            });
        });

        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            let ret = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
            if ret <= 0 {
                break;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

fn main() {
    #[cfg(windows)]
    win_app::run();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comma_and_newline_separated_domains() {
        let parsed = parse_domain_entries("example.com, foo.org\r\nbar.net;  baz.io \n\n");
        assert_eq!(parsed, vec!["example.com", "foo.org", "bar.net", "baz.io"]);
    }

    #[test]
    fn classifies_valid_duplicate_and_wildcard_domains() {
        let existing = vec!["existing.com".to_string()];
        let (to_add, already, invalid) = classify_domain_entries(
            "HTTPS://www.NewSite.com/path, existing.com, newsite.com, *.bad.com",
            &existing,
        );
        assert_eq!(to_add, vec!["newsite.com"]);
        assert_eq!(already, vec!["existing.com", "newsite.com"]);
        assert_eq!(invalid.len(), 1);
        assert_eq!(invalid[0].0, "*.bad.com");
    }

    #[cfg(windows)]
    #[test]
    fn blocks_copy_paste_cut_shortcuts() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_A, VK_C, VK_INSERT, VK_V, VK_X};
        assert!(is_blocked_edit_shortcut(VK_V as u32, true, false));
        assert!(is_blocked_edit_shortcut(VK_C as u32, true, false));
        assert!(is_blocked_edit_shortcut(VK_X as u32, true, false));
        assert!(is_blocked_edit_shortcut(VK_INSERT as u32, false, true));
        assert!(is_blocked_edit_shortcut(VK_INSERT as u32, true, false));
        assert!(!is_blocked_edit_shortcut(VK_V as u32, false, false));
        assert!(!is_blocked_edit_shortcut(VK_A as u32, true, false));
    }
}
