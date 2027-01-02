// 登录节点图交互：平台节点选中 / 拖拽排序 / 拖线到 MR、胶囊状态与单独退出登录、模式切换与开始登录
// （原 08-account/03-login-modal-flows.js；Phase 3 第 4 项拆分为 features/account/login-modal/）。
//
// 约定：原顶层可变 var 收进 state.js 的 S；classic / store 全局一律经 root 取；
// 跨模块调用走同目录 import，被 classic 与 index.html 引用的入口由 legacy/bridge.js 统一挂回 window。
import { S, loginText, normalizeLoginProviderKey, loginProviderSupportsCookieMode, loginProviderOfficialModeText, setManualCookieOpenForProvider, isManualCookieOpenForProvider } from './state.js';
import { loginWorkflowProviderOrder, syncLoginWorkflowConnectionsFromStatus, hasLoginWorkflowConnection, setLoginAuthDrawerOpen, markLoginNodeConnecting, loginWorkflowActiveMode, workflowPointFromEvent, loginWorkflowNearMr, renderLoginWorkflowEdges, scheduleLoginWorkflowEdges } from './workflow-graph.js';
import { setLoginProvider, ensureSpotifyStatusFresh } from './modal.js';
import { refreshAppleMusicLoginStatus } from './apple-music.js';
import { scheduleSpotifySetupAutoCheck } from './spotify.js';
import { updateLoginProviderUi } from './provider-ui.js';
import { openProviderWebLogin } from './providers.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function selectLoginProviderNode(provider) {
  if (S.loginProviderClickSuppressed) {
    S.loginProviderClickSuppressed = false;
    return;
  }
  provider = normalizeLoginProviderKey(provider);
  setLoginProvider(provider, true);
  setLoginAuthDrawerOpen(hasLoginWorkflowConnection(provider) || S.loginWorkflowPendingProvider === provider);
  updateLoginProviderUi();
  if (provider === 'applemusic' && !S.appleMusicLoginBusy) {
    refreshAppleMusicLoginStatus(true).then(function () {
      if (root.loginProvider === 'applemusic') updateLoginProviderUi();
    });
  }
}

export function connectLoginProviderToMr(provider) {
  provider = normalizeLoginProviderKey(provider);
  if (provider !== root.loginProvider) setLoginProvider(provider, true);
  S.loginWorkflowPendingProvider = provider;
  setLoginAuthDrawerOpen(true);
  markLoginNodeConnecting();
  updateLoginProviderUi();
  connectLoginMode(loginWorkflowActiveMode());
}

export function finishLoginWorkflowDrag(e) {
  var graph = document.getElementById('login-node-graph');
  if (!graph || !S.loginWorkflowDrag) return;
  var drag = S.loginWorkflowDrag;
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
  S.loginWorkflowDrag = null;
  graph.classList.remove('dragging-line', 'drop-ready');
  try { graph.releasePointerCapture(e.pointerId); } catch (_) { }
  scheduleLoginWorkflowEdges('wire-finish');
}

export function beforeLoginProviderForPointer(y) {
  var parent = document.getElementById('login-platform-tabs');
  if (!parent) return '';
  var nodes = Array.prototype.slice.call(parent.querySelectorAll('[data-login-provider]'));
  for (var i = 0; i < nodes.length; i += 1) {
    var rect = nodes[i].getBoundingClientRect();
    if (y < rect.top + rect.height / 2) return nodes[i].getAttribute('data-login-provider') || '';
  }
  return '';
}

export function startLoginWorkflowPointerDrag(graph, state, e) {
  S.loginWorkflowDrag = {
    port: state.port,
    source: 'provider',
    provider: state.provider
  };
  graph.classList.add('dragging-line');
  renderLoginWorkflowEdges(workflowPointFromEvent(e, graph));
}

export function accountProviderOrderAfterMove(provider, beforeProvider) {
  provider = normalizeLoginProviderKey(provider);
  beforeProvider = beforeProvider ? normalizeLoginProviderKey(beforeProvider) : '';
  var order = root.accountProviderOrder().filter(function (item) { return item !== provider; });
  var index = beforeProvider ? order.indexOf(beforeProvider) : -1;
  if (index < 0) order.push(provider);
  else order.splice(index, 0, provider);
  return order;
}

export function shouldMoveLoginProviderBefore(provider, beforeProvider) {
  var current = root.accountProviderOrder();
  var next = accountProviderOrderAfterMove(provider, beforeProvider);
  return current.join('|') !== next.join('|');
}

export function finishLoginProviderPointer(e) {
  var graph = document.getElementById('login-node-graph');
  if (S.loginWorkflowDrag) {
    finishLoginWorkflowDrag(e);
    S.loginProviderClickSuppressed = true;
    setTimeout(function () { S.loginProviderClickSuppressed = false; }, 120);
    return;
  }
  var state = S.loginProviderPointer;
  S.loginProviderPointer = null;
  if (graph) graph.classList.remove('sorting-provider');
  if (!state) return;
  if (state.node) state.node.classList.remove('sorting');
  try { if (graph) graph.releasePointerCapture(e.pointerId); } catch (_) { }
  S.loginProviderClickSuppressed = true;
  setTimeout(function () { S.loginProviderClickSuppressed = false; }, 120);
  scheduleLoginWorkflowEdges('sort-finish');
}

export function loginProviderVipLabel(provider, status) {
  if (!status || !status.loggedIn) return '';
  var level = root.providerVipLevel(provider, status);
  return level === 'svip' ? 'SVIP' : (level === 'vip' ? 'VIP' : loginText('login_normal'));
}

export function handleLoginProviderExternalSwitchEvent(e, provider) {
  if (e) {
    e.preventDefault();
    e.stopPropagation();
  }
  provider = normalizeLoginProviderKey(provider);
  root.toggleAccountProviderExternal(provider);
  updateLoginProviderUi();
  scheduleLoginWorkflowEdges('external-switch');
}

export function updateLoginProviderCapsuleStatus(provider, btn) {
  var st = root.platformStatus(provider) || {};
  var meta = root.platformMeta(provider);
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
      logo.innerHTML = '<img src="' + root.providerAvatarSrc(provider, st) + '" alt="">';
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
  externalSwitch.setAttribute('aria-checked', root.isAccountProviderExternallyVisible(provider) ? 'true' : 'false');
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
  externalSwitch.title = root.isAccountProviderExternallyVisible(provider) ? loginText('login_show_capsule_off') : loginText('login_show_capsule_on');
  var label = loginProviderVipLabel(provider, st);
  var level = root.providerVipLevel(provider, st);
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
  signOut.classList.toggle('busy', S.loginProviderSignOutBusyProvider === provider);
  signOut.setAttribute('aria-disabled', S.loginProviderSignOutBusyProvider === provider ? 'true' : 'false');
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

export function handleLoginProviderSignOut(e, provider) {
  if (e) {
    e.preventDefault();
    e.stopPropagation();
  }
  provider = normalizeLoginProviderKey(provider);
  if (S.loginProviderSignOutBusyProvider) return;
  if (!root.hasPlatformLogin(provider)) return;
  S.loginProviderSignOutBusyProvider = provider;
  updateLoginProviderUi();
  Promise.resolve()
    .then(function () { return root.logoutProviderAccount(provider); })
    .catch(function (error) { console.warn('Provider sign-out failed:', error); })
    .then(function () {
      S.loginProviderSignOutBusyProvider = '';
      // 退掉的正好是当前选中的平台时，抽屉里那块登录界面已经没有意义了；
      // 其它平台退出不影响正在看的这个。
      // If the signed-out platform is the one on screen, its drawer no longer means anything.
      setLoginAuthDrawerOpen(hasLoginWorkflowConnection(root.loginProvider) || S.loginWorkflowPendingProvider === root.loginProvider);
      updateLoginProviderUi();
      scheduleLoginWorkflowEdges('provider-sign-out');
    });
}

export function bindLoginWorkflowPointerEvents() {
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
      if (sortProvider !== root.loginProvider) setLoginProvider(sortProvider, true);
      S.loginProviderPointer = {
        provider: sortProvider,
        node: sortNode,
        startX: e.clientX,
        startY: e.clientY,
        dragging: false
      };
      if (sortNode) sortNode.classList.add('sorting');
      graph.classList.add('sorting-provider');
      S.loginProviderClickSuppressed = true;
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
    if (provider !== root.loginProvider) setLoginProvider(provider, true);
    S.loginProviderClickSuppressed = true;
    startLoginWorkflowPointerDrag(graph, { provider: provider, port: port }, e);
    try { graph.setPointerCapture(e.pointerId); } catch (_) { }
    e.preventDefault();
    e.stopPropagation();
  });
  graph.addEventListener('pointermove', function (e) {
    if (!S.loginProviderPointer && !S.loginWorkflowDrag) return;
    e.preventDefault();
    if (S.loginProviderPointer) {
      var dx = e.clientX - S.loginProviderPointer.startX;
      var dy = e.clientY - S.loginProviderPointer.startY;
      var dist = Math.sqrt(dx * dx + dy * dy);
      if (!S.loginProviderPointer.dragging && dist < 5) return;
      S.loginProviderPointer.dragging = true;
      if (S.loginProviderPointer.node) S.loginProviderPointer.node.classList.add('sorting');
      graph.classList.add('sorting-provider');
      S.loginProviderClickSuppressed = true;
      var beforeProvider = beforeLoginProviderForPointer(e.clientY);
      if (beforeProvider !== S.loginProviderPointer.provider && shouldMoveLoginProviderBefore(S.loginProviderPointer.provider, beforeProvider)) {
        root.moveAccountProviderBefore(S.loginProviderPointer.provider, beforeProvider);
        updateLoginProviderUi();
      }
      return;
    }
    if (!S.loginWorkflowDrag) return;
    var point = workflowPointFromEvent(e, graph);
    graph.classList.toggle('drop-ready', loginWorkflowNearMr(point, graph));
    renderLoginWorkflowEdges(point);
  });
  graph.addEventListener('pointerup', finishLoginProviderPointer);
  graph.addEventListener('pointercancel', function (e) {
    if (S.loginProviderPointer && S.loginProviderPointer.node) S.loginProviderPointer.node.classList.remove('sorting');
    S.loginProviderPointer = null;
    S.loginWorkflowDrag = null;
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

export function updateLoginNodeGraphUi() {
  var graph = document.getElementById('login-node-graph');
  if (graph) graph.setAttribute('data-provider', root.loginProvider);
  root.syncAccountProviderOrderUi();
  var connected = syncLoginWorkflowConnectionsFromStatus();
  loginWorkflowProviderOrder().forEach(function (provider) {
    var btn = document.getElementById('login-provider-' + provider);
    if (!btn) return;
    updateLoginProviderCapsuleStatus(provider, btn);
    btn.classList.toggle('active', provider === root.loginProvider);
    btn.classList.toggle('external-on', root.isAccountProviderExternallyVisible(provider));
    btn.classList.toggle('connected', connected.indexOf(provider) >= 0);
    btn.classList.toggle('pending', S.loginWorkflowPendingProvider === provider && connected.indexOf(provider) < 0);
  });
  var official = document.getElementById('login-mode-official');
  var cookie = document.getElementById('login-mode-cookie');
  var officialText = loginProviderOfficialModeText(root.loginProvider);
  if (official) {
    var title = official.querySelector('b');
    var sub = official.querySelector('small');
    if (title) title.textContent = officialText.title;
    if (sub) sub.textContent = officialText.sub;
    official.disabled = false;
    official.classList.toggle('active', !isManualCookieOpenForProvider(root.loginProvider));
  }
  if (cookie) {
    var cookieTitle = cookie.querySelector('b');
    var cookieSub = cookie.querySelector('small');
    if (cookieTitle) cookieTitle.textContent = 'Cookie';
    if (cookieSub) cookieSub.textContent = loginProviderSupportsCookieMode(root.loginProvider) ? loginText('login_manual_import_after_connect') : loginText('login_cookie_import_unsupported');
    cookie.disabled = !loginProviderSupportsCookieMode(root.loginProvider);
    cookie.classList.toggle('active', isManualCookieOpenForProvider(root.loginProvider));
  }
  var copy = graph && graph.querySelector('.login-node-copy');
  if (copy) {
    var meta = root.platformMeta(root.loginProvider);
    var copySub = copy.querySelector('small');
    var connectedCount = connected.length;
    if (copySub) copySub.textContent = hasLoginWorkflowConnection(root.loginProvider)
      ? ((meta && meta.label || root.loginProvider) + loginText('login_connected_total_infix') + connectedCount + loginText('login_api_count_suffix'))
      : (S.loginWorkflowPendingProvider === root.loginProvider
        ? ((meta && meta.label || root.loginProvider) + loginText('login_pending_confirm_suffix'))
        : (connectedCount ? (loginText('login_connected_prefix') + connectedCount + loginText('login_api_count_drag_more')) : loginText('login_drag_api_here')));
  }
  scheduleLoginWorkflowEdges('node-ui');
}

export function selectLoginMode(mode) {
  if (mode === 'cookie' && !loginProviderSupportsCookieMode(root.loginProvider)) {
    root.showToast(root.loginProvider === 'qishui' ? loginText('login_qishui_scan_only') : (root.loginProvider === 'applemusic' ? loginText('login_apple_music_sign_in_required') : loginText('login_spotify_oauth_note')));
    return;
  }
  setManualCookieOpenForProvider(root.loginProvider, mode === 'cookie');
  updateLoginProviderUi();
  setLoginAuthDrawerOpen(hasLoginWorkflowConnection(root.loginProvider) || S.loginWorkflowPendingProvider === root.loginProvider);
}

export function startSelectedLoginConnection() {
  if (!hasLoginWorkflowConnection(root.loginProvider) && S.loginWorkflowPendingProvider !== root.loginProvider) {
    root.showToast(loginText('login_drag_api_hint'));
    return;
  }
  setLoginAuthDrawerOpen(true);
  connectLoginMode(loginWorkflowActiveMode());
}

export function connectLoginMode(mode) {
  setLoginAuthDrawerOpen(true);
  markLoginNodeConnecting();
  if (root.loginProvider === 'spotify') {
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
    if (!loginProviderSupportsCookieMode(root.loginProvider)) {
      root.showToast(root.loginProvider === 'qishui' ? loginText('login_qishui_scan_only') : (root.loginProvider === 'applemusic' ? loginText('login_apple_music_sign_in_required') : loginText('login_spotify_oauth_note')));
      return;
    }
    setManualCookieOpenForProvider(root.loginProvider, true);
    updateLoginProviderUi();
    var input = document.getElementById('qq-cookie-input');
    if (input) setTimeout(function () { try { input.focus({ preventScroll: true }); } catch (e) { input.focus(); } }, 80);
    return;
  }
  setManualCookieOpenForProvider(root.loginProvider, false);
  updateLoginProviderUi();
  setTimeout(openProviderWebLogin, 120);
}
