'use strict';
// 收尾钩子执行器 + 惰性加载运行时（原 index-loader.js 用 el.text 拼接注入的两段内联
// <script>，2027-01-02 一并外置：CSP `script-src 'self'` 会拦动态内联脚本，被拦后
// `__mineradioRunBootHooks` 从未定义 → boot hooks 全部不跑，面板滚动懒渲染失效，
// 虚拟列表底部 spacer 变成永久空白）。
//
// 由 index-loader.js 以 <script async=false> 排在全部模块之后插入，因此本文件执行时
// 所有模块顶层已经跑完；文件末尾会直接 flush 一次钩子（不依赖“最后一个模块 onload”
// 时本文件是否已经就绪的时序）。

// ── 收尾钩子执行器 ────────────────────────────────────────────────────────────
;(function () {
  window.__mineradioRunBootHooks = function () {
    // 钩子里可能又登记（例如被它调起的模块），跑完一轮再看一眼，最多三轮，避免互相激活死循环。
    for (var round = 0; round < 3; round++) {
      var hooks = window.__mineradioBootHooks || [];
      if (!hooks.length) break;
      window.__mineradioBootHooks = [];
      for (var i = 0; i < hooks.length; i++) {
        try { hooks[i](); } catch (error) { console.error('[Boot] hook failed: ' + (error && error.message || error)); }
      }
    }
    window.__mineradioBootFlushed = true;
  };
  if (document.readyState === 'complete') window.__mineradioRunBootHooks();
  else window.addEventListener('load', window.__mineradioRunBootHooks, { once: true });
})();

// ── 惰性加载运行时 ────────────────────────────────────────────────────────────
// 本文件与主清单模块共享同一个全局作用域（classic script）。它做三件事：
//   1. 提供 __mineradioEnsureLazyModule()，按需注入惰性特性入口（期 5 起是 ESM：
//      js/features/wallpaper/index.js，用 <script type="module"> 注入，onload 在模块求值后触发）并去重；
//   2. 给 index.html 的入口放「转发桩」——第一次点击先加载，再由真入口接手
//      （ESM 入口加载时自己把函数挂回 window，覆盖同名桩；桩内部会重新读 window[name]）；
//   3. 上次启用过壁纸的话补加载一次，别让壁纸在启动后不显示。
// lazyFiles 必须与 index-loader.js 的 lazyModulePaths 一致（前端守卫会核对）。
(function () {
  'use strict';
  var lazyFiles = ['js/features/wallpaper/index.js'];
  var lazyCacheBust = window.__mineradioModuleCacheBust || 'stable';
  var lazyLoaded = Object.create(null);
  var lazyLoading = Object.create(null);
  function isLazyFile(path) { return lazyFiles.indexOf(path) >= 0; }
  window.__mineradioLazyModuleLoaded = function (path) {
    return !!lazyLoaded[String(path || '')];
  };
  window.__mineradioEnsureLazyModule = function (path, reason) {
    path = String(path || '');
    if (!isLazyFile(path)) return Promise.resolve(false);
    if (lazyLoaded[path]) return Promise.resolve(true);
    if (lazyLoading[path]) return lazyLoading[path];
    lazyLoading[path] = new Promise(function (resolve, reject) {
      var el = document.createElement('script');
      // 惰性特性入口是 ESM（js/features/wallpaper/index.js）：必须显式声明 type=module，
      // 否则浏览器按 classic 解析到第一个 import 直接 SyntaxError。模块脚本的 load 事件
      // 在整张依赖图求值完之后才触发，下面的 resolve 时序与旧的 classic 注入一致。
      el.type = 'module';
      el.src = path + '?v=' + encodeURIComponent(lazyCacheBust);
      el.async = true;
      el.onload = function () {
        lazyLoaded[path] = true;
        lazyLoading[path] = null;
        resolve(true);
      };
      el.onerror = function () {
        lazyLoading[path] = null;
        if (window.console && typeof console.error === 'function') {
          console.error('[LazyModule] failed to load ' + path + ' (triggered by ' + (reason || 'unknown') + ')');
        }
        reject(new Error('LAZY_MODULE_LOAD_FAILED'));
      };
      document.body.appendChild(el);
    });
    return lazyLoading[path];
  };

  var WALLPAPER_ENGINE_MODULE = lazyFiles[0] || '';
  var WALLPAPER_ENGINE_SELECTION_KEY = 'mineradio-wallpaper-engine-selection-v1';
  // 与 wallpapers 模块里 normalizeWallpaperEngineSelection 的 active 判据保持一致：
  // active 必须为 true，且 id 归一化后正好 24 位 hex。
  // Mirrors the module's own active test: active === true and a 24-char hex id after normalising.
  function wallpaperEngineLooksActive() {
    try {
      var raw = JSON.parse(localStorage.getItem(WALLPAPER_ENGINE_SELECTION_KEY) || '{}');
      var id = String((raw && raw.id) || '').replace(/[^a-f0-9]/gi, '').slice(0, 24);
      return !!(raw && raw.active === true && id.length === 24);
    } catch (e) {
      return false;
    }
  }
  var wallpaperEntries = [
    'chooseWallpaperEngineDirectory',
    'chooseWallpaperEngineProjectFile',
    'closeWallpaperEngineLibrary',
    'closeWallpaperEngineProjectDetails',
    'deactivateWallpaperEngineBackground',
    'launchWallpaperEngineProjectDetails',
    'openWallpaperEngineLibrary',
    'refreshWallpaperEngineLibrary',
    'restoreHiddenWallpaperEngineItems',
    'retryWallpaperEngineNativeRun',
    'scheduleWallpaperEngineLibraryRender',
    'setWallpaperEngineVisualSetting'
  ];
  wallpaperEntries.forEach(function (name) {
    if (typeof window[name] === 'function') return;
    var stub = function () {
      var self = this;
      var args = arguments;
      return window.__mineradioEnsureLazyModule(WALLPAPER_ENGINE_MODULE, name).then(function () {
        var fn = window[name];
        if (typeof fn === 'function' && !fn.__mineradioLazyStub) return fn.apply(self, args);
        return undefined;
      }).catch(function () { return undefined; });
    };
    stub.__mineradioLazyStub = true;
    window[name] = stub;
  });
  // 自动恢复探测必须等镜像水合：壁纸选择键由 00d-user-prefs-mirror.js 在模块顶层从
  // user-prefs.json 回填，直接读 localStorage 会读到未水合状态。
  // 把探测登记进 boot 钩子：等模块跑完（localStorage 已水合）再查一次，命中才预载 WPE 模块。
  var probeWallpaperEngineLazyRestore = function () {
    try {
      if (WALLPAPER_ENGINE_MODULE && wallpaperEngineLooksActive()) {
        window.__mineradioEnsureLazyModule(WALLPAPER_ENGINE_MODULE, 'restore-active-selection').catch(function () { });
      }
    } catch (error) { }
  };
  if (typeof window.__mineradioDefer === 'function') window.__mineradioDefer(probeWallpaperEngineLazyRestore);
  else window.setTimeout(probeWallpaperEngineLazyRestore, 0);
})();

// 本文件排在全部模块之后（async=false 队列），执行到这里模块顶层都已跑完，直接 flush 一次。
// 与“最后模块 onload / window load”路径重复调用无害：hooks 数组首轮即清空。
if (typeof window.__mineradioRunBootHooks === 'function') window.__mineradioRunBootHooks();
