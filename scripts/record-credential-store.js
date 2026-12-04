#!/usr/bin/env node
/**
 * `server/server.js` 的 **cookie store + 凭据信封** 录制器。
 *
 * 两块：
 * - **cookie 文件路径与缓存语义**（`getCookieFile` 系列、`refreshConfiguredCookieStore`、
 *   `saveConfiguredCookieStore`）—— 从 `server.js` 切片，`readConfiguredCookieFile` /
 *   `writeConfiguredCookieFile` 由 preamble 给替身，把「读了什么 / 写了什么」记进结果，
 *   这样 `.file` 缓存失效的判定才是可观测的。
 * - **凭据信封**（`desktop/credential-crypto.js` 的 `isEncryptedEnvelope` / `encodeKeyBlob` /
 *   `decodeKeyBlob` / `defaultKeyPathFor`）—— 这个模块**可以安全 require**：顶层只定义变量
 *   与函数，不读文件也不碰 safeStorage（要等 `installSafeStorage` 注入）。
 *
 * `Date.now` 无关，`process.env` 用 `withEnv()` 临时改。
 *
 * 用法：`node scripts/record-credential-store.js --write` / `--check`。
 */
const path = require('path');
const fs = require('fs');

process.env.TZ = 'UTC';

const ROOT = path.join(__dirname, '..');
const { loadProbe } = require('./lib/extract-source-function');

const OUT = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures', 'credential-store-cases.jsonl');

const ENV_KEYS = ['COOKIE_FILE', 'QQ_COOKIE_FILE', 'KUGOU_COOKIE_FILE', 'QISHUI_COOKIE_FILE'];

const preamble = `
const path = require('path');
const DEFAULT_COOKIE_FILE = '/probe/.cookie';
const DEFAULT_QQ_COOKIE_FILE = '/probe/.qq-cookie';
const DEFAULT_KUGOU_COOKIE_FILE = '/probe/.kugou-cookie';
const DEFAULT_QISHUI_COOKIE_FILE = '/probe/.qishui-cookie';
let __probeReadValue = '';
let __probeWrites = [];
function readConfiguredCookieFile(file) { return file ? __probeReadValue : ''; }
function writeConfiguredCookieFile(file, value) { __probeWrites.push({ file, value }); }
Object.assign(module.exports, {
  __setReadValue: (value) => { __probeReadValue = value; },
  __takeWrites: () => { const out = __probeWrites; __probeWrites = []; return out; },
  __clearWrites: () => { __probeWrites = []; },
});
`;

const probe = loadProbe(
  path.join(ROOT, 'server', 'server.js'),
  [
    'getCookieFile',
    'getQQCookieFile',
    'getKugouCookieFile',
    'getQishuiCookieFile',
    'refreshConfiguredCookieStore',
    'saveConfiguredCookieStore',
  ],
  path.join(ROOT, 'ztest'),
  preamble,
);

// 凭据信封模块可以安全 require（顶层无 IO）。
const CREDENTIAL_SOURCE = path.join(ROOT, 'desktop', 'credential-crypto.js');
const CREDENTIAL_TEXT = fs.readFileSync(CREDENTIAL_SOURCE, 'utf8');
const credentialCrypto = require(CREDENTIAL_SOURCE);

/**
 * 从源码里抠单行 `const NAME = ...;`（行尾可能带注释）。
 *
 * `encodeKeyBlob` / `decodeKeyBlob` 没进 `module.exports`，只能切片；切出来的函数
 * 依赖模块级 `KEY_FILE_MAGIC`，**从源码抠而不是抄一份** —— 抄了以后源文件改了回放照样绿。
 */
function extractConst(name) {
  const start = CREDENTIAL_TEXT.indexOf(`const ${name} = `);
  if (start < 0) throw new Error(`找不到常量 ${name}`);
  const end = CREDENTIAL_TEXT.indexOf('\n', start);
  return CREDENTIAL_TEXT.slice(start, end).trim();
}

const keyProbe = loadProbe(
  CREDENTIAL_SOURCE,
  ['encodeKeyBlob', 'decodeKeyBlob'],
  path.join(ROOT, 'ztest'),
  extractConst('KEY_FILE_MAGIC'),
);

function withEnv(env, fn) {
  const saved = {};
  ENV_KEYS.forEach((key) => {
    saved[key] = process.env[key];
    delete process.env[key];
  });
  Object.entries(env || {}).forEach(([key, value]) => {
    process.env[key] = String(value);
  });
  try {
    return fn();
  } finally {
    ENV_KEYS.forEach((key) => {
      if (saved[key] === undefined) delete process.env[key];
      else process.env[key] = saved[key];
    });
  }
}

/** 把 Windows 反斜杠统一成 `/`，让回放不依赖录制机器的分隔符。 */
function posix(text) {
  return String(text || '').replace(/\\/g, '/');
}

const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

// ================================================================ cookie 文件路径
const fileGetters = [
  ['get-cookie-file', 'getCookieFile', 'COOKIE_FILE'],
  ['get-qq-cookie-file', 'getQQCookieFile', 'QQ_COOKIE_FILE'],
  ['get-kugou-cookie-file', 'getKugouCookieFile', 'KUGOU_COOKIE_FILE'],
  ['get-qishui-cookie-file', 'getQishuiCookieFile', 'QISHUI_COOKIE_FILE'],
];

fileGetters.forEach(([kind, name, envKey]) => {
  [
    ['无 env', {}],
    ['env 覆盖', { [envKey]: '/custom/cred.txt' }],
    ['env 是空串', { [envKey]: '' }],
    ['env 是相对路径', { [envKey]: 'rel/file.txt' }],
    ['env 含中文', { [envKey]: '/目录/文件.txt' }],
  ].forEach(([note, env]) => {
    record(kind, note, [env], () => withEnv(env, () => posix(probe[name]())));
  });
});

// ================================================================ 缓存刷新语义
const refreshScenarios = [
  ['首次（file 为空）', '', '/probe/.cookie', false, 'read-1'],
  ['file 未变不重读', '/probe/.cookie', '/probe/.cookie', false, 'read-2'],
  ['file 变了要重读', '/probe/.cookie', '/probe/.other', false, 'read-3'],
  ['force 必重读', '/probe/.cookie', '/probe/.cookie', true, 'read-4'],
  ['force + file 变了', '/probe/.cookie', '/probe/.other', true, 'read-5'],
  ['读回空串', '', '/probe/.cookie', false, ''],
];

refreshScenarios.forEach(([note, cachedFile, currentFile, force, readValue]) => {
  const cachedValue = 'cached-value';
  record('refresh-store', note, [cachedFile, cachedValue, currentFile, force, readValue], () => {
    probe.__setReadValue(readValue);
    const store = { file: cachedFile, value: cachedValue, getFile: () => currentFile };
    const returned = probe.refreshConfiguredCookieStore(store, force);
    const refreshed = store.file === currentFile && store.value === readValue;
    return { value: returned, file: posix(store.file), refreshed };
  });
});

const saveScenarios = [
  ['普通字符串', '', '/probe/.cookie', 'a=1; b=2'],
  ['写入空串', '', '/probe/.cookie', ''],
  ['写入 null', '', '/probe/.cookie', null],
  ['覆盖已有 file', '/probe/old', '/probe/.cookie', 'x=1'],
  ['数字被字符串化', '', '/probe/.cookie', 12345],
  ['对象被字符串化', '', '/probe/.cookie', { a: 1 }],
];

saveScenarios.forEach(([note, cachedFile, currentFile, value]) => {
  record('save-store', note, [cachedFile, currentFile, value], () => {
    probe.__clearWrites();
    const store = { file: cachedFile, value: 'cached-value', getFile: () => currentFile };
    const returned = probe.saveConfiguredCookieStore(store, value);
    const writes = probe.__takeWrites();
    return {
      value: returned,
      file: posix(store.file),
      writes: writes.map((item) => ({ file: posix(item.file), value: item.value })),
    };
  });
});

// ================================================================ 凭据信封
const envelopeInputs = [
  ['正常信封头', 'MR1' + 'A'.repeat(40)],
  ['恰好 24 字符', 'MR1' + 'A'.repeat(21)],
  ['23 字符太短', 'MR1' + 'A'.repeat(20)],
  ['前缀不符', 'MR2' + 'A'.repeat(40)],
  ['明文 cookie', 'MUSIC_U=abc; __csrf=def'],
  ['空串', ''],
  ['短串', 'MR1'],
  ['非字符串', 12345],
  ['null', null],
  ['对象', { a: 1 }],
  ['全空白', '   '],
  // 前缀出现但不在开头：`slice(0, 3)` 的语义区别（`startsWith` 与 `includes` 在这里分道）。
  ['前缀在中间', 'xx' + 'MR1' + 'A'.repeat(30)],
  ['前缀在末尾', 'A'.repeat(30) + 'MR1'],
  ['前缀在中间且刚好 24', 'x' + 'MR1' + 'A'.repeat(20)],
  // `text.length` 是 UTF-16 码元：两字节字符一个顶两个。
  ['中文恰好 24 码元', 'MR1' + '中'.repeat(21)],
];

envelopeInputs.forEach(([note, input]) => {
  record('is-envelope', note, [input], () => credentialCrypto.isEncryptedEnvelope(input));
});

const keyPathInputs = [
  ['绝对路径', '/a/b/.cookie'],
  ['相对带目录', 'dir/.cookie'],
  ['只有文件名', 'cookie.txt'],
  ['根目录下', '/.cookie'],
  ['空串', ''],
  ['null', null],
  ['尾部斜杠', '/a/b/'],
  ['中文路径', '/目录/子目录/.cookie'],
  ['带反斜杠', 'C:\\Users\\x\\.cookie'],
];

keyPathInputs.forEach(([note, input]) => {
  record('default-key-path', note, [input], () => posix(credentialCrypto.defaultKeyPathFor(input)));
});

const keyBlobInputs = [
  ['32 字节', Buffer.alloc(32, 7)],
  ['16 字节', Buffer.alloc(16, 3)],
  ['1 字节', Buffer.from([0])],
  ['空', Buffer.alloc(0)],
  ['高字节', Buffer.from([0xff, 0x00, 0x80, 0x7f])],
];

keyBlobInputs.forEach(([note, blob]) => {
  record('encode-key-blob', note, [blob.toString('hex')], () => keyProbe.encodeKeyBlob(blob));
});

const decodeBlobInputs = [
  ['正常', keyProbe.encodeKeyBlob(Buffer.alloc(32, 7))],
  ['带首尾空白', `  ${keyProbe.encodeKeyBlob(Buffer.alloc(4, 1))}  `],
  ['缺前缀', 'AAAA'],
  ['前缀后为空', 'MRK1:'],
  ['前缀后非法 base64', 'MRK1:!!!!'],
  ['空串', ''],
  ['null', null],
  ['非字符串', 42],
  // `typeof text !== 'string'` 的守卫：数组会被 `String()` 拼成合法信封，
  // 若不守就会被当字符串解出来（Rust 侧 `js_string` 正好也这么拼）。
  ['数组包着合法信封', ['MRK1:' + Buffer.alloc(4, 1).toString('base64')]],
  ['布尔', true],
  ['对象', { toString: null }],
];

decodeBlobInputs.forEach(([note, input]) => {
  record('decode-key-blob', note, [input], () => {
    const blob = keyProbe.decodeKeyBlob(input);
    return blob ? blob.toString('hex') : null;
  });
});

// 信封正文的切分与重拼（iv 12B / tag 16B / ct）：与 Rust 侧共用同一段逻辑，逐字节对齐。
const envelopeBodies = [
  ['标准 12+16+8', 12, 16, 8],
  ['恰好 iv+tag', 12, 16, 0],
  ['短 1 字节', 12, 16, -1],
  ['iv 少 1 字节', 11, 16, 4],
  ['全 32 字节', 12, 16, 4],
  // 短于 iv+tag 但仍在 base64 可解范围内：门槛写错会走到越界切片。
  ['总 27 字节', 12, 15, 0],
  ['总 20 字节', 12, 8, 0],
  ['总 8 字节', 4, 4, 0],
];

envelopeBodies.forEach(([note, ivLen, tagLen, ctLen]) => {
  const iv = Buffer.alloc(Math.max(ivLen, 0), 1);
  const tag = Buffer.alloc(Math.max(tagLen, 0), 2);
  const ct = Buffer.alloc(Math.max(ctLen, 0), 3);
  const envelope = 'MR1' + Buffer.concat([iv, tag, ct]).toString('base64');
  record('split-envelope', note, [envelope], () => {
    const blob = Buffer.from(envelope.slice(3), 'base64');
    if (blob.length < 12 + 16) return null;
    return {
      iv: blob.subarray(0, 12).toString('hex'),
      tag: blob.subarray(12, 28).toString('hex'),
      ct: blob.subarray(28).toString('hex'),
    };
  });
  record('join-envelope', note, [iv.toString('hex'), tag.toString('hex'), ct.toString('hex')], () => (
    'MR1' + Buffer.concat([iv, tag, ct]).toString('base64')
  ));
});

// ================================================================ 落盘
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
    console.error(`credential-store fixture 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
    process.exit(1);
  }
  for (let index = 0; index < lines.length; index += 1) {
    if (existing[index] !== lines[index]) {
      console.error(
        `credential-store fixture 第 ${index + 1} 条不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`,
      );
      process.exit(1);
    }
  }
  console.log(`credential-store fixture 一致（${lines.length} 条）`);
} else {
  fs.writeFileSync(OUT, `${lines.join('\n')}\n`, 'utf8');
  console.log(`credential-store fixture 已写入（${lines.length} 条）`);
}
