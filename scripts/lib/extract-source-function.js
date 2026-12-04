#!/usr/bin/env node
/**
 * 从一份 JS 源码里按函数名**切片**出函数原文。
 *
 * 存在的理由：`server/server.js` 顶层第 419 行会 `refreshConfiguredCookieStores(true)`，
 * 读四份 cookie 时在 Windows 上走 `safeStorage` —— 开发版解不开会静默重建主密钥并覆盖，
 * 同目录所有已登录凭据当场作废（2026-11-19 真踩过）。所以**绝不能 require 它**，
 * 只能把需要的函数原文抠出来拼成一个独立模块。
 *
 * 抠原文就得配平花括号，而配平就得正确跳过字符串 / 模板字面量 / 注释 / **正则字面量**。
 * 早期版本只认字符串和行注释，碰到 `.replace(/[（(【\[]/g, '')` 里那个 `'` 就把后面
 * 几十行都当成字符串吞掉了 —— 于是每个录制器都得自己内联一份，各自踩一遍。
 *
 * 正则和除号的区分是 JS 词法的老问题，这里用「前一个有效 token 是否允许正则起始」
 * 的经典状态机：`)`、`]`、标识符、数字、字面量之后是除号，其余（含 `return`、
 * `typeof`、`case` 等关键字）是正则。
 */

/** 这些关键字之后出现的 `/` 一定是正则起始，不是除号。 */
const REGEX_AFTER_KEYWORDS = new Set([
  'return', 'typeof', 'instanceof', 'in', 'of', 'new', 'delete', 'void',
  'throw', 'case', 'do', 'else', 'yield', 'await',
]);

/** 标识符字符（含 `$`）。 */
function isIdentifierChar(ch) {
  return /[A-Za-z0-9_$]/.test(ch);
}

/**
 * 找到 `name` 对应的 `function name(...) {...}` 原文（含花括号）。
 *
 * @param {string} source 完整源码
 * @param {string} name 函数名（只支持 `function name(` 这种声明）
 * @returns {string}
 */
function extractSourceFunction(source, name) {
  const marker = `function ${name}(`;
  const at = source.indexOf(marker);
  if (at < 0) throw new Error(`找不到函数 ${name}`);

  // 往回看是否紧挨着 `async ` —— 有的话要从 `async` 开始切，否则切出来的函数体里
  // 的 `await` 会变成语法错误（`function f() { await x }`）。
  // 只回退一个 token，避免把 `export async function` 这类前缀也吃进来。
  const asyncPrefix = 'async ';
  let start = at;
  if (at >= asyncPrefix.length && source.slice(at - asyncPrefix.length, at) === asyncPrefix) {
    start = at - asyncPrefix.length;
  }

  let index = source.indexOf('{', at);
  if (index < 0) throw new Error(`函数 ${name} 没有函数体`);
  let depth = 0;

  // 状态机：记录"上一个有效 token 是否允许正则起始"。
  let regexAllowed = true;
  // 上一个标识符原文（用来判断 return/typeof 这类关键字）。
  let lastWord = '';

  while (index < source.length) {
    const ch = source[index];

    // ---------- 字符串 ----------
    if (ch === '"' || ch === "'" || ch === '`') {
      const quote = ch;
      index += 1;
      while (index < source.length) {
        const inner = source[index];
        if (inner === '\\') {
          index += 2;
          continue;
        }
        if (inner === quote) {
          index += 1;
          break;
        }
        // 模板字面量的 `${...}` 里可能有花括号，但它们成对，跳过整段即可；
        // 这里不解析插值表达式，只保证不把 `}` 当成函数体结束。
        if (quote === '`' && inner === '$' && source[index + 1] === '{') {
          index += 2;
          let braces = 1;
          while (index < source.length && braces > 0) {
            if (source[index] === '\\') {
              index += 2;
              continue;
            }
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

    // ---------- 注释 ----------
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

    // ---------- 正则字面量 ----------
    if (ch === '/' && regexAllowed) {
      index += 1;
      let inClass = false;
      while (index < source.length) {
        const inner = source[index];
        if (inner === '\\') {
          index += 2;
          continue;
        }
        if (inner === '[') inClass = true;
        else if (inner === ']') inClass = false;
        else if (inner === '/' && !inClass) {
          index += 1;
          break;
        } else if (inner === '\n') {
          // 正则不允许跨行；走到这里说明判错了，退回按除号处理。
          break;
        }
        index += 1;
      }
      // 吃掉 flags。
      while (index < source.length && /[a-z]/i.test(source[index])) index += 1;
      regexAllowed = false;
      lastWord = '';
      continue;
    }

    // ---------- 标识符 ----------
    if (isIdentifierChar(ch)) {
      let end = index;
      while (end < source.length && isIdentifierChar(source[end])) end += 1;
      lastWord = source.slice(index, end);
      regexAllowed = REGEX_AFTER_KEYWORDS.has(lastWord);
      index = end;
      continue;
    }

    // ---------- 标点 ----------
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

  throw new Error(`函数 ${name} 的花括号没配平`);
}

/**
 * 读源码并按名字切片，写成一个临时模块再 require 它。
 *
 * @param {string} sourcePath 源码绝对路径
 * @param {string[]} names 要切的函数名
 * @param {string} tempDir 临时文件目录（务必是 `ztest/`，仓库根有"根目录不许有 .js"的断言）
 * @param {string} [preamble] 拼在函数前面的模块级前言：给切片函数补齐它们引用的
 *   全局量（`let qqCookie = ''`、`const { x } = require('…')`），也可以在这里
 *   `module.exports.__setX = …` 挂测试钩子 —— 导出用 `Object.assign` 合并，
 *   前言里的赋值不会被覆盖。
 * @returns {object} 函数的导出表
 */
function loadProbe(sourcePath, names, tempDir, preamble = '') {
  const fs = require('fs');
  const path = require('path');
  const source = fs.readFileSync(sourcePath, 'utf8');
  const temp = path.join(tempDir, `.probe-${path.basename(sourcePath, '.js')}-${process.pid}.js`);
  const pieces = names.map((name) => extractSourceFunction(source, name));
  fs.writeFileSync(
    temp,
    `${preamble}\n\n${pieces.join('\n\n')}\n\nObject.assign(module.exports, { ${names.join(', ')} });\n`,
    'utf8',
  );
  try {
    delete require.cache[temp];
    return require(temp);
  } finally {
    try {
      fs.unlinkSync(temp);
    } catch (error) {
      /* 删不掉不该让录制失败 */
    }
  }
}

module.exports = { extractSourceFunction, loadProbe };
