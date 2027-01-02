// P3 杂项桥项补丁：托盘 / 单实例 / 全局热键 / 苹果音乐探测 / 桌面模式降级。
//
// 对应 Rust 命令在 `src-tauri/src/p3/misc.rs`，channel 名以 Electron 的
// `desktop/preload.js` + `desktop/main.js` 为准；这些命令需要在
// `src-tauri/src/main.rs` 的 `generate_handler!` 里注册、并在 `setup` 末尾调用
// `p3::misc::init(app.handle())` 后才会生效（单实例锁与关闭拦截在 init 里挂）。
//
// 与 Electron 原实现的对照（`desktop/preload.js`）：
//   apple-music-request                       → POST /api/apple-music/request（本地服务的 companion 驱动；不是 Tauri 命令）
//   mineradio-hotkeys-configure-global        → p3_misc_configure_global_hotkeys（Win32 RegisterHotKey）
//   mineradio-global-hotkey（事件）           → Rust 宿主窗口 WM_HOTKEY emit 的同名事件
//   mineradio-full-desktop-set-icons-visible  → p3_misc_set_desktop_icons_visible（桌面模式归 P3-7，降级形状）
//   mineradio-full-desktop-icon-shields       → p3_misc_update_icon_shields（同上）
//   desktop-window-set-close-behavior         → set_close_behavior + p3_misc_tray_sync（托盘联动）
//
// 约束和 `commands.js` 一样：拿不到 Tauri 内部通道时什么都不做，让占位桥照原样返回
// NOT_IMPLEMENTED。没有 @tauri-apps/api 可用，只通过 `window.__TAURI_INTERNALS__.invoke`。
(function () {
  'use strict';

  var internals = typeof window !== 'undefined' ? window.__TAURI_INTERNALS__ : null;
  var api = typeof window !== 'undefined' ? window.desktopWindow : null;
  if (!api || !internals || typeof internals.invoke !== 'function') return;

  function invoke(command, args) {
    return internals.invoke(command, args || {});
  }

  // 与 commands_p3_system.js 一致的折错：一次请求/一次响应，失败折成 { ok:false, error }。
  function call(command, args) {
    return invoke(command, args || {}).catch(function (error) {
      return { ok: false, error: String(error && error.message ? error.message : error) };
    });
  }

  // 事件订阅照抄 `commands.js:149-177`（onSpotifyOAuthUrl 的写法）：
  // Tauri 2.x 的 `plugin:event|listen` 需要 `internals.transformCallback` 生成 handler id。
  function listenTauriEvent(event, handler) {
    if (typeof handler !== 'function' || typeof internals.transformCallback !== 'function') {
      return function () {};
    }
    var handlerId = internals.transformCallback(function (message) {
      try {
        handler(message && message.payload);
      } catch (_) {}
    });
    var off = function () {};
    invoke('plugin:event|listen', {
      event: event,
      target: { kind: 'Any' },
      handler: handlerId,
    })
      .then(function (eventId) {
        off = function () {
          try {
            invoke('plugin:event|unlisten', { event: event, eventId: eventId });
          } catch (_) {}
        };
      })
      .catch(function () {});
    return function () {
      try {
        off();
      } catch (_) {}
    };
  }

  // ---- 苹果音乐（C# companion 宿主，由 Rust 服务端代管）----
  // Electron: ipcRenderer.invoke('apple-music-request', String(operation||''), params||{})。
  // 现在直接 POST 本地服务端的 /api/apple-music/request：Rust 的 Companion 驱动同一个
  // C# 宿主，播放/账号/登录窗口都走那条通道。不再调 Tauri 命令 —— 两条路径会抢同一个
  // profile（一个进程在跑时另一个只会 spawn 失败）。
  api.appleMusicRequest = function (operation, params) {
    var payload = JSON.stringify({
      operation: String(operation || ''),
      params: params && typeof params === 'object' ? params : {},
    });
    if (typeof fetch !== 'function') {
      return Promise.resolve({ ok: false, error: 'runtime-unavailable' });
    }
    // 写路径守卫（http.rs `guard`）：`/api` 的非 GET 请求必须带会话头，否则 403 bad-session。
    // 这里直接从 shim 注入的 `window.__MINERADIO_SESSION__` 取，与前端 `apiJson` 同一来源。
    var headers = { 'content-type': 'application/json' };
    if (window.__MINERADIO_SESSION__) headers['x-mineradio-session'] = window.__MINERADIO_SESSION__;
    return fetch('/api/apple-music/request', {
      method: 'POST',
      headers: headers,
      body: payload,
    })
      .then(function (response) {
        return response.json();
      })
      .catch(function () {
        return { ok: false, error: 'disconnected' };
      });
  };

  // ---- 全局热键 ----
  // Electron: ipcRenderer.invoke('mineradio-hotkeys-configure-global', bindings || [])。
  // 返回 { ok:true, results:[{action,accelerator,ok,conflict?}] }，与主进程一致。
  api.configureGlobalHotkeys = function (bindings) {
    return call('p3_misc_configure_global_hotkeys', {
      bindings: Array.isArray(bindings) ? bindings : [],
    });
  };
  // Electron 主进程在热键触发时 send('mineradio-global-hotkey', { action })，这里改成 Tauri 事件。
  api.onGlobalHotkey = function (handler) {
    return listenTauriEvent('mineradio-global-hotkey', handler);
  };

  // ---- 完整桌面模式（P3-7 负责真实现；这里只补同形降级通道）----
  // Electron: ipcRenderer.invoke('mineradio-full-desktop-set-icons-visible', visible !== false)。
  // 注意：渲染层用 `typeof api.setDesktopIconsVisible === 'function'` 判断「桌面图标」按钮是否
  // 可用，所以这里必须定义；返回的 status 会被 applyDesktopWallpaperRuntimeStatus 消化。
  api.setDesktopIconsVisible = function (visible) {
    return call('p3_misc_set_desktop_icons_visible', { visible: visible !== false });
  };
  // Electron: ipcRenderer.send('mineradio-full-desktop-icon-shields', payload || {})，无返回值。
  api.updateDesktopIconShields = function (payload) {
    invoke('p3_misc_update_icon_shields', {
      payload: payload && typeof payload === 'object' ? payload : {},
    }).catch(function () {});
    return undefined;
  };

  // ---- 手势相机权限 ----
  // Electron 的 handler 校验授权后返回 {ok,expiresAt}；WebView2 弹自己的权限条，
  // 这里照形状回执，保证前端 startGestureControl 不被阻断。
  api.requestGestureCameraPermission = function () {
    return call('p3_misc_gesture_camera_request_permission');
  };

  // ---- 关闭行为 → 托盘 ----
  // Electron 的 `setCloseBehavior`（main.js:4466-4477）在同一个 handler 里改状态并调
  // `createOrUpdateTray()`。这里分两步：先走已有的 `set_close_behavior`（窗口批次实现，
  // 返回 { ok:true, behavior } 语义），成功/失败都再同步一次托盘。
  api.setCloseBehavior = function (behavior) {
    var normalized = behavior === 'tray' ? 'tray' : 'exit';
    function syncTray() {
      invoke('p3_misc_tray_sync', {
        closeBehavior: normalized,
        desktopModeEnabled: false,
      }).catch(function () {});
    }
    return invoke('set_close_behavior', { behavior: String(behavior || '') }).then(
      function (result) {
        syncTray();
        if (result && typeof result === 'object' && typeof result.behavior === 'string') {
          return result;
        }
        return { ok: true, behavior: normalized };
      },
      function (error) {
        // 行为状态没落盘也要让托盘跟上设置，避免「设置是托盘、关窗却直接退出」。
        syncTray();
        return Promise.reject(error);
      },
    );
  };
})();
