<#
.SYNOPSIS
    Encrypts the active rclone.conf into rclone.conf.enc using AES-256-CBC + HMAC-SHA256
    (PBKDF2-SHA256, 210,000 iterations) and uploads rclone.conf.enc + restore_rclone_conf.ps1.

.DESCRIPTION
    Never accepts a passphrase as a CLI argument, never echoes the passphrase, and never writes
    plaintext secrets to stdout or temp files. Temporary byte buffers are zeroed in finally blocks.
#>
param(
    [string]$SourcePath = "",
    [string]$OutputPath = "",
    [switch]$SkipUpload,
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$MagicAscii = "GDRCENC1"
$KdfIterations = 210000
$SaltLen = 32
$IvLen = 16
$KeyLen = 32
$MacLen = 32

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

function ConvertTo-Utf8BytesFromSecureString {
    param([Security.SecureString]$SecStr)
    $bstr = [IntPtr]::Zero
    $chars = $null
    try {
        $bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($SecStr)
        $plain = [System.Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr)
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($plain)
        return ,$bytes
    } finally {
        if ($bstr -ne [IntPtr]::Zero) {
            [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
        }
    }
}

function ConvertTo-BigEndianUInt32 {
    param([uint32]$Value)
    $b = [BitConverter]::GetBytes($Value)
    if ([BitConverter]::IsLittleEndian) { [Array]::Reverse($b) }
    return ,$b
}

function Protect-BytesWithPassphrase {
    param(
        [byte[]]$PlainBytes,
        [byte[]]$PassBytes,
        [int]$Iterations = $KdfIterations
    )
    $magicBytes = [System.Text.Encoding]::ASCII.GetBytes($MagicAscii)
    $iterBytes = ConvertTo-BigEndianUInt32 ([uint32]$Iterations)
    $salt = New-Object byte[] $SaltLen
    $iv = New-Object byte[] $IvLen
    $rng = New-Object System.Security.Cryptography.RNGCryptoServiceProvider
    $encKey = $null
    $macKey = $null
    $derived = $null
    $ciphertext = $null
    try {
        $rng.GetBytes($salt)
        $rng.GetBytes($iv)

        $kdf = New-Object System.Security.Cryptography.Rfc2898DeriveBytes ($PassBytes, $salt, $Iterations, [System.Security.Cryptography.HashAlgorithmName]::SHA256)
        try {
            $derived = $kdf.GetBytes($KeyLen * 2)
        } finally {
            $kdf.Dispose()
        }
        $encKey = New-Object byte[] $KeyLen
        $macKey = New-Object byte[] $KeyLen
        [Array]::Copy($derived, 0, $encKey, 0, $KeyLen)
        [Array]::Copy($derived, $KeyLen, $macKey, 0, $KeyLen)

        $aes = [System.Security.Cryptography.Aes]::Create()
        try {
            $aes.KeySize = 256
            $aes.Mode = [System.Security.Cryptography.CipherMode]::CBC
            $aes.Padding = [System.Security.Cryptography.PaddingMode]::PKCS7
            $aes.Key = $encKey
            $aes.IV = $iv
            $encryptor = $aes.CreateEncryptor()
            try {
                $ciphertext = $encryptor.TransformFinalBlock($PlainBytes, 0, $PlainBytes.Length)
            } finally {
                $encryptor.Dispose()
            }
        } finally {
            $aes.Dispose()
        }

        $headerPlusCtLen = $magicBytes.Length + $iterBytes.Length + $salt.Length + $iv.Length + $ciphertext.Length
        $payload = New-Object byte[] $headerPlusCtLen
        $offset = 0
        [Array]::Copy($magicBytes, 0, $payload, $offset, $magicBytes.Length); $offset += $magicBytes.Length
        [Array]::Copy($iterBytes, 0, $payload, $offset, $iterBytes.Length); $offset += $iterBytes.Length
        [Array]::Copy($salt, 0, $payload, $offset, $salt.Length); $offset += $salt.Length
        [Array]::Copy($iv, 0, $payload, $offset, $iv.Length); $offset += $iv.Length
        [Array]::Copy($ciphertext, 0, $payload, $offset, $ciphertext.Length)

        $hmac = New-Object System.Security.Cryptography.HMACSHA256 (,$macKey)
        try {
            $tag = $hmac.ComputeHash($payload)
        } finally {
            $hmac.Dispose()
        }

        $out = New-Object byte[] ($payload.Length + $tag.Length)
        [Array]::Copy($payload, 0, $out, 0, $payload.Length)
        [Array]::Copy($tag, 0, $out, $payload.Length, $tag.Length)
        return ,$out
    } finally {
        $rng.Dispose()
        if ($null -ne $derived) { [Array]::Clear($derived, 0, $derived.Length) }
        if ($null -ne $encKey) { [Array]::Clear($encKey, 0, $encKey.Length) }
        if ($null -ne $macKey) { [Array]::Clear($macKey, 0, $macKey.Length) }
        if ($null -ne $ciphertext) { [Array]::Clear($ciphertext, 0, $ciphertext.Length) }
    }
}

function Resolve-RcloneConfigPath {
    param([string]$RcloneExe)
    if ($RcloneExe) {
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            $lines = & $RcloneExe config file 2>$null
            if ($LASTEXITCODE -eq 0 -and $lines) {
                $last = ($lines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Select-Object -Last 1).ToString().Trim()
                if (-not [string]::IsNullOrWhiteSpace($last) -and (Test-Path -LiteralPath $last)) {
                    return $last
                }
            }
        } finally {
            $ErrorActionPreference = $prevPref
        }
    }
    return (Join-Path $env:APPDATA "rclone\rclone.conf")
}

function Invoke-BackupRcloneConfMain {
    $ScriptDir = Split-Path -Parent $MyInvocation.ScriptName
    if ([string]::IsNullOrWhiteSpace($ScriptDir)) { $ScriptDir = (Get-Location).Path }
    $RepoRoot = Split-Path -Parent $ScriptDir
    $RestoreScriptPath = Join-Path $ScriptDir "restore_rclone_conf.ps1"

    $cfgPath = Join-Path $RepoRoot "backup_config.json"
    if (-not (Test-Path -LiteralPath $cfgPath)) { $cfgPath = Join-Path $RepoRoot "backup_config.example.json" }
    $cfg = if (Test-Path -LiteralPath $cfgPath) {
        Get-Content -Raw -LiteralPath $cfgPath | ConvertFrom-Json
    } else {
        [PSCustomObject]@{
            remotes    = @("gdrive:GuardianAssets", "onedrive:GuardianAssets")
            stagingDir = "$HOME\Desktop\guardian_cloud_archives"
        }
    }
    $stagingDir = ([string]$cfg.stagingDir).Replace('$HOME', $HOME)
    $stagingDir = [System.Environment]::ExpandEnvironmentVariables($stagingDir)

    $rclone = Find-RcloneExe
    $srcPath = if (-not [string]::IsNullOrWhiteSpace($SourcePath)) { $SourcePath } else { Resolve-RcloneConfigPath -RcloneExe $rclone }
    if (-not (Test-Path -LiteralPath $srcPath)) {
        Write-Error "rclone config file not found at '$srcPath'."
        exit 1
    }

    $outPath = if (-not [string]::IsNullOrWhiteSpace($OutputPath)) { $OutputPath } else { Join-Path $stagingDir "rclone.conf.enc" }
    if ($DryRun) {
        Write-Host "[DryRun] Would encrypt '$srcPath' -> '$outPath' (AES-256-CBC + HMAC-SHA256, PBKDF2-SHA256 x$KdfIterations)"
        if (-not $SkipUpload) {
            Write-Host "[DryRun] Would upload '$outPath' and '$RestoreScriptPath' to: $(@($cfg.remotes) -join ', ')"
        }
        exit 0
    }

    $sec1 = Read-Host -Prompt "Enter encryption passphrase for rclone.conf.enc" -AsSecureString
    $sec2 = Read-Host -Prompt "Confirm encryption passphrase" -AsSecureString

    $pass1 = $null
    $pass2 = $null
    $plainBytes = $null
    $encBytes = $null
    try {
        $pass1 = ConvertTo-Utf8BytesFromSecureString -SecStr $sec1
        $pass2 = ConvertTo-Utf8BytesFromSecureString -SecStr $sec2

        if ($pass1.Length -lt 8) {
            throw "Passphrase must be at least 8 bytes long."
        }
        $diff = $pass1.Length -bxor $pass2.Length
        for ($i = 0; $i -lt [Math]::Min($pass1.Length, $pass2.Length); $i++) {
            $diff = $diff -bor ($pass1[$i] -bxor $pass2[$i])
        }
        if ($diff -ne 0) {
            throw "Passphrases do not match."
        }

        $plainBytes = [System.IO.File]::ReadAllBytes($srcPath)
        $encBytes = Protect-BytesWithPassphrase -PlainBytes $plainBytes -PassBytes $pass1 -Iterations $KdfIterations

        $outParent = Split-Path -Parent $outPath
        if (-not [string]::IsNullOrWhiteSpace($outParent) -and -not (Test-Path -LiteralPath $outParent)) {
            New-Item -ItemType Directory -Force -Path $outParent | Out-Null
        }
        $tmpOut = "$outPath.tmp"
        [System.IO.File]::WriteAllBytes($tmpOut, $encBytes)
        Move-Item -LiteralPath $tmpOut -Destination $outPath -Force

        $encSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $outPath).Hash.ToLowerInvariant()
        Write-Host "Encrypted archive written: $outPath ($($encBytes.Length) B, sha256=$encSha)"
    } finally {
        if ($null -ne $pass1) { [Array]::Clear($pass1, 0, $pass1.Length) }
        if ($null -ne $pass2) { [Array]::Clear($pass2, 0, $pass2.Length) }
        if ($null -ne $plainBytes) { [Array]::Clear($plainBytes, 0, $plainBytes.Length) }
        if ($null -ne $encBytes) { [Array]::Clear($encBytes, 0, $encBytes.Length) }
    }

    if (-not $SkipUpload) {
        if (-not $rclone) {
            Write-Warning "rclone not found; encrypted file kept locally at '$outPath'."
            exit 1
        }
        foreach ($remote in @($cfg.remotes)) {
            $remoteRoot = ([string]$remote).TrimEnd("/")
            Write-Host "Uploading rclone.conf.enc -> $remoteRoot/rclone.conf.enc ..."
            & $rclone copyto $outPath "$remoteRoot/rclone.conf.enc" --retries 3
            if ($LASTEXITCODE -ne 0) {
                Write-Warning "Upload failed for $remoteRoot/rclone.conf.enc (exit $LASTEXITCODE)."
            }
            if (Test-Path -LiteralPath $RestoreScriptPath) {
                Write-Host "Uploading restore_rclone_conf.ps1 -> $remoteRoot/restore_rclone_conf.ps1 ..."
                & $rclone copyto $RestoreScriptPath "$remoteRoot/restore_rclone_conf.ps1" --retries 3
                if ($LASTEXITCODE -ne 0) {
                    Write-Warning "Upload failed for $remoteRoot/restore_rclone_conf.ps1 (exit $LASTEXITCODE)."
                }
            }
        }
        Write-Host "Encrypted rclone.conf backup upload complete."
    }
}

if ($MyInvocation.InvocationName -ne '.') {
    Invoke-BackupRcloneConfMain
}
