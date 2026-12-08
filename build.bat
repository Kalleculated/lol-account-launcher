@echo off
cd /d "%~dp0"
echo Building Warded (first build takes a few minutes)...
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
copy /Y "target\release\warded.exe" "Warded.exe" >nul
echo.
echo Done: "Warded.exe" is in this folder.
start "" "Warded.exe"
pause
