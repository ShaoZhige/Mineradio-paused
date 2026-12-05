#!/usr/bin/env node
/**
 * 录制 `/api/playlist/tracks`（网易云歌单曲目）的编排，产出回放 fixture。
 *
 * ## 录什么
 *
 * 切 `fetchAllNeteasePlaylistTracks` / `fetchNeteasePlaylistTracksPage` /
 * `fetchNeteasePlaylistDetailMeta` / `fetchNeteasePlaylistTrackIndex` 原文，
 * 桩替换三条上游（`playlist_detail` / `song_detail` / `playlist_track_all`）。
 *
 * ## 索引缓存怎么处理
 *
 * `fetchNeteasePlaylistTrackIndex` 的缓存是模块级 `Map` + `Date.now()`。
 * 录制时**把时钟冻在 0**（`Date.now = () => 0`），并让每个 case 从空缓存开始，
 * 这样缓存行为可复现。**缓存本身的行为**（TTL / 上限 / 访问序）由 Rust 侧单测
 * 直接钉，fixture 只覆盖「未命中时怎么建索引」这一条。
 *
 * 用法：
 *   node scripts/record-netease-playlist-tracks.js --write
 *   node scripts/record-netease-playlist-tracks.js --check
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
  'netease-playlist-tracks-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const FUNCTIONS = [
  'neteaseRawTrackKey',
  'mapNeteasePlaylistMeta',
  'mapSongRecord',
  'mapArtists',
  'mergeUniqueNeteaseTracks',
  'fetchNeteasePlaylistDetailMeta',
  'fetchNeteasePlaylistTrackIndex',
  'fetchAllNeteasePlaylistTracks',
  'fetchNeteasePlaylistTracksPage',
  'pruneNeteasePlaylistTrackIndexCache',
];

const PREAMBLE = `
// 冻结时钟：缓存与 TTL 都可复现。
Date.now = () => 0;

const NETEASE_TRACK_SYNC_PAGE_SIZE = 500;
const NETEASE_TRACK_SYNC_MAX_PAGES = 80;
const NETEASE_TRACK_STREAM_PAGE_SIZE = 200;
const NETEASE_PLAYLIST_TRACK_INDEX_TTL_MS = 10 * 60 * 1000;
const NETEASE_PLAYLIST_TRACK_INDEX_MAX_ENTRIES = 8;

let neteasePlaylistTrackIndexCache = new Map();
let neteasePlaylistTrackIndexInflight = new Map();

let __script = null;
let __log = [];

function __reset() {
  neteasePlaylistTrackIndexCache = new Map();
  neteasePlaylistTrackIndexInflight = new Map();
  __log = [];
}
function __setEnv(cfg) {
  __reset();
  __script = cfg.script || null;
}
function __takeLog() { return __log.slice(); }

function __pick(kind) {
  __log.push({ kind });
  if (!__script || !__script[kind]) throw new Error('no script for ' + kind);
  let entry = __script[kind];
  // 数组形态 = 按调用次序依次取（用于「同一条上游两次调用给不同应答」）。
  if (Array.isArray(entry)) {
    const seen = __log.filter(item => item.kind === kind).length - 1;
    entry = entry[Math.min(seen, entry.length - 1)];
  }
  if (entry.throw) throw new Error(entry.throw);
  return { body: entry.body === undefined ? {} : entry.body };
}

async function playlist_detail(q) { return __pick('playlist_detail'); }
async function song_detail(q) { return __pick('song_detail'); }
async function playlist_track_all(q) { return __pick('playlist_track_all'); }

let userCookie = '';

// 路由里那段（/api/playlist/tracks 的内联表达式）。
async function __route(id, pageLimit, pageOffset) {
  if (pageLimit || pageOffset) {
    const pageData = await fetchNeteasePlaylistTracksPage(id, pageLimit || 48, pageOffset);
    const pageTracks = (pageData.rawTracks || []).map(mapSongRecord).filter(t => t.id);
    return {
      playlist: pageData.playlistMeta || { id, name: '', cover: '', trackCount: 0 },
      tracks: pageTracks,
      offset: pageData.offset,
      limit: pageData.limit,
      nextOffset: pageData.nextOffset,
      hasMore: pageData.hasMore,
      total: pageData.total || Number(pageData.playlistMeta && pageData.playlistMeta.trackCount) || 0,
      partial: true,
    };
  }
  const syncedData = await fetchAllNeteasePlaylistTracks(id);
  const syncedPlaylistMeta = syncedData.playlistMeta || { id, name: '', cover: '', trackCount: 0 };
  const syncedRawTracks = syncedData.rawTracks || [];
  const syncedTracks = syncedRawTracks.map(mapSongRecord).filter(t => t.id);
  if (!syncedPlaylistMeta.trackCount) syncedPlaylistMeta.trackCount = syncedTracks.length;
  return { playlist: syncedPlaylistMeta, tracks: syncedTracks };
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-playlist-tracks-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { ${FUNCTIONS.join(', ')}, __route, __setEnv, __takeLog });\n`;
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

function track(id, name = `歌 ${id}`) {
  return {
    id,
    name,
    ar: [{ id: 1, name: '歌手' }],
    al: { id: 2, name: '专辑', picUrl: '' },
    dt: 200000,
    fee: 0,
  };
}

/** 一份 playlist_detail 应答：`trackIds` 用 id 数组表示。 */
function detailBody(ids, meta = {}) {
  return {
    playlist: {
      id: 100,
      name: '测试歌单',
      coverImgUrl: 'https://p1.music.126.net/pl.jpg',
      trackCount: ids.length,
      trackIds: ids.map((id) => ({ id })),
      tracks: ids.slice(0, 2).map((id) => track(id)),
      ...meta,
    },
  };
}

async function runCase(name, env) {
  const probe = loadProbe();
  probe.__setEnv({ script: env.script || null });
  let result;
  try {
    result = { ok: true, value: await probe.__route(env.id, env.pageLimit, env.pageOffset) };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  }
  return {
    name,
    id: env.id,
    pageLimit: env.pageLimit,
    pageOffset: env.pageOffset,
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

  const PAGE = (name, env) =>
    add(name, { id: '100', pageLimit: env.pageLimit, pageOffset: env.pageOffset, script: env.script });
  const FULL = (name, env) =>
    add(name, { id: '100', pageLimit: 0, pageOffset: 0, script: env.script });

  // ---- 分页路径 ----
  await PAGE('分页：索引命中，song_detail 补详情', {
    pageLimit: 2,
    pageOffset: 0,
    script: {
      playlist_detail: { body: detailBody([1, 2, 3, 4]) },
      song_detail: { body: { songs: [track(1), track(2)] } },
    },
  });
  await PAGE('分页：offset 越界（pageIds 为空）', {
    pageLimit: 2,
    pageOffset: 99,
    script: {
      playlist_detail: { body: detailBody([1, 2, 3]) },
      playlist_track_all: { body: { songs: [], total: 3 } },
      song_detail: { body: { songs: [] } },
    },
  });
  await PAGE('分页：索引失败 → playlist_track_all', {
    pageLimit: 2,
    pageOffset: 0,
    script: {
      playlist_detail: { throw: 'detail down' },
      playlist_track_all: { body: { songs: [track(7), track(8)], total: 40 } },
    },
  });
  // 🔴 `song_detail` 抛错被**内层** catch 吞掉，但 `requestedCount` 已经设过值，
  // 所以第二级（track_all）**不会**触发 —— 结果是空列表 + 正确的 meta/total。
  await PAGE('分页：song_detail 抛错（内层吞掉，不回落）', {
    pageLimit: 1,
    pageOffset: 1,
    script: {
      playlist_detail: { body: detailBody([1, 2, 3]) },
      playlist_track_all: { throw: 'all down' },
      song_detail: { throw: 'detail down' },
    },
  });
  // 索引建不起来（detail 里没有 trackIds 也没有 tracks）→ 第二级 track_all 抛错
  // → 第三级用 `fetchNeteasePlaylistDetailMeta` 的 `tracks` 切片。
  //
  // 🔴 第二级与第三级**共用同一个 `playlist_detail` 桩** —— 所以第三级能拿到数据的
  // 前提是 `playlist_detail` 成功。上面那条「song_detail 抛错」与这条的区别就在这。
  // 🔴 第二级 `playlist_track_all` **没有内层 catch**，抛错会冒泡 → 整个路由失败。
  await PAGE('分页：索引空 + track_all 抛错 → 整条路由失败', {
    pageLimit: 1,
    pageOffset: 1,
    script: {
      // 第一次（建索引）给空，第二次（第三级 meta）给 tracks。
      playlist_detail: [
        { body: { playlist: { id: 100, name: '', trackCount: 3 } } },
        {
          body: {
            playlist: {
              id: 100,
              name: '第三级拿到的歌单',
              trackCount: 3,
              tracks: [track(1), track(2), track(3)],
            },
          },
        },
      ],
      playlist_track_all: { throw: 'all down' },
    },
  });
  // 第二级成功但给空 → 第三级 `fetchNeteasePlaylistDetailMeta` 的 tracks 切片补上。
  await PAGE('分页：track_all 给空 → detail.tracks 切片补上', {
    pageLimit: 1,
    pageOffset: 1,
    script: {
      playlist_detail: [
        { body: { playlist: { id: 100, name: '', trackCount: 3 } } },
        {
          body: {
            playlist: {
              id: 100,
              name: '第三级补上的歌单',
              trackCount: 3,
              tracks: [track(1), track(2), track(3)],
            },
          },
        },
      ],
      playlist_track_all: { body: { songs: [] } },
    },
  });
  // limit 夹逼到 200（上限）—— 断言 `limit` 字段被夹过。
  await PAGE('分页：limit 999 夹到 200', {
    pageLimit: 999,
    pageOffset: 0,
    script: {
      playlist_detail: { body: detailBody([1, 2]) },
      song_detail: { body: { songs: [track(1), track(2)] } },
    },
  });
  await PAGE('分页：limit 0 走默认 48', {
    pageLimit: 0,
    pageOffset: 1,
    script: {
      playlist_detail: { body: detailBody([1, 2]) },
      song_detail: { body: { songs: [track(1)] } },
    },
  });
  await PAGE('分页：song_detail 返回的 id 顺序按 pageIds 排', {
    pageLimit: 3,
    pageOffset: 0,
    script: {
      playlist_detail: { body: detailBody([3, 1, 2]) },
      song_detail: { body: { songs: [track(1), track(2), track(3)] } },
    },
  });
  await PAGE('分页：hasMore（total 有值）', {
    pageLimit: 2,
    pageOffset: 0,
    script: {
      playlist_detail: { body: detailBody([1, 2, 3, 4, 5]) },
      song_detail: { body: { songs: [track(1), track(2)] } },
    },
  });
  await PAGE('分页：hasMore（total 为 0 时按满页判）', {
    pageLimit: 2,
    pageOffset: 0,
    script: {
      playlist_detail: { throw: 'down' },
      playlist_track_all: { body: { songs: [track(1), track(2)] } },
    },
  });

  // ---- 全量路径 ----
  await FULL('全量：两页翻完', {
    script: {
      playlist_detail: { body: detailBody([], { trackCount: 3 }) },
      playlist_track_all: { body: { songs: [track(1), track(2), track(3)] } },
    },
  });
  await FULL('全量：第一页满 500 条 → 翻第二页', {
    script: {
      playlist_detail: { body: detailBody([], { trackCount: 0 }) },
      playlist_track_all: {
        body: { songs: Array.from({ length: 500 }, (_, i) => track(i + 1)) },
      },
    },
  });
  await FULL('全量：track_all 失败 → 用 detail.tracks', {
    script: {
      playlist_detail: { body: detailBody([1, 2]) },
      playlist_track_all: { throw: 'all down' },
    },
  });
  await FULL('全量：detail 也失败', {
    script: {
      playlist_detail: { throw: 'detail down' },
      playlist_track_all: { throw: 'all down' },
    },
  });
  await FULL('全量：去重（同 id 出现两次）', {
    script: {
      playlist_detail: { body: detailBody([], { trackCount: 2 }) },
      playlist_track_all: { body: { songs: [track(1), track(1), track(2)] } },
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
