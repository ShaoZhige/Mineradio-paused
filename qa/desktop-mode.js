'use strict';

// 桌面模式 CDP 冒烟：启动隐藏壳（Electron/Tauri 由 MINERADIO_QA_SHELL 选择），开启全屏桌面覆盖层，验证进入 interactive、
// 覆盖层模式生效、窗口覆盖工作区，再关闭并确认恢复。
// 需要真实 Windows 桌面（Explorer/Progman）。CI 无交互桌面时可用 MINERADIO_QA_ALLOW_SKIP=1 跳过。

const fs = require('fs');
const path = require('path');

// P6 双壳 QA：MINERADIO_QA_SHELL=tauri 时同一份断言跑 Tauri 壳（默认 electron 保持原行为）。
const { SHELL, launch, waitForPageTarget, stopShell, sleep } = require('./shell');

const WORK = path.join(__dirname, '.tmp');
// 每个壳一份独立的 userData/WebView2 data dir，避免 Electron profile 与 WebView2 profile 互相污染。
const QA = path.join(WORK, `desktop-userdata-${SHELL}`);
const PORT = Number(process.env.MINERADIO_QA_DESKTOP_PORT || 9433);
const ALLOW_SKIP = process.env.MINERADIO_QA_ALLOW_SKIP === '1';

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

(async () => {
  try { fs.rmSync(QA, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }); } catch (_) { }
  fs.mkdirSync(QA, { recursive: true });
  // 隔离数据目录 + 隐藏 + 兜底退出三件套由 qa/shell.js 统一处理；两个壳同名同义。
  const child = launch({ port: PORT, userData: QA });
  console.log(`[qa] shell=${SHELL} port=${PORT} userData=${QA}`);
  let ws = null;
  let id = 0;
  const pending = new Map();
  const call = (method, params = {}) => new Promise((resolve, reject) => { const seq = ++id; pending.set(seq, { resolve, reject }); ws.send(JSON.stringify({ id: seq, method, params })); });
  const evaluate = async (expression) => {
    const res = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (res.exceptionDetails) throw new Error(res.exceptionDetails.exception?.description || res.exceptionDetails.text);
    return res.result.value;
  };
  const status = async () => evaluate("(async () => { const s = (await window.desktopWindow.getWallpaperModeStatus()) || {}; return s.status || {}; })()");
  try {
    // 两个壳共用同一套程序化等待：Tauri 的调试端口来自 MINERADIO_WEBVIEW2_DEBUG_PORT，
    // 但 /json/list 的入口与 target 形状和 Electron 完全一致。
    const target = await waitForPageTarget(PORT);
    assert(target, `CDP target not found (shell=${SHELL}, port=${PORT})`);
    ws = new WebSocket(target.webSocketDebuggerUrl);
    await new Promise((resolve, reject) => { ws.addEventListener('open', resolve, { once: true }); ws.addEventListener('error', reject, { once: true }); });
    ws.addEventListener('message', (ev) => {
      const m = JSON.parse(typeof ev.data === 'string' ? ev.data : ev.data.toString());
      const w = pending.get(m.id);
      if (!w) return;
      pending.delete(m.id);
      if (m.error) w.reject(new Error(JSON.stringify(m.error))); else w.resolve(m.result);
    });
    await call('Page.enable');
    await call('Runtime.enable');
    for (let i = 0; i < 120; i += 1) {
      if (await evaluate("typeof applyWallpaperModeState === 'function' && typeof getWallpaperModeStatus === 'function' && window.desktopWindow")) break;
      await sleep(250);
    }
    await evaluate("if (typeof dismissSplash === 'function') dismissSplash({ instant: true }); 'ok'");
    await sleep(800);

    await evaluate("(async () => { fx.wallpaperMode = true; updateFxInputs(); await applyWallpaperModeState(true); return 'ok'; })()");
    let state = {};
    for (let i = 0; i < 50; i += 1) {
      state = await status();
      if (state.phase === 'interactive') break;
      await sleep(400);
    }
    console.log('status:', JSON.stringify(state));
    if (state.phase !== 'interactive') {
      if (ALLOW_SKIP) {
        console.log('QA desktop-mode: SKIP (no interactive desktop in this session)');
        return;
      }
      throw new Error(`desktop mode did not become interactive: ${state.phase || 'unknown'}`);
    }
    assert(state.overlayMode === true, 'desktop mode is not running in overlay mode');
    assert(state.bounds && state.bounds.width > 0 && state.bounds.height > 0, 'overlay window geometry missing');

    const bounds = await evaluate("(function(){return {screen:window.screenX+','+window.screenY+' '+window.outerWidth+'x'+window.outerHeight, bodyClass:document.body.className};})()");
    console.log('bounds:', JSON.stringify(bounds));

    await evaluate("(async () => { fx.wallpaperMode = false; updateFxInputs(); await applyWallpaperModeState(false); return 'ok'; })()");
    let restored = {};
    for (let i = 0; i < 40; i += 1) {
      restored = await status();
      if (restored.phase !== 'interactive') break;
      await sleep(300);
    }
    console.log('restored:', JSON.stringify(restored));
    assert(restored.phase !== 'interactive', 'desktop mode did not disable');
    console.log('QA desktop-mode: PASS');
  } catch (err) {
    if (ALLOW_SKIP) {
      console.log('QA desktop-mode: SKIP (no interactive desktop in this session)', err && err.message || err);
      process.exitCode = 0;
      return;
    }
    console.error('QA desktop-mode: FAIL', err && err.stack || err);
    process.exitCode = 1;
  } finally {
    try { if (ws) ws.close(); } catch (_) { }
    // taskkill /T 连 WebView2 / Electron 子进程树一起收，别在 QA 之外留下运行中的 app。
    // 桌面模式失败时也必须执行到这里 —— 覆盖层关掉/进程杀掉后桌面才会恢复。
    stopShell(child);
    await sleep(1000);
  }
})();
