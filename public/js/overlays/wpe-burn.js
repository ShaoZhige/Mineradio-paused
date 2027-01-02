// Wallpaper Engine「燃烧殆尽」过渡覆盖页（wpe-burn 窗口，方案 A 独立透明覆盖层）。
//
// 页面只做三件事：
//   1. 启动后向 Rust 拉取旧画面快照（原始二进制：24 字节头 + RGBA 像素，magic "MBRN"），
//      画到全屏 canvas 上，再报告 wpe_burn_overlay_ready —— 这一刻起旧画面才算被完整遮住。
//   2. 收到 Rust eval `window.__mineradioWpeBurnStart()` 后播放「不规则孔洞扩散 + 余烬」动画
//      （移植自社区二改版 startWallpaperEngineBurnTransition，参数与节奏保持一致）。
//   3. 动画结束（或出错）时把 canvas 清成完全透明，并调用 wpe_burn_overlay_finished，
//      由 Rust 关闭覆盖窗口；后续兜底由 Rust 看门狗负责。
//
// 本页属于覆盖窗口，不加载 index-loader / 主窗桥接脚本，只直接用 __TAURI_INTERNALS__.invoke。
(function () {
  'use strict';

  var HEADER_BYTES = 24;
  var MAGIC = 'MBRN';
  var SNAPSHOT_VERSION = 1;

  var canvas = document.getElementById('burn-canvas');
  var ctx = canvas.getContext('2d', { alpha: true });

  var internals = window.__TAURI_INTERNALS__;
  var width = 0;
  var height = 0;
  var durationMs = 2200;
  var generation = -1;
  var holes = [];
  var embers = [];
  var loaded = false;
  var started = false;
  var finished = false;
  var queuedStart = false;
  var raf = 0;
  var startedAt = 0;

  function invoke(command, args) {
    if (!internals || typeof internals.invoke !== 'function') {
      return Promise.reject(new Error('WPE_BURN_NO_TAURI'));
    }
    try {
      return Promise.resolve(internals.invoke(command, args || {}));
    } catch (error) {
      return Promise.reject(error);
    }
  }

  function sleep(ms) {
    return new Promise(function (resolve) {
      setTimeout(resolve, ms);
    });
  }

  function toBytes(raw) {
    if (!raw) return null;
    if (raw instanceof Uint8Array) return raw;
    if (raw instanceof ArrayBuffer) return new Uint8Array(raw);
    if (ArrayBuffer.isView(raw)) return new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength);
    if (Array.isArray(raw)) return Uint8Array.from(raw);
    return null;
  }

  // 等两帧让快照真正上屏后再报告 ready；若 rAF 被节流（极端情况），用定时器兜底不让 prepare 干等。
  function afterPaint(callback) {
    var fired = false;
    function once() {
      if (fired) return;
      fired = true;
      callback();
    }
    requestAnimationFrame(function () {
      requestAnimationFrame(once);
    });
    setTimeout(once, 220);
  }

  function finish(reason) {
    if (finished) return;
    finished = true;
    if (raf) {
      cancelAnimationFrame(raf);
      raf = 0;
    }
    try {
      ctx.globalCompositeOperation = 'source-over';
      ctx.globalAlpha = 1;
      ctx.clearRect(0, 0, canvas.width, canvas.height);
    } catch (_) {}
    holes = [];
    embers = [];
    if (generation >= 0) {
      invoke('wpe_burn_overlay_finished', { generation: generation }).catch(function () {});
    }
    void reason;
  }

  // ---- 1. 拉取快照并铺满 canvas --------------------------------------------
  function loadSnapshot() {
    return invoke('wpe_burn_snapshot').then(toBytes);
  }

  function drawSnapshot(bytes) {
    if (!bytes || bytes.byteLength < HEADER_BYTES) throw new Error('WPE_BURN_SNAPSHOT_SHORT');
    if (String.fromCharCode(bytes[0], bytes[1], bytes[2], bytes[3]) !== MAGIC) {
      throw new Error('WPE_BURN_SNAPSHOT_MAGIC');
    }
    var view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    var version = view.getUint32(4, true);
    if (version !== SNAPSHOT_VERSION) throw new Error('WPE_BURN_SNAPSHOT_VERSION');
    width = view.getUint32(8, true);
    height = view.getUint32(12, true);
    durationMs = Math.max(1, view.getUint32(16, true));
    generation = view.getUint32(20, true);
    var pixelBytes = width * height * 4;
    if (width <= 0 || height <= 0 || bytes.byteLength < HEADER_BYTES + pixelBytes) {
      throw new Error('WPE_BURN_SNAPSHOT_TRUNCATED');
    }
    canvas.width = width;
    canvas.height = height;
    var image = ctx.createImageData(width, height);
    image.data.set(bytes.subarray(HEADER_BYTES, HEADER_BYTES + pixelBytes));
    ctx.putImageData(image, 0, 0);
    loaded = true;
  }

  function boot() {
    var attempt = 0;
    function tryLoad() {
      attempt += 1;
      return loadSnapshot().then(function (bytes) {
        drawSnapshot(bytes);
      }).catch(function (error) {
        if (attempt >= 3 || finished) throw error;
        return sleep(110).then(tryLoad);
      });
    }
    return tryLoad().then(function () {
      return new Promise(function (resolve) {
        afterPaint(function () {
          invoke('wpe_burn_overlay_ready', { generation: generation }).then(
            function () {
              resolve();
            },
            function () {
              resolve();
            }
          );
        });
      });
    }).then(function () {
      if (finished) return;
      if (queuedStart) {
        queuedStart = false;
        begin();
      }
    }).catch(function () {
      // 快照拿不到 / 绘制失败：不能留下一个空覆盖层，交给 Rust 看门狗（加载超时）收尾。
      finished = true;
    });
  }

  // ---- 2. 孔洞 + 余烬动画（对齐二改版 startWallpaperEngineBurnTransition）----
  function seedHoles() {
    holes = [];
    embers = [];
    var count = 13 + Math.floor(Math.random() * 7);
    var diagonal = Math.hypot(width, height);
    for (var i = 0; i < count; i++) {
      holes.push({
        x: Math.random() * width,
        y: Math.random() * height,
        r: 8 + Math.random() * 22,
        growth: 1.1 + Math.random() * 1.6,
        maxR: diagonal * (0.45 + Math.random() * 0.4),
      });
    }
  }

  function begin() {
    if (started || finished || !loaded) return;
    started = true;
    seedHoles();
    startedAt = 0;
    raf = requestAnimationFrame(tick);
  }

  function tick(now) {
    if (finished) return;
    if (!startedAt) {
      startedAt = now;
      // 第一帧的 now 可能早于首次 rAF 的时间基准，保险起见重置。
    }
    var elapsed = Math.max(0, now - startedAt);
    var progress = Math.min(1, elapsed / durationMs);
    var done = true;
    var t = now * 0.001;
    var TWO_PI = Math.PI * 2;

    ctx.globalCompositeOperation = 'destination-out';
    ctx.globalAlpha = 1;

    for (var i = 0; i < holes.length; i++) {
      var hole = holes[i];
      if (hole.r < hole.maxR) {
        hole.r = Math.min(hole.maxR, hole.r + hole.growth * (1.15 + progress * 1.35));
        done = false;
      }
      // 不规则主孔：三个不同频率的正弦扰动，边缘随时间蠕动、随时间扩大。
      var steps = 30;
      ctx.beginPath();
      for (var s = 0; s <= steps; s++) {
        var ang = (s / steps) * TWO_PI;
        var wob = 0.22 * Math.sin(ang * 5 + t * 1.6 + hole.x * 0.01) +
          0.15 * Math.sin(ang * 9 - t * 2.3 + hole.y * 0.013) +
          0.10 * Math.sin(ang * 14 + t * 0.8 + hole.r);
        var rad = hole.r * (1 + wob);
        var px = hole.x + Math.cos(ang) * rad;
        var py = hole.y + Math.sin(ang) * rad;
        if (s === 0) ctx.moveTo(px, py);
        else ctx.lineTo(px, py);
      }
      ctx.closePath();
      ctx.fill();
      // 随孔剥落的碎片。
      for (var c = 0; c < 12; c++) {
        var ca = Math.random() * TWO_PI;
        var crad = hole.r * (0.75 + Math.random() * 0.9);
        var cr = 3 + Math.random() * 14;
        ctx.beginPath();
        ctx.arc(hole.x + Math.cos(ca) * crad, hole.y + Math.sin(ca) * crad, cr, 0, TWO_PI);
        ctx.fill();
      }
      // 烧焦边缘的残留环（越外越淡）。
      for (var f = 1; f <= 4; f++) {
        ctx.globalAlpha = 0.12 / f;
        ctx.beginPath();
        ctx.arc(hole.x, hole.y, hole.r * (1 + f * 0.09), 0, TWO_PI);
        ctx.fill();
      }
      ctx.globalAlpha = 1;
      // 从孔边甩出的余烬。
      if (embers.length < 140 && Math.random() < 0.55) {
        embers.push({
          x: hole.x + (Math.random() - 0.5) * hole.r * 2,
          y: hole.y + (Math.random() - 0.5) * hole.r * 2,
          vx: (Math.random() - 0.5) * 1.4,
          vy: -(0.4 + Math.random() * 1.8),
          life: 0,
        });
      }
    }

    // 余烬用 lighter 叠加，越飘越淡。
    ctx.globalCompositeOperation = 'lighter';
    for (var e = embers.length - 1; e >= 0; e--) {
      var em = embers[e];
      em.x += em.vx;
      em.y += em.vy;
      em.vy -= 0.02;
      em.life += 0.016;
      if (em.life >= 1.4) {
        embers.splice(e, 1);
        continue;
      }
      ctx.globalAlpha = (1 - em.life / 1.4) * 0.9;
      ctx.fillStyle = Math.random() < 0.3 ? '#ffd27a' : '#ff7a3d';
      ctx.beginPath();
      ctx.arc(em.x, em.y, 1 + Math.random() * 1.9, 0, TWO_PI);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
    ctx.fillStyle = '#000';
    ctx.globalCompositeOperation = 'source-over';

    if (done || progress >= 1) {
      finish('done');
      return;
    }
    raf = requestAnimationFrame(tick);
  }

  // ---- 3. Rust 通过 eval 触发开播 -----------------------------------------
  window.__mineradioWpeBurnStart = function () {
    if (finished) return;
    if (!loaded) {
      queuedStart = true;
      return;
    }
    if (!started) begin();
  };

  boot();
})();
