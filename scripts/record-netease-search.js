#!/usr/bin/env node
/**
 * 录制 `/api/search`（网易云）的**出网编排**，产出回放 fixture。
 *
 * ## 手法与 `record-update-latest.js` 一致
 *
 * `server.js` 顶层会读四份 cookie（safeStorage 红线），绝不能 require。所以切
 * `handleSearch` + `mapSongRecord` + `mapArtists` 的**原文**，把 `cloudsearch` /
 * `song_detail`（都是 `NeteaseCloudMusicApi` 的外部函数）换成按脚本应答的桩。
 *
 * 桩记录**请求参数**（`{ s, type, limit, offset, total }` 与 `{ ids }`），
 * 回放侧就按这些断言我们构造的请求与 JS 一致。
 *
 * ## 为什么不录加密后的 URL / body
 *
 * `cloudsearch` 内部走 `createRequest`，会做 AES 加密与随机 `requestId` —— 每次都不一样，
 * 没法逐字比对。加密本身由 `netease_request.rs` 的既有回放钉着（29 条）。
 * 这一刀要验的是**加密之前**的 data 与**解密之后**的消化，所以桩卡在 data 层。
 *
 * 用法：
 *   node scripts/record-netease-search.js --write
 *   node scripts/record-netease-search.js --check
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
  'netease-search-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

/** 编排本体 + 它直接调的纯函数。 */
const FUNCTIONS = ['handleSearch', 'mapSongRecord', 'mapArtists'];

/**
 * Preamble：把 `cloudsearch` / `song_detail` 换成桩，`console.*` 静音。
 *
 * 桩按 case 的 `script` 应答：
 * - `cloudsearch`：`{ body, ok }`，或 `throw`
 * - `song_detail`：同上
 */
const PREAMBLE = `
// handleSearch 里会 console.log / console.warn，录制时静音（不影响返回值）。
const __noop = () => {};
console.log = __noop;
console.warn = __noop;
console.error = __noop;

let __script = [];
let __log = [];

function __pick(kind) {
  const entry = __script.find(item => item.kind === kind);
  if (!entry) throw new Error('no script for ' + kind);
  if (entry.throw) throw new Error(entry.throw);
  return entry;
}

// cloudsearch({ keywords, limit, offset, cookie })
async function cloudsearch(query) {
  __log.push({
    kind: 'cloudsearch',
    query: {
      // 只记 handleSearch 自己传下去的三项：type / total 是 NeteaseCloudMusicApi
      // 内部补的，桩看不到（桩替换的就是 cloudsearch 这个函数）。那两项由 Rust 侧的
      // cloudsearch_payload_is_the_expected_shape 单独钉。
      s: query.keywords === undefined ? null : query.keywords,
      limit: query.limit === undefined ? null : query.limit,
      offset: query.offset === undefined ? null : query.offset,
      // !!query.cookie：handleSearch 只在已登录时传 cookie。
      hasCookie: !!query.cookie,
    },
  });
  const entry = __pick('cloudsearch');
  return { status: entry.status === undefined ? 200 : entry.status, body: entry.body };
}

// song_detail({ ids, cookie })
async function song_detail(query) {
  __log.push({
    kind: 'song_detail',
    query: {
      ids: query.ids === undefined ? null : query.ids,
      hasCookie: !!query.cookie,
    },
  });
  const entry = __pick('song_detail');
  if (entry.throw) throw new Error(entry.throw);
  return { status: entry.status === undefined ? 200 : entry.status, body: entry.body };
}

let userCookie = '';
function __setEnv(cfg) {
  __script = cfg.script || [];
  userCookie = cfg.userCookie === undefined ? '' : cfg.userCookie;
  __log = [];
}
function __takeLog() { return __log.slice(); }
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-netease-search-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { ${FUNCTIONS.join(', ')}, __setEnv, __takeLog });\n`;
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
// 夹具：一条网易云 cloudsearch 单曲
// ---------------------------------------------------------------------------

/** 一条带封面、字段齐全的歌。 */
function songFull(id = 1001) {
  return {
    id,
    name: '晴天',
    ar: [{ id: 6452, name: '周杰伦' }, { id: 999, name: '客串' }],
    al: { id: 18875, name: '叶惠美', picUrl: 'https://p1.music.126.net/a.jpg' },
    dt: 269000,
    pop: 100,
    fee: 1,
    rank: 3,
  };
}

/** 一条**缺封面**的歌（回填用）。 */
function songNoCover(id = 1002) {
  return {
    id,
    name: '稻香',
    ar: [{ id: 6452, name: '周杰伦' }],
    al: { id: 18876, name: '魔杰座', picUrl: '' },
    dt: 223000,
    pop: 95,
    fee: 0,
  };
}

/** 一条用旧字段名（`artists` / `album` / `duration`）的歌。 */
function songLegacy(id = 1003) {
  return {
    id,
    name: '七里香',
    artists: [{ id: 6452, name: '周杰伦' }],
    album: { id: 18877, name: '七里香', coverUrl: 'https://p1.music.126.net/b.jpg' },
    duration: 299000,
    hotScore: 88,
    rank: null,
  };
}

/** 一条什么都没有的歌（全字段缺省）。 */
function songEmpty(id = 1004) {
  return { id };
}

// ---------------------------------------------------------------------------
// case
// ---------------------------------------------------------------------------

async function runCase(name, env) {
  const probe = loadProbe();
  probe.__setEnv({
    script: env.script || [],
    userCookie: env.userCookie === undefined ? '' : env.userCookie,
  });
  let result;
  try {
    const songs = await probe.handleSearch(
      env.keywords === undefined ? '晴天' : env.keywords,
      env.limit,
      env.offset,
    );
    result = { ok: true, songs };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  }
  return {
    name,
    keywords: env.keywords === undefined ? '晴天' : env.keywords,
    // 路由层的夹逼在 JS 里发生在 handleSearch **之前**（`Math.max(1, Math.min(50, …))`），
    // 所以这里把已夹逼的值喂进去，单独用 `routeQuery` 记录原始 query 供回放验夹逼。
    limit: env.limit,
    offset: env.offset,
    routeQuery: env.routeQuery === undefined ? null : env.routeQuery,
    userCookie: env.userCookie === undefined ? '' : env.userCookie,
    script: env.script || [],
    requests: probe.__takeLog(),
    result,
  };
}

async function buildCases() {
  const cases = [];
  const add = async (name, env) => {
    cases.push(await runCase(name, env));
  };

  // --- 1) 正常结果 ---
  await add('一条完整结果', {
    limit: 20,
    offset: 0,
    script: [
      {
        kind: 'cloudsearch',
        body: { code: 200, result: { songs: [songFull()] } },
      },
    ],
  });
  await add('三条结果（齐全 / 缺封面 / 旧字段名）', {
    limit: 20,
    offset: 0,
    script: [
      {
        kind: 'cloudsearch',
        body: { code: 200, result: { songs: [songFull(), songLegacy()] } },
      },
    ],
  });
  await add('结果为空数组', {
    limit: 20,
    offset: 0,
    script: [{ kind: 'cloudsearch', body: { code: 200, result: { songs: [] } } }],
  });
  await add('result 缺失', {
    limit: 20,
    offset: 0,
    script: [{ kind: 'cloudsearch', body: { code: 200 } }],
  });
  await add('songs 不是数组', {
    limit: 20,
    offset: 0,
    script: [{ kind: 'cloudsearch', body: { code: 200, result: { songs: 'nope' } } }],
  });
  await add('songs 里混了 null 与全空对象', {
    limit: 20,
    offset: 0,
    script: [
      {
        kind: 'cloudsearch',
        body: { code: 200, result: { songs: [null, songEmpty(1005)] } },
      },
    ],
  });

  // --- 2) 缺封面回填 ---
  await add('缺封面 → 回填成功', {
    limit: 20,
    offset: 0,
    script: [
      {
        kind: 'cloudsearch',
        body: { code: 200, result: { songs: [songNoCover()] } },
      },
      {
        kind: 'song_detail',
        body: {
          songs: [{ id: 1002, al: { picUrl: 'https://p1.music.126.net/backfilled.jpg' } }],
        },
      },
    ],
  });
  await add('缺封面 → 回填走 album.picUrl 分支', {
    limit: 20,
    offset: 0,
    script: [
      {
        kind: 'cloudsearch',
        body: { code: 200, result: { songs: [songNoCover()] } },
      },
      {
        kind: 'song_detail',
        body: { songs: [{ id: 1002, album: { picUrl: 'https://p1.music.126.net/album.jpg' } }] },
      },
    ],
  });
  await add('缺封面 → 回填抛错（结果不受影响）', {
    limit: 20,
    offset: 0,
    script: [
      {
        kind: 'cloudsearch',
        body: { code: 200, result: { songs: [songNoCover()] } },
      },
      { kind: 'song_detail', throw: 'detail failed' },
    ],
  });
  await add('缺封面 → 回填没给这张（cover 仍为空串）', {
    limit: 20,
    offset: 0,
    script: [
      {
        kind: 'cloudsearch',
        body: { code: 200, result: { songs: [songNoCover()] } },
      },
      { kind: 'song_detail', body: { songs: [] } },
    ],
  });
  await add('有封面时不触发回填（只发一次请求）', {
    limit: 20,
    offset: 0,
    script: [
      {
        kind: 'cloudsearch',
        body: { code: 200, result: { songs: [songFull()] } },
      },
    ],
  });
  await add('多条缺封面 → ids 用逗号连起来', {
    limit: 20,
    offset: 0,
    script: [
      {
        kind: 'cloudsearch',
        body: { code: 200, result: { songs: [songNoCover(2001), songNoCover(2002)] } },
      },
      {
        kind: 'song_detail',
        body: {
          songs: [
            { id: 2001, al: { picUrl: 'https://p1.music.126.net/1.jpg' } },
            { id: 2002, al: { picUrl: 'https://p1.music.126.net/2.jpg' } },
          ],
        },
      },
    ],
  });

  // --- 3) 业务码与失败 ---
  await add('code=200 正常', {
    limit: 20,
    offset: 0,
    script: [{ kind: 'cloudsearch', body: { code: 200, result: { songs: [songFull()] } } }],
  });
  await add('code 缺失（用 HTTP status）', {
    limit: 20,
    offset: 0,
    script: [{ kind: 'cloudsearch', status: 200, body: { result: { songs: [songFull()] } } }],
  });
  await add('cloudsearch 抛错', {
    limit: 20,
    offset: 0,
    script: [{ kind: 'cloudsearch', throw: 'network down' }],
  });
  await add('SPECIAL_STATUS_CODES 里的 400 算成功', {
    limit: 20,
    offset: 0,
    script: [{ kind: 'cloudsearch', body: { code: 400, result: { songs: [songFull()] } } }],
  });

  // --- 4) limit / offset 的夹逼（在路由层算，这里录原始 query + 夹逼后的值）---
  for (const [rawLimit, expected] of [
    ['20', 20],
    ['0', 20],
    ['abc', 20],
    ['99', 50],
    ['-5', 1],
    ['12abc', 12],
    ['', 20],
  ]) {
    await add(`limit 夹逼：「${rawLimit}」→ ${expected}`, {
      limit: expected,
      offset: 0,
      routeQuery: { limit: rawLimit, offset: '0' },
      script: [{ kind: 'cloudsearch', body: { code: 200, result: { songs: [] } } }],
    });
  }
  for (const [rawOffset, expected] of [
    ['0', 0],
    ['-5', 0],
    ['abc', 0],
    ['40', 40],
    ['', 0],
  ]) {
    await add(`offset 夹逼：「${rawOffset}」→ ${expected}`, {
      limit: 20,
      offset: expected,
      routeQuery: { limit: '20', offset: rawOffset },
      script: [{ kind: 'cloudsearch', body: { code: 200, result: { songs: [] } } }],
    });
  }

  // --- 5) cookie ---
  await add('已登录（带 cookie）', {
    limit: 20,
    offset: 0,
    userCookie: 'MUSIC_U=abc123',
    script: [{ kind: 'cloudsearch', body: { code: 200, result: { songs: [songFull()] } } }],
  });
  await add('未登录（无 cookie）', {
    limit: 20,
    offset: 0,
    script: [{ kind: 'cloudsearch', body: { code: 200, result: { songs: [songFull()] } } }],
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
    // 用 stdout.write：preamble 把 console.log 静音了，那是对探针模块的全局副作用。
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
