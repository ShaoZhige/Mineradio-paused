'use strict';

// `buildBridgeSource` 的录制器：注入源码整段存进 fixture，回放时逐字节比。
//
// 为什么整段存：这段源码要 `Runtime.evaluate` 到 Spotify 客户端里执行。
// 少一个转义、把 `\"` 写成 `"`，客户端那边就是语法错误 —— 本地 `cargo test` 全绿也看不出来。
// 体积可控：七条用例、每条十来 KB。
//
// 用法：
//   node scripts/record-spotify-cdp-bridge.js --write
//   node scripts/record-spotify-cdp-bridge.js --check

const fs = require('node:fs');
const path = require('node:path');

const { buildBridgeSource, BRIDGE_SOURCE } = require('../server/spotify-cdp-bridge');

const FIXTURE = path.join(
  __dirname,
  '..',
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'spotify-cdp-bridge-cases.jsonl',
);

const cases = [
  {
    note: '真实形状：32 位十六进制 nonce',
    nonce: '9f2c4a1b7d8e3f6051c2a3b4d5e6f708',
  },
  {
    note: '空 nonce：String(nonce || "") 之后是空串，尾行是 })("")',
    nonce: '',
  },
  {
    note: '短 nonce',
    nonce: 'abc123',
  },
  {
    note: 'nonce 里带双引号：必须 JSON 转义，不能把 IIFE 的实参断开',
    nonce: 'a"b',
  },
  {
    note: 'nonce 里带反斜杠',
    nonce: 'a\\b',
  },
  {
    note: 'nonce 里带换行与控制字符',
    nonce: 'a\nb\tc\u0001',
  },
  {
    note: 'nonce 里带非 ASCII',
    nonce: '晴天-周杰伦-🎵',
  },
  {
    note: '静态样张 BRIDGE_SOURCE 与 buildBridgeSource 的同一 nonce 一致',
    nonce: '__MR_BRIDGE_NONCE__',
    expectStatic: true,
  },
];

function build() {
  return cases.map(one => {
    const source = buildBridgeSource(one.nonce);
    if (one.expectStatic && source !== BRIDGE_SOURCE) {
      throw new Error('BRIDGE_SOURCE 与 buildBridgeSource 不一致（静态样张过期了？）');
    }
    return {
      note: one.note,
      nonce: one.nonce,
      lines: source.split('\n').length,
      source,
    };
  });
}

function main() {
  const mode = process.argv.includes('--check') ? 'check' : 'write';
  const rows = build();
  const text = rows.map(row => JSON.stringify(row)).join('\n') + '\n';

  if (mode === 'write') {
    fs.writeFileSync(FIXTURE, text, 'utf8');
    process.stdout.write(
      `wrote ${rows.length} cases, ${Buffer.byteLength(text, 'utf8')} bytes\n`,
    );
    return;
  }

  if (!fs.existsSync(FIXTURE)) {
    process.stderr.write('missing fixture: ' + FIXTURE + '\n');
    process.exit(1);
  }
  const current = fs.readFileSync(FIXTURE, 'utf8');
  if (current === text) {
    process.stdout.write(`ok: ${rows.length} cases match\n`);
    return;
  }
  const a = current.split('\n');
  const b = text.split('\n');
  let index = -1;
  for (let i = 0; i < Math.max(a.length, b.length); i += 1) {
    if (a[i] !== b[i]) {
      index = i;
      break;
    }
  }
  process.stderr.write(
    `mismatch at line ${index + 1}\n  fixture: ${String(a[index]).slice(0, 200)}\n  now    : ${String(b[index]).slice(0, 200)}\n`,
  );
  process.exit(1);
}

main();
