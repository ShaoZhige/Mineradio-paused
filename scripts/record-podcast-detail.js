#!/usr/bin/env node
/**
 * 录制 `/api/podcast/detail` 与 `/api/podcast/programs`，产出两份 fixture。
 *
 * 两条路由体（`server.js:6434` / `6449`）都从原文切；上游 `dj_detail` / `dj_program`
 * 换成桩（按用例回 body），`mapPodcastRadio` / `mapPodcastProgram` 用**真模块**
 * （`server/podcast-mapping.js`，与 `mineradio-core` 同源，已单独有回放）。
 *
 * 用法：
 *   node scripts/record-podcast-detail.js --write
 *   node scripts/record-podcast-detail.js --check
 */

const fs = require('fs');
const path = require('path');
const { extractSourceFunction } = require('./lib/extract-source-function');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const FIXTURES = path.join(REPO_ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures');
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const ROUTE_DETAIL = '/api/podcast/detail';
const ROUTE_PROGRAMS = '/api/podcast/programs';

function extractRoute(source, routePath) {
  const marker = `if (pn === '${routePath}') {`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到路由块 ${routePath}`);
  const endMarker = '\n    return;\n  }\n';
  const end = source.indexOf(endMarker, start);
  if (end < 0) throw new Error(`路由块 ${routePath} 没有预期收尾`);
  return source.slice(start, end + endMarker.length);
}

const SOURCE_TEXT = fs.readFileSync(SOURCE, 'utf8');

/*
 * `mapPodcastRadio` / `mapPodcastProgram` 在 server.js 里是 `require('../server/podcast-mapping')`
 * 进来的。录制器不 require 整个 server.js（顶层会碰 safeStorage），
 * 但 `server/podcast-mapping.js` 本身是纯函数模块，可以安全 require。
 */


const PREAMBLE = `
let __script = {};
let __log = [];
let __response = null;

let userCookie = '';



function __reset(cfg) {
  __script = cfg.script || {};
  __log = [];
  __response = null;
  userCookie = cfg.cookie || '';
}

function __takeLog() { return __log.slice(); }
function __takeResponse() { return __response; }

async function dj_detail(query) {
  __log.push({ kind: 'dj_detail', rid: query.rid, cookie: query.cookie, timestampType: typeof query.timestamp });
  if (__script.dj_detail && __script.dj_detail.throw) throw new Error(__script.dj_detail.throw);
  return { body: (__script.dj_detail && __script.dj_detail.body) || {} };
}

async function dj_program(query) {
  __log.push({
    kind: 'dj_program',
    rid: query.rid,
    limit: query.limit,
    offset: query.offset,
    asc: query.asc,
    cookie: query.cookie,
    timestampType: typeof query.timestamp,
  });
  if (__script.dj_program && __script.dj_program.throw) throw new Error(__script.dj_program.throw);
  return { body: (__script.dj_program && __script.dj_program.body) || {} };
}

async function __route(pathAndQuery) {
  const url = new URL('http://127.0.0.1' + pathAndQuery);
  const pn = url.pathname;
  const res = {};
  const sendJSON = (target, data, status) => { __response = { status: status || 200, body: data }; };
  const console = { error: () => {}, warn: () => {}, log: () => {} };
  Date.now = () => 1764547200000;

${extractRoute(SOURCE_TEXT, ROUTE_DETAIL)}

${extractRoute(SOURCE_TEXT, ROUTE_PROGRAMS)}

  return null;
}
`;

/**
 * `mapPodcastRadio` / `mapPodcastProgram` / `mapArtists` 都定义在 `server.js` 里，
 * 按函数名切出来。`mapPodcastProgram` 依赖前两个，所以三个一起切。
 */
const FUNCTIONS = ['mapArtists', 'mapPodcastRadio', 'mapPodcastProgram'];

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-podcast-detail-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { __reset, __takeLog, __takeResponse, __route });\n`;
  fs.writeFileSync(temp, `${PREAMBLE}\n${pieces.join('\n')}\n\n${tail}`, 'utf8');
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
// detail 用例
// ---------------------------------------------------------------------------

const RADIO = {
  id: 3001,
  name: '深夜电台',
  picUrl: 'https://p1.music.126.net/a.jpg',
  desc: '一个电台',
  dj: { nickname: '主播甲', avatarUrl: 'https://p1.music.126.net/dj.jpg' },
  programCount: 12,
  subCount: 345,
};

const detailCases = [
  { name: 'body.data 优先', script: { dj_detail: { body: { data: RADIO } } } },
  { name: 'body.djRadio', script: { dj_detail: { body: { djRadio: RADIO } } } },
  { name: 'body.radio', script: { dj_detail: { body: { radio: RADIO } } } },
  { name: '三者都缺 → 用 body 本身', script: { dj_detail: { body: RADIO } } },
  { name: 'data 为 null → 回落到 djRadio', script: { dj_detail: { body: { data: null, djRadio: RADIO } } } },
  { name: '空 body', script: { dj_detail: { body: {} } } },
  { name: '上游抛错', script: { dj_detail: { throw: 'boom' } } },
];

const detailQueries = [
  '?id=3001',
  '?rid=3001',
  '?id=&rid=3001',
  '',
];

// ---------------------------------------------------------------------------
// programs 用例
// ---------------------------------------------------------------------------

const PROGRAM = {
  id: 9001,
  name: '第一期',
  coverUrl: 'https://p1.music.126.net/p.jpg',
  duration: 1800000,
  createTime: 1764547200000,
  radio: RADIO,
  // 真实数据里节目带主歌，`id` 取自 `mainSong.id`（没有它会被 `.filter(p => p.id && p.name)` 掉）。
  mainSong: {
    id: 111,
    name: '第一期',
    ar: [{ id: 501, name: '主播甲' }],
    al: { id: 601, name: '深夜电台' },
    dt: 1800000,
    fee: 0,
  },
};

const programsCases = [
  { name: 'programs 数组带 radio', body: { programs: [PROGRAM, { ...PROGRAM, id: 9002, name: '第二期' }], count: 99, more: true } },
  { name: 'programs 空数组（radio 兜底）', body: { programs: [] } },
  { name: 'body.data.list', body: { data: { list: [PROGRAM] } } },
  { name: 'body.data.programs', body: { data: { programs: [PROGRAM] } } },
  { name: 'programs 缺键且 data 缺键', body: {} },
  { name: 'programs 不是数组（当空）', body: { programs: { a: 1 } } },
  { name: '节目的 id 或 name 缺失被过滤', body: { programs: [{ id: 1 }, { name: 'x' }, PROGRAM] } },
  { name: 'count 为 0 → 用 programs.length', body: { programs: [PROGRAM], count: 0 } },
  { name: 'more 是真值字符串', body: { programs: [PROGRAM], more: 'yes' } },
  { name: '上游抛错', throw: 'boom' },
];

const programsQueries = ['?id=3001', '?rid=3001', '?id=&rid=3001', '', '?id=3001&limit=1', '?id=3001&limit=100', '?id=3001&offset=-5'];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe();

  const detail = [];
  for (const item of detailCases) {
    for (const query of detailQueries.slice(0, 1)) {
      probe.__reset({ script: item.script, cookie: 'MUSIC_U=abc' });
      await probe.__route(`${ROUTE_DETAIL}${query}`);
      const result = probe.__takeResponse();
      detail.push({
        kind: 'podcast_detail',
        name: item.name,
        query,
        script: item.script,
        upstream: probe.__takeLog(),
        result,
        bodyText: JSON.stringify(result.body),
      });
    }
  }

  const programs = [];
  for (const item of programsCases) {
    for (const query of item.throw ? ['?id=3001'] : programsQueries) {
      probe.__reset({ script: { dj_program: { body: item.body, throw: item.throw } }, cookie: 'MUSIC_U=abc' });
      await probe.__route(`${ROUTE_PROGRAMS}${query}`);
      const result = probe.__takeResponse();
      programs.push({
        kind: 'podcast_programs',
        name: `${item.name}（${query || '无 query'}）`,
        query,
        script: { dj_program: { body: item.body, throw: item.throw } },
        upstream: probe.__takeLog(),
        result,
        bodyText: JSON.stringify(result.body),
      });
    }
  }

  const writes = [
    ['podcast-detail-cases.jsonl', detail],
    ['podcast-programs-cases.jsonl', programs],
  ];

  if (mode === 'write') {
    fs.mkdirSync(FIXTURES, { recursive: true });
    for (const [name, rows] of writes) {
      fs.writeFileSync(
        path.join(FIXTURES, name),
        rows.map((row) => JSON.stringify(row)).join('\n') + '\n',
        'utf8',
      );
      process.stdout.write(`写入 ${name}：${rows.length} 条\n`);
    }
    return;
  }
  let drift = false;
  for (const [name, rows] of writes) {
    const file = path.join(FIXTURES, name);
    const text = rows.map((row) => JSON.stringify(row)).join('\n') + '\n';
    const current = fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : '';
    if (current !== text) {
      process.stderr.write(`漂移：${name} 与 JS 现状不一致（跑 --write 重录）\n`);
      drift = true;
    } else {
      process.stdout.write(`一致 ${name}：${rows.length} 条\n`);
    }
  }
  if (drift) process.exit(1);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
