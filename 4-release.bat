@echo off
rem 4-release.bat - cut a local release: verify version, build installer,
rem tag v<version>, push branch + tag, then (optionally) create the GitHub release.
rem Usage: 4-release.bat             full release
rem       4-release.bat --dry-run    checks only, no build/tag/push
setlocal EnableExtensions
cd /d "%~dp0"

set "DRYRUN="
if /i "%~1"=="--dry-run" set "DRYRUN=1"

for /f "delims=" %%v in ('node -p "require('./package.json').version"') do set "VER=%%v"
echo [release] Mineradio %VER%

call node scripts\check-versions.mjs
if errorlevel 1 (
  echo [release] FAIL: version metadata is inconsistent.
  exit /b 1
)

for /f "delims=" %%b in ('git rev-parse --abbrev-ref HEAD') do set "BRANCH=%%b"
echo [release] branch: %BRANCH%

git diff --quiet
if errorlevel 1 (
  echo [release] FAIL: working tree has uncommitted changes.
  exit /b 1
)
git diff --cached --quiet
if errorlevel 1 (
  echo [release] FAIL: there are staged but uncommitted changes.
  exit /b 1
)

git rev-parse "v%VER%" >nul 2>nul
if not errorlevel 1 (
  echo [release] FAIL: tag v%VER% already exists.
  exit /b 1
)

if defined DRYRUN (
  echo [release] dry-run: would build with 3-build.bat, create tag v%VER%,
  echo [release] dry-run: push %BRANCH% + tag, and create the GitHub release.
  exit /b 0
)

call "%~dp03-build.bat"
if errorlevel 1 (
  echo [release] FAIL: build failed.
  exit /b 1
)

echo [release] creating tag v%VER% ...
git tag -a "v%VER%" -m "Mineradio v%VER%"
if errorlevel 1 (
  echo [release] FAIL: git tag failed.
  exit /b 1
)

echo [release] pushing %BRANCH% and v%VER% ...
git -c credential.helper=wincred push origin %BRANCH%
if errorlevel 1 (
  echo [release] FAIL: push branch failed.
  exit /b 1
)
git -c credential.helper=wincred push origin "v%VER%"
if errorlevel 1 (
  echo [release] FAIL: push tag failed.
  exit /b 1
)

set "SETUP=target\release\bundle\nsis\Mineradio_%VER%_x64-setup.exe"
where gh >nul 2>nul
if errorlevel 1 (
  echo.
  echo [release] gh CLI not found. Finish manually: create GitHub release v%VER%,
  echo [release] attach: %SETUP%
  exit /b 0
)
echo [release] creating GitHub release v%VER% via gh ...
gh release create "v%VER%" "%SETUP%" --title "Mineradio v%VER%" --generate-notes
if errorlevel 1 (
  echo [release] WARN: gh release create failed; tag is pushed, create the release manually.
  exit /b 1
)
echo [release] OK.
exit /b 0
