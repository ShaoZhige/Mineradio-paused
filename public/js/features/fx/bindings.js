// Fx 面板 / 控件的 DOM 绑定层（期 4 / 方案 02 Phase 3 第 1 项：原 07-fx/07-bindings-shelf-immersive.js 的 bindFxPanel）。
//
// 把所有滑动条、取色器、三态分段与圆钮绑到 actions.js 的动作上。所有监听经同一个 AbortController
// 的 signal 绑定：bindFxPanel 可重复调用（先 abort 旧监听再重挂），监听数不会随初始化次数增长，
// 返回 { dispose } 供调用方主动解绑。
//
// 约定与其它 ESM 叶子模块一致：顶层只做定义、不碰 DOM、不写 window；classic 全局在调用时经 root 取。
import { FX_DEFAULTS as fxDefaults } from '../../store/fx.js';
import { clampRange, normalizeCoverResolution, normalizeHexColor } from '../../core/util.js';
import {
  coverParticleCountLabel,
  normalizeDesktopLyricsFps,
  normalizeWallpaperFps,
} from './save-read.js';
import {
  bindingsShelfImmersiveText,
  handleFxFabClick,
  setCamMode,
  setShelfAccentColor,
  setShelfCameraMode,
  setShelfMode,
  setShelfPresence,
} from './actions.js';

const root = typeof window !== 'undefined' ? window : globalThis;

let fxFabBindController = null;

// 用户用右下角圆钮**主动**关掉面板时置位：指针还停在圆钮上，不能让悬停逻辑立刻又把它打开。
// 指针离开圆钮/面板范围后自动解除（见 10-shell/02-peek-panels-upload.js 的 mousemove）。
// 与 bindFxPanel 同套 AbortController：重复调用先 abort 旧监听，不会叠加 click。
export function bindFxFabClickToggle() {
  if (fxFabBindController) fxFabBindController.abort();
  var fab = document.getElementById('fx-fab');
  if (!fab) return;
  fxFabBindController = new AbortController();
  fab.addEventListener('click', handleFxFabClick, { signal: fxFabBindController.signal });
}

let fxPanelBindController = null;

// 歌词显示行数滑杆防抖定时器（拖动时避免高频重建歌词舞台）—— 移植自二改版 2.1.3
let lyricCustomLineRefreshTimer = 0;

export function bindFxPanel(options) {
  var opts = options || {};
  if (fxPanelBindController) fxPanelBindController.abort();
  fxPanelBindController = new AbortController();
  var signal = fxPanelBindController.signal;
  if (opts.signal) {
    if (opts.signal.aborted) fxPanelBindController.abort();
    else opts.signal.addEventListener('abort', function () { fxPanelBindController.abort(); }, { once: true });
  }
  bindFxFabClickToggle();
  root.liftFxFloatingPopups();
  root.relabelFxPanelControls();
  root.organizeFxPanel();
  root.bindHotkeySettings();
  root.bindCloseBehaviorControls();
  root.bindStartupResumeModeControls();
  root.bindAudioOutputControls();
  if (typeof root.bindSystemMemoryControls === 'function') root.bindSystemMemoryControls();
  root.buildPresetGrid();
  root.renderUserFxArchives();
  root.buildLyricColorControls();
  var ids = [
    ['fx-intensity', 'intensity'], ['fx-depth', 'depth'], ['fx-coverres', 'coverResolution'], ['fx-cineshake', 'cinemaShake'], ['fx-lyricglow', 'lyricGlowStrength'], ['fx-lyricbgadapt', 'lyricBackgroundAdapt'],
    ['fx-sonicamp', 'sonicGroundAmplitude'], ['fx-sonicspeed', 'sonicGroundMotionSpeed'], ['fx-sonicdensity', 'sonicGroundDensity'],
    ['fx-sonicrange', 'sonicGroundRange'], ['fx-soniclower', 'sonicGroundLower'], ['fx-sonicdepth', 'sonicGroundDepth'], ['fx-sonicautorotate', 'sonicGroundAutoRotate'],
    ['fx-sonicaudiosensitivity', 'sonicAudioSensitivity'], ['fx-sonicaudiobandstart', 'sonicAudioBandStart'], ['fx-sonicaudiobandend', 'sonicAudioBandEnd'], ['fx-sonicaudiothreshold', 'sonicAudioThreshold'], ['fx-sonicaudiopulse', 'sonicAudioPulseStrength'],
    ['fx-sonicwegain', 'sonicWorkshopInputGain'], ['fx-sonicweaudio', 'sonicWorkshopAudioIntensity'], ['fx-sonicwerange', 'sonicWorkshopResponseRange'], ['fx-sonicwepeak', 'sonicWorkshopPeakIntensity'],
    ['fx-sonicsubbass', 'sonicGroundSubBass'], ['fx-sonicbass', 'sonicGroundBass'], ['fx-soniclowmid', 'sonicGroundLowMid'], ['fx-sonicmid', 'sonicGroundMid'], ['fx-sonichighmid', 'sonicGroundHighMid'], ['fx-sonicpresence', 'sonicGroundPresence'], ['fx-sonicbrilliance', 'sonicGroundBrilliance'], ['fx-sonicair', 'sonicGroundAir'],
    ['fx-sonicglow', 'sonicGroundGlow'], ['fx-sonicfloatcount', 'sonicGroundFloatingCount'], ['fx-sonicfloatintensity', 'sonicGroundFloatingIntensity'], ['fx-sonicfloatmin', 'sonicGroundFloatingMinSize'], ['fx-sonicfloatmax', 'sonicGroundFloatingMaxSize'], ['fx-sonicfloatspeed', 'sonicGroundFloatingSpeed'],
    ['fx-bgopacity', 'backgroundOpacity'], ['fx-bgcropx', 'backgroundMediaCropX'], ['fx-bgcropy', 'backgroundMediaCropY'], ['fx-bgzoom', 'backgroundMediaZoom'], ['fx-windowbgopacity', 'windowBackgroundOpacity'], ['fx-windowradius', 'windowCornerRadius'], ['fx-bgglassopacity', 'backgroundGlassOpacity'], ['fx-glassaberration', 'controlGlassChromaticOffset'],
    ['fx-playlistblur', 'playlistPanelGlassBlur'], ['fx-playlistdensity', 'playlistPanelGlassDensity'], ['fx-playlistopen', 'playlistPanelOpenDuration'], ['fx-playlistclose', 'playlistPanelCloseDuration'],
    ['fx-desktoplyricssize', 'desktopLyricsSize'], ['fx-desktoplyricsopacity', 'desktopLyricsOpacity'], ['fx-desktoplyricsy', 'desktopLyricsY'], ['fx-wallpaperopacity', 'wallpaperOpacity'],
    ['fx-shelfsize', 'shelfSize'], ['fx-shelfx', 'shelfOffsetX'], ['fx-shelfy', 'shelfOffsetY'], ['fx-shelfz', 'shelfOffsetZ'], ['fx-shelfangle', 'shelfAngleY'], ['fx-shelfopacity', 'shelfOpacity'], ['fx-shelfbgalpha', 'shelfBgOpacity'],
    ['fx-shelfdetailx', 'shelfDetailOffsetX'], ['fx-shelfdetaily', 'shelfDetailOffsetY'], ['fx-shelfdetailz', 'shelfDetailOffsetZ'], ['fx-shelfdetailscale', 'shelfDetailScale'], ['fx-shelfdetailanglex', 'shelfDetailAngleX'], ['fx-shelfdetailangley', 'shelfDetailAngleY'], ['fx-shelfdetailrowgap', 'shelfDetailRowGap'],
    ['fx-shelfdetailopen', 'shelfDetailOpenDuration'], ['fx-shelfdetailclose', 'shelfDetailCloseDuration'], ['fx-shelfdetailrowtime', 'shelfDetailRowDuration'], ['fx-shelfdetailintro', 'shelfDetailIntroStrength'], ['fx-shelfdetailparallax', 'shelfDetailParallax'],
    ['fx-shelfsummonopen', 'shelfSummonOpenDuration'], ['fx-shelfsummonclose', 'shelfSummonCloseDuration'], ['fx-shelfsummonslide', 'shelfSummonSlide'], ['fx-shelfsummonstagger', 'shelfSummonStagger'], ['fx-shelfsummonscale', 'shelfSummonScale'], ['fx-shelfsummonparallax', 'shelfSummonParallax'],
    ['fx-shelfcamenter', 'shelfCameraEnterSpeed'], ['fx-shelfcamexit', 'shelfCameraExitSpeed'],
    ['fx-lyricspacing', 'lyricLetterSpacing'], ['fx-lyriclineheight', 'lyricLineHeight'], ['fx-lyricweight', 'lyricWeight'],
    ['fx-lyriccustomlines', 'lyricCustomLineCount'],
    ['fx-lyricglitchintensity', 'lyricGlitchIntensity'], ['fx-lyricglitchslice', 'lyricGlitchSlice'], ['fx-lyricglitchchroma', 'lyricGlitchChroma'], ['fx-lyricglitchrate', 'lyricGlitchRate'], ['fx-lyricglitchjitter', 'lyricGlitchJitter'],
    ['fx-lyriccontextopacity', 'lyricContextOpacity'], ['fx-lyriccontextspread', 'lyricContextSpread'], ['fx-lyrictranslationgap', 'lyricTranslationGap'], ['fx-lyrictranslationscale', 'lyricTranslationScale'], ['fx-lyrictranslationopacity', 'lyricTranslationOpacity'], ['fx-lyricedgefade', 'lyricEdgeFade'], ['fx-lyricmotionsoftness', 'lyricMotionSoftness'],
    ['fx-lyricscale', 'lyricScale'], ['fx-lyricx', 'lyricOffsetX'], ['fx-lyricy', 'lyricOffsetY'], ['fx-lyricz', 'lyricOffsetZ'], ['fx-lyrictiltx', 'lyricTiltX'], ['fx-lyrictilty', 'lyricTiltY'],
    ['fx-point', 'point'], ['fx-speed', 'speed'], ['fx-twist', 'twist'],
    ['fx-color', 'color'], ['fx-bloom', 'bloomStrength'], ['fx-scatter', 'scatter'], ['fx-bgfade', 'bgFade'],
  ];
  ids.forEach(function (pair) {
    var el = document.getElementById(pair[0]);
    if (!el) return;
    root.ensureFxSliderResetButton(pair[0], pair[1]);
    el.addEventListener('input', function () {
      root.fx[pair[1]] = parseFloat(el.value);
      var out = el.parentElement.querySelector('output');
      if (/^sonicGround/.test(pair[1])) root.fx[pair[1]] = Math.round(clampRange(root.fx[pair[1]], 0, 100));
      if (pair[1] === 'lyricBackgroundAdapt') root.fx.lyricBackgroundAdapt = clampRange(root.fx.lyricBackgroundAdapt, 0, 1);
      if (/^sonicWorkshop/.test(pair[1])) {
        if (pair[1] === 'sonicWorkshopInputGain') root.fx[pair[1]] = Math.round(clampRange(root.fx[pair[1]], 40, 100));
        else if (pair[1] === 'sonicWorkshopAudioIntensity') root.fx[pair[1]] = clampRange(root.fx[pair[1]], 0.3, 2.5);
        else if (pair[1] === 'sonicWorkshopResponseRange') root.fx[pair[1]] = clampRange(root.fx[pair[1]], 0.3, 2);
        else if (pair[1] === 'sonicWorkshopPeakIntensity') root.fx[pair[1]] = clampRange(root.fx[pair[1]], 0, 1.4);
      }
      if (/^sonicAudio/.test(pair[1])) {
        var maxAudioValue = pair[1] === 'sonicAudioBandStart' ? 510 : (pair[1] === 'sonicAudioBandEnd' ? 512 : 100);
        var minAudioValue = pair[1] === 'sonicAudioBandEnd' ? 2 : 0;
        root.fx[pair[1]] = Math.round(clampRange(root.fx[pair[1]], minAudioValue, maxAudioValue));
        if (typeof root.sonicAudioNormalizeFx === 'function') root.sonicAudioNormalizeFx(root.fx);
        el.value = root.fx[pair[1]];
      }
      if (pair[1] === 'coverResolution') {
        root.fx.coverResolution = normalizeCoverResolution(root.fx.coverResolution);
        root.applyCoverParticleResolution(root.fx.coverResolution, { reload: true });
      }
      if (pair[1] === 'lyricWeight') root.fx.lyricWeight = Math.round(clampRange(root.fx.lyricWeight, 500, 900) / 50) * 50;
      if (pair[1] === 'lyricCustomLineCount') {
        root.fx.lyricCustomLineCount = root.lyricCustomLineCountValue();
        root.fx.lyricDisplayMode = 'custom';
        root.updateLyricDisplayModeControls();
        // 二改版 07-bindings-shelf-immersive.js +7：滑杆只改 fx 值不会重画舞台，
        // 防抖 60ms 后按新行数重建当前歌词舞台显示（拖动时避免高频全量重建）。
        clearTimeout(lyricCustomLineRefreshTimer);
        lyricCustomLineRefreshTimer = setTimeout(function () {
          if (typeof root.refreshCurrentLyricStyle === 'function') root.refreshCurrentLyricStyle();
        }, 60);
      }
      if (pair[1] === 'backgroundOpacity') {
        root.fx.backgroundOpacity = clampRange(root.fx.backgroundOpacity, 0, 1);
        root.fx.backgroundColorMode = 'custom';
        root.fx.backgroundColorCustom = true;
        root.updateCustomBackgroundControls();
      }
      if (pair[1] === 'backgroundMediaCropX' || pair[1] === 'backgroundMediaCropY') {
        root.fx[pair[1]] = Math.round(clampRange(root.fx[pair[1]], 0, 100));
        el.value = root.fx[pair[1]];
        root.updateCustomBackgroundControls();
      }
      if (pair[1] === 'backgroundMediaZoom') {
        root.fx.backgroundMediaZoom = clampRange(root.fx.backgroundMediaZoom, 1, 2.8);
        root.updateCustomBackgroundControls();
      }
      if (pair[1] === 'windowBackgroundOpacity') {
        root.fx.windowBackgroundOpacity = clampRange(root.fx.windowBackgroundOpacity, 0, 1);
        root.updateCustomBackgroundControls();
      }
      if (pair[1] === 'windowCornerRadius') {
        root.fx.windowCornerRadius = Math.round(clampRange(root.fx.windowCornerRadius, 0, 120));
        el.value = root.fx.windowCornerRadius;
        if (typeof root.applyWindowCornerRadius === 'function') root.applyWindowCornerRadius();
      }
      if (pair[1] === 'backgroundGlassOpacity') {
        root.fx.backgroundGlassOpacity = clampRange(root.fx.backgroundGlassOpacity, 0, 1);
        root.updateCustomBackgroundControls();
      }
      if (pair[1] === 'controlGlassChromaticOffset') {
        root.fx.controlGlassChromaticOffset = root.normalizeControlGlassChromaticOffset(root.fx.controlGlassChromaticOffset);
        root.applyControlGlassChromaticOffset();
      }
      if (pair[1] === 'playlistPanelGlassBlur') root.fx.playlistPanelGlassBlur = Math.round(clampRange(root.fx.playlistPanelGlassBlur, 14, 60));
      if (pair[1] === 'playlistPanelGlassDensity') root.fx.playlistPanelGlassDensity = clampRange(root.fx.playlistPanelGlassDensity, 0.55, 1);
      if (pair[1] === 'playlistPanelOpenDuration') root.fx.playlistPanelOpenDuration = clampRange(root.fx.playlistPanelOpenDuration, 0.08, 0.72);
      if (pair[1] === 'playlistPanelCloseDuration') root.fx.playlistPanelCloseDuration = clampRange(root.fx.playlistPanelCloseDuration, 0.06, 0.48);
      if (pair[1] === 'desktopLyricsSize') root.fx.desktopLyricsSize = clampRange(root.fx.desktopLyricsSize, 0.72, 1.55);
      if (pair[1] === 'desktopLyricsOpacity') root.fx.desktopLyricsOpacity = clampRange(root.fx.desktopLyricsOpacity, 0.28, 1);
      if (pair[1] === 'desktopLyricsY') root.fx.desktopLyricsY = clampRange(root.fx.desktopLyricsY, 0.08, 0.92);
      if (pair[1] === 'wallpaperOpacity') root.fx.wallpaperOpacity = clampRange(root.fx.wallpaperOpacity, 0.35, 1);
      if (pair[1] === 'shelfSize') root.fx.shelfSize = clampRange(root.fx.shelfSize, 0.65, 1.45);
      if (pair[1] === 'shelfOffsetX') root.fx.shelfOffsetX = clampRange(root.fx.shelfOffsetX, -1.2, 1.2);
      if (pair[1] === 'shelfOffsetY') root.fx.shelfOffsetY = clampRange(root.fx.shelfOffsetY, -0.9, 0.9);
      if (pair[1] === 'shelfOffsetZ') root.fx.shelfOffsetZ = clampRange(root.fx.shelfOffsetZ, -0.9, 0.9);
      if (pair[1] === 'shelfAngleY') {
        root.fx.shelfAngleYManual = true;
        root.fx.shelfAngleY = Math.round(clampRange(root.fx.shelfAngleY, -30, 30));
      }
      if (pair[1] === 'shelfOpacity') root.fx.shelfOpacity = clampRange(root.fx.shelfOpacity, 0.25, 1);
      if (pair[1] === 'shelfBgOpacity') root.fx.shelfBgOpacity = clampRange(root.fx.shelfBgOpacity, 0.25, 0.98);
      if (pair[1] === 'shelfDetailOffsetX') root.fx.shelfDetailOffsetX = clampRange(root.fx.shelfDetailOffsetX, -4.8, 4.8);
      if (pair[1] === 'shelfDetailOffsetY') root.fx.shelfDetailOffsetY = clampRange(root.fx.shelfDetailOffsetY, -3.6, 3.6);
      if (pair[1] === 'shelfDetailOffsetZ') root.fx.shelfDetailOffsetZ = clampRange(root.fx.shelfDetailOffsetZ, -3.6, 3.6);
      if (pair[1] === 'shelfDetailScale') root.fx.shelfDetailScale = clampRange(root.fx.shelfDetailScale, 0.72, 1.35);
      if (pair[1] === 'shelfDetailAngleX') root.fx.shelfDetailAngleX = Math.round(clampRange(root.fx.shelfDetailAngleX, -24, 24));
      if (pair[1] === 'shelfDetailAngleY') root.fx.shelfDetailAngleY = Math.round(clampRange(root.fx.shelfDetailAngleY, -28, 28));
      if (pair[1] === 'shelfDetailRowGap') root.fx.shelfDetailRowGap = clampRange(root.fx.shelfDetailRowGap, 0.72, 1.32);
      if (pair[1] === 'shelfDetailOpenDuration') root.fx.shelfDetailOpenDuration = clampRange(root.fx.shelfDetailOpenDuration, 0.12, 1.2);
      if (pair[1] === 'shelfDetailCloseDuration') root.fx.shelfDetailCloseDuration = clampRange(root.fx.shelfDetailCloseDuration, 0.08, 0.8);
      if (pair[1] === 'shelfDetailRowDuration') root.fx.shelfDetailRowDuration = clampRange(root.fx.shelfDetailRowDuration, 0.16, 1.6);
      if (pair[1] === 'shelfDetailIntroStrength') root.fx.shelfDetailIntroStrength = clampRange(root.fx.shelfDetailIntroStrength, 0, 1.8);
      if (pair[1] === 'shelfDetailParallax') root.fx.shelfDetailParallax = clampRange(root.fx.shelfDetailParallax, 0, 1.8);
      if (pair[1] === 'shelfSummonOpenDuration') root.fx.shelfSummonOpenDuration = clampRange(root.fx.shelfSummonOpenDuration, 0.08, 2);
      if (pair[1] === 'shelfSummonCloseDuration') root.fx.shelfSummonCloseDuration = clampRange(root.fx.shelfSummonCloseDuration, 0.08, 1.6);
      if (pair[1] === 'shelfSummonSlide') root.fx.shelfSummonSlide = clampRange(root.fx.shelfSummonSlide, 0, 4);
      if (pair[1] === 'shelfSummonStagger') root.fx.shelfSummonStagger = clampRange(root.fx.shelfSummonStagger, 0, 3);
      if (pair[1] === 'shelfSummonScale') root.fx.shelfSummonScale = clampRange(root.fx.shelfSummonScale, 0, 3);
      if (pair[1] === 'shelfSummonParallax') root.fx.shelfSummonParallax = clampRange(root.fx.shelfSummonParallax, 0, 2.5);
      if (pair[1] === 'shelfCameraEnterSpeed') root.fx.shelfCameraEnterSpeed = clampRange(root.fx.shelfCameraEnterSpeed, 0.2, 1.5);
      if (pair[1] === 'shelfCameraExitSpeed') root.fx.shelfCameraExitSpeed = clampRange(root.fx.shelfCameraExitSpeed, 0.2, 1.5);
      if (pair[1] === 'lyricOffsetX') root.fx.lyricOffsetX = clampRange(root.fx.lyricOffsetX, -4.0, 4.0);
      if (pair[1] === 'lyricOffsetY') root.fx.lyricOffsetY = clampRange(root.fx.lyricOffsetY, -2.4, 2.7);
      if (pair[1] === 'lyricOffsetZ') root.fx.lyricOffsetZ = clampRange(root.fx.lyricOffsetZ, -3.2, 3.2);
      if (pair[1] === 'lyricTiltX' || pair[1] === 'lyricTiltY') root.fx[pair[1]] = Math.round(clampRange(root.fx[pair[1]], -84, 84));
      if (pair[1] === 'lyricLineHeight') root.fx.lyricLineHeight = clampRange(root.fx.lyricLineHeight, 0.72, 1.80);
      if (pair[1] === 'lyricContextSpread') root.fx.lyricContextSpread = clampRange(root.fx.lyricContextSpread, 0.60, 2.40);
      if (pair[1] === 'lyricTranslationGap') root.fx.lyricTranslationGap = clampRange(root.fx.lyricTranslationGap, 0.28, 2.20);
      if (pair[1] === 'lyricTranslationScale') root.fx.lyricTranslationScale = clampRange(root.fx.lyricTranslationScale, 0.46, 1.12);
      if (pair[1] === 'lyricTranslationOpacity') root.fx.lyricTranslationOpacity = clampRange(root.fx.lyricTranslationOpacity, 0.20, 1);
      if (pair[1] === 'lyricGlitchJitter') root.fx.lyricGlitchJitter = clampRange(root.fx.lyricGlitchJitter, 0, 1.8);
      if (out) out.textContent = pair[1] === 'coverResolution'
        ? coverParticleCountLabel(root.fx.coverResolution)
        : (pair[1] === 'lyricWeight' || /^sonicGround/.test(pair[1]) || /^sonicAudio/.test(pair[1]) || pair[1] === 'sonicWorkshopInputGain' || pair[1] === 'controlGlassChromaticOffset' || pair[1] === 'playlistPanelGlassBlur' || pair[1] === 'backgroundMediaCropX' || pair[1] === 'backgroundMediaCropY' || pair[1] === 'lyricTiltX' || pair[1] === 'lyricTiltY' || pair[1] === 'shelfAngleY' || pair[1] === 'shelfDetailAngleX' || pair[1] === 'shelfDetailAngleY' || pair[1] === 'windowCornerRadius' ? String(Math.round(root.fx[pair[1]])) : Number(el.value).toFixed(pair[1] === 'lyricLetterSpacing' ? 3 : 2));
      if (typeof root.refreshSonicAudioMonitorUi === 'function' && /^sonicAudio/.test(pair[1])) root.refreshSonicAudioMonitorUi();
      if (/^sonicWorkshop/.test(pair[1]) && window.MineradioSonicWorkshop && typeof root.MineradioSonicWorkshop.pushProperties === 'function') root.MineradioSonicWorkshop.pushProperties(true);
      root.syncFxUniforms();
      if (/^playlistPanel/.test(pair[1])) root.applyPlaylistPanelFxSettings();
      if (/^shelf(Size|OffsetX|OffsetY|OffsetZ|AngleY|Opacity|BgOpacity|Detail|Summon|Camera)/.test(pair[1]) && root.shelfManager && root.shelfManager.refreshTheme) root.shelfManager.refreshTheme();
      root.syncLyricRealtimeFxChange(pair[1], { deferred: true });
      if (/^(desktopLyricsSize|desktopLyricsOpacity|desktopLyricsY)$/.test(pair[1])) root.pushDesktopLyricsState(true);
      if (pair[1] === 'wallpaperOpacity') root.pushWallpaperState(true);
      var saveOpts = { user: true, reason: /^backgroundMedia(CropX|CropY|Zoom)$/.test(pair[1]) ? 'backgroundMediaCrop' : pair[1] };
      if (pair[1] === 'controlGlassChromaticOffset') saveOpts.syncDisk = true;
      if (root.isStageLyricRealtimeFxKey(pair[1]) || root.isDesktopLyricRealtimeFxKey(pair[1])) root.scheduleLyricLayoutSave(360, saveOpts);
      else root.saveLyricLayout(saveOpts);
    }, { signal });
  });
  var lyricPicker = document.getElementById('lyric-color-picker');
  if (lyricPicker) {
    lyricPicker.addEventListener('input', function () { root.setLyricColorCustom(lyricPicker.value, true); }, { signal });
    lyricPicker.addEventListener('change', function () {
      root.setLyricColorCustom(lyricPicker.value, true);
      root.showToast(bindingsShelfImmersiveText('bind_lyrics_color_prefix') + normalizeHexColor(lyricPicker.value).toUpperCase());
    }, { signal });
  }
  var lyricHighlightPicker = document.getElementById('lyric-highlight-picker');
  if (lyricHighlightPicker) {
    lyricHighlightPicker.addEventListener('input', function () { root.setLyricHighlightCustom(lyricHighlightPicker.value, true); }, { signal });
    lyricHighlightPicker.addEventListener('change', function () {
      root.setLyricHighlightCustom(lyricHighlightPicker.value, true);
      root.showToast(bindingsShelfImmersiveText('bind_highlight_color_prefix') + normalizeHexColor(lyricHighlightPicker.value).toUpperCase());
    }, { signal });
  }
  var lyricGlowPicker = document.getElementById('lyric-glow-picker');
  if (lyricGlowPicker) {
    lyricGlowPicker.addEventListener('input', function () { root.setLyricGlowCustom(lyricGlowPicker.value, true); }, { signal });
    lyricGlowPicker.addEventListener('change', function () {
      root.setLyricGlowCustom(lyricGlowPicker.value, true);
      root.showToast(bindingsShelfImmersiveText('bind_bloom_color_prefix') + normalizeHexColor(lyricGlowPicker.value).toUpperCase());
    }, { signal });
  }
  var uiAccentPicker = document.getElementById('ui-accent-picker');
  if (uiAccentPicker) {
    uiAccentPicker.addEventListener('input', function () { root.setUiAccentColor(uiAccentPicker.value, true); }, { signal });
    uiAccentPicker.addEventListener('change', function () {
      root.showToast(bindingsShelfImmersiveText('bind_ui_highlight_prefix') + normalizeHexColor(
        uiAccentPicker.value,
        fxDefaults.uiAccentColor || '#ffffff'
      ).toUpperCase());
    }, { signal });
  }
  var visualTintPicker = document.getElementById('visual-tint-picker');
  if (visualTintPicker) {
    visualTintPicker.addEventListener('input', function () { root.setVisualTintCustom(visualTintPicker.value, true); }, { signal });
    visualTintPicker.addEventListener('change', function () { root.showToast(bindingsShelfImmersiveText('bind_visual_primary_prefix') + normalizeHexColor(visualTintPicker.value).toUpperCase()); }, { signal });
  }
  [
    ['sonic-ground-base-picker', 'sonicGroundBaseColor'],
    ['sonic-ground-cool-picker', 'sonicGroundCoolColor'],
    ['sonic-ground-warm-picker', 'sonicGroundWarmColor'],
    ['sonic-ground-accent-picker', 'sonicGroundAccentColor']
  ].forEach(function (pair) {
    var picker = document.getElementById(pair[0]);
    if (!picker) return;
    picker.addEventListener('input', function () { root.setSonicGroundColor(pair[1], picker.value, true); }, { signal });
    picker.addEventListener('change', function () { root.setSonicGroundColor(pair[1], picker.value); }, { signal });
  });
  [
    ['sonic-workshop-cover-picker', 'theme'],
    ['sonic-workshop-base-picker', 'base'],
    ['sonic-workshop-warm-picker', 'warm'],
    ['sonic-workshop-cool-picker', 'cool'],
    ['sonic-workshop-ripple-picker', 'ripple'],
    ['sonic-workshop-peak-picker', 'peak']
  ].forEach(function (pair) {
    var picker = document.getElementById(pair[0]);
    if (!picker) return;
    picker.addEventListener('input', function () { root.setSonicWorkshopRegionColorFromPicker(pair[1], picker.value, true); }, { signal });
    picker.addEventListener('change', function () { root.setSonicWorkshopRegionColorFromPicker(pair[1], picker.value); }, { signal });
  });
  var homeAccentPicker = document.getElementById('home-accent-picker');
  if (homeAccentPicker) {
    homeAccentPicker.addEventListener('input', function () { root.setHomeAccentColor(homeAccentPicker.value, true); }, { signal });
    homeAccentPicker.addEventListener('change', function () { root.showToast(bindingsShelfImmersiveText('bind_home_fill_prefix') + normalizeHexColor(homeAccentPicker.value).toUpperCase()); }, { signal });
  }
  var homeIconPicker = document.getElementById('home-icon-picker');
  if (homeIconPicker) {
    homeIconPicker.addEventListener('input', function () { root.setHomeIconColor(homeIconPicker.value, true); }, { signal });
    homeIconPicker.addEventListener('change', function () { root.showToast(bindingsShelfImmersiveText('bind_home_icon_prefix') + normalizeHexColor(homeIconPicker.value, '#f4d28a').toUpperCase()); }, { signal });
  }
  var visualIconPicker = document.getElementById('visual-icon-picker');
  if (visualIconPicker) {
    visualIconPicker.addEventListener('input', function () { root.setVisualIconColor(visualIconPicker.value, true); }, { signal });
    visualIconPicker.addEventListener('change', function () { root.showToast(bindingsShelfImmersiveText('bind_visual_icon_prefix') + normalizeHexColor(visualIconPicker.value, '#7fd8ff').toUpperCase()); }, { signal });
  }
  var bgColorPicker = document.getElementById('bg-color-picker');
  if (bgColorPicker) {
    bgColorPicker.addEventListener('input', function () { root.setCustomBackgroundColor(bgColorPicker.value, true); }, { signal });
    bgColorPicker.addEventListener('change', function () { root.showToast(bindingsShelfImmersiveText('bind_bg_color_prefix') + normalizeHexColor(bgColorPicker.value, '#000000').toUpperCase()); }, { signal });
  }
  var shelfAccentPicker = document.getElementById('shelf-accent-picker');
  if (shelfAccentPicker) {
    shelfAccentPicker.addEventListener('input', function () { setShelfAccentColor(shelfAccentPicker.value, true); }, { signal });
    shelfAccentPicker.addEventListener('change', function () { root.showToast(bindingsShelfImmersiveText('bind_shelf_color_prefix') + root.shelfAccentHex().toUpperCase()); }, { signal });
  }
  var bgImageInput = document.getElementById('background-image-input');
  if (bgImageInput) {
    bgImageInput.addEventListener('change', function (e) {
      var file = e.target.files && e.target.files[0];
      if (file) root.readBackgroundMediaFile(file);
      e.target.value = '';
    }, { signal });
  }
  ['ui-accent-picker', 'visual-tint-picker', 'sonic-ground-base-picker', 'sonic-ground-cool-picker', 'sonic-ground-warm-picker', 'sonic-ground-accent-picker', 'sonic-workshop-cover-picker', 'sonic-workshop-base-picker', 'sonic-workshop-warm-picker', 'sonic-workshop-cool-picker', 'sonic-workshop-ripple-picker', 'sonic-workshop-peak-picker', 'home-accent-picker', 'home-icon-picker', 'visual-icon-picker', 'bg-color-picker', 'shelf-accent-picker', 'lyric-color-picker', 'lyric-highlight-picker', 'lyric-glow-picker'].forEach(function (id) {
    root.bindColorLabPicker(document.getElementById(id));
  });
  root.bindColorLabRows();
  var sv = document.getElementById('color-lab-sv');
  if (sv) {
    sv.addEventListener('pointerdown', function (e) {
      e.preventDefault();
      root.colorLabState.dragging = true;
      sv.setPointerCapture && sv.setPointerCapture(e.pointerId);
      root.updateColorLabFromSv(e);
    }, { signal });
    sv.addEventListener('pointermove', function (e) { if (root.colorLabState.dragging) root.updateColorLabFromSv(e); }, { signal });
    sv.addEventListener('pointerup', function () {
      root.colorLabState.dragging = false;
      if (typeof root.commitColorLabValue === 'function') root.commitColorLabValue(true);
    }, { signal });
    sv.addEventListener('pointercancel', function () {
      root.colorLabState.dragging = false;
      if (typeof root.commitColorLabValue === 'function') root.commitColorLabValue(true);
    }, { signal });
  }
  var hue = document.getElementById('color-lab-hue');
  if (hue) {
    hue.addEventListener('input', function () {
      root.colorLabState.h = clampRange(Number(hue.value) || 0, 0, 360) / 360;
      var hex = root.hsvToHex(root.colorLabState.h, root.colorLabState.s, root.colorLabState.v);
      root.syncColorLabUi(hex);
      root.applyColorLabValue(hex, true);
    }, { signal });
  }
  var hexInput = document.getElementById('color-lab-hex');
  if (hexInput) {
    hexInput.addEventListener('change', function () {
      var hex = normalizeHexColor(hexInput.value || '#000000', '#000000');
      root.syncColorLabUi(hex);
      root.applyColorLabValue(hex);
    }, { signal });
  }
  var presets = document.getElementById('color-lab-presets');
  if (presets) {
    presets.addEventListener('click', function (e) {
      var btn = e.target && e.target.closest ? e.target.closest('[data-color]') : null;
      if (!btn) return;
      var hex = normalizeHexColor(btn.getAttribute('data-color') || '#000000', '#000000');
      root.syncColorLabUi(hex);
      root.applyColorLabValue(hex);
    }, { signal });
  }
  // 点空白处关闭取色弹层（capture 级 document 监听，随本控制器 signal 解绑）。
  document.addEventListener('mousedown', function (e) {
    var pop = document.getElementById('color-lab-pop');
    if (!pop || !pop.classList.contains('show')) return;
    if (e.target && (e.target.closest('#color-lab-pop') || e.target.closest('.lyric-color-picker') || e.target.closest('.lyric-color-row'))) return;
    root.closeColorLab();
  }, { capture: true, signal });
  document.addEventListener('mousedown', function (e) {
    var pop = document.getElementById('cover-color-pop');
    if (!pop || !pop.classList.contains('show')) return;
    if (e.target && (e.target.closest('#cover-color-pop') || e.target.closest('#visual-tint-auto-btn'))) return;
    root.closeCoverColorPicker();
  }, { capture: true, signal });
  // 三态
  document.querySelectorAll('#shelf-seg button').forEach(function (b) {
    b.addEventListener('click', function () { setShelfMode(b.dataset.shelf); }, { signal });
  });
  document.querySelectorAll('#shelf-camera-seg [data-shelf-camera]').forEach(function (b) {
    b.addEventListener('click', function () { setShelfCameraMode(b.getAttribute('data-shelf-camera')); }, { signal });
  });
  document.querySelectorAll('#shelf-presence-seg [data-shelf-presence]').forEach(function (b) {
    b.addEventListener('click', function () { setShelfPresence(b.getAttribute('data-shelf-presence')); }, { signal });
  });
  document.querySelectorAll('#cam-seg button').forEach(function (b) {
    b.addEventListener('click', function () { setCamMode(b.dataset.cam); }, { signal });
  });
  document.querySelectorAll('#desktop-lyrics-fps-seg [data-desktop-lyrics-fps]').forEach(function (btn) {
    btn.addEventListener('click', function () {
      root.fx.desktopLyricsFps = normalizeDesktopLyricsFps(btn.getAttribute('data-desktop-lyrics-fps'));
      root.updateDesktopLyricsFpsControls();
      root.saveLyricLayout({ user: true, reason: 'desktopLyricsFps' });
      root.pushDesktopLyricsState(true);
      root.showToast(root.fx.desktopLyricsFps ? (bindingsShelfImmersiveText('bind_desktop_fps_prefix') + root.fx.desktopLyricsFps) : bindingsShelfImmersiveText('bind_desktop_fps_unlimited'));
    }, { signal });
  });
  document.querySelectorAll('#wallpaper-fps-seg [data-wallpaper-fps]').forEach(function (btn) {
    btn.addEventListener('click', function () {
      root.fx.wallpaperFps = normalizeWallpaperFps(btn.getAttribute('data-wallpaper-fps'));
      root.updateWallpaperFpsControls();
      root.saveLyricLayout({ user: true, reason: 'wallpaperFps' });
      if (root.fx.wallpaperMode) root.pushWallpaperState(true);
      root.showToast(bindingsShelfImmersiveText('bind_wallpaper_fps_prefix') + root.fx.wallpaperFps);
    }, { signal });
  });
  document.querySelectorAll('#performance-background-seg [data-performance-background]').forEach(function (btn) {
    btn.addEventListener('click', function () {
      root.setPerformanceBackgroundMode(btn.getAttribute('data-performance-background'));
    }, { signal });
  });
  document.querySelectorAll('#performance-quality-seg [data-performance-quality]').forEach(function (btn) {
    btn.addEventListener('click', function () {
      root.setPerformanceQualityMode(btn.getAttribute('data-performance-quality'));
    }, { signal });
  });
  document.querySelectorAll('#foreground-fps-seg [data-foreground-fps]').forEach(function (btn) {
    btn.addEventListener('click', function () {
      root.setForegroundFpsMode(btn.getAttribute('data-foreground-fps'));
    }, { signal });
  });
  root.updateFxInputs();
  if (typeof root.initFxConsoleSearchAndHistory === 'function') root.initFxConsoleSearchAndHistory();
  return {
    dispose: function () {
      if (fxPanelBindController) fxPanelBindController.abort();
      fxPanelBindController = null;
    },
  };
}
