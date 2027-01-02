// 桌面模式控制面板的入口绑定（把手 / 面板 / 图标切换 / 软件锁 / 退出按钮）与键盘可达性。
// 所有 DOM 监听都挂在 AbortController 的 signal 上：重复 init 先 abort 旧控制器，返回 { dispose }。

import { S, desktopOverlayFullscreenText, getDesktopWindowApi } from './state.js';
import { desktopIconShieldModeState, desktopIconsAreVisible, scheduleDesktopIconShieldReport } from './icon-shield.js';
import { cancelDesktopModeControlHide, cancelDesktopModeControlOpen, cancelDesktopModeControlPeekHide, consumeDesktopModeControlEvent, scheduleDesktopModeControlHide, scheduleDesktopModeControlOpen, scheduleDesktopModeControlPeekHide, setDesktopModeControlPeek, setDesktopModeControlsOpen, syncDesktopDockPosition, updateDesktopModeControl } from './dock.js';
import { flushDesktopPointerRouteReport, reportDesktopControllerZone, scheduleDesktopPointerRouteReport } from './pointer-idle.js';
import { applyDesktopWallpaperRuntimeStatus, applyWallpaperModeState } from './wallpaper-sync.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function setDesktopIconsVisibility(desired, event) {
  consumeDesktopModeControlEvent(event);
  var api = getDesktopWindowApi();
  var mode = desktopIconShieldModeState();
  if (!api || typeof api.setDesktopIconsVisible !== 'function' || !mode.active) {
    if (typeof root.showToast === 'function') root.showToast(desktopOverlayFullscreenText('overlay_icons_unavailable'));
    return Promise.resolve({ ok: false, error: 'DESKTOP_ICON_VISIBILITY_INACTIVE' });
  }
  if (S.desktopIconVisibilityPending) return Promise.resolve({ ok: false, error: 'DESKTOP_ICON_VISIBILITY_BUSY' });
  desired = desired !== false;
  var operation = ++S.desktopIconVisibilityOperation;
  S.desktopIconVisibilityPending = true;
  updateDesktopModeControl(S.desktopWallpaperRuntimeState);
  return Promise.resolve(api.setDesktopIconsVisible(desired)).then(function (result) {
    if (operation !== S.desktopIconVisibilityOperation) return result;
    result = result && typeof result === 'object' ? result : { ok: false, error: 'DESKTOP_ICON_VISIBILITY_RESULT_INVALID' };
    if (result.status) {
      applyDesktopWallpaperRuntimeStatus(result.status);
    } else if (result.ok === true) {
      S.desktopWallpaperRuntimeState.desktopIconsVisible = desired;
      updateDesktopModeControl(S.desktopWallpaperRuntimeState);
    }
    if (typeof root.showToast === 'function') {
      root.showToast(result.ok === true
        ? (desired ? desktopOverlayFullscreenText('overlay_icons_shown') : desktopOverlayFullscreenText('overlay_icons_hidden'))
        : (desired ? desktopOverlayFullscreenText('overlay_icons_show_failed') : desktopOverlayFullscreenText('overlay_icons_hide_failed')));
    }
    return result;
  }).catch(function (error) {
    if (operation !== S.desktopIconVisibilityOperation) return { ok: false, error: String(error && error.message || error) };
    if (typeof root.showToast === 'function') root.showToast(desired ? desktopOverlayFullscreenText('overlay_icons_show_failed') : desktopOverlayFullscreenText('overlay_icons_hide_failed'));
    return { ok: false, error: String(error && error.message || error) };
  }).then(function (result) {
    if (operation === S.desktopIconVisibilityOperation) {
      S.desktopIconVisibilityPending = false;
      updateDesktopModeControl(S.desktopWallpaperRuntimeState);
      scheduleDesktopIconShieldReport(false);
    }
    return result;
  });
}

export function toggleDesktopIconsVisibility(event) {
  return setDesktopIconsVisibility(!desktopIconsAreVisible(S.desktopWallpaperRuntimeState), event);
}

export function requestDesktopKeyboardFocus(reason) {
  var api = getDesktopWindowApi();
  var mode = desktopIconShieldModeState();
  if (!api || typeof api.requestDesktopKeyboardFocus !== 'function'
    || !mode.active
    || S.desktopWallpaperRuntimeState.softwareInteractionLocked === true) return false;
  try {
    Promise.resolve(api.requestDesktopKeyboardFocus(reason || 'renderer-pointerdown')).catch(function () {});
    return true;
  } catch (_) {
    return false;
  }
}

export function setDesktopSoftwareInteractionLocked(desired, event) {
  var restoreKeyboardFocus = desired !== true && !!(event && event.isTrusted);
  consumeDesktopModeControlEvent(event);
  var api = getDesktopWindowApi();
  var mode = desktopIconShieldModeState();
  if (!api || typeof api.setDesktopSoftwareLocked !== 'function' || !mode.active) {
    if (typeof root.showToast === 'function') root.showToast(desktopOverlayFullscreenText('overlay_lock_unavailable'));
    return Promise.resolve({ ok: false, error: 'DESKTOP_SOFTWARE_LOCK_INACTIVE' });
  }
  if (S.desktopSoftwareLockPending) return Promise.resolve({ ok: false, error: 'DESKTOP_SOFTWARE_LOCK_BUSY' });
  desired = desired === true;
  var operation = ++S.desktopSoftwareLockOperation;
  S.desktopSoftwareLockPending = true;
  updateDesktopModeControl(S.desktopWallpaperRuntimeState);
  return Promise.resolve(api.setDesktopSoftwareLocked(desired)).then(function (result) {
    if (operation !== S.desktopSoftwareLockOperation) return result;
    result = result && typeof result === 'object' ? result : { ok: false, error: 'DESKTOP_SOFTWARE_LOCK_RESULT_INVALID' };
    if (result.status) {
      applyDesktopWallpaperRuntimeStatus(result.status);
    } else if (result.ok === true) {
      S.desktopWallpaperRuntimeState.softwareInteractionLocked = desired;
      updateDesktopModeControl(S.desktopWallpaperRuntimeState);
    }
    if (typeof root.showToast === 'function') {
      root.showToast(result.ok === true
        ? (desired ? desktopOverlayFullscreenText('overlay_controls_locked') : desktopOverlayFullscreenText('overlay_controls_restored'))
        : (desired ? desktopOverlayFullscreenText('overlay_lock_failed') : desktopOverlayFullscreenText('overlay_unlock_failed')));
    }
    if (result.ok === true && restoreKeyboardFocus) {
      requestDesktopKeyboardFocus('software-unlocked');
    }
    return result;
  }).catch(function (error) {
    if (operation !== S.desktopSoftwareLockOperation) return { ok: false, error: String(error && error.message || error) };
    if (typeof root.showToast === 'function') root.showToast(desired ? desktopOverlayFullscreenText('overlay_lock_failed') : desktopOverlayFullscreenText('overlay_unlock_failed'));
    return { ok: false, error: String(error && error.message || error) };
  }).then(function (result) {
    if (operation === S.desktopSoftwareLockOperation) {
      S.desktopSoftwareLockPending = false;
      updateDesktopModeControl(S.desktopWallpaperRuntimeState);
      scheduleDesktopPointerRouteReport(null, true);
    }
    return result;
  });
}

export function toggleDesktopSoftwareInteractionLocked(event) {
  return setDesktopSoftwareInteractionLocked(!(S.desktopWallpaperRuntimeState
    && S.desktopWallpaperRuntimeState.softwareInteractionLocked === true), event);
}

// 控制器生命周期：一个 AbortController 管住全部 DOM 监听；重复 init 先收掉上一轮，
// dispose 时 abort + 退订 api 回调 + 清掉挂起中的计时器。
let modeControlsController = null;
let modeControlsUnsubscribes = [];

export function initDesktopModeControls(api) {
  disposeDesktopModeControls();
  var dock = document.getElementById('desktop-mode-control-dock');
  var handle = document.getElementById('desktop-mode-control-handle');
  var panel = document.getElementById('desktop-mode-control-panel');
  var softwareLockButton = document.getElementById('desktop-software-lock-toggle');
  var iconsButton = document.getElementById('desktop-icons-visible-toggle');
  if (!dock || !handle || !panel) return null;
  modeControlsController = new AbortController();
  var signal = modeControlsController.signal;
  setDesktopModeControlsOpen(false);
  handle.addEventListener('click', function (event) {
    consumeDesktopModeControlEvent(event);
    var nextOpen = !S.desktopModeControlDockState.open;
    // 点关闭后鼠标通常还停在把手上，此时禁止悬停立即重开，等指针离开再恢复。
    // Clicking to close usually leaves the pointer on the handle; block hover-reopen until it leaves.
    S.desktopModeControlDockState.hoverReopenBlocked = !nextOpen;
    setDesktopModeControlsOpen(nextOpen);
  }, { signal });
  handle.addEventListener('keydown', function (event) {
    if (event.key === 'ArrowDown') {
      consumeDesktopModeControlEvent(event);
      setDesktopModeControlsOpen(true);
      if (softwareLockButton) softwareLockButton.focus();
      else if (iconsButton) iconsButton.focus();
    }
  }, { signal });
  dock.addEventListener('mouseenter', function () {
    setDesktopModeControlPeek(true);
    cancelDesktopModeControlHide();
    cancelDesktopModeControlPeekHide();
  }, { signal });
  dock.addEventListener('mouseleave', function () {
    scheduleDesktopModeControlHide(260);
    scheduleDesktopModeControlPeekHide(420);
  }, { signal });
  // 鼠标离开窗口（去点别的应用或桌面）时 mousemove 不再到达渲染进程，
  // document 的 mouseleave 是最后可靠的离开信号；短延迟后收起，别让面板一直挡着。
  // When the pointer leaves the window entirely no further mousemove arrives, so the
  // document-level leave event is the reliable "gone" signal.
  document.addEventListener('mouseleave', function () {
    if (!S.desktopModeControlDockState.open && !S.desktopModeControlDockState.peek) return;
    if (dock.contains(document.activeElement)) return;
    scheduleDesktopModeControlHide(160);
    scheduleDesktopModeControlPeekHide(260);
  }, { signal });
  document.addEventListener('mouseenter', function () {
    if (!S.desktopModeControlDockState.open && !S.desktopModeControlDockState.peek) return;
    cancelDesktopModeControlHide();
    cancelDesktopModeControlPeekHide();
  }, { signal });
  dock.addEventListener('focusin', function () {
    setDesktopModeControlPeek(true);
    cancelDesktopModeControlHide();
    cancelDesktopModeControlPeekHide();
  }, { signal });
  dock.addEventListener('focusout', function () {
    scheduleDesktopModeControlHide(260);
    scheduleDesktopModeControlPeekHide(380);
  }, { signal });
  dock.addEventListener('keydown', function (event) {
    if (event.key !== 'Escape') return;
    consumeDesktopModeControlEvent(event);
    setDesktopModeControlsOpen(false);
    handle.focus();
  }, { signal });
  if (softwareLockButton) softwareLockButton.addEventListener('click', toggleDesktopSoftwareInteractionLocked, { signal });
  if (iconsButton) iconsButton.addEventListener('click', toggleDesktopIconsVisibility, { signal });
  // 退出按钮：Electron 靠 main 进程的全局 Esc 快捷键退出，Tauri 侧没有注册这个
  // 快捷键（status.escapeShortcutRegistered 一直是 false），所以改成面板里显式退出。
  var exitDesktopButton = document.getElementById('desktop-mode-exit-btn');
  if (exitDesktopButton) {
    exitDesktopButton.addEventListener('click', function (event) {
      if (event) {
        event.preventDefault();
        event.stopPropagation();
      }
      setDesktopModeControlsOpen(false);
      if (typeof root.toggleFx === 'function' && root.fx && root.fx.wallpaperMode === true) {
        root.toggleFx('wallpaperMode');
        return;
      }
      if (typeof applyWallpaperModeState === 'function') applyWallpaperModeState(true);
    }, { signal });
  }
  document.addEventListener('pointerdown', function (event) {
    if (event && event.isTrusted) requestDesktopKeyboardFocus('pointerdown');
    if (!S.desktopModeControlDockState.open || dock.contains(event.target)) return;
    var focused = document.activeElement;
    if (focused && panel.contains(focused) && typeof focused.blur === 'function') focused.blur();
    setDesktopModeControlsOpen(false);
  }, { capture: true, signal });
  document.addEventListener('mousemove', function (event) {
    scheduleDesktopPointerRouteReport(event, false);
  }, { passive: true, signal });
  // 锁定期间渲染进程收不到任何鼠标事件，悬停/移开的判定改由主进程轮询真实光标后推送。
  // While locked the renderer receives no mouse events at all, so hover/leave is reported by the
  // main process after polling the real cursor.
  if (typeof api.onDesktopControllerHover === 'function') {
    var offHover = api.onDesktopControllerHover(function (over) {
      if (signal.aborted) return;
      if (over) {
        setDesktopModeControlPeek(true);
        cancelDesktopModeControlHide();
        cancelDesktopModeControlPeekHide();
        scheduleDesktopModeControlOpen(40, true);
        return;
      }
      cancelDesktopModeControlOpen();
      // 转发坐标仍认为指针在控制器上时，不要因为轮询的矩形偏差把面板收掉。
      // Do not close on a poll miss while forwarded coordinates still say the pointer is on the
      // controller.
      if (S.desktopPointerRouteReporter.overControls) return;
      setDesktopModeControlsOpen(false);
    });
    if (typeof offHover === 'function') modeControlsUnsubscribes.push(offHover);
  }
  window.addEventListener('resize', reportDesktopControllerZone, { signal });
  window.addEventListener('resize', function () {
    if (document.body.classList.contains('desktop-wallpaper-mode')) syncDesktopDockPosition(true);
  }, { signal });
  window.addEventListener('blur', function () {
    setDesktopModeControlsOpen(false);
    scheduleDesktopModeControlPeekHide(360);
  }, { signal });
  window.addEventListener('pagehide', function () {
    cancelDesktopModeControlHide();
    cancelDesktopModeControlPeekHide();
    S.desktopPointerRouteReporter.hasPointer = false;
    S.desktopPointerRouteReporter.overControls = false;
    flushDesktopPointerRouteReport(true);
  }, { once: true, signal });
  updateDesktopModeControl(S.desktopWallpaperRuntimeState);
  setDesktopModeControlPeek(false);
  scheduleDesktopPointerRouteReport(null, true);
  return { dispose: disposeDesktopModeControls };
}

// 停掉控制器这一轮的全部监听 / 订阅 / 挂起计时器（幂等，可重复调用）。
export function disposeDesktopModeControls() {
  if (modeControlsController) { modeControlsController.abort(); modeControlsController = null; }
  for (var i = 0; i < modeControlsUnsubscribes.length; i++) {
    try { modeControlsUnsubscribes[i](); } catch (_) { }
  }
  modeControlsUnsubscribes = [];
  cancelDesktopModeControlHide();
  cancelDesktopModeControlPeekHide();
  cancelDesktopModeControlOpen();
  if (S.desktopPointerRouteReporter.timer) {
    clearTimeout(S.desktopPointerRouteReporter.timer);
    S.desktopPointerRouteReporter.timer = 0;
  }
}
