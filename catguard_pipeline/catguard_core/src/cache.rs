//! Channel context score cache implementations keyed by `(channel_id, bundle_version)`.

use std::collections::HashMap;
use std::sync::RwLock;

use crate::models::ChannelCacheEntry;
use crate::traits::ScoreCache;

/// Thread-safe in-memory [`ScoreCache`] backed by a `HashMap`.
#[derive(Debug, Default)]
pub struct InMemoryScoreCache {
    map: RwLock<HashMap<(String, String), ChannelCacheEntry>>,
}

impl InMemoryScoreCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.map.read().map(|m| m.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl ScoreCache for InMemoryScoreCache {
    fn get(
        &self,
        channel_id: &str,
        bundle_version: &str,
    ) -> Result<Option<ChannelCacheEntry>, String> {
        let guard = self
            .map
            .read()
            .map_err(|_| "in-memory cache lock poisoned".to_string())?;
        Ok(guard
            .get(&(channel_id.to_string(), bundle_version.to_string()))
            .cloned())
    }

    fn put(&self, entry: &ChannelCacheEntry) -> Result<(), String> {
        let mut guard = self
            .map
            .write()
            .map_err(|_| "in-memory cache lock poisoned".to_string())?;
        guard.insert(
            (entry.channel_id.clone(), entry.bundle_version.clone()),
            entry.clone(),
        );
        Ok(())
    }
}

#[cfg(feature = "sqlite-cache")]
pub use sqlite::SqliteScoreCache;

#[cfg(feature = "sqlite-cache")]
mod sqlite {
    use std::path::Path;
    use std::sync::Mutex;

    use rusqlite::{Connection, OptionalExtension, params};

    use crate::models::{ChannelCacheEntry, SampledScore};
    use crate::traits::ScoreCache;

    /// Persistent SQLite [`ScoreCache`] (bundled SQLite via `rusqlite`) keyed by
    /// `(channel_id, bundle_version)`.
    pub struct SqliteScoreCache {
        conn: Mutex<Connection>,
    }

    impl SqliteScoreCache {
        /// Opens (or creates) a SQLite cache database at `path` in WAL mode.
        pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
            let conn = Connection::open(path.as_ref())
                .map_err(|e| format!("failed to open sqlite cache '{}': {e}", path.as_ref().display()))?;
            let _ = conn.pragma_update(None, "journal_mode", "WAL");
            Self::init(conn)
        }

        /// Opens an ephemeral in-memory SQLite cache (useful for tests).
        pub fn open_in_memory() -> Result<Self, String> {
            let conn = Connection::open_in_memory()
                .map_err(|e| format!("failed to open in-memory sqlite cache: {e}"))?;
            Self::init(conn)
        }

        fn init(conn: Connection) -> Result<Self, String> {
            conn.execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS channel_score_cache (
                    channel_id TEXT NOT NULL,
                    bundle_version TEXT NOT NULL,
                    samples_json TEXT NOT NULL,
                    mean_logit REAL NOT NULL,
                    std_logit REAL NOT NULL,
                    frac_unproductive REAL NOT NULL,
                    cached_at INTEGER NOT NULL,
                    PRIMARY KEY (channel_id, bundle_version)
                );
                "#,
            )
            .map_err(|e| format!("failed to initialize sqlite cache schema: {e}"))?;
            Ok(Self {
                conn: Mutex::new(conn),
            })
        }
    }

    impl ScoreCache for SqliteScoreCache {
        fn get(
            &self,
            channel_id: &str,
            bundle_version: &str,
        ) -> Result<Option<ChannelCacheEntry>, String> {
            let conn = self
                .conn
                .lock()
                .map_err(|_| "sqlite cache mutex poisoned".to_string())?;
            let row: Option<(String, f32, f32, f32, i64)> = conn
                .query_row(
                    r#"
                    SELECT samples_json, mean_logit, std_logit, frac_unproductive, cached_at
                    FROM channel_score_cache
                    WHERE channel_id = ?1 AND bundle_version = ?2
                    "#,
                    params![channel_id, bundle_version],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .map_err(|e| format!("sqlite cache query failed: {e}"))?;

            let Some((samples_json, mean_logit, std_logit, frac_unproductive, cached_at)) = row
            else {
                return Ok(None);
            };

            let samples: Vec<SampledScore> = serde_json::from_str(&samples_json)
                .map_err(|e| format!("corrupt samples_json in sqlite cache: {e}"))?;

            Ok(Some(ChannelCacheEntry {
                channel_id: channel_id.to_string(),
                bundle_version: bundle_version.to_string(),
                samples,
                mean_logit,
                std_logit,
                frac_unproductive,
                cached_at,
            }))
        }

        fn put(&self, entry: &ChannelCacheEntry) -> Result<(), String> {
            let samples_json = serde_json::to_string(&entry.samples)
                .map_err(|e| format!("failed to serialize cache samples: {e}"))?;
            let conn = self
                .conn
                .lock()
                .map_err(|_| "sqlite cache mutex poisoned".to_string())?;
            conn.execute(
                r#"
                INSERT INTO channel_score_cache (
                    channel_id, bundle_version, samples_json,
                    mean_logit, std_logit, frac_unproductive, cached_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                ON CONFLICT(channel_id, bundle_version) DO UPDATE SET
                    samples_json = excluded.samples_json,
                    mean_logit = excluded.mean_logit,
                    std_logit = excluded.std_logit,
                    frac_unproductive = excluded.frac_unproductive,
                    cached_at = excluded.cached_at
                "#,
                params![
                    entry.channel_id,
                    entry.bundle_version,
                    samples_json,
                    entry.mean_logit,
                    entry.std_logit,
                    entry.frac_unproductive,
                    entry.cached_at
                ],
            )
            .map_err(|e| format!("sqlite cache insert failed: {e}"))?;
            Ok(())
        }
    }
}
