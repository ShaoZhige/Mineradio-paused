// 一步跑完移植闸门，把 8~10K 的日志压成一行一步。
//
// 为什么要有它：cargo test / clippy / test:ci 的输出动辄几千行，全塞给模型既费
// token 又淹掉真正的错误。这里只回三样东西：每一步的耗时与结论、失败步骤的
// 关键行、以及落盘的完整日志路径（需要时再 grep）。
//
// 用法：
//   node scripts/gate.js                  # 全部步骤
//   node scripts/gate.js --only=test      # 只跑某一步（逗号分隔）
//   node scripts/gate.js --list           # 看有哪些步骤
//   node scripts/gate.js --no-parity      # 跳过起服务器的静态 parity
//
// 注意：Windows 下 cargo 走 `ztest/cargo.bat`（硬编码 MSVC 路径、清空 PATH），
// 直接 `cargo` 可能找不到 link.exe，所以这里统一走 bat。
'use strict';

const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const LOG_DIR = path.join(ROOT, '.workbuddy', 'gate-logs');
const CARGO_BAT = path.join(ROOT, 'ztest', 'cargo.bat');
const NODE = process.env.NODE || 'node';

// nextest 快 10 倍，但换机器不一定装；没装就退回 cargo test。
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
const withParity = !args.includes('--no-parity');

if (args.includes('--list')) {
  console.log(steps().map((s) => s.name).join('\n'));
  process.exit(0);
}


function steps() {
  const list = [
    {
      name: 'fmt',
      cmd: `"${CARGO_BAT}" fmt --all -- --check`,
      // fmt 输出很短，失败时全打。
      keep: (text) => text.trim().split(/\r?\n/).slice(0, 40),
    },
    {
      name: 'clippy',
      cmd: `"${CARGO_BAT}" clippy -p mineradio-core -p mineradio-server --all-targets -- -D warnings`,
      // desktop 的 generate_context 需要构建产物，不在本闸门范围（见 docs）。
      keep: (text) => grepLines(text, /^(error|warning: unused|warning: unreachable)|^error\[|^\s+--> /m),
    },
    {
      name: 'test',
      cmd: hasNextest()
        ? `"${CARGO_BAT}" nextest run --workspace --no-fail-fast`
        : `"${CARGO_BAT}" test --workspace`,
      // nextest 成功时打一行 Summary；cargo test 打几百行 test ... ok。
      summarize: (text) => {
        const nx = text.match(/Summary \[[^\]]+\] (\d+) tests run: (\d+) passed(?:, (\d+) failed)?(?:, (\d+) skipped)?/);
        if (nx) return `${nx[1]} tests, ${nx[2]} passed, ${nx[3] || 0} failed`;
        const passed = [...text.matchAll(/test result: ok\. (\d+) passed/g)].reduce(
          (n, m) => n + Number(m[1]),
          0,
        );
        const failed = [...text.matchAll(/test result: FAILED\. (\d+) passed; (\d+) failed/g)].reduce(
          (n, m) => n + Number(m[2]),
          0,
        );
        return failed ? `FAILED ${failed} 条` : `全部通过（${passed} passed）`;
      },
      keep: (text) =>
        text
          .split(/\r?\n/)
          .filter((line) => /^(FAIL|error|failures:|---- )|panicked|assertion|left:|right:/.test(line))
          .slice(0, 80),
    },
    { name: 'doc', cmd: `"${CARGO_BAT}" test --doc --workspace`, summarize: tailSummary },
    { name: 'js', cmd: `${NODE} scripts/run-ci-tests.js`, summarize: tailSummary },
    { name: 'quick', cmd: `${NODE} scripts/quick-check.js`, summarize: tailSummary },
    { name: 'routes', cmd: `${NODE} scripts/record-api-routes.js --check`, summarize: tailSummary },
    { name: 'status', cmd: `${NODE} scripts/parity-status.js`, summarize: tailSummary },
  ];
  if (withParity) {
    list.push({ name: 'build', cmd: `"${CARGO_BAT}" build -p mineradio-server`, summarize: tailSummary });
    list.push({ name: 'parity', cmd: `${NODE} scripts/static-parity.js`, summarize: tailSummary });
  }
  return list;
}

function tailSummary(text) {
  const lines = text.trim().split(/\r?\n/).filter(Boolean);
  return lines.length ? lines[lines.length - 1].slice(0, 200) : '(无输出)';
}

function grepLines(text, re) {
  const lines = text.split(/\r?\n/);
  const hits = [];
  for (let i = 0; i < lines.length && hits.length < 40; i += 1) {
    if (re.test(lines[i])) {
      hits.push(lines[i]);
      // error 后面常跟 --> 位置行，顺手带上。
      if (lines[i + 1] && /^\s+-->/.test(lines[i + 1])) hits.push(lines[i + 1]);
    }
  }
  return hits;
}

function runStep(step) {
  const started = Date.now();
  const result = spawnSync(step.cmd, {
    cwd: ROOT,
    shell: true,
    timeout: 30 * 60 * 1000,
    maxBuffer: 64 * 1024 * 1024,
    encoding: 'utf8',
    env: { ...process.env, NODE_OPTIONS: '', ELECTRON_RUN_AS_NODE: '' },
  });
  const seconds = ((Date.now() - started) / 1000).toFixed(1);
  const text = `${result.stdout || ''}${result.stderr || ''}`;
  const ok = result.status === 0;

  fs.mkdirSync(LOG_DIR, { recursive: true });
  const logFile = path.join(LOG_DIR, `${step.name}.log`);
  fs.writeFileSync(logFile, text, 'utf8');

  process.stdout.write(`[gate] ${step.name.padEnd(7)} ${ok ? 'ok  ' : 'FAIL'} ${seconds.padStart(6)}s`);
  if (ok && step.summarize) console.log(`  ${step.summarize(text)}`);
  else console.log('');
  if (!ok) {
    const lines = step.keep ? step.keep(text) : text.trim().split(/\r?\n/).slice(-40);
    for (const line of lines) console.log(`    ${line.slice(0, 400)}`);
    console.log(`    （完整日志：${path.relative(ROOT, logFile)}）`);
  }
  return ok;
}

const selected = steps().filter((s) => !wanted || wanted.has(s.name));
if (!selected.length) {
  console.error(`没有匹配的步骤；可选：${steps().map((s) => s.name).join(', ')}`);
  process.exit(2);
}

const failed = [];
for (const step of selected) {
  if (!runStep(step)) failed.push(step.name);
}

if (failed.length) {
  console.error(`[gate] FAILED: ${failed.join(', ')}`);
  process.exit(1);
}
console.log(`[gate] all ${selected.length} steps passed`);
