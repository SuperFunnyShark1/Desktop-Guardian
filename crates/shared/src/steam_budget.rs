use serde::{Deserialize, Serialize};

pub const DEFAULT_STEAM_LIMIT_SECS: u64 = 40 * 60; // 40 minutes
pub const DEFAULT_STEAM_WINDOW_SECS: u64 = 6 * 60 * 60; // 6 hours
pub const DEFAULT_STEAM_OVERRIDE_COOLDOWN_SECS: u64 = 7 * 24 * 60 * 60; // 7 days
pub const DEFAULT_STEAM_NORMAL_OVERRIDE_BONUS_SECS: u64 = 60 * 60; // +1 hour
pub const STEAM_BUDGET_SCHEMA_VERSION: u32 = 1;
pub const MAX_STEAM_DELTA_SECS_PER_CALL: u64 = 10;

/// Resolved clock snapshot (UTC epoch + local wall-clock day/time) with source flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalClockInfo {
    pub unix_utc: u64,
    /// Local day of week: `0` = Sunday, `1` = Monday, ..., `5` = Friday, `6` = Saturday.
    pub local_weekday: u8,
    pub local_hour: u8,
    pub local_minute: u8,
    pub local_second: u8,
    pub from_internet: bool,
}

impl LocalClockInfo {
    /// Returns `true` during Friday/Saturday evening window `[19:00, 23:00)`.
    pub fn is_weekend_evening_override_window(&self) -> bool {
        matches!(self.local_weekday, 5 | 6) && (19..23).contains(&self.local_hour)
    }

    /// Seconds remaining until local `23:00:00` on the same day.
    pub fn secs_until_23_00(&self) -> u64 {
        let elapsed_today = u64::from(self.local_hour) * 3600
            + u64::from(self.local_minute) * 60
            + u64::from(self.local_second);
        let target: u64 = 23 * 3600;
        target.saturating_sub(elapsed_today)
    }
}

/// Persisted (HMAC-protected) counter tracking active Steam gameplay time inside
/// a rolling 6-hour reset window (default: 40 min base limit, weekly override).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SteamWatchBudget {
    #[serde(default = "default_steam_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub window_started_at: Option<u64>,
    #[serde(default)]
    pub used_secs: u64,
    #[serde(default = "default_steam_limit_secs")]
    pub limit_secs: u64,
    #[serde(default)]
    pub bonus_secs: u64,
    #[serde(default = "default_steam_window_secs")]
    pub window_secs: u64,
    /// When set, grants an active weekend pass until this UTC epoch (`23:00` local).
    #[serde(default)]
    pub override_until: Option<u64>,
    /// UTC epoch when the weekly override was last activated (persists across 6h resets).
    #[serde(default)]
    pub last_override_at: Option<u64>,
    #[serde(default)]
    pub updated_at: u64,
}

fn default_steam_schema_version() -> u32 {
    STEAM_BUDGET_SCHEMA_VERSION
}

fn default_steam_limit_secs() -> u64 {
    DEFAULT_STEAM_LIMIT_SECS
}

fn default_steam_window_secs() -> u64 {
    DEFAULT_STEAM_WINDOW_SECS
}

impl Default for SteamWatchBudget {
    fn default() -> Self {
        Self {
            schema_version: STEAM_BUDGET_SCHEMA_VERSION,
            window_started_at: None,
            used_secs: 0,
            limit_secs: DEFAULT_STEAM_LIMIT_SECS,
            bonus_secs: 0,
            window_secs: DEFAULT_STEAM_WINDOW_SECS,
            override_until: None,
            last_override_at: None,
            updated_at: 0,
        }
    }
}

impl SteamWatchBudget {
    /// Ensures base policy limits remain aligned with the compiled defaults.
    pub fn normalize_policy(&mut self) {
        self.schema_version = STEAM_BUDGET_SCHEMA_VERSION;
        self.limit_secs = DEFAULT_STEAM_LIMIT_SECS;
        self.window_secs = DEFAULT_STEAM_WINDOW_SECS;
        let eff_limit = self.effective_limit_secs();
        if self.used_secs > eff_limit {
            self.used_secs = eff_limit;
        }
    }

    pub fn effective_limit_secs(&self) -> u64 {
        self.limit_secs.saturating_add(self.bonus_secs)
    }

    /// Expires `override_until` and/or resets the 6-hour gameplay window while
    /// preserving `last_override_at` for the 7-day cooldown.
    pub fn refresh_window(&mut self, now: u64) -> bool {
        let mut changed = false;

        if let Some(until) = self.override_until {
            if now >= until {
                self.override_until = None;
                changed = true;
            }
        }

        if let Some(start) = self.window_started_at {
            if now.saturating_sub(start) >= self.window_secs {
                // Only clear the 6h window once any active weekend override pass ends.
                let pass_active = self.override_until.is_some_and(|u| now < u);
                if !pass_active {
                    self.window_started_at = None;
                    self.used_secs = 0;
                    self.bonus_secs = 0;
                    changed = true;
                }
            }
        }

        if changed {
            self.updated_at = now;
        }
        changed
    }

    /// Records active Steam gameplay seconds (clamped to `MAX_STEAM_DELTA_SECS_PER_CALL`).
    /// Skips incrementing while a weekend `override_until` pass is active.
    pub fn record_play_secs(&mut self, delta_secs: u64, now: u64) -> bool {
        let mut changed = self.refresh_window(now);
        if self.override_until.is_some_and(|u| now < u) {
            return changed;
        }
        let clamped = delta_secs.min(MAX_STEAM_DELTA_SECS_PER_CALL);
        if clamped == 0 {
            return changed;
        }
        if self.window_started_at.is_none() {
            self.window_started_at = Some(now);
            changed = true;
        }
        let eff_limit = self.effective_limit_secs();
        let next = self.used_secs.saturating_add(clamped).min(eff_limit);
        if next != self.used_secs {
            self.used_secs = next;
            changed = true;
        }
        if changed {
            self.updated_at = now;
        }
        changed
    }

    /// Activates the once-per-week Steam override when the current limit is reached.
    /// - Normally: adds `+1 hour` (`bonus_secs += 3600`).
    /// - Friday/Saturday between 19:00 and 22:59 local time: grants play until `23:00:00` local.
    pub fn activate_override(
        &mut self,
        clock: LocalClockInfo,
    ) -> Result<(SteamBudgetStatus, String), String> {
        let now = clock.unix_utc;
        self.refresh_window(now);

        let st = self.status_at(now, None);
        if !st.blocking_active {
            return Err(
                "Steam override can only be used once the current gaming limit is reached."
                    .to_string(),
            );
        }

        if let Some(last) = self.last_override_at {
            let elapsed = now.saturating_sub(last);
            if elapsed < DEFAULT_STEAM_OVERRIDE_COOLDOWN_SECS {
                let rem = DEFAULT_STEAM_OVERRIDE_COOLDOWN_SECS.saturating_sub(elapsed);
                return Err(format!(
                    "Weekly Steam override is on cooldown ({} remaining).",
                    crate::youtube::YoutubeBudgetStatus::format_duration_days_hh_mm(rem)
                ));
            }
        }

        let src_label = if clock.from_internet {
            "internet time"
        } else {
            "local clock fallback"
        };

        let msg = if clock.is_weekend_evening_override_window() {
            let secs_left = clock.secs_until_23_00();
            let until = now.saturating_add(secs_left);
            self.override_until = Some(until);
            self.last_override_at = Some(now);
            self.updated_at = now;
            format!(
                "Weekend Steam override active until 11:00 PM ({} remaining, verified via {src_label}). Next override in 7 days.",
                crate::youtube::YoutubeBudgetStatus::format_duration_hh_mm(secs_left)
            )
        } else {
            self.bonus_secs = self
                .bonus_secs
                .saturating_add(DEFAULT_STEAM_NORMAL_OVERRIDE_BONUS_SECS);
            self.last_override_at = Some(now);
            self.updated_at = now;
            format!(
                "Weekly Steam override activated: +1h added (verified via {src_label}). Next override in 7 days."
            )
        };

        Ok((self.status_at(now, None), msg))
    }

    pub fn status_at(&self, now: u64, playing_game: Option<String>) -> SteamBudgetStatus {
        let active_override_until = self.override_until.filter(|&u| now < u);
        let override_available_at = self.last_override_at.and_then(|last| {
            let avail = last.saturating_add(DEFAULT_STEAM_OVERRIDE_COOLDOWN_SECS);
            (now < avail).then_some(avail)
        });
        let override_available = override_available_at.is_none();

        let window_active = self
            .window_started_at
            .filter(|&start| now.saturating_sub(start) < self.window_secs);

        let (used_secs, eff_limit, window_started_at, resets_at, blocking_active) =
            match (window_active, active_override_until) {
                (Some(start), Some(until)) => (
                    self.used_secs.min(self.effective_limit_secs()),
                    self.effective_limit_secs(),
                    Some(start),
                    Some(start.saturating_add(self.window_secs).max(until)),
                    false,
                ),
                (None, Some(until)) => (0, self.limit_secs, None, Some(until), false),
                (Some(start), None) => {
                    let eff = self.effective_limit_secs();
                    let used = self.used_secs.min(eff);
                    (
                        used,
                        eff,
                        Some(start),
                        Some(start.saturating_add(self.window_secs)),
                        used >= eff,
                    )
                }
                (None, None) => (0, self.limit_secs, None, None, false),
            };

        SteamBudgetStatus {
            used_secs,
            limit_secs: eff_limit,
            base_limit_secs: self.limit_secs,
            window_secs: self.window_secs,
            window_started_at,
            resets_at,
            blocking_active,
            override_until: active_override_until,
            override_available_at,
            override_available,
            playing_game,
        }
    }
}

/// Snapshot of the Steam gameplay budget returned over IPC.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SteamBudgetStatus {
    #[serde(default)]
    pub used_secs: u64,
    #[serde(default = "default_steam_limit_secs")]
    pub limit_secs: u64,
    #[serde(default = "default_steam_limit_secs")]
    pub base_limit_secs: u64,
    #[serde(default = "default_steam_window_secs")]
    pub window_secs: u64,
    #[serde(default)]
    pub window_started_at: Option<u64>,
    #[serde(default)]
    pub resets_at: Option<u64>,
    #[serde(default)]
    pub blocking_active: bool,
    #[serde(default)]
    pub override_until: Option<u64>,
    #[serde(default)]
    pub override_available_at: Option<u64>,
    #[serde(default = "default_true")]
    pub override_available: bool,
    #[serde(default)]
    pub playing_game: Option<String>,
}

fn default_true() -> bool {
    true
}

impl Default for SteamBudgetStatus {
    fn default() -> Self {
        Self {
            used_secs: 0,
            limit_secs: DEFAULT_STEAM_LIMIT_SECS,
            base_limit_secs: DEFAULT_STEAM_LIMIT_SECS,
            window_secs: DEFAULT_STEAM_WINDOW_SECS,
            window_started_at: None,
            resets_at: None,
            blocking_active: false,
            override_until: None,
            override_available_at: None,
            override_available: true,
            playing_game: None,
        }
    }
}

impl SteamBudgetStatus {
    /// Returns `(used_secs, blocking_active, remaining_window_secs)` taking
    /// `resets_at` and `override_until` expiration into account at `now`.
    pub fn effective_at(&self, now: u64) -> (u64, bool, Option<u64>) {
        if let Some(until) = self.override_until {
            if now < until {
                let rem = self.resets_at.map(|r| r.saturating_sub(now));
                return (self.used_secs.min(self.limit_secs), false, rem);
            }
        }
        if let Some(resets_at) = self.resets_at {
            if now >= resets_at {
                return (0, false, None);
            }
            let remaining = resets_at.saturating_sub(now);
            let used = self.used_secs.min(self.limit_secs);
            (used, self.blocking_active || used >= self.limit_secs, Some(remaining))
        } else {
            let used = self.used_secs.min(self.limit_secs);
            (used, self.blocking_active || used >= self.limit_secs, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn max_out_budget(b: &mut SteamWatchBudget, t0: u64) {
        for i in 0..240 {
            b.record_play_secs(10, t0 + i * 10);
        }
    }

    #[test]
    fn accumulates_caps_and_resets_every_6_hours() {
        let mut b = SteamWatchBudget::default();
        let t0 = 5_000_000;
        assert_eq!(b.limit_secs, 2400);
        assert_eq!(b.window_secs, 21_600);

        // Zero delta does not start window
        assert!(!b.record_play_secs(0, t0));
        assert_eq!(b.window_started_at, None);

        // Single call clamped to 10s
        assert!(b.record_play_secs(999, t0));
        assert_eq!(b.used_secs, 10);

        max_out_budget(&mut b, t0 + 10);
        let st = b.status_at(t0 + 2400, Some("Hollow Knight".to_string()));
        assert_eq!(st.used_secs, 2400);
        assert!(st.blocking_active);
        assert_eq!(st.playing_game.as_deref(), Some("Hollow Knight"));

        // Still blocked 1s before 6h
        assert!(!b.refresh_window(t0 + 21_599));
        assert!(b.status_at(t0 + 21_599, None).blocking_active);

        // Resets at 6h
        assert!(b.refresh_window(t0 + 21_600));
        let st_reset = b.status_at(t0 + 21_600, None);
        assert_eq!(st_reset.used_secs, 0);
        assert!(!st_reset.blocking_active);
    }

    #[test]
    fn normal_override_adds_one_hour_outside_weekend_evening() {
        for (weekday, hour, minute) in [
            (0, 20, 0),  // Sunday 8:00 PM
            (1, 14, 0),  // Monday 2:00 PM
            (3, 21, 0),  // Wednesday 9:00 PM
            (5, 18, 59), // Friday 6:59 PM (just before 7 PM)
            (5, 23, 5),  // Friday 11:05 PM (after 11 PM)
            (6, 18, 0),  // Saturday 6:00 PM
        ] {
            let mut b = SteamWatchBudget::default();
            let t0 = 6_000_000;
            max_out_budget(&mut b, t0);
            let now = t0 + 2400;

            let (st, msg) = b
                .activate_override(LocalClockInfo {
                    unix_utc: now,
                    local_weekday: weekday,
                    local_hour: hour,
                    local_minute: minute,
                    local_second: 0,
                    from_internet: true,
                })
                .expect("override should succeed");

            assert!(!st.blocking_active);
            assert_eq!(st.limit_secs, 2400 + 3600);
            assert_eq!(st.override_until, None);
            assert!(!st.override_available);
            assert!(msg.contains("+1h"));

            // Weekly cooldown enforced
            max_out_budget(&mut b, now + 10);
            for i in 0..360 {
                b.record_play_secs(10, now + 10 + i * 10);
            }
            assert!(b
                .activate_override(LocalClockInfo {
                    unix_utc: now + 3700,
                    local_weekday: weekday,
                    local_hour: hour,
                    local_minute: minute,
                    local_second: 0,
                    from_internet: true,
                })
                .is_err());
        }
    }

    #[test]
    fn weekend_evening_override_allows_until_11_pm_then_reblocks_and_cools_down() {
        // Friday 7:30 PM -> 3h 30m until 11:00 PM
        let mut fri = SteamWatchBudget::default();
        let t0 = 7_000_000;
        max_out_budget(&mut fri, t0);
        let now_fri = t0 + 2400;
        let (st, msg) = fri
            .activate_override(LocalClockInfo {
                unix_utc: now_fri,
                local_weekday: 5,
                local_hour: 19,
                local_minute: 30,
                local_second: 0,
                from_internet: true,
            })
            .unwrap();
        let expected_until = now_fri + (3 * 3600 + 30 * 60);
        assert_eq!(st.override_until, Some(expected_until));
        assert!(!st.blocking_active);
        assert!(msg.contains("11:00 PM"));

        // Gameplay during weekend pass does not increment counter or block
        assert!(!fri.record_play_secs(10, now_fri + 600));
        assert_eq!(fri.used_secs, 2400);
        assert!(!fri.status_at(expected_until - 1, None).blocking_active);

        // At 11:00 PM sharp, pass expires and blocking resumes
        assert!(fri.refresh_window(expected_until));
        let st_after = fri.status_at(expected_until, None);
        assert_eq!(st_after.override_until, None);
        // Because now > t0 + 6h? Wait: t0 + 2400 + 12600 = t0 + 15000 < t0 + 21600 -> still inside 6h window -> blocked!
        assert!(st_after.blocking_active);

        // Saturday 9:15 PM -> 1h 45m until 11:00 PM
        let mut sat = SteamWatchBudget::default();
        max_out_budget(&mut sat, t0);
        let now_sat = t0 + 2400;
        let (st_sat, _) = sat
            .activate_override(LocalClockInfo {
                unix_utc: now_sat,
                local_weekday: 6,
                local_hour: 21,
                local_minute: 15,
                local_second: 0,
                from_internet: false,
            })
            .unwrap();
        assert_eq!(st_sat.override_until, Some(now_sat + (1 * 3600 + 45 * 60)));

        // Cooldown lasts 7 full days even across 6h resets
        let day6 = now_sat + 6 * 24 * 3600;
        assert!(sat.refresh_window(day6));
        assert!(!sat.status_at(day6, None).override_available);
        let day7 = now_sat + 7 * 24 * 3600;
        assert!(sat.status_at(day7, None).override_available);
    }

    #[test]
    fn override_rejected_before_limit_reached() {
        let mut b = SteamWatchBudget::default();
        b.record_play_secs(10, 1000);
        assert!(b
            .activate_override(LocalClockInfo {
                unix_utc: 1010,
                local_weekday: 5,
                local_hour: 20,
                local_minute: 0,
                local_second: 0,
                from_internet: true,
            })
            .is_err());
    }
}
