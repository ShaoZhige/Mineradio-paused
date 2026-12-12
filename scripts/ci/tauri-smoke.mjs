#!/usr/bin/env node
// Tauri 桌面壳的 CI 冒烟：启动安装产物里的 exe，等 WebView2 调试端口起来，
// 从页面 URL 里读出本地服务端口，再请求 `/api/app/version`。
//
// 为什么不用固定端口：服务端在 main.rs 里自己挑空闲端口（server.addr），
// 外部只能通过 WebView2 的 `/json/list` 反查。调试端口是唯一的确定性入口。
//
// 用法：node scripts/ci/tauri-smoke.mjs <path-to-mineradio-desktop.exe> [--timeout=120]

import { spawn } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

// 期望版本直接取仓库的 package.json —— 安装后的目录里没有它时，服务会掉到 2.2.0 兜底，
// 这条断言就是拦那种「版本号看起来对、实际不对」的发布事故。
const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const expectedVersion = JSON.parse(readFileSync(join(repoRoot, 'package.json'), 'utf8')).version;

const exe = process.argv[2];
if (!exe || !existsSync(exe)) {
  console.error(`[smoke] 找不到可执行文件：${exe ?? '(未提供)'}`);
  process.exit(2);
}
const timeoutArg = process.argv.find((a) => a.startsWith('--timeout='));
const timeoutMs = timeoutArg ? Number(timeoutArg.split('=')[1]) * 1000 : 120_000;

// 调试端口挑一个大概率空闲的：CI 上 9333 常被别的 WebView2 进程占用，
// 这里允许通过环境变量覆盖，默认在 9300..9399 里随机。
const debugPort = Number(process.env.MINERADIO_SMOKE_DEBUG_PORT || 0) || 9300 + Math.floor(Math.random() * 100);

const child = spawn(exe, [], {
  env: { ...process.env, MINERADIO_WEBVIEW2_DEBUG_PORT: String(debugPort) },
  stdio: ['ignore', 'pipe', 'pipe'],
  windowsHide: false,
});

let stdout = '';
let stderr = '';
child.stdout.on('data', (d) => { stdout += d.toString(); });
child.stderr.on('data', (d) => { stderr += d.toString(); });

const started = Date.now();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function findPageUrl() {
  while (Date.now() - started < timeoutMs) {
    if (child.exitCode !== null) {
      throw new Error(`进程提前退出（code=${child.exitCode}）\n--- stdout ---\n${stdout}\n--- stderr ---\n${stderr}`);
    }
    try {
      const res = await fetch(`http://127.0.0.1:${debugPort}/json/list`, { signal: AbortSignal.timeout(2000) });
      if (res.ok) {
        const targets = await res.json();
        for (const t of targets) {
          const m = /^http:\/\/127\.0\.0\.1:(\d+)\//.exec(String(t.url || ''));
          if (m) return Number(m[1]);
        }
      }
    } catch {
      // 还没起来，继续等
    }
    await sleep(1000);
  }
  throw new Error(`等页面 URL 超时（${timeoutMs}ms），debugPort=${debugPort}\n--- stdout ---\n${stdout}\n--- stderr ---\n${stderr}`);
}

let exitCode = 0;
try {
  const port = await findPageUrl();
  const deadline = Date.now() + 30_000;
  let lastErr = '';
  let ok = false;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`http://127.0.0.1:${port}/api/app/version`, { signal: AbortSignal.timeout(3000) });
      const text = await res.text();
      if (!res.ok) throw new Error(`HTTP ${res.status}: ${text.slice(0, 200)}`);
      const body = JSON.parse(text);
      if (!body || typeof body.version !== 'string' || !body.version) {
        throw new Error(`应答缺 version：${text.slice(0, 200)}`);
      }
      if (body.version !== expectedVersion) {
        throw new Error(`版本不一致：服务报 ${body.version}，package.json 是 ${expectedVersion}`);
      }
      console.log(`[smoke] PASS 服务端口=${port} version=${body.version}`);
      ok = true;
      break;
    } catch (e) {
      lastErr = String(e);
      await sleep(1000);
    }
  }
  if (!ok) throw new Error(`/api/app/version 一直失败：${lastErr}`);
} catch (e) {
  console.error(`[smoke] FAIL ${e.message}`);
  exitCode = 1;
}

try {
  if (child.exitCode === null) {
    child.kill();
    // Windows 上 taskkill 能连子进程一起收尸；child.kill 只杀主进程。
    if (process.platform === 'win32') {
      spawn('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
    }
    await sleep(1500);
  }
} catch {}

process.exit(exitCode);
