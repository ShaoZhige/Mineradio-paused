#!/usr/bin/env node
// 前端静态守卫：零依赖、只读源码，失败即阻断 CI。
//
// 拦截的四类「静默坏掉」——它们都不会报错、不会红测试、控制台也不提醒：
//   1. modulePaths / lazyModulePaths 与 public/js/modules/** 及 public 根预设不一致
//      （漏登记 = 文件永远不加载；重复登记 = 加载两次；登记了不存在的文件 = 启动即 404）；
//   2. 两个 classic 模块用了同名顶层 function/var/let/const（后加载的静默覆盖先加载的）；
//   3. public/index.html 的 on* 内联处理器调用了没有任何模块挂到全局的函数；
//   4. 7 份语言包 key 集合不一致 / 有空值 / 占位符不一致 / 新增 key 不是 snake_case。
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
      fail('manifest', `登记路径只能是 js/modules/**.js 或 public 根预设 *.js：${rel}（index-loader.js:${entry.line}）`);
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
