// 偏好面板与外观模式切换（期 3c / 方案 02 Phase 2c：原 00-state/02-preferences-ui-modes.js 下半段）。
//
// 只做「界面与交互」：按钮点亮、分段控件绑定、全屏工具行搬移、DIY 模式切换、自动隐藏提示。
// localStorage 读写在同目录 preferences-persistence.js，偏好值在 store/preferences.js。
// 对外名字（迁移前同为顶层函数，classic 模块与 index.html 的 data-on-* 按裸全局名调用）
// 由 js/legacy/bridge.js 统一挂回 window。
//
// ESM 先于 classic 求值，所有 classic 全局（showToast / toggleFxPanel / visualGuideActive …）
// 一律在调用时经 root 取；偏好值走 store（读写都经 patchPreferences，不再直接写 window）。
import { t } from '../../core/i18n.js';
import {
  getPreferencesState,
  patchPreferences,
  normalizeCloseBehavior,
  normalizeStartupResumeMode,
} from '../../store/preferences.js';
import {
  saveDiyModePreference,
  saveCloseBehaviorPreference,
  saveStartupResumeModePreference,
  saveBooleanPreference,
} from './preferences-persistence.js';

const root = typeof window !== 'undefined' ? window : globalThis;

function prefs() {
  return getPreferencesState();
}

function classicConstant(name) {
  return root[name];
}

// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
function preferencesUiModesText(key, fallback, params) {
  const text = t(key, params);
  if (text && text !== key) return text;
  if (fallback == null) return key;
  let out = String(fallback);
  if (params && typeof params === 'object') {
    Object.keys(params).forEach(function (field) {
      out = out.split('{' + field + '}').join(String(params[field]));
    });
  }
  return out;
}

// ── 关闭窗口行为 ─────────────────────────────────────────────────────────────
function syncCloseBehaviorUi() {
  document.querySelectorAll('#close-behavior-seg [data-close-behavior]').forEach(function (btn) {
    btn.classList.toggle('active', btn.getAttribute('data-close-behavior') === prefs().closeBehaviorPreference);
  });
}

function setCloseBehaviorPreference(value, opts) {
  opts = opts || {};
  const next = normalizeCloseBehavior(value);
  patchPreferences({ closeBehaviorPreference: next });
  saveCloseBehaviorPreference(next);
  syncCloseBehaviorUi();
  if (root.desktopWindow && typeof root.desktopWindow.setCloseBehavior === 'function') {
    root.desktopWindow.setCloseBehavior(next).catch(function (e) { console.warn('[CloseBehavior]', e); });
  }
  if (opts.toast) root.showToast(next === 'tray' ? preferencesUiModesText('close_behavior_tray') : preferencesUiModesText('close_behavior_exit'));
}

function bindCloseBehaviorControls() {
  const seg = document.getElementById('close-behavior-seg');
  if (!seg || seg._bound) return;
  seg._bound = true;
  seg.addEventListener('click', function (e) {
    const btn = e.target && e.target.closest ? e.target.closest('[data-close-behavior]') : null;
    if (!btn) return;
    setCloseBehaviorPreference(btn.getAttribute('data-close-behavior'), { toast: true });
  });
  syncCloseBehaviorUi();
}

function initializeDesktopCloseBehavior() {
  bindCloseBehaviorControls();
  setCloseBehaviorPreference(prefs().closeBehaviorPreference, { toast: false });
}

// ── 启动恢复方式 ─────────────────────────────────────────────────────────────
function startupResumeSecondsFromSnapshot(snapshot) {
  if (prefs().startupResumeModePreference === 'restart') return 0;
  return Math.max(0, Number(snapshot && snapshot.currentTime) || 0);
}

function applyStartupResumeModeToRestoredSnapshot() {
  const restoredSnapshot = root.restoredLastPlaybackSnapshot;
  const hostAudio = root.audio;
  if (!restoredSnapshot || (hostAudio && hostAudio.src)) return;
  const resumeAt = startupResumeSecondsFromSnapshot(restoredSnapshot);
  root.pendingPlaybackResumeAt = resumeAt;
  root.applyRestoredPlaybackProgressUi(Object.assign({}, restoredSnapshot, { currentTime: resumeAt }));
}

function syncStartupResumeModeUi() {
  document.querySelectorAll('#startup-resume-mode-seg [data-startup-resume-mode]').forEach(function (btn) {
    btn.classList.toggle('active', btn.getAttribute('data-startup-resume-mode') === prefs().startupResumeModePreference);
  });
}

function setStartupResumeModePreference(value, opts) {
  opts = opts || {};
  const next = normalizeStartupResumeMode(value);
  patchPreferences({ startupResumeModePreference: next });
  saveStartupResumeModePreference(next);
  syncStartupResumeModeUi();
  applyStartupResumeModeToRestoredSnapshot();
  if (opts.toast) root.showToast(next === 'restart' ? preferencesUiModesText('resume_restart_track') : preferencesUiModesText('resume_from_position'));
}

function bindStartupResumeModeControls() {
  const seg = document.getElementById('startup-resume-mode-seg');
  if (!seg || seg._bound) return;
  seg._bound = true;
  seg.addEventListener('click', function (e) {
    const btn = e.target && e.target.closest ? e.target.closest('[data-startup-resume-mode]') : null;
    if (!btn) return;
    setStartupResumeModePreference(btn.getAttribute('data-startup-resume-mode'), { toast: true });
  });
  syncStartupResumeModeUi();
}

// ── 启动自动播放 / 跳过启动动画 ──────────────────────────────────────────────
function applyStartupAutoplayUi() {
  const btn = document.getElementById('t-startupAutoplay');
  if (btn) btn.classList.toggle('on', !!prefs().startupAutoplayPreference);
  const skipBtn = document.getElementById('t-startupFastSkip');
  if (skipBtn) skipBtn.classList.toggle('on', !!prefs().startupFastSkipPreference);
  syncStartupResumeModeUi();
}

function toggleStartupAutoplay() {
  const next = !prefs().startupAutoplayPreference;
  patchPreferences({ startupAutoplayPreference: next });
  saveBooleanPreference(classicConstant('STARTUP_AUTOPLAY_STORE_KEY'), next);
  applyStartupAutoplayUi();
  root.showToast(next ? preferencesUiModesText('startup_autoplay_on') : preferencesUiModesText('startup_autoplay_off'));
  if (next) {
    root.startupAutoplayAttempted = false;
    root.queueStartupAutoplayAfterHomeReveal('setting-toggle');
  } else {
    root.startupAutoplayHomeQueuedReason = '';
    root.startupAutoplayJobId += 1;
    root.clearStartupAutoplayRetryTimer();
  }
}

function toggleStartupFastSkip() {
  const next = !prefs().startupFastSkipPreference;
  patchPreferences({ startupFastSkipPreference: next });
  saveBooleanPreference(classicConstant('STARTUP_FAST_SKIP_STORE_KEY'), next);
  applyStartupAutoplayUi();
  root.showToast(next ? preferencesUiModesText('fast_skip_on') : preferencesUiModesText('fast_skip_off'));
}

// ── Spotify 远端开关 ─────────────────────────────────────────────────────────
// Spotify 的两个开关都由 window.SpotifyRemote 持有（它才是真正执行这两件事的模块）。
// 界面只负责点亮状态与写偏好，不去复制一份布尔值 —— 两份状态一定会分叉。
function spotifyRemotePrefsSnapshot() {
  return (root.SpotifyRemote && root.SpotifyRemote.prefs) ? root.SpotifyRemote.prefs() : null;
}

function applySpotifyRemotePrefsUi() {
  const remotePrefs = spotifyRemotePrefsSnapshot();
  const switchBtn = document.getElementById('t-spotifySwitchSource');
  const launchBtn = document.getElementById('t-spotifyRemoteLaunch');
  if (switchBtn) switchBtn.classList.toggle('on', !!(remotePrefs && remotePrefs.switchSource));
  if (launchBtn) launchBtn.classList.toggle('on', !!(remotePrefs && remotePrefs.launch));
}

function toggleSpotifySwitchSource() {
  const remotePrefs = spotifyRemotePrefsSnapshot();
  if (!remotePrefs || typeof root.SpotifyRemote.setPref !== 'function') return;
  const next = !remotePrefs.switchSource;
  root.SpotifyRemote.setPref('switchSource', next);
  applySpotifyRemotePrefsUi();
  root.showToast(next ? preferencesUiModesText('settings_spotify_switch_source_on') : preferencesUiModesText('settings_spotify_switch_source_off'));
}

function toggleSpotifyRemoteLaunch() {
  const remotePrefs = spotifyRemotePrefsSnapshot();
  if (!remotePrefs || typeof root.SpotifyRemote.setPref !== 'function') return;
  const next = !remotePrefs.launch;
  root.SpotifyRemote.setPref('launch', next);
  applySpotifyRemotePrefsUi();
  root.showToast(next ? preferencesUiModesText('settings_spotify_launch_on') : preferencesUiModesText('settings_spotify_launch_off'));
}

// ── 默认源选择器 ─────────────────────────────────────────────────────────────
// 选项由 provider 注册表派生（preferred 能力），不写死平台清单 —— 以后新增可被指定的平台，
// 这里自动多一项，不需要记得回来改。
function applyPreferredSourceUi() {
  const select = document.getElementById('preferred-source-select');
  if (!select || typeof root.preferredSourceOptions !== 'function') return;
  const current = root.readPreferredSourcePreference();
  const options = root.preferredSourceOptions();
  // 语言切换后文案要跟着变，所以每次都按当前词典重建，而不是只在初始化时建一次。
  select.innerHTML = '';
  options.forEach(function (option) {
    const node = document.createElement('option');
    node.value = option.value;
    node.textContent = option.label;
    select.appendChild(node);
  });
  select.value = options.some(function (option) { return option.value === current; })
    ? current
    : classicConstant('PREFERRED_SOURCE_AUTO');
}

function setPreferredSourceProvider(value) {
  if (!root.savePreferredSourcePreference(value)) return;
  applyPreferredSourceUi();
  // 调成「不指定」时不要报平台名，否则会显示成"已改为 不指定（保持原样）"这种读不通的话。
  const provider = root.preferredSourceProvider();
  root.showToast(provider
    ? preferencesUiModesText('settings_preferred_source_on', '默认源已设为 {provider}', { provider: root.providerRegistryLabel(provider) })
    : preferencesUiModesText('settings_preferred_source_off', '已改为不指定默认源'));
}

// ── 账号胶囊自动隐藏 ─────────────────────────────────────────────────────────
function applyUserCapsuleAutoHideState() {
  document.body.classList.toggle('user-capsule-auto-hide', !!prefs().userCapsuleAutoHide);
  const btn = document.getElementById('user-capsule-hide-btn');
  if (btn) {
    btn.classList.toggle('on', !!prefs().userCapsuleAutoHide);
    btn.textContent = prefs().userCapsuleAutoHide ? '›' : '‹';
    btn.title = prefs().userCapsuleAutoHide ? preferencesUiModesText('capsule_disable_autohide') : preferencesUiModesText('auto_hide_capsule', '自动隐藏账号胶囊');
  }
}

function toggleUserCapsuleAutoHide(e) {
  if (e && e.stopPropagation) e.stopPropagation();
  const next = !prefs().userCapsuleAutoHide;
  patchPreferences({ userCapsuleAutoHide: next });
  saveBooleanPreference(classicConstant('USER_CAPSULE_AUTO_HIDE_STORE_KEY'), next);
  applyUserCapsuleAutoHideState();
  root.showToast(next ? preferencesUiModesText('capsule_auto_hidden') : preferencesUiModesText('capsule_pinned'));
}

function updateUserCapsuleAutoHideFromPointer(x, y) {
  if (!prefs().userCapsuleAutoHide || root.immersiveMode) {
    document.body.classList.remove('user-capsule-peek');
    return;
  }
  const nearTopRight = x > innerWidth - 112 && y < 126;
  document.body.classList.toggle('user-capsule-peek', nearTopRight);
}

// ── 视觉控制台 FAB 自动隐藏 ──────────────────────────────────────────────────
function applyFxFabAutoHideState(opts) {
  opts = opts || {};
  document.body.classList.toggle('fx-fab-auto-hide', !!prefs().fxFabAutoHide);
  if (!prefs().fxFabAutoHide) {
    document.body.classList.remove('fx-fab-peek');
    root.fxFabAutoHideRevealArmed = true;
  } else if (opts.forceHidden) {
    document.body.classList.remove('fx-fab-peek');
    root.fxFabAutoHideRevealArmed = false;
  }
  const btn = document.getElementById('fx-fab-hide-btn');
  if (btn) {
    btn.classList.toggle('on', !!prefs().fxFabAutoHide);
    btn.textContent = prefs().fxFabAutoHide ? '›' : '‹';
    btn.title = prefs().fxFabAutoHide ? preferencesUiModesText('console_fab_disable_autohide') : preferencesUiModesText('auto_hide_visual', '自动隐藏视觉控制台');
  }
}

function toggleFxFabAutoHide(e) {
  if (e && e.stopPropagation) e.stopPropagation();
  const next = !prefs().fxFabAutoHide;
  patchPreferences({ fxFabAutoHide: next });
  saveBooleanPreference(classicConstant('FX_FAB_AUTO_HIDE_STORE_KEY'), next);
  applyFxFabAutoHideState({ forceHidden: next });
  root.showToast(next ? preferencesUiModesText('console_fab_auto_hidden') : preferencesUiModesText('console_fab_pinned'));
}

function updateFxFabAutoHideFromPointer(x, y) {
  if (!prefs().fxFabAutoHide || !root.diyPlayerMode || root.immersiveMode) {
    document.body.classList.remove('fx-fab-peek');
    root.fxFabAutoHideRevealArmed = true;
    return;
  }
  const panel = document.getElementById('fx-panel');
  const panelOpen = !!(panel && (panel.classList.contains('peek') || panel.classList.contains('show')));
  const nearBottomRight = x > innerWidth - 126 && y > innerHeight - 158;
  if (!nearBottomRight) root.fxFabAutoHideRevealArmed = true;
  document.body.classList.toggle('fx-fab-peek', panelOpen || (nearBottomRight && root.fxFabAutoHideRevealArmed));
}

// ── 全屏工具行 ───────────────────────────────────────────────────────────────
let fullscreenToolsLayoutFrame = 0;
let fullscreenToolsLayoutResizeObserver = null;
let fullscreenToolsLayoutMutationObserver = null;
// 全屏时搬进工具行的按钮，数组顺序 = 行内顺序（与标题栏从左到右一致）。
const FULLSCREEN_TOOL_SELECTORS = ['#visual-guide-btn', '#update-entry', '#hotkey-settings-btn', '#diy-mode-btn'];

function visibleFullscreenToolsAccountRects() {
  const zoneRoot = document.getElementById('top-right');
  if (!zoneRoot) return [];
  const pills = Array.prototype.slice.call(zoneRoot.querySelectorAll('.top-account-pill'));
  const nodes = pills.length ? pills : [document.getElementById('user-btn') || zoneRoot];
  return nodes.map(function (node) {
    if (!node || !node.isConnected) return null;
    const style = window.getComputedStyle ? getComputedStyle(node) : null;
    if (style && (style.display === 'none' || style.visibility === 'hidden')) return null;
    const rect = node.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0 ? rect : null;
  }).filter(Boolean);
}

function fullscreenToolsAccountBounds() {
  const rects = visibleFullscreenToolsAccountRects();
  if (!rects.length) {
    const fallback = document.getElementById('user-btn') || document.getElementById('top-right');
    return fallback ? fallback.getBoundingClientRect() : null;
  }
  return rects.reduce(function (bounds, rect) {
    bounds.left = Math.min(bounds.left, rect.left);
    bounds.right = Math.max(bounds.right, rect.right);
    bounds.top = Math.min(bounds.top, rect.top);
    bounds.bottom = Math.max(bounds.bottom, rect.bottom);
    return bounds;
  }, { left: Infinity, right: -Infinity, top: Infinity, bottom: -Infinity });
}

function isFullscreenNow() {
  return !!(root.desktopRuntimeState.fullscreen || root.desktopFullscreenActive || document.fullscreenElement || document.body.classList.contains('desktop-fullscreen'));
}

// 全屏工具行：进入全屏把标题栏这排按钮**搬**进 #fullscreen-tools-zone，退出全屏再搬回去。
// 为什么搬而不是复制：热键按钮的文案、更新入口的下载/可用状态都长在节点自己身上
// （更新入口还有个进度环要按 id 取），复制一份就得给每个控件再写一套同步逻辑；搬移顺带保证全局
// 只有一个实例，不会出现两份状态对不上。语言按钮已移出标题栏、进 DIY 视觉控制台，不在名单里。
// Moving (not cloning) is deliberate: the hotkey label and the update entry's progress live on
// the nodes themselves, so clones would each need their own syncing. The language switcher has
// moved out of the title bar into the DIY visual console, so it is not part of this list.
// 为什么拦在入口而不是给每个按钮各配一个全屏镜像：标题栏以后再加工具按钮时，镜像写法会静默漏掉
// 新按钮（全屏下直接消失），而这里漏掉的是同一份名单 —— 目前没有自动守卫盯这份名单，加标题栏按钮时
// 记得同步这里（`scripts/frontend-guard.mjs` 只校验模块清单/全局重名/内联事件/语言包）。
// 还原点取「控件簇里的第一个窗口按钮」（最小化）：按数组顺序逐个 insertBefore 到它前面，顺序自然
// 与 HTML 里一致，不需要记住谁原来在谁后面，重复调用也是幂等的。
// 锁定软件操作后，软件界面不参与鼠标命中：全局 pointermove 观察者（视差、自动隐藏、
// 悬停提示等）必须先问一句，否则鼠标划过桌面时界面还在跟着动。
// With the software locked the UI is out of hit testing; global pointermove observers
// (parallax, auto-hide, hover cues) must bail out or the UI keeps reacting to desktop movement.
function desktopSoftwarePointerIgnored() {
  return !!(typeof document !== 'undefined' && document.body
    && document.body.classList && document.body.classList.contains('desktop-software-locked'));
}

function syncFullscreenToolsRow(isFullscreen) {
  const zone = document.getElementById('fullscreen-tools-zone');
  const desktopZone = document.getElementById('desktop-tools-zone');
  const bar = document.querySelector('.desktop-window-controls');
  if (!zone || !bar) return;
  // 完整桌面模式下标题栏整条隐藏，工具按钮改停到右上角控制器左侧；桌面模式优先于全屏。
  const desktopMode = !!(document.body && document.body.classList.contains('desktop-wallpaper-mode'));
  const target = desktopMode && desktopZone ? desktopZone : (isFullscreen ? zone : bar);
  const anchor = bar.querySelector('[data-window-action="minimize"]') || null;
  for (let i = 0; i < FULLSCREEN_TOOL_SELECTORS.length; i++) {
    const node = document.querySelector(FULLSCREEN_TOOL_SELECTORS[i]);
    if (!node) continue;
    if (target !== bar) {
      if (node.parentNode !== target) target.appendChild(node);
    } else if (node.parentNode !== bar) {
      bar.insertBefore(node, anchor);
    }
  }
  syncDiyModeButton();
  // 搬移会改变行宽（不同语言的按钮文案长度不同），而位置依赖行宽 —— 搬完必须重新量一次。
  if (!desktopMode && isFullscreen) layoutFullscreenToolsZone();
}

function layoutFullscreenToolsZone() {
  const zone = document.getElementById('fullscreen-tools-zone');
  if (!zone) return null;
  // 先读后写：行宽由内容决定（不写死，文案会随语言变长），读一次尺寸不会连带清掉后面的写。
  const size = zone.getBoundingClientRect();
  const width = Math.max(0, Math.round(size.width));
  const height = Math.max(0, Math.round(size.height));
  const gap = innerWidth < 820 ? 8 : 12;
  // 兜底与 #top-right 的 right/top 对齐；拿不到账号胶囊（隐藏/尚未布局）时也不会跑到屏幕外。
  let right = 24;
  let top = 80;
  const anchor = fullscreenToolsAccountBounds();
  if (anchor && isFinite(anchor.right) && isFinite(anchor.bottom)
    && anchor.right > anchor.left && anchor.bottom > anchor.top) {
    right = innerWidth - anchor.right;
    top = anchor.bottom + gap;
  }
  right = Math.max(12, Math.min(innerWidth - 12, right));
  top = Math.max(8, Math.min(Math.max(8, innerHeight - height - 8), top));
  document.documentElement.style.setProperty('--fullscreen-tools-right', right.toFixed(1) + 'px');
  document.documentElement.style.setProperty('--fullscreen-tools-top', top.toFixed(1) + 'px');
  return { left: Math.max(0, innerWidth - right - width), top: top, width: width, height: height };
}

function scheduleFullscreenToolsLayout() {
  if (fullscreenToolsLayoutFrame) return;
  fullscreenToolsLayoutFrame = requestAnimationFrame(function () {
    fullscreenToolsLayoutFrame = 0;
    layoutFullscreenToolsZone();
  });
}

function setupFullscreenToolsLayoutTracking() {
  const zoneRoot = document.getElementById('top-right');
  if (!zoneRoot || zoneRoot.__fullscreenToolsLayoutTracking) return;
  zoneRoot.__fullscreenToolsLayoutTracking = true;
  window.addEventListener('resize', scheduleFullscreenToolsLayout, { passive: true });
  document.addEventListener('fullscreenchange', scheduleFullscreenToolsLayout);
  if (typeof ResizeObserver === 'function') {
    fullscreenToolsLayoutResizeObserver = new ResizeObserver(scheduleFullscreenToolsLayout);
    fullscreenToolsLayoutResizeObserver.observe(zoneRoot);
  }
  if (typeof MutationObserver === 'function') {
    fullscreenToolsLayoutMutationObserver = new MutationObserver(scheduleFullscreenToolsLayout);
    fullscreenToolsLayoutMutationObserver.observe(zoneRoot, { childList: true, subtree: true, attributes: true, attributeFilter: ['class', 'style', 'hidden'] });
  }
  scheduleFullscreenToolsLayout();
}

// 全屏工具行悬停提示：语言菜单移进 DIY 视觉控制台后，原来的菜单命中特例已作废，
// 只剩「引导 / Fx 面板 / 热键弹窗」打开时不弹。
function shouldSuppressFullscreenToolsPeek() {
  const fxPanel = document.getElementById('fx-panel');
  const hotkeyModal = document.getElementById('hotkey-modal');
  const fxPanelOpen = !!(fxPanel && (fxPanel.classList.contains('peek') || fxPanel.classList.contains('show')));
  const hotkeyOpen = !!(hotkeyModal && hotkeyModal.classList.contains('show'));
  return !!(root.visualGuideActive || fxPanelOpen || hotkeyOpen);
}

function updateFullscreenToolsPeekFromPointer(x, y) {
  if (!isFullscreenNow() || root.immersiveMode || shouldSuppressFullscreenToolsPeek()) {
    document.body.classList.remove('fullscreen-tools-peek');
    return;
  }
  const rect = layoutFullscreenToolsZone();
  if (!rect) return;
  const anchorRect = fullscreenToolsAccountBounds() || rect;
  const hitLeft = Math.min(rect.left, anchorRect.left) - 26;
  const hitRight = Math.max(rect.left + rect.width, anchorRect.right) + 26;
  const hitTop = Math.min(rect.top, anchorRect.top) - 18;
  const hitBottom = Math.max(rect.top + rect.height, anchorRect.bottom) + 16;
  const active = x >= hitLeft && x <= hitRight && y >= hitTop && y <= hitBottom;
  document.body.classList.toggle('fullscreen-tools-peek', active);
}

// ── DIY 玩家模式 ─────────────────────────────────────────────────────────────
function syncDiyModeButton() {
  // 只有一个 DIY 按钮：窗口化时在标题栏，全屏时被 syncFullscreenToolsRow() 搬进工具行。
  // 以前全屏另有一个 #fullscreen-diy-btn 镜像，两处状态要同步；搬移之后镜像已删除。
  const btn = document.getElementById('diy-mode-btn');
  if (!btn) return;
  const diyOn = prefs().diyPlayerMode;
  btn.classList.toggle('on', diyOn);
  btn.setAttribute('aria-pressed', diyOn ? 'true' : 'false');
  btn.title = diyOn ? preferencesUiModesText('mode_diy_disable') : preferencesUiModesText('btn_diy_mode', '开启 DIY 玩家模式');
  btn.setAttribute('aria-label', btn.title);
}

function applyDiyMode(on, opts) {
  opts = opts || {};
  const diyOn = !!on;
  patchPreferences({ diyPlayerMode: diyOn });
  document.documentElement.classList.toggle('diy-mode-preload', diyOn);
  document.documentElement.classList.toggle('simple-mode-preload', !diyOn);
  document.body.classList.toggle('diy-mode', diyOn);
  document.body.classList.toggle('simple-mode', !diyOn);
  syncDiyModeButton();
  if (opts.save) saveDiyModePreference(diyOn);
  if (!diyOn) {
    root.toggleFxPanel(false);
    root.togglePlaylistPanel(false);
    root.closeUploadTip(false);
    const quality = document.getElementById('quality-control');
    const volume = document.getElementById('volume-control');
    if (quality) quality.classList.remove('open');
    if (volume) volume.classList.remove('open');
  }
  if (opts.toast) root.showToast(diyOn ? preferencesUiModesText('mode_diy_enabled') : preferencesUiModesText('mode_switched_back_minimal'));
  if (opts.animate && root.gsap) {
    const diyBtn = document.getElementById('diy-mode-btn');
    if (diyBtn) root.gsap.fromTo(diyBtn, { scale: 0.94 }, { scale: 1, duration: 0.34, ease: 'back.out(1.8)', overwrite: true });
  }
}

function toggleDiyMode() {
  applyDiyMode(!prefs().diyPlayerMode, { save: true, toast: true, animate: true });
  if (root.visualGuideActive) {
    root.visualGuideState.mode = prefs().diyPlayerMode ? 'diy' : 'simple';
    root.showVisualGuideStep(0);
  }
}

export {
  preferencesUiModesText,
  normalizeCloseBehavior,
  normalizeStartupResumeMode,
  syncCloseBehaviorUi,
  setCloseBehaviorPreference,
  bindCloseBehaviorControls,
  initializeDesktopCloseBehavior,
  startupResumeSecondsFromSnapshot,
  applyStartupResumeModeToRestoredSnapshot,
  syncStartupResumeModeUi,
  setStartupResumeModePreference,
  bindStartupResumeModeControls,
  applyStartupAutoplayUi,
  toggleStartupAutoplay,
  toggleStartupFastSkip,
  spotifyRemotePrefsSnapshot,
  applySpotifyRemotePrefsUi,
  toggleSpotifySwitchSource,
  toggleSpotifyRemoteLaunch,
  applyPreferredSourceUi,
  setPreferredSourceProvider,
  applyUserCapsuleAutoHideState,
  toggleUserCapsuleAutoHide,
  updateUserCapsuleAutoHideFromPointer,
  applyFxFabAutoHideState,
  toggleFxFabAutoHide,
  updateFxFabAutoHideFromPointer,
  FULLSCREEN_TOOL_SELECTORS,
  visibleFullscreenToolsAccountRects,
  fullscreenToolsAccountBounds,
  isFullscreenNow,
  desktopSoftwarePointerIgnored,
  syncFullscreenToolsRow,
  layoutFullscreenToolsZone,
  scheduleFullscreenToolsLayout,
  setupFullscreenToolsLayoutTracking,
  shouldSuppressFullscreenToolsPeek,
  updateFullscreenToolsPeekFromPointer,
  syncDiyModeButton,
  applyDiyMode,
  toggleDiyMode,
};
