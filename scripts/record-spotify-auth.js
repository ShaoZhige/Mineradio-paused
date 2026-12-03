#!/usr/bin/env node
/**
 * `server/spotify-api.js` 的 **OAuth 配置 / 授权 URL / 令牌请求体 / 429 冷却状态机** 录制器。
 *
 * 仍然用源码注入法：把源码原样写进 `server/` 下的临时文件、末尾追加 `module.exports.__probe` 再
 * require。临时文件必须留在 `server/`，否则顶部的 `require('../desktop/credential-crypto')` 解析不到。
 *
 * 两处必须钉死的东西：
 *
 * 1. `Date.now` —— 冷却状态机用 `Date.now()` 算 `until`，录制时换成可控时钟，Rust 侧按 `now` 推进。
 *    覆写要放在 `loadProbe()` **之后**、用例之前：源码顶层不取时间，早覆写没有副作用。
 * 2. `getSpotifyOAuthConfig()` 读的是**真实文件**，所以每条配置用例都要把 `SPOTIFY_CONFIG_FILE`
 *    指向 `ztest/` 下的临时文件。🔴 临时文件里至少要有一个非空字段，否则 `readSpotifyFileConfig`
 *    会跳过它、回落到仓库根的 `.spotify-credentials.json` —— 那会碰到真实凭据。`assertFixtureFile`
 *    就是为这件事加的保险。
 *
 * `token_body` 在 JS 里没有独立函数（内联在 `requestSpotifyToken` 里），所以 probe 里放了一份
 * **逐字复刻**那两行的辅助函数：`Object.assign({ client_id }, params)` + `URLSearchParams`.toString()。
 *
 * 用法：`node scripts/record-spotify-auth.js --write` / `--check`。
 */
const fs = require('fs');
const path = require('path');

process.env.TZ = 'UTC';
// 顶层常量只读一次环境变量，先清掉，让默认值生效；后面每条用例自己设。
[
  'SPOTIFY_ACCOUNTS_BASE',
  'SPOTIFY_API_BASE',
  'SPOTIFY_CLIENT_ID',
  'MINERADIO_SPOTIFY_CLIENT_ID',
  'SPOTIFY_CLIENT_SECRET',
  'MINERADIO_SPOTIFY_CLIENT_SECRET',
  'SPOTIFY_REDIRECT_URI',
  'MINERADIO_SPOTIFY_REDIRECT_URI',
  'SPOTIFY_SCOPES',
  'SPOTIFY_SCOPE',
  'MINERADIO_SPOTIFY_SCOPES',
  'SPOTIFY_MARKET',
  'MINERADIO_SPOTIFY_MARKET',
  'SPOTIFY_CONFIG_FILE',
  'MINERADIO_SPOTIFY_CONFIG_FILE',
].forEach((key) => { delete process.env[key]; });

const ROOT = path.join(__dirname, '..');
const OUT = path.join(
  ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'spotify-auth-cases.jsonl',
);
const FIXTURE_CONFIG_FILE = path.join(ROOT, 'ztest', 'spotify-auth-config.json');
const FILE_PLACEHOLDER = '<config-file>';

function loadProbe() {
  const source = fs.readFileSync(path.join(ROOT, 'server', 'spotify-api.js'), 'utf8');
  const temp = path.join(ROOT, 'server', `.probe-spotify-auth-${process.pid}.js`);
  fs.writeFileSync(
    temp,
    `${source}
function __probeTokenBody(config, params) {
  if (!config || !config.clientId) {
    const err = new Error('SPOTIFY_CLIENT_ID_REQUIRED');
    err.code = 'SPOTIFY_CLIENT_ID_REQUIRED';
    err.missing = ['SPOTIFY_CLIENT_ID'];
    throw err;
  }
  return new URLSearchParams(Object.assign({ client_id: config.clientId }, params || {})).toString();
}
module.exports.__probe = {
  firstEnv,
  getSpotifyOAuthConfig,
  normalizeSpotifyFileConfig,
  buildSpotifyOAuthAuthorizeUrl,
  spotifyInvalidGrant,
  tokenBody: __probeTokenBody,
  resetSpotifyRateLimit,
  noteSpotifyUpstreamSuccess,
  noteSpotifyRateLimit,
  spotifyRateLimitSnapshot,
  spotifyRateLimitGate,
  spotifyRateLimitRemainingMs,
  spotifyRateLimitError,
  assertSpotifyUpstreamAllowed,
  spotifyRateLimitedError,
  spotifyTransientError,
  spotifyRetryAfterMs,
  getState: () => spotifyRateLimitState,
};
`,
    'utf8',
  );
  try {
    delete require.cache[temp];
    return require(temp).__probe;
  } finally {
    try {
      fs.unlinkSync(temp);
    } catch (error) {
      /* 临时文件删不掉也不该让录制失败 */
    }
  }
}

const probe = loadProbe();

// 可控时钟：所有用例都从 1_700_000_000_000 起算，差值才是我们要验的东西。
let clock = 1_700_000_000_000;
const realNow = Date.now;
Date.now = () => clock;

const cases = [];

function record(kind, note, args, invoke) {
  cases.push({ kind, note, args, expected: invoke() });
}

// ---------- 临时配置文件 ----------

function writeFixtureConfig(parsed) {
  fs.mkdirSync(path.dirname(FIXTURE_CONFIG_FILE), { recursive: true });
  fs.writeFileSync(FIXTURE_CONFIG_FILE, JSON.stringify(parsed), 'utf8');
  process.env.SPOTIFY_CONFIG_FILE = FIXTURE_CONFIG_FILE;
}

function clearEnv() {
  [
    'SPOTIFY_CLIENT_ID',
    'MINERADIO_SPOTIFY_CLIENT_ID',
    'SPOTIFY_CLIENT_SECRET',
    'MINERADIO_SPOTIFY_CLIENT_SECRET',
    'SPOTIFY_REDIRECT_URI',
    'MINERADIO_SPOTIFY_REDIRECT_URI',
    'SPOTIFY_SCOPES',
    'SPOTIFY_SCOPE',
    'MINERADIO_SPOTIFY_SCOPES',
    'SPOTIFY_MARKET',
    'MINERADIO_SPOTIFY_MARKET',
  ].forEach((key) => { delete process.env[key]; });
}

/** 🔴 保险：解析结果必须真的是临时文件，否则说明回落到了真实凭据文件。 */
function assertFixtureFile(config) {
  if (config.credentialsFile !== FIXTURE_CONFIG_FILE) {
    throw new Error(
      `配置用例读到了非临时文件：${config.credentialsFile}（临时文件可能是空字段被跳过了）`,
    );
  }
}

function withConfig(note, fileConfig, env, extra) {
  clearEnv();
  writeFixtureConfig(fileConfig);
  Object.entries(env || {}).forEach(([key, value]) => { process.env[key] = value; });
  const config = probe.getSpotifyOAuthConfig();
  assertFixtureFile(config);
  // `file` / `credentialsFile` 是绝对路径，跨机器不稳定，统一换成占位串。
  const normalized = Object.assign({}, config, { credentialsFile: FILE_PLACEHOLDER });
  const normalizedFile = probe.normalizeSpotifyFileConfig(fileConfig, FILE_PLACEHOLDER);
  record(
    'oauth-config',
    note,
    { env: env || {}, fileConfig: normalizedFile },
    () => normalized,
  );
  return normalized;
}

// ---------- OAuth 配置折叠 ----------

const CUSTOM_ID = 'myownclientid1234abcd';
const CUSTOM_REDIRECT = 'http://127.0.0.1:43879/callback';

// 每条用例的临时配置文件都必须带至少一个非空字段，否则会被 readSpotifyFileConfig 跳过。
withConfig('文件里的内置客户端', { spotify: { market: 'us' } }, {});
withConfig('自定义 Client ID + 自己的回调', {
  spotify: { clientId: CUSTOM_ID, redirectUri: CUSTOM_REDIRECT, scopes: ['user-top-read'], market: 'gb' },
}, {});
withConfig('自定义 Client ID + 内置回调 = 旧配置回退', {
  spotify: { clientId: CUSTOM_ID, redirectUri: 'http://127.0.0.1:5588/login' },
}, {});
withConfig('自定义 Client ID 无回调 = 旧配置回退', {
  spotify: { clientId: CUSTOM_ID },
}, {});
withConfig('env 全量覆盖文件', {
  spotify: { clientId: CUSTOM_ID, redirectUri: CUSTOM_REDIRECT, market: 'gb' },
}, {
  SPOTIFY_CLIENT_ID: 'envclientid1234567890',
  SPOTIFY_REDIRECT_URI: 'http://127.0.0.1:5588/login',
  SPOTIFY_MARKET: 'jp',
  SPOTIFY_SCOPES: 'streaming  user-read-email,user-read-email',
});
withConfig('env 只给 scope，默认合并', {
  spotify: { market: 'us' },
}, { SPOTIFY_SCOPES: 'streaming' });
withConfig('无效 Client ID 太短', {
  spotify: { clientId: 'short', redirectUri: CUSTOM_REDIRECT },
}, {});
withConfig('回调不是本机 HTTP', {
  spotify: { clientId: CUSTOM_ID, redirectUri: 'https://example.com/login' },
}, {});
withConfig('配置文件顶层直接给字段（无 spotify 块）', {
  clientId: CUSTOM_ID,
  redirect_uri: CUSTOM_REDIRECT,
  country: 'de',
}, {});
withConfig('env secret 单独存在', {
  spotify: { market: 'us' },
}, { SPOTIFY_CLIENT_SECRET: 'topsecret' });

// ---------- firstEnv ----------

[
  ['压空白后为空', { A: '   ' }],
  ['取第二个非空', { A: '  ', B: '  hello \n world ' }],
  ['都不存在', {}],
].forEach(([note, env]) => {
  ['A', 'B', 'C'].forEach((key) => { delete process.env[key]; });
  Object.entries(env).forEach(([key, value]) => { process.env[key] = value; });
  const keys = ['A', 'B', 'C'];
  record('first-env', note, { env, keys }, () => probe.firstEnv(keys));
  ['A', 'B', 'C'].forEach((key) => { delete process.env[key]; });
});

// ---------- 授权 URL ----------

/**
 * 用「临时配置文件 + env」造出真实 config，再把**同一份** config 作为 args 记下来 ——
 * 这样 Rust 侧拿到的入参与 JS 侧实际用的是同一个对象。
 */
function recordAuthorize(note, fileConfig, env, options) {
  clearEnv();
  writeFixtureConfig(fileConfig);
  Object.entries(env).forEach(([key, value]) => { process.env[key] = value; });
  const built = probe.getSpotifyOAuthConfig();
  assertFixtureFile(built);
  const config = Object.assign({}, built, { credentialsFile: FILE_PLACEHOLDER });
  const expected = (() => {
    try {
      return { ok: true, url: probe.buildSpotifyOAuthAuthorizeUrl(options) };
    } catch (err) {
      return { ok: false, code: err.code || '', missing: err.missing || [] };
    }
  })();
  record('authorize-url', note, { accountsBase: 'https://accounts.spotify.com', config, options }, () => expected);
}

const DEFAULT_SCOPES = [
  'user-read-private',
  'playlist-read-private',
  'playlist-read-collaborative',
  'user-library-read',
  'user-library-modify',
  'user-top-read',
  'playlist-modify-private',
  'playlist-modify-public',
];

recordAuthorize('最小授权地址', {
  spotify: { clientId: '65b708073fc0480ea92a077233ca87bd', scopes: DEFAULT_SCOPES },
}, {}, { codeChallenge: 'abc123' });
recordAuthorize('带 state 与 showDialog', {
  spotify: { clientId: '65b708073fc0480ea92a077233ca87bd' },
}, {}, { codeChallenge: 'abc123', state: 42, showDialog: true });
recordAuthorize('覆盖回调与 scope', {
  spotify: { clientId: '65b708073fc0480ea92a077233ca87bd' },
}, {}, { codeChallenge: 'xyz', redirectUri: CUSTOM_REDIRECT, scope: 'streaming user-read-email' });
recordAuthorize('scope 含中文与符号', {
  spotify: { clientId: '65b708073fc0480ea92a077233ca87bd' },
}, {}, { codeChallenge: 'a b&c=d', scope: '读 歌单&more' });
recordAuthorize('未配置', {
  spotify: { clientId: 'short', redirectUri: CUSTOM_REDIRECT },
}, {}, { codeChallenge: 'abc' });
recordAuthorize('缺 PKCE', {
  spotify: { clientId: '65b708073fc0480ea92a077233ca87bd' },
}, {}, {});

// ---------- 令牌请求体 ----------

function recordTokenBody(note, config, params) {
  record('token-body', note, { config, params }, () => {
    try {
      return { ok: true, body: probe.tokenBody(config, params) };
    } catch (err) {
      return { ok: false, code: err.code || '', missing: err.missing || [] };
    }
  });
}

recordTokenBody('授权码兑换', { clientId: 'abc' }, {
  grant_type: 'authorization_code',
  code: 'a b~c',
  redirect_uri: 'http://127.0.0.1:5588/login',
  code_verifier: 'v1',
});
recordTokenBody('刷新令牌', { clientId: 'abc' }, {
  grant_type: 'refresh_token',
  refresh_token: 'r1',
});
recordTokenBody('bodyParams 覆盖 client_id', { clientId: 'abc' }, {
  client_id: 'zzz',
  grant_type: 'client_credentials',
});
recordTokenBody('特殊值 String()', { clientId: 'abc' }, {
  flag: true,
  count: 12.5,
  nothing: null,
  list: ['a', 'b'],
});
recordTokenBody('缺 clientId', { clientId: '' }, { grant_type: 'refresh_token' });

// ---------- invalid_grant / expires_in ----------

[
  ['精确匹配', { body: '{"error":"invalid_grant"}' }],
  ['大小写不敏感', { body: '{"error":"INVALID_GRANT"}' }],
  ['别的错误', { body: '{"error":"invalid_client"}' }],
  ['正文不是 JSON', { body: 'oops' }],
  ['没有正文', {}],
].forEach(([note, err]) => {
  record('invalid-grant', note, { err }, () => probe.spotifyInvalidGrant(err));
});

[
  ['正常值', { expires_in: 3600 }],
  ['低于一分钟取 60', { expires_in: 5 }],
  ['缺字段取 3600', {}],
  ['字符串数字', { expires_in: '7200' }],
].forEach(([note, json]) => {
  record('token-expires-in', note, { json }, () => Math.max(60, Number(json.expires_in) || 3600));
});

// ---------- 限流状态机 ----------

function resetClock() {
  clock = 1_700_000_000_000;
  probe.resetSpotifyRateLimit();
}

/**
 * `Error` 的 `message` 不是可枚举属性，`JSON.stringify` 会丢掉它；这里显式摊平成
 * 普通对象，让 fixture 里也带上 message（宿主拿这份 Value 构造 Error 时要用）。
 */
function normalizeError(err) {
  return {
    code: err.code,
    statusCode: err.statusCode,
    rateLimited: err.rateLimited,
    retryAfterMs: err.retryAfterMs,
    body: err.body,
    message: err.message,
  };
}

/**
 * steps: [{ op, now, err, partnerUsable }]
 * 每条 step 的输出都录下来，最后再录一次状态本体。
 */
function recordRateLimit(note, steps) {
  resetClock();
  const outputs = steps.map((step) => {
    if (typeof step.now === 'number') clock = step.now;
    switch (step.op) {
      case 'note-rate-limit':
        return probe.noteSpotifyRateLimit(step.err);
      case 'success':
        probe.noteSpotifyUpstreamSuccess();
        return { ok: true };
      case 'snapshot':
        return probe.spotifyRateLimitSnapshot();
      case 'gate':
        return probe.spotifyRateLimitGate(Boolean(step.partnerUsable));
      case 'remaining':
        return probe.spotifyRateLimitRemainingMs();
      case 'error':
        return normalizeError(probe.spotifyRateLimitError());
      case 'assert':
        try {
          probe.assertSpotifyUpstreamAllowed();
          return { allowed: true };
        } catch (err) {
          return { allowed: false, error: normalizeError(err) };
        }
      default:
        throw new Error(`未知 step: ${step.op}`);
    }
  });
  const state = probe.getState();
  record('rate-limit', note, { base: 1_700_000_000_000, steps }, () => ({
    outputs,
    state: {
      until: state.until,
      seconds: state.seconds,
      message: state.message,
      strikes: state.strikes,
    },
  }));
}

const T = 1_700_000_000_000;
const rate429 = { statusCode: 429, retryAfter: '0', body: '' };
const rate429Long = { statusCode: 429, retryAfter: '30', body: '' };
const quotaErr = {
  statusCode: 403,
  body: '{"error":{"status":403,"message":"quota","reason":"QUOTA_EXCEEDED"}}',
};

recordRateLimit('首次 429 走 20 秒下限', [
  { op: 'note-rate-limit', err: rate429, now: T },
  { op: 'snapshot', now: T },
  { op: 'remaining', now: T + 5000 },
  { op: 'snapshot', now: T + 21000 },
]);

recordRateLimit('连续 429 翻倍 30/60/120', [
  { op: 'note-rate-limit', err: rate429Long, now: T },
  { op: 'note-rate-limit', err: rate429Long, now: T + 30000 },
  { op: 'note-rate-limit', err: rate429Long, now: T + 90000 },
]);

recordRateLimit('QUOTA_EXCEEDED 直接半小时', [
  { op: 'note-rate-limit', err: quotaErr, now: T },
  { op: 'snapshot', now: T },
]);

recordRateLimit('非 429 不动状态', [
  { op: 'note-rate-limit', err: { statusCode: 500, body: '' }, now: T },
  { op: 'snapshot', now: T },
]);

recordRateLimit('成功后清零', [
  { op: 'note-rate-limit', err: rate429Long, now: T },
  { op: 'success', now: T + 1000 },
  { op: 'snapshot', now: T + 1000 },
]);

recordRateLimit('gate 在 pathfinder 可用时不看冷却', [
  { op: 'note-rate-limit', err: rate429Long, now: T },
  // `spotifyRateLimitGate()` 自己调 `spotifyPartnerUsable()`，那个函数不可注入，
  // 真实状态恒为 true。所以这里只录「可用」这一支，`false` 分支由 Rust 单测守。
  { op: 'gate', partnerUsable: true, now: T + 1000 },
]);

recordRateLimit('错误对象形状与 assert', [
  { op: 'note-rate-limit', err: { statusCode: 429, retryAfter: '4', body: '' }, now: T },
  { op: 'error', now: T },
  { op: 'assert', now: T },
  { op: 'assert', now: T + 10000 },
]);

// 纯判定函数
[
  ['rateLimited 标记', { rateLimited: true }],
  ['429 状态码', { statusCode: 429 }],
  ['403 不算', { statusCode: 403 }],
  ['null', null],
].forEach(([note, err]) => {
  record('is-rate-limited', note, { err }, () => probe.spotifyRateLimitedError(err));
});

[
  ['503', { statusCode: 503 }],
  ['ETIMEDOUT', { code: 'ETIMEDOUT' }],
  ['message 里带 ECONNRESET', { message: 'read ECONNRESET' }],
  ['404', { statusCode: 404 }],
].forEach(([note, err]) => {
  record('is-transient', note, { err }, () => probe.spotifyTransientError(err));
});

[
  ['两位数秒', { retryAfter: '12' }],
  ['小数秒', { retryAfter: '1.5' }],
  ['负数', { retryAfter: '-3' }],
  ['非数字', { retryAfter: 'soon' }],
  ['没有字段', {}],
].forEach(([note, err]) => {
  record('retry-after-ms', note, { err }, () => probe.spotifyRetryAfterMs(err));
});

// ---------- 写盘 / 比对 ----------

const lines = cases.map((item) => JSON.stringify(item));

function readExisting() {
  try {
    return fs.readFileSync(OUT, 'utf8');
  } catch (error) {
    return '';
  }
}

if (process.argv.includes('--check')) {
  const existing = readExisting().split('\n').filter(Boolean);
  if (existing.length !== lines.length) {
    console.error(`spotify-auth fixture 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
    process.exit(1);
  }
  for (let index = 0; index < lines.length; index += 1) {
    if (existing[index] !== lines[index]) {
      console.error(`spotify-auth fixture 第 ${index + 1} 条不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`);
      process.exit(1);
    }
  }
  console.log(`spotify-auth fixture 一致（${lines.length} 条）`);
} else {
  fs.writeFileSync(OUT, `${lines.join('\n')}\n`, 'utf8');
  console.log(`spotify-auth fixture 已写入（${lines.length} 条）`);
}

Date.now = realNow;
// 临时配置文件不留在工作区：`--check` 与 `--write` 都一样。
try {
  fs.unlinkSync(FIXTURE_CONFIG_FILE);
} catch (error) {
  /* 已经不存在也无所谓 */
}
