#!/usr/bin/env node
/**
 * 录制 `/api/song/comments`（网易云歌曲评论的读写）：
 *
 *   GET  → comment_music  (weapi, /api/v1/resource/comments/R_SO_4_<id>)
 *   POST → comment        (weapi, /api/resource/comments/add | reply)
 *
 * 两条上游**直接 require 官方包的真模块**，只把 `request` 换成按脚本应答的桩 ——
 * 「`t` 怎么翻成 add/reply、`threadId` 怎么拼、`beforeTime` 从哪来」这些规则
 * 本身就写在模块里，手抄等于另写一份实现。
 *
 * 用法：
 *   node scripts/record-netease-song-comments.js --write
 *   node scripts/record-netease-song-comments.js --check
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
  'netease-song-comments-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');
const REQUEST_JS = path.join(
  REPO_ROOT,
  'node_modules',
  'NeteaseCloudMusicApi',
  'util',
  'request.js',
);

/** 冻结时钟：路由里 `timestamp: Date.now()` 会被传给上游（模块不读，但要一致）。 */
const NOW = Date.parse('2026-01-01T00:00:00Z');

const ROUTES = ['/api/song/comments'];

function extractRoute(source, routePath) {
  const marker = `if (pn === '${routePath}') {`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到路由块 ${routePath}`);
  const endMarker = '\n    return;\n  }\n';
  const end = source.indexOf(endMarker, start);
  if (end < 0) throw new Error(`路由块 ${routePath} 没有预期收尾`);
  return source.slice(start, end + endMarker.length).replace(/\r\n/g, '\n');
}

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

function __deepCopy(value) { return value === undefined ? undefined : JSON.parse(JSON.stringify(value)); }
function __callsFor(uri) { return __calls.filter((call) => call.uri === uri).length; }

function __request(uri, data, options) {
  __calls.push({
    uri,
    crypto: (options && options.crypto) || '',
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

// ---- 两条上游：官方模块原文 + 自己的 request ----
const __module = (name) => require(path.join(
  __REPO_ROOT__, 'node_modules', 'NeteaseCloudMusicApi', 'module', name + '.js',
));
const __comment = __module('comment');
const __commentMusic = __module('comment_music');

const comment = (query) => __comment(query, __request);
const comment_music = (query) => __commentMusic(query, __request);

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
  const temp = path.join(ZTEST, `.probe-netease-song-comments-${process.pid}.js`);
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

const MUSIC_URI = '/api/v1/resource/comments/R_SO_4_1001';
const ADD_URI = '/api/resource/comments/add';
const REPLY_URI = '/api/resource/comments/reply';

const transportFailure = (message) => ({
  throwAnswer: { status: 502, body: { code: 502, msg: message }, cookie: [] },
});

const comment = (id, content, extra) => ({
  commentId: id,
  content,
  likedCount: 3,
  time: 1767225600000,
  user: { userId: 42, nickname: 'Shao', avatarUrl: 'https://p1.music.126.net/a.jpg' },
  ...(extra || {}),
});

const cases = [
  // ---------------- GET ----------------
  {
    name: 'get: offset=0 且有 hotComments → 整份换成热评，hot:true',
    method: 'GET',
    cookie: '',
    login: { loggedIn: false },
    body: {},
    query: '/api/song/comments?id=1001',
    script: {
      [MUSIC_URI]: {
        body: {
          code: 200,
          total: 120,
          hotComments: [comment(1, '热评一'), comment(2, '热评二')],
          comments: [comment(3, '普通一')],
        },
      },
    },
  },
  {
    name: 'get: offset>0 → 不看热评，取 comments',
    method: 'GET',
    cookie: '',
    login: { loggedIn: false },
    body: {},
    query: '/api/song/comments?id=1001&offset=20',
    script: {
      [MUSIC_URI]: {
        body: {
          code: 200,
          total: 120,
          hotComments: [comment(1, '热评一')],
          comments: [comment(3, '普通一')],
        },
      },
    },
  },
  {
    name: 'get: 没登录也带空 cookie（上游照样回）',
    method: 'GET',
    cookie: '',
    login: { loggedIn: false },
    body: {},
    query: '/api/song/comments?id=1001&limit=6',
    script: {
      [MUSIC_URI]: { body: { code: 200, total: 1, comments: [comment(4, '唯一一条')] } },
    },
  },
  {
    name: 'get: 空内容评论被 filter 掉，但空表照样 200',
    method: 'GET',
    cookie: '',
    login: { loggedIn: false },
    body: {},
    query: '/api/song/comments?id=1001',
    script: {
      [MUSIC_URI]: {
        body: {
          code: 200,
          total: 2,
          comments: [comment(5, ''), comment(6, '留下这条')],
        },
      },
    },
  },
  {
    name: 'get: 没有 id → 400 Missing song id（零出网）',
    method: 'GET',
    cookie: '',
    login: { loggedIn: false },
    body: {},
    query: '/api/song/comments',
    script: {},
  },
  {
    name: 'get: 传输失败 → 500，error 键整个消失',
    method: 'GET',
    cookie: '',
    login: { loggedIn: false },
    body: {},
    query: '/api/song/comments?id=1001',
    script: { [MUSIC_URI]: transportFailure('boom') },
  },
  {
    name: 'get: 上游 code 250 → 500（request.js 不 resolve）',
    method: 'GET',
    cookie: '',
    login: { loggedIn: false },
    body: {},
    query: '/api/song/comments?id=1001',
    script: {
      [MUSIC_URI]: { body: { code: 250, message: '频繁操作' } },
    },
  },
  {
    name: 'get: limit=1 被抬到 6（下限是 6 不是 1）',
    method: 'GET',
    cookie: '',
    login: { loggedIn: false },
    body: {},
    query: '/api/song/comments?id=1001&limit=1&offset=-3',
    script: {
      [MUSIC_URI]: { body: { code: 200, total: 0, comments: [] } },
    },
  },

  // ---------------- POST ----------------
  {
    name: 'post: 未登录 → 401，零出网',
    method: 'POST',
    cookie: '',
    login: { loggedIn: false },
    body: { id: '1001', content: '好听' },
    query: '/api/song/comments',
    script: {},
  },
  {
    name: 'post: 发评论（add，只带 content）',
    method: 'POST',
    cookie: COOKIE,
    login: LOGIN,
    body: { id: '1001', content: '  好听  ' },
    query: '/api/song/comments',
    script: {
      [ADD_URI]: { body: { code: 200, comment: { commentId: 9 } } },
    },
  },
  {
    name: 'post: 回复（reply，带 commentId）',
    method: 'POST',
    cookie: COOKIE,
    login: LOGIN,
    body: { id: '1001', content: '同感', replyTo: '777' },
    query: '/api/song/comments',
    script: {
      [REPLY_URI]: { body: { code: 200, comment: { commentId: 10 } } },
    },
  },
  {
    name: 'post: body 没 id 时回落到 query 的 id',
    method: 'POST',
    cookie: COOKIE,
    login: LOGIN,
    body: { content: '从 query 拿 id' },
    query: '/api/song/comments?id=1001',
    script: {
      [ADD_URI]: { body: { code: 200 } },
    },
  },
  {
    name: 'post: 缺内容 → 400（零出网）',
    method: 'POST',
    cookie: COOKIE,
    login: LOGIN,
    body: { id: '1001', content: '   ' },
    query: '/api/song/comments',
    script: {},
  },
  {
    name: 'post: 上游 code 250 → created:false 但仍是 200',
    method: 'POST',
    cookie: COOKIE,
    login: LOGIN,
    body: { id: '1001', content: '被限流' },
    query: '/api/song/comments',
    script: {
      [ADD_URI]: { body: { code: 250, message: '频繁操作' } },
    },
  },
  {
    name: 'post: 传输失败 → 500，只剩 {comments: []}',
    method: 'POST',
    cookie: COOKIE,
    login: LOGIN,
    body: { id: '1001', content: '断网了' },
    query: '/api/song/comments',
    script: { [ADD_URI]: transportFailure('boom') },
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
      method: item.method,
      cookie: item.cookie,
      login: item.login,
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
