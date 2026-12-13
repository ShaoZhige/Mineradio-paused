@echo off
rem 3-build.bat - build the NSIS installer locally.
rem Usage: 3-build.bat            release installer
rem       3-build.bat --debug    debug build (still bundles NSIS)
setlocal EnableExtensions
cd /d "%~dp0"

set "TAURI_ARGS=--bundles nsis"
if /i "%~1"=="--debug" set "TAURI_ARGS=--debug --bundles nsis"

call scripts\dev\env.bat
if errorlevel 1 (
  echo [build] FAIL: could not prepare the Rust/MSVC toolchain.
  exit /b 1
)

if not exist "node_modules\@tauri-apps\cli\package.json" (
  echo [build] installing node dependencies: npm ci --ignore-scripts
  call npm ci --ignore-scripts
  if errorlevel 1 (
    echo [build] FAIL: npm ci failed.
    exit /b 1
  )
)

for /f "delims=" %%v in ('node -p "require('./package.json').version"') do set "VER=%%v"
echo [build] Mineradio %VER%
echo [build] npx tauri build %TAURI_ARGS%
call npx tauri build %TAURI_ARGS%
if errorlevel 1 (
  echo [build] FAIL: tauri build failed.
  exit /b 1
)

set "DIR=target\release\bundle\nsis"
if /i "%~1"=="--debug" set "DIR=target\debug\bundle\nsis"
echo.
echo [build] OK. Installer:
for %%f in ("%DIR%\*.exe") do echo   %%~ff
exit /b 0
