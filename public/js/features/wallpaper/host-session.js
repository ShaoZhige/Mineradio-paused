// 壁纸引擎原生宿主会话（desktopWindow 桥、会话启停、宿主边界变化、静音、自动补试）。
//
// 桌面宿主（Tauri 侧）与渲染进程之间的窗口 API 适配：取 desktopWindow、判断宿主生命周期、
// 停原生会话、处理宿主 bounds 变化（隐藏时续命/冻结帧/恢复重拉）、同步壁纸音频静音。


import { W } from './state.js';
import { cancelWallpaperEngineFirstFrameWait, cancelWallpaperEngineSwitchTimer, cancelWallpaperEngineVideoRetry, clearWallpaperEngineFreezeFrame, scheduleWallpaperEngineGlassSamplerCapture } from './capture.js';
import { saveWallpaperEngineAudioMutedPreferences, wallpaperEngineAudioMutedForId } from './persist.js';
import { applyWallpaperEngineVisualSettings, fallbackWallpaperEngineCaptureRender, startWallpaperEngineNativeBackground, updateWallpaperEngineEntryUi, wallpaperEngineLayerFailed, wallpaperEngineLibraryText, wallpaperEngineProjectById, wallpaperEngineRuntimeErrorText } from './visuals.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function cancelWallpaperEngineHostRecovery(resetAttempts) {
  if (W.wallpaperEngineHostRecoveryRetryTimer) clearTimeout(W.wallpaperEngineHostRecoveryRetryTimer);
  W.wallpaperEngineHostRecoveryRetryTimer = 0;
  W.wallpaperEngineHostRecoveryInFlight = false;
  if (resetAttempts !== false) W.wallpaperEngineHostRecoveryAttempt = 0;
}

// 自动补试的定时器/计数只服务于"上一次实时窗口还在收尾"这一种瞬态失败：用户主动激活、
// 原生场景真正跑起来、或者壁纸被关掉时都要清零，否则一次失败会把后续所有会话的补试额度
// 提前用光。
// The auto-retry timer/counter only covers the transient teardown failure. Explicit
// activation, a native scene that actually came up, and deactivation all reset it, otherwise
// one failure would silently consume the budget of every later session.
export function cancelWallpaperEngineNativeAutoRetry() {
  if (W.wallpaperEngineNativeAutoRetryTimer) clearTimeout(W.wallpaperEngineNativeAutoRetryTimer);
  W.wallpaperEngineNativeAutoRetryTimer = 0;
}

export function wallpaperEngineDesktopHostIsVisible() {
  if (!wallpaperEngineUsesDesktopHostLifecycle()) return !document.hidden;
  try {
    if (typeof root.desktopRuntimeState === 'object' && root.desktopRuntimeState) {
      return root.desktopRuntimeState.visible !== false && root.desktopRuntimeState.minimized !== true;
    }
  } catch (e) { }
  return true;
}

export function syncWallpaperEngineAudioControl() {
  var toggle = document.getElementById('t-wallpaperEngineMuted');
  if (!toggle) return;
  var active = W.wallpaperEngineSelection.active === true && /^[a-f0-9]{24}$/i.test(W.wallpaperEngineSelection.id);
  var muted = active ? wallpaperEngineAudioMutedForId(W.wallpaperEngineSelection.id) : true;
  toggle.classList.toggle('on', muted);
  toggle.classList.toggle('dev-locked', !active);
  toggle.setAttribute('aria-checked', muted ? 'true' : 'false');
  toggle.setAttribute('aria-disabled', active ? 'false' : 'true');
}

export function syncWallpaperEngineAudioSession(sessionId, muted) {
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

export function toggleWallpaperEngineAudioMuted() {
  if (!W.wallpaperEngineSelection.active || !/^[a-f0-9]{24}$/i.test(W.wallpaperEngineSelection.id)) {
    syncWallpaperEngineAudioControl();
    if (typeof root.showToast === 'function') root.showToast(wallpaperEngineLibraryText('we_no_active_wallpaper'));
    return;
  }
  var id = W.wallpaperEngineSelection.id.toLowerCase();
  var muted = !wallpaperEngineAudioMutedForId(id);
  W.wallpaperEngineAudioMutedPreferences[id] = muted;
  saveWallpaperEngineAudioMutedPreferences();
  syncWallpaperEngineAudioControl();
  if (W.wallpaperEngineSelection.kind === 'engine' && W.wallpaperEngineNativeSessionId) {
    syncWallpaperEngineAudioSession(W.wallpaperEngineNativeSessionId, muted);
  } else if (W.wallpaperEngineSelection.kind === 'media' && W.wallpaperEngineSelection.mediaType === 'video') {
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

export function wallpaperEngineDesktopApi() {
  try {
    if (typeof root.getDesktopWindowApi === 'function') return root.getDesktopWindowApi();
    return window.desktopWindow || null;
  } catch (e) {
    return null;
  }
}

export function wallpaperEngineUsesDesktopHostLifecycle() {
  var api = wallpaperEngineDesktopApi();
  return !!(api && typeof api.onWallpaperEngineHostBoundsChanged === 'function');
}

export function wallpaperEngineNativeHostUnavailable() {
  return W.wallpaperEngineHostBoundsPreparing
    || (!wallpaperEngineUsesDesktopHostLifecycle() && document.hidden);
}

export function stopWallpaperEngineNativeSession(sessionId) {
  var api = wallpaperEngineDesktopApi();
  var stopAll = arguments.length === 0;
  var expected = String(sessionId || W.wallpaperEngineNativeSessionId || '');
  if (stopAll || !sessionId || expected === W.wallpaperEngineNativeSessionId) W.wallpaperEngineNativeSessionId = '';
  if (!api || typeof api.stopWallpaperEngineScene !== 'function') return Promise.resolve({ ok: true });
  return Promise.resolve(api.stopWallpaperEngineScene({ sessionId: expected, all: stopAll })).catch(function () {
    return { ok: false };
  });
}

export function restartWallpaperEngineAfterHostBoundsChange() {
  if (!W.wallpaperEngineSelection.active || W.wallpaperEngineSelection.kind !== 'engine' || wallpaperEngineNativeHostUnavailable()) return;
  var item = wallpaperEngineProjectById(W.wallpaperEngineSelection.id);
  if (!item || !item.enginePlayable) {
    clearWallpaperEngineFreezeFrame(false);
    return;
  }
  cancelWallpaperEngineSwitchTimer();
  cancelWallpaperEngineVideoRetry();
  cancelWallpaperEngineFirstFrameWait();
  if (W.wallpaperEngineHostBoundsRestartTimer) {
    clearTimeout(W.wallpaperEngineHostBoundsRestartTimer);
    W.wallpaperEngineHostBoundsRestartTimer = 0;
  }
  var token = ++W.wallpaperEngineLayerToken;
  W.wallpaperEngineHostRecoveryInFlight = true;
  W.wallpaperEngineHostRecoveryAttempt += 1;
  W.wallpaperEngineRuntimeError = '';
  updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_restoring_prefix') + (item.title || 'Wallpaper Engine') + '…');
  startWallpaperEngineNativeBackground(item, token).catch(function (error) {
    if (token !== W.wallpaperEngineLayerToken) return;
    if (wallpaperEngineNativeHostUnavailable() || /WALLPAPER_ENGINE_START_SUPERSEDED|WALLPAPER_ENGINE_DESKTOP_BACKDROP_ACTIVE/.test(String(error && (error.code || error.message) || error || ''))) return;
    console.warn('[Wallpaper Engine Scene bounds restart]', error);
    if (fallbackWallpaperEngineCaptureRender(item, error, token)) return;
    W.wallpaperEngineRuntimeError = wallpaperEngineRuntimeErrorText(error);
    wallpaperEngineLayerFailed(item, 'engine', token);
  });
}

export function handleWallpaperEngineHostBoundsChange(payload) {
  var phase = String(payload && payload.phase || 'restart');
  if (phase === 'hold') {
    // 主进程决定这次最小化不拆台，随后的 visibilitychange 就不能再拆一次。
    W.wallpaperEngineHostResidentHold = true;
    W.wallpaperEngineHostBoundsPreparing = false;
    return;
  }
  if (phase === 'resident') {
    var residentSessionId = String(payload && payload.sessionId || '');
    if (!W.wallpaperEngineSelection.active || W.wallpaperEngineSelection.kind !== 'engine') return;
    if (!/^[a-f0-9]{24}$/i.test(residentSessionId)) return;
    var claimedSessionId = String(W.wallpaperEngineNativeSessionId || '');
    if (claimedSessionId) {
      // 会话没被打断：必须是同一个原生会话，避免切歌/换壁纸后认领到过期会话。
      if (W.wallpaperEngineCaptureMode !== 'dwm-thumbnail' || residentSessionId !== claimedSessionId) return;
    } else if (!W.wallpaperEngineHostBoundsPreparing) {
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
    W.wallpaperEngineNativeSessionId = residentSessionId;
    syncWallpaperEngineAudioSession(residentSessionId, wallpaperEngineAudioMutedForId(W.wallpaperEngineSelection.id));
    W.wallpaperEngineCaptureMode = 'dwm-thumbnail';
    W.wallpaperEngineHostResidentHold = false;
    W.wallpaperEngineHostBoundsPreparing = false;
    W.wallpaperEngineDesktopPreviewActive = false;
    W.wallpaperEngineDesktopPreviewUsesAsset = false;
    applyWallpaperEngineVisualSettings(true);
    clearWallpaperEngineFreezeFrame(false);
    if (!W.wallpaperEngineCaptureStream
      || !W.wallpaperEngineCaptureStream.getVideoTracks
      || !W.wallpaperEngineCaptureStream.getVideoTracks().some(function (track) { return track && track.readyState === 'live'; })) {
      scheduleWallpaperEngineGlassSamplerCapture(residentSessionId, W.wallpaperEngineLayerToken, 0);
    }
    updateWallpaperEngineEntryUi();
    return;
  }
  if (phase === 'restart') {
    if (!W.wallpaperEngineHostBoundsPreparing && !W.wallpaperEngineDesktopPreviewActive) return;
    // BrowserWindow.show()/restore can fire before Chromium has published the
    // visible document state. Keep the session suspended until visibilitychange
    // confirms that capture can be created without an immediate preview fallback.
    if (document.hidden && !(payload && payload.forceVisibleHost === true)) return;
    W.wallpaperEngineDesktopPreviewActive = false;
    W.wallpaperEngineDesktopPreviewUsesAsset = false;
    W.wallpaperEngineHostBoundsPreparing = false;
    restartWallpaperEngineAfterHostBoundsChange();
    return;
  }
  if (phase === 'prepare' && typeof window.__mineradioPrepareWallpaperEngineHostBoundsChange === 'function') {
    window.__mineradioPrepareWallpaperEngineHostBoundsChange(payload && payload.sessionId, payload && payload.reason);
  }
}
