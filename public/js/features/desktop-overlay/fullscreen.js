// 悬浮窗窗口外壳：最小化/还原过渡、圆角裁剪重算、全屏切换，以及窗口状态上报的应用。

import { S, desktopOverlayFullscreenText } from './state.js';
import { initDesktopIconShieldReporter, scheduleDesktopIconShieldReport } from './icon-shield.js';
import { updateDesktopModeControl } from './dock.js';
import { scheduleDesktopPointerRouteReport } from './pointer-idle.js';
import { initDesktopModeControls } from './mode-controls.js';
import { pushDesktopLyricsState } from './lyrics-sync.js';
import { applyDesktopWallpaperSafeArea, initDesktopWallpaperRuntimeBridge, syncDesktopWallpaperBodyClasses } from './wallpaper-sync.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function desktopWindowReducedMotion() {
  return !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
}

export function clearDesktopWindowTransitionClasses() {
  document.body.classList.remove('desktop-window-minimizing');
  document.body.classList.remove('desktop-window-restoring');
}

export function animateDesktopWindowMinimize(api, activationEvent) {
  if (!api || typeof api.minimize !== 'function') return;
  // A minimize request must originate from a real activation of the visible
  // title-bar control. This keeps stale timers or synthetic DOM clicks from
  // unexpectedly putting the player in the taskbar during playback.
  if (!activationEvent || activationEvent.isTrusted !== true) return;
  if (desktopWindowReducedMotion()) {
    api.minimize();
    return;
  }
  clearTimeout(S.desktopWindowMinimizeTimer);
  clearTimeout(S.desktopWindowRestoreTimer);
  document.body.classList.remove('desktop-window-restoring');
  document.body.classList.add('desktop-window-minimizing');
  S.desktopWindowMinimizeTimer = setTimeout(function () {
    document.body.classList.remove('desktop-window-minimizing');
    api.minimize();
  }, 150);
}

export function animateDesktopWindowRestore() {
  if (desktopWindowReducedMotion()) {
    clearDesktopWindowTransitionClasses();
    return;
  }
  clearTimeout(S.desktopWindowMinimizeTimer);
  clearTimeout(S.desktopWindowRestoreTimer);
  document.body.classList.remove('desktop-window-minimizing');
  document.body.classList.add('desktop-window-restoring');
  S.desktopWindowRestoreTimer = setTimeout(function () {
    document.body.classList.remove('desktop-window-restoring');
  }, 280);
}

// 窗口是全透明、无边框的，圆角靠 #desktop-window-shell 的 border-radius + clip-path 画出来，
// 这一整块又是一个独立的 GPU 合成层。全屏 ↔ 窗口化时窗口尺寸在一两帧里从整屏跳到小窗，
// 合成器有时不会按新尺寸重建裁剪掩码，圆角仍按旧的直角矩形裁，看上去就是「圆角没了」，
// 要等下一次无关重绘（鼠标划过某个动画）才自己恢复。
// 这里在尺寸稳定后把裁剪微调 0.1px 再交还给样式表：值真的变了，掩码才会重建。
// The window is transparent and frameless, so the rounded corners are painted by
// #desktop-window-shell's border-radius/clip-path on a dedicated GPU layer. When the bounds jump
// between fullscreen and windowed, the compositor sometimes keeps the previous rectangular mask
// and the corners render square until some unrelated repaint. Nudging the clip by 0.1px and
// handing it back forces the mask to be rebuilt.
export function refreshDesktopWindowCornerClip() {
  var shell = document.getElementById('desktop-window-shell');
  if (!shell) return;
  // 半径现在是用户可调的（--desktop-shell-radius，issue #6），不能写死 34：微调值从当前半径
  // 推出来，差 0.1px 就够让合成器重建裁剪掩码了。
  // The radius is user-adjustable now (issue #6), so the nudge derives from the live value;
  // 0.1px is enough to force a new clip mask.
  var radius = 34;
  try {
    var raw = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--desktop-shell-radius'));
    if (isFinite(raw) && raw >= 0) radius = raw;
  } catch (_error) { }
  // radius=0（直角）时不能用 0-0.1 得到 0，否则和原值相同、触发不了重建；改往大偏 0.1。
  var nudgedRadius = radius > 0 ? Math.max(0, radius - 0.1) : 0.1;
  var nudged = 'inset(0 round ' + nudgedRadius + 'px)';
  shell.style.clipPath = nudged;
  if ('webkitClipPath' in shell.style) shell.style.webkitClipPath = nudged;
  // 读一次布局，让上面这次裁剪真的生效，否则两次写入会被合并成一次。
  void shell.offsetWidth;
  shell.style.removeProperty('clip-path');
  shell.style.removeProperty('-webkit-clip-path');
}

export function scheduleDesktopWindowCornerClipRefresh() {
  clearTimeout(S.desktopWindowCornerClipTimer);
  // 160 ms：主进程离开全屏后会等 50 ms 才把窗口 setBounds 回窗口尺寸，
  // 太早刷新还是在旧尺寸上算掩码。
  S.desktopWindowCornerClipTimer = setTimeout(function () {
    S.desktopWindowCornerClipTimer = 0;
    refreshDesktopWindowCornerClip();
  }, 160);
}

export function toggleFullscreen() {
  var api = window.desktopWindow;
  if (api && api.isDesktop && typeof api.toggleFullscreen === 'function') {
    if (document.fullscreenElement && document.exitFullscreen) {
      document.exitFullscreen().catch(function () { });
      root.scheduleMainRendererViewportRefresh('document-fullscreen-exit');
      return;
    }
    api.toggleFullscreen();
    root.scheduleMainRendererViewportRefresh('desktop-fullscreen-toggle');
    return;
  }
  if (api && api.isDesktop && S.desktopFullscreenActive && !document.fullscreenElement && typeof api.exitFullscreenWindowed === 'function') {
    api.exitFullscreenWindowed();
    root.scheduleMainRendererViewportRefresh('desktop-fullscreen-exit');
    return;
  }
  if (!document.fullscreenElement) {
    document.documentElement.requestFullscreen().catch(function () {
      if (api && api.isDesktop && typeof api.toggleFullscreen === 'function') api.toggleFullscreen();
      else root.showToast(desktopOverlayFullscreenText('fullscreen_rejected', '全屏被浏览器拒绝'));
    });
  } else {
    document.exitFullscreen();
    root.scheduleMainRendererViewportRefresh('document-fullscreen-exit');
  }
}

// 窗口外壳生命周期：DOM 监听走 AbortController，api 回调注册（返回退订函数）收进本轮 disposers；
// dispose 之后不留任何监听，再次 init 会重新建立。
let windowShellController = null;

export function initDesktopWindowShell() {
  if (windowShellController) { windowShellController.abort(); windowShellController = null; }
  var api = window.desktopWindow;
  if (!api || !api.isDesktop) return null;
  windowShellController = new AbortController();
  var signal = windowShellController.signal;
  var disposers = [];

  document.documentElement.classList.add('desktop-shell-root');
  document.body.classList.add('desktop-shell');
  document.body.classList.remove('desktop-fullscreen');
  S.desktopFullscreenActive = false;
  root.syncCursorAutoHideMode();
  // 拖拽改尺寸、最大化、DPI 跳变都会给合成层一个新尺寸；停下之后再重算一次圆角裁剪。
  // Dragging, maximizing and DPI changes all hand the compositor a new size; re-apply the
  // corner clip once it settles.
  window.addEventListener('resize', scheduleDesktopWindowCornerClipRefresh, { passive: true, signal });

  var maxBtn = document.querySelector('[data-window-action="maximize"]');
  var maxIcon = maxBtn && maxBtn.querySelector('.icon-maximize');
  var restoreIcon = maxBtn && maxBtn.querySelector('.icon-restore');
  function applyState(state) {
    // 主进程会重复上报同一份窗口状态（例如桌面刷新后重新确认嵌入状态）。内容没变时不要再
    // 重跑安全区、类名和图标报告，否则歌词和界面会被无意义地重排一次。
    // The main process repeats the same window state (for example after a desktop refresh
    // re-confirms the embedding). Re-running the safe area, classes and icon report for an
    // unchanged state needlessly reflows the lyrics and UI.
    var stateKey = JSON.stringify(state || {});
    if (stateKey === applyState.lastKey) return;
    applyState.lastKey = stateKey;
    var wasHidden = !!S.desktopWindowState.isMinimized || S.desktopWindowState.isVisible === false;
    S.desktopWindowState = Object.assign(S.desktopWindowState, state || {});
    var isHidden = !!S.desktopWindowState.isMinimized || S.desktopWindowState.isVisible === false;
    if (wasHidden && !isHidden) animateDesktopWindowRestore();
    var isMaximized = !!S.desktopWindowState.isMaximized;
    var wasMaximized = document.body.classList.contains('desktop-maximized');
    var wasWallpaperMode = document.body.classList.contains('desktop-wallpaper-mode');
    var isFullScreen = !!S.desktopWindowState.isFullScreen || !!S.desktopWindowState.isNativeFullScreen || !!S.desktopWindowState.isHtmlFullScreen || !!S.desktopWindowState.isWindowFullScreen || !!document.fullscreenElement;
    var wasFullScreen = S.desktopFullscreenActive;
    S.desktopFullscreenActive = isFullScreen;
    // 圆角/全屏这类"偶发"问题需要时间线：只在状态真的变化时记一行，重复上报已被 lastKey 挡掉。
    // Only real transitions are logged; duplicate reports are filtered by lastKey above.
    if (typeof root.logEvent === 'function' && (isMaximized !== wasMaximized || isFullScreen !== wasFullScreen)) {
      root.logEvent('window', 'state', { fullscreen: isFullScreen, maximized: isMaximized, wallpaper: wasWallpaperMode });
    }
    document.body.classList.toggle('desktop-maximized', isMaximized);
    document.body.classList.toggle('desktop-fullscreen', isFullScreen);
    syncDesktopWallpaperBodyClasses(
      S.desktopWallpaperRuntimeState,
      S.desktopWindowState.isDesktopEmbedded === true,
      S.desktopWindowState.isDesktopInteractive === true
    );
    applyDesktopWallpaperSafeArea(S.desktopWallpaperRuntimeState, S.desktopWindowState.isDesktopEmbedded === true);
    scheduleDesktopIconShieldReport(!(S.desktopWindowState.isDesktopEmbedded === true && S.desktopWindowState.isDesktopInteractive === true));
    updateDesktopModeControl(S.desktopWallpaperRuntimeState);
    scheduleDesktopPointerRouteReport(null, true);
    root.desktopRuntimeState.fullscreen = isFullScreen;
    // 进/退全屏都要搬：全屏把标题栏那排工具按钮搬进 #fullscreen-tools-zone，退出搬回标题栏。
    // 每次状态变化都调（不只是 true→false 那一跳）：主进程状态可能重复上报，搬移是幂等的。
    // Move on both directions: into the fullscreen tool row on enter, back into the title bar on
    // exit. Called on every state report, not only on the transition — the move is idempotent.
    root.syncFullscreenToolsRow(isFullScreen);
    if (isFullScreen !== wasFullScreen) {
      root.scheduleMainRendererViewportRefresh('desktop-shell-state');
      if (!isFullScreen) {
        document.body.classList.remove('fullscreen-tools-peek');
        document.body.classList.remove('fullscreen-tools-guided');
        setTimeout(function () { root.clearPlayerControlFocusState('desktop-fullscreen-exit'); }, 80);
      }
    }
    root.syncCursorAutoHideMode();
    if (maxBtn) {
      maxBtn.title = isFullScreen ? desktopOverlayFullscreenText('btn_exit_fullscreen', '退出全屏') : desktopOverlayFullscreenText('btn_fullscreen', '全屏');
      maxBtn.setAttribute('aria-label', maxBtn.title);
    }
    if (maxIcon) maxIcon.style.display = isFullScreen ? 'none' : '';
    if (restoreIcon) restoreIcon.style.display = isFullScreen ? '' : 'none';
    // 圆角的几个开关（全屏 / 最大化 / 桌面壁纸模式）都走 CSS 类，而窗口尺寸的跳变发生在主进程
    // 那侧。类变了之后等尺寸落定，再把裁剪掩码重算一次，避免留下直角。
    // Every corner switch is a CSS class, but the bounds jump happens in the main process. Once
    // the classes change, re-apply the clip after the bounds settle so no square corner sticks.
    if (isFullScreen !== wasFullScreen
      || isMaximized !== wasMaximized
      || document.body.classList.contains('desktop-wallpaper-mode') !== wasWallpaperMode) {
      scheduleDesktopWindowCornerClipRefresh();
    }
  }

  document.querySelectorAll('[data-window-action]').forEach(function (btn) {
    btn.addEventListener('click', function (e) {
      e.preventDefault();
      e.stopPropagation();
      var action = btn.getAttribute('data-window-action');
      if (action === 'minimize') animateDesktopWindowMinimize(api, e);
      if (action === 'maximize') toggleFullscreen();
      if (action === 'close') {
        root.saveLastPlaybackSnapshot(true, 'window-close');
        api.close();
      }
    }, { signal });
  });

  if (typeof api.onDesktopLyricsLockState === 'function') {
    var offDesktopLyricsLock = api.onDesktopLyricsLockState(function (payload) {
      var locked = !payload || payload.locked !== false;
      if (root.fx.desktopLyricsClickThrough === locked) return;
      root.fx.desktopLyricsClickThrough = locked;
      root.updateFxInputs();
      root.saveLyricLayout({ user: true, reason: 'desktopLyricsClickThrough' });
      pushDesktopLyricsState(true);
      root.showToast(locked ? desktopOverlayFullscreenText('desktop_lyrics_locked', '桌面歌词已锁定') : desktopOverlayFullscreenText('desktop_lyrics_unlocked', '桌面歌词可移动'));
    });
    if (typeof offDesktopLyricsLock === 'function') disposers.push(offDesktopLyricsLock);
  }
  if (typeof api.onDesktopLyricsEnabledState === 'function') {
    var offDesktopLyricsEnabled = api.onDesktopLyricsEnabledState(function (payload) {
      var enabled = !!(payload && payload.enabled);
      if (root.fx.desktopLyrics === enabled) return;
      root.fx.desktopLyrics = enabled;
      root.updateFxInputs();
      root.saveLyricLayout({ user: true, reason: 'desktopLyrics' });
      root.showToast(enabled ? desktopOverlayFullscreenText('desktop_lyrics_on', '桌面歌词已开启') : desktopOverlayFullscreenText('desktop_lyrics_off', '桌面歌词已关闭'));
    });
    if (typeof offDesktopLyricsEnabled === 'function') disposers.push(offDesktopLyricsEnabled);
  }

  var modeControlsHandle = initDesktopModeControls(api);
  var iconShieldHandle = initDesktopIconShieldReporter(api);
  initDesktopWallpaperRuntimeBridge(api);
  var offStateChange = api.onStateChange(applyState);
  if (typeof offStateChange === 'function') disposers.push(offStateChange);
  if (typeof api.getState === 'function') {
    api.getState().then(applyState).catch(function () { applyState({}); });
  } else {
    applyState({});
  }
  document.addEventListener('fullscreenchange', function () {
    var wasDocumentFullscreen = S.documentFullscreenActive;
    S.documentFullscreenActive = !!document.fullscreenElement;
    S.desktopWindowState.isHtmlFullScreen = S.documentFullscreenActive;
    if (wasDocumentFullscreen && !S.documentFullscreenActive && typeof api.exitFullscreenWindowed === 'function') {
      api.exitFullscreenWindowed();
    }
    applyState({});
  }, { signal });
  return {
    dispose: function () {
      if (windowShellController) { windowShellController.abort(); windowShellController = null; }
      for (var i = 0; i < disposers.length; i++) {
        try { disposers[i](); } catch (_) { }
      }
      disposers.length = 0;
      if (modeControlsHandle && typeof modeControlsHandle.dispose === 'function') modeControlsHandle.dispose();
      if (iconShieldHandle && typeof iconShieldHandle.dispose === 'function') iconShieldHandle.dispose();
      if (typeof S.desktopWallpaperStatusUnsubscribe === 'function') {
        try { S.desktopWallpaperStatusUnsubscribe(); } catch (_) { }
      }
      S.desktopWallpaperStatusUnsubscribe = null;
      if (S.desktopWindowMinimizeTimer) { clearTimeout(S.desktopWindowMinimizeTimer); S.desktopWindowMinimizeTimer = 0; }
      if (S.desktopWindowRestoreTimer) { clearTimeout(S.desktopWindowRestoreTimer); S.desktopWindowRestoreTimer = 0; }
      if (S.desktopWindowCornerClipTimer) { clearTimeout(S.desktopWindowCornerClipTimer); S.desktopWindowCornerClipTimer = 0; }
      clearDesktopWindowTransitionClasses();
    }
  };
}
