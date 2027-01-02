// 桌面浮层共享状态与基础依赖（原 10-shell/04-desktop-overlay-fullscreen.js 顶层 var / 头两个函数）。
//
// 约定（与 features/wallpaper 同款）：
//   - 全部可变顶层 var 收进 `S`（bridge.js 用访问器把 desktopWallpaperRuntimeState /
//     desktopFullscreenActive / desktopWindowState 三个名字挂回 window，classic 模块仍按裸名读）；
//   - 只读常量仍按原名导出（DESKTOP_ICON_SHIELD_TARGETS / DESKTOP_ICON_SHIELD_SELECTOR）；
//   - 模块顶层只做定义，不读 DOM、不碰 window。



export const DESKTOP_ICON_SHIELD_TARGETS = [
  { selector: '#bottom-bar', kind: 'player-control' },
  { selector: '#search-area', kind: 'search' },
  { selector: '#top-right', kind: 'account-actions' },
  { selector: '#desktop-mode-control-handle', kind: 'desktop-controls' },
  { selector: '#desktop-mode-control-panel', kind: 'desktop-controls' },
  { selector: '#desktop-tools-zone', kind: 'desktop-controls' },
  { selector: '#fx-panel', kind: 'fx-panel' },
  { selector: '#fx-fab', kind: 'fx-launcher' },
  { selector: '#fx-fab-hide-btn', kind: 'fx-launcher-toggle' },
  { selector: '#playlist-panel', kind: 'playlist-panel' },
  { selector: '#empty-home', kind: 'home' },
  { selector: '#desktop-titlebar', kind: 'window-controls' },
  // 全屏工具行里装的是标题栏搬过来的那排按钮，未浮现时用 visibility: hidden 隐藏，
  // 所以这里的可见性判定本来就够用 —— 不需要 ignoreAriaHidden。
  // The row hosts the title bar's tool buttons and hides itself with visibility: hidden when not
  // revealed, so the default visibility test is enough — no aria-hidden override needed.
  { selector: '#fullscreen-tools-zone', kind: 'fullscreen-tools' },
  { selector: '#upload-panel', kind: 'upload-panel' },
  { selector: '#upload-tip', kind: 'upload-tip' },
  { selector: '#bottom-handle', kind: 'player-handle' },
  { selector: '#mini-queue-popover', kind: 'mini-queue' },
  { selector: '#thumb-wrap', kind: 'cover-control' },
  { selector: '#trial-banner', kind: 'trial-banner' },
  { selector: '#source-fallback-notice', kind: 'source-notice' },
  { selector: '#ai-depth-chip', kind: 'depth-chip' },
  { selector: '#beat-chip', kind: 'beat-chip' },
  { selector: '#cover-color-pop', kind: 'cover-color' },
  { selector: '#color-lab-pop', kind: 'color-lab' },
  { selector: '.quality-popover', kind: 'quality-popover' },
  { selector: '.volume-popover', kind: 'volume-popover' },
  { selector: '#lyric-timing-popover', kind: 'lyric-timing-popover' },
  { selector: '#control-source-switcher', kind: 'source-switcher' },
  { selector: '#cuefield-feedback', kind: 'cuefield-feedback' },
  { selector: '#cookie-export-prompt', kind: 'cookie-export' },
  { selector: '.modal-mask', kind: 'modal', visual: true },
  { selector: '#toast', kind: 'toast', visual: true },
  { selector: '#visual-guide', kind: 'guide', visual: true },
  { selector: '#drop-overlay', kind: 'drop', visual: true },
  { selector: '#splash', kind: 'splash', visual: true }
];

export const DESKTOP_ICON_SHIELD_SELECTOR = DESKTOP_ICON_SHIELD_TARGETS.map(function (target) {
  return target.selector;
}).join(',');

export const S = {
  desktopOverlayPushState: {
    lyricsAt: 0,
    wallpaperAt: 0,
    lastLyricsKey: '',
    lastLyricsBeatKey: '',
    lastLyricsCustomFontId: '',
    lastWallpaperKey: ''
  },
  desktopWallpaperRuntimeState: {
    supported: true,
    active: false,
    enabled: false,
    attaching: false,
    generation: -1,
    lastError: ''
  },
  desktopWallpaperStatusGeneration: -1,
  desktopWallpaperStatusUnsubscribe: null,
  desktopWallpaperRendererOperation: 0,
  desktopWallpaperUiActivationState: false,
  desktopWallpaperHudPrimeTimer: 0,
  desktopIconVisibilityOperation: 0,
  desktopIconVisibilityPending: false,
  desktopSoftwareLockOperation: 0,
  desktopSoftwareLockPending: false,
  desktopModeControlDockState: {
    open: false,
    hideTimer: 0,
    peek: false,
    peekTimer: 0,
    openTimer: 0,
    // 用户主动点关闭后，鼠标还停在把手上时不要立刻又悬停展开。
    // After an explicit click-to-close, hover must not immediately reopen while the pointer stays.
    hoverReopenBlocked: false
  },
  desktopPointerRouteReporter: {
    timer: 0,
    x: 0,
    y: 0,
    hasPointer: false,
    lastKey: '',
    forcePending: false,
    overControls: false
  },
  desktopIconShieldReporter: {
    timer: 0,
    forceEmptyPending: false,
    lastKey: '',
    mutationObserver: null,
    resizeObserver: null,
    shelfTimer: 0,
    observedElements: []
  },
  // 锁定期间面板会展开、尺寸会变，主进程的光标轮询必须拿到最新矩形；除了状态变化时同步，
  // 再挂一个低频心跳兜底，避免漏报导致「面板看得见但点不到」。
  // While locked the panel expands and changes size, and the main-process cursor poll needs the
  // current rect; besides syncing on state changes, a low-frequency heartbeat makes sure a missed
  // report cannot leave the panel visible but unclickable.
  desktopControllerZoneTicker: 0,
  // 全屏
  desktopFullscreenActive: false,
  documentFullscreenActive: false,
  desktopWindowState: {},
  desktopWindowMinimizeTimer: 0,
  desktopWindowRestoreTimer: 0,
  desktopWindowCornerClipTimer: 0,
};

// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
export function desktopOverlayFullscreenText(key, fallback, params) {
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

export function getDesktopWindowApi() {
  return window.desktopWindow && window.desktopWindow.isDesktop ? window.desktopWindow : null;
}
