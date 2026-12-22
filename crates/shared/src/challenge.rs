use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::schema::unix_now_secs;

pub const DEFAULT_CHALLENGE_TTL_SECS: u64 = 300;
pub const PLACEHOLDER_CHALLENGE_TEXT: &str =
    "I am choosing to pause my guard intentionally and will restore protection.";

/// Privileged action that requires passing a `Challenge` first.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProtectedAction {
    RemoveDomain { domain: String },
    Pause { minutes: u32 },
    Uninstall,
}

impl ProtectedAction {
    pub fn description(&self) -> String {
        match self {
            ProtectedAction::RemoveDomain { domain } => format!("remove domain '{domain}'"),
            ProtectedAction::Pause { minutes } => format!("pause protection for {minutes} minute(s)"),
            ProtectedAction::Uninstall => "authorize uninstall".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChallengePrompt {
    pub challenge_id: String,
    pub kind: String,
    pub prompt: String,
    pub expected_text: String,
    pub action: ProtectedAction,
    pub expires_at: u64,
}

/// Pluggable challenge interface. Implement this trait to substitute custom
/// reflection or typing challenges (e.g., Bible passages) later without changing
/// the IPC protocol or token store.
pub trait Challenge: Send + Sync {
    fn kind(&self) -> &'static str;
    fn prompt_text(&self, action: &ProtectedAction) -> String;
    fn expected_text(&self) -> String;
    fn verify(&self, expected: &str, response: &str) -> bool;
}

/// Placeholder exact-text typing challenge.
#[derive(Debug, Clone)]
pub struct ExactTextChallenge {
    phrase: String,
}

impl Default for ExactTextChallenge {
    fn default() -> Self {
        Self {
            phrase: PLACEHOLDER_CHALLENGE_TEXT.to_string(),
        }
    }
}

impl ExactTextChallenge {
    pub fn new(phrase: impl Into<String>) -> Self {
        Self {
            phrase: phrase.into(),
        }
    }
}

impl Challenge for ExactTextChallenge {
    fn kind(&self) -> &'static str {
        "exact_text"
    }

    fn prompt_text(&self, action: &ProtectedAction) -> String {
        format!(
            "To {}, type the following sentence exactly:\n> {}",
            action.description(),
            self.phrase
        )
    }

    fn expected_text(&self) -> String {
        self.phrase.clone()
    }

    fn verify(&self, expected: &str, response: &str) -> bool {
        response.trim() == expected.trim()
    }
}

#[derive(Debug)]
struct PendingChallenge {
    expected_text: String,
    action: ProtectedAction,
    expires_at: u64,
}

/// Tracks active single-use challenges in memory.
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
        let now = unix_now_secs();
        self.pending.retain(|_, c| c.expires_at > now);

        let mut id_bytes = [0u8; 16];
        getrandom::getrandom(&mut id_bytes).expect("OS RNG unavailable");
        let challenge_id = hex::encode(id_bytes);
        let expected_text = self.challenge.expected_text();
        let prompt = self.challenge.prompt_text(&action);
        let expires_at = now + self.ttl_secs;

        self.pending.insert(
            challenge_id.clone(),
            PendingChallenge {
                expected_text: expected_text.clone(),
                action: action.clone(),
                expires_at,
            },
        );

        ChallengePrompt {
            challenge_id,
            kind: self.challenge.kind().to_string(),
            prompt,
            expected_text,
            action,
            expires_at,
        }
    }

    /// Consumes a challenge ID (single-use) and returns the authorized action
    /// if the response satisfies the challenge before expiry.
    pub fn verify_and_consume(
        &mut self,
        challenge_id: &str,
        response: &str,
    ) -> Result<ProtectedAction, String> {
        let now = unix_now_secs();
        let entry = self
            .pending
            .remove(challenge_id)
            .ok_or_else(|| "challenge not found or already used".to_string())?;

        if now >= entry.expires_at {
            return Err("challenge expired".to_string());
        }

        if self.challenge.verify(&entry.expected_text, response) {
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
    fn exact_text_challenge_accepts_only_exact_match() {
        let challenge = ExactTextChallenge::new("Type this exactly.");
        assert!(challenge.verify("Type this exactly.", "Type this exactly."));
        assert!(challenge.verify("Type this exactly.", "  Type this exactly.\r\n"));
        assert!(!challenge.verify("Type this exactly.", "type this exactly."));
        assert!(!challenge.verify("Type this exactly.", "Type this exactly"));
        assert!(!challenge.verify("Type this exactly.", ""));
    }

    #[test]
    fn challenge_manager_is_single_use() {
        let mut mgr = ChallengeManager::new(Box::new(ExactTextChallenge::new("hello world")));
        let issued = mgr.issue(ProtectedAction::Pause { minutes: 10 });
        assert_eq!(issued.kind, "exact_text");

        let ok = mgr.verify_and_consume(&issued.challenge_id, "hello world");
        assert_eq!(ok, Ok(ProtectedAction::Pause { minutes: 10 }));

        // Reusing the same challenge ID must fail
        let replay = mgr.verify_and_consume(&issued.challenge_id, "hello world");
        assert!(replay.is_err());
    }

    #[test]
    fn wrong_answer_consumes_challenge() {
        let mut mgr = ChallengeManager::new(Box::new(ExactTextChallenge::new("secret phrase")));
        let issued = mgr.issue(ProtectedAction::Uninstall);
        assert!(mgr.verify_and_consume(&issued.challenge_id, "wrong").is_err());
        assert!(mgr
            .verify_and_consume(&issued.challenge_id, "secret phrase")
            .is_err());
    }
}
