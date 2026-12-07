#!/usr/bin/env node
/**
 * 录制 `/api/kugou/login/cookie` 与 `/api/kugou/login/status` 的应答，产出回放 fixture。
 *
 * 手法与 QQ 那份不同：酷狗的登录编排（`getKugouLoginInfo`）串了三段上游、六条探头和
 * 一层「已验证会员」历史，靠手工切函数是切不干净的。这里改走**整模块 + 单个出口换桩**：
 *
 * 1. 读 `server/kugou-api.js` 全文，只把 `requestJson` 一个函数换成桩（它才是唯一的
 *    网络出口，`requestText` 只被它调用）；
 * 2. 把 `server.js` 里两条路由块的原文接在后面，路由层只桩 `readRequestBody` /
 *    `saveKugouCookie` / `sendJSON`；
 * 3. 写进 `ztest/.probe-kugou-login.js` 再 require —— **每条用例重新 require 一次**
 *    （`delete require.cache`），这样模块级的 TTL 缓存与 `kugouVerifiedVipHistory`
 *    都是干净的，录制结果与「第一次打这些接口」一致。
 *
 * 每条用例同时录下**发出去的请求**（URL / 方法 / 体 / 头 / 超时）与**最终应答**：
 * 前者让 Rust 侧逐字段对齐（参数顺序、`signature`、`Cookie` 头都是契约），
 * 后者钉住字段与键序。
 *
 * 用法：
 *   node scripts/record-kugou-login-cookie.js --write
 *   node scripts/record-kugou-login-cookie.js --check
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
  'kugou-login-cookie-cases.jsonl',
);
const SERVER = path.join(REPO_ROOT, 'server', 'server.js');
const KUGOU_API = path.join(REPO_ROOT, 'server', 'kugou-api.js');
const PROBE = path.join(ZTEST, '.probe-kugou-login.js');

const FROZEN_NOW = 1767225600000; // 2026-01-01T00:00:00Z

/** 按锚点切出路由块原文（与 QQ 那份同一个收尾锚点）。 */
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
// ---- 被冻住的"现在"（createKugouMid 与缓存 TTL 都读它）----
const FROZEN_NOW = ${FROZEN_NOW};
Date.now = () => FROZEN_NOW;
Math.random = () => 0.5;

// ---- 录制状态 ----
let __cfg = { script: [], body: undefined, savedCookie: '' };
let __calls = [];
let __response = null;
let kugouCookie = '';

function __reset(cfg) {
  __cfg = Object.assign({ script: [], body: undefined, savedCookie: '' }, cfg || {});
  __calls = [];
  __response = null;
  kugouCookie = String(__cfg.savedCookie || '');
  (__cfg.script || []).forEach((item) => { item.__used = false; });
}

// ---- 唯一网络出口的桩：按 URL 子串匹配，先到先得 ----
async function requestJson(targetUrl, opts, body) {
  const url = String(targetUrl);
  const entry = {
    url,
    method: String((opts && opts.method) || 'GET'),
    body: body == null ? null : String(body),
    headers: Object.assign({}, (opts && opts.headers) || {}),
    timeoutMs: (opts && opts.timeoutMs) || null,
  };
  __calls.push(entry);
  const hit = (__cfg.script || []).find(
    (item) => !item.__used && url.indexOf(String(item.match)) >= 0,
  );
  if (!hit) throw new Error('UNSCRIPTED_REQUEST ' + url);
  hit.__used = true;
  if (hit.throw) throw new Error(hit.throw);
  return hit.value === undefined ? null : hit.value;
}

// ---- 路由层桩 ----
async function readRequestBody() {
  return __cfg.body === undefined ? {} : __cfg.body;
}

function saveKugouCookie(c) {
  kugouCookie = String(c || '');
  return kugouCookie;
}

function sendJSON(res, data, status) {
  __response = { status: status || 200, body: data };
}

const console = {
  warn: () => {},
  error: () => {},
  log: () => {},
};
`;

function buildProbeModule() {
  const apiSource = fs.readFileSync(KUGOU_API, 'utf8');
  const serverSource = fs.readFileSync(SERVER, 'utf8');

  // 只换这一个函数：其余（认证解析、会员归并、六条探头、历史稳定）全是真实现。
  const original = extractSourceFunction(apiSource, 'requestJson');
  if (apiSource.indexOf(original) < 0) throw new Error('找不到 requestJson 原文');
  // 桩在 PREAMBLE 里声明；这里把它从源里删掉，避免重复声明。
  const patched = apiSource.split(original).join('');

  const statusRoute = extractRoute(serverSource, '/api/kugou/login/status');
  const cookieRoute = extractRoute(serverSource, '/api/kugou/login/cookie');

  const runner = `
async function __runRoute(pn) {
  const res = {};
  const req = {};
  ${statusRoute}
  ${cookieRoute}
  throw new Error('没有路由块匹配 ' + pn);
}
`;

  const tail = `
Object.assign(module.exports, {
  __reset,
  __runRoute,
  __takeCalls: () => __calls.slice(),
  __takeResponse: () => __response,
  __getKugouLoginInfo: getKugouLoginInfo,
});
`;

  fs.writeFileSync(PROBE, `${PREAMBLE}\n${patched}\n${runner}\n${tail}`, 'utf8');
  return PROBE;
}

const probePath = buildProbeModule();

function freshProbe() {
  delete require.cache[probePath];
  // eslint-disable-next-line global-require, import/no-dynamic-require
  return require(probePath);
}

// ---------------------------------------------------------------- 样例 cookie

const MID = 'abcdef0123456789abcdef0123456789';
const MID_ONLY = `kg_mid=${MID}`;
/** 昵称头像都在 cookie 里 —— 不该再打歌单那趟。 */
const FULL_WITH_PROFILE =
  `kg_mid=${MID}; userid=1234567; token=tok123; ` +
  'KuGoo=KugooID=1234567&NickName=%E6%B5%8B%E8%AF%95&Pic=http://pic.kugou.com/a.jpg';
/** 只有 userid / token —— 昵称头像得去歌单里找。 */
const FULL_NEEDS_PROFILE =
  `kg_mid=${MID}; userid=1234567; token=tok123; KuGoo=KugooID=1234567&t=tok123`;
/** 能登录但放不了歌（没 token）。 */
const NO_TOKEN = `kg_mid=${MID}; userid=1234567; KuGoo=KugooID=1234567`;

const VIP_YES = { status: 1, data: { vip_type: 1 } };
const VIP_NO = { status: 1, data: { vip_type: 0 } };
const VIP_UNKNOWN = { status: 1, errcode: 0 };
const ROLE_VIP = { data: { role: 2 } };
const ROLE_UNKNOWN = { success: false };

const LISTS_OK = {
  status: 1,
  data: {
    info: [
      {
        list_create_userid: 1234567,
        nickname: '歌单昵称',
        create_user_pic: 'http://pic.kugou.com/list.jpg',
      },
    ],
  },
};

/** 六条探头的 URL 匹配串（第 3 条与第 6 条同路径，靠域名分开）。 */
const M = {
  profile: '/v7/get_all_list',
  roleinfo: '/recharge/roleinfo',
  attempt0: 'gateway.kugou.com/v1/get_union_vip',
  attempt1: '/v1/vipuser_sub',
  attempt2: '/kugouvip/v2/batch_union_vipinfo',
  attempt3: '/kugouvip/v1/batch_union_vipinfo',
  attempt4: '/mobile/vipinfo',
  attempt5: 'kugouvip.kugou.com/v1/get_union_vip',
};

function reply(match, value) {
  return { match, value };
}
function fail(match, message) {
  return { match, throw: message };
}

const CASES = [
  {
    kind: 'kugou_login_status',
    name: '没存过 cookie：只有 provider 与 loggedIn',
    savedCookie: '',
    script: [],
  },
  {
    kind: 'kugou_login_status',
    name: '只有 kg_mid：算有 cookie，但没登录、不能放歌',
    savedCookie: MID_ONLY,
    script: [],
  },
  {
    kind: 'kugou_login_cookie',
    name: '既没登录也没 kg_mid → 400 INVALID_KUGOU_COOKIE',
    body: { cookie: 'theme=dark' },
    script: [],
  },
  {
    kind: 'kugou_login_cookie',
    name: '只有 kg_mid 也放行：saved 且 partial 为 false（没登录）',
    body: { cookie: MID_ONLY },
    script: [],
  },
  {
    kind: 'kugou_login_cookie',
    name: '昵称头像都在 cookie：不打歌单，roleinfo 直接说会员',
    body: { cookie: FULL_WITH_PROFILE },
    script: [reply(M.roleinfo, ROLE_VIP)],
  },
  {
    kind: 'kugou_login_cookie',
    name: 'roleinfo 问不出来、第一条探头就是会员：只打两趟',
    body: { cookie: FULL_WITH_PROFILE },
    script: [reply(M.roleinfo, ROLE_UNKNOWN), reply(M.attempt0, VIP_YES)],
  },
  {
    kind: 'kugou_login_cookie',
    name: '要补昵称：歌单 + roleinfo + 第一条非会员 + 第二条会员',
    body: { cookie: FULL_NEEDS_PROFILE },
    script: [
      reply(M.profile, LISTS_OK),
      reply(M.roleinfo, ROLE_UNKNOWN),
      reply(M.attempt0, VIP_NO),
      reply(M.attempt1, VIP_YES),
    ],
  },
  {
    kind: 'kugou_login_cookie',
    name: '六条探头都说"不是会员"：取第一条的 payload',
    body: { cookie: FULL_NEEDS_PROFILE },
    script: [
      reply(M.profile, LISTS_OK),
      reply(M.roleinfo, ROLE_UNKNOWN),
      reply(M.attempt0, VIP_NO),
      reply(M.attempt1, VIP_NO),
      reply(M.attempt2, VIP_NO),
      reply(M.attempt3, VIP_NO),
      reply(M.attempt4, VIP_NO),
      reply(M.attempt5, VIP_NO),
    ],
  },
  {
    kind: 'kugou_login_cookie',
    name: '六条探头全炸：会员状态未知',
    body: { cookie: FULL_NEEDS_PROFILE },
    script: [
      reply(M.profile, LISTS_OK),
      reply(M.roleinfo, ROLE_UNKNOWN),
      fail(M.attempt0, 'upstream down'),
      fail(M.attempt1, 'upstream down'),
      fail(M.attempt2, 'upstream down'),
      fail(M.attempt3, 'upstream down'),
      fail(M.attempt4, 'upstream down'),
      fail(M.attempt5, 'upstream down'),
    ],
  },
  {
    kind: 'kugou_login_cookie',
    name: '没有 token：能登录但不打探头，只问 roleinfo',
    body: { cookie: NO_TOKEN },
    script: [reply(M.profile, LISTS_OK), reply(M.roleinfo, ROLE_VIP)],
  },
  {
    kind: 'kugou_login_cookie',
    name: '歌单那趟炸了：昵称退到「酷狗 <userid>」',
    body: { cookie: FULL_NEEDS_PROFILE },
    script: [
      fail(M.profile, 'cloudlist timeout'),
      reply(M.roleinfo, ROLE_VIP),
    ],
  },
];

function normalise(value) {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

function runCase(testCase) {
  const probe = freshProbe();
  probe.__reset({
    script: normalise(testCase.script || []),
    body: testCase.body,
    savedCookie: testCase.savedCookie,
  });
  const pn =
    testCase.kind === 'kugou_login_cookie'
      ? '/api/kugou/login/cookie'
      : '/api/kugou/login/status';
  return probe
    .__runRoute(pn)
    .then(() => ({
      calls: probe.__takeCalls().map(normalise),
      result: probe.__takeResponse(),
    }));
}

async function build() {
  const lines = [];
  for (const testCase of CASES) {
    // eslint-disable-next-line no-await-in-loop
    const { calls, result } = await runCase(testCase);
    const record = {
      kind: testCase.kind,
      name: testCase.name,
    };
    if (testCase.body !== undefined) record.body = testCase.body;
    if (testCase.savedCookie !== undefined) record.savedCookie = testCase.savedCookie;
    record.script = normalise(testCase.script || []).map((item) => {
      const clean = { match: item.match };
      if (item.throw) clean.throw = item.throw;
      else clean.value = item.value === undefined ? null : item.value;
      return clean;
    });
    record.calls = calls;
    record.result = result;
    lines.push(JSON.stringify(record));
  }
  return `${lines.join('\n')}\n`;
}

(async () => {
  const text = await build();
  const mode = process.argv.includes('--check') ? 'check' : 'write';
  if (mode === 'check') {
    const existing = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
    if (existing !== text) {
      console.error('酷狗登录回放与 JS 行为不一致，重新跑 --write 并检查差异');
      const a = existing.split('\n');
      const b = text.split('\n');
      for (let i = 0; i < Math.max(a.length, b.length); i += 1) {
        if (a[i] !== b[i]) {
          console.error(`第 ${i + 1} 行：`);
          console.error(`  盘上：${(a[i] || '').slice(0, 300)}`);
          console.error(`  实测：${(b[i] || '').slice(0, 300)}`);
          break;
        }
      }
      process.exit(1);
    }
    console.log(`kugou:check ok（${CASES.length} 条）`);
    return;
  }
  fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
  console.log(`已写入 ${FIXTURE_PATH}（${CASES.length} 条）`);
  try {
    fs.unlinkSync(PROBE);
  } catch (error) {
    /* 删不掉不影响结果 */
  }
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
