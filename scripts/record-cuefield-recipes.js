#!/usr/bin/env node
'use strict';

// 第六十七刀：配方层录制器（recipe-planner / lyric-link / transition-artifact）。
//
// 上游是真实调用链：先给 6 首歌造接近真实 cue profile 形状的 from/to
// （bpm / duration / bars / windows / downbeats / gridQuality / candidates / cuePoints /
// musicalProfile），每首构造 anchors（含出点/入点多种组合与 overlapClass），
// 然后 `buildSafetyTimelineForAnchors` → `measureTimelineWindow` → `planRecipeCandidates`
// 三步都录制；再覆盖 lyric-link 的匹配/不匹配/空歌词/后缀/碰撞，以及
// transition-artifact 的 normal / 缺字段 / cleanBoundary / cadenceFallback /
// 超长 timeline 裁剪 / stableJson id / verify 成功与失败。
//
// 每个用例一行：`{ name, fn, args, outputs }`
//   - `fn` 是原版 JS 的导出函数名；
//   - `args` 是该函数的实参（多参数函数用命名对象承载）：**键缺失** = 传 `undefined`
//     （JS 缺省参数生效），键存在但为 `null` = 显式传 `null`；两者语义不同时依赖这个区别；
//   - `outputs` 是函数返回值的 JSON 形态（`JSON.stringify`，Infinity/NaN 落成 `null`，
//     `undefined` 属性被丢弃 —— 与 Rust 侧 `json_number`/`Option::None` 的约定一致）。
//
// 不重算时间、不用随机数、不用当前时间：同一份 JS 源码重复跑必须逐字节相同。

const fs = require('fs');
const path = require('path');

const {
  buildSafetyTimelineForAnchors,
  measureTimelineWindow,
  planRecipeCandidates,
} = require('../cuefield/recipe-planner.js');
const { scoreLyricLink } = require('../cuefield/lyric-link.js');
const {
  buildTransitionArtifact,
  computeTransitionArtifactId,
  verifyTransitionArtifact,
} = require('../cuefield/transition-artifact.js');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates/mineradio-core/tests/fixtures/cuefield-recipes.jsonl',
);

// ---------------------------------------------------------------------------
// 造数：接近真实 cue profile 形状的歌曲
// ---------------------------------------------------------------------------

const WINDOW_KEYS = ['energy', 'low', 'body', 'snap'];

function makeSong(spec) {
  const {
    bpm,
    duration,
    energy = 0.5,
    low = 0.45,
    body = 0.5,
    snap = 0.5,
    musicalProfile = null,
    candidates = [],
    outroStart,
    introStart,
    firstStrongDownbeat,
    gridStep = 0.5,
    downbeatConfidence = 0.9,
    beatStability = 0.9,
    timingStability = 0.95,
  } = spec;
  const barLength = (60 / bpm) * 4;
  const bars = [];
  for (let start = 0; start + barLength <= duration + 1e-9; start += barLength) {
    bars.push({
      start,
      end: start + barLength,
      energy,
      low,
      body,
      snap,
      beatStability,
    });
  }
  const windows = { energy: [], low: [], body: [], snap: [] };
  for (let start = 0; start < duration; start += 8) {
    const end = Math.min(duration, start + 8);
    windows.energy.push({ start, end, value: energy });
    windows.low.push({ start, end, value: low });
    windows.body.push({ start, end, value: body });
    windows.snap.push({ start, end, value: snap });
  }
  const downbeats = [];
  for (let time = 0; time < duration; time += barLength * 4) {
    downbeats.push({ time, confidence: downbeatConfidence });
  }
  return {
    bpm,
    duration,
    gridStep,
    bars,
    windows,
    downbeats,
    gridQuality: {
      downbeatConfidence,
      beatStability,
      downbeatCount: downbeats.length,
      timingStability,
    },
    ...(musicalProfile ? { musicalProfile } : {}),
    candidates,
    cuePoints: { outroStart, introStart, firstStrongDownbeat },
  };
}

function compatibleProfile(root, mode) {
  return {
    confidence: 0.86,
    noteCount: 48,
    key: { root, mode },
    pitchClassProfile: [0.4, 0, 0.2, 0.1, 0.3, 0.05, 0.2, 0.35, 0.1, 0.25, 0.05, 0.1],
    intervalProfile: [0.2, 0.35, 0.1, 0.3, 0.15, 0.25, 0.05, 0.2, 0.1, 0.3, 0.15, 0.05],
  };
}

function clashingProfile(root, mode) {
  return {
    confidence: 0.8,
    noteCount: 32,
    key: { root, mode },
    pitchClassProfile: [0, 0, 0, 0, 0, 0.5, 0, 0, 0, 0, 0, 0.4],
    intervalProfile: [0, 0, 0, 0, 0.5, 0, 0, 0, 0, 0, 0, 0.4],
  };
}

const NIGHT_DRIVE = makeSong({
  bpm: 120,
  duration: 240,
  energy: 0.48,
  low: 0.5,
  body: 0.55,
  snap: 0.4,
  musicalProfile: compatibleProfile(8, 'minor'),
  outroStart: 220,
  introStart: 2,
  firstStrongDownbeat: 32,
  candidates: [
    { time: 224, role: 'exit', type: 'release', source: 'structure', confidence: 0.86 },
    { time: 4, role: 'entry', type: 'intro', source: 'structure', confidence: 0.8 },
    { time: 64, role: 'entry', type: 'chorus', source: 'structure', confidence: 0.72 },
  ],
});

const PEAK_HOUR = makeSong({
  bpm: 122,
  duration: 210,
  energy: 0.72,
  low: 0.6,
  body: 0.62,
  snap: 0.58,
  musicalProfile: compatibleProfile(8, 'minor'),
  outroStart: 190,
  introStart: 2,
  firstStrongDownbeat: 64,
  candidates: [
    { time: 192, role: 'exit', type: 'outro', source: 'structure', confidence: 0.82 },
    { time: 4, role: 'entry', type: 'intro', source: 'structure', confidence: 0.78 },
    { time: 64, role: 'entry', type: 'hook', source: 'structure', confidence: 0.9 },
  ],
});

const WARM_SUNSET = makeSong({
  bpm: 100,
  duration: 260,
  energy: 0.62,
  low: 0.42,
  body: 0.48,
  snap: 0.55,
  musicalProfile: clashingProfile(3, 'major'),
  outroStart: 240,
  introStart: 6,
  firstStrongDownbeat: 48,
  candidates: [
    { time: 240, role: 'exit', type: 'release', source: 'structure', confidence: 0.8 },
    { time: 8, role: 'entry', type: 'intro', source: 'structure', confidence: 0.7 },
    { time: 48, role: 'entry', type: 'drop', source: 'structure', confidence: 0.74 },
  ],
});

const WAREHOUSE = makeSong({
  bpm: 140,
  duration: 300,
  energy: 0.55,
  low: 0.62,
  body: 0.45,
  snap: 0.7,
  outroStart: 288,
  introStart: 8,
  firstStrongDownbeat: 48,
  candidates: [
    { time: 288, role: 'exit', type: 'phrase-boundary', source: 'structure', confidence: 0.76 },
    { time: 8, role: 'entry', type: 'intro', source: 'structure', confidence: 0.66 },
  ],
});

const MELODIC_BRIDGE = makeSong({
  bpm: 124,
  duration: 224,
  energy: 0.68,
  low: 0.46,
  body: 0.58,
  snap: 0.52,
  musicalProfile: compatibleProfile(8, 'minor'),
  outroStart: 208,
  introStart: 4,
  firstStrongDownbeat: 64,
  candidates: [
    { time: 208, role: 'exit', type: 'natural-tail', source: 'structure', confidence: 0.84 },
    { time: 64, role: 'entry', type: 'hook', source: 'structure', confidence: 0.92 },
    { time: 96, role: 'entry', type: 'chorus', source: 'structure', confidence: 0.8 },
  ],
});

const SPARSE_AMBIENT = makeSong({
  bpm: 90,
  duration: 360,
  energy: 0.3,
  low: 0.3,
  body: 0.36,
  snap: 0.28,
  outroStart: 348,
  introStart: 16,
  firstStrongDownbeat: 96,
  candidates: [
    { time: 348, role: 'exit', type: 'outro', source: 'structure', confidence: 0.72 },
    { time: 16, role: 'entry', type: 'intro', source: 'structure', confidence: 0.68 },
  ],
});

// 每首歌的一组 anchors 组合（出点/入点/保护点），串成真实链路。
const ANCHOR_SETS = [
  {
    name: 'night-drive',
    anchors: { bLandingAt: 64, overlapClass: 'long', overlapDuration: 10.5 },
  },
  {
    name: 'peak-hour',
    anchors: { bLandingAt: 64, overlapClass: 'medium', overlapDuration: 5.6 },
  },
  {
    name: 'warm-sunset',
    anchors: { bLandingAt: 48, overlapClass: 'short', overlapDuration: 3.4 },
  },
  {
    name: 'warehouse',
    anchors: { bLandingAt: 48, overlapClass: 'long' },
  },
  {
    name: 'melodic-bridge',
    anchors: { bLandingAt: 64, overlapClass: 'medium', overlapDuration: '4.2' },
  },
  {
    name: 'sparse-ambient',
    anchors: { bLandingAt: 96, overlapClass: 'short', overlapDuration: 0 },
  },
  {
    name: 'no-anchor',
    anchors: {},
  },
];

// 真实链路：每首歌的 anchors → safety timeline → measure（默认阈值）→ plan。
const CHAINS = [
  {
    name: 'night-drive → peak-hour',
    anchors: ANCHOR_SETS[0].anchors,
    from: NIGHT_DRIVE,
    to: PEAK_HOUR,
    opts: {},
  },
  {
    name: 'night-drive → melodic-bridge (structure-mix magic)',
    anchors: ANCHOR_SETS[4].anchors,
    from: NIGHT_DRIVE,
    to: MELODIC_BRIDGE,
    opts: {
      sectionChoice: {
        entry: {
          time: 64,
          type: 'hook',
          source: 'structure',
          confidence: 0.9,
          resolvesTo: { time: 64 },
        },
        exit: { time: 224, type: 'release', source: 'structure', confidence: 0.84 },
      },
      evaluation: { tier: 'magic', risks: [] },
      routePolicy: { route: 'structure-mix' },
    },
  },
  {
    name: 'warm-sunset → peak-hour (reject tier)',
    anchors: ANCHOR_SETS[1].anchors,
    from: WARM_SUNSET,
    to: PEAK_HOUR,
    opts: {
      sectionChoice: {
        entry: { time: 8, type: 'intro', source: 'fallback', confidence: 0.2 },
        exit: { time: 240, type: 'release', source: 'structure', confidence: 0.8 },
      },
      evaluation: { tier: 'reject', risks: ['directionality mismatch'] },
    },
  },
  {
    name: 'warehouse → warm-sunset (late-contrast-rise)',
    anchors: ANCHOR_SETS[3].anchors,
    from: WAREHOUSE,
    to: WARM_SUNSET,
    opts: {
      sectionChoice: {
        entry: { time: 48, type: 'drop', source: 'structure', confidence: 0.8 },
        exit: { time: 288, type: 'phrase-boundary', source: 'structure', confidence: 0.76 },
      },
      evaluation: { tier: 'weak', risks: [] },
      routePolicy: { route: 'late-contrast-rise' },
    },
  },
  {
    name: 'night-drive → peak-hour (clean-boundary-handoff)',
    anchors: ANCHOR_SETS[0].anchors,
    from: NIGHT_DRIVE,
    to: PEAK_HOUR,
    opts: {
      sectionChoice: {
        entry: {
          time: 4,
          type: 'intro',
          source: 'structure',
          confidence: 0.8,
          playFrom: 4,
          resolvesTo: { time: 4 },
        },
        exit: { time: 224, type: 'natural-tail', source: 'structure', confidence: 0.8 },
      },
      evaluation: { tier: 'strong', risks: [] },
      routePolicy: { route: 'clean-boundary-handoff' },
    },
  },
  {
    name: 'peak-hour → warehouse (terminal-rescue)',
    anchors: ANCHOR_SETS[2].anchors,
    from: PEAK_HOUR,
    to: WAREHOUSE,
    opts: {
      sectionChoice: {
        entry: { time: 48, type: 'hook', source: 'structure', confidence: 0.9 },
        exit: { time: 192, type: 'outro', source: 'structure', confidence: 0.82 },
      },
      evaluation: { tier: 'weak', risks: ['vocal collision'] },
      routePolicy: { route: 'terminal-rescue' },
    },
  },
];

const EXTRA_RECIPE_CASES = [
  {
    name: 'melodic-bridge → peak-hour (tease-roll cooldown)',
    fn: 'planRecipeCandidates',
    args: {
      from: MELODIC_BRIDGE,
      to: PEAK_HOUR,
      opts: {
        sectionChoice: {
          entry: { time: 64, type: 'hook', source: 'structure', confidence: 0.9 },
          exit: { time: 208, type: 'natural-tail', source: 'structure', confidence: 0.84 },
        },
        evaluation: { tier: 'magic', risks: [] },
        routePolicy: { route: 'structure-mix' },
        recentRecipes: ['tease-roll-double-drop', 'harmonic-double-drop'],
      },
    },
  },
  {
    name: 'sparse-ambient → peak-hour (wide tempo gap)',
    fn: 'planRecipeCandidates',
    args: {
      from: SPARSE_AMBIENT,
      to: PEAK_HOUR,
      opts: {
        sectionChoice: {
          entry: { time: 64, type: 'hook', source: 'structure', confidence: 0.9 },
          exit: { time: 348, type: 'outro', source: 'structure', confidence: 0.72 },
        },
        evaluation: { tier: 'strong', risks: [] },
      },
    },
  },
  {
    name: 'minimal profiles (all optional fields missing)',
    fn: 'planRecipeCandidates',
    args: {
      from: { duration: 180, bpm: 120 },
      to: { duration: 200, bpm: 118 },
      opts: {},
    },
  },
];

// ---------------------------------------------------------------------------
// 构造用例
// ---------------------------------------------------------------------------

function recipeChainCases() {
  const cases = [];
  for (const chain of CHAINS) {
    const safety = buildSafetyTimelineForAnchors(chain.anchors);
    cases.push({
      name: `${chain.name} · safety timeline`,
      fn: 'buildSafetyTimelineForAnchors',
      args: chain.anchors,
      outputs: safety,
    });
    cases.push({
      name: `${chain.name} · measure safety window`,
      fn: 'measureTimelineWindow',
      args: { timeline: safety.timeline },
      outputs: measureTimelineWindow(safety.timeline),
    });
    const plan = planRecipeCandidates(chain.from, chain.to, chain.opts);
    cases.push({
      name: `${chain.name} · plan`,
      fn: 'planRecipeCandidates',
      args: { from: chain.from, to: chain.to, opts: chain.opts },
      outputs: plan,
    });
    cases.push({
      name: `${chain.name} · measure chosen timeline`,
      fn: 'measureTimelineWindow',
      args: { timeline: plan.chosen.timeline, threshold: 0.12 },
      outputs: measureTimelineWindow(plan.chosen.timeline, 0.12),
    });
  }
  return cases;
}

function measureEdgeCases() {
  const timeline = [
    { t: -4, deck: 'B', op: 'play', at: 10, volume: 0 },
    { t: -4, deck: 'B', op: 'volume', value: 1, duration: 3200 },
    { t: -0.8, deck: 'A', op: 'volume', value: 0, duration: 800, curve: 'equal-power-out' },
    { t: 0.6, deck: 'B', op: 'handoff' },
  ];
  return [
    {
      name: 'measure empty timeline',
      fn: 'measureTimelineWindow',
      args: { timeline: [] },
      outputs: measureTimelineWindow([]),
    },
    {
      name: 'measure handoff without t (Number(undefined))',
      fn: 'measureTimelineWindow',
      args: { timeline: timeline.map((action) => ({ ...action })).concat([{ deck: 'B', op: 'handoff' }]) },
      outputs: null,
    },
    {
      name: 'measure handoff t null (Number(null) = 0)',
      fn: 'measureTimelineWindow',
      args: {
        timeline: [
          { t: -2, deck: 'B', op: 'play', at: 4, volume: 1 },
          { t: -2, deck: 'A', op: 'volume', value: 0.2, duration: 2000 },
          { t: null, deck: 'B', op: 'handoff' },
        ],
      },
      outputs: null,
    },
    {
      name: 'measure explicit threshold 0.2',
      fn: 'measureTimelineWindow',
      args: { timeline, threshold: 0.2 },
      outputs: measureTimelineWindow(timeline, 0.2),
    },
    {
      name: 'measure non-zero handoffOffset',
      fn: 'measureTimelineWindow',
      args: {
        timeline: [
          { t: -3, deck: 'B', op: 'play', at: 20, volume: 1 },
          { t: 0, deck: 'A', op: 'volume', value: 0, duration: 3000 },
          { t: 2.5, deck: 'B', op: 'handoff' },
        ],
        threshold: 0.08,
      },
      outputs: measureTimelineWindow(
        [
          { t: -3, deck: 'B', op: 'play', at: 20, volume: 1 },
          { t: 0, deck: 'A', op: 'volume', value: 0, duration: 3000 },
          { t: 2.5, deck: 'B', op: 'handoff' },
        ],
        0.08,
      ),
    },
  ];
}

function lyricCases() {
  return [
    {
      name: 'lyric · token overlap',
      fn: 'scoreLyricLink',
      args: {
        options: {
          fromLines: [{ time: 100, text: 'we found love', normalized: 'we found love' }],
          toLines: [{ time: 10, text: 'find love tonight', normalized: 'find love tonight' }],
          climaxTime: 10,
          exitTime: 100,
        },
      },
      outputs: null,
    },
    {
      name: 'lyric · mismatch (no-link)',
      fn: 'scoreLyricLink',
      args: {
        options: {
          fromLines: [{ time: 100, text: 'we found love', normalized: 'we found love' }],
          toLines: [{ time: 10, text: 'cold machine', normalized: 'cold machine' }],
          climaxTime: 10,
          exitTime: 100,
        },
      },
      outputs: null,
    },
    {
      name: 'lyric · empty lyrics',
      fn: 'scoreLyricLink',
      args: { options: { fromLines: [], toLines: [], climaxTime: 5, exitTime: 90 } },
      outputs: null,
    },
    {
      name: 'lyric · call-response',
      fn: 'scoreLyricLink',
      args: {
        options: {
          fromLines: [{ time: 100, text: 'I will go' }],
          toLines: [{ time: 10, text: 'you know' }],
          climaxTime: 10,
          exitTime: 100,
        },
      },
      outputs: null,
    },
    {
      name: 'lyric · suffix link (tonight / midnight)',
      fn: 'scoreLyricLink',
      args: {
        options: {
          fromLines: [{ time: 100, text: 'tonight' }],
          toLines: [{ time: 10, text: 'midnight' }],
          climaxTime: 10,
          exitTime: 100,
        },
      },
      outputs: null,
    },
    {
      name: 'lyric · vocal collision',
      fn: 'scoreLyricLink',
      args: {
        options: {
          fromLines: [{ time: 100, text: 'we found love', normalized: 'we found love' }],
          toLines: [{ time: 10, text: 'find love tonight', normalized: 'find love tonight' }],
          climaxTime: 10,
          exitTime: 100,
          vocalOverlapSec: 2,
        },
      },
      outputs: null,
    },
    {
      name: 'lyric · string times and normalized fallback',
      fn: 'scoreLyricLink',
      args: {
        options: {
          fromLines: [{ time: '100', text: 'We Found Love' }],
          toLines: [{ time: '10', text: 'FIND LOVE' }],
          climaxTime: '10',
          exitTime: '100.5',
          vocalOverlapSec: '0',
        },
      },
      outputs: null,
    },
  ];
}

function action(overrides) {
  return { t: 0, deck: 'B', op: 'play', at: 0, volume: 0, ...overrides };
}

function artifactCases() {
  const from = {
    track: { key: 'track-a', title: 'Night Drive', artist: 'Nova', duration: 240 },
  };
  const to = {
    track: { id: 'track-b', title: 'Peak Hour', artist: 'Kite', duration: 210 },
  };
  const normalChosen = {
    recipe: 'harmonic-double-drop',
    transitionRecipe: 'harmonic-double-drop',
    policy: {
      route: 'structure-mix',
      level: 'magic',
      reasons: ['strong harmonic match', 'trusted grid'],
    },
    protectedUntil: 214.5,
    mixStart: -1.6,
    handoffAt: 0.6,
    entryTime: 64,
    timeline: [
      action({ t: -1.6, at: 62.4 }),
      action({ t: -1.3, op: 'volume', value: 0.82, duration: 900, curve: 'equal-power-in' }),
      action({ t: 0, deck: 'A', op: 'volume', value: 0, duration: 420, curve: 'equal-power-out' }),
      action({ t: 0.6, op: 'handoff' }),
    ],
  };
  const normal = buildTransitionArtifact({ from, to, chosen: normalChosen, version: { appVersion: '1.2.3', schemaVersion: 2 } });

  const longTimeline = [];
  for (let index = 0; index < 130; index += 1) {
    longTimeline.push({
      t: index * 0.1,
      deck: index % 2 === 0 ? 'B' : 'A',
      op: index % 7 === 0 ? 'volume' : 'bass',
      value: index % 7 === 0 ? 0.5 : 0.25,
      duration: index % 3 === 0 ? 120 : 0,
      curve: index % 5 === 0 ? 'linear' : 'equal-power-in',
      unknownKey: 'dropped',
    });
  }
  const fallbackTimeline = [
    {
      t: 0,
      deck: 'B',
      op: 'play',
      at: 10,
      fallbackTimeline: [
        { t: 1, deck: 'B', op: 'volume', value: 0.5, fallbackTimeline: [{ t: 2, deck: 'C', op: 'handoff', note: 'too deep' }] },
      ],
    },
  ];

  const cleanBoundaryChosen = {
    recipe: 'clean-boundary-handoff',
    transitionRecipe: 'clean-boundary-handoff',
    policy: { route: 'clean-boundary-handoff', level: 'strong', reasons: [] },
    protectedUntil: null,
    mixStart: 0,
    handoffAt: 0.5,
    entryTime: 4,
    timeline: [
      action({ t: -0.2, at: 4 }),
      action({ t: 0.2, op: 'volume', value: 1, duration: 120 }),
      action({ t: 0.5, op: 'handoff' }),
    ],
    cleanBoundary: {
      variant: 'a-tail-release',
      outgoingBoundaryType: 'natural-tail',
      incomingBoundaryType: 'intro',
      aDownbeatOffset: 0.013,
      bDownbeatOffset: null,
      landingError: -0.001,
      aOnlyTailDuration: 0.45,
      breathDuration: 0,
      actualTwoDeckOverlap: 0,
    },
  };

  const cadenceChosen = {
    recipe: 'safety-long-blend',
    policy: { route: 'terminal-rescue', level: 'weak', reasons: ['vocal collision', '', 'directionality mismatch', 'a', 'b', 'c'] },
    mixStart: -3.4,
    handoffAt: 0.6,
    timeline: [action({ t: -3.4, at: 20.6 }), action({ t: 0.6, op: 'handoff' })],
    cadenceFallback: {
      mode: 'audible-end',
      confidence: 0.42,
      reasons: ['container-end-unknown', 'b-source-early', '', 'x', 'y'],
      crossfadeDuration: 3.4,
      audibleEnd: 196.2,
      containerEnd: null,
      bSourceAt: 2,
      bPreRollDuration: 0.2,
    },
  };

  const tampered = { ...normal, mixStart: 99 };

  return [
    {
      name: 'artifact · normal',
      fn: 'buildTransitionArtifact',
      args: { from, to, chosen: normalChosen, version: { appVersion: '1.2.3', schemaVersion: 2 } },
      outputs: normal,
    },
    {
      name: 'artifact · missing from/to/version',
      fn: 'buildTransitionArtifact',
      args: { chosen: { recipe: 'quick-safe-fade' } },
      outputs: null,
    },
    {
      name: 'artifact · clean boundary evidence',
      fn: 'buildTransitionArtifact',
      args: { from, to, chosen: cleanBoundaryChosen },
      outputs: null,
    },
    {
      name: 'artifact · cadence fallback evidence',
      fn: 'buildTransitionArtifact',
      args: { from, to, chosen: cadenceChosen, version: { appVersion: '2.0.0' } },
      outputs: null,
    },
    {
      name: 'artifact · timeline cap, fallback depth, dropped fields',
      fn: 'buildTransitionArtifact',
      args: {
        from,
        to,
        chosen: {
          recipe: 'tease-roll-double-drop',
          policy: { route: 'structure-mix', compatibilityClass: 'magic', reasons: ['one'] },
          timeline: longTimeline,
          fallbackTimeline,
        },
      },
      outputs: null,
    },
    {
      name: 'artifact · protectedUntil invalid, entryTime from entry.time',
      fn: 'buildTransitionArtifact',
      args: {
        from,
        to,
        chosen: {
          recipe: 'filtered-pickup',
          protectedUntil: 'not-a-number',
          entry: { time: 33.3 },
          cleanBoundary: null,
          timeline: [action({ t: -1, at: 32.3 })],
        },
      },
      outputs: null,
    },
    {
      name: 'artifact · compute id (stable key order)',
      fn: 'computeTransitionArtifactId',
      args: {
        artifact: {
          schema: 'cuefield-transition-artifact-v1',
          recipe: 'quick-safe-fade',
          mixStart: -2.6,
          handoffAt: 1,
          protectedUntil: null,
          artifactId: 'deadbeef',
        },
      },
      outputs: null,
    },
    {
      name: 'artifact · verify valid',
      fn: 'verifyTransitionArtifact',
      args: { artifact: normal },
      outputs: null,
    },
    {
      name: 'artifact · verify tampered',
      fn: 'verifyTransitionArtifact',
      args: { artifact: tampered },
      outputs: null,
    },
    {
      name: 'artifact · verify non-object',
      fn: 'verifyTransitionArtifact',
      args: { artifact: null },
      outputs: null,
    },
  ];
}

// 需要「先算一遍再作为输出」的用例，在收集阶段补齐 outputs。
function resolveOutputs(entry) {
  if (entry.outputs !== null && entry.outputs !== undefined) return entry.outputs;
  switch (entry.fn) {
    case 'measureTimelineWindow':
      return measureTimelineWindow(entry.args.timeline, entry.args.threshold);
    case 'planRecipeCandidates':
      return planRecipeCandidates(entry.args.from, entry.args.to, entry.args.opts);
    case 'scoreLyricLink':
      return scoreLyricLink(entry.args.options);
    case 'buildTransitionArtifact':
      return buildTransitionArtifact(entry.args);
    case 'computeTransitionArtifactId':
      return computeTransitionArtifactId(entry.args.artifact);
    case 'verifyTransitionArtifact':
      return runVerify(entry.args.artifact);
    default:
      throw new Error(`缺少 outputs 解析分支：${entry.fn}（用例 ${entry.name}）`);
  }
}

function runVerify(artifact) {
  try {
    verifyTransitionArtifact(artifact);
    return { ok: true };
  } catch (error) {
    return { ok: false, code: error && error.code };
  }
}

function buildCases() {
  return [
    ...recipeChainCases(),
    ...measureEdgeCases(),
    ...EXTRA_RECIPE_CASES,
    ...lyricCases(),
    ...artifactCases(),
  ];
}

// ---------------------------------------------------------------------------
// 录制与序列化
// ---------------------------------------------------------------------------

function runCase(entry) {
  switch (entry.fn) {
    case 'buildSafetyTimelineForAnchors':
      return buildSafetyTimelineForAnchors(entry.args);
    case 'measureTimelineWindow':
      return measureTimelineWindow(entry.args.timeline, entry.args.threshold);
    case 'planRecipeCandidates':
      return planRecipeCandidates(entry.args.from, entry.args.to, entry.args.opts);
    case 'scoreLyricLink':
      return scoreLyricLink(entry.args.options);
    case 'buildTransitionArtifact':
      return buildTransitionArtifact(entry.args);
    case 'computeTransitionArtifactId':
      return computeTransitionArtifactId(entry.args.artifact);
    case 'verifyTransitionArtifact':
      return runVerify(entry.args.artifact);
    default:
      throw new Error(`未知函数：${entry.fn}（用例 ${entry.name}）`);
  }
}

function buildRecords() {
  return buildCases().map((entry) => ({
    name: entry.name,
    fn: entry.fn,
    args: entry.args,
    outputs: resolveOutputs(entry),
  }));
}

function render() {
  return `${buildRecords().map((record) => JSON.stringify(record)).join('\n')}\n`;
}

function firstDifference(expected, actual) {
  const expectedText = String(expected);
  const actualText = String(actual);
  if (expectedText === actualText) return null;
  const expectedLines = expectedText.split('\n');
  const actualLines = actualText.split('\n');
  const lineCount = Math.max(expectedLines.length, actualLines.length);
  for (let index = 0; index < lineCount; index += 1) {
    if (expectedLines[index] !== actualLines[index]) {
      return {
        line: index + 1,
        expected: (expectedLines[index] || '').slice(0, 400),
        actual: (actualLines[index] || '').slice(0, 400),
      };
    }
  }
  return null;
}

function writeFixture() {
  const rendered = render();
  const records = buildRecords();
  fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
  fs.writeFileSync(FIXTURE_PATH, rendered, 'utf8');
  console.log(
    `wrote ${path.relative(REPO_ROOT, FIXTURE_PATH)} (${records.length} cases, ${Buffer.byteLength(rendered, 'utf8')} bytes)`,
  );
}

function checkFixture() {
  if (!fs.existsSync(FIXTURE_PATH)) {
    console.error(`fixture 缺失：${path.relative(REPO_ROOT, FIXTURE_PATH)}`);
    process.exit(1);
  }
  const expected = fs.readFileSync(FIXTURE_PATH, 'utf8');
  const actual = render();
  const difference = firstDifference(expected, actual);
  if (difference) {
    console.error('fixture 漂移：');
    console.error(`  第 ${difference.line} 行`);
    console.error(`  fixture: ${difference.expected}`);
    console.error(`  current: ${difference.actual}`);
    process.exit(1);
  }
  const records = buildRecords();
  console.log(
    `fixture ok: ${path.relative(REPO_ROOT, FIXTURE_PATH)} (${records.length} cases, ${Buffer.byteLength(actual, 'utf8')} bytes)`,
  );
}

function main(argv) {
  const wantWrite = argv.includes('--write');
  const wantCheck = argv.includes('--check');
  if (wantWrite && wantCheck) {
    console.error('--write 与 --check 不能同时使用');
    process.exit(2);
  }
  if (wantCheck) {
    checkFixture();
    return;
  }
  writeFixture();
}

main(process.argv.slice(2));
