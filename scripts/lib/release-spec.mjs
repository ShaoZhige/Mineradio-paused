// Shared release specification for staging, verification, and CI.
// Keep this list in sync with the runtime lookup in src-tauri/src/p3/misc.rs.

export const STAGE_DIR = 'build/apple-music-native/stage';

// Exactly the runtime files copied into <resources>/apple-music/windows/.
export const COMPANION_FILES = [
  'MineradioAppleMusicCompanion.exe',
  'MineradioAppleMusicCompanion.exe.config',
  'Microsoft.Web.WebView2.Core.dll',
  'Microsoft.Web.WebView2.WinForms.dll',
  'WebView2Loader.dll',
];

// Lower bounds catch placeholders and truncated files. Not hashes: the executable is rebuilt.
export const COMPANION_MIN_SIZE = {
  'MineradioAppleMusicCompanion.exe': 16 * 1024,
  'MineradioAppleMusicCompanion.exe.config': 64,
  'Microsoft.Web.WebView2.Core.dll': 500 * 1024,
  'Microsoft.Web.WebView2.WinForms.dll': 16 * 1024,
  'WebView2Loader.dll': 100 * 1024,
};

export const COMPANION_FORBIDDEN = [
  /\.cs$/,
  /\.csproj$/,
  /\.props$/,
  /\.ps1$/,
  /\.cjs$/,
  /\.pdb$/,
  /^README\.md$/,
  /^Microsoft\.Web\.WebView2\.Wpf\.dll$/,
  /^runtimes(\/|$)/,
];

export const STAGE_MANIFEST = 'stage-manifest.json';

export const REQUIRED_SERVER_FILES = [
  'bdms.js',
  'react-dom.js',
  'react.js',
  'sdk-glue.js',
  'security_host.html',
  'security_seed.html',
];

export const REQUIRED_WORKFLOWS = ['Tauri Windows', 'CodeQL'];

export const FORBIDDEN_UPDATE_PACKAGES = [
  'tauri-plugin-updater',
  'tauri-plugin-process',
  '@tauri-apps/plugin-updater',
  '@tauri-apps/plugin-process',
];

export const FORBIDDEN_LATEST_YML_KEYS = ['files', 'path', 'url', 'sha512'];
