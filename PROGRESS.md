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

## Completed: Phase 3

- **Shared Service Metadata (`crates/shared/src/service_info.rs`)**
  - Centralized `SERVICE_NAME` (`DesktopGuardianService`), `WATCHDOG_SERVICE_NAME` (`DesktopGuardianWatchdog`), display names, and `default_service_data_dir()` (`%ProgramData%\DesktopGuardian`).
- **Hardened `hosts` Replacement & Backup Safety (`crates/service/src/hosts_manager.rs`)**
  - Added retry with exponential backoff (5 attempts, 50ms -> 800ms) on transient Windows sharing/lock/access errors (`5`, `32`, `33`).
  - Uses `ReplaceFileW(REPLACEFILE_WRITE_THROUGH)` when replacing an existing target file so Windows preserves original file ACLs, ownership, and metadata (falls back to `MoveFileExW` only when restoring a missing file).
  - Never silently overwrites an existing `hosts.backup.json` (even if its HMAC fails); refuses to capture empty/whitespace-only `hosts` files as the baseline; added explicit `capture_backup_force()`.
- **Overlapped Named Pipe Server (`crates/shared/src/pipe.rs`)**
  - Upgraded to `FILE_FLAG_OVERLAPPED` with `MAX_CONCURRENT_CLIENTS = 4`, overlapped `ConnectNamedPipe`, bounded worker threads, and overlapped `ReadFile`/`WriteFile` with per-connection timeout (`5000ms`) + `CancelIo` + `DisconnectNamedPipe`.
  - Added retry handling in `send_request` for transient `ERROR_PIPE_BUSY` handoffs and a regression test proving a stalled client cannot block concurrent callers.
- **Windows Service Runtime (`crates/service/src/main.rs`)**
  - Added `--service` mode using `windows-service` v0.8.1 (`define_windows_service!`, `service_dispatcher::start`, `service_control_handler::register`), handling `Stop`, `Shutdown`, and `Interrogate` cleanly.
  - Defaults `--data-dir` to `%ProgramData%\DesktopGuardian` in `--service` mode and appends timestamped logs to `<data-dir>\guard-service.log` (1 MB simple rotation).
  - Keeps `--console` safe foreground testing unchanged.
- **Companion Watchdog Service (`crates/watchdog/src/main.rs`)**
  - Implemented `guard-watchdog.exe` supporting `--console` and `--service` (`windows-service` v0.8.1), plus `--dry-run`, `--once`, `--data-dir`, `--target-service`, and `--interval` (default `15s`).
  - Reads `guard.key` read-only (never invents a new key) and verifies HMAC-signed `stand-down.json`.
  - Restarts a stopped target service via SCM **unless** a valid, unexpired `Pause` or `Uninstall` stand-down state is active (missing, expired, or tampered HMAC triggers restart).
  - Added unit tests for the watchdog decision matrix and `stand-down.json` verification/tamper/expiry handling.
- **PowerShell Scripts (`scripts/install.ps1`, `scripts/uninstall.ps1`)**
  - Both support `-DryRun`, properly quote all executable/data/`sc.exe binPath=` paths containing spaces, and are PowerShell 5.1 compatible.
  - `install.ps1` generates a random 256-bit `guard.key` if missing, registers both services (`start= auto`), configures `sc.exe failure` + `sc.exe failureflag 1` recovery actions, and refuses `-Harden` in Phase 3 (no `icacls` or `sc.exe sdset`).
  - `uninstall.ps1` verifies the HMAC-signed `stand-down.json` (`mode = "uninstall"`, unexpired) using constant-time `HMACSHA256`, stops `DesktopGuardianWatchdog` first then `DesktopGuardianService`, deletes both services, and offers optional `-RemoveManagedHosts`, `-RemoveDoHPolicies`, `-RemoveData`, and `-SkipStandDownCheck` switches.

## Verification

- `cargo test --workspace`: **27 passed, 0 failed, 1 ignored** (`16` in `shared`, `9` in `service`, `2` in `watchdog`).
  - Ignored test: `doh_policy::tests::hkcu_sandbox_enforce_idempotent_and_restores_tamper` (run with `cargo test -p service -- --ignored` outside the sandbox to verify live Win32 `HKCU` registry writes).
- `cargo build --workspace`: succeeded with **0 warnings** across all 4 crates.
- PowerShell parser syntax check passed for `scripts/install.ps1` and `scripts/uninstall.ps1`.
- Dry-run checks verified:
  - `scripts/install.ps1 -DryRun -Enforce -Start` prints properly quoted `binPath=` and `sc.exe failure` commands for paths with spaces.
  - `scripts/install.ps1 -DryRun -Harden` exits non-zero as expected (hardening deferred to Phase 4).
  - `guard-watchdog.exe --console --dry-run --once --data-dir ".\dev-data"` reports `DesktopGuardianService is not installed (no action)`.
  - Cross-verified Rust-generated `stand-down.json` against `scripts/uninstall.ps1 -DryRun`: `valid=True` for authentic file and `valid=False (HMAC-SHA256 verification failed ...)` after tampering.

## Key Implementation Notes

- **MSVC linker (`link.exe`) in shells:** Run `vcvars64.bat` (`C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat`) before `cargo test` / `cargo build` if `link.exe` is not on `PATH`.
- **Paths with spaces:** Keep all PowerShell scripts (`install.ps1`, `uninstall.ps1`) and `sc.exe` service commands (`binPath=`, etc.) properly quoted for `Desktop Guardian`.
- **`git` availability:** `git` was not on `PATH` in this sandbox session, so `git log -n 3` could not be executed; work resumed directly from `SPEC.md` and `PROGRESS.md`.

## Next Step: Phase 4

- Opt-in `-Harden` mode in `scripts/install.ps1` (`icacls` restrictive ACLs + `sc.exe sdset` service DACLs + mandatory uninstall token enforcement).
- `.github/workflows/release.yml` Windows release build (`x86_64-pc-windows-msvc`) with SHA-256 checksums on version tags.
