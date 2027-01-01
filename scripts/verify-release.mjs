#!/usr/bin/env node
// Release verification shared by local builds and CI.
// Usage:
//   node scripts/verify-release.mjs --stage [--stage-dir <dir>]
//   node scripts/verify-release.mjs --installer <Setup.exe> [--install-dir <dir>]
//        [--sha256 <SHA256SUMS.txt>] [--emit-sha256 <out>] [--companion-exe <staged exe>]
//        [--require-signature none|any|thumbprint:<sha1>] [--json] [--quiet]
// Exit: 0 ok, 1 verification failed, 2 usage/input missing, 3 environment tool unavailable.
import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  COMPANION_FILES,
  COMPANION_FORBIDDEN,
  COMPANION_MIN_SIZE,
  FORBIDDEN_LATEST_YML_KEYS,
  FORBIDDEN_UPDATE_PACKAGES,
  REQUIRED_SERVER_FILES,
  STAGE_DIR,
  STAGE_MANIFEST,
} from './lib/release-spec.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const prefix = `--${name}=`;
  const eq = argv.find((item) => item.startsWith(prefix));
  if (eq) return eq.slice(prefix.length);
  const i = argv.indexOf(`--${name}`);
  if (i < 0) return fallback;
  if (i + 1 >= argv.length || argv[i + 1].startsWith('--')) return fallback;
  return argv[i + 1];
};
const has = (name) => argv.includes(`--${name}`) || argv.some((item) => item.startsWith(`--${name}=`));
const fails = [];
const ok = (cond, message) => {
  if (!cond) fails.push(message);
  return !!cond;
};
const relNative = (p) => p.split(path.sep).join('/');
const sha256 = (file) => createHash('sha256').update(readFileSync(file)).digest('hex').toUpperCase();
const listFiles = (dir, rel = '') =>
  readdirSync(path.join(dir, rel), { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? listFiles(dir, path.join(rel, entry.name)) : [relNative(path.join(rel, entry.name))],
  );

function peMachine(file) {
  const data = readFileSync(file);
  if (data.length < 0x40 || data.toString('latin1', 0, 2) !== 'MZ') return null;
  const peOffset = data.readUInt32LE(0x3c);
  if (peOffset + 6 > data.length) return null;
  if (data.toString('latin1', peOffset, peOffset + 4) !== 'PE\0\0') return null;
  return data.readUInt16LE(peOffset + 4);
}

function readText(rel) {
  return readFileSync(path.join(ROOT, rel), 'utf8');
}
function readJson(rel) {
  return JSON.parse(readText(rel));
}

function checkVersionsAndNoAutoUpdate() {
  const pkg = readJson('package.json');
  const conf = readJson('src-tauri/tauri.conf.json');
  const lock = readJson('package-lock.json');
  const latest = readText('docs/update/latest.yml');
  const changelog = readText('CHANGELOG.md');
  const version = pkg.version;

  ok(/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(version || ''), `package.json version 非法: ${version}`);
  ok(conf.version === version, `tauri.conf.json version=${conf.version} != ${version}`);
  ok(lock.version === version && lock.packages?.['']?.version === version, 'package-lock.json version 与 package.json 不一致');

  const latestVersion = (latest.match(/^version:\s*(\S+)\s*$/m) || [])[1];
  const latestDate = (latest.match(/^releaseDate:\s*['"]?([^'"\r\n]+)['"]?\s*$/m) || [])[1];
  ok(latestVersion === version, 'latest.yml version != package.json');
  ok(!!latestDate && !Number.isNaN(Date.parse(latestDate)), 'latest.yml 缺少合法 releaseDate');
  ok(new RegExp(`^## v${version.replace(/\./g, '\\.')}\\s*$`, 'm').test(changelog), `CHANGELOG.md 缺少标题行 "## v${version}"`);

  const latestKeys = [...latest.matchAll(/^([A-Za-z0-9_-]+)\s*:/gm)].map((match) => match[1]);
  const forbiddenKeys = latestKeys.filter((key) => FORBIDDEN_LATEST_YML_KEYS.includes(key));
  const unknownKeys = latestKeys.filter(
    (key) => !['version', 'releaseDate'].includes(key) && !FORBIDDEN_LATEST_YML_KEYS.includes(key),
  );
  ok(forbiddenKeys.length === 0, `latest.yml 出现禁止字段: ${forbiddenKeys.join(', ')}（本项目禁止自动更新）`);
  ok(unknownKeys.length === 0, `latest.yml 出现未识别字段: ${unknownKeys.join(', ')}（只允许 version / releaseDate）`);
  ok(!/createUpdaterArtifacts/.test(JSON.stringify(conf)) && !/"updater"\s*:/.test(JSON.stringify(conf)), 'tauri.conf.json 检测到自动更新配置');
  const pkgText = readText('package.json');
  const lockText = readText('package-lock.json');
  for (const name of FORBIDDEN_UPDATE_PACKAGES) {
    ok(!pkgText.includes(name), `package.json 出现禁止的更新/重启插件 ${name}（禁止自动更新）`);
    if (name.startsWith('@')) ok(!lockText.includes(`"${name}"`), `package-lock.json 出现禁止的更新/重启插件 ${name}（禁止自动更新）`);
  }
  for (const file of ['Cargo.toml', 'src-tauri/Cargo.toml']) {
    if (!existsSync(path.join(ROOT, file))) continue;
    for (const name of FORBIDDEN_UPDATE_PACKAGES.filter((item) => !item.startsWith('@'))) {
      ok(!readText(file).includes(name), `${file} 出现 ${name}（禁止自动更新）`);
    }
  }
  const cargoLock = path.join(ROOT, 'Cargo.lock');
  if (existsSync(cargoLock)) {
    for (const name of FORBIDDEN_UPDATE_PACKAGES.filter((item) => !item.startsWith('@'))) {
      ok(!readText('Cargo.lock').includes(`name = "${name}"`), `Cargo.lock 出现 ${name}（禁止自动更新）`);
    }
  }
  return version;
}

function checkStage(version, dir) {
  if (!ok(existsSync(dir), `stage 目录不存在: ${dir}`)) return { dir };
  const entries = readdirSync(dir, { withFileTypes: true });
  for (const entry of entries) {
    if (entry.name === STAGE_MANIFEST && entry.isFile()) continue;
    ok(
      entry.isFile() && COMPANION_FILES.includes(entry.name),
      `stage 出现多余条目: ${entry.name}`,
    );
  }
  for (const name of COMPANION_FILES) {
    const file = path.join(dir, name);
    if (!ok(existsSync(file) && statSync(file).isFile(), `stage 缺少 ${name}`)) continue;
    ok(statSync(file).size >= COMPANION_MIN_SIZE[name], `stage/${name} 体积异常 (${statSync(file).size}B)`);
  }
  for (const name of ['MineradioAppleMusicCompanion.exe', 'WebView2Loader.dll']) {
    const file = path.join(dir, name);
    if (existsSync(file)) ok(peMachine(file) === 0x8664, `stage/${name} 不是 x64 PE 文件`);
  }
  return { dir: relNative(path.relative(ROOT, dir)), files: COMPANION_FILES.length };
}

function runPowerShell(command) {
  try {
    return execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', command], {
      encoding: 'utf8',
    }).trim();
  } catch (error) {
    const wrapped = new Error(`PowerShell 查询失败: ${error.message}`);
    wrapped.exitCode = 3;
    throw wrapped;
  }
}

function checkSignature(file, requirement) {
  if (!requirement || requirement === 'none') return null;
  const ps = `try { $s = Get-AuthenticodeSignature -LiteralPath '${file.replaceAll("'", "''")}'; [pscustomobject]@{ Status = [string]$s.Status; Thumbprint = [string]$s.SignerCertificate.Thumbprint } | ConvertTo-Json -Compress } catch { exit 3 }`;
  const raw = runPowerShell(ps);
  if (!raw) throw Object.assign(new Error('无法取得 Authenticode 签名状态'), { exitCode: 3 });
  const info = JSON.parse(raw);
  if (requirement === 'any') ok(info.Status === 'Valid', `安装包签名无效: ${info.Status}`);
  else if (requirement.startsWith('thumbprint:')) {
    const expected = requirement.slice('thumbprint:'.length).replaceAll(':', '').toUpperCase();
    ok(info.Status === 'Valid', `安装包签名无效: ${info.Status}`);
    ok((info.Thumbprint || '').toUpperCase() === expected, `安装包签名指纹不匹配: ${info.Thumbprint}`);
  } else {
    fails.push(`--require-signature 仅支持 none|any|thumbprint:<sha1>: ${requirement}`);
  }
  return info;
}

function checkInstaller(version, exe, opts) {
  if (!ok(existsSync(exe), `安装包不存在: ${exe}`)) return null;
  const name = path.basename(exe);
  const bytes = statSync(exe).size;
  const hash = sha256(exe);
  const allowedNames = [`Mineradio_${version}_x64-setup.exe`, `Mineradio-${version}-Setup.exe`];
  ok(allowedNames.includes(name), `安装包文件名不符合规范: ${name}`);
  ok(bytes >= 20 * 1024 * 1024, `安装包体积异常 (${bytes}B)`);
  if (opts.shaFile) {
    if (!ok(existsSync(opts.shaFile), `SHA256SUMS 不存在: ${opts.shaFile}`)) return { exe, name, sha256: hash, bytes };
    const text = readFileSync(opts.shaFile, 'utf8');
    ok(text.charCodeAt(0) !== 0xfeff, 'SHA256SUMS 不得带 BOM');
    ok(text.includes('\r\n'), 'SHA256SUMS 必须是 CRLF 换行');
    const line = text.split(/\r?\n/).find((item) => item.endsWith(`  ${name}`));
    ok(!!line, `SHA256SUMS 没有 ${name} 的记录`);
    if (line) ok(line.split('  ')[0].toUpperCase() === hash, 'SHA256SUMS 与安装包哈希不一致');
  }
  if (opts.emitSha) {
    mkdirSync(path.dirname(opts.emitSha), { recursive: true });
    writeFileSync(opts.emitSha, `${hash}  ${name}\r\n`, 'utf8');
  }
  const signature = checkSignature(exe, opts.requireSignature);
  return { exe, name, sha256: hash, bytes, signature };
}

function checkInstallDir(version, dir, opts) {
  if (!ok(existsSync(dir), `安装目录不存在: ${dir}`)) return { dir };
  const nested = path.join(dir, 'Mineradio');
  if (!existsSync(path.join(dir, 'mineradio-desktop.exe')) && existsSync(path.join(nested, 'mineradio-desktop.exe'))) {
    dir = nested;
  }
  const rel = listFiles(dir);
  const files = new Set(rel);
  for (const name of [
    'mineradio-desktop.exe',
    'uninstall.exe',
    '.mineradio-install-root',
    'data/.mineradio-data-root',
    'package.json',
    'public/index.html',
    'icons/icon.ico',
  ]) {
    ok(files.has(name), `安装目录缺少 ${name}`);
  }
  if (files.has('package.json')) {
    try {
      ok(readJsonIn(dir, 'package.json').version === version, '安装目录 package.json 版本不一致');
    } catch (error) {
      fails.push(`安装目录 package.json 无法解析: ${error.message}`);
    }
  }
  ok(rel.filter((file) => file.startsWith('public/')).length >= 200, '安装目录 public/ 文件数异常（<200）');
  for (const name of REQUIRED_SERVER_FILES) ok(files.has(`server/qishui-auth-v6/${name}`), `安装目录缺少 server/qishui-auth-v6/${name}`);

  const prefix = 'apple-music/windows/';
  const companion = rel.filter((file) => file.startsWith(prefix)).map((file) => file.slice(prefix.length));
  for (const name of COMPANION_FILES) {
    if (!ok(companion.includes(name), `安装目录缺少 ${prefix}${name}（应位于候选 1）`)) continue;
    const file = path.join(dir, prefix, name);
    ok(statSync(file).size >= COMPANION_MIN_SIZE[name], `安装目录 ${prefix}${name} 体积异常`);
  }
  for (const name of companion) {
    ok(COMPANION_FILES.includes(name), `安装目录夹带 ${prefix}${name}`);
    ok(!COMPANION_FORBIDDEN.some((re) => re.test(name)), `安装目录夹带禁止文件 ${prefix}${name}`);
  }
  for (const file of rel) {
    ok(!/\.(cs|csproj|props|ps1|pdb)$/i.test(file), `安装目录夹带源/调试文件 ${file}`);
    ok(!/(^|\/)prepareBundle\.cjs$/i.test(file), `安装目录夹带遗留脚本 ${file}`);
  }
  const exe = path.join(dir, 'mineradio-desktop.exe');
  if (existsSync(exe)) {
    ok(peMachine(exe) === 0x8664, 'mineradio-desktop.exe 不是 x64 PE 文件');
    if (opts.companionExe) {
      const stagedExe = path.join(dir, prefix, 'MineradioAppleMusicCompanion.exe');
      ok(existsSync(opts.companionExe), `companion staging exe 不存在: ${opts.companionExe}`);
      if (existsSync(stagedExe) && existsSync(opts.companionExe)) {
        ok(sha256(stagedExe) === sha256(opts.companionExe), '安装目录 companion exe 与本次 staging 不一致');
      }
    }
  }
  const companionExe = path.join(dir, prefix, 'MineradioAppleMusicCompanion.exe');
  if (existsSync(companionExe)) ok(peMachine(companionExe) === 0x8664, '安装目录 companion exe 不是 x64 PE 文件');
  return { dir, files: rel.length };
}

function readJsonIn(dir, rel) {
  return JSON.parse(readFileSync(path.join(dir, rel), 'utf8'));
}

function usage() {
  console.error(
    [
      '用法:',
      '  node scripts/verify-release.mjs --stage [--stage-dir <dir>]',
      '  node scripts/verify-release.mjs --installer <Setup.exe> [--install-dir <dir>]',
      '       [--sha256 <SHA256SUMS.txt>] [--emit-sha256 <out>] [--companion-exe <staged exe>]',
      '       [--require-signature none|any|thumbprint:<sha1>] [--json] [--quiet]',
    ].join('\n'),
  );
}

let exitCode = 0;
try {
  const stage = has('stage');
  const installerArg = arg('installer');
  const installDirArg = arg('install-dir');
  if (!stage && !installerArg && !installDirArg) {
    usage();
    process.exit(2);
  }
  const version = checkVersionsAndNoAutoUpdate();
  const result = { version };
  if (stage) result.stage = checkStage(version, path.resolve(ROOT, arg('stage-dir', STAGE_DIR)));
  if (installerArg) {
    result.installer = checkInstaller(version, path.resolve(installerArg), {
      shaFile: arg('sha256') ? path.resolve(arg('sha256')) : null,
      emitSha: arg('emit-sha256') ? path.resolve(arg('emit-sha256')) : null,
      requireSignature: arg('require-signature', 'none'),
    });
  }
  if (installDirArg) {
    result.install = checkInstallDir(version, path.resolve(installDirArg), {
      companionExe: arg('companion-exe') ? path.resolve(arg('companion-exe')) : null,
    });
  }
  if (fails.length) {
    exitCode = 1;
    for (const message of fails) console.error(`[verify-release] FAIL ${message}`);
  } else if (!has('quiet')) {
    console.log(
      has('json')
        ? JSON.stringify({ ok: true, ...result }, null, 2)
        : `[verify-release] OK ${version} ${JSON.stringify(result)}`,
    );
  }
} catch (error) {
  exitCode = error.exitCode || 1;
  console.error(`[verify-release] ERROR ${error.message}`);
}
process.exit(exitCode);
