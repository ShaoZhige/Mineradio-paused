@echo off
rem 2-run.bat - build and start the desktop shell from source.
rem Usage: 2-run.bat            debug build + run
rem       2-run.bat --release  release build + run
setlocal EnableExtensions
cd /d "%~dp0"

set "PROFILE=debug"
set "CARGO_ARGS="
if /i "%~1"=="--release" (
  set "PROFILE=release"
  set "CARGO_ARGS=--release"
)

call scripts\dev\env.bat
if errorlevel 1 (
  echo [run] FAIL: could not prepare the Rust/MSVC toolchain.
  exit /b 1
)

echo [run] building mineradio-desktop (%PROFILE%)...
"%CARGO_BIN%" build -p mineradio-desktop %CARGO_ARGS%
if errorlevel 1 (
  echo [run] FAIL: cargo build failed.
  exit /b 1
)

set "EXE=target\%PROFILE%\mineradio-desktop.exe"
if not exist "%EXE%" (
  echo [run] FAIL: %EXE% not found.
  exit /b 1
)
echo [run] starting %EXE% ... close the window to return here.
"%EXE%"
set "RC=%ERRORLEVEL%"
echo [run] exited with code %RC%.
exit /b %RC%
