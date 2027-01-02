// 指针路由与控制器区域上报：主进程 60ms 轮询真实光标，判断指针在不在我们的 UI 上
// （锁定时渲染进程收不到鼠标事件，只能靠这条通道）。

import { S, getDesktopWindowApi } from './state.js';
import { collectDesktopIconShieldRects, desktopIconShieldElementVisible, desktopIconShieldModeState } from './icon-shield.js';
import { cancelDesktopModeControlHide, cancelDesktopModeControlOpen, cancelDesktopModeControlPeekHide, scheduleDesktopModeControlHide, scheduleDesktopModeControlOpen, scheduleDesktopModeControlPeekHide, setDesktopModeControlPeek } from './dock.js';

export function desktopPointInClientRect(x, y, rect) {
  return !!rect && x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom;
}

// 锁定期间主进程要靠这个矩形判断光标是否落在控制器上；坐标换算成屏幕坐标（DIP）。
// The main process polls the real cursor against this rect while locked, so report it in screen
// (DIP) coordinates.
export function desktopControllerScreenRect() {
  var mode = desktopIconShieldModeState();
  if (!mode.active) return null;
  var rects = [];
  function pushNode(node) {
    if (!node) return;
    var rect = node.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) rects.push(rect);
  }
  // 控制器是本进程自己的元素，直接取矩形：锁定后界面整体退出命中，可见性辅助函数会把
  // pointer-events:none 的元素判成不可用，反而把它排除在轮询区之外。
  pushNode(document.getElementById('desktop-mode-control-handle'));
  if (S.desktopModeControlDockState.open) {
    pushNode(document.getElementById('desktop-mode-control-panel'));
    pushNode(document.getElementById('desktop-mode-control-dock'));
  }
  var rootStyle = null;
  try { rootStyle = window.getComputedStyle(document.documentElement); } catch (_) { }
  var safeTop = rootStyle ? parseFloat(rootStyle.getPropertyValue('--desktop-safe-top')) || 0 : 0;
  var safeRight = rootStyle ? parseFloat(rootStyle.getPropertyValue('--desktop-safe-right')) || 0 : 0;
  // 只有控制器还藏在边缘时才把整条感应带算进轮询区；一旦面板/把手已经露出，
  // 指针必须真的落在控制器上才算「悬停」，否则鼠标移到别处面板会一直不收。
  if (!S.desktopModeControlDockState.peek && !S.desktopModeControlDockState.open) {
    rects.push({
      left: Math.max(0, window.innerWidth - safeRight - 320),
      top: safeTop,
      right: Math.max(0, window.innerWidth - safeRight),
      bottom: safeTop + 190
    });
  }
  var left = Infinity;
  var top = Infinity;
  var right = -Infinity;
  var bottom = -Infinity;
  for (var i = 0; i < rects.length; i += 1) {
    left = Math.min(left, rects[i].left);
    top = Math.min(top, rects[i].top);
    right = Math.max(right, rects[i].right);
    bottom = Math.max(bottom, rects[i].bottom);
  }
  if (!isFinite(left) || right <= left || bottom <= top) return null;
  var offsetX = Number(window.screenX) || 0;
  var offsetY = Number(window.screenY) || 0;
  return {
    x: Math.round(offsetX + left),
    y: Math.round(offsetY + top),
    width: Math.round(right - left),
    height: Math.round(bottom - top)
  };
}

export function reportDesktopControllerZone() {
  var api = getDesktopWindowApi();
  if (!api || typeof api.setDesktopControllerZone !== 'function') return;
  var rect = desktopControllerScreenRect();
  try {
    api.setDesktopControllerZone(rect || { x: 0, y: 0, width: 0, height: 0 });
  } catch (_) { }
}

export function syncDesktopControllerZoneTicker(active) {
  active = active === true;
  if (!active) {
    if (S.desktopControllerZoneTicker) {
      clearInterval(S.desktopControllerZoneTicker);
      S.desktopControllerZoneTicker = 0;
    }
    return;
  }
  if (S.desktopControllerZoneTicker) return;
  S.desktopControllerZoneTicker = setInterval(reportDesktopControllerZone, 250);
}

export function desktopControlPointState(x, y) {
  var handle = document.getElementById('desktop-mode-control-handle');
  var panel = document.getElementById('desktop-mode-control-panel');
  var rootStyle = null;
  try { rootStyle = window.getComputedStyle(document.documentElement); } catch (_) { }
  var safeTop = rootStyle ? parseFloat(rootStyle.getPropertyValue('--desktop-safe-top')) || 0 : 0;
  var safeRight = rootStyle ? parseFloat(rootStyle.getPropertyValue('--desktop-safe-right')) || 0 : 0;
  var revealArmed = !S.desktopModeControlDockState.peek && !S.desktopModeControlDockState.open;
  var overRevealEdge = revealArmed
    && x >= Math.max(0, window.innerWidth - safeRight - 320)
    && x < Math.max(0, window.innerWidth - safeRight)
    && y >= safeTop && y < safeTop + 190;
  var overHotspot = !!(handle && desktopIconShieldElementVisible(handle, { ignoreAriaHidden: true })
    && desktopPointInClientRect(x, y, handle.getBoundingClientRect()));
  var overPanel = !!(S.desktopModeControlDockState.open && panel
    && desktopIconShieldElementVisible(panel, { ignoreAriaHidden: true })
    && desktopPointInClientRect(x, y, panel.getBoundingClientRect()));
  // 面板展开后，把手与面板之间有几像素空隙；算上整个 dock 才不会在移过去的中途被判定为「已离开」。
  // The gap between handle and panel is a few pixels; counting the whole dock keeps moving into
  // the panel from being read as "pointer left the controls".
  var dock = document.getElementById('desktop-mode-control-dock');
  var overDock = !!(S.desktopModeControlDockState.open && dock
    && desktopIconShieldElementVisible(dock, { ignoreAriaHidden: true })
    && desktopPointInClientRect(x, y, dock.getBoundingClientRect()));
  return {
    overRevealEdge: overRevealEdge,
    overHotspot: overHotspot,
    overPanel: overPanel,
    overDock: overDock,
    overControls: overRevealEdge || overHotspot || overPanel || overDock
  };
}

export function desktopPointerOverSoftwareUi(x, y) {
  var collected = collectDesktopIconShieldRects();
  for (var i = 0; i < collected.rects.length; i++) {
    var rect = collected.rects[i];
    if (!rect || rect.kind === 'desktop-controls') continue;
    if (x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height) return true;
  }
  return false;
}

export function flushDesktopPointerRouteReport(force) {
  if (S.desktopPointerRouteReporter.timer) {
    clearTimeout(S.desktopPointerRouteReporter.timer);
    S.desktopPointerRouteReporter.timer = 0;
  }
  var api = getDesktopWindowApi();
  if (!api || typeof api.updateDesktopPointerRoute !== 'function') return;
  var mode = desktopIconShieldModeState();
  var softwareLocked = !!(S.desktopWallpaperRuntimeState
    && S.desktopWallpaperRuntimeState.softwareInteractionLocked === true);
  var overSoftwareUi = false;
  var overDesktopControls = false;
  // 锁定期间窗口是点击穿透的，转发坐标可能根本收不到；可点击区域交给主进程轮询。
  // While locked the window is click-through and forwarded coordinates may never arrive, so the
  // clickable route is driven by the main-process poll instead.
  if (mode.active && S.desktopPointerRouteReporter.hasPointer && !softwareLocked) {
    var pointState = desktopControlPointState(S.desktopPointerRouteReporter.x, S.desktopPointerRouteReporter.y);
    overDesktopControls = pointState.overControls;
    if (overDesktopControls) {
      setDesktopModeControlPeek(true);
      cancelDesktopModeControlHide();
      cancelDesktopModeControlPeekHide();
      // 鼠标停在把手上 → 展开；（点关闭后要等鼠标移开才允许再次悬停展开）
      // Hovering the handle expands the panel; after an explicit close it waits for the pointer
      // to leave before hover may reopen it.
      if (pointState.overHotspot || pointState.overPanel || pointState.overDock) {
        scheduleDesktopModeControlOpen(160);
      } else {
        cancelDesktopModeControlOpen();
      }
    }
    else {
      cancelDesktopModeControlOpen();
      S.desktopModeControlDockState.hoverReopenBlocked = false;
      if (S.desktopModeControlDockState.open) {
        scheduleDesktopModeControlHide(S.desktopWallpaperRuntimeState
          && S.desktopWallpaperRuntimeState.softwareInteractionLocked === true ? 220 : 680);
      } else scheduleDesktopModeControlPeekHide(980);
    }
    overSoftwareUi = desktopPointerOverSoftwareUi(S.desktopPointerRouteReporter.x, S.desktopPointerRouteReporter.y);
  }
  var key = (overSoftwareUi ? '1' : '0') + '|' + (overDesktopControls ? '1' : '0');
  if (!force && key === S.desktopPointerRouteReporter.lastKey) return;
  S.desktopPointerRouteReporter.lastKey = key;
  try {
    api.updateDesktopPointerRoute({
      overSoftwareUi: overSoftwareUi,
      overDesktopControls: overDesktopControls
    });
  } catch (_) { }
}

export function scheduleDesktopPointerRouteReport(event, force) {
  if (event && isFinite(event.clientX) && isFinite(event.clientY)) {
    S.desktopPointerRouteReporter.x = Number(event.clientX);
    S.desktopPointerRouteReporter.y = Number(event.clientY);
    S.desktopPointerRouteReporter.hasPointer = true;
    var mode = desktopIconShieldModeState();
    var nextOverControls = mode.active
      && desktopControlPointState(S.desktopPointerRouteReporter.x, S.desktopPointerRouteReporter.y).overControls;
    if (nextOverControls !== S.desktopPointerRouteReporter.overControls) force = true;
    S.desktopPointerRouteReporter.overControls = nextOverControls;
  }
  if (force === true) S.desktopPointerRouteReporter.forcePending = true;
  if (S.desktopPointerRouteReporter.timer) {
    if (force !== true) return;
    clearTimeout(S.desktopPointerRouteReporter.timer);
    S.desktopPointerRouteReporter.timer = 0;
  }
  S.desktopPointerRouteReporter.timer = setTimeout(function () {
    var forcePending = S.desktopPointerRouteReporter.forcePending;
    S.desktopPointerRouteReporter.forcePending = false;
    flushDesktopPointerRouteReport(forcePending);
  }, force === true ? 0 : 48);
}
