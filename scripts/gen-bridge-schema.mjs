// Generates machine-readable bridge schema artifacts from the frozen contract.
//
// Input:  docs/API-CONTRACT.json   (frozen bridge/routes contract, source of truth)
// Output:
//   src-tauri/src/bridge/generated/bridge-commands.json  (command name/kind/channels)
//   src-tauri/src/bridge/generated/commands.ts           (typed command names for the front end)
//   docs/schemas/bridge-commands.md                      (human-readable index)
//
// Usage:
//   node scripts/gen-bridge-schema.mjs           生成
//   node scripts/gen-bridge-schema.mjs --check   只比对（闸门用）
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync, mkdirSync, existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const contractPath = join(root, 'docs', 'API-CONTRACT.json');
const outDir = join(root, 'src-tauri', 'src', 'bridge', 'generated');
const docsDir = join(root, 'docs', 'schemas');

const contract = JSON.parse(readFileSync(contractPath, 'utf8'));
const bridge = Array.isArray(contract.bridge) ? contract.bridge : [];
if (bridge.length === 0) throw new Error('docs/API-CONTRACT.json 里没有 bridge 条目');

const commands = bridge
  .map((entry) => ({
    name: entry.name,
    kind: entry.kind ?? 'invoke',
    channels: entry.channels ?? [],
    contractLine: entry.line ?? 0,
  }))
  .sort((a, b) => a.name.localeCompare(b.name));

const generatedJson =
  JSON.stringify(
    {
      $comment:
        '由 scripts/gen-bridge-schema.mjs 从 docs/API-CONTRACT.json 生成，请勿手改。',
      count: commands.length,
      commands,
    },
    null,
    2
  ) + '\n';

const tsLines = [];
tsLines.push('// 由 scripts/gen-bridge-schema.mjs 从 docs/API-CONTRACT.json 生成，请勿手改。');
tsLines.push(`export const BRIDGE_COMMAND_COUNT = ${commands.length};`);
tsLines.push('');
tsLines.push('export type BridgeCommandName =');
tsLines.push(commands.map((command) => `  | '${command.name}'`).join('\n') + ';');
tsLines.push('');
tsLines.push('export interface BridgeCommand {');
tsLines.push('  name: BridgeCommandName;');
tsLines.push("  kind: 'invoke' | 'promise' | 'send' | 'sync' | 'on' | 'value';");
tsLines.push('  channels: string[];');
tsLines.push('}');
tsLines.push('');
tsLines.push('export const BRIDGE_COMMANDS: readonly BridgeCommand[] = [');
for (const command of commands) {
  const channels = JSON.stringify(command.channels);
  tsLines.push(`  { name: '${command.name}', kind: '${command.kind}', channels: ${channels} },`);
}
tsLines.push('];');
tsLines.push('');
const generatedTs = tsLines.join('\n');

const md = [];
md.push('# 桥接命令索引（bridge commands）');
md.push('');
md.push(
  '本文件与 `src-tauri/src/bridge/generated/` 均由 ' +
    '`node scripts/gen-bridge-schema.mjs` 从 `docs/API-CONTRACT.json` 生成，请勿手改。'
);
md.push('');
md.push(
  `契约共 **${commands.length}** 条桥接项。` +
    '`src-tauri/src/bridge/shim.js` 由 `scripts/gen-shim.js` 从同一份契约生成，' +
    '手写补丁在 `src-tauri/src/bridge/commands*.js`。'
);
md.push('');
md.push('| 命令 | kind | channel |');
md.push('| --- | --- | --- |');
for (const command of commands) {
  md.push(`| \`${command.name}\` | \`${command.kind}\` | ${command.channels.map((c) => `\`${c}\``).join(' ')} |`);
}
md.push('');

const outputs = [
  [join(outDir, 'bridge-commands.json'), generatedJson],
  [join(outDir, 'commands.ts'), generatedTs],
  [join(docsDir, 'bridge-commands.md'), md.join('\n')],
];

if (process.argv.includes('--check')) {
  let stale = 0;
  for (const [file, expected] of outputs) {
    if (!existsSync(file)) {
      console.error(`缺少生成物：${file}`);
      stale += 1;
      continue;
    }
    // 生成物统一按 LF 比较：Windows 工作区（core.autocrlf / .gitattributes）可能把
    // 检出内容转成 CRLF，但生成器写出来的是 LF，不做归一化 CI 会在换行差异上误红。
    if (readFileSync(file, 'utf8').replace(/\r\n/g, '\n') !== expected) {
      console.error(`生成物与契约不一致：${file}`);
      stale += 1;
    }
  }
  if (stale > 0) process.exit(1);
  console.log(`bridge schema ok（${commands.length} 条）`);
} else {
  mkdirSync(outDir, { recursive: true });
  mkdirSync(docsDir, { recursive: true });
  for (const [file, content] of outputs) writeFileSync(file, content);
  console.log(`wrote bridge schema（${commands.length} 条）`);
}

void execFileSync;
