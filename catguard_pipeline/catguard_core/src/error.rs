//! Stable numeric status and error codes returned by `catguard_core`.

use thiserror::Error;

/// FFI-friendly verdict code for allowing (productive) content.
pub const CODE_ALLOW: i32 = 0;
/// FFI-friendly verdict code for blocking (unproductive) content.
pub const CODE_BLOCK: i32 = 1;

pub const ERR_METADATA_FETCH_FAILED: u16 = 1001;
pub const ERR_METADATA_TIMEOUT: u16 = 1002;
pub const ERR_METADATA_INVALID: u16 = 1003;
pub const ERR_CHANNEL_VIDEOS_FETCH_FAILED: u16 = 1004;

pub const ERR_BUNDLE_LOAD_FAILED: u16 = 2001;
pub const ERR_BUNDLE_CHECKSUM_MISMATCH: u16 = 2002;
pub const ERR_RULES_LOAD_FAILED: u16 = 2003;
pub const ERR_TOKENIZER_ERROR: u16 = 2004;
pub const ERR_INFERENCE_ERROR: u16 = 2005;

/// Error type returned by [`MetadataProvider`](crate::MetadataProvider) and
/// [`ThumbnailProvider`](crate::ThumbnailProvider) implementations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ProviderError {
    #[error("timeout: {0}")]
    Timeout(String),

    #[error("transient/network error: {0}")]
    NetworkOrTransient(String),

    #[error("invalid data: {0}")]
    InvalidData(String),

    #[error("not found: {0}")]
    NotFound(String),
}

/// Top-level pipeline error with a stable numeric code for host apps / FFI.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PipelineError {
    #[error("[1001] metadata fetch failed for video '{video_id}' after {attempts} attempts: {last_error}")]
    MetadataFetchFailed {
        video_id: String,
        attempts: u8,
        last_error: String,
    },

    #[error("[1002] metadata fetch timed out for video '{video_id}' after {attempts} attempts")]
    MetadataTimeout { video_id: String, attempts: u8 },

    #[error("[1003] metadata invalid for video '{video_id}': {reason}")]
    MetadataInvalid { video_id: String, reason: String },

    #[error("[1004] channel videos fetch failed for channel '{channel_id}' after {attempts} attempts: {last_error}")]
    ChannelVideosFetchFailed {
        channel_id: String,
        attempts: u8,
        last_error: String,
    },

    #[error("[2001] bundle load failed: {reason}")]
    BundleLoadFailed { reason: String },

    #[error("[2002] bundle checksum mismatch for '{file}': expected {expected}, got {actual}")]
    BundleChecksumMismatch {
        file: String,
        expected: String,
        actual: String,
    },

    #[error("[2003] rules load failed: {reason}")]
    RulesLoadFailed { reason: String },

    #[error("[2004] tokenizer error: {reason}")]
    TokenizerError { reason: String },

    #[error("[2005] inference error: {reason}")]
    InferenceError { reason: String },
}

impl PipelineError {
    /// Returns the stable numeric error code for host applications and FFI layers.
    pub fn code(&self) -> u16 {
        match self {
            Self::MetadataFetchFailed { .. } => ERR_METADATA_FETCH_FAILED,
            Self::MetadataTimeout { .. } => ERR_METADATA_TIMEOUT,
            Self::MetadataInvalid { .. } => ERR_METADATA_INVALID,
            Self::ChannelVideosFetchFailed { .. } => ERR_CHANNEL_VIDEOS_FETCH_FAILED,
            Self::BundleLoadFailed { .. } => ERR_BUNDLE_LOAD_FAILED,
            Self::BundleChecksumMismatch { .. } => ERR_BUNDLE_CHECKSUM_MISMATCH,
            Self::RulesLoadFailed { .. } => ERR_RULES_LOAD_FAILED,
            Self::TokenizerError { .. } => ERR_TOKENIZER_ERROR,
            Self::InferenceError { .. } => ERR_INFERENCE_ERROR,
        }
    }
}
