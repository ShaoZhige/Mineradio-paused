// ESM 双轨的 legacy 装载器（方案 02 §3.2「ESM 先行、legacy 后载」）。
//
// 当前阶段（Phase 1 尖刺）不重写任何注入逻辑：`index-loader.js` 仍是唯一清单源与
// 注入器（boot hooks、缓存参数、WPE 懒加载桩都在里面），这里只是把它从
// `<script src>` 直接执行改为由 ESM 入口 `main.js` 动态注入。动态插入的 classic
// script 与解析期 `<script src>` 行为等价（同步加载、按序执行），因此启动时序不变。
//
// 后续迁移（Phase 1+）：新模块写成 ESM 后在 `main.js` 静态 import；`index-loader.js`
// 的清单随迁移缩短，最后由 `legacy-manifest.js` 接管剩余清单（届时由守卫锁一致）。
export function loadLegacyScripts() {
  if (window.__MINERADIO_LEGACY_LOADED__) {
    return; // 幂等：HMR / 双调用不会把模块注入两遍。
  }
  window.__MINERADIO_LEGACY_LOADED__ = true;
  const el = document.createElement('script');
  el.src = 'js/index-loader.js';
  el.onerror = () => {
    console.error('[main] failed to load js/index-loader.js — 界面不会初始化');
  };
  document.head.appendChild(el);
}
