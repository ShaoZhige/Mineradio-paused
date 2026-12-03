#!/usr/bin/env node
/**
 * `server/kugou-api.js` 的**响应映射与请求参数构造**层录制器。
 *
 * 与上一刀一样，这些函数全都没导出：把源码原样写进 tmpdir 的临时文件、末尾追加
 * `module.exports.__probe = {…}` 再 require —— 录的仍是真实源码路径。
 *
 * 🔴 两个必须先钉住的东西（都在 `record(...)` 之前）：
 *   1. `Date.now()`：`buildKugouH5Params` / `buildKugouGatewayParams` 直接读钟。
 *   2. `Math.random()`：`createKugouMid` 在 `mid` 缺省时会读它。不钉住的话
 *      md5 每次都不一样，fixture 永远"不一致"。
 *
 * 用法：`node scripts/record-kugou-mapping.js --write` / `--check`。
 */
const fs = require('fs');
const os = require('os');
const path = require('path');

const OUT = path.join(
  __dirname,
  '..',
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'kugou-mapping-cases.jsonl',
);

/** 固定时钟：2026-05-29T08:26:40Z。 */
const FIXED_NOW = 1780000000000;
/** 固定随机数：`createKugouMid` 的 `Math.random()` 部分。 */
const FIXED_RANDOM = 0.5;

function loadProbe() {
  const source = fs.readFileSync(path.join(__dirname, '..', 'server', 'kugou-api.js'), 'utf8');
  const temp = path.join(os.tmpdir(), `mineradio-kugou-mapping-${process.pid}.js`);
  fs.writeFileSync(
    temp,
    `${source}
module.exports.__probe = {
  buildKugouH5Params,
  buildKugouGatewayParams,
  mapKugouArtists,
  mapKugouSearchItem,
  mapKugouPlaylistItem,
  mapKugouPlaylistTrack,
  hashCandidatesFromSong,
  decodeKugouLyricContent,
  kugouUnknownWebMembershipPayload,
  normalizeKugouWebRoleInfoPayload,
  kugouProfileCacheKey,
  pickKugouProfileFromLists,
  kugouAudioReferer,
  extractKugouGatewayPlaylistLists,
  isKugouFavoritePlaylistName,
  isKugouPrimaryFavoritePlaylistName,
  kugouPlaylistDisplayName,
  pickKugouFavoritePlaylist,
  resolveKugouFavoriteListIdFromItem,
  buildKugouSongResource,
  extractKugouGuessSongList,
  extractKugouAuth,
};
`,
    'utf8',
  );
  delete require.cache[temp];
  return require(temp).__probe;
}

const probe = loadProbe();

// 必须在**任何用例求值之前**钉住：`record(...)` 是顶层立即执行的。
Date.now = () => FIXED_NOW;
Math.random = () => FIXED_RANDOM;

const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

// ---------------------------------------------------------------- 请求参数

const h5Case = (note, cookie, extra) =>
  record('h5-params', note, [cookie, extra], () =>
    probe.buildKugouH5Params(probe.extractKugouAuth(cookie), extra),
  );

h5Case('游客：mid 走 createKugouMid 兜底', '');
h5Case('已登录：userid 走 Number()', 'userid=123; token=tok; mid=M1; dfid=D1');
h5Case('userid 不是数字 → NaN', 'userid=abc; token=tok');
h5Case('空串 userid 算游客', 'userid=; token=tok');
h5Case('KuGoo 复合串里带 mid', 'KuGoo=mid=KM1&dfid=KD1&userid=88&token=KT');
h5Case('extra 覆盖已有键', 'userid=123; mid=M1', { mid: 'OVERRIDE', appid: 9999 });
h5Case('extra 追加新键', 'userid=123', { plat: 1, page: 2 });
h5Case('extra 是 null', 'userid=123', null);
h5Case('extra 是字符串（Object.assign 按码元铺开）', 'userid=123', 'ab');
h5Case('extra 是数组（Object.assign 铺下标键）', 'userid=123', ['x', 'y']);
h5Case('token 为空串', 'userid=123; mid=M1');

const gwCase = (note, cookie, extra) =>
  record('gateway-params', note, [cookie, extra], () =>
    probe.buildKugouGatewayParams(probe.extractKugouAuth(cookie), extra),
  );

gwCase('游客：userid 是数字 0', '');
gwCase('已登录：userid 保持字符串', 'userid=123; token=tok; mid=M1; dfid=D1');
gwCase('clienttime 取整到秒', 'userid=1; mid=M1');
gwCase('userid 非数字仍然是字符串', 'userid=abc; mid=M1');
gwCase('extra 覆盖 userid 与 clienttime', 'userid=123; mid=M1', { userid: 7, clienttime: 1 });
gwCase('extra 是 null', 'userid=123; mid=M1', null);

// ---------------------------------------------------------------- 歌手映射

const artistCase = (note, item) =>
  record('artists', note, [item], () => probe.mapKugouArtists(item));

artistCase('Singers 数组', {
  Singers: [
    { id: 1, name: '周杰伦' },
    { SingerId: 2, SingerName: '方文山' },
  ],
});
artistCase('Singers 里 id 缺、SingerId 缺 → 缺 id 键', { Singers: [{ name: '无名' }] });
artistCase('Singers 名字为空被过滤', { Singers: [{ id: 1, name: '' }, { id: 2, name: '有名字' }] });
artistCase('Singers 名字带标签', { Singers: [{ id: 1, name: '<b>张三</b>' }] });
artistCase('Singers 是空数组 → 走 SingerName', { Singers: [], SingerName: '甲、乙/丙,丁 feat. 戊' });
artistCase('SingerName 与 SingerId 平铺', { SingerName: '甲/乙', SingerId: [11, 22] });
artistCase('SingerId 比名字少', { SingerName: '甲/乙/丙', SingerId: [11] });
artistCase('SingerName 为空', { SingerName: '' });
artistCase('什么都没有', {});
artistCase('item 是 null', null);
artistCase('Singers 不是数组', { Singers: 'x', SingerName: '甲' });

// ---------------------------------------------------------------- 搜索条目

const searchCase = (note, item) =>
  record('search-item', note, [item], () => probe.mapKugouSearchItem(item));

searchCase('完整条目', {
  FileHash: 'HASH1',
  SongName: '晴天',
  SingerName: '周杰伦',
  AlbumName: '叶惠美',
  AlbumID: 12345,
  MixSongID: 456,
  Duration: 269,
  Privilege: 8,
  Heat: 9999,
  rank: 3,
  HQFileHash: 'HQ1',
  SQFileHash: 'SQ1',
  ResFileHash: 'RES1',
  Image: 'https://img.kugou.com/a.jpg',
});
searchCase('只有 FileHash', { FileHash: 'H' });
searchCase('rank 为 null 时看 Rank', { FileHash: 'H', rank: null, Rank: 5 });
searchCase('rank 与 Rank 都空 → 显式 null', { FileHash: 'H', rank: '', Rank: null });
searchCase('rank 是数字', { FileHash: 'H', rank: 12 });
searchCase('rank 是字符串数字', { FileHash: 'H', rank: '12' });
searchCase('Rank 是字符串数字', { FileHash: 'H', Rank: '7' });
searchCase('privilege ≥ 10 要付费', { FileHash: 'H', Privilege: 10 });
searchCase('privilege = 9 不可播但不算付费', { FileHash: 'H', Privilege: 9 });
searchCase('privilege 缺失', { FileHash: 'H' });
searchCase('EMixSongID 优先', { FileHash: 'H', EMixSongID: '777', AlbumAudioID: '888' });
searchCase('没有 FileHash 时 id 落到 mixSongId', { MixSongID: '456' });
searchCase('album_audio_id 是数字', { FileHash: 'H', album_audio_id: 4242 });
searchCase('Duration 是字符串', { FileHash: 'H', Duration: '269' });
searchCase('Duration 是 0', { FileHash: 'H', Duration: 0 });
searchCase('popularity 取 Heat', { FileHash: 'H', Heat: 100 });
searchCase('popularity 取 Score', { FileHash: 'H', Score: 50 });
searchCase('封面在 albuminfo 里', { FileHash: 'H', albuminfo: { img: 'https://img.kugou.com/b.jpg' } });
searchCase('封面在 trans_param 里', {
  FileHash: 'H',
  trans_param: { union_cover: 'https://img.kugou.com/c.jpg' },
});
searchCase('audioId 取 Audioid', { FileHash: 'H', Audioid: 'A1' });
searchCase('audioId 取 Scid', { FileHash: 'H', Scid: 'S1' });
searchCase('歌手名字用 / 连接', { FileHash: 'H', Singers: [{ id: 1, name: '甲' }, { id: 2, name: '乙' }] });
searchCase('有歌手时 artist 用连接结果', { FileHash: 'H', Singers: [{ id: 1, name: '甲' }], SingerName: '乙' });
searchCase('item 为空对象', {});

// ---------------------------------------------------------------- 歌单条目

const playlistItemCase = (note, item) =>
  record('playlist-item', note, [item], () => probe.mapKugouPlaylistItem(item));

playlistItemCase('完整条目', {
  global_collection_id: 'collection_3_8_1234_5',
  name: '我的歌单',
  pic: 'https://img.kugou.com/p.jpg',
  count: 42,
  nickname: '小明',
});
playlistItemCase('list_create_listid 优先', { global_collection_id: 'g', list_create_listid: 'L1', name: 'n' });
playlistItemCase('名字缺失 → 酷狗歌单', {});
playlistItemCase('计数取 m_count', { m_count: 7, name: 'n' });
playlistItemCase('id 是纯数字串', { specialid: '999', name: 'n' });
playlistItemCase('creator 带标签', { list_create_username: '<i>作者</i>', name: 'n' });

const playlistTrackCase = (note, item) =>
  record('playlist-track', note, [item], () => probe.mapKugouPlaylistTrack(item));

playlistTrackCase('完整条目', {
  hash: 'H1',
  name: '曲名 - 歌手',
  singerinfo: [{ name: '歌手' }],
  mixsongid: 555,
  album_id: 12,
  fileid: 99,
  timelen: 269000,
});
playlistTrackCase('没有 singerinfo 用 Singers', {
  hash: 'H2',
  Singers: [{ SingerName: '甲' }],
  name: '曲名',
});
playlistTrackCase('file_id 作为 fileId 备选', { hash: 'H3', file_id: 88 });
playlistTrackCase('fileId 会被字符串化', { hash: 'H4', fileid: 99 });
playlistTrackCase('fileId 是字符串', { hash: 'H5', fileid: '99' });
playlistTrackCase('duration 优先于 timelen', { hash: 'H6', duration: 100, timelen: 269000 });
playlistTrackCase('timelen 换算成秒', { hash: 'H7', timelen: 269000 });
playlistTrackCase('timelen 是 0', { hash: 'H8', timelen: 0 });
playlistTrackCase('Duration 兜底', { hash: 'H9', Duration: 200 });
playlistTrackCase('media_privilege 优先', { hash: 'HA', media_privilege: 10, privilege: 0 });
playlistTrackCase('privilege 次之', { hash: 'HB', privilege: 9 });
playlistTrackCase('album_audio_id 是数字', { hash: 'HC', album_audio_id: 4242 });
playlistTrackCase('albuminfo 提供专辑名与封面', {
  hash: 'HD',
  albuminfo: { id: 7, name: '专辑', img: 'https://img.kugou.com/x.jpg' },
});
playlistTrackCase('空对象', {});

// ---------------------------------------------------------------- 音质链

const hashCase = (note, song, requested) =>
  record('hash-candidates', note, [song, requested], () =>
    probe.hashCandidatesFromSong(song, requested),
  );

const fullSong = {
  ResFileHash: 'RES',
  SQFileHash: 'SQ',
  HQFileHash: 'HQ',
  FileHash: 'STD',
  hash: 'STD',
};
hashCase('jymaster 全链', fullSong, 'jymaster');
hashCase('hires 与 jymaster 同字段', fullSong, 'hires');
hashCase('lossless 从 SQ 开始', fullSong, 'lossless');
hashCase('exhigh 从 HQ 开始', fullSong, 'exhigh');
hashCase('standard 只有标准 hash', fullSong, 'standard');
hashCase('未知音质归一成 standard', fullSong, 'unknown');
hashCase('重复 hash 只留第一个', { SQFileHash: 'X', HQFileHash: 'X' }, 'lossless');
hashCase('hash 字段在标准链兜底', { hash: 'ONLY' }, 'standard');
hashCase('song.hash 追加在链尾', { HQFileHash: 'HQ', hash: 'TAIL' }, 'exhigh');
hashCase('空 song', {}, 'jymaster');
hashCase('requested 为 null', fullSong, null);

// ---------------------------------------------------------------- 歌词

const lyricCase = (note, content) =>
  record('lyric', note, [content], () => probe.decodeKugouLyricContent(content));

lyricCase('base64 的 LRC', Buffer.from('[00:01.00]第一行\n[00:02.00]第二行', 'utf8').toString('base64'));
lyricCase('base64 的纯文本中文歌词', Buffer.from('第一行中文歌词', 'utf8').toString('base64'));
lyricCase('base64 的纯 ASCII 无标记 → 退回原文', Buffer.from('hello world', 'utf8').toString('base64'));
lyricCase('原文就是 LRC', '[00:01.00]第一行');
lyricCase('原文是普通文本', '这不是 base64');
lyricCase('空串', '');
lyricCase('null', null);
lyricCase('带首尾空白', '  WzAwOjAxXQ==  ');
lyricCase('base64 带换行', Buffer.from('[a]中文', 'utf8').toString('base64').replace(/(.{4})/g, '$1\n'));
lyricCase('base64 带 BOM', Buffer.from('\uFEFF[a]x', 'utf8').toString('base64'));
lyricCase('非法 base64 字符被跳过', 'WzAw!OjAxXQ==');
lyricCase('只有填充符', '====');

// ---------------------------------------------------------------- web role payload

const unknown = () => record('unknown-payload', '占位对象', [], () => probe.kugouUnknownWebMembershipPayload());
unknown();

const roleCase = (note, payload, cookie) =>
  record('web-role', note, [payload, cookie || ''], () =>
    probe.normalizeKugouWebRoleInfoPayload(payload, probe.extractKugouAuth(cookie || '')),
  );

roleCase('正常 roleinfo', { data: { role: 1, nickname: '甲' } });
roleCase('result 里带数据', { result: { role: 6 } });
roleCase('payload 本身就是记录', { role: 13 });
roleCase('errno 大于 0 → 未知', { errno: 20017, data: { role: 1 } });
roleCase('error_code 大于 0 → 未知', { data: { error_code: 3, role: 1 } });
roleCase('success 为 false → 未知', { success: false, data: { role: 1 } });
roleCase('status 存在且为 0 → 未知', { status: 0, data: { role: 1 } });
roleCase('status 是 false 字样 → 未知', { status: 'fail', data: { role: 1 } });
roleCase('error 是非空串 → 未知', { error: 'boom', data: { role: 1 } });
roleCase('error 是空串不算失败', { error: '  ', data: { role: 1 } });
roleCase('找不到任何记录 → 未知', { data: { foo: 1 } });
roleCase('空对象 → 未知', {});
roleCase('payload 是数组 → 未知', [1, 2]);
roleCase('user_type 也算 web role', { data: { user_type: 2 } });
roleCase('期望 userid 由 cookie 提供', { data: { role: 1, userid: 123 } }, 'userid=123; mid=M1');

// ---------------------------------------------------------------- 个人资料

const profileKeyCase = (note, cookie) =>
  record('profile-key', note, [cookie], () => probe.kugouProfileCacheKey(probe.extractKugouAuth(cookie)));

profileKeyCase('游客', '');
profileKeyCase('已登录', 'userid=123; token=tok; mid=M1');

const profilePickCase = (note, lists, cookie) =>
  record('profile-pick', note, [lists, cookie || ''], () =>
    probe.pickKugouProfileFromLists(lists, probe.extractKugouAuth(cookie || '')),
  );

profilePickCase('userid 对得上优先', [
  { nickname: '别人的', list_create_userid: '999', create_user_pic: 'https://img.kugou.com/a.jpg' },
  { nickname: '我的', list_create_userid: '123', user_pic: 'https://img.kugou.com/b.jpg' },
], 'userid=123; mid=M1');
profilePickCase('没有匹配就拿第一条', [
  { nickname: '第一条', list_create_userid: '999' },
  { nickname: '第二条', list_create_userid: '888' },
], 'userid=123; mid=M1');
profilePickCase('游客拿第一条', [{ nickname: '甲' }, { nickname: '乙' }], '');
profilePickCase('空列表 → 空对象', [], 'userid=123');
profilePickCase('列表不是数组 → 空对象', 'nope', 'userid=123');
profilePickCase('昵称带标签', [{ nickname: '<b>甲</b>', avatar: 'https://img.kugou.com/c.jpg' }]);
profilePickCase('条目里没有用户字段', [{ foo: 1 }], 'userid=123');

// ---------------------------------------------------------------- 歌单列表与收藏

const listsCase = (note, data) =>
  record('playlist-lists', note, [data], () => probe.extractKugouGatewayPlaylistLists(data));

listsCase('info 直接是数组', { info: [{ a: 1 }] });
listsCase('info 是空数组 → 仍直接返回', { info: [], list: [{ b: 2 }] });
listsCase('info 里四类合并', {
  info: { collect: [{ a: 1 }], love: [{ b: 2 }], self: [{ c: 3 }], list: [{ d: 4 }] },
});
listsCase('外层 data.info', { data: { info: { collect: [{ a: 1 }] } } });
listsCase('顶层 list 兜底', { list: [{ e: 5 }] });
listsCase('什么都没有', {});
listsCase('data 是 null', null);
listsCase('data.data 为空对象 → 用外层', { data: {}, list: [{ f: 6 }] });

const nameCase = (note, name) =>
  record('favorite-name', note, [name], () => ({
    loose: probe.isKugouFavoritePlaylistName(name),
    primary: probe.isKugouPrimaryFavoritePlaylistName(name),
  }));

nameCase('我喜欢', '我喜欢');
nameCase('我的收藏 → 只有宽松匹配', '我的收藏');
nameCase('Favorite Songs', 'Favorite Songs');
nameCase('Liked Music', 'Liked Music');
nameCase('liked 单独 → 只有宽松', 'liked');
nameCase('my favorite', 'my favorite');
nameCase('my favorites', 'my favorites');
nameCase('前后空白', '  我喜欢  ');
nameCase('null', null);
nameCase('普通名字', '摇滚合集');

const displayCase = (note, item) =>
  record('display-name', note, [item], () => probe.kugouPlaylistDisplayName(item));

displayCase('name 优先', { name: ' 甲 ', listname: '乙' });
displayCase('listname 次之', { listname: ' 乙 ' });
displayCase('specialname 兜底', { specialname: '丙' });
displayCase('都没有', {});
displayCase('null 条目', null);

const pickCase = (note, lists) =>
  record('favorite-pick', note, [lists], () => probe.pickKugouFavoritePlaylist(lists));

pickCase('严格名第一优先', [
  { name: '普通', type: 1 },
  { name: 'Liked Music', type: 3 },
  { name: '我喜欢', type: 3 },
]);
pickCase('type 0 且严格名', [
  { name: '普通', type: 1 },
  { name: 'Liked Music', type: 0 },
]);
pickCase('宽松名第三级', [
  { name: '普通', type: 1 },
  { name: 'my playlist favorite', type: 1 },
]);
pickCase('is_default 第四级', [{ name: '普通', is_default: 1 }]);
pickCase('default 第四级', [{ name: '普通', default: 1 }]);
pickCase('全不中 → null', [{ name: '普通', type: 1 }]);
pickCase('空数组 → null', []);
pickCase('不是数组 → null', 'nope');

const listIdCase = (note, item) =>
  record('favorite-list-id', note, [item], () => probe.resolveKugouFavoriteListIdFromItem(item));

listIdCase('list_create_listid 优先', { list_create_listid: 'L1', listid: 'L2' });
listIdCase('listid 次之', { listid: 'L2', list_id: 'L3' });
listIdCase('list_id 第三', { list_id: 'L3' });
listIdCase('global_collection_id 解析', { global_collection_id: 'collection_3_8_1234_5' });
listIdCase('id 兜底', { id: 'ID1' });
listIdCase('带空白', { listid: '  L9  ' });
listIdCase('null 条目', null);
listIdCase('空对象', {});

// ---------------------------------------------------------------- 收藏资源与猜你喜欢

const resourceCase = (note, song) =>
  record('song-resource', note, [song], () => probe.buildKugouSongResource(song));

resourceCase('完整', {
  hash: 'ABCDEF',
  name: '曲名',
  albumId: 12,
  mixsongid: 555,
  duration: 269000,
});
resourceCase('hash 转小写', { hash: '  AbC  ', name: 'n', duration: 1000 });
resourceCase('duration 小于等于 1000 时乘 1000', { hash: 'h', name: 'n', duration: 500 });
resourceCase('duration 恰好 1000', { hash: 'h', name: 'n', duration: 1000 });
resourceCase('album_id 兜底', { hash: 'h', name: 'n', album_id: 7 });
resourceCase('mixsongid 从 albumAudioId 派生', { hash: 'h', name: 'n', albumAudioId: 321 });
resourceCase('空对象', {});
resourceCase('name 取 title', { hash: 'h', title: '标题' });

const guessCase = (note, json) =>
  record('guess-list', note, [json], () => probe.extractKugouGuessSongList(json));

guessCase('data.info', { data: { info: [{ a: 1 }] } });
guessCase('data.song_list', { data: { song_list: [{ b: 2 }] } });
guessCase('data.songs', { data: { songs: [{ c: 3 }] } });
guessCase('顶层 info 兜底', { info: [{ d: 4 }] });
guessCase('顶层 list 兜底', { list: [{ e: 5 }] });
guessCase('优先取非空', { data: { info: [], songs: [{ f: 6 }] } });
guessCase('全空 → 空数组', { data: { info: [] } });
guessCase('null', null);

// ---------------------------------------------------------------- 音频 Referer

const refererCase = (note, url) =>
  record('audio-referer', note, [url], () => probe.kugouAudioReferer(url));

refererCase('kugou 域名', 'https://webfs.tx.kugou.com/abc.mp3');
refererCase('子串匹配也算', 'http://xkugou.com/a.mp3');
refererCase('大写域名', 'https://WEBFS.TX.KUGOU.COM/abc.mp3');
refererCase('别的域名', 'https://example.com/a.mp3');
refererCase('不是 URL', 'not a url');
refererCase('空串', '');

// ---------------------------------------------------------------- 落盘

function main() {
  const write = process.argv.includes('--write');
  const lines = [
    JSON.stringify({
      shape: 'kugou-mapping/1',
      note: '由 scripts/record-kugou-mapping.js 生成；不要手改',
      fixedNow: FIXED_NOW,
      fixedRandom: FIXED_RANDOM,
    }),
  ];
  for (const item of cases) {
    const text = JSON.stringify(item);
    const lone = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/.exec(text);
    if (lone) throw new Error(`用例「${item.note}」的结果里有孤立代理项，serde_json 读不了`);
    lines.push(text);
  }
  const body = `${lines.join('\n')}\n`;

  if (!write) {
    let current = '';
    try {
      current = fs.readFileSync(OUT, 'utf8');
    } catch (_) {
      process.stderr.write(`fixture 不存在：${OUT}\n`);
      process.exit(1);
    }
    if (current === body) {
      process.stdout.write(`kugou-mapping fixture 一致（${cases.length} 条）\n`);
      return;
    }
    const before = current.split('\n');
    const after = body.split('\n');
    const index = before.findIndex((line, at) => line !== after[at]);
    process.stderr.write(
      `第 ${index + 1} 行不一致\n  fixture: ${String(before[index]).slice(0, 240)}\n  现在  : ${String(after[index]).slice(0, 240)}\n`,
    );
    process.exit(1);
  }

  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, body, 'utf8');
  process.stdout.write(`写入 ${cases.length} 条 → ${OUT}\n`);
}

main();
