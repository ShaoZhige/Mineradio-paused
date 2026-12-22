// P3 壁纸桥：Wallpaper Engine（WPE）17 条请求 + 2 条订阅 + 壁纸模式 3 条（Tauri 版）。
//
// 本文件由 `src-tauri/src/bridge/mod.rs` 拼在生成脚本（shim.js）与 commands.js 之后注入
// 主窗口；这里覆写 `window.desktopWindow` 上 Electron preload 对外暴露的壁纸相关方法。
// Rust 侧实现见 `src-tauri/src/p3/wpe.rs`，每条 channel 与 `desktop/preload.js` 的
// `ipcRenderer.invoke/send/on` 一一对应，命令名叫 `wpe_*` / `wallpaper_mode_*`。
//
// ## 映射（Electron channel → Tauri 命令）
//
//   mineradio-wallpaper-engine-list                 → wpe_list
//   mineradio-wallpaper-engine-project-details      → wpe_project_details
//   mineradio-wallpaper-engine-open-project-details → wpe_open_project_details
//   mineradio-wallpaper-engine-choose-directory     → wpe_choose_directory
//   mineradio-wallpaper-engine-choose-project-file  → wpe_choose_project_file
//   mineradio-wallpaper-engine-remove-directory     → wpe_remove_directory
//   mineradio-wallpaper-engine-runtime-status       → wpe_runtime_status
//   mineradio-wallpaper-engine-warmup               → wpe_warmup
//   mineradio-wallpaper-engine-start-scene          → wpe_start_scene
//   mineradio-wallpaper-engine-capture-result       → wpe_capture_result
//   mineradio-wallpaper-engine-prepare-glass-capture→ wpe_prepare_glass_capture
//   mineradio-wallpaper-engine-activate-dwm-surface → wpe_activate_dwm_surface
//   mineradio-wallpaper-engine-hide-dwm-surface     → wpe_hide_dwm_surface（Electron 是 send）
//   mineradio-wallpaper-engine-glass-surface        → wpe_glass_surface（Electron 是 send）
//   mineradio-wallpaper-engine-visual-settings      → wpe_visual_settings（Electron 是 send）
//   mineradio-wallpaper-engine-pointer-activity     → wpe_pointer_activity（Electron 是 send）
//   mineradio-wallpaper-engine-stop-scene           → wpe_stop_scene
//   mineradio-wallpaper-engine-host-bounds-changed  → 订阅，轮询 wpe_host_bounds
//   mineradio-wallpaper-set-enabled                 → wallpaper_mode_set
//   mineradio-wallpaper-update                      → wallpaper_mode_update
//   mineradio-wallpaper-get-status                  → wallpaper_mode_status
//   mineradio-wallpaper-runtime-state               → 订阅，轮询 wallpaper_mode_status
//
// ## 事件广播为什么用轮询
//
// Tauri 的 `window.__TAURI_INTERNALS__` 只暴露 invoke/transformCallback，没有 preload 那样
// 现成的 `ipcRenderer.on`；为两条状态开 `plugin:event|listen` 通道要额外 ACL 与事件 id
// 生命周期，不划算。这里用一个 100ms 的共享 setInterval 分别调 `wpe_host_bounds` 与
// `wallpaper_mode_status`，两帧 diff 后才回调（Electron 主进程的 host-bounds 与壁纸模式
// 状态广播本来也不是逐帧的）。
//
// - 100ms：窗口 bounds / 最小化状态变化远低于这个频率，空闲时每秒 10 次 invoke 可忽略。
// - 第一帧只建基线不回调：订阅可能晚于真实变化注册，不能补放旧事件（与 Electron on() 一致）。
// - 两条订阅共用一个定时器；最后一个取消后停表，没订阅就不轮询。
// - 订阅函数都返回取消函数（与 desktop/preload.js 一致）。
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

  // 命令本身失败（ACL / 参数）不该在页面的 .catch 之外再抛一层，统一折成 Electron
  // 那套 `{ok:false,error}` 形状。
  function call(command, args) {
    try {
      return invoke(command, args).catch(failure);
    } catch (error) {
      return Promise.resolve(failure(error));
    }
  }

  // Electron preload 对 payload 的写法基本都是 `payload || {}`，这里保持同义：
  // 只接受普通对象，数组 / 字符串 / null 都当空对象。
  function payloadObject(payload) {
    return payload && typeof payload === 'object' ? payload : {};
  }

  var api = typeof window !== 'undefined' ? window.desktopWindow : null;
  if (!api || typeof api !== 'object') return;

  // =====================================================================
  // 库扫描 / 项目详情（desktop/preload.js:32-40；main.js:3515-3626）
  // =====================================================================

  // mineradio-wallpaper-engine-list：main.js 返回 `{...snapshot, runtime}`，失败时
  // `{ok:false,projects:[],count:0,error}`。
  api.listWallpaperEngineProjects = function (payload) {
    return call('wpe_list', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-project-details：id 在 Rust 侧校验 24 位 hex。
  api.getWallpaperEngineProjectDetails = function (id) {
    return call('wpe_project_details', { id: String(id || '') });
  };

  // mineradio-wallpaper-engine-open-project-details：Electron 侧参数是
  // `{id: String(id||''), target: target==='workshop'?'workshop':'we'}`。
  api.openWallpaperEngineProjectDetails = function (id, target) {
    return call('wpe_open_project_details', {
      payload: {
        id: String(id || ''),
        target: target === 'workshop' ? 'workshop' : 'we',
      },
    });
  };

  // mineradio-wallpaper-engine-choose-directory：取消时返回 `{ok:true,canceled:true}`。
  api.chooseWallpaperEngineDirectory = function () {
    return call('wpe_choose_directory');
  };

  // mineradio-wallpaper-engine-choose-project-file：同上。
  api.chooseWallpaperEngineProjectFile = function () {
    return call('wpe_choose_project_file');
  };

  // mineradio-wallpaper-engine-remove-directory：rootId 是库快照里的 24 位不透明 id。
  api.removeWallpaperEngineDirectory = function (rootId) {
    return call('wpe_remove_directory', { rootId: String(rootId || '') });
  };

  // =====================================================================
  // 运行时探测 / 预热（desktop/preload.js:41-44；main.js:3628-3662）
  // =====================================================================

  // mineradio-wallpaper-engine-runtime-status：`{...probe, ...runtime.getStatus()}`。
  api.getWallpaperEngineRuntimeStatus = function (payload) {
    return call('wpe_runtime_status', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-warmup：宿主窗口不可见时 Rust 回
  // `{ok:false,error:'WALLPAPER_ENGINE_HOST_HIDDEN'}`（同 main.js）。
  api.warmupWallpaperEngineRuntime = function (payload) {
    return call('wpe_warmup', { payload: payloadObject(payload) });
  };

  // =====================================================================
  // 场景生命周期（desktop/preload.js:48-57；main.js:3691-4147）
  // =====================================================================

  // mineradio-wallpaper-engine-start-scene：返回 `{ok,sessionId,...embedded,captureMode}`；
  // Tauri 版只实现 native embed（`captureMode:'native-embedded'`），capture-worker /
  // dwm-thumbnail 降级见 Rust 侧注释。
  api.startWallpaperEngineScene = function (payload) {
    return call('wpe_start_scene', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-capture-result：sessionId 校验 24 位 hex，返回
  // `{ok,accepted,captureReady,error}`。
  api.reportWallpaperEngineCaptureResult = function (payload) {
    return call('wpe_capture_result', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-prepare-glass-capture：DWM 玻璃采样在 Tauri 版不可用，
  // Rust 回 `{ok:false,capturePrepared:false,captureMode:'dwm-glass-svg-sampler',error}`。
  api.prepareWallpaperEngineGlassCapture = function (payload) {
    return call('wpe_prepare_glass_capture', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-activate-dwm-surface：返回
  // `{ok,active,captureMode:'dwm-thumbnail',error}`。
  api.activateWallpaperEngineDwmSurface = function (payload) {
    return call('wpe_activate_dwm_surface', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-hide-dwm-surface：Electron 是 send（无返回）；Tauri 用
  // invoke，返回 `{ok,hidden}`，页面不依赖返回值。
  api.hideWallpaperEngineDwmSurface = function (payload) {
    return call('wpe_hide_dwm_surface', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-glass-surface：Electron send；Rust 只做会话校验与
  // 透明度记录，返回 `{ok,updated:false,error}`。
  api.updateWallpaperEngineGlassSurface = function (payload) {
    return call('wpe_glass_surface', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-visual-settings：Electron send；opacity/positionX/
  // positionY/scale 四个 Number.isFinite 才应用（Rust 侧再 clamp）。
  api.updateWallpaperEngineVisualSettings = function (payload) {
    return call('wpe_visual_settings', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-set-audio-muted：按当前会话切换「静音壁纸」。
  // 默认静音；muted=false 时 Rust worker 改发 unmute 属性，让该壁纸真正出声。
  api.setWallpaperEngineAudioMuted = function (payload) {
    return call('wpe_set_audio_muted', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-pointer-activity：Electron send；xUnit/yUnit 必须是
  // number，round 后 0..65535 才转发。
  api.reportWallpaperEnginePointerActivity = function (payload) {
    return call('wpe_pointer_activity', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-engine-stop-scene：payload.all===true 或没 sessionId 时停全部，
  // 返回 `{ok,stopped,active,sessionId}`。
  api.stopWallpaperEngineScene = function (payload) {
    return call('wpe_stop_scene', { payload: payloadObject(payload) });
  };

  // =====================================================================
  // 壁纸模式（desktop/preload.js:230-232；main.js:5016-5057）
  // =====================================================================

  // mineradio-wallpaper-set-enabled：Tauri 版整桌模式未实现，enable 如实回
  // `{ok:false,enabled:false,error:'WALLPAPER_PLATFORM_UNSUPPORTED',status}`；
  // disable 回 `{ok:true,enabled:false,status}`。
  api.setWallpaperMode = function (enabled, payload) {
    return call('wallpaper_mode_set', {
      enabled: !!enabled,
      payload: payloadObject(payload),
    });
  };

  // mineradio-wallpaper-update：渲染层壁纸参数，返回 `{ok,enabled,interactive,status}`。
  api.updateWallpaperMode = function (payload) {
    return call('wallpaper_mode_update', { payload: payloadObject(payload) });
  };

  // mineradio-wallpaper-get-status：返回 `{ok:true,status:{...}}`。
  api.getWallpaperModeStatus = function () {
    return call('wallpaper_mode_status');
  };

  // =====================================================================
  // 订阅（轮询版）
  // =====================================================================

  var POLL_INTERVAL_MS = 100;
  var pollTimer = 0;
  var boundsListeners = [];
  var modeListeners = [];
  var boundsBaseline = null; // JSON 签名（只记上一帧，不回调）
  var modeBaseline = null;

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
        // 一个订阅方抛错不拖死其他订阅方。
      }
    }
  }

  function tick() {
    if (boundsListeners.length > 0) {
      call('wpe_host_bounds')
        .then(function (result) {
          var payload = result && result.payload ? result.payload : null;
          if (!payload) return;
          var next = signature(payload);
          if (boundsBaseline === null) {
            boundsBaseline = next;
            return;
          }
          if (next !== boundsBaseline) {
            boundsBaseline = next;
            fanout(boundsListeners, payload);
          }
        })
        .catch(function () {
          // 窗口销毁瞬间 invoke 会失败，忽略这一帧。
        });
    }
    if (modeListeners.length > 0) {
      call('wallpaper_mode_status')
        .then(function (result) {
          var status = result && result.status ? result.status : null;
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
        .catch(function () {});
    }
  }

  function hasSubscribers() {
    return boundsListeners.length > 0 || modeListeners.length > 0;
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
      boundsBaseline = null;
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

  // mineradio-wallpaper-engine-host-bounds-changed：payload 形如
  // `{phase:'prepare'|'hold'|'resident'|'restart', reason, sessionId?, forceVisibleHost?}`。
  api.onWallpaperEngineHostBoundsChanged = function (callback) {
    return subscribe(boundsListeners, callback);
  };

  // mineradio-wallpaper-runtime-state：Electron 广播 payload 是 getStatus 结果 +
  // `{recoveryTrayAvailable,escapeShortcutRegistered}`（不含 ok 外壳），这里回调同形。
  api.onWallpaperModeState = function (callback) {
    return subscribe(modeListeners, callback);
  };
})();
