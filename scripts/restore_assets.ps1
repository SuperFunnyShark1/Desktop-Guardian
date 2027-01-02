param(
    [switch]$DryRun,
    [switch]$Force,
    [string]$TargetRoot = "",
    [string]$StagingDirOverride = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoName = "desktop-guardian"
$ArchiveName = "desktop-guardian-assets.zip"
$ManifestName = "desktop-guardian-assets.manifest.json"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir
$DestRoot = if ([string]::IsNullOrWhiteSpace($TargetRoot)) { $RepoRoot } else { [System.IO.Path]::GetFullPath($TargetRoot) }
$IsRealRepoRoot = ([System.IO.Path]::GetFullPath($DestRoot).TrimEnd('\') -ieq [System.IO.Path]::GetFullPath($RepoRoot).TrimEnd('\'))

function Expand-ConfigPath {
    param([string]$RawPath)
    if ([string]::IsNullOrWhiteSpace($RawPath)) { return "" }
    $p = $RawPath.Replace('$HOME', $HOME)
    $p = [System.Environment]::ExpandEnvironmentVariables($p)
    return $p
}

function Load-BackupConfig {
    param([string]$Root)
    $cfgPath = Join-Path $Root "backup_config.json"
    if (-not (Test-Path -LiteralPath $cfgPath)) {
        $cfgPath = Join-Path $Root "backup_config.example.json"
    }
    if (Test-Path -LiteralPath $cfgPath) {
        return (Get-Content -Raw -LiteralPath $cfgPath | ConvertFrom-Json)
    }
    return [PSCustomObject]@{
        remotes       = @("gdrive:GuardianAssets", "onedrive:GuardianAssets")
        stagingDir    = "$HOME\Desktop\guardian_cloud_archives"
        localSyncDirs = @()
    }
}

function Find-RcloneExe {
    $cmd = Get-Command rclone -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }

    $regPath = ([Environment]::GetEnvironmentVariable("Path", "Machine") + ";" + [Environment]::GetEnvironmentVariable("Path", "User"))
    foreach ($dir in ($regPath -split ";")) {
        if (-not [string]::IsNullOrWhiteSpace($dir)) {
            $cand = Join-Path $dir.Trim() "rclone.exe"
            if (Test-Path -LiteralPath $cand) { return $cand }
        }
    }

    $wingetLink = Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Links\rclone.exe"
    if (Test-Path -LiteralPath $wingetLink) { return $wingetLink }

    $wingetPkgs = Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages"
    if (Test-Path -LiteralPath $wingetPkgs) {
        $found = Get-ChildItem -LiteralPath $wingetPkgs -Directory -Filter "Rclone.Rclone*" -ErrorAction SilentlyContinue |
            ForEach-Object { Get-ChildItem -LiteralPath $_.FullName -Recurse -File -Filter "rclone.exe" -ErrorAction SilentlyContinue } |
            Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    return $null
}

function Show-RcloneSetupHelp {
    Write-Host ""
    Write-Host "Cannot fetch assets from cloud storage: rclone is not installed or configured." -ForegroundColor Yellow
    Write-Host "To restore cloud access:" -ForegroundColor White
    Write-Host "  1. Install rclone:   winget install --id Rclone.Rclone -e" -ForegroundColor Cyan
    Write-Host "  2. Either:" -ForegroundColor White
    Write-Host "     - Download 'rclone.conf.enc' and 'restore_rclone_conf.ps1' from Google Drive / OneDrive (GuardianAssets)," -ForegroundColor Cyan
    Write-Host "       then run: powershell -ExecutionPolicy Bypass -File .\restore_rclone_conf.ps1" -ForegroundColor Cyan
    Write-Host "     - OR run: rclone config   (configure remotes named 'gdrive' and/or 'onedrive')" -ForegroundColor Cyan
    Write-Host "  3. Re-run this script." -ForegroundColor White
    Write-Host ""
}

function Get-FileSha256Lower {
    param([string]$Path)
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Test-SafeRelativePath {
    param([string]$RelPath)
    if ([string]::IsNullOrWhiteSpace($RelPath)) { return $false }
    if ($RelPath.Contains(":") -or $RelPath.StartsWith("/") -or $RelPath.StartsWith("\")) { return $false }
    $parts = $RelPath -split "[\\/]"
    foreach ($part in $parts) {
        if ($part -eq "..") { return $false }
    }
    return $true
}

$cfg = Load-BackupConfig -Root $RepoRoot
$StagingDir = if (-not [string]::IsNullOrWhiteSpace($StagingDirOverride)) {
    Expand-ConfigPath $StagingDirOverride
} else {
    Expand-ConfigPath ([string]$cfg.stagingDir)
}
$LocalSyncDirs = @()
if ($null -ne $cfg.localSyncDirs) {
    foreach ($ld in $cfg.localSyncDirs) {
        $exp = Expand-ConfigPath ([string]$ld)
        if (-not [string]::IsNullOrWhiteSpace($exp)) { $LocalSyncDirs += $exp }
    }
}
$Remotes = @($cfg.remotes)

Write-Host "=== restore_assets ($RepoName) ==="
Write-Host "  DestRoot:   $DestRoot"
Write-Host "  StagingDir: $StagingDir"

# 1. Locate manifest locally first, else fetch only the manifest from remotes
$manifestPath = $null
$searchDirs = @($StagingDir) + $LocalSyncDirs
foreach ($d in $searchDirs) {
    $cand = Join-Path $d $ManifestName
    if (Test-Path -LiteralPath $cand) {
        $manifestPath = $cand
        break
    }
}

$rclone = Find-RcloneExe
$configuredRemotes = @()
if ($rclone) {
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $configuredRemotes = (& $rclone listremotes 2>$null) | ForEach-Object { $_.ToString().Trim() } | Where-Object { $_ }
    } finally {
        $ErrorActionPreference = $prevPref
    }
}

if (-not $manifestPath) {
    if (-not $rclone -or $configuredRemotes.Count -eq 0) {
        Show-RcloneSetupHelp
        exit 1
    }
    New-Item -ItemType Directory -Force -Path $StagingDir | Out-Null
    $dstMan = Join-Path $StagingDir $ManifestName
    $tmpMan = "$dstMan.part"
    foreach ($remote in $Remotes) {
        $remoteRoot = $remote.TrimEnd("/")
        $remoteName = ($remoteRoot -split ":")[0] + ":"
        if ($configuredRemotes -notcontains $remoteName) { continue }
        Write-Host "Fetching manifest from $remoteRoot/$ManifestName ..."
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & $rclone copyto "$remoteRoot/$ManifestName" $tmpMan --retries 2
            $rc = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevPref
        }
        if ($rc -eq 0 -and (Test-Path -LiteralPath $tmpMan)) {
            Move-Item -LiteralPath $tmpMan -Destination $dstMan -Force
            $manifestPath = $dstMan
            break
        }
        if (Test-Path -LiteralPath $tmpMan) { Remove-Item -LiteralPath $tmpMan -Force -ErrorAction SilentlyContinue }
    }
    if (-not $manifestPath) {
        Write-Error "Could not locate $ManifestName locally or on any configured remote."
        exit 1
    }
}

$manifest = Get-Content -Raw -LiteralPath $manifestPath | ConvertFrom-Json
$expectedZipSha = ([string]$manifest.archive_sha256).ToLowerInvariant()
$expectedZipSize = [int64]$manifest.archive_size

# 2. Validate manifest paths and check local files
$toRestore = New-Object System.Collections.Generic.List[object]
foreach ($entry in $manifest.files) {
    $rel = ([string]$entry.path).Replace('\', '/')
    if (-not (Test-SafeRelativePath -RelPath $rel)) {
        throw "Unsafe path detected in manifest: '$rel'"
    }
    if ($IsRealRepoRoot) {
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & git -C $RepoRoot ls-files --error-unmatch -- $rel *> $null
            if ($LASTEXITCODE -eq 0) {
                throw "Refusing to overwrite git-tracked file: '$rel'"
            }
        } finally {
            $ErrorActionPreference = $prevPref
        }
    }
    $dstFile = Join-Path $DestRoot ($rel.Replace('/', '\'))
    $needsCopy = $Force.IsPresent
    if (-not $needsCopy) {
        if (-not (Test-Path -LiteralPath $dstFile)) {
            $needsCopy = $true
        } else {
            $len = [int64](Get-Item -LiteralPath $dstFile).Length
            if ($len -ne [int64]$entry.size) {
                $needsCopy = $true
            } else {
                $actualSha = Get-FileSha256Lower -Path $dstFile
                if ($actualSha -ne ([string]$entry.sha256).ToLowerInvariant()) {
                    $needsCopy = $true
                }
            }
        }
    }
    if ($needsCopy) {
        [void]$toRestore.Add($entry)
    }
}

if ($toRestore.Count -eq 0) {
    Write-Host "All $($manifest.files.Count) asset file(s) already present and SHA-256 verified. Nothing to do."
    exit 0
}

Write-Host "Files needing restore: $($toRestore.Count) / $($manifest.files.Count)"

# 3. Locate archive locally (stagingDir -> localSyncDirs) matching SHA-256
$zipPath = $null
foreach ($d in $searchDirs) {
    $cand = Join-Path $d $ArchiveName
    if (Test-Path -LiteralPath $cand) {
        $len = [int64](Get-Item -LiteralPath $cand).Length
        if ($len -eq $expectedZipSize) {
            $sha = Get-FileSha256Lower -Path $cand
            if ($sha -eq $expectedZipSha) {
                $zipPath = $cand
                break
            } else {
                Write-Warning "Local archive SHA-256 mismatch at $cand; ignoring."
            }
        }
    }
}

if ($DryRun) {
    $srcLabel = if ($zipPath) { $zipPath } else { "remote download ($($Remotes -join ' | '))" }
    Write-Host "[DryRun] Would restore $($toRestore.Count) file(s) from: $srcLabel"
    exit 0
}

# 4. Download archive if not found locally
if (-not $zipPath) {
    if (-not $rclone -or $configuredRemotes.Count -eq 0) {
        Show-RcloneSetupHelp
        exit 1
    }
    New-Item -ItemType Directory -Force -Path $StagingDir | Out-Null
    $dstZip = Join-Path $StagingDir $ArchiveName
    $tmpZip = "$dstZip.part"
    foreach ($remote in $Remotes) {
        $remoteRoot = $remote.TrimEnd("/")
        $remoteName = ($remoteRoot -split ":")[0] + ":"
        if ($configuredRemotes -notcontains $remoteName) { continue }
        Write-Host "Downloading $remoteRoot/$ArchiveName ($([Math]::Round($expectedZipSize / 1MB, 2)) MB) ..."
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & $rclone copyto "$remoteRoot/$ArchiveName" $tmpZip --retries 3 --stats-one-line
            $rc = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevPref
        }
        if ($rc -ne 0 -or -not (Test-Path -LiteralPath $tmpZip)) {
            Write-Warning "Download failed from $remoteRoot (exit $rc)."
            if (Test-Path -LiteralPath $tmpZip) { Remove-Item -LiteralPath $tmpZip -Force -ErrorAction SilentlyContinue }
            continue
        }
        $dlSha = Get-FileSha256Lower -Path $tmpZip
        if ($dlSha -ne $expectedZipSha) {
            Write-Warning "Downloaded archive SHA-256 mismatch from $remoteRoot (expected $expectedZipSha, got $dlSha)."
            Remove-Item -LiteralPath $tmpZip -Force -ErrorAction SilentlyContinue
            continue
        }
        Move-Item -LiteralPath $tmpZip -Destination $dstZip -Force
        $zipPath = $dstZip
        break
    }
    if (-not $zipPath) {
        Write-Error "Failed to download a SHA-256-verified $ArchiveName from all configured remotes."
        exit 1
    }
}

# 5. Extract into isolated temp dir, verify SHA-256 of extracted files, copy into place
$tmpExtract = Join-Path $env:TEMP ("guardian-restore-" + [Guid]::NewGuid().ToString("N"))
$tarExe = (Get-Command tar.exe -ErrorAction Stop).Source
try {
    New-Item -ItemType Directory -Force -Path $tmpExtract | Out-Null
    Write-Host "Extracting $zipPath into temp staging ..."
    & $tarExe -xf $zipPath -C $tmpExtract
    if ($LASTEXITCODE -ne 0) {
        throw "tar.exe failed to extract $zipPath (exit $LASTEXITCODE)."
    }

    $restored = 0
    foreach ($entry in $toRestore) {
        $rel = ([string]$entry.path).Replace('\', '/')
        $srcFile = Join-Path $tmpExtract ($rel.Replace('/', '\'))
        if (-not (Test-Path -LiteralPath $srcFile)) {
            throw "Extracted archive missing expected file: $rel"
        }
        $srcSha = Get-FileSha256Lower -Path $srcFile
        if ($srcSha -ne ([string]$entry.sha256).ToLowerInvariant()) {
            throw "Extracted file SHA-256 mismatch for '$rel': expected $($entry.sha256), got $srcSha"
        }
        $dstFile = Join-Path $DestRoot ($rel.Replace('/', '\'))
        $parent = Split-Path -Parent $dstFile
        if (-not (Test-Path -LiteralPath $parent)) {
            New-Item -ItemType Directory -Force -Path $parent | Out-Null
        }
        Copy-Item -LiteralPath $srcFile -Destination $dstFile -Force
        $restored++
    }
    Write-Host "Restore complete: $restored file(s) restored and SHA-256 verified (total $($manifest.files.Count) in manifest)."
} finally {
    if (Test-Path -LiteralPath $tmpExtract) {
        Remove-Item -Recurse -Force -LiteralPath $tmpExtract -ErrorAction SilentlyContinue
    }
}
exit 0
