use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use shared::hmac_util::{SignedEnvelope, KEY_LEN};
use shared::schema::{unix_now_secs, StandDownMode, StandDownState};
use shared::service_info::{default_service_data_dir, SERVICE_NAME, WATCHDOG_SERVICE_NAME};

const DEFAULT_POLL_INTERVAL_SECS: u64 = 15;
const MAX_LOG_BYTES: u64 = 1024 * 1024;

static STOP_FLAG: AtomicBool = AtomicBool::new(false);
static LOG_FILE: OnceLock<Mutex<PathBuf>> = OnceLock::new();
#[cfg(windows)]
static WATCHDOG_CONFIG: OnceLock<WatchdogConfig> = OnceLock::new();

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
    1
}

#[derive(Clone)]
struct WatchdogConfig {
    console: bool,
    service: bool,
    dry_run: bool,
    once: bool,
    data_dir: PathBuf,
    target_service: String,
    interval_secs: u64,
}

fn parse_args() -> Result<WatchdogConfig, String> {
    let mut console = false;
    let mut service = false;
    let mut dry_run = false;
    let mut once = false;
    let mut data_dir: Option<PathBuf> = None;
    let mut target_service = SERVICE_NAME.to_string();
    let mut interval_secs = DEFAULT_POLL_INTERVAL_SECS;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--console" => console = true,
            "--service" => service = true,
            "--dry-run" => dry_run = true,
            "--once" => once = true,
            "--data-dir" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--data-dir requires a directory path".to_string())?;
                data_dir = Some(PathBuf::from(val));
            }
            "--target-service" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--target-service requires a service name".to_string())?;
                target_service = val;
            }
            "--interval" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--interval requires seconds".to_string())?;
                let secs: u64 = val
                    .parse()
                    .map_err(|_| "--interval must be a positive integer".to_string())?;
                if secs == 0 {
                    return Err("--interval must be at least 1 second".to_string());
                }
                interval_secs = secs;
            }
            "--help" | "-h" => return Err("USAGE".to_string()),
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    if console && service {
        return Err("cannot specify both --console and --service".to_string());
    }

    let resolved_data_dir = data_dir.unwrap_or_else(|| {
        if service {
            default_service_data_dir()
        } else {
            PathBuf::from("dev-data")
        }
    });

    Ok(WatchdogConfig {
        console,
        service,
        dry_run,
        once,
        data_dir: resolved_data_dir,
        target_service,
        interval_secs,
    })
}

fn print_usage() {
    println!("guard-watchdog (Desktop Guardian)");
    println!("Usage:");
    println!("  guard-watchdog --console [OPTIONS]");
    println!("  guard-watchdog --service [OPTIONS]   (invoked by Windows SCM)");
    println!();
    println!("Options:");
    println!("  --data-dir <path>         State/key directory (console: dev-data, service: %ProgramData%\\DesktopGuardian)");
    println!("  --target-service <name>   Monitored service name (default: {SERVICE_NAME})");
    println!("  --interval <secs>         Polling interval in seconds (default: {DEFAULT_POLL_INTERVAL_SECS})");
    println!("  --dry-run                 Evaluate state and log intended actions without restarting services");
    println!("  --once                    Run a single monitoring check and exit");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitoredServiceState {
    Running,
    StartPending,
    StopPending,
    Stopped,
    NotInstalled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StandDownCheck {
    None,
    Active {
        mode: StandDownMode,
        expires_at: u64,
        reason: String,
    },
    Expired {
        mode: StandDownMode,
        expires_at: u64,
    },
    InvalidHmac(String),
    MissingKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchdogAction {
    NoAction,
    WaitPending,
    StandDown {
        mode: StandDownMode,
        expires_at: u64,
        reason: String,
    },
    RestartTarget {
        detail: String,
    },
    TargetMissing,
}

/// Core watchdog decision policy (pure, unit-testable without SCM).
///
/// Only a valid, unexpired, HMAC-verified `Pause` or `Uninstall` stand-down
/// state suppresses restarting a stopped target service. Missing, expired, or
/// tampered stand-down files trigger a restart.
pub fn evaluate_watchdog_action(
    svc_state: MonitoredServiceState,
    stand_down: &StandDownCheck,
) -> WatchdogAction {
    match svc_state {
        MonitoredServiceState::Running | MonitoredServiceState::StartPending => {
            WatchdogAction::NoAction
        }
        MonitoredServiceState::StopPending => WatchdogAction::WaitPending,
        MonitoredServiceState::NotInstalled => WatchdogAction::TargetMissing,
        MonitoredServiceState::Stopped => match stand_down {
            StandDownCheck::Active {
                mode,
                expires_at,
                reason,
            } => WatchdogAction::StandDown {
                mode: *mode,
                expires_at: *expires_at,
                reason: reason.clone(),
            },
            StandDownCheck::None => WatchdogAction::RestartTarget {
                detail: "no active stand-down state".to_string(),
            },
            StandDownCheck::Expired { mode, expires_at } => WatchdogAction::RestartTarget {
                detail: format!("stand-down ({mode:?}) expired at {expires_at}"),
            },
            StandDownCheck::InvalidHmac(err) => WatchdogAction::RestartTarget {
                detail: format!("stand-down HMAC verification failed ({err})"),
            },
            StandDownCheck::MissingKey => WatchdogAction::RestartTarget {
                detail: "shared guard.key missing; cannot authorize stand-down".to_string(),
            },
        },
    }
}

fn load_key_readonly(path: &Path) -> Result<[u8; KEY_LEN], String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read failed: {e}"))?;
    let bytes = hex::decode(raw.trim()).map_err(|e| format!("invalid hex: {e}"))?;
    bytes
        .try_into()
        .map_err(|_| format!("key must be exactly {KEY_LEN} bytes"))
}

pub fn check_stand_down(data_dir: &Path, now: u64) -> StandDownCheck {
    let sd_path = data_dir.join("stand-down.json");
    if !sd_path.exists() {
        return StandDownCheck::None;
    }

    let key_path = data_dir.join("guard.key");
    if !key_path.exists() {
        return StandDownCheck::MissingKey;
    }

    let key = match load_key_readonly(&key_path) {
        Ok(k) => k,
        Err(e) => return StandDownCheck::InvalidHmac(format!("guard.key invalid: {e}")),
    };

    let raw = match fs::read_to_string(&sd_path) {
        Ok(r) => r,
        Err(e) => return StandDownCheck::InvalidHmac(format!("stand-down.json read failed: {e}")),
    };

    let env: SignedEnvelope = match serde_json::from_str(&raw) {
        Ok(e) => e,
        Err(e) => return StandDownCheck::InvalidHmac(format!("invalid envelope JSON: {e}")),
    };

    let state: StandDownState = match env.open(&key) {
        Ok(s) => s,
        Err(e) => return StandDownCheck::InvalidHmac(e.to_string()),
    };

    if state.is_active(now) {
        StandDownCheck::Active {
            mode: state.mode,
            expires_at: state.expires_at,
            reason: state.reason,
        }
    } else {
        StandDownCheck::Expired {
            mode: state.mode,
            expires_at: state.expires_at,
        }
    }
}

#[cfg(windows)]
fn query_service_state(service_name: &str) -> Result<MonitoredServiceState, String> {
    use windows_service::service::{ServiceAccess, ServiceState};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("SCM connect failed: {e}"))?;

    let service = match manager.open_service(service_name, ServiceAccess::QUERY_STATUS) {
        Ok(s) => s,
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => {
            return Ok(MonitoredServiceState::NotInstalled);
        }
        Err(e) => return Err(format!("open_service('{service_name}') failed: {e}")),
    };

    let status = service
        .query_status()
        .map_err(|e| format!("query_status('{service_name}') failed: {e}"))?;

    Ok(match status.current_state {
        ServiceState::Running => MonitoredServiceState::Running,
        ServiceState::StartPending | ServiceState::ContinuePending => {
            MonitoredServiceState::StartPending
        }
        ServiceState::StopPending | ServiceState::PausePending => {
            MonitoredServiceState::StopPending
        }
        ServiceState::Stopped | ServiceState::Paused => MonitoredServiceState::Stopped,
    })
}

#[cfg(windows)]
fn start_target_service(service_name: &str) -> Result<(), String> {
    use windows_service::service::ServiceAccess;
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("SCM connect failed: {e}"))?;

    let service = manager
        .open_service(service_name, ServiceAccess::START)
        .map_err(|e| format!("open_service('{service_name}', START) failed: {e}"))?;

    service
        .start(&[] as &[&str])
        .map_err(|e| format!("start('{service_name}') failed: {e}"))
}

#[cfg(not(windows))]
fn query_service_state(_service_name: &str) -> Result<MonitoredServiceState, String> {
    Err("SCM monitoring is only supported on Windows".to_string())
}

#[cfg(not(windows))]
fn start_target_service(_service_name: &str) -> Result<(), String> {
    Err("SCM service restart is only supported on Windows".to_string())
}

fn run_check_once(cfg: &WatchdogConfig) {
    let svc_state = match query_service_state(&cfg.target_service) {
        Ok(s) => s,
        Err(e) => {
            log_error(&format!("[watchdog] {e}"));
            return;
        }
    };

    let stand_down = check_stand_down(&cfg.data_dir, unix_now_secs());
    let action = evaluate_watchdog_action(svc_state, &stand_down);

    match action {
        WatchdogAction::NoAction => {
            if cfg.console || cfg.once {
                log_line(&format!(
                    "[watchdog] '{}' is running (stand-down={stand_down:?}).",
                    cfg.target_service
                ));
            }
        }
        WatchdogAction::WaitPending => {
            log_line(&format!(
                "[watchdog] '{}' is stopping/pending; waiting for next tick.",
                cfg.target_service
            ));
        }
        WatchdogAction::TargetMissing => {
            log_line(&format!(
                "[watchdog] Target service '{}' is not installed (no action).",
                cfg.target_service
            ));
        }
        WatchdogAction::StandDown {
            mode,
            expires_at,
            reason,
        } => {
            log_line(&format!(
                "[watchdog] '{}' is stopped, honoring verified stand-down ({mode:?} until {expires_at}: {reason}).",
                cfg.target_service
            ));
        }
        WatchdogAction::RestartTarget { detail } => {
            if cfg.dry_run {
                log_line(&format!(
                    "[watchdog][dry-run] Would restart '{}' ({detail}).",
                    cfg.target_service
                ));
            } else {
                log_line(&format!(
                    "[watchdog] Restarting '{}' ({detail})...",
                    cfg.target_service
                ));
                if let Err(e) = start_target_service(&cfg.target_service) {
                    log_error(&format!(
                        "[watchdog] Failed to restart '{}': {e}",
                        cfg.target_service
                    ));
                }
            }
        }
    }
}

fn run_loop(cfg: &WatchdogConfig) {
    STOP_FLAG.store(false, Ordering::SeqCst);
    log_line(&format!(
        "Desktop Guardian watchdog (mode={}, dry_run={}, target='{}', data_dir='{}', interval={}s)",
        if cfg.service { "service" } else { "console" },
        cfg.dry_run,
        cfg.target_service,
        cfg.data_dir.display(),
        cfg.interval_secs
    ));

    run_check_once(cfg);
    if cfg.once {
        return;
    }

    let sleep_step = Duration::from_millis(250);
    let interval_ticks = (cfg.interval_secs * 1000) / 250;
    let mut ticks = 0u64;

    while !STOP_FLAG.load(Ordering::SeqCst) {
        thread::sleep(sleep_step);
        ticks += 1;
        if ticks >= interval_ticks {
            ticks = 0;
            run_check_once(cfg);
        }
    }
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

    use shared::service_info::WATCHDOG_SERVICE_NAME;

    use super::{log_error, log_line, run_loop, WatchdogConfig, STOP_FLAG, WATCHDOG_CONFIG};

    define_windows_service!(ffi_watchdog_main, watchdog_main);

    pub fn dispatch(cfg: WatchdogConfig) -> windows_service::Result<()> {
        let _ = WATCHDOG_CONFIG.set(cfg);
        service_dispatcher::start(WATCHDOG_SERVICE_NAME, ffi_watchdog_main)
    }

    fn watchdog_main(_arguments: Vec<OsString>) {
        log_line("watchdog_main entered.");
        let Some(cfg) = WATCHDOG_CONFIG.get().cloned() else {
            log_error("watchdog_main exiting: WATCHDOG_CONFIG was not initialized.");
            return;
        };

        let event_handler = move |control_event| -> ServiceControlHandlerResult {
            log_line(&format!("SCM control event received: {control_event:?}"));
            match control_event {
                ServiceControl::Stop | ServiceControl::Shutdown => {
                    log_line(&format!(
                        "Initiating watchdog shutdown due to SCM event: {control_event:?}"
                    ));
                    STOP_FLAG.store(true, Ordering::SeqCst);
                    ServiceControlHandlerResult::NoError
                }
                ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                other => {
                    log_line(&format!("Unhandled SCM control event: {other:?}"));
                    ServiceControlHandlerResult::NotImplemented
                }
            }
        };

        let status_handle =
            match service_control_handler::register(WATCHDOG_SERVICE_NAME, event_handler) {
                Ok(h) => h,
                Err(e) => {
                    log_error(&format!("watchdog_main exiting: failed to register SCM handler: {e}"));
                    return;
                }
            };

        let report = |state: ServiceState, accept: ServiceControlAccept| {
            let status = ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: state,
                controls_accepted: accept,
                exit_code: ServiceExitCode::NO_ERROR,
                checkpoint: 0,
                wait_hint: Duration::from_secs(10),
                process_id: None,
            };
            if let Err(e) = status_handle.set_service_status(status) {
                log_error(&format!("set_service_status({state:?}) failed: {e}"));
            } else {
                log_line(&format!("Reported SCM state: {state:?}"));
            }
        };

        report(ServiceState::StartPending, ServiceControlAccept::empty());
        report(
            ServiceState::Running,
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        );

        run_loop(&cfg);
        log_line(&format!(
            "guard-watchdog exit reason: run_loop exited (stop_flag={}).",
            STOP_FLAG.load(Ordering::SeqCst)
        ));

        report(ServiceState::StopPending, ServiceControlAccept::empty());
        report(ServiceState::Stopped, ServiceControlAccept::empty());
        log_line("watchdog_main returning.");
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
        let _ = LOG_FILE.set(Mutex::new(cfg.data_dir.join("guard-watchdog.log")));
        install_panic_hook();
        log_line(&format!(
            "Starting Windows Service '{WATCHDOG_SERVICE_NAME}' (pid={}, data_dir='{}')...",
            std::process::id(),
            cfg.data_dir.display()
        ));
        #[cfg(windows)]
        {
            match win_service::dispatch(cfg) {
                Ok(()) => {
                    log_line("watchdog service_dispatcher::start returned Ok(()).");
                }
                Err(e) => {
                    log_error(&format!("watchdog service_dispatcher::start failed (exit=1): {e}"));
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

    if !cfg.once {
        println!("Press Ctrl+C to stop.");
    }
    run_loop(&cfg);
    println!("guard-watchdog stopped cleanly.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::hmac_util::{generate_key, generate_nonce_hex};
    use shared::schema::SCHEMA_VERSION;

    fn write_signed_stand_down(dir: &Path, key: &[u8], state: &StandDownState) {
        fs::write(dir.join("guard.key"), format!("{}\n", hex::encode(key))).unwrap();
        let env = SignedEnvelope::seal(key, state).unwrap();
        fs::write(
            dir.join("stand-down.json"),
            serde_json::to_string_pretty(&env).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn decision_matrix_honors_only_valid_active_stand_down() {
        let active_pause = StandDownCheck::Active {
            mode: StandDownMode::Pause,
            expires_at: 2000,
            reason: "pause".to_string(),
        };
        let active_uninstall = StandDownCheck::Active {
            mode: StandDownMode::Uninstall,
            expires_at: 2000,
            reason: "uninstall".to_string(),
        };

        assert_eq!(
            evaluate_watchdog_action(MonitoredServiceState::Running, &StandDownCheck::None),
            WatchdogAction::NoAction
        );
        assert_eq!(
            evaluate_watchdog_action(MonitoredServiceState::StopPending, &StandDownCheck::None),
            WatchdogAction::WaitPending
        );
        assert_eq!(
            evaluate_watchdog_action(MonitoredServiceState::NotInstalled, &StandDownCheck::None),
            WatchdogAction::TargetMissing
        );
        assert!(matches!(
            evaluate_watchdog_action(MonitoredServiceState::Stopped, &active_pause),
            WatchdogAction::StandDown { mode: StandDownMode::Pause, .. }
        ));
        assert!(matches!(
            evaluate_watchdog_action(MonitoredServiceState::Stopped, &active_uninstall),
            WatchdogAction::StandDown { mode: StandDownMode::Uninstall, .. }
        ));
        assert!(matches!(
            evaluate_watchdog_action(MonitoredServiceState::Stopped, &StandDownCheck::None),
            WatchdogAction::RestartTarget { .. }
        ));
        assert!(matches!(
            evaluate_watchdog_action(
                MonitoredServiceState::Stopped,
                &StandDownCheck::Expired {
                    mode: StandDownMode::Pause,
                    expires_at: 100
                }
            ),
            WatchdogAction::RestartTarget { .. }
        ));
        assert!(matches!(
            evaluate_watchdog_action(
                MonitoredServiceState::Stopped,
                &StandDownCheck::InvalidHmac("tampered".to_string())
            ),
            WatchdogAction::RestartTarget { .. }
        ));
    }

    #[test]
    fn verifies_signed_stand_down_file_and_rejects_tamper_or_expiry() {
        let nonce = generate_nonce_hex().unwrap();
        let dir = std::env::temp_dir().join(format!("dg-watchdog-test-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        let key = generate_key().unwrap();

        // Missing file
        assert_eq!(check_stand_down(&dir, 1000), StandDownCheck::None);

        // Active Pause state
        let state = StandDownState {
            schema_version: SCHEMA_VERSION,
            mode: StandDownMode::Pause,
            issued_at: 900,
            expires_at: 1500,
            nonce: "n1".to_string(),
            reason: "test pause".to_string(),
        };
        write_signed_stand_down(&dir, &key, &state);
        assert!(matches!(
            check_stand_down(&dir, 1000),
            StandDownCheck::Active {
                mode: StandDownMode::Pause,
                expires_at: 1500,
                ..
            }
        ));

        // Expired
        assert!(matches!(
            check_stand_down(&dir, 1600),
            StandDownCheck::Expired {
                mode: StandDownMode::Pause,
                expires_at: 1500
            }
        ));

        // Tampered payload
        let sd_path = dir.join("stand-down.json");
        let tampered = fs::read_to_string(&sd_path)
            .unwrap()
            .replace("1500", "99999");
        fs::write(&sd_path, tampered).unwrap();
        assert!(matches!(
            check_stand_down(&dir, 1000),
            StandDownCheck::InvalidHmac(_)
        ));

        // Missing key while stand-down exists
        fs::remove_file(dir.join("guard.key")).unwrap();
        assert_eq!(check_stand_down(&dir, 1000), StandDownCheck::MissingKey);

        let _ = fs::remove_dir_all(&dir);
    }
}
