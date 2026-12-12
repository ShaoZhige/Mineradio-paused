// P3 系统 / 内存 / 缓存 / 剪贴板 / 游戏模式补丁。
//
// 对应 Rust 命令在 `src-tauri/src/p3/system.rs`，channel 名以 Electron 的
// `ipcMain.handle('<channel>')` 为准；这些命令需要在 `src-tauri/src/main.rs` 的
// `generate_handler!` 里注册后才会生效。
//
// 没有 @tauri-apps/api 可用，这里只通过 `window.__TAURI_INTERNALS__.invoke` 调用；
// 本批全部是「一次请求 / 一次响应」，没有事件订阅，因此不需要轮询 invoke。
(function () {
  'use strict';

  var internals = typeof window !== 'undefined' ? window.__TAURI_INTERNALS__ : null;
  var api = typeof window !== 'undefined' ? window.desktopWindow : null;
  if (!api || !internals || typeof internals.invoke !== 'function') return;

  function invoke(command, args) {
    return internals.invoke(command, args || {});
  }

  function asObject(value) {
    return value && typeof value === 'object' ? value : {};
  }

  // 缓存设置（Electron: mineradio-cache-get-settings / mineradio-cache-set-settings）
  api.getCacheSettings = function () {
    return invoke('get_cache_settings');
  };
  api.setCacheSettings = function (payload) {
    var settings = asObject(payload);
    return invoke('set_cache_settings', { rootPath: String(settings.rootPath || '') });
  };

  // 内存（Electron: mineradio-memory-* / mineradio-app-memory-metrics）
  api.getMemorySnapshot = function () {
    return invoke('get_memory_snapshot');
  };
  api.getAppMemoryMetrics = function () {
    return invoke('get_app_memory_metrics');
  };
  api.trimAppMemory = function (payload) {
    return invoke('trim_app_memory', { reason: String(asObject(payload).reason || 'renderer') });
  };
  api.purgeSystemMemory = function (payload) {
    var options = asObject(payload);
    return invoke('purge_system_memory', {
      mask: Number(options.mask) || 0,
      autoElevate: options.autoElevate === true,
    });
  };
  api.configureMemoryReduct = function (payload) {
    return invoke('configure_memory_reduct', { payload: asObject(payload) });
  };

  // GPU 诊断（Electron: mineradio-get-gpu-diagnostics，Tauri 侧固定降级结构）
  api.getGpuDiagnostics = function () {
    return invoke('get_gpu_diagnostics');
  };

  // 渲染层日志（Electron: mineradio-log，位置参数被拆成命名参数）
  api.logEvent = function (scope, type, fields, level) {
    return invoke('log_event', {
      scope: String(scope || 'renderer'),
      eventType: String(type || 'event'),
      fields: asObject(fields),
      level: String(level || 'info'),
    });
  };

  // 剪贴板（Electron 里由 preload 直接调用 clipboard；这里走 Rust 的 CF_UNICODETEXT）
  api.copyText = function (text) {
    return invoke('copy_text', { text: String(text || '') });
  };
  api.readText = function () {
    return invoke('read_text');
  };

  // 安装器语言（复用 main.rs 已注册的 installer_language 命令）
  api.getInstallerLanguage = function () {
    return invoke('installer_language');
  };

  // Windows 游戏模式（Electron 的通道前缀拼写是 minerado-，不是 mineradio-）
  api.getWindowsGameModeStatus = function () {
    return invoke('get_windows_game_mode_status');
  };
  api.enableWindowsGameMode = function () {
    return invoke('enable_windows_game_mode');
  };
  api.disableWindowsGameMode = function () {
    return invoke('disable_windows_game_mode');
  };
})();
