#!/usr/bin/env node
'use strict';

// Records fixtures for the transition window planner and the bridge planner.
// Every case runs the real cuefield chain: track beat map -> normalize -> section
// candidates -> cue profile -> structure map, then the planner under test.
// Arguments are stored JSON-round-tripped (so undefined/NaN follow the same
// projection the Rust replay sees) and trimmed to the fields the planners read.

const fs = require('fs');
const path = require('path');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_PATH = path.join(REPO_ROOT, 'crates/mineradio-core/tests/fixtures/cuefield-windows.jsonl');

const { normalizeMineradioBeatMap } = require(path.join(REPO_ROOT, 'cuefield', 'adapter-mineradio.js'));
const { parseLrc } = require(path.join(REPO_ROOT, 'cuefield', 'lrc-anchors.js'));
const { analyzeSectionCandidates } = require(path.join(REPO_ROOT, 'cuefield', 'section-candidates.js'));
const { buildCueProfile } = require(path.join(REPO_ROOT, 'cuefield', 'cue-profile.js'));
const { buildStructureMap } = require(path.join(REPO_ROOT, 'cuefield', 'structure-map.js'));
const { chooseTransitionWindow, isAnchoredLandingDiagnosticValid } = require(path.join(REPO_ROOT, 'cuefield', 'transition-window-planner.js'));
const { planBridge } = require(path.join(REPO_ROOT, 'cuefield', 'bridge-planner.js'));

function makeBeats(spec) {
  const gridStep = spec.gridStep;
  const count = Math.floor(spec.duration / gridStep) + 1;
  const beats = [];
  for (let index = 0; index < count; index += 1) {
    const time = Math.round(index * gridStep * 1000) / 1000;
    const base = spec.level ? spec.level(time, index) : {};
    const energy = base.energy == null ? 0.5 : base.energy;
    const snap = base.snap == null ? 0.24 : base.snap;
    beats.push({
      time,
      low: base.low == null ? 0.42 : base.low,
      body: base.body == null ? 0.52 : base.body,
      snap,
      impact: base.impact == null ? energy : base.impact,
      strength: base.strength == null ? Math.max(0.35, energy) : base.strength,
      energy,
      confidence: index % 4 === 0 ? 0.92 : 0.8,
    });
  }
  return beats;
}

function makeSong(opts) {
  return {
    id: opts.id,
    title: opts.title,
    artist: opts.artist,
    beatMap: { bpm: 60 / opts.gridStep, duration: opts.duration, beats: makeBeats(opts) },
  };
}

const flat = (energy, snap) => () => ({ energy, snap, low: 0.45, body: 0.55 });

function toTrack(song) {
  return { id: song.id, title: song.title, artist: song.artist, duration: song.beatMap.duration };
}

function analyzeEntry(song, lrcText) {
  const entry = { track: toTrack(song), map: { ...song.beatMap } };
  const normalized = normalizeMineradioBeatMap(entry.track, entry.map);
  const fixtureMap = {
    ...entry.map,
    duration: normalized.analysis.duration,
    gridStep: normalized.analysis.gridStep,
    beats: normalized.analysis.beats,
    gridBeats: normalized.analysis.beats,
  };
  const lrcLines = parseLrc(lrcText);
  const fixture = { track: normalized.track, map: fixtureMap };
  const analysis = analyzeSectionCandidates({ fixture, lrcLines });
  const baseProfile = buildCueProfile({ track: analysis.track, map: fixtureMap, candidates: analysis.candidates });
  const structureMap = buildStructureMap({ profile: baseProfile, lrcLines });
  const candidates = [...analysis.candidates, ...structureMap.exitCandidates, ...structureMap.entryCandidates];
  return {
    ...analysis,
    candidates,
    structureMap,
    musicalProfile: fixtureMap.musicalProfile || null,
    cueProfile: buildCueProfile({ track: analysis.track, map: fixtureMap, candidates }),
  };
}

const A = makeSong({ id: 'night-drive', title: 'Levels', artist: 'Avicii', duration: 96, gridStep: 0.5, level: flat(0.55, 0.24) });
const B = makeSong({
  id: 'peak-rise', title: 'Line Of Sight', artist: 'Odesza', duration: 96, gridStep: 0.5,
  level: (time) => (time < 32
    ? { energy: 0.42 + 0.1 * Math.min(1, time / 32), snap: 0.24, low: 0.42, body: 0.48 }
    : { energy: 0.76 + 0.06 * Math.min(1, (time - 32) / 32), snap: 0.66, low: 0.72, body: 0.68 }),
});
const C = makeSong({
  id: 'warm-release', title: 'Royals', artist: 'Lorde', duration: 110, gridStep: 0.6,
  level: (time) => (time < 16
    ? { energy: 0.72, snap: 0.62, low: 0.62, body: 0.58 }
    : { energy: 0.72 - 0.4 * Math.min(1, (time - 16) / 60), snap: 0.62 - 0.44 * Math.min(1, (time - 16) / 60), low: 0.62 - 0.3 * Math.min(1, (time - 16) / 60), body: 0.58 }),
});
const D = makeSong({ id: 'warehouse', title: 'Lithium', artist: 'Nirvana', duration: 128, gridStep: 0.75, level: flat(0.5, 0.3) });
const E = makeSong({
  id: 'ambient-intro', title: 'Heat Waves', artist: 'Glass Animals', duration: 150, gridStep: 0.75,
  level: (time) => (time < 8 ? { energy: 0.18, snap: 0.12, low: 0.16 } : { energy: 0.72, snap: 0.34, low: 0.6 }),
});
const F = makeSong({ id: 'stub-track', title: 'Lacrimosa', artist: 'Apashe', duration: 2, gridStep: 0.5, level: flat(0.4, 0.2) });
const G = makeSong({ id: 'short-live', title: 'Short', artist: 'Apashe', duration: 10, gridStep: 0.5, level: flat(0.4, 0.2) });
const H = makeSong({
  id: 'late-signature', title: 'Something In The Way', artist: 'Nirvana', duration: 96, gridStep: 0.5,
  level: (time) => (time < 8 ? { energy: 0.3, snap: 0.2, low: 0.3 } : { energy: 0.58, snap: 0.3, low: 0.5 }),
});
const I = makeSong({
  id: 'vocal-ending', title: 'Heart Shaped Box', artist: 'Nirvana', duration: 104, gridStep: 0.5,
  level: (time) => (time < 8 ? { energy: 0.32, snap: 0.22, low: 0.3 } : { energy: 0.62, snap: 0.32, low: 0.52 }),
});

const LRC = {
  A: '[00:16]hold the line\n[00:20]we rise again\n[00:24]hold the line\n[00:28]we rise again\n',
  B: '[00:48]hold the line\n[00:52]we rise again\n[01:12]hold the line\n[01:16]we rise again\n',
  C: '[00:20]hold the line\n[00:24]we rise again\n[00:40]hold the line\n[00:44]we rise again\n',
  D: '',
  E: '[00:24]hold the line\n[00:30]we rise again\n[01:12]hold the line\n[01:18]we rise again\n',
  F: '',
  G: '',
  H: '[01:28]hold the line\n[01:30]we rise again\n[01:34]hold the line\n[01:35]we rise again\n',
  I: '[01:00]hold the line\n[01:04]we rise again\n[01:36]hold the line\n[01:40]we rise again\n',
};

const SONGS = { A, B, C, D, E, F, G, H, I };
const analysis = {};
for (const key of Object.keys(SONGS)) analysis[key] = analyzeEntry(SONGS[key], LRC[key]);

// Only keep the candidate fields the planners read; custom scale / evidence
// payloads are not needed to replay the planning decisions.
function trimCandidate(candidate) {
  if (!candidate || typeof candidate !== 'object') return candidate;
  const picked = {};
  for (const key of [
    'type', 'role', 'source', 'time', 'landingAt', 'playFrom', 'landingType', 'confidence',
    'resolvesTo', 'evidence', 'energyBefore', 'energyAfter', 'latePenalty', 'exitRatio',
    'repeatedLineCount', 'repeatedBlockCount', 'sustainedEnergy', 'start', 'end',
  ]) {
    if (candidate[key] !== undefined) picked[key] = candidate[key];
  }
  return picked;
}

function trimProfile(profile) {
  if (!profile) return null;
  const source = profile;
  const bars = (source.bars || []).map((bar) => ({
    start: bar.start, end: bar.end, energy: bar.energy, lowDensity: bar.lowDensity,
    bodyDensity: bar.bodyDensity, snapDensity: bar.snapDensity, beatStability: bar.beatStability,
  }));
  const downbeats = (source.downbeats || []).map((beat) => ({ time: beat.time, confidence: beat.confidence }));
  const windows = source.windows || {};
  const cuePoints = source.cuePoints || {};
  const gridQuality = source.gridQuality || {};
  return {
    track: source.track, duration: source.duration, bpm: source.bpm, gridStep: source.gridStep,
    downbeats, bars,
    windows: { energy: windows.energy || [], bass: windows.bass || [], vocal: windows.vocal || [] },
    cuePoints: {
      outroStart: cuePoints.outroStart, introStart: cuePoints.introStart,
      firstStrongDownbeat: cuePoints.firstStrongDownbeat, firstVocal: cuePoints.firstVocal,
    },
    gridQuality: {
      downbeatConfidence: gridQuality.downbeatConfidence, beatStability: gridQuality.beatStability,
      downbeatCount: gridQuality.downbeatCount, beatCount: gridQuality.beatCount,
    },
    candidates: source.candidates || [],
    musicalProfile: source.musicalProfile || null,
  };
}

function trimAnalysis(entry) {
  return { ...entry, cueProfile: trimProfile(entry.cueProfile) };
}

function trimBridgeAnalysis(entry) {
  const structure = entry.structureMap || {};
  const profile = entry.cueProfile || {};
  return {
    cueProfile: {
      bpm: profile.bpm,
      duration: profile.duration,
      gridStep: profile.gridStep,
      downbeats: (profile.downbeats || []).map((beat) => ({ time: beat.time })),
    },
    structureMap: {
      protectedUntil: structure.protectedUntil,
      duration: structure.duration,
      exitCandidates: structure.exitCandidates || [],
      entryCandidates: structure.entryCandidates || [],
      sections: structure.sections || [],
    },
  };
}

function trimPlan(plan) {
  if (!plan || typeof plan !== 'object') return null;
  return {
    policy: {
      route: plan.policy ? plan.policy.route : undefined,
      compatibilityClass: plan.policy ? plan.policy.compatibilityClass : undefined,
    },
    score: plan.score,
    timeline: plan.timeline,
    exit: plan.exit,
  };
}

function roundTrip(value) {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

const BOUNDARY_OK = {
  time: 48,
  audioBoundaryDistance: 0.02,
  barBoundaryDistance: 0.03,
  levelBeforeDb: -8,
  levelAfterDb: -14,
  spectralChange: 0.7,
  confidence: 0.82,
  vocalState: 'ended',
  sources: ['audio-envelope', 'beat-grid', 'section'],
};
const TAIL_LIVE = {
  audibleEnd: 92,
  containerEnd: 96,
  toAudibleStart: 0.2,
  requestedDuration: 1.6,
  fromVocalState: 'ended',
  toVocalState: 'inactive',
  confidence: 0.82,
};
const TAIL_BOUNDS = {
  audibleEnd: 88,
  containerEnd: 96,
  toAudibleStart: 8,
  requestedDuration: 5,
  fromVocalState: 'inactive',
  toVocalState: 'inactive',
  confidence: 0.7,
};
const TAIL_SHORT = {
  audibleEnd: 90,
  containerEnd: 96,
  toAudibleStart: 8,
  requestedDuration: 0.2,
  fromVocalState: 'ended',
  toVocalState: 'inactive',
  confidence: 0.7,
};

const WINDOW_OPTIONS = {
  default: {},
  'clean-boundary': { enableCleanBoundary: true },
  'recent-recipes': { recentRecipes: ['clean-boundary-handoff', 'bass-eq-handoff'] },
  'cadence-complete': { enableCadenceFallback: true, boundaryEvidence: [BOUNDARY_OK], tailEvidence: TAIL_LIVE },
  'cadence-fallback': { enableCadenceFallback: true, boundaryEvidence: [], tailEvidence: TAIL_LIVE },
  'live-bounds': { enableCadenceFallback: true, boundaryEvidence: [], tailEvidence: TAIL_BOUNDS },
  'live-clamp-low': { enableCadenceFallback: true, boundaryEvidence: [], tailEvidence: TAIL_SHORT },
};

const WINDOW_CASES = [
  ['structure-mix', 'A', 'E', 'default'],
  ['late-contrast-rise', 'A', 'B', 'default'],
  ['clean-boundary-handoff', 'A', 'E', 'clean-boundary'],
  ['recent-recipes', 'A', 'E', 'recent-recipes'],
  ['cadence-complete', 'A', 'E', 'cadence-complete'],
  ['cadence-fallback', 'A', 'E', 'cadence-fallback'],
  ['live-bounds', 'A', 'E', 'live-bounds'],
  ['live-clamp-low', 'A', 'E', 'live-clamp-low'],
  ['pre-roll-clamped-by-target', 'A', 'F', 'live-bounds'],
  ['terminal-energy-contrast', 'A', 'C', 'default'],
  ['terminal-limited-window', 'A', 'D', 'default'],
  ['terminal-style-bridge', 'D', 'A', 'default'],
  ['terminal-handoff-clamp', 'A', 'F', 'default'],
  ['rejections-vocal-and-protected', 'A', 'A', 'default'],
  ['rejections-handoff-exceeds', 'F', 'A', 'default'],
  ['terminal-insufficient-post-protection', 'H', 'C', 'default'],
  ['terminal-vocal-release', 'I', 'C', 'default'],
];

const BRIDGE_CASES = [
  ['contrast-drum-build', 'A', 'B', 'chosen', null],
  ['lyric-loop-rise', 'A', 'B', 'chosen', { score: 0.7, reasons: ['same-title-family'] }],
  ['echo-break', 'A', 'C', 'chosen', null],
  ['echo-break-reverse', 'C', 'A', 'chosen', null],
  ['bars-medium', 'A', 'E', 'chosen', { score: 0.71, reasons: ['same-title-family'] }],
  ['no-trusted-climax', 'A', 'D', 'chosen', null],
  ['unusable-grid-from', 'F', 'A', 'chosen', null],
  ['explicit-plan-impact-drop', 'A', 'B', 'explicit-impact-drop', null],
  ['explicit-plan-bad-exit', 'G', 'B', 'explicit-bad-exit', null],
];

const ANCHOR_CASES = [
  ['anchored-hook-landing-ok', { landingType: 'hook', playFrom: 0, landingAt: 4 }, { landingError: 0.02, runwayAvailable: true }],
  ['anchored-hook-landing-fail', { landingType: 'hook', playFrom: 0, landingAt: 4 }, { landingError: 0.4, runwayAvailable: true }],
  ['anchored-intro-landing-fail', { landingType: 'intro', playFrom: 0, landingAt: 2 }, { landingError: -0.08, runwayAvailable: true }],
  ['anchored-missing-diagnostic', { landingType: 'drop', playFrom: 0, landingAt: 8 }, { runwayAvailable: false }],
  ['non-anchored-start', { landingType: 'start', playFrom: 0, landingAt: 0 }, { landingError: 9, runwayAvailable: false }],
  ['direct-hook-entry', { type: 'hook', role: 'entry', time: 4, playFrom: 4, landingAt: 4, confidence: 0.8 }, { landingError: 0.01, runwayAvailable: true }],
];

function buildRecords() {
  const records = [];
  for (const [name, fromKey, toKey, optionKey] of WINDOW_CASES) {
    const rawArgs = {
      from: trimAnalysis(analysis[fromKey]),
      to: trimAnalysis(analysis[toKey]),
      opts: WINDOW_OPTIONS[optionKey],
    };
    const args = roundTrip(rawArgs);
    const outputs = roundTrip(chooseTransitionWindow(args.from, args.to, args.opts));
    if (process.env.CUE_WINDOW_DEBUG === '1') {
      const full = roundTrip(chooseTransitionWindow(analysis[fromKey], analysis[toKey], WINDOW_OPTIONS[optionKey]));
      if (JSON.stringify(full) !== JSON.stringify(outputs)) {
        const diffAt = (a, b, prefix) => {
          if (JSON.stringify(a) === JSON.stringify(b)) return null;
          if (a && b && typeof a === 'object' && typeof b === 'object') {
            for (const key of new Set([...Object.keys(a), ...Object.keys(b)])) {
              const found = diffAt(a[key], b[key], `${prefix}.${key}`);
              if (found) return found;
            }
            return prefix;
          }
          return prefix;
        };
        console.log(`TRIM-CHANGED ${name} at ${diffAt(full, outputs, 'outputs')}`);
      }
    }
    records.push({ name, fn: 'chooseTransitionWindow', args, outputs });
  }
  for (const [name, entry, window] of ANCHOR_CASES) {
    records.push({
      name,
      fn: 'isAnchoredLandingDiagnosticValid',
      args: roundTrip({ entry, window }),
      outputs: isAnchoredLandingDiagnosticValid(entry, window),
    });
  }
  for (const [name, fromKey, toKey, mode, lyricLink] of BRIDGE_CASES) {
    let directPlan;
    if (mode === 'chosen') {
      directPlan = trimPlan(chooseTransitionWindow(analysis[fromKey], analysis[toKey], {}).chosen);
    } else if (mode === 'explicit-impact-drop') {
      directPlan = {
        policy: { route: 'structure-mix', compatibilityClass: 'compatible' },
        score: 0.4,
        timeline: [{ t: 0, deck: 'A', op: 'volume', value: 0, duration: 120 }],
        exit: { type: 'release', role: 'exit', source: 'structure', time: 84, confidence: 0.7 },
      };
    } else {
      directPlan = {
        policy: { route: 'structure-mix', compatibilityClass: 'compatible' },
        score: 0.2,
        timeline: [],
        exit: { type: 'release', role: 'exit', source: 'structure', time: 84, confidence: 0.5 },
      };
    }
    const rawArgs = {
      fromAnalysis: trimBridgeAnalysis(analysis[fromKey]),
      toAnalysis: trimBridgeAnalysis(analysis[toKey]),
      directPlan,
      lyricLink: lyricLink === null || lyricLink === undefined ? undefined : lyricLink,
    };
    const args = roundTrip(rawArgs);
    const outputs = roundTrip(planBridge(args));
    if (process.env.CUE_WINDOW_DEBUG === '1') {
      const fullArgs = { ...args, fromAnalysis: analysis[fromKey], toAnalysis: analysis[toKey] };
      const full = roundTrip(planBridge(fullArgs));
      if (JSON.stringify(full) !== JSON.stringify(outputs)) console.log('BRIDGE-TRIM-CHANGED ' + name);
    }
    records.push({ name, fn: 'planBridge', args, outputs });
  }
  return records;
}

function render(records) {
  return records.map((record) => JSON.stringify(record)).join('\n') + '\n';
}

function firstDifference(expectedText, actualText) {
  const expected = expectedText.split('\n');
  const actual = actualText.split('\n');
  const length = Math.max(expected.length, actual.length);
  for (let index = 0; index < length; index += 1) {
    if (expected[index] !== actual[index]) {
      return `line ${index + 1}\nexpected: ${String(expected[index]).slice(0, 400)}\nactual:   ${String(actual[index]).slice(0, 400)}`;
    }
  }
  return '';
}

function writeFixture() {
  const records = buildRecords();
  const text = render(records);
  fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
  fs.writeFileSync(FIXTURE_PATH, text);
  const bytes = Buffer.byteLength(text);
  const relative = path.relative(REPO_ROOT, FIXTURE_PATH).replace(/\\/g, '/');
  console.log(`wrote ${relative} (${records.length} cases, ${bytes} bytes)`);
}

function checkFixture() {
  const relative = path.relative(REPO_ROOT, FIXTURE_PATH).replace(/\\/g, '/');
  if (!fs.existsSync(FIXTURE_PATH)) {
    console.error(`missing fixture: ${relative}`);
    process.exit(1);
  }
  const expectedText = fs.readFileSync(FIXTURE_PATH, 'utf8');
  const actualText = render(buildRecords());
  if (expectedText !== actualText) {
    console.error(`fixture drifted: ${relative}`);
    console.error(firstDifference(expectedText, actualText));
    process.exit(1);
  }
  const count = expectedText.trim().split('\n').length;
  console.log(`fixture ok: ${relative} (${count} cases, ${Buffer.byteLength(expectedText)} bytes)`);
}

function main(argv) {
  const write = argv.includes('--write');
  const check = argv.includes('--check');
  if (write && check) {
    console.error('use either --write or --check');
    process.exit(2);
  }
  if (check) checkFixture();
  else writeFixture();
}

main(process.argv.slice(2));
