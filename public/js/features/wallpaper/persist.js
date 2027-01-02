// 壁纸引擎持久化层（localStorage 读写 + 归一化）。
//
// 负责：隐藏/收藏 id 集合、按壁纸记住的静音偏好、当前选中壁纸（归一化 + 旧默认缩放迁移）、
// 集合轮换的配置与集合。模块顶层只做定义；initWallpaperState() 在首次懒加载时由 index.js
// 调用，按拆分前的顶层顺序把持久化值装配进 W。


import { W, WALLPAPER_ENGINE_AUDIO_MUTED_STORE_KEY, WALLPAPER_ENGINE_DEFAULT_SCALE, WALLPAPER_ENGINE_FAVORITE_STORE_KEY, WALLPAPER_ENGINE_HIDDEN_STORE_KEY, WALLPAPER_ENGINE_LEGACY_DEFAULT_SCALE, WALLPAPER_ENGINE_ROTATION_CONFIG_STORE_KEY, WALLPAPER_ENGINE_ROTATION_SET_STORE_KEY, WALLPAPER_ENGINE_SCALE_MIGRATION_KEY, WALLPAPER_ENGINE_SELECTION_STORE_KEY } from './state.js';
import { clampWallpaperEngineRotationMinutes } from './rotation.js';

export function readWallpaperEngineIdSet(key) {
  try {
    var raw = JSON.parse(localStorage.getItem(key) || '[]');
    return new Set((Array.isArray(raw) ? raw : []).map(String).filter(function (id) { return /^[a-f0-9]{24}$/i.test(id); }));
  } catch (e) {
    return new Set();
  }
}

export function saveWallpaperEngineIdSet(key, values) {
  try { localStorage.setItem(key, JSON.stringify(Array.from(values))); } catch (e) { }
}

export function readWallpaperEngineAudioMutedPreferences() {
  var output = {};
  try {
    var raw = JSON.parse(localStorage.getItem(WALLPAPER_ENGINE_AUDIO_MUTED_STORE_KEY) || '{}');
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return output;
    Object.keys(raw).forEach(function (id) {
      if (/^[a-f0-9]{24}$/i.test(id) && typeof raw[id] === 'boolean') {
        output[id.toLowerCase()] = raw[id];
      }
    });
  } catch (e) { }
  return output;
}

export function saveWallpaperEngineAudioMutedPreferences() {
  try {
    localStorage.setItem(WALLPAPER_ENGINE_AUDIO_MUTED_STORE_KEY, JSON.stringify(W.wallpaperEngineAudioMutedPreferences));
  } catch (e) { }
}

export function wallpaperEngineAudioMutedForId(id) {
  return W.wallpaperEngineAudioMutedPreferences[String(id || '').toLowerCase()] !== false;
}

export function normalizeWallpaperEngineSelection(value) {
  value = value && typeof value === 'object' ? value : {};
  var id = String(value.id || '').replace(/[^a-f0-9]/gi, '').slice(0, 24);
  return {
    version: 1,
    active: value.active === true && id.length === 24,
    id: id,
    title: String(value.title || '').replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, 160),
    kind: value.kind === 'engine' ? 'engine' : (value.kind === 'media' ? 'media' : 'preview'),
    mediaType: value.mediaType === 'video' ? 'video' : 'image',
    mediaAnimated: value.mediaAnimated === true,
    projectType: String(value.projectType || 'unknown').slice(0, 32),
    hasPreview: value.hasPreview === true,
    previewAnimated: value.previewAnimated === true,
    visualOpacity: Math.max(0.15, Math.min(1, Number(value.visualOpacity) || 1)),
    visualPositionX: Math.max(-0.5, Math.min(0.5, Number(value.visualPositionX) || 0)),
    visualPositionY: Math.max(-0.5, Math.min(0.5, Number(value.visualPositionY) || 0)),
    visualScale: Math.max(1, Math.min(1.6, Number(value.visualScale) || WALLPAPER_ENGINE_DEFAULT_SCALE)),
    updatedAt: Math.max(0, Number(value.updatedAt) || 0)
  };
}

export function migrateWallpaperEngineLegacyDefaultScale(raw) {
  var value = raw && typeof raw === 'object' ? raw : {};
  try {
    if (localStorage.getItem(WALLPAPER_ENGINE_SCALE_MIGRATION_KEY) === '1') return value;
    localStorage.setItem(WALLPAPER_ENGINE_SCALE_MIGRATION_KEY, '1');
  } catch (e) {
    return value;
  }
  if (Number(value.visualScale) !== WALLPAPER_ENGINE_LEGACY_DEFAULT_SCALE) return value;
  var migrated = Object.assign({}, value, { visualScale: WALLPAPER_ENGINE_DEFAULT_SCALE });
  try { localStorage.setItem(WALLPAPER_ENGINE_SELECTION_STORE_KEY, JSON.stringify(migrated)); } catch (e2) { }
  return migrated;
}

export function readWallpaperEngineSelection() {
  var raw = {};
  try { raw = JSON.parse(localStorage.getItem(WALLPAPER_ENGINE_SELECTION_STORE_KEY) || '{}'); }
  catch (e) { raw = {}; }
  return normalizeWallpaperEngineSelection(migrateWallpaperEngineLegacyDefaultScale(raw));
}

export function saveWallpaperEngineSelection() {
  try { localStorage.setItem(WALLPAPER_ENGINE_SELECTION_STORE_KEY, JSON.stringify(normalizeWallpaperEngineSelection(W.wallpaperEngineSelection))); }
  catch (e) { }
}

export function readWallpaperEngineRotationConfig() {
  var raw = null;
  try {
    raw = JSON.parse(localStorage.getItem(WALLPAPER_ENGINE_ROTATION_CONFIG_STORE_KEY) || '{}');
  } catch (error) {
    raw = null;
  }
  if (!raw || typeof raw !== 'object') raw = {};
  return {
    enabled: raw.enabled === true,
    intervalMinutes: clampWallpaperEngineRotationMinutes(raw.intervalMinutes)
  };
}

export function saveWallpaperEngineRotationConfig() {
  try {
    localStorage.setItem(WALLPAPER_ENGINE_ROTATION_CONFIG_STORE_KEY, JSON.stringify({
      enabled: W.wallpaperEngineRotationConfig.enabled === true,
      intervalMinutes: clampWallpaperEngineRotationMinutes(W.wallpaperEngineRotationConfig.intervalMinutes)
    }));
  } catch (error) { }
}

// 首次装配持久化状态（原模块顶层在声明处直接调用 read* 的 6 行）。
// 顺序与拆分前一致：隐藏集合 → 收藏集合 → 静音偏好 → 选中壁纸（含默认缩放迁移）→ 轮换集合 → 轮换配置。
export function initWallpaperState() {
  W.hiddenWallpaperEngineIds = readWallpaperEngineIdSet(WALLPAPER_ENGINE_HIDDEN_STORE_KEY);
  W.favoriteWallpaperEngineIds = readWallpaperEngineIdSet(WALLPAPER_ENGINE_FAVORITE_STORE_KEY);
  W.wallpaperEngineAudioMutedPreferences = readWallpaperEngineAudioMutedPreferences();
  W.wallpaperEngineSelection = readWallpaperEngineSelection();
  W.wallpaperEngineRotationSet = readWallpaperEngineIdSet(WALLPAPER_ENGINE_ROTATION_SET_STORE_KEY);
  W.wallpaperEngineRotationConfig = readWallpaperEngineRotationConfig();
}
