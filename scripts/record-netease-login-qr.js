#!/usr/bin/env node
/**
 * 录制 `/api/login/cookie` 与 `/api/login/qr/{key,create,check}` 四条路由，产出回放 fixture。
 *
 * ## 与上一个录制器的关键差别
 *
 * `record-netease-login.js` 是**手抄**了 `fetchNeteaseLoginInfo`（它夹着
 * `promiseWithTimeout`、没有可切的边界），抄错一次就埋了个真 bug（`hasCookie` 那条）。
 * 这次不再抄：`getLoginInfo` / `fetchNeteaseLoginInfo` / `enrichNeteaseLoginInfo`
 * 全按函数名切片，只有上游模块是桩。所以这一份 fixture 钉的是**整条真链路**。
 *
 * 路由体也是从 `server.js` 里按 `if (pn === '…') {` 到 `    return;\n  }` 原样切出来的 ——
 * 手抄路由控制流等于重写一遍，切片才能保证「改了 server.js 就重录」。
 *
 * 用法：
 *   node scripts/record-netease-login-qr.js --write
 *   node scripts/record-netease-login-qr.js --check
 */

const fs = require('fs');
const path = require('path');
const { extractSourceFunction } = require('./lib/extract-source-function');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'netease-login-qr-cases.jsonl',
);

/** 冻结时钟：`fetchNeteaseLoginInfo` / `getLoginInfo` / `activeNeteaseVipPackage` 都现取。 */
const NOW = Date.parse('2026-01-01T00:00:00Z');

const FUNCTIONS = [
  'getLoginInfo',
  'fetchNeteaseLoginInfo',
  'clearNeteaseLoginInfoCache',
  'enrichNeteaseLoginInfo',
  'fetchNeteaseVipInfo',
  'normalizeLoginInfo',
  'normalizeNeteaseVip',
  'activeNeteaseVipPackage',
  'firstPositiveNumberFrom',
  'collectStringValues',
  'collectVipStringValues',
  'firstPopulatedObject',
  'normalizeApiCode',
  'normalizeApiMessage',
  'isNeteaseAuthInvalidPayload',
  'readCookieFromResponse',
  'parseCookieString',
];

const ROUTES = [
  '/api/login/cookie',
  '/api/login/qr/key',
  '/api/login/qr/create',
  '/api/login/qr/check',
];

/**
 * 按锚点切出路由块原文。
 *
 * 收尾标记用 `\n    return;\n  }\n`（4 空格缩进）：这四条路由块里更深的 `return;`
 * 都是 8 空格，不会误伤。
 */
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
const __COOKIE = require(${JSON.stringify(path.join(REPO_ROOT, 'server', 'cookie-header.js'))});
const normalizeCookieHeader = __COOKIE.normalizeCookieHeader;
const rawCookieFallback = __COOKIE.rawCookieFallback;

// 二维码是本地算的（不出网），所以直接用真模块 —— 拼出来的 qrurl 才有保证。
const login_qr_create = require(${JSON.stringify(
  path.join(REPO_ROOT, 'node_modules', 'NeteaseCloudMusicApi', 'module', 'login_qr_create.js'),
)});

const __NOW = ${NOW};
Date.now = () => __NOW;

// ---- server.js 的模块级状态（切片出来的函数直接引用它们）----
let userCookie = '';
let neteaseLoginInfoCache = { cookie: '', at: 0, value: null, promise: null };
const NETEASE_LOGIN_INFO_CACHE_TTL_MS = 30 * 1000;
const neteaseVipInfoCache = new Map();

// timeout 包装在这份录制器里是恒等函数：不冻结时钟也不真的计时。
const promiseWithTimeout = (promise) => promise;

let __script = {};
let __queue = {};
let __log = [];
let __response = null;

function __reset(cfg) {
  userCookie = cfg.cookie || '';
  neteaseLoginInfoCache = { cookie: '', at: 0, value: null, promise: null };
  neteaseVipInfoCache.clear();
  __script = cfg.script || {};
  // 同一个上游可能被问两次（qr_check 的重试），所以脚本值可以是数组。
  __queue = {};
  for (const key of Object.keys(__script)) {
    const value = __script[key];
    __queue[key] = Array.isArray(value) ? value.slice() : [value];
  }
  __log = [];
  __response = null;
}

function __takeLog() { return __log.slice(); }
function __takeResponse() { return __response; }

function __next(kind) {
  const queue = __queue[kind];
  if (!queue || queue.length === 0) throw new Error('no script for ' + kind);
  return queue.shift();
}

// ---- 上游桩 ----
// 身份探测：带 cookie，日志里记下「这一趟用的是哪个 cookie」。
const login_status = async (query) => {
  __log.push({ kind: 'login_status', arg: String(query.cookie || '') });
  const entry = __next('login_status');
  if (entry.throw) throw new Error(entry.throw);
  return { status: 200, body: entry.body === undefined ? {} : entry.body, cookie: entry.cookie || [] };
};
const user_account = async (query) => {
  __log.push({ kind: 'user_account', arg: String(query.cookie || '') });
  const entry = __next('user_account');
  if (entry.throw) throw new Error(entry.throw);
  return { status: 200, body: entry.body === undefined ? {} : entry.body, cookie: entry.cookie || [] };
};

// VIP：日志记 uid。
const vip_info_v2 = async (query) => {
  __log.push({ kind: 'vip_info_v2', arg: String(query.uid === undefined ? '' : query.uid) });
  const entry = __next('vip_info_v2');
  if (entry.throw) throw new Error(entry.throw);
  return { status: 200, body: entry.body === undefined ? {} : entry.body, cookie: entry.cookie || [] };
};
const vip_info = async (query) => {
  __log.push({ kind: 'vip_info', arg: String(query.uid === undefined ? '' : query.uid) });
  const entry = __next('vip_info');
  if (entry.throw) throw new Error(entry.throw);
  return { status: 200, body: entry.body === undefined ? {} : entry.body, cookie: entry.cookie || [] };
};

// 扫码：模块层会把上游 body 包一层，这里照模块的实现包。
const login_qr_key = async () => {
  const entry = __next('qr_key');
  if (entry.throw) throw new Error(entry.throw);
  return {
    status: 200,
    body: { data: entry.body === undefined ? {} : entry.body, code: 200 },
    cookie: entry.cookie || [],
  };
};
const login_qr_check = async () => {
  const entry = __next('qr_check');
  // 🔴 真实模块的 catch 块引用 try 里的 let result —— 上游一失败抛的是
  // ReferenceError: result is not defined，不是「空 body」。这里照抄。
  if (entry.throw) throw new ReferenceError('result is not defined');
  const cookie = entry.cookie || [];
  return {
    status: 200,
    body: { ...(entry.body || {}), cookie: cookie.join(';') },
    cookie,
  };
};

// saveCookie：写 userCookie + 清缓存，并留下日志。
const saveCookie = (value) => {
  userCookie = normalizeCookieHeader(value) || rawCookieFallback(value);
  __log.push({ kind: 'save', arg: userCookie });
  clearNeteaseLoginInfoCache();
};

// ---- 路由块跑在一个壳里 ----
async function __route(pathAndQuery, rawBody) {
  const url = new URL('http://127.0.0.1' + pathAndQuery);
  const pn = url.pathname;
  const res = {};
  const req = {};
  const readRequestBody = async () => {
    if (!rawBody) return {};
    try {
      return JSON.parse(rawBody);
    } catch (e) {
      const params = new URLSearchParams(rawBody);
      const out = {};
      params.forEach((value, key) => { out[key] = value; });
      return out;
    }
  };
  const sendJSON = (target, data, status) => { __response = { status: status || 200, body: data }; };

${ROUTES.map((route) => extractRoute(fs.readFileSync(SOURCE, 'utf8'), route)).join('\n\n')}

  return null;
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-netease-login-qr-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { __reset, __takeLog, __takeResponse, __route, __NOW, normalizeLoginInfo, readCookieFromResponse, parseCookieString });\n`;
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

const qrKeyCases = [
  { name: 'key: 正常', script: { qr_key: { body: { unikey: 'abc' } } } },
  { name: 'key: 上游没有 unikey', script: { qr_key: { body: {} } } },
  { name: 'key: unikey 是 null', script: { qr_key: { body: { unikey: null } } } },
  { name: 'key: 上游 body 是字符串', script: { qr_key: { body: 'abc' } } },
  { name: 'key: 上游抛错', script: { qr_key: { throw: 'boom' } } },
];

const qrCreateCases = [
  { name: 'create: 正常 key', query: '?key=abc' },
  { name: 'create: 缺 key（拼成 null）', query: '' },
  { name: 'create: 空 key', query: '?key=' },
  { name: 'create: key 带特殊字符', query: '?key=a%20b%26c' },
];

const cookieCases = [
  {
    name: 'cookie: 正常保存 + 探测成功',
    body: { cookie: 'MUSIC_U=abc; __csrf=x' },
    script: { login_status: { body: { code: 200, data: { profile: { userId: 9, nickname: 'N' } } } } },
  },
  {
    name: 'cookie: 缺 MUSIC_U → 400',
    body: { cookie: '__csrf=x' },
    script: {},
  },
  {
    name: 'cookie: MUSIC_U 值为空 → 400',
    body: { cookie: 'MUSIC_U=' },
    script: {},
  },
  {
    name: 'cookie: 数组形状',
    body: { cookie: ['MUSIC_U=abc; Path=/', '__csrf=x'] },
    script: { login_status: { body: { code: 200, data: { profile: { userId: 10 } } } } },
  },
  {
    name: 'cookie: 对象形状',
    body: { cookie: { MUSIC_U: 'abc', __csrf: 'x' } },
    script: { login_status: { body: { code: 200, data: { profile: { userId: 11 } } } } },
  },
  {
    name: 'cookie: data 兜底',
    body: { data: 'MUSIC_U=fromdata' },
    script: { login_status: { body: { code: 200, data: { profile: { userId: 12 } } } } },
  },
  {
    name: 'cookie: text 兜底',
    body: { text: 'MUSIC_U=fromtext' },
    script: { login_status: { body: { code: 200, data: { profile: { userId: 13 } } } } },
  },
  {
    name: 'cookie: 带 Set-Cookie 属性（归一化要去掉）',
    body: { cookie: 'MUSIC_U=abc; Path=/; Domain=.music.163.com; HttpOnly' },
    script: { login_status: { body: { code: 200, data: { profile: { userId: 14 } } } } },
  },
  {
    name: 'cookie: 探测未登录 + 凭据失效 → 清 cookie',
    body: { cookie: 'MUSIC_U=abc' },
    script: {
      login_status: { body: { code: 200, data: {} } },
      user_account: { body: { code: 301, message: '未登录' } },
    },
  },
  {
    name: 'cookie: 两条探测都抛错 → 乐观登录（pendingProfile）',
    body: { cookie: 'MUSIC_U=abc' },
    script: {
      login_status: { throw: 'down' },
      user_account: { throw: 'down' },
    },
  },
  {
    name: 'cookie: 空 body → 400',
    body: {},
    script: {},
  },
  {
    name: 'cookie: 没有 body（rawBody 空） → 400',
    rawBody: '',
    script: {},
  },
  {
    name: 'cookie: 探测拿到资料 + VIP 补全',
    body: { cookie: 'MUSIC_U=abc' },
    script: {
      login_status: { body: { code: 200, data: { profile: { userId: 15 } } } },
      vip_info_v2: { body: { data: { redplus: { expireTime: 0, vipLevel: 1 } } } },
    },
  },
];

const qrCheckCases = [
  {
    name: 'check: 801 等待扫码',
    script: { qr_check: { body: { code: 801, message: '等待扫码' } } },
  },
  {
    name: 'check: 801 带昵称头像',
    script: {
      qr_check: { body: { code: 801, message: '等待扫码', nickname: 'n', avatarUrl: 'a' } },
    },
  },
  {
    name: 'check: 800 过期',
    script: { qr_check: { body: { code: 800, message: '二维码过期' } } },
  },
  {
    name: 'check: 没有 code',
    script: { qr_check: { body: { message: 'x' } } },
  },
  {
    name: 'check: code 是字符串 "803"',
    script: {
      qr_check: { body: { code: '803' }, cookie: ['MUSIC_U=qr'] },
      login_status: { body: { code: 200, data: { profile: { userId: 20, nickname: 'Q' } } } },
    },
  },
  {
    name: 'check: 803 + cookie + 资料齐 → 直接登录',
    script: {
      qr_check: { body: { code: 803, message: '授权成功' }, cookie: ['MUSIC_U=qr'] },
      login_status: { body: { code: 200, data: { profile: { userId: 21, nickname: 'Q' } } } },
    },
  },
  {
    name: 'check: 803 没有 cookie → 重试拿到',
    script: {
      qr_check: [
        { body: { code: 803, message: 'ok' }, cookie: [] },
        { body: { code: 803, message: 'ok' }, cookie: ['MUSIC_U=retry'] },
      ],
      login_status: { body: { code: 200, data: { profile: { userId: 22 } } } },
    },
  },
  {
    name: 'check: 803 重试也没有 cookie → 不保存，探测用旧 cookie',
    cookie: 'MUSIC_U=old',
    script: {
      qr_check: [
        { body: { code: 803 }, cookie: [] },
        { body: { code: 803 }, cookie: [] },
      ],
      login_status: { body: { code: 200, data: { profile: { userId: 23 } } } },
    },
  },
  {
    name: 'check: 803 + cookie + 探测未登录 → 用 body 资料',
    script: {
      qr_check: {
        body: { code: 803, profile: { userId: 24, nickname: 'P' } },
        cookie: ['MUSIC_U=qr'],
      },
      login_status: { body: { code: 200, data: {} } },
      user_account: { body: { code: 200, profile: { userId: 24, nickname: 'P' } } },
    },
  },
  {
    name: 'check: 803 + cookie + 探测未登录且无资料 → pendingProfile',
    script: {
      qr_check: { body: { code: 803 }, cookie: ['MUSIC_U=qr'] },
      login_status: { body: { code: 200, data: {} } },
      user_account: { body: { code: 200, profile: {} } },
    },
  },
  {
    name: 'check: 803 + cookie + 昵称头像在 body 顶层 → pendingProfile 用它',
    script: {
      qr_check: { body: { code: 803, nickname: 'Nick', avatarUrl: 'A' }, cookie: ['MUSIC_U=qr'] },
      login_status: { throw: 'down' },
      user_account: { throw: 'down' },
    },
  },
  {
    name: 'check: 803 但探测判出失效 → hasCookie 仍为 true',
    script: {
      qr_check: { body: { code: 803 }, cookie: ['MUSIC_U=qr'] },
      login_status: { body: { code: 200, data: {} } },
      user_account: { body: { code: 401, message: '未登录' } },
    },
  },
  {
    name: 'check: 上游抛错 → 500 result is not defined',
    script: { qr_check: { throw: 'boom' } },
  },
];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe();
  const cases = [];

  for (const item of qrKeyCases) {
    probe.__reset({ script: item.script });
    await probe.__route('/api/login/qr/key', undefined);
    const response = probe.__takeResponse();
    cases.push({
      kind: 'qr_key',
      name: item.name,
      script: item.script,
      result: { status: response.status, payload: response.body },
      log: probe.__takeLog(),
    });
  }

  for (const item of qrCreateCases) {
    probe.__reset({ script: {} });
    await probe.__route('/api/login/qr/create' + item.query, undefined);
    const response = probe.__takeResponse();
    const payload = response.body || {};
    // 路由里的原始写法是 `url.searchParams.get('key')`：缺键得到 null（模板串会拼成 "null"）。
    const key = item.query ? new URL('http://127.0.0.1' + item.query).searchParams.get('key') : null;
    cases.push({
      kind: 'qr_create',
      name: item.name,
      query: item.query,
      key,
      result: {
        status: response.status,
        url: payload.url,
        // 二维码图两边的编码器不同（JS 出 PNG、Rust 出 SVG），只钉「是个 data URL」。
        img_kind: typeof payload.img === 'string' && payload.img.startsWith('data:image/')
          ? 'data-url'
          : '',
      },
    });
  }

  for (const item of cookieCases) {
    probe.__reset({ script: item.script, cookie: item.cookie || '' });
    const raw = item.rawBody === undefined ? JSON.stringify(item.body) : item.rawBody;
    await probe.__route('/api/login/cookie', raw);
    const response = probe.__takeResponse();
    const log = probe.__takeLog();
    cases.push({
      kind: 'login_cookie',
      name: item.name,
      body: item.body === undefined ? null : item.body,
      rawBody: item.rawBody === undefined ? null : item.rawBody,
      cookie: item.cookie || '',
      script: item.script,
      result: { status: response.status, payload: response.body },
      log,
    });
  }

  for (const item of qrCheckCases) {
    probe.__reset({ script: item.script, cookie: item.cookie || '' });
    await probe.__route('/api/login/qr/check?key=abc', undefined);
    const response = probe.__takeResponse();
    cases.push({
      kind: 'qr_check',
      name: item.name,
      key: 'abc',
      cookie: item.cookie || '',
      script: item.script,
      result: { status: response.status, payload: response.body },
      log: probe.__takeLog(),
    });
  }

  cases.sort((left, right) => (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
  const text = cases.map((item) => JSON.stringify(item)).join('\n') + '\n';

  if (mode === 'write') {
    fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
    process.stdout.write(`写入 ${path.basename(FIXTURE_PATH)}：${cases.length} 条\n`);
    return;
  }
  const current = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
  if (current !== text) {
    process.stderr.write(
      `漂移：${path.basename(FIXTURE_PATH)} 与 JS 现状不一致（跑 --write 重录）\n`,
    );
    process.exit(1);
  }
  process.stdout.write(`一致 ${path.basename(FIXTURE_PATH)}：${cases.length} 条\n`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
