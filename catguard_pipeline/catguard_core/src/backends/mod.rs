//! Inference backends implementing [`ThumbnailModel`](crate::ThumbnailModel)
//! and [`TextEncoder`](crate::TextEncoder).

#[cfg(feature = "mock-backend")]
pub mod mock;

#[cfg(feature = "onnx")]
pub mod ort_backend;

#[cfg(feature = "litert")]
pub mod litert_backend;

#[cfg(feature = "mock-backend")]
pub use mock::{MockTextEncoder, MockThumbnailModel};

#[cfg(feature = "onnx")]
pub use ort_backend::{OrtTextEncoder, OrtThumbnailModel};

#[cfg(feature = "litert")]
pub use litert_backend::{LiteRtConfig, LiteRtTextEncoder, LiteRtThumbnailModel};
