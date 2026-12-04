#!/usr/bin/env node
/**
 * `/api/audio` 与 `/api/cover` 的转发语义录制器。
 *
 * 四块，全部切片（不 require `server.js` —— 顶层的 `refreshConfiguredCookieStores(true)`
 * 会读 cookie，Windows 上走 `safeStorage`，开发版解不开会静默重建主密钥覆盖真凭据）：
 *
 * - `audioProxyHeadersFor`：Referer 按域名白名单猜，酷狗那档覆盖前两档
 * - `audioContentTypeForUrl`：先看 URL 后缀再看上游
 * - `sendAudioBuffer`：Range 的切分与三种状态码（`res` 用替身，把 writeHead/end 记下来）
 * - `kugouAudioReferer`：从 `kugou-api.js` 切（`server.js` 是 import 进来的）
 *
 * `/api/cover` 的 URL 校验是**内联正则**不是函数，所以把正则字面量从源码里抠出来
 * 重新构造 —— 抄一份正则就失去意义了（改源码回放照样绿）。
 *
 * 用法：`node scripts/record-audio-proxy.js --write` / `--check`。
 */
const path = require('path');
const fs = require('fs');

process.env.TZ = 'UTC';

const ROOT = path.join(__dirname, '..');
const { loadProbe, extractSourceFunction } = require('./lib/extract-source-function');

const SERVER = path.join(ROOT, 'server', 'server.js');
const KUGOU = path.join(ROOT, 'server', 'kugou-api.js');
const OUT = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures', 'audio-proxy-cases.jsonl');

const SERVER_TEXT = fs.readFileSync(SERVER, 'utf8');
const KUGOU_TEXT = fs.readFileSync(KUGOU, 'utf8');

/** 从源码抠单行 `const NAME = ...;`。 */
function extractConst(name) {
  const start = SERVER_TEXT.indexOf(`const ${name} = `);
  if (start < 0) throw new Error(`找不到常量 ${name}`);
  const end = SERVER_TEXT.indexOf('\n', start);
  return SERVER_TEXT.slice(start, end).trim();
}

// `audioProxyHeadersFor` 调 `kugouAudioReferer`，那是从 kugou-api.js import 进来的 ——
// 只能把它的原文拼进 preamble，不能手抄。
const kugouSource = extractSourceFunction(KUGOU_TEXT, 'kugouAudioReferer');

const probe = loadProbe(
  SERVER,
  ['audioProxyHeadersFor', 'audioContentTypeForUrl', 'sendAudioBuffer'],
  path.join(ROOT, 'ztest'),
  `${extractConst('UA')}\n${kugouSource}`,
);

const kugouProbe = loadProbe(
  KUGOU,
  ['kugouAudioReferer'],
  path.join(ROOT, 'ztest'),
  '',
);

const cases = [];

function record(kind, note, args, expected) {
  cases.push({ kind, note, args, expected });
}

// ================================================================ 请求头
const HEADER_URLS = [
  ['网易云 CDN', 'https://m801.music.126.net/20241204/a.mp3'],
  ['QQ CDN', 'https://isure.stream.qqmusic.qq.com/a.mp3'],
  ['QQ 图片域', 'https://y.gtimg.cn/a.jpg'],
  ['qpic.cn', 'https://thirdqq.qpic.cn/a.jpg'],
  ['汽水', 'https://v.qishui.com/a.mp3'],
  ['字节图床', 'https://p3.byteimg.com/a.jpg'],
  ['抖音', 'https://v.douyin.com/a.mp3'],
  ['酷狗', 'https://track.kugou.com/a.mp3'],
  ['酷狗二级域', 'https://webfs.tx.kugou.com/a.mp3'],
  ['大小写混写域名', 'https://TRACK.KuGou.COM/a.mp3'],
  ['无域名可解', 'not a url'],
  ['空串', ''],
  ['带端口与账号', 'https://u:p@track.kugou.com:8080/a.mp3'],
];

HEADER_URLS.forEach(([note, url]) => {
  ['', 'bytes=0-', 'bytes=100-199'].forEach((range) => {
    record(
      'proxy-headers',
      `${note}${range ? ` / ${range}` : ' / 无 Range'}`,
      [url, range],
      probe.audioProxyHeadersFor(url, range),
    );
  });
});

// ================================================================ Content-Type
const CT_URLS = [
  ['flac 后缀', 'https://x/a.flac'],
  ['flac 带查询串', 'https://x/a.FLAC?auth=1'],
  ['mp3', 'https://x/a.mp3'],
  ['m4a', 'https://x/a.m4a'],
  ['mp4', 'https://x/a.mp4'],
  ['ogg', 'https://x/a.ogg'],
  ['wav', 'https://x/a.wav'],
  ['无后缀', 'https://x/a'],
  ['后缀在目录里', 'https://x/mp3/a'],
  ['带 hash', 'https://x/a.m4a#auth=x'],
  ['不可解析', 'not a url'],
  ['空串', ''],
];

CT_URLS.forEach(([note, url]) => {
  ['', 'application/octet-stream', 'audio/aac'].forEach((upstream) => {
    record(
      'content-type',
      `${note} / 上游 ${upstream || '无'}`,
      [url, upstream],
      probe.audioContentTypeForUrl(url, upstream),
    );
  });
});

// ================================================================ Range 切分
/**
 * `sendAudioBuffer` 的替身 `res`：把 writeHead / end 的入参记下来。
 *
 * 缓冲区是 `[0, 1, 2, …]` 这样造出来的，回放侧照同样规则重建即可逐字节比对。
 */
function runSendAudioBuffer(total, range, contentType) {
  const buffer = Buffer.alloc(total);
  for (let index = 0; index < total; index += 1) buffer[index] = index;
  const out = { status: null, headers: null, bodyHex: null };
  const res = {
    writeHead(status, headers) {
      out.status = status;
      out.headers = headers || null;
    },
    end(body) {
      out.bodyHex = Buffer.isBuffer(body) ? body.toString('hex') : null;
    },
  };
  probe.sendAudioBuffer(res, buffer, contentType, range);
  return out;
}

const RANGE_TOTALS = [0, 1, 100, 1000];
const RANGES = [
  '',
  'bytes=0-',
  'bytes=10-19',
  'bytes=0-999999',
  'bytes=99-',
  'bytes=100-',
  'bytes=1000-',
  'bytes=999-1000',
  'bytes=-500',
  'bytes=--5',
  'bytes=0-9, 20-29',
  'bytes=abc',
  'Bytes=0-9',
  'BYTES=5-6',
  'bYtEs=5-6',
  ' items=0-1',
  'bytes=0-0',
  'bytes= 5-6',
];

RANGE_TOTALS.forEach((total) => {
  RANGES.forEach((range) => {
    record(
      'range-plan',
      `total=${total} / ${range || '无 Range'}`,
      [total, range, 'audio/mp4'],
      runSendAudioBuffer(total, range, 'audio/mp4'),
    );
  });
});

// content-type 空串的兜底是 audio/mp4（不是 mpeg），单独录两条
[0, 100].forEach((total) => {
  record('range-plan', `total=${total} / 空 Content-Type`, [total, '', ''], runSendAudioBuffer(total, '', ''));
});

// ================================================================ 酷狗 Referer
[
  ['酷狗', 'https://track.kugou.com/a.mp3'],
  ['酷狗大写', 'https://TRACK.KUGOU.COM/a.mp3'],
  ['非酷狗', 'https://m801.music.126.net/a.mp3'],
  ['不可解析', 'kugou.com'],
  ['空串', ''],
].forEach(([note, url]) => {
  record('kugou-referer', note, [url], kugouProbe.kugouAudioReferer(url));
});

// ================================================================ 封面 URL 校验
// 正则从源码里抠出来重新构造：抄一份就失去意义了。
const COVER_PATTERN = (() => {
  // 模式里含转义的斜杠（`^https?:\/\/`），所以不能简单地按 `/` 截断。
  // 🔴 捕获组必须把 `^` 一起包进去：漏掉锚点会让 `' https://…'`（前导空格）也被判合法。
  const match = /\/(\^(?:\\.|[^/\\])+)\/i\.test\(coverUrl\)/.exec(SERVER_TEXT);
  if (!match) throw new Error('找不到 /api/cover 的 URL 校验正则');
  return match[1];
})();
const coverPattern = new RegExp(COVER_PATTERN, 'i');

[
  ['正常 https', 'https://p1.music.126.net/a.jpg'],
  ['正常 http', 'http://p1.music.126.net/a.jpg'],
  ['大写 HTTPS', 'HTTPS://p1.music.126.net/a.jpg'],
  ['混合大小写', 'HtTpS://x/a.jpg'],
  ['协议相对', '//p1.music.126.net/a.jpg'],
  ['ftp', 'ftp://p1.music.126.net/a.jpg'],
  ['空串', ''],
  ['只有协议', 'https://'],
  ['前缀像但不对', 'httpx://x/a.jpg'],
  // 源码要的是 `://`，只有 `http:` 不算 —— 少了这一对，把 `://` 放宽的变异测不出来。
  ['http 缺斜杠', 'http:x/a.jpg'],
  ['https 只有一条斜杠', 'https:/x'],
  ['前后有空格', ' https://x/a.jpg'],
  ['非 ASCII 开头', '封面https://x/a.jpg'],
].forEach(([note, url]) => {
  // 源码的判定是 `!coverUrl || !/^…/i.test(coverUrl)` → 非法；这里录"合法"。
  const valid = Boolean(url) && coverPattern.test(url);
  record('cover-url-valid', note, [url], valid);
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
    console.error(`audio-proxy fixture 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
    process.exit(1);
  }
  for (let index = 0; index < lines.length; index += 1) {
    if (existing[index] !== lines[index]) {
      console.error(
        `audio-proxy fixture 第 ${index + 1} 条不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`,
      );
      process.exit(1);
    }
  }
  console.log(`audio-proxy fixture 一致（${lines.length} 条）`);
} else {
  fs.writeFileSync(OUT, `${lines.join('\n')}\n`, 'utf8');
  console.log(`audio-proxy fixture 已写入（${lines.length} 条）`);
}
