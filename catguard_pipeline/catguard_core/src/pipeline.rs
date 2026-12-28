//! Core decision orchestrator implementing the exact 8-step `catguard_core` pipeline.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tracing::{debug, warn};

use crate::bundle::LoadedBundle;
use crate::error::{CODE_ALLOW, CODE_BLOCK, PipelineError, ProviderError};
use crate::lang_detect::{NoopLanguageDetector, PassThroughTranslator};
use crate::models::{
    BundleManifest, ChannelCacheEntry, DebugDetails, EvalOutcome, PipelineConfig, Reason,
    SampledScore, VideoMetadata, sigmoid,
};
use crate::preprocess::{
    TextTokenizer, clean_text, extract_first_sentences_cleaned, format_model_text,
    preprocess_thumbnail,
};
use crate::rules::{ChannelOverride, RuleSet};
use crate::traits::{
    DetectedLanguage, LanguageDetector, MetadataProvider, ScoreCache, TextEncoder,
    TextTranslator, ThumbnailModel, ThumbnailProvider,
};

/// Truncates `text` to at most `max_chars` Unicode scalar values cleanly.
fn cap_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => text[..byte_idx].to_string(),
        None => text.to_string(),
    }
}

/// Clock closure returning current Unix timestamp in seconds (injectable for deterministic TTL tests).
pub type ClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Pure, OS-independent YouTube productivity guard decision pipeline.
///
/// Sign convention everywhere inside this pipeline:
/// **higher logit = more unproductive (`block = true`)**.
pub struct CatGuardPipeline<
    M,
    T,
    V,
    E,
    C,
    D = NoopLanguageDetector,
    X = PassThroughTranslator,
> {
    metadata: M,
    thumbnails: T,
    vision_model: V,
    text_encoder: E,
    cache: C,
    lang_detector: D,
    translator: X,
    manifest: BundleManifest,
    rules: RuleSet,
    tokenizer: TextTokenizer,
    config: PipelineConfig,
    clock: ClockFn,
}

impl<M, T, V, E, C>
    CatGuardPipeline<M, T, V, E, C, NoopLanguageDetector, PassThroughTranslator>
where
    M: MetadataProvider,
    T: ThumbnailProvider,
    V: ThumbnailModel,
    E: TextEncoder,
    C: ScoreCache,
{
    /// Constructs a pipeline from a verified [`LoadedBundle`] and injected providers/backends,
    /// using zero-dependency no-op language detection and pass-through translation.
    pub fn from_bundle(
        bundle: LoadedBundle,
        metadata: M,
        thumbnails: T,
        vision_model: V,
        text_encoder: E,
        cache: C,
    ) -> Self {
        let config = PipelineConfig::from(&bundle.manifest.runtime);
        Self::new(
            metadata,
            thumbnails,
            vision_model,
            text_encoder,
            cache,
            bundle.manifest,
            bundle.rules,
            bundle.tokenizer,
            config,
        )
    }

    /// Constructs a pipeline with explicit components and runtime configuration,
    /// using zero-dependency no-op language detection and pass-through translation.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        metadata: M,
        thumbnails: T,
        vision_model: V,
        text_encoder: E,
        cache: C,
        manifest: BundleManifest,
        rules: RuleSet,
        tokenizer: TextTokenizer,
        config: PipelineConfig,
    ) -> Self {
        Self {
            metadata,
            thumbnails,
            vision_model,
            text_encoder,
            cache,
            lang_detector: NoopLanguageDetector,
            translator: PassThroughTranslator,
            manifest,
            rules,
            tokenizer,
            config,
            clock: Arc::new(|| Utc::now().timestamp()),
        }
    }
}

impl<M, T, V, E, C, D, X> CatGuardPipeline<M, T, V, E, C, D, X>
where
    M: MetadataProvider,
    T: ThumbnailProvider,
    V: ThumbnailModel,
    E: TextEncoder,
    C: ScoreCache,
    D: LanguageDetector,
    X: TextTranslator,
{
    /// Replaces the language detector and translator (e.g., `LinguaLanguageDetector` + `OpusMtTranslator`).
    pub fn with_translation<D2: LanguageDetector, X2: TextTranslator>(
        self,
        lang_detector: D2,
        translator: X2,
    ) -> CatGuardPipeline<M, T, V, E, C, D2, X2> {
        CatGuardPipeline {
            metadata: self.metadata,
            thumbnails: self.thumbnails,
            vision_model: self.vision_model,
            text_encoder: self.text_encoder,
            cache: self.cache,
            lang_detector,
            translator,
            manifest: self.manifest,
            rules: self.rules,
            tokenizer: self.tokenizer,
            config: self.config,
            clock: self.clock,
        }
    }

    /// Replaces only the language detector.
    pub fn with_language_detector<D2: LanguageDetector>(
        self,
        lang_detector: D2,
    ) -> CatGuardPipeline<M, T, V, E, C, D2, X> {
        CatGuardPipeline {
            metadata: self.metadata,
            thumbnails: self.thumbnails,
            vision_model: self.vision_model,
            text_encoder: self.text_encoder,
            cache: self.cache,
            lang_detector,
            translator: self.translator,
            manifest: self.manifest,
            rules: self.rules,
            tokenizer: self.tokenizer,
            config: self.config,
            clock: self.clock,
        }
    }

    /// Replaces only the text translator.
    pub fn with_translator<X2: TextTranslator>(
        self,
        translator: X2,
    ) -> CatGuardPipeline<M, T, V, E, C, D, X2> {
        CatGuardPipeline {
            metadata: self.metadata,
            thumbnails: self.thumbnails,
            vision_model: self.vision_model,
            text_encoder: self.text_encoder,
            cache: self.cache,
            lang_detector: self.lang_detector,
            translator,
            manifest: self.manifest,
            rules: self.rules,
            tokenizer: self.tokenizer,
            config: self.config,
            clock: self.clock,
        }
    }

    /// Overrides the runtime config (e.g., setting `metadata_retry_delay_ms = 0` in tests).
    pub fn with_config(mut self, config: PipelineConfig) -> Self {
        self.config = config;
        self
    }

    /// Overrides the clock source for deterministic TTL expiration tests.
    pub fn with_clock(mut self, clock: ClockFn) -> Self {
        self.clock = clock;
        self
    }

    pub fn manifest(&self) -> &BundleManifest {
        &self.manifest
    }

    pub fn rules(&self) -> &RuleSet {
        &self.rules
    }

    pub fn config(&self) -> &PipelineConfig {
        &self.config
    }

    /// Evaluates `video_id` and returns a single boolean verdict:
    /// `Ok(true)` = unproductive/block, `Ok(false)` = productive/allow.
    pub fn evaluate(&self, video_id: &str) -> Result<bool, PipelineError> {
        self.evaluate_with_debug(video_id).map(|o| o.block)
    }

    /// FFI-ready convenience mapping:
    /// - `0` = allow (productive)
    /// - `1` = block (unproductive)
    /// - `>= 1000` = [`PipelineError::code`]
    pub fn evaluate_code(&self, video_id: &str) -> i32 {
        match self.evaluate(video_id) {
            Ok(false) => CODE_ALLOW,
            Ok(true) => CODE_BLOCK,
            Err(err) => err.code() as i32,
        }
    }

    /// Evaluates `video_id` following the exact 8-step contract and returns rich diagnostics.
    pub fn evaluate_with_debug(&self, video_id: &str) -> Result<EvalOutcome, PipelineError> {
        let mut details = DebugDetails {
            video_id: video_id.to_string(),
            ..DebugDetails::default()
        };

        // ------------------------------------------------------------------
        // Step 1: Fetch primary video metadata with 1 retry (2 attempts total).
        // ------------------------------------------------------------------
        let (meta, attempts) = self.fetch_video_metadata_with_retry(video_id)?;
        details.metadata_attempts = attempts;
        details.channel_id = Some(meta.channel_id.clone());

        // Scoped text for Tier-1 allowlist & Tier-2 soft boosts:
        // title + first `allowlist_description_sentences` cleaned sentences of description.
        let desc_scope = extract_first_sentences_cleaned(
            &meta.description,
            self.manifest.preprocessing.allowlist_description_sentences,
            self.manifest.preprocessing.hashtag_wall_min_run,
        );
        let scoped_text = if desc_scope.is_empty() {
            meta.title.clone()
        } else {
            format!("{} {}", meta.title, desc_scope)
        };

        // ------------------------------------------------------------------
        // Step 2: Tier-1 safety & utility hard allowlist (zero neural nets).
        // ------------------------------------------------------------------
        if let Some(hit) = self.rules.check_tier1_allowlist(&scoped_text) {
            debug!(video_id, rule = %hit.rule, kind = hit.kind, "tier-1 hard allowlist hit");
            return Ok(EvalOutcome {
                block: false,
                reason: Reason::HardAllowlist {
                    matched_rule: format!("{}:{} [matched: '{}']", hit.kind, hit.rule, hit.matched_text),
                },
                final_logit: None,
                final_prob: None,
                details,
            });
        }

        // ------------------------------------------------------------------
        // Step 3: Manual channel overrides.
        // ------------------------------------------------------------------
        if let Some(ov) = self.rules.check_channel_override(&meta.channel_id) {
            return match ov {
                ChannelOverride::Whitelist => Ok(EvalOutcome {
                    block: false,
                    reason: Reason::UserWhitelist {
                        channel_id: meta.channel_id,
                    },
                    final_logit: None,
                    final_prob: None,
                    details,
                }),
                ChannelOverride::Blacklist => Ok(EvalOutcome {
                    block: true,
                    reason: Reason::UserBlacklist {
                        channel_id: meta.channel_id,
                    },
                    final_logit: None,
                    final_prob: None,
                    details,
                }),
            };
        }

        // ------------------------------------------------------------------
        // Step 4: Deterministic text cleaning, language detection & translation.
        // Leave `channel_name` untouched. Translation errors never abort.
        // ------------------------------------------------------------------
        let wall_run = self.manifest.preprocessing.hashtag_wall_min_run;
        let trans_cfg = &self.manifest.translation;

        let cleaned_title = clean_text(&meta.title, wall_run);
        let cleaned_desc_snippet = extract_first_sentences_cleaned(
            &meta.description,
            trans_cfg.translate_description_sentences,
            wall_run,
        );
        let capped_title = cap_chars(&cleaned_title, trans_cfg.max_translate_chars);
        let capped_desc_snippet = cap_chars(&cleaned_desc_snippet, trans_cfg.max_translate_chars);

        let mut working_title = cleaned_title.clone();
        let mut working_desc = meta.description.clone();
        let mut working_scoped_text = scoped_text.clone();
        let mut was_translated = false;

        let detect_input = if capped_desc_snippet.is_empty() {
            capped_title.clone()
        } else {
            format!("{capped_title}. {capped_desc_snippet}")
        };
        let detection = self.lang_detector.detect(&detect_input);
        details.detected_language = Some(detection.language.as_code().to_string());
        details.language_confidence = Some(detection.confidence);

        // Allowed languages (e.g., "it" while learning Italian) skip translation & AI models.
        if detection.should_translate
            && trans_cfg
                .allow_languages
                .iter()
                .any(|code| code.trim().eq_ignore_ascii_case(detection.language.as_code()))
        {
            debug!(
                video_id,
                lang = detection.language.as_code(),
                confidence = detection.confidence,
                "allowed language bypass; skipping translation and AI models"
            );
            return Ok(EvalOutcome {
                block: false,
                reason: Reason::AllowedLanguage {
                    language: detection.language.as_code().to_string(),
                },
                final_logit: None,
                final_prob: None,
                details,
            });
        }

        if detection.should_translate
            && matches!(
                detection.language,
                DetectedLanguage::Spanish | DetectedLanguage::Italian
            )
        {
            match self
                .translator
                .translate_to_en(&capped_title, detection.language)
            {
                Ok(tr_title) => {
                    let tr_title = tr_title.trim().to_string();
                    let tr_desc_opt = if !capped_desc_snippet.is_empty() {
                        match self
                            .translator
                            .translate_to_en(&capped_desc_snippet, detection.language)
                        {
                            Ok(d) => Some(d.trim().to_string()),
                            Err(e) => {
                                warn!(
                                    video_id,
                                    lang = detection.language.as_code(),
                                    error = %e,
                                    "description translation failed; keeping original description"
                                );
                                details.warnings.push(format!(
                                    "description translation failed ({}): {e}",
                                    detection.language.as_code()
                                ));
                                details.translation_error = Some(e.to_string());
                                None
                            }
                        }
                    } else {
                        None
                    };

                    working_title = tr_title.clone();
                    details.translated_title = Some(tr_title);
                    if let Some(tr_desc) = tr_desc_opt {
                        working_desc = tr_desc.clone();
                        details.translated_desc_snippet = Some(tr_desc.clone());
                        working_scoped_text = if tr_desc.is_empty() {
                            working_title.clone()
                        } else {
                            format!("{working_title} {tr_desc}")
                        };
                    } else {
                        working_scoped_text = if desc_scope.is_empty() {
                            working_title.clone()
                        } else {
                            format!("{working_title} {desc_scope}")
                        };
                    }
                    was_translated = true;
                    details.was_translated = true;
                }
                Err(e) => {
                    warn!(
                        video_id,
                        lang = detection.language.as_code(),
                        error = %e,
                        "title translation failed; keeping original text and continuing"
                    );
                    details.warnings.push(format!(
                        "translation failed ({}): {e}; using original text",
                        detection.language.as_code()
                    ));
                    details.translation_error = Some(e.to_string());
                    details.was_translated = false;
                }
            }
        }

        // Post-translation Tier-1 Hard Allowlist re-check on English output.
        if was_translated
            && let Some(hit) = self.rules.check_tier1_allowlist(&working_scoped_text)
        {
            debug!(
                video_id,
                rule = %hit.rule,
                kind = hit.kind,
                "post-translation tier-1 hard allowlist hit"
            );
            return Ok(EvalOutcome {
                block: false,
                reason: Reason::HardAllowlist {
                    matched_rule: format!(
                        "{}:{} [post-translate matched: '{}']",
                        hit.kind, hit.rule, hit.matched_text
                    ),
                },
                final_logit: None,
                final_prob: None,
                details,
            });
        }

        // ------------------------------------------------------------------
        // Format canonical model input & tokenize (channel_name preserved verbatim).
        // ------------------------------------------------------------------
        let formatted_text = format_model_text(
            &working_title,
            &meta.channel_name,
            &working_desc,
            wall_run,
        );
        let tokens = self
            .tokenizer
            .tokenize(&formatted_text, self.manifest.preprocessing.max_unk_ratio)?;
        details.cleaned_text = Some(formatted_text);
        details.unk_ratio = Some(tokens.unk_ratio);
        details.text_reliable = tokens.text_reliable;

        // ------------------------------------------------------------------
        // Step 5: Thumbnail fetch & preprocess (metadata-only fallback).
        // Never feed zero-filled pixels into the CNN on failure/corruption.
        // ------------------------------------------------------------------
        let prep_image = self.fetch_and_preprocess_thumbnail(video_id, &mut details.warnings);
        details.thumbnail_used = prep_image.is_some();

        // ------------------------------------------------------------------
        // Step 6: Per-video inference & sign-consistent late-logit fusion.
        // Higher logit = more unproductive (block = true).
        // ------------------------------------------------------------------
        let z_vis = match prep_image.as_ref() {
            Some(img) => Some(self.vision_model.score_thumbnail(img)?),
            None => None,
        };
        let z_text = if tokens.text_reliable {
            Some(self.text_encoder.score_text(&tokens)?)
        } else {
            None
        };
        details.z_vis = z_vis;
        details.z_text = z_text;

        let fusion = &self.manifest.fusion;
        let z_video: Option<f32> = match (z_vis, z_text) {
            (Some(v), Some(t)) => Some(fusion.w_vis * v + fusion.w_text * t + fusion.b),
            (None, Some(t)) => Some(fusion.w_text_only * t + fusion.b_text_only),
            (Some(v), None) => Some(fusion.w_vis_only * v + fusion.b_vis_only),
            (None, None) => None,
        };
        details.z_video = z_video;

        // ------------------------------------------------------------------
        // Step 7: Channel context cache & logit-space aggregation.
        // ------------------------------------------------------------------
        let active_threshold = if was_translated {
            fusion
                .translated_decision_threshold
                .unwrap_or(fusion.decision_threshold)
        } else {
            fusion.decision_threshold
        };

        let now = (self.clock)();
        let cached = self.read_cache_best_effort(&meta.channel_id, &mut details.warnings);
        let valid_cache = cached.filter(|entry| {
            entry.bundle_version == self.manifest.bundle_version
                && !entry.is_expired(now, self.config.cache_ttl_secs)
        });

        // Special case: both text unreliable and thumbnail missing.
        if z_video.is_none() {
            if let Some(entry) = valid_cache
                && let Some((mean_logit, count)) = entry.mean_excluding(video_id)
            {
                details.channel_cache_hit = true;
                details.channel_sample_count = count;
                details.channel_mean_logit = Some(mean_logit);
                details.z_agg = Some(mean_logit);

                let (soft_boost_sum, soft_boost_terms) = self
                    .rules
                    .compute_soft_boost(&working_scoped_text, fusion.max_soft_boost);
                details.soft_boost_sum = soft_boost_sum;
                details.soft_boost_terms = soft_boost_terms;

                let z_final = mean_logit - soft_boost_sum;
                let final_prob = sigmoid(z_final);
                return Ok(EvalOutcome {
                    block: final_prob >= active_threshold,
                    reason: Reason::ModelDecision,
                    final_logit: Some(z_final),
                    final_prob: Some(final_prob),
                    details,
                });
            }

            return Ok(EvalOutcome {
                block: false,
                reason: Reason::InsufficientSignalAllow,
                final_logit: None,
                final_prob: None,
                details,
            });
        }

        let z_video = z_video.expect("checked Some above");

        let channel_entry = if let Some(entry) = valid_cache {
            details.channel_cache_hit = true;
            Some(entry)
        } else {
            details.channel_cache_hit = false;
            self.populate_channel_cache(&meta.channel_id, video_id, now, &mut details.warnings)?
        };

        let z_agg = if let Some(ref entry) = channel_entry {
            if let Some((mean_logit, count)) = entry.mean_excluding(video_id) {
                details.channel_sample_count = count;
                details.channel_mean_logit = Some(mean_logit);
                fusion.w_curr * z_video + (1.0 - fusion.w_curr) * mean_logit
            } else {
                z_video
            }
        } else {
            z_video
        };
        details.z_agg = Some(z_agg);

        // ------------------------------------------------------------------
        // Step 8: Tier-2 soft boost & thresholding.
        // ------------------------------------------------------------------
        let (soft_boost_sum, soft_boost_terms) = self
            .rules
            .compute_soft_boost(&working_scoped_text, fusion.max_soft_boost);
        details.soft_boost_sum = soft_boost_sum;
        details.soft_boost_terms = soft_boost_terms;

        let z_final = z_agg - soft_boost_sum;
        let final_prob = sigmoid(z_final);
        let block = final_prob >= active_threshold;

        Ok(EvalOutcome {
            block,
            reason: Reason::ModelDecision,
            final_logit: Some(z_final),
            final_prob: Some(final_prob),
            details,
        })
    }

    fn fetch_video_metadata_with_retry(
        &self,
        video_id: &str,
    ) -> Result<(VideoMetadata, u8), PipelineError> {
        let mut last_err: Option<ProviderError> = None;

        for attempt in 1_u8..=2 {
            match self.metadata.fetch_video_metadata(video_id) {
                Ok(meta) => match meta.validate() {
                    Ok(()) => return Ok((meta, attempt)),
                    Err(reason) => {
                        last_err = Some(ProviderError::InvalidData(reason));
                    }
                },
                Err(err) => {
                    last_err = Some(err);
                }
            }

            if attempt == 1 && self.config.metadata_retry_delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(self.config.metadata_retry_delay_ms));
            }
        }

        let err = match last_err.expect("loop executed twice") {
            ProviderError::Timeout(_) => PipelineError::MetadataTimeout {
                video_id: video_id.to_string(),
                attempts: 2,
            },
            ProviderError::InvalidData(reason) => PipelineError::MetadataInvalid {
                video_id: video_id.to_string(),
                reason,
            },
            ProviderError::NetworkOrTransient(msg) | ProviderError::NotFound(msg) => {
                PipelineError::MetadataFetchFailed {
                    video_id: video_id.to_string(),
                    attempts: 2,
                    last_error: msg,
                }
            }
        };
        Err(err)
    }

    fn fetch_and_preprocess_thumbnail(
        &self,
        video_id: &str,
        warnings: &mut Vec<String>,
    ) -> Option<crate::models::PreprocessedImage> {
        let mut raw_bytes = None;
        for attempt in 1_u8..=2 {
            match self.thumbnails.fetch_thumbnail(video_id) {
                Ok(bytes) => {
                    raw_bytes = Some(bytes);
                    break;
                }
                Err(ProviderError::NotFound(msg)) => {
                    warnings.push(format!("thumbnail missing for '{video_id}': {msg}"));
                    return None;
                }
                Err(err) => {
                    if attempt == 1 {
                        if self.config.metadata_retry_delay_ms > 0 {
                            std::thread::sleep(Duration::from_millis(
                                self.config.metadata_retry_delay_ms,
                            ));
                        }
                    } else {
                        warnings.push(format!(
                            "thumbnail fetch failed for '{video_id}' after 2 attempts: {err}"
                        ));
                    }
                }
            }
        }

        let bytes = raw_bytes?;
        match preprocess_thumbnail(&bytes, &self.manifest.preprocessing) {
            Ok(img) => Some(img),
            Err(err) => {
                warnings.push(format!("thumbnail decode failed for '{video_id}': {err}"));
                None
            }
        }
    }

    fn populate_channel_cache(
        &self,
        channel_id: &str,
        exclude_video_id: &str,
        now_secs: i64,
        warnings: &mut Vec<String>,
    ) -> Result<Option<ChannelCacheEntry>, PipelineError> {
        let fetch_limit = self.config.context_sample_count.saturating_add(1);
        let mut last_error = String::new();
        let mut recent_opt = None;

        for attempt in 1_u8..=2 {
            match self
                .metadata
                .fetch_channel_recent_videos(channel_id, fetch_limit)
            {
                Ok(list) => {
                    recent_opt = Some(list);
                    break;
                }
                Err(err) => {
                    last_error = err.to_string();
                    if attempt == 1 && self.config.metadata_retry_delay_ms > 0 {
                        std::thread::sleep(Duration::from_millis(
                            self.config.metadata_retry_delay_ms,
                        ));
                    }
                }
            }
        }

        let Some(recent) = recent_opt else {
            if self.config.abort_on_channel_list_failure {
                return Err(PipelineError::ChannelVideosFetchFailed {
                    channel_id: channel_id.to_string(),
                    attempts: 2,
                    last_error,
                });
            }
            warnings.push(format!(
                "channel recent videos fetch failed for '{channel_id}': {last_error}; continuing without channel context"
            ));
            return Ok(None);
        };

        let mut samples = Vec::with_capacity(self.config.context_sample_count);
        for item in recent {
            if samples.len() >= self.config.context_sample_count {
                break;
            }
            if item.video_id == exclude_video_id {
                continue;
            }
            if item.is_short_video(self.config.short_max_duration_sec) {
                continue;
            }
            if let Err(reason) = item.validate() {
                warnings.push(format!(
                    "skipping invalid context video '{}': {reason}",
                    item.video_id
                ));
                continue;
            }
            match self.score_context_video(&item, warnings) {
                Some(logit) => samples.push(SampledScore {
                    video_id: item.video_id,
                    logit,
                }),
                None => warnings.push(format!(
                    "skipping context video '{}' due to insufficient signal or scoring error",
                    item.video_id
                )),
            }
        }

        let entry = ChannelCacheEntry::from_samples(
            channel_id.to_string(),
            self.manifest.bundle_version.clone(),
            samples,
            now_secs,
        );
        self.write_cache_best_effort(&entry, warnings);
        Ok(Some(entry))
    }

    fn score_context_video(
        &self,
        meta: &VideoMetadata,
        warnings: &mut Vec<String>,
    ) -> Option<f32> {
        let wall_run = self.manifest.preprocessing.hashtag_wall_min_run;
        let trans_cfg = &self.manifest.translation;

        let mut working_title = clean_text(&meta.title, wall_run);
        let mut working_desc = meta.description.clone();

        if trans_cfg.translate_channel_context {
            let desc_snip = extract_first_sentences_cleaned(
                &meta.description,
                trans_cfg.translate_description_sentences,
                wall_run,
            );
            let capped_title = cap_chars(&working_title, trans_cfg.max_translate_chars);
            let capped_desc = cap_chars(&desc_snip, trans_cfg.max_translate_chars);
            let detect_in = if capped_desc.is_empty() {
                capped_title.clone()
            } else {
                format!("{capped_title}. {capped_desc}")
            };
            let detection = self.lang_detector.detect(&detect_in);
            if detection.should_translate
                && matches!(
                    detection.language,
                    DetectedLanguage::Spanish | DetectedLanguage::Italian
                )
            {
                match self
                    .translator
                    .translate_to_en(&capped_title, detection.language)
                {
                    Ok(tr_title) => {
                        working_title = tr_title.trim().to_string();
                        if !capped_desc.is_empty() {
                            match self
                                .translator
                                .translate_to_en(&capped_desc, detection.language)
                            {
                                Ok(tr_desc) => {
                                    working_desc = tr_desc.trim().to_string();
                                }
                                Err(e) => warnings.push(format!(
                                    "context video '{}' desc translation failed: {e}",
                                    meta.video_id
                                )),
                            }
                        }
                    }
                    Err(e) => warnings.push(format!(
                        "context video '{}' title translation failed: {e}",
                        meta.video_id
                    )),
                }
            }
        }

        let formatted = format_model_text(
            &working_title,
            &meta.channel_name,
            &working_desc,
            wall_run,
        );
        let tokens = match self
            .tokenizer
            .tokenize(&formatted, self.manifest.preprocessing.max_unk_ratio)
        {
            Ok(t) => t,
            Err(e) => {
                warnings.push(format!(
                    "context video '{}' tokenization failed: {e}",
                    meta.video_id
                ));
                return None;
            }
        };

        let img_opt = self.fetch_and_preprocess_thumbnail(&meta.video_id, warnings);

        let z_vis = match img_opt {
            Some(ref img) => match self.vision_model.score_thumbnail(img) {
                Ok(v) => Some(v),
                Err(e) => {
                    warnings.push(format!(
                        "context video '{}' thumbnail inference failed: {e}",
                        meta.video_id
                    ));
                    None
                }
            },
            None => None,
        };

        let z_text = if tokens.text_reliable {
            match self.text_encoder.score_text(&tokens) {
                Ok(t) => Some(t),
                Err(e) => {
                    warnings.push(format!(
                        "context video '{}' text inference failed: {e}",
                        meta.video_id
                    ));
                    None
                }
            }
        } else {
            None
        };

        let fusion = &self.manifest.fusion;
        match (z_vis, z_text) {
            (Some(v), Some(t)) => Some(fusion.w_vis * v + fusion.w_text * t + fusion.b),
            (None, Some(t)) => Some(fusion.w_text_only * t + fusion.b_text_only),
            (Some(v), None) => Some(fusion.w_vis_only * v + fusion.b_vis_only),
            (None, None) => None,
        }
    }

    fn read_cache_best_effort(
        &self,
        channel_id: &str,
        warnings: &mut Vec<String>,
    ) -> Option<ChannelCacheEntry> {
        match self.cache.get(channel_id, &self.manifest.bundle_version) {
            Ok(entry) => entry,
            Err(err) => {
                warn!(channel_id, error = %err, "cache read failed; continuing without cache");
                warnings.push(format!("cache read error: {err}"));
                None
            }
        }
    }

    fn write_cache_best_effort(&self, entry: &ChannelCacheEntry, warnings: &mut Vec<String>) {
        if let Err(err) = self.cache.put(entry) {
            warn!(channel_id = %entry.channel_id, error = %err, "cache write failed");
            warnings.push(format!("cache write error: {err}"));
        }
    }
}
