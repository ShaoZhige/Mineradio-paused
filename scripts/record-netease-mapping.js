#!/usr/bin/env node
/**
 * `server/server.js` 的**网易云映射与源匹配**录制器：
 * 歌曲 / 歌单 / 艺人映射、同源匹配打分、去重合并、歌词组装。
 *
 * 🔴 不能 require `server.js`（顶层会读凭据并触发 safeStorage 覆盖），
 * 所以用 `scripts/lib/extract-source-function.js` 按函数名切片。
 *
 * 用法：`node scripts/record-netease-mapping.js --write` / `--check`。
 */
const path = require('path');
const fs = require('fs');

process.env.TZ = 'UTC';

const ROOT = path.join(__dirname, '..');
const { loadProbe } = require('./lib/extract-source-function');

const OUT = path.join(
  ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'netease-mapping-cases.jsonl',
);

const NAMES = [
  'playbackRestriction',
  'classifyNeteasePlaybackRestriction',
  'mapArtists',
  'mapSongRecord',
  'mapDiscoverPlaylist',
  'mapDailyRecommendationSongs',
  'mapNeteasePlaylistMeta',
  'neteaseSourceMatchText',
  'neteaseSourceMatchDurationMs',
  'neteaseSourceMatchArtists',
  'neteaseSourceMatchVersionTokens',
  'neteaseSourceMatchMediaProfiles',
  'neteaseSourceMatchFingerprintCount',
  'neteaseSourceMatchArtistSetEqual',
  'neteaseSourceMatchCandidateScore',
  'neteaseSourceMatchCacheKey',
  'neteaseSourceMatchHintArtists',
  'mergeNeteaseSourceMatchSong',
  'uniqueSongsByKey',
  'mergeUniqueNeteasePlaylists',
  'neteaseRawTrackKey',
  'mergeUniqueNeteaseTracks',
  'lyricNodeText',
  'lyricBodyHasPrimary',
  'lyricBodyHasTranslation',
  'mergeLyricBodies',
  'lyricPayloadFromBody',
];

const probe = loadProbe(path.join(ROOT, 'server', 'server.js'), NAMES, path.join(ROOT, 'ztest'));
const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

/**
 * 给「原实现会直接抛」的退化入参用：`mapArtists('abc')` 会 `String.prototype.map
 * is not a function`。Rust 侧刻意不崩（当空数组），把差异记成 fixture 里的
 * `{ ok: false }`，回放时只断言我们不 panic。
 */
function recordMaybeThrow(kind, note, args, invoke) {
  let expected;
  try {
    expected = { ok: true, value: invoke() };
  } catch (error) {
    expected = { ok: false };
  }
  cases.push({ kind, note, args, expected });
}

// ---------------------------------------------------------------- 播放限制分类
[
  ['未登录', { code: 200, fee: 0 }, { loggedIn: false }],
  ['试听片段', { fee: 0, code: 200, freeTrialInfo: { start: 0 } }, { loggedIn: true }],
  ['fee=1 有 VIP', { fee: 1, code: 200 }, { loggedIn: true, isVip: true }],
  ['fee=1 无 VIP', { fee: 1, code: 200 }, { loggedIn: true }],
  ['fee=1 vipLevel=svip', { fee: 1 }, { loggedIn: true, vipLevel: 'svip' }],
  ['fee=1 vipType=1', { fee: 1 }, { loggedIn: true, vipType: '1' }],
  ['fee=4 需购买', { fee: 4 }, { loggedIn: true, isVip: true }],
  ['fee=8 无音源', { fee: 8 }, { loggedIn: true }],
  ['code=404', { fee: 0, code: 404 }, { loggedIn: true }],
  ['code=403', { code: 403 }, { loggedIn: true }],
  ['兜底 url_unavailable', { fee: 0, code: 200 }, { loggedIn: true }],
  ['lastData 为 null', null, { loggedIn: true }],
  ['loginInfo 为 null', { fee: 0 }, null],
  ['code/fee 缺失是 NaN', {}, {}],
].forEach(([note, lastData, loginInfo]) => {
  record('restriction', note, [lastData, loginInfo], () =>
    probe.classifyNeteasePlaybackRestriction(lastData, loginInfo));
});

// ---------------------------------------------------------------- 艺人 / 歌曲映射
[
  ['正常两条', [{ id: 1, name: '周杰伦' }, { id: 2, name: '费玉清' }]],
  ['name 空串被滤掉', [{ id: 1, name: '' }, { id: 2, name: 'A' }]],
  ['name 缺失', [{ id: 1 }, { id: 2, name: 'B' }]],
  ['name 是数字 0', [{ id: 1, name: 0 }]],
  ['name 是对象原样保留', [{ id: 1, name: { a: 1 } }]],
  ['id 为 0 保留', [{ id: 0, name: 'Z' }]],
  ['id 缺失丢键', [{ name: 'Y' }]],
  ['元素是 null', [null, { id: 3, name: 'C' }]],
  ['空数组', []],
  ['null', null],
  ['对象非数组', { id: 1, name: 'X' }],
].forEach(([note, raw]) => {
  recordMaybeThrow('map-artists', note, [raw], () => probe.mapArtists(raw));
});

const songSamples = [
  ['标准 ar/al', {
    id: 100, name: '七里香', ar: [{ id: 1, name: '周杰伦' }],
    al: { id: 9, name: '七里香', picUrl: 'http://p/1.jpg' },
    dt: 299000, pop: 100, fee: 0,
  }],
  ['artists/album 别名', {
    id: 101, name: 'N', artists: [{ id: 2, name: 'A' }, { id: 3, name: 'B' }],
    album: { name: 'AL', coverUrl: 'http://p/2.jpg' }, duration: 180000,
  }],
  ['rank 为 null', { id: 102, name: 'R', rank: null }],
  ['rank 为 0', { id: 103, name: 'R', rank: 0 }],
  ['rank 为字符串', { id: 104, name: 'R', rank: '7' }],
  ['rank 为垃圾', { id: 105, name: 'R', rank: 'abc' }],
  ['rank 为空串', { id: 116, name: 'R', rank: '' }],
  ['rank 缺失', { id: 106, name: 'R' }],
  ['fee 缺失', { id: 107, name: 'F' }],
  ['fee 为 null', { id: 108, name: 'F', fee: null }],
  ['fee 为 1', { id: 109, name: 'F', fee: 1 }],
  ['dt 为 0 走 duration', { id: 110, name: 'D', dt: 0, duration: 12345 }],
  ['无 cover', { id: 111, name: 'C' }],
  ['popularity 兜底链', { id: 112, name: 'P', popularity: 33 }],
  ['score 兜底', { id: 113, name: 'P', score: 44 }],
  ['hotScore 兜底', { id: 114, name: 'P', hotScore: 55 }],
  ['id 缺失丢键', { name: 'NoId' }],
  ['空对象', {}],
  ['null', null],
];
songSamples.forEach(([note, song]) => {
  record('map-song', note, [song], () => probe.mapSongRecord(song));
});

// ---------------------------------------------------------------- 歌单映射
[
  ['常规字段', { id: 1, name: 'P', coverImgUrl: 'c1', trackCount: 10, playCount: 20, creator: { nickname: 'N' }, subscribed: true }, 'tagA'],
  ['picUrl 优先', { id: 2, picUrl: 'c2', coverImgUrl: 'c3' }, null],
  ['uiElement 兜底', { id: 3, name: 'U', uiElement: { image: { imageUrl: 'c4' } } }],
  ['user 兜底 creator', { id: 4, name: 'V', user: { name: 'U2' } }],
  ['tag 缺失走 alg', { id: 5, name: 'W', alg: 'algX' }],
  ['tag 空串走 alg', { id: 6, name: 'W', alg: 'algY' }, ''],
  ['resourceId 兜底', { resourceId: 7, title: 'T', songCount: 3 }],
  ['空对象', {}],
  ['null', null],
].forEach(([note, pl, tag]) => {
  record('map-playlist', note, [pl, tag], () => probe.mapDiscoverPlaylist(pl, tag));
});

[
  ['两条', [{ id: 1, name: 'a' }, { id: 2, name: 'b' }]],
  ['缺 name 的被滤掉', [{ id: 1 }, { id: 2, name: 'b' }]],
  ['缺 id 的被滤掉', [{ name: 'x' }]],
  ['id 为 0 的被滤掉', [{ id: 0, name: 'zero' }, { id: 1, name: 'one' }]],
  ['null', null],
  ['对象非数组', { id: 1, name: 'a' }],
].forEach(([note, raw]) => {
  record('map-daily', note, [raw], () => probe.mapDailyRecommendationSongs(raw));
});

[
  ['常规', { id: 1, name: 'P', coverImgUrl: 'c', trackCount: 5, playCount: 6, creator: { nickname: 'n' }, subscribed: true, specialType: 3 }, 'fb'],
  ['用 fallbackId', { name: 'P2' }, 'fb2'],
  ['track_count 别名', { id: 3, track_count: 7, play_count: 8, creatorNickname: 'cn' }, 'fb3'],
  ['空对象', {}, 'fb4'],
].forEach(([note, pl, fallbackId]) => {
  record('map-pl-meta', note, [pl, fallbackId], () => probe.mapNeteasePlaylistMeta(pl, fallbackId));
});

// ---------------------------------------------------------------- 匹配文本
const textSamples = [
  ['普通', 'Hello World'],
  ['括号整段删除', 'Song (Live)'],
  ['中文括号', '歌曲（现场版）'],
  ['方括号', 'Track [Remix]'],
  ['书名号', '曲目【同名曲】'],
  ['多个括号', 'A(1)B(2)C'],
  ['嵌套括号', '((a))b'],
  ['未闭合括号', 'abc(def'],
  ['括号含换行不匹配', 'a(b\nc)d'],
  ['全角字母', 'Ｔｅｓｔ'],
  ['连字', '㍿'],
  ['重音字符', 'café'],
  ['分隔符批量', 'a b\tc\nd'],
  ['FEFF 是空白', 'a\uFEFFb'],
  ['U+0085 不是 JS 空白', 'a\u0085b'],
  ['U+00A0 是空白', 'a\u00A0b'],
  ['斜杠', 'AC/DC'],
  ['反斜杠', 'a\\b'],
  ['竖线感叹问号', 'a|b!c?d'],
  ['引号家族', '‘q’“d”'],
  ['中文标点', '中文，标点。测试：'],
  ['长短横与下划线点', 'x—y_z.w'],
  ['间隔号', 'A·B・C'],
  ['空串', ''],
  ['null', null],
  ['数字 0', 0],
  ['数字 123', 123],
  ['布尔 false', false],
];
textSamples.forEach(([note, value]) => {
  record('match-text', note, [value], () => probe.neteaseSourceMatchText(value));
});

// ---------------------------------------------------------------- 时长
[
  ['秒级自动乘 1000', 299],
  ['毫秒不乘', 299000],
  ['刚好 10000', 10000],
  ['9999 乘', 9999],
  ['0', 0],
  ['负数', -5],
  ['字符串数字', '180'],
  ['垃圾', 'abc'],
  ['null', null],
].forEach(([note, value]) => {
  record('match-duration', note, [value], () => probe.neteaseSourceMatchDurationMs(value));
});

// ---------------------------------------------------------------- 匹配艺人
[
  ['ar 两条', { ar: [{ id: 1, name: 'A' }, { id: 2, name: 'B' }] }],
  ['artists 别名', { artists: [{ id: 3, name: 'C' }] }],
  ['id 缺失但名字在', { ar: [{ name: 'D' }] }],
  ['id 与名字都缺', { ar: [{ id: '', name: '' }] }],
  ['元素 null', { ar: [null] }],
  ['空', {}],
  ['null', null],
].forEach(([note, song]) => {
  record('match-artists', note, [song], () => probe.neteaseSourceMatchArtists(song));
});

// ---------------------------------------------------------------- 版本 token
const versionSamples = [
  ['live 单词', { name: 'Song Live' }],
  ['中文现场', { name: '现场版' }],
  ['演唱会', { name: '演唱会' }],
  ['live 紧贴中文', { name: 'live现场' }],
  ['alive 不是 live', { name: 'alive' }],
  ['livehouse 不是 live', { name: 'livehouse' }],
  ['cover', { name: 'Cover Track' }],
  ['中文翻唱', { name: '翻唱' }],
  ['remix', { name: 'Song Remix' }],
  ['pop mix', { name: 'Song Pop Mix' }],
  ['radio mix', { name: 'radio mix' }],
  ['club mix', { name: 'club mix' }],
  ['digital dog mix', { name: 'digital dog mix' }],
  ['mix版', { name: 'mix版' }],
  ['remastered', { name: 'Song Remastered' }],
  ['中文重制', { name: '重制版' }],
  ['re-record', { name: 're-record' }],
  ['rerecord', { name: 'rerecord' }],
  ['re recording', { name: 're recording' }],
  ['中文重录', { name: '重录' }],
  ['taylor 撇号', { name: "Taylor's Version" }],
  ['taylor 花撇号', { name: 'Taylor’s Version' }],
  ['裸 version', { name: 'Song Version' }],
  ['ver. 带点', { name: 'Song ver.2' }],
  ['ver. 结尾', { name: 'Song ver.' }],
  ['ver 单词', { name: 'Song ver' }],
  ['中文版本', { name: '中文版本' }],
  ['radio edit', { name: 'radio edit' }],
  ['单 edit', { name: 'edit' }],
  ['剪辑版', { name: '剪辑版' }],
  ['stripped', { name: 'stripped' }],
  ['mono', { name: 'mono' }],
  ['stereo', { name: 'stereo' }],
  ['commentary', { name: 'commentary' }],
  ['instrumental', { name: 'instrumental' }],
  ['伴奏', { name: '伴奏' }],
  ['karaoke', { name: 'karaoke' }],
  ['acoustic', { name: 'acoustic' }],
  ['不插电', { name: '不插电' }],
  ['nightcore', { name: 'nightcore' }],
  ['sped up', { name: 'sped up' }],
  ['slowed', { name: 'slowed' }],
  ['slowed and reverb', { name: 'slowed and reverb' }],
  ['中文加速', { name: '加速' }],
  ['中文变速', { name: '变速' }],
  ['dj', { name: 'DJ' }],
  ['dj版', { name: 'dj版' }],
  ['demo', { name: 'demo' }],
  ['试听版', { name: '试听版' }],
  ['组合 live remastered', { name: 'Live / Remastered' }],
  ['aliases 参与', { name: 'Song', alia: ['Live'] }],
  ['alias 单数', { name: 'Song', alias: 'Acoustic' }],
  ['aliases 非数组', { name: 'Song', alia: 'Remix' }],
  ['空对象', {}],
  ['null', null],
];
versionSamples.forEach(([note, song]) => {
  record('match-versions', note, [song], () => probe.neteaseSourceMatchVersionTokens(song));
});

// ---------------------------------------------------------------- 媒体档位
[
  ['h/m/l', { h: { br: 320000, size: 100 }, m: { br: 192000, size: 50 } }],
  ['sq/hr', { sq: { br: 999000, size: 300 }, hr: { br: 1999000, size: 400 } }],
  ['camelCase', { hMusic: { bitrate: 320000, size: 10 } }],
  ['只有 size', { l: { size: 7 } }],
  ['全空被丢弃', { h: {} }],
  ['playTime 别名', { m: { br: 1, size: 1, playtime: 1234 } }],
  ['duration 别名', { m: { br: 1, size: 1, duration: 5678 } }],
  ['sampleRate 别名', { m: { br: 1, size: 1, sampleRate: 44100 } }],
  ['空对象', {}],
].forEach(([note, song]) => {
  record('match-profiles', note, [song], () => probe.neteaseSourceMatchMediaProfiles(song));
});

const fpPairs = [
  ['完全一致', { h: { br: 320000, size: 100, playTime: 1000 } }, { h: { br: 320000, size: 100, playTime: 1000 } }],
  ['时长差 10', { h: { br: 320000, size: 100, playTime: 1000 } }, { h: { br: 320000, size: 100, playTime: 1010 } }],
  ['时长差 11', { h: { br: 320000, size: 100, playTime: 1000 } }, { h: { br: 320000, size: 100, playTime: 1011 } }],
  ['size 不同', { h: { br: 320000, size: 100 } }, { h: { br: 320000, size: 101 } }],
  ['br 不同', { h: { br: 320000, size: 100 } }, { h: { br: 192000, size: 100 } }],
  ['sr 不同', { h: { br: 1, size: 1, sr: 44100 } }, { h: { br: 1, size: 1, sr: 48000 } }],
  ['候选缺 sr 放行', { h: { br: 1, size: 1, sr: 44100 } }, { h: { br: 1, size: 1 } }],
  ['br 为 0 不算匹配', { h: { size: 100 } }, { h: { size: 100 } }],
  ['多档位部分匹配', { h: { br: 1, size: 1 }, m: { br: 2, size: 2 } }, { h: { br: 1, size: 1 } }],
  ['无档位', {}, {}],
];
fpPairs.forEach(([note, source, candidate]) => {
  record('match-fingerprint', note, [source, candidate], () =>
    probe.neteaseSourceMatchFingerprintCount(source, candidate));
});

const setPairs = [
  ['id 集合相同', { ar: [{ id: 1, name: 'A' }, { id: 2, name: 'B' }] }, { ar: [{ id: 2, name: 'B' }, { id: 1, name: 'A' }] }],
  ['id 集合不同', { ar: [{ id: 1, name: 'A' }] }, { ar: [{ id: 2, name: 'A' }] }],
  ['一方无 id 走名字', { ar: [{ name: 'A' }] }, { ar: [{ name: 'a' }] }],
  ['名字不同', { ar: [{ name: 'A' }] }, { ar: [{ name: 'B' }] }],
  ['两边都空', { ar: [] }, { ar: [] }],
  ['一方空', { ar: [{ id: 1, name: 'A' }] }, { ar: [] }],
  ['重复 id 去重', { ar: [{ id: 1, name: 'A' }, { id: 1, name: 'A' }] }, { ar: [{ id: 1, name: 'A' }] }],
];
setPairs.forEach(([note, a, b]) => {
  record('match-artist-set', note, [a, b], () =>
    probe.neteaseSourceMatchArtistSetEqual(
      probe.neteaseSourceMatchArtists(a),
      probe.neteaseSourceMatchArtists(b),
    ));
});

// ---------------------------------------------------------------- 打分
const scorePairs = [
  ['同 id 直接 -1', { id: 1, name: 'A' }, { id: 1, name: 'A' }],
  ['名字不同 -1', { id: 1, name: 'A' }, { id: 2, name: 'B' }],
  ['版本不同 -1', { id: 1, name: 'A (Live)' }, { id: 2, name: 'A' }],
  ['艺人完全不同 -1', { id: 1, name: 'A', ar: [{ id: 1, name: 'X' }] }, { id: 2, name: 'A', ar: [{ id: 2, name: 'Y' }] }],
  ['只有艺人名字匹配', { id: 1, name: 'A', ar: [{ name: 'x' }], dt: 200000 }, { id: 2, name: 'A', ar: [{ name: 'x' }], dt: 200000 }],
  ['艺人 id 匹配加分', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000 }, { id: 2, name: 'A', ar: [{ id: 7, name: 'y' }], dt: 200000 }],
  ['艺人集合相同 +18', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }, { id: 8, name: 'z' }], dt: 200000 }, { id: 2, name: 'A', ar: [{ id: 7, name: 'x' }, { id: 8, name: 'z' }], dt: 200000 }],
  ['id 匹配但集合不等没 18', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }, { id: 8, name: 'z' }], dt: 200000, h: { br: 1, size: 1 } }, { id: 2, name: 'A', ar: [{ id: 7, name: 'y' }], dt: 200000, h: { br: 1, size: 1 } }],
  ['指纹与集合都加', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }, { id: 8, name: 'z' }], dt: 200000, h: { br: 1, size: 1 } }, { id: 2, name: 'A', ar: [{ id: 7, name: 'x' }, { id: 8, name: 'z' }], dt: 200000, h: { br: 1, size: 1 } }],
  ['时长超限 -1', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000 }, { id: 2, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 400000 }],
  ['官方推荐放宽 +240', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000 }, { id: 2, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 201500, __officialSourceMatch: true }],
  ['指纹匹配放宽', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000, h: { br: 1, size: 2 } }, { id: 2, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 201000, h: { br: 1, size: 2 } }],
  ['无指纹同差值被拒', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000 }, { id: 2, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 201000 }],
  ['特权加分', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000 }, { id: 2, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000, __privilege: { pl: 320000, plLevel: 'vip' } }],
  ['特权 plLevel=none 不加', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000 }, { id: 2, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000, __privilege: { pl: 320000, plLevel: 'none' } }],
  ['热度封顶 20', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000 }, { id: 2, name: 'A', ar: [{ id: 7, name: 'x' }], dt: 200000, pop: 1000 }],
  ['source 为 null', null, { id: 2, name: 'A' }],
  ['候选 id 缺失', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }] }, { name: 'A', ar: [{ id: 7, name: 'x' }] }],
  ['秒级时长换算后比较', { id: 1, name: 'A', ar: [{ id: 7, name: 'x' }], duration: 200 }, { id: 2, name: 'A', ar: [{ id: 7, name: 'x' }], duration: 200 }],
];
scorePairs.forEach(([note, source, candidate]) => {
  record('match-score', note, [source, candidate], () =>
    probe.neteaseSourceMatchCandidateScore(source, candidate));
});

// ---------------------------------------------------------------- 缓存键
[
  ['完整', 123, { name: 'Song', artist: 'A', duration: 200000 }],
  ['只有 id', 124, null],
  ['id 为 0', 0, { title: 'T', artist: 'B' }],
  ['时长走秒', 125, { name: 'S', artist: 'C', duration: 200 }],
  ['时长取整', 126, { name: 'S', duration: 200499 }],
].forEach(([note, id, hints]) => {
  record('match-cache-key', note, [id, hints], () => probe.neteaseSourceMatchCacheKey(id, hints));
});

// ---------------------------------------------------------------- hints 艺人
[
  ['ids 与 names 对齐', { artistIds: '1,2', artistNames: 'A\u001fB' }],
  ['只有 artist', { artist: 'Solo' }],
  ['只有 artistId', { artistId: '9' }],
  ['数组形式 artistIds', { artistIds: [3, 4] }],
  ['名字比 id 多', { artistIds: '1', artistNames: 'A\u001fB' }],
  ['空', {}],
  ['null', null],
  ['artist 带空格', { artist: '  Padded  ' }],
].forEach(([note, hints]) => {
  record('match-hint-artists', note, [hints], () => probe.neteaseSourceMatchHintArtists(hints));
});

// ---------------------------------------------------------------- 合并歌曲
const mergeSamples = [
  ['detail 全有', { id: 1, name: 'D', ar: [{ id: 1, name: 'DA' }], al: { name: 'DAL' }, dt: 1000 }, { id: 1, name: 'S', ar: [{ id: 2, name: 'SA' }], al: { name: 'SAL' } }, null],
  ['detail 空走 search', {}, { id: 2, name: 'S', ar: [{ id: 2, name: 'SA' }], al: { name: 'SAL' }, dt: 2000 }, null],
  ['都空走 hints', {}, {}, { id: 3, name: 'H', artist: 'HA', album: 'HAL', duration: 3000 }],
  ['媒体键从 search 补', { id: 4, name: 'D', ar: [{ id: 1, name: 'A' }] }, { h: { br: 1 }, sq: { br: 2 } }, null],
  ['search 有 detail 无', { id: 5, name: 'D' }, { id: 5, name: 'S', al: { id: 9, name: 'SAL' } }, null],
  ['艺人来自 hints', { id: 6, name: 'D', ar: [] }, { id: 6, name: 'S', artists: [] }, { artistIds: '7', artistNames: 'HA' }],
  ['duration 兜底', { id: 7, name: 'D' }, { id: 7, name: 'S', duration: 4000 }, null],
];
mergeSamples.forEach(([note, detail, search, hints]) => {
  record('merge-match-song', note, [detail, search, hints], () =>
    probe.mergeNeteaseSourceMatchSong(detail, search, hints));
});

// ---------------------------------------------------------------- 去重
[
  ['重复 id', [{ id: 1, name: 'a' }, { id: 1, name: 'b' }, { id: 2, name: 'c' }]],
  ['id 为 0 走名字键', [{ id: 0, name: 'x', artist: 'y' }, { id: 0, name: 'x', artist: 'y' }]],
  ['无 id 无 name', [{}, {}]],
  ['null 元素', [null, { id: 3 }]],
  ['空数组', []],
  ['null', null],
].forEach(([note, songs]) => {
  record('unique-songs', note, [songs], () => probe.uniqueSongsByKey(songs));
});

[
  ['重复 id', [{ id: 1 }, { id: 1 }, { id: 2 }]],
  ['缺 id', [{ name: 'x' }, { id: 3 }]],
  ['空', []],
].forEach(([note, incoming]) => {
  record('merge-playlists', note, [incoming], () => {
    const target = [];
    probe.mergeUniqueNeteasePlaylists(target, incoming, new Set());
    return target;
  });
});

[
  ['id 优先', { id: 1, name: 'n', al: { id: 2 } }, 'fb'],
  ['songId 兜底', { songId: 3 }, 'fb'],
  ['resourceId 兜底', { resourceId: 4 }, 'fb'],
  ['privilege.id 兜底', { privilege: { id: 5 } }, 'fb'],
  ['名字拼接兜底', { name: 'n', al: { name: 'an' } }, 'fb'],
  ['全空只有 fallback', {}, 'fb'],
  ['album 别名', { name: 'n', album: { id: 6 } }, 'fb'],
].forEach(([note, track, fallback]) => {
  record('raw-track-key', note, [track, fallback], () => probe.neteaseRawTrackKey(track, fallback));
});

[
  ['两条新的', [{ id: 1 }, { id: 2 }]],
  ['含重复', [{ id: 1 }, { id: 1 }, { id: 3 }]],
  ['看起来一样但键不同', [{ name: 'x' }, { name: 'x' }]],
  ['空', []],
].forEach(([note, incoming]) => {
  record('merge-tracks', note, [incoming], () => {
    const target = [];
    const added = probe.mergeUniqueNeteaseTracks(target, incoming, new Set());
    return { added, target };
  });
});

// ---------------------------------------------------------------- 歌词
const lyricBodies = [
  ['lrc 节点', { lrc: { lyric: '[00:00]a' } }],
  ['yrc 节点', { yrc: { lyric: '[0,1]a' } }],
  ['tlyric', { tlyric: { lyric: 'tr' } }],
  ['ytlrc', { ytlrc: { lyric: 'ytr' } }],
  ['lyric 非字符串', { lrc: { lyric: 123 } }],
  ['缺键', {}],
  ['null', null],
];
lyricBodies.forEach(([note, body]) => {
  record('lyric-node-text', note, [body, 'lrc'], () => probe.lyricNodeText(body, 'lrc'));
  record('lyric-flags', note, [body], () => ({
    primary: probe.lyricBodyHasPrimary(body),
    translation: probe.lyricBodyHasTranslation(body),
    cacheable: !!(body && (probe.lyricBodyHasPrimary(body) || probe.lyricBodyHasTranslation(body))),
  }));
});

[
  ['primary 有 lrc，fallback 补 tlyric', { lrc: { lyric: 'L' } }, { lrc: { lyric: 'OLD' }, tlyric: { lyric: 'T' } }],
  ['primary 空节点，fallback 整段补', { lrc: { lyric: '' } }, { lrc: { lyric: 'F' }, romalrc: { lyric: 'R' } }],
  ['primary 全空', {}, { klyric: { lyric: 'K' } }],
  ['primary 空 tlyric 被整段替换', { lrc: { lyric: 'L' }, tlyric: { lyric: '' } }, { tlyric: { lyric: 'T' }, romalrc: { lyric: 'R' } }],
  ['三键同时补', { yrc: { lyric: 'Y' }, ytlrc: { lyric: '' }, yromalrc: { lyric: '  ' } }, { ytlrc: { lyric: 'YT' }, yromalrc: { lyric: 'YR' }, klyric: { lyric: 'K' } }],
  ['fallback 为 null', { lrc: { lyric: 'L' } }, null],
].forEach(([note, primary, fallback]) => {
  record('merge-lyric', note, [primary, fallback], () => probe.mergeLyricBodies(primary, fallback));
});

[
  ['全字段', { lrc: { lyric: 'l' }, tlyric: { lyric: 't' }, yrc: { lyric: 'y' }, ytlrc: { lyric: 'yt' }, romalrc: { lyric: 'r' }, yromalrc: { lyric: 'yr' } }, 'lyric_new+lyric'],
  ['空对象', {}, 'lyric'],
  ['源为空串', { lrc: { lyric: 'l' } }, ''],
].forEach(([note, body, source]) => {
  record('lyric-payload', note, [body, source], () => probe.lyricPayloadFromBody(body, source));
});

// ---------------------------------------------------------------- 落盘
const lines = cases.map((item) => JSON.stringify(item));
if (process.argv.includes('--check')) {
  const existing = (() => {
    try {
      return fs.readFileSync(OUT, 'utf8');
    } catch (error) {
      return '';
    }
  })().split('\n').filter(Boolean);
  if (existing.length !== lines.length) {
    console.error(`netease-mapping fixture 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
    process.exit(1);
  }
  for (let index = 0; index < lines.length; index += 1) {
    if (existing[index] !== lines[index]) {
      console.error(
        `netease-mapping fixture 第 ${index + 1} 条不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`,
      );
      process.exit(1);
    }
  }
  console.log(`netease-mapping fixture 一致（${lines.length} 条）`);
} else {
  fs.writeFileSync(OUT, `${lines.join('\n')}\n`, 'utf8');
  console.log(`netease-mapping fixture 已写入（${lines.length} 条）`);
}
