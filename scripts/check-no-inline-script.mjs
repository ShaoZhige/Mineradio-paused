// 防回流守卫：禁止用 `el.text =` / `el.textContent =` 给动态创建的 <script> 写内联脚本。
//
// 背景（2027-01-02）：去掉 CSP `script-src 'unsafe-inline'` 后，`index-loader.js` 曾用
// `boot.text = ...` / `runtime.text = ...` 注入两段内联脚本。CSP 会把它们整段拦截，
// `__mineradioDefer` / `__mineradioRunBootHooks` 从未定义，所有 boot 钩子（面板滚动懒
// 渲染、弹窗背景关闭等）静默失效，歌单/队列虚拟列表底部 spacer 变成永久空白。
// 这类脚本必须作为同源外部文件以 `el.src = ...` 加载（'self' 放行）。
//
// 用法：node scripts/check-no-inline-script.mjs
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const PUBLIC = path.join(ROOT, 'public');

function walk(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === 'vendor' || entry.name === 'node_modules') continue;
      walk(full, out);
    } else if (entry.name.endsWith('.js') || entry.name.endsWith('.html')) {
      out.push(full);
    }
  }
  return out;
}

// `createElement('script')` 之后 240 字符内给元素赋 .text / .textContent / .innerHTML
// ＝ 动态内联脚本，在 CSP script-src 'self' 下会被拦。
const DANGER_RE =
  /createElement\(\s*['"]script['"]\s*\)[\s\S]{0,240}?\.(?:text|textContent|innerHTML)\s*=[^=]/g;

function stripComments(src) {
  // 足够用的轻量剥离：块注释、行注释（字符串内的 // 不影响命中率，规则本身也很窄）。
  return src.replace(/\/\*[\s\S]*?\*\//g, ' ').replace(/(^|[^:\\])\/\/[^\n]*/g, '$1 ');
}

const problems = [];
for (const file of walk(PUBLIC)) {
  const rel = path.relative(ROOT, file).split(path.sep).join('/');
  const text = stripComments(fs.readFileSync(file, 'utf8'));
  DANGER_RE.lastIndex = 0;
  const hit = DANGER_RE.exec(text);
  if (hit) {
    const line = text.slice(0, hit.index).split('\n').length;
    problems.push(`${rel}:${line} 动态内联 <script>（用 el.src 外部文件加载，见 js/legacy/boot-hooks.js 注释）`);
  }
}

if (problems.length) {
  console.error(`[no-inline-script] FAIL：${problems.length} 处动态内联脚本（CSP script-src 'self' 会拦截）`);
  for (const p of problems) console.error(`  - ${p}`);
  process.exit(1);
}
console.log('[no-inline-script] OK：无动态内联 <script> 注入（全部走外部文件）');
