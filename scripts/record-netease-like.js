#!/usr/bin/env node
/**
 * 录制网易云**红心**（`/api/song/like`、`/api/song/like/check`）的编排。
 *
 * 两条路由的原文从 `server.js` 按 `if (pn === '…') {` 到 `    return;\n  }\n` 切出来，
 * 不手抄；上游三个模块函数（`like_song` / `song_like_check` / `likelist`）在这里换成
 * 按脚本应答的桩，于是 fixture 记下两件东西：
 *
 * 1. **上游收到了什么**（`ids` 那个 JSON 字符串、`uid`、`like` 是 "true"/"false"）；
 * 2. **路由回了什么**（含 400 `Missing song id`、`check` 的两级兜底）。
 *
 * 棘手的几处：
 *
 * - `check` 的第一趟失败是**吞掉**的（`try { … } catch (e) { console.warn }`），
 *   第二趟（`likelist`）失败才抛到路由 → 500。fixture 用 `{ throw: … }` 表达。
 * - `ids.map(Number).filter(Boolean)` 会把 `0` / 非数字丢掉，但**回包里的 `ids`
 *   仍是原始字符串**。
 * - `requireLogin` 是 server.js 的函数，这里有 cookie 就给已登录态；未登录那条
 *   分支交给服务端路由测试（`song_like_routes_require_login_first`），不在这里录。
 *
 * 用法：
 *   node scripts/record-netease-like.js --write
 *   node scripts/record-netease-like.js --check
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
  'netease-like-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

/** 冻结时钟：路由里 `timestamp: Date.now()` 会进请求，钉住才可复现。 */
const NOW = Date.parse('2026-01-01T00:00:00Z');

const ROUTES = ['/api/song/like/check', '/api/song/like'];

function extractRoute(source, routePath) {
  const marker = `if (pn === '${routePath}') {`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到路由块 ${routePath}`);
  const endMarker = '\n    return;\n  }\n';
  const end = source.indexOf(endMarker, start);
  if (end < 0) throw new Error(`路由块 ${routePath} 没有预期收尾`);
  return source.slice(start, end + endMarker.length);
}

const PREAMBLE = `
const __realLog = console.log.bind(console);
console.log = () => {};
console.warn = () => {};
console.error = () => {};

const __NOW = ${NOW};
Date.now = () => __NOW;

// ---- server.js 的模块级状态 ----
let userCookie = '';
let __cfg = {};
let __calls = [];
let __response = null;

function __reset(cfg) {
  __cfg = cfg || {};
  userCookie = __cfg.cookie || '';
  __calls = [];
  __response = null;
}

function __takeCalls() { return __calls.slice(); }
function __takeResponse() { return __response; }

const getLoginInfo = async () => __cfg.login || { loggedIn: false };

const sendJSON = (res, data, status) => { __response = { status: status || 200, body: data }; };

// readRequestBody：JS 那边是流式收集；这里直接给一段固定文本。
const readRequestBody = async () => __cfg.body || {};

function __upstream(kind, args) {
  __calls.push({ kind, args });
  const entry = (__cfg.script || {})[kind];
  if (!entry) throw new Error('no script for ' + kind);
  if (entry.throw) throw new Error(entry.throw);
  return { status: entry.status === undefined ? 200 : entry.status, body: entry.body === undefined ? {} : entry.body, cookie: [] };
}

const song_like_check = async (query) => __upstream('song_like_check', { ids: String(query.ids) });
const likelist = async (query) => __upstream('likelist', { uid: String(query.uid) });
const like_song = async (query) => __upstream('like_song', { id: String(query.id), like: String(query.like) });

async function __route(pathAndQuery, method, body) {
  __cfg.body = body === undefined ? {} : body;
  const url = new URL('http://127.0.0.1' + pathAndQuery);
  const pn = url.pathname;
  const res = {};
  const req = { method: method || 'GET' };

${ROUTES.map((route) => extractRoute(fs.readFileSync(SOURCE, 'utf8'), route)).join('\n\n')}

  return null;
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = ['requireLogin'].map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-netease-like-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { __reset, __takeCalls, __takeResponse, __route, __NOW });\n`;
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

const LOGIN = { loggedIn: true, userId: '42', nickname: 'shao' };
const COOKIE = 'MUSIC_U=abc; __csrf=xyz';

const cases = [
  // ---- check：首选直接答 ----
  {
    kind: 'check',
    name: 'check: 直接问，上游回数组',
    cookie: COOKIE,
    query: '/api/song/like/check?ids=1,2,3',
    script: { song_like_check: { body: { data: [1, 3] } } },
  },
  {
    kind: 'check',
    name: 'check: 直接问，上游回对象（值是布尔）',
    cookie: COOKIE,
    query: '/api/song/like/check?ids=1,2',
    script: { song_like_check: { body: { data: { 1: true, 2: false } } } },
  },
  {
    kind: 'check',
    name: 'check: 直接问，上游回 ids 字段',
    cookie: COOKIE,
    query: '/api/song/like/check?ids=5',
    script: { song_like_check: { body: { ids: [5] } } },
  },
  // ---- check：兜底 ----
  {
    kind: 'check',
    name: 'check: 上游答空数组 → 退到 likelist',
    cookie: COOKIE,
    query: '/api/song/like/check?ids=1,2',
    script: {
      song_like_check: { body: { data: [] } },
      likelist: { body: { ids: [2] } },
    },
  },
  {
    kind: 'check',
    name: 'check: 直接问抛错 → 退到 likelist（错误被吞）',
    cookie: COOKIE,
    query: '/api/song/like/check?ids=7',
    script: {
      song_like_check: { throw: 'boom' },
      likelist: { body: { ids: [7] } },
    },
  },
  {
    kind: 'check',
    name: 'check: 两趟都空',
    cookie: COOKIE,
    query: '/api/song/like/check?ids=1',
    script: {
      song_like_check: { body: {} },
      likelist: { body: {} },
    },
  },
  // ---- check：入参边界 ----
  {
    kind: 'check',
    name: 'check: ids 里混了空格 / 空段',
    cookie: COOKIE,
    query: '/api/song/like/check?ids=%201%20,%20,2',
    script: { song_like_check: { body: { data: [1] } } },
  },
  {
    kind: 'check',
    name: 'check: 只有非数字 id（trackIds 是 [null] 之外的空数组）',
    cookie: COOKIE,
    query: '/api/song/like/check?ids=abc,0',
    script: { song_like_check: { body: { data: [] } }, likelist: { body: { ids: [] } } },
  },
  {
    kind: 'check',
    name: 'check: 缺 ids → 400',
    cookie: COOKIE,
    query: '/api/song/like/check',
    script: {},
  },
  {
    kind: 'check',
    name: 'check: ids 全空格 → 400',
    cookie: COOKIE,
    query: '/api/song/like/check?ids=%20%20',
    script: {},
  },
  // ---- like ----
  {
    kind: 'like',
    name: 'like: GET 默认（不传 like 就是红心）',
    cookie: COOKIE,
    query: '/api/song/like?id=100',
    method: 'GET',
    script: { like_song: { body: { code: 200 } } },
  },
  {
    kind: 'like',
    name: 'like: query like=false 取消',
    cookie: COOKIE,
    query: '/api/song/like?id=100&like=false',
    method: 'GET',
    script: { like_song: { body: { code: 200 } } },
  },
  {
    kind: 'like',
    name: 'like: query like=0 仍算红心（只认字面量 false）',
    cookie: COOKIE,
    query: '/api/song/like?id=100&like=0',
    method: 'GET',
    script: { like_song: { body: { code: 200 } } },
  },
  {
    kind: 'like',
    name: 'like: POST 体里的布尔 false',
    cookie: COOKIE,
    query: '/api/song/like',
    method: 'POST',
    body: { id: '200', like: false },
    script: { like_song: { body: { code: 200 } } },
  },
  {
    kind: 'like',
    name: 'like: POST 体的 id 优先于 query',
    cookie: COOKIE,
    query: '/api/song/like?id=query-id',
    method: 'POST',
    body: { id: 'body-id' },
    script: { like_song: { body: { code: 200 } } },
  },
  {
    kind: 'like',
    name: 'like: 上游 500（体里有 code）',
    cookie: COOKIE,
    query: '/api/song/like?id=300',
    method: 'GET',
    script: { like_song: { status: 500, body: { code: 500, message: 'err' } } },
  },
  {
    kind: 'like',
    name: 'like: 缺 id → 400',
    cookie: COOKIE,
    query: '/api/song/like',
    method: 'POST',
    body: {},
    script: {},
  },
];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe();
  const recorded = [];

  for (const item of cases) {
    probe.__reset({ cookie: item.cookie, login: LOGIN, script: item.script });
    // 路由块里 `requireLogin` 自己会调 `getLoginInfo()`，这里给的是已登录态。
    await probe.__route(item.query, item.method || 'GET', item.body);
    recorded.push({
      kind: item.kind,
      name: item.name,
      cookie: item.cookie,
      query: item.query,
      method: item.method || 'GET',
      body: item.body === undefined ? null : item.body,
      script: item.script,
      calls: probe.__takeCalls(),
      result: probe.__takeResponse(),
    });
  }

  const text = recorded.map((item) => JSON.stringify(item)).join('\n') + '\n';

  if (mode === 'write') {
    fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
    process.stdout.write(`写入 ${path.basename(FIXTURE_PATH)}：${recorded.length} 条\n`);
    return;
  }
  const current = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
  if (current !== text) {
    process.stderr.write(
      `漂移：${path.basename(FIXTURE_PATH)} 与 JS 现状不一致（跑 --write 重录）\n`,
    );
    process.exit(1);
  }
  process.stdout.write(`一致 ${path.basename(FIXTURE_PATH)}：${recorded.length} 条\n`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
