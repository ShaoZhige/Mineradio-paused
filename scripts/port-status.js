#!/usr/bin/env node
"use strict";

/**
 * 端口进度：用 jscpd --compare 的 JSON 报告，回答「server 的 JS 函数还有多少没在
 * Rust 侧找到对应」，而不是只看测试绿不绿。
 *
 * 用法：
 *   node scripts/port-status.js                 # 用最近的 jscpd-compare.json，没有就现跑
 *   node scripts/port-status.js --run           # 强制重跑 compare（约 30 分钟）
 *   node scripts/port-status.js --from a.json   # 指定报告
 *   node scripts/port-status.js --json          # 机器可读摘要
 *
 * 注意：jscpd 原生二进制不认 MSYS 的 /tmp，路径一律仓库相对。
 */

const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

const ROOT = path.resolve(__dirname, "..");
const JSCPD = path.join(ROOT, "node_modules", "jscpd-windows-x64-msvc", "bin", "jscpd.exe");
const DEFAULT_OUT = path.join(ROOT, ".workbuddy", "port-report");
const DEFAULT_REPORT = path.join(DEFAULT_OUT, "jscpd-compare.json");

function parseArgs(argv) {
  const opts = { run: false, from: null, json: false };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--run") opts.run = true;
    else if (a === "--json") opts.json = true;
    else if (a === "--from") opts.from = argv[++i];
    else if (a === "-h" || a === "--help") {
      console.log("用法: node scripts/port-status.js [--run] [--from <json>] [--json]");
      process.exit(0);
    } else throw new Error(`未知参数: ${a}`);
  }
  return opts;
}

function runCompare() {
  if (!fs.existsSync(JSCPD)) {
    throw new Error(`找不到 jscpd 二进制: ${JSCPD}（先 npm install）`);
  }
  fs.mkdirSync(DEFAULT_OUT, { recursive: true });
  console.log("[port] 运行 jscpd --compare server crates/mineradio-core/src …（约 30 分钟）");
  const res = spawnSync(JSCPD, [
    "--compare", "server", "crates/mineradio-core/src",
    "--min-lines", "5", "--min-tokens", "30",
    "--reporters", "json",
    "-o", ".workbuddy/port-report",
  ], { cwd: ROOT, stdio: "inherit" });
  if (res.status !== 0) throw new Error(`jscpd 退出码 ${res.status}`);
  if (!fs.existsSync(DEFAULT_REPORT)) throw new Error(`没有生成 ${DEFAULT_REPORT}`);
  return DEFAULT_REPORT;
}

function summarize(report) {
  const code = report.code || {};
  const sides = code.sides || [];
  const pairs = code.pairs || [];
  const [jsSide, rustSide] = sides;
  if (!jsSide) throw new Error("报告里没有 code.sides");

  const byFile = (side) => {
    const files = (side.files || []).map((f) => ({
      file: f.file,
      functions: f.functions,
      matched: f.matched,
      unmatched: f.functions - f.matched,
      counterpart: f.counterpart || "",
    }));
    files.sort((a, b) => b.unmatched - a.unmatched || a.file.localeCompare(b.file));
    return files;
  };

  const renamed = pairs.filter((p) => p.renamed);
  const levelCount = { high: 0, medium: 0, low: 0 };
  for (const p of pairs) levelCount[p.level] = (levelCount[p.level] || 0) + 1;

  const unmatchedCount = (side) => (Array.isArray(side.unmatched) ? side.unmatched.length : side.functions - side.matched);

  return {
    generatedAt: new Date().toISOString(),
    source: { path: jsSide.path, functions: jsSide.functions, matched: jsSide.matched, unmatched: unmatchedCount(jsSide), percentage: jsSide.percentage },
    target: { path: rustSide.path, functions: rustSide.functions, matched: rustSide.matched, unmatched: unmatchedCount(rustSide), percentage: rustSide.percentage },
    files: { source: byFile(jsSide), target: byFile(rustSide) },
    pairs: { total: pairs.length, renamed: renamed.length, levelCount },
    renamedPairs: renamed
      .sort((a, b) => b.similarity - a.similarity)
      .slice(0, 20)
      .map((p) => ({
        js: `${p.a.file}:${p.a.start} ${p.a.name}`,
        rust: `${p.b.file}:${p.b.start} ${p.b.name}`,
        similarity: p.similarity,
        level: p.level,
      })),
  };
}

function printSummary(sum) {
  const fmt = (side) => `${side.path}: ${side.matched}/${side.functions} 已配对（${side.percentage}%），${side.unmatched} 个没有对应`;
  console.log(`[port] JS  ${fmt(sum.source)}`);
  console.log(`[port] Rust ${fmt(sum.target)}`);
  console.log(`[port] 配对 ${sum.pairs.total} 个，其中改名 ${sum.pairs.renamed} 个（high ${sum.pairs.levelCount.high || 0} / medium ${sum.pairs.levelCount.medium || 0} / low ${sum.pairs.levelCount.low || 0}）`);
  console.log("[port] JS 侧未配对最多的文件：");
  for (const f of sum.files.source.slice(0, 12)) {
    if (f.unmatched === 0) break;
    console.log(`  ${f.file.padEnd(28)} ${String(f.unmatched).padStart(4)} 未配对 / ${f.functions} 函数 → ${f.counterpart || "-"}`);
  }
  if (sum.renamedPairs.length) {
    console.log("[port] 改名配对（相似度最高的 8 个）：");
    for (const p of sum.renamedPairs.slice(0, 8)) {
      console.log(`  ${p.similarity.toFixed(2)} ${p.level.padEnd(6)} ${p.js}  ↔  ${p.rust}`);
    }
  }
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  let reportPath = opts.from;
  if (!reportPath) {
    const needRun = opts.run || !fs.existsSync(DEFAULT_REPORT);
    reportPath = needRun ? runCompare() : DEFAULT_REPORT;
  }
  const report = JSON.parse(fs.readFileSync(reportPath, "utf8"));
  const sum = summarize(report);
  sum.reportPath = reportPath;
  fs.mkdirSync(DEFAULT_OUT, { recursive: true });
  fs.writeFileSync(path.join(DEFAULT_OUT, "port-status.json"), JSON.stringify(sum, null, 2));

  if (opts.json) console.log(JSON.stringify(sum, null, 2));
  else printSummary(sum);
}

main();
