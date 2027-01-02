# Desktop Guardian — Progress

## Completed: Phases 1–5

### Phases 1–4 Summary
- 4-crate core workspace (`shared`, `service`, `watchdog`, `client`) with domain normalizer, idempotent IPv4/IPv6/`www.` `hosts` patcher, ACL-preserving `ReplaceFileW` + retries, HMAC-SHA256 config/backup/`stand-down.json`, DoH disable policies (Chrome, Edge, Brave, Vivaldi, Firefox `Locked = 1`), Steam `steam.exe` watcher (`localconfig.vdf` untouched), overlapped Named Pipe server with SDDL security, Windows Services (`windows-service` v0.8.1), watchdog auto-restart, and opt-in `-Harden`.
- Live Phase 3 and Phase 4 non-hardened release tests passed on host (non-admin IPC, Vivaldi Private window blocked with `ERR_ADDRESS_INVALID`, watchdog restart, HMAC uninstall stand-down, clean uninstall).

### Phase 5 — Portable Challenges, Tray GUI, Safe DNS & Packaging
- **Script Polish & `Cargo.lock` Check**
  - Verified `Cargo.lock` exists and is not ignored in `.gitignore`.
  - Confirmed zero `&&` operators in `scripts/install.ps1` and `scripts/uninstall.ps1` (Windows PowerShell 5.1 compatible; all `icacls.exe` calls run separately).
  - `scripts/uninstall.ps1` resets child ACLs (`/reset /T /C`) under `InstallDir` and `DataDir` before removing `LocalSystem`-owned files, stops `guard-tray`, and removes the `HKLM` `Run` entry.
- **Portable `challenges/` Folder (`challenges/challenges.json`, `challenges/README.md`, `crates/shared/src/challenge.rs`)**
  - Created schema v1 JSON bank covering `pause`, `remove_domain`, and `uninstall` with `min_seconds`, `case_sensitive`, and `normalize_whitespace`.
  - Embedded into `guard-service.exe` at compile time via `include_str!` (`JsonBankChallenge::embedded()`).
  - Enforced `min_seconds` inside `ChallengeManager::verify_and_consume` (early submissions return remaining wait time without consuming the pending challenge).
  - Updated `guard-client.exe` to display challenge titles, `min_seconds` notices, and allow retrying after waiting.
- **Lightweight Tray GUI (`crates/tray` -> `guard-tray.exe`)**
  - Compiled with `#![windows_subsystem = "windows"]` (no console flash), `tray-icon = "0.28.0"`, and native Win32 controls (no Electron/WebView2/eframe/wgpu).
  - Wires `TrayIconEvent` and `MenuEvent` handlers via `PostMessageW` custom `WM_APP` messages waking `GetMessageW` directly.
  - Menu items: `Status`, `Add Domain...` (comma/newline-separated, normalization/wildcard feedback, no challenge), `Pause Protection...` (prompts duration `1..=1440` before challenge so token stays action-scoped), `Remove Domain...` (editable combobox picker + challenge), `Uninstall...` (challenge -> `stand-down.json` -> elevated `uninstall.ps1` via `ShellExecuteW("runas")`), and `Quit Tray`.
  - Challenge dialog renders prompt in a static non-selectable label, subclasses `EDIT` via `SetWindowSubclass` (blocks `WM_PASTE`, `WM_CUT`, `WM_COPY`, `WM_CONTEXTMENU`, `WM_DROPFILES`, `Ctrl+V/C/X`, `Shift+Insert`, `Ctrl+Insert`, control chars `0x03`/`0x16`/`0x18`), disables drag-drop (`DragAcceptFiles(..., 0)`), and displays a live `min_seconds` timer keeping `Submit` disabled until elapsed.
  - Registered under `HKLM\Software\Microsoft\Windows\CurrentVersion\Run` (`DesktopGuardianTray`, length `50 < 260`) in `install.ps1` and removed in `uninstall.ps1`.
- **Optional Adult-Filtering DNS Layer (`-EnableSafeDns` / `-RemoveSafeDns`)**
  - Verified CleanBrowsing DNS resolvers:
    - `Adult` (default): `185.228.168.10`, `185.228.169.11` / `2a0d:2a00:1::1`, `2a0d:2a00:2::1` (`adult-filter-dns.cleanbrowsing.org`)
    - `Family`: `185.228.168.168`, `185.228.169.168` / `2a0d:2a00:1::`, `2a0d:2a00:2::` (`family-filter-dns.cleanbrowsing.org`)
  - Opt-in only (not run live during build/test); reverted via `uninstall.ps1 -RemoveSafeDns`.
- **Release Packaging & README (`.github/workflows/release.yml`, `README.md`)**
  - Builds all 4 binaries (`guard-service.exe`, `guard-watchdog.exe`, `guard-client.exe`, `guard-tray.exe`), bundles them with `scripts/`, `challenges/`, and `README.md` into a `.zip`, generates `SHA256SUMS.txt`, and publishes both on `v*` tags.
  - Updated `README.md` keeping the private `SuperFunnyShark1/Desktop-Guardian` `gh release download` snippet and exact Emergency Recovery `sc.exe sdset` / `icacls` commands matching `install.ps1` and `uninstall.ps1`.

## Verification

- `cargo test --workspace --offline`: **33 passed, 0 failed, 1 ignored** (`19` in `shared`, `9` in `service`, `3` in `tray`, `2` in `watchdog`).
  - Ignored test: `doh_policy::tests::hkcu_sandbox_enforce_idempotent_and_restores_tamper`.
- `cargo build --release --workspace --offline`: **0 warnings**, completed in 11.49 s.
- PowerShell AST syntax checks passed on `scripts/install.ps1` and `scripts/uninstall.ps1`; confirmed zero `&&` operators.
- `challenges/challenges.json` validated (`schema_version=1`, 2 entries covering all actions).
- `-DryRun` checks verified (`-Harden` and `-EnableSafeDns` were **not** executed live on host):
  - `scripts/install.ps1 -DryRun -Enforce -Start -EnableSafeDns -Harden`
  - `scripts/install.ps1 -DryRun -EnableSafeDns -SafeDnsProfile Family`
  - `scripts/uninstall.ps1 -DryRun -RemoveManagedHosts -RemoveDoHPolicies -RemoveSafeDns -RemoveData`

### Steam-Inspired `guard-gui.exe` Dashboard & Service Exit Diagnostics
- Split tray launcher (`crates/tray` -> `guard-tray.exe`) and on-demand dashboard (`crates/gui` -> `guard-gui.exe`, `eframe`/`egui` v0.31 `glow` backend, exits on close).
- Generated `assets/icon_64.rgba` (16 KB) for a sharp Overview hero cat icon; embedded `assets/app_icon.ico` + `PerMonitorV2` manifest via `crates/gui/build.rs`.
- Left sidebar views: `Overview`, `Add Domain`, `Blocked Sites`, `Pause`, `Uninstall`, and in-window anti-copy-paste `Challenge` view with live `min_seconds` progress bar.
- Background worker thread (`crates/gui/src/ipc_worker.rs`) handles all Named Pipe IPC asynchronously with inline `os error 2` troubleshooting.
- Added panic hooks, full SCM control event logging, and explicit exit-reason logging to `crates/service/src/main.rs` and `crates/watchdog/src/main.rs`.
- Updated `Cargo.toml`, `scripts/install.ps1`, `scripts/uninstall.ps1`, `.github/workflows/release.yml`, and `README.md`.
- Verified: `cargo test --workspace --offline` (all passing), `cargo build --release --workspace --offline` (0 warnings), PowerShell AST + `-DryRun` checks passed. No `-Harden`, `-EnableSafeDns`, or running service changes were executed.

### Phase 6 — Bulk Blocklist Import, SafeSearch/DNS Check & Browser Keyword Watcher
- **Bulk domain list import (`crates/shared/src/list_import.rs`, `service`, `client`, `gui`)**
  - Streaming parser supporting plain domain lists and standard `hosts`-format files (strips `#` comments, `0.0.0.0`/`127.0.0.1`/`::`/`::1` prefixes, inline comments, whitespace; normalizes, deduplicates, skips invalid/wildcards).
  - `ImportDomains` IPC request (no challenge, chunked by `IMPORT_CHUNK_SIZE = 250` under the 64 KB pipe cap), default cap `10,000` total domains, and `Dnscache` slowdown warning recommending `-EnableSafeDns` / NextDNS / Control D for 100k+ lists.
  - Added `guard-client.exe import-list <path> [--max-domains <n>]` and GUI `Import List...` button (`GetOpenFileNameW`) with progress bar and summary chips on the `Add Domain` page.
- **DNS resolver check & opt-in SafeSearch policies (`crates/service/src/dns_check.rs`, `crates/service/src/doh_policy.rs`, scripts)**
  - `dns_check` parses `ipconfig /all` (no window flash) to report CleanBrowsing Adult/Family filtering, mixed DNS (DHCP drift), or unfiltered/DHCP DNS in `status` and the GUI `Overview` DNS Resolver card.
  - Added opt-in `--enforce-safesearch` / `--youtube-restrict <1|2>` (`-EnableSafeSearch` / `-YouTubeRestrict` in `scripts/install.ps1`) setting Chromium-only `ForceGoogleSafeSearch = 1` and `ForceYouTubeRestrict = 2|1` (Chrome, Edge, Brave, Vivaldi). Explicitly documented that Firefox has no native SafeSearch registry policy.
  - `scripts/uninstall.ps1 -RemoveDoHPolicies` removes `ForceGoogleSafeSearch` and `ForceYouTubeRestrict` alongside DoH keys.
- **Browser keyword watcher (`crates/shared/src/keywords.rs`, `crates/tray/src/keyword_watcher.rs`, `gui`, `client`)**
  - Session 1 watcher polls every ~500 ms **only** when the foreground window belongs to an allowlisted browser (`chrome.exe`, `msedge.exe`, `brave.exe`, `vivaldi.exe`, `firefox.exe`, `opera.exe`), reading the address bar via `IUIAutomation` (with `GetWindowTextW` fallback). **No `WH_KEYBOARD_LL` global keyboard hook.**
  - HMAC-protected `blocked_keywords` stored in `blocklist.json` (no unremovable hardcoded words); ASCII word-boundary matching; 2.5 s per-HWND cooldown; posts `WM_CLOSE` to matching browser windows only and logs to `%TEMP%\guard-tray.log`.
  - Added `keywords`, `add-keyword`, `remove-keyword` CLI commands, GUI `Keywords` sidebar page (challenge-gated removal), and challenge-gated `Quit Tray` via `guard-gui.exe --quit-tray` (`WM_DG_AUTHORIZED_QUIT`) when protection is active.
- **Verification**
  - `cargo test --workspace --offline`: **43 passed, 0 failed, 1 ignored** (`24` shared, `12` service + `1` ignored, `3` gui, `2` tray, `2` watchdog).
  - `cargo build --release --workspace --offline`: **0 warnings** (`guard-service.exe` 670.5 KB, `guard-watchdog.exe` 254.5 KB, `guard-client.exe` 399.5 KB, `guard-tray.exe` 602 KB, `guard-gui.exe` 3.94 MB).
  - PowerShell AST syntax checks passed with zero `&&` operators; `-DryRun` verified for both `scripts/install.ps1` (with `-EnableSafeDns -EnableSafeSearch -YouTubeRestrict 2 -Harden`) and `scripts/uninstall.ps1`. No `-Harden`, `-EnableSafeDns`, `-EnableSafeSearch`, or live service changes were executed.

### Phase 7 — Anti-Tor & Bypass Protection
- **`LocalSystem` blocked-process enforcer (`crates/service/src/process_enforcer.rs`)**
  - Shared `enumerate_processes()` ToolHelp helper (reused by `steam_watcher.rs`), polled every `2s` (`--process-interval`).
  - Terminates `tor.exe`, `lyrebird.exe`, and **path-qualified** Tor Browser `firefox.exe` only (regular Mozilla Firefox is spared; failed `QueryFullProcessImageNameW` queries fail safe). Optional `--block-tor-installers` (`-BlockTorInstallers`) catches `torbrowser-install*.exe` / `tor-browser-*.exe`.
  - Console-only `--test-block-process <exe>` guarded by `CRITICAL_PROCESS_DENYLIST` enables safe decoy testing without installing Tor.
  - Added `#[serde(default)] pub blocked_processes: Vec<String>` to HMAC-signed `BlocklistConfig`, logged every termination to `guard-service.log`, and exposed status/counts/last-terminated in IPC, CLI, and GUI (`Process Guard` stat card).
- **Brave built-in Tor disabled (`crates/service/src/doh_policy.rs`)**
  - Added `HKLM\SOFTWARE\Policies\BraveSoftware\Brave\TorDisabled = 1` (`REG_DWORD`) to `DOH_POLICIES` (6 → 7 entries) and cleaned up in `scripts/uninstall.ps1 -RemoveDoHPolicies`.
- **Tor download domain preset & optional firewall rules**
  - Added `TOR_PRESET_DOMAINS` (8 core Tor Project domains) in `crates/shared/src/domain.rs`, `guard-client.exe add-preset tor`, and GUI **Add Tor Domains** button (no challenge required).
  - Added opt-in `-BlockTorPorts` (outbound TCP 9001/9030) in `scripts/install.ps1` and `-RemoveTorFirewallRules` in `scripts/uninstall.ps1`.
- **Verification**
  - `cargo test --workspace --offline`: **48 passed, 0 failed, 1 ignored** (`25` shared, `16` service + `1` ignored, `3` gui, `2` tray, `2` watchdog).
  - `cargo build --release --workspace --offline`: **0 warnings** (`guard-service.exe` 697 KB, `guard-watchdog.exe` 254.5 KB, `guard-client.exe` 410 KB, `guard-tray.exe` 608.5 KB, `guard-gui.exe` 3.94 MB).
  - PowerShell AST (zero `&&`) and `-DryRun` checks passed for `-BlockTorPorts`, `-BlockTorInstallers`, and `-RemoveTorFirewallRules`. No `-BlockTorPorts`, `-Harden`, or live service changes were executed.

### Phase 8 — Steam Adult-Only Path Blocking & Store Preferences Lock
- **Browser URL-path blocklist (`crates/shared/src/url_path.rs`, `crates/service/src/doh_policy.rs`)**
  - Added HMAC-signed `blocked_url_paths` to `BlocklistConfig` (defaulting fresh configs to `store.steampowered.com/adultonly` and `store.steampowered.com/account/preferences`, keeping `store.steampowered.com` strictly out of `hosts`).
  - Enforces up to 1,000 numbered `REG_SZ` entries across Chrome, Edge, Brave, Vivaldi (`URLBlocklist`) and Firefox (`WebsiteFilter\Block` in WebExtension `*://<host>/<path>/*` format).
  - Tracks written slot names in `managed-url-policies.json` so pause and uninstall (`-RemoveDoHPolicies`) remove only Desktop Guardian's entries and preserve unrelated pre-existing admin policies.
- **Non-destructive Steam foreground guard (`crates/tray/src/keyword_watcher.rs`)**
  - Watches `steam.exe` / `steamwebhelper.exe` for Adult Only (`Adult Only`, `Solo para adultos`) and Store Preferences (`Store Preferences`, `Preferencias de la tienda`) URLs/titles when not paused.
  - Sends `WM_APPCOMMAND` / `APPCOMMAND_BROWSER_BACKWARD` (never `TerminateProcess` on Steam). Regular browser allowlist (`gemini.google.com`, `github.com`) remains active.
- **CLI, GUI & Docs**
  - Added `guard-client.exe url-block list|add|remove|preset steam` and GUI **URL Paths** sidebar page (add immediate, remove challenge-gated).
  - Documented why `hosts` cannot block URL paths, Steam's server-side Content Descriptor ID 3 toggle, and **Steam Families** (`Settings -> Family`) in `README.md`.
- **Verification**
  - `cargo test --workspace --offline`: **59 passed, 0 failed, 1 ignored** (`29` shared, `18` service + `1` ignored, `7` tray, `3` gui, `2` watchdog).
  - `cargo build --release --workspace --offline`: **0 warnings** (`guard-service.exe` 773.5 KB, `guard-watchdog.exe` 254.5 KB, `guard-client.exe` 449.5 KB, `guard-tray.exe` 653 KB, `guard-gui.exe` 3.99 MB).
  - PowerShell AST (zero `&&`) and `-DryRun` checks passed on `scripts/uninstall.ps1 -RemoveDoHPolicies`. No `-Harden` or live Windows service changes were executed.

### Phase 8b — Steam CEF DevTools Watcher (Zero New Dependencies)
- **`crates/service/src/steam_cef.rs`** — compact stdlib `TcpStream` HTTP/1.1 + RFC 6455 WebSocket client (`500 ms` timeout, loopback-only `127.0.0.1`/`localhost` enforcement).
  - Creates `.cef-enable-remote-debugging` inside detected Steam install dir when live CEF watching is active (skipped in dry-run, never touches `localconfig.vdf`/credentials/cookies).
  - Polls `http://127.0.0.1:<port>/json` (default `8080`, `--steam-cef-port`, `--no-steam-cef`, `--enable-steam-cef`, `--steam-dir`) while Steam runs and `!paused`, sending CDP `Page.navigate` -> `https://store.steampowered.com/` for matching `blocked_url_paths` (normalizing scheme, `www.`, trailing slashes, `?l=spanish`).
  - Logs every redirect to `guard-service.log` and exposes `steam_cef_port`, `steam_cef_reachable`, `steam_cef_status`, and `steam_cef_redirects` in IPC, CLI `status`, and GUI (**Overview** + **URL Paths**).
- **Scripts & Docs** — added `-SteamCefPort` / `-DisableSteamCef` in `scripts/install.ps1` and `-RemoveSteamDebugFile` (also run with `-RemoveDoHPolicies`) in `scripts/uninstall.ps1`; documented loopback security tradeoff, Steam restart requirement, and optional future `Runtime.evaluate` mode for `/account/preferences` in `README.md`.
- **Verification**
  - `cargo test --workspace --offline`: **63 passed, 0 failed, 1 ignored** (`29` shared, `22` service + `1` ignored, `7` tray, `3` gui, `2` watchdog; includes real loopback `TcpListener` mock server test).
  - `cargo build --release --workspace --offline`: **0 warnings** (`guard-service.exe` 835 KB, `guard-watchdog.exe` 254.5 KB, `guard-client.exe` 455.5 KB, `guard-tray.exe` 658.5 KB, `guard-gui.exe` 4.00 MB).
  - PowerShell AST (zero `&&`) and `-DryRun` checks passed for `--steam-cef-port 8080` and `-RemoveSteamDebugFile`. No `-Harden` or live Windows service changes were executed.

### Phase 9 — CatGuard YouTube AI Productivity Guard & One-Click Installer (`install.bat`)
- **Workspace & Shared YouTube Protocol (`Cargo.toml`, `challenges/challenges.json`, `crates/shared/src/youtube.rs`, `challenge.rs`, `schema.rs`, `ipc.rs`, `pipe.rs`)**
  - Excluded nested `catguard_pipeline` workspace from root `Cargo.toml` so `crates/service` path-links `catguard_core` cleanly without disturbing `catguard_pipeline`.
  - Added `extract_youtube_video_id` / `parse_youtube_video_id_or_url` (supports `youtube.com/watch?v=...`, `/shorts/`, `/live/`, `/embed/`, `youtu.be/`, bare or scheme-prefixed hosts; ignores non-video YouTube pages and other domains) and `YoutubeEvalRecord` (probability stored in basis points `0..=10000`).
  - Added HMAC-protected `youtube_guard_enabled: bool` (default `true`), `DisableYoutubeGuard` challenge action, `EvaluateYoutubeVideo` / `SetYoutubeGuardEnabled` IPC commands, and `youtube_guard_*` status fields; bumped `MAX_CONCURRENT_CLIENTS` from `4` to `8`.
- **WinHTTP YouTube Fetcher & Async ONNX Engine (`crates/service/src/youtube_fetch.rs`, `crates/service/src/youtube_guard.rs`, `crates/service/src/main.rs`)**
  - Implemented `MetadataProvider` and `ThumbnailProvider` using Windows native **WinHTTP** (no new TLS/HTTP crate dependencies): watch-page `ytInitialPlayerResponse.videoDetails` parser, public channel Atom RSS parser (`/feeds/videos.xml`), and `i.ytimg.com` thumbnail fetcher (`mqdefault.jpg` with `hqdefault.jpg` fallback).
  - Linked `catguard_core` (`onnx`, `sqlite-cache`) without modifying `catguard_pipeline/catguard_core`. Initialized asynchronously on a background thread (`catguard-init`) so SCM startup never stalls while SHA-256 checking the 91 MB text model, and evaluated videos outside `GuardState`'s mutex. Errors fail safe (`ALLOW`).
  - **ONNX Runtime v1.20.1 compatibility finding:** Both `.onnx` models use ONNX IR version 10 (PyTorch 2.16). Windows' `System32\onnxruntime.dll` (v1.17) rejects IR 10, and Edge/EdgeWebView2's built-in DLL strips `GatherND(13)` / `NchwcConv` kernels. Switched to full official Microsoft `onnxruntime-win-x64-1.20.1` (`onnxruntime.dll`, SHA-256–pinned zip `78d447051e48bd2e1e778bba378bec4ece11191c9e538cf7b2c4a4565e8f5581`) with `GraphOptimizationLevel::All` and 2 intra-op threads; placed locally in gitignored `catguard_pipeline/bundle/onnxruntime.dll`.
- **Browser YouTube Detection & Progressive Blocking (`crates/tray/src/keyword_watcher.rs`, `crates/tray/Cargo.toml`)**
  - Reuses Session 1 UIA browser address-bar reader (Steam remains strictly excluded). Dispatches unseen video IDs to a background `yt-eval-worker` thread (TTL caches: 30 s pending, 10 min verdicts, 3 s `engine_not_ready` retry, 15 s errors).
  - **Vivaldi UIA address-bar fix:** Vivaldi renders its entire UI chrome—including the address bar (`urlFieldInput` / `vivaldi-addressfield`)—inside an outer HTML UI `Document` (`RootWebArea`), so the previous `doc_count > 0` check always returned `None` on Vivaldi. Added Vivaldi-aware ancestor checking that allows `urlFieldInput` / `toolbar-addressbar` at `doc_count <= 1` while still excluding nested `webview-container` / `webpageview` / `doc_count >= 2` webpage inputs (e.g., Gemini chat, YouTube comments).
  - Progressively blocks unproductive videos: (0) **Browser Back** (`VK_BROWSER_BACK` via `SendInput` when foreground and unmodified, `WM_APPCOMMAND` fallback), (1) after `1.2 s` **Ctrl+W** via `SendInput` (only if foreground matches and Shift/Alt are not held), (2) after `2.0 s` `WM_CLOSE` fallback.
- **CLI, GUI, One-Click Installer & Docs (`crates/client`, `crates/gui`, `install.bat`, `scripts/install.ps1`, `scripts/uninstall.ps1`, `.github/workflows/release.yml`, `.gitignore`, `README.md`, `catguard_pipeline/README.md`)**
  - Added CLI `youtube-check <url-or-id>`, `youtube-guard enable`, `youtube-guard disable` (challenge-gated), and `status` summary fields.
  - Added GUI **YouTube AI** sidebar page (enable/disable toggle, manual URL/ID check, counters, recent evaluations list) and **YouTube AI** stat card on **Overview**.
  - Created double-clickable `install.bat` (auto-elevates via UAC, auto-loads VS `vcvars64.bat` and builds if needed, 4 numbered install modes, launches tray). Updated `scripts/install.ps1` to stop existing non-hardened instances before updating, refuse overwriting `.hardened` installs, copy `catguard_bundle/`, copy or SHA-256–verified download full Microsoft `onnxruntime.dll` v1.20.1, pass `--catguard-bundle`, and support `-LaunchTray`.
  - Updated `.gitignore` to ignore `*.onnx`, `onnxruntime.dll`, `*.sqlite*`, `*.db`, override logs, `catguard_pipeline/bundle_backup_*/`, `dist/`, and `*.log*`.
- **Verification**
  - Real-ONNX end-to-end integration test (`cargo test --locked --offline -p service youtube_guard -- --ignored --nocapture`): **PASS** (`Level3 / All` on ORT v1.20.1):
    - `thumbnail_cnn.onnx`: `z_vis = -0.58010024`
    - Educational sample (3Blue1Brown): `ALLOW` (`z_text = -3.6407526`, `p = 2.24%`)
    - Unproductive sample (PrankBros): `BLOCK` (`z_text = +1.6327324`, `p = 87.55%`)
  - `cargo test --workspace --locked --offline`: **75 passed, 0 failed, 2 ignored** (`34` shared, `28` service + `2` ignored, `8` tray, `3` gui, `2` watchdog).
  - `cargo test --manifest-path catguard_pipeline/Cargo.toml --offline`: **30 passed, 0 failed** (`4` cli, `13` parity/integration, `13` rules/preprocess).
  - `cargo build --release --workspace --locked --offline`: **0 warnings** (`guard-service.exe` 5.28 MB, `guard-watchdog.exe` 254.5 KB, `guard-client.exe` 522.5 KB, `guard-tray.exe` 765 KB, `guard-gui.exe` 4.49 MB).
  - PowerShell AST (zero `&&`/`||`), `-DryRun` checks on `scripts/install.ps1` and `scripts/uninstall.ps1`, and `git check-ignore` checks all passed. No `-Harden`, `-EnableSafeDns`, or live Windows service changes were executed.

### Phase 10 — Language Detection (`lingua`) & Spanish/Italian → English Translation (`Opus-MT`)
- **Feature-gated architecture (`catguard_pipeline/catguard_core`)**
  - Kept `default = ["mock-backend", "sqlite-cache"]` untouched; added `lingua-detect` (`lingua v1.8.0`, `default-features = false`, `features = ["english", "spanish", "italian"]`) and `opus-mt` (`onnx`).
  - Added `DetectedLanguage`, `LanguageDetection`, `TranslationError`, `LanguageDetector`, `TextTranslator`, `NoopLanguageDetector`, `PassThroughTranslator`, `LinguaLanguageDetector` (`src/lang_detect.rs`), pure-Rust Viterbi Unigram SentencePiece encoder/detokenizer + repetition guard + lazy-loading CPU `OpusMtTranslator` (`src/opus_mt.rs`).
  - Updated `pipeline.rs` ordering: pre-translation multilingual Tier-1 allowlist → channel overrides → clean title & description snippet (`channel_name` untouched) → `lingua` detection → separate title/desc translation (non-fatal on error) → post-translation English Tier-1 allowlist → CNN/text scoring with optional `translated_decision_threshold` and `translate_channel_context`.
- **Exported, quantized & bundled Opus-MT models (`catguard_pipeline/scripts/export_opus_mt.py`)**
  - Exported via existing `productivity_cat_guard` Conda env (`torch 2.16.0+cu132`, `transformers 5.27.1`, `dynamo=False`, opset 17, `QUInt8` MatMul dynamic quantization) with disposable `sentencepiece` temp dir (cleaned up afterward; Conda env untouched).
  - Bundled all 6 files + SHA-256 checksums under `catguard_pipeline/bundle/translation/`:
    - `es_en/`: **516.1 MB** (`encoder_model.onnx` 146.25 MB, `decoder_model.onnx` 184.49 MB, `decoder_with_past_model.onnx` 181.42 MB, `source_unigram.json` 2.56 MB, `target_vocab.json` 1.37 MB, `opus_config.json` 782 B).
    - `it_en/`: **621.81 MB** (`encoder_model.onnx` 176.29 MB, `decoder_model.onnx` 222.09 MB, `decoder_with_past_model.onnx` 219.03 MB, `source_unigram.json` 2.55 MB, `target_vocab.json` 1.85 MB, `opus_config.json` 782 B).
  - Generated 15-case `catguard_pipeline/tests/fixtures/translation_parity.json` (Spanish + Italian).
- **Rules, bundle, mock fixture, CLI & Windows integration**
  - Expanded Spanish/Italian phrases & stems in `bundle/rules.toml`, enabled `translation` in `bundle/bundle.json` with updated `rules.toml` SHA-256, and moved offline mock tests to `tests/fixtures/mock_bundle/`.
  - Added `detect-lang` and `translate` subcommands to `catguard_cli` and updated `docs/AGENT_HANDOFF.md` with Android ML Kit + UniFFI guidance.
  - Enabled `features = ["onnx", "sqlite-cache", "lingua-detect", "opus-mt"]` in `crates/service/Cargo.toml`, wired `LinguaLanguageDetector` + `OpusMtTranslator` into `crates/service/src/youtube_guard.rs`, and updated `scripts/install.ps1` to copy `translation\{es_en,it_en}\*`.
- **Verification**
  - `catguard_pipeline` default tests: **35 passed, 0 failed** (`4` cli, `13` parity, `13` rules, `5` translation/unigram).
  - `catguard_pipeline` `--features lingua-detect`: **all passed**.
  - 15-case real Opus-MT parity test (`--features onnx,lingua-detect,opus-mt`): **PASS** — **15/15 exact source token IDs**, `exact_pt = 13/15`, `exact_py_ort = 13/15`, `best_overlap = 1.00` on all 15/15.
  - Release CLI timings (cold load incl. SHA-256 + 3 ONNX sessions): ES `1106.95 ms`, IT `1247.23 ms`.
  - Windows app `cargo test --workspace`: **76 passed, 0 failed, 3 ignored**; real `youtube_guard` end-to-end test: **PASS** (Spanish video detected `es`, translated, blocked at `92.24%` with `channel_name` preserved verbatim).
  - Windows app `cargo build --release --workspace`: **0 warnings** (`guard-service.exe` 17.55 MB incl. embedded `lingua` en/es/it models, `guard-watchdog.exe` 254.5 KB, `guard-client.exe` 522.5 KB, `guard-tray.exe` 768.5 KB, `guard-gui.exe` 4.49 MB).
  - PowerShell AST (zero `&&`/`||`) and `-DryRun` checks passed on `scripts/install.ps1` and `scripts/uninstall.ps1`.
- **UIA stall & fullscreen fix (`crates/tray/src/keyword_watcher.rs`)**
  - Diagnosed 12–30 s delays between `Verdict BLOCK` and `Browser Back` in `%TEMP%\guard-tray.log`: `FindAll(Edit)` was walking YouTube's entire `<webview>` DOM every 500 ms on an STA worker thread without a message pump, stalling whenever a video played without user input.
  - Switched COM init to `COINIT_MULTITHREADED` (MTA), added per-HWND cached `IUIAutomationElement` fast path (`~1–5 ms`, zero tree walk), switched Vivaldi discovery to `FindFirst("urlFieldInput")` with a pruned chrome-only BFS fallback (max 300 nodes, never enters `webview-container`/`webpageview`/2nd-level `Document`), added fullscreen hidden-address-bar title fallback (`title_matches_youtube_video`), cleared stale per-HWND block state on navigation, and added slow-UIA (`>= 300 ms`) logging.

### Phase 11 — 40-Minute / 6-Hour YouTube Watch-Time Budget & `recipe`/`dish`/`exercise` Allowlist
- **Tier-1 allowlist (`catguard_pipeline/bundle/rules.toml`, `bundle.json`, `tests/fixtures/mock_bundle/`)**
  - Added EN prefixes `recipe` (`recipe`/`recipes`) and `exercis` (`exercise`/`exercises`/`exercising`/`exercised`/`exerciser`), ES prefixes `recet`/`ejercici`, and IT prefixes `ricett`/`esercizi`.
  - Added fuzzy words `recipe` (dist 1) and `exercise` (dist 1), plus exact-match `dish`, `dishes`, `dished`, `dishing` (avoiding false positives on `dishonored`, `dishonest`, `wishes`, `fishes`, `wishing`, `fishing`).
  - Recomputed and updated `rules.toml` SHA-256 (`1564ab80f19818fa045050216d4a61b595be4ab0f35c2d0e57d06f35de324b0f`) in both `bundle.json` files (`decision_threshold` stays `0.60`).
- **Watch-time budget tracking (`crates/shared`, `crates/service`, `crates/tray`, `crates/gui`, `crates/client`)**
  - Added `YoutubeWatchBudget` & `YoutubeBudgetStatus` (default 40 min / 2400 s limit, 6 h / 21,600 s rolling reset window starting on the first unproductive second, single-call delta clamped to 60 s), `Request::RecordYoutubeWatchTime`, `Response::YoutubeBudget`, and `ServiceStatus.youtube_budget`.
  - Persisted watch state in HMAC-signed `youtube_budget.json` (+ `youtube_budget.backup.json` tamper recovery) inside `guard-service`, resetting automatically on startup, integrity ticks, and watch reports once 6 hours elapse.
  - Added `UnproductiveWatchAccumulator` in `guard-tray` (flushes every 5 s, on tab/video switch, and immediately on threshold crossing; clamps sleep spikes to 2 s; keeps tracking fullscreen videos via `last_seen_yt` title fallback). Blocks unproductive videos with the existing progressive Back → `Ctrl+W` → `WM_CLOSE` sequence only once the 40-minute limit is active.
  - Updated GUI (`Overview` stat card + `YouTube AI` progress bar, reset countdown, Refresh button, `UNPRODUCTIVE` badge) and CLI (`status` watch summary + `UNPRODUCTIVE` verdict label).
  - Added configurable `allow_languages` bypass (`Reason::AllowedLanguage`) in `catguard_core`, set `allow_languages: ["it"]` in `bundle.json` so confidently detected Italian videos skip translation and AI models completely, and added a shutdown flush for `UnproductiveWatchAccumulator` in `guard-tray`.
- **SMTC playback tracking & GUI auto-refresh (`crates/tray`, `crates/gui`)**
  - Switched unproductive watch-time tracking from foreground-only UIA polling to live **Windows SMTC** (`GlobalSystemMediaTransportControlsSessionManager`) playback status (`Playing` vs `Paused`) so paused videos never increment the counter, while actively playing unproductive videos keep counting even in fullscreen, PiP, or unfocused/background windows (and auto-pause via `TryPauseAsync` once the 40-minute limit hits).
  - Seeded `yt_cache` from `ServiceStatus.youtube_recent_evals`, extended `YT_VERDICT_TTL_SECS` to 1 h (refreshing while playing), and shortened `YT_WATCH_FLUSH_SECS` to 3 s.
  - Added silent 3 s auto-refresh on GUI `Overview` and `YouTube AI` pages so the watch timer updates live without clicking `Refresh`.

### Phase 12 — Steam 40m/6h Gameplay Timer & YouTube/Steam Override Buttons
- **Shared budget models & IPC (`crates/shared/src/steam_budget.rs`, `youtube.rs`, `ipc.rs`)**
  - Added `SteamWatchBudget` & `SteamBudgetStatus` (40 min / 2400 s base limit, 6 h / 21,600 s rolling reset window, 7-day override cooldown) and `LocalClockInfo`.
  - Extended `YoutubeWatchBudget` & `YoutubeBudgetStatus` with `override_video_id` (exempts 1 specific video for the rest of the current 6 h window) and `last_override_at` (4-day cooldown persisting across 6 h resets).
  - Added `ActivateYoutubeOverride`, `ActivateSteamOverride`, `Response::YoutubeOverrideActivated`, `Response::SteamOverrideActivated`, and `ServiceStatus.steam_budget`.
- **Internet-verified clock & Steam game detection (`crates/service/src/net_time.rs`, `steam_game_tracker.rs`, `main.rs`)**
  - `net_time` fetches HTTPS `Date:` header via WinHTTP (`www.google.com` → `www.cloudflare.com`, 3 s timeout) and converts to Windows local timezone, falling back to `GetSystemTime` when offline.
  - `steam_game_tracker` tracks **only** active games (`\steamapps\common\<GameFolder>\` excluding Steam client/helpers/crash handlers/`Steamworks Shared`/`wallpaper_engine`, plus `HKEY_USERS\<SID>\Software\Valve\Steam\RunningAppID`). Never counts idle Steam and never kills `steam.exe` / `steamwebhelper.exe`.
  - Persisted `steam_budget.json` (+ `.backup.json`) with HMAC tamper recovery. Once limit is reached in `--enforce` mode, terminates active game PIDs; weekly override adds `+1 h` normally, or allows play until `11:00 PM` local on Friday/Saturday after `7:00 PM`.
- **YouTube 1-video override in tray, GUI & CLI (`crates/tray`, `crates/gui`, `crates/client`)**
  - `guard-tray` skips `TryPauseAsync()` and foreground Back/`Ctrl+W`/`WM_CLOSE` for the overridden video ID (re-checking service policy right before blocking so freshly clicked overrides apply instantly); other unproductive videos remain blocked.
  - Added **Steam Games** sidebar page, Overview stat card, **1-Video Override** card on **YouTube AI**, **Weekly Steam Override** card on **Steam Games**, and CLI commands `youtube-override` / `steam-override` + `status` summary.
- **YouTube HTTP 429 metadata fix (`crates/service/src/youtube_fetch.rs`)**
  - Diagnosed `error_fail_safe_allow` `[1001]` caused by YouTube temporarily rate-limiting `/watch` HTML scraping with `HTTP 429`.
  - Switched `fetch_video_metadata` to `POST /youtubei/v1/player?prettyPrint=false` (InnerTube JSON) primary, with `/watch` HTML and `/oembed` JSON fallbacks, and handled RSS `HTTP 429` / `oembed:` channels gracefully without aborting classification.
- **Verification**
  - `catguard_cli check-bundle`: `"status": "ok"`, `"verify_checksums": true`, `decision_threshold: 0.60`.
  - `catguard_pipeline` tests: **36 passed, 0 failed** (`4` cli, `13` parity, `14` rules/preprocess, `5` translation/lang).
  - Workspace tests (`cargo test --workspace --locked --offline`): **81 passed, 0 failed, 3 ignored** (`36` shared, `29` service + `2` ignored, `11` tray + `1` ignored, `3` gui, `2` watchdog).
  - Release build (`cargo build --release --locked --offline --workspace`): **0 warnings** (32.83 s).

### Phase 13 — Pre-Rendered Quote Challenge System (Supertonic 3 "James", Schema v2, Serious Serif GUI)
- **Curated public-domain quote bank (`scripts/build_quote_bank.py`, `challenges/challenges.json`)**
  - Extracted **452 distinct verbatim quotes** (12–65 words, normalized ASCII, balanced 3-segment splits, SHA-256 verified verbatim against cached WEB Bible JSON & Project Gutenberg sources):
    - `bible`: **193** (World English Bible — Proverbs, Psalms, Ecclesiastes, Isaiah, Job, Lamentations, Deuteronomy, Joshua, Micah, Matthew, Luke, John, Romans, 1–2 Corinthians, Galatians, Ephesians, Philippians, Colossians, 1 Thessalonians, 2 Timothy, Titus, Hebrews, James, 1 Peter, 1 John)
    - `stoic`: **66** (Marcus Aurelius, *Meditations*, George Long, PG `#15877`, Books II–XII)
    - `dostoevsky`: **65** (Constance Garnett — *Crime and Punishment*, *The Brothers Karamazov*, *Notes from Underground*, *The Idiot*, *Demons*, *White Nights*)
    - `western_classic`: **128** (Epictetus *Enchiridion* Higginson & *Discourses* Long, Seneca *Minor Dialogues*, St. Augustine *Confessions*, Boethius, Pascal *Pensées*, Thomas à Kempis, Plato *Apology* & *Republic*, Aristotle *Nicomachean Ethics*, Emerson *Essays: First Series*)
  - Length tiers: `104` short, `265` medium, `83` long. Passed `--validate`.
- **Pre-rendered Supertonic 3 audio (`scripts/build_quote_audio.py`, `challenges/audio_manifest.json`)**
  - Isolated venv `models/supertonic3/.venv` (`productivity_cat_guard` and `catguard_pipeline` untouched).
  - Full-precision `supertone-oss-archive/supertonic-3` (pinned revision `aafc6e32416a594460b32413efc49d7fe4ce6d46`), voice `M2.json` (**James**), `lang="en"`, `speed=0.9`, native `44.1 kHz` mono, **BigScience OpenRAIL-M** license.
  - A/B tested `total_step` `10`, `12`, `16` across 1 Bible, 1 Meditations, and 1 Dostoevsky clip (saved in `challenges/audio/samples/`); selected **`total_step=16`** (0 NaN, 0 clipping, peak `-0.6` to `-0.9 dBFS`, RMS `-17.2` to `-17.6 dBFS`).
  - Codec: **Ogg Vorbis** (`libvorbis -q:a 5`, 44.1 kHz mono, zero resampling) for pure-Rust offline decoding via `rodio v0.23.0` + `symphonia v0.5.5` (no native `libopus`/`cmake` toolchain) and native Android playback.
  - Rendered **452/452 clips** in `8m 31s` (`6` workers, `intra_op=2`): **`61.33 MB`**, **`91.2 min`**, `-16 LUFS` / `-1.0 dBFS` TP normalized. Passed `--verify`.
- **Schema v2 & session engine (`crates/shared/src/quote_challenge.rs`, `ipc.rs`, `challenge.rs`)**
  - Preserved all 7 `ChallengeActionKind` / `ProtectedAction` variants and backwards-compatible v1 unit tests (`challenge.rs` uses inline legacy fixture); `guard-service.exe` rejects legacy v1 single-step IPC requests (`legacy_challenge_disabled`).
  - Bible-first session selection, distinct category rotation, HMAC-signed `quote_history.json` ring buffer (last `75` IDs), `pause` **4 → 5 short-quote bump** (`< 22` words or `< 100` total words), `uninstall` **7 distinct quotes**, `disable_youtube_guard` **2**, single-target removals & `quit_tray` **1**.
  - Per-quote `ChallengeStep` flow: `ListenAudio` → `TypeSegment` (×3, tolerant whitespace/punctuation/case-insensitive matching + proportional edit distance `0/1/2` rejecting skipped words & gibberish) → server-enforced `5s` `Cooldown` → `SpeakQuote` (`SpeechVerifier` trait stub; skip adds `+1` distinct extra quote, default `once_per_session`) → optional disabled `ExternalProof` Wear OS smartwatch hook (`ExternalProofVerifier`, HMAC-SHA256 verified against challenge nonce).
- **Service, streaming GUI, serious serif typography & CLI (`service`, `gui`, `client`, scripts, `.gitignore`)**
  - `guard-service.exe` loads **zero** audio (JSON metadata + `audio_manifest.json` hashes only). Idle RAM (`--no-youtube-guard`): **1.84 MB Private** (`23.62 MB` WS).
  - `guard-gui.exe` (`crates/gui/src/audio_player.rs`): on-demand single-clip Ogg Vorbis streaming + SHA-256 verification + async next-quote prefetch + Replay Audio + visual fallback on missing/corrupt/no-device + buffer cleanup on leave/close. Idle RAM: **72.64 MB WS** (`76.22 MB` Private).
  - Loaded runtime Windows serif typeface (**Georgia**, fallback Palatino/Times/Cambria) into `QuoteSerif`/`QuoteSerifBold`/`QuoteSerifItalic` for quote passages, attributions, and challenge typing `TextEdit` boxes; enlarged window (`940×680`, min `780×540`), wrapped `CentralPanel` in a single `ScrollArea`, removed redundant nested `ScrollArea`s and `.truncate()` calls so **all text is fully visible**.
  - Updated `guard-client.exe`, `scripts/install.ps1`, `scripts/uninstall.ps1` (PS 5.1 AST clean, `-DryRun` clean), `.gitignore`, and `challenges/README.md`.
- **Verification**
  - `cargo test --workspace --offline`: **105 passed, 0 failed, 4 ignored** (`49` shared, `34` service + `2` ignored, `14` tray + `2` ignored, `6` gui, `2` watchdog; 0 warnings after cleaning `q2_view` in `shared` tests).
  - `cargo build --release --workspace --offline`: **0 warnings** (`guard-service.exe` 18.23 MB, `guard-gui.exe` 5.89 MB, `guard-tray.exe` 974.5 KB, `guard-client.exe` 681 KB, `guard-watchdog.exe` 254.5 KB).
  - PowerShell AST (0 errors, 0 `&&`/`||`) and `-DryRun` checks passed on `install.ps1` and `uninstall.ps1`.

### Phase 14 — Offline Microphone Quote Verification (Moonshine v2 + Silero VAD v5), Dev Skip Button & 5-Minute Tab Persistence
- **STT Models & Isolation (`scripts/fetch_stt_models.py`, `challenges/stt_manifest.json`, `.gitignore`)**
  - Downloaded & SHA-256 verified **136.97 MB** under gitignored `challenges/stt_models/`:
    - **Moonshine v2 English** (quantized `.ort`, MIT, packaged upstream as `sherpa-onnx-moonshine-base-en-quantized-2026-02-27`): `encoder_model.ort` (29.88 MB), `decoder_model_merged.ort` (104.36 MB), `tokens.txt` (0.52 MB), `LICENSE`.
    - **Silero VAD v5** (MIT): `silero_vad_v5.onnx` (2.21 MB, 16 kHz, 512-sample / 32 ms frames).
  - Used official **`sherpa-onnx` v2.0.4** (default `static` link mode) in `crates/gui/Cargo.toml` ONLY behind `default = ["local-stt"]` — statically links ONNX Runtime inside `guard-gui.exe` with **zero DLLs** emitted or conflicting with `guard-service.exe`'s `onnxruntime.dll` v1.20.1 (untouched, 11.03 MB).
- **Pure-Rust Verification, Dev Skip & 5-Min Timeout (`crates/shared/src/speech_verify.rs`, `quote_challenge.rs`, `ipc.rs`)**
  - Platform-agnostic `verify_spoken_quote(...)` (ready for future Android `SpeechRecognizer.createOnDeviceSpeechRecognizer` on API 31+ with `vad_speech_ratio: None`): contraction/punctuation/hyphen/digit/archaic normalization, order-preserving LCS word alignment with length-scaled edit tolerance (`0 / 1 / 2`), empty/duration/VAD sanity guards, and per-word `WordDiff` (`Matched` / `Misheard` / `Missing`).
  - Added configurable `speech` block to `challenges/challenges.json` (`0.82` threshold, `0.35` min duration ratio, `0.15` min VAD ratio, `60s` max record cap) and `audio_duration_ms` to `QuoteView`.
  - Added temporary **`StepSubmission::DevSkipStep`** (gated by `ENABLE_DEV_SKIP = true`, `// TODO: remove before final release`) and **5-minute inactivity timeout** (`SESSION_INACTIVITY_TIMEOUT_SECS = 300`).
- **Lazy GUI STT Worker, `SpeakQuote` UI & Tab Persistence (`crates/gui/src/stt_audio.rs`, `stt_worker.rs`, `main.rs`, scripts, docs)**
  - `cpal` v0.18.2 WASAPI capture + unit-tested mono downmix & linear resampler (48 kHz / 44.1 kHz → 16 kHz `f32`).
  - Lazy-loads Moonshine v2 + Silero VAD v5 off the UI thread ONLY on entering `SpeakQuote`, verifies SHA-256 against `stt_manifest.json`, stays warm across quotes, and unloads immediately on completion/cancel/5-min timeout/close.
  - `SpeakQuote` UI: state pills, optional multi-mic picker, live RMS input level meter, elapsed timer, **anti-cheat Replay Audio disable while recording**, color-coded word-by-word failure highlighting, **Skip — No Microphone (+1 extra quote)** fallback, and `"Skip Step [DEV TEST]"` button.
  - Tab switches keep active challenge progress alive for **5 minutes without progress** (only stopping active audio playback), with `"Active Challenge (M:SS)"` sidebar item and `"Resume Active Challenge"` button on `Pause`.
  - Updated `scripts/install.ps1`, `scripts/uninstall.ps1` (PS 5.1 AST clean, `-DryRun` clean), and `challenges/README.md` (incl. Windows mic permission & Android `SpeechRecognizer` porting guide).
- **Verification**
  - `scripts/fetch_stt_models.py --verify`: **5/5 verified (136.97 MB)**.
  - End-to-end STT smoke test (`cargo test -p gui --offline -- --ignored --nocapture`): **3/3 real James clips passed at `100.0%` match** (`659 ms` load, `bible-002`: `267 ms` / `RTF=0.025`, `stoic-006`: `274 ms` / `RTF=0.025`, `dostoevsky-002`: `454 ms` / `RTF=0.026`).
  - `cargo test --workspace --offline`: **110 passed, 0 failed, 7 ignored** (`54` shared, `32` service + `4` ignored, `14` tray + `2` ignored, `8` gui + `1` ignored, `2` watchdog).
  - `cargo build --release --workspace --offline`: succeeded (`guard-gui.exe` `24.97 MB`, `guard-service.exe` `18.27 MB`, `guard-tray.exe` `0.96 MB`, `guard-client.exe` `0.68 MB`, `guard-watchdog.exe` `0.25 MB`; no extra DLLs; only benign MSVC `LNK4098: LIBCMT` note from static `sherpa-onnx`).
  - PowerShell AST (0 errors, 0 `&&`/`||`) and `-DryRun` checks passed on `install.ps1` and `uninstall.ps1`.


### Phase 15 — Curated Inspirational/Redemption/Perseverance Bank, Zero Cooldown & Once-Per-Session Mic Skip
- **Quote bank rebuilt (`scripts/build_quote_bank.py` → `challenges/challenges.json`, `398` distinct verbatim quotes):**
  - Strictly curated around inspiration, redemption, forgiveness, renewal, courage, and perseverance / will to keep going (added James Allen *As a Man Thinketh* PG `#4507`, Emerson *Essays: Second Series* PG `#2945`, Samuel Smiles *Self-Help* PG `#935`; removed narrative-heavy Dostoevsky selections).
  - Breakdown: `bible` **174** (WEB), `stoic` **66** (Marcus Aurelius `29`, Seneca `18`, Epictetus `19`), `dostoevsky` **23** (*Brothers Karamazov* `18`, *The Idiot* `3`, *Crime and Punishment* `2`), `western_classic` **135** (Augustine `16`, à Kempis `18`, Pascal `12`, Boethius `7`, Emerson `30`, James Allen `16`, Samuel Smiles `18`, Plato `10`, Aristotle `8`).
  - Length tiers: `92` short, `222` medium, `84` long. Passed `--validate`.
- **Zero wait & once-per-session mic skip (`crates/shared/src/quote_challenge.rs`, `crates/gui/src/main.rs`):**
  - Eliminated the 5-second wait (`DEFAULT_SEGMENT_COOLDOWN_SECS = 0`, `segment_cooldown_seconds: 0` in `challenges.json`).
  - Confirmed `mic_skip_extra_quote_mode: "once_per_session"` turns 5 quotes into **6 total** (never 10), clarified GUI button text after first skip, and added unit test `pause_five_quotes_mic_skip_adds_only_one_quote_making_six_total`.
  - Fixed minor unused-assignment warning in the new test (`let completed_ids;`).
- **Incremental audio rebuild & verification (`scripts/build_quote_audio.py`, `challenges/audio_manifest.json`):**
  - Upgraded `--resume` to reuse existing verified clips by `(text_sha256, voice_style_id, speed, total_step, codec)` with temp staging on ID shifts and stale clip cleanup.
  - **`398/398` Ogg Vorbis clips verified** (`160` reused, `238` newly rendered, `61` stale `.ogg` removed): **`55.06 MB`**, **`82.0 min`**, `total_step=16`, voice James (`M2.json`), `-16 LUFS` / `-1.0 dBFS` TP.
- **Verification & docs (`challenges/README.md`, `PROGRESS.md`):**
  - `cargo test --workspace --offline`: **111 passed, 0 failed, 7 ignored** (plus `55` shared tests re-verified cleanly with 0 warnings after cleanup).
  - `cargo build --release --workspace --offline`: succeeded (`guard-gui.exe` and `guard-service.exe` cleanly built; only benign MSVC `LNK4098: LIBCMT` note from static `sherpa-onnx`).
  - Remember to re-run `scripts\install.ps1` (Admin) to deploy the updated binaries and `challenges\audio\` pack.


### Phase 16 — Per-Quote Explanations, Public-Domain Artworks & Lowered Accent Threshold
- **Spoken match threshold lowered (`0.82` → `0.72`):** Updated `DEFAULT_SPEECH_MATCH_THRESHOLD` in `crates/shared/src/speech_verify.rs` and `policy.speech.speech_match_threshold` in `scripts/build_quote_bank.py` / `challenges/challenges.json` (plus unit test confirming a ~75% accented transcript passes).
- **Per-quote explanations (`challenges/quote_explanations.json`, `398/398`):** Added tailored 1–2 sentence explanations for every quote without altering any `text` or `text_sha256` (all `398/398` pre-rendered audio clips remain untouched and verified). Exposed `explanation` on `QuoteEntry` and `QuoteView`, with a **Show Explanation ▾ / Hide Explanation ▴** toggle in `guard-gui.exe` across `ListenAudio`, `TypeSegment`, and `SpeakQuote`.
- **Public-domain artwork gallery (`scripts/fetch_artworks.py`, `challenges/artworks_manifest.json`, `crates/gui/src/artwork_gallery.rs`):** Fetched and SHA-256 verified **12 iconic WebP masterpieces (`1.56 MB`)** including Caspar David Friedrich's *Wanderer above the Sea of Fog*. `guard-gui.exe` loads/decodes at most one painting at a time on demand (with SHA-256 verification and silent fallback) and drops it on quote/session exit; `guard-service.exe` remains completely free of `image` and artwork files.
- **Install scripts & `.gitignore`:** Updated `scripts/install.ps1` / `scripts/uninstall.ps1` to copy/remove `artworks_manifest.json`, `quote_explanations.json`, and `challenges\artworks\`.


### Phase 17 — Live Italian Learning Subtitles, Custom YouTube Caption Engine & Final User Installer Profile
- **Offline IT→EN Lexicon & Contextual Glossing Engine (`scripts/build_it_en_lexicon.py`, `subtitles/`, `crates/shared/src/subtitles.rs`, `crates/service/src/subtitle_engine.rs`):**
  - Built a compact read-only SQLite lookup index (`subtitles/it_en_lexicon.sqlite`, `27.00 MB`, gitignored; SHA-256 & CC BY-SA 4.0 / GFDL attribution in `subtitles/lexicon_manifest.json` & `subtitles/README.md`) from Kaikki.org's English Wiktionary Italian extract (`114,508` `(word, pos)` lemmas, `373,852` inflected form links; cold open `0.22 ms`, `0.0325 ms/word` lookup, ~1 MB SQLite cache).
  - Implemented Italian Unicode tokenization, sound-tag/URL/number exclusion (`[Musica]`, `[Applausi]`), elision splitting (`l'acqua` → `acqua`, `dell'amico` → `amico`, `un'idea` → `idea`) while keeping whole contractions (`c'è`, `c'era`), optional content-word filtering, deterministic `splitmix64` 1-word-per-sentence selection seeded by `(video_id, sentence_index, session_seed)` with reshuffle, English noun pluralization (`chiavi` → `keys`), Italian superlative fallback (`bellissima` → `very beautiful`), contextual homograph/idiom disambiguator (`fa`, `era`, `porta`, `piano`, `stato`, `tempo`, `ora`), and lazy contextual alignment/hover fallback reusing `guard-service.exe`'s existing `Opus-MT` `it_en` model (zero model duplication) with bounded memory LRU + SQLite cache (`subtitle_gloss_cache.sqlite`).
- **Italian Video Detection, IPC & Native Messaging Host (`crates/shared/src/ipc.rs`, `pipe.rs`, `youtube.rs`, `ext_install.rs`, `crates/service/src/youtube_guard.rs`, `crates/client/src/ext_host.rs`):**
  - Exposed `detected_language` on `YoutubeEvalRecord`, added `CheckItalianVideo` (reusing `catguard_core` metadata `lingua` + smart caption-text `lingua` fallback for short/neutral titles), `GlossItalianSentences` (batched `<= 20` sentences under the 64 KB pipe cap), `GetSubtitleStatus`, `UpdateSubtitleSettings` (HMAC-signed `subtitle_settings.json` + backup, no quote challenge required), `ReshuffleSubtitleSeed`, and `ExtensionHeartbeat`; bumped `MAX_CONCURRENT_CLIENTS` from `8` to `16`.
  - Added minimal native Rust Native Messaging host binary `guard-ext-host.exe` (`com.desktopguardian.subtitles`) bridging 4-byte LE length-prefixed stdio JSON directly to `\\.\pipe\DesktopGuardian` (zero open TCP ports).
  - Exempted `chrome-extension://`, `moz-extension://`, `vivaldi-extension://`, `edge-extension://`, `vivaldi://`, and `about:` URLs from `crates/tray/src/keyword_watcher.rs`.
- **Cross-Browser YouTube Extension (`extension/chromium/`, `extension/firefox/`):**
  - MV3 Chromium build with deterministic RSA-2048 public key (`ID = fcbpmnpdhcfphpnmhimeflbccoagfhjj`) + Firefox WebExtension build (`gecko.id = italian-subtitles@desktopguardian.local`).
  - MAIN-world `page_hook.js` passively intercepts YouTube's authenticated `/api/timedtext` JSON3/XML fetches and `pot` tokens (plus player track switching), `content.js` reconstructs clean non-rolling sentences, renders safely via DOM text nodes (zero `innerHTML`) inside `.html5-video-player`, hides `.ytp-caption-window-container` only while active on Italian videos, supports `[` / `]` timing nudges and `Alt+R` reshuffle, and syncs live settings via `background.js` and `popup.html`.
- **GUI, CLI, Installer & Final User Build Profile (`crates/gui/src/subtitles_ui.rs`, `crates/client/src/main.rs`, `install.bat`, `scripts/install.ps1`, `scripts/uninstall.ps1`, `.github/workflows/release.yml`):**
  - Added **Italian Subtitles** sidebar page in `guard-gui.exe` (live styled preview, 3 presets + Reset, timing/cue/filter/typography/color controls, Browser Extension Manager with per-browser detection and 1-click Copy/Open/Install Native Host) and `guard-client.exe subtitles` subcommands.
  - Added compile-time `shared/final-user` Cargo feature (`IS_FINAL_USER_BUILD`, `ENABLE_DEV_SKIP = !cfg!(feature = "final-user")`) that strips `"Skip Step [DEV TEST]"`, rejects `StepSubmission::DevSkipStep` in `guard-service.exe`, removes dev test buttons/chips in `guard-gui.exe`, and disables `--test-block-process` / `--doh-hkcu-prefix`.
  - Added `-FinalUser` switch to `scripts/install.ps1`, updated `install.bat` with Final User options (`[1]`–`[3]` Final User Standard / +Safe DNS / +Hardened, `[4]` Developer/Testing, `[5]` Final User Dry-Run), and switched `.github/workflows/release.yml` to publish Final User release zips.
- **Verification:**
  - `cargo test --workspace --offline` (dev) & `cargo test --workspace --offline --features shared/final-user` (final user): **147 passed, 0 failed, 7 ignored** in both profiles.
  - `cargo build --release --workspace --offline` (dev + `--features shared/final-user` into `target\final-user\release`): **0 new warnings** (only benign MSVC `LNK4098: LIBCMT` from static `sherpa-onnx`).
  - Live end-to-end smoke test (`guard-service.exe --console` + `guard-ext-host.exe` 4-byte LE stdio frames + `guard-client.exe subtitles`): **PASS** (Italian fallback confirmed, non-Italian skipped, 3/3 sentences glossed cleanly, CLI status/test-sentence/reshuffle verified).
  - PowerShell 5.1 AST (zero `&&`/`||`), `-FinalUser -DryRun` (`install.ps1`), and `-DryRun` (`uninstall.ps1`) checks passed.
- **Phase 17b — In-Place Updater, 3-Mode Installer, Subtitle Height, Multi-Word/Percentage, Click-to-Translate & ±2-Sentence Context AI:**
  - Simplified `install.bat` to **3 clear modes** (with automatic in-place `-Upgrade` replacing previous binaries & unlocking older hardened installs while preserving `DataDir` keys/settings): `[1]` User Full Protection, `[2]` User No YouTube/Steam Blocking (`--no-youtube-blocking --no-steam-guard`, keeping Italian Subtitles AI active!), and `[3]` Developer Full Protection.
  - Widened subtitle vertical height control (`bottom_offset_pct: 0..=85%`) with live visual vertical preview in `guard-gui.exe` and direct slider in the extension popup.
  - Added `GlossCountMode` (`FixedCount` `1..=10` words or `Percentage` `5%..=100%` of phrase) with multi-span rendering (`glossed_words: Vec<GlossedWordSpan>`).
  - Made every word in the YouTube subtitle overlay clickable (`GlossWordInContext` / `DG_GLOSS_WORD`) to toggle its contextual English translation on demand.
  - Upgraded `SubtitleEngine` with **±2-sentence contextual AI translation** (`prev2 prev1 [current] next1 next2`) using the local bundled `Opus-MT` `it_en` model + irregular English verb-family alignment + differential masking fallback + context sentence caching.
- **Phase 17c - Word Count / Click-to-Translate Fixes & Optimizations (extension `1.2.0`):**
  - Root cause of "only 1 word" / "click shows nothing": without `subtitles/it_en_lexicon.sqlite` (gitignored, not packaged by `release.yml`) and the AI model only ~200 built-in words can be translated. The popup and `install.ps1` now warn about it.
  - `rules.toml` was checked out with CRLF on Windows, so the CatGuard bundle failed its SHA-256 check and the AI translation never loaded. `.gitattributes` now pins the verified bundle files to LF.
  - `guard-ext-host.exe` no longer handles requests one by one: clicks, settings and status are answered while subtitle batches are being translated. Batches are smaller (3 sentences), clicked words go first, and replies computed with old settings are dropped.
  - Glosses found without the AI model, or after a failed translation, are no longer reused from the cache once a better result is possible. The GUI keeps edits made while a save is running.
  - Optimizations: one process snapshot per tick shared by all watchers, `ipconfig` runs outside the state lock, background threads sleep until their next job, buffered pipe reads, lazy fallback language detector, compact Opus-MT tokenizer (15.4 -> 3.6 MB per language).
