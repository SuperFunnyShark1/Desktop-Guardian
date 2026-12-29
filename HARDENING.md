# Desktop Guardian — Adversarial Hardening & Android Adaptation Blueprint

This document summarizes the multi-layer anti-bypass architecture implemented in Desktop Guardian (Windows) and provides the direct architectural mapping for your companion Android YouTube blocker.

---

## Part 1: Windows Anti-Bypass Architecture Implemented

### Layer 1: Curated Client & Proxy Blocklists
- **Processes (`crates/service/src/process_enforcer.rs` -> `BUILTIN_YOUTUBE_BYPASS_EXES`)**:
  Automatically terminates dedicated desktop YouTube clients, wrappers, and downloaders whenever protection is unpaused and YouTube AI Guard is enabled:
  `FreeTube`, `Grayjay`, `VacuumTube`, `Materialious`, `Minitube`, `SMTube`, `PlasmaTube`, `ytmdesktop`, `YouTube Music`, `pear-desktop`, `MyTube`, `AwesomeTube`, `TubeCast`, `yt-dlp`, `youtube-dl`, `Tartube`, `Stacher`, `Parabolic`, `Open-Video-Downloader`, `4K Video Downloader`, `ClipGrab`, `YTDownloader`, `MediaHuman`, `Cobalt`.
- **Proxy Web Front-Ends & Downloaders (`crates/shared/src/youtube.rs` -> `YOUTUBE_PROXY_DOMAINS`)**:
  Automatically merged into the Windows `hosts` file via `expand_effective_blocked_domains(...)` whenever `youtube_guard_enabled == true && !paused` (covering Invidious, Piped, `skipcut.com`, `poketube.fun`, `viewpure.com`, `safeshare.tv`, `video.link`, `hooktube.com`, `cloudtube.cadence.moe`, `materialious.com`, `cobalt.tools`, `y2mate.com`, `ssyoutube.com`, `savefrom.net`, etc.).
  - **Crucial design rule**: `youtube.com`, `www.youtube.com`, `youtu.be`, `i.ytimg.com`, and `googlevideo.com` are **never** blocked by default so `youtube_fetch.rs` and educational/productive videos continue working normally. If you explicitly add `youtube.com` to your user domain blocklist, `expand_effective_blocked_domains` automatically expands `YOUTUBE_INFRA_DOMAINS`.

### Layer 2: Dynamic Client & Browser Discovery (Catches Renamed/Unlisted Binaries)
- **PE Version Metadata & Directory Inspection (`crates/service/src/pe_meta.rs`, `crates/service/src/process_enforcer.rs`)**:
  Uses Win32 `GetFileVersionInfoW` / `VerQueryValueW` cached by `(path, file_size, modified_time)` in `PeMetaCache`. Even if `FreeTube.exe`, `Grayjay.exe`, `tor.exe`, or `yt-dlp.exe` is copied and renamed to `study_tool.exe`, its embedded PE `OriginalFilename`, `ProductName`, `InternalName`, or install directory (`\FreeTube\`, `\Grayjay\`, etc.) still triggers termination.
- **Dynamic Browser Discovery (`crates/tray/src/keyword_watcher.rs` -> `DynamicBrowserRegistry`)**:
  - Expanded static browser coverage to 26 desktop browsers (Zen, Floorp, LibreWolf, Waterfox, Thorium, Arc, Mullvad, Pale Moon, DuckDuckGo, Chromium, Falkon, Opera GX, etc.) and SMTC AUMID segment-aware matching.
  - Queries `HKLM\SOFTWARE\Clients\StartMenuInternet` and `HKCU\SOFTWARE\Clients\StartMenuInternet` (`shell\open\command`) on startup and every 60s / on-demand.
  - Inspects PE `OriginalFilename` & `ProductName` for unknown foreground windows whose Win32 class is `Chrome_WidgetWin_*` or `MozillaWindowClass` (strictly excluding `steam.exe`, `code.exe`, `discord.exe`, `spotify.exe`, `guard-gui.exe`, `studio64.exe`, etc.), catching renamed browser executables too.

### Layer 3: Two-Tier Heuristic Detection & Safe Workflow Shielding
- **Explicit Safe Shield (`SAFE_DEV_AND_MEDIA_EXES` & `CRITICAL_PROCESS_DENYLIST`)**:
  Protects Android Studio (`studio64.exe`), `adb.exe`, `emulator.exe`, `qemu-system-x86_64.exe`, `java.exe`/`javaw.exe`, `code.exe`, `cargo.exe`, `rustc.exe`, `python.exe`, `node.exe`, `ffmpeg.exe`, `vlc.exe`, `mpv.exe`, browsers, and Windows core binaries from any heuristic kill.
- **Two-Tier Action**:
  - High-confidence bypass tokens (`YOUTUBE_BYPASS_HEURISTIC_TOKENS`: `freetube`, `grayjay`, `invidious`, `piped`, `newpipe`, `revanced`, `morphe`, etc.) terminate immediately.
  - Ambiguous terms (`AMBIGUOUS_OBSERVE_TOKENS`: `youtube`, `tuber`, `ytdl`) emit non-destructive `ObserveAlert` warnings in `guard-service.log`, `guard-client status`, and the GUI Overview without risking false-positive kills.
  - Configurable `allowed_processes` in HMAC-signed `blocklist.json` provides an explicit allowlist override.

### Layer 4: Network, DNS & Clock-Tamper Hardening
- **Chromium Built-In DNS Disabled (`crates/service/src/doh_policy.rs`)**:
  Enforces `BuiltInDnsClientEnabled = 0` alongside `DnsOverHttpsMode = "off"` for Chrome, Edge, Brave, and Vivaldi (and Firefox `DNSOverHTTPS\Enabled = 0, Locked = 1`) so browsers cannot bypass `hosts` + `ipconfig /flushdns`.
- **Windows 11 OS DoH & VPN/WARP Detection (`crates/service/src/dns_check.rs`)**:
  Detects Windows OS-level DNS-over-HTTPS policies/interfaces (`DoHPolicy`, `EnableAutoDoh`, `DohInterfaceSettings`) and active VPN/WARP tunnel adapters (`ipconfig /all`), surfacing warnings in `guard-client status` and the GUI Overview.
- **Internet-Anchored Budget Clock Guard (`crates/service/src/main.rs` -> `effective_budget_now`)**:
  Periodically anchors UTC time via `net_time` (outside `GuardState` lock). If the local Windows clock is jumped forward >5 minutes ahead of real elapsed time, YouTube/Steam 6h resets and 4-day override cooldowns clamp to the anchored internet clock.

### Layer 5: Browser, PWA & Service-Tray Hardening
- **Proxy URL Blocking (`keyword_watcher.rs`)**:
  Visiting any curated or heuristic YouTube proxy URL (`yewtu.be`, `piped.*`, `invidious.*`, `skipcut.com`, etc.) in a browser triggers immediate progressive blocking (`NavigateBack` -> `Ctrl+W` -> `WM_CLOSE`), even if the `hosts` file cache hasn't expired or VPN DNS is active. Also extracts video IDs from proxy watch/embed/latest_version URLs.
- **Chromeless / `--app=` YouTube PWA Guard (`keyword_watcher.rs`)**:
  When `url_text` is unreadable (`--app=` PWA window or fullscreen), matches window titles against all 25 recent/cached AI verdicts; if the 40m limit is already active and an unverified ` - YouTube` watch window stays chromeless for >=2s, applies progressive blocking.
- **Tray Sentinel (`crates/service/src/tray_sentinel.rs`)**:
  Active in `--service --enforce` mode: if `guard-tray.exe` is killed via Task Manager without completing a `QuitTray` quote challenge, `guard-service` automatically relaunches it into the active console desktop session after a 10s grace period (30s cooldown).

---

## Part 2: Verification & How to Test Safely on Windows

1. **Automated Unit Tests & Release Build**:
   ```powershell
   cargo test --workspace
   cargo build --release --workspace
   ```
2. **Renamed Decoy Process Test** (never kills real browsers/tools):
   Run `guard-service --console --test-block-process notepad.exe` or unit test `youtube_clients_renamed_binaries_and_safe_dev_allowlists` in `process_enforcer.rs`.
3. **Browser Policy Verification**:
   Inspect `chrome://policy`, `edge://policy`, `brave://policy`, or `vivaldi://policy` to verify `DnsOverHttpsMode = off` and `BuiltInDnsClientEnabled = 0`.
4. **Proxy Hosts Verification**:
   Verify `expand_effective_blocked_domains(&[], true)` emits `yewtu.be` / `piped.video` in `hosts` without touching `youtube.com` or `i.ytimg.com`.
5. **Diagnostics Inspection**:
   Run `guard-client status` to inspect `DNS warning`, `Tray sentinel`, and `Heuristic alert`.

---

## Part 3: Optional Tier 2 System-Level Windows Enforcement (Not Enabled Automatically)

- **Best non-destructive hardening**: Move daily work to a **Standard Windows User** account with an external Administrator account (prevents stopping services, editing `hosts`, modifying `HKLM\SOFTWARE\Policies`, or installing system-wide drivers without elevation).
- **AppLocker / Windows Defender Application Control (WDAC)**: Can block unsigned binaries in `%UserProfile%\Downloads` / `%LocalAppData%\Temp`. Trade-off: adds friction when running freshly built Rust/Android debug binaries unless developer directories are explicitly allowlisted.
- **Router-level DNS / Firewall (Blocking TCP/UDP 853 DoT & DoH IPs)**: Stops encrypted DNS even over OS-level DoH; trade-off: cannot prevent third-party VPN tunnels unless UDP 51820/443 VPN endpoints are filtered at the gateway.

---

## Part 4: Android Companion Adaptation Blueprint (6 Layers)

Use this mapping when porting Desktop Guardian's anti-bypass defenses into your Android app:

### Layer 1: Curated Package Blocklist (Merged & Deduplicated)
Equivalent to `BUILTIN_YOUTUBE_BYPASS_EXES`:
- **Patched clients**: `app.revanced.android.youtube`, `app.rvx.android.youtube`, `app.morphe.android.youtube`, `app.revanced.android.apps.youtube.music`, `com.vanced.android.youtube`, `com.biomes.vanced`
- **Patchers & MicroG/GmsCore** (stops fresh custom-package repacking/sign-in): `app.revanced.manager.flutter`, `app.morphe.manager`, `app.revanced.android.gms`, `app.morphe.android.gms`
- **Open-source front-ends**: `org.schabi.newpipe`, `org.polymorphicshade.tubular`, `InfinityLoop1309.NewPipeEnhanced`, `com.github.libretube`, `free.rm.skytube.oss`, `free.rm.skytube.extra`, `com.futo.platformplayer`, `com.futo.platformplayer.playstore`, `com.github.lamarios.clipious`
- **Android TV & third-party clones**: `org.smarttube.stable`, `org.smarttube.beta`, `com.teamsmart.videomanager.tv`, `free.tube.premium.advanced.tuber`, `by.green.tuber`, `com.kapp.youtube.final`, `vpa.videoplayer.smarttube`

### Layer 2: Dynamic YouTube Intent-Filter Detection
Equivalent to `PeMetaCache` + `DynamicBrowserRegistry` (catches custom/randomized ReVanced package IDs):
- Declare `<queries>` for `https` `ACTION_VIEW` intents (or `QUERY_ALL_PACKAGES` if Play Store policy allows / sideloaded personal APK).
- Query `PackageManager.queryIntentActivities()` with `MATCH_DEFAULT_ONLY` (plus `GET_RESOLVED_FILTER`) for:
  - `https://www.youtube.com/watch?v=test`
  - `https://youtu.be/test`
- Subtract known browsers (query `ACTION_VIEW` on `https://example.com` and check `Intent.CATEGORY_APP_BROWSER` — any app claiming `youtube.com` / `youtu.be` that does NOT claim generic `example.com` web browsing is dynamically flagged as a YouTube client!).
- Re-scan immediately on `ACTION_PACKAGE_ADDED` / `ACTION_PACKAGE_REPLACED` broadcasts so newly sideloaded APKs never hit a stale cache.

### Layer 3: Heuristic Package & App-Label Matcher (Two-Tier)
Equivalent to `YOUTUBE_BYPASS_HEURISTIC_TOKENS` vs `AMBIGUOUS_OBSERVE_TOKENS`:
- Case-insensitive substring scan against `packageName` AND `ApplicationInfo.loadLabel(pm)`:
  `revanced`, `rvx`, `morphe`, `vanced`, `newpipe`, `libretube`, `pipepipe`, `tubular`, `skytube`, `grayjay`, `smarttube`, `clipious`, `invidious`, `piped`, plus ambiguous `tuber`.
- **Recommendation**: Auto-block high-confidence tokens (`revanced`, `rvx`, `morphe`, `newpipe`, `libretube`, `tubular`, `skytube`, `grayjay`, `smarttube`, `clipious`, `invidious`, `piped`), while putting ambiguous tokens (`tuber`) into an observe/confirm tier with an explicit user allowlist so unrelated apps (e.g., transit/subway or utility apps) don't cause permanent lockouts.

### Layer 4: Local `VpnService` DNS Filter + Private DNS Detection
Equivalent to `hosts_manager` + `DohPolicyManager` + `dns_check`:
- Intercept UDP/TCP port 53 inside a local `VpnService` TUN interface (`Builder.addDnsServer("10.0.0.2")` / `addRoute("10.0.0.2", 32)` without capturing all non-DNS traffic, saving huge battery!) and sinkhole (`NXDOMAIN` / `0.0.0.0`) proxy front-ends (`YOUTUBE_PROXY_DOMAINS`) always, and during full lockout sinkhole `youtubei.googleapis.com`, `googlevideo.com`, `ytimg.com`, `youtube.com`, `youtu.be`.
- **Android Private DNS (DoT port 853) loophole**: Detect `ConnectivityManager.getLinkProperties(activeNetwork)?.isPrivateDnsActive()` — when enabled on Android 9+, OS DoT bypasses local DNS-only VPN interceptors! Surface a prominent persistent warning (or pause/lockout warning) prompting the user to set Private DNS to Off/Automatic, and keep `AccessibilityService` browser URL-bar inspection active as the fallback!
- **Proxy client loophole**: Proxy-based apps (LibreTube, Piped, Invidious, SkipCut) do **not** always hit `googlevideo.com` directly, so Layer 1/2/3 (killing/closing the app & blocking proxy domains in browser Accessibility + local DNS) must layer alongside network filtering.
- **VPN Slot Trade-off**: Android allows only **one** active `VpnService` at a time. Starting a third-party VPN revokes your blocker's `VpnService.onRevoke()`; detect `onRevoke()` immediately and escalate Accessibility blocking on browsers + VPN apps if strict mode is active.

### Layer 5: Browser URL Filtering & Anti-Bypass Lockout
Equivalent to `keyword_watcher.rs` + `TraySentinel`:
- In `AccessibilityService` (`TYPE_WINDOW_STATE_CHANGED` / `TYPE_WINDOW_CONTENT_CHANGED`), read browser URL bars (supporting Chrome, Firefox/Fenix, Brave, Vivaldi, Edge, Samsung Internet, Opera, DuckDuckGo, Kiwi, etc.) rather than killing browsers—check `extract_youtube_video_id` + `is_youtube_proxy_url`.
- **Strict-lockout anti-tamper protections**:
  - Protect `com.android.settings` (App Info force-stop/clear-data/Accessibility disable pages for your own package ID) and `com.google.android.packageinstaller` / `com.android.packageinstaller` during active strict lockouts, gated behind your multi-quote reflection challenge + short cooldown.
  - Detect Firefox / Kiwi extensions (`about:addons`) or WebView/Custom Tabs hosts when watching `youtube.com` inside another app (inspect `AccessibilityEvent.packageName` + browser/WebView URL or YouTube media notification `MediaSessionManager` — Android's exact equivalent of Windows SMTC!).
  - Use `SystemClock.elapsedRealtime()` + periodic server `Date:` header checks (matching `net_time.rs` / `effective_budget_now`) instead of `System.currentTimeMillis()` so changing Android's date/time in Settings cannot reset budgets or cooldowns.

### Layer 6: System-Level Enforcement (`DevicePolicyManager` / Device Owner)
- **Should you assume Device Owner?** **No.** Keep Device Owner strictly **optional (Tier 2)** because provisioning (`adb shell dpm set-device-owner ...`) requires removing all Google/work accounts (or factory reset), shows persistent management UI, and prevents normal side-loading/ADB iterations if `DISALLOW_INSTALL_UNKNOWN_SOURCES_GLOBALLY` is applied indiscriminately.
- **Architecture**: Define a clean `EnforcementBackend` interface:
  - *Standard Tier (Accessibility + UsageStats/Overlay + local DNS `VpnService`)*: Non-destructive fallback (`GLOBAL_ACTION_BACK` / `GLOBAL_ACTION_HOME` + overlay) requiring zero ADB setup.
  - *Optional Device Owner Tier*: If `dpm.isDeviceOwnerApp(packageName)` is true, upgrade client blocking to `dpm.setPackagesSuspended(admin, blockedPackages, true)` (stops them even launching!) and optionally `dpm.addUserRestriction(admin, UserManager.DISALLOW_INSTALL_UNKNOWN_SOURCES_GLOBALLY)` during strict focus windows, keeping `DISALLOW_DEBUGGING_FEATURES` **off** so ADB recovery remains available.
- **Manual ADB Provisioning (when you want Tier 2 later)**:
  1. Remove all accounts under Android Settings -> Passwords & Accounts (or provision right after setup wizard).
  2. Run: `adb shell dpm set-device-owner <your.package.id>/.DeviceAdminReceiver`
  3. Rollback later (if `setTestOnly` or clear device owner enabled): Settings / ADB `dpm remove-active-admin`.
