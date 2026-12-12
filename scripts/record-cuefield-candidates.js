#!/usr/bin/env node
'use strict';

// 第六十五刀：候选层（mineradio 适配 + 能量/歌词候选 + 选段）录制器。
//
// 不重算时间、不用随机数：同一份 JS 源码重复跑必须得到逐字节相同的 JSONL。
//
// 录制流程贴近真实链路（cuefield/mineradio-bridge.js:12-80 的 analyzeCacheEntry）：
//   normalizeMineradioBeatMap(track, rawMap)                     ← from/to 各一次
//   fixture.map = {...rawMap, duration/gridStep/beats/gridBeats} ← analyzeCacheEntry 的规范化
//   analyzeSectionCandidates({ fixture, lrcLines: parseLrc(lrc) })
//   buildCueProfile({ track, map, candidates })
//   buildStructureMap({ profile, lrcLines })
//   candidates = [...analysis.candidates, ...structureMap.exitCandidates, ...structureMap.entryCandidates]
//   chooseTransitionCandidates(fromEntry, toEntry, opts)
//
// outputs 只存本刀新增的层（normalizedMap / analyzed / chosen / 探针分数），
// 不把上一刀已有的巨型 cueProfile 再存一遍；cueProfile 只是中间值，回放测试里在 Rust
// 侧重算即可。

const fs = require('fs');
const path = require('path');

const { normalizeMineradioBeatMap } = require('../cuefield/adapter-mineradio.js');
const {
  analyzeSectionCandidates,
  chooseTransitionCandidates,
  scoreExit,
  scoreEntry,
  scoreCandidatePair,
} = require('../cuefield/section-candidates.js');
const { buildCueProfile } = require('../cuefield/cue-profile.js');
const { buildStructureMap } = require('../cuefield/structure-map.js');
const { parseLrc } = require('../cuefield/lrc-anchors.js');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates/mineradio-core/tests/fixtures/cuefield-candidates-cases.jsonl',
);

// ---------------------------------------------------------------------------
// 构造器
// ---------------------------------------------------------------------------

function makeBeats(count, step, start = 0, patch = null) {
  const beats = [];
  for (let index = 0; index < count; index += 1) {
    const base = {
      time: start + index * step,
      low: 0.24 + (index % 5) * 0.03,
      body: 0.36 + (index % 3) * 0.04,
      snap: 0.18 + (index % 7) * 0.01,
      impact: 0.2 + (index % 4) * 0.02,
      strength: index % 4 === 0 ? 0.9 : 0.44,
      confidence: index % 4 === 0 ? 0.92 : 0.66,
    };
    const extra = patch ? patch(index, base) : {};
    beats.push({ ...base, ...extra });
  }
  return beats;
}

function makeArrayBeats(count, step) {
  const rows = [];
  for (let index = 0; index < count; index += 1) {
    const comboIndex = [1, 2, 3, 0][index % 4];
    const flags = (index % 4 === 0 ? 1 : 0)
      | (index % 8 === 3 ? 2 : 0)
      | (index % 3 === 0 ? 4 : 0)
      | (index % 12 === 5 ? 8 : 0)
      | (index % 16 === 7 ? 16 : 0)
      | (index % 16 === 9 ? 32 : 0);
    rows.push([
      startTime(index, step),
      0.6 + (index % 5) * 0.06,
      0.7 + (index % 3) * 0.05,
      0.5 + (index % 4) * 0.08,
      0.2 + (index % 6) * 0.02,
      0.3 + (index % 2) * 0.05,
      0.1 + (index % 3) * 0.02,
      comboIndex,
      flags,
      0.25 + (index % 4) * 0.05,
      0.15 + (index % 2) * 0.03,
      step,
    ]);
  }
  return rows;
}

function startTime(index, step) {
  return index * step;
}

function explicitSide(id, title, artist, duration, beats, extra = {}) {
  return {
    track: { id, title, artist, duration },
    rawMap: { duration, ...extra, beats },
  };
}

const CHORUS_LRC = [
  '[00:04.00]hold the line tonight',
  '[00:08.00]hold the line tonight',
  '[00:12.00]hold the line tonight',
  '[00:16.00]hold the line tonight',
  '[00:20.00]and we rise again',
].join('\n');

const SPARSE_LRC = [
  '[00:02.00]cold open',
  '[00:09.00]count it in now',
  '[00:17.00]settle down',
].join('\n');

const DENSE_LRC = [
  '[00:03.00]the city never sleeps at all',
  '[00:06.50]the city never sleeps at all',
  '[00:10.00]the city never sleeps at all',
  '[00:13.50]the city never sleeps at all',
  '[00:17.00]we keep the lights on low',
  '[00:20.50]we keep the lights on low',
  '[00:24.00]we keep the lights on low',
  '[00:27.50]we keep the lights on low',
  '[00:30.00]until the morning comes',
].join('\n');

// ---------------------------------------------------------------------------
// 真实链路（mineradio-bridge.js 的 toTrack / normalizedFixture / analyzeCacheEntry）
// ---------------------------------------------------------------------------

function toTrack(entry, fallbackKey) {
  const meta = (entry && entry.meta) || {};
  return {
    id: (entry && entry.key) || fallbackKey || '',
    title: (meta.title || (entry && entry.title)) || fallbackKey || '',
    artist: meta.artist || (entry && entry.artist) || '',
    duration: (entry && entry.map && entry.map.duration) || 0,
  };
}

function buildEntry(track, rawMap) {
  return {
    key: (track && track.id) || '',
    meta: {
      title: (track && track.title) || '',
      artist: (track && track.artist) || '',
    },
    map: rawMap || {},
  };
}

function analyzeEntry(track, rawMap, lrcText) {
  const entry = buildEntry(track, rawMap);
  const fixtureTrack = toTrack(entry);
  const normalized = normalizeMineradioBeatMap(fixtureTrack, entry.map);
  const fixtureMap = {
    ...entry.map,
    duration: normalized.track.duration,
    gridStep: normalized.analysis.gridStep,
    beats: normalized.analysis.beats,
    gridBeats: normalized.analysis.gridBeats,
  };
  const lrcLines = parseLrc(lrcText || '');
  const analysis = analyzeSectionCandidates({
    fixture: { track: normalized.track, map: fixtureMap },
    lrcLines,
  });
  const baseProfile = buildCueProfile({
    track: analysis.track,
    map: fixtureMap,
    candidates: analysis.candidates,
  });
  const structureMap = buildStructureMap({ profile: baseProfile, lrcLines });
  const candidates = [
    ...analysis.candidates,
    ...structureMap.exitCandidates,
    ...structureMap.entryCandidates,
  ];
  return {
    normalized,
    fixtureMap,
    analysis,
    structureMap,
    // analyzeCacheEntry 返回的形状：analysis 上叠 candidates / structureMap，
    // 真实链路把这个对象继续喂给 planner（chooseTransitionCandidates 读
    // fromAnalysis.structureMap 与 *.candidates）。
    cacheEntry: {
      ...analysis,
      candidates,
      structureMap,
    },
  };
}

function runChooseCase(spec) {
  const chosen = chooseTransitionCandidates(
    spec.fromAnalysis,
    spec.toAnalysis,
    spec.opts || {},
  );
  return {
    name: spec.name,
    input: {
      choose: {
        fromAnalysis: spec.fromAnalysis,
        toAnalysis: spec.toAnalysis,
        opts: spec.opts || {},
      },
    },
    outputs: { chosen },
  };
}

function runMainCase(spec) {
  const from = analyzeEntry(spec.track, spec.rawMap, spec.lrc);
  const to = analyzeEntry(spec.to.track, spec.to.rawMap, spec.to.lrc);
  const chosen = chooseTransitionCandidates(from.cacheEntry, to.cacheEntry, spec.opts || {});
  return {
    name: spec.name,
    input: {
      track: spec.track,
      rawMap: spec.rawMap,
      lrc: spec.lrc || '',
      to: {
        track: spec.to.track,
        rawMap: spec.to.rawMap,
        lrc: spec.to.lrc || '',
      },
      opts: spec.opts || {},
    },
    outputs: {
      normalizedMap: from.normalized,
      analyzed: from.analysis,
      chosen,
    },
  };
}

// ---------------------------------------------------------------------------
// 打分函数边界探针（scoreExit / scoreEntry / scoreCandidatePair）
// ---------------------------------------------------------------------------
//
// JSON 里不能出现数值 NaN/Infinity（会变 null），所以探针只用 JSON 可表达的
// 数值 / null / 缺键 / 布尔。非数值 confidence 在 JS 里会触发字符串拼接
// （例如 'NaN' + 0.12 === 'NaN0.12'），Rust 侧统一按数值处理，这是已知差异，
// 不写进 fixture（真实链路里候选 confidence 恒为数值）。

const SCORE_PROBES = [
  {
    name: 'exit-outro-confidence',
    fn: 'scoreExit',
    candidate: {
      role: 'exit',
      type: 'outro',
      confidence: 0.6,
      time: 80,
      energyBefore: 0.7,
      energyAfter: 0.5,
    },
  },
  {
    name: 'exit-release-energy-rising',
    fn: 'scoreExit',
    candidate: {
      role: 'exit',
      type: 'release',
      confidence: 0.55,
      time: 60,
      energyBefore: 0.4,
      energyAfter: 0.6,
    },
  },
  {
    name: 'exit-zero-confidence',
    fn: 'scoreExit',
    candidate: { role: 'exit', type: 'outro', confidence: 0 },
  },
  {
    name: 'exit-null-confidence',
    fn: 'scoreExit',
    candidate: { role: 'exit', type: 'outro', confidence: null, time: 10 },
  },
  {
    name: 'exit-missing-confidence',
    fn: 'scoreExit',
    candidate: { role: 'exit', type: 'release', energyBefore: 0.9, energyAfter: 0.1 },
  },
  {
    name: 'exit-negative-values',
    fn: 'scoreExit',
    candidate: {
      role: 'exit',
      type: 'outro',
      confidence: -1.5,
      time: -5,
      energyBefore: -1,
      energyAfter: -2,
    },
  },
  {
    name: 'exit-boolean-confidence',
    fn: 'scoreExit',
    candidate: { role: 'exit', type: 'outro', confidence: true },
  },
  {
    name: 'exit-wrong-role',
    fn: 'scoreExit',
    candidate: { role: 'entry', type: 'outro', confidence: 0.9 },
  },
  {
    name: 'exit-null-candidate',
    fn: 'scoreExit',
    candidate: null,
  },
  {
    name: 'exit-huge-values',
    fn: 'scoreExit',
    candidate: {
      role: 'exit',
      type: 'outro',
      confidence: 1e12,
      time: 1e12,
      energyBefore: 1e15,
      energyAfter: -1e15,
    },
  },
  {
    name: 'exit-missing-energy',
    fn: 'scoreExit',
    candidate: { role: 'exit', type: 'release', confidence: 0.55, energyBefore: 0.9 },
  },
  {
    name: 'entry-chorus-resolves-hook',
    fn: 'scoreEntry',
    candidate: {
      role: 'entry',
      type: 'chorus',
      confidence: 0.8,
      resolvesTo: { type: 'hook' },
    },
  },
  {
    name: 'entry-pre-section-resolves-chorus',
    fn: 'scoreEntry',
    candidate: {
      role: 'entry',
      type: 'pre-section',
      confidence: 0.5,
      resolvesTo: { type: 'chorus' },
    },
  },
  {
    name: 'entry-resolves-boolean-true',
    fn: 'scoreEntry',
    candidate: {
      role: 'entry',
      type: 'hook',
      confidence: 0.3,
      resolvesTo: true,
    },
  },
  {
    name: 'entry-zero-confidence',
    fn: 'scoreEntry',
    candidate: { role: 'entry', type: 'intro', confidence: 0 },
  },
  {
    name: 'entry-null-confidence',
    fn: 'scoreEntry',
    candidate: { role: 'entry', type: 'hook', confidence: null },
  },
  {
    name: 'entry-wrong-role',
    fn: 'scoreEntry',
    candidate: { role: 'exit', type: 'outro', confidence: 0.9 },
  },
  {
    name: 'entry-null-candidate',
    fn: 'scoreEntry',
    candidate: null,
  },
  {
    name: 'pair-outro-to-chorus',
    fn: 'scoreCandidatePair',
    exit: {
      role: 'exit',
      type: 'outro',
      confidence: 0.7,
      time: 120,
      energyBefore: 0.7,
      energyAfter: 0.5,
    },
    entry: {
      role: 'entry',
      type: 'chorus',
      confidence: 0.8,
      time: 2,
      resolvesTo: { type: 'hook' },
    },
    from: { track: { title: 'lofi chill', artist: 'A' }, duration: 150 },
    to: { track: { title: 'lofi dream', artist: 'B' }, duration: 160 },
    exits: [],
  },
  {
    name: 'pair-release-to-pre-section',
    fn: 'scoreCandidatePair',
    exit: {
      role: 'exit',
      type: 'release',
      confidence: 0.6,
      time: 100,
      energyBefore: 0.5,
      energyAfter: 0.7,
    },
    entry: {
      role: 'entry',
      type: 'pre-section',
      confidence: 0.6,
      time: 0,
      resolvesTo: { type: 'chorus' },
    },
    from: { track: { title: 'lofi chill' }, duration: 120 },
    to: { track: { title: 'lofi sunset' }, duration: 130 },
    exits: [],
  },
  {
    name: 'pair-near-closed-phrase',
    fn: 'scoreCandidatePair',
    exit: { role: 'exit', type: 'outro', confidence: 0.7, time: 118 },
    entry: { role: 'entry', type: 'hook', confidence: 0.7, time: 3 },
    from: { track: { title: 'lofi chill' }, duration: 120 },
    to: { track: { title: 'lofi dream' }, duration: 120 },
    exits: [
      {
        role: 'exit',
        type: 'outro',
        text: "what's going on",
        time: 116,
        confidence: 0.5,
      },
    ],
  },
  {
    name: 'pair-closed-exit-text',
    fn: 'scoreCandidatePair',
    exit: {
      role: 'exit',
      type: 'outro',
      confidence: 0.7,
      time: 118,
      text: 'boss bitch',
    },
    entry: { role: 'entry', type: 'chorus', confidence: 0.75, time: 2 },
    from: { track: { title: 'lofi chill' }, duration: 120 },
    to: { track: { title: 'lofi dream' }, duration: 120 },
    exits: [],
  },
  {
    name: 'pair-style-mismatch',
    fn: 'scoreCandidatePair',
    exit: {
      role: 'exit',
      type: 'outro',
      confidence: 0.62,
      time: 118,
      energyBefore: 0.8,
      energyAfter: 0.55,
    },
    entry: { role: 'entry', type: 'chorus', confidence: 0.7, time: 1.5 },
    from: { track: { title: 'heavy metal rock', artist: 'X' }, duration: 140 },
    to: { track: { title: 'lofi chill', artist: 'Y' }, duration: 140 },
    exits: [],
  },
  {
    name: 'pair-style-same-family',
    fn: 'scoreCandidatePair',
    exit: { role: 'exit', type: 'release', confidence: 0.62, time: 118 },
    entry: { role: 'entry', type: 'hook', confidence: 0.7, time: 1.5 },
    from: { track: { title: 'lofi chill', artist: 'X' }, duration: 140 },
    to: { track: { title: 'lofi dream', artist: 'Y' }, duration: 140 },
    exits: [],
  },
  {
    name: 'pair-null-null',
    fn: 'scoreCandidatePair',
    exit: null,
    entry: null,
    from: { duration: 0 },
    to: { duration: 'NaN' },
    exits: [],
  },
  {
    name: 'pair-huge-and-negative',
    fn: 'scoreCandidatePair',
    exit: {
      role: 'exit',
      type: 'release',
      confidence: 1e308,
      time: -1e12,
    },
    entry: {
      role: 'entry',
      type: 'chorus',
      confidence: -3,
      time: 1e12,
      resolvesTo: { type: 'hook' },
    },
    from: { track: { title: 'metal rock', artist: '' }, duration: 1e12 },
    to: { track: { title: 'metal', artist: '' }, duration: 0 },
    exits: [
      {
        role: 'exit',
        type: 'outro',
        text: 'what is going on',
        time: -1e12,
        confidence: 1,
      },
    ],
  },
  {
    name: 'pair-missing-energy-nan',
    fn: 'scoreCandidatePair',
    exit: {
      role: 'exit',
      type: 'release',
      confidence: 0.4,
      energyBefore: 0.5,
    },
    entry: {
      role: 'entry',
      type: 'chorus',
      confidence: 0.3,
      resolvesTo: { type: 'hook' },
    },
    from: { track: { title: 'lofi', artist: 'A' }, duration: 100 },
    to: { track: { title: 'lofi', artist: 'B' }, duration: 120 },
    exits: [],
  },
  {
    name: 'pair-missing-fields',
    fn: 'scoreCandidatePair',
    exit: { role: 'exit' },
    entry: { role: 'entry' },
    from: {},
    to: {},
    exits: [],
  },
];

function runScoreProbe(probe) {
  if (probe.fn === 'scoreExit') {
    return scoreExit(probe.candidate === undefined ? null : probe.candidate);
  }
  if (probe.fn === 'scoreEntry') {
    return scoreEntry(probe.candidate === undefined ? null : probe.candidate);
  }
  if (probe.fn === 'scoreCandidatePair') {
    const pair = scoreCandidatePair(
      probe.exit === undefined ? null : probe.exit,
      probe.entry === undefined ? null : probe.entry,
      probe.from || {},
      probe.to || {},
      scoreExit,
      probe.exits || [],
    );
    return pair.score;
  }
  throw new Error(`未知探针函数：${probe.fn}`);
}

function runProbeCase() {
  return {
    name: 'score-probes',
    input: {
      probes: SCORE_PROBES.map((probe) => {
        const input = { name: probe.name, fn: probe.fn };
        if (probe.candidate !== undefined) input.candidate = probe.candidate;
        if (probe.exit !== undefined) input.exit = probe.exit;
        if (probe.entry !== undefined) input.entry = probe.entry;
        if (probe.from !== undefined) input.from = probe.from;
        if (probe.to !== undefined) input.to = probe.to;
        if (probe.exits !== undefined) input.exits = probe.exits;
        return input;
      }),
    },
    outputs: {
      scores: SCORE_PROBES.map((probe) => ({
        name: probe.name,
        result: runScoreProbe(probe),
      })),
    },
  };
}

// ---------------------------------------------------------------------------
// 用例表
// ---------------------------------------------------------------------------

function buildCases() {
  const cases = [];

  cases.push({
    name: 'empty-map-flat-fallback',
    track: { id: 'empty-a', title: '', artist: '', duration: 0 },
    rawMap: {},
    lrc: '',
    to: {
      track: { id: 'empty-b', title: '', artist: '', duration: 0 },
      rawMap: {},
      lrc: '',
    },
  });

  cases.push({
    name: 'steady-lofi-120bpm',
    track: { id: 'steady-a', title: 'Lofi Chill', artist: 'A', duration: 32 },
    rawMap: { duration: 32, gridStep: 0.5, beats: makeBeats(64, 0.5) },
    lrc: CHORUS_LRC,
    to: {
      track: { id: 'steady-b', title: 'Lofi Dream', artist: 'B', duration: 32 },
      rawMap: { duration: 32, gridStep: 0.5, beats: makeBeats(64, 0.5) },
      lrc: CHORUS_LRC,
    },
  });

  cases.push({
    name: 'explicit-grid-step-150bpm',
    track: { id: 'grid-a', title: 'Grid Runner', artist: 'C', duration: 24 },
    rawMap: { duration: 24, beats: makeBeats(60, 0.4) },
    lrc: SPARSE_LRC,
    to: {
      track: { id: 'grid-b', title: 'Grid Runner II', artist: 'C', duration: 24 },
      rawMap: { duration: 24, gridStep: 0.45, beats: makeBeats(53, 0.45) },
      lrc: SPARSE_LRC,
    },
  });

  const shuffledArrays = makeArrayBeats(48, 0.5);
  [shuffledArrays[10], shuffledArrays[11]] = [shuffledArrays[11], shuffledArrays[10]];
  cases.push({
    name: 'array-beats-out-of-order',
    track: { id: 'array-a', title: 'Array Form', artist: 'D', duration: 24 },
    rawMap: { duration: 24, gridStep: 0.5, beats: shuffledArrays },
    lrc: CHORUS_LRC,
    to: {
      track: { id: 'array-b', title: 'Array Form II', artist: 'D', duration: 24 },
      rawMap: { duration: 24, gridStep: 0.5, beats: makeArrayBeats(44, 0.5) },
      lrc: CHORUS_LRC,
    },
  });

  cases.push({
    name: 'mixed-raw-beat-shapes',
    track: { id: 'mixed-a', title: 'Mixed Shapes', artist: 'E', duration: 16 },
    rawMap: {
      duration: 16,
      gridStep: 0.5,
      beats: [
        0,
        { time: 0.5, strength: 0.7, low: 0.2, body: 0.3 },
        1.5,
        null,
        [2, 0.8, 0.9, 0.6, 0.4, 0.5, 0.3, 1, 63],
        'bad-input',
        { time: 3, combo: 'DOWNBEAT', primary: false, camera: false, pulse: false },
        { time: 3.5, combo: 0, phrase: true, step: 0.25 },
        4,
        { time: 4.5, combo: 2, downbeat: true },
        [5, 0.4, 0.5, 0.3, 0.1, 0.1, 0.05],
        { time: 5.5, camera: 'yes', kickOnly: 'no', mass: '0.4' },
      ],
    },
    lrc: SPARSE_LRC,
    to: {
      track: { id: 'mixed-b', title: 'Mixed Shapes II', artist: 'E', duration: 16 },
      rawMap: {
        duration: 16,
        beats: [0, 0.5, 1, { time: 1.5 }, [2, 0.6], { time: 2.5, combo: 'drop' }],
      },
      lrc: SPARSE_LRC,
    },
  });

  cases.push({
    name: 'camera-beats-empty-overrides',
    track: { id: 'camera-a', title: 'Camera Empty', artist: 'F', duration: 32 },
    rawMap: {
      duration: 32,
      gridStep: 0.5,
      cameraBeats: [],
      beats: makeBeats(64, 0.5),
    },
    lrc: CHORUS_LRC,
    to: {
      track: { id: 'camera-b', title: 'Camera Empty II', artist: 'F', duration: 32 },
      rawMap: {
        duration: 32,
        gridStep: 0.5,
        pulseBeats: [],
        beats: makeBeats(64, 0.5),
      },
      lrc: CHORUS_LRC,
    },
  });

  cases.push({
    name: 'phrase-and-missing-booleans',
    track: { id: 'phrase-a', title: 'Phrase Flags', artist: 'G', duration: 32 },
    rawMap: {
      duration: 32,
      gridStep: 0.5,
      beats: makeBeats(64, 0.5, 0, (index) => {
        if (index === 2) return { phrase: true };
        if (index === 6) return { combo: 'downbeat' };
        if (index === 10) return { primary: false, camera: false, pulse: false };
        if (index === 14) return { phrase: true, combo: 'push', step: 0.25 };
        if (index === 18) return { downbeat: false, combo: 'downbeat', mass: 0.7 };
        if (index === 22) return { combo: 'rebound', sharpness: 0.9 };
        if (index === 30) return { primary: true, camera: true, pulse: true };
        return {};
      }),
    },
    lrc: SPARSE_LRC,
    to: {
      track: { id: 'phrase-b', title: 'Phrase Flags II', artist: 'G', duration: 32 },
      rawMap: {
        duration: 32,
        gridStep: 0.5,
        beats: makeBeats(64, 0.5, 0, (index) =>
          index % 8 === 0 ? { phrase: true } : {},
        ),
      },
      lrc: SPARSE_LRC,
    },
  });

  cases.push({
    name: 'rising-energy-sections',
    track: { id: 'rise-a', title: 'Rising Energy', artist: 'H', duration: 48 },
    rawMap: {
      duration: 48,
      gridStep: 0.5,
      beats: makeBeats(96, 0.5, 0, (index) => {
        const time = index * 0.5;
        if (time < 16) {
          return {
            low: 0.05,
            body: 0.05,
            snap: 0.05,
            impact: 0.05,
            strength: 0.1,
            confidence: 0.85,
          };
        }
        return {
          low: 0.35,
          body: 0.55,
          snap: 0.45,
          impact: 0.5,
          strength: 0.8,
          confidence: 0.88,
        };
      }),
    },
    lrc: SPARSE_LRC,
    to: {
      track: { id: 'rise-b', title: 'Rising Energy II', artist: 'H', duration: 48 },
      rawMap: {
        duration: 48,
        gridStep: 0.5,
        beats: makeBeats(96, 0.5, 0, (index) => {
          const time = index * 0.5;
          if (time < 12) {
            return { low: 0.6, body: 0.7, snap: 0.5, impact: 0.6, strength: 0.9 };
          }
          return { low: 0.1, body: 0.1, snap: 0.1, impact: 0.1, strength: 0.15 };
        }),
      },
      lrc: DENSE_LRC,
    },
  });

  cases.push({
    name: 'sparse-kicks-no-beats-key',
    track: { id: 'kicks-a', title: 'Sparse Kicks', artist: 'I', duration: 24 },
    rawMap: { duration: 24, kicks: makeBeats(12, 2, 0.25) },
    lrc: SPARSE_LRC,
    to: {
      track: { id: 'kicks-b', title: 'Sparse Kicks II', artist: 'I', duration: 24 },
      rawMap: { duration: 24, gridStep: 0.5, kicks: makeBeats(10, 2.4, 0.1) },
      lrc: SPARSE_LRC,
    },
  });

  cases.push({
    name: 'lyric-heavy-repeats',
    track: { id: 'lyric-a', title: 'Lyric Heavy', artist: 'J', duration: 32 },
    rawMap: { duration: 32, gridStep: 0.5, beats: makeBeats(64, 0.5) },
    lrc: DENSE_LRC,
    to: {
      track: { id: 'lyric-b', title: 'Lyric Heavy II', artist: 'J', duration: 32 },
      rawMap: { duration: 32, gridStep: 0.5, beats: makeBeats(64, 0.5) },
      lrc: [
        '[00:02.00]one more time again',
        '[00:06.00]one more time again',
        '[00:10.00]one more time again',
        '[00:14.00]one more time again',
        '[00:18.00]hold on to the sound',
        '[00:22.00]hold on to the sound',
      ].join('\n'),
    },
  });

  cases.push({
    name: 'late-exit-bias',
    track: { id: 'late-a', title: 'Late Bias', artist: 'K', duration: 32 },
    rawMap: { duration: 32, gridStep: 0.5, beats: makeBeats(64, 0.5) },
    lrc: CHORUS_LRC,
    opts: { exitBias: 'late' },
    to: {
      track: { id: 'late-b', title: 'Late Bias II', artist: 'K', duration: 32 },
      rawMap: { duration: 32, gridStep: 0.5, beats: makeBeats(64, 0.5) },
      lrc: CHORUS_LRC,
    },
  });

  cases.push({
    name: 'style-shift-titles',
    track: { id: 'style-a', title: 'Heavy Metal Rock', artist: 'X', duration: 28 },
    rawMap: { duration: 28, gridStep: 0.5, beats: makeBeats(56, 0.5) },
    lrc: CHORUS_LRC,
    to: {
      track: { id: 'style-b', title: 'Lofi Chill Dream', artist: 'Y', duration: 28 },
      rawMap: {
        duration: 28,
        gridStep: 0.5,
        beats: makeBeats(56, 0.5, 0, () => ({ low: 0.35, body: 0.2 })),
      },
      lrc: SPARSE_LRC,
    },
  });

  cases.push({
    name: 'tiny-zero-duration',
    track: { id: 'tiny-a', title: 'Tiny', artist: 'L', duration: 0.5 },
    rawMap: { duration: 0.5, gridStep: 0.25, beats: makeBeats(2, 0.25) },
    lrc: '',
    to: {
      track: { id: 'tiny-b', title: 'Tiny II', artist: 'L', duration: 0 },
      rawMap: { duration: 0, beats: [] },
      lrc: '',
    },
  });

  cases.push({
    name: 'negative-times-and-duration',
    track: { id: 'neg-a', title: 'Negative', artist: 'M', duration: -3 },
    rawMap: { duration: -3, gridStep: 0.5, beats: makeBeats(8, 0.5, -2) },
    lrc: '',
    to: {
      track: { id: 'neg-b', title: 'Negative II', artist: 'M', duration: -1 },
      rawMap: {
        duration: -1,
        beats: [
          { time: -1, strength: 0.2 },
          { time: -0.5, strength: 0.3 },
          { time: 0, strength: 0.4 },
        ],
      },
      lrc: '',
    },
  });

  // 结构化候选的排序/并列裁决探针：真实链路里 buildStructureMap 每侧最多给
  // 1 个 exit + 1 个 entry，多 pair 的排序分支只能用手搭的 structureMap 覆盖。
  const MULTI_PAIR_FROM = {
    duration: 120,
    track: { id: 'multi-a', title: 'Heavy Metal Rock', artist: 'X' },
    candidates: [],
    structureMap: {
      protectedUntil: 8,
      exitCandidates: [
        {
          type: 'outro',
          role: 'exit',
          source: 'structure',
          time: 96,
          confidence: 0.72,
          energyBefore: 0.7,
          energyAfter: 0.48,
          exitRatio: 0.7,
          latePenalty: 0.1,
        },
        {
          type: 'release',
          role: 'exit',
          source: 'structure',
          time: 64,
          confidence: 0.72,
          energyBefore: 0.6,
          energyAfter: 0.55,
          exitRatio: 0.6,
          latePenalty: 0.2,
        },
        {
          type: 'outro',
          role: 'exit',
          source: 'energy',
          time: 24,
          confidence: 0.45,
          energyBefore: 0.4,
          energyAfter: 0.3,
          exitRatio: 0.3,
          latePenalty: 0.5,
        },
      ],
      entryCandidates: [],
    },
  };

  const MULTI_PAIR_TO = {
    duration: 132,
    track: { id: 'multi-b', title: 'Lofi Chill Dream', artist: 'Y' },
    candidates: [],
    structureMap: {
      protectedUntil: 0,
      exitCandidates: [],
      entryCandidates: [
        {
          type: 'start',
          role: 'entry',
          source: 'fallback',
          time: 0,
          confidence: 0.35,
          playFrom: 0,
        },
        {
          type: 'chorus',
          role: 'entry',
          source: 'structure',
          time: 4,
          confidence: 0.8,
          resolvesTo: { type: 'hook', time: 8 },
          playFrom: 2,
        },
        {
          type: 'pre-hook',
          role: 'entry',
          source: 'structure',
          time: 2,
          confidence: 0.62,
          resolvesTo: { type: 'chorus', time: 4 },
          playFrom: 1,
        },
      ],
    },
  };

  cases.push({
    name: 'choose-multi-pair-default-bias',
    fromAnalysis: MULTI_PAIR_FROM,
    toAnalysis: MULTI_PAIR_TO,
  });

  cases.push({
    name: 'choose-multi-pair-late-bias',
    fromAnalysis: MULTI_PAIR_FROM,
    toAnalysis: MULTI_PAIR_TO,
    opts: { exitBias: 'late' },
  });

  cases.push(runProbeCase());

  return cases;
}

// ---------------------------------------------------------------------------
// 序列化与 diff
// ---------------------------------------------------------------------------

function recordCase(spec) {
  if (spec.input && spec.outputs) return spec; // 探针用例直接就是录制结果
  if (spec.fromAnalysis && spec.toAnalysis) return runChooseCase(spec);
  return runMainCase(spec);
}

function buildRecords() {
  return buildCases().map(recordCase);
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
  if (wantWrite) {
    writeFixture();
    return;
  }
  writeFixture();
}

main(process.argv.slice(2));
