// 手写补丁：文件对话框 / 登录清理 / 本地曲库 / FX 自动存档。
//
// 它由 `bridge/mod.rs` 拼在 `shim.js` 后面（顺序：命令补丁 → system → window → files）。
// 约束和 `commands.js` 一样：
//   1. 只覆写已经注册了同名 `#[tauri::command]` 的方法（实现见 `src-tauri/src/p3/files.rs`）；
//   2. 拿不到 Tauri 内部通道时什么都不做，让占位桥照原样返回 NOT_IMPLEMENTED。
//
// 与 Electron 原实现的对照（`desktop/main.js` 的 ipcMain.handle）：
//   mineradio-netease-music-clear-login      → clear_netease_music_login
//   mineradio-qq-music-clear-login           → clear_qq_music_login
//   mineradio-kugou-music-clear-login        → clear_kugou_music_login
//   mineradio-qishui-music-clear-login       → clear_qishui_music_login（优先复用服务端 /api/qishui/logout）
//   mineradio-export-login-cookie            → export_login_cookie
//   mineradio-export-json-file               → export_json_file
//   mineradio-import-json-file               → import_json_file
//   mineradio-playlist-export-file           → export_playlist_file
//   mineradio-playlist-import-file           → import_playlist_file + 内置歌单命令（建单/加曲/回滚）
//   mineradio-cache-choose-directory         → choose_cache_directory
//   mineradio-local-library-list             → list_local_music_library
//   mineradio-local-library-lyric            → read_local_music_lyric
//   mineradio-local-library-authorize/import → import_local_music_files（WebView2 拿不到 File 路径 → 原生对话框）
//   mineradio-local-library-changed          → on_local_music_library_changed（Rust 轮询 watcher + 事件）
//   mineradio-current-fx-autosave-read-sync  → 回环 HTTP GET /p3/fx-autosave/read
//   mineradio-current-fx-autosave-save-sync  → 回环 HTTP POST /p3/fx-autosave/save
//   mineradio-current-fx-autosave-save       → save_current_fx_autosave
(function () {
  'use strict';

  var internals = typeof window !== 'undefined' ? window.__TAURI_INTERNALS__ : null;
  var api = typeof window !== 'undefined' ? window.desktopWindow : null;
  if (!api || !internals || typeof internals.invoke !== 'function') return;

  function invoke(command, args) {
    return internals.invoke(command, args || {});
  }

  // Electron 主进程把所有失败折成 `{ ok: false, error }`，前端只认这个形状
  // （见 desktop/main.js 各个 ipcMain.handle 的 catch 分支）。Rust 命令直接返回
  // `Result<Value, String>` 时 invoke() 会 reject，这里统一折回。
  function fail(error) {
    return { ok: false, error: String(error && error.message ? error.message : error) };
  }

  function call(command, args) {
    return invoke(command, args || {}).catch(fail);
  }

  function plainObject(value) {
    return value && typeof value === 'object' && !Array.isArray(value) ? value : {};
  }

  function finiteCount(value) {
    var number = Number(value);
    return Number.isFinite(number) && number > 0 ? number : 0;
  }

  // ---- 事件订阅：与 commands.js 的 listenTauriEvent 同一套 ----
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

  // ==========================================================================
  // 登录清理
  // ==========================================================================
  // Electron 版是 `session.fromPartition(partition).clearStorageData(...)`：清的是那个
  // 登录窗口分区的 cookie/localstorage/indexeddb/cachestorage。Tauri 版没有按 provider
  // 隔离的 WebView2 profile —— 登录窗口和主窗口共用同一个 user data 目录 —— 所以这里
  // 按域名清 cookie（Rust 侧 `window.cookies()` 过滤后逐条 `delete_cookie`）。
  // 偏差：localStorage/indexedDB 是页面级 API，没有跨窗口清理入口，见交付报告。
  api.clearNeteaseMusicLogin = function () {
    return call('clear_netease_music_login');
  };
  api.clearQQMusicLogin = function () {
    return call('clear_qq_music_login');
  };
  api.clearKugouMusicLogin = function () {
    return call('clear_kugou_music_login');
  };
  // Electron 版做两件事：清二维码登录的内存槽 + 把 cookie/token 文件截空（保留文件）。
  // 内存槽在服务端进程（mineradio-server 的 qishui_qr_slot），主服务已有
  // `/api/qishui/logout` 同时清槽 + 截文件，直接复用；服务端不可用时退回 Rust 纯文件截断。
  api.clearQishuiMusicLogin = function () {
    // 写路径守卫（http.rs `guard`）：`/api` 的非 GET 请求必须带会话头，否则 403 bad-session
    // 会一直落到下面的 Tauri 文件截断兜底（清不掉服务端二维码槽）。
    var headers = { 'Content-Type': 'text/plain' };
    if (window.__MINERADIO_SESSION__) headers['x-mineradio-session'] = window.__MINERADIO_SESSION__;
    return fetch('/api/qishui/logout', {
      method: 'POST',
      headers: headers,
      body: '',
    })
      .then(function (response) {
        if (!response.ok) throw new Error('HTTP ' + response.status);
        return { ok: true };
      })
      .catch(function () {
        return call('clear_qishui_music_login');
      });
  };

  // ==========================================================================
  // 登录 cookie 导出
  // ==========================================================================
  // 对应 desktop/main.js 的登录 cookie 导出：按 provider 找第一个非空 cookie 文件，
  // 写进 userData/exports/<标签>_登录cookie.txt，返回 `{ ok: true, filePath }`。
  // 偏差：Electron 的凭据是 AES-GCM/DPAPI 加密 envelope（credential-store.js），本 crate
  // 没有这两个依赖，解不开时返回 `{ ok: false, error: 'COOKIE_EXPORT_ENCRYPTED_UNSUPPORTED' }`。
  api.exportLoginCookie = function (provider) {
    return call('export_login_cookie', { provider: String(provider || '') });
  };

  // ==========================================================================
  // JSON 存档 / 歌单文件
  // ==========================================================================
  // exportJsonFile 的 payload 形状（desktop/main.js:4535）：
  //   { defaultName?, text?, data? } —— text 不是字符串时用 data 序列化（2 空格缩进）。
  api.exportJsonFile = function (payload) {
    var data = plainObject(payload);
    var text;
    if (typeof data.text === 'string') {
      text = data.text;
    } else {
      try {
        text = JSON.stringify(data.data || {}, null, 2);
      } catch (_) {
        text = '{}';
      }
    }
    return call('export_json_file', {
      defaultName: typeof data.defaultName === 'string' ? data.defaultName : '',
      text: text,
    });
  };
  api.importJsonFile = function () {
    return call('import_json_file');
  };

  // exportPlaylistFile：Electron 主进程自己 buildTransferPayload（用 sanitizeTrack 洗字段、
  // 去重、跳过 local 曲目），所以这里只把 name/tracks 原样送过去，Rust 侧用
  // crate::playlists::sanitize_track/track_identity 做同一套清洗并写文件。
  api.exportPlaylistFile = function (payload) {
    var data = plainObject(payload);
    return call('export_playlist_file', {
      name: typeof data.name === 'string' ? data.name : '',
      tracks: Array.isArray(data.tracks) ? data.tracks : [],
    });
  };

  // importPlaylistFile：Electron 主进程在同一个 handler 里「读文件 → 解析 → 建歌单 →
  // 批量加曲 → 一个都没加进去就把刚建的空歌单删掉」。Rust 只搬了前两步（对话框 + 解析，
  // 因为内置歌单命令已经有主），这里把后半段编排补回来，返回形状与 JS 完全一致：
  //   { ok: true, playlist, added, duplicate, overflow, skippedLocal, skippedInvalid,
  //     skippedDuplicate, filePath }
  //   { ok: false, error: 'PLAYLIST_TRANSFER_NOTHING_ADDED', duplicate, overflow, skippedLocal, filePath }
  // 取消：{ ok: false, canceled: true }；解析失败：解析器自己的 `{ ok:false, error, ... }`。
  api.importPlaylistFile = function () {
    return call('import_playlist_file').then(function (parsed) {
      if (!parsed || parsed.ok !== true) return parsed;
      var tracks = Array.isArray(parsed.tracks) ? parsed.tracks : [];
      var filePath = typeof parsed.filePath === 'string' ? parsed.filePath : '';
      var skippedLocal = finiteCount(parsed.skippedLocal);
      var skippedInvalid = finiteCount(parsed.skippedInvalid);
      var skippedDuplicate = finiteCount(parsed.skippedDuplicate);
      if (!tracks.length) {
        return {
          ok: false,
          error: 'PLAYLIST_TRANSFER_EMPTY',
          skippedLocal: skippedLocal,
          skippedInvalid: skippedInvalid,
          skippedDuplicate: skippedDuplicate,
          filePath: filePath,
        };
      }
      return invoke('builtin_playlist_create', { name: String(parsed.name || '') }).then(function (created) {
        if (!created || created.ok === false) {
          return created && created.ok === false
            ? created
            : { ok: false, error: 'PLAYLIST_TRANSFER_PLAYLIST_CREATE_FAILED', filePath: filePath };
        }
        var playlist = created.playlist || null;
        var id = String((playlist && playlist.id) || '');
        if (!id) {
          return { ok: false, error: 'PLAYLIST_TRANSFER_PLAYLIST_CREATE_FAILED', filePath: filePath };
        }
        return invoke('builtin_playlist_add_tracks', {
          id: id,
          tracks: tracks,
        }).then(function (added) {
          var result = added && typeof added === 'object' ? added : {};
          var addedCount = Number(result.added || 0);
          if (result.ok === false || addedCount === 0) {
            // 一个都没加进去：把刚建的空歌单删掉，别在歌单列表里留垃圾（JS 同语义）。
            return invoke('builtin_playlist_delete', { id: id })
              .catch(function () {})
              .then(function () {
                return {
                  ok: false,
                  error: 'PLAYLIST_TRANSFER_NOTHING_ADDED',
                  duplicate: Number(result.duplicate || 0),
                  overflow: Number(result.overflow || 0),
                  skippedLocal: skippedLocal,
                  filePath: filePath,
                };
              });
          }
          return {
            ok: true,
            playlist: result.playlist || playlist,
            added: addedCount,
            duplicate: Number(result.duplicate || 0),
            overflow: Number(result.overflow || 0),
            skippedLocal: skippedLocal,
            skippedInvalid: skippedInvalid,
            skippedDuplicate: skippedDuplicate,
            filePath: filePath,
          };
        });
      });
    }).catch(function (error) {
      // 内置歌单命令被 ACL/权限拒绝时 invoke() 会 reject；Electron 的 handler 从不会让
      // Promise 失败，这里折回同形 `{ ok: false, error }`。
      return fail(error);
    });
  };

  // ==========================================================================
  // 缓存目录选择
  // ==========================================================================
  // Electron：dialog.showOpenDialog({ properties: ['openDirectory', 'createDirectory'] })，
  // 取消 `{ ok:true, canceled:true }`，成功 `{ ok:true, canceled:false, rootPath }`。
  api.chooseCacheDirectory = function () {
    return call('choose_cache_directory');
  };

  // ==========================================================================
  // 本地曲库
  // ==========================================================================
  api.listLocalMusicLibrary = function () {
    // 先确保回环媒体服务器已绑定，否则返回的 localUrl 里端口是 0。
    return invoke('p3_files_ensure_loopback')
      .catch(function () {})
      .then(function () {
        return call('list_local_music_library');
      });
  };

  api.readLocalMusicLyric = function (localFileId) {
    return call('read_local_music_lyric', { localFileId: String(localFileId || '') });
  };

  // WebView2 页面里的 File 对象没有真实路径（Electron 用 webUtils.getPathForFile），
  // 所以 `importLocalMusicFiles(files)` 走原生多选对话框，忽略传入的 File[]；
  // 用户取消时返回 preload.js 里「没拿到任何授权文件」的同形结果。
  api.importLocalMusicFiles = function () {
    return call('import_local_music_files', { paths: [], replace: false }).then(function (result) {
      if (result && result.canceled === true) {
        return { ok: false, count: 0, tracks: [], error: 'NO_AUTHORIZED_LOCAL_AUDIO' };
      }
      return result;
    });
  };

  // Electron：chokidar 监视曲库根目录，5000ms debounce 后发 `mineradio-local-library-changed`
  // `{ added, removed }`。Tauri 版由 Rust 线程按固定间隔轮询（无 notify 依赖），
  // 事件名 `p3-local-music-library-changed`；订阅时启动、退订时停止。
  api.onLocalMusicLibraryChanged = function (callback) {
    if (typeof callback !== 'function') return function () {};
    var offEvent = listenTauriEvent('p3-local-music-library-changed', function (payload) {
      var change = payload && typeof payload === 'object' ? payload : {};
      try {
        callback({ added: finiteCount(change.added), removed: finiteCount(change.removed) });
      } catch (_) {}
    });
    invoke('start_local_music_library_watching').catch(function () {});
    return function () {
      try {
        offEvent();
      } catch (_) {}
      invoke('stop_local_music_library_watching').catch(function () {});
    };
  };

  // ==========================================================================
  // FX 自动存档
  // ==========================================================================
  // Electron 的 `readCurrentFxAutosaveSync` / `saveCurrentFxAutosaveSync` 是
  // `ipcRenderer.sendSync`：**同步**拿主进程 fs 的结果，前端启动早期就靠它恢复界面，
  // 不能改成 Promise。Tauri 2 的 invoke 永远是异步的，没有同步 IPC，所以这里用
  // 同步 XHR 打到 p3/files.rs 里自带的 127.0.0.1 小回环服务器（只有文件能力，不碰网络）。
  // 端口从 LOOPBACK_PORT_START 起扫，命中 /p3/ping 后缓存。
  var loopbackPort = 0;
  var LOOPBACK_PORT_START = 47840;
  var LOOPBACK_PORT_END = 47848;

  function findLoopbackPort() {
    if (loopbackPort) return loopbackPort;
    for (var port = LOOPBACK_PORT_START; port < LOOPBACK_PORT_END; port += 1) {
      try {
        var probe = new XMLHttpRequest();
        probe.open('GET', 'http://127.0.0.1:' + port + '/p3/ping', false);
        probe.send();
        if (probe.status === 200 && String(probe.responseText || '').indexOf('p3-files') >= 0) {
          loopbackPort = port;
          return port;
        }
      } catch (_) {}
    }
    return 0;
  }

  // body === undefined → GET；否则 POST（text/plain 是 CORS simple request，不触发预检）。
  function loopbackSync(path, body) {
    var port = findLoopbackPort();
    if (!port) return { ok: false, error: 'FX_AUTOSAVE_BRIDGE_UNAVAILABLE' };
    try {
      var xhr = new XMLHttpRequest();
      xhr.open(body === undefined ? 'GET' : 'POST', 'http://127.0.0.1:' + port + path, false);
      if (body !== undefined) xhr.setRequestHeader('Content-Type', 'text/plain;charset=UTF-8');
      xhr.send(body === undefined ? null : body);
      if (xhr.status < 200 || xhr.status >= 300) {
        return { ok: false, error: 'FX_AUTOSAVE_HTTP_' + xhr.status };
      }
      var parsed = JSON.parse(String(xhr.responseText || ''));
      return parsed && typeof parsed === 'object' ? parsed : { ok: false, error: 'FX_AUTOSAVE_INVALID_RESPONSE' };
    } catch (error) {
      return fail(error);
    }
  }

  function fxAutosavePayload(payload) {
    if (payload && typeof payload === 'object' && !Array.isArray(payload)) return payload;
    return {};
  }

  api.readCurrentFxAutosaveSync = function () {
    return loopbackSync('/p3/fx-autosave/read');
  };
  api.saveCurrentFxAutosaveSync = function (payload) {
    var text;
    try {
      text = JSON.stringify(fxAutosavePayload(payload));
    } catch (error) {
      return fail(error);
    }
    return loopbackSync('/p3/fx-autosave/save', text);
  };
  // 用户配置镜像（localStorage 里 `mineradio-` 前缀的键 → user-prefs.json）。
  api.readUserPrefsSync = function () {
    return loopbackSync('/p3/user-prefs/read');
  };
  api.saveUserPrefsSync = function (prefs) {
    var text;
    try {
      text = JSON.stringify(prefs && typeof prefs === 'object' ? prefs : {});
    } catch (error) {
      return fail(error);
    }
    return loopbackSync('/p3/user-prefs/save', text);
  };
  api.saveCurrentFxAutosave = function (payload) {
    return call('save_current_fx_autosave', { payload: fxAutosavePayload(payload) });
  };

  // 尽早把回环服务器拉起来：readCurrentFxAutosaveSync 会在页面模块加载阶段就被调用，
  // 而 Rust 命令是异步的 —— 上面 findLoopbackPort 会同步轮询探测，这条只是提前预热。
  invoke('p3_files_ensure_loopback').catch(function () {});
})();
