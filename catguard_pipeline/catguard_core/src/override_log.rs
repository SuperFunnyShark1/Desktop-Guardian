//! Append-only JSONL logger recording user mistake reports and manual overrides
//! for later retraining and threshold tuning.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

/// Single override/mistake record appended as one JSON line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverrideEntry {
    pub timestamp: String,
    pub video_id: String,
    #[serde(default)]
    pub channel_id: Option<String>,
    /// Model verdict (`true` = unproductive/block, `false` = productive/allow).
    pub predicted_block: bool,
    /// User-corrected verdict (`true` = unproductive/block, `false` = productive/allow).
    pub user_block: bool,
    #[serde(default)]
    pub bundle_version: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

impl OverrideEntry {
    pub fn new(
        video_id: impl Into<String>,
        channel_id: Option<String>,
        predicted_block: bool,
        user_block: bool,
        bundle_version: Option<String>,
        note: Option<String>,
    ) -> Self {
        Self {
            timestamp: Utc::now().to_rfc3339(),
            video_id: video_id.into(),
            channel_id,
            predicted_block,
            user_block,
            bundle_version,
            note,
        }
    }
}

/// Append-only JSONL override logger.
#[derive(Debug, Clone)]
pub struct OverrideLogger {
    path: PathBuf,
}

impl OverrideLogger {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends `entry` as a single valid JSON line ending in `\n`.
    pub fn append(&self, entry: &OverrideEntry) -> Result<(), String> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create override log dir '{}': {e}", parent.display()))?;
        }
        let mut line = serde_json::to_string(entry)
            .map_err(|e| format!("failed to serialize override entry: {e}"))?;
        line.push('\n');

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("failed to open override log '{}': {e}", self.path.display()))?;

        file.write_all(line.as_bytes())
            .map_err(|e| format!("failed to write override log '{}': {e}", self.path.display()))?;
        file.flush()
            .map_err(|e| format!("failed to flush override log '{}': {e}", self.path.display()))?;
        Ok(())
    }

    /// Reads all valid JSON lines from the log file.
    pub fn read_entries(&self) -> Result<Vec<OverrideEntry>, String> {
        let content = fs::read_to_string(&self.path)
            .map_err(|e| format!("failed to read override log '{}': {e}", self.path.display()))?;
        let mut entries = Vec::new();
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let entry: OverrideEntry = serde_json::from_str(trimmed).map_err(|e| {
                format!("invalid JSON on line {} of '{}': {e}", idx + 1, self.path.display())
            })?;
            entries.push(entry);
        }
        Ok(entries)
    }
}
