// ESM 双轨的 legacy 兼容桥（方案 02 R-BRIDGE）。
//
// 已迁移到 ESM 的叶子模块（js/core、js/features）**不写 window**，但两边的旧入口仍按
// 全局名访问它们：
//   - classic 模块（js/modules/**）的顶层/运行时按裸名读 `MineradioI18n`、`sleepTimerState`、
//     `getDesktopWindowApi` 等；
//   - index.html 的 data-on-* 处理器与登录流程按全局函数名调用 `handleLoginEasterEggTap` 等。
// 本文件就是这层映射的唯一集中点，挂载名与迁移前顶层声明/`window.X =` 一一对应。
//
// 执行时机由 main.js 保证：
//   1. `installLegacyBridges()` 在 `loadLegacyScripts()` **之前**同步调用：`window.MineradioI18n`
//      必须最先就位（其它 classic 模块的文案访问器在加载期就读它）；
//   2. 需要「全部 classic 模块加载完」才能做的初始化（睡眠定时注入按钮、悬浮窗入口、
//      Halo 控件、彩蛋解锁状态）排进 `window.__mineradioBootHooks` —— boot-hooks.js 定义
//      `__mineradioDefer` 时沿用已有数组，runtime-lazy.js 在最后一个模块后统一 flush。
import { MineradioI18n } from '../core/i18n.js';
import * as coreUtil from '../core/util.js';
import * as fxStore from '../store/fx.js';
import * as fxSaveRead from '../features/fx/save-read.js';
import * as fxActions from '../features/fx/actions.js';
import * as fxBindings from '../features/fx/bindings.js';
import * as desktopOverlay from '../features/desktop-overlay/index.js';
import { exposeStoreState } from './bridge-state.js';
import * as sleepTimer from '../features/playback/sleep-timer.js';
import * as musicWidget from '../features/playback/music-widget-sync.js';
import * as providerFallback from '../features/playback/provider-fallback.js';
import * as halo from '../features/shell/halo-sync.js';
import * as easterEgg from '../features/account/easter-egg.js';
import * as loginModal from '../features/account/login-modal/index.js';
import * as lyrics from '../features/lyrics/index.js';
import * as preferencesPersistence from '../features/shell/preferences-persistence.js';
import * as preferencesPanel from '../features/shell/preferences-panel.js';

function queueBootHook(fn) {
  if (typeof window === 'undefined' || typeof fn !== 'function') return;
  window.__mineradioBootHooks = window.__mineradioBootHooks || [];
  window.__mineradioBootHooks.push(fn);
}

export function installLegacyBridges() {
  if (typeof window === 'undefined') return;
  if (window.__MINERADIO_BRIDGES_INSTALLED__) return;
  window.__MINERADIO_BRIDGES_INSTALLED__ = true;

  // ── store 状态访问器：必须最先挂（classic 模块求值前，裸名 audio / playing / fx 等要可解析）──
  exposeStoreState(window);

  // ── core/util.js 纯工具（原 00a-shared-utils.js 前 10 个函数）：classic 仍按裸名调用 ──
  window.clamp01 = coreUtil.clamp01;
  window.rgbToHsl = coreUtil.rgbToHsl;
  window.hslToRgb = coreUtil.hslToRgb;
  window.rgbCss = coreUtil.rgbCss;
  window.clampRange = coreUtil.clampRange;
  window.normalizeCoverResolution = coreUtil.normalizeCoverResolution;
  window.layoutNumber = coreUtil.layoutNumber;
  window.layoutInteger = coreUtil.layoutInteger;
  window.coverParticleGridForResolution = coreUtil.coverParticleGridForResolution;
  window.normalizeHexColor = coreUtil.normalizeHexColor;

  // ── fx 域（store/fx.js + features/fx/save-read.js；原 04-fx-defaults.js 与 05a-fx-save-read.js）──
  // window.fx 的整对象访问器已由 exposeStoreState 挂上；初始为 null，classic 06 求值时
  // 由 initStoreFx() 按「FX_DEFAULTS + 存档归一化结果」装配（与迁移前 var fx 的位置同序）。
  window.fxDefaults = fxStore.FX_DEFAULTS;
  window.MAX_VISUAL_PRESET_INDEX = fxStore.MAX_VISUAL_PRESET_INDEX;
  window.VISUAL_PRESET_SCHEMA = fxStore.VISUAL_PRESET_SCHEMA;
  window.emitFxChanged = fxStore.emitFxChanged;
  window.initStoreFx = fxSaveRead.initStoreFx;
  window.normalizeWallpaperFps = fxSaveRead.normalizeWallpaperFps;
  window.wallpaperEngineBorderlessCaptureSupported = fxSaveRead.wallpaperEngineBorderlessCaptureSupported;
  window.normalizeForegroundFpsMode = fxSaveRead.normalizeForegroundFpsMode;
  window.foregroundFixedFpsForMode = fxSaveRead.foregroundFixedFpsForMode;
  window.normalizePerformanceBackgroundMode = fxSaveRead.normalizePerformanceBackgroundMode;
  window.normalizePerformanceQuality = fxSaveRead.normalizePerformanceQuality;
  window.normalizeLyricTextureClarity = fxSaveRead.normalizeLyricTextureClarity;
  window.coverParticleCountLabel = fxSaveRead.coverParticleCountLabel;
  window.coverTextureSizeForResolution = fxSaveRead.coverTextureSizeForResolution;
  window.plainCurrentFxAutosavePayload = fxSaveRead.plainCurrentFxAutosavePayload;
  window.currentFxAutosaveHasUserVisualState = fxSaveRead.currentFxAutosaveHasUserVisualState;
  window.readCurrentFxAutosaveStorageRaw = fxSaveRead.readCurrentFxAutosaveStorageRaw;
  window.readCurrentFxAutosaveRaw = fxSaveRead.readCurrentFxAutosaveRaw;
  window.normalizeSavedLyricDisplayMode = fxSaveRead.normalizeSavedLyricDisplayMode;
  window.normalizeSavedLyricTranslationMode = fxSaveRead.normalizeSavedLyricTranslationMode;
  window.normalizeSavedLyricMotionStyle = fxSaveRead.normalizeSavedLyricMotionStyle;
  window.normalizeSavedLyricStyle = fxSaveRead.normalizeSavedLyricStyle;
  window.normalizeDesktopLyricsFps = fxSaveRead.normalizeDesktopLyricsFps;
  window.normalizeShelfCameraMode = fxSaveRead.normalizeShelfCameraMode;
  window.shelfDefaultAngleForCameraMode = fxSaveRead.shelfDefaultAngleForCameraMode;
  window.normalizeShelfPresence = fxSaveRead.normalizeShelfPresence;
  window.customLyricFontRecordForKey = fxSaveRead.customLyricFontRecordForKey;
  window.normalizeLyricFontKey = fxSaveRead.normalizeLyricFontKey;
  window.normalizeCustomBackgroundImage = fxSaveRead.normalizeCustomBackgroundImage;
  window.normalizeCustomBackgroundMedia = fxSaveRead.normalizeCustomBackgroundMedia;

  // ── fx 面板绑定层 + 动作层（原 07-fx/07-bindings-shelf-immersive.js；期 4 / Phase 3 第 1 项）──
  // 函数按原名挂回（classic 模块与 index.html 的 data-on-* 按裸名调用）。
  // 面板悬停簿记 fxPanelClickClosed / fxPanelPeekOpenedAt 仍是 10-shell/02-peek-panels-upload.js
  // 按裸名读写共享状态，挂成访问器转发到 features/fx/actions.js（与 store 状态同款语义）。
  window.bindingsShelfImmersiveText = fxActions.bindingsShelfImmersiveText;
  window.bindFxPanel = fxBindings.bindFxPanel;
  window.toggleWallpaperModeFromUi = fxActions.toggleWallpaperModeFromUi;
  window.toggleFx = fxActions.toggleFx;
  window.closeFxPanelVisual = fxActions.closeFxPanelVisual;
  window.toggleFxPanel = fxActions.toggleFxPanel;
  window.handleFxFabClick = fxActions.handleFxFabClick;
  window.resetFx = fxActions.resetFx;
  window.setShelfMode = fxActions.setShelfMode;
  window.updateShelfControlUi = fxActions.updateShelfControlUi;
  window.refreshShelfVisuals = fxActions.refreshShelfVisuals;
  window.setShelfCameraMode = fxActions.setShelfCameraMode;
  window.setShelfPresence = fxActions.setShelfPresence;
  window.setShelfAccentColor = fxActions.setShelfAccentColor;
  window.resetShelfAccentColor = fxActions.resetShelfAccentColor;
  window.syncControlsAutoHideButton = fxActions.syncControlsAutoHideButton;
  window.setParticleLyricsSilently = fxActions.setParticleLyricsSilently;
  window.updateImmersiveButton = fxActions.updateImmersiveButton;
  window.closeImmersiveInterference = fxActions.closeImmersiveInterference;
  window.setImmersiveMode = fxActions.setImmersiveMode;
  window.toggleImmersiveMode = fxActions.toggleImmersiveMode;
  window.setCamMode = fxActions.setCamMode;
  Object.defineProperty(window, 'fxPanelClickClosed', {
    configurable: true,
    enumerable: true,
    get: fxActions.getFxPanelClickClosed,
    set: fxActions.setFxPanelClickClosed,
  });
  Object.defineProperty(window, 'fxPanelPeekOpenedAt', {
    configurable: true,
    enumerable: true,
    get: fxActions.getFxPanelPeekOpenedAt,
    set: fxActions.setFxPanelPeekOpenedAt,
  });

  // ── 桌面 / 悬浮窗控制（原 10-shell/04-desktop-overlay-fullscreen.js；期 6 / Phase 3 第 3 项）──
  // 函数按原名挂回：classic 模块（03-beat、05-playback、06-lyrics、07-fx、10-shell、11-main-loop）
  // 与 index.html 的 data-on-click 都按裸名调用；跨目录的 ESM 模块（features/wallpaper、fx）按
  // root.X 读。启动入口 initDesktopOverlay() 由 10-shell/05-startup-bindings.js 顶层调用，
  // 位置与原文件（它前一个模块）一致；三个共享状态挂访问器转发到 state.js 的 S。
  window.getDesktopWindowApi = desktopOverlay.getDesktopWindowApi;
  window.currentDesktopSongMeta = desktopOverlay.currentDesktopSongMeta;
  window.currentDesktopLyricSnapshot = desktopOverlay.currentDesktopLyricSnapshot;
  window.notifyDesktopLyricsBeatMapReady = desktopOverlay.notifyDesktopLyricsBeatMapReady;
  window.pushDesktopLyricsState = desktopOverlay.pushDesktopLyricsState;
  window.applyDesktopLyricsState = desktopOverlay.applyDesktopLyricsState;
  window.pushWallpaperState = desktopOverlay.pushWallpaperState;
  window.applyWallpaperModeState = desktopOverlay.applyWallpaperModeState;
  window.desktopBackdropUsesDesktopWallpaper = desktopOverlay.desktopBackdropUsesDesktopWallpaper;
  window.syncDesktopWallpaperBodyClasses = desktopOverlay.syncDesktopWallpaperBodyClasses;
  window.desktopWallpaperErrorLabel = desktopOverlay.desktopWallpaperErrorLabel;
  window.toggleFullscreen = desktopOverlay.toggleFullscreen;
  window.scheduleDesktopWindowCornerClipRefresh = desktopOverlay.scheduleDesktopWindowCornerClipRefresh;
  window.syncDesktopOverlayState = desktopOverlay.syncDesktopOverlayState;
  window.initDesktopOverlay = desktopOverlay.initDesktopOverlay;
  for (const key of ['desktopWallpaperRuntimeState', 'desktopFullscreenActive', 'desktopWindowState']) {
    Object.defineProperty(window, key, {
      configurable: true,
      enumerable: true,
      get() { return desktopOverlay.desktopOverlayState[key]; },
      set(value) { desktopOverlay.desktopOverlayState[key] = value; },
    });
  }

  // ── i18n（i18n 对象挂载与初始化也从模块底部挪到这里；classic 的文案访问器加载期就读它）──
  window.MineradioI18n = MineradioI18n;
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', function () { MineradioI18n.init(); }, { once: true });
  } else {
    MineradioI18n.init();
  }

  // ── 睡眠定时：window.MineradioSleepTimer + 存档扩展按裸名读的顶层函数/状态 ──
  window.MineradioSleepTimer = sleepTimer.MineradioSleepTimer;
  window.sleepTimerState = sleepTimer.sleepTimerState;
  window.sleepTimerRestoreState = sleepTimer.sleepTimerRestoreState;
  window.sleepTimerRestoreFromStore = sleepTimer.sleepTimerRestoreFromStore;
  window.sleepTimerStartTimers = sleepTimer.sleepTimerStartTimers;
  window.sleepTimerStopTimers = sleepTimer.sleepTimerStopTimers;
  window.sleepTimerSavePersisted = sleepTimer.sleepTimerSavePersisted;
  window.sleepTimerLoadPersisted = sleepTimer.sleepTimerLoadPersisted;
  window.sleepTimerClearPersisted = sleepTimer.sleepTimerClearPersisted;
  window.sleepTimerUpdateUi = sleepTimer.sleepTimerUpdateUi;
  window.sleepTimerUpdateCountdown = sleepTimer.sleepTimerUpdateCountdown;
  window.sleepTimerStart = sleepTimer.sleepTimerStart;
  window.sleepTimerCancel = sleepTimer.sleepTimerCancel;
  MineradioI18n.onLanguageChange(function () { sleepTimer.relabelSleepTimerUi(); });
  queueBootHook(function () {
    try { sleepTimer.initSleepTimerUi(); } catch (error) { console.error('[SleepTimer] init failed:', error && (error.message || error)); }
  });

  // ── 桌面悬浮窗同步 ────────────────────────────────────────────────────────
  window.MineradioMusicWidget = musicWidget.MineradioMusicWidget;
  queueBootHook(function () { musicWidget.initMusicWidgetSync(); });

  // ── 花再 Halo PixelBar：window.haloSync 由各播放/歌词模块按语义方法调用 ──────
  window.haloSync = halo.haloApi;
  MineradioI18n.onLanguageChange(function () { halo.relabelHaloSection(); });
  queueBootHook(halo.startHaloSync);

  // ── 登录彩蛋：index.html 的 data-on-click 与登录流程按全局函数名调用 ─────────
  window.handleLoginEasterEggTap = easterEgg.handleLoginEasterEggTap;
  window.dismissLoginEasterEggCinematic = easterEgg.dismissLoginEasterEggCinematic;
  window.loginEasterEggAllowsStartupGuide = easterEgg.loginEasterEggAllowsStartupGuide;
  window.loginEasterEggEyeMarkup = easterEgg.loginEasterEggEyeMarkup;
  window.loginEasterEggState = easterEgg.loginEasterEggState;
  window.resetLoginEasterEggUiForReplay = easterEgg.resetLoginEasterEggUiForReplay;
  window.setLoginEasterEggMode = easterEgg.setLoginEasterEggMode;
  window.submitLoginEasterEggWish = easterEgg.submitLoginEasterEggWish;
  window.prepareLoginEasterEggGate = easterEgg.prepareLoginEasterEggGate;
  window.requestLoginEasterEggReplayReset = easterEgg.requestLoginEasterEggReplayReset;
  easterEgg.mountLoginEasterEgg(MineradioI18n);
  queueBootHook(easterEgg.initLoginEasterEggGate);

  // ── 登录弹窗（原 08-account/03-login-modal-flows.js；Phase 3 第 4 项）────────────
  // 拆成 features/account/login-modal/*（state / workflow-graph / node-graph / modal /
  // apple-music / spotify / qr / providers / provider-ui）。挂回的是 03 原本的顶层函数里
  // 被 index.html 的 data-on-*、classic 模块（05-playback、06-lyrics、08-account、10-shell）、
  // features/fx/actions.js 与 features/account/easter-egg.js 按裸名调用的那 25 个入口。
  // 原 03 末尾的两个加载期 IIFE（Spotify 授权地址桥接、语言切换重绘弹窗）走 boot hook
  // 初始化，时机与迁移前一致（classic 模块求值完后）。
  window.showLoginModal = loginModal.showLoginModal;
  window.closeLoginModal = loginModal.closeLoginModal;
  window.resumeLoginModalAfterGate = loginModal.resumeLoginModalAfterGate;
  window.confirmCookieExportPrompt = loginModal.confirmCookieExportPrompt;
  window.dismissCookieExportPrompt = loginModal.dismissCookieExportPrompt;
  window.selectLoginProviderNode = loginModal.selectLoginProviderNode;
  window.selectLoginMode = loginModal.selectLoginMode;
  window.startSelectedLoginConnection = loginModal.startSelectedLoginConnection;
  window.updateLoginNodeGraphUi = loginModal.updateLoginNodeGraphUi;
  window.updateLoginProviderUi = loginModal.updateLoginProviderUi;
  window.scheduleLoginWorkflowEdges = loginModal.scheduleLoginWorkflowEdges;
  window.refreshAppleMusicLoginStatus = loginModal.refreshAppleMusicLoginStatus;
  window.recheckAppleMusicSetup = loginModal.recheckAppleMusicSetup;
  window.openAppleMusicLogin = loginModal.openAppleMusicLogin;
  window.openProviderWebLogin = loginModal.openProviderWebLogin;
  window.submitQQCookieLogin = loginModal.submitQQCookieLogin;
  window.toggleQQCookiePanel = loginModal.toggleQQCookiePanel;
  window.openSpotifyWebLogin = loginModal.openSpotifyWebLogin;
  window.openSpotifyDeveloperDashboard = loginModal.openSpotifyDeveloperDashboard;
  window.copySpotifyRedirectUri = loginModal.copySpotifyRedirectUri;
  window.copySpotifySetupAuthUrl = loginModal.copySpotifySetupAuthUrl;
  window.saveSpotifySetupClientId = loginModal.saveSpotifySetupClientId;
  window.verifySpotifySetupCallback = loginModal.verifySpotifySetupCallback;
  window.runSpotifySetupDiagnostics = loginModal.runSpotifySetupDiagnostics;
  window.reopenSpotifySetupAuth = loginModal.reopenSpotifySetupAuth;
  queueBootHook(loginModal.initLoginModal);

  // ── 偏好持久化 + 界面模式（原 00-state/02-preferences-ui-modes.js；期 3c）──────────
  // 偏好值本身由 exposeStoreState 的 preferences 域挂成访问器；这里挂的是读写函数与
  // 界面同步入口（classic 模块与 index.html 的 data-on-* 按裸名调用）。
  // hydratePreferencesFromStorage 由 classic 泵文件 02-preferences-hydrate.js 调用
  // （位置在 00d 镜像回填之后、00-core 常量之后），不在 bridge 里直接水合。
  window.hydratePreferencesFromStorage = preferencesPersistence.hydratePreferencesFromStorage;
  window.readSavedVolume = preferencesPersistence.readSavedVolume;
  window.normalizeAudioFadeMs = preferencesPersistence.normalizeAudioFadeMs;
  window.readAudioFadePreference = preferencesPersistence.readAudioFadePreference;
  window.saveAudioFadePreference = preferencesPersistence.saveAudioFadePreference;
  window.readDiyModePreference = preferencesPersistence.readDiyModePreference;
  window.saveDiyModePreference = preferencesPersistence.saveDiyModePreference;
  window.readBooleanPreference = preferencesPersistence.readBooleanPreference;
  window.saveBooleanPreference = preferencesPersistence.saveBooleanPreference;
  window.normalizePlaylistPanelTab = preferencesPersistence.normalizePlaylistPanelTab;
  window.readPlaylistPanelTabPreference = preferencesPersistence.readPlaylistPanelTabPreference;
  window.savePlaylistPanelTabPreference = preferencesPersistence.savePlaylistPanelTabPreference;
  window.normalizeCloseBehavior = preferencesPersistence.normalizeCloseBehavior;
  window.readCloseBehaviorPreference = preferencesPersistence.readCloseBehaviorPreference;
  window.saveCloseBehaviorPreference = preferencesPersistence.saveCloseBehaviorPreference;
  window.normalizeStartupResumeMode = preferencesPersistence.normalizeStartupResumeMode;
  window.readStartupResumeModePreference = preferencesPersistence.readStartupResumeModePreference;
  window.saveStartupResumeModePreference = preferencesPersistence.saveStartupResumeModePreference;

  window.preferencesUiModesText = preferencesPanel.preferencesUiModesText;
  window.syncCloseBehaviorUi = preferencesPanel.syncCloseBehaviorUi;
  window.setCloseBehaviorPreference = preferencesPanel.setCloseBehaviorPreference;
  window.bindCloseBehaviorControls = preferencesPanel.bindCloseBehaviorControls;
  window.initializeDesktopCloseBehavior = preferencesPanel.initializeDesktopCloseBehavior;
  window.startupResumeSecondsFromSnapshot = preferencesPanel.startupResumeSecondsFromSnapshot;
  window.applyStartupResumeModeToRestoredSnapshot = preferencesPanel.applyStartupResumeModeToRestoredSnapshot;
  window.syncStartupResumeModeUi = preferencesPanel.syncStartupResumeModeUi;
  window.setStartupResumeModePreference = preferencesPanel.setStartupResumeModePreference;
  window.bindStartupResumeModeControls = preferencesPanel.bindStartupResumeModeControls;
  window.applyStartupAutoplayUi = preferencesPanel.applyStartupAutoplayUi;
  window.toggleStartupAutoplay = preferencesPanel.toggleStartupAutoplay;
  window.toggleStartupFastSkip = preferencesPanel.toggleStartupFastSkip;
  window.spotifyRemotePrefsSnapshot = preferencesPanel.spotifyRemotePrefsSnapshot;
  window.applySpotifyRemotePrefsUi = preferencesPanel.applySpotifyRemotePrefsUi;
  window.toggleSpotifySwitchSource = preferencesPanel.toggleSpotifySwitchSource;
  window.toggleSpotifyRemoteLaunch = preferencesPanel.toggleSpotifyRemoteLaunch;
  window.applyPreferredSourceUi = preferencesPanel.applyPreferredSourceUi;
  window.setPreferredSourceProvider = preferencesPanel.setPreferredSourceProvider;
  window.applyUserCapsuleAutoHideState = preferencesPanel.applyUserCapsuleAutoHideState;
  window.toggleUserCapsuleAutoHide = preferencesPanel.toggleUserCapsuleAutoHide;
  window.updateUserCapsuleAutoHideFromPointer = preferencesPanel.updateUserCapsuleAutoHideFromPointer;
  window.applyFxFabAutoHideState = preferencesPanel.applyFxFabAutoHideState;
  window.toggleFxFabAutoHide = preferencesPanel.toggleFxFabAutoHide;
  window.updateFxFabAutoHideFromPointer = preferencesPanel.updateFxFabAutoHideFromPointer;
  window.FULLSCREEN_TOOL_SELECTORS = preferencesPanel.FULLSCREEN_TOOL_SELECTORS;
  window.visibleFullscreenToolsAccountRects = preferencesPanel.visibleFullscreenToolsAccountRects;
  window.fullscreenToolsAccountBounds = preferencesPanel.fullscreenToolsAccountBounds;
  window.isFullscreenNow = preferencesPanel.isFullscreenNow;
  window.desktopSoftwarePointerIgnored = preferencesPanel.desktopSoftwarePointerIgnored;
  window.syncFullscreenToolsRow = preferencesPanel.syncFullscreenToolsRow;
  window.layoutFullscreenToolsZone = preferencesPanel.layoutFullscreenToolsZone;
  window.scheduleFullscreenToolsLayout = preferencesPanel.scheduleFullscreenToolsLayout;
  window.setupFullscreenToolsLayoutTracking = preferencesPanel.setupFullscreenToolsLayoutTracking;
  window.shouldSuppressFullscreenToolsPeek = preferencesPanel.shouldSuppressFullscreenToolsPeek;
  window.updateFullscreenToolsPeekFromPointer = preferencesPanel.updateFullscreenToolsPeekFromPointer;
  window.syncDiyModeButton = preferencesPanel.syncDiyModeButton;
  window.applyDiyMode = preferencesPanel.applyDiyMode;
  window.toggleDiyMode = preferencesPanel.toggleDiyMode;
  // 下拉项文案由 JS 写、data-i18n 重扫够不到：切语言后重建选项（原 02 模块顶层的监听）。
  MineradioI18n.onLanguageChange(function () { preferencesPanel.applyPreferredSourceUi(); });

  // ── 歌词渲染（原 02-visual/12-lyrics-row-layers.js、14-stage-lyrics-rendering.js、
  // 18-folia-sonnet-lyrics.js；Phase 3 第 5 项）────────────────────────────────
  // 拆成 features/lyrics/{state,row-layers,stage-prewarm,stage-track,stage-renderer,sonnet}.js。
  // 挂回 12/14 原本被 classic 模块（02-visual/03/07/08/11/13、00-state/08、05-playback、
  // 06-lyrics、07-fx、11-main-loop）按裸名调用的 35 个函数；外部读写的两个顶层状态
  // （07-lyrics-palette-text-utils 读 stageLyricPrewarm、08-desktop-render-power 读写
  // stageLyricTrackCache）挂成访问器转发到 S。
  window.beginLyricRowLayerGroupBuild = lyrics.beginLyricRowLayerGroupBuild;
  window.clearStageLyrics = lyrics.clearStageLyrics;
  window.clearStaleStageLyricWarmup = lyrics.clearStaleStageLyricWarmup;
  window.disposeLyricQualityOwner = lyrics.disposeLyricQualityOwner;
  window.ensureStageLyricPersistentTrackRows = lyrics.ensureStageLyricPersistentTrackRows;
  window.finishLyricRowLayerGroupBuild = lyrics.finishLyricRowLayerGroupBuild;
  window.getLyricLineProgress = lyrics.getLyricLineProgress;
  window.invalidateLyricQualityTextures = lyrics.invalidateLyricQualityTextures;
  window.invalidateStageLyricPayloadForNewLyrics = lyrics.invalidateStageLyricPayloadForNewLyrics;
  window.lyricLineTranslationTextAt = lyrics.lyricLineTranslationTextAt;
  window.lyricQualityNowMs = lyrics.lyricQualityNowMs;
  window.makeLyricRowLayerGroup = lyrics.makeLyricRowLayerGroup;
  window.markStageLyricsPlaybackResume = lyrics.markStageLyricsPlaybackResume;
  window.pruneLyricQualityQueue = lyrics.pruneLyricQualityQueue;
  window.refreshCurrentLyricStyle = lyrics.refreshCurrentLyricStyle;
  window.releaseLyricRowQuality = lyrics.releaseLyricRowQuality;
  window.requestStageLyricRestoreWarmup = lyrics.requestStageLyricRestoreWarmup;
  window.requestStageLyricWarmup = lyrics.requestStageLyricWarmup;
  window.scheduleStageLyricFullTrackWarmup = lyrics.scheduleStageLyricFullTrackWarmup;
  window.scheduleStageLyricPrewarm = lyrics.scheduleStageLyricPrewarm;
  window.scheduleStageLyricPrewarmForIndex = lyrics.scheduleStageLyricPrewarmForIndex;
  window.scheduleStageLyricRestorePrewarm = lyrics.scheduleStageLyricRestorePrewarm;
  window.scheduleStageLyricSingleLineBootstrapPrewarm = lyrics.scheduleStageLyricSingleLineBootstrapPrewarm;
  window.setLyricTextureMaterialOpacity = lyrics.setLyricTextureMaterialOpacity;
  window.stageLyricCanPreserveSameRender = lyrics.stageLyricCanPreserveSameRender;
  window.stageLyricIndexForSeconds = lyrics.stageLyricIndexForSeconds;
  window.stageLyricMultiLineWarmupLoad = lyrics.stageLyricMultiLineWarmupLoad;
  window.stageLyricPersistentTargetRowsReady = lyrics.stageLyricPersistentTargetRowsReady;
  window.stageLyricProgressSeekVisualReady = lyrics.stageLyricProgressSeekVisualReady;
  window.stageLyricRenderSignatureForCurrentState = lyrics.stageLyricRenderSignatureForCurrentState;
  window.stageLyricRestoreWarmupSeconds = lyrics.stageLyricRestoreWarmupSeconds;
  window.stepLyricRowLayerGroupBuild = lyrics.stepLyricRowLayerGroupBuild;
  window.tickLyricsParticles = lyrics.tickLyricsParticles;
  window.trimStageLyricPersistentTrackRows = lyrics.trimStageLyricPersistentTrackRows;
  window.updateStageLyrics3D = lyrics.updateStageLyrics3D;
  for (const key of ['stageLyricPrewarm', 'stageLyricTrackCache']) {
    Object.defineProperty(window, key, {
      configurable: true,
      enumerable: true,
      get() { return lyrics.lyricState[key]; },
      set(value) { lyrics.lyricState[key] = value; },
    });
  }
  // 调试 / QA 钩子：原模块直接写 window.__mineradioLyric*Stats 与 window.__sonnetLastError，
  // 现在落到 S 的字段上，这里挂只读 getter（读到的对象引用与迁移前一致）。
  for (const pair of [
    ['lyricQualityStats', '__mineradioLyricQualityStats'],
    ['lyricUploadBudgetStats', '__mineradioLyricUploadBudgetStats'],
    ['lyricBuildStats', '__mineradioLyricBuildStats'],
    ['lyricResidentStats', '__mineradioLyricResidentStats'],
    ['sonnetLastError', '__sonnetLastError'],
  ]) {
    Object.defineProperty(window, pair[1], {
      configurable: true,
      enumerable: true,
      get: function () { return lyrics.lyricState[pair[0]]; },
    });
  }
  // 商籁样式的 QA 钩子（原 window.__mineradioSonnetTick / State / Pure）：
  // Tick / State 常驻（隐藏窗口节流 rAF 时测试可同步推一帧），Pure 只在测试开关下挂出。
  window.__mineradioSonnetTick = lyrics.sonnetTick;
  window.__mineradioSonnetState = lyrics.sonnetState;
  if (window.__MINERADIO_TEST__) window.__mineradioSonnetPure = lyrics.sonnetPure;
  // 商籁的 rAF 循环 / resize 监听 / 词典就绪回调：原在 18 脚本求值时立即注册，
  // 这里等 classic 模块全部加载完（cjkWordSegmenter 就绪）再启动。
  queueBootHook(lyrics.initSonnetLyrics);

  // ── 平台回退 / 默认源优化 / 播放不可用提示（原 05-playback/11-provider-fallback.js；
  // 方案 02 Phase 3 第 6 项）─────────────────────────────────────────────────
  // 单文件 ESM features/playback/provider-fallback.js 的 28 个入口函数按原名挂回；
  // 3 个与 classic 共享的状态挂成访问器转发到 pfState（13-playback-start-audio.js 读写
  // firstPlayDone 并读 sourceFallbackBudgetTimeoutResult，14-player-controls.js 读
  // activeSourceFallbackRecovery）。
  window.playbackRestrictionNotice = providerFallback.playbackRestrictionNotice;
  window.qishuiVipClientHintText = providerFallback.qishuiVipClientHintText;
  window.bindQishuiSignatureAuthorizeButton = providerFallback.bindQishuiSignatureAuthorizeButton;
  window.retryQQPlaybackWithCompatibleQuality = providerFallback.retryQQPlaybackWithCompatibleQuality;
  window.closeSourceFallbackNotice = providerFallback.closeSourceFallbackNotice;
  window.showSourceFallbackNotice = providerFallback.showSourceFallbackNotice;
  window.artistNameParts = providerFallback.artistNameParts;
  window.isSameTitleArtist = providerFallback.isSameTitleArtist;
  window.sourceFallbackRecoveryContentKey = providerFallback.sourceFallbackRecoveryContentKey;
  window.sourceFallbackRecoveryFromOptions = providerFallback.sourceFallbackRecoveryFromOptions;
  window.sourceFallbackRecoveryIdentityActive = providerFallback.sourceFallbackRecoveryIdentityActive;
  window.sourceFallbackRecoveryCanContinue = providerFallback.sourceFallbackRecoveryCanContinue;
  window.completeSourceFallbackRecovery = providerFallback.completeSourceFallbackRecovery;
  window.beginSourceFallbackPlaybackInvocation = providerFallback.beginSourceFallbackPlaybackInvocation;
  window.ensureSourceFallbackRecovery = providerFallback.ensureSourceFallbackRecovery;
  window.sourceFallbackRecoveryFailureOptions = providerFallback.sourceFallbackRecoveryFailureOptions;
  window.settleExpiredSourceFallbackPlayback = providerFallback.settleExpiredSourceFallbackPlayback;
  window.awaitSourceFallbackBudget = providerFallback.awaitSourceFallbackBudget;
  window.preferredSourceLookupOrder = providerFallback.preferredSourceLookupOrder;
  window.resolvePreferredSourceSong = providerFallback.resolvePreferredSourceSong;
  window.searchAlternatePlatformSong = providerFallback.searchAlternatePlatformSong;
  window.settleSourceFallbackTerminal = providerFallback.settleSourceFallbackTerminal;
  window.markQueueItemPlaybackFailed = providerFallback.markQueueItemPlaybackFailed;
  window.nextUnblockedQueueIndex = providerFallback.nextUnblockedQueueIndex;
  window.isQueueItemRecentlyPlaybackFailed = providerFallback.isQueueItemRecentlyPlaybackFailed;
  window.skipFailedQueueItem = providerFallback.skipFailedQueueItem;
  window.tryAutoPlaybackFallback = providerFallback.tryAutoPlaybackFallback;
  window.handlePlaybackUnavailable = providerFallback.handlePlaybackUnavailable;
  for (const key of ['firstPlayDone', 'activeSourceFallbackRecovery']) {
    Object.defineProperty(window, key, {
      configurable: true,
      enumerable: true,
      get() { return providerFallback.pfState[key]; },
      set(value) { providerFallback.pfState[key] = value; },
    });
  }
  Object.defineProperty(window, 'sourceFallbackBudgetTimeoutResult', {
    configurable: true,
    enumerable: true,
    get() { return providerFallback.pfState.sourceFallbackBudgetTimeoutResult; },
  });
}
