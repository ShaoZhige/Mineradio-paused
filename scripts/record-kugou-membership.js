#!/usr/bin/env node
/**
 * `server/kugou-api.js` 的**会员判定 / 权益折算 / 音质降级**层录制器。
 *
 * 这些函数一个都没导出，所以把源码原样写进 tmpdir 的临时文件、末尾追加一行
 * `module.exports.__probe = {…}` 再 require —— 录的仍是真实源码路径。
 *
 * 🔴 两个必须先钉住的东西：
 *   1. `Date.now()`：`kugouTimeState` / `kugouMembershipRights` 都直接读钟。
 *   2. `TZ=UTC`：`Date.parse('2026-01-02T03:04')` 在 V8 里按**本地时区**解释，
 *      不钉住的话同一条 fixture 在不同机器上算出不同的毫秒数。
 *
 * 用法：`node scripts/record-kugou-membership.js --write` / `--check`。
 */
const fs = require('fs');
const os = require('os');
const path = require('path');

process.env.TZ = 'UTC';

const OUT = path.join(
  __dirname,
  '..',
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'kugou-membership-cases.jsonl',
);

/** 固定时钟：2026-05-29T08:26:40Z。所有"未来/过去"都相对它。 */
const FIXED_NOW = 1780000000000;
const HOUR = 3600 * 1000;
const DAY = 24 * HOUR;

function loadProbe() {
  const source = fs.readFileSync(path.join(__dirname, '..', 'server', 'kugou-api.js'), 'utf8');
  const temp = path.join(os.tmpdir(), `mineradio-kugou-membership-${process.pid}.js`);
  fs.writeFileSync(
    temp,
    `${source}
module.exports.__probe = {
  kugouMembershipTime,
  kugouTimeState,
  kugouNumberFieldState,
  kugouMembershipRecordState,
  collectKugouVipObjects,
  normalizeKugouVipPayloadV2,
  kugouMembershipRights,
  kugouEffectiveQuality,
  normalizeQualityPreference,
  kugouQualityParam,
  kugouQualityFromParam,
  kugouPlaybackParamsRequireVip,
  kugouPlaybackCacheScope,
  kugouVipCacheKey,
  stabilizeKugouVipProbe,
  attachKugouPlaybackStatus,
  extractKugouAuth,
  resetVipHistory: () => kugouVerifiedVipHistory.clear(),
};
`,
    'utf8',
  );
  delete require.cache[temp];
  // 源码自己的 `module.exports = {…}` 只导了一部分，所以拿 `__probe` 而不是整体。
  return require(temp).__probe;
}

const probe = loadProbe();

// 必须在**任何用例求值之前**钉住：`record(...)` 是顶层立即执行的。
Date.now = () => FIXED_NOW;

const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

const at = offset => FIXED_NOW + offset;

// ---------------------------------------------------------------- 时间

record('membership-time', '毫秒时间戳原样返回', [at(DAY)], () => probe.kugouMembershipTime(at(DAY)));
record('membership-time', '秒时间戳原样返回', [1700000000], () => probe.kugouMembershipTime(1700000000));
record('membership-time', '带空格的日期串按本地时区解析（录制钉成 UTC）', ['2026-01-02 03:04'], () =>
  probe.kugouMembershipTime('2026-01-02 03:04'),
);
record('membership-time', '纯日期串', ['2026-01-02'], () => probe.kugouMembershipTime('2026-01-02'));
record('membership-time', '带秒的 ISO 串', ['2026-01-02T03:04:05'], () =>
  probe.kugouMembershipTime('2026-01-02T03:04:05'),
);
record('membership-time', '月份不补零不算日期串', ['2026-1-2'], () => probe.kugouMembershipTime('2026-1-2'));
record('membership-time', '只有小时没有分钟不算', ['2026-01-02T03'], () => probe.kugouMembershipTime('2026-01-02T03'));
record('membership-time', '数字 0 走日期分支后落空', [0], () => probe.kugouMembershipTime(0));
record('membership-time', '负数字不算', [-1], () => probe.kugouMembershipTime(-1));
record('membership-time', '空串', [''], () => probe.kugouMembershipTime(''));
record('membership-time', 'null', [null], () => probe.kugouMembershipTime(null));
record('membership-time', '随便一段文本', ['abc'], () => probe.kugouMembershipTime('abc'));
record('membership-time', '带首尾空白的日期串会先 trim', ['  2026-01-02 03:04  '], () =>
  probe.kugouMembershipTime('  2026-01-02 03:04  '),
);

// 下面这几组都用 helper 生成 `args`：参数与调用同源，避免手抄一份再对不上。
const timeCase = (note, objects, keys) =>
  record('time-state', note, [objects, keys], () => probe.kugouTimeState(objects, keys));

timeCase('毫秒到期时间在将来', [{ vip_end_time: at(DAY) }], ['vip_end_time']);
timeCase('毫秒到期时间已过去', [{ vip_end_time: at(-DAY) }], ['vip_end_time']);
timeCase('秒级到期时间在将来', [{ vip_expire: 1800000000 }], ['vip_expire']);
timeCase('秒级到期时间已过去', [{ vip_expire: 1600000000 }], ['vip_expire']);
timeCase(
  '多个字段取最晚的到期时间',
  [{ vip_expire: 1800000000, music_vip_end_time: at(2 * DAY) }],
  ['vip_expire', 'music_vip_end_time'],
);
timeCase('数字 0 被跳过，present 不置位', [{ vip_expire: 0 }], ['vip_expire']);
timeCase('空串被跳过', [{ vip_expire: '   ' }], ['vip_expire']);
timeCase('null 被跳过', [{ vip_expire: null }], ['vip_expire']);
timeCase('负数算无效但 present', [{ vip_expire: -5 }], ['vip_expire']);
timeCase('太小的数字算无效', [{ vip_expire: 12345 }], ['vip_expire']);
timeCase('字符串日期也能算', [{ vip_expire: '2027-01-02 03:04' }], ['vip_expire']);
timeCase('多个对象按顺序累积', [{ vip_expire: 0 }, { vip_expire: at(DAY) }], ['vip_expire']);
timeCase('布尔 false 被 Number 判成 0 而跳过', [{ vip_expire: false }], ['vip_expire']);
// 5e10 落在「秒」的上界以内（1e11）但远大于「不合理的小数字」：
// 缺了这条，把 1e11 改成 1e10 也不会被用例发现。
timeCase('五万亿以内按秒算', [{ vip_expire: 50000000000 }], ['vip_expire']);

const numberCase = (note, objects, keys) =>
  record('number-field', note, [objects, keys], () => probe.kugouNumberFieldState(objects, keys));

numberCase('正常数字', [{ role: 2 }], ['role']);
numberCase('字符串数字', [{ role: '2' }], ['role']);
numberCase('负值 present 但 invalid', [{ role: -1 }], ['role']);
numberCase('非数字 invalid 且 value 归零', [{ role: 'abc' }], ['role']);
numberCase('空串跳过', [{ role: '  ' }], ['role']);
numberCase('null 跳过', [{ role: null }], ['role']);
numberCase('第一个命中的键决定结果', [{ y_type: 7, role: 2 }], ['role', 'y_type']);
numberCase('对象里没有这些键', [{}], ['role']);
numberCase('数组也当对象处理', [[2]], ['0']);

const recordCase = (note, value, allowWebRole) =>
  record('record-state', note, [value, allowWebRole], () =>
    probe.kugouMembershipRecordState(value, { allowWebRole }),
  );

recordCase('web role=2 且无到期字段 → VIP', { role: 2 }, true);
recordCase('web role=6 → SVIP', { role: 6 }, true);
recordCase('web role=31 → 音乐包', { role: 31 }, true);
recordCase('web role=2 但会员到期时间已过 → 不算会员', { role: 2, vip_expire: 1600000000 }, true);
recordCase('web role=2 且会员到期时间在将来', { role: 2, vip_expire: at(DAY) }, true);
recordCase('不允许 web role 时 role 不构成信号', { role: 2 }, false);
recordCase('vip_type=1 无到期字段 → VIP', { vip_type: 1 }, false);
recordCase('svip_type=1 → SVIP', { svip_type: 1 }, false);
recordCase('isVip=true 无到期字段', { isVip: true }, false);
recordCase('isVip=true 但到期时间已过 → 不再算会员', { isVip: true, vip_expire: 1600000000 }, false);
recordCase('没有任何会员信号', { foo: 1 }, false);
recordCase('字符串值的 vip_type 也算', { vip_type: '1' }, false);

const collectCase = (note, value, expectedUserId) =>
  record('collect', note, [value, expectedUserId], () =>
    probe.collectKugouVipObjects(value, [], 0, expectedUserId, ''),
  );

collectCase('顶层对象先进结果', { vip_type: 1 }, '');
collectCase('嵌套对象都收', { data: { vip_type: 1 } }, '');
collectCase('数组元素逐个收，数组本身不收', [{ vip_type: 1 }, { svip_type: 1 }], '');
collectCase('键名是 4 位以上数字时当作用户 id 边界', { '123456': { vip_type: 1 } }, '123456');
collectCase('用户 id 对不上就整枝跳过', { '999999': { vip_type: 1 } }, '123456');
collectCase('对象自身的 userid 与期望不符时跳过', { userid: 999999, vip_type: 1 }, '123456');
collectCase('深度超过 6 层就停', { a: { b: { c: { d: { e: { f: { g: { vip_type: 1 } } } } } } } }, '');
collectCase('null 直接返回', null, '');
collectCase('字符串不进结果', 'x', '');

const normalizeCase = (note, payload, fallback) =>
  record('normalize', note, [payload, fallback], () =>
    probe.normalizeKugouVipPayloadV2(payload, fallback),
  );

normalizeCase('空 payload 无 fallback → unknown/none', null, null);
normalizeCase('payload 顶层就有会员字段', { vip_type: 1 }, null);
normalizeCase('payload.data 下的会员字段', { data: { vip_type: 1 } }, null);
normalizeCase('payload.result 优先于顶层', { result: { vip_type: 1 }, svip_type: 1 }, null);
normalizeCase(
  'web-roleinfo 来源走 role 分支',
  { __kugouMembershipOrigin: 'kugou-web-roleinfo', data: { role: 6 } },
  null,
);
normalizeCase(
  'web-roleinfo 但没有 webRole 记录时保留普通记录',
  { __kugouMembershipOrigin: 'kugou-web-roleinfo', data: { vip_type: 1 } },
  null,
);
normalizeCase('stale 标志让 membershipVerified 为 false', { __kugouMembershipStale: true, data: { vip_type: 1 } }, null);
normalizeCase('fallback 里带会员提示', null, { userid: '123', membershipKnown: true, isVip: true });
normalizeCase(
  '多条记录取最早的到期时间',
  { data: [{ vip_type: 1, vip_expire: at(2 * DAY) }, { vip_type: 1, vip_expire: at(DAY) }] },
  null,
);
normalizeCase(
  '只有音乐包',
  { __kugouMembershipOrigin: 'kugou-web-roleinfo', data: { role: 31 } },
  null,
);
normalizeCase('期望用户 id 过滤掉别人的记录', { data: { userid: 999999, vip_type: 1 } }, { userid: '123456' });

// ---------------------------------------------------------------- 权益

const rights = status => probe.kugouMembershipRights(status);
const entitledStatus = extra => ({
  isVip: true,
  membershipKnown: true,
  membershipVerified: true,
  playbackReady: true,
  expiresAt: at(DAY),
  vipSyncState: 'checked',
  membershipSource: 'kugou-vip-api',
  ...extra,
});

record('rights', '已验证 + 可播放 + 未到期 → 全开', [entitledStatus()], () => rights(entitledStatus()));
record('rights', 'SVIP 权益', [entitledStatus({ isSvip: true, vipLevel: 'svip' })], () =>
  rights(entitledStatus({ isSvip: true, vipLevel: 'svip' })),
);
record('rights', '已过期 → 全关', [entitledStatus({ expiresAt: at(-DAY) })], () =>
  rights(entitledStatus({ expiresAt: at(-DAY) })),
);
record('rights', '到期时间为 0 视为不限期 → 仍然全开', [entitledStatus({ expiresAt: 0 })], () =>
  rights(entitledStatus({ expiresAt: 0 })),
);
record('rights', 'stale 标志 → 全关', [entitledStatus({ membershipStale: true })], () =>
  rights(entitledStatus({ membershipStale: true })),
);
record('rights', 'membershipSource 以 -stale 结尾 → 全关', [
  entitledStatus({ membershipSource: 'kugou-vip-api-stale' }),
], () => rights(entitledStatus({ membershipSource: 'kugou-vip-api-stale' })));
record('rights', '不可播放（没有 token）→ 全关', [entitledStatus({ playbackReady: false })], () =>
  rights(entitledStatus({ playbackReady: false })),
);
record('rights', '只有音乐包', [
  { hasMusicPackage: true, musicPackageType: 31, membershipKnown: true, membershipVerified: true, playbackReady: true, musicPackageExpiresAt: at(DAY), vipSyncState: 'checked' },
], () =>
  rights({
    hasMusicPackage: true,
    musicPackageType: 31,
    membershipKnown: true,
    membershipVerified: true,
    playbackReady: true,
    musicPackageExpiresAt: at(DAY),
    vipSyncState: 'checked',
  }),
);
record('rights', '空状态', [null], () => rights(null));
record('rights', 'vipLevel 单独就能定级', [{ vipLevel: 'vip' }], () => rights({ vipLevel: 'vip' }));

record('effective-quality', 'SVIP 拿最高音质', [
  'jymaster',
  entitledStatus({ isSvip: true, vipLevel: 'svip' }),
], () => probe.kugouEffectiveQuality('jymaster', entitledStatus({ isSvip: true, vipLevel: 'svip' })));
record('effective-quality', 'VIP 的 jymaster 降到 lossless', ['jymaster', entitledStatus()], () =>
  probe.kugouEffectiveQuality('jymaster', entitledStatus()),
);
record('effective-quality', 'VIP 的 hires 降到 lossless', ['hires', entitledStatus()], () =>
  probe.kugouEffectiveQuality('hires', entitledStatus()),
);
record('effective-quality', 'VIP 的 exhigh 原样保留', ['exhigh', entitledStatus()], () =>
  probe.kugouEffectiveQuality('exhigh', entitledStatus()),
);
record('effective-quality', '只有音乐包 → standard（源码不看 canPlayMusicPackageTracks）', [
  'lossless',
  { hasMusicPackage: true, musicPackageType: 31, membershipKnown: true, membershipVerified: true, playbackReady: true, musicPackageExpiresAt: at(DAY), vipSyncState: 'checked' },
], () =>
  probe.kugouEffectiveQuality('lossless', {
    hasMusicPackage: true,
    musicPackageType: 31,
    membershipKnown: true,
    membershipVerified: true,
    playbackReady: true,
    musicPackageExpiresAt: at(DAY),
    vipSyncState: 'checked',
  }),
);
record('effective-quality', '未登录 → standard', ['jymaster', null], () =>
  probe.kugouEffectiveQuality('jymaster', null),
);
record('effective-quality', '非法音质名先归 standard', ['ultra', entitledStatus()], () =>
  probe.kugouEffectiveQuality('ultra', entitledStatus()),
);

record('quality', '白名单命中', ['HiRes'], () => probe.normalizeQualityPreference('HiRes'));
record('quality', '白名单不中归 standard', ['ultra'], () => probe.normalizeQualityPreference('ultra'));
record('quality', '空值归 standard', [null], () => probe.normalizeQualityPreference(null));
record('quality-param', 'jymaster → viper_tape', ['jymaster'], () => probe.kugouQualityParam('jymaster'));
record('quality-param', 'exhigh → 320（数字）', ['exhigh'], () => probe.kugouQualityParam('exhigh'));
record('quality-param', 'standard → 128（数字）', ['standard'], () => probe.kugouQualityParam('standard'));
record('quality-from-param', 'viper_tape', ['viper_tape', 'standard'], () =>
  probe.kugouQualityFromParam('viper_tape', 'standard'),
);
record('quality-from-param', '数值 320 以上算 exhigh', [999, 'standard'], () =>
  probe.kugouQualityFromParam(999, 'standard'),
);
record('quality-from-param', '数值 192 以上算 exhigh', [256, 'standard'], () =>
  probe.kugouQualityFromParam(256, 'standard'),
);
record('quality-from-param', '不认识的值退回 fallback', ['weird', 'lossless'], () =>
  probe.kugouQualityFromParam('weird', 'lossless'),
);
record('quality-from-param', 'null 退回 fallback', [null, 'hires'], () =>
  probe.kugouQualityFromParam(null, 'hires'),
);

record('require-vip', 'fee > 0', [{ fee: 1 }], () => probe.kugouPlaybackParamsRequireVip({ fee: 1 }));
record('require-vip', 'privilege >= 9', [{ privilege: 9 }], () =>
  probe.kugouPlaybackParamsRequireVip({ privilege: 9 }),
);
record('require-vip', 'vipRequired=yes', [{ vipRequired: 'yes' }], () =>
  probe.kugouPlaybackParamsRequireVip({ vipRequired: 'yes' }),
);
record('require-vip', '全都没有', [{ hash: 'x' }], () =>
  probe.kugouPlaybackParamsRequireVip({ hash: 'x' }),
);
record('require-vip', 'fee=0 不算', [{ fee: '0' }], () => probe.kugouPlaybackParamsRequireVip({ fee: '0' }));
record('require-vip', 'privilege=8 不算', [{ privilege: 8 }], () =>
  probe.kugouPlaybackParamsRequireVip({ privilege: 8 }),
);

// ---------------------------------------------------------------- 缓存键

const authOf = cookie => probe.extractKugouAuth(cookie);

record('cache-scope', '游客身份', ['', null], () =>
  probe.kugouPlaybackCacheScope(authOf(''), null),
);
record('cache-scope', '完整身份 + SVIP', ['userid=123; token=tok; kg_mid=mid', entitledStatus({ isSvip: true, vipLevel: 'svip' })], () =>
  probe.kugouPlaybackCacheScope(
    authOf('userid=123; token=tok; kg_mid=mid'),
    entitledStatus({ isSvip: true, vipLevel: 'svip' }),
  ),
);
record('cache-scope', '同一身份不同权益 → 不同 key', ['userid=123; token=tok; kg_mid=mid', entitledStatus()], () =>
  probe.kugouPlaybackCacheScope(authOf('userid=123; token=tok; kg_mid=mid'), entitledStatus()),
);
record('vip-cache-key', '游客', ['', null], () => probe.kugouVipCacheKey(authOf('')));
record('vip-cache-key', '完整身份', ['userid=123; token=tok; kg_mid=mid; kg_dfid=dfid'], () =>
  probe.kugouVipCacheKey(authOf('userid=123; token=tok; kg_mid=mid; kg_dfid=dfid')),
);

// ---------------------------------------------------------------- 抗抖历史

// 历史表没有导出快照，用行为表达：连续两次调用。
cases.push({
  kind: 'stabilize',
  note: '已验证会员入历史后，未知响应拿回带 stale 的副本',
  args: [
    { key: 'k1', payload: { data: { vip_type: 1, vip_expire: at(2 * HOUR) } }, auth: { userid: '123' }, now: FIXED_NOW },
    { key: 'k1', payload: { __kugouMembershipUnknown: true }, auth: { userid: '123' }, now: FIXED_NOW + HOUR },
  ],
  expected: (() => {
    probe.resetVipHistory();
    return [
      probe.stabilizeKugouVipProbe('k1', { data: { vip_type: 1, vip_expire: at(2 * HOUR) } }, { userid: '123' }, FIXED_NOW),
      probe.stabilizeKugouVipProbe('k1', { __kugouMembershipUnknown: true }, { userid: '123' }, FIXED_NOW + HOUR),
    ];
  })(),
});

cases.push({
  kind: 'stabilize',
  note: '未知响应超出宽限期后原样返回，并清掉历史',
  args: [
    { key: 'k2', payload: { data: { vip_type: 1, vip_expire: at(2 * HOUR) } }, auth: { userid: '123' }, now: FIXED_NOW },
    { key: 'k2', payload: { __kugouMembershipUnknown: true }, auth: { userid: '123' }, now: FIXED_NOW + 3 * HOUR },
  ],
  expected: (() => {
    probe.resetVipHistory();
    return [
      probe.stabilizeKugouVipProbe('k2', { data: { vip_type: 1, vip_expire: at(2 * HOUR) } }, { userid: '123' }, FIXED_NOW),
      probe.stabilizeKugouVipProbe('k2', { __kugouMembershipUnknown: true }, { userid: '123' }, FIXED_NOW + 3 * HOUR),
    ];
  })(),
});

cases.push({
  kind: 'stabilize',
  note: '已验证但不是会员 → 不写历史',
  args: [
    { key: 'k3', payload: { data: { foo: 1 } }, auth: { userid: '123' }, now: FIXED_NOW },
    { key: 'k3', payload: { __kugouMembershipUnknown: true }, auth: { userid: '123' }, now: FIXED_NOW + HOUR },
  ],
  expected: (() => {
    probe.resetVipHistory();
    return [
      probe.stabilizeKugouVipProbe('k3', { data: { foo: 1 } }, { userid: '123' }, FIXED_NOW),
      probe.stabilizeKugouVipProbe('k3', { __kugouMembershipUnknown: true }, { userid: '123' }, FIXED_NOW + HOUR),
    ];
  })(),
});

// ---------------------------------------------------------------- 附加播放状态

const attachCase = (note, payload, cookie, membership) => ({
  kind: 'attach',
  note,
  args: { payload, cookie, membership: membership || null },
  expected: probe.attachKugouPlaybackStatus(payload, cookie, null, membership || null),
});

cases.push(attachCase('游客 + 空 payload', {}, ''));
cases.push(
  attachCase('已登录 + 会员', { url: 'http://x/y.mp3' }, 'userid=123; token=tok', {
    data: { vip_type: 1, vip_expire: at(DAY) },
  }),
);
cases.push(attachCase('已有字段被覆盖', { isVip: false, vipLabel: 'old' }, 'userid=123; token=tok'));

// ---------------------------------------------------------------- 落盘

function main() {
  const write = process.argv.includes('--write');
  const lines = [
    JSON.stringify({
      shape: 'kugou-membership/1',
      note: '由 scripts/record-kugou-membership.js 生成；不要手改',
      fixedNow: FIXED_NOW,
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
      process.stdout.write(`kugou-membership fixture 一致（${cases.length} 条）\n`);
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
