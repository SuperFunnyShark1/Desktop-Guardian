//! Clean trait boundaries separating `catguard_core` from host OS fetching,
//! inference runtimes, and storage implementations.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error::{PipelineError, ProviderError};
use crate::models::{ChannelCacheEntry, PreprocessedImage, TokenizedText, VideoMetadata};

/// Detected natural language of a video's text metadata.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum DetectedLanguage {
    English,
    Spanish,
    Italian,
    Other,
    Unknown,
}

impl DetectedLanguage {
    pub fn as_code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Spanish => "es",
            Self::Italian => "it",
            Self::Other => "other",
            Self::Unknown => "unknown",
        }
    }
}

/// Output of [`LanguageDetector::detect`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct LanguageDetection {
    pub language: DetectedLanguage,
    pub confidence: f32,
    pub english_confidence: f32,
    pub should_translate: bool,
}

/// Error returned by [`TextTranslator::translate_to_en`].
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TranslationError {
    #[error("translation model not found: {0}")]
    ModelNotFound(String),

    #[error("unsupported source language: {0:?}")]
    UnsupportedLanguage(DetectedLanguage),

    #[error("translation model checksum mismatch for '{file}': expected {expected}, got {actual}")]
    ChecksumMismatch {
        file: String,
        expected: String,
        actual: String,
    },

    #[error("translation tokenizer error: {0}")]
    TokenizerError(String),

    #[error("translation inference error: {0}")]
    InferenceError(String),

    #[error("translation config error: {0}")]
    ConfigError(String),
}

/// Host- or crate-supplied language detector gating translation before neural scoring.
pub trait LanguageDetector: Send + Sync {
    fn detect(&self, text: &str) -> LanguageDetection;
}

/// Host- or crate-supplied text translator converting supported non-English text to English.
pub trait TextTranslator: Send + Sync {
    fn translate_to_en(
        &self,
        text: &str,
        source_lang: DetectedLanguage,
    ) -> Result<String, TranslationError>;
}

/// Host-supplied provider for YouTube video and channel metadata.
pub trait MetadataProvider: Send + Sync {
    /// Fetches metadata for a single video by ID.
    fn fetch_video_metadata(&self, video_id: &str) -> Result<VideoMetadata, ProviderError>;

    /// Fetches up to `limit` recent videos uploaded by `channel_id`.
    fn fetch_channel_recent_videos(
        &self,
        channel_id: &str,
        limit: usize,
    ) -> Result<Vec<VideoMetadata>, ProviderError>;
}

/// Host-supplied provider for raw encoded thumbnail bytes (JPEG/WebP).
pub trait ThumbnailProvider: Send + Sync {
    fn fetch_thumbnail(&self, video_id: &str) -> Result<Vec<u8>, ProviderError>;
}

/// Vision CNN scoring a preprocessed thumbnail.
///
/// **Sign convention:** higher logit = more **unproductive** (`block = true`).
pub trait ThumbnailModel: Send + Sync {
    fn score_thumbnail(&self, image: &PreprocessedImage) -> Result<f32, PipelineError>;
}

/// Text encoder scoring tokenized video metadata.
///
/// **Sign convention:** higher logit = more **unproductive** (`block = true`).
pub trait TextEncoder: Send + Sync {
    fn score_text(&self, tokens: &TokenizedText) -> Result<f32, PipelineError>;
}

/// Cache storing recent channel context logit samples keyed by `(channel_id, bundle_version)`.
pub trait ScoreCache: Send + Sync {
    fn get(
        &self,
        channel_id: &str,
        bundle_version: &str,
    ) -> Result<Option<ChannelCacheEntry>, String>;

    fn put(&self, entry: &ChannelCacheEntry) -> Result<(), String>;
}
