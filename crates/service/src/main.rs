mod doh_policy;
mod hosts_manager;
mod steam_watcher;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use doh_policy::{DohMode, DohPolicyManager, RegistryHive};
use hosts_manager::{default_windows_hosts_path, write_atomic, HostsManager, HostsMode};
use shared::challenge::{ChallengeManager, ExactTextChallenge, ProtectedAction};
use shared::domain::normalize_domain;
use shared::hmac_util::{generate_nonce_hex, load_or_create_key, SignedEnvelope};
use shared::ipc::{
    Request, RequestEnvelope, Response, ResponseEnvelope, ServiceStatus, TokenStore,
    DEFAULT_PIPE_NAME, IPC_PROTOCOL_VERSION,
};
use shared::pipe::{run_pipe_server, wake_pipe_server};
use shared::schema::{unix_now_secs, BlocklistConfig, StandDownMode, StandDownState, SCHEMA_VERSION};
use steam_watcher::{LoggingSteamPolicyCheck, SteamPollEvent, SteamPolicyOutcome, SteamWatcher};

const UNINSTALL_STAND_DOWN_TTL_SECS: u64 = 900; // 15 minutes
const MAX_PAUSE_MINUTES: u32 = 24 * 60;
const DEFAULT_CHECK_INTERVAL_SECS: u64 = 30;
const DEFAULT_STEAM_INTERVAL_SECS: u64 = 10;

static STOP_FLAG: AtomicBool = AtomicBool::new(false);
static ACTIVE_PIPE: OnceLock<Mutex<String>> = OnceLock::new();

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

struct ServiceConfig {
    console: bool,
    pipe_name: String,
    data_dir: PathBuf,
    enforce: bool,
    hosts_file: Option<PathBuf>,
    doh_hkcu_prefix: Option<String>,
    flush_dns: bool,
    check_interval_secs: u64,
    steam_interval_secs: u64,
}

fn parse_args() -> Result<ServiceConfig, String> {
    let mut console = false;
    let mut pipe_name = DEFAULT_PIPE_NAME.to_string();
    let mut data_dir = PathBuf::from("dev-data");
    let mut enforce = false;
    let mut hosts_file: Option<PathBuf> = None;
    let mut doh_hkcu_prefix: Option<String> = None;
    let mut flush_dns = true;
    let mut check_interval_secs = DEFAULT_CHECK_INTERVAL_SECS;
    let mut steam_interval_secs = DEFAULT_STEAM_INTERVAL_SECS;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--console" => console = true,
            "--enforce" => enforce = true,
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
                data_dir = PathBuf::from(val);
            }
            "--hosts-file" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--hosts-file requires a file path".to_string())?;
                hosts_file = Some(PathBuf::from(val));
            }
            "--doh-hkcu-prefix" => {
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
            "--help" | "-h" => {
                return Err("USAGE".to_string());
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    Ok(ServiceConfig {
        console,
        pipe_name,
        data_dir,
        enforce,
        hosts_file,
        doh_hkcu_prefix,
        flush_dns,
        check_interval_secs,
        steam_interval_secs,
    })
}

fn print_usage() {
    println!("guard-service (Desktop Guardian)");
    println!("Usage:");
    println!("  guard-service --console [OPTIONS]");
    println!();
    println!("Options:");
    println!("  --pipe <name>               Named Pipe path (default: {DEFAULT_PIPE_NAME})");
    println!("  --data-dir <path>           State/key directory (default: dev-data)");
    println!("  --enforce                   Enable live Windows hosts + HKLM DoH policy enforcement");
    println!("  --hosts-file <path>         Override hosts target path (enables live hosts patching for that file)");
    println!("  --doh-hkcu-prefix <prefix>  Enable live DoH policy writes under HKCU\\<prefix> (safe testing)");
    println!("  --no-flush-dns              Skip running 'ipconfig /flushdns' after hosts updates");
    println!("  --check-interval <secs>     Integrity check interval (default: {DEFAULT_CHECK_INTERVAL_SECS})");
    println!("  --steam-interval <secs>     Steam watcher poll interval (default: {DEFAULT_STEAM_INTERVAL_SECS})");
    println!();
    println!("Note: Windows Service registration mode is implemented in Phase 3.");
}

struct GuardState {
    data_dir: PathBuf,
    key: [u8; 32],
    config: BlocklistConfig,
    config_hmac_valid: bool,
    challenges: ChallengeManager,
    tokens: TokenStore,
    hosts: HostsManager,
    doh: DohPolicyManager,
    steam: SteamWatcher,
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
        };

        Ok(Self {
            data_dir: cfg.data_dir.clone(),
            key,
            config,
            config_hmac_valid,
            challenges: ChallengeManager::new(Box::new(ExactTextChallenge::default())),
            tokens: TokenStore::default(),
            hosts,
            doh,
            steam: SteamWatcher::new(Box::new(LoggingSteamPolicyCheck)),
            last_integrity_check: None,
            check_interval_secs: cfg.check_interval_secs,
        })
    }

    fn mode_label(&self) -> (&'static str, bool) {
        let hosts_live = self.hosts.mode() == HostsMode::Live;
        let doh_live = !matches!(self.doh.mode(), DohMode::DryRun);
        match (hosts_live, doh_live) {
            (false, false) => ("console-dry-run", true),
            (true, true) => match self.doh.mode() {
                DohMode::Live {
                    hive: RegistryHive::LocalMachine,
                    ..
                } => ("console-enforce", false),
                _ => ("console-custom-live", false),
            },
            _ => ("console-custom-live", false),
        }
    }

    fn config_path(&self) -> PathBuf {
        self.data_dir.join("blocklist.json")
    }

    fn config_backup_path(&self) -> PathBuf {
        self.data_dir.join("blocklist.backup.json")
    }

    fn stand_down_path(&self) -> PathBuf {
        self.data_dir.join("stand-down.json")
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
        let empty: &[String] = &[];
        let target_domains: &[String] = if paused {
            empty
        } else {
            &self.config.blocked_domains
        };
        match self.hosts.apply(&self.key, target_domains) {
            Ok(res) => match res {
                hosts_manager::HostsSyncResult::Unchanged => {}
                other => println!("[hosts] {}", other.summary()),
            },
            Err(e) => {
                eprintln!("[hosts] Error updating {}: {e}", self.hosts.hosts_path().display());
            }
        }
    }

    fn sync_doh(&mut self, paused: bool) {
        let report = self.doh.check_and_enforce(paused);
        if !report.dry_run && (!report.updated.is_empty() || !report.errors.is_empty()) {
            println!("[doh] {}", report.summary());
            for err in &report.errors {
                eprintln!("[doh] {err}");
            }
        }
    }

    /// Runs a single integrity verification pass:
    /// 1. Checks HMAC integrity of `blocklist.json`, restoring from
    ///    `blocklist.backup.json` if missing or tampered.
    /// 2. Detects pause expiry and clears `paused_until`.
    /// 3. Reconciles `hosts` managed block and browser DoH policies.
    fn run_integrity_check(&mut self) {
        let now = unix_now_secs();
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
                println!("[integrity] Restored blocklist.json from HMAC-verified backup.");
                self.config = cfg;
                self.config_hmac_valid = true;
            }
            ConfigCheck::Invalid(msg) => {
                eprintln!("[integrity] Config integrity check failed: {msg}");
                self.config_hmac_valid = false;
            }
        }

        // Clear expired pause window automatically and re-enforce.
        if let Some(until) = self.config.paused_until {
            if now >= until {
                println!("[integrity] Pause window expired; resuming enforcement.");
                self.config.paused_until = None;
                if let Err(e) = self.save_config() {
                    eprintln!("[integrity] Failed to persist pause expiry: {e}");
                }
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
                println!("[steam] {message}");
            }
            Ok(SteamPollEvent::Stopped) => {
                println!("[steam] steam.exe exited.");
            }
            Ok(SteamPollEvent::Unchanged) => {}
            Err(e) => {
                eprintln!("[steam] Process scan error: {e}");
            }
        }
    }

    fn handle_request(&mut self, env: RequestEnvelope) -> ResponseEnvelope {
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
                let paused_until = self.paused_until(now);
                let active_sd = self
                    .active_stand_down()
                    .map(|sd| format!("{:?} until {}", sd.mode, sd.expires_at));
                let (mode, dry_run) = self.mode_label();
                let steam_snap = self.steam.snapshot();

                Response::Status(ServiceStatus {
                    mode: mode.to_string(),
                    dry_run,
                    paused: paused_until.is_some(),
                    paused_until,
                    blocked_count: self.config.blocked_domains.len(),
                    blocked_domains: self.config.blocked_domains.clone(),
                    config_hmac_valid: self.config_hmac_valid,
                    active_stand_down: active_sd,
                    data_dir: self.data_dir.display().to_string(),
                    hosts_target: self.hosts.hosts_path().display().to_string(),
                    hosts_status: self.hosts.last_status().to_string(),
                    doh_status: self.doh.last_status().to_string(),
                    steam_running: steam_snap.running,
                    steam_pids: steam_snap.pids,
                    steam_policy_status: steam_snap.policy_status,
                    last_integrity_check: self.last_integrity_check,
                    check_interval_secs: self.check_interval_secs,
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
                    println!("[policy] Added domain: {canonical}");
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
            Request::RequestChallenge { action } => {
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
                };
                let prompt = self.challenges.issue(normalized_action);
                Response::ChallengeIssued(prompt)
            }
            Request::VerifyChallenge {
                challenge_id,
                response,
            } => match self.challenges.verify_and_consume(&challenge_id, &response) {
                Ok(action) => {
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
                println!("[policy] Removed domain: {canonical}");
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
                println!(
                    "[policy] Paused for {minutes} minute(s); signed stand-down written to {}",
                    self.stand_down_path().display()
                );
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
                println!(
                    "[policy] Uninstall stand-down authorized (nonce={}); written to {}",
                    sd.nonce,
                    self.stand_down_path().display()
                );
                Response::UninstallAuthorized {
                    stand_down_file: self.stand_down_path().display().to_string(),
                    expires_at: sd.expires_at,
                    nonce: sd.nonce,
                }
            }
        };

        ResponseEnvelope::new(response)
    }
}

enum ConfigCheck {
    Valid(BlocklistConfig),
    RestoredFromBackup(BlocklistConfig),
    Invalid(String),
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
            eprintln!("[integrity] Restored blocklist.json from HMAC-verified backup on startup.");
            Ok((cfg, true))
        }
        ConfigCheck::Invalid(msg) => {
            eprintln!("[warning] Config HMAC verification failed ({msg}); starting with default config.");
            Ok((BlocklistConfig::default(), false))
        }
    }
}

fn spawn_background_loop(
    state: Arc<Mutex<GuardState>>,
    check_interval: Duration,
    steam_interval: Duration,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let tick = Duration::from_millis(250);
        let mut next_check = Instant::now() + check_interval;
        let mut next_steam = Instant::now() + steam_interval;

        while !STOP_FLAG.load(Ordering::SeqCst) {
            thread::sleep(tick);
            if STOP_FLAG.load(Ordering::SeqCst) {
                break;
            }

            let now = Instant::now();
            let do_check = now >= next_check;
            let do_steam = now >= next_steam;
            if !do_check && !do_steam {
                continue;
            }

            if let Ok(mut guard) = state.lock() {
                if do_check {
                    guard.run_integrity_check();
                    next_check = now + check_interval;
                }
                if do_steam {
                    guard.poll_steam();
                    next_steam = now + steam_interval;
                }
            }
        }
    })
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

    if !cfg.console {
        eprintln!("Windows Service mode is scheduled for Phase 3.");
        eprintln!("For local console testing, run with: guard-service --console");
        std::process::exit(1);
    }

    let mut initial_state = match GuardState::new(&cfg) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to initialize service state: {e}");
            std::process::exit(1);
        }
    };

    // Perform an initial integrity pass and Steam scan before accepting requests.
    initial_state.run_integrity_check();
    initial_state.poll_steam();

    let (mode, dry_run) = initial_state.mode_label();
    let domain_count = initial_state.config.blocked_domains.len();
    let hmac_ok = initial_state.config_hmac_valid;
    let hosts_target = initial_state.hosts.hosts_path().display().to_string();
    let hosts_status = initial_state.hosts.last_status().to_string();
    let doh_status = initial_state.doh.last_status().to_string();
    let steam_snap = initial_state.steam.snapshot();

    let _ = ACTIVE_PIPE.set(Mutex::new(cfg.pipe_name.clone()));

    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
    }

    println!("Desktop Guardian service ({mode})");
    println!("  Pipe:            {}", cfg.pipe_name);
    println!("  Data dir:        {}", cfg.data_dir.display());
    println!("  Domains:         {domain_count}");
    println!("  HMAC OK:         {hmac_ok}");
    println!("  Hosts target:    {hosts_target}");
    println!("  Hosts status:    {hosts_status}");
    println!("  DoH status:      {doh_status}");
    println!(
        "  Steam watcher:   running={} ({})",
        steam_snap.running, steam_snap.policy_status
    );
    println!(
        "  Intervals:       integrity={}s, steam={}s",
        cfg.check_interval_secs, cfg.steam_interval_secs
    );
    if dry_run {
        println!("  Note:            Dry-run mode — real hosts file and HKLM policies are NOT modified.");
    }
    println!("Press Ctrl+C to stop.");

    let state = Arc::new(Mutex::new(initial_state));
    let bg_handle = spawn_background_loop(
        Arc::clone(&state),
        Duration::from_secs(cfg.check_interval_secs),
        Duration::from_secs(cfg.steam_interval_secs),
    );

    let pipe_result = run_pipe_server(&cfg.pipe_name, &STOP_FLAG, |req| match state.lock() {
        Ok(mut guard) => guard.handle_request(req),
        Err(_) => ResponseEnvelope::new(Response::Error {
            code: "internal_error".to_string(),
            message: "service state lock poisoned".to_string(),
        }),
    });

    STOP_FLAG.store(true, Ordering::SeqCst);
    let _ = bg_handle.join();

    if let Err(e) = pipe_result {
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
            paused_until: None,
            updated_at: 1234,
        };
        let env = SignedEnvelope::seal(&key, &cfg).unwrap();
        let json = serde_json::to_string_pretty(&env).unwrap();
        write_atomic(&config_path, json.as_bytes()).unwrap();
        write_atomic(&backup_path, json.as_bytes()).unwrap();

        // Tamper primary config
        fs::write(&config_path, json.replace("example.com", "evil.com")).unwrap();

        match verify_or_restore_config(&config_path, &backup_path, &key) {
            ConfigCheck::RestoredFromBackup(restored) => {
                assert_eq!(restored.blocked_domains, vec!["example.com".to_string()]);
            }
            _ => panic!("expected config to be restored from backup"),
        }

        // Primary file should now be valid again
        match verify_or_restore_config(&config_path, &backup_path, &key) {
            ConfigCheck::Valid(valid) => {
                assert_eq!(valid.blocked_domains, vec!["example.com".to_string()]);
            }
            _ => panic!("expected restored primary config to validate"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
