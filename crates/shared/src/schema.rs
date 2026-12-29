use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;

fn default_true() -> bool {
    true
}

pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Persisted blocklist configuration stored in JSON and protected by HMAC-SHA256.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlocklistConfig {
    pub schema_version: u32,
    pub blocked_domains: Vec<String>,
    #[serde(default)]
    pub blocked_keywords: Vec<String>,
    #[serde(default)]
    pub blocked_processes: Vec<String>,
    #[serde(default)]
    pub allowed_processes: Vec<String>,
    #[serde(default)]
    pub blocked_url_paths: Vec<String>,
    #[serde(default = "default_true")]
    pub youtube_guard_enabled: bool,
    pub paused_until: Option<u64>,
    pub updated_at: u64,
}

impl Default for BlocklistConfig {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            blocked_domains: Vec::new(),
            blocked_keywords: Vec::new(),
            blocked_processes: Vec::new(),
            allowed_processes: Vec::new(),
            blocked_url_paths: crate::url_path::STEAM_URL_PATH_PRESET
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            youtube_guard_enabled: true,
            paused_until: None,
            updated_at: unix_now_secs(),
        }
    }
}

/// Authorized stand-down mode persisted to disk (HMAC-signed) so pause and
/// uninstall coordination survives `guard-service.exe` stopping.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StandDownMode {
    Pause,
    Uninstall,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StandDownState {
    pub schema_version: u32,
    pub mode: StandDownMode,
    pub issued_at: u64,
    pub expires_at: u64,
    pub nonce: String,
    pub reason: String,
}

impl StandDownState {
    pub fn is_active(&self, now: u64) -> bool {
        now >= self.issued_at && now < self.expires_at
    }
}
