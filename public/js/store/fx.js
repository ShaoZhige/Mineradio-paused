// Fx 运行时真值域 store（期 3c：方案 02 Phase 2b）。
//
// fx 是视觉配置的唯一运行时真值（全仓约 1,440 处属性访问）。约定与 playback/audio/account 一致：
//   - 本模块只放纯数据与订阅，不碰 DOM / window / localStorage；
//   - 默认值 FX_DEFAULTS 冻结，是读取层（features/fx/save-read.js）归一化的基线；classic 侧
//     按裸名 `fxDefaults` 读取（由 js/legacy/bridge.js 挂成 window.fxDefaults，只读）；
//   - 运行期对象存于 state.fx；classic 代码与 toggleFx 直接改它的属性（保持普通对象，不做逐属性
//     访问器，见方案 02 §6.1 性能注）；整体替换（resetFx / 读取层初始化）走 setFx() → patchFx；
//   - 视觉开关的写入口（toggleFx 等）调 emitFxChanged(key)，订阅方 subscribeFxChanged(fn, signal)。
//
// 初始 state.fx 为 null：真值要等 classic 06-fx-runtime-layout.js 求值到原 `var fx = ...` 那一行时，
// 由 initStoreFx()（features/fx/save-read.js）按「FX_DEFAULTS + 读取层归一化结果」装配后写入。
// 与迁移前完全同序：06 之前没有任何模块能读到 fx（那时它尚未声明），06 之后所有模块读同一对象。
//
// FX_DEFAULTS 的键名/值受 scripts/fixtures/fx-defaults.snapshot.json 锁定（test-esm-modules.mjs
// 逐字段比对）。增删字段时先改本文件，再更新快照（JSON.stringify 排序后的键值表）。

export const FX_DEFAULTS = Object.freeze({
  preset: 0,            // 0..8 legacy series; 9=halo, 10=neon rain, 11=prism flock, 12=abyssal bloom, 13=highway drive, 14=niu lai dream
  intensity: 0.85,
  cinemaShake: 0.5,
  depth: 0.2,
  coverResolution: 1.55,
  point: 1.0, speed: 1.0, twist: 0.0, color: 1.10, scatter: 0.0, bgFade: 0.20,
  bloomStrength: 0.95,
  lyricGlowStrength: 0.28,
  lyricBackgroundAdapt: 0.72,
  lyricScale: 1.0,
  lyricOffsetX: 0,
  lyricOffsetY: 0,
  lyricOffsetZ: 0,
  lyricTiltX: 0,
  lyricTiltY: 0,
  lyricColorMode: 'auto',
  lyricColor: '#7ec8d8',
  lyricHighlightMode: 'auto',
  lyricHighlightColor: '#fff0b8',
  lyricGlowLinked: true,
  lyricGlowColor: '#9db8cf',
  lyricDisplayMode: 'cinema',
  lyricTranslationMode: 'multi',
  lyricMotionStyle: 'float',
  lyricStyle: 'default',
  lyricCustomLineCount: 10,
  lyricGlitchCameraBind: true,
  lyricGlitchIntensity: 1.0,
  lyricGlitchSlice: 0.72,
  lyricGlitchChroma: 0.86,
  lyricGlitchRate: 1.0,
  lyricGlitchJitter: 0.72,
  lyricContextOpacity: 0.54,
  lyricContextSpread: 1.96,
  lyricTranslationGap: 0.92,
  lyricTranslationScale: 0.65,
  lyricTranslationOpacity: 0.86,
  lyricEdgeFade: 0.32,
  lyricMotionSoftness: 0.72,
  lyricFont: 'sans',
  lyricLetterSpacing: 0,
  lyricLineHeight: 1.0,
  lyricWeight: 750,
  lyricTextureClarity: 1,
  lyricLiveViewportFit: true,
  lyricContextHighQuality: true,
  lyricBackdropAdapt: true,
  coverBackdropAdapt: true,
  visualTintMode: 'auto',
  visualTintColor: '#9db8cf',
  uiAccentColor: '#ffffff',
  homeAccentColor: '#ffffff',
  homeIconColor: '#ffffff',
  visualIconColor: '#ffffff',
  backgroundColorMode: 'cover',
  backgroundColor: '#000000',
  backgroundOpacity: 1,
  windowBackgroundOpacity: 1,
  // 窗口外壳圆角（issue #6）。34 是历史值，0 = 直角，最大 48。
  // Shell corner radius (issue #6): 34 was the old hard-coded value, 0 = square, max 48.
  windowCornerRadius: 20,
  backgroundGlassOpacity: 0,
  controlGlassChromaticOffset: 50,
  playlistPanelGlassBlur: 14,
  playlistPanelGlassDensity: 0.55,
  playlistPanelOpenDuration: 0.72,
  playlistPanelCloseDuration: 0.48,
  backgroundColorCustom: false,
  backgroundImage: '',
  backgroundMedia: null,
  backgroundAlbumCover: false,
  backgroundMediaCropX: 50,
  backgroundMediaCropY: 50,
  backgroundMediaZoom: 1,
  desktopLyrics: false,
  desktopLyricsSize: 1.0,
  desktopLyricsOpacity: 0.92,
  desktopLyricsY: 0.76,
  desktopLyricsClickThrough: false,
  desktopLyricsCinema: false,
  desktopLyricsHighlight: false,
  desktopLyricsFps: 0,
  wallpaperMode: false,
  // 完整桌面模式的背景来源：true 透出系统桌面壁纸（WE 壁纸要它自己在 Wallpaper Engine 里
  // 设为桌面壁纸才会出现），false 用 Mineradio 自己的视觉。默认跟随桌面壁纸。
  // Desktop backdrop: true shows the real desktop wallpaper through the transparent window;
  // false keeps Mineradio's own visuals. Defaults to the desktop wallpaper.
  desktopWallpaperBackdrop: true,
  wallpaperOpacity: 1,
  wallpaperFps: 60,
  // WE 窗口静默：把 Wallpaper Engine 的运行窗口从任务栏和 Alt+Tab 里摘掉，
  // 播放壁纸时不弹任务栏提醒。默认开启，可在设置里关闭。
  wallpaperEngineSilentWindows: true,
  // 把本程序登记为 Windows 游戏（整活）：开启后系统游戏模式会给出更好的电源计划与调度
  // 优先级。它只写 HKCU，不需要管理员权限；关闭时按备份原样还原注册表。默认关闭。
  // Register this app as a Windows game (joke feature): the system game mode then favours it
  // with a better power plan and scheduling priority. Writes HKCU only, so no elevation; the
  // registry is restored from a backup when switched off. Defaults to off.
  windowsGameMode: false,
  // WE 玻璃采样：抓壁纸真实像素给控制栏玻璃做底。基线取 false——这条链路走 Chromium 窗口
  // 捕获，Win10 必然留下一圈系统黄框。取不到系统版本、或读取走了兜底路径时，基线就是最终
  // 值，此时宁可少一个玻璃增强，也不要让用户无故看到黄框。Win11（build 22000+）由读取路径
  // 按 wallpaperEngineBorderlessCaptureSupported() 改回 true。
  // Baseline false: the sampler goes through Chromium window capture, which always paints the
  // system yellow border on Win10. The baseline becomes the final value whenever the release is
  // unknown or the read path fell back, so lose the glass enhancement rather than show a border
  // nobody asked for. Win11 (build >= 22000) is turned back on by the read path.
  wallpaperEngineGlassSampler: false,
  // WE 捕获渲染：把原生壁纸窗口抓成视频流放进自己的窗口里画，绕开 DWM 跨窗口合成，
  // 换取更跟手的拖动/动画（代价是 Chromium 捕获本身有 1~3 帧延迟）。默认关闭；
  // 只对"需要合成"的壁纸（Scene / Web，即走原生窗口的那些）生效，MR 自己播的视频壁纸不受影响。
  // Capture rendering: paint the native WE window as a captured video stream inside our own
  // window instead of letting DWM compose two windows. Defaults to off; only affects wallpapers
  // that need compositing (native Scene/Web), never the videos we play ourselves.
  wallpaperEngineCaptureRender: false,
  // 视觉开关默认值：溢光（bloom）默认关，轮廓高亮（edge）默认开。
  // bloom 参与两处渲染：预设网格的 uBloomStrength（关掉直接归零）和独立的 bloomParticles 层
  // （整层隐藏），见 07-fx/04-preset-grid-uniforms.js；edge 只是网格着色器里的 uEdgeEnabled 一项。
  // 注意：自动存档、预设存档、打包快照三处读取都把「缺键」解释成这里的值，所以改这两个默认值时
  // 必须同时核对读取处的方向——`=== true` 只对默认关的键成立，默认开的键必须写成 `!== false`。
  // Visual switch defaults: bloom off, edge on. bloom drives both uBloomStrength on the preset grid
  // (zeroed when off) and the separate bloomParticles layer (hidden entirely); edge is only the
  // uEdgeEnabled term in the grid shader. All three readers (autosave, preset archive, packaged
  // snapshot) read a missing key as the value declared here, so `=== true` is only right for a
  // default-off key; a default-on key has to read `!== false`.
  floatLayer: false, cinema: true, edge: true, aiDepth: false, bloom: false, lyricGlow: true,
  lyricGlowBeat: true,
  lyricGlowParticles: false,
  lyricVerticalFloat: true,
  backgroundStarRiver: true,
  lyricPauseHold: true,
  lyricCameraLock: false,
  sonicGroundAmplitude: 50,
  sonicGroundMotionSpeed: 50,
  sonicGroundDensity: 46,
  sonicGroundRange: 82,
  sonicGroundLower: 68,
  sonicGroundDepth: 62,
  sonicGroundAutoRotate: 50,
  sonicGroundColorMode: 'cover',
  sonicGroundBaseColor: '#05070c',
  sonicGroundCoolColor: '#0066ff',
  sonicGroundWarmColor: '#ff3c19',
  sonicGroundAccentColor: '#33e6ff',
  sonicGroundGlow: 20,
  sonicGroundSubBass: 90,
  sonicGroundBass: 92,
  sonicGroundLowMid: 50,
  sonicGroundMid: 50,
  sonicGroundHighMid: 50,
  sonicGroundPresence: 25,
  sonicGroundBrilliance: 50,
  sonicGroundAir: 48,
  sonicGroundFloatingEnabled: true,
  sonicGroundFloatingIntensity: 36,
  sonicGroundFloatingMinSize: 9,
  sonicGroundFloatingMaxSize: 12,
  sonicGroundFloatingSpeed: 59,
  sonicGroundFloatingCount: 80,
  sonicAudioMonitorEnabled: true,
  sonicAudioAutoTrack: true,
  sonicAudioSensitivity: 100,
  sonicAudioBandStart: 1,
  sonicAudioBandEnd: 4,
  sonicAudioThreshold: 32,
  sonicAudioPulseStrength: 62,
  sonicWorkshopInputGain: 82,
  sonicWorkshopAudioIntensity: 1.15,
  sonicWorkshopResponseRange: 1.30,
  sonicWorkshopPeakIntensity: 0.62,
  sonicWorkshopColorMode: 'cover',
  sonicWorkshopTheme: 'minimal-monochrome',
  sonicWorkshopCustomColor: '#d9dde3',
  sonicWorkshopBaseColorMode: 'cover',
  sonicWorkshopBaseColor: '#0b0c0e',
  sonicWorkshopWarmColorMode: 'cover',
  sonicWorkshopWarmColor: '#d9dde3',
  sonicWorkshopCoolColorMode: 'custom',
  sonicWorkshopCoolColor: '#ffffff',
  sonicWorkshopRippleColorMode: 'cover',
  sonicWorkshopRippleColor: '#ffffff',
  sonicWorkshopPeakColorMode: 'cover',
  sonicWorkshopPeakColor: '#f2f5f8',
  particleLyrics: true,    // v7.2: 粒子歌词
  backCover: false,        // 旧的封面背面粒子层关闭；浮空粒子层会跟随封面翻转
  shelf: 'side',
  shelfPinnedOpen: false,
  shelfCameraMode: 'dynamic',
  shelfPresence: 'auto',
  shelfShowPodcasts: false,
  shelfMergeCollections: true,
  shelfSize: 0.92,
  shelfOffsetX: -0.34,
  shelfOffsetY: -0.2,
  shelfOffsetZ: 0.12,
  shelfAngleY: -11,
  shelfAngleYManual: true,
  shelfOpacity: 1,
  shelfBgOpacity: 0.79,
  shelfAccentColor: '#ffffff',
  shelfDetailOffsetX: 0,
  shelfDetailOffsetY: 0,
  shelfDetailOffsetZ: 0,
  shelfDetailScale: 1.35,
  shelfDetailAngleX: 0,
  shelfDetailAngleY: -13,
  shelfDetailRowGap: 1,
  shelfDetailOpenDuration: 0.6,
  shelfDetailCloseDuration: 0.18,
  shelfDetailRowDuration: 0.72,
  shelfDetailIntroStrength: 1,
  shelfDetailParallax: 1,
  shelfSummonOpenDuration: 0.91,
  shelfSummonCloseDuration: 0.46,
  shelfSummonSlide: 1.9,
  shelfSummonStagger: 1,
  shelfSummonScale: 1,
  shelfSummonParallax: 1,
  shelfCameraEnterSpeed: 0.24,
  shelfCameraExitSpeed: 0.24,
  performanceBackground: 'release',
  // 默认从 eco 提到 balanced：eco 档下粒子预算系数只有 0.28（见 12-particle-budget.js），
  // 首启动就比上游少七成粒子，看起来像"粒子坏了"而不是"省电档"。balanced 是安全的中档。
  // Raised from eco to balanced: at eco the particle budget factor is only 0.28 (see
  // 12-particle-budget.js), so a fresh install draws roughly a quarter of the population and reads
  // as broken rather than power-saving. balanced is the safe middle tier.
  performanceQuality: 'balanced',
  foregroundFpsMode: 'vsync',
  memoryAutoTrimApp: true,
  memoryAutoTrimOnBackground: true,
  memoryAutoSystemTrim: true,
  memorySystemAutoElevate: false,
  memorySystemIntervalMin: 30,
  memorySystemThresholdPercent: 78,
  memorySystemMask: 29,
  memorySafetyRevision: 4,
  liveBackgroundKeep: false,
  // 自动节奏分析：默认关闭。开启后播放时自动分析节拍生成谱面（供视觉与电影镜头同步）；
  // 关闭则不自动分析，已有谱面缓存（含手动在「本地节奏分析」里分析过的）仍然照用。
  // Automatic beat analysis defaults to off: when on, playback analyses beats into a chart for the
  // visuals and cinema camera; when off nothing is analysed, while existing charts (including ones
  // produced by the manual local-beat modal) are still consumed.
  beatAnalysis: false,
  cam: 'off',
  gesturePlayerActions: true,
  gestureHandOverlay: true,
  gestureSensitivity: 'balanced',
});

/** 状态键名（bridge-state 按它生成 window 访问器；当前只有整对象 fx 一个键）。 */
export const FX_STATE_KEYS = Object.freeze(['fx']);

// 视觉预设存档的 schema 版本与编号上限（原 00-core-stores.js 的顶层常量，随 fx 域收口）。
// 预设编号：0~8 为内置画面，9~12 为 premium 视觉，13=无尽公路。
// 改 MAX_VISUAL_PRESET_INDEX 前先确认 presetMeta 与 presetIcons 同步，否则存档里的 preset 会被夹到错的档位。
export const VISUAL_PRESET_SCHEMA = 'skull-preset-v2';
export const MAX_VISUAL_PRESET_INDEX = 13;

const state = { fx: null };
const stateListeners = new Set();
const changeListeners = new Set();

/** 一份全新的默认 fx（测试 / 重置用，不与模块单例共享引用）。 */
export function createFxState() {
  return { fx: Object.assign({}, FX_DEFAULTS) };
}

/** 运行时单例：{ fx }（fx 在 classic 06 求值时由 initStoreFx() 写入）。 */
export function getFxState() {
  return state;
}

/** 当前 fx 对象（未初始化时为 null）。 */
export function getFx() {
  return state.fx;
}

/**
 * 整体替换 fx（对应 classic 的 `fx = Object.assign(...)`）。
 * @param {Record<string, unknown>} next
 */
export function setFx(next) {
  patchFx({ fx: next });
}

/**
 * 唯一写入口：与直接赋值语义一致（同步生效），并通知状态订阅者。
 * @param {Record<string, unknown>} patch
 */
export function patchFx(patch) {
  const changed = Object.keys(patch);
  Object.assign(state, patch);
  for (const fn of stateListeners) fn(state, changed);
}

/**
 * 订阅状态整体替换（不是属性级修改）。
 * @param {(state: Record<string, unknown>, changed: string[]) => void} fn
 * @param {{ addEventListener?: Function }} [signal]
 * @returns {() => void}
 */
export function subscribeFx(fn, signal) {
  stateListeners.add(fn);
  const off = () => { stateListeners.delete(fn); };
  if (signal && typeof signal.addEventListener === 'function') {
    signal.addEventListener('abort', off, { once: true });
  }
  return off;
}

/**
 * 通知某个 fx 键值已变（属性级修改不做拦截，由写入口显式调用）。
 * @param {string} key 变更的字段名；整对象重置用 '*'。
 * @param {unknown} [detail] 可选的附加信息（如来源 reason）。
 */
export function emitFxChanged(key, detail) {
  for (const fn of changeListeners) fn(state.fx, String(key), detail);
}

/**
 * 订阅 fx 键值变化（由 emitFxChanged 触发）。
 * @param {(fx: Record<string, unknown> | null, key: string, detail?: unknown) => void} fn
 * @param {{ addEventListener?: Function }} [signal]
 * @returns {() => void}
 */
export function subscribeFxChanged(fn, signal) {
  changeListeners.add(fn);
  const off = () => { changeListeners.delete(fn); };
  if (signal && typeof signal.addEventListener === 'function') {
    signal.addEventListener('abort', off, { once: true });
  }
  return off;
}
