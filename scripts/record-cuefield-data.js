#!/usr/bin/env node
/**
 * 录制 `cuefield/` 数据层五个模块的行为，产出 Rust 回放 fixture。
 *
 * 被测模块（纯函数、零副作用，可以直接 require）：
 *   cuefield/planner-contracts.js
 *   cuefield/lrc-anchors.js
 *   cuefield/cue-profile.js
 *   cuefield/shadow-diagnostics.js
 *   cuefield/structure-map.js
 *
 * 每个 case 只喂 `input`，`outputs` 全部由 JS 自己算出 —— 绝不手抄复述逻辑，
 * 否则手抄笔误会被一起固化进 fixture。
 *
 * 组合顺序照抄真实调用方（见 `cuefield/` 里的用法）：
 *   1. `parseLrc(input.lrc)` 得到 lrcLines
 *   2. `buildCueProfile({map, track, candidates})`，其中 map 合并
 *      `musicalProfile` / `audioMetrics`
 *   3. `buildShadowDiagnostics(profile)`（profile 内部本来也会调用一次）
 *   4. `buildStructureMap({profile, lrcLines})`
 *   5. 三个 `resolveListeningFloor`：结构图可信 / 固定不可信 map / duration=0
 *
 * 用法：
 *   node scripts/record-cuefield-data.js --write   # 产出 fixture（默认）
 *   node scripts/record-cuefield-data.js --check   # 校验现有 fixture 未漂移
 */

'use strict';

const fs = require('fs');
const path = require('path');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_DIR = path.join(REPO_ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures');
const FIXTURE_PATH = path.join(FIXTURE_DIR, 'cuefield-data-cases.jsonl');

const {
  fallbackListenFloor,
  overlapContractFor,
  resolveListeningFloor,
  scoreOverlapContract,
} = require(path.join(REPO_ROOT, 'cuefield', 'planner-contracts.js'));
const {
  findHookEntry,
  findOutgoingPhrase,
  findSectionEntries,
  findSectionEntry,
  parseLrc,
} = require(path.join(REPO_ROOT, 'cuefield', 'lrc-anchors.js'));
const { buildCueProfile } = require(path.join(REPO_ROOT, 'cuefield', 'cue-profile.js'));
const {
  buildShadowDiagnostics,
} = require(path.join(REPO_ROOT, 'cuefield', 'shadow-diagnostics.js'));
const { buildStructureMap } = require(path.join(REPO_ROOT, 'cuefield', 'structure-map.js'));

// ---------------------------------------------------------------------------
// 确定性构造工具（禁 Date.now / Math.random）
// ---------------------------------------------------------------------------

/** 生成一串等间隔 beat；`index % 4 === 0` 在 isDownbeat 里天然成为 downbeat。 */
function makeBeats(count, step, start = 0, overrides = {}) {
  const beats = [];
  for (let index = 0; index < count; index += 1) {
    const time = start + index * step;
    beats.push({
      time,
      low: 0.3 + (index % 5) * 0.02,
      body: 0.4 + (index % 3) * 0.03,
      snap: 0.2 + (index % 7) * 0.01,
      strength: index % 4 === 0 ? 0.92 : 0.46,
      confidence: index % 4 === 0 ? 0.9 : 0.7,
      ...overrides,
    });
  }
  return beats;
}

/** 多行 LRC 文本，句尾统一换行（parseLrc 自己 split）。 */
function lrcText(lines) {
  return lines.join('\n') + '\n';
}

// ---------------------------------------------------------------------------
// 用例
// ---------------------------------------------------------------------------

function buildCases() {
  return [
    {
      name: 'empty-input',
      map: {},
      track: {},
      candidates: [],
      lrc: '',
    },
    {
      name: 'simple-steady-grid',
      map: {
        beats: makeBeats(96, 0.5),
        musicalProfile: { energy: 0.62, key: 'A minor', bpm: 120 },
      },
      track: { duration: 90, title: 'steady' },
      candidates: [
        { role: 'entry', type: 'intro', time: 0, confidence: 0.7 },
        { role: 'exit', type: 'outro', time: 84, confidence: 0.6 },
      ],
      lrc: lrcText([
        '[00:00.00]first light',
        '[00:10.200]hold the line',
        '[00:20.400]we are rising',
        '[00:30.600]hold the line',
        '[00:40.800]we are rising',
      ]),
      preferAfter: 30,
      preferAfterBefore: 45,
      outgoingBefore: 80,
      outgoingLookback: 24,
    },
    {
      name: 'explicit-grid-step',
      map: {
        gridStep: 0.4,
        beats: makeBeats(40, 0.4),
      },
      track: { duration: 120, title: 'grid0.4' },
      candidates: [],
      lrc: lrcText([
        '[00:05.000]the intro breathes',
        '[00:25.000]the intro breathes',
        '[00:45.000]the drop arrives',
      ]),
      preferAfter: 30,
    },
    {
      name: 'camera-beats-fallback',
      map: {
        cameraBeats: makeBeats(64, 0.6, 0.1),
        musicalProfile: { mood: 'warm' },
      },
      track: { duration: 60 },
      candidates: [{ role: 'entry', type: 'entry', time: 12.5 }],
      lrc: lrcText(['[00:02.00]camera light', '[00:22.00]camera light']),
      preferAfter: 10,
      outgoingBefore: 50,
    },
    {
      name: 'grid-beats-override',
      map: {
        beats: makeBeats(48, 0.5),
        gridBeats: makeBeats(24, 1.0),
        gridStep: 0.5,
      },
      track: { duration: 48 },
      candidates: [],
      lrc: lrcText(['[00:03.000]short phrase', '[00:33.000]short phrase']),
    },
    {
      name: 'unsorted-derived-grid',
      map: {
        beats: [
          { time: 6.0, low: 0.5, body: 0.6, snap: 0.3 },
          { time: null },
          { time: '12px' },
          { time: 0, low: 0 },
          { time: 1.5, low: 'x', body: 0.7 },
          { time: 3.0, impact: 0.95 },
          { time: 4.5, strength: 0.8 },
          { time: 0.75, body: 0.4 },
          { time: 2.25, snap: 0.5 },
          { time: 5.25, low: null },
          { time: 0.375, confidence: 0.2 },
        ].reverse(),
      },
      track: { duration: 30 },
      candidates: [],
      lrc: lrcText(['[00:01.000]tiny', '[00:02.000]tiny']),
      preferAfter: 0,
    },
    {
      name: 'lrc-repeated-hook',
      map: {
        beats: makeBeats(128, 0.5),
        musicalProfile: { energy: 0.8, key: 'C# minor' },
      },
      track: { duration: 180 },
      candidates: [
        { role: 'entry', type: 'entry', time: 20, confidence: 0.8 },
        { role: 'exit', type: 'release', time: 150, confidence: 0.55 },
      ],
      lrc: lrcText([
        '[00:00.000]soft intro breathing',
        '[00:10.000]count the seconds down',
        '[00:20.000]hold on to the feeling',
        '[00:24.000]we are never coming down',
        '[00:30.000]build it up again',
        '[00:40.000]hold on to the feeling',
        '[00:44.000]we are never coming down',
        '[00:60.000]hold on to the feeling',
        '[00:64.000]we are never coming down',
      ]),
      preferAfter: 30,
      preferAfterBefore: 44,
      outgoingBefore: 120,
      outgoingLookback: 30,
    },
    {
      name: 'lrc-colon-fraction',
      map: {
        beats: makeBeats(64, 0.75),
      },
      track: { duration: 100 },
      candidates: [],
      lrc: lrcText([
        '[00:12:50]colon fraction line',
        '[00:30.250]dot fraction line',
        '[01:02:05]late colon line',
        '[01:02.500]late dot line',
      ]),
      preferAfter: 5,
      preferAfterBefore: 60,
      outgoingBefore: 62,
      outgoingLookback: 60,
    },
    {
      name: 'lrc-empty-text-lines',
      map: {
        beats: makeBeats(32, 0.5),
      },
      track: { duration: 40 },
      candidates: [],
      lrc: lrcText([
        '[00:01.000]',
        '[00:02.000]   ',
        'not a lyric at all',
        '[00:03.000]actual words here',
        '[00:04.000]actual words here',
        '[00:05.000] ',
        '[00:20.000]bridge line maybe',
      ]),
      preferAfter: 30,
    },
    {
      name: 'candidates-rich',
      map: {
        beats: makeBeats(64, 0.5),
      },
      track: { duration: 150 },
      candidates: [
        { role: 'entry', type: 'intro', time: 4, confidence: 0.72 },
        { role: 'entry', type: 'hook', time: 32, confidence: 0.91 },
        { role: 'entry', type: 'entry', time: 64 },
        { role: 'exit', type: 'outro', time: 140, confidence: 0.4 },
        { role: 'exit', type: 'release', time: 120, confidence: 0.88 },
        { role: 'exit', type: 'phrase-boundary', time: 100, confidence: 0.5 },
        { role: 'entry', type: 'post-hook-boundary', time: 96 },
      ],
      lrc: lrcText(['[00:30.000]hook words here', '[00:34.000]hook words here']),
      preferAfter: 25,
      outgoingBefore: 130,
      outgoingLookback: 20,
    },
    {
      name: 'audio-metrics-out-of-range',
      map: {
        beats: makeBeats(48, 0.5),
        audioMetrics: { shortTermLufs: 20, truePeakDbtp: -100 },
        musicalProfile: { loudness: 'bad' },
      },
      track: { duration: 100 },
      candidates: [],
      lrc: lrcText(['[00:09.000]range check line']),
      preferAfter: 0,
    },
    {
      name: 'audio-metrics-valid',
      map: {
        beats: makeBeats(48, 0.5),
        audioMetrics: { shortTermLufs: -14.26, truePeakDbtp: -0.4 },
      },
      track: { duration: 100 },
      candidates: [],
      lrc: lrcText(['[00:09.000]range check line']),
      preferAfter: 0,
    },
    {
      name: 'duration-zero',
      map: {
        beats: [],
        duration: 0,
      },
      track: { duration: 0 },
      candidates: [],
      lrc: '',
      preferAfter: 0,
    },
    {
      name: 'long-track-deep-hook',
      map: {
        beats: makeBeats(128, 0.4),
        musicalProfile: { energy: 0.9, danceability: 0.7 },
      },
      track: { duration: 200, title: 'long' },
      candidates: [
        { role: 'entry', type: 'entry', time: 24, confidence: 0.66 },
        { role: 'exit', type: 'release', time: 176, confidence: 0.7 },
      ],
      lrc: lrcText([
        '[00:00.000]ambient start',
        '[00:24.000]the storm is coming',
        '[00:28.000]and we run into it',
        '[00:44.000]the storm is coming',
        '[00:48.000]and we run into it',
        '[00:88.000]the storm is coming',
        '[00:92.000]and we run into it',
      ]),
      preferAfter: 30,
      preferAfterBefore: 48,
      outgoingBefore: 180,
      outgoingLookback: 40,
    },
    {
      name: 'prefer-after-early',
      map: {
        beats: makeBeats(64, 0.5),
      },
      track: { duration: 120 },
      candidates: [],
      lrc: lrcText([
        '[00:03.000]early repeated words',
        '[00:05.000]early repeated words',
        '[00:07.000]early repeated words',
        '[00:50.000]late repeated words',
        '[00:52.000]late repeated words',
      ]),
      preferAfter: 5,
      preferAfterBefore: 20,
    },
    {
      name: 'musical-profile-only',
      map: {},
      track: { duration: 60 },
      candidates: [],
      musicalProfile: { energy: 0.4, key: 'unknown', valence: 0.2 },
      audioMetrics: { shortTermLufs: 'x', truePeakDbtp: null },
      lrc: '',
    },
    {
      // 前半段低能量、后半段高能量：signaturePhrase 应该走 `sustained`（beat-only drop 0.62）。
      name: 'beat-only-sustained-drop',
      map: {
        beats: makeBeats(96, 0.5).map((beat, index) => ({
          ...beat,
          strength: index < 32 ? 0.2 : 0.95,
          low: index < 32 ? 0.2 : 0.8,
          body: index < 32 ? 0.2 : 0.8,
          snap: index < 32 ? 0.1 : 0.6,
        })),
      },
      track: { duration: 48, title: 'sustained' },
      candidates: [],
      lrc: '',
    },
    {
      // 能量递减 + 时间抖动：命中 tempo drift、release 型 exit、latePenalty。
      name: 'release-exits-jitter',
      map: {
        beats: makeBeats(128, 0.5).map((beat, index) => ({
          ...beat,
          time: index * 0.5 + ((index * 7) % 5 - 2) * 0.01,
          strength: Math.max(0.05, 0.95 - index * 0.007),
          low: Math.max(0.05, 0.7 - index * 0.005),
          body: Math.max(0.05, 0.8 - index * 0.006),
          snap: Math.max(0.05, 0.6 - index * 0.004),
        })),
      },
      track: { duration: 120, title: 'decay' },
      candidates: [
        { role: 'intro', type: 'intro', time: 0 },
        { role: 'exit', type: 'outro', time: 112, confidence: 0.5 },
      ],
      lrc: '',
    },
    {
      // 相邻 bar 能量高低交替 + 全 beat 高置信：命中 shadow.phrase.stable。
      name: 'shadow-phrase-stable',
      map: {
        beats: makeBeats(96, 0.5).map((beat, index) => {
          const bar = Math.floor(index / 4);
          const strong = bar % 2 === 0;
          return {
            ...beat,
            low: 0.05,
            body: strong ? 0.9 : 0.05,
            snap: strong ? 0.9 : 0.05,
            strength: strong ? 0.95 : 0.1,
            confidence: 0.85,
          };
        }),
      },
      track: { duration: 48, title: 'alternating' },
      candidates: [],
      lrc: '',
    },
    {
      // `isDownbeat` 的显式标记分支：phrase:true / combo。
      name: 'downbeat-flags',
      map: {
        beats: makeBeats(32, 0.5).map((beat, index) => {
          if (index === 2) return { ...beat, phrase: true };
          if (index === 6) return { ...beat, combo: 'DOWNBEAT' };
          if (index === 10) return { ...beat, downbeat: false, combo: 'downbeat' };
          return beat;
        }),
      },
      track: { duration: 16 },
      candidates: [],
      lrc: 'no timestamp at all\n',
    },
    {
      // 只有一个 downbeat：bars/phrases 为空，structure 走 natural-tail exit。
      name: 'single-downbeat-natural-tail',
      map: { beats: makeBeats(4, 0.5) },
      track: { duration: 60, title: 'tail' },
      candidates: [],
      lrc: '',
    },
  ];
}

// ---------------------------------------------------------------------------
// 录制
// ---------------------------------------------------------------------------

/** 固定的一组 (overlap, contract)，覆盖命中 / 区间外 / 非法 contract / 字符串数字。 */
const OVERLAP_SCORE_PROBES = [
  { overlap: 0, contract: { min: 0, max: 0 } },
  { overlap: 1.7, contract: { min: 1.2, max: 2.6 } },
  { overlap: 0.5, contract: { min: 1.2, max: 2.6 } },
  { overlap: 3.5, contract: { min: 1.2, max: 2.6 } },
  { overlap: -1, contract: { min: 0, max: 0 } },
  { overlap: 4, contract: { min: 'x', max: 3 } },
  { overlap: 2, contract: { min: 3, max: 1 } },
  { overlap: '2.4', contract: { min: 2, max: 3 } },
  { overlap: 'not-a-number', contract: { min: 0, max: 5 } },
  { overlap: 6, contract: null },
  { overlap: 6, contract: { min: 5, max: 9 } },
  { overlap: 3, contract: { min: -1, max: 2 } },
];

function recordCase(spec) {
  const input = {
    map: spec.map === undefined ? {} : spec.map,
    track: spec.track === undefined ? {} : spec.track,
    candidates: spec.candidates === undefined ? [] : spec.candidates,
    lrc: spec.lrc === undefined ? '' : spec.lrc,
  };
  if (spec.musicalProfile !== undefined) input.musicalProfile = spec.musicalProfile;
  if (spec.audioMetrics !== undefined) input.audioMetrics = spec.audioMetrics;
  if (spec.preferAfter !== undefined) input.preferAfter = spec.preferAfter;
  if (spec.preferAfterBefore !== undefined) input.preferAfterBefore = spec.preferAfterBefore;
  if (spec.outgoingBefore !== undefined) input.outgoingBefore = spec.outgoingBefore;
  if (spec.outgoingLookback !== undefined) input.outgoingLookback = spec.outgoingLookback;

  const lrcLines = parseLrc(input.lrc);

  // `buildCueProfile` 只从 map 里读 musicalProfile / audioMetrics；顶层字段优先，
  // 但**只有显式给了才覆盖**，否则会把手写进 map 里的值抹成 undefined。
  const map = { ...input.map };
  if (input.musicalProfile !== undefined) map.musicalProfile = input.musicalProfile;
  if (input.audioMetrics !== undefined) map.audioMetrics = input.audioMetrics;
  const track = input.track;
  const candidates = input.candidates;
  const cueProfile = buildCueProfile({ map, track, candidates });
  const shadowDiagnostics = buildShadowDiagnostics(cueProfile);
  const structureMap = buildStructureMap({ profile: cueProfile, lrcLines });

  // `pretend listening floor` 的 duration 与播放器一致：优先 track.duration。
  const durationSec = Number(track && track.duration) || 0;
  const sectionOpts = { preferAfter: input.preferAfter, before: input.preferAfterBefore };
  const outgoingOpts = { before: input.outgoingBefore, maxLookback: input.outgoingLookback };

  const outputs = {
    fallbackListenFloor: fallbackListenFloor(durationSec),
    resolveListeningFloor: {
      trusted: resolveListeningFloor(structureMap, durationSec),
      fallback: resolveListeningFloor(
        { structureSource: 'fallback', structureConfidence: 0.3, protectedUntil: 45 },
        durationSec,
      ),
      floor: resolveListeningFloor(structureMap, 0),
    },
    overlapContractFor: {
      clean: overlapContractFor('clean-boundary-handoff'),
      unknown: overlapContractFor('definitely-not-a-recipe'),
    },
    scoreOverlapContract: OVERLAP_SCORE_PROBES.map(({ overlap, contract }) => ({
      overlap,
      contract,
      score: scoreOverlapContract(overlap, contract),
    })),
    parseLrc: lrcLines,
    sectionEntries: findSectionEntries(lrcLines, sectionOpts),
    sectionEntry: findSectionEntry(lrcLines, sectionOpts),
    hookEntry: findHookEntry(lrcLines, sectionOpts),
    outgoingPhrase: findOutgoingPhrase(lrcLines, outgoingOpts),
    cueProfile,
    shadowDiagnostics,
    structureMap,
  };

  return { name: spec.name, input, outputs };
}

function render() {
  const lines = buildCases().map((spec) => JSON.stringify(recordCase(spec)));
  return lines.join('\n') + '\n';
}

function firstDifference(expected, actual) {
  const expectedLines = expected.split('\n');
  const actualLines = actual.split('\n');
  const max = Math.max(expectedLines.length, actualLines.length);
  for (let index = 0; index < max; index += 1) {
    if (expectedLines[index] !== actualLines[index]) {
      return { line: index + 1, expected: expectedLines[index], actual: actualLines[index] };
    }
  }
  return null;
}

function main() {
  const args = process.argv.slice(2);
  const wantWrite = args.includes('--write');
  const wantCheck = args.includes('--check');
  if (wantWrite && wantCheck) {
    console.error('--write 与 --check 只能选一个');
    process.exit(2);
  }
  const cases = renderedCaseCount();
  const rendered = render();
  if (!wantCheck) {
    // 默认（含显式 `--write`）写 fixture。
    fs.mkdirSync(FIXTURE_DIR, { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, rendered, 'utf8');
    console.log(`wrote ${path.relative(REPO_ROOT, FIXTURE_PATH)} (${cases} cases)`);
    return;
  }
  if (!fs.existsSync(FIXTURE_PATH)) {
    console.error(`fixture 不存在：${FIXTURE_PATH}（先跑 --write）`);
    process.exit(1);
  }
  const existing = fs.readFileSync(FIXTURE_PATH, 'utf8');
  if (existing === rendered) {
    console.log(`fixture OK (${cases} cases)`);
    return;
  }
  const diff = firstDifference(existing, rendered);
  console.error('fixture 漂移：');
  if (diff) {
    console.error(`  第 ${diff.line} 行`);
    console.error(`  fixture: ${String(diff.expected).slice(0, 400)}`);
    console.error(`  current: ${String(diff.actual).slice(0, 400)}`);
  }
  process.exit(1);
}

function renderedCaseCount() {
  return buildCases().length;
}

main();
