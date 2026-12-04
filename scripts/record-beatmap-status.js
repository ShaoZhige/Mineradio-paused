#!/usr/bin/env node
/**
 * `server/server.js` 里 **`/api/beatmap/cache/status` 的应答映射**录制器。
 *
 * 对应 Rust：`crates/mineradio-core/src/beatmap_cache.rs` 的 `beat_cache_status_body`，
 * 回放见 `crates/mineradio-core/tests/beatmap_status_recorded.rs`。
 *
 * ## 为什么单独一个录制器（而不是并进 record-beatmap-handler.js）
 *
 * `beatCacheRootInfo()` 是**具名函数**，可以用 `extract-source-function.js` 切；
 * 但这条路由的映射是写在 `if (pn === '/api/beatmap/cache/status') { … }` 里的
 * **内联表达式**，没有名字可切。所以这里换一种切片手法：按 `if (pn === …)` 定位，
 * 用同一套花括号配平把整个块切出来，再把 `sendJSON` 换成捕获器去 eval。
 *
 * 这样被观测的值仍然是 **JS 自己算的**，而不是"照抄逻辑再复述一遍" —— 复述会
 * 把手抄时的笔误一起固化进 fixture。
 *
 * ## 为什么 fixture 里带 `platform`
 *
 * 与 `record-beatmap-handler.js` 同理：`path.resolve` / `path.parse` 平台相关，
 * 录 `win32` / `posix` 双份，同一份 fixture 在 Windows 开发机与 Ubuntu CI 上都成立。
 *
 * 🔴 不 require `server.js`（顶层 `refreshConfiguredCookieStores(true)` 会读凭据，
 * 开发版 `safeStorage` 解不开时会静默重建主密钥并覆盖，同目录全部凭据作废）。
 *
 * 用法：`node scripts/record-beatmap-status.js --write` / `--check`。
 */
const path = require('path');
const fs = require('fs');

const ROOT = path.join(__dirname, '..');
const FIXTURE_DIR = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures');
const SOURCE = path.join(ROOT, 'server', 'server.js');

const ROUTE = '/api/beatmap/cache/status';

/**
 * 按 `if (pn === '<route>') {` 定位并切出整个块的原文（含花括号）。
 *
 * 配平逻辑与 `scripts/lib/extract-source-function.js` 一致（要跳过字符串 / 注释 /
 * 正则字面量），但入口是 `if` 语句而不是 `function name(`。
 *
 * @param {string} source 完整源码
 * @param {string} route 路由路径
 * @returns {string} `if (…) { … }` 的原文
 */
function extractRouteBlock(source, route) {
  const marker = `if (pn === '${route}')`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到路由块 ${route}`);

  let index = source.indexOf('{', start);
  if (index < 0) throw new Error(`路由块 ${route} 没有花括号体`);
  let depth = 0;

  // 状态机：上一个有效 token 是否允许正则起始（`)` `]` 标识符 数字之后是除号）。
  const REGEX_AFTER_KEYWORDS = new Set([
    'return', 'typeof', 'instanceof', 'in', 'of', 'new', 'delete', 'void',
    'throw', 'case', 'do', 'else', 'yield', 'await',
  ]);
  let regexAllowed = true;
  let lastWord = '';

  while (index < source.length) {
    const ch = source[index];

    if (ch === '"' || ch === "'" || ch === '`') {
      const quote = ch;
      index += 1;
      while (index < source.length) {
        const inner = source[index];
        if (inner === '\\') { index += 2; continue; }
        if (inner === quote) { index += 1; break; }
        if (quote === '`' && inner === '$' && source[index + 1] === '{') {
          index += 2;
          let braces = 1;
          while (index < source.length && braces > 0) {
            if (source[index] === '\\') { index += 2; continue; }
            if (source[index] === '{') braces += 1;
            else if (source[index] === '}') braces -= 1;
            index += 1;
          }
          continue;
        }
        index += 1;
      }
      regexAllowed = false;
      lastWord = '';
      continue;
    }

    if (ch === '/' && source[index + 1] === '/') {
      const end = source.indexOf('\n', index);
      index = end < 0 ? source.length : end + 1;
      continue;
    }
    if (ch === '/' && source[index + 1] === '*') {
      const end = source.indexOf('*/', index + 2);
      index = end < 0 ? source.length : end + 2;
      continue;
    }

    if (ch === '/' && regexAllowed) {
      index += 1;
      let inClass = false;
      while (index < source.length) {
        const inner = source[index];
        if (inner === '\\') { index += 2; continue; }
        if (inner === '[') inClass = true;
        else if (inner === ']') inClass = false;
        else if (inner === '/' && !inClass) { index += 1; break; }
        else if (inner === '\n') break;
        index += 1;
      }
      while (index < source.length && /[a-z]/i.test(source[index])) index += 1;
      regexAllowed = false;
      lastWord = '';
      continue;
    }

    if (/[A-Za-z0-9_$]/.test(ch)) {
      let end = index;
      while (end < source.length && /[A-Za-z0-9_$]/.test(source[end])) end += 1;
      lastWord = source.slice(index, end);
      regexAllowed = REGEX_AFTER_KEYWORDS.has(lastWord);
      index = end;
      continue;
    }

    if (ch === '{') depth += 1;
    else if (ch === '}') {
      depth -= 1;
      if (depth === 0) return source.slice(start, index + 1);
    }

    if (ch === ')' || ch === ']') regexAllowed = false;
    else if (!/\s/.test(ch)) regexAllowed = true;
    if (!/\s/.test(ch)) lastWord = '';

    index += 1;
  }

  throw new Error(`路由块 ${route} 的花括号没配平`);
}

/**
 * 把切出来的 `if` 块变成一个可调用的探针。
 *
 * 块里用到的东西：`pn`（判等用）、`beatCacheRootInfo()`、`sendJSON(res, body, status?)`。
 * 前两个由外部提供受控版本；`sendJSON` 换成捕获器，拿到 JS 自己算出的 body。
 *
 * 🔴 块里有一句裸 `return;` —— 必须把块包进一层 IIFE，否则它会从 `new Function`
 * 造的工厂函数直接返回，捕获器永远拿不到东西。
 *
 * @param {string} block `if (…) { … }` 原文
 * @returns {(info: object) => {body: object, status: number|undefined}}
 */
function buildProbe(block) {
  // 形参在函数体内是 const 绑定，块里的 `sendJSON(res, …)` 会命中形参。
  const factory = new Function(
    'pn',
    'res',
    'beatCacheRootInfo',
    'sendJSON',
    `
    (function () {
      ${block}
    })();
    `,
  );
  return (info) => {
    let captured = null;
    const sendJSON = (_res, body, status) => { captured = { body, status }; };
    factory(ROUTE, {}, () => info, sendJSON);
    if (!captured) throw new Error('路由块没有调用 sendJSON');
    return captured;
  };
}

const source = fs.readFileSync(SOURCE, 'utf8');
const block = extractRouteBlock(source, ROUTE);
const probe = buildProbe(block);

// ================================================================ 输入样本
//
// `beatCacheRootInfo()` 的五个字段里，映射只读 `allowed` / `available` / `dir` / `drive`。
// 四个组合全录：allowed&&available（disk）、allowed&&!available（TARGET_DRIVE_UNAVAILABLE）、
// !allowed（C_DRIVE_DISABLED，available 两种都试，钉住 reason 优先于 available）。
//
// `dir` / `drive` 用真实形态（含 UNC 与 posix 空盘符），钉住"原样透传、不做归一化"。
const INFO_INPUTS = [
  { dir: 'E:\\proj\\userdata\\cache\\beatmaps', drive: 'E:', allowed: true, available: true },
  { dir: 'E:\\proj\\userdata\\cache\\beatmaps', drive: 'E:', allowed: true, available: false },
  { dir: 'C:\\Users\\shao\\beatmaps', drive: 'C:', allowed: false, available: false },
  // available 为 true 但 allowed 为 false：reason 必须仍是 C_DRIVE_DISABLED（优先级）。
  { dir: 'C:\\Users\\shao\\beatmaps', drive: 'C:', allowed: false, available: true },
  { dir: '\\\\srv\\share\\beatmaps', drive: '\\\\SRV\\SHARE', allowed: true, available: true },
  { dir: '\\\\srv\\share\\beatmaps', drive: '\\\\SRV\\SHARE', allowed: true, available: false },
  // posix：drive 是空串，reason 走 TARGET_DRIVE_UNAVAILABLE / ''，dir 原样带斜杠。
  { dir: '/home/shao/beatmaps', drive: '', allowed: true, available: true },
  { dir: '/home/shao/beatmaps', drive: '', allowed: true, available: false },
  // 相对路径与空 dir：钉住"不归一化、不兜底"。
  { dir: 'relative/beatmaps', drive: '', allowed: true, available: true },
  { dir: '', drive: '', allowed: false, available: false },
];

const cases = [];
for (const info of INFO_INPUTS) {
  // 两种 platform 都跑一遍：映射本身不碰 path，但 fixture 与 root-info 那份保持同构，
  // Rust 侧回放时也一律从 fixture 读 platform，不引入 cfg!(windows)。
  for (const platform of ['win32', 'posix']) {
    const { body, status } = probe({ ...info });
    cases.push({
      platform,
      info,
      // status 缺省（JS 的 sendJSON 第三参可省）记成 null，回放侧按 200 断言。
      status: status === undefined ? null : status,
      expect: body,
    });
  }
}

// ================================================================ 落盘 / 校验
const file = path.join(FIXTURE_DIR, 'beatmap-cache-status-cases.jsonl');
const lines = cases.map((item) => JSON.stringify(item));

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
    console.error(`${path.basename(file)} 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
    process.exit(1);
  }
  for (let index = 0; index < lines.length; index += 1) {
    if (existing[index] !== lines[index]) {
      console.error(
        `${path.basename(file)} 第 ${index + 1} 条不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`
      );
      process.exit(1);
    }
  }
  console.log(`${path.basename(file)} 一致（${lines.length} 条）`);
} else {
  fs.writeFileSync(file, `${lines.join('\n')}\n`, 'utf8');
  console.log(`${path.basename(file)} 已写入（${lines.length} 条）`);
}
