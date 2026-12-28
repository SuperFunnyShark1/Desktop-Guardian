@echo off
setlocal EnableExtensions EnableDelayedExpansion

:: Desktop Guardian — One-Click Windows Installer
:: Double-click this file to build (if needed) and install Desktop Guardian.

title Desktop Guardian Installer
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

:: Detect source repo vs prebuilt release zip (binaries next to install.bat)
set "SOURCE_ARG="
set "NEED_BUILD=0"
if exist "%SCRIPT_DIR%guard-service.exe" (
    set "SOURCE_ARG=-SourceDir "%SCRIPT_DIR:~0,-1%""
) else if exist "%SCRIPT_DIR%Cargo.toml" (
    if not exist "%SCRIPT_DIR%target\release\guard-service.exe" set "NEED_BUILD=1"
    if not exist "%SCRIPT_DIR%target\release\guard-watchdog.exe" set "NEED_BUILD=1"
    if not exist "%SCRIPT_DIR%target\release\guard-client.exe" set "NEED_BUILD=1"
    if not exist "%SCRIPT_DIR%target\release\guard-tray.exe" set "NEED_BUILD=1"
    if not exist "%SCRIPT_DIR%target\release\guard-gui.exe" set "NEED_BUILD=1"
) else (
    echo [ERROR] Could not find Desktop Guardian executables or Cargo.toml in "%SCRIPT_DIR%".
    pause
    exit /b 1
)

echo ========================================================
echo   Desktop Guardian Installer (with YouTube AI Guard)
echo ========================================================
echo.
echo Choose installation mode:
echo   [1] Standard Install (Recommended)
echo       - Hosts, DoH, SafeSearch, Anti-Tor, Steam CEF, YouTube AI Guard
echo   [2] Standard + Safe DNS (CleanBrowsing Adult Filter)
echo   [3] Full Hardened Install (Safe DNS + ACL/Service Lockdown)
echo   [4] Dry-Run Preview (No system changes)
echo.
set "MODE=1"
set /p "MODE=Enter choice [1-4] (default 1): "
if "%MODE%"=="" set "MODE=1"

set "INSTALL_FLAGS=-Enforce -Start -EnableSafeSearch -LaunchTray"
if "%MODE%"=="1" (
    set "INSTALL_FLAGS=-Enforce -Start -EnableSafeSearch -LaunchTray"
) else if "%MODE%"=="2" (
    set "INSTALL_FLAGS=-Enforce -Start -EnableSafeDns -EnableSafeSearch -LaunchTray"
) else if "%MODE%"=="3" (
    set "INSTALL_FLAGS=-Enforce -Start -EnableSafeDns -EnableSafeSearch -Harden -LaunchTray"
) else if "%MODE%"=="4" (
    set "INSTALL_FLAGS=-DryRun -Enforce -Start -EnableSafeSearch"
) else (
    echo [ERROR] Invalid choice: %MODE%
    pause
    exit /b 1
)

:: Build release binaries if running from source and binaries are missing
if "%NEED_BUILD%"=="1" (
    echo.
    echo Release binaries not found. Building Desktop Guardian...
    where cargo >nul 2>&1
    if errorlevel 1 (
        echo [ERROR] Rust/cargo not found on PATH.
        echo Install Rust from https://rustup.rs/ or download a prebuilt release zip.
        pause
        exit /b 1
    )

    where link.exe >nul 2>&1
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

    cargo build --release --workspace
    if errorlevel 1 (
        echo.
        echo [ERROR] Build failed. Review the compiler output above.
        pause
        exit /b 1
    )
)

echo.
echo Running scripts\install.ps1 %SOURCE_ARG% %INSTALL_FLAGS%
echo.
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%INSTALL_PS1%" %SOURCE_ARG% %INSTALL_FLAGS%
set "EXIT_CODE=%ERRORLEVEL%"

echo.
if "%EXIT_CODE%"=="0" (
    echo ========================================================
    echo   Desktop Guardian setup finished successfully!
    echo ========================================================
) else (
    echo ========================================================
    echo   Setup exited with error code %EXIT_CODE%.
    echo ========================================================
)
echo.
pause
exit /b %EXIT_CODE%
