// 整桌壁纸（wallpaperMode）与桌面壁纸运行时桥：状态同步、安全区、body class、启动可见性。

import { S, desktopOverlayFullscreenText, getDesktopWindowApi } from './state.js';
import { applyDesktopIconRevealMask, desktopIconsAreVisible, desktopUsesLayeredExplorerColorkey, scheduleDesktopIconShieldReport } from './icon-shield.js';
import { scheduleDesktopModeControlPeekHide, setDesktopModeControlPeek, setDesktopModeControlsOpen, updateDesktopModeControl } from './dock.js';
import { scheduleDesktopPointerRouteReport } from './pointer-idle.js';
import { currentDesktopSongMeta, desktopOverlayColors } from './lyrics-sync.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function wallpaperPayload() {
  var meta = currentDesktopSongMeta();
  return {
    enabled: !!root.fx.wallpaperMode && !root.isDevelopmentLockedFx('wallpaperMode'),
    title: meta.title,
    artist: meta.artist,
    cover: meta.cover,
    playing: !!root.playing,
    preset: root.fx.preset,
    opacity: root.clampRange(root.fx.wallpaperOpacity == null ? root.fxDefaults.wallpaperOpacity : Number(root.fx.wallpaperOpacity), 0.35, 1),
    frameRate: root.normalizeWallpaperFps(root.fx.wallpaperFps),
    // 背景来源：desktop 让真实桌面壁纸透出（WE 桌面壁纸也在其中），mineradio 用自带视觉。
    // Backdrop source: desktop shows the real wallpaper through, mineradio keeps our visuals.
    backdrop: root.fx.desktopWallpaperBackdrop === false ? 'mineradio' : 'desktop',
    colors: desktopOverlayColors()
  };
}

export function desktopBackdropUsesDesktopWallpaper() {
  return !!(root.fx && root.fx.wallpaperMode === true && root.fx.desktopWallpaperBackdrop !== false);
}

export function maybeShowDesktopBackdropHint(result) {
  if (root.fx.desktopWallpaperBackdrop === false) return;
  var backdrop = result && result.backdrop;
  // 桌面壁纸本来就是 WE 提供的：什么都不用提示，用户已经看到了。
  // WE already owns the desktop wallpaper, so there is nothing to explain.
  if (backdrop && backdrop.weOwnsBackground === true) return;
  var selection = typeof root.wallpaperEngineSelection === 'object' && root.wallpaperEngineSelection ? root.wallpaperEngineSelection : null;
  if (!selection || selection.active !== true) return;
  var hintKey = 'mineradio.desktopBackdropHintShown';
  try { if (window.localStorage && localStorage.getItem(hintKey) === '1') return; } catch (_) { }
  try { if (window.localStorage) localStorage.setItem(hintKey, '1'); } catch (_) { }
  if (typeof root.showToast === 'function') root.showToast(desktopOverlayFullscreenText('fx_desktop_backdrop_hint'));
}

export function resumeWallpaperEngineAfterDesktopMode() {
  var selection = typeof root.wallpaperEngineSelection === 'object' && root.wallpaperEngineSelection ? root.wallpaperEngineSelection : null;
  if (!selection || selection.active !== true || selection.kind !== 'engine') return;
  if (typeof root.restartWallpaperEngineAfterHostBoundsChange !== 'function') return;
  // 退出桌面模式时主进程刚解除挂起，第一次拉起可能撞上它自己的清理流程；失败就隔两秒
  // 再试，最多四次，直到会话真的活着。
  // Leaving desktop mode right after main clears its suspend latch can lose the first start to
  // in-flight cleanup, so retry up to four times until the session is actually alive.
  var attempts = 0;
  function attempt() {
    attempts += 1;
    try { root.restartWallpaperEngineAfterHostBoundsChange(); } catch (_) { }
    if (attempts >= 4) return;
    setTimeout(function () {
      if (root.fx.wallpaperMode === true) return;
      var api = typeof getDesktopWindowApi === 'function' ? getDesktopWindowApi() : null;
      if (!api || typeof api.getWallpaperEngineRuntimeStatus !== 'function') return;
      Promise.resolve(api.getWallpaperEngineRuntimeStatus({ force: false })).then(function (status) {
        if (status && status.active === true) return;
        attempt();
      }).catch(function () { });
    }, 2200);
  }
  attempt();
}

export function suspendWallpaperEngineLayerForDesktopBackdrop() {
  // 主进程会停掉 WE 会话，但渲染层还留着上一帧的捕获画面（那正是压在界面上的矩形），
  // 必须在这里一起清掉，否则桌面模式里会看到一张冻结的壁纸残影。
  // The main process stops the session, but the renderer still holds the last captured frame —
  // exactly the rectangle seen over the UI — so tear the layer down here as well.
  if (typeof root.clearWallpaperEngineLayerMedia === 'function') {
    try { root.clearWallpaperEngineLayerMedia(0); } catch (_) { }
  }
  if (typeof root.restoreOriginalBackgroundAfterWallpaperEngine === 'function') {
    try { root.restoreOriginalBackgroundAfterWallpaperEngine(); } catch (_) { }
  }
}

export function desktopWallpaperStatusPayload(payload) {
  if (payload && payload.status && typeof payload.status === 'object') return payload.status;
  return payload && typeof payload === 'object' ? payload : {};
}

export function updateDesktopWallpaperRuntimeControls(status) {
  status = status || S.desktopWallpaperRuntimeState || {};
  var supported = status.supported !== false;
  var attaching = status.attaching === true;
  var toggle = document.getElementById('t-wallpaperMode');
  if (toggle) {
    toggle.classList.toggle('runtime-pending', attaching);
    toggle.classList.toggle('runtime-unavailable', !supported);
    toggle.classList.toggle('runtime-interactive', status.interactive === true);
    toggle.setAttribute('aria-busy', attaching ? 'true' : 'false');
    if (!supported) toggle.setAttribute('aria-disabled', 'true');
    else toggle.removeAttribute('aria-disabled');
    toggle.title = !supported
      ? desktopOverlayFullscreenText('overlay_full_unsupported')
      : (attaching ? desktopOverlayFullscreenText('overlay_switching') : desktopOverlayFullscreenText('overlay_enter_hint'));
  }
  var opacity = document.getElementById('fx-wallpaperopacity');
  if (opacity) opacity.disabled = !supported;
  document.querySelectorAll('#wallpaper-fps-seg [data-wallpaper-fps]').forEach(function (btn) {
    btn.disabled = !supported;
  });
}

export function applyDesktopWallpaperSafeArea(status, enabled) {
  var root = document.documentElement;
  if (!root || !root.style) return;
  var insets = status && status.safeInsets && typeof status.safeInsets === 'object'
    ? status.safeInsets
    : null;
  if (!insets && status && status.bounds && status.workArea) {
    var bounds = status.bounds;
    var workArea = status.workArea;
    insets = {
      top: Math.max(0, Number(workArea.y) - Number(bounds.y)),
      right: Math.max(0, Number(bounds.x) + Number(bounds.width) - Number(workArea.x) - Number(workArea.width)),
      bottom: Math.max(0, Number(bounds.y) + Number(bounds.height) - Number(workArea.y) - Number(workArea.height)),
      left: Math.max(0, Number(workArea.x) - Number(bounds.x))
    };
  }
  var names = ['top', 'right', 'bottom', 'left'];
  for (var i = 0; i < names.length; i++) {
    var name = names[i];
    var value = enabled === true && insets ? Math.max(0, Number(insets[name]) || 0) : 0;
    root.style.setProperty('--desktop-safe-' + name, value + 'px');
  }
}

export function syncDesktopWallpaperBodyClasses(status, enabled, interactive) {
  status = status || S.desktopWallpaperRuntimeState || {};
  enabled = enabled === true;
  interactive = enabled && interactive === true;
  var explorerLayeredColorkey = enabled && desktopUsesLayeredExplorerColorkey(status);
  var iconsHidden = enabled && !desktopIconsAreVisible(status);
  var desktopBackdrop = enabled && root.fx.desktopWallpaperBackdrop !== false;
  document.documentElement.classList.toggle('desktop-explorer-layered-colorkey-root', explorerLayeredColorkey);
  document.body.classList.toggle('desktop-wallpaper-mode', enabled);
  document.body.classList.toggle('desktop-backdrop-desktop', desktopBackdrop);
  document.body.classList.toggle('desktop-backdrop-mineradio', enabled && !desktopBackdrop);
  document.body.classList.toggle('desktop-wallpaper-interactive', interactive);
  document.body.classList.toggle('desktop-explorer-layered-colorkey', explorerLayeredColorkey);
  document.body.classList.toggle('desktop-software-locked', interactive && status.softwareInteractionLocked === true);
  document.body.classList.toggle('desktop-icons-hidden', iconsHidden);
  // 桌面模式会隐藏整条标题栏，标题栏里的工具按钮改停到 #desktop-tools-zone；
  // 退出来再搬回标题栏（或仍在全屏时搬回全屏工具行）。
  // Desktop mode hides the whole title bar, so its tool buttons dock in #desktop-tools-zone and
  // move back on exit (or to the fullscreen row if the window is still fullscreen).
  if (typeof root.syncFullscreenToolsRow === 'function') {
    root.syncFullscreenToolsRow(S.desktopFullscreenActive === true);
  }
  if (!interactive) {
    setDesktopModeControlsOpen(false);
    setDesktopModeControlPeek(false);
  }
}

export function releaseDesktopWallpaperStartupVisibilityGate() {
  var root = document.documentElement;
  if (!root || !root.classList.contains('startup-fast-skip-preload')) return false;
  if (typeof root.releaseStartupFastSkipPreload === 'function') {
    try { root.releaseStartupFastSkipPreload(); } catch (_) { }
  }
  // Fail open even if the splash helper was interrupted. This class hides the
  // canvas, Home, search and bottom console, so it must never survive a native
  // desktop-mode activation.
  root.classList.remove('startup-fast-skip-preload');
  return true;
}

export function ensureDesktopWallpaperFunctionalUi(reason) {
  var body = document.body;
  if (!body
    || !body.classList.contains('desktop-wallpaper-mode')
    || !body.classList.contains('desktop-wallpaper-interactive')) return false;

  releaseDesktopWallpaperStartupVisibilityGate();
  if (typeof root.immersiveMode !== 'undefined' && root.immersiveMode
    && typeof root.setImmersiveMode === 'function') {
    root.setImmersiveMode(false);
  }

  var homeActive = body.classList.contains('empty-home-active');
  if (homeActive) {
    if (typeof root.updateControlsChromeState === 'function') root.updateControlsChromeState();
    return true;
  }

  var shelfSuppressesConsole = false;
  try {
    shelfSuppressesConsole = typeof root.isBottomControlsSuppressedForShelf === 'function'
      && root.isBottomControlsSuppressedForShelf();
  } catch (_) { }
  if (shelfSuppressesConsole) return true;

  if (body.classList.contains('home-controls-locked')) {
    if (typeof root.setHomeControlsLocked === 'function') root.setHomeControlsLocked(false);
    else body.classList.remove('home-controls-locked');
  }
  // 这个函数被 320ms 的健康检查反复调用，作用是「原生切换后别把界面留在坏状态」。
  // 一旦用户开了控制栏自动隐藏，控制条显示与否就归自动隐藏逻辑管：这里再把它拉出来、
  // 并把 900ms 的展示保持时间续上，会形成「每次检查都续期 → 永远不隐藏」的死循环。
  // This runs on the 320ms health watch to recover from stuck native transitions. Once the
  // user enables console auto-hide, visibility belongs to that logic: re-revealing here and
  // extending the 900ms reveal hold each tick creates a loop where the console never hides.
  var bar = document.getElementById('bottom-bar');
  var autoHideOwnsVisibility = typeof root.controlsAutoHide !== 'undefined' && root.controlsAutoHide;
  if (!autoHideOwnsVisibility) {
    if (typeof root.controlsHideTimer !== 'undefined' && root.controlsHideTimer) {
      clearTimeout(root.controlsHideTimer);
      root.controlsHideTimer = null;
    }
    if (typeof root.controlsRevealHoldUntil !== 'undefined') {
      root.controlsRevealHoldUntil = Math.max(root.controlsRevealHoldUntil || 0, performance.now() + 900);
    }
    if (bar) {
      bar.classList.add('visible');
      bar.classList.remove('soft-hidden');
      bar.style.pointerEvents = '';
    }
    if (typeof root.setControlsHidden === 'function') root.setControlsHidden(false);
  }
  if (typeof root.updateControlsChromeState === 'function') root.updateControlsChromeState();
  return !!bar;
}

export function revealDesktopWallpaperUiOnActivation(enabled, interactive) {
  var nextActive = enabled === true && interactive === true;
  var wasActive = S.desktopWallpaperUiActivationState === true;
  S.desktopWallpaperUiActivationState = nextActive;
  if (!nextActive) {
    if (S.desktopWallpaperHudPrimeTimer) {
      clearTimeout(S.desktopWallpaperHudPrimeTimer);
      S.desktopWallpaperHudPrimeTimer = 0;
    }
    if (document.body) document.body.classList.remove('desktop-wallpaper-hud-prime');
    if (typeof root.controlsRevealHoldUntil !== 'undefined') root.controlsRevealHoldUntil = 0;
    setDesktopModeControlsOpen(false);
    setDesktopModeControlPeek(false);
    return false;
  }
  // Status can arrive after the native HWND was hidden/reparented or after a
  // throttled first paint. Reassert the actual functional surface on every
  // active status, not only on the first false -> true edge.
  ensureDesktopWallpaperFunctionalUi('runtime-status');
  if (wasActive) return false;

  setDesktopModeControlPeek(true);
  scheduleDesktopModeControlPeekHide(1800);

  var body = document.body;
  if (body) body.classList.add('desktop-wallpaper-hud-prime');

  // Full desktop mode is the complete Mineradio workspace. Do not inherit the
  // ordinary stage's immersive chrome suppression, which otherwise leaves only
  // the desktop-mode hotspot visible after the native attach finishes.
  if (typeof root.immersiveMode !== 'undefined' && root.immersiveMode
    && typeof root.setImmersiveMode === 'function') {
    root.setImmersiveMode(false);
  }

  var homeActive = !!(body && body.classList.contains('empty-home-active'));
  if (homeActive) {
    if (typeof root.updateControlsChromeState === 'function') root.updateControlsChromeState();
  } else {
    // A Home transition can leave this lock behind while Home itself is no
    // longer visible. Clear only that stale combination; a real Home page keeps
    // its existing player-console policy.
    if (body && body.classList.contains('home-controls-locked')) {
      if (typeof root.setHomeControlsLocked === 'function') root.setHomeControlsLocked(false);
      else body.classList.remove('home-controls-locked');
    }
    if (typeof root.controlsHideTimer !== 'undefined' && root.controlsHideTimer) {
      clearTimeout(root.controlsHideTimer);
      root.controlsHideTimer = null;
    }
    if (typeof root.holdBottomControlsVisible === 'function') {
      root.holdBottomControlsVisible(4200);
    } else if (typeof root.revealBottomControls === 'function') {
      root.revealBottomControls(4200);
    } else {
      var bar = document.getElementById('bottom-bar');
      if (bar) {
        bar.classList.add('visible');
        bar.classList.remove('soft-hidden');
      }
      if (typeof root.updateControlsChromeState === 'function') root.updateControlsChromeState();
    }
  }

  // The HWND is briefly hidden/reparented below Explorer while this status is
  // applied. Commit the target HUD frame without relying on an opacity
  // transition that Chromium may leave at its transparent first sample.
  var activeSurface = document.getElementById(homeActive ? 'empty-home' : 'bottom-bar');
  if (activeSurface) {
    void activeSurface.offsetWidth;
    try { window.getComputedStyle(activeSurface).opacity; } catch (_) { }
  }
  if (S.desktopWallpaperHudPrimeTimer) clearTimeout(S.desktopWallpaperHudPrimeTimer);
  S.desktopWallpaperHudPrimeTimer = setTimeout(function () {
    S.desktopWallpaperHudPrimeTimer = 0;
    if (document.body) document.body.classList.remove('desktop-wallpaper-hud-prime');
  }, 900);
  return true;
}

export function applyDesktopWallpaperRuntimeStatus(payload) {
  var status = desktopWallpaperStatusPayload(payload);
  var generation = Number(status.generation);
  if (isFinite(generation) && generation < S.desktopWallpaperStatusGeneration) return S.desktopWallpaperRuntimeState;
  if (isFinite(generation)) S.desktopWallpaperStatusGeneration = generation;
  S.desktopWallpaperRuntimeState = Object.assign({}, S.desktopWallpaperRuntimeState, status);
  // 桌面「刷新」触发的重绑会连发几条中间状态（queued / recovering-icon-layer）。这些状态只
  // 说明图标层正在重挂，界面本身没变；逐条重跑安全区、类名和 UI 浮现会让歌词行在下一行闪一下。
  // A desktop refresh emits several transient statuses while the icon layer rebinds. Nothing about
  // the layout changed, so re-running the safe area, body classes and reveal logic on each one
  // makes the lyric line flicker; keep the previous layout until the final status arrives.
  var transientHostRecovery = String(status.phase || '') === 'recovering-icon-layer';
  if (transientHostRecovery) return S.desktopWallpaperRuntimeState;
  var nextEnabled = status.enabled === true || status.active === true
    ? true
    : (status.attaching === true ? !!root.fx.wallpaperMode : false);
  if (root.fx.wallpaperMode !== nextEnabled) {
    root.fx.wallpaperMode = nextEnabled;
    root.updateFxInputs();
  }
  if (S.desktopWindowState && typeof S.desktopWindowState === 'object') {
    S.desktopWindowState.isDesktopEmbedded = nextEnabled;
    S.desktopWindowState.isDesktopInteractive = nextEnabled && status.interactive === true;
  }
  syncDesktopWallpaperBodyClasses(S.desktopWallpaperRuntimeState, nextEnabled, status.interactive === true);
  applyDesktopWallpaperSafeArea(S.desktopWallpaperRuntimeState, nextEnabled);
  revealDesktopWallpaperUiOnActivation(nextEnabled, status.interactive === true);
  if (!nextEnabled) {
    S.desktopIconVisibilityPending = false;
    S.desktopSoftwareLockPending = false;
  }
  updateDesktopModeControl(S.desktopWallpaperRuntimeState);
  applyDesktopIconRevealMask();
  updateDesktopWallpaperRuntimeControls(S.desktopWallpaperRuntimeState);
  scheduleDesktopIconShieldReport(!(nextEnabled && status.interactive === true));
  scheduleDesktopPointerRouteReport(null, true);
  return S.desktopWallpaperRuntimeState;
}

export function desktopWallpaperErrorLabel(error) {
  var code = String(error || 'WALLPAPER_FAILED');
  if (code.indexOf('WALLPAPER_PLATFORM_UNSUPPORTED') >= 0) return desktopOverlayFullscreenText('overlay_unsupported');
  if (code.indexOf('WALLPAPER_WORKERW_NOT_FOUND') >= 0) return desktopOverlayFullscreenText('overlay_no_workerw');
  if (code.indexOf('WALLPAPER_PROGMAN_NOT_FOUND') >= 0) return desktopOverlayFullscreenText('overlay_no_host');
  if (code.indexOf('WALLPAPER_NATIVE_ATTACH_ABORTED') >= 0 || code.indexOf('WALLPAPER_START_SUPERSEDED') >= 0) return desktopOverlayFullscreenText('overlay_start_cancelled');
  if (code.indexOf('FULL_DESKTOP_RECOVERY_TRAY_UNAVAILABLE') >= 0) return desktopOverlayFullscreenText('overlay_no_recovery_entry');
  if (code.indexOf('FULL_DESKTOP_WALLPAPER_ENGINE_SUSPEND_FAILED') >= 0
    || code.indexOf('FULL_DESKTOP_WALLPAPER_ENGINE_HELPER_EXIT_TIMEOUT') >= 0
    || code.indexOf('WALLPAPER_ENGINE_DESKTOP_TRANSITION_BUSY') >= 0
    || code.indexOf('WALLPAPER_DESKTOP_PREVIEW') >= 0
    || code.indexOf('WALLPAPER_ENGINE_SESSION_MISMATCH') >= 0) return desktopOverlayFullscreenText('overlay_we_switch_failed');
  if (code.indexOf('DESKTOP_MODE_DETACH') >= 0 || code.indexOf('FULL_DESKTOP_DETACH') >= 0) return desktopOverlayFullscreenText('overlay_main_restore_failed');
  return desktopOverlayFullscreenText('overlay_cannot_enter');
}

export function initDesktopWallpaperRuntimeBridge(api) {
  if (!api) return;
  if (typeof api.onWallpaperModeState === 'function' && !S.desktopWallpaperStatusUnsubscribe) {
    try {
      S.desktopWallpaperStatusUnsubscribe = api.onWallpaperModeState(applyDesktopWallpaperRuntimeStatus);
    } catch (_) {
      S.desktopWallpaperStatusUnsubscribe = null;
    }
  }
  if (typeof api.getWallpaperModeStatus === 'function') {
    Promise.resolve().then(function () {
      return api.getWallpaperModeStatus();
    }).then(applyDesktopWallpaperRuntimeStatus).catch(function () { });
  }
}

export function pushWallpaperState(force) {
  var api = getDesktopWindowApi();
  if (!api || typeof api.updateWallpaperMode !== 'function') return;
  if (!force) return;
  api.updateWallpaperMode(Object.assign(wallpaperPayload(), { reason: 'renderer-status-refresh' })).then(function (result) {
    if (result && result.status) applyDesktopWallpaperRuntimeStatus(result.status);
    if (result && result.ok === false) console.warn('wallpaper update failed:', result.error || 'WALLPAPER_UPDATE_FAILED');
  }).catch(function (e) { console.warn('wallpaper update failed:', e); });
}

export function applyWallpaperModeState(force) {
  var api = getDesktopWindowApi();
  if (!api) {
    root.fx.wallpaperMode = false;
    root.updateFxInputs();
    return Promise.resolve({ ok: false, enabled: false, error: 'WALLPAPER_DESKTOP_API_UNAVAILABLE' });
  }
  root.normalizeDevelopmentLockedFxState();
  var payload = wallpaperPayload();
  if (typeof api.setWallpaperMode !== 'function') return Promise.resolve({ ok: false, enabled: false, error: 'WALLPAPER_DESKTOP_API_UNAVAILABLE' });
  var operation = ++S.desktopWallpaperRendererOperation;
  if (payload.enabled) {
    S.desktopWallpaperRuntimeState = Object.assign({}, S.desktopWallpaperRuntimeState, { attaching: true, enabled: true, lastError: '' });
    updateDesktopWallpaperRuntimeControls(S.desktopWallpaperRuntimeState);
  }
  return Promise.resolve().then(function () {
    return api.setWallpaperMode(!!payload.enabled, payload);
  }).then(function (result) {
    result = result && typeof result === 'object' ? result : { ok: false, enabled: false, error: 'WALLPAPER_RESULT_INVALID' };
    if (operation !== S.desktopWallpaperRendererOperation) return Object.assign({}, result, { rendererStale: true });
    if (result.status) applyDesktopWallpaperRuntimeStatus(result.status);
    else {
      root.fx.wallpaperMode = result.ok === true && result.enabled === true;
      root.updateFxInputs();
    }
    if (result.ok !== true) {
      var failedStatus = result.status && typeof result.status === 'object' ? result.status : {};
      root.fx.wallpaperMode = result.enabled === true || failedStatus.enabled === true || failedStatus.active === true;
      root.updateFxInputs();
    }
    if (payload.enabled) {
      if (result.ok === true && root.fx.desktopWallpaperBackdrop !== false) suspendWallpaperEngineLayerForDesktopBackdrop();
      maybeShowDesktopBackdropHint(result);
      // 进入失败时主进程已经解除挂起；不在桌面模式了，按当前窗口尺寸把应用内 WE 拉回来。
      // On a failed entry the main process has cleared its suspend latch; resume the in-app WE.
      if (result.ok !== true && root.fx.wallpaperMode !== true) setTimeout(resumeWallpaperEngineAfterDesktopMode, 420);
    } else if (result.ok === true) {
      // 退出桌面模式后把应用内 WE 会话按当前窗口尺寸重新拉起来。
      // After leaving desktop mode, restart the in-app WE scene at the current window size.
      setTimeout(resumeWallpaperEngineAfterDesktopMode, 420);
    }
    return result;
  }).catch(function (error) {
    if (operation !== S.desktopWallpaperRendererOperation) return { ok: false, enabled: false, rendererStale: true, error: String(error && error.message || error) };
    root.fx.wallpaperMode = false;
    S.desktopWallpaperRuntimeState = Object.assign({}, S.desktopWallpaperRuntimeState, { active: false, enabled: false, attaching: false, lastError: String(error && error.message || error) });
    root.updateFxInputs();
    updateDesktopWallpaperRuntimeControls(S.desktopWallpaperRuntimeState);
    return { ok: false, enabled: false, error: S.desktopWallpaperRuntimeState.lastError };
  });
}
