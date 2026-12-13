@echo off
rem 1-check.bat - environment preflight + full local gate.
rem Usage: 1-check.bat
setlocal EnableExtensions
cd /d "%~dp0"

echo [check] repo: %CD%

where node >nul 2>nul
if errorlevel 1 (
  echo [check] FAIL: Node.js 22+ is not in PATH.
  exit /b 1
)
for /f "delims=" %%v in ('node -p "process.versions.node.split('.')[0]"') do set "NODE_MAJOR=%%v"
if not defined NODE_MAJOR set "NODE_MAJOR=0"
if %NODE_MAJOR% LSS 22 echo [check] WARN: Node.js 22+ is recommended; found major %NODE_MAJOR%.

call scripts\dev\env.bat
if errorlevel 1 (
  echo [check] FAIL: could not prepare the Rust/MSVC toolchain.
  exit /b 1
)
echo [check] cargo: %CARGO_BIN%

reg query "HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" /v pv >nul 2>nul
if errorlevel 1 (
  echo [check] WARN: WebView2 runtime not found in HKLM. The NSIS installer bootstraps it.
) else (
  echo [check] WebView2 runtime: found
)

echo.
echo [check] running gate: fmt / clippy / test / doc / build / version / notice
set "CARGO=%CARGO_BIN%"
call node scripts\gate.js
set "RC=%ERRORLEVEL%"
echo.
if %RC% NEQ 0 (
  echo [check] FAILED - per-step logs: node_modules\.cache\gate-logs
) else (
  echo [check] OK
)
exit /b %RC%
