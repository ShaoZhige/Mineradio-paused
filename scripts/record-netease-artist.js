#!/usr/bin/env node
/**
 * 录制 `/api/artist/detail`（网易云歌手详情）的编排，产出回放 fixture。
 *
 * 路由那段是**内联表达式**（三次 try/catch + 空 songs 走 top_song + 组装），
 * 没有具名函数可切 —— 照抄进 `__buildArtist`。桩替换三条上游。
 *
 * 用法：
 *   node scripts/record-netease-artist.js --write
 *   node scripts/record-netease-artist.js --check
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
  'netease-artist-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const FUNCTIONS = ['mapSongRecord', 'mapArtists'];

const PREAMBLE = `
let __script = null;
let __log = [];

function __setEnv(cfg) {
  __script = cfg.script || null;
  __log = [];
}
function __takeLog() { return __log.slice(); }

function __pick(kind) {
  __log.push({ kind });
  if (!__script || !__script[kind]) throw new Error('no script for ' + kind);
  const entry = __script[kind];
  if (entry.throw) throw new Error(entry.throw);
  return { body: entry.body === undefined ? {} : entry.body };
}

async function artist_detail(q) { return __pick('artist_detail'); }
async function artist_songs(q) { return __pick('artist_songs'); }
async function artist_top_song(q) { return __pick('artist_top_song'); }

// 路由里那段（/api/artist/detail 的内联表达式，去掉 sendJSON 与参数解析）。
async function __buildArtist(id, limit) {
  let detailBody = {};
  try {
    const detail = await artist_detail({ id, cookie: '', timestamp: 0 });
    detailBody = detail.body || detail || {};
  } catch (e) { /* console.warn */ }
  let rawSongs = [];
  try {
    const list = await artist_songs({ id, order: 'hot', limit, offset: 0, cookie: '', timestamp: 0 });
    const b = list.body || list || {};
    rawSongs = (b.songs || (b.data && b.data.songs) || []);
  } catch (e) { /* console.warn */ }
  if (!rawSongs.length) {
    const top = await artist_top_song({ id, cookie: '', timestamp: 0 });
    const b = top.body || top || {};
    rawSongs = b.songs || [];
  }
  const artist = detailBody.artist || (detailBody.data && (detailBody.data.artist || detailBody.data)) || {};
  const songs = rawSongs.map(mapSongRecord).filter(s => s.id).slice(0, limit);
  return {
    id,
    artist: {
      id: artist.id || id,
      name: artist.name || artist.artistName || '',
      avatar: artist.avatar || artist.cover || artist.picUrl || artist.img1v1Url || '',
      brief: artist.briefDesc || artist.description || artist.desc || '',
      musicSize: artist.musicSize || artist.songSize || 0,
      albumSize: artist.albumSize || 0,
    },
    songs,
    body: detailBody,
  };
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-netease-artist-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { ${FUNCTIONS.join(', ')}, __buildArtist, __setEnv, __takeLog });\n`;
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

function song(id, name = `歌 ${id}`) {
  return {
    id,
    name,
    ar: [{ id: 6452, name: '周杰伦' }],
    al: { id: 1, name: '专辑', picUrl: '' },
    dt: 200000,
    fee: 1,
  };
}

function detailBody(overrides = {}) {
  return {
    artist: {
      id: 6452,
      name: '周杰伦',
      avatar: 'https://p1.music.126.net/av.jpg',
      briefDesc: '华语歌手',
      musicSize: 500,
      albumSize: 40,
    },
    ...overrides,
  };
}

async function runCase(name, env) {
  const probe = loadProbe();
  probe.__setEnv({ script: env.script || null });
  let result;
  try {
    result = { ok: true, value: await probe.__buildArtist(env.id === undefined ? '6452' : env.id, env.limit) };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  }
  return {
    name,
    id: env.id === undefined ? '6452' : env.id,
    limit: env.limit,
    routeLimit: env.routeLimit === undefined ? null : env.routeLimit,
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

  await add('三条都成功', {
    limit: 30,
    script: {
      artist_detail: { body: detailBody() },
      artist_songs: { body: { songs: [song(1), song(2)] } },
    },
  });
  await add('detail 失败（其余成功）', {
    limit: 30,
    script: {
      artist_detail: { throw: 'detail down' },
      artist_songs: { body: { songs: [song(1)] } },
    },
  });
  await add('songs 失败 → 走 top_song', {
    limit: 30,
    script: {
      artist_detail: { body: detailBody() },
      artist_songs: { throw: 'songs down' },
      artist_top_song: { body: { songs: [song(3), song(4)] } },
    },
  });
  await add('songs 为空 → 走 top_song', {
    limit: 30,
    script: {
      artist_detail: { body: detailBody() },
      artist_songs: { body: { songs: [] } },
      artist_top_song: { body: { songs: [song(5)] } },
    },
  });
  await add('songs 从 data.songs 取', {
    limit: 30,
    script: {
      artist_detail: { body: detailBody() },
      artist_songs: { body: { data: { songs: [song(6)] } } },
    },
  });
  await add('top_song 也失败 → 整个抛错', {
    limit: 30,
    script: {
      artist_detail: { body: detailBody() },
      artist_songs: { throw: 'songs down' },
      artist_top_song: { throw: 'top down' },
    },
  });
  await add('artist 从 detailBody.data.artist 取', {
    limit: 30,
    script: {
      artist_detail: { body: { data: { artist: { id: 7, name: '从 data.artist' } } } },
      artist_songs: { body: { songs: [] } },
      artist_top_song: { body: { songs: [] } },
    },
  });
  await add('artist 从 detailBody.data 取', {
    limit: 30,
    script: {
      artist_detail: { body: { data: { id: 8, name: '从 data' } } },
      artist_songs: { body: { songs: [] } },
      artist_top_song: { body: { songs: [] } },
    },
  });
  await add('artist 字段全缺', {
    limit: 30,
    script: {
      artist_detail: { body: {} },
      artist_songs: { body: { songs: [] } },
      artist_top_song: { body: { songs: [] } },
    },
  });
  await add('avatar / brief 走次级字段', {
    limit: 30,
    script: {
      artist_detail: {
        body: { artist: { id: 9, img1v1Url: 'https://x/v1.jpg', desc: '描述' } },
      },
      artist_songs: { body: { songs: [] } },
      artist_top_song: { body: { songs: [] } },
    },
  });
  await add('avatar 与 img1v1Url 都有（avatar 优先）', {
    limit: 30,
    script: {
      artist_detail: {
        body: { artist: { id: 1, avatar: 'https://x/avatar.jpg', img1v1Url: 'https://x/v1.jpg' } },
      },
      artist_songs: { body: { songs: [] } },
      artist_top_song: { body: { songs: [] } },
    },
  });
  await add('brief 与 desc 都有（briefDesc 优先）', {
    limit: 30,
    script: {
      artist_detail: {
        body: { artist: { id: 1, briefDesc: '简介', description: '描述', desc: '简' } },
      },
      artist_songs: { body: { songs: [] } },
      artist_top_song: { body: { songs: [] } },
    },
  });
  await add('musicSize 走 songSize', {
    limit: 30,
    script: {
      artist_detail: { body: { artist: { id: 1, songSize: 77 } } },
      artist_songs: { body: { songs: [] } },
      artist_top_song: { body: { songs: [] } },
    },
  });
  await add('前几条缺 id（先滤后截）', {
    limit: 2,
    script: {
      artist_detail: { body: detailBody() },
      artist_songs: {
        body: { songs: [{ name: 'no-1' }, { name: 'no-2' }, song(1), song(2)] },
      },
    },
  });
  await add('limit 截断到 1 条', {
    limit: 1,
    script: {
      artist_detail: { body: detailBody() },
      artist_songs: { body: { songs: [song(1), song(2), song(3)] } },
    },
  });

  for (const [raw, expected] of [
    ['30', 30],
    ['0', 30],
    ['abc', 30],
    ['999', 80],
    ['1', 10],
    ['', 30],
  ]) {
    await add(`limit 夹逼：「${raw}」→ ${expected}`, {
      limit: expected,
      routeLimit: raw,
      script: {
        artist_detail: { body: detailBody() },
        artist_songs: { body: { songs: [] } },
        artist_top_song: { body: { songs: [] } },
      },
    });
  }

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
