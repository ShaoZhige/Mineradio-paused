#!/usr/bin/env node
/**
 * 录制 `/api/podcast/hot`（网易云热门电台）的编排，产出回放 fixture。
 *
 * 切 `mapPodcastRadio` + 它依赖的链式取值辅助函数，桩替换 `dj_hot`。
 * 路由里那段「四层 raw 回退 + map + filter + more」没有具名函数（是内联表达式），
 * 照抄进 `__buildHot`。
 *
 * 用法：
 *   node scripts/record-podcast-hot.js --write
 *   node scripts/record-podcast-hot.js --check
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
  'podcast-hot-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const FUNCTIONS = ['mapPodcastRadio'];

const PREAMBLE = `
let __script = null;
let __log = [];

function __setEnv(cfg) {
  __script = cfg.script || null;
  __log = [];
}
function __takeLog() { return __log.slice(); }

async function dj_hot(query) {
  __log.push({ limit: query.limit, offset: query.offset });
  if (!__script) throw new Error('no script for dj_hot');
  if (__script.throw) throw new Error(__script.throw);
  return { body: __script.body === undefined ? {} : __script.body };
}

// 路由里那段（/api/podcast/hot 的内联表达式）。
function __buildHot(r) {
  const body = r.body || {};
  const raw = body.djRadios || body.djradios || body.radios || body.data || [];
  const podcasts = (Array.isArray(raw) ? raw : []).map(mapPodcastRadio).filter(p => p.id);
  return { podcasts, more: !!body.hasMore };
}

let userCookie = '';
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-podcast-hot-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { ${FUNCTIONS.join(', ')}, dj_hot, __buildHot, __setEnv, __takeLog });\n`;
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

/** 一个频段。 */
function radio(id, overrides = {}) {
  return {
    id,
    name: `频段 ${id}`,
    picUrl: `https://p1.music.126.net/${id}.jpg`,
    desc: '一个描述',
    dj: { nickname: '主播' },
    category: '情感',
    programCount: 12,
    subCount: 345,
    ...overrides,
  };
}

async function runCase(name, env) {
  const probe = loadProbe();
  probe.__setEnv({ script: env.script || null });
  let result;
  try {
    const r = await probe.dj_hot(
      { limit: env.limit, offset: env.offset, cookie: '', timestamp: 0 },
    );
    result = { ok: true, value: probe.__buildHot(r) };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  }
  return {
    name,
    limit: env.limit,
    offset: env.offset,
    routeLimit: env.routeLimit === undefined ? null : env.routeLimit,
    routeOffset: env.routeOffset === undefined ? null : env.routeOffset,
    script: env.script || null,
    requests: probe.__takeLog(),
    result,
  };
}

async function buildCases() {
  const cases = [];
  const add = async (name, env) => {
    cases.push(await runCase(name, env));
  };

  await add('正常：三个频段', {
    limit: 18,
    offset: 0,
    script: { body: { djRadios: [radio(1), radio(2), radio(3)], hasMore: true } },
  });
  await add('hasMore 缺失', {
    limit: 18,
    offset: 0,
    script: { body: { djRadios: [radio(1)] } },
  });
  await add('hasMore 是 0', {
    limit: 18,
    offset: 0,
    script: { body: { djRadios: [], hasMore: 0 } },
  });

  // 四层回退
  for (const key of ['djRadios', 'djradios', 'radios', 'data']) {
    await add(`raw 从 ${key} 取`, {
      limit: 18,
      offset: 0,
      script: { body: { [key]: [radio(7)] } },
    });
  }
  await add('djRadios 与 radios 都有（djRadios 优先）', {
    limit: 18,
    offset: 0,
    script: {
      body: { djRadios: [radio(1)], radios: [radio(2), radio(3)] },
    },
  });
  await add('body 全空', { limit: 18, offset: 0, script: { body: {} } });
  await add('raw 不是数组', {
    limit: 18,
    offset: 0,
    script: { body: { djRadios: 'nope' } },
  });
  await add('raw 里有 null 与缺 id 的', {
    limit: 18,
    offset: 0,
    script: { body: { djRadios: [null, { name: '没 id' }, radio(5)] } },
  });
  await add('用 rid 而不是 id', {
    limit: 18,
    offset: 0,
    script: { body: { djRadios: [{ rid: 9, name: '用 rid' }] } },
  });
  await add('字段全缺的频段', {
    limit: 18,
    offset: 0,
    script: { body: { djRadios: [{ id: 1 }] } },
  });
  await add('dj_hot 抛错', { limit: 18, offset: 0, script: { throw: 'hot down' } });

  // limit / offset 夹逼
  for (const [raw, expected] of [
    ['18', 18],
    ['0', 18],
    ['abc', 18],
    ['999', 30],
    ['1', 6],
    ['', 18],
  ]) {
    await add(`limit 夹逼：「${raw}」→ ${expected}`, {
      limit: expected,
      offset: 0,
      routeLimit: raw,
      routeOffset: '0',
      script: { body: { djRadios: [] } },
    });
  }
  for (const [raw, expected] of [
    ['0', 0],
    ['-5', 0],
    ['abc', 0],
    ['40', 40],
    ['', 0],
  ]) {
    await add(`offset 夹逼：「${raw}」→ ${expected}`, {
      limit: 18,
      offset: expected,
      routeLimit: '18',
      routeOffset: raw,
      script: { body: { djRadios: [] } },
    });
  }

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
