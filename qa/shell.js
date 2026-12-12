'use strict';

// P6 双壳 QA 公共层：同一份 CDP 断言脚本分别驱动 Electron 与 Tauri 两个壳。
//
// 用法（在 package.json 里）：
//   npm run qa:lyrics           # 默认 electron
//   npm run qa:lyrics:tauri     # MINERADIO_QA_SHELL=tauri
//
// 两个壳的启动差异只有两处，其余（隔离数据目录、隐藏、兜底自毁、CDP target 发现）
// 全部共用：
//
// - Tauri 壳没有 `--remote-debugging-port` 这类命令行开关：主窗口 WebView2 的调试端口
//   由 `MINERADIO_WEBVIEW2_DEBUG_PORT` 环境变量打开（见 `src-tauri/src/main.rs` 的
//   `webview_debug_settings`）。本地服务端口只能从页面 URL `http://127.0.0.1:3xxxx/`
//   反查，和 `scripts/ci/tauri-smoke.mjs` 的做法一致。
// - QA 隔离的三件套 `MINERADIO_STARTUP_QA_{USER_DATA,HIDDEN,EXIT_MS}` 两个壳同名同义；
//   Electron 在 `desktop/main.js`，Tauri 在 `src-tauri/src/main.rs`。
//
// 注意：Tauri 的 `MINERADIO_STARTUP_QA_EXIT_MS` 只在这里设置（Electron 把它 clamp 到
// 10s，歌词 QA 可能跑得比那更久，绝不能给 Electron 传这个变量）。

const { spawn, spawnSync } = require('child_process');
const fs = require('fs');
const http = require('http');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
// 环境变量是文档化的入口；`--shell=` 只是给 package.json 兼容 Windows cmd 用的
// （cmd 里没有 `VAR=value cmd` 这种写法，也不想为一个 QA 脚本引 cross-env 依赖）。
const SHELL_ARG = process.argv.find((value) => value.startsWith('--shell='));
const SHELL = String(
  (SHELL_ARG ? SHELL_ARG.slice('--shell='.length) : process.env.MINERADIO_QA_SHELL) || 'electron'
)
  .trim()
  .toLowerCase();
if (SHELL !== 'electron' && SHELL !== 'tauri') {
  throw new Error(
    `MINERADIO_QA_SHELL 只支持 electron|tauri，收到：${SHELL_ARG || process.env.MINERADIO_QA_SHELL}`
  );
}
// 与 ztest/cargo.bat 的 CARGO_TARGET_DIR 一致；可用环境变量指到安装产物。
const TAURI_EXE = path.resolve(
  process.env.MINERADIO_QA_TAURI_EXE || 'D:/mr-target/debug/mineradio-desktop.exe'
);
// Tauri 侧的兜底自毁：QA 脚本自己崩了也不留下隐藏进程。上限由 main.rs 再敲一次。
const TAURI_EXIT_MS = Math.max(1000, Number(process.env.MINERADIO_QA_EXIT_MS) || 120_000);

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** 检查当前壳的可执行文件就绪，失败信息直接给出修复命令。 */
function assertShellReady() {
  if (SHELL !== 'tauri') return;
  if (fs.existsSync(TAURI_EXE)) return;
  throw new Error(
    `找不到 Tauri 可执行文件：${TAURI_EXE}（先跑 cmd /c ztest\\cargo.bat build -p mineradio-desktop）`
  );
}

function listTargets(port) {
  return new Promise((resolve, reject) => {
    http
      .get({ host: '127.0.0.1', port, path: '/json/list' }, (res) => {
        let body = '';
        res.on('data', (chunk) => {
          body += chunk;
        });
        res.on('end', () => {
          try {
            resolve(JSON.parse(body));
          } catch (error) {
            reject(error);
          }
        });
      })
      .on('error', reject);
  });
}

/**
 * 启动壳进程。Electron 走 `electron.exe . --remote-debugging-port=PORT`；
 * Tauri 直接跑 exe，靠 `MINERADIO_WEBVIEW2_DEBUG_PORT` 开同一个 CDP 入口。
 */
function launch({ port, userData }) {
  assertShellReady();
  const env = Object.assign({}, process.env);
  // 这两个变量会污染 Electron/Node 子进程的启动方式，必须清掉（原脚本一直这么做）。
  delete env.ELECTRON_RUN_AS_NODE;
  delete env.NODE_OPTIONS;
  env.MINERADIO_STARTUP_QA_HIDDEN = '1';
  env.MINERADIO_STARTUP_QA_USER_DATA = userData;
  if (SHELL === 'tauri') {
    env.MINERADIO_WEBVIEW2_DEBUG_PORT = String(port);
    env.MINERADIO_STARTUP_QA_EXIT_MS = String(TAURI_EXIT_MS);
    return spawn(TAURI_EXE, [], { cwd: ROOT, env, stdio: 'ignore', windowsHide: true });
  }
  return spawn(
    path.join(ROOT, 'node_modules', 'electron', 'dist', 'electron.exe'),
    ['.', `--remote-debugging-port=${port}`],
    { cwd: ROOT, env, stdio: 'ignore', windowsHide: true }
  );
}

/**
 * 等 CDP target。两个壳都是 `/json/list`，取 `type === "page"`、URL 里带本地服务端口
 * `:3xxxx` 且不是 `startup.html` 的那一个（startup.html 是壳自己的启动页）。
 */
async function waitForPageTarget(port, { attempts = 120, interval = 500 } = {}) {
  for (let i = 0; i < attempts; i += 1) {
    try {
      const targets = await listTargets(port);
      const target = targets.find((item) => {
        const url = item.url || '';
        if (item.type !== 'page' || !url || /startup\.html/.test(url)) return false;
        // Electron 的本地服务固定在 3xxx 段；Tauri 的 mineradio-server 绑 127.0.0.1
        // **随机高位端口**（main.rs 文档第 7 行），所以 Tauri 侧只认「本地 http 页面」。
        return SHELL === 'tauri' ? /^http:\/\/127\.0\.0\.1:\d+/.test(url) : /:3\d{3}/.test(url);
      });
      if (target) return target;
    } catch (_) {
      // 调试端口还没起来，继续等。
    }
    await sleep(interval);
  }
  return null;
}

/** 连子进程树一起收尸：Windows 上 child.kill() 只杀主进程，WebView2/Electron 会留孤儿。 */
function stopShell(child) {
  if (!child) return;
  if (child.exitCode !== null || child.signalCode !== null) return;
  try {
    if (process.platform === 'win32') {
      spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], {
        stdio: 'ignore',
        windowsHide: true,
      });
    } else {
      child.kill('SIGTERM');
    }
  } catch (_) {
    // 进程已经自己退了（例如 QA_EXIT_MS 兜底），无需处理。
  }
  try {
    child.kill();
  } catch (_) {
    // 同上。
  }
}

module.exports = {
  ROOT,
  SHELL,
  TAURI_EXE,
  assertShellReady,
  launch,
  waitForPageTarget,
  stopShell,
  sleep,
};
