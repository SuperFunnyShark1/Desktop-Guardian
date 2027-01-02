<#
.SYNOPSIS
    Installs Desktop Guardian Windows services and tray icon.

.DESCRIPTION
    Supports -DryRun and properly quotes all paths containing spaces.
    Prefers release binaries from target\release when all four executables
    are present, falling back to target\debug for local testing (or use
    -SourceDir to override explicitly).

    Generates a fresh random 256-bit HMAC key (guard.key) if missing, copies
    binaries and scripts\uninstall.ps1, registers both Windows Services with
    SCM failure recovery (sc.exe failure + failureflag), and registers
    guard-tray.exe under HKLM\Software\Microsoft\Windows\CurrentVersion\Run.

    Opt-in -EnableSafeDns configures active non-virtual network adapters to
    use CleanBrowsing DNS so adult domains are blocked immediately even when
    the custom hosts blocklist starts empty:
      - Adult  (default): 185.228.168.10, 185.228.169.11
                          2a0d:2a00:1::1, 2a0d:2a00:2::1
      - Family (stricter, blocks proxies/VPNs/mixed-content + SafeSearch):
                          185.228.168.168, 185.228.169.168
                          2a0d:2a00:1::, 2a0d:2a00:2::

    Opt-in -EnableSafeSearch adds Chromium-only HKLM SafeSearch policy
    (Chrome, Edge, Brave, Vivaldi):
      - ForceGoogleSafeSearch = 1 (REG_DWORD)
    YouTube Restricted Mode (ForceYouTubeRestrict) is strictly OFF by default;
    pass -EnableYouTubeRestrict (with optional -YouTubeRestrict 1|2, default 2)
    only if you explicitly want to restrict YouTube. Firefox has no native
    ForceGoogleSafeSearch/ForceYouTubeRestrict registry policy and relies on
    SafeDNS + locked DoH disable.

    Opt-in -BlockTorPorts creates outbound Windows Firewall block rules for
    TCP ports 9001 (ORPort) and 9030 (DirPort):
      - DesktopGuardian-BlockTor-9001
      - DesktopGuardian-BlockTor-9030

    Opt-in -BlockTorInstallers passes --block-tor-installers so the service
    also terminates torbrowser-install*.exe / tor-browser-*.exe installers.

    Opt-in -Harden applies:
      - Restrictive icacls ACLs on InstallDir and DataDir (using locale-
        independent SIDs: SYSTEM, Administrators, Users).
      - Restrictive sc.exe sdset service DACLs blocking casual stop, delete,
        and config changes by Administrators (while keeping LocalSystem full
        control and WRITE_DAC/WRITE_OWNER for uninstall/recovery).
      - A .hardened marker file inside DataDir so uninstall.ps1 strictly
        enforces a valid HMAC-signed uninstall stand-down.
#>
[CmdletBinding()]
param(
    [string]$InstallDir = "C:\Program Files\Desktop Guardian",
    [string]$DataDir = "C:\ProgramData\DesktopGuardian",
    [string]$SourceDir = "",
    [int]$CheckIntervalSecs = 30,
    [int]$SteamIntervalSecs = 10,
    [int]$WatchdogIntervalSecs = 15,
    [switch]$Enforce,
    [switch]$Start,
    [switch]$EnableSafeDns,
    [ValidateSet("Adult", "Family")]
    [string]$SafeDnsProfile = "Adult",
    [switch]$EnableSafeSearch,
    [switch]$EnableYouTubeRestrict,
    [ValidateSet(0, 1, 2)]
    [int]$YouTubeRestrict = 0,
    [switch]$BlockTorPorts,
    [switch]$BlockTorInstallers,
    [int]$SteamCefPort = 8080,
    [switch]$DisableSteamCef,
    [string]$BundleSourceDir = "",
    [string]$OnnxRuntimeDll = "",
    [switch]$DisableYoutubeGuard,
    [switch]$NoYoutubeSteamBlocking,
    [switch]$LaunchTray,
    [switch]$FinalUser,
    [switch]$Upgrade,
    [switch]$Harden,
    [switch]$SkipRestoreAssets,
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ServiceName = "DesktopGuardianService"
$ServiceDisplayName = "Desktop Guardian Service"
$WatchdogName = "DesktopGuardianWatchdog"
$WatchdogDisplayName = "Desktop Guardian Watchdog"
$TrayRunKeyPath = "HKLM:\Software\Microsoft\Windows\CurrentVersion\Run"
$TrayRunValueName = "DesktopGuardianTray"

# Well-known locale-independent SIDs:
#   *S-1-5-18     = NT AUTHORITY\SYSTEM
#   *S-1-5-32-544 = BUILTIN\Administrators
#   *S-1-5-32-545 = BUILTIN\Users
$SidSystem = "*S-1-5-18"
$SidAdmins = "*S-1-5-32-544"
$SidUsers = "*S-1-5-32-545"

# Hardened service DACL (SDDL):
#   SY (LocalSystem):    full control (SCM + watchdog restarts work cleanly)
#   BA (Administrators): query/status/interrogate/read-control/WRITE_DAC/WRITE_OWNER
#                        (NO stop WP, NO delete SD, NO change config DC, NO pause DT)
#   IU / SU:             read-only query
$HardenedServiceSddl = "D:(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;SY)(A;;CCLCSWLOCRRCWDWO;;;BA)(A;;CCLCSWLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)"
$DefaultServiceSddl = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)"

# Verified CleanBrowsing DNS resolvers (https://cleanbrowsing.org/filters/):
$SafeDnsServers = @{
    Adult = @{
        Label = "CleanBrowsing Adult Filter (adult-filter-dns.cleanbrowsing.org)"
        IPv4  = @("185.228.168.10", "185.228.169.11")
        IPv6  = @("2a0d:2a00:1::1", "2a0d:2a00:2::1")
    }
    Family = @{
        Label = "CleanBrowsing Family Filter (family-filter-dns.cleanbrowsing.org)"
        IPv4  = @("185.228.168.168", "185.228.169.168")
        IPv6  = @("2a0d:2a00:1::", "2a0d:2a00:2::")
    }
}

$RepoRoot = Split-Path -Parent $PSScriptRoot
$RequiredBins = @("guard-service.exe", "guard-watchdog.exe", "guard-client.exe", "guard-ext-host.exe", "guard-tray.exe", "guard-gui.exe")

# Auto-restore missing gitignored ML/media/lexicon assets when installing from source
$IsSourceInstall = [string]::IsNullOrWhiteSpace($SourceDir) -or (-not (Test-Path -LiteralPath (Join-Path $SourceDir "guard-service.exe")))
$RestoreAssetsScript = Join-Path $PSScriptRoot "restore_assets.ps1"
if ($IsSourceInstall -and -not $SkipRestoreAssets -and (Test-Path -LiteralPath $RestoreAssetsScript)) {
    $requiredAssetRel = @(
        "catguard_pipeline\bundle\thumbnail_cnn.onnx",
        "catguard_pipeline\bundle\text_encoder.onnx",
        "catguard_pipeline\bundle\onnxruntime.dll",
        "catguard_pipeline\bundle\translation\es_en\encoder_model.onnx",
        "catguard_pipeline\bundle\translation\es_en\decoder_model.onnx",
        "catguard_pipeline\bundle\translation\es_en\decoder_with_past_model.onnx",
        "catguard_pipeline\bundle\translation\it_en\encoder_model.onnx",
        "catguard_pipeline\bundle\translation\it_en\decoder_model.onnx",
        "catguard_pipeline\bundle\translation\it_en\decoder_with_past_model.onnx",
        "challenges\stt_models\silero_vad_v5.onnx",
        "subtitles\it_en_lexicon.sqlite"
    )
    $missingAssets = @()
    foreach ($ra in $requiredAssetRel) {
        if (-not (Test-Path -LiteralPath (Join-Path $RepoRoot $ra))) { $missingAssets += $ra }
    }
    $audioDirCheck = Join-Path $RepoRoot "challenges\audio"
    if (-not (Test-Path -LiteralPath $audioDirCheck) -or ((Get-ChildItem -LiteralPath $audioDirCheck -Filter "*.ogg" -File -ErrorAction SilentlyContinue | Measure-Object).Count -eq 0)) {
        $missingAssets += "challenges\audio\*.ogg"
    }
    $artDirCheck = Join-Path $RepoRoot "challenges\artworks"
    if (-not (Test-Path -LiteralPath $artDirCheck) -or ((Get-ChildItem -LiteralPath $artDirCheck -Filter "*.webp" -File -ErrorAction SilentlyContinue | Measure-Object).Count -eq 0)) {
        $missingAssets += "challenges\artworks\*.webp"
    }
    if ($missingAssets.Count -gt 0) {
        if ($DryRun) {
            Write-Host "[DryRun] Missing $($missingAssets.Count) gitignored asset item(s) — would invoke scripts\restore_assets.ps1"
        } else {
            Write-Host "[Install] Missing $($missingAssets.Count) gitignored asset item(s); running scripts\restore_assets.ps1 ..."
            & $RestoreAssetsScript
            if ($LASTEXITCODE -ne 0) {
                throw "Automatic asset restore failed (exit $LASTEXITCODE). Pass -SkipRestoreAssets to continue without them."
            }
        }
    }
}
$NativeHostName = "com.desktopguardian.subtitles"
$ChromiumExtensionId = "fcbpmnpdhcfphpnmhimeflbccoagfhjj"
$FirefoxExtensionId = "italian-subtitles@desktopguardian.local"

function Test-AllBinsPresent {
    param([string]$Dir)
    if ([string]::IsNullOrWhiteSpace($Dir) -or -not (Test-Path -LiteralPath $Dir)) {
        return $false
    }
    foreach ($bin in $RequiredBins) {
        if (-not (Test-Path -LiteralPath (Join-Path $Dir $bin))) {
            return $false
        }
    }
    return $true
}

$SourceKind = "custom (-SourceDir)"
if ([string]::IsNullOrWhiteSpace($SourceDir)) {
    $FinalUserReleaseDir = Join-Path $RepoRoot "target\final-user\release"
    $ReleaseDir = Join-Path $RepoRoot "target\release"
    $DebugDir = Join-Path $RepoRoot "target\debug"
    if ($FinalUser) {
        $SourceDir = $FinalUserReleaseDir
        $SourceKind = "final-user release (--features shared/final-user)"
    } elseif (Test-AllBinsPresent -Dir $ReleaseDir) {
        $SourceDir = $ReleaseDir
        $SourceKind = "release (preferred)"
    } else {
        $SourceDir = $DebugDir
        $SourceKind = "debug (fallback)"
    }
}

$SrcService = Join-Path $SourceDir "guard-service.exe"
$SrcWatchdog = Join-Path $SourceDir "guard-watchdog.exe"
$SrcClient = Join-Path $SourceDir "guard-client.exe"
$SrcExtHost = Join-Path $SourceDir "guard-ext-host.exe"
$SrcTray = Join-Path $SourceDir "guard-tray.exe"
$SrcGui = Join-Path $SourceDir "guard-gui.exe"
$SrcUninstall = Join-Path $PSScriptRoot "uninstall.ps1"

$DstService = Join-Path $InstallDir "guard-service.exe"
$DstWatchdog = Join-Path $InstallDir "guard-watchdog.exe"
$DstClient = Join-Path $InstallDir "guard-client.exe"
$DstExtHost = Join-Path $InstallDir "guard-ext-host.exe"
$DstTray = Join-Path $InstallDir "guard-tray.exe"
$DstGui = Join-Path $InstallDir "guard-gui.exe"
$DstExtensionDir = Join-Path $InstallDir "extension"
$DstSubtitlesDir = Join-Path $InstallDir "subtitles"
$DstChromiumNativeManifest = Join-Path $DstExtensionDir "native-host-chromium.json"
$DstFirefoxNativeManifest = Join-Path $DstExtensionDir "native-host-firefox.json"
$DstBundleDir = Join-Path $InstallDir "catguard_bundle"
$DstOnnxDll = Join-Path $InstallDir "onnxruntime.dll"
$DstChallengesDir = Join-Path $InstallDir "challenges"
$DstChallengesAudioDir = Join-Path $DstChallengesDir "audio"
$DstChallengesSttDir = Join-Path $DstChallengesDir "stt_models"
$DstChallengesArtworksDir = Join-Path $DstChallengesDir "artworks"
$DstScriptsDir = Join-Path $InstallDir "scripts"
$DstUninstall = Join-Path $DstScriptsDir "uninstall.ps1"
$KeyPath = Join-Path $DataDir "guard.key"
$HardenedMarkerPath = Join-Path $DataDir ".hardened"

$ResolvedExtensionDir = ""
foreach ($ecand in @((Join-Path $SourceDir "extension"), (Join-Path $RepoRoot "extension"))) {
    if (-not [string]::IsNullOrWhiteSpace($ecand) -and (Test-Path -LiteralPath (Join-Path $ecand "chromium\manifest.json"))) {
        $ResolvedExtensionDir = $ecand
        break
    }
}
$ResolvedSubtitlesDir = ""
foreach ($scand in @((Join-Path $SourceDir "subtitles"), (Join-Path $RepoRoot "subtitles"))) {
    if (-not [string]::IsNullOrWhiteSpace($scand) -and (Test-Path -LiteralPath $scand)) {
        $ResolvedSubtitlesDir = $scand
        break
    }
}

# Resolve portable quote challenges directory (metadata + pre-rendered audio/)
$ResolvedChallengesDir = ""
foreach ($ccand in @((Join-Path $SourceDir "challenges"), (Join-Path $RepoRoot "challenges"))) {
    if (-not [string]::IsNullOrWhiteSpace($ccand) -and (Test-Path -LiteralPath (Join-Path $ccand "challenges.json"))) {
        $ResolvedChallengesDir = $ccand
        break
    }
}
$ResolvedChallengesAudioDir = if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesDir)) {
    $audCand = Join-Path $ResolvedChallengesDir "audio"
    if (Test-Path -LiteralPath $audCand) { $audCand } else { "" }
} else {
    ""
}
$ResolvedChallengesSttDir = if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesDir)) {
    $sttCand = Join-Path $ResolvedChallengesDir "stt_models"
    if (Test-Path -LiteralPath $sttCand) { $sttCand } else { "" }
} else {
    ""
}
$ResolvedChallengesArtworksDir = if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesDir)) {
    $artCand = Join-Path $ResolvedChallengesDir "artworks"
    if (Test-Path -LiteralPath $artCand) { $artCand } else { "" }
} else {
    ""
}

# Resolve CatGuard bundle directory
$ResolvedBundleDir = ""
if (-not $DisableYoutubeGuard) {
    $bundleCandidates = @()
    if (-not [string]::IsNullOrWhiteSpace($BundleSourceDir)) {
        $bundleCandidates += $BundleSourceDir
    }
    $bundleCandidates += (Join-Path $SourceDir "catguard_bundle")
    $bundleCandidates += (Join-Path $RepoRoot "catguard_pipeline\bundle")
    foreach ($cand in $bundleCandidates) {
        if (-not [string]::IsNullOrWhiteSpace($cand) -and (Test-Path -LiteralPath (Join-Path $cand "bundle.json"))) {
            $ResolvedBundleDir = $cand
            break
        }
    }
}

# Resolve full official Microsoft onnxruntime.dll (v1.20.1) locally.
# Note: Edge/EdgeWebView's onnxruntime.dll strips GatherND(13)/NchwcConv kernels,
# and System32's v1.17 rejects ONNX IR version 10 models.
$OrtVersion = "1.20.1"
$OrtZipUrl = "https://github.com/microsoft/onnxruntime/releases/download/v$OrtVersion/onnxruntime-win-x64-$OrtVersion.zip"
$OrtZipSha256 = "78d447051e48bd2e1e778bba378bec4ece11191c9e538cf7b2c4a4565e8f5581"
$ResolvedOnnxDll = ""
if (-not $DisableYoutubeGuard) {
    if (-not [string]::IsNullOrWhiteSpace($OnnxRuntimeDll) -and (Test-Path -LiteralPath $OnnxRuntimeDll)) {
        $ResolvedOnnxDll = $OnnxRuntimeDll
    } elseif (Test-Path -LiteralPath (Join-Path $SourceDir "onnxruntime.dll")) {
        $ResolvedOnnxDll = Join-Path $SourceDir "onnxruntime.dll"
    } elseif (-not [string]::IsNullOrWhiteSpace($ResolvedBundleDir) -and (Test-Path -LiteralPath (Join-Path $ResolvedBundleDir "onnxruntime.dll"))) {
        $ResolvedOnnxDll = Join-Path $ResolvedBundleDir "onnxruntime.dll"
    } elseif (Test-Path -LiteralPath $DstOnnxDll) {
        $ResolvedOnnxDll = $DstOnnxDll
    }
}

$TrayRunCommand = "`"$DstTray`""
if ($TrayRunCommand.Length -ge 260) {
    throw "Tray autostart command exceeds 260 characters ($($TrayRunCommand.Length)): $TrayRunCommand"
}

$ServiceArgs = "--service --data-dir `"$DataDir`" --check-interval $CheckIntervalSecs --steam-interval $SteamIntervalSecs"
if ($Enforce) {
    $ServiceArgs = "$ServiceArgs --enforce"
}
$EffectiveYouTubeRestrict = 0
if ($EnableYouTubeRestrict) {
    $EffectiveYouTubeRestrict = if ($YouTubeRestrict -gt 0) { $YouTubeRestrict } else { 2 }
} elseif ($YouTubeRestrict -gt 0) {
    $EffectiveYouTubeRestrict = $YouTubeRestrict
}

if ($EnableSafeSearch) {
    $ServiceArgs = "$ServiceArgs --enforce-safesearch --youtube-restrict $EffectiveYouTubeRestrict"
}
if ($BlockTorInstallers) {
    $ServiceArgs = "$ServiceArgs --block-tor-installers"
}
if ($DisableSteamCef -or $NoYoutubeSteamBlocking) {
    $ServiceArgs = "$ServiceArgs --no-steam-cef"
} else {
    $ServiceArgs = "$ServiceArgs --steam-cef-port $SteamCefPort"
}
if ($NoYoutubeSteamBlocking) {
    $ServiceArgs = "$ServiceArgs --no-youtube-blocking --no-steam-guard"
}
if ($DisableYoutubeGuard) {
    $ServiceArgs = "$ServiceArgs --no-youtube-guard"
} else {
    $ServiceArgs = "$ServiceArgs --catguard-bundle `"$DstBundleDir`""
}
$ServiceBinPath = "`"$DstService`" $ServiceArgs"

$WatchdogArgs = "--service --data-dir `"$DataDir`" --target-service `"$ServiceName`" --interval $WatchdogIntervalSecs"
$WatchdogBinPath = "`"$DstWatchdog`" $WatchdogArgs"

function Invoke-Step {
    param(
        [string]$Description,
        [string[]]$DisplayCommands,
        [scriptblock]$Action
    )
    if ($DryRun) {
        Write-Host "[DryRun] $Description"
        foreach ($cmd in $DisplayCommands) {
            if (-not [string]::IsNullOrWhiteSpace($cmd)) {
                Write-Host "         $cmd"
            }
        }
    } else {
        Write-Host "[Install] $Description"
        & $Action
    }
}

function Invoke-Sc {
    param([string[]]$Arguments)
    & sc.exe @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "sc.exe failed (exit $LASTEXITCODE): sc.exe $($Arguments -join ' ')"
    }
}

function Invoke-Icacls {
    param([string[]]$Arguments)
    & icacls.exe @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "icacls.exe failed (exit $LASTEXITCODE): icacls.exe $($Arguments -join ' ')"
    }
}

function New-RandomHexKey {
    param([int]$ByteCount = 32)
    $bytes = New-Object byte[] $ByteCount
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    try {
        $rng.GetBytes($bytes)
    } finally {
        $rng.Dispose()
    }
    return ([System.BitConverter]::ToString($bytes)).Replace("-", "").ToLowerInvariant()
}

function Assert-Administrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "Real installation requires an elevated Administrator PowerShell. Re-run with -DryRun to preview safely."
    }
}

if (-not $DryRun) {
    Assert-Administrator
    if ((Test-Path -LiteralPath $HardenedMarkerPath) -and (-not $Upgrade)) {
        throw "Existing hardened install detected (`"$HardenedMarkerPath`"). Re-run via install.bat (or pass -Upgrade) to upgrade in place, or uninstall first."
    }
    foreach ($bin in @($SrcService, $SrcWatchdog, $SrcClient, $SrcExtHost, $SrcTray, $SrcGui)) {
        if (-not (Test-Path -LiteralPath $bin)) {
            if ($FinalUser) {
                throw "Missing Final User binary: `"$bin`". Build first with 'cargo build --release --workspace --features shared/final-user --target-dir target\final-user' or run install.bat."
            }
            throw "Missing built binary: `"$bin`". Build first with 'cargo build --release --workspace'."
        }
    }
}

Write-Host "Desktop Guardian Installer (Phase 17)"
Write-Host "  Mode:         $(if ($DryRun) { 'DRY-RUN (no system changes)' } else { 'LIVE' })"
Write-Host "  Build profile:$(if ($FinalUser) { ' FINAL USER VERSION (all developer buttons & dev-skip compiled out)' } else { ' Standard / Developer build' })"
Write-Host "  Source dir:   `"$SourceDir`" [$SourceKind]"
Write-Host "  Install dir:  `"$InstallDir`""
Write-Host "  Data dir:     `"$DataDir`""
Write-Host "  Enforce mode: $Enforce"
Write-Host "  Safe DNS:     $(if ($EnableSafeDns) { "ENABLED ($SafeDnsProfile - $($SafeDnsServers[$SafeDnsProfile].Label))" } else { 'DISABLED (pass -EnableSafeDns to enable)' })"
Write-Host "  SafeSearch:   $(if ($EnableSafeSearch) { "ENABLED (Chromium ForceGoogleSafeSearch=1, YT=$(if ($EffectiveYouTubeRestrict -eq 0) { 'OFF' } else { $EffectiveYouTubeRestrict }))" } else { 'DISABLED (pass -EnableSafeSearch to enable)' })"
Write-Host "  Tor ports:    $(if ($BlockTorPorts) { 'ENABLED (outbound TCP 9001, 9030 blocked)' } else { 'DISABLED (pass -BlockTorPorts to enable)' })"
Write-Host "  Tor install:  $(if ($BlockTorInstallers) { 'ENABLED (--block-tor-installers)' } else { 'DISABLED (pass -BlockTorInstallers to enable)' })"
Write-Host "  Steam CEF:    $(if ($DisableSteamCef -or $NoYoutubeSteamBlocking) { 'DISABLED (YouTube & Steam blocking off)' } else { "ENABLED (loopback port $SteamCefPort; restart Steam after install)" })"
Write-Host "  YT/Steam blk: $(if ($NoYoutubeSteamBlocking) { 'OFF (Web + Italian Subtitles only)' } else { 'ON (YouTube AI + Steam 40m/6h Guard)' })"
Write-Host "  Upgrade mode: $Upgrade"
$OrtDisplay = if ($ResolvedOnnxDll) { $ResolvedOnnxDll } else { "download official v$OrtVersion" }
$YtDisplay = if ($DisableYoutubeGuard) {
    "DISABLED (--no-youtube-guard)"
} elseif (-not [string]::IsNullOrWhiteSpace($ResolvedBundleDir)) {
    "ENABLED (bundle='$ResolvedBundleDir', ort='$OrtDisplay')"
} else {
    "ENABLED (WARNING: bundle.json not found; copy models into catguard_bundle)"
}
Write-Host "  YouTube AI:   $YtDisplay"
$ChAudioDisplay = if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesAudioDir)) {
    "ENABLED (copying `"$ResolvedChallengesAudioDir`" -> `"$DstChallengesAudioDir`")"
} else {
    "NOT FOUND (visual-only fallback; run scripts\build_quote_audio.py)"
}
Write-Host "  Quote audio:  $ChAudioDisplay"
$ChSttDisplay = if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesSttDir)) {
    "ENABLED (copying `"$ResolvedChallengesSttDir`" -> `"$DstChallengesSttDir`")"
} else {
    "NOT FOUND (mic skip fallback; run scripts\fetch_stt_models.py)"
}
Write-Host "  Offline STT:  $ChSttDisplay"
$ChArtDisplay = if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesArtworksDir)) {
    "ENABLED (copying `"$ResolvedChallengesArtworksDir`" -> `"$DstChallengesArtworksDir`")"
} else {
    "NOT FOUND (no artworks; run scripts\fetch_artworks.py)"
}
Write-Host "  Artworks:     $ChArtDisplay"
$ExtDisplay = if (-not [string]::IsNullOrWhiteSpace($ResolvedExtensionDir)) {
    "ENABLED (staging `"$ResolvedExtensionDir`" -> `"$DstExtensionDir`" + Native Host $NativeHostName)"
} else {
    "NOT FOUND (extension/ directory missing)"
}
Write-Host "  IT Subtitles: $ExtDisplay"
Write-Host "  Launch tray:  $LaunchTray"
Write-Host "  Hardening:    $(if ($Harden) { 'ENABLED (opt-in -Harden)' } else { 'DISABLED (pass -Harden to enable)' })"
Write-Host ""

# Stop any running instances before replacing binaries (and unlock previous ACLs/DACLs when upgrading)
Invoke-Step `
    -Description "Prepare existing Desktop Guardian installation for clean in-place update" `
    -DisplayCommands @(
        "If upgrading an older hardened install: restore default service DACLs and folder ACLs (preserving DataDir settings/keys)",
        "sc.exe stop `"$WatchdogName`" (if running)",
        "sc.exe stop `"$ServiceName`" (if running)",
        "Get-Process -Name 'guard-gui','guard-tray','guard-ext-host' -ErrorAction SilentlyContinue | Stop-Process -Force"
    ) `
    -Action {
        if ($Upgrade) {
            foreach ($svc in @($WatchdogName, $ServiceName)) {
                & sc.exe query $svc *> $null
                if ($LASTEXITCODE -eq 0) {
                    & sc.exe sdset $svc $DefaultServiceSddl *> $null
                }
            }
            foreach ($dir in @($InstallDir, $DataDir)) {
                if (Test-Path -LiteralPath $dir) {
                    & icacls.exe $dir /inheritance:e /grant:r "${SidSystem}:(OI)(CI)F" "${SidAdmins}:(OI)(CI)F" *> $null
                    & icacls.exe (Join-Path $dir "*") /reset /T /C *> $null
                }
            }
            if (Test-Path -LiteralPath $HardenedMarkerPath) {
                Remove-Item -Force -LiteralPath $HardenedMarkerPath -ErrorAction SilentlyContinue
            }
        }
        foreach ($svc in @($WatchdogName, $ServiceName)) {
            & sc.exe query $svc *> $null
            if ($LASTEXITCODE -eq 0) {
                & sc.exe stop $svc *> $null
            }
        }
        Get-Process -Name "guard-gui", "guard-tray", "guard-ext-host" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Seconds 2
    }

Invoke-Step `
    -Description "Ensure install, scripts, and data directories exist" `
    -DisplayCommands @(
        "New-Item -ItemType Directory -Force -Path `"$InstallDir`"",
        "New-Item -ItemType Directory -Force -Path `"$DstScriptsDir`"",
        "New-Item -ItemType Directory -Force -Path `"$DataDir`""
    ) `
    -Action {
        New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
        New-Item -ItemType Directory -Force -Path $DstScriptsDir | Out-Null
        New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
    }

Invoke-Step `
    -Description "Copy binaries and uninstall script to install directory" `
    -DisplayCommands @(
        "Copy-Item -Force `"$SrcService`", `"$SrcWatchdog`", `"$SrcClient`", `"$SrcExtHost`", `"$SrcTray`", `"$SrcGui`" -Destination `"$InstallDir`"",
        "Copy-Item -Force `"$SrcUninstall`" -Destination `"$DstUninstall`""
    ) `
    -Action {
        Copy-Item -Force -LiteralPath $SrcService -Destination $DstService
        Copy-Item -Force -LiteralPath $SrcWatchdog -Destination $DstWatchdog
        Copy-Item -Force -LiteralPath $SrcClient -Destination $DstClient
        Copy-Item -Force -LiteralPath $SrcExtHost -Destination $DstExtHost
        Copy-Item -Force -LiteralPath $SrcTray -Destination $DstTray
        Copy-Item -Force -LiteralPath $SrcGui -Destination $DstGui
        if (Test-Path -LiteralPath $SrcUninstall) {
            Copy-Item -Force -LiteralPath $SrcUninstall -Destination $DstUninstall
        }
    }

if (-not [string]::IsNullOrWhiteSpace($ResolvedExtensionDir)) {
    $NativeRegTargets = @(
        @{ Path = "HKLM:\SOFTWARE\Google\Chrome\NativeMessagingHosts\$NativeHostName"; Manifest = $DstChromiumNativeManifest },
        @{ Path = "HKLM:\SOFTWARE\Vivaldi\NativeMessagingHosts\$NativeHostName"; Manifest = $DstChromiumNativeManifest },
        @{ Path = "HKLM:\SOFTWARE\Microsoft\Edge\NativeMessagingHosts\$NativeHostName"; Manifest = $DstChromiumNativeManifest },
        @{ Path = "HKLM:\SOFTWARE\BraveSoftware\Brave-Browser\NativeMessagingHosts\$NativeHostName"; Manifest = $DstChromiumNativeManifest },
        @{ Path = "HKLM:\SOFTWARE\Mozilla\NativeMessagingHosts\$NativeHostName"; Manifest = $DstFirefoxNativeManifest }
    )
    Invoke-Step `
        -Description "Stage browser extension and register Native Messaging host ($NativeHostName)" `
        -DisplayCommands @(
            "Copy-Item -Recurse -Force `"$ResolvedExtensionDir\*`" -Destination `"$DstExtensionDir`"",
            "Write `"$DstChromiumNativeManifest`" and `"$DstFirefoxNativeManifest`" pointing to `"$DstExtHost`"",
            "Register HKLM NativeMessagingHosts\$NativeHostName for Chrome, Vivaldi, Edge, Brave, and Firefox"
        ) `
        -Action {
            New-Item -ItemType Directory -Force -Path $DstExtensionDir | Out-Null
            Copy-Item -Recurse -Force -Path (Join-Path $ResolvedExtensionDir "*") -Destination $DstExtensionDir
            $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
            $chObj = @{
                name = $NativeHostName
                description = "Desktop Guardian Italian Learning Subtitles Native Host"
                path = $DstExtHost
                type = "stdio"
                allowed_origins = @("chrome-extension://$ChromiumExtensionId/")
            }
            $ffObj = @{
                name = $NativeHostName
                description = "Desktop Guardian Italian Learning Subtitles Native Host"
                path = $DstExtHost
                type = "stdio"
                allowed_extensions = @($FirefoxExtensionId)
            }
            [System.IO.File]::WriteAllText($DstChromiumNativeManifest, ($chObj | ConvertTo-Json -Depth 4) + "`n", $utf8NoBom)
            [System.IO.File]::WriteAllText($DstFirefoxNativeManifest, ($ffObj | ConvertTo-Json -Depth 4) + "`n", $utf8NoBom)
            foreach ($t in $NativeRegTargets) {
                New-Item -Path $t.Path -Force | Out-Null
                Set-ItemProperty -LiteralPath $t.Path -Name "(Default)" -Value $t.Manifest
            }
        }
}

if (-not [string]::IsNullOrWhiteSpace($ResolvedSubtitlesDir)) {
    Invoke-Step `
        -Description "Copy Italian subtitle lexicon metadata (and offline it_en_lexicon.sqlite when present) to `"$DstSubtitlesDir`"" `
        -DisplayCommands @(
            "New-Item -ItemType Directory -Force -Path `"$DstSubtitlesDir`"",
            "Copy-Item -Force `"$ResolvedSubtitlesDir\lexicon_manifest.json`", `"README.md`", `"it_en_lexicon.sqlite`" (when present) -> `"$DstSubtitlesDir`""
        ) `
        -Action {
            New-Item -ItemType Directory -Force -Path $DstSubtitlesDir | Out-Null
            foreach ($sf in @("lexicon_manifest.json", "README.md", "it_en_lexicon.sqlite")) {
                $srcSf = Join-Path $ResolvedSubtitlesDir $sf
                if (Test-Path -LiteralPath $srcSf) {
                    Copy-Item -Force -LiteralPath $srcSf -Destination (Join-Path $DstSubtitlesDir $sf)
                }
            }
        }
    if (-not (Test-Path -LiteralPath (Join-Path $ResolvedSubtitlesDir "it_en_lexicon.sqlite"))) {
        Write-Warning "it_en_lexicon.sqlite not found: Italian subtitles can only translate about 200 common words. Run 'python scripts\build_it_en_lexicon.py' and install again."
    }
}

if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesDir)) {
    Invoke-Step `
        -Description "Copy portable challenges metadata (and pre-rendered audio\ / stt_models\ / artworks\ when present) to `"$DstChallengesDir`"" `
        -DisplayCommands @(
            "New-Item -ItemType Directory -Force -Path `"$DstChallengesDir`"",
            "Copy-Item -Force `"$ResolvedChallengesDir\challenges.json`", `"quote_explanations.json`", `"audio_manifest.json`", `"stt_manifest.json`", `"artworks_manifest.json`", `"README.md`" -Destination `"$DstChallengesDir`"",
            $(if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesAudioDir)) { "Copy-Item -Force `"$ResolvedChallengesAudioDir\*.ogg`" -Destination `"$DstChallengesAudioDir`"" } else { "# challenges\audio\ not present; skipping audio copy" }),
            $(if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesSttDir)) { "Copy-Item -Recurse -Force `"$ResolvedChallengesSttDir\*`" -Destination `"$DstChallengesSttDir`"" } else { "# challenges\stt_models\ not present; skipping STT copy" }),
            $(if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesArtworksDir)) { "Copy-Item -Force `"$ResolvedChallengesArtworksDir\*.webp`", `"*.png`" -Destination `"$DstChallengesArtworksDir`"" } else { "# challenges\artworks\ not present; skipping artwork copy" })
        ) `
        -Action {
            New-Item -ItemType Directory -Force -Path $DstChallengesDir | Out-Null
            foreach ($meta in @("challenges.json", "quote_explanations.json", "audio_manifest.json", "stt_manifest.json", "artworks_manifest.json", "README.md")) {
                $srcMeta = Join-Path $ResolvedChallengesDir $meta
                if (Test-Path -LiteralPath $srcMeta) {
                    Copy-Item -Force -LiteralPath $srcMeta -Destination (Join-Path $DstChallengesDir $meta)
                }
            }
            if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesAudioDir)) {
                New-Item -ItemType Directory -Force -Path $DstChallengesAudioDir | Out-Null
                Get-ChildItem -LiteralPath $ResolvedChallengesAudioDir -File | Where-Object { $_.Extension -in ".ogg", ".opus" } | ForEach-Object {
                    Copy-Item -Force -LiteralPath $_.FullName -Destination (Join-Path $DstChallengesAudioDir $_.Name)
                }
            }
            if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesSttDir)) {
                New-Item -ItemType Directory -Force -Path $DstChallengesSttDir | Out-Null
                Copy-Item -Recurse -Force -Path (Join-Path $ResolvedChallengesSttDir "*") -Destination $DstChallengesSttDir
            }
            if (-not [string]::IsNullOrWhiteSpace($ResolvedChallengesArtworksDir)) {
                New-Item -ItemType Directory -Force -Path $DstChallengesArtworksDir | Out-Null
                Get-ChildItem -LiteralPath $ResolvedChallengesArtworksDir -File | Where-Object { $_.Extension -in ".webp", ".png" } | ForEach-Object {
                    Copy-Item -Force -LiteralPath $_.FullName -Destination (Join-Path $DstChallengesArtworksDir $_.Name)
                }
            }
        }
}

if (-not $DisableYoutubeGuard) {
    if (-not [string]::IsNullOrWhiteSpace($ResolvedBundleDir)) {
        Invoke-Step `
            -Description "Copy CatGuard AI model bundle to `"$DstBundleDir`"" `
            -DisplayCommands @(
                "New-Item -ItemType Directory -Force -Path `"$DstBundleDir`"",
                "Copy-Item -Force `"$ResolvedBundleDir\*`" -Destination `"$DstBundleDir`""
            ) `
            -Action {
                New-Item -ItemType Directory -Force -Path $DstBundleDir | Out-Null
                foreach ($name in @("bundle.json", "rules.toml", "tokenizer.json", "thumbnail_cnn.onnx", "text_encoder.onnx")) {
                    $srcFile = Join-Path $ResolvedBundleDir $name
                    if (Test-Path -LiteralPath $srcFile) {
                        Copy-Item -Force -LiteralPath $srcFile -Destination (Join-Path $DstBundleDir $name)
                    }
                }
                foreach ($pair in @("es_en", "it_en")) {
                    $srcPairDir = Join-Path $ResolvedBundleDir "translation\$pair"
                    if (Test-Path -LiteralPath $srcPairDir) {
                        $dstPairDir = Join-Path $DstBundleDir "translation\$pair"
                        New-Item -ItemType Directory -Force -Path $dstPairDir | Out-Null
                        foreach ($tf in @("encoder_model.onnx", "decoder_model.onnx", "decoder_with_past_model.onnx", "opus_config.json", "source_unigram.json", "target_vocab.json")) {
                            $srcTf = Join-Path $srcPairDir $tf
                            if (Test-Path -LiteralPath $srcTf) {
                                Copy-Item -Force -LiteralPath $srcTf -Destination (Join-Path $dstPairDir $tf)
                            }
                        }
                    }
                }
            }
    } else {
        Write-Warning "CatGuard bundle.json not found. Place bundle files (including .onnx models) in `"$DstBundleDir`" or pass -BundleSourceDir."
    }

    if (-not [string]::IsNullOrWhiteSpace($ResolvedOnnxDll)) {
        if ($ResolvedOnnxDll -ne $DstOnnxDll) {
            Invoke-Step `
                -Description "Copy full Microsoft onnxruntime.dll (IR 10+ compatible) beside guard-service.exe" `
                -DisplayCommands @("Copy-Item -Force `"$ResolvedOnnxDll`" -Destination `"$DstOnnxDll`"") `
                -Action {
                    Copy-Item -Force -LiteralPath $ResolvedOnnxDll -Destination $DstOnnxDll
                }
        }
    } else {
        Invoke-Step `
            -Description "Download official full Microsoft onnxruntime.dll v$OrtVersion (SHA-256 verified)" `
            -DisplayCommands @(
                "Invoke-WebRequest -Uri `"$OrtZipUrl`" -OutFile `"%TEMP%\onnxruntime-win-x64-$OrtVersion.zip`"",
                "Verify SHA-256 == $OrtZipSha256",
                "Extract onnxruntime-win-x64-$OrtVersion\lib\onnxruntime.dll -> `"$DstOnnxDll`""
            ) `
            -Action {
                $tmpDir = Join-Path $env:TEMP "desktop-guardian-ort-$OrtVersion"
                $zipPath = Join-Path $tmpDir "onnxruntime-win-x64-$OrtVersion.zip"
                $extractDir = Join-Path $tmpDir "extract"
                if (Test-Path -LiteralPath $tmpDir) { Remove-Item -Recurse -Force -LiteralPath $tmpDir }
                New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
                try {
                    Invoke-WebRequest -Uri $OrtZipUrl -OutFile $zipPath -UseBasicParsing
                    $actualHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zipPath).Hash.ToLowerInvariant()
                    if ($actualHash -ne $OrtZipSha256) {
                        throw "onnxruntime.dll SHA-256 mismatch! Expected $OrtZipSha256, got $actualHash."
                    }
                    Expand-Archive -LiteralPath $zipPath -DestinationPath $extractDir -Force
                    $srcDll = Join-Path $extractDir "onnxruntime-win-x64-$OrtVersion\lib\onnxruntime.dll"
                    if (-not (Test-Path -LiteralPath $srcDll)) {
                        throw "Extracted onnxruntime.dll not found at `"$srcDll`""
                    }
                    Copy-Item -Force -LiteralPath $srcDll -Destination $DstOnnxDll
                } finally {
                    if (Test-Path -LiteralPath $tmpDir) {
                        Remove-Item -Recurse -Force -LiteralPath $tmpDir -ErrorAction SilentlyContinue
                    }
                }
            }
    }
}

Invoke-Step `
    -Description "Generate random 256-bit HMAC key if missing (never hardcoded or committed)" `
    -DisplayCommands @("If (-not (Test-Path `"$KeyPath`")) { write random 64-char hex key to `"$KeyPath`" }") `
    -Action {
        if (-not (Test-Path -LiteralPath $KeyPath)) {
            $hexKey = New-RandomHexKey -ByteCount 32
            [System.IO.File]::WriteAllText($KeyPath, "$hexKey`n", [System.Text.Encoding]::ASCII)
            Write-Host "         Generated new key at `"$KeyPath`""
        } else {
            Write-Host "         Keeping existing key at `"$KeyPath`""
        }
    }

# PowerShell 5.1 passes embedded quotes accurately to sc.exe via escaped \" inside the argument string.
$ScServiceBinArg = $ServiceBinPath.Replace('"', '\"')
$ScWatchdogBinArg = $WatchdogBinPath.Replace('"', '\"')

Invoke-Step `
    -Description "Register main Windows Service ($ServiceName)" `
    -DisplayCommands @("sc.exe create `"$ServiceName`" binPath= `"$ScServiceBinArg`" start= auto DisplayName= `"$ServiceDisplayName`"") `
    -Action {
        & sc.exe query $ServiceName *> $null
        if ($LASTEXITCODE -eq 0) {
            Invoke-Sc -Arguments @("config", $ServiceName, "binPath=", $ScServiceBinArg, "start=", "auto", "DisplayName=", $ServiceDisplayName)
        } else {
            Invoke-Sc -Arguments @("create", $ServiceName, "binPath=", $ScServiceBinArg, "start=", "auto", "DisplayName=", $ServiceDisplayName)
        }
    }

Invoke-Step `
    -Description "Set description for $ServiceName" `
    -DisplayCommands @("sc.exe description `"$ServiceName`" `"Desktop Guardian website, DoH policy, and Steam watcher service.`"") `
    -Action {
        Invoke-Sc -Arguments @("description", $ServiceName, "Desktop Guardian website, DoH policy, and Steam watcher service.")
    }

Invoke-Step `
    -Description "Configure SCM failure recovery for $ServiceName" `
    -DisplayCommands @(
        "sc.exe failure `"$ServiceName`" reset= 86400 actions= restart/5000/restart/10000/restart/30000",
        "sc.exe failureflag `"$ServiceName`" 1"
    ) `
    -Action {
        Invoke-Sc -Arguments @("failure", $ServiceName, "reset=", "86400", "actions=", "restart/5000/restart/10000/restart/30000")
        Invoke-Sc -Arguments @("failureflag", $ServiceName, "1")
    }

Invoke-Step `
    -Description "Register companion watchdog Windows Service ($WatchdogName)" `
    -DisplayCommands @("sc.exe create `"$WatchdogName`" binPath= `"$ScWatchdogBinArg`" start= auto DisplayName= `"$WatchdogDisplayName`"") `
    -Action {
        & sc.exe query $WatchdogName *> $null
        if ($LASTEXITCODE -eq 0) {
            Invoke-Sc -Arguments @("config", $WatchdogName, "binPath=", $ScWatchdogBinArg, "start=", "auto", "DisplayName=", $WatchdogDisplayName)
        } else {
            Invoke-Sc -Arguments @("create", $WatchdogName, "binPath=", $ScWatchdogBinArg, "start=", "auto", "DisplayName=", $WatchdogDisplayName)
        }
    }

Invoke-Step `
    -Description "Set description for $WatchdogName" `
    -DisplayCommands @("sc.exe description `"$WatchdogName`" `"Monitors Desktop Guardian Service and restarts it unless an HMAC-signed stand-down state is active.`"") `
    -Action {
        Invoke-Sc -Arguments @("description", $WatchdogName, "Monitors Desktop Guardian Service and restarts it unless an HMAC-signed stand-down state is active.")
    }

Invoke-Step `
    -Description "Configure SCM failure recovery for $WatchdogName" `
    -DisplayCommands @(
        "sc.exe failure `"$WatchdogName`" reset= 86400 actions= restart/5000/restart/10000/restart/30000",
        "sc.exe failureflag `"$WatchdogName`" 1"
    ) `
    -Action {
        Invoke-Sc -Arguments @("failure", $WatchdogName, "reset=", "86400", "actions=", "restart/5000/restart/10000/restart/30000")
        Invoke-Sc -Arguments @("failureflag", $WatchdogName, "1")
    }

Invoke-Step `
    -Description "Register guard-tray.exe autostart under HKLM Run (length=$($TrayRunCommand.Length) < 260)" `
    -DisplayCommands @("Set-ItemProperty -Path `"$TrayRunKeyPath`" -Name `"$TrayRunValueName`" -Value `"$TrayRunCommand`"") `
    -Action {
        Set-ItemProperty -Path $TrayRunKeyPath -Name $TrayRunValueName -Value $TrayRunCommand
    }

if ($EnableSafeDns) {
    $dnsCfg = $SafeDnsServers[$SafeDnsProfile]
    $allDns = @($dnsCfg.IPv4 + $dnsCfg.IPv6)
    Invoke-Step `
        -Description "Configure active non-virtual network adapters to use $($dnsCfg.Label)" `
        -DisplayCommands @(
            "Get-NetAdapter | Where-Object { `$_.Status -eq 'Up' -and -not `$_.Virtual } | ForEach-Object { Set-DnsClientServerAddress -InterfaceIndex `$_.ifIndex -ServerAddresses @('$($allDns -join "','")') }",
            "ipconfig /flushdns"
        ) `
        -Action {
            $adapters = Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and -not $_.Virtual }
            foreach ($ad in $adapters) {
                Write-Host "         Setting DNS on adapter '$($ad.Name)' (ifIndex=$($ad.ifIndex))"
                Set-DnsClientServerAddress -InterfaceIndex $ad.ifIndex -ServerAddresses $allDns
            }
            & ipconfig /flushdns | Out-Null
        }
}

if ($EnableSafeSearch -and $EffectiveYouTubeRestrict -eq 0) {
    $YtPaths = @(
        "HKLM:\SOFTWARE\Policies\Google\Chrome",
        "HKLM:\SOFTWARE\Policies\Microsoft\Edge",
        "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave",
        "HKLM:\SOFTWARE\Policies\Vivaldi"
    )
    Invoke-Step `
        -Description "Remove leftover ForceYouTubeRestrict values from Chromium policies (YouTube Restricted Mode is OFF)" `
        -DisplayCommands @("Remove-ItemProperty -Name 'ForceYouTubeRestrict' for Chrome, Edge, Brave, Vivaldi") `
        -Action {
            foreach ($p in $YtPaths) {
                if (Test-Path -LiteralPath $p) {
                    Remove-ItemProperty -LiteralPath $p -Name "ForceYouTubeRestrict" -ErrorAction SilentlyContinue
                }
            }
        }
}

if ($BlockTorPorts) {
    $TorRules = @(
        @{ Name = "DesktopGuardian-BlockTor-9001"; Port = 9001; Display = "Desktop Guardian Block Tor ORPort (TCP 9001)" },
        @{ Name = "DesktopGuardian-BlockTor-9030"; Port = 9030; Display = "Desktop Guardian Block Tor DirPort (TCP 9030)" }
    )
    Invoke-Step `
        -Description "Create outbound Windows Firewall block rules for Tor ports (TCP 9001, 9030)" `
        -DisplayCommands @(
            "Remove-NetFirewallRule -Name 'DesktopGuardian-BlockTor-9001' -ErrorAction SilentlyContinue",
            "New-NetFirewallRule -Name 'DesktopGuardian-BlockTor-9001' -DisplayName 'Desktop Guardian Block Tor ORPort (TCP 9001)' -Direction Outbound -Protocol TCP -RemotePort 9001 -Action Block -Profile Any",
            "Remove-NetFirewallRule -Name 'DesktopGuardian-BlockTor-9030' -ErrorAction SilentlyContinue",
            "New-NetFirewallRule -Name 'DesktopGuardian-BlockTor-9030' -DisplayName 'Desktop Guardian Block Tor DirPort (TCP 9030)' -Direction Outbound -Protocol TCP -RemotePort 9030 -Action Block -Profile Any"
        ) `
        -Action {
            foreach ($rule in $TorRules) {
                Remove-NetFirewallRule -Name $rule.Name -ErrorAction SilentlyContinue
                New-NetFirewallRule -Name $rule.Name -DisplayName $rule.Display -Direction Outbound -Protocol TCP -RemotePort $rule.Port -Action Block -Profile Any | Out-Null
            }
        }
}

if ($Start) {
    Invoke-Step `
        -Description "Start $ServiceName then $WatchdogName" `
        -DisplayCommands @(
            "sc.exe start `"$ServiceName`"",
            "sc.exe start `"$WatchdogName`""
        ) `
        -Action {
            Invoke-Sc -Arguments @("start", $ServiceName)
            Invoke-Sc -Arguments @("start", $WatchdogName)
        }
}

if ($LaunchTray) {
    Invoke-Step `
        -Description "Launch guard-tray.exe so the taskbar icon appears immediately" `
        -DisplayCommands @("Start-Process -FilePath `"$DstTray`"") `
        -Action {
            if (Test-Path -LiteralPath $DstTray) {
                Start-Process -FilePath $DstTray
            }
        }
}

if ($Harden) {
    # Hardening is applied LAST (after binaries are copied, key is created, and
    # services are registered/started) so setup itself never fights locked ACLs.
    Invoke-Step `
        -Description "Write .hardened marker inside DataDir" `
        -DisplayCommands @("Set-Content -Path `"$HardenedMarkerPath`" -Value `"hardened=true`"") `
        -Action {
            [System.IO.File]::WriteAllText($HardenedMarkerPath, "hardened=true`n", [System.Text.Encoding]::ASCII)
        }

    Invoke-Step `
        -Description "Harden InstallDir ACLs (SYSTEM=F, Admins=RX, Users=RX)" `
        -DisplayCommands @(
            "icacls.exe `"$InstallDir`" /inheritance:r /grant:r `"${SidSystem}:(OI)(CI)F`" `"${SidAdmins}:(OI)(CI)RX`" `"${SidUsers}:(OI)(CI)RX`"",
            "icacls.exe `"$InstallDir\*`" /reset /T /C"
        ) `
        -Action {
            Invoke-Icacls -Arguments @($InstallDir, "/inheritance:r", "/grant:r", "${SidSystem}:(OI)(CI)F", "${SidAdmins}:(OI)(CI)RX", "${SidUsers}:(OI)(CI)RX")
            Invoke-Icacls -Arguments @((Join-Path $InstallDir "*"), "/reset", "/T", "/C")
        }

    Invoke-Step `
        -Description "Harden DataDir ACLs (SYSTEM=F, Admins=R, no Users access)" `
        -DisplayCommands @(
            "icacls.exe `"$DataDir`" /inheritance:r /grant:r `"${SidSystem}:(OI)(CI)F`" `"${SidAdmins}:(OI)(CI)R`"",
            "icacls.exe `"$DataDir\*`" /reset /T /C"
        ) `
        -Action {
            Invoke-Icacls -Arguments @($DataDir, "/inheritance:r", "/grant:r", "${SidSystem}:(OI)(CI)F", "${SidAdmins}:(OI)(CI)R")
            Invoke-Icacls -Arguments @((Join-Path $DataDir "*"), "/reset", "/T", "/C")
        }

    Invoke-Step `
        -Description "Harden $ServiceName DACL (block casual stop/delete/config by Admins)" `
        -DisplayCommands @("sc.exe sdset `"$ServiceName`" `"$HardenedServiceSddl`"") `
        -Action {
            Invoke-Sc -Arguments @("sdset", $ServiceName, $HardenedServiceSddl)
        }

    Invoke-Step `
        -Description "Harden $WatchdogName DACL (block casual stop/delete/config by Admins)" `
        -DisplayCommands @("sc.exe sdset `"$WatchdogName`" `"$HardenedServiceSddl`"") `
        -Action {
            Invoke-Sc -Arguments @("sdset", $WatchdogName, $HardenedServiceSddl)
        }
}

Write-Host ""
if ($DryRun) {
    Write-Host "Dry-run complete. No files, keys, registry keys, DNS settings, ACLs, DACLs, or services were modified."
} elseif ($Start) {
    Write-Host "Installation complete. Services have been started."
} else {
    Write-Host "Installation complete. Start services with: sc.exe start `"$ServiceName`"; sc.exe start `"$WatchdogName`""
}
