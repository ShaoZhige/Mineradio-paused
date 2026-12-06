// 录制 NeteaseCloudMusicApi/util/request.js 的**请求构造**行为，产出
// crates/mineradio-core/tests/fixtures/netease-request-cases.jsonl
//
// 用法：
//   node scripts/record-netease-request.js --write
//   node scripts/record-netease-request.js --check
//
// 这里直接把真实的 request.js require 进来，再把 axios 换成桩：
// 被观测的就是 SDK 自己算出来的 `{ url, headers, data }`，而不是我复刻的一份。
//
// 四个随机/时钟源必须在 require **之前**替换 —— request.js 顶部就把
// `const now = Date.now`、`const random = Math.random` 缓存成了模块级常量，
// 之后再改全局已经晚了；`WNMCID` 也是在加载时算一次。
'use strict';

const fs = require('fs');
const os = require('os');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const SDK = path.join(ROOT, 'node_modules', 'NeteaseCloudMusicApi');
const FIXTURE = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures', 'netease-request-cases.jsonl');
const FIXED_NOW = 1_700_000_000_000;

// ---------- 固定随机 / 时钟 ----------
let randomQueue = [];
let byteQueue = [];
const realRandom = Math.random;
Math.random = () => (randomQueue.length ? randomQueue.shift() : 0.5);
Date.now = () => FIXED_NOW;

const CryptoJS = require('crypto-js');
const realWordRandom = CryptoJS.lib.WordArray.random;
// 注意：`WordArray.create([...], n)` 的第一个参数是 **32 位字**数组，不是字节。
// 传字节会得到 `00000011...` 这种错位值。用 Hex.parse 才是「按字节铺」。
CryptoJS.lib.WordArray.random = (nBytes) => {
  const hex = byteQueue.length ? byteQueue.shift() : '00'.repeat(nBytes);
  return CryptoJS.enc.Hex.parse(hex);
};

// ---------- axios 桩 ----------
let captured = null;
const axiosPath = require.resolve('axios', { paths: [SDK] });
require.cache[axiosPath] = {
  id: axiosPath,
  filename: axiosPath,
  loaded: true,
  exports: {
    __esModule: true,
    default: (settings) => {
      captured = settings;
      return Promise.resolve({ data: { code: 200 }, status: 200, headers: {} });
    },
  },
};

// WNMCID 在加载时用掉 6 次 Math.random。
const WNMCID_RANDOMS = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6];
randomQueue = WNMCID_RANDOMS.slice();

// 匿名 token 是 `os.tmpdir()/anonymous_token`，SDK 启动时会建成空文件；这里保证它存在。
const anonymousPath = path.join(os.tmpdir(), 'anonymous_token');
if (!fs.existsSync(anonymousPath)) fs.writeFileSync(anonymousPath, '', 'utf8');

const request = require(path.join(SDK, 'util', 'request.js'));
const createOption = require(path.join(SDK, 'util', 'option.js'));

function wnmcidFrom(randoms, now) {
  const alphabet = 'abcdefghijklmnopqrstuvwxyz';
  let text = '';
  for (let index = 0; index < 6; index += 1) {
    text += alphabet.charAt(Math.floor(randoms[index] * alphabet.length));
  }
  return `${text}.${now}.01.0`;
}

const WNMCID = wnmcidFrom(WNMCID_RANDOMS, FIXED_NOW);

// ---------- 采集 ----------
const cases = [];
const realLog = console.log;
let muted = false;
console.log = (...args) => {
  if (!muted) realLog(...args);
};

const ALPHABET = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789';

function clone(value) {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

/**
 * `seedSpec`:
 *   randoms    Math.random 队列（eapi 分支 1 个 requestId；weapi 分支 16 个 secretKey）
 *   nuidBytes  `_ntes_nuid` 的 32 字节
 *   nmtidBytes `NMTID` 的 16 字节
 */
async function recordRequest(note, uri, data, options, seedSpec = {}) {
  const randoms = seedSpec.randoms || [0.5];
  const nuidHex = seedSpec.nuidHex || '11'.repeat(32);
  const nmtidHex = seedSpec.nmtidHex || '22'.repeat(16);

  randomQueue = randoms.slice();
  byteQueue = [nuidHex, nmtidHex];
  captured = null;

  const payload = clone(data);
  let error = null;
  muted = true;
  try {
    // 真实链路里 options 是 `createOption(query)` 的产物：`crypto` 一定是字符串，
    // `e_r: query.e_r || undefined` 会把 false / 0 / '' 一律丢掉。不经过它就测不出这些。
    await request(uri, payload, createOption(options));
  } catch (err) {
    error = String((err && err.message) || err);
  } finally {
    muted = false;
  }

  if (!captured) {
    cases.push({
      kind: 'request',
      note,
      args: { uri, data: clone(data), options: normalizeOptions(options), seeds: seedSpecOf(randoms, nuidHex, nmtidHex, seedSpec) },
      result: { ok: false, error: error || 'axios 桩没被调用（crypto 未知时 JS 会带空 URL 继续发）' },
    });
    return;
  }

  const headers = Object.entries(captured.headers || {}).map(([key, value]) => [key, String(value)]);
  cases.push({
    kind: 'request',
    note,
    args: {
      uri,
      data: clone(data),
      options: normalizeOptions(options),
      seeds: seedSpecOf(randoms, nuidHex, nmtidHex, seedSpec),
    },
    result: {
      ok: true,
      crypto: options.crypto || '',
      url: captured.url,
      headers,
      body: captured.data,
      useER: captured.encoding === null || captured.responseType === 'arraybuffer',
      payload: clone(payload),
    },
  });
}

function seedSpecOf(randoms, nuidHex, nmtidHex, spec) {
  const secretRandoms = spec.weapiRandoms || null;
  return {
    nowMs: FIXED_NOW,
    anonymousToken: '',
    deviceId: null,
    wnmcid: WNMCID,
    ntesNuidHex: nuidHex,
    nmtidHex: nmtidHex,
    requestIdRandom: randoms[0] === undefined ? 0.5 : randoms[0],
    weapiSecretKey: secretRandoms ? secretKeyFrom(secretRandoms) : '',
    randoms,
  };
}

function normalizeOptions(options) {
  const out = {};
  for (const key of ['crypto', 'cookie', 'ua', 'realIP', 'e_r', 'domain', 'checkToken']) {
    if (options[key] !== undefined) out[key] = clone(options[key]);
  }
  return out;
}

function secretKeyFrom(randoms) {
  let key = '';
  for (let index = 0; index < 16; index += 1) {
    key += ALPHABET.charAt(Math.round(randoms[index % randoms.length] * 61));
  }
  return key;
}

function weapiRandoms(offset = 0) {
  return Array.from({ length: 16 }, (_, index) => ((index * 37 + offset) % 100) / 100);
}

// ---------- 用例 ----------

async function main() {
  const EAPI_COOKIE = { MUSIC_U: 'MUSIC_U_TOKEN', __csrf: 'CSRF_TOKEN' };

  // --- eapi（默认） ---
  await recordRequest('eapi/无 cookie', '/api/cloudsearch/pc', { s: 'abc', type: 1 }, {});
  await recordRequest(
    'eapi/登录 cookie',
    '/api/cloudsearch/pc',
    { s: 'abc', type: 1 },
    { cookie: EAPI_COOKIE },
  );
  await recordRequest(
    'eapi/cookie 字符串',
    '/api/song/detail',
    { ids: '[1,2]' },
    { cookie: 'MUSIC_U=abc; __csrf=xyz' },
  );
  await recordRequest(
    'eapi/cookie 字符串含坏的段',
    '/api/song/detail',
    { ids: '[1,2]' },
    { cookie: 'MUSIC_U=abc; broken=a=b; __csrf=xyz' },
  );
  await recordRequest('eapi/os=linux', '/api/song/detail', {}, { cookie: { MUSIC_U: 't', os: 'linux' } });
  await recordRequest('eapi/os=iphone', '/api/song/detail', {}, { cookie: { MUSIC_U: 't', os: 'iphone' } });
  await recordRequest(
    'eapi/os=iPhone OS 回退 pc',
    '/api/song/detail',
    {},
    { cookie: { MUSIC_U: 't', os: 'iPhone OS' } },
  );
  await recordRequest(
    'eapi/cookie 自带 deviceId',
    '/api/song/detail',
    {},
    { cookie: { MUSIC_U: 't', deviceId: 'DEVICE' } },
  );
  await recordRequest(
    'eapi/cookie 自带全部 header 字段',
    '/api/song/detail',
    {},
    {
      cookie: {
        MUSIC_U: 't',
        versioncode: '999',
        mobilename: 'Pixel',
        buildver: '1234567890',
        resolution: '2560x1440',
      },
    },
  );
  await recordRequest(
    'eapi/cookie 只有 MUSIC_A',
    '/api/song/detail',
    {},
    { cookie: { MUSIC_A: 'ANON' } },
  );
  await recordRequest('eapi/uri 含 login', '/api/login/qrcode/unikey', { type: 1 }, { cookie: EAPI_COOKIE });
  await recordRequest(
    'eapi/自定义 domain',
    '/api/song/detail',
    { ids: '[1]' },
    { cookie: EAPI_COOKIE, domain: 'http://127.0.0.1:9999' },
  );
  await recordRequest(
    'eapi/自定义 ua',
    '/api/song/detail',
    {},
    { cookie: EAPI_COOKIE, ua: 'CustomUA/1.0' },
  );
  await recordRequest(
    'eapi/realIP',
    '/api/song/detail',
    {},
    { cookie: EAPI_COOKIE, realIP: '116.25.1.2' },
  );
  await recordRequest(
    'eapi/checkToken',
    '/api/song/detail',
    {},
    { cookie: EAPI_COOKIE, checkToken: true },
  );
  await recordRequest('eapi/data 带 e_r=true', '/api/song/detail', { ids: '[1]', e_r: true }, {});
  await recordRequest('eapi/data 带 e_r="0"', '/api/song/detail', { ids: '[1]', e_r: '0' }, {});
  await recordRequest('eapi/data 带 e_r=1', '/api/song/detail', { ids: '[1]', e_r: 1 }, {});
  await recordRequest('eapi/data 带 e_r=""', '/api/song/detail', { ids: '[1]', e_r: '' }, {});
  await recordRequest('eapi/data 带 e_r="1"', '/api/song/detail', { ids: '[1]', e_r: '1' }, {});
  await recordRequest('eapi/options.e_r=true', '/api/song/detail', { ids: '[1]' }, { e_r: true });
  await recordRequest('eapi/options.e_r=false 覆盖 data', '/api/song/detail', { e_r: true }, { e_r: false });
  await recordRequest('eapi/空 data', '/api/song/detail', {}, {});
  // `/api/logout` 是 `createOption(query)`（**没传 crypto 实参**），靠 APP_CONF.encrypt
  // 落成 eapi —— 与 login_status 那组的 weapi 不同。这条把它钉住。
  await recordRequest(
    'eapi/logout（空 data + cookie 字符串）',
    '/api/logout',
    {},
    { cookie: 'MUSIC_U=abc; __csrf=xyz' },
  );
  await recordRequest('eapi/data 是数组', '/api/song/detail', [1, 2, 3], {});
  await recordRequest('eapi/uri 没有 /api/ 前缀', '/openapi/xyz', { a: 1 }, {});
  await recordRequest('eapi/requestId 随机数=0.007', '/api/song/detail', {}, {}, { randoms: [0.007] });

  // --- weapi ---
  const W1 = weapiRandoms(0);
  await recordRequest(
    'weapi/最小',
    '/api/cloudsearch/pc',
    { s: 'abc' },
    { crypto: 'weapi' },
    { randoms: W1, weapiRandoms: W1 },
  );
  const W2 = weapiRandoms(13);
  await recordRequest(
    'weapi/登录 cookie + 自定义 domain',
    '/api/song/detail',
    { ids: '[1,2]' },
    { crypto: 'weapi', cookie: EAPI_COOKIE, domain: 'https://music.example.com' },
    { randoms: W2, weapiRandoms: W2 },
  );
  const W3 = weapiRandoms(41);
  await recordRequest(
    'weapi/自定义 ua',
    '/api/song/detail',
    {},
    { crypto: 'weapi', ua: 'WeapiUA/2.0', cookie: EAPI_COOKIE },
    { randoms: W3, weapiRandoms: W3 },
  );
  const W5 = weapiRandoms(53);
  await recordRequest(
    'weapi/cookie 含坏段',
    '/api/song/detail',
    { ids: '[1]' },
    { crypto: 'weapi', cookie: 'MUSIC_U=abc; broken=a=b; __csrf=xyz' },
    { randoms: W5, weapiRandoms: W5 },
  );
  const W4 = weapiRandoms(77);
  await recordRequest(
    'weapi/空 data',
    '/api/song/detail',
    {},
    { crypto: 'weapi' },
    { randoms: W4, weapiRandoms: W4 },
  );

  // --- linuxapi ---
  await recordRequest('linuxapi/最小', '/api/cloudsearch/pc', { s: 'abc' }, { crypto: 'linuxapi' });
  await recordRequest(
    'linuxapi/登录 cookie',
    '/api/song/detail',
    { ids: '[1]' },
    { crypto: 'linuxapi', cookie: EAPI_COOKIE },
  );
  await recordRequest(
    'linuxapi/自定义 domain',
    '/api/song/detail',
    { ids: '[1]' },
    { crypto: 'linuxapi', domain: 'http://localhost:8888' },
  );

  // --- api（明文） ---
  await recordRequest('api/最小', '/api/song/detail', { ids: '[1,2]' }, { crypto: 'api' });
  await recordRequest(
    'api/登录 cookie',
    '/api/song/detail',
    { ids: '[1,2]' },
    { crypto: 'api', cookie: EAPI_COOKIE },
  );
  await recordRequest('api/空 data', '/api/song/detail', {}, { crypto: 'api' });
  await recordRequest('api/data 带 e_r=true', '/api/song/detail', { ids: '[1]', e_r: true }, { crypto: 'api' });

  // ---------- 输出 ----------
  const lines = cases.map((entry) => JSON.stringify(entry));
  const text = lines.join('\n') + '\n';

  if (process.argv.includes('--write')) {
    fs.writeFileSync(FIXTURE, text, 'utf8');
    console.log(`已写入 ${cases.length} 条 → ${path.relative(ROOT, FIXTURE)}`);
  } else if (process.argv.includes('--check')) {
    const existing = fs.existsSync(FIXTURE) ? fs.readFileSync(FIXTURE, 'utf8') : '';
    if (existing === text) {
      console.log(`网易云请求构造 fixture 一致（${cases.length} 条）`);
    } else {
      const oldLines = existing.split('\n').filter(Boolean);
      let index = 0;
      while (index < Math.max(oldLines.length, lines.length)) {
        if (oldLines[index] !== lines[index]) {
          console.error(`第 ${index + 1} 条不一致：`);
          console.error('  旧:', oldLines[index] || '(缺失)');
          console.error('  新:', lines[index] || '(缺失)');
          break;
        }
        index += 1;
      }
      process.exit(1);
    }
  } else {
    console.log(`（未指定 --write / --check，共 ${cases.length} 条）`);
    console.log(lines.slice(0, 2).join('\n'));
  }
}

main().catch((error) => {
  realLog('录制失败:', error);
  process.exit(1);
});
