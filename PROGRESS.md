# Desktop Guardian — Progress

## Completed: Phase 1

- **Specification & Repo Hygiene**
  - Created `SPEC.md` covering the 4-crate architecture, HMAC-signed persisted `StandDownState` (`Pause` / `Uninstall`) for cross-process handoff, IPv4 + IPv6 + deduplicated `www.` hosts entries (no wildcards), `ipconfig /flushdns` in Phase 2, random per-install HMAC key generation, and quoting for paths containing spaces.
  - Updated `.gitignore` to ignore `target/`, `*.key`, `*.hmac`, `*.token`, `dev-data/`, `local-data/`, `stand-down.json`, `blocklist.local.json`, and `*.bak`.
- **Workspace Scaffold (`Cargo.toml`)**
  - Configured 4 crates: `shared`, `service` (`guard-service.exe`), `watchdog` (`guard-watchdog.exe`), and `client` (`guard-client.exe`).
  - Pinned `windows-service = "0.8.1"` and size-optimized release profile.
- **`shared` Crate + Unit Tests**
  - `domain.rs`: URL/domain normalizer (rejects wildcards, IP literals, invalid labels/ports, numeric TLDs; strips leading `www.`).
  - `hosts.rs`: Pure, idempotent `hosts` patcher emitting `0.0.0.0` and `::` for `<domain>` and `www.<domain>` (deduplicated), preserving non-managed lines and CRLF/LF line endings, recovering from duplicate/orphaned markers.
  - `hmac_util.rs`: Random 256-bit key generation, constant-time HMAC-SHA256 verification, random hex nonces, and `SignedEnvelope` signing exact `payload_json`.
  - `schema.rs`: `BlocklistConfig` and `StandDownState` (`Pause` | `Uninstall`).
  - `challenge.rs`: Pluggable `Challenge` trait, placeholder `ExactTextChallenge`, and single-use `ChallengeManager`.
  - `ipc.rs`: Versioned Named Pipe JSON protocol and single-use, expiring, action-scoped `TokenStore`.
  - `pipe.rs`: Win32 Named Pipe server and client.
  - **Verification:** `cargo test --workspace` passed **15/15** tests in `shared`.
- **Binaries & Smoke Test**
  - `guard-service.exe --console [--pipe <name>] [--data-dir <path>]` runs safely in dry-run mode (no real `hosts`, registry, or service modifications), persisting HMAC-signed `blocklist.json`, `stand-down.json`, and random `guard.key` under `<data-dir>` (default `dev-data`).
  - `guard-client.exe [--pipe <name>]` verified end-to-end against `guard-service.exe --console` for `status`, `add`, `remove`, `pause`, and `uninstall-token` (including URL normalization, wildcard rejection, wrong-challenge rejection, and signed `stand-down.json` creation).
  - `guard-watchdog.exe` is a Phase 1 placeholder (Windows Service monitoring in Phase 3).

## Key Implementation Notes

- **Named Pipe handle lifetime:** In `crates/shared/src/pipe.rs`, `CreateNamedPipeW` is called **once** outside the accept loop (and reused via `ConnectNamedPipe` / `DisconnectNamedPipe`). This eliminates the brief `ERROR_FILE_NOT_FOUND` race that occurred during rapid sequential client calls (`RequestChallenge` -> `VerifyChallenge` -> privileged command).
- **MSVC linker (`link.exe`) in shells:** VS 2022 Build Tools are installed (`C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools`). If `cargo test` or `cargo build` reports `linker link.exe not found`, run from *Developer PowerShell for VS 2022* or initialize the environment with `vcvars64.bat`.
- **Paths with spaces:** The workspace path contains a space (`Desktop Guardian`). Keep all future PowerShell scripts (`install.ps1`, `uninstall.ps1`) and `sc.exe` service commands (`binPath=`, etc.) properly quoted.
- **Expected temporary warnings:** `cargo build` currently reports `unused_dependencies` for `windows-service` (`service`, `watchdog`) and `shared` (`watchdog`); these crates are wired up in Phase 3.

## Next Step: Phase 2

- Real `hosts` patcher with atomic write, protected backup/restore, and `ipconfig /flushdns`.
- Browser DoH disable registry policies (Chrome, Edge, Brave, Firefox with `Locked = 1`, Vivaldi).
- Steam `steam.exe` process watcher + pluggable `SteamPolicyCheck` hook (no invented `localconfig.vdf` keys).
- Periodic integrity check loop.
