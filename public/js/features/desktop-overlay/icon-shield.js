// 桌面图标排除区（盾形）几何 + 上报：把需要「鼠标穿透」的界面矩形算出来交给主进程，
// 让桌面图标在悬浮窗下方被隐藏/让位。纯几何计算 + 变化观察（ResizeObserver / MutationObserver）。

import { DESKTOP_ICON_SHIELD_SELECTOR, DESKTOP_ICON_SHIELD_TARGETS, S, getDesktopWindowApi } from './state.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function desktopIconShieldModeState() {
  var status = S.desktopWallpaperRuntimeState || {};
  var windowState = S.desktopWindowState || {};
  var body = document.body;
  var hasWindowEnabled = typeof windowState.isDesktopEmbedded === 'boolean';
  var hasWindowInteractive = typeof windowState.isDesktopInteractive === 'boolean';
  var hasStatusEnabled = typeof status.enabled === 'boolean' || typeof status.active === 'boolean';
  var hasStatusInteractive = typeof status.interactive === 'boolean';
  var enabled = hasWindowEnabled
    ? windowState.isDesktopEmbedded === true
    : (hasStatusEnabled
      ? (status.enabled === true || status.active === true)
      : !!(body && body.classList.contains('desktop-wallpaper-mode')));
  var interactive = hasWindowInteractive
    ? windowState.isDesktopInteractive === true
    : (hasStatusInteractive
      ? status.interactive === true
      : !!(body && body.classList.contains('desktop-wallpaper-interactive')));
  var visible = document.visibilityState !== 'hidden'
    && windowState.isVisible !== false
    && windowState.isMinimized !== true;
  return {
    enabled: !!enabled,
    interactive: !!interactive,
    active: !!(enabled && interactive && visible)
  };
}

export function desktopIconShieldElementVisible(element, target) {
  if (!element || element.nodeType !== 1 || element.hidden) return false;
  if ((!target || target.ignoreAriaHidden !== true)
    && String(element.getAttribute('aria-hidden') || '').toLowerCase() === 'true') return false;
  var style;
  try {
    style = window.getComputedStyle ? window.getComputedStyle(element) : element.currentStyle;
  } catch (_) {
    style = null;
  }
  if (style) {
    if (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') return false;
    if (style.contentVisibility === 'hidden') return false;
    var opacity = parseFloat(style.opacity);
    if (isFinite(opacity) && opacity <= 0.01) return false;
    if ((!target || target.visual !== true) && style.pointerEvents === 'none') return false;
  }
  if (!element.getClientRects || element.getClientRects().length < 1) return false;
  return true;
}

export function desktopIconShieldClippedRect(rect, viewportWidth, viewportHeight, kind) {
  if (!rect) return null;
  var left = Math.max(0, Math.floor(Number(rect.left) || 0));
  var top = Math.max(0, Math.floor(Number(rect.top) || 0));
  var right = Math.min(viewportWidth, Math.ceil(Number(rect.right)));
  var bottom = Math.min(viewportHeight, Math.ceil(Number(rect.bottom)));
  if (!isFinite(right) || !isFinite(bottom) || right <= left || bottom <= top) return null;
  return {
    x: left,
    y: top,
    width: right - left,
    height: bottom - top,
    kind: kind || 'ui'
  };
}

export function desktopIconShieldMeshRect(mesh, viewportWidth, viewportHeight, kind, pad) {
  if (!mesh || !mesh.geometry || typeof root.THREE === 'undefined' || typeof root.camera === 'undefined' || !root.camera) return null;
  var current = mesh;
  while (current) {
    if (current.visible === false) return null;
    current = current.parent;
  }
  var params = mesh.geometry.parameters || {};
  var halfWidth = Math.max(0.02, Number(params.width) || 0) / 2;
  var halfHeight = Math.max(0.02, Number(params.height) || 0) / 2;
  if (!isFinite(halfWidth) || !isFinite(halfHeight)) return null;
  var points = [
    new root.THREE.Vector3(-halfWidth, -halfHeight, 0),
    new root.THREE.Vector3(halfWidth, -halfHeight, 0),
    new root.THREE.Vector3(halfWidth, halfHeight, 0),
    new root.THREE.Vector3(-halfWidth, halfHeight, 0)
  ];
  var minX = Infinity;
  var minY = Infinity;
  var maxX = -Infinity;
  var maxY = -Infinity;
  try {
    mesh.updateMatrixWorld(true);
    for (var i = 0; i < points.length; i++) {
      points[i].applyMatrix4(mesh.matrixWorld).project(root.camera);
      var x = (points[i].x + 1) * viewportWidth / 2;
      var y = (1 - points[i].y) * viewportHeight / 2;
      if (!isFinite(x) || !isFinite(y)) return null;
      minX = Math.min(minX, x);
      minY = Math.min(minY, y);
      maxX = Math.max(maxX, x);
      maxY = Math.max(maxY, y);
    }
  } catch (_) {
    return null;
  }
  var safePad = Math.max(12, Math.min(96, Number(pad) || 32));
  return desktopIconShieldClippedRect({
    left: minX - safePad,
    top: minY - safePad,
    right: maxX + safePad,
    bottom: maxY + safePad
  }, viewportWidth, viewportHeight, kind);
}

export function desktopIconShieldUnionRects(rects, viewportWidth, viewportHeight, kind) {
  if (!rects || !rects.length) return null;
  var left = viewportWidth;
  var top = viewportHeight;
  var right = 0;
  var bottom = 0;
  for (var i = 0; i < rects.length; i++) {
    var rect = rects[i];
    left = Math.min(left, rect.x);
    top = Math.min(top, rect.y);
    right = Math.max(right, rect.x + rect.width);
    bottom = Math.max(bottom, rect.y + rect.height);
  }
  return desktopIconShieldClippedRect({ left: left, top: top, right: right, bottom: bottom }, viewportWidth, viewportHeight, kind);
}

export function desktopIconShieldShelfRects(viewportWidth, viewportHeight) {
  var pinned = typeof root.shelfPinnedOpen !== 'undefined' && root.shelfPinnedOpen === true;
  var contentOpen = false;
  var mode = 'off';
  var canInteract = false;
  var alwaysVisible = false;
  var previewVisible = false;
  try {
    contentOpen = !!(typeof root.shelfManager !== 'undefined' && root.shelfManager
      && root.shelfManager.hasOpenContent && root.shelfManager.hasOpenContent());
    mode = String(root.shelfManager && root.shelfManager.getMode && root.shelfManager.getMode() || 'off');
    canInteract = !!(root.shelfManager && root.shelfManager.canInteract && root.shelfManager.canInteract());
    alwaysVisible = typeof root.shelfAlwaysVisible === 'function' && root.shelfAlwaysVisible();
    previewVisible = typeof root.shelfPreviewIsVisible === 'function' && root.shelfPreviewIsVisible();
  } catch (_) {
    contentOpen = false;
  }
  var sideActive = mode === 'side' && canInteract && (pinned || contentOpen || alwaysVisible || previewVisible);
  var stageActive = mode === 'stage' && canInteract;
  if (!sideActive && !stageActive && !contentOpen) return [];

  var projected = [];
  try {
    var cards = root.shelfManager && root.shelfManager.getCards ? root.shelfManager.getCards() : [];
    for (var i = 0; i < cards.length && projected.length < 28; i++) {
      var cardRect = desktopIconShieldMeshRect(cards[i] && cards[i].mesh, viewportWidth, viewportHeight, 'shelf-card', 42);
      if (cardRect) projected.push(cardRect);
    }
    var content = root.shelfManager && root.shelfManager.getContentList ? root.shelfManager.getContentList() : null;
    var rows = contentOpen && content && content.getRows ? content.getRows() : [];
    for (var j = 0; j < rows.length && projected.length < 52; j++) {
      var rowRect = desktopIconShieldMeshRect(rows[j] && rows[j].mesh, viewportWidth, viewportHeight, 'shelf-detail-row', 28);
      if (rowRect) projected.push(rowRect);
    }
  } catch (_) {
    projected = [];
  }
  var union = desktopIconShieldUnionRects(projected, viewportWidth, viewportHeight,
    contentOpen ? 'shelf-detail' : (mode === 'stage' ? 'shelf-stage' : 'shelf-side'));
  if (union) return [union];

  if (mode === 'stage') {
    return [desktopIconShieldClippedRect({
      left: 0,
      top: Math.round(viewportHeight * 0.46),
      right: viewportWidth,
      bottom: viewportHeight
    }, viewportWidth, viewportHeight, 'shelf-stage-fallback')].filter(Boolean);
  }
  var width = contentOpen
    ? Math.min(viewportWidth, Math.max(560, Math.round(viewportWidth * 0.68)))
    : Math.min(viewportWidth, Math.max(390, Math.round(viewportWidth * 0.42)));
  return [desktopIconShieldClippedRect({
    left: viewportWidth - width,
    top: Math.max(56, Math.round(viewportHeight * 0.04)),
    right: viewportWidth,
    bottom: viewportHeight - Math.max(84, Math.round(viewportHeight * 0.08))
  }, viewportWidth, viewportHeight, contentOpen ? 'shelf-detail-fallback' : 'shelf-side-fallback')].filter(Boolean);
}

export function desktopIconShieldShelfNeedsGeometryTracking() {
  try {
    if (typeof root.shelfManager === 'undefined' || !root.shelfManager || !root.shelfManager.getMode
      || !root.shelfManager.canInteract || !root.shelfManager.canInteract()) return false;
    var mode = String(root.shelfManager.getMode() || 'off');
    if (mode === 'stage') return true;
    if (mode !== 'side') return false;
    return (typeof root.shelfPinnedOpen !== 'undefined' && root.shelfPinnedOpen === true)
      || !!(root.shelfManager.hasOpenContent && root.shelfManager.hasOpenContent())
      || (typeof root.shelfAlwaysVisible === 'function' && root.shelfAlwaysVisible())
      || (typeof root.shelfPreviewIsVisible === 'function' && root.shelfPreviewIsVisible());
  } catch (_) {
    return false;
  }
}

export function collectDesktopIconShieldRects() {
  var viewportWidth = Math.max(0, Math.round(window.innerWidth || (document.documentElement && document.documentElement.clientWidth) || 0));
  var viewportHeight = Math.max(0, Math.round(window.innerHeight || (document.documentElement && document.documentElement.clientHeight) || 0));
  var rects = [];
  if (!viewportWidth || !viewportHeight) return { width: viewportWidth, height: viewportHeight, rects: rects };
  for (var i = 0; i < DESKTOP_ICON_SHIELD_TARGETS.length && rects.length < 64; i++) {
    var target = DESKTOP_ICON_SHIELD_TARGETS[i];
    var elements;
    try {
      elements = document.querySelectorAll(target.selector);
    } catch (_) {
      elements = [];
    }
    for (var j = 0; j < elements.length && rects.length < 64; j++) {
      var element = elements[j];
      if (!desktopIconShieldElementVisible(element, target)) continue;
      var clientRects = element.getClientRects ? element.getClientRects() : [];
      for (var k = 0; k < clientRects.length && rects.length < 64; k++) {
        var clipped = desktopIconShieldClippedRect(clientRects[k], viewportWidth, viewportHeight, target.kind);
        if (clipped) rects.push(clipped);
      }
    }
  }
  if (rects.length < 64) {
    var shelfRects = desktopIconShieldShelfRects(viewportWidth, viewportHeight);
    for (var shelfIndex = 0; shelfIndex < shelfRects.length && rects.length < 64; shelfIndex++) {
      if (shelfRects[shelfIndex]) rects.push(shelfRects[shelfIndex]);
    }
  }
  // 锁定软件操作时，右上角必须保留一小块可交互区域：它是唯一能把输入重新接回
  // Mineradio 的通道。把手本身可能处在自动隐藏的过渡里，所以这里按固定几何补一块，
  // 保证这条恢复走廊不会随把手一起从窗口区域里消失。
  // While the software is locked the top-right corner has to stay interactive: it is the only
  // way input can reach Mineradio again. The handle may still be mid auto-hide, so the corridor
  // is added from fixed geometry instead of relying on the handle being visible.
  if (rects.length < 64 && desktopIconShieldModeState().active
    && S.desktopWallpaperRuntimeState && S.desktopWallpaperRuntimeState.softwareInteractionLocked === true) {
    var corridorStyle = null;
    try { corridorStyle = window.getComputedStyle(document.documentElement); } catch (_) { }
    var corridorSafeTop = corridorStyle ? parseFloat(corridorStyle.getPropertyValue('--desktop-safe-top')) || 0 : 0;
    var corridorSafeRight = corridorStyle ? parseFloat(corridorStyle.getPropertyValue('--desktop-safe-right')) || 0 : 0;
    rects.push({
      x: Math.max(0, viewportWidth - corridorSafeRight - 92),
      y: Math.max(0, corridorSafeTop),
      width: Math.min(92, viewportWidth),
      height: Math.min(104, viewportHeight),
      kind: 'desktop-controls'
    });
  }
  return { width: viewportWidth, height: viewportHeight, rects: rects };
}

export function desktopIconsAreVisible(status) {
  status = status || S.desktopWallpaperRuntimeState || {};
  return !Object.prototype.hasOwnProperty.call(status, 'desktopIconsVisible')
    || status.desktopIconsVisible !== false;
}

export function desktopUsesLayeredExplorerColorkey(status) {
  return !!(status && status.iconLayerMode === 'explorer-layered-colorkey');
}

export function clearDesktopIconRevealMask() {
  var shell = document.getElementById('desktop-window-shell');
  if (!shell) return;
  shell.style.removeProperty('-webkit-mask-image');
  shell.style.removeProperty('-webkit-mask-repeat');
  shell.style.removeProperty('-webkit-mask-position');
  shell.style.removeProperty('-webkit-mask-size');
  shell.style.removeProperty('mask-image');
  shell.style.removeProperty('mask-repeat');
  shell.style.removeProperty('mask-position');
  shell.style.removeProperty('mask-size');
}

export function applyDesktopIconRevealMask(shieldRects) {
  document.body.classList.remove('desktop-icons-locked');
  clearDesktopIconRevealMask();
}

// 锁定期间把除控制器外的 body 子层逐个钉成 pointer-events:none（内联 !important），
// 因为桌面模式里有几条带 !important 的规则会把 #empty-home / #bottom-bar 强制设回 auto，
// 单靠一条通用 CSS 选择器压不住它们。
// While locked, pin every body child except the controller to pointer-events:none with an inline
// !important. Desktop mode has a few !important rules that force #empty-home / #bottom-bar back
// to auto, so a single generic CSS selector cannot win against them.
export function syncDesktopSoftwareLockPointerShield(locked) {
  if (!document.body) return;
  var dock = document.getElementById('desktop-mode-control-dock');
  var roots = Array.prototype.slice.call(document.body.children);
  var shell = document.getElementById('desktop-window-shell');
  if (shell) roots = roots.concat(Array.prototype.slice.call(shell.children));
  for (var i = 0; i < roots.length; i++) {
    var node = roots[i];
    if (!node || node === dock || node.contains(dock)) continue;
    var tag = node.tagName;
    if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'LINK') continue;
    if (locked) {
      if (!node.hasAttribute('data-lock-pointer-prev')) {
        node.setAttribute('data-lock-pointer-prev', node.style.getPropertyValue('pointer-events'));
        node.setAttribute('data-lock-pointer-prev-priority', node.style.getPropertyPriority('pointer-events'));
      }
      node.style.setProperty('pointer-events', 'none', 'important');
    } else if (node.hasAttribute('data-lock-pointer-prev')) {
      var previous = node.getAttribute('data-lock-pointer-prev');
      var priority = node.getAttribute('data-lock-pointer-prev-priority') || '';
      node.removeAttribute('data-lock-pointer-prev');
      node.removeAttribute('data-lock-pointer-prev-priority');
      if (previous) node.style.setProperty('pointer-events', previous, priority);
      else node.style.removeProperty('pointer-events');
    }
  }
}

export function desktopIconShieldPayloadKey(payload) {
  var rectKey = [];
  var rects = payload.rects || [];
  for (var i = 0; i < rects.length; i++) {
    var rect = rects[i];
    rectKey.push([rect.x, rect.y, rect.width, rect.height, rect.kind || ''].join(','));
  }
  return [
    payload.enabled ? 1 : 0,
    payload.interactive ? 1 : 0,
    payload.viewport.width,
    payload.viewport.height,
    payload.viewport.scaleFactor,
    payload.runtimeGeneration,
    rectKey.join(';')
  ].join('|');
}

export function flushDesktopIconShieldReport(forceEmpty) {
  if (S.desktopIconShieldReporter.timer) {
    clearTimeout(S.desktopIconShieldReporter.timer);
    S.desktopIconShieldReporter.timer = 0;
  }
  var api = getDesktopWindowApi();
  if (!api || typeof api.updateDesktopIconShields !== 'function') return;
  var mode = desktopIconShieldModeState();
  var collected = mode.active && !forceEmpty
    ? collectDesktopIconShieldRects()
    : {
      width: Math.max(0, Math.round(window.innerWidth || 0)),
      height: Math.max(0, Math.round(window.innerHeight || 0)),
      rects: []
    };
  applyDesktopIconRevealMask(forceEmpty ? [] : collected.rects);
  var payload = {
    enabled: mode.enabled,
    interactive: mode.interactive,
    viewport: {
      width: collected.width,
      height: collected.height,
      scaleFactor: Math.max(0.25, Number(window.devicePixelRatio) || 1)
    },
    runtimeGeneration: Math.max(-1, Number(S.desktopWallpaperRuntimeState && S.desktopWallpaperRuntimeState.generation) || 0),
    rects: forceEmpty ? [] : collected.rects.slice(0, 64)
  };
  var key = desktopIconShieldPayloadKey(payload);
  if (key === S.desktopIconShieldReporter.lastKey) return;
  S.desktopIconShieldReporter.lastKey = key;
  try {
    api.updateDesktopIconShields(payload);
  } catch (_) { }
}

export function scheduleDesktopIconShieldReport(forceEmpty) {
  S.desktopIconShieldReporter.forceEmptyPending = forceEmpty === true;
  if (S.desktopIconShieldReporter.timer) return;
  S.desktopIconShieldReporter.timer = setTimeout(function () {
    var pendingForceEmpty = S.desktopIconShieldReporter.forceEmptyPending;
    S.desktopIconShieldReporter.forceEmptyPending = false;
    flushDesktopIconShieldReport(pendingForceEmpty);
  }, 100);
}

export function desktopIconShieldMutationRelevant(mutation) {
  if (!mutation) return false;
  var target = mutation.target && mutation.target.nodeType === 1 ? mutation.target : null;
  if (target === document.documentElement || target === document.body) return true;
  try {
    if (target && (target.matches(DESKTOP_ICON_SHIELD_SELECTOR) || target.closest(DESKTOP_ICON_SHIELD_SELECTOR))) return true;
  } catch (_) { }
  if (mutation.type !== 'childList') return false;
  var nodes = [];
  if (mutation.addedNodes) nodes = nodes.concat(Array.prototype.slice.call(mutation.addedNodes));
  if (mutation.removedNodes) nodes = nodes.concat(Array.prototype.slice.call(mutation.removedNodes));
  for (var i = 0; i < nodes.length; i++) {
    var node = nodes[i];
    if (!node || node.nodeType !== 1) continue;
    try {
      if (node.matches(DESKTOP_ICON_SHIELD_SELECTOR) || node.querySelector(DESKTOP_ICON_SHIELD_SELECTOR)) return true;
    } catch (_) { }
  }
  return false;
}

export function refreshDesktopIconShieldResizeTargets() {
  var observer = S.desktopIconShieldReporter.resizeObserver;
  if (!observer) return;
  var next = [];
  for (var i = 0; i < DESKTOP_ICON_SHIELD_TARGETS.length; i++) {
    var elements;
    try {
      elements = document.querySelectorAll(DESKTOP_ICON_SHIELD_TARGETS[i].selector);
    } catch (_) {
      elements = [];
    }
    for (var j = 0; j < elements.length; j++) {
      if (next.indexOf(elements[j]) < 0) next.push(elements[j]);
    }
  }
  var previous = S.desktopIconShieldReporter.observedElements;
  for (var p = 0; p < previous.length; p++) {
    if (next.indexOf(previous[p]) < 0 && observer.unobserve) {
      try { observer.unobserve(previous[p]); } catch (_) { }
    }
  }
  for (var n = 0; n < next.length; n++) {
    if (previous.indexOf(next[n]) < 0) {
      try { observer.observe(next[n]); } catch (_) { }
    }
  }
  S.desktopIconShieldReporter.observedElements = next;
}

// 上报器生命周期：DOM 监听挂 AbortController，两个观察器与 250ms 心跳在 dispose 里一起收。
let iconShieldController = null;

export function initDesktopIconShieldReporter(api) {
  disposeDesktopIconShieldReporter();
  if (!api || typeof api.updateDesktopIconShields !== 'function') return null;
  iconShieldController = new AbortController();
  var signal = iconShieldController.signal;
  if (typeof window.ResizeObserver === 'function') {
    S.desktopIconShieldReporter.resizeObserver = new ResizeObserver(function () {
      scheduleDesktopIconShieldReport(false);
    });
    refreshDesktopIconShieldResizeTargets();
  }
  if (typeof window.MutationObserver === 'function') {
    S.desktopIconShieldReporter.mutationObserver = new MutationObserver(function (mutations) {
      var relevant = false;
      var refreshTargets = false;
      for (var i = 0; i < mutations.length; i++) {
        if (!desktopIconShieldMutationRelevant(mutations[i])) continue;
        relevant = true;
        if (mutations[i].type === 'childList') refreshTargets = true;
      }
      if (!relevant) return;
      if (refreshTargets) refreshDesktopIconShieldResizeTargets();
      scheduleDesktopIconShieldReport(false);
    });
    S.desktopIconShieldReporter.mutationObserver.observe(document.documentElement, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ['class', 'hidden', 'aria-hidden']
    });
  }
  window.addEventListener('resize', function () { scheduleDesktopIconShieldReport(false); }, { passive: true, signal });
  document.addEventListener('transitionend', function () { scheduleDesktopIconShieldReport(false); }, { capture: true, signal });
  document.addEventListener('animationend', function () { scheduleDesktopIconShieldReport(false); }, { capture: true, signal });
  document.addEventListener('click', function () { scheduleDesktopIconShieldReport(false); }, { capture: true, signal });
  document.addEventListener('contextmenu', function () { scheduleDesktopIconShieldReport(false); }, { capture: true, signal });
  document.addEventListener('input', function () { scheduleDesktopIconShieldReport(false); }, { capture: true, signal });
  document.addEventListener('change', function () { scheduleDesktopIconShieldReport(false); }, { capture: true, signal });
  document.addEventListener('visibilitychange', function () {
    scheduleDesktopIconShieldReport(document.visibilityState === 'hidden');
  }, { signal });
  // Three.js shelf cards move without DOM mutations. A low-rate timer follows
  // only an actually interactive shelf; it is not a mouse loop or an rAF and
  // dedupe prevents IPC when the projected hit envelope has not changed.
  S.desktopIconShieldReporter.shelfTimer = setInterval(function () {
    if (!desktopIconShieldModeState().active || !desktopIconShieldShelfNeedsGeometryTracking()) return;
    scheduleDesktopIconShieldReport(false);
  }, 250);
  window.addEventListener('pagehide', function () {
    if (S.desktopIconShieldReporter.shelfTimer) clearInterval(S.desktopIconShieldReporter.shelfTimer);
    S.desktopIconShieldReporter.shelfTimer = 0;
    flushDesktopIconShieldReport(true);
  }, { once: true, signal });
  scheduleDesktopIconShieldReport(false);
  return { dispose: disposeDesktopIconShieldReporter };
}

// 断开观察器、停掉心跳并清掉挂起中的上报（幂等）。
export function disposeDesktopIconShieldReporter() {
  if (iconShieldController) { iconShieldController.abort(); iconShieldController = null; }
  var reporter = S.desktopIconShieldReporter;
  if (reporter.shelfTimer) { clearInterval(reporter.shelfTimer); reporter.shelfTimer = 0; }
  if (reporter.timer) { clearTimeout(reporter.timer); reporter.timer = 0; }
  if (reporter.mutationObserver) {
    try { reporter.mutationObserver.disconnect(); } catch (_) { }
    reporter.mutationObserver = null;
  }
  if (reporter.resizeObserver) {
    try { reporter.resizeObserver.disconnect(); } catch (_) { }
    reporter.resizeObserver = null;
  }
  reporter.observedElements = [];
}
