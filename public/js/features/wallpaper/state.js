// 壁纸引擎（Wallpaper Engine）共享状态与常量（期 5 / 方案 02 Phase 3 第 2 项）。
//
// 由 public/js/modules/07-fx/03-wallpaper-engine-library.js 拆分而来：
//   - W：原来 58 个 classic 顶层可变 var（轮询/捕获/宿主/事件簿记）。各模块统一读写 W.<name>；
//     其中 4 个仍被 classic 模块按裸名读的字段（selection / rotationSet / rotationConfig /
//     nativeSessionId）由 index.js 挂 window 访问器转发到 W。
//   - 常量：WALLPAPER_ENGINE_* 的存储键、超时与阈值，语义与拆分前逐字一致。
//   - 默认值只做占位；需要读 localStorage 的 6 个字段在 persist.js 的 initWallpaperState() 里装配。
//
// 本模块不碰 DOM、不碰存储，可在 Node 里直接 import（test-esm-modules.mjs 会断言）。


export const WALLPAPER_ENGINE_SELECTION_STORE_KEY = 'mineradio-wallpaper-engine-selection-v1';
export const WALLPAPER_ENGINE_HIDDEN_STORE_KEY = 'mineradio-wallpaper-engine-hidden-v1';
export const WALLPAPER_ENGINE_FAVORITE_STORE_KEY = 'mineradio-wallpaper-engine-favorites-v1';
export const WALLPAPER_ENGINE_AUDIO_MUTED_STORE_KEY = 'mineradio-wallpaper-engine-audio-muted-v1';
export const WALLPAPER_ENGINE_NATIVE_AUTO_RETRY_DELAY_MS = 1200;
export const WALLPAPER_ENGINE_SWITCH_FADE_MS = 440;
export const WALLPAPER_ENGINE_RENDER_BATCH = 240;
export const WALLPAPER_ENGINE_PREPARED_STREAM_TTL_MS = 12000;
export const WALLPAPER_ENGINE_FIRST_FRAME_TIMEOUT_MS = 8000;
export const WALLPAPER_ENGINE_FREEZE_FADE_MS = 180;
export const WALLPAPER_ENGINE_HOST_RECOVERY_MAX_ATTEMPTS = 3;
export const WALLPAPER_ENGINE_POINTER_ACTIVITY_INTERVAL_MS = 8;
// 旧版把 1.08 硬编码成默认缩放：从没动过滑杆的用户也会被无条件放大 8%，壁纸表面永远多
// 一次重采样（发虚）并裁掉一圈取景。滑杆下限本来就是 1，平移所需的余量由 DWM 侧的
// automaticOverscan 在位置真正偏移时才补，所以默认值应当是 1（1:1，不重采样）。
// 只迁移"恰好停在旧默认值"的记录；用户真正选过的其它数值一律保留。
// The legacy default of 1.08 forced an unconditional 8% upscale on every wallpaper.
// The 1x scale slider floor already means "no zoom", and the DWM side only grows the
// overscan once the position actually moves, so the default becomes exactly 1x.
// Only records still sitting on the old default are migrated; real user values stay.
export const WALLPAPER_ENGINE_DEFAULT_SCALE = 1;
export const WALLPAPER_ENGINE_LEGACY_DEFAULT_SCALE = 1.08;
export const WALLPAPER_ENGINE_SCALE_MIGRATION_KEY = 'mineradio.wallpaperEngine.scaleUnzoomMigrated.v1';
// ── 壁纸轮换（P3-1，移植自二改版 2.1.3 的壁纸库集合轮换）────────────────────────────
// 二改版把「切歌自动换壁纸」换成了「集合 + 固定间隔」的显式轮换。4.x 原本没有切歌自动换壁纸的
// 逻辑（全仓只有用户点选激活 / 重试 / 退出整桌模式恢复会调用 applyWallpaperEngineBackground），
// 所以这里只新增定时轮换，不改任何播放 / 切歌链路。
// 4.x 适配点：
//   1. 切换复用本文件的安静链路 applyWallpaperEngineBackground(item, true)——与手动点选激活同一套
//      原生 WPE 会话（stop_previous_session / 用户属性 / 静音 / 圆角 / DWM·capture 双模式），不关闭库、
//      不弹 toast；selection 保留视觉字段（缩放/位置/透明度）。
//   2. 整桌模式（desktopBackdropUsesDesktopWallpaper）下不拉起 WE 窗口：本轮直接跳过；主窗不可见
//      （最小化/托盘）或隐藏时也跳过（与二改版相同的保守行为）。
//   3. 燃烧过渡（P3-2）在 4.x 是独立覆盖层窗口（window.MineradioWpeBurn，由 04b-wpe-burn.js 提供）。
//      这里只按契约调用：prepare({durationMs})（最多等 600ms，reject / 超时 / 不存在都继续切）→ 原切换
//      → 等新层 wallpaperEngineLayerReady / Failed（上限 4.5s）→ reveal()。helper 不存在时完全走
//      原来的同步直切、不产生任何额外等待。
export const WALLPAPER_ENGINE_ROTATION_SET_STORE_KEY = 'mineradio-we-rotation-set-v1';
export const WALLPAPER_ENGINE_ROTATION_CONFIG_STORE_KEY = 'mineradio-we-rotation-config-v1';
export const WALLPAPER_ENGINE_ROTATION_INTERVAL_MIN = 1;
export const WALLPAPER_ENGINE_ROTATION_INTERVAL_MAX = 240;
export const WALLPAPER_ENGINE_ROTATION_DEFAULT_INTERVAL_MINUTES = 15;
export const WALLPAPER_ENGINE_ROTATION_BURN_DURATION_MS = 700;
export const WALLPAPER_ENGINE_ROTATION_BURN_PREPARE_TIMEOUT_MS = 600;
export const WALLPAPER_ENGINE_ROTATION_LAYER_SETTLE_TIMEOUT_MS = 4500;
export const WALLPAPER_ENGINE_ROTATION_BURN_REVEAL_TIMEOUT_MS = 4000;

// 原 07-fx/03-wallpaper-engine-library.js 顶层可变 var，按拆分前顺序集中到此处。
export const W = {
  wallpaperEngineProjects: [],
  wallpaperEngineLibrarySnapshot: null,
  wallpaperEngineMediaToken: '',
  wallpaperEngineLibraryBusy: false,
  wallpaperEngineLayerToken: 0,
  wallpaperEnginePreviewObserver: null,
  wallpaperEngineSearchRenderTimer: 0,
  wallpaperEnginePreviewScrollTimer: 0,
  wallpaperEngineSwitchTimer: 0,
  wallpaperEngineWarmupTimer: 0,
  wallpaperEngineVideoRetryTimer: 0,
  wallpaperEngineFirstFrameWait: null,
  wallpaperEngineCaptureStream: null,
  wallpaperEnginePreparedCaptureStreams: new Map(),
  wallpaperEngineGlassCaptureStream: null,
  wallpaperEnginePreparedGlassCaptureStreams: new Map(),
  wallpaperEngineGlassCaptureToken: 0,
  wallpaperEngineGlassCaptureRetryTimer: 0,
  wallpaperEngineGlassCaptureRetryAttempt: 0,
  wallpaperEngineCaptureMode: '',
  // 捕获渲染的"这一轮已回退过"标记：失败一次就退回原生，别在 5 秒一圈的重启里死循环。
  // One-shot fallback flag: after a capture failure this round, go native instead of looping.
  wallpaperEngineCaptureRenderFallback: false,
  wallpaperEngineNativeSessionId: '',
  wallpaperEngineHostBoundsRestartTimer: 0,
  wallpaperEngineHostBoundsUnsubscribe: null,
  wallpaperEngineHostBoundsPreparing: false,
  // 主进程在最小化时发来 hold：本次隐藏不拆台，原生表面保持原样渲染。渲染进程必须跳过自己的
  // visibilitychange 拆台，否则会把刚保留的会话停掉，恢复时只能整轮重启。
  // Main sends `hold` for a minimize: the native surface stays alive, so the renderer must skip its
  // own visibilitychange teardown or the restore can only restart the whole Scene.
  wallpaperEngineHostResidentHold: false,
  wallpaperEngineDesktopPreviewActive: false,
  wallpaperEngineDesktopPreviewUsesAsset: false,
  wallpaperEngineHostRecoveryInFlight: false,
  wallpaperEngineHostRecoveryAttempt: 0,
  wallpaperEngineHostRecoveryRetryTimer: 0,
  wallpaperEngineFreezeReleaseTimer: 0,
  wallpaperEngineFreezeGeneration: 0,
  wallpaperEngineFreezeVisible: false,
  wallpaperEngineCaptureViewportScaleX: 1,
  wallpaperEngineCaptureViewportScaleY: 1,
  wallpaperEnginePointerActivityTimer: 0,
  wallpaperEnginePointerActivityLastSentAt: 0,
  wallpaperEnginePointerActivityLatestX: 32768,
  wallpaperEnginePointerActivityLatestY: 32768,
  wallpaperEnginePointerActivityHasPoint: false,
  wallpaperEngineRenderLimit: 240,
  wallpaperEngineRuntimeError: '',
  // 原生实时运行失败后的自动补试：只在"关窗还在收尾"这类瞬态失败上补一次，避免用户
  // 什么都不做就掉到封面图。计数在用户主动激活和真正跑起来时清零。
  // One automatic re-attempt after a transient native failure (a pop-out still tearing down),
  // so a single hiccup does not drop the user onto the cover art. The counter resets on an
  // explicit activation and whenever the native scene actually comes up.
  wallpaperEngineNativeAutoRetryTimer: 0,
  wallpaperEngineNativeAutoRetryUsed: 0,
  // 视频壁纸的内置 <video> 解码失败后改交给 WE 引擎，只升级一次：引擎再失败就走项目预览，
  // 不能来回换播放器把界面拖进死循环。
  // A failed built-in <video> decode upgrades to the WE engine exactly once; if the engine
  // fails too we fall back to the project preview instead of ping-ponging between players.
  wallpaperEngineMediaNativeFallbackUsed: 0,
  wallpaperEngineProjectDetailsId: '',
  wallpaperEngineVisualSettingsTimer: 0,
  hiddenWallpaperEngineIds: new Set(),
  favoriteWallpaperEngineIds: new Set(),
  // 「静音壁纸」按壁纸 id 分别记住，缺省为 true（静音）。关闭（false）才允许该壁纸出声。
  // Per-wallpaper audio preference. Missing means muted (true), preserving the old default.
  wallpaperEngineAudioMutedPreferences: {},
  wallpaperEngineSelection: null,
  // Win10 上玻璃采样一旦真的建立捕获流，系统必然给被捕获窗口画一圈黄框。手动切换开关时已经
  // 提示过一次，但"存档里开着、用户早已忘记"的情况不会经过那条路径：壁纸每次启动都会默默
  // 重建捕获流，黄框看起来就像凭空出现的。这里在真正调度采样前补一次提醒，每个会话只提醒
  // 一次，避免每次重开壁纸都弹。
  // On Win10 the glass sampler always paints the system capture border once a capture stream is
  // really up. Toggling the setting already warns once, but a value stored long ago never goes
  // through that path: the border then looks like it appeared out of nowhere. Remind once per
  // session, right before the capture is scheduled.
  wallpaperEngineGlassBorderNotified: false,
  // 与二改版一致：set store 是 JSON 数组；config store 是 {enabled, intervalMinutes}。
  // archive-ext（07-fx/00-preset-archive-data.js）按运行时全局名直接读写下面两个变量。
  wallpaperEngineRotationSet: new Set(),
  wallpaperEngineRotationConfig: null,
  wallpaperEngineRotationIntervalTimer: 0,
  wallpaperEngineRotationSwitching: false,
  wallpaperEngineLayerSettleWaiters: [],
};
