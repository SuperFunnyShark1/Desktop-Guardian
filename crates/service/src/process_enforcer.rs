use std::io;
use std::path::Path;

/// Built-in Tor runtime executables terminated unconditionally when protection
/// is active (case-insensitive basename match).
pub const BUILTIN_TOR_EXES: &[&str] = &["tor.exe", "lyrebird.exe"];

/// Critical Windows, browser, and Desktop Guardian executables that can never
/// be added to `--test-block-process` or custom exact-match rules.
pub const CRITICAL_PROCESS_DENYLIST: &[&str] = &[
    "system",
    "idle",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "svchost.exe",
    "dwm.exe",
    "conhost.exe",
    "explorer.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "firefox.exe",
    "chrome.exe",
    "msedge.exe",
    "brave.exe",
    "vivaldi.exe",
    "opera.exe",
    "guard-service.exe",
    "guard-watchdog.exe",
    "guard-client.exe",
    "guard-tray.exe",
    "guard-gui.exe",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub exe_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminatedProcessEvent {
    pub pid: u32,
    pub exe_name: String,
    pub reason: String,
    pub image_path: Option<String>,
    pub dry_run: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessEnforcerSnapshot {
    pub status: String,
    pub terminations: u64,
    pub last_terminated: Option<String>,
}

/// Validates a custom or `--test-block-process` executable basename.
pub fn validate_block_exe_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err("process name cannot be empty".to_string());
    }
    if trimmed.contains(['\\', '/', ':', '*', '?']) {
        return Err("provide an executable basename only (no path or wildcards)".to_string());
    }
    if !trimmed.ends_with(".exe") || trimmed.len() <= 4 {
        return Err("process name must end with '.exe'".to_string());
    }
    if CRITICAL_PROCESS_DENYLIST.contains(&trimmed.as_str()) {
        return Err(format!(
            "refusing to block critical or protected executable '{trimmed}'"
        ));
    }
    Ok(trimmed)
}

/// Returns `true` when `full_path` clearly belongs to Tor Browser's bundled
/// `firefox.exe` (NEVER matches regular Mozilla Firefox).
///
/// Fails safe (`false`) when `full_path` is empty or cannot be queried.
pub fn is_tor_browser_firefox_path<F>(full_path: &str, sibling_tor_exists: F) -> bool
where
    F: Fn(&Path) -> bool,
{
    let trimmed = full_path.trim();
    if trimmed.is_empty() {
        return false;
    }

    let normalized = trimmed.replace('/', "\\").to_ascii_lowercase();
    if normalized.contains("\\tor browser\\") || normalized.contains("\\torbrowser\\") {
        return true;
    }

    if let Some(parent) = Path::new(trimmed).parent() {
        let same_dir_tor = parent.join("tor.exe");
        let nested_tor = parent.join("TorBrowser").join("Tor").join("tor.exe");
        if sibling_tor_exists(&same_dir_tor) || sibling_tor_exists(&nested_tor) {
            return true;
        }
    }

    false
}

/// Returns `true` for standard Tor Browser Windows installer filenames.
pub fn is_tor_installer_exe(exe_name: &str) -> bool {
    let lower = exe_name.trim().to_ascii_lowercase();
    lower.ends_with(".exe")
        && (lower.starts_with("torbrowser-install") || lower.starts_with("tor-browser-"))
}

/// Determines whether a process should be terminated under the active rules.
/// Returns `Some((reason, optional_image_path))` when matched.
pub fn classify_blocked_process<Q, E>(
    pid: u32,
    exe_name: &str,
    self_pid: u32,
    block_tor_rules: bool,
    block_tor_installers: bool,
    extra_blocked: &[String],
    test_block_exe: Option<&str>,
    query_image_path: Q,
    file_exists: E,
) -> Option<(String, Option<String>)>
where
    Q: FnOnce(u32) -> Option<String>,
    E: Fn(&Path) -> bool,
{
    if pid == 0 || pid == self_pid {
        return None;
    }

    let lower = exe_name.trim().to_ascii_lowercase();

    // Console-only decoy test executable
    if let Some(test_exe) = test_block_exe {
        if lower == test_exe {
            let path = query_image_path(pid);
            return Some(("test-decoy-process".to_string(), path));
        }
    }

    // Built-in Tor runtime processes
    if block_tor_rules && BUILTIN_TOR_EXES.iter().any(|&b| lower == b) {
        let path = query_image_path(pid);
        return Some(("tor-runtime".to_string(), path));
    }

    // Path-qualified Tor Browser firefox.exe (never kill regular Mozilla Firefox)
    if block_tor_rules && lower == "firefox.exe" {
        let path = query_image_path(pid)?;
        if is_tor_browser_firefox_path(&path, file_exists) {
            return Some(("tor-browser-firefox".to_string(), Some(path)));
        }
        return None;
    }

    // Optional Tor Browser installer executables
    if block_tor_installers && is_tor_installer_exe(&lower) {
        let path = query_image_path(pid);
        return Some(("tor-installer".to_string(), path));
    }

    // Custom exact-match executables from HMAC-signed config (denylist checked)
    if extra_blocked.iter().any(|e| {
        let el = e.trim().to_ascii_lowercase();
        el == lower && !CRITICAL_PROCESS_DENYLIST.contains(&el.as_str())
    }) {
        let path = query_image_path(pid);
        return Some(("custom-blocked-process".to_string(), path));
    }

    None
}

pub trait ProcessBackend: Send + Sync {
    fn enumerate(&self) -> io::Result<Vec<ProcessEntry>>;
    fn query_image_path(&self, pid: u32) -> Option<String>;
    fn file_exists(&self, path: &Path) -> bool;
    fn terminate(&self, pid: u32) -> io::Result<()>;
}

pub struct WinProcessBackend;

impl ProcessBackend for WinProcessBackend {
    fn enumerate(&self) -> io::Result<Vec<ProcessEntry>> {
        enumerate_processes()
    }

    fn query_image_path(&self, pid: u32) -> Option<String> {
        query_process_image_path(pid)
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn terminate(&self, pid: u32) -> io::Result<()> {
        terminate_process_pid(pid)
    }
}

pub struct ProcessEnforcer {
    live_tor_rules: bool,
    block_tor_installers: bool,
    test_block_exe: Option<String>,
    self_pid: u32,
    terminations: u64,
    last_terminated: Option<String>,
    last_status: String,
}

impl ProcessEnforcer {
    pub fn new(
        live_tor_rules: bool,
        block_tor_installers: bool,
        test_block_exe: Option<String>,
    ) -> Self {
        let last_status = match (live_tor_rules, test_block_exe.as_deref()) {
            (true, _) => "active (tor.exe, lyrebird.exe, Tor Browser firefox.exe)".to_string(),
            (false, Some(decoy)) => format!("dry-run (live decoy test: {decoy})"),
            (false, None) => "dry-run (monitoring only, no terminations)".to_string(),
        };
        Self {
            live_tor_rules,
            block_tor_installers,
            test_block_exe,
            self_pid: std::process::id(),
            terminations: 0,
            last_terminated: None,
            last_status,
        }
    }

    pub fn snapshot(&self) -> ProcessEnforcerSnapshot {
        ProcessEnforcerSnapshot {
            status: self.last_status.clone(),
            terminations: self.terminations,
            last_terminated: self.last_terminated.clone(),
        }
    }

    pub fn poll(
        &mut self,
        paused: bool,
        extra_blocked: &[String],
    ) -> io::Result<Vec<TerminatedProcessEvent>> {
        let backend = WinProcessBackend;
        self.poll_with(&backend, paused, extra_blocked)
    }

    pub fn poll_with(
        &mut self,
        backend: &dyn ProcessBackend,
        paused: bool,
        extra_blocked: &[String],
    ) -> io::Result<Vec<TerminatedProcessEvent>> {
        if paused {
            self.last_status = "paused (enforcement suspended)".to_string();
            return Ok(Vec::new());
        }

        let procs = backend.enumerate()?;
        let mut events = Vec::new();

        for proc_entry in procs {
            let Some((reason, image_path)) = classify_blocked_process(
                proc_entry.pid,
                &proc_entry.exe_name,
                self.self_pid,
                true,
                self.block_tor_installers,
                extra_blocked,
                self.test_block_exe.as_deref(),
                |pid| backend.query_image_path(pid),
                |p| backend.file_exists(p),
            ) else {
                continue;
            };

            let should_kill = self.live_tor_rules || reason == "test-decoy-process";
            if should_kill {
                match backend.terminate(proc_entry.pid) {
                    Ok(()) => {
                        self.terminations += 1;
                        let summary = format!(
                            "{} (pid={}, reason={reason})",
                            proc_entry.exe_name, proc_entry.pid
                        );
                        self.last_terminated = Some(summary);
                        events.push(TerminatedProcessEvent {
                            pid: proc_entry.pid,
                            exe_name: proc_entry.exe_name,
                            reason,
                            image_path,
                            dry_run: false,
                            error: None,
                        });
                    }
                    Err(e) => {
                        events.push(TerminatedProcessEvent {
                            pid: proc_entry.pid,
                            exe_name: proc_entry.exe_name,
                            reason,
                            image_path,
                            dry_run: false,
                            error: Some(e.to_string()),
                        });
                    }
                }
            } else {
                events.push(TerminatedProcessEvent {
                    pid: proc_entry.pid,
                    exe_name: proc_entry.exe_name,
                    reason,
                    image_path,
                    dry_run: true,
                    error: None,
                });
            }
        }

        self.last_status = match (self.live_tor_rules, self.test_block_exe.as_deref()) {
            (true, _) => {
                if self.terminations > 0 {
                    format!("active ({} terminated)", self.terminations)
                } else {
                    "active (watching Tor/bypass processes)".to_string()
                }
            }
            (false, Some(decoy)) => format!("dry-run (live decoy test: {decoy})"),
            (false, None) => "dry-run (monitoring only, no terminations)".to_string(),
        };

        Ok(events)
    }
}

/// Shared Windows ToolHelp snapshot enumerator (reused by `steam_watcher`).
#[cfg(windows)]
pub fn enumerate_processes() -> io::Result<Vec<ProcessEntry>> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }

    struct HandleGuard(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let _guard = HandleGuard(snapshot);

    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    let mut out = Vec::new();
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) };
    while ok != 0 {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
        out.push(ProcessEntry {
            pid: entry.th32ProcessID,
            exe_name,
        });
        ok = unsafe { Process32NextW(snapshot, &mut entry) };
    }

    Ok(out)
}

#[cfg(not(windows))]
pub fn enumerate_processes() -> io::Result<Vec<ProcessEntry>> {
    Ok(Vec::new())
}

#[cfg(windows)]
pub(crate) fn query_process_image_path(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let mut size = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size) };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 || size == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..size as usize]))
}

#[cfg(not(windows))]
pub(crate) fn query_process_image_path(_pid: u32) -> Option<String> {
    None
}

#[cfg(windows)]
pub(crate) fn terminate_process_pid(pid: u32) -> io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let ok = unsafe { TerminateProcess(handle, 1) };
    let err = if ok == 0 {
        Some(io::Error::last_os_error())
    } else {
        None
    };
    unsafe {
        CloseHandle(handle);
    }
    match err {
        None => Ok(()),
        Some(e) => Err(e),
    }
}

#[cfg(not(windows))]
pub(crate) fn terminate_process_pid(_pid: u32) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "TerminateProcess is only supported on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;

    struct MockBackend {
        procs: Vec<ProcessEntry>,
        paths: HashMap<u32, String>,
        existing_files: Vec<String>,
        killed: Mutex<Vec<u32>>,
    }

    impl ProcessBackend for MockBackend {
        fn enumerate(&self) -> io::Result<Vec<ProcessEntry>> {
            Ok(self.procs.clone())
        }

        fn query_image_path(&self, pid: u32) -> Option<String> {
            self.paths.get(&pid).cloned()
        }

        fn file_exists(&self, path: &Path) -> bool {
            let p = path.to_string_lossy().to_ascii_lowercase();
            self.existing_files
                .iter()
                .any(|f| f.to_ascii_lowercase() == p)
        }

        fn terminate(&self, pid: u32) -> io::Result<()> {
            self.killed.lock().unwrap().push(pid);
            Ok(())
        }
    }

    #[test]
    fn matches_tor_exes_case_insensitive() {
        assert_eq!(
            classify_blocked_process(101, "tor.exe", 1, true, false, &[], None, |_| None, |_| false)
                .map(|(r, _)| r),
            Some("tor-runtime".to_string())
        );
        assert_eq!(
            classify_blocked_process(102, "TOR.EXE", 1, true, false, &[], None, |_| None, |_| false)
                .map(|(r, _)| r),
            Some("tor-runtime".to_string())
        );
        assert_eq!(
            classify_blocked_process(103, "LyreBird.exe", 1, true, false, &[], None, |_| None, |_| false)
                .map(|(r, _)| r),
            Some("tor-runtime".to_string())
        );
        assert!(classify_blocked_process(
            104,
            "torbrowser-install-win64-14.0.exe",
            1,
            true,
            true,
            &[],
            None,
            |_| None,
            |_| false
        )
        .is_some());
        assert!(classify_blocked_process(
            105,
            "torbrowser-install-win64-14.0.exe",
            1,
            true,
            false,
            &[],
            None,
            |_| None,
            |_| false
        )
        .is_none());
    }

    #[test]
    fn path_qualifies_tor_browser_firefox_and_spares_regular_firefox() {
        // Regular Mozilla Firefox -> MUST NOT match
        assert!(!is_tor_browser_firefox_path(
            r"C:\Program Files\Mozilla Firefox\firefox.exe",
            |_| false
        ));
        assert!(!is_tor_browser_firefox_path(
            r"C:\Program Files (x86)\Mozilla Firefox\firefox.exe",
            |_| false
        ));
        // Empty path (failed query) -> fail safe, MUST NOT match
        assert!(!is_tor_browser_firefox_path("", |_| true));

        // Tor Browser layouts -> MUST match
        assert!(is_tor_browser_firefox_path(
            r"C:\Users\alice\Desktop\Tor Browser\Browser\firefox.exe",
            |_| false
        ));
        assert!(is_tor_browser_firefox_path(
            r"D:\PortableApps\TorBrowser\Browser\firefox.exe",
            |_| false
        ));
        // Renamed folder with sibling TorBrowser\Tor\tor.exe -> MUST match
        assert!(is_tor_browser_firefox_path(
            r"D:\misc\app\firefox.exe",
            |p| p.to_string_lossy().ends_with(r"TorBrowser\Tor\tor.exe")
        ));
    }

    #[test]
    fn decoy_denylist_blocks_critical_and_browser_exes() {
        assert!(validate_block_exe_name("firefox.exe").is_err());
        assert!(validate_block_exe_name("explorer.exe").is_err());
        assert!(validate_block_exe_name("guard-service.exe").is_err());
        assert!(validate_block_exe_name("C:\\temp\\decoy.exe").is_err());
        assert!(validate_block_exe_name("notexe.txt").is_err());
        assert_eq!(
            validate_block_exe_name("DG_Decoy_Test.exe"),
            Ok("dg_decoy_test.exe".to_string())
        );
    }

    #[test]
    fn mock_backend_terminates_when_active_skips_when_paused_and_dry_run() {
        let mut paths = HashMap::new();
        paths.insert(200, r"C:\Program Files\Mozilla Firefox\firefox.exe".to_string());
        paths.insert(201, r"C:\Users\max\Desktop\Tor Browser\Browser\firefox.exe".to_string());
        paths.insert(202, r"C:\Users\max\Desktop\Tor Browser\Browser\TorBrowser\Tor\tor.exe".to_string());

        let backend = MockBackend {
            procs: vec![
                ProcessEntry { pid: 200, exe_name: "firefox.exe".to_string() },
                ProcessEntry { pid: 201, exe_name: "firefox.exe".to_string() },
                ProcessEntry { pid: 202, exe_name: "tor.exe".to_string() },
            ],
            paths,
            existing_files: Vec::new(),
            killed: Mutex::new(Vec::new()),
        };

        // Paused -> nothing terminated
        let mut live = ProcessEnforcer::new(true, false, None);
        let ev_paused = live.poll_with(&backend, true, &[]).unwrap();
        assert!(ev_paused.is_empty());
        assert!(backend.killed.lock().unwrap().is_empty());

        // Dry-run -> reports matches without terminating
        let mut dry = ProcessEnforcer::new(false, false, None);
        let ev_dry = dry.poll_with(&backend, false, &[]).unwrap();
        assert_eq!(ev_dry.len(), 2);
        assert!(ev_dry.iter().all(|e| e.dry_run));
        assert!(backend.killed.lock().unwrap().is_empty());

        // Active live -> kills Tor Browser firefox (201) + tor.exe (202), spares regular firefox (200)
        let ev_live = live.poll_with(&backend, false, &[]).unwrap();
        assert_eq!(ev_live.len(), 2);
        assert_eq!(*backend.killed.lock().unwrap(), vec![201, 202]);
        assert_eq!(live.snapshot().terminations, 2);
    }
}
