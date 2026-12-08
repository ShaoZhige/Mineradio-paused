#!/usr/bin/env node
/**
 * 录制 `/api/kugou/search`（酷狗搜索）的编排，产出回放 fixture。
 *
 * 切 `handleKugouSearch` / `kugouSearch` 与它们依赖的映射、身份、cookie 拼装函数的
 * **原文**（`server/kugou-api.js`），桩替换 `requestJson`（底层 `requestText`）与
 * 模块级的 `kugouSearchCache`。
 *
 * 三处必须钉死，否则 fixture 每跑一次就漂一次：
 * - `Date.now()`：`kugouSearchCache` 的 TTL 判据与 `stabilizeKugouVipProbe` 都读它。
 * - `Math.random()`：`createKugouMid` 的兜底 mid。
 * - `kugouSearchCache`：每个用例换一个**新缓存**，否则前一条用例的结果会喂给后一条；
 *   只有显式声明 `repeat` 的用例才复用同一份，用来钉「同 key 只出网一次」。
 *
 * 用法：
 *   node scripts/record-kugou-search.js --write
 *   node scripts/record-kugou-search.js --check
 */

const fs = require('fs');
const path = require('path');

// 🔴 PREAMBLE 会把 console.log 静音（被切的那几个函数会打日志），所以这里先留一份。
const realLog = console.log;
const { extractSourceFunction } = require('./lib/extract-source-function');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'kugou-search-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'kugou-api.js');

const FUNCTIONS = [
  'createKugouTtlCache',
  'parseCookieString',
  'normalizeKugouCookieInput',
  'normalizeKugouMembershipKey',
  'stripKugouHtml',
  'decodeKugouDisplayText',
  'kugouCoverUrl',
  'kugouCookieObject',
  'parseKuGooCompound',
  'firstPositiveKugouNumber',
  'kugouObjectHasMembershipSignal',
  'extractKugouAuth',
  'kugouVipCacheKey',
  'buildKugouRequestCookie',
  'mapKugouArtists',
  'mapKugouSearchItem',
  'kugouSearch',
  'handleKugouSearch',
];

const FIXED_NOW = 1700000000000;
const FIXED_RANDOM = 0.123456789;

const PREAMBLE = `
const __FIXED_NOW = ${FIXED_NOW};
Date.now = () => __FIXED_NOW;
Math.random = () => ${FIXED_RANDOM};
console.log = () => {};

const crypto = require('crypto');

const KUGOU_SEARCH_URL = 'https://songsearch.kugou.com/song_search_v2';
const KUGOU_WEB_APPID = 1014;
// 下面四个 Set 是 server/kugou-api.js 的模块级常量：extractSourceFunction 只取函数声明，
// 所以这几行照原文手抄。它们只影响 auth.membershipKnown，不进搜索的输出与请求。
const KUGOU_VIP_SIGNAL_KEYS = new Set([
  'vip', 'viptype', 'isvip', 'viplevel', 'vipstatus', 'membertype', 'memberlevel',
  'musicviplevel', 'mtype', 'ptype', 'vipytype', 'unionviptype', 'userviptype',
]);
const KUGOU_WEB_MEMBERSHIP_SIGNAL_KEYS = new Set([
  'role', 'producttype', 'usertype', 'userytype', 'ytype',
]);
const KUGOU_SVIP_SIGNAL_KEYS = new Set([
  'svip', 'sviptype', 'issvip', 'sviplevel', 'svipstatus', 'supervip',
  'superviplevel', 'superviptype', 'luxuryviptype', 'vipluxurytype',
]);
const KUGOU_VIP_EXPIRY_KEYS = new Set([
  'vipendtime', 'vipexpiretime', 'vipexpire', 'musicvipendtime', 'rawvipendtime',
  'musicendtime', 'rawmusicendtime',
  'svipendtime', 'svipexpiretime', 'supervipendtime', 'luxuryvipendtime',
]);

const KUGOU_HEADERS = {
  Referer: 'https://www.kugou.com/',
  'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36',
};

let kugouSearchCache = null;
let __script = null;
let __log = [];
let __cacheKeys = [];

/** 每个用例一份新缓存 —— 用例之间不许互相喂。 */
function __resetEnv(cfg) {
  __script = cfg || {};
  __log = [];
  __cacheKeys = [];
  const inner = createKugouTtlCache(120, 2 * 60 * 1000);
  kugouSearchCache = {
    get: (key) => inner.get(key),
    set: (key, value, ttl) => inner.set(key, value, ttl),
    wrap: (key, ttl, fn) => {
      __cacheKeys.push(key);
      return inner.wrap(key, ttl, fn);
    },
    clear: () => inner.clear(),
  };
}
function __takeLog() { return __log.slice(); }
function __takeKeys() { return __cacheKeys.slice(); }

/** 照抄服务端：requestText 收口 HTTP 状态码，requestJson 严格 JSON.parse。 */
async function requestJson(targetUrl, opts, body) {
  opts = opts || {};
  const headers = {};
  for (const key of Object.keys(opts.headers || {})) headers[key] = String(opts.headers[key]);
  __log.push({
    route: 'search',
    url: targetUrl,
    method: opts.method || 'GET',
    headers,
    body: body === undefined ? null : body,
  });
  const plan = __script.search;
  if (!plan) throw new Error('no script for search');
  if (plan.error) throw new Error(plan.error);
  const status = Number(plan.status) || 0;
  if (status >= 400) throw new Error('HTTP ' + status);
  // 🔴 与 Rust 侧约定同一句：JS 真实抛的是 V8 的 SyntaxError 文案，两版对不上，
  // 所以录制器与实现都改成这条「Invalid JSON from <url>」。
  try {
    return JSON.parse(plan.text === undefined ? '' : plan.text);
  } catch (_) {
    throw new Error('Invalid JSON from ' + targetUrl);
  }
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-kugou-search-${process.pid}.js`);
  const tail = 'Object.assign(module.exports, { handleKugouSearch, __resetEnv, __takeLog, __takeKeys });\n';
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

/** 一条 `data.lists[]` 项。`Singers` 存在时走数组路径，否则走 `SingerName` 拆分。 */
function item(hash, overrides = {}) {
  return {
    FileHash: hash,
    SongName: `歌曲 ${hash}`,
    SingerName: `歌手 ${hash}`,
    AlbumName: `专辑 ${hash}`,
    AlbumID: 1000,
    MixSongID: 2000,
    Duration: 245,
    Image: `https://img.example/${hash}.jpg`,
    Privilege: 0,
    Heat: 12,
    ...overrides,
  };
}

const LIST = (items) => ({ status: 1, data: { lists: items } });

/** 上游正常应答的包装（`json` 是「回的文本里那段 JSON」）。 */
const OK = (items) => ({ json: LIST(items) });

const LOGIN_COOKIE = 'userid=540781088; token=abcdef012345; kg_mid=mid1234567890';
const GUEST_COOKIE = 'kg_mid=guestmid0001';

async function runCase(name, env) {
  const probe = loadProbe();
  const scriptText = env.plan === undefined ? null : env.plan;
  probe.__resetEnv(
    scriptText === null
      ? null
      : {
          search: {
            text: scriptText.text !== undefined ? scriptText.text : JSON.stringify(scriptText.json === undefined ? {} : scriptText.json),
            error: scriptText.throw || '',
            status: scriptText.status || 0,
          },
        },
  );
  const repeat = env.repeat || 1;
  // 回放侧要照着喂桩，所以把这条用例的上游「原始文本 / 状态 / 抛错」一起写进 fixture。
  const plan = scriptText === null
    ? null
    : {
        text: scriptText.text !== undefined
          ? scriptText.text
          : JSON.stringify(scriptText.json === undefined ? {} : scriptText.json),
        status: scriptText.status || 0,
        error: scriptText.throw || '',
      };
  let result;
  for (let round = 0; round < repeat; round += 1) {
    try {
      const value = await probe.handleKugouSearch(
        env.keywords,
        env.limit,
        env.cookie,
        env.offset,
      );
      result = { ok: true, value };
    } catch (error) {
      result = { ok: false, error: String((error && error.message) || error) };
    }
  }
  return {
    name,
    keywords: env.keywords,
    limit: env.limit,
    offset: env.offset,
    cookie: env.cookie,
    repeat,
    plan,
    requests: probe.__takeLog(),
    cacheKeys: probe.__takeKeys(),
    result,
  };
}

async function buildCases() {
  const cases = [];
  const add = async (name, env) => cases.push(await runCase(name, env));

  // —— 早退
  await add('空关键词：零请求', {
    keywords: '   ',
    limit: 12,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: OK([item('AAA')]),
  });

  // —— 正常映射
  await add('游客两首：Singers 数组与 SingerName 拆分各一条', {
    keywords: '七里香',
    limit: 2,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: OK([
      item('HASH1', {
        Singers: [
          { id: 501, name: '周杰伦' },
          { id: 502, name: '<em>方文山</em>' },
        ],
      }),
      item('HASH2', { SingerName: '周杰伦/费玉清' }),
    ]),
  });

  await add('登录态：userid / token / mid 都进查询串', {
    keywords: '晴天',
    limit: 4,
    offset: 0,
    cookie: LOGIN_COOKIE,
    plan: OK([item('HASH3', { Privilege: 10 })]),
  });

  await add('条目缺 name 或缺 hash+id：被过滤', {
    keywords: 'x',
    limit: 5,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: OK([
      item('HASH4', { SongName: '' }),
      item('', { MixSongID: '', AlbumID: null, EMixSongID: '', AlbumAudioID: '' }),
      item('HASH5'),
    ]),
  });

  await add('字段全缺的条目：只剩 provider/source/type 与空串', {
    keywords: 'x',
    limit: 1,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: OK([{ FileHash: 'HASH6', SongName: '只剩名字' }]),
  });

  // —— 上游异常
  await add('status !== 1：抛「服务暂时不可用」', {
    keywords: 'x',
    limit: 2,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: { json: { status: 0, data: {} } },
  });

  await add('lists 不是数组：抛「服务暂时不可用」', {
    keywords: 'x',
    limit: 2,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: { json: { status: 1, data: { lists: { total: 0 } } } },
  });

  await add('HTTP 502：抛 HTTP 502', {
    keywords: 'x',
    limit: 2,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: { status: 502, text: '' },
  });

  await add('非 JSON 文本：抛 Invalid JSON', {
    keywords: 'x',
    limit: 2,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: { text: '<html>502 Bad Gateway</html>' },
  });

  await add('空响应体：JSON.parse 空串也抛 Invalid JSON', {
    keywords: 'x',
    limit: 2,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: { text: '' },
  });

  // —— 分页
  await add('offset 5 / limit 10：第一页满，取第二页拼', {
    keywords: 'x',
    limit: 10,
    offset: 5,
    cookie: GUEST_COOKIE,
    plan: OK(Array.from({ length: 10 }, (_, i) => item(`PAGE${i}`))),
  });

  await add('offset 5 / limit 10：第一页不满，只发一次请求', {
    keywords: 'x',
    limit: 10,
    offset: 5,
    cookie: GUEST_COOKIE,
    plan: OK([item('SHORT1'), item('SHORT2'), item('SHORT3')]),
  });

  await add('offset 10 / limit 10：skip 为 0，只有一页', {
    keywords: 'x',
    limit: 10,
    offset: 10,
    cookie: GUEST_COOKIE,
    plan: OK(Array.from({ length: 10 }, (_, i) => item(`P2${i}`))),
  });

  // —— clamp
  await add('limit 0 落 10', {
    keywords: 'x',
    limit: 0,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: OK([item('CLAMP1')]),
  });

  await add('limit 99 落 20', {
    keywords: 'x',
    limit: 99,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: OK([item('CLAMP2')]),
  });

  await add('offset 负数落 0', {
    keywords: 'x',
    limit: 5,
    offset: -7,
    cookie: GUEST_COOKIE,
    plan: OK([item('CLAMP3')]),
  });

  // —— 缓存
  await add('同 key 连打两次：只出网一次', {
    keywords: '缓存',
    limit: 3,
    offset: 0,
    cookie: GUEST_COOKIE,
    repeat: 2,
    plan: OK([item('CACHE1')]),
  });

  // —— 关键词编码
  await add('关键词带空格与中文：URLSearchParams 编码', {
    keywords: '周杰伦 晴天',
    limit: 3,
    offset: 0,
    cookie: GUEST_COOKIE,
    plan: OK([item('ENC1')]),
  });

  return cases;
}

function serialize(cases) {
  return cases.map((item) => JSON.stringify(item)).join('\n') + '\n';
}

async function main() {
  const write = process.argv.includes('--write');
  const check = process.argv.includes('--check');
  if (!write && !check) {
    console.error('用法: node scripts/record-kugou-search.js --write|--check');
    process.exit(2);
  }
  const cases = await buildCases();
  const next = serialize(cases);
  if (write) {
    fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, next, 'utf8');
    realLog(
      `[kugou-search] 写入 ${cases.length} 条 → ${path.relative(REPO_ROOT, FIXTURE_PATH)}`,
    );
    return;
  }
  if (!fs.existsSync(FIXTURE_PATH)) {
    console.error('[kugou-search] fixture 不存在，先跑 --write');
    process.exit(1);
  }
  const actual = fs.readFileSync(FIXTURE_PATH, 'utf8');
  if (actual !== next) {
    const actualLines = actual.trim().split('\n');
    const nextLines = next.trim().split('\n');
    let index = -1;
    for (let i = 0; i < Math.max(actualLines.length, nextLines.length); i += 1) {
      if (actualLines[i] !== nextLines[i]) {
        index = i;
        break;
      }
    }
    console.error(`[kugou-search] fixture 与 JS 行为不一致（第 ${index + 1} 行）`);
    console.error('  fixture: ' + String(actualLines[index]).slice(0, 220));
    console.error('  js     : ' + String(nextLines[index]).slice(0, 220));
    process.exit(1);
  }
  realLog(`[kugou-search] ${cases.length} 条一致`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
