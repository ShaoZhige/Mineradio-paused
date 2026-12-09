#!/usr/bin/env node
/**
 * 录制酷狗「推荐 / 喜欢 / 加歌」编排（`handleKugouGuessLike`、`handleKugouLikeCheck`、
 * `handleKugouLikeToggle`、`handleKugouPlaylistAddSong`），产出回放 fixture。
 *
 * 和 `record-kugou-library.js` 一样 patch `https.request`：录到的是真实控制器的请求，
 * 网关签名、参数顺序、Cookie 头都会被逐字段固定下来。
 *
 * 用法：
 *   node scripts/record-kugou-social.js --write
 *   node scripts/record-kugou-social.js --check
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
  'kugou-social-cases.jsonl',
);
const MODULE_PATH = path.join(REPO_ROOT, 'server', 'kugou-api.js');

const FIXED_NOW = 1735689600000;
const FIXED_RANDOM = 0.25;
Date.now = () => FIXED_NOW;
Math.random = () => FIXED_RANDOM;

const COOKIE = 'userid=1234567; token=kugou-token; mid=kugou-mid-1; dfid=kugou-dfid-1';

const LISTS = {
  status: 1,
  data: {
    info: {
      love: [
        {
          name: '我喜欢',
          list_create_listid: '4321',
          global_collection_id: 'collection_1_2_4321_4',
        },
      ],
    },
  },
};

const TRACKS = {
  status: 1,
  data: {
    info: [{ hash: 'H2', filename: '歌手 - 歌曲', name: '歌曲', duration: 180 }],
    total: 1,
  },
};

const FM = {
  status: 1,
  data: {
    info: [
      { SongName: '推荐一', FileHash: 'FMH1', SingerName: '歌手甲', Duration: 200, AlbumID: 9 },
      { SongName: '推荐二', FileHash: 'FMH2', SingerName: '歌手乙', Duration: 210, AlbumID: 10 },
    ],
  },
};

const ADD_OK = { status: 1, error_code: 0, data: { listid: '4321' } };
const DELETE_OK = { status: 1, error_code: 0 };

function respond(route, body) {
  const text = JSON.stringify(body);
  return { statusCode: 200, headers: { 'content-type': 'application/json' }, text };
}

function routeFor(url) {
  if (url.includes('/v1/app_song_list_offset')) return 'fm';
  if (url.includes('/v7/get_all_list')) return 'lists';
  if (url.includes('/v6/add_song')) return 'add';
  if (url.includes('/v4/delete_songs')) return 'delete';
  if (url.includes('/v4/get_list_all_file')) return 'tracks';
  if (url.includes('cloudlist.service.kugou.com') && url.includes('getcdinfo')) return 'tracks';
  if (url.includes('/v2/get_res_privilege')) return 'vip';
  return 'unknown';
}

function responses(route, scope) {
  switch (route) {
    case 'fm':
      return scope.fmEmpty ? { status: 1, data: { info: [] } } : FM;
    case 'lists':
      return scope.emptyLists ? { status: 1, data: { info: { love: [] } } } : LISTS;
    case 'tracks':
      return scope.emptyTracks ? { status: 1, data: { info: [], total: 0 } } : TRACKS;
    case 'add':
      return ADD_OK;
    case 'delete':
      return DELETE_OK;
    case 'vip':
      return { status: 1, data: {} };
    default:
      return { status: 1 };
  }
}

function installHttpsPatch(state, scope) {
  const original = https.request;
  https.request = function (first, second, third) {
    let target = first;
    let opts = {};
    let callback;
    if (typeof second === 'function') {
      callback = second;
    } else if (second && typeof second === 'object') {
      opts = second;
      if (typeof third === 'function') callback = third;
    }
    const url = typeof target === 'string'
      ? target
      : `${target.protocol}//${target.host}${target.pathname || ''}${target.search || ''}`;
    const route = routeFor(url);
    state.requests.push({
      route,
      url,
      method: opts.method || 'GET',
      headers: opts.headers || {},
      body: '',
    });
    const req = new EventEmitter();
    req.write = (chunk) => {
      if (chunk) state.bodies.push(String(chunk));
      return true;
    };
    req.setTimeout = () => req;
    req.end = (chunk) => {
      if (chunk) state.bodies.push(String(chunk));
      const call = state.requests[state.requests.length - 1];
      call.body = state.bodies[state.bodies.length - 1] || '';
      state.bodies = [];
      const res = new EventEmitter();
      const payload = respond(route, responses(route, scope));
      res.statusCode = payload.statusCode;
      res.statusMessage = 'OK';
      res.headers = payload.headers;
      res.setEncoding = () => {};
      process.nextTick(() => {
        if (typeof callback === 'function') callback(res);
        req.emit('response', res);
        res.emit('data', Buffer.from(payload.text));
        res.emit('end');
      });
      return req;
    };
    return req;
  };
  return () => {
    https.request = original;
  };
}

function loadModule() {
  for (const key of Object.keys(require.cache)) {
    if (key.includes(`${path.sep}server${path.sep}`)) delete require.cache[key];
  }
  return require(MODULE_PATH);
}

function song(hash) {
  return { name: `歌曲${hash}`, hash, albumId: '9', mixsongid: '12345', duration: 200 };
}

async function cases() {
  return [
    {
      name: 'guess_like_success',
      handler: 'guess_like',
      args: { limit: 8 },
      cookie: COOKIE,
      scope: {},
      run: async (api) => api.handleKugouGuessLike(COOKIE, 8),
    },
    {
      name: 'guess_like_empty',
      handler: 'guess_like',
      args: { limit: 8 },
      cookie: COOKIE,
      scope: { fmEmpty: true },
      run: async (api) => api.handleKugouGuessLike(COOKIE, 8),
    },
    {
      name: 'like_check_no_hashes',
      handler: 'like_check',
      args: { hashes: '' },
      cookie: COOKIE,
      scope: {},
      run: async (api) => api.handleKugouLikeCheck({ hashes: '' }, COOKIE),
    },
    {
      name: 'like_check_no_auth',
      handler: 'like_check',
      args: { hashes: 'H2,H3' },
      cookie: '',
      scope: {},
      run: async (api) => api.handleKugouLikeCheck({ hashes: 'H2,H3' }, ''),
    },
    {
      name: 'like_check_hit',
      handler: 'like_check',
      args: { hashes: 'H2' },
      cookie: COOKIE,
      scope: {},
      run: async (api) => api.handleKugouLikeCheck({ hashes: 'H2' }, COOKIE),
    },
    {
      name: 'add_song_ok',
      handler: 'add_song',
      args: { pid: '999', song: song('NEW1') },
      cookie: COOKIE,
      scope: {},
      run: async (api) => api.handleKugouPlaylistAddSong('999', song('NEW1'), COOKIE),
    },
    {
      name: 'add_song_no_favorite_list',
      handler: 'add_song',
      args: { pid: '', song: song('NEW2') },
      cookie: COOKIE,
      scope: { emptyLists: true },
      run: async (api) => api.handleKugouPlaylistAddSong('', song('NEW2'), COOKIE),
    },
    {
      name: 'remove_song_not_in_list',
      handler: 'like',
      args: { like: false, song: song('MISSING') },
      cookie: COOKIE,
      scope: { emptyTracks: true },
      run: async (api) => api.handleKugouLikeToggle(song('MISSING'), false, COOKIE),
    },
  ];
}

async function record() {
  const rows = [];
  for (const testCase of await cases()) {
    const state = { requests: [], bodies: [] };
    const restore = installHttpsPatch(state, testCase.scope || {});
    const api = loadModule();
    let result;
    let error = '';
    try {
      result = await testCase.run(api);
    } catch (err) {
      error = err.message;
    } finally {
      restore();
    }
    rows.push({
      name: testCase.name,
      handler: testCase.handler,
      args: testCase.args,
      cookie: testCase.cookie,
      now: FIXED_NOW,
      requests: state.requests,
      result: error ? { ok: false, error } : { ok: true, value: result },
    });
  }
  return rows;
}

function render(rows) {
  return rows.map((row) => JSON.stringify(row)).join('\n') + '\n';
}

async function main() {
  const checkMode = process.argv.includes('--check');
  const rows = await record();
  const text = render(rows);
  if (checkMode) {
    const previous = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
    if (previous !== text) {
      console.error('fixture 漂移：重跑 --write 并检查差异');
      process.exit(1);
    }
    console.log(`[kugou-social] ${rows.length} 条用例一致`);
    return;
  }
  fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
  fs.writeFileSync(FIXTURE_PATH, text);
  console.log(`[kugou-social] 已写入 ${rows.length} 条 → ${path.relative(REPO_ROOT, FIXTURE_PATH)}`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
