// Fx 面板动作层（期 4 / 方案 02 Phase 3 第 1 项：原 07-fx/07-bindings-shelf-immersive.js 的写入口）。
//
// 负责视觉开关的翻转（toggleFx）、面板开关（toggleFxPanel / handleFxFabClick）、恢复默认（resetFx）、
// 歌单架三态（setShelfMode / setShelfCameraMode / setShelfPresence / 配色）与沉浸式模式。
// DOM 事件绑定在 bindings.js；本文件只放动作与共享的簿记状态。
//
// 约定与其它 ESM 叶子模块一致：
//   - 顶层只做定义，不碰 DOM、不写 window；
//   - classic 全局一律在调用时经 root 取（ESM 早于 classic 模块求值）；
//   - fx 真值在 store/fx.js（root.fx 是 bridge-state 挂的整对象访问器）；整体替换走 setFx()，
//     属性级变更后发 emitFxChanged(key)；
//   - 偏好（controlsAutoHide / diyPlayerMode）走 store/preferences.js：读用 root 访问器，写用 patchPreferences；
//   - 面板悬停簿记（fxPanelClickClosed / fxPanelPeekOpenedAt）此前是 classic 顶层 var，仍被
//     10-shell/02-peek-panels-upload.js 按裸名读写，由 bridge 挂成访问器转发到本文件。
import { FX_DEFAULTS as fxDefaults, emitFxChanged, setFx } from '../../store/fx.js';
import { patchPreferences } from '../../store/preferences.js';
import { clampRange, normalizeHexColor } from '../../core/util.js';
import {
  normalizeShelfCameraMode,
  normalizeShelfPresence,
  shelfDefaultAngleForCameraMode,
  wallpaperEngineBorderlessCaptureSupported,
} from './save-read.js';

const root = typeof window !== 'undefined' ? window : globalThis;

// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
export function bindingsShelfImmersiveText(key, fallback, params) {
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
export function toggleWallpaperModeFromUi() {
  if (typeof root.desktopWallpaperRuntimeState !== 'undefined' && root.desktopWallpaperRuntimeState.supported === false) {
    root.showToast(bindingsShelfImmersiveText('fx_desktop_wallpaper_unsupported'));
    return Promise.resolve({ ok: false, enabled: false, error: 'WALLPAPER_PLATFORM_UNSUPPORTED' });
  }
  var desired = !root.fx.wallpaperMode;
  root.fx.wallpaperMode = desired;
  emitFxChanged('wallpaperMode');
  root.updateFxInputs();
  return root.applyWallpaperModeState(true).then(function (result) {
    if (result && result.rendererStale) return result;
    var accepted = !!(result && result.ok === true && result.enabled === desired);
    if (accepted) root.showToast(desired ? (bindingsShelfImmersiveText('bind_full_desktop_on') + root.desktopInteractionHotkeyHint()) : bindingsShelfImmersiveText('bind_full_desktop_off'));
    else if (desired) root.showToast(bindingsShelfImmersiveText('bind_full_desktop_start_failed') + root.desktopWallpaperErrorLabel(result && result.error));
    else root.showToast(bindingsShelfImmersiveText('bind_full_desktop_close_failed') + root.desktopWallpaperErrorLabel(result && result.error));
    return result;
  });
}
export function toggleFx(key) {
  if (root.isDevelopmentLockedFx(key)) {
    root.normalizeDevelopmentLockedFxState();
    root.saveLyricLayout({ user: true, reason: key });
    root.updateFxInputs();
    root.applyDesktopLyricsState(true);
    root.applyWallpaperModeState(true);
    root.showToast(bindingsShelfImmersiveText('fx_dev_unavailable'));
    return;
  }
  if (key === 'wallpaperMode') {
    toggleWallpaperModeFromUi();
    return;
  }
  root.fx[key] = !root.fx[key];
  // 写入口统一通知 key 变化（fx 是普通对象，不做逐属性拦截；订阅方按 key 刷新即可）。
  emitFxChanged(key);
  var toggleId = 't-' + (key === 'floatLayer' ? 'float' : key === 'aiDepth' ? 'aidepth' : key);
  var toggle = document.getElementById(toggleId);
  if (toggle) toggle.classList.toggle('on', root.fx[key]);
  if (key === 'lyricGlow' || key === 'lyricGlowBeat') root.updateLyricGlowControls();
  root.syncFxUniforms();
  if (key === 'lyricCameraLock' || key === 'lyricGlow' || key === 'lyricGlowBeat' || key === 'lyricGlowParticles' || key === 'lyricVerticalFloat' || key === 'lyricLiveViewportFit' || key === 'lyricContextHighQuality' || key === 'lyricBackdropAdapt' || key === 'coverBackdropAdapt' || key === 'backgroundStarRiver' || key === 'lyricPauseHold' || key === 'bloom' || key === 'edge' || key === 'cinema' || key === 'aiDepth' || key === 'desktopLyrics' || key === 'desktopLyricsClickThrough' || key === 'desktopLyricsCinema' || key === 'desktopLyricsHighlight' || key === 'wallpaperMode' || key === 'sonicGroundFloatingEnabled' || key === 'sonicAudioMonitorEnabled' || key === 'sonicAudioAutoTrack' || key === 'shelfShowPodcasts' || key === 'shelfMergeCollections' || key === 'liveBackgroundKeep' || key === 'memoryAutoTrimApp' || key === 'memoryAutoTrimOnBackground' || key === 'memoryAutoSystemTrim' || key === 'memorySystemAutoElevate' || key === 'wallpaperEngineSilentWindows' || key === 'wallpaperEngineGlassSampler' || key === 'wallpaperEngineCaptureRender' || key === 'desktopWallpaperBackdrop' || key === 'beatAnalysis') root.saveLyricLayout({ user: true, reason: key });
  // 自动节奏分析：关掉时要把已经排队的分析和预热一起撤掉，否则关闭后仍会跑完一次分析。
  // 打开时立刻给队列预热，不然要等到下一首切歌才看得到效果。
  // Off must drop both the queued analysis and the prefetch, or one more pass still runs after the
  // switch flips. On warms the queue immediately, otherwise nothing observable happens until the
  // next track switch.
  if (key === 'beatAnalysis') {
    if (!root.fx.beatAnalysis) {
      if (typeof root.cancelBeatAnalysisTimer === 'function') root.cancelBeatAnalysisTimer();
      if (typeof root.cancelBeatPrefetchTimer === 'function') root.cancelBeatPrefetchTimer();
      root.beatAnalysisStartedAt = 0;
      if (typeof root.hideBeatChip === 'function') root.hideBeatChip();
    } else if (typeof root.scheduleQueueBeatPrefetch === 'function') {
      root.scheduleQueueBeatPrefetch(root.currentIdx, 900);
    }
    root.showToast(root.fx.beatAnalysis
      ? bindingsShelfImmersiveText('bind_beat_analysis_on')
      : bindingsShelfImmersiveText('bind_beat_analysis_off'));
  }
  if ((key === 'sonicAudioMonitorEnabled' || key === 'sonicAudioAutoTrack') && typeof root.refreshSonicAudioMonitorUi === 'function') root.refreshSonicAudioMonitorUi();
  if (key === 'floatLayer') { if (root.fx.floatLayer) root.createFloatLayer(); else root.destroyFloatLayer(); root.saveLyricLayout({ user: true, reason: key }); }
  if (key === 'desktopLyrics') root.applyDesktopLyricsState(true);
  if (key === 'desktopLyricsClickThrough' || key === 'desktopLyricsCinema' || key === 'desktopLyricsHighlight') root.pushDesktopLyricsState(true);
  if (key === 'lyricGlow' || key === 'lyricGlowBeat' || key === 'lyricGlowParticles') root.pushDesktopLyricsState(true);
  if (key === 'lyricContextHighQuality' && typeof root.invalidateLyricQualityTextures === 'function') {
    root.invalidateLyricQualityTextures('context-quality-toggle', { release: true });
  }
  if (key === 'backgroundStarRiver') {
    if (typeof root.updateBackgroundStarRiverState === 'function') root.updateBackgroundStarRiverState(0.016, true);
    root.showToast(root.fx.backgroundStarRiver !== false ? bindingsShelfImmersiveText('bind_starfield_on') : bindingsShelfImmersiveText('bind_starfield_off'));
  }
  // 捕获渲染要重建壁纸层才生效（原生嵌入 vs 视频流是两条完全不同的启动路径）。
  if (key === 'wallpaperEngineCaptureRender') {
    // 用户手动切换 = 重新给捕获一次机会，清掉上一轮的回退标记。
    // 标记状态在壁纸引擎特性的 W 里（WPE 懒加载），经它挂回的入口写入；未加载时无需清理。
    try {
      if (typeof root.resetWallpaperEngineCaptureRenderFallback === 'function') root.resetWallpaperEngineCaptureRenderFallback();
    } catch (e) { }
    try {
      if (typeof root.wallpaperEngineSelection !== 'undefined'
        && root.wallpaperEngineSelection && root.wallpaperEngineSelection.active
        && typeof root.applyWallpaperEngineBackground === 'function') {
        root.applyWallpaperEngineBackground(null, false);
      }
    } catch (e) { }
    root.showToast(root.fx.wallpaperEngineCaptureRender
      ? bindingsShelfImmersiveText('bind_we_capture_on', "壁纸捕获渲染已开启（重新应用壁纸后生效）")
      : bindingsShelfImmersiveText('bind_we_capture_off', "壁纸捕获渲染已关闭"));
  }
  if (key === 'wallpaperMode') root.applyWallpaperModeState(true);
  if (key === 'shelfShowPodcasts' || key === 'shelfMergeCollections') {
    if (root.shelfManager && root.shelfManager.rebuild) root.shelfManager.rebuild(true);
    if (root.shelfManager && root.shelfManager.refreshTheme) root.shelfManager.refreshTheme();
  }
  if (key === 'liveBackgroundKeep') {
    root.fx.performanceBackground = root.fx.liveBackgroundKeep ? 'keep' : 'auto';
    root.updatePerformanceControls();
    root.saveLyricLayout({ user: true, reason: 'liveBackgroundKeep' });
    if (root.fx.liveBackgroundKeep && root.backgroundCacheTrimTimer) {
      clearTimeout(root.backgroundCacheTrimTimer);
      root.backgroundCacheTrimTimer = 0;
    }
    root.updateRenderPowerClasses();
    root.applyRendererPowerMode();
    if (root.fx.liveBackgroundKeep) root.recoverVisualsAfterBackground('live-background-keep');
  }
  if (key === 'memoryAutoTrimApp' || key === 'memoryAutoTrimOnBackground' || key === 'memoryAutoSystemTrim' || key === 'memorySystemAutoElevate') {
    if (typeof root.updateMemoryControls === 'function') root.updateMemoryControls();
    if (typeof root.configureMemoryReductFromFx === 'function') root.configureMemoryReductFromFx('toggle', key === 'memoryAutoSystemTrim' && root.fx.memoryAutoSystemTrim);
  }
  if (key === 'lyricGlow') root.showToast(root.fx.lyricGlow ? bindingsShelfImmersiveText('bind_lyrics_bloom_on') : bindingsShelfImmersiveText('bind_lyrics_bloom_off'));
  if (key === 'lyricGlowBeat') root.showToast(root.fx.lyricGlowBeat ? bindingsShelfImmersiveText('bind_lyrics_bloom_beat') : bindingsShelfImmersiveText('bind_lyrics_bloom_offbeat'));
  if (key === 'lyricGlowParticles') root.showToast(root.fx.lyricGlowParticles ? bindingsShelfImmersiveText('bind_lyrics_particles_on') : bindingsShelfImmersiveText('bind_lyrics_particles_off'));
  if (key === 'lyricVerticalFloat') root.showToast(root.fx.lyricVerticalFloat !== false ? bindingsShelfImmersiveText('bind_lyrics_float_on') : bindingsShelfImmersiveText('bind_lyrics_float_off'));
  if (key === 'lyricLiveViewportFit') root.showToast(root.fx.lyricLiveViewportFit !== false ? bindingsShelfImmersiveText('bind_lyrics_bounds_on') : bindingsShelfImmersiveText('bind_lyrics_bounds_off'));
  if (key === 'lyricContextHighQuality') root.showToast(root.fx.lyricContextHighQuality !== false ? bindingsShelfImmersiveText('bind_adjacent_hd_on') : bindingsShelfImmersiveText('bind_adjacent_hd_off'));
  if (key === 'lyricBackdropAdapt') root.showToast(root.fx.lyricBackdropAdapt !== false ? bindingsShelfImmersiveText('bind_global_lyrics_on') : bindingsShelfImmersiveText('bind_global_lyrics_off'));
  if (key === 'coverBackdropAdapt') root.showToast(root.fx.coverBackdropAdapt !== false ? bindingsShelfImmersiveText('bind_cover_particle_on') : bindingsShelfImmersiveText('bind_cover_particle_off'));
  if (key === 'lyricPauseHold') root.showToast(root.fx.lyricPauseHold !== false ? bindingsShelfImmersiveText('bind_keep_lyrics_paused') : bindingsShelfImmersiveText('bind_hide_lyrics_paused'));
  if (key === 'desktopLyrics') root.showToast(root.fx.desktopLyrics ? bindingsShelfImmersiveText('desktop_lyrics_on', '桌面歌词已开启') : bindingsShelfImmersiveText('desktop_lyrics_off', '桌面歌词已关闭'));
  if (key === 'desktopLyricsClickThrough') root.showToast(root.fx.desktopLyricsClickThrough !== false ? bindingsShelfImmersiveText('desktop_lyrics_locked', '桌面歌词已锁定') : bindingsShelfImmersiveText('desktop_lyrics_unlocked', '桌面歌词可移动'));
  if (key === 'desktopLyricsCinema') root.showToast(root.fx.desktopLyricsCinema !== false ? bindingsShelfImmersiveText('bind_desktop_cinema_on') : bindingsShelfImmersiveText('bind_desktop_cinema_off'));
  if (key === 'desktopLyricsHighlight') root.showToast(root.fx.desktopLyricsHighlight === true ? bindingsShelfImmersiveText('bind_desktop_hl_on') : bindingsShelfImmersiveText('bind_desktop_hl_off'));
  if (key === 'wallpaperMode') root.showToast(root.fx.wallpaperMode ? bindingsShelfImmersiveText('bind_wallpaper_on') : bindingsShelfImmersiveText('bind_wallpaper_off'));
  if (key === 'shelfShowPodcasts') root.showToast(root.fx.shelfShowPodcasts !== false ? bindingsShelfImmersiveText('bind_shelf_show_podcast') : bindingsShelfImmersiveText('bind_shelf_hide_podcast'));
  if (key === 'shelfMergeCollections') root.showToast(root.fx.shelfMergeCollections === true ? bindingsShelfImmersiveText('bind_merged_scroll') : bindingsShelfImmersiveText('bind_fav_scroll_paging'));
  if (key === 'liveBackgroundKeep') root.showToast(root.fx.liveBackgroundKeep ? bindingsShelfImmersiveText('bind_stream_keepalive_on') : bindingsShelfImmersiveText('bind_stream_keepalive_off'));
  if (key === 'memoryAutoTrimApp') root.showToast(root.fx.memoryAutoTrimApp ? bindingsShelfImmersiveText('bind_player_compress_on') : bindingsShelfImmersiveText('bind_player_compress_off'));
  if (key === 'memoryAutoTrimOnBackground') root.showToast(root.fx.memoryAutoTrimOnBackground ? bindingsShelfImmersiveText('bind_bg_compress_on') : bindingsShelfImmersiveText('bind_bg_compress_off'));
  if (key === 'memoryAutoSystemTrim') root.showToast(root.fx.memoryAutoSystemTrim ? bindingsShelfImmersiveText('bind_memreduct_on') : bindingsShelfImmersiveText('bind_memreduct_off'));
  if (key === 'memorySystemAutoElevate') root.showToast(root.fx.memorySystemAutoElevate ? bindingsShelfImmersiveText('bind_allow_elevate') : bindingsShelfImmersiveText('bind_no_auto_elevate'));
  if (key === 'wallpaperEngineSilentWindows') {
    root.showToast(root.fx.wallpaperEngineSilentWindows !== false
      ? bindingsShelfImmersiveText('bind_we_quiet_on')
      : bindingsShelfImmersiveText('bind_we_quiet_off'));
  }
  if (key === 'desktopWallpaperBackdrop') {
    // 桌面模式下切换背景来源：立刻重算 body 层级并把新的 backdrop 下发给主进程。
    // Switching the backdrop while desktop mode is on: re-apply the body classes and send the
    // new backdrop value down to the main process right away.
    if (typeof root.syncDesktopWallpaperBodyClasses === 'function' && typeof root.desktopWallpaperRuntimeState === 'object') {
      root.syncDesktopWallpaperBodyClasses(root.desktopWallpaperRuntimeState, root.fx.wallpaperMode === true, root.desktopWallpaperRuntimeState.interactive === true);
    }
    if (root.fx.wallpaperMode === true && typeof root.applyWallpaperModeState === 'function') root.applyWallpaperModeState(true);
  }
  if (key === 'wallpaperEngineGlassSampler') {
    var glassSamplerEnabled = root.fx.wallpaperEngineGlassSampler !== false;
    if (!glassSamplerEnabled) {
      if (typeof root.stopWallpaperEngineGlassCaptureStream === 'function') root.stopWallpaperEngineGlassCaptureStream(false);
      root.showToast(bindingsShelfImmersiveText('bind_we_glass_off'));
    } else {
      // 黄框是系统行为而不是缺陷，这里只告知不拦截，让玩家自己决定取舍。
      var glassBorderless = typeof wallpaperEngineBorderlessCaptureSupported !== 'function'
        || wallpaperEngineBorderlessCaptureSupported();
      root.showToast(glassBorderless
        ? bindingsShelfImmersiveText('bind_we_glass_on')
        : bindingsShelfImmersiveText('bind_glass_sampling_on'));
      if (typeof root.wallpaperEngineCaptureMode !== 'undefined' && root.wallpaperEngineCaptureMode === 'dwm-thumbnail' && typeof root.scheduleWallpaperEngineGlassSamplerCapture === 'function') {
        root.scheduleWallpaperEngineGlassSamplerCapture(String(root.wallpaperEngineNativeSessionId || ''), root.wallpaperEngineLayerToken, 0);
      }
    }
  }
  if (key === 'lyricCameraLock') root.showToast(root.fx.lyricCameraLock ? bindingsShelfImmersiveText('bind_lyrics_bound_cam') : bindingsShelfImmersiveText('bind_lyrics_free_float'));
  if (key === 'bloom') root.showToast(root.fx.bloom ? bindingsShelfImmersiveText('bind_bloom_on') : bindingsShelfImmersiveText('bind_bloom_off'));
  if (key === 'edge') root.showToast(root.fx.edge ? bindingsShelfImmersiveText('bind_outline_on') : bindingsShelfImmersiveText('bind_outline_off'));
  if (key === 'cinema') root.showToast(root.fx.cinema ? bindingsShelfImmersiveText('bind_cinema_on') : bindingsShelfImmersiveText('bind_cinema_off'));
  if (key === 'aiDepth') {
    if (root.fx.aiDepth) {
      root.aiDepthFailUntil = 0;
      root.queueAIDepthForCurrentCover(true);
    }
    root.showToast(root.fx.aiDepth ? bindingsShelfImmersiveText('bind_ai_depth_on') : bindingsShelfImmersiveText('bind_ai_depth_off'));
  }
}
// 用户用右下角圆钮**主动**关掉面板时置位：指针还停在圆钮上，不能让悬停逻辑立刻又把它打开。
// 指针离开圆钮/面板范围后自动解除（见 10-shell/02-peek-panels-upload.js 的 mousemove）。
// Set when the user closes the panel with the launcher itself; cleared once the pointer leaves.
let fxPanelClickClosed = false;
// 面板因悬停自动打开的时刻：刚打开那一下的点击应当算"打开"，不能立刻又关掉。
let fxPanelPeekOpenedAt = 0;

/** 圆钮主动关闭面板的抑制标记（classic 02-peek-panels-upload.js 经 window 访问器读写）。 */
export function getFxPanelClickClosed() { return fxPanelClickClosed; }
export function setFxPanelClickClosed(value) { fxPanelClickClosed = !!value; }
/** 面板因悬停自动打开的时刻（ms）。 */
export function getFxPanelPeekOpenedAt() { return fxPanelPeekOpenedAt; }
export function setFxPanelPeekOpenedAt(value) { fxPanelPeekOpenedAt = Number(value) || 0; }
export function closeFxPanelVisual(el, currentlyOpen) {
  el.classList.remove('show', 'peek');
  el.classList.toggle('closing', currentlyOpen);
  setTimeout(function () { el.classList.remove('closing'); }, 280);
  var fab = document.getElementById('fx-fab');
  if (fab) fab.classList.remove('active');
}

export function toggleFxPanel(force) {
  var el = document.getElementById('fx-panel');
  if (!el) return;
  if (!root.diyPlayerMode && force !== false) {
    root.showToast(bindingsShelfImmersiveText('toast_diy_tip', '开启 DIY 玩家模式后可打开视觉控制台'));
    return;
  }
  var currentlyOpen = el.classList.contains('show') || el.classList.contains('peek');
  if (root.peekTimers && root.peekTimers.fx) { clearTimeout(root.peekTimers.fx); root.peekTimers.fx = null; }
  root.fxPanelPinned = false;
  // force === false 显式关闭；不给参数时变成**真开关** —— 开着就关（圆钮再点一下就收起）。
  if (force === false || (force !== true && currentlyOpen)) {
    closeFxPanelVisual(el, currentlyOpen);
    // 注意：这里**不**置"用户主动关闭"标记。启动/切模式时代码会调 toggleFxPanel(false)，
    // 若一并置位，指针刚好落在圆钮上时悬停就再也打不开面板了。抑制只由点击路径负责。
    fxPanelClickClosed = false;
    return;
  }
  fxPanelClickClosed = false;
  el.classList.remove('show', 'closing');
  root.setPeek(el, true, 'fx');
}

// 圆钮点击 = 开关面板（以前只能靠"鼠标移开自动收起"）。
// 悬停本身就会把面板 peek 出来，所以刚打开 320ms 内的点击视作"打开"，避免一移上去点一下又关掉。
export function handleFxFabClick(event) {
  if (event) { event.preventDefault(); event.stopPropagation(); }
  var el = document.getElementById('fx-panel');
  var open = !!(el && (el.classList.contains('show') || el.classList.contains('peek')));
  if (open && Date.now() - (Number(fxPanelPeekOpenedAt) || 0) < 320) return;
  if (open) {
    toggleFxPanel(false);
    // 只有"人用手点"这条路径才抑制悬停自动重开；指针离开圆钮/面板后解除（见 02-peek-panels-upload.js）。
    fxPanelClickClosed = true;
  } else {
    toggleFxPanel(true);
  }
}
export function resetFx() {
  var savedCam = root.fx.cam;
  var savedGesturePlayerActions = root.fx.gesturePlayerActions;
  var savedGestureHandOverlay = root.fx.gestureHandOverlay;
  var savedGestureSensitivity = root.fx.gestureSensitivity;
  var savedShelf = root.fx.shelf;
  var savedShelfCameraMode = normalizeShelfCameraMode(root.fx.shelfCameraMode || fxDefaults.shelfCameraMode);
  var savedShelfPresence = normalizeShelfPresence(root.fx.shelfPresence || fxDefaults.shelfPresence);
  setFx(Object.assign({}, fxDefaults, {
    cam: savedCam,
    gesturePlayerActions: savedGesturePlayerActions,
    gestureHandOverlay: savedGestureHandOverlay,
    gestureSensitivity: savedGestureSensitivity,
    shelf: savedShelf,
    shelfCameraMode: savedShelfCameraMode,
    shelfPresence: savedShelfPresence,
    shelfAngleY: shelfDefaultAngleForCameraMode(savedShelfCameraMode),
    shelfAngleYManual: false
  }));
  emitFxChanged('*');
  root.applyCoverParticleResolution(root.fx.coverResolution, { reload: true });
  root.updateFxInputs();
  // updateFxInputs() 只把数值写回滑块，**不触发任何 apply**。凡是"读 fx 再写 CSS 变量"的
  // 视觉项，重置后必须在这里显式补一次，否则界面数字变了、画面不变（用户报：重置后圆角
  // 数值回到 20 但窗口还是旧圆角，得再拖一下滑块才生效）。
  // updateFxInputs only rewrites slider values; every CSS-variable-driven effect must be
  // re-applied explicitly or the panel lies about the current look.
  if (typeof root.applyWindowCornerRadius === 'function') root.applyWindowCornerRadius();
  if (typeof root.applyControlGlassChromaticOffset === 'function') root.applyControlGlassChromaticOffset();
  if (typeof root.applyPlaylistPanelFxSettings === 'function') root.applyPlaylistPanelFxSettings();
  if (typeof root.updateCustomBackgroundControls === 'function') root.updateCustomBackgroundControls();
  root.syncFxUniforms();
  root.refreshStageLyricDisplayMode();
  root.applyDesktopLyricsState(true);
  root.pushDesktopLyricsState(true);
  root.applyWallpaperModeState(true);
  root.updateRenderPowerClasses();
  root.applyRendererPowerMode();
  root.setStageLyricPalette(root.stageLyrics.coverPalette || root.stageLyrics.palette);
  root.setPreset(root.fx.preset, { silent: true, preserveCamera: true, skipTransition: true });
  if (root.fx.floatLayer) root.createFloatLayer(); else root.destroyFloatLayer();
  if (root.shelfManager && root.shelfManager.rebuild) root.shelfManager.rebuild(true);
  if (root.shelfManager && root.shelfManager.refreshTheme) root.shelfManager.refreshTheme();
  root.saveLyricLayout({ user: true, reason: 'resetFx' });
  root.showToast(bindingsShelfImmersiveText('fx_reset_done', '已恢复默认参数'));
}

export function setShelfMode(m, opts) {
  opts = opts || {};
  m = /^(off|side|stage)$/.test(String(m || '')) ? m : fxDefaults.shelf;
  var prevShelf = root.fx.shelf;
  var prevPinned = root.fx.shelfPinnedOpen;
  var prevPresence = root.fx.shelfPresence;
  root.fx.shelf = m;
  if (m !== 'side' && root.shelfPinnedOpen) root.setShelfPinnedOpen(false, true, false);
  if (m !== 'side') {
    root.fx.shelfPinnedOpen = false;
    root.shelfVisibility = 0;
    root.updateShelfHoverCueFromPointer(null);
    root.shelfHoverCue.target = 0;
    root.shelfHoverCue.value = 0;
    root.shelfHoverCue.zoneActive = false;
    root.shelfHoverCue.enteredAt = 0;
    root.shelfHoverCue.guide = false;
    if (typeof root.setShelfHoverTabVisible === 'function') root.setShelfHoverTabVisible(false);
    if (root.shelfManager && root.shelfManager.clearSelected) root.shelfManager.clearSelected();
    if (root.shelfManager && root.shelfManager.hasOpenContent && root.shelfManager.hasOpenContent() && typeof root.safeShelfCloseContent === 'function') root.safeShelfCloseContent('shelf-mode-off');
  }
  if (m === 'off') root.fx.shelfPresence = 'auto';
  document.querySelectorAll('#shelf-seg button').forEach(function (b) { b.classList.toggle('active', b.dataset.shelf === m); });
  if (root.shelfManager) root.shelfManager.setMode(m);
  if (m === 'off' && root.shelfManager && root.shelfManager.prewarmOff) root.shelfManager.prewarmOff();
  // 切进舞台模式时给歌单架一小段宽限期：指针这会儿通常还停在设置面板上（不在底部热区），
  // 不给的话刚切过去歌单架立刻收起，看起来像"这个模式坏了"。
  // Entering stage grants a short grace period: the pointer is usually still up at the settings
  // panel, outside the bottom hot zone, so without it the shelf would vanish the moment it appeared.
  if (m === 'stage') root.stageShelfHoldUntil = performance.now() + 1200;
  // 舞台模式: 顶部搜索、底部控件让位
  var searchArea = document.getElementById('search-area');
  var bottomBar = document.getElementById('bottom-bar');
  if (searchArea) searchArea.classList.toggle('stage-mode', m === 'stage');
  if (bottomBar) bottomBar.classList.toggle('stage-mode', m === 'stage');
  if (opts.forceSave || prevShelf !== root.fx.shelf || prevPinned !== root.fx.shelfPinnedOpen || prevPresence !== root.fx.shelfPresence) {
    root.saveLyricLayout({ user: opts.user !== false, reason: 'shelfMode' });
  }
}

export function updateShelfControlUi() {
  root.fx.shelfCameraMode = normalizeShelfCameraMode(root.fx.shelfCameraMode || fxDefaults.shelfCameraMode);
  root.fx.shelfPresence = normalizeShelfPresence(root.fx.shelfPresence || fxDefaults.shelfPresence);
  document.querySelectorAll('#shelf-camera-seg [data-shelf-camera]').forEach(function (btn) {
    btn.classList.toggle('active', btn.getAttribute('data-shelf-camera') === root.fx.shelfCameraMode);
  });
  document.querySelectorAll('#shelf-presence-seg [data-shelf-presence]').forEach(function (btn) {
    btn.classList.toggle('active', btn.getAttribute('data-shelf-presence') === root.fx.shelfPresence);
  });
  var color = root.shelfAccentHex();
  var picker = document.getElementById('shelf-accent-picker');
  var value = document.getElementById('shelf-accent-value');
  if (picker) picker.value = color;
  if (value) value.textContent = color.toUpperCase();
}
export function refreshShelfVisuals(reason) {
  updateShelfControlUi();
  if (root.shelfManager && root.shelfManager.refreshTheme) root.shelfManager.refreshTheme();
  if (root.shelfManager && root.shelfManager.rebuild && reason === 'mode') root.shelfManager.rebuild(true);
}
export function setShelfCameraMode(mode) {
  root.fx.shelfCameraMode = normalizeShelfCameraMode(mode);
  root.applyShelfCameraDefaultAngle(true);
  root.setRange('fx-shelfangle', root.fx.shelfAngleY);
  updateShelfControlUi();
  if (root.fx.shelfCameraMode === 'static' && root.orbit && root.orbit.focus && /^shelf-/.test(String(root.orbit.focus.type || ''))) {
    root.setFocusZone(null, true);
  }
  root.saveLyricLayout({ user: true, reason: 'shelfCameraMode' });
  root.showToast(root.fx.shelfCameraMode === 'static' ? bindingsShelfImmersiveText('bind_shelf_static_cam') : bindingsShelfImmersiveText('bind_shelf_dynamic_cam'));
}
export function setShelfPresence(mode) {
  root.fx.shelfPresence = normalizeShelfPresence(mode);
  updateShelfControlUi();
  if (root.shelfManager && root.shelfManager.setMode) root.shelfManager.setMode(root.fx.shelf);
  if (root.fx.shelfPresence === 'auto') {
    if (root.shelfPinnedOpen) root.setShelfPinnedOpen(false, true, false);
    root.fx.shelfPinnedOpen = false;
    root.updateShelfHoverCueFromPointer(null);
    root.shelfHoverCue.target = 0;
    root.shelfHoverCue.value = 0;
    root.shelfHoverCue.zoneActive = false;
    root.shelfHoverCue.enteredAt = 0;
    root.shelfHoverCue.guide = false;
    root.shelfVisibility = 0;
    if (typeof root.setShelfHoverTabVisible === 'function') root.setShelfHoverTabVisible(false);
    if (root.shelfManager && root.shelfManager.clearSelected) root.shelfManager.clearSelected();
    if (root.shelfManager && root.shelfManager.hasOpenContent && root.shelfManager.hasOpenContent() && typeof root.safeShelfCloseContent === 'function') root.safeShelfCloseContent('shelf-presence-auto');
    if (typeof root.setFocusZone === 'function') root.setFocusZone(null, true);
  }
  updateShelfControlUi();
  root.saveLyricLayout({ user: true, reason: 'shelfPresence' });
  root.showToast(root.fx.shelfPresence === 'always' ? bindingsShelfImmersiveText('bind_shelf_always') : bindingsShelfImmersiveText('bind_shelf_autohide'));
}
export function setShelfAccentColor(color, silent) {
  root.fx.shelfAccentColor = normalizeHexColor(color || fxDefaults.shelfAccentColor, fxDefaults.shelfAccentColor);
  refreshShelfVisuals('color');
  root.saveLyricLayout({ user: true, reason: 'shelfAccentColor' });
  if (!silent) root.showToast(bindingsShelfImmersiveText('bind_shelf_color_prefix') + root.fx.shelfAccentColor.toUpperCase());
}
export function resetShelfAccentColor() {
  setShelfAccentColor(fxDefaults.shelfAccentColor || '#f4d28a');
}

export function syncControlsAutoHideButton() {
  var btn = document.getElementById('controls-hide-btn');
  if (btn) btn.classList.toggle('active', root.controlsAutoHide);
  if (!root.controlsAutoHide && root.controlsHideTimer) {
    clearTimeout(root.controlsHideTimer);
    root.controlsHideTimer = null;
  }
}

export function setParticleLyricsSilently(on) {
  root.fx.particleLyrics = !!on;
  if (root.fx.particleLyrics) {
    root.createLyricsParticles();
    if (typeof root.requestStageLyricWarmup === 'function') root.requestStageLyricWarmup('setParticleLyricsSilently', 150);
    if (typeof root.scheduleStageLyricPrewarm === 'function') root.scheduleStageLyricPrewarm('setParticleLyricsSilently', 48);
    if (typeof root.scheduleStageLyricFullTrackWarmup === 'function') root.scheduleStageLyricFullTrackWarmup('track-ready', 220);
  } else root.clearStageLyrics();
  root.lyricsVisible = root.fx.particleLyrics;
}

export function updateImmersiveButton() {
  var btn = document.getElementById('immersive-btn');
  if (!btn) return;
  btn.classList.toggle('active', root.immersiveMode);
  btn.setAttribute('aria-pressed', root.immersiveMode ? 'true' : 'false');
  btn.title = root.immersiveMode ? bindingsShelfImmersiveText('bind_exit_immersive_action') : bindingsShelfImmersiveText('bind_full_immersive');
  btn.setAttribute('aria-label', btn.title);
}

export function closeImmersiveInterference() {
  root.closeMiniQueue();
  toggleFxPanel(false);
  root.closeUploadTip(false);
  root.closeLoginModal();
  root.closeCollectModal();
  root.closeCoverCropModal();
  root.closeCustomLyricModal();
  root.closeTrackDetailModal();
  if (!root.localBeatAnalysis.active) root.closeLocalBeatModal();
  ['search-area', 'fx-panel', 'trial-banner', 'ai-depth-chip', 'beat-chip'].forEach(function (id) {
    var el = document.getElementById(id);
    if (el) el.classList.remove('peek', 'show', 'closing');
  });
  var fab = document.getElementById('fx-fab');
  if (fab) fab.classList.remove('active');
  document.body.classList.remove('login-guide-active');
  root.setFocusZone(null, true);
}

export function setImmersiveMode(on) {
  on = !!on;
  if (root.immersiveMode === on) return;

  if (on) {
    root.immersiveState = {
      shelfMode: root.fx.shelf,
      shelfPinnedOpen: root.shelfPinnedOpen,
      lyrics: root.fx.particleLyrics,
      controlsAutoHide: root.controlsAutoHide,
      bottomVisible: !!(document.getElementById('bottom-bar') && document.getElementById('bottom-bar').classList.contains('visible'))
    };
    root.immersiveMode = true;
    document.body.classList.add('immersive-mode');
    var bottomBarEnter = document.getElementById('bottom-bar');
    if (bottomBarEnter) bottomBarEnter.classList.add('visible');
    closeImmersiveInterference();
    if (!root.fx.particleLyrics) setParticleLyricsSilently(true);
    patchPreferences({ controlsAutoHide: true });
    syncControlsAutoHideButton();
    updateImmersiveButton();
    root.syncCursorAutoHideMode();
    root.revealBottomControls(720);
    setTimeout(function () {
      if (root.immersiveMode && !root.controlsHovering) root.setControlsHidden(true);
    }, 980);
    return;
  }

  root.immersiveMode = false;
  document.body.classList.remove('immersive-mode');
  root.closeMiniQueue();
  if (root.immersiveState.shelfMode) setShelfMode(root.immersiveState.shelfMode);
  if (root.immersiveState.shelfMode === 'side' && root.immersiveState.shelfPinnedOpen) root.setShelfPinnedOpen(true, true);
  else root.setShelfPinnedOpen(false, true);
  if (root.immersiveState.lyrics === false) setParticleLyricsSilently(false);
  patchPreferences({ controlsAutoHide: root.immersiveState.controlsAutoHide !== false });
  syncControlsAutoHideButton();
  updateImmersiveButton();
  root.syncCursorAutoHideMode();
  var bottomBarExit = document.getElementById('bottom-bar');
  if (root.immersiveState.bottomVisible) root.revealBottomControls(900);
  else if (bottomBarExit) bottomBarExit.classList.remove('visible', 'soft-hidden');
  root.showToast(bindingsShelfImmersiveText('bind_exit_immersive'));
}

export function toggleImmersiveMode() {
  setImmersiveMode(!root.immersiveMode);
}

export async function setCamMode(m) {
  if (m === 'head') m = 'gesture'; // v8: 头部追踪已下线, 兼容旧设置
  m = m === 'gesture' ? 'gesture' : 'off';
  root.fx.cam = m;
  if (m === 'off') {
    root.stopGestureControl();
    root.syncGestureCameraUi();
    root.saveLyricLayout({ user: true, reason: 'cam' });
    return true;
  }
  root.syncGestureCameraUi();
  root.saveLyricLayout({ user: true, reason: 'cam' });
  var started = await root.startGestureControl();
  root.syncGestureCameraUi();
  return started === true;
}
