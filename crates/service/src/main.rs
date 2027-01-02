mod dns_check;
mod doh_policy;
mod hosts_manager;
mod net_time;
mod pe_meta;
mod process_enforcer;
mod steam_cef;
mod steam_game_tracker;
mod steam_watcher;
mod subtitle_engine;
mod tray_sentinel;
mod youtube_fetch;
mod youtube_guard;

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use dns_check::{detect_active_dns, DnsStatus};
use doh_policy::{DohMode, DohPolicyManager, RegistryHive};
use hosts_manager::{default_windows_hosts_path, write_atomic, HostsManager, HostsMode};
use process_enforcer::{validate_block_exe_name, ProcessEnforcer, ProcessSnapshot};
use steam_cef::{
    detect_steam_install_dir, ensure_cef_debug_file, CefFileState, SteamCefWatcher,
    DEFAULT_STEAM_CEF_PORT,
};
use tray_sentinel::{
    is_tray_process_running, launch_tray_in_active_session, resolve_tray_exe_path, TraySentinel,
    TraySentinelAction, TRAY_EXE_NAME,
};
use youtube_guard::{YoutubeGuardEngine, YoutubeGuardSnapshot};
use shared::challenge::ProtectedAction;
use shared::domain::normalize_domain;
use shared::hmac_util::{generate_nonce_hex, load_or_create_key, SignedEnvelope};
use shared::ipc::{
    Request, RequestEnvelope, Response, ResponseEnvelope, ServiceStatus, TokenStore,
    DEFAULT_PIPE_NAME, IPC_PROTOCOL_VERSION,
};
use shared::keywords::normalize_keyword;
use shared::list_import::{large_list_warning, DEFAULT_MAX_DOMAINS};
use shared::pipe::{run_pipe_server, wake_pipe_server};
use shared::quote_challenge::{
    AdvanceOutcome, AudioManifest, QuoteChallengeManager, RecentQuoteHistory,
};
use shared::schema::{unix_now_secs, BlocklistConfig, StandDownMode, StandDownState, SCHEMA_VERSION};
use shared::service_info::{default_service_data_dir, SERVICE_NAME};
use shared::steam_budget::SteamWatchBudget;
use shared::subtitles::{SubtitleRuntimeStatus, SubtitleSettings, MAX_SESSION_SEED};
use shared::url_path::{is_hidden_default_url_path, normalize_url_path};
use shared::youtube::{
    expand_effective_blocked_domains, YoutubeBudgetStatus, YoutubeWatchBudget,
};
use steam_game_tracker::SteamGameTracker;
use steam_watcher::{LoggingSteamPolicyCheck, SteamPollEvent, SteamPolicyOutcome, SteamWatcher};
use subtitle_engine::{ContextualTranslator, SubtitleEngine};

const UNINSTALL_STAND_DOWN_TTL_SECS: u64 = 900; // 15 minutes
const MAX_PAUSE_MINUTES: u32 = 24 * 60;
const DEFAULT_CHECK_INTERVAL_SECS: u64 = 30;
const DEFAULT_STEAM_INTERVAL_SECS: u64 = 10;
const DEFAULT_PROCESS_INTERVAL_SECS: u64 = 2;
const MAX_LOG_BYTES: u64 = 1024 * 1024; // 1 MB simple rotation
const NET_CLOCK_REFRESH_SECS: u64 = 10 * 60;
const NET_CLOCK_ANCHOR_MAX_AGE_SECS: u64 = 12 * 60 * 60;
const CLOCK_FORWARD_TOLERANCE_SECS: u64 = 300;

type NetClockAnchor = Arc<Mutex<Option<(u64, Instant)>>>;

/// Computes the anti-clock-tamper timestamp used for budget resets and
/// cooldown checks. When an internet-time anchor captured within the last 12h
/// exists and the local clock jumps more than 5 minutes ahead of real elapsed
/// time, returns `(projected_internet_unix, true)`.
pub fn effective_budget_now(
    anchor: Option<(u64, Instant)>,
    local_unix: u64,
    now_inst: Instant,
) -> (u64, bool) {
    if let Some((net_unix, anchored_at)) = anchor {
        let elapsed = now_inst.saturating_duration_since(anchored_at).as_secs();
        if elapsed <= NET_CLOCK_ANCHOR_MAX_AGE_SECS {
            let projected = net_unix.saturating_add(elapsed);
            if local_unix > projected.saturating_add(CLOCK_FORWARD_TOLERANCE_SECS) {
                return (projected, true);
            }
        }
    }
    (local_unix, false)
}

static STOP_FLAG: AtomicBool = AtomicBool::new(false);
static ACTIVE_PIPE: OnceLock<Mutex<String>> = OnceLock::new();
static LOG_FILE: OnceLock<Mutex<PathBuf>> = OnceLock::new();
#[cfg(windows)]
static SERVICE_CONFIG: OnceLock<ServiceConfig> = OnceLock::new();

fn log_line(msg: &str) {
    let ts = unix_now_secs();
    if let Some(lock) = LOG_FILE.get() {
        if let Ok(path) = lock.lock() {
            if let Ok(meta) = fs::metadata(&*path) {
                if meta.len() > MAX_LOG_BYTES {
                    let prev = path.with_extension("log.1");
                    let _ = fs::remove_file(&prev);
                    let _ = fs::rename(&*path, prev);
                }
            }
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&*path) {
                let _ = writeln!(f, "[{ts}] {msg}");
            }
        }
    } else {
        println!("{msg}");
    }
}

fn log_error(msg: &str) {
    let ts = unix_now_secs();
    if let Some(lock) = LOG_FILE.get() {
        if let Ok(path) = lock.lock() {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&*path) {
                let _ = writeln!(f, "[{ts}] ERROR: {msg}");
            }
        }
    } else {
        eprintln!("{msg}");
    }
}

#[cfg(windows)]
unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> i32 {
    STOP_FLAG.store(true, Ordering::SeqCst);
    if let Some(lock) = ACTIVE_PIPE.get() {
        if let Ok(pipe) = lock.lock() {
            wake_pipe_server(&pipe);
        }
    }
    1
}

#[derive(Clone)]
struct ServiceConfig {
    console: bool,
    service: bool,
    pipe_name: String,
    data_dir: PathBuf,
    enforce: bool,
    enforce_safesearch: bool,
    youtube_restrict_level: Option<u32>,
    hosts_file: Option<PathBuf>,
    doh_hkcu_prefix: Option<String>,
    flush_dns: bool,
    check_interval_secs: u64,
    steam_interval_secs: u64,
    process_interval_secs: u64,
    block_tor_installers: bool,
    test_block_process: Option<String>,
    enable_steam_cef: bool,
    no_steam_cef: bool,
    steam_cef_port: u16,
    steam_dir: Option<PathBuf>,
    catguard_bundle: Option<PathBuf>,
    onnxruntime_dll: Option<PathBuf>,
    subtitle_lexicon: Option<PathBuf>,
    no_youtube_guard: bool,
    no_youtube_blocking: bool,
    no_steam_guard: bool,
}

fn parse_args() -> Result<ServiceConfig, String> {
    let mut console = false;
    let mut service = false;
    let mut pipe_name = DEFAULT_PIPE_NAME.to_string();
    let mut data_dir: Option<PathBuf> = None;
    let mut enforce = false;
    let mut enforce_safesearch = false;
    let mut youtube_restrict_level: Option<u32> = None;
    let mut hosts_file: Option<PathBuf> = None;
    let mut doh_hkcu_prefix: Option<String> = None;
    let mut flush_dns = true;
    let mut check_interval_secs = DEFAULT_CHECK_INTERVAL_SECS;
    let mut steam_interval_secs = DEFAULT_STEAM_INTERVAL_SECS;
    let mut process_interval_secs = DEFAULT_PROCESS_INTERVAL_SECS;
    let mut block_tor_installers = false;
    let mut test_block_process: Option<String> = None;
    let mut enable_steam_cef = false;
    let mut no_steam_cef = false;
    let mut steam_cef_port = DEFAULT_STEAM_CEF_PORT;
    let mut steam_dir: Option<PathBuf> = None;
    let mut catguard_bundle: Option<PathBuf> = None;
    let mut onnxruntime_dll: Option<PathBuf> = None;
    let mut subtitle_lexicon: Option<PathBuf> = None;
    let mut no_youtube_guard = false;
    let mut no_youtube_blocking = false;
    let mut no_steam_guard = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--console" => console = true,
            "--service" => service = true,
            "--enforce" => enforce = true,
            "--enforce-safesearch" => enforce_safesearch = true,
            "--youtube-restrict" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--youtube-restrict requires 0 (Off), 1 (Moderate), or 2 (Strict)".to_string())?;
                let lvl: u32 = val
                    .parse()
                    .map_err(|_| "--youtube-restrict must be 0, 1, or 2".to_string())?;
                youtube_restrict_level = match lvl {
                    0 => None,
                    1 => Some(1),
                    2 => Some(2),
                    _ => return Err("--youtube-restrict must be 0 (Off), 1 (Moderate), or 2 (Strict)".to_string()),
                };
            }
            "--no-flush-dns" => flush_dns = false,
            "--pipe" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--pipe requires a pipe name".to_string())?;
                pipe_name = val;
            }
            "--data-dir" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--data-dir requires a directory path".to_string())?;
                data_dir = Some(PathBuf::from(val));
            }
            "--hosts-file" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--hosts-file requires a file path".to_string())?;
                hosts_file = Some(PathBuf::from(val));
            }
            "--doh-hkcu-prefix" => {
                if shared::IS_FINAL_USER_BUILD {
                    return Err("--doh-hkcu-prefix is disabled in Final User builds".to_string());
                }
                let val = args
                    .next()
                    .ok_or_else(|| "--doh-hkcu-prefix requires a registry subkey prefix".to_string())?;
                doh_hkcu_prefix = Some(val);
            }
            "--check-interval" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--check-interval requires seconds".to_string())?;
                let secs: u64 = val
                    .parse()
                    .map_err(|_| "--check-interval must be a positive integer".to_string())?;
                if secs == 0 {
                    return Err("--check-interval must be at least 1 second".to_string());
                }
                check_interval_secs = secs;
            }
            "--steam-interval" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--steam-interval requires seconds".to_string())?;
                let secs: u64 = val
                    .parse()
                    .map_err(|_| "--steam-interval must be a positive integer".to_string())?;
                if secs == 0 {
                    return Err("--steam-interval must be at least 1 second".to_string());
                }
                steam_interval_secs = secs;
            }
            "--process-interval" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--process-interval requires seconds".to_string())?;
                let secs: u64 = val
                    .parse()
                    .map_err(|_| "--process-interval must be a positive integer".to_string())?;
                if secs == 0 {
                    return Err("--process-interval must be at least 1 second".to_string());
                }
                process_interval_secs = secs;
            }
            "--block-tor-installers" => block_tor_installers = true,
            "--enable-steam-cef" => enable_steam_cef = true,
            "--no-steam-cef" => no_steam_cef = true,
            "--steam-cef-port" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--steam-cef-port requires a TCP port (1-65535)".to_string())?;
                let p: u16 = val
                    .parse()
                    .map_err(|_| "--steam-cef-port must be a valid port (1-65535)".to_string())?;
                if p == 0 {
                    return Err("--steam-cef-port must be >= 1".to_string());
                }
                steam_cef_port = p;
            }
            "--steam-dir" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--steam-dir requires a directory path".to_string())?;
                steam_dir = Some(PathBuf::from(val));
            }
            "--catguard-bundle" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--catguard-bundle requires a directory path".to_string())?;
                catguard_bundle = Some(PathBuf::from(val));
            }
            "--onnxruntime-dll" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--onnxruntime-dll requires a file path".to_string())?;
                onnxruntime_dll = Some(PathBuf::from(val));
            }
            "--subtitle-lexicon" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--subtitle-lexicon requires a sqlite file path".to_string())?;
                subtitle_lexicon = Some(PathBuf::from(val));
            }
            "--no-youtube-guard" => no_youtube_guard = true,
            "--no-youtube-blocking" => no_youtube_blocking = true,
            "--no-steam-guard" => {
                no_steam_guard = true;
                no_steam_cef = true;
            }
            "--test-block-process" => {
                if shared::IS_FINAL_USER_BUILD {
                    return Err("--test-block-process is disabled in Final User builds".to_string());
                }
                let val = args
                    .next()
                    .ok_or_else(|| "--test-block-process requires an executable basename (e.g. dg_decoy_test.exe)".to_string())?;
                let validated = validate_block_exe_name(&val)?;
                test_block_process = Some(validated);
            }
            "--help" | "-h" => {
                return Err("USAGE".to_string());
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    if console && service {
        return Err("cannot specify both --console and --service".to_string());
    }
    if service && test_block_process.is_some() {
        return Err("--test-block-process is allowed only with --console for safe decoy testing".to_string());
    }

    let resolved_data_dir = data_dir.unwrap_or_else(|| {
        if service {
            default_service_data_dir()
        } else {
            PathBuf::from("dev-data")
        }
    });

    Ok(ServiceConfig {
        console,
        service,
        pipe_name,
        data_dir: resolved_data_dir,
        enforce,
        enforce_safesearch,
        youtube_restrict_level,
        hosts_file,
        doh_hkcu_prefix,
        flush_dns,
        check_interval_secs,
        steam_interval_secs,
        process_interval_secs,
        block_tor_installers,
        test_block_process,
        enable_steam_cef,
        no_steam_cef,
        steam_cef_port,
        steam_dir,
        catguard_bundle,
        onnxruntime_dll,
        subtitle_lexicon,
        no_youtube_guard,
        no_youtube_blocking,
        no_steam_guard,
    })
}

fn print_usage() {
    println!("guard-service (Desktop Guardian)");
    println!("Usage:");
    println!("  guard-service --console [OPTIONS]");
    println!("  guard-service --service [OPTIONS]   (invoked by Windows SCM)");
    println!();
    println!("Options:");
    println!("  --pipe <name>               Named Pipe path (default: {DEFAULT_PIPE_NAME})");
    println!("  --data-dir <path>           State/key directory (console: dev-data, service: %ProgramData%\\DesktopGuardian)");
    println!("  --enforce                   Enable live Windows hosts + HKLM DoH policy enforcement");
    println!("  --enforce-safesearch        Enforce Chromium ForceGoogleSafeSearch (YouTube Restrict stays OFF unless set)");
    println!("  --youtube-restrict <0|1|2>  YouTube Restricted Mode (0=Off [default], 1=Moderate, 2=Strict)");
    println!("  --hosts-file <path>         Override hosts target path (enables live hosts patching for that file)");
    println!("  --no-flush-dns              Skip running 'ipconfig /flushdns' after hosts updates");
    println!("  --check-interval <secs>     Integrity check interval (default: {DEFAULT_CHECK_INTERVAL_SECS})");
    println!("  --steam-interval <secs>     Steam watcher poll interval (default: {DEFAULT_STEAM_INTERVAL_SECS})");
    println!("  --process-interval <secs>   Anti-Tor process enforcer poll interval (default: {DEFAULT_PROCESS_INTERVAL_SECS})");
    println!("  --block-tor-installers      Also terminate torbrowser-install*.exe / tor-browser-*.exe");
    println!("  --enable-steam-cef          Enable Steam CEF DevTools watcher even in console mode");
    println!("  --no-steam-cef              Disable Steam CEF DevTools watcher");
    println!("  --steam-cef-port <port>     Steam CEF loopback port (default: {DEFAULT_STEAM_CEF_PORT})");
    println!("  --steam-dir <path>          Override detected Steam install directory");
    println!("  --catguard-bundle <path>    Override CatGuard AI bundle directory");
    println!("  --onnxruntime-dll <path>    Override onnxruntime.dll path for CatGuard AI");
    println!("  --subtitle-lexicon <path>   Override IT->EN SQLite lexicon path for Italian Subtitles");
    println!("  --no-youtube-guard          Disable CatGuard YouTube AI Guard initialization");
    println!("  --no-youtube-blocking       Disable YouTube blocking while keeping Italian Subtitles AI active");
    println!("  --no-steam-guard            Disable Steam game budget, CEF watcher, and Steam URL blocks");
    if !shared::IS_FINAL_USER_BUILD {
        println!("  --doh-hkcu-prefix <prefix>  Enable live DoH policy writes under HKCU\\<prefix> (safe testing)");
        println!("  --test-block-process <exe>  Console-only decoy executable name for safe termination testing");
    }
}

struct GuardState {
    is_service: bool,
    data_dir: PathBuf,
    key: [u8; 32],
    config: BlocklistConfig,
    config_hmac_valid: bool,
    youtube_budget: YoutubeWatchBudget,
    steam_budget: SteamWatchBudget,
    subtitle_settings: SubtitleSettings,
    steam_games: SteamGameTracker,
    last_steam_game_poll: Instant,
    last_steam_budget_save: Instant,
    enforce_steam_games: bool,
    no_youtube_blocking: bool,
    no_steam_guard: bool,
    quote_challenges: QuoteChallengeManager,
    tokens: TokenStore,
    hosts: HostsManager,
    doh: DohPolicyManager,
    dns: DnsStatus,
    steam: SteamWatcher,
    steam_cef: SteamCefWatcher,
    processes: ProcessEnforcer,
    tray_sentinel: TraySentinel,
    net_clock_anchor: NetClockAnchor,
    last_clock_warn_logged: Option<Instant>,
    process_interval_secs: u64,
    last_integrity_check: Option<u64>,
    check_interval_secs: u64,
}

impl GuardState {
    fn new(cfg: &ServiceConfig) -> io::Result<Self> {
        fs::create_dir_all(&cfg.data_dir)?;
        let key_path = cfg.data_dir.join("guard.key");
        let key = load_or_create_key(&key_path)?;

        let config_path = cfg.data_dir.join("blocklist.json");
        let backup_path = cfg.data_dir.join("blocklist.backup.json");
        let (config, config_hmac_valid) = load_config_with_backup(&config_path, &backup_path, &key)?;

        let budget_path = cfg.data_dir.join("youtube_budget.json");
        let budget_backup_path = cfg.data_dir.join("youtube_budget.backup.json");
        let mut youtube_budget =
            load_youtube_budget_with_backup(&budget_path, &budget_backup_path, &key)?;
        youtube_budget.normalize_policy();
        let now = unix_now_secs();
        if youtube_budget.refresh_window(now) {
            log_line("[youtube-budget] 6-hour watch window expired on startup; counter reset to 0s.");
            let _ = save_youtube_budget_files(&budget_path, &budget_backup_path, &key, &youtube_budget);
        }

        let steam_budget_path = cfg.data_dir.join("steam_budget.json");
        let steam_budget_backup_path = cfg.data_dir.join("steam_budget.backup.json");
        let mut steam_budget =
            load_steam_budget_with_backup(&steam_budget_path, &steam_budget_backup_path, &key)?;
        steam_budget.normalize_policy();
        if steam_budget.refresh_window(now) {
            log_line("[steam-budget] 6-hour gaming window expired on startup; counter reset to 0s.");
            let _ = save_steam_budget_files(
                &steam_budget_path,
                &steam_budget_backup_path,
                &key,
                &steam_budget,
            );
        }

        let subtitle_settings_path = cfg.data_dir.join("subtitle_settings.json");
        let subtitle_settings_backup_path = cfg.data_dir.join("subtitle_settings.backup.json");
        let mut subtitle_settings = load_subtitle_settings_with_backup(
            &subtitle_settings_path,
            &subtitle_settings_backup_path,
            &key,
        )?;
        subtitle_settings.normalize();

        let hosts_backup_path = cfg.data_dir.join("hosts.backup.json");
        let hosts = if let Some(custom_path) = &cfg.hosts_file {
            HostsManager::live(custom_path.clone(), hosts_backup_path, cfg.flush_dns)
        } else if cfg.enforce {
            HostsManager::live(default_windows_hosts_path(), hosts_backup_path, cfg.flush_dns)
        } else {
            HostsManager::dry_run(default_windows_hosts_path(), hosts_backup_path)
        };

        let doh = if let Some(prefix) = &cfg.doh_hkcu_prefix {
            DohPolicyManager::live_with_prefix(RegistryHive::CurrentUser, prefix)
        } else if cfg.enforce {
            DohPolicyManager::live_hklm()
        } else {
            DohPolicyManager::dry_run()
        }
        .with_safesearch(cfg.enforce_safesearch, cfg.youtube_restrict_level);

        let cef_enabled = !cfg.no_steam_cef && (cfg.enforce || cfg.enable_steam_cef);
        let steam_dir = detect_steam_install_dir(cfg.steam_dir.as_deref());
        if cef_enabled {
            match ensure_cef_debug_file(steam_dir.as_deref(), false) {
                Ok(CefFileState::Created(p)) => {
                    log_line(&format!(
                        "[steam-cef] Created {} (restart Steam to activate loopback port {}).",
                        p.display(),
                        cfg.steam_cef_port
                    ));
                }
                Ok(CefFileState::AlreadyPresent(p)) => {
                    log_line(&format!("[steam-cef] Debug marker present at {}.", p.display()));
                }
                Ok(CefFileState::SteamDirNotFound) => {
                    log_line("[steam-cef] Steam install directory not found; skipping debug marker.");
                }
                Ok(CefFileState::DryRunSkipped) => {}
                Err(e) => {
                    log_error(&format!(
                        "[steam-cef] Could not write .cef-enable-remote-debugging: {e}"
                    ));
                }
            }
        }

        let history_path = cfg.data_dir.join("quote_history.json");
        let quote_history = load_quote_history(&history_path, &key);
        let audio_manifest = load_audio_manifest();
        log_line(&format!(
            "[challenge] Schema v2 multi-quote bank loaded ({} quotes, {} manifest clip hashes, {} recent history IDs, zero audio loaded in service).",
            shared::quote_challenge::QuoteBank::embedded().quotes.len(),
            audio_manifest.clips.len(),
            quote_history.ids.len()
        ));

        let tray_exe = resolve_tray_exe_path().unwrap_or_else(|| PathBuf::from(TRAY_EXE_NAME));
        Ok(Self {
            is_service: cfg.service,
            data_dir: cfg.data_dir.clone(),
            key,
            config,
            config_hmac_valid,
            youtube_budget,
            steam_budget,
            subtitle_settings,
            steam_games: SteamGameTracker::new(),
            last_steam_game_poll: Instant::now(),
            last_steam_budget_save: Instant::now(),
            enforce_steam_games: cfg.enforce && !cfg.no_steam_guard,
            no_youtube_blocking: cfg.no_youtube_blocking,
            no_steam_guard: cfg.no_steam_guard,
            quote_challenges: QuoteChallengeManager::embedded(quote_history, audio_manifest),
            tokens: TokenStore::default(),
            hosts,
            doh,
            dns: DnsStatus::default(),
            steam: SteamWatcher::new(Box::new(LoggingSteamPolicyCheck)),
            steam_cef: SteamCefWatcher::new(cef_enabled, cfg.steam_cef_port),
            processes: ProcessEnforcer::new(
                cfg.enforce,
                cfg.block_tor_installers,
                cfg.test_block_process.clone(),
            ),
            tray_sentinel: TraySentinel::new(cfg.service && cfg.enforce, tray_exe),
            net_clock_anchor: Arc::new(Mutex::new(None)),
            last_clock_warn_logged: None,
            process_interval_secs: cfg.process_interval_secs,
            last_integrity_check: None,
            check_interval_secs: cfg.check_interval_secs,
        })
    }

    fn effective_now_unix(&mut self) -> u64 {
        let local_unix = unix_now_secs();
        let now_inst = Instant::now();
        let anchor = self.net_clock_anchor.lock().ok().and_then(|g| *g);
        let (effective, jumped) = effective_budget_now(anchor, local_unix, now_inst);
        if jumped
            && self
                .last_clock_warn_logged
                .is_none_or(|t| now_inst.duration_since(t) >= Duration::from_secs(60))
        {
            self.last_clock_warn_logged = Some(now_inst);
            log_line(&format!(
                "[clock-guard] Detected system clock ahead of internet anchor (local={local_unix}, anchored={effective}); using anchored UTC for budgets/cooldowns."
            ));
        }
        effective
    }

    fn update_net_clock_anchor(&self, net_unix: u64) {
        if let Ok(mut guard) = self.net_clock_anchor.lock() {
            *guard = Some((net_unix, Instant::now()));
        }
    }

    fn mode_label(&self) -> (&'static str, bool) {
        let hosts_live = self.hosts.mode() == HostsMode::Live;
        let doh_live = !matches!(self.doh.mode(), DohMode::DryRun);
        let prefix = if self.is_service { "service" } else { "console" };
        match (hosts_live, doh_live, prefix) {
            (false, false, "service") => ("service-dry-run", true),
            (false, false, _) => ("console-dry-run", true),
            (true, true, "service") => match self.doh.mode() {
                DohMode::Live {
                    hive: RegistryHive::LocalMachine,
                    ..
                } => ("service-enforce", false),
                _ => ("service-custom-live", false),
            },
            (true, true, _) => match self.doh.mode() {
                DohMode::Live {
                    hive: RegistryHive::LocalMachine,
                    ..
                } => ("console-enforce", false),
                _ => ("console-custom-live", false),
            },
            (_, _, "service") => ("service-custom-live", false),
            _ => ("console-custom-live", false),
        }
    }

    fn config_path(&self) -> PathBuf {
        self.data_dir.join("blocklist.json")
    }

    fn config_backup_path(&self) -> PathBuf {
        self.data_dir.join("blocklist.backup.json")
    }

    fn youtube_budget_path(&self) -> PathBuf {
        self.data_dir.join("youtube_budget.json")
    }

    fn youtube_budget_backup_path(&self) -> PathBuf {
        self.data_dir.join("youtube_budget.backup.json")
    }

    fn save_youtube_budget(&mut self) -> io::Result<()> {
        self.youtube_budget.updated_at = unix_now_secs();
        save_youtube_budget_files(
            &self.youtube_budget_path(),
            &self.youtube_budget_backup_path(),
            &self.key,
            &self.youtube_budget,
        )
    }

    fn steam_budget_path(&self) -> PathBuf {
        self.data_dir.join("steam_budget.json")
    }

    fn steam_budget_backup_path(&self) -> PathBuf {
        self.data_dir.join("steam_budget.backup.json")
    }

    fn subtitle_settings_path(&self) -> PathBuf {
        self.data_dir.join("subtitle_settings.json")
    }

    fn subtitle_settings_backup_path(&self) -> PathBuf {
        self.data_dir.join("subtitle_settings.backup.json")
    }

    fn save_subtitle_settings(&mut self) -> io::Result<()> {
        self.subtitle_settings.normalize();
        self.subtitle_settings.updated_at = unix_now_secs();
        save_subtitle_settings_files(
            &self.subtitle_settings_path(),
            &self.subtitle_settings_backup_path(),
            &self.key,
            &self.subtitle_settings,
        )
    }

    fn save_steam_budget(&mut self) -> io::Result<()> {
        self.steam_budget.updated_at = unix_now_secs();
        self.last_steam_budget_save = Instant::now();
        save_steam_budget_files(
            &self.steam_budget_path(),
            &self.steam_budget_backup_path(),
            &self.key,
            &self.steam_budget,
        )
    }

    fn stand_down_path(&self) -> PathBuf {
        self.data_dir.join("stand-down.json")
    }

    fn url_manifest_path(&self) -> PathBuf {
        self.data_dir.join("managed-url-policies.json")
    }

    fn quote_history_path(&self) -> PathBuf {
        self.data_dir.join("quote_history.json")
    }

    fn save_quote_history(&self) {
        let envelope = match SignedEnvelope::seal(&self.key, self.quote_challenges.history()) {
            Ok(env) => env,
            Err(e) => {
                log_error(&format!("[challenge] Failed to seal quote history: {e}"));
                return;
            }
        };
        if let Ok(json) = serde_json::to_string_pretty(&envelope) {
            if let Err(e) = write_atomic(&self.quote_history_path(), json.as_bytes()) {
                log_error(&format!("[challenge] Failed to write quote_history.json: {e}"));
            }
        }
    }

    fn save_config(&mut self) -> io::Result<()> {
        self.config.updated_at = unix_now_secs();
        let envelope = SignedEnvelope::seal(&self.key, &self.config)?;
        let json = serde_json::to_string_pretty(&envelope)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let bytes = json.as_bytes();
        write_atomic(&self.config_path(), bytes)?;
        write_atomic(&self.config_backup_path(), bytes)?;
        self.config_hmac_valid = true;
        Ok(())
    }

    fn write_stand_down(
        &self,
        mode: StandDownMode,
        ttl_secs: u64,
        reason: &str,
    ) -> io::Result<StandDownState> {
        let now = unix_now_secs();
        let nonce = generate_nonce_hex()?;
        let state = StandDownState {
            schema_version: SCHEMA_VERSION,
            mode,
            issued_at: now,
            expires_at: now + ttl_secs,
            nonce,
            reason: reason.to_string(),
        };
        let envelope = SignedEnvelope::seal(&self.key, &state)?;
        let json = serde_json::to_string_pretty(&envelope)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(&self.stand_down_path(), json.as_bytes())?;
        Ok(state)
    }

    fn active_stand_down(&self) -> Option<StandDownState> {
        let path = self.stand_down_path();
        if !path.exists() {
            return None;
        }
        let raw = fs::read_to_string(path).ok()?;
        let env: SignedEnvelope = serde_json::from_str(&raw).ok()?;
        let state: StandDownState = env.open(&self.key).ok()?;
        if state.is_active(unix_now_secs()) {
            Some(state)
        } else {
            None
        }
    }

    fn paused_until(&self, now: u64) -> Option<u64> {
        let from_cfg = self.config.paused_until.filter(|&ts| ts > now);
        let from_sd = self
            .active_stand_down()
            .filter(|sd| sd.mode == StandDownMode::Pause)
            .map(|sd| sd.expires_at);
        match (from_cfg, from_sd) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn sync_hosts(&mut self, paused: bool) {
        let effective = if paused {
            Vec::new()
        } else {
            expand_effective_blocked_domains(
                &self.config.blocked_domains,
                self.config.youtube_guard_enabled && !self.no_youtube_blocking,
            )
        };
        match self.hosts.apply(&self.key, &effective) {
            Ok(hosts_manager::HostsSyncResult::Unchanged) => {}
            Ok(other) => log_line(&format!("[hosts] {}", other.summary())),
            Err(e) => {
                log_error(&format!(
                    "[hosts] Error updating {}: {e}",
                    self.hosts.hosts_path().display()
                ));
            }
        }
    }

    fn sync_doh(&mut self, paused: bool) {
        let report = self.doh.check_and_enforce(paused);
        if !report.dry_run && (!report.updated.is_empty() || !report.errors.is_empty()) {
            log_line(&format!("[doh] {}", report.summary()));
            for err in &report.errors {
                log_error(&format!("[doh] {err}"));
            }
        }
        let manifest_path = self.url_manifest_path();
        let effective_url_paths: Vec<String> = if self.no_steam_guard {
            self.config
                .blocked_url_paths
                .iter()
                .filter(|p| !is_hidden_default_url_path(p))
                .cloned()
                .collect()
        } else {
            self.config.blocked_url_paths.clone()
        };
        let (url_upd, url_rem, url_errs) = self
            .doh
            .sync_url_blocklist(&effective_url_paths, paused, &manifest_path);
        if url_upd > 0 || url_rem > 0 || !url_errs.is_empty() {
            log_line(&format!("[url-policy] {}", self.doh.last_url_policy_status()));
            for err in &url_errs {
                log_error(&format!("[url-policy] {err}"));
            }
        }
    }

    fn run_integrity_check(&mut self) {
        let now = unix_now_secs();
        let budget_now = self.effective_now_unix();
        self.last_integrity_check = Some(now);

        match verify_or_restore_config(
            &self.config_path(),
            &self.config_backup_path(),
            &self.key,
        ) {
            ConfigCheck::Valid(cfg) => {
                self.config = cfg;
                self.config_hmac_valid = true;
            }
            ConfigCheck::RestoredFromBackup(cfg) => {
                log_line("[integrity] Restored blocklist.json from HMAC-verified backup.");
                self.config = cfg;
                self.config_hmac_valid = true;
            }
            ConfigCheck::Invalid(msg) => {
                log_error(&format!("[integrity] Config integrity check failed: {msg}"));
                self.config_hmac_valid = false;
            }
        }

        if let Some(until) = self.config.paused_until {
            if now >= until {
                log_line("[integrity] Pause window expired; resuming enforcement.");
                self.config.paused_until = None;
                if let Err(e) = self.save_config() {
                    log_error(&format!("[integrity] Failed to persist pause expiry: {e}"));
                }
            }
        }

        if self.youtube_budget.refresh_window(budget_now) {
            log_line("[youtube-budget] 6-hour watch window expired; counter reset to 0s.");
            if let Err(e) = self.save_youtube_budget() {
                log_error(&format!("[youtube-budget] Failed to persist window reset: {e}"));
            }
        }

        if self.steam_budget.refresh_window(budget_now) {
            log_line("[steam-budget] 6-hour gaming window or weekend pass expired; refreshed.");
            if let Err(e) = self.save_steam_budget() {
                log_error(&format!("[steam-budget] Failed to persist window reset: {e}"));
            }
        }

        let paused = self.paused_until(now).is_some();
        self.sync_hosts(paused);
        self.sync_doh(paused);
    }

    fn poll_steam(&mut self) {
        let paused = self.paused_until(unix_now_secs()).is_some();
        match self.steam.poll(paused) {
            Ok(SteamPollEvent::Started { outcome, .. })
            | Ok(SteamPollEvent::PidsChanged { outcome, .. }) => {
                let SteamPolicyOutcome::Observed { message } = outcome;
                log_line(&format!("[steam] {message}"));
            }
            Ok(SteamPollEvent::Stopped) => {
                log_line("[steam] steam.exe exited.");
            }
            Ok(SteamPollEvent::Unchanged) => {}
            Err(e) => {
                log_error(&format!("[steam] Process scan error: {e}"));
            }
        }
    }

    fn poll_processes(&mut self) {
        let now_unix = unix_now_secs();
        let budget_now = self.effective_now_unix();
        let now_inst = Instant::now();
        let delta_secs = now_inst
            .duration_since(self.last_steam_game_poll)
            .as_secs()
            .min(shared::steam_budget::MAX_STEAM_DELTA_SECS_PER_CALL);
        self.last_steam_game_poll = now_inst;

        let paused = self.paused_until(now_unix).is_some();
        let steam_reset = self.steam_budget.refresh_window(budget_now);
        if steam_reset {
            log_line("[steam-budget] 6-hour gaming window or weekend pass expired; refreshed.");
            if let Err(e) = self.save_steam_budget() {
                log_error(&format!("[steam-budget] Failed to persist refresh: {e}"));
            }
        }

        let snapshot = ProcessSnapshot::capture();

        if !self.no_steam_guard {
        match snapshot.as_ref().map(|snap| self.steam_games.poll(snap)) {
            Ok(Some(active_game)) => {
                if !paused {
                    let was_blocking = self.steam_budget.status_at(budget_now, None).blocking_active;
                    let changed = self.steam_budget.record_play_secs(delta_secs, budget_now);
                    let status = self
                        .steam_budget
                        .status_at(budget_now, Some(active_game.game_name.clone()));

                    if !was_blocking && status.blocking_active {
                        log_line(&format!(
                            "[steam-budget] Steam gaming limit reached ({} / {}, game='{}'); blocking active until unix {:?}.",
                            YoutubeBudgetStatus::format_duration_mm_ss(status.used_secs),
                            YoutubeBudgetStatus::format_duration_mm_ss(status.limit_secs),
                            active_game.game_name,
                            status.resets_at
                        ));
                    }

                    if changed
                        && (status.blocking_active
                            || self.last_steam_budget_save.elapsed() >= Duration::from_secs(6))
                    {
                        if let Err(e) = self.save_steam_budget() {
                            log_error(&format!("[steam-budget] Failed to persist budget: {e}"));
                        }
                    }

                    if status.blocking_active && !active_game.pids.is_empty() {
                        if self.enforce_steam_games {
                            for (pid, exe, err) in
                                SteamGameTracker::terminate_game_pids(&active_game.pids)
                            {
                                if let Some(msg) = err {
                                    log_error(&format!(
                                        "[steam-budget] Failed to terminate game '{}' ({exe}, pid={pid}): {msg}",
                                        active_game.game_name
                                    ));
                                } else {
                                    log_line(&format!(
                                        "[steam-budget] Terminated Steam game '{}' ({exe}, pid={pid}) — gaming limit reached.",
                                        active_game.game_name
                                    ));
                                }
                            }
                        } else {
                            log_line(&format!(
                                "[steam-budget] DRY-RUN would terminate Steam game '{}' ({:?}) — gaming limit reached.",
                                active_game.game_name, active_game.pids
                            ));
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                log_error(&format!("[steam-budget] Steam game scan error: {e}"));
            }
        }
        }

        let steam_running = self.steam.snapshot().running;
        let cef_events = self
            .steam_cef
            .poll(steam_running, paused, &self.config.blocked_url_paths);
        for ev in cef_events {
            if let Some(err) = ev.error {
                log_error(&format!(
                    "[steam-cef] Failed redirect for '{}' (rule={}, ts={}): {err}",
                    ev.target_url, ev.matched_rule, ev.timestamp
                ));
            } else {
                log_line(&format!(
                    "[steam-cef] Redirected '{}' (rule={}, ts={}) -> https://store.steampowered.com/",
                    ev.target_url, ev.matched_rule, ev.timestamp
                ));
            }
        }
        match snapshot.as_ref().map(|snap| {
            self.processes.poll(
                snap,
                paused,
                self.config.youtube_guard_enabled && !self.no_youtube_blocking,
                &self.config.blocked_processes,
                &self.config.allowed_processes,
            )
        }) {
            Ok(events) => {
                for ev in events {
                    let path_info = ev
                        .image_path
                        .as_deref()
                        .map(|p| format!(", path=\"{p}\""))
                        .unwrap_or_default();
                    if let Some(err) = ev.error {
                        log_error(&format!(
                            "[process-guard] Failed to terminate {} (pid={}, reason={}{path_info}): {err}",
                            ev.exe_name, ev.pid, ev.reason
                        ));
                    } else if ev.dry_run {
                        log_line(&format!(
                            "[process-guard] OBSERVE/DRY-RUN {} (pid={}, reason={}{path_info})",
                            ev.exe_name, ev.pid, ev.reason
                        ));
                    } else {
                        log_line(&format!(
                            "[process-guard] Terminated {} (pid={}, reason={}{path_info})",
                            ev.exe_name, ev.pid, ev.reason
                        ));
                    }
                }
            }
            Err(e) => {
                log_error(&format!("[process-guard] Process scan error: {e}"));
            }
        }

        if self.tray_sentinel.enabled() {
            let tray_running = snapshot
                .as_ref()
                .map(|snap| is_tray_process_running(snap.procs()))
                .unwrap_or(true);
            if self
                .tray_sentinel
                .evaluate_tick(tray_running, paused, now_inst, now_unix)
                == TraySentinelAction::Relaunch
            {
                let exe = self.tray_sentinel.tray_exe().to_path_buf();
                let res = launch_tray_in_active_session(&exe);
                match &res {
                    Ok(0) => log_line(
                        "[tray-sentinel] guard-tray.exe missing, no active console user session.",
                    ),
                    Ok(pid) => log_line(&format!(
                        "[tray-sentinel] Relaunched guard-tray.exe (pid={pid}) into active session."
                    )),
                    Err(e) => log_error(&format!(
                        "[tray-sentinel] Failed to relaunch guard-tray.exe: {e}"
                    )),
                }
                self.tray_sentinel.record_relaunch_result(res);
            }
        }
    }

    fn handle_request(
        &mut self,
        env: RequestEnvelope,
        youtube_snapshot: Option<&YoutubeGuardSnapshot>,
        subtitle_status: Option<SubtitleRuntimeStatus>,
    ) -> ResponseEnvelope {
        if env.version != IPC_PROTOCOL_VERSION {
            return ResponseEnvelope::new(Response::Error {
                code: "version_mismatch".to_string(),
                message: format!(
                    "expected protocol version {IPC_PROTOCOL_VERSION}, got {}",
                    env.version
                ),
            });
        }

        let response = match env.request {
            Request::Status => {
                let now = unix_now_secs();
                let budget_now = self.effective_now_unix();
                let paused_until = self.paused_until(now);
                let active_sd = self
                    .active_stand_down()
                    .map(|sd| format!("{:?} until {}", sd.mode, sd.expires_at));
                let (mode, dry_run) = self.mode_label();
                let steam_snap = self.steam.snapshot();
                let cef_snap = self.steam_cef.snapshot();
                let proc_snap = self.processes.snapshot();
                let yt_fallback = YoutubeGuardSnapshot {
                    enabled: self.config.youtube_guard_enabled,
                    ready: false,
                    status: "unavailable".to_string(),
                    checked: 0,
                    blocked: 0,
                    allowed: 0,
                    errors: 0,
                    recent_evals: Vec::new(),
                };
                let yt = youtube_snapshot.unwrap_or(&yt_fallback);

                Response::Status(ServiceStatus {
                    mode: mode.to_string(),
                    dry_run,
                    paused: paused_until.is_some(),
                    paused_until,
                    blocked_count: self.config.blocked_domains.len(),
                    blocked_domains: self.config.blocked_domains.clone(),
                    blocked_keywords: self.config.blocked_keywords.clone(),
                    blocked_url_paths: self
                        .config
                        .blocked_url_paths
                        .iter()
                        .filter(|p| !is_hidden_default_url_path(p))
                        .cloned()
                        .collect(),
                    url_policy_status: self.doh.last_url_policy_status().to_string(),
                    config_hmac_valid: self.config_hmac_valid,
                    active_stand_down: active_sd,
                    data_dir: self.data_dir.display().to_string(),
                    hosts_target: self.hosts.hosts_path().display().to_string(),
                    hosts_status: self.hosts.last_status().to_string(),
                    doh_status: self.doh.last_status().to_string(),
                    safesearch_status: self.doh.last_safesearch_status().to_string(),
                    dns_servers: self.dns.servers.clone(),
                    dns_filtering_status: self.dns.classification.clone(),
                    dns_warnings: self.dns.warnings.clone(),
                    steam_running: steam_snap.running,
                    steam_pids: steam_snap.pids,
                    steam_policy_status: steam_snap.policy_status,
                    steam_cef_port: cef_snap.port,
                    steam_cef_reachable: cef_snap.reachable,
                    steam_cef_status: cef_snap.status,
                    steam_cef_redirects: cef_snap.redirects,
                    process_enforcer_status: proc_snap.status,
                    process_terminations: proc_snap.terminations,
                    process_interval_secs: self.process_interval_secs,
                    last_terminated_process: proc_snap.last_terminated,
                    heuristic_process_alerts: proc_snap.heuristic_alerts,
                    tray_sentinel_status: self.tray_sentinel.status().to_string(),
                    last_integrity_check: self.last_integrity_check,
                    check_interval_secs: self.check_interval_secs,
                    youtube_guard_enabled: yt.enabled && !self.no_youtube_blocking,
                    youtube_guard_ready: yt.ready,
                    youtube_guard_status: if self.no_youtube_blocking {
                        "blocking disabled by install profile (Italian Subtitles AI active)"
                            .to_string()
                    } else {
                        yt.status.clone()
                    },
                    youtube_guard_checked: yt.checked,
                    youtube_guard_blocked: yt.blocked,
                    youtube_guard_allowed: yt.allowed,
                    youtube_guard_errors: yt.errors,
                    youtube_recent_evals: yt.recent_evals.clone(),
                    youtube_budget: self.youtube_budget.status_at(budget_now),
                    steam_budget: self
                        .steam_budget
                        .status_at(budget_now, self.steam_games.current_game_name()),
                    subtitle_status: subtitle_status.unwrap_or_else(|| SubtitleRuntimeStatus {
                        settings: self.subtitle_settings.clone(),
                        ..SubtitleRuntimeStatus::default()
                    }),
                })
            }
            Request::AddDomain { domain } => match normalize_domain(&domain) {
                Ok(canonical) => {
                    if !self.config.blocked_domains.contains(&canonical) {
                        self.config.blocked_domains.push(canonical.clone());
                        self.config.blocked_domains.sort();
                        if let Err(e) = self.save_config() {
                            return ResponseEnvelope::new(Response::Error {
                                code: "io_error".to_string(),
                                message: format!("failed to persist config: {e}"),
                            });
                        }
                    }
                    let paused = self.paused_until(unix_now_secs()).is_some();
                    log_line(&format!("[policy] Added domain: {canonical}"));
                    self.sync_hosts(paused);
                    Response::DomainAdded {
                        domain: canonical,
                        total_blocked: self.config.blocked_domains.len(),
                    }
                }
                Err(e) => Response::Error {
                    code: "invalid_domain".to_string(),
                    message: e.to_string(),
                },
            },
            Request::ImportDomains {
                domains,
                max_domains,
            } => {
                let cap = max_domains.unwrap_or(DEFAULT_MAX_DOMAINS).max(1);
                let mut added = 0usize;
                let mut duplicates = 0usize;
                let mut invalid = 0usize;
                let mut capped = 0usize;

                let mut set: std::collections::BTreeSet<String> =
                    self.config.blocked_domains.iter().cloned().collect();
                for raw in domains {
                    match normalize_domain(&raw) {
                        Ok(canonical) => {
                            if set.contains(&canonical) {
                                duplicates += 1;
                            } else if set.len() >= cap {
                                capped += 1;
                            } else {
                                set.insert(canonical);
                                added += 1;
                            }
                        }
                        Err(_) => invalid += 1,
                    }
                }

                if added > 0 {
                    self.config.blocked_domains = set.into_iter().collect();
                    if let Err(e) = self.save_config() {
                        return ResponseEnvelope::new(Response::Error {
                            code: "io_error".to_string(),
                            message: format!("failed to persist config: {e}"),
                        });
                    }
                    let paused = self.paused_until(unix_now_secs()).is_some();
                    log_line(&format!(
                        "[policy] Imported {added} domain(s) (dups={duplicates}, invalid={invalid}, capped={capped}; total={}).",
                        self.config.blocked_domains.len()
                    ));
                    self.sync_hosts(paused);
                }

                let warning = large_list_warning(self.config.blocked_domains.len(), cap, capped > 0);
                Response::DomainsImported {
                    added,
                    duplicates,
                    invalid,
                    capped,
                    total_blocked: self.config.blocked_domains.len(),
                    warning,
                }
            }
            Request::AddKeyword { keyword } => match normalize_keyword(&keyword) {
                Ok(canonical) => {
                    if !self.config.blocked_keywords.contains(&canonical) {
                        self.config.blocked_keywords.push(canonical.clone());
                        self.config.blocked_keywords.sort();
                        if let Err(e) = self.save_config() {
                            return ResponseEnvelope::new(Response::Error {
                                code: "io_error".to_string(),
                                message: format!("failed to persist config: {e}"),
                            });
                        }
                    }
                    log_line(&format!("[policy] Added keyword: {canonical}"));
                    Response::KeywordAdded {
                        keyword: canonical,
                        total_keywords: self.config.blocked_keywords.len(),
                    }
                }
                Err(msg) => Response::Error {
                    code: "invalid_keyword".to_string(),
                    message: msg,
                },
            },
            Request::RemoveKeyword { keyword, token } => {
                let canonical = match normalize_keyword(&keyword) {
                    Ok(k) => k,
                    Err(msg) => {
                        return ResponseEnvelope::new(Response::Error {
                            code: "invalid_keyword".to_string(),
                            message: msg,
                        });
                    }
                };
                let action = ProtectedAction::RemoveKeyword {
                    keyword: canonical.clone(),
                };
                if let Err(msg) = self.tokens.consume(&token, &action) {
                    return ResponseEnvelope::new(Response::Error {
                        code: "unauthorized".to_string(),
                        message: msg,
                    });
                }
                let before = self.config.blocked_keywords.len();
                self.config.blocked_keywords.retain(|k| k != &canonical);
                if self.config.blocked_keywords.len() != before {
                    if let Err(e) = self.save_config() {
                        return ResponseEnvelope::new(Response::Error {
                            code: "io_error".to_string(),
                            message: format!("failed to persist config: {e}"),
                        });
                    }
                }
                log_line(&format!("[policy] Removed keyword: {canonical}"));
                Response::KeywordRemoved {
                    keyword: canonical,
                    total_keywords: self.config.blocked_keywords.len(),
                }
            }
            Request::AddUrlPath { url_path } => match normalize_url_path(&url_path) {
                Ok(canonical) => {
                    if !self.config.blocked_url_paths.contains(&canonical) {
                        self.config.blocked_url_paths.push(canonical.clone());
                        self.config.blocked_url_paths.sort();
                        if let Err(e) = self.save_config() {
                            return ResponseEnvelope::new(Response::Error {
                                code: "io_error".to_string(),
                                message: format!("failed to persist config: {e}"),
                            });
                        }
                    }
                    let paused = self.paused_until(unix_now_secs()).is_some();
                    log_line(&format!("[policy] Added URL path block: {canonical}"));
                    self.sync_doh(paused);
                    Response::UrlPathAdded {
                        url_path: canonical,
                        total_url_paths: self
                            .config
                            .blocked_url_paths
                            .iter()
                            .filter(|p| !is_hidden_default_url_path(p))
                            .count(),
                    }
                }
                Err(msg) => Response::Error {
                    code: "invalid_url_path".to_string(),
                    message: msg,
                },
            },
            Request::RemoveUrlPath { url_path, token } => {
                let canonical = match normalize_url_path(&url_path) {
                    Ok(p) => p,
                    Err(msg) => {
                        return ResponseEnvelope::new(Response::Error {
                            code: "invalid_url_path".to_string(),
                            message: msg,
                        });
                    }
                };
                let action = ProtectedAction::RemoveUrlPath {
                    url_path: canonical.clone(),
                };
                if let Err(msg) = self.tokens.consume(&token, &action) {
                    return ResponseEnvelope::new(Response::Error {
                        code: "unauthorized".to_string(),
                        message: msg,
                    });
                }
                let before = self.config.blocked_url_paths.len();
                self.config.blocked_url_paths.retain(|p| p != &canonical);
                if self.config.blocked_url_paths.len() != before {
                    if let Err(e) = self.save_config() {
                        return ResponseEnvelope::new(Response::Error {
                            code: "io_error".to_string(),
                            message: format!("failed to persist config: {e}"),
                        });
                    }
                }
                let paused = self.paused_until(unix_now_secs()).is_some();
                log_line(&format!("[policy] Removed URL path block: {canonical}"));
                self.sync_doh(paused);
                Response::UrlPathRemoved {
                    url_path: canonical,
                    total_url_paths: self
                        .config
                        .blocked_url_paths
                        .iter()
                        .filter(|p| !is_hidden_default_url_path(p))
                        .count(),
                }
            }
            Request::RequestChallenge { .. } | Request::VerifyChallenge { .. } => Response::Error {
                code: "legacy_challenge_disabled".to_string(),
                message: "single-step v1 challenges are disabled; use StartChallengeSession / AdvanceChallengeStep".to_string(),
            },
            Request::StartChallengeSession { action } => {
                let normalized_action = match action {
                    ProtectedAction::RemoveDomain { domain } => match normalize_domain(&domain) {
                        Ok(d) => ProtectedAction::RemoveDomain { domain: d },
                        Err(e) => {
                            return ResponseEnvelope::new(Response::Error {
                                code: "invalid_domain".to_string(),
                                message: e.to_string(),
                            });
                        }
                    },
                    ProtectedAction::RemoveKeyword { keyword } => match normalize_keyword(&keyword) {
                        Ok(k) => ProtectedAction::RemoveKeyword { keyword: k },
                        Err(msg) => {
                            return ResponseEnvelope::new(Response::Error {
                                code: "invalid_keyword".to_string(),
                                message: msg,
                            });
                        }
                    },
                    ProtectedAction::RemoveUrlPath { url_path } => {
                        match normalize_url_path(&url_path) {
                            Ok(p) => ProtectedAction::RemoveUrlPath { url_path: p },
                            Err(msg) => {
                                return ResponseEnvelope::new(Response::Error {
                                    code: "invalid_url_path".to_string(),
                                    message: msg,
                                });
                            }
                        }
                    }
                    ProtectedAction::Pause { minutes } => {
                        if minutes == 0 || minutes > MAX_PAUSE_MINUTES {
                            return ResponseEnvelope::new(Response::Error {
                                code: "invalid_duration".to_string(),
                                message: format!("minutes must be between 1 and {MAX_PAUSE_MINUTES}"),
                            });
                        }
                        ProtectedAction::Pause { minutes }
                    }
                    ProtectedAction::Uninstall => ProtectedAction::Uninstall,
                    ProtectedAction::QuitTray => ProtectedAction::QuitTray,
                    ProtectedAction::DisableYoutubeGuard => ProtectedAction::DisableYoutubeGuard,
                };
                match self.quote_challenges.start_session(normalized_action) {
                    Ok(view) => {
                        log_line(&format!(
                            "[challenge] Started session {} ({} quotes, {} words, bumped={})",
                            view.session_id,
                            view.total_quotes,
                            view.total_words,
                            view.pause_bumped_to_five
                        ));
                        Response::ChallengeSessionUpdate(view)
                    }
                    Err(msg) => Response::Error {
                        code: "challenge_error".to_string(),
                        message: msg,
                    },
                }
            }
            Request::AdvanceChallengeStep {
                session_id,
                submission,
            } => match self
                .quote_challenges
                .advance(&session_id, submission, &self.key)
            {
                Ok(AdvanceOutcome::InProgress(view)) => Response::ChallengeSessionUpdate(view),
                Ok(AdvanceOutcome::Completed {
                    action,
                    completed_quote_ids,
                }) => {
                    self.save_quote_history();
                    if matches!(action, ProtectedAction::QuitTray) {
                        self.tray_sentinel.authorize_quit(unix_now_secs());
                    }
                    log_line(&format!(
                        "[challenge] Session completed ({} quotes: {}); issuing token for {}",
                        completed_quote_ids.len(),
                        completed_quote_ids.join(", "),
                        action.description()
                    ));
                    let token = self.tokens.issue(action);
                    Response::TokenIssued(token)
                }
                Err(msg) => Response::Error {
                    code: "challenge_failed".to_string(),
                    message: msg,
                },
            },
            Request::RemoveDomain { domain, token } => {
                let canonical = match normalize_domain(&domain) {
                    Ok(d) => d,
                    Err(e) => {
                        return ResponseEnvelope::new(Response::Error {
                            code: "invalid_domain".to_string(),
                            message: e.to_string(),
                        });
                    }
                };
                let action = ProtectedAction::RemoveDomain {
                    domain: canonical.clone(),
                };
                if let Err(msg) = self.tokens.consume(&token, &action) {
                    return ResponseEnvelope::new(Response::Error {
                        code: "unauthorized".to_string(),
                        message: msg,
                    });
                }
                let before = self.config.blocked_domains.len();
                self.config.blocked_domains.retain(|d| d != &canonical);
                if self.config.blocked_domains.len() != before {
                    if let Err(e) = self.save_config() {
                        return ResponseEnvelope::new(Response::Error {
                            code: "io_error".to_string(),
                            message: format!("failed to persist config: {e}"),
                        });
                    }
                }
                let paused = self.paused_until(unix_now_secs()).is_some();
                log_line(&format!("[policy] Removed domain: {canonical}"));
                self.sync_hosts(paused);
                Response::DomainRemoved {
                    domain: canonical,
                    total_blocked: self.config.blocked_domains.len(),
                }
            }
            Request::Pause { minutes, token } => {
                if minutes == 0 || minutes > MAX_PAUSE_MINUTES {
                    return ResponseEnvelope::new(Response::Error {
                        code: "invalid_duration".to_string(),
                        message: format!("minutes must be between 1 and {MAX_PAUSE_MINUTES}"),
                    });
                }
                let action = ProtectedAction::Pause { minutes };
                if let Err(msg) = self.tokens.consume(&token, &action) {
                    return ResponseEnvelope::new(Response::Error {
                        code: "unauthorized".to_string(),
                        message: msg,
                    });
                }
                let ttl_secs = u64::from(minutes) * 60;
                let sd = match self.write_stand_down(
                    StandDownMode::Pause,
                    ttl_secs,
                    &format!("authorized pause for {minutes} minute(s)"),
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        return ResponseEnvelope::new(Response::Error {
                            code: "io_error".to_string(),
                            message: format!("failed to persist signed stand-down state: {e}"),
                        });
                    }
                };
                self.config.paused_until = Some(sd.expires_at);
                if let Err(e) = self.save_config() {
                    return ResponseEnvelope::new(Response::Error {
                        code: "io_error".to_string(),
                        message: format!("failed to persist config: {e}"),
                    });
                }
                log_line(&format!(
                    "[policy] Paused for {minutes} minute(s); signed stand-down written to {}",
                    self.stand_down_path().display()
                ));
                self.sync_hosts(true);
                self.sync_doh(true);
                Response::Paused {
                    paused_until: sd.expires_at,
                    stand_down_file: self.stand_down_path().display().to_string(),
                }
            }
            Request::UninstallToken { token } => {
                let action = ProtectedAction::Uninstall;
                if let Err(msg) = self.tokens.consume(&token, &action) {
                    return ResponseEnvelope::new(Response::Error {
                        code: "unauthorized".to_string(),
                        message: msg,
                    });
                }
                let sd = match self.write_stand_down(
                    StandDownMode::Uninstall,
                    UNINSTALL_STAND_DOWN_TTL_SECS,
                    "authorized uninstall stand-down",
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        return ResponseEnvelope::new(Response::Error {
                            code: "io_error".to_string(),
                            message: format!("failed to persist signed stand-down state: {e}"),
                        });
                    }
                };
                log_line(&format!(
                    "[policy] Uninstall stand-down authorized (nonce={}); written to {}",
                    sd.nonce,
                    self.stand_down_path().display()
                ));
                Response::UninstallAuthorized {
                    stand_down_file: self.stand_down_path().display().to_string(),
                    expires_at: sd.expires_at,
                    nonce: sd.nonce,
                }
            }
            Request::SetYoutubeGuardEnabled { enabled, token } => {
                if !enabled {
                    let Some(tok) = token else {
                        return ResponseEnvelope::new(Response::Error {
                            code: "unauthorized".to_string(),
                            message: "disabling YouTube AI Guard requires a challenge unlock token"
                                .to_string(),
                        });
                    };
                    if let Err(msg) = self
                        .tokens
                        .consume(&tok, &ProtectedAction::DisableYoutubeGuard)
                    {
                        return ResponseEnvelope::new(Response::Error {
                            code: "unauthorized".to_string(),
                            message: msg,
                        });
                    }
                }
                self.config.youtube_guard_enabled = enabled;
                if let Err(e) = self.save_config() {
                    return ResponseEnvelope::new(Response::Error {
                        code: "io_error".to_string(),
                        message: format!("failed to persist config: {e}"),
                    });
                }
                let paused = self.paused_until(unix_now_secs()).is_some();
                self.sync_hosts(paused);
                log_line(&format!(
                    "[youtube-ai] YouTube AI Guard set to enabled={enabled}."
                ));
                Response::YoutubeGuardUpdated { enabled }
            }
            Request::RecordYoutubeWatchTime {
                elapsed_secs,
                video_id,
            } => {
                let paused_now = unix_now_secs();
                let now = self.effective_now_unix();
                let paused = self.paused_until(paused_now).is_some();
                let reset = self.youtube_budget.refresh_window(now);
                if reset {
                    log_line("[youtube-budget] 6-hour watch window expired; counter reset to 0s.");
                }
                if paused || !self.config.youtube_guard_enabled {
                    if reset {
                        if let Err(e) = self.save_youtube_budget() {
                            log_error(&format!(
                                "[youtube-budget] Failed to persist window reset: {e}"
                            ));
                        }
                    }
                    return ResponseEnvelope::new(Response::YoutubeBudget(
                        self.youtube_budget.status_at(now),
                    ));
                }

                let was_blocking = self.youtube_budget.status_at(now).blocking_active;
                let changed = self.youtube_budget.record_watch_secs(elapsed_secs, now) || reset;
                let status = self.youtube_budget.status_at(now);
                if !was_blocking && status.blocking_active {
                    log_line(&format!(
                        "[youtube-budget] Unproductive YouTube limit reached ({} / {}, video={video_id:?}); blocking active until unix {:?}.",
                        YoutubeBudgetStatus::format_duration_mm_ss(status.used_secs),
                        YoutubeBudgetStatus::format_duration_mm_ss(status.limit_secs),
                        status.resets_at
                    ));
                }
                if changed {
                    if let Err(e) = self.save_youtube_budget() {
                        log_error(&format!(
                            "[youtube-budget] Failed to persist watch budget: {e}"
                        ));
                    }
                }
                Response::YoutubeBudget(status)
            }
            Request::ActivateYoutubeOverride { video_id } => {
                let now = self.effective_now_unix();
                match self.youtube_budget.activate_override(&video_id, now) {
                    Ok(budget) => {
                        if let Err(e) = self.save_youtube_budget() {
                            log_error(&format!(
                                "[youtube-budget] Failed to persist override: {e}"
                            ));
                        }
                        let msg = format!(
                            "YouTube 1-video override enabled for '{video_id}'. Next override in 4 days."
                        );
                        log_line(&format!("[youtube-budget] {msg}"));
                        Response::YoutubeOverrideActivated {
                            budget,
                            message: msg,
                        }
                    }
                    Err(msg) => Response::Error {
                        code: "override_rejected".to_string(),
                        message: msg,
                    },
                }
            }
            Request::GetSubtitleStatus => Response::SubtitleStatus(
                subtitle_status.unwrap_or_else(|| SubtitleRuntimeStatus {
                    settings: self.subtitle_settings.clone(),
                    ..SubtitleRuntimeStatus::default()
                }),
            ),
            Request::UpdateSubtitleSettings { mut settings } => {
                settings.normalize();
                self.subtitle_settings = settings.clone();
                if let Err(e) = self.save_subtitle_settings() {
                    return ResponseEnvelope::new(Response::Error {
                        code: "io_error".to_string(),
                        message: format!("failed to persist subtitle settings: {e}"),
                    });
                }
                log_line(&format!(
                    "[subtitles] Updated settings (enabled={}, offset={}ms, seed={}, preset={:?}).",
                    self.subtitle_settings.enabled,
                    self.subtitle_settings.timing_offset_ms,
                    self.subtitle_settings.session_seed,
                    self.subtitle_settings.preset
                ));
                Response::SubtitleSettingsUpdated {
                    settings: self.subtitle_settings.clone(),
                }
            }
            Request::ReshuffleSubtitleSeed => {
                let next_seed = generate_nonce_hex()
                    .ok()
                    .and_then(|h| u64::from_str_radix(&h[..16], 16).ok())
                    .map(|v| v & MAX_SESSION_SEED)
                    .filter(|&v| v != 0 && v != self.subtitle_settings.session_seed)
                    .unwrap_or_else(|| self.subtitle_settings.session_seed.wrapping_add(1).max(1));
                self.subtitle_settings.session_seed = next_seed;
                if let Err(e) = self.save_subtitle_settings() {
                    return ResponseEnvelope::new(Response::Error {
                        code: "io_error".to_string(),
                        message: format!("failed to persist reshuffled subtitle seed: {e}"),
                    });
                }
                log_line(&format!("[subtitles] Reshuffled word seed to {next_seed}."));
                Response::SubtitleSettingsUpdated {
                    settings: self.subtitle_settings.clone(),
                }
            }
            Request::ExtensionHeartbeat { .. }
            | Request::CheckItalianVideo { .. }
            | Request::GlossItalianSentences { .. }
            | Request::GlossWordInContext { .. } => Response::Error {
                code: "internal_error".to_string(),
                message: "Subtitle runtime requests must be handled outside GuardState lock"
                    .to_string(),
            },
            Request::ActivateSteamOverride => Response::Error {
                code: "internal_error".to_string(),
                message: "ActivateSteamOverride must be handled outside GuardState lock"
                    .to_string(),
            },
            Request::EvaluateYoutubeVideo { .. } => Response::Error {
                code: "internal_error".to_string(),
                message: "EvaluateYoutubeVideo must be handled outside GuardState lock".to_string(),
            },
        };

        ResponseEnvelope::new(response)
    }
}

enum ConfigCheck {
    Valid(BlocklistConfig),
    RestoredFromBackup(BlocklistConfig),
    Invalid(String),
}

fn load_quote_history(path: &Path, key: &[u8]) -> RecentQuoteHistory {
    let Ok(raw) = fs::read_to_string(path) else {
        return RecentQuoteHistory::default();
    };
    let Ok(env) = serde_json::from_str::<SignedEnvelope>(&raw) else {
        return RecentQuoteHistory::default();
    };
    env.open::<RecentQuoteHistory>(key).unwrap_or_default()
}

/// Reads lightweight SHA-256 manifest JSON only (never loads audio files in service).
fn load_audio_manifest() -> AudioManifest {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("challenges").join("audio_manifest.json"));
            if let Some(p1) = dir.parent() {
                candidates.push(p1.join("challenges").join("audio_manifest.json"));
                if let Some(p2) = p1.parent() {
                    candidates.push(p2.join("challenges").join("audio_manifest.json"));
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("challenges").join("audio_manifest.json"));
    }
    for path in candidates {
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(manifest) = AudioManifest::from_json(&raw) {
                return manifest;
            }
        }
    }
    AudioManifest::default()
}

fn read_signed_config(path: &Path, key: &[u8]) -> Result<BlocklistConfig, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read failed: {e}"))?;
    let env: SignedEnvelope =
        serde_json::from_str(&raw).map_err(|e| format!("invalid envelope JSON: {e}"))?;
    env.open(key).map_err(|e| format!("HMAC failed: {e}"))
}

fn verify_or_restore_config(config_path: &Path, backup_path: &Path, key: &[u8]) -> ConfigCheck {
    match read_signed_config(config_path, key) {
        Ok(cfg) => ConfigCheck::Valid(cfg),
        Err(primary_err) => match read_signed_config(backup_path, key) {
            Ok(backup_cfg) => {
                if let Ok(backup_raw) = fs::read(backup_path) {
                    let _ = write_atomic(config_path, &backup_raw);
                }
                ConfigCheck::RestoredFromBackup(backup_cfg)
            }
            Err(backup_err) => ConfigCheck::Invalid(format!(
                "primary ({primary_err}); backup ({backup_err})"
            )),
        },
    }
}

fn load_config_with_backup(
    path: &Path,
    backup_path: &Path,
    key: &[u8],
) -> io::Result<(BlocklistConfig, bool)> {
    if !path.exists() && !backup_path.exists() {
        let cfg = BlocklistConfig::default();
        let envelope = SignedEnvelope::seal(key, &cfg)?;
        let json = serde_json::to_string_pretty(&envelope)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let bytes = json.as_bytes();
        write_atomic(path, bytes)?;
        write_atomic(backup_path, bytes)?;
        return Ok((cfg, true));
    }

    match verify_or_restore_config(path, backup_path, key) {
        ConfigCheck::Valid(cfg) => {
            if !backup_path.exists() {
                if let Ok(raw) = fs::read(path) {
                    let _ = write_atomic(backup_path, &raw);
                }
            }
            Ok((cfg, true))
        }
        ConfigCheck::RestoredFromBackup(cfg) => {
            log_line("[integrity] Restored blocklist.json from HMAC-verified backup on startup.");
            Ok((cfg, true))
        }
        ConfigCheck::Invalid(msg) => {
            log_error(&format!(
                "[warning] Config HMAC verification failed ({msg}); starting with default config."
            ));
            Ok((BlocklistConfig::default(), false))
        }
    }
}

fn read_signed_youtube_budget(path: &Path, key: &[u8]) -> Result<YoutubeWatchBudget, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read failed: {e}"))?;
    let env: SignedEnvelope =
        serde_json::from_str(&raw).map_err(|e| format!("invalid envelope JSON: {e}"))?;
    env.open(key).map_err(|e| format!("HMAC failed: {e}"))
}

fn save_youtube_budget_files(
    path: &Path,
    backup_path: &Path,
    key: &[u8],
    budget: &YoutubeWatchBudget,
) -> io::Result<()> {
    let envelope = SignedEnvelope::seal(key, budget)?;
    let json = serde_json::to_string_pretty(&envelope)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let bytes = json.as_bytes();
    write_atomic(path, bytes)?;
    write_atomic(backup_path, bytes)?;
    Ok(())
}

enum BudgetCheck {
    Valid(YoutubeWatchBudget),
    RestoredFromBackup(YoutubeWatchBudget),
    Invalid(String),
}

fn verify_or_restore_youtube_budget(
    path: &Path,
    backup_path: &Path,
    key: &[u8],
) -> BudgetCheck {
    match read_signed_youtube_budget(path, key) {
        Ok(b) => BudgetCheck::Valid(b),
        Err(primary_err) => match read_signed_youtube_budget(backup_path, key) {
            Ok(backup_b) => {
                if let Ok(backup_raw) = fs::read(backup_path) {
                    let _ = write_atomic(path, &backup_raw);
                }
                BudgetCheck::RestoredFromBackup(backup_b)
            }
            Err(backup_err) => BudgetCheck::Invalid(format!(
                "primary ({primary_err}); backup ({backup_err})"
            )),
        },
    }
}

fn load_youtube_budget_with_backup(
    path: &Path,
    backup_path: &Path,
    key: &[u8],
) -> io::Result<YoutubeWatchBudget> {
    if !path.exists() && !backup_path.exists() {
        let mut budget = YoutubeWatchBudget::default();
        budget.updated_at = unix_now_secs();
        save_youtube_budget_files(path, backup_path, key, &budget)?;
        return Ok(budget);
    }

    match verify_or_restore_youtube_budget(path, backup_path, key) {
        BudgetCheck::Valid(b) => {
            if !backup_path.exists() {
                if let Ok(raw) = fs::read(path) {
                    let _ = write_atomic(backup_path, &raw);
                }
            }
            Ok(b)
        }
        BudgetCheck::RestoredFromBackup(b) => {
            log_line(
                "[youtube-budget] Restored youtube_budget.json from HMAC-verified backup on startup.",
            );
            Ok(b)
        }
        BudgetCheck::Invalid(msg) => {
            log_error(&format!(
                "[youtube-budget] HMAC verification failed ({msg}); starting with fresh 0s budget."
            ));
            Ok(YoutubeWatchBudget::default())
        }
    }
}

fn read_signed_steam_budget(path: &Path, key: &[u8]) -> Result<SteamWatchBudget, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read failed: {e}"))?;
    let env: SignedEnvelope =
        serde_json::from_str(&raw).map_err(|e| format!("invalid envelope JSON: {e}"))?;
    env.open(key).map_err(|e| format!("HMAC failed: {e}"))
}

fn save_steam_budget_files(
    path: &Path,
    backup_path: &Path,
    key: &[u8],
    budget: &SteamWatchBudget,
) -> io::Result<()> {
    let envelope = SignedEnvelope::seal(key, budget)?;
    let json = serde_json::to_string_pretty(&envelope)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let bytes = json.as_bytes();
    write_atomic(path, bytes)?;
    write_atomic(backup_path, bytes)?;
    Ok(())
}

enum SteamBudgetCheck {
    Valid(SteamWatchBudget),
    RestoredFromBackup(SteamWatchBudget),
    Invalid(String),
}

fn verify_or_restore_steam_budget(
    path: &Path,
    backup_path: &Path,
    key: &[u8],
) -> SteamBudgetCheck {
    match read_signed_steam_budget(path, key) {
        Ok(b) => SteamBudgetCheck::Valid(b),
        Err(primary_err) => match read_signed_steam_budget(backup_path, key) {
            Ok(backup_b) => {
                if let Ok(backup_raw) = fs::read(backup_path) {
                    let _ = write_atomic(path, &backup_raw);
                }
                SteamBudgetCheck::RestoredFromBackup(backup_b)
            }
            Err(backup_err) => SteamBudgetCheck::Invalid(format!(
                "primary ({primary_err}); backup ({backup_err})"
            )),
        },
    }
}

fn load_steam_budget_with_backup(
    path: &Path,
    backup_path: &Path,
    key: &[u8],
) -> io::Result<SteamWatchBudget> {
    if !path.exists() && !backup_path.exists() {
        let mut budget = SteamWatchBudget::default();
        budget.updated_at = unix_now_secs();
        save_steam_budget_files(path, backup_path, key, &budget)?;
        return Ok(budget);
    }

    match verify_or_restore_steam_budget(path, backup_path, key) {
        SteamBudgetCheck::Valid(b) => {
            if !backup_path.exists() {
                if let Ok(raw) = fs::read(path) {
                    let _ = write_atomic(backup_path, &raw);
                }
            }
            Ok(b)
        }
        SteamBudgetCheck::RestoredFromBackup(b) => {
            log_line(
                "[steam-budget] Restored steam_budget.json from HMAC-verified backup on startup.",
            );
            Ok(b)
        }
        SteamBudgetCheck::Invalid(msg) => {
            log_error(&format!(
                "[steam-budget] HMAC verification failed ({msg}); starting with fresh 0s budget."
            ));
            Ok(SteamWatchBudget::default())
        }
    }
}

fn save_subtitle_settings_files(
    path: &Path,
    backup_path: &Path,
    key: &[u8],
    settings: &SubtitleSettings,
) -> io::Result<()> {
    let envelope = SignedEnvelope::seal(key, settings)?;
    let json = serde_json::to_string_pretty(&envelope)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let bytes = json.as_bytes();
    write_atomic(path, bytes)?;
    write_atomic(backup_path, bytes)?;
    Ok(())
}

fn read_signed_subtitle_settings(path: &Path, key: &[u8]) -> Result<SubtitleSettings, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read failed: {e}"))?;
    let env: SignedEnvelope =
        serde_json::from_str(&raw).map_err(|e| format!("invalid envelope JSON: {e}"))?;
    env.open(key).map_err(|e| format!("HMAC failed: {e}"))
}

fn load_subtitle_settings_with_backup(
    path: &Path,
    backup_path: &Path,
    key: &[u8],
) -> io::Result<SubtitleSettings> {
    if !path.exists() && !backup_path.exists() {
        let mut settings = SubtitleSettings::default();
        settings.updated_at = unix_now_secs();
        save_subtitle_settings_files(path, backup_path, key, &settings)?;
        return Ok(settings);
    }
    match read_signed_subtitle_settings(path, key) {
        Ok(s) => {
            if !backup_path.exists() {
                if let Ok(raw) = fs::read(path) {
                    let _ = write_atomic(backup_path, &raw);
                }
            }
            Ok(s)
        }
        Err(primary_err) => match read_signed_subtitle_settings(backup_path, key) {
            Ok(b) => {
                if let Ok(raw) = fs::read(backup_path) {
                    let _ = write_atomic(path, &raw);
                }
                log_line("[subtitles] Restored subtitle_settings.json from HMAC-verified backup.");
                Ok(b)
            }
            Err(backup_err) => {
                log_error(&format!(
                    "[subtitles] HMAC verification failed (primary={primary_err}; backup={backup_err}); using defaults."
                ));
                Ok(SubtitleSettings::default())
            }
        },
    }
}

fn spawn_background_loop(
    state: Arc<Mutex<GuardState>>,
    check_interval: Duration,
    steam_interval: Duration,
    process_interval: Duration,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        // Sleeps until the next job is due; run_runtime unparks this thread on shutdown.
        const MIN_WAIT: Duration = Duration::from_millis(250);
        let mut next_check = Instant::now() + check_interval;
        let mut next_steam = Instant::now() + steam_interval;
        let mut next_process = Instant::now() + process_interval;

        while !STOP_FLAG.load(Ordering::SeqCst) {
            let next_due = next_check.min(next_steam).min(next_process);
            thread::park_timeout(
                next_due
                    .saturating_duration_since(Instant::now())
                    .max(MIN_WAIT),
            );
            if STOP_FLAG.load(Ordering::SeqCst) {
                break;
            }

            let now = Instant::now();
            let do_check = now >= next_check;
            let do_steam = now >= next_steam;
            let do_process = now >= next_process;
            if !do_check && !do_steam && !do_process {
                continue;
            }

            // Spawns ipconfig: run it before taking the lock so status requests never wait for it.
            let dns = do_check.then(detect_active_dns);

            if let Ok(mut guard) = state.lock() {
                if do_check {
                    guard.run_integrity_check();
                    if let Some(dns) = dns {
                        guard.dns = dns;
                    }
                    next_check = now + check_interval;
                }
                if do_steam {
                    guard.poll_steam();
                    next_steam = now + steam_interval;
                }
                if do_process {
                    guard.poll_processes();
                    next_process = now + process_interval;
                }
            }
        }
    })
}

fn run_runtime(cfg: &ServiceConfig) -> io::Result<()> {
    STOP_FLAG.store(false, Ordering::SeqCst);
    let _ = ACTIVE_PIPE.set(Mutex::new(cfg.pipe_name.clone()));

    let mut initial_state = GuardState::new(cfg)?;
    initial_state.run_integrity_check();
    initial_state.dns = detect_active_dns();
    initial_state.poll_steam();
    initial_state.poll_processes();

    let (mode, dry_run) = initial_state.mode_label();
    let domain_count = initial_state.config.blocked_domains.len();
    let hmac_ok = initial_state.config_hmac_valid;
    let hosts_target = initial_state.hosts.hosts_path().display().to_string();
    let hosts_status = initial_state.hosts.last_status().to_string();
    let doh_status = initial_state.doh.last_status().to_string();
    let steam_snap = initial_state.steam.snapshot();
    let proc_snap = initial_state.processes.snapshot();

    log_line(&format!("Desktop Guardian service ({mode})"));
    log_line(&format!("  Pipe:            {}", cfg.pipe_name));
    log_line(&format!("  Data dir:        {}", cfg.data_dir.display()));
    log_line(&format!("  Domains:         {domain_count}"));
    log_line(&format!("  HMAC OK:         {hmac_ok}"));
    log_line(&format!("  Hosts target:    {hosts_target}"));
    log_line(&format!("  Hosts status:    {hosts_status}"));
    log_line(&format!("  DoH status:      {doh_status}"));
    log_line(&format!(
        "  Steam watcher:   running={} ({})",
        steam_snap.running, steam_snap.policy_status
    ));
    log_line(&format!("  Process guard:   {}", proc_snap.status));
    log_line(&format!(
        "  Intervals:       integrity={}s, steam={}s, process={}s",
        cfg.check_interval_secs, cfg.steam_interval_secs, cfg.process_interval_secs
    ));
    if dry_run {
        log_line("  Note:            Dry-run mode — real hosts file and HKLM policies are NOT modified.");
    }

    let net_anchor = Arc::clone(&initial_state.net_clock_anchor);
    let clock_handle = thread::Builder::new()
        .name("net-clock-anchor".to_string())
        .spawn(move || {
            let mut next_poll = Instant::now();
            while !STOP_FLAG.load(Ordering::SeqCst) {
                if Instant::now() >= next_poll {
                    let info = net_time::current_local_clock_internet_first();
                    if info.from_internet {
                        if let Ok(mut guard) = net_anchor.lock() {
                            *guard = Some((info.unix_utc, Instant::now()));
                        }
                    }
                    next_poll = Instant::now() + Duration::from_secs(NET_CLOCK_REFRESH_SECS);
                }
                thread::park_timeout(
                    next_poll
                        .saturating_duration_since(Instant::now())
                        .max(Duration::from_millis(250)),
                );
            }
        })
        .ok();

    let state = Arc::new(Mutex::new(initial_state));
    let youtube_engine = YoutubeGuardEngine::spawn_init(
        !cfg.no_youtube_guard,
        cfg.catguard_bundle.clone(),
        cfg.onnxruntime_dll.clone(),
        cfg.data_dir.clone(),
        Arc::new(|msg| log_line(msg)),
    );
    let subtitle_engine = Arc::new(SubtitleEngine::open(
        cfg.subtitle_lexicon.as_deref(),
        &cfg.data_dir,
    ));
    {
        let st = subtitle_engine.runtime_status(SubtitleSettings::default(), false);
        log_line(&format!(
            "[subtitles] Engine initialized (lexicon_loaded={}, lemmas={}, forms={}).",
            st.lexicon_loaded, st.lexicon_lemmas, st.lexicon_forms
        ));
    }
    let bg_handle = spawn_background_loop(
        Arc::clone(&state),
        Duration::from_secs(cfg.check_interval_secs),
        Duration::from_secs(cfg.steam_interval_secs),
        Duration::from_secs(cfg.process_interval_secs),
    );

    let pipe_state = Arc::clone(&state);
    let pipe_yt = Arc::clone(&youtube_engine);
    let pipe_sub = Arc::clone(&subtitle_engine);
    let pipe_result = run_pipe_server(&cfg.pipe_name, &STOP_FLAG, move |req| {
        if let Request::ExtensionHeartbeat { browser, video_id, extension_version } = &req.request {
            if req.version != IPC_PROTOCOL_VERSION {
                return ResponseEnvelope::new(Response::Error {
                    code: "version_mismatch".to_string(),
                    message: format!(
                        "expected protocol version {IPC_PROTOCOL_VERSION}, got {}",
                        req.version
                    ),
                });
            }
            pipe_sub.record_heartbeat(
                browser.as_deref(),
                video_id.as_deref(),
                extension_version.as_deref(),
            );
            let settings = match pipe_state.lock() {
                Ok(g) => g.subtitle_settings.clone(),
                Err(_) => SubtitleSettings::default(),
            };
            return ResponseEnvelope::new(Response::ExtensionHeartbeatAck { settings });
        }

        if let Request::CheckItalianVideo {
            video_id,
            caption_tracks,
            sample_text,
            browser,
        } = &req.request
        {
            if req.version != IPC_PROTOCOL_VERSION {
                return ResponseEnvelope::new(Response::Error {
                    code: "version_mismatch".to_string(),
                    message: format!(
                        "expected protocol version {IPC_PROTOCOL_VERSION}, got {}",
                        req.version
                    ),
                });
            }
            let (settings, paused) = match pipe_state.lock() {
                Ok(g) => (
                    g.subtitle_settings.clone(),
                    g.paused_until(unix_now_secs()).is_some(),
                ),
                Err(_) => {
                    return ResponseEnvelope::new(Response::Error {
                        code: "internal_error".to_string(),
                        message: "service state lock poisoned".to_string(),
                    });
                }
            };
            let result = pipe_sub.check_italian_video(
                video_id,
                caption_tracks,
                sample_text.as_deref(),
                browser.as_deref(),
                &settings,
                paused,
                &pipe_yt,
            );
            return ResponseEnvelope::new(Response::ItalianVideoCheck(result));
        }

        if let Request::GlossItalianSentences {
            video_id,
            sentences,
            context_prefix,
            context_suffix,
            session_seed_override,
            prefer_content_words_override,
            include_full_english,
        } = &req.request
        {
            if req.version != IPC_PROTOCOL_VERSION {
                return ResponseEnvelope::new(Response::Error {
                    code: "version_mismatch".to_string(),
                    message: format!(
                        "expected protocol version {IPC_PROTOCOL_VERSION}, got {}",
                        req.version
                    ),
                });
            }
            let settings = match pipe_state.lock() {
                Ok(g) => g.subtitle_settings.clone(),
                Err(_) => {
                    return ResponseEnvelope::new(Response::Error {
                        code: "internal_error".to_string(),
                        message: "service state lock poisoned".to_string(),
                    });
                }
            };
            let yt_for_tr = Arc::clone(&pipe_yt);
            let translator: Option<ContextualTranslator> = yt_for_tr.is_opus_mt_available().then(
                || -> ContextualTranslator {
                    Arc::new(move |sentence: &str| yt_for_tr.translate_it_to_en(sentence))
                },
            );
            let seed = session_seed_override.unwrap_or(settings.session_seed);
            let glossed = pipe_sub.gloss_sentences(
                video_id,
                sentences,
                context_prefix,
                context_suffix,
                &settings,
                *session_seed_override,
                *prefer_content_words_override,
                *include_full_english,
                translator.as_ref(),
            );
            return ResponseEnvelope::new(Response::ItalianSentencesGlossed {
                video_id: video_id.clone(),
                session_seed: seed,
                sentences: glossed,
            });
        }

        if let Request::GlossWordInContext {
            video_id: _,
            sentence_index: _,
            sentence_text,
            char_start,
            char_end,
            context_before,
            context_after,
        } = &req.request
        {
            if req.version != IPC_PROTOCOL_VERSION {
                return ResponseEnvelope::new(Response::Error {
                    code: "version_mismatch".to_string(),
                    message: format!(
                        "expected protocol version {IPC_PROTOCOL_VERSION}, got {}",
                        req.version
                    ),
                });
            }
            let use_ctx_ai = pipe_state
                .lock()
                .map(|g| g.subtitle_settings.contextual_ai_translation)
                .unwrap_or(true);
            let yt_for_tr = Arc::clone(&pipe_yt);
            let translator: Option<ContextualTranslator> = yt_for_tr.is_opus_mt_available().then(
                || -> ContextualTranslator {
                    Arc::new(move |sentence: &str| yt_for_tr.translate_it_to_en(sentence))
                },
            );
            return match pipe_sub.gloss_clicked_word(
                sentence_text,
                *char_start,
                *char_end,
                context_before,
                context_after,
                use_ctx_ai,
                translator.as_ref(),
            ) {
                Ok(span) => ResponseEnvelope::new(Response::WordGlossed(span)),
                Err(msg) => ResponseEnvelope::new(Response::Error {
                    code: "gloss_failed".to_string(),
                    message: msg,
                }),
            };
        }

        if let Request::EvaluateYoutubeVideo { video_id } = &req.request {
            if req.version != IPC_PROTOCOL_VERSION {
                return ResponseEnvelope::new(Response::Error {
                    code: "version_mismatch".to_string(),
                    message: format!(
                        "expected protocol version {IPC_PROTOCOL_VERSION}, got {}",
                        req.version
                    ),
                });
            }
            // Check pause/toggle briefly then RELEASE GuardState lock before network/ONNX inference.
            let allowed_skip = match pipe_state.lock() {
                Ok(guard) => {
                    let paused = guard.paused_until(unix_now_secs()).is_some();
                    if paused {
                        Some("paused")
                    } else if guard.no_youtube_blocking {
                        Some("disabled_by_profile")
                    } else if !guard.config.youtube_guard_enabled {
                        Some("disabled")
                    } else {
                        None
                    }
                }
                Err(_) => {
                    return ResponseEnvelope::new(Response::Error {
                        code: "internal_error".to_string(),
                        message: "service state lock poisoned".to_string(),
                    });
                }
            };
            if let Some(reason) = allowed_skip {
                return ResponseEnvelope::new(Response::YoutubeVerdict(
                    shared::youtube::YoutubeEvalRecord {
                        video_id: video_id.clone(),
                        block: false,
                        reason: reason.to_string(),
                        detected_language: None,
                        final_prob_bps: None,
                        title: None,
                        channel_name: None,
                        channel_id: None,
                        cached: false,
                        error_code: None,
                        error_message: None,
                        evaluated_at: unix_now_secs(),
                    },
                ));
            }
            let verdict = pipe_yt.evaluate(video_id);
            return ResponseEnvelope::new(Response::YoutubeVerdict(verdict));
        }

        if matches!(req.request, Request::ActivateSteamOverride) {
            if req.version != IPC_PROTOCOL_VERSION {
                return ResponseEnvelope::new(Response::Error {
                    code: "version_mismatch".to_string(),
                    message: format!(
                        "expected protocol version {IPC_PROTOCOL_VERSION}, got {}",
                        req.version
                    ),
                });
            }
            // Fetch internet time OUTSIDE GuardState lock.
            let clock = net_time::current_local_clock_internet_first();
            return match pipe_state.lock() {
                Ok(mut guard) => {
                    if clock.from_internet {
                        guard.update_net_clock_anchor(clock.unix_utc);
                    }
                    match guard.steam_budget.activate_override(clock) {
                    Ok((mut budget, message)) => {
                        budget.playing_game = guard.steam_games.current_game_name();
                        if let Err(e) = guard.save_steam_budget() {
                            log_error(&format!("[steam-budget] Failed to persist override: {e}"));
                        }
                        log_line(&format!("[steam-budget] {message}"));
                        ResponseEnvelope::new(Response::SteamOverrideActivated { budget, message })
                    }
                    Err(message) => ResponseEnvelope::new(Response::Error {
                        code: "override_rejected".to_string(),
                        message,
                    }),
                    }
                }
                Err(_) => ResponseEnvelope::new(Response::Error {
                    code: "internal_error".to_string(),
                    message: "service state lock poisoned".to_string(),
                }),
            };
        }

        match pipe_state.lock() {
            Ok(mut guard) => {
                let yt_snap = matches!(req.request, Request::Status)
                    .then(|| pipe_yt.snapshot(guard.config.youtube_guard_enabled));
                let sub_status = matches!(req.request, Request::Status | Request::GetSubtitleStatus)
                    .then(|| {
                        pipe_sub.runtime_status(
                            guard.subtitle_settings.clone(),
                            pipe_yt.is_opus_mt_available(),
                        )
                    });
                guard.handle_request(req, yt_snap.as_ref(), sub_status)
            }
            Err(_) => ResponseEnvelope::new(Response::Error {
                code: "internal_error".to_string(),
                message: "service state lock poisoned".to_string(),
            }),
        }
    });

    STOP_FLAG.store(true, Ordering::SeqCst);
    bg_handle.thread().unpark();
    let _ = bg_handle.join();
    if let Some(h) = clock_handle {
        h.thread().unpark();
        let _ = h.join();
    }

    pipe_result
}

#[cfg(windows)]
mod win_service {
    use std::ffi::OsString;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use windows_service::define_windows_service;
    use windows_service::service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::service_dispatcher;

    use shared::pipe::wake_pipe_server;
    use shared::service_info::SERVICE_NAME;

    use super::{log_error, log_line, run_runtime, ServiceConfig, ACTIVE_PIPE, SERVICE_CONFIG, STOP_FLAG};

    define_windows_service!(ffi_service_main, service_main);

    pub fn dispatch(cfg: ServiceConfig) -> windows_service::Result<()> {
        let _ = SERVICE_CONFIG.set(cfg);
        service_dispatcher::start(SERVICE_NAME, ffi_service_main)
    }

    fn service_main(_arguments: Vec<OsString>) {
        log_line("service_main entered.");
        let Some(cfg) = SERVICE_CONFIG.get().cloned() else {
            log_error("service_main exiting: SERVICE_CONFIG was not initialized.");
            return;
        };

        let event_handler = move |control_event| -> ServiceControlHandlerResult {
            log_line(&format!("SCM control event received: {control_event:?}"));
            match control_event {
                ServiceControl::Stop | ServiceControl::Shutdown => {
                    log_line(&format!(
                        "Initiating shutdown due to SCM event: {control_event:?}"
                    ));
                    STOP_FLAG.store(true, Ordering::SeqCst);
                    if let Some(lock) = ACTIVE_PIPE.get() {
                        if let Ok(pipe) = lock.lock() {
                            wake_pipe_server(&pipe);
                        }
                    }
                    ServiceControlHandlerResult::NoError
                }
                ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                other => {
                    log_line(&format!("Unhandled SCM control event: {other:?}"));
                    ServiceControlHandlerResult::NotImplemented
                }
            }
        };

        let status_handle = match service_control_handler::register(SERVICE_NAME, event_handler) {
            Ok(h) => h,
            Err(e) => {
                log_error(&format!("service_main exiting: failed to register SCM control handler: {e}"));
                return;
            }
        };

        let report = |state: ServiceState, accept: ServiceControlAccept, exit_code: ServiceExitCode| {
            let status = ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: state,
                controls_accepted: accept,
                exit_code,
                checkpoint: 0,
                wait_hint: Duration::from_secs(10),
                process_id: None,
            };
            if let Err(e) = status_handle.set_service_status(status) {
                log_error(&format!("set_service_status({state:?}) failed: {e}"));
            } else {
                log_line(&format!("Reported SCM state: {state:?} (exit_code={exit_code:?})"));
            }
        };

        report(
            ServiceState::StartPending,
            ServiceControlAccept::empty(),
            ServiceExitCode::NO_ERROR,
        );

        report(
            ServiceState::Running,
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
            ServiceExitCode::NO_ERROR,
        );

        let exit_code = match run_runtime(&cfg) {
            Ok(()) => {
                log_line("guard-service exit reason: run_runtime returned Ok(()) cleanly.");
                ServiceExitCode::NO_ERROR
            }
            Err(e) => {
                log_error(&format!("guard-service exit reason: run_runtime error: {e}"));
                ServiceExitCode::Win32(1)
            }
        };

        report(
            ServiceState::StopPending,
            ServiceControlAccept::empty(),
            exit_code,
        );
        report(
            ServiceState::Stopped,
            ServiceControlAccept::empty(),
            exit_code,
        );
        log_line(&format!("service_main returning (exit_code={exit_code:?})."));
    }
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>");
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_string()
        };
        log_error(&format!(
            "PANIC on thread '{thread_name}' at {loc}: {payload}"
        ));
    }));
}

fn main() {
    let cfg = match parse_args() {
        Ok(c) => c,
        Err(msg) if msg == "USAGE" => {
            print_usage();
            return;
        }
        Err(msg) => {
            eprintln!("Error: {msg}\n");
            print_usage();
            std::process::exit(2);
        }
    };

    if cfg.service {
        let _ = fs::create_dir_all(&cfg.data_dir);
        let _ = LOG_FILE.set(Mutex::new(cfg.data_dir.join("guard-service.log")));
        install_panic_hook();
        log_line(&format!(
            "Starting Windows Service '{SERVICE_NAME}' (pid={}, data_dir='{}')...",
            std::process::id(),
            cfg.data_dir.display()
        ));
        #[cfg(windows)]
        {
            match win_service::dispatch(cfg) {
                Ok(()) => {
                    log_line("service_dispatcher::start returned Ok(()).");
                }
                Err(e) => {
                    log_error(&format!("service_dispatcher::start failed (exit=1): {e}"));
                    std::process::exit(1);
                }
            }
            return;
        }
        #[cfg(not(windows))]
        {
            eprintln!("Windows Service mode is only supported on Windows.");
            std::process::exit(1);
        }
    }

    if !cfg.console {
        eprintln!("Specify --console for foreground testing or --service when launched by Windows SCM.");
        print_usage();
        std::process::exit(2);
    }

    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
    }

    println!("Press Ctrl+C to stop.");
    if let Err(e) = run_runtime(&cfg) {
        eprintln!("Pipe server error: {e}");
        std::process::exit(1);
    }
    println!("guard-service stopped cleanly.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::hmac_util::generate_key;

    #[test]
    fn restores_tampered_config_from_hmac_backup() {
        let nonce = generate_nonce_hex().unwrap();
        let dir = std::env::temp_dir().join(format!("dg-cfg-test-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        let key = generate_key().unwrap();
        let config_path = dir.join("blocklist.json");
        let backup_path = dir.join("blocklist.backup.json");

        let cfg = BlocklistConfig {
            schema_version: SCHEMA_VERSION,
            blocked_domains: vec!["example.com".to_string()],
            blocked_keywords: Vec::new(),
            blocked_processes: Vec::new(),
            allowed_processes: Vec::new(),
            blocked_url_paths: Vec::new(),
            youtube_guard_enabled: true,
            paused_until: None,
            updated_at: 1234,
        };
        let env = SignedEnvelope::seal(&key, &cfg).unwrap();
        let json = serde_json::to_string_pretty(&env).unwrap();
        write_atomic(&config_path, json.as_bytes()).unwrap();
        write_atomic(&backup_path, json.as_bytes()).unwrap();

        fs::write(&config_path, json.replace("example.com", "evil.com")).unwrap();

        match verify_or_restore_config(&config_path, &backup_path, &key) {
            ConfigCheck::RestoredFromBackup(restored) => {
                assert_eq!(restored.blocked_domains, vec!["example.com".to_string()]);
            }
            _ => panic!("expected config to be restored from backup"),
        }

        match verify_or_restore_config(&config_path, &backup_path, &key) {
            ConfigCheck::Valid(valid) => {
                assert_eq!(valid.blocked_domains, vec!["example.com".to_string()]);
            }
            _ => panic!("expected restored primary config to validate"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hosts_manager_never_receives_url_path_entries() {
        let cfg = BlocklistConfig::default();
        assert!(cfg
            .blocked_url_paths
            .iter()
            .any(|p| p == "store.steampowered.com/adultonly"));
        assert!(!cfg
            .blocked_domains
            .iter()
            .any(|d| d.contains("steampowered")));
        let patched = shared::hosts::patch_hosts("127.0.0.1 localhost\r\n", &cfg.blocked_domains);
        assert!(!patched.contains("steampowered"));
    }

    #[test]
    fn youtube_budget_persists_restores_tamper_and_resets() {
        let nonce = generate_nonce_hex().unwrap();
        let dir = std::env::temp_dir().join(format!("dg-budget-test-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        let key = generate_key().unwrap();
        let path = dir.join("youtube_budget.json");
        let backup = dir.join("youtube_budget.backup.json");

        let t0 = 2_000_000u64;
        let mut budget = load_youtube_budget_with_backup(&path, &backup, &key).unwrap();
        budget.normalize_policy();
        assert_eq!(budget.used_secs, 0);

        for i in 0..40 {
            budget.record_watch_secs(60, t0 + i * 60);
        }
        assert!(budget.status_at(t0 + 2400).blocking_active);
        save_youtube_budget_files(&path, &backup, &key, &budget).unwrap();

        // Tamper primary file and ensure backup restores intact 2400s budget.
        let orig = fs::read_to_string(&path).unwrap();
        fs::write(&path, orig.replace("2400", "0")).unwrap();
        let restored = load_youtube_budget_with_backup(&path, &backup, &key).unwrap();
        assert_eq!(restored.used_secs, 2400);
        assert!(restored.status_at(t0 + 2400).blocking_active);

        // After 6 hours, window resets cleanly.
        let mut after_6h = restored;
        assert!(after_6h.refresh_window(t0 + 21_600));
        assert_eq!(after_6h.used_secs, 0);
        assert!(!after_6h.status_at(t0 + 21_600).blocking_active);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn steam_budget_persists_and_restores_tamper() {
        let nonce = generate_nonce_hex().unwrap();
        let dir = std::env::temp_dir().join(format!("dg-steam-budget-test-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        let key = generate_key().unwrap();
        let path = dir.join("steam_budget.json");
        let backup = dir.join("steam_budget.backup.json");

        let t0 = 3_000_000u64;
        let mut budget = load_steam_budget_with_backup(&path, &backup, &key).unwrap();
        budget.normalize_policy();
        for i in 0..240 {
            budget.record_play_secs(10, t0 + i * 10);
        }
        assert!(budget.status_at(t0 + 2400, None).blocking_active);
        save_steam_budget_files(&path, &backup, &key, &budget).unwrap();

        let orig = fs::read_to_string(&path).unwrap();
        fs::write(&path, orig.replace("2400", "0")).unwrap();
        let restored = load_steam_budget_with_backup(&path, &backup, &key).unwrap();
        assert_eq!(restored.used_secs, 2400);
        assert!(restored.status_at(t0 + 2400, None).blocking_active);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clock_tamper_forward_jump_is_clamped_to_internet_anchor() {
        let t0 = Instant::now();
        let net_t0 = 1_700_000_000u64;

        // Normal local time within +/- 5 minutes -> uses local_unix
        assert_eq!(
            effective_budget_now(Some((net_t0, t0)), net_t0 + 120, t0 + Duration::from_secs(60)),
            (net_t0 + 120, false)
        );

        // User jumps Windows clock forward 6 hours to reset budget -> clamped to anchored UTC
        let (eff, jumped) = effective_budget_now(
            Some((net_t0, t0)),
            net_t0 + 21_600,
            t0 + Duration::from_secs(60),
        );
        assert!(jumped);
        assert_eq!(eff, net_t0 + 60);

        // Offline (no anchor) -> graceful fallback
        assert_eq!(
            effective_budget_now(None, net_t0 + 21_600, t0 + Duration::from_secs(60)),
            (net_t0 + 21_600, false)
        );
    }

    #[test]
    fn effective_hosts_blocks_youtube_proxies_when_guard_enabled_without_blocking_youtube() {
        let effective = expand_effective_blocked_domains(&[], true);
        let patched = shared::hosts::patch_hosts("127.0.0.1 localhost\r\n", &effective);
        assert!(patched.contains("0.0.0.0 yewtu.be\r\n"));
        assert!(patched.contains("0.0.0.0 piped.video\r\n"));
        assert!(!patched.contains("0.0.0.0 youtube.com\r\n"));
        assert!(!patched.contains("0.0.0.0 i.ytimg.com\r\n"));
    }
}
