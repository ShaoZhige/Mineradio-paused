// P3 Halo Sync 补丁（Tauri 版）。
//
// 本文件由 `src-tauri/src/bridge/mod.rs` 拼在生成脚本（shim.js）和 commands.js 之后，
// 与其它 commands_p3_*.js 一样只跑在主窗口。原 Electron 版拆在四处：
//   - `desktop/preload.js:213-229`  —— 公开 `window.desktopWindow.halo.*`（嵌套对象）
//   - `desktop/main.js:4889-5014`   —— 5 条 `ipcMain.handle`（配置 / 设备）+ 10 条
//                                       `ipcMain.on`（歌词 / 音量 / 播放态等单向事件）
//   - `desktop/halo-lyric-sync.js`  —— HaloSync 类：协议组包 + 状态机（Rust 侧已移植）
//   - `public/js/modules/06-lyrics/halo-sync-bridge.js` —— 渲染层前端，经上面这些方法驱动
//
// Tauri 侧对应命令都在 `src-tauri/src/p3/halo.rs`，共 15 条。这里覆写的是 shim 里
// 占位的 `desktopWindow.halo` 嵌套对象（不是顶层 `halo*` 方法）；返回形状按 preload +
// main.js 的组合：
//   - 5 条 query 项返回 invoke 的 Promise；命令失败统一折成 Electron 那套
//     `{ok:false, error}`（Electron 在信任校验失败/实例缺失时也是 `{ok:false}`）；
//   - 10 条 send 项在 preload 里用 `ipcRenderer.send`、主进程无回执，这里同样返回
//     `undefined`：命令在后台跑，`.catch` 吞掉，绝不向页面抛错。Rust 侧这 10 条会返回
//     `{ok, delivered, reason}`（新增的可观测信息，前端不读它），原因见 halo.rs 模块注释。
//
// ## 调用方检索结论（2026-12，前端真源）
//
// 唯一消费者是 `public/js/modules/06-lyrics/halo-sync-bridge.js`（由
// `public/js/index-loader.js:155` 懒加载，设置容器是 `public/index.html:437` 的
// `#halo-sync-section`）。它通过 `getHalo()`（该文件 :60）取 `window.desktopWindow.halo`，
// 用到了 15 条里的 14 条（getConfig / setConfig / connect / listDevices 及 10 条 send），
// **没有调用 setEnabled**——启用开关是 `setConfig({enabled})` 直接落盘再由主进程
// `_setEnabled` 决定是否 `connect()`；Tauri 版在这条路径上一致（set_config 不自动
// connect，与 Electron 相同，只有 `halo-sync-set-enabled` 通道会 connect）。
// 其余 `window.haloSync` 调用方（歌词 / 音量 / 节拍 / 封面色模块）都是这个 bridge 文件的
// 语义入口，不直接碰设备通道。
//
// ## HID 传输层（P4）
//
// Electron 版通过 `desktop/halo-hid-server.js` 子进程（node-hid）+ HALO_NODE_BIN 开发钩子
// 连真机；Tauri 包没有 Node 运行时，真机 HID 按计划留到 P4（hidapi/SetupAPI）再接。
// 因此当前 `halo.connect()` 会如实返回
// `{ok:true, connected:false, reason:"HID_UNAVAILABLE"}`，`listDevices` 返回空数组，
// 10 条 send 项都返回 `{ok:true, delivered:false, reason:"<门控原因>"}`（DISABLED /
// NOT_PLAYING / WRITE_FAILED 等，见下）。这不是桩：
// Rust 侧协议组包 / 节流 / 去重 / 手动保持 / 失败禁用等状态机全部实现并有单测，
// P4 只需要替换 `HaloState::send_raw` 里的传输 seam。调试 UI 时可以用
// `MINERADIO_HALO_SIMULATE=1` 开模拟模式（对齐 Electron 的 simulated 分支：connect 成功、
// 组包返回 true 但不落硬件）。
(function () {
  'use strict';

  var internals = typeof window !== 'undefined' ? window.__TAURI_INTERNALS__ : null;
  if (!internals || typeof internals.invoke !== 'function') return;

  var api = typeof window !== 'undefined' ? window.desktopWindow : null;
  if (!api) return;

  // shim 里 `halo` 已经是嵌套对象；没有就补一个，保证下面的覆写有地方挂。
  var halo = api.halo && typeof api.halo === 'object' ? api.halo : (api.halo = {});

  function invoke(command, args) {
    return internals.invoke(command, args || {});
  }

  function failure(error) {
    return {
      ok: false,
      error: String(error && error.message ? error.message : error || 'INVOKE_FAILED'),
    };
  }

  // 命令本身失败（ACL / 参数）不该把页面的 `.catch` 之外再抛一层，统一折成 Electron
  // 那套 `{ok:false, error}` 形状。
  function call(command, args) {
    try {
      return invoke(command, args).catch(failure);
    } catch (error) {
      return Promise.resolve(failure(error));
    }
  }

  // 与 preload 的 send 通道一致：返回 undefined，失败静默（主进程那边也是没回执的）。
  function send(command, args) {
    try {
      var pending = invoke(command, args);
      if (pending && typeof pending.catch === 'function') pending.catch(function () {});
    } catch (_) {
      // ACL 拒绝等同步异常同样吞掉：Halo Sync 不可用不该影响播放主链路。
    }
    return undefined;
  }

  function objectOf(value) {
    return value && typeof value === 'object' ? value : {};
  }

  // ---- 5 条 query 项（preload.js:214-218 用 ipcRenderer.invoke）----

  halo.getConfig = function () {
    return call('halo_sync_get_config');
  };
  // preload: `setConfig: (patch) => invoke('halo-sync-set-config', patch || {})`
  halo.setConfig = function (patch) {
    return call('halo_sync_set_config', { patch: objectOf(patch) });
  };
  // preload: `setEnabled: (enabled) => invoke('halo-sync-set-enabled', !!enabled)`
  halo.setEnabled = function (enabled) {
    return call('halo_sync_set_enabled', { enabled: !!enabled });
  };
  halo.connect = function () {
    return call('halo_sync_connect');
  };
  halo.listDevices = function () {
    return call('halo_sync_list_devices');
  };

  // ---- 10 条单向 send 项（preload.js:219-228 用 ipcRenderer.send，主进程无回执）----
  // 参数归一化照抄 preload 那一层：lyric 先 `String(text == null ? '' : text)`，
  // playState / manualHold 是 `x === true`，其余原样透传（数字转换在 halo.rs 里做，
  // 与 main.js 处理器一致）。

  halo.lyric = function (text) {
    send('halo_sync_lyric', { text: String(text == null ? '' : text) });
  };
  halo.audioFrame = function (energy, beat, brightness) {
    send('halo_sync_audio_frame', {
      energy: energy,
      beat: beat,
      brightness: brightness,
    });
  };
  halo.volume = function (value) {
    send('halo_sync_volume', { value: value });
  };
  halo.playState = function (playing) {
    send('halo_sync_play_state', { playing: playing === true });
  };
  halo.song = function (name, artist) {
    send('halo_sync_song', { name: name, artist: artist });
  };
  halo.coverColor = function (rgb) {
    send('halo_sync_cover_color', { rgb: rgb && typeof rgb === 'object' ? rgb : null });
  };
  halo.scene = function (name) {
    send('halo_sync_scene', { name: name });
  };
  halo.spectrum = function (style) {
    send('halo_sync_spectrum', { style: style });
  };
  halo.clockStyle = function (style) {
    send('halo_sync_clock_style', { style: style });
  };
  halo.manualHold = function (on) {
    send('halo_sync_manual_hold', { on: on === true });
  };
})();
