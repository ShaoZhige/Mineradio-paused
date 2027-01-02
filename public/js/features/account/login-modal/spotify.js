// Spotify 接入向导：Client ID 保存、回调检测、自检与限流退避、授权窗口
// （原 08-account/03-login-modal-flows.js；Phase 3 第 4 项拆分为 features/account/login-modal/）。
//
// 约定：原顶层可变 var 收进 state.js 的 S；classic / store 全局一律经 root 取；
// 跨模块调用走同目录 import，被 classic 与 index.html 引用的入口由 legacy/bridge.js 统一挂回 window。
import { S, loginText, SPOTIFY_DEVELOPER_DASHBOARD_URL, SPOTIFY_REDIRECT_URI } from './state.js';
import { markLoginWorkflowConnected } from './workflow-graph.js';
import { updateLoginProviderUi } from './provider-ui.js';
import { patchAccount } from '../../../store/account.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function parseSpotifyConfigInput(text) {
  text = String(text || '').trim();
  if (!text) return {};
  var parsed = null;
  if (/^\s*\{/.test(text)) {
    try { parsed = JSON.parse(text); } catch (e) { parsed = null; }
  }
  if (parsed && typeof parsed === 'object') {
    var source = parsed.spotify && typeof parsed.spotify === 'object' ? parsed.spotify : parsed;
    return {
      clientId: source.clientId || source.client_id || source.id || '',
      redirectUri: source.redirectUri || source.redirect_uri || source.callbackUrl || source.callback_url || '',
      market: source.market || source.country || '',
      scope: source.scope || source.scopes || ''
    };
  }
  var payload = {};
  var loose = [];
  text.split(/[\r\n;]+/).forEach(function (part) {
    part = String(part || '').trim();
    if (!part) return;
    var pair = part.match(/^([A-Za-z0-9_\-\s]+)\s*[:=]\s*(.+)$/);
    if (!pair) {
      loose.push(part);
      return;
    }
    var key = pair[1].toLowerCase().replace(/[\s_-]+/g, '');
    var value = pair[2].trim();
    if (key === 'clientid' || key === 'spotifyclientid' || key === 'id') payload.clientId = value;
    else if (key === 'redirecturi' || key === 'callbackurl' || key === 'callback') payload.redirectUri = value;
    else if (key === 'market' || key === 'country') payload.market = value;
    else if (key === 'scope' || key === 'scopes') payload.scope = value;
  });
  if (!payload.clientId && loose.length) payload.clientId = loose[0];
  return payload;
}

export async function openSpotifyDeveloperDashboard() {
  try {
    var api = window.desktopWindow;
    if (api && typeof api.openUpdatePage === 'function') await api.openUpdatePage(SPOTIFY_DEVELOPER_DASHBOARD_URL);
    else window.open(SPOTIFY_DEVELOPER_DASHBOARD_URL, '_blank');
  } catch (e) { }
  root.showToast(loginText('login_spotify_dashboard_opened'));
}

export async function copySpotifyRedirectUri() {
  var ok = false;
  try {
    var api = window.desktopWindow;
    if (api && typeof api.copyText === 'function') {
      var res = await Promise.resolve(api.copyText(SPOTIFY_REDIRECT_URI));
      ok = !res || res.ok !== false;
    }
  } catch (e) { ok = false; }
  if (!ok && navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
    try {
      await navigator.clipboard.writeText(SPOTIFY_REDIRECT_URI);
      ok = true;
    } catch (e) { ok = false; }
  }
  if (!ok) {
    var helper = document.createElement('textarea');
    helper.value = SPOTIFY_REDIRECT_URI;
    helper.setAttribute('readonly', 'readonly');
    helper.style.position = 'fixed';
    helper.style.left = '-9999px';
    document.body.appendChild(helper);
    helper.select();
    try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
    document.body.removeChild(helper);
  }
  root.showToast(ok ? loginText('login_callback_copied') : loginText('login_copy_callback_failed'));
}

export function spotifySetupCurrentStep() {
  var configReady = !!(root.spotifyLoginStatus && root.spotifyLoginStatus.oauthConfigured);
  var loggedIn = !!(root.spotifyLoginStatus && root.spotifyLoginStatus.loggedIn);
  if (!configReady) return 1;
  // 回调检测不再当门禁。它只是一次"端口有没有被别人占"的排查，内置客户端根本不需要登记回调；
  // 把它设成前置条件的结果是：配置已就绪，但「授权登录」卡片被锁成灰的（opacity .52），
  // 用户看到的正是"让我去登录，可按钮点不动"。
  // Callback probing is diagnostics, not a gate. With the bundled client there is nothing to
  // register, so requiring a manual probe first only greys out the authorize card.
  if (!loggedIn) return 3;
  return 4;
}

export function spotifySetupCallbackStepDone() {
  if (S.spotifySetupCallbackReady) return true;
  if (root.spotifyLoginStatus && root.spotifyLoginStatus.loggedIn) return true;
  return !!(root.spotifyLoginStatus && root.spotifyLoginStatus.redirectValid);
}

export function setSpotifySetupOverall(message, kind) {
  var node = document.getElementById('spotify-setup-overall');
  if (!node) return;
  node.textContent = message || loginText('login_spotify_auto_detect_hint');
  node.className = 'spotify-setup-overall' + (kind ? (' ' + kind) : '');
}

export function setSpotifySetupAuthUrl(url) {
  S.spotifySetupAuthUrl = String(url || '');
  var row = document.getElementById('spotify-setup-auth-url');
  var text = document.getElementById('spotify-setup-auth-url-text');
  if (!row || !text) return;
  if (!S.spotifySetupAuthUrl) {
    row.hidden = true;
    text.textContent = '';
    text.removeAttribute('title');
    return;
  }
  text.textContent = S.spotifySetupAuthUrl;
  text.title = S.spotifySetupAuthUrl;
  row.hidden = false;
}

export function copySpotifySetupAuthUrl() {
  if (!S.spotifySetupAuthUrl) return;
  var clipboard = navigator.clipboard;
  if (!clipboard || typeof clipboard.writeText !== 'function') {
    root.showToast(loginText('login_copy_callback_failed'));
    return;
  }
  clipboard.writeText(S.spotifySetupAuthUrl).then(function () {
    root.showToast(loginText('login_spotify_auth_url_copied'));
  }, function () {
    root.showToast(loginText('login_copy_callback_failed'));
  });
}

export function spotifySetupEscapeHtml(value) {
  return String(value == null ? '' : value).replace(/[&<>"']/g, function (char) {
    return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[char];
  });
}

export function renderSpotifySetupChecks() {
  var list = document.getElementById('spotify-setup-check-list');
  if (!list) return;
  var checks = S.spotifySetupDiagnostics && Array.isArray(S.spotifySetupDiagnostics.checks)
    ? S.spotifySetupDiagnostics.checks.filter(function (check) {
      return ['profile', 'scopes', 'library', 'playlists'].indexOf(check && check.id) >= 0;
    })
    : [];
  if (!checks.length) {
    list.innerHTML = loginText('login_spotify_setup_checks_html');
    return;
  }
  list.innerHTML = checks.map(function (check) {
    var title = spotifySetupEscapeHtml(check && check.title || loginText('login_api'));
    var message = spotifySetupEscapeHtml(check && check.message || '');
    return '<span class="spotify-setup-check ' + (check && check.ok ? 'ok' : 'fail') + '" title="' + message + '">' + title + '</span>';
  }).join('');
}

export function renderSpotifySetupWizard() {
  var wizard = document.getElementById('spotify-setup-wizard');
  if (!wizard) return;
  var configReady = !!(root.spotifyLoginStatus && root.spotifyLoginStatus.oauthConfigured);
  var loggedIn = !!(root.spotifyLoginStatus && root.spotifyLoginStatus.loggedIn);
  var diagnosticsReady = !!(S.spotifySetupDiagnostics && S.spotifySetupDiagnostics.ready);
  // 限流不是"正在检测"，卡片角标要说实话，否则界面看起来就是卡死在进行中。
  // Throttled is not "checking": the badge must say so, otherwise it reads as a frozen spinner.
  var rateLimitedNow = !!(S.spotifySetupDiagnostics && S.spotifySetupDiagnostics.rateLimited);
  var currentStep = spotifySetupCurrentStep();
  var completed = {
    1: configReady,
    2: spotifySetupCallbackStepDone(),
    3: loggedIn,
    4: diagnosticsReady
  };
  [1, 2, 3, 4].forEach(function (step) {
    var card = document.getElementById('spotify-setup-step-' + step);
    var progress = document.querySelector('[data-spotify-progress="' + step + '"]');
    var state = document.querySelector('[data-spotify-step-state="' + step + '"]');
    var locked = step > currentStep && !completed[step];
    if (card) {
      card.classList.toggle('is-complete', !!completed[step]);
      card.classList.toggle('is-active', step === currentStep && !completed[step]);
      card.classList.toggle('is-locked', !!locked);
    }
    if (progress) {
      progress.classList.toggle('complete', !!completed[step]);
      progress.classList.toggle('current', step === currentStep && !completed[step]);
    }
    if (state) {
      if (completed[step]) state.textContent = loginText('login_passed');
      else if (locked) state.textContent = loginText('login_wait_previous_step');
      else if (S.spotifySetupBusy) state.textContent = loginText('login_checking');
      else if (rateLimitedNow && step === 4) state.textContent = loginText('login_spotify_rate_limited_short');
      else state.textContent = loginText('login_in_progress');
    }
  });
  var input = document.getElementById('spotify-setup-client-id');
  if (input && !input.value && root.spotifyLoginStatus && root.spotifyLoginStatus.clientId) input.value = root.spotifyLoginStatus.clientId;
  var redirectUri = root.spotifyLoginStatus && root.spotifyLoginStatus.redirectUri || SPOTIFY_REDIRECT_URI;
  var redirect = document.getElementById('spotify-setup-redirect-uri');
  if (redirect) redirect.textContent = redirectUri;
  // 第一步也要显示回调地址：用户在开发者后台填的就是它，不必往下滚到第二步去抄。
  // Step 1 shows the redirect URI too, since that is what the dashboard form asks for.
  var redirectHint = document.getElementById('spotify-setup-redirect-hint');
  if (redirectHint) redirectHint.textContent = redirectUri;
  var saveButton = document.getElementById('spotify-setup-save-client');
  var callbackButton = document.getElementById('spotify-setup-check-callback');
  var authButton = document.getElementById('spotify-setup-authorize');
  var diagnoseButton = document.getElementById('spotify-setup-diagnose');
  if (saveButton) saveButton.disabled = S.spotifySetupBusy || root.spotifyConfigBusy || root.spotifyOAuthBusy;
  if (callbackButton) callbackButton.disabled = !configReady || S.spotifySetupBusy || root.spotifyOAuthBusy;
  if (authButton) {
    // 内置客户端不需要用户先跑回调检测；按钮始终可用，检测保留为诊断步骤。
    // The bundled client needs no callback preflight; keep the check as diagnostics only.
    authButton.disabled = !configReady || S.spotifySetupBusy || root.spotifyOAuthBusy;
    authButton.textContent = root.spotifyOAuthBusy ? loginText('login_wait_browser_auth') : (loggedIn ? loginText('login_reauthorize_spotify') : loginText('login_open_browser_auth'));
  }
  if (diagnoseButton) diagnoseButton.disabled = !loggedIn || S.spotifySetupBusy || root.spotifyOAuthBusy;
  renderSpotifySetupChecks();
}

export async function saveSpotifySetupClientId() {
  if (S.spotifySetupBusy || root.spotifyConfigBusy || root.spotifyOAuthBusy) return;
  var input = document.getElementById('spotify-setup-client-id');
  var clientId = String(input && input.value || '').replace(/\s+/g, '').trim();
  if (!clientId) {
    setSpotifySetupOverall(loginText('login_paste_dashboard_id'), 'fail');
    if (input) input.focus();
    return;
  }
  patchAccount({ spotifyConfigBusy: true });
  S.spotifySetupBusy = true;
  setSpotifySetupOverall(loginText('login_saving_verifying_client_id'));
  renderSpotifySetupWizard();
  try {
    var info = await root.apiJson('/api/spotify/config', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ clientId: clientId, redirectUri: SPOTIFY_REDIRECT_URI }),
      // 后端会顺带刷新一次登录态（有令牌时会回源 Spotify）。必须设超时，
      // 否则网络半通时按钮会永远停在"检测中"且再也点不动。
      // The backend re-checks the session (hitting Spotify when a token exists). A timeout is
      // mandatory: on a half-broken network the button would spin in "checking" forever.
      timeoutMs: 25000
    });
    if (!info || info.ok === false || info.error) throw new Error(root.backendText(info, null, loginText('login_client_id_save_failed')));
    patchAccount({ spotifyLoginStatus: root.normalizeSpotifyLoginStatus(info) });
    // 这条路径不经过 refreshSpotifyLoginStatus，缓存要在这里单独更新，否则"刚授权完"的状态
    // 只活在当前进程里，下次启动又要等一次网络往返。
    // This path bypasses refreshSpotifyLoginStatus, so the display cache is updated here; otherwise
    // a session established right now would not survive to the next launch.
    root.rememberProviderLoginStatus('spotify', root.spotifyLoginStatus);
    S.spotifySetupCallbackReady = false;
    S.spotifySetupDiagnostics = null;
    setSpotifySetupOverall(loginText('login_client_id_format_ok'), 'success');
  } catch (error) {
    setSpotifySetupOverall(spotifyCheckTimeoutText(error) || (error && error.message) || loginText('login_client_id_save_failed'), 'fail');
  } finally {
    patchAccount({ spotifyConfigBusy: false });
    S.spotifySetupBusy = false;
    // 关键：这一步必须显式重绘向导。只调 updateLoginProviderUi() 时，卡片右上角的
    // 状态字会停留在上一次渲染（趁 busy=true 写的"检测中…"），用户看到的就是卡死。
    // Redraw the wizard explicitly. Relying on updateLoginProviderUi() alone left the card
    // badge frozen at the last render — the one written while busy was still true.
    renderSpotifySetupWizard();
    updateLoginProviderUi();
  }
}

export function spotifyCheckTimeoutText(error) {
  if (!error || (error.name !== 'AbortError' && !/aborted/i.test(String(error.message || '')))) return '';
  return loginText('login_spotify_check_timeout');
}

export async function verifySpotifySetupCallback(silent) {
  if (S.spotifySetupBusy || root.spotifyOAuthBusy) return false;
  var api = window.desktopWindow;
  if (!api || typeof api.verifySpotifyMusicSetup !== 'function') {
    S.spotifySetupCallbackReady = false;
    setSpotifySetupOverall(loginText('login_not_desktop_env'), 'fail');
    renderSpotifySetupWizard();
    return false;
  }
  S.spotifySetupBusy = true;
  if (!silent) setSpotifySetupOverall(loginText('login_checking_callback'));
  renderSpotifySetupWizard();
  try {
    var result = await api.verifySpotifyMusicSetup();
    S.spotifySetupCallbackReady = !!(result && result.ok && result.callbackReady);
    setSpotifySetupOverall(result && result.message || (S.spotifySetupCallbackReady ? loginText('login_callback_check_passed') : loginText('login_local_callback_check_failed')), S.spotifySetupCallbackReady ? 'success' : 'fail');
    return S.spotifySetupCallbackReady;
  } catch (error) {
    S.spotifySetupCallbackReady = false;
    setSpotifySetupOverall(spotifyCheckTimeoutText(error) || (error && error.message) || loginText('login_local_callback_check_failed'), 'fail');
    return false;
  } finally {
    S.spotifySetupBusy = false;
    renderSpotifySetupWizard();
  }
}

export async function runSpotifySetupDiagnostics(force) {
  if (S.spotifySetupBusy) return S.spotifySetupDiagnostics;
  S.spotifySetupBusy = true;
  setSpotifySetupOverall(loginText('login_spotify_verify_profile'));
  renderSpotifySetupWizard();
  try {
    // 自检要串行跑 profile/scopes/library/playlists 四项，后端每项自己带 9 秒超时，
    // 这里给整轮留足余量，但绝不允许无限等待。
    var spotifySetupDiagnosticsResult = await root.apiJson('/api/spotify/setup/diagnostics?t=' + Date.now(), { timeoutMs: 45000 });
    S.spotifySetupDiagnostics = spotifySetupDiagnosticsResult;
    var ready = !!(S.spotifySetupDiagnostics && S.spotifySetupDiagnostics.ready);
    if (S.spotifySetupDiagnostics && S.spotifySetupDiagnostics.rateLimited) {
      // 限流不是失败：后端一个上游请求都没发（冷却中），这里也说清楚是"等一等"，
      // 并排一次重试，而不是让用户以为哪里配错了。
      // Throttling is not a failure: the backend sent zero upstream calls during the cooldown.
      // Say "wait", schedule one retry, and stop implying the setup is wrong.
      var waitSeconds = Number(S.spotifySetupDiagnostics.retryAfterSeconds) || 30;
      setSpotifySetupOverall(spotifyRateLimitWaitText(waitSeconds), 'wait');
      scheduleSpotifyRateLimitRetry(waitSeconds);
      return S.spotifySetupDiagnostics;
    }
    setSpotifySetupOverall(S.spotifySetupDiagnostics && S.spotifySetupDiagnostics.message || (ready ? loginText('login_spotify_all_apis_ok') : loginText('login_some_apis_failed')), ready ? 'success' : 'fail');
    return S.spotifySetupDiagnostics;
  } catch (error) {
    S.spotifySetupDiagnostics = { ready: false, checks: [], message: spotifyCheckTimeoutText(error) || (error && error.message) || loginText('login_spotify_check_failed') };
    setSpotifySetupOverall(S.spotifySetupDiagnostics.message, 'fail');
    return S.spotifySetupDiagnostics;
  } finally {
    S.spotifySetupBusy = false;
    renderSpotifySetupWizard();
  }
}

export function spotifyRateLimitWaitText(seconds, kind) {
  var total = Math.max(1, Math.round(Number(seconds) || 30));
  var minutes = Math.max(1, Math.round(total / 60));
  if (kind === 'authorized') {
    return total >= 90
      ? loginText('login_spotify_authorized_rate_limited_min', undefined, { minutes: minutes })
      : loginText('login_spotify_authorized_rate_limited', undefined, { seconds: total });
  }
  return total >= 90
    ? loginText('login_spotify_rate_limited_wait_min', undefined, { minutes: minutes })
    : loginText('login_spotify_rate_limited_wait', undefined, { seconds: total });
}

export function scheduleSpotifyRateLimitRetry(seconds) {
  if (S.spotifyRateLimitRetryTimer) clearTimeout(S.spotifyRateLimitRetryTimer);
  var baseMs = Math.max(5000, Math.min(1800000, (Number(seconds) || 30) * 1000));
  var delayMs = baseMs + 1000 + Math.floor(Math.random() * 4000);
  S.spotifyRateLimitRetryTimer = setTimeout(function () {
    S.spotifyRateLimitRetryTimer = 0;
    if (root.loginProvider !== 'spotify') return;
    root.refreshSpotifyLoginStatus().then(function (info) {
      if (root.loginProvider !== 'spotify') return;
      updateLoginProviderUi();
      renderSpotifySetupWizard();
      if (info && info.loggedIn && !info.rateLimited) runSpotifySetupDiagnostics(true);
    }).catch(function () { });
  }, delayMs);
}

export function scheduleSpotifySetupAutoCheck() {
  if (root.loginProvider !== 'spotify') return;
  var key = [root.spotifyLoginStatus && root.spotifyLoginStatus.oauthConfigured ? 1 : 0, root.spotifyLoginStatus && root.spotifyLoginStatus.loggedIn ? 1 : 0].join(':');
  if (S.spotifySetupAutoCheckKey === key) return;
  S.spotifySetupAutoCheckKey = key;
  setTimeout(async function () {
    if (root.loginProvider !== 'spotify') return;
    if (root.loginProvider === 'spotify' && root.spotifyLoginStatus && root.spotifyLoginStatus.loggedIn) await runSpotifySetupDiagnostics(false);
  }, 80);
}

export async function reopenSpotifySetupAuth() {
  var api = window.desktopWindow;
  if (!api || typeof api.openSpotifyAuthUrl !== 'function') {
    root.showToast(loginText('login_spotify_no_bridge'));
    return;
  }
  // 还在等回调时，地址依然有效，直接重开同一条即可（不会打断 state，也不用重新走流程）。
  // 上一次已经落定时地址作废，必须重走一遍才能拿到新的 state。
  // While the callback is still pending the URL is valid, so re-open the same one. Once the
  // attempt has settled that URL is dead and only a fresh flow can produce a usable one.
  if (!root.spotifyOAuthBusy || !S.spotifySetupAuthUrl) {
    return openSpotifyWebLogin();
  }
  try {
    var result = await api.openSpotifyAuthUrl(S.spotifySetupAuthUrl);
    if (!result || !result.ok) throw new Error((result && result.error) || 'SPOTIFY_AUTH_URL_OPEN_FAILED');
    setSpotifySetupOverall(loginText('login_spotify_browser_opened'));
  } catch (error) {
    root.showToast(loginText('login_spotify_open_browser_failed'));
  }
}

export async function openSpotifyWebLogin() {
  if (root.spotifyOAuthBusy) return;
  var api = window.desktopWindow;
  if (!api || !api.isDesktop || typeof api.openSpotifyMusicLogin !== 'function') {
    setSpotifySetupOverall(loginText('login_spotify_no_bridge'), 'fail');
    return;
  }
  setSpotifySetupAuthUrl('');
  if (!root.spotifyLoginStatus.oauthConfigured && !root.spotifyLoginStatus.tokenConfigured) {
    var latestStatus = await root.refreshSpotifyLoginStatus();
    if (!latestStatus.oauthConfigured && !latestStatus.tokenConfigured) {
      updateLoginProviderUi();
      setSpotifySetupOverall(loginText('login_spotify_step1_first'), 'fail');
      return;
    }
  }
  if (!S.spotifySetupCallbackReady) {
    var callbackReady = await verifySpotifySetupCallback(false);
    if (!callbackReady) return;
  }
  patchAccount({ spotifyOAuthBusy: true });
  updateLoginProviderUi();
  setSpotifySetupOverall(loginText('login_spotify_browser_opened'));
  var failText = '';
  try {
    var result = await api.openSpotifyMusicLogin();
    // 主进程在拉起浏览器前会先推一份地址；这里再兜一次，防止推送早于监听注册。
    // The main process pushes the URL before launching the browser; take it from the result as
    // a fallback in case that push landed before the listener was registered.
    if (result && result.authUrl) setSpotifySetupAuthUrl(result.authUrl);
    if (!result || !result.ok) {
      if (result && result.error === 'SPOTIFY_OAUTH_NOT_CONFIGURED') {
        throw new Error(root.backendText(result, 'backend_spotify_client_id_required', loginText('login_spotify_client_id_required')) + (result.redirectUri ? (loginText('login_callback_uri_infix') + result.redirectUri) : ''));
      }
      throw new Error(root.backendText(result, null, loginText('login_spotify_auth_incomplete')));
    }
    setSpotifySetupOverall(loginText('login_spotify_verifying'));
    var info = await root.refreshSpotifyLoginStatus();
    // 授权已经换到 token 了，只是 Spotify 那边在限流。这时候再去拉歌单、跑自检
    // 只会继续吃 429，所以只留一条"等 N 秒"，并排一次自动重试。
    // The token is already stored; Spotify is merely throttling. Pulling playlists and running
    // diagnostics now would only eat more 429s, so just wait and schedule one retry.
    if (info && info.rateLimited) {
      var waitSeconds = Number(info.retryAfterSeconds) || 30;
      setSpotifySetupAuthUrl('');
      setSpotifySetupOverall(spotifyRateLimitWaitText(waitSeconds, 'authorized'), 'wait');
      scheduleSpotifyRateLimitRetry(waitSeconds);
      return;
    }
    if (!info || !info.loggedIn) {
      // 授权本身已经完成、token 也落盘时，失败的是 Spotify 侧的接口校验（最典型的是
      // App 所有者没有 Premium，服务端对一切请求回 403）。这种情况必须明确说"授权已完成"，
      // 否则用户只会觉得流程卡住，然后反复重新授权——而重新授权并不能解决任何问题。
      // When authorization succeeded and the token is already stored, what failed is Spotify's
      // own API check (403 when the app owner has no Premium). Say that authorization is done,
      // otherwise the user just re-authorizes in a loop with no effect.
      var reason = root.backendText(info ? { error: info.error, message: info.errorMessage || info.message } : null, null, '');
      throw new Error(info && info.tokenConfigured
        ? loginText('login_spotify_authorized_but_blocked') + (reason || loginText('login_spotify_session_unavailable'))
        : (reason || loginText('login_spotify_session_unavailable')));
    }
    patchAccount({ activeAccountProvider: 'spotify' });
    markLoginWorkflowConnected('spotify');
    root.renderUserBtn();
    await root.refreshUserPlaylists(true);
    root.loadHomeDiscover(true);
    // 授权已经完成，这条地址连同它的 state 一起作废，留着只会让人以为还能点。
    // Authorization is done and the URL dies with its state; keeping it around only invites clicks.
    setSpotifySetupAuthUrl('');
    patchAccount({ spotifyOAuthBusy: false });
    updateLoginProviderUi();
    await runSpotifySetupDiagnostics(true);
    root.showToast(loginText('login_spotify_connected_prefix') + (info.nickname || info.userId || ''));
    // 提醒：未开启本机 Spotify 客户端时，因无返回的可播放直链，将自动换源到同首歌的其他可用源。
    // Reminder: without the local Spotify client open, playback auto-switches to another
    // available source of the same track because no playable direct link is returned.
    if (!S.spotifyLoginReminderShown) {
      S.spotifyLoginReminderShown = true;
      setTimeout(function () { root.showToast(loginText('spotify_login_reminder')); }, 2400);
    }
  } catch (e) {
    failText = e && e.message ? e.message : loginText('login_spotify_auth_failed');
    setSpotifySetupOverall(failText, 'fail');
  } finally {
    patchAccount({ spotifyOAuthBusy: false });
    updateLoginProviderUi();
    if (failText) setSpotifySetupOverall(failText, 'fail');
  }
}

export async function submitSpotifyConfigLogin() {
  return saveSpotifySetupClientId();
}
