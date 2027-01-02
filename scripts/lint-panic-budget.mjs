// panic 预算守卫（方案 04 §3.7）：统计生产代码的 `.unwrap(` / `.expect(` / `unsafe`，
// 与 `scripts/ci/panic-baseline.json` 比较 —— 任何文件的任一计数**只许降不许升**，
// 基线里没有的文件出现计数也算失败。测试区（`#[cfg(test)]` 之后、`tests/` 目录、
// `*tests.rs` 文件）豁免。
//
// 口径：`unwrap` / `expect` 用朴素正则（与方案 04 的实测统计一致）；`unsafe` 先剥掉
// Rust 注释与字符串字面量再做词法计数——CSP 字符串里的 `'unsafe-inline'` /
// `'wasm-unsafe-eval'` 不是 unsafe 关键字，不能让安全配置改动污染 panic 预算。
//
// 用法：
//   node scripts/lint-panic-budget.mjs           // 对照基线检查
//   node scripts/lint-panic-budget.mjs --update  // 重新生成基线（只应在下降时用）
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const BASELINE_PATH = path.join(ROOT, 'scripts', 'ci', 'panic-baseline.json');

// 参与统计的 crate 源码根（与 workspace 成员一致，见根 Cargo.toml）。
const SCAN_ROOTS = [
  'src-tauri/src',
  'crates/mineradio-core/src',
  'crates/mineradio-http/src',
  'crates/mineradio-log/src',
  'crates/mineradio-native/src',
  'crates/mineradio-server/src',
];

const UNWRAP_RE = /\.unwrap\(/g;
const EXPECT_RE = /\.expect\(/g;
const UNSAFE_RE = /\bunsafe\b/g;

function walkRustFiles(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walkRustFiles(full, out);
    else if (entry.name.endsWith('.rs')) out.push(full);
  }
  return out;
}

/** 掐掉文件末尾测试区：最后一个 `#[cfg(test)]` 起整段豁免（P3 的 mod tests 都在末尾）。 */
function stripTestSection(source) {
  const idx = source.lastIndexOf('#[cfg(test)]');
  return idx === -1 ? source : source.slice(0, idx);
}

/**
 * 剥掉 Rust 的非代码文本（注释、字符串、字符字面量），只留标识符与符号，供 `unsafe` 做
 * 词法计数。不是完整 Rust 词法，但覆盖本项目会出现的写法：`//`、可嵌套的 `/* *\/`、
 * `"…"`（含 b/c 前缀）、原始字符串 `r#"…"#`、字符字面量；生命周期 `'a` 不当作引号。
 */
function stripRustNonCode(src) {
  const n = src.length;
  let out = '';
  let i = 0;
  const prevIsIdent = () => i > 0 && /[A-Za-z0-9_]/.test(src[i - 1]);
  while (i < n) {
    const c = src[i];
    const c2 = src[i + 1];
    // 行注释
    if (c === '/' && c2 === '/') {
      i += 2;
      while (i < n && src[i] !== '\n') i++;
      out += ' ';
      continue;
    }
    // 块注释（Rust 允许嵌套）
    if (c === '/' && c2 === '*') {
      let depth = 1;
      i += 2;
      while (i < n && depth > 0) {
        if (src[i] === '/' && src[i + 1] === '*') {
          depth++;
          i += 2;
        } else if (src[i] === '*' && src[i + 1] === '/') {
          depth--;
          i += 2;
        } else i++;
      }
      out += ' ';
      continue;
    }
    // 原始字符串 r"…" / r#"…"#（含 b/c 前缀）
    if (!prevIsIdent()) {
      const rawHead = src.slice(i).match(/^(?:b|c)?(r(#*)")/);
      if (rawHead) {
        const hashes = rawHead[2] || '';
        i += rawHead[0].length;
        const marker = '"' + hashes;
        const end = src.indexOf(marker, i);
        i = end === -1 ? n : end + marker.length;
        out += ' ';
        continue;
      }
      // 普通字符串 "…" / b"…" / c"…"
      if (c === '"' || ((c === 'b' || c === 'c') && c2 === '"')) {
        i += c === '"' ? 1 : 2;
        while (i < n) {
          if (src[i] === '\\') {
            i += 2;
            continue;
          }
          if (src[i] === '"') {
            i++;
            break;
          }
          i++;
        }
        out += ' ';
        continue;
      }
      // 字符字面量 'x' / '\n' / '\u{1F600}' / b'x'；生命周期 'a 不匹配
      const chHead = src
        .slice(c === 'b' && c2 === "'" ? i + 1 : i)
        .match(/^'(?:\\(?:x[0-9a-fA-F]{1,2}|u\{[0-9a-fA-F_]{1,8}\}|.)|[^'\\\n])'/);
      if ((c === "'" || (c === 'b' && c2 === "'")) && chHead) {
        i += (c === 'b' && c2 === "'" ? 1 : 0) + chHead[0].length;
        out += ' ';
        continue;
      }
    }
    out += c;
    i++;
  }
  return out;
}

function countFor(relPath, source) {
  if (/^src-tauri\/tests\//.test(relPath) || /(^|\/)tests\.rs$/.test(relPath)) {
    return { unwrap: 0, expect: 0, unsafe: 0 };
  }
  const production = stripTestSection(source);
  const count = (re) => (production.match(re) || []).length;
  return {
    unwrap: count(UNWRAP_RE),
    expect: count(EXPECT_RE),
    unsafe: (stripRustNonCode(production).match(UNSAFE_RE) || []).length,
  };
}

function scan() {
  const files = new Map();
  for (const root of SCAN_ROOTS) {
    const absRoot = path.join(ROOT, root);
    if (!fs.existsSync(absRoot)) continue;
    for (const abs of walkRustFiles(absRoot)) {
      const rel = path.relative(ROOT, abs).split(path.sep).join('/');
      files.set(rel, countFor(rel, fs.readFileSync(abs, 'utf8')));
    }
  }
  return files;
}

function main() {
  const update = process.argv.includes('--update');
  const current = scan();
  if (update) {
    const baseline = {
      schemaVersion: 1,
      generatedAt: new Date().toISOString().slice(0, 10),
      files: Object.fromEntries(
        [...current.entries()]
          .filter(([, c]) => c.unwrap || c.expect || c.unsafe)
          .sort(([a], [b]) => a.localeCompare(b)),
      ),
    };
    fs.writeFileSync(BASELINE_PATH, JSON.stringify(baseline, null, 2) + '\n');
    console.log(
      `[panic-budget] 基线已更新：${
        Object.keys(baseline.files).length
      } 个文件`,
    );
    return;
  }

  const baseline = JSON.parse(fs.readFileSync(BASELINE_PATH, 'utf8'));
  const problems = [];
  let totalNow = { unwrap: 0, expect: 0, unsafe: 0 };
  for (const [rel, counts] of current) {
    for (const key of ['unwrap', 'expect', 'unsafe']) {
      totalNow[key] += counts[key];
      const had = baseline.files[rel]?.[key] ?? 0;
      if (counts[key] > had) {
        problems.push(`${rel}: ${key} ${had} → ${counts[key]}（不允许增长）`);
      }
    }
  }
  let totalBase = { unwrap: 0, expect: 0, unsafe: 0 };
  for (const counts of Object.values(baseline.files)) {
    for (const key of ['unwrap', 'expect', 'unsafe']) totalBase[key] += counts[key];
  }
  if (problems.length) {
    console.error(`[panic-budget] FAIL：${problems.length} 处增量`);
    for (const line of problems) console.error(`  - ${line}`);
    process.exitCode = 1;
    return;
  }
  console.log(
    `[panic-budget] OK：unwrap ${totalBase.unwrap}→${totalNow.unwrap}，` +
      `expect ${totalBase.expect}→${totalNow.expect}，` +
      `unsafe ${totalBase.unsafe}→${totalNow.unsafe}（基线只降不升）`,
  );
}

main();
