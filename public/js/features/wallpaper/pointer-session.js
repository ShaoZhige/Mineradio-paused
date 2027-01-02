// 壁纸引擎指针活动上报会话（原生引擎场景下的鼠标位置节流转发）。
//
// 把指针坐标按 8ms 节流经 desktopWindow.reportWallpaperEnginePointerActivity 发给宿主；
// 是否上报由 wallpaperEnginePointerActivityReady()（宿主可见、无 bounds 冻结、原生会话 id 合法、
// 捕获流在线、图层 engine-ready）决定。


import { W, WALLPAPER_ENGINE_POINTER_ACTIVITY_INTERVAL_MS } from './state.js';
import { wallpaperEngineDesktopApi, wallpaperEngineDesktopHostIsVisible } from './host-session.js';

export function cancelWallpaperEnginePointerActivity() {
  if (W.wallpaperEnginePointerActivityTimer) clearTimeout(W.wallpaperEnginePointerActivityTimer);
  W.wallpaperEnginePointerActivityTimer = 0;
  W.wallpaperEnginePointerActivityLastSentAt = 0;
}

export function wallpaperEnginePointerActivityReady() {
  // A native WE source is briefly aligned over the Electron host while the
  // capture stream is prepared. Chromium can keep Page Visibility hidden
  // after that source is parked even though the real Mineradio window is
  // visible. Desktop sessions therefore trust the main-process window state;
  // browser fallback still resolves to document.hidden.
  if (!wallpaperEngineDesktopHostIsVisible()
    || W.wallpaperEngineHostBoundsPreparing
    || !W.wallpaperEngineSelection.active
    || W.wallpaperEngineSelection.kind !== 'engine'
    || !/^[a-f0-9]{24}$/i.test(String(W.wallpaperEngineNativeSessionId || ''))
    || !W.wallpaperEngineCaptureStream) return false;
  var layer = document.getElementById('wallpaper-engine-layer');
  return !!(layer && layer.classList.contains('engine-ready'));
}

export function flushWallpaperEnginePointerActivity() {
  W.wallpaperEnginePointerActivityTimer = 0;
  if (!W.wallpaperEnginePointerActivityHasPoint || !wallpaperEnginePointerActivityReady()) return;
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.reportWallpaperEnginePointerActivity !== 'function') return;
  W.wallpaperEnginePointerActivityLastSentAt = typeof performance !== 'undefined' && performance.now
    ? performance.now() : Date.now();
  try {
    api.reportWallpaperEnginePointerActivity({
      sessionId: String(W.wallpaperEngineNativeSessionId || ''),
      xUnit: W.wallpaperEnginePointerActivityLatestX,
      yUnit: W.wallpaperEnginePointerActivityLatestY
    });
  } catch (e) { }
}

export function rememberWallpaperEnginePointerPosition(event) {
  if (!event || !Number.isFinite(Number(event.clientX)) || !Number.isFinite(Number(event.clientY))) return;
  var width = Math.max(1, Number(document.documentElement && document.documentElement.clientWidth) || Number(window.innerWidth) || 1);
  var height = Math.max(1, Number(document.documentElement && document.documentElement.clientHeight) || Number(window.innerHeight) || 1);
  var xRatio = Math.max(0, Math.min(1, Number(event.clientX) / Math.max(1, width - 1)));
  var yRatio = Math.max(0, Math.min(1, Number(event.clientY) / Math.max(1, height - 1)));
  W.wallpaperEnginePointerActivityLatestX = Math.round(xRatio * 65535);
  W.wallpaperEnginePointerActivityLatestY = Math.round(yRatio * 65535);
  W.wallpaperEnginePointerActivityHasPoint = true;
}

export function queueWallpaperEnginePointerActivity(event) {
  rememberWallpaperEnginePointerPosition(event);
  if (!W.wallpaperEnginePointerActivityHasPoint || !wallpaperEnginePointerActivityReady() || W.wallpaperEnginePointerActivityTimer) return;
  var now = typeof performance !== 'undefined' && performance.now ? performance.now() : Date.now();
  var delay = Math.max(0, WALLPAPER_ENGINE_POINTER_ACTIVITY_INTERVAL_MS - Math.max(0, now - W.wallpaperEnginePointerActivityLastSentAt));
  W.wallpaperEnginePointerActivityTimer = setTimeout(flushWallpaperEnginePointerActivity, delay);
}
