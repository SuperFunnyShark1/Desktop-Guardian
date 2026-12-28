use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::schema::unix_now_secs;

pub const DEFAULT_CHALLENGE_TTL_SECS: u64 = 300;
pub const CHALLENGE_SCHEMA_VERSION: u32 = 1;
pub const PLACEHOLDER_CHALLENGE_TEXT: &str =
    "I am choosing to pause my guard intentionally and will restore protection.";

/// Legacy v1 portable challenge bank JSON fixture kept for backwards-compatible
/// v1 unit tests. Active Desktop Guardian challenges use schema v2 in
/// `challenges/challenges.json` via `quote_challenge::QuoteBank::embedded()`.
pub const EMBEDDED_CHALLENGES_JSON: &str = r#"{
  "schema_version": 1,
  "challenges": [
    {
      "id": "reflection-pause-default",
      "title": "Legacy Reflection Challenge",
      "category": "reflection",
      "actions": ["pause", "remove_domain", "remove_keyword", "remove_url_path", "quit_tray", "disable_youtube_guard"],
      "case_sensitive": true,
      "normalize_whitespace": true,
      "min_seconds": 0,
      "text": "I am choosing to pause my guard intentionally and will restore protection."
    },
    {
      "id": "reflection-uninstall-default",
      "title": "Legacy Uninstall Challenge",
      "category": "reflection",
      "actions": ["uninstall"],
      "case_sensitive": true,
      "normalize_whitespace": true,
      "min_seconds": 0,
      "text": "I am choosing to uninstall my guard intentionally."
    }
  ]
}"#;

/// Action categories matching `challenges/challenges.json`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ChallengeActionKind {
    RemoveDomain,
    RemoveKeyword,
    RemoveUrlPath,
    Pause,
    Uninstall,
    QuitTray,
    DisableYoutubeGuard,
}

/// Privileged action that requires passing a `Challenge` first.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProtectedAction {
    RemoveDomain { domain: String },
    RemoveKeyword { keyword: String },
    RemoveUrlPath { url_path: String },
    Pause { minutes: u32 },
    Uninstall,
    QuitTray,
    DisableYoutubeGuard,
}

impl ProtectedAction {
    pub fn kind(&self) -> ChallengeActionKind {
        match self {
            ProtectedAction::RemoveDomain { .. } => ChallengeActionKind::RemoveDomain,
            ProtectedAction::RemoveKeyword { .. } => ChallengeActionKind::RemoveKeyword,
            ProtectedAction::RemoveUrlPath { .. } => ChallengeActionKind::RemoveUrlPath,
            ProtectedAction::Pause { .. } => ChallengeActionKind::Pause,
            ProtectedAction::Uninstall => ChallengeActionKind::Uninstall,
            ProtectedAction::QuitTray => ChallengeActionKind::QuitTray,
            ProtectedAction::DisableYoutubeGuard => ChallengeActionKind::DisableYoutubeGuard,
        }
    }

    pub fn description(&self) -> String {
        match self {
            ProtectedAction::RemoveDomain { domain } => format!("remove domain '{domain}'"),
            ProtectedAction::RemoveKeyword { keyword } => format!("remove keyword '{keyword}'"),
            ProtectedAction::RemoveUrlPath { url_path } => {
                format!("remove URL path block '{url_path}'")
            }
            ProtectedAction::Pause { minutes } => format!("pause protection for {minutes} minute(s)"),
            ProtectedAction::Uninstall => "authorize uninstall".to_string(),
            ProtectedAction::QuitTray => "quit the tray browser watcher".to_string(),
            ProtectedAction::DisableYoutubeGuard => "disable YouTube AI Guard".to_string(),
        }
    }
}

/// Portable JSON schema (`challenges/challenges.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChallengeBank {
    pub schema_version: u32,
    pub challenges: Vec<ChallengeEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChallengeEntry {
    pub id: String,
    pub title: String,
    pub category: String,
    pub actions: Vec<ChallengeActionKind>,
    pub case_sensitive: bool,
    pub normalize_whitespace: bool,
    pub min_seconds: u64,
    pub text: String,
}

impl ChallengeBank {
    pub fn embedded() -> Self {
        Self::from_json(EMBEDDED_CHALLENGES_JSON)
            .expect("embedded challenges/challenges.json must be valid")
    }

    pub fn from_json(raw: &str) -> Result<Self, String> {
        let bank: Self =
            serde_json::from_str(raw).map_err(|e| format!("invalid challenge bank JSON: {e}"))?;
        bank.validate()?;
        Ok(bank)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != CHALLENGE_SCHEMA_VERSION {
            return Err(format!(
                "unsupported challenge schema_version {} (expected {CHALLENGE_SCHEMA_VERSION})",
                self.schema_version
            ));
        }
        if self.challenges.is_empty() {
            return Err("challenge bank must contain at least one entry".to_string());
        }

        let mut seen_ids = HashSet::new();
        for entry in &self.challenges {
            if entry.id.trim().is_empty() {
                return Err("challenge entry has empty id".to_string());
            }
            if !seen_ids.insert(entry.id.as_str()) {
                return Err(format!("duplicate challenge id '{}'", entry.id));
            }
            if entry.title.trim().is_empty() {
                return Err(format!("challenge '{}' has empty title", entry.id));
            }
            if entry.category.trim().is_empty() {
                return Err(format!("challenge '{}' has empty category", entry.id));
            }
            if entry.actions.is_empty() {
                return Err(format!("challenge '{}' has no applicable actions", entry.id));
            }
            if entry.text.trim().is_empty() {
                return Err(format!("challenge '{}' has empty text", entry.id));
            }
        }
        Ok(())
    }

    pub fn matching(&self, action: ChallengeActionKind) -> Vec<&ChallengeEntry> {
        self.challenges
            .iter()
            .filter(|entry| entry.actions.contains(&action))
            .collect()
    }
}

fn normalize_text_for_compare(input: &str, case_sensitive: bool, normalize_ws: bool) -> String {
    let base = if normalize_ws {
        input.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        input.trim().to_string()
    };
    if case_sensitive {
        base
    } else {
        base.to_lowercase()
    }
}

pub fn verify_text_response(
    expected: &str,
    response: &str,
    case_sensitive: bool,
    normalize_ws: bool,
) -> bool {
    let exp = normalize_text_for_compare(expected, case_sensitive, normalize_ws);
    let got = normalize_text_for_compare(response, case_sensitive, normalize_ws);
    !exp.is_empty() && got == exp
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChallengePrompt {
    pub challenge_id: String,
    pub kind: String,
    #[serde(default)]
    pub title: String,
    pub prompt: String,
    pub expected_text: String,
    pub action: ProtectedAction,
    #[serde(default)]
    pub issued_at: u64,
    #[serde(default)]
    pub min_seconds: u64,
    #[serde(default = "default_true")]
    pub case_sensitive: bool,
    #[serde(default = "default_true")]
    pub normalize_whitespace: bool,
    pub expires_at: u64,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct ChallengeSpec {
    pub kind: String,
    pub title: String,
    pub prompt: String,
    pub expected_text: String,
    pub min_seconds: u64,
    pub case_sensitive: bool,
    pub normalize_whitespace: bool,
}

/// Pluggable challenge interface. Implement this trait to substitute custom
/// reflection or typing challenges (e.g., Bible passages) later without changing
/// the IPC protocol or token store.
pub trait Challenge: Send + Sync {
    fn kind(&self) -> &'static str;
    fn generate(&mut self, action: &ProtectedAction) -> ChallengeSpec;
    fn verify(&self, spec: &ChallengeSpec, response: &str) -> bool {
        verify_text_response(
            &spec.expected_text,
            response,
            spec.case_sensitive,
            spec.normalize_whitespace,
        )
    }
}

/// Challenge provider backed by the portable `challenges/challenges.json` bank.
pub struct JsonBankChallenge {
    bank: ChallengeBank,
    cursor: usize,
}

impl JsonBankChallenge {
    pub fn embedded() -> Self {
        Self::new(ChallengeBank::embedded())
    }

    pub fn new(bank: ChallengeBank) -> Self {
        Self { bank, cursor: 0 }
    }
}

impl Challenge for JsonBankChallenge {
    fn kind(&self) -> &'static str {
        "json_bank"
    }

    fn generate(&mut self, action: &ProtectedAction) -> ChallengeSpec {
        let candidates = self.bank.matching(action.kind());
        let entry = if candidates.is_empty() {
            &self.bank.challenges[0]
        } else {
            let pick = candidates[self.cursor % candidates.len()];
            self.cursor = self.cursor.wrapping_add(1);
            pick
        };

        let wait_note = if entry.min_seconds > 0 {
            format!(" (wait at least {}s before submitting)", entry.min_seconds)
        } else {
            String::new()
        };

        ChallengeSpec {
            kind: entry.category.clone(),
            title: entry.title.clone(),
            prompt: format!(
                "To {}{wait_note}, type the following exactly:\n> {}",
                action.description(),
                entry.text
            ),
            expected_text: entry.text.clone(),
            min_seconds: entry.min_seconds,
            case_sensitive: entry.case_sensitive,
            normalize_whitespace: entry.normalize_whitespace,
        }
    }
}

/// Simple exact-text typing challenge (useful for unit tests and embedding).
#[derive(Debug, Clone)]
pub struct ExactTextChallenge {
    phrase: String,
    min_seconds: u64,
}

impl Default for ExactTextChallenge {
    fn default() -> Self {
        Self {
            phrase: PLACEHOLDER_CHALLENGE_TEXT.to_string(),
            min_seconds: 0,
        }
    }
}

impl ExactTextChallenge {
    pub fn new(phrase: impl Into<String>) -> Self {
        Self {
            phrase: phrase.into(),
            min_seconds: 0,
        }
    }

    pub fn with_min_seconds(phrase: impl Into<String>, min_seconds: u64) -> Self {
        Self {
            phrase: phrase.into(),
            min_seconds,
        }
    }
}

impl Challenge for ExactTextChallenge {
    fn kind(&self) -> &'static str {
        "exact_text"
    }

    fn generate(&mut self, action: &ProtectedAction) -> ChallengeSpec {
        ChallengeSpec {
            kind: self.kind().to_string(),
            title: "Confirmation Challenge".to_string(),
            prompt: format!(
                "To {}, type the following sentence exactly:\n> {}",
                action.description(),
                self.phrase
            ),
            expected_text: self.phrase.clone(),
            min_seconds: self.min_seconds,
            case_sensitive: true,
            normalize_whitespace: false,
        }
    }
}

#[derive(Debug)]
struct PendingChallenge {
    spec: ChallengeSpec,
    action: ProtectedAction,
    issued_at: u64,
    expires_at: u64,
}

/// Tracks active single-use challenges in memory and enforces `min_seconds`.
pub struct ChallengeManager {
    challenge: Box<dyn Challenge>,
    pending: HashMap<String, PendingChallenge>,
    ttl_secs: u64,
}

impl ChallengeManager {
    pub fn new(challenge: Box<dyn Challenge>) -> Self {
        Self {
            challenge,
            pending: HashMap::new(),
            ttl_secs: DEFAULT_CHALLENGE_TTL_SECS,
        }
    }

    pub fn issue(&mut self, action: ProtectedAction) -> ChallengePrompt {
        self.issue_at(action, unix_now_secs())
    }

    pub fn issue_at(&mut self, action: ProtectedAction, now: u64) -> ChallengePrompt {
        self.pending.retain(|_, c| c.expires_at > now);

        let mut id_bytes = [0u8; 16];
        getrandom::getrandom(&mut id_bytes).expect("OS RNG unavailable");
        let challenge_id = hex::encode(id_bytes);
        let spec = self.challenge.generate(&action);
        let expires_at = now + self.ttl_secs;

        let prompt = ChallengePrompt {
            challenge_id: challenge_id.clone(),
            kind: spec.kind.clone(),
            title: spec.title.clone(),
            prompt: spec.prompt.clone(),
            expected_text: spec.expected_text.clone(),
            action: action.clone(),
            issued_at: now,
            min_seconds: spec.min_seconds,
            case_sensitive: spec.case_sensitive,
            normalize_whitespace: spec.normalize_whitespace,
            expires_at,
        };

        self.pending.insert(
            challenge_id,
            PendingChallenge {
                spec,
                action,
                issued_at: now,
                expires_at,
            },
        );

        prompt
    }

    /// Consumes a challenge ID (single-use) once `min_seconds` has elapsed.
    /// If submitted before `min_seconds`, returns an error WITHOUT consuming the
    /// pending challenge so the user can wait and resubmit.
    pub fn verify_and_consume(
        &mut self,
        challenge_id: &str,
        response: &str,
    ) -> Result<ProtectedAction, String> {
        self.verify_and_consume_at(challenge_id, response, unix_now_secs())
    }

    pub fn verify_and_consume_at(
        &mut self,
        challenge_id: &str,
        response: &str,
        now: u64,
    ) -> Result<ProtectedAction, String> {
        let Some(entry) = self.pending.get(challenge_id) else {
            return Err("challenge not found or already used".to_string());
        };

        if now >= entry.expires_at {
            self.pending.remove(challenge_id);
            return Err("challenge expired".to_string());
        }

        let earliest = entry.issued_at.saturating_add(entry.spec.min_seconds);
        if now < earliest {
            let remaining = earliest - now;
            return Err(format!(
                "please wait {remaining} more second(s) before submitting"
            ));
        }

        let entry = self
            .pending
            .remove(challenge_id)
            .expect("entry checked above");

        if self.challenge.verify(&entry.spec, response) {
            Ok(entry.action)
        } else {
            Err("challenge response did not match".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_challenge_bank_is_valid_and_covers_all_actions() {
        let bank = ChallengeBank::embedded();
        assert_eq!(bank.schema_version, 1);
        assert!(!bank.matching(ChallengeActionKind::Pause).is_empty());
        assert!(!bank.matching(ChallengeActionKind::RemoveDomain).is_empty());
        assert!(!bank.matching(ChallengeActionKind::RemoveKeyword).is_empty());
        assert!(!bank.matching(ChallengeActionKind::RemoveUrlPath).is_empty());
        assert!(!bank.matching(ChallengeActionKind::QuitTray).is_empty());
        assert!(!bank.matching(ChallengeActionKind::Uninstall).is_empty());
        assert!(!bank.matching(ChallengeActionKind::DisableYoutubeGuard).is_empty());
    }

    #[test]
    fn challenge_bank_rejects_invalid_schemas() {
        assert!(ChallengeBank::from_json(r#"{"schema_version":99,"challenges":[]}"#).is_err());
        assert!(ChallengeBank::from_json(r#"{"schema_version":1,"challenges":[]}"#).is_err());
        assert!(ChallengeBank::from_json(
            r#"{"schema_version":1,"challenges":[
                {"id":"dup","title":"A","category":"c","actions":["pause"],"case_sensitive":true,"normalize_whitespace":true,"min_seconds":0,"text":"hi"},
                {"id":"dup","title":"B","category":"c","actions":["pause"],"case_sensitive":true,"normalize_whitespace":true,"min_seconds":0,"text":"yo"}
            ]}"#
        )
        .is_err());
    }

    #[test]
    fn text_verification_respects_case_and_whitespace_flags() {
        assert!(verify_text_response("Hello World", "  Hello   World \r\n", true, true));
        assert!(!verify_text_response("Hello World", "hello world", true, true));
        assert!(verify_text_response("Hello World", "hello   world", false, true));
        assert!(!verify_text_response("Hello World", "Hello  World", true, false));
        assert!(!verify_text_response("Hello World", "", true, true));
    }

    #[test]
    fn challenge_manager_enforces_min_seconds_without_losing_challenge() {
        let mut mgr = ChallengeManager::new(Box::new(ExactTextChallenge::with_min_seconds(
            "hello world",
            10,
        )));
        let issued = mgr.issue_at(ProtectedAction::Pause { minutes: 10 }, 1000);
        assert_eq!(issued.min_seconds, 10);

        // Too early: rejected, NOT consumed
        let early = mgr.verify_and_consume_at(&issued.challenge_id, "hello world", 1004);
        assert!(early.unwrap_err().contains("6 more second"));

        // After min_seconds: succeeds once
        let ok = mgr.verify_and_consume_at(&issued.challenge_id, "hello world", 1010);
        assert_eq!(ok, Ok(ProtectedAction::Pause { minutes: 10 }));

        // Replay fails
        assert!(mgr
            .verify_and_consume_at(&issued.challenge_id, "hello world", 1015)
            .is_err());
    }

    #[test]
    fn wrong_answer_after_min_seconds_consumes_challenge() {
        let mut mgr = ChallengeManager::new(Box::new(ExactTextChallenge::new("secret phrase")));
        let issued = mgr.issue_at(ProtectedAction::Uninstall, 500);
        assert!(mgr
            .verify_and_consume_at(&issued.challenge_id, "wrong", 500)
            .is_err());
        assert!(mgr
            .verify_and_consume_at(&issued.challenge_id, "secret phrase", 501)
            .is_err());
    }
}
