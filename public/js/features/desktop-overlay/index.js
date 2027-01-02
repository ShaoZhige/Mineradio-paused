// 桌面 / 悬浮窗控制（原 10-shell/04-desktop-overlay-fullscreen.js，Phase 3 第 3 项）。
//
// 拆分结果（全部是 ESM 叶子模块，顶层只做定义；DOM 与 window 访问都发生在 initDesktopOverlay 之后）：
//   state.js          共享状态 S + 常量 + 文案 / 宿主桥取值
//   icon-shield.js    桌面图标排除区（盾形）几何与上报（ResizeObserver / MutationObserver + 250ms 心跳）
//   dock.js           控制器把手的展开 / 悬停状态机与按钮可用性同步
//   pointer-idle.js   指针路由与控制器区域上报（锁定期间主进程靠它判断指针在不在我们的 UI 上）
//   mode-controls.js  控制器面板的事件绑定（AbortController + dispose）
//   lyrics-sync.js    桌面歌词 payload 组装与推送
//   wallpaper-sync.js 整桌壁纸 / 桌面壁纸运行时桥
//   fullscreen.js     窗口外壳、圆角裁剪重算、全屏切换
//
// 启动时机与迁移前一致：10-shell/05-startup-bindings.js 顶层调 initDesktopOverlay()（原文件就在它
// 前一个模块，顶层跑一个自动执行函数 + 一个 320ms 心跳）。非桌面模式（没有 window.desktopWindow）
// 时 initDesktopWindowShell 返回 null，心跳照旧只做两次 isDesktopLyrics/isWallpaperMode 判空。

import { initDesktopWindowShell } from './fullscreen.js';
import { pushDesktopLyricsState } from './lyrics-sync.js';
import { ensureDesktopWallpaperFunctionalUi } from './wallpaper-sync.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export { S as desktopOverlayState, desktopOverlayFullscreenText, getDesktopWindowApi } from './state.js';
export { toggleFullscreen, initDesktopWindowShell, scheduleDesktopWindowCornerClipRefresh } from './fullscreen.js';
export { initDesktopModeControls, disposeDesktopModeControls } from './mode-controls.js';
export { disposeDesktopIconShieldReporter } from './icon-shield.js';
export {
  currentDesktopSongMeta,
  currentDesktopLyricSnapshot,
  pushDesktopLyricsState,
  applyDesktopLyricsState,
  notifyDesktopLyricsBeatMapReady,
} from './lyrics-sync.js';
export {
  pushWallpaperState,
  applyWallpaperModeState,
  desktopBackdropUsesDesktopWallpaper,
  syncDesktopWallpaperBodyClasses,
  desktopWallpaperErrorLabel,
  applyDesktopWallpaperRuntimeStatus,
} from './wallpaper-sync.js';

// 桌面歌词 / 整桌壁纸的轻量心跳（原文件末尾那个顶层 setInterval）：只在对应开关打开时推一次。
export function syncDesktopOverlayState() {
  if (root.fx.desktopLyrics) pushDesktopLyricsState(false);
}

let overlayHealthWatchTimer = 0;
let overlayShellHandle = null;

// 启动悬浮窗控制器：重复调用先收掉上一轮（abort 监听、清计时器），返回 { dispose }。
export function initDesktopOverlay() {
  disposeDesktopOverlay();
  overlayHealthWatchTimer = setInterval(function () {
    if (root.fx && root.fx.desktopLyrics) syncDesktopOverlayState();
    if (root.fx && root.fx.wallpaperMode) ensureDesktopWallpaperFunctionalUi('health-watch');
  }, 320);
  overlayShellHandle = initDesktopWindowShell();
  return { dispose: disposeDesktopOverlay };
}

// 停掉心跳并让窗口外壳收回自己的监听 / 观察器 / api 订阅（幂等）。
export function disposeDesktopOverlay() {
  if (overlayHealthWatchTimer) {
    clearInterval(overlayHealthWatchTimer);
    overlayHealthWatchTimer = 0;
  }
  if (overlayShellHandle && typeof overlayShellHandle.dispose === 'function') overlayShellHandle.dispose();
  overlayShellHandle = null;
}
