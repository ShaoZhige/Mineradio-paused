#!/usr/bin/env node
// 前端静态守卫：零依赖、只读源码，失败即阻断 CI。
//
// 拦截的四类「静默坏掉」——它们都不会报错、不会红测试、控制台也不提醒：
//   1. modulePaths / lazyModulePaths 与 public/js/modules/** 及 public 根预设不一致
//      （漏登记 = 文件永远不加载；重复登记 = 加载两次；登记了不存在的文件 = 启动即 404）；
//   2. 两个 classic 模块用了同名顶层 function/var/let/const（后加载的静默覆盖先加载的）；
//   3. public/index.html 的 on* 内联处理器调用了没有任何模块挂到全局的函数；
//   4. 7 份语言包 key 集合不一致 / 有空值 / 占位符不一致 / 新增 key 不是 snake_case；
//   5. ESM 叶子模块（js/core、js/store、js/ui、js/features）不合规：没有 export、往 window
//      发布新全局（已登记的懒加载特性入口及其同目录模块白名单除外，见规则 5 注释）、顶层 var、
//      import 不是带 .js 的相对路径或目标不存在、违反依赖方向；
//   6. js/store/** 直接使用 document / window / localStorage（store 只放纯数据与订阅）；
//   7. js/core/** 除 core/storage.js 外直接使用 localStorage / sessionStorage。
//
// 用法：node scripts/frontend-guard.mjs [--root <dir>]
// 退出码：0 全部通过；1 有违规；2 用法错误或读取失败。
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  LOCALE_LANGS,
  scanPublicTree,
  loadLocales,
  scanInlineHandlers,
  extractHandlerCalls,
  scanGlobalExports,
  stripComments,
} from './lib/frontend-spec.mjs';

// 历史上已存在的非 snake_case 语言 key（`local_playlist_error_*` 全大写后缀）。
// 只增不改：新 key 不允许再加进来，确实要改存量 key 时先在全仓库同步替换。
const LEGACY_NON_SNAKE_KEYS = new Set([
  'local_playlist_error_DIALOG_FAILED',
  'local_playlist_error_EXPORT_TASK_FAILED',
  'local_playlist_error_FILE_NOT_FOUND',
  'local_playlist_error_FILE_TOO_LARGE',
  'local_playlist_error_IMPORT_TASK_FAILED',
  'local_playlist_error_INVALID_EXPORT_PATH',
  'local_playlist_error_NOT_A_FILE',
  'local_playlist_error_NOT_ABSOLUTE',
  'local_playlist_error_NOT_AUDIO',
  'local_playlist_error_NO_PLAYLIST_FILES',
  'local_playlist_error_NO_TRACKS',
  'local_playlist_error_PLAYLIST_IMPORT_FAILED',
  'local_playlist_error_READ_FAILED',
  'local_playlist_error_TOO_MANY_FILES',
  'local_playlist_error_TOO_MANY_TRACKS',
  'local_playlist_error_UNREADABLE',
  'local_playlist_error_UNSUPPORTED_PLAYLIST_FORMAT',
  'local_playlist_error_WRITE_FAILED',
]);

const SNAKE_KEY = /^[a-z0-9]+(?:_[a-z0-9]+)*$/;

function parseArgs(argv) {
  let root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--root') {
      const value = argv[i + 1];
      if (!value) {
        console.error('[frontend-guard] --root 需要目录参数');
        process.exit(2);
      }
      root = path.resolve(value);
      i += 1;
    } else {
      console.error('[frontend-guard] 未知参数: ' + arg);
      process.exit(2);
    }
  }
  return { root };
}

function placeholdersOf(text) {
  const names = [];
  const re = /\{([A-Za-z0-9_]+)\}/g;
  let match;
  while ((match = re.exec(String(text)))) names.push(match[1]);
  return names.sort().join(',');
}

function main() {
  const { root } = parseArgs(process.argv.slice(2));
  const failures = [];
  const fail = (rule, message) => failures.push({ rule, message });
  let checks = 0;

  // ── 1. 模块清单 vs 磁盘 ────────────────────────────────────────────────────
  const tree = scanPublicTree(root);
  const { eager, lazy } = tree.manifest;
  const registered = new Map();
  for (const entry of [...eager.map((e) => ({ ...e, kind: 'eager' })), ...lazy.map((e) => ({ ...e, kind: 'lazy' }))]) {
    checks += 1;
    const rel = entry.value;
    if (registered.has(rel)) {
      fail('manifest', `重复登记 public/${rel}（index-loader.js:${registered.get(rel)} 与 :${entry.line}）`);
    } else {
      registered.set(rel, entry.line);
    }
    const abs = path.join(root, 'public', rel);
    if (!fs.existsSync(abs) || !fs.statSync(abs).isFile()) {
      fail('manifest', `登记的文件不存在：public/${rel}（index-loader.js:${entry.line}）`);
    }
    if (!rel.startsWith('js/modules/') && !/^[^/]+\.js$/.test(rel)) {
      // 惰性 ESM 特性入口（期 5 起）：lazyModulePaths 允许登记 js/features/<特性>/index.js，
      // 由 runtime-lazy.js 以 <script type="module"> 注入；eager 清单仍只收 classic 模块。
      const isLazyFeatureEntry = entry.kind === 'lazy' && /^js\/features\/[^/]+\/index\.js$/.test(rel);
      if (!isLazyFeatureEntry) {
        fail('manifest', `登记路径只能是 js/modules/**.js、public 根预设 *.js，或惰性清单里的 js/features/<特性>/index.js：${rel}（index-loader.js:${entry.line}）`);
      }
    }
  }
  for (const rel of [...tree.diskModules, ...tree.diskRootScripts]) {
    checks += 1;
    const short = rel.replace(/^public\//, '');
    if (!registered.has(short)) {
      fail('manifest', `磁盘上存在但清单未登记：${rel}（漏登记就不会被加载，请加进 index-loader.js）`);
    }
  }

  // ── 2. 顶层全局声明重名 ────────────────────────────────────────────────────
  const owner = new Map();
  for (const file of tree.files.values()) {
    for (const decl of file.declarations) {
      checks += 1;
      const prev = owner.get(decl.name);
      if (prev) {
        fail(
          'globals',
          `顶层全局名重复：${decl.name} 同时声明于 ${prev.rel}:${prev.line} 与 ${file.relPath}:${decl.line}（后加载的会静默覆盖先加载的）`,
        );
      } else {
        owner.set(decl.name, { rel: file.relPath, line: decl.line });
      }
    }
  }

  // ── 3. index.html 内联 on* 处理器可达性 ────────────────────────────────────
  const htmlPath = path.join(root, 'public', 'index.html');
  const html = fs.readFileSync(htmlPath, 'utf8');
  const handlers = scanInlineHandlers(html);
  const providers = new Set();
  for (const file of tree.files.values()) {
    for (const decl of file.declarations) providers.add(decl.name);
    for (const exp of file.globalExports) providers.add(exp.name);
  }
  // index-loader.js 里的懒加载桩会往 window 挂入口（脚本内容在模板字符串里，单独扫）。
  for (const exp of scanGlobalExports(tree.loaderSource)) providers.add(exp.name);
  // ESM 模块本身不写 window，但兼容桥（js/legacy/bridge.js）会 `window.X = ...` 把迁移后的
  // 函数挂回全局：这些名字同样算内联处理器的实现方。
  for (const file of [...tree.esmFiles.values(), ...tree.legacyFiles.values()]) {
    for (const exp of file.globalExports) providers.add(exp.name);
  }
  for (const handler of handlers) {
    checks += 1;
    const called = extractHandlerCalls(handler.code);
    const bare = handler.code.trim();
    if (called.length === 0 && /^[A-Za-z_$][\w$]*$/.test(bare)) called.push(bare);
    for (const name of called) {
      if (!providers.has(name)) {
        fail(
          'inline-handler',
          `public/index.html:${handler.line} 的 ${handler.attr} 调用了没有任何模块声明的全局函数 ${name}（${handler.code.slice(0, 60)}）`,
        );
      }
    }
  }

  // ── 4. 7 语言包一致性 ──────────────────────────────────────────────────────
  const locales = loadLocales(root);
  const byLang = new Map(locales.map((entry) => [entry.lang, entry]));
  for (const entry of locales) {
    if (entry.error) fail('locale', `${entry.lang}.json: ${entry.error}`);
  }
  const base = byLang.get('zh_cn');
  if (base && base.keys) {
    const baseSet = new Set(base.keys);
    const basePlaceholders = new Map(base.keys.map((key) => [key, placeholdersOf(base.data[key])]));
    for (const key of base.keys) {
      checks += 1;
      if (!SNAKE_KEY.test(key) && !LEGACY_NON_SNAKE_KEYS.has(key)) {
        fail('locale', `zh_cn.json 的 key 不是 snake_case：${key}（新增 key 一律小写下划线）`);
      }
    }
    for (const lang of LOCALE_LANGS) {
      const entry = byLang.get(lang);
      if (!entry || !entry.keys) continue;
      const current = new Set(entry.keys);
      const missing = base.keys.filter((key) => !current.has(key));
      const extra = entry.keys.filter((key) => !baseSet.has(key));
      if (missing.length) {
        fail('locale', `${lang}.json 缺少 ${missing.length} 个 key：${missing.slice(0, 5).join(', ')}${missing.length > 5 ? ' …' : ''}`);
      }
      if (extra.length) {
        fail('locale', `${lang}.json 多出 ${extra.length} 个 zh_cn 没有的 key：${extra.slice(0, 5).join(', ')}${extra.length > 5 ? ' …' : ''}`);
      }
      if (entry.emptyKeys.length) {
        fail('locale', `${lang}.json 有 ${entry.emptyKeys.length} 个空字符串值：${entry.emptyKeys.slice(0, 5).join(', ')}`);
      }
      if (entry.nonStringKeys.length) {
        fail('locale', `${lang}.json 有 ${entry.nonStringKeys.length} 个非字符串值：${entry.nonStringKeys.slice(0, 5).join(', ')}`);
      }
      for (const key of entry.keys) {
        checks += 1;
        if (basePlaceholders.has(key) && typeof entry.data[key] === 'string') {
          const actual = placeholdersOf(entry.data[key]);
          const expected = basePlaceholders.get(key);
          if (actual !== expected) {
            fail('locale', `${lang}.json 的 ${key} 占位符不一致：期望 {${expected}}，实际 {${actual}}`);
          }
        }
      }
    }
  }

  // ── 5. ESM 叶子模块规范（js/core、js/store、js/ui、js/features）────────────────
  // 这些目录是「ESM 先行」的落点：模块自己 export，全局兼容由 js/legacy/bridge.js 集中挂。
  //
  // 唯一例外：惰性加载的特性入口（lazyModulePaths 登记的 js/features/<特性>/index.js）不在启动图里，
  // 不能经 bridge.js 提前 import（那会把整块特性拉进首屏），只能在首次懒加载时自己把对外入口挂回
  // window —— 入口模块加载时覆盖 runtime-lazy.js 预置的转发桩，同目录的懒加载模块可能写调试钩子
  // （如 window.__mineradio*Diagnostics）。白名单按目录收窄、只收已在 lazyModulePaths 登记的特性，
  // 且登记项必须真在清单里，否则直接报错。
  const lazySet = new Set(lazy.map((e) => e.value));
  const ESM_LAZY_ENTRY_MOUNTERS = new Set([
    'public/js/features/wallpaper/index.js',
  ]);
  const lazyMounterDirs = new Set([...ESM_LAZY_ENTRY_MOUNTERS].map((rel) => rel.replace(/[^/]+$/, '')));
  const isLazyFeatureFile = (relPath) => ESM_LAZY_ENTRY_MOUNTERS.has(relPath)
    || [...lazyMounterDirs].some((dir) => relPath.startsWith(dir));
  for (const file of tree.esmFiles.values()) {
    checks += 1;
    if (!file.hasExport) {
      fail('esm', `${file.relPath} 没有任何 export（这些目录下的 .js 必须是 ES module；漏了 export 浏览器按 script 解析会直接 SyntaxError）`);
    }
    checks += 1;
    if (ESM_LAZY_ENTRY_MOUNTERS.has(file.relPath) && !lazySet.has(file.relPath.replace(/^public\//, ''))) {
      fail('esm', `${file.relPath} 在惰性入口白名单里，但没有登记到 public/js/index-loader.js 的 lazyModulePaths（入口不会被加载）`);
    }
    // 允许写「classic 模块已声明的共享全局状态」（如 sleep-timer 把 00-core-stores 的 `playing`
    // 置 false）；不允许 ESM 自己往 window 上发布新名字——对外接口一律 export，由 bridge 挂
    //（惰性特性入口及其同目录模块白名单除外，见上）。
    const newGlobals = file.globalExports.filter((e) => !owner.has(e.name));
    if (newGlobals.length && !isLazyFeatureFile(file.relPath)) {
      const names = newGlobals.map((e) => `window.${e.name}（第 ${e.line} 行）`).join('、');
      fail('esm', `${file.relPath} 不得往 window 发布新全局 ${names}：ESM 模块只 export，需要全局名的由 js/legacy/bridge.js 统一挂`);
    }
    const topVars = file.declarations.filter((d) => d.kind === 'var');
    if (topVars.length) {
      fail('esm', `${file.relPath} 顶层用了 var（从第 ${topVars[0].line} 行起）：ESM 模块作用域请用 const/let`);
    }
    for (const imp of file.imports) {
      checks += 1;
      if (!imp.specifier.startsWith('.')) {
        fail('esm', `${file.relPath}:${imp.line} 的 import 必须是相对路径：${imp.specifier}（零构建，裸包名浏览器解析不了）`);
        continue;
      }
      if (!imp.specifier.endsWith('.js')) {
        fail('esm', `${file.relPath}:${imp.line} 的 import 必须带 .js 后缀：${imp.specifier}`);
        continue;
      }
      const target = path.posix.normalize(path.posix.join(path.posix.dirname(file.relPath), imp.specifier));
      if (!fs.existsSync(path.join(root, target)) || !fs.statSync(path.join(root, target)).isFile()) {
        fail('esm', `${file.relPath}:${imp.line} 的 import 目标不存在：${imp.specifier} → ${target}`);
        continue;
      }
      // 依赖方向：core 是地基（不得依赖 features/store/ui）；features 之间互不 import。
      if (file.relPath.startsWith('public/js/core/') && /^public\/js\/(features|store|ui)\//.test(target)) {
        fail('esm', `${file.relPath}:${imp.line} 违反依赖方向：core 不得 import ${target}`);
      }
      const ownFeature = /^public\/js\/features\/([^/]+)\//.exec(file.relPath);
      const targetFeature = /^public\/js\/features\/([^/]+)\//.exec(target);
      if (ownFeature && targetFeature && ownFeature[1] !== targetFeature[1]) {
        fail('esm', `${file.relPath}:${imp.line} 违反依赖方向：features/${ownFeature[1]} 不得 import features/${targetFeature[1]}（共用的放下层 core）`);
      }
    }
  }

  // ── 5b. store 层纯数据约束（方案 02 §4.2）──────────────────────────────────
  // js/store/** 只放状态与订阅：不碰 DOM / window / localStorage（持久化留在 features / core），
  // 这既保证 Node 单测能直接 import，也防止 store 反向依赖浏览器环境。
  const STORE_FORBIDDEN = /\b(document|window|localStorage|sessionStorage)\b/;
  for (const file of tree.esmFiles.values()) {
    if (!file.relPath.startsWith('public/js/store/')) continue;
    checks += 1;
    const forbidden = STORE_FORBIDDEN.exec(stripComments(file.source));
    if (forbidden) {
      fail(
        'store-layer',
        `${file.relPath} 是 store 层，不得直接使用 ${forbidden[1]}（纯数据 + 订阅；DOM 与持久化留给 features / core）`,
      );
    }
  }

  // ── 5c. core 层存储访问收口（方案 02 §4.2 / §5「core/storage.js 收编」）──────
  // core/ 下只有 core/storage.js 可以直接碰 localStorage/sessionStorage：其余 core 模块
  // （i18n 等）一律经它读写，隐私模式/配额满的兜底只此一处，Node 单测也只需给它一个桩。
  const CORE_STORAGE_ALLOWED = 'public/js/core/storage.js';
  const CORE_STORAGE_FORBIDDEN = /\b(localStorage|sessionStorage)\b/;
  for (const file of tree.esmFiles.values()) {
    if (!file.relPath.startsWith('public/js/core/') || file.relPath === CORE_STORAGE_ALLOWED) continue;
    checks += 1;
    const forbidden = CORE_STORAGE_FORBIDDEN.exec(stripComments(file.source));
    if (forbidden) {
      fail(
        'core-storage',
        `${file.relPath} 不得直接使用 ${forbidden[1]}（core 层只允许 core/storage.js 碰存储，其余经它读写）`,
      );
    }
  }

  if (failures.length) {
    for (const item of failures) console.error(`[frontend-guard] FAIL ${item.rule}: ${item.message}`);
    console.error(`[frontend-guard] FAILED — ${failures.length} 个问题（共检查 ${checks} 项）`);
    process.exit(1);
  }
  console.log(
    `[frontend-guard] OK — 清单 ${registered.size} 条 / 顶层声明 ${owner.size} 个 / 内联处理器 ${handlers.length} 个 / 语言包 ${LOCALE_LANGS.length} 份（共 ${checks} 项检查）`,
  );
}

try {
  main();
} catch (err) {
  console.error('[frontend-guard] ERROR: ' + (err && err.stack ? err.stack : err));
  process.exit(2);
}
