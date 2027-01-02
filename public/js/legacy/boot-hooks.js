'use strict';
// Boot 钩子地基（原 index-loader.js 用 el.text 动态注入的内联 <script>，2027-01-02 外置）。
//
// 为什么必须外置：去掉 CSP `script-src 'unsafe-inline'` 之后，动态插入的内联 <script>
// （el.text = ...）同样会被拦截，导致 `window.__mineradioDefer` 从未定义——所有模块顶层
// 的收尾登记（滚动懒渲染、弹窗背景关闭等）全部失效。外链脚本走 'self' 不受影响。
// 本文件由 index-loader.js 以 <script async=false> 插入在全部模块之前，保证先于模块执行。
;(function () {
  window.__mineradioBootHooks = window.__mineradioBootHooks || [];
  window.__mineradioDefer = function (fn) {
    if (typeof fn !== 'function') return;
    // boot 已经跑过还来登记，说明是之后才注入的模块：直接执行，不要再往一个没人
    // 再读的数组里塞（那正是「滚动列表永远不刷新」的成因）。
    if (window.__mineradioBootFlushed) {
      try { fn(); } catch (error) { console.error('[Boot] deferred call failed: ' + (error && error.message || error)); }
      return;
    }
    window.__mineradioBootHooks.push(fn);
  };
})();
