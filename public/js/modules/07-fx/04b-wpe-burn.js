// Wallpaper Engine「燃烧殆尽」过渡 —— 主窗侧 helper（方案 A：独立覆盖层窗口 wpe-burn）。
//
// 切换壁纸由 `js/features/wallpaper/rotation.js` 的 rotation 逻辑发起，本文件只提供全局契约：
//   window.MineradioWpeBurn.prepare({durationMs}) → Promise
//       截取主窗当前画面并盖上覆盖层；resolve 表示旧画面已被覆盖（此后可安全切换底层场景）。
//       durationMs 是**之后 reveal 的揭晓动画时长**（400–8000ms，默认 2200），不是 prepare 的等待上限。
//       覆盖层会一直保持到 reveal()/cancel()，不会自动收走（Rust 侧只有 30s 空闲兜底）。
//       失败 / 不可用时 reject（调用方 try/catch 后直接切换即可）。
//   window.MineradioWpeBurn.reveal() → Promise
//       开始「不规则孔洞扩散 + 余烬」揭晓动画；动画播完且覆盖窗关闭后 resolve(true)，否则 false。
//       永不 reject。若在旧画面尚未画完时调用，Rust 侧会记下 pending 并在就绪后立刻开始，不会丢。
//   window.MineradioWpeBurn.cancel() → Promise
//       撤销过渡并关闭覆盖窗，永不 reject。
//   window.MineradioWpeBurn.isAvailable() → boolean（同步）
//       覆盖层桥接命令是否已注入且可用；不可用时调用方应直接切换。
//
// 本文件是顶层 IIFE（loader 以外部脚本按顺序注入，文件间共享全局作用域），加载即自注册。
(function () {
  'use strict';

  var DEFAULT_DURATION_MS = 2200;
  var MIN_DURATION_MS = 400;
  var MAX_DURATION_MS = 8000;
  // prepare 后等 Rust 状态变成 covered/revealing 的最长等待（Rust 侧页面加载兜底是 5s）。
  var COVER_WAIT_MS = 3500;
  var POLL_INTERVAL_MS = 40;
  var REVEAL_TAIL_MS = 5000;

  var state = { durationMs: DEFAULT_DURATION_MS };

  function bridge() {
    try {
      var api = typeof window !== 'undefined' ? window.desktopWindow : null;
      if (!api || typeof api.wpeBurnPrepare !== 'function') return null;
      if (typeof api.wpeBurnReveal !== 'function' || typeof api.wpeBurnStatus !== 'function') return null;
      if (typeof api.wpeBurnCancel !== 'function') return null;
      return api;
    } catch (_) {
      return null;
    }
  }

  function isAvailable() {
    return !!bridge();
  }

  function clampDuration(value) {
    var n = Number(value);
    if (!isFinite(n) || n <= 0) return DEFAULT_DURATION_MS;
    return Math.round(Math.min(MAX_DURATION_MS, Math.max(MIN_DURATION_MS, n)));
  }

  function sleep(ms) {
    return new Promise(function (resolve) {
      setTimeout(resolve, ms);
    });
  }

  function readStatus(api) {
    try {
      return Promise.resolve(api.wpeBurnStatus()).catch(function () {
        return null;
      });
    } catch (_) {
      return Promise.resolve(null);
    }
  }

  function safeCancel(api) {
    try {
      Promise.resolve(api.wpeBurnCancel()).catch(function () {});
    } catch (_) {
      // 忽略：cancel 只是兜底清理
    }
  }

  function waitCovered(api, startedAt) {
    var deadline = startedAt + COVER_WAIT_MS;
    return (function poll() {
      return readStatus(api).then(function (s) {
        if (s && s.active === true && (s.phase === 'covered' || s.phase === 'revealing')) return true;
        if (s && s.ok !== false && s.active === false) {
          // 覆盖窗已经自行关掉（加载失败/主窗隐藏/超时）：不能再切底层，按不可用处理。
          return Promise.reject(new Error('WPE_BURN_OVERLAY_DISMISSED'));
        }
        if (Date.now() >= deadline) {
          safeCancel(api);
          return Promise.reject(new Error('WPE_BURN_COVER_TIMEOUT'));
        }
        return sleep(POLL_INTERVAL_MS).then(poll);
      });
    })();
  }

  function prepare(options) {
    var api = bridge();
    if (!api) return Promise.reject(new Error('WPE_BURN_UNAVAILABLE'));
    var durationMs = clampDuration(options && options.durationMs);
    var startedAt = Date.now();
    return Promise.resolve()
      .then(function () {
        return api.wpeBurnPrepare({ durationMs: durationMs });
      })
      .then(function (result) {
        if (!result || result.ok !== true) {
          throw new Error((result && result.error) || 'WPE_BURN_PREPARE_FAILED');
        }
        state.durationMs = clampDuration(result.durationMs || durationMs);
        return waitCovered(api, startedAt);
      })
      .then(function () {
        return { ok: true, durationMs: state.durationMs };
      });
  }

  function waitFinished(api, startedAt, durationMs) {
    var deadline = startedAt + Math.max(durationMs, 1000) + REVEAL_TAIL_MS;
    return (function poll() {
      return readStatus(api).then(function (s) {
        if (!s || s.ok === false) return false;
        if (s.active !== true) return true;
        if (Date.now() >= deadline) {
          safeCancel(api);
          return false;
        }
        return sleep(POLL_INTERVAL_MS + 10).then(poll);
      });
    })();
  }

  function reveal() {
    var api = bridge();
    if (!api) return Promise.resolve(false);
    var startedAt = Date.now();
    var durationMs = state.durationMs;
    try {
      return Promise.resolve(api.wpeBurnReveal())
        .then(function (result) {
          if (!result || result.ok !== true) return false;
          if (result.active !== true) return true;
          return waitFinished(api, startedAt, durationMs);
        })
        .catch(function () {
          return false;
        });
    } catch (_) {
      return Promise.resolve(false);
    }
  }

  function cancel() {
    var api = bridge();
    if (!api) return Promise.resolve(false);
    try {
      return Promise.resolve(api.wpeBurnCancel()).then(
        function (result) {
          return !!(result && result.ok);
        },
        function () {
          return false;
        },
      );
    } catch (_) {
      return Promise.resolve(false);
    }
  }

  window.MineradioWpeBurn = {
    prepare: prepare,
    reveal: reveal,
    cancel: cancel,
    isAvailable: isAvailable,
  };
})();
