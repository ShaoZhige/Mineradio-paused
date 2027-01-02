// 偏好持久化层（期 3c / 方案 02 Phase 2c：自原 00-state/02-preferences-ui-modes.js 上半段拆出）。
//
// 负责「localStorage ↔ 值」这一段：读偏好、写偏好、启动期把偏好水合进 store/preferences.js。
// 界面同步（按钮点亮、下拉重建、全屏工具行等）在同目录的 preferences-panel.js。
//
// 与迁移前的差异只在实现：读写经 core/storage.js（统一 try/catch 与 JSON 兜底），
// 存储键仍是 classic 侧（00a / 00-core-stores）的同名 var，调用时经 window 取——
// ESM 先于 classic 求值，顶层解构会拿到 undefined。
// 存储键本身、缺键方向、归一化结果与迁移前逐条一致（scripts/test-esm-modules.mjs 锁定）。
import {
  readRaw,
  writeRaw,
  readJson,
  writeJson,
  readBoolean,
  writeBoolean,
  readNumber,
} from '../../core/storage.js';
import {
  hydratePreferences,
  normalizeCloseBehavior,
  normalizeStartupResumeMode,
  normalizePlaylistPanelTab,
} from '../../store/preferences.js';

const root = typeof window !== 'undefined' ? window : globalThis;

function classicConstant(name) {
  const value = root ? root[name] : undefined;
  if (value === undefined) throw new Error(`[preferences] 缺少 classic 常量 ${name}（调用时机早于其声明？）`);
  return value;
}

// ── 音量 ─────────────────────────────────────────────────────────────────────
function readSavedVolume() {
  return readNumber('apex-player-volume', 1.0, 0, 1);
}

// ── 音频淡入淡出 ─────────────────────────────────────────────────────────────
function normalizeAudioFadeMs(value, fallback) {
  let ms = Math.round(Number(value));
  if (!isFinite(ms)) ms = fallback;
  return Math.max(classicConstant('AUDIO_FADE_MIN_MS'), Math.min(classicConstant('AUDIO_FADE_MAX_MS'), ms));
}

function readAudioFadePreference() {
  const defaults = { fadeInMs: 460, fadeOutMs: 420 };
  const raw = readJson(classicConstant('AUDIO_FADE_STORE_KEY'), {});
  const record = raw && typeof raw === 'object' ? raw : {};
  return {
    fadeInMs: normalizeAudioFadeMs(record.fadeInMs, defaults.fadeInMs),
    fadeOutMs: normalizeAudioFadeMs(record.fadeOutMs, defaults.fadeOutMs),
  };
}

function saveAudioFadePreference() {
  writeJson(classicConstant('AUDIO_FADE_STORE_KEY'), {
    fadeInMs: classicConstant('AUDIO_FADE_IN_MS'),
    fadeOutMs: classicConstant('AUDIO_FADE_OUT_MS'),
  });
}

// ── DIY 玩家模式 ─────────────────────────────────────────────────────────────
function readDiyModePreference() {
  return readRaw(classicConstant('DIY_MODE_STORE_KEY')) === '1';
}

function saveDiyModePreference(on) {
  writeRaw(classicConstant('DIY_MODE_STORE_KEY'), on ? '1' : '0');
}

// ── 通用布尔偏好（'1' / '0'）─────────────────────────────────────────────────
function readBooleanPreference(key, fallback) {
  return readBoolean(key, !!fallback);
}

function saveBooleanPreference(key, on) {
  writeBoolean(key, !!on);
}

// ── 播放列表面板当前页签 ─────────────────────────────────────────────────────
function readPlaylistPanelTabPreference() {
  try {
    return normalizePlaylistPanelTab(readRaw(classicConstant('PLAYLIST_PANEL_TAB_STORE_KEY')) || 'queue');
  } catch (error) {
    return 'queue';
  }
}

function savePlaylistPanelTabPreference(tab) {
  try {
    writeRaw(classicConstant('PLAYLIST_PANEL_TAB_STORE_KEY'), normalizePlaylistPanelTab(tab));
  } catch (error) { }
}

// ── 关闭窗口行为 ─────────────────────────────────────────────────────────────
function readCloseBehaviorPreference() {
  try {
    return normalizeCloseBehavior(readRaw(classicConstant('CLOSE_BEHAVIOR_STORE_KEY')) || 'tray');
  } catch (error) {
    return 'tray';
  }
}

function saveCloseBehaviorPreference(value) {
  try {
    writeRaw(classicConstant('CLOSE_BEHAVIOR_STORE_KEY'), normalizeCloseBehavior(value));
  } catch (error) { }
}

// ── 启动恢复方式 ─────────────────────────────────────────────────────────────
function readStartupResumeModePreference() {
  try {
    return normalizeStartupResumeMode(readRaw(classicConstant('STARTUP_RESUME_MODE_STORE_KEY')) || 'resume');
  } catch (error) {
    return 'resume';
  }
}

function saveStartupResumeModePreference(value) {
  try {
    writeRaw(classicConstant('STARTUP_RESUME_MODE_STORE_KEY'), normalizeStartupResumeMode(value));
  } catch (error) { }
}

/**
 * 启动期水合：把 localStorage 里的偏好读进 store/preferences.js。
 * 由 classic 泵文件 00-state/02-preferences-hydrate.js 在 00d-user-prefs-mirror 回填磁盘
 * 镜像之后、00b / 07 等消费者之前调用（时机与迁移前 02 模块求值相同）。
 * 返回本次写入 store 的键值（测试与诊断用）。
 */
function hydratePreferencesFromStorage() {
  const values = {
    diyPlayerMode: readDiyModePreference(),
    closeBehaviorPreference: readCloseBehaviorPreference(),
    startupResumeModePreference: readStartupResumeModePreference(),
    startupAutoplayPreference: readBooleanPreference(classicConstant('STARTUP_AUTOPLAY_STORE_KEY'), false),
    startupFastSkipPreference: readBooleanPreference(classicConstant('STARTUP_FAST_SKIP_STORE_KEY'), false),
    userCapsuleAutoHide: readBooleanPreference(classicConstant('USER_CAPSULE_AUTO_HIDE_STORE_KEY'), false),
    fxFabAutoHide: readBooleanPreference(classicConstant('FX_FAB_AUTO_HIDE_STORE_KEY'), false),
    playlistPanelPinned: readBooleanPreference(classicConstant('PLAYLIST_PANEL_PIN_STORE_KEY'), false),
    controlsAutoHide: readBooleanPreference(classicConstant('CONTROLS_AUTO_HIDE_STORE_KEY'), false),
  };
  hydratePreferences(values);
  return values;
}

export {
  readSavedVolume,
  normalizeAudioFadeMs,
  readAudioFadePreference,
  saveAudioFadePreference,
  readDiyModePreference,
  saveDiyModePreference,
  readBooleanPreference,
  saveBooleanPreference,
  normalizePlaylistPanelTab,
  readPlaylistPanelTabPreference,
  savePlaylistPanelTabPreference,
  normalizeCloseBehavior,
  readCloseBehaviorPreference,
  saveCloseBehaviorPreference,
  normalizeStartupResumeMode,
  readStartupResumeModePreference,
  saveStartupResumeModePreference,
  hydratePreferencesFromStorage,
};
