#!/usr/bin/env node
/**
 * `server/qishui-api.js` 的**文本 / 歌词 / 图片 / 资料 / 会员归一化**层录制器。
 *
 * 这些函数大多没进 `module.exports`，所以把源码原样写进**同目录**的临时文件、
 * 末尾追加 `module.exports.__probe = {…}` 再 require —— 临时文件必须留在 `server/`
 * 下，否则源码顶部的 `require('./qishui-client-bridge')` 会解析不到。
 *
 * 🔴 两个必须先钉住的东西：
 *   1. `Date.now()`：会员判定的"过期没有"全靠它。
 *   2. `TZ=UTC`：`Date.parse('2026-01-02T03:04')` 在 V8 里按本地时区解释。
 *
 * 用法：`node scripts/record-qishui-profile.js --write` / `--check`。
 */
const fs = require('fs');
const path = require('path');

process.env.TZ = 'UTC';

const ROOT = path.join(__dirname, '..');
const OUT = path.join(
  ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'qishui-profile-cases.jsonl',
);

/** 固定时钟：2026-05-29T08:26:40Z。所有"未来/过去"都相对它。 */
const FIXED_NOW = 1780000000000;
const HOUR = 3600 * 1000;
const DAY = 24 * HOUR;

function loadProbe() {
  const source = fs.readFileSync(path.join(ROOT, 'server', 'qishui-api.js'), 'utf8');
  const temp = path.join(ROOT, 'server', `.probe-qishui-profile-${process.pid}.js`);
  fs.writeFileSync(
    temp,
    `${source}
module.exports.__probe = {
  normalizeText,
  normalizeLyricBody,
  qishuiLyricTimestamp,
  qishuiConvertLyric,
  firstUrl,
  qishuiImageUrl,
  qishuiFirstImageUrl,
  pickObject,
  qishuiProfileFromUser,
  qishuiNormalizedFieldKey,
  qishuiExplicitPositive,
  qishuiExplicitNegative,
  qishuiMembershipLevelValue,
  qishuiMembershipExpiryMillis,
  qishuiMembershipObjectState,
  qishuiMembershipFromData,
  qishuiPlaybackMembershipFromPayload,
  qishuiProfileFromMeData,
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

// 必须在**任何用例求值之前**钉住：`record(...)` 是顶层立即执行的。
Date.now = () => FIXED_NOW;

const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

// ---------- 文本 ----------
[
  ['普通句子', ' hello world '],
  ['连续空白压成一个空格', 'a \n\n\t b'],
  ['只有空白', '   \n '],
  ['空串', ''],
  ['null', null],
  ['数字', 12],
  ['对象', { a: 1 }],
  ['数组', [1, 2]],
  ['BOM 是空白', '\uFEFF x \uFEFF'],
  ['NEL 不是空白', 'a\u0085b'],
  ['全角空格', 'a\u3000b'],
  ['假值与空串等价', false],
].forEach(([note, value]) => {
  record('normalize-text', note, [value], () => probe.normalizeText(value));
});

[
  ['CRLF 归一', 'a\r\n\r\nb'],
  ['单独 CR 归一', 'a\rb'],
  ['保留中间空格', ' a  b '],
  ['空串', ''],
  ['null', null],
].forEach(([note, value]) => {
  record('lyric-body', note, [value], () => probe.normalizeLyricBody(value));
});

[
  ['零', 0],
  ['一千米秒', 1234],
  ['六十一秒', 61234],
  ['负数夹到零', -5],
  ['非数字串', 'abc'],
  ['浮点毫秒', 1500.7],
  ['差一毫秒到一分钟', 59999],
  ['整分钟', 60000],
  ['空串', ''],
  ['null', null],
  ['超出两位数分钟', 6000000],
].forEach(([note, value]) => {
  record('lyric-timestamp', note, [value], () => probe.qishuiLyricTimestamp(value));
});

[
  ['逐字歌词', '[1000,500]<0,100,0>你<100,100,0>好'],
  ['圆括号逐字', '[2000,800](1000,200,0)前(1200,200,0)后'],
  ['没有时间戳的整段', '普通歌词\n没有时间戳'],
  ['空串', ''],
  ['只有时间戳没有内容', '[1000,500]'],
  ['混合：只有一行有效', '前言\n[1000,500]<0,100,0>词'],
  [
    '逐字标记被整体剥掉',
    '[3000,600]<0,100,0><100,100,0>',
  ],
  [
    '绝对时间戳与行首距离超过 500 走相加',
    '[10000,600](500,100,0)甲(600,100,0)乙',
  ],
  [
    '绝对时间戳贴着行首就用绝对值',
    '[10000,600](9900,100,0)甲',
  ],
  ['多行都有效', '[0,500]<0,100,0>a\n[600,500]<0,100,0>b'],
  ['CRLF 输入', '[0,500]<0,100,0>a\r\n[600,500]<0,100,0>b'],
  ['汉字正文带空格', '[0,500]<0,100,0>你 <200,100,0>好 '],
].forEach(([note, value]) => {
  record('convert-lyric', note, [value], () => probe.qishuiConvertLyric(value));
});

// ---------- URL ----------
[
  ['字符串', 'https://a/b.jpg'],
  ['数组取第一个非空', ['', 'https://a/b.jpg', 'https://a/c.jpg']],
  ['数组全空', ['', '']],
  ['对象 url_list 优先', { url_list: ['https://a/1.jpg'], url: 'https://a/2.jpg' }],
  ['空数组是真值，不落到 url', { url_list: [], url: 'https://a/2.jpg' }],
  ['嵌套对象', { url: { uri: 'https://a/3.jpg' } }],
  ['空对象', {}],
  ['数字', 42],
  ['null', null],
  ['空串', ''],
].forEach(([note, value]) => {
  record('first-url', note, [value], () => probe.firstUrl(value));
});

[
  ['字符串加后缀', 'https://a/b.jpg'],
  ['带波浪线不加后缀', 'https://a/b.jpg~tplv-x'],
  ['相对路径丢弃', '/b.jpg'],
  ['两侧空白', ' https://a/b.jpg '],
  ['数组', ['', 'https://a/b.jpg']],
  ['对象：urls 数组 + uri', { urls: ['https://cdn/x/'], uri: 'cover.jpg' }],
  ['对象：url 与 uri 相同不重复拼', { url: 'https://cdn/cover.jpg', uri: 'cover.jpg' }],
  ['对象：只有 uri 且是完整地址', { uri: 'https://cdn/cover.jpg' }],
  ['对象：空', {}],
  ['数字', 7],
].forEach(([note, value]) => {
  record('image-url', note, [value, '~c5_300x300.jpg'], () =>
    probe.qishuiImageUrl(value, '~c5_300x300.jpg'),
  );
});

record(
  'first-image-url',
  '取第一个能出图的',
  ['~s', null, '/x.jpg', 'https://a/b.jpg'],
  () => probe.qishuiFirstImageUrl('~s', null, '/x.jpg', 'https://a/b.jpg'),
);
record('first-image-url', '都没有', ['~s', null, '', {}], () =>
  probe.qishuiFirstImageUrl('~s', null, '', {}),
);

record('pick-object', '跳过数组与标量', [[1], 'x', { a: 1 }], () =>
  probe.pickObject([1], 'x', { a: 1 }),
);
record('pick-object', '都没有', [], () => probe.pickObject(null, 3, []));

// ---------- 资料 ----------
[
  [
    '完整资料',
    {
      nickname: '小汽',
      id: 'u1',
      larger_avatar_url: 'https://cdn/a.jpg',
      douyin_id: 'dy123',
    },
  ],
  ['空对象', {}],
  ['数组按空对象处理', [{ nickname: 'x' }]],
  ['只有一个字段', { nick_name: ' 汽 水 ' }],
  ['头像是数组', { avatar_url: ['', 'https://cdn/a.jpg'] }],
  ['全是假值', { nickname: '', id: 0 }],
  ['非对象', 'str'],
].forEach(([note, value]) => {
  record('profile-user', note, [value], () => probe.qishuiProfileFromUser(value));
});

[
  ['普通键', 'VIPType'],
  ['带下划线与连字符', 'vip_type-name'],
  ['中文键', '会员状态'],
  ['数字', 12],
  ['对象', { a: 1 }],
  ['null', null],
  ['空串', ''],
  ['表情符号被丢掉', 'a😀b'],
].forEach(([note, value]) => {
  record('field-key', note, [value], () => probe.qishuiNormalizedFieldKey(value));
});

const flagValues = [
  ['true', true],
  ['false', false],
  ['数字 2', 2],
  ['数字 0', 0],
  ['数字 -1', -1],
  ['null', null],
  ['字符串 1.5', '1.5'],
  ['字符串 0.0', '0.0'],
  ['字符串 0012', '0012'],
  ['字符串 yes', 'yes'],
  ['字符串 已开通', '已开通'],
  ['字符串 未开通', '未开通'],
  ['字符串 VIP', 'VIP'],
  ['字符串 abc', 'abc'],
  ['对象', { a: 1 }],
];
flagValues.forEach(([note, value]) => {
  record('explicit-positive', note, [value], () => probe.qishuiExplicitPositive(value));
  record('explicit-negative', note, [value], () => probe.qishuiExplicitNegative(value));
});

[
  ['svip', 'SVIP'],
  ['super vip 带空格', 'super vip'],
  ['超级会员', '超级会员'],
  ['vip', 'vip'],
  ['会员', '会员'],
  ['none', 'none'],
  ['未开通', '未开通'],
  ['空串', ''],
  ['看不懂', 'platinum'],
  ['数字', 3],
].forEach(([note, value]) => {
  record('member-level', note, [value], () => probe.qishuiMembershipLevelValue(value));
});

// ⚠️ 不录 `0` / `-5` 这类**纯数字串**：V8 的 legacy `Date.parse('0')` 会给出
// 2000-01-01，属于未移植的历史解析规则；两边都落在"早已过期"，业务结果一致。
[
  ['秒级时间戳', 1780000000],
  ['毫秒级时间戳', 1780000000000],
  ['空串', ''],
  ['null', null],
  ['ISO 日期', '2026-05-29T08:26:40Z'],
  ['无时区日期', '2026-05-29 08:26:40'],
  ['看不懂的串', 'not-a-date'],
  ['true', true],
  ['数字串', '1780000000'],
].forEach(([note, value]) => {
  record('member-expiry', note, [value], () => probe.qishuiMembershipExpiryMillis(value));
});

// ---------- 单对象状态 ----------
const stateCases = [
  ['只有 status=1', { status: 1 }],
  ['只有 status=0', { status: 0 }],
  ['status 是字符串 true', { status: 'true' }],
  ['status 是空串', { status: '' }],
  ['过期时间在未来', { expire_time: FIXED_NOW + DAY }],
  ['过期时间在过去', { expire_time: FIXED_NOW - DAY }],
  ['过期时间为零', { expire_time: 0 }],
  ['过期时间是空串', { expire_time: '' }],
  ['没有可识别字段', { foo: 'bar' }],
  ['数组', [1, 2]],
  ['标量', 'x'],
  ['SVIP 过期但 VIP 有效', { svip_expire_time: FIXED_NOW - DAY, vip_expire_time: FIXED_NOW + DAY }],
  ['VIP 过期但 SVIP 有效', { vip_expire_time: FIXED_NOW - DAY, svip_expire_time: FIXED_NOW + DAY }],
  ['通用过期 + status', { expire_time: FIXED_NOW + DAY, status: 0 }],
  ['两个未来时间取远的', { expire_time: FIXED_NOW + DAY, valid_until: FIXED_NOW + 3 * DAY }],
  // 层级专属字段比通用字段权威：通用过期已过、但本层级有效期还在 → 仍算有效。
  ['通用过期但层级仍有效', { expire_time: FIXED_NOW - DAY, vip_expire_time: FIXED_NOW + DAY }],
  ['通用有效但层级已过期', { expire_time: FIXED_NOW + DAY, vip_expire_time: FIXED_NOW - DAY }],
];
for (const [note, value] of stateCases) {
  for (const level of ['vip', 'svip', '']) {
    record('object-state', `${note} / level=${level || '空'}`, [value, level], () =>
      probe.qishuiMembershipObjectState(value, level),
    );
  }
}

// ---------- 整包扫描 ----------
const dataCases = [
  ['顶层 is_vip', { is_vip: true }],
  ['顶层 is_vip false', { is_vip: false }],
  ['vip_type 数字', { vip_type: 3 }],
  ['svip_type 数字', { svip_type: 2 }],
  ['svip 标记', { is_svip: true }],
  ['标签字段', { vip_level_name: '超级会员' }],
  ['容器字段 active', { vip_info: { status: 1, expire_time: FIXED_NOW + DAY } }],
  ['容器字段过期', { svip_info: { status: 1, expire_time: FIXED_NOW - DAY } }],
  ['嵌套两层', { data: { membership: { is_vip: true, vip_expire_time: FIXED_NOW + DAY } } }],
  ['数组里的对象', { list: [{ is_vip: true }] }],
  ['空对象', {}],
  ['null', null],
  ['字符串', 'x'],
  ['混合大小写键', { IsVip: 'yes' }],
  ['中文字段名', { 会员: true }],
  ['VIP 与 SVIP 并存', { is_vip: true, is_svip: true }],
  ['过期时间已过', { is_vip: true, vip_expire_time: FIXED_NOW - DAY }],
  ['超过 160 个键', Object.fromEntries(Array.from({ length: 200 }, (_, i) => [`k${i}`, i]).concat([['is_vip', true]]))],
];
for (const [note, value] of dataCases) {
  record('membership', note, [value], () => probe.qishuiMembershipFromData(value));
}

[
  ['账号级字段', { data: { user_membership: { is_vip: true, vip_type: 2 } } }],
  ['嵌套 user.membership', { data: { user: { membership: { is_vip: true } } } }],
  ['只有泛化 membership → 不可信', { data: { membership: { is_vip: true } } }],
  ['泛化 + 账号级 → 用账号级', { data: { membership: { is_svip: true }, account_membership: { is_vip: true } } }],
  ['账号级但看不出真假', { data: { user_membership: { foo: 1 } } }],
  ['直接是 payload', { user_membership: { is_svip: true } }],
  ['空 payload', {}],
  ['null', null],
].forEach(([note, value]) => {
  record('playback-membership', note, [value], () =>
    probe.qishuiPlaybackMembershipFromPayload(value),
  );
});

[
  [
    '标准 /me 返回',
    {
      data: {
        my_info: { nickname: '小汽', id: 'u1', avatar_url: 'https://cdn/a.jpg' },
        is_vip: true,
      },
    },
  ],
  [
    '顶层兜底字段',
    { data: { user_id: 'u2', nickname: '汽水', pic: 'https://cdn/b.jpg' } },
  ],
  ['没有 data 包装', { nickname: 'x', uid: 'u3' }],
  ['空对象', {}],
  ['null', null],
  ['数组', [1, 2]],
  ['字段都是空白', { data: { nickname: '  ', user_id: ' ' } }],
].forEach(([note, value]) => {
  record('profile-me', note, [value], () => probe.qishuiProfileFromMeData(value));
});

// ---------- 落盘 ----------
const header = {
  shape: 'qishui-profile/1',
  fixedNow: FIXED_NOW,
  generatedBy: 'scripts/record-qishui-profile.js',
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
  console.log(`qishui-profile fixture 一致（${cases.length} 条）`);
} else {
  console.log(`共 ${cases.length} 条用例；加 --write 落盘，--check 校验`);
}
