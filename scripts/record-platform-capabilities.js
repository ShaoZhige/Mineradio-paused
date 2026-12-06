#!/usr/bin/env node
/**
 * 录制 `/api/platform/capabilities` 的能力表，产出回放 fixture。
 *
 * 路由本体（`server.js:4913`）是一张几乎全静态的表，唯一动态项是汽水那四个布尔：
 *
 *     likeWrite: qishuiCookieHasLogin(qishuiCookie)
 *
 * 所以这里钉两件事：
 *
 * 1. **表的形状与全部字段值逐字一致** —— 前端拿它决定哪些按钮可见，少一个字段
 *    就会让某个平台的功能凭空消失。
 * 2. **汽水那四位随 cookie 变化** —— 用不同 cookie 各跑一遍。
 *
 * 两段 JS 都从原文切，不手抄：
 * - 路由块：`if (pn === '/api/platform/capabilities') {` → `    return;\n  }\n`
 * - 判定函数 `qishuiCookieHasLogin`：从 `server/qishui-api.js` 按函数名切
 *
 * 用法：
 *   node scripts/record-platform-capabilities.js --write
 *   node scripts/record-platform-capabilities.js --check
 */

const fs = require('fs');
const path = require('path');
const { extractSourceFunction } = require('./lib/extract-source-function');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'platform-capabilities-cases.jsonl',
);
const SERVER = path.join(REPO_ROOT, 'server', 'server.js');
const QISHUI = path.join(REPO_ROOT, 'server', 'qishui-api.js');

const ROUTE = '/api/platform/capabilities';

/** 按锚点切出路由块原文。收尾标记是 4 空格缩进的 `return;` + 2 空格的收花括号。 */
function extractRoute(source, routePath) {
  const marker = `if (pn === '${routePath}') {`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到路由块 ${routePath}`);
  const endMarker = '\n    return;\n  }\n';
  const end = source.indexOf(endMarker, start);
  if (end < 0) throw new Error(`路由块 ${routePath} 没有预期收尾`);
  return source.slice(start, end + endMarker.length);
}

const routeBody = extractRoute(fs.readFileSync(SERVER, 'utf8'), ROUTE);

const PREAMBLE = `
let qishuiCookie = '';

let __response = null;

function __reset(cfg) {
  qishuiCookie = cfg.qishuiCookie || '';
  __response = null;
}

function __takeResponse() { return __response; }

async function __route(pathAndQuery) {
  const url = new URL('http://127.0.0.1' + pathAndQuery);
  const pn = url.pathname;
  const res = {};
  const sendJSON = (target, data, status) => { __response = { status: status || 200, body: data }; };

${routeBody}

  return null;
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const qishuiSource = fs.readFileSync(QISHUI, 'utf8');
  const hasLogin = extractSourceFunction(qishuiSource, 'qishuiCookieHasLogin');
  const temp = path.join(ZTEST, `.probe-platform-capabilities-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { __reset, __takeResponse, __route });\n`;
  fs.writeFileSync(temp, `${PREAMBLE}\n\n${hasLogin}\n\n${tail}`, 'utf8');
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
// case 构造
// ---------------------------------------------------------------------------

/**
 * 汽水 cookie 的边界全在 `has_login_cookie` 的正则里：
 * `/(?:^|;\s*)(sessionid|sessionid_ss|sid_guard|sid_tt|uid_tt|uid_tt_ss)=/i`
 * —— 注意它只要求「键 + 等号」，值可以为空；键必须在串首或 `;` 之后。
 */
const cases = [
  { name: '无任何 cookie', qishuiCookie: '' },
  { name: '汽水已登录（sessionid）', qishuiCookie: 'sessionid=abc123; other=1' },
  { name: '汽水已登录（uid_tt）', qishuiCookie: 'foo=1; uid_tt=xyz' },
  { name: '汽水键存在但值为空（仍算已登录）', qishuiCookie: 'sessionid=' },
  { name: '值里含 sessionid 但不是键（不算）', qishuiCookie: 'x=sessionid=abc' },
  { name: '只有下划线前缀相似的键（不算）', qishuiCookie: 'my_sessionid=abc' },
  { name: '大小写混合（正则带 i）', qishuiCookie: 'SessionID=abc' },
  { name: '多条 cookie 里的 sid_guard', qishuiCookie: 'a=1; b=2; sid_guard=zzz; c=3' },
  { name: '分号后带空格', qishuiCookie: 'a=1;  uid_tt_ss=abc' },
  { name: '只有无关 cookie', qishuiCookie: 'theme=dark; locale=zh-CN' },
];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe();
  const recorded = [];

  for (const item of cases) {
    probe.__reset({ qishuiCookie: item.qishuiCookie });
    await probe.__route(ROUTE);
    const result = probe.__takeResponse();
    recorded.push({
      kind: 'platform_capabilities',
      name: item.name,
      qishuiCookie: item.qishuiCookie,
      result,
      // 原始序列化文本：`serde_json::Value` 的比较**不看键顺序**，但前端若遍历键
      // 就吃得着这个顺序。Rust 侧拿 `to_string` 与它逐字节比，顺序才真被钉住。
      bodyText: JSON.stringify(result.body),
    });
  }

  const text = recorded.map((item) => JSON.stringify(item)).join('\n') + '\n';

  if (mode === 'write') {
    fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
    process.stdout.write(`写入 ${path.basename(FIXTURE_PATH)}：${recorded.length} 条\n`);
    return;
  }
  const current = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
  if (current !== text) {
    process.stderr.write(
      `漂移：${path.basename(FIXTURE_PATH)} 与 JS 现状不一致（跑 --write 重录）\n`,
    );
    process.exit(1);
  }
  process.stdout.write(`一致 ${path.basename(FIXTURE_PATH)}：${recorded.length} 条\n`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
