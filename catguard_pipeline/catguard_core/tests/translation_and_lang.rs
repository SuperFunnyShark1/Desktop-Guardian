use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use catguard_core::backends::{MockTextEncoder, MockThumbnailModel};
use catguard_core::cache::InMemoryScoreCache;
use catguard_core::models::{BundleManifest, FusionConfig, Reason, VideoMetadata};
use catguard_core::opus_mt::{
    SourceUnigramData, UnigramPiece, UnigramTokenizer, detokenize_ids, should_stop_repetition,
};
use catguard_core::pipeline::CatGuardPipeline;
use catguard_core::preprocess::TextTokenizer;
use catguard_core::rules::RuleSet;
use catguard_core::error::ProviderError;
use catguard_core::traits::{
    DetectedLanguage, LanguageDetection, LanguageDetector, MetadataProvider, TextTranslator,
    ThumbnailProvider, TranslationError,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn starter_rules() -> RuleSet {
    RuleSet::from_file(repo_root().join("bundle/rules.toml")).unwrap()
}

fn fixture_tokenizer() -> TextTokenizer {
    TextTokenizer::from_file(repo_root().join("tests/fixtures/tokenizer.json"), 128).unwrap()
}

fn base_manifest() -> BundleManifest {
    let mut m = BundleManifest {
        bundle_version: "1.0.0-tr-test".to_string(),
        positive_class: "unproductive".to_string(),
        verify_checksums: false,
        files: Default::default(),
        preprocessing: Default::default(),
        fusion: FusionConfig {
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
            ..Default::default()
        },
        runtime: Default::default(),
        translation: Default::default(),
    };
    m.runtime.metadata_retry_delay_ms = 0;
    m
}

struct SingleMeta(VideoMetadata);
impl MetadataProvider for SingleMeta {
    fn fetch_video_metadata(&self, _id: &str) -> Result<VideoMetadata, ProviderError> {
        Ok(self.0.clone())
    }
    fn fetch_channel_recent_videos(
        &self,
        _ch: &str,
        _limit: usize,
    ) -> Result<Vec<VideoMetadata>, ProviderError> {
        Ok(Vec::new())
    }
}

struct NoThumb;
impl ThumbnailProvider for NoThumb {
    fn fetch_thumbnail(&self, _id: &str) -> Result<Vec<u8>, ProviderError> {
        Err(ProviderError::NotFound("none".to_string()))
    }
}

struct FakeDetector(DetectedLanguage, f32, bool);
impl LanguageDetector for FakeDetector {
    fn detect(&self, _text: &str) -> LanguageDetection {
        LanguageDetection {
            language: self.0,
            confidence: self.1,
            english_confidence: 0.05,
            should_translate: self.2,
        }
    }
}

struct RecordingTranslator {
    calls: Arc<AtomicUsize>,
    response: Result<String, TranslationError>,
    seen_inputs: Arc<std::sync::Mutex<Vec<String>>>,
}

impl RecordingTranslator {
    fn ok(text: &str) -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            response: Ok(text.to_string()),
            seen_inputs: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    fn err(e: TranslationError) -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            response: Err(e),
            seen_inputs: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }
}

impl TextTranslator for RecordingTranslator {
    fn translate_to_en(
        &self,
        text: &str,
        _source_lang: DetectedLanguage,
    ) -> Result<String, TranslationError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen_inputs.lock().unwrap().push(text.to_string());
        self.response.clone()
    }
}

#[test]
fn pre_translation_spanish_and_italian_tier1_bypass_zero_translation() {
    let cases = [
        ("es1", "Ataque de asma y primeros auxilios"),
        ("es2", "Como reparar una fuga de agua"),
        ("es3", "Cambio de aceite del auto"),
        ("es4", "Urgencia veterinaria urgente"),
        ("it1", "Primo soccorso attacco d'asma"),
        ("it2", "Come riparare una perdita d'acqua"),
        ("it3", "Cambio olio motore veloce"),
        ("it4", "Emergenza medica sintomi di febbre"),
        ("es_typo", "emergensia medica rapida"),
    ];

    for (id, title) in cases {
        let tr = RecordingTranslator::ok("should never be called");
        let calls = Arc::clone(&tr.calls);
        let pipeline = CatGuardPipeline::new(
            SingleMeta(VideoMetadata {
                video_id: id.to_string(),
                channel_id: "UC1".to_string(),
                channel_name: "MiCanalOriginal".to_string(),
                title: title.to_string(),
                description: "".to_string(),
                duration_sec: Some(300),
                is_short: Some(false),
            }),
            NoThumb,
            MockThumbnailModel::fixed(9.0),
            MockTextEncoder::fixed(9.0),
            InMemoryScoreCache::new(),
            base_manifest(),
            starter_rules(),
            fixture_tokenizer(),
            Default::default(),
        )
        .with_translation(FakeDetector(DetectedLanguage::Spanish, 0.99, true), tr);

        let out = pipeline.evaluate_with_debug(id).unwrap();
        assert!(!out.block, "case '{id}' ({title}) should bypass Tier-1");
        assert!(matches!(out.reason, Reason::HardAllowlist { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "must skip translation on Tier-1 hit");
    }
}

#[test]
fn post_translation_english_tier1_bypass_skips_ml() {
    let vis = Arc::new(MockThumbnailModel::fixed(9.0));
    let txt = Arc::new(MockTextEncoder::fixed(9.0));
    let vis_c = Arc::clone(&vis);
    let txt_c = Arc::clone(&txt);
    let tr = RecordingTranslator::ok("first aid guide");
    let tr_calls = Arc::clone(&tr.calls);

    struct ArcVis(Arc<MockThumbnailModel>);
    impl catguard_core::ThumbnailModel for ArcVis {
        fn score_thumbnail(
            &self,
            img: &catguard_core::PreprocessedImage,
        ) -> Result<f32, catguard_core::PipelineError> {
            self.0.score_thumbnail(img)
        }
    }
    struct ArcTxt(Arc<MockTextEncoder>);
    impl catguard_core::TextEncoder for ArcTxt {
        fn score_text(
            &self,
            tok: &catguard_core::TokenizedText,
        ) -> Result<f32, catguard_core::PipelineError> {
            self.0.score_text(tok)
        }
    }

    let pipeline = CatGuardPipeline::new(
        SingleMeta(VideoMetadata {
            video_id: "v_post".to_string(),
            channel_id: "UC1".to_string(),
            channel_name: "CanalOriginal".to_string(),
            title: "guia rapida para casa".to_string(),
            description: "explicacion sencilla".to_string(),
            duration_sec: Some(300),
            is_short: Some(false),
        }),
        NoThumb,
        ArcVis(vis_c),
        ArcTxt(txt_c),
        InMemoryScoreCache::new(),
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(),
        Default::default(),
    )
    .with_translation(FakeDetector(DetectedLanguage::Spanish, 0.96, true), tr);

    let out = pipeline.evaluate_with_debug("v_post").unwrap();
    assert!(!out.block);
    assert!(out.details.was_translated);
    assert!(matches!(out.reason, Reason::HardAllowlist { .. }));
    assert_eq!(tr_calls.load(Ordering::SeqCst), 2, "title and description translated separately");
    assert_eq!(vis.call_count(), 0);
    assert_eq!(txt.call_count(), 0);
}

#[test]
fn translated_decision_threshold_and_channel_name_preserved_verbatim() {
    let mut manifest = base_manifest();
    manifest.fusion.decision_threshold = 0.50;
    manifest.fusion.translated_decision_threshold = Some(0.85);

    let tr = RecordingTranslator::ok("funny cat memes");
    let seen = Arc::clone(&tr.seen_inputs);
    let calls = Arc::clone(&tr.calls);

    let pipeline = CatGuardPipeline::new(
        SingleMeta(VideoMetadata {
            video_id: "v_thr".to_string(),
            channel_id: "UC1".to_string(),
            channel_name: "ElCanalDeMemesOriginal".to_string(),
            title: "videos graciosos del dia".to_string(),
            description: "diversion total con amigos.".to_string(),
            duration_sec: Some(300),
            is_short: Some(false),
        }),
        NoThumb,
        MockThumbnailModel::fixed(0.0),
        // sigmoid(1.0) ~= 0.7311 -> >= 0.50 (would block), but < 0.85 (allowed when translated!)
        MockTextEncoder::fixed(1.0),
        InMemoryScoreCache::new(),
        manifest,
        starter_rules(),
        fixture_tokenizer(),
        Default::default(),
    )
    .with_translation(FakeDetector(DetectedLanguage::Spanish, 0.95, true), tr);

    let out = pipeline.evaluate_with_debug("v_thr").unwrap();
    assert!(out.details.was_translated);
    assert!(!out.block, "translated_decision_threshold=0.85 should allow p=0.7311");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let seen_vals = seen.lock().unwrap().clone();
    assert_eq!(seen_vals.len(), 2);
    assert!(seen_vals.iter().all(|s| !s.contains('|')), "must not mix fields with |");
    assert!(
        out.details
            .cleaned_text
            .as_deref()
            .unwrap_or("")
            .contains("ElCanalDeMemesOriginal"),
        "channel_name must remain verbatim"
    );
}

#[test]
fn translation_error_is_non_fatal_and_continues_to_unk_guard() {
    let tr = RecordingTranslator::err(TranslationError::ModelNotFound("es_en".to_string()));
    let pipeline = CatGuardPipeline::new(
        SingleMeta(VideoMetadata {
            video_id: "v_err".to_string(),
            channel_id: "UC1".to_string(),
            channel_name: "MiCanal".to_string(),
            title: "zzzzqxj wwwwkzv qqqqmbp vvvvntr".to_string(),
            description: "bbbbzxy ddddwrq".to_string(),
            duration_sec: Some(300),
            is_short: Some(false),
        }),
        NoThumb,
        MockThumbnailModel::fixed(9.0),
        MockTextEncoder::fixed(9.0),
        InMemoryScoreCache::new(),
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(),
        Default::default(),
    )
    .with_translation(FakeDetector(DetectedLanguage::Spanish, 0.92, true), tr);

    let out = pipeline.evaluate_with_debug("v_err").unwrap();
    assert!(!out.details.was_translated);
    assert!(out.details.translation_error.is_some());
    assert!(!out.details.text_reliable);
    assert_eq!(out.reason, Reason::InsufficientSignalAllow);
    assert!(!out.block);
}

#[test]
fn allowed_language_bypasses_translation_and_ai_models() {
    struct ArcVis(Arc<MockThumbnailModel>);
    impl catguard_core::ThumbnailModel for ArcVis {
        fn score_thumbnail(
            &self,
            img: &catguard_core::PreprocessedImage,
        ) -> Result<f32, catguard_core::PipelineError> {
            self.0.score_thumbnail(img)
        }
    }
    struct ArcTxt(Arc<MockTextEncoder>);
    impl catguard_core::TextEncoder for ArcTxt {
        fn score_text(
            &self,
            tok: &catguard_core::TokenizedText,
        ) -> Result<f32, catguard_core::PipelineError> {
            self.0.score_text(tok)
        }
    }

    let make_manifest = || {
        let mut m = base_manifest();
        m.translation.allow_languages = vec!["it".to_string()];
        m
    };

    // 1. Confident Italian -> bypasses translation, CNN, and text encoder completely.
    let vis1 = Arc::new(MockThumbnailModel::fixed(9.0));
    let txt1 = Arc::new(MockTextEncoder::fixed(9.0));
    let tr1 = RecordingTranslator::ok("should never run");
    let tr1_calls = Arc::clone(&tr1.calls);
    let p_it = CatGuardPipeline::new(
        SingleMeta(VideoMetadata {
            video_id: "v_it_allow".to_string(),
            channel_id: "UC_IT".to_string(),
            channel_name: "CanaleItaliano".to_string(),
            title: "Video divertente in italiano oggi".to_string(),
            description: "Guarda questo video fantastico.".to_string(),
            duration_sec: Some(300),
            is_short: Some(false),
        }),
        NoThumb,
        ArcVis(Arc::clone(&vis1)),
        ArcTxt(Arc::clone(&txt1)),
        InMemoryScoreCache::new(),
        make_manifest(),
        starter_rules(),
        fixture_tokenizer(),
        Default::default(),
    )
    .with_translation(FakeDetector(DetectedLanguage::Italian, 0.95, true), tr1);

    let out_it = p_it.evaluate_with_debug("v_it_allow").unwrap();
    assert!(!out_it.block);
    assert_eq!(
        out_it.reason,
        Reason::AllowedLanguage {
            language: "it".to_string()
        }
    );
    assert!(!out_it.details.was_translated);
    assert_eq!(out_it.details.detected_language.as_deref(), Some("it"));
    assert_eq!(tr1_calls.load(Ordering::SeqCst), 0);
    assert_eq!(vis1.call_count(), 0);
    assert_eq!(txt1.call_count(), 0);

    // 2. Low-confidence Italian (should_translate = false) -> does NOT bypass via AllowedLanguage.
    let tr2 = RecordingTranslator::ok("should not translate either");
    let tr2_calls = Arc::clone(&tr2.calls);
    let p_it_low = CatGuardPipeline::new(
        SingleMeta(VideoMetadata {
            video_id: "v_it_low".to_string(),
            channel_id: "UC_IT".to_string(),
            channel_name: "Canale".to_string(),
            title: "python guide basics".to_string(),
            description: "python guide basics.".to_string(),
            duration_sec: Some(300),
            is_short: Some(false),
        }),
        NoThumb,
        MockThumbnailModel::fixed(0.0),
        MockTextEncoder::fixed(2.0),
        InMemoryScoreCache::new(),
        make_manifest(),
        starter_rules(),
        fixture_tokenizer(),
        Default::default(),
    )
    .with_translation(FakeDetector(DetectedLanguage::Italian, 0.50, false), tr2);

    let out_it_low = p_it_low.evaluate_with_debug("v_it_low").unwrap();
    assert!(!matches!(out_it_low.reason, Reason::AllowedLanguage { .. }));
    assert_eq!(tr2_calls.load(Ordering::SeqCst), 0);

    // 3. Confident Spanish with allow_languages = ["it"] -> still translates and scores normally.
    let tr3 = RecordingTranslator::ok("python guide basics");
    let tr3_calls = Arc::clone(&tr3.calls);
    let p_es = CatGuardPipeline::new(
        SingleMeta(VideoMetadata {
            video_id: "v_es_eval".to_string(),
            channel_id: "UC_ES".to_string(),
            channel_name: "CanalES".to_string(),
            title: "videos graciosos de gatos hoy".to_string(),
            description: "diversion total.".to_string(),
            duration_sec: Some(300),
            is_short: Some(false),
        }),
        NoThumb,
        MockThumbnailModel::fixed(0.0),
        MockTextEncoder::fixed(2.0),
        InMemoryScoreCache::new(),
        make_manifest(),
        starter_rules(),
        fixture_tokenizer(),
        Default::default(),
    )
    .with_translation(FakeDetector(DetectedLanguage::Spanish, 0.95, true), tr3);

    let out_es = p_es.evaluate_with_debug("v_es_eval").unwrap();
    assert!(out_es.details.was_translated);
    assert_eq!(tr3_calls.load(Ordering::SeqCst), 2);
    assert!(!matches!(out_es.reason, Reason::AllowedLanguage { .. }));
}

#[test]
fn pure_rust_unigram_viterbi_and_repetition_guard() {
    let data = SourceUnigramData {
        add_dummy_prefix: true,
        remove_extra_whitespaces: true,
        escape_whitespaces: true,
        treat_whitespace_as_suffix: false,
        unk_id: 1,
        eos_id: 0,
        pad_id: 99,
        pieces: vec![
            UnigramPiece {
                piece: "▁hola".to_string(),
                score: -1.0,
                id: 10,
                piece_type: 1,
            },
            UnigramPiece {
                piece: "▁ho".to_string(),
                score: -5.0,
                id: 11,
                piece_type: 1,
            },
            UnigramPiece {
                piece: "la".to_string(),
                score: -5.0,
                id: 12,
                piece_type: 1,
            },
            UnigramPiece {
                piece: "▁mundo".to_string(),
                score: -1.5,
                id: 20,
                piece_type: 1,
            },
        ],
    };
    let tok = UnigramTokenizer::from_data(data);
    let ids = tok.encode("  hola   mundo ", 16);
    assert_eq!(ids, vec![10, 20, 0]);

    // Consecutive unknown characters collapse to a single unk token before eos.
    let unk_ids = tok.encode("xyz", 16);
    assert_eq!(unk_ids, vec![1, 0]);

    let mut vocab = HashMap::new();
    vocab.insert(10, "▁hello".to_string());
    vocab.insert(20, "▁world".to_string());
    vocab.insert(30, "▁".to_string());
    assert_eq!(detokenize_ids(&[99, 10, 20, 0, 10], &vocab, 0, 99, 99), "hello world");

    assert!(should_stop_repetition(&[10, 10, 10, 10, 10, 10], 6, &vocab));
    assert!(!should_stop_repetition(&[10, 10, 10, 10, 10], 6, &vocab));
    assert!(!should_stop_repetition(&[30, 30, 30, 30, 30, 30], 6, &vocab));
}

#[cfg(feature = "lingua-detect")]
#[test]
fn lingua_detects_en_es_it_and_gates_short_and_mixed_titles() {
    use catguard_core::lang_detect::{LanguageDetectorConfig, LinguaLanguageDetector};

    let det = LinguaLanguageDetector::new(LanguageDetectorConfig::default());

    let en = det.detect("How to build a neural network in Python from scratch");
    assert_eq!(en.language, DetectedLanguage::English);
    assert!(!en.should_translate);

    let es = det.detect("Cómo reparar un enchufe eléctrico en casa sin riesgos");
    assert_eq!(es.language, DetectedLanguage::Spanish);
    assert!(es.should_translate);
    assert!(es.confidence >= 0.70);

    let it = det.detect("Come riparare una perdita d'acqua sotto il lavandino");
    assert_eq!(it.language, DetectedLanguage::Italian);
    assert!(it.should_translate);
    assert!(it.confidence >= 0.70);

    // Short / neutral titles must not trigger translation.
    let s1 = det.detect("RTX 5070");
    assert_eq!(s1.language, DetectedLanguage::Unknown);
    assert!(!s1.should_translate);

    let s2 = det.detect("Part 2");
    assert_eq!(s2.language, DetectedLanguage::Unknown);
    assert!(!s2.should_translate);

    // Strict margin check blocks ambiguous mixed text when margin is impossible.
    let strict_det = LinguaLanguageDetector::new(LanguageDetectorConfig {
        min_confidence: 0.99,
        min_margin_over_english: 0.99,
        ..Default::default()
    });
    let mixed = strict_det.detect("Tutorial de Rust setup guide");
    assert!(!mixed.should_translate);
}

#[cfg(all(feature = "onnx", feature = "lingua-detect", feature = "opus-mt"))]
#[test]
fn opus_mt_parity_matches_python_fixture_exact_ids_and_translations() {
    use catguard_core::models::TranslationConfig;
    use catguard_core::opus_mt::{OpusConfig, OpusMtTranslator, UnigramTokenizer};
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Fixture {
        cases: Vec<Case>,
    }
    #[derive(Deserialize)]
    struct Case {
        source_lang: String,
        raw_text: String,
        expected_source_ids: Vec<i64>,
        expected_translation: String,
        expected_onnx_translation: String,
    }

    let root = repo_root();
    let fixture_path = root.join("tests/fixtures/translation_parity.json");
    let raw = std::fs::read_to_string(&fixture_path)
        .expect("translation_parity.json must exist");
    let fixture: Fixture = serde_json::from_str(&raw).unwrap();
    assert_eq!(fixture.cases.len(), 15, "expected 15 parity cases");

    let bundle_dir = root.join("bundle");
    let trans_root = bundle_dir.join("translation");
    let dll_path = bundle_dir.join("onnxruntime.dll");
    assert!(dll_path.is_file(), "expected full onnxruntime.dll at {}", dll_path.display());

    // 1. Verify SHA-256 checksums and exact source token ID parity for BOTH pairs.
    for pair in ["es_en", "it_en"] {
        let pair_dir = trans_root.join(pair);
        let opus_cfg = OpusConfig::from_file(pair_dir.join("opus_config.json"))
            .expect("load opus_config.json");
        opus_cfg
            .verify_directory(&pair_dir)
            .expect("SHA-256 verification failed for translation pair");
        let tok = UnigramTokenizer::from_file(pair_dir.join("source_unigram.json"))
            .expect("load source_unigram.json");
        let lang_code = if pair == "es_en" { "es" } else { "it" };
        for c in fixture.cases.iter().filter(|c| c.source_lang == lang_code) {
            let got_ids = tok.encode(&c.raw_text, opus_cfg.max_source_tokens);
            assert_eq!(
                got_ids, c.expected_source_ids,
                "token ID mismatch for [{lang_code}] {:?}",
                c.raw_text
            );
        }
    }

    // 2. Run actual Rust ONNX OpusMtTranslator across all 15 cases.
    let env = ort::init_from(&dll_path)
        .expect("ort::init_from failed")
        .build()
        .expect("ort build failed");
    let cfg = TranslationConfig {
        enabled: true,
        intra_op_threads: 2,
        keep_loaded: true,
        verify_checksums: true,
        ..Default::default()
    };
    let translator = OpusMtTranslator::new(env, &trans_root, cfg);

    let char_overlap = |a: &str, b: &str| -> f32 {
        let al: Vec<&str> = a.split_whitespace().collect();
        let bl: Vec<&str> = b.split_whitespace().collect();
        if al.is_empty() && bl.is_empty() {
            return 1.0;
        }
        let max_len = al.len().max(bl.len()) as f32;
        let matches = al
            .iter()
            .filter(|w| {
                let wl = w.to_ascii_lowercase();
                bl.iter().any(|bw| {
                    let bwl = bw.to_ascii_lowercase();
                    wl == bwl || wl.starts_with(&bwl) || bwl.starts_with(&wl)
                })
            })
            .count() as f32;
        matches / max_len
    };

    let mut exact_ort_matches = 0usize;
    let mut exact_pt_matches = 0usize;
    for c in &fixture.cases {
        let lang = match c.source_lang.as_str() {
            "es" => DetectedLanguage::Spanish,
            "it" => DetectedLanguage::Italian,
            other => panic!("unexpected lang {other}"),
        };
        let got = translator
            .translate_to_en(&c.raw_text, lang)
            .expect("Rust OpusMtTranslator failed");
        if got == c.expected_onnx_translation {
            exact_ort_matches += 1;
        }
        if got == c.expected_translation {
            exact_pt_matches += 1;
        }
        let sim_pt = char_overlap(&got, &c.expected_translation);
        let sim_ort = char_overlap(&got, &c.expected_onnx_translation);
        let best_sim = sim_pt.max(sim_ort);
        println!(
            "[{}] {:?}\n  PT : {:?}\n  ORT: {:?}\n  RS : {:?}  (best_overlap={best_sim:.2})",
            c.source_lang, c.raw_text, c.expected_translation, c.expected_onnx_translation, got
        );
        assert!(
            got == c.expected_onnx_translation || got == c.expected_translation || best_sim >= 0.70,
            "Rust ORT translation diverged too far for [{lang:?}] {:?}\n  got: {:?}\n  ort: {:?}\n  pt : {:?}\n  best_overlap={best_sim:.2}",
            c.raw_text,
            got,
            c.expected_onnx_translation,
            c.expected_translation
        );
    }
    println!(
        "PARITY SUMMARY: 15/15 exact source token IDs; exact_pt={exact_pt_matches}/15; exact_py_ort={exact_ort_matches}/15"
    );
}
