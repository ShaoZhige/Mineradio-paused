#!/usr/bin/env node
'use strict';

// Records cuefield/mineradio-bridge.js (planCuefieldTransitionFromCache /
// buildLiveTailEvidence) against a small in-memory beat-map cache, so the Rust
// port can be replayed byte-for-byte without running the JS server.
//
//   node scripts/record-cuefield-bridge.js --write
//   node scripts/record-cuefield-bridge.js --check

const fs = require('fs');
const path = require('path');
const { planCuefieldTransitionFromCache, buildLiveTailEvidence } = require(path.join(__dirname, '..', 'cuefield', 'mineradio-bridge.js'));

const FIXTURE = path.join(__dirname, '..', 'crates', 'mineradio-core', 'tests', 'fixtures', 'cuefield-bridge.jsonl');

const flatLevel = (energy, snap) => () => ({ energy, snap, low: 0.45, body: 0.55 });

const SONGS = {
  A: { key: 'night-drive', title: 'Levels', artist: 'Avicii', duration: 96, gridStep: 0.5, level: flatLevel(0.55, 0.24) },
  B: { key: 'peak-rise', title: 'Line Of Sight', artist: 'ODESZA', duration: 96, gridStep: 0.5, level: (time) => (time < 32 ? { energy: 0.42, snap: 0.24 } : { energy: 0.8, snap: 0.66, low: 0.72, body: 0.68 }) },
  C: { key: 'warm-release', title: 'Royals', artist: 'Lorde', duration: 110, gridStep: 0.6, level: (time) => (time < 16 ? { energy: 0.72, snap: 0.62, low: 0.62, body: 0.58 } : { energy: 0.72 - 0.4 * Math.min(1, (time - 16) / 60), snap: 0.62 - 0.44 * Math.min(1, (time - 16) / 60), low: 0.62 - 0.3 * Math.min(1, (time - 16) / 60), body: 0.58 }) },
  E: { key: 'ambient-intro', title: 'Heat Waves', artist: 'Glass Animals', duration: 150, gridStep: 0.75, level: (time) => (time < 8 ? { energy: 0.18, snap: 0.12, low: 0.16 } : { energy: 0.72, snap: 0.34, low: 0.6 }) },
  I: { key: 'tiny-track', title: 'Tiny', artist: 'Stub', duration: 20, gridStep: 0.5, level: flatLevel(0.5, 0.2) },
};

const LRC = {
  A: '[00:16]hold the line\n[00:20]we rise again\n[00:24]hold the line\n[00:28]we rise again\n',
  B: '[00:48]hold the line\n[00:52]we rise again\n[01:12]hold the line\n[01:16]we rise again\n',
  C: '[00:20]hold the line\n[00:24]we rise again\n[00:40]hold the line\n[00:44]we rise again\n',
  E: '[00:24]hold the line\n[00:30]we rise again\n[01:12]hold the line\n[01:18]we rise again\n',
  I: '',
};

// Sparse array form (12 slots) is accepted by normalizeMineradioBeatMap and
// keeps the fixture small.
function makeBeats(song) {
  const count = Math.floor(song.duration / song.gridStep) + 1;
  const beats = [];
  for (let index = 0; index < count; index += 1) {
    const time = Math.round(index * song.gridStep * 1000) / 1000;
    const level = song.level ? song.level(time, index) : {};
    const energy = level.energy == null ? 0.5 : level.energy;
    beats.push([
      time,
      level.strength == null ? Math.max(0.35, energy) : level.strength,
      index % 4 === 0 ? 0.92 : 0.8,
      level.impact == null ? energy : level.impact,
      level.low == null ? 0.42 : level.low,
      level.body == null ? 0.52 : level.body,
      level.snap == null ? 0.24 : level.snap,
      0, 0, 0, 0, song.gridStep,
    ]);
  }
  return beats;
}

const EDGE = {
  A: { audibleStart: 0.1, audibleEnd: 92.5, containerEnd: 96, confidence: 0.86 },
  B: { audibleStart: 0.2, audibleEnd: 93, containerEnd: 96, confidence: 0.9 },
  E: { audibleStart: 0.2, audibleEnd: 146, containerEnd: 150, confidence: 0.9 },
  I: { audibleStart: 0.1, audibleEnd: 19.5, containerEnd: 20, confidence: 0.7 },
};

function entryFor(id, edge) {
  const song = SONGS[id];
  const map = { bpm: 60 / song.gridStep, duration: song.duration, beats: makeBeats(song) };
  if (edge) map.edgeEvidence = Object.assign({}, EDGE[id]);
  return { key: song.key, meta: { title: song.title, artist: song.artist }, map };
}

function cacheFor(spec) {
  const cache = {};
  (spec || []).forEach(([id, edge]) => {
    cache[SONGS[id].key] = entryFor(id, edge === true);
  });
  return cache;
}

function planArgs(from, to, extra) {
  return Object.assign({
    fromKey: SONGS[from].key,
    toKey: SONGS[to].key,
    fromLrc: LRC[from],
    toLrc: LRC[to],
  }, extra || {});
}

const MESSY_BOUNDARY = [
  { time: 48, audioBoundaryDistance: 0.02, spectralChange: 0.7, confidence: 0.82, vocalState: 'ended', sources: ['AUDIO-ENVELOPE ', 'beat-grid', 'bogus', 'stem', 'lyric', 'section', 'audio-envelope'] },
  7,
  { time: 'x', confidence: null, vocalState: 'nope', sources: [null, 3, 'SPECTRAL-CHANGE'] },
  { time: 96, barBoundaryDistance: 0.5, levelDropDb: -13.2, silenceAfterMs: 300, silenceAfterDb: -60, sustainRatio: 0.4, levelBeforeDb: -8, levelAfterDb: -21 },
  [],
  { time: 'NaN' },
];

const MESSY_TAIL = {
  audibleEnd: 92,
  containerEnd: 96,
  toAudibleStart: 0.2,
  requestedDuration: 1.6,
  fromVocalState: 'ended',
  toVocalState: 'inactive',
  confidence: 0.82,
};

const CASES = [
  { name: 'plan-AE-default', fn: 'plan', from: 'A', to: 'E', cache: [['A'], ['E']] },
  { name: 'plan-AB-default', fn: 'plan', from: 'A', to: 'B', cache: [['A'], ['B']] },
  { name: 'plan-EA-default', fn: 'plan', from: 'E', to: 'A', cache: [['E'], ['A']] },
  { name: 'plan-AA-default', fn: 'plan', from: 'A', to: 'A', cache: [['A']] },
  { name: 'plan-AE-clean', fn: 'plan', from: 'A', to: 'E', cache: [['A'], ['E']], extra: { enableCleanBoundary: true, recentRecipes: ['clean-boundary-handoff', 'bass-eq-handoff'] } },
  { name: 'plan-AE-recent-messy', fn: 'plan', from: 'A', to: 'E', cache: [['A'], ['E']], extra: { recentRecipes: ['  quick-safe-fade  ', 42, 'x'.repeat(100), 'bass-eq-handoff', '', 'terminal-rescue', 'clean-boundary-handoff'] } },
  { name: 'plan-AE-minlisen-60', fn: 'plan', from: 'A', to: 'E', cache: [['A'], ['E']], extra: { minimumListenUntil: 60 } },
  { name: 'plan-AE-minlisen-88.5', fn: 'plan', from: 'A', to: 'E', cache: [['A'], ['E']], extra: { minimumListenUntil: 88.5 } },
  { name: 'plan-AE-minlisen-string', fn: 'plan', from: 'A', to: 'E', cache: [['A'], ['E']], extra: { minimumListenUntil: '72.25' } },
  { name: 'plan-AE-live-both-edges', fn: 'plan', from: 'A', to: 'E', cache: [['A', true], ['E', true]], extra: { enableLiveEndCrossfadeFallback: true } },
  { name: 'plan-AE-live-from-only', fn: 'plan', from: 'A', to: 'E', cache: [['A', true], ['E']], extra: { enableLiveEndCrossfadeFallback: true } },
  { name: 'plan-AB-live-both-edges', fn: 'plan', from: 'A', to: 'B', cache: [['A', true], ['B', true]], extra: { enableLiveEndCrossfadeFallback: true } },
  { name: 'plan-AE-live-cadence-skip', fn: 'plan', from: 'A', to: 'E', cache: [['A', true], ['E', true]], extra: { enableLiveEndCrossfadeFallback: true, enableCadenceFallback: true, boundaryEvidence: MESSY_BOUNDARY, tailEvidence: MESSY_TAIL } },
  { name: 'plan-AE-cadence-messy', fn: 'plan', from: 'A', to: 'E', cache: [['A'], ['E']], extra: { enableCadenceFallback: true, boundaryEvidence: MESSY_BOUNDARY, tailEvidence: MESSY_TAIL } },
  { name: 'plan-AE-cadence-empty', fn: 'plan', from: 'A', to: 'E', cache: [['A'], ['E']], extra: { enableCadenceFallback: true, boundaryEvidence: [], tailEvidence: {} } },
  { name: 'plan-CB-cadence-clean', fn: 'plan', from: 'C', to: 'B', cache: [['C'], ['B']], extra: { enableCadenceFallback: true, enableCleanBoundary: true, boundaryEvidence: [{ time: 48, confidence: 0.8, vocalState: 'ended', sources: ['stem', 'section'] }], tailEvidence: { audibleEnd: 108, containerEnd: 110, toAudibleStart: 0.4, confidence: 0.8, fromVocalState: 'ended', toVocalState: 'active' } } },
  { name: 'plan-AE-synthetic-version', fn: 'plan', from: 'A', to: 'E', cache: [['A'], ['E']], extra: { syntheticBridgeEnabled: true, version: { cuefield: '1.2.3' } } },
  { name: 'plan-AB-synthetic-magic', fn: 'plan', from: 'A', to: 'B', cache: [['A'], ['B']], extra: { syntheticBridgeEnabled: true } },
  { name: 'plan-IA-techfail', fn: 'plan', from: 'I', to: 'A', cache: [['I'], ['A']], extra: { minimumListenUntil: 45 } },
  { name: 'plan-cache-miss-from', fn: 'plan', from: 'A', to: 'E', cache: [['E']] },
  { name: 'plan-cache-miss-to', fn: 'plan', from: 'A', to: 'E', cache: [['A']] },
  { name: 'plan-keys-required', fn: 'plan', from: 'A', to: 'E', cache: [], extra: { fromKey: '   ' } },
  { name: 'tail-ok', fn: 'tail', fromEntry: 'A', toEntry: 'E' },
  { name: 'tail-missing-to-edge', fn: 'tail', fromEntry: 'A', toEntry: 'E', toEdge: false },
  { name: 'tail-clamped', fn: 'tail', fromEntry: 'A', toEntry: 'B', clamp: true },
  { name: 'tail-invalid-confidence', fn: 'tail', fromEntry: 'A', toEntry: 'B', confidence: 0.4 },
];

function roundTrip(value) {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

function tailEntries(spec) {
  const fromMap = entryFor(spec.fromEntry, true);
  const toMap = entryFor(spec.toEntry, spec.toEdge === false ? false : true);
  if (spec.clamp) {
    fromMap.map.edgeEvidence = { audibleStart: 0.05, audibleEnd: 96.3, containerEnd: 96.3, confidence: 0.9 };
  }
  if (spec.confidence != null) {
    toMap.map.edgeEvidence = Object.assign({}, EDGE[spec.toEntry], { confidence: spec.confidence });
  }
  return { fromEntry: fromMap, toEntry: toMap };
}

function recordCase(spec) {
  if (spec.fn === 'tail') {
    const args = tailEntries(spec);
    return { name: spec.name, fn: spec.fn, args, outputs: roundTrip(buildLiveTailEvidence(args.fromEntry, args.toEntry)) };
  }
  const cache = cacheFor(spec.cache);
  const args = planArgs(spec.from, spec.to, spec.extra);
  let outputs;
  try {
    outputs = roundTrip(planCuefieldTransitionFromCache(Object.assign({ readBeatMapCache: (key) => cache[key] || null }, args)));
  } catch (error) {
    outputs = { __throws__: { name: error.name, message: error.message, code: error.code == null ? null : error.code } };
  }
  return { name: spec.name, fn: spec.fn, args, cache, outputs };
}

function firstDifference(expectedText, actualText) {
  const expected = expectedText.split('\n');
  const actual = actualText.split('\n');
  const limit = Math.max(expected.length, actual.length);
  for (let index = 0; index < limit; index += 1) {
    if (expected[index] !== actual[index]) {
      return {
        line: index + 1,
        expected: expected[index] === undefined ? '<missing line>' : expected[index].slice(0, 400),
        actual: actual[index] === undefined ? '<missing line>' : actual[index].slice(0, 400),
      };
    }
  }
  return null;
}

function main() {
  const write = process.argv.includes('--write');
  const check = process.argv.includes('--check');
  if (!write && !check) {
    console.error('usage: node scripts/record-cuefield-bridge.js --write | --check');
    process.exit(2);
  }
  const records = CASES.map(recordCase);
  const text = `${records.map((record) => JSON.stringify(record)).join('\n')}\n`;
  const rel = path.relative(path.join(__dirname, '..'), FIXTURE).replace(/\\/g, '/');
  if (write) {
    fs.mkdirSync(path.dirname(FIXTURE), { recursive: true });
    fs.writeFileSync(FIXTURE, text);
    console.log(`wrote ${rel} (${records.length} cases, ${Buffer.byteLength(text)} bytes)`);
  }
  if (check) {
    if (!fs.existsSync(FIXTURE)) {
      console.error(`missing fixture: ${rel} (run with --write first)`);
      process.exit(1);
    }
    const expected = fs.readFileSync(FIXTURE, 'utf8');
    if (expected !== text) {
      const diff = firstDifference(expected, text);
      console.error(`drift detected in ${rel}: line ${diff ? diff.line : '?'}`);
      if (diff) {
        console.error(`  expected: ${diff.expected}`);
        console.error(`  actual:   ${diff.actual}`);
      }
      process.exit(1);
    }
    console.log(`ok ${rel} (${records.length} cases, ${Buffer.byteLength(text)} bytes)`);
  }
}

main();
