use std::path::PathBuf;
use std::process::ExitCode;
#[cfg(feature = "opus-mt")]
use std::time::Instant;

use catguard_core::backends::{MockTextEncoder, MockThumbnailModel};
use catguard_core::bundle::{BundleLoader, compute_file_sha256};
use catguard_core::cache::InMemoryScoreCache;
#[cfg(feature = "sqlite-cache")]
use catguard_core::cache::SqliteScoreCache;
use catguard_core::error::{CODE_ALLOW, CODE_BLOCK, PipelineError, ProviderError};
#[cfg(feature = "lingua-detect")]
use catguard_core::lang_detect::{LanguageDetectorConfig, LinguaLanguageDetector};
use catguard_core::models::{PipelineConfig, VideoMetadata};
#[cfg(feature = "opus-mt")]
use catguard_core::models::TranslationConfig;
#[cfg(feature = "opus-mt")]
use catguard_core::opus_mt::OpusMtTranslator;
use catguard_core::override_log::{OverrideEntry, OverrideLogger};
use catguard_core::pipeline::CatGuardPipeline;
use catguard_core::preprocess::extract_first_sentences_cleaned;
use catguard_core::rules::{ChannelOverride, RuleSet};
#[cfg(feature = "opus-mt")]
use catguard_core::traits::DetectedLanguage;
#[cfg(feature = "lingua-detect")]
use catguard_core::traits::LanguageDetector;
#[cfg(feature = "opus-mt")]
use catguard_core::traits::TextTranslator;
use catguard_core::traits::{MetadataProvider, ScoreCache, ThumbnailProvider};
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "catguard_cli", about = "Local CLI for testing and verifying catguard_core bundles")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Evaluate a single video using the mock backend and print verdict (exit 0=allow, 1=block, 2=1xxx, 3=2xxx).
    Eval {
        /// Path to bundle directory containing bundle.json, rules.toml, tokenizer.json.
        #[arg(long, default_value = "bundle")]
        bundle: PathBuf,
        #[arg(long)]
        video_id: String,
        #[arg(long, default_value = "UC_DEMO")]
        channel_id: String,
        #[arg(long, default_value = "Demo Channel")]
        channel_name: String,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        description: String,
        /// Optional path to a thumbnail JPEG/WebP file.
        #[arg(long)]
        thumbnail: Option<PathBuf>,
        /// Optional SQLite cache file path. If omitted, uses an in-memory cache.
        #[arg(long)]
        cache_db: Option<PathBuf>,
        /// Optional fixed mock vision logit (higher = more unproductive).
        #[arg(long)]
        mock_vis_logit: Option<f32>,
        /// Optional fixed mock text logit (higher = more unproductive).
        #[arg(long)]
        mock_text_logit: Option<f32>,
        /// Print full JSON debug details.
        #[arg(long)]
        debug: bool,
    },

    /// Validate bundle.json, SHA-256 checksums, rules.toml, and tokenizer.json.
    CheckBundle {
        #[arg(long, default_value = "bundle")]
        bundle: PathBuf,
        /// Print computed SHA-256 hashes for rules.toml and tokenizer.json.
        #[arg(long)]
        print_hashes: bool,
    },

    /// Test Tier-1 allowlist, manual channel overrides, and Tier-2 soft boosts against rules.toml.
    TestRules {
        #[arg(long, default_value = "bundle/rules.toml")]
        rules: PathBuf,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long, default_value = "")]
        channel_id: String,
        #[arg(long, default_value_t = 2)]
        allowlist_sentences: usize,
        #[arg(long, default_value_t = 3)]
        hashtag_wall_min_run: usize,
        #[arg(long, default_value_t = 2.0)]
        max_soft_boost: f32,
    },

    /// Append a manual override / mistake record to a JSONL file.
    Override {
        #[arg(long, default_value = "overrides.jsonl")]
        log: PathBuf,
        #[arg(long)]
        video_id: String,
        #[arg(long)]
        channel_id: Option<String>,
        #[arg(long, action = clap::ArgAction::Set)]
        predicted_block: bool,
        #[arg(long, action = clap::ArgAction::Set)]
        user_block: bool,
        #[arg(long)]
        bundle_version: Option<String>,
        #[arg(long)]
        note: Option<String>,
    },

    /// Detect language (en / es / it) using LinguaLanguageDetector (requires --features lingua-detect).
    DetectLang {
        #[arg(long)]
        text: String,
        #[arg(long, default_value_t = false)]
        low_accuracy: bool,
    },

    /// Translate Spanish or Italian text to English using bundled Opus-MT models (requires --features opus-mt).
    Translate {
        /// Source language: `es` or `it`.
        #[arg(long)]
        lang: String,
        #[arg(long)]
        text: String,
        #[arg(long, default_value = "bundle")]
        bundle: PathBuf,
        /// Optional path to full Microsoft onnxruntime.dll (v1.20+).
        #[arg(long)]
        onnxruntime_dll: Option<PathBuf>,
        #[arg(long, default_value_t = 2)]
        intra_op_threads: usize,
    },
}

struct CliMetadataProvider {
    video: VideoMetadata,
}

impl MetadataProvider for CliMetadataProvider {
    fn fetch_video_metadata(&self, video_id: &str) -> Result<VideoMetadata, ProviderError> {
        if video_id == self.video.video_id {
            Ok(self.video.clone())
        } else {
            Err(ProviderError::NotFound(format!("video '{video_id}' not found")))
        }
    }

    fn fetch_channel_recent_videos(
        &self,
        _channel_id: &str,
        _limit: usize,
    ) -> Result<Vec<VideoMetadata>, ProviderError> {
        Ok(Vec::new())
    }
}

struct CliThumbnailProvider {
    bytes: Option<Vec<u8>>,
}

impl ThumbnailProvider for CliThumbnailProvider {
    fn fetch_thumbnail(&self, _video_id: &str) -> Result<Vec<u8>, ProviderError> {
        match &self.bytes {
            Some(data) => Ok(data.clone()),
            None => Err(ProviderError::NotFound("no thumbnail provided via --thumbnail".to_string())),
        }
    }
}

enum CliCache {
    Memory(InMemoryScoreCache),
    #[cfg(feature = "sqlite-cache")]
    Sqlite(SqliteScoreCache),
}

impl ScoreCache for CliCache {
    fn get(
        &self,
        channel_id: &str,
        bundle_version: &str,
    ) -> Result<Option<catguard_core::ChannelCacheEntry>, String> {
        match self {
            Self::Memory(c) => c.get(channel_id, bundle_version),
            #[cfg(feature = "sqlite-cache")]
            Self::Sqlite(c) => c.get(channel_id, bundle_version),
        }
    }

    fn put(&self, entry: &catguard_core::ChannelCacheEntry) -> Result<(), String> {
        match self {
            Self::Memory(c) => c.put(entry),
            #[cfg(feature = "sqlite-cache")]
            Self::Sqlite(c) => c.put(entry),
        }
    }
}

fn exit_for_pipeline_error(err: &PipelineError) -> ExitCode {
    let code = err.code();
    eprintln!("ERROR [{code}]: {err}");
    if code < 2000 {
        ExitCode::from(2)
    } else {
        ExitCode::from(3)
    }
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Eval {
            bundle,
            video_id,
            channel_id,
            channel_name,
            title,
            description,
            thumbnail,
            cache_db,
            mock_vis_logit,
            mock_text_logit,
            debug,
        } => {
            let loaded = match BundleLoader::load(&bundle) {
                Ok(b) => b,
                Err(e) => return exit_for_pipeline_error(&e),
            };

            let thumb_bytes = match thumbnail {
                Some(path) => match std::fs::read(&path) {
                    Ok(bytes) => Some(bytes),
                    Err(e) => {
                        eprintln!("ERROR: failed to read thumbnail '{}': {e}", path.display());
                        return ExitCode::from(3);
                    }
                },
                None => None,
            };

            let cache = match cache_db {
                Some(db_path) => {
                    #[cfg(feature = "sqlite-cache")]
                    {
                        match SqliteScoreCache::open(&db_path) {
                            Ok(c) => CliCache::Sqlite(c),
                            Err(e) => {
                                eprintln!("WARNING: failed to open sqlite cache ({e}); falling back to memory cache");
                                CliCache::Memory(InMemoryScoreCache::new())
                            }
                        }
                    }
                    #[cfg(not(feature = "sqlite-cache"))]
                    {
                        eprintln!(
                            "WARNING: sqlite-cache feature not enabled; ignoring '{}' and using in-memory cache",
                            db_path.display()
                        );
                        CliCache::Memory(InMemoryScoreCache::new())
                    }
                }
                None => CliCache::Memory(InMemoryScoreCache::new()),
            };

            let vis_model = match mock_vis_logit {
                Some(z) => MockThumbnailModel::fixed(z),
                None => MockThumbnailModel::deterministic(),
            };
            let text_model = match mock_text_logit {
                Some(z) => MockTextEncoder::fixed(z),
                None => MockTextEncoder::deterministic(),
            };

            let video = VideoMetadata {
                video_id: video_id.clone(),
                channel_id,
                channel_name,
                title,
                description,
                duration_sec: None,
                is_short: Some(false),
            };

            let config = PipelineConfig::from(&loaded.manifest.runtime);
            let trans_cfg = loaded.manifest.translation.clone();

            #[cfg(all(feature = "lingua-detect", feature = "opus-mt"))]
            let outcome_res = {
                let detector = LinguaLanguageDetector::new(LanguageDetectorConfig::from(&trans_cfg));
                let dll_path = bundle.join("onnxruntime.dll");
                let ort_init = if dll_path.is_file() {
                    ort::init_from(&dll_path)
                } else {
                    ort::init_from("onnxruntime.dll")
                };
                match ort_init
                    .map_err(|e| e.to_string())
                    .and_then(|b| b.build().map_err(|e| e.to_string()))
                {
                    Ok(env) => {
                        let translator = OpusMtTranslator::new(
                            env,
                            bundle.join(&trans_cfg.models_dir),
                            trans_cfg,
                        );
                        CatGuardPipeline::from_bundle(
                            loaded,
                            CliMetadataProvider { video },
                            CliThumbnailProvider { bytes: thumb_bytes },
                            vis_model,
                            text_model,
                            cache,
                        )
                        .with_config(config)
                        .with_translation(detector, translator)
                        .evaluate_with_debug(&video_id)
                    }
                    Err(e) => {
                        eprintln!("WARNING: ORT init failed ({e}); running eval without translation");
                        CatGuardPipeline::from_bundle(
                            loaded,
                            CliMetadataProvider { video },
                            CliThumbnailProvider { bytes: thumb_bytes },
                            vis_model,
                            text_model,
                            cache,
                        )
                        .with_config(config)
                        .with_language_detector(detector)
                        .evaluate_with_debug(&video_id)
                    }
                }
            };

            #[cfg(all(feature = "lingua-detect", not(feature = "opus-mt")))]
            let outcome_res = {
                let detector = LinguaLanguageDetector::new(LanguageDetectorConfig::from(&trans_cfg));
                CatGuardPipeline::from_bundle(
                    loaded,
                    CliMetadataProvider { video },
                    CliThumbnailProvider { bytes: thumb_bytes },
                    vis_model,
                    text_model,
                    cache,
                )
                .with_config(config)
                .with_language_detector(detector)
                .evaluate_with_debug(&video_id)
            };

            #[cfg(not(feature = "lingua-detect"))]
            let outcome_res = {
                let _ = trans_cfg;
                CatGuardPipeline::from_bundle(
                    loaded,
                    CliMetadataProvider { video },
                    CliThumbnailProvider { bytes: thumb_bytes },
                    vis_model,
                    text_model,
                    cache,
                )
                .with_config(config)
                .evaluate_with_debug(&video_id)
            };

            match outcome_res {
                Ok(outcome) => {
                    if debug {
                        match serde_json::to_string_pretty(&outcome) {
                            Ok(json) => println!("{json}"),
                            Err(e) => eprintln!("ERROR: failed to serialize debug outcome: {e}"),
                        }
                    } else if outcome.block {
                        println!("BLOCK ({CODE_BLOCK})");
                    } else {
                        println!("ALLOW ({CODE_ALLOW})");
                    }
                    if outcome.block {
                        ExitCode::from(CODE_BLOCK as u8)
                    } else {
                        ExitCode::from(CODE_ALLOW as u8)
                    }
                }
                Err(e) => exit_for_pipeline_error(&e),
            }
        }

        Commands::CheckBundle {
            bundle,
            print_hashes,
        } => {
            if print_hashes {
                for name in ["rules.toml", "tokenizer.json"] {
                    let p = bundle.join(name);
                    if p.exists() {
                        match compute_file_sha256(&p) {
                            Ok(h) => println!("{name}: {h}"),
                            Err(e) => return exit_for_pipeline_error(&e),
                        }
                    }
                }
            }

            match BundleLoader::load(&bundle) {
                Ok(loaded) => {
                    let (phrases, prefixes, fuzzy, soft, allow_ch, block_ch) =
                        loaded.rules.rule_counts();
                    let out = serde_json::json!({
                        "status": "ok",
                        "bundle_version": loaded.manifest.bundle_version,
                        "positive_class": loaded.manifest.positive_class,
                        "verify_checksums": loaded.manifest.verify_checksums,
                        "files_verified": loaded.manifest.files.len(),
                        "max_seq_len": loaded.manifest.preprocessing.max_seq_len,
                        "image_size": loaded.manifest.preprocessing.image_size,
                        "resize_mode": loaded.manifest.preprocessing.resize_mode,
                        "image_layout": loaded.manifest.preprocessing.image_layout,
                        "decision_threshold": loaded.manifest.fusion.decision_threshold,
                        "rules": {
                            "tier1_phrases": phrases,
                            "tier1_prefixes": prefixes,
                            "tier1_fuzzy_words": fuzzy,
                            "tier2_soft_boost": soft,
                            "always_allow_channels": allow_ch,
                            "always_block_channels": block_ch,
                        }
                    });
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&out).expect("valid json")
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => exit_for_pipeline_error(&e),
            }
        }

        Commands::TestRules {
            rules,
            title,
            description,
            channel_id,
            allowlist_sentences,
            hashtag_wall_min_run,
            max_soft_boost,
        } => {
            let ruleset = match RuleSet::from_file(&rules) {
                Ok(r) => r,
                Err(e) => return exit_for_pipeline_error(&e),
            };
            let desc_scope = extract_first_sentences_cleaned(
                &description,
                allowlist_sentences,
                hashtag_wall_min_run,
            );
            let scoped_text = if desc_scope.is_empty() {
                title.clone()
            } else {
                format!("{title} {desc_scope}")
            };

            let tier1 = ruleset.check_tier1_allowlist(&scoped_text);
            let channel_override = if channel_id.trim().is_empty() {
                None
            } else {
                ruleset.check_channel_override(&channel_id).map(|ov| match ov {
                    ChannelOverride::Whitelist => "whitelist",
                    ChannelOverride::Blacklist => "blacklist",
                })
            };
            let (soft_boost_sum, soft_boost_terms) =
                ruleset.compute_soft_boost(&scoped_text, max_soft_boost);

            let out = serde_json::json!({
                "scoped_text": scoped_text,
                "tier1_match": tier1.as_ref().map(|m| serde_json::json!({
                    "kind": m.kind,
                    "rule": m.rule,
                    "matched_text": m.matched_text,
                })),
                "channel_override": channel_override,
                "soft_boost_sum": soft_boost_sum,
                "soft_boost_terms": soft_boost_terms,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&out).expect("valid json")
            );
            ExitCode::SUCCESS
        }

        Commands::Override {
            log,
            video_id,
            channel_id,
            predicted_block,
            user_block,
            bundle_version,
            note,
        } => {
            let logger = OverrideLogger::new(&log);
            let entry = OverrideEntry::new(
                video_id,
                channel_id,
                predicted_block,
                user_block,
                bundle_version,
                note,
            );
            match logger.append(&entry) {
                Ok(()) => {
                    println!("Appended override entry to {}", log.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    ExitCode::from(3)
                }
            }
        }

        Commands::DetectLang { text, low_accuracy } => {
            #[cfg(feature = "lingua-detect")]
            {
                let cfg = LanguageDetectorConfig {
                    low_accuracy_mode: low_accuracy,
                    ..Default::default()
                };
                let det = LinguaLanguageDetector::new(cfg).detect(&text);
                let out = serde_json::json!({
                    "language": det.language.as_code(),
                    "confidence": det.confidence,
                    "english_confidence": det.english_confidence,
                    "should_translate": det.should_translate,
                });
                println!("{}", serde_json::to_string_pretty(&out).expect("valid json"));
                ExitCode::SUCCESS
            }
            #[cfg(not(feature = "lingua-detect"))]
            {
                let _ = (text, low_accuracy);
                eprintln!("ERROR: rebuild catguard_cli with `--features lingua-detect` to use detect-lang");
                ExitCode::from(3)
            }
        }

        Commands::Translate {
            lang,
            text,
            bundle,
            onnxruntime_dll,
            intra_op_threads,
        } => {
            #[cfg(feature = "opus-mt")]
            {
                let src_lang = match lang.trim().to_ascii_lowercase().as_str() {
                    "es" | "spanish" => DetectedLanguage::Spanish,
                    "it" | "italian" => DetectedLanguage::Italian,
                    other => {
                        eprintln!("ERROR: unsupported --lang '{other}' (expected 'es' or 'it')");
                        return ExitCode::from(3);
                    }
                };
                let dll_path = onnxruntime_dll.unwrap_or_else(|| {
                    let beside_bundle = bundle.join("onnxruntime.dll");
                    if beside_bundle.is_file() {
                        beside_bundle
                    } else {
                        PathBuf::from("onnxruntime.dll")
                    }
                });
                let env = match ort::init_from(&dll_path)
                    .map_err(|e| e.to_string())
                    .and_then(|b| b.build().map_err(|e| e.to_string()))
                {
                    Ok(e) => e,
                    Err(e) => {
                        eprintln!(
                            "ERROR: failed to initialize ONNX Runtime from '{}': {e}",
                            dll_path.display()
                        );
                        return ExitCode::from(3);
                    }
                };
                let cfg = TranslationConfig {
                    enabled: true,
                    intra_op_threads,
                    keep_loaded: true,
                    verify_checksums: true,
                    ..Default::default()
                };
                let translator = OpusMtTranslator::new(env, bundle.join("translation"), cfg);
                let start = Instant::now();
                match translator.translate_to_en(&text, src_lang) {
                    Ok(translated) => {
                        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                        let out = serde_json::json!({
                            "source_lang": src_lang.as_code(),
                            "input": text,
                            "translated": translated,
                            "elapsed_ms": elapsed_ms,
                        });
                        println!("{}", serde_json::to_string_pretty(&out).expect("valid json"));
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("ERROR: {e}");
                        ExitCode::from(3)
                    }
                }
            }
            #[cfg(not(feature = "opus-mt"))]
            {
                let _ = (lang, text, bundle, onnxruntime_dll, intra_op_threads);
                eprintln!("ERROR: rebuild catguard_cli with `--features opus-mt` to use translate");
                ExitCode::from(3)
            }
        }
    }
}
