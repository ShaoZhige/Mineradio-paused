#!/usr/bin/env node
/**
 * 录制汽水「我的歌单」两读（`/api/qishui/user/playlists`、`/api/qishui/playlist/tracks`）
 * 的整条编排，产出回放 fixture。
 *
 * 这里不切函数原文：`qishui-api.js` 的 HTTP 层最终落到 `https.request`，直接 patch 它就能
 * 录到**真实控制器代码**发出的请求，也顺带把 `fetchQishuiWebLibrary` / `extractQishui*` /
 * `mapQishuiMedia` 一整条映射链钉住。
 *
 * 三条纪律：
 * - 每个用例重新 `require`（清 `require.cache`），模块级缓存不跨用例；
 * - `Date.now()` / `Math.random()` 固定，指纹与缓存键才不漂；
 * - 只造上游应答，不造最终结果；JSON 一律走 `JSON.stringify` 定序，Rust 侧按对象比较。
 *
 * 用法：
 *   node scripts/record-qishui-library.js --write
 *   node scripts/record-qishui-library.js --check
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
  'qishui-library-cases.jsonl',
);
const MODULE_PATH = path.join(REPO_ROOT, 'server', 'qishui-api.js');

const FIXED_NOW = 1735689600000;
const FIXED_RANDOM = 0.25;

Date.now = () => FIXED_NOW;
Math.random = () => FIXED_RANDOM;
// `requestTextWithMeta` 用全局 `setTimeout` 做墙钟 deadline；请求桩是立即回应的，
// 让定时器直接失效，脚本才不会挂 7 秒。
global.setTimeout = () => 0;
global.clearTimeout = () => {};

const WEB_COOKIE = 'sessionid=web-session-1; uid_tt=123; passport_csrf_token=csrf-1';

function songItem(index, extra) {
  return Object.assign(
    {
      id: `track-${index}`,
      name: `歌曲${index}`,
      duration: 180000 + index,
      artists: [{ name: `歌手${index}` }],
      album: { name: `专辑${index}` },
      cover_url: `https://img.example/track-${index}.jpg`,
    },
    extra || {},
  );
}

function cardItem(id, name, extra) {
  return Object.assign(
    {
      id,
      name,
      cover_url: `https://img.example/card-${id}.jpg`,
      count_tracks: 12,
      user_id: '1001',
    },
    extra || {},
  );
}

const CASES = [
  {
    name: 'user-playlists-web-library',
    handler: 'user-playlists',
    cookie: WEB_COOKIE,
    plan: [
      {
        url: '/luna/pc/me',
        body: JSON.stringify({
          status_code: 0,
          data: { user_id: '1001', nickname: '测试用户', avatar_url: 'https://img.example/me.jpg' },
        }),
      },
      {
        url: '/luna/pc/user/playlist',
        body: JSON.stringify({
          status_code: 0,
          data: { playlists: [cardItem('pl-created', '我创建的歌单')] },
        }),
      },
      {
        url: '/luna/pc/me/collection/mixed',
        body: JSON.stringify({
          status_code: 0,
          data: {
            playlist: [cardItem('pl-liked', '我喜欢', { is_liked: true })],
            media_list: [songItem(1), songItem(2)],
          },
        }),
      },
      {
        url: '/luna/pc/me/recently-played-media',
        body: JSON.stringify({
          status_code: 0,
          data: { media_list: [songItem(3)] },
        }),
      },
    ],
  },
  {
    name: 'user-playlists-session-expired',
    handler: 'user-playlists',
    cookie: WEB_COOKIE,
    plan: [
      {
        url: '/luna/pc/me',
        status: 401,
        body: JSON.stringify({ status_code: 1000016, message: 'session expired' }),
      },
    ],
  },
  {
    name: 'user-playlists-partial-errors',
    handler: 'user-playlists',
    cookie: WEB_COOKIE,
    plan: [
      {
        url: '/luna/pc/me',
        body: JSON.stringify({
          status_code: 0,
          data: { user_id: '1001', nickname: '测试用户' },
        }),
      },
      {
        url: '/luna/pc/user/playlist',
        body: JSON.stringify({
          status_code: 0,
          data: { playlists: [cardItem('pl-created', '我创建的歌单')] },
        }),
      },
      {
        url: '/luna/pc/me/collection/mixed',
        status: 500,
        body: JSON.stringify({ status_code: 500, message: 'boom' }),
      },
      {
        url: '/luna/pc/me/recently-played-media',
        body: JSON.stringify({ status_code: 0, data: { media_list: [songItem(3)] } }),
      },
    ],
  },
  {
    name: 'playlist-tracks-web-page',
    handler: 'playlist-tracks',
    args: ['pl-created', { limit: 2, offset: 0 }],
    cookie: WEB_COOKIE,
    plan: [
      {
        url: '/luna/pc/playlist/detail',
        body: JSON.stringify({
          status_code: 0,
          data: {
            playlist: { id: 'pl-created', name: '我创建的歌单', cover_url: 'https://img.example/pl.jpg' },
            total: 3,
            has_more: true,
            next_cursor: 'cursor-2',
            media_list: [songItem(1), songItem(2)],
          },
        }),
      },
      {
        url: '/luna/pc/playlist/detail',
        body: JSON.stringify({
          status_code: 0,
          data: {
            playlist: { id: 'pl-created', name: '我创建的歌单', cover_url: 'https://img.example/pl.jpg' },
            total: 3,
            has_more: false,
            media_list: [songItem(3)],
          },
        }),
      },
    ],
  },
  {
    name: 'playlist-tracks-liked',
    handler: 'playlist-tracks',
    args: ['qishui-liked', {}],
    cookie: WEB_COOKIE,
    plan: [
      {
        url: '/luna/pc/me',
        body: JSON.stringify({
          status_code: 0,
          data: { user_id: '1001', nickname: '测试用户' },
        }),
      },
      {
        url: '/luna/pc/user/playlist',
        body: JSON.stringify({ status_code: 0, data: { playlists: [] } }),
      },
      {
        url: '/luna/pc/me/collection/mixed',
        body: JSON.stringify({
          status_code: 0,
          data: { playlist: [cardItem('pl-liked', '我喜欢', { is_liked: true })], media_list: [songItem(1)] },
        }),
      },
      {
        url: '/luna/pc/me/recently-played-media',
        body: JSON.stringify({ status_code: 0, data: { media_list: [songItem(2)] } }),
      },
    ],
  },
  {
    name: 'playlist-tracks-unknown',
    handler: 'playlist-tracks',
    args: ['pl-missing', {}],
    cookie: WEB_COOKIE,
    plan: [
      {
        url: '/luna/pc/playlist/detail',
        body: JSON.stringify({ status_code: 0, data: { total: 0, has_more: false, media_list: [] } }),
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
  return function patchedRequest(target) {
    const url = typeof target === 'string' ? target : target.toString();
    const opts = arguments[1] || {};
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
        method: opts.method || 'GET',
        headers: opts.headers || {},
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
        response.headers = { 'content-type': 'application/json' };
        const callback = arguments[2];
        callback(response);
        setImmediate(() => {
          if (scenario.body != null) response.emit('data', Buffer.from(scenario.body));
          response.emit('end');
        });
      });
    };
    return request;
  }.bind(module);
}

const originalHttpsRequest = https.request;
const originalHttpRequest = http.request;
https.request = fakeRequest(https);
http.request = fakeRequest(http);

function loadModule() {
  Object.keys(require.cache).forEach((key) => {
    if (key === MODULE_PATH || key.includes(`${path.sep}server${path.sep}qishui-api.js`)) {
      delete require.cache[key];
    }
  });
  return require(MODULE_PATH);
}

function normalize(value) {
  return JSON.parse(JSON.stringify(value));
}

function parseJson(text) {
  try {
    return JSON.parse(text);
  } catch (e) {
    return null;
  }
}

async function runCase(testCase) {
  currentPlan = (testCase.plan || []).map((entry) => ({ ...entry }));
  currentRequests = [];
  const api = loadModule();
  const cookie = testCase.cookie || '';
  const result = {};
  try {
    if (testCase.handler === 'user-playlists') {
      result.ok = true;
      result.value = await api.handleQishuiUserPlaylists(cookie);
    } else if (testCase.handler === 'playlist-tracks') {
      const args = testCase.args || [];
      result.ok = true;
      result.value = await api.handleQishuiPlaylistTracks(args[0], args[1] || {}, cookie);
    } else if (testCase.handler === 'fetch-library') {
      result.ok = true;
      result.value = await api.fetchQishuiWebLibrary(cookie);
    }
  } catch (err) {
    result.ok = false;
    result.error = String(err && err.message || err);
    if (err && err.code) result.code = String(err.code);
    if (err && err.statusCode) result.statusCode = Number(err.statusCode);
  }
  return {
    name: testCase.name,
    handler: testCase.handler,
    args: normalize(testCase.args || []),
    cookie,
    status: normalize(api.getQishuiStatus(cookie)),
    upstreams: normalize(testCase.plan || []),
    requests: normalize(currentRequests),
    result,
  };
}

async function main() {
  const check = process.argv.includes('--check');
  const rows = [];
  for (const testCase of CASES) {
    rows.push(await runCase(testCase));
  }
  const text = rows.map((row) => JSON.stringify(row)).join('\n') + '\n';
  if (check) {
    const existing = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
    if (existing === text) {
      console.log(`一致：${rows.length} 条（${FIXTURE_PATH}）`);
      return;
    }
    console.error('不一致：录制结果与 fixture 不同');
    const oldRows = existing.split('\n').filter(Boolean).map((line) => parseJson(line));
    const diffs = [];
    rows.forEach((row, index) => {
      const old = oldRows[index];
      if (JSON.stringify(old) !== JSON.stringify(row)) diffs.push(row.name);
    });
    console.error(diffs.length ? `差异用例：${diffs.join(', ')}` : '行数不同');
    process.exit(1);
  }
  fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
  console.log(`写入 ${rows.length} 条 → ${FIXTURE_PATH}`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
