// 用户配置镜像（User prefs mirror）
//
// 现实问题：渲染进程的偏好大半存在 `localStorage`（close-behavior、provider-vip-audit、
// user-fx-archives、login-cache……）。WebView2 的数据目录一旦被重建、或被换到别处，
// 这些键会整体消失，用户看到的就是「配置全没了、账号还在」。视觉存档另有
// `current-fx-autosave.json`，可这堆键没有磁盘副本。
//
// 这个模块在**所有会读 localStorage 的模块之前**加载：
//   1. 同步读 `%APPDATA%\Mineradio\user-prefs.json`，把 localStorage 里缺失的
//      `mineradio-*` 键回填（localStorage 里已有的值优先，避免覆盖更新后的状态）；
//   2. 之后每次写/删 `mineradio-*` 键，防抖 400ms 把整份镜像写回磁盘。
//
// 镜像只是备份，不是第二个真相来源：读取顺序永远是 localStorage → 磁盘回填。

(function () {
  var PREFIX = 'mineradio-';
  var FLUSH_DELAY_MS = 400;
  var bridge = window.desktopWindow;
  if (!bridge || typeof bridge.readUserPrefsSync !== 'function' || typeof bridge.saveUserPrefsSync !== 'function') {
    return;
  }

  var diskPrefs = null;
  try {
    var result = bridge.readUserPrefsSync();
    if (result && result.ok === true && result.prefs && typeof result.prefs === 'object') {
      diskPrefs = result.prefs;
    }
  } catch (error) {
    diskPrefs = null;
  }

  if (diskPrefs) {
    var restored = 0;
    for (var key in diskPrefs) {
      if (!Object.prototype.hasOwnProperty.call(diskPrefs, key)) continue;
      if (key.indexOf(PREFIX) !== 0) continue;
      var value = diskPrefs[key];
      if (typeof value !== 'string') continue;
      try {
        if (window.localStorage.getItem(key) === null) {
          window.localStorage.setItem(key, value);
          restored += 1;
        }
      } catch (error) {
        // 存储被禁用 / 配额满：截图式回填失败不影响启动。
      }
    }
    if (restored > 0) console.info('[UserPrefs] restored ' + restored + ' keys from disk mirror');
  }

  function snapshot() {
    var out = {};
    try {
      for (var i = 0; i < window.localStorage.length; i += 1) {
        var name = window.localStorage.key(i);
        if (!name || name.indexOf(PREFIX) !== 0) continue;
        var raw = window.localStorage.getItem(name);
        if (typeof raw === 'string') out[name] = raw;
      }
    } catch (error) {
      return null;
    }
    return out;
  }

  var timer = 0;
  var retryLeft = 3;
  function flush() {
    if (timer) {
      clearTimeout(timer);
      timer = 0;
    }
    var prefs = snapshot();
    if (!prefs) return;
    try {
      var result = bridge.saveUserPrefsSync(prefs);
      if (result && result.ok === true) {
        retryLeft = 3;
        return;
      }
    } catch (error) {
      console.warn('[UserPrefs] mirror write failed:', error);
    }
    // 回环服务器可能还没起来：重试几次，最坏情况下等下一次真实写入再补。
    if (retryLeft > 0) {
      retryLeft -= 1;
      setTimeout(schedule, 1500);
    }
  }
  function schedule() {
    if (timer) return;
    timer = setTimeout(flush, FLUSH_DELAY_MS);
  }

  window.__mineradioUserPrefsMirrorFlush = flush;

  // 包一层 Storage 原型：setItem/removeItem/clear 命中 `mineradio-*` 时排一次镜像。
  // 直接改 `localStorage.setItem` 在某些 WebView2 版本里会被静默忽略，所以包原型。
  try {
    var proto = window.Storage && window.Storage.prototype;
    if (proto && proto.__mineradioUserPrefsMirror !== true) {
      var originalSetItem = proto.setItem;
      var originalRemoveItem = proto.removeItem;
      var originalClear = proto.clear;
      proto.setItem = function (name, value) {
        var outcome = originalSetItem.apply(this, arguments);
        try {
          if (this === window.localStorage && String(name).indexOf(PREFIX) === 0) schedule();
        } catch (error) {}
        return outcome;
      };
      proto.removeItem = function (name) {
        var outcome = originalRemoveItem.apply(this, arguments);
        try {
          if (this === window.localStorage && String(name).indexOf(PREFIX) === 0) schedule();
        } catch (error) {}
        return outcome;
      };
      proto.clear = function () {
        var outcome = originalClear.apply(this, arguments);
        try {
          if (this === window.localStorage) schedule();
        } catch (error) {}
        return outcome;
      };
      proto.__mineradioUserPrefsMirror = true;
    }
  } catch (error) {
    console.warn('[UserPrefs] localStorage mirror hook failed:', error);
  }

  window.addEventListener('pagehide', flush);
  window.addEventListener('beforeunload', flush);

  // 首启/升级后的第一次回填：把现有 localStorage 快照写进磁盘，之后才只有「写键」时才落盘。
  schedule();
})();
