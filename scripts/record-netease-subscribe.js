#!/usr/bin/env node
/**
 * 录制网易云**订阅 / 点赞**四条路由的编排：
 *
 *   /api/album/subscribe          → album_sub        (weapi, /api/album/sub|unsub)
 *   /api/album/subscribe/check    → album_sublist    (weapi, 翻页)
 *   /api/playlist/subscribe       → playlist_subscribe (eapi, 带 checkToken)
 *   /api/song/comments/like       → comment_like     (weapi, threadId 拼接)
 *
 * 和 `record-netease-playlist-edit.js` 一样，四条上游**直接 require 官方包的真模块**，
 * 只把 `request` 换成按脚本应答的桩。这些模块的规则本身就藏在源码里：
 *
 * - `album_sub` 把 `t` 翻成 `sub` / `unsub` 拼进 URI；
 * - `playlist_subscribe` 的 `t === 1` 才塞 `checkToken`，且**强制**打开
 *   `query.checkToken`（→ 请求头 `X-antiCheatToken`）；
 * - `comment_like` 的 `resourceTypeMap[query.type]` 与 `threadId` 拼接；
 * - 每条各自的 `createOption(query[, crypto])` —— 只有歌单那条显式 eapi。
 *
 * 手抄等于另写实现，而这四条都是写操作（真打会动账号），所以必须让真码跑。
 *
 * 用法：
 *   node scripts/record-netease-subscribe.js --write
 *   node scripts/record-netease-subscribe.js --check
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
  'netease-subscribe-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');
const REQUEST_JS = path.join(
  REPO_ROOT,
  'node_modules',
  'NeteaseCloudMusicApi',
  'util',
  'request.js',
);

/** 冻结时钟：路由里 `timestamp: Date.now()` 会进 http 选项。 */
const NOW = Date.parse('2026-01-01T00:00:00Z');

const ROUTES = [
  '/api/album/subscribe',
  '/api/album/subscribe/check',
  '/api/playlist/subscribe',
  '/api/song/comments/like',
];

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

// 原始字节的解析（JSON → 表单回退）在 Rust 侧单测里覆盖，这里直接给对象。
const readRequestBody = async () => (__cfg.body === undefined ? {} : __cfg.body);
let req = { method: 'GET' };

// ---- 复刻 util/request.js 的 resolve / reject 规则 ----
function __deepCopy(value) { return value === undefined ? undefined : JSON.parse(JSON.stringify(value)); }

function __callsFor(uri) { return __calls.filter((call) => call.uri === uri).length; }

function __request(uri, data, options) {
  __calls.push({
    uri,
    crypto: (options && options.crypto) || '',
    // \`playlist_subscribe\` 会把 query.checkToken 强制设 true —— 这个开关决定
    // 请求头里有没有 X-antiCheatToken，必须录下来。
    checkToken: !!(options && options.checkToken),
    data: __deepCopy(data),
  });
  const entry = (__cfg.script || {})[uri];
  if (!entry) throw new Error('no script for ' + uri);

  let selected = entry;
  if (entry.plan) {
    const index = __callsFor(uri) - 1;
    selected = entry.plan[index] || entry.plan[entry.plan.length - 1];
  }
  // 「throwAnswer」= 这一步 request() 会 reject 出来的那个对象：
  // axios 的 .catch 造的是 {status:502, body:{code:502,msg}}，不是 Error。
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

// ---- 四条上游：官方模块原文 + 自己的 request ----
const __module = (name) => require(path.join(
  __REPO_ROOT__, 'node_modules', 'NeteaseCloudMusicApi', 'module', name + '.js',
));
const __albumSub = __module('album_sub');
const __albumSublist = __module('album_sublist');
const __playlistSubscribe = __module('playlist_subscribe');
const __commentLike = __module('comment_like');

const album_sub = (query) => __albumSub(query, __request);
const album_sublist = (query) => __albumSublist(query, __request);
const playlist_subscribe = (query) => __playlistSubscribe(query, __request);
const comment_like = (query) => __commentLike(query, __request);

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
  const helpers = ['requireLogin', 'normalizeApiCode']
    .map((name) => extractSourceFunction(source, name).replace(/\r\n/g, '\n'))
    .join('\n\n');
  const temp = path.join(ZTEST, `.probe-netease-subscribe-${process.pid}.js`);
  const tail = `Object.assign(module.exports, {
  __reset, __takeCalls, __takeResponse, __route, __NOW,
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

const ALBUM_SUB = '/api/album/sub';
const ALBUM_UNSUB = '/api/album/unsub';
const ALBUM_SUBLIST = '/api/album/sublist';
const PLAYLIST_SUBSCRIBE = '/api/playlist/subscribe';
const PLAYLIST_UNSUBSCRIBE = '/api/playlist/unsubscribe';
const COMMENT_LIKE = '/api/v1/comment/like';
const COMMENT_UNLIKE = '/api/v1/comment/unlike';

const okBody = (extra) => ({ body: { code: 200, ...extra } });
const transportFailure = (message) => ({
  throwAnswer: { status: 502, body: { code: 502, msg: message }, cookie: [] },
});

/** 造 n 条 sublist 行。 */
const rows = (n, startId = 1) =>
  Array.from({ length: n }, (_, index) => ({ id: startId + index }));

const cases = [
  // ---------- /api/album/subscribe ----------
  {
    name: 'album-sub: 未登录 → 401，零出网',
    cookie: '',
    login: { loggedIn: false },
    method: 'POST',
    body: {},
    query: '/api/album/subscribe',
    script: {},
  },
  {
    name: 'album-sub: 已登录但 userId 是 0 → 401',
    cookie: COOKIE,
    login: { loggedIn: true, userId: 0 },
    method: 'POST',
    body: { id: 1 },
    query: '/api/album/subscribe',
    script: {},
  },
  {
    name: 'album-sub: 缺 id → 400，零出网',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: {},
    query: '/api/album/subscribe',
    script: {},
  },
  {
    name: 'album-sub: 正常收藏（body.id）→ /api/album/sub',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 1001 },
    query: '/api/album/subscribe',
    script: { [ALBUM_SUB]: okBody({}) },
  },
  {
    name: 'album-sub: subscribed=false → /api/album/unsub',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 1002, subscribed: false },
    query: '/api/album/subscribe',
    script: { [ALBUM_UNSUB]: okBody({}) },
  },
  {
    // `String(0)` 是 '0'，不等于 'false' —— 数字 0 算**订阅**。
    name: 'album-sub: subscribed=0（数字）仍是订阅',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 1003, subscribed: 0 },
    query: '/api/album/subscribe',
    script: { [ALBUM_SUB]: okBody({}) },
  },
  {
    name: 'album-sub: subscribed="false"（字符串）→ 取消',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 1004, subscribed: 'false' },
    query: '/api/album/subscribe',
    script: { [ALBUM_UNSUB]: okBody({}) },
  },
  {
    name: 'album-sub: body.albumId 兜底',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { albumId: 1005 },
    query: '/api/album/subscribe',
    script: { [ALBUM_SUB]: okBody({}) },
  },
  {
    name: 'album-sub: GET 从 query 取 id 与 subscribed',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: { id: 999 },
    query: '/api/album/subscribe?id=1006&subscribed=false',
    script: { [ALBUM_UNSUB]: okBody({}) },
  },
  {
    // `body.id || body.albumId` —— 0 是 falsy，落到 albumId。
    name: 'album-sub: body.id=0（falsy）→ 落 albumId',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 0, albumId: 1007 },
    query: '/api/album/subscribe',
    script: { [ALBUM_SUB]: okBody({}) },
  },
  {
    // 502 在白名单里 → resolve，但 code !== 200 → success:false，路由仍 200。
    name: 'album-sub: 上游回 code 502（白名单）→ 200 但 success:false',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 1008 },
    query: '/api/album/subscribe',
    script: { [ALBUM_SUB]: { body: { code: 502, message: '内部错误' } } },
  },
  {
    // 250 不在白名单 → reject → err.message 是 undefined → error 键消失。
    name: 'album-sub: 上游 code 250（非白名单）→ 500 且无 error 键',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 1009 },
    query: '/api/album/subscribe',
    script: { [ALBUM_SUB]: { body: { code: 250, message: 'nope' } } },
  },
  {
    name: 'album-sub: 传输失败 → 500 且无 error 键',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 1010 },
    query: '/api/album/subscribe',
    script: { [ALBUM_SUB]: transportFailure('boom') },
  },

  // ---------- /api/album/subscribe/check ----------
  {
    name: 'album-check: 未登录 → 401，零出网',
    cookie: '',
    login: { loggedIn: false },
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=1,2',
    script: {},
  },
  {
    name: 'album-check: 空 ids → 200 空表，零出网',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=',
    script: {},
  },
  {
    name: 'album-check: 只有逗号与空白 → 200 空表，零出网',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=,,%20,',
    script: {},
  },
  {
    name: 'album-check: 首屏就全命中（rows < 50）→ 只出一网',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=3,7',
    script: {
      [ALBUM_SUBLIST]: { body: { code: 200, data: [{ id: 1 }, { id: 3 }, { id: 7 }] } },
    },
  },
  {
    name: 'album-check: 命中一部分 → 没命中的落 false',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=3,99',
    script: {
      [ALBUM_SUBLIST]: { body: { code: 200, data: [{ id: 3 }, { id: 4 }] } },
    },
  },
  {
    name: 'album-check: ids 带空格 → trim 后再比',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=%205%20,%207%20',
    script: {
      [ALBUM_SUBLIST]: { body: { code: 200, data: [{ id: 5 }, { id: 7 }] } },
    },
  },
  {
    // hasMore=true 且 rows 满 50 → 第二页，offset += 50。
    name: 'album-check: 满 50 且 hasMore → 翻第二页',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=60',
    script: {
      [ALBUM_SUBLIST]: {
        plan: [
          { body: { code: 200, hasMore: true, data: rows(50, 1) } },
          { body: { code: 200, hasMore: false, data: rows(10, 51) } },
        ],
      },
    },
  },
  {
    // rows 只有 3 条但 hasMore=true：`rows.length < 50` 也会 break。
    name: 'album-check: hasMore 真但 rows 不满 50 → 不翻页',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=9',
    script: {
      [ALBUM_SUBLIST]: { body: { code: 200, hasMore: true, data: [{ id: 1 }, { id: 2 }, { id: 3 }] } },
    },
  },
  {
    // 8 页上限：每页都是满 50 + hasMore，目标永远找不到。
    name: 'album-check: 翻满 8 页就停',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=9999',
    script: {
      [ALBUM_SUBLIST]: {
        plan: Array.from({ length: 8 }, () => ({
          body: { code: 200, hasMore: true, data: rows(50, 1) },
        })),
      },
    },
  },
  {
    name: 'album-check: data 不是数组但 albums 是 → 取 albums',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=42',
    script: {
      [ALBUM_SUBLIST]: { body: { code: 200, data: null, albums: [{ id: 42 }] } },
    },
  },
  {
    // `rows` 不是数组 → `rows.forEach` 抛 TypeError → catch → 500。
    name: 'album-check: albums 是对象 → forEach 抛 → 500',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=42',
    script: {
      [ALBUM_SUBLIST]: { body: { code: 200, albums: { id: 42 } } },
    },
  },
  {
    name: 'album-check: 上游传输失败 → 500',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?ids=1',
    script: { [ALBUM_SUBLIST]: transportFailure('boom') },
  },
  {
    // ?id= 是 ids 之外的第二个键。
    name: 'album-check: 只给 ?id= 也认',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/album/subscribe/check?id=11',
    script: {
      [ALBUM_SUBLIST]: { body: { code: 200, data: [{ id: 11 }] } },
    },
  },

  // ---------- /api/playlist/subscribe ----------
  {
    name: 'playlist-sub: 未登录 → 401，零出网',
    cookie: '',
    login: { loggedIn: false },
    method: 'POST',
    body: {},
    query: '/api/playlist/subscribe',
    script: {},
  },
  {
    name: 'playlist-sub: 缺 id → 400，零出网',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: {},
    query: '/api/playlist/subscribe',
    script: {},
  },
  {
    // eapi + checkToken 常量 + X-antiCheatToken（checkToken 开关为 true）
    name: 'playlist-sub: 订阅 → eapi 且带 checkToken 与 antiCheat',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 2001 },
    query: '/api/playlist/subscribe',
    script: { [PLAYLIST_SUBSCRIBE]: okBody({}) },
  },
  {
    // 取消那条 data 里**没有** checkToken，但 query.checkToken 照样被强制 true。
    name: 'playlist-sub: 取消 → 无 checkToken 字段但仍带 antiCheat',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 2002, subscribed: false },
    query: '/api/playlist/subscribe',
    script: { [PLAYLIST_UNSUBSCRIBE]: okBody({}) },
  },
  {
    name: 'playlist-sub: body.playlistId 兜底',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { playlistId: 2003 },
    query: '/api/playlist/subscribe',
    script: { [PLAYLIST_SUBSCRIBE]: okBody({}) },
  },
  {
    name: 'playlist-sub: GET 从 query 取值',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: { id: 9 },
    query: '/api/playlist/subscribe?id=2004&subscribed=false',
    script: { [PLAYLIST_UNSUBSCRIBE]: okBody({}) },
  },
  {
    name: 'playlist-sub: 上游 code 502 → 200 但 success:false',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 2005 },
    query: '/api/playlist/subscribe',
    script: { [PLAYLIST_SUBSCRIBE]: { body: { code: 502, message: '内部错误' } } },
  },
  {
    name: 'playlist-sub: 上游传输失败 → 500',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 2006 },
    query: '/api/playlist/subscribe',
    script: { [PLAYLIST_SUBSCRIBE]: transportFailure('boom') },
  },

  // ---------- /api/song/comments/like ----------
  {
    name: 'comment-like: 未登录 → 401，零出网',
    cookie: '',
    login: { loggedIn: false },
    method: 'POST',
    body: {},
    query: '/api/song/comments/like',
    script: {},
  },
  {
    name: 'comment-like: 缺 id → 400',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { commentId: '11' },
    query: '/api/song/comments/like',
    script: {},
  },
  {
    name: 'comment-like: 缺 commentId → 400',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: '22' },
    query: '/api/song/comments/like',
    script: {},
  },
  {
    // query 只认 commentId：`?cid=` 取不到 → 400。
    name: 'comment-like: query 的 ?cid= 不算数 → 400',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/song/comments/like?id=22&cid=33',
    script: {},
  },
  {
    name: 'comment-like: 正常点赞 → threadId 是 R_SO_4_ + id',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: '22', commentId: '33' },
    query: '/api/song/comments/like',
    script: { [COMMENT_LIKE]: okBody({}) },
  },
  {
    name: 'comment-like: body.cid 兜底',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: 22, cid: 33 },
    query: '/api/song/comments/like',
    script: { [COMMENT_LIKE]: okBody({}) },
  },
  {
    name: 'comment-like: liked=false → /unlike',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: '22', commentId: '33', liked: false },
    query: '/api/song/comments/like',
    script: { [COMMENT_UNLIKE]: okBody({}) },
  },
  {
    name: 'comment-like: GET 全从 query 取',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/song/comments/like?id=22&commentId=33&liked=false',
    script: { [COMMENT_UNLIKE]: okBody({}) },
  },
  {
    name: 'comment-like: 上游 500 → reject → 500',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: '22', commentId: '33' },
    query: '/api/song/comments/like',
    script: { [COMMENT_LIKE]: { body: { code: 500, message: '内部错误' } } },
  },
  {
    name: 'comment-like: 传输失败 → 500',
    cookie: COOKIE,
    login: LOGIN,
    method: 'POST',
    body: { id: '22', commentId: '33' },
    query: '/api/song/comments/like',
    script: { [COMMENT_LIKE]: transportFailure('boom') },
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
