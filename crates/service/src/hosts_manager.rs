use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use shared::hmac_util::SignedEnvelope;
use shared::hosts::{build_managed_lines, patch_hosts, remove_managed_section};
use shared::schema::unix_now_secs;

#[cfg(windows)]
use std::ffi::OsStr;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const REPLACE_MAX_ATTEMPTS: usize = 5;
const REPLACE_INITIAL_BACKOFF_MS: u64 = 50;

/// Returns the default Windows `hosts` file path (`%SystemRoot%\System32\drivers\etc\hosts`).
pub fn default_windows_hosts_path() -> PathBuf {
    let sys_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    sys_root.join("System32").join("drivers").join("etc").join("hosts")
}

/// Writes `content` to `path` atomically by writing a sibling temp file,
/// syncing it to disk, and replacing the target in place.
pub fn write_atomic(path: &Path, content: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let tmp = parent.join(format!("{file_name}.dg.{}.tmp", std::process::id()));

    let write_res = (|| -> io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(content)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }

    if let Err(e) = replace_file_atomic(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }

    Ok(())
}

#[cfg(windows)]
fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn is_transient_replace_error(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(not(windows))]
fn is_transient_replace_error(_err: &io::Error) -> bool {
    false
}

/// Replaces `target` with `tmp` atomically while retrying transient sharing/lock
/// violations (e.g., DNS Client or AV scanning `hosts`). When `target` already
/// exists on Windows, `ReplaceFileW` is used so the original file's ACLs,
/// ownership, and metadata are preserved.
#[cfg(windows)]
fn replace_file_atomic(tmp: &Path, target: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, ReplaceFileW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        REPLACEFILE_WRITE_THROUGH,
    };

    let tmp_w = to_wide_null(tmp.as_os_str());
    let target_w = to_wide_null(target.as_os_str());

    let mut backoff_ms = REPLACE_INITIAL_BACKOFF_MS;
    for attempt in 1..=REPLACE_MAX_ATTEMPTS {
        let ok = if target.exists() {
            unsafe {
                ReplaceFileW(
                    target_w.as_ptr(),
                    tmp_w.as_ptr(),
                    std::ptr::null(),
                    REPLACEFILE_WRITE_THROUGH,
                    std::ptr::null(),
                    std::ptr::null(),
                )
            }
        } else {
            unsafe {
                MoveFileExW(
                    tmp_w.as_ptr(),
                    target_w.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            }
        };

        if ok != 0 {
            return Ok(());
        }

        let err = io::Error::last_os_error();
        if attempt < REPLACE_MAX_ATTEMPTS && is_transient_replace_error(&err) {
            thread::sleep(Duration::from_millis(backoff_ms));
            backoff_ms = (backoff_ms * 2).min(800);
            continue;
        }
        return Err(err);
    }

    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!("exhausted retries replacing {}", target.display()),
    ))
}

#[cfg(not(windows))]
fn replace_file_atomic(tmp: &Path, target: &Path) -> io::Result<()> {
    fs::rename(tmp, target)
}

/// Runs `ipconfig /flushdns` silently (no console flash) on Windows.
pub fn flush_dns_cache() -> io::Result<()> {
    let mut cmd = Command::new("ipconfig");
    cmd.arg("/flushdns");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let output = cmd.output()?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!(
                "ipconfig /flushdns failed (status={}): {} {}",
                output.status,
                stdout.trim(),
                stderr.trim()
            ),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostsBackup {
    pub hosts_path: String,
    pub original_content: String,
    pub captured_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostsMode {
    DryRun,
    Live,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostsSyncResult {
    DryRun {
        managed_lines: usize,
        domain_count: usize,
    },
    Unchanged,
    Updated {
        managed_lines: usize,
        flushed_dns: bool,
    },
    RestoredFromBackup {
        managed_lines: usize,
        flushed_dns: bool,
    },
}

impl HostsSyncResult {
    pub fn summary(&self) -> String {
        match self {
            Self::DryRun {
                managed_lines,
                domain_count,
            } => format!("dry-run ({managed_lines} managed line(s) for {domain_count} domain(s))"),
            Self::Unchanged => "in-sync".to_string(),
            Self::Updated {
                managed_lines,
                flushed_dns,
            } => format!("updated ({managed_lines} managed line(s), flushdns={flushed_dns})"),
            Self::RestoredFromBackup {
                managed_lines,
                flushed_dns,
            } => format!(
                "restored-from-backup ({managed_lines} managed line(s), flushdns={flushed_dns})"
            ),
        }
    }
}

pub struct HostsManager {
    mode: HostsMode,
    hosts_path: PathBuf,
    backup_path: PathBuf,
    flush_dns: bool,
    last_status: String,
}

impl HostsManager {
    pub fn dry_run(hosts_path: PathBuf, backup_path: PathBuf) -> Self {
        Self {
            mode: HostsMode::DryRun,
            hosts_path,
            backup_path,
            flush_dns: false,
            last_status: "dry-run (not applied)".to_string(),
        }
    }

    pub fn live(hosts_path: PathBuf, backup_path: PathBuf, flush_dns: bool) -> Self {
        Self {
            mode: HostsMode::Live,
            hosts_path,
            backup_path,
            flush_dns,
            last_status: "pending initial sync".to_string(),
        }
    }

    pub fn mode(&self) -> HostsMode {
        self.mode
    }

    pub fn hosts_path(&self) -> &Path {
        &self.hosts_path
    }

    #[allow(dead_code)]
    pub fn backup_path(&self) -> &Path {
        &self.backup_path
    }

    pub fn last_status(&self) -> &str {
        &self.last_status
    }

    /// Captures an HMAC-signed baseline backup of the clean (managed-block-stripped)
    /// `hosts` file **only** when no backup file exists yet.
    ///
    /// Safety guarantees:
    /// - If `backup_path` already exists—even if its HMAC fails—this method
    ///   NEVER overwrites it (returns an error so tampering is surfaced).
    /// - Refuses to capture an empty or whitespace-only `hosts` file as the
    ///   baseline.
    pub fn ensure_backup(&self, key: &[u8]) -> io::Result<bool> {
        if self.mode == HostsMode::DryRun {
            return Ok(false);
        }

        if self.backup_path.exists() {
            // Validate existing backup; never overwrite a tampered/corrupted backup.
            let _ = self.load_backup(key)?;
            return Ok(false);
        }

        self.capture_backup_inner(key)
    }

    /// Explicitly refreshes the HMAC-signed clean baseline backup from the
    /// current `hosts` file (still refusing empty/whitespace-only content).
    #[allow(dead_code)]
    pub fn capture_backup_force(&self, key: &[u8]) -> io::Result<()> {
        if self.mode == HostsMode::DryRun {
            return Ok(());
        }
        let _ = self.capture_backup_inner(key)?;
        Ok(())
    }

    fn capture_backup_inner(&self, key: &[u8]) -> io::Result<bool> {
        if !self.hosts_path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "hosts target {} does not exist and no valid backup is available",
                    self.hosts_path.display()
                ),
            ));
        }

        let current = fs::read_to_string(&self.hosts_path)?;
        let clean = remove_managed_section(&current);
        if clean.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "refusing to capture empty hosts file {} as baseline backup",
                    self.hosts_path.display()
                ),
            ));
        }

        let backup = HostsBackup {
            hosts_path: self.hosts_path.display().to_string(),
            original_content: clean,
            captured_at: unix_now_secs(),
        };
        let env = SignedEnvelope::seal(key, &backup)?;
        let json = serde_json::to_string_pretty(&env)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(&self.backup_path, json.as_bytes())?;
        Ok(true)
    }

    pub fn load_backup(&self, key: &[u8]) -> io::Result<HostsBackup> {
        let raw = fs::read_to_string(&self.backup_path)?;
        let env: SignedEnvelope = serde_json::from_str(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        env.open(key)
    }

    /// Idempotently applies the managed `hosts` section for `domains`.
    ///
    /// Pass an empty slice `&[]` while paused to suspend blocking without
    /// altering non-managed lines. Only runs `ipconfig /flushdns` when the file
    /// contents actually change.
    pub fn apply(&mut self, key: &[u8], domains: &[String]) -> io::Result<HostsSyncResult> {
        let managed_lines = build_managed_lines(domains).len();

        if self.mode == HostsMode::DryRun {
            let res = HostsSyncResult::DryRun {
                managed_lines,
                domain_count: domains.len(),
            };
            self.last_status = res.summary();
            return Ok(res);
        }

        let result = if !self.hosts_path.exists() {
            let backup = self.load_backup(key)?;
            let patched = patch_hosts(&backup.original_content, domains);
            write_atomic(&self.hosts_path, patched.as_bytes())?;
            let flushed_dns = self.maybe_flush_dns()?;
            HostsSyncResult::RestoredFromBackup {
                managed_lines,
                flushed_dns,
            }
        } else {
            let _ = self.ensure_backup(key)?;
            let current = fs::read_to_string(&self.hosts_path)?;
            let patched = patch_hosts(&current, domains);
            if patched == current {
                HostsSyncResult::Unchanged
            } else {
                write_atomic(&self.hosts_path, patched.as_bytes())?;
                let flushed_dns = self.maybe_flush_dns()?;
                HostsSyncResult::Updated {
                    managed_lines,
                    flushed_dns,
                }
            }
        };

        self.last_status = result.summary();
        Ok(result)
    }

    fn maybe_flush_dns(&self) -> io::Result<bool> {
        if !self.flush_dns {
            return Ok(false);
        }
        flush_dns_cache()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::hmac_util::{generate_key, generate_nonce_hex};
    use shared::hosts::{BEGIN_MARKER, END_MARKER};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let nonce = generate_nonce_hex().unwrap();
            let dir = std::env::temp_dir().join(format!("{prefix}-{nonce}"));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn live_apply_is_idempotent_backs_up_and_recovers_from_tamper() {
        let dir = TempDir::new("dg-hosts-test");
        let hosts_path = dir.0.join("hosts");
        let backup_path = dir.0.join("hosts.backup.json");
        let key = generate_key().unwrap();

        let original = "# Windows hosts\r\n127.0.0.1 localhost\r\n";
        fs::write(&hosts_path, original).unwrap();

        let mut mgr = HostsManager::live(hosts_path.clone(), backup_path.clone(), false);
        let domains = vec!["example.com".to_string()];

        // First apply creates backup and writes managed block
        let r1 = mgr.apply(&key, &domains).unwrap();
        assert!(matches!(
            r1,
            HostsSyncResult::Updated {
                managed_lines: 4,
                flushed_dns: false
            }
        ));
        assert!(backup_path.exists());
        let backup = mgr.load_backup(&key).unwrap();
        assert_eq!(backup.original_content, original);

        let content_after_first = fs::read_to_string(&hosts_path).unwrap();
        assert!(content_after_first.contains("0.0.0.0 example.com\r\n"));
        assert!(content_after_first.contains(":: example.com\r\n"));
        assert!(content_after_first.contains("0.0.0.0 www.example.com\r\n"));
        assert!(content_after_first.contains(":: www.example.com\r\n"));
        assert_eq!(content_after_first.matches(BEGIN_MARKER).count(), 1);
        assert_eq!(content_after_first.matches(END_MARKER).count(), 1);

        // Second apply is idempotent (no rewrite)
        let r2 = mgr.apply(&key, &domains).unwrap();
        assert_eq!(r2, HostsSyncResult::Unchanged);

        // Simulate user tampering by stripping the managed block
        fs::write(&hosts_path, original).unwrap();
        let r3 = mgr.apply(&key, &domains).unwrap();
        assert!(matches!(
            r3,
            HostsSyncResult::Updated {
                managed_lines: 4,
                flushed_dns: false
            }
        ));
        assert_eq!(fs::read_to_string(&hosts_path).unwrap(), content_after_first);

        // Simulate file deletion -> restores from HMAC-signed backup
        fs::remove_file(&hosts_path).unwrap();
        let r4 = mgr.apply(&key, &domains).unwrap();
        assert!(matches!(
            r4,
            HostsSyncResult::RestoredFromBackup {
                managed_lines: 4,
                flushed_dns: false
            }
        ));
        assert_eq!(fs::read_to_string(&hosts_path).unwrap(), content_after_first);

        // Simulate pause (empty domain list) -> cleanly strips managed section
        let r5 = mgr.apply(&key, &[]).unwrap();
        assert!(matches!(
            r5,
            HostsSyncResult::Updated {
                managed_lines: 0,
                flushed_dns: false
            }
        ));
        assert_eq!(fs::read_to_string(&hosts_path).unwrap(), original);
    }

    #[test]
    fn dry_run_does_not_create_or_modify_files() {
        let dir = TempDir::new("dg-hosts-dry");
        let hosts_path = dir.0.join("hosts");
        let backup_path = dir.0.join("hosts.backup.json");
        let key = generate_key().unwrap();

        let mut mgr = HostsManager::dry_run(hosts_path.clone(), backup_path.clone());
        let res = mgr.apply(&key, &["example.com".to_string()]).unwrap();
        assert_eq!(
            res,
            HostsSyncResult::DryRun {
                managed_lines: 4,
                domain_count: 1
            }
        );
        assert!(!hosts_path.exists());
        assert!(!backup_path.exists());
    }

    #[test]
    fn detects_tampered_backup_hmac_and_never_overwrites_it() {
        let dir = TempDir::new("dg-hosts-hmac");
        let hosts_path = dir.0.join("hosts");
        let backup_path = dir.0.join("hosts.backup.json");
        let key = generate_key().unwrap();

        fs::write(&hosts_path, "127.0.0.1 localhost\r\n").unwrap();
        let mut mgr = HostsManager::live(hosts_path.clone(), backup_path.clone(), false);
        assert!(mgr.ensure_backup(&key).unwrap());

        let tampered = fs::read_to_string(&backup_path)
            .unwrap()
            .replace("localhost", "evilhost");
        fs::write(&backup_path, &tampered).unwrap();

        assert!(mgr.load_backup(&key).is_err());
        // ensure_backup and apply must NOT silently replace the tampered backup
        assert!(mgr.ensure_backup(&key).is_err());
        assert!(mgr.apply(&key, &["example.com".to_string()]).is_err());
        assert_eq!(fs::read_to_string(&backup_path).unwrap(), tampered);

        // Explicit force capture refreshes baseline intentionally
        mgr.capture_backup_force(&key).unwrap();
        assert_eq!(
            mgr.load_backup(&key).unwrap().original_content,
            "127.0.0.1 localhost\r\n"
        );
    }

    #[test]
    fn refuses_empty_hosts_file_as_baseline_backup() {
        let dir = TempDir::new("dg-hosts-empty");
        let hosts_path = dir.0.join("hosts");
        let backup_path = dir.0.join("hosts.backup.json");
        let key = generate_key().unwrap();

        fs::write(&hosts_path, "   \r\n\t\r\n").unwrap();
        let mgr = HostsManager::live(hosts_path, backup_path.clone(), false);
        assert!(mgr.ensure_backup(&key).is_err());
        assert!(!backup_path.exists());
    }
}
