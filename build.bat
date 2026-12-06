@echo off
cd /d "%~dp0"
echo Building Account Launcher (first build takes a few minutes)...
echo.
cargo build --release
if errorlevel 1 (
    echo.
    echo Build failed. If the error mentions link.exe, run:
    echo     rustup default stable-x86_64-pc-windows-gnu
    echo and then double-click build.bat again.
    pause
    exit /b 1
)
copy /Y "target\release\lol-login.exe" "Account Launcher.exe" >nul
echo.
echo Done: "Account Launcher.exe" is in this folder.
start "" "Account Launcher.exe"
pause
