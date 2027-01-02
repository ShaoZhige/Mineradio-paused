// Fx 存档读取层（期 3c：原 00-state/05a-fx-save-read.js + 04-fx-defaults.js 的纯函数，方案 02 Phase 2b）。
//
// 只做「读视觉存档 → 归一化成 fx 字段」，写入/持久化在 02-visual/04-visual-settings-persistence.js。
// 06-fx-runtime-layout.js 在顶层调 initStoreFx()，由这里按「FX_DEFAULTS + readSavedLyricLayout()」
// 装配 store/fx.js 的运行期对象。顺序与原 classic 完全一致：initStoreFx() 在 classic 注入的
// 06 求值那一刻才运行，此时 00b 的 customLyricFonts 以及 00d 的用户配置回填、00a 的纯工具、
// 00-core 的存储键常量都已就位（预设常量与纯工具已随本批迁到 store/fx.js 与 core/util.js）。
//
// 与迁移前逐条一致：存储键、读取优先级（localStorage/旧 lyric-layout 键 ↔ 磁盘 autosave ↔ 打包默认
// 快照）、各字段的归一化范围与缺键方向（bloom 默认关 === true、edge 默认开 !== false、
// beatAnalysis 只认 === true）都没有改。scripts/fixtures/fx-defaults.snapshot.json 与
// scripts/test-esm-modules.mjs 锁定默认值与读取结果。
//
// 跨到 classic 的运行时依赖一律在调用时经 window 取（ESM 早于 classic 求值，顶层取会是 undefined）：
//   - customLyricFonts（00b-local-readers.js 初始化）：自定义歌词字体 key 的合法性判断；
//   - runtimeCoverParticleGridBudget（12-particle-budget.js）：封面粒子实际生效网格的预算扣减。

import {
  FX_DEFAULTS,
  MAX_VISUAL_PRESET_INDEX,
  VISUAL_PRESET_SCHEMA,
  setFx,
} from '../../store/fx.js';
import {
  clampRange,
  coverParticleGridForResolution,
  layoutInteger,
  layoutNumber,
  normalizeCoverResolution,
  normalizeHexColor,
} from '../../core/util.js';
import { readRaw, writeJson, removeRaw } from '../../core/storage.js';

export { MAX_VISUAL_PRESET_INDEX, VISUAL_PRESET_SCHEMA };

// ── 来自原 04-fx-defaults.js 的纯函数（FX_DEFAULTS 本体已搬到 store/fx.js）─────────────

export function normalizeWallpaperFps(value) {
  var n = Number(value);
  if (!isFinite(n) || n <= 0) return 30;
  if (n <= 26) return 24;
  if (n <= 45) return 30;
  return 60;
}

// Scene 玻璃采样要把壁纸像素抓进 Chromium，走的是 Windows Graphics Capture。
// 该系统能力只在 Win11（build 22000+）允许关闭捕获边框，Win10 会留下一圈常驻黄框，
// 所以在 Win10 上默认关掉采样；用户仍可在设置里手动打开（会收到一次黄框提示）。
// Borderless capture requires Win11 (build >= 22000); Win10 always paints the
// capture border, so the sampler defaults to off there and stays user-overridable.
export function wallpaperEngineBorderlessCaptureSupported() {
  try {
    var release = typeof window !== 'undefined' && window.desktopWindow && window.desktopWindow.systemRelease;
    // 拿不到系统版本时不猜：宁可少一个玻璃增强，也不让用户无故看到捕获黄框。
    if (typeof release !== 'string' || !release) return false;
    var parts = release.split('.');
    var major = Number(parts[0]) || 0;
    var build = Number(parts[2]) || 0;
    if (major > 10) return true;
    return major === 10 && build >= 22000;
  } catch (e) {
    return false;
  }
}

export function normalizeForegroundFpsMode(value) {
  var mode = String(value || '').trim().toLowerCase();
  if (mode === 'vsync' || mode === 'adaptive') return mode;
  if (/^(45|60|75|90|120)$/.test(mode)) return mode;
  return FX_DEFAULTS.foregroundFpsMode || 'vsync';
}

export function foregroundFixedFpsForMode(mode) {
  mode = normalizeForegroundFpsMode(mode);
  if (mode === 'vsync') return 0;
  if (mode === 'adaptive') return null;
  return Math.max(1, Number(mode) || 60);
}

// 打包默认视觉快照的 raw 形态（原 05-packaged-fx-archive.js 的 packagedDefaultLyricLayoutRaw）。
// 首次启动（无任何存档）时 readCurrentFxAutosaveRaw() 回退到它；wallpaperEngineGlassSampler
// 必须取本机判定结果，避免 Win10 从基线继承到开启态而画出捕获黄框。
export function packagedDefaultLyricLayoutRaw() {
  return Object.assign({ desktopLyricsSchema: 'desktop-lyrics-v3' }, FX_DEFAULTS, {
    visualPresetSchema: VISUAL_PRESET_SCHEMA,
    wallpaperEngineGlassSampler: wallpaperEngineBorderlessCaptureSupported(),
  });
}

// ── 以下为原 05a-fx-save-read.js 正文 ───────────────────────────────────────────────

export function normalizePerformanceBackgroundMode(v, liveKeepFallback) {
  var value = String(v || '');
  if (value === 'keep' || liveKeepFallback === true) return 'keep';
  if (value === 'release') return 'release';
  return 'auto';
}
export function normalizePerformanceQuality(v) {
  var value = String(v || '');
  return /^(eco|balanced|high|ultra)$/.test(value) ? value : FX_DEFAULTS.performanceQuality;
}
export function normalizeLyricTextureClarity(v) {
  var value = Number(v);
  if (!isFinite(value)) value = Number(FX_DEFAULTS.lyricTextureClarity) || 1;
  // Compatibility with the short-lived 1 / 1.25 / 1.5 experiment.  New
  // archives store the user-facing raster multiplier directly as 1..4.
  if (Math.abs(value - 1.25) < 0.001) return 2;
  if (Math.abs(value - 1.5) < 0.001) return 4;
  return clampRange(Math.round(value), 1, 4);
}
// 标签必须显示**实际生效**的网格，而不是用户请求的那个：预算是从上面压下来的（请求 183x183、
// eco 档实际只画 163x163 就是这么来的），报一个没在画的数字会让用户以为自己已经调到位了。
// The label must show the grid that is actually in effect, not the one that was asked for: the budget
// pushes down from above (a requested 183x183 draws 163x163 on the eco tier), so reporting a number
// that is not being drawn makes the user think the setting already bottomed out.
export function coverParticleCountLabel(v) {
  var requested = coverParticleGridForResolution(v);
  // runtimeCoverParticleGridBudget 由 12-particle-budget.js 挂全局，调用时再取。
  var budget = typeof window !== 'undefined' && typeof window.runtimeCoverParticleGridBudget === 'function'
    ? window.runtimeCoverParticleGridBudget : null;
  var grid = budget ? budget(requested) : requested;
  return grid + 'x' + grid;
}
export function coverTextureSizeForResolution(v) {
  v = normalizeCoverResolution(v);
  if (v >= 1.32) return 512;
  if (v >= 1.10) return 384;
  return 256;
}
export function plainCurrentFxAutosavePayload(value) {
  return value && typeof value === 'object' && !Array.isArray(value) ? value : null;
}
export function currentFxAutosaveTimestamp(raw) {
  raw = plainCurrentFxAutosavePayload(raw);
  if (!raw) return 0;
  var n = Number(raw.autosavedAt || raw.savedAt || 0);
  return isFinite(n) ? n : 0;
}
export function parseCurrentFxAutosaveText(rawText) {
  if (!rawText) return null;
  try {
    return plainCurrentFxAutosavePayload(JSON.parse(rawText));
  } catch (e) {
    return null;
  }
}
export function repairCurrentFxAutosaveLocalMirror(payload) {
  payload = plainCurrentFxAutosavePayload(payload);
  if (!payload) return;
  writeJson(window.CURRENT_FX_AUTOSAVE_STORE_KEY, payload);
  removeRaw(window.LYRIC_LAYOUT_STORE_KEY);
}
export function readDesktopCurrentFxAutosaveRaw() {
  try {
    var bridge = typeof window !== 'undefined' ? window.desktopWindow : null;
    if (!bridge || typeof bridge.readCurrentFxAutosaveSync !== 'function') return null;
    var result = bridge.readCurrentFxAutosaveSync();
    return plainCurrentFxAutosavePayload(result && result.payload);
  } catch (e) {
    console.warn('[FxAutosave] desktop read failed:', e);
    return null;
  }
}
export function chooseCurrentFxAutosaveRaw(localRaw, diskRaw) {
  if (localRaw && diskRaw) {
    var localHasUserVisual = currentFxAutosaveHasUserVisualState(localRaw);
    var diskHasUserVisual = currentFxAutosaveHasUserVisualState(diskRaw);
    if (diskHasUserVisual && !localHasUserVisual) {
      repairCurrentFxAutosaveLocalMirror(diskRaw);
      return diskRaw;
    }
    if (localHasUserVisual && !diskHasUserVisual) return localRaw;
    if (currentFxAutosaveTimestamp(diskRaw) >= currentFxAutosaveTimestamp(localRaw)) {
      repairCurrentFxAutosaveLocalMirror(diskRaw);
      return diskRaw;
    }
    return localRaw;
  }
  if (diskRaw) {
    repairCurrentFxAutosaveLocalMirror(diskRaw);
    return diskRaw;
  }
  return localRaw;
}
// 「这份存档里带不带用户主动改过的视觉状态」——用于在 localStorage 与磁盘两份存档之间挑一份。
// 它原本在 02-visual/04（写入半部），但读取半部要用它做选择，所以跟着读取一起前移。
// Which of two archives carries real user visual state — used to pick between the localStorage
// and disk copies. It used to live in 02-visual/04 with the write half; the read half needs it.
export function currentFxAutosaveHasUserVisualState(raw) {
  raw = plainCurrentFxAutosavePayload(raw);
  if (!raw) return false;
  if (raw.autosaveUser === true) return true;
  if (raw.lyricColorMode === 'custom' || raw.lyricHighlightMode === 'custom') return true;
  if (raw.lyricGlowLinked === false) return true;
  if (normalizeHexColor(raw.lyricColor || FX_DEFAULTS.lyricColor, FX_DEFAULTS.lyricColor) !== normalizeHexColor(FX_DEFAULTS.lyricColor, '#a9b8c8')) return true;
  if (normalizeHexColor(raw.lyricHighlightColor || FX_DEFAULTS.lyricHighlightColor, FX_DEFAULTS.lyricHighlightColor) !== normalizeHexColor(FX_DEFAULTS.lyricHighlightColor, '#fac900')) return true;
  if (normalizeHexColor(raw.lyricGlowColor || FX_DEFAULTS.lyricGlowColor, FX_DEFAULTS.lyricGlowColor) !== normalizeHexColor(FX_DEFAULTS.lyricGlowColor, '#008aff')) return true;
  if (layoutNumber(raw.controlGlassChromaticOffset, FX_DEFAULTS.controlGlassChromaticOffset, 30, 140) !== layoutNumber(FX_DEFAULTS.controlGlassChromaticOffset, 90, 30, 140)) return true;
  return false;
}
export function readCurrentFxAutosaveStorageRaw() {
  var localRaw = null;
  try {
    var rawText = readRaw(window.CURRENT_FX_AUTOSAVE_STORE_KEY);
    if (!rawText) rawText = readRaw(window.LYRIC_LAYOUT_STORE_KEY);
    localRaw = parseCurrentFxAutosaveText(rawText);
  } catch (e) { }
  var diskRaw = readDesktopCurrentFxAutosaveRaw();
  return chooseCurrentFxAutosaveRaw(localRaw, diskRaw);
}
export function readCurrentFxAutosaveRaw() {
  var storedRaw = readCurrentFxAutosaveStorageRaw();
  if (storedRaw) return storedRaw;
  return packagedDefaultLyricLayoutRaw();
}
export function normalizeSavedLyricDisplayMode(mode) {
  mode = String(mode || 'single');
  return /^(single|dual|triple|cinema|custom)$/.test(mode) ? mode : 'single';
}
export function normalizeSavedLyricTranslationMode(mode) {
  mode = String(mode || 'off');
  return /^(off|current|dual|multi)$/.test(mode) ? mode : 'off';
}
export function normalizeSavedLyricMotionStyle(style) {
  style = String(style || 'float');
  return /^(glass|smooth|float|quick|shine|glitch)$/.test(style) ? style : 'float';
}
export function normalizeSavedLyricStyle(style) {
  style = String(style || 'default');
  return style === 'classic' || style === 'sonnet' ? style : 'default';
}
export function readSavedLyricLayoutCriticalFallback(raw, err) {
  raw = plainCurrentFxAutosavePayload(raw);
  if (err) {
    try {
      console.warn('[FxAutosave] startup layout read fallback:', err);
    } catch (logError) { }
  }
  if (!raw) return {};
  return {
    lyricColorMode: raw.lyricColorMode === 'custom' ? 'custom' : 'auto',
    lyricColor: normalizeHexColor(raw.lyricColor || FX_DEFAULTS.lyricColor || '#a9b8c8', FX_DEFAULTS.lyricColor || '#a9b8c8'),
    lyricHighlightMode: raw.lyricHighlightMode === 'custom' ? 'custom' : 'auto',
    lyricHighlightColor: normalizeHexColor(raw.lyricHighlightColor || FX_DEFAULTS.lyricHighlightColor || '#fac900', FX_DEFAULTS.lyricHighlightColor || '#fac900'),
    lyricGlowLinked: raw.lyricGlowLinked !== false,
    lyricGlowColor: normalizeHexColor(raw.lyricGlowColor || FX_DEFAULTS.lyricGlowColor || '#008aff', FX_DEFAULTS.lyricGlowColor || '#008aff'),
    lyricDisplayMode: normalizeSavedLyricDisplayMode(raw.lyricDisplayMode || FX_DEFAULTS.lyricDisplayMode),
    lyricTranslationMode: normalizeSavedLyricTranslationMode(raw.lyricTranslationMode || FX_DEFAULTS.lyricTranslationMode),
    lyricMotionStyle: normalizeSavedLyricMotionStyle(raw.lyricMotionStyle || FX_DEFAULTS.lyricMotionStyle),
    lyricStyle: normalizeSavedLyricStyle(raw.lyricStyle || FX_DEFAULTS.lyricStyle),
    lyricVerticalFloat: raw.lyricVerticalFloat !== false,
    lyricCustomLineCount: layoutInteger(raw.lyricCustomLineCount, FX_DEFAULTS.lyricCustomLineCount, 1, 10),
    controlGlassChromaticOffset: layoutNumber(raw.controlGlassChromaticOffset, FX_DEFAULTS.controlGlassChromaticOffset, 30, 140)
  };
}
export function readSavedLyricLayout() {
  var raw = null;
  try {
    raw = readCurrentFxAutosaveRaw();
    var savedPreset = clampRange(Number(raw.preset) || 0, 0, MAX_VISUAL_PRESET_INDEX);
    if (savedPreset === 3 && raw.visualPresetSchema !== VISUAL_PRESET_SCHEMA) {
      savedPreset = 5;
    }
    var savedBgColor = normalizeHexColor(raw.backgroundColor || '#000000', '#000000');
    var savedBgOpacity = clampRange(raw.backgroundOpacity == null ? FX_DEFAULTS.backgroundOpacity : Number(raw.backgroundOpacity), 0, 1);
    var savedWindowBgOpacity = clampRange(raw.windowBackgroundOpacity == null ? FX_DEFAULTS.windowBackgroundOpacity : Number(raw.windowBackgroundOpacity), 0, 1);
    var savedBgGlassOpacity = clampRange(raw.backgroundGlassOpacity == null ? FX_DEFAULTS.backgroundGlassOpacity : Number(raw.backgroundGlassOpacity), 0, 1);
    // 圆角是 0~48 的整数像素，0（直角）必须能存下来，所以用 layoutNumber 兜默认值而不是 ||。
    // The shell radius is a 0~48 integer; 0 (square) has to survive a round trip.
    var savedWindowCornerRadius = layoutNumber(raw.windowCornerRadius, FX_DEFAULTS.windowCornerRadius, 0, 120);
    var savedBgCropX = layoutNumber(raw.backgroundMediaCropX, FX_DEFAULTS.backgroundMediaCropX, 0, 100);
    var savedBgCropY = layoutNumber(raw.backgroundMediaCropY, FX_DEFAULTS.backgroundMediaCropY, 0, 100);
    var savedBgZoom = layoutNumber(raw.backgroundMediaZoom, FX_DEFAULTS.backgroundMediaZoom, 1, 2.8);
    var savedGlassOffset = layoutNumber(raw.controlGlassChromaticOffset, FX_DEFAULTS.controlGlassChromaticOffset, 30, 140);
    var savedPlaylistPanelGlassBlur = clampRange(raw.playlistPanelGlassBlur == null ? FX_DEFAULTS.playlistPanelGlassBlur : Number(raw.playlistPanelGlassBlur), 14, 60);
    var savedPlaylistPanelGlassDensity = clampRange(raw.playlistPanelGlassDensity == null ? FX_DEFAULTS.playlistPanelGlassDensity : Number(raw.playlistPanelGlassDensity), 0.55, 1);
    var savedPlaylistPanelOpenDuration = clampRange(raw.playlistPanelOpenDuration == null ? FX_DEFAULTS.playlistPanelOpenDuration : Number(raw.playlistPanelOpenDuration), 0.08, 0.72);
    var savedPlaylistPanelCloseDuration = clampRange(raw.playlistPanelCloseDuration == null ? FX_DEFAULTS.playlistPanelCloseDuration : Number(raw.playlistPanelCloseDuration), 0.06, 0.48);
    var savedBgMode = /^(cover|custom)$/.test(String(raw.backgroundColorMode || '')) ? String(raw.backgroundColorMode) : '';
    var savedBgCustom = savedBgMode
      ? savedBgMode === 'custom'
      : (raw.backgroundColorCustom === true || (raw.backgroundColorCustom !== false && savedBgColor !== '#000000') || savedBgOpacity < 1);
    var savedBgMedia = normalizeCustomBackgroundMedia(raw.backgroundMedia || raw.backgroundImage);
    var savedBgAlbumCover = raw.backgroundAlbumCover === true || !!(savedBgMedia && savedBgMedia.type === 'album');
    var desktopLyricsSchemaReady = raw.desktopLyricsSchema === 'desktop-lyrics-v3';
    var savedShelfCameraMode = normalizeShelfCameraMode(raw.shelfCameraMode || FX_DEFAULTS.shelfCameraMode);
    var savedShelfAngleManual = raw.shelfAngleYManual === true;
    var savedShelfAngle = savedShelfAngleManual
      ? clampRange(raw.shelfAngleY == null ? shelfDefaultAngleForCameraMode(savedShelfCameraMode) : Number(raw.shelfAngleY), -30, 30)
      : shelfDefaultAngleForCameraMode(savedShelfCameraMode);
    var savedShelfMode = /^(off|side|stage)$/.test(String(raw.shelf || '')) ? raw.shelf : FX_DEFAULTS.shelf;
    var savedShelfPresence = savedShelfMode === 'off' ? 'auto' : normalizeShelfPresence(raw.shelfPresence || FX_DEFAULTS.shelfPresence);
    var savedShelfPinnedOpen = savedShelfMode === 'side' && savedShelfPresence === 'always' && raw.shelfPinnedOpen === true;
    return {
      preset: savedPreset,
      intensity: layoutNumber(raw.intensity, FX_DEFAULTS.intensity, 0.2, 1.6),
      cinemaShake: layoutNumber(raw.cinemaShake, FX_DEFAULTS.cinemaShake, 0, 1.8),
      depth: layoutNumber(raw.depth, FX_DEFAULTS.depth, 0.2, 1.8),
      point: layoutNumber(raw.point, FX_DEFAULTS.point, 0.5, 2.2),
      speed: layoutNumber(raw.speed, FX_DEFAULTS.speed, 0.2, 2.5),
      twist: layoutNumber(raw.twist, FX_DEFAULTS.twist, 0, 0.6),
      color: layoutNumber(raw.color, FX_DEFAULTS.color, 0.5, 2.0),
      scatter: layoutNumber(raw.scatter, FX_DEFAULTS.scatter, 0, 0.5),
      bgFade: layoutNumber(raw.bgFade, FX_DEFAULTS.bgFade, 0, 1.2),
      bloomStrength: layoutNumber(raw.bloomStrength, FX_DEFAULTS.bloomStrength, 0, 1.6),
      lyricGlowStrength: layoutNumber(raw.lyricGlowStrength, FX_DEFAULTS.lyricGlowStrength, 0, 0.85),
      lyricBackgroundAdapt: layoutNumber(raw.lyricBackgroundAdapt, FX_DEFAULTS.lyricBackgroundAdapt, 0, 1),
      lyricScale: layoutNumber(raw.lyricScale, 1, 0.35, 1.65),
      lyricOffsetX: layoutNumber(raw.lyricOffsetX, 0, -4.0, 4.0),
      lyricOffsetY: layoutNumber(raw.lyricOffsetY, 0, -2.4, 2.7),
      lyricOffsetZ: layoutNumber(raw.lyricOffsetZ, 0, -3.2, 3.2),
      lyricTiltX: layoutNumber(raw.lyricTiltX, 0, -84, 84),
      lyricTiltY: layoutNumber(raw.lyricTiltY, 0, -84, 84),
      lyricCameraLock: !!raw.lyricCameraLock,
      lyricColorMode: raw.lyricColorMode === 'custom' ? 'custom' : 'auto',
      lyricColor: normalizeHexColor(raw.lyricColor || '#a9b8c8'),
      lyricHighlightMode: raw.lyricHighlightMode === 'custom' ? 'custom' : 'auto',
      lyricHighlightColor: normalizeHexColor(raw.lyricHighlightColor || '#fff0b8'),
      lyricGlowLinked: raw.lyricGlowLinked !== false,
      lyricGlowColor: normalizeHexColor(raw.lyricGlowColor || '#9db8cf'),
      lyricDisplayMode: normalizeSavedLyricDisplayMode(raw.lyricDisplayMode || FX_DEFAULTS.lyricDisplayMode),
      lyricTranslationMode: normalizeSavedLyricTranslationMode(raw.lyricTranslationMode || FX_DEFAULTS.lyricTranslationMode),
      lyricMotionStyle: normalizeSavedLyricMotionStyle(raw.lyricMotionStyle || FX_DEFAULTS.lyricMotionStyle),
      lyricStyle: normalizeSavedLyricStyle(raw.lyricStyle || FX_DEFAULTS.lyricStyle),
      lyricVerticalFloat: raw.lyricVerticalFloat !== false,
      lyricCustomLineCount: layoutInteger(raw.lyricCustomLineCount, FX_DEFAULTS.lyricCustomLineCount, 1, 10),
      lyricGlitchCameraBind: !!raw.lyricGlitchCameraBind,
      lyricGlitchIntensity: layoutNumber(raw.lyricGlitchIntensity, FX_DEFAULTS.lyricGlitchIntensity, 0, 1.5),
      lyricGlitchSlice: layoutNumber(raw.lyricGlitchSlice, FX_DEFAULTS.lyricGlitchSlice, 0, 1.4),
      lyricGlitchChroma: layoutNumber(raw.lyricGlitchChroma, FX_DEFAULTS.lyricGlitchChroma, 0, 1.6),
      lyricGlitchRate: layoutNumber(raw.lyricGlitchRate, FX_DEFAULTS.lyricGlitchRate, 0.45, 2.2),
      lyricGlitchJitter: layoutNumber(raw.lyricGlitchJitter, FX_DEFAULTS.lyricGlitchJitter, 0, 1.8),
      lyricContextOpacity: layoutNumber(raw.lyricContextOpacity, FX_DEFAULTS.lyricContextOpacity, 0.25, 1),
      lyricContextSpread: layoutNumber(raw.lyricContextSpread, FX_DEFAULTS.lyricContextSpread, 0.60, 2.40),
      lyricTranslationGap: layoutNumber(raw.lyricTranslationGap, FX_DEFAULTS.lyricTranslationGap, 0.28, 2.20),
      lyricTranslationScale: layoutNumber(raw.lyricTranslationScale, FX_DEFAULTS.lyricTranslationScale, 0.46, 1.12),
      lyricTranslationOpacity: layoutNumber(raw.lyricTranslationOpacity, FX_DEFAULTS.lyricTranslationOpacity, 0.20, 1),
      lyricEdgeFade: layoutNumber(raw.lyricEdgeFade, FX_DEFAULTS.lyricEdgeFade, 0, 1),
      lyricMotionSoftness: layoutNumber(raw.lyricMotionSoftness, FX_DEFAULTS.lyricMotionSoftness, 0.15, 1.2),
      lyricFont: normalizeLyricFontKey(raw.lyricFont),
      lyricLetterSpacing: layoutNumber(raw.lyricLetterSpacing, 0, -0.04, 0.18),
      lyricLineHeight: layoutNumber(raw.lyricLineHeight, 1, 0.72, 1.80),
      lyricWeight: layoutInteger(raw.lyricWeight, 900, 500, 900),
      lyricTextureClarity: normalizeLyricTextureClarity(raw.lyricTextureClarity),
      lyricGlow: raw.lyricGlow !== false,
      lyricGlowBeat: raw.lyricGlowBeat !== false,
      lyricGlowParticles: !!raw.lyricGlowParticles,
      lyricVerticalFloat: raw.lyricVerticalFloat !== false,
      backgroundStarRiver: raw.backgroundStarRiver !== false,
      lyricPauseHold: raw.lyricPauseHold !== false,
      floatLayer: raw.floatLayer === true,
      cinema: raw.cinema !== false,
      // 缺键按 04-fx-defaults.js 的当前默认处理：bloom 默认关（=== true），edge 默认开（!== false）。
      // 写成同一个方向会让旧存档静默地拿到与默认相反的值。
      // A missing key falls back to the default in 04-fx-defaults.js: bloom defaults off (=== true),
      // edge defaults on (!== false). Forcing one direction silently inverts old saves.
      bloom: raw.bloom === true,
      edge: raw.edge !== false,
      aiDepth: raw.aiDepth === true,
      particleLyrics: raw.particleLyrics !== false,
      backCover: raw.backCover === true,
      visualTintMode: raw.visualTintMode === 'custom' ? 'custom' : 'auto',
      visualTintColor: normalizeHexColor(raw.visualTintColor || '#9db8cf'),
      uiAccentColor: normalizeHexColor(
        raw.uiAccentColor || FX_DEFAULTS.uiAccentColor || '#ffffff',
        FX_DEFAULTS.uiAccentColor || '#ffffff'
      ),
      homeAccentColor: normalizeHexColor(raw.homeAccentColor || '#00f5d4'),
      homeIconColor: normalizeHexColor(raw.homeIconColor || FX_DEFAULTS.homeIconColor || '#f4d28a', '#f4d28a'),
      visualIconColor: normalizeHexColor(raw.visualIconColor || FX_DEFAULTS.visualIconColor || '#7fd8ff', '#7fd8ff'),
      backgroundColorMode: savedBgCustom ? 'custom' : 'cover',
      backgroundColor: savedBgColor,
      backgroundOpacity: savedBgOpacity,
      windowBackgroundOpacity: savedWindowBgOpacity,
      windowCornerRadius: savedWindowCornerRadius,
      backgroundGlassOpacity: savedBgGlassOpacity,
      controlGlassChromaticOffset: savedGlassOffset,
      playlistPanelGlassBlur: savedPlaylistPanelGlassBlur,
      playlistPanelGlassDensity: savedPlaylistPanelGlassDensity,
      playlistPanelOpenDuration: savedPlaylistPanelOpenDuration,
      playlistPanelCloseDuration: savedPlaylistPanelCloseDuration,
      backgroundColorCustom: savedBgCustom,
      backgroundImage: savedBgAlbumCover ? '' : normalizeCustomBackgroundImage(raw.backgroundImage),
      backgroundMedia: savedBgAlbumCover ? null : savedBgMedia,
      backgroundAlbumCover: savedBgAlbumCover,
      backgroundMediaCropX: savedBgCropX,
      backgroundMediaCropY: savedBgCropY,
      backgroundMediaZoom: savedBgZoom,
      desktopLyrics: raw.desktopLyrics === true,
      desktopLyricsSize: clampRange(Number(raw.desktopLyricsSize) || FX_DEFAULTS.desktopLyricsSize, 0.72, 1.55),
      desktopLyricsOpacity: clampRange(raw.desktopLyricsOpacity == null ? FX_DEFAULTS.desktopLyricsOpacity : Number(raw.desktopLyricsOpacity), 0.28, 1),
      desktopLyricsY: clampRange(raw.desktopLyricsY == null ? FX_DEFAULTS.desktopLyricsY : Number(raw.desktopLyricsY), 0.08, 0.92),
      desktopLyricsClickThrough: desktopLyricsSchemaReady ? raw.desktopLyricsClickThrough === true : FX_DEFAULTS.desktopLyricsClickThrough,
      desktopLyricsCinema: desktopLyricsSchemaReady ? raw.desktopLyricsCinema !== false : FX_DEFAULTS.desktopLyricsCinema,
      desktopLyricsHighlight: desktopLyricsSchemaReady ? raw.desktopLyricsHighlight === true : FX_DEFAULTS.desktopLyricsHighlight,
      desktopLyricsFps: desktopLyricsSchemaReady ? normalizeDesktopLyricsFps(raw.desktopLyricsFps) : FX_DEFAULTS.desktopLyricsFps,
      performanceBackground: normalizePerformanceBackgroundMode(raw.performanceBackground, raw.liveBackgroundKeep === true),
      performanceQuality: normalizePerformanceQuality(raw.performanceQuality),
      foregroundFpsMode: normalizeForegroundFpsMode(raw.foregroundFpsMode === 'adaptive' ? 'vsync' : raw.foregroundFpsMode),
      memoryAutoTrimApp: raw.memoryAutoTrimApp !== false,
      memoryAutoTrimOnBackground: raw.memoryAutoTrimOnBackground !== false,
      memoryAutoSystemTrim: raw.memoryAutoSystemTrim === true,
      memorySystemAutoElevate: raw.memorySystemAutoElevate === true,
      memorySystemIntervalMin: clampRange(Math.round(raw.memorySystemIntervalMin == null ? FX_DEFAULTS.memorySystemIntervalMin : Number(raw.memorySystemIntervalMin)), 5, 180),
      memorySystemThresholdPercent: clampRange(Math.round(raw.memorySystemThresholdPercent == null ? FX_DEFAULTS.memorySystemThresholdPercent : Number(raw.memorySystemThresholdPercent)), 50, 98),
      memorySystemMask: clampRange(Math.round(raw.memorySystemMask == null ? FX_DEFAULTS.memorySystemMask : Number(raw.memorySystemMask)), 1, 29),
      memorySafetyRevision: Number(raw.memorySafetyRevision) || 0,
      liveBackgroundKeep: normalizePerformanceBackgroundMode(raw.performanceBackground, raw.liveBackgroundKeep === true) === 'keep',
      // 只认显式 true：旧存档缺这个键时必须落回「关闭」。别顺手改成 `!== false`——
      // 那会让所有历史存档在升级后自动开启节奏分析。
      // Explicit true only: an older archive without this key must fall back to off. Do not
      // "fix" it to `!== false`; that would switch analysis on for every legacy archive.
      beatAnalysis: raw.beatAnalysis === true,
      sonicGroundAmplitude: clampRange(raw.sonicGroundAmplitude == null ? FX_DEFAULTS.sonicGroundAmplitude : Number(raw.sonicGroundAmplitude), 0, 100),
      sonicGroundMotionSpeed: clampRange(raw.sonicGroundMotionSpeed == null ? FX_DEFAULTS.sonicGroundMotionSpeed : Number(raw.sonicGroundMotionSpeed), 0, 100),
      sonicGroundDensity: clampRange(raw.sonicGroundDensity == null ? FX_DEFAULTS.sonicGroundDensity : Number(raw.sonicGroundDensity), 0, 100),
      sonicGroundRange: clampRange(raw.sonicGroundRange == null ? FX_DEFAULTS.sonicGroundRange : Number(raw.sonicGroundRange), 0, 100),
      sonicGroundLower: clampRange(raw.sonicGroundLower == null ? FX_DEFAULTS.sonicGroundLower : Number(raw.sonicGroundLower), 0, 100),
      sonicGroundDepth: clampRange(raw.sonicGroundDepth == null ? FX_DEFAULTS.sonicGroundDepth : Number(raw.sonicGroundDepth), 0, 100),
      sonicGroundAutoRotate: clampRange(raw.sonicGroundAutoRotate == null ? FX_DEFAULTS.sonicGroundAutoRotate : Number(raw.sonicGroundAutoRotate), 0, 100),
      sonicGroundColorMode: raw.sonicGroundColorMode === 'custom' ? 'custom' : 'cover',
      sonicGroundBaseColor: normalizeHexColor(raw.sonicGroundBaseColor || FX_DEFAULTS.sonicGroundBaseColor, FX_DEFAULTS.sonicGroundBaseColor),
      sonicGroundCoolColor: normalizeHexColor(raw.sonicGroundCoolColor || FX_DEFAULTS.sonicGroundCoolColor, FX_DEFAULTS.sonicGroundCoolColor),
      sonicGroundWarmColor: normalizeHexColor(raw.sonicGroundWarmColor || FX_DEFAULTS.sonicGroundWarmColor, FX_DEFAULTS.sonicGroundWarmColor),
      sonicGroundAccentColor: normalizeHexColor(raw.sonicGroundAccentColor || FX_DEFAULTS.sonicGroundAccentColor, FX_DEFAULTS.sonicGroundAccentColor),
      sonicGroundGlow: clampRange(raw.sonicGroundGlow == null ? FX_DEFAULTS.sonicGroundGlow : Number(raw.sonicGroundGlow), 0, 100),
      sonicGroundSubBass: clampRange(raw.sonicGroundSubBass == null ? FX_DEFAULTS.sonicGroundSubBass : Number(raw.sonicGroundSubBass), 0, 100),
      sonicGroundBass: clampRange(raw.sonicGroundBass == null ? FX_DEFAULTS.sonicGroundBass : Number(raw.sonicGroundBass), 0, 100),
      sonicGroundLowMid: clampRange(raw.sonicGroundLowMid == null ? FX_DEFAULTS.sonicGroundLowMid : Number(raw.sonicGroundLowMid), 0, 100),
      sonicGroundMid: clampRange(raw.sonicGroundMid == null ? FX_DEFAULTS.sonicGroundMid : Number(raw.sonicGroundMid), 0, 100),
      sonicGroundHighMid: clampRange(raw.sonicGroundHighMid == null ? FX_DEFAULTS.sonicGroundHighMid : Number(raw.sonicGroundHighMid), 0, 100),
      sonicGroundPresence: clampRange(raw.sonicGroundPresence == null ? FX_DEFAULTS.sonicGroundPresence : Number(raw.sonicGroundPresence), 0, 100),
      sonicGroundBrilliance: clampRange(raw.sonicGroundBrilliance == null ? FX_DEFAULTS.sonicGroundBrilliance : Number(raw.sonicGroundBrilliance), 0, 100),
      sonicGroundAir: clampRange(raw.sonicGroundAir == null ? FX_DEFAULTS.sonicGroundAir : Number(raw.sonicGroundAir), 0, 100),
      sonicGroundFloatingEnabled: raw.sonicGroundFloatingEnabled !== false,
      sonicGroundFloatingIntensity: clampRange(raw.sonicGroundFloatingIntensity == null ? FX_DEFAULTS.sonicGroundFloatingIntensity : Number(raw.sonicGroundFloatingIntensity), 0, 100),
      sonicGroundFloatingMinSize: clampRange(raw.sonicGroundFloatingMinSize == null ? FX_DEFAULTS.sonicGroundFloatingMinSize : Number(raw.sonicGroundFloatingMinSize), 0, 100),
      sonicGroundFloatingMaxSize: clampRange(raw.sonicGroundFloatingMaxSize == null ? FX_DEFAULTS.sonicGroundFloatingMaxSize : Number(raw.sonicGroundFloatingMaxSize), 0, 100),
      sonicGroundFloatingSpeed: clampRange(raw.sonicGroundFloatingSpeed == null ? FX_DEFAULTS.sonicGroundFloatingSpeed : Number(raw.sonicGroundFloatingSpeed), 0, 100),
      sonicGroundFloatingCount: clampRange(raw.sonicGroundFloatingCount == null ? FX_DEFAULTS.sonicGroundFloatingCount : Number(raw.sonicGroundFloatingCount), 0, 100),
      sonicAudioMonitorEnabled: raw.sonicAudioMonitorEnabled !== false,
      sonicAudioAutoTrack: raw.sonicAudioAutoTrack !== false,
      sonicAudioSensitivity: clampRange(raw.sonicAudioSensitivity == null ? FX_DEFAULTS.sonicAudioSensitivity : Number(raw.sonicAudioSensitivity), 0, 100),
      sonicAudioBandStart: clampRange(raw.sonicAudioBandStart == null ? FX_DEFAULTS.sonicAudioBandStart : Number(raw.sonicAudioBandStart), 0, 510),
      sonicAudioBandEnd: clampRange(raw.sonicAudioBandEnd == null ? FX_DEFAULTS.sonicAudioBandEnd : Number(raw.sonicAudioBandEnd), 2, 512),
      sonicAudioThreshold: clampRange(raw.sonicAudioThreshold == null ? FX_DEFAULTS.sonicAudioThreshold : Number(raw.sonicAudioThreshold), 0, 100),
      sonicAudioPulseStrength: clampRange(raw.sonicAudioPulseStrength == null ? FX_DEFAULTS.sonicAudioPulseStrength : Number(raw.sonicAudioPulseStrength), 0, 100),
      sonicWorkshopInputGain: clampRange(raw.sonicWorkshopInputGain == null ? FX_DEFAULTS.sonicWorkshopInputGain : Number(raw.sonicWorkshopInputGain), 40, 100),
      sonicWorkshopAudioIntensity: clampRange(raw.sonicWorkshopAudioIntensity == null ? FX_DEFAULTS.sonicWorkshopAudioIntensity : Number(raw.sonicWorkshopAudioIntensity), 0.3, 2.5),
      sonicWorkshopResponseRange: clampRange(raw.sonicWorkshopResponseRange == null ? FX_DEFAULTS.sonicWorkshopResponseRange : Number(raw.sonicWorkshopResponseRange), 0.3, 2),
      sonicWorkshopPeakIntensity: clampRange(raw.sonicWorkshopPeakIntensity == null ? FX_DEFAULTS.sonicWorkshopPeakIntensity : Number(raw.sonicWorkshopPeakIntensity), 0, 1.4),
      sonicWorkshopColorMode: raw.sonicWorkshopColorMode === 'custom' ? 'custom' : 'cover',
      sonicWorkshopTheme: /^(coral-mirage|ocean-deep|arctic-blue|arctic-aurora|emerald-forest|cyber-forest|minimal-mono|minimal-monochrome|neon-tokyo|golden-hour|ember-fire|crimson|crimson-sunset|aurora|violet-dream)$/.test(String(raw.sonicWorkshopTheme || '')) ? raw.sonicWorkshopTheme : FX_DEFAULTS.sonicWorkshopTheme,
      sonicWorkshopCustomColor: normalizeHexColor(raw.sonicWorkshopCustomColor || FX_DEFAULTS.sonicWorkshopCustomColor || '#cb6c89', FX_DEFAULTS.sonicWorkshopCustomColor || '#cb6c89'),
      sonicWorkshopBaseColorMode: raw.sonicWorkshopBaseColorMode === 'custom' ? 'custom' : 'cover',
      sonicWorkshopBaseColor: normalizeHexColor(raw.sonicWorkshopBaseColor || FX_DEFAULTS.sonicWorkshopBaseColor || '#16060f', FX_DEFAULTS.sonicWorkshopBaseColor || '#16060f'),
      sonicWorkshopWarmColorMode: raw.sonicWorkshopWarmColorMode === 'custom' ? 'custom' : 'cover',
      sonicWorkshopWarmColor: normalizeHexColor(raw.sonicWorkshopWarmColor || FX_DEFAULTS.sonicWorkshopWarmColor || '#cb6c89', FX_DEFAULTS.sonicWorkshopWarmColor || '#cb6c89'),
      sonicWorkshopCoolColorMode: raw.sonicWorkshopCoolColorMode === 'custom' ? 'custom' : 'cover',
      sonicWorkshopCoolColor: normalizeHexColor(raw.sonicWorkshopCoolColor || FX_DEFAULTS.sonicWorkshopCoolColor || '#99c4ff', FX_DEFAULTS.sonicWorkshopCoolColor || '#99c4ff'),
      sonicWorkshopRippleColorMode: raw.sonicWorkshopRippleColorMode === 'custom' ? 'custom' : 'cover',
      sonicWorkshopRippleColor: normalizeHexColor(raw.sonicWorkshopRippleColor || FX_DEFAULTS.sonicWorkshopRippleColor || '#f8d8ff', FX_DEFAULTS.sonicWorkshopRippleColor || '#f8d8ff'),
      sonicWorkshopPeakColorMode: raw.sonicWorkshopPeakColorMode === 'custom' ? 'custom' : 'cover',
      sonicWorkshopPeakColor: normalizeHexColor(raw.sonicWorkshopPeakColor || FX_DEFAULTS.sonicWorkshopPeakColor || '#99c4ff', FX_DEFAULTS.sonicWorkshopPeakColor || '#99c4ff'),
      // 整桌模式要跟着存档回来（启动时 applyWallpaperModeState 会按这个值重新挂上）。
      // Desktop mode is restored from the archive on startup.
      wallpaperMode: raw.wallpaperMode === true,
      desktopWallpaperBackdrop: raw.desktopWallpaperBackdrop !== false,
      wallpaperOpacity: clampRange(raw.wallpaperOpacity == null ? FX_DEFAULTS.wallpaperOpacity : Number(raw.wallpaperOpacity), 0.35, 1),
      wallpaperFps: normalizeWallpaperFps(raw.wallpaperFps),
      wallpaperEngineSilentWindows: raw.wallpaperEngineSilentWindows !== false,
      windowsGameMode: raw.windowsGameMode === true,
      wallpaperEngineGlassSampler: raw.wallpaperEngineGlassSampler == null
        ? wallpaperEngineBorderlessCaptureSupported() : raw.wallpaperEngineGlassSampler !== false,
      wallpaperEngineCaptureRender: raw.wallpaperEngineCaptureRender === true,
      coverResolution: normalizeCoverResolution(raw.coverResolution),
      shelf: savedShelfMode,
      shelfPinnedOpen: savedShelfPinnedOpen,
      shelfCameraMode: savedShelfCameraMode,
      shelfPresence: savedShelfPresence,
      shelfShowPodcasts: raw.shelfShowPodcasts !== false,
      shelfMergeCollections: raw.shelfMergeCollections === true,
      shelfSize: clampRange(raw.shelfSize == null ? FX_DEFAULTS.shelfSize : Number(raw.shelfSize), 0.65, 1.45),
      shelfOffsetX: clampRange(raw.shelfOffsetX == null ? FX_DEFAULTS.shelfOffsetX : Number(raw.shelfOffsetX), -1.2, 1.2),
      shelfOffsetY: clampRange(raw.shelfOffsetY == null ? FX_DEFAULTS.shelfOffsetY : Number(raw.shelfOffsetY), -0.9, 0.9),
      shelfOffsetZ: clampRange(raw.shelfOffsetZ == null ? FX_DEFAULTS.shelfOffsetZ : Number(raw.shelfOffsetZ), -0.9, 0.9),
      shelfAngleY: savedShelfAngle,
      shelfAngleYManual: savedShelfAngleManual,
      shelfOpacity: clampRange(raw.shelfOpacity == null ? FX_DEFAULTS.shelfOpacity : Number(raw.shelfOpacity), 0.25, 1),
      shelfBgOpacity: clampRange(raw.shelfBgOpacity == null ? FX_DEFAULTS.shelfBgOpacity : Number(raw.shelfBgOpacity), 0.25, 0.98),
      shelfAccentColor: normalizeHexColor(raw.shelfAccentColor || FX_DEFAULTS.shelfAccentColor, FX_DEFAULTS.shelfAccentColor),
      shelfDetailOffsetX: clampRange(raw.shelfDetailOffsetX == null ? FX_DEFAULTS.shelfDetailOffsetX : Number(raw.shelfDetailOffsetX), -4.8, 4.8),
      shelfDetailOffsetY: clampRange(raw.shelfDetailOffsetY == null ? FX_DEFAULTS.shelfDetailOffsetY : Number(raw.shelfDetailOffsetY), -3.6, 3.6),
      shelfDetailOffsetZ: clampRange(raw.shelfDetailOffsetZ == null ? FX_DEFAULTS.shelfDetailOffsetZ : Number(raw.shelfDetailOffsetZ), -3.6, 3.6),
      shelfDetailScale: clampRange(raw.shelfDetailScale == null ? FX_DEFAULTS.shelfDetailScale : Number(raw.shelfDetailScale), 0.72, 1.35),
      shelfDetailAngleX: clampRange(raw.shelfDetailAngleX == null ? FX_DEFAULTS.shelfDetailAngleX : Number(raw.shelfDetailAngleX), -24, 24),
      shelfDetailAngleY: clampRange(raw.shelfDetailAngleY == null ? FX_DEFAULTS.shelfDetailAngleY : Number(raw.shelfDetailAngleY), -28, 28),
      shelfDetailRowGap: clampRange(raw.shelfDetailRowGap == null ? FX_DEFAULTS.shelfDetailRowGap : Number(raw.shelfDetailRowGap), 0.72, 1.32),
      shelfDetailOpenDuration: clampRange(raw.shelfDetailOpenDuration == null ? FX_DEFAULTS.shelfDetailOpenDuration : Number(raw.shelfDetailOpenDuration), 0.12, 1.2),
      shelfDetailCloseDuration: clampRange(raw.shelfDetailCloseDuration == null ? FX_DEFAULTS.shelfDetailCloseDuration : Number(raw.shelfDetailCloseDuration), 0.08, 0.8),
      shelfDetailRowDuration: clampRange(raw.shelfDetailRowDuration == null ? FX_DEFAULTS.shelfDetailRowDuration : Number(raw.shelfDetailRowDuration), 0.16, 1.6),
      shelfDetailIntroStrength: clampRange(raw.shelfDetailIntroStrength == null ? FX_DEFAULTS.shelfDetailIntroStrength : Number(raw.shelfDetailIntroStrength), 0, 1.8),
      shelfDetailParallax: clampRange(raw.shelfDetailParallax == null ? FX_DEFAULTS.shelfDetailParallax : Number(raw.shelfDetailParallax), 0, 1.8),
      shelfSummonOpenDuration: clampRange(raw.shelfSummonOpenDuration == null ? FX_DEFAULTS.shelfSummonOpenDuration : Number(raw.shelfSummonOpenDuration), 0.08, 2),
      shelfSummonCloseDuration: clampRange(raw.shelfSummonCloseDuration == null ? FX_DEFAULTS.shelfSummonCloseDuration : Number(raw.shelfSummonCloseDuration), 0.08, 1.6),
      shelfSummonSlide: clampRange(raw.shelfSummonSlide == null ? FX_DEFAULTS.shelfSummonSlide : Number(raw.shelfSummonSlide), 0, 4),
      shelfSummonStagger: clampRange(raw.shelfSummonStagger == null ? FX_DEFAULTS.shelfSummonStagger : Number(raw.shelfSummonStagger), 0, 3),
      shelfSummonScale: clampRange(raw.shelfSummonScale == null ? FX_DEFAULTS.shelfSummonScale : Number(raw.shelfSummonScale), 0, 3),
      shelfSummonParallax: clampRange(raw.shelfSummonParallax == null ? FX_DEFAULTS.shelfSummonParallax : Number(raw.shelfSummonParallax), 0, 2.5),
      shelfCameraEnterSpeed: clampRange(raw.shelfCameraEnterSpeed == null ? FX_DEFAULTS.shelfCameraEnterSpeed : Number(raw.shelfCameraEnterSpeed), 0.2, 1.5),
      shelfCameraExitSpeed: clampRange(raw.shelfCameraExitSpeed == null ? FX_DEFAULTS.shelfCameraExitSpeed : Number(raw.shelfCameraExitSpeed), 0.2, 1.5),
      cam: /^(off|gesture)$/.test(String(raw.cam || '')) ? raw.cam : FX_DEFAULTS.cam,
      gesturePlayerActions: raw.gesturePlayerActions !== false,
      gestureHandOverlay: raw.gestureHandOverlay !== false,
      gestureSensitivity: /^(steady|balanced|quick)$/.test(String(raw.gestureSensitivity || '')) ? raw.gestureSensitivity : FX_DEFAULTS.gestureSensitivity
    };
  } catch (e) {
    return readSavedLyricLayoutCriticalFallback(raw, e);
  }
}

// ── 以下归一化随读取层一起前移 ───────────────────────────────────────────────

// 它们原本分别在 02-visual/04（shelf / 桌面歌词）、02-visual/05（字体 key）、02-visual/06

// （自定义背景媒体）。共同点：纯函数、只依赖 FX_DEFAULTS 与已就绪的全局状态，没有任何运行时

// 依赖——所以可以安全地排在所有消费者之前。

// Moved down from 02-visual/04, /05 and /06: pure normalisers with no runtime dependency, which is

// what makes it safe to run them before every consumer.


export function normalizeDesktopLyricsFps(value) {
  var n = Number(value);
  if (!isFinite(n) || n <= 0) return 0;
  if (n <= 26) return 24;
  if (n <= 45) return 30;
  if (n <= 90) return 60;
  return 120;
}
export function normalizeShelfCameraMode(value) {
  return String(value || '') === 'static' ? 'static' : 'dynamic';
}
export function shelfDefaultAngleForCameraMode(mode) {
  return normalizeShelfCameraMode(mode) === 'static' ? -15 : 0;
}

export function normalizeShelfPresence(value) {
  return String(value || '') === 'always' ? 'always' : 'auto';
}

// 字体 key 归一化（原 02-visual/05）。customLyricFonts 由 00b-local-readers.js 初始化并挂在
// 全局，customLyricFontRecordForKey 在调用时经 window 读取，所以这里拿到的就是最新表。
export function builtinLyricFontKeyPattern() {
  return /^(sans|hei|harmony|song|bold-song|stone-song|kai-song|wenkai|serif-en|gothic|editorial|humanist|round|mono|display|smiley)$/;
}

export function customLyricFontIdFromKey(key) {
  var match = /^custom:([a-z0-9_-]{1,32})$/i.exec(String(key || ''));
  return match ? match[1] : '';
}
export function customLyricFontRecordForKey(key) {
  var id = customLyricFontIdFromKey(key);
  if (!id) return null;
  // customLyricFonts 由 classic 00b-local-readers.js 挂在全局；这里在调用时读。
  var list = typeof window !== 'undefined' ? window.customLyricFonts : null;
  if (!Array.isArray(list)) return null;
  for (var i = 0; i < list.length; i++) {
    if (list[i] && list[i].id === id) return list[i];
  }
  return null;
}

export function normalizeLyricFontKey(value) {
  value = String(value || 'sans');
  if (builtinLyricFontKeyPattern().test(value)) return value;
  if (customLyricFontRecordForKey(value)) return value;
  return 'sans';
}

// 自定义背景媒体归一化（原 02-visual/06）。纯正则，无外部依赖。

// Custom background media normalisation (from 02-visual/06): pure regex, no external dependency.
export function normalizeCustomBackgroundImage(value) {
  var src = String(value || '').trim();
  if (!src) return '';
  if (/^data:image\/(png|jpe?g|webp);base64,/i.test(src)) return src;
  if (/^https?:\/\//i.test(src)) return src;
  return '';
}
export function normalizeCustomBackgroundMedia(value) {
  if (!value) return null;
  if (typeof value === 'string') {
    var img = normalizeCustomBackgroundImage(value);
    if (img) return { type: 'image', src: img };
    if (/^data:video\/(mp4|webm|quicktime);base64,/i.test(value) || /^https?:\/\//i.test(value)) return { type: 'video', src: String(value) };
    return null;
  }
  if (typeof value !== 'object') return null;
  if (value.type === 'album' || value.type === 'cover') return { type: 'album' };
  var type = value.type === 'video' ? 'video' : (value.type === 'image' ? 'image' : '');
  if (type === 'image') {
    var imageSrc = normalizeCustomBackgroundImage(value.src || value.url || '');
    return imageSrc ? { type: 'image', src: imageSrc } : null;
  }
  if (type === 'video') {
    var src = String(value.src || '').trim();
    var id = String(value.id || '').trim();
    if (!id && !/^data:video\/(mp4|webm|quicktime);base64,/i.test(src) && !/^https?:\/\//i.test(src)) return null;
    return {
      type: 'video',
      id: id,
      src: src,
      name: String(value.name || '').slice(0, 120),
      mime: String(value.mime || '').slice(0, 80),
      size: Math.max(0, Number(value.size) || 0)
    };
  }
  return null;
}

// 装配 store/fx.js 的运行期对象：classic 06-fx-runtime-layout.js 在原 `var fx = ...` 的位置调用。
// 原实现是 Object.assign({}, fxDefaults, readSavedLyricLayout())，这里等价地写入 store 单例。
export function initStoreFx() {
  var layout = readSavedLyricLayout();
  var next = Object.assign({}, FX_DEFAULTS, layout);
  setFx(next);
  return next;
}
