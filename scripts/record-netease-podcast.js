#!/usr/bin/env node
/**
 * 录制播客三条路由：`/api/podcast/search`、`/api/podcast/my`、`/api/podcast/my/items`。
 *
 * 六条上游**直接 require 官方包的真模块**（`dj_sublist` / `user_audio` / `dj_paygift` /
 * `sati_resource_sub_list` / `record_recent_voice` / `cloudsearch`），只把 `request`
 * 换成按脚本应答的桩 —— 因为「哪个字段被砍掉、crypto 是 eapi 还是 weapi」这类规则
 * 本身就写在模块里。
 *
 * `fetchMyPodcastItems` 与五个映射函数从 `server.js` 原**文**切片（不是 require ——
 * server.js 顶层会碰 safeStorage，见 `scripts/lib/extract-source-function.js`）。
 *
 * 用法：
 *   node scripts/record-netease-podcast.js --write
 *   node scripts/record-netease-podcast.js --check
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
  'netease-podcast-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');
const REQUEST_JS = path.join(
  REPO_ROOT,
  'node_modules',
  'NeteaseCloudMusicApi',
  'util',
  'request.js',
);

const NOW = Date.parse('2026-01-01T00:00:00Z');

const ROUTES = ['/api/podcast/search', '/api/podcast/my', '/api/podcast/my/items'];

/** 从 server.js 原文切出来的纯函数（顺序无关，靠 hoisting 互相引用）。 */
const HELPERS = [
  'fetchMyPodcastItems',
  'firstArrayFrom',
  'mapPodcastRadio',
  'mapPodcastCollectionRadio',
  'mapPodcastVoice',
  'podcastCollectionMeta',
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

const __module = (name) => require(path.join(
  __REPO_ROOT__, 'node_modules', 'NeteaseCloudMusicApi', 'module', name + '.js',
));
const __cloudsearch = __module('cloudsearch');
const __djSublist = __module('dj_sublist');
const __userAudio = __module('user_audio');
const __djPaygift = __module('dj_paygift');
const __satiSubList = __module('sati_resource_sub_list');
const __recordRecentVoice = __module('record_recent_voice');

const cloudsearch = (query) => __cloudsearch(query, __request);
const dj_sublist = (query) => __djSublist(query, __request);
const user_audio = (query) => __userAudio(query, __request);
const dj_paygift = (query) => __djPaygift(query, __request);
const sati_resource_sub_list = (query) => __satiSubList(query, __request);
const record_recent_voice = (query) => __recordRecentVoice(query, __request);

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
  const helpers = HELPERS.map((name) =>
    extractSourceFunction(source, name).replace(/\r\n/g, '\n'),
  ).join('\n\n');
  const temp = path.join(ZTEST, `.probe-netease-podcast-${process.pid}.js`);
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

const CLOUDSEARCH = '/api/cloudsearch/pc';
const DJ_SUBLIST = '/api/djradio/get/subed';
const USER_AUDIO = '/api/djradio/get/byuser';
const DJ_PAYGIFT = '/api/djradio/home/paygift/list';
const SATI = '/api/voice/sati/resource/sub/list';
const RECENT = '/api/play-record/voice/list';

const okBody = (extra) => ({ body: { code: 200, ...extra } });
const transportFailure = (message) => ({
  throwAnswer: { status: 502, body: { code: 502, msg: message }, cookie: [] },
});

const radio = (id, name) => ({ id, name, picUrl: 'cover' + id, dj: { nickname: 'DJ' + id } });

const cases = [
  // ---------- /api/podcast/search ----------
  {
    name: 'search: 空关键词 → 200 空表，零出网',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search',
    script: {},
  },
  {
    name: 'search: 只有空白也当空',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=%20%20',
    script: {},
  },
  {
    name: 'search: 正常 → cloudsearch eapi type 1009 limit 18',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=%E7%A7%91%E6%99%AE',
    script: {
      [CLOUDSEARCH]: okBody({
        result: { djRadios: [radio(1, 'A'), radio(2, 'B')], djRadiosCount: 99 },
      }),
    },
  },
  {
    name: 'search: limit 超上界（100）→ 30',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=x&limit=100',
    script: { [CLOUDSEARCH]: okBody({ result: { djRadios: [] } }) },
  },
  {
    name: 'search: limit 低于下界（1）→ 6',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=x&limit=1',
    script: { [CLOUDSEARCH]: okBody({ result: { djRadios: [] } }) },
  },
  {
    name: 'search: limit 非法（abc）→ 18',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=x&limit=abc',
    script: { [CLOUDSEARCH]: okBody({ result: { djRadios: [] } }) },
  },
  {
    // `parseInt('12abc')` 是 12（前缀解析），不是 NaN。
    name: 'search: limit=12abc → 12',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=x&limit=12abc',
    script: { [CLOUDSEARCH]: okBody({ result: { djRadios: [] } }) },
  },
  {
    name: 'search: djradios 小写兜底',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=x',
    script: { [CLOUDSEARCH]: okBody({ result: { djradios: [radio(3, 'C')] } }) },
  },
  {
    name: 'search: radios 再兜底',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=x',
    script: { [CLOUDSEARCH]: okBody({ result: { radios: [radio(4, 'D')] } }) },
  },
  {
    // 没有 result → podcasts 空，total 落 podcasts.length = 0
    name: 'search: 无 result → 空表 total 0',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=x',
    script: { [CLOUDSEARCH]: okBody({}) },
  },
  {
    name: 'search: 上游 reject → 500 空表',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=x',
    script: { [CLOUDSEARCH]: { body: { code: 500, message: 'nope' } } },
  },
  {
    name: 'search: 传输失败 → 500 空表',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/search?keywords=x',
    script: { [CLOUDSEARCH]: transportFailure('boom') },
  },

  // ---------- /api/podcast/my ----------
  {
    name: 'my: 未登录 → 200 三条空集合，零出网',
    cookie: '',
    login: { loggedIn: false },
    method: 'GET',
    body: {},
    query: '/api/podcast/my',
    script: {},
  },
  {
    name: 'my: userId 是 0 → 同样 200 三条空集合',
    cookie: COOKIE,
    login: { loggedIn: true, userId: 0 },
    method: 'GET',
    body: {},
    query: '/api/podcast/my',
    script: {},
  },
  {
    name: 'my: 登录后三条都成功',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my',
    script: {
      [DJ_SUBLIST]: okBody({ djRadios: [radio(11, '收藏A')] }),
      [USER_AUDIO]: okBody({ data: [radio(12, '创建B')] }),
      [SATI]: okBody({ data: [{ id: 21, name: '声音C', radio: { name: '电台C' } }] }),
    },
  },
  {
    name: 'my: collect 上游挂了 → 只有那一条空，其余照旧',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my',
    script: {
      [DJ_SUBLIST]: { body: { code: 500, message: 'nope' } },
      [USER_AUDIO]: okBody({ data: [radio(12, '创建B')] }),
      [SATI]: okBody({ data: [{ id: 21, name: '声音C' }] }),
    },
  },
  {
    name: 'my: sati 空 → liked 走 recent 兜底',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my',
    script: {
      [DJ_SUBLIST]: okBody({ djRadios: [] }),
      [USER_AUDIO]: okBody({ data: [] }),
      [SATI]: okBody({ data: [] }),
      [RECENT]: okBody({ data: [{ id: 31, name: '最近D' }] }),
    },
  },

  // ---------- /api/podcast/my/items ----------
  {
    name: 'items: 未登录 → 200 {loggedIn:false, items:[]}，零出网',
    cookie: '',
    login: { loggedIn: false },
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items',
    script: {},
  },
  {
    name: 'items: key 缺省 → collect',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items',
    script: { [DJ_SUBLIST]: okBody({ djRadios: [radio(11, 'A')] }) },
  },
  {
    name: 'items: key=created → user_audio',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items?key=created',
    script: { [USER_AUDIO]: okBody({ data: [radio(12, 'B')] }) },
  },
  {
    name: 'items: key=paid → dj_paygift',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items?key=paid',
    script: { [DJ_PAYGIFT]: okBody({ data: [radio(13, 'C')] }) },
  },
  {
    name: 'items: key=liked → sati',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items?key=liked',
    script: {
      [SATI]: okBody({ data: [{ id: 21, name: '声音' }] }),
    },
  },
  {
    name: 'items: key=liked 且 sati 空 → recent 兜底',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items?key=liked',
    script: {
      [SATI]: okBody({ data: [] }),
      [RECENT]: okBody({ list: [{ id: 31, name: '最近' }] }),
    },
  },
  {
    name: 'items: 未知 key → 空列表 + itemType radio',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items?key=whatever',
    script: {},
  },
  {
    name: 'items: limit 超上界（100）→ 出网 limit 60',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items?limit=100&offset=20',
    script: { [DJ_SUBLIST]: okBody({ djRadios: [] }) },
  },
  {
    name: 'items: limit 太小（2）→ 出网 limit 8',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items?limit=2',
    script: { [DJ_SUBLIST]: okBody({ djRadios: [] }) },
  },
  {
    name: 'items: 上游 reject → 500',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items?key=created',
    script: { [USER_AUDIO]: { body: { code: 500, message: 'nope' } } },
  },
  {
    name: 'items: 传输失败 → 500',
    cookie: COOKIE,
    login: LOGIN,
    method: 'GET',
    body: {},
    query: '/api/podcast/my/items?key=paid',
    script: { [DJ_PAYGIFT]: transportFailure('boom') },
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
