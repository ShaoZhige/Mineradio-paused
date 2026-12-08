#!/usr/bin/env node
/**
 * 录制 `/api/qq/search`（QQ 音乐搜索）的编排，产出回放 fixture。
 *
 * 切 `handleQQSearch` + 三段上游（`qqFullSongSearch` / `qqSmartboxSearch` /
 * `qqSongDetail`）+ 签名（`qqSearchSign`）与四个映射（`mapQQTrack` / `mapQQArtists` /
 * `mapQQSmartSong` / `qqAlbumCover`）的**原文**，桩替换 `requestText` / `requestJson` /
 * `qqMusicRequest` 与模块级的 `qqCookie`。
 *
 * 两处必须钉死，否则 fixture 每跑一次就漂一次：
 * - `Date.now()` 与 `Math.random()`：`searchid` 由两者拼成，而它是签名输入的一部分。
 * - `qqCookie`：这一刀全程匿名（三段上游都不带 cookie），但 `qqMusicRequest` 会读它。
 *
 * 用法：
 *   node scripts/record-qq-search.js --write
 *   node scripts/record-qq-search.js --check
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
  'qq-search-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const FUNCTIONS = [
  'qqAlbumCover',
  'qqSingerAvatar',
  'mapQQArtists',
  'mapQQTrack',
  'mapQQSmartSong',
  'qqSearchSign',
  'qqFullSongSearch',
  'qqSmartboxSearch',
  'qqSongDetail',
  'handleQQSearch',
];

/** `searchid` = `String(Date.now()) + String(Math.random()).slice(2, 8)`。 */
const FIXED_NOW = 1700000000000;
const FIXED_RANDOM = 0.123456789;
const FIXED_SEARCH_ID = `${FIXED_NOW}123456`;

const PREAMBLE = `
const __FIXED_NOW = ${FIXED_NOW};
Date.now = () => __FIXED_NOW;
Math.random = () => ${FIXED_RANDOM};

const __FIXED_SEARCH_ID = '${FIXED_SEARCH_ID}';

const crypto = require('crypto');

const QQ_SMARTBOX_URL = 'https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg';
const QQ_MUSICU_URL = 'https://u.y.qq.com/cgi-bin/musicu.fcg';
const UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36';
const QQ_HEADERS = { Referer: 'https://y.qq.com/', 'User-Agent': UA };

let qqCookie = '';

let __script = null;
let __log = [];

function __setEnv(cfg) {
  __script = cfg || null;
  __log = [];
}
function __takeLog() { return __log.slice(); }

/** 上游分类：全量搜索 / smartbox / 歌曲详情（按 song_mid）。 */
function __route(url, body) {
  if (/musics\\.fcg/.test(url)) return 'search';
  if (/smartbox_new\\.fcg/.test(url)) return 'smartbox';
  if (/musicu\\.fcg/.test(url)) {
    try {
      const payload = JSON.parse(body);
      return 'detail:' + payload.songinfo.param.song_mid;
    } catch (_) {
      return 'detail:?';
    }
  }
  return 'unknown';
}

/** 记录入参并按 script 回文本 / 抛错 / 回 HTTP 错误。 */
async function requestText(targetUrl, opts, body) {
  opts = opts || {};
  const headers = {};
  for (const key of Object.keys(opts.headers || {})) headers[key] = String(opts.headers[key]);
  const route = __route(targetUrl, body);
  __log.push({
    route,
    url: targetUrl,
    method: opts.method || 'GET',
    headers,
    body: body === undefined ? null : body,
  });
  const plan = __script && __script[route];
  if (!plan) throw new Error('no script for ' + route);
  if (plan.error) throw new Error(plan.error);
  const status = Number(plan.status) || 0;
  if (status >= 400) throw new Error('HTTP ' + status);
  return plan.text === undefined ? '' : plan.text;
}

/** 照抄服务端：严格 JSON.parse，失败抛 Invalid JSON。 */
async function requestJson(targetUrl, opts, body) {
  const text = await requestText(targetUrl, opts, body);
  try {
    return JSON.parse(text);
  } catch (e) {
    const err = new Error('Invalid JSON from ' + targetUrl);
    err.cause = e;
    throw err;
  }
}

/** 照抄服务端：剥 JSONP 再解析。 */
function parseJSONText(text) {
  const raw = String(text || '').trim();
  const json = raw.replace(/^callback\\(([\\s\\S]*)\\);?$/, '$1');
  return JSON.parse(json);
}

/** 照抄服务端：requestText + parseJSONText，opts.cookie 时带上 Cookie。 */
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
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-qq-search-${process.pid}.js`);
  const tail =
    'Object.assign(module.exports, { handleQQSearch, __setEnv, __takeLog, __FIXED_SEARCH_ID });\n';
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

/** 一首 QQ 全量搜索命中的 track（`item_song` 里的 `track_info` 形状）。 */
function track(mid, overrides = {}) {
  return {
    id: 1000 + Number(String(mid).replace(/\D/g, '') || 0),
    mid,
    name: `歌曲 ${mid}`,
    singer: [
      { id: 500, mid: `s${mid}`, name: `歌手 ${mid}` },
    ],
    album: { mid: `a${mid}`, name: `专辑 ${mid}` },
    interval: 245,
    file: { media_mid: `m${mid}` },
    pay: { pay_play: 0 },
    ...overrides,
  };
}

const SEARCH_BODY = (tracks) => ({
  req: { code: 0, data: { body: { item_song: tracks } } },
});

const DETAIL_BODY = (t) => ({
  songinfo: { code: 0, data: { track_info: t } },
});

/** smartbox 的 itemlist（`mapQQSmartSong` 吃 min 形状）。 */
const SMARTBOX_BODY = (items) => ({ code: 0, data: { song: { itemlist: items } } });

async function runCase(name, { keywords, limit, offset, upstreams }) {
  const probe = loadProbe();
  // 🔴 先转成「上游回的原始文本」再喂给桩 —— 桩只看 `text`，`json` 只是这里的书写便利。
  const upstream_text = {};
  for (const [key, plan] of Object.entries(upstreams || {})) {
    upstream_text[key] = {
      text: plan.text !== undefined ? plan.text : JSON.stringify(plan.json === undefined ? {} : plan.json),
      error: plan.throw || '',
      status: plan.status || 0,
    };
  }
  probe.__setEnv(upstream_text);
  let result;
  try {
    const value = await probe.handleQQSearch(keywords, limit, offset);
    result = { ok: true, value };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  }
  return {
    name,
    keywords,
    limit,
    offset,
    searchId: probe.__FIXED_SEARCH_ID,
    upstreams: upstream_text,
    requests: probe.__takeLog(),
    result,
  };
}

async function buildCases() {
  const cases = [];
  const add = async (name, env) => cases.push(await runCase(name, env));

  // —— 早退与兜底
  await add('空关键词：零请求', { keywords: '   ', limit: 12, offset: 0, upstreams: {} });

  await add('全量搜索三首，detail 全成功', {
    keywords: '七里香',
    limit: 3,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([track('003a'), track('003b'), track('003c')]) },
      'detail:003a': { json: DETAIL_BODY(track('003a')) },
      'detail:003b': { json: DETAIL_BODY(track('003b', { pay: { pay_play: 1 } })) },
      'detail:003c': { json: DETAIL_BODY(track('003c', { interval: 300 })) },
    },
  });

  await add('detail 一个抛错：保底原 item', {
    keywords: '七里香',
    limit: 2,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([track('004a'), track('004b')]) },
      'detail:004a': { json: DETAIL_BODY(track('004a')) },
      'detail:004b': { throw: 'Request timeout' },
    },
  });

  await add('detail 回空 track_info：保底原 item', {
    keywords: '七里香',
    limit: 1,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([track('005a')]) },
      'detail:005a': { json: { songinfo: { code: 0, data: {} } } },
    },
  });

  await add('全量搜索抛错 + offset 0：走 smartbox', {
    keywords: '周杰伦',
    limit: 2,
    offset: 0,
    upstreams: {
      search: { throw: 'Request timeout' },
      smartbox: { json: SMARTBOX_BODY([
        { mid: '006a', id: 600, name: '方块字', singer: '周杰伦' },
        { mid: '006b', id: 601, name: '晴天', singer: '周杰伦' },
      ]) },
      'detail:006a': { json: DETAIL_BODY(track('006a')) },
      'detail:006b': { json: DETAIL_BODY(track('006b')) },
    },
  });

  await add('全量搜索抛错 + offset > 0：不兜底', {
    keywords: '周杰伦',
    limit: 2,
    offset: 4,
    upstreams: { search: { throw: 'Request timeout' } },
  });

  await add('全量搜索空结果 + offset 0：走 smartbox', {
    keywords: '周杰伦',
    limit: 3,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([]) },
      smartbox: { json: SMARTBOX_BODY([{ mid: '007a', id: 700, name: '七里香', singer: '周杰伦' }]) },
      'detail:007a': { json: DETAIL_BODY(track('007a')) },
    },
  });

  await add('smartbox 也抛错：整个抛出去', {
    keywords: '周杰伦',
    limit: 3,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([]) },
      smartbox: { status: 502, text: '' },
    },
  });

  await add('smartbox 回 JSONP：剥壳后照常解析', {
    keywords: '周杰伦',
    limit: 2,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([]) },
      smartbox: {
        text: 'callback(' + JSON.stringify(SMARTBOX_BODY([
          { mid: '008a', id: 800, name: '东风破', singer: '周杰伦' },
        ])) + ');',
      },
      'detail:008a': { json: DETAIL_BODY(track('008a')) },
    },
  });

  // —— 结构变体
  await add('全量搜索用 song.list', {
    keywords: 'x',
    limit: 1,
    offset: 0,
    upstreams: {
      search: { json: { req: { data: { body: { song: { list: [track('009a')] } } } } } },
      'detail:009a': { json: DETAIL_BODY(track('009a')) },
    },
  });

  await add('全量搜索用 body.list 且 item 是扁平 track', {
    keywords: 'x',
    limit: 1,
    offset: 0,
    upstreams: {
      search: { json: { req: { data: { body: { list: [track('00aa')] } } } } },
      'detail:00aa': { json: DETAIL_BODY(track('00aa')) },
    },
  });

  await add('全量搜索 data 直接就是 body（没有 body 键）', {
    keywords: 'x',
    limit: 1,
    offset: 0,
    upstreams: {
      search: { json: { req: { data: { item_song: [track('00ba')] } } } },
      'detail:00ba': { json: DETAIL_BODY(track('00ba')) },
    },
  });

  await add('相同 mid 的两条被去重', {
    keywords: 'x',
    limit: 2,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([track('00ca'), track('00ca')]) },
      'detail:00ca': { json: DETAIL_BODY(track('00ca')) },
    },
  });

  await add('没有 name 的条目被过滤', {
    keywords: 'x',
    limit: 2,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([track('00da', { name: '' }), track('00ea')]) },
      'detail:00da': { json: DETAIL_BODY(track('00da', { name: '' })) },
      'detail:00ea': { json: DETAIL_BODY(track('00ea')) },
    },
  });

  await add('没有 mid 也没有 id 的条目被过滤', {
    keywords: 'x',
    limit: 2,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([track('', { id: 0 }), track('00fa')]) },
      'detail:00fa': { json: DETAIL_BODY(track('00fa')) },
    },
  });

  await add('全量搜索回非 JSON：被吞成空，再走 smartbox', {
    keywords: 'x',
    limit: 1,
    offset: 0,
    upstreams: {
      search: { text: '<html>502 Bad Gateway</html>' },
      smartbox: { json: SMARTBOX_BODY([{ mid: '010a', id: 1000, name: '歌', singer: '人' }]) },
      'detail:010a': { json: DETAIL_BODY(track('010a')) },
    },
  });

  // —— clamp
  await add('limit 0 落 12', {
    keywords: 'x',
    limit: 0,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([track('011a')]) },
      'detail:011a': { json: DETAIL_BODY(track('011a')) },
    },
  });

  await add('limit 99 落 30', {
    keywords: 'x',
    limit: 99,
    offset: 3,
    upstreams: {
      search: { json: SEARCH_BODY([track('012a')]) },
      'detail:012a': { json: DETAIL_BODY(track('012a')) },
    },
  });

  await add('offset 25 用 limit 10：page_num 3', {
    keywords: 'x',
    limit: 10,
    offset: 25,
    upstreams: {
      search: { json: SEARCH_BODY([track('013a')]) },
      'detail:013a': { json: DETAIL_BODY(track('013a')) },
    },
  });

  await add('detail 回 JSONP', {
    keywords: 'x',
    limit: 1,
    offset: 0,
    upstreams: {
      search: { json: SEARCH_BODY([track('014a')]) },
      'detail:014a': { text: 'callback(' + JSON.stringify(DETAIL_BODY(track('014a', { interval: 999 }))) + ')' },
    },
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
    console.error('用法: node scripts/record-qq-search.js --write|--check');
    process.exit(2);
  }
  const cases = await buildCases();
  const next = serialize(cases);
  if (write) {
    fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, next, 'utf8');
    console.log(`[qq-search] 写入 ${cases.length} 条 → ${path.relative(REPO_ROOT, FIXTURE_PATH)}`);
    return;
  }
  if (!fs.existsSync(FIXTURE_PATH)) {
    console.error('[qq-search] fixture 不存在，先跑 --write');
    process.exit(1);
  }
  const actual = fs.readFileSync(FIXTURE_PATH, 'utf8');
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
    console.error(`[qq-search] fixture 与 JS 行为不一致（第 ${index + 1} 行）`);
    console.error('  fixture: ' + String(actualLines[index]).slice(0, 220));
    console.error('  js     : ' + String(nextLines[index]).slice(0, 220));
    process.exit(1);
  }
  console.log(`[qq-search] ${cases.length} 条一致`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
