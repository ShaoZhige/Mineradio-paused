// 弹窗开合与登录入口：show/close/resume、平台切换、Cookie 导出提示、焦点陷阱接入
// （原 08-account/03-login-modal-flows.js；Phase 3 第 4 项拆分为 features/account/login-modal/）。
//
// 约定：原顶层可变 var 收进 state.js 的 S；classic / store 全局一律经 root 取；
// 跨模块调用走同目录 import，被 classic 与 index.html 引用的入口由 legacy/bridge.js 统一挂回 window。
import { S, loginText, normalizeLoginProviderKey } from './state.js';
import { hasLoginWorkflowConnection, markLoginWorkflowConnected, setLoginAuthDrawerOpen, scheduleLoginWorkflowEdges } from './workflow-graph.js';
import { selectLoginProviderNode, bindLoginWorkflowPointerEvents, updateLoginNodeGraphUi } from './node-graph.js';
import { renderSpotifySetupWizard } from './spotify.js';
import { refreshQr, stopQrPoll } from './qr.js';
import { updateLoginProviderUi } from './provider-ui.js';
import { trapFocus } from '../../../ui/focus-trap.js';
import { patchAccount } from '../../../store/account.js';

const root = typeof window !== 'undefined' ? window : globalThis;

// ── 模态焦点陷阱（方案 02 §8.4）：打开进入焦点、Tab 循环、Esc 关闭、关闭后归还触发元素 ──
// 打开弹窗时激活；关闭（含 Esc / 点遮罩 / 登录成功自动关）时释放并归还焦点。
// 彩蛋未解锁时整块登录 UI 是 display:none，初始焦点落在可见的眼睛按钮上；否则落在面板本身
// （dual-login-modal 有 tabindex="-1"），由 aria-labelledby 读出标题。
let loginModalFocusTrap = null;

function loginModalInitialFocus(modal) {
  if (modal.classList && modal.classList.contains('login-easter-egg-locked')) {
    var eye = document.getElementById('login-easter-eye-trigger');
    if (eye) return eye;
  }
  return modal.querySelector('.modal') || modal;
}

function activateLoginModalFocusTrap(modal) {
  releaseLoginModalFocusTrap();
  if (!modal) return null;
  loginModalFocusTrap = trapFocus(modal, {
    initialFocus: loginModalInitialFocus(modal),
    onEscape: closeLoginModal,
  });
  scheduleLoginModalInitialFocus();
  return loginModalFocusTrap;
}

// 入场动画（openGsapModal 的 autoAlpha 0→1）期间面板还是 visibility:hidden，focus() 会静默失败。
// 隔两帧再补一次：此时 gsap 已经把 opacity 拉起来，焦点才能真正落进弹窗。已有焦点在弹窗内则不打扰。
// The panel is visibility:hidden during the gsap fade-in, so focus() fails silently; retry two
// frames later once opacity is up. Skip if focus already landed inside (user may have clicked).
function scheduleLoginModalInitialFocus() {
  if (typeof requestAnimationFrame !== 'function') return;
  requestAnimationFrame(function () {
    requestAnimationFrame(function () {
      if (!loginModalFocusTrap || loginModalFocusTrap.released) return;
      if (loginModalFocusTrap.containsFocus()) return;
      loginModalFocusTrap.focusInitial();
    });
  });
}

// 幂等：已激活时若焦点丢到弹窗外（或弹窗刚解锁彩蛋换了可见面板）则把焦点拉回；弹窗没开则释放。
export function ensureLoginModalFocusTrap() {
  var modal = document.getElementById('login-modal');
  if (!modal || !modal.classList || !modal.classList.contains('show')) {
    releaseLoginModalFocusTrap();
    return null;
  }
  if (!loginModalFocusTrap || loginModalFocusTrap.released) return activateLoginModalFocusTrap(modal);
  if (!loginModalFocusTrap.containsFocus()) loginModalFocusTrap.focusInitial();
  return loginModalFocusTrap;
}

export function releaseLoginModalFocusTrap() {
  if (loginModalFocusTrap && !loginModalFocusTrap.released) loginModalFocusTrap.release();
  loginModalFocusTrap = null;
}

export function providerCookieExportLabel(provider) {
  provider = normalizeLoginProviderKey(provider);
  var meta = root.platformMeta(provider);
  return meta && meta.label || (provider === 'spotify' ? 'Spotify' : provider);
}

export function offerLoginCookieExport(provider, info) {
  provider = normalizeLoginProviderKey(provider);
  if (!root.hasPlatformLogin(provider) && !(info && info.loggedIn)) return;
  markLoginWorkflowConnected(provider);
  updateLoginNodeGraphUi();
  S.pendingCookieExportProvider = provider;
  var label = providerCookieExportLabel(provider);
  var prompt = document.getElementById('cookie-export-prompt');
  var title = document.getElementById('cookie-export-title');
  var desc = document.getElementById('cookie-export-desc');
  if (title) title.textContent = loginText('login_export_cookie_prefix') + label + loginText('login_export_cookie_suffix');
  if (desc) desc.textContent = loginText('login_cookie_filename_prefix') + label + loginText('login_cookie_filename_suffix');
  if (prompt) prompt.classList.add('show');
}

export function dismissCookieExportPrompt() {
  S.pendingCookieExportProvider = '';
  var prompt = document.getElementById('cookie-export-prompt');
  if (prompt) prompt.classList.remove('show');
}

export async function confirmCookieExportPrompt() {
  var provider = S.pendingCookieExportProvider;
  dismissCookieExportPrompt();
  if (!provider) return;
  var api = window.desktopWindow;
  if (!api || typeof api.exportLoginCookie !== 'function') {
    root.showToast(loginText('login_export_desktop_only'));
    return;
  }
  try {
    var result = await api.exportLoginCookie(provider);
    if (result && result.ok) root.showToast(loginText('login_cookie_exported'));
    else root.showToast(root.backendText(result, null, loginText('login_no_cookie_to_export')));
  } catch (e) {
    root.showToast(loginText('login_export_cookie_failed'));
  }
}

export async function showLoginModal(opts) {
  opts = opts || {};
  patchAccount({ loginProvider: opts.provider ? normalizeLoginProviderKey(opts.provider) : 'netease' });
  var modal = document.getElementById('login-modal');
  if (typeof root.setLoginEasterEggMode === 'function' &&
      (!root.loginEasterEggState || !root.loginEasterEggState.ready || !root.loginEasterEggState.unlocked)) {
    root.setLoginEasterEggMode(true);
  }
  root.openGsapModal(modal);
  activateLoginModalFocusTrap(modal);
  var unlocked = typeof root.prepareLoginEasterEggGate === 'function'
    ? await root.prepareLoginEasterEggGate()
    : true;
  if (!unlocked) return;
  resumeLoginModalAfterGate();
}

export function resumeLoginModalAfterGate() {
  bindLoginWorkflowPointerEvents();
  // 这里**不能**无条件 `setLoginAuthDrawerOpen(false)`。
  //
  // 这个函数是 `await prepareLoginEasterEggGate()` 的延续，而 gate 要过一次 IPC 才能
  // 解析；解析完成的时刻完全可能晚于用户已经把接口拖到 MR、抽屉已经打开。
  // 无条件收起来就把用户刚打开的那一屏连二维码一起关掉 —— 症状是
  // 「点登录，闪一下就回到未登录」，六个平台全都这样，看起来像登录功能全挂了。
  //
  // 改用与 `selectLoginProviderNode` 相同的判据：已经连过、或者正在等待接入的平台
  // 保留抽屉；只有真正「什么都没连」时收起来。
  setLoginAuthDrawerOpen(
    hasLoginWorkflowConnection(root.loginProvider) || S.loginWorkflowPendingProvider === root.loginProvider
  );
  updateLoginProviderUi();
  ensureSpotifyStatusFresh();
  scheduleLoginWorkflowEdges('open');
  // 解锁彩蛋后调用方（easter-egg.js）也会再调一次这里：顺带把焦点从已隐藏的眼睛按钮移回面板。
  ensureLoginModalFocusTrap();
}

export function closeLoginModal() {
  releaseLoginModalFocusTrap();
  stopQrPoll();
  setLoginAuthDrawerOpen(false);
  root.closeGsapModal(document.getElementById('login-modal'));
}

export function setLoginProvider(provider, silent) {
  patchAccount({ loginProvider: normalizeLoginProviderKey(provider) });
  S.loginRefreshRequestSeq += 1;
  updateLoginProviderUi();
  ensureSpotifyStatusFresh();
  if (!silent && document.getElementById('login-modal').classList.contains('show')) refreshQr();
}

export function ensureSpotifyStatusFresh(done) {
  if (root.loginProvider !== 'spotify') return;
  if (root.spotifyLoginStatus && root.spotifyLoginStatus.oauthConfigured) {
    if (typeof done === 'function') done();
    return;
  }
  root.refreshSpotifyLoginStatus().then(function () {
    if (root.loginProvider !== 'spotify') return;
    updateLoginProviderUi();
    renderSpotifySetupWizard();
    if (typeof done === 'function') done();
  }).catch(function () { });
}
