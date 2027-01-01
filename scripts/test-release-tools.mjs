#!/usr/bin/env node
// release 工具夹具回归：用临时目录构造 stage / 安装目录 / 安装包，验证 verify-release 的正反例。
// 夹具落在 node_modules/.cache/test-fixtures/release-tools/（已 gitignore），不触碰真实安装。
// 用法：node scripts/test-release-tools.mjs
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  COMPANION_FILES,
  COMPANION_MIN_SIZE,
  REQUIRED_SERVER_FILES,
} from './lib/release-spec.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const VERIFY = path.join(ROOT, 'scripts', 'verify-release.mjs');
const FIX = path.join(ROOT, 'node_modules', '.cache', 'test-fixtures', 'release-tools');
const VERSION = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8')).version;

fs.rmSync(FIX, { recursive: true, force: true });
fs.mkdirSync(FIX, { recursive: true });

let passed = 0;
let failed = 0;
function expect(label, cond) {
  if (cond) passed += 1;
  else {
    failed += 1;
    console.error(`FAIL ${label}`);
  }
}
function run(args) {
  const r = spawnSync(process.execPath, [VERIFY, ...args], { cwd: ROOT, encoding: 'utf8' });
  return { status: r.status, out: `${r.stdout || ''}${r.stderr || ''}` };
}
function expectOk(label, args) {
  const r = run(args);
  expect(`${label} → exit 0 (got ${r.status})`, r.status === 0 && r.out.includes('[verify-release] OK'));
}
function expectFail(label, args, needle) {
  const r = run(args);
  expect(`${label} → exit 1 含 "${needle}" (got ${r.status})`, r.status === 1 && r.out.includes(needle));
}

// 最小 x64（或指定 machine）PE：MZ + e_lfanew=0x40 + "PE\0\0" + machine。
function pe(size, machine = 0x8664) {
  const buf = Buffer.alloc(size);
  buf.write('MZ', 0, 'latin1');
  buf.writeUInt32LE(0x40, 0x3c);
  buf.write('PE\0\0', 0x40, 'latin1');
  buf.writeUInt16LE(machine, 0x44);
  return buf;
}
function isPeName(name) {
  return name.endsWith('.exe') || name === 'WebView2Loader.dll';
}
function writeCompanion(dir) {
  fs.mkdirSync(dir, { recursive: true });
  for (const name of COMPANION_FILES) {
    const size = COMPANION_MIN_SIZE[name] + 16;
    fs.writeFileSync(path.join(dir, name), isPeName(name) ? pe(size) : Buffer.alloc(size, 1));
  }
}

// ---------- stage 夹具 ----------
const stageOk = path.join(FIX, 'stage-ok');
writeCompanion(stageOk);
expectOk('stage 完整五件套', ['--stage', '--stage-dir', stageOk]);

const stageMissing = path.join(FIX, 'stage-missing');
fs.cpSync(stageOk, stageMissing, { recursive: true });
fs.rmSync(path.join(stageMissing, 'Microsoft.Web.WebView2.Core.dll'));
expectFail('stage 缺 Core.dll', ['--stage', '--stage-dir', stageMissing], 'stage 缺少 Microsoft.Web.WebView2.Core.dll');

const stageExtra = path.join(FIX, 'stage-extra');
fs.cpSync(stageOk, stageExtra, { recursive: true });
fs.writeFileSync(path.join(stageExtra, 'nativeCompanion.cs'), '// leaked');
expectFail('stage 夹带 .cs 源文件', ['--stage', '--stage-dir', stageExtra], 'stage 出现多余条目: nativeCompanion.cs');

const stageTiny = path.join(FIX, 'stage-tiny');
fs.cpSync(stageOk, stageTiny, { recursive: true });
fs.writeFileSync(path.join(stageTiny, 'MineradioAppleMusicCompanion.exe'), pe(1024));
expectFail('stage 占位 exe（体积过小）', ['--stage', '--stage-dir', stageTiny], 'MineradioAppleMusicCompanion.exe 体积异常');

const stageWrongArch = path.join(FIX, 'stage-arch');
fs.cpSync(stageOk, stageWrongArch, { recursive: true });
fs.writeFileSync(
  path.join(stageWrongArch, 'MineradioAppleMusicCompanion.exe'),
  pe(COMPANION_MIN_SIZE['MineradioAppleMusicCompanion.exe'] + 16, 0x14c),
);
expectFail('stage 32 位 PE', ['--stage', '--stage-dir', stageWrongArch], 'MineradioAppleMusicCompanion.exe 不是 x64 PE 文件');

// ---------- 安装目录夹具 ----------
function writeInstallDir(dir, pkgVersion = VERSION) {
  fs.mkdirSync(path.join(dir, 'public'), { recursive: true });
  fs.mkdirSync(path.join(dir, 'server', 'qishui-auth-v6'), { recursive: true });
  fs.mkdirSync(path.join(dir, 'data'), { recursive: true });
  fs.mkdirSync(path.join(dir, 'icons'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'mineradio-desktop.exe'), pe(4096));
  fs.writeFileSync(path.join(dir, 'uninstall.exe'), pe(4096));
  fs.writeFileSync(path.join(dir, '.mineradio-install-root'), 'marker');
  fs.writeFileSync(path.join(dir, 'data', '.mineradio-data-root'), 'marker');
  fs.writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ version: pkgVersion }));
  fs.writeFileSync(path.join(dir, 'public', 'index.html'), '<!doctype html>');
  fs.writeFileSync(path.join(dir, 'icons', 'icon.ico'), 'icon');
  for (let i = 0; i < 205; i += 1) fs.writeFileSync(path.join(dir, 'public', `f${i}.txt`), 'x');
  for (const name of REQUIRED_SERVER_FILES) {
    fs.writeFileSync(path.join(dir, 'server', 'qishui-auth-v6', name), 'server');
  }
  writeCompanion(path.join(dir, 'apple-music', 'windows'));
}

const installOk = path.join(FIX, 'install-ok');
writeInstallDir(installOk);
expectOk('安装目录完整', ['--install-dir', installOk]);

const installDrift = path.join(FIX, 'install-drift');
writeInstallDir(installDrift, '9.9.9');
expectFail('安装目录版本漂移', ['--install-dir', installDrift], '安装目录 package.json 版本不一致');

const installLeak = path.join(FIX, 'install-leak');
writeInstallDir(installLeak);
fs.writeFileSync(path.join(installLeak, 'apple-music', 'windows', 'nativeCompanion.cs'), '// leaked');
expectFail('安装目录夹带 .cs', ['--install-dir', installLeak], '安装目录夹带 apple-music/windows/nativeCompanion.cs');

const installOldLayout = path.join(FIX, 'install-old-layout');
writeInstallDir(installOldLayout);
const oldLayoutDir = path.join(installOldLayout, 'apple-music', 'windows', 'bin', 'Release', 'net48');
fs.mkdirSync(oldLayoutDir, { recursive: true });
fs.writeFileSync(path.join(oldLayoutDir, 'MineradioAppleMusicCompanion.exe'), pe(2048));
expectFail(
  '安装目录夹带旧 bin/ 布局',
  ['--install-dir', installOldLayout],
  '安装目录夹带 apple-music/windows/bin/Release/net48/MineradioAppleMusicCompanion.exe',
);

// ---------- 安装包夹具（≥20MB 才过体积门槛） ----------
const setupDir = path.join(FIX, 'setup');
fs.mkdirSync(setupDir, { recursive: true });
const setupOk = path.join(setupDir, `Mineradio-${VERSION}-Setup.exe`);
fs.writeFileSync(setupOk, Buffer.alloc(20 * 1024 * 1024 + 64, 0x41));
// Windows 文件系统大小写不敏感，不能在同一个目录里用不同大小写当反例。
const setupBadDir = path.join(FIX, 'setup-bad');
fs.mkdirSync(setupBadDir, { recursive: true });
const setupBadName = path.join(setupBadDir, `Mineradio-${VERSION}-Installer.exe`);
fs.writeFileSync(setupBadName, Buffer.alloc(1024, 0x41));
const setupHash = crypto.createHash('sha256').update(fs.readFileSync(setupOk)).digest('hex').toUpperCase();

const sumsBad = path.join(FIX, 'bad.SHA256SUMS.txt');
fs.writeFileSync(sumsBad, `${'0'.repeat(64)}  Mineradio-${VERSION}-Setup.exe\r\n`, 'utf8');
expectFail(
  'SHA256SUMS 哈希不符',
  ['--installer', setupOk, '--sha256', sumsBad],
  'SHA256SUMS 与安装包哈希不一致',
);

const sumsOk = path.join(FIX, 'Mineradio-SHA256SUMS.txt');
fs.writeFileSync(sumsOk, `${setupHash}  Mineradio-${VERSION}-Setup.exe\r\n`, 'utf8');
expectOk('安装包 + SHA256SUMS 匹配', ['--installer', setupOk, '--sha256', sumsOk]);

expectFail('安装包命名不合规', ['--installer', setupBadName], '安装包文件名不符合规范');

const noMode = run([]);
expect(`无模式 → exit 2 (got ${noMode.status})`, noMode.status === 2);

// ---------- anti auto-update 守卫 ----------
const pkgPath = path.join(ROOT, 'package.json');
const originalPkg = fs.readFileSync(pkgPath, 'utf8');
try {
  fs.writeFileSync(pkgPath, originalPkg.replace('"name": "mineradio"', '"name": "mineradio", "dependencies": { "@tauri-apps/plugin-process": "2.0.0" }'));
  expectFail('禁止 @tauri-apps/plugin-process', ['--stage', '--stage-dir', stageOk], '禁止的更新/重启插件 @tauri-apps/plugin-process');
} finally {
  fs.writeFileSync(pkgPath, originalPkg);
}

if (failed) {
  console.error(`release-tools: ${passed} passed, ${failed} failed`);
  process.exit(1);
}
console.log(`release-tools: ${passed} assertions passed`);
