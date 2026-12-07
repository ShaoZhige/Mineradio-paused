#!/usr/bin/env node
/**
 * 录制 `/api/qq/login/cookie` 与 `/api/qq/login/status` 的应答，产出回放 fixture。
 *
 * 两段都从 `server.js` **原文切**，只把三个出口换成桩：
 *
 * - `requestText`（资料那一趟）→ 按用例返回 JSON 文本或抛错；
 * - `fetchQQVipStatus`（三条 musicu 探头）→ 按用例返回 vip 对象、null 或抛错；
 * - `readRequestBody` / `saveQQCookie` / `refreshQQConfiguredCookieStore` → 路由层桩。
 *
 * 会员层的纯逻辑直接 `require('../server/qq-vip-api.js')` —— 那是真实现，
 * 不是复述（`normalizeQQVipPayload` / `qqVipEntitlementRights`）。
 *
 * 用法：
 *   node scripts/record-qq-login-cookie.js --write
 *   node scripts/record-qq-login-cookie.js --check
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
  'qq-login-cookie-cases.jsonl',
);
const SERVER = path.join(REPO_ROOT, 'server', 'server.js');
const VIP_API = path.join(REPO_ROOT, 'server', 'qq-vip-api.js');

const FROZEN_NOW = 1767225600000; // 2026-01-01T00:00:00Z，只用来说明"时间被冻住"

const COOKIE_ROUTE = '/api/qq/login/cookie';
const STATUS_ROUTE = '/api/qq/login/status';

/** 按锚点切出路由块原文：4 空格 `return;` + 2 空格收花括号是这一段的固定收尾。 */
function extractRoute(source, routePath) {
  const marker = `if (pn === '${routePath}') {`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到路由块 ${routePath}`);
  const endMarker = '\n    return;\n  }\n';
  const end = source.indexOf(endMarker, start);
  if (end < 0) throw new Error(`路由块 ${routePath} 没有预期收尾`);
  return source.slice(start, end + endMarker.length);
}

const serverSource = fs.readFileSync(SERVER, 'utf8');
const cookieRoute = extractRoute(serverSource, COOKIE_ROUTE);
const statusRoute = extractRoute(serverSource, STATUS_ROUTE);

/** 只切一次的函数（按名字），重复的会在这里显式报错。 */
function pick(names) {
  return names.map((name) => extractSourceFunction(serverSource, name)).join('\n\n');
}

const PREAMBLE = `
// ---- 被冻住的"现在" ----
const FROZEN_NOW = ${FROZEN_NOW};
Date.now = () => FROZEN_NOW;

// ---- 会员层：真实现 ----
const qqVipApi = require(${JSON.stringify(VIP_API)});
const normalizeQQVipPayload = qqVipApi.normalizeQQVipPayload;
const qqVipEntitlementRights = qqVipApi.qqVipEntitlementRights;

// ---- 模块级变量（server.js 里都是 let/const）----
let qqCookie = '';
const QQ_HEADERS = { Referer: 'https://y.qq.com/', 'User-Agent': 'test-ua' };

let __script = {};
let __log = [];
let __response = null;

function __reset(cfg) {
  __script = cfg.script || {};
  __log = [];
  __response = null;
  qqCookie = cfg.savedCookie || '';
}

function __takeLog() { return __log.slice(); }
function __takeResponse() { return __response; }

// ---- 网络桩：资料那一趟 ----
async function requestText(targetUrl, opts) {
  __log.push({ kind: 'requestText', url: String(targetUrl), cookie: (opts && opts.headers && opts.headers.Cookie) || '' });
  const script = __script.profile || {};
  if (script.throw) throw new Error(script.throw);
  return typeof script.text === 'string' ? script.text : JSON.stringify(script.body);
}

// ---- VIP 桩：三条 musicu 探头 ----
async function fetchQQVipStatus(cookieObj, opts) {
  __log.push({ kind: 'fetchQQVipStatus', force: !!(opts && opts.force) });
  const script = __script.vip || {};
  if (script.throw) throw new Error(script.throw);
  return script.value === undefined ? null : script.value;
}

// ---- 路由层桩 ----
async function readRequestBody(req) {
  return __script.body === undefined ? {} : __script.body;
}

function saveQQCookie(c) {
  __log.push({ kind: 'saveQQCookie', value: String(c || '') });
  qqCookie = String(c || '');
  return qqCookie;
}

function refreshQQConfiguredCookieStore() {
  return qqCookie;
}

const console = { warn: (...args) => __log.push({ kind: 'console.warn', args: args.map(String) }), error: (...args) => __log.push({ kind: 'console.error', args: args.map(String) }) };
`;

/** 路由块 + 两个入口（cookie / status） */
const RUNNERS = `
async function __cookieRoute(body) {
  __script = Object.assign({}, __script, { body });
  const url = new URL('http://127.0.0.1${COOKIE_ROUTE}');
  const pn = url.pathname;
  const req = {};
  const res = {};
  const sendJSON = (target, data, status) => { __response = { status: status || 200, body: data }; };

${cookieRoute}

  return null;
}

async function __statusRoute(pathAndQuery) {
  const url = new URL('http://127.0.0.1' + pathAndQuery);
  const pn = url.pathname;
  const res = {};
  const sendJSON = (target, data, status) => { __response = { status: status || 200, body: data }; };

${statusRoute}

  return null;
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const pieces = pick([
    'parseCookieString',
    'serializeCookieObject',
    'qqCookieObject',
    'normalizeQQUin',
    'qqCookieUin',
    'qqCookieMusicKey',
    'qqCookiePlaybackKey',
    'decodeQQCookieValue',
    'qqCookieNickname',
    'qqCookieAvatar',
    'normalizeQQCookieInput',
    'parseJSONText',
    'firstPopulatedObject',
    'normalizeQQProfile',
    'withQQVipSyncState',
    'mergeQQVipStatus',
    'getQQLoginInfo',
  ]);
  const temp = path.join(ZTEST, `.probe-qq-login-${process.pid}.js`);
  const tail =
    'Object.assign(module.exports, { __reset, __takeLog, __takeResponse, __cookieRoute, __statusRoute });\n';
  fs.writeFileSync(temp, `${PREAMBLE}\n\n${pieces}\n\n${RUNNERS}\n\n${tail}`, 'utf8');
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

const FULL_COOKIE = 'uin=123456789; qm_keyst=PLAYBACKKEY; qqmusic_key=MUSICKEY; ptnick_%E5%B0%8F%E7%BE%8A=%E5%B0%8F%E7%BE%8A';

const PROFILE = {
  data: {
    creator: { nick: '小羊', headpic: 'https://thirdqq.qlogo.cn/x.jpg' },
    vipInfo: { vipType: 1, vipLevel: 'vip' },
  },
};

const VIP_POSITIVE = {
  resolved: true,
  membershipKnown: true,
  isVip: true,
  isSvip: false,
  vipType: 1,
  svipType: 0,
  vipLevel: 'vip',
  vipLabel: 'VIP',
  vipSource: 'qq-vip-query-v2-list',
  expiresAt: FROZEN_NOW + 86400000,
};

const cookieCases = [
  { name: '正常登录 + VIP 正例', body: { cookie: FULL_COOKIE }, script: { profile: { body: PROFILE }, vip: { value: VIP_POSITIVE } } },
  { name: '空请求体', body: {}, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: '只有空白字符', body: { cookie: '   ' }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: '只有 uin、没有播放票据', body: { cookie: 'uin=123456789' }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: '有 uin + qqmusic_key（网页会话，partial）', body: { cookie: 'uin=123456789; qqmusic_key=MUSICKEY' }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: '有 uin + wxskey（微信播放票据）', body: { cookie: 'uin=123456789; wxskey=WXKEY' }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: '微信登录（wxopenid + login_type=2 + wxuin）', body: { cookie: 'wxopenid=abc; login_type=2; wxuin=987654321; qm_keyst=K' }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: 'uin 带非数字字符与前导零', body: { cookie: 'uin=o000123456; qm_keyst=K' }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: 'body 用 data 字段（字符串）', body: { data: 'uin=123456789; qm_keyst=K' }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: 'body 用 data 字段（对象 → [object Object]）', body: { data: { uin: '123456789' } }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: 'body 用 text 字段', body: { text: 'uin=123456789; qm_keyst=K' }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: 'cookie 里 p_uin 兜底', body: { cookie: 'p_uin=123456789; p_skey=P' }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: 'profile 返回 code 1000（资料不可用）', body: { cookie: FULL_COOKIE }, script: { profile: { body: { code: 1000 } }, vip: { value: VIP_POSITIVE } } },
  { name: 'profile 返回 result 301（资料不可用）', body: { cookie: FULL_COOKIE }, script: { profile: { body: { result: 301 } }, vip: { value: null } } },
  { name: 'profile 的 code 是字符串 "1000"（严格相等，不算不可用）', body: { cookie: FULL_COOKIE }, script: { profile: { body: { code: '1000', data: { creator: { nick: '小羊' } } } }, vip: { value: null } } },
  { name: 'profile 请求抛错', body: { cookie: FULL_COOKIE }, script: { profile: { throw: 'HTTP 500' }, vip: { value: VIP_POSITIVE } } },
  { name: 'profile 是 JSONP 包裹', body: { cookie: FULL_COOKIE }, script: { profile: { text: 'callback(' + JSON.stringify(PROFILE) + ');' }, vip: { value: null } } },
  { name: 'profile 是坏 JSON', body: { cookie: FULL_COOKIE }, script: { profile: { text: 'not json' }, vip: { value: null } } },
  { name: 'VIP 探测抛错', body: { cookie: FULL_COOKIE }, script: { profile: { body: PROFILE }, vip: { throw: 'timeout' } } },
  { name: 'VIP 为 null（三条全失败）', body: { cookie: FULL_COOKIE }, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: 'profile 无昵称 → 走 cookie 的 ptnick', body: { cookie: FULL_COOKIE }, script: { profile: { body: {} }, vip: { value: null } } },
  { name: 'profile 与 cookie 都没昵称', body: { cookie: 'uin=123456789; qm_keyst=K' }, script: { profile: { body: {} }, vip: { value: null } } },
  { name: 'profile 的 vipInfo 为空、creator 有会员位', body: { cookie: FULL_COOKIE }, script: { profile: { body: { data: { creator: { nick: 'x', vipType: 2, vipLevel: 'svip' }, vipInfo: {} } } }, vip: { value: null } } },
  { name: 'VIP 负例 + profile 无会员位', body: { cookie: FULL_COOKIE }, script: { profile: { body: PROFILE }, vip: { value: { resolved: true, membershipKnown: true, isVip: false, isSvip: false, vipType: 0, svipType: 0, vipLevel: 'none', vipLabel: '无VIP', vipSource: 'qq-vip-query-v2-list' } } } },
];

const statusCases = [
  { name: '未存 cookie', savedCookie: '', path: STATUS_ROUTE, script: { profile: { body: PROFILE }, vip: { value: null } } },
  { name: '已存 cookie + VIP 正例', savedCookie: FULL_COOKIE, path: STATUS_ROUTE, script: { profile: { body: PROFILE }, vip: { value: VIP_POSITIVE } } },
  { name: 'forceVip=1', savedCookie: FULL_COOKIE, path: STATUS_ROUTE + '?forceVip=1', script: { profile: { body: PROFILE }, vip: { value: VIP_POSITIVE } } },
  { name: 'force=true', savedCookie: FULL_COOKIE, path: STATUS_ROUTE + '?force=true', script: { profile: { body: PROFILE }, vip: { value: VIP_POSITIVE } } },
  { name: 'forceVip 非真值（不收紧超时）', savedCookie: FULL_COOKIE, path: STATUS_ROUTE + '?forceVip=0', script: { profile: { body: PROFILE }, vip: { value: null } } },
];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe();
  const recorded = [];

  for (const item of cookieCases) {
    probe.__reset({ script: item.script, savedCookie: item.savedCookie || '' });
    await probe.__cookieRoute(item.body);
    const result = probe.__takeResponse();
    recorded.push({
      kind: 'qq_login_cookie',
      name: item.name,
      script: item.script,
      body: item.body,
      result,
      upstream: probe.__takeLog(),
      bodyText: JSON.stringify(result.body),
    });
  }

  for (const item of statusCases) {
    probe.__reset({ script: item.script, savedCookie: item.savedCookie || '' });
    await probe.__statusRoute(item.path);
    const result = probe.__takeResponse();
    recorded.push({
      kind: 'qq_login_status',
      name: item.name,
      script: item.script,
      savedCookie: item.savedCookie || '',
      path: item.path,
      result,
      upstream: probe.__takeLog(),
      bodyText: JSON.stringify(result.body),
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
