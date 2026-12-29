use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::process_enforcer::ProcessEntry;

pub const TRAY_EXE_NAME: &str = "guard-tray.exe";
pub const MISSING_GRACE_SECS: u64 = 10;
pub const RELAUNCH_COOLDOWN_SECS: u64 = 30;
pub const AUTHORIZED_QUIT_TTL_SECS: u64 = 12 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraySentinelAction {
    None,
    Relaunch,
}

/// Pure sentinel state machine ensuring `guard-tray.exe` cannot simply be killed
/// via Task Manager to silence browser YouTube/keyword monitoring during live
/// Windows Service enforcement, while honoring authorized `QuitTray` unlocks.
pub struct TraySentinel {
    enabled: bool,
    tray_exe: PathBuf,
    missing_since: Option<Instant>,
    last_relaunch_attempt: Option<Instant>,
    quit_authorized_until: Option<u64>,
    relaunches: u64,
    last_status: String,
}

impl TraySentinel {
    pub fn new(enabled: bool, tray_exe: PathBuf) -> Self {
        let last_status = if enabled {
            "active (monitoring guard-tray.exe)".to_string()
        } else {
            "disabled (console or dry-run)".to_string()
        };
        Self {
            enabled,
            tray_exe,
            missing_since: None,
            last_relaunch_attempt: None,
            quit_authorized_until: None,
            relaunches: 0,
            last_status,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn tray_exe(&self) -> &Path {
        &self.tray_exe
    }

    pub fn status(&self) -> &str {
        &self.last_status
    }

    /// Marks an authorized tray shutdown (completed `QuitTray` challenge).
    /// Cleared automatically if the user later launches `guard-tray.exe` again.
    pub fn authorize_quit(&mut self, now_unix: u64) {
        self.quit_authorized_until = Some(now_unix.saturating_add(AUTHORIZED_QUIT_TTL_SECS));
        self.missing_since = None;
        if self.enabled {
            self.last_status = "stand-down (authorized tray quit)".to_string();
        }
    }

    pub fn record_relaunch_result(&mut self, result: io::Result<u32>) {
        match result {
            Ok(0) => {
                self.last_status = "idle (no active desktop user session)".to_string();
            }
            Ok(pid) => {
                self.relaunches += 1;
                self.last_status = format!(
                    "relaunched guard-tray.exe (pid={pid}, total={})",
                    self.relaunches
                );
            }
            Err(e) => {
                self.last_status = format!("relaunch error: {e}");
            }
        }
    }

    pub fn evaluate_tick(
        &mut self,
        tray_running: bool,
        paused: bool,
        now_inst: Instant,
        now_unix: u64,
    ) -> TraySentinelAction {
        if !self.enabled {
            self.last_status = "disabled (console or dry-run)".to_string();
            return TraySentinelAction::None;
        }
        if paused {
            self.missing_since = None;
            self.last_status = "paused (sentinel suspended)".to_string();
            return TraySentinelAction::None;
        }
        if tray_running {
            self.missing_since = None;
            self.quit_authorized_until = None;
            self.last_status = if self.relaunches > 0 {
                format!("running ({} auto-relaunch(es))", self.relaunches)
            } else {
                "running".to_string()
            };
            return TraySentinelAction::None;
        }
        if let Some(until) = self.quit_authorized_until {
            if now_unix < until {
                self.missing_since = None;
                self.last_status = "stand-down (authorized quit)".to_string();
                return TraySentinelAction::None;
            }
            self.quit_authorized_until = None;
        }

        let since = *self.missing_since.get_or_insert(now_inst);
        if now_inst.duration_since(since) < Duration::from_secs(MISSING_GRACE_SECS) {
            self.last_status = "missing (grace period)".to_string();
            return TraySentinelAction::None;
        }

        if let Some(prev) = self.last_relaunch_attempt {
            if now_inst.duration_since(prev) < Duration::from_secs(RELAUNCH_COOLDOWN_SECS) {
                return TraySentinelAction::None;
            }
        }

        self.last_relaunch_attempt = Some(now_inst);
        TraySentinelAction::Relaunch
    }
}

pub fn is_tray_process_running(procs: &[ProcessEntry]) -> bool {
    procs
        .iter()
        .any(|p| p.exe_name.trim().eq_ignore_ascii_case(TRAY_EXE_NAME))
}

/// Resolves the sibling `guard-tray.exe` next to `guard-service.exe`.
pub fn resolve_tray_exe_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let cand = dir.join(TRAY_EXE_NAME);
    cand.is_file().then_some(cand)
}

#[cfg(windows)]
pub fn launch_tray_in_active_session(tray_exe: &Path) -> io::Result<u32> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        DuplicateTokenEx, SecurityIdentification, TokenPrimary, TOKEN_ALL_ACCESS,
    };
    use windows_sys::Win32::System::Environment::{
        CreateEnvironmentBlock, DestroyEnvironmentBlock,
    };
    use windows_sys::Win32::System::RemoteDesktop::{
        WTSGetActiveConsoleSessionId, WTSQueryUserToken,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION,
        STARTUPINFOW,
    };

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

    struct EnvBlockGuard(*mut core::ffi::c_void);
    impl Drop for EnvBlockGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    DestroyEnvironmentBlock(self.0);
                }
            }
        }
    }

    if !tray_exe.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("tray executable not found at '{}'", tray_exe.display()),
        ));
    }

    let session_id = unsafe { WTSGetActiveConsoleSessionId() };
    if session_id == 0xFFFF_FFFF {
        return Ok(0);
    }

    let mut user_token: HANDLE = ptr::null_mut();
    if unsafe { WTSQueryUserToken(session_id, &mut user_token) } == 0 {
        // No user logged onto the active console session (e.g., lock/login screen).
        return Ok(0);
    }
    let _user_token_guard = HandleGuard(user_token);

    let mut primary_token: HANDLE = ptr::null_mut();
    if unsafe {
        DuplicateTokenEx(
            user_token,
            TOKEN_ALL_ACCESS,
            ptr::null(),
            SecurityIdentification,
            TokenPrimary,
            &mut primary_token,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let _primary_token_guard = HandleGuard(primary_token);

    let mut env_block: *mut core::ffi::c_void = ptr::null_mut();
    if unsafe { CreateEnvironmentBlock(&mut env_block, primary_token, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _env_guard = EnvBlockGuard(env_block);

    let app_w: Vec<u16> = tray_exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut cmd_w: Vec<u16> = OsStr::new(&format!("\"{}\"", tray_exe.display()))
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut desktop_w: Vec<u16> = OsStr::new(r"winsta0\default")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.lpDesktop = desktop_w.as_mut_ptr();

    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        CreateProcessAsUserW(
            primary_token,
            app_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            env_block,
            ptr::null(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }

    let pid = pi.dwProcessId;
    unsafe {
        if !pi.hThread.is_null() {
            CloseHandle(pi.hThread);
        }
        if !pi.hProcess.is_null() {
            CloseHandle(pi.hProcess);
        }
    }
    Ok(pid)
}

#[cfg(not(windows))]
pub fn launch_tray_in_active_session(_tray_exe: &Path) -> io::Result<u32> {
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_sentinel_grace_cooldown_pause_and_authorized_quit() {
        let path = PathBuf::from(r"C:\Program Files\Desktop Guardian\guard-tray.exe");

        // Disabled -> always None
        let mut disabled = TraySentinel::new(false, path.clone());
        let t0 = Instant::now();
        assert_eq!(
            disabled.evaluate_tick(false, false, t0 + Duration::from_secs(60), 1_000),
            TraySentinelAction::None
        );

        let mut sent = TraySentinel::new(true, path);
        // Running -> resets grace
        assert_eq!(
            sent.evaluate_tick(true, false, t0, 1_000),
            TraySentinelAction::None
        );
        // Missing inside 10s grace -> None
        assert_eq!(
            sent.evaluate_tick(false, false, t0 + Duration::from_secs(1), 1_001),
            TraySentinelAction::None
        );
        assert_eq!(
            sent.evaluate_tick(false, false, t0 + Duration::from_secs(9), 1_009),
            TraySentinelAction::None
        );
        // Missing >= 10s -> Relaunch
        assert_eq!(
            sent.evaluate_tick(false, false, t0 + Duration::from_secs(12), 1_012),
            TraySentinelAction::Relaunch
        );
        // Within 30s cooldown -> None
        assert_eq!(
            sent.evaluate_tick(false, false, t0 + Duration::from_secs(30), 1_030),
            TraySentinelAction::None
        );
        // Past 30s cooldown -> Relaunch again
        assert_eq!(
            sent.evaluate_tick(false, false, t0 + Duration::from_secs(45), 1_045),
            TraySentinelAction::Relaunch
        );

        // Authorized quit suppresses relaunch until TTL expires or tray runs again
        sent.authorize_quit(2_000);
        assert_eq!(
            sent.evaluate_tick(false, false, t0 + Duration::from_secs(100), 2_100),
            TraySentinelAction::None
        );
        // When tray comes back, quit authorization clears
        assert_eq!(
            sent.evaluate_tick(true, false, t0 + Duration::from_secs(105), 2_105),
            TraySentinelAction::None
        );
        // Killed again -> starts new 10s grace and relaunches
        assert_eq!(
            sent.evaluate_tick(false, false, t0 + Duration::from_secs(106), 2_106),
            TraySentinelAction::None
        );
        assert_eq!(
            sent.evaluate_tick(false, false, t0 + Duration::from_secs(117), 2_117),
            TraySentinelAction::Relaunch
        );

        // Paused -> never relaunches
        assert_eq!(
            sent.evaluate_tick(false, true, t0 + Duration::from_secs(200), 2_200),
            TraySentinelAction::None
        );
    }
}
