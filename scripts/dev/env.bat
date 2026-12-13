@echo off
rem Shared developer environment for check / run / build / release scripts.
rem - Prefer the rustup cargo shim when cargo is not on PATH.
rem - Plain cmd.exe windows usually lack MSVC link.exe; import the VS build
rem   environment via vswhere so the msvc Rust toolchain can link.

if defined MR_ENV_READY exit /b 0
set "MR_ENV_READY=1"

set "CARGO_BIN=cargo"
where cargo >nul 2>nul
if errorlevel 1 if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "CARGO_BIN=%USERPROFILE%\.cargo\bin\cargo.exe"

where link.exe >nul 2>nul
if not errorlevel 1 goto :cargo_check

set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" goto :cargo_check
set "VSPATH="
for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSPATH=%%i"
if not defined VSPATH goto :cargo_check
if not exist "%VSPATH%\VC\Auxiliary\Build\vcvars64.bat" goto :cargo_check
call "%VSPATH%\VC\Auxiliary\Build\vcvars64.bat" >nul 2>nul

:cargo_check
exit /b 0
