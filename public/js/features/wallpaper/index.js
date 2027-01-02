// 壁纸引擎懒加载入口（期 5 / 方案 02 Phase 3 第 2 项，原 07-fx/03-wallpaper-engine-library.js 的薄壳）。
//
// 本文件是 public/js/index-loader.js 的 lazyModulePaths 唯一登记项（js/features/wallpaper/index.js），
// 由 js/legacy/runtime-lazy.js 以 <script type="module"> 按需注入：首屏不请求这里的任何模块，
// 首次需要壁纸功能（点击工件台里的入口 / 上次启用过壁纸的恢复探测）时才整图加载。
//
// 模块自己挂 window 是「ESM 不发布全局」规则的唯一白名单例外（frontend-guard.mjs 按文件收窄）：
//   - 12 个懒加载桩名 + HTML data-on-* / 其它模块用到的入口，覆盖 runtime-lazy 预置的桩；
//   - 6 个共享状态访问器（selection / rotationSet / rotationConfig / nativeSessionId /
//     captureMode / layerToken），classic 与 features/fx/actions.js 仍按裸名读；
//   - 3 个重施/玻璃采样函数（applyWallpaperEngineBackground / stopWallpaperEngineGlassCaptureStream /
//     scheduleWallpaperEngineGlassSamplerCapture），features/fx/actions.js 在 typeof 守卫下按裸名调。
//   - 宿主协议 window.__mineradio*（webview 侧调用）。
// 组装顺序与拆分前一致：先装配持久化状态，再挂 window 名字/协议，最后执行 initializeWallpaperEngineLibrary()。


import { W } from './state.js';
import { cancelWallpaperEngineFirstFrameWait, cancelWallpaperEngineSwitchTimer, cancelWallpaperEngineVideoRetry, captureWallpaperEngineFreezeFrame, clearWallpaperEngineFreezeFrame, hideWallpaperEngineDwmSurfaceForExternalPlayback, openWallpaperEngineCaptureStream, scheduleWallpaperEngineGlassSamplerCapture, stopWallpaperEngineCaptureStream, stopWallpaperEngineGlassCaptureStream, stopWallpaperEnginePreparedCaptureStreams, stopWallpaperEnginePreparedGlassCaptureStreams, storeWallpaperEnginePreparedCaptureStream, storeWallpaperEnginePreparedGlassCaptureStream, syncWallpaperEngineCaptureFrameRate } from './capture.js';
import { cancelWallpaperEngineHostRecovery, restartWallpaperEngineAfterHostBoundsChange, toggleWallpaperEngineAudioMuted } from './host-session.js';
import { chooseWallpaperEngineDirectory, chooseWallpaperEngineProjectFile, closeWallpaperEngineLibrary, closeWallpaperEngineProjectDetails, initializeWallpaperEngineLibrary, launchWallpaperEngineProjectDetails, openWallpaperEngineLibrary, refreshWallpaperEngineLibrary, renderWallpaperEngineLibrary, restoreHiddenWallpaperEngineItems, scheduleWallpaperEngineLibraryRender } from './library.js';
import { initWallpaperState } from './persist.js';
import { restartWallpaperEngineRotationTimer, updateWallpaperEngineRotationUi } from './rotation.js';
import { applyWallpaperEngineBackground, clearWallpaperEngineLayerMedia, deactivateWallpaperEngineBackground, resetWallpaperEngineCaptureRenderFallback, restoreOriginalBackgroundAfterWallpaperEngine, retryWallpaperEngineNativeRun, setWallpaperEngineVisualSetting, updateWallpaperEngineEntryUi, wallpaperEngineLayerReady, wallpaperEngineLibraryText, wallpaperEngineMediaUrl, wallpaperEngineProjectById } from './visuals.js';

const root = typeof window !== 'undefined' ? window : globalThis;

// 宿主协议：webview 侧（原生壁纸宿主 / 桌面预览 / 冻结帧）通过 window.__mineradio* 调进来。
// 名字与行为与拆分前完全一致。
export function installWallpaperEngineHostProtocol() {
window.__mineradioSyncWallpaperEngineCaptureFrameRate = syncWallpaperEngineCaptureFrameRate;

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
      allowDisplayMediaFallback: root.fx.wallpaperEngineCaptureRender === true,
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
  if (!W.wallpaperEngineSelection.active || W.wallpaperEngineSelection.kind !== 'engine') {
    return { ok: true, frozen: false, skipped: true };
  }
  // A Promise.race timeout in main cannot cancel executeJavaScript. Requiring an
  // exact live session here makes a late ACK harmless after a switch/restart.
  if (sessionId && sessionId !== W.wallpaperEngineNativeSessionId) {
    return { ok: false, frozen: false, error: 'WALLPAPER_ENGINE_SESSION_MISMATCH' };
  }
  var suspendingHost = /(?:^|[-_])(hidden|hide|minimize|minimized|tray|document-hidden)(?:$|[-_])/i.test(reason)
    || /^(hidden|hide|minimize|minimized|tray|document-hidden)$/i.test(reason);
  if (suspendingHost) {
    cancelWallpaperEngineHostRecovery(true);
    W.wallpaperEngineHostBoundsPreparing = true;
    cancelWallpaperEngineSwitchTimer();
    cancelWallpaperEngineVideoRetry();
    cancelWallpaperEngineFirstFrameWait();
    if (W.wallpaperEngineHostBoundsRestartTimer) {
      clearTimeout(W.wallpaperEngineHostBoundsRestartTimer);
      W.wallpaperEngineHostBoundsRestartTimer = 0;
    }
    ++W.wallpaperEngineLayerToken;
    W.wallpaperEngineNativeSessionId = '';
    W.wallpaperEngineCaptureMode = '';
    restoreOriginalBackgroundAfterWallpaperEngine();
    clearWallpaperEngineFreezeFrame(true);
    clearWallpaperEngineLayerMedia(0);
    return { ok: true, frozen: false, suspended: true, reason: reason };
  }
  if (W.wallpaperEngineHostBoundsPreparing) {
    return {
      ok: W.wallpaperEngineFreezeVisible === true,
      frozen: W.wallpaperEngineFreezeVisible === true,
      error: W.wallpaperEngineFreezeVisible ? '' : 'WALLPAPER_BOUNDS_FREEZE_UNAVAILABLE'
    };
  }
  var frozen = captureWallpaperEngineFreezeFrame();
  // Keep the current capture and native source alive when no real frame could
  // be copied. Stopping here would recreate the black gap we are avoiding.
  if (!frozen) {
    return { ok: false, frozen: false, error: 'WALLPAPER_BOUNDS_FREEZE_UNAVAILABLE' };
  }
  W.wallpaperEngineHostBoundsPreparing = true;
  // The OS hardware cursor remains authoritative while native title-bar
  // dragging pauses renderer events.
  cancelWallpaperEngineSwitchTimer();
  cancelWallpaperEngineVideoRetry();
  cancelWallpaperEngineFirstFrameWait();
  if (W.wallpaperEngineHostBoundsRestartTimer) {
    clearTimeout(W.wallpaperEngineHostBoundsRestartTimer);
    W.wallpaperEngineHostBoundsRestartTimer = 0;
  }
  ++W.wallpaperEngineLayerToken;
  stopWallpaperEngineCaptureStream();
  W.wallpaperEngineNativeSessionId = '';
  W.wallpaperEngineCaptureMode = '';
  return { ok: true, frozen: true, reason: reason };
};

window.__mineradioPrepareWallpaperEngineDesktopPreview = function (sessionId, reason) {
  sessionId = String(sessionId || '');
  reason = String(reason || 'full-desktop-passive').slice(0, 80);
  if (!W.wallpaperEngineSelection.active || W.wallpaperEngineSelection.kind !== 'engine') {
    return Promise.resolve({ ok: true, preview: false, selectedEngine: false, skipped: true });
  }
  if (sessionId && sessionId !== String(W.wallpaperEngineNativeSessionId || '')) {
    return Promise.resolve({
      ok: false,
      preview: false,
      selectedEngine: true,
      error: 'WALLPAPER_ENGINE_SESSION_MISMATCH'
    });
  }

  var item = wallpaperEngineProjectById(W.wallpaperEngineSelection.id);
  W.wallpaperEngineDesktopPreviewActive = true;
  W.wallpaperEngineDesktopPreviewUsesAsset = false;
  cancelWallpaperEngineHostRecovery(true);
  W.wallpaperEngineHostBoundsPreparing = true;
  cancelWallpaperEngineSwitchTimer();
  cancelWallpaperEngineVideoRetry();
  cancelWallpaperEngineFirstFrameWait();
  if (W.wallpaperEngineHostBoundsRestartTimer) {
    clearTimeout(W.wallpaperEngineHostBoundsRestartTimer);
    W.wallpaperEngineHostBoundsRestartTimer = 0;
  }
  var token = ++W.wallpaperEngineLayerToken;
  stopWallpaperEngineCaptureStream();
  W.wallpaperEngineNativeSessionId = '';
  W.wallpaperEngineCaptureMode = '';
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
      if (token !== W.wallpaperEngineLayerToken) {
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
      if (token !== W.wallpaperEngineLayerToken
        || !W.wallpaperEngineSelection.active
        || W.wallpaperEngineSelection.kind !== 'engine'
        || W.wallpaperEngineSelection.id !== item.id) {
        finish({
          ok: false,
          preview: false,
          selectedEngine: true,
          error: 'WALLPAPER_DESKTOP_PREVIEW_SUPERSEDED'
        });
        return;
      }
      W.wallpaperEngineDesktopPreviewUsesAsset = true;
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
}

// 模块加载时把入口挂回 window：覆盖 runtime-lazy.js 预置的转发桩，并给 classic 模块补上
// 它们仍按裸名读取的 4 个共享状态访问器（加载前这些名字不存在 → typeof 'undefined'，与旧 lazy 语义一致）。
export function mountWallpaperEngineApi() {
  window.chooseWallpaperEngineDirectory = chooseWallpaperEngineDirectory;
  window.chooseWallpaperEngineProjectFile = chooseWallpaperEngineProjectFile;
  window.closeWallpaperEngineLibrary = closeWallpaperEngineLibrary;
  window.closeWallpaperEngineProjectDetails = closeWallpaperEngineProjectDetails;
  window.deactivateWallpaperEngineBackground = deactivateWallpaperEngineBackground;
  window.launchWallpaperEngineProjectDetails = launchWallpaperEngineProjectDetails;
  window.openWallpaperEngineLibrary = openWallpaperEngineLibrary;
  window.refreshWallpaperEngineLibrary = refreshWallpaperEngineLibrary;
  window.restoreHiddenWallpaperEngineItems = restoreHiddenWallpaperEngineItems;
  window.retryWallpaperEngineNativeRun = retryWallpaperEngineNativeRun;
  window.scheduleWallpaperEngineLibraryRender = scheduleWallpaperEngineLibraryRender;
  window.setWallpaperEngineVisualSetting = setWallpaperEngineVisualSetting;
  window.toggleWallpaperEngineAudioMuted = toggleWallpaperEngineAudioMuted;
  window.clearWallpaperEngineLayerMedia = clearWallpaperEngineLayerMedia;
  window.hideWallpaperEngineDwmSurfaceForExternalPlayback = hideWallpaperEngineDwmSurfaceForExternalPlayback;
  window.renderWallpaperEngineLibrary = renderWallpaperEngineLibrary;
  window.restartWallpaperEngineAfterHostBoundsChange = restartWallpaperEngineAfterHostBoundsChange;
  window.restartWallpaperEngineRotationTimer = restartWallpaperEngineRotationTimer;
  window.restoreOriginalBackgroundAfterWallpaperEngine = restoreOriginalBackgroundAfterWallpaperEngine;
  window.syncWallpaperEngineCaptureFrameRate = syncWallpaperEngineCaptureFrameRate;
  window.updateWallpaperEngineRotationUi = updateWallpaperEngineRotationUi;
  window.resetWallpaperEngineCaptureRenderFallback = resetWallpaperEngineCaptureRenderFallback;
  // features/fx/actions.js 里「捕获渲染开关重施壁纸」「玻璃采样关/开」仍按旧全局名调用这三项；
  // 拆分后它们只在模块内导出，不挂回 window 时调用方的 typeof 守卫会静默跳过整段逻辑。
  window.applyWallpaperEngineBackground = applyWallpaperEngineBackground;
  window.stopWallpaperEngineGlassCaptureStream = stopWallpaperEngineGlassCaptureStream;
  window.scheduleWallpaperEngineGlassSamplerCapture = scheduleWallpaperEngineGlassSamplerCapture;
  Object.defineProperty(window, 'wallpaperEngineCaptureMode', {
    configurable: true,
    enumerable: true,
    get: function () { return W.wallpaperEngineCaptureMode; },
    set: function (value) { W.wallpaperEngineCaptureMode = value; },
  });
  Object.defineProperty(window, 'wallpaperEngineLayerToken', {
    configurable: true,
    enumerable: true,
    get: function () { return W.wallpaperEngineLayerToken; },
    set: function (value) { W.wallpaperEngineLayerToken = value; },
  });

  Object.defineProperty(window, 'wallpaperEngineSelection', {
    configurable: true,
    enumerable: true,
    get: function () { return W.wallpaperEngineSelection; },
    set: function (value) { W.wallpaperEngineSelection = value; },
  });

  Object.defineProperty(window, 'wallpaperEngineRotationSet', {
    configurable: true,
    enumerable: true,
    get: function () { return W.wallpaperEngineRotationSet; },
    set: function (value) { W.wallpaperEngineRotationSet = value; },
  });

  Object.defineProperty(window, 'wallpaperEngineRotationConfig', {
    configurable: true,
    enumerable: true,
    get: function () { return W.wallpaperEngineRotationConfig; },
    set: function (value) { W.wallpaperEngineRotationConfig = value; },
  });

  Object.defineProperty(window, 'wallpaperEngineNativeSessionId', {
    configurable: true,
    enumerable: true,
    get: function () { return W.wallpaperEngineNativeSessionId; },
    set: function (value) { W.wallpaperEngineNativeSessionId = value; },
  });
}

// 首次懒加载的启动序列：装配持久化状态 → 挂宿主协议 → 挂公开入口 → 初始化库（按上次选中恢复壁纸）。
initWallpaperState();
installWallpaperEngineHostProtocol();
mountWallpaperEngineApi();
initializeWallpaperEngineLibrary();
