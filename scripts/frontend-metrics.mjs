#!/usr/bin/env node
// 前端度量：只输出数字，不做断言。用于每期对比「全局作用域 / 监听器 / 内联事件」的下降曲线。
// 输出到 stdout 作为 CI 日志；不改仓库文件。
//
// 用法：node scripts/frontend-metrics.mjs [--root <dir>] [--json]
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { scanPublicTree, scanInlineHandlers, loadLocales } from './lib/frontend-spec.mjs';

function parseArgs(argv) {
  const opts = { root: path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..'), json: false };
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--root') {
      opts.root = path.resolve(argv[i + 1]);
      i += 1;
    } else if (argv[i] === '--json') {
      opts.json = true;
    }
  }
  return opts;
}

function countMatches(text, re) {
  const matches = text.match(re);
  return matches ? matches.length : 0;
}

function sumLines(files) {
  let lines = 0;
  for (const file of files) lines += file.lines;
  return lines;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const root = opts.root;
  const tree = scanPublicTree(root);

  const modules = [...tree.files.values()].filter((f) => f.kind === 'module');
  const presets = [...tree.files.values()].filter((f) => f.kind === 'root-preset');
  let topFunctions = 0;
  let topVariables = 0;
  let topClasses = 0;
  let globalExports = 0;
  let addEventListener = 0;
  let removeEventListener = 0;
  let abortController = 0;
  let resizeObserver = 0;
  let requestAnimationFrame = 0;
  let windowAssigns = 0;
  let heuristicInnerHtml = 0;
  let esmModules = 0;

  // ESM 入口与 legacy/ 过渡层（js/main.js、js/legacy/*.js）：统计文件数与行数，
  // 作为双轨迁移「legacy 清单缩短、ESM 侧增长」的曲线。
  const esmEntryFiles = [];
  const esmDirs = [path.join(root, 'public/js'), path.join(root, 'public/js/legacy')];
  for (const dir of esmDirs) {
    if (!fs.existsSync(dir)) continue;
    for (const name of fs.readdirSync(dir)) {
      if (!name.endsWith('.js')) continue;
      const full = path.join(dir, name);
      if (!fs.statSync(full).isFile()) continue;
      // index-loader.js 是 classic（清空后由 legacy-manifest 接管），不计入 ESM。
      if (name === 'index-loader.js' || name.startsWith('preload-')) continue;
      esmEntryFiles.push({ relPath: path.relative(root, full).split(path.sep).join('/'), source: fs.readFileSync(full, 'utf8') });
    }
  }
  const esmEntryCount = esmEntryFiles.filter((f) => /^\s*(import|export)\s/m.test(f.source)).length;

  for (const file of [...modules, ...presets]) {
    for (const decl of file.declarations) {
      if (decl.kind === 'function') topFunctions += 1;
      else if (decl.kind === 'class') topClasses += 1;
      else topVariables += 1;
    }
    globalExports += file.globalExports.length;
    addEventListener += countMatches(file.source, /\.addEventListener\s*\(/g);
    removeEventListener += countMatches(file.source, /\.removeEventListener\s*\(/g);
    abortController += countMatches(file.source, /\bAbortController\b/g);
    resizeObserver += countMatches(file.source, /\bResizeObserver\b/g);
    requestAnimationFrame += countMatches(file.source, /\brequestAnimationFrame\s*\(/g);
    windowAssigns += countMatches(file.source, /\bwindow\.[A-Za-z_$][\w$]*\s*=(?!=)/g);
    heuristicInnerHtml += countMatches(file.source, /\.innerHTML\s*=/g);
    if (/^\s*export\s/m.test(file.source)) esmModules += 1;
  }

  const cssDir = path.join(root, 'public', 'css');
  const cssFiles = fs.existsSync(cssDir)
    ? fs.readdirSync(cssDir).filter((name) => name.endsWith('.css'))
    : [];
  let cssLines = 0;
  let zIndexRaw = 0;
  for (const name of cssFiles) {
    const text = fs.readFileSync(path.join(cssDir, name), 'utf8');
    cssLines += text.split(/\r?\n/).length;
    zIndexRaw += countMatches(text, /z-index\s*:\s*\d+/g);
  }

  const htmlPath = path.join(root, 'public', 'index.html');
  const html = fs.readFileSync(htmlPath, 'utf8');
  const handlers = scanInlineHandlers(html);
  const handlerNames = new Set();
  for (const handler of handlers) handlerNames.add(handler.code.trim());

  const locales = loadLocales(root);
  const localeKeys = locales.find((entry) => entry.lang === 'zh_cn');

  const metrics = {
    'classic.registered_eager': tree.manifest.eager.length,
    'classic.registered_lazy': tree.manifest.lazy.length,
    'classic.modules_on_disk': modules.length,
    'classic.presets_on_disk': presets.length,
    'classic.esm_files': esmModules,
    'esm.entry_files': esmEntryCount,
    'esm.entry_lines': esmEntryFiles.reduce((acc, f) => acc + f.source.split('\n').length, 0),
    'esm.leaf_files': tree.esmFiles.size,
    'esm.leaf_lines': [...tree.esmFiles.values()].reduce((acc, f) => acc + f.lines, 0),
    'js.module_lines': sumLines(modules),
    'js.preset_lines': sumLines(presets),
    'js.top_functions': topFunctions,
    'js.top_variables': topVariables,
    'js.top_classes': topClasses,
    'js.global_exports': globalExports,
    'js.window_assignments': windowAssigns,
    'js.inner_html_writes': heuristicInnerHtml,
    'js.add_event_listener': addEventListener,
    'js.remove_event_listener': removeEventListener,
    'js.abort_controller': abortController,
    'js.resize_observer': resizeObserver,
    'js.request_animation_frame': requestAnimationFrame,
    'html.inline_handlers': handlers.length,
    'html.inline_handler_texts': handlerNames.size,
    'html.data_i18n': countMatches(html, /\sdata-i18n(?:-attr)?\s*=/g),
    'css.files': cssFiles.length,
    'css.lines': cssLines,
    'css.raw_z_index': zIndexRaw,
    'locales.files': locales.filter((entry) => !entry.error).length,
    'locales.keys_per_file': localeKeys && localeKeys.keys ? localeKeys.keys.length : 0,
  };

  if (opts.json) {
    console.log(JSON.stringify(metrics, null, 2));
    return;
  }
  console.log('[frontend-metrics] ' + root);
  for (const [name, value] of Object.entries(metrics)) {
    console.log('[frontend-metrics] ' + name.padEnd(28) + ' = ' + value);
  }
}

try {
  main();
} catch (err) {
  console.error('[frontend-metrics] ERROR: ' + (err && err.stack ? err.stack : err));
  process.exit(2);
}
