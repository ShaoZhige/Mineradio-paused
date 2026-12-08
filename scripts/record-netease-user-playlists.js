#!/usr/bin/env node
/**
 * 录制网易云**我的歌单**（`/api/user/playlists`）的编排。
 *
 * 路由块从 `server.js` 按 `if (pn === '…') {` 到 `    return;\n  }\n` 切出来，
 * 三个辅助函数（`fetchAllNeteaseUserPlaylists` / `fetchNeteaseUserPlaylistsPage` /
 * `mergeUniqueNeteasePlaylists`）与 `mapNeteasePlaylistMeta` 也抽**原文** —— 翻页、
 * 去重、`total` 兜底这些规则全在里面，手抄一份等于另写一个实现。
 * 只有 `user_playlist`（真上游）换成按脚本应答的桩，于是 fixture 记下：
 *
 * 1. **上游收到了什么**（`uid` / `limit` / `offset`，含 clamp 结果）；
 * 2. **路由回了什么**（全量 vs 分页两种形状、未登录那条 200）。
 *
 * 两个常量（`NETEASE_PLAYLIST_SYNC_PAGE_SIZE` / `_MAX_PAGES`）也从源码抠，
 * 免得源码改了分辨率、fixture 还照着 200 跑。
 *
 * 用法：
 *   node scripts/record-netease-user-playlists.js --write
 *   node scripts/record-netease-user-playlists.js --check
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
  'netease-user-playlists-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

/** 冻结时钟：路由里 `timestamp: Date.now()` 会进 http 选项，钉住才可复现。 */
const NOW = Date.parse('2026-01-01T00:00:00Z');

const ROUTES = ['/api/user/playlists'];

function extractRoute(source, routePath) {
  const marker = `if (pn === '${routePath}') {`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到路由块 ${routePath}`);
  const endMarker = '\n    return;\n  }\n';
  const end = source.indexOf(endMarker, start);
  if (end < 0) throw new Error(`路由块 ${routePath} 没有预期收尾`);
  // 文件在工作区是 CRLF，切出来的片段统一折成 LF，免得 fixture 里混两种换行。
  return source.slice(start, end + endMarker.length).replace(/\r\n/g, '\n');
}

/** `const NAME = …;` 整行（只认第一个分号，常量行里没有别的分号）。 */
function extractConst(source, name) {
  const marker = `const ${name} =`;
  const at = source.indexOf(marker);
  if (at < 0) throw new Error(`找不到常量 ${name}`);
  const end = source.indexOf(';', at);
  if (end < 0) throw new Error(`常量 ${name} 没有分号收尾`);
  return source.slice(at, end + 1);
}

const HELPERS = [
  'mapNeteasePlaylistMeta',
  'mergeUniqueNeteasePlaylists',
  'fetchAllNeteaseUserPlaylists',
  'fetchNeteaseUserPlaylistsPage',
];

const CONSTS = ['NETEASE_PLAYLIST_SYNC_PAGE_SIZE', 'NETEASE_PLAYLIST_SYNC_MAX_PAGES'];

const PREAMBLE = `
const __realLog = console.log.bind(console);
console.log = () => {};
console.warn = () => {};
console.error = () => {};

const __NOW = ${NOW};
Date.now = () => __NOW;

// ---- server.js 的模块级状态 ----
let userCookie = '';
let __cfg = {};
let __calls = [];
let __response = null;

function __reset(cfg) {
  __cfg = cfg || {};
  userCookie = __cfg.cookie || '';
  __calls = [];
  __response = null;
}

function __takeCalls() { return __calls.slice(); }
function __takeResponse() { return __response; }

const getLoginInfo = async () => __cfg.login || { loggedIn: false };

const sendJSON = (res, data, status) => { __response = { status: status || 200, body: data }; };

// user_playlist：真上游换成桩，只记参数与按脚本应答。
// script.user_playlist.plan 是「第 N 趟回什么」的数组（翻页用例要用）。
function __upstream(args) {
  __calls.push(args);
  const entry = (__cfg.script || {}).user_playlist;
  if (!entry) throw new Error('no script for user_playlist');
  let selected = entry;
  if (entry.plan) {
    const index = __calls.length - 1;
    selected = entry.plan[index] || entry.plan[entry.plan.length - 1];
  }
  if (selected.throw) throw new Error(selected.throw);
  return {
    status: selected.status === undefined ? 200 : selected.status,
    body: selected.body === undefined ? {} : selected.body,
    cookie: [],
  };
}

const user_playlist = async (query) => __upstream({
  uid: query.uid,
  limit: query.limit,
  offset: query.offset,
});

async function __route(pathAndQuery) {
  const url = new URL('http://127.0.0.1' + pathAndQuery);
  const pn = url.pathname;
  const res = {};

${ROUTES.map((route) => extractRoute(fs.readFileSync(SOURCE, 'utf8'), route)).join('\n\n')}

  return null;
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = HELPERS.map((name) => extractSourceFunction(source, name).replace(/\r\n/g, '\n'));
  const consts = CONSTS.map((name) => extractConst(source, name));
  const temp = path.join(ZTEST, `.probe-netease-user-playlists-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { __reset, __takeCalls, __takeResponse, __route, __NOW });\n`;
  const body = `${PREAMBLE}\n\n${consts.join('\n')}\n\n${pieces.join('\n\n')}\n\n${tail}`;
  fs.writeFileSync(temp, body, 'utf8');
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

const LOGIN = { loggedIn: true, userId: '42' };
const COOKIE = 'MUSIC_U=abc; __csrf=xyz';

const playlist = (id, extra) => ({
  id,
  name: `pl-${id}`,
  coverImgUrl: `https://img/${id}`,
  trackCount: 3,
  playCount: 7,
  creator: { nickname: 'shao' },
  ...extra,
});

const fullPage = () =>
  Array.from({ length: 200 }, (_, index) => playlist(index + 1));

const cases = [
  // ---------- 未登录 ----------
  {
    name: '未登录（无 cookie）：200 + 空列表，不是 401',
    cookie: '',
    login: { loggedIn: false },
    query: '/api/user/playlists',
    script: {},
  },
  {
    name: '已登录但 userId 为 0：同样回空列表',
    cookie: COOKIE,
    login: { loggedIn: true, userId: 0 },
    query: '/api/user/playlists',
    script: {},
  },
  {
    name: '未登录但带了分页参数：仍走空列表',
    cookie: '',
    login: { loggedIn: false },
    query: '/api/user/playlists?limit=10&offset=20&paged=',
    script: {},
  },

  // ---------- 全量 ----------
  {
    name: '全量：单页两条',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists',
    script: {
      user_playlist: { body: { playlist: [playlist(1), playlist(2)], total: 2 } },
    },
  },
  {
    name: '全量：满页 + 短页 → 翻两趟',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists',
    script: {
      user_playlist: {
        plan: [
          { body: { playlist: fullPage(), total: 201 } },
          { body: { playlist: [playlist(201)], total: 201 } },
        ],
      },
    },
  },
  {
    name: '全量：total 缺失 → 靠本页不满就停',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists',
    script: { user_playlist: { body: { playlist: [playlist(1), playlist(2)] } } },
  },
  {
    name: '全量：total 小于本页条数 → 一趟就够',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists',
    script: { user_playlist: { body: { playlist: [playlist(1), playlist(2)], total: 1 } } },
  },
  {
    name: '全量：去重（重复 id / id=0 / 无 id 都被丢）',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists',
    script: {
      user_playlist: {
        body: {
          playlist: [
            playlist(1, { name: 'first' }),
            playlist(1, { name: 'dup' }),
            playlist(0, { name: 'zero' }),
            { name: 'no-id' },
            playlist(2, { name: 'second' }),
          ],
          total: 2,
        },
      },
    },
  },
  {
    name: '全量：歌单没有 id（观察 fallback 形状）',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists',
    script: { user_playlist: { body: { playlist: [{ name: 'bare' }], total: 1 } } },
  },
  {
    name: '全量：playlist 不是数组 → 空列表',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists',
    script: { user_playlist: { body: { playlist: null, total: 0 } } },
  },

  // ---------- 分页 ----------
  {
    name: '分页：limit=2&offset=4',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?limit=2&offset=4',
    script: { user_playlist: { body: { playlist: [playlist(5), playlist(6)], total: 10 } } },
  },
  {
    // offset=0 是 falsy ⇒ 这条其实走**全量**。反直觉，专门钉住。
    name: '全量：只给 offset=0（0 是 falsy，不进分页）',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?offset=0',
    script: { user_playlist: { body: { playlist: [playlist(1)], total: 1 } } },
  },
  {
    name: '分页：offset=0 但带 limit=5',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?offset=0&limit=5',
    script: { user_playlist: { body: { playlist: [playlist(1)], total: 9 } } },
  },
  {
    // 分页那条路**不做去重**，所以无 id 的歌单会活到 map 里 —— 这里观察
    // `id: pl.id || (pl && pl.id)` 在 fallback 也没有时到底输出什么。
    name: '分页：歌单没有 id（fallback 也是 undefined）',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?limit=1',
    script: { user_playlist: { body: { playlist: [{ name: 'bare' }], total: 1 } } },
  },
  {
    name: '分页：?paged= 空值也算分页',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?paged=',
    script: { user_playlist: { body: { playlist: [], total: 0 } } },
  },
  {
    name: '分页：limit=5000 → 夹到 200',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?limit=5000',
    script: { user_playlist: { body: { playlist: [playlist(1)], total: 1 } } },
  },
  {
    name: '分页：limit=0&offset=5 → 分页那趟的 limit 落 48',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?limit=0&offset=5',
    script: { user_playlist: { body: { playlist: [], total: 0 } } },
  },
  {
    name: '分页：total 缺省 → hasMore 看本页是否满',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?limit=2',
    script: { user_playlist: { body: { playlist: [playlist(1), playlist(2)] } } },
  },

  // ---------- 参数边界 ----------
  {
    name: 'limit=abc → parseInt 失败 → 走全量',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?limit=abc',
    script: { user_playlist: { body: { playlist: [playlist(1)], total: 1 } } },
  },
  {
    name: 'limit=-3 → 夹成 0 → 走全量',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?limit=-3',
    script: { user_playlist: { body: { playlist: [playlist(1)], total: 1 } } },
  },
  {
    name: 'limit=12abc → parseInt 前缀解析得 12 → 分页',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists?limit=12abc',
    script: { user_playlist: { body: { playlist: [], total: 0 } } },
  },

  // ---------- 失败 ----------
  {
    name: '上游抛错 → 500',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists',
    script: { user_playlist: { throw: 'boom' } },
  },
  {
    name: '上游 500 带体（不抛，按正常流程处理）',
    cookie: COOKIE,
    login: LOGIN,
    query: '/api/user/playlists',
    script: {
      user_playlist: { status: 500, body: { code: 500, message: 'upstream err' } },
    },
  },
];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe();
  const recorded = [];

  for (const item of cases) {
    probe.__reset({ cookie: item.cookie, login: item.login, script: item.script });
    await probe.__route(item.query, 'GET');
    recorded.push({
      name: item.name,
      cookie: item.cookie,
      login: item.login,
      query: item.query,
      script: item.script,
      calls: probe.__takeCalls(),
      result: probe.__takeResponse(),
    });
  }

  const text = recorded.map((item) => JSON.stringify(item)).join('\n') + '\n';

  if (mode === 'write') {
    fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
    process.stdout.write(`写入 ${path.basename(FIXTURE_PATH)}：${recorded.length} 条\n`);
    return;
  }
  const current = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
  if (current !== text) {
    process.stderr.write(
      `漂移：${path.basename(FIXTURE_PATH)} 与 JS 现状不一致（跑 --write 重录）\n`,
    );
    process.exit(1);
  }
  process.stdout.write(`一致 ${path.basename(FIXTURE_PATH)}：${recorded.length} 条\n`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
