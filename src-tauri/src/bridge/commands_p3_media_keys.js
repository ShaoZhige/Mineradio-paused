// P3-3 系统媒体键 + 任务栏缩略图按钮桥项补丁。
//
// 对应 Rust 命令在 `src-tauri/src/p3/media_keys.rs`，channel 名以 Electron 的
// `desktop/preload.js` + `desktop/main.js` 为准：
//   mineradio-media-keys-configure（invoke）→ p3_media_keys_configure
//     Electron `configureMediaKeys(enabled)`：媒体键由渲染层 navigator.mediaSession
//     （WebView2 → SMTC）处理，这里只记录开关并报告 mode=smtc / nativeRegistered=false。
//   mineradio-thumbar-playback（send）      → p3_media_keys_set_thumbar_playing
//     Electron `setThumbarPlaying(playing)`：Rust 用 ITaskbarList3 添加/更新任务栏缩略图
//     三按钮（上一首 / 播放·暂停 / 下一首）；第二个参数 `labels` 是本模块扩展的可选
//     本地化提示文字 `{prev, play, pause, next}`（缺省用中文 fallback）。
//   缩略图按钮点击 → Rust 子类 emit 到既有 `mineradio-global-hotkey` 事件
//     （`{ action: 'prevTrack' | 'togglePlay' | 'nextTrack' }`），由 06-hotkeys.js 的
//     `bindHotkeySettings()` 监听并执行，无需新增订阅。
//   p3_media_keys_status                    → 诊断（媒体键模式 / 子类与按钮状态 / 最近错误）。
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

  // channel: mineradio-media-keys-configure（Electron preload.js configureMediaKeys）。
  // 返回 { ok:true, enabled, mode:'smtc', nativeRegistered:false, registered:[] }；
  // 即使后端返回 ok:false 也不抛错，前端 registerMediaKeys 只按本地开关继续。
  api.configureMediaKeys = function (enabled) {
    return call('p3_media_keys_configure', { enabled: enabled !== false });
  };

  // channel: mineradio-thumbar-playback（Electron preload.js setThumbarPlaying）。
  // 多余参数容错：labels 不是普通对象时传 null，Rust 保留上一次/默认提示文字。
  api.setThumbarPlaying = function (playing, labels) {
    var tips = null;
    if (labels && typeof labels === 'object' && !Array.isArray(labels)) {
      tips = {};
      ['prev', 'play', 'pause', 'next'].forEach(function (key) {
        if (typeof labels[key] === 'string') tips[key] = labels[key];
      });
    }
    return call('p3_media_keys_set_thumbar_playing', { playing: !!playing, labels: tips });
  };

  // 诊断：{ enabled, playing, mode, nativeRegistered, subclassInstalled, buttonsAdded,
  //          clicks, attempts, lastError, tips:{prev,play,pause,next} }。
  api.mediaKeysStatus = function () {
    return call('p3_media_keys_status');
  };
})();
