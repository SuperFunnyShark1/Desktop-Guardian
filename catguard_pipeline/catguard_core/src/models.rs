//! Core data structures, manifest schemas, runtime config, and evaluation outputs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Numerically stable sigmoid mapping logit -> probability in `[0.0, 1.0]`.
#[inline]
pub fn sigmoid(z: f32) -> f32 {
    if z >= 0.0 {
        let e = (-z).exp();
        1.0 / (1.0 + e)
    } else {
        let e = z.exp();
        e / (1.0 + e)
    }
}

/// Metadata for a YouTube video fetched from a host [`MetadataProvider`](crate::MetadataProvider).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VideoMetadata {
    pub video_id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub duration_sec: Option<u32>,
    #[serde(default)]
    pub is_short: Option<bool>,
}

impl VideoMetadata {
    /// Validates required metadata fields after fetching.
    pub fn validate(&self) -> Result<(), String> {
        if self.video_id.trim().is_empty() {
            return Err("video_id is empty".to_string());
        }
        if self.channel_id.trim().is_empty() {
            return Err("channel_id is empty".to_string());
        }
        if self.title.trim().is_empty() {
            return Err("title is empty".to_string());
        }
        Ok(())
    }

    /// Returns `true` if this video should be treated as a Short (excluded from channel context sampling).
    pub fn is_short_video(&self, short_max_duration_sec: u32) -> bool {
        if let Some(flag) = self.is_short {
            return flag;
        }
        if let Some(dur) = self.duration_sec {
            return dur <= short_max_duration_sec;
        }
        false
    }
}

/// Image resize mode used before ImageNet normalization.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ResizeMode {
    /// Preserve aspect ratio, center on canvas padded with `pad_rgb`.
    #[default]
    Letterbox,
    /// Direct bilinear resize to `image_size x image_size`.
    Squash,
}

/// Tensor memory layout expected by the thumbnail CNN.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImageLayout {
    /// `[1, 3, H, W]` (typical for PyTorch / ONNX Runtime).
    #[default]
    Nchw,
    /// `[1, H, W, 3]` (typical for LiteRT / TFLite).
    Nhwc,
}

/// Per-video fusion strategy.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FusionMode {
    #[default]
    LateLogit,
}

/// Top-level `bundle.json` manifest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BundleManifest {
    pub bundle_version: String,
    #[serde(default = "default_positive_class")]
    pub positive_class: String,
    #[serde(default = "default_true")]
    pub verify_checksums: bool,
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub preprocessing: PreprocessingConfig,
    #[serde(default)]
    pub fusion: FusionConfig,
    #[serde(default)]
    pub runtime: RuntimeConfig,
    #[serde(default)]
    pub translation: TranslationConfig,
}

fn default_positive_class() -> String {
    "unproductive".to_string()
}

fn default_true() -> bool {
    true
}

impl BundleManifest {
    /// Validates manifest invariants (sign convention, tensor dims, probabilities).
    pub fn validate(&self) -> Result<(), String> {
        if self.bundle_version.trim().is_empty() {
            return Err("bundle_version is empty".to_string());
        }
        if self.positive_class != "unproductive" {
            return Err(format!(
                "unsupported positive_class '{}': internal sign convention requires 'unproductive' (higher logit = block)",
                self.positive_class
            ));
        }
        if self.preprocessing.max_seq_len == 0 {
            return Err("preprocessing.max_seq_len must be > 0".to_string());
        }
        if self.preprocessing.image_size == 0 {
            return Err("preprocessing.image_size must be > 0".to_string());
        }
        if self.preprocessing.imagenet_std.iter().any(|&s| s <= 0.0 || !s.is_finite()) {
            return Err("preprocessing.imagenet_std values must be finite and > 0".to_string());
        }
        if !(0.0..=1.0).contains(&self.preprocessing.max_unk_ratio) {
            return Err("preprocessing.max_unk_ratio must be in [0.0, 1.0]".to_string());
        }
        if !(0.0..=1.0).contains(&self.fusion.decision_threshold) {
            return Err("fusion.decision_threshold must be in [0.0, 1.0]".to_string());
        }
        if let Some(t) = self.fusion.translated_decision_threshold
            && !(0.0..=1.0).contains(&t)
        {
            return Err(
                "fusion.translated_decision_threshold must be in [0.0, 1.0]".to_string(),
            );
        }
        if !(0.0..=1.0).contains(&self.translation.min_confidence) {
            return Err("translation.min_confidence must be in [0.0, 1.0]".to_string());
        }
        if !(0.0..=1.0).contains(&self.translation.min_margin_over_english) {
            return Err(
                "translation.min_margin_over_english must be in [0.0, 1.0]".to_string(),
            );
        }
        if !(0.0..=1.0).contains(&self.fusion.w_curr) {
            return Err("fusion.w_curr must be in [0.0, 1.0]".to_string());
        }
        if self.fusion.max_soft_boost < 0.0 || !self.fusion.max_soft_boost.is_finite() {
            return Err("fusion.max_soft_boost must be finite and >= 0.0".to_string());
        }
        if self.runtime.context_sample_count == 0 {
            return Err("runtime.context_sample_count must be > 0".to_string());
        }
        Ok(())
    }
}

/// Deterministic text and thumbnail preprocessing parameters stored in `bundle.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PreprocessingConfig {
    #[serde(default = "default_max_seq_len")]
    pub max_seq_len: usize,
    #[serde(default)]
    pub resize_mode: ResizeMode,
    #[serde(default = "default_image_size")]
    pub image_size: u32,
    #[serde(default = "default_pad_rgb")]
    pub pad_rgb: [u8; 3],
    #[serde(default = "default_imagenet_mean")]
    pub imagenet_mean: [f32; 3],
    #[serde(default = "default_imagenet_std")]
    pub imagenet_std: [f32; 3],
    #[serde(default)]
    pub image_layout: ImageLayout,
    #[serde(default = "default_max_unk_ratio")]
    pub max_unk_ratio: f32,
    #[serde(default = "default_allowlist_sentences")]
    pub allowlist_description_sentences: usize,
    #[serde(default = "default_hashtag_wall_min_run")]
    pub hashtag_wall_min_run: usize,
}

fn default_max_seq_len() -> usize {
    128
}
fn default_image_size() -> u32 {
    224
}
fn default_pad_rgb() -> [u8; 3] {
    [128, 128, 128]
}
fn default_imagenet_mean() -> [f32; 3] {
    [0.485, 0.456, 0.406]
}
fn default_imagenet_std() -> [f32; 3] {
    [0.229, 0.224, 0.225]
}
fn default_max_unk_ratio() -> f32 {
    0.25
}
fn default_allowlist_sentences() -> usize {
    2
}
fn default_hashtag_wall_min_run() -> usize {
    3
}

impl Default for PreprocessingConfig {
    fn default() -> Self {
        Self {
            max_seq_len: default_max_seq_len(),
            resize_mode: ResizeMode::Letterbox,
            image_size: default_image_size(),
            pad_rgb: default_pad_rgb(),
            imagenet_mean: default_imagenet_mean(),
            imagenet_std: default_imagenet_std(),
            image_layout: ImageLayout::Nchw,
            max_unk_ratio: default_max_unk_ratio(),
            allowlist_description_sentences: default_allowlist_sentences(),
            hashtag_wall_min_run: default_hashtag_wall_min_run(),
        }
    }
}

/// Logit fusion and thresholding parameters stored in `bundle.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FusionConfig {
    #[serde(default)]
    pub mode: FusionMode,
    #[serde(default = "default_half")]
    pub w_vis: f32,
    #[serde(default = "default_half")]
    pub w_text: f32,
    #[serde(default)]
    pub b: f32,
    #[serde(default = "default_one")]
    pub w_text_only: f32,
    #[serde(default)]
    pub b_text_only: f32,
    #[serde(default = "default_one")]
    pub w_vis_only: f32,
    #[serde(default)]
    pub b_vis_only: f32,
    #[serde(default = "default_w_curr")]
    pub w_curr: f32,
    #[serde(default = "default_half")]
    pub decision_threshold: f32,
    #[serde(default)]
    pub translated_decision_threshold: Option<f32>,
    #[serde(default = "default_max_soft_boost")]
    pub max_soft_boost: f32,
}

fn default_half() -> f32 {
    0.5
}
fn default_one() -> f32 {
    1.0
}
fn default_w_curr() -> f32 {
    0.6
}
fn default_max_soft_boost() -> f32 {
    2.0
}

impl Default for FusionConfig {
    fn default() -> Self {
        Self {
            mode: FusionMode::LateLogit,
            w_vis: 0.5,
            w_text: 0.5,
            b: 0.0,
            w_text_only: 1.0,
            b_text_only: 0.0,
            w_vis_only: 1.0,
            b_vis_only: 0.0,
            w_curr: 0.6,
            decision_threshold: 0.5,
            translated_decision_threshold: None,
            max_soft_boost: 2.0,
        }
    }
}

/// Runtime orchestration settings stored in `bundle.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranslationConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_translation_provider")]
    pub provider: String,
    #[serde(default = "default_translation_models_dir")]
    pub models_dir: String,
    #[serde(default = "default_target_languages")]
    pub target_languages: Vec<String>,
    /// Languages that bypass translation and AI evaluation completely (e.g., `["it"]` for learning).
    #[serde(default)]
    pub allow_languages: Vec<String>,
    #[serde(default = "default_min_chars")]
    pub min_chars: usize,
    #[serde(default = "default_min_alpha_words")]
    pub min_alpha_words: usize,
    #[serde(default = "default_min_confidence")]
    pub min_confidence: f32,
    #[serde(default = "default_min_margin_over_english")]
    pub min_margin_over_english: f32,
    #[serde(default)]
    pub low_accuracy_mode: bool,
    #[serde(default = "default_max_translate_chars")]
    pub max_translate_chars: usize,
    #[serde(default = "default_translate_description_sentences")]
    pub translate_description_sentences: usize,
    #[serde(default = "default_true")]
    pub translate_channel_context: bool,
    #[serde(default = "default_intra_op_threads")]
    pub intra_op_threads: usize,
    #[serde(default = "default_true")]
    pub keep_loaded: bool,
    #[serde(default = "default_max_new_tokens")]
    pub max_new_tokens: usize,
    #[serde(default = "default_repeat_stop_count")]
    pub repeat_stop_count: usize,
    #[serde(default = "default_true")]
    pub verify_checksums: bool,
}

fn default_translation_provider() -> String {
    "opus_mt".to_string()
}
fn default_translation_models_dir() -> String {
    "translation".to_string()
}
fn default_target_languages() -> Vec<String> {
    vec!["es".to_string(), "it".to_string()]
}
fn default_min_chars() -> usize {
    12
}
fn default_min_alpha_words() -> usize {
    3
}
fn default_min_confidence() -> f32 {
    0.70
}
fn default_min_margin_over_english() -> f32 {
    0.15
}
fn default_max_translate_chars() -> usize {
    400
}
fn default_translate_description_sentences() -> usize {
    2
}
fn default_intra_op_threads() -> usize {
    2
}
fn default_max_new_tokens() -> usize {
    128
}
fn default_repeat_stop_count() -> usize {
    6
}

impl Default for TranslationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: default_translation_provider(),
            models_dir: default_translation_models_dir(),
            target_languages: default_target_languages(),
            allow_languages: Vec::new(),
            min_chars: default_min_chars(),
            min_alpha_words: default_min_alpha_words(),
            min_confidence: default_min_confidence(),
            min_margin_over_english: default_min_margin_over_english(),
            low_accuracy_mode: false,
            max_translate_chars: default_max_translate_chars(),
            translate_description_sentences: default_translate_description_sentences(),
            translate_channel_context: true,
            intra_op_threads: default_intra_op_threads(),
            keep_loaded: true,
            max_new_tokens: default_max_new_tokens(),
            repeat_stop_count: default_repeat_stop_count(),
            verify_checksums: true,
        }
    }
}

/// Runtime orchestration settings stored in `bundle.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeConfig {
    #[serde(default = "default_context_sample_count")]
    pub context_sample_count: usize,
    #[serde(default = "default_cache_ttl_secs")]
    pub cache_ttl_secs: u64,
    #[serde(default = "default_retry_delay_ms")]
    pub metadata_retry_delay_ms: u64,
    #[serde(default = "default_true")]
    pub abort_on_channel_list_failure: bool,
    #[serde(default = "default_short_max_duration_sec")]
    pub short_max_duration_sec: u32,
}

fn default_context_sample_count() -> usize {
    10
}
fn default_cache_ttl_secs() -> u64 {
    604_800 // 7 days
}
fn default_retry_delay_ms() -> u64 {
    300
}
fn default_short_max_duration_sec() -> u32 {
    60
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            context_sample_count: default_context_sample_count(),
            cache_ttl_secs: default_cache_ttl_secs(),
            metadata_retry_delay_ms: default_retry_delay_ms(),
            abort_on_channel_list_failure: true,
            short_max_duration_sec: default_short_max_duration_sec(),
        }
    }
}

/// Runtime configuration passed to [`CatGuardPipeline`](crate::CatGuardPipeline),
/// typically derived from [`BundleManifest::runtime`] and optionally overridden in tests/hosts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineConfig {
    pub context_sample_count: usize,
    pub cache_ttl_secs: u64,
    pub metadata_retry_delay_ms: u64,
    pub abort_on_channel_list_failure: bool,
    pub short_max_duration_sec: u32,
}

impl From<&RuntimeConfig> for PipelineConfig {
    fn from(rt: &RuntimeConfig) -> Self {
        Self {
            context_sample_count: rt.context_sample_count,
            cache_ttl_secs: rt.cache_ttl_secs,
            metadata_retry_delay_ms: rt.metadata_retry_delay_ms,
            abort_on_channel_list_failure: rt.abort_on_channel_list_failure,
            short_max_duration_sec: rt.short_max_duration_sec,
        }
    }
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self::from(&RuntimeConfig::default())
    }
}

impl PipelineConfig {
    pub fn with_retry_delay_ms(mut self, ms: u64) -> Self {
        self.metadata_retry_delay_ms = ms;
        self
    }

    pub fn with_abort_on_channel_list_failure(mut self, abort: bool) -> Self {
        self.abort_on_channel_list_failure = abort;
        self
    }

    pub fn with_cache_ttl_secs(mut self, ttl_secs: u64) -> Self {
        self.cache_ttl_secs = ttl_secs;
        self
    }

    pub fn with_context_sample_count(mut self, count: usize) -> Self {
        self.context_sample_count = count;
        self
    }

    pub fn with_short_max_duration_sec(mut self, sec: u32) -> Self {
        self.short_max_duration_sec = sec;
        self
    }
}

/// One sampled context video score stored inside a [`ChannelCacheEntry`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SampledScore {
    pub video_id: String,
    pub logit: f32,
}

/// Cached per-channel context scores keyed by `(channel_id, bundle_version)`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChannelCacheEntry {
    pub channel_id: String,
    pub bundle_version: String,
    pub samples: Vec<SampledScore>,
    pub mean_logit: f32,
    pub std_logit: f32,
    pub frac_unproductive: f32,
    /// Unix epoch timestamp in seconds when cached.
    pub cached_at: i64,
}

impl ChannelCacheEntry {
    /// Builds a cache entry and computes summary statistics over `samples`.
    pub fn from_samples(
        channel_id: impl Into<String>,
        bundle_version: impl Into<String>,
        samples: Vec<SampledScore>,
        cached_at: i64,
    ) -> Self {
        let (mean_logit, std_logit, frac_unproductive) = if samples.is_empty() {
            (0.0, 0.0, 0.0)
        } else {
            let n = samples.len() as f32;
            let mean = samples.iter().map(|s| s.logit).sum::<f32>() / n;
            let var = samples
                .iter()
                .map(|s| {
                    let d = s.logit - mean;
                    d * d
                })
                .sum::<f32>()
                / n;
            let frac = samples.iter().filter(|s| s.logit >= 0.0).count() as f32 / n;
            (mean, var.sqrt(), frac)
        };

        Self {
            channel_id: channel_id.into(),
            bundle_version: bundle_version.into(),
            samples,
            mean_logit,
            std_logit,
            frac_unproductive,
            cached_at,
        }
    }

    /// Returns `true` if this entry is expired relative to `now_secs` and `ttl_secs`.
    pub fn is_expired(&self, now_secs: i64, ttl_secs: u64) -> bool {
        let age = now_secs.saturating_sub(self.cached_at);
        age < 0 || (age as u64) > ttl_secs
    }

    /// Computes the mean logit of cached samples excluding `exclude_video_id` so the
    /// video currently being evaluated is never double-counted.
    pub fn mean_excluding(&self, exclude_video_id: &str) -> Option<(f32, usize)> {
        let mut sum = 0.0_f32;
        let mut count = 0_usize;
        for s in &self.samples {
            if s.video_id != exclude_video_id {
                sum += s.logit;
                count += 1;
            }
        }
        if count == 0 {
            None
        } else {
            Some((sum / count as f32, count))
        }
    }
}

/// High-level reason explaining how the pipeline reached its verdict.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reason {
    HardAllowlist { matched_rule: String },
    AllowedLanguage { language: String },
    UserWhitelist { channel_id: String },
    UserBlacklist { channel_id: String },
    InsufficientSignalAllow,
    ModelDecision,
}

/// Detailed diagnostic info populated by [`CatGuardPipeline::evaluate_with_debug`](crate::CatGuardPipeline::evaluate_with_debug).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DebugDetails {
    pub video_id: String,
    pub channel_id: Option<String>,
    pub metadata_attempts: u8,
    pub cleaned_text: Option<String>,
    pub unk_ratio: Option<f32>,
    pub text_reliable: bool,
    pub thumbnail_used: bool,
    pub z_vis: Option<f32>,
    pub z_text: Option<f32>,
    pub z_video: Option<f32>,
    pub channel_cache_hit: bool,
    pub channel_sample_count: usize,
    pub channel_mean_logit: Option<f32>,
    pub z_agg: Option<f32>,
    pub soft_boost_sum: f32,
    pub soft_boost_terms: Vec<String>,
    #[serde(default)]
    pub detected_language: Option<String>,
    #[serde(default)]
    pub language_confidence: Option<f32>,
    #[serde(default)]
    pub was_translated: bool,
    #[serde(default)]
    pub translated_title: Option<String>,
    #[serde(default)]
    pub translated_desc_snippet: Option<String>,
    #[serde(default)]
    pub translation_error: Option<String>,
    pub warnings: Vec<String>,
}

/// Full debug outcome returned by `evaluate_with_debug`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvalOutcome {
    /// `true` = unproductive / block, `false` = productive / allow.
    pub block: bool,
    pub reason: Reason,
    pub final_logit: Option<f32>,
    pub final_prob: Option<f32>,
    pub details: DebugDetails,
}

/// Preprocessed thumbnail tensor ready for CNN inference.
#[derive(Debug, Clone, PartialEq)]
pub struct PreprocessedImage {
    pub data: Vec<f32>,
    pub layout: ImageLayout,
    pub size: u32,
    pub orig_width: u32,
    pub orig_height: u32,
    pub resized_width: u32,
    pub resized_height: u32,
    pub pad_top: u32,
    pub pad_bottom: u32,
    pub pad_left: u32,
    pub pad_right: u32,
}

impl PreprocessedImage {
    /// Returns the 4D tensor shape `[1, 3, H, W]` (NCHW) or `[1, H, W, 3]` (NHWC).
    pub fn shape(&self) -> [usize; 4] {
        let s = self.size as usize;
        match self.layout {
            ImageLayout::Nchw => [1, 3, s, s],
            ImageLayout::Nhwc => [1, s, s, 3],
        }
    }
}

/// Tokenized text input ready for the text encoder.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenizedText {
    pub input_ids: Vec<i64>,
    pub attention_mask: Vec<i64>,
    pub token_type_ids: Vec<i64>,
    pub non_pad_tokens: usize,
    pub unk_count: usize,
    pub unk_ratio: f32,
    pub text_reliable: bool,
}
