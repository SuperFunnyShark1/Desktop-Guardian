# Agent Handoff: Integrating `catguard_core` on Windows & Android

`catguard_core` contains zero UI, scraping, or OS-specific code. Platform host apps supply two host traits (`MetadataProvider`, `ThumbnailProvider`), choose an inference backend (`mock`, `onnx`, or `litert`), and pick a cache (`InMemoryScoreCache` or `SqliteScoreCache`).

## Windows Host Integration (Direct Crate Link)

1. Depend on `catguard_core` directly via path dependency in the Windows Rust crate:
   ```toml
   catguard_core = { path = "../catguard_pipeline/catguard_core", default-features = false, features = ["onnx", "sqlite-cache"] }
   ```
2. Implement `MetadataProvider` and `ThumbnailProvider` using your existing Windows fetcher/HTTP client (returning `ProviderError::Timeout`, `NetworkOrTransient`, `InvalidData`, or `NotFound`).
3. Load the verified bundle via `BundleLoader::load(bundle_dir)?` (fails with code `2002` on SHA-256 mismatch).
4. Initialize ONNX Runtime once at startup (`ort::init_from("onnxruntime.dll")?.build()?`) and construct `OrtThumbnailModel` + `OrtTextEncoder` with `image_layout = "nchw"`.
5. Open `SqliteScoreCache::open(cache_db_path)?` and pass everything into `CatGuardPipeline::from_bundle(...)`.
6. Call `pipeline.evaluate(&video_id)` (or `evaluate_with_debug` for structured logs) and handle `1xxx` / `2xxx` error codes explicitly (e.g., surface error / fail-safe policy in host app).

## Android Host Integration (`cdylib` / UniFFI)

1. Create a thin wrapper crate (e.g., `catguard_android`) with `crate-type = ["cdylib"]` depending on:
   ```toml
   catguard_core = { path = "../catguard_pipeline/catguard_core", default-features = false, features = ["litert", "sqlite-cache"] }
   ```
   - `tokenizers 1.0.0` is pure Rust (no legacy `onig` C dependency), so NDK cross-compilation stays clean.
   - `rusqlite` uses `bundled` SQLite.
2. Expose a minimal FFI/UniFFI surface:
   - Option A (C ABI): call `pipeline.evaluate_code(video_id) -> i32` (`0` = allow, `1` = block, `>= 1000` = `PipelineError::code()`).
   - Option B (UniFFI): wrap `CatGuardPipeline` behind a Kotlin-facing object whose `MetadataProvider` / `ThumbnailProvider` callbacks delegate to Kotlin OkHttp/Cronet.
3. **Android Language Detection & Translation (ML Kit):**
   - Build Android **without** `opus-mt` (and optionally without `lingua-detect`) so APK size stays small and no Opus-MT ONNX models are bundled on mobile.
   - Implement `LanguageDetector` and `TextTranslator` in Kotlin using **ML Kit Language ID** (`language-id`) and **ML Kit On-Device Translation** (`translate`), wired into `CatGuardPipeline` through the exact same traits via UniFFI.
   - Call `Process.setThreadPriority(Process.THREAD_PRIORITY_BACKGROUND)` on the inference/translation worker thread so foreground UI stays smooth.
4. Wire `google-ai-edge-litert` `CompiledModel` calls inside `catguard_core/src/backends/litert_backend.rs` using `image_layout = "nhwc"` in `bundle.json`.
5. Check `docs/EXPORT_SCHEMA.md` and run `cargo test --workspace` with the real `parity_tests.json` before cutting an AAR.

## Error Code Contract (All Platforms)

| Code | Variant | Meaning |
| --- | --- | --- |
| `0` | `Ok(false)` | Allow (productive) |
| `1` | `Ok(true)` | Block (unproductive) |
| `1001` | `MetadataFetchFailed` | Failed on both attempts |
| `1002` | `MetadataTimeout` | Timed out on both attempts |
| `1003` | `MetadataInvalid` | Required metadata fields empty/malformed after retry |
| `1004` | `ChannelVideosFetchFailed` | Channel recent videos failed on both attempts (`abort_on_channel_list_failure = true`) |
| `2001` | `BundleLoadFailed` | Missing/malformed `bundle.json` or manifest file |
| `2002` | `BundleChecksumMismatch` | SHA-256 mismatch on a listed bundle file |
| `2003` | `RulesLoadFailed` | Missing/malformed `rules.toml` |
| `2004` | `TokenizerError` | Tokenizer load or encode failure |
| `2005` | `InferenceError` | Model load, tensor shape, or non-finite logit error |
