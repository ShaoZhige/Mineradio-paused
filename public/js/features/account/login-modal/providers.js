// 各平台登录动作：官方网页窗口 / Cookie 手动导入（网易云 / QQ / 酷狗 / 汽水音乐 / Spotify / Apple Music）
// （原 08-account/03-login-modal-flows.js；Phase 3 第 4 项拆分为 features/account/login-modal/）。
//
// 约定：原顶层可变 var 收进 state.js 的 S；classic / store 全局一律经 root 取；
// 跨模块调用走同目录 import，被 classic 与 index.html 引用的入口由 legacy/bridge.js 统一挂回 window。
import { loginText, setManualCookieOpenForProvider, isManualCookieOpenForProvider } from './state.js';
import { offerLoginCookieExport, closeLoginModal } from './modal.js';
import { openAppleMusicLogin } from './apple-music.js';
import { openSpotifyWebLogin, submitSpotifyConfigLogin } from './spotify.js';
import { refreshQr } from './qr.js';
import { updateLoginProviderUi } from './provider-ui.js';
import { patchAccount } from '../../../store/account.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function openProviderWebLogin() {
  if (root.loginProvider === 'qq') return openQQWebLogin();
  if (root.loginProvider === 'kugou') return openKugouWebLogin();
  if (root.loginProvider === 'qishui') return openQishuiWebLogin();
  if (root.loginProvider === 'spotify') return openSpotifyWebLogin();
  if (root.loginProvider === 'applemusic') return openAppleMusicLogin();
  return openNeteaseWebLogin();
}

export async function openNeteaseWebLogin() {
  if (root.neteaseWebLoginBusy) return;
  var statusEl = document.getElementById('qr-status');
  var api = window.desktopWindow;
  if (!api || !api.isDesktop || typeof api.openNeteaseMusicLogin !== 'function') {
    if (statusEl) { statusEl.textContent = loginText('web_login_unsupported', '当前环境不支持官方网页登录，正在尝试旧二维码…'); statusEl.className = 'fail'; }
    return refreshQr();
  }

  patchAccount({ neteaseWebLoginBusy: true });
  updateLoginProviderUi();
  if (statusEl) { statusEl.textContent = loginText('opened_netease_window', '已打开网易云窗口，请在官方页面扫码登录…'); statusEl.className = 'preview'; }
  try {
    var result = await api.openNeteaseMusicLogin();
    if (!result || !result.ok || !result.cookie) {
      throw new Error(root.backendText(result, null, loginText('netease_login_incomplete', '网易云登录未完成')));
    }
    if (statusEl) { statusEl.textContent = loginText('syncing_netease', '正在同步网易云会话…'); statusEl.className = 'preview'; }
    var info = await root.apiJson('/api/login/cookie', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cookie: result.cookie })
    });
    if (!info || !info.loggedIn) throw new Error(root.backendText(info, null, loginText('login_netease_session_unavailable')));
    patchAccount({ loginStatus: info });
    patchAccount({ activeAccountProvider: 'netease' });
    root.renderUserBtn();
    root.refreshUserPlaylists(true);
    root.loadHomeDiscover(true);
    if (statusEl) { statusEl.textContent = loginText('netease_saved', '网易云会话已保存'); statusEl.className = 'scan'; }
    offerLoginCookieExport('netease', info);
    setTimeout(function () {
      closeLoginModal();
      root.showToast(loginText('netease_loggedin', '网易云已登录: ') + (info.nickname || info.userId || ''));
    }, 420);
  } catch (e) {
    patchAccount({ neteaseWebLoginBusy: false });
    updateLoginProviderUi();
    if (statusEl) { statusEl.textContent = e && e.message ? e.message : loginText('login_netease_failed'); statusEl.className = 'fail'; }
  } finally {
    if (root.neteaseWebLoginBusy) {
      patchAccount({ neteaseWebLoginBusy: false });
      updateLoginProviderUi();
    }
  }
}

export async function openQQWebLogin() {
  if (root.qqWebLoginBusy) return;
  var statusEl = document.getElementById('qr-status');
  var api = window.desktopWindow;
  if (!api || !api.isDesktop || typeof api.openQQMusicLogin !== 'function') {
    patchAccount({ qqManualCookieOpen: true });
    updateLoginProviderUi();
    if (statusEl) { statusEl.textContent = loginText('auto_web_login_unsupported', '当前环境不支持自动网页登录，可先使用手动导入。'); statusEl.className = 'fail'; }
    return;
  }

  patchAccount({ qqWebLoginBusy: true });
  updateLoginProviderUi();
  if (statusEl) { statusEl.textContent = loginText('qq_window_opened_scan', '已打开 QQ 音乐窗口，请扫码并确认登录…'); statusEl.className = 'preview'; }
  try {
    var result = await api.openQQMusicLogin({
      forceReauth: !!(root.qqLoginStatus && root.qqLoginStatus.authorizationIncomplete && root.qqLoginStatus.playbackKeyReady === false)
    });
    if (!result || !result.ok || !result.cookie) {
      throw new Error(root.backendText(result, null, loginText('qq_login_incomplete', 'QQ 登录未完成')));
    }
    if (statusEl) { statusEl.textContent = loginText('login_syncing_qq_session'); statusEl.className = 'preview'; }
    var info = await root.apiJson('/api/qq/login/cookie', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cookie: result.cookie })
    });
    if (!info || !info.loggedIn) throw new Error(root.backendText(info, null, loginText('login_qq_session_unavailable')));
    patchAccount({ qqLoginStatus: root.normalizeQQLoginStatus(info) });
    root.auditProviderVipState('qq', root.qqLoginStatus);
    patchAccount({ activeAccountProvider: 'qq' });
    patchAccount({ qqManualCookieOpen: false });
    root.renderUserBtn();
    root.refreshUserPlaylists(true);
    offerLoginCookieExport('qq', info);
    var qqPlaybackReady = !!info.playbackKeyReady && !result.partial;
    if (!qqPlaybackReady) {
      if (statusEl) { statusEl.textContent = loginText('login_qq_synced_auth_incomplete_detail'); statusEl.className = 'preview'; }
      root.showToast(loginText('login_qq_synced_auth_incomplete'));
      return;
    }
    if (statusEl) { statusEl.textContent = qqPlaybackReady ? root.qqLoginStatusText(root.qqLoginStatus) : loginText('login_qq_synced_partial'); statusEl.className = 'scan'; }
    setTimeout(function () {
      closeLoginModal();
      root.showToast((qqPlaybackReady ? loginText('qq_loggedin', 'QQ 音乐已登录: ') : loginText('qq_synced', 'QQ 账号已同步: ')) + (info.nickname || info.userId || ''));
    }, 420);
  } catch (e) {
    patchAccount({ qqWebLoginBusy: false });
    updateLoginProviderUi();
    if (statusEl) { statusEl.textContent = e && e.message ? e.message : loginText('qq_login_failed', 'QQ 登录失败'); statusEl.className = 'fail'; }
  } finally {
    if (root.qqWebLoginBusy) {
      patchAccount({ qqWebLoginBusy: false });
      updateLoginProviderUi();
    }
  }
}

export async function openKugouWebLogin() {
  if (root.kugouWebLoginBusy) return;
  var statusEl = document.getElementById('qr-status');
  var api = window.desktopWindow;
  if (!api || !api.isDesktop || typeof api.openKugouMusicLogin !== 'function') {
    patchAccount({ kugouManualCookieOpen: true });
    updateLoginProviderUi();
    if (statusEl) { statusEl.textContent = loginText('auto_web_login_unsupported', '当前环境不支持自动网页登录，可先使用手动导入。'); statusEl.className = 'fail'; }
    return;
  }

  patchAccount({ kugouWebLoginBusy: true });
  updateLoginProviderUi();
  if (statusEl) { statusEl.textContent = loginText('login_kugou_window_opened'); statusEl.className = 'preview'; }
  try {
    var result = await api.openKugouMusicLogin({ forceReauth: true });
    if (!result || !result.ok || !result.cookie) {
      throw new Error(root.backendText(result, null, loginText('login_kugou_incomplete')));
    }
    if (statusEl) { statusEl.textContent = loginText('login_syncing_kugou_session'); statusEl.className = 'preview'; }
    var info = await root.apiJson('/api/kugou/login/cookie', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cookie: result.cookie })
    });
    if (!info || !info.loggedIn) throw new Error(root.backendText(info, null, loginText('login_kugou_session_unavailable')));
    patchAccount({ kugouLoginStatus: root.normalizeKugouLoginStatus(info) });
    patchAccount({ activeAccountProvider: 'kugou' });
    patchAccount({ kugouManualCookieOpen: false });
    root.renderUserBtn();
    root.refreshUserPlaylists(true);
    offerLoginCookieExport('kugou', info);
    var ready = !!info.playbackKeyReady && !result.partial;
    if (statusEl) { statusEl.textContent = ready ? loginText('login_kugou_session_saved') : loginText('login_kugou_synced_partial'); statusEl.className = 'scan'; }
    setTimeout(function () {
      closeLoginModal();
      root.showToast((ready ? loginText('login_kugou_logged_in_prefix') : loginText('login_kugou_synced_prefix')) + (info.nickname || info.userId || ''));
    }, 420);
  } catch (e) {
    patchAccount({ kugouWebLoginBusy: false });
    updateLoginProviderUi();
    if (statusEl) { statusEl.textContent = e && e.message ? e.message : loginText('login_kugou_failed'); statusEl.className = 'fail'; }
  } finally {
    if (root.kugouWebLoginBusy) {
      patchAccount({ kugouWebLoginBusy: false });
      updateLoginProviderUi();
    }
  }
}

export async function openQishuiWebLogin() {
  if (root.qishuiTokenBusy || root.qishuiOAuthBusy) return;
  return refreshQr();
}

export async function submitQQCookieLogin() {
  if (root.loginProvider === 'spotify') return submitSpotifyConfigLogin();
  if (root.loginProvider === 'qishui') return openQishuiWebLogin();
  if (root.loginProvider === 'netease') return submitNeteaseCookieLogin();
  var isKugou = root.loginProvider === 'kugou';
  if (isKugou ? root.kugouCookieBusy : root.qqCookieBusy) return;
  var input = document.getElementById('qq-cookie-input');
  var statusEl = document.getElementById('qr-status');
  var saveBtn = document.getElementById('qq-cookie-save-btn');
  var cookie = input ? input.value.trim() : '';
  if (!cookie) {
    if (statusEl) { statusEl.textContent = isKugou ? loginText('login_paste_kugou_cookie') : loginText('login_paste_qq_cookie'); statusEl.className = 'fail'; }
    return;
  }
  if (isKugou) patchAccount({ kugouCookieBusy: true });
  else patchAccount({ qqCookieBusy: true });
  if (saveBtn) saveBtn.classList.add('busy');
  if (statusEl) { statusEl.textContent = isKugou ? loginText('login_saving_kugou_session') : loginText('login_saving_qq_session'); statusEl.className = 'preview'; }
  try {
    var info = await root.apiJson(isKugou ? '/api/kugou/login/cookie' : '/api/qq/login/cookie', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cookie: cookie })
    });
    if (!info || !info.loggedIn) throw new Error(root.backendText(info, null, isKugou ? loginText('login_kugou_session_unavailable') : loginText('login_qq_session_unavailable')));
    if (isKugou) patchAccount({ kugouLoginStatus: root.normalizeKugouLoginStatus(info) });
    else {
      patchAccount({ qqLoginStatus: root.normalizeQQLoginStatus(info) });
      root.auditProviderVipState('qq', root.qqLoginStatus);
    }
    patchAccount({ activeAccountProvider: isKugou ? 'kugou' : 'qq' });
    if (input) input.value = '';
    root.renderUserBtn();
    root.refreshUserPlaylists(true);
    var manualPlaybackReady = !!info.playbackKeyReady;
    if (statusEl) { statusEl.textContent = manualPlaybackReady ? (isKugou ? loginText('login_kugou_session_saved') : root.qqLoginStatusText(root.qqLoginStatus)) : (isKugou ? loginText('login_kugou_synced_partial') : loginText('login_qq_synced_partial')); statusEl.className = 'scan'; }
    setManualCookieOpenForProvider(root.activeAccountProvider, false);
    offerLoginCookieExport(root.activeAccountProvider, info);
    setTimeout(function () {
      closeLoginModal();
      root.showToast((manualPlaybackReady ? (isKugou ? loginText('login_kugou_logged_in_prefix') : loginText('qq_loggedin', 'QQ 音乐已登录: ')) : (isKugou ? loginText('login_kugou_synced_prefix') : loginText('qq_synced', 'QQ 账号已同步: '))) + (info.nickname || info.userId || ''));
    }, 420);
  } catch (e) {
    if (statusEl) { statusEl.textContent = e && e.message ? e.message : (isKugou ? loginText('login_kugou_session_save_failed') : loginText('login_qq_session_save_failed')); statusEl.className = 'fail'; }
  } finally {
    if (isKugou) patchAccount({ kugouCookieBusy: false });
    else patchAccount({ qqCookieBusy: false });
    if (saveBtn) saveBtn.classList.remove('busy');
  }
}

export async function submitNeteaseCookieLogin() {
  if (root.qqCookieBusy) return;
  var input = document.getElementById('qq-cookie-input');
  var statusEl = document.getElementById('qr-status');
  var saveBtn = document.getElementById('qq-cookie-save-btn');
  var cookie = input ? input.value.trim() : '';
  if (!cookie) {
    if (statusEl) { statusEl.textContent = loginText('login_paste_netease_cookie'); statusEl.className = 'fail'; }
    return;
  }
  patchAccount({ qqCookieBusy: true });
  if (saveBtn) saveBtn.classList.add('busy');
  if (statusEl) { statusEl.textContent = loginText('login_saving_netease_session'); statusEl.className = 'preview'; }
  try {
    var info = await root.apiJson('/api/login/cookie', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cookie: cookie })
    });
    if (!info || !info.loggedIn) throw new Error(root.backendText(info, null, loginText('login_netease_session_unavailable')));
    patchAccount({ loginStatus: info });
    patchAccount({ activeAccountProvider: 'netease' });
    patchAccount({ neteaseManualCookieOpen: false });
    if (input) input.value = '';
    root.renderUserBtn();
    root.refreshUserPlaylists(true);
    root.loadHomeDiscover(true);
    if (statusEl) { statusEl.textContent = loginText('netease_saved', '网易云会话已保存'); statusEl.className = 'scan'; }
    offerLoginCookieExport('netease', info);
    setTimeout(function () {
      closeLoginModal();
      root.showToast(loginText('netease_loggedin', '网易云已登录: ') + (info.nickname || info.userId || ''));
    }, 420);
  } catch (e) {
    if (statusEl) { statusEl.textContent = e && e.message ? e.message : loginText('login_netease_session_save_failed'); statusEl.className = 'fail'; }
  } finally {
    patchAccount({ qqCookieBusy: false });
    if (saveBtn) saveBtn.classList.remove('busy');
    updateLoginProviderUi();
  }
}

export function toggleQQCookiePanel() {
  if (root.loginProvider === 'spotify') return;
  setManualCookieOpenForProvider(root.loginProvider, !isManualCookieOpenForProvider(root.loginProvider));
  updateLoginProviderUi();
}

export function openQishuiPublicSearch() {
  closeLoginModal();
  if (typeof root.setSearchMode === 'function') root.setSearchMode('qishui');
  var input = document.getElementById('search-input');
  if (input) {
    setTimeout(function () {
      try { input.focus({ preventScroll: true }); } catch (e) { try { input.focus(); } catch (_) { } }
    }, 60);
  }
  root.showToast(loginText('login_qishui_search_match'));
}
