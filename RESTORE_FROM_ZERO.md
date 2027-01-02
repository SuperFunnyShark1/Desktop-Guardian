# Restore From Zero — Desktop Guardian

Quick checklist for restoring **Desktop Guardian** on a brand-new Windows 11 PC using `rclone` backups in `gdrive:GuardianAssets` (primary) and `onedrive:GuardianAssets` (latest-only overwrite).

## 1. Install `rclone` and Restore Encrypted Config

```powershell
winget install --id Rclone.Rclone -e
```

Download `rclone.conf.enc` and `restore_rclone_conf.ps1` from Google Drive or OneDrive (`GuardianAssets/`), then run:

```powershell
powershell -ExecutionPolicy Bypass -File .\restore_rclone_conf.ps1
```

## 2. Clone the Repository (GitHub or Offline Bundle)

```powershell
git clone https://github.com/SuperFunnyShark1/Desktop-Guardian.git
# Or from the backed-up git bundle:
# rclone copyto gdrive:GuardianAssets/desktop-guardian-repo.bundle .\desktop-guardian-repo.bundle
# git clone .\desktop-guardian-repo.bundle Desktop-Guardian
```

## 3. Restore Gitignored Assets

Includes `catguard_pipeline/bundle/*.onnx`, `onnxruntime.dll`, Opus-MT translation `.onnx`, `challenges/{audio,artworks,stt_models}`, and `subtitles/it_en_lexicon.sqlite`:

```powershell
cd Desktop-Guardian
powershell -ExecutionPolicy Bypass -File .\scripts\restore_assets.ps1
```

(`install.bat` / `scripts\install.ps1` runs this automatically if any required asset is missing; pass `-SkipRestoreAssets` to skip.)

## 4. Build Prerequisites (When Installing From Source)

```powershell
winget install --id Rustlang.Rustup -e
rustup default stable-x86_64-pc-windows-msvc
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

## 5. Install & Manual Steps

- Double-click **`install.bat`** (approve the **UAC prompt**).
- For **Italian Subtitles**, load `C:\Program Files\Desktop Guardian\extension\chromium` once via **Load unpacked** in your Chromium browser.

## Day-to-Day Backup Commands

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\pack_assets.ps1          # pack + upload changed assets
powershell -ExecutionPolicy Bypass -File .\scripts\backup_repo.ps1          # create + upload git bundle
powershell -ExecutionPolicy Bypass -File .\scripts\install_backup_hook.ps1  # optional non-fatal post-commit hook
powershell -ExecutionPolicy Bypass -File .\scripts\backup_rclone_conf.ps1   # encrypt + upload rclone.conf.enc
```
