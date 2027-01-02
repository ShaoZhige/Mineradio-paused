// 扫码登录轮询：二维码刷新、轮询启停（网易云 / 汽水音乐世代计数）、结果判定
// （原 08-account/03-login-modal-flows.js；Phase 3 第 4 项拆分为 features/account/login-modal/）。
//
// 约定：原顶层可变 var 收进 state.js 的 S；classic / store 全局一律经 root 取；
// 跨模块调用走同目录 import，被 classic 与 index.html 引用的入口由 legacy/bridge.js 统一挂回 window。
import { S, loginText, isLoginRefreshCurrent } from './state.js';
import { markLoginWorkflowConnected } from './workflow-graph.js';
import { offerLoginCookieExport, closeLoginModal } from './modal.js';
import { appleMusicLoginStatusText, refreshAppleMusicLoginStatus } from './apple-music.js';
import { spotifyLoginStatusText, updateLoginProviderUi } from './provider-ui.js';
import { patchAccount } from '../../../store/account.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export async function refreshQr() {
  stopQrPoll();
  updateLoginProviderUi();
  var refreshProvider = root.loginProvider;
  var refreshSeq = ++S.loginRefreshRequestSeq;
  if (root.loginProvider === 'spotify') {
    patchAccount({ qrKey: null });
    var spotifyStatus = document.getElementById('qr-status');
    var spotifyImg = document.getElementById('qr-img');
    if (spotifyImg) spotifyImg.src = '';
    var spotifyInfo = await root.refreshSpotifyLoginStatus();
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    updateLoginProviderUi();
    if (spotifyStatus) {
      spotifyStatus.textContent = spotifyLoginStatusText(spotifyInfo);
      spotifyStatus.className = 'preview';
    }
    return;
  }
  if (root.loginProvider === 'applemusic') {
    patchAccount({ qrKey: null });
    var appleMusicImg = document.getElementById('qr-img');
    if (appleMusicImg) appleMusicImg.src = '';
    var appleMusicInfo = await refreshAppleMusicLoginStatus(true);
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    updateLoginProviderUi();
    var appleMusicStatusEl = document.getElementById('qr-status');
    if (appleMusicStatusEl) {
      appleMusicStatusEl.textContent = appleMusicLoginStatusText(appleMusicInfo);
      appleMusicStatusEl.className = 'preview';
    }
    return;
  }
  if (root.loginProvider === 'qishui') {
    patchAccount({ qrKey: null });
    var qishuiStatus = document.getElementById('qr-status');
    var qishuiImg = document.getElementById('qr-img');
    if (qishuiImg) qishuiImg.src = '';
    patchAccount({ qishuiOAuthBusy: true });
    updateLoginProviderUi();
    try {
      var qishuiQr = await root.apiJson('/api/qishui/login/qrcode?t=' + Date.now());
      if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
      if (!qishuiQr || !qishuiQr.token || !qishuiQr.qrcode) {
        throw new Error(root.backendText(qishuiQr, null, loginText('login_qishui_qr_generate_failed')));
      }
      patchAccount({ qrKey: qishuiQr.token });
      if (qishuiImg) {
        qishuiImg.src = qishuiQr.qrcode;
        qishuiImg.alt = loginText('login_qishui_qr_title');
      }
      if (qishuiStatus) {
        qishuiStatus.textContent = loginText('login_scan_douyin_confirm');
        qishuiStatus.className = '';
      }
      startQrPoll();
    } catch (e) {
      if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
      if (qishuiStatus) {
        qishuiStatus.textContent = loginText('error_prefix', '出错: ') + (e && e.message ? e.message : e);
        qishuiStatus.className = 'fail';
      }
    } finally {
      patchAccount({ qishuiOAuthBusy: false });
      if (isLoginRefreshCurrent(refreshProvider, refreshSeq)) updateLoginProviderUi();
      if (qishuiStatus && root.qrKey && isLoginRefreshCurrent(refreshProvider, refreshSeq)) {
        qishuiStatus.textContent = loginText('login_scan_douyin_confirm');
        qishuiStatus.className = '';
      }
    }
    return;
  }
  if (root.loginProvider === 'qq') {
    patchAccount({ qrKey: null });
    var qqStatus = document.getElementById('qr-status');
    var qqImg = document.getElementById('qr-img');
    if (qqImg) qqImg.src = '';
    var info = await root.refreshQQVipStatusNow('login-panel');
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    if (qqStatus) {
      qqStatus.textContent = root.qqLoginStatusText(info);
      qqStatus.className = 'preview';
    }
    return;
  }
  if (root.loginProvider === 'kugou') {
    patchAccount({ qrKey: null });
    var kugouStatus = document.getElementById('qr-status');
    var kugouImg = document.getElementById('qr-img');
    if (kugouImg) kugouImg.src = '';
    var kugouInfo = await root.refreshKugouLoginStatus();
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    if (kugouStatus) {
      kugouStatus.textContent = kugouInfo && kugouInfo.loggedIn ? (loginText('login_kugou_session_saved_prefix') + (kugouInfo.nickname || '')) : loginText('login_kugou_click_login_hint');
      kugouStatus.className = 'preview';
    }
    return;
  }
  if (window.desktopWindow && typeof window.desktopWindow.openNeteaseMusicLogin === 'function') {
    patchAccount({ qrKey: null });
    var neImg = document.getElementById('qr-img');
    var neStatus = document.getElementById('qr-status');
    if (neImg) neImg.src = '';
    if (neStatus) {
      neStatus.textContent = root.loginStatus.loggedIn ? (loginText('saved_netease_session', '已保存网易云会话') + ' · ' + (root.loginStatus.nickname || '')) : loginText('click_web_netease', '点击“网页登录”打开网易云官方窗口');
      neStatus.className = 'preview';
    }
    return;
  }
  try {
    var k = await root.apiJson('/api/login/qr/key');
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    if (!k.key) throw new Error(loginText('login_get_key_failed'));
    patchAccount({ qrKey: k.key });
    var q = await root.apiJson('/api/login/qr/create?key=' + encodeURIComponent(root.qrKey));
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    if (!q.img) throw new Error(loginText('login_qr_generate_failed'));
    document.getElementById('qr-img').src = q.img;
    document.getElementById('qr-status').textContent = loginText('scan_netease_app', '请使用网易云音乐 App 扫码');
    startQrPoll();
  } catch (e) {
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    document.getElementById('qr-status').textContent = loginText('error_prefix', '出错: ') + e.message;
    document.getElementById('qr-status').className = 'fail';
  }
}

export function startQrPoll() {
  if (root.qrPollTimer) {
    clearInterval(root.qrPollTimer);
    clearTimeout(root.qrPollTimer);
  }
  if (root.loginProvider === 'qishui') {
    var generation = root.qishuiQrPollGeneration;
    patchAccount({ qrPollTimer: setTimeout(function () { pollQishuiQr(generation); }, 1200) });
    return;
  }
  patchAccount({ qrPollTimer: setInterval(checkQr, 2000) });
}

export function stopQrPoll() {
  if (root.qrPollTimer) {
    clearInterval(root.qrPollTimer);
    clearTimeout(root.qrPollTimer);
    patchAccount({ qrPollTimer: null });
  }
  patchAccount({ qishuiQrPollGeneration: root.qishuiQrPollGeneration + 1 });
  patchAccount({ qishuiQrPollBusy: false });
}

export function scheduleQishuiQrPoll(generation, delay) {
  if (generation !== root.qishuiQrPollGeneration || root.loginProvider !== 'qishui' || !root.qrKey) return;
  if (root.qrPollTimer) clearTimeout(root.qrPollTimer);
  patchAccount({ qrPollTimer: setTimeout(function () { pollQishuiQr(generation); }, Math.max(1000, Number(delay) || 4500)) });
}

export async function pollQishuiQr(generation) {
  if (generation !== root.qishuiQrPollGeneration || root.loginProvider !== 'qishui' || !root.qrKey || root.qishuiQrPollBusy) return;
  patchAccount({ qishuiQrPollBusy: true });
  var statusEl = document.getElementById('qr-status');
  var nextDelay = 4500;
  try {
    var result = await root.apiJson('/api/qishui/login/check?token=' + encodeURIComponent(root.qrKey) + '&t=' + Date.now());
    if (generation !== root.qishuiQrPollGeneration || root.loginProvider !== 'qishui') return;
    if (result && result.loggedIn) {
      stopQrPoll();
      patchAccount({ qishuiLoginStatus: root.normalizeQishuiLoginStatus(result) });
      patchAccount({ activeAccountProvider: 'qishui' });
      markLoginWorkflowConnected('qishui');
      root.renderUserBtn();
      if (statusEl) {
        statusEl.textContent = loginText('login_success', '登录成功！');
        statusEl.className = 'scan';
      }
      await root.refreshUserPlaylists(true);
      root.loadHomeDiscover(true);
      setTimeout(function () {
        closeLoginModal();
        root.showToast(loginText('login_qishui_logged_in_prefix') + (root.qishuiLoginStatus.nickname || root.qishuiLoginStatus.userId || ''));
      }, 450);
      return;
    }
    var code = Number(result && (result.errorCode || result.error_code) || 0);
    var qrStatus = String(result && result.status || 'waiting');
    if (code === 2 || qrStatus === 'expired' || qrStatus === 'reauth_required' || result && result.reauthRequired) {
      stopQrPoll();
      if (statusEl) {
        statusEl.textContent = result && result.reauthRequired ? loginText('login_status_expired_rescan') : loginText('login_qr_expired_refresh_2');
        statusEl.className = 'fail';
      }
      return;
    }
    if (qrStatus === 'verifying') {
      nextDelay = 8000;
      if (statusEl) {
        statusEl.textContent = loginText('login_scan_confirmed_reverify');
        statusEl.className = 'preview';
      }
    } else if (code === 7 || qrStatus === 'rate_limited') {
      nextDelay = Number(result && result.retryAfterMs) || 60000;
      if (statusEl) {
        statusEl.textContent = loginText('login_rate_limited');
        statusEl.className = 'preview';
      }
    } else if (qrStatus === 'mfa_cancelled') {
      stopQrPoll();
      if (statusEl) {
        statusEl.textContent = loginText('login_2fa_cancelled');
        statusEl.className = 'fail';
      }
      return;
    } else if (statusEl) {
      statusEl.textContent = qrStatus === 'scanned' || qrStatus === '2'
        ? loginText('login_scanned_confirm_phone_2')
        : loginText('login_wait_scan_confirm');
      statusEl.className = qrStatus === 'scanned' || qrStatus === '2' ? 'scan' : '';
    }
  } catch (e) {
    nextDelay = 8000;
    console.warn('Qishui QR check failed:', e);
    if (statusEl) {
      statusEl.textContent = loginText('login_status_check_retry');
      statusEl.className = 'fail';
    }
  } finally {
    patchAccount({ qishuiQrPollBusy: false });
    scheduleQishuiQrPoll(generation, nextDelay);
  }
}

export async function checkQr() {
  if (!root.qrKey) return;
  try {
    var r = await root.apiJson('/api/login/qr/check?key=' + encodeURIComponent(root.qrKey));
    var $st = document.getElementById('qr-status');
    if (r.code === 800) { $st.textContent = loginText('login_qr_expired_refresh'); $st.className = 'fail'; stopQrPoll(); }
    else if (r.code === 801) { $st.textContent = loginText('login_scan_in_app'); $st.className = ''; }
    else if (r.code === 802) { $st.textContent = loginText('login_scanned_confirm_phone'); $st.className = 'scan'; }
    else if (r.code === 803 && (r.loggedIn || r.hasCookie)) {
      $st.textContent = r.pendingProfile ? loginText('login_success_syncing', '登录成功，正在同步账号资料…') : loginText('login_success', '登录成功！'); $st.className = 'scan';
      stopQrPoll();
      patchAccount({ loginStatus: r.loggedIn ? r : Object.assign({}, r, { loggedIn: true, pendingProfile: true, nickname: r.nickname || loginText('login_netease_user') }) });
      patchAccount({ activeAccountProvider: 'netease' });
      root.renderUserBtn();
      setTimeout(async function () {
        var fresh = await root.refreshLoginStatus(true);
        if (!fresh || !fresh.loggedIn) {
          patchAccount({ loginStatus: Object.assign({}, root.loginStatus, { loggedIn: true, pendingProfile: true }) });
          root.renderUserBtn();
          fresh = root.loginStatus;
        }
        closeLoginModal();
        offerLoginCookieExport('netease', fresh);
        root.showToast(loginText('login_welcome_prefix') + (fresh && fresh.nickname ? fresh.nickname : ''));
      }, r.pendingProfile ? 1200 : 500);
    } else if (r.code === 803) {
      $st.textContent = loginText('login_qr_confirmed_no_credential', '扫码已确认，但没有拿到登录凭证，请刷新二维码重试'); $st.className = 'fail';
      stopQrPoll();
    }
  } catch (e) { console.warn(e); }
}
