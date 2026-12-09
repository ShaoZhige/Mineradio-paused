#!/usr/bin/env node
/**
 * 录制酷狗歌词（`/api/kugou/lyric`）的编排，产出回放 fixture。
 *
 * 与 `record-kugou-library.js` 同法：不切函数原文，直接 patch `https.request`
 * 录真实 `handleKugouLyric` 发出的两趟请求（krcs 搜索 → 下载），
 * base64 解码规则也一起钉住。
 *
 * 用法：
 *   node scripts/record-kugou-lyric.js --write
 *   node scripts/record-kugou-lyric.js --check
 */

const fs = require('fs');
const path = require('path');
const http = require('http');
const https = require('https');
const { EventEmitter } = require('events');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'kugou-lyric-cases.jsonl',
);
const MODULE_PATH = path.join(REPO_ROOT, 'server', 'kugou-api.js');

const b64 = (text) => Buffer.from(text, 'utf8').toString('base64');

const CASES = [
  {
    name: 'lyric-base64-with-lrc',
    args: ['ABCDEF0123', '98765', '215'],
    plan: [
      { url: 'krcs.kugou.com/search', body: JSON.stringify({ candidates: [{ id: 9001, accesskey: 'AK-1' }] }) },
      { url: 'krcs.kugou.com/download', body: JSON.stringify({ content: b64('[00:01.00]hello\n[00:02.00]世界') }) },
    ],
  },
  {
    name: 'lyric-plain-content-fallback',
    args: ['ABCDEF0123', '98765', '0'],
    plan: [
      { url: 'krcs.kugou.com/search', body: JSON.stringify({ candidates: [{ id: '9002' }] }) },
      { url: 'krcs.kugou.com/download', body: JSON.stringify({ content: '[00:03.00]plain text' }) },
    ],
  },
  {
    name: 'lyric-base64-not-lyric-keeps-raw',
    args: ['ABCDEF0123', '', ''],
    plan: [
      { url: 'krcs.kugou.com/search', body: JSON.stringify({ candidates: [{ id: 9003, accesskey: '' }] }) },
      { url: 'krcs.kugou.com/download', body: JSON.stringify({ content: b64('abcdef') }) },
    ],
  },
  {
    name: 'lyric-no-candidate',
    args: ['ABCDEF0123', '98765', '180'],
    plan: [
      { url: 'krcs.kugou.com/search', body: JSON.stringify({ candidates: [] }) },
    ],
  },
  {
    name: 'lyric-candidate-without-id',
    args: ['ABCDEF0123', '', '180'],
    plan: [
      { url: 'krcs.kugou.com/search', body: JSON.stringify({ candidates: [{ accesskey: 'AK-2' }] }) },
    ],
  },
  {
    name: 'lyric-missing-hash',
    args: ['', '', ''],
    plan: [],
  },
  {
    name: 'lyric-empty-content',
    args: ['ABCDEF0123', '', '90'],
    plan: [
      { url: 'krcs.kugou.com/search', body: JSON.stringify({ candidates: [{ id: 9004, accesskey: 'AK-3' }] }) },
      { url: 'krcs.kugou.com/download', body: JSON.stringify({ content: '' }) },
    ],
  },
  {
    name: 'lyric-duration-fraction',
    args: ['ABCDEF0123', '98765', '12.5'],
    plan: [
      { url: 'krcs.kugou.com/search', body: JSON.stringify({ candidates: [{ id: 9005 }] }) },
      { url: 'krcs.kugou.com/download', body: JSON.stringify({ content: '[00:01.00]短' }) },
    ],
  },
];

// ---------------------------------------------------------------- 网络桩

let currentPlan = [];
let currentRequests = [];

function takeScenario(url) {
  for (let i = 0; i < currentPlan.length; i += 1) {
    if (url.includes(currentPlan[i].url)) return currentPlan.splice(i, 1)[0];
  }
  return null;
}

function fakeRequest(module) {
  return function patchedRequest(target, opts, callback) {
    const url = typeof target === 'string' ? target : target.toString();
    const request = new EventEmitter();
    let body = '';
    request.write = (chunk) => {
      body += chunk.toString();
    };
    request.setTimeout = () => {};
    request.destroy = () => {};
    request.end = () => {
      currentRequests.push({
        url,
        method: (opts && opts.method) || 'GET',
        headers: (opts && opts.headers) || {},
        body: body || null,
      });
      const scenario = takeScenario(url);
      if (!scenario) {
        request.emit('error', new Error(`no scenario for ${url}`));
        return;
      }
      setImmediate(() => {
        const response = new EventEmitter();
        response.statusCode = scenario.status || 200;
        callback(response);
        setImmediate(() => {
          if (scenario.body != null) response.emit('data', Buffer.from(scenario.body));
          response.emit('end');
        });
      });
    };
    return request;
  };
}

http.request = fakeRequest(http);
https.request = fakeRequest(https);

async function runCase(testCase) {
  currentRequests = [];
  currentPlan = testCase.plan.map((item) => ({ ...item }));
  delete require.cache[require.resolve(MODULE_PATH)];
  const api = require(MODULE_PATH);
  const [hash, albumAudioId, duration] = testCase.args;
  const value = await api.handleKugouLyric(hash, albumAudioId, duration);
  return {
    name: testCase.name,
    handler: 'lyric',
    args: testCase.args,
    plan: testCase.plan.map(({ url, status, body }) => ({
      url,
      ...(status && status !== 200 ? { status } : {}),
      body,
    })),
    requests: currentRequests,
    result: { ok: true, value },
  };
}

async function main() {
  const write = process.argv.includes('--write');
  const check = process.argv.includes('--check');
  if (!write && !check) {
    console.error('用法：node scripts/record-kugou-lyric.js --write|--check');
    process.exit(1);
  }
  const rows = [];
  for (const testCase of CASES) rows.push(await runCase(testCase));
  const text = rows.map((row) => JSON.stringify(row)).join('\n') + '\n';
  if (write) {
    fs.writeFileSync(FIXTURE_PATH, text);
    console.error(`写入 ${rows.length} 条：${path.relative(REPO_ROOT, FIXTURE_PATH)}`);
    return;
  }
  const existing = fs.readFileSync(FIXTURE_PATH, 'utf8');
  if (existing === text) {
    console.error(`一致：${rows.length} 条`);
    return;
  }
  console.error('不一致');
  process.exitCode = 1;
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
