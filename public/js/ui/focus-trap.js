// 模态焦点陷阱 + 归还焦点（方案 02 §8.4 / ui/focus-trap.js）。
//
// 登录弹窗等模态面板打开时接管键盘焦点：
//   - Tab / Shift+Tab 只在容器内「可见且可聚焦」的元素之间循环；焦点跑到容器外会被拉回；
//   - Escape 交给 onEscape（默认由弹窗关闭自己）；
//   - release() 解绑监听，并把焦点还给打开前的元素（若它还在文档里）。
//
// 输入框内的 Esc 不拦截：中文输入法用 Esc 取消组合、输入控件也保留自己的 Esc 语义；
// 带修饰键的组合（Alt/Ctrl/Meta/Shift + Esc）同样放行给系统与其它快捷键。
//
// 本文件不写 window.*（frontend-guard ESM 规则）；DOM 都从传入的 container /
// container.ownerDocument 取，Node 单测可直接喂假元素。

export const FOCUSABLE_SELECTOR = [
  'a[href]',
  'area[href]',
  'button:not([disabled])',
  'input:not([disabled]):not([type="hidden"])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  'iframe',
  '[tabindex]:not([tabindex="-1"])',
  '[contenteditable="true"]',
].join(',');

const TEXT_ENTRY_TAGS = { INPUT: true, TEXTAREA: true, SELECT: true };

function isElementVisible(el) {
  if (!el) return false;
  if (el.hidden === true) return false;
  if (el.disabled === true) return false;
  if (typeof el.getAttribute === 'function' && el.getAttribute('aria-hidden') === 'true') return false;
  if (typeof el.closest === 'function') {
    if (el.closest('[inert]')) return false;
    if (el.closest('[aria-hidden="true"]')) return false;
  }
  if (typeof el.getClientRects === 'function') {
    try {
      if (el.getClientRects().length === 0) return false;
    } catch (_) { /* 假元素没有布局信息：按可见处理 */ }
  }
  return true;
}

/** 容器内当前可聚焦的元素（按 DOM 顺序、已过滤隐藏 / inert / aria-hidden 子树）。 */
export function getFocusableElements(container) {
  if (!container || typeof container.querySelectorAll !== 'function') return [];
  var nodes = [];
  try {
    nodes = Array.prototype.slice.call(container.querySelectorAll(FOCUSABLE_SELECTOR));
  } catch (_) {
    nodes = [];
  }
  return nodes.filter(isElementVisible);
}

function isTextEntryTarget(target) {
  if (!target) return false;
  if (target.isContentEditable === true) return true;
  var tag = String(target.tagName || '').toUpperCase();
  if (TEXT_ENTRY_TAGS[tag]) return true;
  return typeof target.closest === 'function' && !!target.closest('[contenteditable="true"]');
}

function focusElement(el) {
  if (!el || typeof el.focus !== 'function') return false;
  try {
    el.focus({ preventScroll: true });
  } catch (_) {
    try { el.focus(); } catch (__) { return false; }
  }
  return true;
}

/**
 * 把焦点锁在 container 内。
 * @param {any} container 模态容器（建议加 tabindex="-1"，没有可聚焦子项时焦点会落在它身上）
 * @param {{ onEscape?: () => void, initialFocus?: any }} [options]
 * @returns {{ released: boolean, element: any, focusInitial: () => boolean, containsFocus: () => boolean, release: () => void }}
 */
export function trapFocus(container, options) {
  options = options || {};
  var doc = (container && container.ownerDocument) || (typeof document !== 'undefined' ? document : null);
  if (!container || !doc) {
    return { released: true, element: container || null, focusInitial: function () { return false; }, containsFocus: function () { return false; }, release: function () {} };
  }
  var previousFocus = doc.activeElement || null;
  var released = false;

  function focusInitial() {
    if (released) return false;
    // 元素可能仍在入场动画里（autoAlpha 把 visibility 压成 hidden）：focus() 会静默失败。
    // 以 activeElement 是否真的落到目标上为准，失败就依次退到首个可聚焦子项、最后是容器本身。
    // The panel may still be mid fade-in (autoAlpha keeps visibility hidden) and focus() fails
    // silently; check activeElement and fall through to the first focusable item, then the container.
    if (options.initialFocus && isElementVisible(options.initialFocus)) {
      focusElement(options.initialFocus);
      if (doc.activeElement === options.initialFocus) return true;
    }
    var items = getFocusableElements(container);
    for (var i = 0; i < items.length; i++) {
      focusElement(items[i]);
      if (doc.activeElement === items[i]) return true;
    }
    // 没有可聚焦子项（或全在隐藏面板里）时把焦点落在容器本身。
    focusElement(container);
    return doc.activeElement === container;
  }

  function containsFocus() {
    var active = doc.activeElement || null;
    if (!active) return false;
    if (active === container) return true;
    return typeof container.contains === 'function' ? container.contains(active) : false;
  }

  function onKeydown(event) {
    if (released || !event || event.defaultPrevented) return;
    var key = event.key;
    if (key === 'Escape' || key === 'Esc') {
      if (event.isComposing) return;
      if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
      if (isTextEntryTarget(event.target)) return;
      if (typeof options.onEscape === 'function') {
        event.preventDefault();
        options.onEscape(event);
      }
      return;
    }
    if (key !== 'Tab') return;
    var items = getFocusableElements(container);
    if (!items.length) {
      event.preventDefault();
      focusElement(container);
      return;
    }
    var index = items.indexOf(doc.activeElement);
    var nextIndex;
    if (index === -1) {
      nextIndex = event.shiftKey ? items.length - 1 : 0;
    } else {
      nextIndex = (index + (event.shiftKey ? -1 : 1) + items.length) % items.length;
    }
    event.preventDefault();
    focusElement(items[nextIndex]);
  }

  function onFocusIn(event) {
    if (released || !event) return;
    var target = event.target;
    if (!target || target === container) return;
    if (typeof container.contains === 'function' && container.contains(target)) return;
    // 焦点跑到弹窗外（脚本 focus 或点击外部可聚焦元素）时拉回容器内。
    focusInitial();
  }

  // keydown 用冒泡阶段：先给元素自己的处理器（preventDefault 会在这里被尊重）；Tab 的默认行为
  // 仍发生在派发之后，所以这里 preventDefault + 手动聚焦照样能拦住。
  doc.addEventListener('keydown', onKeydown, false);
  doc.addEventListener('focusin', onFocusIn, true);
  focusInitial();

  return {
    get released() { return released; },
    element: container,
    focusInitial: focusInitial,
    containsFocus: containsFocus,
    release: function () {
      if (released) return;
      released = true;
      try { doc.removeEventListener('keydown', onKeydown, false); } catch (_) { }
      try { doc.removeEventListener('focusin', onFocusIn, true); } catch (_) { }
      // 归还焦点：只在打开前的元素还在文档里时才还，避免把焦点丢到已删除的节点上。
      var target = previousFocus;
      if (target && target !== doc.body && typeof target.focus === 'function') {
        var stillInDoc = typeof doc.contains === 'function' ? doc.contains(target) : true;
        if (stillInDoc) focusElement(target);
      }
    },
  };
}
