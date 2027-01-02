param(
    [switch]$DryRun,
    [switch]$Force,
    [switch]$SkipUpload,
    [string]$StagingDirOverride = "",
    [string]$RepoRootOverride = "",
    [switch]$SkipGitIgnoreCheck
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoName = "desktop-guardian"
$ArchiveName = "desktop-guardian-assets.zip"
$ManifestName = "desktop-guardian-assets.manifest.json"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$DefaultRepoRoot = Split-Path -Parent $ScriptDir
$RepoRoot = if ([string]::IsNullOrWhiteSpace($RepoRootOverride)) { $DefaultRepoRoot } else { [System.IO.Path]::GetFullPath($RepoRootOverride) }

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

function Write-Utf8NoBomLf {
    param([string]$Path, [string]$Text)
    $lf = $Text -replace "`r`n", "`n"
    [System.IO.File]::WriteAllText($Path, $lf, [System.Text.UTF8Encoding]::new($false))
}

function Get-FileSha256Lower {
    param([string]$Path)
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Test-SecretOrCacheDenied {
    param([string]$RelPath)
    $lower = $RelPath.ToLowerInvariant()
    $leaf = Split-Path -Leaf $lower
    if ($leaf -like "rclone.conf*") { return $true }
    if ($leaf -like "client_secret_*.json") { return $true }
    if ($leaf -like "*.jks" -or $leaf -like "*.keystore" -or $leaf -like "*.key") { return $true }
    if ($leaf -like "blocklist*.json" -or $leaf -like "*.backup.json") { return $true }
    if ($leaf -eq "backup_config.json" -or $leaf -eq "backup_config.example.json") { return $true }
    if ($leaf -like "*.log" -or $leaf -like "*.log.*") { return $true }
    if ($leaf -like "*verdict*cache*" -or $leaf -like "*gloss*cache*") { return $true }
    if ($lower.StartsWith(".git/") -or $lower -match "/\.git/") { return $true }
    return $false
}

function Get-CandidateFiles {
    param([string]$Root)
    $seen = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
    $result = New-Object System.Collections.Generic.List[string]

    $explicitFiles = @(
        "catguard_pipeline/bundle/thumbnail_cnn.onnx",
        "catguard_pipeline/bundle/text_encoder.onnx",
        "catguard_pipeline/bundle/onnxruntime.dll",
        "subtitles/it_en_lexicon.sqlite"
    )
    foreach ($rel in $explicitFiles) {
        $full = Join-Path $Root ($rel.Replace('/', '\'))
        if ((Test-Path -LiteralPath $full) -and -not (Test-SecretOrCacheDenied -RelPath $rel)) {
            if ($seen.Add($rel)) { [void]$result.Add($rel) }
        }
    }

    $patterns = @(
        @{ Dir = "catguard_pipeline\bundle\translation\es_en"; Filter = "*.onnx"; Recurse = $false },
        @{ Dir = "catguard_pipeline\bundle\translation\it_en"; Filter = "*.onnx"; Recurse = $false },
        @{ Dir = "challenges\audio";                           Filter = "*.ogg";  Recurse = $false },
        @{ Dir = "challenges\artworks";                        Filter = "*.webp"; Recurse = $false },
        @{ Dir = "challenges\stt_models";                      Filter = "*";      Recurse = $true  }
    )

    foreach ($p in $patterns) {
        $fullDir = Join-Path $Root $p.Dir
        if (-not (Test-Path -LiteralPath $fullDir)) { continue }
        $items = if ($p.Recurse) {
            Get-ChildItem -LiteralPath $fullDir -File -Filter $p.Filter -Recurse -ErrorAction SilentlyContinue
        } else {
            Get-ChildItem -LiteralPath $fullDir -File -Filter $p.Filter -ErrorAction SilentlyContinue
        }
        foreach ($item in $items) {
            $rel = $item.FullName.Substring($Root.Length).TrimStart('\', '/').Replace('\', '/')
            if (Test-SecretOrCacheDenied -RelPath $rel) { continue }
            if ($seen.Add($rel)) { [void]$result.Add($rel) }
        }
    }

    $result.Sort([System.StringComparer]::Ordinal)
    return $result
}

function Filter-GitIgnoredUntracked {
    param([string]$Root, [System.Collections.Generic.List[string]]$Candidates)
    $kept = New-Object System.Collections.Generic.List[string]
    $skippedTracked = 0
    $skippedNotIgnored = 0
    foreach ($rel in $Candidates) {
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & git -C $Root ls-files --error-unmatch -- $rel *> $null
            if ($LASTEXITCODE -eq 0) {
                $skippedTracked++
                continue
            }
            & git -C $Root check-ignore -q -- $rel *> $null
            if ($LASTEXITCODE -ne 0) {
                $skippedNotIgnored++
                continue
            }
            [void]$kept.Add($rel)
        } finally {
            $ErrorActionPreference = $prevPref
        }
    }
    Write-Host "Allowlist filter: $($kept.Count) gitignored asset(s) kept ($skippedTracked tracked skipped, $skippedNotIgnored non-ignored skipped)."
    return $kept
}

function Get-RemoteFileSize {
    param([string]$RcloneExe, [string]$RemoteFile)
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $raw = & $RcloneExe lsjson --no-mimetype $RemoteFile 2>$null
        if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace(($raw -join ""))) {
            return -1L
        }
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

function Invoke-UploadToRemotes {
    param(
        [string[]]$Remotes,
        [string]$LocalZip,
        [string]$LocalManifest,
        [int64]$ExpectedZipSize,
        [int64]$ExpectedManifestSize
    )
    $rclone = Find-RcloneExe
    if (-not $rclone) {
        Write-Warning "rclone not found. Local archive kept intact at `"$LocalZip`". Install with: winget install --id Rclone.Rclone -e"
        return $false
    }
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $configuredRemotes = (& $rclone listremotes 2>$null) | ForEach-Object { $_.ToString().Trim() } | Where-Object { $_ }
    } finally {
        $ErrorActionPreference = $prevPref
    }
    $allOk = $true
    foreach ($remote in $Remotes) {
        $remoteRoot = $remote.TrimEnd("/")
        $remoteName = ($remoteRoot -split ":")[0] + ":"
        if ($configuredRemotes -notcontains $remoteName) {
            Write-Warning "rclone remote '$remoteName' is not configured. Skipping upload to '$remoteRoot' (local archive kept)."
            $allOk = $false
            continue
        }
        $remoteZip = "$remoteRoot/$ArchiveName"
        $remoteManifest = "$remoteRoot/$ManifestName"

        $curZipSize = Get-RemoteFileSize -RcloneExe $rclone -RemoteFile $remoteZip
        $curManSize = Get-RemoteFileSize -RcloneExe $rclone -RemoteFile $remoteManifest
        if (-not $Force -and $curZipSize -eq $ExpectedZipSize -and $curManSize -eq $ExpectedManifestSize) {
            Write-Host "  [Remote OK] $remoteRoot already has latest $ArchiveName ($ExpectedZipSize B) and $ManifestName."
            continue
        }

        Write-Host "  [Upload] Uploading $ArchiveName ($ExpectedZipSize B) -> $remoteZip ..."
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & $rclone copyto $LocalZip $remoteZip --retries 3 --stats-one-line
            $zipRc = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevPref
        }
        if ($zipRc -ne 0) {
            Write-Warning "Upload failed for $remoteZip (exit $zipRc). Local archive preserved; manifest NOT updated on remote."
            $allOk = $false
            continue
        }
        $verZipSize = Get-RemoteFileSize -RcloneExe $rclone -RemoteFile $remoteZip
        if ($verZipSize -ne $ExpectedZipSize) {
            Write-Warning "Remote size verification failed for $remoteZip (expected $ExpectedZipSize, got $verZipSize). Manifest NOT updated on remote."
            $allOk = $false
            continue
        }

        Write-Host "  [Upload] Uploading commit marker $ManifestName -> $remoteManifest ..."
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & $rclone copyto $LocalManifest $remoteManifest --retries 3 --stats-one-line
            $manRc = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevPref
        }
        if ($manRc -ne 0) {
            Write-Warning "Upload failed for $remoteManifest (exit $manRc). Local archive preserved."
            $allOk = $false
            continue
        }
        $verManSize = Get-RemoteFileSize -RcloneExe $rclone -RemoteFile $remoteManifest
        if ($verManSize -ne $ExpectedManifestSize) {
            Write-Warning "Remote size verification failed for $remoteManifest (expected $ExpectedManifestSize, got $verManSize)."
            $allOk = $false
            continue
        }
        Write-Host "  [Uploaded OK] $remoteRoot ($ArchiveName + $ManifestName verified)."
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

Write-Host "=== pack_assets ($RepoName) ==="
Write-Host "  RepoRoot:   $RepoRoot"
Write-Host "  StagingDir: $StagingDir"

$candidates = Get-CandidateFiles -Root $RepoRoot
if ($SkipGitIgnoreCheck) {
    if ([string]::IsNullOrWhiteSpace($RepoRootOverride)) {
        throw "-SkipGitIgnoreCheck is only allowed with -RepoRootOverride (for isolated temp tests)."
    }
    $selectedRel = $candidates
} else {
    $selectedRel = Filter-GitIgnoredUntracked -Root $RepoRoot -Candidates $candidates
}

if ($selectedRel.Count -eq 0) {
    Write-Error "No gitignored asset files matched the allowlist under $RepoRoot."
    exit 1
}

$fileEntries = New-Object System.Collections.Generic.List[object]
foreach ($rel in $selectedRel) {
    $full = Join-Path $RepoRoot ($rel.Replace('/', '\'))
    $item = Get-Item -LiteralPath $full
    $sha = Get-FileSha256Lower -Path $full
    [void]$fileEntries.Add([PSCustomObject]@{
        path   = $rel
        size   = [int64]$item.Length
        sha256 = $sha
    })
}

$LocalZip = Join-Path $StagingDir $ArchiveName
$LocalManifest = Join-Path $StagingDir $ManifestName

$prevManifest = $null
if (Test-Path -LiteralPath $LocalManifest) {
    try {
        $prevManifest = Get-Content -Raw -LiteralPath $LocalManifest | ConvertFrom-Json
    } catch {
        Write-Warning "Could not parse existing manifest at $LocalManifest; ignoring previous manifest."
    }
}

# Safety guard: refuse to overwrite existing archive if any .onnx disappeared or file count dropped
if ($null -ne $prevManifest -and -not $Force) {
    $newSet = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::Ordinal)
    foreach ($e in $fileEntries) { [void]$newSet.Add([string]$e.path) }

    $missingOnnx = New-Object System.Collections.Generic.List[string]
    foreach ($pe in $prevManifest.files) {
        $pp = [string]$pe.path
        if ($pp.ToLowerInvariant().EndsWith(".onnx") -and -not $newSet.Contains($pp)) {
            [void]$missingOnnx.Add($pp)
        }
    }
    if ($missingOnnx.Count -gt 0) {
        Write-Error ("SAFETY GUARD REFUSED: {0} previously packed .onnx file(s) are missing: {1}. Pass -Force to override." -f $missingOnnx.Count, ($missingOnnx -join ", "))
        exit 1
    }
    $prevCount = [int]$prevManifest.files.Count
    if ($fileEntries.Count -lt $prevCount) {
        Write-Error ("SAFETY GUARD REFUSED: file count dropped from {0} to {1}. Pass -Force to override." -f $prevCount, $fileEntries.Count)
        exit 1
    }
}

# Fast no-op check
$unchanged = $false
if ($null -ne $prevManifest -and -not $Force -and (Test-Path -LiteralPath $LocalZip)) {
    if ($prevManifest.files.Count -eq $fileEntries.Count) {
        $sameEntries = $true
        for ($i = 0; $i -lt $fileEntries.Count; $i++) {
            $a = $prevManifest.files[$i]
            $b = $fileEntries[$i]
            if ([string]$a.path -ne [string]$b.path -or [int64]$a.size -ne [int64]$b.size -or [string]$a.sha256 -ne [string]$b.sha256) {
                $sameEntries = $false
                break
            }
        }
        if ($sameEntries) {
            $actualZipSha = Get-FileSha256Lower -Path $LocalZip
            if ($actualZipSha -eq ([string]$prevManifest.archive_sha256).ToLowerInvariant()) {
                $unchanged = $true
            }
        }
    }
}

if ($unchanged) {
    $zipLen = (Get-Item -LiteralPath $LocalZip).Length
    $manLen = (Get-Item -LiteralPath $LocalManifest).Length
    Write-Host "No asset changes detected ($($fileEntries.Count) files, $zipLen B). Skipping repack."
    if ($DryRun) {
        Write-Host "[DryRun] Would ensure remotes have latest $ArchiveName + $ManifestName."
        exit 0
    }
    if (-not $SkipUpload) {
        $ok = Invoke-UploadToRemotes -Remotes $Remotes -LocalZip $LocalZip -LocalManifest $LocalManifest -ExpectedZipSize $zipLen -ExpectedManifestSize $manLen
        if (-not $ok) {
            Write-Warning "One or more remote uploads did not complete; local archive remains intact."
        }
    }
    exit 0
}

if ($DryRun) {
    $totalBytes = ($fileEntries | Measure-Object -Property size -Sum).Sum
    Write-Host "[DryRun] Would pack $($fileEntries.Count) files ($([Math]::Round($totalBytes / 1MB, 2)) MB) -> $LocalZip"
    if (-not $SkipUpload) {
        Write-Host "[DryRun] Would upload to: $($Remotes -join ', ')"
    }
    exit 0
}

New-Item -ItemType Directory -Force -Path $StagingDir | Out-Null
$tarExe = (Get-Command tar.exe -ErrorAction Stop).Source
$zipTmp = "$LocalZip.tmp"
$manifestTmp = "$LocalManifest.tmp"
$listFile = Join-Path $StagingDir "$RepoName.filelist.tmp"

try {
    if (Test-Path -LiteralPath $zipTmp) { Remove-Item -LiteralPath $zipTmp -Force }
    if (Test-Path -LiteralPath $manifestTmp) { Remove-Item -LiteralPath $manifestTmp -Force }

    $listText = (($fileEntries | ForEach-Object { [string]$_.path }) -join "`n") + "`n"
    Write-Utf8NoBomLf -Path $listFile -Text $listText

    Write-Host "Packing $($fileEntries.Count) files (store mode) -> $zipTmp ..."
    & $tarExe -c --format zip --options "zip:compression=store" -C $RepoRoot -T $listFile -f $zipTmp
    if ($LASTEXITCODE -ne 0) {
        throw "tar.exe failed to create zip archive (exit $LASTEXITCODE)."
    }

    Write-Host "Validating archive readability..."
    $toc = & $tarExe -tf $zipTmp
    if ($LASTEXITCODE -ne 0) {
        throw "tar.exe failed to read created archive (exit $LASTEXITCODE)."
    }
    $tocCount = ($toc | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Measure-Object).Count
    if ($tocCount -ne $fileEntries.Count) {
        throw "Archive entry count mismatch: expected $($fileEntries.Count), got $tocCount."
    }

    $zipSize = [int64](Get-Item -LiteralPath $zipTmp).Length
    $zipSha = Get-FileSha256Lower -Path $zipTmp

    $manifestObj = [ordered]@{
        schema_version = 1
        repo_name      = $RepoName
        created_utc    = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
        archive_name   = $ArchiveName
        archive_size   = $zipSize
        archive_sha256 = $zipSha
        file_count     = $fileEntries.Count
        files          = $fileEntries
    }
    $manifestJson = ($manifestObj | ConvertTo-Json -Depth 6) + "`n"
    Write-Utf8NoBomLf -Path $manifestTmp -Text $manifestJson

    Move-Item -LiteralPath $zipTmp -Destination $LocalZip -Force
    Move-Item -LiteralPath $manifestTmp -Destination $LocalManifest -Force
    $manSize = [int64](Get-Item -LiteralPath $LocalManifest).Length
    Write-Host "Archive ready: $LocalZip ($([Math]::Round($zipSize / 1MB, 2)) MB, $zipSize B, sha256=$zipSha)"
} finally {
    if (Test-Path -LiteralPath $listFile) { Remove-Item -LiteralPath $listFile -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $zipTmp) { Remove-Item -LiteralPath $zipTmp -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $manifestTmp) { Remove-Item -LiteralPath $manifestTmp -Force -ErrorAction SilentlyContinue }
}

if (-not $SkipUpload) {
    $ok = Invoke-UploadToRemotes -Remotes $Remotes -LocalZip $LocalZip -LocalManifest $LocalManifest -ExpectedZipSize $zipSize -ExpectedManifestSize $manSize
    if (-not $ok) {
        Write-Warning "One or more remote uploads did not complete; local archive remains intact at $LocalZip."
    }
}
exit 0
