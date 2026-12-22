// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
function wallpaperEngineLibraryText(key, fallback, params) {
  var i18n = (typeof window !== 'undefined' && window.MineradioI18n) || null;
  var text = i18n && typeof i18n.t === 'function' ? i18n.t(key, params) : '';
  if (text && text !== key) {
    if (params && typeof params === "object") {
      Object.keys(params).forEach(function (field) {
        text = text.split('{' + field + '}').join(String(params[field]));
      });
    }
    return text;
  }
  if (fallback == null) return key;
  var out = String(fallback);
  if (params && typeof params === "object") {
    Object.keys(params).forEach(function (field) {
      out = out.split('{' + field + '}').join(String(params[field]));
    });
  }
  return out;
}
var WALLPAPER_ENGINE_SELECTION_STORE_KEY = 'mineradio-wallpaper-engine-selection-v1';
var WALLPAPER_ENGINE_HIDDEN_STORE_KEY = 'mineradio-wallpaper-engine-hidden-v1';
var WALLPAPER_ENGINE_FAVORITE_STORE_KEY = 'mineradio-wallpaper-engine-favorites-v1';
var WALLPAPER_ENGINE_AUDIO_MUTED_STORE_KEY = 'mineradio-wallpaper-engine-audio-muted-v1';
var wallpaperEngineProjects = [];
var wallpaperEngineLibrarySnapshot = null;
var wallpaperEngineMediaToken = '';
var wallpaperEngineLibraryBusy = false;
var wallpaperEngineLayerToken = 0;
var wallpaperEnginePreviewObserver = null;
var wallpaperEngineSearchRenderTimer = 0;
var wallpaperEnginePreviewScrollTimer = 0;
var wallpaperEngineSwitchTimer = 0;
var wallpaperEngineWarmupTimer = 0;
var wallpaperEngineVideoRetryTimer = 0;
var wallpaperEngineFirstFrameWait = null;
var wallpaperEngineCaptureStream = null;
var wallpaperEnginePreparedCaptureStreams = new Map();
var wallpaperEngineGlassCaptureStream = null;
var wallpaperEnginePreparedGlassCaptureStreams = new Map();
var wallpaperEngineGlassCaptureToken = 0;
var wallpaperEngineGlassCaptureRetryTimer = 0;
var wallpaperEngineGlassCaptureRetryAttempt = 0;
var wallpaperEngineCaptureMode = '';
// 捕获渲染的"这一轮已回退过"标记：失败一次就退回原生，别在 5 秒一圈的重启里死循环。
// One-shot fallback flag: after a capture failure this round, go native instead of looping.
var wallpaperEngineCaptureRenderFallback = false;
var wallpaperEngineNativeSessionId = '';
var wallpaperEngineHostBoundsRestartTimer = 0;
var wallpaperEngineHostBoundsUnsubscribe = null;
var wallpaperEngineHostBoundsPreparing = false;
// 主进程在最小化时发来 hold：本次隐藏不拆台，原生表面保持原样渲染。渲染进程必须跳过自己的
// visibilitychange 拆台，否则会把刚保留的会话停掉，恢复时只能整轮重启。
// Main sends `hold` for a minimize: the native surface stays alive, so the renderer must skip its
// own visibilitychange teardown or the restore can only restart the whole Scene.
var wallpaperEngineHostResidentHold = false;
var wallpaperEngineDesktopPreviewActive = false;
var wallpaperEngineDesktopPreviewUsesAsset = false;
var wallpaperEngineHostRecoveryInFlight = false;
var wallpaperEngineHostRecoveryAttempt = 0;
var wallpaperEngineHostRecoveryRetryTimer = 0;
var wallpaperEngineFreezeReleaseTimer = 0;
var wallpaperEngineFreezeGeneration = 0;
var wallpaperEngineFreezeVisible = false;
var wallpaperEngineCaptureViewportScaleX = 1;
var wallpaperEngineCaptureViewportScaleY = 1;
var wallpaperEnginePointerActivityTimer = 0;
var wallpaperEnginePointerActivityLastSentAt = 0;
var wallpaperEnginePointerActivityLatestX = 32768;
var wallpaperEnginePointerActivityLatestY = 32768;
var wallpaperEnginePointerActivityHasPoint = false;
var wallpaperEngineRenderLimit = 240;
var wallpaperEngineRuntimeError = '';
// 原生实时运行失败后的自动补试：只在"关窗还在收尾"这类瞬态失败上补一次，避免用户
// 什么都不做就掉到封面图。计数在用户主动激活和真正跑起来时清零。
// One automatic re-attempt after a transient native failure (a pop-out still tearing down),
// so a single hiccup does not drop the user onto the cover art. The counter resets on an
// explicit activation and whenever the native scene actually comes up.
var wallpaperEngineNativeAutoRetryTimer = 0;
var wallpaperEngineNativeAutoRetryUsed = 0;
// 视频壁纸的内置 <video> 解码失败后改交给 WE 引擎，只升级一次：引擎再失败就走项目预览，
// 不能来回换播放器把界面拖进死循环。
// A failed built-in <video> decode upgrades to the WE engine exactly once; if the engine
// fails too we fall back to the project preview instead of ping-ponging between players.
var wallpaperEngineMediaNativeFallbackUsed = 0;
var WALLPAPER_ENGINE_NATIVE_AUTO_RETRY_DELAY_MS = 1200;
var wallpaperEngineProjectDetailsId = '';
var wallpaperEngineVisualSettingsTimer = 0;
var WALLPAPER_ENGINE_SWITCH_FADE_MS = 440;
var WALLPAPER_ENGINE_RENDER_BATCH = 240;
var WALLPAPER_ENGINE_PREPARED_STREAM_TTL_MS = 12000;
var WALLPAPER_ENGINE_FIRST_FRAME_TIMEOUT_MS = 8000;
var WALLPAPER_ENGINE_FREEZE_FADE_MS = 180;
var WALLPAPER_ENGINE_HOST_RECOVERY_MAX_ATTEMPTS = 3;
var WALLPAPER_ENGINE_POINTER_ACTIVITY_INTERVAL_MS = 8;

function cancelWallpaperEnginePointerActivity() {
  if (wallpaperEnginePointerActivityTimer) clearTimeout(wallpaperEnginePointerActivityTimer);
  wallpaperEnginePointerActivityTimer = 0;
  wallpaperEnginePointerActivityLastSentAt = 0;
}

function wallpaperEnginePointerActivityReady() {
  // A native WE source is briefly aligned over the Electron host while the
  // capture stream is prepared. Chromium can keep Page Visibility hidden
  // after that source is parked even though the real Mineradio window is
  // visible. Desktop sessions therefore trust the main-process window state;
  // browser fallback still resolves to document.hidden.
  if (!wallpaperEngineDesktopHostIsVisible()
    || wallpaperEngineHostBoundsPreparing
    || !wallpaperEngineSelection.active
    || wallpaperEngineSelection.kind !== 'engine'
    || !/^[a-f0-9]{24}$/i.test(String(wallpaperEngineNativeSessionId || ''))
    || !wallpaperEngineCaptureStream) return false;
  var layer = document.getElementById('wallpaper-engine-layer');
  return !!(layer && layer.classList.contains('engine-ready'));
}

function flushWallpaperEnginePointerActivity() {
  wallpaperEnginePointerActivityTimer = 0;
  if (!wallpaperEnginePointerActivityHasPoint || !wallpaperEnginePointerActivityReady()) return;
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.reportWallpaperEnginePointerActivity !== 'function') return;
  wallpaperEnginePointerActivityLastSentAt = typeof performance !== 'undefined' && performance.now
    ? performance.now() : Date.now();
  try {
    api.reportWallpaperEnginePointerActivity({
      sessionId: String(wallpaperEngineNativeSessionId || ''),
      xUnit: wallpaperEnginePointerActivityLatestX,
      yUnit: wallpaperEnginePointerActivityLatestY
    });
  } catch (e) { }
}

function rememberWallpaperEnginePointerPosition(event) {
  if (!event || !Number.isFinite(Number(event.clientX)) || !Number.isFinite(Number(event.clientY))) return;
  var width = Math.max(1, Number(document.documentElement && document.documentElement.clientWidth) || Number(window.innerWidth) || 1);
  var height = Math.max(1, Number(document.documentElement && document.documentElement.clientHeight) || Number(window.innerHeight) || 1);
  var xRatio = Math.max(0, Math.min(1, Number(event.clientX) / Math.max(1, width - 1)));
  var yRatio = Math.max(0, Math.min(1, Number(event.clientY) / Math.max(1, height - 1)));
  wallpaperEnginePointerActivityLatestX = Math.round(xRatio * 65535);
  wallpaperEnginePointerActivityLatestY = Math.round(yRatio * 65535);
  wallpaperEnginePointerActivityHasPoint = true;
}

function queueWallpaperEnginePointerActivity(event) {
  rememberWallpaperEnginePointerPosition(event);
  if (!wallpaperEnginePointerActivityHasPoint || !wallpaperEnginePointerActivityReady() || wallpaperEnginePointerActivityTimer) return;
  var now = typeof performance !== 'undefined' && performance.now ? performance.now() : Date.now();
  var delay = Math.max(0, WALLPAPER_ENGINE_POINTER_ACTIVITY_INTERVAL_MS - Math.max(0, now - wallpaperEnginePointerActivityLastSentAt));
  wallpaperEnginePointerActivityTimer = setTimeout(flushWallpaperEnginePointerActivity, delay);
}

function cancelWallpaperEngineHostRecovery(resetAttempts) {
  if (wallpaperEngineHostRecoveryRetryTimer) clearTimeout(wallpaperEngineHostRecoveryRetryTimer);
  wallpaperEngineHostRecoveryRetryTimer = 0;
  wallpaperEngineHostRecoveryInFlight = false;
  if (resetAttempts !== false) wallpaperEngineHostRecoveryAttempt = 0;
}

// 自动补试的定时器/计数只服务于"上一次实时窗口还在收尾"这一种瞬态失败：用户主动激活、
// 原生场景真正跑起来、或者壁纸被关掉时都要清零，否则一次失败会把后续所有会话的补试额度
// 提前用光。
// The auto-retry timer/counter only covers the transient teardown failure. Explicit
// activation, a native scene that actually came up, and deactivation all reset it, otherwise
// one failure would silently consume the budget of every later session.
function cancelWallpaperEngineNativeAutoRetry() {
  if (wallpaperEngineNativeAutoRetryTimer) clearTimeout(wallpaperEngineNativeAutoRetryTimer);
  wallpaperEngineNativeAutoRetryTimer = 0;
}

function wallpaperEngineDesktopHostIsVisible() {
  if (!wallpaperEngineUsesDesktopHostLifecycle()) return !document.hidden;
  try {
    if (typeof desktopRuntimeState === 'object' && desktopRuntimeState) {
      return desktopRuntimeState.visible !== false && desktopRuntimeState.minimized !== true;
    }
  } catch (e) { }
  return true;
}

function readWallpaperEngineIdSet(key) {
  try {
    var raw = JSON.parse(localStorage.getItem(key) || '[]');
    return new Set((Array.isArray(raw) ? raw : []).map(String).filter(function (id) { return /^[a-f0-9]{24}$/i.test(id); }));
  } catch (e) {
    return new Set();
  }
}

var hiddenWallpaperEngineIds = readWallpaperEngineIdSet(WALLPAPER_ENGINE_HIDDEN_STORE_KEY);
var favoriteWallpaperEngineIds = readWallpaperEngineIdSet(WALLPAPER_ENGINE_FAVORITE_STORE_KEY);

function saveWallpaperEngineIdSet(key, values) {
  try { localStorage.setItem(key, JSON.stringify(Array.from(values))); } catch (e) { }
}

// 「静音壁纸」按壁纸 id 分别记住，缺省为 true（静音）。关闭（false）才允许该壁纸出声。
// Per-wallpaper audio preference. Missing means muted (true), preserving the old default.
var wallpaperEngineAudioMutedPreferences = readWallpaperEngineAudioMutedPreferences();

function readWallpaperEngineAudioMutedPreferences() {
  var output = {};
  try {
    var raw = JSON.parse(localStorage.getItem(WALLPAPER_ENGINE_AUDIO_MUTED_STORE_KEY) || '{}');
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return output;
    Object.keys(raw).forEach(function (id) {
      if (/^[a-f0-9]{24}$/i.test(id) && typeof raw[id] === 'boolean') {
        output[id.toLowerCase()] = raw[id];
      }
    });
  } catch (e) { }
  return output;
}

function saveWallpaperEngineAudioMutedPreferences() {
  try {
    localStorage.setItem(WALLPAPER_ENGINE_AUDIO_MUTED_STORE_KEY, JSON.stringify(wallpaperEngineAudioMutedPreferences));
  } catch (e) { }
}

function wallpaperEngineAudioMutedForId(id) {
  return wallpaperEngineAudioMutedPreferences[String(id || '').toLowerCase()] !== false;
}

function syncWallpaperEngineAudioControl() {
  var toggle = document.getElementById('t-wallpaperEngineMuted');
  if (!toggle) return;
  var active = wallpaperEngineSelection.active === true && /^[a-f0-9]{24}$/i.test(wallpaperEngineSelection.id);
  var muted = active ? wallpaperEngineAudioMutedForId(wallpaperEngineSelection.id) : true;
  toggle.classList.toggle('on', muted);
  toggle.classList.toggle('dev-locked', !active);
  toggle.setAttribute('aria-checked', muted ? 'true' : 'false');
  toggle.setAttribute('aria-disabled', active ? 'false' : 'true');
}

function syncWallpaperEngineAudioSession(sessionId, muted) {
  if (!/^[a-f0-9]{24}$/i.test(String(sessionId || ''))) return;
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.setWallpaperEngineAudioMuted !== 'function') return;
  try {
    var pending = api.setWallpaperEngineAudioMuted({ sessionId: sessionId, muted: muted === true });
    if (pending && typeof pending.then === 'function') {
      pending.then(function (result) {
        if (!result || result.ok === false) console.warn('[Wallpaper Engine Audio]', result && result.error);
      }).catch(function (error) {
        console.warn('[Wallpaper Engine Audio]', error);
      });
    }
  } catch (error) {
    console.warn('[Wallpaper Engine Audio]', error);
  }
}

function toggleWallpaperEngineAudioMuted() {
  if (!wallpaperEngineSelection.active || !/^[a-f0-9]{24}$/i.test(wallpaperEngineSelection.id)) {
    syncWallpaperEngineAudioControl();
    if (typeof showToast === 'function') showToast(wallpaperEngineLibraryText('we_no_active_wallpaper'));
    return;
  }
  var id = wallpaperEngineSelection.id.toLowerCase();
  var muted = !wallpaperEngineAudioMutedForId(id);
  wallpaperEngineAudioMutedPreferences[id] = muted;
  saveWallpaperEngineAudioMutedPreferences();
  syncWallpaperEngineAudioControl();
  if (wallpaperEngineSelection.kind === 'engine' && wallpaperEngineNativeSessionId) {
    syncWallpaperEngineAudioSession(wallpaperEngineNativeSessionId, muted);
  } else if (wallpaperEngineSelection.kind === 'media' && wallpaperEngineSelection.mediaType === 'video') {
    var video = document.getElementById('wallpaper-engine-video');
    if (video) {
      video.muted = muted;
      if (!muted) {
        // 在点击手势内重新 play()：部分 WebView2 策略只允许用户手势后从静音切到有声。
        try {
          var pending = video.play();
          if (pending && typeof pending.catch === 'function') pending.catch(function () { });
        } catch (e) { }
      }
    }
  }
}

function normalizeWallpaperEngineSelection(value) {
  value = value && typeof value === 'object' ? value : {};
  var id = String(value.id || '').replace(/[^a-f0-9]/gi, '').slice(0, 24);
  return {
    version: 1,
    active: value.active === true && id.length === 24,
    id: id,
    title: String(value.title || '').replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, 160),
    kind: value.kind === 'engine' ? 'engine' : (value.kind === 'media' ? 'media' : 'preview'),
    mediaType: value.mediaType === 'video' ? 'video' : 'image',
    mediaAnimated: value.mediaAnimated === true,
    projectType: String(value.projectType || 'unknown').slice(0, 32),
    hasPreview: value.hasPreview === true,
    previewAnimated: value.previewAnimated === true,
    visualOpacity: Math.max(0.15, Math.min(1, Number(value.visualOpacity) || 1)),
    visualPositionX: Math.max(-0.5, Math.min(0.5, Number(value.visualPositionX) || 0)),
    visualPositionY: Math.max(-0.5, Math.min(0.5, Number(value.visualPositionY) || 0)),
    visualScale: Math.max(1, Math.min(1.6, Number(value.visualScale) || WALLPAPER_ENGINE_DEFAULT_SCALE)),
    updatedAt: Math.max(0, Number(value.updatedAt) || 0)
  };
}

// 旧版把 1.08 硬编码成默认缩放：从没动过滑杆的用户也会被无条件放大 8%，壁纸表面永远多
// 一次重采样（发虚）并裁掉一圈取景。滑杆下限本来就是 1，平移所需的余量由 DWM 侧的
// automaticOverscan 在位置真正偏移时才补，所以默认值应当是 1（1:1，不重采样）。
// 只迁移"恰好停在旧默认值"的记录；用户真正选过的其它数值一律保留。
// The legacy default of 1.08 forced an unconditional 8% upscale on every wallpaper.
// The 1x scale slider floor already means "no zoom", and the DWM side only grows the
// overscan once the position actually moves, so the default becomes exactly 1x.
// Only records still sitting on the old default are migrated; real user values stay.
var WALLPAPER_ENGINE_DEFAULT_SCALE = 1;
var WALLPAPER_ENGINE_LEGACY_DEFAULT_SCALE = 1.08;
var WALLPAPER_ENGINE_SCALE_MIGRATION_KEY = 'mineradio.wallpaperEngine.scaleUnzoomMigrated.v1';

function migrateWallpaperEngineLegacyDefaultScale(raw) {
  var value = raw && typeof raw === 'object' ? raw : {};
  try {
    if (localStorage.getItem(WALLPAPER_ENGINE_SCALE_MIGRATION_KEY) === '1') return value;
    localStorage.setItem(WALLPAPER_ENGINE_SCALE_MIGRATION_KEY, '1');
  } catch (e) {
    return value;
  }
  if (Number(value.visualScale) !== WALLPAPER_ENGINE_LEGACY_DEFAULT_SCALE) return value;
  var migrated = Object.assign({}, value, { visualScale: WALLPAPER_ENGINE_DEFAULT_SCALE });
  try { localStorage.setItem(WALLPAPER_ENGINE_SELECTION_STORE_KEY, JSON.stringify(migrated)); } catch (e2) { }
  return migrated;
}

function readWallpaperEngineSelection() {
  var raw = {};
  try { raw = JSON.parse(localStorage.getItem(WALLPAPER_ENGINE_SELECTION_STORE_KEY) || '{}'); }
  catch (e) { raw = {}; }
  return normalizeWallpaperEngineSelection(migrateWallpaperEngineLegacyDefaultScale(raw));
}

var wallpaperEngineSelection = readWallpaperEngineSelection();

function wallpaperEngineVisualSettings() {
  return {
    opacity: Math.max(0.15, Math.min(1, Number(wallpaperEngineSelection.visualOpacity) || 1)),
    positionX: Math.max(-0.5, Math.min(0.5, Number(wallpaperEngineSelection.visualPositionX) || 0)),
    positionY: Math.max(-0.5, Math.min(0.5, Number(wallpaperEngineSelection.visualPositionY) || 0)),
    scale: Math.max(1, Math.min(1.6, Number(wallpaperEngineSelection.visualScale) || WALLPAPER_ENGINE_DEFAULT_SCALE))
  };
}

function syncWallpaperEngineVisualControls() {
  var settings = wallpaperEngineVisualSettings();
  var controls = [
    ['wallpaper-engine-opacity', settings.opacity, Math.round(settings.opacity * 100) + '%'],
    ['wallpaper-engine-position-x', settings.positionX * 100, Math.round(settings.positionX * 100) + '%'],
    ['wallpaper-engine-position-y', settings.positionY * 100, Math.round(settings.positionY * 100) + '%'],
    ['wallpaper-engine-scale', settings.scale, settings.scale.toFixed(2) + '×']
  ];
  controls.forEach(function (entry) {
    var input = document.getElementById(entry[0]);
    if (!input) return;
    input.value = String(entry[1]);
    var output = input.parentElement && input.parentElement.querySelector('output');
    if (output) output.textContent = entry[2];
  });
}

function flushWallpaperEngineVisualSettings() {
  wallpaperEngineVisualSettingsTimer = 0;
  var api = wallpaperEngineDesktopApi();
  var sessionId = String(wallpaperEngineNativeSessionId || '');
  if (!api || typeof api.updateWallpaperEngineVisualSettings !== 'function'
    || !/^[a-f0-9]{24}$/i.test(sessionId)) return;
  try { api.updateWallpaperEngineVisualSettings(Object.assign({ sessionId: sessionId }, wallpaperEngineVisualSettings())); }
  catch (e) { }
}

function applyWallpaperEngineVisualSettings(immediate) {
  var settings = wallpaperEngineVisualSettings();
  var layer = document.getElementById('wallpaper-engine-layer');
  if (layer) {
    layer.style.setProperty('--wallpaper-engine-visual-opacity', settings.opacity.toFixed(3));
    layer.style.setProperty('--wallpaper-engine-visual-position-x', (settings.positionX * 100).toFixed(2) + '%');
    layer.style.setProperty('--wallpaper-engine-visual-position-y', (settings.positionY * 100).toFixed(2) + '%');
    layer.style.setProperty('--wallpaper-engine-visual-scale', settings.scale.toFixed(3));
  }
  syncWallpaperEngineVisualControls();
  if (wallpaperEngineVisualSettingsTimer) clearTimeout(wallpaperEngineVisualSettingsTimer);
  if (immediate === true) flushWallpaperEngineVisualSettings();
  else wallpaperEngineVisualSettingsTimer = setTimeout(flushWallpaperEngineVisualSettings, 42);
}

function setWallpaperEngineVisualSetting(name, rawValue) {
  var value = Number(rawValue);
  if (!Number.isFinite(value)) return;
  if (name === 'opacity') wallpaperEngineSelection.visualOpacity = Math.max(0.15, Math.min(1, value));
  else if (name === 'positionX') wallpaperEngineSelection.visualPositionX = Math.max(-0.5, Math.min(0.5, value / 100));
  else if (name === 'positionY') wallpaperEngineSelection.visualPositionY = Math.max(-0.5, Math.min(0.5, value / 100));
  else if (name === 'scale') wallpaperEngineSelection.visualScale = Math.max(1, Math.min(1.6, value));
  else return;
  saveWallpaperEngineSelection();
  applyWallpaperEngineVisualSettings(false);
}

function saveWallpaperEngineSelection() {
  try { localStorage.setItem(WALLPAPER_ENGINE_SELECTION_STORE_KEY, JSON.stringify(normalizeWallpaperEngineSelection(wallpaperEngineSelection))); }
  catch (e) { }
}

function wallpaperEngineDesktopApi() {
  try {
    if (typeof getDesktopWindowApi === 'function') return getDesktopWindowApi();
    return window.desktopWindow || null;
  } catch (e) {
    return null;
  }
}

function wallpaperEngineUsesDesktopHostLifecycle() {
  var api = wallpaperEngineDesktopApi();
  return !!(api && typeof api.onWallpaperEngineHostBoundsChanged === 'function');
}

function wallpaperEngineNativeHostUnavailable() {
  return wallpaperEngineHostBoundsPreparing
    || (!wallpaperEngineUsesDesktopHostLifecycle() && document.hidden);
}

function normalizeWallpaperEngineProject(item) {
  item = item && typeof item === 'object' ? item : {};
  var id = String(item.id || '').replace(/[^a-f0-9]/gi, '').slice(0, 24);
  if (id.length !== 24) return null;
  var projectType = String(item.projectType || 'unknown').toLowerCase().replace(/[^a-z0-9_-]/g, '').slice(0, 32) || 'unknown';
  var mediaType = item.mediaType === 'video' ? 'video' : (item.mediaType === 'image' ? 'image' : '');
  return {
    id: id,
    title: String(item.title || 'Wallpaper Engine').replace(/[\u0000-\u001f\u007f]/g, ' ').replace(/\s+/g, ' ').trim().slice(0, 160) || 'Wallpaper Engine',
    projectType: projectType,
    mediaType: mediaType,
    mediaAnimated: item.mediaAnimated === true,
    playable: item.playable === true && !!mediaType,
    enginePlayable: item.enginePlayable === true && projectType === 'scene',
    // Video 项目没有 PKGV，但 Wallpaper Engine 自己的窗口能播它；内置 <video> 解不了的
    // 编码（MPEG-4 Part 2 / HEVC 等）就靠这条标记改交给本机引擎。
    // Video projects carry no PKGV but the engine window still plays them, so a built-in
    // <video> decode failure can hand the wallpaper to the local engine instead of a preview.
    nativeVideoPlayable: item.nativeVideoPlayable === true && mediaType === 'video',
    previewOnly: item.previewOnly === true || (item.playable !== true && item.enginePlayable !== true),
    hasPreview: item.hasPreview === true,
    previewAnimated: item.previewAnimated === true,
    source: String(item.source || '').slice(0, 32),
    sourceLabel: String(item.sourceLabel || wallpaperEngineLibraryText('we_local_project')).replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, 80),
    workshopId: String(item.workshopId || '').replace(/\D/g, '').slice(0, 32),
    propertyCount: Math.max(0, Math.min(256, Number(item.propertyCount) || 0)),
    audioPropertyCount: Math.max(0, Math.min(256, Number(item.audioPropertyCount) || 0)),
    mutedAudioPropertyCount: Math.max(0, Math.min(256, Number(item.mutedAudioPropertyCount) || 0)),
    updatedAt: Math.max(0, Number(item.updatedAt) || 0),
    safetyMode: item.safetyMode === 'native-engine' ? 'native-engine' : (item.safetyMode === 'direct-media' ? 'direct-media' : 'preview-only')
  };
}

function wallpaperEngineProjectById(id) {
  id = String(id || '');
  for (var i = 0; i < wallpaperEngineProjects.length; i++) {
    if (wallpaperEngineProjects[i].id === id) return wallpaperEngineProjects[i];
  }
  return null;
}

function wallpaperEngineMediaUrl(item, kind) {
  item = item || {};
  kind = kind === 'media' ? 'media' : 'preview';
  // WebView2 只拦截 http(s) 的自定义协议：Tauri 把 `mineradio-wallpaper` 注册为
  // URI scheme 后，页面里要写成 `http://mineradio-wallpaper.<kind>/...` 才能到达
  // Rust 的 handler（Electron 用字面 `mineradio-wallpaper://` 由 Electron 主进程
  // 的 protocol.handle 接管）。两种壳共用这份渲染端代码，所以按运行时区分。
  var mediaOrigin = (typeof window !== 'undefined' && window.__TAURI_INTERNALS__)
    ? 'http://mineradio-wallpaper.' + kind
    : 'mineradio-wallpaper://' + kind;
  return mediaOrigin + '/' + encodeURIComponent(item.id || '') + '?v=' + encodeURIComponent(String(item.updatedAt || 0)) + '&token=' + encodeURIComponent(wallpaperEngineMediaToken);
}

function wallpaperEngineProjectLabel(item) {
  item = item || {};
  if (item.playable && item.mediaType === 'video') return wallpaperEngineLibraryText('we_video_dynamic');
  if (item.playable && item.mediaType === 'image') return wallpaperEngineLibraryText('we_image_original');
  if (item.projectType === 'scene' && item.enginePlayable) return wallpaperEngineLibraryText('we_scene_native');
  if (item.projectType === 'scene') return wallpaperEngineLibraryText('we_scene_preview_no_pkgv');
  if (item.projectType === 'web') return wallpaperEngineLibraryText('we_web_safe_preview');
  if (item.projectType === 'application') return wallpaperEngineLibraryText('we_app_safe_preview');
  return wallpaperEngineLibraryText('we_local_safe_preview');
}

// 预览兜底显示的是工程目录里的 preview.jpg/png（工坊 Scene 常见仅 512×288），它只是
// 壁纸的封面而不是壁纸本体：再套上用户的位置/缩放只会更糊并裁掉一圈取景。这里给图层
// 打标，交由 CSS 固定成 1:1 不放大，避免"看起来像壁纸其实不是"的误导。
// A preview fallback is the project's preview.jpg/png (often as small as 512x288) — the
// cover art, not the wallpaper. Applying the position/zoom sliders on top only blurs and
// crops it, so the class pins the layer to 1x and CSS decides how to fit it.
function markWallpaperEnginePreviewSource(active) {
  var layer = document.getElementById('wallpaper-engine-layer');
  if (layer) layer.classList.toggle('preview-source', active === true);
}

function updateWallpaperEngineEntryUi(message) {
  var value = document.getElementById('wallpaper-engine-value');
  var restore = document.getElementById('wallpaper-engine-restore-btn');
  var retry = document.getElementById('wallpaper-engine-retry-btn');
  var active = !!wallpaperEngineSelection.active;
  if (value) {
    if (message) value.textContent = message;
    // 预览兜底必须自己说话。以前 runtimeError 分支排在最前面，于是"项目预览"会被写成
    // "已显示原背景"——屏幕上明明是一张被拉伸的封面图，文案却告诉用户背景是原来的。
    // The preview fallback has to speak for itself. The runtimeError branch used to win, which
    // labelled a stretched cover art as "original background" — text never matched the screen.
    else if (active && wallpaperEngineSelection.kind === 'preview') {
      value.textContent = (wallpaperEngineSelection.title || wallpaperEngineLibraryText('we_selected'))
        + wallpaperEngineLibraryText('we_project_preview_suffix')
        + (wallpaperEngineRuntimeError ? ' · ' + wallpaperEngineRuntimeError : '');
    }
    else if (active && wallpaperEngineRuntimeError) value.textContent = wallpaperEngineRuntimeError + wallpaperEngineLibraryText('we_showing_original_suffix');
    else if (active && wallpaperEngineSelection.kind === 'engine' && wallpaperEngineDesktopPreviewActive) {
      value.textContent = (wallpaperEngineSelection.title || wallpaperEngineLibraryText('we_selected'))
        + (wallpaperEngineDesktopPreviewUsesAsset ? wallpaperEngineLibraryText('we_passive_preview_suffix') : wallpaperEngineLibraryText('we_passive_original_suffix'));
    }
    else if (active && wallpaperEngineSelection.kind === 'engine') value.textContent = (wallpaperEngineSelection.title || wallpaperEngineLibraryText('we_selected')) + wallpaperEngineLibraryText('we_live_suffix');
    else if (active) value.textContent = (wallpaperEngineSelection.title || wallpaperEngineLibraryText('we_selected')) + wallpaperEngineLibraryText('we_original_kept_suffix');
    else value.textContent = wallpaperEngineLibraryText('we_not_enabled_original');
  }
  if (restore) restore.disabled = !active;
  // 只有"当前没在原生实时运行"时才给重试入口：项目预览、桌面被动模式退回的封面/原背景，
  // 或上一次运行报错。
  // Only offer the retry entry once the native scene is not actually running: a project preview,
  // a desktop-passive fallback, or a recorded run error.
  //
  // 桌面被动模式必须单独判：那一支的 kind 仍然是 'engine'（见上面 393 行的文案分支），
  // 只看 kind 会把它当成"正在实时运行"，于是屏幕上明明是封面图、重试入口却是灰的。
  // Desktop passive mode needs its own clause: that branch keeps kind === 'engine' (see the
  // label branch at 393), so a kind-only test calls it "running" and leaves the retry entry
  // greyed out while the screen shows cover art.
  var retryablePreview = wallpaperEngineSelection.kind === 'preview'
    || (wallpaperEngineSelection.kind === 'engine' && wallpaperEngineDesktopPreviewActive === true);
  if (retry) retry.disabled = !(active && (retryablePreview || !!wallpaperEngineRuntimeError));
  syncWallpaperEngineAudioControl();
}

function cancelWallpaperEngineSwitchTimer() {
  if (wallpaperEngineSwitchTimer) clearTimeout(wallpaperEngineSwitchTimer);
  wallpaperEngineSwitchTimer = 0;
}

function cancelWallpaperEngineVideoRetry() {
  if (wallpaperEngineVideoRetryTimer) clearTimeout(wallpaperEngineVideoRetryTimer);
  wallpaperEngineVideoRetryTimer = 0;
}

function cancelWallpaperEngineFirstFrameWait() {
  var wait = wallpaperEngineFirstFrameWait;
  wallpaperEngineFirstFrameWait = null;
  if (!wait) return;
  if (wait.timer) clearTimeout(wait.timer);
  if (wait.video && wait.callbackId && typeof wait.video.cancelVideoFrameCallback === 'function') {
    try { wait.video.cancelVideoFrameCallback(wait.callbackId); } catch (e) { }
  }
  if (wait.video && wait.loadedDataHandler) {
    try { wait.video.removeEventListener('loadeddata', wait.loadedDataHandler); } catch (e2) { }
  }
  if (wait.raf1 && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(wait.raf1);
  if (wait.raf2 && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(wait.raf2);
}

function resetWallpaperEngineCaptureViewport(video) {
  wallpaperEngineCaptureViewportScaleX = 1;
  wallpaperEngineCaptureViewportScaleY = 1;
  video = video || document.getElementById('wallpaper-engine-video');
  if (video) {
    video.style.removeProperty('transform');
    video.style.removeProperty('transform-origin');
  }
  var layer = document.getElementById('wallpaper-engine-layer');
  if (layer) {
    delete layer.dataset.captureScaleX;
    delete layer.dataset.captureScaleY;
  }
}

function wallpaperEngineCaptureContentSize(runtime) {
  runtime = runtime && typeof runtime === 'object' ? runtime : {};
  var host = runtime.hostWindowRect && typeof runtime.hostWindowRect === 'object'
    ? runtime.hostWindowRect
    : null;
  var width = host ? Math.abs((Number(host.right) || 0) - (Number(host.left) || 0)) : 0;
  var height = host ? Math.abs((Number(host.bottom) || 0) - (Number(host.top) || 0)) : 0;
  if (!(width > 0)) width = Number(runtime.sourceWindowVisibleWidth) || 0;
  if (!(height > 0)) height = Number(runtime.sourceWindowVisibleHeight) || 0;
  return { width: width, height: height };
}

function calibrateWallpaperEngineCaptureViewport(video, runtime) {
  if (!video || !runtime || runtime.sourceWindowAligned !== true) {
    resetWallpaperEngineCaptureViewport(video);
    return { scaleX: 1, scaleY: 1 };
  }
  var content = wallpaperEngineCaptureContentSize(runtime);
  var frameWidth = Number(video.videoWidth) || Number(runtime.width) || 0;
  var frameHeight = Number(video.videoHeight) || Number(runtime.height) || 0;
  var rawScaleX = content.width > 0 ? frameWidth / content.width : 1;
  var rawScaleY = content.height > 0 ? frameHeight / content.height : 1;
  var scaleX = rawScaleX > 1.015 && rawScaleX < 4.01 ? rawScaleX : 1;
  var scaleY = rawScaleY > 1.015 && rawScaleY < 4.01 ? rawScaleY : 1;
  // Wallpaper Engine's play-in-window surface is reported in Windows DIPs,
  // while desktopCapturer exposes a physical-pixel frame on scaled displays.
  // Crop the padded right/bottom portion by enlarging only the captured layer.
  if (scaleX !== 1 && scaleY !== 1 && Math.abs(scaleX - scaleY) <= 0.035) {
    var uniformScale = (scaleX + scaleY) / 2;
    scaleX = uniformScale;
    scaleY = uniformScale;
  }
  wallpaperEngineCaptureViewportScaleX = scaleX;
  wallpaperEngineCaptureViewportScaleY = scaleY;
  video.style.transformOrigin = '0 0';
  video.style.transform = (scaleX === 1 && scaleY === 1)
    ? ''
    : 'scale3d(' + scaleX.toFixed(6) + ',' + scaleY.toFixed(6) + ',1)';
  var layer = document.getElementById('wallpaper-engine-layer');
  if (layer) {
    layer.dataset.captureScaleX = scaleX.toFixed(6);
    layer.dataset.captureScaleY = scaleY.toFixed(6);
  }
  return { scaleX: scaleX, scaleY: scaleY };
}

function captureWallpaperEngineFreezeFrame() {
  var layer = document.getElementById('wallpaper-engine-layer');
  var canvas = document.getElementById('wallpaper-engine-freeze');
  var video = document.getElementById('wallpaper-engine-video');
  if (!layer || !canvas || !video || video.readyState < 2 || !video.videoWidth || !video.videoHeight) return false;
  if (wallpaperEngineFreezeReleaseTimer) clearTimeout(wallpaperEngineFreezeReleaseTimer);
  wallpaperEngineFreezeReleaseTimer = 0;
  ++wallpaperEngineFreezeGeneration;
  try {
    var freezeScale = Math.min(1, 3840 / Math.max(1, video.videoWidth), 2160 / Math.max(1, video.videoHeight));
    var width = Math.max(1, Math.round(video.videoWidth * freezeScale));
    var height = Math.max(1, Math.round(video.videoHeight * freezeScale));
    var sourceWidth = Math.max(1, Math.min(video.videoWidth, Math.round(video.videoWidth / Math.max(1, wallpaperEngineCaptureViewportScaleX))));
    var sourceHeight = Math.max(1, Math.min(video.videoHeight, Math.round(video.videoHeight / Math.max(1, wallpaperEngineCaptureViewportScaleY))));
    canvas.width = width;
    canvas.height = height;
    var context = canvas.getContext('2d', { alpha: false, desynchronized: true }) || canvas.getContext('2d');
    if (!context) return false;
    context.globalCompositeOperation = 'copy';
    context.drawImage(video, 0, 0, sourceWidth, sourceHeight, 0, 0, width, height);
  } catch (error) {
    return false;
  }
  wallpaperEngineFreezeVisible = true;
  layer.classList.add('ready', 'video-ready', 'engine-ready', 'freeze-ready');
  document.body.classList.add('wallpaper-engine-active');
  return true;
}

function clearWallpaperEngineFreezeFrame(immediate) {
  var layer = document.getElementById('wallpaper-engine-layer');
  var canvas = document.getElementById('wallpaper-engine-freeze');
  if (wallpaperEngineFreezeReleaseTimer) clearTimeout(wallpaperEngineFreezeReleaseTimer);
  wallpaperEngineFreezeReleaseTimer = 0;
  var generation = ++wallpaperEngineFreezeGeneration;
  wallpaperEngineFreezeVisible = false;
  if (layer) layer.classList.remove('freeze-ready');
  function releaseCanvas() {
    if (generation !== wallpaperEngineFreezeGeneration || wallpaperEngineFreezeVisible || !canvas) return;
    canvas.width = 1;
    canvas.height = 1;
  }
  if (immediate) releaseCanvas();
  else wallpaperEngineFreezeReleaseTimer = setTimeout(function () {
    wallpaperEngineFreezeReleaseTimer = 0;
    releaseCanvas();
  }, WALLPAPER_ENGINE_FREEZE_FADE_MS + 30);
}

function stopWallpaperEngineMediaStream(stream) {
  if (!stream || !stream.getTracks) return;
  stream.getTracks().forEach(function (track) {
    try { track.stop(); } catch (e) { }
  });
}

function stopWallpaperEnginePreparedCaptureStreams(sessionId) {
  var expected = String(sessionId || '');
  wallpaperEnginePreparedCaptureStreams.forEach(function (entry, id) {
    if (expected && id !== expected) return;
    if (entry && entry.timer) clearTimeout(entry.timer);
    stopWallpaperEngineMediaStream(entry && entry.stream);
    wallpaperEnginePreparedCaptureStreams.delete(id);
  });
}

function stopWallpaperEnginePreparedGlassCaptureStreams(sessionId) {
  var expected = String(sessionId || '');
  wallpaperEnginePreparedGlassCaptureStreams.forEach(function (entry, id) {
    if (expected && id !== expected) return;
    if (entry && entry.timer) clearTimeout(entry.timer);
    stopWallpaperEngineMediaStream(entry && entry.stream);
    wallpaperEnginePreparedGlassCaptureStreams.delete(id);
  });
}

function storeWallpaperEnginePreparedCaptureStream(sessionId, stream) {
  sessionId = String(sessionId || '');
  stopWallpaperEnginePreparedCaptureStreams(sessionId);
  var entry = { stream: stream, timer: 0 };
  entry.timer = setTimeout(function () {
    if (wallpaperEnginePreparedCaptureStreams.get(sessionId) !== entry) return;
    wallpaperEnginePreparedCaptureStreams.delete(sessionId);
    stopWallpaperEngineMediaStream(stream);
  }, WALLPAPER_ENGINE_PREPARED_STREAM_TTL_MS);
  wallpaperEnginePreparedCaptureStreams.set(sessionId, entry);
}

function takeWallpaperEnginePreparedCaptureStream(sessionId) {
  sessionId = String(sessionId || '');
  var entry = wallpaperEnginePreparedCaptureStreams.get(sessionId);
  if (!entry) return null;
  wallpaperEnginePreparedCaptureStreams.delete(sessionId);
  if (entry.timer) clearTimeout(entry.timer);
  return entry.stream || null;
}

function storeWallpaperEnginePreparedGlassCaptureStream(sessionId, stream) {
  sessionId = String(sessionId || '');
  stopWallpaperEnginePreparedGlassCaptureStreams(sessionId);
  var entry = { stream: stream, timer: 0 };
  entry.timer = setTimeout(function () {
    if (wallpaperEnginePreparedGlassCaptureStreams.get(sessionId) !== entry) return;
    wallpaperEnginePreparedGlassCaptureStreams.delete(sessionId);
    stopWallpaperEngineMediaStream(stream);
  }, WALLPAPER_ENGINE_PREPARED_STREAM_TTL_MS);
  wallpaperEnginePreparedGlassCaptureStreams.set(sessionId, entry);
}

function takeWallpaperEnginePreparedGlassCaptureStream(sessionId) {
  sessionId = String(sessionId || '');
  var entry = wallpaperEnginePreparedGlassCaptureStreams.get(sessionId);
  if (!entry) return null;
  wallpaperEnginePreparedGlassCaptureStreams.delete(sessionId);
  if (entry.timer) clearTimeout(entry.timer);
  return entry.stream || null;
}

// 外部播放（Spotify / Apple Music）一起来就把 DWM 底座收后台：它只服务底部控制栏的玻璃采样，
// 而外部播放时上面那层缩略图会变黑 —— 用户看到的就是 "Mineradio WE DWM Surface" 黑窗口。
// Park the DWM base surface on external playback: its thumbnail goes black there.
function hideWallpaperEngineDwmSurfaceForExternalPlayback() {
  try {
    var api = typeof window !== 'undefined' ? window.desktopWindow : null;
    if (!api || typeof api.hideWallpaperEngineDwmSurface !== 'function') return false;
    var sessionId = typeof wallpaperEngineNativeSessionId !== 'undefined'
      ? String(wallpaperEngineNativeSessionId || '') : '';
    if (!/^[a-f0-9]{24}$/i.test(sessionId)) return false;
    api.hideWallpaperEngineDwmSurface({ sessionId: sessionId });
    return true;
  } catch (error) {
    return false;
  }
}

function stopWallpaperEngineGlassCaptureStream(keepPreparedStreams) {
  ++wallpaperEngineGlassCaptureToken;
  if (wallpaperEngineGlassCaptureRetryTimer) clearTimeout(wallpaperEngineGlassCaptureRetryTimer);
  wallpaperEngineGlassCaptureRetryTimer = 0;
  wallpaperEngineGlassCaptureRetryAttempt = 0;
  if (!keepPreparedStreams) stopWallpaperEnginePreparedGlassCaptureStreams();
  var stream = wallpaperEngineGlassCaptureStream;
  wallpaperEngineGlassCaptureStream = null;
  stopWallpaperEngineMediaStream(stream);
  var video = document.getElementById('wallpaper-engine-glass-sampler-video');
  if (video) {
    video.onloadeddata = null;
    video.onerror = null;
    try { video.pause(); } catch (e) { }
    if (video.srcObject) {
      try { video.srcObject = null; } catch (e2) { }
    }
  }
  document.body.classList.remove('wallpaper-engine-glass-sampler-ready');
}

function stopWallpaperEngineCaptureStream(keepPreparedStreams) {
  cancelWallpaperEngineFirstFrameWait();
  cancelWallpaperEnginePointerActivity();
  if (!keepPreparedStreams) stopWallpaperEnginePreparedCaptureStreams();
  var stream = wallpaperEngineCaptureStream;
  wallpaperEngineCaptureStream = null;
  wallpaperEngineCaptureMode = '';
  stopWallpaperEngineMediaStream(stream);
  stopWallpaperEngineGlassCaptureStream(keepPreparedStreams);
  var video = document.getElementById('wallpaper-engine-video');
  resetWallpaperEngineCaptureViewport(video);
  if (video && video.srcObject) {
    try { video.srcObject = null; } catch (e2) { }
  }
}

async function hardenWallpaperEngineCaptureStream(stream) {
  if (!stream) return stream;
  var audioTracks = stream.getAudioTracks ? stream.getAudioTracks() : [];
  audioTracks.forEach(function (track) {
    try { if (stream.removeTrack) stream.removeTrack(track); } catch (e) { }
    try { track.stop(); } catch (e2) { }
  });
  var tracks = stream.getVideoTracks ? stream.getVideoTracks() : [];
  var cursorResults = await Promise.all(tracks.map(function (track) {
    if (!track || typeof track.applyConstraints !== 'function') return Promise.resolve(false);
    return Promise.resolve(track.applyConstraints({ cursor: 'never' })).then(function () {
      try {
        var settings = typeof track.getSettings === 'function' ? track.getSettings() : null;
        // Chromium's legacy chromeMediaSource path can resolve applyConstraints
        // while silently omitting the cursor setting and continuing to bake a
        // delayed software pointer into the captured frame. Only an explicit
        // `never` acknowledgement counts as verified suppression.
        if (!settings || settings.cursor !== 'never') return false;
      } catch (e3) { return false; }
      return true;
    }).catch(function () { return false; });
  }));
  try {
    stream.__mineradioCursorSuppressed = !!tracks.length && cursorResults.every(function (value) { return value === true; });
  } catch (e4) { }
  return stream;
}

function wallpaperEngineCaptureFpsPreference() {
  var mode = typeof normalizeForegroundFpsMode === 'function'
    ? normalizeForegroundFpsMode(fx && fx.foregroundFpsMode)
    : 'vsync';
  var fixed = typeof foregroundFixedFpsForMode === 'function'
    ? foregroundFixedFpsForMode(mode)
    : (/^(45|60|75|90|120)$/.test(String(mode)) ? Number(mode) : 0);
  return Number(fixed) > 0 ? Math.max(24, Math.min(240, Math.round(Number(fixed)))) : 0;
}

function wallpaperEngineResolvedCaptureFps(value) {
  var fps = Number(value);
  if (!(fps > 0)) {
    fps = typeof estimatedDisplayRefreshHz === 'function' ? estimatedDisplayRefreshHz() : 60;
  }
  return Math.max(24, Math.min(240, Math.round(Number(fps) || 60)));
}

function wallpaperEngineRuntimeCaptureFps() {
  var preferred = wallpaperEngineCaptureFpsPreference();
  return preferred > 0 ? preferred : wallpaperEngineResolvedCaptureFps(0);
}

async function syncWallpaperEngineCaptureFrameRate() {
  var stream = wallpaperEngineCaptureStream;
  var track = stream && stream.getVideoTracks ? stream.getVideoTracks()[0] : null;
  if (!track || typeof track.applyConstraints !== 'function') return { ok: false, skipped: true };
  var target = wallpaperEngineRuntimeCaptureFps();
  try {
    var capabilities = typeof track.getCapabilities === 'function' ? track.getCapabilities() : null;
    var range = capabilities && capabilities.frameRate;
    if (range && Number(range.min) > 0) target = Math.max(Number(range.min), target);
    if (range && Number(range.max) > 0) target = Math.min(Number(range.max), target);
  } catch (e) { }
  try {
    await track.applyConstraints({ frameRate: { ideal: target, max: target } });
    try { track.contentHint = 'motion'; } catch (e2) { }
    return { ok: true, fps: target };
  } catch (error) {
    return { ok: false, error: String(error && (error.message || error.name) || error || 'FRAME_RATE_CONSTRAINT_FAILED').slice(0, 240) };
  }
}

window.__mineradioSyncWallpaperEngineCaptureFrameRate = syncWallpaperEngineCaptureFrameRate;

function stopWallpaperEngineNativeSession(sessionId) {
  var api = wallpaperEngineDesktopApi();
  var stopAll = arguments.length === 0;
  var expected = String(sessionId || wallpaperEngineNativeSessionId || '');
  if (stopAll || !sessionId || expected === wallpaperEngineNativeSessionId) wallpaperEngineNativeSessionId = '';
  if (!api || typeof api.stopWallpaperEngineScene !== 'function') return Promise.resolve({ ok: true });
  return Promise.resolve(api.stopWallpaperEngineScene({ sessionId: expected, all: stopAll })).catch(function () {
    return { ok: false };
  });
}

async function openWallpaperEngineCaptureStream(sessionId, fps, sourceId, options) {
  if (!navigator.mediaDevices || !/^[a-f0-9]{24}$/i.test(String(sessionId || ''))) {
    throw new Error('WALLPAPER_CAPTURE_UNSUPPORTED');
  }
  options = options && typeof options === 'object' ? options : {};
  sourceId = String(sourceId || '');
  var maxFrameRate = wallpaperEngineResolvedCaptureFps(fps);
  var diagnostics = {
    sessionId: String(sessionId || ''),
    sourceId: sourceId,
    maxFrameRate: maxFrameRate,
    attempts: [],
    selectedPath: '',
    purpose: options.purpose === 'dwm-glass' ? 'dwm-glass' : 'scene',
    sourceIdOnly: options.sourceIdOnly === true,
    trustedCursorFreeSurface: options.trustedCursorFreeSurface === true
  };
  try {
    if (diagnostics.purpose === 'dwm-glass') window.__mineradioWallpaperEngineGlassCaptureDiagnostics = diagnostics;
    else window.__mineradioWallpaperEngineCaptureDiagnostics = diagnostics;
  } catch (e) { }
  function recordAttempt(path, stream, error) {
    var track = stream && stream.getVideoTracks ? stream.getVideoTracks()[0] : null;
    var entry = {
      path: path,
      ok: !!track,
      cursorSuppressed: !!(stream && stream.__mineradioCursorSuppressed),
      settings: null,
      constraints: null,
      error: error ? String(error && (error.message || error.name) || error).slice(0, 500) : ''
    };
    try { entry.settings = track && typeof track.getSettings === 'function' ? track.getSettings() : null; } catch (e2) { }
    try { entry.constraints = track && typeof track.getConstraints === 'function' ? track.getConstraints() : null; } catch (e3) { }
    diagnostics.attempts.push(entry);
    return entry;
  }
  // The exact desktop-source path is the only built-in Chromium route that may
  // omit the captured cursor while keeping the real WE window under the host.
  // Use it only when the video track explicitly acknowledges cursor: never.
  // A resolved request without that acknowledgement is stopped immediately.
  var sourceError = null;
  if (/^window:\d+:\d+$/.test(sourceId) && typeof navigator.mediaDevices.getUserMedia === 'function') {
    try {
      var sourceStream = await navigator.mediaDevices.getUserMedia({
        audio: false,
        video: {
          cursor: { exact: 'never' },
          mandatory: {
            chromeMediaSource: 'desktop',
            chromeMediaSourceId: sourceId,
            maxFrameRate: maxFrameRate
          }
        }
      });
      if (sourceStream && sourceStream.getVideoTracks && sourceStream.getVideoTracks().length) {
        var hardenedSourceStream = await hardenWallpaperEngineCaptureStream(sourceStream);
        try { hardenedSourceStream.__mineradioCapturePath = 'source-id-media'; } catch (e4) { }
        var sourceAttempt = recordAttempt('source-id-media', hardenedSourceStream, null);
        if (sourceAttempt.cursorSuppressed || options.trustedCursorFreeSurface === true
          || window.__mineradioAllowUnverifiedSourceCapture === true) {
          try { hardenedSourceStream.__mineradioUnverifiedCursorCapture = !sourceAttempt.cursorSuppressed; } catch (e5) { }
          diagnostics.selectedPath = 'source-id-media';
          return hardenedSourceStream;
        }
        stopWallpaperEngineMediaStream(hardenedSourceStream);
        sourceError = new Error('WALLPAPER_CAPTURE_CURSOR_SUPPRESSION_UNVERIFIED');
      } else {
        stopWallpaperEngineMediaStream(sourceStream);
        throw new Error('WALLPAPER_CAPTURE_STREAM_EMPTY');
      }
    } catch (error) {
      sourceError = error;
      recordAttempt('source-id-media', null, error);
    }
  }
  var displayError = null;
  // 默认仍然禁用：Win10 上这条路会带一圈系统捕获黄框。只有调用方显式要（捕获渲染开关打开）
  // 才允许兜底 —— 那时候精确源这条路在新版 Electron 上根本起不来，宁可有边框也得能出画面。
  // Off by default (Win10 draws a capture border); only an explicit opt-in unlocks it.
  var allowDisplayMediaFallback = options.sourceIdOnly === true && options.allowDisplayMediaFallback === true;
  if (options.sourceIdOnly === true && !allowDisplayMediaFallback) {
    displayError = new Error('DISPLAY_MEDIA_FALLBACK_DISABLED');
    recordAttempt('display-media-disabled', null, displayError);
  }
  // Electron still grants only the exact WE source here. On current Chromium,
  // getDisplayMedia can report cursor: always even when never was requested;
  // retain it as the visual compatibility fallback and record that fact rather
  // than treating the requested constraint as proof of cursor suppression.
  if ((options.sourceIdOnly !== true || allowDisplayMediaFallback) && typeof navigator.mediaDevices.getDisplayMedia === 'function') {
    try {
      var displayStream = await navigator.mediaDevices.getDisplayMedia({
        audio: false,
        video: { frameRate: { ideal: maxFrameRate, max: maxFrameRate }, displaySurface: 'window', cursor: 'never' }
      });
      if (displayStream && displayStream.getVideoTracks && displayStream.getVideoTracks().length) {
        var hardenedDisplayStream = await hardenWallpaperEngineCaptureStream(displayStream);
        try { hardenedDisplayStream.__mineradioCapturePath = 'display-media'; } catch (e6) { }
        recordAttempt('display-media', hardenedDisplayStream, null);
        diagnostics.selectedPath = 'display-media';
        return hardenedDisplayStream;
      }
      stopWallpaperEngineMediaStream(displayStream);
      throw new Error('WALLPAPER_CAPTURE_STREAM_EMPTY');
    } catch (error) {
      displayError = error;
      recordAttempt('display-media', null, error);
    }
  }
  var displayName = String(displayError && displayError.name || 'Error');
  var displayMessage = String(displayError && displayError.message || displayError || 'display-media unavailable');
  var sourceMessage = String(sourceError && (sourceError.message || sourceError.name) || 'source-id-media unavailable');
  throw new Error('WALLPAPER_CAPTURE_FAILED: ' + displayName + ': ' + displayMessage + ' (source: ' + sourceMessage + ')');
}

window.__mineradioPrepareWallpaperEngineCapture = async function (sessionId, fps, sourceId) {
  sessionId = String(sessionId || '');
  if (!/^[a-f0-9]{24}$/i.test(sessionId)) return { ok: false, error: 'WALLPAPER_ENGINE_SESSION_INVALID' };
  try {
    // 先走精确源（无边框、无光标），失败再走 display-media。精确源这条路在新版 Electron 上
    // 实测会报 "Could not start video source"，所以「捕获渲染」开启时解锁兜底；未开启时保持
    // 严格模式（Win10 的捕获黄框只在用户主动选择后才可接受）。
    // Exact source first; the display-media fallback is unlocked only by the opt-in setting.
    var stream = await openWallpaperEngineCaptureStream(sessionId, fps, sourceId, {
      sourceIdOnly: true,
      // 只有用户显式开启「WE 捕获渲染」时才解锁 display-media 兜底（见下）。
      allowDisplayMediaFallback: fx.wallpaperEngineCaptureRender === true,
      purpose: 'scene'
    });
    storeWallpaperEnginePreparedCaptureStream(sessionId, stream);
    return { ok: true };
  } catch (error) {
    stopWallpaperEnginePreparedCaptureStreams(sessionId);
    return {
      ok: false,
      error: String(error && (error.message || error.name) || error || 'WALLPAPER_CAPTURE_PREPARE_FAILED').slice(0, 500)
    };
  }
};

window.__mineradioPrepareWallpaperEngineGlassCapture = async function (sessionId, fps, sourceId) {
  sessionId = String(sessionId || '');
  if (!/^[a-f0-9]{24}$/i.test(sessionId)) return { ok: false, error: 'WALLPAPER_ENGINE_SESSION_INVALID' };
  try {
    var stream = await openWallpaperEngineCaptureStream(sessionId, fps, sourceId, {
      sourceIdOnly: true,
      purpose: 'dwm-glass',
      // The exact granted source is the helper's own DWM thumbnail surface.
      // It has no cursor-rendering path, so a Chromium track reporting
      // `cursor: always` cannot bake the user's Windows cursor into its pixels.
      trustedCursorFreeSurface: true
    });
    storeWallpaperEnginePreparedGlassCaptureStream(sessionId, stream);
    return { ok: true };
  } catch (error) {
    stopWallpaperEnginePreparedGlassCaptureStreams(sessionId);
    return {
      ok: false,
      error: String(error && (error.message || error.name) || error || 'WALLPAPER_GLASS_CAPTURE_PREPARE_FAILED').slice(0, 500)
    };
  }
};

window.__mineradioPrepareWallpaperEngineHostBoundsChange = function (sessionId, reason) {
  sessionId = String(sessionId || '');
  reason = String(reason || '').slice(0, 80);
  if (!wallpaperEngineSelection.active || wallpaperEngineSelection.kind !== 'engine') {
    return { ok: true, frozen: false, skipped: true };
  }
  // A Promise.race timeout in main cannot cancel executeJavaScript. Requiring an
  // exact live session here makes a late ACK harmless after a switch/restart.
  if (sessionId && sessionId !== wallpaperEngineNativeSessionId) {
    return { ok: false, frozen: false, error: 'WALLPAPER_ENGINE_SESSION_MISMATCH' };
  }
  var suspendingHost = /(?:^|[-_])(hidden|hide|minimize|minimized|tray|document-hidden)(?:$|[-_])/i.test(reason)
    || /^(hidden|hide|minimize|minimized|tray|document-hidden)$/i.test(reason);
  if (suspendingHost) {
    cancelWallpaperEngineHostRecovery(true);
    wallpaperEngineHostBoundsPreparing = true;
    cancelWallpaperEngineSwitchTimer();
    cancelWallpaperEngineVideoRetry();
    cancelWallpaperEngineFirstFrameWait();
    if (wallpaperEngineHostBoundsRestartTimer) {
      clearTimeout(wallpaperEngineHostBoundsRestartTimer);
      wallpaperEngineHostBoundsRestartTimer = 0;
    }
    ++wallpaperEngineLayerToken;
    wallpaperEngineNativeSessionId = '';
    wallpaperEngineCaptureMode = '';
    restoreOriginalBackgroundAfterWallpaperEngine();
    clearWallpaperEngineFreezeFrame(true);
    clearWallpaperEngineLayerMedia(0);
    return { ok: true, frozen: false, suspended: true, reason: reason };
  }
  if (wallpaperEngineHostBoundsPreparing) {
    return {
      ok: wallpaperEngineFreezeVisible === true,
      frozen: wallpaperEngineFreezeVisible === true,
      error: wallpaperEngineFreezeVisible ? '' : 'WALLPAPER_BOUNDS_FREEZE_UNAVAILABLE'
    };
  }
  var frozen = captureWallpaperEngineFreezeFrame();
  // Keep the current capture and native source alive when no real frame could
  // be copied. Stopping here would recreate the black gap we are avoiding.
  if (!frozen) {
    return { ok: false, frozen: false, error: 'WALLPAPER_BOUNDS_FREEZE_UNAVAILABLE' };
  }
  wallpaperEngineHostBoundsPreparing = true;
  // The OS hardware cursor remains authoritative while native title-bar
  // dragging pauses renderer events.
  cancelWallpaperEngineSwitchTimer();
  cancelWallpaperEngineVideoRetry();
  cancelWallpaperEngineFirstFrameWait();
  if (wallpaperEngineHostBoundsRestartTimer) {
    clearTimeout(wallpaperEngineHostBoundsRestartTimer);
    wallpaperEngineHostBoundsRestartTimer = 0;
  }
  ++wallpaperEngineLayerToken;
  stopWallpaperEngineCaptureStream();
  wallpaperEngineNativeSessionId = '';
  wallpaperEngineCaptureMode = '';
  return { ok: true, frozen: true, reason: reason };
};

window.__mineradioPrepareWallpaperEngineDesktopPreview = function (sessionId, reason) {
  sessionId = String(sessionId || '');
  reason = String(reason || 'full-desktop-passive').slice(0, 80);
  if (!wallpaperEngineSelection.active || wallpaperEngineSelection.kind !== 'engine') {
    return Promise.resolve({ ok: true, preview: false, selectedEngine: false, skipped: true });
  }
  if (sessionId && sessionId !== String(wallpaperEngineNativeSessionId || '')) {
    return Promise.resolve({
      ok: false,
      preview: false,
      selectedEngine: true,
      error: 'WALLPAPER_ENGINE_SESSION_MISMATCH'
    });
  }

  var item = wallpaperEngineProjectById(wallpaperEngineSelection.id);
  wallpaperEngineDesktopPreviewActive = true;
  wallpaperEngineDesktopPreviewUsesAsset = false;
  cancelWallpaperEngineHostRecovery(true);
  wallpaperEngineHostBoundsPreparing = true;
  cancelWallpaperEngineSwitchTimer();
  cancelWallpaperEngineVideoRetry();
  cancelWallpaperEngineFirstFrameWait();
  if (wallpaperEngineHostBoundsRestartTimer) {
    clearTimeout(wallpaperEngineHostBoundsRestartTimer);
    wallpaperEngineHostBoundsRestartTimer = 0;
  }
  var token = ++wallpaperEngineLayerToken;
  stopWallpaperEngineCaptureStream();
  wallpaperEngineNativeSessionId = '';
  wallpaperEngineCaptureMode = '';
  restoreOriginalBackgroundAfterWallpaperEngine();
  clearWallpaperEngineFreezeFrame(true);
  clearWallpaperEngineLayerMedia(0);

  if (!item || !item.hasPreview) {
    updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_passive_showing_original'));
    return Promise.resolve({
      ok: true,
      preview: false,
      selectedEngine: true,
      fallback: true,
      reason: reason
    });
  }

  var layer = document.getElementById('wallpaper-engine-layer');
  var image = document.getElementById('wallpaper-engine-image');
  if (!layer || !image) {
    updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_passive_showing_original'));
    return Promise.resolve({
      ok: true,
      preview: false,
      selectedEngine: true,
      fallback: true,
      reason: reason
    });
  }

  updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_preparing_preview'));
  return new Promise(function (resolve) {
    var settled = false;
    var timer = 0;
    function finish(result) {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      timer = 0;
      image.onload = null;
      image.onerror = null;
      resolve(result);
    }
    function fallback(error) {
      if (token !== wallpaperEngineLayerToken) {
        finish({
          ok: false,
          preview: false,
          selectedEngine: true,
          error: 'WALLPAPER_DESKTOP_PREVIEW_SUPERSEDED'
        });
        return;
      }
      restoreOriginalBackgroundAfterWallpaperEngine();
      clearWallpaperEngineLayerMedia(0);
      updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_passive_showing_original'));
      finish({
        ok: true,
        preview: false,
        selectedEngine: true,
        fallback: true,
        reason: reason,
        error: String(error || '')
      });
    }
    image.onload = function () {
      if (token !== wallpaperEngineLayerToken
        || !wallpaperEngineSelection.active
        || wallpaperEngineSelection.kind !== 'engine'
        || wallpaperEngineSelection.id !== item.id) {
        finish({
          ok: false,
          preview: false,
          selectedEngine: true,
          error: 'WALLPAPER_DESKTOP_PREVIEW_SUPERSEDED'
        });
        return;
      }
      wallpaperEngineDesktopPreviewUsesAsset = true;
      wallpaperEngineLayerReady('image', token);
      updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_passive_preview'));
      finish({
        ok: true,
        preview: true,
        selectedEngine: true,
        reason: reason
      });
    };
    image.onerror = function () { fallback('WALLPAPER_DESKTOP_PREVIEW_LOAD_FAILED'); };
    timer = setTimeout(function () { fallback('WALLPAPER_DESKTOP_PREVIEW_LOAD_TIMEOUT'); }, 5000);
    image.src = wallpaperEngineMediaUrl(item, 'preview');
  });
};

function reportWallpaperEngineCaptureResult(sessionId, ok, extra) {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.reportWallpaperEngineCaptureResult !== 'function') return Promise.resolve({ ok: false });
  var payload = Object.assign({ sessionId: String(sessionId || ''), ok: ok === true }, extra && typeof extra === 'object' ? extra : {});
  return Promise.resolve(api.reportWallpaperEngineCaptureResult(payload)).catch(function () {
    return { ok: false };
  });
}

function waitForWallpaperEngineVideoFirstFrame(video, item, token, sessionId, runtime) {
  cancelWallpaperEngineFirstFrameWait();
  var wait = {
    video: video,
    callbackId: 0,
    loadedDataHandler: null,
    timer: 0,
    raf1: 0,
    raf2: 0
  };
  wallpaperEngineFirstFrameWait = wait;

  function releaseWait() {
    if (wallpaperEngineFirstFrameWait !== wait) return false;
    wallpaperEngineFirstFrameWait = null;
    if (wait.timer) clearTimeout(wait.timer);
    wait.timer = 0;
    if (wait.video && wait.loadedDataHandler) {
      try { wait.video.removeEventListener('loadeddata', wait.loadedDataHandler); } catch (e) { }
    }
    if (wait.raf1 && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(wait.raf1);
    if (wait.raf2 && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(wait.raf2);
    wait.raf1 = 0;
    wait.raf2 = 0;
    wait.loadedDataHandler = null;
    return true;
  }

  function firstFrameReady() {
    if (!releaseWait()) return;
    if (!wallpaperEngineNativeStartIsCurrent(item, token)
      || wallpaperEngineNativeSessionId !== sessionId
      || wallpaperEngineCaptureStream !== video.srcObject) return;
    // 捕获渲染（DWM 表面）模式下，主进程在返回前就已经确认过表面并清掉了 grant，
    // 这里不能再发 ACK（发了也匹配不上，只会被判失败）。
    if (wallpaperEngineCaptureMode === 'main-prepared-glass') {
      calibrateWallpaperEngineCaptureViewport(video, runtime);
      wallpaperEngineLayerReady('video', token);
      clearWallpaperEngineFreezeFrame(false);
      return;
    }
    reportWallpaperEngineCaptureResult(sessionId, true).then(function (acknowledgement) {
      if (!wallpaperEngineNativeStartIsCurrent(item, token)
        || wallpaperEngineNativeSessionId !== sessionId
        || wallpaperEngineCaptureStream !== video.srcObject) return;
      if (!acknowledgement
        || acknowledgement.ok !== true
        || acknowledgement.accepted !== true
        || acknowledgement.captureReady !== true) {
        wallpaperEngineRuntimeError = String(acknowledgement && acknowledgement.error || 'WALLPAPER_CAPTURE_CONFIRMATION_FAILED');
        wallpaperEngineLayerFailed(item, 'engine', token);
        return;
      }
      calibrateWallpaperEngineCaptureViewport(video, runtime);
      wallpaperEngineLayerReady('video', token);
      clearWallpaperEngineFreezeFrame(false);
    });
  }

  function firstFrameTimedOut() {
    if (!releaseWait()) return;
    if (!wallpaperEngineNativeStartIsCurrent(item, token) || wallpaperEngineNativeSessionId !== sessionId) return;
    wallpaperEngineLayerFailed(item, 'engine', token);
  }

  wait.timer = setTimeout(firstFrameTimedOut, WALLPAPER_ENGINE_FIRST_FRAME_TIMEOUT_MS);
  if (typeof video.requestVideoFrameCallback === 'function') {
    wait.callbackId = video.requestVideoFrameCallback(function () { firstFrameReady(); });
  } else {
    wait.loadedDataHandler = function () {
      // loadeddata can reflect the reused video element's previous source.
      // Two paints after this session's event ensure its new pixels presented.
      wait.raf1 = requestAnimationFrame(function () {
        wait.raf2 = requestAnimationFrame(function () { firstFrameReady(); });
      });
    };
    video.addEventListener('loadeddata', wait.loadedDataHandler, { once: true });
  }
}

function wallpaperEngineNativeStartIsCurrent(item, token) {
  return token === wallpaperEngineLayerToken
    && wallpaperEngineSelection.active
    && wallpaperEngineSelection.id === item.id
    && !wallpaperEngineNativeHostUnavailable();
}

function wallpaperEngineGlassSamplerIsCurrent(sessionId, layerToken, captureToken) {
  return captureToken === wallpaperEngineGlassCaptureToken
    && layerToken === wallpaperEngineLayerToken
    && String(wallpaperEngineNativeSessionId || '') === String(sessionId || '')
    && wallpaperEngineSelection.active
    && wallpaperEngineSelection.kind === 'engine'
    && wallpaperEngineCaptureMode === 'dwm-thumbnail'
    && document.body.classList.contains('wallpaper-engine-dwm-active');
}

function waitForWallpaperEngineGlassSamplerFrame(video, stream, timeoutMs) {
  return new Promise(function (resolve) {
    var settled = false;
    var timer = 0;
    var pollTimer = 0;
    function finish(ok) {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      if (pollTimer) clearTimeout(pollTimer);
      resolve(ok === true);
    }
    function ready() {
      var track = stream && stream.getVideoTracks ? stream.getVideoTracks()[0] : null;
      return !!(video && video.srcObject === stream && track && track.readyState === 'live'
        && video.readyState >= 2 && video.videoWidth >= 2 && video.videoHeight >= 2);
    }
    function poll() {
      if (ready()) { finish(true); return; }
      pollTimer = setTimeout(poll, 40);
    }
    timer = setTimeout(function () { finish(false); }, Math.max(1000, Number(timeoutMs) || 5000));
    poll();
  });
}

function sampleWallpaperEngineGlassSamplerPixels(video) {
  if (!video || video.readyState < 2 || video.videoWidth < 2 || video.videoHeight < 2) return null;
  try {
    var canvas = document.createElement('canvas');
    canvas.width = 24;
    canvas.height = 14;
    var context = canvas.getContext('2d', { alpha: false, willReadFrequently: true });
    if (!context) return null;
    context.drawImage(video, 0, 0, canvas.width, canvas.height);
    var rgba = context.getImageData(0, 0, canvas.width, canvas.height).data;
    var rgb = new Uint8Array(canvas.width * canvas.height * 3);
    for (var sourceIndex = 0, targetIndex = 0; sourceIndex < rgba.length; sourceIndex += 4) {
      rgb[targetIndex++] = rgba[sourceIndex];
      rgb[targetIndex++] = rgba[sourceIndex + 1];
      rgb[targetIndex++] = rgba[sourceIndex + 2];
    }
    return rgb;
  } catch (e) {
    return null;
  }
}

function wallpaperEngineGlassSamplerPixelDifference(first, second) {
  if (!first || !second || first.length !== second.length || !first.length) return 0;
  var difference = 0;
  for (var index = 0; index < first.length; index += 1) {
    difference += Math.abs(first[index] - second[index]);
  }
  return difference / first.length;
}

function waitForWallpaperEngineGlassSamplerPixelChange(video, stream, baseline, timeoutMs) {
  return new Promise(function (resolve) {
    var settled = false;
    var pollTimer = 0;
    var deadline = performance.now() + Math.max(800, Number(timeoutMs) || 3200);
    function finish(result) {
      if (settled) return;
      settled = true;
      if (pollTimer) clearTimeout(pollTimer);
      resolve(result || null);
    }
    function poll() {
      var track = stream && stream.getVideoTracks ? stream.getVideoTracks()[0] : null;
      if (!video || video.srcObject !== stream || !track || track.readyState !== 'live') {
        finish(null);
        return;
      }
      var current = sampleWallpaperEngineGlassSamplerPixels(video);
      var difference = wallpaperEngineGlassSamplerPixelDifference(baseline, current);
      if (current && (!baseline || difference >= 1.25)) {
        finish({ pixels: current, meanAbsoluteRgb: difference });
        return;
      }
      if (performance.now() >= deadline) { finish(null); return; }
      pollTimer = setTimeout(poll, 45);
    }
    pollTimer = setTimeout(poll, 80);
  });
}

// Win10 上玻璃采样一旦真的建立捕获流，系统必然给被捕获窗口画一圈黄框。手动切换开关时已经
// 提示过一次，但"存档里开着、用户早已忘记"的情况不会经过那条路径：壁纸每次启动都会默默
// 重建捕获流，黄框看起来就像凭空出现的。这里在真正调度采样前补一次提醒，每个会话只提醒
// 一次，避免每次重开壁纸都弹。
// On Win10 the glass sampler always paints the system capture border once a capture stream is
// really up. Toggling the setting already warns once, but a value stored long ago never goes
// through that path: the border then looks like it appeared out of nowhere. Remind once per
// session, right before the capture is scheduled.
var wallpaperEngineGlassBorderNotified = false;

function notifyWallpaperEngineGlassSamplerBorder() {
  if (wallpaperEngineGlassBorderNotified) return false;
  if (typeof wallpaperEngineBorderlessCaptureSupported !== 'function') return false;
  // 判定函数拿不到系统版本时返回 false，那是"不确定"而不是"确定有黄框"，不该拿它去打扰
  // 用户。只有明确读到版本号、且确实低于 Win11 门槛时才提醒。
  // The helper returns false for an unknown release, which means undecided rather than bordered;
  // only a real release below the Win11 threshold earns a reminder.
  var release = window.desktopWindow && window.desktopWindow.systemRelease;
  if (typeof release !== 'string' || !release) return false;
  if (wallpaperEngineBorderlessCaptureSupported()) return false;
  wallpaperEngineGlassBorderNotified = true;
  if (typeof showToast === 'function') {
    showToast(wallpaperEngineLibraryText('we_glass_sampling_warning')
      + wallpaperEngineLibraryText('we_disable_glass_sampling'));
  }
  return true;
}

function scheduleWallpaperEngineGlassSamplerCapture(sessionId, layerToken, attempt) {
  if (wallpaperEngineGlassCaptureRetryTimer) clearTimeout(wallpaperEngineGlassCaptureRetryTimer);
  wallpaperEngineGlassCaptureRetryTimer = 0;
  attempt = Math.max(0, Number(attempt) || 0);
  wallpaperEngineGlassCaptureRetryAttempt = attempt;
  if (attempt > 4 || layerToken !== wallpaperEngineLayerToken
    || String(wallpaperEngineNativeSessionId || '') !== String(sessionId || '')) return false;
  // 捕获渲染把 DWM 表面几何设成了整窗（否则采不到完整画面）；玻璃采样会把它改回控制栏那块，
  // 两边抢同一份几何 —— 开了捕获渲染就先让玻璃采样让路。
  if (fx.wallpaperEngineCaptureRender === true) return false;
  wallpaperEngineGlassCaptureRetryTimer = setTimeout(function () {
    wallpaperEngineGlassCaptureRetryTimer = 0;
    ensureWallpaperEngineGlassSamplerCapture(sessionId, layerToken, attempt);
  }, attempt === 0 ? 90 : Math.min(2400, 260 * Math.pow(1.8, attempt)));
  return true;
}

async function ensureWallpaperEngineGlassSamplerCapture(sessionId, layerToken, attempt) {
  sessionId = String(sessionId || '');
  attempt = Math.max(0, Number(attempt) || 0);
  var api = wallpaperEngineDesktopApi();
  var video = document.getElementById('wallpaper-engine-glass-sampler-video');
  if (!api || typeof api.prepareWallpaperEngineGlassCapture !== 'function' || !video
    || !/^[a-f0-9]{24}$/i.test(sessionId)
    || layerToken !== wallpaperEngineLayerToken
    || sessionId !== String(wallpaperEngineNativeSessionId || '')
    || fx.wallpaperEngineGlassSampler === false
    || wallpaperEngineCaptureMode !== 'dwm-thumbnail') return false;
  var activeTrack = wallpaperEngineGlassCaptureStream && wallpaperEngineGlassCaptureStream.getVideoTracks
    ? wallpaperEngineGlassCaptureStream.getVideoTracks()[0] : null;
  if (activeTrack && activeTrack.readyState === 'live'
    && String(video.dataset.wallpaperEngineSession || '') === sessionId) {
    document.body.classList.add('wallpaper-engine-glass-sampler-ready');
    return true;
  }
  if (typeof syncWallpaperEngineControlGlassSurface === 'function') {
    syncWallpaperEngineControlGlassSurface(true);
  }
  stopWallpaperEngineGlassCaptureStream(false);
  var captureToken = ++wallpaperEngineGlassCaptureToken;
  try {
    await new Promise(function (resolve) { setTimeout(resolve, 90); });
    if (!wallpaperEngineGlassSamplerIsCurrent(sessionId, layerToken, captureToken)) return false;
    var prepared = await api.prepareWallpaperEngineGlassCapture({
      sessionId: sessionId,
      fps: Math.min(60, wallpaperEngineRuntimeCaptureFps())
    });
    if (!wallpaperEngineGlassSamplerIsCurrent(sessionId, layerToken, captureToken)) {
      stopWallpaperEnginePreparedGlassCaptureStreams(sessionId);
      return false;
    }
    if (!prepared || prepared.ok !== true || prepared.capturePrepared !== true) {
      throw new Error(prepared && prepared.error || 'WALLPAPER_GLASS_CAPTURE_PREPARE_FAILED');
    }
    var stream = takeWallpaperEnginePreparedGlassCaptureStream(sessionId);
    var track = stream && stream.getVideoTracks ? stream.getVideoTracks()[0] : null;
    if (!track) {
      stopWallpaperEngineMediaStream(stream);
      throw new Error('WALLPAPER_GLASS_CAPTURE_PREPARED_STREAM_MISSING');
    }
    wallpaperEngineGlassCaptureStream = stream;
    video.dataset.wallpaperEngineSession = sessionId;
    video.muted = true;
    video.loop = false;
    video.playsInline = true;
    video.srcObject = stream;
    try { track.contentHint = 'motion'; } catch (e) { }
    var playResult = video.play();
    if (playResult && typeof playResult.catch === 'function') await playResult.catch(function () { return null; });
    var frameReady = await waitForWallpaperEngineGlassSamplerFrame(video, stream, 5000);
    if (!frameReady || !wallpaperEngineGlassSamplerIsCurrent(sessionId, layerToken, captureToken)
      || video.srcObject !== stream) {
      throw new Error('WALLPAPER_GLASS_CAPTURE_FIRST_FRAME_TIMEOUT');
    }
    var primingPixels = sampleWallpaperEngineGlassSamplerPixels(video);
    if (typeof api.activateWallpaperEngineDwmSurface !== 'function') {
      throw new Error('WALLPAPER_ENGINE_DWM_ACTIVATE_HANDLER_MISSING');
    }
    var activated = await api.activateWallpaperEngineDwmSurface({ sessionId: sessionId });
    if (!activated || activated.ok !== true || activated.active !== true
      || !wallpaperEngineGlassSamplerIsCurrent(sessionId, layerToken, captureToken)) {
      throw new Error(activated && activated.error || 'WALLPAPER_ENGINE_DWM_SURFACE_FAILED');
    }
    // The capture session was opened while the helper HWND was a plain black
    // surface. Confirm its pixels changed after DWM activation before exposing
    // the clipped sampler beneath the saved SVG glass. This remains reliable
    // even when Chromium marks the transparent host as document.hidden.
    var livePixels = await waitForWallpaperEngineGlassSamplerPixelChange(video, stream, primingPixels, 3600);
    if (!livePixels || !wallpaperEngineGlassSamplerIsCurrent(sessionId, layerToken, captureToken)) {
      throw new Error('WALLPAPER_GLASS_CAPTURE_LIVE_PIXELS_TIMEOUT');
    }
    wallpaperEngineGlassCaptureRetryAttempt = 0;
    document.body.classList.add('wallpaper-engine-glass-sampler-ready');
    try {
      window.__mineradioWallpaperEngineGlassSamplerState = {
        ok: true,
        sessionId: sessionId,
        captureMode: 'dwm-glass-svg-sampler',
        videoWidth: Number(video.videoWidth) || 0,
        videoHeight: Number(video.videoHeight) || 0,
        meanAbsoluteRgbFromPriming: Number(livePixels.meanAbsoluteRgb) || 0,
        trackSettings: typeof track.getSettings === 'function' ? track.getSettings() : null
      };
    } catch (e2) { }
    track.addEventListener('ended', function () {
      if (!wallpaperEngineGlassSamplerIsCurrent(sessionId, layerToken, captureToken)) return;
      stopWallpaperEngineGlassCaptureStream(false);
      scheduleWallpaperEngineGlassSamplerCapture(sessionId, layerToken, 1);
    }, { once: true });
    video.onerror = function () {
      if (!wallpaperEngineGlassSamplerIsCurrent(sessionId, layerToken, captureToken)) return;
      stopWallpaperEngineGlassCaptureStream(false);
      scheduleWallpaperEngineGlassSamplerCapture(sessionId, layerToken, 1);
    };
    return true;
  } catch (error) {
    if (captureToken === wallpaperEngineGlassCaptureToken) {
      try {
        window.__mineradioWallpaperEngineGlassSamplerState = {
          ok: false,
          sessionId: sessionId,
          captureMode: 'dwm-glass-svg-sampler',
          error: String(error && (error.message || error.name) || error || 'WALLPAPER_GLASS_CAPTURE_FAILED').slice(0, 500)
        };
      } catch (e3) { }
      stopWallpaperEngineGlassCaptureStream(false);
      scheduleWallpaperEngineGlassSamplerCapture(sessionId, layerToken, attempt + 1);
    }
    return false;
  }
}

async function startWallpaperEngineNativeBackground(item, token) {
  // 完整桌面模式期间不允许拉起 WE 原生场景：背景由桌面壁纸提供，拉起只会多出一个
  // 按自己矩形合成的窗口盖在界面上。
  // Never launch the native WE scene while desktop mode owns the backdrop: it would add a
  // window composited at its own rectangle on top of the UI.
  if (typeof desktopBackdropUsesDesktopWallpaper === 'function' && desktopBackdropUsesDesktopWallpaper()) {
    var skipped = new Error('WALLPAPER_ENGINE_DESKTOP_BACKDROP_ACTIVE');
    skipped.code = 'WALLPAPER_ENGINE_DESKTOP_BACKDROP_ACTIVE';
    throw skipped;
  }
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.startWallpaperEngineScene !== 'function') throw new Error('WALLPAPER_ENGINE_RUNTIME_UNAVAILABLE');
  if (!wallpaperEngineNativeStartIsCurrent(item, token)) throw new Error('WALLPAPER_ENGINE_START_SUPERSEDED');
  var result = await api.startWallpaperEngineScene({
    id: item.id,
    width: Math.max(640, Math.min(3840, Math.round(window.innerWidth || 1920))),
    height: Math.max(360, Math.min(2160, Math.round(window.innerHeight || 1080))),
    // 捕获渲染上限直接按运行期目标帧率（vsync→刷新率，固定档 45/60/75/90/120）传，
    // 不再传 0 让主进程回落到旧默认值。
    fps: wallpaperEngineRuntimeCaptureFps(),
    silentWindows: fx.wallpaperEngineSilentWindows !== false,
    // 默认 true（静音）；这张壁纸上次被用户设为「允许出声」时从启动起就带声音。
    muteAudio: wallpaperEngineAudioMutedForId(item.id),
    // 捕获渲染（默认关）：让主进程把壁纸窗口抓成视频流，改由本进程绘制，绕开跨窗口合成。
    // 只走原生场景这条路（MR 自己播的视频壁纸不经过这里）。
    captureRender: fx.wallpaperEngineCaptureRender === true && !wallpaperEngineCaptureRenderFallback
  });
  if (!result || result.ok === false) {
    var failedSessionId = String(result && result.sessionId || '');
    if (/^[a-f0-9]{24}$/i.test(failedSessionId)) {
      stopWallpaperEnginePreparedCaptureStreams(failedSessionId);
      await reportWallpaperEngineCaptureResult(failedSessionId, false);
      await stopWallpaperEngineNativeSession(failedSessionId);
    }
    throw (function () {
      var startFailure = new Error(result && result.error || 'WALLPAPER_ENGINE_SCENE_START_FAILED');
      // 关窗失败的阶段决定界面该说什么：等待窗口内没收尾还可能再试成功，窗口校验失败则
      // 重试多少次都一样。主进程会把阶段一起报上来。
      // The failing stage decides the message: a teardown that outlived the wait may still
      // succeed on a second attempt, a window validation failure never will.
      if (result && result.errorStage) startFailure.closeStage = String(result.errorStage);
      if (result && result.errorDetail) startFailure.nativeDetail = String(result.errorDetail);
      return startFailure;
    }());
  }
  var sessionId = String(result.sessionId || '');
  if (!/^[a-f0-9]{24}$/i.test(sessionId)) throw new Error('WALLPAPER_ENGINE_SESSION_INVALID');
  if (!wallpaperEngineNativeStartIsCurrent(item, token)) {
    stopWallpaperEnginePreparedCaptureStreams(sessionId);
    await reportWallpaperEngineCaptureResult(sessionId, false);
    await stopWallpaperEngineNativeSession(sessionId);
    throw new Error('WALLPAPER_ENGINE_START_SUPERSEDED');
  }
  if (result.captureMode === 'dwm-thumbnail') {
    stopWallpaperEnginePreparedCaptureStreams();
    stopWallpaperEnginePreparedGlassCaptureStreams();
    stopWallpaperEngineCaptureStream(false);
    wallpaperEngineCaptureMode = 'dwm-thumbnail';
    wallpaperEngineNativeSessionId = sessionId;
    syncWallpaperEngineAudioSession(sessionId, wallpaperEngineAudioMutedForId(item.id));
    applyWallpaperEngineVisualSettings(true);
    var dwmAcknowledgement = await reportWallpaperEngineCaptureResult(sessionId, true);
    if (!wallpaperEngineNativeStartIsCurrent(item, token)
      || wallpaperEngineNativeSessionId !== sessionId) return;
    if (!dwmAcknowledgement
      || dwmAcknowledgement.ok !== true
      || dwmAcknowledgement.accepted !== true
      || dwmAcknowledgement.captureReady !== true) {
      wallpaperEngineRuntimeError = String(dwmAcknowledgement && dwmAcknowledgement.error
        || 'WALLPAPER_ENGINE_DWM_SURFACE_FAILED');
      wallpaperEngineLayerFailed(item, 'engine', token);
      return;
    }
    wallpaperEngineLayerReady('dwm', token);
    clearWallpaperEngineFreezeFrame(false);
    return;
  }
  // 捕获渲染：后台抓帧进程把 WE 播窗转成本机 MJPEG，这里只挂一个 <img>，不走 MediaStream。
  // Chromium 完全抓不到那个窗口（DirectComposition），所以只能走这条。
  if (result.captureMode === 'capture-worker' && result.captureStreamUrl) {
    stopWallpaperEngineGlassCaptureStream(false);
    stopWallpaperEnginePreparedCaptureStreams(sessionId);
    var captureImage = document.getElementById('wallpaper-engine-capture-image');
    var captureLayer = document.getElementById('wallpaper-engine-layer');
    if (!captureImage || !captureLayer) {
      await stopWallpaperEngineNativeSession(sessionId);
      throw new Error('WALLPAPER_ENGINE_VIDEO_LAYER_MISSING');
    }
    stopWallpaperEngineCaptureStream(true);
    captureImage.src = String(result.captureStreamUrl);
    captureLayer.classList.add('capture-ready');
    wallpaperEngineCaptureMode = 'capture-worker';
    wallpaperEngineNativeSessionId = sessionId;
    syncWallpaperEngineAudioSession(sessionId, wallpaperEngineAudioMutedForId(item.id));
    wallpaperEngineLayerReady('video', token);
    clearWallpaperEngineFreezeFrame(false);
    // 🔴 必须发这个 ACK：主进程只有"确认过"的会话才会跟随宿主矩形做对齐（host-bounds follow）。
    // 之前这里直接 return，会话永远不确认 → 用户拖动窗口时 WE 原生窗口停在旧位置，
    // 屏幕上就多出一块没对齐的壁纸（截图里那个比窗口大一圈的蓝块）。
    // skipDwmSurface：确认只做静音，不再起 DWM 缩略图表面（否则又多一层）。
    reportWallpaperEngineCaptureResult(sessionId, true, { skipDwmSurface: true }).then(function (acknowledgement) {
      if (!wallpaperEngineNativeStartIsCurrent(item, token)) return;
      if (acknowledgement && acknowledgement.captureReady === true) return;
      // 确认失败不代表画面坏了（捕获层已经在跑），记下来即可。
      wallpaperEngineRuntimeError = String(acknowledgement && acknowledgement.error || 'WALLPAPER_CAPTURE_CONFIRMATION_FAILED');
    });
    return;
  }
  // 捕获渲染用的是 DWM 辅助表面的预制流（WE 场景窗口本身抓不到）；普通兜底路径仍取我们自己的流。
  var glassCaptureRender = result.captureMode === 'main-prepared-glass';
  var stream = glassCaptureRender
    ? takeWallpaperEnginePreparedGlassCaptureStream(sessionId)
    : takeWallpaperEnginePreparedCaptureStream(sessionId);
  if (!stream) {
    // 捕获渲染这个模式下主进程已经确认过表面，渲染端不再发 ACK（发了也没有对应的 grant）。
    if (!glassCaptureRender) await reportWallpaperEngineCaptureResult(sessionId, false);
    await stopWallpaperEngineNativeSession(sessionId);
    throw new Error(result.captureError || 'WALLPAPER_CAPTURE_PREPARED_STREAM_MISSING');
  }
  if (!wallpaperEngineNativeStartIsCurrent(item, token)) {
    stopWallpaperEngineMediaStream(stream);
    await reportWallpaperEngineCaptureResult(sessionId, false);
    await stopWallpaperEngineNativeSession(sessionId);
    throw new Error('WALLPAPER_ENGINE_START_SUPERSEDED');
  }
  var video = document.getElementById('wallpaper-engine-video');
  if (!video) {
    stopWallpaperEngineMediaStream(stream);
    await reportWallpaperEngineCaptureResult(sessionId, false);
    await stopWallpaperEngineNativeSession(sessionId);
    throw new Error('WALLPAPER_ENGINE_VIDEO_LAYER_MISSING');
  }
  stopWallpaperEngineCaptureStream(true);
  wallpaperEngineCaptureStream = stream;
  wallpaperEngineCaptureMode = glassCaptureRender
    ? 'main-prepared-glass'
    : (result.captureMode === 'main-prepared' ? 'main-prepared' : 'renderer-prepared');
  wallpaperEngineNativeSessionId = sessionId;
  syncWallpaperEngineAudioSession(sessionId, wallpaperEngineAudioMutedForId(item.id));
  video.muted = true;
  video.loop = false;
  video.playsInline = true;
  video.onloadedmetadata = function () {
    if (token !== wallpaperEngineLayerToken) return;
    calibrateWallpaperEngineCaptureViewport(video, result);
    requestWallpaperEngineVideoPlayback(video, item, 'engine', token, false, 0);
  };
  video.srcObject = stream;
  waitForWallpaperEngineVideoFirstFrame(video, item, token, sessionId, result);
  var track = stream.getVideoTracks && stream.getVideoTracks()[0];
  if (track) {
    try { track.contentHint = 'motion'; } catch (e2) { }
    track.addEventListener('ended', function () {
      if (token !== wallpaperEngineLayerToken || wallpaperEngineNativeHostUnavailable()) return;
      wallpaperEngineLayerFailed(item, 'engine', token);
    }, { once: true });
  }
  video.onerror = function () { wallpaperEngineLayerFailed(item, 'engine', token); };
  requestWallpaperEngineVideoPlayback(video, item, 'engine', token, false, 0);
}

function wallpaperEnginePlayWasInterrupted(error) {
  var name = String(error && error.name || '');
  var message = String(error && error.message || error || '');
  return name === 'AbortError' || /interrupted|pause\(\)|new load request/i.test(message);
}

function wallpaperEngineRuntimeErrorText(error) {
  var code = String(error && (error.code || error.message) || error || '');
  if (/WALLPAPER_ENGINE_HOST_ELEVATED/.test(code)) return wallpaperEngineLibraryText('we_admin_block_capture');
  if (/WALLPAPER_ENGINE_NOT_INSTALLED/.test(code)) return wallpaperEngineLibraryText('we_engine_not_found');
  if (/WALLPAPER_ENGINE_SIGNATURE_INVALID/.test(code)) return wallpaperEngineLibraryText('we_runtime_signature_invalid');
  if (/WALLPAPER_ENGINE_WINDOW_CLOSE_FAILED/.test(code)) {
    // 关窗失败分两种：窗口在等待窗口内没关掉（再试一次通常就好了），或者控制器根本没认出
    // 那个窗口（标题 / 进程校验不通过）。后者重试再多次也没有用，不能对用户说"请稍后重试"。
    // Two cases: the HWND outlived the wait (a retry usually helps), or the controller never
    // recognised the window at all (title/process validation). Retrying the latter is futile.
    if (String(error && error.closeStage || '') === 'control') {
      return wallpaperEngineLibraryText('we_prev_takeover_failed');
    }
    return wallpaperEngineLibraryText('we_prev_winddown');
  }
  if (/WALLPAPER_ENGINE_DWM_SURFACE_FAILED|WALLPAPER_ENGINE_PARALLAX_RELAY_FAILED/.test(code)) return wallpaperEngineLibraryText('we_mouse_parallax_failed');
  if (/WALLPAPER_ENGINE_CONTROL_FAILED/.test(code)) return wallpaperEngineLibraryText('we_scene_control_not_ready');
  if (/WALLPAPER_ENGINE_WINDOW_TIMEOUT/.test(code)) return wallpaperEngineLibraryText('we_scene_start_timeout');
  if (/WALLPAPER_ENGINE_CAPTURE_UNAVAILABLE|WALLPAPER_CAPTURE_UNSUPPORTED/.test(code)) return wallpaperEngineLibraryText('we_live_capture_unsupported');
  if (/InvalidStateError/.test(code)) return wallpaperEngineLibraryText('we_live_needs_foreground');
  if (/NotAllowedError|Permission denied|PermissionDismissed/i.test(code)) return wallpaperEngineLibraryText('we_live_capture_denied');
  if (/NotReadableError/.test(code)) return wallpaperEngineLibraryText('we_live_channel_busy');
  if (/WALLPAPER_ENGINE_REFRESH_SUPERSEDED/.test(code)) return wallpaperEngineLibraryText('we_live_switching');
  if (/WALLPAPER_CAPTURE_PREPARE_TIMEOUT/.test(code)) return wallpaperEngineLibraryText('we_live_connect_timeout');
  if (/WALLPAPER_CAPTURE_PREPARE_HANDLER_MISSING|WALLPAPER_CAPTURE_PREPARED_STREAM_MISSING/.test(code)) return wallpaperEngineLibraryText('we_live_connect_not_ready');
  if (/WALLPAPER_CAPTURE_FAILED|WALLPAPER_CAPTURE_STREAM_EMPTY/.test(code)) return wallpaperEngineLibraryText('we_live_connect_failed');
  if (/WALLPAPER_SCENE_PACKAGE_INVALID/.test(code)) return wallpaperEngineLibraryText('we_invalid_pkgv');
  if (/WALLPAPER_SCENE_MANIFEST_INVALID/.test(code)) return wallpaperEngineLibraryText('we_scene_no_project_json');
  if (/WALLPAPER_SCENE_NOT_FOUND/.test(code)) return wallpaperEngineLibraryText('we_no_scene_pkg');
  return wallpaperEngineLibraryText('we_engine_failed');
}

function requestWallpaperEngineVideoPlayback(video, item, kind, token, revealLayer, attempt) {
  cancelWallpaperEngineVideoRetry();
  if (!video || token !== wallpaperEngineLayerToken || !wallpaperEngineSelection.active) return;
  var hostUnavailable = kind === 'engine' ? wallpaperEngineNativeHostUnavailable() : document.hidden;
  if (hostUnavailable) {
    try { video.pause(); } catch (e) { }
    if (revealLayer) wallpaperEngineLayerReady('video', token);
    return;
  }
  var promise;
  try {
    promise = video.play();
  } catch (error) {
    handleWallpaperEngineVideoPlayFailure(error, video, item, kind, token, revealLayer, attempt);
    return;
  }
  if (!promise || !promise.then) {
    if (revealLayer) wallpaperEngineLayerReady('video', token);
    return;
  }
  promise.then(function () {
    if (token !== wallpaperEngineLayerToken || !wallpaperEngineSelection.active) return;
    if (revealLayer) wallpaperEngineLayerReady('video', token);
  }).catch(function (error) {
    handleWallpaperEngineVideoPlayFailure(error, video, item, kind, token, revealLayer, attempt);
  });
}

function handleWallpaperEngineVideoPlayFailure(error, video, item, kind, token, revealLayer, attempt) {
  if (token !== wallpaperEngineLayerToken || !wallpaperEngineSelection.active) return;
  var hostUnavailable = kind === 'engine' ? wallpaperEngineNativeHostUnavailable() : document.hidden;
  var interrupted = hostUnavailable || wallpaperEnginePlayWasInterrupted(error);
  if (!interrupted) {
    wallpaperEngineLayerFailed(item, kind, token);
    return;
  }
  if (revealLayer) wallpaperEngineLayerReady('video', token);
  if (hostUnavailable || Number(attempt) >= 2) return;
  wallpaperEngineVideoRetryTimer = setTimeout(function () {
    wallpaperEngineVideoRetryTimer = 0;
    requestWallpaperEngineVideoPlayback(video, item, kind, token, false, Number(attempt) + 1);
  }, 160);
}

function clearWallpaperEngineLayerMedia(delay) {
  cancelWallpaperEngineVideoRetry();
  cancelWallpaperEngineFirstFrameWait();
  var token = wallpaperEngineLayerToken;
  var layer = document.getElementById('wallpaper-engine-layer');
  var image = document.getElementById('wallpaper-engine-image');
  var video = document.getElementById('wallpaper-engine-video');
  function release() {
    if (token !== wallpaperEngineLayerToken) return;
    if (layer) layer.classList.remove('ready', 'image-ready', 'video-ready', 'engine-ready', 'freeze-ready', 'preview-source', 'capture-ready');
    // 捕获渲染的 <img> 必须断流，否则服务端那个 MJPEG 连接一直挂着。
    var captureImage = document.getElementById('wallpaper-engine-capture-image');
    if (captureImage) {
      captureImage.removeAttribute('src');
      captureImage.onerror = null;
    }
    clearWallpaperEngineFreezeFrame(true);
    if (image) {
      image.onload = null;
      image.onerror = null;
      image.removeAttribute('src');
    }
    if (video) {
      video.onloadeddata = null;
      video.onerror = null;
      try { video.pause(); } catch (e) { }
      if (video.srcObject) {
        try { video.srcObject = null; } catch (e2) { }
      }
      video.removeAttribute('poster');
      video.removeAttribute('src');
      try { video.load(); } catch (e3) { }
    }
    stopWallpaperEngineCaptureStream();
  }
  if (delay) setTimeout(release, delay);
  else release();
}

function restoreOriginalBackgroundAfterWallpaperEngine() {
  document.body.classList.remove('wallpaper-engine-active', 'wallpaper-engine-dwm-active');
  stopWallpaperEngineGlassCaptureStream(false);
  if (typeof syncWallpaperEngineControlGlassSurface === 'function') {
    syncWallpaperEngineControlGlassSurface(true);
  }
  try {
    if (typeof applyCustomBackground === 'function') applyCustomBackground();
  } catch (e) { }
}

function suspendOriginalBackgroundForWallpaperEngine() {
  var video = document.getElementById('custom-bg-video');
  if (video) {
    try { video.pause(); } catch (e) { }
  }
}

function wallpaperEngineLayerReady(kind, token) {
  if (token !== wallpaperEngineLayerToken || !wallpaperEngineSelection.active) return;
  settleWallpaperEngineLayerWaiters(token);
  if (kind === 'dwm') {
    // 原生场景真的上屏了，把自动补试的额度还回去。
    // The native scene is genuinely on screen; return the auto-retry budget.
    wallpaperEngineNativeAutoRetryUsed = 0;
    cancelWallpaperEngineNativeAutoRetry();
  }
  cancelWallpaperEngineHostRecovery(true);
  var layer = document.getElementById('wallpaper-engine-layer');
  if (!layer) return;
  layer.classList.remove('ready', 'image-ready', 'video-ready', 'engine-ready', 'freeze-ready');
  document.body.classList.toggle('wallpaper-engine-dwm-active', kind === 'dwm');
  if (kind !== 'dwm') {
    stopWallpaperEngineGlassCaptureStream(false);
    layer.classList.add(kind === 'video' ? 'video-ready' : 'image-ready', 'ready');
    if (kind === 'video' && wallpaperEngineSelection.kind === 'engine') layer.classList.add('engine-ready');
    if (kind === 'video' && wallpaperEngineSelection.kind === 'engine') queueWallpaperEnginePointerActivity();
  }
  document.body.classList.add('wallpaper-engine-active');
  // 预览标记只由当前真正上屏的来源决定：选择项自身就是预览兜底，或桌面被动模式退回了封面图。
  // 这样从预览恢复到原生实时运行时会自动摘掉标记，不会把 1:1 限制留在真正的壁纸上。
  // The marker follows whatever is actually on screen: either the selection itself is a
  // preview fallback, or desktop coexistence fell back to the cover art. Recovering into a
  // native scene therefore drops it automatically instead of pinning the real wallpaper.
  markWallpaperEnginePreviewSource(
    wallpaperEngineSelection.kind === 'preview'
    || (wallpaperEngineSelection.kind === 'engine' && wallpaperEngineDesktopPreviewUsesAsset)
  );
  applyWallpaperEngineVisualSettings(true);
  if (kind === 'dwm' && typeof animateWallpaperEngineControlGlassSurface === 'function') {
    animateWallpaperEngineControlGlassSurface(560);
  }
  if (kind === 'dwm' && fx.wallpaperEngineGlassSampler !== false) {
    notifyWallpaperEngineGlassSamplerBorder();
    scheduleWallpaperEngineGlassSamplerCapture(String(wallpaperEngineNativeSessionId || ''), token, 0);
  }
  suspendOriginalBackgroundForWallpaperEngine();
  wallpaperEngineRuntimeError = '';
  updateWallpaperEngineEntryUi();
  renderWallpaperEngineLibrary();
}

function wallpaperEngineLayerFailed(item, attemptedKind, token, failureError) {
  if (token !== wallpaperEngineLayerToken) return;
  settleWallpaperEngineLayerWaiters(token);
  var nativeStopPromise = Promise.resolve({ ok: true });
  if (attemptedKind === 'engine') {
    cancelWallpaperEngineFirstFrameWait();
    var failedSessionId = String(wallpaperEngineNativeSessionId || '');
    if (/^[a-f0-9]{24}$/i.test(failedSessionId)) reportWallpaperEngineCaptureResult(failedSessionId, false);
    stopWallpaperEngineCaptureStream();
    nativeStopPromise = stopWallpaperEngineNativeSession();
    if (wallpaperEngineHostRecoveryInFlight
      && wallpaperEngineHostRecoveryAttempt < WALLPAPER_ENGINE_HOST_RECOVERY_MAX_ATTEMPTS
      && wallpaperEngineDesktopHostIsVisible()) {
      wallpaperEngineHostBoundsPreparing = true;
      wallpaperEngineRuntimeError = '';
      restoreOriginalBackgroundAfterWallpaperEngine();
      clearWallpaperEngineLayerMedia(0);
      updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_restoring_prefix') + (item && item.title || 'Wallpaper Engine') + '…');
      Promise.resolve(nativeStopPromise).finally(function () {
        if (!wallpaperEngineHostRecoveryInFlight || wallpaperEngineHostRecoveryRetryTimer) return;
        wallpaperEngineHostRecoveryRetryTimer = setTimeout(function () {
          wallpaperEngineHostRecoveryRetryTimer = 0;
          if (!wallpaperEngineHostRecoveryInFlight
            || !wallpaperEngineSelection.active
            || wallpaperEngineSelection.kind !== 'engine'
            || !wallpaperEngineDesktopHostIsVisible()) return;
          wallpaperEngineHostBoundsPreparing = false;
          restartWallpaperEngineAfterHostBoundsChange();
        }, 650);
      });
      return;
    }
    cancelWallpaperEngineHostRecovery(true);
    // 关窗失败意味着原生会话根本没起来（多数是 WE 弹出窗口还在收尾）。这类失败重试是真
    // 有用的，而掉到项目预览后界面不会自己回升，用户还未必找得到重试按钮——所以这里先
    // 自己补一次完整的启动流程，只补一次，之后交回给界面上的重试入口。
    // A close failure means the native session never came up (usually a pop-out still tearing
    // down). Retrying genuinely helps here, and a preview fallback never promotes itself back,
    // so re-run the full start once — exactly once — then hand control back to the retry entry.
    if (/WALLPAPER_ENGINE_WINDOW_CLOSE_FAILED/.test(String(failureError && (failureError.code || failureError.message) || failureError || ''))
      && String(failureError && failureError.closeStage || '') !== 'control'
      && wallpaperEngineNativeAutoRetryUsed < 1) {
      wallpaperEngineNativeAutoRetryUsed += 1;
      cancelWallpaperEngineNativeAutoRetry();
      updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_live_winddown'));
      wallpaperEngineNativeAutoRetryTimer = setTimeout(function () {
        wallpaperEngineNativeAutoRetryTimer = 0;
        if (token !== wallpaperEngineLayerToken
          || !wallpaperEngineSelection.active
          || wallpaperEngineSelection.kind !== 'engine'
          || wallpaperEngineSelection.id !== (item && item.id)) return;
        wallpaperEngineRuntimeError = '';
        applyWallpaperEngineBackground(item, false);
      }, WALLPAPER_ENGINE_NATIVE_AUTO_RETRY_DELAY_MS);
      return;
    }
  }
  if (attemptedKind === 'media' && item && item.nativeVideoPlayable && !wallpaperEngineMediaNativeFallbackUsed) {
    // 内置 <video> 只有 H.264/VP9 一类解码器，MPEG-4 Part 2、HEVC 的壁纸会直接报
    // MEDIA_ERR_SRC_NOT_SUPPORTED。这时别急着退回封面图：本机 WE 引擎的播放窗口能解
    // 这些编码（实测 mp4v 项目出画面），改走原生窗口比一张 512×288 的预览有用。
    // The built-in <video> only decodes H.264/VP9-class media; MPEG-4 Part 2 or HEVC
    // projects fail with MEDIA_ERR_SRC_NOT_SUPPORTED. The local engine window does play
    // them (measured with an mp4v project), so upgrade instead of dropping to the cover art.
    wallpaperEngineMediaNativeFallbackUsed = 1;
    wallpaperEngineSelection.kind = 'engine';
    wallpaperEngineRuntimeError = '';
    // 记下来：下次启动直接按引擎模式恢复，不必再让 <video> 失败一遍。
    // Persist it so the next launch resumes in engine mode instead of failing again.
    if (typeof saveWallpaperEngineSelection === 'function') saveWallpaperEngineSelection();
    updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_video_native_fallback'));
    applyWallpaperEngineBackground(item, true);
    return;
  }
  if ((attemptedKind === 'media' || attemptedKind === 'engine') && item && item.hasPreview) {
    wallpaperEngineSelection.kind = 'preview';
    wallpaperEngineSelection.mediaType = 'image';
    showToast(attemptedKind === 'engine' ? ((wallpaperEngineRuntimeError || wallpaperEngineLibraryText('we_live_failed')) + wallpaperEngineLibraryText('we_switched_preview_retry')) : wallpaperEngineLibraryText('we_media_decode_failed'));
    applyWallpaperEngineBackground(item, true);
    return;
  }
  wallpaperEngineRuntimeError = attemptedKind === 'engine' ? wallpaperEngineLibraryText('we_engine_failed') : wallpaperEngineLibraryText('we_media_unavailable_short');
  restoreOriginalBackgroundAfterWallpaperEngine();
  clearWallpaperEngineLayerMedia(0);
  updateWallpaperEngineEntryUi();
  showToast(wallpaperEngineLibraryText('we_media_unavailable'));
}


// 捕获渲染失败：只回退一次到原生渲染，并明确告诉用户为什么画面"回去了"。
// Returns true when the failure was handled by falling back to native rendering.
function fallbackWallpaperEngineCaptureRender(item, error, token) {
  if (wallpaperEngineCaptureRenderFallback) return false;
  if (!(fx.wallpaperEngineCaptureRender === true)) return false;
  var text = String(error && (error.code || error.message) || error || '');
  if (!/WALLPAPER_CAPTURE_|WALLPAPER_ENGINE_CAPTURE_/.test(text)) return false;
  wallpaperEngineCaptureRenderFallback = true;
  wallpaperEngineRuntimeError = '';
  try {
    showToast(bindingsShelfImmersiveText('bind_we_capture_fallback', "捕获渲染失败，已临时回退到原生渲染（设置保持开启）"));
  } catch (e) { }
  try { logEvent('wallpaper', 'capture-render-fallback', { detail: text.slice(0, 200) }, 'warn'); } catch (e) { }
  applyWallpaperEngineBackground(item, false);
  return true;
}

function applyWallpaperEngineBackground(item, quiet) {
  item = item || wallpaperEngineProjectById(wallpaperEngineSelection.id);
  if (!item || !wallpaperEngineSelection.active) {
    wallpaperEngineRuntimeError = item ? '' : wallpaperEngineLibraryText('we_project_offline');
    restoreOriginalBackgroundAfterWallpaperEngine();
    clearWallpaperEngineLayerMedia(0);
    updateWallpaperEngineEntryUi(item ? '' : wallpaperEngineLibraryText('we_offline_showing_original'));
    return false;
  }
  var nativeReady = item.enginePlayable || item.nativeVideoPlayable;
  var kind = wallpaperEngineSelection.kind === 'engine' && nativeReady
    ? 'engine'
    : (wallpaperEngineSelection.kind === 'media' && item.playable ? 'media' : 'preview');
  if (kind === 'preview' && !item.hasPreview) {
    wallpaperEngineLayerFailed(item, kind, wallpaperEngineLayerToken);
    return false;
  }
  // 只对预览兜底打标；原生引擎与直接媒体走的仍是用户的缩放/位置设置。
  // Only the preview fallback is pinned to 1x; native scenes and direct media keep the
  // user's zoom/position settings.
  markWallpaperEnginePreviewSource(kind === 'preview');
  var layer = document.getElementById('wallpaper-engine-layer');
  var image = document.getElementById('wallpaper-engine-image');
  var video = document.getElementById('wallpaper-engine-video');
  var preserveOutgoingFrame = !!(layer && (layer.classList.contains('ready') || wallpaperEngineSwitchTimer));
  cancelWallpaperEngineSwitchTimer();
  var token = ++wallpaperEngineLayerToken;
  if (kind !== 'engine') stopWallpaperEngineNativeSession();
  restoreOriginalBackgroundAfterWallpaperEngine();
  if (!layer || !image || !video) return false;
  updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_loading_prefix') + (item.title || wallpaperEngineLibraryText('we_wallpaper')) + '…');

  // 引擎冷启是全部模式里最贵的一段（预热后 0.65s、冷启 3.8s+），只许启动一次：
  // 旧帧渐隐期间可以提前并行预载（见下方分支），淡出收尾与常规路径都从这里走。
  // The engine cold start is the most expensive leg (0.65s warm, 3.8s+ cold), so it may be
  // kicked off in parallel while the outgoing DOM frame is still fading; both the fade
  // settle and the plain path funnel through here, and it never starts twice.
  var nativePrefetchStarted = false;
  function ensureNativeStarted() {
    if (nativePrefetchStarted) return;
    nativePrefetchStarted = true;
    startWallpaperEngineNativeBackground(item, token).catch(function (error) {
      if (token !== wallpaperEngineLayerToken) return;
      if (wallpaperEngineNativeHostUnavailable() || /WALLPAPER_ENGINE_START_SUPERSEDED|WALLPAPER_ENGINE_DESKTOP_BACKDROP_ACTIVE/.test(String(error && (error.code || error.message) || error || ''))) return;
      console.warn('[Wallpaper Engine Scene]', error);
      if (fallbackWallpaperEngineCaptureRender(item, error, token)) return;
      wallpaperEngineRuntimeError = wallpaperEngineRuntimeErrorText(error);
      wallpaperEngineLayerFailed(item, kind, token, error);
    });
  }

  function beginWallpaperEngineMediaLoad() {
    if (token !== wallpaperEngineLayerToken || !wallpaperEngineSelection.active || wallpaperEngineSelection.id !== item.id) return;
    if (kind === 'engine' && wallpaperEngineNativeHostUnavailable()) return;
    clearWallpaperEngineLayerMedia(0);
    if (kind === 'engine') {
      ensureNativeStarted();
    } else if (kind === 'media' && item.mediaType === 'video') {
      video.muted = wallpaperEngineAudioMutedForId(item.id);
      video.loop = true;
      video.playsInline = true;
      if (item.hasPreview) video.poster = wallpaperEngineMediaUrl(item, 'preview');
      video.onloadeddata = function () {
        if (token !== wallpaperEngineLayerToken) return;
        requestWallpaperEngineVideoPlayback(video, item, kind, token, true, 0);
      };
      video.onerror = function () { wallpaperEngineLayerFailed(item, kind, token); };
      video.src = wallpaperEngineMediaUrl(item, 'media');
      video.load();
    } else {
      image.onload = function () { wallpaperEngineLayerReady('image', token); };
      image.onerror = function () { wallpaperEngineLayerFailed(item, kind, token); };
      image.src = wallpaperEngineMediaUrl(item, kind === 'media' ? 'media' : 'preview');
    }
  }

  // 切换等待只对"旧帧真的画在 DOM 里"有意义。DWM 模式下可见画面在原生表面，
  // #wallpaper-engine-layer 整个被 CSS 隐藏，440ms 的渐隐对旧场景毫无视觉作用，
  // 却把新壁纸的启动链（引擎冷启最长 3.8s+）推迟到淡出之后才开始。所以分三态：
  //   · 旧画面在原生表面 → 跳过等待，立即加载（Scene → Scene / Scene → 媒体省 460ms）
  //   · 旧画面在 DOM 且新壁纸是 Scene → 保留渐隐，引擎冷启与淡出并行预载
  //   · 其余 → 原有串行（DOM 媒体切换保留渐隐视觉）
  // The fade wait only matters when the outgoing frame is really painted in the DOM. In DWM
  // mode the visible picture lives on the native surface and this layer is CSS-hidden, so the
  // 440ms fade delayed every new wallpaper's start chain for no visual gain. Three paths:
  // native outgoing → skip the wait entirely; DOM outgoing → keep the fade but start the
  // engine cold-start in parallel with it; everything else keeps the original serial flow.
  if (preserveOutgoingFrame && !document.body.classList.contains('wallpaper-engine-dwm-active')) {
    if (kind === 'engine' && !wallpaperEngineNativeHostUnavailable()) ensureNativeStarted();
    clearWallpaperEngineLayerMedia(WALLPAPER_ENGINE_SWITCH_FADE_MS);
    wallpaperEngineSwitchTimer = setTimeout(function () {
      wallpaperEngineSwitchTimer = 0;
      beginWallpaperEngineMediaLoad();
    }, WALLPAPER_ENGINE_SWITCH_FADE_MS + 20);
  } else {
    clearWallpaperEngineLayerMedia(0);
    beginWallpaperEngineMediaLoad();
  }
  if (!quiet) showToast(kind === 'engine' ? wallpaperEngineLibraryText('we_loading_scene') : (kind === 'media' ? wallpaperEngineLibraryText('we_wallpaper_enabled') : wallpaperEngineLibraryText('we_safe_preview_enabled')));
  return true;
}

function activateWallpaperEngineItem(id, options) {
  var item = wallpaperEngineProjectById(id);
  if (!item || (!item.playable && !item.enginePlayable && !item.nativeVideoPlayable && !item.hasPreview)) {
    showToast(wallpaperEngineLibraryText('we_no_safe_media'));
    return;
  }
  // 完整桌面模式下背景由真实桌面壁纸提供：记住这次选择（退出桌面模式后会恢复），
  // 但不要在这里拉起 WE 窗口，否则它又会按自己的矩形压在界面上。
  // Full desktop mode takes the backdrop from the real desktop wallpaper: remember the choice
  // (it is restored after leaving desktop mode) but never launch the WE window here.
  if (typeof desktopBackdropUsesDesktopWallpaper === 'function' && desktopBackdropUsesDesktopWallpaper()) {
    wallpaperEngineSelection = normalizeWallpaperEngineSelection({
      active: true,
      id: item.id,
      title: item.title,
      kind: item.enginePlayable ? 'engine' : (item.playable ? 'media' : 'preview'),
      mediaType: item.enginePlayable ? 'video' : (item.playable ? item.mediaType : 'image'),
      mediaAnimated: item.mediaAnimated,
      projectType: item.projectType,
      hasPreview: item.hasPreview,
      previewAnimated: item.previewAnimated,
      visualOpacity: wallpaperEngineSelection.visualOpacity,
      visualPositionX: wallpaperEngineSelection.visualPositionX,
      visualPositionY: wallpaperEngineSelection.visualPositionY,
      visualScale: wallpaperEngineSelection.visualScale,
      updatedAt: item.updatedAt
    });
    saveWallpaperEngineSelection();
    closeWallpaperEngineLibrary();
    showToast(wallpaperEngineLibraryText('fx_desktop_backdrop_hint'));
    return;
  }
  // 用户主动发起（含界面上的"重试原生运行"），把自动补试的额度重置，否则上面那次
  // 自动补试用光之后，用户手点的重试再失败也不会再自动补。
  // An explicit activation (including the in-app retry entry) restores the auto-retry budget;
  // otherwise a manual retry that fails would get no automatic second attempt.
  // 4.x 适配：手动激活也接入燃烧过渡契约（有 helper 才生效；没有时 run... 同步执行原逻辑）。
  return runWallpaperEngineSwitchWithBurnTransition(function () {
  wallpaperEngineNativeAutoRetryUsed = 0;
  wallpaperEngineMediaNativeFallbackUsed = 0;
  cancelWallpaperEngineNativeAutoRetry();
  // 重试入口要求直接走引擎：视频项目平时优先用内置 <video>（更快、无窗口），
  // 只有用户点"重试"时才跳过它。
  // The retry entry asks for the engine explicitly: video projects normally prefer the
  // built-in <video> (faster, no extra window), so only a manual retry skips it.
  var preferEngine = item.enginePlayable || (options && options.forceEngine === true && item.nativeVideoPlayable);
  wallpaperEngineSelection = normalizeWallpaperEngineSelection({
    active: true,
    id: item.id,
    title: item.title,
    kind: preferEngine ? 'engine' : (item.playable ? 'media' : 'preview'),
    mediaType: preferEngine ? 'video' : (item.playable ? item.mediaType : 'image'),
    mediaAnimated: item.mediaAnimated,
    projectType: item.projectType,
    hasPreview: item.hasPreview,
    previewAnimated: item.previewAnimated,
    visualOpacity: wallpaperEngineSelection.visualOpacity,
    visualPositionX: wallpaperEngineSelection.visualPositionX,
    visualPositionY: wallpaperEngineSelection.visualPositionY,
    visualScale: wallpaperEngineSelection.visualScale,
    updatedAt: item.updatedAt
  });
  wallpaperEngineDesktopPreviewActive = false;
  wallpaperEngineDesktopPreviewUsesAsset = false;
  cancelWallpaperEngineHostRecovery(true);
  saveWallpaperEngineSelection();
  wallpaperEngineRuntimeError = '';
  applyWallpaperEngineBackground(item, false);
  closeWallpaperEngineLibrary();
  return true;
  });
}

// 预览兜底不会自己变回原生实时运行，光靠一次性 toast 里的"再次点击可重试"用户根本找不到
// 入口。这里给一个常驻按钮：重新按项目能力判定一次，能原生跑的重新拉起引擎。
// A preview fallback never promotes itself back to the native scene, and the one-shot
// toast is not a discoverable entry point. Re-resolve the project's capability and retry.
function retryWallpaperEngineNativeRun() {
  if (!wallpaperEngineSelection.active) {
    showToast(wallpaperEngineLibraryText('we_no_active_wallpaper'));
    return;
  }
  var item = wallpaperEngineProjectById(wallpaperEngineSelection.id);
  if (!item) {
    showToast(wallpaperEngineLibraryText('we_offline_reimport'));
    return;
  }
  if (!item.enginePlayable && !item.nativeVideoPlayable) {
    showToast(item.playable
      ? wallpaperEngineLibraryText('we_direct_media')
      : wallpaperEngineLibraryText('we_no_pkgv'));
    return;
  }
  showToast(wallpaperEngineLibraryText('we_retrying_native'));
  activateWallpaperEngineItem(item.id, { forceEngine: true });
}

function deactivateWallpaperEngineBackground(quiet) {
  cancelWallpaperEngineHostRecovery(true);
  cancelWallpaperEngineNativeAutoRetry();
  wallpaperEngineNativeAutoRetryUsed = 0;
  wallpaperEngineMediaNativeFallbackUsed = 0;
  wallpaperEngineDesktopPreviewActive = false;
  wallpaperEngineDesktopPreviewUsesAsset = false;
  wallpaperEngineSelection.active = false;
  if (wallpaperEngineHostBoundsRestartTimer) {
    clearTimeout(wallpaperEngineHostBoundsRestartTimer);
    wallpaperEngineHostBoundsRestartTimer = 0;
  }
  saveWallpaperEngineSelection();
  wallpaperEngineRuntimeError = '';
  cancelWallpaperEngineSwitchTimer();
  cancelWallpaperEngineVideoRetry();
  cancelWallpaperEngineFirstFrameWait();
  wallpaperEngineHostBoundsPreparing = false;
  stopWallpaperEngineCaptureStream();
  stopWallpaperEngineNativeSession();
  ++wallpaperEngineLayerToken;
  restoreOriginalBackgroundAfterWallpaperEngine();
  clearWallpaperEngineFreezeFrame(true);
  clearWallpaperEngineLayerMedia(0);
  updateWallpaperEngineEntryUi();
  renderWallpaperEngineLibrary();
  if (!quiet) showToast(wallpaperEngineLibraryText('we_restored_original_media'));
}

function restartWallpaperEngineAfterHostBoundsChange() {
  if (!wallpaperEngineSelection.active || wallpaperEngineSelection.kind !== 'engine' || wallpaperEngineNativeHostUnavailable()) return;
  var item = wallpaperEngineProjectById(wallpaperEngineSelection.id);
  if (!item || !item.enginePlayable) {
    clearWallpaperEngineFreezeFrame(false);
    return;
  }
  cancelWallpaperEngineSwitchTimer();
  cancelWallpaperEngineVideoRetry();
  cancelWallpaperEngineFirstFrameWait();
  if (wallpaperEngineHostBoundsRestartTimer) {
    clearTimeout(wallpaperEngineHostBoundsRestartTimer);
    wallpaperEngineHostBoundsRestartTimer = 0;
  }
  var token = ++wallpaperEngineLayerToken;
  wallpaperEngineHostRecoveryInFlight = true;
  wallpaperEngineHostRecoveryAttempt += 1;
  wallpaperEngineRuntimeError = '';
  updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_restoring_prefix') + (item.title || 'Wallpaper Engine') + '…');
  startWallpaperEngineNativeBackground(item, token).catch(function (error) {
    if (token !== wallpaperEngineLayerToken) return;
    if (wallpaperEngineNativeHostUnavailable() || /WALLPAPER_ENGINE_START_SUPERSEDED|WALLPAPER_ENGINE_DESKTOP_BACKDROP_ACTIVE/.test(String(error && (error.code || error.message) || error || ''))) return;
    console.warn('[Wallpaper Engine Scene bounds restart]', error);
    if (fallbackWallpaperEngineCaptureRender(item, error, token)) return;
    wallpaperEngineRuntimeError = wallpaperEngineRuntimeErrorText(error);
    wallpaperEngineLayerFailed(item, 'engine', token);
  });
}

function handleWallpaperEngineHostBoundsChange(payload) {
  var phase = String(payload && payload.phase || 'restart');
  if (phase === 'hold') {
    // 主进程决定这次最小化不拆台，随后的 visibilitychange 就不能再拆一次。
    wallpaperEngineHostResidentHold = true;
    wallpaperEngineHostBoundsPreparing = false;
    return;
  }
  if (phase === 'resident') {
    var residentSessionId = String(payload && payload.sessionId || '');
    if (!wallpaperEngineSelection.active || wallpaperEngineSelection.kind !== 'engine') return;
    if (!/^[a-f0-9]{24}$/i.test(residentSessionId)) return;
    var claimedSessionId = String(wallpaperEngineNativeSessionId || '');
    if (claimedSessionId) {
      // 会话没被打断：必须是同一个原生会话，避免切歌/换壁纸后认领到过期会话。
      if (wallpaperEngineCaptureMode !== 'dwm-thumbnail' || residentSessionId !== claimedSessionId) return;
    } else if (!wallpaperEngineHostBoundsPreparing) {
      // 本地也没有待恢复的会话，说明这次恢复与我们无关。
      return;
    }
    // 渲染进程自己的 visibilitychange 拆台会清掉本地会话状态（session id / capture mode 都
    // 没了），而主进程保留的正是同一个原生表面。要求两个 session id 相等就永远不成立：
    // 图层停在空白（背景全黑），残留的 preparing 还会逼出一次整轮重启。
    // 这里重新认领该会话，只恢复渲染侧视觉状态，不重启原生 Scene。
    // The renderer's own visibilitychange teardown clears the local session state while main keeps
    // the very same native surface alive, so requiring equal session ids could never hold again.
    // Re-claim the session instead; only renderer-side visuals are restored.
    wallpaperEngineNativeSessionId = residentSessionId;
    syncWallpaperEngineAudioSession(residentSessionId, wallpaperEngineAudioMutedForId(wallpaperEngineSelection.id));
    wallpaperEngineCaptureMode = 'dwm-thumbnail';
    wallpaperEngineHostResidentHold = false;
    wallpaperEngineHostBoundsPreparing = false;
    wallpaperEngineDesktopPreviewActive = false;
    wallpaperEngineDesktopPreviewUsesAsset = false;
    applyWallpaperEngineVisualSettings(true);
    clearWallpaperEngineFreezeFrame(false);
    if (!wallpaperEngineCaptureStream
      || !wallpaperEngineCaptureStream.getVideoTracks
      || !wallpaperEngineCaptureStream.getVideoTracks().some(function (track) { return track && track.readyState === 'live'; })) {
      scheduleWallpaperEngineGlassSamplerCapture(residentSessionId, wallpaperEngineLayerToken, 0);
    }
    updateWallpaperEngineEntryUi();
    return;
  }
  if (phase === 'restart') {
    if (!wallpaperEngineHostBoundsPreparing && !wallpaperEngineDesktopPreviewActive) return;
    // BrowserWindow.show()/restore can fire before Chromium has published the
    // visible document state. Keep the session suspended until visibilitychange
    // confirms that capture can be created without an immediate preview fallback.
    if (document.hidden && !(payload && payload.forceVisibleHost === true)) return;
    wallpaperEngineDesktopPreviewActive = false;
    wallpaperEngineDesktopPreviewUsesAsset = false;
    wallpaperEngineHostBoundsPreparing = false;
    restartWallpaperEngineAfterHostBoundsChange();
    return;
  }
  if (phase === 'prepare' && typeof window.__mineradioPrepareWallpaperEngineHostBoundsChange === 'function') {
    window.__mineradioPrepareWallpaperEngineHostBoundsChange(payload && payload.sessionId, payload && payload.reason);
  }
}

function wallpaperEngineFilteredProjects() {
  var search = document.getElementById('wallpaper-engine-search');
  var query = String(search && search.value || '').trim().toLowerCase();
  return wallpaperEngineProjects.filter(function (item) {
    if (hiddenWallpaperEngineIds.has(item.id)) return false;
    if (!query) return true;
    return (item.title + ' ' + item.projectType + ' ' + item.sourceLabel + ' ' + item.workshopId).toLowerCase().indexOf(query) >= 0;
  }).sort(function (a, b) {
    var activeA = wallpaperEngineSelection.active && wallpaperEngineSelection.id === a.id ? 1 : 0;
    var activeB = wallpaperEngineSelection.active && wallpaperEngineSelection.id === b.id ? 1 : 0;
    var favA = favoriteWallpaperEngineIds.has(a.id) ? 1 : 0;
    var favB = favoriteWallpaperEngineIds.has(b.id) ? 1 : 0;
    return activeB - activeA || favB - favA || Number(b.playable) - Number(a.playable) || Number(b.enginePlayable) - Number(a.enginePlayable) || a.title.localeCompare(b.title, 'zh-CN');
  });
}

function disconnectWallpaperEnginePreviewObserver() {
  if (wallpaperEnginePreviewObserver) wallpaperEnginePreviewObserver.disconnect();
  wallpaperEnginePreviewObserver = null;
}

function loadWallpaperEnginePreviewsNearViewport() {
  var grid = document.getElementById('wallpaper-engine-grid');
  var modal = document.getElementById('wallpaper-engine-modal');
  if (!grid || (modal && !modal.classList.contains('show'))) return;
  var viewport = grid.getBoundingClientRect();
  grid.querySelectorAll('img[data-src]').forEach(function (image) {
    var rect = image.getBoundingClientRect();
    var nearby = rect.bottom >= viewport.top - 220 && rect.top <= viewport.bottom + 220;
    if (nearby) {
      if (!image.getAttribute('src')) image.src = image.dataset.src || '';
    } else if (image.dataset.animated === '1') {
      image.removeAttribute('src');
      image.classList.remove('loaded');
    }
  });
}

function extendWallpaperEngineLibraryNearEnd() {
  var grid = document.getElementById('wallpaper-engine-grid');
  if (!grid || !grid.querySelector('[data-wallpaper-action="load-more"]')) return;
  var remaining = grid.scrollHeight - grid.scrollTop - grid.clientHeight;
  if (remaining > Math.max(280, grid.clientHeight * 0.7)) return;
  wallpaperEngineRenderLimit += WALLPAPER_ENGINE_RENDER_BATCH;
  renderWallpaperEngineLibrary(true);
}

function scheduleWallpaperEnginePreviewViewportUpdate() {
  if (wallpaperEnginePreviewObserver) {
    extendWallpaperEngineLibraryNearEnd();
    return;
  }
  if (wallpaperEnginePreviewScrollTimer) return;
  wallpaperEnginePreviewScrollTimer = setTimeout(function () {
    wallpaperEnginePreviewScrollTimer = 0;
    loadWallpaperEnginePreviewsNearViewport();
    extendWallpaperEngineLibraryNearEnd();
  }, 60);
}

function observeWallpaperEnginePreviews() {
  disconnectWallpaperEnginePreviewObserver();
  var grid = document.getElementById('wallpaper-engine-grid');
  if (!grid || typeof IntersectionObserver === 'undefined') {
    if (grid) {
      grid.querySelectorAll('img[data-src]').forEach(function (img) {
        img.onload = function () { img.classList.add('loaded'); };
      });
      loadWallpaperEnginePreviewsNearViewport();
    }
    return;
  }
  wallpaperEnginePreviewObserver = new IntersectionObserver(function (entries) {
    entries.forEach(function (entry) {
      var img = entry.target;
      if (entry.isIntersecting) {
        if (!img.getAttribute('src')) img.src = img.dataset.src || '';
      } else if (img.dataset.animated === '1') {
        img.removeAttribute('src');
        img.classList.remove('loaded');
      }
    });
  }, { root: grid, rootMargin: '220px 0px', threshold: 0.01 });
  grid.querySelectorAll('img[data-src]').forEach(function (img) {
    img.onload = function () { img.classList.add('loaded'); };
    wallpaperEnginePreviewObserver.observe(img);
  });
  loadWallpaperEnginePreviewsNearViewport();
}

function renderWallpaperEngineManualRoots() {
  var host = document.getElementById('wallpaper-engine-manual-roots');
  if (!host) return;
  var roots = wallpaperEngineLibrarySnapshot && Array.isArray(wallpaperEngineLibrarySnapshot.manualRoots)
    ? wallpaperEngineLibrarySnapshot.manualRoots : [];
  host.innerHTML = roots.map(function (root) {
    return wallpaperEngineLibraryText('we_manual_dir_chip_prefix') + escHtml(root.name || wallpaperEngineLibraryText('we_import_dir')) + '</span>' +
      '<button type="button" data-wallpaper-action="remove-root" data-root-id="' + escHtml(root.id || '') + wallpaperEngineLibraryText('we_remove_dir_btn_suffix');
  }).join('');
}

function renderWallpaperEngineLibrary(preserveRenderLimit) {
  var grid = document.getElementById('wallpaper-engine-grid');
  if (!grid) return;
  var modal = document.getElementById('wallpaper-engine-modal');
  if (modal && !modal.classList.contains('show')) {
    disconnectWallpaperEnginePreviewObserver();
    return;
  }
  if (!preserveRenderLimit) wallpaperEngineRenderLimit = WALLPAPER_ENGINE_RENDER_BATCH;
  disconnectWallpaperEnginePreviewObserver();
  if (wallpaperEngineLibraryBusy) {
    grid.innerHTML = wallpaperEngineLibraryText('we_reading_metadata_html');
    return;
  }
  var items = wallpaperEngineFilteredProjects();
  if (!items.length) {
    grid.innerHTML = '<div class="wallpaper-engine-empty">' + (wallpaperEngineProjects.length ? wallpaperEngineLibraryText('we_no_filter_match') : wallpaperEngineLibraryText('we_empty_with_import_html')) + '</div>';
    return;
  }
  var visibleItems = items.slice(0, wallpaperEngineRenderLimit);
  grid.innerHTML = visibleItems.map(function (item) {
    var favorite = favoriteWallpaperEngineIds.has(item.id);
    var active = wallpaperEngineSelection.active && wallpaperEngineSelection.id === item.id;
    var inRotation = wallpaperEngineRotationSet.has(item.id);
    var preview = item.hasPreview ? wallpaperEngineMediaUrl(item, 'preview') : '';
    return '<article class="wallpaper-engine-card' + (favorite ? ' favorite' : '') + (active ? ' active' : '') + '" tabindex="0" role="button" data-wallpaper-id="' + item.id + '">' +
      (preview ? '<img class="wallpaper-engine-card-preview" data-src="' + escHtml(preview) + '" data-animated="' + (item.previewAnimated ? '1' : '0') + '" alt="" loading="lazy" decoding="async">' : '<div class="wallpaper-engine-card-placeholder"></div>') +
      '<button class="wallpaper-engine-card-star' + (favorite ? ' active' : '') + '" type="button" data-wallpaper-action="favorite" data-wallpaper-id="' + item.id + '" title="' + (favorite ? wallpaperEngineLibraryText('we_unstar') : wallpaperEngineLibraryText('we_star_and_pin')) + '">' + (favorite ? '★' : '☆') + '</button>' +
      '<button class="wallpaper-engine-card-rotation' + (inRotation ? ' active' : '') + '" type="button" data-wallpaper-action="rotation" data-wallpaper-id="' + item.id + '" title="' + escHtml(inRotation ? rotationText('wallpaper_rotation_remove', '从轮换集合移除') : rotationText('wallpaper_rotation_add', '加入轮换集合')) + '">' + (inRotation ? '✓' : '＋') + '</button>' +
      '<button class="wallpaper-engine-card-settings" type="button" data-wallpaper-action="details" data-wallpaper-id="' + item.id + wallpaperEngineLibraryText('we_settings_btn_suffix') +
      '<button class="wallpaper-engine-card-hide" type="button" data-wallpaper-action="hide" data-wallpaper-id="' + item.id + wallpaperEngineLibraryText('we_hide_btn_suffix') +
      '<div class="wallpaper-engine-card-meta">' + escHtml(item.title) + '<small>' + escHtml(wallpaperEngineProjectLabel(item)) + '</small></div>' +
      '</article>';
  }).join('') + (visibleItems.length < items.length
    ? wallpaperEngineLibraryText('we_load_more_btn_prefix') + visibleItems.length + ' / ' + items.length + '</button>'
    : '');
  observeWallpaperEnginePreviews();
}

function normalizeWallpaperEngineProjectDetails(details) {
  details = details && typeof details === 'object' ? details : {};
  var id = String(details.id || '').replace(/[^a-f0-9]/gi, '').slice(0, 24);
  if (id.length !== 24) return null;
  var properties = Array.isArray(details.properties) ? details.properties.slice(0, 256).map(function (property) {
    property = property && typeof property === 'object' ? property : {};
    var key = String(property.key || '').replace(/[^a-z0-9_.-]/gi, '').slice(0, 128);
    if (!key) return null;
    var value = property.value;
    if (typeof value !== 'boolean' && typeof value !== 'number' && typeof value !== 'string') value = null;
    if (typeof value === 'string') value = value.replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, 512);
    var options = Array.isArray(property.options) ? property.options.slice(0, 64).map(function (option) {
      option = option && typeof option === 'object' ? option : {};
      var optionValue = option.value;
      if (typeof optionValue !== 'boolean' && typeof optionValue !== 'number' && typeof optionValue !== 'string') return null;
      return {
        label: String(option.label || wallpaperEngineLibraryText('we_options')).replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, 160),
        value: optionValue
      };
    }).filter(Boolean) : [];
    return {
      key: key,
      label: String(property.label || key).replace(/[\u0000-\u001f\u007f]/g, ' ').replace(/\s+/g, ' ').trim().slice(0, 160) || key,
      type: String(property.type || 'unknown').replace(/[^a-z0-9_-]/gi, '').slice(0, 32) || 'unknown',
      value: value,
      options: options,
      audio: property.audio === true,
      autoMuted: property.autoMuted === true
    };
  }).filter(Boolean) : [];
  return {
    id: id,
    title: String(details.title || 'Wallpaper Engine').replace(/[\u0000-\u001f\u007f]/g, ' ').replace(/\s+/g, ' ').trim().slice(0, 160) || 'Wallpaper Engine',
    projectType: String(details.projectType || 'unknown').replace(/[^a-z0-9_-]/gi, '').slice(0, 32) || 'unknown',
    workshopId: String(details.workshopId || '').replace(/\D/g, '').slice(0, 32),
    propertyCount: Math.max(0, Math.min(256, Number(details.propertyCount) || properties.length)),
    audioPropertyCount: Math.max(0, Math.min(256, Number(details.audioPropertyCount) || 0)),
    mutedAudioPropertyCount: Math.max(0, Math.min(256, Number(details.mutedAudioPropertyCount) || 0)),
    properties: properties
  };
}

function wallpaperEnginePropertyValueLabel(property) {
  if (property.options && property.options.length) {
    var selected = property.options.find(function (option) { return String(option.value) === String(property.value); });
    if (selected) return selected.label;
  }
  if (typeof property.value === 'boolean') return property.value ? wallpaperEngineLibraryText('feature_state_on', '开启') : wallpaperEngineLibraryText('shelf_off', '关闭');
  if (typeof property.value === 'number') return String(Math.round(property.value * 1000) / 1000);
  if (typeof property.value === 'string' && property.value) return property.value;
  return wallpaperEngineLibraryText('bg_media_unset', '未设置');
}

function renderWallpaperEngineProjectDetails(details, error) {
  var drawer = document.getElementById('wallpaper-engine-details-drawer');
  var title = document.getElementById('wallpaper-engine-details-title');
  var summary = document.getElementById('wallpaper-engine-details-summary');
  var properties = document.getElementById('wallpaper-engine-details-properties');
  var weButton = document.getElementById('wallpaper-engine-details-we');
  var workshopButton = document.getElementById('wallpaper-engine-details-workshop');
  if (!drawer || !title || !summary || !properties) return;
  drawer.classList.add('show');
  drawer.setAttribute('aria-hidden', 'false');
  if (error) {
    title.textContent = wallpaperEngineLibraryText('we_project_settings');
    summary.textContent = error;
    properties.innerHTML = wallpaperEngineLibraryText('we_cannot_read_settings_html');
    if (weButton) weButton.disabled = true;
    if (workshopButton) workshopButton.disabled = true;
    return;
  }
  if (!details) {
    title.textContent = wallpaperEngineLibraryText('we_reading_settings');
    summary.textContent = wallpaperEngineLibraryText('we_metadata_only');
    properties.innerHTML = wallpaperEngineLibraryText('we_reading_html');
    if (weButton) weButton.disabled = true;
    if (workshopButton) workshopButton.disabled = true;
    return;
  }
  title.textContent = details.title;
  summary.textContent = wallpaperEngineLibraryText('we_read_prefix') + details.propertyCount + wallpaperEngineLibraryText('we_settings_detected') + details.audioPropertyCount +
    wallpaperEngineLibraryText('we_audio_controls_count') + details.mutedAudioPropertyCount + wallpaperEngineLibraryText('we_items_count');
  properties.innerHTML = details.properties.length ? details.properties.map(function (property) {
    var badge = property.audio
      ? '<span class="wallpaper-engine-property-badge' + (property.autoMuted ? '' : ' warning') + '">' + (property.autoMuted ? wallpaperEngineLibraryText('we_mute_on_load') : wallpaperEngineLibraryText('we_audio_related')) + '</span>'
      : '';
    return '<div class="wallpaper-engine-property-row">' +
      '<div class="wallpaper-engine-property-copy"><strong>' + escHtml(property.label) + '</strong><small>' +
      escHtml(property.key + ' · ' + property.type) + '</small></div>' +
      badge + '<span class="wallpaper-engine-property-value">' + escHtml(wallpaperEnginePropertyValueLabel(property)) + '</span></div>';
  }).join('') : wallpaperEngineLibraryText('we_no_user_props_html');
  var canOpen = /^\d{5,32}$/.test(details.workshopId);
  if (weButton) weButton.disabled = !canOpen;
  if (workshopButton) workshopButton.disabled = !canOpen;
}

async function showWallpaperEngineProjectDetails(id) {
  id = String(id || '');
  var api = wallpaperEngineDesktopApi();
  wallpaperEngineProjectDetailsId = id;
  renderWallpaperEngineProjectDetails(null, '');
  if (!api || typeof api.getWallpaperEngineProjectDetails !== 'function') {
    renderWallpaperEngineProjectDetails(null, wallpaperEngineLibraryText('we_settings_unsupported'));
    return;
  }
  try {
    var response = await api.getWallpaperEngineProjectDetails(id);
    if (wallpaperEngineProjectDetailsId !== id) return;
    if (!response || response.ok === false) throw new Error(response && response.error || wallpaperEngineLibraryText('we_read_failed'));
    var details = normalizeWallpaperEngineProjectDetails(response);
    if (!details) throw new Error(wallpaperEngineLibraryText('we_settings_invalid'));
    renderWallpaperEngineProjectDetails(details, '');
  } catch (error) {
    if (wallpaperEngineProjectDetailsId === id) renderWallpaperEngineProjectDetails(null, error.message || wallpaperEngineLibraryText('we_read_failed'));
  }
}

function closeWallpaperEngineProjectDetails() {
  wallpaperEngineProjectDetailsId = '';
  var drawer = document.getElementById('wallpaper-engine-details-drawer');
  if (drawer) {
    drawer.classList.remove('show');
    drawer.setAttribute('aria-hidden', 'true');
  }
}

async function launchWallpaperEngineProjectDetails(target) {
  var id = wallpaperEngineProjectDetailsId;
  var api = wallpaperEngineDesktopApi();
  if (!id || !api || typeof api.openWallpaperEngineProjectDetails !== 'function') return;
  try {
    var response = await api.openWallpaperEngineProjectDetails(id, target === 'workshop' ? 'workshop' : 'we');
    if (!response || response.ok === false) throw new Error(response && response.error || wallpaperEngineLibraryText('we_open_failed'));
    if (response.opened === 'wallpaper-engine') showToast(wallpaperEngineLibraryText('we_located_in_we'));
    else if (response.fallback) showToast(wallpaperEngineLibraryText('we_opened_workshop_fallback'));
    else showToast(wallpaperEngineLibraryText('we_opened_workshop'));
  } catch (error) {
    showToast(error.message === 'WALLPAPER_ENGINE_WORKSHOP_DETAILS_UNAVAILABLE'
      ? wallpaperEngineLibraryText('we_no_workshop_id')
      : (error.message || wallpaperEngineLibraryText('we_cannot_open_detail')));
  }
}

function scheduleWallpaperEngineLibraryRender() {
  clearTimeout(wallpaperEngineSearchRenderTimer);
  wallpaperEngineSearchRenderTimer = setTimeout(function () {
    wallpaperEngineSearchRenderTimer = 0;
    renderWallpaperEngineLibrary();
  }, 90);
}

function updateWallpaperEngineLibraryStatus(snapshot, error) {
  var status = document.getElementById('wallpaper-engine-library-status');
  if (!status) return;
  status.classList.toggle('loading', wallpaperEngineLibraryBusy);
  if (wallpaperEngineLibraryBusy) {
    status.textContent = wallpaperEngineLibraryText('we_recognizing');
  } else if (error) {
    status.textContent = wallpaperEngineLibraryText('we_recognize_failed_prefix') + error;
  } else if (snapshot) {
    var runtimeText = snapshot.runtime && snapshot.runtime.available === false ? wallpaperEngineLibraryText('we_no_engine_body') : '';
    status.textContent = wallpaperEngineLibraryText('we_recognized_prefix') + (snapshot.count || 0) + wallpaperEngineLibraryText('we_project_count_prefix') + (snapshot.dynamicCount || 0) + wallpaperEngineLibraryText('we_media_dynamic_count') +
      (snapshot.enginePlayableCount || 0) + wallpaperEngineLibraryText('we_scene_native_count') + (snapshot.previewOnlyCount || 0) + wallpaperEngineLibraryText('we_safe_preview_count') + (snapshot.elapsedMs || 0) + 'ms' + runtimeText;
  } else {
    status.textContent = wallpaperEngineLibraryText('we_waiting_recognize');
  }
}

function consumeWallpaperEngineSnapshot(snapshot) {
  wallpaperEngineLibrarySnapshot = snapshot || null;
  wallpaperEngineMediaToken = /^[a-f0-9]{48}$/i.test(String(snapshot && snapshot.mediaToken || ''))
    ? String(snapshot.mediaToken).toLowerCase() : '';
  wallpaperEngineProjects = snapshot && Array.isArray(snapshot.projects)
    ? snapshot.projects.map(normalizeWallpaperEngineProject).filter(Boolean)
    : [];
  renderWallpaperEngineManualRoots();
  updateWallpaperEngineLibraryStatus(snapshot, '');
  renderWallpaperEngineLibrary();
  if (wallpaperEngineSelection.active) {
    var selected = wallpaperEngineProjectById(wallpaperEngineSelection.id);
    if (selected) {
      wallpaperEngineSelection = normalizeWallpaperEngineSelection(Object.assign({}, wallpaperEngineSelection, {
        title: selected.title,
        kind: wallpaperEngineSelection.kind === 'engine' && !selected.enginePlayable ? (selected.playable ? 'media' : 'preview') : wallpaperEngineSelection.kind,
        mediaType: wallpaperEngineSelection.kind === 'engine' && selected.enginePlayable ? 'video' : (wallpaperEngineSelection.kind === 'media' ? selected.mediaType : 'image'),
        mediaAnimated: selected.mediaAnimated,
        projectType: selected.projectType,
        hasPreview: selected.hasPreview,
        previewAnimated: selected.previewAnimated,
        updatedAt: selected.updatedAt
      }));
      saveWallpaperEngineSelection();
    }
  }
}

async function loadWallpaperEngineLibrary(force, showNotice) {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.listWallpaperEngineProjects !== 'function') {
    updateWallpaperEngineLibraryStatus(null, wallpaperEngineLibraryText('we_desktop_only_recognize'));
    if (showNotice) showToast(wallpaperEngineLibraryText('we_local_recognize_unsupported'));
    return [];
  }
  if (wallpaperEngineLibraryBusy) return wallpaperEngineProjects;
  wallpaperEngineLibraryBusy = true;
  var failure = '';
  updateWallpaperEngineLibraryStatus(null, '');
  renderWallpaperEngineLibrary();
  try {
    var snapshot = await api.listWallpaperEngineProjects({ force: force === true });
    if (!snapshot || snapshot.ok === false) throw new Error(snapshot && snapshot.error || wallpaperEngineLibraryText('we_scan_failed'));
    consumeWallpaperEngineSnapshot(snapshot);
    if (showNotice) showToast(snapshot.count ? (wallpaperEngineLibraryText('we_recognized_prefix') + snapshot.count + wallpaperEngineLibraryText('we_project_count_suffix')) : wallpaperEngineLibraryText('we_no_projects'));
    return wallpaperEngineProjects;
  } catch (e) {
    failure = e.message || wallpaperEngineLibraryText('we_scan_failed');
    wallpaperEngineProjects = [];
    wallpaperEngineLibrarySnapshot = null;
    wallpaperEngineMediaToken = '';
    if (showNotice) showToast(wallpaperEngineLibraryText('we_recognize_failed'));
    return [];
  } finally {
    wallpaperEngineLibraryBusy = false;
    updateWallpaperEngineLibraryStatus(wallpaperEngineLibrarySnapshot, failure);
    renderWallpaperEngineLibrary();
  }
}

// 打开面板就开始预热：引擎冷启要 3.8~5.3 秒、控制宿主约 1 秒，而用户在这张面板上挑壁纸
// 通常远不止这个时间。延迟 1.2 秒再发，是为了区分「真的在挑」和「顺手点开又关掉」——
// 后者不该因此拉起一个后台引擎。
// Warm on open: an engine cold start is 3.8~5.3 s and the control host ~1 s, while picking a
// wallpaper takes longer than that. The 1.2 s delay separates "actually browsing" from
// "opened and closed it by accident", which must not spawn a background engine.
function scheduleWallpaperEngineWarmup() {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.warmupWallpaperEngineRuntime !== 'function') return;
  clearTimeout(wallpaperEngineWarmupTimer);
  wallpaperEngineWarmupTimer = setTimeout(function () {
    wallpaperEngineWarmupTimer = 0;
    var modal = document.getElementById('wallpaper-engine-modal');
    if (!modal || !modal.classList.contains('show')) return;
    Promise.resolve(api.warmupWallpaperEngineRuntime({
      engine: 'launch',
      silentWindows: fx.wallpaperEngineSilentWindows !== false,
    })).catch(function () { });
  }, 1200);
}

async function openWallpaperEngineLibrary() {
  var modal = document.getElementById('wallpaper-engine-modal');
  if (modal) modal.classList.add('show');
  scheduleWallpaperEngineWarmup();
  if (!wallpaperEngineLibrarySnapshot) await loadWallpaperEngineLibrary(false, false);
  else renderWallpaperEngineLibrary();
}

function closeWallpaperEngineLibrary() {
  clearTimeout(wallpaperEngineWarmupTimer);
  wallpaperEngineWarmupTimer = 0;
  closeWallpaperEngineProjectDetails();
  var modal = document.getElementById('wallpaper-engine-modal');
  if (modal) modal.classList.remove('show');
  clearTimeout(wallpaperEngineSearchRenderTimer);
  wallpaperEngineSearchRenderTimer = 0;
  clearTimeout(wallpaperEnginePreviewScrollTimer);
  wallpaperEnginePreviewScrollTimer = 0;
  disconnectWallpaperEnginePreviewObserver();
  document.querySelectorAll('#wallpaper-engine-grid img[data-animated="1"]').forEach(function (image) {
    image.removeAttribute('src');
    image.classList.remove('loaded');
  });
}

async function refreshWallpaperEngineLibrary() {
  await loadWallpaperEngineLibrary(true, true);
}

async function chooseWallpaperEngineDirectory() {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.chooseWallpaperEngineDirectory !== 'function') {
    showToast(wallpaperEngineLibraryText('we_dir_import_unsupported'));
    return;
  }
  if (wallpaperEngineLibraryBusy) return;
  wallpaperEngineLibraryBusy = true;
  var failure = '';
  updateWallpaperEngineLibraryStatus(null, '');
  renderWallpaperEngineLibrary();
  try {
    var snapshot = await api.chooseWallpaperEngineDirectory();
    if (snapshot && snapshot.canceled) return;
    if (!snapshot || snapshot.ok === false) throw new Error(snapshot && snapshot.error || wallpaperEngineLibraryText('we_import_failed'));
    consumeWallpaperEngineSnapshot(snapshot);
    showToast(wallpaperEngineLibraryText('we_dir_indexed_prefix') + (snapshot.count || 0) + wallpaperEngineLibraryText('we_projects_count'));
  } catch (e) {
    failure = e.message || wallpaperEngineLibraryText('we_import_failed');
    showToast(e.message || wallpaperEngineLibraryText('we_dir_import_failed'));
  } finally {
    wallpaperEngineLibraryBusy = false;
    updateWallpaperEngineLibraryStatus(wallpaperEngineLibrarySnapshot, failure);
    renderWallpaperEngineLibrary();
  }
}

async function chooseWallpaperEngineProjectFile() {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.chooseWallpaperEngineProjectFile !== 'function') {
    showToast(wallpaperEngineLibraryText('we_scene_import_unsupported'));
    return;
  }
  if (wallpaperEngineLibraryBusy) return;
  wallpaperEngineLibraryBusy = true;
  var failure = '';
  updateWallpaperEngineLibraryStatus(null, '');
  renderWallpaperEngineLibrary();
  try {
    var snapshot = await api.chooseWallpaperEngineProjectFile();
    if (snapshot && snapshot.canceled) return;
    if (!snapshot || snapshot.ok === false) throw new Error(snapshot && snapshot.error || wallpaperEngineLibraryText('we_import_failed'));
    consumeWallpaperEngineSnapshot(snapshot);
    showToast(wallpaperEngineLibraryText('we_project_indexed'));
  } catch (e) {
    failure = e.message || wallpaperEngineLibraryText('we_project_import_failed');
    showToast(failure);
  } finally {
    wallpaperEngineLibraryBusy = false;
    updateWallpaperEngineLibraryStatus(wallpaperEngineLibrarySnapshot, failure);
    renderWallpaperEngineLibrary();
  }
}

async function removeWallpaperEngineDirectory(rootId) {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.removeWallpaperEngineDirectory !== 'function') return;
  if (wallpaperEngineLibraryBusy) return;
  wallpaperEngineLibraryBusy = true;
  updateWallpaperEngineLibraryStatus(null, '');
  renderWallpaperEngineLibrary();
  var failure = '';
  try {
    var snapshot = await api.removeWallpaperEngineDirectory(rootId);
    if (!snapshot || snapshot.ok === false) throw new Error(snapshot && snapshot.error || wallpaperEngineLibraryText('we_remove_failed'));
    consumeWallpaperEngineSnapshot(snapshot);
    showToast(wallpaperEngineLibraryText('we_removed_manual_dir'));
  } catch (e) {
    failure = e.message || wallpaperEngineLibraryText('we_dir_remove_failed');
    showToast(e.message || wallpaperEngineLibraryText('we_dir_remove_failed'));
  } finally {
    wallpaperEngineLibraryBusy = false;
    updateWallpaperEngineLibraryStatus(wallpaperEngineLibrarySnapshot, failure);
    renderWallpaperEngineLibrary();
  }
}

function toggleFavoriteWallpaperEngineItem(id) {
  id = String(id || '');
  if (favoriteWallpaperEngineIds.has(id)) favoriteWallpaperEngineIds.delete(id);
  else favoriteWallpaperEngineIds.add(id);
  saveWallpaperEngineIdSet(WALLPAPER_ENGINE_FAVORITE_STORE_KEY, favoriteWallpaperEngineIds);
  renderWallpaperEngineLibrary();
}

function hideWallpaperEngineItem(id) {
  id = String(id || '');
  hiddenWallpaperEngineIds.add(id);
  saveWallpaperEngineIdSet(WALLPAPER_ENGINE_HIDDEN_STORE_KEY, hiddenWallpaperEngineIds);
  renderWallpaperEngineLibrary();
}

function restoreHiddenWallpaperEngineItems() {
  if (!hiddenWallpaperEngineIds.size) {
    showToast(wallpaperEngineLibraryText('we_no_hidden'));
    return;
  }
  hiddenWallpaperEngineIds.clear();
  saveWallpaperEngineIdSet(WALLPAPER_ENGINE_HIDDEN_STORE_KEY, hiddenWallpaperEngineIds);
  renderWallpaperEngineLibrary();
  showToast(wallpaperEngineLibraryText('we_restored_all_hidden'));
}

function bindWallpaperEngineLibraryEvents() {
  var desktopApi = wallpaperEngineDesktopApi();
  if (!wallpaperEngineHostBoundsUnsubscribe && desktopApi && typeof desktopApi.onWallpaperEngineHostBoundsChanged === 'function') {
    wallpaperEngineHostBoundsUnsubscribe = desktopApi.onWallpaperEngineHostBoundsChanged(function (payload) {
      handleWallpaperEngineHostBoundsChange(payload || {});
    });
  }
  var grid = document.getElementById('wallpaper-engine-grid');
  if (grid && !grid._wallpaperEngineBound) {
    grid._wallpaperEngineBound = true;
    grid.addEventListener('scroll', scheduleWallpaperEnginePreviewViewportUpdate, { passive: true });
    grid.addEventListener('click', function (event) {
      var action = event.target && event.target.closest ? event.target.closest('[data-wallpaper-action]') : null;
      if (action) {
        event.preventDefault();
        event.stopPropagation();
        var actionName = action.getAttribute('data-wallpaper-action');
        var id = action.getAttribute('data-wallpaper-id');
        if (actionName === 'favorite') toggleFavoriteWallpaperEngineItem(id);
        else if (actionName === 'rotation') toggleWallpaperEngineRotationItem(id);
        else if (actionName === 'hide') hideWallpaperEngineItem(id);
        else if (actionName === 'details') showWallpaperEngineProjectDetails(id);
        else if (actionName === 'load-more') {
          wallpaperEngineRenderLimit += WALLPAPER_ENGINE_RENDER_BATCH;
          renderWallpaperEngineLibrary(true);
        }
        return;
      }
      var card = event.target && event.target.closest ? event.target.closest('[data-wallpaper-id]') : null;
      if (card) activateWallpaperEngineItem(card.getAttribute('data-wallpaper-id'));
    });
    grid.addEventListener('keydown', function (event) {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      if (event.target && event.target.closest && event.target.closest('[data-wallpaper-action]')) return;
      var card = event.target && event.target.closest ? event.target.closest('.wallpaper-engine-card[data-wallpaper-id]') : null;
      if (!card || event.target !== card) return;
      event.preventDefault();
      activateWallpaperEngineItem(card.getAttribute('data-wallpaper-id'));
    });
  }
  var roots = document.getElementById('wallpaper-engine-manual-roots');
  if (roots && !roots._wallpaperEngineBound) {
    roots._wallpaperEngineBound = true;
    roots.addEventListener('click', function (event) {
      var button = event.target && event.target.closest ? event.target.closest('[data-wallpaper-action="remove-root"]') : null;
      if (button) removeWallpaperEngineDirectory(button.getAttribute('data-root-id'));
    });
  }
  if (!document._wallpaperEngineKeyBound) {
    document._wallpaperEngineKeyBound = true;
    document.addEventListener('pointermove', queueWallpaperEnginePointerActivity, { passive: true, capture: true });
    document.addEventListener('mousemove', queueWallpaperEnginePointerActivity, { passive: true, capture: true });
    document.addEventListener('keydown', function (event) {
      if (event.key === 'Escape') {
        var drawer = document.getElementById('wallpaper-engine-details-drawer');
        if (drawer && drawer.classList.contains('show')) closeWallpaperEngineProjectDetails();
        else closeWallpaperEngineLibrary();
      }
    });
    document.addEventListener('visibilitychange', function () {
      var video = document.getElementById('wallpaper-engine-video');
      if (!wallpaperEngineSelection.active) return;
      var item = wallpaperEngineProjectById(wallpaperEngineSelection.id);
      if (wallpaperEngineSelection.kind === 'engine') {
        if (wallpaperEngineDesktopPreviewActive) return;
        if (wallpaperEngineUsesDesktopHostLifecycle()) {
          if (!document.hidden && item && wallpaperEngineHostBoundsPreparing) {
            wallpaperEngineHostBoundsPreparing = false;
            restartWallpaperEngineAfterHostBoundsChange();
          }
          return;
        }
        if (document.hidden) {
          // 最小化时主进程保留原生表面，这里拆台会把它停掉。跳过本次拆台，等恢复时由
          // 'resident' 阶段重新认领。
          if (wallpaperEngineHostResidentHold) {
            wallpaperEngineHostResidentHold = false;
            return;
          }
          var hiddenSessionId = String(wallpaperEngineNativeSessionId || '');
          window.__mineradioPrepareWallpaperEngineHostBoundsChange(hiddenSessionId, 'document-hidden');
          // 传具体会话 id 而不是省略参数：省略会退化成 all=true，主进程就无法把这次拆台与
          // 最小化保留现场区分开（见主进程的 stop-scene 保留分支）。
          stopWallpaperEngineNativeSession(hiddenSessionId);
        } else {
          // 窗口重新可见：hold 标记必须清掉，否则它会粘到下一次真正的最小化上。
          wallpaperEngineHostResidentHold = false;
          if (item && wallpaperEngineHostBoundsPreparing) {
            wallpaperEngineHostBoundsPreparing = false;
            restartWallpaperEngineAfterHostBoundsChange();
          }
        }
        return;
      }
      if (wallpaperEngineSelection.mediaType === 'video') {
        if (!video) return;
        if (document.hidden) {
          cancelWallpaperEngineVideoRetry();
          try { video.pause(); } catch (e) { }
        } else if (document.body.classList.contains('wallpaper-engine-active')) {
          var token = wallpaperEngineLayerToken;
          requestWallpaperEngineVideoPlayback(video, item, 'media', token, false, 0);
        }
        return;
      }
      var animatedImage = wallpaperEngineSelection.kind === 'preview'
        ? wallpaperEngineSelection.previewAnimated : wallpaperEngineSelection.mediaAnimated;
      if (!animatedImage || !item) return;
      if (document.hidden) {
        ++wallpaperEngineLayerToken;
        clearWallpaperEngineLayerMedia(0);
      } else {
        applyWallpaperEngineBackground(item, true);
      }
    });
    window.addEventListener('pagehide', function () {
      if (typeof wallpaperEngineHostBoundsUnsubscribe === 'function') {
        try { wallpaperEngineHostBoundsUnsubscribe(); } catch (e) { }
        wallpaperEngineHostBoundsUnsubscribe = null;
      }
      cancelWallpaperEngineSwitchTimer();
      cancelWallpaperEngineVideoRetry();
      cancelWallpaperEngineFirstFrameWait();
      cancelWallpaperEnginePointerActivity();
      stopWallpaperEngineRotationTimer();
      ++wallpaperEngineLayerToken;
      stopWallpaperEngineCaptureStream();
      clearWallpaperEngineFreezeFrame(true);
    });
  }
}

// ── 壁纸轮换（P3-1，移植自二改版 2.1.3 的壁纸库集合轮换）────────────────────────────
// 二改版把「切歌自动换壁纸」换成了「集合 + 固定间隔」的显式轮换。4.x 原本没有切歌自动换壁纸的
// 逻辑（全仓只有用户点选激活 / 重试 / 退出整桌模式恢复会调用 applyWallpaperEngineBackground），
// 所以这里只新增定时轮换，不改任何播放 / 切歌链路。
// 4.x 适配点：
//   1. 切换复用本文件的安静链路 applyWallpaperEngineBackground(item, true)——与手动点选激活同一套
//      原生 WPE 会话（stop_previous_session / 用户属性 / 静音 / 圆角 / DWM·capture 双模式），不关闭库、
//      不弹 toast；selection 保留视觉字段（缩放/位置/透明度）。
//   2. 整桌模式（desktopBackdropUsesDesktopWallpaper）下不拉起 WE 窗口：本轮直接跳过；主窗不可见
//      （最小化/托盘）或隐藏时也跳过（与二改版相同的保守行为）。
//   3. 燃烧过渡（P3-2）在 4.x 是独立覆盖层窗口（window.MineradioWpeBurn，由 04b-wpe-burn.js 提供）。
//      这里只按契约调用：prepare({durationMs})（最多等 600ms，reject / 超时 / 不存在都继续切）→ 原切换
//      → 等新层 wallpaperEngineLayerReady / Failed（上限 4.5s）→ reveal()。helper 不存在时完全走
//      原来的同步直切、不产生任何额外等待。
var WALLPAPER_ENGINE_ROTATION_SET_STORE_KEY = 'mineradio-we-rotation-set-v1';
var WALLPAPER_ENGINE_ROTATION_CONFIG_STORE_KEY = 'mineradio-we-rotation-config-v1';
var WALLPAPER_ENGINE_ROTATION_INTERVAL_MIN = 1;
var WALLPAPER_ENGINE_ROTATION_INTERVAL_MAX = 240;
var WALLPAPER_ENGINE_ROTATION_DEFAULT_INTERVAL_MINUTES = 15;
var WALLPAPER_ENGINE_ROTATION_BURN_DURATION_MS = 700;
var WALLPAPER_ENGINE_ROTATION_BURN_PREPARE_TIMEOUT_MS = 600;
var WALLPAPER_ENGINE_ROTATION_LAYER_SETTLE_TIMEOUT_MS = 4500;
var WALLPAPER_ENGINE_ROTATION_BURN_REVEAL_TIMEOUT_MS = 4000;

// 轮换文案与壁纸库共用 i18n 约定：缺键时用中文兜底模板（params 由 wallpaperEngineLibraryText 替换）。
function rotationText(key, fallback, params) {
  return wallpaperEngineLibraryText(key, fallback, params);
}

function clampWallpaperEngineRotationMinutes(value) {
  return Math.max(
    WALLPAPER_ENGINE_ROTATION_INTERVAL_MIN,
    Math.min(
      WALLPAPER_ENGINE_ROTATION_INTERVAL_MAX,
      Math.round(Number(value) || WALLPAPER_ENGINE_ROTATION_DEFAULT_INTERVAL_MINUTES)
    )
  );
}

function readWallpaperEngineRotationConfig() {
  var raw = null;
  try {
    raw = JSON.parse(localStorage.getItem(WALLPAPER_ENGINE_ROTATION_CONFIG_STORE_KEY) || '{}');
  } catch (error) {
    raw = null;
  }
  if (!raw || typeof raw !== 'object') raw = {};
  return {
    enabled: raw.enabled === true,
    intervalMinutes: clampWallpaperEngineRotationMinutes(raw.intervalMinutes)
  };
}

function saveWallpaperEngineRotationConfig() {
  try {
    localStorage.setItem(WALLPAPER_ENGINE_ROTATION_CONFIG_STORE_KEY, JSON.stringify({
      enabled: wallpaperEngineRotationConfig.enabled === true,
      intervalMinutes: clampWallpaperEngineRotationMinutes(wallpaperEngineRotationConfig.intervalMinutes)
    }));
  } catch (error) { }
}

// 与二改版一致：set store 是 JSON 数组；config store 是 {enabled, intervalMinutes}。
// archive-ext（07-fx/00-preset-archive-data.js）按运行时全局名直接读写下面两个变量。
var wallpaperEngineRotationSet = readWallpaperEngineIdSet(WALLPAPER_ENGINE_ROTATION_SET_STORE_KEY);
var wallpaperEngineRotationConfig = readWallpaperEngineRotationConfig();
var wallpaperEngineRotationIntervalTimer = 0;
var wallpaperEngineRotationSwitching = false;
var wallpaperEngineLayerSettleWaiters = [];

function wallpaperEngineRotationCandidates() {
  var list = [];
  wallpaperEngineRotationSet.forEach(function (id) {
    var item = wallpaperEngineProjectById(id);
    if (item && (item.playable || item.enginePlayable || item.nativeVideoPlayable || item.hasPreview)) list.push(item);
  });
  return list;
}

// 至少两张可播项目才有意义；随机池排除当前壁纸（与二改版一致）。
function wallpaperEngineRotationTargetItem() {
  var candidates = wallpaperEngineRotationCandidates();
  if (candidates.length < 2) return null;
  var currentId = String(wallpaperEngineSelection && wallpaperEngineSelection.id || '');
  var pool = candidates.filter(function (item) { return item.id !== currentId; });
  if (!pool.length) pool = candidates;
  return pool[Math.floor(Math.random() * pool.length)] || null;
}

function toggleWallpaperEngineRotationItem(id) {
  var value = String(id || '');
  if (!/^[a-f0-9]{24}$/i.test(value)) return;
  if (wallpaperEngineRotationSet.has(value)) wallpaperEngineRotationSet.delete(value);
  else wallpaperEngineRotationSet.add(value);
  saveWallpaperEngineIdSet(WALLPAPER_ENGINE_ROTATION_SET_STORE_KEY, wallpaperEngineRotationSet);
  renderWallpaperEngineLibrary();
  updateWallpaperEngineRotationUi();
}

function setWallpaperEngineRotationEnabled(enabled) {
  wallpaperEngineRotationConfig.enabled = enabled === true;
  saveWallpaperEngineRotationConfig();
  restartWallpaperEngineRotationTimer();
  updateWallpaperEngineRotationUi();
  if (wallpaperEngineRotationConfig.enabled) {
    showToast(rotationText('wallpaper_rotation_enabled_toast', '已开启集合轮换：每 {minutes} 分钟随机切换一张', { minutes: wallpaperEngineRotationConfig.intervalMinutes }));
  } else {
    showToast(rotationText('wallpaper_rotation_disabled_toast', '已关闭集合轮换'));
  }
}

function setWallpaperEngineRotationInterval(value) {
  wallpaperEngineRotationConfig.intervalMinutes = clampWallpaperEngineRotationMinutes(value);
  saveWallpaperEngineRotationConfig();
  restartWallpaperEngineRotationTimer();
  updateWallpaperEngineRotationUi();
  showToast(rotationText('wallpaper_rotation_interval_toast', '壁纸轮换间隔已设为 {minutes} 分钟', { minutes: wallpaperEngineRotationConfig.intervalMinutes }));
}

function clearWallpaperEngineRotationSet() {
  wallpaperEngineRotationSet.clear();
  saveWallpaperEngineIdSet(WALLPAPER_ENGINE_ROTATION_SET_STORE_KEY, wallpaperEngineRotationSet);
  renderWallpaperEngineLibrary();
  updateWallpaperEngineRotationUi();
  showToast(rotationText('wallpaper_rotation_cleared_toast', '已清空轮换集合'));
}

// 二改版里这里还有 1s 的 watcher 只记录当前曲目 key（切歌不再触发轮换）。4.x 没有旧逻辑，
// 也没有需要跟随曲目重置的状态，所以不移植那个每秒空转的 watcher；轮换只由定时器触发。
function stopWallpaperEngineRotationTimer() {
  if (wallpaperEngineRotationIntervalTimer) {
    clearInterval(wallpaperEngineRotationIntervalTimer);
    wallpaperEngineRotationIntervalTimer = 0;
  }
}

function restartWallpaperEngineRotationTimer() {
  stopWallpaperEngineRotationTimer();
  if (wallpaperEngineRotationConfig.enabled !== true) return;
  var minutes = clampWallpaperEngineRotationMinutes(wallpaperEngineRotationConfig.intervalMinutes);
  wallpaperEngineRotationConfig.intervalMinutes = minutes;
  wallpaperEngineRotationIntervalTimer = setInterval(function () {
    try {
      var outcome = maybeRotateWallpaperEngineCollection('timer');
      if (outcome && typeof outcome.catch === 'function') outcome.catch(function () { });
    } catch (error) { }
  }, minutes * 60 * 1000);
}

// 燃烧过渡（wpe-burn）辅助：全部失败/超时都静默继续，绝不阻塞切壁纸。
function prepareWallpaperEngineBurnTransition(burn) {
  return new Promise(function (resolve) {
    var settled = false;
    var timer = setTimeout(function () {
      if (settled) return;
      settled = true;
      resolve();
    }, WALLPAPER_ENGINE_ROTATION_BURN_PREPARE_TIMEOUT_MS);
    function finish() {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve();
    }
    try {
      Promise.resolve(burn.prepare({ durationMs: WALLPAPER_ENGINE_ROTATION_BURN_DURATION_MS })).then(finish, finish);
    } catch (error) {
      finish();
    }
  });
}

function revealWallpaperEngineBurnTransition(burn) {
  return new Promise(function (resolve) {
    var settled = false;
    var timer = setTimeout(function () {
      if (settled) return;
      settled = true;
      resolve();
    }, WALLPAPER_ENGINE_ROTATION_BURN_REVEAL_TIMEOUT_MS);
    function finish() {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve();
    }
    try {
      Promise.resolve(burn.reveal()).then(finish, finish);
    } catch (error) {
      finish();
    }
  });
}

// 有 helper 时：prepare → 原切换 → 等新层上屏（或失败/超时）→ reveal。没有 helper 时同步直切（原行为）。
function runWallpaperEngineSwitchWithBurnTransition(performSwitch) {
  var burn = (typeof window !== 'undefined' && window.MineradioWpeBurn) || null;
  if (!burn || typeof burn.prepare !== 'function' || typeof burn.reveal !== 'function') {
    return performSwitch();
  }
  if (typeof burn.isAvailable === 'function') {
    try {
      if (!burn.isAvailable()) return performSwitch();
    } catch (error) {
      return performSwitch();
    }
  }
  return (async function () {
    await prepareWallpaperEngineBurnTransition(burn);
    var tokenBefore = wallpaperEngineLayerToken;
    var result;
    try {
      result = await performSwitch();
    } catch (error) {
      await revealWallpaperEngineBurnTransition(burn);
      throw error;
    }
    if (wallpaperEngineLayerToken !== tokenBefore) {
      await waitForWallpaperEngineLayerSettled(wallpaperEngineLayerToken, WALLPAPER_ENGINE_ROTATION_LAYER_SETTLE_TIMEOUT_MS);
    }
    await revealWallpaperEngineBurnTransition(burn);
    return result;
  })();
}

// 原生新层真正上屏（layerReady）或失败（layerFailed）时放行等待者；只认最新 token。
function settleWallpaperEngineLayerWaiters(token) {
  if (!wallpaperEngineLayerSettleWaiters.length) return;
  if (token !== wallpaperEngineLayerToken) return;
  var waiters = wallpaperEngineLayerSettleWaiters.slice();
  wallpaperEngineLayerSettleWaiters = [];
  waiters.forEach(function (waiter) { waiter.finish(); });
}

function waitForWallpaperEngineLayerSettled(token, timeoutMs) {
  return new Promise(function (resolve) {
    var waiter = { token: token, timer: 0 };
    var settled = false;
    function finish() {
      if (settled) return;
      settled = true;
      if (waiter.timer) {
        clearTimeout(waiter.timer);
        waiter.timer = 0;
      }
      var index = wallpaperEngineLayerSettleWaiters.indexOf(waiter);
      if (index !== -1) wallpaperEngineLayerSettleWaiters.splice(index, 1);
      resolve();
    }
    waiter.finish = finish;
    wallpaperEngineLayerSettleWaiters.push(waiter);
    waiter.timer = setTimeout(finish, Math.max(50, Number(timeoutMs) || WALLPAPER_ENGINE_ROTATION_LAYER_SETTLE_TIMEOUT_MS));
  });
}

// 轮换切换：与用户点选激活等价的 selection 维护（含视觉字段），但走安静链路、不关库、不弹 toast。
// 返回 Promise<boolean>（true 表示切换已启动）；切换中重入直接返回 false。
function applyWallpaperEngineRotationItem(item) {
  if (!item || wallpaperEngineRotationSwitching) return false;
  wallpaperEngineRotationSwitching = true;
  var outcome;
  try {
    outcome = runWallpaperEngineSwitchWithBurnTransition(function () {
      var preferEngine = item.enginePlayable === true;
      var previous = wallpaperEngineSelection || {};
      wallpaperEngineSelection = normalizeWallpaperEngineSelection({
        active: true,
        id: item.id,
        title: item.title,
        kind: preferEngine ? 'engine' : (item.playable ? 'media' : 'preview'),
        mediaType: preferEngine ? 'video' : (item.playable ? item.mediaType : 'image'),
        mediaAnimated: item.mediaAnimated,
        projectType: item.projectType,
        hasPreview: item.hasPreview,
        previewAnimated: item.previewAnimated,
        visualOpacity: previous.visualOpacity,
        visualPositionX: previous.visualPositionX,
        visualPositionY: previous.visualPositionY,
        visualScale: previous.visualScale,
        updatedAt: item.updatedAt
      });
      wallpaperEngineDesktopPreviewActive = false;
      wallpaperEngineDesktopPreviewUsesAsset = false;
      cancelWallpaperEngineHostRecovery(true);
      saveWallpaperEngineSelection();
      wallpaperEngineRuntimeError = '';
      var applied = applyWallpaperEngineBackground(item, true);
      if (applied) updateWallpaperEngineEntryUi(rotationText('wallpaper_rotation_entry_prefix', '集合轮换 · {title}', { title: item.title || 'Wallpaper Engine' }));
      renderWallpaperEngineLibrary();
      return applied;
    });
  } catch (error) {
    wallpaperEngineRotationSwitching = false;
    throw error;
  }
  return Promise.resolve(outcome).then(function (applied) {
    wallpaperEngineRotationSwitching = false;
    return applied !== false;
  }, function (error) {
    wallpaperEngineRotationSwitching = false;
    throw error;
  });
}

function maybeRotateWallpaperEngineCollection(reason) {
  if (wallpaperEngineRotationSwitching) return false;
  if (wallpaperEngineRotationConfig.enabled !== true) return false;
  if (!wallpaperEngineSelection || wallpaperEngineSelection.active !== true) return false;
  if (typeof document !== 'undefined' && document.hidden) return false;
  if (typeof wallpaperEngineDesktopHostIsVisible === 'function' && !wallpaperEngineDesktopHostIsVisible()) return false;
  if (typeof desktopBackdropUsesDesktopWallpaper === 'function' && desktopBackdropUsesDesktopWallpaper()) return false;
  var target = wallpaperEngineRotationTargetItem();
  if (!target) return false;
  return applyWallpaperEngineRotationItem(target);
}

// ── 轮换 UI（卡片按钮 / 工具栏入口 / 设置条）──────────────────────────────────────
function wallpaperEngineRotationSettingsBar() {
  return typeof document !== 'undefined' ? document.getElementById('wallpaper-engine-rotation-settings') : null;
}

function toggleWallpaperEngineRotationSettingsBar(forceShow) {
  var bar = wallpaperEngineRotationSettingsBar();
  if (!bar) return;
  var show = typeof forceShow === 'boolean' ? forceShow : (bar.style.display === 'none' || !bar.style.display);
  bar.style.display = show ? 'flex' : 'none';
  if (show) updateWallpaperEngineRotationUi();
}

function updateWallpaperEngineRotationUi() {
  if (typeof document === 'undefined') return;
  var enabledInput = document.getElementById('wallpaper-engine-rotation-enabled');
  if (enabledInput) enabledInput.checked = wallpaperEngineRotationConfig.enabled === true;
  var intervalInput = document.getElementById('wallpaper-engine-rotation-interval');
  if (intervalInput) intervalInput.value = String(clampWallpaperEngineRotationMinutes(wallpaperEngineRotationConfig.intervalMinutes));
  var count = document.getElementById('wallpaper-engine-rotation-count');
  if (count) count.textContent = rotationText('wallpaper_rotation_count', '集合 {count} 张', { count: wallpaperEngineRotationSet.size });
  var toggleButton = document.getElementById('wallpaper-engine-rotation-toggle-btn');
  if (toggleButton) {
    var bar = wallpaperEngineRotationSettingsBar();
    var expanded = !!(bar && bar.style.display !== 'none');
    toggleButton.setAttribute('aria-expanded', expanded ? 'true' : 'false');
    if (toggleButton.classList) toggleButton.classList.toggle('active', wallpaperEngineRotationConfig.enabled === true);
  }
  var clearButton = document.getElementById('wallpaper-engine-rotation-clear');
  if (clearButton) clearButton.disabled = wallpaperEngineRotationSet.size === 0;
}

function injectWallpaperEngineRotationControls() {
  if (typeof document === 'undefined') return;
  var toolbar = typeof document.querySelector === 'function'
    ? document.querySelector('#wallpaper-engine-modal .wallpaper-engine-toolbar') : null;
  if (toolbar && !document.getElementById('wallpaper-engine-rotation-toggle-btn')) {
    var toggleButton = document.createElement('button');
    toggleButton.type = 'button';
    toggleButton.id = 'wallpaper-engine-rotation-toggle-btn';
    toggleButton.className = 'fx-mini-btn ghost';
    toggleButton.textContent = rotationText('wallpaper_rotation_toggle', '轮换');
    toggleButton.title = rotationText('wallpaper_rotation_toggle_hint', '设置壁纸轮换：勾选卡片加入集合，定时随机切换');
    toggleButton.setAttribute('aria-controls', 'wallpaper-engine-rotation-settings');
    toggleButton.setAttribute('aria-expanded', 'false');
    toggleButton.addEventListener('click', function (event) {
      if (event) {
        if (typeof event.preventDefault === 'function') event.preventDefault();
        if (typeof event.stopPropagation === 'function') event.stopPropagation();
      }
      toggleWallpaperEngineRotationSettingsBar();
    });
    toolbar.appendChild(toggleButton);
  }
  injectWallpaperEngineRotationSettingsBar();
  updateWallpaperEngineRotationUi();
}

function injectWallpaperEngineRotationSettingsBar() {
  if (typeof document === 'undefined') return;
  if (document.getElementById('wallpaper-engine-rotation-settings')) return;
  var status = document.getElementById('wallpaper-engine-library-status');
  if (!status || !status.parentNode) return;
  var bar = document.createElement('div');
  bar.id = 'wallpaper-engine-rotation-settings';
  bar.className = 'wallpaper-engine-rotation-settings';
  bar.style.display = 'none';
  bar.innerHTML =
    '<label title="' + escHtml(rotationText('wallpaper_rotation_enable_hint', '在集合内随机轮换，不会换到当前壁纸')) + '"><input type="checkbox" id="wallpaper-engine-rotation-enabled"> ' + escHtml(rotationText('wallpaper_rotation_enable', '启用集合轮换')) + '</label>' +
    '<label title="' + escHtml(rotationText('wallpaper_rotation_interval_hint', '定时轮换间隔（分钟，1–240）')) + '">' + escHtml(rotationText('wallpaper_rotation_every_before', '每')) + ' <input type="number" id="wallpaper-engine-rotation-interval" min="1" max="240" step="1"> ' + escHtml(rotationText('wallpaper_rotation_every_after', '分钟')) + '</label>' +
    '<span class="wallpaper-engine-rotation-count" id="wallpaper-engine-rotation-count"></span>' +
    '<button type="button" class="fx-mini-btn ghost" id="wallpaper-engine-rotation-clear" title="' + escHtml(rotationText('wallpaper_rotation_clear_hint', '清空已勾选的集合')) + '">' + escHtml(rotationText('wallpaper_rotation_clear', '清空集合')) + '</button>';
  status.parentNode.insertBefore(bar, status);
  var enabledInput = document.getElementById('wallpaper-engine-rotation-enabled');
  if (enabledInput) enabledInput.addEventListener('change', function () {
    setWallpaperEngineRotationEnabled(enabledInput.checked === true);
  });
  var intervalInput = document.getElementById('wallpaper-engine-rotation-interval');
  if (intervalInput) intervalInput.addEventListener('change', function () {
    setWallpaperEngineRotationInterval(intervalInput.value);
  });
  var clearButton = document.getElementById('wallpaper-engine-rotation-clear');
  if (clearButton) clearButton.addEventListener('click', function (event) {
    if (event && typeof event.stopPropagation === 'function') event.stopPropagation();
    clearWallpaperEngineRotationSet();
  });
  updateWallpaperEngineRotationUi();
}

function initializeWallpaperEngineRotation() {
  injectWallpaperEngineRotationControls();
  restartWallpaperEngineRotationTimer();
  updateWallpaperEngineRotationUi();
}

// 冷启动恢复用的最小条目：保存的选中记录本身就够拉起原生壁纸——Rust 侧有「上一张壁纸」
// 缓存时不需要先完成库扫描；扫描回来后只用真实条目刷新标题/元数据，不重复启动。
// Minimal item for a cold restore: the saved selection alone is enough to start the native
// wallpaper (Rust reuses its last-wallpaper cache without a library scan); the scan afterwards
// only refreshes metadata and never starts the engine twice.
function wallpaperEngineSelectionRestoreItem(selection) {
  // 只对「引擎场景」做免扫描首启：Rust 侧 last-wallpaper 缓存按 id 还原完整目标；
  // 直接媒体/预览依赖扫描后的 URL 元数据，仍走扫描完成后的原路径。
  // Only engine scenes can start from the cached target by id; direct media and previews need
  // URL metadata from the scan, so they keep the original after-scan path.
  if (!selection || !selection.id || selection.kind !== 'engine') return null;
  var known = wallpaperEngineProjectById(selection.id);
  if (known) return known;
  var projectType = selection.projectType || 'scene';
  var mediaType = selection.mediaType === 'video' || selection.mediaType === 'image'
    ? selection.mediaType
    : 'video';
  return normalizeWallpaperEngineProject({
    id: selection.id,
    title: selection.title || '',
    projectType: projectType,
    mediaType: mediaType,
    mediaAnimated: selection.mediaAnimated === true,
    playable: false,
    enginePlayable: projectType === 'scene',
    nativeVideoPlayable: mediaType === 'video',
    hasPreview: selection.hasPreview === true,
    previewAnimated: selection.previewAnimated === true,
    updatedAt: selection.updatedAt || 0
  });
}

function initializeWallpaperEngineLibrary() {
  bindWallpaperEngineLibraryEvents();
  applyWallpaperEngineVisualSettings(false);
  updateWallpaperEngineEntryUi();
  try { initializeWallpaperEngineRotation(); } catch (error) { }
  if (!wallpaperEngineSelection.active) return;
  var restoredId = wallpaperEngineSelection.id;
  // 先用记住的选择直接拉起（命中缓存时不等库扫描）；扫描与启动并行，扫描回来只刷新元数据；
  // 只有首次没能拉起（缓存未命中、库也还没就绪，或首次启动返回失败）时才用扫描结果补一次。
  // Start straight from the remembered selection (a cache hit does not wait for the scan); the
  // scan runs in parallel and only refreshes metadata; retry once with scanned metadata only when
  // the first attempt did not start anything.
  var firstAttemptStarted = false;
  var restoreItem = wallpaperEngineSelectionRestoreItem(wallpaperEngineSelection);
  if (restoreItem) firstAttemptStarted = applyWallpaperEngineBackground(restoreItem, true) === true;
  setTimeout(function () {
    loadWallpaperEngineLibrary(false, false).then(function () {
      var item = wallpaperEngineProjectById(wallpaperEngineSelection.id);
      if (!wallpaperEngineSelection.active || wallpaperEngineSelection.id !== restoredId) return;
      if (!item) {
        wallpaperEngineRuntimeError = wallpaperEngineLibraryText('we_project_offline');
        updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_offline_showing_original'));
        return;
      }
      if (firstAttemptStarted) {
        updateWallpaperEngineEntryUi();
        return;
      }
      if (applyWallpaperEngineBackground(item, true) === false) {
        wallpaperEngineRuntimeError = wallpaperEngineLibraryText('we_project_offline');
        updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_offline_showing_original'));
      }
    });
  }, 120);
}

initializeWallpaperEngineLibrary();
