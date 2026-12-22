<#
.SYNOPSIS
    Installs Desktop Guardian Windows services (guard-service + guard-watchdog).

.DESCRIPTION
    Supports -DryRun and properly quotes all paths containing spaces.
    Prefers release binaries from target\release when all three executables
    are present, falling back to target\debug for local testing (or use
    -SourceDir to override explicitly).

    Generates a fresh random 256-bit HMAC key (guard.key) if missing, registers
    both Windows Services, and configures SCM failure recovery (sc.exe failure
    + failureflag).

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
    [switch]$Harden,
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ServiceName = "DesktopGuardianService"
$ServiceDisplayName = "Desktop Guardian Service"
$WatchdogName = "DesktopGuardianWatchdog"
$WatchdogDisplayName = "Desktop Guardian Watchdog"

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

$RepoRoot = Split-Path -Parent $PSScriptRoot
$RequiredBins = @("guard-service.exe", "guard-watchdog.exe", "guard-client.exe")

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
    $ReleaseDir = Join-Path $RepoRoot "target\release"
    $DebugDir = Join-Path $RepoRoot "target\debug"
    if (Test-AllBinsPresent -Dir $ReleaseDir) {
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

$DstService = Join-Path $InstallDir "guard-service.exe"
$DstWatchdog = Join-Path $InstallDir "guard-watchdog.exe"
$DstClient = Join-Path $InstallDir "guard-client.exe"
$KeyPath = Join-Path $DataDir "guard.key"
$HardenedMarkerPath = Join-Path $DataDir ".hardened"

$ServiceArgs = "--service --data-dir `"$DataDir`" --check-interval $CheckIntervalSecs --steam-interval $SteamIntervalSecs"
if ($Enforce) {
    $ServiceArgs = "$ServiceArgs --enforce"
}
$ServiceBinPath = "`"$DstService`" $ServiceArgs"

$WatchdogArgs = "--service --data-dir `"$DataDir`" --target-service `"$ServiceName`" --interval $WatchdogIntervalSecs"
$WatchdogBinPath = "`"$DstWatchdog`" $WatchdogArgs"

function Invoke-Step {
    param(
        [string]$Description,
        [string]$DisplayCommand,
        [scriptblock]$Action
    )
    if ($DryRun) {
        Write-Host "[DryRun] $Description"
        if (-not [string]::IsNullOrWhiteSpace($DisplayCommand)) {
            Write-Host "         $DisplayCommand"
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
    foreach ($bin in @($SrcService, $SrcWatchdog, $SrcClient)) {
        if (-not (Test-Path -LiteralPath $bin)) {
            throw "Missing built binary: `"$bin`". Build first with 'cargo build --release --workspace' (or '--workspace')."
        }
    }
}

Write-Host "Desktop Guardian Installer (Phase 4)"
Write-Host "  Mode:         $(if ($DryRun) { 'DRY-RUN (no system changes)' } else { 'LIVE' })"
Write-Host "  Source dir:   `"$SourceDir`" [$SourceKind]"
Write-Host "  Install dir:  `"$InstallDir`""
Write-Host "  Data dir:     `"$DataDir`""
Write-Host "  Enforce mode: $Enforce"
Write-Host "  Hardening:    $(if ($Harden) { 'ENABLED (opt-in -Harden)' } else { 'DISABLED (pass -Harden to enable)' })"
Write-Host ""

Invoke-Step `
    -Description "Ensure install directory exists" `
    -DisplayCommand "New-Item -ItemType Directory -Force -Path `"$InstallDir`"" `
    -Action { New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null }

Invoke-Step `
    -Description "Ensure data directory exists" `
    -DisplayCommand "New-Item -ItemType Directory -Force -Path `"$DataDir`"" `
    -Action { New-Item -ItemType Directory -Force -Path $DataDir | Out-Null }

Invoke-Step `
    -Description "Copy binaries to install directory" `
    -DisplayCommand "Copy-Item -Force `"$SrcService`", `"$SrcWatchdog`", `"$SrcClient`" -Destination `"$InstallDir`"" `
    -Action {
        Copy-Item -Force -LiteralPath $SrcService -Destination $DstService
        Copy-Item -Force -LiteralPath $SrcWatchdog -Destination $DstWatchdog
        Copy-Item -Force -LiteralPath $SrcClient -Destination $DstClient
    }

Invoke-Step `
    -Description "Generate random 256-bit HMAC key if missing (never hardcoded or committed)" `
    -DisplayCommand "If (-not (Test-Path `"$KeyPath`")) { write random 64-char hex key to `"$KeyPath`" }" `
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

$ServiceCreateDisplay = "sc.exe create `"$ServiceName`" binPath= `"$ScServiceBinArg`" start= auto DisplayName= `"$ServiceDisplayName`""
$WatchdogCreateDisplay = "sc.exe create `"$WatchdogName`" binPath= `"$ScWatchdogBinArg`" start= auto DisplayName= `"$WatchdogDisplayName`""

Invoke-Step `
    -Description "Register main Windows Service ($ServiceName)" `
    -DisplayCommand $ServiceCreateDisplay `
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
    -DisplayCommand "sc.exe description `"$ServiceName`" `"Desktop Guardian website, DoH policy, and Steam watcher service.`"" `
    -Action {
        Invoke-Sc -Arguments @("description", $ServiceName, "Desktop Guardian website, DoH policy, and Steam watcher service.")
    }

Invoke-Step `
    -Description "Configure SCM failure recovery for $ServiceName" `
    -DisplayCommand "sc.exe failure `"$ServiceName`" reset= 86400 actions= restart/5000/restart/10000/restart/30000 && sc.exe failureflag `"$ServiceName`" 1" `
    -Action {
        Invoke-Sc -Arguments @("failure", $ServiceName, "reset=", "86400", "actions=", "restart/5000/restart/10000/restart/30000")
        Invoke-Sc -Arguments @("failureflag", $ServiceName, "1")
    }

Invoke-Step `
    -Description "Register companion watchdog Windows Service ($WatchdogName)" `
    -DisplayCommand $WatchdogCreateDisplay `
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
    -DisplayCommand "sc.exe description `"$WatchdogName`" `"Monitors Desktop Guardian Service and restarts it unless an HMAC-signed stand-down state is active.`"" `
    -Action {
        Invoke-Sc -Arguments @("description", $WatchdogName, "Monitors Desktop Guardian Service and restarts it unless an HMAC-signed stand-down state is active.")
    }

Invoke-Step `
    -Description "Configure SCM failure recovery for $WatchdogName" `
    -DisplayCommand "sc.exe failure `"$WatchdogName`" reset= 86400 actions= restart/5000/restart/10000/restart/30000 && sc.exe failureflag `"$WatchdogName`" 1" `
    -Action {
        Invoke-Sc -Arguments @("failure", $WatchdogName, "reset=", "86400", "actions=", "restart/5000/restart/10000/restart/30000")
        Invoke-Sc -Arguments @("failureflag", $WatchdogName, "1")
    }

if ($Start) {
    Invoke-Step `
        -Description "Start $ServiceName then $WatchdogName" `
        -DisplayCommand "sc.exe start `"$ServiceName`"; sc.exe start `"$WatchdogName`"" `
        -Action {
            Invoke-Sc -Arguments @("start", $ServiceName)
            Invoke-Sc -Arguments @("start", $WatchdogName)
        }
}

if ($Harden) {
    # Hardening is applied LAST (after binaries are copied, key is created, and
    # services are registered/started) so setup itself never fights locked ACLs.
    Invoke-Step `
        -Description "Write .hardened marker inside DataDir" `
        -DisplayCommand "Set-Content -Path `"$HardenedMarkerPath`" -Value `"hardened=true`"" `
        -Action {
            [System.IO.File]::WriteAllText($HardenedMarkerPath, "hardened=true`n", [System.Text.Encoding]::ASCII)
        }

    Invoke-Step `
        -Description "Harden InstallDir ACLs (SYSTEM=F, Admins=RX, Users=RX)" `
        -DisplayCommand "icacls.exe `"$InstallDir`" /inheritance:r /grant:r `"${SidSystem}:(OI)(CI)F`" `"${SidAdmins}:(OI)(CI)RX`" `"${SidUsers}:(OI)(CI)RX`" && icacls.exe `"$InstallDir\*`" /reset /T /C" `
        -Action {
            Invoke-Icacls -Arguments @($InstallDir, "/inheritance:r", "/grant:r", "${SidSystem}:(OI)(CI)F", "${SidAdmins}:(OI)(CI)RX", "${SidUsers}:(OI)(CI)RX")
            Invoke-Icacls -Arguments @((Join-Path $InstallDir "*"), "/reset", "/T", "/C")
        }

    Invoke-Step `
        -Description "Harden DataDir ACLs (SYSTEM=F, Admins=R, no Users access)" `
        -DisplayCommand "icacls.exe `"$DataDir`" /inheritance:r /grant:r `"${SidSystem}:(OI)(CI)F`" `"${SidAdmins}:(OI)(CI)R`" && icacls.exe `"$DataDir\*`" /reset /T /C" `
        -Action {
            Invoke-Icacls -Arguments @($DataDir, "/inheritance:r", "/grant:r", "${SidSystem}:(OI)(CI)F", "${SidAdmins}:(OI)(CI)R")
            Invoke-Icacls -Arguments @((Join-Path $DataDir "*"), "/reset", "/T", "/C")
        }

    Invoke-Step `
        -Description "Harden $ServiceName DACL (block casual stop/delete/config by Admins)" `
        -DisplayCommand "sc.exe sdset `"$ServiceName`" `"$HardenedServiceSddl`"" `
        -Action {
            Invoke-Sc -Arguments @("sdset", $ServiceName, $HardenedServiceSddl)
        }

    Invoke-Step `
        -Description "Harden $WatchdogName DACL (block casual stop/delete/config by Admins)" `
        -DisplayCommand "sc.exe sdset `"$WatchdogName`" `"$HardenedServiceSddl`"" `
        -Action {
            Invoke-Sc -Arguments @("sdset", $WatchdogName, $HardenedServiceSddl)
        }
}

Write-Host ""
if ($DryRun) {
    Write-Host "Dry-run complete. No files, keys, registry keys, ACLs, DACLs, or services were modified."
} elseif ($Start) {
    Write-Host "Installation complete. Services have been started."
} else {
    Write-Host "Installation complete. Start services with: sc.exe start `"$ServiceName`"; sc.exe start `"$WatchdogName`""
}
