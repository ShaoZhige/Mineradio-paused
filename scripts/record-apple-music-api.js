#!/usr/bin/env node
// 录制 `server/apple-music-api.js` 的行为，供 Rust 侧回放比对。
//
// 与其它录制器的两个不同点：
//   1. 模块里有两份**模块级**缓存（歌单列表 / 歌词）。每个用例都重新 require，
//      否则前一条用例的缓存会漏进后一条。唯一需要「跨实例」的用例（歌词缓存不绑
//      requester）在同一个实例里跑两步表达。
//   2. `Date.now` 要被替换成脚本化的读数，且**每次读数都记录下来**。Rust 侧按同一
//      序列消费 —— now 的调用次数一旦和 JS 不一致，后面的值就会错位，比对照样能抓到。
//
// 用法：node scripts/record-apple-music-api.js --write | --check

const fs = require('fs');
const path = require('path');

const OUT = path.join(
  __dirname,
  '..',
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'apple-music-api-cases.jsonl',
);
const MODULE = path.join(__dirname, '..', 'server', 'apple-music-api.js');
const NOW = 1_700_000_000_000;

// ── 桩 ────────────────────────────────────────────────────────────────────

function freshApi() {
  delete require.cache[require.resolve(MODULE)];
  return require(MODULE);
}

// 每次读 `now()` 推进 `step` 毫秒，并把返回过的值按序记下来。
function makeClock(base, step) {
  const readings = [];
  const now = () => {
    const value = base + step * readings.length;
    readings.push(value);
    return value;
  };
  return { now, readings };
}

// 按脚本回应：`{ answer }` 正常返回，`{ throw }` 抛异常，`{ hang: true }` 永不 resolve。
function makeRequester(script) {
  const calls = [];
  let index = 0;
  const fn = async (op, args) => {
    calls.push({ op, args: args === undefined ? null : JSON.parse(JSON.stringify(args)) });
    const step = script[Math.min(index, script.length - 1)];
    index += 1;
    if (!step) return { ok: true, data: {} };
    if (step.throw !== undefined) throw new Error(step.throw);
    if (step.hang) return new Promise(() => {});
    return step.answer;
  };
  fn.calls = calls;
  return fn;
}

// 「同样的读数重复很多次」压成一个，回放里游标耗尽后就停在最后一个值，等价。
function compactReadings(readings) {
  if (readings.length <= 1) return readings;
  const first = readings[0];
  if (readings.every((value) => value === first)) return [first];
  return readings;
}

// ── 执行 ──────────────────────────────────────────────────────────────────

const PURE_FNS = new Set([
  'mapAppleMusicSong',
  'mapAppleMusicPlaylist',
  'dedupeAppleMusicSongs',
  'appleMusicArtwork',
]);

async function runCase(spec) {
  const api = freshApi();
  const clock = makeClock(spec.clock.base, spec.clock.step || 0);
  const realNow = Date.now;
  Date.now = clock.now;
  if (process.env.AMDBG) {
    console.error('DBG', JSON.stringify(spec.note.slice(0, 16)), typeof clock.now, typeof Date.now);
  }

  const requesters = {};
  for (const [name, script] of Object.entries(spec.requesters || {})) {
    requesters[name] = makeRequester(script);
  }
  if (!requesters.main) requesters.main = makeRequester([]);

  // `none` 是「传 undefined 进去」的哨兵 —— 对应 companion 还没起来。
  const requesterFor = (name) => {
    if (!name) return requesters.main;
    if (name === 'none') return undefined;
    return requesters[name];
  };

  const results = [];
  try {
    for (const step of spec.steps) {
      const requester = requesterFor(step.requester);
      try {
        const fn = api[step.fn];
        if (typeof fn !== 'function') throw new Error('no such export: ' + step.fn);
        const value = PURE_FNS.has(step.fn)
          ? fn(...step.args)
          : await fn(requester, ...step.args);
        results.push({ ok: true, value: value === undefined ? null : value });
      } catch (err) {
        if (process.env.AMDBG && spec.note.indexOf('正常一页') >= 0) {
          console.error('STACK', err && err.stack);
          console.error('NOW TYPE', typeof Date.now, String(Date.now && Date.now.name));
        }
        results.push({ ok: false, error: (err && err.message) || String(err) });
      }
    }
  } finally {
    Date.now = realNow;
  }

  const calls = {};
  for (const [name, fn] of Object.entries(requesters)) {
    calls[name] = fn.calls;
  }

  return {
    note: spec.note,
    clock: spec.clock,
    requesters: spec.requesters || {},
    steps: spec.steps,
    readings: compactReadings(clock.readings),
    calls,
    results,
  };
}

// ── 用例样本 ──────────────────────────────────────────────────────────────

function caseOf(note, steps, options) {
  const opts = options || {};
  return {
    note,
    clock: opts.clock || { base: NOW, step: 0 },
    requesters: opts.requesters || {},
    steps,
  };
}

function songItem(overrides) {
  return {
    id: '1440857781',
    attributes: Object.assign(
      {
        name: '夜曲',
        artistName: '周杰伦',
        albumName: '十一月的萧邦',
        durationInMillis: 226_000,
        isrc: 'TWK971100001',
        artwork: { url: 'https://is1.mzstatic.com/image/{w}x{h}bb.jpg' },
        catalogAlbums: [{ id: '1440857188' }],
        catalogArtists: [{ id: '300117743', name: '周杰伦' }],
        playParams: { kind: 'song', catalogId: '1440857781' },
      },
      overrides || {},
    ),
  };
}

function playlistItem(overrides) {
  return {
    id: 'p.abc123',
    attributes: Object.assign(
      {
        name: '通勤歌单',
        artistName: 'Shao',
        trackCount: 42,
        canEdit: true,
        isFavoritePlaylist: false,
        artwork: { url: 'https://is1.mzstatic.com/image/{w}bb.jpg' },
      },
      overrides || {},
    ),
  };
}

function searchAnswer(items, extra) {
  return { answer: { ok: true, data: Object.assign({ items }, extra || {}) } };
}

// ── 用例 ──────────────────────────────────────────────────────────────────

function build() {
  const lines = [];

  // ── 纯映射：歌曲 ─────────────────────────────────────────────────────
  lines.push(
    caseOf('完整字段：逐键取值与键序', [
      { fn: 'mapAppleMusicSong', args: [songItem(), 0, '夜曲'] },
    ]),
  );
  lines.push(
    caseOf('id 判定：纯数字可播', [
      { fn: 'mapAppleMusicSong', args: [{ id: '123', attributes: { name: 'x' } }, 0, ''] },
    ]),
  );
  lines.push(
    caseOf('id 判定：i. 前缀可播（资料库歌曲）', [
      {
        fn: 'mapAppleMusicSong',
        args: [{ id: 'i.abc_DEF-1.2', attributes: { name: 'x' } }, 0, ''],
      },
    ]),
  );
  lines.push(
    caseOf('id 判定：a. 前缀且带 catalogId 才可播，直接用那个数字', [
      {
        fn: 'mapAppleMusicSong',
        args: [
          { id: 'a.6825256856', attributes: { name: 'x', playParams: { catalogId: '6825256856' } } },
          0,
          '',
        ],
      },
    ]),
  );
  lines.push(
    caseOf('id 判定：a. 前缀但没有 catalogId → 不可播（艺人条目）', [
      { fn: 'mapAppleMusicSong', args: [{ id: 'a.6824409350', attributes: { name: '某艺人' } }, 0, ''] },
    ]),
  );
  lines.push(
    caseOf('id 判定：a. 前缀但 catalogId 不是数字 → 不可播', [
      {
        fn: 'mapAppleMusicSong',
        args: [{ id: 'a.1', attributes: { name: 'x', playParams: { catalogId: 'abc' } } }, 0, ''],
      },
    ]),
  );
  lines.push(
    caseOf('id 判定：缺 id / 缺 name 都返回 null', [
      { fn: 'mapAppleMusicSong', args: [{ attributes: { name: 'x' } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1' }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [null, 0, ''] },
    ]),
  );
  lines.push(
    caseOf('id 判定：i. 带 catalogId 时 catalogId 用参数里的数字', [
      {
        fn: 'mapAppleMusicSong',
        args: [{ id: 'i.xyz', attributes: { name: 'x', playParams: { catalogId: '999' } } }, 0, ''],
      },
    ]),
  );
  lines.push(
    caseOf('kind 判定：musicVideo 拒、空串放行、数字当字符串比', [
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', playParams: { kind: 'musicVideo' } } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', playParams: { kind: '' } } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', playParams: { kind: 5 } } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', playParams: { kind: 0 } } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', playParams: { kind: 'SONG' } } }, 0, ''] },
    ]),
  );
  lines.push(
    caseOf('时长：只认 JSON 数字，字符串落到 0，负数被拉平，.5 进位', [
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', durationInMillis: 230_500 } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', durationInMillis: '230000' } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', durationInMillis: -5 } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', durationInMillis: 499 } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', durationInMillis: 500 } }, 0, ''] },
    ]),
  );
  lines.push(
    caseOf('艺人：数组非空但全无名字时不回退到 artistName', [
      {
        fn: 'mapAppleMusicSong',
        args: [
          { id: '1', attributes: { name: 'x', artistName: 'A / B', catalogArtists: [{ id: '7' }] } },
          0,
          '',
        ],
      },
    ]),
  );
  lines.push(
    caseOf('艺人：数组为空时用 artistName；数组里空名字被剔掉', [
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', artistName: 'A / B' } }, 0, ''] },
      {
        fn: 'mapAppleMusicSong',
        args: [
          {
            id: '1',
            attributes: {
              name: 'x',
              catalogArtists: [
                { id: '1', name: '甲' },
                { id: '2', name: '' },
                { id: '3', name: '乙' },
              ],
            },
          },
          0,
          '',
        ],
      },
    ]),
  );
  lines.push(
    caseOf('封面：{w}x{h} 模板填成 600，缺 artwork 给空串', [
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', artwork: { url: 'a/{w}x{h}bb.jpg' } } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', artwork: { url: 'a/{w}.jpg' } } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x' } }, 0, ''] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x', artwork: null } }, 0, ''] },
    ]),
  );
  lines.push(
    caseOf('索引与关键词原样带出', [
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x' } }, 17, '周杰伦 夜曲'] },
      { fn: 'mapAppleMusicSong', args: [{ id: '1', attributes: { name: 'x' } }, 0, ''] },
    ]),
  );

  // ── 纯映射：歌单 ─────────────────────────────────────────────────────
  lines.push(caseOf('歌单完整字段', [{ fn: 'mapAppleMusicPlaylist', args: [playlistItem(), 3] }]));
  lines.push(
    caseOf('歌单：canEdit 是 === true，1 不算；trackCount 只认 safe integer', [
      { fn: 'mapAppleMusicPlaylist', args: [playlistItem({ canEdit: 1, isFavoritePlaylist: true }), 0] },
      { fn: 'mapAppleMusicPlaylist', args: [playlistItem({ trackCount: '42' }), 0] },
      { fn: 'mapAppleMusicPlaylist', args: [playlistItem({ trackCount: -1 }), 0] },
      { fn: 'mapAppleMusicPlaylist', args: [playlistItem({ trackCount: 12.5 }), 0] },
    ]),
  );
  lines.push(
    caseOf('歌单：缺 id / 缺 name 返回 null', [
      { fn: 'mapAppleMusicPlaylist', args: [{ attributes: { name: 'x' } }, 0] },
      { fn: 'mapAppleMusicPlaylist', args: [{ id: 'p.1' }, 0] },
      { fn: 'mapAppleMusicPlaylist', args: [null, 0] },
    ]),
  );

  // ── 纯映射：去重与封面 ───────────────────────────────────────────────
  lines.push(
    caseOf('去重：id+name+artist 三元组，大小写不敏感，空名与 null 丢弃', [
      {
        fn: 'dedupeAppleMusicSongs',
        args: [
          [
            { id: '1', name: 'Song', artist: 'A' },
            { id: '1', name: 'song', artist: 'a' },
            { id: '1', name: 'song', artist: 'B' },
            { id: '2', name: '' },
            null,
          ],
        ],
      },
    ]),
  );
  lines.push(
    caseOf('封面模板：三步替换的顺序', [
      { fn: 'appleMusicArtwork', args: ['https://x/{w}x{h}bb.jpg'] },
      { fn: 'appleMusicArtwork', args: ['https://x/{w}bb.jpg'] },
      { fn: 'appleMusicArtwork', args: ['https://x/{h}bb.jpg'] },
      { fn: 'appleMusicArtwork', args: [''] },
    ]),
  );

  // ── 搜索 ────────────────────────────────────────────────────────────
  lines.push(
    caseOf('搜索：正常三首，第二首重复被去掉', [{ fn: 'handleAppleMusicSearch', args: ['夜曲', 8, 0] }], {
      requesters: {
        main: [
          searchAnswer([
            songItem(),
            songItem({ name: '夜曲' }),
            songItem({ id: '2', name: '稻香', playParams: { catalogId: '2' } }),
          ]),
        ],
      },
    }),
  );
  lines.push(
    caseOf('搜索：空关键词不碰 requester，也没有 error 字段', [
      { fn: 'handleAppleMusicSearch', args: ['   ', 8, 0] },
    ], { requesters: { main: [searchAnswer([])] } }),
  );
  lines.push(
    caseOf('搜索：空关键词 + 无 requester（configured 是 false 但没 error）', [
      { fn: 'handleAppleMusicSearch', args: ['', 8, 0], requester: 'none' },
    ]),
  );
  lines.push(
    caseOf('搜索：null 关键词当空串', [{ fn: 'handleAppleMusicSearch', args: [null, 8, 0] }]),
  );
  lines.push(
    caseOf('搜索：auth-required 的专属文案', [{ fn: 'handleAppleMusicSearch', args: ['x'] }], {
      requesters: { main: [{ answer: { ok: false, error: 'auth-required' } }] },
    }),
  );
  lines.push(
    caseOf('搜索：ok:false 但没 error 字段 → request-failed + 通用文案', [
      { fn: 'handleAppleMusicSearch', args: ['x'] },
    ], { requesters: { main: [{ answer: { ok: false } }] } }),
  );
  lines.push(
    caseOf('搜索：requester 抛异常会穿出 handler', [{ fn: 'handleAppleMusicSearch', args: ['x'] }], {
      requesters: { main: [{ throw: 'companion gone' }] },
    }),
  );
  lines.push(
    caseOf('搜索：items 不是数组时当空', [{ fn: 'handleAppleMusicSearch', args: ['x'] }], {
      requesters: { main: [{ answer: { ok: true, data: { items: 'nope' } } }] },
    }),
  );
  lines.push(
    caseOf('搜索：nextOffset 给字符串时不认，回落到 offset+items.length', [
      { fn: 'handleAppleMusicSearch', args: ['x', 5, 10] },
    ], {
      requesters: {
        main: [searchAnswer([songItem(), songItem({ id: '9', name: 'y' })], { nextOffset: '40' })],
      },
    }),
  );
  lines.push(
    caseOf('搜索：nextOffset 与 hasMore 原样透出', [{ fn: 'handleAppleMusicSearch', args: ['x'] }], {
      requesters: { main: [searchAnswer([songItem()], { nextOffset: 40, hasMore: true })] },
    }),
  );
  lines.push(
    caseOf('搜索：结果全被过滤时给「没有匹配结果」', [{ fn: 'handleAppleMusicSearch', args: ['x'] }], {
      requesters: { main: [searchAnswer([{ id: 'a.1', attributes: { name: '艺人' } }])] },
    }),
  );
  lines.push(
    caseOf('搜索：limit 归一化（字符串 12 / 0 兜底 8 / 100 夹到 20 / 8.7 截断）', [
      { fn: 'handleAppleMusicSearch', args: ['x', '12', 0] },
      { fn: 'handleAppleMusicSearch', args: ['x', 0, 0] },
      { fn: 'handleAppleMusicSearch', args: ['x', 100, 0] },
      { fn: 'handleAppleMusicSearch', args: ['x', 8.7, -5] },
    ], {
      requesters: {
        main: [
          searchAnswer([songItem()]),
          searchAnswer([songItem()]),
          searchAnswer([songItem()]),
          searchAnswer([
            songItem({ id: '1', name: 'a', playParams: { catalogId: '1' } }),
            songItem({ id: '2', name: 'b', playParams: { catalogId: '2' } }),
            songItem({ id: '3', name: 'c', playParams: { catalogId: '3' } }),
            songItem({ id: '4', name: 'd', playParams: { catalogId: '4' } }),
            songItem({ id: '5', name: 'e', playParams: { catalogId: '5' } }),
            songItem({ id: '6', name: 'f', playParams: { catalogId: '6' } }),
            songItem({ id: '7', name: 'g', playParams: { catalogId: '7' } }),
            songItem({ id: '8', name: 'h', playParams: { catalogId: '8' } }),
            songItem({ id: '9', name: 'i', playParams: { catalogId: '9' } }),
            songItem({ id: '10', name: 'j', playParams: { catalogId: '10' } }),
          ]),
        ],
      },
    }),
  );

  // ── 歌单列表 ────────────────────────────────────────────────────────
  lines.push(
    caseOf('歌单：正常一页', [{ fn: 'handleAppleMusicPlaylists', args: [25, 0] }], {
      requesters: {
        main: [searchAnswer([playlistItem()], { total: 7, nextOffset: 1, hasMore: true })],
      },
    }),
  );
  lines.push(
    caseOf('歌单：无 requester', [
      { fn: 'handleAppleMusicPlaylists', args: [25, 0], requester: 'none' },
    ]),
  );
  lines.push(
    caseOf('歌单：缓存命中（第二步不再打 requester）', [
      { fn: 'handleAppleMusicPlaylists', args: [25, 0] },
      { fn: 'handleAppleMusicPlaylists', args: [25, 0] },
    ], { requesters: { main: [searchAnswer([playlistItem()])] } }),
  );
  lines.push(
    caseOf('歌单：缓存过期（每次读时钟前进 130 秒）', [
      { fn: 'handleAppleMusicPlaylists', args: [25, 0] },
      { fn: 'handleAppleMusicPlaylists', args: [25, 0] },
    ], {
      clock: { base: NOW, step: 130_000 },
      requesters: {
        main: [searchAnswer([playlistItem()]), searchAnswer([playlistItem({ name: '第二份' })])],
      },
    }),
  );
  // TTL 的**内侧**：60 秒仍该命中。只有「过期」用例的话，把常量从 120 秒改成 20 秒也不会红。
  lines.push(
    caseOf('歌单：60 秒后仍命中（TTL 常量内侧）', [
      { fn: 'handleAppleMusicPlaylists', args: [25, 0] },
      { fn: 'handleAppleMusicPlaylists', args: [25, 0] },
    ], {
      clock: { base: NOW, step: 60_000 },
      requesters: { main: [searchAnswer([playlistItem()])] },
    }),
  );
  lines.push(
    caseOf('歌单：换 requester 后缓存整体作废', [
      { fn: 'handleAppleMusicPlaylists', args: [25, 0], requester: 'main' },
      { fn: 'handleAppleMusicPlaylists', args: [25, 0], requester: 'other' },
      { fn: 'handleAppleMusicPlaylists', args: [25, 0], requester: 'main' },
    ], {
      requesters: {
        main: [searchAnswer([playlistItem({ name: 'A' })]), searchAnswer([playlistItem({ name: 'A2' })])],
        other: [searchAnswer([playlistItem({ name: 'B' })])],
      },
    }),
  );
  lines.push(
    caseOf('歌单：key 用归一化后的 limit|offset（25 与 "25" 命中同一格）', [
      { fn: 'handleAppleMusicPlaylists', args: [25, 0] },
      { fn: 'handleAppleMusicPlaylists', args: ['25', '0'] },
    ], { requesters: { main: [searchAnswer([playlistItem()])] } }),
  );
  lines.push(
    caseOf('歌单：ok:false 的文案', [{ fn: 'handleAppleMusicPlaylists', args: [25, 0] }], {
      requesters: { main: [{ answer: { ok: false, error: 'auth-required' } }] },
    }),
  );

  // ── 歌单曲目 ────────────────────────────────────────────────────────
  lines.push(
    caseOf('曲目：键是 tracks（不是 songs）', [
      { fn: 'handleAppleMusicPlaylistTracks', args: ['p.abc123', 100, 0] },
    ], { requesters: { main: [searchAnswer([songItem()], { nextOffset: 1 })] } }),
  );
  lines.push(
    caseOf('曲目：非法 id 一律 invalid-playlist，且没有 message', [
      { fn: 'handleAppleMusicPlaylistTracks', args: ['', 25, 0] },
      { fn: 'handleAppleMusicPlaylistTracks', args: ['p.a b', 25, 0] },
      { fn: 'handleAppleMusicPlaylistTracks', args: ['p.' + 'a'.repeat(255), 25, 0] },
      { fn: 'handleAppleMusicPlaylistTracks', args: [null, 25, 0] },
    ]),
  );
  lines.push(
    caseOf('曲目：非法 id 时 configured 仍是 !!requester（无 requester 就是 false）', [
      { fn: 'handleAppleMusicPlaylistTracks', args: ['', 25, 0], requester: 'none' },
    ]),
  );
  lines.push(
    caseOf('曲目：无 requester', [
      { fn: 'handleAppleMusicPlaylistTracks', args: ['p.abc123', 25, 0], requester: 'none' },
    ]),
  );
  lines.push(
    caseOf('曲目：ok:false 的文案', [{ fn: 'handleAppleMusicPlaylistTracks', args: ['p.abc123', 25, 0] }], {
      requesters: { main: [{ answer: { ok: false, error: 'auth-required' } }] },
    }),
  );

  // ── 曲目数 ──────────────────────────────────────────────────────────
  lines.push(
    caseOf('曲目数：四个都问到', [
      { fn: 'handleAppleMusicPlaylistCounts', args: [['p.a', 'p.b', 'p.c', 'p.d']] },
    ], {
      requesters: {
        main: [
          { answer: { ok: true, data: { total: 10 } } },
          { answer: { ok: true, data: { total: 20 } } },
          { answer: { ok: true, data: { total: 0 } } },
          { answer: { ok: true, data: { total: 40 } } },
        ],
      },
    }),
  );
  lines.push(
    caseOf('曲目数：超过 4 个只问前 4 个', [
      { fn: 'handleAppleMusicPlaylistCounts', args: [['p.a', 'p.b', 'p.c', 'p.d', 'p.e']] },
    ], {
      requesters: {
        main: [
          { answer: { ok: true, data: { total: 1 } } },
          { answer: { ok: true, data: { total: 2 } } },
          { answer: { ok: true, data: { total: 3 } } },
          { answer: { ok: true, data: { total: 4 } } },
        ],
      },
    }),
  );
  lines.push(
    caseOf('曲目数：非 p. 前缀先被过滤，filter 在 slice 之前', [
      { fn: 'handleAppleMusicPlaylistCounts', args: [['i.x', null, 'p.a', 'a.b', 'p.c', 'p.d', 'p.e']] },
    ], {
      requesters: {
        main: [
          { answer: { ok: true, data: { total: 7 } } },
          { answer: { ok: true, data: { total: 8 } } },
          { answer: { ok: true, data: { total: 9 } } },
        ],
      },
    }),
  );
  lines.push(
    caseOf('曲目数：空数组 / 非数组都给空 counts 与空 error', [
      { fn: 'handleAppleMusicPlaylistCounts', args: [[]] },
      { fn: 'handleAppleMusicPlaylistCounts', args: [null] },
      { fn: 'handleAppleMusicPlaylistCounts', args: ['p.a'] },
    ]),
  );
  lines.push(
    caseOf('曲目数：无 requester 时 error 是 RUNTIME_UNAVAILABLE', [
      { fn: 'handleAppleMusicPlaylistCounts', args: [['p.a']], requester: 'none' },
    ]),
  );
  lines.push(
    caseOf('曲目数：某个请求抛异常只跳过它', [
      { fn: 'handleAppleMusicPlaylistCounts', args: [['p.a', 'p.b']] },
    ], {
      requesters: {
        main: [{ throw: 'boom' }, { answer: { ok: true, data: { total: 5 } } }],
      },
    }),
  );
  lines.push(
    caseOf('曲目数：超时（race 先到）当没读到', [
      { fn: 'handleAppleMusicPlaylistCounts', args: [['p.a', 'p.b']] },
    ], {
      requesters: {
        main: [{ hang: true }, { answer: { ok: true, data: { total: 5 } } }],
      },
    }),
  );
  lines.push(
    caseOf('曲目数：total 不是 safe integer 时跳过', [
      { fn: 'handleAppleMusicPlaylistCounts', args: [['p.a', 'p.b', 'p.c', 'p.d']] },
    ], {
      requesters: {
        main: [
          { answer: { ok: true, data: { total: '12' } } },
          { answer: { ok: true, data: { total: 12.5 } } },
          { answer: { ok: true, data: { total: -3 } } },
          { answer: { ok: true } },
        ],
      },
    }),
  );
  lines.push(
    caseOf('曲目数：ok:true 但 data 是空对象也跳过', [
      { fn: 'handleAppleMusicPlaylistCounts', args: [['p.a']] },
    ], { requesters: { main: [{ answer: { ok: true, data: {} } }] } }),
  );
  lines.push(
    caseOf('曲目数：时钟每次读前进 800ms，第三个之前预算就见底（break）', [
      { fn: 'handleAppleMusicPlaylistCounts', args: [['p.a', 'p.b', 'p.c']] },
    ], {
      clock: { base: NOW, step: 800 },
      requesters: {
        main: [
          { answer: { ok: true, data: { total: 1 } } },
          { answer: { ok: true, data: { total: 2 } } },
          { answer: { ok: true, data: { total: 3 } } },
        ],
      },
    }),
  );

  // ── 歌词 ────────────────────────────────────────────────────────────
  const TTML = [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/itunes/lyrics">',
    '<body><div>',
    '<p begin="0.0" end="2.0"><span begin="0.0" end="1.0">夜</span><span begin="1.0" end="2.0">曲</span></p>',
    '<p begin="2.0" end="4.5"><span begin="2.0" end="4.5">一群嗜血的蚂蚁</span></p>',
    '</div></body></tt>',
  ].join('');

  lines.push(
    caseOf('歌词：id 不是纯数字（i. / a. / 空）都拒，且没有 configured', [
      { fn: 'handleAppleMusicLyric', args: ['i.abc'] },
      { fn: 'handleAppleMusicLyric', args: ['a.1'] },
      { fn: 'handleAppleMusicLyric', args: [''] },
      { fn: 'handleAppleMusicLyric', args: [null] },
    ]),
  );
  lines.push(
    caseOf('歌词：无 requester', [
      { fn: 'handleAppleMusicLyric', args: ['1440857781'], requester: 'none' },
    ]),
  );
  lines.push(
    caseOf('歌词：正常 TTML 转出逐字', [{ fn: 'handleAppleMusicLyric', args: ['1440857781'] }], {
      requesters: { main: [{ answer: { ok: true, data: { ttml: TTML } } }] },
    }),
  );
  lines.push(
    caseOf('歌词：空 ttml → lyrics-unavailable（会缓存）', [
      { fn: 'handleAppleMusicLyric', args: ['1440857781'] },
    ], { requesters: { main: [{ answer: { ok: true, data: {} } }] } }),
  );
  lines.push(
    caseOf('歌词：ttml 有内容但转不出来 → lyric-unusable（不缓存）', [
      { fn: 'handleAppleMusicLyric', args: ['1440857781'] },
    ], { requesters: { main: [{ answer: { ok: true, data: { ttml: '<tt><body></body></tt>' } } }] } }),
  );
  lines.push(
    caseOf('歌词：requester 抛异常 → request-failed', [
      { fn: 'handleAppleMusicLyric', args: ['1440857781'] },
    ], { requesters: { main: [{ throw: 'companion timeout' }] } }),
  );
  lines.push(
    caseOf('歌词：ok:false 带 error 时用它', [{ fn: 'handleAppleMusicLyric', args: ['1440857781'] }], {
      requesters: { main: [{ answer: { ok: false, error: 'auth-required' } }] },
    }),
  );
  lines.push(
    caseOf('歌词：命中缓存后不再打 requester', [
      { fn: 'handleAppleMusicLyric', args: ['1440857781'] },
      { fn: 'handleAppleMusicLyric', args: ['1440857781'] },
    ], { requesters: { main: [{ answer: { ok: true, data: { ttml: TTML } } }] } }),
  );
  lines.push(
    caseOf('歌词：缓存过期（每次读时钟前进 31 分钟）', [
      { fn: 'handleAppleMusicLyric', args: ['1440857781'] },
      { fn: 'handleAppleMusicLyric', args: ['1440857781'] },
    ], {
      clock: { base: NOW, step: 31 * 60 * 1000 },
      requesters: {
        main: [
          { answer: { ok: true, data: { ttml: TTML } } },
          { answer: { ok: true, data: { ttml: '' } } },
        ],
      },
    }),
  );
  // TTL 内侧：20 分钟仍命中。
  lines.push(
    caseOf('歌词：20 分钟后仍命中（TTL 常量内侧）', [
      { fn: 'handleAppleMusicLyric', args: ['1440857781'] },
      { fn: 'handleAppleMusicLyric', args: ['1440857781'] },
    ], {
      clock: { base: NOW, step: 20 * 60 * 1000 },
      requesters: { main: [{ answer: { ok: true, data: { ttml: TTML } } }] },
    }),
  );
  lines.push(
    caseOf('歌词：换 requester 仍命中缓存（歌词缓存不绑 requester）', [
      { fn: 'handleAppleMusicLyric', args: ['1440857781'], requester: 'main' },
      { fn: 'handleAppleMusicLyric', args: ['1440857781'], requester: 'other' },
    ], {
      requesters: {
        main: [{ answer: { ok: true, data: { ttml: TTML } } }],
        other: [{ answer: { ok: true, data: { ttml: '' } } }],
      },
    }),
  );
  lines.push(
    caseOf('歌词：id 前后空白被 trim', [
      { fn: 'handleAppleMusicLyric', args: ['  1440857781  '] },
      { fn: 'handleAppleMusicLyric', args: [' i.abc '] },
    ]),
  );

  return lines;
}

// ── CLI ───────────────────────────────────────────────────────────────────

async function main() {
  // `hang` 用例里 handler 的 `Promise.race` 计时器是 `unref()` 过的（生产代码怕它拖住进程），
  // 脚本里如果没有别的活动句柄，事件循环会直接空掉、进程提前退出，fixture 根本没写出去。
  const keepAlive = setInterval(() => {}, 1000);
  // 必须串行：每个用例都要改全局 `Date.now`，并行会互相覆盖。
  const cases = [];
  try {
    for (const spec of build()) cases.push(await runCase(spec));
  } finally {
    clearInterval(keepAlive);
  }
  const body = cases.map((item) => JSON.stringify(item)).join('\n') + '\n';
  if (process.argv.includes('--write')) {
    fs.writeFileSync(OUT, body, 'utf8');
    console.log(`wrote ${cases.length} cases → ${path.relative(process.cwd(), OUT)}`);
    return;
  }
  const current = fs.existsSync(OUT) ? fs.readFileSync(OUT, 'utf8') : '';
  if (current !== body) {
    console.error('fixture 与 JS 行为不一致，重跑 `npm run amapi:record`');
    process.exit(1);
  }
  console.log(`ok: ${cases.length} cases match`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
