#!/usr/bin/env node
// frontend-guard / frontend-metrics 夹具回归：用临时目录构造最小 public/ 树，验证守卫的正反例。
// 夹具落在 node_modules/.cache/test-fixtures/frontend-guard/（已 gitignore），不触碰真实前端源码。
// 用法：node scripts/test-frontend-guard.mjs
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const GUARD = path.join(ROOT, 'scripts', 'frontend-guard.mjs');
const METRICS = path.join(ROOT, 'scripts', 'frontend-metrics.mjs');
const FIX = path.join(ROOT, 'node_modules', '.cache', 'test-fixtures', 'frontend-guard');
const LANGS = ['zh_cn', 'zh_tw', 'zh_hk', 'en_us', 'es_es', 'ja_jp', 'ru_ru'];

fs.rmSync(FIX, { recursive: true, force: true });
fs.mkdirSync(FIX, { recursive: true });

function write(base, rel, content) {
  const full = path.join(base, rel);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, content);
}

const BASE = path.join(FIX, 'base');
const loaderSource = [
  '// fixture loader',
  '(function loadMineradioIndexModules() {',
  '  const modulePaths = [',
  "    'js/modules/a.js',",
  "    'js/modules/b.js',",
  "    'preset.js',",
  '  ];',
  '  const lazyModulePaths = [',
  "    'js/modules/lazy.js',",
  '  ];',
  '  const lazyRuntimeSource = `',
  '    window.__lazyStub = function () {};',
  '  `;',
  '})();',
].join('\n');
write(BASE, 'public/js/index-loader.js', loaderSource);
write(BASE, 'public/js/modules/a.js', [
  "'use strict';",
  'function alpha() { return 1; }',
  'var shared = 1, multi = 2;',
  '(function (root) {',
  '  root.publishedFromRoot = function () {};',
  '})(window);',
].join('\n'));
write(BASE, 'public/js/modules/b.js', [
  "'use strict';",
  'function beta() { return alpha() + shared; }',
  'var tpl = `',
  'var fakeInTemplate = 1;',
  'function fakeFnInTemplate() {}',
  '`;',
  '/*',
  'var fakeInComment = 1;',
  'function fakeFnInComment() {}',
  '*/',
].join('\n'));
write(BASE, 'public/js/modules/lazy.js', [
  "'use strict';",
  'function lazyThing() { return beta(); }',
].join('\n'));
write(BASE, 'public/preset.js', "'use strict';\nvar presetValue = 1;\n");
const baseHtml = [
  '<!doctype html>',
  '<html><body>',
  '<button onclick="alpha()">a</button>',
  '<button onclick="beta({ manual: true })">b</button>',
  '<button onclick="publishedFromRoot()">r</button>',
  '<button onclick="__lazyStub()">s</button>',
  '</body></html>',
].join('\n');
write(BASE, 'public/index.html', baseHtml);
for (const lang of LANGS) {
  write(BASE, `public/locales/${lang}.json`, JSON.stringify({ ok_key: 'OK', greet: 'Hello {name}' }, null, 2));
}

let passed = 0;
let failed = 0;
function expect(label, cond) {
  if (cond) passed += 1;
  else {
    failed += 1;
    console.error(`FAIL ${label}`);
  }
}

let caseSeq = 0;
function makeCase(name, mutate) {
  caseSeq += 1;
  const dir = path.join(FIX, `case-${caseSeq}-${name}`);
  fs.cpSync(BASE, dir, { recursive: true });
  if (mutate) mutate(dir);
  return dir;
}
function run(script, args) {
  const r = spawnSync(process.execPath, [script, ...args], { cwd: ROOT, encoding: 'utf8' });
  return { status: r.status, out: `${r.stdout || ''}${r.stderr || ''}` };
}
function expectOk(label, dir) {
  const r = run(GUARD, ['--root', dir]);
  expect(`${label} → exit 0 (got ${r.status}: ${r.out.split('\n')[0]})`, r.status === 0 && r.out.includes('[frontend-guard] OK'));
}
function expectFail(label, dir, needle) {
  const r = run(GUARD, ['--root', dir]);
  expect(`${label} → exit 1 含 "${needle}" (got ${r.status})`, r.status === 1 && r.out.includes(needle));
}

expectOk('基线夹具', BASE);

expectFail('漏登记模块', makeCase('unregistered', (dir) => {
  write(dir, 'public/js/modules/extra.js', "'use strict';\nfunction extra() {}\n");
}), '磁盘上存在但清单未登记：public/js/modules/extra.js');

expectFail('登记了不存在的文件', makeCase('missing-file', (dir) => {
  const loader = fs.readFileSync(path.join(dir, 'public/js/index-loader.js'), 'utf8');
  fs.writeFileSync(
    path.join(dir, 'public/js/index-loader.js'),
    loader.replace("'preset.js',", "'preset.js',\n    'js/modules/ghost.js',"),
  );
}), '登记的文件不存在：public/js/modules/ghost.js');

expectFail('重复登记', makeCase('duplicate-entry', (dir) => {
  const loader = fs.readFileSync(path.join(dir, 'public/js/index-loader.js'), 'utf8');
  fs.writeFileSync(
    path.join(dir, 'public/js/index-loader.js'),
    loader.replace("'js/modules/a.js',", "'js/modules/a.js',\n    'js/modules/a.js',"),
  );
}), '重复登记 public/js/modules/a.js');

expectFail('顶层函数重名', makeCase('dup-function', (dir) => {
  write(dir, 'public/js/modules/b.js', "'use strict';\nfunction alpha() { return 2; }\n");
}), '顶层全局名重复：alpha');

expectFail('var 多声明符里的重名', makeCase('dup-var-declarator', (dir) => {
  write(dir, 'public/js/modules/b.js', "'use strict';\nvar x = 1, multi = 2;\n");
}), '顶层全局名重复：multi');

expectFail('内联处理器调用未定义函数', makeCase('missing-handler', (dir) => {
  write(dir, 'public/index.html', baseHtml + '\n<button onclick="ghostHandler(1)">g</button>');
}), 'ghostHandler');

expectFail('多行内联处理器里的未定义函数', makeCase('missing-handler-complex', (dir) => {
  write(
    dir,
    'public/index.html',
    baseHtml + "\n<button onclick=\"if(event.key==='Enter'){event.preventDefault();ghostEnter('x')}\">g</button>",
  );
}), 'ghostEnter');

const metricsRun = run(METRICS, ['--root', BASE, '--json']);
let metrics = null;
try {
  metrics = JSON.parse(metricsRun.out);
} catch {
  metrics = null;
}
expect('metrics --json 可解析', metricsRun.status === 0 && metrics !== null);
expect('metrics 统计注册条数', metrics && metrics['classic.registered_eager'] === 3 && metrics['classic.registered_lazy'] === 1);
expect('metrics 统计模块与预设', metrics && metrics['classic.modules_on_disk'] === 3 && metrics['classic.presets_on_disk'] === 1);
expect('metrics 统计顶层声明', metrics && metrics['js.top_functions'] === 3 && metrics['js.top_variables'] === 4);
expect('metrics 统计内联处理器', metrics && metrics['html.inline_handlers'] === 4);
expect('metrics 统计语言键数', metrics && metrics['locales.files'] === 7 && metrics['locales.keys_per_file'] === 2);

expectFail('语言包缺 key', makeCase('locale-missing', (dir) => {
  write(dir, 'public/locales/en_us.json', JSON.stringify({ ok_key: 'OK' }, null, 2));
}), 'en_us.json 缺少 1 个 key：greet');

expectFail('语言包多 key', makeCase('locale-extra', (dir) => {
  write(dir, 'public/locales/en_us.json', JSON.stringify({ ok_key: 'OK', greet: 'Hello {name}', extra_key: 'x' }, null, 2));
}), 'en_us.json 多出 1 个');

expectFail('语言包空值', makeCase('locale-empty', (dir) => {
  write(dir, 'public/locales/ja_jp.json', JSON.stringify({ ok_key: '', greet: 'Hello {name}' }, null, 2));
}), 'ja_jp.json 有 1 个空字符串值：ok_key');

expectFail('语言包占位符不一致', makeCase('locale-placeholder', (dir) => {
  write(dir, 'public/locales/es_es.json', JSON.stringify({ ok_key: 'OK', greet: 'Hola {nombre}' }, null, 2));
}), '占位符不一致');

expectFail('语言包新增 camelCase key', makeCase('locale-camel', (dir) => {
  for (const lang of LANGS) {
    write(dir, `public/locales/${lang}.json`, JSON.stringify({ ok_key: 'OK', greet: 'Hello {name}', badCamelKey: 'x' }, null, 2));
  }
}), '不是 snake_case：badCamelKey');

expectFail('语言包非法 JSON', makeCase('locale-bad-json', (dir) => {
  write(dir, 'public/locales/ru_ru.json', '{ broken');
}), 'ru_ru.json: invalid JSON');

// ── ESM 叶子模块规则（js/core、js/features/**…） ──────────────────────────────

expectOk('ESM 合规模块与相对 import', makeCase('esm-ok', (dir) => {
  write(dir, 'public/js/core/util.js', 'export function helper() { return 1; }\n');
  write(dir, 'public/js/core/feature.js', "import { helper } from './util.js';\nexport const value = helper();\n");
}));

expectOk('ESM 可写 classic 已声明的共享全局状态', makeCase('esm-shared-state', (dir) => {
  write(dir, 'public/js/core/state.js', 'export function clear() { window.shared = 0; }\n');
}));

expectOk('legacy 桥挂的 window 名算内联处理器实现方', makeCase('esm-bridge-implements', (dir) => {
  write(dir, 'public/js/legacy/bridge.js', 'export function install() {}\nwindow.ghostBridge = install;\n');
  write(dir, 'public/index.html', baseHtml + '\n<button onclick="ghostBridge()">b</button>');
}));

expectFail('ESM 缺 export', makeCase('esm-no-export', (dir) => {
  write(dir, 'public/js/features/a/x.js', 'const x = 1;\n');
}), '没有任何 export');

expectFail('ESM 往 window 发布新全局', makeCase('esm-window-new', (dir) => {
  write(dir, 'public/js/core/x.js', 'export function f() {}\nwindow.freshGlobal = f;\n');
}), '不得往 window 发布新全局');

expectFail('ESM 顶层 var', makeCase('esm-top-var', (dir) => {
  write(dir, 'public/js/core/v.js', 'var legacy = 1;\nexport const v = legacy;\n');
}), '顶层用了 var');

expectFail('ESM import 缺 .js 后缀', makeCase('esm-import-no-ext', (dir) => {
  write(dir, 'public/js/core/a.js', "import { x } from './b';\nexport const y = x;\n");
}), '必须带 .js 后缀');

expectFail('ESM import 目标不存在', makeCase('esm-import-missing', (dir) => {
  write(dir, 'public/js/core/a.js', "import { x } from './missing.js';\nexport const y = x;\n");
}), 'import 目标不存在');

expectFail('ESM import 裸包名', makeCase('esm-import-bare', (dir) => {
  write(dir, 'public/js/core/a.js', "import { x } from 'lodash';\nexport const y = x;\n");
}), '必须是相对路径');

expectFail('features 跨特性互相 import', makeCase('esm-cross-feature', (dir) => {
  write(dir, 'public/js/features/a/x.js', 'export const a = 1;\n');
  write(dir, 'public/js/features/b/y.js', "import { a } from '../a/x.js';\nexport const b = a;\n");
}), '违反依赖方向');

expectFail('core 反向依赖 features', makeCase('esm-core-to-feature', (dir) => {
  write(dir, 'public/js/features/a/x.js', 'export const a = 1;\n');
  write(dir, 'public/js/core/c.js', "import { a } from '../features/a/x.js';\nexport const c = a;\n");
}), 'core 不得 import');

expectOk('store 纯数据模块合规', makeCase('store-ok', (dir) => {
  write(dir, 'public/js/store/playback.js', 'export const keys = ["playing"];\nexport function get() { return keys; }\n');
}));

expectFail('store 直接访问 window', makeCase('store-dom', (dir) => {
  write(dir, 'public/js/store/bad.js', 'export function peek() { return window.playing; }\n');
}), '不得直接使用 window');

expectFail('store 直接访问 document', makeCase('store-document', (dir) => {
  write(dir, 'public/js/store/bad.js', 'export function peek() { return document.title; }\n');
}), '不得直接使用 document');

expectOk('core/storage.js 是唯一允许直接访问 localStorage 的 core 模块', makeCase('core-storage-allowed', (dir) => {
  write(dir, 'public/js/core/storage.js', 'export function readRaw(key) { try { return localStorage.getItem(key); } catch (e) { return null; } }\n');
  write(dir, 'public/js/core/other.js', "import { readRaw } from './storage.js';\nexport function peek() { return readRaw('k'); }\n");
}));

expectFail('core 其他模块直接访问 localStorage', makeCase('core-storage-forbidden', (dir) => {
  write(dir, 'public/js/core/other.js', "export function peek() { return localStorage.getItem('k'); }\n");
}), '不得直接使用 localStorage');

expectFail('core 其他模块直接访问 sessionStorage', makeCase('core-session-forbidden', (dir) => {
  write(dir, 'public/js/core/other.js', "export function peek() { return sessionStorage.getItem('k'); }\n");
}), '不得直接使用 sessionStorage');

expect('夹具清理前保留基线', fs.existsSync(BASE));

if (failed > 0) {
  console.error(`frontend-guard fixtures: ${failed} failed / ${passed} passed`);
  process.exit(1);
}
console.log(`frontend-guard fixtures: ${passed} assertions passed`);
