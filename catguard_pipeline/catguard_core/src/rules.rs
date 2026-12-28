//! `rules.toml` loader, Tier-1 safety/utility hard allowlist with loose fuzzy matching,
//! Tier-2 soft boosts, and manual channel overrides.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use strsim::damerau_levenshtein;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::error::PipelineError;

/// Length-scaled default Damerau-Levenshtein maximum edit distances.
///
/// Short words (`<= 3` chars, such as `vet` or `cpr`) default to `max_distance = 0`
/// so `vet` does not accidentally match `get`, `let`, `set`, `pet`, `yet`, `net`, or `met`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FuzzyDefaults {
    #[serde(default = "default_short_max_len")]
    pub short_max_len: usize,
    #[serde(default)]
    pub short_max_distance: usize,
    #[serde(default = "default_medium_max_len")]
    pub medium_max_len: usize,
    #[serde(default = "default_medium_max_distance")]
    pub medium_max_distance: usize,
    #[serde(default = "default_long_max_distance")]
    pub long_max_distance: usize,
}

fn default_short_max_len() -> usize {
    3
}
fn default_medium_max_len() -> usize {
    5
}
fn default_medium_max_distance() -> usize {
    1
}
fn default_long_max_distance() -> usize {
    2
}

impl Default for FuzzyDefaults {
    fn default() -> Self {
        Self {
            short_max_len: 3,
            short_max_distance: 0,
            medium_max_len: 5,
            medium_max_distance: 1,
            long_max_distance: 2,
        }
    }
}

impl FuzzyDefaults {
    pub fn max_distance_for(&self, word: &str) -> usize {
        let len = word.chars().count();
        if len <= self.short_max_len {
            self.short_max_distance
        } else if len <= self.medium_max_len {
            self.medium_max_distance
        } else {
            self.long_max_distance
        }
    }
}

/// An entry in `tier1_fuzzy_words`: either a plain string or `{ term = "...", max_distance = N }`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum FuzzyWordEntry {
    Simple(String),
    Detailed { term: String, max_distance: usize },
}

impl FuzzyWordEntry {
    pub fn term(&self) -> &str {
        match self {
            Self::Simple(s) => s,
            Self::Detailed { term, .. } => term,
        }
    }

    pub fn max_distance(&self, defaults: &FuzzyDefaults) -> usize {
        match self {
            Self::Simple(s) => defaults.max_distance_for(&normalize_for_rules(s)),
            Self::Detailed { max_distance, .. } => *max_distance,
        }
    }
}

/// Soft-boost rule shifting borderline videos toward allow (`z_final = z_agg - boost`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SoftBoostRule {
    pub term: String,
    pub boost: f32,
    #[serde(default)]
    pub fuzzy: bool,
    #[serde(default)]
    pub max_distance: Option<usize>,
}

/// Raw TOML schema for `rules.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RawRuleSet {
    #[serde(default)]
    fuzzy_defaults: FuzzyDefaults,
    #[serde(default)]
    tier1_phrases: Vec<String>,
    #[serde(default)]
    tier1_prefixes: Vec<String>,
    #[serde(default)]
    tier1_fuzzy_words: Vec<FuzzyWordEntry>,
    #[serde(default)]
    tier2_soft_boost: Vec<SoftBoostRule>,
    #[serde(default)]
    always_allow_channels: Vec<String>,
    #[serde(default)]
    always_block_channels: Vec<String>,
}

#[derive(Debug, Clone)]
struct CompiledPhrase {
    raw: String,
    normalized: String,
    tokens: Vec<String>,
}

#[derive(Debug, Clone)]
struct CompiledFuzzyWord {
    raw: String,
    normalized: String,
    max_distance: usize,
}

#[derive(Debug, Clone)]
struct CompiledSoftBoost {
    raw: String,
    normalized: String,
    tokens: Vec<String>,
    boost: f32,
    fuzzy: bool,
    max_distance: usize,
}

/// Compiled rule set loaded from `rules.toml`.
#[derive(Debug, Clone)]
pub struct RuleSet {
    fuzzy_defaults: FuzzyDefaults,
    tier1_phrases: Vec<CompiledPhrase>,
    tier1_prefixes: Vec<(String, String)>,
    tier1_fuzzy_words: Vec<CompiledFuzzyWord>,
    tier2_soft_boost: Vec<CompiledSoftBoost>,
    always_allow_channels: HashSet<String>,
    always_block_channels: HashSet<String>,
}

/// Result of checking manual channel overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelOverride {
    Whitelist,
    Blacklist,
}

/// Match descriptor returned when a Tier-1 allowlist rule triggers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowlistMatch {
    pub kind: &'static str,
    pub rule: String,
    pub matched_text: String,
}

impl RuleSet {
    /// Loads and compiles `rules.toml` from disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, PipelineError> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path).map_err(|e| PipelineError::RulesLoadFailed {
            reason: format!("failed to read '{}': {e}", path.display()),
        })?;
        Self::from_str_toml(&content)
    }

    /// Parses and compiles `rules.toml` from a string.
    pub fn from_str_toml(toml_str: &str) -> Result<Self, PipelineError> {
        let raw: RawRuleSet =
            toml::from_str(toml_str).map_err(|e| PipelineError::RulesLoadFailed {
                reason: format!("invalid rules.toml syntax: {e}"),
            })?;
        Ok(Self::compile(raw))
    }

    fn compile(raw: RawRuleSet) -> Self {
        let defaults = raw.fuzzy_defaults;

        let tier1_phrases = raw
            .tier1_phrases
            .into_iter()
            .filter_map(|p| {
                let norm = normalize_for_rules(&p);
                if norm.is_empty() {
                    None
                } else {
                    let tokens = norm.split_whitespace().map(str::to_string).collect();
                    Some(CompiledPhrase {
                        raw: p,
                        normalized: norm,
                        tokens,
                    })
                }
            })
            .collect();

        let tier1_prefixes = raw
            .tier1_prefixes
            .into_iter()
            .filter_map(|p| {
                let norm = normalize_for_rules(&p);
                if norm.is_empty() {
                    None
                } else {
                    Some((p, norm))
                }
            })
            .collect();

        let tier1_fuzzy_words = raw
            .tier1_fuzzy_words
            .into_iter()
            .filter_map(|entry| {
                let norm = normalize_for_rules(entry.term());
                if norm.is_empty() {
                    None
                } else {
                    let max_distance = match &entry {
                        FuzzyWordEntry::Simple(_) => defaults.max_distance_for(&norm),
                        FuzzyWordEntry::Detailed { max_distance, .. } => *max_distance,
                    };
                    Some(CompiledFuzzyWord {
                        raw: entry.term().to_string(),
                        normalized: norm,
                        max_distance,
                    })
                }
            })
            .collect();

        let tier2_soft_boost = raw
            .tier2_soft_boost
            .into_iter()
            .filter_map(|r| {
                let norm = normalize_for_rules(&r.term);
                if norm.is_empty() || r.boost <= 0.0 || !r.boost.is_finite() {
                    None
                } else {
                    let tokens: Vec<String> = norm.split_whitespace().map(str::to_string).collect();
                    let max_distance = if r.fuzzy {
                        r.max_distance
                            .unwrap_or_else(|| defaults.max_distance_for(&norm))
                    } else {
                        0
                    };
                    Some(CompiledSoftBoost {
                        raw: r.term,
                        normalized: norm,
                        tokens,
                        boost: r.boost,
                        fuzzy: r.fuzzy,
                        max_distance,
                    })
                }
            })
            .collect();

        let always_allow_channels = raw
            .always_allow_channels
            .into_iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();

        let always_block_channels = raw
            .always_block_channels
            .into_iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();

        Self {
            fuzzy_defaults: defaults,
            tier1_phrases,
            tier1_prefixes,
            tier1_fuzzy_words,
            tier2_soft_boost,
            always_allow_channels,
            always_block_channels,
        }
    }

    pub fn fuzzy_defaults(&self) -> &FuzzyDefaults {
        &self.fuzzy_defaults
    }

    pub fn rule_counts(&self) -> (usize, usize, usize, usize, usize, usize) {
        (
            self.tier1_phrases.len(),
            self.tier1_prefixes.len(),
            self.tier1_fuzzy_words.len(),
            self.tier2_soft_boost.len(),
            self.always_allow_channels.len(),
            self.always_block_channels.len(),
        )
    }

    /// Checks manual channel overrides. Whitelist takes precedence if a channel appears in both.
    pub fn check_channel_override(&self, channel_id: &str) -> Option<ChannelOverride> {
        let cid = channel_id.trim();
        if self.always_allow_channels.contains(cid) {
            Some(ChannelOverride::Whitelist)
        } else if self.always_block_channels.contains(cid) {
            Some(ChannelOverride::Blacklist)
        } else {
            None
        }
    }

    /// Checks Tier-1 hard allowlist rules (phrases -> prefixes -> fuzzy words) against
    /// scoped candidate text (`title` + first N cleaned description sentences).
    pub fn check_tier1_allowlist(&self, scoped_text: &str) -> Option<AllowlistMatch> {
        let normalized = normalize_for_rules(scoped_text);
        if normalized.is_empty() {
            return None;
        }
        let tokens: Vec<&str> = normalized.split_whitespace().collect();

        // 1. Multi-word phrases: exact normalized substring OR loose token-window fuzzy match.
        for phrase in &self.tier1_phrases {
            if contains_phrase_exact(&tokens, &phrase.tokens)
                || (phrase.tokens.len() > 1 && normalized.contains(&phrase.normalized))
            {
                return Some(AllowlistMatch {
                    kind: "phrase_exact",
                    rule: phrase.raw.clone(),
                    matched_text: phrase.normalized.clone(),
                });
            }
            if let Some(window) =
                match_phrase_fuzzy(&tokens, &phrase.tokens, &self.fuzzy_defaults)
            {
                return Some(AllowlistMatch {
                    kind: "phrase_fuzzy",
                    rule: phrase.raw.clone(),
                    matched_text: window,
                });
            }
        }

        // 2. Morphological stems / prefixes.
        for (raw, prefix) in &self.tier1_prefixes {
            for &tok in &tokens {
                if tok.starts_with(prefix.as_str()) {
                    return Some(AllowlistMatch {
                        kind: "prefix",
                        rule: raw.clone(),
                        matched_text: tok.to_string(),
                    });
                }
            }
        }

        // 3. Single words with length-scaled Damerau-Levenshtein distance.
        for rule in &self.tier1_fuzzy_words {
            for &tok in &tokens {
                if rule.max_distance == 0 {
                    if tok == rule.normalized {
                        return Some(AllowlistMatch {
                            kind: "word_exact",
                            rule: rule.raw.clone(),
                            matched_text: tok.to_string(),
                        });
                    }
                } else if damerau_levenshtein(tok, &rule.normalized) <= rule.max_distance {
                    return Some(AllowlistMatch {
                        kind: "word_fuzzy",
                        rule: rule.raw.clone(),
                        matched_text: tok.to_string(),
                    });
                }
            }
        }

        None
    }

    /// Evaluates Tier-2 soft-boost rules against `scoped_text`.
    /// Returns `(clamped_boost_sum, matched_rule_terms)` with total capped at `max_soft_boost`.
    pub fn compute_soft_boost(&self, scoped_text: &str, max_soft_boost: f32) -> (f32, Vec<String>) {
        let normalized = normalize_for_rules(scoped_text);
        if normalized.is_empty() || max_soft_boost <= 0.0 {
            return (0.0, Vec::new());
        }
        let tokens: Vec<&str> = normalized.split_whitespace().collect();

        let mut total = 0.0_f32;
        let mut matched = Vec::new();

        for rule in &self.tier2_soft_boost {
            let hit = if rule.tokens.len() > 1 {
                contains_phrase_exact(&tokens, &rule.tokens)
                    || normalized.contains(&rule.normalized)
                    || (rule.fuzzy
                        && match_phrase_fuzzy(&tokens, &rule.tokens, &self.fuzzy_defaults)
                            .is_some())
            } else if !rule.fuzzy || rule.max_distance == 0 {
                tokens.iter().any(|&t| t == rule.normalized)
            } else {
                tokens
                    .iter()
                    .any(|&t| damerau_levenshtein(t, &rule.normalized) <= rule.max_distance)
            };

            if hit {
                total += rule.boost;
                matched.push(rule.raw.clone());
            }
        }

        let clamped = total.min(max_soft_boost);
        (clamped, matched)
    }
}

/// Normalizes candidate text for rule matching:
/// - Unicode NFD decomposition, stripping combining diacritics (`médico` -> `medico`)
/// - Lowercase
/// - Replace non-alphanumeric characters with `" "`
/// - Collapse whitespace and trim
pub fn normalize_for_rules(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_was_space = true;

    for ch in text.nfd() {
        if is_combining_mark(ch) {
            continue;
        }
        for lower in ch.to_lowercase() {
            if lower.is_alphanumeric() {
                out.push(lower);
                last_was_space = false;
            } else if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        }
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn contains_phrase_exact(tokens: &[&str], phrase_tokens: &[String]) -> bool {
    if phrase_tokens.is_empty() || phrase_tokens.len() > tokens.len() {
        return false;
    }
    tokens
        .windows(phrase_tokens.len())
        .any(|w| w.iter().zip(phrase_tokens.iter()).all(|(&a, b)| a == b))
}

fn match_phrase_fuzzy(
    tokens: &[&str],
    phrase_tokens: &[String],
    defaults: &FuzzyDefaults,
) -> Option<String> {
    if phrase_tokens.is_empty() || phrase_tokens.len() > tokens.len() {
        return None;
    }
    for window in tokens.windows(phrase_tokens.len()) {
        let all_match = window.iter().zip(phrase_tokens.iter()).all(|(&tok, pat)| {
            let max_d = defaults.max_distance_for(pat);
            if max_d == 0 {
                tok == pat
            } else {
                damerau_levenshtein(tok, pat) <= max_d
            }
        });
        if all_match {
            return Some(window.join(" "));
        }
    }
    None
}
