#!/usr/bin/env node
/**
 * 录制网易云**登录态**的编排，产出回放 fixture。
 *
 * 覆盖三块：
 * 1. 纯函数：`firstPositiveNumberFrom` / `collectStringValues` / `collectVipStringValues` /
 *    `activeNeteaseVipPackage` / `normalizeNeteaseVip` / `normalizeLoginInfo` /
 *    `isNeteaseAuthInvalidPayload` / `readCookieFromResponse`（后者的归一化走
 *    `server/cookie-header.js`，与 Rust 侧共用同一份语义）。
 * 2. **整条编排**：`login_status` → 失败降级 `user_account` → 补 VIP（`vip_info_v2` → `vip_info`），
 *    以及「凭据失效要不要清 cookie」的判定。
 * 3. `Date.now()` 在 `activeNeteaseVipPackage` 里被现取 —— 录制时钉在 `__NOW`，
 *    Rust 侧把同一个值做成参数。
 *
 * 不录的部分：30 秒结果缓存与 in-flight 合流（有状态）。缓存 TTL / 键是 cookie
 * 由 Rust 侧 `netease_login.rs` 的单测直接钉。
 *
 * 用法：
 *   node scripts/record-netease-login.js --write
 *   node scripts/record-netease-login.js --check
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
  'netease-login-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

/** 冻结时钟：`activeNeteaseVipPackage` 现取 `Date.now()`，不钉住的话 fixture 会天天漂。 */
const NOW = Date.parse('2026-01-01T00:00:00Z');

const FUNCTIONS = [
  'firstPositiveNumberFrom',
  'collectStringValues',
  'collectVipStringValues',
  'activeNeteaseVipPackage',
  'normalizeNeteaseVip',
  'normalizeLoginInfo',
  'isNeteaseAuthInvalidPayload',
  'readCookieFromResponse',
  'firstPopulatedObject',
  'normalizeApiCode',
  'normalizeApiMessage',
];

/**
 * Preamble：桩掉四条上游，并把 `fetchNeteaseLoginInfo` / `enrichNeteaseLoginInfo` /
 * `fetchNeteaseVipInfo` 的三段**照抄**成 `__fetchLoginInfo` / `__enrich` / `__fetchVipInfo`。
 *
 * 这三段在 server.js 里没有可切的具名边界可搬（它们互相调用、还夹着 `promiseWithTimeout`），
 * 所以只能抄。**抄错录制器会红**：下面每一处分支都有 case。
 */
const PREAMBLE = `
const __COOKIE_HEADER = require(${JSON.stringify(path.join(REPO_ROOT, 'server', 'cookie-header.js'))});
const normalizeCookieHeader = __COOKIE_HEADER.normalizeCookieHeader;

const __NOW = ${NOW};
Date.now = () => __NOW;

let __script = [];
let __log = [];

function __setEnv(cfg) {
  __script = cfg.script || {};
  __log = [];
}
function __takeLog() { return __log.slice(); }

function __stub(kind) {
  return async (query) => {
    __log.push({ kind, id: String(query.uid === undefined ? query.cookie || '' : query.uid) });
    const entry = __script[kind];
    if (!entry) throw new Error('no script for ' + kind);
    if (entry.throw) throw new Error(entry.throw);
    return {
      status: 200,
      body: entry.body === undefined ? {} : entry.body,
      cookie: entry.cookie === undefined ? [] : entry.cookie,
    };
  };
}

const login_status = __stub('login_status');
const user_account = __stub('user_account');
const vip_info_v2 = __stub('vip_info_v2');
const vip_info = __stub('vip_info');

// ---- 下面三段是 server.js 的照抄（fetchNeteaseLoginInfo / enrichNeteaseLoginInfo / fetchNeteaseVipInfo）----

async function __fetchLoginInfo(cookie) {
  // { loggedIn: false, hasCookie: !!userCookie, ... } —— 键恒在，值可能是 false：
  // 失效分支里原文先 saveCookie('')，构造应答时 !!userCookie 就是 false。
  // （这里在模板字符串里，注释中不许出现反引号）
  const __loggedOut = (hasCookie) => {
    const info = { loggedIn: false, hasCookie: !!hasCookie };
    info.vipType = 0;
    info.vipLevel = 'none';
    info.isVip = false;
    info.isSvip = false;
    info.vipLabel = '无VIP';
    return info;
  };
  if (!cookie) return { info: { loggedIn: false, vipType: 0, vipLevel: 'none', isVip: false, isSvip: false, vipLabel: '无VIP' }, clearCookie: false };

  try {
    const st = await login_status({ cookie, timestamp: __NOW });
    const body = st.body || {};
    const data = body.data || body;
    const profile = data.profile || body.profile;
    const account = data.account || body.account;
    const info = normalizeLoginInfo(profile, account, data);
    if (info.loggedIn) return { info: await __enrich(info, profile, account, data, cookie), clearCookie: false };
  } catch (e) { /* warn */ }

  try {
    const acc = await user_account({ cookie, timestamp: __NOW });
    const body = acc.body || {};
    const info = normalizeLoginInfo(body.profile, body.account, body);
    if (info.loggedIn) return { info: await __enrich(info, body.profile, body.account, body, cookie), clearCookie: false };
    const invalid = !!isNeteaseAuthInvalidPayload(acc);
    return { info: __loggedOut(!invalid), clearCookie: invalid };
  } catch (e) {
    return { info: __loggedOut(true), clearCookie: false };
  }
}

async function __enrich(info, profile, account, extra, cookie) {
  if (!info || !info.loggedIn || !info.userId) return info;
  let vipExtra = null;
  try { vipExtra = await __fetchVipInfo(String(info.userId), cookie); } catch (e) { /* warn */ }
  if (!vipExtra) return info;
  const vip = normalizeNeteaseVip(profile, account, { ...(extra || {}), vipExtra });
  return { ...info, ...vip };
}

async function __fetchVipInfo(uid, cookie) {
  if (!String(uid || '').trim() || !cookie) return null;
  let body = null;
  try {
    const r = await vip_info_v2({ uid, cookie, timestamp: __NOW });
    body = r && r.body ? r.body : r;
  } catch (e) {
    try {
      const r = await vip_info({ uid, cookie, timestamp: __NOW });
      body = r && r.body ? r.body : r;
    } catch (err) { /* warn */ }
  }
  return body;
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-netease-login-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { ${FUNCTIONS.join(
    ', ',
  )}, __fetchLoginInfo, __setEnv, __takeLog, __NOW });\n`;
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

const vipCases = [
  { name: 'vip: 全空', args: [{}, {}, {}] },
  { name: 'vip: account.vipType=11', args: [{}, { vipType: 11 }, {}] },
  { name: 'vip: profile.isSvip=true', args: [{ isSvip: true }, {}, {}] },
  { name: 'vip: svip 文字命中', args: [{ vipInfo: { label: '黑胶SVIP' } }, {}, {}] },
  {
    name: 'vip: 空 vipInfo 壳子不挡后面的真货',
    args: [{ vipInfo: {} }, { vipInfo: { vipType: 11 } }, {}],
  },
  {
    name: 'vip: redplus 未过期',
    args: [{}, {}, { vipExtra: { data: { redplus: { expireTime: NOW + 86400000, vipLevel: 1 } } } }],
  },
  {
    name: 'vip: redplus 已过期',
    args: [{}, {}, { vipExtra: { data: { redplus: { expireTime: NOW - 1, vipLevel: 1 } } } }],
  },
  {
    name: 'vip: musicPackage 生效',
    args: [{}, {}, { vipExtra: { musicPackage: { expireTime: 0, level: 2 } } }],
  },
  { name: 'vip: 数字型标志字符串 "1"', args: [{ isVip: '1' }, {}, {}] },
  { name: 'vip: vipExtra 无 data 时直接用自身', args: [{}, {}, { vipExtra: { vipLevel: 3 } }] },
  {
    name: 'vip: 深层 label/title 里的 svip 文字',
    args: [{ vipInfo: { extra: { package: { title: '超级会员' } } } }, {}, {}],
  },
  { name: 'vip: 只有黑胶会员文字（无 svip）', args: [{ vipInfo: { label: '黑胶会员' } }, {}, {}] },
  { name: 'vip: 非对象入参', args: [null, 'x', 5] },
];

const loginInfoCases = [
  { name: 'info: 空资料', args: [{}, {}, {}] },
  { name: 'info: profile.userId', args: [{ userId: 42, nickname: 'n', avatarUrl: 'a' }, {}, {}] },
  { name: 'info: userId 只在 account', args: [{}, { userId: 7 }, {}] },
  // 名字照实写：`||` 链把 0 当假值跳过，userId 会落成 ''，所以结果**不是**已登录。
  // Rust 侧同一条死分支（`userId === 0`）在 netease_login.rs 里有注释，别改回去。
  { name: 'info: userId=0 被 || 链吃成空串 → 未登录', args: [{ userId: 0 }, {}, {}] },
  { name: 'info: 昵称回退 userName', args: [{ userId: 1, userName: 'u' }, {}, {}] },
  { name: 'info: 昵称头像全缺', args: [{ userId: 1 }, {}, {}] },
  { name: 'info: 带 vip', args: [{ userId: 1, vipType: 11 }, {}, {}] },
];

const cookieCases = [
  { name: 'cookie: 模块层 cookie 数组', args: [['MUSIC_U=abc'], { cookie: 'MUSIC_U=body' }] },
  {
    name: 'cookie: 带 Set-Cookie 属性',
    args: [['MUSIC_U=abc; Path=/; HttpOnly'], {}],
  },
  { name: 'cookie: body.cookie', args: [null, { cookie: 'MUSIC_U=b' }] },
  { name: 'cookie: data.cookie', args: [null, { data: { cookie: 'MUSIC_U=d' } }] },
  { name: 'cookie: data.cookies 数组', args: [null, { data: { cookies: ['a=1', 'b=2'] } }] },
  { name: 'cookie: 全空', args: [null, {}] },
  { name: 'cookie: 对象形状', args: [{ name: 'MUSIC_U', value: 'v' }, {}] },
];

const authInvalidCases = [
  { name: 'auth: code 301', args: [{ status: 200, body: { code: 301 }, cookie: [] }] },
  { name: 'auth: code 401', args: [{ status: 200, body: { code: 401 }, cookie: [] }] },
  { name: 'auth: code 200', args: [{ status: 200, body: { code: 200 }, cookie: [] }] },
  {
    name: 'auth: 502 + 未登录',
    args: [{ status: 200, body: { code: 502, message: '未登录' }, cookie: [] }],
  },
  {
    name: 'auth: 恰好 300 + 请先登录（边界）',
    args: [{ status: 200, body: { code: 300, message: '请先登录' }, cookie: [] }],
  },
  {
    name: 'auth: 200 + 未登录（code 不够大）',
    args: [{ status: 200, body: { code: 200, message: '未登录' }, cookie: [] }],
  },
  { name: 'auth: 裸 body（无外层）', args: [{ code: 301 }] },
  { name: 'auth: 消息是对象', args: [{ status: 200, body: { code: 302, message: { text: 'login' } }, cookie: [] }] },
];

const orchestrationCases = [
  { name: 'orchestrate: 没有 cookie', script: {}, cookie: '' },
  {
    name: 'orchestrate: login_status 直接给资料',
    script: {
      login_status: { body: { code: 200, data: { profile: { userId: 9, nickname: 'N' } } } },
    },
    cookie: 'MUSIC_U=x',
  },
  {
    name: 'orchestrate: login_status 空资料 → 降级 user_account',
    script: {
      login_status: { body: { code: 200, data: {} } },
      user_account: { body: { code: 200, profile: { userId: 10, nickname: 'A' } } },
    },
    cookie: 'MUSIC_U=x',
  },
  {
    name: 'orchestrate: login_status 抛错 → 降级 user_account',
    script: {
      login_status: { throw: 'boom' },
      user_account: { body: { code: 200, profile: { userId: 11 } } },
    },
    cookie: 'MUSIC_U=x',
  },
  {
    name: 'orchestrate: 两条都未登录 → 清 cookie',
    script: {
      login_status: { body: { code: 200, data: {} } },
      user_account: { body: { code: 301, message: '未登录' } },
    },
    cookie: 'MUSIC_U=x',
  },
  {
    name: 'orchestrate: 502 + 未登录 → 也清 cookie（hasCookie:false）',
    script: {
      login_status: { body: { code: 200, data: {} } },
      user_account: { body: { code: 502, message: '未登录' } },
    },
    cookie: 'MUSIC_U=x',
  },
  {
    name: 'orchestrate: 两条都抛错 → 不清 cookie',
    script: {
      login_status: { throw: 'a' },
      user_account: { throw: 'b' },
    },
    cookie: 'MUSIC_U=x',
  },
  {
    name: 'orchestrate: 资料 + vip_info_v2 生效',
    script: {
      login_status: { body: { code: 200, data: { profile: { userId: 12, vipType: 0 } } } },
      vip_info_v2: { body: { data: { redplus: { expireTime: 0, vipLevel: 1 } } } },
    },
    cookie: 'MUSIC_U=x',
  },
  {
    name: 'orchestrate: vip_info_v2 失败 → vip_info 兜底',
    script: {
      login_status: { body: { code: 200, data: { profile: { userId: 13 } } } },
      vip_info_v2: { throw: 'v2 down' },
      vip_info: { body: { associator: { expireTime: 0, level: 1 } } },
    },
    cookie: 'MUSIC_U=x',
  },
  {
    name: 'orchestrate: 两条 VIP 都失败 → 保持原样',
    script: {
      login_status: { body: { code: 200, data: { profile: { userId: 14 } } } },
      vip_info_v2: { throw: 'v2 down' },
      vip_info: { throw: 'v1 down' },
    },
    cookie: 'MUSIC_U=x',
  },
  {
    name: 'orchestrate: user_account 路径也补 VIP',
    script: {
      login_status: { body: { code: 200, data: {} } },
      user_account: { body: { code: 200, profile: { userId: 15 } } },
      vip_info_v2: { body: { vipType: 11 } },
    },
    cookie: 'MUSIC_U=x',
  },
  {
    name: 'orchestrate: body 为空对象（isNeteaseAuthInvalidPayload 走外层 status）',
    script: {
      login_status: { body: {} },
      user_account: { body: {} },
    },
    cookie: 'MUSIC_U=x',
  },
];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe();
  const cases = [];

  for (const item of vipCases) {
    const [profile, account, extra] = item.args;
    cases.push({
      kind: 'normalize_vip',
      name: item.name,
      args: { profile, account, extra },
      result: probe.normalizeNeteaseVip(profile, account, extra),
    });
  }
  for (const item of loginInfoCases) {
    const [profile, account, extra] = item.args;
    cases.push({
      kind: 'normalize_login',
      name: item.name,
      args: { profile, account, extra },
      result: probe.normalizeLoginInfo(profile, account, extra),
    });
  }
  for (const item of cookieCases) {
    const [cookie, body] = item.args;
    cases.push({
      kind: 'read_cookie',
      name: item.name,
      args: { cookie, body },
      result: probe.readCookieFromResponse({ cookie, body }),
    });
  }
  for (const item of authInvalidCases) {
    const [payload] = item.args;
    cases.push({
      kind: 'auth_invalid',
      name: item.name,
      args: { payload },
      result: probe.isNeteaseAuthInvalidPayload(payload),
    });
  }
  for (const item of orchestrationCases) {
    probe.__setEnv({ script: item.script });
    const outcome = await probe.__fetchLoginInfo(item.cookie);
    cases.push({
      kind: 'fetch_login',
      name: item.name,
      script: item.script,
      cookie: item.cookie,
      requests: probe.__takeLog(),
      result: { info: outcome.info, clearCookie: outcome.clearCookie },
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
