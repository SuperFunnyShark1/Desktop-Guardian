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
