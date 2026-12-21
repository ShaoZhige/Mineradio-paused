// 手写补丁：把少数几条已经实现的桥接方法，从占位改成真通道。
//
// 它由 `bridge/mod.rs` 拼在 `shim.js` 后面。约束有两条：
//   1. 只覆写已经注册了同名 `#[tauri::command]` 的方法（清单见 src-tauri/src/commands.rs）；
//   2. 拿不到 Tauri 内部通道时**什么都不做**，让占位桥照原样返回 NOT_IMPLEMENTED ——
//      前端就能区分「没搬」和「搬了但出错」。
(function () {
  'use strict';

  var internals = typeof window !== 'undefined' ? window.__TAURI_INTERNALS__ : null;
  var api = typeof window !== 'undefined' ? window.desktopWindow : null;
  if (!api || !internals || typeof internals.invoke !== 'function') return;

  function invoke(command, args) {
    return internals.invoke(command, args || {});
  }

  // ---- 窗口控制：decorations(false) 之后系统标题栏没了，这三颗按钮是唯一入口 ----
  api.minimize = function () {
    var result = invoke('window_minimize');
    // 最小化后 WebView2 只发 blur、不发 resize：立刻回查一次 + 等系统动画落定再补一枪。
    scheduleWindowStateRefresh();
    setTimeout(scheduleWindowStateRefresh, 260);
    return result;
  };
  api.toggleFullscreen = function () {
    return invoke('window_toggle_fullscreen').then(function (result) {
      // 全屏切换后补两次状态：一次立刻（resize 可能还没来），一次等系统动画落定。
      scheduleWindowStateRefresh();
      setTimeout(scheduleWindowStateRefresh, 320);
      return result;
    });
  };
  api.close = function () { return invoke('window_close'); };

  // ---- 窗口状态上报 ----
  // 页面的 `initDesktopWindowShell()` 全靠 `onStateChange` / `getState` 才知道窗口现在
  // 是不是全屏 —— `body.desktop-fullscreen` 这个类就是从这个状态来的，而圆角正是被它
  // 收掉的。占位桥把它做成"订阅了但永不回调"，于是窗口真的全屏了、页面还在小窗状态：
  // 四角保留 20px 圆角，露出窗口后面的底色。
  //
  // Tauri 没有 Electron 的 `sendWindowState` 主动推送，这里用「窗口尺寸一变就回查」兜住：
  // 全屏 / 退出全屏 / 最大化 / 拖拽改尺寸都会触发 resize，而状态本体由 Rust 读真值。
  var stateListeners = [];
  var stateRefreshTimer = 0;
  var statePollTimer = 0;

  function readWindowState() {
    return invoke('window_get_state');
  }

  function publishWindowState() {
    readWindowState().then(function (state) {
      if (!state || typeof state !== 'object') return;
      for (var i = 0; i < stateListeners.length; i++) {
        try {
          stateListeners[i](state);
        } catch (_) {
          // 一个订阅方抛错不该拖死其他订阅方。
        }
      }
    }).catch(function () {});
  }

  // 拖窗口时 resize 会连发几十次，回查要合并；120ms 比主进程那侧的 setBounds 延迟更宽。
  function scheduleWindowStateRefresh() {
    if (stateRefreshTimer) return;
    stateRefreshTimer = setTimeout(function () {
      stateRefreshTimer = 0;
      publishWindowState();
    }, 120);
  }

  // 1s 兜底回查：最小化（含外部 ShowWindow/任务栏）、失焦、以及 P0-2 的遮挡采样都不会
  // 产生 DOM resize/focus 事件，只能靠轮询把 Rust 的窗口状态/`isOccluded` 带回来。
  // 按 1.2s Rust 采样 + 1s 轮询，遮挡状态最慢约 2.5s 落定；最小化约 1.1s 内落定。
  function ensureWindowStatePolling() {
    if (statePollTimer) return;
    statePollTimer = setInterval(scheduleWindowStateRefresh, 1000);
  }

  api.getState = function () { return readWindowState(); };
  api.onStateChange = function (callback) {
    if (typeof callback !== 'function') return function () {};
    stateListeners.push(callback);
    ensureWindowStatePolling();
    // 订阅之前窗口可能已经全屏（页面加载晚于 set_fullscreen），补一次当前的。
    readWindowState().then(callback).catch(function () {});
    return function () {
      var at = stateListeners.indexOf(callback);
      if (at >= 0) stateListeners.splice(at, 1);
    };
  };

  window.addEventListener('resize', scheduleWindowStateRefresh, { passive: true });
  // 全屏在 Windows 上不一定伴随 resize（同尺寸屏切换），退出全屏后补一枪更稳。
  window.addEventListener('focus', scheduleWindowStateRefresh, { passive: true });
  // 最小化/切走只发 blur；visibilitychange 同时兜住页面被隐藏的情况。
  window.addEventListener('blur', scheduleWindowStateRefresh, { passive: true });
  document.addEventListener('visibilitychange', scheduleWindowStateRefresh, { passive: true });

  // ---- 登录彩蛋门 ----
  api.getLoginEasterEggStatus = function () { return invoke('login_easter_egg_status'); };
  api.unlockLoginEasterEgg = function (value) {
    // 与 preload 的 `String(value || '')` 对齐：null / undefined 都变成空串。
    return invoke('login_easter_egg_unlock', { value: String(value || '') });
  };
  api.resetLoginEasterEgg = function () { return invoke('login_easter_egg_reset'); };

  // ---- 还没实现的登录窗口：删掉占位桩，让页面的能力探测走降级分支 ----
  //
  // 页面对每个平台的官方登录都是这样判断的：
  //   if (!api.isDesktop || typeof api.openNeteaseMusicLogin !== 'function') { ...降级... }
  // 而占位桥给 116 个方法统统装了一个函数壳，这个判断于是恒为「能力齐全」，
  // 页面走进一条必然失败的路 —— 表现就是「点登录，闪一下就回到未登录」。
  //
  // 删掉它们之后：
  //   · 网易云 → 退到 refreshQr()，走已经接通的 /api/login/qr/{key,create,check}；
  //   · QQ / 酷狗 → 退到手动 Cookie 面板；
  //   · Spotify → 向导明确报「没有桥」，不再假装在打开浏览器；
  //   · Apple Music → 状态标成 runtime-unavailable，按钮不再假装可用。
  //
  // `isDesktop` 必须保留：它一旦变假，整个桌面模式（标题栏、托盘、壁纸）都会退化。
  // 这也正是为什么不能「把所有未实现方法一起删掉」—— 只能删这些被 typeof 探过的。
  [
    'openNeteaseMusicLogin',
    'openQQMusicLogin',
    'openKugouMusicLogin',
    'openSpotifyMusicLogin',
    'openSpotifyAuthUrl',
    'appleMusicRequest',
  ].forEach(function (name) {
    try {
      delete api[name];
    } catch (_) {
      api[name] = undefined;
    }
  });

  // ---- 官方登录窗口（网易云 / QQ / 酷狗）----
  //
  // 上面刚删掉，这里再装回来 —— 但这次是真的：Rust 侧开一个独立 WebView2 窗口
  // 加载他们的登录页，用户在那个窗口里扫码，宿主轮询 cookie 存储等到登录态出现，
  // 关窗并把 Cookie 头交回来。对应 Electron 的 `desktop/login-windows.js`。
  //
  // **三个平台共用同一条命令**，靠 `provider` 参数区分：窗口 label、user data 目录、
  // cookie 域名过滤、优先级列表都在 Rust 侧按平台查表。
  //
  // 注意 `openNeteaseMusicLogin` 期望的返回是 `{ok, cookie}`；拿不到 cookie 时页面
  // 会抛错并显示「登录未完成」—— 这正是窗口被用户关掉时的正确表现。
  function openProviderLogin(provider) {
    return invoke('open_provider_login_window', { provider: provider });
  }
  api.openNeteaseMusicLogin = function () { return openProviderLogin('netease'); };
  api.openQQMusicLogin = function () { return openProviderLogin('qq'); };
  api.openKugouMusicLogin = function () { return openProviderLogin('kugou'); };

  // ---- Spotify：系统浏览器 + PKCE + 本机 5588 回调 ----
  //
  // 与上面三个不是同一条路：那三个开的是**应用内的 WebView2 窗口**，Spotify 必须用
  // 用户的**系统浏览器**完成授权（官方只认这条）。所以这一组是「Rust 起本机回调
  // 监听 → 拉浏览器 → 等 code → 换令牌 → 落盘」，对应 `desktop/spotify-login.js`。
  //
  // `verifySpotifyMusicSetup` 与 `clearSpotifyMusicLogin` 在占位桥里是
  // NOT_IMPLEMENTED，前端会把它当成"没有桥"，所以三个都要覆写。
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
      // 2.x 的 target 是结构化的：`Any` 表示不限窗口标签。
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

  api.openSpotifyMusicLogin = function () { return invoke('spotify_open_login'); };
  api.verifySpotifyMusicSetup = function () { return invoke('spotify_verify_setup'); };
  api.clearSpotifyMusicLogin = function () { return invoke('spotify_clear_login'); };
  api.openSpotifyAuthUrl = function (url) {
    return invoke('open_external_url', { url: String(url || '') });
  };
  api.onSpotifyOAuthUrl = function (handler) {
    return listenTauriEvent('spotify-oauth-url', handler);
  };

  // ---- 内置歌单库 ----
  // 9 条命令都在 src-tauri/src/commands.rs（实现见 src-tauri/src/playlists.rs）。
  // 方法名与参数形状照 `desktop/preload.js:72-80`：page 在桥上的名字是
  // `readBuiltInPlaylist`（IPC 通道叫 page）。失败时把 Rust 侧的错误码折成
  // Electron 主进程那套 `{ ok: false, error }` —— 前端只认这个形状。
  function invokeBuiltInPlaylist(command, args) {
    return invoke(command, args || {}).catch(function (error) {
      return { ok: false, error: String(error && error.message ? error.message : error) };
    });
  }

  api.listBuiltInPlaylists = function () {
    return invokeBuiltInPlaylist('builtin_playlists_list');
  };
  // 桥上叫 readBuiltInPlaylist；契约里的 getBuiltInPlaylistPage 是同一件事。
  api.readBuiltInPlaylist = function (id, options) {
    return invokeBuiltInPlaylist('builtin_playlist_page', {
      id: String(id || ''),
      options: options || {},
    });
  };
  api.createBuiltInPlaylist = function (name) {
    return invokeBuiltInPlaylist('builtin_playlist_create', { name: String(name || '') });
  };
  api.renameBuiltInPlaylist = function (id, name) {
    return invokeBuiltInPlaylist('builtin_playlist_rename', {
      id: String(id || ''),
      name: String(name || ''),
    });
  };
  api.deleteBuiltInPlaylist = function (id) {
    return invokeBuiltInPlaylist('builtin_playlist_delete', { id: String(id || '') });
  };
  api.addBuiltInPlaylistTrack = function (id, track) {
    return invokeBuiltInPlaylist('builtin_playlist_add_track', {
      id: String(id || ''),
      track: track || {},
    });
  };
  api.addBuiltInPlaylistTracks = function (id, tracks) {
    return invokeBuiltInPlaylist('builtin_playlist_add_tracks', {
      id: String(id || ''),
      tracks: Array.isArray(tracks) ? tracks : [],
    });
  };
  api.removeBuiltInPlaylistTrack = function (id, index) {
    return invokeBuiltInPlaylist('builtin_playlist_remove_track', {
      id: String(id || ''),
      index: Number(index),
    });
  };
  api.reorderBuiltInPlaylistTrack = function (id, fromIndex, toIndex) {
    return invokeBuiltInPlaylist('builtin_playlist_reorder_track', {
      id: String(id || ''),
      from: Number(fromIndex),
      to: Number(toIndex),
    });
  };

  // ---- 关闭行为 / 语言 / 安装器语言 / 更新页 / 重启（P3 第二批） ----
  // 对应 Electron 的 ipcMain.handle：desktop-window-get/set-close-behavior、
  // mineradio-set-locale / mineradio-installer-language / mineradio-open-update-page /
  // mineradio-restart-app。关闭行为在 Tauri 版暂无托盘，默认值见 src-tauri/src/commands.rs。
  api.getCloseBehavior = function () {
    return invoke('get_close_behavior');
  };
  api.setCloseBehavior = function (behavior) {
    return invoke('set_close_behavior', { behavior: String(behavior || '') });
  };
  api.setLocale = function (locale) {
    return invoke('set_locale', { lang: String(locale || '') });
  };
  api.installerLanguage = function () {
    return invoke('installer_language');
  };
  api.openUpdatePage = function (url) {
    return invoke('open_update_page', { url: String(url || '') });
  };
  api.restartApp = function () {
    return invoke('restart_app');
  };

  // ---- 歌词缓存（P3 第二批） ----
  // 与 Electron 的 `mineradio-cache-read-lyric` / `mineradio-cache-write-lyric` 对等：
  // 返回 `{ok,hit,payload,cachedAt}` / `{ok,error}`，路径与 sha256 文件名的算法见
  // `src-tauri/src/lyric_cache.rs`（与 `desktop/cache-settings.js` 完全一致）。
  api.readLyricCache = function (key) {
    return invoke('lyric_cache_read', { key: String(key || '') });
  };
  api.writeLyricCache = function (key, payload) {
    return invoke('lyric_cache_write', {
      key: String(key || ''),
      payload: payload && typeof payload === 'object' ? payload : null,
    });
  };

  // ---- 拖动 ----
  // 前端为 Electron 写的 `-webkit-app-region: drag` 在 WebView2 里不生效（那是
  // Electron 主进程的私有实现）。Tauri 认 `data-tauri-drag-region`，这里在页面
  // 结构就绪后补上属性。用 `deep`：标题栏自身 `pointer-events: none`，真正的
  // 命中目标是子元素 `.desktop-drag-region`；而按钮是 <button>，Tauri 的脚本会
  // 自己跳过可点击元素，所以 `deep` 不会把最小化/关闭也变成拖动区。
  function markDragRegions() {
    var bar = document.getElementById('desktop-titlebar');
    if (!bar) return;
    bar.setAttribute('data-tauri-drag-region', 'deep');
    var region = bar.querySelector('.desktop-drag-region');
    if (region) region.setAttribute('data-tauri-drag-region', 'deep');
    // 窗口被前端搬去全屏工具行或桌面模式 dock 时，标题栏会整条隐藏，
    // 那两种状态下不再需要拖动区。
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', markDragRegions, { once: true });
  } else {
    markDragRegions();
  }
})();
