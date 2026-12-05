#!/usr/bin/env node
/**
 * 录制 `/api/song/url`（网易云取播放地址）的编排，产出回放 fixture。
 *
 * ## 这一刀为什么要桩四样东西
 *
 * 播放链路有四层出网：`song_url_v1` / `song_url` / 【探针】/ `cloudsearch` +
 * `song_detail`。探针最特殊 —— 它**不返回 JSON**，而是「读了几个字节后判定这是不是音频」。
 * 所以桩返回的是 `{ ok, status, bytes, magic }`，而不是 body。
 *
 * ## 时钟冻在 0
 *
 * 编排里到处是 `deadline - Date.now()`。冻时钟后所有预算判断都走「最宽松」那一支
 * （`0 - 0 < 500` 为假，不会提前 break），所以 fixture 覆盖的是**正常路径**；
 * 「预算耗尽」那支由 Rust 单测直接构造。
 *
 * 用法：
 *   node scripts/record-netease-song-url.js --write
 *   node scripts/record-netease-song-url.js --check
 */

const fs = require('fs');
const path = require('path');
const { extractSourceFunction } = require('./lib/extract-source-function');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'netease-song-url-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

/** 编排本体 + 它直接依赖的纯函数（顺序无关，切片按名字找）。 */
const FUNCTIONS = [
  'handleSongUrl',
  'resolveNeteaseDirectSongUrl',
  'resolveNeteaseSameTrackPlayback',
  'findNeteaseSameTrackCandidates',
  'classifyNeteasePlaybackRestriction',
  'playbackRestriction',
  'audioProbeMagic',
  'normalizeQualityPreference',
  'qualityCandidatesFrom',
  'hasNeteaseSvip',
  'mapSongRecord',
  'mapArtists',
  'mergeNeteaseSourceMatchSong',
  'neteaseSourceMatchCandidateScore',
  'neteaseSourceMatchFingerprintCount',
  'neteaseSourceMatchHintArtists',
  'neteaseSourceMatchCacheKey',
  'neteaseSourceMatchDurationMs',
  'neteaseSourceMatchText',
  'neteaseSourceMatchArtists',
  'neteaseSourceMatchVersionTokens',
  'neteaseSourceMatchMediaProfiles',
  'readNeteaseSourceMatchCache',
  'writeNeteaseSourceMatchCache',
];

const PREAMBLE = `
// 冻结时钟：预算判断与缓存都可复现。
const __FROZEN_NOW = 0;
Date.now = () => __FROZEN_NOW;

const NETEASE_QUALITY_CANDIDATES = [
  { level: 'jymaster', br: 1999000, label: '超清母带', svip: true },
  { level: 'hires',    br: 1999000, label: '高清臻音' },
  { level: 'lossless', br: 1411000, label: '无损' },
  { level: 'exhigh',   br: 999000,  label: '极高' },
  { level: 'standard', br: 128000,  label: '标准' },
];
const NETEASE_DIRECT_RESOLVE_BUDGET_MS = 4800;
const NETEASE_SOURCE_MATCH_TOTAL_BUDGET_MS = 8000;
const NETEASE_SOURCE_MATCH_LOOKUP_BUDGET_MS = 4800;
const NETEASE_SOURCE_MATCH_MAX_CANDIDATES = 4;
const NETEASE_SONG_URL_TOTAL_BUDGET_MS = 12000;
const NETEASE_SOURCE_MATCH_POSITIVE_TTL_MS = 12 * 60 * 60 * 1000;
const NETEASE_SOURCE_MATCH_NEGATIVE_TTL_MS = 5 * 60 * 1000;
const AUDIO_URL_PROBE_BYTES = 8192;

let neteaseSourceMatchCache = new Map();
let __script = null;
let __log = [];
let userCookie = '';

function __setEnv(cfg) {
  neteaseSourceMatchCache = new Map();
  __script = cfg.script || null;
  __log = [];
}
function __takeLog() { return __log.slice(); }

/** 按 kind 取桩；数组形态 = 按调用次序取。 */
function __pick(kind) {
  __log.push({ kind });
  if (!__script || !__script[kind]) throw new Error('no script for ' + kind);
  let entry = __script[kind];
  if (Array.isArray(entry)) {
    const seen = __log.filter(item => item.kind === kind).length - 1;
    entry = entry[Math.min(seen, entry.length - 1)];
  }
  if (entry.throw) throw new Error(entry.throw);
  return { body: entry.body === undefined ? {} : entry.body };
}

async function song_url_v1(q) { return __pick('song_url_v1'); }
async function song_url(q) { return __pick('song_url'); }
async function cloudsearch(q) { return __pick('cloudsearch'); }
async function song_detail(q) { return __pick('song_detail'); }

/** 探针桩：直接给判定结果，不真读字节。 */
async function probePlaybackAudioUrl(url) {
  __log.push({ kind: 'probe', url });
  if (!__script || !__script.probe) throw new Error('no script for probe');
  let entry = __script.probe;
  if (Array.isArray(entry)) {
    const seen = __log.filter(item => item.kind === 'probe').length - 1;
    entry = entry[Math.min(seen, entry.length - 1)];
  }
  return {
    ok: !!entry.ok,
    status: entry.status === undefined ? (entry.ok ? 200 : 0) : entry.status,
    bytes: entry.bytes === undefined ? (entry.ok ? 8192 : 0) : entry.bytes,
    magic: entry.magic === undefined ? (entry.ok ? 'mp3-id3' : '') : entry.magic,
    reason: entry.reason || '',
  };
}

/** promiseWithTimeout 在冻时钟 + 假 IO 下等价于直接 await。 */
async function promiseWithTimeout(promise) { return promise; }

let __loginInfo = {};
function __getPlaybackLoginInfo() { return __loginInfo; }
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-song-url-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { ${FUNCTIONS.join(', ')}, __setEnv, __takeLog, __setLoginInfo: (v) => { __loginInfo = v; } });\n`;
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

// ---------------------------------------------------------------------------
// case 数据
// ---------------------------------------------------------------------------

function urlOk(level, { trial = null, br = 320000 } = {}) {
  return {
    body: {
      data: [
        {
          id: 1,
          url: `https://m8.music.126.net/${level}.mp3`,
          br,
          fee: 0,
          code: 200,
          ...(trial ? { freeTrialInfo: trial } : {}),
        },
      ],
    },
  };
}

function urlNoUrl({ fee = 0, code = 200 } = {}) {
  return { body: { data: [{ id: 1, url: null, br: 0, fee, code }] } };
}

function song(id, name, artistName, { duration = 200000, pop = 50 } = {}) {
  return {
    id,
    name,
    ar: [{ id: 100, name: artistName }],
    al: { id: 200, name: '专辑', picUrl: '' },
    dt: duration,
    pop,
  };
}

async function runCase(name, env) {
  const probe = loadProbe();
  probe.__setEnv({ script: env.script || null });
  probe.__setLoginInfo(env.loginInfo || { loggedIn: false });
  const id = env.id === undefined ? '1' : env.id;
  const quality = env.quality === undefined ? '' : env.quality;
  const hints = env.hints || {};
  let result;
  try {
    result = {
      ok: true,
      value: await probe.handleSongUrl(id, probe.__loginInfo || env.loginInfo || { loggedIn: false }, quality, hints),
    };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  }
  return {
    name,
    id,
    quality,
    hints,
    loginInfo: env.loginInfo || { loggedIn: false },
    script: env.script || null,
    requests: probe.__takeLog(),
    result,
  };
}

async function buildCases() {
  const cases = [];
  const add = async (name, env) => {
    cases.push(await runCase(name, env));
  };

  const HINTS = { name: '晴天', artist: '周杰伦', skipDirect: false };

  // ---- 1) 直连成功 ----
  await add('直连：hires 一把成功', {
    quality: 'hires',
    loginInfo: { loggedIn: true, vipLevel: 'none' },
    hints: HINTS,
    script: {
      song_url_v1: urlOk('hires'),
      probe: { ok: true, magic: 'mpeg-frame' },
    },
  });
  await add('直连：标准音质成功', {
    quality: 'standard',
    hints: HINTS,
    script: {
      song_url_v1: urlOk('standard', { br: 128000 }),
      probe: { ok: true, magic: 'mp3-id3' },
    },
  });
  await add('直连：flac 容器被认出来', {
    quality: 'lossless',
    hints: HINTS,
    script: {
      song_url_v1: urlOk('lossless', { br: 1411000 }),
      probe: { ok: true, magic: 'flac' },
    },
  });

  // ---- 2) 音质降级 ----
  await add('降级：v1 失败 → 旧接口成功', {
    quality: 'hires',
    hints: HINTS,
    script: {
      song_url_v1: { throw: 'v1 down' },
      song_url: urlOk('hires'),
      probe: { ok: true },
    },
  });
  await add('降级：探针拒绝第一个 url → 下一个音质成功', {
    quality: 'hires',
    hints: HINTS,
    script: {
      song_url_v1: [urlOk('hires'), urlOk('lossless', { br: 1411000 })],
      probe: [{ ok: false, status: 200, bytes: 1024, magic: '' }, { ok: true, magic: 'flac' }],
    },
  });

  // ---- 3) 试听兜底 ----
  await add('试听：只有 freeTrialInfo → trial 兜底', {
    quality: 'hires',
    loginInfo: { loggedIn: true, vipLevel: 'none' },
    hints: HINTS,
    script: {
      song_url_v1: urlOk('hires', { trial: { start: 0, end: 30 } }),
      probe: { ok: true },
      // 试听不算成功 → 会去走同曲匹配；没有 name/artist 就没候选
      cloudsearch: { body: { result: { songs: [] } } },
      song_detail: { body: { songs: [], privileges: [] } },
    },
  });

  // ---- 4) 全部失败 ----
  await add('失败：所有音质都给空 url', {
    quality: 'hires',
    loginInfo: { loggedIn: true, vipLevel: 'none' },
    hints: HINTS,
    script: {
      song_url_v1: urlNoUrl({ fee: 1 }),
      cloudsearch: { body: { result: { songs: [] } } },
      song_detail: { body: { songs: [], privileges: [] } },
    },
  });
  await add('失败：未登录', {
    quality: 'hires',
    loginInfo: { loggedIn: false },
    hints: HINTS,
    script: {
      song_url_v1: urlNoUrl({ fee: 0 }),
      cloudsearch: { body: { result: { songs: [] } } },
      song_detail: { body: { songs: [], privileges: [] } },
    },
  });

  // ---- 5) skipDirect ----
  await add('skipDirect：跳过直连，直接找同曲', {
    quality: 'hires',
    hints: { ...HINTS, skipDirect: true },
    script: {
      cloudsearch: { body: { result: { songs: [] } } },
      song_detail: { body: { songs: [], privileges: [] } },
    },
  });

  // ---- 6) 同曲匹配 ----
  await add('同曲匹配：搜索到一首，解析成功', {
    quality: 'hires',
    loginInfo: { loggedIn: true, vipLevel: 'none' },
    hints: HINTS,
    script: {
      // 原曲先失败
      song_url_v1: [urlNoUrl({ fee: 1 }), urlNoUrl({ fee: 1 }), urlOk('hires')],
      cloudsearch: {
        body: { result: { songs: [song(2, '晴天', '周杰伦'), song(3, '晴天 (Live)', '周杰伦')] } },
      },
      song_detail: {
        body: {
          songs: [song(1, '晴天', '周杰伦'), song(2, '晴天', '周杰伦'), song(3, '晴天 (Live)', '周杰伦')],
          privileges: [],
        },
      },
      probe: { ok: true },
    },
  });

  // ---- 7) 没有 name / artist 时不做同曲匹配 ----
  await add('无 hints：不做同曲匹配', {
    quality: 'hires',
    hints: { skipDirect: false },
    script: {
      song_url_v1: urlNoUrl({ fee: 1 }),
    },
  });

  cases.sort((left, right) => (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
  return cases;
}

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const cases = await buildCases();
  const text = cases.map((item) => JSON.stringify(item)).join('\n') + '\n';
  if (mode === 'write') {
    fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
    process.stdout.write(`写入 ${path.basename(FIXTURE_PATH)}：${cases.length} 条\n`);
    return;
  }
  const current = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
  if (current !== text) {
    process.stderr.write(`漂移：${path.basename(FIXTURE_PATH)} 与 JS 现状不一致（跑 --write 重录）\n`);
    process.exit(1);
  }
  process.stdout.write(`一致 ${path.basename(FIXTURE_PATH)}：${cases.length} 条\n`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
