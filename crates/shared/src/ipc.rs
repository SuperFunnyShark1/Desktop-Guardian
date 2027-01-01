use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::challenge::{ChallengePrompt, ProtectedAction};
use crate::quote_challenge::{ChallengeSessionView, StepSubmission};
use crate::schema::unix_now_secs;
use crate::steam_budget::SteamBudgetStatus;
use crate::subtitles::{
    CaptionTrackMeta, CheckItalianVideoResult, GlossedSentenceResult, GlossedWordSpan,
    SubtitleRuntimeStatus, SubtitleSentenceInput, SubtitleSettings,
};
use crate::youtube::{YoutubeBudgetStatus, YoutubeEvalRecord};

pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\DesktopGuardian";
pub const IPC_PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_TOKEN_TTL_SECS: u64 = 120;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestEnvelope {
    pub version: u32,
    pub request: Request,
}

impl RequestEnvelope {
    pub fn new(request: Request) -> Self {
        Self {
            version: IPC_PROTOCOL_VERSION,
            request,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResponseEnvelope {
    pub version: u32,
    pub response: Response,
}

impl ResponseEnvelope {
    pub fn new(response: Response) -> Self {
        Self {
            version: IPC_PROTOCOL_VERSION,
            response,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    AddDomain { domain: String },
    ImportDomains {
        domains: Vec<String>,
        #[serde(default)]
        max_domains: Option<usize>,
    },
    AddKeyword { keyword: String },
    AddUrlPath { url_path: String },
    RequestChallenge { action: ProtectedAction },
    VerifyChallenge {
        challenge_id: String,
        response: String,
    },
    StartChallengeSession {
        action: ProtectedAction,
    },
    AdvanceChallengeStep {
        session_id: String,
        submission: StepSubmission,
    },
    RemoveDomain { domain: String, token: String },
    RemoveKeyword { keyword: String, token: String },
    RemoveUrlPath { url_path: String, token: String },
    Pause { minutes: u32, token: String },
    UninstallToken { token: String },
    EvaluateYoutubeVideo { video_id: String },
    RecordYoutubeWatchTime {
        elapsed_secs: u64,
        #[serde(default)]
        video_id: Option<String>,
    },
    ActivateYoutubeOverride {
        video_id: String,
    },
    ActivateSteamOverride,
    SetYoutubeGuardEnabled {
        enabled: bool,
        #[serde(default)]
        token: Option<String>,
    },
    GetSubtitleStatus,
    UpdateSubtitleSettings {
        settings: SubtitleSettings,
    },
    ReshuffleSubtitleSeed,
    CheckItalianVideo {
        video_id: String,
        #[serde(default)]
        caption_tracks: Vec<CaptionTrackMeta>,
        #[serde(default)]
        sample_text: Option<String>,
        #[serde(default)]
        browser: Option<String>,
    },
    GlossItalianSentences {
        video_id: String,
        sentences: Vec<SubtitleSentenceInput>,
        #[serde(default)]
        context_prefix: Vec<String>,
        #[serde(default)]
        context_suffix: Vec<String>,
        #[serde(default)]
        session_seed_override: Option<u64>,
        #[serde(default)]
        prefer_content_words_override: Option<bool>,
        #[serde(default)]
        include_full_english: bool,
    },
    GlossWordInContext {
        video_id: String,
        sentence_index: u32,
        sentence_text: String,
        char_start: u32,
        char_end: u32,
        #[serde(default)]
        context_before: Vec<String>,
        #[serde(default)]
        context_after: Vec<String>,
    },
    ExtensionHeartbeat {
        #[serde(default)]
        browser: Option<String>,
        #[serde(default)]
        video_id: Option<String>,
        #[serde(default)]
        extension_version: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceStatus {
    pub mode: String,
    pub dry_run: bool,
    pub paused: bool,
    pub paused_until: Option<u64>,
    pub blocked_count: usize,
    pub blocked_domains: Vec<String>,
    #[serde(default)]
    pub blocked_keywords: Vec<String>,
    #[serde(default)]
    pub blocked_url_paths: Vec<String>,
    #[serde(default)]
    pub url_policy_status: String,
    pub config_hmac_valid: bool,
    pub active_stand_down: Option<String>,
    pub data_dir: String,
    #[serde(default)]
    pub hosts_target: String,
    #[serde(default)]
    pub hosts_status: String,
    #[serde(default)]
    pub doh_status: String,
    #[serde(default)]
    pub safesearch_status: String,
    #[serde(default)]
    pub dns_servers: Vec<String>,
    #[serde(default)]
    pub dns_filtering_status: String,
    #[serde(default)]
    pub dns_warnings: Vec<String>,
    #[serde(default)]
    pub steam_running: bool,
    #[serde(default)]
    pub steam_pids: Vec<u32>,
    #[serde(default)]
    pub steam_policy_status: String,
    #[serde(default)]
    pub steam_cef_port: u16,
    #[serde(default)]
    pub steam_cef_reachable: bool,
    #[serde(default)]
    pub steam_cef_status: String,
    #[serde(default)]
    pub steam_cef_redirects: u64,
    #[serde(default)]
    pub process_enforcer_status: String,
    #[serde(default)]
    pub process_terminations: u64,
    #[serde(default)]
    pub process_interval_secs: u64,
    #[serde(default)]
    pub last_terminated_process: Option<String>,
    #[serde(default)]
    pub heuristic_process_alerts: Vec<String>,
    #[serde(default)]
    pub tray_sentinel_status: String,
    #[serde(default)]
    pub last_integrity_check: Option<u64>,
    #[serde(default)]
    pub check_interval_secs: u64,
    #[serde(default)]
    pub youtube_guard_enabled: bool,
    #[serde(default)]
    pub youtube_guard_ready: bool,
    #[serde(default)]
    pub youtube_guard_status: String,
    #[serde(default)]
    pub youtube_guard_checked: u64,
    #[serde(default)]
    pub youtube_guard_blocked: u64,
    #[serde(default)]
    pub youtube_guard_allowed: u64,
    #[serde(default)]
    pub youtube_guard_errors: u64,
    #[serde(default)]
    pub youtube_recent_evals: Vec<YoutubeEvalRecord>,
    #[serde(default)]
    pub youtube_budget: YoutubeBudgetStatus,
    #[serde(default)]
    pub steam_budget: SteamBudgetStatus,
    #[serde(default)]
    pub subtitle_status: SubtitleRuntimeStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IssuedToken {
    pub token: String,
    pub action: ProtectedAction,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Response {
    Status(ServiceStatus),
    DomainAdded {
        domain: String,
        total_blocked: usize,
    },
    DomainsImported {
        added: usize,
        duplicates: usize,
        invalid: usize,
        capped: usize,
        total_blocked: usize,
        warning: Option<String>,
    },
    KeywordAdded {
        keyword: String,
        total_keywords: usize,
    },
    KeywordRemoved {
        keyword: String,
        total_keywords: usize,
    },
    UrlPathAdded {
        url_path: String,
        total_url_paths: usize,
    },
    UrlPathRemoved {
        url_path: String,
        total_url_paths: usize,
    },
    ChallengeIssued(ChallengePrompt),
    ChallengeSessionUpdate(ChallengeSessionView),
    TokenIssued(IssuedToken),
    DomainRemoved {
        domain: String,
        total_blocked: usize,
    },
    Paused {
        paused_until: u64,
        stand_down_file: String,
    },
    UninstallAuthorized {
        stand_down_file: String,
        expires_at: u64,
        nonce: String,
    },
    YoutubeVerdict(YoutubeEvalRecord),
    YoutubeBudget(YoutubeBudgetStatus),
    YoutubeOverrideActivated {
        budget: YoutubeBudgetStatus,
        message: String,
    },
    SteamOverrideActivated {
        budget: SteamBudgetStatus,
        message: String,
    },
    YoutubeGuardUpdated {
        enabled: bool,
    },
    SubtitleStatus(SubtitleRuntimeStatus),
    SubtitleSettingsUpdated {
        settings: SubtitleSettings,
    },
    ItalianVideoCheck(CheckItalianVideoResult),
    ItalianSentencesGlossed {
        video_id: String,
        session_seed: u64,
        sentences: Vec<GlossedSentenceResult>,
    },
    WordGlossed(GlossedWordSpan),
    ExtensionHeartbeatAck {
        settings: SubtitleSettings,
    },
    Error {
        code: String,
        message: String,
    },
}

#[derive(Debug)]
struct TokenEntry {
    action: ProtectedAction,
    expires_at: u64,
}

/// In-memory store for single-use, expiring, action-scoped unlock tokens.
///
/// Cross-process pause/uninstall handoff does NOT rely solely on this store;
/// once a token is redeemed for `Pause` or `Uninstall`, the service writes an
/// HMAC-signed persisted `StandDownState` file.
pub struct TokenStore {
    tokens: HashMap<String, TokenEntry>,
    ttl_secs: u64,
}

impl Default for TokenStore {
    fn default() -> Self {
        Self::new(DEFAULT_TOKEN_TTL_SECS)
    }
}

impl TokenStore {
    pub fn new(ttl_secs: u64) -> Self {
        Self {
            tokens: HashMap::new(),
            ttl_secs,
        }
    }

    pub fn issue(&mut self, action: ProtectedAction) -> IssuedToken {
        let now = unix_now_secs();
        self.tokens.retain(|_, entry| entry.expires_at > now);

        let mut bytes = [0u8; 16];
        getrandom::getrandom(&mut bytes).expect("OS RNG unavailable");
        let token = hex::encode(bytes);
        let expires_at = now + self.ttl_secs;

        self.tokens.insert(
            token.clone(),
            TokenEntry {
                action: action.clone(),
                expires_at,
            },
        );

        IssuedToken {
            token,
            action,
            expires_at,
        }
    }

    /// Consumes a token (single-use) and verifies it is unexpired and scoped to
    /// `expected_action`.
    pub fn consume(&mut self, token: &str, expected_action: &ProtectedAction) -> Result<(), String> {
        let now = unix_now_secs();
        let entry = self
            .tokens
            .remove(token.trim())
            .ok_or_else(|| "unlock token not found or already used".to_string())?;

        if now >= entry.expires_at {
            return Err("unlock token expired".to_string());
        }
        if &entry.action != expected_action {
            return Err("unlock token does not match requested action".to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_request_round_trip() {
        let env = RequestEnvelope::new(Request::AddDomain {
            domain: "example.com".to_string(),
        });
        let json = serde_json::to_string(&env).unwrap();
        let parsed: RequestEnvelope = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.version, IPC_PROTOCOL_VERSION);
        assert_eq!(parsed.request, env.request);
    }

    #[test]
    fn token_is_single_use_and_action_scoped() {
        let mut store = TokenStore::new(60);
        let action = ProtectedAction::RemoveDomain {
            domain: "example.com".to_string(),
        };
        let issued = store.issue(action.clone());

        // Wrong action fails and consumes the token
        let wrong = ProtectedAction::RemoveDomain {
            domain: "other.com".to_string(),
        };
        assert!(store.consume(&issued.token, &wrong).is_err());
        assert!(store.consume(&issued.token, &action).is_err());

        // Fresh token works once
        let issued2 = store.issue(action.clone());
        assert!(store.consume(&issued2.token, &action).is_ok());
        assert!(store.consume(&issued2.token, &action).is_err());
    }

    #[test]
    fn subtitle_response_variants_round_trip_without_tag_collision() {
        let check = ResponseEnvelope::new(Response::ItalianVideoCheck(CheckItalianVideoResult {
            video_id: "dQw4w9WgXcQ".to_string(),
            is_italian: true,
            video_status: crate::subtitles::ItalianVideoStatus::Active {
                source: "catguard_metadata".to_string(),
            },
            detected_language: Some("it".to_string()),
            settings: SubtitleSettings::default(),
        }));
        let json = serde_json::to_string(&check).unwrap();
        let parsed: ResponseEnvelope = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.response, check.response);

        let st = ResponseEnvelope::new(Response::SubtitleStatus(SubtitleRuntimeStatus::default()));
        let st_json = serde_json::to_string(&st).unwrap();
        let st_parsed: ResponseEnvelope = serde_json::from_str(&st_json).unwrap();
        assert_eq!(st_parsed.response, st.response);
    }
}
