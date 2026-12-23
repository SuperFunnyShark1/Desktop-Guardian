# Desktop Guardian

Lightweight, tamper-resistant website blocker and Steam watcher for Windows 11, written in Rust.

## Features

- **Low resource footprint:** Native Windows binaries (`guard-service.exe`, `guard-watchdog.exe`, `guard-client.exe`, `guard-tray.exe`, and `guard-gui.exe`) with no Electron, WebView2, Docker, or Conda runtime. `guard-gui.exe` runs on demand using `eframe`/`egui` with the lightweight `glow` backend and exits completely when closed.
- **Browser-independent blocking:** Enforces a managed block section (`0.0.0.0` and `::`) in the Windows `hosts` file plus browser DNS-over-HTTPS (DoH) disable policies via `HKLM` for Chrome, Edge, Brave, Vivaldi, and Firefox (`Locked = 1`)—no removable browser extensions.
- **Optional Safe DNS layer (`-EnableSafeDns`):** Configures active non-virtual network adapters to use CleanBrowsing's filtering DNS so adult sites are blocked immediately on fresh installs without committing personal domain lists to Git.
- **Tamper resistance:** Dual Windows Services (`DesktopGuardianService` + `DesktopGuardianWatchdog`) running as `LocalSystem`, SCM auto-restart recovery (`sc failure`), HMAC-SHA256–signed config and stand-down state, atomic ACL-preserving `hosts` writes, and opt-in `-Harden` ACL/service-DACL lockdown.
- **Challenge-gated actions:** Adding domains requires no challenge; removing domains, pausing protection, and uninstalling require passing a timed challenge stored in the portable `challenges/` folder (embedded at compile time via `include_str!`).
- **System tray launcher & Steam-inspired dark dashboard:** Ultra-light `guard-tray.exe` stays in the taskbar (`HKLM\...\Run`). Left-click launches or focuses `guard-gui.exe` (dark sidebar dashboard with Overview, Add Domain, Blocked Sites, Pause, Uninstall, and an anti-copy-paste Challenge view). Right-click opens a tiny 2-item menu (`Open Desktop Guardian`, `Quit Tray`).
- **Steam watcher:** Detects `steam.exe` through a pluggable `SteamPolicyCheck` hook without inventing undocumented `localconfig.vdf` keys.

## Architecture

| Component | Role | Runs As |
| --- | --- | --- |
| `guard-service.exe` | Enforces `hosts`, DoH policies, integrity loop, Steam watcher, and Named Pipe IPC server | `LocalSystem` Windows Service |
| `guard-watchdog.exe` | Monitors `DesktopGuardianService` and restarts it unless an HMAC-signed stand-down state is active | `LocalSystem` Windows Service |
| `guard-client.exe` | Lightweight CLI for `status`, `add`, `remove`, `pause`, and `uninstall-token` | Standard / interactive user |
| `guard-tray.exe` | Ultra-light taskbar launcher (left-click opens `guard-gui.exe`, right-click 2-item menu) | Interactive user (HKLM Run) |
| `guard-gui.exe` | On-demand Steam-inspired dark dashboard (`eframe`/`egui` `glow`, exits on close) | Interactive user (on demand) |

```text
Desktop-Guardian/
├── Cargo.toml
├── assets/              # App icon assets (multi-res .ico, 256px .png, 32px/64px .rgba, source JPEG)
├── challenges/          # Portable challenge JSON schema (reusable in Android/other apps)
│   ├── challenges.json
│   └── README.md
├── crates/
│   ├── shared/          # Domain normalizer, hosts patcher, HMAC, Challenge bank, IPC & pipe SDDL
│   ├── service/         # guard-service.exe
│   ├── watchdog/        # guard-watchdog.exe
│   ├── client/          # guard-client.exe
│   ├── tray/            # guard-tray.exe (lightweight launcher)
│   └── gui/             # guard-gui.exe (Steam-inspired dark dashboard)
├── scripts/
│   ├── install.ps1      # Supports -DryRun, -Enforce, -Start, -SourceDir, -EnableSafeDns, -Harden
│   └── uninstall.ps1    # Supports -DryRun, HMAC stand-down check, -RemoveSafeDns, full cleanup
└── .github/workflows/
    └── release.yml      # Builds Windows x64 release zip + SHA256SUMS.txt on v* tags
```

## Quick Install on Any Windows 11 PC

No Rust or Visual Studio Build Tools are required to install a published release. Because this repository is **private**, authenticate once with the [GitHub CLI (`gh`)](https://cli.github.com/) first.

1. Open **PowerShell as Administrator** and sign in (one time per PC):

   ```powershell
   winget install --id GitHub.cli -e
   gh auth login
   ```

2. Download the latest release, verify its SHA-256 checksum, and install:

   ```powershell
   $dir = Join-Path $env:TEMP "desktop-guardian-install"
   if (Test-Path $dir) { Remove-Item $dir -Recurse -Force }
   New-Item -ItemType Directory -Force $dir | Out-Null

   gh release download --repo SuperFunnyShark1/Desktop-Guardian --pattern "*" --dir $dir

   $zip = Get-ChildItem $dir -Filter "*.zip" | Select-Object -First 1
   $expected = ((Get-Content (Join-Path $dir "SHA256SUMS.txt") | Select-String -SimpleMatch $zip.Name).Line -split "\s+")[0]
   if ((Get-FileHash $zip.FullName -Algorithm SHA256).Hash -ne $expected) {
       throw "SHA-256 checksum mismatch! Aborting install."
   }

   Expand-Archive $zip.FullName -DestinationPath $dir -Force
   & (Join-Path $dir "scripts\install.ps1") -SourceDir $dir -Enforce -Start -EnableSafeDns
   ```

   > **Optional hardening:** Append `-Harden` to the last line only after verifying a standard install works cleanly on that PC (read **Emergency Recovery** first). Because the binaries are unsigned, Windows SmartScreen may prompt you.

## Adult-Filtering DNS Layer (`-EnableSafeDns`)

On a fresh install, `blocklist.json` starts empty (no personal adult domains are committed to Git). Passing `-EnableSafeDns` configures active non-virtual network adapters to use CleanBrowsing:

| Profile | IPv4 | IPv6 | Notes |
| --- | --- | --- | --- |
| `Adult` *(default)* | `185.228.168.10`, `185.228.169.11` | `2a0d:2a00:1::1`, `2a0d:2a00:2::1` | `adult-filter-dns.cleanbrowsing.org` — blocks adult/pornographic sites & malware |
| `Family` | `185.228.168.168`, `185.228.169.168` | `2a0d:2a00:1::`, `2a0d:2a00:2::` | `family-filter-dns.cleanbrowsing.org` — also blocks VPNs/proxies, mixed-content sites, and enforces SafeSearch |

Select the stricter profile with `-EnableSafeDns -SafeDnsProfile Family`. Revert adapters to DHCP DNS during uninstall with `-RemoveSafeDns`.

## Everyday Usage

- **Tray icon (`guard-tray.exe`):** Registered automatically under `HKLM\Software\Microsoft\Windows\CurrentVersion\Run` (`DesktopGuardianTray`). Click or right-click to check **Status**, **Add Domain...** (comma- or newline-separated, no challenge), **Pause Protection...**, **Remove Domain...**, or **Uninstall...**.
- **CLI (`guard-client.exe`):**

  ```powershell
  & "C:\Program Files\Desktop Guardian\guard-client.exe" status
  & "C:\Program Files\Desktop Guardian\guard-client.exe" add "example.org"
  & "C:\Program Files\Desktop Guardian\guard-client.exe" remove "example.org"
  & "C:\Program Files\Desktop Guardian\guard-client.exe" pause 15
  & "C:\Program Files\Desktop Guardian\guard-client.exe" uninstall-token
  ```

- **Adding domains** requires no challenge. **Removing domains, pausing, and uninstalling** require passing the timed challenge from `challenges/challenges.json`.

## Named Pipe Security Model

`\\.\pipe\DesktopGuardian` is created with:
- `PIPE_REJECT_REMOTE_CLIENTS` (local callers only)
- `FILE_FLAG_FIRST_PIPE_INSTANCE` on the initial instance (prevents pipe squatting)
- Overlapped I/O with a 5 s timeout and up to 4 concurrent clients
- Explicit SDDL:
  `D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012019b;;;IU)S:(ML;;NW;;;ME)`
  - `SY` (`LocalSystem`) and `BA` (`Administrators`): Full Control.
  - `IU` (`Interactive Users`): read/write message access **without** `FILE_CREATE_PIPE_INSTANCE` (`0x0004`), so standard users can run `guard-client.exe` / `guard-tray.exe` without squatting the pipe name.
  - `S:(ML;;NW;;;ME)`: Medium Mandatory Level in service mode (blocks Low-IL browser sandboxes while allowing standard Medium-IL interactive users).
  - Outside `LocalSystem` (e.g., `--console` dev mode or sandbox tests), the server appends its own user SID (and AppContainer SID / Low IL label if applicable).

## Blind Testing Blocked Sites (Without Opening Them)

Avoid loading adult domains directly in a browser to test blocks. Use PowerShell instead:

```powershell
# Uses Windows DNS Client (consults the hosts file, unlike nslookup)
Resolve-DnsName blocked-domain.com
Resolve-DnsName www.blocked-domain.com

# Headers only (no page or image rendering); a working block fails to connect
curl.exe -I --max-time 5 https://blocked-domain.com
```

Verify browser DoH disabling separately with a harmless domain (e.g., `example.org`), restarting your browser after changing policies.

## Uninstalling

1. Complete the **Uninstall...** challenge from the tray icon (it launches `uninstall.ps1` elevated automatically), **or** run manually:

   ```powershell
   & "C:\Program Files\Desktop Guardian\guard-client.exe" uninstall-token
   ```

2. In **PowerShell as Administrator**:

   ```powershell
   .\scripts\uninstall.ps1 -RemoveManagedHosts -RemoveDoHPolicies -RemoveSafeDns -RemoveData
   ```

Preview actions first without changing anything by adding `-DryRun`.

## Building From Source

Requires Rust (`x86_64-pc-windows-msvc`) and Visual Studio 2022 Build Tools (**Desktop development with C++** + Windows 11 SDK).

Run from **Developer Command Prompt for VS 2022** (so `link.exe` is on `PATH`):

```cmd
cargo test --workspace
cargo test -p service -- --ignored
cargo build --release --workspace
```

Safe local testing without modifying your real `hosts` file, DNS, or `HKLM`:

```powershell
.\scripts\install.ps1 -DryRun -Enforce -Start -EnableSafeDns -Harden
.\target\release\guard-service.exe --console --data-dir .\dev-data
```

## Security Notes & Emergency Recovery

- `-Harden` locks down `C:\Program Files\Desktop Guardian` and `C:\ProgramData\DesktopGuardian` with `icacls` and restricts Administrators from casually stopping, pausing, editing, or deleting either service via `sc.exe sdset`.
- On a PC where your daily Windows account is an Administrator, software locks mainly add friction—pairing `-Harden` with a **Standard (non-admin) daily user account** provides the strongest protection.
- Do not commit personal blocklists (`blocklist.json`), `guard.key`, or `*.backup.json` to Git.

If a hardened install ever breaks or you cannot generate an uninstall token, open **PowerShell as Administrator** (or boot into **Safe Mode with Command Prompt**) and run these exact recovery commands matching `scripts/install.ps1` and `scripts/uninstall.ps1`:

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

# 3. Stop tray icon and remove autostart entry
Get-Process -Name "guard-tray" -ErrorAction SilentlyContinue | Stop-Process -Force
Remove-ItemProperty -Path "HKLM:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "DesktopGuardianTray" -ErrorAction SilentlyContinue

# 4. Restore standard ACLs and reset child ACLs (locale-independent SIDs)
icacls.exe "C:\Program Files\Desktop Guardian" /inheritance:e /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F"
icacls.exe "C:\Program Files\Desktop Guardian\*" /reset /T /C
icacls.exe "C:\ProgramData\DesktopGuardian" /inheritance:e /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F"
icacls.exe "C:\ProgramData\DesktopGuardian\*" /reset /T /C

# 5. (Optional) Strip the managed block from hosts and flush DNS
notepad "C:\Windows\System32\drivers\etc\hosts"   # delete BEGIN/END DESKTOP-GUARDIAN block
ipconfig /flushdns

# 6. (Optional) Remove browser DoH policy values
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Google\Chrome" -Name "DnsOverHttpsMode" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Microsoft\Edge" -Name "DnsOverHttpsMode" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave" -Name "DnsOverHttpsMode" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Vivaldi" -Name "DnsOverHttpsMode" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS" -Name "Enabled" -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKLM:\SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS" -Name "Locked" -ErrorAction SilentlyContinue

# 7. (Optional) Reset DNS adapters back to automatic (DHCP)
Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and -not $_.Virtual } | ForEach-Object { Set-DnsClientServerAddress -InterfaceIndex $_.ifIndex -ResetServerAddresses }
ipconfig /flushdns

# 8. (Optional) Remove installed binaries and data
Remove-Item -Recurse -Force "C:\Program Files\Desktop Guardian"
Remove-Item -Recurse -Force "C:\ProgramData\DesktopGuardian"
```
