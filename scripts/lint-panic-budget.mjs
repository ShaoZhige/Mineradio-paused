// panic 预算守卫（方案 04 §3.7）：统计生产代码的 `.unwrap(` / `.expect(` / `unsafe`，
// 与 `scripts/ci/panic-baseline.json` 比较 —— 任何文件的任一计数**只许降不许升**，
// 基线里没有的文件出现计数也算失败。测试区（`#[cfg(test)]` 之后、`tests/` 目录、
// `*tests.rs` 文件）豁免。
//
// 口径与方案 04 的实测统计一致：朴素正则计数（字符串/注释里的同名文本也会计入，
// 但基线与检查是同一口径，只拦增量，误报无副作用）。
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

function countFor(relPath, source) {
  if (/^src-tauri\/tests\//.test(relPath) || /(^|\/)tests\.rs$/.test(relPath)) {
    return { unwrap: 0, expect: 0, unsafe: 0 };
  }
  const production = stripTestSection(source);
  const count = (re) => (production.match(re) || []).length;
  return {
    unwrap: count(UNWRAP_RE),
    expect: count(EXPECT_RE),
    unsafe: count(UNSAFE_RE),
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
