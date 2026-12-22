use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use shared::challenge::{ChallengeManager, ExactTextChallenge, ProtectedAction};
use shared::domain::normalize_domain;
use shared::hmac_util::{generate_nonce_hex, load_or_create_key, SignedEnvelope};
use shared::hosts::build_managed_lines;
use shared::ipc::{
    Request, RequestEnvelope, Response, ResponseEnvelope, ServiceStatus, TokenStore,
    DEFAULT_PIPE_NAME, IPC_PROTOCOL_VERSION,
};
use shared::pipe::{run_pipe_server, wake_pipe_server};
use shared::schema::{unix_now_secs, BlocklistConfig, StandDownMode, StandDownState, SCHEMA_VERSION};

const UNINSTALL_STAND_DOWN_TTL_SECS: u64 = 900; // 15 minutes
const MAX_PAUSE_MINUTES: u32 = 24 * 60;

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
}

fn parse_args() -> Result<ServiceConfig, String> {
    let mut console = false;
    let mut pipe_name = DEFAULT_PIPE_NAME.to_string();
    let mut data_dir = PathBuf::from("dev-data");

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--console" => console = true,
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
    })
}

fn print_usage() {
    println!("guard-service (Desktop Guardian)");
    println!("Usage:");
    println!("  guard-service --console [--pipe <name>] [--data-dir <path>]");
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
}

impl GuardState {
    fn new(data_dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&data_dir)?;
        let key_path = data_dir.join("guard.key");
        let key = load_or_create_key(&key_path)?;

        let (config, config_hmac_valid) = load_config(&data_dir.join("blocklist.json"), &key)?;

        Ok(Self {
            data_dir,
            key,
            config,
            config_hmac_valid,
            challenges: ChallengeManager::new(Box::new(ExactTextChallenge::default())),
            tokens: TokenStore::default(),
        })
    }

    fn config_path(&self) -> PathBuf {
        self.data_dir.join("blocklist.json")
    }

    fn stand_down_path(&self) -> PathBuf {
        self.data_dir.join("stand-down.json")
    }

    fn save_config(&mut self) -> io::Result<()> {
        self.config.updated_at = unix_now_secs();
        let envelope = SignedEnvelope::seal(&self.key, &self.config)?;
        let json = serde_json::to_string_pretty(&envelope)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(&self.config_path(), json.as_bytes())?;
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

    fn log_dry_run_hosts_preview(&self) {
        let lines = build_managed_lines(&self.config.blocked_domains);
        println!(
            "[dry-run] Would patch hosts with {} managed line(s) for {} domain(s) (no system files modified).",
            lines.len(),
            self.config.blocked_domains.len()
        );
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
                let paused_until = self.config.paused_until.filter(|&ts| ts > now);
                let active_sd = self
                    .active_stand_down()
                    .map(|sd| format!("{:?} until {}", sd.mode, sd.expires_at));
                Response::Status(ServiceStatus {
                    mode: "console-dry-run".to_string(),
                    dry_run: true,
                    paused: paused_until.is_some(),
                    paused_until,
                    blocked_count: self.config.blocked_domains.len(),
                    blocked_domains: self.config.blocked_domains.clone(),
                    config_hmac_valid: self.config_hmac_valid,
                    active_stand_down: active_sd,
                    data_dir: self.data_dir.display().to_string(),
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
                    println!("[dry-run] Added domain: {canonical}");
                    self.log_dry_run_hosts_preview();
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
                println!("[dry-run] Removed domain: {canonical}");
                self.log_dry_run_hosts_preview();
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
                    "[dry-run] Paused for {minutes} minute(s); signed stand-down written to {}",
                    self.stand_down_path().display()
                );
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
                    "[dry-run] Uninstall stand-down authorized (nonce={}); written to {}",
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

fn load_config(path: &Path, key: &[u8]) -> io::Result<(BlocklistConfig, bool)> {
    if !path.exists() {
        let cfg = BlocklistConfig::default();
        let envelope = SignedEnvelope::seal(key, &cfg)?;
        let json = serde_json::to_string_pretty(&envelope)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(path, json.as_bytes())?;
        return Ok((cfg, true));
    }

    let raw = fs::read_to_string(path)?;
    match serde_json::from_str::<SignedEnvelope>(&raw) {
        Ok(env) => match env.open::<BlocklistConfig>(key) {
            Ok(cfg) => Ok((cfg, true)),
            Err(e) => {
                eprintln!("[warning] Config HMAC verification failed ({e}); starting with default dry-run config.");
                Ok((BlocklistConfig::default(), false))
            }
        },
        Err(e) => {
            eprintln!("[warning] Failed to parse config envelope ({e}); starting with default dry-run config.");
            Ok((BlocklistConfig::default(), false))
        }
    }
}

fn write_atomic(path: &Path, content: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content)?;
    if path.exists() {
        fs::remove_file(path)?;
    }
    fs::rename(tmp, path)?;
    Ok(())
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
        eprintln!("For Phase 1 local dry-run testing, run with: guard-service --console");
        std::process::exit(1);
    }

    let mut state = match GuardState::new(cfg.data_dir.clone()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to initialize service state: {e}");
            std::process::exit(1);
        }
    };

    let _ = ACTIVE_PIPE.set(Mutex::new(cfg.pipe_name.clone()));

    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
    }

    println!("Desktop Guardian service (Phase 1 console dry-run mode)");
    println!("  Pipe:     {}", cfg.pipe_name);
    println!("  Data dir: {}", cfg.data_dir.display());
    println!("  Domains:  {}", state.config.blocked_domains.len());
    println!("  HMAC OK:  {}", state.config_hmac_valid);
    println!("  Note:     Real hosts file, registry, and Windows services are NOT modified.");
    println!("Press Ctrl+C to stop.");

    if let Err(e) = run_pipe_server(&cfg.pipe_name, &STOP_FLAG, |req| state.handle_request(req)) {
        eprintln!("Pipe server error: {e}");
        std::process::exit(1);
    }

    println!("guard-service stopped cleanly.");
}
