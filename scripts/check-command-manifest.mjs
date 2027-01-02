// Tauri 命令清单契约守卫（方案 01 Phase 0 / §4.7）。
//
// 断言三处登记完全一致（160 个命令，kebab/snake 归一化后比对）：
//   1. `main.rs` 的 `generate_handler![...]`（运行期注册）
//   2. `build.rs` 的 `AppManifest::commands(&[...])`（编译期生成 allow-* 权限）
//   3. `src-tauri/capabilities/*.json` 的 `allow-*` 并集（运行期放行）
// 任一处漏登记/错拼，invoke 都会运行期才炸（`not allowed`），所以静态锁死。
//
// 另断言 WPE 22 个高风险命令都在清单里（方案 01 §4.7 的显式清单）。
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const norm = (s) => s.replace(/-/g, '_');

const failures = [];
function fail(msg) {
  failures.push(msg);
}

// --- generate_handler（main.rs） ---
const mainSrc = fs.readFileSync(path.join(ROOT, 'src-tauri/src/main.rs'), 'utf8');
const ghStart = mainSrc.indexOf('generate_handler![');
if (ghStart === -1) fail('main.rs 里没有 generate_handler![');
const ghBlock = mainSrc.slice(ghStart, mainSrc.indexOf(']', ghStart));
// 每条形如 `commands::window::window_minimize,`（或顶层模块 `login_window::open_provider_login_window,`），
// 取最后一个 :: 后的标识符。
const handler = new Set(
  [...ghBlock.matchAll(/::([a-z_0-9]+)\s*,/g)].map((m) => m[1]),
);
if (handler.size !== [...ghBlock.matchAll(/::([a-z_0-9]+)\s*,/g)].length) {
  fail('generate_handler 里有重复登记的命令');
}

// --- build.rs AppManifest ---
const buildSrc = fs.readFileSync(path.join(ROOT, 'src-tauri/build.rs'), 'utf8');
const bStart = buildSrc.indexOf('commands(&[');
if (bStart === -1) fail('build.rs 里没有 commands(&[');
const bBlock = buildSrc.slice(bStart, buildSrc.indexOf(']', bStart));
const manifest = new Set(
  [...bBlock.matchAll(/"([a-z_0-9]+)"/g)].map((m) => m[1]),
);

// --- capabilities 并集 ---
const capDir = path.join(ROOT, 'src-tauri/capabilities');
const capabilities = new Set();
for (const file of fs.readdirSync(capDir)) {
  if (!file.endsWith('.json')) continue;
  const json = JSON.parse(fs.readFileSync(path.join(capDir, file), 'utf8'));
  for (const perm of json.permissions || []) {
    if (perm.startsWith('allow-')) capabilities.add(norm(perm.slice(6)));
  }
}

// --- 三方一致 ---
const diff = (a, b, label) => {
  const only = [...a].filter((x) => !b.has(x));
  if (only.length) fail(`${label}：${only.join(', ')}`);
};
diff(handler, manifest, 'generate_handler 有而 build.rs 无');
diff(manifest, handler, 'build.rs 有而 generate_handler 无');
diff(capabilities, handler, 'capabilities 有而 generate_handler 无');
diff(handler, capabilities, 'generate_handler 有而 capabilities 无');

// --- WPE 22 个高风险命令（方案 01 §4.7） ---
const WPE_COMMANDS = [
  'wpe_list',
  'wpe_project_details',
  'wpe_open_project_details',
  'wpe_choose_directory',
  'wpe_choose_project_file',
  'wpe_remove_directory',
  'wpe_runtime_status',
  'wpe_warmup',
  'wpe_start_scene',
  'wpe_capture_result',
  'wpe_prepare_glass_capture',
  'wpe_activate_dwm_surface',
  'wpe_hide_dwm_surface',
  'wpe_glass_surface',
  'wpe_visual_settings',
  'wpe_set_audio_muted',
  'wpe_pointer_activity',
  'wpe_stop_scene',
  'wpe_host_bounds',
  'wallpaper_mode_set',
  // 方案 01 §4.7 原文写 `wpe_mode_update`，代码里实际叫 wallpaper_mode_update。
  'wallpaper_mode_update',
  'wallpaper_mode_status',
];
for (const cmd of WPE_COMMANDS) {
  if (!handler.has(cmd)) fail(`WPE 命令不在清单：${cmd}`);
}

if (failures.length) {
  console.error(`[command-manifest] FAIL：${failures.length} 处不一致`);
  for (const line of failures) console.error(`  - ${line}`);
  process.exitCode = 1;
} else {
  console.log(
    `[command-manifest] OK：generate_handler / build.rs / capabilities 三处共 ${handler.size} 个命令一致，WPE ${WPE_COMMANDS.length} 个命令齐全`,
  );
}
