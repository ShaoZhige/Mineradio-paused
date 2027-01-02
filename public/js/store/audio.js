// 音频图 / 分析运行时 / 输出设备域状态 store（期 3a：从 00-state/00-core-stores.js 收口）。
//
// 与 store/playback.js 同一套约定：纯数据 + 订阅，不碰 DOM / window / localStorage；
// classic 侧经 js/legacy/bridge-state.js 的 window 访问器按裸名读写，setter 走 patchAudio。
// 初始值与迁移前 00-core-stores.js 的声明逐项一致（scripts/test-esm-modules.mjs 锁定）。
//
// 刻意留在 00-core-stores.js 的东西：
//   - FFT_SIZE / BEAT_FFT_SIZE 与四个 TypedArray 缓冲（frequencyData 等）：只分配一次、逐帧
//     高频读取且从不重新赋值，走访问器只会白白增加热路径开销；
//   - audioFadePreference / AUDIO_FADE_IN_MS / AUDIO_FADE_OUT_MS：值由 classic 的
//     readAudioFadePreference() 在加载期算出，ESM 先于 classic 求值，不能搬过来；
//   - AUDIO_SILENCE_GAIN 等常量（不是运行期状态）。

function createInitialState() {
  return {
    // ── 音频图 ────────────────────────────────────────────────────────────────
    audio: null,
    audioCtx: null,
    source: null,
    audioSourceMedia: null,
    analyser: null,
    beatAnalyser: null,
    gainNode: null,
    analysisSinkNode: null,
    audioReady: false,

    // ── 界面音效 ──────────────────────────────────────────────────────────────
    uiSfxCtx: null,
    lastShelfSelectSfxAt: 0,

    // ── 音频分析标量（逐帧更新）──────────────────────────────────────────────
    bass: 0,
    mid: 0,
    treble: 0,
    audioEnergy: 0,
    beatPulse: 0,
    prevEnergy: 0,
    lyricSunEnergy: 0,
    lyricSunTarget: 0,
    lyricSunHold: 0,
    lyricSunAvg: 0,
    lyricSunPeak: 0.55,
    smoothBass: 0,
    smoothMid: 0,
    smoothTreb: 0,
    smoothEnergy: 0,
    bassPeak: 0.12,
    midPeak: 0.10,
    treblePeak: 0.08,
    energyPeak: 0.10,
    beatOnsetFlag: false,        // beat 上升沿瞬时标志，每帧消费一次
    lastStrongDrop: 0,           // 用于 burst 预设的强 drop 时刻

    // ── 淡出包络 ──────────────────────────────────────────────────────────────
    audioFadeEnvelope: 1,

    // ── 输出 / 输入设备与镜像 ─────────────────────────────────────────────────
    audioOutputDevices: [],
    audioInputDevices: [],
    // 设备枚举与热插拔监听都推迟到输出设备界面首次可见（启动时枚举会拉起 Video Capture Service）。
    // Device enumeration and the hot-plug listener both wait for the output-device UI's first
    // reveal; enumerating at boot spawns the Video Capture Service.
    audioOutputDevicesLoaded: false,
    audioOutputDeviceChangeBound: false,
    audioOutputMirrorElements: {},
    audioOutputMirrorRuntime: {},
    audioOutputMirrorSyncTimer: 0,
    playbackQualityRuntimeCaps: {},
  };
}

const state = createInitialState();
/** @type {Set<(state: Record<string, unknown>, changed: string[]) => void>} */
const listeners = new Set();

/** 状态键名（bridge-state 按它生成 window 访问器）。 */
export const AUDIO_STATE_KEYS = Object.freeze(Object.keys(state));

/** 一份全新的初始状态（测试 / 重置用，不与模块单例共享引用）。 */
export function createAudioState() {
  return createInitialState();
}

/** 运行时单例（返回值就是 store 内的同一个对象）。 */
export function getAudioState() {
  return state;
}

/**
 * 唯一写入口：与直接赋值语义一致（同步生效），并通知订阅者。
 * @param {Record<string, unknown>} patch
 */
export function patchAudio(patch) {
  const changed = Object.keys(patch);
  Object.assign(state, patch);
  for (const fn of listeners) fn(state, changed);
}

/**
 * 订阅状态变更。
 * @param {(state: Record<string, unknown>, changed: string[]) => void} fn
 * @param {{ addEventListener?: Function }} [signal]
 * @returns {() => void}
 */
export function subscribeAudio(fn, signal) {
  listeners.add(fn);
  const off = () => { listeners.delete(fn); };
  if (signal && typeof signal.addEventListener === 'function') {
    signal.addEventListener('abort', off, { once: true });
  }
  return off;
}
