#!/usr/bin/env node
'use strict';

// 第六十六刀：窗口层三个独立依赖（transition-router / musical-profile / boundary-evidence）
// 的录制器。这三个模块都是纯函数，不依赖 recipe/window planner，也就能单独先钉住。
//
// 不重算时间、不用随机数：同一份 JS 源码重复跑必须得到逐字节相同的 JSONL。
//
// 每个用例一行：`{ name, input, outputs }`
//   - `input.fn` 是函数名（与 module.exports 同名）；
//   - `input` 里其余字段是该函数的实参，**键缺失**代表 `undefined`（JS 的缺省参数会生效），
//     键存在但值是 `null` 代表显式传 `null` —— 两者在本刀语义里经常不同
//     （`Number(undefined) === NaN` vs `Number(null) === 0`）。JSON.stringify 正好会把
//     `undefined` 参数丢掉，与回放侧「属性缺失 → None」的约定天然一致；
//   - `outputs` 是函数返回值的 `JSON.stringify` 结果（`Infinity` 落成 `null`）。
//
// 用例只存本刀函数的输入输出：`compareMusicalProfiles` 之类需要 profile 作输入的用例，
// profile 本身是输入的一部分，必须一起存；不会把无关的巨型中间结构塞进来。

const fs = require('fs');
const path = require('path');

const { classifyTransitionRoute } = require('../cuefield/transition-router.js');
const {
  buildMusicalProfile,
  compareMusicalProfiles,
  compareLocalMusicalWindows,
  distanceToWindow,
  estimateKey,
  keyCompatibility,
  nearestReliableWindow,
} = require('../cuefield/musical-profile.js');
const {
  evaluateCadenceBoundary,
  chooseEndCrossfadeDuration,
} = require('../cuefield/boundary-evidence.js');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates/mineradio-core/tests/fixtures/cuefield-transition-parts-cases.jsonl',
);

// ---------------------------------------------------------------------------
// 造数小工具
// ---------------------------------------------------------------------------

function bar(time, extra = {}) {
  return { start: time, ...extra };
}

function profile(duration, bpm, bars) {
  return { duration, bpm, bars };
}

const BASE_FROM = profile(180, 120, [bar(120, { snapDensity: 0.2, energy: 0.4 })]);
const BASE_TO = profile(200, 116, [bar(6, { snapDensity: 0.24, energy: 0.45 })]);
const BASE_EXITS = [{ time: 120, type: 'section', source: 'structure', confidence: 0.8 }];
const BASE_ENTRIES = [{ landingAt: 6, time: 5, source: 'structure', confidence: 0.7 }];

function transitionCase(name, overrides = {}) {
  return {
    name,
    input: {
      fn: 'classifyTransitionRoute',
      opts: {
        fromProfile: BASE_FROM,
        toProfile: BASE_TO,
        exits: BASE_EXITS,
        entries: BASE_ENTRIES,
        ...overrides,
      },
    },
  };
}

const MELODY_NOTES = [
  { pitchMidi: 60, startTimeSeconds: 0, durationSeconds: 1, amplitude: 0.9 },
  { pitchMidi: 64, startTimeSeconds: 1, durationSeconds: 1, amplitude: 0.8 },
  { pitchMidi: 67, startTimeSeconds: 2, durationSeconds: 1, amplitude: 0.85 },
  { pitchMidi: 72, startTimeSeconds: 3, durationSeconds: 0.5, amplitude: 0.7 },
];

const NEAR_NOTES = [
  { pitchMidi: 62, startTimeSeconds: 0, durationSeconds: 1.2, amplitude: 0.9 },
  { pitchMidi: 65, startTimeSeconds: 1.2, durationSeconds: 1, amplitude: 0.8 },
  { pitchMidi: 69, startTimeSeconds: 2.2, durationSeconds: 1, amplitude: 0.85 },
];

const OPPOSITE_NOTES = [
  { pitchMidi: 66, startTimeSeconds: 0, durationSeconds: 1, amplitude: 0.9 },
  { pitchMidi: 70, startTimeSeconds: 1, durationSeconds: 1, amplitude: 0.8 },
  { pitchMidi: 73, startTimeSeconds: 2, durationSeconds: 1, amplitude: 0.85 },
];

function musicalProfiles() {
  return {
    a: buildMusicalProfile(MELODY_NOTES),
    near: buildMusicalProfile(NEAR_NOTES),
    opposite: buildMusicalProfile(OPPOSITE_NOTES),
  };
}

function window(start, duration, confidence, noteCount) {
  return { start, duration, confidence, noteCount };
}

function localProfiles() {
  return {
    a: {
      windows: [
        window(10, 8, 0.9, 24),
        window(40, 6, 0.8, 20),
      ],
    },
    b: {
      windows: [
        window(12, 8, 0.85, 22),
        window(60, 6, 0.6, 18),
      ],
    },
    noWindows: { windows: [] },
  };
}

// ---------------------------------------------------------------------------
// 用例
// ---------------------------------------------------------------------------

function transitionCases() {
  const cases = [
    transitionCase('transition-structure-mix-basic'),
    transitionCase('transition-rise-urgent-snap', {
      toProfile: profile(200, 116, [bar(6, { snapDensity: 0.7, energy: 0.45 })]),
    }),
    transitionCase('transition-rise-secondary-energy-tempo', {
      fromProfile: profile(180, 120, [bar(120, { snapDensity: 0.5, energy: 0.3 })]),
      toProfile: profile(200, 110, [bar(6, { snapDensity: 0.52, energy: 0.6 })]),
    }),
    transitionCase('transition-release-urgent-snap', {
      fromProfile: profile(180, 120, [bar(120, { snapDensity: 0.8, energy: 0.5 })]),
      toProfile: profile(200, 116, [bar(6, { snapDensity: 0.3, energy: 0.45 })]),
    }),
    transitionCase('transition-release-secondary-energy-tempo', {
      fromProfile: profile(180, 120, [bar(120, { snapDensity: 0.5, energy: 0.6 })]),
      toProfile: profile(200, 110, [bar(6, { snapDensity: 0.48, energy: 0.3 })]),
    }),
    transitionCase('transition-clean-boundary', {
      enableCleanBoundary: true,
    }),
    transitionCase('transition-clean-boundary-safe-overlap-falls-through', {
      enableCleanBoundary: true,
      overlapEvidence: { safe: true },
    }),
    transitionCase('transition-clean-boundary-string-safe-is-not-safe', {
      enableCleanBoundary: true,
      overlapEvidence: { safe: 'true' },
    }),
    transitionCase('transition-invalid-duration', {
      fromProfile: profile(undefined, 120, [bar(120, { snapDensity: 0.2, energy: 0.4 })]),
    }),
    transitionCase('transition-invalid-bpm', {
      toProfile: profile(200, 0, [bar(6, { snapDensity: 0.24, energy: 0.45 })]),
    }),
    transitionCase('transition-missing-structure', {
      exits: [],
      entries: [],
    }),
    transitionCase('transition-missing-analysis', {
      fromProfile: profile(180, 120, []),
      toProfile: profile(200, 116, []),
    }),
    transitionCase('transition-style-bridge-mismatch', {
      fromProfile: profile(180, 100, [bar(120, { snapDensity: 0.2, energy: 0.4 })]),
      toProfile: profile(200, 140, [bar(6, { snapDensity: 0.24, energy: 0.45 })]),
      risks: ['style bridge mismatch'],
    }),
    transitionCase('transition-directionality-mismatch', {
      risks: ['directionality mismatch'],
    }),
    transitionCase('transition-same-track-extreme-bpm', {
      fromProfile: profile(180, 60, [bar(120, { snapDensity: 0.2, energy: 0.4 })]),
      toProfile: profile(180, 180, [bar(6, { snapDensity: 0.24, energy: 0.45 })]),
    }),
    transitionCase('transition-protected-until-clamp', {
      fromProfile: profile(100, 120, [bar(90, { snapDensity: 0.2, energy: 0.4 })]),
      toProfile: profile(120, 116, [bar(6, { snapDensity: 0.24, energy: 0.45 })]),
      exits: [{ time: 90, type: 'section', source: 'structure', confidence: 0.8 }],
      protectedUntil: 500,
    }),
    transitionCase('transition-fallback-exit-skipped', {
      fromProfile: profile(180, 120, [
        bar(120, { snapDensity: 0.1, energy: 0.2 }),
        bar(150, { snapDensity: 0.3, energy: 0.35 }),
      ]),
      exits: [
        { time: 10, type: 'fallback', source: 'fallback', confidence: 1 },
        { time: 150, type: 'section', source: 'structure', confidence: 0.9 },
      ],
    }),
    transitionCase('transition-exit-tie-keeps-first-and-array-type', {
      fromProfile: profile(180, 120, [
        bar(100, { snapDensity: 0.1, energy: 0.2 }),
        bar(150, { snapDensity: 0.3, energy: 0.35 }),
      ]),
      exits: [
        { time: 100, type: 'section', source: 'structure', confidence: 0.5 },
        { time: 150, type: 'section', source: 'structure', confidence: 0.5 },
      ],
      entries: [{ time: 6, source: 'structure', confidence: 0.7 }],
    }),
    transitionCase('transition-exit-array-type-release-boost', {
      exits: [
        { time: 120, type: ['release'], source: 'structure', confidence: 0.5 },
        { time: 100, type: 'section', source: 'structure', confidence: 0.5 },
      ],
    }),
    transitionCase('transition-all-exits-fallback', {
      exits: [{ time: 120, type: 'section', source: 'fallback', confidence: 1 }],
    }),
    transitionCase('transition-low-bpm', {
      fromProfile: profile(180, 0.5, [bar(120, { snapDensity: 0.2, energy: 0.4 })]),
      toProfile: profile(200, 0.6, [bar(6, { snapDensity: 0.24, energy: 0.45 })]),
    }),
  ];
  return cases;
}

function musicalCases() {
  const cases = [];
  const { a, near, opposite } = musicalProfiles();

  cases.push({
    name: 'musical-compare-identical',
    input: { fn: 'compareMusicalProfiles', first: a, second: a },
  });
  cases.push({
    name: 'musical-compare-near',
    input: { fn: 'compareMusicalProfiles', first: a, second: near },
  });
  cases.push({
    name: 'musical-compare-opposite',
    input: { fn: 'compareMusicalProfiles', first: a, second: opposite },
  });
  cases.push({
    name: 'musical-compare-missing-fields',
    input: { fn: 'compareMusicalProfiles', first: {}, second: {} },
  });
  cases.push({
    name: 'musical-compare-empty-arrays',
    input: {
      fn: 'compareMusicalProfiles',
      first: { pitchClassProfile: [], intervalProfile: [], key: { root: 0, mode: 'major' } },
      second: { pitchClassProfile: [], intervalProfile: [], key: { root: 0, mode: 'major' } },
    },
  });
  cases.push({
    name: 'musical-compare-one-side-missing',
    input: { fn: 'compareMusicalProfiles', first: a },
  });

  const keys = [
    ['musical-key-same', { root: 0, mode: 'major' }, { root: 0, mode: 'major' }],
    ['musical-key-relative-up', { root: 0, mode: 'major' }, { root: 9, mode: 'minor' }],
    ['musical-key-relative-down', { root: 9, mode: 'minor' }, { root: 0, mode: 'major' }],
    ['musical-key-same-root-diff-mode', { root: 0, mode: 'major' }, { root: 0, mode: 'minor' }],
    ['musical-key-distance-5-same-mode', { root: 0, mode: 'major' }, { root: 5, mode: 'major' }],
    ['musical-key-distance-5-diff-mode', { root: 0, mode: 'major' }, { root: 5, mode: 'minor' }],
    ['musical-key-distance-2-same-mode', { root: 0, mode: 'major' }, { root: 2, mode: 'major' }],
    ['musical-key-distance-2-diff-mode', { root: 0, mode: 'major' }, { root: 2, mode: 'minor' }],
    ['musical-key-distance-1', { root: 0, mode: 'major' }, { root: 1, mode: 'major' }],
    ['musical-key-distance-6', { root: 0, mode: 'major' }, { root: 6, mode: 'major' }],
    ['musical-key-missing-root', { mode: 'major' }, { root: 0, mode: 'major' }],
  ];
  for (const [name, first, second] of keys) {
    cases.push({ name, input: { fn: 'keyCompatibility', first, second } });
  }

  cases.push({
    name: 'musical-build-empty',
    input: { fn: 'buildMusicalProfile', noteEvents: [], options: {} },
  });
  cases.push({
    name: 'musical-build-basic',
    input: { fn: 'buildMusicalProfile', noteEvents: MELODY_NOTES, options: {} },
  });
  cases.push({
    name: 'musical-build-alias-fields',
    input: {
      fn: 'buildMusicalProfile',
      noteEvents: [
        { pitch_midi: 60, start_time: 0, duration: 1, confidence: 0.9 },
        { pitch_midi: 64, start_time: 1, duration: 1, velocity: 0.8 },
      ],
      options: {},
    },
  });
  cases.push({
    name: 'musical-build-filters-low-duration-and-amplitude',
    input: {
      fn: 'buildMusicalProfile',
      noteEvents: [
        { pitchMidi: 60, startTimeSeconds: 0, durationSeconds: 0.05, amplitude: 0.9 },
        { pitchMidi: 62, startTimeSeconds: 0.1, durationSeconds: 1, amplitude: 0.1 },
        { pitchMidi: 64, startTimeSeconds: 0.2, durationSeconds: 1, amplitude: 0.9 },
      ],
      options: {},
    },
  });
  cases.push({
    name: 'musical-build-frame-size',
    input: { fn: 'buildMusicalProfile', noteEvents: MELODY_NOTES, options: { frameSize: 0.5 } },
  });

  cases.push({
    name: 'musical-estimate-key-c-major',
    input: { fn: 'estimateKey', profile: a.pitchClassProfile },
  });
  cases.push({
    name: 'musical-estimate-key-empty',
    input: { fn: 'estimateKey', profile: [] },
  });

  cases.push({
    name: 'musical-distance-inside',
    input: { fn: 'distanceToWindow', time: 14, window: window(10, 8, 0.9, 24) },
  });
  cases.push({
    name: 'musical-distance-before',
    input: { fn: 'distanceToWindow', time: 4, window: window(10, 8, 0.9, 24) },
  });
  cases.push({
    name: 'musical-distance-after',
    input: { fn: 'distanceToWindow', time: 25, window: window(10, 8, 0.9, 24) },
  });
  cases.push({
    name: 'musical-distance-invalid-duration',
    input: { fn: 'distanceToWindow', time: 5, window: { start: 10 } },
  });
  cases.push({
    name: 'musical-distance-string-time',
    input: { fn: 'distanceToWindow', time: '15', window: window(10, 5, 0.9, 24) },
  });

  const reliable = {
    windows: [
      window(10, 8, 0.9, 24),
      window(40, 6, 0.8, 20),
      window(80, 6, 0.4, 30),
      window(20, 4, 0.9, 8),
    ],
  };
  cases.push({
    name: 'musical-nearest-window-picks-closest',
    input: { fn: 'nearestReliableWindow', profile: reliable, time: 12 },
  });
  cases.push({
    name: 'musical-nearest-window-null-when-too-far',
    input: { fn: 'nearestReliableWindow', profile: reliable, time: 200 },
  });
  cases.push({
    name: 'musical-nearest-window-confidence-tie-break',
    input: {
      fn: 'nearestReliableWindow',
      profile: {
        windows: [window(10, 8, 0.9, 24), window(10, 8, 0.95, 24)],
      },
      time: 12,
    },
  });

  const local = localProfiles();
  cases.push({
    name: 'musical-compare-local-windows-hit',
    input: { fn: 'compareLocalMusicalWindows', first: local.a, second: local.b, firstTime: 12, secondTime: 15 },
  });
  cases.push({
    name: 'musical-compare-local-windows-miss',
    input: {
      fn: 'compareLocalMusicalWindows',
      first: local.a,
      second: local.noWindows,
      firstTime: 12,
      secondTime: 15,
    },
  });

  return cases;
}

function boundaryCases() {
  const eligibleEvidence = {
    confidence: 1,
    audioBoundaryDistance: 0,
    barBoundaryDistance: 0,
    levelBeforeDb: -12,
    levelAfterDb: -24,
    spectralChange: 0.8,
    vocalState: 'ended',
    sources: ['audio-envelope', 'beat-grid', 'section'],
  };
  const cases = [
    ['boundary-eligible', { evidence: eligibleEvidence, context: {} }],
    ['boundary-confidence-zero', {
      evidence: { ...eligibleEvidence, confidence: 0 },
      context: {},
    }],
    ['boundary-no-audio-source', {
      evidence: { ...eligibleEvidence, sources: ['beat-grid', 'section'] },
      context: {},
    }],
    ['boundary-no-bar-source', {
      evidence: { ...eligibleEvidence, sources: ['audio-envelope', 'section'] },
      context: {},
    }],
    ['boundary-distance-out-of-range', {
      evidence: { ...eligibleEvidence, audioBoundaryDistance: 1.5, barBoundaryDistance: 0.9 },
      context: {},
    }],
    ['boundary-vocal-active', {
      evidence: { ...eligibleEvidence, vocalState: 'ACTIVE' },
      context: {},
    }],
    ['boundary-vocal-unknown-timed-no-silence', {
      evidence: { ...eligibleEvidence, vocalState: 'unknown' },
      context: { timedVocalSection: true },
    }],
    ['boundary-vocal-unknown-timed-measured-silence', {
      evidence: {
        ...eligibleEvidence,
        vocalState: 'unknown',
        silenceAfterMs: 200,
        silenceAfterDb: -60,
      },
      context: { timedVocalSection: true },
    }],
    ['boundary-energy-continues', {
      evidence: { ...eligibleEvidence, levelBeforeDb: -12, levelAfterDb: -13, spectralChange: 0.2 },
      context: {},
    }],
    ['boundary-strong-section-change-bypasses-energy', {
      evidence: { ...eligibleEvidence, levelBeforeDb: -12, levelAfterDb: -13, spectralChange: 0.8 },
      context: {},
    }],
    ['boundary-source-family-dedupe', {
      evidence: {
        ...eligibleEvidence,
        sources: ['RMS', 'rms', 'Level', 'bar', 'downbeat', 'structure'],
      },
      context: {},
    }],
    ['boundary-missing-sources', {
      evidence: { confidence: 0.9 },
      context: {},
    }],
    ['boundary-empty-evidence', {}],
  ];
  return cases.map(([name, { evidence, context }]) => ({
    name,
    input: { fn: 'evaluateCadenceBoundary', evidence, context },
  }));
}

function crossfadeCases() {
  const cases = [
    ['crossfade-default-safe', { fromAvailable: 5, toDuration: 4, fromVocalState: 'inactive', toVocalState: 'inactive' }],
    ['crossfade-default-unsafe', { fromAvailable: 5, toDuration: 4, fromVocalState: 'active', toVocalState: 'inactive' }],
    ['crossfade-safe-requested-long', { fromAvailable: 8, toDuration: 8, fromVocalState: 'inactive', toVocalState: 'inactive', requestedDuration: 10 }],
    ['crossfade-safe-requested-short', { fromAvailable: 5, toDuration: 5, fromVocalState: 'inactive', toVocalState: 'inactive', requestedDuration: 0.4 }],
    ['crossfade-unsafe-requested-long', { fromAvailable: 8, toDuration: 8, fromVocalState: 'active', toVocalState: 'inactive', requestedDuration: 5 }],
    ['crossfade-clamped-by-available', { fromAvailable: 0.5, toDuration: 3, fromVocalState: 'inactive', toVocalState: 'inactive' }],
    ['crossfade-requested-zero', { fromAvailable: 5, toDuration: 5, fromVocalState: 'inactive', toVocalState: 'inactive', requestedDuration: 0 }],
    ['crossfade-unknown-state-is-unsafe', { fromAvailable: 5, toDuration: 5, fromVocalState: 'inactive', toVocalState: 'unknown' }],
    ['crossfade-negative-available', { fromAvailable: -2, toDuration: 'abc', fromVocalState: 'inactive', toVocalState: 'inactive' }],
    ['crossfade-missing-options', {}],
  ];
  return cases.map(([name, options]) => ({
    name,
    input: { fn: 'chooseEndCrossfadeDuration', options },
  }));
}

function buildCases() {
  return [...transitionCases(), ...musicalCases(), ...boundaryCases(), ...crossfadeCases()];
}

// ---------------------------------------------------------------------------
// 录制与序列化
// ---------------------------------------------------------------------------

const FUNCTIONS = {
  classifyTransitionRoute,
  buildMusicalProfile,
  compareMusicalProfiles,
  compareLocalMusicalWindows,
  distanceToWindow,
  estimateKey,
  keyCompatibility,
  nearestReliableWindow,
  evaluateCadenceBoundary,
  chooseEndCrossfadeDuration,
};

function recordCase(spec) {
  const { fn } = spec.input;
  const handler = FUNCTIONS[fn];
  if (!handler) throw new Error(`未知函数：${fn}（用例 ${spec.name}）`);
  const input = spec.input;
  let outputs;
  switch (fn) {
    case 'classifyTransitionRoute':
      outputs = handler(input.opts);
      break;
    case 'buildMusicalProfile':
      outputs = handler(input.noteEvents, input.options);
      break;
    case 'compareMusicalProfiles':
      outputs = handler(input.first, input.second);
      break;
    case 'compareLocalMusicalWindows':
      outputs = handler(input.first, input.second, input.firstTime, input.secondTime);
      break;
    case 'estimateKey':
      outputs = handler(input.profile);
      break;
    case 'keyCompatibility':
      outputs = handler(input.first, input.second);
      break;
    case 'distanceToWindow':
      outputs = handler(input.time, input.window);
      break;
    case 'nearestReliableWindow':
      outputs = handler(input.profile, input.time);
      break;
    case 'evaluateCadenceBoundary':
      outputs = handler(input.evidence, input.context);
      break;
    case 'chooseEndCrossfadeDuration':
      outputs = handler(input.options);
      break;
    default:
      throw new Error(`缺少录制分支：${fn}`);
  }
  return { name: spec.name, input: spec.input, outputs };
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
  writeFixture();
}

main(process.argv.slice(2));
