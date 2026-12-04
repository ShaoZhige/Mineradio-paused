#!/usr/bin/env node
/**
 * 录制 `/api/update/latest` 的**出网编排**行为，产出回放 fixture。
 *
 * ## 为什么这条要用切片
 *
 * `server/server.js` 顶层会 `refreshConfiguredCookieStores(true)` 读四份 cookie
 * （Windows 上走 `safeStorage`，开发版解不开会静默重建主密钥并覆盖 —— 2026-11-19
 * 真踩过），所以**绝不能 require 它**。只能把编排函数的原文抠出来拼一个独立模块。
 *
 * 好在编排依赖的**纯函数**在 `crates/mineradio-core/src/update_check.rs` 里已搬完并有
 * 回放钉着。录制器把**同一份原文**也切进来，让 JS 自己算 `expect` —— 绝不手抄复述。
 *
 * ## fetch 被换成受控桩
 *
 * 编排的本质是「按什么顺序打哪些 URL、每个应答怎么被消化」。所以注入一个按脚本应答的
 * 假 `fetch`：case 里给一组 `script`（URL 前缀 → 状态 / 正文 / 抛错），录制时把
 * **真实调用序列**也录下来。回放侧断言两件事：
 *
 * 1. 请求序列（URL + header + 超时）
 * 2. 最终应答（`JSON.stringify` 逐字）
 *
 * ## 一个真缺陷顺手修在切片库里
 *
 * `extract-source-function.js` 原来从 `function name(` 开始切，**丢掉了 `async ` 前缀** ——
 * 切出来的 `fetchWithTimeout` 里 `await` 会变成语法错误。已改成往回看一个 token。
 *
 * 用法：
 *   node scripts/record-update-latest.js --write
 *   node scripts/record-update-latest.js --check
 */

const fs = require('fs');
const path = require('path');
const { extractSourceFunction } = require('./lib/extract-source-function');
const releaseNoteConstants = require('./lib/release-note-constants');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'update-latest-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

// ---------------------------------------------------------------------------
// 要切进来的函数：编排本体 + 它依赖的纯函数
// ---------------------------------------------------------------------------

const FUNCTIONS = [
  // 编排
  'updateError',
  'fetchWithTimeout',
  'fetchTextFromCandidates',
  'readUpdateManifest',
  'fetchManifestUpdateInfo',
  'fetchLatestYmlUpdateInfo',
  'fetchLatestUpdateInfo',
  // 纯函数（与 update_check.rs 一一对应）
  'parseGitHubRepository',
  'buildMirrorUrl',
  'readUpdateMirrors',
  'uniqueDownloadCandidates',
  'normalizeVersion',
  'compareVersions',
  'cleanReleaseLine',
  'releaseNoteLineIsBoilerplate',
  'extractReleaseNotes',
  'releaseNoteSummary',
  'safeExternalUpdateUrl',
  'normalizeUpdateDownloadPages',
  'extractReleaseDownloadPages',
  'readUpdateConfig',
  'normalizeManifestUpdateInfo',
  'localUpdateFallback',
  'classifyUpdateError',
  'yamlScalar',
  'parseLatestYmlUpdateInfo',
];

/**
 * Preamble：给切出来的函数补齐它们引用的模块级量。
 *
 * `UPDATE_CONFIG` / `APP_VERSION` / `UPDATE_FALLBACK_NOTES` 按 case 覆写，用 setter 装。
 * `fetch` 换成按脚本应答的桩，并记录调用序列。
 */
const buildPreamble = () => `
const fs = require('fs');
const path = require('path');
const { fileURLToPath } = require('url');

let UPDATE_CONFIG = {};
let APP_VERSION = '3.3.0';
let UPDATE_FALLBACK_NOTES = [];

${releaseNoteConstants.preambleSource()}

let __script = [];
let __log = [];

globalThis.fetch = async function (url, opts) {
  const headers = Object.assign({}, (opts && opts.headers) || {});
  __log.push({ url: String(url), headers });
  const entry = __script.find(item => String(url).startsWith(item.prefix));
  if (!entry) {
    const err = new Error('fetch failed (no script for ' + url + ')');
    err.code = 'ENOTFOUND';
    throw err;
  }
  if (entry.throw) {
    const err = new Error(entry.throw.message || 'fetch failed');
    if (entry.throw.code) err.code = entry.throw.code;
    throw err;
  }
  const status = entry.status === undefined ? 200 : entry.status;
  const body = entry.body === undefined ? '' : String(entry.body);
  return {
    ok: status >= 200 && status < 300,
    status,
    text: async () => body,
    json: async () => JSON.parse(body || '{}'),
  };
};

function __setEnv(cfg) {
  UPDATE_CONFIG = cfg.updateConfig || {};
  APP_VERSION = cfg.appVersion === undefined ? '3.3.0' : String(cfg.appVersion);
  UPDATE_FALLBACK_NOTES = cfg.fallbackNotes || [];
  __script = cfg.script || [];
  __log = [];
}
function __takeLog() { return __log.slice(); }
`;

/** 拼一个探针模块并 require 它。每次调用都是全新的桩状态。 */
function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = FUNCTIONS.map((name) => extractSourceFunction(source, name));
  const temp = path.join(ZTEST, `.probe-update-latest-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { ${FUNCTIONS.join(', ')}, __setEnv, __takeLog });\n`;
  fs.writeFileSync(temp, `${buildPreamble()}\n\n${pieces.join('\n\n')}\n\n${tail}`, 'utf8');
  try {
    delete require.cache[temp];
    return require(temp);
  } finally {
    try {
      fs.unlinkSync(temp);
    } catch (_) {
      /* 删不掉不该让录制失败 */
    }
  }
}

// ---------------------------------------------------------------------------
// 固定夹具数据
// ---------------------------------------------------------------------------

const BASE_CONFIG = {
  provider: 'github',
  owner: 'ShaoZhige',
  repo: 'Mineradio-paused',
  configured: true,
  disabled: false,
  preview: false,
  preferMirrors: false,
  mirrors: [],
  manifest: '',
};

const FALLBACK_NOTES = [
  '本次下载入口已更换，请使用公告中的新网盘链接，并更新旧收藏。',
  '修复音乐接口的登录、账号识别与播放稳定性问题。',
];

const API_URL = 'https://api.github.com/repos/ShaoZhige/Mineradio-paused/releases/latest';
const YML_URL = 'https://github.com/ShaoZhige/Mineradio-paused/releases/latest/download/latest.yml';

/** 一份典型的 GitHub release JSON。 */
function releaseJson({ tagName = 'v3.4.0', body = '', htmlUrl = 'https://github.com/ShaoZhige/Mineradio-paused/releases/tag/v3.4.0' } = {}) {
  return JSON.stringify({
    tag_name: tagName,
    name: 'Mineradio v3.4.0',
    body,
    html_url: htmlUrl,
    published_at: '2026-11-20T10:00:00Z',
    assets: [],
  });
}

/** 一份典型的 latest.yml。 */
const LATEST_YML = [
  'version: 3.4.0',
  'releaseDate: 2026-11-20T10:00:00Z',
  'files:',
  '  - url: Mineradio-3.4.0.exe',
  '    sha512: abc',
  'path: Mineradio-3.4.0.exe',
  'sha512: abc',
].join('\n');

/** 一份 manifest。 */
function manifestJson(overrides = {}) {
  return JSON.stringify({
    latestVersion: '3.5.0',
    releasedAt: '2026-12-01T00:00:00Z',
    notes: ['修复若干问题', '提升启动速度'],
    release: {
      version: '3.5.0',
      htmlUrl: 'https://github.com/ShaoZhige/Mineradio-paused/releases/tag/v3.5.0',
      downloadPages: [{ label: '网盘下载', url: 'https://pan.example.com/mr-3.5.0' }],
    },
    ...overrides,
  });
}

/** 本地 manifest 文件（`ztest/` 下，已 gitignore）。 */
function localManifestPath() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const file = path.join(ZTEST, 'update-manifest-fixture.json');
  fs.writeFileSync(file, manifestJson(), 'utf8');
  return file;
}

/** 一定不存在的 manifest 路径。 */
function missingManifestPath() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const file = path.join(ZTEST, 'update-manifest-missing.json');
  try {
    fs.unlinkSync(file);
  } catch (_) {
    /* 本来就不在 */
  }
  return file;
}

// ---------------------------------------------------------------------------
// case 生成（全 async，一条一条 await）
// ---------------------------------------------------------------------------

/** 跑一个 case，返回录制结果。 */
async function runCase(name, env) {
  const probe = loadProbe();
  probe.__setEnv({
    updateConfig: env.updateConfig || BASE_CONFIG,
    appVersion: env.appVersion === undefined ? '3.3.0' : env.appVersion,
    fallbackNotes: FALLBACK_NOTES,
    script: env.script || [],
  });
  let result;
  try {
    const value = await probe.fetchLatestUpdateInfo();
    result = { ok: true, value };
  } catch (error) {
    result = {
      ok: false,
      error: {
        message: String((error && error.message) || error),
        code: (error && error.code) || null,
      },
    };
  }
  return {
    name,
    updateConfig: env.updateConfig || BASE_CONFIG,
    appVersion: env.appVersion === undefined ? '3.3.0' : env.appVersion,
    fallbackNotes: FALLBACK_NOTES,
    script: env.script || [],
    // 请求序列（URL + headers）。超时值不进这里 —— JS 的 `AbortController` 不暴露，
    // 回放侧单独用常量断言。
    requests: probe.__takeLog(),
    result,
  };
}

async function buildCases() {
  const cases = [];
  const add = async (name, env) => {
    cases.push(await runCase(name, env));
  };
  /**
   * 本地文件路径那条：跑完把绝对路径换成 `__ZTEST__/文件名` 占位符。
   *
   * 不换的话 fixture 会带 `E://Mineradio-paused-main//...` —— 换台机器、
   * 甚至换个克隆目录就回放不了（`ztest/` 本身是 gitignore 的，路径必然不同）。
   */
  const addLocalPathCase = async (name, absolutePath, _exists) => {
    const item = await runCase(name, {
      updateConfig: { ...BASE_CONFIG, manifest: absolutePath },
      script: [],
    });
    const relative = `__ZTEST__/${path.basename(absolutePath)}`;
    item.updateConfig.manifest = relative;
    // 结果里的 reason 在「文件不存在」那条会带绝对路径，一并换掉。
    if (item.result.ok && item.result.value && typeof item.result.value.reason === 'string') {
      item.result.value.reason = item.result.value.reason.split(absolutePath).join(relative);
    }
    item.localManifestName = path.basename(absolutePath);
    item.localManifestBody = _exists ? manifestJson() : null;
    cases.push(item);
  };

  // --- 1) 没配置 / 不是 github：不出网 ---
  await add('configured=false 直接本地兜底', {
    updateConfig: { ...BASE_CONFIG, configured: false, owner: '', repo: '' },
    script: [],
  });
  await add('provider=none 直接本地兜底', {
    updateConfig: { ...BASE_CONFIG, provider: 'none', configured: false },
    script: [],
  });
  await add('provider 不是 github 直接本地兜底', {
    updateConfig: { ...BASE_CONFIG, provider: 'gitlab' },
    script: [],
  });

  // --- 2) GitHub API 成功 ---
  await add('API 200 有新版本（无下载页）', {
    script: [{ prefix: API_URL, status: 200, body: releaseJson({ body: '' }) }],
  });
  await add('API 200 有新版本（带下载页）', {
    script: [
      {
        prefix: API_URL,
        status: 200,
        body: releaseJson({
          body: [
            '## 更新内容',
            '- 修复播放卡顿',
            '- 新增天气电台',
            '',
            '下载：[网盘](https://pan.example.com/mr-3.4.0) | [123云盘](https://123pan.example.com/mr)',
          ].join('\n'),
        }),
      },
    ],
  });
  await add('API 200 版本相同（不更新）', {
    script: [{ prefix: API_URL, status: 200, body: releaseJson({ tagName: 'v3.3.0' }) }],
  });
  await add('API 200 版本更旧（不更新）', {
    script: [{ prefix: API_URL, status: 200, body: releaseJson({ tagName: 'v3.2.0' }) }],
  });
  await add('API 200 tag_name 缺失用 name 的版本', {
    script: [
      {
        prefix: API_URL,
        status: 200,
        body: JSON.stringify({ name: 'Mineradio v3.4.1', body: '', html_url: '' }),
      },
    ],
  });
  await add('API 200 tag_name/name 都缺失', {
    script: [{ prefix: API_URL, status: 200, body: JSON.stringify({ body: '', html_url: '' }) }],
  });
  await add('API 200 html_url 是危险协议', {
    script: [
      { prefix: API_URL, status: 200, body: releaseJson({ htmlUrl: 'javascript:alert(1)' }) },
    ],
  });
  // `## 下载` 是硬截断点：之后全是发布样板（网盘链接 / 安装包名 / SHA-256）。
  await add('API 200 body 遇到下载小节标题就截断', {
    script: [
      {
        prefix: API_URL,
        status: 200,
        body: releaseJson({
          body: [
            '## 更新内容',
            '- 修复播放卡顿',
            '- 新增天气电台',
            '',
            '## 下载',
            '### 完整安装包：Mineradio-3.4.0-Setup.exe',
            '网盘：https://pan.example.com/x',
            'sha256: ' + 'a'.repeat(64) + '  Mineradio-3.4.0-Setup.exe',
          ].join('\n'),
        }),
      },
    ],
  });
  await add('API 200 body 只有样板行（notes 空 → 用 fallback）', {
    script: [
      {
        prefix: API_URL,
        status: 200,
        body: releaseJson({
          body: ['Full Changelog: https://github.com/x/y/compare/a...b', 'Mineradio v3.4.0'].join('\n'),
        }),
      },
    ],
  });
  await add('API 200 body 超过 30 条被截断', {
    script: [
      {
        prefix: API_URL,
        status: 200,
        body: releaseJson({
          body: Array.from({ length: 40 }, (_, index) => `- 第 ${index + 1} 条更新`).join('\n'),
        }),
      },
    ],
  });
  await add('API 200 body 单行超 320 字被丢弃', {
    script: [
      {
        prefix: API_URL,
        status: 200,
        body: releaseJson({
          body: ['- ' + 'x'.repeat(400), '- 正常的一条'].join('\n'),
        }),
      },
    ],
  });
  await add('API 200 body 是非法 JSON（走 json 抛错 → yml）', {
    script: [
      { prefix: API_URL, status: 200, body: '{not json' },
      { prefix: YML_URL, status: 200, body: LATEST_YML },
    ],
  });

  // --- 3) API 失败 → latest.yml 降级 ---
  await add('API 404 + yml 成功', {
    script: [
      { prefix: API_URL, status: 404, body: '' },
      { prefix: YML_URL, status: 200, body: LATEST_YML },
    ],
  });
  await add('API 500 + yml 成功', {
    script: [
      { prefix: API_URL, status: 500, body: 'boom' },
      { prefix: YML_URL, status: 200, body: LATEST_YML },
    ],
  });
  await add('API 抛错(DNS) + yml 成功', {
    script: [
      {
        prefix: API_URL,
        throw: { message: 'getaddrinfo ENOTFOUND api.github.com', code: 'ENOTFOUND' },
      },
      { prefix: YML_URL, status: 200, body: LATEST_YML },
    ],
  });
  await add('API 抛错(超时) + yml 成功', {
    script: [
      { prefix: API_URL, throw: { message: 'This operation was aborted', code: 'AbortError' } },
      { prefix: YML_URL, status: 200, body: LATEST_YML },
    ],
  });
  await add('API 抛错(连接重置) + yml 成功', {
    script: [
      { prefix: API_URL, throw: { message: 'read ECONNRESET', code: 'ECONNRESET' } },
      { prefix: YML_URL, status: 200, body: LATEST_YML },
    ],
  });

  // --- 4) API 与 yml 都失败 → 本地兜底 ---
  await add('API 404 + yml 404', {
    script: [
      { prefix: API_URL, status: 404, body: '' },
      { prefix: YML_URL, status: 404, body: '' },
    ],
  });
  await add('API 抛错 + yml 抛错', {
    script: [
      { prefix: API_URL, throw: { message: 'fetch failed', code: 'ECONNRESET' } },
      { prefix: YML_URL, throw: { message: 'fetch failed', code: 'ECONNRESET' } },
    ],
  });
  await add('API 500 + yml 500', {
    script: [
      { prefix: API_URL, status: 500, body: '' },
      { prefix: YML_URL, status: 500, body: '' },
    ],
  });

  // --- 5) 镜像候选 ---
  await add('preferMirrors=false：直连失败走镜像', {
    updateConfig: {
      ...BASE_CONFIG,
      mirrors: ['https://mirror1.example.com/'],
      preferMirrors: false,
    },
    script: [
      { prefix: API_URL, status: 404, body: '' },
      { prefix: YML_URL, status: 404, body: '' },
      { prefix: 'https://mirror1.example.com/', status: 200, body: LATEST_YML },
    ],
  });
  await add('preferMirrors=true：镜像优先', {
    updateConfig: {
      ...BASE_CONFIG,
      mirrors: ['https://mirror1.example.com/'],
      preferMirrors: true,
    },
    script: [
      { prefix: API_URL, status: 404, body: '' },
      { prefix: 'https://mirror1.example.com/', status: 200, body: LATEST_YML },
    ],
  });
  await add('两个镜像，第一个挂了走第二个', {
    updateConfig: {
      ...BASE_CONFIG,
      mirrors: ['https://m1.example.com/', 'https://m2.example.com/'],
      preferMirrors: true,
    },
    script: [
      { prefix: API_URL, status: 404, body: '' },
      {
        prefix: 'https://m1.example.com/',
        throw: { message: 'connect ECONNREFUSED', code: 'ECONNREFUSED' },
      },
      { prefix: 'https://m2.example.com/', status: 200, body: LATEST_YML },
    ],
  });

  // --- 6) manifest 优先 ---
  await add('manifest 是 URL → 走 manifest，不碰 API', {
    updateConfig: { ...BASE_CONFIG, manifest: 'https://manifest.example.com/update.json' },
    script: [{ prefix: 'https://manifest.example.com/', status: 200, body: manifestJson() }],
  });
  await add('manifest URL 404 → 本地兜底（configured=true）', {
    updateConfig: { ...BASE_CONFIG, manifest: 'https://manifest.example.com/update.json' },
    script: [{ prefix: 'https://manifest.example.com/', status: 404, body: '' }],
  });
  await add('manifest URL 抛错 → 本地兜底', {
    updateConfig: { ...BASE_CONFIG, manifest: 'https://manifest.example.com/update.json' },
    script: [
      {
        prefix: 'https://manifest.example.com/',
        throw: { message: 'getaddrinfo ENOTFOUND', code: 'ENOTFOUND' },
      },
    ],
  });
  await add('manifest 内容是非法 JSON → 本地兜底', {
    updateConfig: { ...BASE_CONFIG, manifest: 'https://manifest.example.com/update.json' },
    script: [{ prefix: 'https://manifest.example.com/', status: 200, body: '{oops' }],
  });
  // 本地路径要**相对化**再进 fixture：绝对路径含机器名与临时目录，
  // 换台机器就回放不了。录制时用真实的 `ztest/` 路径，落盘前把前缀换成占位符，
  // 回放侧按当前仓库根还原。
  await addLocalPathCase('manifest 指向本地文件', localManifestPath(), true);
  await addLocalPathCase('manifest 本地文件不存在 → 本地兜底', missingManifestPath(), false);

  // 按名字排序：fixture 与生成顺序无关。
  cases.sort((left, right) => (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
  return cases;
}

// ---------------------------------------------------------------------------
// 落盘 / 校验
// ---------------------------------------------------------------------------

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const cases = await buildCases();
  const text = cases.map((item) => JSON.stringify(item)).join('\n') + '\n';

  if (mode === 'write') {
    fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
    console.log(`写入 ${path.basename(FIXTURE_PATH)}：${cases.length} 条`);
    return;
  }
  const current = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
  if (current !== text) {
    console.error(`漂移：${path.basename(FIXTURE_PATH)} 与 JS 现状不一致（跑 --write 重录）`);
    process.exit(1);
  }
  console.log(`一致 ${path.basename(FIXTURE_PATH)}：${cases.length} 条`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
