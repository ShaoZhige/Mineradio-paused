var loginRefreshRequestSeq = 0;
var loginWorkflowDrag = null;
var LOGIN_WORKFLOW_CONNECTION_STORE_KEY = 'mineradio-login-workflow-connections-v1';
// 登录工作流里列出的平台同样来自注册表（login 能力）。
// The platforms listed in the login workflow also come from the registry (login capability).
var LOGIN_WORKFLOW_PROVIDERS = providerRegistryKeysWith('login');
var loginWorkflowPendingProvider = '';
var loginWorkflowVerifiedSession = {};
var loginProviderPointer = null;
var loginProviderClickSuppressed = false;
// 正在退出的平台：按钮要显示忙碌，且不许连点两次（第二次请求会拿到已经没了的会话）。
// The platform being signed out: its button shows the busy state and refuses a second click.
var loginProviderSignOutBusyProvider = '';
var loginWorkflowEdgeRenderFrame = 0;
var loginWorkflowEdgeRenderTimers = [];
var SPOTIFY_DEVELOPER_DASHBOARD_URL = 'https://developer.spotify.com/dashboard';
var SPOTIFY_REDIRECT_URI = 'http://127.0.0.1:5588/login';
var spotifySetupCallbackReady = false;
var spotifySetupDiagnostics = null;
var spotifySetupBusy = false;
var spotifySetupAutoCheckKey = '';
// 限流后的自动重试只排一次；冷却没解除前不再连环试探，否则永远出不来。
// One scheduled retry per cooldown: retrying in a loop only keeps the throttle alive.
var spotifyRateLimitRetryTimer = 0;
// 主进程生成的那条授权地址（含 state/PKCE），只用于这一次授权。浏览器没被拉到前台时，
// 界面靠它给用户一条可复制、可重开的出路。
// The authorize URL (with state/PKCE) for the attempt in flight, so the UI can offer a link
// when the browser never comes to the front.
var spotifySetupAuthUrl = '';
// 登录成功后的换源提醒，单次加载内只弹一次 / one-shot per page load.
var spotifyLoginReminderShown = false;
// appleMusicLoginStatus 由 08-account/01 持有（它在本模块之前加载，并在那里用显示缓存 hydrate）。
// 这里再写一次 var 会把它重新初始化成"未登录"，把刚恢复出来的登录态当场抹掉 —— classic script
// 的顶层声明共享同一个 window，后加载者静默覆盖前者，症状就是"Apple Music 一开始没有登录状态"。
// appleMusicLoginStatus is owned by 08-account/01, which loads before this module and hydrates it
// from the display cache. Declaring it again here re-initialises it to "signed out" and wipes the
// restored state on the spot — classic scripts share one window, and the later declaration wins
// silently. That is exactly the "Apple Music has no state at first paint" symptom.
var appleMusicLoginBusy = false;

// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
function loginText(key, fallback, params) {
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

function isLoginRefreshCurrent(provider, seq) {
  return loginProvider === provider && loginRefreshRequestSeq === seq;
}

function normalizeLoginProviderKey(provider) {
  // spotify 必须显式返回，否则会落到默认分支被当成 netease，
  // 登录节点图的 OAuth 分支（loginProvider === 'spotify'）将全部失效。
  // spotify must be matched explicitly or it falls through to the netease default,
  // which silently disables every OAuth branch keyed on loginProvider === 'spotify'.
  if (provider === 'spotify') return 'spotify';
  if (provider === 'applemusic') return 'applemusic';
  return provider === 'qq' ? 'qq' : (provider === 'kugou' ? 'kugou' : (provider === 'qishui' ? 'qishui' : 'netease'));
}
function loginProviderSupportsCookieMode(provider) {
  provider = normalizeLoginProviderKey(provider);
  return provider !== 'spotify' && provider !== 'qishui' && provider !== 'applemusic';
}
function loginProviderOfficialModeText(provider) {
  provider = normalizeLoginProviderKey(provider);
  if (provider === 'spotify') return { title: 'OAuth', sub: loginText('login_popup_spotify_window') };
  if (provider === 'applemusic') return { title: 'AM', sub: loginText('lg_official_window', '官方窗口') };
  if (provider === 'qishui') return { title: loginText('login_scan'), sub: loginText('login_douyin_official_auth') };
  if (provider === 'kugou') return { title: loginText('login_official_site'), sub: loginText('login_popup_kugou_window') };
  return { title: loginText('login_scan'), sub: loginText('login_popup_after_connect') };
}
function setManualCookieOpenForProvider(provider, open) {
  provider = normalizeLoginProviderKey(provider);
  if (provider === 'netease') neteaseManualCookieOpen = !!open;
  else if (provider === 'qq') qqManualCookieOpen = !!open;
  else if (provider === 'kugou') kugouManualCookieOpen = !!open;
  else if (provider === 'qishui') qishuiManualCookieOpen = false;
}
function isManualCookieOpenForProvider(provider) {
  provider = normalizeLoginProviderKey(provider);
  if (provider === 'netease') return !!neteaseManualCookieOpen;
  if (provider === 'qq') return !!qqManualCookieOpen;
  if (provider === 'kugou') return !!kugouManualCookieOpen;
  if (provider === 'qishui') return false;
  return false;
}
function readLoginWorkflowConnections() {
  try { localStorage.removeItem(LOGIN_WORKFLOW_CONNECTION_STORE_KEY); } catch (e) { }
  return [];
}
function saveLoginWorkflowConnections(list) {
  try { localStorage.removeItem(LOGIN_WORKFLOW_CONNECTION_STORE_KEY); } catch (e) { }
}
function providerHasLiveLogin(provider) {
  provider = normalizeLoginProviderKey(provider);
  if (loginWorkflowVerifiedSession && loginWorkflowVerifiedSession[provider]) return true;
  try { return typeof hasPlatformLogin === 'function' && hasPlatformLogin(provider); } catch (e) { return false; }
}
function loginWorkflowConnectedProviders() {
  return loginWorkflowProviderOrder().filter(providerHasLiveLogin);
}
function loginWorkflowProviderOrder() {
  try { return accountProviderOrder(); } catch (e) { return LOGIN_WORKFLOW_PROVIDERS.slice(); }
}
function syncLoginWorkflowConnectionsFromStatus() {
  saveLoginWorkflowConnections([]);
  return loginWorkflowConnectedProviders();
}
function hasLoginWorkflowConnection(provider) {
  provider = normalizeLoginProviderKey(provider);
  return loginWorkflowConnectedProviders().indexOf(provider) >= 0;
}
function markLoginWorkflowConnected(provider) {
  provider = normalizeLoginProviderKey(provider);
  loginWorkflowVerifiedSession[provider] = true;
  if (!isAccountProviderExternallyVisible(provider)) {
    var list = accountProviderVisibleList();
    list.push(provider);
    saveAccountProviderVisibleList(list);
  }
}
function setLoginAuthDrawerOpen(open) {
  var drawer = document.getElementById('login-auth-drawer');
  var modal = document.querySelector('#login-modal .dual-login-modal');
  if (modal) modal.classList.toggle('login-details-open', !!open);
  if (drawer) drawer.classList.toggle('show', !!open);
  if (!open) {
    loginWorkflowPendingProvider = '';
    try { stopQrPoll(); } catch (e) { }
  }
}
function markLoginNodeConnecting() {
  var graph = document.getElementById('login-node-graph');
  if (!graph) return;
  graph.classList.remove('connecting');
  void graph.offsetWidth;
  graph.classList.add('connecting');
  setTimeout(function () { graph.classList.remove('connecting'); }, 980);
}
function loginWorkflowActiveMode() {
  return isManualCookieOpenForProvider(loginProvider) ? 'cookie' : 'official';
}
function workflowPointForPort(port, root) {
  if (!port || !root) return null;
  var portRect = port.getBoundingClientRect();
  var rootRect = root.getBoundingClientRect();
  return {
    x: portRect.left + portRect.width / 2 - rootRect.left,
    y: portRect.top + portRect.height / 2 - rootRect.top
  };
}
function workflowPointFromEvent(e, root) {
  if (!e || !root) return null;
  var rootRect = root.getBoundingClientRect();
  return { x: e.clientX - rootRect.left, y: e.clientY - rootRect.top };
}
function workflowPointDistance(a, b) {
  if (!a || !b) return Infinity;
  var dx = a.x - b.x;
  var dy = a.y - b.y;
  return Math.sqrt(dx * dx + dy * dy);
}
function loginWorkflowMrTargetPoint(graph) {
  if (!graph) return null;
  return workflowPointForPort(graph.querySelector('[data-login-mr-target="mr"]'), graph);
}
function loginWorkflowSnapPoint(point, graph) {
  var mr = loginWorkflowMrTargetPoint(graph);
  if (point && mr && workflowPointDistance(point, mr) <= 92) return mr;
  return point;
}
function loginWorkflowNearMr(point, graph) {
  var mr = loginWorkflowMrTargetPoint(graph);
  return !!(point && mr && workflowPointDistance(point, mr) <= 108);
}
function workflowBezierPath(a, b) {
  var gap = Math.abs(b.x - a.x);
  var dx = Math.max(18, Math.min(86, gap * 0.55));
  return 'M ' + a.x.toFixed(1) + ' ' + a.y.toFixed(1) +
    ' C ' + (a.x + dx).toFixed(1) + ' ' + a.y.toFixed(1) +
    ', ' + (b.x - dx).toFixed(1) + ' ' + b.y.toFixed(1) +
    ', ' + b.x.toFixed(1) + ' ' + b.y.toFixed(1);
}
function appendWorkflowPath(svg, from, to, className) {
  if (!svg || !from || !to) return;
  var path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  path.setAttribute('d', workflowBezierPath(from, to));
  path.setAttribute('class', className || 'workflow-link');
  svg.appendChild(path);
}
function clearWorkflowSvg(svg) {
  if (!svg) return;
  while (svg.firstChild) svg.removeChild(svg.firstChild);
}
function renderLoginWorkflowEdges(tempPoint) {
  var graph = document.getElementById('login-node-graph');
  var svg = document.getElementById('login-workflow-svg');
  if (!graph || !svg) return;
  var w = Math.max(1, graph.clientWidth || 1);
  var h = Math.max(1, graph.clientHeight || 1);
  svg.setAttribute('viewBox', '0 0 ' + w + ' ' + h);
  clearWorkflowSvg(svg);
  var mrIn = graph.querySelector('[data-login-mr-target="mr"]');
  loginWorkflowConnectedProviders().forEach(function (provider) {
    var providerOut = graph.querySelector('[data-login-provider-output="' + provider + '"]');
    appendWorkflowPath(svg, workflowPointForPort(providerOut, graph), workflowPointForPort(mrIn, graph), 'workflow-link active' + (provider === loginProvider ? ' selected' : ''));
  });
  if (loginWorkflowPendingProvider && !providerHasLiveLogin(loginWorkflowPendingProvider)) {
    var pendingOut = graph.querySelector('[data-login-provider-output="' + loginWorkflowPendingProvider + '"]');
    appendWorkflowPath(svg, workflowPointForPort(pendingOut, graph), workflowPointForPort(mrIn, graph), 'workflow-link pending');
  }
  if (loginWorkflowDrag && tempPoint) {
    appendWorkflowPath(svg, workflowPointForPort(loginWorkflowDrag.port, graph), loginWorkflowSnapPoint(tempPoint, graph), 'workflow-link temp');
  }
}
function scheduleLoginWorkflowEdges(reason) {
  if (loginWorkflowEdgeRenderFrame) cancelAnimationFrame(loginWorkflowEdgeRenderFrame);
  loginWorkflowEdgeRenderFrame = requestAnimationFrame(function () {
    loginWorkflowEdgeRenderFrame = 0;
    renderLoginWorkflowEdges();
  });
  loginWorkflowEdgeRenderTimers.forEach(function (timer) { clearTimeout(timer); });
  loginWorkflowEdgeRenderTimers = [];
  [70, 170, 340, 560].forEach(function (delay) {
    loginWorkflowEdgeRenderTimers.push(setTimeout(function () {
      renderLoginWorkflowEdges();
    }, delay));
  });
}
function selectLoginProviderNode(provider) {
  if (loginProviderClickSuppressed) {
    loginProviderClickSuppressed = false;
    return;
  }
  provider = normalizeLoginProviderKey(provider);
  setLoginProvider(provider, true);
  setLoginAuthDrawerOpen(hasLoginWorkflowConnection(provider) || loginWorkflowPendingProvider === provider);
  updateLoginProviderUi();
  if (provider === 'applemusic' && !appleMusicLoginBusy) {
    refreshAppleMusicLoginStatus(true).then(function () {
      if (loginProvider === 'applemusic') updateLoginProviderUi();
    });
  }
}
function connectLoginProviderToMr(provider) {
  provider = normalizeLoginProviderKey(provider);
  if (provider !== loginProvider) setLoginProvider(provider, true);
  loginWorkflowPendingProvider = provider;
  setLoginAuthDrawerOpen(true);
  markLoginNodeConnecting();
  updateLoginProviderUi();
  connectLoginMode(loginWorkflowActiveMode());
}
function finishLoginWorkflowDrag(e) {
  var graph = document.getElementById('login-node-graph');
  if (!graph || !loginWorkflowDrag) return;
  var drag = loginWorkflowDrag;
  var target = document.elementFromPoint(e.clientX, e.clientY);
  var port = target && target.closest ? target.closest('.flow-port.in') : null;
  var mrNode = target && target.closest ? target.closest('[data-login-node="mr"]') : null;
  var eventPoint = workflowPointFromEvent(e, graph);
  var nearMr = loginWorkflowNearMr(eventPoint, graph);
  if ((port && graph.contains(port)) || (mrNode && graph.contains(mrNode)) || nearMr) {
    var mrTarget = port && port.getAttribute('data-login-mr-target');
    if (drag.source === 'provider' && (mrTarget || mrNode || nearMr)) {
      connectLoginProviderToMr(drag.provider);
    }
  }
  loginWorkflowDrag = null;
  graph.classList.remove('dragging-line', 'drop-ready');
  try { graph.releasePointerCapture(e.pointerId); } catch (_) { }
  scheduleLoginWorkflowEdges('wire-finish');
}
function beforeLoginProviderForPointer(y) {
  var parent = document.getElementById('login-platform-tabs');
  if (!parent) return '';
  var nodes = Array.prototype.slice.call(parent.querySelectorAll('[data-login-provider]'));
  for (var i = 0; i < nodes.length; i += 1) {
    var rect = nodes[i].getBoundingClientRect();
    if (y < rect.top + rect.height / 2) return nodes[i].getAttribute('data-login-provider') || '';
  }
  return '';
}
function startLoginWorkflowPointerDrag(graph, state, e) {
  loginWorkflowDrag = {
    port: state.port,
    source: 'provider',
    provider: state.provider
  };
  graph.classList.add('dragging-line');
  renderLoginWorkflowEdges(workflowPointFromEvent(e, graph));
}
function accountProviderOrderAfterMove(provider, beforeProvider) {
  provider = normalizeLoginProviderKey(provider);
  beforeProvider = beforeProvider ? normalizeLoginProviderKey(beforeProvider) : '';
  var order = accountProviderOrder().filter(function (item) { return item !== provider; });
  var index = beforeProvider ? order.indexOf(beforeProvider) : -1;
  if (index < 0) order.push(provider);
  else order.splice(index, 0, provider);
  return order;
}
function shouldMoveLoginProviderBefore(provider, beforeProvider) {
  var current = accountProviderOrder();
  var next = accountProviderOrderAfterMove(provider, beforeProvider);
  return current.join('|') !== next.join('|');
}
function finishLoginProviderPointer(e) {
  var graph = document.getElementById('login-node-graph');
  if (loginWorkflowDrag) {
    finishLoginWorkflowDrag(e);
    loginProviderClickSuppressed = true;
    setTimeout(function () { loginProviderClickSuppressed = false; }, 120);
    return;
  }
  var state = loginProviderPointer;
  loginProviderPointer = null;
  if (graph) graph.classList.remove('sorting-provider');
  if (!state) return;
  if (state.node) state.node.classList.remove('sorting');
  try { if (graph) graph.releasePointerCapture(e.pointerId); } catch (_) { }
  loginProviderClickSuppressed = true;
  setTimeout(function () { loginProviderClickSuppressed = false; }, 120);
  scheduleLoginWorkflowEdges('sort-finish');
}
function loginProviderVipLabel(provider, status) {
  if (!status || !status.loggedIn) return '';
  var level = providerVipLevel(provider, status);
  return level === 'svip' ? 'SVIP' : (level === 'vip' ? 'VIP' : loginText('login_normal'));
}
function handleLoginProviderExternalSwitchEvent(e, provider) {
  if (e) {
    e.preventDefault();
    e.stopPropagation();
  }
  provider = normalizeLoginProviderKey(provider);
  toggleAccountProviderExternal(provider);
  updateLoginProviderUi();
  scheduleLoginWorkflowEdges('external-switch');
}
function updateLoginProviderCapsuleStatus(provider, btn) {
  var st = platformStatus(provider) || {};
  var meta = platformMeta(provider);
  var handle = btn.querySelector('.login-provider-sort-handle');
  if (!handle) {
    handle = document.createElement('span');
    handle.className = 'login-provider-sort-handle';
    handle.innerHTML = '<i></i><i></i><i></i>';
    btn.insertBefore(handle, btn.firstChild);
  }
  handle.setAttribute('data-login-provider-sort', provider);
  handle.setAttribute('title', 'Drag to sort');
  handle.setAttribute('aria-label', 'Drag to sort');
  var logo = btn.querySelector('.provider-logo');
  // 多出退出列之后名称列更窄，"Apple Music" 这类长名会显示省略号；
  // title 让被截断的那半截仍然读得到。
  // The name track got narrower once the sign-out column arrived, so long labels ellipsize;
  // the title keeps the cut-off half readable.
  var nameEl = btn.querySelector('b');
  if (nameEl) nameEl.title = (meta && meta.label) || provider;
  if (logo) {
    if (st.loggedIn) {
      logo.classList.add('has-avatar');
      logo.innerHTML = '<img src="' + providerAvatarSrc(provider, st) + '" alt="">';
    } else {
      logo.classList.remove('has-avatar');
      logo.textContent = meta.short;
    }
  }
  var badge = btn.querySelector('.login-provider-state-badge');
  if (!badge) {
    badge = document.createElement('span');
    badge.className = 'login-provider-state-badge';
    btn.appendChild(badge);
  }
  var externalSwitch = btn.querySelector('.login-provider-external-switch');
  if (!externalSwitch) {
    externalSwitch = document.createElement('span');
    externalSwitch.className = 'login-provider-external-switch';
    btn.appendChild(externalSwitch);
  }
  externalSwitch.removeAttribute('aria-hidden');
  externalSwitch.setAttribute('role', 'switch');
  externalSwitch.setAttribute('tabindex', '0');
  externalSwitch.setAttribute('data-login-provider-external', provider);
  externalSwitch.setAttribute('aria-label', loginText('login_show_in_capsule'));
  externalSwitch.setAttribute('aria-checked', isAccountProviderExternallyVisible(provider) ? 'true' : 'false');
  if (!externalSwitch.querySelector('.login-provider-external-label')) {
    externalSwitch.innerHTML = loginText('login_provider_external_label_html');
  }
  if (!externalSwitch.__loginProviderExternalBound) {
    externalSwitch.__loginProviderExternalBound = true;
    externalSwitch.addEventListener('pointerdown', function (e) {
      e.stopPropagation();
    });
    externalSwitch.addEventListener('click', function (e) {
      handleLoginProviderExternalSwitchEvent(e, externalSwitch.getAttribute('data-login-provider-external') || provider);
    });
    externalSwitch.addEventListener('keydown', function (e) {
      if (e.key !== 'Enter' && e.key !== ' ') return;
      handleLoginProviderExternalSwitchEvent(e, externalSwitch.getAttribute('data-login-provider-external') || provider);
    });
  }
  externalSwitch.title = isAccountProviderExternallyVisible(provider) ? loginText('login_show_capsule_off') : loginText('login_show_capsule_on');
  var label = loginProviderVipLabel(provider, st);
  var level = providerVipLevel(provider, st);
  badge.textContent = label;
  badge.className = 'login-provider-state-badge ' + (st.loggedIn ? (level === 'none' ? 'normal' : level) : 'hidden');
  // 每个节点各带一个只退自己的按钮：以前只能退"当前展示的平台"，
  // 想退另一个得先去账号面板切换，而登录弹窗里根本没有切换的入口。
  // Each node owns a sign-out button for its own platform: the account panel only ever signed out
  // the displayed provider, and the login modal had no way to switch that.
  var signOut = btn.querySelector('.login-provider-logout');
  if (!signOut) {
    signOut = document.createElement('span');
    signOut.className = 'login-provider-logout';
    signOut.setAttribute('role', 'button');
    signOut.setAttribute('tabindex', '0');
    btn.appendChild(signOut);
  }
  signOut.setAttribute('data-login-provider-signout', provider);
  signOut.textContent = loginText('login_provider_sign_out', '退出');
  signOut.title = loginText('login_provider_sign_out_title', '退出 {provider} 登录', { provider: (meta && meta.label) || provider });
  signOut.setAttribute('aria-label', signOut.title);
  signOut.classList.toggle('hidden', !st.loggedIn);
  signOut.classList.toggle('busy', loginProviderSignOutBusyProvider === provider);
  signOut.setAttribute('aria-disabled', loginProviderSignOutBusyProvider === provider ? 'true' : 'false');
  if (!signOut.__loginProviderSignOutBound) {
    signOut.__loginProviderSignOutBound = true;
    signOut.addEventListener('pointerdown', function (e) { e.stopPropagation(); });
    signOut.addEventListener('click', function (e) {
      handleLoginProviderSignOut(e, signOut.getAttribute('data-login-provider-signout') || provider);
    });
    signOut.addEventListener('keydown', function (e) {
      if (e.key !== 'Enter' && e.key !== ' ') return;
      handleLoginProviderSignOut(e, signOut.getAttribute('data-login-provider-signout') || provider);
    });
  }
}
function handleLoginProviderSignOut(e, provider) {
  if (e) {
    e.preventDefault();
    e.stopPropagation();
  }
  provider = normalizeLoginProviderKey(provider);
  if (loginProviderSignOutBusyProvider) return;
  if (!hasPlatformLogin(provider)) return;
  loginProviderSignOutBusyProvider = provider;
  updateLoginProviderUi();
  Promise.resolve()
    .then(function () { return logoutProviderAccount(provider); })
    .catch(function (error) { console.warn('Provider sign-out failed:', error); })
    .then(function () {
      loginProviderSignOutBusyProvider = '';
      // 退掉的正好是当前选中的平台时，抽屉里那块登录界面已经没有意义了；
      // 其它平台退出不影响正在看的这个。
      // If the signed-out platform is the one on screen, its drawer no longer means anything.
      setLoginAuthDrawerOpen(hasLoginWorkflowConnection(loginProvider) || loginWorkflowPendingProvider === loginProvider);
      updateLoginProviderUi();
      scheduleLoginWorkflowEdges('provider-sign-out');
    });
}
function bindLoginWorkflowPointerEvents() {
  var graph = document.getElementById('login-node-graph');
  if (!graph || graph._workflowBound) return;
  graph._workflowBound = true;
  graph.addEventListener('pointerdown', function (e) {
    var sortHandle = e.target && e.target.closest ? e.target.closest('[data-login-provider-sort]') : null;
    if (sortHandle && graph.contains(sortHandle)) {
      var sortNode = sortHandle.closest('.login-node-providers [data-login-provider]');
      var sortProvider = sortNode && sortNode.getAttribute('data-login-provider') || sortHandle.getAttribute('data-login-provider-sort') || '';
      if (!sortProvider) return;
      sortProvider = normalizeLoginProviderKey(sortProvider);
      if (sortProvider !== loginProvider) setLoginProvider(sortProvider, true);
      loginProviderPointer = {
        provider: sortProvider,
        node: sortNode,
        startX: e.clientX,
        startY: e.clientY,
        dragging: false
      };
      if (sortNode) sortNode.classList.add('sorting');
      graph.classList.add('sorting-provider');
      loginProviderClickSuppressed = true;
      try { graph.setPointerCapture(e.pointerId); } catch (_) { }
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    var port = e.target && e.target.closest ? e.target.closest('.flow-port.out') : null;
    if (!port || !graph.contains(port)) return;
    var providerNode = port.closest('.login-node-providers [data-login-provider]');
    var provider = port.getAttribute('data-login-provider-output') || (providerNode && providerNode.getAttribute('data-login-provider')) || '';
    if (!provider) return;
    if (provider !== loginProvider) setLoginProvider(provider, true);
    loginProviderClickSuppressed = true;
    startLoginWorkflowPointerDrag(graph, { provider: provider, port: port }, e);
    try { graph.setPointerCapture(e.pointerId); } catch (_) { }
    e.preventDefault();
    e.stopPropagation();
  });
  graph.addEventListener('pointermove', function (e) {
    if (!loginProviderPointer && !loginWorkflowDrag) return;
    e.preventDefault();
    if (loginProviderPointer) {
      var dx = e.clientX - loginProviderPointer.startX;
      var dy = e.clientY - loginProviderPointer.startY;
      var dist = Math.sqrt(dx * dx + dy * dy);
      if (!loginProviderPointer.dragging && dist < 5) return;
      loginProviderPointer.dragging = true;
      if (loginProviderPointer.node) loginProviderPointer.node.classList.add('sorting');
      graph.classList.add('sorting-provider');
      loginProviderClickSuppressed = true;
      var beforeProvider = beforeLoginProviderForPointer(e.clientY);
      if (beforeProvider !== loginProviderPointer.provider && shouldMoveLoginProviderBefore(loginProviderPointer.provider, beforeProvider)) {
        moveAccountProviderBefore(loginProviderPointer.provider, beforeProvider);
        updateLoginProviderUi();
      }
      return;
    }
    if (!loginWorkflowDrag) return;
    var point = workflowPointFromEvent(e, graph);
    graph.classList.toggle('drop-ready', loginWorkflowNearMr(point, graph));
    renderLoginWorkflowEdges(point);
  });
  graph.addEventListener('pointerup', finishLoginProviderPointer);
  graph.addEventListener('pointercancel', function (e) {
    if (loginProviderPointer && loginProviderPointer.node) loginProviderPointer.node.classList.remove('sorting');
    loginProviderPointer = null;
    loginWorkflowDrag = null;
    graph.classList.remove('dragging-line', 'drop-ready', 'sorting-provider');
    try { graph.releasePointerCapture(e.pointerId); } catch (_) { }
    scheduleLoginWorkflowEdges('pointer-cancel');
  });
  if (!bindLoginWorkflowPointerEvents._resizeBound) {
    bindLoginWorkflowPointerEvents._resizeBound = true;
    window.addEventListener('resize', function () { scheduleLoginWorkflowEdges('resize'); });
    window.addEventListener('orientationchange', function () { scheduleLoginWorkflowEdges('orientation'); });
  }
}
function updateLoginNodeGraphUi() {
  var graph = document.getElementById('login-node-graph');
  if (graph) graph.setAttribute('data-provider', loginProvider);
  syncAccountProviderOrderUi();
  var connected = syncLoginWorkflowConnectionsFromStatus();
  loginWorkflowProviderOrder().forEach(function (provider) {
    var btn = document.getElementById('login-provider-' + provider);
    if (!btn) return;
    updateLoginProviderCapsuleStatus(provider, btn);
    btn.classList.toggle('active', provider === loginProvider);
    btn.classList.toggle('external-on', isAccountProviderExternallyVisible(provider));
    btn.classList.toggle('connected', connected.indexOf(provider) >= 0);
    btn.classList.toggle('pending', loginWorkflowPendingProvider === provider && connected.indexOf(provider) < 0);
  });
  var official = document.getElementById('login-mode-official');
  var cookie = document.getElementById('login-mode-cookie');
  var officialText = loginProviderOfficialModeText(loginProvider);
  if (official) {
    var title = official.querySelector('b');
    var sub = official.querySelector('small');
    if (title) title.textContent = officialText.title;
    if (sub) sub.textContent = officialText.sub;
    official.disabled = false;
    official.classList.toggle('active', !isManualCookieOpenForProvider(loginProvider));
  }
  if (cookie) {
    var cookieTitle = cookie.querySelector('b');
    var cookieSub = cookie.querySelector('small');
    if (cookieTitle) cookieTitle.textContent = 'Cookie';
    if (cookieSub) cookieSub.textContent = loginProviderSupportsCookieMode(loginProvider) ? loginText('login_manual_import_after_connect') : loginText('login_cookie_import_unsupported');
    cookie.disabled = !loginProviderSupportsCookieMode(loginProvider);
    cookie.classList.toggle('active', isManualCookieOpenForProvider(loginProvider));
  }
  var copy = graph && graph.querySelector('.login-node-copy');
  if (copy) {
    var meta = platformMeta(loginProvider);
    var copySub = copy.querySelector('small');
    var connectedCount = connected.length;
    if (copySub) copySub.textContent = hasLoginWorkflowConnection(loginProvider)
      ? ((meta && meta.label || loginProvider) + loginText('login_connected_total_infix') + connectedCount + loginText('login_api_count_suffix'))
      : (loginWorkflowPendingProvider === loginProvider
        ? ((meta && meta.label || loginProvider) + loginText('login_pending_confirm_suffix'))
        : (connectedCount ? (loginText('login_connected_prefix') + connectedCount + loginText('login_api_count_drag_more')) : loginText('login_drag_api_here')));
  }
  scheduleLoginWorkflowEdges('node-ui');
}
function selectLoginMode(mode) {
  if (mode === 'cookie' && !loginProviderSupportsCookieMode(loginProvider)) {
    showToast(loginProvider === 'qishui' ? loginText('login_qishui_scan_only') : (loginProvider === 'applemusic' ? loginText('login_apple_music_sign_in_required') : loginText('login_spotify_oauth_note')));
    return;
  }
  setManualCookieOpenForProvider(loginProvider, mode === 'cookie');
  updateLoginProviderUi();
  setLoginAuthDrawerOpen(hasLoginWorkflowConnection(loginProvider) || loginWorkflowPendingProvider === loginProvider);
}
function startSelectedLoginConnection() {
  if (!hasLoginWorkflowConnection(loginProvider) && loginWorkflowPendingProvider !== loginProvider) {
    showToast(loginText('login_drag_api_hint'));
    return;
  }
  setLoginAuthDrawerOpen(true);
  connectLoginMode(loginWorkflowActiveMode());
}
function connectLoginMode(mode) {
  setLoginAuthDrawerOpen(true);
  markLoginNodeConnecting();
  if (loginProvider === 'spotify') {
    setManualCookieOpenForProvider('spotify', false);
    updateLoginProviderUi();
    scheduleSpotifySetupAutoCheck();
    // 这里刻意不自动拉浏览器：授权必须由用户点 ③ 卡片上的按钮发起，
    // 否则向导会在用户还没看完「需要哪些权限」时就把人甩到浏览器里。
    // The browser is deliberately NOT opened here: authorization must be started by the
    // button on card ③, otherwise the wizard throws people into the browser before they
    // have read what the flow is going to ask for.
    ensureSpotifyStatusFresh();
    return;
  }
  if (mode === 'cookie') {
    if (!loginProviderSupportsCookieMode(loginProvider)) {
      showToast(loginProvider === 'qishui' ? loginText('login_qishui_scan_only') : (loginProvider === 'applemusic' ? loginText('login_apple_music_sign_in_required') : loginText('login_spotify_oauth_note')));
      return;
    }
    setManualCookieOpenForProvider(loginProvider, true);
    updateLoginProviderUi();
    var input = document.getElementById('qq-cookie-input');
    if (input) setTimeout(function () { try { input.focus({ preventScroll: true }); } catch (e) { input.focus(); } }, 80);
    return;
  }
  setManualCookieOpenForProvider(loginProvider, false);
  updateLoginProviderUi();
  setTimeout(openProviderWebLogin, 120);
}

var pendingCookieExportProvider = '';
function providerCookieExportLabel(provider) {
  provider = normalizeLoginProviderKey(provider);
  var meta = platformMeta(provider);
  return meta && meta.label || (provider === 'spotify' ? 'Spotify' : provider);
}
function offerLoginCookieExport(provider, info) {
  provider = normalizeLoginProviderKey(provider);
  if (!hasPlatformLogin(provider) && !(info && info.loggedIn)) return;
  markLoginWorkflowConnected(provider);
  updateLoginNodeGraphUi();
  pendingCookieExportProvider = provider;
  var label = providerCookieExportLabel(provider);
  var prompt = document.getElementById('cookie-export-prompt');
  var title = document.getElementById('cookie-export-title');
  var desc = document.getElementById('cookie-export-desc');
  if (title) title.textContent = loginText('login_export_cookie_prefix') + label + loginText('login_export_cookie_suffix');
  if (desc) desc.textContent = loginText('login_cookie_filename_prefix') + label + loginText('login_cookie_filename_suffix');
  if (prompt) prompt.classList.add('show');
}
function dismissCookieExportPrompt() {
  pendingCookieExportProvider = '';
  var prompt = document.getElementById('cookie-export-prompt');
  if (prompt) prompt.classList.remove('show');
}
async function confirmCookieExportPrompt() {
  var provider = pendingCookieExportProvider;
  dismissCookieExportPrompt();
  if (!provider) return;
  var api = window.desktopWindow;
  if (!api || typeof api.exportLoginCookie !== 'function') {
    showToast(loginText('login_export_desktop_only'));
    return;
  }
  try {
    var result = await api.exportLoginCookie(provider);
    if (result && result.ok) showToast(loginText('login_cookie_exported'));
    else showToast(backendText(result, null, loginText('login_no_cookie_to_export')));
  } catch (e) {
    showToast(loginText('login_export_cookie_failed'));
  }
}

async function showLoginModal(opts) {
  opts = opts || {};
  loginProvider = opts.provider ? normalizeLoginProviderKey(opts.provider) : 'netease';
  var modal = document.getElementById('login-modal');
  if (typeof setLoginEasterEggMode === 'function' &&
      (!loginEasterEggState || !loginEasterEggState.ready || !loginEasterEggState.unlocked)) {
    setLoginEasterEggMode(true);
  }
  openGsapModal(modal);
  var unlocked = typeof prepareLoginEasterEggGate === 'function'
    ? await prepareLoginEasterEggGate()
    : true;
  if (!unlocked) return;
  resumeLoginModalAfterGate();
}
function resumeLoginModalAfterGate() {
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
    hasLoginWorkflowConnection(loginProvider) || loginWorkflowPendingProvider === loginProvider
  );
  updateLoginProviderUi();
  ensureSpotifyStatusFresh();
  scheduleLoginWorkflowEdges('open');
}
function closeLoginModal() {
  stopQrPoll();
  setLoginAuthDrawerOpen(false);
  closeGsapModal(document.getElementById('login-modal'));
}
function setLoginProvider(provider, silent) {
  loginProvider = normalizeLoginProviderKey(provider);
  loginRefreshRequestSeq += 1;
  updateLoginProviderUi();
  ensureSpotifyStatusFresh();
  if (!silent && document.getElementById('login-modal').classList.contains('show')) refreshQr();
}

// 启动期的 /api/spotify/status 如果失败过一次，之后不会立刻重试（定时器是 45 秒）。
// 那段时间里四步向导会全停在「第一步 进行中」，授权按钮是灰的 —— 用户看到的就是
// "让我去登录，但按钮点不动"。打开 Spotify 面板时补一次查询，代价是一个本地请求。
// The startup status call can fail once and is not retried until the 45s timer, which pins the
// wizard on step 1 with a greyed-out authorize button. Re-ask when the Spotify panel opens.
function ensureSpotifyStatusFresh(done) {
  if (loginProvider !== 'spotify') return;
  if (spotifyLoginStatus && spotifyLoginStatus.oauthConfigured) {
    if (typeof done === 'function') done();
    return;
  }
  refreshSpotifyLoginStatus().then(function () {
    if (loginProvider !== 'spotify') return;
    updateLoginProviderUi();
    renderSpotifySetupWizard();
    if (typeof done === 'function') done();
  }).catch(function () { });
}
function qishuiPublicSearchReady() {
  return !!(qishuiLoginStatus && (qishuiLoginStatus.searchReady || qishuiLoginStatus.publicCatalog));
}
function qishuiLoginStatusText(info) {
  info = info || qishuiLoginStatus || {};
  if (info.reauthRequired) return loginText('login_qishui_expired');
  if (info.stale) return loginText('login_qishui_unavailable');
  if (info.webSession) return loginText('login_qishui_connected');
  return loginText('login_scan_douyin_qr');
}
function spotifyLoginStatusText(info) {
  info = info || spotifyLoginStatus || {};
  if (info.loggedIn) return loginText('login_spotify_connected_prefix_2') + (info.product === 'premium' ? 'Premium' : (info.product ? String(info.product).toUpperCase() : loginText('login_plan_unknown'))) + loginText('login_spotify_syncable_suffix');
  if (info.reauthRequired) return loginText('login_spotify_grant_expired');
  if (info.stale) return loginText('login_spotify_session_expired');
  if (info.localConfigMissing) return loginText('login_spotify_not_connected');
  if (info.oauthConfigured) return loginText('login_spotify_ready_connect');
  if (info.configured || info.searchReady) return loginText('login_spotify_search_ready');
  var missing = info.oauthMissing && info.oauthMissing.length ? (loginText('login_missing_prefix') + info.oauthMissing.join(', ')) : '';
  return loginText('login_spotify_dashboard_hint') + missing;
}
function normalizeAppleMusicLoginStatus(info) {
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

function appleMusicLoginStatusText(info) {
  info = info || appleMusicLoginStatus || {};
  if (info.loggedIn) return loginText('login_apple_music_connected', 'Apple Music 已连接') + (info.nickname ? (' · ' + info.nickname) : '');
  if (info.error === 'auth-required') return loginText('login_apple_music_sign_in_required', '请先在 Apple Music 窗口内登录。');
  if (info.error === 'window-unavailable') return loginText('login_apple_music_window_failed', 'Apple Music 窗口打不开，请稍后重试。');
  if (info.error === 'runtime-unavailable') return loginText('login_apple_music_runtime_unavailable', 'Apple Music 组件未安装或未能启动。');
  return loginText('login_apple_music_not_connected', '尚未连接 Apple Music');
}

// ── Apple Music 接入进度（对应 index.html 的 #apple-music-wizard）──────────────────
// 与 Spotify 向导同一个思想：每一步都必须能由**真实回包**判断，不做假进度条。
// 四步分别是：组件起来（任何非 runtime-unavailable 的应答）→ 页面就绪（不再是 not-ready）
// → 账号确认（accountStatus 成功）→ 歌单自检（真的读到了歌单）。
// Same idea as the Spotify wizard, but every stage is derived from a real reply.
var appleMusicSetupStages = { runtime: false, page: false, account: false };

function noteAppleMusicSetupResult(result) {
  var error = result && result.ok === false ? String(result.error || '') : '';
  if (error === 'runtime-unavailable') {
    appleMusicSetupStages.runtime = false;
    appleMusicSetupStages.page = false;
    appleMusicSetupStages.account = false;
    return;
  }
  appleMusicSetupStages.runtime = true;
  if (error !== 'not-ready' && error !== 'request-failed') appleMusicSetupStages.page = true;
  if (result && result.ok === true) appleMusicSetupStages.account = true;
  else if (error === 'auth-required') appleMusicSetupStages.account = false;
}

function appleMusicSetupCompletion() {
  return {
    1: !!appleMusicSetupStages.runtime,
    2: !!appleMusicSetupStages.page,
    3: !!appleMusicSetupStages.account || !!(appleMusicLoginStatus && appleMusicLoginStatus.loggedIn),
    4: !!(appleMusicPlaylists && appleMusicPlaylists.length)
  };
}

function appleMusicSetupNote(step, done) {
  if (!step) return loginModalUtilsText('login_am_setup_ready', '已就绪：组件、页面、账号、歌单都能读到。');
  if (step === 1) return loginModalUtilsText('login_am_setup_runtime', '正在启动 Apple Music 组件，首次需要十几秒…');
  if (step === 2) return loginModalUtilsText('login_am_setup_page', '组件已启动，正在加载 Apple Music 页面…');
  if (step === 3) {
    var error = appleMusicLoginStatus && appleMusicLoginStatus.error;
    if (error === 'auth-required') return loginModalUtilsText('login_am_setup_signin', '页面已就绪，请在官方窗口里登录 Apple Music。');
    return loginModalUtilsText('login_am_setup_account', '正在确认账号与地区…');
  }
  return loginModalUtilsText('login_am_setup_library', '账号已确认，正在读取歌单…');
}

function renderAppleMusicSetupWizard() {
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
  if (recheck) recheck.disabled = !!appleMusicLoginBusy;
}

function recheckAppleMusicSetup() {
  if (typeof refreshAppleMusicLoginStatus !== 'function') return;
  var recheck = document.getElementById('apple-music-progress-recheck');
  if (recheck) recheck.disabled = true;
  Promise.resolve(refreshAppleMusicLoginStatus(true)).then(function () {
    if (typeof refreshUserPlaylists === 'function') refreshUserPlaylists(true);
    if (typeof updateLoginProviderUi === 'function') updateLoginProviderUi();
  }).catch(function () { }).then(function () {
    if (recheck) recheck.disabled = false;
  });
}

// 🔴 未登录就**不碰** companion：Apple 的宿主是 WebView2，拉起来要十几秒、几百兆内存，
// 给一个从没链过 Apple 的人付这份成本完全没必要。三个闸门：
//   1. `force`（用户在登录界面里主动点了检测）——放行；
//   2. 缓存说"登着"——放行（懒验证，见下）；
//   3. 其余情况一律不发起请求，直接返回当前状态。
// 另外加一层 TTL：验证过 5 分钟内不重复验证，反复开歌单不会每次都跑一次十几秒的 accountStatus。
// Never touch the companion unless the account is (or was) signed in; also throttle re-checks.
var APPLE_MUSIC_STATUS_TTL_MS = 5 * 60 * 1000;
var appleMusicLoginStatusCheckedAt = 0;

async function refreshAppleMusicLoginStatus(force) {
  if (!force) {
    var cachedLoggedIn = !!(appleMusicLoginStatus && appleMusicLoginStatus.loggedIn);
    // 缓存说登着也要区分"还没验过"和"刚验过"：fromCache 表示还没验，值得跑一次；
    // 已经验过就按 TTL 走。
    var fresh = appleMusicLoginStatusCheckedAt
      && (Date.now() - appleMusicLoginStatusCheckedAt) < APPLE_MUSIC_STATUS_TTL_MS
      && !(appleMusicLoginStatus && appleMusicLoginStatus.fromCache);
    if (!cachedLoggedIn || fresh) return appleMusicLoginStatus;
  }
  var status = await refreshAppleMusicLoginStatusCore();
  // 只有"真的答上了"才记 TTL：热身/超时这种未知结果要允许下次再试，否则一次没答上
  // 就会把状态按在缓存里五分钟。
  // Only a definitive answer starts the TTL; unknown results must stay retryable.
  if (!status || !status.fromCache) appleMusicLoginStatusCheckedAt = Date.now();
  // 登录态的每次落定都记一笔：用户报"登录会掉"时，能看出是 Apple 回 401 还是我们这边没答上。
  if (status && !status.fromCache && typeof logEvent === 'function') {
    logEvent('account', 'apple-music-status', {
      loggedIn: !!status.loggedIn, error: status.error || '', storefront: status.storefront || '',
    }, status.loggedIn ? 'info' : 'warn');
  }
  renderAppleMusicSetupWizard();
  return status;
}
// 传输层失败 = 我们压根没拿到 Apple 的答复（宿主卡死、超时、通道断开、服务端转发失败）。
// 这类结果只说明"不知道"，**不能**当成"用户退出了"——只有 Apple 明确回 401/403 才算。
// Transport failures mean "no answer", never "signed out"; only Apple's 401/403 does.
// 错误码的**唯一**分类表在 08-account/tribute-to-steve-jobs.js 的 appleMusicErrorInfo()。
// 这里只问一句"是不是传输层失败"，不再自己维护一份码表（以前两份码表就是这么分叉的）。
// The only classification table lives in tribute-to-steve-jobs.js; this just asks the question.
function isAppleMusicTransportFailure(result) {
  if (!result || result.ok === true) return false;
  if (typeof appleMusicErrorInfo === 'function') {
    var info = appleMusicErrorInfo(result.error);
    return info.kind === 'transport' && info.signedOut !== true;
  }
  return false;
}
async function refreshAppleMusicLoginStatusCore() {  var api = window.desktopWindow;
  if (!api || typeof api.appleMusicRequest !== 'function') {
    appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: false, error: 'runtime-unavailable' });
    return appleMusicLoginStatus;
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
      appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: true, error: result.error });
      forgetCachedProviderLoginStatus('applemusic');
    } else if (result && result.ok === true) {
      appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: true, configured: true, data: result.data || {} });
      rememberProviderLoginStatus('applemusic', appleMusicLoginStatus);
      // 「曾经链接过」的标记只增不清：显示缓存会因为登出/误判被删掉，但只要这个标记还在，
      // 启动预热就仍然会跑，面板不会因为一次误清就永远停在"未载入"。
      // A write-once "was linked" flag so a wiped status cache does not disable the startup warm-up.
      try { window.localStorage.setItem('mr.applemusic.linked', '1'); } catch (e) { }
    } else if (appleMusicLoginStatus.fromCache) {
      // 我们这边没答上来（宿主未就绪 / 请求失败）：保留上次的状态，别让首帧跳一下。
      // Our side did not answer (host not ready, request failed): keep what we had.
      return appleMusicLoginStatus;
    } else if (isAppleMusicTransportFailure(result)) {
      // 🔴 宿主卡死 / 超时 / 通道断开 ≠ 用户退出登录。以前这类结果会一路掉到下面的 else，
      // 被判成未登录 —— 用户看到的就是"明明在 Apple Music 里登录着，MR 却显示未连接"。
      // 一次询问没答上来只说明"不知道"，保留原状态，等下一次刷新。
      // A hung host or a timeout is not a sign-out. Only Apple answering 401/403 is.
      return appleMusicLoginStatus;
    } else {
      appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: true, error: (result && result.error) || 'request-failed' });
    }
  } catch (e) {
    noteAppleMusicSetupResult({ ok: false, error: 'request-failed' });
    if (appleMusicLoginStatus.fromCache) return appleMusicLoginStatus;
    appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: true, error: 'request-failed' });
  }
  return appleMusicLoginStatus;
}

// 窗口先开，状态后查。
// 冷启动的宿主（WebView2）要先加载 music.apple.com 才能在页面里执行 accountStatus，实测第一次
// 要 12~25 秒。以前它排在 showWindow 前面，用户点完「连接」要干等半分钟才看到窗口，看起来就是
// "登录窗口拉不起来"；再加上宿主加载页面失败会整个退出，第二次点击还要重新拉一次宿主。
// Open the window first and read the status afterwards: the first accountStatus of a cold host has
// to wait for music.apple.com to load (measured 12–25 s), and running it before showWindow made the
// button look dead. A host that fails to load its page exits as well, so open-window gets one retry.
async function openAppleMusicWindow() {
  var api = window.desktopWindow;
  if (!api || typeof api.appleMusicRequest !== 'function') return null;
  var shown = await api.appleMusicRequest('showWindow', {});
  if (shown && shown.ok !== false) return shown;
  // 宿主已在 navigation-failed 时退出，下一次请求会重新拉起它；替用户补这一次重试。
  // The host exits on navigation-failed; the client spawns a new one on the next request.
  await new Promise(function (resolve) { setTimeout(resolve, 1500); });
  return await api.appleMusicRequest('showWindow', {});
}

async function openAppleMusicLogin() {
  if (appleMusicLoginBusy) return;
  var api = window.desktopWindow;
  if (!api || typeof api.appleMusicRequest !== 'function') {
    appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: false, error: 'runtime-unavailable' });
    updateLoginProviderUi();
    return;
  }
  appleMusicLoginBusy = true;
  updateLoginProviderUi();
  try {
    // 窗口永远要能打开。以前这里只在"未登录"时才 showWindow，结果账号一但连着（窗口被藏起来）
    // 按钮就彻底失效 —— 表现就是"登录窗口拉不起来"，而按文案它本该是"重新打开"。
    // The window must always open: showing it only when signed out made the button a no-op once an
    // account was connected, which is exactly the "the login window won't come up" symptom.
    var shown = await openAppleMusicWindow();
    if (!shown || shown.ok === false) {
      appleMusicLoginStatus = normalizeAppleMusicLoginStatus({ loggedIn: false, configured: true, error: 'window-unavailable' });
      showToast(loginText('login_apple_music_window_failed', 'Apple Music 窗口打不开，请稍后重试。'));
      return;
    }
    // 窗口里就是 music.apple.com，账户会话也只在那个页面里建立；点「登录」这一步只能由用户完成。
    // The window is music.apple.com itself and the Apple session lives in that page, so the user has
    // to press 登录 inside the window; the app can only poll for the account.
    if (!appleMusicLoginStatus.loggedIn) showToast(loginText('login_apple_music_sign_in_required', '请先在 Apple Music 窗口内登录。'));
    await refreshAppleMusicLoginStatus(true);
    updateLoginProviderUi();
    // 只有"这一次真的问到了已登录"才收工。缓存顶上来的已登录不算：宿主可能还没答上来，
    // 直接 return 会让轮询根本不启动，用户在窗口里登完也看不到状态变化。
    // Only a state confirmed by this very call ends the flow. A cached "signed in" does not: the
    // host may not have answered yet, and returning here would never start the sign-in poll.
    if (appleMusicLoginStatus.loggedIn && !appleMusicLoginStatus.fromCache) return;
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
    if (appleMusicLoginStatus.loggedIn) {
      try { await api.appleMusicRequest('hideWindow', {}); } catch (e) { }
      try { if (typeof refreshUserPlaylists === 'function') await refreshUserPlaylists(true); } catch (e) { }
    }
  } finally {
    appleMusicLoginBusy = false;
    updateLoginProviderUi();
  }
}

function parseSpotifyConfigInput(text) {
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
async function openSpotifyDeveloperDashboard() {
  try {
    var api = window.desktopWindow;
    if (api && typeof api.openUpdatePage === 'function') await api.openUpdatePage(SPOTIFY_DEVELOPER_DASHBOARD_URL);
    else window.open(SPOTIFY_DEVELOPER_DASHBOARD_URL, '_blank');
  } catch (e) { }
  showToast(loginText('login_spotify_dashboard_opened'));
}
async function copySpotifyRedirectUri() {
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
  showToast(ok ? loginText('login_callback_copied') : loginText('login_copy_callback_failed'));
}

function spotifySetupCurrentStep() {
  var configReady = !!(spotifyLoginStatus && spotifyLoginStatus.oauthConfigured);
  var loggedIn = !!(spotifyLoginStatus && spotifyLoginStatus.loggedIn);
  if (!configReady) return 1;
  // 回调检测不再当门禁。它只是一次"端口有没有被别人占"的排查，内置客户端根本不需要登记回调；
  // 把它设成前置条件的结果是：配置已就绪，但「授权登录」卡片被锁成灰的（opacity .52），
  // 用户看到的正是"让我去登录，可按钮点不动"。
  // Callback probing is diagnostics, not a gate. With the bundled client there is nothing to
  // register, so requiring a manual probe first only greys out the authorize card.
  if (!loggedIn) return 3;
  return 4;
}

// 「回调检测」这一步的完成态：真的探测过，或者服务端已确认回调地址合法。
// 后者让刚打开向导、还没手动点过检测的用户也能看到这一步是绿的。
// Step 2 counts as done once the server confirms the redirect URI, not only after a manual probe.
function spotifySetupCallbackStepDone() {
  if (spotifySetupCallbackReady) return true;
  if (spotifyLoginStatus && spotifyLoginStatus.loggedIn) return true;
  return !!(spotifyLoginStatus && spotifyLoginStatus.redirectValid);
}

function setSpotifySetupOverall(message, kind) {
  var node = document.getElementById('spotify-setup-overall');
  if (!node) return;
  node.textContent = message || loginText('login_spotify_auto_detect_hint');
  node.className = 'spotify-setup-overall' + (kind ? (' ' + kind) : '');
}

// 授权地址只在主进程里存在。不把它显示出来，用户在"没跳浏览器"时连手动粘贴的机会都没有。
// The authorize URL only exists in the main process. Without surfacing it, a user whose browser
// never opened has nothing to paste anywhere.
function setSpotifySetupAuthUrl(url) {
  spotifySetupAuthUrl = String(url || '');
  var row = document.getElementById('spotify-setup-auth-url');
  var text = document.getElementById('spotify-setup-auth-url-text');
  if (!row || !text) return;
  if (!spotifySetupAuthUrl) {
    row.hidden = true;
    text.textContent = '';
    text.removeAttribute('title');
    return;
  }
  text.textContent = spotifySetupAuthUrl;
  text.title = spotifySetupAuthUrl;
  row.hidden = false;
}

function copySpotifySetupAuthUrl() {
  if (!spotifySetupAuthUrl) return;
  var clipboard = navigator.clipboard;
  if (!clipboard || typeof clipboard.writeText !== 'function') {
    showToast(loginText('login_copy_callback_failed'));
    return;
  }
  clipboard.writeText(spotifySetupAuthUrl).then(function () {
    showToast(loginText('login_spotify_auth_url_copied'));
  }, function () {
    showToast(loginText('login_copy_callback_failed'));
  });
}

function spotifySetupEscapeHtml(value) {
  return String(value == null ? '' : value).replace(/[&<>"']/g, function (char) {
    return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[char];
  });
}

function renderSpotifySetupChecks() {
  var root = document.getElementById('spotify-setup-check-list');
  if (!root) return;
  var checks = spotifySetupDiagnostics && Array.isArray(spotifySetupDiagnostics.checks)
    ? spotifySetupDiagnostics.checks.filter(function (check) {
      return ['profile', 'scopes', 'library', 'playlists'].indexOf(check && check.id) >= 0;
    })
    : [];
  if (!checks.length) {
    root.innerHTML = loginText('login_spotify_setup_checks_html');
    return;
  }
  root.innerHTML = checks.map(function (check) {
    var title = spotifySetupEscapeHtml(check && check.title || loginText('login_api'));
    var message = spotifySetupEscapeHtml(check && check.message || '');
    return '<span class="spotify-setup-check ' + (check && check.ok ? 'ok' : 'fail') + '" title="' + message + '">' + title + '</span>';
  }).join('');
}

function renderSpotifySetupWizard() {
  var wizard = document.getElementById('spotify-setup-wizard');
  if (!wizard) return;
  var configReady = !!(spotifyLoginStatus && spotifyLoginStatus.oauthConfigured);
  var loggedIn = !!(spotifyLoginStatus && spotifyLoginStatus.loggedIn);
  var diagnosticsReady = !!(spotifySetupDiagnostics && spotifySetupDiagnostics.ready);
  // 限流不是"正在检测"，卡片角标要说实话，否则界面看起来就是卡死在进行中。
  // Throttled is not "checking": the badge must say so, otherwise it reads as a frozen spinner.
  var rateLimitedNow = !!(spotifySetupDiagnostics && spotifySetupDiagnostics.rateLimited);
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
      else if (spotifySetupBusy) state.textContent = loginText('login_checking');
      else if (rateLimitedNow && step === 4) state.textContent = loginText('login_spotify_rate_limited_short');
      else state.textContent = loginText('login_in_progress');
    }
  });
  var input = document.getElementById('spotify-setup-client-id');
  if (input && !input.value && spotifyLoginStatus && spotifyLoginStatus.clientId) input.value = spotifyLoginStatus.clientId;
  var redirectUri = spotifyLoginStatus && spotifyLoginStatus.redirectUri || SPOTIFY_REDIRECT_URI;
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
  if (saveButton) saveButton.disabled = spotifySetupBusy || spotifyConfigBusy || spotifyOAuthBusy;
  if (callbackButton) callbackButton.disabled = !configReady || spotifySetupBusy || spotifyOAuthBusy;
  if (authButton) {
    // 内置客户端不需要用户先跑回调检测；按钮始终可用，检测保留为诊断步骤。
    // The bundled client needs no callback preflight; keep the check as diagnostics only.
    authButton.disabled = !configReady || spotifySetupBusy || spotifyOAuthBusy;
    authButton.textContent = spotifyOAuthBusy ? loginText('login_wait_browser_auth') : (loggedIn ? loginText('login_reauthorize_spotify') : loginText('login_open_browser_auth'));
  }
  if (diagnoseButton) diagnoseButton.disabled = !loggedIn || spotifySetupBusy || spotifyOAuthBusy;
  renderSpotifySetupChecks();
}

async function saveSpotifySetupClientId() {
  if (spotifySetupBusy || spotifyConfigBusy || spotifyOAuthBusy) return;
  var input = document.getElementById('spotify-setup-client-id');
  var clientId = String(input && input.value || '').replace(/\s+/g, '').trim();
  if (!clientId) {
    setSpotifySetupOverall(loginText('login_paste_dashboard_id'), 'fail');
    if (input) input.focus();
    return;
  }
  spotifyConfigBusy = true;
  spotifySetupBusy = true;
  setSpotifySetupOverall(loginText('login_saving_verifying_client_id'));
  renderSpotifySetupWizard();
  try {
    var info = await apiJson('/api/spotify/config', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ clientId: clientId, redirectUri: SPOTIFY_REDIRECT_URI }),
      // 后端会顺带刷新一次登录态（有令牌时会回源 Spotify）。必须设超时，
      // 否则网络半通时按钮会永远停在"检测中"且再也点不动。
      // The backend re-checks the session (hitting Spotify when a token exists). A timeout is
      // mandatory: on a half-broken network the button would spin in "checking" forever.
      timeoutMs: 25000
    });
    if (!info || info.ok === false || info.error) throw new Error(backendText(info, null, loginText('login_client_id_save_failed')));
    spotifyLoginStatus = normalizeSpotifyLoginStatus(info);
    // 这条路径不经过 refreshSpotifyLoginStatus，缓存要在这里单独更新，否则"刚授权完"的状态
    // 只活在当前进程里，下次启动又要等一次网络往返。
    // This path bypasses refreshSpotifyLoginStatus, so the display cache is updated here; otherwise
    // a session established right now would not survive to the next launch.
    rememberProviderLoginStatus('spotify', spotifyLoginStatus);
    spotifySetupCallbackReady = false;
    spotifySetupDiagnostics = null;
    setSpotifySetupOverall(loginText('login_client_id_format_ok'), 'success');
  } catch (error) {
    setSpotifySetupOverall(spotifyCheckTimeoutText(error) || (error && error.message) || loginText('login_client_id_save_failed'), 'fail');
  } finally {
    spotifyConfigBusy = false;
    spotifySetupBusy = false;
    // 关键：这一步必须显式重绘向导。只调 updateLoginProviderUi() 时，卡片右上角的
    // 状态字会停留在上一次渲染（趁 busy=true 写的"检测中…"），用户看到的就是卡死。
    // Redraw the wizard explicitly. Relying on updateLoginProviderUi() alone left the card
    // badge frozen at the last render — the one written while busy was still true.
    renderSpotifySetupWizard();
    updateLoginProviderUi();
  }
}

// 请求超时（AbortController）在 Chromium 里抛的是 AbortError，直接显示原文是英文报错。
// An aborted fetch surfaces as AbortError; show a localized line instead of the raw English.
function spotifyCheckTimeoutText(error) {
  if (!error || (error.name !== 'AbortError' && !/aborted/i.test(String(error.message || '')))) return '';
  return loginText('login_spotify_check_timeout');
}

async function verifySpotifySetupCallback(silent) {
  if (spotifySetupBusy || spotifyOAuthBusy) return false;
  var api = window.desktopWindow;
  if (!api || typeof api.verifySpotifyMusicSetup !== 'function') {
    spotifySetupCallbackReady = false;
    setSpotifySetupOverall(loginText('login_not_desktop_env'), 'fail');
    renderSpotifySetupWizard();
    return false;
  }
  spotifySetupBusy = true;
  if (!silent) setSpotifySetupOverall(loginText('login_checking_callback'));
  renderSpotifySetupWizard();
  try {
    var result = await api.verifySpotifyMusicSetup();
    spotifySetupCallbackReady = !!(result && result.ok && result.callbackReady);
    setSpotifySetupOverall(result && result.message || (spotifySetupCallbackReady ? loginText('login_callback_check_passed') : loginText('login_local_callback_check_failed')), spotifySetupCallbackReady ? 'success' : 'fail');
    return spotifySetupCallbackReady;
  } catch (error) {
    spotifySetupCallbackReady = false;
    setSpotifySetupOverall(spotifyCheckTimeoutText(error) || (error && error.message) || loginText('login_local_callback_check_failed'), 'fail');
    return false;
  } finally {
    spotifySetupBusy = false;
    renderSpotifySetupWizard();
  }
}

async function runSpotifySetupDiagnostics(force) {
  if (spotifySetupBusy) return spotifySetupDiagnostics;
  spotifySetupBusy = true;
  setSpotifySetupOverall(loginText('login_spotify_verify_profile'));
  renderSpotifySetupWizard();
  try {
    // 自检要串行跑 profile/scopes/library/playlists 四项，后端每项自己带 9 秒超时，
    // 这里给整轮留足余量，但绝不允许无限等待。
    var spotifySetupDiagnosticsResult = await apiJson('/api/spotify/setup/diagnostics?t=' + Date.now(), { timeoutMs: 45000 });
    spotifySetupDiagnostics = spotifySetupDiagnosticsResult;
    var ready = !!(spotifySetupDiagnostics && spotifySetupDiagnostics.ready);
    if (spotifySetupDiagnostics && spotifySetupDiagnostics.rateLimited) {
      // 限流不是失败：后端一个上游请求都没发（冷却中），这里也说清楚是"等一等"，
      // 并排一次重试，而不是让用户以为哪里配错了。
      // Throttling is not a failure: the backend sent zero upstream calls during the cooldown.
      // Say "wait", schedule one retry, and stop implying the setup is wrong.
      var waitSeconds = Number(spotifySetupDiagnostics.retryAfterSeconds) || 30;
      setSpotifySetupOverall(spotifyRateLimitWaitText(waitSeconds), 'wait');
      scheduleSpotifyRateLimitRetry(waitSeconds);
      return spotifySetupDiagnostics;
    }
    setSpotifySetupOverall(spotifySetupDiagnostics && spotifySetupDiagnostics.message || (ready ? loginText('login_spotify_all_apis_ok') : loginText('login_some_apis_failed')), ready ? 'success' : 'fail');
    return spotifySetupDiagnostics;
  } catch (error) {
    spotifySetupDiagnostics = { ready: false, checks: [], message: spotifyCheckTimeoutText(error) || (error && error.message) || loginText('login_spotify_check_failed') };
    setSpotifySetupOverall(spotifySetupDiagnostics.message, 'fail');
    return spotifySetupDiagnostics;
  } finally {
    spotifySetupBusy = false;
    renderSpotifySetupWizard();
  }
}

// 长退避（最长半小时）时"约 1800 秒后"没人愿意读，超过一分半就换算成分钟。
// Long backoffs (up to 30 min) read badly as "1800 seconds"; switch to minutes past ~90s.
function spotifyRateLimitWaitText(seconds, kind) {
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

// 限流解除后自动接上一次检查。只排一次，且只在这一轮确实还在限流时排。
// 延迟跟着后端的退避窗口走（最长半小时），再加一点抖动，避免几个入口同时撞上去。
// Reschedule exactly one check after the cooldown; the delay follows the backend's backoff
// window (up to 30 min) plus jitter so several callers do not stampede at the same millisecond.
function scheduleSpotifyRateLimitRetry(seconds) {
  if (spotifyRateLimitRetryTimer) clearTimeout(spotifyRateLimitRetryTimer);
  var baseMs = Math.max(5000, Math.min(1800000, (Number(seconds) || 30) * 1000));
  var delayMs = baseMs + 1000 + Math.floor(Math.random() * 4000);
  spotifyRateLimitRetryTimer = setTimeout(function () {
    spotifyRateLimitRetryTimer = 0;
    if (loginProvider !== 'spotify') return;
    refreshSpotifyLoginStatus().then(function (info) {
      if (loginProvider !== 'spotify') return;
      updateLoginProviderUi();
      renderSpotifySetupWizard();
      if (info && info.loggedIn && !info.rateLimited) runSpotifySetupDiagnostics(true);
    }).catch(function () { });
  }, delayMs);
}

function scheduleSpotifySetupAutoCheck() {
  if (loginProvider !== 'spotify') return;
  var key = [spotifyLoginStatus && spotifyLoginStatus.oauthConfigured ? 1 : 0, spotifyLoginStatus && spotifyLoginStatus.loggedIn ? 1 : 0].join(':');
  if (spotifySetupAutoCheckKey === key) return;
  spotifySetupAutoCheckKey = key;
  setTimeout(async function () {
    if (loginProvider !== 'spotify') return;
    if (loginProvider === 'spotify' && spotifyLoginStatus && spotifyLoginStatus.loggedIn) await runSpotifySetupDiagnostics(false);
  }, 80);
}
function openQishuiPublicSearch() {
  closeLoginModal();
  if (typeof setSearchMode === 'function') setSearchMode('qishui');
  var input = document.getElementById('search-input');
  if (input) {
    setTimeout(function () {
      try { input.focus({ preventScroll: true }); } catch (e) { try { input.focus(); } catch (_) { } }
    }, 60);
  }
  showToast(loginText('login_qishui_search_match'));
}
function updateLoginProviderUi() {
  var meta = platformMeta(loginProvider);
  var isQQ = loginProvider === 'qq';
  var isKugou = loginProvider === 'kugou';
  var isQishui = loginProvider === 'qishui';
  var isNetease = loginProvider === 'netease';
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
  var qishuiBusy = !!(qishuiTokenBusy || qishuiOAuthBusy);
  var isSpotify = loginProvider === 'spotify';
  var isAppleMusic = loginProvider === 'applemusic';
  var spotifyBtn = document.getElementById('login-provider-spotify');
  var appleMusicBtn = document.getElementById('login-provider-applemusic');
  var loginDrawer = document.getElementById('login-auth-drawer');
  var loginModalPanel = document.querySelector('#login-modal .dual-login-modal');
  var spotifyWizard = document.getElementById('spotify-setup-wizard');
  var canOpenSpotifyOAuth = !!(window.desktopWindow && typeof window.desktopWindow.openSpotifyMusicLogin === 'function');
  var canOpenAppleMusic = !!(window.desktopWindow && typeof window.desktopWindow.appleMusicRequest === 'function');
  var spotifyBusy = !!(spotifyConfigBusy || spotifyOAuthBusy);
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
      qqCard.disabled = appleMusicLoginBusy || !canOpenAppleMusic;
      var amMark = qqCard.querySelector('b');
      var amLabel = qqCard.querySelector('span');
      if (amMark) amMark.textContent = 'AM';
      if (amLabel) amLabel.textContent = appleMusicLoginBusy
        ? loginText('login_apple_music_waiting', '等待 Apple Music 登录…')
        : (appleMusicLoginStatus.loggedIn ? loginText('login_apple_music_reopen', '重新打开 Apple Music 窗口') : loginText('login_apple_music_open', '打开 Apple Music 登录窗口'));
    }
    if (st) {
      st.className = 'preview';
      st.textContent = appleMusicLoginStatusText();
    }
    if (refreshBtn) {
      refreshBtn.disabled = appleMusicLoginBusy || !canOpenAppleMusic;
      refreshBtn.textContent = appleMusicLoginBusy ? loginText('login_apple_music_waiting', '等待 Apple Music 登录…') : loginText('login_apple_music_connect', '连接 Apple Music');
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
    if (qqCookieInput) qqCookieInput.placeholder = spotifyLoginStatus.oauthConfigured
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
      qqCookieSaveBtn.textContent = spotifyConfigBusy ? loginText('login_saving') : (spotifyOAuthBusy ? loginText('login_wait_authorize') : loginText('login_save_and_authorize'));
    }
    if (qqCard) {
      qqCard.style.display = '';
      qqCard.disabled = spotifyBusy || !canOpenSpotifyOAuth || !spotifyLoginStatus.oauthConfigured;
      var spCardMark = qqCard.querySelector('b');
      var spCardLabel = qqCard.querySelector('span');
      if (spCardMark) spCardMark.textContent = 'SP';
      if (spCardLabel) spCardLabel.textContent = spotifyOAuthBusy ? loginText('login_wait_spotify_auth') : (spotifyLoginStatus.oauthConfigured ? loginText('login_open_spotify_auth') : loginText('login_save_client_id_first'));
    }
    if (st) {
      st.className = 'preview';
      st.textContent = spotifyLoginStatusText();
    }
    if (refreshBtn) {
      refreshBtn.disabled = spotifyBusy || !canOpenSpotifyOAuth;
      refreshBtn.textContent = spotifyConfigBusy ? loginText('login_saving') : (spotifyOAuthBusy ? loginText('login_wait_authorize') : (spotifyLoginStatus.oauthConfigured ? loginText('login_connect_spotify') : loginText('login_save_and_authorize')));
      refreshBtn.onclick = spotifyLoginStatus.oauthConfigured ? openSpotifyWebLogin : submitSpotifyConfigLogin;
    }
    renderSpotifySetupWizard();
    scheduleSpotifySetupAutoCheck();
    updateLoginNodeGraphUi();
    return;
  }
  if (qqPanel) qqPanel.classList.remove('spotify-guide-panel');
  if (spotifyBtn) spotifyBtn.classList.toggle('active', false);
  if (appleMusicBtn) appleMusicBtn.classList.toggle('active', false);
  if (neteaseBtn) neteaseBtn.classList.toggle('active', loginProvider === 'netease');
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
  var manualCookieOpen = isManualCookieOpenForProvider(loginProvider);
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
    qqCard.disabled = isQishui ? (qishuiBusy || !canUseQishuiQrLogin) : (isQQ ? !!qqWebLoginBusy : (isKugou ? !!kugouWebLoginBusy : !!neteaseWebLoginBusy));
    var cardMark = qqCard.querySelector('b');
    var cardLabel = qqCard.querySelector('span');
    if (cardMark) cardMark.textContent = isQQ ? 'QQ' : (isKugou ? 'KG' : (isQishui ? 'QS' : 'NE'));
    if (cardLabel) cardLabel.textContent = isQQ
      ? (qqWebLoginBusy ? loginText('wait_scan_confirm', '等待扫码确认') : (qqLoginStatus.loggedIn ? loginText('login_reopen_sync_vip') : loginText('login_open_qq_window', '打开官方扫码窗口')))
      : (isKugou ? (kugouWebLoginBusy ? loginText('login_wait_confirm') : loginText('open_login_window', '打开官方登录窗口')) : (isQishui ? (qishuiOAuthBusy ? loginText('login_generating_qr') : loginText('login_scan_qishui')) : (neteaseWebLoginBusy ? loginText('wait_scan_confirm', '等待扫码确认') : loginText('open_login_window', '打开官方登录窗口'))));
  }
  if (st) {
    st.className = isManualCookieProvider ? 'preview' : '';
    st.textContent = isQQ
      ? qqLoginStatusText(qqLoginStatus)
      : (isKugou
        ? (kugouLoginStatus.loggedIn ? (loginText('login_kugou_session_saved_prefix') + (kugouLoginStatus.nickname || '')) : loginText('login_kugou_click_login_hint'))
        : (isQishui
          ? qishuiLoginStatusText()
        : (canOpenNeteaseWeb ? loginText('click_web_netease', '点击“网页登录”打开网易云官方窗口') : loginText('login_generating_qr', '正在生成二维码…'))));
  }
  if (refreshBtn) {
    refreshBtn.disabled = isQishui ? (qishuiBusy || !canUseQishuiQrLogin) : (isQQ ? !!qqWebLoginBusy : (isKugou ? !!kugouWebLoginBusy : !!neteaseWebLoginBusy));
    var qqNeedsAuthRefresh = isQQ && qqLoginStatus.loggedIn && (
      qqLoginStatus.authorizationIncomplete ||
      qqLoginStatus.playbackKeyReady === false
    );
    var qqNeedsMembershipSync = isQQ && typeof qqMembershipNeedsSync === 'function' && qqMembershipNeedsSync(qqLoginStatus);
    refreshBtn.textContent = isQishui ? (qishuiOAuthBusy ? loginText('login_generating') : loginText('refresh_qr', '刷新二维码')) : (isQQ ? (qqWebLoginBusy ? loginText('wait_scan', '等待扫码…') : (qqNeedsAuthRefresh ? loginText('login_reauthorize') : (qqNeedsMembershipSync ? loginText('login_sync_vip') : (qqLoginStatus.loggedIn ? loginText('login_refresh_status') : loginText('scan_qr_login', '扫码登录'))))) : (isKugou ? (kugouWebLoginBusy ? loginText('login_waiting') : loginText('login', '登录')) : (canOpenNeteaseWeb ? (neteaseWebLoginBusy ? loginText('wait_scan', '等待扫码…') : loginText('web_login', '网页登录')) : loginText('refresh_qr', '刷新二维码'))));
    refreshBtn.onclick = isQishui ? openQishuiWebLogin : (isQQ ? (qqNeedsAuthRefresh ? openQQWebLogin : (qqLoginStatus.loggedIn ? refreshQr : openQQWebLogin)) : (isKugou ? openKugouWebLogin : (canOpenNeteaseWeb ? openNeteaseWebLogin : refreshQr)));
  }
  updateLoginNodeGraphUi();
}
async function refreshQr() {
  stopQrPoll();
  updateLoginProviderUi();
  var refreshProvider = loginProvider;
  var refreshSeq = ++loginRefreshRequestSeq;
  if (loginProvider === 'spotify') {
    qrKey = null;
    var spotifyStatus = document.getElementById('qr-status');
    var spotifyImg = document.getElementById('qr-img');
    if (spotifyImg) spotifyImg.src = '';
    var spotifyInfo = await refreshSpotifyLoginStatus();
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    updateLoginProviderUi();
    if (spotifyStatus) {
      spotifyStatus.textContent = spotifyLoginStatusText(spotifyInfo);
      spotifyStatus.className = 'preview';
    }
    return;
  }
  if (loginProvider === 'applemusic') {
    qrKey = null;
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
  if (loginProvider === 'qishui') {
    qrKey = null;
    var qishuiStatus = document.getElementById('qr-status');
    var qishuiImg = document.getElementById('qr-img');
    if (qishuiImg) qishuiImg.src = '';
    qishuiOAuthBusy = true;
    updateLoginProviderUi();
    try {
      var qishuiQr = await apiJson('/api/qishui/login/qrcode?t=' + Date.now());
      if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
      if (!qishuiQr || !qishuiQr.token || !qishuiQr.qrcode) {
        throw new Error(backendText(qishuiQr, null, loginText('login_qishui_qr_generate_failed')));
      }
      qrKey = qishuiQr.token;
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
      qishuiOAuthBusy = false;
      if (isLoginRefreshCurrent(refreshProvider, refreshSeq)) updateLoginProviderUi();
      if (qishuiStatus && qrKey && isLoginRefreshCurrent(refreshProvider, refreshSeq)) {
        qishuiStatus.textContent = loginText('login_scan_douyin_confirm');
        qishuiStatus.className = '';
      }
    }
    return;
  }
  if (loginProvider === 'qq') {
    qrKey = null;
    var qqStatus = document.getElementById('qr-status');
    var qqImg = document.getElementById('qr-img');
    if (qqImg) qqImg.src = '';
    var info = await refreshQQVipStatusNow('login-panel');
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    if (qqStatus) {
      qqStatus.textContent = qqLoginStatusText(info);
      qqStatus.className = 'preview';
    }
    return;
  }
  if (loginProvider === 'kugou') {
    qrKey = null;
    var kugouStatus = document.getElementById('qr-status');
    var kugouImg = document.getElementById('qr-img');
    if (kugouImg) kugouImg.src = '';
    var kugouInfo = await refreshKugouLoginStatus();
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    if (kugouStatus) {
      kugouStatus.textContent = kugouInfo && kugouInfo.loggedIn ? (loginText('login_kugou_session_saved_prefix') + (kugouInfo.nickname || '')) : loginText('login_kugou_click_login_hint');
      kugouStatus.className = 'preview';
    }
    return;
  }
  if (window.desktopWindow && typeof window.desktopWindow.openNeteaseMusicLogin === 'function') {
    qrKey = null;
    var neImg = document.getElementById('qr-img');
    var neStatus = document.getElementById('qr-status');
    if (neImg) neImg.src = '';
    if (neStatus) {
      neStatus.textContent = loginStatus.loggedIn ? (loginText('saved_netease_session', '已保存网易云会话') + ' · ' + (loginStatus.nickname || '')) : loginText('click_web_netease', '点击“网页登录”打开网易云官方窗口');
      neStatus.className = 'preview';
    }
    return;
  }
  try {
    var k = await apiJson('/api/login/qr/key');
    if (!isLoginRefreshCurrent(refreshProvider, refreshSeq)) return;
    if (!k.key) throw new Error(loginText('login_get_key_failed'));
    qrKey = k.key;
    var q = await apiJson('/api/login/qr/create?key=' + encodeURIComponent(qrKey));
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
function startQrPoll() {
  if (qrPollTimer) {
    clearInterval(qrPollTimer);
    clearTimeout(qrPollTimer);
  }
  if (loginProvider === 'qishui') {
    var generation = qishuiQrPollGeneration;
    qrPollTimer = setTimeout(function () { pollQishuiQr(generation); }, 1200);
    return;
  }
  qrPollTimer = setInterval(checkQr, 2000);
}
function stopQrPoll() {
  if (qrPollTimer) {
    clearInterval(qrPollTimer);
    clearTimeout(qrPollTimer);
    qrPollTimer = null;
  }
  qishuiQrPollGeneration += 1;
  qishuiQrPollBusy = false;
}
function scheduleQishuiQrPoll(generation, delay) {
  if (generation !== qishuiQrPollGeneration || loginProvider !== 'qishui' || !qrKey) return;
  if (qrPollTimer) clearTimeout(qrPollTimer);
  qrPollTimer = setTimeout(function () { pollQishuiQr(generation); }, Math.max(1000, Number(delay) || 4500));
}
async function pollQishuiQr(generation) {
  if (generation !== qishuiQrPollGeneration || loginProvider !== 'qishui' || !qrKey || qishuiQrPollBusy) return;
  qishuiQrPollBusy = true;
  var statusEl = document.getElementById('qr-status');
  var nextDelay = 4500;
  try {
    var result = await apiJson('/api/qishui/login/check?token=' + encodeURIComponent(qrKey) + '&t=' + Date.now());
    if (generation !== qishuiQrPollGeneration || loginProvider !== 'qishui') return;
    if (result && result.loggedIn) {
      stopQrPoll();
      qishuiLoginStatus = normalizeQishuiLoginStatus(result);
      activeAccountProvider = 'qishui';
      markLoginWorkflowConnected('qishui');
      renderUserBtn();
      if (statusEl) {
        statusEl.textContent = loginText('login_success', '登录成功！');
        statusEl.className = 'scan';
      }
      await refreshUserPlaylists(true);
      loadHomeDiscover(true);
      setTimeout(function () {
        closeLoginModal();
        showToast(loginText('login_qishui_logged_in_prefix') + (qishuiLoginStatus.nickname || qishuiLoginStatus.userId || ''));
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
    qishuiQrPollBusy = false;
    scheduleQishuiQrPoll(generation, nextDelay);
  }
}
function toggleQQCookiePanel() {
  if (loginProvider === 'spotify') return;
  setManualCookieOpenForProvider(loginProvider, !isManualCookieOpenForProvider(loginProvider));
  updateLoginProviderUi();
}
function openProviderWebLogin() {
  if (loginProvider === 'qq') return openQQWebLogin();
  if (loginProvider === 'kugou') return openKugouWebLogin();
  if (loginProvider === 'qishui') return openQishuiWebLogin();
  if (loginProvider === 'spotify') return openSpotifyWebLogin();
  if (loginProvider === 'applemusic') return openAppleMusicLogin();
  return openNeteaseWebLogin();
}
async function reopenSpotifySetupAuth() {
  var api = window.desktopWindow;
  if (!api || typeof api.openSpotifyAuthUrl !== 'function') {
    showToast(loginText('login_spotify_no_bridge'));
    return;
  }
  // 还在等回调时，地址依然有效，直接重开同一条即可（不会打断 state，也不用重新走流程）。
  // 上一次已经落定时地址作废，必须重走一遍才能拿到新的 state。
  // While the callback is still pending the URL is valid, so re-open the same one. Once the
  // attempt has settled that URL is dead and only a fresh flow can produce a usable one.
  if (!spotifyOAuthBusy || !spotifySetupAuthUrl) {
    return openSpotifyWebLogin();
  }
  try {
    var result = await api.openSpotifyAuthUrl(spotifySetupAuthUrl);
    if (!result || !result.ok) throw new Error((result && result.error) || 'SPOTIFY_AUTH_URL_OPEN_FAILED');
    setSpotifySetupOverall(loginText('login_spotify_browser_opened'));
  } catch (error) {
    showToast(loginText('login_spotify_open_browser_failed'));
  }
}

async function openSpotifyWebLogin() {
  if (spotifyOAuthBusy) return;
  var api = window.desktopWindow;
  if (!api || !api.isDesktop || typeof api.openSpotifyMusicLogin !== 'function') {
    setSpotifySetupOverall(loginText('login_spotify_no_bridge'), 'fail');
    return;
  }
  setSpotifySetupAuthUrl('');
  if (!spotifyLoginStatus.oauthConfigured && !spotifyLoginStatus.tokenConfigured) {
    var latestStatus = await refreshSpotifyLoginStatus();
    if (!latestStatus.oauthConfigured && !latestStatus.tokenConfigured) {
      updateLoginProviderUi();
      setSpotifySetupOverall(loginText('login_spotify_step1_first'), 'fail');
      return;
    }
  }
  if (!spotifySetupCallbackReady) {
    var callbackReady = await verifySpotifySetupCallback(false);
    if (!callbackReady) return;
  }
  spotifyOAuthBusy = true;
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
        throw new Error(backendText(result, 'backend_spotify_client_id_required', loginText('login_spotify_client_id_required')) + (result.redirectUri ? (loginText('login_callback_uri_infix') + result.redirectUri) : ''));
      }
      throw new Error(backendText(result, null, loginText('login_spotify_auth_incomplete')));
    }
    setSpotifySetupOverall(loginText('login_spotify_verifying'));
    var info = await refreshSpotifyLoginStatus();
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
      var reason = backendText(info ? { error: info.error, message: info.errorMessage || info.message } : null, null, '');
      throw new Error(info && info.tokenConfigured
        ? loginText('login_spotify_authorized_but_blocked') + (reason || loginText('login_spotify_session_unavailable'))
        : (reason || loginText('login_spotify_session_unavailable')));
    }
    activeAccountProvider = 'spotify';
    markLoginWorkflowConnected('spotify');
    renderUserBtn();
    await refreshUserPlaylists(true);
    loadHomeDiscover(true);
    // 授权已经完成，这条地址连同它的 state 一起作废，留着只会让人以为还能点。
    // Authorization is done and the URL dies with its state; keeping it around only invites clicks.
    setSpotifySetupAuthUrl('');
    spotifyOAuthBusy = false;
    updateLoginProviderUi();
    await runSpotifySetupDiagnostics(true);
    showToast(loginText('login_spotify_connected_prefix') + (info.nickname || info.userId || ''));
    // 提醒：未开启本机 Spotify 客户端时，因无返回的可播放直链，将自动换源到同首歌的其他可用源。
    // Reminder: without the local Spotify client open, playback auto-switches to another
    // available source of the same track because no playable direct link is returned.
    if (!spotifyLoginReminderShown) {
      spotifyLoginReminderShown = true;
      setTimeout(function () { showToast(loginText('spotify_login_reminder')); }, 2400);
    }
  } catch (e) {
    failText = e && e.message ? e.message : loginText('login_spotify_auth_failed');
    setSpotifySetupOverall(failText, 'fail');
  } finally {
    spotifyOAuthBusy = false;
    updateLoginProviderUi();
    if (failText) setSpotifySetupOverall(failText, 'fail');
  }
}
async function submitSpotifyConfigLogin() {
  return saveSpotifySetupClientId();
}
async function openNeteaseWebLogin() {
  if (neteaseWebLoginBusy) return;
  var statusEl = document.getElementById('qr-status');
  var api = window.desktopWindow;
  if (!api || !api.isDesktop || typeof api.openNeteaseMusicLogin !== 'function') {
    if (statusEl) { statusEl.textContent = loginText('web_login_unsupported', '当前环境不支持官方网页登录，正在尝试旧二维码…'); statusEl.className = 'fail'; }
    return refreshQr();
  }

  neteaseWebLoginBusy = true;
  updateLoginProviderUi();
  if (statusEl) { statusEl.textContent = loginText('opened_netease_window', '已打开网易云窗口，请在官方页面扫码登录…'); statusEl.className = 'preview'; }
  try {
    var result = await api.openNeteaseMusicLogin();
    if (!result || !result.ok || !result.cookie) {
      throw new Error(backendText(result, null, loginText('netease_login_incomplete', '网易云登录未完成')));
    }
    if (statusEl) { statusEl.textContent = loginText('syncing_netease', '正在同步网易云会话…'); statusEl.className = 'preview'; }
    var info = await apiJson('/api/login/cookie', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cookie: result.cookie })
    });
    if (!info || !info.loggedIn) throw new Error(backendText(info, null, loginText('login_netease_session_unavailable')));
    loginStatus = info;
    activeAccountProvider = 'netease';
    renderUserBtn();
    refreshUserPlaylists(true);
    loadHomeDiscover(true);
    if (statusEl) { statusEl.textContent = loginText('netease_saved', '网易云会话已保存'); statusEl.className = 'scan'; }
    offerLoginCookieExport('netease', info);
    setTimeout(function () {
      closeLoginModal();
      showToast(loginText('netease_loggedin', '网易云已登录: ') + (info.nickname || info.userId || ''));
    }, 420);
  } catch (e) {
    neteaseWebLoginBusy = false;
    updateLoginProviderUi();
    if (statusEl) { statusEl.textContent = e && e.message ? e.message : loginText('login_netease_failed'); statusEl.className = 'fail'; }
  } finally {
    if (neteaseWebLoginBusy) {
      neteaseWebLoginBusy = false;
      updateLoginProviderUi();
    }
  }
}
async function openQQWebLogin() {
  if (qqWebLoginBusy) return;
  var statusEl = document.getElementById('qr-status');
  var api = window.desktopWindow;
  if (!api || !api.isDesktop || typeof api.openQQMusicLogin !== 'function') {
    qqManualCookieOpen = true;
    updateLoginProviderUi();
    if (statusEl) { statusEl.textContent = loginText('auto_web_login_unsupported', '当前环境不支持自动网页登录，可先使用手动导入。'); statusEl.className = 'fail'; }
    return;
  }

  qqWebLoginBusy = true;
  updateLoginProviderUi();
  if (statusEl) { statusEl.textContent = loginText('qq_window_opened_scan', '已打开 QQ 音乐窗口，请扫码并确认登录…'); statusEl.className = 'preview'; }
  try {
    var result = await api.openQQMusicLogin({
      forceReauth: !!(qqLoginStatus && qqLoginStatus.authorizationIncomplete && qqLoginStatus.playbackKeyReady === false)
    });
    if (!result || !result.ok || !result.cookie) {
      throw new Error(backendText(result, null, loginText('qq_login_incomplete', 'QQ 登录未完成')));
    }
    if (statusEl) { statusEl.textContent = loginText('login_syncing_qq_session'); statusEl.className = 'preview'; }
    var info = await apiJson('/api/qq/login/cookie', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cookie: result.cookie })
    });
    if (!info || !info.loggedIn) throw new Error(backendText(info, null, loginText('login_qq_session_unavailable')));
    qqLoginStatus = normalizeQQLoginStatus(info);
    auditProviderVipState('qq', qqLoginStatus);
    activeAccountProvider = 'qq';
    qqManualCookieOpen = false;
    renderUserBtn();
    refreshUserPlaylists(true);
    offerLoginCookieExport('qq', info);
    var qqPlaybackReady = !!info.playbackKeyReady && !result.partial;
    if (!qqPlaybackReady) {
      if (statusEl) { statusEl.textContent = loginText('login_qq_synced_auth_incomplete_detail'); statusEl.className = 'preview'; }
      showToast(loginText('login_qq_synced_auth_incomplete'));
      return;
    }
    if (statusEl) { statusEl.textContent = qqPlaybackReady ? qqLoginStatusText(qqLoginStatus) : loginText('login_qq_synced_partial'); statusEl.className = 'scan'; }
    setTimeout(function () {
      closeLoginModal();
      showToast((qqPlaybackReady ? loginText('qq_loggedin', 'QQ 音乐已登录: ') : loginText('qq_synced', 'QQ 账号已同步: ')) + (info.nickname || info.userId || ''));
    }, 420);
  } catch (e) {
    qqWebLoginBusy = false;
    updateLoginProviderUi();
    if (statusEl) { statusEl.textContent = e && e.message ? e.message : loginText('qq_login_failed', 'QQ 登录失败'); statusEl.className = 'fail'; }
  } finally {
    if (qqWebLoginBusy) {
      qqWebLoginBusy = false;
      updateLoginProviderUi();
    }
  }
}
async function openKugouWebLogin() {
  if (kugouWebLoginBusy) return;
  var statusEl = document.getElementById('qr-status');
  var api = window.desktopWindow;
  if (!api || !api.isDesktop || typeof api.openKugouMusicLogin !== 'function') {
    kugouManualCookieOpen = true;
    updateLoginProviderUi();
    if (statusEl) { statusEl.textContent = loginText('auto_web_login_unsupported', '当前环境不支持自动网页登录，可先使用手动导入。'); statusEl.className = 'fail'; }
    return;
  }

  kugouWebLoginBusy = true;
  updateLoginProviderUi();
  if (statusEl) { statusEl.textContent = loginText('login_kugou_window_opened'); statusEl.className = 'preview'; }
  try {
    var result = await api.openKugouMusicLogin({ forceReauth: true });
    if (!result || !result.ok || !result.cookie) {
      throw new Error(backendText(result, null, loginText('login_kugou_incomplete')));
    }
    if (statusEl) { statusEl.textContent = loginText('login_syncing_kugou_session'); statusEl.className = 'preview'; }
    var info = await apiJson('/api/kugou/login/cookie', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cookie: result.cookie })
    });
    if (!info || !info.loggedIn) throw new Error(backendText(info, null, loginText('login_kugou_session_unavailable')));
    kugouLoginStatus = normalizeKugouLoginStatus(info);
    activeAccountProvider = 'kugou';
    kugouManualCookieOpen = false;
    renderUserBtn();
    refreshUserPlaylists(true);
    offerLoginCookieExport('kugou', info);
    var ready = !!info.playbackKeyReady && !result.partial;
    if (statusEl) { statusEl.textContent = ready ? loginText('login_kugou_session_saved') : loginText('login_kugou_synced_partial'); statusEl.className = 'scan'; }
    setTimeout(function () {
      closeLoginModal();
      showToast((ready ? loginText('login_kugou_logged_in_prefix') : loginText('login_kugou_synced_prefix')) + (info.nickname || info.userId || ''));
    }, 420);
  } catch (e) {
    kugouWebLoginBusy = false;
    updateLoginProviderUi();
    if (statusEl) { statusEl.textContent = e && e.message ? e.message : loginText('login_kugou_failed'); statusEl.className = 'fail'; }
  } finally {
    if (kugouWebLoginBusy) {
      kugouWebLoginBusy = false;
      updateLoginProviderUi();
    }
  }
}
async function openQishuiWebLogin() {
  if (qishuiTokenBusy || qishuiOAuthBusy) return;
  return refreshQr();
}
async function submitQQCookieLogin() {
  if (loginProvider === 'spotify') return submitSpotifyConfigLogin();
  if (loginProvider === 'qishui') return openQishuiWebLogin();
  if (loginProvider === 'netease') return submitNeteaseCookieLogin();
  var isKugou = loginProvider === 'kugou';
  if (isKugou ? kugouCookieBusy : qqCookieBusy) return;
  var input = document.getElementById('qq-cookie-input');
  var statusEl = document.getElementById('qr-status');
  var saveBtn = document.getElementById('qq-cookie-save-btn');
  var cookie = input ? input.value.trim() : '';
  if (!cookie) {
    if (statusEl) { statusEl.textContent = isKugou ? loginText('login_paste_kugou_cookie') : loginText('login_paste_qq_cookie'); statusEl.className = 'fail'; }
    return;
  }
  if (isKugou) kugouCookieBusy = true;
  else qqCookieBusy = true;
  if (saveBtn) saveBtn.classList.add('busy');
  if (statusEl) { statusEl.textContent = isKugou ? loginText('login_saving_kugou_session') : loginText('login_saving_qq_session'); statusEl.className = 'preview'; }
  try {
    var info = await apiJson(isKugou ? '/api/kugou/login/cookie' : '/api/qq/login/cookie', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cookie: cookie })
    });
    if (!info || !info.loggedIn) throw new Error(backendText(info, null, isKugou ? loginText('login_kugou_session_unavailable') : loginText('login_qq_session_unavailable')));
    if (isKugou) kugouLoginStatus = normalizeKugouLoginStatus(info);
    else {
      qqLoginStatus = normalizeQQLoginStatus(info);
      auditProviderVipState('qq', qqLoginStatus);
    }
    activeAccountProvider = isKugou ? 'kugou' : 'qq';
    if (input) input.value = '';
    renderUserBtn();
    refreshUserPlaylists(true);
    var manualPlaybackReady = !!info.playbackKeyReady;
    if (statusEl) { statusEl.textContent = manualPlaybackReady ? (isKugou ? loginText('login_kugou_session_saved') : qqLoginStatusText(qqLoginStatus)) : (isKugou ? loginText('login_kugou_synced_partial') : loginText('login_qq_synced_partial')); statusEl.className = 'scan'; }
    setManualCookieOpenForProvider(activeAccountProvider, false);
    offerLoginCookieExport(activeAccountProvider, info);
    setTimeout(function () {
      closeLoginModal();
      showToast((manualPlaybackReady ? (isKugou ? loginText('login_kugou_logged_in_prefix') : loginText('qq_loggedin', 'QQ 音乐已登录: ')) : (isKugou ? loginText('login_kugou_synced_prefix') : loginText('qq_synced', 'QQ 账号已同步: '))) + (info.nickname || info.userId || ''));
    }, 420);
  } catch (e) {
    if (statusEl) { statusEl.textContent = e && e.message ? e.message : (isKugou ? loginText('login_kugou_session_save_failed') : loginText('login_qq_session_save_failed')); statusEl.className = 'fail'; }
  } finally {
    if (isKugou) kugouCookieBusy = false;
    else qqCookieBusy = false;
    if (saveBtn) saveBtn.classList.remove('busy');
  }
}

async function submitNeteaseCookieLogin() {
  if (qqCookieBusy) return;
  var input = document.getElementById('qq-cookie-input');
  var statusEl = document.getElementById('qr-status');
  var saveBtn = document.getElementById('qq-cookie-save-btn');
  var cookie = input ? input.value.trim() : '';
  if (!cookie) {
    if (statusEl) { statusEl.textContent = loginText('login_paste_netease_cookie'); statusEl.className = 'fail'; }
    return;
  }
  qqCookieBusy = true;
  if (saveBtn) saveBtn.classList.add('busy');
  if (statusEl) { statusEl.textContent = loginText('login_saving_netease_session'); statusEl.className = 'preview'; }
  try {
    var info = await apiJson('/api/login/cookie', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cookie: cookie })
    });
    if (!info || !info.loggedIn) throw new Error(backendText(info, null, loginText('login_netease_session_unavailable')));
    loginStatus = info;
    activeAccountProvider = 'netease';
    neteaseManualCookieOpen = false;
    if (input) input.value = '';
    renderUserBtn();
    refreshUserPlaylists(true);
    loadHomeDiscover(true);
    if (statusEl) { statusEl.textContent = loginText('netease_saved', '网易云会话已保存'); statusEl.className = 'scan'; }
    offerLoginCookieExport('netease', info);
    setTimeout(function () {
      closeLoginModal();
      showToast(loginText('netease_loggedin', '网易云已登录: ') + (info.nickname || info.userId || ''));
    }, 420);
  } catch (e) {
    if (statusEl) { statusEl.textContent = e && e.message ? e.message : loginText('login_netease_session_save_failed'); statusEl.className = 'fail'; }
  } finally {
    qqCookieBusy = false;
    if (saveBtn) saveBtn.classList.remove('busy');
    updateLoginProviderUi();
  }
}
async function checkQr() {
  if (!qrKey) return;
  try {
    var r = await apiJson('/api/login/qr/check?key=' + encodeURIComponent(qrKey));
    var $st = document.getElementById('qr-status');
    if (r.code === 800) { $st.textContent = loginText('login_qr_expired_refresh'); $st.className = 'fail'; stopQrPoll(); }
    else if (r.code === 801) { $st.textContent = loginText('login_scan_in_app'); $st.className = ''; }
    else if (r.code === 802) { $st.textContent = loginText('login_scanned_confirm_phone'); $st.className = 'scan'; }
    else if (r.code === 803 && (r.loggedIn || r.hasCookie)) {
      $st.textContent = r.pendingProfile ? loginText('login_success_syncing', '登录成功，正在同步账号资料…') : loginText('login_success', '登录成功！'); $st.className = 'scan';
      stopQrPoll();
      loginStatus = r.loggedIn ? r : Object.assign({}, r, { loggedIn: true, pendingProfile: true, nickname: r.nickname || loginText('login_netease_user') });
      activeAccountProvider = 'netease';
      renderUserBtn();
      setTimeout(async function () {
        var fresh = await refreshLoginStatus(true);
        if (!fresh || !fresh.loggedIn) {
          loginStatus = Object.assign({}, loginStatus, { loggedIn: true, pendingProfile: true });
          renderUserBtn();
          fresh = loginStatus;
        }
        closeLoginModal();
        offerLoginCookieExport('netease', fresh);
        showToast(loginText('login_welcome_prefix') + (fresh && fresh.nickname ? fresh.nickname : ''));
      }, r.pendingProfile ? 1200 : 500);
    } else if (r.code === 803) {
      $st.textContent = loginText('login_qr_confirmed_no_credential', '扫码已确认，但没有拿到登录凭证，请刷新二维码重试'); $st.className = 'fail';
      stopQrPoll();
    }
  } catch (e) { console.warn(e); }
}

// 主进程只在授权开始时才知道那条地址，所以这里把推送接住并渲染到卡片 03 的兜底行。
// The main process only knows the URL once an attempt starts, so subscribe to that push and
// render it into card 03's fallback row.
(function bindSpotifySetupAuthUrlBridge() {
  if (typeof window === 'undefined') return;
  var api = window.desktopWindow;
  if (!api || typeof api.onSpotifyOAuthUrl !== 'function') return;
  api.onSpotifyOAuthUrl(function (url) { setSpotifySetupAuthUrl(url); });
})();

// 登录弹窗是常驻浮层：语言切换后必须重绘，否则标题、说明和按钮会停在旧语言。
// 只在弹窗可见时重绘，避免在用户没打开弹窗时白跑一遍渲染。
// The login modal is a persistent overlay, so it has to re-render on a language
// switch. Guarded by visibility so a hidden modal never triggers a wasted render.
(function bindLoginModalLanguage() {
  // 模块会被测试沙箱单独求值，那时没有 window，这类加载期 IIFE 必须先拦掉，
  // 否则会在求值阶段抛 ReferenceError，把整个测试文件带崩。
  // This module is evaluated standalone in a bare test sandbox with no window;
  // a load-time IIFE has to bail out first or evaluation throws.
  if (typeof window === 'undefined' || !window.MineradioI18n) return;
  var i18n = window.MineradioI18n;
  if (!i18n || typeof i18n.onLanguageChange !== 'function') return;
  i18n.onLanguageChange(function () {
    var modal = document.getElementById('login-modal');
    if (modal && modal.classList && modal.classList.contains('show')) updateLoginProviderUi();
  });
})();
