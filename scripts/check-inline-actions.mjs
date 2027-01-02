#!/usr/bin/env node
// 内联事件守卫 / 转换器 —— 去 CSP `script-src 'unsafe-inline'` 的配套件。
//
// 背景见 public/js/legacy/inline-actions.js 头注释。本脚本做三件事：
//   1. `node scripts/check-inline-actions.mjs --apply`
//      把 index.html 与 public/js/**/*.js（vendor 除外）里的
//      `on(click|change|input|keydown|error)="..."` 一次性改写成 `data-on-*="..."`。
//      这是历史一次性动作；转换完成后不再需要。
//   2. 静态校验（默认模式，CI 每次跑）：
//      a. 不允许再出现任何 `on<name>="..."` 内联事件属性（vendor/ 除外）——
//         改回来会让 CSP 收紧后的界面静默失效；
//      b. 收集所有 `data-on-*` 属性值，做运行时形态归一（`' + x + '` 插值 → 字面量、
//         `\'` 转义还原）后，用 inline-actions.js 的解析器逐条解析，一条失败即红。
//   3. 统计输出各文件条数，方便人审。
//
// 解析器从 inline-actions.js 加载：文件是浏览器 IIFE，这里用 vm 给最小 stub 跑起来，
// 拿 `window.__mineradioInlineActions.parse`。校验与运行时永远用的是同一份解析器，
// 不会出现「守卫认为能解析、运行时解析不了」的漂移。

import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const PUBLIC = path.join(ROOT, 'public');
const DISPATCHER = path.join(PUBLIC, 'js', 'legacy', 'inline-actions.js');

// 这些文件不参与扫描/转换：vendor 是第三方；分发器自身不含内联事件属性。
const SKIP_DIRS = new Set(['vendor', 'node_modules']);

const ANY_ONATTR_RE = /[^-\w]on[a-z]+="/;
const DATA_ON_ATTR_RE = /data-on-(?:click|change|input|keydown|error|mousemove|mouseleave)="([^"]*)"/g;

function listFiles(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      out.push(...listFiles(path.join(dir, entry.name)));
    } else if (entry.isFile()
      && (entry.name.endsWith('.html') || entry.name.endsWith('.js')
        // 语言包的值里嵌着整段 HTML 模板（按钮/片段），同样是内联事件的藏身处：
        // 漏掉它们时代码里的 fallback 已改成 data-on-*，运行时却被文案覆盖回 onclick，
        // 点上去被 CSP `script-src-attr` 静默拦截。
        || (entry.name.endsWith('.json') && path.basename(path.dirname(path.join(dir, entry.name))) === 'locales'))) {
      out.push(path.join(dir, entry.name));
    }
  }
  return out;
}

/** 把语言包 JSON 里所有字符串值（按键路径定位）摊平，供与源码同一套断言使用。 */
function collectJsonStrings(node, keyPath, out) {
  if (typeof node === 'string') {
    out.push({ path: keyPath, value: node });
  } else if (Array.isArray(node)) {
    node.forEach((item, i) => collectJsonStrings(item, `${keyPath}[${i}]`, out));
  } else if (node && typeof node === 'object') {
    for (const [key, value] of Object.entries(node)) {
      collectJsonStrings(value, keyPath ? `${keyPath}.${key}` : key, out);
    }
  }
}

function rel(p) { return path.relative(PUBLIC, p).replaceAll('\\', '/'); }

function loadParser() {
  const src = fs.readFileSync(DISPATCHER, 'utf8');
  const sandboxWindow = { addEventListener() {} };
  const sandbox = {
    window: sandboxWindow,
    document: { addEventListener() {} },
    console: { error() {}, warn() {} },
    Map,
    Set,
  };
  sandboxWindow.window = sandboxWindow;
  vm.createContext(sandbox);
  vm.runInContext(src, sandbox, { filename: 'inline-actions.js' });
  const api = sandboxWindow.__mineradioInlineActions;
  if (!api || typeof api.parse !== 'function') {
    throw new Error('inline-actions.js 没有暴露 __mineradioInlineActions.parse，stub 环境跑挂了');
  }
  return api.parse;
}

/**
 * 把 JS 模板拼接形态还原成运行时形态，好让静态解析覆盖动态属性值。
 * 分四步，逐步升级，每一步都只为「能解析」，不为「语义精确」：
 *   1. `' + i + '` 这类**简单插值**（纯标识符）→ `'0'`；
 *   2. 剩余**跨串拼接**（文案键自带 HTML 闭合片段的模板，如 pshell_down_button）：
 *      把 `' + ...代码... + '` 整段折叠成 `'0'`；
 *   3. 折叠后残留的 HTML 片段（如 `</button>`）从第一个 `<` 处截断；
 *   4. 括号配平：补上缺失的 `)`。
 * `\'` 转义在开头统一还原。
 */
function normalizeForParse(value) {
  let s = value.replace(/\\(['"])/g, '$1');
  s = s.replace(/'\s*\+\s*[\w$.]+\s*\+\s*'/g, "'0'");
  if (/'\s*\+|\+\s*'/.test(s)) {
    let prev;
    do {
      prev = s;
      s = s.replace(/'\s*\+[\s\S]*?\+\s*'/g, "'0'");
    } while (s !== prev && (/'\s*\+|\+\s*'/.test(s)));
  }
  const lt = s.indexOf('<');
  if (lt >= 0) s = s.slice(0, lt);
  let depth = 0;
  for (const ch of s) { if (ch === '(') depth++; else if (ch === ')') depth--; }
  if (depth > 0) s += ')'.repeat(depth);
  return s;
}

function fail(msg) {
  console.error(msg);
  process.exitCode = 1;
}

const apply = process.argv.includes('--apply');
const files = listFiles(PUBLIC).filter((f) => rel(f) !== 'js/legacy/inline-actions.js');
const parse = loadParser();

if (apply) {
  // 纯 token 重命名，不消费属性值：跨行/跨串模板（文案键自带 HTML 闭合法）里
  // 第二个 onclick= 也要被重命名，且不会误吞后续属性。可重复执行（幂等）。
  const RENAME_RE = /\bon(click|change|input|keydown|error|mousemove|mouseleave)=/g;
  let changed = 0;
  for (const file of files) {
    const before = fs.readFileSync(file, 'utf8');
    const after = before.replace(RENAME_RE, 'data-on-$1=');
    if (after !== before) {
      fs.writeFileSync(file, after);
      changed++;
      console.log(`转换 ${rel(file)}`);
    }
  }
  console.log(`--apply 完成：改写 ${changed} 个文件。请人工核对 diff 后再跑默认校验。`);
  process.exit(process.exitCode || 0);
}

// ── 校验模式 ──────────────────────────────────────────────────────────────────
let totalAttrs = 0;
let parseFailures = 0;
const byFile = [];

for (const file of files) {
  const text = fs.readFileSync(file, 'utf8');
  const r = rel(file);

  // 语言包：逐条字符串值走与源码相同的检查，报错时带上哪个键。
  let texts = [{ label: r, value: text }];
  if (file.endsWith('.json')) {
    texts = [];
    collectJsonStrings(JSON.parse(text), '', texts);
    texts = texts.map(({ path: key, value }) => ({ label: `${r} [${key}]`, value }));
  }

  let fileAttrs = 0;
  for (const { label, value } of texts) {
    // a. 任何残留 on*=" 都算违规（含不在支持清单里的事件名）。
    //    先剥掉 data-on-* 再探测，避免误报。
    const stripped = value.replace(/data-on-[a-z]+="/g, 'data-x="');
    if (ANY_ONATTR_RE.test(stripped)) {
      fail(`${label} 残留内联事件属性（on*=），CSP 收紧后会静默失效`);
    }

    // b. data-on-* 值逐条解析。
    const values = [...value.matchAll(DATA_ON_ATTR_RE)].map((m) => m[1]);
    fileAttrs += values.length;
    for (const raw of values) {
      totalAttrs++;
      const sample = normalizeForParse(raw);
      try {
        parse(sample);
      } catch (err) {
        parseFailures++;
        fail(`${label} 无法解析的 data-on-* 值: ${JSON.stringify(raw)}\n  归一样本: ${JSON.stringify(sample)}\n  ${err.message}`);
      }
    }
  }
  if (fileAttrs) byFile.push(`${r}: ${fileAttrs}`);
}

console.log(`内联事件守卫：${files.length} 个文件，${totalAttrs} 条 data-on-* 属性，解析失败 ${parseFailures} 条`);
if (byFile.length) console.log('  ' + byFile.join('\n  '));
if (parseFailures === 0 && process.exitCode !== 1) console.log('通过');
