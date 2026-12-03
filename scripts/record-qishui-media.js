#!/usr/bin/env node
/**
 * `server/qishui-api.js` 的**媒体条目 / 歌单 / 评论 / 歌词抽取**层录制器。
 *
 * 与其它汽水录制器一样：源码原样写进 `server/` 下的临时文件（相对 require 不能跨目录），
 * 末尾追加 `module.exports.__probe = {…}` 再 require。
 *
 * 这一刀唯一的外部状态是 `Date.now()`（歌词缓存的 `cachedAt` 与 TTL 判定），
 * 在**顶层用例求值之前**就钉住。歌词缓存本身也通过 `__probe` 暴露出来，
 * 让"映射一首歌顺手写了缓存"这件事可被逐条比对。
 *
 * 用法：`node scripts/record-qishui-media.js --write` / `--check`。
 */
const fs = require('fs');
const path = require('path');

const ROOT = path.join(__dirname, '..');
const OUT = path.join(
  ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'qishui-media-cases.jsonl',
);

const FIXED_NOW = Date.UTC(2026, 5, 1, 12, 0, 0);

function loadProbe() {
  const source = fs.readFileSync(path.join(ROOT, 'server', 'qishui-api.js'), 'utf8');
  const temp = path.join(ROOT, 'server', `.probe-qishui-media-${process.pid}.js`);
  fs.writeFileSync(
    temp,
    `${source}
module.exports.__probe = {
  extractQishuiMediaList,
  qishuiArtists,
  qishuiLyricPayload,
  cacheQishuiLyric,
  mapQishuiMedia,
  dedupeQishuiSongs,
  mapQishuiMediaList,
  qishuiPlaylistLikeName,
  qishuiPlaylistPrimaryLikeName,
  qishuiPlaylistIdFromItem,
  qishuiPlaylistNameFromItem,
  qishuiPlaylistCoverFromItem,
  qishuiPlaylistTrackCountFromItem,
  extractQishuiPlaylistCards,
  buildQishuiVirtualPlaylist,
  buildQishuiFeedPlaylist,
  mapQishuiPublicItem,
  qishuiSearchComparable,
  qishuiPublicSearchScore,
  rankQishuiPublicSongs,
  extractQishuiPcSearchItems,
  qishuiCollectionIds,
  qishuiWriteEnabled,
  extractQishuiCommentList,
  mapQishuiComment,
  qishuiLyricTextFromNode,
  extractQishuiLyrics,
  qishuiPrimaryTrackFromV2,
  qishuiTrackPlayerFromV2,
  collectQishuiTrackV2Streams,
  qishuiSeoVipOnlySignal,
  qishuiUrlWithAuth,
  qishuiVipClientHint,
  qishuiSeoPlaybackResult,
  qishuiRestriction,
  qishuiUnknownMembership,
  readLyricCache: (id) => qishuiLyricCache.get(id),
};
`,
    'utf8',
  );
  try {
    delete require.cache[temp];
    return require(temp).__probe;
  } finally {
    try {
      fs.unlinkSync(temp);
    } catch (error) {
      /* 清理失败不该让录制失败 */
    }
  }
}

const probe = loadProbe();

// 钉住时钟：必须在任何用例求值之前。
Date.now = () => FIXED_NOW;

const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

/** 映射一首歌时顺手写进歌词缓存的那份 payload。 */
function cacheOf(id) {
  return id ? probe.readLyricCache(id) : null;
}

// ---------- extractQishuiMediaList ----------

record('extract-media-list', 'data.media_list 直取', [{ data: { media_list: [{ id: 1 }] } }], () =>
  probe.extractQishuiMediaList({ data: { media_list: [{ id: 1 }] } }),
);
record(
  'extract-media-list',
  'media_resources 优先于 songs',
  [{ data: { media_resources: [{ id: 'a' }], songs: [{ id: 'b' }, { id: 'c' }] } }],
  () =>
    probe.extractQishuiMediaList({
      data: { media_resources: [{ id: 'a' }], songs: [{ id: 'b' }, { id: 'c' }] },
    }),
);
record('extract-media-list', '空数组不短路，继续深度扫描', [{ data: { media_list: [], blocks: [{ items: [{ id: 'x' }] }] } }], () =>
  probe.extractQishuiMediaList({ data: { media_list: [], blocks: [{ items: [{ id: 'x' }] }] } }),
);
record('extract-media-list', 'payload 自身就是数组', [[{ base_info: {}, id: 2 }, { nope: 1 }]], () =>
  probe.extractQishuiMediaList([{ base_info: {}, id: 2 }, { nope: 1 }]),
);
record('extract-media-list', 'null payload', [null], () => probe.extractQishuiMediaList(null));
record('extract-media-list', '没有任何媒体数组', [{ data: { a: 1, b: { c: 2 } } }], () =>
  probe.extractQishuiMediaList({ data: { a: 1, b: { c: 2 } } }),
);
record(
  'extract-media-list',
  '两组候选：取元素更多的那组',
  [{ data: { first: [{ id: 1 }], second: [{ id: 2 }, { id: 3 }] } }],
  () => probe.extractQishuiMediaList({ data: { first: [{ id: 1 }], second: [{ id: 2 }, { id: 3 }] } }),
);
record(
  'extract-media-list',
  '两组候选元素相同：保留先找到的',
  [{ data: { first: [{ id: 1 }], second: [{ id: 2 }] } }],
  () => probe.extractQishuiMediaList({ data: { first: [{ id: 1 }], second: [{ id: 2 }] } }),
);
record(
  'extract-media-list',
  '深度超过 4 不再往下',
  [{ data: { a: { b: { c: { d: { e: { items: [{ id: 'deep' }] } } } } } } }],
  () =>
    probe.extractQishuiMediaList({
      data: { a: { b: { c: { d: { e: { items: [{ id: 'deep' }] } } } } } },
    }),
);

// ---------- qishuiArtists ----------

const emptyObj = {};
function artistsCase(note, related, base, display, track, media) {
  const args = [related, base, display, track, media];
  record('artists', note, args, () => probe.qishuiArtists(related, base, display, track, media));
}

artistsCase('relation 里两条，去重同名', { artists: [{ name: 'A', id: 1 }, { name: 'A', id: 2 }, { name: 'B', id: 3 }] }, emptyObj, emptyObj, emptyObj, emptyObj);
artistsCase('artist_links 带 display_name', { artist_links: [{ display_name: '张三', open_id: 'o1' }] }, emptyObj, emptyObj, emptyObj, emptyObj);
artistsCase('base.artists 命中', emptyObj, { artists: [{ name: '李四' }] }, emptyObj, emptyObj, emptyObj);
artistsCase('display.artists 命中', emptyObj, emptyObj, { artists: [{ name: '王五' }] }, emptyObj, emptyObj);
artistsCase('track.artists 命中', emptyObj, emptyObj, emptyObj, { artists: [{ name: '赵六' }] }, emptyObj);
artistsCase('media.artists 命中', emptyObj, emptyObj, emptyObj, emptyObj, { artists: [{ name: '孙七' }] });
artistsCase('都没有链接，用 artist_name 拆分', emptyObj, { artist_name: 'A / B , C & D' }, emptyObj, emptyObj, emptyObj);
artistsCase('链接存在时忽略 fallback', { artists: [{ name: '真名' }] }, { artist_name: '假名' }, emptyObj, emptyObj, emptyObj);
artistsCase('fallback 全角分号不拆', emptyObj, { artist_name: '甲；乙' }, emptyObj, emptyObj, emptyObj);
artistsCase('item.id 为 0 时 id 是空串', { artists: [{ name: '零号', id: 0 }] }, emptyObj, emptyObj, emptyObj, emptyObj);
artistsCase('item 是字符串（无 name）', { artists: ['纯字符串'] }, emptyObj, emptyObj, emptyObj, emptyObj);
artistsCase('名字含首尾空白要压缩', { artists: [{ name: '  A    B  ' }] }, emptyObj, emptyObj, emptyObj, emptyObj);

// ---------- 歌词 payload 与缓存 ----------

const displayWithLyric = {
  lyric_info: {
    content: '[0,1000]<0,500,0>Hello<500,500,0> world',
    lang_translations: [{ lyric_entity: { content: '[0,1000]<0,500,0>你好<500,500,0> 世界' } }],
  },
};
const trackEmpty = {};
const baseEmpty = {};
record(
  'lyric-payload',
  '带逐字歌词与翻译',
  [displayWithLyric, trackEmpty, baseEmpty, 'song-1'],
  () => {
    const payload = probe.qishuiLyricPayload(displayWithLyric, trackEmpty, baseEmpty, 'song-1');
    return { payload, cache: cacheOf('song-1') };
  },
);
const lyricEntityOnly = { lyric_info: { lyric_entity: { content: '第一行\n第二行' } } };
record('lyric-payload', 'lyric_entity.content', [lyricEntityOnly, trackEmpty, baseEmpty, 'song-2'], () => {
  const payload = probe.qishuiLyricPayload(lyricEntityOnly, trackEmpty, baseEmpty, 'song-2');
  return { payload, cache: cacheOf('song-2') };
});
const lyricAsString = { lyric_info: { lyric: '纯文本歌词' } };
record('lyric-payload', 'lyric 是字符串', [lyricAsString, trackEmpty, baseEmpty, 'song-3'], () => {
  const payload = probe.qishuiLyricPayload(lyricAsString, trackEmpty, baseEmpty, 'song-3');
  return { payload, cache: cacheOf('song-3') };
});
const emptyLyric = { lyric_info: { content: '   ' } };
record('lyric-payload', '空歌词不写缓存', [emptyLyric, trackEmpty, baseEmpty, 'song-4'], () => {
  const payload = probe.qishuiLyricPayload(emptyLyric, trackEmpty, baseEmpty, 'song-4');
  return { payload, cache: cacheOf('song-4') };
});
const translationOnly = {
  lyric_info: { lang_translations: [{ content: '[0,500]<0,500,0>译' }] },
};
record('lyric-payload', '只有翻译也算有歌词', [translationOnly, trackEmpty, baseEmpty, 'song-5'], () => {
  const payload = probe.qishuiLyricPayload(translationOnly, trackEmpty, baseEmpty, 'song-5');
  return { payload, cache: cacheOf('song-5') };
});
record('lyric-payload', 'id 为空不写缓存', [displayWithLyric, trackEmpty, baseEmpty, ''], () => {
  const payload = probe.qishuiLyricPayload(displayWithLyric, trackEmpty, baseEmpty, '');
  return { payload, cache: null };
});

record('cache-lyric', '逐字转换后落缓存', ['id-a', '[0,1000]<0,500,0>A', '', 'src'], () =>
  probe.cacheQishuiLyric('id-a', '[0,1000]<0,500,0>A', '', 'src'),
);
record('cache-lyric', '没有歌词返回 null', ['id-b', '', '', 'src'], () =>
  probe.cacheQishuiLyric('id-b', '', '', 'src'),
);
record('cache-lyric', 'id 为空返回 null', ['', '一段词', '', 'src'], () =>
  probe.cacheQishuiLyric('', '一段词', '', 'src'),
);
record('cache-lyric', 'source 缺省', ['id-c', '一段词', '译文', ''], () =>
  probe.cacheQishuiLyric('id-c', '一段词', '译文', ''),
);

// ---------- mapQishuiMedia ----------

function mediaCase(note, raw, index, query, opts) {
  const args = [raw, index, query, opts || null];
  record('map-media', note, args, () => {
    const song = probe.mapQishuiMedia(raw, index, query, opts);
    return { song, cache: song ? cacheOf(song.id) : null };
  });
}

mediaCase(
  'entity/media/track/base_info 全套',
  {
    entity: {
      media: {
        base_info: { id: 1001, name: '曲名', duration: 215, album_name: '专辑', author: '作者' },
        display_info: { cover_url: 'https://p3.douyinpic.com/cover.jpeg' },
        related_info: {
          artists: [{ name: '歌手甲', id: 11 }, { name: '歌手乙', id: 12 }],
          album_link: { name: '专辑链接', cover_url: 'https://x/album.jpg' },
        },
        track: { label_info: { only_vip_playable: true } },
      },
    },
  },
  0,
  '曲名',
  null,
);
mediaCase('扁平 raw 自带 id/name', { id: 'flat-1', name: '扁平曲', duration_ms: 180000 }, 3, 'q', null);
mediaCase('缺 id 用兜底 id', { name: '无 id 曲' }, 7, '查询', null);
mediaCase('缺 name 返回 null', { id: 'only-id' }, 0, 'q', null);
mediaCase('directPlayable 为 true', { id: 'd1', name: '直连曲' }, 0, 'q', { directPlayable: true });
mediaCase('directPlayable 为假值字符串', { id: 'd2', name: '直连曲2' }, 0, 'q', { directPlayable: '' });
mediaCase(
  'fee 走真值：字符串 "0" 也算收费',
  { id: 'f1', name: '收费', track: { label_info: { only_vip_playable: '0' } } },
  0,
  'q',
  null,
);
mediaCase(
  'fee 为数字 0 不算收费',
  { id: 'f2', name: '免费', track: { label_info: { only_vip_playable: 0 } } },
  0,
  'q',
  null,
);
mediaCase(
  '时长按毫秒归一',
  { id: 't1', name: '长曲', base_info: { duration_ms: 245678 } },
  0,
  'q',
  null,
);
mediaCase('时长小于 1000 按秒', { id: 't2', name: '短曲', base_info: { duration: 59 } }, 0, 'q', null);
mediaCase(
  '封面优先 display.cover_url 再加尺寸后缀',
  {
    id: 'c1',
    name: '封面曲',
    display_info: { cover_url: 'https://p3.douyinpic.com/c.jpeg' },
    base_info: { cover_url: 'https://p3.douyinpic.com/b.jpeg' },
  },
  0,
  'q',
  null,
);
mediaCase(
  'popularity 取 play_count',
  { id: 'p1', name: '热度曲', related_info: { play_count: 1234 } },
  0,
  'q',
  null,
);
mediaCase(
  '歌手只有一个时 artist 就是它',
  { id: 'a1', name: '单歌手', related_info: { artists: [{ name: '独唱' }] } },
  0,
  'q',
  null,
);
mediaCase(
  '没有歌手时回落到 author',
  { id: 'a2', name: '无歌手', author: '佚名' },
  0,
  'q',
  null,
);
mediaCase('raw 是字符串：取不到 name', 'just-a-string', 0, 'q', null);
mediaCase('raw 是 0：当作空对象', 0, 0, 'q', null);
mediaCase(
  '查询串带特殊字符原样带出',
  { id: 'q1', name: '查询曲' },
  2,
  'a b/c',
  null,
);

record('dedupe-songs', '按 providerSongId 去重', [[{ id: 'x', providerSongId: 'y' }, { id: 'x' }, { id: 'z' }]], () =>
  probe.dedupeQishuiSongs([{ id: 'x', providerSongId: 'y' }, { id: 'x' }, { id: 'z' }]),
);
record('dedupe-songs', '没有 id 的条目丢弃', [[{ name: '无 id' }, { id: 'k' }]], () =>
  probe.dedupeQishuiSongs([{ name: '无 id' }, { id: 'k' }]),
);

const mediaListInput = [
  { id: 'm1', name: '第一首', base_info: { duration: 100 } },
  { id: 'm1', name: '重复', base_info: { duration: 100 } },
  { name: '没有 id' },
  { id: 'm2', name: '第二首' },
];
record('map-media-list', '两条有效 + 一条重复 + 一条缺 id', [mediaListInput, 'q', null], () => {
  const songs = probe.mapQishuiMediaList(mediaListInput, 'q', null);
  return { songs, caches: songs.map((song) => ({ id: song.id, cache: cacheOf(song.id) })) };
});

// ---------- 歌单名字与计数 ----------

[
  ['我喜欢', true],
  ['我的收藏', true],
  ['FAVORITE list', true],
  ['Liked Songs', true],
  ['普通歌单', false],
  ['', false],
  [null, false],
  [123, false],
].forEach(([name, _]) => {
  record('playlist-like-name', String(name), [name], () => probe.qishuiPlaylistLikeName(name));
});

[
  ['我喜欢', true],
  ['我的收藏', false],
  ['favorite', true],
  ['LIKED', true],
  ['普通', false],
].forEach(([name]) => {
  record('playlist-primary-like-name', String(name), [name], () =>
    probe.qishuiPlaylistPrimaryLikeName(name),
  );
});

record('playlist-id', 'playlist_id 优先', [{ playlist_id: 'p1', id: 'p2' }], () =>
  probe.qishuiPlaylistIdFromItem({ playlist_id: 'p1', id: 'p2' }),
);
record('playlist-id', 'collectionId', [{ collectionId: 'c1' }], () =>
  probe.qishuiPlaylistIdFromItem({ collectionId: 'c1' }),
);
record('playlist-id', 'server_id 兜底', [{ server_id: 's1' }], () =>
  probe.qishuiPlaylistIdFromItem({ server_id: 's1' }),
);
record('playlist-id', '都没有', [{}], () => probe.qishuiPlaylistIdFromItem({}));
record('playlist-id', 'null 入参', [null], () => probe.qishuiPlaylistIdFromItem(null));
record('playlist-name', 'title 优先', [{ title: '标题', name: '名字' }], () =>
  probe.qishuiPlaylistNameFromItem({ title: '标题', name: '名字' }),
);
record('playlist-name', 'display_title', [{ display_title: '展示' }], () =>
  probe.qishuiPlaylistNameFromItem({ display_title: '展示' }),
);
record('playlist-cover', '带后缀', [{ cover_url: 'https://p3.douyinpic.com/a.jpg' }], () =>
  probe.qishuiPlaylistCoverFromItem({ cover_url: 'https://p3.douyinpic.com/a.jpg' }),
);
record('playlist-cover', 'avatar 兜底', [{ avatar: 'https://p3.douyinpic.com/v.jpg' }], () =>
  probe.qishuiPlaylistCoverFromItem({ avatar: 'https://p3.douyinpic.com/v.jpg' }),
);
record('playlist-cover', '都没有', [{}], () => probe.qishuiPlaylistCoverFromItem({}));
record('playlist-count', 'count_tracks', [{ count_tracks: 12 }], () =>
  probe.qishuiPlaylistTrackCountFromItem({ count_tracks: 12 }),
);
record('playlist-count', '字符串数字', [{ total: '34' }], () =>
  probe.qishuiPlaylistTrackCountFromItem({ total: '34' }),
);
record('playlist-count', '非数字给 0', [{ count: 'many' }], () =>
  probe.qishuiPlaylistTrackCountFromItem({ count: 'many' }),
);

// ---------- 歌单卡片 ----------

const cardPayload = {
  data: {
    blocks: [
      {
        playlist: {
          id: 'pl-1',
          title: '每日推荐',
          count_tracks: 30,
          cover_url: 'https://p3.douyinpic.com/pl.jpg',
          play_count: 88,
          creator_name: '编辑',
        },
      },
    ],
  },
};
record('playlist-cards', '标准 playlist 字段', [cardPayload], () =>
  probe.extractQishuiPlaylistCards(cardPayload),
);
record(
  'playlist-cards',
  'node 自身作为候选（type 标记）',
  [{ data: { item: { id: 'pl-2', name: '我的歌单', type: 'playlist' } } }],
  () => probe.extractQishuiPlaylistCards({ data: { item: { id: 'pl-2', name: '我的歌单', type: 'playlist' } } }),
);
record(
  'playlist-cards',
  '数量 0 且名字不像歌单 → 丢弃',
  [{ data: { items: [{ id: 'pl-3', name: '某张卡' }] } }],
  () => probe.extractQishuiPlaylistCards({ data: { items: [{ id: 'pl-3', name: '某张卡' }] } }),
);
record(
  'playlist-cards',
  '数量 0 但名字是「喜欢」→ 保留',
  [{ data: { items: [{ id: 'pl-4', name: '我喜欢的音乐' }] } }],
  () => probe.extractQishuiPlaylistCards({ data: { items: [{ id: 'pl-4', name: '我喜欢的音乐' }] } }),
);
record(
  'playlist-cards',
  '同一 id|name 只出一次',
  [
    {
      data: {
        a: { playlist: { id: 'dup', name: '重名', count: 3 }, id: 'dup', name: '重名', count: 3 },
      },
    },
  ],
  () =>
    probe.extractQishuiPlaylistCards({
      data: {
        a: { playlist: { id: 'dup', name: '重名', count: 3 }, id: 'dup', name: '重名', count: 3 },
      },
    }),
);
record(
  'playlist-cards',
  'creator 回落到 owner.nickname',
  [{ data: { x: { collection: { id: 'pl-5', name: '收藏夹', count: 5, owner: { nickname: '小明' } } } } }],
  () =>
    probe.extractQishuiPlaylistCards({
      data: { x: { collection: { id: 'pl-5', name: '收藏夹', count: 5, owner: { nickname: '小明' } } } },
    }),
);
record(
  'playlist-cards',
  'creator 全缺回落「汽水音乐」',
  [{ data: { x: { playlist: { id: 'pl-6', name: '默认作者', count: 1 } } } }],
  () =>
    probe.extractQishuiPlaylistCards({
      data: { x: { playlist: { id: 'pl-6', name: '默认作者', count: 1 } } },
    }),
);

record('virtual-playlist', 'extra.cover 优先', ['vp-1', '虚拟一', [{ cover: 'https://a/1.jpg' }], { cover: 'https://a/0.jpg', shelfPane: 'mine', owned: true, webSession: true }], () =>
  probe.buildQishuiVirtualPlaylist('vp-1', '虚拟一', [{ cover: 'https://a/1.jpg' }], {
    cover: 'https://a/0.jpg',
    shelfPane: 'mine',
    owned: true,
    webSession: true,
  }),
);
record('virtual-playlist', '没有 extra.cover 用第一首有封面的歌', ['vp-2', '虚拟二', [{ cover: '' }, { cover: 'https://a/2.jpg' }], {}], () =>
  probe.buildQishuiVirtualPlaylist('vp-2', '虚拟二', [{ cover: '' }, { cover: 'https://a/2.jpg' }], {}),
);
record('virtual-playlist', 'songs 非数组', ['vp-3', '虚拟三', null, { trackCount: 0 }], () =>
  probe.buildQishuiVirtualPlaylist('vp-3', '虚拟三', null, { trackCount: 0 }),
);
record('virtual-playlist', 'trackCount 回落到 songs.length', ['vp-4', '虚拟四', [{}, {}, {}], {}], () =>
  probe.buildQishuiVirtualPlaylist('vp-4', '虚拟四', [{}, {}, {}], {}),
);
record('feed-playlist', '两首歌取第一张封面', [[{ cover: '' }, { cover: 'https://a/f.jpg' }]], () =>
  probe.buildQishuiFeedPlaylist([{ cover: '' }, { cover: 'https://a/f.jpg' }]),
);
record('feed-playlist', '非数组', ['x'], () => probe.buildQishuiFeedPlaylist('x'));

// ---------- 公开目录 ----------

function publicCase(note, raw, index, query) {
  record('public-item', note, [raw, index, query], () => {
    const song = probe.mapQishuiPublicItem(raw, index, query);
    return { song, cache: song ? cacheOf(song.id) : null };
  });
}

publicCase(
  '完整字段',
  {
    item_id: 'pub-1',
    title: '公开曲',
    author_info: { id: 'au-1', name: '公开歌手' },
    album_info: { name: '公开专辑', cover_url: 'https://p3.douyinpic.com/pub.jpg' },
    duration: 200,
    lyric_info: { lyric_text: '[0,500]<0,500,0>公开词' },
    qishui_label_info: { only_vip_playable: true },
  },
  0,
  '公开',
);
publicCase('毫秒时长（>10000）', { item_id: 'pub-2', title: '长曲', duration: 245000 }, 1, 'q');
publicCase('恰好 10000 不当毫秒', { item_id: 'pub-3', title: '边界', duration: 10000 }, 2, 'q');
publicCase('缺 id 用兜底', { title: '无 id' }, 4, '搜索');
publicCase('缺 title 返回 null', { item_id: 'pub-4' }, 0, 'q');
publicCase('没有歌手 → artists 空数组', { item_id: 'pub-5', title: '无歌手' }, 0, 'q');
publicCase('cover 取 artwork', { item_id: 'pub-6', title: '封面', artwork: 'https://p3.douyinpic.com/art.jpg' }, 0, 'q');
publicCase('字段全空', {}, 0, 'q');

[
  ['Hello, World!', 'Hello, World!'],
  ['Ｔｅｓｔ', 'Ｔｅｓｔ'],
  ['  A  B  ', '  A  B  '],
  ['Café', 'Café'],
  ['a-b_c', 'a-b_c'],
  ['', ''],
  [null, null],
].forEach(([value, note]) => {
  record('search-comparable', String(note), [value], () => probe.qishuiSearchComparable(value));
});

const scoreSong = { name: '夜曲', artist: '周杰伦', album: '十一月的萧邦' };
[
  ['完全命中歌名', '夜曲'],
  ['歌名包含', '夜'],
  ['查询包含歌名（歌名不足 2 字）', '夜曲 live'],
  ['命中歌手', '周杰伦'],
  ['命中专辑', '萧邦'],
  ['多词命中', '夜曲 周杰伦'],
  ['完全不命中', '不存在'],
  ['空查询', ''],
].forEach(([note, keywords]) => {
  record('public-score', note, [scoreSong, keywords], () =>
    probe.qishuiPublicSearchScore(scoreSong, keywords),
  );
});
record('public-score', 'song 为 null', [null, '夜曲'], () => probe.qishuiPublicSearchScore(null, '夜曲'));

const rankSongs = [
  { name: '无关一', artist: '甲' },
  { name: '夜曲', artist: '周杰伦' },
  { name: '夜曲 live', artist: '周杰伦' },
  { name: '夜', artist: '乙' },
];
record('rank-public', '按分数排序，同分按原序', [rankSongs, '夜曲', 10], () =>
  probe.rankQishuiPublicSongs(rankSongs, '夜曲', 10),
);
record('rank-public', 'limit 0 当作 8', [rankSongs, '夜曲', 0], () =>
  probe.rankQishuiPublicSongs(rankSongs, '夜曲', 0),
);
record('rank-public', '全不命中时原序返回', [rankSongs, 'zzz', 2], () =>
  probe.rankQishuiPublicSongs(rankSongs, 'zzz', 2),
);
record('rank-public', '非数组输入', ['x', '夜曲', 3], () => probe.rankQishuiPublicSongs('x', '夜曲', 3));
record('rank-public', 'limit 大于长度', [rankSongs, '夜曲', 99], () =>
  probe.rankQishuiPublicSongs(rankSongs, '夜曲', 99),
);

record(
  'pc-search-items',
  'result_groups 的 data 是数组',
  [{ data: { result_groups: [{ data: [{ id: 1 }, { id: 2 }] }] } }],
  () => probe.extractQishuiPcSearchItems({ data: { result_groups: [{ data: [{ id: 1 }, { id: 2 }] }] } }),
);
record(
  'pc-search-items',
  '组的 data 需要再抽一层',
  [{ data: { result_groups: [{ data: { media_list: [{ id: 3 }] } }] } }],
  () => probe.extractQishuiPcSearchItems({ data: { result_groups: [{ data: { media_list: [{ id: 3 }] } }] } }),
);
record('pc-search-items', '没有 result_groups 回落到 data', [{ data: { items: [{ id: 9 }] } }], () =>
  probe.extractQishuiPcSearchItems({ data: { items: [{ id: 9 }] } }),
);
record('pc-search-items', 'search_result.result_groups', [{ data: { search_result: { result_groups: [{ items: [{ id: 7 }] }] } } }], () =>
  probe.extractQishuiPcSearchItems({
    data: { search_result: { result_groups: [{ items: [{ id: 7 }] }] } },
  }),
);
record('pc-search-items', 'null', [null], () => probe.extractQishuiPcSearchItems(null));

// ---------- 收藏与写入开关 ----------

record('collection-ids', '对象数组取 id', [[{ id: 'a' }, { trackId: 'b' }, { track_id: 'c' }, { providerSongId: 'd' }]], () =>
  probe.qishuiCollectionIds([{ id: 'a' }, { trackId: 'b' }, { track_id: 'c' }, { providerSongId: 'd' }]),
);
record('collection-ids', '逗号串拆分去重', [' a, b ,a,,c '], () => probe.qishuiCollectionIds(' a, b ,a,,c '));
record('collection-ids', 'null → 空', [null], () => probe.qishuiCollectionIds(null));
record('collection-ids', '数字标量', [42], () => probe.qishuiCollectionIds(42));
record('collection-ids', '对象里没有 id 被丢弃', [[{ name: 'x' }, { id: 'ok' }]], () =>
  probe.qishuiCollectionIds([{ name: 'x' }, { id: 'ok' }]),
);

[
  [false, '布尔 false'],
  [0, '数字 0'],
  ['0', '字符串 0'],
  ['off', 'off'],
  ['NO', '大写 NO'],
  ['no', 'no'],
  [' true ', '带空格的 true'],
  [true, '布尔 true'],
  ['', '空串'],
  [null, 'null'],
  ['yes', 'yes'],
].forEach(([value, note]) => {
  record('write-enabled', note, [value], () => probe.qishuiWriteEnabled(value));
});

// ---------- 评论 ----------

record('comment-list', 'data.comments', [{ data: { comments: [{ id: 1 }] } }], () =>
  probe.extractQishuiCommentList({ data: { comments: [{ id: 1 }] } }),
);
record('comment-list', 'data.list', [{ data: { list: [{ id: 2 }] } }], () =>
  probe.extractQishuiCommentList({ data: { list: [{ id: 2 }] } }),
);
record('comment-list', '顶层 comments', [{ comments: [{ id: 3 }] }], () =>
  probe.extractQishuiCommentList({ comments: [{ id: 3 }] }),
);
record('comment-list', '没有评论', [{}], () => probe.extractQishuiCommentList({}));

const commentRaw = {
  comment: {
    id: 'c1',
    text: '  好听   ！ ',
    like_count: 12,
    create_time: 1780000000,
    user: {
      id: 'u1',
      nickname: '听众',
      avatar_url: 'https://p3.douyinpic.com/avatar.jpeg',
    },
  },
};
record('map-comment', '秒级时间戳乘 1000', [commentRaw], () => probe.mapQishuiComment(commentRaw));
record(
  'map-comment',
  '毫秒级时间戳原样',
  [{ id: 'c2', content: '已经毫秒', time: 1780000000000 }],
  () => probe.mapQishuiComment({ id: 'c2', content: '已经毫秒', time: 1780000000000 }),
);
record('map-comment', '时间 0 保持 0', [{ id: 'c3', content: '无时间' }], () =>
  probe.mapQishuiComment({ id: 'c3', content: '无时间' }),
);
record('map-comment', 'comment_info 包装', [{ comment_info: { id: 'c4', text: '包装层', likeCount: 3 } }], () =>
  probe.mapQishuiComment({ comment_info: { id: 'c4', text: '包装层', likeCount: 3 } }),
);
record('map-comment', '缺 user 给空对象', [{ id: 'c5', text: '匿名' }], () =>
  probe.mapQishuiComment({ id: 'c5', text: '匿名' }),
);
record('map-comment', 'null 入参', [null], () => probe.mapQishuiComment(null));

// ---------- 歌词抽取 ----------

record('lyric-text-node', '纯字符串', ['一句词'], () => probe.qishuiLyricTextFromNode('一句词'));
record('lyric-text-node', 'URL 当没有', ['https://x/y.lrc'], () =>
  probe.qishuiLyricTextFromNode('https://x/y.lrc'),
);
record('lyric-text-node', 'JSON 字符串', ['{"content":"内层词"}'], () =>
  probe.qishuiLyricTextFromNode('{"content":"内层词"}'),
);
record('lyric-text-node', 'lyric_entity 包装', [{ lyric_entity: { content: '实体词' } }], () =>
  probe.qishuiLyricTextFromNode({ lyric_entity: { content: '实体词' } }),
);
record('lyric-text-node', '原样对象的 text 字段', [{ text: '直接文本' }], () =>
  probe.qishuiLyricTextFromNode({ text: '直接文本' }),
);
record('lyric-text-node', '数字', [123], () => probe.qishuiLyricTextFromNode(123));
record('lyric-text-node', '空对象', [{}], () => probe.qishuiLyricTextFromNode({}));

record(
  'extract-lyrics',
  '原文与翻译分列',
  [
    {
      data: {
        track: { lyric_info: { content: '原文' } },
        translation: { lyric: { content: '译文' } },
      },
    },
  ],
  () =>
    probe.extractQishuiLyrics({
      data: {
        track: { lyric_info: { content: '原文' } },
        translation: { lyric: { content: '译文' } },
      },
    }),
);
record(
  'extract-lyrics',
  'comments 子树整枝跳过',
  [{ data: { comments: { lyric: '不该取到' }, track: { lyric: '正主' } } }],
  () => probe.extractQishuiLyrics({ data: { comments: { lyric: '不该取到' }, track: { lyric: '正主' } } }),
);
record('extract-lyrics', '都没有', [{ data: {} }], () => probe.extractQishuiLyrics({ data: {} }));
record(
  'extract-lyrics',
  '路径里带 translated 就算翻译',
  [{ data: { track: { translated_lyric: { content: '翻译词' } } } }],
  () => probe.extractQishuiLyrics({ data: { track: { translated_lyric: { content: '翻译词' } } } }),
);

// ---------- track_v2 / SEO ----------

record('primary-track', 'data.track', [{ data: { track: { id: 'tk1' } } }], () =>
  probe.qishuiPrimaryTrackFromV2({ data: { track: { id: 'tk1' } } }),
);
record('primary-track', 'seo_track.track', [{ data: { seo_track: { track: { id: 'tk2' } } } }], () =>
  probe.qishuiPrimaryTrackFromV2({ data: { seo_track: { track: { id: 'tk2' } } } }),
);
record('primary-track', '都没有给空对象', [{ data: {} }], () =>
  probe.qishuiPrimaryTrackFromV2({ data: {} }),
);
record('track-player', 'data.track_player', [{ data: { track_player: { video_model: 'x' } } }], () =>
  probe.qishuiTrackPlayerFromV2({ data: { track_player: { video_model: 'x' } } }, {}),
);
record('track-player', 'track.trackPlayer', [{}, { trackPlayer: { a: 1 } }], () =>
  probe.qishuiTrackPlayerFromV2({}, { trackPlayer: { a: 1 } }),
);

const streamPayload = {
  data: {
    track: {
      bit_rates: [{ Bitrate: 320000, Format: 'mp3', Size: 100, Url: 'https://x/b.mp3' }],
      audio_info: {
        play_info_list: [
          { url: 'https://x/a.flac', bitrate: 999000, format: 'flac', quality: 'lossless' },
          { main_url: 'https://x/s.m4a', bit_rate: 128000, format: 'm4a' },
        ],
      },
    },
    track_player: {
      video_model: JSON.stringify({ video_list: [{ main_url: 'https://x/v.mp4' }] }),
    },
  },
};
record('collect-streams', 'play_info_list + video_model + bit_rates', [streamPayload], () =>
  probe.collectQishuiTrackV2Streams(streamPayload),
);
record('collect-streams', '空 payload', [{}], () => probe.collectQishuiTrackV2Streams({}));

record(
  'seo-vip-signal',
  'only_vip_playable 为真',
  [{ data: { track: { label_info: { only_vip_playable: true } } } }],
  () => probe.qishuiSeoVipOnlySignal({ data: { track: { label_info: { only_vip_playable: true } } } }),
);
record(
  'seo-vip-signal',
  'quality_map.need_vip 不算整曲收费',
  [{ data: { track: { label_info: { quality_map: { lossless: { play_detail: { need_vip: true } } } } } } }],
  () =>
    probe.qishuiSeoVipOnlySignal({
      data: { track: { label_info: { quality_map: { lossless: { play_detail: { need_vip: true } } } } } },
    }),
);
record(
  'seo-vip-signal',
  'limited_free_info 为空对象 → 不算',
  [{ data: { track: { limited_free_info: {} } } }],
  () => probe.qishuiSeoVipOnlySignal({ data: { track: { limited_free_info: {} } } }),
);
record(
  'seo-vip-signal',
  'limited_free_info 有键（哪怕值为 0）→ 算',
  [{ data: { track: { limited_free_info: { expire_time: 0 } } } }],
  () => probe.qishuiSeoVipOnlySignal({ data: { track: { limited_free_info: { expire_time: 0 } } } }),
);

record('url-with-auth', '普通追加', ['https://x/a.mp3', 'abc'], () =>
  probe.qishuiUrlWithAuth('https://x/a.mp3', 'abc'),
);
record('url-with-auth', '已有 #auth 不重复', ['https://x/a.mp3#auth=zzz', 'abc'], () =>
  probe.qishuiUrlWithAuth('https://x/a.mp3#auth=zzz', 'abc'),
);
record('url-with-auth', 'auth 为空原样返回', ['https://x/a.mp3', ''], () =>
  probe.qishuiUrlWithAuth('https://x/a.mp3', ''),
);
record('url-with-auth', 'auth 需要百分号编码', ['https://x/a.mp3', 'a b+c/d'], () =>
  probe.qishuiUrlWithAuth('https://x/a.mp3', 'a b+c/d'),
);
record('url-with-auth', '中文 auth', ['https://x/a.mp3', '密钥'], () =>
  probe.qishuiUrlWithAuth('https://x/a.mp3', '密钥'),
);

[
  [{ installed: false }, '没装客户端'],
  [{ installed: true, signing: false, authorized: false }, '装了未授权'],
  [{ installed: true, signing: false, authorized: true }, '授权了但签名不可用'],
  [{ installed: true, signing: true, authorized: true }, '签名可用仍只有片段'],
].forEach(([status, note]) => {
  record('vip-client-hint', note, [status], () => probe.qishuiVipClientHint(status));
});

const seoFull = {
  best: { url: 'https://x/full.mp3', quality: 'lossless', format: 'flac', bitrate: 999000, duration: 200, size: 30000000, auth: 'tok' },
  fullDuration: 200,
  vipOnlySignal: { vipOnly: false },
};
record('seo-result', '完整曲不 trial', [seoFull, { loggedIn: true, requestedQuality: 'flac' }], () =>
  probe.qishuiSeoPlaybackResult(seoFull, { loggedIn: true, requestedQuality: 'flac' }),
);
const seoTrial = {
  best: { url: 'https://x/trial.mp3', quality: '128k', format: 'mp3', bitrate: 128000, duration: 30, size: 400000 },
  fullDuration: 200,
  vipOnlySignal: { vipOnly: true },
};
record(
  'seo-result',
  '片段明显短于整曲 → trial + 客户端提示',
  [seoTrial, { loggedIn: false, bridgeStatus: { installed: true, signing: false, authorized: false } }],
  () =>
    probe.qishuiSeoPlaybackResult(seoTrial, {
      loggedIn: false,
      bridgeStatus: { installed: true, signing: false, authorized: false },
    }),
);
record(
  'seo-result',
  '带已知会员状态',
  [
    { best: { url: 'https://x/a.mp3', quality: '320k', duration: 200 }, fullDuration: 200, vipOnlySignal: { vipOnly: false } },
    {
      loggedIn: true,
      membership: {
        membershipKnown: true,
        vipType: 2,
        vipLevel: 'svip',
        isVip: true,
        isSvip: true,
        vipLabel: 'SVIP',
      },
    },
  ],
  () =>
    probe.qishuiSeoPlaybackResult(
      { best: { url: 'https://x/a.mp3', quality: '320k', duration: 200 }, fullDuration: 200, vipOnlySignal: { vipOnly: false } },
      {
        loggedIn: true,
        membership: {
          membershipKnown: true,
          vipType: 2,
          vipLevel: 'svip',
          isVip: true,
          isSvip: true,
          vipLabel: 'SVIP',
        },
      },
    ),
);
record(
  'seo-result',
  '时长差 5 秒以内不算 trial',
  [
    { best: { url: 'https://x/b.mp3', duration: 195 }, fullDuration: 200, vipOnlySignal: { vipOnly: true } },
    {},
  ],
  () =>
    probe.qishuiSeoPlaybackResult(
      { best: { url: 'https://x/b.mp3', duration: 195 }, fullDuration: 200, vipOnlySignal: { vipOnly: true } },
      {},
    ),
);

record('restriction', '带 extra', ['provider_limited', '消息', 'switch_source', { scope: 'x' }], () =>
  probe.qishuiRestriction('provider_limited', '消息', 'switch_source', { scope: 'x' }),
);
record('restriction', '无 action', ['a', 'b', '', null], () => probe.qishuiRestriction('a', 'b', '', null));
record('unknown-membership', '无错误', [], () => probe.qishuiUnknownMembership());
record('unknown-membership', '带错误', ['BOOM'], () => probe.qishuiUnknownMembership('BOOM'));

// ---------- 输出 ----------

const body = cases.map((item) => JSON.stringify(item)).join('\n') + '\n';

if (process.argv.includes('--write')) {
  fs.writeFileSync(OUT, body, 'utf8');
  console.log(`wrote ${cases.length} cases → ${path.relative(ROOT, OUT)}`);
} else {
  let existing = '';
  try {
    existing = fs.readFileSync(OUT, 'utf8');
  } catch (error) {
    console.error(`fixture 不存在：${OUT}`);
    process.exit(1);
  }
  if (existing === body) {
    console.log(`${cases.length} cases match`);
  } else {
    console.error('fixture 与当前 JS 行为不一致，先 --write 再 review diff');
    process.exit(1);
  }
}
