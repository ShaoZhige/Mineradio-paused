#!/usr/bin/env node
/**
 * 录制汽水**本地状态层**（`getQishuiStatus` / `clearQishuiAccessToken`）的应答。
 *
 * 与 QQ / 酷狗的录制不同，这里不需要切函数也不需要换桩：`getQishuiStatus` 与
 * `clearQishuiAccessToken` 都在 `server/qishui-api.js` 的 `module.exports` 里，
 * 直接 require 真模块按用例设环境变量就能跑。
 *
 * 因此 fixture 记录的是**两边共享的输入**（cookie 文本 + 由应答反推出的依赖）与
 * JS 的应答。Rust 侧 `qishui_status::get_status` 拿同一份依赖喂进去，逐字段比对。
 *
 * 依赖为什么要从应答反推：`qishuiAccessToken` / `qishuiAccessTokenInfo` 没有导出，
 * 而它们读的是环境变量 + token 文件（加密信封）。那几个字段在应答里都有
 * （`tokenConfigured` / `tokenFile` / `tokenSource` / `oauth*` / `signatureBridge`），
 * 反推出来的就是"宿主本应喂给纯逻辑层的那份状态"—— 解析归宿主，拼装归 core。
 *
 * 用法：
 *   node scripts/record-qishui-status.js --write
 *   node scripts/record-qishui-status.js --check
 */

const fs = require('fs');
const os = require('os');
const path = require('path');

const REPO_ROOT = path.resolve(__dirname, '..');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'qishui-status-cases.jsonl',
);

// 有一半环境变量是**每次调用**重读的（`qishuiTokenFile()` / `qishuiAccessTokenInfo()` /
// `getQishuiOAuthConfig()`），另一半是**模块加载时**定死的常量（`QISHUI_PUBLIC_ENABLED`）。
// 后者决定了不能只 require 一次 —— 每条用例都得清掉缓存重新 require，并且**先设环境变量**。
// 这样两份语义都按用例生效，不必在文档里背哪几个是常量。
const MODULE_PATH = path.join(REPO_ROOT, 'server', 'qishui-api.js');

function loadApi() {
  // 依赖图也必须一起清：`credential-crypto` / `qishui-client-bridge` 会缓存状态。
  for (const key of Object.keys(require.cache)) {
    if (key.startsWith(path.join(REPO_ROOT, 'server')) || key.startsWith(path.join(REPO_ROOT, 'desktop'))) {
      delete require.cache[key];
    }
  }
  return require(MODULE_PATH);
}

const ENV_KEYS = [
  'QISHUI_ACCESS_TOKEN',
  'DOUYIN_ACCESS_TOKEN',
  'DOUYIN_OPEN_ACCESS_TOKEN',
  'QISHUI_TOKEN_FILE',
  'QISHUI_PUBLIC_ENABLED',
  'QISHUI_OAUTH_CLIENT_KEY',
  'QISHUI_CLIENT_KEY',
  'DOUYIN_CLIENT_KEY',
  'QISHUI_OAUTH_CLIENT_SECRET',
  'QISHUI_CLIENT_SECRET',
  'DOUYIN_CLIENT_SECRET',
  'QISHUI_OAUTH_REDIRECT_URI',
  'QISHUI_REDIRECT_URI',
  'DOUYIN_REDIRECT_URI',
  'QISHUI_OAUTH_SCOPE',
  'DOUYIN_OAUTH_SCOPE',
];

const TMP_DIR = fs.mkdtempSync(path.join(os.tmpdir(), 'mr-qishui-status-'));

function clearEnv() {
  for (const key of ENV_KEYS) delete process.env[key];
}

/** 用例里的 `__TOKEN_FILE__` 是标记：写一个明文 token 文件并把 env 指过去。 */
function applyEnv(env) {
  clearEnv();
  for (const [key, value] of Object.entries(env || {})) {
    if (key === '__TOKEN_FILE__') {
      const file = path.join(TMP_DIR, `token-${Math.random().toString(36).slice(2)}`);
      fs.writeFileSync(file, value, 'utf8');
      process.env.QISHUI_TOKEN_FILE = file;
      continue;
    }
    process.env[key] = value;
  }
}

const CASES = [
  {
    name: 'empty-cookie-no-token',
    note: '什么都没配：`configured` 为假，但公开搜索默认开着（QISHUI_PUBLIC_ENABLED 未设）',
    cookie: '',
    env: {},
  },
  {
    name: 'empty-sessionid-counts-as-login',
    note: 'api 层的正则只看键名：`sessionid=` 空值也算登录（qr 层不算，两边必须分开）',
    cookie: 'sessionid=',
    env: {},
  },
  {
    name: 'passport-full',
    note: '抖音 passport 会话：uid_tt 优先做 userId，哈希成 web: 前缀',
    cookie: 'sessionid=abc123; uid_tt=u123456; sid_guard=guard',
    env: {},
  },
  {
    name: 'uid-tt-ss-only',
    note: 'uid_tt 缺席时退到 uid_tt_ss',
    cookie: 'uid_tt_ss=u999888',
    env: {},
  },
  {
    name: 'dirty-cookie-header',
    note: '用户从 DevTools 粘的整段头（带 Path/Domain/HttpOnly）也要归一再判定',
    cookie: 'Cookie: sessionid=abc\nPath=/\nDomain=.douyin.com\nHttpOnly\nSecure',
    env: {},
  },
  {
    name: 'token-from-env',
    note: '旧版开放平台令牌走环境变量：目录能力开、账号仍未登录',
    cookie: '',
    env: { QISHUI_ACCESS_TOKEN: 'tok_env_1234567890' },
  },
  {
    name: 'token-from-file-plaintext',
    note: '令牌落在文件里（明文；加密信封由宿主的凭据层处理）',
    cookie: '',
    env: { __TOKEN_FILE__: 'tok_file_1234567890' },
  },
  {
    name: 'token-plus-passport',
    note: '令牌与 passport 会话同时存在：`loggedIn` 只看 passport',
    cookie: 'sessionid=s1; uid_tt=u1',
    env: { QISHUI_ACCESS_TOKEN: 'tok_both_1234567890' },
  },
  {
    name: 'public-search-off',
    note: '`QISHUI_PUBLIC_ENABLED=0`：未登录时连公开搜索都关掉，文案换成另一条',
    cookie: '',
    env: { QISHUI_PUBLIC_ENABLED: '0' },
  },
  {
    name: 'oauth-configured',
    note: 'OAuth 三件套齐了：`oauthConfigured` 与 `capabilities.webOAuth` 同时翻真',
    cookie: '',
    env: {
      QISHUI_OAUTH_CLIENT_KEY: 'client-key',
      QISHUI_OAUTH_CLIENT_SECRET: 'client-secret',
      QISHUI_OAUTH_REDIRECT_URI: 'https://example.test/qishui/callback',
    },
  },
  {
    name: 'logout-with-token',
    note: '登出：删掉令牌文件后返回空状态 + `ok: true`',
    cookie: '',
    env: { __TOKEN_FILE__: 'tok_logout_1234567890' },
    logout: true,
  },
  {
    name: 'logout-empty',
    note: '本来就没登录时登出：幂等',
    cookie: '',
    env: {},
    logout: true,
  },
];

/** 从应答反推 `StatusDeps`：这些就是宿主本应喂给纯逻辑层的状态。 */
function depsFromStatus(status, env) {
  return {
    token: status.tokenConfigured ? '<normalized-token>' : '',
    tokenFile: status.tokenFile,
    tokenSource: status.tokenSource,
    oauthConfigured: status.oauthConfigured,
    oauthMissing: status.oauthMissing,
    oauthScope: status.oauthScope,
    oauthConfigSource: status.oauthConfigSource,
    signatureBridge: status.signatureBridge,
    publicEnabled: (env && env.QISHUI_PUBLIC_ENABLED) !== '0',
  };
}

/**
 * 本机绝对路径不许进 fixture。
 *
 * `signatureBridge` 里三个路径字段在"装了汽水客户端"的机器上会变成真路径，
 * 一旦录进仓库就是泄漏。录到非空值直接停，让人先决定要不要换台机器录。
 */
function assertNoLocalPaths(status, name) {
  const bridge = status.signatureBridge || {};
  for (const key of ['clientDir', 'executable', 'nativeDir']) {
    if (bridge[key]) {
      throw new Error(
        `用例 ${name} 的 signatureBridge.${key} 是本机绝对路径（${bridge[key]}），不能进 fixture。\n` +
          '请在没有安装汽水客户端的机器上重录，或先手工把该字段抹空并在这里写清原因。',
      );
    }
  }
}

function runCase(testCase) {
  applyEnv(testCase.env);
  const api = loadApi();
  let payload;
  if (testCase.logout) {
    // `clearQishuiAccessToken()` 返回 `{ ...getQishuiStatus(), ok: true }`（删完令牌之后）。
    payload = api.clearQishuiAccessToken();
    assertNoLocalPaths(payload, testCase.name);
    return {
      name: testCase.name,
      note: testCase.note,
      kind: 'logout',
      cookie: testCase.cookie,
      deps: depsFromStatus(payload, testCase.env),
      status: payload,
    };
  }
  const status = api.getQishuiStatus(testCase.cookie);
  assertNoLocalPaths(status, testCase.name);
  return {
    name: testCase.name,
    note: testCase.note,
    kind: 'status',
    cookie: testCase.cookie,
    deps: depsFromStatus(status, testCase.env),
    status,
  };
}

function collect() {
  return CASES.map(runCase).map((item) => {
    // 环境变量与临时文件路径都不该进 fixture：`deps` 里只留状态本身。
    // `tokenFile` 是 token 文件的绝对路径（随机器变），回放只比"是不是空"以外的语义，
    // 所以这里抹成固定占位符。
    item.deps.tokenFile = item.deps.tokenFile ? '<token-file>' : '';
    item.status.tokenFile = item.status.tokenFile ? '<token-file>' : '';
    delete item.status.signatureBridge.authorizedAt;
    delete item.status.signatureBridge.authorizedDeviceId;
    return item;
  });
}

function main() {
  const mode = process.argv[2];
  const cases = collect();
  const text = cases.map((item) => JSON.stringify(item)).join('\n') + '\n';

  if (mode === '--write') {
    fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
    console.log(`写入 ${cases.length} 条 → ${path.relative(REPO_ROOT, FIXTURE_PATH)}`);
    return;
  }
  if (mode === '--check') {
    const existing = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
    if (existing !== text) {
      console.error('汽水状态 fixture 与 JS 行为不一致，跑 --write 重录后检查差异。');
      process.exitCode = 1;
      return;
    }
    console.log(`汽水状态 fixture 一致（${cases.length} 条）`);
    return;
  }
  console.error('用法：node scripts/record-qishui-status.js [--write|--check]');
  process.exitCode = 2;
}

try {
  main();
} finally {
  clearEnv();
  fs.rmSync(TMP_DIR, { recursive: true, force: true });
}
