#!/usr/bin/env node
/**
 * 录制 `/api/discover/home`（网易云首页推荐）的编排，产出回放 fixture。
 *
 * 切 `handleDiscoverHome` + 它依赖的三个映射（`mapDiscoverPlaylist`、`mapSongRecord`、
 * `mapArtists`）原文，桩替换 `getLoginInfo` 与三条上游（`personalized` /
 * `recommend_resource` / `recommend_songs`）。
 *
 * 🔴 `Date.now()` 在函数里被用了一次（`updatedAt`）。录制时直接把它钉死 —— 否则
 * fixture 每跑一次就漂一次。Rust 侧对应地接一个 `now_millis` 参数。
 *
 * 用法：
 *   node scripts/record-discover-home.js --write
 *   node scripts/record-discover-home.js --check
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
  'discover-home-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const FUNCTIONS = [
  'mapSongRecord',
  'mapArtists',
  'mapDiscoverPlaylist',
  'mapDailyRecommendationSongs',
  'handleDiscoverHome',
];

/** `updatedAt` 用的固定时刻（2023-11-15T06:13:20Z，凑个整）。 */
const FIXED_NOW = 1700000000000;

const PREAMBLE = `
const __FIXED_NOW = ${FIXED_NOW};
Date.now = () => __FIXED_NOW;

let __script = null;
let __log = [];

function __setEnv(cfg) {
  __script = cfg || null;
  __log = [];
}
function __takeLog() { return __log.slice(); }

/** 一个桩上游：记录入参，按 script 抛错或回 body。 */
async function __upstream(op, query) {
  __log.push({
    op,
    limit: query && query.limit === undefined ? null : query.limit,
    hasCookie: !!(query && query.cookie),
  });
  const plan = __script && __script[op];
  if (!plan) throw new Error('no script for ' + op);
  if (plan.throw) throw new Error(plan.throw);
  return { body: plan.body === undefined ? {} : plan.body };
}

async function personalized(query) { return __upstream('personalized', query); }
async function recommend_resource(query) { return __upstream('resource', query); }
async function recommend_songs(query) { return __upstream('songs', query); }

async function getLoginInfo() {
  __log.push({ op: 'login' });
  if (!__script || !__script.login) return { loggedIn: false };
  if (__script.login.throw) throw new Error(__script.login.throw);
  return __script.login.value;
}

let userCookie = '';
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-discover-home-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { handleDiscoverHome, mapDiscoverPlaylist, mapSongRecord, __setEnv, __takeLog });\n`;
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

/** 一张推荐歌单。 */
function playlist(id, overrides = {}) {
  return {
    id,
    name: `歌单 ${id}`,
    picUrl: `https://p1.music.126.net/${id}.jpg`,
    trackCount: 12,
    playCount: 3456,
    creator: { nickname: '创建者' },
    ...overrides,
  };
}

/** 一首歌（`cloudsearch` / `recommend/songs` 的形状）。 */
function song(id, overrides = {}) {
  return {
    id,
    name: `歌曲 ${id}`,
    ar: [{ id: 900 + id, name: `歌手 ${id}` }],
    al: { id: 800 + id, name: `专辑 ${id}`, picUrl: `https://p2.music.126.net/${id}.jpg` },
    dt: 240000,
    fee: 0,
    ...overrides,
  };
}

const LOGGED_IN = {
  loggedIn: true,
  userId: 42,
  nickname: '小明',
  avatar: 'https://p3.music.126.net/avatar.jpg',
  vipType: 11,
};

async function runCase(name, env) {
  const probe = loadProbe();
  probe.__setEnv(env.script || null);
  let result;
  try {
    const value = await probe.handleDiscoverHome();
    result = { ok: true, value };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  }
  return {
    name,
    // 未登录时 JS 一次都不出网，脚本里的 login 决定走哪个分支。
    loggedInHint: !!(env.script && env.script.login && env.script.login.value && env.script.login.value.loggedIn),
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

  const login = { value: LOGGED_IN };

  await add('未登录：starter 形状', {
    script: { login: { value: { loggedIn: false, vipType: 0 } } },
  });
  await add('登录但没有 userId', {
    script: {
      login: { value: { loggedIn: true, nickname: '' } },
      personalized: { body: { result: [playlist(1)] } },
      resource: { body: { recommend: [playlist(2)] } },
      songs: { body: { data: { dailySongs: [song(3)] } } },
    },
  });

  await add('三路都正常', {
    script: {
      login,
      personalized: { body: { result: [playlist(1), playlist(2), playlist(3)] } },
      resource: { body: { recommend: [playlist(11)] } },
      songs: { body: { data: { dailySongs: [song(21), song(22)] } } },
    },
  });
  await add('personalized 用 data 键', {
    script: {
      login,
      personalized: { body: { data: [playlist(4)] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('resource 用 data 键', {
    script: {
      login,
      personalized: { body: { result: [] } },
      resource: { body: { data: [playlist(5)] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });

  // 三条上游各自抛错：`allSettled` 只看 fulfilled 的那几条。
  await add('personalized 抛错', {
    script: {
      login,
      personalized: { throw: 'personalized down' },
      resource: { body: { recommend: [playlist(6)] } },
      songs: { body: { data: { dailySongs: [song(7)] } } },
    },
  });
  await add('resource 抛错', {
    script: {
      login,
      personalized: { body: { result: [playlist(8)] } },
      resource: { throw: 'resource down' },
      songs: { body: { data: { dailySongs: [song(9)] } } },
    },
  });
  await add('songs 抛错', {
    script: {
      login,
      personalized: { body: { result: [playlist(10)] } },
      resource: { body: { recommend: [] } },
      songs: { throw: 'songs down' },
    },
  });
  await add('三路全抛错', {
    script: {
      login,
      personalized: { throw: 'a' },
      resource: { throw: 'b' },
      songs: { throw: 'c' },
    },
  });

  // 歌单过滤与上限。
  await add('推荐歌单超过 8 条被截断', {
    script: {
      login,
      personalized: { body: { result: Array.from({ length: 12 }, (_, i) => playlist(i + 1)) } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('私人推荐超过 6 条被截断', {
    script: {
      login,
      personalized: { body: { result: [] } },
      resource: { body: { recommend: Array.from({ length: 9 }, (_, i) => playlist(i + 20)) } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('私人 + 公开合计超过 10 条', {
    script: {
      login,
      personalized: { body: { result: Array.from({ length: 8 }, (_, i) => playlist(i + 1)) } },
      resource: { body: { recommend: Array.from({ length: 6 }, (_, i) => playlist(i + 40)) } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('歌单缺 id', {
    script: {
      login,
      personalized: { body: { result: [{ name: '没 id 的歌单' }, playlist(61)] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('歌单缺 name', {
    script: {
      login,
      personalized: { body: { result: [{ id: 62 }, playlist(63)] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('歌单用 resourceId / creativeId', {
    script: {
      login,
      personalized: {
        body: { result: [{ resourceId: 71, name: '用 resourceId' }, { creativeId: 72, name: '用 creativeId' }] },
      },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('歌单封面走四条链', {
    script: {
      login,
      personalized: {
        body: {
          result: [
            { id: 81, name: 'a', coverImgUrl: 'https://x/81.jpg' },
            { id: 82, name: 'b', coverUrl: 'https://x/82.jpg' },
            { id: 83, name: 'c', uiElement: { image: { imageUrl: 'https://x/83.jpg' } } },
            { id: 84, name: 'd' },
          ],
        },
      },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('歌单 creator 用 user / 缺昵称', {
    script: {
      login,
      personalized: {
        body: {
          result: [
            { id: 91, name: 'a', user: { name: '用户名' } },
            { id: 92, name: 'b', creator: { name: '创作者' } },
            { id: 93, name: 'c', creator: '不是对象' },
          ],
        },
      },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('歌单 playCount 用 playcount、trackCount 回退', {
    script: {
      login,
      personalized: {
        body: {
          result: [
            { id: 101, name: 'a', playcount: 7, songCount: 3 },
            { id: 102, name: 'b', programCount: 5 },
            { id: 103, name: 'c' },
          ],
        },
      },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('歌单是 null 与字符串', {
    script: {
      login,
      personalized: { body: { result: [null, 'string', playlist(111)] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });

  // 每日推荐的三个 raw 来源。
  await add('songs 用 body.data.recommend', {
    script: {
      login,
      personalized: { body: { result: [] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { recommend: [song(121)] } } },
    },
  });
  await add('songs 用 body.recommend', {
    script: {
      login,
      personalized: { body: { result: [] } },
      resource: { body: { recommend: [] } },
      songs: { body: { recommend: [song(131)] } },
    },
  });
  await add('songs 的 dailySongs 优先于 recommend', {
    script: {
      login,
      personalized: { body: { result: [] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [song(141)], recommend: [song(142)] } } },
    },
  });
  await add('每日推荐缺 id 或 name 被过滤', {
    script: {
      login,
      personalized: { body: { result: [] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [{ name: '没 id' }, { id: 151 }, song(152)] } } },
    },
  });
  await add('每日推荐 raw 不是数组', {
    script: {
      login,
      personalized: { body: { result: [] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: 'nope' } } },
    },
  });
  await add('每日推荐是 null 元素', {
    script: {
      login,
      personalized: { body: { result: [] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [null, song(161)] } } },
    },
  });

  // 非数组 raw：personalized 那条**会抛**（`(x || []).map` 没有 Array.isArray 保护）。
  await add('personalized 的 result 不是数组（抛 TypeError）', {
    script: {
      login,
      personalized: { body: { result: 'nope' } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('resource 的 recommend 不是数组（不抛，走空）', {
    script: {
      login,
      personalized: { body: { result: [] } },
      resource: { body: { recommend: 'nope' } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });

  // body 缺失 / 为 null。
  await add('三路 body 都是空对象', {
    script: { login, personalized: { body: {} }, resource: { body: {} }, songs: { body: {} } },
  });
  await add('三路 body 都是 null', {
    script: { login, personalized: { body: null }, resource: { body: null }, songs: { body: null } },
  });

  // 登录信息字段缺失。
  await add('登录但没有昵称与头像', {
    script: {
      login: { value: { loggedIn: true, userId: 7 } },
      personalized: { body: { result: [] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('nickname / avatar 是空串', {
    script: {
      login: { value: { loggedIn: true, userId: 8, nickname: '', avatar: '' } },
      personalized: { body: { result: [] } },
      resource: { body: { recommend: [] } },
      songs: { body: { data: { dailySongs: [] } } },
    },
  });
  await add('getLoginInfo 抛错', {
    script: { login: { throw: 'login down' } },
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
