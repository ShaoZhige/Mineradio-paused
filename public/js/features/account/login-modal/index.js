// 登录弹窗特性（原 08-account/03-login-modal-flows.js，Phase 3 第 4 项）。
//
// 拆分结果（全部是 ESM 叶子模块，顶层只做定义；DOM 与 window 访问都发生在函数调用时）：
//   state.js         共享状态 S + 常量 + 文案 / 平台键归一化 / 手工 Cookie 面板开关
//   workflow-graph.js 登录工作流连线（本地已连平台表、连线 SVG 几何、渲染与调度）
//   node-graph.js    左侧平台节点图（拖拽排序、外显开关、退出、选择平台 / 登录模式）
//   modal.js         弹窗开合（show / resume / close）、Cookie 导出提示、焦点陷阱接入
//   apple-music.js   Apple Music 接入向导、状态归一化与刷新、官方窗口登录
//   spotify.js       Spotify 接入向导、回调检测、自检与限流退避、授权窗口
//   qr.js            扫码登录轮询（网易云 / 汽水音乐世代计数 / QQ / 酷狗）
//   providers.js     各平台网页登录入口与 Cookie 提交
//   provider-ui.js   右侧抽屉整块渲染（标题 / 说明 / 状态 / 按钮可用性）
//
// 对外接口：index.js 只做装配与重导出；被 classic 模块、index.html 的 data-on-* 与
// features/account/easter-egg.js 引用的 25 个入口由 legacy/bridge.js 统一挂回 window。
import { S } from './state.js';
import { setSpotifySetupAuthUrl } from './spotify.js';
import { updateLoginProviderUi } from './provider-ui.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export { S as loginModalState } from './state.js';
export {
  loginText,
  normalizeLoginProviderKey,
  loginProviderSupportsCookieMode,
  loginProviderOfficialModeText,
  loginWorkflowProviders,
} from './state.js';
export {
  readLoginWorkflowConnections,
  providerHasLiveLogin,
  loginWorkflowConnectedProviders,
  loginWorkflowProviderOrder,
  hasLoginWorkflowConnection,
  scheduleLoginWorkflowEdges,
  renderLoginWorkflowEdges,
} from './workflow-graph.js';
export {
  selectLoginProviderNode,
  selectLoginMode,
  startSelectedLoginConnection,
  connectLoginMode,
  updateLoginNodeGraphUi,
  handleLoginProviderSignOut,
} from './node-graph.js';
export {
  showLoginModal,
  resumeLoginModalAfterGate,
  closeLoginModal,
  offerLoginCookieExport,
  dismissCookieExportPrompt,
  confirmCookieExportPrompt,
  ensureLoginModalFocusTrap,
  releaseLoginModalFocusTrap,
} from './modal.js';
export {
  refreshAppleMusicLoginStatus,
  recheckAppleMusicSetup,
  openAppleMusicLogin,
  openAppleMusicWindow,
  normalizeAppleMusicLoginStatus,
  appleMusicLoginStatusText,
} from './apple-music.js';
export {
  openSpotifyDeveloperDashboard,
  copySpotifyRedirectUri,
  copySpotifySetupAuthUrl,
  saveSpotifySetupClientId,
  verifySpotifySetupCallback,
  runSpotifySetupDiagnostics,
  reopenSpotifySetupAuth,
  openSpotifyWebLogin,
  submitSpotifyConfigLogin,
  scheduleSpotifySetupAutoCheck,
} from './spotify.js';
export { refreshQr, startQrPoll, stopQrPoll } from './qr.js';
export {
  openProviderWebLogin,
  submitQQCookieLogin,
  submitNeteaseCookieLogin,
  toggleQQCookiePanel,
} from './providers.js';
export { updateLoginProviderUi, qishuiLoginStatusText, spotifyLoginStatusText } from './provider-ui.js';

// 原 03 文件末尾两个加载期 IIFE（桥接 Spotify OAuth 地址推送、语言切换重绘弹窗）挪到这里，
// 由 legacy/bridge.js 排进 boot hook（等 classic 模块全部求值完再跑，与迁移前的时机一致）。
// 幂等：bridge 被重复调用或测试重复 init 都只注册一次。
let loginModalInitialized = false;

export function initLoginModal() {
  if (loginModalInitialized) return;
  loginModalInitialized = true;
  if (typeof window === 'undefined') return;
  // 主进程推送授权地址（含 state / PKCE）时同步到向导面板。
  try {
    var api = root.desktopWindow;
    if (api && typeof api.onSpotifyOAuthUrl === 'function') {
      api.onSpotifyOAuthUrl(function (url) { setSpotifySetupAuthUrl(url); });
    }
  } catch (error) { /* 宿主没实现该桥接时忽略，向导仍可从 openSpotifyMusicLogin 的回包兜底 */ }
  // 登录弹窗是常驻浮层：语言切换后必须重绘，否则标题、说明和按钮会停在旧语言。
  // 只在弹窗可见时重绘，避免在用户没打开弹窗时白跑一遍渲染。
  var i18n = root.MineradioI18n;
  if (i18n && typeof i18n.onLanguageChange === 'function') {
    i18n.onLanguageChange(function () {
      var modal = document.getElementById('login-modal');
      if (modal && modal.classList && modal.classList.contains('show')) updateLoginProviderUi();
    });
  }
}
