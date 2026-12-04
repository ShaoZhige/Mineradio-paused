#!/usr/bin/env node
/**
 * 录制 `cuefield/feedback-log.js` 的行为，产出回放 fixture。
 *
 * ## 为什么直接 require，而不用 `extract-source-function.js` 切片
 *
 * 切片库存在的理由是 `server/server.js` 顶层会读四份 cookie（Windows 上走
 * `safeStorage`，开发版解不开会静默重建主密钥并覆盖 —— 2026-11-19 真踩过）。
 * `cuefield/feedback-log.js` 顶层只有 `require('fs')` / `require('path')` 和一个
 * 正则常量，**没有任何副作用**，直接 require 才是更忠实的做法：切片会漏掉模块级的
 * `CUEFIELD_VERSION_IDENTIFIER`，而 `feedbackCohort` 的正则判定正依赖它。
 *
 * ## expect 全部由 JS 自己算出
 *
 * 每个 case 只喂 `input`，`expect` 是被测函数自己的返回值（或抛出的错误）。
 * 绝不手抄复述逻辑 —— 复述会把手抄笔误一起固化进 fixture。
 *
 * ## 文件 IO 怎么办
 *
 * `readCuefieldFeedbackStats` / `appendCuefieldFeedback` 要真文件。录制器在
 * `ztest/`（已被 gitignore）下建临时文件，写完即删，不碰仓库里的 `data/`。
 *
 * 用法：
 *   node scripts/record-cuefield-feedback.js --write   # 产出 fixture
 *   node scripts/record-cuefield-feedback.js --check   # 校验现有 fixture 未漂移
 */

const fs = require('fs');
const os = require('os');
const path = require('path');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_DIR = path.join(REPO_ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures');
const SOURCE = path.join(REPO_ROOT, 'cuefield', 'feedback-log.js');

const feedbackLog = require(SOURCE);

const {
  buildCuefieldFeedbackRecord,
  readCuefieldFeedbackStats,
} = feedbackLog;

// ---------------------------------------------------------------------------
// 工具
// ---------------------------------------------------------------------------

/** 固定时间戳：`createdAt` 走 `now.toISOString()`，不钉住就没法回放。 */
const FIXED_NOW = new Date('2026-12-04T08:30:00.000Z');

/** 跑一个可能抛错的调用，把结果或错误都变成可序列化的形状。 */
function capture(fn) {
  try {
    return { ok: true, value: fn() };
  } catch (error) {
    return {
      ok: false,
      error: {
        message: String((error && error.message) || error),
        code: (error && error.code) || null,
      },
    };
  }
}

/** JSONL 一行。键序由被测函数自己决定（`JSON.stringify` 保留插入序）。 */
function line(entry) {
  return JSON.stringify(entry);
}

/** 临时文件：放系统临时目录，不进仓库。 */
function withTempFile(contents, fn) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cuefield-rec-'));
  const file = path.join(dir, 'feedback.jsonl');
  try {
    fs.writeFileSync(file, contents, 'utf8');
    return fn(file);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

// ---------------------------------------------------------------------------
// 1. buildCuefieldFeedbackRecord —— 记录的构造与紧凑化
// ---------------------------------------------------------------------------

/** 一份「什么都有」的 transition，compact* 的每个分支都能被走到。 */
function richTransition() {
  return {
    recipe: 'crossfade',
    transitionRecipe: 'smart-crossfade',
    executionMode: 'sequential',
    tier: 'gold',
    score: 0.87654,
    evalScore: 0.4321,
    exitTime: 12.3456,
    entryTime: 3.21,
    overlapClass: 'long',
    overlapDuration: 2.5,
    entrySource: 'beat',
    entryConfidence: 0.99,
    bpmA: 120.5,
    bpmB: 128.25,
    relativeTempoDelta: 0.0641,
    beatGridTrusted: true,
    impactEligible: true,
    teaserUsed: false,
    fakeOutMs: 120.4,
    impactFallbackRecipe: 'hard-cut',
    runtimeDowngrade: 'none',
    setMode: 'smart',
    minimumListenUntil: 30.5,
    musical: {
      evidence: true,
      musicalCompatibility: 0.7,
      harmonicSimilarity: 0.8,
      keyCompatibility: 0.9,
      melodySimilarity: 0.6,
      musicalRisks: ['tempo', 'key', 'tempo', 'energy', 'vocal', 'extra1', 'extra2'],
    },
    localMusical: {
      evidence: true,
      compatibility: 0.11,
      harmonicSimilarity: 0.22,
      keyCompatibility: 0.33,
      melodySimilarity: 0.44,
      confidence: 0.55,
      aWindowStart: 1.5,
      bWindowStart: 2.5,
      aDistance: 0.05,
      bDistance: 0.06,
      risks: ['local-a', 'local-b'],
    },
    localMusicalCompatibility: 0.99,
    localMusicalEvidence: false,
    localMusicalRisks: ['flat-risk'],
    bridgeSelected: true,
    bridgeTemplate: 'riser',
    bridgeBars: 8,
    bridgeClimaxType: 'drop',
    bridgeClimaxTime: 4.5,
    bridgeClimaxConfidence: 0.75,
    lyricLinkScore: 0.5,
    lyricLinkReasons: ['hook', 'hook', 'chorus', 'verse', 'bridge', 'extra'],
    route: 'A->B',
    compatibilityClass: 'high',
    contrastDirection: 'up',
    preferredExitRange: [0.8, 0.2],
    routeReasons: ['beat', 'beat', 'key', 'tempo', 'extra'],
    routeFallbackUsed: true,
    terminalRescueClass: 'b',
    terminalRescueReason: 'early-exit',
    diagnostics: {
      outroCompleteness: 0.1234,
      bIntroAggression: 0.5678,
      styleTextureDistance: 0.9,
      shadow: {
        schema: 'cuefield-shadow-v1',
        from: {
          phrase: { selectedBars: 16, offsetBars: 3.6, confidence: 0.7, candidateCount: 40.2, stable: true },
          tempo: { medianStep: 0.5, localBpm: 120, driftRatio: 0.02, confidence: 0.8, stable: true },
          downbeat: { confidence: 0.6, phaseErrorMs: 120, stable: false },
          loudness: { available: true, shortTermLufs: -14.5, truePeakDbtp: -1.2, reason: 'measured' },
        },
        to: {
          phrase: { selectedBars: 99, offsetBars: -5, confidence: 5, candidateCount: 999, stable: false },
          tempo: { medianStep: 99, localBpm: 1, driftRatio: 9, confidence: -1, stable: false },
          downbeat: { confidence: 2, phaseErrorMs: 99999, stable: true },
          loudness: { available: true, shortTermLufs: 99, truePeakDbtp: 99, reason: 'out-of-range' },
        },
      },
    },
    structure: {
      structureSource: 'analysis',
      structureConfidence: 0.42,
      confidence: 0.99,
      protectedUntil: 8.8,
      exitType: 'fade',
      exitConfidence: 0.33,
      entryType: 'cut',
      entryConfidence: 0.44,
      exitCandidateCount: 20,
      entryCandidateCount: -3,
    },
    risks: ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j'],
    window: {
      firstHookStart: 1.1,
      firstHookEnd: 2.2,
      hookConfidence: 0.5,
      hookEvidence: {
        repeatedLineCount: 3.6,
        repeatedBlockCount: -2,
        energyLift: 0.25,
        sustainedEnergy: 1.75,
      },
      exitRatio: 0.9,
      effectiveSourceEnd: 100.5,
      mixStart: 10,
      handoffAt: 20,
      landingAt: 30,
      audibleOverlap: 1.25,
      preRollDuration: 0.5,
      energyContinuity: 0.6,
      grooveContinuity: 0.7,
      tempoCompatibility: 0.8,
      rejectionReasons: ['x', 'x', 'y', 'z', 'w', 'v', 'u', 't', 's', 'r'],
    },
  };
}

function recordCases() {
  const cases = [];
  const add = (name, input) => {
    cases.push({
      name,
      input,
      now: FIXED_NOW.toISOString(),
      result: capture(() => buildCuefieldFeedbackRecord(input, FIXED_NOW)),
    });
  };

  // --- rating 的三条合法值 + 各种非法输入（抛 RATING_MUST_BE_1_2_OR_3）---
  for (const rating of [1, 2, 3]) {
    add(`rating=${rating}`, { rating });
  }
  for (const rating of [0, 4, -1, 1.5, '1', '2', ' 3 ', null, undefined, '', true, false, {}, [], NaN, Infinity]) {
    add(`rating=${JSON.stringify(rating) ?? String(rating)}`, { rating });
  }
  add('rating 缺失', {});

  // --- version 的紧凑化与缺省 ---
  add('version 全缺省', { rating: 1 });
  add('version 完整', {
    rating: 1,
    version: {
      buildSha: 'a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0',
      plannerVersion: 'planner-1.2.3',
      runtimeVersion: 'runtime-4.5.6',
      capabilityLevel: 'stem-aware',
      stemAnalyzer: 'demucs',
      stemModelVersion: 'htdemucs-v4',
      auditionCohort: 'live',
      variantId: 'current',
    },
  });
  add('version 超长截断', {
    rating: 1,
    version: {
      buildSha: 'x'.repeat(80),
      plannerVersion: 'p'.repeat(80),
      runtimeVersion: 'r'.repeat(80),
      capabilityLevel: 'c'.repeat(80),
      stemAnalyzer: 's'.repeat(80),
      stemModelVersion: 'm'.repeat(80),
      auditionCohort: 'a'.repeat(80),
      variantId: 'v'.repeat(80),
    },
  });
  add('version 非对象', { rating: 1, version: 'nope' });
  add('version 是数组', { rating: 1, version: [1, 2] });
  add('version 字段是数字/ null / 布尔', {
    rating: 1,
    version: {
      buildSha: 12345,
      plannerVersion: null,
      runtimeVersion: true,
      capabilityLevel: {},
      stemAnalyzer: [],
      stemModelVersion: 0,
      auditionCohort: false,
      variantId: '',
    },
  });
  add('version 空白串走 || 兜底', {
    rating: 1,
    version: {
      buildSha: '   ',
      plannerVersion: '\t\n',
      runtimeVersion: '',
      capabilityLevel: '  ',
      stemAnalyzer: '  ',
      stemModelVersion: '  ',
      auditionCohort: ' ',
      variantId: '  ',
    },
  });

  // --- pair ---
  add('pair 全缺省', { rating: 1 });
  add('pair 完整', {
    rating: 1,
    pair: {
      fromKey: 'k1',
      toKey: 'k2',
      fromTitle: '晴天',
      fromArtist: '周杰伦',
      toTitle: '稻香',
      toArtist: '周杰伦',
    },
  });
  add('pair 超长截断', {
    rating: 1,
    pair: {
      fromKey: 'k'.repeat(200),
      toKey: 'k'.repeat(200),
      fromTitle: 't'.repeat(200),
      fromArtist: 'a'.repeat(200),
      toTitle: 't'.repeat(200),
      toArtist: 'a'.repeat(200),
    },
  });
  add('pair 非对象', { rating: 1, pair: 'nope' });
  add('pair 是数组', { rating: 1, pair: [1, 2, 3] });
  // 默认参数只对 `undefined` 生效：`null` 会让 `pair.fromKey` 抛 TypeError。
  add('pair 是 null（抛 TypeError）', { rating: 1, pair: null });
  add('pair 字段非字符串', {
    rating: 1,
    pair: { fromKey: 1, toKey: null, fromTitle: true, fromArtist: {}, toTitle: [], toArtist: 0 },
  });

  // --- note ---
  add('note 正常', { rating: 1, note: '  很顺  ' });
  add('note 超长截断', { rating: 1, note: 'n'.repeat(300) });
  add('note 非字符串', { rating: 1, note: 12345 });
  add('note 是 null', { rating: 1, note: null });

  // --- transition：完整与各分支 ---
  add('transition 全缺省', { rating: 1 });
  add('transition 完整', { rating: 1, transition: richTransition() });
  add('transition 非对象', { rating: 1, transition: 'nope' });
  add('transition 是数组', { rating: 1, transition: [1, 2] });
  add('transition 是 null', { rating: 1, transition: null });

  // compactTransition 的 `transition.structure || transition` 分支：
  // 有 structure 时用它，没有时用 transition 自身。
  add('transition 无 structure 字段（用自身）', {
    rating: 1,
    transition: {
      structureSource: 'from-self',
      structureConfidence: 0.5,
      confidence: 0.9,
      protectedUntil: 1,
      exitType: 'self-exit',
      exitConfidence: 0.2,
      entryType: 'self-entry',
      entryConfidence: 0.3,
      exitCandidateCount: 5,
      entryCandidateCount: 6,
    },
  });
  add('transition structure 为 falsy（回退到自身）', {
    rating: 1,
    transition: {
      structure: 0,
      structureSource: 'fallback',
      structureConfidence: 0.5,
      exitType: 'x',
      entryType: 'y',
    },
  });
  add('transition structure 是空对象', {
    rating: 1,
    transition: { structure: {}, structureSource: 'ignored' },
  });

  // compactStructure 的 `structureConfidence == null ? confidence : structureConfidence`
  add('structureConfidence 为 null 时用 confidence', {
    rating: 1,
    transition: { structure: { structureConfidence: null, confidence: 0.77 } },
  });
  add('structureConfidence 为 0 时不用 confidence', {
    rating: 1,
    transition: { structure: { structureConfidence: 0, confidence: 0.77 } },
  });
  add('structureConfidence 缺失且 confidence 缺失', {
    rating: 1,
    transition: { structure: {} },
  });

  // compactStructure 的 candidateCount 夹逼
  for (const value of [-5, 0, 6, 12, 13, 999, '7', null, undefined, NaN, 'abc', true]) {
    add(`exitCandidateCount=${JSON.stringify(value) ?? String(value)}`, {
      rating: 1,
      transition: { structure: { exitCandidateCount: value, entryCandidateCount: value } },
    });
  }

  // setMode 的白名单
  for (const value of ['sequential', 'smart', 'other', '', null, 1, 'SMART']) {
    add(`setMode=${JSON.stringify(value) ?? String(value)}`, {
      rating: 1,
      transition: { setMode: value },
    });
  }

  // bridgeBars 的白名单（[4,8,16] 之外给 null）
  for (const value of [4, 8, 16, 2, 32, '8', null, undefined, NaN]) {
    add(`bridgeBars=${JSON.stringify(value) ?? String(value)}`, {
      rating: 1,
      transition: { bridgeBars: value },
    });
  }

  // fakeOutMs 的夹逼（0..200，四舍五入）
  for (const value of [-10, 0, 100.4, 100.5, 199.9, 200, 201, '150', null, '', undefined, NaN, 'abc', Infinity]) {
    add(`fakeOutMs=${JSON.stringify(value) ?? String(value)}`, {
      rating: 1,
      transition: { fakeOutMs: value },
    });
  }

  // preferredExitRange：必须恰好 2 个有限数。
  //
  // ⚠️ 这批输入里有两样东西过不了 JSON 往返，必须单独处理：
  //   - `undefined`：`JSON.stringify([undefined, 1])` 写成 `[null, 1]`
  //   - `NaN`：`JSON.stringify([NaN, 1])` **也**写成 `[null, 1]`
  // 而 `Number(null)` 是 0（有限）、`Number(undefined)` / `Number(NaN)` 都是 NaN
  // （`every(isFinite)` 为假 → 整体给 []）—— 三者行为不同。所以非有限变体统一用
  // `nonFinitePaths` 标注，回放侧把标注位置上的 null 还原成 NaN。
  for (const value of [[0.2, 0.8], [0.8, 0.2], [0.5, 0.5], [-1, 2], [0.2], [0.2, 0.8, 0.9], [], null, 'nope', ['0.3', '0.7'], [1, 1], [null, 1]]) {
    add(`preferredExitRange=${JSON.stringify(value) ?? String(value)}`, {
      rating: 1,
      transition: { preferredExitRange: value },
    });
  }
  // 非有限变体（undefined 与 NaN 行为等价，回放统一还原成 NaN）。
  for (const [label, value] of [
    ['[undefined,1]', [undefined, 1]],
    ['[NaN,1]', [NaN, 1]],
    ['[1,undefined]', [1, undefined]],
  ]) {
    cases.push({
      name: `preferredExitRange=${label}（JSON 往返后变 null，回放需还原成 NaN）`,
      input: { rating: 1, transition: { preferredExitRange: [null, 1] } },
      now: FIXED_NOW.toISOString(),
      // 回放侧看到这个标记，就把 `preferredExitRange[0]` 从 null 换成 NaN。
      nonFinitePaths: ['input.transition.preferredExitRange.0'],
      result: capture(() =>
        buildCuefieldFeedbackRecord(
          { rating: 1, transition: { preferredExitRange: value } },
          FIXED_NOW,
        )),
    });
  }

  // terminalRescueClass：compactString(value,1).toUpperCase() 后白名单
  for (const value of ['a', 'B', 'c', 'd', 'AB', '', ' a ', 1, null, true, 'A']) {
    add(`terminalRescueClass=${JSON.stringify(value) ?? String(value)}`, {
      rating: 1,
      transition: { terminalRescueClass: value },
    });
  }

  // compactList / compactRejectionReasons / compactRouteReasons 的去重与截断
  add('risks 超长截断到 8', {
    rating: 1,
    transition: { risks: ['r1', 'r2', 'r3', 'r4', 'r5', 'r6', 'r7', 'r8', 'r9', 'r10'] },
  });
  add('risks 含空串被过滤', {
    rating: 1,
    transition: { risks: ['a', '', '   ', 'b', null, 0, 'c'] },
  });
  add('risks 非数组', { rating: 1, transition: { risks: 'nope' } });
  add('routeReasons 去重 + 截断到 4', {
    rating: 1,
    transition: { routeReasons: ['a', 'a', 'b', 'c', 'd', 'e'] },
  });
  add('lyricLinkReasons 去重 + 截断到 4', {
    rating: 1,
    transition: { lyricLinkReasons: ['a', 'a', 'b', 'c', 'd', 'e'] },
  });
  add('musicalRisks 去重 + 截断到 3', {
    rating: 1,
    transition: { musicalRisks: ['a', 'a', 'b', 'c', 'd'] },
  });
  add('rejectionReasons 去重 + 截断到 8', {
    rating: 1,
    transition: {
      window: { rejectionReasons: ['a', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i'] },
    },
  });
  // `window.rejectionReasons != null ? … : window.windowRejectionReasons`
  add('rejectionReasons 为 null 时用 windowRejectionReasons', {
    rating: 1,
    transition: {
      window: { rejectionReasons: null, windowRejectionReasons: ['fallback'] },
    },
  });
  add('rejectionReasons 缺失时用 windowRejectionReasons', {
    rating: 1,
    transition: { window: { windowRejectionReasons: ['fallback2'] } },
  });
  add('rejectionReasons 为 0 时不用 windowRejectionReasons（!= null 为真）', {
    rating: 1,
    transition: {
      window: { rejectionReasons: 0, windowRejectionReasons: ['unused'] },
    },
  });

  // compactWindow 的 `transition.window || transition`
  add('window 缺失时用 transition 自身', {
    rating: 1,
    transition: { firstHookStart: 1, exitRatio: 0.5, mixStart: 2 },
  });
  add('window 为 falsy 时用 transition 自身', {
    rating: 1,
    transition: { window: 0, firstHookStart: 9, exitRatio: 0.1 },
  });
  add('window 是空对象', { rating: 1, transition: { window: {}, firstHookStart: 9 } });

  // hookEvidence 的 normalize*
  add('hookEvidence 缺失', { rating: 1, transition: { window: {} } });
  add('hookEvidence 为 null', { rating: 1, transition: { window: { hookEvidence: null } } });
  add('hookEvidence 非对象', { rating: 1, transition: { window: { hookEvidence: 'x' } } });
  for (const value of [3, 3.6, -2, 0, '4', null, undefined, NaN, Infinity, true]) {
    add(`repeatedLineCount=${JSON.stringify(value) ?? String(value)}`, {
      rating: 1,
      transition: { window: { hookEvidence: { repeatedLineCount: value, repeatedBlockCount: value } } },
    });
  }
  for (const value of [true, false, 1.234, 0, -1, null, undefined, 'x', NaN]) {
    add(`sustainedEnergy=${JSON.stringify(value) ?? String(value)}`, {
      rating: 1,
      transition: { window: { hookEvidence: { sustainedEnergy: value } } },
    });
  }

  // sanitizeShadowDiagnostics：schema 与 from/to 都要是 plain object
  add('shadow 完整', { rating: 1, transition: { diagnostics: { shadow: richTransition().diagnostics.shadow } } });
  add('shadow 缺 schema', {
    rating: 1,
    transition: { diagnostics: { shadow: { from: {}, to: {} } } },
  });
  add('shadow schema 不对', {
    rating: 1,
    transition: { diagnostics: { shadow: { schema: 'cuefield-shadow-v2', from: {}, to: {} } } },
  });
  add('shadow from 非对象', {
    rating: 1,
    transition: { diagnostics: { shadow: { schema: 'cuefield-shadow-v1', from: 'x', to: {} } } },
  });
  add('shadow to 是数组', {
    rating: 1,
    transition: { diagnostics: { shadow: { schema: 'cuefield-shadow-v1', from: {}, to: [] } } },
  });
  add('shadow 自身是数组', { rating: 1, transition: { diagnostics: { shadow: [] } } });
  add('shadow 为 null', { rating: 1, transition: { diagnostics: { shadow: null } } });
  add('shadow 缺失', { rating: 1, transition: { diagnostics: {} } });
  add('diagnostics 非对象', { rating: 1, transition: { diagnostics: 'nope' } });

  // sanitizeShadowSide 的夹逼与 validatedRoundedNumber
  add('shadow phrase.selectedBars 白名单外回退 8', {
    rating: 1,
    transition: {
      diagnostics: { shadow: { schema: 'cuefield-shadow-v1', from: { phrase: { selectedBars: 5 } }, to: {} } },
    },
  });
  for (const value of [4, 8, 16, 32, '16', 5, null, undefined, NaN, true]) {
    add(`selectedBars=${JSON.stringify(value) ?? String(value)}`, {
      rating: 1,
      transition: {
        diagnostics: {
          shadow: { schema: 'cuefield-shadow-v1', from: { phrase: { selectedBars: value } }, to: {} },
        },
      },
    });
  }
  add('shadow offsetBars 夹逼 0..31 并取整', {
    rating: 1,
    transition: {
      diagnostics: {
        shadow: {
          schema: 'cuefield-shadow-v1',
          from: { phrase: { offsetBars: 31.6, confidence: 1.5, candidateCount: 200.4 } },
          to: {},
        },
      },
    },
  });
  add('shadow loudness available 但值越界 → 整块不可用', {
    rating: 1,
    transition: {
      diagnostics: {
        shadow: {
          schema: 'cuefield-shadow-v1',
          from: { loudness: { available: true, shortTermLufs: 99, truePeakDbtp: -1 } },
          to: {},
        },
      },
    },
  });
  add('shadow loudness available=false → 整块不可用', {
    rating: 1,
    transition: {
      diagnostics: {
        shadow: {
          schema: 'cuefield-shadow-v1',
          from: { loudness: { available: false, shortTermLufs: -14, truePeakDbtp: -1 } },
          to: {},
        },
      },
    },
  });
  add('shadow loudness 边界值 -80 / 6', {
    rating: 1,
    transition: {
      diagnostics: {
        shadow: {
          schema: 'cuefield-shadow-v1',
          from: { loudness: { available: true, shortTermLufs: -80, truePeakDbtp: 6 } },
          to: {},
        },
      },
    },
  });
  add('shadow tempo/downbeat 越界给 null', {
    rating: 1,
    transition: {
      diagnostics: {
        shadow: {
          schema: 'cuefield-shadow-v1',
          from: {
            tempo: { medianStep: 0.05, localBpm: 19, driftRatio: 1.5, confidence: 0.5 },
            downbeat: { confidence: 0.5, phaseErrorMs: 5001 },
          },
          to: {},
        },
      },
    },
  });

  // compactLocalMusical 的 firstPresent 优先级：
  // 嵌套 canonical > 嵌套 interim > flat。
  add('localMusical 三层都有（取嵌套 canonical）', {
    rating: 1,
    transition: {
      localMusical: { compatibility: 0.1, aDistance: 0.2 },
      localMusicalCompatibility: 0.9,
      localAWindowDistance: 0.8,
      localAWindowStart: 7,
    },
  });
  add('localMusical 只有 interim 键（aWindowDistance）', {
    rating: 1,
    transition: { localMusical: { aWindowDistance: 0.3 } },
  });
  add('localMusical 只有 flat 键', {
    rating: 1,
    transition: { localAWindowDistance: 0.4, localMusicalCompatibility: 0.5 },
  });
  add('localMusical 三层都缺', { rating: 1, transition: { localMusical: {} } });
  add('localMusical 为 null', { rating: 1, transition: { localMusical: null } });
  add('localMusical 是数组', { rating: 1, transition: { localMusical: [1] } });
  // presentValue：0 / false / '' / [] 都算「不存在」，NaN 也算
  add('localMusical 嵌套值为 0 / false / 空数组（presentValue 判否）', {
    rating: 1,
    transition: {
      localMusical: { compatibility: 0, evidence: false, risks: [] },
      localMusicalCompatibility: 0.42,
      localMusicalEvidence: true,
      localMusicalRisks: ['flat'],
    },
  });
  add('localMusical 嵌套值为 NaN（presentValue 判否）', {
    rating: 1,
    transition: {
      localMusical: { compatibility: NaN },
      localMusicalCompatibility: 0.33,
    },
  });

  // roundNumber 的边界（3 位小数，Math.round 的 .5 行为）
  for (const value of [0.0005, 0.0015, 0.0025, 1.2345, 1.2355, -0.0005, -1.2345, 0, -0, 1e-9, 1e21]) {
    add(`roundNumber(${value})`, { rating: 1, transition: { score: value } });
  }
  for (const value of [null, '', undefined, NaN, Infinity, -Infinity, 'abc', '1.5', true, [], {}]) {
    add(`roundNumber(${JSON.stringify(value) ?? String(value)})`, {
      rating: 1,
      transition: { score: value },
    });
  }

  return cases;
}

// ---------------------------------------------------------------------------
// 2. readCuefieldFeedbackStats —— 统计聚合与排序
// ---------------------------------------------------------------------------

/** 一条合法记录的骨架。 */
function rec(overrides = {}) {
  return {
    schema: 'cuefield-feedback-v2',
    version: { buildSha: 'abc123', auditionCohort: 'live' },
    createdAt: '2026-12-04T01:00:00.000Z',
    rating: 1,
    note: '',
    pair: { fromKey: 'A', toKey: 'B', fromTitle: 'A', toTitle: 'B' },
    transition: { transitionRecipe: 'crossfade', tier: 'gold', overlapClass: 'long', risks: ['none'] },
    ...overrides,
  };
}

function statsCases() {
  const cases = [];
  const add = (name, lines) => {
    const raw = lines.map((item) => (typeof item === 'string' ? item : JSON.stringify(item))).join('\n');
    const result = withTempFile(raw, (file) => capture(() => readCuefieldFeedbackStats(file)));
    cases.push({ name, raw, result });
  };

  // --- 空与坏输入 ---
  add('空文件', ['']);
  add('只有空行', ['', '   ', '\t']);
  add('只有坏 JSON', ['{not json', 'also not json']);
  add('坏行与好行混排', ['{bad', rec({ rating: 1 }), 'nope', rec({ rating: 2 })]);
  add('CRLF 换行', [JSON.stringify(rec({ rating: 1 })) + '\r', JSON.stringify(rec({ rating: 2 })) + '\r']);
  add('行首尾空白', ['  ' + JSON.stringify(rec({ rating: 1 })) + '  ']);
  add('行是 null / 数字 / 字符串 / 数组', ['null', '1', '"x"', '[1,2]', 'true']);

  // --- rating 过滤：只有 1/2/3 计入 ---
  add('rating 全非法', [rec({ rating: 0 }), rec({ rating: 4 }), rec({ rating: '1' }), rec({ rating: null })]);
  add('rating 是字符串 "1"（Number 后合法）', [rec({ rating: '1' })]);
  add('rating 是 1.0 / 2.0', [rec({ rating: 1.0 }), rec({ rating: 2.0 })]);
  add('rating 缺失', [{ schema: 'cuefield-feedback-v2' }]);

  // --- 三种 rating 齐全 ---
  add('三种 rating 各一条', [rec({ rating: 1 }), rec({ rating: 2 }), rec({ rating: 3 })]);
  add('ratingCounts 与 passRate', [
    rec({ rating: 1 }), rec({ rating: 1 }), rec({ rating: 1 }),
    rec({ rating: 2 }), rec({ rating: 2 }),
    rec({ rating: 3 }),
  ]);
  add('全 failed（passRate=0）', [rec({ rating: 2 }), rec({ rating: 2 })]);
  add('全 passed（passRate=1）', [rec({ rating: 1 }), rec({ rating: 1 })]);

  // --- feedbackCohort ---
  add('cohort 标准', [rec({ version: { buildSha: 'abc123', auditionCohort: 'live' } })]);
  add('cohort 缺 schema → legacy', [{ ...rec(), schema: 'other' }]);
  add('cohort 缺 version → legacy', [{ ...rec(), version: undefined }]);
  add('cohort version 非对象 → legacy', [rec({ version: 'x' })]);
  add('cohort buildSha 空串 → legacy', [rec({ version: { buildSha: '  ', auditionCohort: 'live' } })]);
  add('cohort buildSha 非字符串 → legacy', [rec({ version: { buildSha: 1, auditionCohort: 'live' } })]);
  add('cohort auditionCohort 空串 → legacy', [rec({ version: { buildSha: 'abc', auditionCohort: '  ' } })]);
  add('cohort buildSha 含非法字符 → legacy', [rec({ version: { buildSha: 'abc!@#', auditionCohort: 'live' } })]);
  add('cohort buildSha 以点开头 → legacy', [rec({ version: { buildSha: '.abc', auditionCohort: 'live' } })]);
  add('cohort buildSha 以连字符开头 → legacy', [rec({ version: { buildSha: '-abc', auditionCohort: 'live' } })]);
  add('cohort buildSha 含下划线/点/连字符合法', [rec({ version: { buildSha: 'a_b.c-d', auditionCohort: 'live' } })]);
  add('cohort auditionCohort 含非法字符 → legacy', [rec({ version: { buildSha: 'abc', auditionCohort: 'li ve' } })]);
  add('cohort 超长 buildSha 被截断后仍合法', [rec({ version: { buildSha: 'a'.repeat(60), auditionCohort: 'live' } })]);
  add('cohort 多个不同组合', [
    rec({ version: { buildSha: 'aaa', auditionCohort: 'live' } }),
    rec({ version: { buildSha: 'bbb', auditionCohort: 'current' } }),
    rec({ version: { buildSha: 'aaa', auditionCohort: 'live' } }),
    rec({ version: {} }),
  ]);

  // --- byRecipe / byTier / byOverlapClass / byRisk 的键来源 ---
  add('recipe 回退链：transitionRecipe > recipe > executionMode > unknown', [
    rec({ transition: { transitionRecipe: 'tr', recipe: 'r', executionMode: 'em' } }),
    rec({ transition: { recipe: 'r', executionMode: 'em' } }),
    rec({ transition: { executionMode: 'em' } }),
    rec({ transition: {} }),
  ]);
  add('tier / overlapClass 缺失 → unknown', [rec({ transition: {} })]);
  add('risks 为空数组 → none', [rec({ transition: { risks: [] } })]);
  add('risks 非数组 → none', [rec({ transition: { risks: 'x' } })]);
  add('risks 多条各自建桶', [
    rec({ transition: { risks: ['a', 'b'] }, rating: 1 }),
    rec({ transition: { risks: ['a'] }, rating: 2 }),
    rec({ transition: { risks: ['b', 'c'] }, rating: 3 }),
  ]);
  add('risks 含空串 / null / 数字（compactString 后归 unknown）', [
    rec({ transition: { risks: ['', null, 0, '   ', 'real'] } }),
  ]);
  add('桶键超长截断到 120', [rec({ transition: { transitionRecipe: 'r'.repeat(200) } })]);

  // --- byPair：键是歌名，含中文 —— collation 的关键 ---
  add('byPair 中文歌名（localeCompare 排序）', [
    rec({ pair: { fromTitle: '晴天', toTitle: '稻香' }, rating: 1 }),
    rec({ pair: { fromTitle: '七里香', toTitle: '晴天' }, rating: 1 }),
    rec({ pair: { fromTitle: 'A', toTitle: 'B' }, rating: 1 }),
    rec({ pair: { fromTitle: 'abc', toTitle: 'def' }, rating: 1 }),
    rec({ pair: { fromTitle: '_x', toTitle: 'y' }, rating: 1 }),
    rec({ pair: { fromTitle: 'Zebra', toTitle: 'Apple' }, rating: 1 }),
    rec({ pair: { fromTitle: '北京', toTitle: '上海' }, rating: 1 }),
    rec({ pair: { fromTitle: '123', toTitle: '456' }, rating: 1 }),
  ]);
  add('byPair 中文歌名 + 不同 total（total 优先于 key）', [
    rec({ pair: { fromTitle: '晴天', toTitle: '稻香' }, rating: 1 }),
    rec({ pair: { fromTitle: '晴天', toTitle: '稻香' }, rating: 1 }),
    rec({ pair: { fromTitle: '北京', toTitle: '上海' }, rating: 1 }),
  ]);
  add('byPair total 相同但 failed 不同（failed 优先于 key）', [
    rec({ pair: { fromTitle: '晴天', toTitle: '稻香' }, rating: 2 }),
    rec({ pair: { fromTitle: '北京', toTitle: '上海' }, rating: 2 }),
    rec({ pair: { fromTitle: '北京', toTitle: '上海' }, rating: 2 }),
  ]);
  add('byPair total/failed 都相同（落到 key 的 collation）', [
    rec({ pair: { fromTitle: '晴天', toTitle: '稻香' }, rating: 2 }),
    rec({ pair: { fromTitle: '北京', toTitle: '上海' }, rating: 2 }),
    rec({ pair: { fromTitle: 'A', toTitle: 'B' }, rating: 2 }),
    rec({ pair: { fromTitle: '_x', toTitle: 'y' }, rating: 2 }),
    rec({ pair: { fromTitle: '123', toTitle: '456' }, rating: 2 }),
    rec({ pair: { fromTitle: 'Zebra', toTitle: 'Apple' }, rating: 2 }),
    rec({ pair: { fromTitle: 'abc', toTitle: 'def' }, rating: 2 }),
    rec({ pair: { fromTitle: '七里香', toTitle: '晴天' }, rating: 2 }),
  ]);
  add('byPair fromTitle 缺失回退 fromKey', [
    rec({ pair: { fromKey: 'fk', toKey: 'tk' }, rating: 1 }),
    rec({ pair: {}, rating: 1 }),
    rec({ pair: null, rating: 1 }),
  ]);
  add('byPair 超过 20 条被 slice(0,20)', Array.from({ length: 30 }, (_, i) =>
    rec({ pair: { fromTitle: `song${String(i).padStart(2, '0')}`, toTitle: 'x' }, rating: 1 })));
  add('byPair 恰好 20 条', Array.from({ length: 20 }, (_, i) =>
    rec({ pair: { fromTitle: `song${String(i).padStart(2, '0')}`, toTitle: 'x' }, rating: 1 })));

  // --- byCohort / byRecipe / byTier / byOverlapClass / byRisk 的排序同样走 collation ---
  add('byTier 大小写混合 + 中文（collation）', [
    rec({ transition: { tier: 'Gold' }, rating: 1 }),
    rec({ transition: { tier: 'gold' }, rating: 1 }),
    rec({ transition: { tier: 'GOLD' }, rating: 1 }),
    rec({ transition: { tier: '银' }, rating: 1 }),
    rec({ transition: { tier: '_x' }, rating: 1 }),
  ]);
  add('byOverlapClass 标点与数字（collation）', [
    rec({ transition: { overlapClass: 'a-b' }, rating: 1 }),
    rec({ transition: { overlapClass: 'a_b' }, rating: 1 }),
    rec({ transition: { overlapClass: 'a.b' }, rating: 1 }),
    rec({ transition: { overlapClass: 'ab' }, rating: 1 }),
    rec({ transition: { overlapClass: 'a b' }, rating: 1 }),
    rec({ transition: { overlapClass: 'a0b' }, rating: 1 }),
  ]);
  add('byRisk 中文风险名（collation）', [
    rec({ transition: { risks: ['人声'] }, rating: 1 }),
    rec({ transition: { risks: ['节拍'] }, rating: 1 }),
    rec({ transition: { risks: ['tempo'] }, rating: 1 }),
    rec({ transition: { risks: ['_x'] }, rating: 1 }),
  ]);
  add('byRecipe 中文配方名（collation）', [
    rec({ transition: { transitionRecipe: '淡入淡出' }, rating: 1 }),
    rec({ transition: { transitionRecipe: '硬切' }, rating: 1 }),
    rec({ transition: { transitionRecipe: 'crossfade' }, rating: 1 }),
  ]);

  // --- failedSamples ---
  add('failedSamples 只收 rating != 1', [
    rec({ rating: 1, note: 'passed' }),
    rec({ rating: 2, note: 'failed' }),
    rec({ rating: 3, note: 'pending' }),
  ]);
  add('failedSamples 按 rating 升序', [
    rec({ rating: 3, createdAt: '2026-12-04T01:00:00.000Z' }),
    rec({ rating: 2, createdAt: '2026-12-04T02:00:00.000Z' }),
    rec({ rating: 3, createdAt: '2026-12-04T03:00:00.000Z' }),
    rec({ rating: 2, createdAt: '2026-12-04T04:00:00.000Z' }),
  ]);
  add('failedSamples rating 相同按 createdAt 降序', [
    rec({ rating: 2, createdAt: '2026-12-04T01:00:00.000Z' }),
    rec({ rating: 2, createdAt: '2026-12-04T03:00:00.000Z' }),
    rec({ rating: 2, createdAt: '2026-12-04T02:00:00.000Z' }),
  ]);
  add('failedSamples createdAt 缺失 / 非字符串（String(undefined) 参与比较）', [
    rec({ rating: 2, createdAt: undefined }),
    rec({ rating: 2, createdAt: '2026-12-04T01:00:00.000Z' }),
    rec({ rating: 2, createdAt: null }),
    rec({ rating: 2, createdAt: 12345 }),
  ]);
  add('failedSamples createdAt 超长截断到 40', [
    rec({ rating: 2, createdAt: '2026-12-04T01:00:00.000Z' + 'x'.repeat(40) }),
  ]);
  add('failedSamples note 截断到 180', [rec({ rating: 2, note: 'n'.repeat(300) })]);
  add('failedSamples 超过 20 条被 slice(0,20)', Array.from({ length: 30 }, (_, i) =>
    rec({ rating: 2, createdAt: `2026-12-04T${String(i % 24).padStart(2, '0')}:00:00.000Z` })));
  add('failedSamples 恰好 20 条', Array.from({ length: 20 }, (_, i) =>
    rec({ rating: 2, createdAt: `2026-12-04T${String(i).padStart(2, '0')}:00:00.000Z` })));
  add('failedSamples 带完整 transition', [rec({ rating: 2, transition: richTransition() })]);
  add('failedSamples pair 为 null', [rec({ rating: 2, pair: null })]);
  add('failedSamples transition 为 null', [rec({ rating: 2, transition: null })]);

  // --- 桶的 passRate ---
  add('桶 passRate：全 passed', [rec({ rating: 1 }), rec({ rating: 1 })]);
  add('桶 passRate：全 failed', [rec({ rating: 2 }), rec({ rating: 2 })]);
  add('桶 passRate：全 pending（分母非零、分子零）', [rec({ rating: 3 }), rec({ rating: 3 })]);
  add('桶 passRate：混合 1/3', [
    rec({ rating: 1 }), rec({ rating: 2 }), rec({ rating: 3 }),
  ]);

  // --- 综合：一批真实形态 ---
  add('综合：多平台多 rating', [
    rec({ rating: 1, pair: { fromTitle: '晴天', toTitle: '稻香' }, transition: { transitionRecipe: 'crossfade', tier: 'gold', overlapClass: 'long', risks: ['tempo'] } }),
    rec({ rating: 2, pair: { fromTitle: '晴天', toTitle: '稻香' }, transition: { transitionRecipe: 'crossfade', tier: 'gold', overlapClass: 'long', risks: ['tempo', 'key'] } }),
    rec({ rating: 2, pair: { fromTitle: '北京', toTitle: '上海' }, transition: { transitionRecipe: 'hard-cut', tier: 'silver', overlapClass: 'short', risks: [] } }),
    rec({ rating: 3, pair: { fromTitle: 'A', toTitle: 'B' }, transition: { transitionRecipe: 'hard-cut', tier: 'silver', overlapClass: 'short' } }),
    rec({ rating: 1, pair: { fromTitle: '_x', toTitle: 'y' }, transition: {}, version: { buildSha: 'zzz', auditionCohort: 'current' } }),
    rec({ rating: 1, version: {} }),
    '{broken line',
  ]);

  return cases;
}

// ---------------------------------------------------------------------------
// 3. appendCuefieldFeedback —— 落盘格式（只验 record 与文件内容）
// ---------------------------------------------------------------------------

function appendCases() {
  const cases = [];
  const add = (name, input) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cuefield-app-'));
    const file = path.join(dir, 'nested', 'feedback.jsonl');
    try {
      const result = capture(() => feedbackLog.appendCuefieldFeedback(file, input, FIXED_NOW));
      // 目录被 mkdirSync 递归建出来过；读回文件内容钉住落盘格式。
      let written = null;
      try {
        written = fs.readFileSync(file, 'utf8');
      } catch (error) {
        written = null;
      }
      cases.push({ name, input, result, written });
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  };

  add('最小记录', { rating: 1 });
  add('rating 非法（抛错，文件不该被建）', { rating: 9 });
  add('完整记录', { rating: 2, note: 'note', pair: { fromTitle: '晴天' }, transition: richTransition(), version: { buildSha: 'abc', auditionCohort: 'live' } });

  // 追加语义：第二次调用应该把第二行接在后面。
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cuefield-app2-'));
  const file = path.join(dir, 'feedback.jsonl');
  try {
    feedbackLog.appendCuefieldFeedback(file, { rating: 1 }, FIXED_NOW);
    feedbackLog.appendCuefieldFeedback(file, { rating: 2 }, FIXED_NOW);
    cases.push({
      name: '两次追加（两行，末尾带换行）',
      input: null,
      result: null,
      written: fs.readFileSync(file, 'utf8'),
    });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }

  return cases;
}

// ---------------------------------------------------------------------------
// 落盘 / 校验
// ---------------------------------------------------------------------------

function serialize(cases) {
  return cases.map(line).join('\n') + '\n';
}

function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const targets = [
    ['cuefield-feedback-record-cases.jsonl', recordCases()],
    ['cuefield-feedback-stats-cases.jsonl', statsCases()],
    ['cuefield-feedback-append-cases.jsonl', appendCases()],
  ];

  let drifted = 0;
  for (const [name, cases] of targets) {
    const target = path.join(FIXTURE_DIR, name);
    const text = serialize(cases);
    if (mode === 'write') {
      fs.mkdirSync(FIXTURE_DIR, { recursive: true });
      fs.writeFileSync(target, text, 'utf8');
      console.log(`写入 ${name}：${cases.length} 条`);
    } else {
      const current = fs.existsSync(target) ? fs.readFileSync(target, 'utf8') : '';
      if (current !== text) {
        drifted += 1;
        console.error(`漂移：${name} 与 JS 现状不一致（跑 --write 重录）`);
      } else {
        console.log(`一致 ${name}：${cases.length} 条`);
      }
    }
  }

  if (mode === 'check' && drifted > 0) process.exit(1);
}

main();
