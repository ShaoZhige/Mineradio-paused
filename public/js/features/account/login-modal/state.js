import { patchAccount } from '../../../store/account.js';
// 登录弹窗共享状态与基础依赖（原 08-account/03-login-modal-flows.js 顶层 var + 前 6 个函数）。
//
// 拆分约定（与 features/wallpaper、features/desktop-overlay 同款）：
//   - 原顶层可变 var 收进 `S`（登录弹窗拆分前这些名字只在 03 内部使用，没有任何 classic 模块或
//     data-on-* 引用，所以不需要挂回 window，也不需要访问器）；
//   - 只读常量仍按原名导出（语义照旧）；
//   - 模块顶层只做定义，不读 DOM、不碰 window：原 `var LOGIN_WORKFLOW_PROVIDERS =
//     providerRegistryKeysWith('login')` 在 classic 里是加载期求值，ESM 早于 classic 模块求值，
//     所以改成首次用到时再懒取（loginWorkflowProviders）。
//
// 依赖的 classic 全局（store 访问器与 classic 函数）一律在调用时经 root 取。

const root = typeof window !== 'undefined' ? window : globalThis;

export const LOGIN_WORKFLOW_CONNECTION_STORE_KEY = 'mineradio-login-workflow-connections-v1';
export const SPOTIFY_DEVELOPER_DASHBOARD_URL = 'https://developer.spotify.com/dashboard';
export const SPOTIFY_REDIRECT_URI = 'http://127.0.0.1:5588/login';
export const APPLE_MUSIC_STATUS_TTL_MS = 5 * 60 * 1000;

export const S = {
  loginRefreshRequestSeq: 0,
  loginWorkflowDrag: null,
  // 原 LOGIN_WORKFLOW_PROVIDERS（加载期 providerRegistryKeysWith('login')），首次使用时装配。
  loginWorkflowProviderKeys: null,
  loginWorkflowPendingProvider: '',
  loginWorkflowVerifiedSession: {},
  loginProviderPointer: null,
  loginProviderClickSuppressed: false,
  // 正在退出的平台：按钮要显示忙碌，且不许连点两次（第二次请求会拿到已经没了的会话）。
  // The platform being signed out: its button shows the busy state and refuses a second click.
  loginProviderSignOutBusyProvider: '',
  loginWorkflowEdgeRenderFrame: 0,
  loginWorkflowEdgeRenderTimers: [],
  spotifySetupCallbackReady: false,
  spotifySetupDiagnostics: null,
  spotifySetupBusy: false,
  spotifySetupAutoCheckKey: '',
  // 限流后的自动重试只排一次；冷却没解除前不再连环试探，否则永远出不来。
  // One scheduled retry per cooldown: retrying in a loop only keeps the throttle alive.
  spotifyRateLimitRetryTimer: 0,
  // 主进程生成的那条授权地址（含 state/PKCE），只用于这一次授权。
  // The authorize URL (with state/PKCE) for the attempt in flight.
  spotifySetupAuthUrl: '',
  // 登录成功后的换源提醒，单次加载内只弹一次 / one-shot per page load.
  spotifyLoginReminderShown: false,
  appleMusicLoginBusy: false,
  pendingCookieExportProvider: '',
  // ── Apple Music 接入进度（对应 index.html 的 #apple-music-wizard）──────────────
  // 与 Spotify 向导同一个思想：每一步都必须能由**真实回包**判断，不做假进度条。
  // 四步分别是：组件起来（任何非 runtime-unavailable 的应答）→ 页面就绪（不再是 not-ready）
  // → 账号确认（accountStatus 成功）→ 歌单自检（真的读到了歌单）。
  appleMusicSetupStages: { runtime: false, page: false, account: false },
  appleMusicLoginStatusCheckedAt: 0,
};

// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
export function loginText(key, fallback, params) {
  var i18n = (typeof window !== 'undefined' && window.MineradioI18n) || null;
  var text = i18n && typeof i18n.t === 'function' ? i18n.t(key, params) : '';
  if (text && text !== key) {
    if (params && typeof params === "object") {
      Object.keys(params).forEach(function (field) {
        text = text.split('{' + field + '}').join(String(params[field]));
      });
    }
    return text;
  }
  if (fallback == null) return key;
  var out = String(fallback);
  if (params && typeof params === "object") {
    Object.keys(params).forEach(function (field) {
      out = out.split('{' + field + '}').join(String(params[field]));
    });
  }
  return out;
}

export function isLoginRefreshCurrent(provider, seq) {
  return root.loginProvider === provider && S.loginRefreshRequestSeq === seq;
}

export function normalizeLoginProviderKey(provider) {
  // spotify 必须显式返回，否则会落到默认分支被当成 netease，
  // 登录节点图的 OAuth 分支（loginProvider === 'spotify'）将全部失效。
  // spotify must be matched explicitly or it falls through to the netease default,
  // which silently disables every OAuth branch keyed on loginProvider === 'spotify'.
  if (provider === 'spotify') return 'spotify';
  if (provider === 'applemusic') return 'applemusic';
  return provider === 'qq' ? 'qq' : (provider === 'kugou' ? 'kugou' : (provider === 'qishui' ? 'qishui' : 'netease'));
}

export function loginProviderSupportsCookieMode(provider) {
  provider = normalizeLoginProviderKey(provider);
  return provider !== 'spotify' && provider !== 'qishui' && provider !== 'applemusic';
}

export function loginProviderOfficialModeText(provider) {
  provider = normalizeLoginProviderKey(provider);
  if (provider === 'spotify') return { title: 'OAuth', sub: loginText('login_popup_spotify_window') };
  if (provider === 'applemusic') return { title: 'AM', sub: loginText('lg_official_window', '官方窗口') };
  if (provider === 'qishui') return { title: loginText('login_scan'), sub: loginText('login_douyin_official_auth') };
  if (provider === 'kugou') return { title: loginText('login_official_site'), sub: loginText('login_popup_kugou_window') };
  return { title: loginText('login_scan'), sub: loginText('login_popup_after_connect') };
}

export function setManualCookieOpenForProvider(provider, open) {
  provider = normalizeLoginProviderKey(provider);
  if (provider === 'netease') patchAccount({ neteaseManualCookieOpen: !!open });
  else if (provider === 'qq') patchAccount({ qqManualCookieOpen: !!open });
  else if (provider === 'kugou') patchAccount({ kugouManualCookieOpen: !!open });
  else if (provider === 'qishui') patchAccount({ qishuiManualCookieOpen: false });
}

export function isManualCookieOpenForProvider(provider) {
  provider = normalizeLoginProviderKey(provider);
  if (provider === 'netease') return !!root.neteaseManualCookieOpen;
  if (provider === 'qq') return !!root.qqManualCookieOpen;
  if (provider === 'kugou') return !!root.kugouManualCookieOpen;
  if (provider === 'qishui') return false;
  return false;
}

// 登录工作流里列出的平台同样来自注册表（login 能力）。
// The platforms listed in the login workflow also come from the registry (login capability).
export function loginWorkflowProviders() {
  if (!S.loginWorkflowProviderKeys) {
    S.loginWorkflowProviderKeys = typeof root.providerRegistryKeysWith === 'function'
      ? root.providerRegistryKeysWith('login')
      : [];
  }
  return S.loginWorkflowProviderKeys;
}
