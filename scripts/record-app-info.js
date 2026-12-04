#!/usr/bin/env node
/**
 * `/api/app/version` 的录制器。
 *
 * 这条路由的响应体是 `server.js` 里的一段**对象字面量**（`if (pn === '/api/app/version')`
 * 分支里的 `sendJSON(res, {…})`）。所以录制方式不是"照抄一遍"，而是：
 *
 * 1. 切片 `readUpdateConfig` 及其依赖（`parseGitHubRepository` / `readUpdateMirrors` /
 *    `parseUpdateMirrorList`）；
 * 2. 从 `server.js` 源码里**抠出那段对象字面量**，用 `new Function` 求值 ——
 *    键序、真值判断、类型保留都是源码自己的行为；
 * 3. 每个用例换一套 `package.json` / 环境变量，把 `(pkg, env)` 与求值结果一起写进 fixture。
 *
 * 🔴 不 require `server.js`：它顶层第 419 行会读凭据，开发版 safeStorage 解不开时会
 * 重建主密钥并覆盖，同目录凭据全部作废（2026-11-19 真踩过）。
 *
 * 用法：`node scripts/record-app-info.js --write` / `--check`。
 */
const path = require('path');
const fs = require('fs');

const ROOT = path.join(__dirname, '..');
const SOURCE = path.join(ROOT, 'server', 'server.js');
const FIXTURE = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures', 'app-info-cases.jsonl');

const { loadProbe } = require('./lib/extract-source-function');

const NAMES = [
  'parseGitHubRepository',
  'readUpdateConfig',
  'parseUpdateMirrorList',
  'readUpdateMirrors',
];

const preamble = `
const fs = require('fs');
const path = require('path');
const PROJECT_ROOT = '/probe';
`;

const probe = loadProbe(SOURCE, NAMES, path.join(ROOT, 'ztest'), preamble);

const ENV_KEYS = [
  'MINERADIO_VERSION',
  'MINERADIO_UPDATE_REPOSITORY',
  'GITHUB_REPOSITORY',
  'MINERADIO_UPDATE_OWNER',
  'MINERADIO_UPDATE_REPO',
  'MINERADIO_UPDATE_MANIFEST',
  'MINERADIO_UPDATE_MANIFEST_URL',
  'MINERADIO_UPDATE_MANIFEST_FILE',
  'MINERADIO_UPDATE_MIRRORS',
  'MINERADIO_UPDATE_MIRROR',
];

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

/**
 * 从 `server.js` 里抠出 `/api/app/version` 的 `sendJSON(res, {…})` 对象字面量。
 *
 * 用花括号配平 + 跳过字符串，避免把 `'…{…}…'` 里的括号算进去。
 */
function extractRouteLiteral(source) {
  const anchor = "if (pn === '/api/app/version') {";
  const at = source.indexOf(anchor);
  if (at < 0) throw new Error('找不到 /api/app/version 分支');
  const call = source.indexOf('sendJSON(res, {', at);
  if (call < 0) throw new Error('分支里找不到 sendJSON 调用');
  const start = source.indexOf('{', call);
  let depth = 0;
  let quote = '';
  for (let index = start; index < source.length; index += 1) {
    const ch = source[index];
    if (quote) {
      if (ch === '\\') index += 1;
      else if (ch === quote) quote = '';
      continue;
    }
    if (ch === "'" || ch === '"' || ch === '`') {
      quote = ch;
      continue;
    }
    if (ch === '{') depth += 1;
    else if (ch === '}') {
      depth -= 1;
      if (depth === 0) return source.slice(start, index + 1);
    }
  }
  throw new Error('对象字面量没有闭合');
}

const literal = extractRouteLiteral(fs.readFileSync(SOURCE, 'utf8'));

// 与 server.js 顶部的三行常量等价：这里把三个值交给字面量求值函数。
const evaluate = new Function(
  'APP_PACKAGE',
  'APP_VERSION',
  'UPDATE_CONFIG',
  `return (${literal});`,
);

function buildBody(pkg, env) {
  return withEnv(env, () => {
    const appVersion = process.env.MINERADIO_VERSION || pkg.version || '2.2.0';
    const updateConfig = probe.readUpdateConfig(pkg);
    return evaluate(pkg, appVersion, updateConfig);
  });
}

const cases = [];

function record(label, pkg, env) {
  const body = buildBody(pkg, env);
  cases.push({ label, args: [pkg, env || {}], expect: body });
}

// 不直接吃仓库里的 package.json：版本号一改 fixture 就假红。用它的形状就够了。
const realShapedPackage = {
  name: 'mineradio',
  productName: 'Mineradio',
  version: '3.3.0',
  private: true,
  mineradio: {
    update: {
      provider: 'github',
      owner: 'ShaoZhige',
      repo: 'Mineradio-paused',
      preview: false,
      preferMirrors: true,
      mirrors: ['https://gh.llkk.cc/', 'https://ghfast.top/', 'https://gh-proxy.com/'],
    },
  },
};

record('仓库 package.json 的形状', realShapedPackage, {});
record('空包', {}, {});
record('只有 version', { version: '3.3.0' }, {});
record('name / productName 非字符串', { name: 42, productName: true, version: 7 }, {});
record('name 为空串走兜底', { name: '', productName: '', version: '' }, {});
record('更新被 disabled', { version: '1.0.0', mineradio: { update: { disabled: true } } }, {});
record('provider 为 none', { mineradio: { update: { provider: 'none', owner: 'a', repo: 'b' } } }, {});
record('manifest 是地址', { mineradio: { update: { manifest: 'https://example.com/latest.yml' } } }, {});
record('manifest 是空串', { mineradio: { update: { manifest: '' } } }, {});
record('manifest 是 0', { mineradio: { update: { manifest: 0 } } }, {});
record('manifest 是 "0"', { mineradio: { update: { manifest: '0' } } }, {});
record('环境变量覆盖版本', { version: '3.3.0' }, { MINERADIO_VERSION: '9.9.9' });
record('环境变量为空串不覆盖', { version: '3.3.0' }, { MINERADIO_VERSION: '' });
record('环境变量给 owner / repo', {}, {
  MINERADIO_UPDATE_OWNER: 'someone',
  MINERADIO_UPDATE_REPO: 'some-repo',
});
record('环境变量给仓库提示', {}, { MINERADIO_UPDATE_REPOSITORY: 'https://github.com/a/b.git' });
record('环境变量给 manifest', {}, { MINERADIO_UPDATE_MANIFEST_URL: 'https://x/y.yml' });
record('镜像列表', { mineradio: { update: { mirrors: ['https://m1/', 'https://m2/'] } } }, {});
record('package 里的 repository 是对象', { repository: { url: 'git+https://github.com/a/b.git' } }, {});

const lines = cases.map((item) => JSON.stringify(item));
if (process.argv.includes('--check')) {
  let existing = [];
  try {
    existing = fs.readFileSync(FIXTURE, 'utf8').split('\n').filter(Boolean);
  } catch (error) {
    existing = [];
  }
  if (existing.length !== lines.length) {
    console.error(`app-info-cases.jsonl 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
    process.exit(1);
  }
  for (let index = 0; index < lines.length; index += 1) {
    if (existing[index] !== lines[index]) {
      console.error(`第 ${index + 1} 条（${cases[index].label}）不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`);
      process.exit(1);
    }
  }
  console.log(`app-info-cases.jsonl 一致（${lines.length} 条）`);
} else {
  fs.writeFileSync(FIXTURE, `${lines.join('\n')}\n`, 'utf8');
  console.log(`app-info-cases.jsonl 已写入（${lines.length} 条）`);
}
