<#
.SYNOPSIS
    Standalone decryptor for rclone.conf.enc (works with zero repo present).

.DESCRIPTION
    Verifies magic header and constant-time HMAC-SHA256 tag before decrypting AES-256-CBC
    (PBKDF2-SHA256 derived keys). Refuses to overwrite an existing rclone.conf unless -Force.
    Never accepts a passphrase as a CLI argument and zeroes temporary buffers in finally blocks.
#>
param(
    [string]$InputPath = "",
    [string]$DestinationPath = "",
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$MagicAscii = "GDRCENC1"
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

function ConvertFrom-BigEndianUInt32 {
    param([byte[]]$Buffer, [int]$Offset)
    $slice = New-Object byte[] 4
    [Array]::Copy($Buffer, $Offset, $slice, 0, 4)
    if ([BitConverter]::IsLittleEndian) { [Array]::Reverse($slice) }
    return [BitConverter]::ToUInt32($slice, 0)
}

function Test-ConstantTimeBytesEqual {
    param([byte[]]$Left, [byte[]]$Right)
    if ($Left.Length -ne $Right.Length) { return $false }
    $diff = 0
    for ($i = 0; $i -lt $Left.Length; $i++) {
        $diff = $diff -bor ($Left[$i] -bxor $Right[$i])
    }
    return ($diff -eq 0)
}

function Unprotect-BytesWithPassphrase {
    param(
        [byte[]]$EncryptedBlob,
        [byte[]]$PassBytes
    )
    $magicBytes = [System.Text.Encoding]::ASCII.GetBytes($MagicAscii)
    $headerLen = $magicBytes.Length + 4 + $SaltLen + $IvLen
    if ($EncryptedBlob.Length -le ($headerLen + $MacLen)) {
        throw "Encrypted file is too small or truncated."
    }
    for ($i = 0; $i -lt $magicBytes.Length; $i++) {
        if ($EncryptedBlob[$i] -ne $magicBytes[$i]) {
            throw "Invalid header magic (not a valid GDRCENC1 rclone.conf.enc file)."
        }
    }
    $iterations = [int](ConvertFrom-BigEndianUInt32 -Buffer $EncryptedBlob -Offset $magicBytes.Length)
    if ($iterations -lt 10000 -or $iterations -gt 10000000) {
        throw "Unsupported KDF iteration count: $iterations"
    }

    $salt = New-Object byte[] $SaltLen
    $iv = New-Object byte[] $IvLen
    $payloadLen = $EncryptedBlob.Length - $MacLen
    $payload = New-Object byte[] $payloadLen
    $expectedTag = New-Object byte[] $MacLen
    $ctLen = $payloadLen - $headerLen
    $ciphertext = New-Object byte[] $ctLen
    $derived = $null
    $encKey = $null
    $macKey = $null

    try {
        [Array]::Copy($EncryptedBlob, $magicBytes.Length + 4, $salt, 0, $SaltLen)
        [Array]::Copy($EncryptedBlob, $magicBytes.Length + 4 + $SaltLen, $iv, 0, $IvLen)
        [Array]::Copy($EncryptedBlob, 0, $payload, 0, $payloadLen)
        [Array]::Copy($EncryptedBlob, $payloadLen, $expectedTag, 0, $MacLen)
        [Array]::Copy($EncryptedBlob, $headerLen, $ciphertext, 0, $ctLen)

        $kdf = New-Object System.Security.Cryptography.Rfc2898DeriveBytes ($PassBytes, $salt, $iterations, [System.Security.Cryptography.HashAlgorithmName]::SHA256)
        try {
            $derived = $kdf.GetBytes($KeyLen * 2)
        } finally {
            $kdf.Dispose()
        }
        $encKey = New-Object byte[] $KeyLen
        $macKey = New-Object byte[] $KeyLen
        [Array]::Copy($derived, 0, $encKey, 0, $KeyLen)
        [Array]::Copy($derived, $KeyLen, $macKey, 0, $KeyLen)

        $hmac = New-Object System.Security.Cryptography.HMACSHA256 (,$macKey)
        try {
            $actualTag = $hmac.ComputeHash($payload)
        } finally {
            $hmac.Dispose()
        }

        if (-not (Test-ConstantTimeBytesEqual -Left $expectedTag -Right $actualTag)) {
            throw "Authentication failed (wrong passphrase or corrupted/tampered file)."
        }

        $aes = [System.Security.Cryptography.Aes]::Create()
        try {
            $aes.KeySize = 256
            $aes.Mode = [System.Security.Cryptography.CipherMode]::CBC
            $aes.Padding = [System.Security.Cryptography.PaddingMode]::PKCS7
            $aes.Key = $encKey
            $aes.IV = $iv
            $decryptor = $aes.CreateDecryptor()
            try {
                $plain = $decryptor.TransformFinalBlock($ciphertext, 0, $ciphertext.Length)
                return ,$plain
            } finally {
                $decryptor.Dispose()
            }
        } finally {
            $aes.Dispose()
        }
    } finally {
        if ($null -ne $derived) { [Array]::Clear($derived, 0, $derived.Length) }
        if ($null -ne $encKey) { [Array]::Clear($encKey, 0, $encKey.Length) }
        if ($null -ne $macKey) { [Array]::Clear($macKey, 0, $macKey.Length) }
        [Array]::Clear($ciphertext, 0, $ciphertext.Length)
        [Array]::Clear($payload, 0, $payload.Length)
    }
}

function Resolve-TargetRcloneConfigPath {
    param([string]$RcloneExe)
    if ($RcloneExe) {
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            $lines = & $RcloneExe config file 2>$null
            if ($LASTEXITCODE -eq 0 -and $lines) {
                $last = ($lines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Select-Object -Last 1).ToString().Trim()
                if (-not [string]::IsNullOrWhiteSpace($last) -and $last -like "*rclone.conf") {
                    return $last
                }
            }
        } finally {
            $ErrorActionPreference = $prevPref
        }
    }
    return (Join-Path $env:APPDATA "rclone\rclone.conf")
}

function Invoke-RestoreRcloneConfMain {
    $scriptDir = Split-Path -Parent $MyInvocation.ScriptName
    if ([string]::IsNullOrWhiteSpace($scriptDir)) { $scriptDir = (Get-Location).Path }

    $encPath = $InputPath
    if ([string]::IsNullOrWhiteSpace($encPath)) {
        $candidates = @(
            (Join-Path $scriptDir "rclone.conf.enc"),
            (Join-Path (Get-Location).Path "rclone.conf.enc"),
            (Join-Path $HOME "Desktop\guardian_cloud_archives\rclone.conf.enc")
        )
        foreach ($c in $candidates) {
            if (Test-Path -LiteralPath $c) { $encPath = $c; break }
        }
    }
    if ([string]::IsNullOrWhiteSpace($encPath) -or -not (Test-Path -LiteralPath $encPath)) {
        Write-Error "Could not find rclone.conf.enc. Place it beside restore_rclone_conf.ps1 or pass -InputPath <path>."
        exit 1
    }

    $rclone = Find-RcloneExe
    $dstPath = if (-not [string]::IsNullOrWhiteSpace($DestinationPath)) { $DestinationPath } else { Resolve-TargetRcloneConfigPath -RcloneExe $rclone }

    if ((Test-Path -LiteralPath $dstPath) -and -not $Force) {
        Write-Error "Destination rclone config already exists at '$dstPath'. Pass -Force to overwrite."
        exit 1
    }

    $sec = Read-Host -Prompt "Enter decryption passphrase for $encPath" -AsSecureString
    $passBytes = $null
    $blob = $null
    $plain = $null
    try {
        $passBytes = ConvertTo-Utf8BytesFromSecureString -SecStr $sec
        $blob = [System.IO.File]::ReadAllBytes($encPath)
        $plain = Unprotect-BytesWithPassphrase -EncryptedBlob $blob -PassBytes $passBytes

        $parent = Split-Path -Parent $dstPath
        if (-not [string]::IsNullOrWhiteSpace($parent) -and -not (Test-Path -LiteralPath $parent)) {
            New-Item -ItemType Directory -Force -Path $parent | Out-Null
        }
        [System.IO.File]::WriteAllBytes($dstPath, $plain)
        Write-Host "Restored rclone config to: $dstPath"
    } finally {
        if ($null -ne $passBytes) { [Array]::Clear($passBytes, 0, $passBytes.Length) }
        if ($null -ne $plain) { [Array]::Clear($plain, 0, $plain.Length) }
        if ($null -ne $blob) { [Array]::Clear($blob, 0, $blob.Length) }
    }

    if ($rclone) {
        Write-Host "Configured remotes (rclone listremotes):"
        & $rclone listremotes
    } else {
        Write-Host "Note: rclone is not installed yet. Install with: winget install --id Rclone.Rclone -e"
    }
}

if ($MyInvocation.InvocationName -ne '.') {
    Invoke-RestoreRcloneConfMain
}
