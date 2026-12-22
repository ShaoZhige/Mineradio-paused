// 桌面悬浮窗（P2-2）桥补丁（Tauri 版）。
//
// 本文件由 `src-tauri/src/bridge/mod.rs` 拼在全部 `commands_p3_*.js` 之后，主窗口与
// 悬浮窗共用同一份注入脚本（悬浮窗的 initialization_script 是 `bridge::shim_for`）。
// 按 `location.pathname` 分两条路：
//   悬浮窗（/music-widget.html）—— 在 `window.desktopWindow` 上补
//     onMusicWidgetState / seekMusicWidget / controlMusicWidget / closeMusicWidget /
//     startMusicWidgetDrag / onMusicWidgetControl（no-op 兼容）；
//     暴露 `__mineradioMusicWidgetPushState` 给 Rust 用 eval 推状态。
//   主窗口 —— 补 toggleMusicWidget / updateMusicWidget / closeMusicWidget +
//     onMusicWidgetSeek / onMusicWidgetControl / onMusicWidgetClosed（轮询取事件）。
//
// 方法名照 Electron 的 `desktop/preload.js:163-190`（musicWidget 那一组），Rust 命令名
// 见 `src-tauri/src/p3/music_widget.rs`。Electron 的 IPC 是 push；Tauri 2 的 event 插件
// 要额外 ACL 与监听 id 生命周期，对这三条低频小事件（seek/control/closed）改用
// 100ms 轮询队列（与 commands_p3_window.js 的桌面歌词状态同一思路）：
//   - 三个订阅共用一个定时器，最后一个退订后停表；没有订阅不轮询；
//   - 同时只允许一个 poll 在途（in-flight 防重入），避免网络慢时乱序/堆积；
//   - 每个订阅返回取消函数（与 Electron preload 一致）。
// 主窗 → 悬浮窗的状态不走这里，由 Rust 直接 eval `window.__mineradioMusicWidgetPushState`。
(function () {
  'use strict';

  var internals = typeof window !== 'undefined' ? window.__TAURI_INTERNALS__ : null;
  if (!internals || typeof internals.invoke !== 'function') return;

  function invoke(command, args) {
    return internals.invoke(command, args || {});
  }

  function failure(error) {
    return {
      ok: false,
      error: String(error && error.message ? error.message : error || 'INVOKE_FAILED'),
    };
  }

  // 与 commands_p3_window.js 一致：命令失败（ACL/参数）折成 `{ok:false,error}`，
  // 不把异常再抛回调用方。
  function call(command, args) {
    try {
      return invoke(command, args).catch(failure);
    } catch (error) {
      return Promise.resolve(failure(error));
    }
  }

  var path = typeof location !== 'undefined' && location.pathname ? location.pathname : '';
  var api = window.desktopWindow;

  // =====================================================================
  // 悬浮窗页（/music-widget.html）
  // =====================================================================
  if (path.indexOf('/music-widget.html') >= 0) {
    if (!api) return;

    var stateListeners = [];
    var lastState = null;

    function fanoutState(payload) {
      lastState = payload;
      var snapshot = stateListeners.slice();
      for (var i = 0; i < snapshot.length; i++) {
        try {
          snapshot[i](payload);
        } catch (_) {
          // 一个订阅方抛错不拖死其他订阅方。
        }
      }
    }

    api.onMusicWidgetState = function (callback) {
      if (typeof callback !== 'function') return function () {};
      stateListeners.push(callback);
      // Rust 在 on_page_load(Finished) 时才推第一帧；如果页面脚本晚于那一帧
      // 注册回调（或热重载），这里补放最近一帧，避免永远停在占位文案。
      if (lastState) {
        try {
          callback(lastState);
        } catch (_) {}
      }
      return function () {
        var at = stateListeners.indexOf(callback);
        if (at >= 0) stateListeners.splice(at, 1);
      };
    };

    // Electron 里悬浮窗也会注册 onMusicWidgetControl / onMusicWidgetSeek / onMusicWidgetClosed
    // （preload 对所有窗口暴露同一组），二改版页面只注册 onMusicWidgetControl 且回调是空操作。
    // 这里保留同名方法（返回取消函数），真正需要页面回调的控制事件不经过这里，而是由
    // Rust → 事件队列 → 主窗执行后重新推 state。
    api.onMusicWidgetControl = function () {
      return function () {};
    };
    api.onMusicWidgetSeek = function () {
      return function () {};
    };
    api.onMusicWidgetClosed = function () {
      return function () {};
    };

    // preload 里是 ipcRenderer.send（不返回 Promise）；这里返回的 Promise 调用方可以
    // 忽略（页面只做「发出去」），失败也不会 unhandled rejection（call 已 catch 成值）。
    api.seekMusicWidget = function (ratio) {
      return call('music_widget_seek', { ratio: Number(ratio) || 0 });
    };
    api.controlMusicWidget = function (action) {
      return call('music_widget_control', {
        action: String(typeof action === 'string' ? action : action == null ? '' : action),
      });
    };
    api.closeMusicWidget = function () {
      return call('close_music_widget');
    };
    // 二改版没有这个方法（它靠 -webkit-app-region:drag 让 Electron 拖窗口）；
    // Tauri 页面的拖动在 music-widget.html 里改成 mousedown → 本方法 → Rust start_dragging。
    api.startMusicWidgetDrag = function () {
      return call('music_widget_start_dragging');
    };
    // 钉住：页面把图钉/关闭按钮的物理矩形一并交给 Rust；Rust 轮询光标，
    // 只在这两块热区内临时关闭整窗鼠标穿透（见 music_widget_set_pinned）。
    api.setMusicWidgetPinned = function (pinned, rects) {
      return call('music_widget_set_pinned', {
        pinned: pinned === true,
        rects: Array.isArray(rects) ? rects : [],
      });
    };

    // Rust `push_state_to_widget()` 通过 eval 调这个函数推完整状态（形状与二改版
    // buildMusicWidgetStatePayload 相同，另加 lang/labels/accent 三个可选字段）。
    window.__mineradioMusicWidgetPushState = function (state) {
      fanoutState(state);
    };
    return;
  }

  // =====================================================================
  // 主窗口：window.desktopWindow
  // =====================================================================
  if (!api) return;

  api.toggleMusicWidget = function (payload) {
    return call('toggle_music_widget', {
      payload: payload && typeof payload === 'object' ? payload : {},
    });
  };
  api.updateMusicWidget = function (payload) {
    return call('update_music_widget', {
      payload: payload && typeof payload === 'object' ? payload : {},
    });
  };
  api.closeMusicWidget = function () {
    return call('close_music_widget');
  };

  // ---- widget → 主窗 的事件轮询：seek / control / closed 共用 ----
  var POLL_INTERVAL_MS = 100;
  var seekListeners = [];
  var controlListeners = [];
  var closedListeners = [];
  var pollTimer = 0;
  var pollInFlight = false;

  function emitTo(listeners, argument) {
    var snapshot = listeners.slice();
    for (var i = 0; i < snapshot.length; i++) {
      try {
        snapshot[i](argument);
      } catch (_) {
        // 订阅方抛错不影响其他订阅方，也不能中断轮询。
      }
    }
  }

  function dispatchEvent(event) {
    if (!event || typeof event !== 'object') return;
    var type = event.type;
    if (type === 'seek') {
      emitTo(seekListeners, event.payload && typeof event.payload === 'object' ? event.payload : { ratio: 0 });
    } else if (type === 'control') {
      emitTo(controlListeners, event.payload && typeof event.payload === 'object' ? event.payload : {});
    } else if (type === 'closed') {
      // Electron 广播 closed 不带参数。
      emitTo(closedListeners, undefined);
    }
  }

  function tick() {
    if (!pollTimer || pollInFlight) return;
    pollInFlight = true;
    invoke('music_widget_poll_events').then(
      function (result) {
        pollInFlight = false;
        if (!result || result.ok !== true || !result.events || !result.events.length) return;
        // 关闭后订阅方在 closed 回调里退订、停表：本批剩余事件不再派发。
        for (var i = 0; i < result.events.length; i++) {
          if (!pollTimer) break;
          dispatchEvent(result.events[i]);
        }
      },
      function () {
        pollInFlight = false;
      }
    );
  }

  function hasSubscribers() {
    return seekListeners.length > 0 || controlListeners.length > 0 || closedListeners.length > 0;
  }

  function ensurePolling() {
    if (pollTimer || !hasSubscribers()) return;
    pollTimer = setInterval(tick, POLL_INTERVAL_MS);
    tick();
  }

  function stopPollingIfIdle() {
    if (pollTimer && !hasSubscribers()) {
      clearInterval(pollTimer);
      pollTimer = 0;
    }
  }

  function subscribe(listeners, callback) {
    if (typeof callback !== 'function') return function () {};
    listeners.push(callback);
    ensurePolling();
    return function () {
      var at = listeners.indexOf(callback);
      if (at >= 0) listeners.splice(at, 1);
      stopPollingIfIdle();
    };
  }

  api.onMusicWidgetSeek = function (callback) {
    return subscribe(seekListeners, callback);
  };
  api.onMusicWidgetControl = function (callback) {
    return subscribe(controlListeners, callback);
  };
  api.onMusicWidgetClosed = function (callback) {
    return subscribe(closedListeners, callback);
  };
})();
