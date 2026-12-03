#!/usr/bin/env node
/**
 * `server/qishui-api.js` 的**音质评分 / 流候选 / 会员等级 / 播放限制**层录制器。
 *
 * 与 `record-qishui-profile.js` 一样：源码原样写进 `server/` 下的临时文件、末尾追加
 * `module.exports.__probe = {…}` 再 require（相对 require 不能跨目录）。
 *
 * 这一刀**不读钟也不读随机**，所以表头只有 shape。
 *
 * 用法：`node scripts/record-qishui-stream.js --write` / `--check`。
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
  'qishui-stream-cases.jsonl',
);

function loadProbe() {
  const source = fs.readFileSync(path.join(ROOT, 'server', 'qishui-api.js'), 'utf8');
  const temp = path.join(ROOT, 'server', `.probe-qishui-stream-${process.pid}.js`);
  fs.writeFileSync(
    temp,
    `${source}
module.exports.__probe = {
  pickArray,
  qishuiObjectString,
  qishuiObjectNumber,
  qishuiNormalizeDurationSeconds,
  qishuiNormalizeBitrateKbps,
  qishuiBitrateForUi,
  qishuiQualityRank,
  qishuiPlaybackLevel,
  qishuiBetterStreamCandidate,
  qishuiBestStreamCandidate,
  qishuiTrackPlaybackRestriction,
  qishuiNormalizeRequiredTier,
  qishuiHigherRequiredTier,
  qishuiStreamRequiredTier,
  qishuiMembershipTier,
  qishuiRequiredTierAllowed,
  qishuiStreamAllowedForMembership,
  qishuiBestStreamCandidateForMembership,
  qishuiStreamUrlFrom,
  qishuiBitrateFromUrl,
  qishuiBitrateFromSize,
  qishuiStreamFromObject,
  qishuiMaybeParseJson,
  qishuiVideoModelPlayAuth,
  qishuiVideoModelQualityHint,
  collectStreams: (value, keyHint, inherited) => {
    const out = [];
    qishuiCollectVideoModelStreams(value, keyHint, inherited, out);
    return out;
  },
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

const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

// ---------- 取值助手 ----------
record('pick-array', '第一个数组', [[1], 'x', [2, 3]], () => probe.pickArray([1], 'x', [2, 3]));
record('pick-array', '都没有', [1, 'x', {}], () => probe.pickArray(1, 'x', {}));

[
  ['普通字符串', { name: ' 汽 水 ' }, ['name']],
  ['数组取第一个非空', { list: ['', ' a ', 'b'] }, ['list']],
  ['跳过 null 继续找', { a: null, b: 'x' }, ['a', 'b']],
  ['对象字段跳过', { a: { x: 1 }, b: 'y' }, ['a', 'b']],
  ['数字转字符串', { n: 320 }, ['n']],
  ['没有命中', {}, ['a', 'b']],
  ['入参不是对象', 'str', ['a']],
  ['数组入参', ['x'], ['a']],
].forEach(([note, value, keys]) => {
  record('object-string', note, [value, keys], () => probe.qishuiObjectString(value, keys));
  record('object-number', note, [value, keys], () => probe.qishuiObjectNumber(value, keys));
});

// ---------- 时长 / 码率归一 ----------
[
  ['零', 0],
  ['负数', -5],
  ['毫秒', 45000],
  ['正好 1000', 1000],
  ['刚过 1000', 1001],
  ['小数 1500.6', 1500.6],
  ['字符串', '60000'],
  ['null', null],
  ['空串', ''],
].forEach(([note, value]) => {
  record('duration-seconds', note, [value], () => probe.qishuiNormalizeDurationSeconds(value));
  record('bitrate-kbps', note, [value], () => probe.qishuiNormalizeBitrateKbps(value));
  record('bitrate-for-ui', note, [value], () => probe.qishuiBitrateForUi(value));
});

// ---------- 音质评分 ----------
const qualityCases = [
  ['空', '', '', 0],
  ['只有码率 128', '', '', 128],
  ['只有码率 192', '', '', 192],
  ['只有码率 320', '', '', 320],
  ['只有码率 999', '', '', 999],
  ['只有码率 1000', '', '', 1000],
  ['standard 标签', 'standard', '', 0],
  ['normal 标签', 'normal', '', 0],
  ['hq 标签', 'hq', '', 0],
  ['highest 标签', 'highest', '', 0],
  ['high 标签', 'high', '', 0],
  ['320 标签', '320', '', 0],
  ['low 标签', 'low', '', 0],
  ['preview 标签', 'preview', '', 0],
  ['atmos', 'atmos', '', 0],
  ['dolby', 'dolby', '', 0],
  ['spatial', 'spatial', '', 0],
  ['hires 无证据', 'hires', '', 0],
  ['hires + flac 格式', 'hires', 'flac', 0],
  ['hires + 900 码率', 'hires', '', 900],
  ['master + flac', 'master', 'flac', 0],
  ['lossless 标签', 'lossless', '', 0],
  ['sq 标签', 'sq', '', 0],
  ['svip 标签', 'svip', '', 0],
  ['flac 格式', '', 'flac', 0],
  ['alac 格式', '', 'alac', 0],
  ['wav 格式', '', 'wav', 0],
  ['大小写混写', 'Hi-Res', '', 0],
  ['带分隔符', 'hi-res', '', 0],
  ['mp3 格式无信息', '', 'mp3', 0],
];
qualityCases.forEach(([note, quality, format, bitrate]) => {
  record('quality-rank', note, [quality, format, bitrate], () =>
    probe.qishuiQualityRank(quality, format, bitrate),
  );
  record('playback-level', note, [quality, format, bitrate], () =>
    probe.qishuiPlaybackLevel(quality, format, bitrate),
  );
});

// ---------- 候选比较 ----------
const streamA = { url: 'a', duration: 200, quality: 'standard', bitrate: 128, size: 100 };
const streamB = { url: 'b', duration: 200, quality: 'flac', bitrate: 900, size: 100 };
const streamC = { url: 'c', duration: 200, quality: 'flac', bitrate: 900, size: 200 };
record('better-candidate', '没有对照一律更好', [streamA, null], () =>
  probe.qishuiBetterStreamCandidate(streamA, null),
);
record('better-candidate', '高音质胜出', [streamB, streamA], () =>
  probe.qishuiBetterStreamCandidate(streamB, streamA),
);
record('better-candidate', '低音质落败', [streamA, streamB], () =>
  probe.qishuiBetterStreamCandidate(streamA, streamB),
);
record('better-candidate', '同分看码率', [{ url: 'x', quality: 'flac', bitrate: 900 }, { url: 'y', quality: 'flac', bitrate: 1000 }], () =>
  probe.qishuiBetterStreamCandidate(
    { url: 'x', quality: 'flac', bitrate: 900 },
    { url: 'y', quality: 'flac', bitrate: 1000 },
  ),
);
record('better-candidate', '同质同码率看体积', [streamC, streamB], () =>
  probe.qishuiBetterStreamCandidate(streamC, streamB),
);
record('better-candidate', '时长差两秒按长的算', [{ url: 'x', duration: 300, quality: 'standard' }, { url: 'y', duration: 200, quality: 'flac' }], () =>
  probe.qishuiBetterStreamCandidate(
    { url: 'x', duration: 300, quality: 'standard' },
    { url: 'y', duration: 200, quality: 'flac' },
  ),
);
record('better-candidate', '时长差一秒不算差', [{ url: 'x', duration: 201, quality: 'standard' }, { url: 'y', duration: 200, quality: 'flac' }], () =>
  probe.qishuiBetterStreamCandidate(
    { url: 'x', duration: 201, quality: 'standard' },
    { url: 'y', duration: 200, quality: 'flac' },
  ),
);

const candidateList = [
  null,
  { quality: 'flac', bitrate: 900 },
  { url: '', quality: 'flac' },
  { url: 'a', quality: 'standard', bitrate: 128 },
  { url: 'b', quality: 'flac', bitrate: 900 },
];
record('best-candidate', '跳过无 url 的', [candidateList], () =>
  probe.qishuiBestStreamCandidate(candidateList),
);
record('best-candidate', '空数组', [[]], () => probe.qishuiBestStreamCandidate([]));
// `qishuiBestStreamCandidate('x')` 在 JS 里会直接抛 `forEach is not a function`，
// 上游只会传数组，所以这里不录 —— Rust 侧给 `null` 是防御，不是行为差异。

// ---------- 播放限制 ----------
const restrictionCases = [
  ['fee 为 1', { fee: 1 }],
  ['fee 为 2', { fee: 2 }],
  ['fee 是字符串 1', { fee: '1' }],
  ['privilege 为 9', { privilege: 9 }],
  ['privilege 为 8', { privilege: 8 }],
  ['vip 标记 true', { is_vip: true }],
  ['vip 标记字符串 yes', { vip_required: 'yes' }],
  ['vip 标记 false', { is_vip: false }],
  ['svip 标记', { is_svip: true }],
  ['嵌套一层', { data: { fee: 1 } }],
  ['账号容器整枝跳过', { membership: { is_vip: true }, fee: 0 }],
  ['userinfo 容器整枝跳过', { userinfo: { privilege: 9 } }],
  ['数组里的对象', { list: [{ fee: 1 }] }],
  ['深层嵌套', { a: { b: { c: { privilege: 12 } } } }],
  ['空对象', {}],
  ['null', null],
  ['字符串', 'x'],
  ['多个证据', { fee: 1, privilege: 9 }],
];
restrictionCases.forEach(([note, value]) => {
  record('restriction', note, [value], () => probe.qishuiTrackPlaybackRestriction(value));
});

// ---------- 等级 ----------
[
  ['svip', 'svip'],
  ['Super VIP', 'super vip'],
  ['hires', 'hires'],
  ['high-res', 'high-res'],
  ['master', 'master'],
  ['atmos', 'atmos'],
  ['vip', 'vip'],
  ['lossless', 'lossless'],
  ['sq', 'sq'],
  ['flac', 'flac'],
  ['exhigh', 'exhigh'],
  ['320', '320'],
  ['free', 'free'],
  ['空串', ''],
  ['看不懂', 'platinum'],
].forEach(([note, value]) => {
  record('required-tier', note, [value], () => probe.qishuiNormalizeRequiredTier(value));
});

record('higher-tier', 'vip 与 svip', ['vip', 'svip'], () =>
  probe.qishuiHigherRequiredTier('vip', 'svip'),
);
record('higher-tier', 'free 与 vip', ['free', 'vip'], () =>
  probe.qishuiHigherRequiredTier('free', 'vip'),
);
record('higher-tier', '都看不懂', ['x', 'y'], () => probe.qishuiHigherRequiredTier('x', 'y'));

const streamTierCases = [
  ['声明 svip', { requiredTier: 'svip' }],
  ['声明 free 但质量是 hires', { requiredTier: 'free', quality: 'hires' }],
  ['flac 格式', { format: 'flac' }],
  ['900 码率', { bitrate: 900 }],
  ['320 码率', { bitrate: 320000 }],
  ['195 码率', { bitrate: 195 }],
  ['192 码率', { bitrate: 192 }],
  ['atmos', { definition: 'atmos' }],
  ['普通', { quality: 'standard', bitrate: 128000 }],
];
streamTierCases.forEach(([note, value]) => {
  record('stream-tier', note, [value], () => probe.qishuiStreamRequiredTier(value));
});

const memberships = [
  ['未知', {}],
  ['已知但免费', { membershipKnown: true }],
  ['VIP', { membershipKnown: true, isVip: true }],
  ['SVIP', { membershipKnown: true, isVip: true, isSvip: true }],
];
memberships.forEach(([note, membership]) => {
  record('membership-tier', note, [membership], () => probe.qishuiMembershipTier(membership));
  ['free', 'vip', 'svip'].forEach(requiredTier => {
    record('tier-allowed', `${requiredTier} / ${note}`, [requiredTier, membership], () =>
      probe.qishuiRequiredTierAllowed(requiredTier, membership),
    );
  });
});

const paidStream = { url: 'a', quality: 'flac', bitrate: 900 };
const freeStream = { url: 'b', quality: 'standard', bitrate: 128 };
record('stream-allowed', '无 url 一律不可用', [{ quality: 'standard' }, { membershipKnown: true }], () =>
  probe.qishuiStreamAllowedForMembership({ quality: 'standard' }, { membershipKnown: true }),
);
record('stream-allowed', '免费流放行', [freeStream, {}], () =>
  probe.qishuiStreamAllowedForMembership(freeStream, {}),
);
record('stream-allowed', '付费流遇到未知会员', [paidStream, {}], () =>
  probe.qishuiStreamAllowedForMembership(paidStream, {}),
);
record('stream-allowed', '付费流遇到 VIP', [paidStream, { membershipKnown: true, isVip: true }], () =>
  probe.qishuiStreamAllowedForMembership(paidStream, { membershipKnown: true, isVip: true }),
);
record(
  'best-for-membership',
  '过滤掉付费流',
  [[paidStream, freeStream], {}],
  () => probe.qishuiBestStreamCandidateForMembership([paidStream, freeStream], {}),
);
record(
  'best-for-membership',
  'VIP 拿得到付费流',
  [[freeStream, paidStream], { membershipKnown: true, isVip: true }],
  () =>
    probe.qishuiBestStreamCandidateForMembership([freeStream, paidStream], {
      membershipKnown: true,
      isVip: true,
    }),
);

// ---------- 地址 ----------
[
  ['主地址', { main_play_url: 'https://a/1.mp3' }],
  ['主地址在 url 字段', { url: ' https://a/2.mp3 ' }],
  ['备用字段', { backup_play_url: 'https://a/3.mp3' }],
  ['备用数组', { backup_urls: ['https://a/4.mp3', 'https://a/5.mp3'] }],
  ['UrlList', { UrlList: [{ url: 'https://a/6.mp3' }] }],
  ['都没有', {}],
  ['空主地址落到备用', { main_play_url: '', backup_url: 'https://a/7.mp3' }],
].forEach(([note, value]) => {
  record('stream-url', note, [value], () => probe.qishuiStreamUrlFrom(value));
});

[
  ['查询串 br', 'https://cdn/a.mp3?br=999'],
  ['查询串 bitrate 优先于 br', 'https://cdn/a.mp3?bitrate=320&br=999'],
  ['查询串 br 为 0 继续看下一个', 'https://cdn/a.mp3?br=0&bit_rate=640'],
  ['文件名 320kbps', 'https://cdn/a-320kbps.mp3'],
  ['文件名 128k', 'https://cdn/a_128k.mp3'],
  ['文件名 3200k 认成 3200', 'https://cdn/a.3200k.mp3'],
  ['没有线索', 'https://cdn/a.mp3'],
  ['相对地址', '/a-320k.mp3'],
  ['空串', ''],
].forEach(([note, value]) => {
  record('bitrate-from-url', note, [value], () => probe.qishuiBitrateFromUrl(value));
});

[
  ['正常', 4_000_000, 100],
  ['太小', 100_000, 100],
  ['太大', 200_000_000, 100],
  ['时长零', 4_000_000, 0],
  ['体积零', 0, 100],
  ['毫秒时长', 4_000_000, 100_000],
].forEach(([note, size, duration]) => {
  record('bitrate-from-size', note, [size, duration], () =>
    probe.qishuiBitrateFromSize(size, duration),
  );
});

// ---------- 流对象 ----------
const richStream = {
  main_play_url: 'https://cdn/a.mp3?br=320',
  size: 4_000_000,
  format: 'mp3',
  quality: '320',
  duration: 100,
};
record('stream-object', '完整对象', [richStream, {}], () =>
  probe.qishuiStreamFromObject(richStream, {}),
);
record(
  'stream-object',
  '元信息里拿格式与体积',
  [{ url: 'https://cdn/b.flac', meta: { format: 'flac', size: 5_000_000 } }, {}],
  () => probe.qishuiStreamFromObject({ url: 'https://cdn/b.flac', meta: { format: 'flac', size: 5_000_000 } }, {}),
);
record(
  'stream-object',
  '继承时长与 auth',
  [{ url: 'https://cdn/c.mp3', bitrate: 128 }, { auth: 'A1', duration: 180 }],
  () =>
    probe.qishuiStreamFromObject({ url: 'https://cdn/c.mp3', bitrate: 128 }, { auth: 'A1', duration: 180 }),
);
record(
  'stream-object',
  'gear_des_key 推质量',
  [{ url: 'https://cdn/d.mp3', gear_des_key: 'hires_gear' }, {}],
  () => probe.qishuiStreamFromObject({ url: 'https://cdn/d.mp3', gear_des_key: 'hires_gear' }, {}),
);
record(
  'stream-object',
  '加密信息里的 play_auth',
  [{ url: 'https://cdn/e.mp3', encrypt_info: { spade_a: 'auth-e' } }, {}],
  () =>
    probe.qishuiStreamFromObject(
      { url: 'https://cdn/e.mp3', encrypt_info: { spade_a: 'auth-e' } },
      {},
    ),
);
record('stream-object', '没有 url', [{ size: 1 }, {}], () =>
  probe.qishuiStreamFromObject({ size: 1 }, {}),
);
record('stream-object', '非对象', ['x', {}], () => probe.qishuiStreamFromObject('x', {}));

// ---------- JSON 剥壳 ----------
// 真正的四层嵌套：`{a:1}` 连做五次 stringify（第一次是对象，之后都是字符串）。
// 剥三层后剩的是 `{"a":1}` 这个**字符串**，剥两层会剩更外一层 —— 两者不同，
// 这样才钉得住 `for (let i = 0; i < 3 ...)` 的 3。
const nestedFour = (() => {
  let value = { a: 1 };
  for (let i = 0; i < 5; i++) value = JSON.stringify(value);
  return value;
})();
record('maybe-json', '四层嵌套只剥三层', [nestedFour], () => probe.qishuiMaybeParseJson(nestedFour));

[
  ['对象字符串', '{"a":1}'],
  ['两层引号', '"{\\"a\\":1}"'],
  ['三层引号', '"\\"{\\\\\\"a\\\\\\":1}\\""'],
  ['四层引号只剥三层', '"\\"\\"\\"{\\\\\\"a\\\\\\":1}\\""'],
  ['非 JSON 串', 'not json'],
  ['空串', ''],
  ['纯空白', '   '],
  ['数字字符串', '42'],
  ['字符串字面量', '"hello"'],
  ['对象入参', { a: 1 }],
].forEach(([note, value]) => {
  record('maybe-json', note, [value], () => probe.qishuiMaybeParseJson(value));
});

// ---------- 视频模型流收集 ----------
const videoModel = {
  video_meta: {
    encrypt_info: { spade_a: 'auth-1' },
    video_duration: 120,
    gear_des_key: 'hires_gear',
    main_play_url: 'https://cdn/v1.mp3',
  },
  child: {
    play_url: 'https://cdn/v2.mp3',
    size: 3_000_000,
  },
  label: 'not-an-object',
  number: 7,
};
record('collect-streams', '两层结构', [videoModel, '', {}], () =>
  probe.collectStreams(videoModel, '', {}),
);
record(
  'collect-streams',
  'JSON 字符串会被剥壳',
  ['{"play_url":"https://cdn/v3.mp3","bitrate":320}', '', {}],
  () => probe.collectStreams('{"play_url":"https://cdn/v3.mp3","bitrate":320}', '', {}),
);
record('collect-streams', '数组', [[{ url: 'https://cdn/v4.mp3' }], '', {}], () =>
  probe.collectStreams([{ url: 'https://cdn/v4.mp3' }], '', {}),
);
record('collect-streams', '空', [null, '', {}], () => probe.collectStreams(null, '', {}));

[
  ['加密信息', { encrypt_info: { spade_a: 'x' } }],
  ['顶层 play_auth', { play_auth: 'y' }],
  ['都没有', {}],
].forEach(([note, value]) => {
  record('play-auth', note, [value], () => probe.qishuiVideoModelPlayAuth(value));
});

[
  ['hires', 'hires_gear'],
  ['带分隔符', 'HIRES-GEAR'],
  ['lossless', 'lossless_gear'],
  ['standard', 'standard_gear'],
  ['认不出', 'unknown_gear'],
  ['空串', ''],
].forEach(([note, value]) => {
  record('quality-hint', note, [value], () => probe.qishuiVideoModelQualityHint(value));
});

// ---------- 落盘 ----------
const header = {
  shape: 'qishui-stream/1',
  generatedBy: 'scripts/record-qishui-stream.js',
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
  console.log(`qishui-stream fixture 一致（${cases.length} 条）`);
} else {
  console.log(`共 ${cases.length} 条用例；加 --write 落盘，--check 校验`);
}
