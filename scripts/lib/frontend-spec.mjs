// 前端静态守卫（scripts/frontend-guard.mjs）与度量（scripts/frontend-metrics.mjs）共用的扫描器。
// 零依赖、只读 public/ 下的源码文本，不执行任何前端代码。
//
// 注意：这些扫描器面向仓库现有的 classic script 风格（顶层声明顶格书写、模块清单是字符串数组），
// 不是通用 JS/HTML 解析器；遇到无法识别的写法宁可报错/跳过，也不猜。
import fs from 'node:fs';
import path from 'node:path';

/** 7 个语言包，顺序与 public/js/core/i18n.js 的 SUPPORTED_LANGS 一致。 */
export const LOCALE_LANGS = ['zh_cn', 'zh_tw', 'zh_hk', 'en_us', 'es_es', 'ja_jp', 'ru_ru'];

/**
 * ESM 叶子模块目录（相对仓库根）。这些目录下的 .js 必须是 ES module：
 * 有 export、不直接写 window、 import 带 .js 且目标存在（规则在 frontend-guard.mjs）。
 */
export const ESM_DIR_ROOTS = ['public/js/core', 'public/js/store', 'public/js/ui', 'public/js/features'];

// 行内 on* 处理器里出现但不是「项目全局函数」的标识符：JS 关键字 + 浏览器内置全局。
export const HANDLER_KEYWORDS = new Set([
  'if', 'else', 'for', 'while', 'do', 'switch', 'case', 'default', 'break', 'continue',
  'return', 'function', 'var', 'let', 'const', 'new', 'delete', 'typeof', 'void', 'in',
  'of', 'instanceof', 'try', 'catch', 'finally', 'throw', 'this', 'class', 'async',
  'await', 'yield', 'true', 'false', 'null', 'undefined',
]);

export const HANDLER_GLOBAL_BUILTINS = new Set([
  'window', 'document', 'event', 'console', 'navigator', 'location', 'history',
  'Math', 'JSON', 'Date', 'Number', 'String', 'Boolean', 'Array', 'Object', 'RegExp',
  'Error', 'Promise', 'Map', 'Set', 'Symbol', 'parseInt', 'parseFloat', 'isNaN',
  'encodeURIComponent', 'decodeURIComponent', 'escape', 'unescape',
  'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval',
  'requestAnimationFrame', 'cancelAnimationFrame', 'alert', 'confirm', 'prompt',
]);

const IDENT_START = /[A-Za-z_$]/;
const IDENT_PART = /[\w$]/;

// 行尾出现这些字符时，顶层 var 语句在换行后仍在继续（初始化表达式还没结束）。
const CONTINUATION_END = new Set([
  '+', '-', '*', '/', '%', '&', '|', '^', '!', '?', ':', '=', '<', '>', '.', '~',
]);

/** 生成「字符位置 → 行号（1 起）」查询函数。 */
function makeLineLocator(source) {
  const starts = [0];
  for (let i = 0; i < source.length; i += 1) {
    if (source[i] === '\n') starts.push(i + 1);
  }
  return (pos) => {
    let lo = 0;
    let hi = starts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (starts[mid] <= pos) lo = mid;
      else hi = mid - 1;
    }
    return lo + 1;
  };
}

function skipLineComment(source, pos) {
  const end = source.indexOf('\n', pos);
  return end === -1 ? source.length : end;
}

function skipBlockComment(source, pos) {
  const end = source.indexOf('*/', pos + 2);
  return end === -1 ? source.length : end + 2;
}

/** 从引号位置读一个字面量，返回 { value, next }。模板字符串按整段跳过（不展开 ${}）。 */
function readQuoted(source, pos) {
  const quote = source[pos];
  let i = pos + 1;
  let value = '';
  while (i < source.length) {
    const ch = source[i];
    if (ch === '\\') {
      if (i + 1 < source.length) value += source[i + 1];
      i += 2;
      continue;
    }
    if (ch === quote) return { value, next: i + 1 };
    value += ch;
    i += 1;
  }
  return { value, next: source.length };
}

/** 从 `/` 位置跳过正则字面量（含字符类与转义）；找不到闭合斜杠时只前进 1 个字符。 */
function skipRegexLiteral(source, pos) {
  let i = pos + 1;
  let inClass = false;
  while (i < source.length) {
    const ch = source[i];
    if (ch === '\n') return pos + 1;
    if (ch === '\\') {
      i += 2;
      continue;
    }
    if (inClass) {
      if (ch === ']') inClass = false;
    } else if (ch === '[') {
      inClass = true;
    } else if (ch === '/') {
      i += 1;
      while (i < source.length && /[a-z]/i.test(source[i])) i += 1;
      return i;
    }
    i += 1;
  }
  return pos + 1;
}

/**
 * 扫描 `const <name> = [ ... ]` 字符串数组，返回 [{ value, line }]；找不到声明返回 null。
 * 会跳过注释与其它引号形式；只收数组第一层的字面量。
 */
export function scanStringArray(source, declarationName) {
  const re = new RegExp('\\b(?:const|let|var)\\s+' + declarationName + '\\s*=\\s*\\[');
  const match = re.exec(source);
  if (!match) return null;
  const lineOf = makeLineLocator(source);
  let i = match.index + match[0].length;
  let depth = 1;
  const items = [];
  while (i < source.length && depth > 0) {
    const ch = source[i];
    if (ch === '/' && source[i + 1] === '/') {
      i = skipLineComment(source, i);
      continue;
    }
    if (ch === '/' && source[i + 1] === '*') {
      i = skipBlockComment(source, i);
      continue;
    }
    if (ch === "'" || ch === '"' || ch === '`') {
      const at = i;
      const literal = readQuoted(source, i);
      if (depth === 1) items.push({ value: literal.value, line: lineOf(at) });
      i = literal.next;
      continue;
    }
    if (ch === '[') depth += 1;
    else if (ch === ']') depth -= 1;
    i += 1;
  }
  if (depth !== 0) throw new Error('unterminated string array: ' + declarationName);
  return items;
}

/** 读取 `public/js/index-loader.js` 里的 eager / lazy 清单。 */
export function loadModuleManifest(root) {
  const loaderPath = path.join(root, 'public', 'js', 'index-loader.js');
  const source = fs.readFileSync(loaderPath, 'utf8');
  const eager = scanStringArray(source, 'modulePaths');
  const lazy = scanStringArray(source, 'lazyModulePaths');
  if (!eager) throw new Error('modulePaths array not found in ' + loaderPath);
  return { loaderPath, source, eager, lazy: lazy || [] };
}

function skipSpaces(source, pos) {
  let i = pos;
  while (i < source.length && (source[i] === ' ' || source[i] === '\t' || source[i] === '\r')) i += 1;
  return i;
}

function skipSpacesAndComments(source, pos) {
  let i = pos;
  while (i < source.length) {
    const ch = source[i];
    if (ch === ' ' || ch === '\t' || ch === '\r' || ch === '\n') {
      i += 1;
      continue;
    }
    if (ch === '/' && source[i + 1] === '/') {
      i = skipLineComment(source, i);
      continue;
    }
    if (ch === '/' && source[i + 1] === '*') {
      i = skipBlockComment(source, i);
      continue;
    }
    break;
  }
  return i;
}

function readIdentifier(source, pos) {
  let i = skipSpacesAndComments(source, pos);
  if (i >= source.length || !IDENT_START.test(source[i])) return null;
  const nameStart = i;
  i += 1;
  while (i < source.length && IDENT_PART.test(source[i])) i += 1;
  return { name: source.slice(nameStart, i), at: nameStart, next: i };
}

/**
 * 把注释与字符串/模板/正则字面量的内容替换成空格（保留换行与长度），
 * 让后续按行扫描不会被注释里的 `var x` 或模板里的 HTML 误导。行号与偏移不变。
 */
function maskLiteralsAndComments(source) {
  const out = source.split('');
  const n = source.length;
  const mask = (from, to) => {
    for (let k = from; k < to && k < n; k += 1) {
      if (out[k] !== '\n') out[k] = ' ';
    }
  };
  let i = 0;
  let lastSignificant = '';
  while (i < n) {
    const ch = source[i];
    if (ch === '/' && source[i + 1] === '/') {
      const end = skipLineComment(source, i);
      mask(i, end);
      i = end;
      continue;
    }
    if (ch === '/' && source[i + 1] === '*') {
      const end = skipBlockComment(source, i);
      mask(i, end);
      i = end;
      continue;
    }
    if (ch === "'" || ch === '"' || ch === '`') {
      const literal = readQuoted(source, i);
      mask(i + 1, literal.next - 1);
      i = literal.next;
      lastSignificant = 'x';
      continue;
    }
    if (ch === '/' && (lastSignificant === '' || '=(:,![&|?+-*%~^<>;'.includes(lastSignificant))) {
      const end = skipRegexLiteral(source, i);
      if (end > i + 1) {
        mask(i + 1, end);
        i = end;
        lastSignificant = 'x';
        continue;
      }
    }
    if (ch !== ' ' && ch !== '\t' && ch !== '\r' && ch !== '\n') lastSignificant = ch;
    i += 1;
  }
  return out.join('');
}

/**
 * 从 `var|let|const` 关键字位置起解析一条顶层声明语句里的全部声明名
 * （`var a = 1, b = f(x), c;` → a/b/c），跨行也覆盖。入参是已遮蔽字面量/注释的文本。
 */
function parseTopLevelVarStatement(masked, keywordEnd, lineOf) {
  const names = [];
  const first = readIdentifier(masked, keywordEnd);
  if (!first) return { names, end: keywordEnd };
  names.push({ name: first.name, line: lineOf(first.at) });

  let pos = first.next;
  let depth = 0;
  let lastSignificant = '';
  while (pos < masked.length) {
    const ch = masked[pos];
    if (ch === '\n') {
      if (depth === 0) {
        const look = skipSpaces(masked, pos + 1);
        if (masked[look] === ',') {
          const id = readIdentifier(masked, look + 1);
          if (id) {
            names.push({ name: id.name, line: lineOf(id.at) });
            pos = id.next;
            lastSignificant = '';
            continue;
          }
        }
        if (!CONTINUATION_END.has(lastSignificant)) break;
      }
      pos += 1;
      continue;
    }
    if (depth === 0 && ch === ',') {
      const id = readIdentifier(masked, pos + 1);
      if (id) {
        names.push({ name: id.name, line: lineOf(id.at) });
        pos = id.next;
        lastSignificant = '';
        continue;
      }
    }
    if (depth === 0 && ch === ';') {
      pos += 1;
      break;
    }
    if (ch === '(' || ch === '[' || ch === '{') depth += 1;
    else if (ch === ')' || ch === ']' || ch === '}') {
      if (depth > 0) depth -= 1;
    }
    if (ch !== ' ' && ch !== '\t' && ch !== '\r') lastSignificant = ch;
    pos += 1;
  }
  return { names, end: pos };
}

/**
 * 扫描 classic script 的**顶层**声明（只看顶格行）：
 *   - `function name(...)` / `async function name(...)`（含 `function*`）
 *   - `class Name`
 *   - `var|let|const` 语句里的每个声明名（含同一语句里的后续声明名）
 * 返回 [{ name, kind: 'function'|'class'|'var'|'let'|'const', line }]。
 */
export function scanTopLevelDeclarations(source) {
  const masked = maskLiteralsAndComments(source);
  const lineOf = makeLineLocator(source);
  const out = [];
  let pos = 0;
  while (pos < masked.length) {
    const lineEnd = masked.indexOf('\n', pos);
    const line = masked.slice(pos, lineEnd === -1 ? masked.length : lineEnd);
    const fnMatch = /^(?:async\s+)?function\s*\*?\s*([A-Za-z_$][\w$]*)\s*\(/.exec(line);
    if (fnMatch) {
      out.push({ name: fnMatch[1], kind: 'function', line: lineOf(pos) });
    } else {
      const classMatch = /^class\s+([A-Za-z_$][\w$]*)\b/.exec(line);
      if (classMatch) {
        out.push({ name: classMatch[1], kind: 'class', line: lineOf(pos) });
      } else {
        const varMatch = /^(var|let|const)\s+/.exec(line);
        if (varMatch) {
          const parsed = parseTopLevelVarStatement(masked, pos + varMatch[0].length, lineOf);
          for (const entry of parsed.names) {
            out.push({ name: entry.name, kind: varMatch[1], line: entry.line });
          }
          const nextNewline = masked.indexOf('\n', parsed.end);
          pos = nextNewline === -1 ? masked.length : nextNewline + 1;
          continue;
        }
      }
    }
    if (lineEnd === -1) break;
    pos = lineEnd + 1;
  }
  return out;
}

/**
 * 扫描脚本里对全局对象的显式赋值：`window.X =` / `root.X =` / `globalThis.X =` / `self.X =`。
 * 用于确认 index.html 的内联 on* 处理器有对应实现；不参与顶层重名判断。
 */
export function scanGlobalExports(source) {
  const lineOf = makeLineLocator(source);
  const out = [];
  const re = /\b(?:window|globalThis|self|root)\.([A-Za-z_$][\w$]*)\s*=(?!=)/g;
  let match;
  while ((match = re.exec(source))) {
    out.push({ name: match[1], line: lineOf(match.index) });
  }
  return out;
}

/**
 * 去掉 `//` 与 `/* *\/` 注释，保留字符串内容（用于读 ESM 的 import 说明符）。
 * 单/双引号与模板串内不当作注释；不解析正则字面量（ESM 模块里极少，误判只会体现在
 * 守卫报出的 import 路径错误上，不会静默放过）。
 */
export function stripComments(source) {
  let out = '';
  let i = 0;
  const n = source.length;
  let quote = '';
  while (i < n) {
    const ch = source[i];
    if (quote) {
      out += ch;
      if (ch === '\\' && i + 1 < n) {
        out += source[i + 1];
        i += 2;
        continue;
      }
      if (ch === quote) quote = '';
      i += 1;
      continue;
    }
    if (ch === "'" || ch === '"' || ch === '`') {
      quote = ch;
      out += ch;
      i += 1;
      continue;
    }
    if (ch === '/' && source[i + 1] === '/') {
      const end = skipLineComment(source, i);
      i = end;
      continue;
    }
    if (ch === '/' && source[i + 1] === '*') {
      i = skipBlockComment(source, i);
      out += ' ';
      continue;
    }
    out += ch;
    i += 1;
  }
  return out;
}

/** 收集 ES module 的静态 import / `export ... from` 说明符（`import('./x.js')` 也算）。 */
export function scanEsmImports(source) {
  const stripped = stripComments(source);
  const out = [];
  const re = /\b(?:import|export)\s+(?:[^;'"]*?\bfrom\s+)?['"]([^'"]+)['"]/g;
  let match;
  while ((match = re.exec(stripped))) out.push({ specifier: match[1], line: source.slice(0, match.index).split('\n').length });
  return out;
}

/** 读取 `public/index.html` 里所有 `on*=` 内联属性。返回 [{ attr, code, line }]。 */
export function scanInlineHandlers(html) {
  const lineOf = makeLineLocator(html);
  const out = [];
  const re = /\s(on[a-z]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/gi;
  let match;
  while ((match = re.exec(html))) {
    out.push({
      attr: match[1].toLowerCase(),
      code: match[2] !== undefined ? match[2] : match[3],
      line: lineOf(match.index),
    });
  }
  return out;
}

/**
 * 从一段内联处理器代码里提取「被当作全局函数调用」的标识符。
 * 去掉字符串字面量、跳过方法调用（`obj.foo()` 的 foo）与关键字/内置全局。
 */
export function extractHandlerCalls(code) {
  const stripped = code
    .replace(/'(?:\\.|[^'\\])*'/g, "''")
    .replace(/"(?:\\.|[^"\\])*"/g, '""')
    .replace(/`(?:\\.|[^`\\])*`/g, '``');
  const names = new Set();
  const re = /(^|[^.\w$])([A-Za-z_$][\w$]*)\s*\(/g;
  let match;
  while ((match = re.exec(stripped))) {
    const name = match[2];
    if (HANDLER_KEYWORDS.has(name) || HANDLER_GLOBAL_BUILTINS.has(name)) continue;
    names.add(name);
  }
  return [...names];
}

/** 读取 7 份语言包，返回 [{ lang, data?, keys?, emptyKeys?, error? }]。 */
export function loadLocales(root) {
  const dir = path.join(root, 'public', 'locales');
  return LOCALE_LANGS.map((lang) => {
    const file = path.join(dir, lang + '.json');
    if (!fs.existsSync(file)) return { lang, error: 'missing file' };
    let data;
    try {
      data = JSON.parse(fs.readFileSync(file, 'utf8'));
    } catch (err) {
      return { lang, error: 'invalid JSON: ' + err.message };
    }
    if (!data || typeof data !== 'object' || Array.isArray(data)) {
      return { lang, error: 'top level is not an object' };
    }
    const keys = Object.keys(data);
    const emptyKeys = [];
    const nonStringKeys = [];
    for (const key of keys) {
      if (typeof data[key] !== 'string') nonStringKeys.push(key);
      else if (data[key] === '') emptyKeys.push(key);
    }
    return { lang, data, keys, emptyKeys, nonStringKeys };
  });
}

/** 递归列出目录下的 .js 文件（返回相对于 root 的 posix 路径，按字典序）。 */
export function listJsFiles(root, relativeDir) {
  const base = path.join(root, relativeDir);
  if (!fs.existsSync(base)) return [];
  const out = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile() && entry.name.endsWith('.js')) {
        out.push(path.relative(root, full).split(path.sep).join('/'));
      }
    }
  };
  walk(base);
  return out.sort();
}

/** 顶层声明 + 全局导出 + 行数在一次读取里算完，供守卫与度量复用。 */
export function scanPublicTree(root) {
  const manifest = loadModuleManifest(root);
  const diskModules = listJsFiles(root, 'public/js/modules');
  const diskRootScripts = fs
    .readdirSync(path.join(root, 'public'), { withFileTypes: true })
    .filter((e) => e.isFile() && e.name.endsWith('.js'))
    .map((e) => 'public/' + e.name)
    .sort();

  const files = new Map(); // 相对路径（public/ 起）→ 扫描结果
  const scanOne = (relPath, kind) => {
    const full = path.join(root, relPath);
    const source = fs.readFileSync(full, 'utf8');
    files.set(relPath, {
      relPath,
      kind,
      source,
      lines: source.split(/\r?\n/).length,
      declarations: scanTopLevelDeclarations(source),
      globalExports: scanGlobalExports(source),
    });
  };
  for (const rel of diskModules) scanOne(rel, 'module');
  for (const rel of diskRootScripts) scanOne(rel, 'root-preset');
  // ESM 叶子模块（js/core、js/features/**…）：单独一张表。它们的顶层声明是模块作用域的，
  // 不参与上面的 classic 全局重名判断，也不进 index-loader 清单；规则见 frontend-guard.mjs。
  const esmFiles = new Map();
  for (const dir of ESM_DIR_ROOTS) {
    for (const rel of listJsFiles(root, dir)) {
      const source = fs.readFileSync(path.join(root, rel), 'utf8');
      esmFiles.set(rel, {
        relPath: rel,
        kind: 'esm',
        source,
        lines: source.split(/\r?\n/).length,
        imports: scanEsmImports(source),
        hasExport: /(^|\n)\s*export\s/.test(stripComments(source)),
        declarations: scanTopLevelDeclarations(source),
        globalExports: scanGlobalExports(source),
      });
    }
  }
  // js/legacy/*.js：classic 与 ESM 混放（bridge.js / legacy-loader.js 是 ESM，boot-hooks.js
  // 等仍是 classic），所以不对它们套 ESM 规则，只收集 `window.X =` 供内联处理器可达性判断。
  const legacyFiles = new Map();
  for (const rel of listJsFiles(root, 'public/js/legacy')) {
    const source = fs.readFileSync(path.join(root, rel), 'utf8');
    legacyFiles.set(rel, {
      relPath: rel,
      kind: 'legacy',
      source,
      lines: source.split(/\r?\n/).length,
      globalExports: scanGlobalExports(source),
    });
  }
  // loader 本身不是模块，但它里面的懒加载桩会往 window 上挂入口，内联事件解析时也算数。
  const loaderSource = manifest.source;

  return {
    manifest,
    loaderPath: manifest.loaderPath,
    diskModules,
    diskRootScripts,
    files,
    esmFiles,
    legacyFiles,
    loaderSource,
  };
}
