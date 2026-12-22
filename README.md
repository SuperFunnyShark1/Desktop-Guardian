# Desktop Guardian

Lightweight, tamper-resistant Windows 11 website blocker, browser DoH policy enforcer, and Steam watcher written in native Rust (`x86_64-pc-windows-msvc`).

## Architecture

| Component | Binary / Crate | Purpose |
| --- | --- | --- |
| `crates/shared` | library | Blocklist/stand-down schema, domain normalizer, idempotent `hosts` patcher (`0.0.0.0` + `::` + `www.`), HMAC-SHA256 envelopes, pluggable `Challenge` trait, IPC protocol, overlapped Named Pipe transport. |
| `crates/service` | `guard-service.exe` | Windows Service (`DesktopGuardianService`) enforcing `hosts` (ACL-preserving `ReplaceFileW` + HMAC-signed backup + `ipconfig /flushdns`), browser DoH policies (Chrome, Edge, Brave, Vivaldi, Firefox `Locked=1`), Steam watcher (`steam.exe`, no `localconfig.vdf` edits), and periodic integrity checks. |
| `crates/watchdog` | `guard-watchdog.exe` | Companion Windows Service (`DesktopGuardianWatchdog`) that restarts `DesktopGuardianService` if stopped **without** a valid, unexpired, HMAC-signed `stand-down.json`. |
| `crates/client` | `guard-client.exe` | Lightweight CLI talking to `guard-service.exe` over `\\.\pipe\DesktopGuardian`. |

## Build & Test

Requires the Rust toolchain (`x86_64-pc-windows-msvc`) and Visual Studio C++ Build Tools.

```powershell
cargo test --workspace
cargo build --release --workspace
```

Optional live `HKCU` registry test (writes and cleans up a temporary key under `HKCU\Software\DesktopGuardianTest\<nonce>`):

```powershell
cargo test -p service -- --ignored
```

## Safe Local Console Testing

```powershell
.\target\debug\guard-service.exe --console
.\target\debug\guard-client.exe status
.\target\debug\guard-client.exe add example.com
.\target\debug\guard-client.exe remove example.com
.\target\debug\guard-client.exe pause 15
.\target\debug\guard-client.exe uninstall-token
```

In `--console` mode without `--enforce`, real `hosts` and `HKLM` policies are untouched. Use `--hosts-file <path> --no-flush-dns` to test real atomic `hosts` patching against a temporary file.

## Named Pipe Security Model

`\\.\pipe\DesktopGuardian` is created with:
- `PIPE_REJECT_REMOTE_CLIENTS` (local callers only)
- `FILE_FLAG_FIRST_PIPE_INSTANCE` on the initial instance (prevents pipe squatting)
- Overlapped I/O with a 5 s timeout and up to 4 concurrent clients
- Explicit SDDL:
  `D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012019b;;;IU)S:(ML;;NW;;;ME)`
  - `SY` (`LocalSystem`) and `BA` (`Administrators`): Full Control.
  - Current process user SID (appended at runtime when not running as `LocalSystem`, e.g., `--console` dev mode): Full Control.
  - `IU` (`Interactive Users`): read/write message access **without** `FILE_CREATE_PIPE_INSTANCE` (`0x0004`), so standard users can run `guard-client.exe` against the `LocalSystem` service without being able to squat the pipe name.
  - `S:(ML;;NW;;;ME)`: Medium Mandatory Level in service mode so standard Medium-IL users can connect while Low-IL browser sandboxes cannot (matches creator IL in Low-IL dev/test sandboxes).
- Authorization boundary: `status` and `add` are allowed immediately; `remove`, `pause`, and `uninstall-token` **always** require passing the challenge and redeeming a single-use, expiring, action-scoped token.

## Installation

Always preview with `-DryRun` first. `install.ps1` prefers `target\release` when all three binaries exist (falling back to `target\debug`), or accepts `-SourceDir <path>`.

```powershell
# 1. Preview safely (no changes)
powershell -NoProfile -ExecutionPolicy Bypass -File ".\scripts\install.ps1" -DryRun -Enforce -Start

# 2. Standard live install (elevated Administrator PowerShell)
.\scripts\install.ps1 -Enforce -Start
```

### Opt-in `-Harden` Mode

Pass `-Harden` **only** during final installation when you want extra tamper resistance:

```powershell
# Preview exact icacls and sc.exe sdset commands first
.\scripts\install.ps1 -DryRun -Enforce -Start -Harden

# Apply live (elevated Administrator PowerShell)
.\scripts\install.ps1 -Enforce -Start -Harden
```

`-Harden` applies:
- `icacls` on `C:\Program Files\Desktop Guardian`: `SYSTEM` Full, `Administrators` Read & Execute, `Users` Read & Execute (no inheritance).
- `icacls` on `C:\ProgramData\DesktopGuardian`: `SYSTEM` Full, `Administrators` Read-only, `Users` denied (protects `guard.key`, `blocklist.json`, `hosts.backup.json`, `stand-down.json`).
- `sc.exe sdset` on both services blocking casual `stop`, `delete`, `pause`, and `config` by Administrators (keeping `LocalSystem` full control and `WRITE_DAC`/`WRITE_OWNER` for clean uninstall/recovery).
- A `.hardened` marker inside `C:\ProgramData\DesktopGuardian` so `uninstall.ps1` refuses `-SkipStandDownCheck`.

> **Limitation:** Software running on a machine where the user holds full Administrator/SYSTEM privileges cannot be mathematically unbreakable; hardening raises friction and enforces deliberate challenge/stand-down flows while staying recoverable.

## Uninstallation

```powershell
# 1. Preview safely
.\scripts\uninstall.ps1 -DryRun -RemoveManagedHosts -RemoveDoHPolicies -RemoveData

# 2. Generate an HMAC-signed uninstall stand-down (valid 15 minutes)
"C:\Program Files\Desktop Guardian\guard-client.exe" uninstall-token

# 3. Run uninstaller (elevated Administrator PowerShell)
.\scripts\uninstall.ps1 -RemoveManagedHosts -RemoveDoHPolicies -RemoveData
```

`uninstall.ps1` verifies `stand-down.json`, restores default service DACLs, stops `DesktopGuardianWatchdog` before `DesktopGuardianService`, deletes both services, restores directory ACLs, removes `stand-down.json` / `.hardened` / `C:\Program Files\Desktop Guardian`, and optionally cleans `hosts`, DoH policies, and `C:\ProgramData\DesktopGuardian`.

## Emergency Recovery (Undoing `-Harden`)

If a hardened install ever breaks or you cannot generate an uninstall token, open an **elevated Administrator PowerShell** (or boot into **Safe Mode** with Command Prompt) and run:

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

# 3. Restore directory ACLs (locale-independent SIDs: SYSTEM, Administrators)
icacls.exe "C:\Program Files\Desktop Guardian" /inheritance:e /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F"
icacls.exe "C:\Program Files\Desktop Guardian\*" /reset /T /C
icacls.exe "C:\ProgramData\DesktopGuardian" /inheritance:e /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F"
icacls.exe "C:\ProgramData\DesktopGuardian\*" /reset /T /C

# 4. (Optional) Remove the managed block from hosts and flush DNS
notepad "C:\Windows\System32\drivers\etc\hosts"   # delete BEGIN/END DESKTOP-GUARDIAN block
ipconfig /flushdns

# 5. (Optional) Remove browser DoH policy values
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Google\Chrome" -Name "DnsOverHttpsMode" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Microsoft\Edge" -Name "DnsOverHttpsMode" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave" -Name "DnsOverHttpsMode" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Vivaldi" -Name "DnsOverHttpsMode" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS" -Name "Enabled" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS" -Name "Locked" -ErrorAction SilentlyContinue

# 6. (Optional) Remove installed binaries and data
Remove-Item -Recurse -Force "C:\Program Files\Desktop Guardian"
Remove-Item -Recurse -Force "C:\ProgramData\DesktopGuardian"
```

## Releases

Tagging `v*` triggers [.github/workflows/release.yml](.github/workflows/release.yml), which tests, builds `x86_64-pc-windows-msvc` release binaries, generates `SHA256SUMS.txt`, and attaches all artifacts to the GitHub Release.
