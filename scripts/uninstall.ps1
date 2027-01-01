<#
.SYNOPSIS
    Uninstalls Desktop Guardian Windows services and tray icon cleanly.

.DESCRIPTION
    Supports -DryRun and properly quotes all paths containing spaces.
    Verifies the HMAC-signed persisted stand-down.json (mode = "uninstall",
    unexpired) before tearing down services. If a .hardened marker exists in
    DataDir, a valid stand-down.json is strictly required (-SkipStandDownCheck
    is refused).

    Teardown order:
      1. Verify HMAC-signed stand-down.json
      2. Restore default service DACLs (sc.exe sdset) so hardened services can
         be stopped and deleted cleanly
      3. Stop DesktopGuardianWatchdog FIRST, then DesktopGuardianService
      4. Delete both services
      5. Stop running guard-tray.exe and remove HKLM Run autostart entry
      6. Restore standard ACLs on InstallDir and DataDir (resetting child ACLs
         with /reset /T /C before removing LocalSystem-owned files)
      7. Clean up stand-down.json and .hardened marker
      8. Remove InstallDir (unless -KeepInstallDir is specified)
      9. Optionally strip managed hosts block, remove DoH/SafeSearch/TorDisabled
         policies, reset DNS adapters to automatic (-RemoveSafeDns), remove Tor
         firewall rules (-RemoveTorFirewallRules), and delete DataDir (-RemoveData)
#>
[CmdletBinding()]
param(
    [string]$InstallDir = "C:\Program Files\Desktop Guardian",
    [string]$DataDir = "C:\ProgramData\DesktopGuardian",
    [switch]$RemoveManagedHosts,
    [switch]$RemoveDoHPolicies,
    [switch]$RemoveSafeDns,
    [switch]$RemoveTorFirewallRules,
    [switch]$RemoveSteamDebugFile,
    [switch]$RemoveData,
    [switch]$KeepInstallDir,
    [switch]$SkipStandDownCheck,
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ServiceName = "DesktopGuardianService"
$WatchdogName = "DesktopGuardianWatchdog"
$TrayRunKeyPath = "HKLM:\Software\Microsoft\Windows\CurrentVersion\Run"
$TrayRunValueName = "DesktopGuardianTray"
$NativeHostName = "com.desktopguardian.subtitles"
$KeyPath = Join-Path $DataDir "guard.key"
$StandDownPath = Join-Path $DataDir "stand-down.json"
$HardenedMarkerPath = Join-Path $DataDir ".hardened"
$HostsPath = Join-Path $env:SystemRoot "System32\drivers\etc\hosts"
$ClientExe = Join-Path $InstallDir "guard-client.exe"
$ChallengesAudioDir = Join-Path $InstallDir "challenges\audio"
$ChallengesSttDir = Join-Path $InstallDir "challenges\stt_models"
$ChallengesArtworksDir = Join-Path $InstallDir "challenges\artworks"

$BeginMarker = "# BEGIN DESKTOP-GUARDIAN MANAGED BLOCK"
$EndMarker = "# END DESKTOP-GUARDIAN MANAGED BLOCK"

$SidSystem = "*S-1-5-18"
$SidAdmins = "*S-1-5-32-544"

# Standard default Windows service SDDL restoring full Admin control.
$DefaultServiceSddl = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)"

$IsHardened = Test-Path -LiteralPath $HardenedMarkerPath

function Test-ConstantTimeEqual {
    param([string]$Left, [string]$Right)
    $a = [System.Text.Encoding]::ASCII.GetBytes($Left.ToLowerInvariant())
    $b = [System.Text.Encoding]::ASCII.GetBytes($Right.ToLowerInvariant())
    if ($a.Length -ne $b.Length) {
        return $false
    }
    $diff = 0
    for ($i = 0; $i -lt $a.Length; $i++) {
        $diff = $diff -bor ($a[$i] -bxor $b[$i])
    }
    return ($diff -eq 0)
}

function ConvertFrom-HexString {
    param([string]$Hex)
    $clean = $Hex.Trim()
    if ($clean.Length % 2 -ne 0) {
        throw "Invalid hex string length."
    }
    $bytes = New-Object byte[] ($clean.Length / 2)
    for ($i = 0; $i -lt $bytes.Length; $i++) {
        $bytes[$i] = [Convert]::ToByte($clean.Substring($i * 2, 2), 16)
    }
    return $bytes
}

function Test-UninstallStandDown {
    if (-not (Test-Path -LiteralPath $StandDownPath)) {
        return @{ Valid = $false; Reason = "stand-down.json not found at `"$StandDownPath`"" }
    }
    if (-not (Test-Path -LiteralPath $KeyPath)) {
        return @{ Valid = $false; Reason = "guard.key not found at `"$KeyPath`"" }
    }

    try {
        $keyBytes = ConvertFrom-HexString -Hex ([System.IO.File]::ReadAllText($KeyPath))
        $envObj = [System.IO.File]::ReadAllText($StandDownPath) | ConvertFrom-Json
        $payloadBytes = [System.Text.Encoding]::UTF8.GetBytes([string]$envObj.payload_json)
        $hmac = New-Object System.Security.Cryptography.HMACSHA256 (,$keyBytes)
        try {
            $computed = ([System.BitConverter]::ToString($hmac.ComputeHash($payloadBytes))).Replace("-", "").ToLowerInvariant()
        } finally {
            $hmac.Dispose()
        }

        if (-not (Test-ConstantTimeEqual -Left $computed -Right ([string]$envObj.hmac))) {
            return @{ Valid = $false; Reason = "HMAC-SHA256 verification failed for `"$StandDownPath`"" }
        }

        $state = ([string]$envObj.payload_json) | ConvertFrom-Json
        if ($state.mode -ne "uninstall") {
            return @{ Valid = $false; Reason = "stand-down mode is '$($state.mode)', expected 'uninstall'" }
        }

        $nowUnix = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
        if ($nowUnix -lt [int64]$state.issued_at -or $nowUnix -ge [int64]$state.expires_at) {
            return @{ Valid = $false; Reason = "uninstall stand-down expired at $($state.expires_at) (now=$nowUnix)" }
        }

        return @{ Valid = $true; Reason = "verified (nonce=$($state.nonce), expires_at=$($state.expires_at))" }
    } catch {
        return @{ Valid = $false; Reason = "error verifying stand-down state: $($_.Exception.Message)" }
    }
}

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
        Write-Host "[Uninstall] $Description"
        & $Action
    }
}

function Assert-Administrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "Real uninstallation requires an elevated Administrator PowerShell. Re-run with -DryRun to preview safely."
    }
}

Write-Host "Desktop Guardian Uninstaller (Phase 9)"
Write-Host "  Mode:         $(if ($DryRun) { 'DRY-RUN (no system changes)' } else { 'LIVE' })"
Write-Host "  Install dir:  `"$InstallDir`" (remove=$(-not $KeepInstallDir))"
Write-Host "  Quote audio:  `"$ChallengesAudioDir`" (remove=$(Test-Path -LiteralPath $ChallengesAudioDir))"
Write-Host "  Offline STT:  `"$ChallengesSttDir`" (remove=$(Test-Path -LiteralPath $ChallengesSttDir))"
Write-Host "  Artworks:     `"$ChallengesArtworksDir`" (remove=$(Test-Path -LiteralPath $ChallengesArtworksDir))"
Write-Host "  Data dir:     `"$DataDir`" (remove=$RemoveData)"
Write-Host "  Hardened:     $IsHardened"
Write-Host "  Hosts file:   `"$HostsPath`" (cleanup=$RemoveManagedHosts)"
Write-Host "  DoH policies: cleanup=$RemoveDoHPolicies"
Write-Host "  Safe DNS:     reset=$RemoveSafeDns"
Write-Host "  Tor firewall: cleanup=$RemoveTorFirewallRules"
Write-Host "  Steam CEF:    remove_debug_file=$($RemoveSteamDebugFile -or $RemoveDoHPolicies)"
Write-Host ""

$sdStatus = Test-UninstallStandDown
if ($DryRun) {
    Write-Host "[DryRun] Verify HMAC-signed stand-down.json (`"$StandDownPath`")"
    Write-Host "         Current check: valid=$($sdStatus.Valid) ($($sdStatus.Reason))"
    if (-not $sdStatus.Valid) {
        Write-Host "         Generate one first with: `"$ClientExe`" uninstall-token"
    }
} else {
    Assert-Administrator
    if ($IsHardened -and $SkipStandDownCheck) {
        throw "Hardened installation detected (`"$HardenedMarkerPath`"): -SkipStandDownCheck is refused. Run `"$ClientExe`" uninstall-token first (or see README.md Emergency Recovery)."
    }
    if (-not $SkipStandDownCheck -and -not $sdStatus.Valid) {
        throw "Cannot uninstall: $($sdStatus.Reason). Run `"$ClientExe`" uninstall-token first."
    }
    if ($sdStatus.Valid) {
        Write-Host "[Uninstall] Stand-down verified: $($sdStatus.Reason)"
    } else {
        Write-Warning "Proceeding without verified stand-down (-SkipStandDownCheck): $($sdStatus.Reason)"
    }
}

# Restore default service DACLs first so hardened services can be stopped/deleted cleanly.
Invoke-Step `
    -Description "Restore default service DACLs ($WatchdogName, $ServiceName)" `
    -DisplayCommands @(
        "sc.exe sdset `"$WatchdogName`" `"$DefaultServiceSddl`"",
        "sc.exe sdset `"$ServiceName`" `"$DefaultServiceSddl`""
    ) `
    -Action {
        foreach ($svc in @($WatchdogName, $ServiceName)) {
            & sc.exe query $svc *> $null
            if ($LASTEXITCODE -eq 0) {
                & sc.exe sdset $svc $DefaultServiceSddl | Out-Null
            }
        }
    }

# Stop watchdog FIRST so it never restarts the main service during teardown.
Invoke-Step `
    -Description "Stop companion watchdog service ($WatchdogName)" `
    -DisplayCommands @("sc.exe stop `"$WatchdogName`"") `
    -Action {
        & sc.exe query $WatchdogName *> $null
        if ($LASTEXITCODE -eq 0) {
            & sc.exe stop $WatchdogName *> $null
            Start-Sleep -Seconds 2
        }
    }

Invoke-Step `
    -Description "Stop main service ($ServiceName)" `
    -DisplayCommands @("sc.exe stop `"$ServiceName`"") `
    -Action {
        & sc.exe query $ServiceName *> $null
        if ($LASTEXITCODE -eq 0) {
            & sc.exe stop $ServiceName *> $null
            Start-Sleep -Seconds 2
        }
    }

Invoke-Step `
    -Description "Delete Windows services ($WatchdogName, $ServiceName)" `
    -DisplayCommands @(
        "sc.exe delete `"$WatchdogName`"",
        "sc.exe delete `"$ServiceName`""
    ) `
    -Action {
        & sc.exe query $WatchdogName *> $null
        if ($LASTEXITCODE -eq 0) {
            & sc.exe delete $WatchdogName
        }
        & sc.exe query $ServiceName *> $null
        if ($LASTEXITCODE -eq 0) {
            & sc.exe delete $ServiceName
        }
    }

Invoke-Step `
    -Description "Stop running guard-gui.exe / guard-tray.exe / guard-ext-host.exe and remove HKLM Run autostart entry" `
    -DisplayCommands @(
        "Get-Process -Name 'guard-gui','guard-tray','guard-ext-host' -ErrorAction SilentlyContinue | Stop-Process -Force",
        "Remove-ItemProperty -Path `"$TrayRunKeyPath`" -Name `"$TrayRunValueName`" -ErrorAction SilentlyContinue"
    ) `
    -Action {
        Get-Process -Name "guard-gui", "guard-tray", "guard-ext-host" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 300
        Remove-ItemProperty -Path $TrayRunKeyPath -Name $TrayRunValueName -ErrorAction SilentlyContinue
    }

$NativeHostRegPaths = @(
    "HKLM:\SOFTWARE\Google\Chrome\NativeMessagingHosts\$NativeHostName",
    "HKLM:\SOFTWARE\Vivaldi\NativeMessagingHosts\$NativeHostName",
    "HKLM:\SOFTWARE\Microsoft\Edge\NativeMessagingHosts\$NativeHostName",
    "HKLM:\SOFTWARE\BraveSoftware\Brave-Browser\NativeMessagingHosts\$NativeHostName",
    "HKLM:\SOFTWARE\Mozilla\NativeMessagingHosts\$NativeHostName",
    "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$NativeHostName",
    "HKCU:\Software\Vivaldi\NativeMessagingHosts\$NativeHostName",
    "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\$NativeHostName",
    "HKCU:\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\$NativeHostName",
    "HKCU:\Software\Mozilla\NativeMessagingHosts\$NativeHostName"
)
$UserNativeDir = Join-Path $env:LOCALAPPDATA "DesktopGuardian\native-messaging"
Invoke-Step `
    -Description "Remove Desktop Guardian Native Messaging host registrations ($NativeHostName) without touching unrelated browser extensions" `
    -DisplayCommands @(
        "Remove-Item -Recurse -Force NativeMessagingHosts\$NativeHostName under HKLM and HKCU for Chrome, Vivaldi, Edge, Brave, Firefox",
        "Remove user-level native-messaging manifests under `"$UserNativeDir`" (if present)"
    ) `
    -Action {
        foreach ($rp in $NativeHostRegPaths) {
            if (Test-Path -LiteralPath $rp) {
                Remove-Item -Recurse -Force -LiteralPath $rp -ErrorAction SilentlyContinue
            }
        }
        if (Test-Path -LiteralPath $UserNativeDir) {
            Remove-Item -Recurse -Force -LiteralPath $UserNativeDir -ErrorAction SilentlyContinue
        }
    }

Invoke-Step `
    -Description "Restore standard ACLs and reset child ACLs on InstallDir and DataDir" `
    -DisplayCommands @(
        "icacls.exe `"$InstallDir`" /inheritance:e /grant:r `"${SidSystem}:(OI)(CI)F`" `"${SidAdmins}:(OI)(CI)F`"",
        "icacls.exe `"$InstallDir\*`" /reset /T /C",
        "icacls.exe `"$DataDir`" /inheritance:e /grant:r `"${SidSystem}:(OI)(CI)F`" `"${SidAdmins}:(OI)(CI)F`"",
        "icacls.exe `"$DataDir\*`" /reset /T /C"
    ) `
    -Action {
        foreach ($dir in @($InstallDir, $DataDir)) {
            if (Test-Path -LiteralPath $dir) {
                & icacls.exe $dir /inheritance:e /grant:r "${SidSystem}:(OI)(CI)F" "${SidAdmins}:(OI)(CI)F" | Out-Null
                & icacls.exe (Join-Path $dir "*") /reset /T /C | Out-Null
            }
        }
    }

Invoke-Step `
    -Description "Remove stale stand-down.json and .hardened marker" `
    -DisplayCommands @("Remove-Item -Force -LiteralPath `"$StandDownPath`", `"$HardenedMarkerPath`"") `
    -Action {
        foreach ($f in @($StandDownPath, $HardenedMarkerPath)) {
            if (Test-Path -LiteralPath $f) {
                Remove-Item -Force -LiteralPath $f
            }
        }
    }

if (-not $KeepInstallDir) {
    Invoke-Step `
        -Description "Remove pre-rendered quote audio directory (if present)" `
        -DisplayCommands @("If (Test-Path -LiteralPath `"$ChallengesAudioDir`") { Remove-Item -Recurse -Force -LiteralPath `"$ChallengesAudioDir`" }") `
        -Action {
            if (Test-Path -LiteralPath $ChallengesAudioDir) {
                Remove-Item -Recurse -Force -LiteralPath $ChallengesAudioDir
            }
        }

    Invoke-Step `
        -Description "Remove offline STT models directory (if present)" `
        -DisplayCommands @("If (Test-Path -LiteralPath `"$ChallengesSttDir`") { Remove-Item -Recurse -Force -LiteralPath `"$ChallengesSttDir`" }") `
        -Action {
            if (Test-Path -LiteralPath $ChallengesSttDir) {
                Remove-Item -Recurse -Force -LiteralPath $ChallengesSttDir
            }
        }

    Invoke-Step `
        -Description "Remove inspirational artworks directory (if present)" `
        -DisplayCommands @("If (Test-Path -LiteralPath `"$ChallengesArtworksDir`") { Remove-Item -Recurse -Force -LiteralPath `"$ChallengesArtworksDir`" }") `
        -Action {
            if (Test-Path -LiteralPath $ChallengesArtworksDir) {
                Remove-Item -Recurse -Force -LiteralPath $ChallengesArtworksDir
            }
        }

    Invoke-Step `
        -Description "Remove install directory" `
        -DisplayCommands @("Remove-Item -Recurse -Force -LiteralPath `"$InstallDir`"") `
        -Action {
            if (Test-Path -LiteralPath $InstallDir) {
                Remove-Item -Recurse -Force -LiteralPath $InstallDir
            }
        }
}

if ($RemoveManagedHosts) {
    Invoke-Step `
        -Description "Strip Desktop Guardian managed block from hosts and flush DNS" `
        -DisplayCommands @("Remove section [$BeginMarker .. $EndMarker] from `"$HostsPath`"", "ipconfig /flushdns") `
        -Action {
            if (Test-Path -LiteralPath $HostsPath) {
                $lines = [System.IO.File]::ReadAllLines($HostsPath)
                $kept = New-Object System.Collections.Generic.List[string]
                $inManaged = $false
                foreach ($line in $lines) {
                    $trim = $line.Trim()
                    if ($trim -eq $BeginMarker) { $inManaged = $true; continue }
                    if ($trim -eq $EndMarker) { $inManaged = $false; continue }
                    if (-not $inManaged) { [void]$kept.Add($line) }
                }
                $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
                [System.IO.File]::WriteAllLines($HostsPath, $kept.ToArray(), $utf8NoBom)
                & ipconfig /flushdns | Out-Null
            }
        }
}

if ($RemoveDoHPolicies) {
    $PolicyTargets = @(
        @{ Path = "HKLM:\SOFTWARE\Policies\Google\Chrome"; Name = "DnsOverHttpsMode" },
        @{ Path = "HKLM:\SOFTWARE\Policies\Google\Chrome"; Name = "ForceGoogleSafeSearch" },
        @{ Path = "HKLM:\SOFTWARE\Policies\Google\Chrome"; Name = "ForceYouTubeRestrict" },
        @{ Path = "HKLM:\SOFTWARE\Policies\Microsoft\Edge"; Name = "DnsOverHttpsMode" },
        @{ Path = "HKLM:\SOFTWARE\Policies\Microsoft\Edge"; Name = "ForceGoogleSafeSearch" },
        @{ Path = "HKLM:\SOFTWARE\Policies\Microsoft\Edge"; Name = "ForceYouTubeRestrict" },
        @{ Path = "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave"; Name = "DnsOverHttpsMode" },
        @{ Path = "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave"; Name = "TorDisabled" },
        @{ Path = "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave"; Name = "ForceGoogleSafeSearch" },
        @{ Path = "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave"; Name = "ForceYouTubeRestrict" },
        @{ Path = "HKLM:\SOFTWARE\Policies\Vivaldi"; Name = "DnsOverHttpsMode" },
        @{ Path = "HKLM:\SOFTWARE\Policies\Vivaldi"; Name = "ForceGoogleSafeSearch" },
        @{ Path = "HKLM:\SOFTWARE\Policies\Vivaldi"; Name = "ForceYouTubeRestrict" },
        @{ Path = "HKLM:\SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS"; Name = "Enabled" },
        @{ Path = "HKLM:\SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS"; Name = "Locked" }
    )
    Invoke-Step `
        -Description "Remove managed browser DoH, Brave TorDisabled, SafeSearch, and tracked URL-path policy values from HKLM" `
        -DisplayCommands @(
            "Remove-ItemProperty for Chrome, Edge, Brave (+TorDisabled), Vivaldi (DnsOverHttpsMode, ForceGoogleSafeSearch, ForceYouTubeRestrict) and Firefox (Enabled, Locked)",
            "Remove ONLY Desktop Guardian tracked entries from URLBlocklist / WebsiteFilter\Block using managed-url-policies.json (remove subkey only if empty afterward)"
        ) `
        -Action {
            foreach ($item in $PolicyTargets) {
                if (Test-Path -LiteralPath $item.Path) {
                    Remove-ItemProperty -LiteralPath $item.Path -Name $item.Name -ErrorAction SilentlyContinue
                }
            }
            $manifestPath = Join-Path $DataDir "managed-url-policies.json"
            if (Test-Path -LiteralPath $manifestPath) {
                try {
                    $manifest = [System.IO.File]::ReadAllText($manifestPath) | ConvertFrom-Json
                    if ($null -ne $manifest.entries) {
                        foreach ($prop in $manifest.entries.PSObject.Properties) {
                            $regPath = "HKLM:\$($prop.Name)"
                            if (Test-Path -LiteralPath $regPath) {
                                foreach ($valName in $prop.Value) {
                                    Remove-ItemProperty -LiteralPath $regPath -Name ([string]$valName) -ErrorAction SilentlyContinue
                                }
                                $remaining = Get-ItemProperty -LiteralPath $regPath -ErrorAction SilentlyContinue
                                $propCount = if ($null -ne $remaining) {
                                    ($remaining.PSObject.Properties | Where-Object { $_.Name -notlike 'PS*' }).Count
                                } else { 0 }
                                if ($propCount -eq 0) {
                                    Remove-Item -LiteralPath $regPath -ErrorAction SilentlyContinue
                                }
                            }
                        }
                    }
                    Remove-Item -Force -LiteralPath $manifestPath -ErrorAction SilentlyContinue
                } catch {
                    Write-Warning "Could not clean tracked URL-path policies from `"$manifestPath`": $($_.Exception.Message)"
                }
            }
        }
}

if ($RemoveSafeDns) {
    Invoke-Step `
        -Description "Reset active non-virtual network adapters back to automatic (DHCP) DNS" `
        -DisplayCommands @(
            "Get-NetAdapter | Where-Object { `$_.Status -eq 'Up' -and -not `$_.Virtual } | ForEach-Object { Set-DnsClientServerAddress -InterfaceIndex `$_.ifIndex -ResetServerAddresses }",
            "ipconfig /flushdns"
        ) `
        -Action {
            $adapters = Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and -not $_.Virtual }
            foreach ($ad in $adapters) {
                Write-Host "         Resetting DNS on adapter '$($ad.Name)' (ifIndex=$($ad.ifIndex))"
                Set-DnsClientServerAddress -InterfaceIndex $ad.ifIndex -ResetServerAddresses
            }
            & ipconfig /flushdns | Out-Null
        }
}

if ($RemoveTorFirewallRules) {
    $TorRuleNames = @("DesktopGuardian-BlockTor-9001", "DesktopGuardian-BlockTor-9030")
    Invoke-Step `
        -Description "Remove Desktop Guardian Tor outbound firewall block rules" `
        -DisplayCommands @(
            "Remove-NetFirewallRule -Name 'DesktopGuardian-BlockTor-9001' -ErrorAction SilentlyContinue",
            "Remove-NetFirewallRule -Name 'DesktopGuardian-BlockTor-9030' -ErrorAction SilentlyContinue"
        ) `
        -Action {
            foreach ($name in $TorRuleNames) {
                Remove-NetFirewallRule -Name $name -ErrorAction SilentlyContinue
            }
        }
}

if ($RemoveSteamDebugFile -or $RemoveDoHPolicies) {
    Invoke-Step `
        -Description "Remove Steam .cef-enable-remote-debugging marker so the CEF debug port closes on next Steam restart" `
        -DisplayCommands @("Detect Steam InstallPath (HKLM:\SOFTWARE\WOW6432Node\Valve\Steam or C:\Program Files (x86)\Steam) and remove .cef-enable-remote-debugging") `
        -Action {
            $candidates = New-Object System.Collections.Generic.List[string]
            foreach ($rk in @("HKLM:\SOFTWARE\WOW6432Node\Valve\Steam", "HKLM:\SOFTWARE\Valve\Steam")) {
                if (Test-Path -LiteralPath $rk) {
                    $ip = (Get-ItemProperty -LiteralPath $rk -Name "InstallPath" -ErrorAction SilentlyContinue).InstallPath
                    if (-not [string]::IsNullOrWhiteSpace($ip)) { [void]$candidates.Add($ip) }
                }
            }
            [void]$candidates.Add("C:\Program Files (x86)\Steam")
            [void]$candidates.Add("C:\Program Files\Steam")
            foreach ($dir in ($candidates | Select-Object -Unique)) {
                $marker = Join-Path $dir ".cef-enable-remote-debugging"
                if (Test-Path -LiteralPath $marker) {
                    Remove-Item -Force -LiteralPath $marker -ErrorAction SilentlyContinue
                    Write-Host "         Removed `"$marker`""
                }
            }
        }
}

if ($RemoveData) {
    Invoke-Step `
        -Description "Remove data directory (keys, backups, logs)" `
        -DisplayCommands @("Remove-Item -Recurse -Force -LiteralPath `"$DataDir`"") `
        -Action {
            if (Test-Path -LiteralPath $DataDir) {
                Remove-Item -Recurse -Force -LiteralPath $DataDir
            }
        }
}

Write-Host ""
if ($DryRun) {
    Write-Host "Dry-run complete. No services, ACLs, DACLs, DNS settings, files, or registry keys were modified."
} else {
    Write-Host "Uninstall complete."
}
