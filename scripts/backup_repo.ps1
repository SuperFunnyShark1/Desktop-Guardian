param(
    [switch]$DryRun,
    [switch]$Force,
    [switch]$SkipUpload,
    [switch]$NonBlocking,
    [string]$StagingDirOverride = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoName = "desktop-guardian"
$BundleName = "desktop-guardian-repo.bundle"
$MetaName = "desktop-guardian-repo.repo-meta.json"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir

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

function Get-FileSha256Lower {
    param([string]$Path)
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Get-StringSha256Lower {
    param([string]$Text)
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($Text)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $hash = $sha.ComputeHash($bytes)
        return ([BitConverter]::ToString($hash)).Replace("-", "").ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
}

function Write-Utf8NoBomLf {
    param([string]$Path, [string]$Text)
    $lf = $Text -replace "`r`n", "`n"
    [System.IO.File]::WriteAllText($Path, $lf, [System.Text.UTF8Encoding]::new($false))
}

function Get-RemoteFileSize {
    param([string]$RcloneExe, [string]$RemoteFile, [switch]$ShortTimeout)
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $extraArgs = if ($ShortTimeout) { @("--contimeout", "5s", "--timeout", "15s", "--retries", "1", "--low-level-retries", "1") } else { @("--retries", "2") }
        $raw = & $RcloneExe lsjson --no-mimetype @extraArgs $RemoteFile 2>$null
        if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace(($raw -join ""))) { return -1L }
        $parsed = ($raw -join "`n") | ConvertFrom-Json
        if ($null -eq $parsed) { return -1L }
        if ($parsed -is [System.Array]) {
            if ($parsed.Count -eq 0) { return -1L }
            return [int64]$parsed[0].Size
        }
        return [int64]$parsed.Size
    } catch {
        return -1L
    } finally {
        $ErrorActionPreference = $prevPref
    }
}

function Invoke-UploadBundle {
    param(
        [string[]]$Remotes,
        [string]$LocalBundle,
        [string]$LocalMeta,
        [int64]$ExpectedBundleSize,
        [int64]$ExpectedMetaSize,
        [switch]$ShortTimeout
    )
    $rclone = Find-RcloneExe
    if (-not $rclone) {
        Write-Warning "rclone not found. Local bundle kept intact at $LocalBundle."
        return $false
    }
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $configuredRemotes = (& $rclone listremotes 2>$null) | ForEach-Object { $_.ToString().Trim() } | Where-Object { $_ }
    } finally {
        $ErrorActionPreference = $prevPref
    }
    $extraArgs = if ($ShortTimeout) {
        @("--contimeout", "5s", "--timeout", "15s", "--retries", "1", "--low-level-retries", "1")
    } else {
        @("--retries", "3", "--stats-one-line")
    }
    $allOk = $true
    foreach ($remote in $Remotes) {
        $remoteRoot = $remote.TrimEnd("/")
        $remoteName = ($remoteRoot -split ":")[0] + ":"
        if ($configuredRemotes -notcontains $remoteName) {
            Write-Warning "rclone remote '$remoteName' is not configured. Skipping $remoteRoot."
            $allOk = $false
            continue
        }
        $remoteBundle = "$remoteRoot/$BundleName"
        $remoteMeta = "$remoteRoot/$MetaName"
        $curB = Get-RemoteFileSize -RcloneExe $rclone -RemoteFile $remoteBundle -ShortTimeout:$ShortTimeout
        $curM = Get-RemoteFileSize -RcloneExe $rclone -RemoteFile $remoteMeta -ShortTimeout:$ShortTimeout
        if (-not $Force -and $curB -eq $ExpectedBundleSize -and $curM -eq $ExpectedMetaSize) {
            Write-Host "  [Remote OK] $remoteRoot already has latest $BundleName ($ExpectedBundleSize B)."
            continue
        }
        Write-Host "  [Upload] $BundleName ($ExpectedBundleSize B) -> $remoteBundle ..."
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & $rclone copyto $LocalBundle $remoteBundle @extraArgs
            $bRc = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevPref
        }
        if ($bRc -ne 0) {
            Write-Warning "Upload failed for $remoteBundle (exit $bRc). Local bundle preserved; meta NOT uploaded."
            $allOk = $false
            continue
        }
        $verB = Get-RemoteFileSize -RcloneExe $rclone -RemoteFile $remoteBundle -ShortTimeout:$ShortTimeout
        if ($verB -ne $ExpectedBundleSize) {
            Write-Warning "Size check failed for $remoteBundle (expected $ExpectedBundleSize, got $verB)."
            $allOk = $false
            continue
        }
        Write-Host "  [Upload] Commit marker $MetaName -> $remoteMeta ..."
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & $rclone copyto $LocalMeta $remoteMeta @extraArgs
            $mRc = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevPref
        }
        if ($mRc -ne 0) {
            Write-Warning "Upload failed for $remoteMeta (exit $mRc). Local bundle preserved."
            $allOk = $false
            continue
        }
        Write-Host "  [Uploaded OK] $remoteRoot ($BundleName + $MetaName)."
    }
    return $allOk
}

$cfg = Load-BackupConfig -Root $RepoRoot
$StagingDir = if (-not [string]::IsNullOrWhiteSpace($StagingDirOverride)) {
    Expand-ConfigPath $StagingDirOverride
} else {
    Expand-ConfigPath ([string]$cfg.stagingDir)
}
$Remotes = @($cfg.remotes)

Write-Host "=== backup_repo ($RepoName) ==="
$commitSha = (& git -C $RepoRoot rev-parse HEAD).Trim()
$branch = (& git -C $RepoRoot rev-parse --abbrev-ref HEAD).Trim()
$refsRaw = (& git -C $RepoRoot show-ref) -join "`n"
$refsSha = Get-StringSha256Lower -Text $refsRaw
$dirty = & git -C $RepoRoot status --porcelain
if ($dirty) {
    Write-Host "NOTE: Working tree has uncommitted changes (NOT included in git bundle; nothing auto-committed)." -ForegroundColor Yellow
}

$LocalBundle = Join-Path $StagingDir $BundleName
$LocalMeta = Join-Path $StagingDir $MetaName

$unchanged = $false
if (-not $Force -and (Test-Path -LiteralPath $LocalBundle) -and (Test-Path -LiteralPath $LocalMeta)) {
    try {
        $prev = Get-Content -Raw -LiteralPath $LocalMeta | ConvertFrom-Json
        if ([string]$prev.commit_sha -eq $commitSha -and [string]$prev.refs_sha256 -eq $refsSha) {
            $actualSha = Get-FileSha256Lower -Path $LocalBundle
            if ($actualSha -eq ([string]$prev.bundle_sha256).ToLowerInvariant()) {
                $unchanged = $true
            }
        }
    } catch {
        $unchanged = $false
    }
}

if ($unchanged) {
    $bLen = [int64](Get-Item -LiteralPath $LocalBundle).Length
    $mLen = [int64](Get-Item -LiteralPath $LocalMeta).Length
    Write-Host "No git ref changes since last bundle ($($commitSha.Substring(0,7)), $bLen B). Skipping repack."
    if ($DryRun) {
        Write-Host "[DryRun] Would ensure remotes have latest $BundleName + $MetaName."
        exit 0
    }
    if (-not $SkipUpload) {
        $ok = Invoke-UploadBundle -Remotes $Remotes -LocalBundle $LocalBundle -LocalMeta $LocalMeta -ExpectedBundleSize $bLen -ExpectedMetaSize $mLen -ShortTimeout:$NonBlocking
        if (-not $ok) { Write-Warning "Remote upload incomplete; local bundle kept intact." }
    }
    exit 0
}

if ($DryRun) {
    Write-Host "[DryRun] Would create git bundle for $branch @ $($commitSha.Substring(0,7)) -> $LocalBundle"
    if (-not $SkipUpload) {
        Write-Host "[DryRun] Would upload to: $($Remotes -join ', ')"
    }
    exit 0
}

New-Item -ItemType Directory -Force -Path $StagingDir | Out-Null
$tmpBundle = "$LocalBundle.tmp"
$tmpMeta = "$LocalMeta.tmp"
try {
    if (Test-Path -LiteralPath $tmpBundle) { Remove-Item -LiteralPath $tmpBundle -Force }
    if (Test-Path -LiteralPath $tmpMeta) { Remove-Item -LiteralPath $tmpMeta -Force }

    Write-Host "Creating git bundle (--all) for $branch @ $($commitSha.Substring(0,7)) ..."
    & git -C $RepoRoot bundle create $tmpBundle --all
    if ($LASTEXITCODE -ne 0) {
        throw "git bundle create failed (exit $LASTEXITCODE)."
    }

    Write-Host "Verifying git bundle ..."
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        & git -C $RepoRoot bundle verify $tmpBundle
        $verifyRc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevPref
    }
    if ($verifyRc -ne 0) {
        throw "git bundle verify failed (exit $verifyRc)."
    }

    $bSize = [int64](Get-Item -LiteralPath $tmpBundle).Length
    $bSha = Get-FileSha256Lower -Path $tmpBundle

    $metaObj = [ordered]@{
        schema_version = 1
        repo_name      = $RepoName
        commit_sha     = $commitSha
        branch         = $branch
        refs_sha256    = $refsSha
        created_utc    = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
        bundle_name    = $BundleName
        bundle_size    = $bSize
        bundle_sha256  = $bSha
    }
    Write-Utf8NoBomLf -Path $tmpMeta -Text (($metaObj | ConvertTo-Json -Depth 4) + "`n")

    Move-Item -LiteralPath $tmpBundle -Destination $LocalBundle -Force
    Move-Item -LiteralPath $tmpMeta -Destination $LocalMeta -Force
    $mSize = [int64](Get-Item -LiteralPath $LocalMeta).Length
    Write-Host "Bundle ready: $LocalBundle ($([Math]::Round($bSize / 1MB, 2)) MB, $bSize B, sha256=$bSha)"
} finally {
    if (Test-Path -LiteralPath $tmpBundle) { Remove-Item -LiteralPath $tmpBundle -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $tmpMeta) { Remove-Item -LiteralPath $tmpMeta -Force -ErrorAction SilentlyContinue }
}

if (-not $SkipUpload) {
    $ok = Invoke-UploadBundle -Remotes $Remotes -LocalBundle $LocalBundle -LocalMeta $LocalMeta -ExpectedBundleSize $bSize -ExpectedMetaSize $mSize -ShortTimeout:$NonBlocking
    if (-not $ok) {
        Write-Warning "One or more remote uploads did not complete; local bundle remains intact at $LocalBundle."
    }
}
exit 0
