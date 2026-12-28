@echo off
cd /d "%~dp0"
where cargo >nul 2>nul
if errorlevel 1 (
  echo Rust is not installed. Get it from https://rustup.rs, accept the defaults,
  echo including the Visual Studio build tools, then run this file again.
  pause
  exit /b 1
)
:check
tasklist /fi "imagename eq QuietMic.exe" 2>nul | find /i "QuietMic.exe" >nul
if not errorlevel 1 (
  echo Quiet Mic is open. Close it, then press any key.
  pause >nul
  goto check
)
cargo build --release --locked
if errorlevel 1 (
  echo The build failed. Copy the red text above and send it to Claude.
  pause
  exit /b 1
)
copy /y "target\release\QuietMic.exe" "QuietMic.exe" >nul
echo Done. QuietMic.exe is in this folder.
pause
