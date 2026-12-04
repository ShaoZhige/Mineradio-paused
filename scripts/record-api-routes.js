#!/usr/bin/env node
/**
 * `server.js` **路由表**与**登录彩蛋门**的录制器。
 *
 * 为什么要单独录一张表：`server.js` 的分发是一条约 2,400 行的 `if` 链，
 * 「一共有哪 125 条 `/api`」「哪 14 条校验 HTTP 方法」「方法不符时回什么」这三件事
 * 只能靠在链里数，改一行就可能悄悄多/少一条。录成数据以后，Rust 侧的路由表
 * 与它逐条对齐，`npm run apiroutes:check` 一红就说明两边握手不上。
 *
 * 两块：
 *
 * 1. **路由表**：把 `http.createServer` 之后的分发链按顶层 `\n  if (` 切开，
 *    每个分支里收集 `pn === '…'` 字面量、`req.method !== '…'` 守卫、以及 405 的
 *    应答体（用 `new Function` 求值 —— 那几行都是纯字面量对象，求值才是逐字节真实）。
 * 2. **彩蛋门**（`loginEasterEggGateUnlocked`）：切函数 + 替身 `fs`，把
 *    「门文件内容 → 是否放行」这条四与判定录下来。门文件路径为空时恒 `true`，
 *    这一条要用第二个探针（常量换成空串）单独录。
 *
 * 🔴 不能 `require('server.js')`：第 419 行 `refreshConfiguredCookieStores(true)`
 * 会读 cookie，Windows 上走 `safeStorage`，开发版解不开会静默重建主密钥覆盖真凭据。
 *
 * 用法：`node scripts/record-api-routes.js --write` / `--check`。
 */
const path = require('path');
const fs = require('fs');

process.env.TZ = 'UTC';

const ROOT = path.join(__dirname, '..');
const { loadProbe } = require('./lib/extract-source-function');

const SOURCE = path.join(ROOT, 'server', 'server.js');
const OUT = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures', 'api-routes.json');

const text = fs.readFileSync(SOURCE, 'utf8');

// ================================================================ 路由表
const HANDLER_ANCHOR = 'const server = http.createServer(';
const handlerStart = text.indexOf(HANDLER_ANCHOR);
if (handlerStart < 0) throw new Error('找不到 http.createServer 分发链');
const handler = text.slice(handlerStart);

/** 顶层分支：每段以 `\n  if (` 开头（更深缩进的 `if` 属于分支内部）。 */
const chunks = [];
{
  const marker = '\n  if (';
  let cursor = handler.indexOf(marker);
  while (cursor >= 0) {
    const next = handler.indexOf(marker, cursor + marker.length);
    chunks.push(handler.slice(cursor, next < 0 ? handler.length : next));
    cursor = next;
  }
}

/** 405 应答体是纯字面量对象，求值比正则抓更可靠（键序、布尔、嵌套都对）。 */
function evalLiteral(source) {
  try {
    // eslint-disable-next-line no-new-func
    return new Function(`return (${source});`)();
  } catch (error) {
    throw new Error(`405 应答体不是纯字面量，求值失败：${source} —— ${error.message}`);
  }
}

const routes = [];
const seen = new Set();
let guardCount = 0;

chunks.forEach((chunk) => {
  const paths = [];
  const pathPattern = /pn === '([^']*)'/g;
  let match = pathPattern.exec(chunk);
  while (match) {
    paths.push(match[1]);
    match = pathPattern.exec(chunk);
  }
  if (!paths.length) return;

  // 分支内部的方法守卫。一个分支最多一个（127 条里只有 14 条校验方法）。
  const guardPattern = /req\.method !== '([A-Z]+)'/;
  const guard = guardPattern.exec(chunk);
  let guardBody = null;
  let guardStatus = null;
  if (guard) {
    guardCount += 1;
    const after = chunk.slice(guard.index);
    const call = after.indexOf('sendJSON(res, ');
    if (call < 0) throw new Error(`${paths[0]} 有方法守卫但没有 sendJSON`);
    const tail = after.slice(call + 'sendJSON(res, '.length);
    const statusAt = tail.indexOf(', 405)');
    if (statusAt < 0) throw new Error(`${paths[0]} 的 405 分支不是字面量 405`);
    guardBody = evalLiteral(tail.slice(0, statusAt).trim());
    guardStatus = 405;
  }

  paths.forEach((routePath) => {
    if (seen.has(routePath)) throw new Error(`路由重复：${routePath}`);
    seen.add(routePath);
    routes.push({
      path: routePath,
      guard: guard ? guard[1] : null,
      guardStatus,
      guardBody,
    });
  });
});

routes.sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));

// ================================================================ 彩蛋门
function extractConst(name) {
  const start = text.indexOf(`const ${name} = `);
  if (start < 0) throw new Error(`找不到常量 ${name}`);
  const end = text.indexOf('\n', start);
  return text.slice(start, end).trim();
}

const protectedBlock = (() => {
  const start = text.indexOf('const LOGIN_EASTER_EGG_PROTECTED_ROUTES = new Set([');
  if (start < 0) throw new Error('找不到彩蛋保护路由集合');
  const end = text.indexOf(']);', start);
  return text.slice(start, end);
})();
const easterEggProtected = (protectedBlock.match(/'([^']+)'/g) || []).map((item) =>
  item.slice(1, -1),
);

const GATE_VERSION_LINE = extractConst('LOGIN_EASTER_EGG_GATE_VERSION');
const GATE_FILE_LINE = extractConst('LOGIN_EASTER_EGG_GATE_FILE');
const defaultGateVersion = /'([^']*)'\)?;?$/.exec(GATE_VERSION_LINE)[1];
const defaultGateEnv = /process\.env\.([A-Z_]+)/.exec(GATE_FILE_LINE)[1];

/** 第二/三参数之外的模块级依赖由 preamble 给，`fs` 用替身以便换门文件内容。 */
function gateProbe(gateFile) {
  return loadProbe(
    SOURCE,
    ['loginEasterEggGateUnlocked'],
    path.join(ROOT, 'ztest'),
    `
let __gateText = null;
let __gateThrow = false;
const fs = {
  readFileSync() {
    if (__gateThrow) throw new Error('EACCES');
    return __gateText;
  },
};
${gateFile ? `const LOGIN_EASTER_EGG_GATE_FILE = ${JSON.stringify(gateFile)};` : 'const LOGIN_EASTER_EGG_GATE_FILE = \'\';'}
const LOGIN_EASTER_EGG_GATE_VERSION = ${JSON.stringify(defaultGateVersion)};
Object.assign(module.exports, {
  __setGate: (value, shouldThrow) => { __gateText = value; __gateThrow = !!shouldThrow; },
});
`,
  );
}

const wiredGate = gateProbe('/probe/gate.json');
const unwiredGate = gateProbe('');

const gateCases = [
  ['四个条件全对', JSON.stringify({
    gateVersion: defaultGateVersion,
    cookieResetVersion: defaultGateVersion,
    resetComplete: true,
    unlocked: true,
  })],
  ['gateVersion 版本不符', JSON.stringify({
    gateVersion: 'old',
    cookieResetVersion: defaultGateVersion,
    resetComplete: true,
    unlocked: true,
  })],
  ['cookieResetVersion 不符', JSON.stringify({
    gateVersion: defaultGateVersion,
    cookieResetVersion: 'old',
    resetComplete: true,
    unlocked: true,
  })],
  ['resetComplete 不是 true', JSON.stringify({
    gateVersion: defaultGateVersion,
    cookieResetVersion: defaultGateVersion,
    resetComplete: 'true',
    unlocked: true,
  })],
  ['unlocked 为 false', JSON.stringify({
    gateVersion: defaultGateVersion,
    cookieResetVersion: defaultGateVersion,
    resetComplete: true,
    unlocked: false,
  })],
  // 严格相等：`'yes'` 是真值但不是 `true`。宽松真值判断会在这里翻车。
  ['unlocked 是真值但非 true', JSON.stringify({
    gateVersion: defaultGateVersion,
    cookieResetVersion: defaultGateVersion,
    resetComplete: true,
    unlocked: 'yes',
  })],
  ['resetComplete 是数字 1', JSON.stringify({
    gateVersion: defaultGateVersion,
    cookieResetVersion: defaultGateVersion,
    resetComplete: 1,
    unlocked: true,
  })],
  ['空对象', '{}'],
  ['JSON 是字符串', '"x"'],
  ['JSON 是数字', '42'],
  ['JSON 是 null', 'null'],
  ['空文本', ''],
  ['非法 JSON', '{'],
];

const gateRecords = [];
gateCases.forEach(([note, body]) => {
  gateRecords.push({
    kind: 'gate',
    note,
    args: ['/probe/gate.json', body],
    expected: (() => {
      wiredGate.__setGate(body, false);
      return wiredGate.loginEasterEggGateUnlocked();
    })(),
  });
});
gateRecords.push({
  kind: 'gate',
  note: '读文件抛异常',
  args: ['/probe/gate.json', JSON.stringify({
    gateVersion: defaultGateVersion,
    cookieResetVersion: defaultGateVersion,
    resetComplete: true,
    unlocked: true,
  })],
  expected: (() => {
    wiredGate.__setGate('', true);
    return wiredGate.loginEasterEggGateUnlocked();
  })(),
});
gateRecords.push({
  kind: 'gate',
  note: '门文件路径未配置（恒放行）',
  args: ['', '{bad json'],
  expected: unwiredGate.loginEasterEggGateUnlocked(),
});

// ================================================================ 落盘
const payload = {
  source: 'server/server.js',
  handlerAnchor: HANDLER_ANCHOR,
  routeCount: routes.length,
  guardCount,
  gateVersionDefault: defaultGateVersion,
  gateFileEnv: defaultGateEnv,
  easterEggProtected,
  routes,
  gateCases: gateRecords,
};

const serialized = `${JSON.stringify(payload, null, 2)}\n`;

if (process.argv.includes('--check')) {
  const existing = (() => {
    try {
      return fs.readFileSync(OUT, 'utf8');
    } catch (error) {
      return '';
    }
  })();
  if (existing !== serialized) {
    console.error('api-routes.json 与当前 server.js 不一致，请跑 `npm run apiroutes:record`');
    const a = existing.split('\n');
    const b = serialized.split('\n');
    for (let index = 0; index < Math.max(a.length, b.length); index += 1) {
      if (a[index] !== b[index]) {
        console.error(`  第 ${index + 1} 行：\n    现有 ${a[index]}\n    应为 ${b[index]}`);
        break;
      }
    }
    process.exit(1);
  }
  console.log(`api-routes.json 一致（${routes.length} 条路由 / ${guardCount} 条方法守卫）`);
} else {
  fs.writeFileSync(OUT, serialized, 'utf8');
  console.log(
    `api-routes.json 已写入（${routes.length} 条路由 / ${guardCount} 条方法守卫 / `
    + `${easterEggProtected.length} 条彩蛋保护 / ${gateRecords.length} 条门用例）`,
  );
}
