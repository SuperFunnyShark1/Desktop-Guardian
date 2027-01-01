//! Portable Schema v2 multi-quote challenge bank, selection rules, tolerant
//! segment verification, 5-second cooldown enforcement, speech verifier hook,
//! and smartwatch-ready (`ExternalProof`) extension points.
//!
//! Strictly platform-agnostic (zero Win32/`egui`/`rodio` dependencies) so an
//! Android/Kotlin companion port can reuse the exact same JSON schema, audio
//! pack, and verification semantics (e.g., via UniFFI).

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::challenge::{ChallengeActionKind, ProtectedAction};
use crate::hmac_util::{compute_hmac_hex, verify_hmac_hex};
use crate::schema::unix_now_secs;
use crate::speech_verify::{verify_spoken_quote, SpeechVerifyConfig, TranscriptionOutput};

pub const QUOTE_BANK_SCHEMA_VERSION: u32 = 2;
pub const DEFAULT_SESSION_TTL_SECS: u64 = 1800; // 30 min max overall cap
/// Session expires only after 5 minutes without making progress (switching tabs
/// in the GUI does NOT reset progress).
pub const SESSION_INACTIVITY_TIMEOUT_SECS: u64 = 300;
/// Temporary testing convenience flag allowing immediate step skipping in
/// non-final builds.
/// Enabled only in developer/testing builds; compiled out (`false`) when
/// built with `--features shared/final-user` (the Final User installer profile).
pub const ENABLE_DEV_SKIP: bool = !cfg!(feature = "final-user");
pub const DEFAULT_SEGMENT_COOLDOWN_SECS: u64 = 0;
pub const DEFAULT_RECENT_HISTORY_SIZE: usize = 75;
pub const DEFAULT_SHORT_WORD_THRESHOLD: usize = 22;
pub const DEFAULT_MIN_PAUSE_TOTAL_WORDS: usize = 100;
pub const DEFAULT_PAUSE_MIN_QUOTES: usize = 4;
pub const DEFAULT_PAUSE_BUMP_QUOTES: usize = 5;
pub const DEFAULT_UNINSTALL_QUOTES: usize = 7;

/// Embedded JSON text metadata only (NO audio binaries are ever embedded).
pub const EMBEDDED_QUOTE_BANK_JSON: &str = include_str!("../../../challenges/challenges.json");

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum QuoteCategory {
    Bible,
    Stoic,
    Dostoevsky,
    WesternClassic,
}

impl QuoteCategory {
    pub const ALL: [QuoteCategory; 4] = [
        QuoteCategory::Bible,
        QuoteCategory::Stoic,
        QuoteCategory::Dostoevsky,
        QuoteCategory::WesternClassic,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            QuoteCategory::Bible => "Bible",
            QuoteCategory::Stoic => "Stoic",
            QuoteCategory::Dostoevsky => "Dostoevsky",
            QuoteCategory::WesternClassic => "Western Classic",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LengthTier {
    Short,
    Medium,
    Long,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MicSkipExtraQuoteMode {
    OncePerSession,
    PerQuote,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TypoTolerance {
    #[serde(default = "default_short_max_chars")]
    pub short_max_chars: usize,
    #[serde(default = "default_medium_max_chars")]
    pub medium_max_chars: usize,
    #[serde(default)]
    pub short_max_distance: usize,
    #[serde(default = "default_one")]
    pub medium_max_distance: usize,
    #[serde(default = "default_two")]
    pub long_max_distance: usize,
}

impl Default for TypoTolerance {
    fn default() -> Self {
        Self {
            short_max_chars: 10,
            medium_max_chars: 45,
            short_max_distance: 0,
            medium_max_distance: 1,
            long_max_distance: 2,
        }
    }
}

fn default_short_max_chars() -> usize {
    10
}
fn default_medium_max_chars() -> usize {
    45
}
fn default_one() -> usize {
    1
}
fn default_two() -> usize {
    2
}
fn default_true() -> bool {
    true
}
fn default_bible() -> QuoteCategory {
    QuoteCategory::Bible
}
fn default_pause_min() -> usize {
    DEFAULT_PAUSE_MIN_QUOTES
}
fn default_pause_bump() -> usize {
    DEFAULT_PAUSE_BUMP_QUOTES
}
fn default_short_words() -> usize {
    DEFAULT_SHORT_WORD_THRESHOLD
}
fn default_min_pause_words() -> usize {
    DEFAULT_MIN_PAUSE_TOTAL_WORDS
}
fn default_uninstall_quotes() -> usize {
    DEFAULT_UNINSTALL_QUOTES
}
fn default_history_size() -> usize {
    DEFAULT_RECENT_HISTORY_SIZE
}
fn default_cooldown_secs() -> u64 {
    DEFAULT_SEGMENT_COOLDOWN_SECS
}
fn default_segments_per_quote() -> usize {
    3
}
fn default_mic_skip_mode() -> MicSkipExtraQuoteMode {
    MicSkipExtraQuoteMode::OncePerSession
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChallengePolicy {
    #[serde(default = "default_bible")]
    pub first_quote_category: QuoteCategory,
    #[serde(default = "default_pause_min")]
    pub pause_min_quotes: usize,
    #[serde(default = "default_pause_bump")]
    pub pause_short_bump_quotes: usize,
    #[serde(default = "default_short_words")]
    pub short_word_threshold: usize,
    #[serde(default = "default_min_pause_words")]
    pub min_pause_total_words: usize,
    #[serde(default = "default_uninstall_quotes")]
    pub uninstall_quotes: usize,
    #[serde(default)]
    pub action_quote_counts: HashMap<ChallengeActionKind, usize>,
    #[serde(default = "default_history_size")]
    pub recent_history_size: usize,
    #[serde(default = "default_cooldown_secs")]
    pub segment_cooldown_seconds: u64,
    #[serde(default = "default_segments_per_quote")]
    pub segments_per_quote: usize,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default = "default_true")]
    pub normalize_whitespace: bool,
    #[serde(default = "default_true")]
    pub normalize_punctuation: bool,
    #[serde(default)]
    pub typo_tolerance: TypoTolerance,
    #[serde(default = "default_mic_skip_mode")]
    pub mic_skip_extra_quote_mode: MicSkipExtraQuoteMode,
    #[serde(default = "default_true")]
    pub require_audio_step: bool,
    #[serde(default = "default_true")]
    pub require_speak_step: bool,
    #[serde(default)]
    pub speech: SpeechVerifyConfig,
}

impl Default for ChallengePolicy {
    fn default() -> Self {
        let mut action_quote_counts = HashMap::new();
        action_quote_counts.insert(ChallengeActionKind::RemoveDomain, 5);
        action_quote_counts.insert(ChallengeActionKind::RemoveKeyword, 1);
        action_quote_counts.insert(ChallengeActionKind::RemoveUrlPath, 5);
        action_quote_counts.insert(ChallengeActionKind::DisableYoutubeGuard, 2);
        action_quote_counts.insert(ChallengeActionKind::QuitTray, 1);
        action_quote_counts.insert(ChallengeActionKind::Pause, DEFAULT_PAUSE_MIN_QUOTES);
        action_quote_counts.insert(ChallengeActionKind::Uninstall, DEFAULT_UNINSTALL_QUOTES);
        Self {
            first_quote_category: QuoteCategory::Bible,
            pause_min_quotes: DEFAULT_PAUSE_MIN_QUOTES,
            pause_short_bump_quotes: DEFAULT_PAUSE_BUMP_QUOTES,
            short_word_threshold: DEFAULT_SHORT_WORD_THRESHOLD,
            min_pause_total_words: DEFAULT_MIN_PAUSE_TOTAL_WORDS,
            uninstall_quotes: DEFAULT_UNINSTALL_QUOTES,
            action_quote_counts,
            recent_history_size: DEFAULT_RECENT_HISTORY_SIZE,
            segment_cooldown_seconds: DEFAULT_SEGMENT_COOLDOWN_SECS,
            segments_per_quote: 3,
            case_sensitive: false,
            normalize_whitespace: true,
            normalize_punctuation: true,
            typo_tolerance: TypoTolerance::default(),
            mic_skip_extra_quote_mode: MicSkipExtraQuoteMode::OncePerSession,
            require_audio_step: true,
            require_speak_step: true,
            speech: SpeechVerifyConfig::default(),
        }
    }
}

/// Supported external hardware proof providers (design-only stub for future
/// Samsung Galaxy Watch / Wear OS companion integration).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ExternalProvider {
    WearOsSmartwatch,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SmartwatchRequirement {
    Steps,
    HeartRateCooldown,
    WristConfirm,
    VoiceConfirm,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SmartwatchHooksConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_wear_os")]
    pub provider: ExternalProvider,
    #[serde(default)]
    pub supported_requirements: Vec<SmartwatchRequirement>,
    #[serde(default)]
    pub description: String,
}

fn default_wear_os() -> ExternalProvider {
    ExternalProvider::WearOsSmartwatch
}

impl Default for SmartwatchHooksConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: ExternalProvider::WearOsSmartwatch,
            supported_requirements: vec![
                SmartwatchRequirement::Steps,
                SmartwatchRequirement::HeartRateCooldown,
                SmartwatchRequirement::WristConfirm,
                SmartwatchRequirement::VoiceConfirm,
            ],
            description: "Reserved for future Samsung Galaxy Watch (Wear OS Data Layer API) verification signed via HMAC-SHA256.".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AudioBankConfig {
    pub codec: String,
    pub container: String,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub quality: String,
    pub model: String,
    pub model_revision: String,
    pub voice: String,
    pub lang: String,
    pub speed: f32,
    pub total_step: u32,
    pub manifest_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuoteEntry {
    pub id: String,
    pub category: QuoteCategory,
    pub author: String,
    pub work: String,
    pub reference: String,
    pub translation: String,
    pub source_url: String,
    pub text: String,
    pub segments: [String; 3],
    pub word_count: usize,
    pub char_count: usize,
    pub length_tier: LengthTier,
    pub text_sha256: String,
    pub audio_file: String,
    #[serde(default)]
    pub explanation: String,
}

impl QuoteEntry {
    pub fn is_short(&self, policy: &ChallengePolicy) -> bool {
        self.length_tier == LengthTier::Short || self.word_count < policy.short_word_threshold
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuoteBank {
    pub schema_version: u32,
    pub policy: ChallengePolicy,
    #[serde(default)]
    pub smartwatch_hooks: SmartwatchHooksConfig,
    pub audio: AudioBankConfig,
    pub quotes: Vec<QuoteEntry>,
}

impl QuoteBank {
    pub fn embedded() -> Self {
        Self::from_json(EMBEDDED_QUOTE_BANK_JSON)
            .expect("embedded challenges/challenges.json (schema v2) must be valid")
    }

    pub fn from_json(raw: &str) -> Result<Self, String> {
        let bank: Self =
            serde_json::from_str(raw).map_err(|e| format!("invalid quote bank v2 JSON: {e}"))?;
        bank.validate()?;
        Ok(bank)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != QUOTE_BANK_SCHEMA_VERSION {
            return Err(format!(
                "unsupported quote bank schema_version {} (expected {QUOTE_BANK_SCHEMA_VERSION})",
                self.schema_version
            ));
        }
        if self.quotes.is_empty() {
            return Err("quote bank must contain at least one quote".to_string());
        }
        if !self.quotes.iter().any(|q| q.category == self.policy.first_quote_category) {
            return Err(format!(
                "quote bank has no quotes matching first_quote_category {:?}",
                self.policy.first_quote_category
            ));
        }
        if self.policy.segments_per_quote != 3 {
            return Err(format!(
                "segments_per_quote must be 3 (got {})",
                self.policy.segments_per_quote
            ));
        }
        let mut seen = HashSet::new();
        for q in &self.quotes {
            if q.id.trim().is_empty() {
                return Err("quote entry has empty id".to_string());
            }
            if !seen.insert(q.id.as_str()) {
                return Err(format!("duplicate quote id '{}'", q.id));
            }
            if q.text.trim().is_empty() {
                return Err(format!("quote '{}' has empty text", q.id));
            }
            for (i, seg) in q.segments.iter().enumerate() {
                if seg.trim().is_empty() {
                    return Err(format!("quote '{}' segment {} is empty", q.id, i + 1));
                }
            }
            let joined = q
                .segments
                .iter()
                .map(|s| s.trim())
                .collect::<Vec<_>>()
                .join(" ");
            let norm_expected = q.text.split_whitespace().collect::<Vec<_>>().join(" ");
            if joined != norm_expected {
                return Err(format!(
                    "quote '{}' segments do not reconstruct quote text",
                    q.id
                ));
            }
        }
        Ok(())
    }

    pub fn by_id(&self, id: &str) -> Option<&QuoteEntry> {
        self.quotes.iter().find(|q| q.id == id)
    }

    pub fn by_category(&self, cat: QuoteCategory) -> Vec<&QuoteEntry> {
        self.quotes.iter().filter(|q| q.category == cat).collect()
    }
}

/// Optional audio manifest (`challenges/audio_manifest.json`) metadata used by
/// the GUI/client to verify SHA-256 checksums before playing external clips.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AudioManifest {
    #[serde(default)]
    pub codec: String,
    #[serde(default)]
    pub sample_rate_hz: u32,
    #[serde(default)]
    pub clips: HashMap<String, AudioManifestClip>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioManifestClip {
    pub file: String,
    pub sha256: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub duration_s: f64,
    #[serde(default)]
    pub text_sha256: String,
}

impl AudioManifest {
    pub fn from_json(raw: &str) -> Result<Self, String> {
        serde_json::from_str(raw).map_err(|e| format!("invalid audio_manifest.json: {e}"))
    }
}

/// Pure Rust balanced 3-segment splitter on word boundaries, preferring clause
/// punctuation (`;`, `.`, `!`, `?`, `:`, `,`, `-`) and avoiding orphan 1-2 word
/// segments.
pub fn split_three_segments(text: &str) -> Result<[String; 3], String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let n = words.len();
    if n < 9 {
        return Err(format!(
            "quote too short ({n} words) to split into 3 balanced segments"
        ));
    }

    let joined_len: usize = words.iter().map(|w| w.len()).sum::<usize>() + (n - 1);
    let target = joined_len as f64 / 3.0;

    let mut cum_chars = Vec::with_capacity(n + 1);
    cum_chars.push(0usize);
    for (idx, w) in words.iter().enumerate() {
        let prev = *cum_chars.last().unwrap();
        cum_chars.push(prev + w.len() + usize::from(idx > 0));
    }

    let punct_bonus = |word: &str| -> f64 {
        if word.ends_with([';', '.', '!', '?'])
            || word.ends_with(".\"")
            || word.ends_with("!\"")
            || word.ends_with("?\"")
        {
            28.0
        } else if word.ends_with(':') || word.ends_with(":\"") {
            22.0
        } else if word.ends_with([',', ')']) || word.ends_with(",\"") {
            16.0
        } else if word == "-" || word.ends_with('-') {
            12.0
        } else {
            let bare: String = word
                .chars()
                .filter(|c| c.is_ascii_alphabetic())
                .collect::<String>()
                .to_ascii_lowercase();
            if matches!(
                bare.as_str(),
                "the"
                    | "a"
                    | "an"
                    | "of"
                    | "to"
                    | "in"
                    | "for"
                    | "with"
                    | "on"
                    | "at"
                    | "by"
                    | "and"
                    | "or"
                    | "but"
                    | "his"
                    | "her"
                    | "my"
                    | "our"
                    | "your"
                    | "their"
                    | "not"
                    | "is"
                    | "are"
                    | "was"
                    | "were"
                    | "be"
                    | "that"
                    | "which"
                    | "who"
                    | "as"
            ) {
                -14.0
            } else {
                0.0
            }
        }
    };

    let min_seg_words = 3usize;
    let mut best_pair = (n / 3, (2 * n) / 3);
    let mut best_score = f64::NEG_INFINITY;

    for i in min_seg_words..=(n - 2 * min_seg_words) {
        let len1 = cum_chars[i];
        for j in (i + min_seg_words)..=(n - min_seg_words) {
            let len2 = cum_chars[j].saturating_sub(cum_chars[i] + 1);
            let len3 = cum_chars[n].saturating_sub(cum_chars[j] + 1);
            if len1.min(len2).min(len3) < 10 {
                continue;
            }
            let imbalance = (len1 as f64 - target).abs()
                + (len2 as f64 - target).abs()
                + (len3 as f64 - target).abs();
            let max_l = len1.max(len2).max(len3);
            let min_l = len1.min(len2).min(len3);
            let ratio_penalty = if max_l > min_l * 2 + min_l / 5 {
                40.0
            } else {
                0.0
            };
            let score =
                punct_bonus(words[i - 1]) + punct_bonus(words[j - 1]) - imbalance * 0.55 - ratio_penalty;
            if score > best_score {
                best_score = score;
                best_pair = (i, j);
            }
        }
    }

    let (i, j) = best_pair;
    Ok([
        words[..i].join(" "),
        words[i..j].join(" "),
        words[j..].join(" "),
    ])
}

/// Normalizes quotes, apostrophes, dashes, whitespace, and optionally case for
/// tolerant segment verification.
pub fn normalize_for_tolerant_compare(
    input: &str,
    case_sensitive: bool,
    normalize_ws: bool,
    normalize_punct: bool,
) -> String {
    let mut mapped = String::with_capacity(input.len());
    for ch in input.chars() {
        let c = if normalize_punct {
            match ch {
                '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' => '\'',
                '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{2033}' => '"',
                '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}' => '-',
                '\u{00A0}' | '\u{2002}' | '\u{2003}' | '\u{2009}' | '\u{202F}' => ' ',
                other => other,
            }
        } else {
            ch
        };
        mapped.push(c);
    }

    let ws_norm = if normalize_ws {
        mapped.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        mapped.trim().to_string()
    };

    if case_sensitive {
        ws_norm
    } else {
        ws_norm.to_lowercase()
    }
}

/// Unicode scalar-value Levenshtein edit distance.
pub fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }
    let mut prev: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];
    for i in 1..=m {
        curr[0] = i;
        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            curr[j] = (prev[j] + 1)
                .min(curr[j - 1] + 1)
                .min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[n]
}

pub fn max_allowed_typo_distance(expected_char_len: usize, tol: &TypoTolerance) -> usize {
    if expected_char_len < tol.short_max_chars {
        tol.short_max_distance
    } else if expected_char_len <= tol.medium_max_chars {
        tol.medium_max_distance
    } else {
        tol.long_max_distance
    }
}

/// Returns `true` if `got_words` equals `exp_words` with exactly one word removed.
fn is_exact_word_deletion(exp_words: &[&str], got_words: &[&str]) -> bool {
    if got_words.len() + 1 != exp_words.len() {
        return false;
    }
    for skip in 0..exp_words.len() {
        let mut gi = 0;
        let mut ok = true;
        for (ei, ew) in exp_words.iter().enumerate() {
            if ei == skip {
                continue;
            }
            if got_words[gi] != *ew {
                ok = false;
                break;
            }
            gi += 1;
        }
        if ok {
            return true;
        }
    }
    false
}

/// Validates a typed segment against `expected` using configurable whitespace,
/// punctuation, casing, and proportional typo tolerance while rejecting skipped
/// words and gibberish.
pub fn verify_segment_response(
    expected: &str,
    response: &str,
    policy: &ChallengePolicy,
) -> Result<usize, String> {
    let exp = normalize_for_tolerant_compare(
        expected,
        policy.case_sensitive,
        policy.normalize_whitespace,
        policy.normalize_punctuation,
    );
    let got = normalize_for_tolerant_compare(
        response,
        policy.case_sensitive,
        policy.normalize_whitespace,
        policy.normalize_punctuation,
    );
    if exp.is_empty() {
        return Err("expected segment text is empty".to_string());
    }
    if got.is_empty() {
        return Err("please type the segment shown above".to_string());
    }
    if got == exp {
        return Ok(0);
    }

    let exp_words: Vec<&str> = exp.split_whitespace().collect();
    let got_words: Vec<&str> = got.split_whitespace().collect();

    if is_exact_word_deletion(&exp_words, &got_words) {
        return Err("a word appears to have been skipped — please type every word".to_string());
    }

    let word_diff = exp_words.len().abs_diff(got_words.len());
    if word_diff > 1 {
        return Err(format!(
            "word count mismatch (expected {} word(s), got {})",
            exp_words.len(),
            got_words.len()
        ));
    }

    let max_dist = max_allowed_typo_distance(exp.chars().count(), &policy.typo_tolerance);
    let dist = levenshtein_distance(&exp, &got);
    if dist <= max_dist {
        Ok(dist)
    } else {
        Err(format!(
            "segment did not match closely enough (edit distance {dist}, max allowed {max_dist})"
        ))
    }
}

/// Persisted ring buffer of recently used quote IDs to avoid repetition across
/// sessions.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecentQuoteHistory {
    pub max_len: usize,
    pub ids: VecDeque<String>,
}

impl Default for RecentQuoteHistory {
    fn default() -> Self {
        Self::new(DEFAULT_RECENT_HISTORY_SIZE)
    }
}

impl RecentQuoteHistory {
    pub fn new(max_len: usize) -> Self {
        Self {
            max_len: max_len.max(1),
            ids: VecDeque::new(),
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.iter().any(|x| x == id)
    }

    pub fn record(&mut self, id: &str) {
        if let Some(pos) = self.ids.iter().position(|x| x == id) {
            self.ids.remove(pos);
        }
        self.ids.push_back(id.to_string());
        while self.ids.len() > self.max_len {
            self.ids.pop_front();
        }
    }

    pub fn record_many(&mut self, ids: &[String]) {
        for id in ids {
            self.record(id);
        }
    }
}

fn random_u64() -> u64 {
    let mut buf = [0u8; 8];
    getrandom::getrandom(&mut buf).expect("OS RNG unavailable");
    u64::from_le_bytes(buf)
}

/// Minimal deterministic PRNG (xorshift64*) for test reproducibility and OS-seeded shuffles.
struct Rng(u64);

impl Rng {
    fn from_os() -> Self {
        let s = random_u64();
        Self(if s == 0 { 0x9E37_79B9_7F4A_7C15 } else { s })
    }

    fn from_seed(seed: u64) -> Self {
        Self(if seed == 0 { 0xD1B5_4A32_D192_ED03 } else { seed })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn pick_index(&mut self, len: usize) -> usize {
        (self.next_u64() as usize) % len
    }
}

fn pick_from_category<'a>(
    bank: &'a QuoteBank,
    category: QuoteCategory,
    session_used: &HashSet<String>,
    history: &RecentQuoteHistory,
    rng: &mut Rng,
) -> Option<&'a QuoteEntry> {
    let fresh: Vec<&QuoteEntry> = bank
        .quotes
        .iter()
        .filter(|q| {
            q.category == category && !session_used.contains(&q.id) && !history.contains(&q.id)
        })
        .collect();
    if !fresh.is_empty() {
        return Some(fresh[rng.pick_index(fresh.len())]);
    }
    // Fallback if all quotes in this category are inside recent history:
    // pick one not used in THIS session, preferring least-recently-used.
    let not_in_session: Vec<&QuoteEntry> = bank
        .quotes
        .iter()
        .filter(|q| q.category == category && !session_used.contains(&q.id))
        .collect();
    if not_in_session.is_empty() {
        return None;
    }
    Some(not_in_session[rng.pick_index(not_in_session.len())])
}

fn pick_next_rotating<'a>(
    bank: &'a QuoteBank,
    last_category: Option<QuoteCategory>,
    step_idx: usize,
    session_used: &HashSet<String>,
    history: &RecentQuoteHistory,
    rng: &mut Rng,
) -> Result<&'a QuoteEntry, String> {
    // Rotate across all 4 categories starting after Bible so sessions feel rich and varied.
    let rotation = [
        QuoteCategory::Stoic,
        QuoteCategory::Dostoevsky,
        QuoteCategory::WesternClassic,
        QuoteCategory::Bible,
    ];
    for offset in 0..rotation.len() {
        let cand_cat = rotation[(step_idx + offset) % rotation.len()];
        if Some(cand_cat) == last_category {
            continue;
        }
        if let Some(q) = pick_from_category(bank, cand_cat, session_used, history, rng) {
            return Ok(q);
        }
    }
    // Last resort: any category not yet used in this session
    if let Some(last) = last_category {
        if let Some(q) = pick_from_category(bank, last, session_used, history, rng) {
            return Ok(q);
        }
    }
    let any: Vec<&QuoteEntry> = bank
        .quotes
        .iter()
        .filter(|q| !session_used.contains(&q.id))
        .collect();
    if any.is_empty() {
        return Err("quote bank exhausted for current session".to_string());
    }
    Ok(any[rng.pick_index(any.len())])
}

pub fn base_quote_count(bank: &QuoteBank, action: ChallengeActionKind) -> usize {
    match action {
        ChallengeActionKind::Pause => bank.policy.pause_min_quotes.max(1),
        ChallengeActionKind::Uninstall => bank.policy.uninstall_quotes.max(1),
        other => bank
            .policy
            .action_quote_counts
            .get(&other)
            .copied()
            .unwrap_or(1)
            .max(1),
    }
}

/// Selects the quote sequence for a session using OS randomness.
///
/// Guarantees:
/// - First quote is ALWAYS `policy.first_quote_category` (`Bible`).
/// - Subsequent quotes are distinct and rotate categories while avoiding recent history.
/// - For `Pause`: if any of the 4 drawn quotes is short (`< short_word_threshold`
///   words or `length_tier == Short`) OR total words across the 4 `< min_pause_total_words`,
///   automatically bumps the session from 4 quotes to 5 quotes!
/// - For `Uninstall`: draws 7 distinct quotes.
pub fn select_session_quotes<'a>(
    bank: &'a QuoteBank,
    action: ChallengeActionKind,
    history: &RecentQuoteHistory,
) -> Result<(Vec<&'a QuoteEntry>, bool), String> {
    let mut rng = Rng::from_os();
    select_session_quotes_with_rng(bank, action, history, &mut rng)
}

pub fn select_session_quotes_seeded<'a>(
    bank: &'a QuoteBank,
    action: ChallengeActionKind,
    history: &RecentQuoteHistory,
    seed: u64,
) -> Result<(Vec<&'a QuoteEntry>, bool), String> {
    let mut rng = Rng::from_seed(seed);
    select_session_quotes_with_rng(bank, action, history, &mut rng)
}

fn select_session_quotes_with_rng<'a>(
    bank: &'a QuoteBank,
    action: ChallengeActionKind,
    history: &RecentQuoteHistory,
    rng: &mut Rng,
) -> Result<(Vec<&'a QuoteEntry>, bool), String> {
    let target = base_quote_count(bank, action);
    let mut selected: Vec<&'a QuoteEntry> = Vec::with_capacity(target + 1);
    let mut used: HashSet<String> = HashSet::new();

    // 1. First quote MUST be from policy.first_quote_category (Bible).
    let first = pick_from_category(bank, bank.policy.first_quote_category, &used, history, rng)
        .ok_or_else(|| {
            format!(
                "no quotes available in required first category {:?}",
                bank.policy.first_quote_category
            )
        })?;
    used.insert(first.id.clone());
    selected.push(first);

    // 2. Subsequent quotes rotate categories and remain distinct.
    let mut last_cat = Some(first.category);
    for idx in 0..(target.saturating_sub(1)) {
        let next = pick_next_rotating(bank, last_cat, idx, &used, history, rng)?;
        last_cat = Some(next.category);
        used.insert(next.id.clone());
        selected.push(next);
    }

    // 3. Pause short-quote bump rule (4 -> 5).
    let mut bumped = false;
    if action == ChallengeActionKind::Pause && target == bank.policy.pause_min_quotes {
        let has_short = selected.iter().any(|q| q.is_short(&bank.policy));
        let total_words: usize = selected.iter().map(|q| q.word_count).sum();
        if (has_short || total_words < bank.policy.min_pause_total_words)
            && bank.policy.pause_short_bump_quotes > selected.len()
        {
            while selected.len() < bank.policy.pause_short_bump_quotes {
                let extra =
                    pick_next_rotating(bank, last_cat, selected.len(), &used, history, rng)?;
                last_cat = Some(extra.category);
                used.insert(extra.id.clone());
                selected.push(extra);
                bumped = true;
            }
        }
    }

    Ok((selected, bumped))
}

pub fn draw_extra_quote<'a>(
    bank: &'a QuoteBank,
    existing_ids: &[String],
    last_category: Option<QuoteCategory>,
    history: &RecentQuoteHistory,
) -> Result<&'a QuoteEntry, String> {
    let mut rng = Rng::from_os();
    let used: HashSet<String> = existing_ids.iter().cloned().collect();
    pick_next_rotating(bank, last_category, existing_ids.len(), &used, history, &mut rng)
}

/// Typed step model for multi-quote challenge sessions and future Wear OS hooks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "step_type", rename_all = "snake_case")]
pub enum ChallengeStep {
    ListenAudio {
        quote_id: String,
    },
    TypeSegment {
        quote_id: String,
        segment_index: usize,
        total_segments: usize,
        expected_text: String,
    },
    Cooldown {
        seconds: u64,
    },
    SpeakQuote {
        quote_id: String,
        skippable: bool,
    },
    ExternalProof {
        provider: ExternalProvider,
        challenge_nonce: String,
        requirement: SmartwatchRequirement,
        expires_at: u64,
    },
}

/// Client submission for the currently active `ChallengeStep`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepSubmission {
    AudioListened,
    SegmentTyped { text: String },
    CooldownComplete,
    SpeechVerified { output: TranscriptionOutput },
    SkipMicrophone,
    ExternalProof { payload: ExternalProofPayload },
    /// Temporary testing shortcut jumping straight to the next step.
    // TODO: remove before final release
    DevSkipStep,
}

/// Signed payload contract for future Samsung Galaxy Watch (Wear OS) companion proofs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExternalProofPayload {
    pub provider: ExternalProvider,
    pub challenge_nonce: String,
    pub requirement: SmartwatchRequirement,
    pub proof_json: String,
    pub issued_at: u64,
    pub expires_at: u64,
    pub hmac_sha256: String,
}

/// Pluggable speech verifier trait. Leave heavy STT models (e.g., Whisper or
/// sherpa-onnx) out of `guard-service.exe`; future implementations plug into
/// `guard-gui.exe` or the Android companion app and pass transcripts here.
pub trait SpeechVerifier: Send + Sync {
    fn is_available(&self) -> bool;
    fn verify_transcript(
        &self,
        expected_quote: &str,
        spoken_transcript: &str,
        policy: &ChallengePolicy,
    ) -> Result<(), String>;
}

/// Default microphone verifier stub used when no local STT backend is attached.
#[derive(Debug, Default)]
pub struct UnavailableSpeechVerifier;

impl SpeechVerifier for UnavailableSpeechVerifier {
    fn is_available(&self) -> bool {
        false
    }

    fn verify_transcript(
        &self,
        expected_quote: &str,
        spoken_transcript: &str,
        policy: &ChallengePolicy,
    ) -> Result<(), String> {
        let exp = normalize_for_tolerant_compare(expected_quote, false, true, true);
        let got = normalize_for_tolerant_compare(spoken_transcript, false, true, true);
        if got.is_empty() {
            return Err("no speech transcript provided (use Skip if no microphone is available)".to_string());
        }
        // When a future STT backend passes a real transcript, enforce high similarity.
        let exp_words: Vec<&str> = exp.split_whitespace().collect();
        let got_words: Vec<&str> = got.split_whitespace().collect();
        let max_dist = (exp.chars().count() / 6).max(policy.typo_tolerance.long_max_distance);
        let dist = levenshtein_distance(&exp, &got);
        if got_words.len() + 2 < exp_words.len() || dist > max_dist {
            return Err("spoken transcript did not match the quote closely enough".to_string());
        }
        Ok(())
    }
}

/// Pluggable external hardware proof verifier (e.g., future Samsung Galaxy Watch
/// via Wear OS Data Layer API). Verification runs server-side in
/// `guard-service.exe` using the challenge nonce and installation HMAC key.
pub trait ExternalProofVerifier: Send + Sync {
    fn is_enabled(&self) -> bool;
    fn verify(
        &self,
        expected_provider: ExternalProvider,
        expected_nonce: &str,
        expected_requirement: SmartwatchRequirement,
        payload: &ExternalProofPayload,
        signing_key: &[u8],
        now: u64,
    ) -> Result<(), String>;
}

/// Helper verifying an HMAC-SHA256–signed external proof payload against a
/// challenge nonce and expiration window.
pub fn verify_external_proof_hmac(
    expected_provider: ExternalProvider,
    expected_nonce: &str,
    expected_requirement: SmartwatchRequirement,
    payload: &ExternalProofPayload,
    signing_key: &[u8],
    now: u64,
) -> Result<(), String> {
    if payload.provider != expected_provider {
        return Err("external proof provider mismatch".to_string());
    }
    if payload.challenge_nonce != expected_nonce {
        return Err("external proof challenge nonce mismatch".to_string());
    }
    if payload.requirement != expected_requirement {
        return Err("external proof requirement mismatch".to_string());
    }
    if now < payload.issued_at || now >= payload.expires_at {
        return Err("external proof expired or not yet valid".to_string());
    }
    let canonical = format!(
        "{:?}|{:?}|{}|{}|{}|{}",
        payload.provider,
        payload.requirement,
        payload.challenge_nonce,
        payload.issued_at,
        payload.expires_at,
        payload.proof_json
    );
    if !verify_hmac_hex(signing_key, canonical.as_bytes(), &payload.hmac_sha256) {
        return Err("external proof HMAC-SHA256 signature invalid".to_string());
    }
    Ok(())
}

/// Produces a canonical HMAC-SHA256 tag for an `ExternalProofPayload` (tests & companion tools).
pub fn sign_external_proof_payload(
    signing_key: &[u8],
    provider: ExternalProvider,
    requirement: SmartwatchRequirement,
    challenge_nonce: &str,
    issued_at: u64,
    expires_at: u64,
    proof_json: &str,
) -> ExternalProofPayload {
    let canonical = format!(
        "{provider:?}|{requirement:?}|{challenge_nonce}|{issued_at}|{expires_at}|{proof_json}"
    );
    let mac = compute_hmac_hex(signing_key, canonical.as_bytes());
    ExternalProofPayload {
        provider,
        challenge_nonce: challenge_nonce.to_string(),
        requirement,
        proof_json: proof_json.to_string(),
        issued_at,
        expires_at,
        hmac_sha256: mac,
    }
}

/// Default stub disabling external smartwatch proofs until Wear OS integration is enabled.
#[derive(Debug, Default)]
pub struct DisabledExternalProofVerifier;

impl ExternalProofVerifier for DisabledExternalProofVerifier {
    fn is_enabled(&self) -> bool {
        false
    }

    fn verify(
        &self,
        expected_provider: ExternalProvider,
        expected_nonce: &str,
        expected_requirement: SmartwatchRequirement,
        payload: &ExternalProofPayload,
        signing_key: &[u8],
        now: u64,
    ) -> Result<(), String> {
        // Still validate full cryptographic signature contract if ever called in tests.
        verify_external_proof_hmac(
            expected_provider,
            expected_nonce,
            expected_requirement,
            payload,
            signing_key,
            now,
        )
    }
}

/// Lightweight quote payload sent over IPC (keeps messages tiny, < 2 KB).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuoteView {
    pub id: String,
    pub category: QuoteCategory,
    pub author: String,
    pub work: String,
    pub reference: String,
    pub translation: String,
    pub text: String,
    pub segments: [String; 3],
    pub word_count: usize,
    pub length_tier: LengthTier,
    pub audio_file: String,
    pub audio_sha256: Option<String>,
    #[serde(default)]
    pub audio_duration_ms: Option<u64>,
    #[serde(default)]
    pub explanation: String,
}

/// Client-facing snapshot of an active multi-quote challenge session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChallengeSessionView {
    pub session_id: String,
    pub action: ProtectedAction,
    pub current_quote_index: usize,
    pub total_quotes: usize,
    pub total_words: usize,
    pub pause_bumped_to_five: bool,
    pub mic_skip_penalty_applied: bool,
    pub mic_skip_mode: MicSkipExtraQuoteMode,
    pub speech_verifier_available: bool,
    #[serde(default)]
    pub speech_config: SpeechVerifyConfig,
    pub current_step_index: usize,
    pub total_steps: usize,
    pub current_step: ChallengeStep,
    pub current_quote: QuoteView,
    pub next_quote_id: Option<String>,
    pub next_audio_file: Option<String>,
    pub next_audio_sha256: Option<String>,
    pub segment_cooldown_seconds: u64,
    pub step_started_at: u64,
    pub last_progress_at: u64,
    pub expires_at: u64,
    pub notice: Option<String>,
}

fn build_steps_for_quote(quote: &QuoteEntry, policy: &ChallengePolicy) -> Vec<ChallengeStep> {
    let mut steps = Vec::with_capacity(8);
    if policy.require_audio_step {
        steps.push(ChallengeStep::ListenAudio {
            quote_id: quote.id.clone(),
        });
    }
    for (idx, seg) in quote.segments.iter().enumerate() {
        steps.push(ChallengeStep::TypeSegment {
            quote_id: quote.id.clone(),
            segment_index: idx,
            total_segments: quote.segments.len(),
            expected_text: seg.clone(),
        });
        if policy.segment_cooldown_seconds > 0 {
            steps.push(ChallengeStep::Cooldown {
                seconds: policy.segment_cooldown_seconds,
            });
        }
    }
    if policy.require_speak_step {
        steps.push(ChallengeStep::SpeakQuote {
            quote_id: quote.id.clone(),
            skippable: true,
        });
    }
    steps
}

#[derive(Debug)]
struct ActiveSession {
    action: ProtectedAction,
    quote_ids: Vec<String>,
    quote_step_ranges: Vec<(usize, usize)>,
    steps: Vec<ChallengeStep>,
    step_idx: usize,
    step_started_at: u64,
    last_progress_at: u64,
    expires_at: u64,
    pause_bumped_to_five: bool,
    mic_skip_penalty_count: usize,
    last_notice: Option<String>,
}

#[derive(Debug)]
pub enum AdvanceOutcome {
    InProgress(ChallengeSessionView),
    Completed {
        action: ProtectedAction,
        completed_quote_ids: Vec<String>,
    },
}

/// Server-side multi-quote challenge session manager.
/// Authorizes unlock tokens strictly after every step (including cooldown waits
/// and optional mic-skip extra quotes) is verified server-side.
pub struct QuoteChallengeManager {
    bank: QuoteBank,
    manifest: AudioManifest,
    history: RecentQuoteHistory,
    speech_verifier: Box<dyn SpeechVerifier>,
    external_verifier: Box<dyn ExternalProofVerifier>,
    sessions: HashMap<String, ActiveSession>,
    ttl_secs: u64,
}

impl QuoteChallengeManager {
    pub fn embedded(history: RecentQuoteHistory, manifest: AudioManifest) -> Self {
        Self::new(
            QuoteBank::embedded(),
            manifest,
            history,
            Box::new(UnavailableSpeechVerifier),
            Box::new(DisabledExternalProofVerifier),
        )
    }

    pub fn new(
        bank: QuoteBank,
        manifest: AudioManifest,
        mut history: RecentQuoteHistory,
        speech_verifier: Box<dyn SpeechVerifier>,
        external_verifier: Box<dyn ExternalProofVerifier>,
    ) -> Self {
        history.max_len = bank.policy.recent_history_size.max(1);
        Self {
            bank,
            manifest,
            history,
            speech_verifier,
            external_verifier,
            sessions: HashMap::new(),
            ttl_secs: DEFAULT_SESSION_TTL_SECS,
        }
    }

    pub fn history(&self) -> &RecentQuoteHistory {
        &self.history
    }

    pub fn bank(&self) -> &QuoteBank {
        &self.bank
    }

    fn quote_view(&self, q: &QuoteEntry) -> QuoteView {
        let clip = self.manifest.clips.get(&q.id);
        let sha = clip.map(|c| c.sha256.clone());
        let duration_ms = clip
            .map(|c| (c.duration_s * 1000.0).round() as u64)
            .filter(|&ms| ms > 0);
        QuoteView {
            id: q.id.clone(),
            category: q.category,
            author: q.author.clone(),
            work: q.work.clone(),
            reference: q.reference.clone(),
            translation: q.translation.clone(),
            text: q.text.clone(),
            segments: q.segments.clone(),
            word_count: q.word_count,
            length_tier: q.length_tier,
            audio_file: q.audio_file.clone(),
            audio_sha256: sha,
            audio_duration_ms: duration_ms,
            explanation: q.explanation.clone(),
        }
    }

    fn session_view(&self, session_id: &str, s: &ActiveSession) -> Result<ChallengeSessionView, String> {
        let current_step = s
            .steps
            .get(s.step_idx)
            .cloned()
            .ok_or_else(|| "session has no remaining steps".to_string())?;
        let current_quote_idx = s
            .quote_step_ranges
            .iter()
            .position(|(start, end)| s.step_idx >= *start && s.step_idx < *end)
            .unwrap_or(0);
        let qid = &s.quote_ids[current_quote_idx];
        let q = self
            .bank
            .by_id(qid)
            .ok_or_else(|| format!("missing quote '{qid}'"))?;
        let total_words: usize = s
            .quote_ids
            .iter()
            .filter_map(|id| self.bank.by_id(id))
            .map(|entry| entry.word_count)
            .sum();

        let (next_quote_id, next_audio_file, next_audio_sha256) =
            if let Some(nid) = s.quote_ids.get(current_quote_idx + 1) {
                if let Some(nq) = self.bank.by_id(nid) {
                    let sha = self.manifest.clips.get(nid).map(|c| c.sha256.clone());
                    (Some(nid.clone()), Some(nq.audio_file.clone()), sha)
                } else {
                    (None, None, None)
                }
            } else {
                (None, None, None)
            };

        Ok(ChallengeSessionView {
            session_id: session_id.to_string(),
            action: s.action.clone(),
            current_quote_index: current_quote_idx,
            total_quotes: s.quote_ids.len(),
            total_words,
            pause_bumped_to_five: s.pause_bumped_to_five,
            mic_skip_penalty_applied: s.mic_skip_penalty_count > 0,
            mic_skip_mode: self.bank.policy.mic_skip_extra_quote_mode,
            speech_verifier_available: self.speech_verifier.is_available(),
            speech_config: self.bank.policy.speech.clone(),
            current_step_index: s.step_idx,
            total_steps: s.steps.len(),
            current_step,
            current_quote: self.quote_view(q),
            next_quote_id,
            next_audio_file,
            next_audio_sha256,
            segment_cooldown_seconds: self.bank.policy.segment_cooldown_seconds,
            step_started_at: s.step_started_at,
            last_progress_at: s.last_progress_at,
            expires_at: s.expires_at,
            notice: s.last_notice.clone(),
        })
    }

    pub fn start_session(&mut self, action: ProtectedAction) -> Result<ChallengeSessionView, String> {
        self.start_session_at(action, unix_now_secs())
    }

    pub fn start_session_at(
        &mut self,
        action: ProtectedAction,
        now: u64,
    ) -> Result<ChallengeSessionView, String> {
        self.sessions.retain(|_, s| s.expires_at > now);
        let (quote_ids, quote_words, bumped) = {
            let (quotes, bumped) =
                select_session_quotes(&self.bank, action.kind(), &self.history)?;
            let ids: Vec<String> = quotes.iter().map(|q| q.id.clone()).collect();
            let words: usize = quotes.iter().map(|q| q.word_count).sum();
            (ids, words, bumped)
        };
        self.create_session_from_ids(action, quote_ids, quote_words, bumped, now)
    }

    pub fn start_session_seeded_at(
        &mut self,
        action: ProtectedAction,
        seed: u64,
        now: u64,
    ) -> Result<ChallengeSessionView, String> {
        self.sessions.retain(|_, s| s.expires_at > now);
        let (quote_ids, quote_words, bumped) = {
            let (quotes, bumped) =
                select_session_quotes_seeded(&self.bank, action.kind(), &self.history, seed)?;
            let ids: Vec<String> = quotes.iter().map(|q| q.id.clone()).collect();
            let words: usize = quotes.iter().map(|q| q.word_count).sum();
            (ids, words, bumped)
        };
        self.create_session_from_ids(action, quote_ids, quote_words, bumped, now)
    }

    fn create_session_from_ids(
        &mut self,
        action: ProtectedAction,
        quote_ids: Vec<String>,
        total_words: usize,
        bumped: bool,
        now: u64,
    ) -> Result<ChallengeSessionView, String> {
        let mut id_bytes = [0u8; 16];
        getrandom::getrandom(&mut id_bytes).expect("OS RNG unavailable");
        let session_id = hex::encode(id_bytes);

        let mut quote_step_ranges = Vec::with_capacity(quote_ids.len());
        let mut steps = Vec::new();
        for qid in &quote_ids {
            let q = self
                .bank
                .by_id(qid)
                .ok_or_else(|| format!("missing quote '{qid}'"))?;
            let start = steps.len();
            steps.extend(build_steps_for_quote(q, &self.bank.policy));
            let end = steps.len();
            quote_step_ranges.push((start, end));
        }

        let initial_notice = if bumped {
            Some(format!(
                "Short-quote rule active: session expanded to {} quotes (total {total_words} words).",
                quote_ids.len()
            ))
        } else {
            None
        };

        let session = ActiveSession {
            action,
            quote_ids,
            quote_step_ranges,
            steps,
            step_idx: 0,
            step_started_at: now,
            last_progress_at: now,
            expires_at: now + self.ttl_secs,
            pause_bumped_to_five: bumped,
            mic_skip_penalty_count: 0,
            last_notice: initial_notice,
        };

        let view = self.session_view(&session_id, &session)?;
        self.sessions.insert(session_id, session);
        Ok(view)
    }

    pub fn advance(
        &mut self,
        session_id: &str,
        submission: StepSubmission,
        signing_key: &[u8],
    ) -> Result<AdvanceOutcome, String> {
        self.advance_at(session_id, submission, signing_key, unix_now_secs())
    }

    pub fn advance_at(
        &mut self,
        session_id: &str,
        submission: StepSubmission,
        signing_key: &[u8],
        now: u64,
    ) -> Result<AdvanceOutcome, String> {
        let Some(s) = self.sessions.get_mut(session_id) else {
            return Err("challenge session not found or already completed".to_string());
        };
        if now >= s.expires_at {
            self.sessions.remove(session_id);
            return Err("challenge session expired".to_string());
        }
        if now.saturating_sub(s.last_progress_at) >= SESSION_INACTIVITY_TIMEOUT_SECS {
            self.sessions.remove(session_id);
            return Err("challenge session reset after 5 minutes of inactivity".to_string());
        }

        let step = s
            .steps
            .get(s.step_idx)
            .cloned()
            .ok_or_else(|| "challenge session has no active step".to_string())?;

        s.last_notice = None;
        let mut append_extra = false;

        match (&step, submission) {
            (_, StepSubmission::DevSkipStep) if ENABLE_DEV_SKIP => {
                s.last_notice = Some("Skipped step (dev test mode).".to_string());
            }
            (ChallengeStep::ListenAudio { .. }, StepSubmission::AudioListened) => {}
            (
                ChallengeStep::TypeSegment { expected_text, .. },
                StepSubmission::SegmentTyped { text },
            ) => {
                let dist = verify_segment_response(expected_text, &text, &self.bank.policy)?;
                if dist > 0 {
                    s.last_notice = Some(format!(
                        "Segment accepted with {dist} minor typo(s) tolerated."
                    ));
                }
            }
            (ChallengeStep::Cooldown { seconds }, StepSubmission::CooldownComplete) => {
                let earliest = s.step_started_at.saturating_add(*seconds);
                if now < earliest {
                    let rem = earliest - now;
                    return Err(format!(
                        "please wait {rem} more second(s) before continuing"
                    ));
                }
            }
            (
                ChallengeStep::SpeakQuote { quote_id, .. },
                StepSubmission::SpeechVerified { output },
            ) => {
                let q = self
                    .bank
                    .by_id(quote_id)
                    .ok_or_else(|| format!("missing quote '{quote_id}'"))?;
                let ref_dur_ms = self
                    .manifest
                    .clips
                    .get(quote_id)
                    .map(|c| (c.duration_s * 1000.0).round() as u64)
                    .filter(|&ms| ms > 0);
                let result =
                    verify_spoken_quote(&q.text, ref_dur_ms, &output, &self.bank.policy.speech);
                if !result.passed {
                    let msg = result
                        .failure_reason
                        .map(|r| r.display_message())
                        .unwrap_or_else(|| "spoken quote verification failed".to_string());
                    return Err(msg);
                }
                s.last_notice = Some(format!(
                    "Spoken quote verified ({:.0}% match).",
                    result.matched_ratio * 100.0
                ));
            }
            (ChallengeStep::SpeakQuote { skippable: true, .. }, StepSubmission::SkipMicrophone) => {
                let should_add = match self.bank.policy.mic_skip_extra_quote_mode {
                    MicSkipExtraQuoteMode::OncePerSession => s.mic_skip_penalty_count == 0,
                    MicSkipExtraQuoteMode::PerQuote => true,
                };
                if should_add {
                    append_extra = true;
                } else {
                    s.last_notice = Some(
                        "Microphone skipped (extra quote already added for this session)."
                            .to_string(),
                    );
                }
            }
            (
                ChallengeStep::ExternalProof {
                    provider,
                    challenge_nonce,
                    requirement,
                    ..
                },
                StepSubmission::ExternalProof { payload },
            ) => {
                if !self.external_verifier.is_enabled() {
                    return Err("external smartwatch verification is disabled".to_string());
                }
                self.external_verifier.verify(
                    *provider,
                    challenge_nonce,
                    *requirement,
                    &payload,
                    signing_key,
                    now,
                )?;
            }
            _ => {
                return Err("submitted action does not match the current challenge step".to_string());
            }
        }

        if append_extra {
            let last_cat = s
                .quote_ids
                .last()
                .and_then(|id| self.bank.by_id(id))
                .map(|q| q.category);
            let extra = draw_extra_quote(&self.bank, &s.quote_ids, last_cat, &self.history)?;
            let start = s.steps.len();
            s.steps.extend(build_steps_for_quote(extra, &self.bank.policy));
            let end = s.steps.len();
            s.quote_ids.push(extra.id.clone());
            s.quote_step_ranges.push((start, end));
            s.mic_skip_penalty_count += 1;
            s.last_notice = Some(format!(
                "Microphone skipped — +1 extra quote added ({} total quotes in this session).",
                s.quote_ids.len()
            ));
        }

        s.step_idx += 1;
        s.step_started_at = now;
        s.last_progress_at = now;

        if s.step_idx >= s.steps.len() {
            let finished = self
                .sessions
                .remove(session_id)
                .expect("checked session above");
            self.history.record_many(&finished.quote_ids);
            return Ok(AdvanceOutcome::Completed {
                action: finished.action,
                completed_quote_ids: finished.quote_ids,
            });
        }

        let view = self.session_view(session_id, &self.sessions[session_id])?;
        Ok(AdvanceOutcome::InProgress(view))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_v2_quote_bank_loads_and_covers_all_categories() {
        let bank = QuoteBank::embedded();
        assert_eq!(bank.schema_version, 2);
        assert_eq!(bank.policy.segment_cooldown_seconds, 0);
        assert_eq!(
            bank.policy.mic_skip_extra_quote_mode,
            MicSkipExtraQuoteMode::OncePerSession
        );
        assert!((250..=500).contains(&bank.quotes.len()));
        assert!((150..=200).contains(&bank.by_category(QuoteCategory::Bible).len()));
        assert!((40..=90).contains(&bank.by_category(QuoteCategory::Stoic).len()));
        assert!((8..=40).contains(&bank.by_category(QuoteCategory::Dostoevsky).len()));
        assert!((70..=160).contains(&bank.by_category(QuoteCategory::WesternClassic).len()));
        assert_eq!(base_quote_count(&bank, ChallengeActionKind::RemoveDomain), 5);
        assert_eq!(base_quote_count(&bank, ChallengeActionKind::RemoveUrlPath), 5);
        assert!(!bank.smartwatch_hooks.enabled);
        assert!(
            bank.policy.speech.speech_match_threshold <= 0.75,
            "expected lowered speech match threshold <= 0.75, got {}",
            bank.policy.speech.speech_match_threshold
        );
        for q in &bank.quotes {
            assert!(
                !q.explanation.trim().is_empty(),
                "quote {} is missing an explanation",
                q.id
            );
            assert!(
                !q.text.to_ascii_lowercase().contains("yahweh"),
                "quote {} should not contain 'Yahweh'",
                q.id
            );
            assert_ne!(
                q.author, "Aristotle",
                "quote {} should not be authored by Aristotle",
                q.id
            );
            let words_lower: Vec<String> = q
                .text
                .split(|c: char| !c.is_ascii_alphabetic())
                .filter(|w| !w.is_empty())
                .map(|w| w.to_ascii_lowercase())
                .collect();
            assert!(
                !words_lower.iter().any(|w| w == "woman" || w == "women"),
                "quote {} should not contain woman/women",
                q.id
            );
        }
    }

    #[test]
    fn first_quote_is_always_bible_and_categories_rotate() {
        let bank = QuoteBank::embedded();
        let history = RecentQuoteHistory::default();
        for seed in 1..=25 {
            let (qs, _) =
                select_session_quotes_seeded(&bank, ChallengeActionKind::Uninstall, &history, seed)
                    .unwrap();
            assert_eq!(qs.len(), 7);
            assert_eq!(qs[0].category, QuoteCategory::Bible);
            let unique: HashSet<_> = qs.iter().map(|q| q.id.as_str()).collect();
            assert_eq!(unique.len(), 7);
            for win in qs.windows(2) {
                assert_ne!(win[0].category, win[1].category);
            }
        }
    }

    #[test]
    fn pause_bumps_from_four_to_five_when_short_or_under_100_words() {
        let bank = QuoteBank::embedded();
        let history = RecentQuoteHistory::default();
        let mut saw_four = false;
        let mut saw_five = false;

        for seed in 1..=120 {
            let (qs, bumped) =
                select_session_quotes_seeded(&bank, ChallengeActionKind::Pause, &history, seed)
                    .unwrap();
            assert_eq!(qs[0].category, QuoteCategory::Bible);
            let first_four_words: usize = qs[..4].iter().map(|q| q.word_count).sum();
            let first_four_short = qs[..4].iter().any(|q| q.is_short(&bank.policy));
            if first_four_short || first_four_words < bank.policy.min_pause_total_words {
                assert!(bumped, "seed {seed}: expected bump (short={first_four_short}, words={first_four_words})");
                assert_eq!(qs.len(), 5);
                saw_five = true;
            } else {
                assert!(!bumped);
                assert_eq!(qs.len(), 4);
                saw_four = true;
            }
        }
        assert!(saw_four && saw_five, "expected both 4-quote and 5-quote pause sessions");
    }

    #[test]
    fn recent_history_ring_buffer_avoids_repetition_and_caps_size() {
        let mut h = RecentQuoteHistory::new(3);
        h.record("a");
        h.record("b");
        h.record("c");
        h.record("d");
        assert!(!h.contains("a"));
        assert!(h.contains("b") && h.contains("c") && h.contains("d"));

        let bank = QuoteBank::embedded();
        let mut hist = RecentQuoteHistory::new(50);
        let (first, _) =
            select_session_quotes_seeded(&bank, ChallengeActionKind::Pause, &hist, 42).unwrap();
        let first_ids: Vec<String> = first.iter().map(|q| q.id.clone()).collect();
        hist.record_many(&first_ids);
        let (second, _) =
            select_session_quotes_seeded(&bank, ChallengeActionKind::Pause, &hist, 42).unwrap();
        for q in second {
            assert!(!first_ids.contains(&q.id), "should avoid recent quote {}", q.id);
        }
    }

    #[test]
    fn segment_splitter_preserves_words_and_avoids_orphans() {
        let sample = "Be watchful, stand firm in the faith, be courageous, be strong; let all that you do be done in love.";
        let segs = split_three_segments(sample).unwrap();
        assert_eq!(segs.join(" "), sample);
        for s in &segs {
            assert!(s.split_whitespace().count() >= 3, "orphan segment: {s:?}");
        }
    }

    #[test]
    fn tolerant_matcher_handles_whitespace_punctuation_and_small_typos() {
        let policy = ChallengePolicy::default();
        assert_eq!(
            verify_segment_response(
                "Don't be rash with your mouth - be calm.",
                "  don’t   be rash with your mouth — be calm. ",
                &policy
            ),
            Ok(0)
        );
        // Medium segment (10..=45 chars): max distance 1
        assert_eq!(
            verify_segment_response("Guard your heart with all diligence.", "Guard your haert with all diligence.", &policy),
            Err("segment did not match closely enough (edit distance 2, max allowed 1)".to_string())
        );
        assert_eq!(
            verify_segment_response("Guard your heart with all diligence.", "Guard your hert with all diligence.", &policy),
            Ok(1)
        );
        // Long segment (> 45 chars): max distance 2
        let long_seg = "The fear of God is the beginning of knowledge and wisdom today.";
        assert_eq!(
            verify_segment_response(
                long_seg,
                "the fear of god is the begining of knowlege and wisdom today.",
                &policy
            ),
            Ok(2)
        );
        // Skipped word rejected even if short
        assert!(verify_segment_response(
            "Do not give your heart to folly and empty pride.",
            "Do not give your heart folly and empty pride.",
            &policy
        )
        .is_err());
        // Gibberish rejected
        assert!(verify_segment_response(
            "Guard your heart with all diligence.",
            "asdf qwer zxcv",
            &policy
        )
        .is_err());
    }

    #[test]
    fn session_enforces_cooldown_and_adds_extra_quote_on_mic_skip() {
        let mut bank = QuoteBank::embedded();
        bank.policy.segment_cooldown_seconds = 5;
        let mut mgr = QuoteChallengeManager::new(
            bank,
            AudioManifest::default(),
            RecentQuoteHistory::default(),
            Box::new(UnavailableSpeechVerifier),
            Box::new(DisabledExternalProofVerifier),
        );
        let key = [7u8; 32];
        let mut view = mgr
            .start_session_seeded_at(
                ProtectedAction::RemoveKeyword {
                    keyword: "decoy".to_string(),
                },
                99,
                1000,
            )
            .unwrap();
        let sid = view.session_id.clone();
        assert_eq!(view.total_quotes, 1);
        assert_eq!(view.current_quote.category, QuoteCategory::Bible);

        let mut now = 1000u64;
        // ListenAudio
        match mgr
            .advance_at(&sid, StepSubmission::AudioListened, &key, now)
            .unwrap()
        {
            AdvanceOutcome::InProgress(v) => view = v,
            AdvanceOutcome::Completed { .. } => panic!("should not finish early"),
        }

        // Complete 3 segments + test early cooldown rejection on segment 1
        for seg_idx in 0..3 {
            let expected = match &view.current_step {
                ChallengeStep::TypeSegment {
                    expected_text,
                    segment_index,
                    ..
                } => {
                    assert_eq!(*segment_index, seg_idx);
                    expected_text.clone()
                }
                other => panic!("expected TypeSegment, got {other:?}"),
            };
            view = match mgr
                .advance_at(&sid, StepSubmission::SegmentTyped { text: expected }, &key, now)
                .unwrap()
            {
                AdvanceOutcome::InProgress(v) => v,
                _ => panic!("expected cooldown"),
            };
            assert!(matches!(view.current_step, ChallengeStep::Cooldown { seconds: 5 }));
            // Too early -> rejected without consuming session
            assert!(mgr
                .advance_at(&sid, StepSubmission::CooldownComplete, &key, now + 2)
                .unwrap_err()
                .contains("3 more second"));
            now += 5;
            view = match mgr
                .advance_at(&sid, StepSubmission::CooldownComplete, &key, now)
                .unwrap()
            {
                AdvanceOutcome::InProgress(v) => v,
                _ => panic!("expected next step"),
            };
        }

        // SpeakQuote -> skip mic -> adds +1 distinct extra quote!
        assert!(matches!(
            view.current_step,
            ChallengeStep::SpeakQuote { skippable: true, .. }
        ));
        view = match mgr
            .advance_at(&sid, StepSubmission::SkipMicrophone, &key, now)
            .unwrap()
        {
            AdvanceOutcome::InProgress(v) => v,
            _ => panic!("expected extra quote after mic skip"),
        };
        assert_eq!(view.total_quotes, 2);
        assert!(view.mic_skip_penalty_applied);

        // Complete second quote, skipping mic again (once_per_session -> no 3rd quote!)
        let mut q2_view = match mgr
            .advance_at(&sid, StepSubmission::AudioListened, &key, now)
            .unwrap()
        {
            AdvanceOutcome::InProgress(v) => v,
            _ => panic!("expected segments"),
        };
        for _ in 0..3 {
            let expected = match &q2_view.current_step {
                ChallengeStep::TypeSegment { expected_text, .. } => expected_text.clone(),
                other => panic!("expected TypeSegment, got {other:?}"),
            };
            match mgr
                .advance_at(&sid, StepSubmission::SegmentTyped { text: expected }, &key, now)
                .unwrap()
            {
                AdvanceOutcome::InProgress(_) => {}
                _ => panic!("expected cooldown"),
            };
            now += 5;
            match mgr
                .advance_at(&sid, StepSubmission::CooldownComplete, &key, now)
                .unwrap()
            {
                AdvanceOutcome::InProgress(v) => q2_view = v,
                _ => panic!("expected next"),
            };
        }
        assert!(matches!(
            q2_view.current_step,
            ChallengeStep::SpeakQuote { skippable: true, .. }
        ));
        match mgr
            .advance_at(&sid, StepSubmission::SkipMicrophone, &key, now)
            .unwrap()
        {
            AdvanceOutcome::Completed {
                action,
                completed_quote_ids,
            } => {
                assert_eq!(
                    action,
                    ProtectedAction::RemoveKeyword {
                        keyword: "decoy".to_string()
                    }
                );
                assert_eq!(completed_quote_ids.len(), 2);
                assert_ne!(completed_quote_ids[0], completed_quote_ids[1]);
                assert!(mgr.history().contains(&completed_quote_ids[0]));
            }
            AdvanceOutcome::InProgress(_) => panic!("expected completion on 2nd quote"),
        }
    }

    #[test]
    fn external_proof_hmac_verifies_and_rejects_tamper() {
        let key = b"super-secret-install-key-32bytes";
        let payload = sign_external_proof_payload(
            key,
            ExternalProvider::WearOsSmartwatch,
            SmartwatchRequirement::Steps,
            "nonce-123",
            1000,
            1300,
            r#"{"steps":250}"#,
        );
        assert!(verify_external_proof_hmac(
            ExternalProvider::WearOsSmartwatch,
            "nonce-123",
            SmartwatchRequirement::Steps,
            &payload,
            key,
            1050
        )
        .is_ok());
        // Tampered payload rejected
        let mut tampered = payload.clone();
        tampered.proof_json = r#"{"steps":9999}"#.to_string();
        assert!(verify_external_proof_hmac(
            ExternalProvider::WearOsSmartwatch,
            "nonce-123",
            SmartwatchRequirement::Steps,
            &tampered,
            key,
            1050
        )
        .is_err());
        // Expired rejected
        assert!(verify_external_proof_hmac(
            ExternalProvider::WearOsSmartwatch,
            "nonce-123",
            SmartwatchRequirement::Steps,
            &payload,
            key,
            1300
        )
        .is_err());
    }

    #[test]
    fn dev_skip_advances_step_and_inactivity_expires_after_five_minutes() {
        let mut mgr =
            QuoteChallengeManager::embedded(RecentQuoteHistory::default(), AudioManifest::default());
        let key = [3u8; 32];
        let view = mgr
            .start_session_seeded_at(
                ProtectedAction::RemoveDomain {
                    domain: "example.com".to_string(),
                },
                12,
                1000,
            )
            .unwrap();
        let sid = view.session_id.clone();

        if !ENABLE_DEV_SKIP {
            // In Final User builds (`--features shared/final-user`), DevSkipStep is strictly rejected.
            assert!(mgr
                .advance_at(&sid, StepSubmission::DevSkipStep, &key, 1120)
                .is_err());
            // Verify 5-minute inactivity expiration still works using real AudioListened step
            let next = match mgr
                .advance_at(&sid, StepSubmission::AudioListened, &key, 1120)
                .unwrap()
            {
                AdvanceOutcome::InProgress(v) => v,
                AdvanceOutcome::Completed { .. } => panic!("expected next step"),
            };
            assert_eq!(next.current_step_index, 1);
            let err = mgr
                .advance_at(&sid, StepSubmission::AudioListened, &key, 1120 + 300)
                .unwrap_err();
            assert!(err.contains("5 minutes of inactivity"));
            return;
        }

        // DevSkipStep advances cleanly before inactivity limit (e.g. +120s)
        let next = match mgr
            .advance_at(&sid, StepSubmission::DevSkipStep, &key, 1120)
            .unwrap()
        {
            AdvanceOutcome::InProgress(v) => v,
            AdvanceOutcome::Completed { .. } => panic!("expected next step"),
        };
        assert_eq!(next.current_step_index, 1);
        assert_eq!(next.last_progress_at, 1120);

        // At +299s without progress: still alive (not expired yet)
        let still_alive = mgr
            .advance_at(&sid, StepSubmission::DevSkipStep, &key, 1120 + 299)
            .unwrap();
        assert!(matches!(still_alive, AdvanceOutcome::InProgress(_)));

        // At +300s from last progress (1419 + 300 = 1719): expires!
        let err = mgr
            .advance_at(&sid, StepSubmission::DevSkipStep, &key, 1419 + 300)
            .unwrap_err();
        assert!(err.contains("5 minutes of inactivity"));
    }

    #[test]
    fn remove_domain_and_url_path_require_five_quotes() {
        let mut mgr = QuoteChallengeManager::embedded(
            RecentQuoteHistory::default(),
            AudioManifest::default(),
        );
        let domain_view = mgr
            .start_session_seeded_at(
                ProtectedAction::RemoveDomain {
                    domain: "example.com".to_string(),
                },
                42,
                1000,
            )
            .unwrap();
        assert_eq!(domain_view.total_quotes, 5);
        assert_eq!(domain_view.current_quote.category, QuoteCategory::Bible);

        let url_view = mgr
            .start_session_seeded_at(
                ProtectedAction::RemoveUrlPath {
                    url_path: "example.com/section".to_string(),
                },
                43,
                1000,
            )
            .unwrap();
        assert_eq!(url_view.total_quotes, 5);
        assert_eq!(url_view.current_quote.category, QuoteCategory::Bible);
    }

    #[test]
    fn pause_five_quotes_mic_skip_adds_only_one_quote_making_six_total() {
        let mut mgr = QuoteChallengeManager::embedded(
            RecentQuoteHistory::default(),
            AudioManifest::default(),
        );
        let key = [9u8; 32];

        // Find a seeded Pause session that bumps to 5 quotes under the short-quote rule.
        let mut view = None;
        for seed in 1..=200 {
            let v = mgr
                .start_session_seeded_at(ProtectedAction::Pause { minutes: 15 }, seed, 2000)
                .unwrap();
            if v.total_quotes == 5 {
                view = Some(v);
                break;
            }
        }
        let mut view = view.expect("expected a 5-quote pause session");
        let sid = view.session_id.clone();
        assert_eq!(view.total_quotes, 5);
        assert_eq!(view.segment_cooldown_seconds, 0);
        assert_eq!(view.mic_skip_mode, MicSkipExtraQuoteMode::OncePerSession);

        let now = 2000u64;
        let completed_ids;
        loop {
            assert!(
                !matches!(view.current_step, ChallengeStep::Cooldown { .. }),
                "default sessions must have zero cooldown steps"
            );
            let submission = match &view.current_step {
                ChallengeStep::ListenAudio { .. } => StepSubmission::AudioListened,
                ChallengeStep::TypeSegment { expected_text, .. } => StepSubmission::SegmentTyped {
                    text: expected_text.clone(),
                },
                ChallengeStep::SpeakQuote { skippable: true, .. } => {
                    StepSubmission::SkipMicrophone
                }
                other => panic!("unexpected step: {other:?}"),
            };
            match mgr.advance_at(&sid, submission, &key, now).unwrap() {
                AdvanceOutcome::InProgress(next) => {
                    assert!(
                        next.total_quotes <= 6,
                        "once_per_session mic skip must cap 5 quotes at 6, got {}",
                        next.total_quotes
                    );
                    view = next;
                }
                AdvanceOutcome::Completed {
                    action,
                    completed_quote_ids,
                } => {
                    assert_eq!(action, ProtectedAction::Pause { minutes: 15 });
                    completed_ids = completed_quote_ids;
                    break;
                }
            }
        }
        assert_eq!(completed_ids.len(), 6, "expected 5 quotes + 1 mic-skip penalty = 6 total");
    }
}
