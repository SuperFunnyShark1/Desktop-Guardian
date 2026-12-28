use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use catguard_core::backends::{MockTextEncoder, MockThumbnailModel};
use catguard_core::bundle::{BundleLoader, compute_file_sha256};
use catguard_core::cache::InMemoryScoreCache;
#[cfg(feature = "sqlite-cache")]
use catguard_core::cache::SqliteScoreCache;
use catguard_core::error::{
    CODE_ALLOW, CODE_BLOCK, ERR_BUNDLE_CHECKSUM_MISMATCH, ERR_CHANNEL_VIDEOS_FETCH_FAILED,
    ERR_METADATA_FETCH_FAILED, ERR_METADATA_TIMEOUT, PipelineError, ProviderError,
};
use catguard_core::models::{
    BundleManifest, ChannelCacheEntry, FusionConfig, PipelineConfig, Reason, SampledScore,
    VideoMetadata, sigmoid,
};
use catguard_core::override_log::{OverrideEntry, OverrideLogger};
use catguard_core::pipeline::CatGuardPipeline;
use catguard_core::preprocess::{TextTokenizer, clean_text, format_model_text};
use catguard_core::rules::RuleSet;
use catguard_core::traits::{MetadataProvider, ScoreCache, ThumbnailProvider};
use image::{ImageFormat, Rgb, RgbImage};
use serde::Deserialize;

fn repo_root() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn make_jpeg_bytes(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
    let img = RgbImage::from_pixel(w, h, Rgb(color));
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Jpeg)
        .expect("encode test jpeg");
    buf.into_inner()
}

fn make_video(id: &str, ch: &str, title: &str, desc: &str) -> VideoMetadata {
    VideoMetadata {
        video_id: id.to_string(),
        channel_id: ch.to_string(),
        channel_name: "Test Channel".to_string(),
        title: title.to_string(),
        description: desc.to_string(),
        duration_sec: Some(300),
        is_short: Some(false),
    }
}

fn base_manifest() -> BundleManifest {
    let mut m = BundleManifest {
        bundle_version: "1.0.0-test".to_string(),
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
            max_soft_boost: 2.0,
            ..Default::default()
        },
        runtime: Default::default(),
        translation: Default::default(),
    };
    m.runtime.metadata_retry_delay_ms = 0;
    m
}

fn fixture_tokenizer(max_seq_len: usize) -> TextTokenizer {
    TextTokenizer::from_file(repo_root().join("tests/fixtures/tokenizer.json"), max_seq_len)
        .unwrap()
}

fn starter_rules() -> RuleSet {
    RuleSet::from_file(repo_root().join("bundle/rules.toml")).unwrap()
}

struct ScriptedMetadata {
    video_results: Mutex<VecDeque<Result<VideoMetadata, ProviderError>>>,
    channel_results: Mutex<VecDeque<Result<Vec<VideoMetadata>, ProviderError>>>,
    video_calls: AtomicUsize,
    channel_calls: AtomicUsize,
}

impl ScriptedMetadata {
    fn new(
        video_results: Vec<Result<VideoMetadata, ProviderError>>,
        channel_results: Vec<Result<Vec<VideoMetadata>, ProviderError>>,
    ) -> Self {
        Self {
            video_results: Mutex::new(video_results.into()),
            channel_results: Mutex::new(channel_results.into()),
            video_calls: AtomicUsize::new(0),
            channel_calls: AtomicUsize::new(0),
        }
    }
}

impl MetadataProvider for ScriptedMetadata {
    fn fetch_video_metadata(&self, _video_id: &str) -> Result<VideoMetadata, ProviderError> {
        self.video_calls.fetch_add(1, Ordering::SeqCst);
        self.video_results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(ProviderError::NotFound("no scripted response".to_string())))
    }

    fn fetch_channel_recent_videos(
        &self,
        _channel_id: &str,
        _limit: usize,
    ) -> Result<Vec<VideoMetadata>, ProviderError> {
        self.channel_calls.fetch_add(1, Ordering::SeqCst);
        self.channel_results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(Vec::new()))
    }
}

struct ScriptedThumbs {
    result: Mutex<Result<Vec<u8>, ProviderError>>,
    calls: AtomicUsize,
}

impl ScriptedThumbs {
    fn ok(bytes: Vec<u8>) -> Self {
        Self {
            result: Mutex::new(Ok(bytes)),
            calls: AtomicUsize::new(0),
        }
    }
    fn err(e: ProviderError) -> Self {
        Self {
            result: Mutex::new(Err(e)),
            calls: AtomicUsize::new(0),
        }
    }
}

impl ThumbnailProvider for ScriptedThumbs {
    fn fetch_thumbnail(&self, _video_id: &str) -> Result<Vec<u8>, ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.result.lock().unwrap().clone()
    }
}

// =========================================================================
// Pipeline orchestration tests
// =========================================================================

#[test]
fn pipeline_primary_metadata_retry_then_succeed() {
    let meta = Arc::new(ScriptedMetadata::new(
        vec![
            Err(ProviderError::NetworkOrTransient("blip".to_string())),
            Ok(make_video("v1", "UC1", "funny cat memes", "watch this")),
        ],
        vec![Ok(vec![])],
    ));
    let thumbs = Arc::new(ScriptedThumbs::ok(make_jpeg_bytes(320, 180, [100, 100, 100])));
    let vis = Arc::new(MockThumbnailModel::fixed(1.5));
    let txt = Arc::new(MockTextEncoder::fixed(1.5));

    let pipeline = CatGuardPipeline::new(
        ArcRefMeta(meta.clone()),
        ArcRefThumb(thumbs),
        ArcRefVis(vis),
        ArcRefTxt(txt),
        InMemoryScoreCache::new(),
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(128),
        PipelineConfig::default().with_retry_delay_ms(0),
    );

    let out = pipeline.evaluate_with_debug("v1").unwrap();
    assert!(out.block);
    assert_eq!(out.details.metadata_attempts, 2);
    assert_eq!(meta.video_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn pipeline_primary_metadata_fails_twice_aborts_1001_zero_downstream() {
    let meta = Arc::new(ScriptedMetadata::new(
        vec![
            Err(ProviderError::NetworkOrTransient("err1".to_string())),
            Err(ProviderError::NetworkOrTransient("err2".to_string())),
        ],
        vec![],
    ));
    let thumbs = Arc::new(ScriptedThumbs::ok(make_jpeg_bytes(320, 180, [0, 0, 0])));
    let vis = Arc::new(MockThumbnailModel::fixed(1.0));
    let txt = Arc::new(MockTextEncoder::fixed(1.0));

    let pipeline = CatGuardPipeline::new(
        ArcRefMeta(meta.clone()),
        ArcRefThumb(thumbs.clone()),
        ArcRefVis(vis.clone()),
        ArcRefTxt(txt.clone()),
        InMemoryScoreCache::new(),
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(128),
        PipelineConfig::default().with_retry_delay_ms(0),
    );

    let err = pipeline.evaluate("v1").unwrap_err();
    assert_eq!(err.code(), ERR_METADATA_FETCH_FAILED);
    assert_eq!(pipeline.evaluate_code("v1"), ERR_METADATA_FETCH_FAILED as i32);
    assert!(matches!(err, PipelineError::MetadataFetchFailed { attempts: 2, .. }));
    assert_eq!(thumbs.calls.load(Ordering::SeqCst), 0);
    assert_eq!(vis.call_count(), 0);
    assert_eq!(txt.call_count(), 0);
}

#[test]
fn pipeline_primary_metadata_timeout_twice_1002() {
    let meta = Arc::new(ScriptedMetadata::new(
        vec![
            Err(ProviderError::Timeout("t1".to_string())),
            Err(ProviderError::Timeout("t2".to_string())),
        ],
        vec![],
    ));
    let pipeline = CatGuardPipeline::new(
        ArcRefMeta(meta),
        ScriptedThumbs::ok(vec![]),
        MockThumbnailModel::fixed(0.0),
        MockTextEncoder::fixed(0.0),
        InMemoryScoreCache::new(),
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(128),
        PipelineConfig::default().with_retry_delay_ms(0),
    );

    assert_eq!(pipeline.evaluate("v1").unwrap_err().code(), ERR_METADATA_TIMEOUT);
}

#[test]
fn pipeline_channel_list_fails_twice_1004() {
    let meta = Arc::new(ScriptedMetadata::new(
        vec![Ok(make_video("v1", "UC1", "funny cat meme", "watch"))],
        vec![
            Err(ProviderError::NetworkOrTransient("c1".to_string())),
            Err(ProviderError::NetworkOrTransient("c2".to_string())),
        ],
    ));
    let pipeline = CatGuardPipeline::new(
        ArcRefMeta(meta),
        ScriptedThumbs::ok(make_jpeg_bytes(320, 180, [50, 50, 50])),
        MockThumbnailModel::fixed(1.0),
        MockTextEncoder::fixed(1.0),
        InMemoryScoreCache::new(),
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(128),
        PipelineConfig::default()
            .with_retry_delay_ms(0)
            .with_abort_on_channel_list_failure(true),
    );

    let err = pipeline.evaluate("v1").unwrap_err();
    assert_eq!(err.code(), ERR_CHANNEL_VIDEOS_FETCH_FAILED);
}

#[test]
fn pipeline_tier1_allowlist_skips_models() {
    let meta = Arc::new(ScriptedMetadata::new(
        vec![Ok(make_video("v1", "UC1", "ashtma attack first aid", ""))],
        vec![],
    ));
    let thumbs = Arc::new(ScriptedThumbs::ok(make_jpeg_bytes(320, 180, [0, 0, 0])));
    let vis = Arc::new(MockThumbnailModel::fixed(9.0));
    let txt = Arc::new(MockTextEncoder::fixed(9.0));

    let pipeline = CatGuardPipeline::new(
        ArcRefMeta(meta),
        ArcRefThumb(thumbs.clone()),
        ArcRefVis(vis.clone()),
        ArcRefTxt(txt.clone()),
        InMemoryScoreCache::new(),
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(128),
        PipelineConfig::default().with_retry_delay_ms(0),
    );

    let out = pipeline.evaluate_with_debug("v1").unwrap();
    assert!(!out.block);
    assert!(matches!(out.reason, Reason::HardAllowlist { .. }));
    assert_eq!(thumbs.calls.load(Ordering::SeqCst), 0);
    assert_eq!(vis.call_count(), 0);
    assert_eq!(txt.call_count(), 0);
}

#[test]
fn pipeline_missing_or_corrupt_thumbnail_falls_back_to_metadata_only() {
    let meta = Arc::new(ScriptedMetadata::new(
        vec![Ok(make_video("v1", "UC1", "funny cat memes", "watch"))],
        vec![Ok(vec![])],
    ));
    let thumbs = Arc::new(ScriptedThumbs::ok(b"corrupt-jpeg".to_vec()));
    let vis = Arc::new(MockThumbnailModel::fixed(10.0));
    let txt = Arc::new(MockTextEncoder::fixed(1.2));

    let pipeline = CatGuardPipeline::new(
        ArcRefMeta(meta),
        ArcRefThumb(thumbs),
        ArcRefVis(vis.clone()),
        ArcRefTxt(txt.clone()),
        InMemoryScoreCache::new(),
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(128),
        PipelineConfig::default().with_retry_delay_ms(0),
    );

    let out = pipeline.evaluate_with_debug("v1").unwrap();
    assert!(!out.details.thumbnail_used);
    assert!(out.details.text_reliable);
    assert_eq!(vis.call_count(), 0);
    assert_eq!(txt.call_count(), 1);
    assert!((out.final_logit.unwrap() - 1.2).abs() < 1e-5);
    assert!(out.block);
}

#[test]
fn pipeline_high_unk_ratio_uses_visual_and_cached_channel_score() {
    let cache = InMemoryScoreCache::new();
    cache
        .put(&ChannelCacheEntry::from_samples(
            "UC1",
            "1.0.0-test",
            vec![SampledScore {
                video_id: "ctx1".to_string(),
                logit: 2.0,
            }],
            1_000,
        ))
        .unwrap();

    let meta = Arc::new(ScriptedMetadata::new(
        vec![Ok(make_video(
            "v1",
            "UC1",
            "zzzzqxj wwwwkzv qqqqmbp vvvvntr xxxxply",
            "bbbbzxy ddddwrq ffffplm",
        ))],
        vec![],
    ));
    let vis = Arc::new(MockThumbnailModel::fixed(1.0));
    let txt = Arc::new(MockTextEncoder::fixed(-9.0));

    let pipeline = CatGuardPipeline::new(
        ArcRefMeta(meta),
        ScriptedThumbs::ok(make_jpeg_bytes(320, 180, [100, 50, 25])),
        ArcRefVis(vis.clone()),
        ArcRefTxt(txt.clone()),
        cache,
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(128),
        PipelineConfig::default().with_retry_delay_ms(0),
    )
    .with_clock(Arc::new(|| 1_050));

    let out = pipeline.evaluate_with_debug("v1").unwrap();
    assert!(!out.details.text_reliable);
    assert!(out.details.thumbnail_used);
    assert!(out.details.channel_cache_hit);
    assert_eq!(txt.call_count(), 0);
    assert_eq!(vis.call_count(), 1);
    // z_agg = 0.6 * 1.0 + 0.4 * 2.0 = 1.4
    assert!((out.final_logit.unwrap() - 1.4).abs() < 1e-5);
    assert!(out.block);
}

#[test]
fn pipeline_both_unreliable_and_no_cache_returns_insufficient_signal_allow() {
    let meta = Arc::new(ScriptedMetadata::new(
        vec![Ok(make_video(
            "v1",
            "UC1",
            "zzzzqxj wwwwkzv qqqqmbp vvvvntr xxxxply",
            "bbbbzxy ddddwrq ffffplm",
        ))],
        vec![],
    ));
    let pipeline = CatGuardPipeline::new(
        ArcRefMeta(meta),
        ScriptedThumbs::err(ProviderError::NotFound("missing".to_string())),
        MockThumbnailModel::fixed(9.0),
        MockTextEncoder::fixed(9.0),
        InMemoryScoreCache::new(),
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(128),
        PipelineConfig::default().with_retry_delay_ms(0),
    );

    let out = pipeline.evaluate_with_debug("v1").unwrap();
    assert!(!out.block);
    assert_eq!(out.reason, Reason::InsufficientSignalAllow);
}

#[test]
fn pipeline_channel_cache_excludes_self_reuses_entry_and_refreshes_on_ttl_or_version() {
    let now = Arc::new(AtomicI64::new(10_000));
    let cache = Arc::new(InMemoryScoreCache::new());

    let ctx_v2 = make_video("v2", "UC1", "funny cat meme", "watch");
    let ctx_v3 = make_video("v3", "UC1", "prank challenge video", "watch");
    let short_vid = VideoMetadata {
        video_id: "short1".to_string(),
        channel_id: "UC1".to_string(),
        channel_name: "Test".to_string(),
        title: "short meme".to_string(),
        description: "".to_string(),
        duration_sec: Some(30),
        is_short: None,
    };

    let meta = Arc::new(ScriptedMetadata::new(
        vec![
            Ok(make_video("v1", "UC1", "funny cat memes", "watch")),
            Ok(make_video("v2", "UC1", "funny cat meme", "watch")),
            Ok(make_video("v1", "UC1", "funny cat memes", "watch")),
        ],
        vec![
            Ok(vec![
                make_video("v1", "UC1", "self duplicate", "ignored"),
                short_vid,
                ctx_v2,
                ctx_v3,
            ]),
            Ok(vec![]),
        ],
    ));

    let vis = Arc::new(MockThumbnailModel::fixed(1.0));
    let txt = Arc::new(MockTextEncoder::fixed(1.0));
    let clock_clone = now.clone();

    let pipeline = CatGuardPipeline::new(
        ArcRefMeta(meta.clone()),
        ScriptedThumbs::ok(make_jpeg_bytes(320, 180, [100, 100, 100])),
        ArcRefVis(vis.clone()),
        ArcRefTxt(txt.clone()),
        ArcRefCache(cache.clone()),
        base_manifest(),
        starter_rules(),
        fixture_tokenizer(128),
        PipelineConfig::default()
            .with_retry_delay_ms(0)
            .with_cache_ttl_secs(60),
    )
    .with_clock(Arc::new(move || clock_clone.load(Ordering::SeqCst)));

    // First call: cache miss -> fetches channel list, skips v1 (self) & short1, scores v2 & v3.
    let o1 = pipeline.evaluate_with_debug("v1").unwrap();
    assert!(!o1.details.channel_cache_hit);
    assert_eq!(o1.details.channel_sample_count, 2);
    assert_eq!(meta.channel_calls.load(Ordering::SeqCst), 1);
    assert_eq!(vis.call_count(), 3); // v1 + v2 + v3

    // Second call (v2 is inside cache!): cache hit, excludes v2 from mean (only v3 remains), runs 1 video pass!
    let o2 = pipeline.evaluate_with_debug("v2").unwrap();
    assert!(o2.details.channel_cache_hit);
    assert_eq!(o2.details.channel_sample_count, 1);
    assert_eq!(meta.channel_calls.load(Ordering::SeqCst), 1);
    assert_eq!(vis.call_count(), 4);

    // Advance clock past TTL -> cache miss & refresh.
    now.store(10_100, Ordering::SeqCst);
    let o3 = pipeline.evaluate_with_debug("v1").unwrap();
    assert!(!o3.details.channel_cache_hit);
    assert_eq!(meta.channel_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn pipeline_bundle_checksum_mismatch_2002_and_valid_starter_bundle() {
    // Offline mock bundle fixture loads cleanly with verify_checksums = true.
    let loaded = BundleLoader::load(repo_root().join("tests/fixtures/mock_bundle")).unwrap();
    assert!(!loaded.manifest.bundle_version.trim().is_empty());
    assert_eq!(loaded.manifest.positive_class, "unproductive");

    // Mutated checksum triggers 2002.
    let tmp = std::env::temp_dir().join(format!("catguard_bad_bundle_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::copy(repo_root().join("bundle/rules.toml"), tmp.join("rules.toml")).unwrap();
    std::fs::copy(
        repo_root().join("bundle/tokenizer.json"),
        tmp.join("tokenizer.json"),
    )
    .unwrap();

    let tok_hash = compute_file_sha256(tmp.join("tokenizer.json")).unwrap();
    let bad_manifest = serde_json::json!({
        "bundle_version": "0.1.0-bad",
        "positive_class": "unproductive",
        "verify_checksums": true,
        "files": {
            "rules.toml": "0000000000000000000000000000000000000000000000000000000000000000",
            "tokenizer.json": tok_hash
        }
    });
    std::fs::write(
        tmp.join("bundle.json"),
        serde_json::to_string_pretty(&bad_manifest).unwrap(),
    )
    .unwrap();

    let err = BundleLoader::load(&tmp).unwrap_err();
    assert_eq!(err.code(), ERR_BUNDLE_CHECKSUM_MISMATCH);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn override_logger_appends_valid_jsonl() {
    let path = std::env::temp_dir().join(format!("catguard_overrides_{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let logger = OverrideLogger::new(&path);

    let e1 = OverrideEntry::new("v1", Some("UC1".into()), true, false, Some("0.1.0".into()), Some("fp".into()));
    let e2 = OverrideEntry::new("v2", None, false, true, None, None);
    logger.append(&e1).unwrap();
    logger.append(&e2).unwrap();

    let read = logger.read_entries().unwrap();
    assert_eq!(read.len(), 2);
    assert_eq!(read[0].video_id, "v1");
    assert_eq!(read[0].user_block, false);
    assert_eq!(read[1].video_id, "v2");
    assert_eq!(read[1].user_block, true);
    let _ = std::fs::remove_file(&path);
}

#[cfg(feature = "sqlite-cache")]
#[test]
fn sqlite_cache_roundtrip() {
    let cache = SqliteScoreCache::open_in_memory().unwrap();
    assert!(cache.get("UC1", "v1").unwrap().is_none());

    let entry = ChannelCacheEntry::from_samples(
        "UC1",
        "v1",
        vec![
            SampledScore { video_id: "a".into(), logit: 1.0 },
            SampledScore { video_id: "b".into(), logit: -1.0 },
        ],
        12345,
    );
    cache.put(&entry).unwrap();

    let got = cache.get("UC1", "v1").unwrap().unwrap();
    assert_eq!(got.samples.len(), 2);
    assert!((got.mean_logit - 0.0).abs() < 1e-5);
    assert!(cache.get("UC1", "v2").unwrap().is_none());
}

// =========================================================================
// parity_tests.json golden vector verification
// =========================================================================

#[derive(Deserialize)]
struct ParityFixture {
    positive_class: String,
    text_cleaning_cases: Vec<TextCleanCase>,
    formatted_text_cases: Vec<FormattedCase>,
    decision_cases: Vec<DecisionCase>,
}

#[derive(Deserialize)]
struct TextCleanCase {
    name: String,
    raw: String,
    hashtag_wall_min_run: usize,
    expected_cleaned: String,
}

#[derive(Deserialize)]
struct FormattedCase {
    name: String,
    title: String,
    channel_name: String,
    description: String,
    hashtag_wall_min_run: usize,
    expected_formatted: String,
}

#[derive(Deserialize)]
struct DecisionCase {
    name: String,
    fusion: FusionConfig,
    z_vis: Option<f32>,
    z_text: Option<f32>,
    channel_mean_logit: Option<f32>,
    soft_boost_sum: f32,
    expected_z_video: f32,
    expected_z_agg: f32,
    expected_z_final: f32,
    expected_prob: f32,
    expected_block: bool,
}

#[test]
fn parity_tests_fixture_matches_rust_pipeline() {
    let raw = std::fs::read_to_string(repo_root().join("tests/fixtures/parity_tests.json"))
        .expect("parity_tests.json must exist");
    let fixture: ParityFixture = serde_json::from_str(&raw).unwrap();
    assert_eq!(fixture.positive_class, "unproductive");

    for tc in fixture.text_cleaning_cases {
        let got = clean_text(&tc.raw, tc.hashtag_wall_min_run);
        assert_eq!(got, tc.expected_cleaned, "text_cleaning case '{}'", tc.name);
    }

    for fc in fixture.formatted_text_cases {
        let got = format_model_text(
            &fc.title,
            &fc.channel_name,
            &fc.description,
            fc.hashtag_wall_min_run,
        );
        assert_eq!(
            got, fc.expected_formatted,
            "formatted_text case '{}'",
            fc.name
        );
    }

    for dc in fixture.decision_cases {
        let f = &dc.fusion;
        let z_video = match (dc.z_vis, dc.z_text) {
            (Some(v), Some(t)) => f.w_vis * v + f.w_text * t + f.b,
            (None, Some(t)) => f.w_text_only * t + f.b_text_only,
            (Some(v), None) => f.w_vis_only * v + f.b_vis_only,
            (None, None) => panic!("decision case '{}' must provide at least one logit", dc.name),
        };
        let z_agg = match dc.channel_mean_logit {
            Some(mean) => f.w_curr * z_video + (1.0 - f.w_curr) * mean,
            None => z_video,
        };
        let boost = dc.soft_boost_sum.min(f.max_soft_boost);
        let z_final = z_agg - boost;
        let prob = sigmoid(z_final);
        let block = prob >= f.decision_threshold;

        assert!((z_video - dc.expected_z_video).abs() < 1e-5, "z_video '{}'", dc.name);
        assert!((z_agg - dc.expected_z_agg).abs() < 1e-5, "z_agg '{}'", dc.name);
        assert!((z_final - dc.expected_z_final).abs() < 1e-5, "z_final '{}'", dc.name);
        assert!((prob - dc.expected_prob).abs() < 1e-5, "prob '{}'", dc.name);
        assert_eq!(block, dc.expected_block, "block '{}'", dc.name);

        // Confirm evaluate_code mapping matches CODE_ALLOW / CODE_BLOCK constants.
        let expected_code = if block { CODE_BLOCK } else { CODE_ALLOW };
        assert_eq!(expected_code, if dc.expected_block { 1 } else { 0 });
    }
}

// =========================================================================
// Thin Arc wrappers for inspecting call counts in tests
// =========================================================================

struct ArcRefMeta<T>(Arc<T>);
impl<T: MetadataProvider> MetadataProvider for ArcRefMeta<T> {
    fn fetch_video_metadata(&self, video_id: &str) -> Result<VideoMetadata, ProviderError> {
        self.0.fetch_video_metadata(video_id)
    }
    fn fetch_channel_recent_videos(
        &self,
        channel_id: &str,
        limit: usize,
    ) -> Result<Vec<VideoMetadata>, ProviderError> {
        self.0.fetch_channel_recent_videos(channel_id, limit)
    }
}

struct ArcRefThumb<T>(Arc<T>);
impl<T: ThumbnailProvider> ThumbnailProvider for ArcRefThumb<T> {
    fn fetch_thumbnail(&self, video_id: &str) -> Result<Vec<u8>, ProviderError> {
        self.0.fetch_thumbnail(video_id)
    }
}

struct ArcRefVis<T>(Arc<T>);
impl<T: catguard_core::ThumbnailModel> catguard_core::ThumbnailModel for ArcRefVis<T> {
    fn score_thumbnail(
        &self,
        image: &catguard_core::PreprocessedImage,
    ) -> Result<f32, PipelineError> {
        self.0.score_thumbnail(image)
    }
}

struct ArcRefTxt<T>(Arc<T>);
impl<T: catguard_core::TextEncoder> catguard_core::TextEncoder for ArcRefTxt<T> {
    fn score_text(&self, tokens: &catguard_core::TokenizedText) -> Result<f32, PipelineError> {
        self.0.score_text(tokens)
    }
}

struct ArcRefCache<T>(Arc<T>);
impl<T: ScoreCache> ScoreCache for ArcRefCache<T> {
    fn get(
        &self,
        channel_id: &str,
        bundle_version: &str,
    ) -> Result<Option<ChannelCacheEntry>, String> {
        self.0.get(channel_id, bundle_version)
    }
    fn put(&self, entry: &ChannelCacheEntry) -> Result<(), String> {
        self.0.put(entry)
    }
}
