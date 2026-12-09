#!/usr/bin/env node
/**
 * 录制汽水「剩余路由」的整条编排（搜索 / 推荐流 / 评论 / 歌词 / 播放地址 / 收藏动作）。
 *
 * 与 `record-qishui-library.js` 同一套手法：patch `https.request`/`http.request`，
 * 直接录真实控制器代码发出的请求；每次用例重载模块，`Date.now`/`Math.random` 固定。
 *
 * 用法：
 *   node scripts/record-qishui-extra.js --write
 *   node scripts/record-qishui-extra.js --check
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
  'qishui-extra-cases.jsonl',
);
const MODULE_PATH = path.join(REPO_ROOT, 'server', 'qishui-api.js');

const FIXED_NOW = 1735689600000;
const FIXED_RANDOM = 0.25;

Date.now = () => FIXED_NOW;
Math.random = () => FIXED_RANDOM;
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

function seoPayload(extraTrack) {
  return JSON.stringify({
    status_code: 0,
    seo_track: {
      track: Object.assign(
        {
          id: 'track-1',
          duration_ms: 180000,
          name: '歌曲1',
          artists: [{ name: '歌手1' }],
          album: { name: '专辑1', cover_url: 'https://img.example/track-1.jpg' },
          audio_info: {
            play_info_list: [
              {
                main_play_url: 'https://cdn.example/track-1.mp3',
                bitrate: 320000,
                format: 'mp3',
                size: 4000000,
                duration: 180000,
              },
            ],
          },
        },
        extraTrack || {},
      ),
    },
  });
}

const CASES = [
  {
    name: 'search-web',
    handler: 'search',
    cookie: WEB_COOKIE,
    args: ['晴天', 3, 0],
    plan: [
      {
        url: '/luna/pc/search/track',
        body: JSON.stringify({
          status_code: 0,
          data: {
            search_result: {
              result_groups: [{ data: [songItem(1), songItem(2)] }],
              next_cursor: 'c2',
              has_more: true,
            },
          },
        }),
      },
    ],
  },
  {
    name: 'search-empty-keywords',
    handler: 'search',
    cookie: WEB_COOKIE,
    args: ['   ', 8, 0],
    plan: [],
  },
  {
    name: 'feed-web',
    handler: 'feed',
    cookie: WEB_COOKIE,
    args: [4],
    plan: [
      {
        url: '/luna/feed/song-tab',
        body: JSON.stringify({ status_code: 0, data: { media_list: [songItem(1), songItem(2)] } }),
      },
    ],
  },
  {
    name: 'comments-no-login',
    handler: 'comments',
    cookie: '',
    args: ['track-1', { limit: 10, cursor: '' }],
    plan: [],
  },
  {
    name: 'comments-web',
    handler: 'comments',
    cookie: WEB_COOKIE,
    args: ['track-1', { limit: 10, cursor: '' }],
    plan: [
      {
        url: '/luna/pc/comments',
        body: JSON.stringify({
          status_code: 0,
          data: {
            comments: [
              {
                id: 'c1',
                text: '好听',
                like_count: 3,
                create_time: 1700000000,
                user: { id: 'u1', nickname: '用户', avatar_url: 'https://img.example/u1.jpg' },
              },
            ],
            total: 1,
            has_more: false,
            next_cursor: 'n2',
          },
        }),
      },
    ],
  },
  {
    name: 'lyric-seo',
    handler: 'lyric',
    cookie: '',
    args: ['track-1'],
    plan: [
      {
        url: '/luna/h5/seo_track',
        body: JSON.stringify({
          status_code: 0,
          seo_track: { track: { id: 'track-1', duration_ms: 180000, lyric_info: { lyric: '[00:01]hello' } } },
        }),
      },
    ],
  },
  {
    name: 'song-url-guest-seo',
    handler: 'song-url',
    cookie: '',
    args: [{ id: 'track-1', quality: '320k' }],
    plan: [{ url: '/luna/h5/seo_track', body: seoPayload() }],
  },
  {
    name: 'song-url-missing-id',
    handler: 'song-url',
    cookie: WEB_COOKIE,
    args: [{}],
    plan: [],
  },
  {
    name: 'like-check-empty',
    handler: 'like-check',
    cookie: WEB_COOKIE,
    args: [[]],
    plan: [],
  },
  {
    name: 'set-liked',
    handler: 'set-liked',
    cookie: WEB_COOKIE,
    args: ['track-1', true],
    plan: [
      {
        url: '/luna/pc/me/collection/media',
        body: JSON.stringify({ status_code: 0, data: {} }),
      },
    ],
  },
  {
    name: 'playlist-add-song',
    handler: 'playlist-add-song',
    cookie: WEB_COOKIE,
    args: ['qishui:pl-1', { id: 'track-2' }],
    plan: [
      {
        url: '/luna/pc/me/playlist/media/append',
        body: JSON.stringify({ status_code: 0, data: {} }),
      },
    ],
  },
];

let currentPlan = [];
let currentRequests = [];

function takeScenario(url, body) {
  const index = currentPlan.findIndex((entry) => {
    if (!url.includes(entry.url)) return false;
    if (entry.bodyIncludes != null && !String(body || '').includes(entry.bodyIncludes)) return false;
    return true;
  });
  if (index < 0) return null;
  return currentPlan.splice(index, 1)[0];
}

function fakeRequest() {
  return function patchedRequest(target) {
    const url = typeof target === 'string' ? target : target.toString();
    const opts = arguments[1] || {};
    const callback = arguments[2];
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
  const args = testCase.args || [];
  const result = {};
  try {
    if (testCase.handler === 'search') {
      result.ok = true;
      result.value = await api.handleQishuiSearch(args[0], args[1], cookie, args[2]);
    } else if (testCase.handler === 'feed') {
      result.ok = true;
      result.value = await api.handleQishuiFeed(args[0], cookie);
    } else if (testCase.handler === 'comments') {
      result.ok = true;
      result.value = await api.handleQishuiComments(args[0], args[1] || {}, cookie);
    } else if (testCase.handler === 'lyric') {
      result.ok = true;
      result.value = await api.handleQishuiLyric(args[0], cookie);
    } else if (testCase.handler === 'song-url') {
      result.ok = true;
      result.value = await api.handleQishuiSongUrl(args[0] || {}, cookie);
    } else if (testCase.handler === 'like-check') {
      result.ok = true;
      result.value = await api.handleQishuiCheckTracksLiked(args[0] || [], cookie);
    } else if (testCase.handler === 'set-liked') {
      result.ok = true;
      result.value = await api.handleQishuiSetTrackLiked(args[0], args[1], cookie);
    } else if (testCase.handler === 'playlist-add-song') {
      result.ok = true;
      result.value = await api.handleQishuiPlaylistAddSong(args[0], args[1], cookie);
    } else {
      throw new Error(`unsupported handler ${testCase.handler}`);
    }
  } catch (err) {
    result.ok = false;
    result.error = String((err && err.message) || err);
    if (err && err.code) result.code = String(err.code);
    if (err && err.statusCode) result.statusCode = Number(err.statusCode);
  }
  try {
    delete require.cache[require.resolve(MODULE_PATH)];
  } catch (e) {
    /* ignore */
  }
  return {
    name: testCase.name,
    handler: testCase.handler,
    args: normalize(args),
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
      process.exit(0);
    }
    console.error('不一致：录制结果与 fixture 不同');
    process.exit(1);
  }
  fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
  console.log(`写入 ${rows.length} 条 → ${FIXTURE_PATH}`);
}

main()
  .catch((err) => {
    console.error(err);
    process.exit(1);
  })
  .finally(() => {
    https.request = originalHttpsRequest;
    http.request = originalHttpRequest;
  });
