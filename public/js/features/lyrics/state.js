// 歌词渲染共享状态（原 02-visual/12-lyrics-row-layers.js 的 7 个顶层 var +
// 14-stage-lyrics-rendering.js 的 20 个顶层 var 收拢到 S 上）。
//
// 拆自 Phase 3 第 5 项「歌词渲染」：跨模块读写一律经 S.xxx；classic 侧仍按裸名读写的两个状态
// （stageLyricPrewarm / stageLyricTrackCache）由 js/legacy/bridge.js 挂成 window 访问器转发到 S。
// 几个 window.__mineradioLyric*Stats / __sonnetLastError 调试钩子也落在 S 上（bridge 挂只读 getter）。
export const S = {
  lyricReadabilityLightColor: null,
  lyricReadabilityDarkColor: null,
  lyricReadabilityMixColor: null,
  lyricViewportFitLeft: typeof THREE !== 'undefined' ? new THREE.Vector3() : null,
  lyricViewportFitRight: typeof THREE !== 'undefined' ? new THREE.Vector3() : null,
  lyricRenderUploadFrameBudget: { frame: 0, remaining: 1, consumed: 0, maxConsumed: 0 },
  lyricQualityState: {
    queue: [],
    timer: 0,
    idle: 0,
    generation: 1,
    residents: [],
    bytes: 0,
    lastBuildMs: 0,
    frameCandidates: [],
    frameCommits: [],
    selectionFrame: 0,
    deferFinalize: false,
    transitionBudgetUntil: 0,
    transitionBaseBytes: 0
  },
  stageLyricPrewarm: { timer: 0, workTimer: 0, workRaf: 0, build: null, mesh: null, key: '', token: 0, targetIndex: null, lightweight: false, dueAt: 0 },
  stageLyricSingleLinePrewarm: { items: {}, order: [], max: 10 },
  stageLyricWarmup: { until: 0, reason: '' },
  stageLyricRestoreWarmup: { time: 0, token: 0, until: 0, reason: '' },
  stageLyricFullTrackWarmupTimer: 0,
  stageLyricFullTrackWarmupTargetAt: 0,
  stageLyricFullTrackWarmupIdle: 0,
  stageLyricPlaybackWarmupLastAt: 0,
  stageLyricPlaybackWarmupLastIndex: -1,
  stageLyricResumeWarmupLastAt: 0,
  stageLyricResumeWarmupLastIndex: -1,
  stageLyricResumeUpgradeDeferUntil: 0,
  stageLyricLightweightUpgradeLastAt: 0,
  stageLyricTextLoadCache: { key: '', info: null },
  stageLyricTrackSwitchBootstrapUntil: 0,
  stageLyricResidentBuild: { job: null, timer: 0, raf: 0, token: 0 },
  stageLyricResidentDemand: { timer: 0, mesh: null, targetIndex: -1, options: null },
  stageLyricTrackGeneration: 0,
  lyricKaraokeMeasureCanvas: null,
  stageLyricTrackCache: { key: '', entries: null, lineMap: null, start: 0, end: -1 },

  // 调试 / QA 钩子（原直接写 window.__mineradioLyric*Stats 与 window.__sonnetLastError）：
  // 这里只存值，window 上的同名只读 getter 由 legacy/bridge.js 挂。
  lyricQualityStats: null,
  lyricUploadBudgetStats: null,
  lyricBuildStats: null,
  lyricResidentStats: null,
  sonnetLastError: '',
};
