use serde::{Deserialize, Serialize};

pub const YOUTUBE_VIDEO_ID_LEN: usize = 11;
pub const DEFAULT_YT_UNPRODUCTIVE_LIMIT_SECS: u64 = 40 * 60; // 40 minutes
pub const DEFAULT_YT_BUDGET_WINDOW_SECS: u64 = 6 * 60 * 60; // 6 hours
pub const DEFAULT_YT_OVERRIDE_COOLDOWN_SECS: u64 = 4 * 24 * 60 * 60; // 4 days
pub const YT_BUDGET_SCHEMA_VERSION: u32 = 1;
pub const MAX_WATCH_DELTA_SECS_PER_CALL: u64 = 60;

const YOUTUBE_HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtube-nocookie.com",
    "www.youtube-nocookie.com",
];

/// Curated YouTube proxy front-ends, web downloaders, and desktop client portals
/// automatically blocked via `hosts` and the browser watcher when YouTube AI
/// Guard is enabled.
///
/// NOTE: Must NEVER include `youtube.com`, `www.youtube.com`, `youtu.be`,
/// `i.ytimg.com`, or `googlevideo.com` so `youtube_fetch.rs` and allowed
/// educational videos continue working.
pub const YOUTUBE_PROXY_DOMAINS: &[&str] = &[
    "yewtu.be",
    "invidious.io",
    "redirect.invidious.io",
    "invidious.nerdvpn.de",
    "inv.nadeko.net",
    "invidious.jing.rocks",
    "iv.ggtyler.dev",
    "inv.tux.pizza",
    "vid.puffyan.us",
    "invidious.fdn.fr",
    "invidious.perennialte.ch",
    "invidious.privacyredirect.com",
    "inv.vern.cc",
    "yt.artemislena.eu",
    "yt.cdaut.de",
    "invidious.protokolla.fi",
    "invidious.drgns.space",
    "invidious.einfachzocken.eu",
    "iv.melmac.space",
    "invidious.private.coffee",
    "inv.us.projectsegfau.lt",
    "invidious.org",
    "piped.video",
    "piped.kavin.rocks",
    "piped.adminforge.de",
    "piped.privacydev.net",
    "piped.projectsegfau.lt",
    "piped.smnz.de",
    "piped.mha.fi",
    "piped.lunar.icu",
    "piped.hostux.net",
    "piped.syncpundit.io",
    "skipcut.com",
    "poketube.fun",
    "viewpure.com",
    "safeshare.tv",
    "video.link",
    "hooktube.com",
    "cloudtube.cadence.moe",
    "materialious.com",
    "cobalt.tools",
    "y2mate.com",
    "ssyoutube.com",
    "savefrom.net",
    "en.savefrom.net",
    "9xbuddy.com",
    "loader.to",
    "freetubeapp.io",
    "grayjay.app",
];

/// Complete YouTube infrastructure domains added only if the user explicitly
/// places `youtube.com` into their blocked domains list.
pub const YOUTUBE_INFRA_DOMAINS: &[&str] = &[
    "youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtu.be",
    "youtube-nocookie.com",
    "youtubei.googleapis.com",
    "googlevideo.com",
    "ytimg.com",
    "i.ytimg.com",
    "s.ytimg.com",
    "yt3.ggpht.com",
];

const PROXY_SAFE_EXCLUDED_HOSTS: &[&str] = &[
    "github.com",
    "gitlab.com",
    "google.com",
    "reddit.com",
    "wikipedia.org",
    "stackoverflow.com",
    "docs.rs",
    "crates.io",
];

const PROXY_HOST_TOKENS: &[&str] = &[
    "invidious",
    "yewtu",
    "piped",
    "poketube",
    "skipcut",
    "cloudtube",
    "materialious",
    "hooktube",
];

/// Builds the effective domain list synced to the Windows `hosts` file.
///
/// Merges `YOUTUBE_PROXY_DOMAINS` automatically when `youtube_guard_enabled`
/// is active, and expands `YOUTUBE_INFRA_DOMAINS` if `youtube.com` is in
/// `user_domains`. Never blocks `youtube.com` or `i.ytimg.com` unless
/// explicitly configured by the user.
pub fn expand_effective_blocked_domains(
    user_domains: &[String],
    youtube_guard_enabled: bool,
) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    let mut user_blocks_youtube = false;

    for raw in user_domains {
        if let Ok(norm) = crate::domain::normalize_domain(raw) {
            if norm == "youtube.com" {
                user_blocks_youtube = true;
            }
            set.insert(norm);
        }
    }

    if youtube_guard_enabled {
        for &proxy in YOUTUBE_PROXY_DOMAINS {
            if let Ok(norm) = crate::domain::normalize_domain(proxy) {
                set.insert(norm);
            }
        }
    }

    if user_blocks_youtube {
        for &infra in YOUTUBE_INFRA_DOMAINS {
            if let Ok(norm) = crate::domain::normalize_domain(infra) {
                set.insert(norm);
            }
        }
    }

    set.into_iter().collect()
}

fn split_host_and_rest(raw_url: &str) -> Option<(String, &str)> {
    let mut s = raw_url.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }

    if let Some(pos) = s.find("://") {
        let scheme = &s[..pos];
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        s = &s[pos + 3..];
    }

    if let Some(pos) = s.find('#') {
        s = &s[..pos];
    }

    let (authority, rest) = match s.find(['/', '?']) {
        Some(pos) => (&s[..pos], &s[pos..]),
        None => (s, ""),
    };

    let host_part = match authority.rfind('@') {
        Some(pos) => &authority[pos + 1..],
        None => authority,
    };

    let host_no_port = if host_part.starts_with('[') || host_part.contains(']') {
        return None;
    } else if let Some(pos) = host_part.rfind(':') {
        let port = &host_part[pos + 1..];
        if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
            &host_part[..pos]
        } else {
            host_part
        }
    } else {
        host_part
    };

    let host = host_no_port.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') {
        return None;
    }
    Some((host, rest))
}

fn host_matches_domain_or_subdomain(host: &str, domain: &str) -> bool {
    let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    !d.is_empty() && (host == d || host.ends_with(&format!(".{d}")))
}

/// Returns `true` when `host` is a known or heuristic YouTube proxy front-end,
/// web downloader, or client portal.
pub fn is_youtube_proxy_host(host: &str) -> bool {
    let clean = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let clean = clean.strip_prefix("www.").unwrap_or(&clean);
    if clean.is_empty() || !clean.contains('.') {
        return false;
    }
    if PROXY_SAFE_EXCLUDED_HOSTS
        .iter()
        .any(|safe| host_matches_domain_or_subdomain(clean, safe))
    {
        return false;
    }
    if YOUTUBE_PROXY_DOMAINS
        .iter()
        .any(|proxy| host_matches_domain_or_subdomain(clean, proxy))
    {
        return true;
    }
    if clean.starts_with("inv.") || clean.starts_with("piped.") {
        return true;
    }
    PROXY_HOST_TOKENS.iter().any(|tok| clean.contains(tok))
}

/// Returns `true` when `raw_url` points to a YouTube proxy front-end or web downloader.
pub fn is_youtube_proxy_url(raw_url: &str) -> bool {
    let Some((host, _)) = split_host_and_rest(raw_url) else {
        return false;
    };
    is_youtube_proxy_host(&host)
}

/// Returns `true` if `id` is a valid 11-character YouTube video ID (`[A-Za-z0-9_-]{11}`).
pub fn is_valid_youtube_video_id(id: &str) -> bool {
    id.len() == YOUTUBE_VIDEO_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Extracts an 11-character YouTube video ID from a browser address-bar URL.
///
/// Accepts optional `http://` / `https://` schemes and supports:
/// - `youtube.com/watch?v=<id>` (and `www.`, `m.`, `music.`, `youtube-nocookie.com`)
/// - `youtube.com/shorts/<id>`, `/live/<id>`, `/embed/<id>`, `/v/<id>`, `/e/<id>`
/// - `youtu.be/<id>` (and `m.youtu.be/<id>`)
/// - Known/heuristic YouTube proxy front-ends (Invidious/Piped `/watch?v=<id>`,
///   `/shorts/<id>`, `/live/<id>`, `/embed/<id>`, `/v/<id>`, `/latest_version?id=<id>`)
///
/// Returns `None` for non-video YouTube pages (`/`, `/results`, `/feed/*`, `/@channel`,
/// `/playlist?list=...`) and non-YouTube domains.
pub fn extract_youtube_video_id(raw_url: &str) -> Option<String> {
    let (host, rest) = split_host_and_rest(raw_url)?;

    let (path, query) = match rest.find('?') {
        Some(pos) => (&rest[..pos], &rest[pos + 1..]),
        None => (rest, ""),
    };

    if host == "youtu.be" || host == "m.youtu.be" {
        let seg = path.trim_start_matches('/').split('/').next()?;
        return is_valid_youtube_video_id(seg).then(|| seg.to_string());
    }

    let is_official_yt = YOUTUBE_HOSTS.iter().any(|h| *h == host);
    let is_proxy_yt = !is_official_yt && is_youtube_proxy_host(&host);
    if !is_official_yt && !is_proxy_yt {
        return None;
    }

    let trimmed_path = path.trim_end_matches('/');
    if trimmed_path.eq_ignore_ascii_case("/watch") {
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "v" {
                    let id = v.trim();
                    if is_valid_youtube_video_id(id) {
                        return Some(id.to_string());
                    }
                    return None;
                }
            }
        }
        return None;
    }

    if is_proxy_yt && trimmed_path.eq_ignore_ascii_case("/latest_version") {
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "id" {
                    let id = v.trim();
                    if is_valid_youtube_video_id(id) {
                        return Some(id.to_string());
                    }
                    return None;
                }
            }
        }
    }

    for prefix in ["/shorts/", "/live/", "/embed/", "/v/", "/e/"] {
        if path.len() > prefix.len() && path[..prefix.len()].eq_ignore_ascii_case(prefix) {
            let seg = path[prefix.len()..].split('/').next()?;
            return is_valid_youtube_video_id(seg).then(|| seg.to_string());
        }
    }

    None
}

/// Accepts either a full/bare YouTube video URL or a bare 11-character video ID.
pub fn parse_youtube_video_id_or_url(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if is_valid_youtube_video_id(trimmed) {
        return Ok(trimmed.to_string());
    }
    extract_youtube_video_id(trimmed).ok_or_else(|| {
        format!("'{trimmed}' is not a valid YouTube video URL or 11-character video ID")
    })
}

/// Verdict record produced by the CatGuard YouTube AI pipeline.
///
/// Stores probability in basis points (`0..=10000`) so the struct remains `Eq`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct YoutubeEvalRecord {
    pub video_id: String,
    pub block: bool,
    pub reason: String,
    #[serde(default)]
    pub detected_language: Option<String>,
    #[serde(default)]
    pub final_prob_bps: Option<u16>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub channel_name: Option<String>,
    #[serde(default)]
    pub channel_id: Option<String>,
    #[serde(default)]
    pub cached: bool,
    #[serde(default)]
    pub error_code: Option<u32>,
    #[serde(default)]
    pub error_message: Option<String>,
    pub evaluated_at: u64,
}

impl YoutubeEvalRecord {
    /// Returns the unproductive probability as a percentage in `[0.0, 100.0]`.
    pub fn prob_percent(&self) -> Option<f32> {
        self.final_prob_bps.map(|bps| bps as f32 / 100.0)
    }
}

/// Persisted (HMAC-protected) counter tracking unproductive YouTube watch time
/// inside a rolling reset window (default: 40 minutes allowed every 6 hours).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct YoutubeWatchBudget {
    #[serde(default = "default_budget_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub window_started_at: Option<u64>,
    #[serde(default)]
    pub used_secs: u64,
    #[serde(default = "default_yt_limit_secs")]
    pub limit_secs: u64,
    #[serde(default = "default_yt_window_secs")]
    pub window_secs: u64,
    /// Single video ID exempted for the remainder of the current 6-hour window.
    #[serde(default)]
    pub override_video_id: Option<String>,
    /// UTC epoch when the YouTube 1-video override was last activated (4-day cooldown).
    #[serde(default)]
    pub last_override_at: Option<u64>,
    #[serde(default)]
    pub updated_at: u64,
}

fn default_budget_schema_version() -> u32 {
    YT_BUDGET_SCHEMA_VERSION
}

fn default_yt_limit_secs() -> u64 {
    DEFAULT_YT_UNPRODUCTIVE_LIMIT_SECS
}

fn default_yt_window_secs() -> u64 {
    DEFAULT_YT_BUDGET_WINDOW_SECS
}

impl Default for YoutubeWatchBudget {
    fn default() -> Self {
        Self {
            schema_version: YT_BUDGET_SCHEMA_VERSION,
            window_started_at: None,
            used_secs: 0,
            limit_secs: DEFAULT_YT_UNPRODUCTIVE_LIMIT_SECS,
            window_secs: DEFAULT_YT_BUDGET_WINDOW_SECS,
            override_video_id: None,
            last_override_at: None,
            updated_at: 0,
        }
    }
}

impl YoutubeWatchBudget {
    /// Ensures policy limits remain aligned with the compiled defaults.
    pub fn normalize_policy(&mut self) {
        self.schema_version = YT_BUDGET_SCHEMA_VERSION;
        self.limit_secs = DEFAULT_YT_UNPRODUCTIVE_LIMIT_SECS;
        self.window_secs = DEFAULT_YT_BUDGET_WINDOW_SECS;
        if self.used_secs > self.limit_secs {
            self.used_secs = self.limit_secs;
        }
    }

    /// Resets the counter if the active window has expired (`elapsed >= window_secs`).
    /// Returns `true` if a reset occurred.
    pub fn refresh_window(&mut self, now: u64) -> bool {
        let Some(start) = self.window_started_at else {
            return false;
        };
        if now.saturating_sub(start) >= self.window_secs {
            self.window_started_at = None;
            self.used_secs = 0;
            self.override_video_id = None;
            self.updated_at = now;
            true
        } else {
            false
        }
    }

    /// Adds `delta_secs` of unproductive watch time (clamped to `MAX_WATCH_DELTA_SECS_PER_CALL`).
    /// Starts a new window on first watch time after reset. Returns `true` if state changed.
    pub fn record_watch_secs(&mut self, delta_secs: u64, now: u64) -> bool {
        let mut changed = self.refresh_window(now);
        let clamped = delta_secs.min(MAX_WATCH_DELTA_SECS_PER_CALL);
        if clamped == 0 {
            return changed;
        }
        if self.window_started_at.is_none() {
            self.window_started_at = Some(now);
            changed = true;
        }
        let next = self.used_secs.saturating_add(clamped).min(self.limit_secs);
        if next != self.used_secs {
            self.used_secs = next;
            changed = true;
        }
        if changed {
            self.updated_at = now;
        }
        changed
    }

    /// Grants a single-video override for `video_id` when the 40-minute limit is maxed out,
    /// subject to a 4-day cooldown.
    pub fn activate_override(
        &mut self,
        video_id: &str,
        now: u64,
    ) -> Result<YoutubeBudgetStatus, String> {
        let vid = video_id.trim();
        if !is_valid_youtube_video_id(vid) {
            return Err(format!("'{vid}' is not a valid 11-character YouTube video ID"));
        }
        self.refresh_window(now);
        let st = self.status_at(now);
        if !st.blocking_active {
            return Err(
                "YouTube override can only be used once the 40-minute limit is reached."
                    .to_string(),
            );
        }
        if let Some(last) = self.last_override_at {
            let elapsed = now.saturating_sub(last);
            if elapsed < DEFAULT_YT_OVERRIDE_COOLDOWN_SECS {
                let rem = DEFAULT_YT_OVERRIDE_COOLDOWN_SECS.saturating_sub(elapsed);
                return Err(format!(
                    "YouTube override is on cooldown ({} remaining).",
                    YoutubeBudgetStatus::format_duration_days_hh_mm(rem)
                ));
            }
        }
        self.override_video_id = Some(vid.to_string());
        self.last_override_at = Some(now);
        self.updated_at = now;
        Ok(self.status_at(now))
    }

    /// Computes a read-only status snapshot evaluated at `now`.
    pub fn status_at(&self, now: u64) -> YoutubeBudgetStatus {
        let override_available_at = self.last_override_at.and_then(|last| {
            let avail = last.saturating_add(DEFAULT_YT_OVERRIDE_COOLDOWN_SECS);
            (now < avail).then_some(avail)
        });
        let override_available = override_available_at.is_none();

        let active = match self.window_started_at {
            Some(start) if now.saturating_sub(start) < self.window_secs => Some(start),
            _ => None,
        };
        match active {
            Some(start) => {
                let used = self.used_secs.min(self.limit_secs);
                let resets_at = start.saturating_add(self.window_secs);
                YoutubeBudgetStatus {
                    used_secs: used,
                    limit_secs: self.limit_secs,
                    window_secs: self.window_secs,
                    window_started_at: Some(start),
                    resets_at: Some(resets_at),
                    blocking_active: used >= self.limit_secs,
                    override_video_id: self.override_video_id.clone(),
                    override_available_at,
                    override_available,
                }
            }
            None => YoutubeBudgetStatus {
                used_secs: 0,
                limit_secs: self.limit_secs,
                window_secs: self.window_secs,
                window_started_at: None,
                resets_at: None,
                blocking_active: false,
                override_video_id: None,
                override_available_at,
                override_available,
            },
        }
    }
}

/// Snapshot of the unproductive YouTube watch-time budget returned over IPC.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct YoutubeBudgetStatus {
    #[serde(default)]
    pub used_secs: u64,
    #[serde(default = "default_yt_limit_secs")]
    pub limit_secs: u64,
    #[serde(default = "default_yt_window_secs")]
    pub window_secs: u64,
    #[serde(default)]
    pub window_started_at: Option<u64>,
    #[serde(default)]
    pub resets_at: Option<u64>,
    #[serde(default)]
    pub blocking_active: bool,
    #[serde(default)]
    pub override_video_id: Option<String>,
    #[serde(default)]
    pub override_available_at: Option<u64>,
    #[serde(default = "default_yt_true")]
    pub override_available: bool,
}

fn default_yt_true() -> bool {
    true
}

impl Default for YoutubeBudgetStatus {
    fn default() -> Self {
        Self {
            used_secs: 0,
            limit_secs: DEFAULT_YT_UNPRODUCTIVE_LIMIT_SECS,
            window_secs: DEFAULT_YT_BUDGET_WINDOW_SECS,
            window_started_at: None,
            resets_at: None,
            blocking_active: false,
            override_video_id: None,
            override_available_at: None,
            override_available: true,
        }
    }
}

impl YoutubeBudgetStatus {
    /// Returns `(used_secs, blocking_active, remaining_window_secs)` taking
    /// `resets_at` expiration into account at `now`.
    pub fn effective_at(&self, now: u64) -> (u64, bool, Option<u64>) {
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

    pub fn is_blocking_at(&self, now: u64) -> bool {
        self.effective_at(now).1
    }

    /// Returns `true` when `video_id` is currently exempted by the 1-video override.
    pub fn is_video_overridden_at(&self, video_id: &str, now: u64) -> bool {
        if let Some(resets_at) = self.resets_at {
            if now >= resets_at {
                return false;
            }
        }
        self.override_video_id.as_deref() == Some(video_id)
    }

    /// Formats seconds as `Xd Yh Zm` (or delegates to `format_duration_hh_mm` under 1 day).
    pub fn format_duration_days_hh_mm(secs: u64) -> String {
        let days = secs / 86_400;
        if days == 0 {
            return Self::format_duration_hh_mm(secs);
        }
        let rem = secs % 86_400;
        let hours = rem / 3600;
        let mins = (rem % 3600) / 60;
        format!("{days}d {hours:02}h {mins:02}m")
    }

    /// Formats seconds as `MMm SSs` (e.g., `12m 05s` or `40m 00s`).
    pub fn format_duration_mm_ss(secs: u64) -> String {
        let mins = secs / 60;
        let rem = secs % 60;
        format!("{mins:02}m {rem:02}s")
    }

    /// Formats seconds as `Xh Ym` (or `Ym` when under 1 hour).
    pub fn format_duration_hh_mm(secs: u64) -> String {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        if hours > 0 {
            format!("{hours}h {mins:02}m")
        } else {
            let secs_rem = secs % 60;
            if mins > 0 {
                format!("{mins}m {secs_rem:02}s")
            } else {
                format!("{secs_rem}s")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_video_ids() {
        assert!(is_valid_youtube_video_id("dQw4w9WgXcQ"));
        assert!(is_valid_youtube_video_id("aircAruvnKk"));
        assert!(is_valid_youtube_video_id("a_b-C012345"));
        assert!(!is_valid_youtube_video_id("short"));
        assert!(!is_valid_youtube_video_id("way_too_long_id"));
        assert!(!is_valid_youtube_video_id("bad!char123"));
    }

    #[test]
    fn extracts_ids_from_supported_youtube_urls() {
        let id = Some("dQw4w9WgXcQ".to_string());
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            id
        );
        assert_eq!(
            extract_youtube_video_id("youtube.com/watch?v=dQw4w9WgXcQ&t=42s"),
            id
        );
        assert_eq!(
            extract_youtube_video_id("https://m.youtube.com/watch?feature=share&v=dQw4w9WgXcQ#t=10"),
            id
        );
        assert_eq!(
            extract_youtube_video_id("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RD"),
            id
        );
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/shorts/dQw4w9WgXcQ"),
            id
        );
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/live/dQw4w9WgXcQ?feature=share"),
            id
        );
        assert_eq!(
            extract_youtube_video_id("https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ"),
            id
        );
        assert_eq!(extract_youtube_video_id("https://youtu.be/dQw4w9WgXcQ?si=abc"), id);
        assert_eq!(extract_youtube_video_id("youtu.be/dQw4w9WgXcQ"), id);
        assert_eq!(extract_youtube_video_id("https://m.youtu.be/dQw4w9WgXcQ"), id);
        assert_eq!(extract_youtube_video_id("https://www.youtube.com/v/dQw4w9WgXcQ"), id);
        assert_eq!(extract_youtube_video_id("https://www.youtube.com/e/dQw4w9WgXcQ"), id);
        assert_eq!(extract_youtube_video_id("https://yewtu.be/watch?v=dQw4w9WgXcQ"), id);
        assert_eq!(extract_youtube_video_id("https://piped.video/watch?v=dQw4w9WgXcQ"), id);
        assert_eq!(
            extract_youtube_video_id("https://invidious.custom-mirror.org/latest_version?id=dQw4w9WgXcQ"),
            id
        );
    }

    #[test]
    fn expands_effective_blocked_domains_safely() {
        // When YT guard is off and user list is empty -> empty
        assert!(expand_effective_blocked_domains(&[], false).is_empty());

        // When YT guard is on and user list is empty -> includes proxies, NEVER youtube.com or i.ytimg.com
        let effective = expand_effective_blocked_domains(&[], true);
        assert!(effective.contains(&"yewtu.be".to_string()));
        assert!(effective.contains(&"piped.video".to_string()));
        assert!(effective.contains(&"skipcut.com".to_string()));
        assert!(!effective.contains(&"youtube.com".to_string()));
        assert!(!effective.contains(&"i.ytimg.com".to_string()));
        assert!(!effective.contains(&"googlevideo.com".to_string()));

        // When user explicitly blocks youtube.com -> expands full infra
        let strict = expand_effective_blocked_domains(&["youtube.com".to_string()], true);
        assert!(strict.contains(&"youtube.com".to_string()));
        assert!(strict.contains(&"i.ytimg.com".to_string()));
        assert!(strict.contains(&"youtubei.googleapis.com".to_string()));
        assert!(strict.contains(&"googlevideo.com".to_string()));
        assert!(strict.contains(&"yewtu.be".to_string()));
    }

    #[test]
    fn detects_proxy_hosts_without_false_positives() {
        assert!(is_youtube_proxy_url("https://yewtu.be/watch?v=dQw4w9WgXcQ"));
        assert!(is_youtube_proxy_url("https://sub.piped.video/trending"));
        assert!(is_youtube_proxy_url("https://invidious.example.net/search"));
        assert!(is_youtube_proxy_url("https://inv.somehost.org/watch?v=dQw4w9WgXcQ"));
        assert!(!is_youtube_proxy_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(!is_youtube_proxy_url("https://github.com/iv-org/invidious"));
        assert!(!is_youtube_proxy_url("https://www.google.com/search?q=invidious"));
        assert!(!is_youtube_proxy_url("https://docs.rs/"));
    }

    #[test]
    fn rejects_non_video_and_non_youtube_urls() {
        assert_eq!(extract_youtube_video_id("https://www.youtube.com/"), None);
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/results?search_query=rust"),
            None
        );
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/feed/subscriptions"),
            None
        );
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/@3blue1brown"),
            None
        );
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/playlist?list=PLZHQObOWTQDNU6R1_67000Dx_ZCJB-3pi"),
            None
        );
        assert_eq!(
            extract_youtube_video_id("https://example.com/watch?v=dQw4w9WgXcQ"),
            None
        );
        assert_eq!(
            extract_youtube_video_id("https://notyoutube.com/watch?v=dQw4w9WgXcQ"),
            None
        );
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/watch?v=tooshort"),
            None
        );
        assert_eq!(
            extract_youtube_video_id("ftp://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            None
        );
        assert_eq!(extract_youtube_video_id("just some words"), None);
    }

    #[test]
    fn parse_video_id_or_url_accepts_both() {
        assert_eq!(
            parse_youtube_video_id_or_url("dQw4w9WgXcQ").unwrap(),
            "dQw4w9WgXcQ"
        );
        assert_eq!(
            parse_youtube_video_id_or_url("https://youtu.be/aircAruvnKk").unwrap(),
            "aircAruvnKk"
        );
        assert!(parse_youtube_video_id_or_url("https://www.youtube.com/").is_err());
    }

    #[test]
    fn prob_percent_converts_basis_points() {
        let rec = YoutubeEvalRecord {
            video_id: "dQw4w9WgXcQ".to_string(),
            block: true,
            reason: "model_decision".to_string(),
            detected_language: None,
            final_prob_bps: Some(7435),
            title: None,
            channel_name: None,
            channel_id: None,
            cached: false,
            error_code: None,
            error_message: None,
            evaluated_at: 1,
        };
        assert_eq!(rec.prob_percent(), Some(74.35));
    }

    #[test]
    fn youtube_watch_budget_accumulates_caps_and_resets() {
        let mut b = YoutubeWatchBudget::default();
        assert_eq!(b.limit_secs, 2400);
        assert_eq!(b.window_secs, 21_600);

        let t0 = 1_000_000;
        let s0 = b.status_at(t0);
        assert_eq!(s0.used_secs, 0);
        assert!(!s0.blocking_active);
        assert_eq!(s0.resets_at, None);

        // Zero delta does not start a window
        assert!(!b.record_watch_secs(0, t0));
        assert_eq!(b.window_started_at, None);

        // Single call clamped to MAX_WATCH_DELTA_SECS_PER_CALL (60s)
        assert!(b.record_watch_secs(999, t0));
        assert_eq!(b.used_secs, 60);
        assert_eq!(b.window_started_at, Some(t0));

        // Backwards clock jump does not reset window
        assert!(!b.refresh_window(t0 - 500));
        assert_eq!(b.used_secs, 60);

        // Accumulate to threshold (40 min = 2400s) and verify cap
        for i in 1..=45 {
            b.record_watch_secs(60, t0 + i * 60);
        }
        let s_hit = b.status_at(t0 + 2700);
        assert_eq!(s_hit.used_secs, 2400);
        assert!(s_hit.blocking_active);
        assert_eq!(s_hit.resets_at, Some(t0 + 21_600));
        assert!(s_hit.is_blocking_at(t0 + 21_599));
        assert!(!s_hit.is_blocking_at(t0 + 21_600));

        // Just before 6h: still blocked
        assert!(!b.refresh_window(t0 + 21_599));
        assert!(b.status_at(t0 + 21_599).blocking_active);

        // At 6h: resets to 0
        assert!(b.refresh_window(t0 + 21_600));
        let s_reset = b.status_at(t0 + 21_600);
        assert_eq!(s_reset.used_secs, 0);
        assert!(!s_reset.blocking_active);
        assert_eq!(s_reset.window_started_at, None);
    }

    #[test]
    fn youtube_budget_duration_formatting() {
        assert_eq!(YoutubeBudgetStatus::format_duration_mm_ss(0), "00m 00s");
        assert_eq!(YoutubeBudgetStatus::format_duration_mm_ss(725), "12m 05s");
        assert_eq!(YoutubeBudgetStatus::format_duration_mm_ss(2400), "40m 00s");
        assert_eq!(YoutubeBudgetStatus::format_duration_hh_mm(21_600), "6h 00m");
        assert_eq!(YoutubeBudgetStatus::format_duration_hh_mm(3720), "1h 02m");
        assert_eq!(YoutubeBudgetStatus::format_duration_hh_mm(125), "2m 05s");
        assert_eq!(YoutubeBudgetStatus::format_duration_hh_mm(42), "42s");
        assert_eq!(YoutubeBudgetStatus::format_duration_days_hh_mm(345_600), "4d 00h 00m");
        assert_eq!(YoutubeBudgetStatus::format_duration_days_hh_mm(90_060), "1d 01h 01m");
    }

    #[test]
    fn youtube_one_video_override_enforces_4_day_cooldown() {
        let mut b = YoutubeWatchBudget::default();
        let t0 = 1_000_000;
        // Rejected when limit not maxed out
        assert!(b.activate_override("dQw4w9WgXcQ", t0).is_err());

        for i in 0..40 {
            b.record_play_secs_helper_test(60, t0 + i * 60);
        }
        let now = t0 + 2400;
        let st = b.activate_override("dQw4w9WgXcQ", now).unwrap();
        assert!(st.blocking_active);
        assert!(!st.override_available);
        assert!(st.is_video_overridden_at("dQw4w9WgXcQ", now));
        assert!(!st.is_video_overridden_at("aircAruvnKk", now));

        // Second override immediately fails (4-day cooldown)
        assert!(b.activate_override("aircAruvnKk", now + 60).is_err());

        // 6h window reset clears exempted video while keeping 4-day cooldown
        let after_6h = t0 + 21_600;
        assert!(b.refresh_window(after_6h));
        let st_6h = b.status_at(after_6h);
        assert_eq!(st_6h.override_video_id, None);
        assert!(!st_6h.override_available);
        assert!(!st_6h.is_video_overridden_at("dQw4w9WgXcQ", after_6h));

        // Available again after 4 days
        let after_4d = now + DEFAULT_YT_OVERRIDE_COOLDOWN_SECS;
        assert!(b.status_at(after_4d).override_available);
    }
}

#[cfg(test)]
impl YoutubeWatchBudget {
    fn record_play_secs_helper_test(&mut self, delta: u64, now: u64) {
        self.record_watch_secs(delta, now);
    }
}
