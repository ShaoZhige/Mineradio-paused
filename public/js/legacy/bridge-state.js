// store → window 的状态存取器桥（方案 02 §6.1 / Phase 2a）。
//
// 期 3a 起，播放/队列状态（store/playback.js）与音频图状态（store/audio.js）只存在于 ESM
// store 里；但尚未迁移的 classic 模块仍按裸全局名读写它们（`playQueue.push(...)`、
// `playing = true`、`audio = new Audio()`）。本模块把这些名字挂成 window 访问器，语义与
// 原来 00-core-stores.js 的顶层 `var` 一致：
//   - 裸名读取 → 命中 window 属性 getter → 返回 store 里的同一个引用（原地修改生效）；
//   - 裸名赋值 → 命中 setter → patchXxx()，同步写回 store（与直接赋值等价）；
//   - 属性 configurable：后续 classic 里的 `var` 残留不会把它锁死（见 test-esm-modules.mjs
//     的「var 赋值走 setter」用例）。
//
// 名册不手写：由各 store 初始 state 的键派生（getXxxState() 的 Object.keys）。迁移一个新域时
// 只需往 EXPOSED_DOMAINS 加一行；漏暴露的键会在 scripts/test-esm-modules.mjs 的契约断言里
// 现形（classic 侧引用到的名字必须都在 exposed 名单里）。
//
// 唯一允许写 window 的地方仍集中在 legacy/：本文件在 installLegacyBridges()（classic 注入
// 之前）同步调用，确保 classic 模块求值前访问器已就位。
// 计划删除阶段：Phase 4 —— classic 模块清零后，store 状态改为直接 import，本文件整删。
import { getPlaybackState, patchPlayback } from '../store/playback.js';
import { getAudioState, patchAudio } from '../store/audio.js';
import { getAccountState, patchAccount } from '../store/account.js';
import { getFxState, patchFx } from '../store/fx.js';
import { getPreferencesState, patchPreferences } from '../store/preferences.js';

const EXPOSED_DOMAINS = [
  { domain: 'playback', get: getPlaybackState, patch: patchPlayback },
  { domain: 'audio', get: getAudioState, patch: patchAudio },
  { domain: 'account', get: getAccountState, patch: patchAccount },
  // fx：整对象代理（data.fx 为属性），读返回 store 内同一对象引用，写走 patchFx({fx})。
  // 不做逐属性访问器（方案 02 §6.1 性能注）；属性级变更通知走 emitFxChanged。
  { domain: 'fx', get: getFxState, patch: patchFx },
  // 偏好（期 3c）：diyPlayerMode / closeBehaviorPreference / startup*Preference /
  // userCapsuleAutoHide / fxFabAutoHide / playlistPanelPinned / controlsAutoHide。
  // 读写都走 patchPreferences；真值由 02-preferences-hydrate.js 启动期水合。
  { domain: 'preferences', get: getPreferencesState, patch: patchPreferences },
];

let exposedKeys = null;

/**
 * 把 store 状态逐键挂成 target（浏览器里是 window）的访问器。
 * 幂等：重复调用只返回名册，不会重复 defineProperty（否则会把名字重挂一遍）。
 * @param {Record<string, unknown>} target
 * @returns {string[]} 本次暴露的全部全局名
 */
export function exposeStoreState(target) {
  if (exposedKeys) return exposedKeys.slice();
  const keys = [];
  const seen = new Set();
  for (const { get, patch } of EXPOSED_DOMAINS) {
    for (const key of Object.keys(get())) {
      if (seen.has(key)) {
        throw new Error(`[bridge-state] store 状态键重名：${key}（同一个全局名只能由一个域暴露）`);
      }
      seen.add(key);
      Object.defineProperty(target, key, {
        configurable: true,
        enumerable: true,
        get: () => get()[key],
        set: (value) => patch({ [key]: value }),
      });
      keys.push(key);
    }
  }
  exposedKeys = Object.freeze(keys);
  return exposedKeys.slice();
}

/** 已暴露的全局名（测试 / 诊断用；未调用 exposeStoreState 前为 null）。 */
export function getExposedStoreKeys() {
  return exposedKeys ? exposedKeys.slice() : null;
}

/** 仅供测试：清掉幂等标记，便于在全新 target 上重新挂。 */
export function resetExposedStoreStateForTest() {
  exposedKeys = null;
}
