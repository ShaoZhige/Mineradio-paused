// 偏好域 store（期 3c / 方案 02 Phase 2c：原 00-state/02-preferences-ui-modes.js 的读写层
// 与 07-ui-playback-runtime.js / 00-core-stores.js 的偏好 var 收口到这里）。
//
// 约定与 store/playback.js 等一致：纯数据 + 订阅，不碰 DOM / window / localStorage。
// 本模块只持有「值」与归一化规则；读写 localStorage 在 features/shell/preferences-persistence.js
// （经 core/storage.js），界面同步在 features/shell/preferences-panel.js。
//
// 初始值是**未水合**的中性默认值。真实值由 preferences-persistence.js 的
// hydratePreferencesFromStorage() 在 00d-user-prefs-mirror.js 回填磁盘镜像之后写入
// （classic 泵文件 00-state/02-preferences-hydrate.js 在旧 02 的同一位置调用），
// 因此 classic 消费者求值前 store 已经是磁盘真值。
export const PREFERENCE_DEFAULTS = Object.freeze({
  // DIY 玩家模式（原 00-core-stores.js 的 var diyPlayerMode）
  diyPlayerMode: false,
  // 关闭窗口行为：'tray' | 'exit'（原 readCloseBehaviorPreference 兜底 'tray'）
  closeBehaviorPreference: 'tray',
  // 启动恢复方式：'resume' | 'restart'
  startupResumeModePreference: 'resume',
  // 启动后自动继续播放 / 跳过启动动画
  startupAutoplayPreference: false,
  startupFastSkipPreference: false,
  // 账号胶囊 / 视觉控制台 FAB 自动隐藏
  userCapsuleAutoHide: false,
  fxFabAutoHide: false,
  // 播放列表面板钉住 / 底部控件自动隐藏
  playlistPanelPinned: false,
  controlsAutoHide: false,
});

/** 状态键名（bridge-state 按它生成 window 访问器；test-esm-modules 校验与 store 键一致）。 */
export const PREFERENCES_STATE_KEYS = Object.freeze(Object.keys(PREFERENCE_DEFAULTS));

// ── 归一化（与原 02-preferences-ui-modes.js 的 normalize* 逐字一致）─────────────
export function normalizeCloseBehavior(value) {
  return value === 'tray' ? 'tray' : 'exit';
}

export function normalizeStartupResumeMode(value) {
  return value === 'restart' ? 'restart' : 'resume';
}

export function normalizePlaylistPanelTab(tab) {
  tab = String(tab || '').trim();
  return tab === 'podcasts' ? 'podcasts' : (tab === 'playlists' ? 'playlists' : 'queue');
}

export function createPreferencesState() {
  return { ...PREFERENCE_DEFAULTS };
}

let state = createPreferencesState();
const listeners = new Set();

/** 当前状态对象（同一引用；阅读方不要直接改，写走 patchPreferences）。 */
export function getPreferencesState() {
  return state;
}

/**
 * 唯一写入口：只接受已知偏好键（未知键忽略，避免把临时值塞进偏好域），同步写入并通知订阅者。
 * @param {Partial<typeof PREFERENCE_DEFAULTS>} patch
 */
export function patchPreferences(patch) {
  if (!patch || typeof patch !== 'object') return;
  const changed = [];
  for (const key of PREFERENCES_STATE_KEYS) {
    if (!Object.prototype.hasOwnProperty.call(patch, key)) continue;
    state[key] = patch[key];
    changed.push(key);
  }
  if (!changed.length) return;
  for (const fn of listeners) fn(state, changed);
}

/**
 * 启动期整批水合（localStorage → store）。与 patchPreferences 的差别：只写一次、把
 * 缺失的键补成默认值不变，并允许传入只含部分键的对象。
 * @param {Partial<typeof PREFERENCE_DEFAULTS>} values
 */
export function hydratePreferences(values) {
  if (!values || typeof values !== 'object') return;
  const changed = [];
  for (const key of PREFERENCES_STATE_KEYS) {
    if (!Object.prototype.hasOwnProperty.call(values, key)) continue;
    state[key] = values[key];
    changed.push(key);
  }
  if (!changed.length) return;
  for (const fn of listeners) fn(state, changed);
}

/**
 * 订阅变更；返回退订函数；支持 AbortSignal 自动退订（与其它 store 同签名）。
 * @param {(state: Readonly<typeof PREFERENCE_DEFAULTS>, changed: string[]) => void} fn
 * @param {AbortSignal} [signal]
 */
export function subscribePreferences(fn, signal) {
  if (typeof fn !== 'function') return () => {};
  listeners.add(fn);
  const off = () => { listeners.delete(fn); };
  if (signal) {
    if (signal.aborted) {
      off();
    } else if (typeof signal.addEventListener === 'function') {
      signal.addEventListener('abort', off, { once: true });
    }
  }
  return off;
}
