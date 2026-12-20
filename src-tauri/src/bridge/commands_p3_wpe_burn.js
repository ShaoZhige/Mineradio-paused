// P3 Wallpaper Engine「燃烧殆尽」过渡（方案 A：独立覆盖层窗口 wpe-burn）。
//
// 由 `src-tauri/src/bridge/mod.rs` 拼进主窗注入的 commands.js；覆盖窗口本身页面也会拿到
// 同一份注入脚本，所以这里按 `location.pathname` 跳过 `/wpe-burn.html`（覆盖页只直接调
// `__TAURI_INTERNALS__.invoke`），也不碰桌面歌词窗口。
//
// 对外挂在 `window.desktopWindow` 上：
//   wpeBurnPrepare({durationMs}) → invoke('wpe_burn_prepare')   （截旧画面 + 建/复用覆盖窗）
//   wpeBurnReveal()              → invoke('wpe_burn_reveal')    （开始揭晓动画）
//   wpeBurnCancel()              → invoke('wpe_burn_cancel')    （撤销，不做动画）
//   wpeBurnStatus()              → invoke('wpe_burn_status')    （轮询状态）
// 每个方法统一返回 `{ok, ...}` / `{ok:false, error}`（与 commands_p3_window.js 的 call 一致）。
(function () {
  'use strict';

  var internals = typeof window !== 'undefined' ? window.__TAURI_INTERNALS__ : null;
  if (!internals || typeof internals.invoke !== 'function') return;

  var path = typeof location !== 'undefined' && location.pathname ? location.pathname : '';
  if (path.indexOf('/wpe-burn.html') >= 0 || path.indexOf('/desktop-lyrics.html') >= 0) return;

  var api = typeof window !== 'undefined' ? window.desktopWindow : null;
  if (!api) return;

  function failure(error) {
    return {
      ok: false,
      error: String(error && error.message ? error.message : error || 'INVOKE_FAILED'),
    };
  }

  function call(command, args) {
    try {
      return internals.invoke(command, args || {}).catch(failure);
    } catch (error) {
      return Promise.resolve(failure(error));
    }
  }

  api.wpeBurnPrepare = function (options) {
    var durationMs = options && typeof options.durationMs === 'number' && isFinite(options.durationMs)
      ? Math.round(options.durationMs)
      : null;
    return call('wpe_burn_prepare', { durationMs: durationMs });
  };
  api.wpeBurnReveal = function () {
    return call('wpe_burn_reveal');
  };
  api.wpeBurnCancel = function () {
    return call('wpe_burn_cancel');
  };
  api.wpeBurnStatus = function () {
    return call('wpe_burn_status');
  };
})();
