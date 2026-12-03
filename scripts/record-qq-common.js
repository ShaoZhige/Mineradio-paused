#!/usr/bin/env node
/**
 * `server/server.js` 的 **QQ 纯函数**录制器：cookie 解析/解码、播放限制、
 * 歌单与歌曲映射、搜索签名、会员状态合并、歌词解码、音源探测头。
 *
 * 🔴 不 require `server.js`（顶层会读凭据触发 safeStorage 覆盖），
 * 用 `scripts/lib/extract-source-function.js` 切片。切片函数引用的模块级量
 * （`qqCookie`）与 `qq-vip-api` 的导出由 `preamble` 补齐。
 *
 * `Date.now` 固定成一个常数，否则 `vipCheckedAt` 每次都不一样。
 *
 * 用法：`node scripts/record-qq-common.js --write` / `--check`。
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
  'qq-common-cases.jsonl',
);

const FIXED_NOW = 1700000000000;
Date.now = () => FIXED_NOW;

const NAMES = [
  'parseCookieString',
  'serializeCookieObject',
  'qqCookieObject',
  'normalizeQQUin',
  'qqCookieUin',
  'qqCookieMusicKey',
  'qqCookiePlaybackKey',
  'decodeQQCookieValue',
  'qqCookieNickname',
  'qqCookieAvatar',
  'normalizeQQCookieInput',
  'classifyQQPlaybackRestriction',
  'playbackRestriction',
  'truthyQQPlaybackHint',
  'qqPlaybackMemberHints',
  'audioProbeMagic',
  'isQQLikedPlaylistId',
  'isQQFavoritePlaylist',
  'isQzoneBackgroundPlaylist',
  'mapQQPlaylist',
  'qqAlbumCover',
  'qqSingerAvatar',
  'mapQQArtists',
  'mapQQSmartSong',
  'mapQQTrack',
  'mapQQPlaylistTrack',
  'mapQQComment',
  'normalizeQQVipPayload',
  'normalizeQQProfile',
  'normalizeQQSongId',
  'qqSearchSign',
  'withQQVipSyncState',
  'mergeQQVipStatus',
  'decodeHtmlEntities',
  'decodeQQLyricText',
  'firstPopulatedObject',
];

const VIP_API = path.join(ROOT, 'server', 'qq-vip-api.js');
const preamble = `
const crypto = require('crypto');
const __vipApi = require(${JSON.stringify(VIP_API)});
const normalizeQQVipPayloadStrict = __vipApi.normalizeQQVipPayload;
const qqVipEntitlementRights = __vipApi.qqVipEntitlementRights;
let qqCookie = '';
const QQ_LIKED_PLAYLIST_ID = 'liked';
const QQ_LIKED_DIRID = 201;
const QQ_LIKED_PLAYLIST_NAME = 'QQ 音乐·我的喜欢';
const QQ_LIKED_PLAYLIST_COVER = 'https://y.gtimg.cn/mediastyle/global/img/cover_like.png';
Object.assign(module.exports, { __setQQCookie: (value) => { qqCookie = value; } });
`;

const probe = loadProbe(path.join(ROOT, 'server', 'server.js'), NAMES, path.join(ROOT, 'ztest'), preamble);
const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

// ---------------------------------------------------------------- cookie 字符串
[
  ['空', ''],
  ['单键', 'a=1'],
  ['多键', 'a=1; b=2; c=3'],
  ['空段与空白', ' a = 1 ;; b=2 ;'],
  ['无等号段', 'a=1; junk; b=2'],
  ['等号在开头', '=x; a=1'],
  ['值含等号', 'a=b=c'],
  ['值含分号（截断）', 'a=1;2;b=3'],
  ['null', null],
].forEach(([note, text]) => {
  record('parse-cookie', note, [text], () => probe.parseCookieString(text));
});

[
  ['常规', { a: '1', b: '2' }],
  ['过滤 null', { a: null, b: '2' }],
  ['过滤空串', { a: '', b: '2' }],
  ['数字 0 保留', { a: 0 }],
  ['空对象', {}],
  ['null', null],
].forEach(([note, obj]) => {
  record('serialize-cookie', note, [obj], () => probe.serializeCookieObject(obj));
});

// ---------------------------------------------------------------- uin / key
['', null, '123', '00123', '000', 'o0123456', 'abc', 12345, 'x1y2z3', '0123abc'].forEach((raw) => {
  record('normalize-uin', String(raw), [raw], () => probe.normalizeQQUin(raw));
});

const cookieObjects = [
  ['普通', { uin: '123456' }],
  ['前导零', { uin: '00123456' }],
  ['qqmusic_uin 兜底', { qqmusic_uin: '222' }],
  ['p_uin 兜底', { p_uin: '333' }],
  ['微信 wxopenid 优先 wxuin', { wxopenid: 'wx1', wxuin: '444', uin: '555' }],
  ['login_type=2 走微信', { login_type: '2', wxuin: '666', uin: '777' }],
  ['全零', { uin: '0000' }],
  ['空对象', {}],
  ['null', null],
];
cookieObjects.forEach(([note, obj]) => {
  record('cookie-uin', note, [obj], () => probe.qqCookieUin(obj));
  record('cookie-playback-key', note, [obj], () => probe.qqCookiePlaybackKey(obj));
});

[
  ['qm_keyst', { qm_keyst: 'K1' }],
  ['qqmusic_key', { qqmusic_key: 'K2' }],
  ['music_key', { music_key: 'K3' }],
  ['p_skey', { p_skey: 'K4' }],
  ['skey', { skey: 'K5' }],
  ['psrf 兜底', { psrf_qqaccess_token: 'K6' }],
  ['wxskey 最后', { wxskey: 'K7' }],
  ['优先级', { skey: 'low', qm_keyst: 'high' }],
  ['全空', {}],
].forEach(([note, obj]) => {
  record('cookie-music-key', note, [obj], () => probe.qqCookieMusicKey(obj));
});

// ---------------------------------------------------------------- 值解码
const mangled = Buffer.from('周杰伦', 'utf8').toString('latin1');
const hexOfName = Buffer.from('周杰伦', 'utf8').toString('hex');
const cookieValues = [
  ['空', ''],
  ['纯 ASCII', 'hello'],
  ['带空格', '  hello  '],
  ['UTF-8 百分号', '%E5%91%A8%E6%9D%B0%E4%BC%A6'],
  ['GBK 百分号', '%D6%DC%BD%DC%C2%D7'],
  ['加号当空格', 'a+b+c'],
  ['单加号', '+'],
  ['反斜杠 u 转义', '\\u5468\\u6770\\u4f26'],
  ['多个 u 转义', 'x\\u4e2dy'],
  ['UTF-8 hex', hexOfName],
  ['短 hex', 'abcd'],
  ['latin1 乱码', mangled],
  ['混合编码', '%E4%B8%ADabc'],
  ['双百分号', '%2520'],
  ['非法百分号', '%ZZ'],
  ['坏百分号混好百分号', '%E4%B8%AD%ZZ'],
  ['结尾裸百分号', 'abc%'],
  ['百分号后一位', '%4'],
  ['中文原文', '周杰伦'],
  ['emoji', '%F0%9F%98%80'],
  ['百分号加转义', '%E4%B8%AD\\u6587'],
  ['长文本', 'a'.repeat(120)],
  ['带 U+FFFD', '\uFFFDabc'],
  ['控制字符', '\u0001abc'],
  ['nbsp 百分号', '%C2%A0'],
];
cookieValues.forEach(([note, value]) => {
  record('decode-cookie-value', note, [value], () => probe.decodeQQCookieValue(value));
});

// ---------------------------------------------------------------- 昵称 / 头像
const nickObjects = [
  ['ptnick_<uin>', { uin: '123', ptnick_123: '周杰伦' }],
  ['ptnick_0<uin> 补零', { uin: '123', ptnick_0123: '%E5%91%A8' }],
  ['ptnick 裸键', { ptnick: 'nick1' }],
  ['nick', { nick: 'nick2' }],
  ['nickname', { nickname: 'nick3' }],
  ['qq_nickname', { qq_nickname: 'nick4' }],
  ['优先级 ptnick_uin 最高', { uin: '1', ptnick_1: 'A', ptnick: 'B' }],
  ['只有别的 uin 的 ptnick', { uin: '9', ptnick_777: 'X' }],
  ['空对象', {}],
];
nickObjects.forEach(([note, obj]) => {
  record('cookie-nickname', note, [obj, obj.uin || null], () => probe.qqCookieNickname(obj, obj.uin || null));
});

const avatarObjects = [
  ['qqmusic_avatar', { qqmusic_avatar: 'http://a/1.jpg' }],
  ['avatar', { avatar: 'http://a/2.jpg' }],
  ['avatarUrl', { avatarUrl: 'http://a/3.jpg' }],
  ['headpic', { headpic: 'http://a/4.jpg' }],
  ['按 uin 生成', { uin: '10001' }],
  ['无 uin 无头像', {}],
];
avatarObjects.forEach(([note, obj]) => {
  record('cookie-avatar', note, [obj, obj.uin || null], () => probe.qqCookieAvatar(obj, obj.uin || null));
});

// ---------------------------------------------------------------- cookie 规范化
[
  ['普通', 'a=1; uin=123'],
  ['qqmusic_uin 提升为 uin', 'a=1; qqmusic_uin=456'],
  ['微信覆盖 uin', 'wxopenid=w; wxuin=789; uin=111'],
  ['login_type=2 覆盖', 'login_type=2; wxuin=222; uin=333'],
  ['uin 去前导零', 'uin=007'],
  ['空', ''],
].forEach(([note, text]) => {
  record('normalize-cookie-input', note, [text], () => probe.normalizeQQCookieInput(text));
});

// ---------------------------------------------------------------- 播放限制
[
  ['有会话', { result: 0 }, { hasSession: true, hasPlaybackKey: true }],
  ['无会话', { result: 0 }, { hasSession: false }],
  ['缺播放授权 104003', { result: 104003 }, { hasSession: true, hasPlaybackKey: false }],
  ['104003 有授权', { result: 104003 }, { hasSession: true, hasPlaybackKey: true }],
  ['VIP 文案', { msg: '需要开通会员' }, { hasSession: true, hasPlaybackKey: true }],
  ['英文 pay', { tips: 'please pay' }, { hasSession: true, hasPlaybackKey: true }],
  ['其他错误码', { code: 999 }, { hasSession: true, hasPlaybackKey: true }],
  ['空信息', {}, { hasSession: true, hasPlaybackKey: true }],
  ['session 是布尔', { result: 0 }, true],
  ['session 是布尔 false', { result: 0 }, false],
  ['info 为 null', null, { hasSession: true, hasPlaybackKey: true }],
].forEach(([note, info, session]) => {
  record('qq-restriction', note, [info, session], () => probe.classifyQQPlaybackRestriction(info, session));
});

[
  [true], ['1'], ['true'], ['yes'], ['vip'], ['VIP'], ['0'], [''], [null], [0], [1], ['no'], [undefined],
].forEach(([value]) => {
  record('truthy-hint', String(value), [value], () => probe.truthyQQPlaybackHint(value));
});

[
  ['vipRequired', { vipRequired: true }],
  ['needVip 字符串', { needVip: '1' }],
  ['onlyVipPlayable', { onlyVipPlayable: 'yes' }],
  ['only_vip_playable', { only_vip_playable: 'true' }],
  ['fee > 0', { fee: 1 }],
  ['Fee 大写', { Fee: 2 }],
  ['privilege 9', { privilege: 9 }],
  ['privilege 8', { privilege: 8 }],
  ['mediaPrivilege', { mediaPrivilege: 10 }],
  ['空', {}],
  ['全假', { vipRequired: 'no', fee: 0, privilege: 0 }],
].forEach(([note, hints]) => {
  record('qq-member-hints', note, [hints], () => probe.qqPlaybackMemberHints(hints));
});

// ---------------------------------------------------------------- 音源探测头
const probeBuffers = [
  ['ID3', '4944330300'],
  ['fLaC', '664c614300'],
  ['OggS', '4f67675300'],
  ['RIFF/WAVE', '524946460000000057415645'],
  ['RIFF 但不是 WAVE', '524946460000000041564920'],
  ['ftyp mp4', '00000018667479706d703432'],
  ['ftyp 不足 12 字节不算', '0000001866747970'],
  ['mpeg 帧同步', 'fffb9064'],
  ['mpeg 但掩码不对', 'ff1b9064'],
  ['空', ''],
  ['太短', '49'],
  ['纯零', '00000000'],
].forEach(([note, hex]) => {
  record('audio-magic', note, [hex], () => probe.audioProbeMagic(Buffer.from(hex, 'hex')));
});

// ---------------------------------------------------------------- 歌单判定
['liked', 'LIKE D', 'qq-liked', '201', 201, 'other', '', null, 0].forEach((id) => {
  record('is-liked-playlist', String(id), [id], () => probe.isQQLikedPlaylistId(id));
});

[
  ['id 是 liked', { id: 'liked' }],
  ['dirid 201', { dirid: 201 }],
  ['名字「我喜欢」', { name: '我喜欢' }],
  ['名字带符号「我·喜欢」', { name: '我·喜欢' }],
  ['名字「QQ音乐我的喜欢」', { diss_name: 'QQ音乐我的喜欢' }],
  ['不相关', { name: '每日推荐' }],
  ['空', {}],
].forEach(([note, pl]) => {
  record('is-favorite-playlist', note, [pl], () => probe.isQQFavoritePlaylist(pl));
});

[
  ['名字含空间', { name: '空间背景音乐' }],
  ['creator 含 qzone', { name: 'x', creator: 'QZone' }],
  ['不相关', { name: '普通歌单', creator: '某人' }],
  ['空', {}],
].forEach(([note, pl]) => {
  record('is-qzone-playlist', note, [pl], () => probe.isQzoneBackgroundPlaylist(pl));
});

// ---------------------------------------------------------------- 歌单 / 歌曲映射
[
  ['常规', { dissid: 11, diss_name: '歌单', diss_cover: 'c', song_cnt: 5, listen_num: 6, hostname: 'H' }, 'created'],
  ['dirid 201 变喜欢', { dirid: 201, diss_name: '随便' }, 'created'],
  ['名字像喜欢', { dissid: 12, diss_name: '我的喜欢' }, 'collect'],
  ['tid 兜底', { tid: 13, title: 'T' }, 'created'],
  ['数字 id', { id: 14, name: 'N' }, 'created'],
  ['空', {}, 'created'],
  ['null', null, 'collect'],
].forEach(([note, pl, kind]) => {
  record('map-qq-playlist', note, [pl, kind], () => probe.mapQQPlaylist(pl, kind));
});

[
  ['有 mid', ['abc', 300]],
  ['默认 300', ['abc']],
  ['无 mid', ['']],
  ['size 为 0 走默认', ['abc', 0]],
].forEach(([note, args]) => {
  record('album-cover', note, args, () => probe.qqAlbumCover(...args));
  record('singer-avatar', note, args, () => probe.qqSingerAvatar(...args));
});

[
  ['两条', [{ id: 1, mid: 'm1', name: 'A' }, { id: 2, mid: 'm2', name: 'B' }]],
  ['title 兜底', [{ mid: 'm3', title: 'T' }]],
  ['name 空被滤', [{ id: 1, name: '' }]],
  ['缺 name', [{ id: 2 }]],
  ['null 元素', [null, { name: 'C' }]],
  ['空数组', []],
  ['null', null],
].forEach(([note, raw]) => {
  record('map-qq-artists', note, [raw], () => probe.mapQQArtists(raw));
});

[
  ['完整', { mid: 'm1', id: 7, name: 'N', singer: 'S' }],
  ['songmid 兜底', { songmid: 'm2', title: 'T' }],
  ['id 当 mid', { id: 'm3', docid: 'd3', name: 'N' }],
  ['空', {}],
  ['null', null],
].forEach(([note, item]) => {
  record('map-qq-smart-song', note, [item], () => probe.mapQQSmartSong(item));
});

[
  ['完整', { id: 1, mid: 'm1', name: 'N', singer: [{ id: 2, mid: 's1', name: 'A' }], album: { mid: 'al1', name: 'AL' }, interval: 200, pay: { pay_play: 1 }, file: { media_mid: 'mm' } }, null],
  ['fallback 补齐', {}, { mid: 'fm', qqId: 9, name: 'FN', artist: 'FA', album: 'FAL', cover: 'fc', artists: [{ name: 'X' }] }],
  ['有艺人优先', { mid: 'm2', singer: [{ name: 'B' }] }, { artist: 'FA' }],
  ['pay 为 0', { mid: 'm3', pay: { pay_play: 0 } }, null],
  ['interval 缺失', { mid: 'm4' }, null],
  ['空', {}, {}],
].forEach(([note, track, fallback]) => {
  record('map-qq-track', note, [track, fallback], () => probe.mapQQTrack(track, fallback));
});

[
  ['直接是歌曲', { songmid: 'm1', songname: 'N', singer: [{ name: 'A' }], album: { name: 'AL', mid: 'al1' }, interval: 100 }],
  ['track_info 包一层', { track_info: { mid: 'm2', name: 'N2' } }],
  ['songInfo 包一层', { songInfo: { songmid: 'm3', title: 'T3' } }],
  ['空', {}],
].forEach(([note, raw]) => {
  record('map-qq-playlist-track', note, [raw], () => probe.mapQQPlaylistTrack(raw));
});

[
  ['完整', { commentid: 1, rootcommentcontent: 'hi', praisenum: 3, time: 1600000000, encrypt_uin: 'u1', nick: 'N', avatarurl: 'a' }],
  ['毫秒时间不乘', { id: 2, content: 'c', time: 1600000000000 }],
  ['user 对象', { id: 3, comment: 'x', user: { uin: 'u2', nickname: 'UN', avatar: 'ua' } }],
  ['空', {}],
].forEach(([note, raw]) => {
  record('map-qq-comment', note, [raw], () => probe.mapQQComment(raw));
});

// ---------------------------------------------------------------- 会员状态合并
[
  ['已登录且授权完整', { loggedIn: true, playbackKeyReady: true, membershipKnown: true }],
  ['已登录缺播放授权', { loggedIn: true, playbackKeyReady: false, membershipKnown: true }],
  ['会员未知', { loggedIn: true, playbackKeyReady: true }],
  ['陈旧正向', { loggedIn: true, playbackKeyReady: true, membershipKnown: true, membershipStale: true, isVip: true }],
  ['资料不可用', { loggedIn: true, playbackKeyReady: true, membershipKnown: true, profileUnavailable: true }],
  ['未登录', {}],
  ['null', null],
].forEach(([note, info]) => {
  record('vip-sync-state', note, [info, true], () => probe.withQQVipSyncState(info, true));
  record('vip-sync-state-no-probe', note, [info, false], () => probe.withQQVipSyncState(info, false));
});

[
  ['探针未知', { loggedIn: true, playbackKeyReady: true }, { resolved: false }],
  ['资料正向但探针否定', { loggedIn: true, playbackKeyReady: true, isVip: true }, { resolved: true, isVip: false }],
  ['资料正向 + 权威否定', { loggedIn: true, playbackKeyReady: true, isVip: true }, { resolved: true, isVip: false, authoritativeNegative: true }],
  ['缺授权 + 否定', { loggedIn: true, playbackKeyReady: false }, { resolved: true, isVip: false }],
  ['探针正向', {}, { resolved: true, isVip: true, vipType: 1, vipLevel: 'vip' }],
  ['探针 svip', {}, { resolved: true, isVip: true, isSvip: true, vipType: 2, svipType: 2, vipLevel: 'svip' }],
  ['vip 为 null', {}, null],
].forEach(([note, info, vip]) => {
  record('merge-vip-status', note, [info, vip, 'probe'], () => probe.mergeQQVipStatus(info, vip, 'probe'));
});

// ---------------------------------------------------------------- 资料归一化
[
  ['完整资料', { data: { creator: { nick: '周杰伦', headpic: 'h', vipInfo: { vipType: 1 } } } }],
  ['vipInfo 在顶层', { data: { nick: 'N', vipInfo: { viptype: 2 } } }],
  ['profile 包一层', { profile: { name: 'PN', avatar: 'pa' } }],
  ['result 包一层', { result: { title: 'RT' } }],
  ['空', {}],
  ['null', null],
].forEach(([note, body]) => {
  // 第三项是 `!!qqCookie` 的快照（切片函数读模块级变量，Rust 侧要显式传）。
  record('normalize-qq-profile', note, [body, { uin: '123', qm_keyst: 'k', ptnick_123: 'cookieNick' }, false], () =>
    probe.normalizeQQProfile(body, { uin: '123', qm_keyst: 'k', ptnick_123: 'cookieNick' }));
});

// normalizeQQProfile 的 hasCookie 分支：切片读模块级 `qqCookie`。
[
  ['有 cookie', 'a=1'],
  ['无 cookie', ''],
].forEach(([note, cookie]) => {
  probe.__setQQCookie(cookie);
  record('normalize-qq-profile-cookie', note, [{ data: {} }, { uin: '1', qm_keyst: 'k' }, cookie !== ''], () =>
    probe.normalizeQQProfile({ data: {} }, { uin: '1', qm_keyst: 'k' }));
});
probe.__setQQCookie('');

// ---------------------------------------------------------------- 签名 / id
['周杰伦', 'Jay Chou', 'a', '', '稻香'].forEach((text) => {
  record('qq-search-sign', text, [text], () => probe.qqSearchSign(text));
});

['123', 'o0123', '', 'abc', 'song-456'].forEach((id) => {
  record('normalize-qq-song-id', String(id), [id], () => probe.normalizeQQSongId(id));
});

// ---------------------------------------------------------------- 歌词
[
  ['普通', 'abc'],
  ['实体', '&lt;a&gt; &amp; &quot;b&quot; &nbsp;c'],
  ['十进制实体', '&#20013;&#25991;'],
  ['十六进制实体', '&#x4e2d;&#x6587;'],
  ['未知实体', '&copy;'],
  ['amp 后接 nbsp', '&amp;nbsp;'],
  ['null', null],
].forEach(([note, text]) => {
  record('decode-html-entities', note, [text], () => probe.decodeHtmlEntities(text));
});

const base64Lyric = Buffer.from('[00:01]line\n[00:02]line2', 'utf8').toString('base64');
[
  ['明文', '[00:01]中文歌词'],
  ['base64', base64Lyric],
  ['base64 带 BOM', Buffer.from('\uFEFF[00:01]x', 'utf8').toString('base64')],
  ['实体包裹', '&lt;[00:01]a&gt;'],
  ['CRLF', 'a\r\nb'],
  ['空', ''],
  ['短串不当 base64', 'abcd'],
  ['base64 但明显是 lrc', Buffer.from('[00:01]x[00:02]y', 'utf8').toString('base64')],
  ['null', null],
].forEach(([note, text]) => {
  record('decode-qq-lyric', note, [text], () => probe.decodeQQLyricText(text));
});

// ---------------------------------------------------------------- firstPopulatedObject
[
  ['第一个非空', [{}, { a: 1 }, { b: 2 }]],
  ['全是空', [{}, {}, null]],
  ['数组跳过', [[1], { c: 3 }]],
  ['null', null],
  ['字符串跳过', ['x', { d: 4 }]],
].forEach(([note, list]) => {
  record('first-populated', note, [list], () => probe.firstPopulatedObject(list));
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
    console.error(`qq-common fixture 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
    process.exit(1);
  }
  for (let index = 0; index < lines.length; index += 1) {
    if (existing[index] !== lines[index]) {
      console.error(
        `qq-common fixture 第 ${index + 1} 条不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`,
      );
      process.exit(1);
    }
  }
  console.log(`qq-common fixture 一致（${lines.length} 条）`);
} else {
  fs.writeFileSync(OUT, `${lines.join('\n')}\n`, 'utf8');
  console.log(`qq-common fixture 已写入（${lines.length} 条）`);
}
