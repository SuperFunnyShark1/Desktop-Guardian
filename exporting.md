# Desktop Guardian v1.0 — Export & Android Porting Specification

This document gives another AI agent or developer everything needed to adapt **all features, UI/UX themes, challenge policies, content assets, and adversarial YouTube anti-bypass defenses** added in **Desktop Guardian v1.0** into the companion Android application.

> **Version:** Desktop Guardian **`v1.0`** (`Cargo.toml` workspace version `1.0.0`, `crates/tray/app.manifest` `1.0.0.0`, `guard-gui` sidebar badge `v1.0`, HTTP User-Agent `DesktopGuardian/1.0`).

---

## Reusable Portable Assets in This Repository

Before writing new Android data files, copy or reference these verified platform-independent assets directly from this repo:

| Asset / File | Purpose | Android Reuse |
| --- | --- | --- |
| `challenges/challenges.json` | Schema v2 quote bank (`338` curated quotes, 3-segment splits, policy rules) | Bundle in `app/src/main/assets/challenges/` and parse via `kotlinx.serialization` / `Gson` (or Rust UniFFI) |
| `challenges/quote_explanations.json` | 1–2 sentence reflection for all 338 quote IDs (`"bible-001"`, etc.) | Display on expandable `"Show Explanation"` toggle in QOTD & Challenges |
| `challenges/audio/*.ogg` + `challenges/audio_manifest.json` | `338` Ogg Vorbis 44.1 kHz mono voice clips ("James", `47.90 MB`, `71.5 min`) + SHA-256 checksums | Play natively via Android `MediaPlayer` / `ExoPlayer` (stream active quote only; verify SHA-256 if stored outside APK assets) |
| `challenges/artworks/*.webp` + `challenges/artworks_manifest.json` | `20` Western public-domain WebP masterpieces (`2.48 MB` total) + SHA-256, artist, year, significance, category tags | Decode natively on Android WebP (`BitmapFactory` / Coil); decode one active painting at a time |
| `crates/shared/src/youtube.rs` | `YOUTUBE_PROXY_DOMAINS`, `YOUTUBE_INFRA_DOMAINS`, `extract_youtube_video_id`, `is_youtube_proxy_url`, `YoutubeWatchBudget` | Port directly to Kotlin or share via UniFFI |
| `crates/shared/src/speech_verify.rs` | Normalized transcript matching & Levenshtein/word diff rules (`0.72` pass threshold) | Pair with Android `SpeechRecognizer` (`EXTRA_PREFER_OFFLINE = true`) |
| `HARDENING.md` | Windows & Android 6-layer adversarial anti-bypass reference | Cross-reference for Windows/Android security parity |

---

## 1. Curated Challenge Quote Bank (`338` Verbatim Quotes) & Audio

### What Changed in Desktop Guardian v1.0
1. **Terminology normalization (`Yahweh` / `Yah` -> `God`)**:
   - `scripts/build_quote_bank.py` (`replace_yahweh_with_god`) replaced every occurrence of `"Yahweh"` / `"Yah"` in World English Bible quotes with `"God"`.
   - Zero occurrences of `Yahweh`/`Yah` remain anywhere in `challenges/challenges.json` or `challenges/quote_explanations.json`.
2. **Removed irrelevant & women-directed quotes**:
   - Removed all **Aristotle** quotes from `PG_SOURCES`.
   - Filtered out quotes directed at women (including Aubrey Stewart / Seneca selections addressed to women) and off-topic Dostoevsky passages.
   - Filtered out non-thematic passages so **every single one of the 338 quotes** aligns directly with one or more of 6 core themes:
     - **Motivation**
     - **Salvation**
     - **Overcoming great difficulty**
     - **Redemption**
     - **The heart**
     - **Sacrifice**
3. **Final Category Breakdown (`338` total)**:
   - `bible`: **187** (World English Bible with `Yahweh` -> `God`)
   - `stoic`: **41** (Marcus Aurelius `19`, Seneca `12`, Epictetus `10`)
   - `dostoevsky`: **34** (*The Brothers Karamazov* `31`, *Crime and Punishment* `3`)
   - `western_classic`: **76** (St. Augustine `13`, Thomas à Kempis `22`, Pascal `8`, Boethius `2`, Emerson `6`, James Allen `14`, Samuel Smiles `10`, Plato `1`)
4. **Audio Pack (`challenges/audio/*.ogg`)**:
   - Re-rendered cleanly with **Supertonic 3** (`M2.json` "James", `total_step = 16`, `speed = 0.9`, 44.1 kHz mono Ogg Vorbis, `-16 LUFS` / `-1.0 dBFS`).
   - All `338 / 338` clips verified (`build_quote_audio.py --verify` PASS).

### How to Adapt to Android
- Reuse `challenges/challenges.json`, `challenges/quote_explanations.json`, and `challenges/audio/*.ogg` **verbatim** (since quotes, IDs, 3-segment typing splits, and audio checksums are already Android-ready and Ogg Vorbis decodes natively on all modern Android API levels).
- Stream **only the active quote's `.ogg`** in `MediaPlayer` / `ExoPlayer` and prefetch at most the next quote to keep RAM minimal.
- Do **not** bundle Moonshine / Silero / `sherpa-onnx` on Android: implement the `SpeechVerifier` abstraction using Android `android.speech.SpeechRecognizer` (`RecognizerIntent.EXTRA_PREFER_OFFLINE = true`) and port `crates/shared/src/speech_verify.rs` normalization + `0.72` threshold.

---

## 2. Western Public-Domain Artworks (`20` Masterpieces) & Persistent Display

### What Changed in Desktop Guardian v1.0
1. **Curated strictly Western masterpieces (`20` paintings, `2.48 MB` total WebP)**:
   - Removed non-Western / off-tone artworks: `great_wave_kanagawa`, `almond_blossoms`, `monk_by_the_sea`, and `the_sower`.
   - Kept 8 and added 12 Western classics in `challenges/artworks_manifest.json`:
     1. *Wanderer above the Sea of Fog* — Caspar David Friedrich (`wanderer_sea_of_fog`)
     2. *The Return of the Prodigal Son* — Rembrandt van Rijn (`return_of_the_prodigal_son`)
     3. *The Storm on the Sea of Galilee* — Rembrandt van Rijn (`storm_sea_of_galilee`)
     4. *The Ninth Wave* — Ivan Aivazovsky (`the_ninth_wave`)
     5. *The Starry Night* — Vincent van Gogh (`starry_night`)
     6. *The Creation of Adam* — Michelangelo (`creation_of_adam`)
     7. *The School of Athens* — Raphael (`school_of_athens`)
     8. *The Voyage of Life: Manhood* — Thomas Cole (`voyage_of_life_manhood`)
     9. *The Voyage of Life: Youth* — Thomas Cole (`voyage_of_life_youth`)
     10. *The Calling of Saint Matthew* — Caravaggio (`calling_of_saint_matthew`)
     11. *The Transfiguration* — Raphael (`transfiguration_raphael`)
     12. *Washington Crossing the Delaware* — Emanuel Leutze (`washington_crossing_delaware`)
     13. *The Heart of the Andes* — Frederic Edwin Church (`heart_of_the_andes`)
     14. *The Cross in the Mountains (Tetschen Altar)* — Caspar David Friedrich (`cross_in_the_mountains`)
     15. *Napoleon Crossing the Alps* — Jacques-Louis David (`napoleon_crossing_the_alps`)
     16. *Oath of the Horatii* — Jacques-Louis David (`oath_of_the_horatii`)
     17. *The Light of the World* — William Holman Hunt (`light_of_the_world`)
     18. *The Rocky Mountains, Lander's Peak* — Albert Bierstadt (`rocky_mountains_landers_peak`)
     19. *Among the Sierra Nevada, California* — Albert Bierstadt (`sierra_nevada`)
     20. *The Fighting Temeraire* — J. M. W. Turner (`fighting_temeraire`)
2. **UI Presentation Changes (`crates/gui/src/main.rs`)**:
   - **Larger painting presentation**: side-by-side layout auto-expands the desktop window (`CHALLENGE_WINDOW_TARGET = 1340 x 840`) so the artwork card takes substantial visual weight rather than a small thumbnail.
   - **Persistent across ALL steps of the quote**: previously only shown on the listen step; now the selected painting remains visible across **every step of the active quote** (`ListenAudio`, `TypeSegment` 1/2/3, and `SpeakQuote`).
   - Deterministic category-aligned artwork selection picks a painting matching the quote's category without repeating across quotes in the same session.

### How to Adapt to Android
- Keep the selected painting pinned as a prominent top/hero card (portrait phones) or left pane (landscape/tablets) throughout **all steps of the active quote**, fading smoothly only when moving to the next quote.
- Show title, artist, year, and significance caption cleanly beneath the artwork.
- Decode only one WebP image at a time (`BitmapFactory` / Coil with strict size constraints) and silently fall back to text-only if an asset is missing.

---

## 3. Hidden Default URL Blocks & 5-Quote Removal Challenges

### What Changed in Desktop Guardian v1.0
1. **Hidden Built-In Default Paths (`crates/shared/src/url_path.rs`, `service/src/main.rs`, `service/src/doh_policy.rs`)**:
   - `STEAM_URL_PATH_PRESET` (`store.steampowered.com/adultonly`, `store.steampowered.com/account/preferences`, `store.steampowered.com/category/hentai`) remains present in config and actively enforced in browser policies & Steam CEF.
   - `is_hidden_default_url_path(...)` filters these 3 paths out of `ServiceStatus.blocked_url_paths`, `total_url_paths`, and `url_policy_status` logs/UI so the user isn't explicitly reminded of those paths.
   - Removed the `"Add Steam Preset"` button from GUI and preset command copy from UI/CLI.
2. **Challenge Action Quote Counts (`crates/shared/src/quote_challenge.rs`)**:
   - `remove_domain`: increased from `1` -> **`5` quotes**.
   - `remove_url_path`: increased from `1` -> **`5` quotes**.
   - Complete action table (all sessions start with `"bible"` first, rotate categories across `"bible"`, `"stoic"`, `"dostoevsky"`, `"western_classic"`, and avoid the last **75** completed quote IDs):

| Action | Required Quotes | Special Rules |
| --- | :---: | --- |
| `pause` | **4** (bumps to **5**) | Bumps to **5** if any of first 4 is `"short"` (`< 22` words) OR total words `< 100` |
| `uninstall` | **7** | Bible first |
| `remove_domain` | **5** | Bible first |
| `remove_url_path` | **5** | Bible first |
| `disable_youtube_guard` | **2** | Bible first |
| `remove_keyword` | **1** | Bible first |
| `quit_tray` | **1** | Bible first |

- **Mic Skip Rule**: Skipping microphone speech verification adds **+1 extra distinct quote ONCE per session** (`MicSkipExtraQuoteMode::OncePerSession`) — e.g., a 5-quote `remove_domain` or bumped `pause` challenge becomes **6 quotes total**.

### How to Adapt to Android
- Store any built-in default blocked paths/domains (such as adult store/search sections or porn domains) in a hardcoded internal baseline rule set inside your blocker repository (`DefaultBaselineRules`) and merge them silently into your VPN DNS + Accessibility URL matcher without rendering them in the editable blocklist RecyclerView/LazyColumn.
- Enforce the exact same **5-quote challenge** whenever the user attempts to remove a blocked domain, package, or URL rule on Android (and **7 quotes** for disabling Device Admin / uninstalling protection).

---

## 4. Quote of the Day Tab & Dual Emotional Themes

### What Changed in Desktop Guardian v1.0
1. **New Quote of the Day Tab (`Page::QuoteOfTheDay` in `crates/gui/src/main.rs`)**:
   - Deterministic daily selection (`select_quote_of_the_day_index(N, day_num, offset)`):
     - Computes `day_num = days_from_civil(year, month, day)`.
     - Finds `stride` starting at `137`, incrementing by `2` while `gcd(stride, N) != 1`.
     - Computes `index = ((day_num + offset).rem_euclid(N) * stride + 41) % N`.
     - Guarantees every quote in the `338`-quote bank is visited once before any repeat.
   - Features:
     - Today's formatted calendar date header.
     - Featured Western public-domain painting matched to the quote's category.
     - Verbatim quote in serif typography + author/source badge.
     - Expandable `"Show Explanation"` reflection card (`challenges/quote_explanations.json`).
     - On-demand James `.ogg` audio playback button.
     - Interactive `"Carry Into Today"` toggle button letting the user mark commitment to the daily passage.
     - Optional browse controls (`offset` stepping) while defaulting cleanly to `offset = 0` (today).
2. **Radiant Dawn Light Mode — Quote of the Day (`ThemeMode::QotdLight` in `crates/gui/src/theme.rs`)**:
   - Emotional direction: **hopeful, brilliant, power, perseverance, a new day**.
   - Exact color palette:
     - Main background (`QOTD_BG`): `#FBF7EE` (warm sunlit parchment)
     - Sidebar / navigation (`QOTD_SIDEBAR`): `#F3ECDC`
     - Primary card (`QOTD_CARD`): `#FFFFFF`
     - Warm tinted card (`QOTD_CARD_WARM`): `#FFF9EC`
     - Borders (`QOTD_BORDER`): `#E6D5B0`
     - Primary gold accent (`QOTD_GOLD`): `#C98A1C`
     - Deep gold / button emphasis (`QOTD_GOLD_DEEP`): `#9A630A`
     - Sunbeam highlight (`QOTD_SUNBEAM`): `#F2B738`
     - Primary ink text (`QOTD_INK`): `#1E1B16`
     - Secondary muted text (`QOTD_MUTED`): `#5F5544`
     - Hopeful emerald confirmation (`QOTD_HOPE_GREEN`): `#1D7A4C`
3. **Pitch-Black Obsidian Mode — Active Challenges (`ThemeMode::ChallengeObsidian` in `crates/gui/src/theme.rs`)**:
   - Emotional direction: **consequences, remember, think, do not give up, know what you are doing** (pure black rather than dark blue).
   - Exact color palette:
     - Canvas background (`CH_BG_BLACK`): `#070708`
     - Sidebar background (`CH_SIDEBAR_BLACK`): `#040405`
     - Elevated card surface (`CH_SURFACE`): `#0E0E10`
     - Deep surface / typing box (`CH_SURFACE_DEEP`): `#09090B`
     - Subtle border (`CH_BORDER`): `#242428`
     - Strong border (`CH_BORDER_STRONG`): `#3D3D44`
     - Consequence crimson (`CH_CRIMSON`): `#C23B33`
     - Warning amber (`CH_EMBER`): `#D48A29`
     - Action button fill (`CH_BTN_FILL`): `#19191D`
     - Crisp ivory text (`CH_TEXT`): `#EAE8E3`
     - Stone muted text (`CH_MUTED`): `#8A8884`
   - UX Elements:
     - High-contrast top **Reckoning Banner**: `"STOP. THINK. KNOW WHAT YOU ARE DOING."`
     - Prominent abort CTA: **`"Step Back & Keep Protection"`** (kept easy to click so backing out is frictionless while pushing forward demands deliberate effort).

### How to Adapt to Android (Jetpack Compose / Material 3)
- Map `ThemeMode` to three distinct Compose color schemes (`DefaultAppDarkScheme`, `QotdLightColorScheme`, `ChallengeObsidianColorScheme`) driven by current route:
  - Set `SystemBars` / status bar light icons (`isAppearanceLightStatusBars = true` with `#F3ECDC`) on the Quote of the Day tab, and pitch-black `#040405` status/nav bar (`isAppearanceLightStatusBars = false`) during any active Challenge route!
  - Port `select_quote_of_the_day_index` verbatim (`stride = 137`, `BigInteger`/Long Euclidean modulo) so the Android app even shows the **exact same Quote of the Day** as Windows on any calendar date!

---

## 5. Six-Layer Adversarial YouTube Anti-Bypass Hardening (Windows -> Android)

Desktop Guardian v1.0 treats the user as a motivated adversary. Below is every Windows defense built in `v1.0` alongside its direct Android implementation equivalent.

### Layer 1: Curated Blocklists (Clients, Patchers, Logins & Proxy Portals)
- **Windows (`crates/service/src/process_enforcer.rs` & `crates/shared/src/youtube.rs`)**:
  - `BUILTIN_YOUTUBE_BYPASS_EXES`: `freetube.exe`, `grayjay.exe`, `grayjay.desktop.exe`, `vacuumtube.exe`, `materialious.exe`, `minitube.exe`, `smtube.exe`, `plasmatube.exe`, `youtube-music.exe`, `ytmdesktop.exe`, `youtube music.exe`, `youtube music desktop app.exe`, `pear-desktop.exe`, `mytube.exe`, `awesometube.exe`, `tubecast.exe`, `yt-dlp.exe`, `yt-dlp_x86.exe`, `yt-dlp_min.exe`, `youtube-dl.exe`, `ytdl.exe`, `yt-dlg.exe`, `tartube.exe`, `stacher.exe`, `stacher7.exe`, `parabolic.exe`, `open-video-downloader.exe`, `4kvideodownloader.exe`, `4kvideodownloaderplus.exe`, `clipgrab.exe`, `ytdownloader.exe`, `mediahuman-youtube-downloader.exe`, `cobalt-desktop.exe`.
  - `YOUTUBE_PROXY_DOMAINS`: 49 curated Invidious/Piped instances and web proxies (`yewtu.be`, `invidious.*`, `piped.*`, `skipcut.com`, `poketube.fun`, `viewpure.com`, `safeshare.tv`, `video.link`, `hooktube.com`, `cloudtube.cadence.moe`, `materialious.com`, `cobalt.tools`, `y2mate.com`, `ssyoutube.com`, `savefrom.net`, `en.savefrom.net`, `9xbuddy.com`, `loader.to`, `freetubeapp.io`, `grayjay.app`).
  - **Strict safety invariant**: `YOUTUBE_PROXY_DOMAINS` **never** includes `youtube.com`, `www.youtube.com`, `youtu.be`, `i.ytimg.com`, or `googlevideo.com`, so AI classification and allowed educational videos stay unbroken. If the user explicitly blocks `youtube.com`, `expand_effective_blocked_domains` adds all 11 domains in `YOUTUBE_INFRA_DOMAINS`.
- **Android Equivalent**:
  Merge and deduplicate this curated Android package blocklist:
  - Patched clients: `app.revanced.android.youtube`, `app.rvx.android.youtube`, `app.morphe.android.youtube`, `app.revanced.android.apps.youtube.music`, `com.vanced.android.youtube`, `com.biomes.vanced`
  - Patchers & MicroG/GmsCore: `app.revanced.manager.flutter`, `app.morphe.manager`, `app.revanced.android.gms`, `app.morphe.android.gms`
  - Open-source front-ends: `org.schabi.newpipe`, `org.polymorphicshade.tubular`, `InfinityLoop1309.NewPipeEnhanced`, `com.github.libretube`, `free.rm.skytube.oss`, `free.rm.skytube.extra`, `com.futo.platformplayer`, `com.futo.platformplayer.playstore`, `com.github.lamarios.clipious`
  - Android TV & clones: `org.smarttube.stable`, `org.smarttube.beta`, `com.teamsmart.videomanager.tv`, `free.tube.premium.advanced.tuber`, `by.green.tuber`, `com.kapp.youtube.final`, `vpa.videoplayer.smarttube`

### Layer 2: Dynamic Detection (Catches Renamed Binaries / Custom Package IDs)
- **Windows (`crates/service/src/pe_meta.rs`, `process_enforcer.rs`, `tray/src/keyword_watcher.rs`)**:
  - `PeMetaCache` reads Win32 `VS_VERSION_INFO` (`OriginalFilename`, `ProductName`, `InternalName`) cached by `(path, len, mtime)`. Renamed `FreeTube.exe`, `Grayjay.exe`, or `tor.exe` binaries and dedicated install paths (`\FreeTube\`, `\Grayjay\`, etc.) still get terminated.
  - `DynamicBrowserRegistry` discovers browsers dynamically via `HKLM/HKCU\SOFTWARE\Clients\StartMenuInternet` AND PE identity checks on unknown `Chrome_WidgetWin_*` / `MozillaWindowClass` windows (also expanding `BROWSER_EXES` to 26 browsers: Zen, Floorp, LibreWolf, Waterfox, Thorium, Arc, Opera GX, DuckDuckGo, Mullvad, Pale Moon, Chromium, etc.).
- **Android Equivalent**:
  - Use `PackageManager.queryIntentActivities()` with `ACTION_VIEW` for `https://www.youtube.com/watch?v=test` and `https://youtu.be/test` (declare `<queries>` for `https` `ACTION_VIEW` and/or `QUERY_ALL_PACKAGES` for sideloaded personal builds).
  - Query generic browsers via `https://example.com` `ACTION_VIEW` (plus `CATEGORY_APP_BROWSER`) and subtract general browsers from the YouTube intent matches — any non-browser app claiming `youtube.com`/`youtu.be` is dynamically blocked, catching custom/randomized ReVanced package IDs!
  - Listen for `ACTION_PACKAGE_ADDED` / `ACTION_PACKAGE_REPLACED` broadcasts to invalidate and refresh the verdict cache immediately when a new APK is sideloaded.

### Layer 3: Two-Tier Heuristics & Developer/Media Safe Shields
- **Windows (`process_enforcer.rs`, `shared/src/schema.rs`)**:
  - `CRITICAL_PROCESS_DENYLIST` + `SAFE_DEV_AND_MEDIA_EXES` explicitly shield Android Studio (`studio64.exe`), `adb.exe`, `emulator.exe`, `qemu-system-x86_64.exe`, `java.exe`/`javaw.exe`, `code.exe`, `cargo.exe`, `rustc.exe`, `python.exe`, `node.exe`, `ffmpeg.exe`, `vlc.exe`, `mpv.exe`, Steam, and browsers.
  - `BlocklistConfig.allowed_processes` offers a per-user override allowlist.
  - High-confidence tokens (`YOUTUBE_BYPASS_HEURISTIC_TOKENS`) terminate immediately; ambiguous terms (`AMBIGUOUS_OBSERVE_TOKENS`: `"youtube"`, `"tuber"`, `"ytdl"`) emit non-destructive `ObserveAlert` diagnostics (`guard-service.log`, `guard-client status`, GUI Overview).
- **Android Equivalent**:
  - Scan `packageName` and `ApplicationInfo.loadLabel(pm)` case-insensitively:
    - High-confidence auto-block: `revanced`, `rvx`, `morphe`, `vanced`, `newpipe`, `libretube`, `pipepipe`, `tubular`, `skytube`, `grayjay`, `smarttube`, `clipious`, `invidious`, `piped`
    - Observe/confirm tier + user allowlist override: `tuber` (avoids falsely locking out unrelated apps like transit/map apps).

### Layer 4: Network-Layer Filtering, DoH Disable & Private DNS / VPN Detection
- **Windows (`doh_policy.rs`, `dns_check.rs`, `main.rs`)**:
  - Enforces Chromium `BuiltInDnsClientEnabled = 0` alongside `DnsOverHttpsMode = "off"` across Chrome, Edge, Brave, Vivaldi (plus Firefox `DNSOverHTTPS\Enabled = 0, Locked = 1`).
  - Auto-syncs `YOUTUBE_PROXY_DOMAINS` to `hosts` via `expand_effective_blocked_domains` without breaking `youtube.com`.
  - `dns_check.rs` warns on Windows 11 OS DoH (`DoHPolicy`, `EnableAutoDoh`, `DohInterfaceSettings`) and active VPN/WARP adapters (`ipconfig /all` excluding disconnected adapters).
- **Android Equivalent**:
  - Implement a local `VpnService` DNS filter capturing UDP/TCP DNS queries (`addDnsServer("10.0.0.2")`, `addRoute("10.0.0.2", 32)`):
    - Always sinkhole `YOUTUBE_PROXY_DOMAINS` when YouTube Guard is enabled.
    - During full lockout (after 40m budget exhausted or strict block), block `youtubei.googleapis.com`, `googlevideo.com`, `ytimg.com`, `youtube.com`, and `youtu.be`.
  - Check `ConnectivityManager.getLinkProperties(activeNetwork)?.isPrivateDnsActive()` — Android Private DNS (DoT port 853) bypasses local DNS-only VPN interceptors, so surface a persistent warning and rely on `AccessibilityService` URL filtering when Private DNS is active.
  - Note proxy front-end loophole: LibreTube/Piped/Invidious relay video streams without calling `googlevideo.com`, so Layers 1–3 + browser Accessibility URL blocking remain mandatory.
  - Handle `VpnService.onRevoke()`: if the user turns on another VPN, Android revokes your VPN slot — detect revocation immediately and escalate Accessibility lockdown.

### Layer 5: Browser URLs, Proxies, PWAs, Anti-Kill Sentinel & Clock-Tamper Defense
- **Windows (`crates/tray/src/keyword_watcher.rs`, `crates/service/src/tray_sentinel.rs`, `crates/service/src/main.rs`)**:
  - Expanded `extract_youtube_video_id` supports `m.youtu.be/<id>`, `/v/<id>`, `/e/<id>`, and Invidious/Piped proxy paths (`/watch?v=`, `/latest_version?id=`, etc.).
  - Visiting any proxy URL (`is_youtube_proxy_url`) in any browser triggers immediate progressive blocking (`NavigateBack` -> `Ctrl+W` -> `WM_CLOSE`).
  - Segment-aware SMTC AUMID matching (`is_browser_aumid_with_extras`, avoiding short-token substrings like `"dia"` matching `VLC.MediaPlayer`) + `yt_cache` (`MAX_RECENT_EVALS = 25`) + chromeless `--app=` PWA lockout guard (`is_chromeless_youtube_watch_title` blocks after 2s during 40m lockout if not verified `Allowed`).
  - `TraySentinel` relaunches `guard-tray.exe` into the active WTS desktop session within 10s if killed via Task Manager during live `--service --enforce` mode (unless `QuitTray` challenge was completed).
  - `NetClockAnchor` / `effective_budget_now` anchors UTC via `net_time` and clamps forward local clock jumps (`> 300s`) so setting Windows time ahead cannot reset budgets or cooldowns.
- **Android Equivalent**:
  - In `AccessibilityService`, inspect URL bars of Chromium/Firefox/extension-capable browsers (Chrome, Firefox/Fenix, Brave, Vivaldi, Edge, Samsung Internet, Opera, Kiwi, DuckDuckGo) + WebView hosts; run `is_youtube_proxy_url` and `extract_youtube_video_id`.
  - Use Android `MediaSessionManager` (`NotificationListenerService` permission) for background/PiP media playback tracking (exact counterpart to Windows SMTC).
  - Guard `com.android.settings` (App Info force-stop / Accessibility disable screen for your own app), `com.android.packageinstaller`, `com.google.android.packageinstaller`, and extension pages (`about:addons` on Firefox/Kiwi) during active lockouts behind the 5-quote challenge.
  - Track watch budgets with `SystemClock.elapsedRealtime()` + periodic HTTPS `Date:` header checks (not mutable `System.currentTimeMillis()`).

### Layer 6: System-Level Enforcement (Optional Tier 2)
- **Windows**: Optional Standard User + external Admin account, AppLocker/WDAC, and router DNS/firewall DoT blocking (never forced by installer defaults).
- **Android Equivalent**:
  - Keep standard mode (Accessibility + UsageStats + local DNS `VpnService`) as default so normal development/sideloading isn't broken.
  - Abstract enforcement behind an `EnforcementBackend` interface so **Device Owner** (`DevicePolicyManager.isDeviceOwnerApp`) can be layered optionally later:
    - `dpm.setPackagesSuspended(admin, blockedPackages, true)` prevents blocked apps from even launching.
    - `dpm.addUserRestriction(admin, UserManager.DISALLOW_INSTALL_UNKNOWN_SOURCES_GLOBALLY)` blocks sideloading during strict focus windows (keep `DISALLOW_DEBUGGING_FEATURES` off so ADB recovery works).
    - Provision manually via ADB only when desired: `adb shell dpm set-device-owner <your.package.id>/.DeviceAdminReceiver` (requires removing Google/work accounts beforehand).

---

## 6. Android Agent Implementation Checklist

1. **Import Assets**: Copy `challenges/challenges.json`, `challenges/quote_explanations.json`, `challenges/artworks/*.webp`, `challenges/artworks_manifest.json`, `challenges/audio/*.ogg`, and `challenges/audio_manifest.json` (remember quotes are already `Yahweh -> God`, curated to 338 quotes, and artworks are 20 Western masterpieces).
2. **Port Shared Challenge Engine & Themes**:
   - Port `QuoteChallengeManager` rules (`remove_domain`/`remove_url_path` = 5 quotes, Bible first, mic skip = +1 once/session, `0.72` speech similarity threshold).
   - Port `select_quote_of_the_day_index` + build the **Quote of the Day** screen in **Radiant Dawn Light (`#FBF7EE`)** and **Challenge** screens in **Pitch-Black Obsidian (`#070708`)** keeping artwork visible across every step of each quote.
   - Support hidden baseline URL/domain rules internally without displaying them in the editable list.
3. **Implement App Blocker Pipeline**:
   - Layer 1 curated package blocklist + Layer 2 `queryIntentActivities` (`ACTION_VIEW` for YouTube URLs minus browsers) + Layer 3 two-tier heuristic matcher (`tuber` observe/allowlist-protected) + `ACTION_PACKAGE_ADDED` cache invalidation.
4. **Implement Local DNS `VpnService` + Private DNS / Revoke Watchers**:
   - Always sinkhole `YOUTUBE_PROXY_DOMAINS`; escalate to full `YOUTUBE_INFRA_DOMAINS` during strict lockout; warn loudly if `isPrivateDnsActive()` is true or VPN is revoked.
5. **Implement `AccessibilityService` + `MediaSessionManager` + Clock Guard**:
   - Browser/WebView URL filtering, proxy blocking, Firefox extension/installer protection during strict lockout, background `MediaSession` time accounting, and `elapsedRealtime()` + HTTPS `Date:` anti-clock-tamper checks.
6. **Keep Device Owner (`DevicePolicyManager`) Optional**:
   - Wrap suspension/restrictions behind an opt-in `DeviceOwnerBackend` only activated when `isDeviceOwnerApp == true`.
