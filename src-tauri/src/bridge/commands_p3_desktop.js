// 整桌模式（P4-6）的桌面桥：把渲染端 `desktopWindow.*` 的整桌模式调用接到 Rust
// `p3::desktop`（`src-tauri/src/p3/desktop.rs`）。
//
// ## 为什么单独一个文件
//
// 这个文件在 `bridge/mod.rs` 的拼装顺序里排在 `commands_p3_wpe.js` /
// `commands_p3_misc.js` **之后**，职责是「覆写」那两个文件里的同形降级实现：
// P3 阶段 `setWallpaperMode` 固定回 `WALLPAPER_PLATFORM_UNSUPPORTED`，
// `setDesktopIconsVisible` 回静态假 status、`updateDesktopIconShields` 丢弃矩形，
// `onWallpaperModeState` 轮询到的也是「未实现」状态。P4-6 有了真实现后必须改道。
//
// 被覆写的 6 个方法（其余整桌模式方法在 `commands_p3_window.js` 里，且已有真实现，
// **不要**在这里重复定义）：
//
// - `setWallpaperMode(enabled, payload)`      → `desktop_mode_set`
// - `updateWallpaperMode(payload)`            → `desktop_mode_update`
// - `getWallpaperModeStatus()`                → `desktop_mode_status`（与壁纸状态合并）
// - `onWallpaperModeState(callback)`          → 轮询合并后的 status（非事件通道）
// - `setDesktopIconsVisible(visible)`         → `desktop_mode_set_icons_visible`
// - `updateDesktopIconShields(payload)`       → `desktop_mode_update_icon_shields`
//
// 已经由 `commands_p3_window.js` 覆写并为真的：`setDesktopSoftwareLocked`、
// `setDesktopControllerZone`、`updateDesktopPointerRoute`、`requestDesktopKeyboardFocus`、
// `onDesktopControllerHover`。指针路由/软件锁的实时状态由 Rust 的 60ms 轮询线程
// （`p3/desktop.rs::start_pointer_poll`）读取 `desktop_bridge_state` 后决定鼠标穿透。
//
// ## 为什么仍然是轮询
//
// 与 `commands_p3_wpe.js` 同一个理由：`window.__TAURI_INTERNALS__` 只暴露
// invoke/transformCallback，开 `plugin:event|listen` 需要额外 ACL 与事件 id 生命周期。
// 这里 200ms 轮询一次 `desktop_mode_status`，两帧 diff 后才回调；第一帧只建基线。
//
// ## 非 desktop backdrop 保持原样
//
// `payload.backdrop === 'mineradio'`（应用内 backdrop）不属于整桌模式，直接转给
// `commands_p3_wpe.js` 留下的旧实现，保证行为不变。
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

  // 与其它 bridge 文件一致：命令失败折成 Electron 的 `{ok:false,error}`，不额外抛。
  function call(command, args) {
    try {
      return invoke(command, args).catch(failure);
    } catch (error) {
      return Promise.resolve(failure(error));
    }
  }

  // Electron preload 普遍写 `payload || {}`：非普通对象一律当空对象。
  function payloadObject(payload) {
    return payload && typeof payload === 'object' ? payload : {};
  }

  // 渲染端的整桌模式/壁纸模式 payload 都带 `backdrop`；缺省就是 'desktop'
  // （见 desktop/preload.js 的 setWallpaperMode 注释与 main.js:5016-5057）。
  function isDesktopBackdrop(payload) {
    return payloadObject(payload).backdrop !== 'mineradio';
  }

  var api = typeof window !== 'undefined' ? window.desktopWindow : null;
  if (!api || typeof api !== 'object') return;

  // 先抓住 wpe 文件的降级实现，非 desktop backdrop / 失败时回退用。
  var previousSetWallpaperMode =
    typeof api.setWallpaperMode === 'function' ? api.setWallpaperMode :
      function () { return Promise.resolve({ ok: false, error: 'WALLPAPER_PLATFORM_UNSUPPORTED' }); };
  var previousUpdateWallpaperMode =
    typeof api.updateWallpaperMode === 'function' ? api.updateWallpaperMode :
      function () { return Promise.resolve({ ok: true, enabled: false, interactive: false, status: {} }); };
  var previousGetWallpaperModeStatus =
    typeof api.getWallpaperModeStatus === 'function' ? api.getWallpaperModeStatus :
      function () { return Promise.resolve({ ok: false, status: null }); };

  // =====================================================================
  // 整桌模式开关：mineradio-wallpaper-set-enabled
  // =====================================================================
  //
  // Electron 语义（desktop/ipc-desktop-mode.js）：
  //   enabled=true  → 快照窗口 → 进入覆盖层/图标层托管 → `{ok:true,enabled:true,interactive,status}`
  //   enabled=false → 还原 → `{ok:true,enabled:false,status}`
  // 失败时 `{ok:false,enabled:false,error,status}`，渲端用 error 前缀选文案。
  api.setWallpaperMode = function (enabled, payload) {
    var body = payloadObject(payload);
    if (!isDesktopBackdrop(body)) {
      return previousSetWallpaperMode.call(api, enabled, body);
    }
    return call('desktop_mode_set', {
      enabled: enabled === true,
      payload: body,
    });
  };

  // mineradio-wallpaper-update：桌面模式下 Electron 只更新指针/图标盾形等参数，
  // 不重建层，这里刷新一次 status 即可。
  api.updateWallpaperMode = function (payload) {
    var body = payloadObject(payload);
    if (!isDesktopBackdrop(body)) {
      return previousUpdateWallpaperMode.call(api, body);
    }
    return call('desktop_mode_update', { payload: body });
  };

  // =====================================================================
  // 状态查询：mineradio-wallpaper-get-status
  // =====================================================================
  //
  // 渲染端 applyDesktopWallpaperRuntimeStatus() 吃的是「getStatus 结果 + recoveryTray
  // 等字段」，缺字段就按 Electron 的 phase 推导。桌面模式启用时以 Rust 的
  // desktop_mode_status 为主，只补壁纸运行时（WPE）独有的字段。
  function mergeStatus(wallpaperResult, desktopResult) {
    var wallpaperStatus = (wallpaperResult && wallpaperResult.status) || {};
    var desktopStatus = (desktopResult && desktopResult.status) || null;
    if (!desktopStatus) return wallpaperResult;
    return {
      ok: true,
      status: Object.assign({}, wallpaperStatus, desktopStatus),
      desktop: desktopStatus.enabled === true,
    };
  }

  api.getWallpaperModeStatus = function () {
    return Promise.all([
      previousGetWallpaperModeStatus.call(api),
      call('desktop_mode_status'),
    ]).then(function (results) {
      return mergeStatus(results[0], results[1]);
    }).catch(function () {
      return previousGetWallpaperModeStatus.call(api);
    });
  };

  // =====================================================================
  // 桌面图标显隐：mineradio-full-desktop-set-icons-visible
  // =====================================================================
  //
  // 覆盖目标：
  //   - `commands_p3_misc.js` 的静态降级（回假 status，图标按钮永远显示一个假状态）；
  //   - `commands_p3_window.js` 没有它。
  // 渲染端用 `typeof api.setDesktopIconsVisible === 'function'` 判断按钮可用，保留定义。
  // 返回结构与 Electron 一致：`{ok,enabled,interactive,desktopIconsVisible,error?,status}`。
  api.setDesktopIconsVisible = function (visible) {
    return call('desktop_mode_set_icons_visible', { visible: visible !== false });
  };

  // =====================================================================
  // 图标 hover 排斥矩形：mineradio-full-desktop-icon-shields
  // =====================================================================
  //
  // Electron 是 `ipcRenderer.send`（无返回值）：payload = `{enabled, interactive, rects, viewport}`，
  // 只有桌面模式 interactive 时 rects 才有效，否则清空。Rust 侧做清洗（裁视口、最多 64 个）。
  api.updateDesktopIconShields = function (payload) {
    invoke('desktop_mode_update_icon_shields', {
      payload: payloadObject(payload),
    }).catch(function () {
      // send 语义：失败只吞掉，不打扰渲染端。
    });
    return undefined;
  };

  // =====================================================================
  // 订阅：mineradio-wallpaper-runtime-state（轮询版）
  // =====================================================================
  //
  // Electron 是主进程状态变化时广播（getStatus + `{recoveryTrayAvailable,escapeShortcut}`）。
  // 桌面模式下广播内容就是 Rust 的 status，所以这里轮询合并后的 status 做 diff。
  var POLL_INTERVAL_MS = 200;
  var pollTimer = 0;
  var modeListeners = [];
  var modeBaseline = null; // JSON 签名；第一帧只建基线

  function signature(value) {
    try {
      return JSON.stringify(value);
    } catch (_) {
      return '';
    }
  }

  function fanout(listeners, value) {
    var snapshot = listeners.slice();
    for (var i = 0; i < snapshot.length; i++) {
      try {
        snapshot[i](value);
      } catch (_) {
        // 一个订阅方抛错不拖死其他。
      }
    }
  }

  function currentStatus() {
    return call('desktop_mode_status').then(function (desktopResult) {
      var desktopStatus = desktopResult && desktopResult.status ? desktopResult.status : null;
      if (!desktopStatus) return null;
      if (desktopStatus.enabled === true) return desktopStatus;
      // 桌面模式未启用：把壁纸模式自己的状态也合进来（渲染端切回普通窗口时要用）。
      return previousGetWallpaperModeStatus.call(api).then(function (wallpaperResult) {
        return mergeStatus(wallpaperResult, desktopResult).status;
      });
    });
  }

  function tick() {
    if (modeListeners.length === 0) return;
    currentStatus()
      .then(function (status) {
        if (!status) return;
        var next = signature(status);
        if (modeBaseline === null) {
          modeBaseline = next;
          return;
        }
        if (next !== modeBaseline) {
          modeBaseline = next;
          fanout(modeListeners, status);
        }
      })
      .catch(function () {
        // 窗口销毁瞬间 invoke 会失败，忽略这一帧。
      });
  }

  function ensurePolling() {
    if (pollTimer || modeListeners.length === 0) return;
    pollTimer = setInterval(tick, POLL_INTERVAL_MS);
    tick();
  }

  function stopPollingIfIdle() {
    if (pollTimer && modeListeners.length === 0) {
      clearInterval(pollTimer);
      pollTimer = 0;
      modeBaseline = null;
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

  // 覆盖 wpe 文件里轮询 `wallpaper_mode_status` 的降级订阅：桌面模式字段来自 Rust。
  api.onWallpaperModeState = function (callback) {
    return subscribe(modeListeners, callback);
  };
})();
