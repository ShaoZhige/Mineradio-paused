#!/usr/bin/env node
/**
 * 录制网易云**登出**（`/api/logout`）的编排，产出回放 fixture。
 *
 * 路由只有三句（`server.js:6767`）：
 *
 *     try { await logout({ cookie: userCookie }); } catch (e) {}
 *     saveCookie('');
 *     sendJSON(res, { ok: true });
 *
 * 看着简单，但有三处必须钉死：
 *
 * 1. **上游一定被调用，而且用的是「清之前」的 userCookie** —— `saveCookie('')` 在它后面。
 * 2. **上游失败一律吞掉**，应答恒为 `{ ok: true }`。
 * 3. **`module/logout.js` 是 `createOption(query)`（没传 crypto 实参）**，而
 *    `APP_CONF.encrypt = true`，所以这条走的是 **eapi**，不是 `login_status` 那组的 weapi。
 *    请求构造本身由 `netease-request-cases.jsonl` 覆盖（这里补一条 `/api/logout` 的），
 *    本录制器只钉「调了没有 / 带哪个 cookie / 清了几次」。
 *
 * 路由体按 `if (pn === '…') {` 到 `    return;\n  }\n` 从 `server.js` 原样切出来，
 * 不手抄；`saveCookie` 因为会碰 `safeStorage`（见 extract-source-function 的注释），
 * 在前言里按原文语义桩掉：归一化后写回 userCookie + 清登录态缓存。
 *
 * 用法：
 *   node scripts/record-netease-logout.js --write
 *   node scripts/record-netease-logout.js --check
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
  'netease-logout-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

/** 冻结时钟：`logout` 这条其实不用时间，但切片出来的函数里可能有 `Date.now()`，钉住更稳。 */
const NOW = Date.parse('2026-01-01T00:00:00Z');

const FUNCTIONS = ['clearNeteaseLoginInfoCache'];

const ROUTES = ['/api/logout'];

/**
 * 按锚点切出路由块原文。收尾标记是 4 空格缩进的 `return;` + 2 空格的收花括号。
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

const __NOW = ${NOW};
Date.now = () => __NOW;

// ---- server.js 的模块级状态（切片出来的函数直接引用它们）----
let userCookie = '';
let neteaseLoginInfoCache = { cookie: '', at: 0, value: null, promise: null };

let __script = {};
let __log = [];
let __response = null;

function __reset(cfg) {
  userCookie = cfg.cookie || '';
  neteaseLoginInfoCache = { cookie: '', at: 0, value: null, promise: null };
  __script = cfg.script || {};
  __log = [];
  __response = null;
}

function __takeLog() { return __log.slice(); }
function __takeResponse() { return __response; }

// 上游桩：记下「这一趟带的 cookie 是什么」。
const logout = async (query) => {
  const arg = String(query.cookie || '');
  __log.push({ kind: 'logout', arg });
  const entry = __script.logout;
  if (!entry) throw new Error('no script for logout');
  if (entry.throw) throw new Error(entry.throw);
  return { status: entry.status === undefined ? 200 : entry.status, body: entry.body === undefined ? {} : entry.body, cookie: [] };
};

// saveCookie：与 server.js 同语义（归一化后写回 + 清登录态缓存），外加留日志。
// 真正的 saveCookie 会走 safeStorage，这里绝不能 require 它。
const saveCookie = (c) => {
  userCookie = normalizeCookieHeader(c) || rawCookieFallback(c);
  __log.push({ kind: 'save', arg: userCookie });
  clearNeteaseLoginInfoCache();
};

// ---- 路由块跑在一个壳里 ----
async function __route(pathAndQuery) {
  const url = new URL('http://127.0.0.1' + pathAndQuery);
  const pn = url.pathname;
  const res = {};
  const req = {};
  const sendJSON = (target, data, status) => { __response = { status: status || 200, body: data }; };

${ROUTES.map((route) => extractRoute(fs.readFileSync(SOURCE, 'utf8'), route)).join('\n\n')}

  return null;
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-netease-logout-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { __reset, __takeLog, __takeResponse, __route, __NOW });\n`;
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
// case 构造
// ---------------------------------------------------------------------------

const cases = [
  {
    name: 'logout: 有 cookie + 上游成功',
    cookie: 'MUSIC_U=abc; __csrf=xyz',
    script: { logout: { body: { code: 200 } } },
  },
  {
    name: 'logout: 无 cookie + 上游成功',
    cookie: '',
    script: { logout: { body: { code: 200 } } },
  },
  {
    name: 'logout: 有 cookie + 上游抛错（吞掉）',
    cookie: 'MUSIC_U=abc',
    script: { logout: { throw: 'boom' } },
  },
  {
    name: 'logout: 无 cookie + 上游抛错（吞掉）',
    cookie: '',
    script: { logout: { throw: 'boom' } },
  },
  {
    name: 'logout: 上游 500',
    cookie: 'MUSIC_U=abc',
    script: { logout: { status: 500, body: { code: 500, message: 'err' } } },
  },
  {
    name: 'logout: 上游 ReferenceError（result is not defined 那一类）',
    cookie: 'MUSIC_U=abc',
    script: { logout: { throw: 'result is not defined' } },
  },
  {
    name: 'logout: cookie 含坏段（归一化不挡清空）',
    cookie: 'MUSIC_U=abc; broken=a=b; __csrf=xyz',
    script: { logout: { body: { code: 200 } } },
  },
  {
    name: 'logout: 上游 body 是字符串',
    cookie: 'MUSIC_U=abc',
    script: { logout: { body: 'PLAIN TEXT' } },
  },
];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe();
  const recorded = [];

  for (const item of cases) {
    probe.__reset({ cookie: item.cookie, script: item.script });
    await probe.__route('/api/logout');
    recorded.push({
      kind: 'logout',
      name: item.name,
      cookie: item.cookie,
      script: item.script,
      requests: probe.__takeLog(),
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
