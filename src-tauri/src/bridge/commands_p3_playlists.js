// 手写补丁：P2-1 本地歌单（M3U / M3U8 / PLS）。
//
// 由 `bridge/mod.rs` 拼在 `shim.js` 与 `commands_p3_files.js` 之后（顺序：… → files →
// playlists → halo → …），只新增两个 `window.desktopWindow` 方法，不覆写既有桥项：
//   importLocalPlaylistFiles(paths?)  → import_local_playlist_files（Rust: p3/local_playlists.rs）
//   exportLocalQueueAsM3u(payload?)   → export_local_queue_as_m3u
//
// 拿不到 Tauri 内部通道时什么都不做（浏览器预览 / 回放照旧）。
// 两个命令在 Rust 侧都以 `Value` 应答、不会 reject；这里仍统一 catch 成
// `{ ok: false, error }`，与 commands_p3_files.js 的 `fail()` 同形。
// 返回 JSON 的字段见 `D:\Temp\mr-port\contracts\local-playlists.md`。
(function () {
  'use strict';

  var internals = typeof window !== 'undefined' ? window.__TAURI_INTERNALS__ : null;
  var api = typeof window !== 'undefined' ? window.desktopWindow : null;
  if (!api || !internals || typeof internals.invoke !== 'function') return;

  function invoke(command, args) {
    return internals.invoke(command, args || {});
  }

  function fail(error) {
    return { ok: false, error: String(error && error.message ? error.message : error) };
  }

  function call(command, args) {
    return invoke(command, args || {}).catch(fail);
  }

  function plainObject(value) {
    return value && typeof value === 'object' && !Array.isArray(value) ? value : {};
  }

  // 导入一个或多个本地歌单文件。`paths` 省略/为空数组 → 弹原生多选文件对话框；
  // 传入绝对路径数组 → 直接解析这些文件，不弹框（自动化 / 拖放选文件用）。
  // 返回 `{ ok, canceled?, error?, message?, playlists: [...], summary: {...}, library? }`。
  api.importLocalPlaylistFiles = function (paths) {
    var list = [];
    if (Array.isArray(paths)) {
      for (var i = 0; i < paths.length; i += 1) {
        if (typeof paths[i] === 'string' && paths[i]) list.push(paths[i]);
      }
    } else if (typeof paths === 'string' && paths) {
      list.push(paths);
    }
    return call('import_local_playlist_files', { paths: list });
  };

  // 把当前播放队列导出为 M3U（UTF-8 BOM + CRLF）。
  // payload: { tracks: [...队列曲目对象或 { path, name, artist, duration }], name?: 默认文件名,
  //            path?: 显式绝对目标路径（给出时跳过保存框，自动化用） }
  // 返回 `{ ok, canceled?, error?, message?, path?, name?, bytes?, count?, written?, skipped?,
  //           encoding?, lineEnding? }`。
  api.exportLocalQueueAsM3u = function (payload) {
    var data = plainObject(payload);
    var tracks = Array.isArray(data.tracks) ? data.tracks : [];
    var message = {
      tracks: tracks,
      name: typeof data.name === 'string' ? data.name : '',
      path: typeof data.path === 'string' ? data.path : '',
    };
    return call('export_local_queue_as_m3u', { payload: message });
  };
})();
