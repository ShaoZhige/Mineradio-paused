// P3 自定义音源宿主 + 文件拖入真实路径（Tauri 版）。
//
// 本文件由 `src-tauri/src/bridge/mod.rs` 拼在 commands_p3_window.js / commands_p3_files.js
// 之后注入主窗口（歌词窗口与自定义音源宿主窗口也有同一份初始化脚本，必须按 pathname 跳过）。
//
// ## 自定义音源 8 条桥项
//
// Electron 版（desktop/preload.js:172-188）把 8 个方法映射成 8 个 ipcRenderer.invoke，
// 返回值都是 `desktop/main.js` 里的 `customSourceSnapshot(...)`。Tauri 版逐条对应
// `src-tauri/src/p3/custom_source.rs` 里的 `custom_source_*` 命令，参数名（`id`/`enabled`）
// 与 preload 完全一致，返回值同形。
//
// 唯一没有 ipc 通道可抄的是事件 `mineradio-custom-source-status`：Electron 是主进程
// push（status / updateAlert / runtimeError）。这里与 commands_p3_window.js 同一套思路，
// 用 80ms 轮询 `custom_source_snapshot`（Rust 侧把 updateAlert/runtimeError 折进快照的
// `updateAlert` 字段，取一次即消费），JS 与上一帧 diff，有变化才回调。
//
// ## 文件拖入真实路径
//
// WebView2 的 `File` 对象没有真实路径，Electron 的 `webUtils.getPathForFile` 在 Tauri 2
// 没有等价 API。Tauri 只在**窗口级**抛 `tauri://drag-drop` 事件（payload.paths 是绝对
// 路径），不会把文件交给页面的 HTML5 drop。所以这里：
//   1. `plugin:event|listen` 订阅 `tauri://drag-drop`，拿到真实绝对路径；
//   2. 用 `DataTransfer` + `DragEvent` 合成一次 `dragenter`/`drop` 交给页面既有的
//      `06-lyrics/05-upload-dragdrop.js` 流水线（它读 `e.dataTransfer.files` 得到 File[]，
//      视觉反馈和后续播放队列都按原逻辑走）；
//   3. 覆盖 `importLocalMusicFiles(files)`：只要队列里有拖入路径就忽略 File[]，先
//      `custom_source_expand_drop_paths` 展开目录（Rust 侧递归/上限），再调 files 批次的
//      `import_local_music_files {paths}` 完成真实入库。没有拖入路径时退回 files 批次
//      的原「原生对话框」实现（点击上传按钮走的那条）。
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

  // 歌词窗口（window.desktopOverlay）与自定义音源宿主窗口（/lx/host.html）不装这些桥。
  if (path.indexOf('/desktop-lyrics.html') >= 0) return;
  if (path.indexOf('/lx/') === 0) return;

  var api = typeof window !== 'undefined' ? window.desktopWindow : null;
  if (!api) return;

  // ---- 事件订阅：与 commands.js / commands_p3_files.js 同一套 ----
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
  // 自定义音源：8 条桥项（preload.js:172-188 同名同参数）
  // ==========================================================================
  api.listCustomSources = function () {
    return call('custom_source_list');
  };

  // Electron：dialog.showOpenDialog(.js) → manager.importScript → snapshot({canceled})
  api.importCustomSource = function () {
    return call('custom_source_import');
  };

  // Electron：可取消的打开框 + manager.replaceScript(id, script)
  api.replaceCustomSource = function (id) {
    return call('custom_source_replace', { id: String(id || '') });
  };

  api.activateCustomSource = function (id) {
    return call('custom_source_activate', { id: String(id || '') });
  };

  api.deactivateCustomSource = function () {
    return call('custom_source_deactivate');
  };

  api.removeCustomSource = function (id) {
    return call('custom_source_remove', { id: String(id || '') });
  };

  // preload 原样：`String(id || '')` + `!!enabled`
  api.setCustomSourceUpdateAlert = function (id, enabled) {
    return call('custom_source_set_update_alert', {
      id: String(id || ''),
      enabled: !!enabled,
    });
  };

  // ---- 状态事件（Electron 的 'mineradio-custom-source-status'）----
  //
  // 快照形状与 customSourceSnapshot 一致：{items, active, activeId, sources, ...extra}；
  // Rust 侧把 updateAlert（脚本发起的更新提示）与 runtimeError 折成 `updateAlert` 字段，
  // 由 `custom_source_snapshot` 取走（取一次即消费），所以一次变化只回调一次。
  var statusListeners = [];
  var statusTimer = 0;
  var statusBaseline = null;

  function normalizeSnapshot(value) {
    return value && typeof value === 'object' && !Array.isArray(value) ? value : {};
  }

  function snapshotKey(value) {
    try {
      return JSON.stringify(value);
    } catch (_) {
      return '';
    }
  }

  function pumpStatus() {
    statusTimer = 0;
    if (!statusListeners.length) {
      statusBaseline = null;
      return;
    }
    invoke('custom_source_snapshot')
      .then(function (value) {
        var next = normalizeSnapshot(value);
        var key = snapshotKey(next);
        // 首帧只建基线：订阅函数可能晚于真实状态变化注册，不能补放旧事件
        // （Electron 的 on() 也只在后续变化时回调）。
        if (statusBaseline !== null && key !== statusBaseline) {
          statusBaseline = key;
          statusListeners.slice().forEach(function (callback) {
            try {
              callback(next);
            } catch (_) {}
          });
        } else {
          statusBaseline = key;
        }
        if (statusListeners.length) scheduleStatus();
      })
      .catch(function () {
        if (statusListeners.length) scheduleStatus();
      });
  }

  function scheduleStatus() {
    if (statusTimer) return;
    statusTimer = setTimeout(pumpStatus, 80);
  }

  api.onCustomSourceStatus = function (callback) {
    if (typeof callback !== 'function') return function () {};
    statusListeners.push(callback);
    scheduleStatus();
    return function () {
      var index = statusListeners.indexOf(callback);
      if (index >= 0) statusListeners.splice(index, 1);
      if (!statusListeners.length) {
        statusBaseline = null;
        if (statusTimer) {
          clearTimeout(statusTimer);
          statusTimer = 0;
        }
      }
    };
  };

  // ==========================================================================
  // 文件拖入真实路径
  // ==========================================================================
  //
  // Tauri 窗口级事件给的是绝对路径；页面的 drag/drop 流水线只认 File[]，而且拖放
  // 被 Tauri 截获后 HTML5 的 drop 根本不会触发。两条路各补一半：
  //   - 路径 → 合成的 DataTransfer/File[] → document 上的既有 drop 处理（视觉/队列）；
  //   - File[] → importLocalMusicFiles 覆盖 → 真实路径展开 + 持久化入库。
  var pendingDropPaths = [];

  function baseName(filePath) {
    var parts = String(filePath || '').split(/[\\/]/);
    return parts.length ? parts[parts.length - 1] : '';
  }

  function placeholderFile(filePath) {
    var name = baseName(filePath);
    if (!name) return null;
    try {
      // 内容为空即可：流水线只看 name/type 做筛选和 UI，真实数据由路径导入。
      return new File([], name, { type: '' });
    } catch (_) {
      return null;
    }
  }

  function dispatchSyntheticDrag(type, files) {
    try {
      if (typeof DataTransfer !== 'function' || typeof DragEvent !== 'function') return false;
      var dataTransfer = new DataTransfer();
      (files || []).forEach(function (file) {
        try {
          dataTransfer.items.add(file);
        } catch (_) {}
      });
      var event = new DragEvent(type, {
        bubbles: true,
        cancelable: true,
        dataTransfer: dataTransfer,
      });
      document.dispatchEvent(event);
      return true;
    } catch (_) {
      return false;
    }
  }

  // 真实导入：展开目录（Rust 侧递归，含深度/数量上限），再走 files 批次的入库命令。
  function importDropPaths() {
    var paths = pendingDropPaths.slice();
    pendingDropPaths = [];
    if (!paths.length) return Promise.resolve(null);
    return call('custom_source_expand_drop_paths', { paths: paths }).then(function (expanded) {
      var files = expanded && Array.isArray(expanded.paths) ? expanded.paths : [];
      if (!files.length) {
        return { ok: false, count: 0, tracks: [], error: 'NO_AUTHORIZED_LOCAL_AUDIO' };
      }
      return call('import_local_music_files', { paths: files, replace: false }).then(function (result) {
        // 与 files 批次同形：没有可入库文件 → preload.js 的 NO_AUTHORIZED_LOCAL_AUDIO。
        if (result && result.canceled === true) {
          return { ok: false, count: 0, tracks: [], error: 'NO_AUTHORIZED_LOCAL_AUDIO' };
        }
        return result;
      });
    });
  }

  var previousImportLocalMusicFiles =
    typeof api.importLocalMusicFiles === 'function' ? api.importLocalMusicFiles : null;

  api.importLocalMusicFiles = function (files) {
    // 拖放路径优先；点击「上传」/ 文件夹选择框没有排队路径，退回 files 批次的原实现
    // （原生多选对话框，忽略 File[]）。
    if (pendingDropPaths.length) {
      return importDropPaths().catch(function (error) {
        return failure(error);
      });
    }
    if (previousImportLocalMusicFiles) {
      return previousImportLocalMusicFiles.apply(api, arguments);
    }
    return Promise.resolve({ ok: false, count: 0, tracks: [], error: 'NO_AUTHORIZED_LOCAL_AUDIO' });
  };

  listenTauriEvent('tauri://drag-drop', function (payload) {
    var paths =
      payload && Array.isArray(payload.paths)
        ? payload.paths.filter(function (item) {
            return typeof item === 'string' && item;
          })
        : [];
    if (!paths.length) return;
    pendingDropPaths = paths.slice();
    var files = paths.map(placeholderFile).filter(Boolean);
    if (!files.length) {
      // 宿主环境造不出 File（极旧 WebView2）→ 直接入库，不经过 UI 流水线。
      importDropPaths().catch(function () {});
      return;
    }
    dispatchSyntheticDrag('dragenter', files);
    dispatchSyntheticDrag('dragover', files);
    dispatchSyntheticDrag('drop', files);
    // 兜底：页面没接住合成 drop（被别的脚本 preventDefault 或监听顺序问题）时，
    // 至少把持久化导入做完，路径不会悬着。
    setTimeout(function () {
      if (!pendingDropPaths.length) return;
      importDropPaths().catch(function () {});
    }, 1200);
  });
})();
