#!/usr/bin/env node
/**
 * 录制 `/api/album/detail`（网易云专辑详情）的编排，产出回放 fixture。
 *
 * 切 `handleNeteaseAlbumDetail` + `mapArtists` + `mapSongRecord` 的原文，
 * 桩替换 `album`。录「请求参数 + 最终应答」。
 *
 * 用法：
 *   node scripts/record-netease-album.js --write
 *   node scripts/record-netease-album.js --check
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
  'netease-album-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const FUNCTIONS = ['handleNeteaseAlbumDetail', 'mapArtists', 'mapSongRecord'];

const PREAMBLE = `
let __script = null;
let __log = [];

function __setEnv(cfg) {
  __script = cfg.script || null;
  __log = [];
}
function __takeLog() { return __log.slice(); }

async function album(query) {
  __log.push({ kind: 'album', id: String(query.id) });
  if (!__script) throw new Error('no script for album');
  if (__script.throw) throw new Error(__script.throw);
  return { body: __script.body === undefined ? {} : __script.body };
}

let userCookie = '';
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-netease-album-${process.pid}.js`);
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

/** 一张专辑、两首歌。 */
function albumBody(overrides = {}) {
  return {
    album: {
      id: 32311,
      name: '叶惠美',
      picUrl: 'https://p1.music.126.net/album.jpg',
      publishTime: 1059523200000,
      size: 11,
      artists: [{ id: 6452, name: '周杰伦' }],
    },
    songs: [
      { id: 185811, name: '以父之名', ar: [{ id: 6452, name: '周杰伦' }], al: { id: 32311, name: '叶惠美', picUrl: '' }, dt: 342000, fee: 1 },
      { id: 185809, name: '晴天', ar: [{ id: 6452, name: '周杰伦' }], al: { id: 32311, name: '叶惠美', picUrl: '' }, dt: 269000, fee: 1 },
    ],
    ...overrides,
  };
}

async function runCase(name, env) {
  const probe = loadProbe();
  probe.__setEnv({ script: env.script || null });
  let result;
  try {
    result = {
      ok: true,
      value: await probe.handleNeteaseAlbumDetail(
        env.id === undefined ? '32311' : env.id,
        env.limit,
      ),
    };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  }
  return {
    name,
    id: env.id === undefined ? '32311' : env.id,
    // `limit` 传的是**夹逼之后**的值（路由层的夹逼单独用 routeLimit 记原始 query）。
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

  await add('正常：一张专辑两首歌', { limit: 80, script: { body: albumBody() } });
  // body.songs 与 info.songs **同时**存在且不同 —— 钉「body 层优先」。
  await add('body.songs 与 info.songs 都有且不同（body 优先）', {
    limit: 80,
    script: {
      body: {
        album: { id: 1, name: 'X', songs: [{ id: 999, name: '来自 info' }] },
        songs: [{ id: 1, name: '来自 body' }, { id: 2, name: '也来自 body' }],
      },
    },
  });
  // total 大于 songs.length 的形态（size=99 但只给 1 首）
  await add('size 大于实际返回的歌曲数', {
    limit: 80,
    script: {
      body: { album: { id: 1, name: 'X', size: 99 }, songs: [{ id: 1, name: 's' }] },
    },
  });
  await add('songs 在 info 里而不是 body 顶层', {
    limit: 80,
    script: {
      body: {
        album: { ...albumBody().album, songs: albumBody().songs },
      },
    },
  });
  await add('info 从 body.data.album 取', {
    limit: 80,
    script: { body: { data: { album: albumBody().album }, songs: albumBody().songs } },
  });
  await add('info 从 body.data 取', {
    limit: 80,
    script: { body: { data: albumBody().album, songs: albumBody().songs } },
  });
  await add('body 全空', { limit: 80, script: { body: {} } });
  await add('songs 为空数组', {
    limit: 80,
    script: { body: { album: albumBody().album, songs: [] } },
  });
  await add('songs 里混了缺 id 的', {
    limit: 80,
    script: {
      body: {
        album: albumBody().album,
        songs: [{ id: 1, name: 'a' }, { name: 'no-id' }, { id: 2, name: 'b' }],
      },
    },
  });
  await add('limit 截断到 1 条', { limit: 1, script: { body: albumBody() } });
  await add('publishTime 是 0（未发布）', {
    limit: 80,
    script: { body: { album: { ...albumBody().album, publishTime: 0 } } },
  });
  await add('publishTime 缺失', {
    limit: 80,
    script: { body: { album: { ...albumBody().album, publishTime: undefined } } },
  });
  await add('album 用 ar 而不是 artists', {
    limit: 80,
    script: {
      body: {
        album: { id: 1, name: 'X', ar: [{ id: 9, name: '歌手A' }, { id: 10, name: '歌手B' }] },
        songs: [],
      },
    },
  });
  await add('album 没有 artists，靠 info.artist.name', {
    limit: 80,
    script: {
      body: { album: { id: 1, name: 'X', artist: { name: '单个歌手' } }, songs: [] },
    },
  });
  await add('album 与 info.artist 都没有，靠第一首歌的 artist', {
    limit: 80,
    script: {
      body: {
        album: { id: 1, name: 'X' },
        songs: [{ id: 5, name: 's', ar: [{ id: 7, name: '来自歌曲' }] }],
      },
    },
  });
  await add('trackCount 走 size', {
    limit: 80,
    script: { body: { album: { id: 1, name: 'X', size: 12 }, songs: [] } },
  });
  await add('trackCount 走 trackCount', {
    limit: 80,
    script: { body: { album: { id: 1, name: 'X', trackCount: 7 }, songs: [] } },
  });
  await add('album 抛错', { limit: 80, script: { throw: 'album down' } });
  await add('缺 id（空串）', { limit: 80, id: '', script: null });

  // limit 夹逼（路由层算，这里录原始 query 与夹逼后的值）
  for (const [raw, expected] of [
    ['80', 80],
    ['0', 80],
    ['abc', 80],
    ['999', 120],
    ['1', 10],
    ['55abc', 55],
    ['', 80],
  ]) {
    await add(`limit 夹逼：「${raw}」→ ${expected}`, {
      limit: expected,
      routeLimit: raw,
      script: { body: albumBody() },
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
