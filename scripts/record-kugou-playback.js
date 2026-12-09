#!/usr/bin/env node
/**
 * 录制酷狗播放地址（`/api/kugou/song/url`）的编排，产出回放 fixture。
 *
 * 与 `record-kugou-library.js` 同一套路：直接 patch `https.request`，跑**真实**
 * `handleKugouSongUrl`。这一刀要钉住的是「尝试顺序 + 参数/签名 + 会员分支 +
 * 试听/降档过滤」，所以每个用例都要把 upstream 响应按「策略」摆好：
 *
 *   roleinfo / h5 / web / web-retry / mobile / gateway
 *
 * 路由键在录制器与 Rust 回放测试里各实现一份，必须保持一致：
 *   roleinfo → 会员探测；mobile/web/web-retry 按 host；h5/gateway 都打
 *   `gateway.kugou.com/v5/url`，靠 `User-Agent` 区分（H5 是浏览器 UA）。
 *
 * 用法：
 *   node scripts/record-kugou-playback.js --write
 *   node scripts/record-kugou-playback.js --check
 */

const fs = require('fs');
const path = require('path');
const https = require('https');
const { EventEmitter } = require('events');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'kugou-playback-cases.jsonl',
);
const MODULE_PATH = path.join(REPO_ROOT, 'server', 'kugou-api.js');

const FIXED_NOW = 1735689600000;
const FIXED_RANDOM = 0.25;

Date.now = () => FIXED_NOW;
Math.random = () => FIXED_RANDOM;

const GUEST = '';
const LOGGED_IN_COOKIE =
  'userid=1234567; token=kugou-token; mid=kugou-mid-1; dfid=kugou-dfid-1';

const H5_UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36';
const GATEWAY_UA = 'Android15-1070-11083-46-0-DiscoveryDRADProtocol-wifi';

const roleinfo = (extra) =>
  JSON.stringify(Object.assign({ status: 1, data: { role: 0, vip_end_time: 0 } }, extra || {}));

const playOk = (extra) =>
  JSON.stringify(
    Object.assign(
      { status: 1, url: 'https://audio.example/song.mp3', data: { bitrate: 128 } },
      extra || {},
    ),
  );

const playRestricted = (code, message) =>
  JSON.stringify({ status: 0, err_code: code, error: message });

function str(value) {
  if (value == null) return '';
  return String(value);
}

function strHash(value) {
  const hash = str(value).trim();
  if (!hash) return null;
  return hash.toUpperCase();
}

const CASES = [
  {
    name: 'missing-hash',
    params: {},
    cookie: GUEST,
    plan: [],
  },
  {
    name: 'member-track-guest',
    params: { hash: 'HASH1', vipRequired: '1' },
    cookie: GUEST,
    plan: [],
  },
  {
    name: 'guest-web-standard',
    params: { hash: 'HASH1' },
    cookie: GUEST,
    plan: [
      { route: 'web', body: playOk({ data: { bitrate: 128 } }) },
    ],
  },
  {
    name: 'guest-trial-only',
    params: { hash: 'HASH1' },
    cookie: GUEST,
    plan: [
      { route: 'web', body: playOk({ is_free_part: 1 }) },
      { route: 'mobile', body: playRestricted(30001, '') },
      { route: 'web-retry', body: playOk({ is_free_part: 1 }) },
    ],
  },
  {
    name: 'guest-all-restricted',
    params: { hash: 'HASH1', quality: 'lossless' },
    cookie: GUEST,
    plan: [
      { route: 'web', body: playRestricted(30022, '仅客户端播放') },
      { route: 'mobile', body: playRestricted(30022, '仅客户端播放') },
      { route: 'web-retry', body: playRestricted(30022, '仅客户端播放') },
    ],
  },
  {
    name: 'logged-h5-standard',
    params: { hash: 'HASH1', albumId: '42', mixSongId: '4242' },
    cookie: LOGGED_IN_COOKIE,
    plan: [
      { route: 'roleinfo', body: roleinfo() },
      { route: 'h5', body: playOk({ data: { bitrate: 128 } }) },
    ],
  },
  {
    name: 'logged-gateway-fallback',
    params: { hash: 'HASH1', albumId: '42' },
    cookie: LOGGED_IN_COOKIE,
    plan: [
      { route: 'roleinfo', body: roleinfo() },
      { route: 'h5', body: playRestricted(30001, '') },
      { route: 'web', body: playRestricted(30001, '') },
      { route: 'mobile', body: playRestricted(30001, '') },
      { route: 'gateway', body: playOk({ data: { bitrate: 128 } }) },
    ],
  },
  {
    name: 'logged-member-track-without-rights',
    params: { hash: 'HASH1', vipRequired: '1' },
    cookie: LOGGED_IN_COOKIE,
    plan: [{ route: 'roleinfo', body: roleinfo() }],
  },
];

// ---------------------------------------------------------------- 网络桩

let currentPlan = [];
let currentRequests = [];

function routeOf(url, headers) {
  const text = str(url);
  const ua = str((headers && headers['User-Agent']) || headers?.['user-agent']);
  if (text.includes('vip.kugou.com/recharge/roleinfo')) return 'roleinfo';
  if (text.includes('m.kugou.com/app/i/getSongInfo.php')) return 'mobile';
  if (text.includes('wwwapiretry.kugou.com/play/songinfo')) return 'web-retry';
  if (text.includes('wwwapi.kugou.com/play/songinfo')) return 'web';
  if (text.includes('gateway.kugou.com/v5/url')) return ua === GATEWAY_UA ? 'gateway' : 'h5';
  return 'unknown';
}

function takeScenario(route) {
  const index = currentPlan.findIndex((item) => item.route === route);
  if (index < 0) return null;
  return currentPlan.splice(index, 1)[0];
}

function fakeRequest() {
  return function patchedRequest(target, opts, callback) {
    const url = typeof target === 'string' ? target : target.toString();
    const request = new EventEmitter();
    let body = '';
    request.write = (chunk) => {
      body += chunk.toString();
    };
    const timeout = { value: null };
    request.setTimeout = (ms) => {
      timeout.value = ms;
    };
    request.destroy = () => {};
    request.end = () => {
      const headers = (opts && opts.headers) || {};
      const route = routeOf(url, headers);
      currentRequests.push({
        route,
        url,
        method: (opts && opts.method) || 'GET',
        headers,
        timeoutMs: timeout.value,
        body: body || null,
      });
      const scenario = takeScenario(route);
      if (!scenario) {
        request.emit('error', new Error(`no scenario for ${route} ${url}`));
        return;
      }
      setImmediate(() => {
        const response = new EventEmitter();
        response.statusCode = scenario.status || 200;
        callback(response);
        setImmediate(() => {
          if (scenario.body != null) response.emit('data', Buffer.from(scenario.body));
          response.emit('end');
        });
      });
    };
    return request;
  };
}

https.request = fakeRequest();

async function runCase(testCase) {
  currentRequests = [];
  currentPlan = testCase.plan.map((item) => ({ ...item }));
  delete require.cache[require.resolve(MODULE_PATH)];
  const api = require(MODULE_PATH);
  let result;
  try {
    const value = await api.handleKugouSongUrl(testCase.params, testCase.cookie);
    result = { ok: true, value };
  } catch (error) {
    result = { ok: false, error: str((error && error.message) || error) };
  }
  const upstreams = {};
  for (const request of currentRequests) {
    if (upstreams[request.route]) continue;
    const scenario = testCase.plan.find((item) => item.route === request.route);
    if (!scenario) continue;
    upstreams[request.route] = {
      ...(scenario.status && scenario.status !== 200 ? { status: scenario.status } : {}),
      body: scenario.body,
    };
  }
  return {
    name: testCase.name,
    params: testCase.params,
    cookie: testCase.cookie,
    now: FIXED_NOW,
    upstreams,
    requests: currentRequests.map(({ route, url, method, headers, body, timeoutMs }) => ({
      route,
      url,
      method,
      headers,
      body,
      ...(timeoutMs ? { timeoutMs } : {}),
    })),
    result,
  };
}

async function main() {
  const write = process.argv.includes('--write');
  const check = process.argv.includes('--check');
  if (!write && !check) {
    console.error('用法：node scripts/record-kugou-playback.js --write|--check');
    process.exit(1);
  }
  const rows = [];
  for (const testCase of CASES) rows.push(await runCase(testCase));
  const text = rows.map((row) => JSON.stringify(row)).join('\n') + '\n';
  if (write) {
    fs.writeFileSync(FIXTURE_PATH, text);
    console.error(`写入 ${rows.length} 条：${path.relative(REPO_ROOT, FIXTURE_PATH)}`);
    return;
  }
  const existing = fs.readFileSync(FIXTURE_PATH, 'utf8');
  if (existing === text) {
    console.error(`一致：${rows.length} 条`);
    return;
  }
  const expected = existing.trim().split('\n');
  for (let i = 0; i < Math.max(expected.length, rows.length); i += 1) {
    const left = expected[i] || '<missing>';
    const right = JSON.stringify(rows[i]) || '<missing>';
    if (left !== right) {
      console.error(`第 ${i + 1} 条不一致：\n期望 ${left}\n实际 ${right}`);
      break;
    }
  }
  process.exit(1);
}

main()
  .catch((error) => {
    console.error(error);
    process.exitCode = 1;
  })
  .finally(() => {
    https.request = require('https').request;
  });
