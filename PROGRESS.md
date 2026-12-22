# Desktop Guardian — Progress

## Completed: Phase 1

- **Specification & Repo Hygiene**
  - Created `SPEC.md` covering the 4-crate architecture, HMAC-signed persisted `StandDownState` (`Pause` / `Uninstall`) for cross-process handoff, IPv4 + IPv6 + deduplicated `www.` hosts entries (no wildcards), `ipconfig /flushdns` in Phase 2, random per-install HMAC key generation, and quoting for paths containing spaces.
  - Updated `.gitignore` to ignore `target/`, `*.key`, `*.hmac`, `*.token`, `dev-data/`, `local-data/`, `stand-down.json`, `blocklist.local.json`, `*.backup.json`, and `*.bak`.
- **Workspace Scaffold (`Cargo.toml`)**
  - Configured 4 crates: `shared`, `service` (`guard-service.exe`), `watchdog` (`guard-watchdog.exe`), and `client` (`guard-client.exe`).
  - Pinned `windows-service = "0.8.1"` and size-optimized release profile.
- **`shared` Crate + Unit Tests**
  - `domain.rs`, `hosts.rs`, `hmac_util.rs`, `schema.rs`, `challenge.rs`, `ipc.rs`, `pipe.rs`.
  - **Verification:** `cargo test --workspace` passed **15/15** tests in `shared`.
- **Binaries & Smoke Test**
  - `guard-service.exe --console` + `guard-client.exe` verified end-to-end for `status`, `add`, `remove`, `pause`, and `uninstall-token`.

## Completed: Phase 2

- **Real `hosts` Manager (`crates/service/src/hosts_manager.rs`)**
  - Atomic writes via sibling temp file + `sync_all()` + Windows `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`.
  - Captures an HMAC-signed `hosts.backup.json` (managed-block-stripped original `hosts` content).
  - Idempotently patches IPv4 (`0.0.0.0`) + IPv6 (`::`) + deduplicated `www.` entries; skips rewriting when unchanged; restores from verified backup if the target file is missing; strips managed block cleanly when paused.
  - Runs `ipconfig /flushdns` silently (`CREATE_NO_WINDOW`) only when the real `hosts` file actually changes (configurable via `--no-flush-dns` for safe temp-file tests).
- **Browser DoH Disable Registry Policies (`crates/service/src/doh_policy.rs`)**
  - Verified official policy paths under `HKLM`:
    - Chrome: `SOFTWARE\Policies\Google\Chrome\DnsOverHttpsMode = "off"` (`REG_SZ`)
    - Edge: `SOFTWARE\Policies\Microsoft\Edge\DnsOverHttpsMode = "off"` (`REG_SZ`)
    - Brave: `SOFTWARE\Policies\BraveSoftware\Brave\DnsOverHttpsMode = "off"` (`REG_SZ`)
    - Vivaldi: `SOFTWARE\Policies\Vivaldi\DnsOverHttpsMode = "off"` (`REG_SZ`)
    - Firefox: `SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS\Enabled = 0` & `Locked = 1` (`REG_DWORD`)
  - Implemented Win32 registry backend (`RegOpenKeyExW`, `RegQueryValueExW`, `RegCreateKeyExW`, `RegSetValueExW`, `RegDeleteValueW`) behind a `RegistryBackend` trait for unit testing without mutating `HKLM`.
  - Supports `DryRun` (default in `--console`), `--enforce` (`HKLM`), and `--doh-hkcu-prefix <prefix>` (safe non-elevated `HKCU` testing). Skips restoration while paused.
- **Steam Watcher (`crates/service/src/steam_watcher.rs`)**
  - Live Win32 process enumeration via `CreateToolhelp32Snapshot` / `Process32FirstW` / `Process32NextW` matching `steam.exe` (case-insensitive).
  - Pluggable `SteamPolicyCheck` trait with default `LoggingSteamPolicyCheck` invoked on state transitions / PID changes (no log spam, and **explicitly does not touch `localconfig.vdf`**).
- **Periodic Integrity Check Loop & CLI Updates (`crates/service/src/main.rs`, `crates/client/src/main.rs`, `crates/shared/src/ipc.rs`)**
  - Added single lightweight background thread checking HMAC integrity of `blocklist.json` (restoring from `blocklist.backup.json` if missing/tampered), clearing expired `paused_until`, reconciling `hosts` + DoH policies (`--check-interval`, default `30s`), and polling `steam.exe` (`--steam-interval`, default `10s`).
  - Extended `ServiceStatus` (with `#[serde(default)]`) and `guard-client status` to display `hosts_target`, `hosts_status`, `doh_status`, `steam_running`, `steam_pids`, `steam_policy_status`, `last_integrity_check`, and `check_interval_secs`.
  - Added safe CLI flags to `guard-service --console`: `--enforce`, `--hosts-file <path>`, `--doh-hkcu-prefix <prefix>`, `--no-flush-dns`, `--check-interval <secs>`, `--steam-interval <secs>`.
  - Added `Win32_System_Diagnostics_ToolHelp` and `Win32_System_Registry` features to `windows-sys` in `Cargo.toml` and `serde` to `crates/service/Cargo.toml`.

## Verification

- `cargo test --workspace`: **23 passed, 0 failed, 1 ignored** (`15` in `shared`, `8` in `service`).
  - Ignored test: `doh_policy::tests::hkcu_sandbox_enforce_idempotent_and_restores_tamper` (writes and deletes `HKCU\Software\DesktopGuardianTest\<nonce>`; run with `cargo test -p service -- --ignored` outside the sandbox to verify real Win32 registry writes).
- `cargo build --workspace`: succeeded with only the expected temporary `unused_dependencies` warnings for `windows-service` (`service`, `watchdog`) and `shared` (`watchdog`) reserved for Phase 3.
- End-to-end smoke test (`guard-service.exe --console --hosts-file <temp> --no-flush-dns --check-interval 1 --steam-interval 2` + `guard-client.exe`):
  - Verified URL normalization (`https://www.Example.com/test` -> `example.com`) and immediate temp `hosts` patching (4 managed lines).
  - Verified automatic background integrity restoration after wiping the temp `hosts` file AND tampering `blocklist.json`.

## Key Implementation Notes

- **MSVC linker (`link.exe`) in shells:** Run `vcvars64.bat` (`C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat`) before `cargo test` / `cargo build` if `link.exe` is not on `PATH`.
- **Paths with spaces:** Keep all PowerShell scripts (`install.ps1`, `uninstall.ps1`) and `sc.exe` service commands (`binPath=`, etc.) properly quoted for `Desktop Guardian`.
- **`git` availability:** `git` was not on `PATH` in this sandbox session, so `git log -n 3` could not be executed; work resumed directly from `SPEC.md` and `PROGRESS.md`.

## Next Step: Phase 3

- Windows Service registration and runtime (`windows-service` v0.8.1) in `guard-service.exe`.
- `guard-watchdog.exe` companion Windows Service verifying HMAC-signed `stand-down.json` before restarting a stopped `guard-service.exe`.
- `sc failure` recovery configuration.
- `scripts/install.ps1 -DryRun` and `scripts/uninstall.ps1 -DryRun` (with properly quoted paths containing spaces).
