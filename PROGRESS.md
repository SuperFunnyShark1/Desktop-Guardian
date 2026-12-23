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

### Phase 6 — Steam-Inspired `guard-gui.exe` Dashboard & Service Exit Diagnostics
- Split tray launcher (`crates/tray` -> `guard-tray.exe`) and on-demand dashboard (`crates/gui` -> `guard-gui.exe`, `eframe`/`egui` v0.31 `glow` backend, exits on close).
- Generated `assets/icon_64.rgba` (16 KB) for a sharp Overview hero cat icon; embedded `assets/app_icon.ico` + `PerMonitorV2` manifest via `crates/gui/build.rs`.
- Left sidebar views: `Overview`, `Add Domain`, `Blocked Sites`, `Pause`, `Uninstall`, and in-window anti-copy-paste `Challenge` view with live `min_seconds` progress bar.
- Background worker thread (`crates/gui/src/ipc_worker.rs`) handles all Named Pipe IPC asynchronously with inline `os error 2` troubleshooting.
- Added panic hooks, full SCM control event logging, and explicit exit-reason logging to `crates/service/src/main.rs` and `crates/watchdog/src/main.rs`.
- Updated `Cargo.toml`, `scripts/install.ps1`, `scripts/uninstall.ps1`, `.github/workflows/release.yml`, and `README.md`.
- Verified: `cargo test --workspace --offline` (all passing), `cargo build --release --workspace --offline` (0 warnings), PowerShell AST + `-DryRun` checks passed. No `-Harden`, `-EnableSafeDns`, or running service changes were executed.
