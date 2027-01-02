// 账号 / 登录态域 store（期 3b：从 00-state/00-core-stores.js 的 08-account 相关段收口）。
//
// 与 store/playback.js、store/audio.js 同一套约定：纯数据 + 订阅，不碰 DOM / window /
// localStorage；classic 侧经 js/legacy/bridge-state.js 的 window 访问器按裸名读写，
// 写访问器走 patchAccount。初始值与迁移前 00-core-stores.js 的声明逐项一致
// （scripts/test-esm-modules.mjs 锁定）。
//
// vipLabel / nickname 的初值直接用字面量，不回填 i18n：迁移前 00-core-stores.js 在 classic
// 注入期求值，那时 window.MineradioI18n 还没定义，coreStoresText() 总是走兜底分支；迁成 ESM
// 后模块求值更早（词典也还在异步 fetch），结果同样是兜底文案。字面量必须与 zh_cn.json 同键的
// 值逐字一致 —— scripts/test-esm-modules.mjs 逐条比对。

function createInitialState() {
  return {
    // ── 各平台登录态快照 ──────────────────────────────────────────────────────
    loginStatus: { loggedIn: false, vipType: 0, vipLevel: 'none', isVip: false, isSvip: false, vipLabel: '无VIP' },
    qqLoginStatus: { provider: 'qq', loggedIn: false, preview: false, nickname: 'QQ 音乐', userId: '', avatar: '', vipType: 0, vipLevel: 'none', isVip: false, isSvip: false },
    kugouLoginStatus: { provider: 'kugou', loggedIn: false, preview: false, nickname: '酷狗音乐', userId: '', avatar: '', vipType: 0, vipLevel: 'none', isVip: false, isSvip: false, playbackKeyReady: false },
    qishuiLoginStatus: { provider: 'qishui', loggedIn: false, configured: false, preview: false, nickname: '汽水音乐', userId: '', avatar: '', vipType: 0, vipLevel: 'none', isVip: false, isSvip: false, playbackKeyReady: false, playbackMode: 'recommend-match' },
    spotifyLoginStatus: { provider: 'spotify', loggedIn: false, configured: false, oauthConfigured: false, oauthMissing: [], preview: false, nickname: 'Spotify', userId: '', avatar: '', product: '', vipType: 0, vipLevel: 'none', isVip: false, isSvip: false, playbackKeyReady: false, playbackMode: 'recommend-match' },

    // ── 自动刷新定时器 / 维态标志 ─────────────────────────────────────────────
    qqLoginAutoRefreshTimer: null,
    qqLoginStatusLastForcedAt: 0,
    kugouLoginAutoRefreshTimer: null,
    qishuiLoginAutoRefreshTimer: null,
    spotifyLoginAutoRefreshTimer: null,
    qqLoginWasLoggedIn: false,
    kugouLoginWasLoggedIn: false,
    qishuiLoginWasLoggedIn: false,
    spotifyLoginWasLoggedIn: false,

    // ── 当前账号来源 / 双账号模式 ─────────────────────────────────────────────
    loginProvider: 'netease',
    activeAccountProvider: 'netease',
    dualAccountMode: false,

    // ── 各类登录/配置操作的忙碌标志 ────────────────────────────────────────────
    qqCookieBusy: false,
    kugouCookieBusy: false,
    qishuiTokenBusy: false,
    qishuiOAuthBusy: false,
    spotifyConfigBusy: false,
    spotifyOAuthBusy: false,
    neteaseWebLoginBusy: false,
    qqWebLoginBusy: false,
    kugouWebLoginBusy: false,

    // ── 手动 Cookie 输入面板展开状态 ──────────────────────────────────────────
    neteaseManualCookieOpen: false,
    qqManualCookieOpen: false,
    kugouManualCookieOpen: false,
    qishuiManualCookieOpen: false,

    // ── 登录态检查 / 扫码轮询 ─────────────────────────────────────────────────
    loginStatusChecked: false,
    loginStatusCheckFailed: false,
    qrPollTimer: null,
    qrKey: null,
    qishuiQrPollBusy: false,
    qishuiQrPollGeneration: 0,
  };
}

const state = createInitialState();
/** @type {Set<(state: Record<string, unknown>, changed: string[]) => void>} */
const listeners = new Set();

/** 状态键名（bridge-state 按它生成 window 访问器；测试也用它检查无遗漏）。 */
export const ACCOUNT_STATE_KEYS = Object.freeze(Object.keys(state));

/** 一份全新的初始状态（测试 / 重置用，不与模块单例共享引用）。 */
export function createAccountState() {
  return createInitialState();
}

/** 运行时单例（读写都经这里；返回值就是 store 内的同一个对象）。 */
export function getAccountState() {
  return state;
}

/**
 * 唯一写入口：与直接赋值语义一致（同步生效），并通知订阅者。
 * @param {Record<string, unknown>} patch
 */
export function patchAccount(patch) {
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
export function subscribeAccount(fn, signal) {
  listeners.add(fn);
  const off = () => { listeners.delete(fn); };
  if (signal && typeof signal.addEventListener === 'function') {
    signal.addEventListener('abort', off, { once: true });
  }
  return off;
}
