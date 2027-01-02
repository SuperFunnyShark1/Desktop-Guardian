@echo off
setlocal EnableExtensions EnableDelayedExpansion

:: Desktop Guardian — One-Click Windows Installer & In-Place Updater
:: Double-click this file to install Desktop Guardian or update an existing installation.

title Desktop Guardian Installer & Updater
cd /d "%~dp0"

:: Auto-elevate via UAC if not already running as Administrator
net session >nul 2>&1
if errorlevel 1 (
    echo Requesting Administrator privileges...
    powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
    exit /b %ERRORLEVEL%
)

set "SCRIPT_DIR=%~dp0"
set "INSTALL_PS1=%SCRIPT_DIR%scripts\install.ps1"
if not exist "%INSTALL_PS1%" (
    echo [ERROR] Could not find "%INSTALL_PS1%".
    echo Make sure install.bat stays in the Desktop Guardian folder.
    pause
    exit /b 1
)

set "IS_PREBUILT=0"
set "SOURCE_ARG="
if exist "%SCRIPT_DIR%guard-service.exe" (
    set "IS_PREBUILT=1"
    set "SOURCE_ARG=-SourceDir "%SCRIPT_DIR:~0,-1%""
) else if not exist "%SCRIPT_DIR%Cargo.toml" (
    echo [ERROR] Could not find Desktop Guardian executables or Cargo.toml in "%SCRIPT_DIR%".
    pause
    exit /b 1
)

echo ========================================================================
echo   Desktop Guardian — Install / Update (automatically updates in place)
echo ========================================================================
echo.
echo Choose installation version (everything included; keeps your settings):
echo.
echo   [1] User Version — Full Protection (Recommended)
echo       - Blocks YouTube (AI + 40m/6h) + Steam (40m/6h) + Web/SafeDNS + Italian Subtitles
echo       - Clean user build (no developer buttons or dev-skip shortcuts)
echo.
echo   [2] User Version — No YouTube / Steam Blocking
echo       - Blocks Web/SafeDNS/SafeSearch/Anti-Tor + Italian Subtitles AI
echo       - Does NOT block YouTube videos or Steam games
echo       - Clean user build (no developer buttons or dev-skip shortcuts)
echo.
echo   [3] Developer Version — Full Protection + Dev Tools
echo       - Blocks YouTube + Steam + Web/SafeDNS + Italian Subtitles
echo       - Includes developer test tools and [DEV TEST] skip button
echo.
set "MODE=1"
set /p "MODE=Enter choice [1-3] (default 1): "
if "%MODE%"=="" set "MODE=1"

set "FINAL_USER=1"
set "INSTALL_FLAGS=-Upgrade -FinalUser -Enforce -Start -EnableSafeDns -EnableSafeSearch -LaunchTray"
if "%MODE%"=="1" (
    set "FINAL_USER=1"
    set "INSTALL_FLAGS=-Upgrade -FinalUser -Enforce -Start -EnableSafeDns -EnableSafeSearch -LaunchTray"
) else if "%MODE%"=="2" (
    set "FINAL_USER=1"
    set "INSTALL_FLAGS=-Upgrade -FinalUser -NoYoutubeSteamBlocking -Enforce -Start -EnableSafeDns -EnableSafeSearch -LaunchTray"
) else if "%MODE%"=="3" (
    set "FINAL_USER=0"
    set "INSTALL_FLAGS=-Upgrade -Enforce -Start -EnableSafeDns -EnableSafeSearch -LaunchTray"
) else (
    echo [ERROR] Invalid choice: %MODE%
    pause
    exit /b 1
)

:: Always run incremental cargo build when installing/updating from source so
:: the latest code changes are compiled before copying binaries.
if "%IS_PREBUILT%"=="0" (
    echo.
    if "%FINAL_USER%"=="1" (
        echo Building latest Final User Version ^(no developer buttons or dev-skip^)...
    ) else (
        echo Building latest Developer Version...
    )
    where cargo >nul 2>&1
    if errorlevel 1 (
        echo [ERROR] Rust/cargo not found on PATH.
        echo Install Rust:
        echo   winget install --id Rustlang.Rustup -e
        echo   rustup default stable-x86_64-pc-windows-msvc
        echo Or download a prebuilt release zip.
        pause
        exit /b 1
    )

    rustup target list --installed | findstr /I /C:"x86_64-pc-windows-msvc" >nul 2>&1
    if errorlevel 1 (
        echo [ERROR] Rust target x86_64-pc-windows-msvc is not installed.
        echo Run:
        echo   rustup toolchain install stable-x86_64-pc-windows-msvc
        echo   rustup default stable-x86_64-pc-windows-msvc
        pause
        exit /b 1
    )

    where cl.exe >nul 2>&1
    if errorlevel 1 (
        set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
        if exist "!VSWHERE!" (
            for /f "usebackq tokens=*" %%i in (`"!VSWHERE!" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do (
                set "VS_PATH=%%i"
            )
            if defined VS_PATH if exist "!VS_PATH!\VC\Auxiliary\Build\vcvars64.bat" (
                echo Loading Visual Studio Build Tools environment...
                call "!VS_PATH!\VC\Auxiliary\Build\vcvars64.bat" >nul
            )
        )
    )

    where cl.exe >nul 2>&1
    if errorlevel 1 (
        echo [ERROR] MSVC compiler ^(cl.exe^) not found. Visual Studio 2022 Build Tools is required to build guard-gui.exe ^(local-stt^).
        echo Install it with:
        echo   winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
        pause
        exit /b 1
    )

    if "%FINAL_USER%"=="1" (
        cargo build --release --workspace --features shared/final-user --target-dir "%SCRIPT_DIR%target\final-user"
    ) else (
        cargo build --release --workspace
    )
    if errorlevel 1 (
        echo.
        echo [ERROR] Build failed. Review the compiler output above.
        pause
        exit /b 1
    )
)

echo.
echo Running scripts\install.ps1 %SOURCE_ARG% %INSTALL_FLAGS% %*
echo.
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%INSTALL_PS1%" %SOURCE_ARG% %INSTALL_FLAGS% %*
set "EXIT_CODE=%ERRORLEVEL%"

echo.
if "%EXIT_CODE%"=="0" (
    echo ========================================================================
    echo   Desktop Guardian install/update finished successfully!
    echo ========================================================================
) else (
    echo ========================================================================
    echo   Setup exited with error code %EXIT_CODE%.
    echo ========================================================================
)
echo.
pause
exit /b %EXIT_CODE%
