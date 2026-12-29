# Portable Quote Challenges Format (Schema v2)

`challenges/challenges.json` defines a platform-independent, multi-quote challenge bank reusable across Desktop Guardian (Windows/Rust) and future companion apps (e.g., Android/Kotlin via UniFFI or JSON parser).

In Desktop Guardian, `guard-service.exe` embeds `challenges/challenges.json` (lightweight JSON **text metadata only** — never audio binaries) at compile time via `include_str!`. Editing a loose copy on disk after building does **not** weaken active challenges.

## Curated Public-Domain Quote Bank (`338` Verbatim Quotes)

Extracted reproducibly via [`scripts/build_quote_bank.py`](../scripts/build_quote_bank.py) from verified public-domain sources (cached locally under gitignored `scripts/.cache/sources/`), curated strictly around **motivation, salvation, overcoming great difficulty, redemption, the heart, and sacrifice**:

| Category | Count | Source Edition(s) |
| --- | ---: | --- |
| `bible` | 187 | **World English Bible (WEB)** (`TehShrike/world-english-bible` JSON, with `Yahweh`/`Yah` normalized to `God`) — Job, Proverbs, Psalms, Ecclesiastes, Isaiah, Lamentations, Deuteronomy, Joshua, Micah, Matthew, Luke, John, Romans, 1 & 2 Corinthians, Galatians, Ephesians, Philippians, Colossians, 1 Thessalonians, 2 Timothy, Hebrews, James, 1 Peter, 1 John |
| `stoic` | 41 | **Marcus Aurelius**, *Meditations* (George Long, PG `#15877`, `19`), **Seneca**, *Minor Dialogues* (Aubrey Stewart, PG `#64576`, `12`), **Epictetus**, *Discourses* (George Long, PG `#10661`, `6`) & *The Enchiridion* (Thomas Wentworth Higginson, PG `#45109`, `4`) |
| `dostoevsky` | 34 | **Fyodor Dostoevsky** (Constance Garnett, quality-first selections on redemption, love, suffering, sacrifice, and the heart) — *The Brothers Karamazov* (`#28054`, `31`), *Crime and Punishment* (`#2554`, `3`) |
| `western_classic` | 76 | **St. Augustine** (*Confessions* `#3296`, `13`), **Thomas à Kempis** (*Imitation of Christ* `#1653`, `22`), **Blaise Pascal** (*Pensées* `#18269`, `8`), **Boethius** (*Consolation of Philosophy* `#14328`, `2`), **Ralph Waldo Emerson** (*Essays: First Series* `#2944`, `4` & *Essays: Second Series* `#2945`, `2`), **James Allen** (*As a Man Thinketh* `#4507`, `14`), **Samuel Smiles** (*Self-Help* `#935`, `10`), **Plato** (*Republic* `#1497`, `1`) |

Validation:

```powershell
python scripts/build_quote_bank.py --validate
```

Every quote is 12–65 words, normalized to clean ASCII for TTS and typing, deduplicated by normalized text hash, verified verbatim against its recorded source file, and pre-split into **3 balanced typing segments** on word/clause boundaries (minimum 3 words per segment).

## Session & Selection Rules

- **First quote rule:** The first quote of **every** session is strictly from `"bible"`.
- **Anti-repetition & rotation:** Subsequent quotes in the session are distinct, rotate across categories (`bible`, `stoic`, `dostoevsky`, `western_classic`), and avoid the last **75** completed quote IDs (persisted in HMAC-signed `<DataDir>\quote_history.json`).
- **Action quote counts (all 7 existing actions preserved):**
  - `pause`: **4 quotes minimum**; automatically bumps to **5 quotes** if any of the first 4 is `"short"` (`< 22` words) **OR** total words across the 4 `< 100`.
  - `uninstall`: **7 distinct quotes** (first from `"bible"`).
  - `disable_youtube_guard`: **2 quotes**.
  - `remove_domain`, `remove_url_path`: **5 quotes** (first from `"bible"`).
  - `remove_keyword`, `quit_tray`: **1 quote** (first from `"bible"`).
- **Per-quote step flow (`ChallengeStep`):**
  1. `ListenAudio` — plays pre-rendered James clip on demand (with **Replay Audio** button; missing/bad-checksum clips fall back cleanly to visual display without soft-locking).
  2. `TypeSegment` (×3) — anti-copy-paste input (`Ctrl+V/C/X`, `Shift/Ctrl+Insert`, drag-drop, context menus blocked). Default tolerant validation: `case_sensitive: false`, `normalize_whitespace: true`, `normalize_punctuation: true` (curly quotes/apostrophes/dashes normalized), proportional Levenshtein typo tolerance (`0` for `< 10` chars, `1` for `10–45` chars, `2` for `> 45` chars), strictly rejecting skipped words and gibberish.
  3. `Cooldown` — disabled by default (`segment_cooldown_seconds: 0`, no wait between segments or quotes; still supported if a non-zero value is configured).
  4. `SpeakQuote` — pluggable `SpeechVerifier` trait (offline Moonshine v2 EN + Silero VAD v5 inside `guard-gui.exe`; Android `SpeechRecognizer`-ready). Default spoken match threshold is **`0.72`** (lowered from `0.82` to accommodate accented speakers cleanly). Skipping adds **+1 extra distinct quote ONCE per session** (`mic_skip_extra_quote_mode: "once_per_session"` — e.g., a 5-quote pause becomes **6 quotes total**, never 10).
  5. `ExternalProof` *(disabled by default)* — reserved smartwatch hook (`WearOsSmartwatch`: `steps`, `heart_rate_cooldown`, `wrist_confirm`, `voice_confirm`), signed via HMAC-SHA256 with the challenge nonce and verified server-side in `guard-service.exe`.

## Per-Quote Explanations & Inspirational Artwork Gallery

- **Explanations (`challenges/quote_explanations.json`):** Every one of the `338` quotes carries a concise, tailored 1–2 sentence explanation (embedded into `challenges/challenges.json` metadata only, zero audio re-rendering needed). In `guard-gui.exe`, click **Show Explanation ▾** / **Hide Explanation ▴** directly beneath any quote.
- **Public-domain artworks (`challenges/artworks/`, `2.48 MB` total):** Fetched reproducibly via [`scripts/fetch_artworks.py`](../scripts/fetch_artworks.py) from Wikimedia Commons and verified against committed [`challenges/artworks_manifest.json`](./artworks_manifest.json) (20 compact WebP Western masterpieces: Caspar David Friedrich's *Wanderer above the Sea of Fog* and *The Cross in the Mountains (Tetschen Altar)*, Rembrandt's *The Return of the Prodigal Son* and *The Storm on the Sea of Galilee*, Aivazovsky's *The Ninth Wave*, Van Gogh's *The Starry Night*, Michelangelo's *The Creation of Adam*, Raphael's *The School of Athens* and *The Transfiguration*, Caravaggio's *The Calling of Saint Matthew*, Thomas Cole's *The Voyage of Life: Manhood* and *The Voyage of Life: Youth*, Emanuel Leutze's *Washington Crossing the Delaware*, Frederic Edwin Church's *The Heart of the Andes*, Jacques-Louis David's *Napoleon Crossing the Alps* and *Oath of the Horatii*, William Holman Hunt's *The Light of the World*, Bierstadt's *The Rocky Mountains, Lander's Peak* and *Among the Sierra Nevada, California*, and Turner's *The Fighting Temeraire*). `guard-gui.exe` decodes **at most one** active painting at a time on demand (with SHA-256 verification and silent fallback if missing), displays it across all steps of the active quote, and `guard-service.exe` never links `image` or loads artworks.

```powershell
python scripts/fetch_artworks.py           # Download & convert 20 artworks to WebP
python scripts/fetch_artworks.py --verify  # Verify SHA-256 hashes against manifest
```

## Pre-Rendered Audio Pack (`challenges/audio/`)

- **Generator:** [`scripts/build_quote_audio.py`](../scripts/build_quote_audio.py) running in an isolated venv (`models/supertonic3/.venv`; never touches `productivity_cat_guard` or `catguard_pipeline`).
- **Model:** `supertone-oss-archive/supertonic-3` (full-precision non-quantized ONNX, pinned revision `aafc6e32416a594460b32413efc49d7fe4ce6d46`), voice **`M2.json` ("James")**, `lang="en"`, `speed=0.9`, native `44.1 kHz` mono, `total_step=16`, loudness-normalized to **`-16 LUFS` / `-1.0 dBFS` true peak**.
- **License / Attribution:** Supertonic 3 model weights are distributed under **BigScience OpenRAIL-M** (`models/supertonic3/weights/LICENSE`). Disclose that spoken quotes are AI-synthesized when distributing audio packs, and observe OpenRAIL-M use restrictions.
- **Codec decision — Ogg Vorbis (`q5`, 44.1 kHz mono, zero resampling):**
  - Chosen over Ogg Opus because `rodio v0.23` + `symphonia v0.5.5` (`symphonia-format-ogg`, `symphonia-codec-vorbis`) decodes Ogg Vorbis in **100% pure Rust** offline on Windows MSVC with zero fragile native `libopus`/`cmake` toolchain dependencies, and Android decodes Ogg Vorbis natively.
- **Manifest & Git hygiene:** Binary clips (`challenges/audio/*.ogg`) and model weights (`models/supertonic3/`) are gitignored; `challenges/audio_manifest.json` (SHA-256 checksums, durations, sizes, synthesis parameters) is committed to Git. `scripts/install.ps1` copies `challenges\audio\` into `<InstallDir>\challenges\audio\` when present.
- **Streaming in `guard-gui.exe`:** Never loads the full audio pack into RAM. Loads/verifies only the active quote clip on demand (~100–200 KB compressed), asynchronously prefetches the next quote during typing/cooldown, and drops buffers immediately when moving on or closing. `guard-service.exe` loads **zero** audio.
- **A/B Sample Folder:** `challenges/audio/samples/` retains 9 sample clips (1 Bible, 1 Meditations, 1 Dostoevsky × `total_step` `10`, `12`, `16`) for listening comparisons.

### Reproducing / Verifying Audio

```powershell
# 1. A/B samples only (steps 10, 12, 16)
models\supertonic3\.venv\Scripts\python.exe scripts\build_quote_audio.py --sample-only

# 2. Full batch render (resumable)
models\supertonic3\.venv\Scripts\python.exe scripts\build_quote_audio.py --total-step 16 --workers 6 --intra-op-threads 2 --resume

# 3. Verify every clip exists, decodes, >0.5s, 44.1 kHz mono, non-silent, SHA-256 matches manifest
models\supertonic3\.venv\Scripts\python.exe scripts\build_quote_audio.py --verify
```

### Final Pack Metrics

- **Verified clips:** `338 / 338` Ogg Vorbis (`.ogg`), 44.1 kHz mono, `libvorbis -q:a 5`, `-16 LUFS` / `-1.0 dBFS` TP
- **Total pack size:** **`47.90 MB`** (~145 KB average per clip; **`0` bytes** embedded in `guard-service.exe`)
- **Total audio duration:** **`71.5 minutes`**
- **Synthesis config:** `supertone-oss-archive/supertonic-3` @ `aafc6e32416a594460b32413efc49d7fe4ce6d46`, `M2.json` ("James"), `lang="en"`, `speed=0.9`, `total_step=16`
- **Incremental rebuild:** `251` verified clips reused (`7` in-place + `244` staged/renamed by text hash), `87` newly rendered in `1m 54s` (`6` parallel workers, `intra_op=2`), `16` stale `.ogg` files cleaned
- **Verification:** `build_quote_audio.py --verify` **PASS** (SHA-256, decode, `>0.5s`, 44.1 kHz mono, non-silent)
- **Measured runtime RAM (idle, `--no-youtube-guard`):**
  - `guard-service.exe`: **1.84 MB Private** (`23.62 MB` Working Set; image maps embedded `lingua` en/es/it models, zero audio/Supertonic 3 weights)
  - `guard-gui.exe` (on-demand dashboard, exits on close): **72.64 MB Working Set** (`76.22 MB` Private; `glow`/OpenGL + runtime Georgia system font)

## Offline Microphone Quote Verification (`challenges/stt_models/`)

Windows microphone verification lives strictly inside `guard-gui.exe` (gated behind Cargo feature `default = ["local-stt"]`). `guard-service.exe`, `guard-watchdog.exe`, and `guard-tray.exe` contain **zero** STT dependencies or model weights.

### Models & Licenses (`136.97 MB` total)

Fetched reproducibly via [`scripts/fetch_stt_models.py`](../scripts/fetch_stt_models.py) from `k2-fsa/sherpa-onnx` release tag `asr-models`, with SHA-256 hashes recorded in committed [`challenges/stt_manifest.json`](./stt_manifest.json):

| Component | File(s) | Size | License |
| --- | --- | ---: | --- |
| **Moonshine v2 English** (quantized `.ort`, packaged upstream as `sherpa-onnx-moonshine-base-en-quantized-2026-02-27`) | `moonshine-v2-en/encoder_model.ort` (29.88 MB), `decoder_model_merged.ort` (104.36 MB), `tokens.txt` (0.52 MB), `LICENSE` | `134.77 MB` | **MIT** |
| **Silero VAD v5** (16 kHz, 512-sample / 32 ms frames) | `silero_vad_v5.onnx` | `2.21 MB` | **MIT** |

```powershell
# Download & verify models locally (gitignored under challenges/stt_models/)
python scripts/fetch_stt_models.py

# Verify SHA-256 hashes only
python scripts/fetch_stt_models.py --verify
```

### Runtime Isolation (`onnxruntime.dll` Safety)

`sherpa-onnx` v2.0.4 uses default **`static`** linking on `x86_64-pc-windows-msvc` (`sherpa-onnx-v2.0.4-win-x64-static-MT-Release-lib.tar.bz2`), linking `sherpa-onnx` and its ONNX Runtime statically **inside `guard-gui.exe`**. It does **not** copy, overwrite, or load any DLL alongside `guard-service.exe`'s `onnxruntime.dll` v1.20.1.

### Windows Microphone Permission

If recording fails to open or reports permission denied, check **Windows Settings → Privacy & security → Microphone** and ensure **Let desktop apps access your microphone** is enabled. If no microphone is present or models are missing/corrupt, the UI fails gracefully and highlights **Skip — No Microphone (+1 extra quote)**.

### Android Porting Guide (`SpeechRecognizer`)

Future Android companion builds do **not** bundle Moonshine or `sherpa-onnx`. Instead:

1. Prefer `SpeechRecognizer.createOnDeviceSpeechRecognizer(context)` on **Android API 31+** (falling back to `SpeechRecognizer.createSpeechRecognizer(context)` on older versions or when on-device packs are unavailable).
2. Populate `TranscriptionOutput { transcript, speech_duration_ms, total_recording_ms, vad_speech_ratio: None, engine_name: "android-speech-recognizer" }`.
3. Pass it directly into the platform-agnostic pure-Rust verifier `shared::speech_verify::verify_spoken_quote(expected_text, reference_duration_ms, &output, &config)` (via UniFFI or matching Kotlin port) to get `passed`, `matched_ratio`, `failure_reason`, and per-word `word_diffs`.
