#!/usr/bin/env node
/**
 * `server/server.js` 的**请求基座**录制器：入参解析、`normalizeApi*`、播放限制对象、
 * 音质偏好、`clampNumber`、JSONP 剥壳。
 *
 * `readRequestBody` 是真流式函数，所以这里用 `PassThrough` 造一个假 IncomingMessage：
 * `end(buffer)` 会触发 `data` + `end`，正是它等待的两个事件。别用假对象手写事件，
 * 那样测的就是假对象而不是源码。
 *
 * 用法：`node scripts/record-server-common.js --write` / `--check`。
 */
const fs = require('fs');
const path = require('path');
const { PassThrough } = require('stream');

process.env.TZ = 'UTC';

const ROOT = path.join(__dirname, '..');
const OUT = path.join(
  ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'server-common-cases.jsonl',
);

/**
 * 🔴 **不能 require `server.js`**：它顶层第 419 行就执行 `refreshConfiguredCookieStores(true)`，
 * 会去读仓库根的 `.cookie` / `.qq-cookie` / `.kugou-cookie` / `.qishui-cookie`，而读凭据在
 * Windows 上会走 `safeStorage` 解密 —— 开发版解不开时会**静默重建主密钥并覆盖**，
 * 同目录所有已登录凭据当场作废（2026-11-19 真踩过）。
 *
 * 所以这里按函数名从源码里**切片**，只把需要的函数体拼成一个独立模块。这些函数都自包含
 * （彼此只依赖 `normalizeQualityPreference`），切片不影响语义。
 */
function extractFunction(source, name) {
  const start = source.indexOf(`function ${name}(`);
  if (start < 0) throw new Error(`找不到函数 ${name}`);
  let index = source.indexOf('{', start);
  let depth = 0;
  let quote = null;
  for (; index < source.length; index += 1) {
    const ch = source[index];
    if (quote) {
      if (ch === '\\') {
        index += 1;
        continue;
      }
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === '`') {
      quote = ch;
      continue;
    }
    if (ch === '/' && source[index + 1] === '/') {
      index = source.indexOf('\n', index);
      continue;
    }
    if (ch === '{') depth += 1;
    else if (ch === '}') {
      depth -= 1;
      if (depth === 0) return source.slice(start, index + 1);
    }
  }
  throw new Error(`函数 ${name} 的花括号没配平`);
}

const NAMES = [
  'readRequestBody',
  'normalizeApiCode',
  'normalizeApiMessage',
  'playbackRestriction',
  'normalizeQualityPreference',
  'qualityCandidatesFrom',
  'hasNeteaseSvip',
  'clampNumber',
  'parseJSONText',
];

function loadProbe() {
  const source = fs.readFileSync(path.join(ROOT, 'server', 'server.js'), 'utf8');
  const temp = path.join(ROOT, 'ztest', `.probe-server-common-${process.pid}.js`);
  const pieces = NAMES.map((name) => extractFunction(source, name));
  fs.writeFileSync(
    temp,
    `${pieces.join('\n\n')}\n\nmodule.exports = { ${NAMES.join(', ')} };\n`,
    'utf8',
  );
  try {
    delete require.cache[temp];
    return require(temp);
  } finally {
    try {
      fs.unlinkSync(temp);
    } catch (error) {
      /* 删不掉也不该让录制失败 */
    }
  }
}

const probe = loadProbe();
const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

function readBody(raw) {
  const req = new PassThrough();
  const promise = probe.readRequestBody(req);
  req.end(Buffer.from(raw, 'utf8'));
  return promise;
}

const bodies = [
  ['空 body', ''],
  ['JSON 对象', '{"a":1,"b":"x"}'],
  ['JSON 裸 null', 'null'],
  ['JSON 数字', '123'],
  ['JSON 字符串', '"abc"'],
  ['JSON 数组', '[1,2]'],
  ['表单两键', 'a=1&b=2'],
  ['表单加号与百分号', 'a=1&b=x+y&c=%E4%B8%AD&d'],
  ['表单重复键', 'k=1&k=2'],
  ['表单带分号', 'a=1;b=2'],
  ['非法 JSON 退表单', '{"a":1'],
];
for (const [note, raw] of bodies) {
  cases.push({
    kind: 'request-body',
    note,
    args: [raw],
    expected: null,
  });
}

// readRequestBody 是异步的，单独跑完后填 expected。
(async () => {
  for (const item of cases.filter((entry) => entry.kind === 'request-body')) {
    // eslint-disable-next-line no-await-in-loop
    item.expected = await readBody(item.args[0]);
  }

  // ---------- normalizeApiCode ----------
  [
    ['直接 code', { code: 200 }],
    ['body 包一层', { body: { code: 200 } }],
    ['双层 body', { body: { body: { code: 200 } } }],
    ['code 为 0 时往下找', { body: { code: 0, body: { code: 200 } } }],
    ['字符串 "0" 是真值', { body: { code: '0', body: { code: 200 } } }],
    ['只给 status', { status: 403 }],
    ['空对象', {}],
    ['null', null],
    ['code 为字符串数字', { code: '301' }],
  ].forEach(([note, payload]) => {
    record('api-code', note, [payload], () => probe.normalizeApiCode(payload));
  });

  // ---------- normalizeApiMessage ----------
  [
    ['直接 message', { message: 'boom' }],
    ['msg 兜底', { msg: '提示' }],
    ['error 对象原样返回', { error: { code: 1 } }],
    ['body 内层 message', { body: { message: '内层' } }],
    ['body 双层', { body: { body: { msg: '双' } } }],
    ['都没有', {}],
    ['空串不算', { message: '' , msg: '后面的' }],
  ].forEach(([note, payload]) => {
    record('api-message', note, [payload], () => probe.normalizeApiMessage(payload));
  });

  // ---------- playbackRestriction ----------
  [
    ['最小', 'netease', 'login_required', '请先登录', 'login', null],
    ['带 extra', 'netease', 'url_unavailable', '音源不可用', 'retry', { code: 'E1', fee: 1 }],
    ['action 空', 'qq', 'x', 'm', '', {}],
    ['extra 是字符串', 'qq', 'x', 'm', 'a', 'ab'],
    ['extra 是数组', 'qq', 'x', 'm', 'a', [7, 8]],
  ].forEach(([note, ...args]) => {
    record('playback-restriction', note, args, () => probe.playbackRestriction(...args));
  });

  // ---------- 音质偏好 ----------
  [
    ['svip 系', 'jymaster'], ['master', 'master'], ['studio', 'studio'], ['SVIP', 'svip'],
    ['hires', 'hires'], ['hi-res', 'hi-res'], ['空间音频', 'spatial'],
    ['无损', 'flac'], ['sq', 'sq'],
    ['320', '320'], ['320k', '320k'], ['hq', 'hq'],
    ['128', '128'], ['std', 'std'], ['normal', 'normal'],
    ['带空格大写', '  FLAC  '],
    ['未知词', 'lossless-plus'],
    ['空串', ''],
    ['数字', 320],
    ['null', null],
  ].forEach(([note, value]) => {
    record('quality-preference', note, [value], () => probe.normalizeQualityPreference(value));
  });

  // ---------- 候选裁剪 ----------
  const candidates = [
    { level: 'jymaster', url: 'a' },
    { level: 'hires', url: 'b' },
    { level: 'lossless', url: 'c' },
    { level: 'exhigh', url: 'd' },
    { level: 'standard', url: 'e' },
  ];
  [
    ['从 hires 开始', 'hires'],
    ['从 lossless 开始', 'lossless'],
    ['从 standard 开始', 'standard'],
    ['档位不存在', 'unknown'],
    ['用别名 flac', 'flac'],
  ].forEach(([note, target]) => {
    record('quality-candidates', note, [target, candidates], () =>
      probe.qualityCandidatesFrom(target, candidates));
  });

  // ---------- SVIP ----------
  [
    ['isSvip', { loggedIn: true, isSvip: true }],
    ['vipLevel=svip', { loggedIn: true, vipLevel: 'svip' }],
    ['未登录但有标记', { loggedIn: false, isSvip: true }],
    ['普通 vip', { loggedIn: true, vipLevel: 'vip' }],
    ['空对象', {}],
  ].forEach(([note, info]) => {
    record('has-svip', note, [info], () => probe.hasNeteaseSvip(info));
  });

  // ---------- clampNumber ----------
  [
    ['普通数字', 12, 1, 50, 20],
    ['字符串数字', '12', 1, 50, 20],
    ['空串走 fallback', '', 1, 50, 20],
    ['null 走 fallback', null, 1, 50, 20],
    ['NaN 走 fallback', 'abc', 1, 50, 20],
    ['超过上限', 999, 1, 50, 20],
    ['低于下限', 0, 1, 50, 20],
    ['min>max 时给 min', 5, 10, 3, 20],
    ['布尔 true', true, 1, 50, 20],
  ].forEach(([note, ...args]) => {
    record('clamp-number', note, args, () => probe.clampNumber(...args));
  });

  // ---------- JSONP ----------
  [
    ['callback 壳', 'callback({"a":1})'],
    ['带分号与空格', ' callback({"a":1}); '],
    ['裸 JSON', '{"a":1}'],
    ['数组', 'callback([1,2])'],
    ['嵌套右括号', 'callback({"a":{"b":1}})'],
    ['非法', 'oops'],
  ].forEach(([note, text]) => {
    record('parse-json-text', note, [text], () => {
      try {
        return { ok: true, value: probe.parseJSONText(text) };
      } catch (error) {
        return { ok: false };
      }
    });
  });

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
      console.error(`server-common fixture 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
      process.exit(1);
    }
    for (let index = 0; index < lines.length; index += 1) {
      if (existing[index] !== lines[index]) {
        console.error(`server-common fixture 第 ${index + 1} 条不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`);
        process.exit(1);
      }
    }
    console.log(`server-common fixture 一致（${lines.length} 条）`);
  } else {
    fs.writeFileSync(OUT, `${lines.join('\n')}\n`, 'utf8');
    console.log(`server-common fixture 已写入（${lines.length} 条）`);
  }
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
