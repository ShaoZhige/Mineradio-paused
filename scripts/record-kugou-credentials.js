'use strict';

/**
 * `server/kugou-api.js` 凭据 / 签名 / 响应解析层的录制器。
 *
 * 这一层要录的函数有一半**没有导出**（`signatureAndroidParams`、`parseCookieString`…），
 * 所以不能直接 `require` 那个模块。办法是把源码原样写进一个临时文件，末尾追加一行
 * `module.exports.__probe = {…}`，再 `require` 那个临时文件 —— 录的仍然是**真实源码路径**，
 * 不是照抄一份逻辑。源码里没有相对 `require`，临时文件放在 tmpdir 也能加载。
 *
 * 涉及"现在"与随机数的地方（`createKugouMid`）在调用前后临时改写 `Date.now` 与
 * `Math.random`，让结果可复现；回放侧对应地把时间与随机数当参数传进去。
 *
 * 输出：`crates/mineradio-core/tests/fixtures/kugou-credentials-cases.jsonl`
 *   - 第 1 行是表头
 *   - 之后每行一条用例：`{kind, note, args, expected}`
 */

const fs = require('fs');
const os = require('os');
const path = require('path');

const ROOT = path.join(__dirname, '..');
const SRC = path.join(ROOT, 'server', 'kugou-api.js');
const OUT = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures', 'kugou-credentials-cases.jsonl');

/** 固定时钟与随机数：`createKugouMid` 的输入只有这样才可复现。 */
const FIXED_NOW = 1700000000000;
const FIXED_RANDOM = 0.123456789;

function loadProbe() {
  const source = fs.readFileSync(SRC, 'utf8');
  const names = [
    'normalizeKugouCookieInput',
    'parseCookieString',
    'parseKuGooCompound',
    'normalizeKugouMembershipKey',
    'kugouObjectHasMembershipSignal',
    'kugouObjectUserId',
    'firstPositiveKugouNumber',
    'extractKugouAuth',
    'kugouCookieUserId',
    'kugouCookieHasLogin',
    'kugouCookieHasPlayback',
    'createKugouMid',
    'kugouCloudKey',
    'signKey',
    'signatureAndroidParams',
    'signatureH5Params',
    'kugouSignParamsKey',
    'buildKugouRequestCookie',
    'decodeKugouDisplayText',
    'stripKugouHtml',
    'stripKugouFileName',
    'kugouCoverUrl',
    'resolveKugouAlbumAudioId',
    'pickKugouPlayUrl',
    'truthyParam',
    'kugouPlaybackTrial',
    'kugouPlaybackRestriction',
    'parseKugouListId',
  ];
  const tail = `\nmodule.exports.__probe = { ${names.join(', ')} };\n`;
  const target = path.join(os.tmpdir(), `mineradio-kugou-probe-${process.pid}.js`);
  fs.writeFileSync(target, source + tail, 'utf8');
  const loaded = require(target);
  fs.unlinkSync(target);
  for (const name of names) {
    if (typeof loaded.__probe[name] !== 'function') {
      throw new Error(`probe 里缺函数：${name}`);
    }
  }
  return loaded.__probe;
}

const probe = loadProbe();

// `createKugouMid` 会读 `Date.now()` 与 `Math.random()`。必须在**录用例之前**钉住：
// 顶层那些 `record(...)` 是立即求值的，放到文件末尾再改就晚了。
Date.now = () => FIXED_NOW;
Math.random = () => FIXED_RANDOM;

/** 一次调用 = 一条用例。`run()` 返回值就是期望值。 */
const cases = [];
function record(kind, note, args, run) {
  cases.push({ kind, note, args, expected: run() });
}

// ---------------------------------------------------------------- cookie

record('normalize', '空串原样', [''], () => probe.normalizeKugouCookieInput(''));
record('normalize', '字符串去首尾空白', ['  a=1; b=2  '], () => probe.normalizeKugouCookieInput('  a=1; b=2  '));
record('normalize', '数组滤掉假值后 join', [['a=1', '', null, 'b=2']], () =>
  probe.normalizeKugouCookieInput(['a=1', '', null, 'b=2']),
);
record('normalize', '对象按整数键在前的顺序拼', [{ b: 2, 10: 'x', a: 1 }], () =>
  probe.normalizeKugouCookieInput({ b: 2, 10: 'x', a: 1 }),
);
record('normalize', '数字与布尔值走 ToString', [{ n: 0, f: false }], () =>
  probe.normalizeKugouCookieInput({ n: 0, f: false }),
);
record('normalize', 'null 给空串', [null], () => probe.normalizeKugouCookieInput(null));
record('normalize', '数字给空串', [42], () => probe.normalizeKugouCookieInput(42));

record('cookie', '标准两条', ['a=1; b=2'], () => probe.parseCookieString('a=1; b=2'));
record('cookie', '没有等号 / 等号在开头都被丢掉', ['noeq; =v; k='], () => probe.parseCookieString('noeq; =v; k='));
record('cookie', '重复键取最后一次的值、留第一次的位置', ['k=1; j=9; k=2'], () =>
  probe.parseCookieString('k=1; j=9; k=2'),
);
record('cookie', '键值两侧空白被 trim', [' Token = abc ; uid = 123 '], () =>
  probe.parseCookieString(' Token = abc ; uid = 123 '),
);
record('cookie', '尾部分号产生空片段', ['a=1;'], () => probe.parseCookieString('a=1;'));
record('cookie', '值里允许再出现等号', ['a=b=c'], () => probe.parseCookieString('a=b=c'));
record('cookie', '对象输入先规范化', [{ a: 1, b: 2 }], () => probe.parseCookieString({ a: 1, b: 2 }));
record('cookie', '中文与百分号原样保留', ['nick=%E4%B8%AD; x=1'], () =>
  probe.parseCookieString('nick=%E4%B8%AD; x=1'),
);

record('compound', '百分号编码的复合串先解码再拆', ['KugooID%3D123%26token%3Dabc'], () =>
  probe.parseKuGooCompound('KugooID%3D123%26token%3Dabc'),
);
record('compound', '未编码也能拆', ['KugooID=1&token=2'], () => probe.parseKuGooCompound('KugooID=1&token=2'));
record('compound', '解不开就按原串拆', ['a=%zz&b=1'], () => probe.parseKuGooCompound('a=%zz&b=1'));
record('compound', '空串给空对象', [''], () => probe.parseKuGooCompound(''));
record('compound', '等号在开头的片段丢掉', ['=x&b=1'], () => probe.parseKuGooCompound('=x&b=1'));

// ---------------------------------------------------------------- 身份

record('auth', '访客：没有 cookie', [''], () => probe.extractKugouAuth(''));
record('auth', '只有 userid 没有 token：登录但不可播放', ['userid=123456'], () =>
  probe.extractKugouAuth('userid=123456'),
);
record('auth', 'userid 里的非数字被剔掉', ['userid=12ab34; token=t0k'], () =>
  probe.extractKugouAuth('userid=12ab34; token=t0k'),
);
record('auth', 'KuGoo 复合串里的昵称走 %u 解码', [
  'KuGoo=KugooID%3D9988%26NickName%3D%25u5C0F%25u660E%26token%3Dzz',
], () => probe.extractKugouAuth('KuGoo=KugooID%3D9988%26NickName%3D%25u5C0F%25u660E%26token%3Dzz'));
record('auth', 'svip 信号优先于 vip', ['userid=1; token=t; isSVIP=1; isVIP=1'], () =>
  probe.extractKugouAuth('userid=1; token=t; isSVIP=1; isVIP=1'),
);
record('auth', 'vip 字段是字符串 true 也算', ['userid=1; token=t; vip=true'], () =>
  probe.extractKugouAuth('userid=1; token=t; vip=true'),
);
record('auth', 'web 信号（role）不参与 membershipKnown', ['userid=1; token=t; role=6'], () =>
  probe.extractKugouAuth('userid=1; token=t; role=6'),
);
record('auth', 'kg_mid 已有时不覆盖', ['userid=1; token=t; kg_mid=fixed'], () =>
  probe.extractKugouAuth('userid=1; token=t; kg_mid=fixed'),
);
record('auth', '只有 KuGoo 也算登录', ['KuGoo=KugooID%3D7'], () => probe.extractKugouAuth('KuGoo=KugooID%3D7'));
record('auth', 'userid 为 0 不算登录', ['userid=0; token=t'], () => probe.extractKugouAuth('userid=0; token=t'));
record('auth', 'dfid 缺省给短横线', ['userid=1; token=t'], () => probe.extractKugouAuth('userid=1; token=t'));

record('userid', '从 cookie 串取 uid', ['userid=42; token=t'], () => probe.kugouCookieUserId('userid=42; token=t'));
record('userid', '从对象取 uid', [{ KuGoo: 'KugooID=7' }], () => probe.kugouCookieUserId({ KuGoo: 'KugooID=7' }));
record('has-login', '有 token 无 uid', ['token=t'], () => probe.kugouCookieHasLogin('token=t'));
record('has-login', '有 uid', ['userid=5'], () => probe.kugouCookieHasLogin('userid=5'));
record('has-playback', 'uid 与 token 俱全', ['userid=5; token=t'], () => probe.kugouCookieHasPlayback('userid=5; token=t'));
record('has-playback', '只有 uid 不行', ['userid=5'], () => probe.kugouCookieHasPlayback('userid=5'));

record('membership-key', '下划线与大小写归一', ['Is_VIP'], () => probe.normalizeKugouMembershipKey('Is_VIP'));
record('membership-key', '非字母数字全剔掉', [' vip-type '], () => probe.normalizeKugouMembershipKey(' vip-type '));
record('membership-key', '空值给空串', [null], () => probe.normalizeKugouMembershipKey(null));

record('signal', 'VIP 字段命中', [{ isVip: 1 }], () => probe.kugouObjectHasMembershipSignal({ isVip: 1 }));
record('signal', '过期字段也算信号', [{ vipEndTime: 1 }], () =>
  probe.kugouObjectHasMembershipSignal({ vipEndTime: 1 }),
);
record('signal', 'role 默认不算', [{ role: 6 }], () => probe.kugouObjectHasMembershipSignal({ role: 6 }));
record('signal-true', 'role 在 allowWebSignals 下算', [{ role: 6 }], () =>
  probe.kugouObjectHasMembershipSignal({ role: 6 }, true),
);
record('signal', '嵌套对象里的字段不扫', [{ extra: { isVip: 1 } }], () =>
  probe.kugouObjectHasMembershipSignal({ extra: { isVip: 1 } }),
);
record('signal', '数组不是对象', [[]], () => probe.kugouObjectHasMembershipSignal([]));

record('object-userid', 'user_id 兜底', [{ user_id: '55x' }], () => probe.kugouObjectUserId({ user_id: '55x' }));
record('object-userid', '非对象给空串', ['x'], () => probe.kugouObjectUserId('x'));

record('first-positive', '取第一个正数', [[{ a: '0' }, { a: '3' }], ['a']], () =>
  probe.firstPositiveKugouNumber([{ a: '0' }, { a: '3' }], ['a']),
);
record('first-positive', 'true 变成 1', [[{ a: true }], ['a']], () => probe.firstPositiveKugouNumber([{ a: true }], ['a']));
record('first-positive', 'vip 这类词也是 1', [[{ a: 'vip' }], ['a']], () =>
  probe.firstPositiveKugouNumber([{ a: 'vip' }], ['a']),
);
record('first-positive', '负数与 NaN 都跳过', [[{ a: -1, b: 'zz', c: 2 }], ['a', 'b', 'c']], () =>
  probe.firstPositiveKugouNumber([{ a: -1, b: 'zz', c: 2 }], ['a', 'b', 'c']),
);
record('first-positive', '都没有给 0', [[{}, null], ['a']], () => probe.firstPositiveKugouNumber([{}, null], ['a']));

// ---------------------------------------------------------------- 签名

record('mid', '有 seed 时优先用 seed', ['device'], () => probe.createKugouMid('device'));
record('mid', '没有 seed 用 Date.now', [''], () => probe.createKugouMid(''));
record('mid', 'null 也走 Date.now', [null], () => probe.createKugouMid(null));

record('cloud-key', 'hash 拼 kgcloud', ['abcdef'], () => probe.kugouCloudKey('abcdef'));
record('cloud-key', '空值按空串处理', [null], () => probe.kugouCloudKey(null));

record('sign-key', '默认 appid 与 userid', ['H', 'M', 0, undefined], () => probe.signKey('H', 'M', 0, undefined));
record('sign-key', '显式 appid', ['H', 'M', '99', 2000], () => probe.signKey('H', 'M', '99', 2000));

record('sig-android', '键排序、布尔与数字按 ToString', [{ b: '2', a: 1, c: true }], () =>
  probe.signatureAndroidParams({ b: '2', a: 1, c: true }, ''),
);
record('sig-android', '对象值走 JSON.stringify', [{ a: { x: 1 } }], () =>
  probe.signatureAndroidParams({ a: { x: 1 } }, ''),
);
record('sig-android', 'null 值走 JSON.stringify 得到 null 字面量', [{ a: null }], () =>
  probe.signatureAndroidParams({ a: null }, ''),
);
// 🔴 额外实参也要写进 `args`：回放时是按 `args` 逐个传的，漏了就会按"没有请求体"算。
record('sig-android', '带请求体', [{ z: '1' }, '{"k":1}'], () =>
  probe.signatureAndroidParams({ z: '1' }, '{"k":1}'),
);

record('sig-h5', '对象值退化成 [object Object]', [{ a: { x: 1 }, b: '2' }], () =>
  probe.signatureH5Params({ a: { x: 1 }, b: '2' }, null),
);
record('sig-h5', '有请求体时追加 JSON', [{ a: 1 }, { z: 2 }], () =>
  probe.signatureH5Params({ a: 1 }, { z: 2 }),
);
record('sig-h5', '请求体是字符串时不追加', [{ a: 1 }, 'raw'], () =>
  probe.signatureH5Params({ a: 1 }, 'raw'),
);

record('sign-params-key', '固定 key 的 md5', [1700000000], () => probe.kugouSignParamsKey(1700000000));

record('request-cookie', '空 cookie 补 kg_mid 与 kg_dfid', [''], () => probe.buildKugouRequestCookie(''));
record('request-cookie', '已有 kg_mid 不重复补', ['userid=1; kg_mid=m; token=t'], () =>
  probe.buildKugouRequestCookie('userid=1; kg_mid=m; token=t'),
);
record('request-cookie', '只有 dfid 时补 mid', ['kg_dfid=d'], () => probe.buildKugouRequestCookie('kg_dfid=d'));
record('request-cookie', '大写键也算已有', ['KG_MID=m; KG_DFID=d'], () => probe.buildKugouRequestCookie('KG_MID=m; KG_DFID=d'));
record('request-cookie', '重复键合并成一条', ['a=1; a=2'], () => probe.buildKugouRequestCookie('a=1; a=2'));

// ---------------------------------------------------------------- 响应清洗

record('display', '%uXXXX 转汉字', ['%u4E2D%u6587'], () => probe.decodeKugouDisplayText('%u4E2D%u6587'));
record('display', '百分号 UTF-8 转汉字', ['%E4%B8%AD%E6%96%87'], () => probe.decodeKugouDisplayText('%E4%B8%AD%E6%96%87'));
record('display', '已含汉字时不解百分号', ['中文 %20 x'], () => probe.decodeKugouDisplayText('中文 %20 x'));
record('display', '孤立百分号原样', ['50% off'], () => probe.decodeKugouDisplayText('50% off'));
record('display', '加号变成空格', ['a%20+b'], () => probe.decodeKugouDisplayText('a%20+b'));
record('display', '解不开保留原文', ['%E4%B8'], () => probe.decodeKugouDisplayText('%E4%B8'));
record('display', '首尾空白被削', ['  abc  '], () => probe.decodeKugouDisplayText('  abc  '));
record('display', '数字输入走 ToString', [12], () => probe.decodeKugouDisplayText(12));

record('strip-html', '普通标签被剥掉', ['<b>歌名</b>'], () => probe.stripKugouHtml('<b>歌名</b>'));
record('strip-html', '尖括号对不算标签', ['a<>b'], () => probe.stripKugouHtml('a<>b'));
record('strip-html', '没有闭合的尖括号保留', ['a<b'], () => probe.stripKugouHtml('a<b'));
record('strip-html', '标签里带属性', ['<em class="x">名</em>'], () => probe.stripKugouHtml('<em class="x">名</em>'));

record('file-name', '去掉扩展名', ['Artist - Title.mp3', ''], () => probe.stripKugouFileName('Artist - Title.mp3', ''));
record('file-name', '大写扩展名也去', ['A.FLAC', ''], () => probe.stripKugouFileName('A.FLAC', ''));
record('file-name', '歌手前缀被切掉', ['歌手 - 歌名.mp3', '歌手'], () => probe.stripKugouFileName('歌手 - 歌名.mp3', '歌手'));
record('file-name', '前缀之后的分隔符也削', ['歌手-歌名', '歌手'], () => probe.stripKugouFileName('歌手-歌名', '歌手'));
record('file-name', '不以歌手开头就不动', ['别人的歌手', '歌手'], () => probe.stripKugouFileName('别人的歌手', '歌手'));
record('file-name', '切完为空时回退原文', ['歌手', '歌手'], () => probe.stripKugouFileName('歌手', '歌手'));
record('file-name', '标签先被剥掉', ['<b>歌名</b>.mp3', ''], () => probe.stripKugouFileName('<b>歌名</b>.mp3', ''));

record('cover', '{size} 被替换', ['https://x/{size}/{size}.jpg', 400], () =>
  probe.kugouCoverUrl('https://x/{size}/{size}.jpg', 400),
);
record('cover', '缺省 240', ['https://x/{size}.jpg'], () => probe.kugouCoverUrl('https://x/{size}.jpg'));
record('cover', '空值给空串', [null], () => probe.kugouCoverUrl(null));

record('album-audio-id', 'mixSongId 优先', [{ mixSongId: '123', albumAudioId: '456' }], () =>
  probe.resolveKugouAlbumAudioId({ mixSongId: '123', albumAudioId: '456' }),
);
record('album-audio-id', '非纯数字跳过', [{ mixSongId: '12a', album_audio_id: '789' }], () =>
  probe.resolveKugouAlbumAudioId({ mixSongId: '12a', album_audio_id: '789' }),
);
record('album-audio-id', '都没有给 0', [{}], () => probe.resolveKugouAlbumAudioId({}));

record('play-url', '转义斜杠被还原', [{ url: 'https:\\/\\/a\\/b.mp3' }], () =>
  probe.pickKugouPlayUrl({ url: 'https:\\/\\/a\\/b.mp3' }),
);
record('play-url', '顶层缺失时看 data', [{ data: { play_url: 'http://x/y' } }], () =>
  probe.pickKugouPlayUrl({ data: { play_url: 'http://x/y' } }),
);
record('play-url', '数组取第一个能用的', [{ url: ['', 'https://a/1', 'https://a/2'] }], () =>
  probe.pickKugouPlayUrl({ url: ['', 'https://a/1', 'https://a/2'] }),
);
record('play-url', '带空格的串不算地址', [{ url: 'https://a/ b' }], () => probe.pickKugouPlayUrl({ url: 'https://a/ b' }));
record('play-url', '不是 http 的不认', [{ url: 'ftp://a/b' }], () => probe.pickKugouPlayUrl({ url: 'ftp://a/b' }));
record('play-url', '全空给空串', [{}], () => probe.pickKugouPlayUrl({}));

record('truthy-param', '数字 1', [1], () => probe.truthyParam(1));
record('truthy-param', '字符串 TRUE 大小写不敏感', [' TRUE '], () => probe.truthyParam(' TRUE '));
record('truthy-param', 'svip', ['svip'], () => probe.truthyParam('svip'));
record('truthy-param', '0 不算', [0], () => probe.truthyParam(0));

record('trial', '顶层标志', [{ trial: 1 }], () => probe.kugouPlaybackTrial({ trial: 1 }));
record('trial', 'data 里的标志', [{ data: { is_free_part: 'true' } }], () =>
  probe.kugouPlaybackTrial({ data: { is_free_part: 'true' } }),
);
record('trial', '都没有', [{ data: {} }], () => probe.kugouPlaybackTrial({ data: {} }));

record('restriction', '验证码错误码', [{ err_code: 30020 }], () => probe.kugouPlaybackRestriction({ err_code: 30020 }, null));
record('restriction', '客户端专属错误码', [{ err_code: 30022 }], () =>
  probe.kugouPlaybackRestriction({ err_code: 30022 }, null),
);
record('restriction', '登录类文案', [{ msg: '请重新登录' }], () => probe.kugouPlaybackRestriction({ msg: '请重新登录' }, null));
record('restriction', '付费文案：已登录 → vip_required', [{ errmsg: '需要会员' }, { playbackReady: true }], () =>
  probe.kugouPlaybackRestriction({ errmsg: '需要会员' }, { playbackReady: true }),
);
record('restriction', '付费文案：未登录 → login_required', [{ errmsg: 'VIP 专享' }, { playbackReady: false }], () =>
  probe.kugouPlaybackRestriction({ errmsg: 'VIP 专享' }, { playbackReady: false }),
);
record('restriction', '没有错误码时不写 upstreamCode', [{}, null], () => probe.kugouPlaybackRestriction({}, null));
record('restriction', 'data 里的文案兜底', [{ data: { msg: '仅限客户端' } }], () =>
  probe.kugouPlaybackRestriction({ data: { msg: '仅限客户端' } }, null),
);

record('list-id', '纯数字原样', ['123'], () => probe.parseKugouListId('123'));
record('list-id', '复合 id 取第四段', ['collection_1_2_345_6'], () => probe.parseKugouListId('collection_1_2_345_6'));
record('list-id', '不是数字也不是复合就原样', ['abc'], () => probe.parseKugouListId('abc'));
record('list-id', '空值给空串', [null], () => probe.parseKugouListId(null));

// ---------------------------------------------------------------- 输出

function main() {
  const write = process.argv.includes('--write');
  const lines = [
    JSON.stringify({
      shape: 'kugou-credentials/1',
      note: '由 scripts/record-kugou-credentials.js 生成；不要手改',
    }),
  ];
  for (const item of cases) {
    const text = JSON.stringify(item);
    const lone = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/.exec(text);
    if (lone) {
      // JSON 文本里能写成 `\ud800`，但 serde_json 会拒收孤立代理项 —— 这种用例录不了，
      // 要么改输入，要么在 Rust 侧用单测表达（见 kugou_credentials_recorded.rs）。
      throw new Error(`用例「${item.note}」的结果里有孤立代理项，serde_json 读不了`);
    }
    lines.push(text);
  }
  const body = lines.join('\n') + '\n';

  if (!write) {
    let current = '';
    try {
      current = fs.readFileSync(OUT, 'utf8');
    } catch (_) {
      process.stderr.write(`fixture 不存在：${OUT}\n`);
      process.exit(1);
    }
    if (current === body) {
      process.stdout.write(`kugou-credentials fixture 一致（${cases.length} 条）\n`);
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
