// 最底层的纯工具（原 public/js/modules/00-state/00a-shared-utils.js 的前 10 个函数）。
//
// 为什么在 core/：fx 存档读取层（features/fx/save-read.js）与 store/fx.js 在 ESM 阶段就要用它们，
// 而 classic 侧的调用点又遍布 130 个模块。函数本身零依赖、不碰 DOM / 全局状态，所以放这里既能让
// ESM 直接 import，也能由 js/legacy/bridge.js 在 classic 注入前挂回同名全局（classic 依旧按裸名调用）。
// 00a-shared-utils.js 现在只剩音频淡入淡出的存储键常量。
//
// 改这里必须同时核对 scripts/test-esm-modules.mjs 的 core/util 断言：两侧语义必须一致。

function clamp01(v) { return Math.max(0, Math.min(1, v)); }
export { clamp01 };

function rgbToHsl(r, g, b) {
  r /= 255; g /= 255; b /= 255;
  var max = Math.max(r, g, b), min = Math.min(r, g, b);
  var h = 0, s = 0, l = (max + min) / 2;
  if (max !== min) {
    var d = max - min;
    s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
    if (max === r) h = (g - b) / d + (g < b ? 6 : 0);
    else if (max === g) h = (b - r) / d + 2;
    else h = (r - g) / d + 4;
    h /= 6;
  }
  return { h: h, s: s, l: l };
}
export { rgbToHsl };

function hslToRgb(h, s, l) {
  function hue2rgb(p, q, t) {
    if (t < 0) t += 1;
    if (t > 1) t -= 1;
    if (t < 1 / 6) return p + (q - p) * 6 * t;
    if (t < 1 / 2) return q;
    if (t < 2 / 3) return p + (q - p) * (2 / 3 - t) * 6;
    return p;
  }
  var r, g, b;
  if (s === 0) r = g = b = l;
  else {
    var q = l < 0.5 ? l * (1 + s) : l + s - l * s;
    var p = 2 * l - q;
    r = hue2rgb(p, q, h + 1 / 3);
    g = hue2rgb(p, q, h);
    b = hue2rgb(p, q, h - 1 / 3);
  }
  return { r: Math.round(r * 255), g: Math.round(g * 255), b: Math.round(b * 255) };
}
export { hslToRgb };

function rgbCss(c, a) {
  if (a == null) return 'rgb(' + c.r + ',' + c.g + ',' + c.b + ')';
  return 'rgba(' + c.r + ',' + c.g + ',' + c.b + ',' + a + ')';
}
export { rgbCss };

function clampRange(v, min, max) { return Math.max(min, Math.min(max, v)); }
export { clampRange };

function normalizeCoverResolution(v) {
  return clampRange(Number(v) || 1, 0.75, 1.55);
}
export { normalizeCoverResolution };

function layoutNumber(value, fallback, min, max) {
  var n = Number(value);
  if (!isFinite(n)) n = Number(fallback);
  if (!isFinite(n)) n = min;
  return clampRange(n, min, max);
}
export { layoutNumber };

function layoutInteger(value, fallback, min, max) {
  return Math.round(layoutNumber(value, fallback, min, max));
}
export { layoutInteger };

function coverParticleGridForResolution(v) {
  var grid = Math.round(118 * normalizeCoverResolution(v));
  grid = Math.max(88, Math.min(183, grid));
  return grid % 2 ? grid : grid + 1;
}
export { coverParticleGridForResolution };

function normalizeHexColor(value, fallback) {
  var hex = String(value || '').trim();
  if (/^#[0-9a-f]{3}$/i.test(hex)) {
    hex = '#' + hex.charAt(1) + hex.charAt(1) + hex.charAt(2) + hex.charAt(2) + hex.charAt(3) + hex.charAt(3);
  }
  fallback = /^#[0-9a-f]{6}$/i.test(String(fallback || '')) ? String(fallback).toLowerCase() : '#a9b8c8';
  return /^#[0-9a-f]{6}$/i.test(hex) ? hex.toLowerCase() : fallback;
}
export { normalizeHexColor };
