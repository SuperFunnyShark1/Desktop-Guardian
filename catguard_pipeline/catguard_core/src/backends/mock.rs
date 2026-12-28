//! Default deterministic mock inference backends so the entire pipeline compiles,
//! runs, and is thoroughly testable offline before real trained models are exported.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::error::PipelineError;
use crate::models::{PreprocessedImage, TokenizedText};
use crate::traits::{TextEncoder, ThumbnailModel};

/// Deterministic mock CNN (`MobileNetV3-Small` placeholder).
///
/// Sign convention: higher logit = more **unproductive** (`block = true`).
pub struct MockThumbnailModel {
    scorer: Arc<dyn Fn(&PreprocessedImage) -> Result<f32, PipelineError> + Send + Sync>,
    calls: AtomicUsize,
}

impl MockThumbnailModel {
    /// Creates a deterministic mock thumbnail scorer derived from normalized image statistics.
    pub fn deterministic() -> Self {
        Self {
            scorer: Arc::new(|img| {
                if img.data.is_empty() {
                    return Err(PipelineError::InferenceError {
                        reason: "empty thumbnail tensor".to_string(),
                    });
                }
                let mean = img.data.iter().copied().sum::<f32>() / img.data.len() as f32;
                let var = img
                    .data
                    .iter()
                    .map(|&v| {
                        let d = v - mean;
                        d * d
                    })
                    .sum::<f32>()
                    / img.data.len() as f32;
                // Bounded pseudo-logit roughly in [-2.0, 2.0].
                let logit = (mean * 0.4 + var.sqrt() * 0.5 - 0.5).clamp(-4.0, 4.0);
                Ok(logit)
            }),
            calls: AtomicUsize::new(0),
        }
    }

    /// Creates a mock thumbnail model returning a constant logit.
    pub fn fixed(logit: f32) -> Self {
        Self {
            scorer: Arc::new(move |_| Ok(logit)),
            calls: AtomicUsize::new(0),
        }
    }

    /// Creates a mock thumbnail model backed by a custom closure.
    pub fn with_fn<F>(f: F) -> Self
    where
        F: Fn(&PreprocessedImage) -> Result<f32, PipelineError> + Send + Sync + 'static,
    {
        Self {
            scorer: Arc::new(f),
            calls: AtomicUsize::new(0),
        }
    }

    /// Number of times `score_thumbnail` has been invoked.
    pub fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Default for MockThumbnailModel {
    fn default() -> Self {
        Self::deterministic()
    }
}

impl ThumbnailModel for MockThumbnailModel {
    fn score_thumbnail(&self, image: &PreprocessedImage) -> Result<f32, PipelineError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        (self.scorer)(image)
    }
}

/// Deterministic mock text encoder (`all-MiniLM-L6-v2` placeholder).
///
/// Sign convention: higher logit = more **unproductive** (`block = true`).
pub struct MockTextEncoder {
    scorer: Arc<dyn Fn(&TokenizedText) -> Result<f32, PipelineError> + Send + Sync>,
    calls: AtomicUsize,
}

impl MockTextEncoder {
    /// Creates a deterministic mock text scorer derived from non-pad token IDs.
    pub fn deterministic() -> Self {
        Self {
            scorer: Arc::new(|tok| {
                if tok.input_ids.is_empty() {
                    return Err(PipelineError::InferenceError {
                        reason: "empty token sequence".to_string(),
                    });
                }
                let sum: u64 = tok
                    .input_ids
                    .iter()
                    .zip(tok.attention_mask.iter())
                    .filter(|&(_, &mask)| mask != 0)
                    .map(|(&id, _)| id.max(0) as u64)
                    .sum();
                let centered = ((sum % 100) as f32 - 50.0) / 25.0; // [-2.0, 2.0)
                Ok(centered)
            }),
            calls: AtomicUsize::new(0),
        }
    }

    /// Creates a mock text encoder returning a constant logit.
    pub fn fixed(logit: f32) -> Self {
        Self {
            scorer: Arc::new(move |_| Ok(logit)),
            calls: AtomicUsize::new(0),
        }
    }

    /// Creates a mock text encoder backed by a custom closure.
    pub fn with_fn<F>(f: F) -> Self
    where
        F: Fn(&TokenizedText) -> Result<f32, PipelineError> + Send + Sync + 'static,
    {
        Self {
            scorer: Arc::new(f),
            calls: AtomicUsize::new(0),
        }
    }

    /// Number of times `score_text` has been invoked.
    pub fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Default for MockTextEncoder {
    fn default() -> Self {
        Self::deterministic()
    }
}

impl TextEncoder for MockTextEncoder {
    fn score_text(&self, tokens: &TokenizedText) -> Result<f32, PipelineError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        (self.scorer)(tokens)
    }
}
