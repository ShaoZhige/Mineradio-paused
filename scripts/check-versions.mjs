#!/usr/bin/env node
// 版本一致性守卫：package.json / src-tauri/tauri.conf.json / docs/update/latest.yml
// 与 CHANGELOG 必须指向同一个版本号。
//
// 为什么需要：安装器与 /api/app/version 读的是 tauri.conf.json；更新检查的兜底
// latest.yml 读的是它自己的 version；发版说明从 CHANGELOG 抽 `## vX.Y.Z`。三处任何
// 一处漏改都会出现「装的是新包、检查更新说已是最新」这类静默错误。
//
// 用法：node scripts/check-versions.mjs
'use strict';

import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const read = (relative) => fs.readFileSync(path.join(ROOT, relative), 'utf8');
const problems = [];

const pkgVersion = JSON.parse(read('package.json')).version;
const tauriVersion = JSON.parse(read('src-tauri/tauri.conf.json')).version;

const ymlVersion = (read('docs/update/latest.yml').match(/^version:\s*(\S+)\s*$/m) || [])[1];
if (!ymlVersion) problems.push('docs/update/latest.yml has no version line');

const changelog = read('CHANGELOG.md');
const changelogHasVersion = new RegExp(`^## v${pkgVersion.replace(/\./g, '\\.')}\\s*$`, 'm').test(changelog);
const latestYml = read('docs/update/latest.yml');
const lock = JSON.parse(read('package-lock.json'));

for (const [name, value] of [
  ['src-tauri/tauri.conf.json', tauriVersion],
  ['docs/update/latest.yml', ymlVersion],
  ['package-lock.json', lock.version],
  ['package-lock.json packages[""].version', lock.packages?.['']?.version],
]) {
  if (value !== pkgVersion) problems.push(`${name} is ${value}, package.json is ${pkgVersion}`);
}
if (!changelogHasVersion) problems.push(`CHANGELOG.md has no standalone "## v${pkgVersion}" heading`);
if (!/^releaseDate:\s*['"]?\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}/m.test(latestYml)) {
  problems.push('docs/update/latest.yml releaseDate is missing or not an ISO timestamp');
}
// 本项目禁止自动更新：latest.yml 只允许 version / releaseDate（+注释）。
if (/^(files|path|url|sha512)\s*:/m.test(latestYml)) {
  problems.push('docs/update/latest.yml contains auto-update feed fields (files/path/url/sha512)');
}

// README 里对外展示的「当前版本」与安装包名必须同步，这两处最容易在发版时漏改。
const readme = read('README.md');
const readmeVersions = [...readme.matchAll(/当前版本[：:]?\s*\*\*(\d+\.\d+\.\d+)\*\*/g)].map((m) => m[1]);
if (!readmeVersions.length) problems.push('README.md has no "当前版本 **X.Y.Z**" marker');
for (const v of readmeVersions) {
  if (v !== pkgVersion) problems.push(`README.md 当前版本 is ${v}, package.json is ${pkgVersion}`);
}
if (!readme.includes(`Mineradio-${pkgVersion}-Setup.exe`)) {
  problems.push(`README.md does not mention Mineradio-${pkgVersion}-Setup.exe`);
}

// 本地发布暂存目录（仓库上一级的 releases/，CI 上没有则跳过）。
// 只有当前版本的安装包已经放进 releases/ 时才校验，避免发版前版本号刚 bump 就误报。
const releasesDir = path.resolve(ROOT, '..', 'releases');
const setupName = `Mineradio-${pkgVersion}-Setup.exe`;
const setupPath = path.join(releasesDir, setupName);
if (fs.existsSync(setupPath)) {
  const sumsName = `Mineradio-${pkgVersion}-SHA256SUMS.txt`;
  const sumsPath = path.join(releasesDir, sumsName);
  if (!fs.existsSync(sumsPath)) {
    problems.push(`releases/${sumsName} is missing`);
  } else {
    const raw = fs.readFileSync(sumsPath);
    if (raw[0] === 0xef && raw[1] === 0xbb && raw[2] === 0xbf) problems.push(`releases/${sumsName} must not have BOM`);
    const text = raw.toString('utf8');
    if (!text.includes('\r\n')) problems.push(`releases/${sumsName} must use CRLF line endings`);
    const hash = crypto.createHash('sha256').update(fs.readFileSync(setupPath)).digest('hex').toUpperCase();
    const line = text.split(/\r?\n/).find((item) => item.endsWith(`  ${setupName}`));
    if (!line) problems.push(`releases/${sumsName} has no entry for ${setupName}`);
    else if (line.split('  ')[0].toUpperCase() !== hash) problems.push(`releases/${sumsName} hash does not match ${setupName}`);
  }
  const localLatest = path.join(releasesDir, 'latest.yml');
  if (fs.existsSync(localLatest)) {
    const localVersion = (fs.readFileSync(localLatest, 'utf8').match(/^version:\s*(\S+)\s*$/m) || [])[1];
    if (localVersion !== pkgVersion) problems.push(`releases/latest.yml is ${localVersion}, package.json is ${pkgVersion}`);
  }
}

if (problems.length) {
  console.error(`[version] FAIL ${pkgVersion}`);
  for (const line of problems) console.error(`  - ${line}`);
  process.exit(1);
}
console.log(`[version] OK ${pkgVersion} (package.json = tauri.conf.json = latest.yml; CHANGELOG section present)`);

