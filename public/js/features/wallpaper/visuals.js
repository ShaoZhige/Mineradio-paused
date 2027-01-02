// 壁纸引擎视觉与图层生命周期（入口 UI、视觉参数、图层媒体与回退）。
//
// 入口卡片/按钮状态（updateWallpaperEngineEntryUi）、透明度/位置/缩放视觉参数、项目条目归一化与
// 媒体 URL、背景应用与图层就绪/失败处理、原生背景启动与捕获渲染回退、激活/取消/重试。


import { W, WALLPAPER_ENGINE_DEFAULT_SCALE, WALLPAPER_ENGINE_HOST_RECOVERY_MAX_ATTEMPTS, WALLPAPER_ENGINE_NATIVE_AUTO_RETRY_DELAY_MS, WALLPAPER_ENGINE_SWITCH_FADE_MS } from './state.js';
import { calibrateWallpaperEngineCaptureViewport, cancelWallpaperEngineFirstFrameWait, cancelWallpaperEngineSwitchTimer, cancelWallpaperEngineVideoRetry, clearWallpaperEngineFreezeFrame, notifyWallpaperEngineGlassSamplerBorder, reportWallpaperEngineCaptureResult, scheduleWallpaperEngineGlassSamplerCapture, stopWallpaperEngineCaptureStream, stopWallpaperEngineGlassCaptureStream, stopWallpaperEngineMediaStream, stopWallpaperEnginePreparedCaptureStreams, stopWallpaperEnginePreparedGlassCaptureStreams, takeWallpaperEnginePreparedCaptureStream, takeWallpaperEnginePreparedGlassCaptureStream, waitForWallpaperEngineVideoFirstFrame, wallpaperEngineNativeStartIsCurrent, wallpaperEngineRuntimeCaptureFps } from './capture.js';
import { cancelWallpaperEngineHostRecovery, cancelWallpaperEngineNativeAutoRetry, restartWallpaperEngineAfterHostBoundsChange, stopWallpaperEngineNativeSession, syncWallpaperEngineAudioControl, syncWallpaperEngineAudioSession, wallpaperEngineDesktopApi, wallpaperEngineDesktopHostIsVisible, wallpaperEngineNativeHostUnavailable } from './host-session.js';
import { closeWallpaperEngineLibrary, renderWallpaperEngineLibrary } from './library.js';
import { normalizeWallpaperEngineSelection, saveWallpaperEngineSelection, wallpaperEngineAudioMutedForId } from './persist.js';
import { queueWallpaperEnginePointerActivity } from './pointer-session.js';
import { runWallpaperEngineSwitchWithBurnTransition, settleWallpaperEngineLayerWaiters } from './rotation.js';

const root = typeof window !== 'undefined' ? window : globalThis;

// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
export function wallpaperEngineLibraryText(key, fallback, params) {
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

export function wallpaperEngineVisualSettings() {
  return {
    opacity: Math.max(0.15, Math.min(1, Number(W.wallpaperEngineSelection.visualOpacity) || 1)),
    positionX: Math.max(-0.5, Math.min(0.5, Number(W.wallpaperEngineSelection.visualPositionX) || 0)),
    positionY: Math.max(-0.5, Math.min(0.5, Number(W.wallpaperEngineSelection.visualPositionY) || 0)),
    scale: Math.max(1, Math.min(1.6, Number(W.wallpaperEngineSelection.visualScale) || WALLPAPER_ENGINE_DEFAULT_SCALE))
  };
}

export function syncWallpaperEngineVisualControls() {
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

export function flushWallpaperEngineVisualSettings() {
  W.wallpaperEngineVisualSettingsTimer = 0;
  var api = wallpaperEngineDesktopApi();
  var sessionId = String(W.wallpaperEngineNativeSessionId || '');
  if (!api || typeof api.updateWallpaperEngineVisualSettings !== 'function'
    || !/^[a-f0-9]{24}$/i.test(sessionId)) return;
  try { api.updateWallpaperEngineVisualSettings(Object.assign({ sessionId: sessionId }, wallpaperEngineVisualSettings())); }
  catch (e) { }
}

export function applyWallpaperEngineVisualSettings(immediate) {
  var settings = wallpaperEngineVisualSettings();
  var layer = document.getElementById('wallpaper-engine-layer');
  if (layer) {
    layer.style.setProperty('--wallpaper-engine-visual-opacity', settings.opacity.toFixed(3));
    layer.style.setProperty('--wallpaper-engine-visual-position-x', (settings.positionX * 100).toFixed(2) + '%');
    layer.style.setProperty('--wallpaper-engine-visual-position-y', (settings.positionY * 100).toFixed(2) + '%');
    layer.style.setProperty('--wallpaper-engine-visual-scale', settings.scale.toFixed(3));
  }
  syncWallpaperEngineVisualControls();
  if (W.wallpaperEngineVisualSettingsTimer) clearTimeout(W.wallpaperEngineVisualSettingsTimer);
  if (immediate === true) flushWallpaperEngineVisualSettings();
  else W.wallpaperEngineVisualSettingsTimer = setTimeout(flushWallpaperEngineVisualSettings, 42);
}

export function setWallpaperEngineVisualSetting(name, rawValue) {
  var value = Number(rawValue);
  if (!Number.isFinite(value)) return;
  if (name === 'opacity') W.wallpaperEngineSelection.visualOpacity = Math.max(0.15, Math.min(1, value));
  else if (name === 'positionX') W.wallpaperEngineSelection.visualPositionX = Math.max(-0.5, Math.min(0.5, value / 100));
  else if (name === 'positionY') W.wallpaperEngineSelection.visualPositionY = Math.max(-0.5, Math.min(0.5, value / 100));
  else if (name === 'scale') W.wallpaperEngineSelection.visualScale = Math.max(1, Math.min(1.6, value));
  else return;
  saveWallpaperEngineSelection();
  applyWallpaperEngineVisualSettings(false);
}

export function normalizeWallpaperEngineProject(item) {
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

export function wallpaperEngineProjectById(id) {
  id = String(id || '');
  for (var i = 0; i < W.wallpaperEngineProjects.length; i++) {
    if (W.wallpaperEngineProjects[i].id === id) return W.wallpaperEngineProjects[i];
  }
  return null;
}

export function wallpaperEngineMediaUrl(item, kind) {
  item = item || {};
  kind = kind === 'media' ? 'media' : 'preview';
  // WebView2 只拦截 http(s) 的自定义协议：Tauri 把 `mineradio-wallpaper` 注册为
  // URI scheme 后，页面里要写成 `http://mineradio-wallpaper.<kind>/...` 才能到达
  // Rust 的 handler（Electron 用字面 `mineradio-wallpaper://` 由 Electron 主进程
  // 的 protocol.handle 接管）。两种壳共用这份渲染端代码，所以按运行时区分。
  var mediaOrigin = (typeof window !== 'undefined' && window.__TAURI_INTERNALS__)
    ? 'http://mineradio-wallpaper.' + kind
    : 'mineradio-wallpaper://' + kind;
  return mediaOrigin + '/' + encodeURIComponent(item.id || '') + '?v=' + encodeURIComponent(String(item.updatedAt || 0)) + '&token=' + encodeURIComponent(W.wallpaperEngineMediaToken);
}

export function wallpaperEngineProjectLabel(item) {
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
export function markWallpaperEnginePreviewSource(active) {
  var layer = document.getElementById('wallpaper-engine-layer');
  if (layer) layer.classList.toggle('preview-source', active === true);
}

export function updateWallpaperEngineEntryUi(message) {
  var value = document.getElementById('wallpaper-engine-value');
  var restore = document.getElementById('wallpaper-engine-restore-btn');
  var retry = document.getElementById('wallpaper-engine-retry-btn');
  var active = !!W.wallpaperEngineSelection.active;
  if (value) {
    if (message) value.textContent = message;
    // 预览兜底必须自己说话。以前 runtimeError 分支排在最前面，于是"项目预览"会被写成
    // "已显示原背景"——屏幕上明明是一张被拉伸的封面图，文案却告诉用户背景是原来的。
    // The preview fallback has to speak for itself. The runtimeError branch used to win, which
    // labelled a stretched cover art as "original background" — text never matched the screen.
    else if (active && W.wallpaperEngineSelection.kind === 'preview') {
      value.textContent = (W.wallpaperEngineSelection.title || wallpaperEngineLibraryText('we_selected'))
        + wallpaperEngineLibraryText('we_project_preview_suffix')
        + (W.wallpaperEngineRuntimeError ? ' · ' + W.wallpaperEngineRuntimeError : '');
    }
    else if (active && W.wallpaperEngineRuntimeError) value.textContent = W.wallpaperEngineRuntimeError + wallpaperEngineLibraryText('we_showing_original_suffix');
    else if (active && W.wallpaperEngineSelection.kind === 'engine' && W.wallpaperEngineDesktopPreviewActive) {
      value.textContent = (W.wallpaperEngineSelection.title || wallpaperEngineLibraryText('we_selected'))
        + (W.wallpaperEngineDesktopPreviewUsesAsset ? wallpaperEngineLibraryText('we_passive_preview_suffix') : wallpaperEngineLibraryText('we_passive_original_suffix'));
    }
    else if (active && W.wallpaperEngineSelection.kind === 'engine') value.textContent = (W.wallpaperEngineSelection.title || wallpaperEngineLibraryText('we_selected')) + wallpaperEngineLibraryText('we_live_suffix');
    else if (active) value.textContent = (W.wallpaperEngineSelection.title || wallpaperEngineLibraryText('we_selected')) + wallpaperEngineLibraryText('we_original_kept_suffix');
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
  var retryablePreview = W.wallpaperEngineSelection.kind === 'preview'
    || (W.wallpaperEngineSelection.kind === 'engine' && W.wallpaperEngineDesktopPreviewActive === true);
  if (retry) retry.disabled = !(active && (retryablePreview || !!W.wallpaperEngineRuntimeError));
  syncWallpaperEngineAudioControl();
}

export async function startWallpaperEngineNativeBackground(item, token) {
  // 完整桌面模式期间不允许拉起 WE 原生场景：背景由桌面壁纸提供，拉起只会多出一个
  // 按自己矩形合成的窗口盖在界面上。
  // Never launch the native WE scene while desktop mode owns the backdrop: it would add a
  // window composited at its own rectangle on top of the UI.
  if (typeof root.desktopBackdropUsesDesktopWallpaper === 'function' && root.desktopBackdropUsesDesktopWallpaper()) {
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
    silentWindows: root.fx.wallpaperEngineSilentWindows !== false,
    // 默认 true（静音）；这张壁纸上次被用户设为「允许出声」时从启动起就带声音。
    muteAudio: wallpaperEngineAudioMutedForId(item.id),
    // 捕获渲染（默认关）：让主进程把壁纸窗口抓成视频流，改由本进程绘制，绕开跨窗口合成。
    // 只走原生场景这条路（MR 自己播的视频壁纸不经过这里）。
    captureRender: root.fx.wallpaperEngineCaptureRender === true && !W.wallpaperEngineCaptureRenderFallback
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
    W.wallpaperEngineCaptureMode = 'dwm-thumbnail';
    W.wallpaperEngineNativeSessionId = sessionId;
    syncWallpaperEngineAudioSession(sessionId, wallpaperEngineAudioMutedForId(item.id));
    applyWallpaperEngineVisualSettings(true);
    var dwmAcknowledgement = await reportWallpaperEngineCaptureResult(sessionId, true);
    if (!wallpaperEngineNativeStartIsCurrent(item, token)
      || W.wallpaperEngineNativeSessionId !== sessionId) return;
    if (!dwmAcknowledgement
      || dwmAcknowledgement.ok !== true
      || dwmAcknowledgement.accepted !== true
      || dwmAcknowledgement.captureReady !== true) {
      W.wallpaperEngineRuntimeError = String(dwmAcknowledgement && dwmAcknowledgement.error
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
    W.wallpaperEngineCaptureMode = 'capture-worker';
    W.wallpaperEngineNativeSessionId = sessionId;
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
      W.wallpaperEngineRuntimeError = String(acknowledgement && acknowledgement.error || 'WALLPAPER_CAPTURE_CONFIRMATION_FAILED');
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
  W.wallpaperEngineCaptureStream = stream;
  W.wallpaperEngineCaptureMode = glassCaptureRender
    ? 'main-prepared-glass'
    : (result.captureMode === 'main-prepared' ? 'main-prepared' : 'renderer-prepared');
  W.wallpaperEngineNativeSessionId = sessionId;
  syncWallpaperEngineAudioSession(sessionId, wallpaperEngineAudioMutedForId(item.id));
  video.muted = true;
  video.loop = false;
  video.playsInline = true;
  video.onloadedmetadata = function () {
    if (token !== W.wallpaperEngineLayerToken) return;
    calibrateWallpaperEngineCaptureViewport(video, result);
    requestWallpaperEngineVideoPlayback(video, item, 'engine', token, false, 0);
  };
  video.srcObject = stream;
  waitForWallpaperEngineVideoFirstFrame(video, item, token, sessionId, result);
  var track = stream.getVideoTracks && stream.getVideoTracks()[0];
  if (track) {
    try { track.contentHint = 'motion'; } catch (e2) { }
    track.addEventListener('ended', function () {
      if (token !== W.wallpaperEngineLayerToken || wallpaperEngineNativeHostUnavailable()) return;
      wallpaperEngineLayerFailed(item, 'engine', token);
    }, { once: true });
  }
  video.onerror = function () { wallpaperEngineLayerFailed(item, 'engine', token); };
  requestWallpaperEngineVideoPlayback(video, item, 'engine', token, false, 0);
}

export function wallpaperEnginePlayWasInterrupted(error) {
  var name = String(error && error.name || '');
  var message = String(error && error.message || error || '');
  return name === 'AbortError' || /interrupted|pause\(\)|new load request/i.test(message);
}

export function wallpaperEngineRuntimeErrorText(error) {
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

export function requestWallpaperEngineVideoPlayback(video, item, kind, token, revealLayer, attempt) {
  cancelWallpaperEngineVideoRetry();
  if (!video || token !== W.wallpaperEngineLayerToken || !W.wallpaperEngineSelection.active) return;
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
    if (token !== W.wallpaperEngineLayerToken || !W.wallpaperEngineSelection.active) return;
    if (revealLayer) wallpaperEngineLayerReady('video', token);
  }).catch(function (error) {
    handleWallpaperEngineVideoPlayFailure(error, video, item, kind, token, revealLayer, attempt);
  });
}

export function handleWallpaperEngineVideoPlayFailure(error, video, item, kind, token, revealLayer, attempt) {
  if (token !== W.wallpaperEngineLayerToken || !W.wallpaperEngineSelection.active) return;
  var hostUnavailable = kind === 'engine' ? wallpaperEngineNativeHostUnavailable() : document.hidden;
  var interrupted = hostUnavailable || wallpaperEnginePlayWasInterrupted(error);
  if (!interrupted) {
    wallpaperEngineLayerFailed(item, kind, token);
    return;
  }
  if (revealLayer) wallpaperEngineLayerReady('video', token);
  if (hostUnavailable || Number(attempt) >= 2) return;
  W.wallpaperEngineVideoRetryTimer = setTimeout(function () {
    W.wallpaperEngineVideoRetryTimer = 0;
    requestWallpaperEngineVideoPlayback(video, item, kind, token, false, Number(attempt) + 1);
  }, 160);
}

export function clearWallpaperEngineLayerMedia(delay) {
  cancelWallpaperEngineVideoRetry();
  cancelWallpaperEngineFirstFrameWait();
  var token = W.wallpaperEngineLayerToken;
  var layer = document.getElementById('wallpaper-engine-layer');
  var image = document.getElementById('wallpaper-engine-image');
  var video = document.getElementById('wallpaper-engine-video');
  function release() {
    if (token !== W.wallpaperEngineLayerToken) return;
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

export function restoreOriginalBackgroundAfterWallpaperEngine() {
  document.body.classList.remove('wallpaper-engine-active', 'wallpaper-engine-dwm-active');
  stopWallpaperEngineGlassCaptureStream(false);
  if (typeof root.syncWallpaperEngineControlGlassSurface === 'function') {
    root.syncWallpaperEngineControlGlassSurface(true);
  }
  try {
    if (typeof root.applyCustomBackground === 'function') root.applyCustomBackground();
  } catch (e) { }
}

export function suspendOriginalBackgroundForWallpaperEngine() {
  var video = document.getElementById('custom-bg-video');
  if (video) {
    try { video.pause(); } catch (e) { }
  }
}

export function wallpaperEngineLayerReady(kind, token) {
  if (token !== W.wallpaperEngineLayerToken || !W.wallpaperEngineSelection.active) return;
  settleWallpaperEngineLayerWaiters(token);
  if (kind === 'dwm') {
    // 原生场景真的上屏了，把自动补试的额度还回去。
    // The native scene is genuinely on screen; return the auto-retry budget.
    W.wallpaperEngineNativeAutoRetryUsed = 0;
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
    if (kind === 'video' && W.wallpaperEngineSelection.kind === 'engine') layer.classList.add('engine-ready');
    if (kind === 'video' && W.wallpaperEngineSelection.kind === 'engine') queueWallpaperEnginePointerActivity();
  }
  document.body.classList.add('wallpaper-engine-active');
  // 预览标记只由当前真正上屏的来源决定：选择项自身就是预览兜底，或桌面被动模式退回了封面图。
  // 这样从预览恢复到原生实时运行时会自动摘掉标记，不会把 1:1 限制留在真正的壁纸上。
  // The marker follows whatever is actually on screen: either the selection itself is a
  // preview fallback, or desktop coexistence fell back to the cover art. Recovering into a
  // native scene therefore drops it automatically instead of pinning the real wallpaper.
  markWallpaperEnginePreviewSource(
    W.wallpaperEngineSelection.kind === 'preview'
    || (W.wallpaperEngineSelection.kind === 'engine' && W.wallpaperEngineDesktopPreviewUsesAsset)
  );
  applyWallpaperEngineVisualSettings(true);
  if (kind === 'dwm' && typeof root.animateWallpaperEngineControlGlassSurface === 'function') {
    root.animateWallpaperEngineControlGlassSurface(560);
  }
  if (kind === 'dwm' && root.fx.wallpaperEngineGlassSampler !== false) {
    notifyWallpaperEngineGlassSamplerBorder();
    scheduleWallpaperEngineGlassSamplerCapture(String(W.wallpaperEngineNativeSessionId || ''), token, 0);
  }
  suspendOriginalBackgroundForWallpaperEngine();
  W.wallpaperEngineRuntimeError = '';
  updateWallpaperEngineEntryUi();
  renderWallpaperEngineLibrary();
}

export function wallpaperEngineLayerFailed(item, attemptedKind, token, failureError) {
  if (token !== W.wallpaperEngineLayerToken) return;
  settleWallpaperEngineLayerWaiters(token);
  var nativeStopPromise = Promise.resolve({ ok: true });
  if (attemptedKind === 'engine') {
    cancelWallpaperEngineFirstFrameWait();
    var failedSessionId = String(W.wallpaperEngineNativeSessionId || '');
    if (/^[a-f0-9]{24}$/i.test(failedSessionId)) reportWallpaperEngineCaptureResult(failedSessionId, false);
    stopWallpaperEngineCaptureStream();
    nativeStopPromise = stopWallpaperEngineNativeSession();
    if (W.wallpaperEngineHostRecoveryInFlight
      && W.wallpaperEngineHostRecoveryAttempt < WALLPAPER_ENGINE_HOST_RECOVERY_MAX_ATTEMPTS
      && wallpaperEngineDesktopHostIsVisible()) {
      W.wallpaperEngineHostBoundsPreparing = true;
      W.wallpaperEngineRuntimeError = '';
      restoreOriginalBackgroundAfterWallpaperEngine();
      clearWallpaperEngineLayerMedia(0);
      updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_restoring_prefix') + (item && item.title || 'Wallpaper Engine') + '…');
      Promise.resolve(nativeStopPromise).finally(function () {
        if (!W.wallpaperEngineHostRecoveryInFlight || W.wallpaperEngineHostRecoveryRetryTimer) return;
        W.wallpaperEngineHostRecoveryRetryTimer = setTimeout(function () {
          W.wallpaperEngineHostRecoveryRetryTimer = 0;
          if (!W.wallpaperEngineHostRecoveryInFlight
            || !W.wallpaperEngineSelection.active
            || W.wallpaperEngineSelection.kind !== 'engine'
            || !wallpaperEngineDesktopHostIsVisible()) return;
          W.wallpaperEngineHostBoundsPreparing = false;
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
      && W.wallpaperEngineNativeAutoRetryUsed < 1) {
      W.wallpaperEngineNativeAutoRetryUsed += 1;
      cancelWallpaperEngineNativeAutoRetry();
      updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_live_winddown'));
      W.wallpaperEngineNativeAutoRetryTimer = setTimeout(function () {
        W.wallpaperEngineNativeAutoRetryTimer = 0;
        if (token !== W.wallpaperEngineLayerToken
          || !W.wallpaperEngineSelection.active
          || W.wallpaperEngineSelection.kind !== 'engine'
          || W.wallpaperEngineSelection.id !== (item && item.id)) return;
        W.wallpaperEngineRuntimeError = '';
        applyWallpaperEngineBackground(item, false);
      }, WALLPAPER_ENGINE_NATIVE_AUTO_RETRY_DELAY_MS);
      return;
    }
  }
  if (attemptedKind === 'media' && item && item.nativeVideoPlayable && !W.wallpaperEngineMediaNativeFallbackUsed) {
    // 内置 <video> 只有 H.264/VP9 一类解码器，MPEG-4 Part 2、HEVC 的壁纸会直接报
    // MEDIA_ERR_SRC_NOT_SUPPORTED。这时别急着退回封面图：本机 WE 引擎的播放窗口能解
    // 这些编码（实测 mp4v 项目出画面），改走原生窗口比一张 512×288 的预览有用。
    // The built-in <video> only decodes H.264/VP9-class media; MPEG-4 Part 2 or HEVC
    // projects fail with MEDIA_ERR_SRC_NOT_SUPPORTED. The local engine window does play
    // them (measured with an mp4v project), so upgrade instead of dropping to the cover art.
    W.wallpaperEngineMediaNativeFallbackUsed = 1;
    W.wallpaperEngineSelection.kind = 'engine';
    W.wallpaperEngineRuntimeError = '';
    // 记下来：下次启动直接按引擎模式恢复，不必再让 <video> 失败一遍。
    // Persist it so the next launch resumes in engine mode instead of failing again.
    if (typeof saveWallpaperEngineSelection === 'function') saveWallpaperEngineSelection();
    updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_video_native_fallback'));
    applyWallpaperEngineBackground(item, true);
    return;
  }
  if ((attemptedKind === 'media' || attemptedKind === 'engine') && item && item.hasPreview) {
    W.wallpaperEngineSelection.kind = 'preview';
    W.wallpaperEngineSelection.mediaType = 'image';
    root.showToast(attemptedKind === 'engine' ? ((W.wallpaperEngineRuntimeError || wallpaperEngineLibraryText('we_live_failed')) + wallpaperEngineLibraryText('we_switched_preview_retry')) : wallpaperEngineLibraryText('we_media_decode_failed'));
    applyWallpaperEngineBackground(item, true);
    return;
  }
  W.wallpaperEngineRuntimeError = attemptedKind === 'engine' ? wallpaperEngineLibraryText('we_engine_failed') : wallpaperEngineLibraryText('we_media_unavailable_short');
  restoreOriginalBackgroundAfterWallpaperEngine();
  clearWallpaperEngineLayerMedia(0);
  updateWallpaperEngineEntryUi();
  root.showToast(wallpaperEngineLibraryText('we_media_unavailable'));
}

// 捕获渲染失败：只回退一次到原生渲染，并明确告诉用户为什么画面"回去了"。
// Returns true when the failure was handled by falling back to native rendering.
export function fallbackWallpaperEngineCaptureRender(item, error, token) {
  if (W.wallpaperEngineCaptureRenderFallback) return false;
  if (!(root.fx.wallpaperEngineCaptureRender === true)) return false;
  var text = String(error && (error.code || error.message) || error || '');
  if (!/WALLPAPER_CAPTURE_|WALLPAPER_ENGINE_CAPTURE_/.test(text)) return false;
  W.wallpaperEngineCaptureRenderFallback = true;
  W.wallpaperEngineRuntimeError = '';
  try {
    root.showToast(root.bindingsShelfImmersiveText('bind_we_capture_fallback', "捕获渲染失败，已临时回退到原生渲染（设置保持开启）"));
  } catch (e) { }
  try { root.logEvent('wallpaper', 'capture-render-fallback', { detail: text.slice(0, 200) }, 'warn'); } catch (e) { }
  applyWallpaperEngineBackground(item, false);
  return true;
}

export function applyWallpaperEngineBackground(item, quiet) {
  item = item || wallpaperEngineProjectById(W.wallpaperEngineSelection.id);
  if (!item || !W.wallpaperEngineSelection.active) {
    W.wallpaperEngineRuntimeError = item ? '' : wallpaperEngineLibraryText('we_project_offline');
    restoreOriginalBackgroundAfterWallpaperEngine();
    clearWallpaperEngineLayerMedia(0);
    updateWallpaperEngineEntryUi(item ? '' : wallpaperEngineLibraryText('we_offline_showing_original'));
    return false;
  }
  var nativeReady = item.enginePlayable || item.nativeVideoPlayable;
  var kind = W.wallpaperEngineSelection.kind === 'engine' && nativeReady
    ? 'engine'
    : (W.wallpaperEngineSelection.kind === 'media' && item.playable ? 'media' : 'preview');
  if (kind === 'preview' && !item.hasPreview) {
    wallpaperEngineLayerFailed(item, kind, W.wallpaperEngineLayerToken);
    return false;
  }
  // 只对预览兜底打标；原生引擎与直接媒体走的仍是用户的缩放/位置设置。
  // Only the preview fallback is pinned to 1x; native scenes and direct media keep the
  // user's zoom/position settings.
  markWallpaperEnginePreviewSource(kind === 'preview');
  var layer = document.getElementById('wallpaper-engine-layer');
  var image = document.getElementById('wallpaper-engine-image');
  var video = document.getElementById('wallpaper-engine-video');
  var preserveOutgoingFrame = !!(layer && (layer.classList.contains('ready') || W.wallpaperEngineSwitchTimer));
  cancelWallpaperEngineSwitchTimer();
  var token = ++W.wallpaperEngineLayerToken;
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
      if (token !== W.wallpaperEngineLayerToken) return;
      if (wallpaperEngineNativeHostUnavailable() || /WALLPAPER_ENGINE_START_SUPERSEDED|WALLPAPER_ENGINE_DESKTOP_BACKDROP_ACTIVE/.test(String(error && (error.code || error.message) || error || ''))) return;
      console.warn('[Wallpaper Engine Scene]', error);
      if (fallbackWallpaperEngineCaptureRender(item, error, token)) return;
      W.wallpaperEngineRuntimeError = wallpaperEngineRuntimeErrorText(error);
      wallpaperEngineLayerFailed(item, kind, token, error);
    });
  }

  function beginWallpaperEngineMediaLoad() {
    if (token !== W.wallpaperEngineLayerToken || !W.wallpaperEngineSelection.active || W.wallpaperEngineSelection.id !== item.id) return;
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
        if (token !== W.wallpaperEngineLayerToken) return;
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
    W.wallpaperEngineSwitchTimer = setTimeout(function () {
      W.wallpaperEngineSwitchTimer = 0;
      beginWallpaperEngineMediaLoad();
    }, WALLPAPER_ENGINE_SWITCH_FADE_MS + 20);
  } else {
    clearWallpaperEngineLayerMedia(0);
    beginWallpaperEngineMediaLoad();
  }
  if (!quiet) root.showToast(kind === 'engine' ? wallpaperEngineLibraryText('we_loading_scene') : (kind === 'media' ? wallpaperEngineLibraryText('we_wallpaper_enabled') : wallpaperEngineLibraryText('we_safe_preview_enabled')));
  return true;
}

export function activateWallpaperEngineItem(id, options) {
  var item = wallpaperEngineProjectById(id);
  if (!item || (!item.playable && !item.enginePlayable && !item.nativeVideoPlayable && !item.hasPreview)) {
    root.showToast(wallpaperEngineLibraryText('we_no_safe_media'));
    return;
  }
  // 完整桌面模式下背景由真实桌面壁纸提供：记住这次选择（退出桌面模式后会恢复），
  // 但不要在这里拉起 WE 窗口，否则它又会按自己的矩形压在界面上。
  // Full desktop mode takes the backdrop from the real desktop wallpaper: remember the choice
  // (it is restored after leaving desktop mode) but never launch the WE window here.
  if (typeof root.desktopBackdropUsesDesktopWallpaper === 'function' && root.desktopBackdropUsesDesktopWallpaper()) {
    W.wallpaperEngineSelection = normalizeWallpaperEngineSelection({
      active: true,
      id: item.id,
      title: item.title,
      kind: item.enginePlayable ? 'engine' : (item.playable ? 'media' : 'preview'),
      mediaType: item.enginePlayable ? 'video' : (item.playable ? item.mediaType : 'image'),
      mediaAnimated: item.mediaAnimated,
      projectType: item.projectType,
      hasPreview: item.hasPreview,
      previewAnimated: item.previewAnimated,
      visualOpacity: W.wallpaperEngineSelection.visualOpacity,
      visualPositionX: W.wallpaperEngineSelection.visualPositionX,
      visualPositionY: W.wallpaperEngineSelection.visualPositionY,
      visualScale: W.wallpaperEngineSelection.visualScale,
      updatedAt: item.updatedAt
    });
    saveWallpaperEngineSelection();
    closeWallpaperEngineLibrary();
    root.showToast(wallpaperEngineLibraryText('fx_desktop_backdrop_hint'));
    return;
  }
  // 用户主动发起（含界面上的"重试原生运行"），把自动补试的额度重置，否则上面那次
  // 自动补试用光之后，用户手点的重试再失败也不会再自动补。
  // An explicit activation (including the in-app retry entry) restores the auto-retry budget;
  // otherwise a manual retry that fails would get no automatic second attempt.
  // 4.x 适配：手动激活也接入燃烧过渡契约（有 helper 才生效；没有时 run... 同步执行原逻辑）。
  return runWallpaperEngineSwitchWithBurnTransition(function () {
  W.wallpaperEngineNativeAutoRetryUsed = 0;
  W.wallpaperEngineMediaNativeFallbackUsed = 0;
  cancelWallpaperEngineNativeAutoRetry();
  // 重试入口要求直接走引擎：视频项目平时优先用内置 <video>（更快、无窗口），
  // 只有用户点"重试"时才跳过它。
  // The retry entry asks for the engine explicitly: video projects normally prefer the
  // built-in <video> (faster, no extra window), so only a manual retry skips it.
  var preferEngine = item.enginePlayable || (options && options.forceEngine === true && item.nativeVideoPlayable);
  W.wallpaperEngineSelection = normalizeWallpaperEngineSelection({
    active: true,
    id: item.id,
    title: item.title,
    kind: preferEngine ? 'engine' : (item.playable ? 'media' : 'preview'),
    mediaType: preferEngine ? 'video' : (item.playable ? item.mediaType : 'image'),
    mediaAnimated: item.mediaAnimated,
    projectType: item.projectType,
    hasPreview: item.hasPreview,
    previewAnimated: item.previewAnimated,
    visualOpacity: W.wallpaperEngineSelection.visualOpacity,
    visualPositionX: W.wallpaperEngineSelection.visualPositionX,
    visualPositionY: W.wallpaperEngineSelection.visualPositionY,
    visualScale: W.wallpaperEngineSelection.visualScale,
    updatedAt: item.updatedAt
  });
  W.wallpaperEngineDesktopPreviewActive = false;
  W.wallpaperEngineDesktopPreviewUsesAsset = false;
  cancelWallpaperEngineHostRecovery(true);
  saveWallpaperEngineSelection();
  W.wallpaperEngineRuntimeError = '';
  applyWallpaperEngineBackground(item, false);
  closeWallpaperEngineLibrary();
  return true;
  });
}

// 预览兜底不会自己变回原生实时运行，光靠一次性 toast 里的"再次点击可重试"用户根本找不到
// 入口。这里给一个常驻按钮：重新按项目能力判定一次，能原生跑的重新拉起引擎。
// A preview fallback never promotes itself back to the native scene, and the one-shot
// toast is not a discoverable entry point. Re-resolve the project's capability and retry.
export function retryWallpaperEngineNativeRun() {
  if (!W.wallpaperEngineSelection.active) {
    root.showToast(wallpaperEngineLibraryText('we_no_active_wallpaper'));
    return;
  }
  var item = wallpaperEngineProjectById(W.wallpaperEngineSelection.id);
  if (!item) {
    root.showToast(wallpaperEngineLibraryText('we_offline_reimport'));
    return;
  }
  if (!item.enginePlayable && !item.nativeVideoPlayable) {
    root.showToast(item.playable
      ? wallpaperEngineLibraryText('we_direct_media')
      : wallpaperEngineLibraryText('we_no_pkgv'));
    return;
  }
  root.showToast(wallpaperEngineLibraryText('we_retrying_native'));
  activateWallpaperEngineItem(item.id, { forceEngine: true });
}

export function deactivateWallpaperEngineBackground(quiet) {
  cancelWallpaperEngineHostRecovery(true);
  cancelWallpaperEngineNativeAutoRetry();
  W.wallpaperEngineNativeAutoRetryUsed = 0;
  W.wallpaperEngineMediaNativeFallbackUsed = 0;
  W.wallpaperEngineDesktopPreviewActive = false;
  W.wallpaperEngineDesktopPreviewUsesAsset = false;
  W.wallpaperEngineSelection.active = false;
  if (W.wallpaperEngineHostBoundsRestartTimer) {
    clearTimeout(W.wallpaperEngineHostBoundsRestartTimer);
    W.wallpaperEngineHostBoundsRestartTimer = 0;
  }
  saveWallpaperEngineSelection();
  W.wallpaperEngineRuntimeError = '';
  cancelWallpaperEngineSwitchTimer();
  cancelWallpaperEngineVideoRetry();
  cancelWallpaperEngineFirstFrameWait();
  W.wallpaperEngineHostBoundsPreparing = false;
  stopWallpaperEngineCaptureStream();
  stopWallpaperEngineNativeSession();
  ++W.wallpaperEngineLayerToken;
  restoreOriginalBackgroundAfterWallpaperEngine();
  clearWallpaperEngineFreezeFrame(true);
  clearWallpaperEngineLayerMedia(0);
  updateWallpaperEngineEntryUi();
  renderWallpaperEngineLibrary();
  if (!quiet) root.showToast(wallpaperEngineLibraryText('we_restored_original_media'));
}

// 用户手动切换「WE 捕获渲染」时清掉上一轮的回退标记，重新给捕获一次机会。
// 拆分前由 features/fx/actions.js 直接写 classic 全局 wallpaperEngineCaptureRenderFallback；
// 状态收进 W 之后该全局不再存在，改经此入口写入（并在 index.js 挂回同名 window 函数）。
export function resetWallpaperEngineCaptureRenderFallback() {
  W.wallpaperEngineCaptureRenderFallback = false;
}
