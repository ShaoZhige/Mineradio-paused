#!/usr/bin/env node
/**
 * 录制 Spotify 走 Web API 的 14 条 partner 路由（搜索/推荐/歌单/专辑/收藏/写操作/
 * 歌曲链接/歌词）的整条编排，产出回放 fixture。
 *
 * `spotify-api.js` 的网络最终落到 `https.request`，直接 patch 它就能录到真实控制器
 * 代码发出的请求。为了让录制走 **Web API 兜底路径**（pathfinder 的 14 条查询不在
 * 这一刀的移植范围），脚本在编译前对源码做四处单行注入：
 *
 * 1. `getSpotifyUserAccessToken()` → 固定令牌；
 * 2. `refreshSpotifyProfileInBackground()` → 直接返回（状态接口的后台刷新会打网络）；
 * 3. `getSpotifyProfile()` → 固定资料（喜欢卡与建歌单需要）；
 * 4. `withSpotifyPartner()` → 直接走 fallback（pathfinder 打桩成失败）。
 *
 * 纪律：每个用例重新编译模块；`Date.now()`/`Math.random()` 固定；只造上游应答，
 * 不造最终结果；JSON 定序后写盘。
 *
 * 用法：
 *   node scripts/record-spotify-extra.js --write
 *   node scripts/record-spotify-extra.js --check
 */

const fs = require('fs');
const path = require('path');
const http = require('http');
const https = require('https');
const Module = require('module');
const { EventEmitter } = require('events');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'spotify-extra-cases.jsonl',
);
const MODULE_PATH = path.join(REPO_ROOT, 'server', 'spotify-api.js');

const FIXED_NOW = 1735689600000;
const FIXED_RANDOM = 0.25;
const TEST_TOKEN = 'test-access-token';
const FIXED_PROFILE = {
  id: 'u1',
  display_name: 'Tester',
  images: [{ url: 'https://img.example/u1.jpg', width: 300, height: 300 }],
  uri: 'spotify:user:u1',
  external_urls: { spotify: 'https://open.spotify.com/user/u1' },
};

Date.now = () => FIXED_NOW;
Math.random = () => FIXED_RANDOM;

// 令牌文件：每个用例可按 scopes 覆盖。
const TOKEN_FILE = path.join(REPO_ROOT, '.workbuddy', 'spotify-token.json');
process.env.SPOTIFY_TOKEN_FILE = TOKEN_FILE;
process.env.SPOTIFY_MARKET = 'US';
process.env.SPOTIFY_CLIENT_ID = 'test-client-id';
process.env.SPOTIFY_CLIENT_SECRET = 'test-client-secret';

const ALL_SCOPES = [
  'user-read-private',
  'user-read-email',
  'user-library-read',
  'user-library-modify',
  'user-top-read',
  'playlist-read-private',
  'playlist-read-collaborative',
  'playlist-modify-private',
  'playlist-modify-public',
];

function writeToken(scopes) {
  fs.mkdirSync(path.dirname(TOKEN_FILE), { recursive: true });
  fs.writeFileSync(
    TOKEN_FILE,
    JSON.stringify({
      accessToken: TEST_TOKEN,
      refreshToken: 'test-refresh-token',
      tokenType: 'Bearer',
      scope: scopes.join(' '),
      expiresAt: FIXED_NOW + 3600 * 1000,
      authorizedAt: FIXED_NOW - 1000,
    }),
    'utf8',
  );
}

// ---------------------------------------------------------------- 样例数据

function track(id, name) {
  return {
    id,
    name,
    uri: `spotify:track:${id}`,
    external_urls: { spotify: `https://open.spotify.com/track/${id}` },
    duration_ms: 200000,
    explicit: false,
    popularity: 50,
    artists: [{ id: 'a1', name: '歌手A', uri: 'spotify:artist:a1' }],
    album: {
      id: 'alb1',
      name: '专辑A',
      uri: 'spotify:album:alb1',
      images: [{ url: 'https://img.example/alb1.jpg', width: 640, height: 640 }],
    },
  };
}

function playlist(id, name, ownerId, total, isPublic) {
  return {
    id,
    name,
    uri: `spotify:playlist:${id}`,
    public: !!isPublic,
    collaborative: false,
    images: [{ url: `https://img.example/${id}.jpg`, width: 300, height: 300 }],
    owner: { id: ownerId, display_name: ownerId === 'u1' ? 'Tester' : '别人' },
    external_urls: { spotify: `https://open.spotify.com/playlist/${id}` },
    tracks: { total },
  };
}

const CASES = [
  {
    name: 'search-two-pages',
    handler: 'search',
    args: ['周杰伦', 10, 0],
    plan: [
      {
        path: '/v1/search',
        body: JSON.stringify({
          tracks: { items: [track('s1', '七里香'), track('s2', '夜曲')], total: 3, next: 'next-1' },
        }),
      },
      {
        path: '/v1/search',
        urlIncludes: 'offset=2',
        body: JSON.stringify({ tracks: { items: [track('s3', '晴天')], total: 3, next: null } }),
      },
    ],
  },
  {
    name: 'recommendations-top-tracks',
    handler: 'recommendations',
    args: [10],
    plan: [
      {
        path: '/v1/me/top/tracks',
        body: JSON.stringify({ items: [track('s10', '常听一'), track('s11', '常听二')] }),
      },
    ],
  },
  {
    name: 'user-playlists-with-liked-head',
    handler: 'user-playlists',
    args: [{ limit: 300, offset: 0 }],
    plan: [
      {
        path: '/v1/me/playlists',
        urlIncludes: 'offset=0',
        body: JSON.stringify({
          items: [playlist('p1', '我的歌单', 'u1', 0, false), playlist('p2', '别人的歌单', 'u2', 0, true)],
          total: 2,
          next: null,
        }),
      },
      {
        path: '/v1/me/playlists',
        urlIncludes: 'limit=20',
        body: JSON.stringify({
          items: [playlist('p1', '我的歌单', 'u1', 12, false), playlist('p2', '别人的歌单', 'u2', 34, true)],
          total: 2,
          next: null,
        }),
      },
      {
        path: '/v1/me/tracks',
        urlIncludes: 'limit=1',
        body: JSON.stringify({ items: [{ track: track('s1', '喜欢一') }], total: 7, next: null }),
      },
    ],
  },
  {
    name: 'playlist-tracks-liked',
    handler: 'playlist-tracks',
    args: ['liked', { limit: 48, offset: 0, market: '' }],
    plan: [
      {
        path: '/v1/me/tracks',
        body: JSON.stringify({
          items: [{ track: track('s1', '喜欢一') }, { track: track('s2', '喜欢二') }],
          total: 2,
          next: null,
        }),
      },
    ],
  },
  {
    name: 'playlist-tracks-page',
    handler: 'playlist-tracks',
    args: ['p1', { limit: 48, offset: 0, market: '' }],
    plan: [
      {
        path: '/v1/playlists/p1/items',
        body: JSON.stringify({
          items: [{ item: track('s1', '第一首') }, { item: null }],
          total: 1,
          next: null,
        }),
      },
    ],
  },
  {
    name: 'playlist-tracks-scope-required',
    handler: 'playlist-tracks',
    args: ['p2', { limit: 48, offset: 0, market: '' }],
    scopes: ['user-read-private', 'user-library-read'],
    plan: [
      {
        path: '/v1/playlists/p2/items',
        status: 403,
        body: JSON.stringify({ error: { status: 403, message: 'Forbidden' } }),
      },
    ],
  },
  {
    name: 'album-detail-with-page',
    handler: 'album-detail',
    args: ['alb1', { limit: 80, market: '' }],
    plan: [
      {
        path: '/v1/albums/alb1',
        body: JSON.stringify({
          id: 'alb1',
          name: '专辑A',
          uri: 'spotify:album:alb1',
          artists: [{ id: 'a1', name: '歌手A', uri: 'spotify:artist:a1' }],
          images: [{ url: 'https://img.example/alb1.jpg', width: 640, height: 640 }],
          release_date: '2020-01-01',
          total_tracks: 3,
          external_urls: { spotify: 'https://open.spotify.com/album/alb1' },
          tracks: { items: [track('s1', '第一首'), track('s2', '第二首')], next: 'next-1' },
        }),
      },
      {
        path: '/v1/albums/alb1/tracks',
        body: JSON.stringify({ items: [track('s3', '第三首')], next: null }),
      },
    ],
  },
  {
    name: 'library-check-tracks',
    handler: 'library-check',
    args: ['track', ['s1', 's2']],
    plan: [{ path: '/v1/me/library/contains', body: '[true,false]' }],
  },
  {
    name: 'library-set-track',
    handler: 'library-set',
    args: ['track', { id: 's1' }, true],
    plan: [{ path: '/v1/me/library', method: 'PUT', body: '' }],
  },
  {
    name: 'library-set-album-remove',
    handler: 'library-set',
    args: ['album', { id: 'alb9' }, false],
    plan: [{ path: '/v1/me/library', method: 'DELETE', body: '' }],
  },
  {
    name: 'playlist-add-song',
    handler: 'playlist-add-song',
    args: ['p1', { id: 's9' }],
    plan: [
      {
        path: '/v1/playlists/p1/items',
        method: 'POST',
        body: JSON.stringify({ snapshot_id: 'snap-1' }),
      },
    ],
  },
  {
    name: 'playlist-create',
    handler: 'playlist-create',
    args: ['新歌单', { public: false, description: '' }],
    plan: [
      {
        path: '/v1/me/playlists',
        method: 'POST',
        body: JSON.stringify(playlist('new1', '新歌单', 'u1', 0, false)),
      },
    ],
  },
  {
    name: 'song-url-metadata-only',
    handler: 'song-url',
    args: [{ id: 's1' }],
    plan: [],
  },
  {
    name: 'lyric-without-partner',
    handler: 'lyric',
    args: ['s1'],
    plan: [],
  },
];

// ---------------------------------------------------------------- 源码注入

function patchSource(text) {
  const patches = [
    ['async function getSpotifyUserAccessToken(opts) {', `async function getSpotifyUserAccessToken() { return '${TEST_TOKEN}';`],
    ['function refreshSpotifyProfileInBackground() {', 'async function refreshSpotifyProfileInBackground() { return;'],
    [
      'async function getSpotifyProfile(options) {',
      `async function getSpotifyProfile(options) { return ${JSON.stringify(FIXED_PROFILE)};`,
    ],
    [
      'async function withSpotifyPartner(where, partnerCall, fallbackCall) {',
      'async function withSpotifyPartner(where, partnerCall, fallbackCall) { return await fallbackCall();',
    ],
  ];
  for (const [needle, replacement] of patches) {
    if (!text.includes(needle)) {
      throw new Error(`spotify-api.js 缺少注入锚点：${needle}`);
    }
    text = text.replace(needle, replacement);
  }
  return text;
}

function loadPatchedModule(scopes) {
  writeToken(scopes || ALL_SCOPES);
  Object.keys(require.cache).forEach((key) => {
    if (key.includes(`${path.sep}server${path.sep}`) || key === MODULE_PATH) delete require.cache[key];
  });
  const source = patchSource(fs.readFileSync(MODULE_PATH, 'utf8'));
  const mod = new Module(MODULE_PATH, module);
  mod.filename = MODULE_PATH;
  mod.paths = Module._nodeModulePaths(path.dirname(MODULE_PATH));
  mod._compile(source, MODULE_PATH);
  return mod.exports;
}

// ---------------------------------------------------------------- 网络桩

let currentPlan = [];
let currentRequests = [];

function takeScenario(url, method, body) {
  for (let i = 0; i < currentPlan.length; i += 1) {
    const scenario = currentPlan[i];
    if (scenario.path && !url.includes(scenario.path)) continue;
    if (scenario.method && String(method).toUpperCase() !== scenario.method) continue;
    if (scenario.urlIncludes && !url.includes(scenario.urlIncludes)) continue;
    if (scenario.bodyIncludes && !String(body || '').includes(scenario.bodyIncludes)) continue;
    return currentPlan.splice(i, 1)[0];
  }
  return null;
}

function fakeRequest(module) {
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
      const method = String(opts.method || 'GET').toUpperCase();
      currentRequests.push({ url, method, headers: opts.headers || {}, body: body || null });
      const scenario = takeScenario(url, method, body);
      if (!scenario) {
        request.emit('error', new Error(`no scenario for ${method} ${url}`));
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

https.request = fakeRequest(https);
http.request = fakeRequest(http);

function normalize(value) {
  return JSON.parse(JSON.stringify(value));
}

function addArgs(args) {
  return args.map((arg) => normalize(arg));
}

async function runCase(testCase) {
  currentPlan = (testCase.plan || []).map((entry) => ({ ...entry }));
  currentRequests = [];
  const api = loadPatchedModule(testCase.scopes);
  const args = testCase.args || [];
  const result = {};
  try {
    const value = await (async () => {
      switch (testCase.handler) {
        case 'search':
          return api.handleSpotifySearch(args[0], args[1], args[2]);
        case 'recommendations':
          return api.handleSpotifyRecommendations(args[0]);
        case 'user-playlists':
          return api.handleSpotifyUserPlaylists(args[0] || {});
        case 'playlist-tracks':
          return api.handleSpotifyPlaylistTracks(args[0], args[1] || {});
        case 'album-detail':
          return api.handleSpotifyAlbumDetail(args[0], args[1] || {});
        case 'library-check':
          return api.handleSpotifyLibraryCheck(args[0], args[1]);
        case 'library-set':
          return api.handleSpotifyLibrarySet(args[0], args[1], args[2]);
        case 'playlist-add-song':
          return api.handleSpotifyPlaylistAddSong(args[0], args[1]);
        case 'playlist-create':
          return api.handleSpotifyCreatePlaylist(args[0], args[1] || {});
        case 'song-url':
          return api.handleSpotifySongUrl(args[0]);
        case 'lyric':
          return api.handleSpotifyLyric(args[0]);
        default:
          throw new Error(`unknown handler ${testCase.handler}`);
      }
    })();
    result.ok = true;
    result.value = value;
  } catch (err) {
    result.ok = false;
    result.error = String((err && err.message) || err);
    if (err && err.code) result.code = String(err.code);
    if (err && err.statusCode) result.statusCode = Number(err.statusCode);
    if (err && Array.isArray(err.missingScopes)) result.missingScopes = err.missingScopes;
  }
  return {
    name: testCase.name,
    handler: testCase.handler,
    args: addArgs(args),
    scopes: testCase.scopes || ALL_SCOPES,
    status: normalize(await api.handleSpotifyStatus()),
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
    const oldRows = existing.split('\n').filter(Boolean).map((line) => JSON.parse(line));
    const diffs = [];
    rows.forEach((row, index) => {
      if (JSON.stringify(oldRows[index]) !== JSON.stringify(row)) diffs.push(row.name);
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
