// boot 钩子时序测试（Node vm，无浏览器）：验证外置后的 js/legacy/boot-hooks.js 与
// js/legacy/runtime-lazy.js 在「boot → 模块登记 defer → runtime」的注入顺序下真的把
// 钩子跑掉（这是 2027-01-02 歌单列表底部空白事故的回归测试）。
//
// 事故：index-loader.js 原先用 `el.text` 动态注入 boot/runtime 内联脚本；CSP
// `script-src 'self'` 把它们拦掉后 `__mineradioDefer` / `__mineradioRunBootHooks` 从未
// 定义，所有 __mineradioDefer 收尾（bindPlaylistPanelLazyRender 等）静默失效。
//
// 用法：node scripts/test-boot-hooks.mjs
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const bootSrc = fs.readFileSync(path.join(ROOT, 'public/js/legacy/boot-hooks.js'), 'utf8');
const runtimeSrc = fs.readFileSync(path.join(ROOT, 'public/js/legacy/runtime-lazy.js'), 'utf8');

let passed = 0;
function assert(cond, msg) {
  if (!cond) throw new Error('ASSERT: ' + msg);
  passed++;
}

function makeContext() {
  const listeners = {};
  const appended = [];
  const window = {
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    setTimeout(fn) { fn(); },
  };
  const document = {
    readyState: 'interactive',
    createElement(tag) { return { tagName: String(tag).toUpperCase(), style: {} }; },
    body: { appendChild(el) { appended.push(el); } },
  };
  const ctx = {
    window,
    document,
    localStorage: { getItem() { return null; } },
    console,
  };
  ctx.self = ctx;
  vm.createContext(ctx);
  return { ctx, listeners, appended, window };
}

// 场景 1：boot →（模块顶层 defer 两个钩子）→ runtime 执行，必须两个都跑掉并置 flushed。
{
  const { ctx, window } = makeContext();
  vm.runInContext(bootSrc, ctx, { filename: 'boot-hooks.js' });
  assert(typeof window.__mineradioDefer === 'function', '__mineradioDefer 应在 boot-hooks.js 后就绪');

  const calls = [];
  window.__mineradioDefer(() => calls.push('hook-a'));
  window.__mineradioDefer(() => calls.push('hook-b'));

  vm.runInContext(runtimeSrc, ctx, { filename: 'runtime-lazy.js' });
  assert(calls.join(',') === 'hook-a,hook-b', `两个 boot 钩子应执行，实际：${calls.join(',')}`);
  assert(window.__mineradioBootFlushed === true, 'flush 后应置 __mineradioBootFlushed');
  assert(typeof window.__mineradioRunBootHooks === 'function', '应定义 __mineradioRunBootHooks');
  assert(typeof window.__mineradioEnsureLazyModule === 'function', '应定义惰性模块加载器');
  assert(typeof window.openWallpaperEngineLibrary === 'function', '应安装 WPE 转发桩');
  assert(!!window.openWallpaperEngineLibrary.__mineradioLazyStub, 'WPE 桩应带 __mineradioLazyStub 标记');

  // 场景 2：flushed 之后登记的 defer 直接执行。
  window.__mineradioDefer(() => calls.push('late'));
  assert(calls[calls.length - 1] === 'late', 'flushed 后登记的 defer 应立即执行');
}

// 场景 3：runtime 执行时 readyState 已 complete —— 应立即跑并同样 flushed。
{
  const { ctx, window } = makeContext();
  ctx.document.readyState = 'complete';
  vm.runInContext(bootSrc, ctx, { filename: 'boot-hooks.js' });
  vm.runInContext(runtimeSrc, ctx, { filename: 'runtime-lazy.js' });
  assert(window.__mineradioBootFlushed === true, 'readyState=complete 也应 flush');
}

// 场景 4：runtime-lazy.js 的 lazyFiles 必须与 index-loader.js 的 lazyModulePaths 一致。
{
  const loader = fs.readFileSync(path.join(ROOT, 'public/js/index-loader.js'), 'utf8');
  const loadPaths = [...loader.matchAll(/'(js\/modules\/[^']+\.js)'/g)].map((m) => m[1]);
  const runtimeFiles = [...runtimeSrc.matchAll(/'(js\/modules\/[^']+\.js)'/g)].map((m) => m[1]);
  const lazyBlock = loader.match(/const lazyModulePaths = \[([\s\S]*?)\];/);
  assert(!!lazyBlock, 'index-loader.js 应有 lazyModulePaths');
  const lazyList = [...lazyBlock[1].matchAll(/'(js\/modules\/[^']+\.js)'/g)].map((m) => m[1]);
  assert(
    JSON.stringify(lazyList) === JSON.stringify(runtimeFiles),
    `runtime-lazy.js 的 lazyFiles 与 index-loader 的 lazyModulePaths 不一致：${runtimeFiles} vs ${lazyList}`,
  );
  assert(loadPaths.length > 100, 'index-loader.js 模块清单应仍在（防误删）');
}

console.log(`boot-hooks order: ${passed} assertions passed`);
