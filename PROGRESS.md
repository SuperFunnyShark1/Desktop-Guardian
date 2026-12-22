# Desktop Guardian — Progress

## Completed: Phases 1–4

### Phase 1 — Scaffold & Core Primitives
- Created `SPEC.md`, `.gitignore`, 4-crate Cargo workspace (`shared`, `service`, `watchdog`, `client`), and pinned `windows-service = "0.8.1"`.
- Implemented `domain.rs`, `hosts.rs`, `hmac_util.rs`, `schema.rs`, `challenge.rs`, `ipc.rs`, and `pipe.rs`.

### Phase 2 — Enforcement & Integrity Loop
- `crates/service/src/hosts_manager.rs`: Real `hosts` patcher with HMAC-signed `hosts.backup.json` and silent `ipconfig /flushdns` (`CREATE_NO_WINDOW`) on change.
- `crates/service/src/doh_policy.rs`: Verified DoH disable policies for Chrome, Edge, Brave, Vivaldi (`DnsOverHttpsMode = "off"`), and Firefox (`Enabled = 0`, `Locked = 1`).
- `crates/service/src/steam_watcher.rs`: Live `steam.exe` Toolhelp watcher + pluggable `SteamPolicyCheck` hook (`LoggingSteamPolicyCheck`, never touches `localconfig.vdf`).
- Background integrity loop in `crates/service/src/main.rs` verifying `blocklist.json` HMAC (with backup restore), expiring `paused_until`, reconciling `hosts` + DoH policies, and polling `steam.exe`.

### Phase 3 — Windows Services & Dry-Run Scripts
- `crates/shared/src/service_info.rs`: Shared service names and `%ProgramData%\DesktopGuardian` default data dir.
- `hosts_manager.rs`: Retry with exponential backoff on transient sharing/lock errors (`5`, `32`, `33`), ACL-preserving `ReplaceFileW`, and strict backup safety (never overwrites existing `hosts.backup.json` even if HMAC fails; refuses empty baseline).
- `crates/shared/src/pipe.rs`: Overlapped Named Pipe server (`MAX_CONCURRENT_CLIENTS = 4`, 5 s I/O timeouts, `CancelIo` cleanup) + `ERROR_PIPE_BUSY` retry.
- `crates/service/src/main.rs` & `crates/watchdog/src/main.rs`: Windows Service runtime (`windows-service` v0.8.1), rotating file logs, and HMAC-verified stand-down check before restarting `DesktopGuardianService`.
- Live Phase 3 service tests passed on host (install, watchdog auto-restart, HMAC uninstall stand-down, service removal returning error 1060).

### Phase 4 — Opt-In Hardening, Pipe Security, Release CI & Docs
- **Named Pipe Security Attributes (`crates/shared/src/pipe.rs`)**
  - Applied explicit SDDL `D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012019b;;;IU)S:(ML;;NW;;;ME)` paired with `PIPE_REJECT_REMOTE_CLIENTS` and `FILE_FLAG_FIRST_PIPE_INSTANCE` on the initial instance.
  - Uses explicit client access mask `0x0012_019b` (excludes `FILE_CREATE_PIPE_INSTANCE` `0x0004`) so standard `IU` users can run `guard-client.exe` against the `LocalSystem` service without being able to squat the pipe name.
  - At runtime outside `LocalSystem`, `build_pipe_sddl()` appends the current process user SID (and AppContainer SID if running inside a sandbox, plus matching Low IL label) so `--console` mode and tests work cleanly.
  - Added `pipe_sddl_parses_cleanly` unit test.
- **Opt-In `-Harden` & Polish (`scripts/install.ps1`)**
  - Added opt-in `-Harden` (never executed against host; verified via `-DryRun` only):
    - `icacls` using locale-independent SIDs (`*S-1-5-18`, `*S-1-5-32-544`, `*S-1-5-32-545`) on `InstallDir` (`SYSTEM=F`, `Admins=RX`, `Users=RX`) and `DataDir` (`SYSTEM=F`, `Admins=R`, no `Users`).
    - `sc.exe sdset` service DACLs blocking casual `stop`/`delete`/`pause`/`config` by Admins while retaining `LocalSystem` full control and `WRITE_DAC`/`WRITE_OWNER` for clean uninstall/recovery.
    - Writes `.hardened` marker inside `DataDir`.
  - Prefers `target\release` when all three binaries exist (falls back to `target\debug`; `-SourceDir` overrides explicitly).
  - Prints the `"Start services with: ..."` hint only when `-Start` was **not** passed.
- **Hardened Uninstall & Cleanup (`scripts/uninstall.ps1`)**
  - Refuses `-SkipStandDownCheck` when `.hardened` marker is present.
  - Restores default service DACLs (`sc.exe sdset`) before stopping `DesktopGuardianWatchdog` then `DesktopGuardianService` and deleting both.
  - Restores standard ACLs (`icacls`) on `InstallDir` and `DataDir`, cleans up `stand-down.json` and `.hardened`, and removes `InstallDir` (unless `-KeepInstallDir` is passed).
- **Release CI (`.github/workflows/release.yml`)**
  - Runs on `v*` tags and `workflow_dispatch` on `windows-latest`.
  - Runs `cargo test --workspace --locked --target x86_64-pc-windows-msvc`, builds release binaries, generates `SHA256SUMS.txt`, uploads workflow artifacts, and publishes a GitHub Release on `v*` tags.
- **Documentation (`README.md`)**
  - Covers architecture, build/test, console testing, Named Pipe security model, standard and `-Harden` install, uninstall, and step-by-step emergency recovery (undoing `-Harden` via elevated PowerShell / Safe Mode).

## Verification

- `cargo test --workspace`: **28 passed, 0 failed, 1 ignored** (`17` in `shared`, `9` in `service`, `2` in `watchdog`).
  - Ignored test: `doh_policy::tests::hkcu_sandbox_enforce_idempotent_and_restores_tamper` (run with `cargo test -p service -- --ignored` outside the sandbox).
- `cargo build --release --workspace`: **0 warnings**, completed cleanly with LTO + strip.
- PowerShell AST syntax checks passed on `scripts/install.ps1` and `scripts/uninstall.ps1`.
- `-DryRun` checks verified (no `-Harden` executed live):
  - `scripts/install.ps1 -DryRun -Enforce -Start -Harden` (auto-selected `target\release`, printed exact quoted `icacls` + `sc.exe sdset` commands).
  - `scripts/install.ps1 -DryRun -Enforce` (without `-Start`).
  - `scripts/install.ps1 -DryRun -SourceDir "C:\My Builds\Desktop Guardian"` (custom path with spaces).
  - `scripts/uninstall.ps1 -DryRun -RemoveManagedHosts -RemoveDoHPolicies -RemoveData`.
