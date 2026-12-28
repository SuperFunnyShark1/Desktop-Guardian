//! Language detection gating translation (`lingua-detect` feature) plus lightweight
//! zero-dependency defaults (`NoopLanguageDetector`, `PassThroughTranslator`).

use crate::models::TranslationConfig;
use crate::traits::{DetectedLanguage, LanguageDetection, LanguageDetector, TextTranslator, TranslationError};

/// Configuration controlling conservative translation gating.
#[derive(Debug, Clone, PartialEq)]
pub struct LanguageDetectorConfig {
    pub low_accuracy_mode: bool,
    pub min_chars: usize,
    pub min_alpha_words: usize,
    pub min_confidence: f32,
    pub min_margin_over_english: f32,
}

impl Default for LanguageDetectorConfig {
    fn default() -> Self {
        Self {
            low_accuracy_mode: false,
            min_chars: 12,
            min_alpha_words: 3,
            min_confidence: 0.70,
            min_margin_over_english: 0.15,
        }
    }
}

impl From<&TranslationConfig> for LanguageDetectorConfig {
    fn from(cfg: &TranslationConfig) -> Self {
        Self {
            low_accuracy_mode: cfg.low_accuracy_mode,
            min_chars: cfg.min_chars,
            min_alpha_words: cfg.min_alpha_words,
            min_confidence: cfg.min_confidence,
            min_margin_over_english: cfg.min_margin_over_english,
        }
    }
}

/// Default no-op language detector compiled with zero extra dependencies.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopLanguageDetector;

impl LanguageDetector for NoopLanguageDetector {
    fn detect(&self, _text: &str) -> LanguageDetection {
        LanguageDetection {
            language: DetectedLanguage::English,
            confidence: 1.0,
            english_confidence: 1.0,
            should_translate: false,
        }
    }
}

/// Default pass-through translator compiled with zero extra dependencies.
#[derive(Debug, Default, Clone, Copy)]
pub struct PassThroughTranslator;

impl TextTranslator for PassThroughTranslator {
    fn translate_to_en(
        &self,
        text: &str,
        _source_lang: DetectedLanguage,
    ) -> Result<String, TranslationError> {
        Ok(text.to_string())
    }
}

/// Returns `true` when `text` has at least `min_chars` non-whitespace characters and at
/// least `min_alpha_words` whitespace-delimited words containing alphabetic characters.
///
/// Short/neutral titles like `"Part 2"` or `"RTX 5070"` return `false`.
pub fn meets_length_gate(text: &str, min_chars: usize, min_alpha_words: usize) -> bool {
    let non_ws_chars = text.chars().filter(|c| !c.is_whitespace()).count();
    if non_ws_chars < min_chars {
        return false;
    }
    let alpha_words = text
        .split_whitespace()
        .filter(|tok| tok.chars().any(|c| c.is_alphabetic()))
        .count();
    alpha_words >= min_alpha_words
}

/// Evaluates whether the top detected language qualifies for translation.
pub fn decide_translation(
    top_lang: DetectedLanguage,
    top_conf: f32,
    english_conf: f32,
    cfg: &LanguageDetectorConfig,
) -> bool {
    matches!(top_lang, DetectedLanguage::Spanish | DetectedLanguage::Italian)
        && top_conf >= cfg.min_confidence
        && (top_conf - english_conf) >= cfg.min_margin_over_english
}

#[cfg(feature = "lingua-detect")]
pub struct LinguaLanguageDetector {
    detector: lingua::LanguageDetector,
    config: LanguageDetectorConfig,
}

#[cfg(feature = "lingua-detect")]
impl LinguaLanguageDetector {
    /// Builds a compact `lingua` detector restricted strictly to `[English, Spanish, Italian]`.
    pub fn new(config: LanguageDetectorConfig) -> Self {
        use lingua::{Language, LanguageDetectorBuilder};

        let mut builder = LanguageDetectorBuilder::from_languages(&[
            Language::English,
            Language::Spanish,
            Language::Italian,
        ]);
        if config.low_accuracy_mode {
            builder.with_low_accuracy_mode();
        }
        Self {
            detector: builder.build(),
            config,
        }
    }

    pub fn with_defaults() -> Self {
        Self::new(LanguageDetectorConfig::default())
    }

    pub fn config(&self) -> &LanguageDetectorConfig {
        &self.config
    }
}

#[cfg(feature = "lingua-detect")]
impl LanguageDetector for LinguaLanguageDetector {
    fn detect(&self, text: &str) -> LanguageDetection {
        use lingua::Language;

        if !meets_length_gate(text, self.config.min_chars, self.config.min_alpha_words) {
            return LanguageDetection {
                language: DetectedLanguage::Unknown,
                confidence: 0.0,
                english_confidence: 0.0,
                should_translate: false,
            };
        }

        let values = self.detector.compute_language_confidence_values(text);
        if values.is_empty() {
            return LanguageDetection {
                language: DetectedLanguage::Unknown,
                confidence: 0.0,
                english_confidence: 0.0,
                should_translate: false,
            };
        }

        let mut en_conf = 0.0_f32;
        let mut top_lang = DetectedLanguage::Unknown;
        let mut top_conf = -1.0_f32;

        for (lang, conf) in values {
            let conf_f = conf as f32;
            let mapped = match lang {
                Language::English => {
                    en_conf = conf_f;
                    DetectedLanguage::English
                }
                Language::Spanish => DetectedLanguage::Spanish,
                Language::Italian => DetectedLanguage::Italian,
            };
            if conf_f > top_conf {
                top_conf = conf_f;
                top_lang = mapped;
            }
        }

        let confidence = top_conf.max(0.0);
        let should_translate = decide_translation(top_lang, confidence, en_conf, &self.config);

        LanguageDetection {
            language: top_lang,
            confidence,
            english_confidence: en_conf,
            should_translate,
        }
    }
}
