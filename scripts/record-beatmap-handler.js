#!/usr/bin/env node
/**
 * `server/server.js` 的 **beatmap 缓存目录与盘符判定**录制器。
 *
 * 对应 Rust：`crates/mineradio-core/src/beatmap_cache.rs` 的
 * `node_path_root` / `node_path_resolve` / `beat_cache_root_info`，
 * 回放见 `crates/mineradio-core/tests/beatmap_handler_recorded.rs`。
 *
 * ## 为什么 fixture 里带 `platform` 字段
 *
 * Node 的 `path` 默认实现是平台相关的，但 `path.win32` / `path.posix` 在任何平台都能用。
 * 录制器用这两套显式产出两种语义，于是同一份 fixture 在 Windows 开发机与 Ubuntu CI 上
 * 都成立 —— Rust 侧不依赖 `cfg!(windows)`。
 *
 * ## 切片的 `beatCacheRootInfo` 怎么做到「按 platform 跑」
 *
 * preamble 里把 `path` 与 `fs` 换成受 `__PLATFORM` / `__ROOT_EXISTS` 控制的门面：
 * `path.resolve` / `path.parse` 转发到 `path.win32` 或 `path.posix`，
 * `fs.existsSync` 返回可控布尔。切片函数本身一行不改。
 *
 * 🔴 不 require `server.js`（顶层读凭据会触发 safeStorage 主密钥覆盖），
 * 用 `scripts/lib/extract-source-function.js` 切片。
 *
 * 用法：`node scripts/record-beatmap-handler.js --write` / `--check`。
 */
const path = require('path');
const fs = require('fs');

const ROOT = path.join(__dirname, '..');
const { loadProbe } = require('./lib/extract-source-function');

const FIXTURE_DIR = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures');
const SOURCE = path.join(ROOT, 'server', 'server.js');

const preamble = `
const __nodePath = require('path');
let __PLATFORM = 'win32';
let __ROOT_EXISTS = true;
const path = {
  resolve: (...args) =>
    (__PLATFORM === 'win32' ? __nodePath.win32 : __nodePath.posix).resolve(...args),
  parse: (value) =>
    (__PLATFORM === 'win32' ? __nodePath.win32 : __nodePath.posix).parse(value),
  join: (...args) =>
    (__PLATFORM === 'win32' ? __nodePath.win32 : __nodePath.posix).join(...args),
};
const fs = { existsSync: () => __ROOT_EXISTS };
let BEATMAP_CACHE_DIR = 'E:/proj/userdata/cache/beatmaps';
Object.assign(module.exports, {
  __setPlatform: (value) => { __PLATFORM = value; },
  __setRootExists: (value) => { __ROOT_EXISTS = value; },
  __setCacheDir: (value) => { BEATMAP_CACHE_DIR = value; },
});
`;

const probe = loadProbe(SOURCE, ['beatCacheRootInfo'], path.join(ROOT, 'ztest'), preamble);

const nodeWin32 = path.win32;
const nodePosix = path.posix;

function impl(platform) {
  return platform === 'win32' ? nodeWin32 : nodePosix;
}

// ================================================================ 1) path.parse().root
//
// 后三条是 UNC 的残缺形态：`\\`（只有两个分隔符）、`\\srv`（有 host 没 share）、
// `\\\share`（host 空、share 非空）。它们钉住实现里两处「退回单个分隔符」的判定 ——
// 少了这三条，那两个分支改坏也测不出来。
const BACKSLASH = '\\';
const ROOT_INPUTS = [
  'E:\\a\\b',
  'E:/a/b',
  'C:\\x',
  'D:\\',
  '\\\\srv\\share\\x',
  '\\\\srv\\share',
  '/tmp/x',
  'relative/x',
  '',
  'E:',
  'c:\\x',
  'E:\\a\\..\\b\\.\\c',
  'E:\\a\\\\b',
  BACKSLASH + BACKSLASH,
  BACKSLASH + BACKSLASH + 'srv',
  BACKSLASH.repeat(3) + 'share',
];

const rootCases = [];
for (const platform of ['win32', 'posix']) {
  for (const dir of ROOT_INPUTS) {
    rootCases.push({ platform, dir, root: impl(platform).parse(dir).root });
  }
}

// ================================================================ 2) path.resolve
const RESOLVE_INPUTS = {
  win32: {
    cwd: 'E:\\proj\\server',
    inputs: [
      'E:\\a\\..\\b\\.\\c',
      'E:/a//b/',
      'relative/x',
      '.',
      'E:',
      '',
      'E:foo',
      '\\\\srv\\share\\x\\..\\y',
      'D:\\x\\..',
      'E:\\',
    ],
  },
  posix: {
    cwd: '/proj/server',
    inputs: ['/a/../b/./c', 'a//b/', 'relative/x', '.', '', '/', '../..', '//x//y', '/a/b/../..'],
  },
};

const resolveCases = [];
for (const platform of ['win32', 'posix']) {
  const { cwd, inputs } = RESOLVE_INPUTS[platform];
  for (const input of inputs) {
    resolveCases.push({
      platform,
      cwd,
      input,
      expect: impl(platform).resolve(cwd, input),
    });
  }
}

// ================================================================ 3) beatCacheRootInfo
const INFO_INPUTS = [
  { dir: 'E:/proj/userdata/cache/beatmaps', rootExists: true },
  { dir: 'E:/proj/userdata/cache/beatmaps', rootExists: false },
  { dir: 'C:/Users/shao/beatmaps', rootExists: true },
  { dir: 'D:\\cache\\beatmaps', rootExists: true },
  { dir: '\\\\srv\\share\\beatmaps', rootExists: true },
  { dir: '/home/shao/beatmaps', rootExists: true },
  { dir: 'relative/beatmaps', rootExists: true },
];

const infoCases = [];
for (const platform of ['win32', 'posix']) {
  const cwd = platform === 'win32' ? 'E:\\proj\\server' : '/proj/server';
  for (const item of INFO_INPUTS) {
    probe.__setPlatform(platform);
    probe.__setRootExists(item.rootExists);
    // 先按固定 cwd 归一化，让切片函数内部的 `path.resolve` 变成恒等 ——
    // 否则相对路径那条用例会把开发机的真实 cwd 录进 fixture。
    const absolute = impl(platform).resolve(cwd, item.dir);
    probe.__setCacheDir(absolute);
    infoCases.push({
      platform,
      dir: absolute,
      rootExists: item.rootExists,
      expect: probe.beatCacheRootInfo(),
    });
  }
}

// ================================================================ 4) BEATMAP_CACHE_DIR 的推导
//
// JS 原文：`const BEATMAP_CACHE_DIR = process.env.MINERADIO_BEAT_CACHE_DIR
//   || path.join(PROJECT_ROOT, 'userdata', 'cache', 'beatmaps');` 然后 `path.resolve`。
// 这里把「环境变量未设 / 空串 / 绝对 / 相对」四种形态都录一遍。
const DIR_INPUTS = [
  { configured: null, projectRoot: 'E:\\proj', cwd: 'E:\\proj\\server' },
  { configured: '', projectRoot: 'E:\\proj', cwd: 'E:\\proj\\server' },
  { configured: 'E:\\cache\\beats', projectRoot: 'E:\\proj', cwd: 'E:\\proj\\server' },
  { configured: 'E:/cache/../beatmaps/', projectRoot: 'E:\\proj', cwd: 'E:\\proj\\server' },
  { configured: 'relative/cache', projectRoot: 'E:\\proj', cwd: 'E:\\proj\\server' },
  { configured: null, projectRoot: '/proj', cwd: '/proj/server' },
  { configured: '', projectRoot: '/proj', cwd: '/proj/server' },
  { configured: '/var/cache/beats', projectRoot: '/proj', cwd: '/proj/server' },
  { configured: '/var//cache/../beats/', projectRoot: '/proj', cwd: '/proj/server' },
  { configured: 'relative/cache', projectRoot: '/proj', cwd: '/proj/server' },
];

const dirCases = [
  ...DIR_INPUTS.slice(0, 5).map((item) => ({ ...item, platform: 'win32' })),
  ...DIR_INPUTS.slice(5).map((item) => ({ ...item, platform: 'posix' })),
].map((item) => {
  const api = impl(item.platform);
  const raw =
    item.configured === null || item.configured === ''
      ? api.join(item.projectRoot, 'userdata', 'cache', 'beatmaps')
      : item.configured;
  return { ...item, expect: api.resolve(item.cwd, raw) };
});

// ================================================================ 落盘
function writeFixture(name, list) {
  const file = path.join(FIXTURE_DIR, name);
  const lines = list.map((item) => JSON.stringify(item));
  if (process.argv.includes('--check')) {
    const existing = (() => {
      try {
        return fs.readFileSync(file, 'utf8');
      } catch (error) {
        return '';
      }
    })()
      .split('\n')
      .filter(Boolean);
    if (existing.length !== lines.length) {
      console.error(`${name} 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
      process.exit(1);
    }
    for (let index = 0; index < lines.length; index += 1) {
      if (existing[index] !== lines[index]) {
        console.error(
          `${name} 第 ${index + 1} 条不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`
        );
        process.exit(1);
      }
    }
    console.log(`${name} 一致（${lines.length} 条）`);
    return;
  }
  fs.writeFileSync(file, `${lines.join('\n')}\n`, 'utf8');
  console.log(`${name} 已写入（${lines.length} 条）`);
}

writeFixture('beatmap-path-root-cases.jsonl', rootCases);
writeFixture('beatmap-path-resolve-cases.jsonl', resolveCases);
writeFixture('beatmap-root-info-cases.jsonl', infoCases);
writeFixture('beatmap-cache-dir-cases.jsonl', dirCases);
