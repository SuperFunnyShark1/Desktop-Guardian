use std::io;

use shared::schema::unix_now_secs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteamPolicyOutcome {
    /// Default hook result: logged detection without mutating any Steam files.
    Observed { message: String },
}

/// Pluggable policy check invoked when `steam.exe` is detected.
///
/// Explicit specification constraint: implementations must NOT invent or write
/// unverified/fake `localconfig.vdf` keys.
pub trait SteamPolicyCheck: Send + Sync {
    fn name(&self) -> &'static str;
    fn on_steam_detected(&mut self, pids: &[u32], paused: bool) -> SteamPolicyOutcome;
}

/// Default no-op/logging implementation of `SteamPolicyCheck`.
pub struct LoggingSteamPolicyCheck;

impl SteamPolicyCheck for LoggingSteamPolicyCheck {
    fn name(&self) -> &'static str {
        "logging-only"
    }

    fn on_steam_detected(&mut self, pids: &[u32], paused: bool) -> SteamPolicyOutcome {
        let mode = if paused { "paused" } else { "active" };
        SteamPolicyOutcome::Observed {
            message: format!(
                "steam.exe detected (pids={pids:?}, mode={mode}); logging-only hook invoked (localconfig.vdf untouched)"
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamSnapshot {
    pub running: bool,
    pub pids: Vec<u32>,
    pub last_check_at: Option<u64>,
    pub policy_name: &'static str,
    pub policy_status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteamPollEvent {
    Unchanged,
    Started {
        pids: Vec<u32>,
        outcome: SteamPolicyOutcome,
    },
    PidsChanged {
        pids: Vec<u32>,
        outcome: SteamPolicyOutcome,
    },
    Stopped,
}

pub struct SteamWatcher {
    policy: Box<dyn SteamPolicyCheck>,
    steam_running: bool,
    last_pids: Vec<u32>,
    last_check_at: Option<u64>,
    last_status: String,
}

impl SteamWatcher {
    pub fn new(policy: Box<dyn SteamPolicyCheck>) -> Self {
        let name = policy.name();
        Self {
            policy,
            steam_running: false,
            last_pids: Vec::new(),
            last_check_at: None,
            last_status: format!("{name}: idle (not yet polled)"),
        }
    }

    pub fn snapshot(&self) -> SteamSnapshot {
        SteamSnapshot {
            running: self.steam_running,
            pids: self.last_pids.clone(),
            last_check_at: self.last_check_at,
            policy_name: self.policy.name(),
            policy_status: self.last_status.clone(),
        }
    }

    /// Checks for running `steam.exe` processes using the live OS enumerator.
    pub fn poll(&mut self, paused: bool) -> io::Result<SteamPollEvent> {
        self.poll_with(paused, find_steam_pids)
    }

    /// Checks for running `steam.exe` processes using a supplied scanner
    /// function (enables deterministic unit testing).
    pub fn poll_with<F>(&mut self, paused: bool, scanner: F) -> io::Result<SteamPollEvent>
    where
        F: FnOnce() -> io::Result<Vec<u32>>,
    {
        let mut pids = scanner()?;
        pids.sort_unstable();
        pids.dedup();
        self.last_check_at = Some(unix_now_secs());

        let was_running = self.steam_running;
        let is_running = !pids.is_empty();

        let event = match (was_running, is_running) {
            (false, false) => {
                if self.last_status.ends_with("(not yet polled)") {
                    self.last_status = format!("{}: monitoring (steam.exe not running)", self.policy.name());
                }
                SteamPollEvent::Unchanged
            }
            (false, true) => {
                let outcome = self.policy.on_steam_detected(&pids, paused);
                let SteamPolicyOutcome::Observed { ref message } = outcome;
                self.last_status = message.clone();
                SteamPollEvent::Started { pids: pids.clone(), outcome }
            }
            (true, true) if pids != self.last_pids => {
                let outcome = self.policy.on_steam_detected(&pids, paused);
                let SteamPolicyOutcome::Observed { ref message } = outcome;
                self.last_status = message.clone();
                SteamPollEvent::PidsChanged { pids: pids.clone(), outcome }
            }
            (true, true) => SteamPollEvent::Unchanged,
            (true, false) => {
                self.last_status = format!("{}: steam.exe exited", self.policy.name());
                SteamPollEvent::Stopped
            }
        };

        self.steam_running = is_running;
        self.last_pids = pids;
        Ok(event)
    }
}

/// Enumerates running processes on Windows and returns PIDs matching `steam.exe`
/// (case-insensitive).
#[cfg(windows)]
pub fn find_steam_pids() -> io::Result<Vec<u32>> {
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

    let mut pids = Vec::new();
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) };
    while ok != 0 {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
        if name.eq_ignore_ascii_case("steam.exe") {
            pids.push(entry.th32ProcessID);
        }
        ok = unsafe { Process32NextW(snapshot, &mut entry) };
    }

    Ok(pids)
}

#[cfg(not(windows))]
pub fn find_steam_pids() -> io::Result<Vec<u32>> {
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    struct CountingHook {
        calls: Arc<Mutex<Vec<(Vec<u32>, bool)>>>,
    }

    impl SteamPolicyCheck for CountingHook {
        fn name(&self) -> &'static str {
            "counting-test"
        }

        fn on_steam_detected(&mut self, pids: &[u32], paused: bool) -> SteamPolicyOutcome {
            self.calls.lock().unwrap().push((pids.to_vec(), paused));
            SteamPolicyOutcome::Observed {
                message: format!("observed {pids:?}"),
            }
        }
    }

    #[test]
    fn invokes_hook_on_transitions_without_spam() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut watcher = SteamWatcher::new(Box::new(CountingHook {
            calls: calls.clone(),
        }));

        // Initially not running
        assert_eq!(watcher.poll_with(false, || Ok(vec![])).unwrap(), SteamPollEvent::Unchanged);
        assert!(calls.lock().unwrap().is_empty());

        // Steam starts
        let ev = watcher.poll_with(false, || Ok(vec![4200, 1200])).unwrap();
        assert!(matches!(ev, SteamPollEvent::Started { .. }));
        assert_eq!(watcher.snapshot().pids, vec![1200, 4200]);
        assert!(watcher.snapshot().running);
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(calls.lock().unwrap()[0], (vec![1200, 4200], false));

        // Same PIDs on next tick -> no duplicate hook call
        let ev2 = watcher.poll_with(false, || Ok(vec![4200, 1200])).unwrap();
        assert_eq!(ev2, SteamPollEvent::Unchanged);
        assert_eq!(calls.lock().unwrap().len(), 1);

        // PID set changes -> hook invoked again
        let ev3 = watcher.poll_with(true, || Ok(vec![9999])).unwrap();
        assert!(matches!(ev3, SteamPollEvent::PidsChanged { .. }));
        assert_eq!(calls.lock().unwrap().len(), 2);
        assert_eq!(calls.lock().unwrap()[1], (vec![9999], true));

        // Steam stops
        let ev4 = watcher.poll_with(false, || Ok(vec![])).unwrap();
        assert_eq!(ev4, SteamPollEvent::Stopped);
        assert!(!watcher.snapshot().running);
        assert!(watcher.snapshot().pids.is_empty());
    }

    #[test]
    fn live_process_enumeration_succeeds() {
        // Must not panic or fail on Windows regardless of whether Steam is running.
        let pids = find_steam_pids().unwrap();
        let _ = pids;
    }
}
