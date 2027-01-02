var DEVELOPMENT_LOCKED_FX = {};
function isDevelopmentLockedFx(key) {
  return !!DEVELOPMENT_LOCKED_FX[key];
}
function normalizeDevelopmentLockedFxState() {
  if (!fx) return;
  Object.keys(DEVELOPMENT_LOCKED_FX).forEach(function (key) {
    if (DEVELOPMENT_LOCKED_FX[key]) fx[key] = false;
  });
}
function readSavedPlaybackVisualPreset() {
  try {
    var raw = readCurrentFxAutosaveRaw();
    if (!Object.prototype.hasOwnProperty.call(raw, 'preset')) return fxDefaults.preset;
    var savedPreset = clampRange(Number(raw.preset) || 0, 0, MAX_VISUAL_PRESET_INDEX);
    if (savedPreset === 3 && raw.visualPresetSchema !== VISUAL_PRESET_SCHEMA) savedPreset = 5;
    return savedPreset;
  } catch (e) {
    return fxDefaults.preset;
  }
}
var playbackVisualPreset = readSavedPlaybackVisualPreset();
var startupVisualPreviewActive = false;
// fx 真值由 store/fx.js 持有（classic 侧经 js/legacy/bridge.js 的 window.fx 访问器读写）。
// 在原来的 `var fx = Object.assign({}, fxDefaults, readSavedLyricLayout())` 位置原样初始化：
// initStoreFx() 在 features/fx/save-read.js 里按「默认值 + 存档归一化结果」装配并 setFx()。
// 放在这里而不是 bridge 安装时，是为了保证 00d 的用户配置回填、00b 的 customLyricFonts 已经跑过。
// The fx truth lives in store/fx.js; initStoreFx() assembles it at the exact point where the old
// `var fx = ...` used to run, so every earlier classic module has already initialised its stores.
initStoreFx();
normalizeDevelopmentLockedFxState();
// 自动节奏分析的总开关（设置项见 fxDefaults.beatAnalysis）。判据只认显式 true：读旧存档或别人
// 的分享码时这个键可能不存在，缺键必须落回「关闭」——写成 `!== false` 会让缺键变成开启，
// 「默认关闭」就名存实亡。放在这里是因为它读的 fx 就在上面，且本模块早于 03-beat 加载。
// The master predicate for automatic beat analysis. Only an explicit true counts: the key can be
// absent when loading an older archive or someone else's share code, and a missing key must fall
// back to off — `!== false` would silently turn the default off-switch into an on-switch. It lives
// here because fx is declared above and this module loads before 03-beat.
function beatAnalysisEnabled() {
  return !!(typeof fx !== 'undefined' && fx && fx.beatAnalysis === true);
}
function clampPlaylistPanelFxSettings() {
  if (!fx) return;
  fx.playlistPanelGlassBlur = Math.round(clampRange(fx.playlistPanelGlassBlur == null ? fxDefaults.playlistPanelGlassBlur : Number(fx.playlistPanelGlassBlur), 14, 60));
  fx.playlistPanelGlassDensity = clampRange(fx.playlistPanelGlassDensity == null ? fxDefaults.playlistPanelGlassDensity : Number(fx.playlistPanelGlassDensity), 0.55, 1);
  fx.playlistPanelOpenDuration = clampRange(fx.playlistPanelOpenDuration == null ? fxDefaults.playlistPanelOpenDuration : Number(fx.playlistPanelOpenDuration), 0.08, 0.72);
  fx.playlistPanelCloseDuration = clampRange(fx.playlistPanelCloseDuration == null ? fxDefaults.playlistPanelCloseDuration : Number(fx.playlistPanelCloseDuration), 0.06, 0.48);
}
function playlistPanelAlphaVars(density) {
  density = clampRange(Number(density) || fxDefaults.playlistPanelGlassDensity, 0.55, 1);
  return {
    sticky1: clampRange(0.52 + density * 0.46, 0.55, 0.98),
    sticky2: clampRange(0.46 + density * 0.48, 0.50, 0.94),
    sticky3: clampRange(0.28 + density * 0.56, 0.36, 0.84),
    toolbar1: clampRange(0.48 + density * 0.46, 0.52, 0.94),
    toolbar2: clampRange(0.42 + density * 0.46, 0.46, 0.88),
    toolbar3: clampRange(0.24 + density * 0.48, 0.30, 0.74)
  };
}
function setPlaylistPanelCssVar(name, value) {
  document.documentElement.style.setProperty(name, value);
  var panel = document.getElementById('playlist-panel');
  if (panel) panel.style.setProperty(name, value);
}
function applyPlaylistPanelFxSettings() {
  clampPlaylistPanelFxSettings();
  var blur = fx && isFinite(fx.playlistPanelGlassBlur) ? fx.playlistPanelGlassBlur : fxDefaults.playlistPanelGlassBlur;
  var density = fx && isFinite(fx.playlistPanelGlassDensity) ? fx.playlistPanelGlassDensity : fxDefaults.playlistPanelGlassDensity;
  var openMs = Math.round((fx && isFinite(fx.playlistPanelOpenDuration) ? fx.playlistPanelOpenDuration : fxDefaults.playlistPanelOpenDuration) * 1000);
  var closeMs = Math.round((fx && isFinite(fx.playlistPanelCloseDuration) ? fx.playlistPanelCloseDuration : fxDefaults.playlistPanelCloseDuration) * 1000);
  var alphas = playlistPanelAlphaVars(density);
  setPlaylistPanelCssVar('--mineradio-playlist-panel-open-ms', openMs + 'ms');
  setPlaylistPanelCssVar('--mineradio-playlist-panel-close-ms', closeMs + 'ms');
  setPlaylistPanelCssVar('--playlist-panel-open-ms', openMs + 'ms');
  setPlaylistPanelCssVar('--playlist-panel-close-ms', closeMs + 'ms');
  setPlaylistPanelCssVar('--playlist-sticky-blur', blur + 'px');
  setPlaylistPanelCssVar('--playlist-toolbar-blur', Math.round(clampRange(blur * 0.74, 12, 46)) + 'px');
  setPlaylistPanelCssVar('--playlist-sticky-a1', alphas.sticky1.toFixed(3));
  setPlaylistPanelCssVar('--playlist-sticky-a2', alphas.sticky2.toFixed(3));
  setPlaylistPanelCssVar('--playlist-sticky-a3', alphas.sticky3.toFixed(3));
  setPlaylistPanelCssVar('--playlist-toolbar-a1', alphas.toolbar1.toFixed(3));
  setPlaylistPanelCssVar('--playlist-toolbar-a2', alphas.toolbar2.toFixed(3));
  setPlaylistPanelCssVar('--playlist-toolbar-a3', alphas.toolbar3.toFixed(3));
}
applyPlaylistPanelFxSettings();

// 窗口外壳的圆角（issue #6）：写一个 CSS 变量，两处用到它的样式（外壳自己的 border-radius /
// clip-path、壁纸层的裁剪）都跟着走；主进程那边的原生壁纸窗口读同一份存档里的值。
// 0 是合法值（直角），所以不能把 0 当成"没设置"用 || 兜底。
// The shell radius (issue #6) is a single CSS variable consumed by both the shell and the
// wallpaper layer; the native wallpaper window reads the same saved value in the main process.
// Zero is a legal value, so it must not be treated as "unset" by a || fallback.
function windowCornerRadiusValue() {
  var raw = fx && fx.windowCornerRadius != null ? Number(fx.windowCornerRadius) : NaN;
  if (!isFinite(raw)) raw = Number(fxDefaults.windowCornerRadius) || 0;
  return Math.max(0, Math.min(120, Math.round(raw)));
}

function applyWindowCornerRadius() {
  var radius = windowCornerRadiusValue();
  document.documentElement.style.setProperty('--desktop-shell-radius', radius + 'px');
  // 半径变了要重建裁剪掩码，否则窗口化态会沿用旧圆角（和全屏切换那次是同一个坑）。
  if (typeof scheduleDesktopWindowCornerClipRefresh === 'function') scheduleDesktopWindowCornerClipRefresh();
  // 原生 WE 壁纸窗口在主进程裁剪，走专用 IPC 把值同步过去；离线打开 index.html 时没有 API，跳过即可。
  try {
    var api = window.desktopWindow;
    if (api && typeof api.setWindowCornerRadius === 'function') api.setWindowCornerRadius(radius);
  } catch (_error) { }
  return radius;
}

applyWindowCornerRadius();
