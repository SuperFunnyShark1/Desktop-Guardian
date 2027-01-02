use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use catguard_core::{
    BundleLoader, CatGuardPipeline, ChannelCacheEntry, DetectedLanguage, InMemoryScoreCache,
    LanguageDetection, LanguageDetector, LanguageDetectorConfig, LinguaLanguageDetector,
    OpusMtTranslator, PipelineError, PreprocessedImage, Reason, ScoreCache, SqliteScoreCache,
    TextEncoder, TextTranslator, ThumbnailModel, TokenizedText,
};
use ort::environment::Environment;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;
use shared::schema::unix_now_secs;
use shared::youtube::{is_valid_youtube_video_id, YoutubeEvalRecord};

use crate::youtube_fetch::{MetaLookup, YouTubeMetadataProvider, YouTubeThumbnailProvider};

const VERDICT_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const ERROR_CACHE_TTL: Duration = Duration::from_secs(15);
const MAX_VERDICT_CACHE_ENTRIES: usize = 500;
const MAX_RECENT_EVALS: usize = 25;

pub type LogCallback = Arc<dyn Fn(&str) + Send + Sync>;

enum PipelineCache {
    Sqlite(SqliteScoreCache),
    Memory(InMemoryScoreCache),
}

impl ScoreCache for PipelineCache {
    fn get(
        &self,
        channel_id: &str,
        bundle_version: &str,
    ) -> Result<Option<ChannelCacheEntry>, String> {
        match self {
            Self::Sqlite(c) => c.get(channel_id, bundle_version),
            Self::Memory(c) => c.get(channel_id, bundle_version),
        }
    }

    fn put(&self, entry: &ChannelCacheEntry) -> Result<(), String> {
        match self {
            Self::Sqlite(c) => c.put(entry),
            Self::Memory(c) => c.put(entry),
        }
    }
}

fn build_ort_session(env: &Environment, model_path: &Path) -> Result<Session, PipelineError> {
    // Full official Microsoft ONNX Runtime (v1.20+) supports IR 10 and all CPU
    // kernels, so Level3 (`All`) graph optimization is safe and fast.
    Session::builder(env)
        .map_err(|e| PipelineError::InferenceError {
            reason: format!("failed to create ORT session builder: {e}"),
        })?
        .with_optimization_level(GraphOptimizationLevel::All)
        .unwrap_or_else(|e| e.recover())
        .with_intra_threads(2)
        .unwrap_or_else(|e| e.recover())
        .commit_from_file(model_path)
        .map_err(|e| PipelineError::InferenceError {
            reason: format!("failed to load '{}': {e}", model_path.display()),
        })
}

struct ServiceOrtThumbnailModel {
    session: Mutex<Session>,
    input_name: String,
}

impl ServiceOrtThumbnailModel {
    fn from_file(
        env: &Environment,
        model_path: impl AsRef<Path>,
        input_name: impl Into<String>,
    ) -> Result<Self, PipelineError> {
        Ok(Self {
            session: Mutex::new(build_ort_session(env, model_path.as_ref())?),
            input_name: input_name.into(),
        })
    }
}

impl ThumbnailModel for ServiceOrtThumbnailModel {
    fn score_thumbnail(&self, image: &PreprocessedImage) -> Result<f32, PipelineError> {
        let tensor = Tensor::from_array((image.shape(), image.data.clone())).map_err(|e| {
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

struct ServiceOrtTextEncoder {
    session: Mutex<Session>,
    use_token_type_ids: bool,
}

impl ServiceOrtTextEncoder {
    fn from_file(
        env: &Environment,
        model_path: impl AsRef<Path>,
        use_token_type_ids: bool,
    ) -> Result<Self, PipelineError> {
        Ok(Self {
            session: Mutex::new(build_ort_session(env, model_path.as_ref())?),
            use_token_type_ids,
        })
    }
}

impl TextEncoder for ServiceOrtTextEncoder {
    fn score_text(&self, tokens: &TokenizedText) -> Result<f32, PipelineError> {
        let shape = [1_usize, tokens.input_ids.len()];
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

struct SharedLangDetector(Arc<LinguaLanguageDetector>);

impl LanguageDetector for SharedLangDetector {
    fn detect(&self, text: &str) -> LanguageDetection {
        self.0.detect(text)
    }
}

struct SharedTranslator(Arc<OpusMtTranslator>);

impl TextTranslator for SharedTranslator {
    fn translate_to_en(
        &self,
        text: &str,
        source_lang: DetectedLanguage,
    ) -> Result<String, catguard_core::TranslationError> {
        self.0.translate_to_en(text, source_lang)
    }
}

struct LivePipeline {
    _ort_env: Environment,
    pipeline: CatGuardPipeline<
        YouTubeMetadataProvider,
        YouTubeThumbnailProvider,
        ServiceOrtThumbnailModel,
        ServiceOrtTextEncoder,
        PipelineCache,
        SharedLangDetector,
        SharedTranslator,
    >,
    lang_detector: Arc<LinguaLanguageDetector>,
    translator: Arc<OpusMtTranslator>,
    meta_lookup: MetaLookup,
    bundle_version: String,
    dll_path: PathBuf,
}

enum EngineInitState {
    Disabled,
    Initializing,
    Ready(Arc<LivePipeline>),
    Failed(String),
}

#[derive(Default)]
struct YoutubeRuntimeStats {
    verdict_cache: HashMap<String, (YoutubeEvalRecord, Instant, Duration)>,
    recent_evals: VecDeque<YoutubeEvalRecord>,
    checked: u64,
    blocked: u64,
    allowed: u64,
    errors: u64,
}

#[derive(Debug, Clone)]
pub struct YoutubeGuardSnapshot {
    pub enabled: bool,
    pub ready: bool,
    pub status: String,
    pub checked: u64,
    pub blocked: u64,
    pub allowed: u64,
    pub errors: u64,
    pub recent_evals: Vec<YoutubeEvalRecord>,
}

/// Resolves the CatGuard model bundle directory containing `bundle.json` and `*.onnx`.
pub fn resolve_bundle_dir(explicit: Option<&Path>, data_dir: &Path) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return p.join("bundle.json").is_file().then(|| p.to_path_buf());
    }

    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.join("catguard_bundle"));
            candidates.push(exe_dir.join("catguard_pipeline").join("bundle"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("catguard_bundle"));
        candidates.push(cwd.join("catguard_pipeline").join("bundle"));
    }
    candidates.push(data_dir.join("catguard_bundle"));

    candidates.into_iter().find(|d| d.join("bundle.json").is_file())
}

/// Resolves the full Microsoft `onnxruntime.dll` (v1.20+), which supports both
/// ONNX IR version 10 and full CPU kernels (including `GatherND(13)` and `NchwcConv`).
///
/// Edge/EdgeWebView's built-in DLL strips `GatherND(13)` / `NchwcConv`, and
/// `C:\Windows\System32\onnxruntime.dll` (v1.17) rejects IR version 10, so neither
/// is used as an automatic fallback.
pub fn resolve_onnxruntime_dll(
    explicit: Option<&Path>,
    bundle_dir: &Path,
    data_dir: &Path,
) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return p.is_file().then(|| p.to_path_buf());
    }
    if let Ok(env_path) = std::env::var("ORT_DYLIB_PATH") {
        let p = PathBuf::from(env_path.trim());
        if p.is_file() {
            return Some(p);
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let beside = exe_dir.join("onnxruntime.dll");
            if beside.is_file() {
                return Some(beside);
            }
        }
    }

    let in_bundle = bundle_dir.join("onnxruntime.dll");
    if in_bundle.is_file() {
        return Some(in_bundle);
    }

    let in_data = data_dir.join("onnxruntime.dll");
    if in_data.is_file() {
        return Some(in_data);
    }

    None
}

fn format_reason(reason: &Reason) -> String {
    match reason {
        Reason::HardAllowlist { matched_rule } => format!("hard_allowlist ({matched_rule})"),
        Reason::AllowedLanguage { language } => format!("allowed_language ({language})"),
        Reason::UserWhitelist { channel_id } => format!("user_whitelist ({channel_id})"),
        Reason::UserBlacklist { channel_id } => format!("user_blacklist ({channel_id})"),
        Reason::InsufficientSignalAllow => "insufficient_signal_allow".to_string(),
        Reason::ModelDecision => "model_decision".to_string(),
    }
}

fn prob_to_bps(prob: Option<f32>) -> Option<u16> {
    prob.filter(|p| p.is_finite())
        .map(|p| (p.clamp(0.0, 1.0) * 10_000.0).round() as u16)
}

pub struct YoutubeGuardEngine {
    state: RwLock<EngineInitState>,
    runtime: Mutex<YoutubeRuntimeStats>,
    /// Only built when text must be classified before (or without) the live pipeline.
    fallback_lang_detector: OnceLock<LinguaLanguageDetector>,
    log_fn: LogCallback,
}

impl YoutubeGuardEngine {
    /// Spawns asynchronous initialization of `catguard_core` + ONNX Runtime so
    /// Windows SCM startup is never delayed by SHA-256 verification of the 91 MB model.
    pub fn spawn_init(
        enabled_by_flag: bool,
        bundle_override: Option<PathBuf>,
        dll_override: Option<PathBuf>,
        data_dir: PathBuf,
        log_fn: LogCallback,
    ) -> Arc<Self> {
        let initial = if enabled_by_flag {
            EngineInitState::Initializing
        } else {
            EngineInitState::Disabled
        };
        let engine = Arc::new(Self {
            state: RwLock::new(initial),
            runtime: Mutex::new(YoutubeRuntimeStats::default()),
            fallback_lang_detector: OnceLock::new(),
            log_fn,
        });

        if !enabled_by_flag {
            return engine;
        }

        let eng_bg = Arc::clone(&engine);
        let _ = thread::Builder::new()
            .name("catguard-init".to_string())
            .spawn(move || {
                match Self::init_live(bundle_override.as_deref(), dll_override.as_deref(), &data_dir, &eng_bg.log_fn) {
                    Ok(live) => {
                        let msg = format!(
                            "[youtube-ai] Ready (bundle v{}, dll='{}')",
                            live.bundle_version,
                            live.dll_path.display()
                        );
                        (eng_bg.log_fn)(&msg);
                        if let Ok(mut guard) = eng_bg.state.write() {
                            *guard = EngineInitState::Ready(Arc::new(live));
                        }
                    }
                    Err(err) => {
                        (eng_bg.log_fn)(&format!("[youtube-ai] Initialization failed: {err}"));
                        if let Ok(mut guard) = eng_bg.state.write() {
                            *guard = EngineInitState::Failed(err);
                        }
                    }
                }
            });

        engine
    }

    fn init_live(
        bundle_override: Option<&Path>,
        dll_override: Option<&Path>,
        data_dir: &Path,
        log_fn: &LogCallback,
    ) -> Result<LivePipeline, String> {
        let bundle_dir = resolve_bundle_dir(bundle_override, data_dir).ok_or_else(|| {
            "CatGuard bundle directory not found (expected bundle.json in catguard_bundle or catguard_pipeline\\bundle)".to_string()
        })?;
        let dll_path = resolve_onnxruntime_dll(dll_override, &bundle_dir, data_dir).ok_or_else(|| {
            "full onnxruntime.dll (v1.20+) not found; run install.bat or place onnxruntime.dll beside guard-service.exe or inside catguard_bundle".to_string()
        })?;

        log_fn(&format!(
            "[youtube-ai] Loading bundle '{}' with '{}'...",
            bundle_dir.display(),
            dll_path.display()
        ));

        let loaded = BundleLoader::load(&bundle_dir)
            .map_err(|e| format!("bundle load error [{}]: {e}", e.code()))?;
        let bundle_version = loaded.manifest.bundle_version.clone();

        let ort_env = ort::init_from(&dll_path)
            .map_err(|e| format!("ort::init_from('{}') failed: {e}", dll_path.display()))?
            .build()
            .map_err(|e| format!("ort environment build failed: {e}"))?;

        let vision_model = ServiceOrtThumbnailModel::from_file(
            &ort_env,
            bundle_dir.join("thumbnail_cnn.onnx"),
            "pixel_values",
        )
        .map_err(|e| format!("thumbnail_cnn.onnx load failed: {e}"))?;

        let text_encoder = ServiceOrtTextEncoder::from_file(
            &ort_env,
            bundle_dir.join("text_encoder.onnx"),
            true,
        )
        .map_err(|e| format!("text_encoder.onnx load failed: {e}"))?;

        let cache_path = data_dir.join("catguard_cache.sqlite");
        let cache = match SqliteScoreCache::open(&cache_path) {
            Ok(c) => PipelineCache::Sqlite(c),
            Err(e) => {
                log_fn(&format!(
                    "[youtube-ai] SQLite cache open failed ({e}); falling back to in-memory cache."
                ));
                PipelineCache::Memory(InMemoryScoreCache::new())
            }
        };

        let meta_lookup: MetaLookup = Arc::new(Mutex::new(HashMap::new()));
        let metadata_provider = YouTubeMetadataProvider::new(Arc::clone(&meta_lookup));
        let thumbnail_provider = YouTubeThumbnailProvider;

        let trans_cfg = loaded.manifest.translation.clone();
        let lang_detector = Arc::new(LinguaLanguageDetector::new(LanguageDetectorConfig::from(
            &trans_cfg,
        )));
        let models_root = bundle_dir.join(&trans_cfg.models_dir);
        let translator = Arc::new(OpusMtTranslator::new(
            ort_env.clone(),
            models_root,
            trans_cfg,
        ));

        let pipeline = CatGuardPipeline::from_bundle(
            loaded,
            metadata_provider,
            thumbnail_provider,
            vision_model,
            text_encoder,
            cache,
        )
        .with_translation(
            SharedLangDetector(Arc::clone(&lang_detector)),
            SharedTranslator(Arc::clone(&translator)),
        );

        Ok(LivePipeline {
            _ort_env: ort_env,
            pipeline,
            lang_detector,
            translator,
            meta_lookup,
            bundle_version,
            dll_path,
        })
    }

    pub fn evaluate(&self, video_id: &str) -> YoutubeEvalRecord {
        let now_ts = unix_now_secs();
        if !is_valid_youtube_video_id(video_id) {
            return YoutubeEvalRecord {
                video_id: video_id.to_string(),
                block: false,
                reason: "invalid_video_id".to_string(),
                detected_language: None,
                final_prob_bps: None,
                title: None,
                channel_name: None,
                channel_id: None,
                cached: false,
                error_code: None,
                error_message: Some("invalid 11-character YouTube video ID".to_string()),
                evaluated_at: now_ts,
            };
        }

        // Fast cache check (verdicts cached 10 min, errors 15 s).
        if let Ok(rt) = self.runtime.lock() {
            if let Some((rec, cached_at, ttl)) = rt.verdict_cache.get(video_id) {
                if cached_at.elapsed() < *ttl {
                    let mut hit = rec.clone();
                    hit.cached = true;
                    return hit;
                }
            }
        }

        // Acquire LivePipeline handle without holding any lock during network/ONNX inference.
        let live_res = match self.state.read() {
            Ok(guard) => match &*guard {
                EngineInitState::Ready(live) => Ok(Arc::clone(live)),
                EngineInitState::Initializing => Err("AI engine still initializing".to_string()),
                EngineInitState::Disabled => Err("AI engine disabled by startup flag".to_string()),
                EngineInitState::Failed(msg) => Err(format!("AI engine unavailable: {msg}")),
            },
            Err(_) => Err("AI engine state lock poisoned".to_string()),
        };

        let live = match live_res {
            Ok(l) => l,
            Err(msg) => {
                return YoutubeEvalRecord {
                    video_id: video_id.to_string(),
                    block: false,
                    reason: "engine_not_ready".to_string(),
                    detected_language: None,
                    final_prob_bps: None,
                    title: None,
                    channel_name: None,
                    channel_id: None,
                    cached: false,
                    error_code: None,
                    error_message: Some(msg),
                    evaluated_at: now_ts,
                };
            }
        };

        let (record, ttl, is_err) = match live.pipeline.evaluate_with_debug(video_id) {
            Ok(outcome) => {
                let (title, channel_name) = live
                    .meta_lookup
                    .lock()
                    .ok()
                    .and_then(|m| m.get(video_id).cloned())
                    .map(|(t, c)| (Some(t), Some(c)))
                    .unwrap_or((None, None));
                let rec = YoutubeEvalRecord {
                    video_id: video_id.to_string(),
                    block: outcome.block,
                    reason: format_reason(&outcome.reason),
                    detected_language: outcome.details.detected_language.clone(),
                    final_prob_bps: prob_to_bps(outcome.final_prob),
                    title,
                    channel_name,
                    channel_id: outcome.details.channel_id,
                    cached: false,
                    error_code: None,
                    error_message: None,
                    evaluated_at: now_ts,
                };
                let verdict_str = if rec.block { "UNPRODUCTIVE" } else { "ALLOW" };
                let prob_str = rec
                    .prob_percent()
                    .map(|p| format!("{p:.1}%"))
                    .unwrap_or_else(|| "n/a".to_string());
                let title_str = rec.title.as_deref().unwrap_or("<unknown>");
                let lang_str = outcome
                    .details
                    .detected_language
                    .as_deref()
                    .unwrap_or("unknown");
                let tr_note = if outcome.details.was_translated {
                    format!(
                        ", translated_title={:?}",
                        outcome.details.translated_title.as_deref().unwrap_or("")
                    )
                } else if let Some(err) = &outcome.details.translation_error {
                    format!(", translation_error=\"{err}\"")
                } else {
                    String::new()
                };
                (self.log_fn)(&format!(
                    "[youtube-ai] {verdict_str} {video_id} (p={prob_str}, lang={lang_str}, reason={}{tr_note}) title=\"{title_str}\"",
                    rec.reason
                ));
                (rec, VERDICT_CACHE_TTL, false)
            }
            Err(err) => {
                let rec = YoutubeEvalRecord {
                    video_id: video_id.to_string(),
                    block: false,
                    reason: "error_fail_safe_allow".to_string(),
                    detected_language: None,
                    final_prob_bps: None,
                    title: None,
                    channel_name: None,
                    channel_id: None,
                    cached: false,
                    error_code: Some(u32::from(err.code())),
                    error_message: Some(err.to_string()),
                    evaluated_at: now_ts,
                };
                (self.log_fn)(&format!(
                    "[youtube-ai] ERROR [{}] evaluating {video_id}: {err}",
                    err.code()
                ));
                (rec, ERROR_CACHE_TTL, true)
            }
        };

        if let Ok(mut rt) = self.runtime.lock() {
            rt.checked += 1;
            if is_err {
                rt.errors += 1;
            } else if record.block {
                rt.blocked += 1;
            } else {
                rt.allowed += 1;
            }
            if rt.verdict_cache.len() >= MAX_VERDICT_CACHE_ENTRIES {
                let now = Instant::now();
                rt.verdict_cache
                    .retain(|_, (_, ts, ttl)| now.duration_since(*ts) < *ttl);
                if rt.verdict_cache.len() >= MAX_VERDICT_CACHE_ENTRIES {
                    rt.verdict_cache.clear();
                }
            }
            rt.verdict_cache
                .insert(video_id.to_string(), (record.clone(), Instant::now(), ttl));
            rt.recent_evals.push_front(record.clone());
            while rt.recent_evals.len() > MAX_RECENT_EVALS {
                rt.recent_evals.pop_back();
            }
        }

        record
    }

    pub fn detect_language_text(&self, text: &str) -> LanguageDetection {
        if let Ok(guard) = self.state.read() {
            if let EngineInitState::Ready(live) = &*guard {
                return live.lang_detector.detect(text);
            }
        }
        self.fallback_lang_detector
            .get_or_init(LinguaLanguageDetector::with_defaults)
            .detect(text)
    }

    pub fn is_opus_mt_available(&self) -> bool {
        if let Ok(guard) = self.state.read() {
            if let EngineInitState::Ready(live) = &*guard {
                return live.translator.models_root().join("it_en").join("opus_config.json").is_file();
            }
        }
        false
    }

    /// Lazily translates an Italian sentence to English using the already-bundled
    /// `Opus-MT` `it_en` model inside `guard-service.exe` (zero model duplication).
    pub fn translate_it_to_en(&self, text: &str) -> Result<String, String> {
        let translator = match self.state.read() {
            Ok(guard) => match &*guard {
                EngineInitState::Ready(live) => Arc::clone(&live.translator),
                _ => return Err("Opus-MT engine not ready".to_string()),
            },
            Err(_) => return Err("engine state lock poisoned".to_string()),
        };
        translator
            .translate_to_en(text, DetectedLanguage::Italian)
            .map_err(|e| e.to_string())
    }

    pub fn cached_eval(&self, video_id: &str) -> Option<YoutubeEvalRecord> {
        let rt = self.runtime.lock().ok()?;
        let (rec, cached_at, ttl) = rt.verdict_cache.get(video_id)?;
        (cached_at.elapsed() < *ttl).then(|| {
            let mut hit = rec.clone();
            hit.cached = true;
            hit
        })
    }

    pub fn snapshot(&self, config_enabled: bool) -> YoutubeGuardSnapshot {
        let (ready, status) = match self.state.read() {
            Ok(guard) => match &*guard {
                EngineInitState::Disabled => (false, "disabled (--no-youtube-guard)".to_string()),
                EngineInitState::Initializing => (false, "initializing...".to_string()),
                EngineInitState::Ready(live) => (
                    true,
                    if config_enabled {
                        format!("ready (bundle v{})", live.bundle_version)
                    } else {
                        format!("paused by toggle (bundle v{})", live.bundle_version)
                    },
                ),
                EngineInitState::Failed(msg) => (false, format!("error: {msg}")),
            },
            Err(_) => (false, "error: state lock poisoned".to_string()),
        };

        let (checked, blocked, allowed, errors, recent_evals) = match self.runtime.lock() {
            Ok(rt) => (
                rt.checked,
                rt.blocked,
                rt.allowed,
                rt.errors,
                rt.recent_evals.iter().cloned().collect(),
            ),
            Err(_) => (0, 0, 0, 0, Vec::new()),
        };

        YoutubeGuardSnapshot {
            enabled: config_enabled,
            ready,
            status,
            checked,
            blocked,
            allowed,
            errors,
            recent_evals,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catguard_core::{MetadataProvider, ProviderError, ThumbnailProvider, VideoMetadata};

    struct MockMeta(VideoMetadata);
    impl MetadataProvider for MockMeta {
        fn fetch_video_metadata(&self, _video_id: &str) -> Result<VideoMetadata, ProviderError> {
            Ok(self.0.clone())
        }
        fn fetch_channel_recent_videos(
            &self,
            _channel_id: &str,
            _limit: usize,
        ) -> Result<Vec<VideoMetadata>, ProviderError> {
            Ok(Vec::new())
        }
    }

    struct NoThumb;
    impl ThumbnailProvider for NoThumb {
        fn fetch_thumbnail(&self, _video_id: &str) -> Result<Vec<u8>, ProviderError> {
            Err(ProviderError::NotFound("test".to_string()))
        }
    }

    #[test]
    fn prob_to_bps_clamps_and_rounds() {
        assert_eq!(prob_to_bps(Some(0.67)), Some(6700));
        assert_eq!(prob_to_bps(Some(1.2)), Some(10000));
        assert_eq!(prob_to_bps(Some(-0.1)), Some(0));
        assert_eq!(prob_to_bps(Some(f32::NAN)), None);
        assert_eq!(prob_to_bps(None), None);
    }

    #[test]
    #[ignore = "loads real 91MB ONNX models from catguard_pipeline/bundle with full Microsoft onnxruntime.dll v1.20.1"]
    fn loads_real_onnx_bundle_and_scores_mock_video() {
        let bundle_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../catguard_pipeline/bundle");
        assert!(bundle_dir.join("bundle.json").is_file(), "missing bundle.json");

        let dll_path = resolve_onnxruntime_dll(None, &bundle_dir, &bundle_dir)
            .expect("expected full onnxruntime.dll v1.20+ in catguard_pipeline/bundle");
        println!("Using DLL: {}", dll_path.display());

        let loaded = BundleLoader::load(&bundle_dir).expect("BundleLoader::load failed");
        let env = ort::init_from(&dll_path)
            .expect("ort::init_from failed")
            .build()
            .expect("ort build failed");
        let vis = ServiceOrtThumbnailModel::from_file(
            &env,
            bundle_dir.join("thumbnail_cnn.onnx"),
            "pixel_values",
        )
        .expect("thumbnail_cnn.onnx failed to load");
        let dummy_img = PreprocessedImage {
            data: vec![0.0_f32; 3 * 224 * 224],
            layout: catguard_core::ImageLayout::Nchw,
            size: 224,
            orig_width: 224,
            orig_height: 224,
            resized_width: 224,
            resized_height: 224,
            pad_top: 0,
            pad_bottom: 0,
            pad_left: 0,
            pad_right: 0,
        };
        let z_vis_direct = vis
            .score_thumbnail(&dummy_img)
            .expect("thumbnail_cnn.onnx direct inference failed");
        println!("Direct thumbnail_cnn.onnx z_vis={z_vis_direct}");
        assert!(z_vis_direct.is_finite());

        let txt = ServiceOrtTextEncoder::from_file(&env, bundle_dir.join("text_encoder.onnx"), true)
            .expect("text_encoder.onnx failed to load");

        let sample = VideoMetadata {
            video_id: "aircAruvnKk".to_string(),
            channel_id: "UCYO_jab_esuFRV4b17AJtAw".to_string(),
            channel_name: "3Blue1Brown".to_string(),
            title: "But what is a neural network? Linear algebra explained".to_string(),
            description: "Introduction to deep learning and calculus.".to_string(),
            duration_sec: Some(1153),
            is_short: Some(false),
        };
        let pipeline = CatGuardPipeline::from_bundle(
            loaded,
            MockMeta(sample),
            NoThumb,
            vis,
            txt,
            InMemoryScoreCache::new(),
        );
        let outcome = pipeline
            .evaluate_with_debug("aircAruvnKk")
            .expect("real ONNX inference failed");
        println!(
            "Educational video outcome: block={}, reason={:?}, z_text={:?}, prob={:?}",
            outcome.block, outcome.reason, outcome.details.z_text, outcome.final_prob
        );
        assert!(outcome.details.z_text.is_some_and(f32::is_finite));
        assert!(outcome.final_prob.is_some_and(f32::is_finite));

        // Second check: obviously unproductive title
        let loaded2 = BundleLoader::load(&bundle_dir).unwrap();
        let vis2 = ServiceOrtThumbnailModel::from_file(
            &env,
            bundle_dir.join("thumbnail_cnn.onnx"),
            "pixel_values",
        )
        .unwrap();
        let txt2 = ServiceOrtTextEncoder::from_file(&env, bundle_dir.join("text_encoder.onnx"), true)
            .unwrap();
        let prank = VideoMetadata {
            video_id: "zzzzzzzzzzz".to_string(),
            channel_id: "UC_FUNNY".to_string(),
            channel_name: "PrankBros".to_string(),
            title: "24 HOURS IN A LAMBORGHINI PRANK CHALLENGE GONE WRONG!!".to_string(),
            description: "Subscribe and smash that like button!".to_string(),
            duration_sec: Some(900),
            is_short: Some(false),
        };
        let pipeline2 = CatGuardPipeline::from_bundle(
            loaded2,
            MockMeta(prank),
            NoThumb,
            vis2,
            txt2,
            InMemoryScoreCache::new(),
        );
        let outcome2 = pipeline2
            .evaluate_with_debug("zzzzzzzzzzz")
            .expect("real ONNX inference failed for prank sample");
        println!(
            "Unproductive sample outcome: block={}, reason={:?}, z_text={:?}, prob={:?}",
            outcome2.block, outcome2.reason, outcome2.details.z_text, outcome2.final_prob
        );
        assert!(outcome2.details.z_text.is_some_and(f32::is_finite));
        assert!(outcome2.final_prob.is_some_and(f32::is_finite));

        // Third check: Spanish video through real LinguaLanguageDetector + OpusMtTranslator
        let loaded3 = BundleLoader::load(&bundle_dir).unwrap();
        let trans_cfg3 = loaded3.manifest.translation.clone();
        assert!(trans_cfg3.enabled, "production bundle should enable translation");
        let vis3 = ServiceOrtThumbnailModel::from_file(
            &env,
            bundle_dir.join("thumbnail_cnn.onnx"),
            "pixel_values",
        )
        .unwrap();
        let txt3 = ServiceOrtTextEncoder::from_file(&env, bundle_dir.join("text_encoder.onnx"), true)
            .unwrap();
        let detector3 = LinguaLanguageDetector::new(LanguageDetectorConfig::from(&trans_cfg3));
        let translator3 = OpusMtTranslator::new(
            env.clone(),
            bundle_dir.join(&trans_cfg3.models_dir),
            trans_cfg3,
        );
        let es_video = VideoMetadata {
            video_id: "esdemo00001".to_string(),
            channel_id: "UC_ES".to_string(),
            channel_name: "CanalGamingES".to_string(),
            title: "24 HORAS EN UNA MANSION ABANDONADA!! SALE MAL".to_string(),
            description: "Broma epica con mis amigos y retos locos.".to_string(),
            duration_sec: Some(900),
            is_short: Some(false),
        };
        let pipeline3 = CatGuardPipeline::from_bundle(
            loaded3,
            MockMeta(es_video),
            NoThumb,
            vis3,
            txt3,
            InMemoryScoreCache::new(),
        )
        .with_translation(detector3, translator3);
        let outcome3 = pipeline3
            .evaluate_with_debug("esdemo00001")
            .expect("Spanish real ONNX + translation failed");
        println!(
            "Spanish video outcome: lang={:?}, translated={}, tr_title={:?}, block={}, prob={:?}",
            outcome3.details.detected_language,
            outcome3.details.was_translated,
            outcome3.details.translated_title,
            outcome3.block,
            outcome3.final_prob
        );
        assert_eq!(outcome3.details.detected_language.as_deref(), Some("es"));
        assert!(outcome3.details.was_translated);
        assert!(outcome3.details.translated_title.is_some());
        assert!(outcome3.details.z_text.is_some_and(f32::is_finite));
        assert!(
            outcome3
                .details
                .cleaned_text
                .as_deref()
                .unwrap_or("")
                .contains("CanalGamingES"),
            "channel_name must be preserved verbatim"
        );
    }
}
