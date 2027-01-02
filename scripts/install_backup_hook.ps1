param(
    [switch]$Uninstall,
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir
$HookPath = Join-Path $RepoRoot ".git\hooks\post-commit"
$BackupScript = (Join-Path $ScriptDir "backup_repo.ps1")
$Marker = "# desktop-android-guardian-auto-backup"

if ($Uninstall) {
    if (-not (Test-Path -LiteralPath $HookPath)) {
        Write-Host "No post-commit hook found at $HookPath."
        exit 0
    }
    $existing = Get-Content -Raw -LiteralPath $HookPath
    if ($existing -notlike "*$Marker*") {
        Write-Warning "post-commit hook at $HookPath was not installed by this script. Refusing to delete."
        exit 1
    }
    Remove-Item -LiteralPath $HookPath -Force
    Write-Host "Removed auto-backup post-commit hook."
    exit 0
}

if ((Test-Path -LiteralPath $HookPath) -and -not $Force) {
    $existing = Get-Content -Raw -LiteralPath $HookPath
    if ($existing -notlike "*$Marker*") {
        Write-Error "An existing post-commit hook is already present at $HookPath. Pass -Force to overwrite."
        exit 1
    }
}

$hookDir = Split-Path -Parent $HookPath
New-Item -ItemType Directory -Force -Path $hookDir | Out-Null

$winScriptPath = $BackupScript.Replace('\', '/')
$hookBody = @"
#!/bin/sh
$Marker
# Non-fatal: warns if offline or rclone unavailable, never blocks git commits.
if command -v powershell.exe >/dev/null 2>&1; then
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$winScriptPath" -NonBlocking || echo "[backup hook] Warning: repo backup did not complete (commit succeeded)."
fi
exit 0
"@
$hookBodyLf = ($hookBody -replace "`r`n", "`n") + "`n"
[System.IO.File]::WriteAllText($HookPath, $hookBodyLf, [System.Text.UTF8Encoding]::new($false))
Write-Host "Installed non-fatal post-commit hook at $HookPath"
Write-Host "It runs: scripts\backup_repo.ps1 -NonBlocking (never blocks commits when offline)."
Write-Host "To remove later: powershell -ExecutionPolicy Bypass -File .\scripts\install_backup_hook.ps1 -Uninstall"
exit 0
