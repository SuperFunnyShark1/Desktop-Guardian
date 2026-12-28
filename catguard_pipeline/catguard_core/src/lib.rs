//! `catguard_core` — pure, OS-independent decision and preprocessing pipeline for CatGuard.
//!
//! Public verdict contract:
//! - `evaluate(video_id)` -> `Ok(true)` (block/unproductive), `Ok(false)` (allow/productive)
//! - `evaluate_with_debug(video_id)` -> `Ok(EvalOutcome)` with full diagnostics
//! - `evaluate_code(video_id)` -> `0` (allow), `1` (block), `>= 1000` (`PipelineError::code()`)

pub mod backends;
pub mod bundle;
pub mod cache;
pub mod error;
pub mod lang_detect;
pub mod models;
pub mod opus_mt;
pub mod override_log;
pub mod pipeline;
pub mod preprocess;
pub mod rules;
pub mod traits;

pub use bundle::{BundleLoader, LoadedBundle, compute_file_sha256, compute_sha256_hex};
pub use cache::InMemoryScoreCache;
#[cfg(feature = "sqlite-cache")]
pub use cache::SqliteScoreCache;
pub use error::{
    CODE_ALLOW, CODE_BLOCK, ERR_BUNDLE_CHECKSUM_MISMATCH, ERR_BUNDLE_LOAD_FAILED,
    ERR_CHANNEL_VIDEOS_FETCH_FAILED, ERR_INFERENCE_ERROR, ERR_METADATA_FETCH_FAILED,
    ERR_METADATA_INVALID, ERR_METADATA_TIMEOUT, ERR_RULES_LOAD_FAILED, ERR_TOKENIZER_ERROR,
    PipelineError, ProviderError,
};
#[cfg(feature = "lingua-detect")]
pub use lang_detect::LinguaLanguageDetector;
pub use lang_detect::{
    LanguageDetectorConfig, NoopLanguageDetector, PassThroughTranslator, decide_translation,
    meets_length_gate,
};
pub use models::{
    BundleManifest, ChannelCacheEntry, DebugDetails, EvalOutcome, FusionConfig, FusionMode,
    ImageLayout, PipelineConfig, PreprocessedImage, PreprocessingConfig, Reason, ResizeMode,
    RuntimeConfig, SampledScore, TokenizedText, TranslationConfig, VideoMetadata, sigmoid,
};
#[cfg(feature = "opus-mt")]
pub use opus_mt::OpusMtTranslator;
pub use opus_mt::{
    OpusConfig, SourceUnigramData, UnigramPiece, UnigramTokenizer, detokenize_ids,
    load_target_vocab, should_stop_repetition,
};
pub use override_log::{OverrideEntry, OverrideLogger};
pub use pipeline::{CatGuardPipeline, ClockFn};
pub use preprocess::{
    TextTokenizer, clean_hashtags, clean_text, collapse_whitespace,
    extract_first_sentences_cleaned, format_model_text, is_emoji_glue, preprocess_rgb_image,
    preprocess_thumbnail, replace_timestamps, replace_urls, strip_emojis,
};
pub use rules::{
    AllowlistMatch, ChannelOverride, FuzzyDefaults, FuzzyWordEntry, RuleSet, SoftBoostRule,
    normalize_for_rules,
};
pub use traits::{
    DetectedLanguage, LanguageDetection, LanguageDetector, MetadataProvider, ScoreCache,
    TextEncoder, TextTranslator, ThumbnailModel, ThumbnailProvider, TranslationError,
};
