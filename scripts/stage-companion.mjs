#!/usr/bin/env node
// Normalize MSBuild output into the five-file Apple Music companion staging dir.
// Usage: node scripts/stage-companion.mjs [--from <dir>] [--out <dir>] [--json]
import { cpSync, existsSync, mkdirSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { COMPANION_FILES, COMPANION_MIN_SIZE, STAGE_DIR, STAGE_MANIFEST } from './lib/release-spec.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const i = argv.indexOf(`--${name}`);
  if (i < 0) return fallback;
  if (i + 1 >= argv.length || argv[i + 1].startsWith('--')) {
    console.error(`[stage-companion] --${name} 需要一个目录参数`);
    process.exit(2);
  }
  return argv[i + 1];
};

const out = path.resolve(ROOT, arg('out', STAGE_DIR));
const windowsDir = path.join(ROOT, 'build/apple-music-native/windows');
const candidates = [
  path.join(windowsDir, 'bin/Release/net48'),
  windowsDir,
];
const explicitFrom = arg('from');
const from = explicitFrom
  ? path.resolve(ROOT, explicitFrom)
  : candidates.find((dir) => existsSync(path.join(dir, COMPANION_FILES[0]))) || candidates[1];

if (path.parse(out).root === out || out === ROOT || !out.startsWith(ROOT + path.sep)) {
  console.error(`[stage-companion] 拒绝输出到不安全目录: ${out}`);
  process.exit(2);
}
const missing = COMPANION_FILES.filter((name) => !existsSync(path.join(from, name)));
if (missing.length) {
  console.error(`[stage-companion] 缺少: ${missing.join(', ')} (from ${from})`);
  process.exit(1);
}
for (const name of COMPANION_FILES) {
  const bytes = statSync(path.join(from, name)).size;
  if (bytes < COMPANION_MIN_SIZE[name]) {
    console.error(`[stage-companion] ${name} 体积异常: ${bytes}B`);
    process.exit(1);
  }
}

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
for (const name of COMPANION_FILES) cpSync(path.join(from, name), path.join(out, name));

const extra = readdirSync(out).filter((name) => !COMPANION_FILES.includes(name));
if (extra.length) {
  console.error(`[stage-companion] stage 出现多余文件: ${extra.join(', ')}`);
  process.exit(1);
}
writeFileSync(
  path.join(out, STAGE_MANIFEST),
  JSON.stringify(
    {
      from: path.relative(ROOT, from).replaceAll('\\', '/'),
      files: COMPANION_FILES.map((name) => ({
        name,
        bytes: statSync(path.join(out, name)).size,
      })),
    },
    null,
    2,
  ) + '\n',
  'utf8',
);

const summary = {
  ok: true,
  from: path.relative(ROOT, from).replaceAll('\\', '/'),
  out: path.relative(ROOT, out).replaceAll('\\', '/'),
  files: COMPANION_FILES.length,
};
console.log(
  argv.includes('--json')
    ? JSON.stringify(summary, null, 2)
    : `[stage-companion] ${summary.files} files -> ${summary.out} (from ${summary.from})`,
);
