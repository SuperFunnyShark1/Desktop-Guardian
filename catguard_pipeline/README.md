# catguard_pipeline

Standalone, OS-independent Rust workspace implementing the core decision and preprocessing pipeline (`catguard_core`) and local test CLI (`catguard_cli`) for CatGuard, a YouTube productivity guard.

Ships with a default deterministic **mock inference backend** so every rule, preprocessing step, retry, cache, parity test, and error path compiles and runs offline immediately before real `MobileNetV3-Small` and `all-MiniLM-L6-v2` models are dropped in.

## Workspace Layout

```text
catguard_pipeline/
├── Cargo.toml
├── catguard_core/
│   ├── Cargo.toml
│   ├── src/
│   │   ├── lib.rs
│   │   ├── error.rs            # PipelineError + stable numeric codes (1001-1004, 2001-2005)
│   │   ├── models.rs           # Inputs, BundleManifest, PipelineConfig, EvalOutcome, Reason
│   │   ├── rules.rs            # rules.toml loader, Tier-1 fuzzy matching, Tier-2 boosts, overrides
│   │   ├── preprocess.rs       # 6-step text cleaning, emoji strip, WordPiece, 224x224 letterbox/squash
│   │   ├── traits.rs           # Metadata/Thumbnail/Model/Encoder/Cache traits
│   │   ├── backends/           # mock (default), ort_backend (onnx), litert_backend (litert)
│   │   ├── cache.rs            # InMemoryScoreCache + SqliteScoreCache (sqlite-cache)
│   │   ├── override_log.rs     # Append-only JSONL mistake/override logger
│   │   ├── bundle.rs           # bundle.json loader + SHA-256 verification
│   │   └── pipeline.rs         # Exact 8-step decision orchestrator
│   └── tests/
│       └── parity_and_integration.rs
├── catguard_cli/
│   ├── src/main.rs             # Subcommands: eval, check-bundle, test-rules, override
│   └── tests/cli_smoke.rs
├── bundle/
│   ├── bundle.json             # Starter manifest with verified SHA-256 digests
│   ├── rules.toml              # Starter safety/utility allowlist, boosts, overrides
│   └── tokenizer.json          # Minimal offline WordPiece vocabulary
├── tests/fixtures/
│   ├── tokenizer.json
│   └── parity_tests.json       # Synthetic Python-vs-Rust parity fixture
└── docs/
    ├── EXPORT_SCHEMA.md        # Tensor shapes, sign convention, preprocessing & parity schema
    └── AGENT_HANDOFF.md        # Windows direct link & Android cdylib/UniFFI handoff
```

## Feature Flags (`catguard_core`)

- `default = ["mock-backend", "sqlite-cache"]`
- `mock-backend`: deterministic mock CNN and text encoder
- `sqlite-cache`: bundled `rusqlite` channel score cache
- `onnx`: optional `ort` 2.x backend (`load-dynamic`) for Windows / optional Android
- `litert`: optional `google-ai-edge-litert` `CompiledModel` adapter stub (no native SDK needed to compile)
- `lingua-detect`: optional compact `lingua` detector restricted to `[English, Spanish, Italian]` (`default-features = false`)
- `opus-mt`: optional lazy-loading CPU `OpusMtTranslator` (depends on `onnx`)

## Bundled Translation Models (`es_en` & `it_en`)

Quantized (`QUInt8` MatMul) ONNX encoder/decoder models from `Helsinki-NLP/opus-mt-es-en` and `Helsinki-NLP/opus-mt-it-en` are already exported, verified, and bundled under `bundle/translation/{es_en,it_en}/` (each containing `encoder_model.onnx`, `decoder_model.onnx`, `decoder_with_past_model.onnx`, `opus_config.json`, `source_unigram.json`, and `target_vocab.json`).

`scripts/export_opus_mt.py` is kept only if you need to re-export or regenerate `tests/fixtures/translation_parity.json` later.

## Quick Start

```powershell
# Run all unit, parity, integration, and CLI smoke tests (offline default features)
cargo test --workspace

# Run with language detection and full Opus-MT parity tests
cargo test --workspace --features lingua-detect
cargo test --workspace --features onnx,lingua-detect,opus-mt -- --nocapture

# Detect language or translate directly via CLI
cargo run -p catguard_cli --features lingua-detect -- detect-lang --text "Cómo reparar un enchufe en casa"
cargo run -p catguard_cli --features onnx,lingua-detect,opus-mt -- translate --lang es --text "Tutorial de Rust y ESP32 paso a paso"
```

# Build optimized release binaries
cargo build --release --workspace

# Check feature flag combinations
cargo check -p catguard_core --no-default-features --features mock-backend
cargo check -p catguard_core --features litert
cargo check -p catguard_core --features onnx
```

## CLI Usage

```powershell
# Verify bundle.json, SHA-256 checksums, rules.toml, and tokenizer.json
cargo run -p catguard_cli -- check-bundle --bundle bundle

# Test rules.toml matching (Tier-1, channel overrides, Tier-2 soft boosts)
cargo run -p catguard_cli -- test-rules --rules bundle/rules.toml --title "ashtma attack first aid"

# Evaluate a video with debug JSON output
# Exit codes: 0 = allow, 1 = block, 2 = 1xxx provider error, 3 = 2xxx bundle/model error
cargo run -p catguard_cli -- eval --bundle bundle --video-id demo1 --title "python🔥guide" --debug

# Append a manual override / mistake record
cargo run -p catguard_cli -- override --log overrides.jsonl --video-id demo1 --predicted-block true --user-block false --note "false positive"
```

## Desktop Guardian Integration

Desktop Guardian links `catguard_core` directly from `crates/service` (`default-features = false, features = ["onnx", "sqlite-cache"]`):

- `crates/service/src/youtube_fetch.rs` implements `MetadataProvider` and `ThumbnailProvider` using Windows native WinHTTP (`/watch?v=...&hl=en`, `/feeds/videos.xml?channel_id=...`, `i.ytimg.com`).
- `crates/service/src/youtube_guard.rs` verifies the bundle asynchronously, loads `thumbnail_cnn.onnx` (`pixel_values`) and `text_encoder.onnx` (`input_ids`, `attention_mask`, `token_type_ids`) with the full official Microsoft `onnxruntime.dll` v1.20.1 (IR 10 + all CPU kernels; Edge WebView2's DLL strips `GatherND(13)`/`NchwcConv`, System32 v1.17 rejects IR 10), caches channel context in `catguard_cache.sqlite`, and returns `ALLOW` / `BLOCK` verdicts over Named Pipe IPC.
- `crates/tray/src/keyword_watcher.rs` detects YouTube video URLs in supported browsers and progressively blocks unproductive videos (Browser Back → `Ctrl+W` → `WM_CLOSE`).

## Dropping In Real Models Later

See [docs/EXPORT_SCHEMA.md](docs/EXPORT_SCHEMA.md) for tensor shapes, sign convention (`positive_class = "unproductive"`), exact preprocessing constants, and `parity_tests.json` schema.
See [docs/AGENT_HANDOFF.md](docs/AGENT_HANDOFF.md) for Windows and Android integration steps.
