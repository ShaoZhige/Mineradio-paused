// Apple Music 登录态 / 接入向导 / 官方窗口登录轮询
// （原 08-account/03-login-modal-flows.js；Phase 3 第 4 项拆分为 features/account/login-modal/）。
//
// 约定：原顶层可变 var 收进 state.js 的 S；classic / store 全局一律经 root 取；
// 跨模块调用走同目录 import，被 classic 与 index.html 引用的入口由 legacy/bridge.js 统一挂回 window。
import { S, loginText, APPLE_MUSIC_STATUS_TTL_MS } from './state.js';
import { updateLoginProviderUi } from './provider-ui.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function normalizeAppleMusicLoginStatus(info) {
  info = info || {};
  var data = info && info.data ? info.data : info;
  var loggedIn = !!(info && info.loggedIn);
  if (!loggedIn && data && (data.id || data.nickname || data.storefront)) loggedIn = true;
  return {
    provider: 'applemusic',
    loggedIn: loggedIn,
    configured: info.configured !== false,
    nickname: String(data.nickname || ''),
    // 用户面板读的是 `avatar`（providerAvatarSrc），登录弹窗读的是 `avatarUrl`：
    // 同一个对象两种键，写全才不会出现"名字有了头像还是占位图标"。
    // The account panel reads `avatar`, the login modal reads `avatarUrl`; write both.
    avatar: String(data.avatarUrl || data.avatar || ''),
    avatarUrl: String(data.avatarUrl || data.avatar || ''),
    storefront: String(data.storefront || ''),
    error: String(info.error || ''),
    updatedAt: Date.now(),
  };
}

export function appleMusicLoginStatusText(info) {
  info = info || root.appleMusicLoginStatus || {};
  if (info.loggedIn) return loginText('login_apple_music_connected', 'Apple Music 已连接') + (info.nickname ? (' · ' + info.nickname) : '');
  if (info.error === 'auth-required') return loginText('login_apple_music_sign_in_required', '请先在 Apple Music 窗口内登录。');
  if (info.error === 'window-unavailable') return loginText('login_apple_music_window_failed', 'Apple Music 窗口打不开，请稍后重试。');
  if (info.error === 'runtime-unavailable') return loginText('login_apple_music_runtime_unavailable', 'Apple Music 组件未安装或未能启动。');
  return loginText('login_apple_music_not_connected', '尚未连接 Apple Music');
}

export function noteAppleMusicSetupResult(result) {
  var error = result && result.ok === false ? String(result.error || '') : '';
  if (error === 'runtime-unavailable') {
    S.appleMusicSetupStages.runtime = false;
    S.appleMusicSetupStages.page = false;
    S.appleMusicSetupStages.account = false;
    return;
  }
  S.appleMusicSetupStages.runtime = true;
  if (error !== 'not-ready' && error !== 'request-failed') S.appleMusicSetupStages.page = true;
  if (result && result.ok === true) S.appleMusicSetupStages.account = true;
  else if (error === 'auth-required') S.appleMusicSetupStages.account = false;
}

export function appleMusicSetupCompletion() {
  return {
    1: !!S.appleMusicSetupStages.runtime,
    2: !!S.appleMusicSetupStages.page,
    3: !!S.appleMusicSetupStages.account || !!(root.appleMusicLoginStatus && root.appleMusicLoginStatus.loggedIn),
    4: !!(root.appleMusicPlaylists && root.appleMusicPlaylists.length)
  };
}

export function appleMusicSetupNote(step, done) {
  if (!step) return loginText('login_am_setup_ready', '已就绪：组件、页面、账号、歌单都能读到。');
  if (step === 1) return loginText('login_am_setup_runtime', '正在启动 Apple Music 组件，首次需要十几秒…');
  if (step === 2) return loginText('login_am_setup_page', '组件已启动，正在加载 Apple Music 页面…');
  if (step === 3) {
    var error = root.appleMusicLoginStatus && root.appleMusicLoginStatus.error;
    if (error === 'auth-required') return loginText('login_am_setup_signin', '页面已就绪，请在官方窗口里登录 Apple Music。');
    return loginText('login_am_setup_account', '正在确认账号与地区…');
  }
  return loginText('login_am_setup_library', '账号已确认，正在读取歌单…');
}

export function renderAppleMusicSetupWizard() {
  var wizard = document.getElementById('apple-music-wizard');
  if (!wizard) return;
  var done = appleMusicSetupCompletion();
  var current = 0;
  for (var step = 1; step <= 4; step += 1) {
    if (!done[step]) { current = step; break; }
  }
  [1, 2, 3, 4].forEach(function (index) {
    var chip = wizard.querySelector('[data-am-progress="' + index + '"]');
    if (!chip) return;
    chip.classList.toggle('complete', !!done[index]);
    chip.classList.toggle('current', index === current);
  });
  var note = document.getElementById('apple-music-progress-note');
  if (note) note.textContent = appleMusicSetupNote(current, done);
  var recheck = document.getElementById('apple-music-progress-recheck');
  if (recheck) recheck.disabled = !!S.appleMusicLoginBusy;
}

export function recheckAppleMusicSetup() {
  if (typeof refreshAppleMusicLoginStatus !== 'function') return;
  var recheck = document.getElementById('apple-music-progress-recheck');
  if (recheck) recheck.disabled = true;
  Promise.resolve(refreshAppleMusicLoginStatus(true)).then(function () {
    if (typeof root.refreshUserPlaylists === 'function') root.refreshUserPlaylists(true);
    if (typeof updateLoginProviderUi === 'function') updateLoginProviderUi();
  }).catch(function () { }).then(function () {
    if (recheck) recheck.disabled = false;
  });
}

export function isAppleMusicTransportFailure(result) {
  if (!result || result.ok === true) return false;
  if (typeof root.appleMusicErrorInfo === 'function') {
    var info = root.appleMusicErrorInfo(result.error);
    return info.kind === 'transport' && info.signedOut !== true;
  }
  return false;
}

export async function refreshAppleMusicLoginStatus(force) {
  if (!force) {
    var cachedLoggedIn = !!(root.appleMusicLoginStatus && root.appleMusicLoginStatus.loggedIn);
    // 缓存说登着也要区分"还没验过"和"刚验过"：fromCache 表示还没验，值得跑一次；
    // 已经验过就按 TTL 走。
    var fresh = S.appleMusicLoginStatusCheckedAt
      && (Date.now() - S.appleMusicLoginStatusCheckedAt) < APPLE_MUSIC_STATUS_TTL_MS
      && !(root.appleMusicLoginStatus && root.appleMusicLoginStatus.fromCache);
    if (!cachedLoggedIn || fresh) return root.appleMusicLoginStatus;
  }
  var status = await refreshAppleMusicLoginStatusCore();
  // 只有"真的答上了"才记 TTL：热身/超时这种未知结果要允许下次再试，否则一次没答上
  // 就会把状态按在缓存里五分钟。
  // Only a definitive answer starts the TTL; unknown results must stay retryable.
  if (!status || !status.fromCache) S.appleMusicLoginStatusCheckedAt = Date.now();
  // 登录态的每次落定都记一笔：用户报"登录会掉"时，能看出是 Apple 回 401 还是我们这边没答上。
  if (status && !status.fromCache && typeof root.logEvent === 'function') {
    root.logEvent('account', 'apple-music-status', {
      loggedIn: !!status.loggedIn, error: status.error || '', storefront: status.storefront || '',
    }, status.loggedIn ? 'info' : 'warn');
  }
  renderAppleMusicSetupWizard();
  return status;
}

export async function refreshAppleMusicLoginStatusCore() {  var api = window.desktopWindow;
  if (!api || typeof api.appleMusicRequest !== 'function') {
    root.appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: false, error: 'runtime-unavailable' });
    return root.appleMusicLoginStatus;
  }
  try {
    var result = await api.appleMusicRequest('accountStatus', {});
    noteAppleMusicSetupResult(result);
    // 🔴 只有 Apple 明确回 401/403 才算"没人登录"。`storefront-unavailable` 绝大多数是
    // 页面还在热身（MusicKit 没配好、区域还没拿到），把它当登出会抹掉本地缓存的会话，
    // 用户看到的就是"一启动登录掉了，过一会儿又回来"。现在用 companion 带回来的
    // `authorized` 区分：明确 false 才清，其余一律当"还没答上来"。
    // Only 401/403 means signed out. storefront-unavailable is normally "page still warming up";
    // use MusicKit's own authorized flag to tell a real logout from that.
    var storefrontUnknown = result && result.ok === false && result.error === 'storefront-unavailable';
    var authorizedFlag = storefrontUnknown && result.data && typeof result.data.authorized === 'boolean'
      ? result.data.authorized
      : null;
    var signedOut = result && result.ok === false
      && (result.error === 'auth-required' || (storefrontUnknown && authorizedFlag === false));
    if (signedOut) {
      root.appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: true, error: result.error });
      root.forgetCachedProviderLoginStatus('applemusic');
    } else if (result && result.ok === true) {
      root.appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: true, configured: true, data: result.data || {} });
      root.rememberProviderLoginStatus('applemusic', root.appleMusicLoginStatus);
      // 「曾经链接过」的标记只增不清：显示缓存会因为登出/误判被删掉，但只要这个标记还在，
      // 启动预热就仍然会跑，面板不会因为一次误清就永远停在"未载入"。
      // A write-once "was linked" flag so a wiped status cache does not disable the startup warm-up.
      try { window.localStorage.setItem('mr.applemusic.linked', '1'); } catch (e) { }
    } else if (root.appleMusicLoginStatus.fromCache) {
      // 我们这边没答上来（宿主未就绪 / 请求失败）：保留上次的状态，别让首帧跳一下。
      // Our side did not answer (host not ready, request failed): keep what we had.
      return root.appleMusicLoginStatus;
    } else if (isAppleMusicTransportFailure(result)) {
      // 🔴 宿主卡死 / 超时 / 通道断开 ≠ 用户退出登录。以前这类结果会一路掉到下面的 else，
      // 被判成未登录 —— 用户看到的就是"明明在 Apple Music 里登录着，MR 却显示未连接"。
      // 一次询问没答上来只说明"不知道"，保留原状态，等下一次刷新。
      // A hung host or a timeout is not a sign-out. Only Apple answering 401/403 is.
      return root.appleMusicLoginStatus;
    } else {
      root.appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: true, error: (result && result.error) || 'request-failed' });
    }
  } catch (e) {
    noteAppleMusicSetupResult({ ok: false, error: 'request-failed' });
    if (root.appleMusicLoginStatus.fromCache) return root.appleMusicLoginStatus;
    root.appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: true, error: 'request-failed' });
  }
  return root.appleMusicLoginStatus;
}

export async function openAppleMusicWindow() {
  var api = window.desktopWindow;
  if (!api || typeof api.appleMusicRequest !== 'function') return null;
  var shown = await api.appleMusicRequest('showWindow', {});
  if (shown && shown.ok !== false) return shown;
  // 宿主已在 navigation-failed 时退出，下一次请求会重新拉起它；替用户补这一次重试。
  // The host exits on navigation-failed; the client spawns a new one on the next request.
  await new Promise(function (resolve) { setTimeout(resolve, 1500); });
  return await api.appleMusicRequest('showWindow', {});
}

export async function openAppleMusicLogin() {
  if (S.appleMusicLoginBusy) return;
  var api = window.desktopWindow;
  if (!api || typeof api.appleMusicRequest !== 'function') {
    root.appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: false, error: 'runtime-unavailable' });
    updateLoginProviderUi();
    return;
  }
  S.appleMusicLoginBusy = true;
  updateLoginProviderUi();
  try {
    // 窗口永远要能打开。以前这里只在"未登录"时才 showWindow，结果账号一但连着（窗口被藏起来）
    // 按钮就彻底失效 —— 表现就是"登录窗口拉不起来"，而按文案它本该是"重新打开"。
    // The window must always open: showing it only when signed out made the button a no-op once an
    // account was connected, which is exactly the "the login window won't come up" symptom.
    var shown = await openAppleMusicWindow();
    if (!shown || shown.ok === false) {
      root.appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: true, error: 'window-unavailable' });
      root.showToast(loginText('login_apple_music_window_failed', 'Apple Music 窗口打不开，请稍后重试。'));
      return;
    }
    // 窗口里就是 music.apple.com，账户会话也只在那个页面里建立；点「登录」这一步只能由用户完成。
    // The window is music.apple.com itself and the Apple session lives in that page, so the user has
    // to press 登录 inside the window; the app can only poll for the account.
    if (!root.appleMusicLoginStatus.loggedIn) root.showToast(loginText('login_apple_music_sign_in_required', '请先在 Apple Music 窗口内登录。'));
    await refreshAppleMusicLoginStatus(true);
    updateLoginProviderUi();
    // 只有"这一次真的问到了已登录"才收工。缓存顶上来的已登录不算：宿主可能还没答上来，
    // 直接 return 会让轮询根本不启动，用户在窗口里登完也看不到状态变化。
    // Only a state confirmed by this very call ends the flow. A cached "signed in" does not: the
    // host may not have answered yet, and returning here would never start the sign-in poll.
    if (root.appleMusicLoginStatus.loggedIn && !root.appleMusicLoginStatus.fromCache) return;
    // The companion is the only owner of Apple's session. Poll the account
    // until the page finishes signing in; the window is hidden again then.
    // 按时间而不是次数收尾：单次 accountStatus 可能被页面拖到 20 秒以上，按次数算会把按钮锁死一小时。
    // Bound by wall clock, not iterations: one accountStatus can take 20+ s, and 150 of those would
    // keep the button disabled for an hour.
    var pollDeadline = Date.now() + 5 * 60 * 1000;
    while (Date.now() < pollDeadline) {
      await new Promise(function (resolve) { setTimeout(resolve, 2000); });
      var status = await refreshAppleMusicLoginStatus(true);
      updateLoginProviderUi();
      if (status.loggedIn) break;
    }
    if (root.appleMusicLoginStatus.loggedIn) {
      try { await api.appleMusicRequest('hideWindow', {}); } catch (e) { }
      try { if (typeof root.refreshUserPlaylists === 'function') await root.refreshUserPlaylists(true); } catch (e) { }
    }
  } finally {
    S.appleMusicLoginBusy = false;
    updateLoginProviderUi();
  }
}
