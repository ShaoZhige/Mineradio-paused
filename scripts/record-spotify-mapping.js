#!/usr/bin/env node
/**
 * `server/spotify-api.js` 的**配置归一化 / URL / 错误映射 / 曲目歌单资料映射**层录制器。
 *
 * 这些函数大多没进 `module.exports`，所以把源码原样写进**同目录**的临时文件、
 * 末尾追加 `module.exports.__probe = {…}` 再 require —— 临时文件必须留在 `server/`
 * 下，否则源码顶部的 `require('../desktop/credential-crypto')` 解析不到。
 *
 * 🔴 必须先钉住 `TZ=UTC` 与 `SPOTIFY_API_BASE`：前者影响 `url` 的规范化输出（不影响），
 * 后者决定 `spotifyUrl` 的基址；后者在顶层就求值，改环境变量得在 require 之前。
 *
 * 用法：`node scripts/record-spotify-mapping.js --write` / `--check`。
 */
const fs = require('fs');
const path = require('path');

process.env.TZ = 'UTC';
// 顶层常量只读一次环境变量，所以要在 loadProbe 之前钉住。
process.env.SPOTIFY_API_BASE = 'https://api.spotify.com/v1';

const ROOT = path.join(__dirname, '..');
const OUT = path.join(
  ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'spotify-mapping-cases.jsonl',
);

function loadProbe() {
  const source = fs.readFileSync(path.join(ROOT, 'server', 'spotify-api.js'), 'utf8');
  const temp = path.join(ROOT, 'server', `.probe-spotify-mapping-${process.pid}.js`);
  fs.writeFileSync(
    temp,
    `${source}
module.exports.__probe = {
  normalizeText,
  uniqueList,
  normalizeScopes,
  spotifyClientIdLooksValid,
  inspectSpotifyRedirectUri,
  normalizeSpotifyFileConfig,
  spotifyUrl,
  spotifyTokenHeaders,
  spotifyErrorDetails,
  spotifyRetryAfterMs,
  spotifyImage,
  mapPartnerSong,
  mapPartnerPlaylist,
  partnerAccountAsProfile,
  mapSpotifyTrack,
  dedupeSpotifySongs,
  normalizeSpotifyProfile,
  mapSpotifyPlaylist,
  spotifyPlaylistCountsMissing,
  applySpotifyPlaylistTrackCounts,
  spotifyLibraryUri,
  lrcTimestamp,
  spotifyWaitLabel,
};
`,
    'utf8',
  );
  try {
    delete require.cache[temp];
    // 源码自己的 `module.exports` 只导出一部分，所以拿 `__probe`。
    return require(temp).__probe;
  } finally {
    try {
      fs.unlinkSync(temp);
    } catch (error) {
      /* 临时文件删不掉也不该让录制失败 */
    }
  }
}

const probe = loadProbe();

const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

// ---------- 文本 ----------
[
  ['普通句子', ' hello world '],
  ['连续空白', ' a \n\n b \t c '],
  ['U+FEFF 也算空白', '\uFEFF a \uFEFF'],
  ['U+0085 不算空白', '\u0085a\u0085'],
  ['全角空格 U+3000', '\u3000a\u3000b\u3000'],
  ['空串', ''],
  ['null', null],
  ['数字', 12],
  ['对象', { a: 1 }],
  ['数组', ['a', 'b']],
].forEach(([note, value]) => {
  record('normalize-text', note, [value], () => probe.normalizeText(value));
});

// ---------- uniqueList ----------
[
  ['重复与空白', [' a ', 'a', '', '  ', 'b']],
  ['非数组', 'not-an-array'],
  ['null', null],
  ['数字数组', [1, 2, 1]],
  ['对象元素', [{ a: 1 }, { a: 1 }]],
  ['空数组', []],
].forEach(([note, value]) => {
  record('unique-list', note, [value], () => probe.uniqueList(value));
});

// ---------- normalizeScopes ----------
[
  ['空格逗号分号', 'a b,c;d  a'],
  ['换行', 'a\nb\r\nc'],
  ['数组去重', ['a', ' a ', 'b']],
  ['null', null],
  ['数字零', 0],
  ['false', false],
  ['空串', ''],
  ['空数组', []],
  ['带 U+FEFF', '\uFEFFa\uFEFFb'],
].forEach(([note, value]) => {
  record('normalize-scopes', note, [value], () => probe.normalizeScopes(value));
});

// ---------- client id ----------
[
  ['内置 id', '65b708073fc0480ea92a077233ca87bd'],
  ['15 位太短', 'abcdefghijklmno'],
  ['16 位刚好', 'abcdefghijklmnop'],
  ['带连字符', 'abcdefgh-ijklmnop'],
  ['带下划线', 'abcdefgh_ijklmnop'],
  ['前后空格', '  abcdefghijklmnop  '],
  ['129 位太长', 'a'.repeat(129)],
  ['128 位刚好', 'a'.repeat(128)],
  ['空串', ''],
].forEach(([note, value]) => {
  record('client-id-valid', note, [value], () => probe.spotifyClientIdLooksValid(value));
});

// ---------- redirect uri ----------
[
  ['合法 login', 'http://127.0.0.1:5588/login'],
  ['合法 callback', 'http://127.0.0.1:5588/callback'],
  ['尾部斜杠', 'http://127.0.0.1:5588/login/'],
  ['IPv6 loopback', 'http://[::1]:5588/login'],
  ['无端口', 'http://127.0.0.1/login'],
  ['https', 'https://127.0.0.1:5588/login'],
  ['非 loopback', 'http://localhost:5588/login'],
  ['未知路径', 'http://127.0.0.1:5588/other'],
  ['带 userinfo', 'http://u:p@127.0.0.1:5588/login'],
  ['根路径', 'http://127.0.0.1:5588/'],
  ['不可解析', '  not a url  '],
  ['空串走默认', ''],
].forEach(([note, value]) => {
  const fallback = 'http://127.0.0.1:5588/login';
  record('redirect-uri', note, [value, fallback], () =>
    probe.inspectSpotifyRedirectUri(value, fallback),
  );
});

// ---------- 文件配置 ----------
[
  ['嵌套 spotify', { spotify: { client_id: 'abc', secret: 'shh', scope: 'a b', country: 'jp' }, clientId: 'ignored' }, 'cfg.json'],
  ['扁平', { id: 'x', scopes: ['a'] }, ''],
  ['非对象', 'nope', 'f.json'],
  ['null', null, ''],
  ['spotify 是数组', { spotify: ['x'], clientId: 'top' }, 'f'],
  ['clientId 空串回落到 client_id', { spotify: { clientId: '', client_id: 'second' } }, 'f'],
  ['scopes 为空数组回落到 scope', { spotify: { scopes: [], scope: 'a b' } }, 'f'],
  ['redirect 用 callbackUrl', { spotify: { callbackUrl: 'http://127.0.0.1:1/login' } }, 'f'],
].forEach(([note, raw, file]) => {
  record('file-config', note, [raw, file], () => probe.normalizeSpotifyFileConfig(raw, file));
});

// ---------- spotifyUrl ----------
[
  ['普通参数', '/search', { q: 'abc', limit: 5 }],
  ['跳过 null 与空串', '/search', { q: 'abc', market: null, offset: '' }],
  ['跳过数字零以外', '/search', { offset: 0 }],
  ['空格与符号', '/search', { q: 'a b&c=d', type: 'track' }],
  ['中文', '/search', { q: '夜曲' }],
  ['无参数', '/me', null],
  ['空参数对象', '/me', {}],
  ['已有同名参数', '/me/tracks?limit=1', { limit: 50 }],
  ['路径不带前导斜杠', 'me/playlists', { limit: 20 }],
  ['路径多个前导斜杠', '///search', { q: 'x' }],
  ['布尔值', '/x', { flag: true }],
].forEach(([note, pathname, params]) => {
  record('spotify-url', note, [pathname, params], () => probe.spotifyUrl(pathname, params));
});

// ---------- token headers ----------
[
  ['用 secret', { clientId: 'id', clientSecret: 'secret' }, true],
  ['不用 secret', { clientId: 'id', clientSecret: 'secret' }, false],
  ['没有 secret 但要求', { clientId: 'id' }, true],
  ['空对象', {}, true],
].forEach(([note, config, useClientSecret]) => {
  record('token-headers', note, [config, useClientSecret], () =>
    probe.spotifyTokenHeaders(config, useClientSecret),
  );
});

// ---------- retryAfterMs ----------
[
  ['1.5 秒', { retryAfter: 1.5 }],
  ['整数', { retryAfter: 3 }],
  ['零', { retryAfter: 0 }],
  ['负数', { retryAfter: -1 }],
  ['字符串数字', { retryAfter: '2' }],
  ['字符串非数字', { retryAfter: 'x' }],
  ['缺失', {}],
  ['null 值', { retryAfter: null }],
].forEach(([note, err]) => {
  record('retry-after-ms', note, [err], () => probe.spotifyRetryAfterMs(err));
});

// ---------- 错误映射 ----------
[
  ['401', { statusCode: 401 }],
  ['invalid_grant', { body: '{"error":"invalid_grant"}' }],
  ['403 premium JSON', {
    statusCode: 403,
    body: '{"error":{"status":403,"message":"Active premium subscription required for the owner of the app."}}',
  }],
  ['403 premium 纯文本', { statusCode: 403, body: 'Active premium subscription required' }],
  ['403 其他', { statusCode: 403, body: '{"error":{"status":403,"message":"Forbidden"}}' }],
  ['404', { statusCode: 404 }],
  ['500', { statusCode: 500 }],
  ['502', { statusCode: 502 }],
  ['503', { statusCode: 503 }],
  ['429 quota', {
    statusCode: 429,
    retryAfter: 12.2,
    body: '{"error":{"status":429,"reason":"QUOTA_EXCEEDED"}}',
  }],
  ['429 普通', { statusCode: 429, retryAfterMs: 2500 }],
  ['scope 关键字', { statusCode: 400, body: '{"error":"insufficient scope"}' }],
  ['permission 关键字', { code: 'SPOTIFY_PERMISSION', message: 'permission denied' }],
  ['err.code 优先', { code: 'CUSTOM_CODE', statusCode: 500 }],
  ['body 非 JSON 长文本', {
    statusCode: 400,
    body: 'x'.repeat(500),
  }],
  ['body 是对象而非字符串', { statusCode: 400, body: { error: 'oops' } }],
  ['什么都没有', {}],
  ['reauthRequired 显式', { reauthRequired: true }],
  ['channel 与 partnerFailure', { statusCode: 502, channel: ' partner ', partnerFailure: ' web-api ' }],
  ['apiMessage 对象无 message', { statusCode: 400, body: '{"error":{"reason":"BAD"}}' }],
  ['error_description', { body: '{"error":"invalid_client","error_description":"bad client"}' }],
].forEach(([note, err]) => {
  record('error-details', note, [err], () => probe.spotifyErrorDetails(err));
});

// ---------- 图片 ----------
[
  ['取最宽', [{ url: 'small', width: 64 }, { url: 'big', width: 640 }]],
  ['同宽取第一个', [{ url: 'a', width: 300 }, { url: 'b', width: 300 }]],
  ['缺 url', [{ width: 640 }, { url: 'ok' }]],
  ['非数组', 'x'],
  ['空数组', []],
  ['width 是字符串', [{ url: 'a', width: '64' }, { url: 'b', width: '640' }]],
  ['没有 width', [{ url: 'a' }, { url: 'b', width: 1 }]],
].forEach(([note, images]) => {
  record('image', note, [images], () => probe.spotifyImage(images));
});

// ---------- partner song ----------
[
  ['完整', {
    id: 't1', name: '曲', uri: 'spotify:track:t1', artist: '甲', album: '集',
    albumId: 'al1', albumUri: 'spotify:album:al1', cover: 'c', durationMs: 199600,
    artists: [{ id: 'a1', name: '甲', uri: 'spotify:artist:a1' }],
  }],
  ['最小', { id: 't1', name: '曲' }],
  ['缺 id', { name: '曲' }],
  ['缺 name', { id: 't1' }],
  ['artist 没有 name', { id: 't', name: 'n', artists: [{ id: 'a' }] }],
  ['durationMs 是 0', { id: 't', name: 'n', durationMs: 0 }],
  ['durationMs 缺失', { id: 't', name: 'n' }],
  // `artists` 是字符串时源码 `(entry.artists || []).map(...)` 会抛 —— 宿主不会传这种，
  // 录成 null（`null || []`）覆盖"给了但为空"的分支。
  ['artists 是 null', { id: 't', name: 'n', artists: null }],
].forEach(([note, entry]) => {
  record('partner-song', note, [entry, 2, 'q'], () => probe.mapPartnerSong(entry, 2, 'q'));
});

// ---------- partner playlist ----------
[
  ['owner 匹配', { id: 'p1', name: '单', ownerUsername: 'me' }, 'me'],
  ['canEdit', { id: 'p1', ownerUsername: 'other', canEdit: true }, 'me'],
  ['都不是', { id: 'p1', ownerUsername: 'other' }, 'me'],
  ['缺 id', { name: '单' }, 'me'],
  ['name 缺省', { id: 'p2' }, ''],
  ['uri 缺省', { id: 'p3', uri: '' }, ''],
  ['cover 是空串', { id: 'p4', cover: '' }, ''],
  ['profileId 为空', { id: 'p5', ownerUsername: '' }, ''],
  ['trackCount 字符串', { id: 'p6', trackCount: '7' }, ''],
].forEach(([note, card, profileId]) => {
  record('partner-playlist', note, [card, profileId], () =>
    probe.mapPartnerPlaylist(card, profileId),
  );
});

// ---------- partner account → profile ----------
[
  ['premium', { id: 'u1', nickname: 'Shao', avatar: 'pic', product: 'premium' }],
  ['free', { id: 'u2', product: 'free' }],
  ['其他产品', { id: 'u3', product: 'open' }],
  ['avatar 空', { id: 'u4', avatar: '' }],
  ['全空', {}],
].forEach(([note, account]) => {
  record('partner-account', note, [account], () => probe.partnerAccountAsProfile(account));
});

// ---------- web api track ----------
[
  ['完整', {
    id: 't1', name: ' 曲 ', uri: 'spotify:track:t1', duration_ms: 199600,
    artists: [{ id: 'a1', name: '甲' }, { name: '乙' }, { id: 'a3' }],
    album: { name: '集', id: 'al', uri: 'spotify:album:al', images: [{ url: 'cover', width: 640 }] },
    external_urls: { spotify: 'https://open.spotify.com/track/t1' },
    popularity: 42, explicit: true, preview_url: 'https://p/prev.mp3',
  }],
  ['is_local', { id: 't', name: 'n', is_local: true }],
  ['name 空白', { id: 't', name: '   ' }],
  ['缺 album', { id: 't', name: 'n' }],
  ['artists 空数组', { id: 't', name: 'n', artists: [] }],
  ['preview 为 null', { id: 't', name: 'n', preview_url: null }],
  ['popularity 字符串', { id: 't', name: 'n', popularity: '12' }],
  ['explicit 缺失', { id: 't', name: 'n' }],
].forEach(([note, track]) => {
  record('web-track', note, [track, 1, '关键词'], () =>
    probe.mapSpotifyTrack(track, 1, '关键词'),
  );
});

// ---------- 去重 ----------
[
  ['完全重复', [
    { id: 'a', name: '夜曲', artist: '甲' },
    { id: 'a', name: ' 夜曲 ', artist: '甲' },
  ]],
  ['id 带空格不算重复', [
    { id: 'a', name: '夜曲', artist: '甲' },
    { id: ' a ', name: '夜曲', artist: '甲' },
  ]],
  ['没有 id 也保留', [{ name: '夜曲' }, { name: '夜曲' }]],
  ['name 为空丢弃', [{ id: 'a', name: '   ' }]],
  // `(songs || []).forEach` 对非数组会抛，宿主不会传，跳过。
  ['大小写不同算重复', [
    { id: 'a', name: 'Song', artist: 'X' },
    { id: 'a', name: 'song', artist: 'x' },
  ]],
].forEach(([note, songs]) => {
  record('dedupe', note, [songs], () => probe.dedupeSpotifySongs(songs));
});

// ---------- 资料 ----------
[
  ['premium', { id: 'u1', display_name: 'Shao', product: 'PREMIUM', images: [{ url: 'pic', width: 300 }], country: 'CN' }],
  ['free', { product: 'free' }],
  ['空对象', {}],
  ['display_name 空串', { display_name: '', id: 'u2' }],
  ['product 未知值', { product: 'student' }],
].forEach(([note, profile]) => {
  record('profile', note, [profile], () => probe.normalizeSpotifyProfile(profile));
});

// ---------- web api playlist ----------
[
  ['items.total 优先', {
    id: 'p', name: ' 我的 ', owner: { id: 'me' }, items: { total: 7 },
    tracks: { total: 9 }, images: [{ url: 'c' }], public: true,
  }, { id: 'me' }],
  ['tracks.total 回落', { id: 'p', owner: { id: 'x' }, tracks: { total: 9 } }, { id: 'me' }],
  ['items.total 为 0 时回落', { id: 'p', owner: { id: 'x' }, items: { total: 0 }, tracks: { total: 4 } }, { id: 'me' }],
  ['items.total 是字符串 0', { id: 'p', items: { total: '0' }, tracks: { total: 4 } }, { id: 'me' }],
  ['缺 id', { name: '无' }, { id: 'me' }],
  ['owner 缺省', { id: 'p' }, { id: 'me' }],
  ['public 缺失', { id: 'p' }, null],
  ['collaborative', { id: 'p', collaborative: true }, null],
].forEach(([note, item, profile]) => {
  record('web-playlist', note, [item, profile], () => probe.mapSpotifyPlaylist(item, profile));
});

// ---------- 曲目数补齐 ----------
[
  ['全 0', [{ id: 'p1', trackCount: 0 }, { id: 'p2', trackCount: 0 }]],
  ['有一张非 0', [{ id: 'p1', trackCount: 0 }, { id: 'p2', trackCount: 3 }]],
  ['空数组', []],
  ['非数组', 'x'],
  ['trackCount 是字符串', [{ id: 'p1', trackCount: '2' }]],
].forEach(([note, playlists]) => {
  record('counts-missing', note, [playlists], () => probe.spotifyPlaylistCountsMissing(playlists));
});

[
  ['按 id 贴回', [{ id: 'p1', trackCount: 0 }, { id: 'p2', trackCount: 3 }], [
    { id: 'p2', tracks: { total: 3 } },
    { id: 'p1', tracks: { total: 5 } },
  ]],
  ['全部补上', [{ id: 'p1', trackCount: 0 }], [{ id: 'p1', tracks: { total: 2 } }]],
  ['items 里没有该 id', [{ id: 'p9', trackCount: 0 }], [{ id: 'p1', tracks: { total: 2 } }]],
  ['总数是负数忽略', [{ id: 'p1', trackCount: 7 }], [{ id: 'p1', tracks: { total: -1 } }]],
  ['总数非数字忽略', [{ id: 'p1', trackCount: 7 }], [{ id: 'p1', tracks: { total: 'x' } }]],
  ['重复 id 后者胜', [{ id: 'p1', trackCount: 0 }], [
    { id: 'p1', tracks: { total: 2 } },
    { id: 'p1', tracks: { total: 9 } },
  ]],
].forEach(([note, playlists, items]) => {
  record('apply-counts', note, [playlists, items], () => {
    const copy = JSON.parse(JSON.stringify(playlists));
    const filled = probe.applySpotifyPlaylistTrackCounts(copy, items);
    return { filled, playlists: copy };
  });
});

// ---------- library uri ----------
[
  ['字符串 id', 'track', 'abc'],
  ['缺 type 走 track', '', 'abc'],
  ['null type', null, 'abc'],
  ['完整 track uri', 'track', 'spotify:track:abc'],
  ['完整 album uri', 'track', 'spotify:album:xyz'],
  ['大写前缀', 'album', 'SPOTIFY:ALBUM:xyz'],
  ['剥离前缀', 'track', 'spotify:track:abc'],
  ['剥离 playlist 前缀', 'album', 'spotify:playlist:p1'],
  ['对象 spotifyUri 优先', 'track', { spotifyUri: 'spotify:track:s1', id: 'i1' }],
  ['对象 id 兜底', 'track', { id: 'i1' }],
  ['对象空值', 'track', {}],
  ['未知 type', 'bogus', 'abc'],
  ['空值', 'track', '  '],
  ['uri 带冒号', 'track', 'a:b'],
].forEach(([note, type, value]) => {
  record('library-uri', note, [type, value], () => probe.spotifyLibraryUri(type, value));
});

// ---------- 时间戳 ----------
[
  ['零', 0],
  ['65430', 65430],
  ['5ms', 5],
  ['59999', 59999],
  ['一分钟整', 60000],
  ['负数', -5],
  ['null', null],
  ['字符串', '1500'],
  ['超过 99 分钟', 6000000],
].forEach(([note, ms]) => {
  record('lrc-timestamp', note, [ms], () => probe.lrcTimestamp(ms));
});

// ---------- 等待文案 ----------
[
  ['45 秒', 45],
  ['89 秒', 89],
  ['90 秒', 90],
  ['1800 秒', 1800],
  ['0', 0],
  ['负数', -3],
  ['小数', 12.4],
  ['字符串', '30'],
].forEach(([note, seconds]) => {
  record('wait-label', note, [seconds], () => probe.spotifyWaitLabel(seconds));
});

// ---------- 落盘 ----------
const header = {
  shape: 'spotify-mapping/1',
  generatedBy: 'scripts/record-spotify-mapping.js',
};
const body = [JSON.stringify(header)]
  .concat(cases.map(item => JSON.stringify(item)))
  .join('\n')
  .concat('\n');

if (process.argv.includes('--write')) {
  fs.writeFileSync(OUT, body, 'utf8');
  console.log(`已写入 ${cases.length} 条用例 → ${path.relative(ROOT, OUT)}`);
} else if (process.argv.includes('--check')) {
  const previous = fs.existsSync(OUT) ? fs.readFileSync(OUT, 'utf8') : '';
  if (previous !== body) {
    console.error('fixture 与当前源码不一致，若确认为预期变更请跑 --write');
    process.exit(1);
  }
  console.log(`spotify-mapping fixture 一致（${cases.length} 条）`);
} else {
  console.log(`共 ${cases.length} 条用例；加 --write 落盘，--check 校验`);
}
