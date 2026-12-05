#!/usr/bin/env node
/**
 * 录制 `/api/lyric`（网易云）的**合并编排**，产出回放 fixture。
 *
 * ## 录什么、不录什么
 *
 * 切 `lyricNodeText` / `lyricBodyHasPrimary` / `lyricBodyHasTranslation` /
 * `mergeLyricBodies` / `lyricPayloadFromBody` 的原文，以及 `loadNeteaseLyricBundle`
 * 里**合并那一段**。
 *
 * **缓存与 in-flight 合流不录** —— 它们是有状态的（`Map` + `Date.now()`），
 * 录进 fixture 就得冻结时钟、还得模拟并发，脆而且不可读。缓存行为由 Rust 侧
 * `netease_lyric.rs` 的单测直接钉（TTL / 上限 / 空结果不存）。
 *
 * 所以 fixture 的粒度是：**给一对 `lyric_new` / `lyric` 应答，产出 payload + 合并后 body**。
 *
 * 用法：
 *   node scripts/record-netease-lyric.js --write
 *   node scripts/record-netease-lyric.js --check
 */

const fs = require('fs');
const path = require('path');
const { extractSourceFunction } = require('./lib/extract-source-function');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'netease-lyric-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const FUNCTIONS = [
  'lyricNodeText',
  'lyricBodyHasPrimary',
  'lyricBodyHasTranslation',
  'mergeLyricBodies',
  'lyricPayloadFromBody',
];

/**
 * Preamble：桩替换 `lyric_new` / `lyric`，并把 `loadNeteaseLyricBundle` 的合并段
 * 抄成 `__mergeBundle` —— 这段没有具名函数可切（它是 `task` 里的内联 async IIFE），
 * 所以照抄。**抄错了录制器会红**：每一处分支都有 case 覆盖。
 */
const PREAMBLE = `
let __script = [];
let __log = [];

function __setEnv(cfg) {
  __script = cfg.script || {};
  __log = [];
}
function __takeLog() { return __log.slice(); }

// 对应 lyric_new({ id, cookie, timestamp })
async function lyric_new(query) {
  __log.push({ kind: 'lyric_new', id: String(query.id) });
  const entry = __script.lyric_new;
  if (!entry) throw new Error('no script for lyric_new');
  if (entry.throw) throw new Error(entry.throw);
  return { body: entry.body === undefined ? {} : entry.body };
}
async function lyric(query) {
  __log.push({ kind: 'lyric', id: String(query.id) });
  const entry = __script.lyric;
  if (!entry) throw new Error('no script for lyric');
  if (entry.throw) throw new Error(entry.throw);
  return { body: entry.body === undefined ? {} : entry.body };
}

// loadNeteaseLyricBundle 里「两趟并发 → 合并」那一段（不含缓存与合流）。
async function __mergeBundle(id) {
  const [newResult, legacyResult] = await Promise.allSettled([
    lyric_new({ id, cookie: '', timestamp: 0 }),
    lyric({ id, cookie: '', timestamp: 0 }),
  ]);
  let body = {};
  let source = 'lyric';
  if (newResult.status === 'fulfilled') {
    body = (newResult.value && newResult.value.body) || {};
    source = 'lyric_new';
  }
  if (legacyResult.status === 'fulfilled') {
    const legacyBody = (legacyResult.value && legacyResult.value.body) || {};
    if (source === 'lyric_new') {
      body = mergeLyricBodies(body, legacyBody);
      source = 'lyric_new+lyric';
    } else {
      body = legacyBody;
      source = 'lyric';
    }
  }
  return { payload: lyricPayloadFromBody(body, source), body, source };
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-netease-lyric-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { ${FUNCTIONS.join(', ')}, __mergeBundle, __setEnv, __takeLog });\n`;
  fs.writeFileSync(temp, `${PREAMBLE}\n\n${pieces.join('\n\n')}\n\n${tail}`, 'utf8');
  try {
    delete require.cache[temp];
    return require(temp);
  } finally {
    try {
      fs.unlinkSync(temp);
    } catch (_) {
      /* 删不掉不该让录制失败 */
    }
  }
}

// ---------------------------------------------------------------------------
// case
// ---------------------------------------------------------------------------

async function runCase(name, script) {
  const probe = loadProbe();
  probe.__setEnv({ script });
  const result = await probe.__mergeBundle('123');
  return {
    name,
    script,
    requests: probe.__takeLog(),
    result: { ok: true, value: result },
  };
}

async function buildCases() {
  const cases = [];
  const add = async (name, script) => {
    cases.push(await runCase(name, script));
  };

  // --- 1) 两趟都成功 ---
  await add('两趟都成功：new 给 yrc，legacy 给翻译', {
    lyric_new: { body: { lrc: { lyric: '[00:01]主歌' }, yrc: { lyric: '[0]逐[1]字' } } },
    lyric: { body: { tlyric: { lyric: '[00:01]译文' } } },
  });
  await add('两趟都成功：new 已有 lrc + tlyric，legacy 多余', {
    lyric_new: {
      body: { lrc: { lyric: 'NEW-lrc' }, tlyric: { lyric: 'NEW-t' } },
    },
    lyric: { body: { lrc: { lyric: 'OLD-lrc' }, tlyric: { lyric: 'OLD-t' } } },
  });
  await add('两趟都成功：new 缺 lrc，legacy 补上', {
    lyric_new: { body: { yrc: { lyric: 'Y' } } },
    lyric: { body: { lrc: { lyric: 'OLD-lrc' } } },
  });

  // --- 2) 只有一趟成功 ---
  await add('only lyric_new', {
    lyric_new: { body: { lrc: { lyric: 'L' } } },
    lyric: { throw: 'legacy down' },
  });
  await add('only lyric', {
    lyric_new: { throw: 'new down' },
    lyric: { body: { lrc: { lyric: 'L' }, tlyric: { lyric: 'T' } } },
  });
  await add('两趟都失败', {
    lyric_new: { throw: 'new down' },
    lyric: { throw: 'legacy down' },
  });

  // --- 3) 空 body / 缺字段 ---
  await add('new 的 body 是 null', {
    lyric_new: { body: null },
    lyric: { body: { lrc: { lyric: 'L' } } },
  });
  await add('两趟都是空 body', {
    lyric_new: { body: {} },
    lyric: { body: {} },
  });
  await add('lyric 不是字符串（数字）', {
    lyric_new: { body: { lrc: { lyric: 123 } } },
    lyric: { body: { lrc: { lyric: 'L' } } },
  });

  // --- 4) 七个节点的补缺 ---
  await add('七个节点全部由 legacy 补', {
    lyric_new: { body: { lrc: { lyric: 'P' } } },
    lyric: {
      body: {
        tlyric: { lyric: 'T' },
        yrc: { lyric: 'Y' },
        ytlrc: { lyric: 'YT' },
        romalrc: { lyric: 'R' },
        yromalrc: { lyric: 'YR' },
        klyric: { lyric: 'K' },
      },
    },
  });
  await add('romalrc / yromalrc / klyric 只在 legacy 有', {
    lyric_new: { body: {} },
    lyric: {
      body: {
        romalrc: { lyric: 'R' },
        yromalrc: { lyric: 'YR' },
        klyric: { lyric: 'K' },
      },
    },
  });
  await add('legacy 的节点是空对象（不补）', {
    lyric_new: { body: { lrc: { lyric: 'P' } } },
    lyric: { body: { tlyric: {} } },
  });
  await add('legacy 的 tlyric.lyric 是空串（不补）', {
    lyric_new: { body: { lrc: { lyric: 'P' } } },
    lyric: { body: { tlyric: { lyric: '' } } },
  });

  cases.sort((left, right) => (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
  return cases;
}

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const cases = await buildCases();
  const text = cases.map((item) => JSON.stringify(item)).join('\n') + '\n';
  if (mode === 'write') {
    fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
    process.stdout.write(`写入 ${path.basename(FIXTURE_PATH)}：${cases.length} 条\n`);
    return;
  }
  const current = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
  if (current !== text) {
    process.stderr.write(`漂移：${path.basename(FIXTURE_PATH)} 与 JS 现状不一致（跑 --write 重录）\n`);
    process.exit(1);
  }
  process.stdout.write(`一致 ${path.basename(FIXTURE_PATH)}：${cases.length} 条\n`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
