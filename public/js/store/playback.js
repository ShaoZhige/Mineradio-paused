// 播放 / 队列域状态 store（期 3a：从 00-state/00-core-stores.js 收口而来）。
//
// 约束（scripts/frontend-guard.mjs 校验）：store 层是纯数据 + 订阅，不碰 DOM / window /
// localStorage，也不 import 任何上层模块；对外只 export 读写 API。
// 尚未迁移的 classic 模块仍按裸全局名读写这些状态，由 js/legacy/bridge-state.js 用
// window 访问器桥接，语义与原来的顶层 `var` 一致：
//   - 读：getter 返回 store 里同一个引用（`playQueue.push(...)` 这类原地修改照样生效）；
//   - 写：`playlist = [...]` / `playing = true` 走 setter → patchPlayback()，与直接赋值等价，
//     只是多一条变更通知，供后续订阅方使用。
// 初始值必须与迁移前 00-core-stores.js 的声明逐项一致（scripts/test-esm-modules.mjs 锁定）。
//
// 状态按域收口：本文件只放播放/队列/收藏/本地分析相关的运行期状态；音频图与设备、
// 账号登录态、偏好/布局等域各自在后续批次迁移，仍留在 00-core-stores.js。

function createInitialState() {
  return {
    // ── 当前播放队列 ──────────────────────────────────────────────────────────
    playlist: [],
    playQueue: [],
    currentIdx: -1,
    playing: false,
    playToggleBusy: false,
    // Apple Music 由 WebView2 companion 播放，音频不在本页；这里保存一份可读的镜像状态，
    // 让进度条、播放键、MediaSession 和歌词都能像本地 audio 一样读时间和播放状态。
    // Apple Music plays in the WebView2 companion, outside this page; this mirror lets the
    // progress bar, play button, MediaSession and lyrics read time/state like a local audio element.
    externalPlaybackState: null,

    // ── 切歌 / 淡入淡出 / 续播恢复 ─────────────────────────────────────────────
    volumeTween: null,
    trackSwitchToken: 0,
    audioFadeTimer: null,
    audioElementFadeFrame: 0,
    audioFadeSerial: 0,
    playbackResumeRecovery: { serial: 0, pending: false, lastAttemptAt: 0, lastReason: '', pausedAt: 0, pausedSongKey: '', pausedSrc: '', pausedPosition: 0, timerIds: [] },
    albumGaplessState: { enabled: false, defaultEnabled: true, albumKey: '', disabledAlbumKey: '', context: null, preload: null, serial: 0, monitorTimer: 0, handoff: false },

    // ── 歌单 / 播客 / 封面缓存 ──────────────────────────────────────────────────
    userPlaylists: [],
    builtInPlaylists: [],
    neteasePlaylists: [],
    qqPlaylists: [],
    kugouPlaylists: [],
    qishuiPlaylists: [],
    spotifyPlaylists: [],
    appleMusicPlaylists: [],
    myPodcastCollections: [],
    myPodcastItems: {},
    playlistCoverCache: {},
    builtInPlaylistLoadPromise: null,
    queueHydrationState: {
      token: 0,
      active: false,
      loading: false,
      provider: '',
      playlistId: '',
      sourceId: '',
      title: '',
      total: 0,
      nextOffset: 0,
      hasMore: false,
      loaded: 0,
      error: '',
      promise: null,
      timer: 0,
      queueRef: null,
      warmPagesRemaining: 0,
      pausedForBuffer: false,
    },

    // ── 本地曲库 / 节拍分析 ─────────────────────────────────────────────────────
    currentLocalSong: null,
    persistentLocalLibraryTracks: [],
    // batch 非空表示「队列内批量分析」正在跑；它和单曲分析共用 active/token 两个通道，
    // 所以取消、切歌、Esc 这些现成守卫对整批同样有效。
    // A non-null batch means the queue-wide run is in flight. It shares `active`/`token` with the
    // single-track flow, so cancel, track switch and Esc already apply to the whole batch.
    localBeatAnalysis: { song: null, audioUrl: '', mode: 'mr', active: false, token: 0, batch: null },

    // ── 喜欢 / 收藏操作态 ──────────────────────────────────────────────────────
    likedSongMap: {},
    likeBusyMap: {},
    likeStatusToken: 0,
    collectTargetSong: null,
    collectBusy: false,
  };
}

const state = createInitialState();
/** @type {Set<(state: Record<string, unknown>, changed: string[]) => void>} */
const listeners = new Set();

/** 状态键名（bridge-state 按它生成 window 访问器；测试也用它检查无遗漏）。 */
export const PLAYBACK_STATE_KEYS = Object.freeze(Object.keys(state));

/** 一份全新的初始状态（测试 / 重置用，不与模块单例共享引用）。 */
export function createPlaybackState() {
  return createInitialState();
}

/** 运行时单例（读写都经这里；返回值就是 store 内的同一个对象）。 */
export function getPlaybackState() {
  return state;
}

/**
 * 唯一写入口：与直接赋值语义一致（同步生效），并通知订阅者。
 * @param {Record<string, unknown>} patch
 */
export function patchPlayback(patch) {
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
export function subscribePlayback(fn, signal) {
  listeners.add(fn);
  const off = () => { listeners.delete(fn); };
  if (signal && typeof signal.addEventListener === 'function') {
    signal.addEventListener('abort', off, { once: true });
  }
  return off;
}
