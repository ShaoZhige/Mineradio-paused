#!/usr/bin/env node
/**
 * 录制 QQ 曲库四路由（`/api/qq/user/playlists`、`/api/qq/playlist/tracks`、
 * `/api/qq/artist/detail`、`/api/qq/album/detail`）的编排与上游请求。
 *
 * 产出两份 fixture：
 * - `crates/mineradio-core/tests/fixtures/qq-playlist-cases.jsonl`
 *   （`handleQQUserPlaylists` / `handleQQPlaylistTracks` / `handleQQLikedPlaylistTracks`）
 * - `crates/mineradio-core/tests/fixtures/qq-artist-album-cases.jsonl`
 *   （国内站旧接口：`handleQQAlbumDetail` / `handleQQArtistDetail`）
 *
 * 夹具形状：每个 case 记录「登录信息 → 上游桩 → 实际请求 → 结果」。
 * 登录用桩（`getQQLoginInfo` 被替换），因为真实的资料/VIP 探测与本刀无关。
 *
 * 用法：
 *   node scripts/record-qq-playlist.js --write|--check
 */

const fs = require('fs');
const path = require('path');
const { extractSourceFunction } = require('./lib/extract-source-function');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const FIXTURE_DIR = path.join(REPO_ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures');
const PLAYLIST_FIXTURE = path.join(FIXTURE_DIR, 'qq-playlist-cases.jsonl');
const DETAIL_FIXTURE = path.join(FIXTURE_DIR, 'qq-artist-album-cases.jsonl');
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const COMMON_FUNCTIONS = [
  'decodeQQCookieValue',
  'qqAlbumCover',
  'qqSingerAvatar',
  'mapQQArtists',
  'mapQQTrack',
  'mapQQPlaylistTrack',
  'mapQQSmartSong',
  'isQQLikedPlaylistId',
  'isQQFavoritePlaylist',
  'isQzoneBackgroundPlaylist',
  'mapQQPlaylist',
  'qqLikedPlaylistUserKey',
  'getCachedQQLikedPlaylistCover',
  'rememberQQLikedPlaylistCover',
  'clearQQLikedPlaylistCoverCache',
];

const PLAYLIST_FUNCTIONS = [
  ...COMMON_FUNCTIONS,
  'fetchQQCreatedPlaylists',
  'fetchQQCollectedPlaylists',
  'fetchQQLikedPlaylistPage',
  'buildQQLikedPlaylistCard',
  'getQQLikedPlaylistCard',
  'handleQQLikedPlaylistTracks',
  'handleQQUserPlaylists',
  'handleQQPlaylistTracks',
];

const DETAIL_FUNCTIONS = [
  ...COMMON_FUNCTIONS,
  'handleQQArtistDetail',
  'handleQQAlbumDetail',
];

/** `[QQUserPlaylists]` 的路由常量在 server.js 里是模块级 const，录制时照抄。 */
const PREAMBLE = (extra) => `
const UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36';
const QQ_HEADERS = { Referer: 'https://y.qq.com/', 'User-Agent': UA };
const QQ_MUSICU_URL = 'https://u.y.qq.com/cgi-bin/musicu.fcg';

const QQ_LIKED_PLAYLIST_ID = 'liked';
const QQ_LIKED_DIRID = 201;
const QQ_LIKED_PLAYLIST_NAME = 'QQ 音乐·我的喜欢';
const QQ_LIKED_PLAYLIST_COVER = 'https://y.gtimg.cn/mediastyle/global/img/cover_like.png';
const QQ_LIKED_AUTH_MESSAGE = 'QQ 音乐“我的喜欢”需要完整 QQ 音乐授权。请重新打开官方 QQ 音乐登录窗口，等待进入播放器页后再关闭。';
const QQ_PLAYLIST_SYNC_PAGE_SIZE = 200;
const QQ_PLAYLIST_SYNC_MAX_PAGES = 25;
const qqLikedPlaylistCoverByUser = new Map();

let qqCookie = '';
let __script = null;
let __log = [];
let __login = null;

function __setEnv(cfg) {
  __script = cfg || null;
  __log = [];
}
function __takeLog() { return __log.slice(); }

function __setLogin(info) { __login = info || null; }
function __getLogin() { return __login; }

function __takeCoverCache() {
  const out = {};
  for (const [k, v] of qqLikedPlaylistCoverByUser.entries()) out[k] = v;
  return out;
}
function __resetCoverCache(initial) {
  qqLikedPlaylistCoverByUser.clear();
  for (const [k, v] of Object.entries(initial || {})) qqLikedPlaylistCoverByUser.set(k, v);
}

/** 登录信息桩：真实实现会打资料/VIP 两趟网，本刀不需要。 */
async function getQQLoginInfo() { return __login; }

function __route(url, body) {
  const parsed = new URL(url);
  const p = parsed.searchParams;
  if (/fcg_user_created_diss/.test(url)) return 'created:' + (p.get('sin') || '0');
  if (/fcg_get_profile_order_asset/.test(url)) return 'collected:' + (p.get('sin') || '0');
  if (/fcg_ucc_getcdinfo_byids_cp/.test(url)) return 'playlist:' + (p.get('disstid') || '');
  if (/fcg_v8_album_info_cp/.test(url)) return 'album:' + (p.get('albummid') || '');
  if (/musicu\\.fcg/.test(url)) {
    try {
      const payload = JSON.parse(body);
      const block = payload && (payload.req_0 || payload.singer) || {};
      const param = block.param || {};
      if (block.method === 'CgiGetDiss') return 'liked:' + (param.song_begin || 0);
      if (block.method === 'get_singer_detail_info') return 'artist:' + (param.singermid || '');
      return 'musicu:' + (block.module || '?');
    } catch (_) {
      return 'musicu:?';
    }
  }
  return 'unknown';
}

function __record(targetUrl, opts, body) {
  const headers = {};
  for (const key of Object.keys(opts.headers || {})) headers[key] = String(opts.headers[key]);
  return {
    route: __route(targetUrl, body),
    url: targetUrl,
    method: opts.method || 'GET',
    headers,
    body: body === undefined ? null : body,
  };
}

async function requestText(targetUrl, opts, body) {
  opts = opts || {};
  const entry = __record(targetUrl, opts, body);
  __log.push(entry);
  const plan = __script && __script[entry.route];
  if (!plan) throw new Error('no script for ' + entry.route);
  if (plan.error) throw new Error(plan.error);
  const status = Number(plan.status) || 0;
  if (status >= 400) throw new Error('HTTP ' + status);
  return plan.text === undefined ? '' : plan.text;
}

/** 照抄服务端：剥 JSONP 再解析。 */
function parseJSONText(text) {
  const raw = String(text || '').trim();
  const json = raw.replace(/^callback\\(([\\s\\S]*)\\);?$/, '$1');
  return JSON.parse(json);
}

/** 照抄服务端：GET 拼参，opts.cookie === false 不带 Cookie。 */
async function qqGetJSON(targetUrl, params, opts) {
  opts = opts || {};
  const u = new URL(targetUrl);
  Object.keys(params || {}).forEach(k => {
    if (params[k] != null) u.searchParams.set(k, String(params[k]));
  });
  const headers = { ...QQ_HEADERS, ...(opts.headers || {}) };
  if (opts.cookie !== false && qqCookie) headers.Cookie = qqCookie;
  const text = await requestText(u.toString(), { headers });
  return parseJSONText(text);
}

/** 照抄服务端：POST musicu，opts.cookie 时带 Cookie，回 JSONP 也剥。 */
async function qqMusicRequest(payload, opts) {
  opts = opts || {};
  const body = JSON.stringify(payload);
  const headers = {
    ...QQ_HEADERS,
    'Content-Type': 'application/json;charset=UTF-8',
    'Content-Length': Buffer.byteLength(body),
  };
  if (opts.cookie && qqCookie) headers.Cookie = qqCookie;
  const text = await requestText(QQ_MUSICU_URL, { method: 'POST', headers, timeoutMs: opts.timeoutMs }, body);
  return parseJSONText(text);
}
${extra || ''}
`;

function loadProbe(extraPreamble, functions) {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = functions.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-qq-playlist-${process.pid}.js`);
  const tail = [
    'Object.assign(module.exports, {',
    extraPreamble && extraPreamble.exports.length ? extraPreamble.exports.join(', ') + ',' : '',
    '__setEnv, __takeLog, __setLogin, __getLogin, __takeCoverCache, __resetCoverCache, __route,',
    '});',
  ]
    .filter(Boolean)
    .join('\n');
  fs.writeFileSync(temp, `${PREAMBLE(extraPreamble ? extraPreamble.code : '')}\n\n${pieces.join('\n\n')}\n\n${tail}`, 'utf8');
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

function textOf(plan) {
  if (!plan) return { text: '' };
  if (plan.error) return { text: '', error: plan.error };
  const status = Number(plan.status) || 0;
  if (plan.text !== undefined) return { text: plan.text, status };
  return { text: JSON.stringify(plan.json === undefined ? {} : plan.json), status };
}

function upstreamText(upstreams) {
  const out = {};
  for (const [key, plan] of Object.entries(upstreams || {})) out[key] = textOf(plan);
  return out;
}

/** 一条 songlist 条目：`mapQQPlaylistTrack` 的输入形状（songid/songmid/singer/album）。 */
function track(mid, overrides = {}) {
  const id = 100000 + Number(String(mid).replace(/\D/g, '') || 0);
  return {
    id,
    songid: id,
    mid,
    songmid: mid,
    name: `歌曲 ${mid}`,
    singer: [{ id: 500, mid: `s${mid}`, name: `歌手 ${mid}` }],
    album: { mid: `a${mid}`, name: `专辑 ${mid}` },
    interval: 245,
    file: { media_mid: `m${mid}` },
    pay: { pay_play: 0 },
    ...overrides,
  };
}

/** 登录信息形状：`handleQQUserPlaylists` 只吃这几个字段。 */
const LOGIN_OK = {
  provider: 'qq',
  loggedIn: true,
  userId: '123456',
  nickname: '测试用户',
  hasCookie: true,
  playbackKeyReady: true,
};

function playlistBody(rows) {
  return { data: { disslist: rows } };
}

function collectedBody(rows) {
  return { data: { cdlist: rows } };
}

function likedBody(overrides = {}) {
  return {
    code: 0,
    req_0: {
      code: 0,
      data: {
        total_song_num: 2,
        songlist_size: 2,
        hasmore: 0,
        dirinfo: { dirid: 201, name: '我的喜欢' },
        songlist: [track('00a'), track('00b')],
        ...overrides,
      },
    },
  };
}

function albumBody(overrides = {}) {
  return {
    data: {
      id: 77,
      name: '专辑原名',
      title: '专辑标题',
      singername: '专辑歌手',
      aDate: '2020-01-02',
      total_song_num: 3,
      list: [
        track('10a'),
        track('10b', { name: '' }),
        track('10c', { albummid: 'other', albumname: '别的专辑', interval: 300 }),
      ],
      ...overrides,
    },
  };
}

function artistBody(overrides = {}) {
  return {
    code: 0,
    singer: {
      code: 0,
      data: {
        singer_info: { id: 9, mid: 'S1', name: '歌手甲', fans: 12, pic: '' },
        total_song: 3,
        total_album: 2,
        total_mv: 1,
        songlist: [
          { track_info: track('20a') },
          { songInfo: track('20b', { singer: [{ mid: 'S1', name: '歌手甲' }] }) },
          { songinfo: {} },
        ],
        ...overrides,
      },
    },
  };
}

// —— 逐个 case 调用录制 ------------------------------------------------------

async function runPlaylistCase(probe, name, { handler, args, login, coverCache, upstreams }) {
  probe.__resetCoverCache(coverCache || {});
  probe.__setLogin(login === null ? null : login || LOGIN_OK);
  const env = upstreamText(upstreams);
  probe.__setEnv(env);
  let result;
  try {
    const value = await probe[handler](...args);
    result = { ok: true, value };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  }
  return {
    name,
    handler,
    args,
    login: login === null ? null : login || LOGIN_OK,
    coverCache: coverCache || {},
    upstreams: env,
    requests: probe.__takeLog(),
    coverCacheAfter: probe.__takeCoverCache(),
    result,
  };
}

async function buildPlaylistCases(probe) {
  const cases = [];
  const add = async (name, env) => { cases.push(await runPlaylistCase(probe, name, env)); };

  // —— user/playlists
  await add('未登录：零请求', { handler: 'handleQQUserPlaylists', args: [], login: { provider: 'qq', loggedIn: false } });

  await add('登录：created 2 条 + collected 1 条 + liked 卡', {
    handler: 'handleQQUserPlaylists',
    args: [],
    upstreams: {
      'created:0': {
        json: playlistBody([
          { dissid: 111, diss_name: '自建一', diss_cover: 'c1', song_cnt: 3, listen_num: 9, hostname: '我' },
          { dissid: 222, dirid: 201, diss_name: '我喜欢', diss_cover: 'c2', song_cnt: 5 },
        ]),
      },
      'collected:0': {
        json: collectedBody([{ tid: 333, diss_name: '收藏一', logo: 'c3', song_cnt: 2 }]),
      },
      'liked:0': { json: likedBody() },
    },
  });

  await add('created 抛错：只保留 collected + liked', {
    handler: 'handleQQUserPlaylists',
    args: [],
    upstreams: {
      'created:0': { error: 'Request timeout' },
      'collected:0': { json: collectedBody([{ tid: 333, diss_name: '收藏一' }]) },
      'liked:0': { json: likedBody() },
    },
  });

  await add('没有 playbackKey：liked 卡警告，不请求 liked 上游', {
    handler: 'handleQQUserPlaylists',
    args: [],
    login: { ...LOGIN_OK, playbackKeyReady: false },
    upstreams: {
      'created:0': { json: playlistBody([{ dissid: 111, diss_name: '自建一' }]) },
      'collected:0': { json: collectedBody([]) },
    },
  });

  await add('liked 上游抛错：卡带 QQ_LIKED_SYNC_FAILED 警告', {
    handler: 'handleQQUserPlaylists',
    args: [],
    upstreams: {
      'created:0': { json: playlistBody([]) },
      'collected:0': { json: collectedBody([]) },
      'liked:0': { error: 'HTTP 502' },
    },
  });

  await add('created 超过 200：翻第二页', {
    handler: 'handleQQUserPlaylists',
    args: [],
    upstreams: {
      'created:0': { json: playlistBody(Array.from({ length: 200 }, (_, i) => ({ dissid: 5000 + i, diss_name: `第${i}张` }))) },
      'created:200': { json: playlistBody([{ dissid: 6100, diss_name: '第二页' }]) },
      'collected:0': { json: collectedBody([]) },
      'liked:0': { json: likedBody() },
    },
  });

  // —— playlist/tracks
  await add('未登录：零请求', {
    handler: 'handleQQPlaylistTracks',
    args: ['111', { limit: '', offset: '0' }],
    login: { provider: 'qq', loggedIn: false },
  });

  await add('缺 id：Missing QQ playlist id', {
    handler: 'handleQQPlaylistTracks',
    args: ['   ', { limit: '10', offset: '0' }],
  });

  await add('普通歌单：limit 2 offset 1 切片', {
    handler: 'handleQQPlaylistTracks',
    args: ['111', { limit: '2', offset: '1' }],
    upstreams: {
      'playlist:111': {
        json: {
          cdlist: [{
            dissname: '歌单名',
            logo: 'cover',
            total_song_num: 5,
            songlist: [track('30a'), track('30b', { name: '' }), track('30c'), track('30d'), track('30e')],
          }],
        },
      },
    },
  });

  await add('普通歌单：无 limit 回全量，hasMore false', {
    handler: 'handleQQPlaylistTracks',
    args: ['111', { limit: '', offset: '0' }],
    upstreams: {
      'playlist:111': {
        json: { cdlist: [{ dissname: '歌单名', songlist: [track('31a'), track('31b')] }] },
      },
    },
  });

  await add('普通歌单：上游抛错 → 抛给路由（500）', {
    handler: 'handleQQPlaylistTracks',
    args: ['111', { limit: '', offset: '0' }],
    upstreams: { 'playlist:111': { status: 502, text: '' } },
  });

  await add('liked：走 CgiGetDiss，cover 用第一首', {
    handler: 'handleQQPlaylistTracks',
    args: ['liked', { limit: '2', offset: '0' }],
    upstreams: { 'liked:0': { json: likedBody() } },
  });

  await add('liked：1000 → REQUIRES_PLAYBACK_LOGIN', {
    handler: 'handleQQPlaylistTracks',
    args: ['201', { limit: '', offset: '0' }],
    upstreams: { 'liked:0': { json: { code: 1000, req_0: { code: 1000, data: {} } } } },
  });

  await add('liked：无 playbackKey 早退', {
    handler: 'handleQQPlaylistTracks',
    args: ['liked', { limit: '', offset: '0' }],
    login: { ...LOGIN_OK, playbackKeyReady: false },
    upstreams: {},
  });

  return cases;
}

async function runDetailCase(probe, name, { handler, args, upstreams }) {
  const env = upstreamText(upstreams);
  probe.__setEnv(env);
  let result;
  try {
    const value = await probe[handler](...args);
    result = { ok: true, value };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  }
  return {
    name,
    handler,
    args,
    upstreams: env,
    requests: probe.__takeLog(),
    result,
  };
}

async function buildDetailCases(probe) {
  const cases = [];
  const add = async (name, env) => { cases.push(await runDetailCase(probe, name, env)); };

  await add('album：正常三首，缺 name 的被过滤', {
    handler: 'handleQQAlbumDetail',
    args: ['A1', 80],
    upstreams: { 'album:A1': { json: albumBody() } },
  });

  await add('album：回 JSONP', {
    handler: 'handleQQAlbumDetail',
    args: ['A1', 2],
    upstreams: { 'album:A1': { text: 'callback(' + JSON.stringify(albumBody()) + ');' } },
  });

  await add('album：data 为空', {
    handler: 'handleQQAlbumDetail',
    args: ['A1', 80],
    upstreams: { 'album:A1': { json: {} } },
  });

  await add('album：缺 mid', {
    handler: 'handleQQAlbumDetail',
    args: ['', 80],
  });

  await add('album：limit 夹到 [10,120]', {
    handler: 'handleQQAlbumDetail',
    args: ['A1', 3],
    upstreams: { 'album:A1': { json: albumBody() } },
  });

  await add('artist：正常，songlist 三种形状', {
    handler: 'handleQQArtistDetail',
    args: ['S1', 36],
    upstreams: { 'artist:S1': { json: artistBody() } },
  });

  await add('artist：singer.code 非 0', {
    handler: 'handleQQArtistDetail',
    args: ['S1', 36],
    upstreams: { 'artist:S1': { json: { code: 0, singer: { code: 1000, message: '需要登录' } } } },
  });

  await add('artist：缺 mid', {
    handler: 'handleQQArtistDetail',
    args: ['  ', 36],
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
    console.error('用法: node scripts/record-qq-playlist.js --write|--check');
    process.exit(2);
  }
  const playlistProbe = loadProbe(
    {
      code: '',
      exports: [
        'handleQQUserPlaylists',
        'handleQQPlaylistTracks',
        'handleQQLikedPlaylistTracks',
        'handleQQAlbumDetail',
        'handleQQArtistDetail',
      ],
    },
    [...new Set([...PLAYLIST_FUNCTIONS, ...DETAIL_FUNCTIONS])],
  );
  const playlistCases = await buildPlaylistCases(playlistProbe);
  const detailCases = await buildDetailCases(playlistProbe);

  for (const [label, fixturePath, cases] of [
    ['qq-playlist', PLAYLIST_FIXTURE, playlistCases],
    ['qq-artist-album', DETAIL_FIXTURE, detailCases],
  ]) {
    const next = serialize(cases);
    if (write) {
      fs.mkdirSync(path.dirname(fixturePath), { recursive: true });
      fs.writeFileSync(fixturePath, next, 'utf8');
      console.log(`[${label}] 写入 ${cases.length} 条 → ${path.relative(REPO_ROOT, fixturePath)}`);
      continue;
    }
    if (!fs.existsSync(fixturePath)) {
      console.error(`[${label}] fixture 不存在，先跑 --write`);
      process.exit(1);
    }
    const actual = fs.readFileSync(fixturePath, 'utf8');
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
      console.error(`[${label}] fixture 与 JS 行为不一致（第 ${index + 1} 行）`);
      console.error('  fixture: ' + String(actualLines[index] || '').slice(0, 240));
      console.error('  js     : ' + String(nextLines[index] || '').slice(0, 240));
      process.exit(1);
    }
    console.log(`[${label}] ${cases.length} 条一致`);
  }
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
