use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::pe_meta::{PeMetaCache, PeVersionMetadata};

/// Built-in Tor runtime executables terminated unconditionally when protection
/// is active (case-insensitive basename match).
pub const BUILTIN_TOR_EXES: &[&str] = &["tor.exe", "lyrebird.exe"];

/// Built-in desktop YouTube-bypass clients, wrapper apps, and downloaders
/// terminated when YouTube AI Guard is active and unpaused.
pub const BUILTIN_YOUTUBE_BYPASS_EXES: &[&str] = &[
    "freetube.exe",
    "grayjay.exe",
    "grayjay.desktop.exe",
    "vacuumtube.exe",
    "materialious.exe",
    "minitube.exe",
    "smtube.exe",
    "plasmatube.exe",
    "youtube-music.exe",
    "ytmdesktop.exe",
    "youtube music.exe",
    "youtube music desktop app.exe",
    "pear-desktop.exe",
    "mytube.exe",
    "awesometube.exe",
    "tubecast.exe",
    "yt-dlp.exe",
    "yt-dlp_x86.exe",
    "yt-dlp_min.exe",
    "youtube-dl.exe",
    "ytdl.exe",
    "yt-dlg.exe",
    "tartube.exe",
    "stacher.exe",
    "stacher7.exe",
    "parabolic.exe",
    "open-video-downloader.exe",
    "4kvideodownloader.exe",
    "4kvideodownloaderplus.exe",
    "clipgrab.exe",
    "ytdownloader.exe",
    "mediahuman-youtube-downloader.exe",
    "cobalt-desktop.exe",
];

/// Developer, Android emulation, browser, and general-purpose media tools
/// explicitly shielded from any heuristic or YouTube-client auto-termination.
pub const SAFE_DEV_AND_MEDIA_EXES: &[&str] = &[
    "studio64.exe",
    "adb.exe",
    "emulator.exe",
    "qemu-system-x86_64.exe",
    "java.exe",
    "javaw.exe",
    "gradle.exe",
    "code.exe",
    "devenv.exe",
    "cargo.exe",
    "rustc.exe",
    "git.exe",
    "python.exe",
    "pythonw.exe",
    "node.exe",
    "ffmpeg.exe",
    "ffprobe.exe",
    "vlc.exe",
    "mpv.exe",
    "mpc-hc.exe",
    "mpc-hc64.exe",
    "wt.exe",
    "windowsterminal.exe",
    "discord.exe",
    "spotify.exe",
    "steam.exe",
    "steamwebhelper.exe",
    "librewolf.exe",
    "waterfox.exe",
    "floorp.exe",
    "zen.exe",
    "thorium.exe",
    "chromium.exe",
    "arc.exe",
    "opera_gx.exe",
    "mullvadbrowser.exe",
    "palemoon.exe",
    "duckduckgo.exe",
];

/// High-confidence heuristic substrings checked against executable names,
/// PE `OriginalFilename` / `ProductName` / `InternalName`, and install dirs.
pub const YOUTUBE_BYPASS_HEURISTIC_TOKENS: &[&str] = &[
    "freetube",
    "grayjay",
    "vacuumtube",
    "invidious",
    "piped",
    "newpipe",
    "libretube",
    "pipepipe",
    "tubular",
    "skytube",
    "smarttube",
    "clipious",
    "revanced",
    "morphe",
    "vanced",
    "minitube",
    "smtube",
    "plasmatube",
    "materialious",
    "poketube",
    "skipcut",
    "yt-dlp",
    "youtube-dl",
    "ytmdesktop",
    "tartube",
    "stacher",
    "mytube",
    "awesometube",
    "tubecast",
    "greentuber",
    "clipgrab",
    "4kvideodownloader",
];

/// Directory path markers indicating a dedicated YouTube-bypass install even
/// when the binary was renamed.
pub const YOUTUBE_BYPASS_DIR_MARKERS: &[&str] = &[
    r"\freetube\",
    r"\grayjay\",
    r"\vacuumtube\",
    r"\ytmdesktop\",
    r"\stacher\",
    r"\tartube\",
    r"\smtube\",
    r"\minitube\",
    r"\4kvideodownloader\",
    r"\materialious\",
    r"\plasmatube\",
];

/// Ambiguous terms that trigger a non-destructive `ObserveAlert` log/UI
/// warning instead of immediate process termination to prevent false positives.
pub const AMBIGUOUS_OBSERVE_TOKENS: &[&str] = &["youtube", "tuber", "ytdl"];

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
    pub heuristic_alerts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessDecision {
    Allow,
    Terminate {
        reason: String,
        image_path: Option<String>,
    },
    ObserveAlert {
        reason: String,
        image_path: Option<String>,
    },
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

fn is_windows_system_path(full_path: &str) -> bool {
    let norm = full_path.replace('/', "\\").to_ascii_lowercase();
    norm.starts_with(r"c:\windows\")
        || norm.contains(r"\windows\system32\")
        || norm.contains(r"\windows\syswow64\")
        || norm.contains(r"\windows\winsxs\")
}

fn contains_any_token(haystack: &str, tokens: &[&'static str]) -> Option<&'static str> {
    let lower = haystack.to_ascii_lowercase();
    tokens.iter().copied().find(|tok| lower.contains(tok))
}

fn is_allowlisted_exe(lower_exe: &str, allowed_processes: &[String]) -> bool {
    allowed_processes.iter().any(|a| {
        let al = a
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(a)
            .trim()
            .to_ascii_lowercase();
        !al.is_empty() && al == lower_exe
    })
}

/// Evaluates full multi-layer process classification (Tor, renamed binaries,
/// curated YouTube-bypass clients, directory markers, PE version heuristics,
/// and non-destructive observation alerts).
pub fn classify_process_decision<Q, E, M>(
    pid: u32,
    exe_name: &str,
    self_pid: u32,
    block_tor_rules: bool,
    block_tor_installers: bool,
    block_youtube_clients: bool,
    extra_blocked: &[String],
    allowed_processes: &[String],
    test_block_exe: Option<&str>,
    mut query_image_path: Q,
    file_exists: E,
    mut query_pe_meta: M,
) -> ProcessDecision
where
    Q: FnMut(u32) -> Option<String>,
    E: Fn(&Path) -> bool,
    M: FnMut(&str) -> Option<PeVersionMetadata>,
{
    if pid == 0 || pid == self_pid {
        return ProcessDecision::Allow;
    }

    let lower = exe_name.trim().to_ascii_lowercase();

    // Console-only decoy test executable
    if let Some(test_exe) = test_block_exe {
        if lower == test_exe {
            let path = query_image_path(pid);
            return ProcessDecision::Terminate {
                reason: "test-decoy-process".to_string(),
                image_path: path,
            };
        }
    }

    // Built-in Tor runtime processes
    if block_tor_rules && BUILTIN_TOR_EXES.iter().any(|&b| lower == b) {
        let path = query_image_path(pid);
        return ProcessDecision::Terminate {
            reason: "tor-runtime".to_string(),
            image_path: path,
        };
    }

    // Path-qualified Tor Browser firefox.exe (never kill regular Mozilla Firefox)
    if block_tor_rules && lower == "firefox.exe" {
        let Some(path) = query_image_path(pid) else {
            return ProcessDecision::Allow;
        };
        if is_tor_browser_firefox_path(&path, file_exists) {
            return ProcessDecision::Terminate {
                reason: "tor-browser-firefox".to_string(),
                image_path: Some(path),
            };
        }
        return ProcessDecision::Allow;
    }

    // Optional Tor Browser installer executables
    if block_tor_installers && is_tor_installer_exe(&lower) {
        let path = query_image_path(pid);
        return ProcessDecision::Terminate {
            reason: "tor-installer".to_string(),
            image_path: path,
        };
    }

    // Custom exact-match executables from HMAC-signed config (denylist checked)
    if extra_blocked.iter().any(|e| {
        let el = e.trim().to_ascii_lowercase();
        el == lower && !CRITICAL_PROCESS_DENYLIST.contains(&el.as_str())
    }) {
        let path = query_image_path(pid);
        return ProcessDecision::Terminate {
            reason: "custom-blocked-process".to_string(),
            image_path: path,
        };
    }

    // Never terminate critical OS/browser/guardian EXEs or explicit dev/media safe EXEs.
    if CRITICAL_PROCESS_DENYLIST.contains(&lower.as_str())
        || SAFE_DEV_AND_MEDIA_EXES.contains(&lower.as_str())
    {
        return ProcessDecision::Allow;
    }

    // Explicit user allowlist override for custom tools
    if is_allowlisted_exe(&lower, allowed_processes) {
        return ProcessDecision::Allow;
    }

    if block_youtube_clients {
        if BUILTIN_YOUTUBE_BYPASS_EXES.iter().any(|&b| lower == b) {
            let path = query_image_path(pid);
            return ProcessDecision::Terminate {
                reason: "youtube-bypass-client".to_string(),
                image_path: path,
            };
        }

        if let Some(tok) = contains_any_token(&lower, YOUTUBE_BYPASS_HEURISTIC_TOKENS) {
            let path = query_image_path(pid);
            return ProcessDecision::Terminate {
                reason: format!("youtube-client-heuristic:{tok}"),
                image_path: path,
            };
        }
    }

    // Query full image path once for directory + PE metadata inspection (renamed binaries).
    let image_path = query_image_path(pid);
    if let Some(ref path) = image_path {
        if is_windows_system_path(path) {
            return ProcessDecision::Allow;
        }

        if block_youtube_clients {
            let norm_path = path.replace('/', "\\").to_ascii_lowercase();
            if YOUTUBE_BYPASS_DIR_MARKERS
                .iter()
                .any(|marker| norm_path.contains(marker))
            {
                return ProcessDecision::Terminate {
                    reason: "youtube-client-path".to_string(),
                    image_path,
                };
            }
        }

        if let Some(pe) = query_pe_meta(path) {
            let orig = pe
                .original_filename
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let prod = pe
                .product_name
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let internal = pe
                .internal_name
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();

            if block_tor_rules
                && (BUILTIN_TOR_EXES.iter().any(|&b| orig == b)
                    || prod.contains("tor browser")
                    || prod.contains("torproject"))
            {
                return ProcessDecision::Terminate {
                    reason: "renamed-tor-runtime".to_string(),
                    image_path,
                };
            }

            if block_youtube_clients {
                if BUILTIN_YOUTUBE_BYPASS_EXES.iter().any(|&b| orig == b) {
                    return ProcessDecision::Terminate {
                        reason: "renamed-youtube-client".to_string(),
                        image_path,
                    };
                }

                for field in [&orig, &prod, &internal] {
                    if let Some(tok) = contains_any_token(field, YOUTUBE_BYPASS_HEURISTIC_TOKENS) {
                        return ProcessDecision::Terminate {
                            reason: format!("youtube-client-pe-heuristic:{tok}"),
                            image_path,
                        };
                    }
                }

                if let Some(tok) = contains_any_token(&lower, AMBIGUOUS_OBSERVE_TOKENS)
                    .or_else(|| contains_any_token(&prod, AMBIGUOUS_OBSERVE_TOKENS))
                {
                    return ProcessDecision::ObserveAlert {
                        reason: format!("ambiguous-youtube-heuristic:{tok}"),
                        image_path,
                    };
                }
            }

            return ProcessDecision::Allow;
        }
    }

    if block_youtube_clients {
        if let Some(tok) = contains_any_token(&lower, AMBIGUOUS_OBSERVE_TOKENS) {
            return ProcessDecision::ObserveAlert {
                reason: format!("ambiguous-youtube-heuristic:{tok}"),
                image_path,
            };
        }
    }

    ProcessDecision::Allow
}

/// Determines whether a process should be terminated under the active rules.
/// Returns `Some((reason, optional_image_path))` when matched.
#[cfg(test)]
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
    Q: FnMut(u32) -> Option<String>,
    E: Fn(&Path) -> bool,
{
    match classify_process_decision(
        pid,
        exe_name,
        self_pid,
        block_tor_rules,
        block_tor_installers,
        false,
        extra_blocked,
        &[],
        test_block_exe,
        query_image_path,
        file_exists,
        |_| None,
    ) {
        ProcessDecision::Terminate { reason, image_path } => Some((reason, image_path)),
        ProcessDecision::Allow | ProcessDecision::ObserveAlert { .. } => None,
    }
}

/// Running processes captured once per poll tick and shared by every watcher, so the
/// process list and each image path are queried only once.
pub struct ProcessSnapshot {
    procs: Vec<ProcessEntry>,
    image_paths: RefCell<HashMap<u32, Option<String>>>,
}

impl ProcessSnapshot {
    pub fn capture() -> io::Result<Self> {
        Ok(Self {
            procs: enumerate_processes()?,
            image_paths: RefCell::new(HashMap::new()),
        })
    }

    pub fn procs(&self) -> &[ProcessEntry] {
        &self.procs
    }

    pub fn image_path(&self, pid: u32) -> Option<String> {
        self.image_paths
            .borrow_mut()
            .entry(pid)
            .or_insert_with(|| query_process_image_path(pid))
            .clone()
    }
}

pub trait ProcessBackend {
    #[cfg(test)]
    fn enumerate(&self) -> io::Result<Vec<ProcessEntry>>;
    fn query_image_path(&self, pid: u32) -> Option<String>;
    fn file_exists(&self, path: &Path) -> bool;
    fn query_pe_metadata(&self, _path: &str) -> Option<PeVersionMetadata> {
        None
    }
    fn terminate(&self, pid: u32) -> io::Result<()>;
}

struct WinProcessBackend<'a> {
    snapshot: &'a ProcessSnapshot,
    pe_cache: &'a Mutex<PeMetaCache>,
}

impl ProcessBackend for WinProcessBackend<'_> {
    #[cfg(test)]
    fn enumerate(&self) -> io::Result<Vec<ProcessEntry>> {
        Ok(self.snapshot.procs().to_vec())
    }

    fn query_image_path(&self, pid: u32) -> Option<String> {
        self.snapshot.image_path(pid)
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn query_pe_metadata(&self, path: &str) -> Option<PeVersionMetadata> {
        self.pe_cache.lock().ok()?.get_or_query(path)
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
    heuristic_alerts: Vec<String>,
    pe_cache: Arc<Mutex<PeMetaCache>>,
}

impl ProcessEnforcer {
    pub fn new(
        live_tor_rules: bool,
        block_tor_installers: bool,
        test_block_exe: Option<String>,
    ) -> Self {
        let last_status = match (live_tor_rules, test_block_exe.as_deref()) {
            (true, _) => {
                "active (Tor + YouTube-bypass clients & PE/path heuristics)".to_string()
            }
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
            heuristic_alerts: Vec::new(),
            pe_cache: Arc::new(Mutex::new(PeMetaCache::default())),
        }
    }

    pub fn snapshot(&self) -> ProcessEnforcerSnapshot {
        ProcessEnforcerSnapshot {
            status: self.last_status.clone(),
            terminations: self.terminations,
            last_terminated: self.last_terminated.clone(),
            heuristic_alerts: self.heuristic_alerts.clone(),
        }
    }

    pub fn poll(
        &mut self,
        snapshot: &ProcessSnapshot,
        paused: bool,
        youtube_guard_enabled: bool,
        extra_blocked: &[String],
        allowed_processes: &[String],
    ) -> Vec<TerminatedProcessEvent> {
        let mut events = Vec::new();
        if paused {
            self.last_status = "paused (enforcement suspended)".to_string();
            return events;
        }

        let pe_cache = Arc::clone(&self.pe_cache);
        let backend = WinProcessBackend {
            snapshot,
            pe_cache: &pe_cache,
        };
        self.evaluate_procs(
            &backend,
            snapshot.procs(),
            youtube_guard_enabled,
            extra_blocked,
            allowed_processes,
            &mut events,
        );
        events
    }

    #[cfg(test)]
    pub fn poll_with(
        &mut self,
        backend: &dyn ProcessBackend,
        paused: bool,
        youtube_guard_enabled: bool,
        extra_blocked: &[String],
        allowed_processes: &[String],
    ) -> io::Result<Vec<TerminatedProcessEvent>> {
        let mut events = Vec::new();
        if paused {
            self.last_status = "paused (enforcement suspended)".to_string();
            return Ok(events);
        }

        let procs = backend.enumerate()?;
        self.evaluate_procs(
            backend,
            &procs,
            youtube_guard_enabled,
            extra_blocked,
            allowed_processes,
            &mut events,
        );
        Ok(events)
    }

    fn evaluate_procs(
        &mut self,
        backend: &dyn ProcessBackend,
        procs: &[ProcessEntry],
        youtube_guard_enabled: bool,
        extra_blocked: &[String],
        allowed_processes: &[String],
        events: &mut Vec<TerminatedProcessEvent>,
    ) {
        const MAX_HEURISTIC_ALERTS: usize = 10;

        for proc_entry in procs {
            let decision = classify_process_decision(
                proc_entry.pid,
                &proc_entry.exe_name,
                self.self_pid,
                true,
                self.block_tor_installers,
                youtube_guard_enabled,
                extra_blocked,
                allowed_processes,
                self.test_block_exe.as_deref(),
                |pid| backend.query_image_path(pid),
                |p| backend.file_exists(p),
                |path| backend.query_pe_metadata(path),
            );

            match decision {
                ProcessDecision::Allow => continue,
                ProcessDecision::ObserveAlert { reason, image_path } => {
                    let summary = if let Some(ref path) = image_path {
                        format!("{} ({reason}, path=\"{path}\")", proc_entry.exe_name)
                    } else {
                        format!("{} ({reason})", proc_entry.exe_name)
                    };
                    if !self.heuristic_alerts.contains(&summary) {
                        if self.heuristic_alerts.len() >= MAX_HEURISTIC_ALERTS {
                            self.heuristic_alerts.remove(0);
                        }
                        self.heuristic_alerts.push(summary);
                        events.push(TerminatedProcessEvent {
                            pid: proc_entry.pid,
                            exe_name: proc_entry.exe_name.clone(),
                            reason,
                            image_path,
                            dry_run: true,
                            error: None,
                        });
                    }
                }
                ProcessDecision::Terminate { reason, image_path } => {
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
                                    exe_name: proc_entry.exe_name.clone(),
                                    reason,
                                    image_path,
                                    dry_run: false,
                                    error: None,
                                });
                            }
                            Err(e) => {
                                events.push(TerminatedProcessEvent {
                                    pid: proc_entry.pid,
                                    exe_name: proc_entry.exe_name.clone(),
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
                            exe_name: proc_entry.exe_name.clone(),
                            reason,
                            image_path,
                            dry_run: true,
                            error: None,
                        });
                    }
                }
            }
        }

        self.last_status = match (self.live_tor_rules, self.test_block_exe.as_deref()) {
            (true, _) => {
                let yt_note = if youtube_guard_enabled {
                    "Tor + YouTube-bypass clients"
                } else {
                    "Tor processes (YT Guard off)"
                };
                if self.terminations > 0 {
                    format!("active ({yt_note}; {} terminated)", self.terminations)
                } else {
                    format!("active (watching {yt_note})")
                }
            }
            (false, Some(decoy)) => format!("dry-run (live decoy test: {decoy})"),
            (false, None) => "dry-run (monitoring only, no terminations)".to_string(),
        };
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
    let mut buf = [0u16; 1024];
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
        pe_meta: HashMap<String, PeVersionMetadata>,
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

        fn query_pe_metadata(&self, path: &str) -> Option<PeVersionMetadata> {
            self.pe_meta.get(path).cloned()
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
            pe_meta: HashMap::new(),
            killed: Mutex::new(Vec::new()),
        };

        // Paused -> nothing terminated
        let mut live = ProcessEnforcer::new(true, false, None);
        let ev_paused = live.poll_with(&backend, true, true, &[], &[]).unwrap();
        assert!(ev_paused.is_empty());
        assert!(backend.killed.lock().unwrap().is_empty());

        // Dry-run -> reports matches without terminating
        let mut dry = ProcessEnforcer::new(false, false, None);
        let ev_dry = dry.poll_with(&backend, false, true, &[], &[]).unwrap();
        assert_eq!(ev_dry.len(), 2);
        assert!(ev_dry.iter().all(|e| e.dry_run));
        assert!(backend.killed.lock().unwrap().is_empty());

        // Active live -> kills Tor Browser firefox (201) + tor.exe (202), spares regular firefox (200)
        let ev_live = live.poll_with(&backend, false, true, &[], &[]).unwrap();
        assert_eq!(ev_live.len(), 2);
        assert_eq!(*backend.killed.lock().unwrap(), vec![201, 202]);
        assert_eq!(live.snapshot().terminations, 2);
    }

    #[test]
    fn youtube_clients_renamed_binaries_and_safe_dev_allowlists() {
        let mut paths = HashMap::new();
        let mut pe_meta = HashMap::new();

        // Curated client
        paths.insert(300, r"C:\Program Files\FreeTube\FreeTube.exe".to_string());
        // Renamed binary caught via PE OriginalFilename
        let renamed_path = r"D:\temp\my_notes.exe".to_string();
        paths.insert(301, renamed_path.clone());
        pe_meta.insert(
            renamed_path,
            PeVersionMetadata {
                original_filename: Some("FreeTube.exe".to_string()),
                product_name: Some("FreeTube".to_string()),
                ..Default::default()
            },
        );
        // Renamed binary caught via PE ProductName
        let renamed_grayjay = r"D:\temp\study_tool.exe".to_string();
        paths.insert(302, renamed_grayjay.clone());
        pe_meta.insert(
            renamed_grayjay,
            PeVersionMetadata {
                product_name: Some("Grayjay Desktop".to_string()),
                ..Default::default()
            },
        );
        // Caught via directory marker
        paths.insert(303, r"C:\Users\max\AppData\Local\FreeTube\app.exe".to_string());
        // Shielded developer / Android / media processes (NEVER killed even if renamed folder has youtube)
        let studio_path = r"C:\Program Files\Android\Android Studio\bin\studio64.exe".to_string();
        paths.insert(304, studio_path.clone());
        pe_meta.insert(
            studio_path,
            PeVersionMetadata {
                product_name: Some("Android Studio YouTube Sample".to_string()),
                ..Default::default()
            },
        );
        paths.insert(305, r"C:\Users\max\Android\platform-tools\adb.exe".to_string());
        paths.insert(306, r"C:\Program Files\VideoLAN\VLC\vlc.exe".to_string());
        paths.insert(307, r"C:\Program Files\Mozilla Firefox\firefox.exe".to_string());
        // Ambiguous token -> ObserveAlert only (NOT terminated)
        paths.insert(308, r"D:\tools\custom_youtube_uploader.exe".to_string());
        // Custom CLI tool
        paths.insert(309, r"D:\tools\yt-dlp.exe".to_string());

        let backend = MockBackend {
            procs: vec![
                ProcessEntry { pid: 300, exe_name: "FreeTube.exe".to_string() },
                ProcessEntry { pid: 301, exe_name: "my_notes.exe".to_string() },
                ProcessEntry { pid: 302, exe_name: "study_tool.exe".to_string() },
                ProcessEntry { pid: 303, exe_name: "app.exe".to_string() },
                ProcessEntry { pid: 304, exe_name: "studio64.exe".to_string() },
                ProcessEntry { pid: 305, exe_name: "adb.exe".to_string() },
                ProcessEntry { pid: 306, exe_name: "vlc.exe".to_string() },
                ProcessEntry { pid: 307, exe_name: "firefox.exe".to_string() },
                ProcessEntry { pid: 308, exe_name: "custom_youtube_uploader.exe".to_string() },
                ProcessEntry { pid: 309, exe_name: "yt-dlp.exe".to_string() },
            ],
            paths,
            existing_files: Vec::new(),
            pe_meta,
            killed: Mutex::new(Vec::new()),
        };

        // When youtube_guard_enabled is false, FreeTube/renamed clients/yt-dlp are spared
        let mut guard_off = ProcessEnforcer::new(true, false, None);
        let ev_off = guard_off.poll_with(&backend, false, false, &[], &[]).unwrap();
        assert!(ev_off.is_empty());
        assert!(backend.killed.lock().unwrap().is_empty());

        // When youtube_guard_enabled is true and yt-dlp.exe is allowlisted:
        let mut guard_on = ProcessEnforcer::new(true, false, None);
        let allowed = vec!["yt-dlp.exe".to_string()];
        let events = guard_on
            .poll_with(&backend, false, true, &[], &allowed)
            .unwrap();
        assert_eq!(*backend.killed.lock().unwrap(), vec![300, 301, 302, 303]);
        assert!(events
            .iter()
            .any(|e| e.pid == 308 && e.dry_run && e.reason.starts_with("ambiguous-youtube-heuristic")));
        assert!(!guard_on.snapshot().heuristic_alerts.is_empty());
    }
}
