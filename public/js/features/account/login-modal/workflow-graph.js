// 登录工作流节点图：连线数据（已连接平台 / 待连接平台）、贝塞尔连线与端口坐标、抽屉开合
// （原 08-account/03-login-modal-flows.js；Phase 3 第 4 项拆分为 features/account/login-modal/）。
//
// 约定：原顶层可变 var 收进 state.js 的 S；classic / store 全局一律经 root 取；
// 跨模块调用走同目录 import，被 classic 与 index.html 引用的入口由 legacy/bridge.js 统一挂回 window。
import { S, normalizeLoginProviderKey, isManualCookieOpenForProvider, loginWorkflowProviders, LOGIN_WORKFLOW_CONNECTION_STORE_KEY } from './state.js';
import { stopQrPoll } from './qr.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function readLoginWorkflowConnections() {
  try { localStorage.removeItem(LOGIN_WORKFLOW_CONNECTION_STORE_KEY); } catch (e) { }
  return [];
}

export function saveLoginWorkflowConnections(list) {
  try { localStorage.removeItem(LOGIN_WORKFLOW_CONNECTION_STORE_KEY); } catch (e) { }
}

export function providerHasLiveLogin(provider) {
  provider = normalizeLoginProviderKey(provider);
  if (S.loginWorkflowVerifiedSession && S.loginWorkflowVerifiedSession[provider]) return true;
  try { return typeof root.hasPlatformLogin === 'function' && root.hasPlatformLogin(provider); } catch (e) { return false; }
}

export function loginWorkflowConnectedProviders() {
  return loginWorkflowProviderOrder().filter(providerHasLiveLogin);
}

export function loginWorkflowProviderOrder() {
  try { return root.accountProviderOrder(); } catch (e) { return loginWorkflowProviders().slice(); }
}

export function syncLoginWorkflowConnectionsFromStatus() {
  saveLoginWorkflowConnections([]);
  return loginWorkflowConnectedProviders();
}

export function hasLoginWorkflowConnection(provider) {
  provider = normalizeLoginProviderKey(provider);
  return loginWorkflowConnectedProviders().indexOf(provider) >= 0;
}

export function markLoginWorkflowConnected(provider) {
  provider = normalizeLoginProviderKey(provider);
  S.loginWorkflowVerifiedSession[provider] = true;
  if (!root.isAccountProviderExternallyVisible(provider)) {
    var list = root.accountProviderVisibleList();
    list.push(provider);
    root.saveAccountProviderVisibleList(list);
  }
}

export function setLoginAuthDrawerOpen(open) {
  var drawer = document.getElementById('login-auth-drawer');
  var modal = document.querySelector('#login-modal .dual-login-modal');
  if (modal) modal.classList.toggle('login-details-open', !!open);
  if (drawer) drawer.classList.toggle('show', !!open);
  if (!open) {
    S.loginWorkflowPendingProvider = '';
    try { stopQrPoll(); } catch (e) { }
  }
}

export function markLoginNodeConnecting() {
  var graph = document.getElementById('login-node-graph');
  if (!graph) return;
  graph.classList.remove('connecting');
  void graph.offsetWidth;
  graph.classList.add('connecting');
  setTimeout(function () { graph.classList.remove('connecting'); }, 980);
}

export function loginWorkflowActiveMode() {
  return isManualCookieOpenForProvider(root.loginProvider) ? 'cookie' : 'official';
}

export function workflowPointForPort(port, rootEl) {
  if (!port || !rootEl) return null;
  var portRect = port.getBoundingClientRect();
  var rootRect = rootEl.getBoundingClientRect();
  return {
    x: portRect.left + portRect.width / 2 - rootRect.left,
    y: portRect.top + portRect.height / 2 - rootRect.top
  };
}

export function workflowPointFromEvent(e, rootEl) {
  if (!e || !rootEl) return null;
  var rootRect = rootEl.getBoundingClientRect();
  return { x: e.clientX - rootRect.left, y: e.clientY - rootRect.top };
}

export function workflowPointDistance(a, b) {
  if (!a || !b) return Infinity;
  var dx = a.x - b.x;
  var dy = a.y - b.y;
  return Math.sqrt(dx * dx + dy * dy);
}

export function loginWorkflowMrTargetPoint(graph) {
  if (!graph) return null;
  return workflowPointForPort(graph.querySelector('[data-login-mr-target="mr"]'), graph);
}

export function loginWorkflowSnapPoint(point, graph) {
  var mr = loginWorkflowMrTargetPoint(graph);
  if (point && mr && workflowPointDistance(point, mr) <= 92) return mr;
  return point;
}

export function loginWorkflowNearMr(point, graph) {
  var mr = loginWorkflowMrTargetPoint(graph);
  return !!(point && mr && workflowPointDistance(point, mr) <= 108);
}

export function workflowBezierPath(a, b) {
  var gap = Math.abs(b.x - a.x);
  var dx = Math.max(18, Math.min(86, gap * 0.55));
  return 'M ' + a.x.toFixed(1) + ' ' + a.y.toFixed(1) +
    ' C ' + (a.x + dx).toFixed(1) + ' ' + a.y.toFixed(1) +
    ', ' + (b.x - dx).toFixed(1) + ' ' + b.y.toFixed(1) +
    ', ' + b.x.toFixed(1) + ' ' + b.y.toFixed(1);
}

export function appendWorkflowPath(svg, from, to, className) {
  if (!svg || !from || !to) return;
  var path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  path.setAttribute('d', workflowBezierPath(from, to));
  path.setAttribute('class', className || 'workflow-link');
  svg.appendChild(path);
}

export function clearWorkflowSvg(svg) {
  if (!svg) return;
  while (svg.firstChild) svg.removeChild(svg.firstChild);
}

export function renderLoginWorkflowEdges(tempPoint) {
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
    appendWorkflowPath(svg, workflowPointForPort(providerOut, graph), workflowPointForPort(mrIn, graph), 'workflow-link active' + (provider === root.loginProvider ? ' selected' : ''));
  });
  if (S.loginWorkflowPendingProvider && !providerHasLiveLogin(S.loginWorkflowPendingProvider)) {
    var pendingOut = graph.querySelector('[data-login-provider-output="' + S.loginWorkflowPendingProvider + '"]');
    appendWorkflowPath(svg, workflowPointForPort(pendingOut, graph), workflowPointForPort(mrIn, graph), 'workflow-link pending');
  }
  if (S.loginWorkflowDrag && tempPoint) {
    appendWorkflowPath(svg, workflowPointForPort(S.loginWorkflowDrag.port, graph), loginWorkflowSnapPoint(tempPoint, graph), 'workflow-link temp');
  }
}

export function scheduleLoginWorkflowEdges(reason) {
  if (S.loginWorkflowEdgeRenderFrame) cancelAnimationFrame(S.loginWorkflowEdgeRenderFrame);
  S.loginWorkflowEdgeRenderFrame = requestAnimationFrame(function () {
    S.loginWorkflowEdgeRenderFrame = 0;
    renderLoginWorkflowEdges();
  });
  S.loginWorkflowEdgeRenderTimers.forEach(function (timer) { clearTimeout(timer); });
  S.loginWorkflowEdgeRenderTimers = [];
  [70, 170, 340, 560].forEach(function (delay) {
    S.loginWorkflowEdgeRenderTimers.push(setTimeout(function () {
      renderLoginWorkflowEdges();
    }, delay));
  });
}
