<#
.SYNOPSIS
    Installs Desktop Guardian Windows services (guard-service + guard-watchdog).

.DESCRIPTION
    Phase 3 installer supporting -DryRun and proper quoting for paths containing
    spaces. Generates a fresh random 256-bit HMAC key (guard.key) if missing,
    registers both Windows Services, and configures SCM failure recovery
    (sc.exe failure + failureflag).

    Note: Restrictive ACLs (icacls) and service DACL hardening (sc.exe sdset)
    are intentionally deferred to Phase 4 (-Harden is not executed in Phase 3).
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
    [switch]$DryRun,
    [switch]$Harden
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ($Harden) {
    throw "Opt-in hardening (-Harden: icacls / sc.exe sdset) is deferred to Phase 4 and is not implemented in Phase 3."
}

$ServiceName = "DesktopGuardianService"
$ServiceDisplayName = "Desktop Guardian Service"
$WatchdogName = "DesktopGuardianWatchdog"
$WatchdogDisplayName = "Desktop Guardian Watchdog"

$RepoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($SourceDir)) {
    $ReleaseDir = Join-Path $RepoRoot "target\release"
    $DebugDir = Join-Path $RepoRoot "target\debug"
    if (Test-Path (Join-Path $ReleaseDir "guard-service.exe")) {
        $SourceDir = $ReleaseDir
    } else {
        $SourceDir = $DebugDir
    }
}

$SrcService = Join-Path $SourceDir "guard-service.exe"
$SrcWatchdog = Join-Path $SourceDir "guard-watchdog.exe"
$SrcClient = Join-Path $SourceDir "guard-client.exe"

$DstService = Join-Path $InstallDir "guard-service.exe"
$DstWatchdog = Join-Path $InstallDir "guard-watchdog.exe"
$DstClient = Join-Path $InstallDir "guard-client.exe"
$KeyPath = Join-Path $DataDir "guard.key"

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
    param(
        [string[]]$Arguments
    )
    & sc.exe @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "sc.exe failed (exit $LASTEXITCODE): sc.exe $($Arguments -join ' ')"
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
        if (-not (Test-Path $bin)) {
            throw "Missing built binary: `"$bin`". Build first with 'cargo build --workspace' (or '--release')."
        }
    }
}

Write-Host "Desktop Guardian Installer (Phase 3)"
Write-Host "  Mode:         $(if ($DryRun) { 'DRY-RUN (no system changes)' } else { 'LIVE' })"
Write-Host "  Source dir:   `"$SourceDir`""
Write-Host "  Install dir:  `"$InstallDir`""
Write-Host "  Data dir:     `"$DataDir`""
Write-Host "  Enforce mode: $Enforce"
Write-Host "  Hardening:    DISABLED (Phase 4 opt-in only)"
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

Write-Host ""
if ($DryRun) {
    Write-Host "Dry-run complete. No files, keys, registry keys, or services were modified."
} else {
    Write-Host "Installation complete. Start services with: sc.exe start `"$ServiceName`"; sc.exe start `"$WatchdogName`""
}
