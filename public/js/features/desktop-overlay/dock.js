// 桌面模式控制把手（dock）的展开 / 悬停预览状态机，以及把手与设置面板的文案与可用性同步。
// 所有计时器状态都在 S.desktopModeControlDockState 里，展开与否由 setDesktopModeControlsOpen 落 DOM。

import { S, desktopOverlayFullscreenText, getDesktopWindowApi } from './state.js';
import { desktopIconShieldModeState, desktopIconsAreVisible, scheduleDesktopIconShieldReport, syncDesktopSoftwareLockPointerShield } from './icon-shield.js';
import { desktopControlPointState, reportDesktopControllerZone, scheduleDesktopPointerRouteReport, syncDesktopControllerZoneTicker } from './pointer-idle.js';

// 桌面控制器固定在窗口右上角（见 CSS #desktop-mode-control-dock）；
// 不再跟随 home 按钮，避免账号胶囊、Home 与控制器三者互相挤位。
// The desktop controller is pinned to the window's top-right corner in CSS; it no longer
// follows the home button, so a wide account capsule cannot push it around.
export function syncDesktopDockPosition(active) {
  var dock = document.getElementById('desktop-mode-control-dock');
  if (!dock) return;
  if (active) {
    dock.style.left = 'auto';
    dock.style.top = '';
  } else {
    dock.style.left = '';
    dock.style.top = '';
  }
}

export function updateDesktopModeControl(status) {
  status = status || S.desktopWallpaperRuntimeState || {};
  var api = getDesktopWindowApi();
  var active = desktopIconShieldModeState().active;
  var softwareLocked = status.softwareInteractionLocked === true;
  var softwareLockButton = document.getElementById('desktop-software-lock-toggle');
  var softwareLockState = document.getElementById('desktop-software-lock-state');
  var iconsVisible = desktopIconsAreVisible(status);
  var iconsButton = document.getElementById('desktop-icons-visible-toggle');
  var iconsState = document.getElementById('desktop-icons-visible-state');
  if (softwareLockButton) {
    var softwareLockSupported = !!(api && typeof api.setDesktopSoftwareLocked === 'function');
    softwareLockButton.setAttribute('aria-checked', softwareLocked ? 'true' : 'false');
    softwareLockButton.setAttribute('aria-busy', S.desktopSoftwareLockPending ? 'true' : 'false');
    softwareLockButton.disabled = S.desktopSoftwareLockPending || !active || !softwareLockSupported;
    softwareLockButton.title = softwareLocked ? desktopOverlayFullscreenText('overlay_restore_controls') : desktopOverlayFullscreenText('overlay_give_desktop');
  }
  if (softwareLockState) softwareLockState.textContent = softwareLocked ? desktopOverlayFullscreenText('overlay_locked_unlock_here') : desktopOverlayFullscreenText('overlay_controls_normal');
  if (document.body) document.body.classList.toggle('desktop-software-locked', active && softwareLocked);
  syncDesktopDockPosition(active);
  syncDesktopSoftwareLockPointerShield(active && softwareLocked);
  syncDesktopControllerZoneTicker(active && softwareLocked);
  // 锁定软件操作后，这块把手就是唯一的解锁入口：它不能被自动隐藏带走，否则用户
  // 既看不到也点不到同一个开关。锁定期间强制保持可见，解锁后再交还给自动隐藏。
  // While the software is locked this handle is the only way back, so it must survive the
  // auto-hide: keep it visible until the lock is released.
  if (active && softwareLocked) {
    setDesktopModeControlPeek(true);
    cancelDesktopModeControlHide();
    cancelDesktopModeControlPeekHide();
  }
  if (iconsButton) {
    var iconsSupported = !!(api && typeof api.setDesktopIconsVisible === 'function');
    iconsButton.setAttribute('aria-checked', iconsVisible ? 'true' : 'false');
    iconsButton.setAttribute('aria-busy', S.desktopIconVisibilityPending ? 'true' : 'false');
    iconsButton.disabled = S.desktopIconVisibilityPending || !active || !iconsSupported;
    iconsButton.title = iconsVisible ? desktopOverlayFullscreenText('overlay_hide_icons') : desktopOverlayFullscreenText('overlay_show_icons');
  }
  if (iconsState) iconsState.textContent = iconsVisible ? desktopOverlayFullscreenText('overlay_icons_shown_short') : desktopOverlayFullscreenText('overlay_icons_hidden_short');
  // 控制器区域的屏幕矩形随锁定/展开/图标层状态变化，随时同步给主进程的光标轮询。
  // The controller's screen rect changes with the lock, the panel and the icon layer; keep the
  // main-process cursor poll fed.
  reportDesktopControllerZone();
}

export function consumeDesktopModeControlEvent(event) {
  if (!event) return;
  if (typeof event.preventDefault === 'function') event.preventDefault();
  if (typeof event.stopPropagation === 'function') event.stopPropagation();
}

export function cancelDesktopModeControlHide() {
  if (!S.desktopModeControlDockState.hideTimer) return;
  clearTimeout(S.desktopModeControlDockState.hideTimer);
  S.desktopModeControlDockState.hideTimer = 0;
}

export function cancelDesktopModeControlPeekHide() {
  if (!S.desktopModeControlDockState.peekTimer) return;
  clearTimeout(S.desktopModeControlDockState.peekTimer);
  S.desktopModeControlDockState.peekTimer = 0;
}

export function cancelDesktopModeControlOpen() {
  if (!S.desktopModeControlDockState.openTimer) return;
  clearTimeout(S.desktopModeControlDockState.openTimer);
  S.desktopModeControlDockState.openTimer = 0;
}

// 鼠标停在把手上片刻即展开控制面板，移开就收起来；面板里两个开关（锁定/图标）随之可点。
// Hovering the handle for a moment expands the control panel, leaving collapses it; the two
// switches inside (software lock / desktop icons) are then clickable.
export function scheduleDesktopModeControlOpen(delay, force) {
  cancelDesktopModeControlOpen();
  if (S.desktopModeControlDockState.open || S.desktopModeControlDockState.hoverReopenBlocked) return;
  S.desktopModeControlDockState.openTimer = setTimeout(function () {
    S.desktopModeControlDockState.openTimer = 0;
    if (S.desktopModeControlDockState.open || S.desktopModeControlDockState.hoverReopenBlocked) return;
    // 主进程轮询出来的悬停不需要再用转发坐标复核（锁定期间渲染进程根本收不到 mousemove）。
    // Hover reported by the main-process cursor poll cannot be re-checked against forwarded
    // coordinates: while locked the renderer receives no mousemove at all.
    if (force !== true) {
      if (!S.desktopPointerRouteReporter.hasPointer) return;
      var pointState = desktopControlPointState(S.desktopPointerRouteReporter.x, S.desktopPointerRouteReporter.y);
      if (!pointState.overHotspot && !pointState.overPanel && !pointState.overDock) return;
    }
    setDesktopModeControlsOpen(true);
  }, Math.max(60, Number(delay) || 160));
}

export function setDesktopModeControlPeek(peek) {
  peek = peek === true && desktopIconShieldModeState().active;
  if (peek) cancelDesktopModeControlPeekHide();
  if (S.desktopModeControlDockState.peek === peek) return;
  S.desktopModeControlDockState.peek = peek;
  if (document.body) document.body.classList.toggle('desktop-mode-control-peek', peek);
  scheduleDesktopIconShieldReport(false);
  reportDesktopControllerZone();
}

export function scheduleDesktopModeControlPeekHide(delay) {
  // 锁定软件操作时把手是唯一解锁入口，永远不自动隐藏。
  // While the software is locked this handle is the only way back, so it never hides itself.
  if (S.desktopWallpaperRuntimeState && S.desktopWallpaperRuntimeState.softwareInteractionLocked === true) {
    setDesktopModeControlPeek(true);
    return;
  }
  cancelDesktopModeControlPeekHide();
  S.desktopModeControlDockState.peekTimer = setTimeout(function () {
    S.desktopModeControlDockState.peekTimer = 0;
    var dock = document.getElementById('desktop-mode-control-dock');
    if (S.desktopModeControlDockState.open
      || (dock && (dock.matches(':hover') || dock.contains(document.activeElement)))) return;
    setDesktopModeControlPeek(false);
  }, Math.max(140, Number(delay) || 320));
}

export function setDesktopModeControlsOpen(open) {
  open = open === true && desktopIconShieldModeState().active;
  cancelDesktopModeControlHide();
  cancelDesktopModeControlOpen();
  if (open) setDesktopModeControlPeek(true);
  if (S.desktopModeControlDockState.open === open) return;
  S.desktopModeControlDockState.open = open;
  var dock = document.getElementById('desktop-mode-control-dock');
  var handle = document.getElementById('desktop-mode-control-handle');
  var panel = document.getElementById('desktop-mode-control-panel');
  if (dock) dock.classList.toggle('is-open', open);
  if (handle) handle.setAttribute('aria-expanded', open ? 'true' : 'false');
  if (panel) {
    panel.setAttribute('aria-hidden', open ? 'false' : 'true');
    if (open) panel.removeAttribute('inert');
    else panel.setAttribute('inert', '');
    panel.querySelectorAll('button').forEach(function (button) {
      button.tabIndex = open ? 0 : -1;
    });
  }
  document.body.classList.toggle('desktop-mode-controls-open', open);
  if (!open) scheduleDesktopModeControlPeekHide(260);
  scheduleDesktopIconShieldReport(false);
  // 锁定期间不能拿上一帧的坐标去重算路由（否则面板刚由悬停展开就被判成「鼠标已离开」）。
  // While locked, stale coordinates must not re-run the route right after hover opened the panel.
  if (!(S.desktopWallpaperRuntimeState && S.desktopWallpaperRuntimeState.softwareInteractionLocked === true)) {
    scheduleDesktopPointerRouteReport(null, true);
  }
  reportDesktopControllerZone();
}

export function scheduleDesktopModeControlHide(delay) {
  cancelDesktopModeControlHide();
  S.desktopModeControlDockState.hideTimer = setTimeout(function () {
    S.desktopModeControlDockState.hideTimer = 0;
    var dock = document.getElementById('desktop-mode-control-dock');
    if (dock && (dock.matches(':hover') || dock.contains(document.activeElement))) return;
    setDesktopModeControlsOpen(false);
  }, Math.max(100, Number(delay) || 220));
}
