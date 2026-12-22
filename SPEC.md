# Desktop Guardian — Architecture & Specification

A lightweight, tamper-resistant Windows 11 website and Steam guard written in Rust.

## 1. Goals & Constraints

- **Target OS / Toolchain:** Windows 11 (`x86_64-pc-windows-msvc`), native Rust binaries only.
- **No heavy runtimes:** No Docker, no Conda, no Electron/WebView2.
- **Memory budget:** Keep combined idle RAM under ~15 MB across `guard-service.exe`, `guard-watchdog.exe`, and any resident client process.
- **Safe development workflow:** Local testing runs via `guard-service.exe --console` (dry-run mode in Phase 1). Restrictive ACLs (`icacls`) and service DACL hardening (`sc.exe sdset`) are **never** applied during development—only when explicitly passing `-Harden` to `scripts/install.ps1` during final installation.
- **Secrets & repository hygiene:** `.gitignore` must ignore `target/` and all dev/local key and runtime state files (e.g., `*.key`, `*.hmac`, `dev-data/`). Each installation generates a fresh random HMAC-SHA256 key at install/first-run time; keys are never hardcoded or committed to Git.
- **Paths with spaces:** All PowerShell scripts (`install.ps1`, `uninstall.ps1`) and Windows service registration/recovery commands (`sc.exe`, `binPath=`, etc.) must properly quote executable and data paths containing spaces (such as `C:\...\Desktop Guardian\...` or `C:\Program Files\...`).
- **Steam honesty rule:** The Steam watcher detects `steam.exe` and invokes a pluggable `SteamPolicyCheck` hook. Do **not** invent or write unverified/fake `localconfig.vdf` keys.

---

## 2. Cargo Workspace Layout

```text
Desktop Guardian/
├── Cargo.toml                  # Workspace root
├── SPEC.md
├── crates/
│   ├── shared/                 # Library: schema, normalizer, hosts patcher, HMAC, Challenge, IPC
│   ├── service/                # Binary: guard-service.exe
│   ├── watchdog/               # Binary: guard-watchdog.exe
│   └── client/                 # Binary: guard-client.exe
├── scripts/
│   ├── install.ps1             # Supports -DryRun and opt-in -Harden
│   └── uninstall.ps1           # Supports -DryRun and uninstall token flow
└── .github/
    └── workflows/
        └── release.yml         # Windows release build + SHA-256 checksums on version tags
```

### 2.1 `shared` (library crate)

Contains pure, platform-agnostic (unit-testable without elevation) building blocks:

1. **Blocklist JSON schema**
   - Versioned configuration struct (e.g., `schema_version`, `blocked_domains`, `paused_until`, `updated_at`, and integrity metadata / detached HMAC).
   - Serialization/deserialization via `serde` / `serde_json`.
2. **Domain normalizer**
   - Trims whitespace, lowercases ASCII, strips URL schemes (`http://`, `https://`), paths/queries/fragments, ports, leading `www.` (configurable or documented), and trailing dots.
   - Validates hostname syntax (rejects empty strings, spaces, IP literals/wildcards unless explicitly allowed, invalid characters, overly long labels/names).
   - Deduplicates and sorts entries canonically.
3. **Hosts file patcher (pure text transform)**
   - Manages a strictly bounded section delimited by unique marker comments (`# BEGIN DESKTOP-GUARDIAN MANAGED BLOCK` / `# END DESKTOP-GUARDIAN MANAGED BLOCK`).
   - Emits both IPv4 and IPv6 sinkhole records for each blocked domain and its `www.` variant, deduplicated:
     - `0.0.0.0 <domain>`
     - `:: <domain>`
     - `0.0.0.0 www.<domain>`
     - `:: www.<domain>`
   - **No wildcard support:** Windows `hosts` does not support wildcard entries (e.g., `*.example.com`). The normalizer rejects wildcards explicitly.
   - **Idempotent:** Re-applying with the same domain list yields byte-for-byte identical output.
   - **Non-destructive:** Preserves all non-managed lines, comments, blank lines, and line endings (CRLF/LF). Handles missing trailing newline and orphaned/duplicate markers safely.
   - Placed in `shared` so it can be thoroughly unit-tested without modifying the real Windows `hosts` file.
4. **HMAC-SHA256 integrity check & persisted stand-down state**
   - Computes and verifies HMAC-SHA256 tags over canonicalized config, backup, and stand-down payloads using constant-time comparison.
   - Generates a random 256-bit key per installation (or per local dev directory during `--console` testing). Keys are never committed to Git.
   - Detects tampering, truncation, or accidental corruption before trusting persisted state.
   - Defines an HMAC-signed persisted `StandDownState` file (`mode`: `Pause` | `Uninstall`, `expires_at`, `nonce`, `issued_at`, signed with the per-install HMAC key) so authorized pause/uninstall handoff survives `guard-service.exe` stopping and can be independently verified by `guard-watchdog.exe` and `scripts/uninstall.ps1`.
   - Key storage strategy: protected directory ACLs under `-Harden` (Phase 4); ignored local dev key file for `--console` testing.
5. **Pluggable `Challenge` trait**
   - Defines an extensible interface (e.g., generating a prompt/challenge payload and verifying a user response against it).
   - Ships with a placeholder exact-text typing challenge initially.
   - Designed so custom challenge implementations (e.g., Bible passages or other deliberate reflection/typing prompts) can be plugged in later without changing IPC or token logic.
6. **Named Pipe IPC protocol**
   - Defines the pipe name (e.g., `\\.\pipe\DesktopGuardian`), length-prefixed or newline-delimited JSON request/response framing, protocol version, and message types:
     - `Status` — service state, active/paused status, blocked domain count, integrity/watcher summary.
     - `AddDomain { domain }` — immediate addition, **no challenge required**.
     - `RequestChallenge { action }` — requests a challenge for a privileged action (`RemoveDomain`, `Pause`, `Uninstall`).
     - `VerifyChallenge { challenge_id, response }` — returns a single-use unlock token on success (bound to the intended action, expiration, and nonce).
     - `RemoveDomain { domain, token }` — requires valid single-use unlock token.
     - `Pause { minutes, token }` — requires valid single-use unlock token; sets temporary pause window and writes an HMAC-signed persisted `StandDownState` (`Pause`).
     - `UninstallToken { token }` — requires valid single-use unlock token issued via challenge flow; writes an HMAC-signed persisted `StandDownState` (`Uninstall`) and returns the token/handoff receipt authorizing service stop, watchdog stand-down, and `scripts/uninstall.ps1`.
   - Single-use tokens are tracked in memory (with expiration and action scope) and invalidated immediately on consumption or expiry. Cross-process pause/uninstall handoff never relies solely on in-memory tokens; it uses the HMAC-signed persisted `StandDownState` (with optional direct service-to-watchdog coordination).

### 2.2 `service` (`guard-service.exe`)

- Windows Service built with `windows-service` **v0.8.1**.
- Supports `--console` flag for safe local foreground testing (Ctrl+C shutdown, stdout logging, dry-run filesystem/registry adapters in Phase 1).
- Core responsibilities:
  1. **Hosts enforcement:** Maintains the managed block section inside `%SystemRoot%\System32\drivers\etc\hosts`, emitting both `0.0.0.0 <domain>` and `:: <domain>` (plus deduplicated `www.` variants). Writes atomically (temp file + replace/write strategy), keeps a protected backup, and runs `ipconfig /flushdns` after real `hosts` updates in Phase 2. (Note: Windows `hosts` does not support wildcards.)
  2. **Browser DoH disable registry policies:** Writes policy keys disabling DNS-over-HTTPS for:
     - Google Chrome (`DnsOverHttpsMode = "off"`)
     - Microsoft Edge (`DnsOverHttpsMode = "off"`)
     - Brave (`DnsOverHttpsMode = "off"`)
     - Vivaldi (`DnsOverHttpsMode = "off"`)
     - Mozilla Firefox (`DNSOverHTTPS` policy with `Enabled = 0` and `Locked = 1`)
     - *(Exact policy hive/key paths under `HKLM\SOFTWARE\Policies\...` will be verified per browser during Phase 2.)*
  3. **Privilege-gated unlock flow:**
     - Adding domains requires **no** challenge.
     - Removing domains, pausing enforcement, and issuing an uninstall token require a valid, unexpired, single-use unlock token obtained after passing a `Challenge`.
     - While paused via a valid unlock token, `guard-service.exe` temporarily suspends active blocking, persists an HMAC-signed `StandDownState` (`Pause`, with `paused_until`) so `guard-watchdog.exe` does not fight an authorized pause/stop even if the service restarts or stops, and automatically re-enforces once the timer expires.
     - When issuing an uninstall token, `guard-service.exe` persists an HMAC-signed `StandDownState` (`Uninstall`, with expiration and nonce) so both `guard-watchdog.exe` and `scripts/uninstall.ps1` can verify the authorized stand-down after `guard-service.exe` stops (and optionally coordinate directly over IPC).
  4. **Steam process watcher:**
     - Periodically checks for running `steam.exe` processes.
     - Logs detection events and invokes a pluggable `SteamPolicyCheck` trait/module (no-op/logging implementation initially).
     - **Explicit constraint:** Does not invent or mutate fake `localconfig.vdf` keys.
  5. **Periodic integrity check:**
     - Runs on a lightweight timer loop (keeping CPU and RAM negligible).
     - Verifies HMAC-SHA256 integrity of active config and compares `hosts` managed section and DoH registry policies against expected state.
     - Restores missing or tampered `hosts` entries, registry policies, and config from a protected backup when not paused.
  6. **Named Pipe IPC server:**
     - Handles requests from `guard-client.exe` (and authorized status queries from `guard-watchdog.exe`).
     - Applies appropriate pipe security attributes in hardened service mode.

### 2.3 `watchdog` (`guard-watchdog.exe`)

- Minimal companion Windows Service (`windows-service` **v0.8.1**) designed for tiny memory footprint.
- Monitors `guard-service.exe` service state on a conservative polling interval.
- Before restarting a stopped `guard-service.exe`, verifies the HMAC-signed persisted `StandDownState` file (using the shared per-install HMAC key) and/or direct service-to-watchdog coordination state.
- If `guard-service.exe` is stopped **without** a valid, unexpired `Pause` or `Uninstall` stand-down state, attempts to restart it via the Service Control Manager.
- Coordinates gracefully during authorized uninstall/maintenance windows so `scripts/uninstall.ps1` can cleanly tear down both services after `guard-service.exe` stops.

### 2.4 `client` (`guard-client.exe`)

- Lightweight CLI client communicating with `guard-service.exe` over the Named Pipe.
- Designed so a `tray-icon` frontend can be added later without modifying the service protocol.
- Supported commands:
  - `status` — display service status, active/paused timer, blocked domain count, last integrity check, and Steam watcher status.
  - `add <domain>` — normalize/send domain to block immediately (no challenge).
  - `remove <domain>` — prompt for `Challenge` interactively, exchange for a single-use token, and remove the domain.
  - `pause <minutes>` — prompt for `Challenge` interactively, exchange for a single-use token, and pause enforcement for `<minutes>`.
  - `uninstall-token` — prompt for `Challenge` interactively and emit/register a single-use uninstall token for `scripts/uninstall.ps1`.

---

## 3. Security & Tamper-Resistance Model

- **Defense in depth (applied in Phases 3–4):**
  - Dual-service mutual monitoring (`guard-service` + `guard-watchdog`) plus Windows SCM recovery actions (`sc failure`).
  - HMAC-SHA256 integrity verification of configuration and backups, with automatic restoration from protected backup.
  - Single-use, expiring, action-scoped unlock tokens gated behind the pluggable `Challenge` trait.
  - Browser DoH policies (including Firefox `Locked = 1`) to prevent bypassing `hosts` filtering via encrypted DNS.
- **Opt-in hardening (`-Harden`):**
  - `scripts/install.ps1` defaults to non-destructive/standard setup; `-DryRun` prints every planned action without changing the system.
  - Restrictive filesystem ACLs (`icacls`) and service DACL restrictions (`sc.exe sdset`) are executed **only** when `-Harden` is explicitly passed during final installation.
  - `scripts/uninstall.ps1` supports `-DryRun` and requires a valid uninstall token when removing a hardened installation.

> **Limitation:** Any software running on a machine where the user holds full Administrator/SYSTEM privileges cannot be mathematically unbreakable; the design raises friction, detects tampering, and enforces deliberate delay/challenge flows while remaining recoverable and transparent.

---

## 4. Testing Strategy

Unit tests in `shared` cover:
- **Domain normalization:** casing, whitespace, schemes, paths, ports, trailing dots, `www.` handling, deduplication, and invalid input rejection.
- **Hosts patching:** adding/updating/removing the managed section, idempotency across repeated runs, preservation of non-managed lines/comments/line endings, missing trailing newline, and malformed/orphaned marker recovery.
- **HMAC-SHA256 verification:** valid signature round-trip, tampered payload rejection, wrong key rejection, and malformed tag handling.
- **Challenge verification:** placeholder exact-text typing challenge acceptance/rejection, whitespace/case policy, and pluggable trait contract.
- **IPC framing / token rules (as appropriate):** serialization round-trips and single-use/expiry token behavior.

---

## 5. Build, Packaging & CI

- **Scripts:**
  - `scripts/install.ps1`: Supports `-DryRun` and opt-in `-Harden` (generates a random per-install HMAC key outside Git, quotes all paths containing spaces, registers services with properly quoted `binPath=`, configures `sc failure` recovery, and applies optional `icacls` and `sc.exe sdset` only when `-Harden` is passed).
  - `scripts/uninstall.ps1`: Supports `-DryRun`, quotes all paths containing spaces, verifies the HMAC-signed persisted `StandDownState` (`Uninstall`) / uninstall token in hardened mode, stops watchdog/service in safe order, removes services, and optionally cleans up managed `hosts` section / policies (followed by `ipconfig /flushdns`).
- **GitHub Actions (`.github/workflows/release.yml`):**
  - Triggered on version tags (e.g., `v*`).
  - Builds release binaries for `x86_64-pc-windows-msvc` (`guard-service.exe`, `guard-watchdog.exe`, `guard-client.exe`).
  - Generates SHA-256 checksums (`SHA256SUMS.txt` or per-binary `.sha256`) and attaches binaries + checksums to the release.

---

## 6. Phased Implementation Plan

| Phase | Scope | Exit Criteria |
| --- | --- | --- |
| **Phase 1** | Cargo workspace scaffold (`shared`, `service`, `watchdog`, `client`), `shared` implementation + unit tests, `service --console` dry-run mode, `client` CLI talking over Named Pipe. | `cargo test` passes; `guard-service.exe --console` + `guard-client.exe` complete `status`, `add`, `remove`, `pause`, `uninstall-token` locally with zero system mutations. |
| **Phase 2** | Real `hosts` patcher with atomic write & backup/restore, browser DoH policy registry writer (Chrome, Edge, Brave, Firefox `Locked=1`, Vivaldi), Steam `steam.exe` watcher + pluggable `SteamPolicyCheck` hook, periodic integrity loop. | Verified against safe/backed-up targets; idempotent patching and DoH policy keys verified; Steam watcher detects `steam.exe` without touching `localconfig.vdf`. |
| **Phase 3** | Windows Service registration (`windows-service` v0.8.1), `guard-watchdog.exe` companion service, `sc failure` recovery config, `scripts/install.ps1 -DryRun` & `scripts/uninstall.ps1 -DryRun`. | Both binaries build and register cleanly in dry-run/test flows; watchdog restarts stopped service when no unlock/uninstall state is active. |
| **Phase 4** | Opt-in `-Harden` mode (`icacls` + `sc.exe sdset` + uninstall token enforcement) and `.github/workflows/release.yml` release pipeline with SHA-256 checksums. | Release workflow builds `x86_64-pc-windows-msvc` artifacts with checksums; `-DryRun` prints exact hardened commands; no hardening runs unless `-Harden` is explicitly passed. |
