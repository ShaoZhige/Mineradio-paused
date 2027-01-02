// 登录弹窗右侧抽屉的整块渲染：按当前平台刷新标题 / 说明 / 状态 / 按钮与状态文案
// （原 08-account/03-login-modal-flows.js；Phase 3 第 4 项拆分为 features/account/login-modal/）。
//
// 约定：原顶层可变 var 收进 state.js 的 S；classic / store 全局一律经 root 取；
// 跨模块调用走同目录 import，被 classic 与 index.html 引用的入口由 legacy/bridge.js 统一挂回 window。
import { S, loginText, isManualCookieOpenForProvider, SPOTIFY_REDIRECT_URI } from './state.js';
import { updateLoginNodeGraphUi } from './node-graph.js';
import { appleMusicLoginStatusText, renderAppleMusicSetupWizard, openAppleMusicLogin } from './apple-music.js';
import { renderSpotifySetupWizard, scheduleSpotifySetupAutoCheck, openSpotifyWebLogin, submitSpotifyConfigLogin } from './spotify.js';
import { refreshQr } from './qr.js';
import { openNeteaseWebLogin, openQQWebLogin, openKugouWebLogin, openQishuiWebLogin } from './providers.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function qishuiPublicSearchReady() {
  return !!(root.qishuiLoginStatus && (root.qishuiLoginStatus.searchReady || root.qishuiLoginStatus.publicCatalog));
}

export function qishuiLoginStatusText(info) {
  info = info || root.qishuiLoginStatus || {};
  if (info.reauthRequired) return loginText('login_qishui_expired');
  if (info.stale) return loginText('login_qishui_unavailable');
  if (info.webSession) return loginText('login_qishui_connected');
  return loginText('login_scan_douyin_qr');
}

export function spotifyLoginStatusText(info) {
  info = info || root.spotifyLoginStatus || {};
  if (info.loggedIn) return loginText('login_spotify_connected_prefix_2') + (info.product === 'premium' ? 'Premium' : (info.product ? String(info.product).toUpperCase() : loginText('login_plan_unknown'))) + loginText('login_spotify_syncable_suffix');
  if (info.reauthRequired) return loginText('login_spotify_grant_expired');
  if (info.stale) return loginText('login_spotify_session_expired');
  if (info.localConfigMissing) return loginText('login_spotify_not_connected');
  if (info.oauthConfigured) return loginText('login_spotify_ready_connect');
  if (info.configured || info.searchReady) return loginText('login_spotify_search_ready');
  var missing = info.oauthMissing && info.oauthMissing.length ? (loginText('login_missing_prefix') + info.oauthMissing.join(', ')) : '';
  return loginText('login_spotify_dashboard_hint') + missing;
}

export function updateLoginProviderUi() {
  var meta = root.platformMeta(root.loginProvider);
  var isQQ = root.loginProvider === 'qq';
  var isKugou = root.loginProvider === 'kugou';
  var isQishui = root.loginProvider === 'qishui';
  var isNetease = root.loginProvider === 'netease';
  var isManualCookieProvider = isNetease || isQQ || isKugou;
  var title = document.getElementById('login-modal-title');
  var desc = document.getElementById('login-modal-desc');
  var shell = document.getElementById('qr-shell');
  var st = document.getElementById('qr-status');
  var refreshBtn = document.getElementById('refresh-qr-btn');
  var qqPanel = document.getElementById('qq-cookie-panel');
  var qqCookieToggle = document.getElementById('qq-cookie-toggle-btn');
  var qqCookieInput = document.getElementById('qq-cookie-input');
  var qqCookieNote = qqPanel ? qqPanel.querySelector('.qq-cookie-note') : null;
  var qqCard = document.getElementById('qq-web-login-card');
  var neteaseBtn = document.getElementById('login-provider-netease');
  var qqBtn = document.getElementById('login-provider-qq');
  var kugouBtn = document.getElementById('login-provider-kugou');
  var qishuiBtn = document.getElementById('login-provider-qishui');
  var qqCookieSaveBtn = document.getElementById('qq-cookie-save-btn');
  var canOpenNeteaseWeb = !!(window.desktopWindow && typeof window.desktopWindow.openNeteaseMusicLogin === 'function');
  var canUseQishuiQrLogin = true;
  var qishuiSearchReady = qishuiPublicSearchReady();
  var qishuiBusy = !!(root.qishuiTokenBusy || root.qishuiOAuthBusy);
  var isSpotify = root.loginProvider === 'spotify';
  var isAppleMusic = root.loginProvider === 'applemusic';
  var spotifyBtn = document.getElementById('login-provider-spotify');
  var appleMusicBtn = document.getElementById('login-provider-applemusic');
  var loginDrawer = document.getElementById('login-auth-drawer');
  var loginModalPanel = document.querySelector('#login-modal .dual-login-modal');
  var spotifyWizard = document.getElementById('spotify-setup-wizard');
  var canOpenSpotifyOAuth = !!(window.desktopWindow && typeof window.desktopWindow.openSpotifyMusicLogin === 'function');
  var canOpenAppleMusic = !!(window.desktopWindow && typeof window.desktopWindow.appleMusicRequest === 'function');
  var spotifyBusy = !!(root.spotifyConfigBusy || root.spotifyOAuthBusy);
  if (loginDrawer) loginDrawer.classList.toggle('spotify-mode', isSpotify);
  if (loginModalPanel) loginModalPanel.classList.toggle('spotify-setup-open', isSpotify);
  if (spotifyWizard) spotifyWizard.setAttribute('aria-hidden', isSpotify ? 'false' : 'true');
  if (loginDrawer) loginDrawer.classList.toggle('apple-music-mode', isAppleMusic);
  var appleWizard = document.getElementById('apple-music-wizard');
  if (appleWizard) appleWizard.setAttribute('aria-hidden', isAppleMusic ? 'false' : 'true');
  if (isAppleMusic) renderAppleMusicSetupWizard();
  updateLoginNodeGraphUi();
  if (isAppleMusic) {
    if (neteaseBtn) neteaseBtn.classList.toggle('active', false);
    if (qqBtn) qqBtn.classList.toggle('active', false);
    if (kugouBtn) kugouBtn.classList.toggle('active', false);
    if (qishuiBtn) qishuiBtn.classList.toggle('active', false);
    if (spotifyBtn) spotifyBtn.classList.toggle('active', false);
    if (appleMusicBtn) appleMusicBtn.classList.toggle('active', true);
    if (title) title.textContent = loginText('login_apple_music_title', '登录 Apple Music');
    if (desc) {
      // 苹果对部分账号停用了密码登录，网页端同样报「密码错误」——不是我们的窗口有问题。
      // 这行小字是给用户的自助指引，省得反复重试密码。
      // Apple disabled password sign-in for some accounts and the web page fails identically;
      // the hint points those users at the verification code instead of endless retries.
      desc.innerHTML = loginText('login_apple_music_desc', '在官方 Apple Music 窗口中登录。会话由 Apple 保存，Mineradio 不接触你的密码。')
        + '<span class="login-am-signin-hint">'
        + loginText('login_apple_music_password_hint', '密码登录对部分账号已被 Apple 停用：若提示密码错误，请改用手机号验证码登录。')
        + '</span>';
    }
    if (shell) {
      shell.classList.add('web-login-preview');
      shell.classList.remove('qq-preview', 'netease-preview');
    }
    if (qqPanel) qqPanel.classList.remove('show', 'spotify-guide-panel');
    if (qqCookieToggle) qqCookieToggle.classList.remove('show');
    if (qqCard) {
      qqCard.style.display = '';
      qqCard.disabled = S.appleMusicLoginBusy || !canOpenAppleMusic;
      var amMark = qqCard.querySelector('b');
      var amLabel = qqCard.querySelector('span');
      if (amMark) amMark.textContent = 'AM';
      if (amLabel) amLabel.textContent = S.appleMusicLoginBusy
        ? loginText('login_apple_music_waiting', '等待 Apple Music 登录…')
        : (root.appleMusicLoginStatus.loggedIn ? loginText('login_apple_music_reopen', '重新打开 Apple Music 窗口') : loginText('login_apple_music_open', '打开 Apple Music 登录窗口'));
    }
    if (st) {
      st.className = 'preview';
      st.textContent = appleMusicLoginStatusText();
    }
    if (refreshBtn) {
      refreshBtn.disabled = S.appleMusicLoginBusy || !canOpenAppleMusic;
      refreshBtn.textContent = S.appleMusicLoginBusy ? loginText('login_apple_music_waiting', '等待 Apple Music 登录…') : loginText('login_apple_music_connect', '连接 Apple Music');
      refreshBtn.onclick = openAppleMusicLogin;
    }
    updateLoginNodeGraphUi();
    return;
  }
  if (isSpotify) {
    if (neteaseBtn) neteaseBtn.classList.toggle('active', false);
    if (qqBtn) qqBtn.classList.toggle('active', false);
    if (kugouBtn) kugouBtn.classList.toggle('active', false);
    if (qishuiBtn) qishuiBtn.classList.toggle('active', false);
    if (spotifyBtn) spotifyBtn.classList.toggle('active', true);
    if (appleMusicBtn) appleMusicBtn.classList.toggle('active', false);
    if (title) title.textContent = loginText('login_connect_spotify');
    if (desc) desc.innerHTML = canOpenSpotifyOAuth
      ? loginText('login_spotify_client_id_hint')
      : loginText('login_no_desktop_bridge');
    if (shell) {
      shell.classList.add('web-login-preview');
      shell.classList.remove('qq-preview', 'netease-preview');
    }
    if (qqPanel) {
      qqPanel.classList.add('show', 'spotify-guide-panel');
    }
    if (qqCookieToggle) qqCookieToggle.classList.remove('show');
    if (qqCookieInput) qqCookieInput.placeholder = root.spotifyLoginStatus.oauthConfigured
      ? loginText('login_client_id_saved')
      : loginText('login_paste_spotify_client_id');
    if (qqCookieNote) qqCookieNote.innerHTML =
      loginText('login_spotify_guide_title_html') +
      '<div class="spotify-guide-steps">' +
        loginText('login_step1_create_app_html') +
        loginText('login_step2_redirect_prefix_html') + SPOTIFY_REDIRECT_URI + '</code></span>' +
        loginText('login_step3_copy_id_html') +
      '</div>' +
      '<div class="spotify-guide-actions">' +
        loginText('login_open_dashboard_btn_html') +
        loginText('login_copy_callback_btn_html') +
        loginText('login_pkce_note_html') +
      '</div>';
    if (qqCookieSaveBtn) {
      qqCookieSaveBtn.disabled = spotifyBusy;
      qqCookieSaveBtn.textContent = root.spotifyConfigBusy ? loginText('login_saving') : (root.spotifyOAuthBusy ? loginText('login_wait_authorize') : loginText('login_save_and_authorize'));
    }
    if (qqCard) {
      qqCard.style.display = '';
      qqCard.disabled = spotifyBusy || !canOpenSpotifyOAuth || !root.spotifyLoginStatus.oauthConfigured;
      var spCardMark = qqCard.querySelector('b');
      var spCardLabel = qqCard.querySelector('span');
      if (spCardMark) spCardMark.textContent = 'SP';
      if (spCardLabel) spCardLabel.textContent = root.spotifyOAuthBusy ? loginText('login_wait_spotify_auth') : (root.spotifyLoginStatus.oauthConfigured ? loginText('login_open_spotify_auth') : loginText('login_save_client_id_first'));
    }
    if (st) {
      st.className = 'preview';
      st.textContent = spotifyLoginStatusText();
    }
    if (refreshBtn) {
      refreshBtn.disabled = spotifyBusy || !canOpenSpotifyOAuth;
      refreshBtn.textContent = root.spotifyConfigBusy ? loginText('login_saving') : (root.spotifyOAuthBusy ? loginText('login_wait_authorize') : (root.spotifyLoginStatus.oauthConfigured ? loginText('login_connect_spotify') : loginText('login_save_and_authorize')));
      refreshBtn.onclick = root.spotifyLoginStatus.oauthConfigured ? openSpotifyWebLogin : submitSpotifyConfigLogin;
    }
    renderSpotifySetupWizard();
    scheduleSpotifySetupAutoCheck();
    updateLoginNodeGraphUi();
    return;
  }
  if (qqPanel) qqPanel.classList.remove('spotify-guide-panel');
  if (spotifyBtn) spotifyBtn.classList.toggle('active', false);
  if (appleMusicBtn) appleMusicBtn.classList.toggle('active', false);
  if (neteaseBtn) neteaseBtn.classList.toggle('active', root.loginProvider === 'netease');
  if (qqBtn) qqBtn.classList.toggle('active', isQQ);
  if (kugouBtn) kugouBtn.classList.toggle('active', isKugou);
  if (qishuiBtn) qishuiBtn.classList.toggle('active', isQishui);
  if (title) title.textContent = isQishui ? loginText('login_scan_qishui_music') : (loginText('scan_qr_login', '扫码登录') + meta.label);
  if (desc) desc.innerHTML = isQQ
    ? loginText('qq_scan_desc', '打开 <b>QQ 音乐官方网页登录窗口</b> 扫码，成功后会自动同步账号会话。')
    : (isKugou
      ? loginText('login_kugou_web_hint')
    : (isQishui
      ? loginText('login_qishui_scan_hint')
    : (canOpenNeteaseWeb
      ? loginText('netease_web_scan_desc', '打开 <b>网易云音乐官方网页登录窗口</b> 扫码，避开接口二维码风控；成功后会自动同步账号会话。')
      : loginText('netease_app_scan_desc', '使用 <b>网易云音乐 App</b> 扫码，可同步歌单、红心与播客。'))));
  var manualCookieOpen = isManualCookieOpenForProvider(root.loginProvider);
  if (shell) {
    var useWebPreview = isQQ || isKugou || (isNetease && (canOpenNeteaseWeb || manualCookieOpen));
    shell.classList.toggle('web-login-preview', useWebPreview);
    shell.classList.toggle('qq-preview', isQQ);
    shell.classList.toggle('netease-preview', isNetease && canOpenNeteaseWeb);
  }
  if (qqPanel) qqPanel.classList.toggle('show', isManualCookieProvider && manualCookieOpen);
  if (qqCookieToggle) {
    qqCookieToggle.classList.toggle('show', isManualCookieProvider);
    qqCookieToggle.textContent = manualCookieOpen ? loginText('collapse_import', '收起导入') : loginText('login_cookie_import');
  }
  if (qqCookieInput) qqCookieInput.placeholder = isKugou ? 'KuGoo=...; token=...; userid=...; kg_mid=...' : (isNetease ? 'MUSIC_U=...; __csrf=...' : 'uin=...; qqmusic_key=...; qm_keyst=...');
  if (qqCookieNote) qqCookieNote.textContent = isKugou ? loginText('login_import_kugou_desc') : (isNetease ? loginText('login_import_netease_desc') : loginText('login_cookie_hint', '从 y.qq.com 的登录会话导入。'));
  if (qqCookieSaveBtn) qqCookieSaveBtn.textContent = loginText('login_save_cookie');
  if (qqCard) {
    qqCard.style.display = '';
    qqCard.disabled = isQishui ? (qishuiBusy || !canUseQishuiQrLogin) : (isQQ ? !!root.qqWebLoginBusy : (isKugou ? !!root.kugouWebLoginBusy : !!root.neteaseWebLoginBusy));
    var cardMark = qqCard.querySelector('b');
    var cardLabel = qqCard.querySelector('span');
    if (cardMark) cardMark.textContent = isQQ ? 'QQ' : (isKugou ? 'KG' : (isQishui ? 'QS' : 'NE'));
    if (cardLabel) cardLabel.textContent = isQQ
      ? (root.qqWebLoginBusy ? loginText('wait_scan_confirm', '等待扫码确认') : (root.qqLoginStatus.loggedIn ? loginText('login_reopen_sync_vip') : loginText('login_open_qq_window', '打开官方扫码窗口')))
      : (isKugou ? (root.kugouWebLoginBusy ? loginText('login_wait_confirm') : loginText('open_login_window', '打开官方登录窗口')) : (isQishui ? (root.qishuiOAuthBusy ? loginText('login_generating_qr') : loginText('login_scan_qishui')) : (root.neteaseWebLoginBusy ? loginText('wait_scan_confirm', '等待扫码确认') : loginText('open_login_window', '打开官方登录窗口'))));
  }
  if (st) {
    st.className = isManualCookieProvider ? 'preview' : '';
    st.textContent = isQQ
      ? root.qqLoginStatusText(root.qqLoginStatus)
      : (isKugou
        ? (root.kugouLoginStatus.loggedIn ? (loginText('login_kugou_session_saved_prefix') + (root.kugouLoginStatus.nickname || '')) : loginText('login_kugou_click_login_hint'))
        : (isQishui
          ? qishuiLoginStatusText()
        : (canOpenNeteaseWeb ? loginText('click_web_netease', '点击“网页登录”打开网易云官方窗口') : loginText('login_generating_qr', '正在生成二维码…'))));
  }
  if (refreshBtn) {
    refreshBtn.disabled = isQishui ? (qishuiBusy || !canUseQishuiQrLogin) : (isQQ ? !!root.qqWebLoginBusy : (isKugou ? !!root.kugouWebLoginBusy : !!root.neteaseWebLoginBusy));
    var qqNeedsAuthRefresh = isQQ && root.qqLoginStatus.loggedIn && (
      root.qqLoginStatus.authorizationIncomplete ||
      root.qqLoginStatus.playbackKeyReady === false
    );
    var qqNeedsMembershipSync = isQQ && typeof root.qqMembershipNeedsSync === 'function' && root.qqMembershipNeedsSync(root.qqLoginStatus);
    refreshBtn.textContent = isQishui ? (root.qishuiOAuthBusy ? loginText('login_generating') : loginText('refresh_qr', '刷新二维码')) : (isQQ ? (root.qqWebLoginBusy ? loginText('wait_scan', '等待扫码…') : (qqNeedsAuthRefresh ? loginText('login_reauthorize') : (qqNeedsMembershipSync ? loginText('login_sync_vip') : (root.qqLoginStatus.loggedIn ? loginText('login_refresh_status') : loginText('scan_qr_login', '扫码登录'))))) : (isKugou ? (root.kugouWebLoginBusy ? loginText('login_waiting') : loginText('login', '登录')) : (canOpenNeteaseWeb ? (root.neteaseWebLoginBusy ? loginText('wait_scan', '等待扫码…') : loginText('web_login', '网页登录')) : loginText('refresh_qr', '刷新二维码'))));
    refreshBtn.onclick = isQishui ? openQishuiWebLogin : (isQQ ? (qqNeedsAuthRefresh ? openQQWebLogin : (root.qqLoginStatus.loggedIn ? refreshQr : openQQWebLogin)) : (isKugou ? openKugouWebLogin : (canOpenNeteaseWeb ? openNeteaseWebLogin : refreshQr)));
  }
  updateLoginNodeGraphUi();
}
