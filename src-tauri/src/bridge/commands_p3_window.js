// P3 窗口 UX + 桌面歌词补丁（Tauri 版）。
//
// 本文件由 `src-tauri/src/bridge/mod.rs` 拼在生成脚本（shim.js）和 commands.js 之后，
// 主窗口与桌面歌词窗口**共用同一份**注入脚本（歌词窗口的 initialization_script 也是
// `bridge::shim_for(...)`，见 `src-tauri/src/p3/window.rs`）。按 `location.pathname`
// 分两条路：
//   主窗口   —— 覆写 `window.desktopWindow` 上的 P3 窗口/桌面模式/歌词桥项；
//   歌词窗口 —— 补 `window.desktopOverlay`（public/desktop-lyrics.html 只认它），
//               并暴露 `__mineradioDesktopLyricsPushState` 给 Rust 用 eval 推状态。
//
// ## 事件广播为什么用轮询（任务允许的方案 a）
//
// Electron 版靠 `ipcRenderer.on` 收 `mineradio-desktop-lyrics-lock-state` 等广播。
// Tauri 这边 `window.__TAURI_INTERNALS__` 只暴露 invoke / transformCallback 之类的
// 内部通道，没有现成的 listen/emit；`plugin:event|listen` 能走通，但要额外的 ACL 和
// 事件 id 生命周期（见 commands.js 里 onSpotifyOAuthUrl 的写法），为三条状态开通道
// 不划算。所以这里用一个 80ms 的 `setInterval` 调 `desktop_bridge_state`（Rust 侧把
// 控制器 hover / 歌词 enabled / 歌词 locked 一次算好），JS 与上一帧 diff，变化才回调。
//
// - 间隔 80ms：Electron 主进程的控制器轮询是 60ms、commands.js 的窗口状态回查是
//   120ms，取中间值 —— hover 反馈不迟滞，空闲时每秒 12 次 invoke 可忽略。
// - 第一帧只建基线不回调：订阅函数可能晚于真实状态变化注册，不能补放旧事件
//   （Electron 的 on() 也只在后续变化时回调）。
// - 三个订阅共用一个定时器；最后一个取消后停表，没订阅就不轮询。
// - 订阅函数都返回取消函数（与 Electron preload 一致）。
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

  // 命令本身失败（ACL / 参数）不该把页面的 .catch 之外再抛一层，统一折成 Electron
  // 那套 `{ok:false,error}` 形状。
  function call(command, args) {
    try {
      return invoke(command, args).catch(failure);
    } catch (error) {
      return Promise.resolve(failure(error));
    }
  }

  var path = typeof location !== 'undefined' && location.pathname ? location.pathname : '';

  // =====================================================================
  // 桌面歌词窗口：window.desktopOverlay
  // =====================================================================
  //
  // public/desktop-lyrics.html 里每个调用都带 `window.desktopOverlay &&` 守卫，
  // 方法签名照 desktop/overlay-preload.js：
  //   onLyricsState(cb)            ← 'mineradio-desktop-lyrics-state'
  //   setLyricsPointerCapture(b)   → invoke mineradio-desktop-lyrics-set-pointer-capture
  //   setLyricsHotBounds(bounds)   → invoke mineradio-desktop-lyrics-set-hot-bounds
  //   setLyricsLockState(locked)   → invoke mineradio-desktop-lyrics-set-lock-state
  //   moveLyricsBy(dx, dy)         → invoke mineradio-desktop-lyrics-move-by
  //   closeLyrics()                → invoke mineradio-desktop-lyrics-set-enabled(false)
  if (path.indexOf('/desktop-lyrics.html') >= 0) {
    var lyricListeners = [];
    var lastLyricsState = null;

    function fanoutLyricsState(payload) {
      lastLyricsState = payload;
      var listeners = lyricListeners.slice();
      for (var i = 0; i < listeners.length; i++) {
        try {
          listeners[i](payload);
        } catch (_) {
          // 一个订阅方抛错不拖死其他订阅方（与 commands.js 的窗口状态广播一致）。
        }
      }
    }

    window.desktopOverlay = {
      onLyricsState: function (callback) {
        if (typeof callback !== 'function') return function () {};
        lyricListeners.push(callback);
        // 页面是「先注册 onLyricsState、后解析 ?state=」，所以这里不主动补放；
        // 但如果我们已经收到过推送（重载/热更新场景），补一帧当前状态更稳。
        if (lastLyricsState) {
          try {
            callback(lastLyricsState);
          } catch (_) {}
        }
        return function () {
          var at = lyricListeners.indexOf(callback);
          if (at >= 0) lyricListeners.splice(at, 1);
        };
      },
      setLyricsPointerCapture: function (active) {
        return call('desktop_lyrics_set_pointer_capture', { active: active === true });
      },
      setLyricsHotBounds: function (bounds) {
        return call('desktop_lyrics_set_hot_bounds', {
          bounds: bounds && typeof bounds === 'object' ? bounds : null,
        });
      },
      setLyricsLockState: function (locked) {
        return call('desktop_lyrics_set_lock_state', { locked: locked === true });
      },
      moveLyricsBy: function (dx, dy) {
        return call('desktop_lyrics_move_by', {
          dx: Number(dx) || 0,
          dy: Number(dy) || 0,
        });
      },
      closeLyrics: function () {
        return call('set_desktop_lyrics_enabled', { enabled: false });
      },
    };

    // Rust 侧 `push_lyrics_state()` 通过 eval 调这个函数推完整状态（payload 形状与
    // Electron 的 sendState 相同：text/progress/playing/size/opacity/y/clickThrough/colors…）。
    window.__mineradioDesktopLyricsPushState = function (state) {
      fanoutLyricsState(state);
    };
    return;
  }

  // =====================================================================
  // 主窗口：window.desktopWindow
  // =====================================================================
  var api = window.desktopWindow;
  if (!api) return;

  // ---- 轮询 + diff（三条订阅共用）----
  var POLL_INTERVAL_MS = 80;
  var hoverListeners = [];
  var lyricsEnabledListeners = [];
  var lyricsLockListeners = [];
  var pollTimer = 0;
  // 上一帧；null 表示还没拿到基线（这一帧只建基线，不回调）。
  var baseline = null;

  function emit(listeners, argument) {
    var snapshot = listeners.slice();
    for (var i = 0; i < snapshot.length; i++) {
      try {
        snapshot[i](argument);
      } catch (_) {
        // 同上：订阅方抛错不影响其他订阅方，也不能中断轮询。
      }
    }
  }

  function applySnapshot(snapshot) {
    if (!snapshot || typeof snapshot !== 'object') return;
    var lyrics = snapshot.lyrics || {};
    var controller = snapshot.controller || {};
    var enabled = lyrics.enabled === true;
    var locked = lyrics.locked === true;
    var hover = controller.hover === true;
    if (baseline) {
      // Electron 广播的 payload 形状：'...enabled-state' → {enabled}，
      // '...lock-state' → {locked}，'...controller-hover' → 布尔。
      if (enabled !== baseline.enabled) emit(lyricsEnabledListeners, { enabled: enabled });
      if (locked !== baseline.locked) emit(lyricsLockListeners, { locked: locked });
      if (hover !== baseline.hover) emit(hoverListeners, hover);
    }
    baseline = { enabled: enabled, locked: locked, hover: hover };
  }

  function tick() {
    if (!pollTimer) return;
    invoke('desktop_bridge_state').then(applySnapshot).catch(function () {});
  }

  function hasSubscribers() {
    return (
      hoverListeners.length > 0 ||
      lyricsEnabledListeners.length > 0 ||
      lyricsLockListeners.length > 0
    );
  }

  function ensurePolling() {
    if (pollTimer || !hasSubscribers()) return;
    pollTimer = setInterval(tick, POLL_INTERVAL_MS);
    // 立刻采一帧建基线，免得第一次变化要等 80ms 才被看见。
    tick();
  }

  function stopPollingIfIdle() {
    if (pollTimer && !hasSubscribers()) {
      clearInterval(pollTimer);
      pollTimer = 0;
      baseline = null;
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

  // ---- 窗口控制（desktop/ipc-window-controls.js）----
  // 注意 toggleMaximize 的名字有历史包袱：Electron 的
  // `desktop-window-toggle-maximize` 实际走 toggleFullscreen(win)，Rust 侧照抄。
  api.toggleMaximize = function () {
    return call('toggle_maximize');
  };
  api.exitFullscreenWindowed = function () {
    return call('exit_fullscreen_windowed');
  };
  // desktop-window-restore：只从最小化恢复（Electron 的 win.restore()）。
  api.restore = function () {
    return call('restore_window');
  };
  // 圆角只做状态记录 + 自绘前端；preload 里是 `Number(radius) || 0`。
  api.setWindowCornerRadius = function (radius) {
    return call('set_window_corner_radius', { radius: Number(radius) || 0 });
  };

  // ---- 桌面控制器 / 软件锁（desktop/ipc-desktop-mode.js）----
  api.setDesktopSoftwareLocked = function (locked) {
    return call('set_desktop_software_locked', { locked: locked === true });
  };
  api.setDesktopControllerZone = function (zone) {
    // 对应 preload 的 `{x: Number(zone.x)||0, y, width, height}`；null 也要能来。
    var rect = zone && typeof zone === 'object' ? zone : { x: 0, y: 0, width: 0, height: 0 };
    return call('set_desktop_controller_zone', {
      zone: {
        x: Number(rect.x) || 0,
        y: Number(rect.y) || 0,
        width: Number(rect.width) || 0,
        height: Number(rect.height) || 0,
      },
    });
  };
  api.updateDesktopPointerRoute = function (route) {
    var payload = route && typeof route === 'object' ? route : {};
    return call('update_desktop_pointer_route', {
      route: {
        overSoftwareUi: payload.overSoftwareUi === true,
        overDesktopControls: payload.overDesktopControls === true,
      },
    });
  };
  api.requestDesktopKeyboardFocus = function (reason) {
    // preload：String(reason||'renderer-pointerdown').slice(0, 80)，Rust 侧再截一次。
    return call('request_desktop_keyboard_focus', {
      reason: String(reason || 'renderer-pointerdown').slice(0, 80),
    });
  };
  // 回调参数是布尔（Electron preload 里 `callback(over === true)`）。
  api.onDesktopControllerHover = function (callback) {
    return subscribe(hoverListeners, callback);
  };

  // ---- 桌面歌词：主窗侧（desktop/main.js:4832-4887）----
  api.setDesktopLyricsEnabled = function (enabled, payload) {
    return call('set_desktop_lyrics_enabled', {
      enabled: !!enabled,
      payload: payload && typeof payload === 'object' ? payload : {},
    });
  };
  api.updateDesktopLyrics = function (payload) {
    return call('update_desktop_lyrics', {
      payload: payload && typeof payload === 'object' ? payload : {},
    });
  };
  // 回调收 {enabled} / {locked}（与 Electron 广播一致）。
  api.onDesktopLyricsEnabledState = function (callback) {
    return subscribe(lyricsEnabledListeners, callback);
  };
  api.onDesktopLyricsLockState = function (callback) {
    return subscribe(lyricsLockListeners, callback);
  };
})();
