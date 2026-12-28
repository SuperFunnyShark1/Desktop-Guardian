//! Optional ONNX Runtime backend (`--features onnx`) for Windows and optional Android builds.
//!
//! Uses `ort` 2.x with `load-dynamic` so building does not download native binaries.
//! At runtime, load `onnxruntime.dll` / `libonnxruntime.so` via `ort::init_from(path)?.build()?`
//! and pass the resulting `&Environment` to [`OrtThumbnailModel::from_file`] and
//! [`OrtTextEncoder::from_file`].

use std::path::Path;
use std::sync::Mutex;

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

use crate::error::PipelineError;
use crate::models::{PreprocessedImage, TokenizedText};
use crate::traits::{TextEncoder, ThumbnailModel};

/// ONNX Runtime wrapper for the `MobileNetV3-Small` thumbnail CNN.
pub struct OrtThumbnailModel {
    session: Mutex<Session>,
    input_name: String,
}

impl OrtThumbnailModel {
    /// Loads an exported ONNX thumbnail model (`positive_class = "unproductive"`).
    pub fn from_file(
        env: &Environment,
        model_path: impl AsRef<Path>,
        input_name: impl Into<String>,
    ) -> Result<Self, PipelineError> {
        let session = Session::builder(env)
            .map_err(|e| PipelineError::InferenceError {
                reason: format!("failed to create ORT session builder: {e}"),
            })?
            .commit_from_file(model_path.as_ref())
            .map_err(|e| PipelineError::InferenceError {
                reason: format!(
                    "failed to load ONNX thumbnail model '{}': {e}",
                    model_path.as_ref().display()
                ),
            })?;
        Ok(Self {
            session: Mutex::new(session),
            input_name: input_name.into(),
        })
    }
}

impl ThumbnailModel for OrtThumbnailModel {
    fn score_thumbnail(&self, image: &PreprocessedImage) -> Result<f32, PipelineError> {
        let shape = image.shape();
        let tensor = Tensor::from_array((shape, image.data.clone())).map_err(|e| {
            PipelineError::InferenceError {
                reason: format!("failed to build thumbnail tensor: {e}"),
            }
        })?;

        let mut session = self.session.lock().map_err(|_| PipelineError::InferenceError {
            reason: "ONNX thumbnail session mutex poisoned".to_string(),
        })?;

        let outputs = session
            .run(ort::inputs![self.input_name.as_str() => tensor])
            .map_err(|e| PipelineError::InferenceError {
                reason: format!("ONNX thumbnail inference failed: {e}"),
            })?;

        let (_, slice) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| PipelineError::InferenceError {
                reason: format!("failed to extract f32 logit from thumbnail output: {e}"),
            })?;

        let logit = *slice.first().ok_or_else(|| PipelineError::InferenceError {
            reason: "ONNX thumbnail model returned empty output tensor".to_string(),
        })?;
        if !logit.is_finite() {
            return Err(PipelineError::InferenceError {
                reason: format!("ONNX thumbnail model returned non-finite logit: {logit}"),
            });
        }
        Ok(logit)
    }
}

/// ONNX Runtime wrapper for the `all-MiniLM-L6-v2` text encoder + classification head.
pub struct OrtTextEncoder {
    session: Mutex<Session>,
    use_token_type_ids: bool,
}

impl OrtTextEncoder {
    /// Loads an exported ONNX text encoder (`positive_class = "unproductive"`).
    pub fn from_file(
        env: &Environment,
        model_path: impl AsRef<Path>,
        use_token_type_ids: bool,
    ) -> Result<Self, PipelineError> {
        let session = Session::builder(env)
            .map_err(|e| PipelineError::InferenceError {
                reason: format!("failed to create ORT session builder: {e}"),
            })?
            .commit_from_file(model_path.as_ref())
            .map_err(|e| PipelineError::InferenceError {
                reason: format!(
                    "failed to load ONNX text encoder '{}': {e}",
                    model_path.as_ref().display()
                ),
            })?;
        Ok(Self {
            session: Mutex::new(session),
            use_token_type_ids,
        })
    }
}

impl TextEncoder for OrtTextEncoder {
    fn score_text(&self, tokens: &TokenizedText) -> Result<f32, PipelineError> {
        let seq_len = tokens.input_ids.len();
        let shape = [1_usize, seq_len];

        let input_ids = Tensor::from_array((shape, tokens.input_ids.clone())).map_err(|e| {
            PipelineError::InferenceError {
                reason: format!("failed to build input_ids tensor: {e}"),
            }
        })?;
        let attention_mask =
            Tensor::from_array((shape, tokens.attention_mask.clone())).map_err(|e| {
                PipelineError::InferenceError {
                    reason: format!("failed to build attention_mask tensor: {e}"),
                }
            })?;

        let mut session = self.session.lock().map_err(|_| PipelineError::InferenceError {
            reason: "ONNX text session mutex poisoned".to_string(),
        })?;

        let outputs = if self.use_token_type_ids {
            let token_type_ids =
                Tensor::from_array((shape, tokens.token_type_ids.clone())).map_err(|e| {
                    PipelineError::InferenceError {
                        reason: format!("failed to build token_type_ids tensor: {e}"),
                    }
                })?;
            session.run(ort::inputs![
                "input_ids" => input_ids,
                "attention_mask" => attention_mask,
                "token_type_ids" => token_type_ids
            ])
        } else {
            session.run(ort::inputs![
                "input_ids" => input_ids,
                "attention_mask" => attention_mask
            ])
        }
        .map_err(|e| PipelineError::InferenceError {
            reason: format!("ONNX text inference failed: {e}"),
        })?;

        let (_, slice) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| PipelineError::InferenceError {
                reason: format!("failed to extract f32 logit from text output: {e}"),
            })?;

        let logit = *slice.first().ok_or_else(|| PipelineError::InferenceError {
            reason: "ONNX text encoder returned empty output tensor".to_string(),
        })?;
        if !logit.is_finite() {
            return Err(PipelineError::InferenceError {
                reason: format!("ONNX text encoder returned non-finite logit: {logit}"),
            });
        }
        Ok(logit)
    }
}
