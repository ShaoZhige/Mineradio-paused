#!/usr/bin/env node
/**
 * 录制酷狗「我的歌单」两读（`/api/kugou/user/playlists`、`/api/kugou/playlist/tracks`）
 * 的编排，产出回放 fixture。
 *
 * 与其它 `record-kugou-*.js` 不同，这里不切函数原文：`kugou-api.js` 的 HTTP 层是模块级
 * 的 `https.request`，直接 patch `https.request` 就能录到**真实控制器代码**发出的请求，
 * 也顺带把 `mapKugouPlaylistItem` / `mapKugouPlaylistTrack` 整条映射链钉住。
 *
 * 两条纪律：
 * - 每个用例重新 `require`（清 `require.cache`），让模块级缓存（profile / 歌单缓存）
 *   不跨用例；
 * - `Date.now()` / `Math.random()` 固定，`clienttime` 与兜底 `mid` 才不会漂。
 *
 * 用法：
 *   node scripts/record-kugou-library.js --write
 *   node scripts/record-kugou-library.js --check
 */

const fs = require('fs');
const path = require('path');
const http = require('http');
const https = require('https');
const { EventEmitter } = require('events');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'kugou-library-cases.jsonl',
);
const MODULE_PATH = path.join(REPO_ROOT, 'server', 'kugou-api.js');

const FIXED_NOW = 1735689600000;
const FIXED_RANDOM = 0.25;

Date.now = () => FIXED_NOW;
Math.random = () => FIXED_RANDOM;

const LOGGED_IN_COOKIE =
  'userid=1234567; token=kugou-token; mid=kugou-mid-1; dfid=kugou-dfid-1';

function listItem(id, name, count) {
  return {
    listid: String(1000 + id),
    list_create_listid: String(2000 + id),
    global_collection_id: `collection_1_2_${1000 + id}_4`,
    name,
    pic: `https://img.example/list-${id}.jpg`,
    count,
    nickname: '测试用户',
  };
}

function trackItem(index) {
  return {
    audio_id: 3000 + index,
    hash: `HASH${index}`,
    filename: `歌手${index} - 歌曲${index}`,
    name: `歌曲${index}`,
    singerinfo: [{ name: `歌手${index}` }],
    album_id: 700 + index,
    album_name: `专辑${index}`,
    duration: 180 + index,
    privilege: index % 2,
    addtime: 1700000000 + index,
  };
}

function pages(total, take) {
  const out = [];
  for (let start = 0; start < total; start += take) {
    const items = [];
    for (let i = start; i < Math.min(total, start + take); i += 1) items.push(trackItem(i));
    out.push(items);
  }
  return out;
}

function listBody(items, extra) {
  return JSON.stringify(Object.assign({ status: 1, data: { info: items } }, extra || {}));
}

function fileBody(items, count, extra) {
  return JSON.stringify(Object.assign({ status: 1, data: { info: items, count } }, extra || {}));
}

const CASES = [
  {
    name: 'user-playlists-success',
    handler: 'user-playlists',
    cookie: LOGGED_IN_COOKIE,
    plan: [
      {
        url: '/v7/get_all_list',
        body: listBody([
          listItem(0, '我喜欢', 12),
          listItem(1, '<b>默认收藏</b>', 3),
          listItem(2, '', 0),
        ]),
      },
    ],
  },
  {
    name: 'user-playlists-auth-required',
    handler: 'user-playlists',
    cookie: 'userid=0; token=; mid=m; dfid=d',
    plan: [],
  },
  {
    name: 'user-playlists-gateway-expired',
    handler: 'user-playlists',
    cookie: LOGGED_IN_COOKIE,
    plan: [
      {
        url: '/v7/get_all_list',
        body: JSON.stringify({
          status: 0,
          error: 'token error',
          error_code: 20017,
        }),
      },
    ],
  },
  {
    name: 'user-playlists-invalid-shape',
    handler: 'user-playlists',
    cookie: LOGGED_IN_COOKIE,
    plan: [
      {
        url: '/v7/get_all_list',
        body: JSON.stringify({ status: 1, data: { info: {} } }),
      },
    ],
  },
  {
    name: 'playlist-tracks-single-page',
    handler: 'playlist-tracks',
    args: ['1000', { paged: false }],
    cookie: LOGGED_IN_COOKIE,
    plan: [{ url: '/v4/get_list_all_file', body: fileBody(pages(3, 50)[0], 3) }],
  },
  {
    name: 'playlist-tracks-non-paged-multi-page',
    handler: 'playlist-tracks',
    args: [`collection_1_2_1000_4`, { paged: false }],
    cookie: LOGGED_IN_COOKIE,
    plan: [
      { url: 'get_list_all_file', bodyIncludes: '"page":1', body: fileBody(pages(60, 50)[0], 60) },
      { url: 'get_list_all_file', bodyIncludes: '"page":2', body: fileBody(pages(60, 50)[1], 60) },
    ],
  },
  {
    name: 'playlist-tracks-paged-first-page',
    handler: 'playlist-tracks',
    args: ['1000', { paged: true, limit: 10, offset: 0 }],
    cookie: LOGGED_IN_COOKIE,
    plan: [
      { url: 'get_list_all_file', bodyIncludes: '"page":1', body: fileBody(pages(100, 10)[0], 100) },
      { url: 'get_list_all_file', bodyIncludes: '"page":10', body: fileBody(pages(100, 10)[9], 100) },
      { url: 'get_list_all_file', bodyIncludes: '"page":9', body: fileBody(pages(100, 10)[8], 100) },
    ],
  },
  {
    name: 'playlist-tracks-paged-cross-page',
    handler: 'playlist-tracks',
    args: ['1000', { paged: true, limit: 10, offset: 25 }],
    cookie: LOGGED_IN_COOKIE,
    plan: [
      { url: 'get_list_all_file', bodyIncludes: '"page":1', body: fileBody(pages(100, 10)[0], 100) },
      { url: 'get_list_all_file', bodyIncludes: '"page":7', body: fileBody(pages(100, 10)[6], 100) },
      { url: 'get_list_all_file', bodyIncludes: '"page":8', body: fileBody(pages(100, 10)[7], 100) },
    ],
  },
  {
    name: 'playlist-tracks-paged-beyond-total',
    handler: 'playlist-tracks',
    args: ['1000', { paged: true, limit: 10, offset: 95 }],
    cookie: LOGGED_IN_COOKIE,
    plan: [
      { url: 'get_list_all_file', bodyIncludes: '"page":1', body: fileBody(pages(100, 10)[0], 100) },
      { url: 'get_list_all_file', bodyIncludes: '"page":1', body: fileBody(pages(100, 10)[0], 100) },
    ],
  },
  {
    name: 'playlist-tracks-missing-id',
    handler: 'playlist-tracks',
    args: ['', { paged: false }],
    cookie: LOGGED_IN_COOKIE,
    plan: [],
  },
  {
    name: 'playlist-tracks-auth-required',
    handler: 'playlist-tracks',
    args: ['1000', { paged: true, limit: 10, offset: 0 }],
    cookie: 'userid=9; token=; mid=m; dfid=d',
    plan: [],
  },
  {
    name: 'playlist-tracks-gateway-expired',
    handler: 'playlist-tracks',
    args: ['1000', { paged: false }],
    cookie: LOGGED_IN_COOKIE,
    plan: [
      {
        url: '/v4/get_list_all_file',
        body: JSON.stringify({ status: 0, error: 'auth failed', error_code: 20018 }),
      },
    ],
  },
];

// ---------------------------------------------------------------- 网络桩

let currentPlan = [];
let currentRequests = [];

function takeScenario(url, body) {
  for (let i = 0; i < currentPlan.length; i += 1) {
    const scenario = currentPlan[i];
    if (!url.includes(scenario.url)) continue;
    if (scenario.bodyIncludes && !String(body || '').includes(scenario.bodyIncludes)) continue;
    return currentPlan.splice(i, 1)[0];
  }
  return null;
}

function fakeRequest(module) {
  return function patchedRequest(target, opts, callback) {
    const url = typeof target === 'string' ? target : target.toString();
    const request = new EventEmitter();
    let body = '';
    request.write = (chunk) => {
      body += chunk.toString();
    };
    request.setTimeout = () => {};
    request.destroy = () => {};
    request.end = () => {
      currentRequests.push({
        url,
        method: (opts && opts.method) || 'GET',
        headers: (opts && opts.headers) || {},
        body: body || null,
      });
      const scenario = takeScenario(url, body);
      if (!scenario) {
        request.emit('error', new Error(`no scenario for ${url}`));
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

const realHttpRequest = http.request;
const realHttpsRequest = https.request;
http.request = fakeRequest(http);
https.request = fakeRequest(https);

async function runCase(testCase) {
  currentRequests = [];
  currentPlan = testCase.plan.map((item) => ({ ...item }));
  delete require.cache[require.resolve(MODULE_PATH)];
  const api = require(MODULE_PATH);
  let result;
  if (testCase.handler === 'user-playlists') {
    const value = await api.handleKugouUserPlaylists(testCase.cookie);
    result = { ok: true, value };
  } else {
    const [playlistId, opts] = testCase.args;
    const value = await api.handleKugouPlaylistTracks(playlistId, testCase.cookie, opts || {});
    result = { ok: true, value };
  }
  return {
    name: testCase.name,
    handler: testCase.handler,
    cookie: testCase.cookie,
    args: testCase.args,
    plan: testCase.plan.map(({ url, bodyIncludes, status, body }) => ({
      url,
      ...(bodyIncludes ? { bodyIncludes } : {}),
      ...(status && status !== 200 ? { status } : {}),
      body,
    })),
    requests: currentRequests,
    result,
  };
}

async function main() {
  const write = process.argv.includes('--write');
  const check = process.argv.includes('--check');
  if (!write && !check) {
    console.error('用法：node scripts/record-kugou-library.js --write|--check');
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
    http.request = realHttpRequest;
    https.request = realHttpsRequest;
    console.error(error);
    process.exitCode = 1;
  })
  .finally(() => {
    http.request = realHttpRequest;
    https.request = realHttpsRequest;
  });
