// 本地闸门：fmt / clippy / test / doc / build / version / notice / shim / schema，输出压缩成每步一行。
//
// 用法：
//   node scripts/gate.js              # 全部步骤
//   node scripts/gate.js --only=test  # 只跑某一步（逗号分隔）
//   node scripts/gate.js --list       # 列出步骤
//
// Windows 上如需指定 cargo（如自带的 ztest\cargo.bat），设 CARGO 环境变量即可。
'use strict';

const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const LOG_DIR = path.join(ROOT, 'node_modules', '.cache', 'gate-logs');
const CARGO = process.env.CARGO || 'cargo';
const NODE = process.env.NODE || 'node';

let nextestCache;
function hasNextest() {
  if (nextestCache === undefined) {
    nextestCache = spawnSync('cmd', ['/c', 'where cargo-nextest'], { encoding: 'utf8' }).status === 0;
  }
  return nextestCache;
}

const args = process.argv.slice(2);
const only = (args.find((a) => a.startsWith('--only=')) || '').slice('--only='.length);
const wanted = only ? new Set(only.split(',').map((s) => s.trim())) : null;

if (args.includes('--list')) {
  console.log(steps().map((s) => s.name).join('\n'));
  process.exit(0);
}

function steps() {
  return [
    { name: 'fmt', cmd: `"${CARGO}" fmt --all -- --check`, keep: firstLines(40) },
    {
      name: 'clippy',
      cmd: `"${CARGO}" clippy -p mineradio-core -p mineradio-http -p mineradio-log -p mineradio-server -p mineradio-native --all-targets -- -D warnings`,
      keep: grepLines(/^(error|warning: unused|warning: unreachable)|^error\[|^\s+--> /m),
    },
    {
      name: 'test',
      cmd: hasNextest() ? `"${CARGO}" nextest run --workspace --no-fail-fast` : `"${CARGO}" test --workspace`,
      summarize: summarizeTests,
      keep: (text) =>
        text
          .split(/\r?\n/)
          .filter((line) => /^(FAIL|error|failures:|---- )|panicked|assertion|left:|right:/.test(line))
          .slice(0, 80),
    },
    { name: 'doc', cmd: `"${CARGO}" test --doc --workspace`, summarize: tailSummary },
    { name: 'build', cmd: `"${CARGO}" build -p mineradio-desktop`, summarize: buildSummary },
    { name: 'version', cmd: `${NODE} scripts/check-versions.mjs`, summarize: tailSummary },
    { name: 'notice', cmd: `${NODE} scripts/gen-notice-rust.mjs --check`, summarize: tailSummary },
    { name: 'shim', cmd: `${NODE} scripts/gen-shim.js --check`, summarize: tailSummary },
    { name: 'schema', cmd: `${NODE} scripts/gen-bridge-schema.mjs --check`, summarize: tailSummary },
    { name: 'js', cmd: `${NODE} scripts/test-js-guards.mjs`, summarize: tailSummary },
  ];
}

function firstLines(n) {
  return (text) => text.trim().split(/\r?\n/).slice(0, n);
}

function tailSummary(text) {
  const lines = text.trim().split(/\r?\n/).filter(Boolean);
  return lines.length ? lines[lines.length - 1].slice(0, 200) : '(无输出)';
}

function buildSummary(text) {
  const summary = tailSummary(text);
  if (/拒绝访问|os error 5|Access is denied/i.test(text)) {
    return `${summary}（正在运行的 Mineradio 占用了 exe，先退出应用再跑闸门）`;
  }
  return summary;
}

function summarizeTests(text) {
  const nx = text.match(/Summary \[[^\]]+\] (\d+) tests run: (\d+) passed(?:, (\d+) failed)?(?:, (\d+) skipped)?/);
  if (nx) return `${nx[1]} tests, ${nx[2]} passed, ${nx[3] || 0} failed`;
  const passed = [...text.matchAll(/test result: ok\. (\d+) passed/g)].reduce((n, m) => n + Number(m[1]), 0);
  const failed = [...text.matchAll(/test result: FAILED\. (\d+) passed; (\d+) failed/g)].reduce(
    (n, m) => n + Number(m[2]),
    0,
  );
  return failed ? `FAILED ${failed} 条` : `全部通过（${passed} passed）`;
}

function grepLines(re) {
  return (text) => {
    const lines = text.split(/\r?\n/);
    const hits = [];
    for (let i = 0; i < lines.length && hits.length < 40; i += 1) {
      if (re.test(lines[i])) {
        hits.push(lines[i]);
        if (lines[i + 1] && /^\s+-->/.test(lines[i + 1])) hits.push(lines[i + 1]);
      }
    }
    return hits;
  };
}

function runStep(step) {
  const started = Date.now();
  const result = spawnSync(step.cmd, { cwd: ROOT, shell: true, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  const text = `${result.stdout || ''}\n${result.stderr || ''}`;
  const secs = ((Date.now() - started) / 1000).toFixed(1);
  const ok = result.status === 0;
  try {
    fs.mkdirSync(LOG_DIR, { recursive: true });
    fs.writeFileSync(path.join(LOG_DIR, `${step.name}.log`), text);
  } catch {
    /* 日志落盘失败不影响结论 */
  }
  const detail = step.summarize ? step.summarize(text) : '';
  const shown = step.keep ? step.keep(text) : [];
  return { ok, secs, detail, shown };
}

function main() {
  const all = steps();
  const list = wanted ? all.filter((s) => wanted.has(s.name)) : all;
  let failed = 0;
  for (const step of list) {
    const r = runStep(step);
    if (!r.ok) failed += 1;
    console.log(`[gate] ${step.name.padEnd(7)} ${r.ok ? 'ok ' : 'FAIL'} ${r.secs.padStart(6)}s  ${r.detail}`);
    if (!r.ok) for (const line of r.shown) console.log(`        ${line}`);
  }
  console.log(`[gate] ${failed ? `FAILED ${failed} step(s)` : `all ${list.length} steps passed`}`);
  process.exit(failed ? 1 : 0);
}

main();
