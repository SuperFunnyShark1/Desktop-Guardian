# Desktop Guardian

Lightweight, tamper-resistant website blocker and Steam watcher for Windows 11, written in Rust.

## Features

- **Low resource footprint:** Native Windows binaries (`guard-service.exe`, `guard-watchdog.exe`, `guard-client.exe`, `guard-tray.exe`, and `guard-gui.exe`) with no Electron, WebView2, Docker, or Conda runtime. `guard-gui.exe` runs on demand using `eframe`/`egui` with the lightweight `glow` backend and exits completely when closed.
- **Browser-independent blocking:** Enforces a managed block section (`0.0.0.0` and `::`) in the Windows `hosts` file plus browser DNS-over-HTTPS (DoH) disable policies via `HKLM` for Chrome, Edge, Brave, Vivaldi, and Firefox (`Locked = 1`)—no removable browser extensions.
- **Anti-Tor & bypass protection:** `LocalSystem` process enforcer polls every ~2 s (`CreateToolhelp32Snapshot`) to terminate `tor.exe`, `lyrebird.exe`, and path-qualified Tor Browser `firefox.exe` only (regular Mozilla Firefox is never touched) while protection is active; disables Brave's built-in Tor mode (`TorDisabled = 1`); includes a `tor` domain preset and opt-in `-BlockTorPorts` (TCP 9001/9030) firewall rules.
- **Optional Safe DNS layer (`-EnableSafeDns`) & SafeSearch (`-EnableSafeSearch`):** Configures active non-virtual network adapters to use CleanBrowsing's filtering DNS so adult sites are blocked immediately without committing personal domain lists to Git. `status` and the Overview dashboard expose active DNS resolver checks (detecting filtering DNS vs DHCP drift). Opt-in `-EnableSafeSearch` adds Chromium SafeSearch / YouTube Restricted Mode registry policies.
- **Bulk domain import & browser keyword watcher:** Stream-import plain domain lists or `hosts`-format files locally (`import-list` CLI or GUI `Import List...`, capped at `10,000` total domains by default). `guard-tray.exe` runs a Session 1 UI Automation foreground browser keyword watcher (no `WH_KEYBOARD_LL` global keyboard hook) that closes matching browser windows with a 2.5 s cooldown.
- **Tamper resistance:** Dual Windows Services (`DesktopGuardianService` + `DesktopGuardianWatchdog`) running as `LocalSystem`, SCM auto-restart recovery (`sc failure`), HMAC-SHA256–signed config and stand-down state, atomic ACL-preserving `hosts` writes, and opt-in `-Harden` ACL/service-DACL lockdown.
- **Challenge-gated actions:** Adding domains requires no challenge; removing domains, pausing protection, and uninstalling require passing a timed challenge stored in the portable `challenges/` folder (embedded at compile time via `include_str!`).
- **System tray launcher & Steam-inspired dark dashboard:** Ultra-light `guard-tray.exe` stays in the taskbar (`HKLM\...\Run`). Left-click launches or focuses `guard-gui.exe` (dark sidebar dashboard with Overview, Add Domain, Blocked Sites, Pause, Uninstall, and an anti-copy-paste Challenge view). Right-click opens a tiny 2-item menu (`Open Desktop Guardian`, `Quit Tray`).
- **Steam watcher:** Detects `steam.exe` through a pluggable `SteamPolicyCheck` hook without inventing undocumented `localconfig.vdf` keys.
- **YouTube AI Productivity Guard (CatGuard):** Directly links `catguard_core` (`onnx` + `sqlite-cache`) inside `guard-service.exe` using `MobileNetV3-Small` (`thumbnail_cnn.onnx`), `all-MiniLM-L6-v2` (`text_encoder.onnx`), `rules.toml`, and a 7-day SQLite channel score cache. Whenever a YouTube video opens in a supported browser, `guard-tray.exe` sends the 11-char video ID to the AI pipeline; unproductive videos trigger progressive blocking (**Browser Back** → **Ctrl+W tab close** → `WM_CLOSE` fallback).
- **Italian Learning Subtitles (Phase 17):** Detects Italian YouTube videos via `guard-service.exe` (`lingua` on metadata + caption-text fallback for neutral/short titles), replaces YouTube's default captions inside `.html5-video-player` with a customizable overlay, segments rolling ASR/manual captions into clean sentences, and deterministically glosses **1 random word per sentence** in parentheses (e.g., `Ho dimenticato le chiavi (keys) sul tavolo.`) using a 100% offline Kaikki/Wiktionary SQLite lexicon (`114k+` lemmas, `373k+` inflected forms) + contextual homograph rules + lazy `Opus-MT` `it_en` fallback over Native Messaging (`guard-ext-host.exe` → Named Pipe, zero open TCP ports).

## Architecture

| Component | Role | Runs As |
| --- | --- | --- |
| `guard-service.exe` | Enforces `hosts`, DoH policies, integrity loop, Steam watcher, CatGuard YouTube AI pipeline, and Named Pipe IPC server | `LocalSystem` Windows Service |
| `guard-watchdog.exe` | Monitors `DesktopGuardianService` and restarts it unless an HMAC-signed stand-down state is active | `LocalSystem` Windows Service |
| `guard-client.exe` | Lightweight CLI for `status`, `add`, `import-list`, `remove`, `keywords`, `add-keyword`, `remove-keyword`, `url-block`, `youtube-check`, `youtube-guard`, `subtitles`, `pause`, and `uninstall-token` | Standard / interactive user |
| `guard-ext-host.exe` | Minimal Native Messaging stdio-to-Named-Pipe bridge (`com.desktopguardian.subtitles`) for the Italian Learning Subtitles browser extension | Spawned by browser on demand |
| `guard-tray.exe` | Ultra-light taskbar launcher + Session 1 UIA browser keyword & YouTube video watcher (no `WH_KEYBOARD_LL`; left-click opens `guard-gui.exe`, right-click 2-item menu) | Interactive user (HKLM Run) |
| `guard-gui.exe` | On-demand Steam-inspired dark dashboard (`eframe`/`egui` `glow`, exits on close) | Interactive user (on demand) |

```text
Desktop-Guardian/
├── Cargo.toml
├── install.bat          # Double-click one-click installer (auto-elevates, builds if needed)
├── assets/              # App icon assets (multi-res .ico, 256px .png, 32px/64px .rgba, source JPEG)
├── catguard_pipeline/   # Standalone CatGuard AI pipeline workspace (linked by guard-service)
│   ├── catguard_core/   # Decision orchestrator, rules, preprocessing, ONNX & SQLite cache
│   ├── catguard_cli/    # Standalone CLI for bundle/rule testing
│   └── bundle/          # bundle.json, rules.toml, tokenizer.json (+ local ignored *.onnx models)
├── challenges/          # Portable challenge JSON schema (reusable in Android/other apps)
│   ├── challenges.json
│   └── README.md
├── crates/
│   ├── shared/          # Domain normalizer, hosts patcher, HMAC, Challenge bank, YouTube URL parser, IPC & pipe SDDL
│   ├── service/         # guard-service.exe (+ WinHTTP YouTube fetcher & ONNX engine)
│   ├── watchdog/        # guard-watchdog.exe
│   ├── client/          # guard-client.exe
│   ├── tray/            # guard-tray.exe (lightweight launcher + browser/YouTube watcher)
│   └── gui/             # guard-gui.exe (Steam-inspired dark dashboard)
├── scripts/
│   ├── install.ps1      # Supports -DryRun, -Enforce, -Start, -EnableSafeDns, -EnableSafeSearch, -LaunchTray, -Harden
│   └── uninstall.ps1    # Supports -DryRun, HMAC stand-down check, -RemoveSafeDns, full cleanup
└── .github/workflows/
    └── release.yml      # Builds Windows x64 release zip + SHA256SUMS.txt on v* tags
```

## One-Click Installer (`install.bat`)

Double-click **`install.bat`** in the repository root (or inside an extracted release zip):

1. Automatically requests Administrator elevation (UAC).
2. If running from source and release executables are missing, checks Rust (`x86_64-pc-windows-msvc`) and Visual Studio 2022 Build Tools (`cl.exe` via `vswhere.exe` / `vcvars64.bat`, printing exact install commands if absent), then runs `cargo build --release --workspace`.
3. Prompts you to pick one of 3 simple installation versions (automatically upgrades any existing installation in place while preserving your settings and keys):
   - `[1]` **User Version — Full Protection** *(default, recommended)* — blocks YouTube (AI + 40m/6h), Steam (40m/6h), Web/SafeDNS/SafeSearch/Anti-Tor + Italian Subtitles; clean user build (no dev buttons or dev-skip)
   - `[2]` **User Version — No YouTube / Steam Blocking** — blocks Web/SafeDNS/SafeSearch/Anti-Tor + keeps Italian Subtitles AI active, without blocking YouTube or Steam; clean user build
   - `[3]` **Developer Version — Full Protection + Dev Tools** — same full protection as `[1]`, plus `[DEV TEST]` skip button and developer testing tools
4. Auto-restores any missing gitignored assets (`catguard_pipeline/bundle/*.onnx`, `onnxruntime.dll`, Opus-MT translation `.onnx`, `challenges/{audio,artworks,stt_models}`, `subtitles/it_en_lexicon.sqlite`) via `scripts\restore_assets.ps1` (pass `-SkipRestoreAssets` to skip), copies binaries/bundles, starts both services (UAC prompt), and launches `guard-tray.exe`.

## Quick Install on Any Windows 11 PC

No Rust or Visual Studio Build Tools are required to install a published release. Because this repository is **private**, authenticate once with the [GitHub CLI (`gh`)](https://cli.github.com/) first.

1. Open **PowerShell as Administrator** and sign in (one time per PC):

   ```powershell
   winget install --id GitHub.cli -e
   gh auth login
   ```

2. Download the latest release, verify its SHA-256 checksum, and install:

   ```powershell
   $dir = Join-Path $env:TEMP "desktop-guardian-install"
   if (Test-Path $dir) { Remove-Item $dir -Recurse -Force }
   New-Item -ItemType Directory -Force $dir | Out-Null

   gh release download --repo SuperFunnyShark1/Desktop-Guardian --pattern "*" --dir $dir

   $zip = Get-ChildItem $dir -Filter "*.zip" | Select-Object -First 1
   $expected = ((Get-Content (Join-Path $dir "SHA256SUMS.txt") | Select-String -SimpleMatch $zip.Name).Line -split "\s+")[0]
   if ((Get-FileHash $zip.FullName -Algorithm SHA256).Hash -ne $expected) {
       throw "SHA-256 checksum mismatch! Aborting install."
   }

   Expand-Archive $zip.FullName -DestinationPath $dir -Force
   & (Join-Path $dir "scripts\install.ps1") -SourceDir $dir -Enforce -Start -EnableSafeDns
   ```

   > **Optional hardening:** Append `-Harden` to the last line only after verifying a standard install works cleanly on that PC (read **Emergency Recovery** first). Because the binaries are unsigned, Windows SmartScreen may prompt you. Note: GitHub release zips omit large gitignored assets (including `subtitles/it_en_lexicon.sqlite` and ONNX models); run `scripts\restore_assets.ps1` after installing `rclone` to restore them automatically (or pass `-SkipRestoreAssets` to skip).

## Adult-Filtering DNS Layer (`-EnableSafeDns`)

On a fresh install, `blocklist.json` starts empty (no personal adult domains are committed to Git). Passing `-EnableSafeDns` configures active non-virtual network adapters to use CleanBrowsing:

| Profile | IPv4 | IPv6 | Notes |
| --- | --- | --- | --- |
| `Adult` *(default)* | `185.228.168.10`, `185.228.169.11` | `2a0d:2a00:1::1`, `2a0d:2a00:2::1` | `adult-filter-dns.cleanbrowsing.org` — blocks adult/pornographic sites & malware |
| `Family` | `185.228.168.168`, `185.228.169.168` | `2a0d:2a00:1::`, `2a0d:2a00:2::` | `family-filter-dns.cleanbrowsing.org` — also blocks VPNs/proxies, mixed-content sites, and enforces SafeSearch |

Select the stricter profile with `-EnableSafeDns -SafeDnsProfile Family`. Revert adapters to DHCP DNS during uninstall with `-RemoveSafeDns`.

### Opt-in Browser SafeSearch Policies (`-EnableSafeSearch`)

Passing `-EnableSafeSearch` (with optional `-YouTubeRestrict 2` Strict [default] or `1` Moderate) passes `--enforce-safesearch --youtube-restrict <1|2>` to `guard-service.exe`, enforcing these verified `HKLM\SOFTWARE\Policies\...` `REG_DWORD` keys:

| Browser | Policy Key | Values |
| --- | --- | --- |
| Chrome (`Google\Chrome`) | `ForceGoogleSafeSearch`, `ForceYouTubeRestrict` | `1`, `2` (Strict) or `1` (Moderate) |
| Edge (`Microsoft\Edge`) | `ForceGoogleSafeSearch`, `ForceYouTubeRestrict` | `1`, `2` (Strict) or `1` (Moderate) |
| Brave (`BraveSoftware\Brave`) | `ForceGoogleSafeSearch`, `ForceYouTubeRestrict` | `1`, `2` (Strict) or `1` (Moderate) |
| Vivaldi (`Vivaldi`) | `ForceGoogleSafeSearch`, `ForceYouTubeRestrict` | `1`, `2` (Strict) or `1` (Moderate) |
| Firefox | *(none)* | Firefox has **no** native `ForceGoogleSafeSearch` / `ForceYouTubeRestrict` registry policy—rely on `-EnableSafeDns` + locked DoH disable. |

`uninstall.ps1 -RemoveDoHPolicies` removes both DoH and SafeSearch keys.

### Bulk Domain List Import & DNS Performance

Import a local plain domain list or standard `hosts`-format file (`#` comments, `0.0.0.0`/`127.0.0.1`/`::` prefixes, inline comments stripped; normalized and deduplicated; wildcards/invalid lines skipped):

```powershell
& "C:\Program Files\Desktop Guardian\guard-client.exe" import-list "C:\path\to\domains.txt" --max-domains 10000
```

Or click **Import List...** on the **Add Domain** page in `guard-gui.exe`. Keep imported lists strictly local in `C:\ProgramData\DesktopGuardian` (never committed to Git).

> **Performance note:** Very large Windows `hosts` files can slow down the `Dnscache` service. Desktop Guardian caps bulk imports at `10,000` total domains by default. For 100k+ blocklists, use `-EnableSafeDns` or a dedicated filtering DNS resolver (e.g., NextDNS or Control D) instead of stuffing the `hosts` file.

### Anti-Tor & Bypass Protection

Because Tor Browser routes traffic outside Windows DNS/`hosts`/SafeSearch, Desktop Guardian layers three defenses when enforcing:

1. **`LocalSystem` process enforcer (`guard-service.exe`, ~2 s poll):** Terminates `tor.exe`, `lyrebird.exe`, and **path-qualified** Tor Browser `firefox.exe` (only when `QueryFullProcessImageNameW` confirms `\tor browser\`, `\torbrowser\`, or sibling `tor.exe` / `TorBrowser\Tor\tor.exe` — regular Mozilla Firefox is never killed, and failed path queries fail safe). Optional `--block-tor-installers` / `-BlockTorInstallers` also terminates `torbrowser-install*.exe` / `tor-browser-*.exe`. Every termination is logged to `guard-service.log`.
2. **Brave Tor disabled policy:** Always enforced under `HKLM\SOFTWARE\Policies\BraveSoftware\Brave\TorDisabled = 1` (`REG_DWORD`) alongside DoH disable policies.
3. **Tor download preset & optional firewall rules:** Block the 8 core Tor Project domains immediately (no challenge) via:

   ```powershell
   & "C:\Program Files\Desktop Guardian\guard-client.exe" add-preset tor
   ```

   Or click **Add Tor Domains** in `guard-gui.exe`. Optionally pass `-BlockTorPorts` to `scripts/install.ps1` to create outbound TCP `9001` (ORPort) and `9030` (DirPort) Windows Firewall block rules (revert with `scripts/uninstall.ps1 -RemoveTorFirewallRules`).

To safely test live process termination in `--console` mode without installing Tor:

```powershell
.\target\release\guard-service.exe --console --test-block-process dg_decoy_test.exe
```

### Steam Adult-Only Path Blocking & Store Preferences Lock

Windows `hosts` operates at DNS hostname level only and **cannot** block a URL path like `/adultonly/` without blocking the entire `store.steampowered.com` site (breaking game pages, updates, and library browsing).

Desktop Guardian solves this in two layers without ever adding `store.steampowered.com` to `hosts`, inventing fake `localconfig.vdf` keys, or asking for Steam credentials/cookies:

1. **Browser URL-path policies (`URLBlocklist` / `WebsiteFilter\Block`):** HMAC-protected `blocked_url_paths` (capped at `1,000` numbered `REG_SZ` entries per browser) enforces:
   - Chrome / Edge / Brave / Vivaldi: `HKLM\SOFTWARE\Policies\<Browser>\URLBlocklist` (verify Vivaldi support live at **`vivaldi://policy`**).
   - Firefox: `HKLM\SOFTWARE\Policies\Mozilla\Firefox\WebsiteFilter\Block` using WebExtension match patterns (`*://store.steampowered.com/adultonly/*`).
   - Desktop Guardian records the exact slot names it wrote in `managed-url-policies.json` so **pause** and **uninstall** never touch unrelated pre-existing admin policies.
2. **Steam CEF DevTools watcher (`guard-service.exe`, loopback port `8080`):** Because `steamwebhelper.exe` only exposes `MainWindowTitle = "Steam"`, `guard-service.exe` places `.cef-enable-remote-debugging` in Steam's install directory (skipped in dry-run; disable with `--no-steam-cef` / `-DisableSteamCef`). Once Steam is restarted, `guard-service.exe` polls `http://127.0.0.1:8080/json` (500 ms timeout) only while Steam runs and protection is not paused. Matching `blocked_url_paths` (normalizing scheme, `www.`, trailing slashes, and `?l=spanish`) receive a loopback-only CDP `Page.navigate` redirecting immediately to `https://store.steampowered.com/` — `steam.exe` is **never** terminated.
   - *Security note:* `.cef-enable-remote-debugging` exposes Steam's embedded browser CDP port on `127.0.0.1:8080` while Steam runs. Remove it cleanly on uninstall with `scripts/uninstall.ps1 -RemoveSteamDebugFile` (also done by `-RemoveDoHPolicies`).
   - *Optional future preferences mode:* By default `store.steampowered.com/account/preferences` stays redirect-blocked so Adult Only checkboxes cannot be re-checked without pausing. If you later want access to unrelated Steam preference sections, an optional mode could allow `/account/preferences` while running a CDP `Runtime.evaluate` script to keep the Adult Only checkboxes unchecked.
3. **Non-destructive Steam foreground guard (`guard-tray.exe`):** Complementary fallback watching `steam.exe` / `steamwebhelper.exe` for Adult Only / Store Preferences titles/URLs and sending `WM_APPCOMMAND` / `APPCOMMAND_BROWSER_BACKWARD` (never `TerminateProcess` on Steam).

> **Strongest server-side lock:** Steam's **Adult Only Sexual Content** toggle (Content Descriptor ID 3) is stored **server-side** on your Steam account. Pair Desktop Guardian with **Steam Families** (`Steam -> Settings -> Family`, [store.steampowered.com/news/app/593110/view/4605582245626919823](https://store.steampowered.com/news/app/593110/view/4605582245626919823)) with a parent/child role for server-side enforcement across devices.

Manage URL-path rules from the **URL Paths** page in `guard-gui.exe` or via CLI:

```powershell
& "C:\Program Files\Desktop Guardian\guard-client.exe" url-block list
& "C:\Program Files\Desktop Guardian\guard-client.exe" url-block preset steam
& "C:\Program Files\Desktop Guardian\guard-client.exe" url-block add "store.steampowered.com/adultonly"
& "C:\Program Files\Desktop Guardian\guard-client.exe" url-block remove "store.steampowered.com/account/preferences"
```

### Browser Keyword Watcher (Session 1, No Keyboard Hook)

`guard-tray.exe` polls every ~500 ms **only** when the active foreground window belongs to a known browser executable (`chrome.exe`, `msedge.exe`, `brave.exe`, `vivaldi.exe`, `firefox.exe`, `opera.exe`). It reads the address bar via Windows UI Automation (`IUIAutomation`, falling back to `GetWindowTextW`)—it does **not** install a global keyboard hook (`WH_KEYBOARD_LL`), avoiding keylogger-like AV/anti-cheat heuristics.

When an HMAC-protected keyword matches (ASCII word-boundary, case-insensitive) while protection is active, it posts `WM_CLOSE` to that browser window (2.5 s per-HWND cooldown) and logs the event to `%TEMP%\guard-tray.log`. Non-browser windows (VS Code, PowerShell, `guard-gui.exe`) are never closed. Manage keywords via the **Keywords** sidebar page in `guard-gui.exe` or CLI (adding requires no challenge; removing requires passing the challenge). When protection is active, **Quit Tray** routes through `guard-gui.exe --quit-tray` and requires the challenge before exiting.

### YouTube AI Productivity Guard (`catguard_pipeline`)

Desktop Guardian integrates `catguard_core` (ONNX Runtime + SQLite 7-day channel score cache) directly into `guard-service.exe`:

1. **Detection (`guard-tray.exe`):** Uses the same Session 1 UIA address-bar reader to detect YouTube video URLs (`youtube.com/watch?v=...`, `/shorts/...`, `/live/...`, `/embed/...`, `youtu.be/...`) in supported browsers and sends the 11-char video ID to `guard-service.exe` on a background thread.
2. **AI evaluation (`guard-service.exe`):** Initializes asynchronously after SCM startup so service start never stalls while SHA-256 checking the models. Fetches video metadata (`/watch?v=…&hl=en`), public channel RSS (`/feeds/videos.xml?channel_id=…`), and thumbnails (`i.ytimg.com`) over Windows native **WinHTTP**, runs pre-translation multilingual Tier-1 safety/utility rules (`rules.toml`), detects language with compact `lingua` (`en`/`es`/`it` only), translates **Spanish/Italian → English** locally with lazy-loaded quantized **Opus-MT** ONNX models (`catguard_bundle/translation/{es_en,it_en}/`), re-runs Tier-1 rules on translated English text, scores thumbnail (`MobileNetV3-Small`, `pixel_values`) + text (`all-MiniLM-L6-v2`, `input_ids` / `attention_mask` / `token_type_ids`), fuses logits, caches channel context in `catguard_cache.sqlite`, and returns `ALLOW` / `BLOCK`. Translation and pipeline errors fail safe (never aborting classification).
3. **Progressive blocking (`guard-tray.exe`):** When a video is classified as unproductive:
   - First sends **Browser Back** (`WM_APPCOMMAND` / `APPCOMMAND_BROWSER_BACKWARD`) so other tabs stay open.
   - If the same video stays open in the foreground window after `1.2 s` (e.g., opened in a new tab), sends **Ctrl+W** (skipped if Shift/Alt is held).
   - If still open after another `2.0 s`, falls back to `WM_CLOSE`.
4. **ONNX Runtime compatibility:** Both exported `.onnx` models use ONNX IR version 10 (PyTorch 2.16). Windows' `System32\onnxruntime.dll` (v1.17) rejects IR 10, and Edge WebView2's `onnxruntime.dll` strips CPU kernels including `GatherND(13)` and `NchwcConv`. `scripts/install.ps1` copies a local full `onnxruntime.dll` (or downloads official Microsoft `onnxruntime-win-x64-1.20.1.zip` with pinned SHA-256 verification) beside `guard-service.exe`. `resolve_onnxruntime_dll` checks `--onnxruntime-dll` / `ORT_DYLIB_PATH`, `<exe_dir>`, `<bundle_dir>`, and `<data_dir>` only.
5. **Models & `.gitignore`:** Binary model weights (`*.onnx`), `onnxruntime.dll`, `*.sqlite`, and `catguard_pipeline/bundle_backup_*/` are ignored in Git—keep them local in `catguard_pipeline/bundle/` (or `C:\Program Files\Desktop Guardian\catguard_bundle\`).

Manage or test YouTube AI Guard from the **YouTube AI** sidebar page in `guard-gui.exe` or via CLI:

```powershell
& "C:\Program Files\Desktop Guardian\guard-client.exe" youtube-check "https://www.youtube.com/watch?v=aircAruvnKk"
& "C:\Program Files\Desktop Guardian\guard-client.exe" youtube-guard enable
& "C:\Program Files\Desktop Guardian\guard-client.exe" youtube-guard disable   # requires challenge
```

### Italian Learning Subtitles & Custom YouTube Caption Engine (Phase 17)

Desktop Guardian includes a 100% local Italian learning subtitle engine (`extension/`, `subtitles/`, `guard-ext-host.exe`, and `guard-service.exe`):

1. **Italian detection + smart fallback:** Reuses `guard-service.exe`'s `lingua` detector (`allow_languages: ["it"]`) on YouTube metadata, plus a caption-text `lingua` fallback for videos with short/neutral titles (e.g., `"Roma 2026"`, `"Vlog #14"`). Non-Italian videos stay completely untouched.
2. **Configurable multi-word / percentage glossing & click-to-translate:** Segments manual `it` (preferred) or rolling `a.it` ASR captions into clean sentences, skips sound tags (`[Musica]`), numbers, and URLs, handles Italian elisions cleanly (`l'acqua` → `l'acqua (water)`, `dell'amico`, `c'è`), lets you pick a fixed word count (`1–10`) or percentage (`5%–100%`) of randomly glossed words per phrase, locks selections per `(video_id, sentence_index, session_seed)`, and lets you **click any Italian word** in the subtitle to toggle its contextual English translation on demand.
3. **±2-sentence contextual AI translation + offline IT→EN lexicon:** Uses Desktop Guardian's local `Opus-MT` `it_en` ONNX model (`catguard_pipeline/bundle/translation/it_en/`) to translate each sentence inside a **±2 surrounding-sentence context window** (`2 backward + current + 2 forward`) and aligns/extracts the contextually accurate English word using the offline Kaikki/Wiktionary SQLite lexicon (`114,508` lemmas, `373,852` forms, CC BY-SA 4.0 / GFDL) — showing only the glossed word(s) inline.
4. **Custom YouTube overlay, height control & live settings:** Mounts safely inside `.html5-video-player` via DOM text nodes (never `innerHTML`), working in normal view, theater mode, fullscreen, miniplayer, playback speed changes, seeking, and YouTube SPA navigation. Adjust **vertical height from bottom (`0%–85%`)**, timing offset (`-3000..+3000 ms`, hotkeys `[` / `]`), words/percentage count, cue duration, typography, colors, and presets in `guard-gui.exe` → **Italian Subtitles** or directly from the extension popup (no quote challenge required).
5. **App-managed Native Messaging & extension setup:** `scripts/install.ps1` and `guard-gui.exe` automatically register `com.desktopguardian.subtitles` for Vivaldi, Chrome, Edge, Brave, and Firefox. Because consumer Windows 11 Chromium builds block unsigned silent force-installs, load `C:\Program Files\Desktop Guardian\extension\chromium` once via **Load unpacked** (its fixed extension ID `fcbpmnpdhcfphpnmhimeflbccoagfhjj` connects immediately). `scripts/uninstall.ps1` cleanly removes only Desktop Guardian's Native Messaging entries.

```powershell
& "C:\Program Files\Desktop Guardian\guard-client.exe" subtitles status
& "C:\Program Files\Desktop Guardian\guard-client.exe" subtitles test-sentence "Ho dimenticato le chiavi sul tavolo."
& "C:\Program Files\Desktop Guardian\guard-client.exe" subtitles config --offset -100 --preset high-contrast
& "C:\Program Files\Desktop Guardian\guard-client.exe" subtitles reshuffle
& "C:\Program Files\Desktop Guardian\guard-client.exe" subtitles install-ext
```

## Everyday Usage

- **Tray icon & dashboard (`guard-tray.exe` / `guard-gui.exe`):** Registered automatically under `HKLM\Software\Microsoft\Windows\CurrentVersion\Run` (`DesktopGuardianTray`). Left-click opens `guard-gui.exe` (Overview, Add Domain / Import List, Blocked Sites, Keywords, Pause, Uninstall); right-click opens a 2-item menu (`Open Desktop Guardian`, `Quit Tray`).
- **CLI (`guard-client.exe`):**

  ```powershell
  & "C:\Program Files\Desktop Guardian\guard-client.exe" status
  & "C:\Program Files\Desktop Guardian\guard-client.exe" add "example.org"
  & "C:\Program Files\Desktop Guardian\guard-client.exe" add-preset tor
  & "C:\Program Files\Desktop Guardian\guard-client.exe" import-list "C:\path\to\list.txt" --max-domains 10000
  & "C:\Program Files\Desktop Guardian\guard-client.exe" remove "example.org"
  & "C:\Program Files\Desktop Guardian\guard-client.exe" keywords
  & "C:\Program Files\Desktop Guardian\guard-client.exe" add-keyword "decoyword"
  & "C:\Program Files\Desktop Guardian\guard-client.exe" remove-keyword "decoyword"
  & "C:\Program Files\Desktop Guardian\guard-client.exe" pause 15
  & "C:\Program Files\Desktop Guardian\guard-client.exe" uninstall-token
  ```

- **Adding domains or keywords** requires no challenge. **Removing domains/keywords, pausing, quitting the tray while active, and uninstalling** require passing the timed challenge from `challenges/challenges.json`.

## Named Pipe Security Model

`\\.\pipe\DesktopGuardian` is created with:
- `PIPE_REJECT_REMOTE_CLIENTS` (local callers only)
- `FILE_FLAG_FIRST_PIPE_INSTANCE` on the initial instance (prevents pipe squatting)
- Overlapped I/O with a 5 s timeout and up to 4 concurrent clients
- Explicit SDDL:
  `D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012019b;;;IU)S:(ML;;NW;;;ME)`
  - `SY` (`LocalSystem`) and `BA` (`Administrators`): Full Control.
  - `IU` (`Interactive Users`): read/write message access **without** `FILE_CREATE_PIPE_INSTANCE` (`0x0004`), so standard users can run `guard-client.exe` / `guard-tray.exe` without squatting the pipe name.
  - `S:(ML;;NW;;;ME)`: Medium Mandatory Level in service mode (blocks Low-IL browser sandboxes while allowing standard Medium-IL interactive users).
  - Outside `LocalSystem` (e.g., `--console` dev mode or sandbox tests), the server appends its own user SID (and AppContainer SID / Low IL label if applicable).

## Blind Testing Blocked Sites (Without Opening Them)

Avoid loading adult domains directly in a browser to test blocks. Use PowerShell instead:

```powershell
# Uses Windows DNS Client (consults the hosts file, unlike nslookup)
Resolve-DnsName blocked-domain.com
Resolve-DnsName www.blocked-domain.com

# Headers only (no page or image rendering); a working block fails to connect
curl.exe -I --max-time 5 https://blocked-domain.com
```

Verify browser DoH disabling separately with a harmless domain (e.g., `example.org`), restarting your browser after changing policies.

## Uninstalling

1. Complete the **Uninstall...** challenge from the tray icon (it launches `uninstall.ps1` elevated automatically), **or** run manually:

   ```powershell
   & "C:\Program Files\Desktop Guardian\guard-client.exe" uninstall-token
   ```

2. In **PowerShell as Administrator**:

   ```powershell
   .\scripts\uninstall.ps1 -RemoveManagedHosts -RemoveDoHPolicies -RemoveSafeDns -RemoveData
   ```

Preview actions first without changing anything by adding `-DryRun`.

## Building From Source

Requires Rust (`x86_64-pc-windows-msvc`) and Visual Studio 2022 Build Tools (**Desktop development with C++** + Windows 11 SDK):

```powershell
winget install --id Rustlang.Rustup -e
rustup default stable-x86_64-pc-windows-msvc
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

Run from **Developer Command Prompt for VS 2022** (so `link.exe` / `cl.exe` are on `PATH`):

```cmd
cargo test --workspace
cargo test -p service -- --ignored
cargo build --release --workspace
```

Safe local testing without modifying your real `hosts` file, DNS, or `HKLM`:

```powershell
.\scripts\install.ps1 -DryRun -Enforce -Start -EnableSafeDns -Harden
.\target\release\guard-service.exe --console --data-dir .\dev-data
```

## Fresh-PC Restore & Cloud Backups (`rclone`)

Large gitignored ML models, `onnxruntime.dll`, quote audio, artworks, STT models, and `subtitles/it_en_lexicon.sqlite` (`desktop-guardian-assets.zip` + `.manifest.json`) are backed up separately from git history (`desktop-guardian-repo.bundle` + `.repo-meta.json`) to `gdrive:GuardianAssets` (primary) and `onedrive:GuardianAssets` (latest-only overwrite). See [RESTORE_FROM_ZERO.md](RESTORE_FROM_ZERO.md) for the complete checklist.

1. **Install `rclone` & restore encrypted remote config (one time per PC):**
   ```powershell
   winget install --id Rclone.Rclone -e
   # Download rclone.conf.enc + restore_rclone_conf.ps1 from Google Drive / OneDrive (GuardianAssets)
   powershell -ExecutionPolicy Bypass -File .\restore_rclone_conf.ps1
   ```
2. **Get the code** (clone from GitHub, or restore from `desktop-guardian-repo.bundle`):
   ```powershell
   git clone https://github.com/SuperFunnyShark1/Desktop-Guardian.git
   # Offline / bundle alternative:
   # rclone copyto gdrive:GuardianAssets/desktop-guardian-repo.bundle .\desktop-guardian-repo.bundle
   # git clone .\desktop-guardian-repo.bundle Desktop-Guardian
   ```
3. **Restore assets & install:** Double-click `install.bat` (auto-calls `scripts\restore_assets.ps1` if assets are missing; pass `-SkipRestoreAssets` to skip). Remaining manual steps: approve the **UAC prompt**, and load `C:\Program Files\Desktop Guardian\extension\chromium` once via **Load unpacked** in Chromium browsers for Italian Subtitles.

**Day-to-day backup commands** (configured via gitignored `backup_config.json`, copied from `backup_config.example.json`):

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\pack_assets.ps1          # pack + upload changed assets (flags: -DryRun, -Force, -SkipUpload)
powershell -ExecutionPolicy Bypass -File .\scripts\restore_assets.ps1       # verify or restore assets (flags: -DryRun, -Force)
powershell -ExecutionPolicy Bypass -File .\scripts\backup_repo.ps1          # create & upload git bundle (flags: -DryRun, -Force, -SkipUpload)
powershell -ExecutionPolicy Bypass -File .\scripts\install_backup_hook.ps1  # optional non-fatal post-commit hook (-Uninstall to remove)
powershell -ExecutionPolicy Bypass -File .\scripts\backup_rclone_conf.ps1   # encrypt & upload rclone.conf.enc (interactive passphrase prompt)
```

Asset-building Python scripts (`scripts\build_quote_audio.py`, `scripts\fetch_artworks.py`, `scripts\fetch_stt_models.py`, `catguard_pipeline\scripts\export_opus_mt.py`, `scripts\build_it_en_lexicon.py`) invoke `pack_assets.ps1` automatically on success unless `--no-pack` is passed (skipped during `--verify` / `--sample-only` / `--limit`).

## Security Notes & Emergency Recovery

- `-Harden` locks down `C:\Program Files\Desktop Guardian` and `C:\ProgramData\DesktopGuardian` with `icacls` and restricts Administrators from casually stopping, pausing, editing, or deleting either service via `sc.exe sdset`.
- On a PC where your daily Windows account is an Administrator, software locks mainly add friction—pairing `-Harden` with a **Standard (non-admin) daily user account** provides the strongest protection.
- Do not commit personal blocklists (`blocklist.json`), `guard.key`, or `*.backup.json` to Git.

If a hardened install ever breaks or you cannot generate an uninstall token, open **PowerShell as Administrator** (or boot into **Safe Mode with Command Prompt**) and run these exact recovery commands matching `scripts/install.ps1` and `scripts/uninstall.ps1`:

```powershell
# 1. Restore default Windows service DACLs so stop/delete work
$defaultSddl = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)"
sc.exe sdset "DesktopGuardianWatchdog" $defaultSddl
sc.exe sdset "DesktopGuardianService" $defaultSddl

# 2. Stop watchdog FIRST, then main service, then delete both
sc.exe stop "DesktopGuardianWatchdog"
sc.exe stop "DesktopGuardianService"
sc.exe delete "DesktopGuardianWatchdog"
sc.exe delete "DesktopGuardianService"

# 3. Stop tray icon and remove autostart entry
Get-Process -Name "guard-tray" -ErrorAction SilentlyContinue | Stop-Process -Force
Remove-ItemProperty -Path "HKLM:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "DesktopGuardianTray" -ErrorAction SilentlyContinue

# 4. Restore standard ACLs and reset child ACLs (locale-independent SIDs)
icacls.exe "C:\Program Files\Desktop Guardian" /inheritance:e /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F"
icacls.exe "C:\Program Files\Desktop Guardian\*" /reset /T /C
icacls.exe "C:\ProgramData\DesktopGuardian" /inheritance:e /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F"
icacls.exe "C:\ProgramData\DesktopGuardian\*" /reset /T /C

# 5. (Optional) Strip the managed block from hosts and flush DNS
notepad "C:\Windows\System32\drivers\etc\hosts"   # delete BEGIN/END DESKTOP-GUARDIAN block
ipconfig /flushdns

# 6. (Optional) Remove browser DoH and SafeSearch policy values
foreach ($p in @("HKLM:\SOFTWARE\Policies\Google\Chrome", "HKLM:\SOFTWARE\Policies\Microsoft\Edge", "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave", "HKLM:\SOFTWARE\Policies\Vivaldi")) {
    Remove-ItemProperty -Path $p -Name "DnsOverHttpsMode" -ErrorAction SilentlyContinue
    Remove-ItemProperty -Path $p -Name "ForceGoogleSafeSearch" -ErrorAction SilentlyContinue
    Remove-ItemProperty -Path $p -Name "ForceYouTubeRestrict" -ErrorAction SilentlyContinue
}
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave" -Name "TorDisabled" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS" -Name "Enabled" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS" -Name "Locked" -ErrorAction SilentlyContinue
# Remove ONLY Desktop Guardian's tracked entries from URLBlocklist / WebsiteFilter\Block (check C:\ProgramData\DesktopGuardian\managed-url-policies.json before deleting subkeys)
Remove-NetFirewallRule -Name "DesktopGuardian-BlockTor-9001" -ErrorAction SilentlyContinue
Remove-NetFirewallRule -Name "DesktopGuardian-BlockTor-9030" -ErrorAction SilentlyContinue

# 7. (Optional) Reset DNS adapters back to automatic (DHCP)
Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and -not $_.Virtual } | ForEach-Object { Set-DnsClientServerAddress -InterfaceIndex $_.ifIndex -ResetServerAddresses }
ipconfig /flushdns

# 8. (Optional) Remove installed binaries and data
Remove-Item -Recurse -Force "C:\Program Files\Desktop Guardian"
Remove-Item -Recurse -Force "C:\ProgramData\DesktopGuardian"
```
