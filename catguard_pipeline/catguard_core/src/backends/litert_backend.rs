//! Optional LiteRT (`google-ai-edge-litert`) CompiledModel adapter (`--features litert`).
//!
//! Kept isolated behind the `litert` feature flag so default builds require no native
//! LiteRT C++/CMake SDK. Android integration agents can wire the `CompiledModel` FFI calls
//! into [`LiteRtThumbnailModel::score_thumbnail`] and [`LiteRtTextEncoder::score_text`]
//! without changing any orchestration or preprocessing code.

use std::path::PathBuf;

use crate::error::PipelineError;
use crate::models::{PreprocessedImage, TokenizedText};
use crate::traits::{TextEncoder, ThumbnailModel};

/// Configuration for a LiteRT `CompiledModel` session.
#[derive(Debug, Clone)]
pub struct LiteRtConfig {
    pub model_path: PathBuf,
    /// Optional accelerator preference (e.g., `"cpu"`, `"gpu"`, `"npu"`).
    pub accelerator: String,
    pub num_threads: usize,
}

impl LiteRtConfig {
    pub fn new(model_path: impl Into<PathBuf>) -> Self {
        Self {
            model_path: model_path.into(),
            accelerator: "cpu".to_string(),
            num_threads: 2,
        }
    }
}

/// LiteRT `CompiledModel` adapter for the `MobileNetV3-Small` thumbnail CNN (NHWC float32).
#[derive(Debug, Clone)]
pub struct LiteRtThumbnailModel {
    config: LiteRtConfig,
}

impl LiteRtThumbnailModel {
    pub fn new(config: LiteRtConfig) -> Result<Self, PipelineError> {
        if config.model_path.as_os_str().is_empty() {
            return Err(PipelineError::InferenceError {
                reason: "LiteRT thumbnail model_path is empty".to_string(),
            });
        }
        Ok(Self { config })
    }

    pub fn config(&self) -> &LiteRtConfig {
        &self.config
    }
}

impl ThumbnailModel for LiteRtThumbnailModel {
    fn score_thumbnail(&self, image: &PreprocessedImage) -> Result<f32, PipelineError> {
        let shape = image.shape();
        Err(PipelineError::InferenceError {
            reason: format!(
                "LiteRT CompiledModel runtime not linked yet for '{}' (received tensor shape {:?}); wire google-ai-edge-litert C++ API here on Android",
                self.config.model_path.display(),
                shape
            ),
        })
    }
}

/// LiteRT `CompiledModel` adapter for the `all-MiniLM-L6-v2` text encoder.
#[derive(Debug, Clone)]
pub struct LiteRtTextEncoder {
    config: LiteRtConfig,
}

impl LiteRtTextEncoder {
    pub fn new(config: LiteRtConfig) -> Result<Self, PipelineError> {
        if config.model_path.as_os_str().is_empty() {
            return Err(PipelineError::InferenceError {
                reason: "LiteRT text encoder model_path is empty".to_string(),
            });
        }
        Ok(Self { config })
    }

    pub fn config(&self) -> &LiteRtConfig {
        &self.config
    }
}

impl TextEncoder for LiteRtTextEncoder {
    fn score_text(&self, tokens: &TokenizedText) -> Result<f32, PipelineError> {
        Err(PipelineError::InferenceError {
            reason: format!(
                "LiteRT CompiledModel runtime not linked yet for '{}' (received seq_len={}); wire google-ai-edge-litert C++ API here on Android",
                self.config.model_path.display(),
                tokens.input_ids.len()
            ),
        })
    }
}
