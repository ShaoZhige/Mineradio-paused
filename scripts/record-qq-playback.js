#!/usr/bin/env node
/**
 * 录制 QQ 播放三条路由（`/api/qq/song/url`、`/api/qq/lyric`、`/api/qq/song/comments`）
 * 的编排与上游请求。
 *
 * 做法与 `record-qq-playlist.js` 相同：把 `server.js` 里那几个函数抠出来，拼一个
 * 带桩的模块，按用例喂「上游应答 / 探针结果」，记录「实际发出的请求」与「返回值」。
 *
 * 与别的录制器不同的是 **probe**：`handleQQSongUrl` 会拿候选 URL 去做 Range 探测，
 * 真实探测要下载 8 KB 音频。这里把 `probePlaybackAudioUrl` 换成按队列返回的桩，
 * 调用参数（url + timeoutMs）也记进 fixture，Rust 侧的探针实现必须逐参数对上。
 *
 * `Math.random`（guid）与 `Date.now`（探测总预算）在录制时固定，
 * 回放侧的 IO 桩用同一个值 —— 否则 guid 每次漂、断言就钉不住。
 *
 * 用法：
 *   node scripts/record-qq-playback.js --write|--check
 */

const fs = require('fs');
const path = require('path');
const { extractSourceFunction } = require('./lib/extract-source-function');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const FIXTURE = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'qq-playback-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const FUNCTIONS = [
  'playbackRestriction',
  'truthyQQPlaybackHint',
  'qqPlaybackMemberHints',
  'classifyQQPlaybackRestriction',
  'decodeQQCookieValue',
  'parseCookieString',
  'normalizeQQUin',
  'qqCookieObject',
  'qqCookieUin',
  'qqCookieMusicKey',
  'qqCookiePlaybackKey',
  'qqAlbumCover',
  'qqSingerAvatar',
  'mapQQArtists',
  'mapQQTrack',
  'qqSongDetail',
  'decodeHtmlEntities',
  'decodeQQLyricText',
  'normalizeQQSongId',
  'mapQQComment',
  'normalizeQualityPreference',
  'qualityCandidatesFrom',
  'probeQQAudioUrl',
  'handleQQSongUrl',
  'handleQQLyric',
  'handleQQSongComments',
];

const PREAMBLE = `
const UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36';
const QQ_HEADERS = { Referer: 'https://y.qq.com/', 'User-Agent': UA };
const QQ_MUSICU_URL = 'https://u.y.qq.com/cgi-bin/musicu.fcg';
const QQ_QUALITY_CANDIDATE_TEMPLATES = [
  { prefix: 'RS01', ext: '.flac', level: 'hires', label: 'Hi-Res FLAC' },
  { prefix: 'F000', ext: '.flac', level: 'lossless', label: '无损 FLAC' },
  { prefix: 'M800', ext: '.mp3', level: 'exhigh', label: '320k MP3' },
  { prefix: 'M500', ext: '.mp3', level: 'standard', label: '128k MP3' },
  { prefix: 'C400', ext: '.m4a', level: 'aac', label: 'AAC/M4A' },
];
const QQ_VKEY_REQUEST_TIMEOUT_MS = 6000;
const QQ_AUDIO_PROBE_TOTAL_MS = 6200;
const QQ_AUDIO_PROBE_ATTEMPT_MS = 2000;

let qqCookie = '';
let __script = null;
let __now = 0;
let __random = 0.5;
let __probes = [];
let __probeLog = [];
let __log = [];

function __reset(cfg) {
  qqCookie = cfg.cookie || '';
  __script = cfg.upstreams || {};
  __now = Number(cfg.now) || 0;
  __random = Number(cfg.random);
  __probes = (cfg.probes || []).slice();
  __probeLog = [];
  __log = [];
}
Date.now = () => __now;
Math.random = () => __random;

function __takeLog() { return __log.slice(); }
function __takeProbeLog() { return __probeLog.slice(); }

function __route(url, body) {
  const parsed = new URL(url);
  const p = parsed.searchParams;
  if (/musicu\\.fcg/.test(url)) {
    try {
      const payload = JSON.parse(body);
      const block = (payload && (payload.req_0 || payload.lyric || payload.songinfo)) || {};
      const param = block.param || {};
      if (block.method === 'CgiGetVkey') return 'vkey';
      if (block.method === 'GetPlayLyricInfo') return 'lyric-musicu';
      if (block.method === 'get_song_detail_yqq') return 'songdetail:' + (param.song_mid || '');
      return 'musicu:' + (block.module || '?');
    } catch (_) {
      return 'musicu:?';
    }
  }
  if (/fcg_query_lyric_new/.test(url)) return 'lyric-legacy:' + (p.get('songmid') || '');
  if (/fcg_global_comment_h5/.test(url)) {
    return 'comments:' + (p.get('topid') || '') + ':' + (p.get('pagenum') || '0');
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
  if (plan.text !== undefined) return plan.text;
  return JSON.stringify(plan.json === undefined ? {} : plan.json);
}

function parseJSONText(text) {
  const raw = String(text || '').trim();
  const json = raw.replace(/^callback\\(([\\s\\S]*)\\);?$/, '$1');
  return JSON.parse(json);
}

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

async function probePlaybackAudioUrl(audioUrl, timeoutMs) {
  const result = __probes.length
    ? __probes.shift()
    : { ok: false, status: 0, reason: 'network' };
  __probeLog.push({ url: audioUrl, timeoutMs: Number(timeoutMs) || 0 });
  return result;
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-qq-playback-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { __reset, __takeLog, __takeProbeLog, handleQQSongUrl, handleQQLyric, handleQQSongComments });`;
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

const b64 = (text) => Buffer.from(text, 'utf8').toString('base64');

/** `midurlinfo` 的一条：`purl` 为空表示上游拒播。 */
function midurl(filename, purl, overrides = {}) {
  return { songmid: 'x', filename, purl, ...overrides };
}

/** 一条评论的 raw（`mapQQComment` 的输入形状）。 */
function rawComment(content, overrides = {}) {
  return {
    id: 9001,
    content,
    user: { nick: '听歌的人', uin: '10086' },
    time: 1700000000,
    praisenum: 12,
    replynum: 3,
    ...overrides,
  };
}

function songUrlCase(name, { cookie = '', args, random, now, hints, upstreams, probes, result }) {
  return {
    name,
    handler: 'handleQQSongUrl',
    args: [...args, hints || {}],
    cookie,
    random,
    now,
    upstreams,
    probes: probes || [],
    result,
  };
}

function lyricCase(name, { args, cookie = '', upstreams, result }) {
  return {
    name,
    handler: 'handleQQLyric',
    args,
    cookie,
    random: 0.5,
    now: 1765300000000,
    upstreams,
    probes: [],
    result,
  };
}

function commentsCase(name, { args, cookie = '', upstreams, result }) {
  return {
    name,
    handler: 'handleQQSongComments',
    args,
    cookie,
    random: 0.5,
    now: 1765300000000,
    upstreams,
    probes: [],
    result,
  };
}

const CASES = [
  songUrlCase('未登录：默认音质命中第一个候选', {
    args: ['001abc', '', 'hires'],
    random: 0.5,
    now: 1765300000000,
    upstreams: {
      vkey: {
        json: {
          code: 0,
          req_0: {
            code: 0,
            data: {
              sip: ['https://ws.stream.qqmusic.qq.com/'],
              midurlinfo: [midurl('F000001abc.flac', 'F000001abc.flac?vkey=abc')],
            },
          },
        },
      },
    },
    probes: [{ ok: true, status: 206, bytes: 8192, contentType: 'audio/flac', magic: 'flac' }],
    result: {
      ok: true,
      value: {
        provider: 'qq',
        url: 'https://ws.stream.qqmusic.qq.com/F000001abc.flac?vkey=abc',
        trial: false,
        playable: true,
        playbackReady: true,
        loggedIn: false,
        userId: '',
        playbackKeyReady: false,
        vipRequired: false,
        level: 'lossless',
        quality: '无损 FLAC',
        filename: 'F000001abc.flac',
        probeFailures: [],
        requestedQuality: 'lossless',
      },
    },
  }),
  songUrlCase('登录：mediaMid 优先，第一条线路失败换第二条', {
    cookie: 'uin=123456; qm_keyst=KEY',
    args: ['002def', 'm002def', '320'],
    random: 0.25,
    now: 1765300000000,
    hints: { vipRequired: '1', privilege: '9' },
    upstreams: {
      vkey: {
        json: {
          code: 0,
          req_0: {
            code: 0,
            data: {
              sip: ['https://s1.qqmusic.qq.com/', 'https://s2.qqmusic.qq.com/'],
              midurlinfo: [
                midurl('M800m002def.mp3', 'M800m002def.mp3?vkey=one'),
                midurl('M500m002def.mp3', 'M500m002def.mp3?vkey=two'),
              ],
            },
          },
        },
      },
    },
    probes: [
      { ok: false, status: 403, bytes: 0, contentType: 'text/html', magic: '' },
      { ok: true, status: 200, bytes: 8192, contentType: 'audio/mpeg', magic: 'mpeg-frame' },
    ],
    result: {
      ok: true,
      value: {
        provider: 'qq',
        url: 'https://s2.qqmusic.qq.com/M800m002def.mp3?vkey=one',
        trial: false,
        playable: true,
        playbackReady: true,
        loggedIn: true,
        userId: '123456',
        playbackKeyReady: true,
        vipRequired: true,
        level: 'exhigh',
        quality: '320k MP3',
        filename: 'M800m002def.mp3',
        probeFailures: ['320k MP3:403'],
        requestedQuality: 'exhigh',
      },
    },
  }),
  songUrlCase('匿名 + 上游拒播：登录受限的降级返回体', {
    args: ['003ghi', '', 'hires'],
    random: 0.5,
    now: 1765300000000,
    hints: { fee: '1' },
    upstreams: {
      vkey: {
        json: {
          code: 0,
          req_0: {
            code: 0,
            data: {
              sip: [],
              midurlinfo: [
                midurl('', '', { result: 104003, msg: '该歌曲需要会员', songmid: '003ghi' }),
              ],
            },
          },
        },
      },
    },
    probes: [],
    result: {
      ok: true,
      value: {
        provider: 'qq',
        url: '',
        playable: false,
        error: 'QQ_URL_UNAVAILABLE',
        loggedIn: false,
        playbackKeyReady: false,
        userId: '',
        vipRequired: true,
        restriction: {
          provider: 'qq',
          category: 'login_required',
          message: 'QQ 音乐需要登录或授权后才能获取播放地址',
          action: 'login',
          code: 104003,
          rawMessage: '该歌曲需要会员',
        },
        reason: 'login_required',
        message: 'QQ 音乐需要登录或授权后才能获取播放地址',
        qqCode: 104003,
        rawMessage: '该歌曲需要会员',
        tried: [
          'Hi-Res FLAC · RS01003ghi.flac',
          '无损 FLAC · F000003ghi.flac',
          '320k MP3 · M800003ghi.mp3',
          '128k MP3 · M500003ghi.mp3',
          'AAC/M4A · C400003ghi.m4a',
        ],
        probeFailures: [],
        requestedQuality: 'hires',
      },
    },
  }),
  songUrlCase('缺 mid：不发请求', {
    args: ['', '', 'hires'],
    random: 0.5,
    now: 1765300000000,
    upstreams: {},
    probes: [],
    result: {
      ok: true,
      value: {
        provider: 'qq',
        url: '',
        error: 'MISSING_MID',
        message: 'Missing QQ song mid',
      },
    },
  }),

  lyricCase('musicu 拿到歌词：base64 解码', {
    args: ['00a', '100001'],
    upstreams: {
      'lyric-musicu': {
        json: {
          code: 0,
          lyric: {
            data: {
              lyric: b64('[00:01.00]第一行\n[00:02.00]第二行'),
              trans: '',
              qrc: '',
              roma: '',
            },
          },
        },
      },
    },
    result: {
      ok: true,
      value: {
        provider: 'qq',
        id: 100001,
        mid: '00a',
        lyric: '[00:01.00]第一行\n[00:02.00]第二行',
        tlyric: '',
        yrc: '',
        qrc: '',
        roma: '',
        source: 'qq-musicu',
      },
    },
  }),
  lyricCase('musicu 失败：旧接口兜底（含翻译）', {
    args: ['00b', ''],
    upstreams: {
      'lyric-musicu': { error: 'connect ECONNRESET' },
      'lyric-legacy:00b': {
        json: { lyric: b64('[00:03.00]旧接口'), trans: b64('[00:03.00]translation') },
      },
    },
    result: {
      ok: true,
      value: {
        provider: 'qq',
        id: 0,
        mid: '00b',
        lyric: '[00:03.00]旧接口',
        tlyric: '[00:03.00]translation',
        yrc: '',
        qrc: '',
        roma: '',
        source: 'qq-legacy',
      },
    },
  }),
  lyricCase('两路都空：qq-empty', {
    args: ['00c', ''],
    upstreams: {
      'lyric-musicu': { json: { code: 0, lyric: { data: {} } } },
      'lyric-legacy:00c': { json: { lyric: '' } },
    },
    result: {
      ok: true,
      value: {
        provider: 'qq',
        id: 0,
        mid: '00c',
        lyric: '',
        tlyric: '',
        yrc: '',
        qrc: '',
        roma: '',
        source: 'qq-empty',
      },
    },
  }),
  lyricCase('mid 与 id 都缺：空歌词错误体', {
    args: ['', ''],
    upstreams: {},
    result: {
      ok: true,
      value: { provider: 'qq', error: 'Missing QQ song mid or id', lyric: '' },
    },
  }),

  commentsCase('offset 0 且有热评：用热评列表', {
    args: ['100001', '00a', 20, 0],
    upstreams: {
      'comments:100001:0': {
        json: {
          hot_comment: { commentlist: [rawComment('热评一'), rawComment('热评二')] },
          comment: { commentlist: [rawComment('普通一')], commenttotal: 5 },
        },
      },
    },
    result: {
      ok: true,
      value: {
        provider: 'qq',
        id: '100001',
        total: 5,
        hot: true,
        comments: [
          { id: 9001, content: '热评一', nickname: '听歌的人', uin: '10086', time: 1700000000, likedCount: 12, replyCount: 3 },
          { id: 9001, content: '热评二', nickname: '听歌的人', uin: '10086', time: 1700000000, likedCount: 12, replyCount: 3 },
        ],
      },
    },
  }),
  commentsCase('翻页：先补 qqId，pagenum 由 offset 算出', {
    args: ['', '00b', 20, 20],
    upstreams: {
      'songdetail:00b': {
        json: {
          songinfo: {
            data: {
              track_info: {
                id: 100002,
                mid: '00b',
                name: '详情曲',
                singer: [{ id: 500, mid: 's1', name: '歌手' }],
                album: { mid: 'a1', name: '专辑' },
              },
            },
          },
        },
      },
      'comments:100002:1': {
        json: {
          comment: { commentlist: [rawComment('第二页')], commenttotal: 7 },
        },
      },
    },
    result: {
      ok: true,
      value: {
        provider: 'qq',
        id: '',
        total: 7,
        hot: false,
        comments: [
          { id: 9001, content: '第二页', nickname: '听歌的人', uin: '10086', time: 1700000000, likedCount: 12, replyCount: 3 },
        ],
      },
    },
  }),
  commentsCase('缺 id：先查歌曲详情拿 qqId', {
    args: ['', '00c', 20, 0],
    upstreams: {
      'songdetail:00c': {
        json: {
          songinfo: {
            data: {
              track_info: {
                id: 100002,
                mid: '00c',
                name: '详情曲',
                singer: [{ id: 500, mid: 's1', name: '歌手' }],
                album: { mid: 'a1', name: '专辑' },
              },
            },
          },
        },
      },
      'comments:100002:0': {
        json: { comment: { commentlist: [rawComment('详情页评论')], commenttotal: 1 } },
      },
    },
    result: {
      ok: true,
      value: {
        provider: 'qq',
        id: '100002',
        total: 1,
        hot: false,
        comments: [
          { id: 9001, content: '详情页评论', nickname: '听歌的人', uin: '10086', time: 1700000000, likedCount: 12, replyCount: 3 },
        ],
      },
    },
  }),
  commentsCase('id 与 mid 都缺：空评论错误体', {
    args: ['', '', 20, 0],
    upstreams: {},
    result: {
      ok: true,
      value: { provider: 'qq', error: 'Missing QQ song id', comments: [] },
    },
  }),
];

async function runCase(mod, testCase) {
  mod.__reset({
    cookie: testCase.cookie,
    upstreams: testCase.upstreams,
    probes: testCase.probes,
    now: testCase.now,
    random: testCase.random,
  });
  const handler = mod[testCase.handler];
  let value;
  let ok = true;
  let error = null;
  try {
    value = await handler(...testCase.args);
  } catch (err) {
    ok = false;
    error = (err && err.message) || 'error';
  }
  return {
    name: testCase.name,
    handler: testCase.handler,
    args: testCase.args,
    cookie: testCase.cookie,
    random: testCase.random,
    now: testCase.now,
    upstreams: testCase.upstreams,
    probes: testCase.probes,
    requests: mod.__takeLog(),
    probeCalls: mod.__takeProbeLog(),
    result: ok ? { ok: true, value } : { ok: false, error },
  };
}

async function main() {
  const write = process.argv.includes('--write');
  const check = process.argv.includes('--check');
  if (!write && !check) {
    console.error('用法：node scripts/record-qq-playback.js --write|--check');
    process.exit(2);
  }
  const mod = loadProbe();
  const recorded = [];
  for (const testCase of CASES) recorded.push(await runCase(mod, testCase));

  if (write) {
    const text = recorded.map((item) => JSON.stringify(item)).join('\n') + '\n';
    fs.writeFileSync(FIXTURE, text, 'utf8');
    console.log(`wrote ${path.relative(REPO_ROOT, FIXTURE)} (${recorded.length} cases)`);
    return;
  }

  const existing = fs.readFileSync(FIXTURE, 'utf8').trim().split('\n').filter(Boolean).map(JSON.parse);
  const diffs = [];
  if (existing.length !== recorded.length) {
    diffs.push(`用例数：fixture ${existing.length}，录制 ${recorded.length}`);
  }
  for (let i = 0; i < Math.min(existing.length, recorded.length); i++) {
    const want = JSON.stringify(existing[i]);
    const got = JSON.stringify(recorded[i]);
    if (want !== got) diffs.push(`用例 ${i}（${recorded[i].name}）不一致`);
  }
  if (diffs.length) {
    console.error('[qq-playback] fixture 与 JS 行为不一致：');
    for (const line of diffs) console.error('  - ' + line);
    process.exit(1);
  }
  console.log(`[qq-playback] ${recorded.length} 条用例一致`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
