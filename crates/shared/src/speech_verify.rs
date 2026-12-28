//! Pure-Rust, platform-agnostic spoken quote verification logic.
//!
//! Designed to be shared identically across:
//! - Windows `guard-gui.exe` (local `sherpa-onnx` Moonshine v2 + Silero VAD v5)
//! - Future Android companion app (`android.speech.SpeechRecognizer`, preferring
//!   `SpeechRecognizer.createOnDeviceSpeechRecognizer` on API 31+ with fallback
//!   to standard `SpeechRecognizer`, passing `vad_speech_ratio: None` into
//!   [`verify_spoken_quote`]).
//!
//! Strictly free of Win32, `egui`, `cpal`, and `sherpa-onnx` dependencies.

use serde::{Deserialize, Serialize};

use crate::quote_challenge::levenshtein_distance;

pub const DEFAULT_SPEECH_MATCH_THRESHOLD: f32 = 0.72;
pub const DEFAULT_SPEECH_MIN_DURATION_RATIO: f32 = 0.35;
pub const DEFAULT_SPEECH_MIN_VAD_RATIO: f32 = 0.15;
pub const DEFAULT_SPEECH_MAX_RECORD_SECONDS: u64 = 60;
/// Conservative floor (ms per expected word) when no reference audio duration
/// is available.
const FALLBACK_MIN_MS_PER_WORD: u64 = 160;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpeechVerifyConfig {
    #[serde(default = "default_match_threshold")]
    pub speech_match_threshold: f32,
    #[serde(default = "default_min_duration_ratio")]
    pub speech_min_duration_ratio: f32,
    #[serde(default = "default_min_vad_ratio")]
    pub speech_min_vad_ratio: f32,
    #[serde(default = "default_max_record_seconds")]
    pub speech_max_record_seconds: u64,
}

fn default_match_threshold() -> f32 {
    DEFAULT_SPEECH_MATCH_THRESHOLD
}
fn default_min_duration_ratio() -> f32 {
    DEFAULT_SPEECH_MIN_DURATION_RATIO
}
fn default_min_vad_ratio() -> f32 {
    DEFAULT_SPEECH_MIN_VAD_RATIO
}
fn default_max_record_seconds() -> u64 {
    DEFAULT_SPEECH_MAX_RECORD_SECONDS
}

impl Default for SpeechVerifyConfig {
    fn default() -> Self {
        Self {
            speech_match_threshold: DEFAULT_SPEECH_MATCH_THRESHOLD,
            speech_min_duration_ratio: DEFAULT_SPEECH_MIN_DURATION_RATIO,
            speech_min_vad_ratio: DEFAULT_SPEECH_MIN_VAD_RATIO,
            speech_max_record_seconds: DEFAULT_SPEECH_MAX_RECORD_SECONDS,
        }
    }
}

/// Output produced by any platform speech-to-text backend (`sherpa-onnx` on
/// Windows, `SpeechRecognizer` on Android).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptionOutput {
    pub transcript: String,
    pub speech_duration_ms: u64,
    pub total_recording_ms: u64,
    /// Present when VAD trimming ran (e.g. Silero VAD on Windows).
    /// Android `SpeechRecognizer` passes `None`.
    pub vad_speech_ratio: Option<f32>,
    pub engine_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WordDiffKind {
    Matched,
    Misheard { spoken: String },
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WordDiff {
    pub expected: String,
    pub kind: WordDiffKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum SpeechFailureReason {
    EmptyTranscript,
    TooShort {
        speech_duration_ms: u64,
        min_required_ms: u64,
    },
    LowVadSpeech {
        vad_ratio: f32,
        min_required: f32,
    },
    LowMatchScore {
        matched_ratio: f32,
        required_ratio: f32,
    },
}

impl SpeechFailureReason {
    pub fn display_message(&self) -> String {
        match self {
            SpeechFailureReason::EmptyTranscript => {
                "No speech was recognized. Please speak clearly into your microphone and try again."
                    .to_string()
            }
            SpeechFailureReason::TooShort {
                speech_duration_ms,
                min_required_ms,
            } => format!(
                "Recording speech was too short ({:.1}s; need at least {:.1}s). Read the full quote at a natural pace.",
                *speech_duration_ms as f32 / 1000.0,
                *min_required_ms as f32 / 1000.0
            ),
            SpeechFailureReason::LowVadSpeech {
                vad_ratio,
                min_required,
            } => format!(
                "Too little clear speech detected ({:.0}% speech; need at least {:.0}%). Check your mic level and try again.",
                vad_ratio * 100.0,
                min_required * 100.0
            ),
            SpeechFailureReason::LowMatchScore {
                matched_ratio,
                required_ratio,
            } => format!(
                "{:.0}% matched — need {:.0}%. Please enunciate the highlighted words clearly.",
                matched_ratio * 100.0,
                required_ratio * 100.0
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpeechVerificationResult {
    pub passed: bool,
    pub matched_ratio: f32,
    pub matched_words: usize,
    pub total_words: usize,
    pub transcript: String,
    pub failure_reason: Option<SpeechFailureReason>,
    pub word_diffs: Vec<WordDiff>,
}

fn expand_token(tok: &str) -> &'static [&'static str] {
    match tok {
        // Common English contractions
        "dont" | "don't" => &["do", "not"],
        "cant" | "can't" => &["cannot"],
        "wont" | "won't" => &["will", "not"],
        "shant" | "shan't" => &["shall", "not"],
        "isnt" | "isn't" => &["is", "not"],
        "arent" | "aren't" => &["are", "not"],
        "wasnt" | "wasn't" => &["was", "not"],
        "werent" | "weren't" => &["were", "not"],
        "didnt" | "didn't" => &["did", "not"],
        "doesnt" | "doesn't" => &["does", "not"],
        "havent" | "haven't" => &["have", "not"],
        "hasnt" | "hasn't" => &["has", "not"],
        "hadnt" | "hadn't" => &["had", "not"],
        "wouldnt" | "wouldn't" => &["would", "not"],
        "couldnt" | "couldn't" => &["could", "not"],
        "shouldnt" | "shouldn't" => &["should", "not"],
        "mustnt" | "mustn't" => &["must", "not"],
        "im" | "i'm" => &["i", "am"],
        "youre" | "you're" => &["you", "are"],
        "were" => &["were"],
        "we're" => &["we", "are"],
        "theyre" | "they're" => &["they", "are"],
        "its" => &["its"],
        "it's" => &["it", "is"],
        "thats" | "that's" => &["that", "is"],
        "theres" | "there's" => &["there", "is"],
        "heres" | "here's" => &["here", "is"],
        "whats" | "what's" => &["what", "is"],
        "whos" | "who's" => &["who", "is"],
        "hes" | "he's" => &["he", "is"],
        "shes" | "she's" => &["she", "is"],
        "lets" | "let's" => &["let", "us"],
        "ive" | "i've" => &["i", "have"],
        "youve" | "you've" => &["you", "have"],
        "weve" | "we've" => &["we", "have"],
        "theyve" | "they've" => &["they", "have"],
        "i'll" => &["i", "will"],
        "youll" | "you'll" => &["you", "will"],
        "he'll" => &["he", "will"],
        "she'll" => &["she", "will"],
        "we'll" => &["we", "will"],
        "theyll" | "they'll" => &["they", "will"],
        "i'd" => &["i", "would"],
        "youd" | "you'd" => &["you", "would"],
        "he'd" => &["he", "would"],
        "she'd" => &["she", "would"],
        "we'd" => &["we", "would"],
        "theyd" | "they'd" => &["they", "would"],
        // Archaic -> modern variants (avoid punishing STT for modernizing)
        "thy" | "thine" => &["your"],
        "thou" | "thee" => &["you"],
        "thyself" => &["yourself"],
        "shalt" => &["shall"],
        "wilt" => &["will"],
        "hath" => &["has"],
        "doth" => &["does"],
        "art" => &["are"],
        "hast" => &["have"],
        "dost" => &["do"],
        "ye" => &["you"],
        // Common digit <-> number-word normalization
        "0" => &["zero"],
        "1" => &["one"],
        "2" => &["two"],
        "3" => &["three"],
        "4" => &["four"],
        "5" => &["five"],
        "6" => &["six"],
        "7" => &["seven"],
        "8" => &["eight"],
        "9" => &["nine"],
        "10" => &["ten"],
        "11" => &["eleven"],
        "12" => &["twelve"],
        "13" => &["thirteen"],
        "14" => &["fourteen"],
        "15" => &["fifteen"],
        "16" => &["sixteen"],
        "17" => &["seventeen"],
        "18" => &["eighteen"],
        "19" => &["nineteen"],
        "20" => &["twenty"],
        "100" => &["hundred"],
        "1000" => &["thousand"],
        _ => &[],
    }
}

fn normalize_single_token(raw: &str, out: &mut Vec<String>) {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' | '\'' => {
                cleaned.push('\'')
            }
            c if c.is_alphanumeric() => {
                for lc in c.to_lowercase() {
                    cleaned.push(lc);
                }
            }
            _ => {}
        }
    }
    let trimmed = cleaned.trim_matches('\'');
    if trimmed.is_empty() {
        return;
    }

    let expanded = expand_token(trimmed);
    if !expanded.is_empty() {
        for w in expanded {
            out.push((*w).to_string());
        }
        return;
    }

    // Handle possessives like "man's" -> "man" / strip stray internal apostrophe
    let no_apos = trimmed.replace('\'', "");
    if !no_apos.is_empty() {
        let expanded2 = expand_token(&no_apos);
        if !expanded2.is_empty() {
            for w in expanded2 {
                out.push((*w).to_string());
            }
        } else {
            out.push(no_apos);
        }
    }
}

/// Normalizes text for speech verification: lowercases, normalizes quotes/dashes,
/// splits hyphenated compounds, strips punctuation, expands contractions, and
/// normalizes common number digits & archaic verb/pronoun forms.
pub fn normalize_speech_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();

    for ch in text.chars() {
        let is_sep = ch.is_whitespace()
            || matches!(
                ch,
                '-' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}' | '/' | '\\' | '_'
            );
        if is_sep {
            if !cur.is_empty() {
                normalize_single_token(&cur, &mut out);
                cur.clear();
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        normalize_single_token(&cur, &mut out);
    }
    out
}

/// Keeps original display words alongside their normalized match tokens so the
/// GUI can highlight expected quote words cleanly.
fn expected_display_words(expected_text: &str) -> Vec<String> {
    expected_text
        .split_whitespace()
        .map(|s| s.to_string())
        .collect()
}

/// Length-scaled character edit tolerance per word:
/// - `<= 3` chars: `0` edits (exact)
/// - `4..=8` chars: `<= 1` edit
/// - `>= 9` chars: `<= 2` edits
pub fn max_word_edit_distance(word_len: usize) -> usize {
    if word_len <= 3 {
        0
    } else if word_len <= 8 {
        1
    } else {
        2
    }
}

pub fn words_match_tolerant(expected: &str, spoken: &str) -> bool {
    if expected == spoken {
        return true;
    }
    // Special case: "cannot" <-> "can" + "not" handled by expansion; also treat
    // "cannot" vs "cant" and common "-eth" archaic verbs.
    let exp_len = expected.chars().count();
    let spk_len = spoken.chars().count();
    let max_dist = max_word_edit_distance(exp_len);
    if exp_len.abs_diff(spk_len) > max_dist {
        return false;
    }
    levenshtein_distance(expected, spoken) <= max_dist
}

/// Aligns `expected` against `spoken` using order-preserving LCS dynamic
/// programming with length-scaled character edit distance tolerance.
fn align_words_lcs(expected: &[String], spoken: &[String]) -> Vec<WordDiff> {
    let m = expected.len();
    let n = spoken.len();
    let mut dp = vec![vec![0usize; n + 1]; m + 1];

    for i in (0..m).rev() {
        for j in (0..n).rev() {
            if words_match_tolerant(&expected[i], &spoken[j]) {
                dp[i][j] = 1 + dp[i + 1][j + 1];
            } else {
                dp[i][j] = dp[i + 1][j].max(dp[i][j + 1]);
            }
        }
    }

    let mut diffs = Vec::with_capacity(m);
    let mut i = 0usize;
    let mut j = 0usize;
    while i < m {
        if j < n && words_match_tolerant(&expected[i], &spoken[j]) {
            diffs.push(WordDiff {
                expected: expected[i].clone(),
                kind: WordDiffKind::Matched,
            });
            i += 1;
            j += 1;
        } else if j < n && dp[i + 1][j] == dp[i][j + 1] && dp[i + 1][j] < dp[i][j] {
            diffs.push(WordDiff {
                expected: expected[i].clone(),
                kind: WordDiffKind::Misheard {
                    spoken: spoken[j].clone(),
                },
            });
            i += 1;
            j += 1;
        } else if j < n && dp[i][j + 1] > dp[i + 1][j] {
            j += 1;
        } else {
            // Check if the immediate spoken token looks like a misheard substitute
            // before skipping it as missing.
            let near_sub = if j < n && dp[i + 1][j + 1] == dp[i + 1][j] && dp[i + 1][j + 1] == dp[i][j + 1] {
                let d = levenshtein_distance(&expected[i], &spoken[j]);
                let lim = max_word_edit_distance(expected[i].chars().count()) + 2;
                d <= lim
            } else {
                false
            };
            if near_sub {
                diffs.push(WordDiff {
                    expected: expected[i].clone(),
                    kind: WordDiffKind::Misheard {
                        spoken: spoken[j].clone(),
                    },
                });
                i += 1;
                j += 1;
            } else {
                diffs.push(WordDiff {
                    expected: expected[i].clone(),
                    kind: WordDiffKind::Missing,
                });
                i += 1;
            }
        }
    }

    diffs
}

/// Verifies a spoken transcript against `expected_text` using order-preserving
/// LCS word alignment, contraction/number/archaic normalization, and anti-cheat
/// duration & VAD ratio sanity checks.
pub fn verify_spoken_quote(
    expected_text: &str,
    reference_duration_ms: Option<u64>,
    output: &TranscriptionOutput,
    config: &SpeechVerifyConfig,
) -> SpeechVerificationResult {
    let expected_norm = normalize_speech_words(expected_text);
    let spoken_norm = normalize_speech_words(&output.transcript);
    let total_words = expected_norm.len();

    if total_words == 0 {
        return SpeechVerificationResult {
            passed: false,
            matched_ratio: 0.0,
            matched_words: 0,
            total_words: 0,
            transcript: output.transcript.trim().to_string(),
            failure_reason: Some(SpeechFailureReason::EmptyTranscript),
            word_diffs: Vec::new(),
        };
    }

    let missing_all = || -> Vec<WordDiff> {
        expected_norm
            .iter()
            .map(|w| WordDiff {
                expected: w.clone(),
                kind: WordDiffKind::Missing,
            })
            .collect()
    };

    // Guard 1: Blank or near-empty transcript.
    if spoken_norm.is_empty() {
        return SpeechVerificationResult {
            passed: false,
            matched_ratio: 0.0,
            matched_words: 0,
            total_words,
            transcript: output.transcript.trim().to_string(),
            failure_reason: Some(SpeechFailureReason::EmptyTranscript),
            word_diffs: missing_all(),
        };
    }

    // Guard 2: Silero VAD speech ratio check (only when provided).
    if let Some(vad_ratio) = output.vad_speech_ratio {
        if vad_ratio < config.speech_min_vad_ratio {
            return SpeechVerificationResult {
                passed: false,
                matched_ratio: 0.0,
                matched_words: 0,
                total_words,
                transcript: output.transcript.trim().to_string(),
                failure_reason: Some(SpeechFailureReason::LowVadSpeech {
                    vad_ratio,
                    min_required: config.speech_min_vad_ratio,
                }),
                word_diffs: missing_all(),
            };
        }
    }

    // Guard 3: Implausibly short speech duration.
    let min_required_ms = match reference_duration_ms {
        Some(ref_ms) if ref_ms > 0 => {
            ((ref_ms as f64) * (config.speech_min_duration_ratio as f64)).round() as u64
        }
        _ => (total_words as u64).saturating_mul(FALLBACK_MIN_MS_PER_WORD),
    };
    if output.speech_duration_ms < min_required_ms {
        return SpeechVerificationResult {
            passed: false,
            matched_ratio: 0.0,
            matched_words: 0,
            total_words,
            transcript: output.transcript.trim().to_string(),
            failure_reason: Some(SpeechFailureReason::TooShort {
                speech_duration_ms: output.speech_duration_ms,
                min_required_ms,
            }),
            word_diffs: missing_all(),
        };
    }

    // Order-preserving alignment.
    let word_diffs = align_words_lcs(&expected_norm, &spoken_norm);
    let matched_words = word_diffs
        .iter()
        .filter(|d| matches!(d.kind, WordDiffKind::Matched))
        .count();
    let matched_ratio = matched_words as f32 / total_words as f32;

    if matched_ratio >= config.speech_match_threshold {
        SpeechVerificationResult {
            passed: true,
            matched_ratio,
            matched_words,
            total_words,
            transcript: output.transcript.trim().to_string(),
            failure_reason: None,
            word_diffs,
        }
    } else {
        SpeechVerificationResult {
            passed: false,
            matched_ratio,
            matched_words,
            total_words,
            transcript: output.transcript.trim().to_string(),
            failure_reason: Some(SpeechFailureReason::LowMatchScore {
                matched_ratio,
                required_ratio: config.speech_match_threshold,
            }),
            word_diffs,
        }
    }
}

/// Maps normalized `word_diffs` back to original display words in `expected_text`
/// so the UI can highlight the quote verbatim with proper capitalization/punctuation.
pub fn map_diffs_to_display_words(
    expected_text: &str,
    result: &SpeechVerificationResult,
) -> Vec<(String, WordDiffKind)> {
    let display = expected_display_words(expected_text);
    let mut out = Vec::with_capacity(display.len());
    let mut diff_idx = 0usize;

    for word in display {
        let norm_parts = normalize_speech_words(&word);
        if norm_parts.is_empty() {
            out.push((word, WordDiffKind::Matched));
            continue;
        }
        let mut all_matched = true;
        let mut first_misheard: Option<String> = None;
        for _ in norm_parts {
            if let Some(d) = result.word_diffs.get(diff_idx) {
                match &d.kind {
                    WordDiffKind::Matched => {}
                    WordDiffKind::Misheard { spoken } => {
                        all_matched = false;
                        if first_misheard.is_none() {
                            first_misheard = Some(spoken.clone());
                        }
                    }
                    WordDiffKind::Missing => {
                        all_matched = false;
                    }
                }
            } else {
                all_matched = false;
            }
            diff_idx += 1;
        }
        let kind = if all_matched {
            WordDiffKind::Matched
        } else if let Some(spoken) = first_misheard {
            WordDiffKind::Misheard { spoken }
        } else {
            WordDiffKind::Missing
        };
        out.push((word, kind));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_out(transcript: &str, speech_ms: u64, vad: Option<f32>) -> TranscriptionOutput {
        TranscriptionOutput {
            transcript: transcript.to_string(),
            speech_duration_ms: speech_ms,
            total_recording_ms: speech_ms + 500,
            vad_speech_ratio: vad,
            engine_name: "test".to_string(),
        }
    }

    #[test]
    fn normalizes_contractions_punctuation_numbers_and_archaic_words() {
        assert_eq!(
            normalize_speech_words("Don't lean—it's self-control, thy 2 paths!"),
            vec!["do", "not", "lean", "it", "is", "self", "control", "your", "two", "paths"]
        );
        assert_eq!(
            normalize_speech_words("Thou shalt not fear; can't stop."),
            vec!["you", "shall", "not", "fear", "cannot", "stop"]
        );
        assert_eq!(
            normalize_speech_words("He’s won’t I’m you’re we’re they’re let’s"),
            vec!["he", "is", "will", "not", "i", "am", "you", "are", "we", "are", "they", "are", "let", "us"]
        );
    }

    #[test]
    fn passes_exact_and_minor_stt_quirk_transcripts() {
        let cfg = SpeechVerifyConfig::default();
        let expected = "Trust in Yahweh with all your heart, and don't lean on your own understanding.";
        let out = mk_out(
            "trust in yahwe with all your heart and do not lean on your own understnding",
            7000,
            Some(0.75),
        );
        let res = verify_spoken_quote(expected, Some(10_500), &out, &cfg);
        assert!(res.passed, "expected pass: {res:?}");
        assert!(res.matched_ratio >= 0.72);
        assert!(res.failure_reason.is_none());
    }

    #[test]
    fn passes_accented_transcript_around_75_percent() {
        let cfg = SpeechVerifyConfig::default();
        assert!((cfg.speech_match_threshold - 0.72).abs() < f32::EPSILON);
        // 12 expected words, 9 matched = 0.75 (passes at 0.72, would have failed at 0.82).
        let expected = "Trust in Yahweh with all your heart and do not lose hope";
        let out = mk_out("trust in yahweh with heart and do lose hope", 5000, Some(0.65));
        let res = verify_spoken_quote(expected, Some(7000), &out, &cfg);
        assert!(res.passed, "expected 75% accented transcript to pass: {res:?}");
        assert!(res.matched_ratio >= 0.72 && res.matched_ratio < 0.82);
    }

    #[test]
    fn rejects_empty_too_short_low_vad_gibberish_and_out_of_order() {
        let cfg = SpeechVerifyConfig::default();
        let expected = "Guard your heart with all diligence, for from it flow the springs of life.";

        // Empty
        let r_empty = verify_spoken_quote(expected, Some(8000), &mk_out("   ", 5000, Some(0.5)), &cfg);
        assert!(!r_empty.passed);
        assert!(matches!(r_empty.failure_reason, Some(SpeechFailureReason::EmptyTranscript)));

        // Too short (below 35% of 8000ms = 2800ms)
        let r_short = verify_spoken_quote(expected, Some(8000), &mk_out(expected, 1500, Some(0.9)), &cfg);
        assert!(!r_short.passed);
        assert!(matches!(r_short.failure_reason, Some(SpeechFailureReason::TooShort { .. })));

        // Low VAD ratio (below 0.15)
        let r_vad = verify_spoken_quote(expected, Some(8000), &mk_out(expected, 5000, Some(0.05)), &cfg);
        assert!(!r_vad.passed);
        assert!(matches!(r_vad.failure_reason, Some(SpeechFailureReason::LowVadSpeech { .. })));

        // Gibberish
        let r_gib = verify_spoken_quote(expected, Some(8000), &mk_out("banana rocket purple cheese table", 5000, Some(0.6)), &cfg);
        assert!(!r_gib.passed);
        assert!(matches!(r_gib.failure_reason, Some(SpeechFailureReason::LowMatchScore { .. })));

        // Out of order
        let reversed = "life of springs the flow it from for diligence all with heart your guard";
        let r_rev = verify_spoken_quote(expected, Some(8000), &mk_out(reversed, 5000, Some(0.6)), &cfg);
        assert!(!r_rev.passed);
    }

    #[test]
    fn word_diffs_highlight_missing_and_misheard_words() {
        let cfg = SpeechVerifyConfig::default();
        let expected = "Be watchful stand firm in faith and courage";
        let out = mk_out("be watchful stand form in and courage", 5000, None);
        let res = verify_spoken_quote(expected, None, &out, &cfg);
        assert_eq!(res.word_diffs.len(), 8);
        assert_eq!(res.word_diffs[0].kind, WordDiffKind::Matched);
        // "form" is edit distance 1 from 4-char "firm", so tolerated as Matched
        assert_eq!(res.word_diffs[3].kind, WordDiffKind::Matched);
        assert_eq!(res.word_diffs[5].kind, WordDiffKind::Missing);

        let mapped = map_diffs_to_display_words(expected, &res);
        assert_eq!(mapped.len(), 8);
        assert_eq!(mapped[5].0, "faith");
        assert_eq!(mapped[5].1, WordDiffKind::Missing);
    }
}
