// 录制 NeteaseCloudMusicApi/util/crypto.js 的行为，产出 crates/mineradio-core/tests/fixtures/netease-crypto-cases.jsonl
//
// 用法：
//   node scripts/record-netease-crypto.js --write   # 生成 fixture
//   node scripts/record-netease-crypto.js --check    # 与现有 fixture 逐条比对（CI 用）
//
// 这一层是纯算法，但有三处随机/易错点必须钉住：
//   1. weapi 的 secretKey 由 Math.random 生成 —— 录制时把随机源换成固定序列，
//      Rust 侧再用同一组 [0,1) 小数复算，才能逐字节比对。
//   2. CryptoJS 的 PKCS#7 反填充**不校验**，最后一字节决定砍多少。
//   3. encSecKey 是裸 RSA（无填充）+ 左侧补零到 128 字节，不是 PKCS#1 v1.5。
'use strict';

const fs = require('fs');
const path = require('path');
const CryptoJS = require('crypto-js');

const ROOT = path.resolve(__dirname, '..');
const FIXTURE = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures', 'netease-crypto-cases.jsonl');

// ---------- 固定随机源 ----------
// weapi 里是 `Math.round(Math.random() * 61)`，所以只要固定这 16 次返回值即可。
const RANDOM_SETS = {
  zeros: new Array(16).fill(0),
  spread: [
    0, 0.0164, 0.0492, 0.082, 0.1148, 0.1475, 0.1803, 0.2131, 0.2459, 0.2787, 0.3115, 0.3443,
    0.377, 0.4098, 0.4426, 0.4754,
  ],
  edges: [0, 0.5, 0.999, 0.5, 0, 0.999, 0.5, 0, 0.999, 0.5, 0, 0.999, 0.5, 0, 0.999, 0.5],
};

let randomQueue = null;
const realRandom = Math.random;
Math.random = function patchedRandom() {
  if (randomQueue && randomQueue.length) return randomQueue.shift();
  return realRandom.call(Math);
};

function withRandoms(values, fn) {
  randomQueue = values.slice();
  try {
    return fn();
  } finally {
    randomQueue = null;
  }
}

const crypto = require(path.join(ROOT, 'node_modules', 'NeteaseCloudMusicApi', 'util', 'crypto.js'));

// ---------- 采集 ----------
const cases = [];

// SDK 的 `eapiResDecrypt` 在 catch 里 console.log，会淹掉 `--check` 的日志。
// 用例执行期间静音，只保留脚本自己的输出。
const realLog = console.log;
let muted = false;
console.log = (...args) => {
  if (!muted) realLog(...args);
};

function record(kind, note, args, run) {
  let result;
  muted = true;
  try {
    result = { ok: true, value: run() };
  } catch (error) {
    result = { ok: false, error: String((error && error.message) || error) };
  } finally {
    muted = false;
  }
  cases.push({ kind, note, args, result });
}

// ---------- AES 加解密 ----------
const KEYS = {
  k16: '0CoJUm6Qyw8W8jud',
  k24: '0123456789abcdefghijklmn',
  k32: '0123456789abcdefghijklmnopqrstuv',
};
const IV = '0102030405060708';
const TEXTS = {
  empty: '',
  one: 'a',
  fifteen: '123456789012345',
  sixteen: '1234567890123456',
  seventeen: '12345678901234567',
  chinese: '你好，世界',
  emoji: '🎵🎶',
  mixed: '{"ids":"[1,2]","level":"exhigh","note":"中文"}',
};

for (const [keyName, key] of Object.entries(KEYS)) {
  for (const mode of ['cbc', 'ecb']) {
    for (const format of ['base64', 'hex']) {
      for (const [textName, text] of Object.entries(TEXTS)) {
        const note = `${keyName}/${mode}/${format}/${textName}`;
        record('aes-encrypt', note, { text, mode, key, iv: IV, format }, () =>
          crypto.aesEncrypt(text, mode, key, IV, format),
        );
      }
    }
  }
}

// iv 长度不对时 CBC 的行为（CryptoJS 会退化成空 IV 或直接错，这里只记录 cbc 的两种）
record('aes-encrypt', 'cbc/无 iv', { text: 'hello', mode: 'cbc', key: KEYS.k16, iv: '', format: 'base64' }, () =>
  crypto.aesEncrypt('hello', 'cbc', KEYS.k16, '', 'base64'),
);

// 解密：把上面的密文解回去，覆盖 base64 与 hex 两条路。
for (const format of ['base64', 'hex']) {
  for (const [textName, text] of Object.entries(TEXTS)) {
    if (textName === 'empty') continue;
    const cipher = crypto.aesEncrypt(text, 'ecb', KEYS.k16, '', format);
    record('aes-decrypt', `${format}/${textName}`, { ciphertext: cipher, key: KEYS.k16, format }, () => {
      const words = crypto.aesDecrypt(cipher, KEYS.k16, '', format);
      return words.toString(CryptoJS.enc.Utf8);
    });
  }
}

// 非法 UTF-8：把裸字节 0xFF 0xFF 加密再解，JS 的 `Utf8.stringify` 会抛
// Malformed UTF-8 data。注意不能用 '\u00ff'—— 那是合法的多字节 UTF-8。
{
  const raw = CryptoJS.lib.WordArray.create([0xff000000, 0x00000000], 2);
  const cipher = CryptoJS.AES.encrypt(raw, CryptoJS.enc.Utf8.parse(KEYS.k16), {
    mode: CryptoJS.mode.ECB,
  })
    .ciphertext.toString()
    .toUpperCase();
  record('aes-decrypt', 'hex/非法 utf8', { ciphertext: cipher, key: KEYS.k16, format: 'hex' }, () => {
    const words = crypto.aesDecrypt(cipher, KEYS.k16, '', 'hex');
    return words.toString(CryptoJS.enc.Utf8);
  });
}

// 密文长度不是块整数倍（hex 编码的 15 字节）。
record(
  'aes-decrypt',
  'hex/长度非块整数',
  { ciphertext: '00112233445566778899aabbccddee', key: KEYS.k16, format: 'hex' },
  () => crypto.aesDecrypt('00112233445566778899aabbccddee', KEYS.k16, '', 'hex').toString(CryptoJS.enc.Utf8),
);

// ---------- weapi ----------
const WEAPI_OBJECTS = {
  简单对象: { s: '周杰伦', type: 1, limit: 30, offset: 0, total: true },
  嵌套: { ids: [1, 2, 3], meta: { nested: { deep: null } }, flag: false },
  空对象: {},
  数组: [1, 'a', null, true],
  空数组: [],
  字符串: 'plain string',
  数字: 42,
  null值: null,
  中文与符号: { note: '带 "引号" 和 \n 换行', '键 名': '值&=' },
};

// 与 crypto.js 内联的生成逻辑逐句一致：16 次 Math.round(random()*61)。
const ALPHABET = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789';
function secretKeyFrom(randoms) {
  let key = '';
  for (let index = 0; index < 16; index += 1) {
    key += ALPHABET.charAt(Math.round(randoms[index % randoms.length] * 61));
  }
  return key;
}

for (const [setName, randoms] of Object.entries(RANDOM_SETS)) {
  for (const [objectName, object] of Object.entries(WEAPI_OBJECTS)) {
    const secretKey = secretKeyFrom(randoms);
    record('weapi', `${setName}/${objectName}`, { object, secretKey, randoms }, () =>
      withRandoms(randoms, () => crypto.weapi(object)),
    );
  }
}

// ---------- weapi：encSecKey 的左侧补零 ----------
// `m^e mod n` 的结果首位是 0 的概率约 1/256，正常随机会话几乎碰不到那行补零代码。
// 这里搜一个能让密文首位为 0 的 secretKey，把补零分支钉住。
{
  const forge = require('node-forge');
  const source = fs.readFileSync(
    path.join(ROOT, 'node_modules', 'NeteaseCloudMusicApi', 'util', 'crypto.js'),
    'utf8',
  );
  const pem = source.match(/-----BEGIN PUBLIC KEY-----[\s\S]*?-----END PUBLIC KEY-----/)[0];
  const publicKey = forge.pki.publicKeyFromPem(pem);
  const rawEncrypt = (key) =>
    forge.util.bytesToHex(publicKey.encrypt(key.split('').reverse().join(''), 'NONE'));

  // 搜索过程必须**确定**：用真随机的话每次跑出来的样本都不一样，`--check` 会假红。
  // xorshift32 足够，这里只用来枚举候选 secretKey。
  let seed = 0x1234_5678;
  const nextSeed = () => {
    seed ^= (seed << 13) >>> 0;
    seed >>>= 0;
    seed ^= seed >>> 17;
    seed ^= (seed << 5) >>> 0;
    seed >>>= 0;
    return seed / 0x1_0000_0000;
  };

  let found = null;
  for (let attempt = 0; attempt < 50_000; attempt += 1) {
    let key = '';
    for (let index = 0; index < 16; index += 1) {
      key += ALPHABET.charAt(Math.floor(nextSeed() * ALPHABET.length));
    }
    const hex = rawEncrypt(key);
    if (hex.startsWith('00')) {
      found = { key, hex };
      break;
    }
  }
  if (!found) throw new Error('没搜到首字节为 00 的密文，补零分支没被覆盖');

  // 反解随机序列：让 `Math.round(r * 61)` 命中目标字符的下标。
  // 61（字符 '9'）需要 0.999：0.999 * 61 = 60.939 → 61。
  const randoms = found.key.split('').map((ch) => {
    const index = ALPHABET.indexOf(ch);
    return index === 61 ? 0.999 : (index + 0.25) / 61;
  });
  const object = { note: '补零分支' };
  const viaWeapi = withRandoms(randoms, () => crypto.weapi(object));
  if (viaWeapi.encSecKey !== found.hex) {
    throw new Error('随机序列反解失败：weapi 的密文与裸 RSA 不一致');
  }
  record('weapi', 'zero-prefix/encSecKey 补零', { object, secretKey: found.key, randoms }, () =>
    withRandoms(randoms, () => crypto.weapi(object)),
  );
}

// ---------- linuxapi ----------
for (const [objectName, object] of Object.entries(WEAPI_OBJECTS)) {
  record('linuxapi', objectName, { object }, () => crypto.linuxapi(object));
}

// ---------- eapi ----------
const EAPI_CASES = {
  曲目URL: ['/api/song/enhance/player/url/v1', { ids: '[1,2]', level: 'exhigh', encodeType: 'flac' }],
  搜索: ['/api/cloudsearch/pc', { s: '周杰伦', type: 1, limit: 30, offset: 0, total: true }],
  空对象: ['/api/test', {}],
  数组: ['/api/test', [1, 2, 3]],
  null值: ['/api/test', null],
  字符串: ['/api/test', 'raw string'],
  数字: ['/api/test', 123],
  布尔: ['/api/test', false],
  中文url: ['/api/路径/测试', { note: '中文' }],
};

for (const [note, [url, object]] of Object.entries(EAPI_CASES)) {
  record('eapi', note, { url, object }, () => crypto.eapi(url, object));
}

// ---------- eapiResDecrypt ----------
{
  const payload = { code: 200, data: [{ id: 1, name: '歌名' }] };
  const cipher = crypto.aesEncrypt(JSON.stringify(payload), 'ecb', 'e82ckenh8dichen8', '', 'hex');
  record('eapi-res-decrypt', '成功', { ciphertext: cipher }, () => crypto.eapiResDecrypt(cipher));
  record('eapi-res-decrypt', '明文不是 JSON', { ciphertext: crypto.aesEncrypt('not json', 'ecb', 'e82ckenh8dichen8', '', 'hex') }, () =>
    crypto.eapiResDecrypt(crypto.aesEncrypt('not json', 'ecb', 'e82ckenh8dichen8', '', 'hex')),
  );
  record('eapi-res-decrypt', '不是 hex', { ciphertext: 'zzzz' }, () => crypto.eapiResDecrypt('zzzz'));
  record('eapi-res-decrypt', '空串', { ciphertext: '' }, () => crypto.eapiResDecrypt(''));
}

// ---------- eapiReqDecrypt ----------
for (const [note, [url, object]] of Object.entries(EAPI_CASES)) {
  if (typeof object !== 'object' || object === null) continue;
  const cipher = crypto.eapi(url, object).params;
  record('eapi-req-decrypt', note, { ciphertext: cipher }, () => crypto.eapiReqDecrypt(cipher));
}
{
  // 结构里少了分隔串：JS 的正则匹配失败，返回 null。
  const cipher = crypto.aesEncrypt('no-separator-here', 'ecb', 'e82ckenh8dichen8', '', 'hex');
  record('eapi-req-decrypt', '缺分隔串', { ciphertext: cipher }, () => crypto.eapiReqDecrypt(cipher));
}

// ---------- 输出 ----------
const lines = cases.map((entry) => JSON.stringify(entry));
const text = lines.join('\n') + '\n';

if (process.argv.includes('--write')) {
  fs.writeFileSync(FIXTURE, text, 'utf8');
  console.log(`已写入 ${cases.length} 条 → ${path.relative(ROOT, FIXTURE)}`);
} else if (process.argv.includes('--check')) {
  const existing = fs.existsSync(FIXTURE) ? fs.readFileSync(FIXTURE, 'utf8') : '';
  if (existing === text) {
    console.log(`网易云加密 fixture 一致（${cases.length} 条）`);
  } else {
    const oldLines = existing.split('\n').filter(Boolean);
    let index = 0;
    while (index < Math.max(oldLines.length, lines.length)) {
      if (oldLines[index] !== lines[index]) {
        console.error(`第 ${index + 1} 条不一致：`);
        console.error('  旧:', oldLines[index] || '(缺失)');
        console.error('  新:', lines[index] || '(缺失)');
        break;
      }
      index += 1;
    }
    process.exit(1);
  }
} else {
  console.log(`（未指定 --write / --check，共 ${cases.length} 条）`);
  console.log(lines.slice(0, 3).join('\n'));
}
