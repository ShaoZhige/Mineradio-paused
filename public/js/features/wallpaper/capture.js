// 壁纸引擎画面捕获（getDisplayMedia 捕获流、帧率约束、玻璃采样、冻结帧）。
//
// 捕获流的建立/加固/停止、首帧等待、视口标定、冻结帧快照与释放、DWM 玻璃采样重试与像素差分判定。
// 所有会话 id 校验（24 位 hex）与失败分类保持拆分前行为；catch 阶段依赖的延时/动画帧句柄集中在 W 里。


import { W, WALLPAPER_ENGINE_FIRST_FRAME_TIMEOUT_MS, WALLPAPER_ENGINE_FREEZE_FADE_MS, WALLPAPER_ENGINE_PREPARED_STREAM_TTL_MS } from './state.js';
import { wallpaperEngineDesktopApi, wallpaperEngineNativeHostUnavailable } from './host-session.js';
import { cancelWallpaperEnginePointerActivity } from './pointer-session.js';
import { wallpaperEngineLayerFailed, wallpaperEngineLayerReady, wallpaperEngineLibraryText } from './visuals.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function cancelWallpaperEngineSwitchTimer() {
  if (W.wallpaperEngineSwitchTimer) clearTimeout(W.wallpaperEngineSwitchTimer);
  W.wallpaperEngineSwitchTimer = 0;
}

export function cancelWallpaperEngineVideoRetry() {
  if (W.wallpaperEngineVideoRetryTimer) clearTimeout(W.wallpaperEngineVideoRetryTimer);
  W.wallpaperEngineVideoRetryTimer = 0;
}

export function cancelWallpaperEngineFirstFrameWait() {
  var wait = W.wallpaperEngineFirstFrameWait;
  W.wallpaperEngineFirstFrameWait = null;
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

export function resetWallpaperEngineCaptureViewport(video) {
  W.wallpaperEngineCaptureViewportScaleX = 1;
  W.wallpaperEngineCaptureViewportScaleY = 1;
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

export function wallpaperEngineCaptureContentSize(runtime) {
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

export function calibrateWallpaperEngineCaptureViewport(video, runtime) {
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
  W.wallpaperEngineCaptureViewportScaleX = scaleX;
  W.wallpaperEngineCaptureViewportScaleY = scaleY;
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

export function captureWallpaperEngineFreezeFrame() {
  var layer = document.getElementById('wallpaper-engine-layer');
  var canvas = document.getElementById('wallpaper-engine-freeze');
  var video = document.getElementById('wallpaper-engine-video');
  if (!layer || !canvas || !video || video.readyState < 2 || !video.videoWidth || !video.videoHeight) return false;
  if (W.wallpaperEngineFreezeReleaseTimer) clearTimeout(W.wallpaperEngineFreezeReleaseTimer);
  W.wallpaperEngineFreezeReleaseTimer = 0;
  ++W.wallpaperEngineFreezeGeneration;
  try {
    var freezeScale = Math.min(1, 3840 / Math.max(1, video.videoWidth), 2160 / Math.max(1, video.videoHeight));
    var width = Math.max(1, Math.round(video.videoWidth * freezeScale));
    var height = Math.max(1, Math.round(video.videoHeight * freezeScale));
    var sourceWidth = Math.max(1, Math.min(video.videoWidth, Math.round(video.videoWidth / Math.max(1, W.wallpaperEngineCaptureViewportScaleX))));
    var sourceHeight = Math.max(1, Math.min(video.videoHeight, Math.round(video.videoHeight / Math.max(1, W.wallpaperEngineCaptureViewportScaleY))));
    canvas.width = width;
    canvas.height = height;
    var context = canvas.getContext('2d', { alpha: false, desynchronized: true }) || canvas.getContext('2d');
    if (!context) return false;
    context.globalCompositeOperation = 'copy';
    context.drawImage(video, 0, 0, sourceWidth, sourceHeight, 0, 0, width, height);
  } catch (error) {
    return false;
  }
  W.wallpaperEngineFreezeVisible = true;
  layer.classList.add('ready', 'video-ready', 'engine-ready', 'freeze-ready');
  document.body.classList.add('wallpaper-engine-active');
  return true;
}

export function clearWallpaperEngineFreezeFrame(immediate) {
  var layer = document.getElementById('wallpaper-engine-layer');
  var canvas = document.getElementById('wallpaper-engine-freeze');
  if (W.wallpaperEngineFreezeReleaseTimer) clearTimeout(W.wallpaperEngineFreezeReleaseTimer);
  W.wallpaperEngineFreezeReleaseTimer = 0;
  var generation = ++W.wallpaperEngineFreezeGeneration;
  W.wallpaperEngineFreezeVisible = false;
  if (layer) layer.classList.remove('freeze-ready');
  function releaseCanvas() {
    if (generation !== W.wallpaperEngineFreezeGeneration || W.wallpaperEngineFreezeVisible || !canvas) return;
    canvas.width = 1;
    canvas.height = 1;
  }
  if (immediate) releaseCanvas();
  else W.wallpaperEngineFreezeReleaseTimer = setTimeout(function () {
    W.wallpaperEngineFreezeReleaseTimer = 0;
    releaseCanvas();
  }, WALLPAPER_ENGINE_FREEZE_FADE_MS + 30);
}

export function stopWallpaperEngineMediaStream(stream) {
  if (!stream || !stream.getTracks) return;
  stream.getTracks().forEach(function (track) {
    try { track.stop(); } catch (e) { }
  });
}

export function stopWallpaperEnginePreparedCaptureStreams(sessionId) {
  var expected = String(sessionId || '');
  W.wallpaperEnginePreparedCaptureStreams.forEach(function (entry, id) {
    if (expected && id !== expected) return;
    if (entry && entry.timer) clearTimeout(entry.timer);
    stopWallpaperEngineMediaStream(entry && entry.stream);
    W.wallpaperEnginePreparedCaptureStreams.delete(id);
  });
}

export function stopWallpaperEnginePreparedGlassCaptureStreams(sessionId) {
  var expected = String(sessionId || '');
  W.wallpaperEnginePreparedGlassCaptureStreams.forEach(function (entry, id) {
    if (expected && id !== expected) return;
    if (entry && entry.timer) clearTimeout(entry.timer);
    stopWallpaperEngineMediaStream(entry && entry.stream);
    W.wallpaperEnginePreparedGlassCaptureStreams.delete(id);
  });
}

export function storeWallpaperEnginePreparedCaptureStream(sessionId, stream) {
  sessionId = String(sessionId || '');
  stopWallpaperEnginePreparedCaptureStreams(sessionId);
  var entry = { stream: stream, timer: 0 };
  entry.timer = setTimeout(function () {
    if (W.wallpaperEnginePreparedCaptureStreams.get(sessionId) !== entry) return;
    W.wallpaperEnginePreparedCaptureStreams.delete(sessionId);
    stopWallpaperEngineMediaStream(stream);
  }, WALLPAPER_ENGINE_PREPARED_STREAM_TTL_MS);
  W.wallpaperEnginePreparedCaptureStreams.set(sessionId, entry);
}

export function takeWallpaperEnginePreparedCaptureStream(sessionId) {
  sessionId = String(sessionId || '');
  var entry = W.wallpaperEnginePreparedCaptureStreams.get(sessionId);
  if (!entry) return null;
  W.wallpaperEnginePreparedCaptureStreams.delete(sessionId);
  if (entry.timer) clearTimeout(entry.timer);
  return entry.stream || null;
}

export function storeWallpaperEnginePreparedGlassCaptureStream(sessionId, stream) {
  sessionId = String(sessionId || '');
  stopWallpaperEnginePreparedGlassCaptureStreams(sessionId);
  var entry = { stream: stream, timer: 0 };
  entry.timer = setTimeout(function () {
    if (W.wallpaperEnginePreparedGlassCaptureStreams.get(sessionId) !== entry) return;
    W.wallpaperEnginePreparedGlassCaptureStreams.delete(sessionId);
    stopWallpaperEngineMediaStream(stream);
  }, WALLPAPER_ENGINE_PREPARED_STREAM_TTL_MS);
  W.wallpaperEnginePreparedGlassCaptureStreams.set(sessionId, entry);
}

export function takeWallpaperEnginePreparedGlassCaptureStream(sessionId) {
  sessionId = String(sessionId || '');
  var entry = W.wallpaperEnginePreparedGlassCaptureStreams.get(sessionId);
  if (!entry) return null;
  W.wallpaperEnginePreparedGlassCaptureStreams.delete(sessionId);
  if (entry.timer) clearTimeout(entry.timer);
  return entry.stream || null;
}

// 外部播放（Spotify / Apple Music）一起来就把 DWM 底座收后台：它只服务底部控制栏的玻璃采样，
// 而外部播放时上面那层缩略图会变黑 —— 用户看到的就是 "Mineradio WE DWM Surface" 黑窗口。
// Park the DWM base surface on external playback: its thumbnail goes black there.
export function hideWallpaperEngineDwmSurfaceForExternalPlayback() {
  try {
    var api = typeof window !== 'undefined' ? window.desktopWindow : null;
    if (!api || typeof api.hideWallpaperEngineDwmSurface !== 'function') return false;
    var sessionId = typeof W.wallpaperEngineNativeSessionId !== 'undefined'
      ? String(W.wallpaperEngineNativeSessionId || '') : '';
    if (!/^[a-f0-9]{24}$/i.test(sessionId)) return false;
    api.hideWallpaperEngineDwmSurface({ sessionId: sessionId });
    return true;
  } catch (error) {
    return false;
  }
}

export function stopWallpaperEngineGlassCaptureStream(keepPreparedStreams) {
  ++W.wallpaperEngineGlassCaptureToken;
  if (W.wallpaperEngineGlassCaptureRetryTimer) clearTimeout(W.wallpaperEngineGlassCaptureRetryTimer);
  W.wallpaperEngineGlassCaptureRetryTimer = 0;
  W.wallpaperEngineGlassCaptureRetryAttempt = 0;
  if (!keepPreparedStreams) stopWallpaperEnginePreparedGlassCaptureStreams();
  var stream = W.wallpaperEngineGlassCaptureStream;
  W.wallpaperEngineGlassCaptureStream = null;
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

export function stopWallpaperEngineCaptureStream(keepPreparedStreams) {
  cancelWallpaperEngineFirstFrameWait();
  cancelWallpaperEnginePointerActivity();
  if (!keepPreparedStreams) stopWallpaperEnginePreparedCaptureStreams();
  var stream = W.wallpaperEngineCaptureStream;
  W.wallpaperEngineCaptureStream = null;
  W.wallpaperEngineCaptureMode = '';
  stopWallpaperEngineMediaStream(stream);
  stopWallpaperEngineGlassCaptureStream(keepPreparedStreams);
  var video = document.getElementById('wallpaper-engine-video');
  resetWallpaperEngineCaptureViewport(video);
  if (video && video.srcObject) {
    try { video.srcObject = null; } catch (e2) { }
  }
}

export async function hardenWallpaperEngineCaptureStream(stream) {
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

export function wallpaperEngineCaptureFpsPreference() {
  var mode = typeof root.normalizeForegroundFpsMode === 'function'
    ? root.normalizeForegroundFpsMode(root.fx && root.fx.foregroundFpsMode)
    : 'vsync';
  var fixed = typeof root.foregroundFixedFpsForMode === 'function'
    ? root.foregroundFixedFpsForMode(mode)
    : (/^(45|60|75|90|120)$/.test(String(mode)) ? Number(mode) : 0);
  return Number(fixed) > 0 ? Math.max(24, Math.min(240, Math.round(Number(fixed)))) : 0;
}

export function wallpaperEngineResolvedCaptureFps(value) {
  var fps = Number(value);
  if (!(fps > 0)) {
    fps = typeof root.estimatedDisplayRefreshHz === 'function' ? root.estimatedDisplayRefreshHz() : 60;
  }
  return Math.max(24, Math.min(240, Math.round(Number(fps) || 60)));
}

export function wallpaperEngineRuntimeCaptureFps() {
  var preferred = wallpaperEngineCaptureFpsPreference();
  return preferred > 0 ? preferred : wallpaperEngineResolvedCaptureFps(0);
}

export async function syncWallpaperEngineCaptureFrameRate() {
  var stream = W.wallpaperEngineCaptureStream;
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

export async function openWallpaperEngineCaptureStream(sessionId, fps, sourceId, options) {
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

export function reportWallpaperEngineCaptureResult(sessionId, ok, extra) {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.reportWallpaperEngineCaptureResult !== 'function') return Promise.resolve({ ok: false });
  var payload = Object.assign({ sessionId: String(sessionId || ''), ok: ok === true }, extra && typeof extra === 'object' ? extra : {});
  return Promise.resolve(api.reportWallpaperEngineCaptureResult(payload)).catch(function () {
    return { ok: false };
  });
}

export function waitForWallpaperEngineVideoFirstFrame(video, item, token, sessionId, runtime) {
  cancelWallpaperEngineFirstFrameWait();
  var wait = {
    video: video,
    callbackId: 0,
    loadedDataHandler: null,
    timer: 0,
    raf1: 0,
    raf2: 0
  };
  W.wallpaperEngineFirstFrameWait = wait;

  function releaseWait() {
    if (W.wallpaperEngineFirstFrameWait !== wait) return false;
    W.wallpaperEngineFirstFrameWait = null;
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
      || W.wallpaperEngineNativeSessionId !== sessionId
      || W.wallpaperEngineCaptureStream !== video.srcObject) return;
    // 捕获渲染（DWM 表面）模式下，主进程在返回前就已经确认过表面并清掉了 grant，
    // 这里不能再发 ACK（发了也匹配不上，只会被判失败）。
    if (W.wallpaperEngineCaptureMode === 'main-prepared-glass') {
      calibrateWallpaperEngineCaptureViewport(video, runtime);
      wallpaperEngineLayerReady('video', token);
      clearWallpaperEngineFreezeFrame(false);
      return;
    }
    reportWallpaperEngineCaptureResult(sessionId, true).then(function (acknowledgement) {
      if (!wallpaperEngineNativeStartIsCurrent(item, token)
        || W.wallpaperEngineNativeSessionId !== sessionId
        || W.wallpaperEngineCaptureStream !== video.srcObject) return;
      if (!acknowledgement
        || acknowledgement.ok !== true
        || acknowledgement.accepted !== true
        || acknowledgement.captureReady !== true) {
        W.wallpaperEngineRuntimeError = String(acknowledgement && acknowledgement.error || 'WALLPAPER_CAPTURE_CONFIRMATION_FAILED');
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
    if (!wallpaperEngineNativeStartIsCurrent(item, token) || W.wallpaperEngineNativeSessionId !== sessionId) return;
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

export function wallpaperEngineNativeStartIsCurrent(item, token) {
  return token === W.wallpaperEngineLayerToken
    && W.wallpaperEngineSelection.active
    && W.wallpaperEngineSelection.id === item.id
    && !wallpaperEngineNativeHostUnavailable();
}

export function wallpaperEngineGlassSamplerIsCurrent(sessionId, layerToken, captureToken) {
  return captureToken === W.wallpaperEngineGlassCaptureToken
    && layerToken === W.wallpaperEngineLayerToken
    && String(W.wallpaperEngineNativeSessionId || '') === String(sessionId || '')
    && W.wallpaperEngineSelection.active
    && W.wallpaperEngineSelection.kind === 'engine'
    && W.wallpaperEngineCaptureMode === 'dwm-thumbnail'
    && document.body.classList.contains('wallpaper-engine-dwm-active');
}

export function waitForWallpaperEngineGlassSamplerFrame(video, stream, timeoutMs) {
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

export function sampleWallpaperEngineGlassSamplerPixels(video) {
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

export function wallpaperEngineGlassSamplerPixelDifference(first, second) {
  if (!first || !second || first.length !== second.length || !first.length) return 0;
  var difference = 0;
  for (var index = 0; index < first.length; index += 1) {
    difference += Math.abs(first[index] - second[index]);
  }
  return difference / first.length;
}

export function waitForWallpaperEngineGlassSamplerPixelChange(video, stream, baseline, timeoutMs) {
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

export function notifyWallpaperEngineGlassSamplerBorder() {
  if (W.wallpaperEngineGlassBorderNotified) return false;
  if (typeof root.wallpaperEngineBorderlessCaptureSupported !== 'function') return false;
  // 判定函数拿不到系统版本时返回 false，那是"不确定"而不是"确定有黄框"，不该拿它去打扰
  // 用户。只有明确读到版本号、且确实低于 Win11 门槛时才提醒。
  // The helper returns false for an unknown release, which means undecided rather than bordered;
  // only a real release below the Win11 threshold earns a reminder.
  var release = window.desktopWindow && window.desktopWindow.systemRelease;
  if (typeof release !== 'string' || !release) return false;
  if (root.wallpaperEngineBorderlessCaptureSupported()) return false;
  W.wallpaperEngineGlassBorderNotified = true;
  if (typeof root.showToast === 'function') {
    root.showToast(wallpaperEngineLibraryText('we_glass_sampling_warning')
      + wallpaperEngineLibraryText('we_disable_glass_sampling'));
  }
  return true;
}

export function scheduleWallpaperEngineGlassSamplerCapture(sessionId, layerToken, attempt) {
  if (W.wallpaperEngineGlassCaptureRetryTimer) clearTimeout(W.wallpaperEngineGlassCaptureRetryTimer);
  W.wallpaperEngineGlassCaptureRetryTimer = 0;
  attempt = Math.max(0, Number(attempt) || 0);
  W.wallpaperEngineGlassCaptureRetryAttempt = attempt;
  if (attempt > 4 || layerToken !== W.wallpaperEngineLayerToken
    || String(W.wallpaperEngineNativeSessionId || '') !== String(sessionId || '')) return false;
  // 捕获渲染把 DWM 表面几何设成了整窗（否则采不到完整画面）；玻璃采样会把它改回控制栏那块，
  // 两边抢同一份几何 —— 开了捕获渲染就先让玻璃采样让路。
  if (root.fx.wallpaperEngineCaptureRender === true) return false;
  W.wallpaperEngineGlassCaptureRetryTimer = setTimeout(function () {
    W.wallpaperEngineGlassCaptureRetryTimer = 0;
    ensureWallpaperEngineGlassSamplerCapture(sessionId, layerToken, attempt);
  }, attempt === 0 ? 90 : Math.min(2400, 260 * Math.pow(1.8, attempt)));
  return true;
}

export async function ensureWallpaperEngineGlassSamplerCapture(sessionId, layerToken, attempt) {
  sessionId = String(sessionId || '');
  attempt = Math.max(0, Number(attempt) || 0);
  var api = wallpaperEngineDesktopApi();
  var video = document.getElementById('wallpaper-engine-glass-sampler-video');
  if (!api || typeof api.prepareWallpaperEngineGlassCapture !== 'function' || !video
    || !/^[a-f0-9]{24}$/i.test(sessionId)
    || layerToken !== W.wallpaperEngineLayerToken
    || sessionId !== String(W.wallpaperEngineNativeSessionId || '')
    || root.fx.wallpaperEngineGlassSampler === false
    || W.wallpaperEngineCaptureMode !== 'dwm-thumbnail') return false;
  var activeTrack = W.wallpaperEngineGlassCaptureStream && W.wallpaperEngineGlassCaptureStream.getVideoTracks
    ? W.wallpaperEngineGlassCaptureStream.getVideoTracks()[0] : null;
  if (activeTrack && activeTrack.readyState === 'live'
    && String(video.dataset.wallpaperEngineSession || '') === sessionId) {
    document.body.classList.add('wallpaper-engine-glass-sampler-ready');
    return true;
  }
  if (typeof root.syncWallpaperEngineControlGlassSurface === 'function') {
    root.syncWallpaperEngineControlGlassSurface(true);
  }
  stopWallpaperEngineGlassCaptureStream(false);
  var captureToken = ++W.wallpaperEngineGlassCaptureToken;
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
    W.wallpaperEngineGlassCaptureStream = stream;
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
    W.wallpaperEngineGlassCaptureRetryAttempt = 0;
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
    if (captureToken === W.wallpaperEngineGlassCaptureToken) {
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
