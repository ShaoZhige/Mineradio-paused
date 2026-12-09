#!/usr/bin/env node
/**
 * 录制网易云**建歌单 / 收藏单曲**（`/api/playlist/create` + `/api/playlist/add-song`）的编排。
 *
 * 和别的录制器不同，这里三条上游**直接 require 官方 API 包的真模块**
 * （`node_modules/NeteaseCloudMusicApi/module/*.js`），只把它们的 `request` 换成按脚本
 * 应答的桩。理由是这三条上游的规则本身就有一半在模块里：
 *
 * - `playlist_tracks` 的 **512 翻倍重试**；
 * - `playlist_track_add` 把 `ids` 摊成 `[{type:3,id}]`；
 * - 两条各自的 `createOption(query[, 'weapi'])` —— **少写第二个实参就掉到 eapi**。
 *
 * 手抄一份等于另写一个实现，而这几条又都是写操作（真打一次就动用户账号），所以必须
 * 让真码跑。`__request` 负责复刻 `util/request.js` 的「什么时候 resolve / reject」：
 * 状态码推导与 `SPECIAL_STATUS_CODES` 白名单都是从真源码里抠出来的，不手写。
 *
 * 路由块与 `requireLogin` 从 `server.js` 原文切；`readRequestBody` 换成「直接给体」的桩
 * （原始字节的 JSON→表单回退由 Rust 侧单测覆盖），
 * `invalidateNeteasePlaylistTrackIndex` 只记参数。
 *
 * 用法：
 *   node scripts/record-netease-playlist-edit.js --write
 *   node scripts/record-netease-playlist-edit.js --check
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
  'netease-playlist-edit-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');
const REQUEST_JS = path.join(
  REPO_ROOT,
  'node_modules',
  'NeteaseCloudMusicApi',
  'util',
  'request.js',
);

/** 冻结时钟：路由里 `timestamp: Date.now()` 会进 http 选项，钉住才可复现。 */
const NOW = Date.parse('2026-01-01T00:00:00Z');

const ROUTES = ['/api/playlist/create', '/api/playlist/add-song'];

function extractRoute(source, routePath) {
  const marker = `if (pn === '${routePath}') {`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到路由块 ${routePath}`);
  const endMarker = '\n    return;\n  }\n';
  const end = source.indexOf(endMarker, start);
  if (end < 0) throw new Error(`路由块 ${routePath} 没有预期收尾`);
  return source.slice(start, end + endMarker.length).replace(/\r\n/g, '\n');
}

/** `const SPECIAL_STATUS_CODES = new Set([...])` —— 原文抠出来，别手抄。 */
function extractSpecialStatusCodes() {
  const source = fs.readFileSync(REQUEST_JS, 'utf8');
  const match = source.match(/const SPECIAL_STATUS_CODES = new Set\(\[[^\]]*\]\)/);
  if (!match) throw new Error('request.js 里找不到 SPECIAL_STATUS_CODES');
  return match[0];
}

const PREAMBLE = `
const path = require('path');
const __realLog = console.log.bind(console);
console.log = () => {};
console.warn = () => {};
console.error = () => {};

const __NOW = ${NOW};
Date.now = () => __NOW;

${extractSpecialStatusCodes()};

// ---- server.js 的模块级状态 ----
let userCookie = '';
let __cfg = {};
let __calls = [];
let __invalidations = [];
let __response = null;

function __reset(cfg) {
  __cfg = cfg || {};
  userCookie = __cfg.cookie || '';
  __calls = [];
  __invalidations = [];
  __response = null;
}

function __takeCalls() { return __calls.slice(); }
function __takeInvalidations() { return __invalidations.slice(); }
function __takeResponse() { return __response; }

const getLoginInfo = async () => __cfg.login || { loggedIn: false };

const sendJSON = (res, data, status) => { __response = { status: status || 200, body: data }; };

// 原始字节的解析（JSON → 表单回退）在 Rust 侧单测里覆盖，这里直接给对象。
const readRequestBody = async () => (__cfg.body === undefined ? {} : __cfg.body);
let req = { method: 'GET' };

const invalidateNeteasePlaylistTrackIndex = (id) => { __invalidations.push(String(id || '')); };

// ---- 复刻 util/request.js 的 resolve / reject 规则 ----
function __deepCopy(value) { return value === undefined ? undefined : JSON.parse(JSON.stringify(value)); }

function __callsFor(uri) { return __calls.filter((call) => call.uri === uri).length; }

function __request(uri, data, options) {
  __calls.push({
    uri,
    crypto: (options && options.crypto) || '',
    data: __deepCopy(data),
  });
  const entry = (__cfg.script || {})[uri];
  if (!entry) throw new Error('no script for ' + uri);

  let selected = entry;
  if (entry.plan) {
    const index = __callsFor(uri) - 1;
    selected = entry.plan[index] || entry.plan[entry.plan.length - 1];
  }
  // 「throwAnswer」= 这一步 request() 会 reject 出来的那个对象。
  // 传输失败在 axios 的 .catch 里就是这个形状，所以它**不是** Error。
  if (selected.throwAnswer) throw __deepCopy(selected.throwAnswer);

  const httpStatus = selected.status === undefined ? 200 : selected.status;
  let body = selected.body === undefined ? {} : __deepCopy(selected.body);
  if (typeof body.code !== 'undefined') body.code = Number(body.code);
  let status = Number(body.code || httpStatus);
  if (SPECIAL_STATUS_CODES.has(body.code)) status = 200;
  if (!(status > 100 && status < 600)) status = 400;

  const answer = { status, body, cookie: [] };
  if (status === 200) return answer;
  throw answer;
}

// ---- 三条上游：官方模块原文 + 自己的 request ----
const __module = (name) => require(path.join(
  __REPO_ROOT__, 'node_modules', 'NeteaseCloudMusicApi', 'module', name + '.js',
));
const __playlistCreate = __module('playlist_create');
const __playlistTracks = __module('playlist_tracks');
const __playlistTrackAdd = __module('playlist_track_add');

const playlist_create = (query) => __playlistCreate(query, __request);
const playlist_tracks = (query) => __playlistTracks(query, __request);
const playlist_track_add = (query) => __playlistTrackAdd(query, __request);

async function __route(pathAndQuery, method) {
  const url = new URL('http://127.0.0.1' + pathAndQuery);
  const pn = url.pathname;
  const res = {};
  req = { method: method || 'GET' };

${ROUTES.map((route) => extractRoute(fs.readFileSync(SOURCE, 'utf8'), route)).join('\n\n')}

  return null;
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const helpers = ['requireLogin', 'normalizeApiCode', 'normalizeApiMessage']
    .map((name) => extractSourceFunction(source, name).replace(/\r\n/g, '\n'))
    .join('\n\n');
  const temp = path.join(ZTEST, `.probe-netease-playlist-edit-${process.pid}.js`);
  const tail = `Object.assign(module.exports, {
  __reset, __takeCalls, __takeInvalidations, __takeResponse, __route, __NOW,
});\n`;
  const body = `${PREAMBLE.replace('__REPO_ROOT__', JSON.stringify(REPO_ROOT))}\n\n${helpers}\n\n${tail}`;
  fs.writeFileSync(temp, body, 'utf8');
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

const LOGIN = { loggedIn: true, userId: '42' };
const COOKIE = 'MUSIC_U=abc; __csrf=xyz';

const CREATE = '/api/playlist/create';
const MANIPULATE = '/api/playlist/manipulate/tracks';
const TRACK_ADD = '/api/playlist/track/add';

/** 传输失败时 `request()` reject 出来的对象（axios 的 .catch 就是这个形状）。 */
const transportFailure = (message) => ({
  throwAnswer: { status: 502, body: { code: 502, msg: message }, cookie: [] },
});

const okBody = (extra) => ({ body: { code: 200, ...extra } });

const cases = [
  // ---------- 建歌单：守卫与参数 ----------
  {
    name: 'create: 未登录 → 401，零出网',
    cookie: '',
    login: { loggedIn: false },
    method: 'POST',
    body: {},
    query: CREATE,
    script: {},
  },
  {
    name: 'create: 已登录但 userId 为 0 → 401',
    cookie: COOKIE,
    login: { loggedIn: true, userId: 0 },
    method: 'POST',
    body: { name: 'x' },
    query: CREATE,
    script: {},
  },
  {
    name: 'create: 缺 name（空体）→ 400',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: {},
    query: CREATE,
    script: {},
  },
  {
    name: 'create: name 全是空白 → trim 之后 400',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { name: '   ' },
    query: CREATE,
    script: {},
  },
  {
    name: 'create: GET 不读体，name 只能从 query 来',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: { name: 'ignored' },
    query: CREATE + '?name=%E4%BB%8E%20query&privacy=10',
    script: { [CREATE]: okBody({ id: 7 }) },
  },
  {
    name: 'create: 正常（body.name 优先，privacy 缺省 "0"）',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { name: '我的新歌单' },
    query: CREATE + '?name=query-name&privacy=10',
    script: { [CREATE]: okBody({ playlist: { id: 11, name: '我的新歌单' } }) },
  },
  {
    // `body.privacy = 0` 是 falsy → 落 query 的 '10'
    name: 'create: body.privacy=0（falsy）→ 取 query 的 privacy',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { name: 'x', privacy: 0 },
    query: CREATE + '?privacy=10',
    script: { [CREATE]: okBody({ playlist: { id: 12 } }) },
  },
  {
    name: 'create: body.name 是数字 → String() 后再 trim',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { name: 12345 },
    query: CREATE,
    script: { [CREATE]: okBody({ data: { id: 13 } }) },
  },

  // ---------- 建歌单：应答形状 ----------
  {
    name: 'create: 上游只回 data → playlist 取 data',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { name: 'x' },
    query: CREATE,
    script: { [CREATE]: okBody({ data: { id: 21, name: 'x' } }) },
  },
  {
    name: 'create: 上游什么都没回 → playlist 是空对象',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { name: 'x' },
    query: CREATE,
    script: { [CREATE]: okBody({}) },
  },
  {
    // 502 在 request.js 的白名单里 → promise resolve，路由**不看 code**，照样 200。
    name: 'create: 上游回 code 502（白名单）→ 仍是 200',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { name: 'x' },
    query: CREATE,
    script: { [CREATE]: { body: { code: 502, message: '内部错误' } } },
  },
  {
    name: 'create: 上游回 code 250（非白名单）→ reject → 500 空体',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { name: 'x' },
    query: CREATE,
    script: { [CREATE]: { body: { code: 250, message: 'nope' } } },
  },
  {
    name: 'create: 传输失败（502 白名单之前就 reject）→ 500 空体',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { name: 'x' },
    query: CREATE,
    script: { [CREATE]: transportFailure('boom') },
  },

  // ---------- 收藏：守卫与参数 ----------
  {
    name: 'add: 未登录 → 401，零出网',
    cookie: '',
    login: { loggedIn: false },
    method: 'POST',
    body: {},
    query: '/api/playlist/add-song',
    script: {},
  },
  {
    name: 'add: 缺 pid → 400',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: '9' },
    query: '/api/playlist/add-song',
    script: {},
  },
  {
    name: 'add: 缺 id → 400',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12' },
    query: '/api/playlist/add-song',
    script: {},
  },
  {
    name: 'add: pid / id 都从 query 来（GET）',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/playlist/add-song?pid=12&id=34',
    script: { [MANIPULATE]: okBody({}) },
  },

  // ---------- 收藏：首选成功 ----------
  {
    name: 'add: 首选 200 → 嵌套 body + 一条 attempt',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: 12, id: '34' },
    query: '/api/playlist/add-song',
    script: { [MANIPULATE]: okBody({ added: 1 }) },
  },
  {
    // body.id 是数字 → `String(id)` → `"123"` → split 成一个字符串 id
    name: 'add: 数字 id 落成字符串 trackIds',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: 123 },
    query: '/api/playlist/add-song',
    script: { [MANIPULATE]: okBody({}) },
  },
  {
    name: 'add: 多个 id（逗号分隔）→ trackIds 是 JSON 数组',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', ids: '34,56' },
    query: '/api/playlist/add-song',
    script: { [MANIPULATE]: okBody({}) },
  },
  {
    // 首选 200 但体里带 error → success=false → 走兜底
    name: 'add: 首选 200 带 error → 兜底成功后成功',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: '34' },
    query: '/api/playlist/add-song',
    script: {
      [MANIPULATE]: okBody({ error: '曲目已存在' }),
      [TRACK_ADD]: okBody({}),
    },
  },

  // ---------- 收藏：512 重试 ----------
  {
    name: 'add: 首选 512 → trackIds 翻倍重试，重试 200 成功',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: '34,56' },
    query: '/api/playlist/add-song',
    script: {
      [MANIPULATE]: {
        plan: [{ body: { code: 512, message: '重复收藏' } }, okBody({ added: 2 })],
      },
    },
  },
  {
    name: 'add: 512 重试仍 512 → 重试 reject 抛出 → 500 空体',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: '34' },
    query: '/api/playlist/add-song',
    script: {
      [MANIPULATE]: {
        plan: [
          { body: { code: 512 } },
          { body: { code: 512 } },
        ],
      },
    },
  },
  {
    name: 'add: 512 重试传输失败 → 500 空体',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: '34' },
    query: '/api/playlist/add-song',
    script: {
      [MANIPULATE]: {
        plan: [{ body: { code: 512 } }, transportFailure('retry boom')],
      },
    },
  },

  // ---------- 收藏：兜底 ----------
  {
    name: 'add: 首选 500 → 兜底 track_add 成功',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: '34' },
    query: '/api/playlist/add-song',
    script: {
      [MANIPULATE]: { body: { code: 500, message: '内部错误' } },
      [TRACK_ADD]: okBody({ added: 1 }),
    },
  },
  {
    name: 'add: 两趟都失败 → 409 + PLAYLIST_ADD_FAILED',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: '34' },
    query: '/api/playlist/add-song',
    script: {
      [MANIPULATE]: { body: { code: 500 } },
      [TRACK_ADD]: { body: { code: 500 } },
    },
  },
  {
    name: 'add: 两趟都回 401 → 失败但状态码是 401',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: '34' },
    query: '/api/playlist/add-song',
    script: {
      [MANIPULATE]: { body: { code: 401, message: '未登录' } },
      [TRACK_ADD]: { body: { code: 401, message: '未登录' } },
    },
  },
  {
    name: 'add: 首选传输失败 → 兜底成功（502 不进白名单那套）',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: '34' },
    query: '/api/playlist/add-song',
    script: {
      [MANIPULATE]: transportFailure('primary boom'),
      [TRACK_ADD]: okBody({}),
    },
  },
  {
    name: 'add: 兜底 resolve 但体里 code 不是 200 → 仍然失败',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: '34' },
    query: '/api/playlist/add-song',
    script: {
      [MANIPULATE]: { body: { code: 500, msg: 'primary' } },
      [TRACK_ADD]: { body: { code: 800, msg: 'folded' } },
    },
  },
  {
    // 扁平的 `{}` 体：code 一路兜到 payload.status（=200），于是算成功。
    name: 'add: 首选体是空对象 → code 落 200 → 算成功',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { pid: '12', id: '34' },
    query: '/api/playlist/add-song',
    script: { [MANIPULATE]: { body: {} } },
  },
];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe();
  const recorded = [];

  for (const item of cases) {
    probe.__reset({
      cookie: item.cookie,
      login: item.login,
      body: item.body,
      script: item.script,
    });
    await probe.__route(item.query, item.method);
    recorded.push({
      name: item.name,
      cookie: item.cookie,
      login: item.login,
      method: item.method,
      body: item.body,
      query: item.query,
      script: item.script,
      calls: probe.__takeCalls(),
      invalidations: probe.__takeInvalidations(),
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
