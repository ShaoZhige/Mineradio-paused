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
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const read = (relative) => fs.readFileSync(path.join(ROOT, relative), 'utf8');
const problems = [];

const pkgVersion = JSON.parse(read('package.json')).version;
const tauriVersion = JSON.parse(read('src-tauri/tauri.conf.json')).version;

const ymlVersion = (read('docs/update/latest.yml').match(/^version:\s*(\S+)\s*$/m) || [])[1];
if (!ymlVersion) problems.push('docs/update/latest.yml has no version line');

const changelog = read('CHANGELOG.md');
const changelogHasVersion = changelog.includes(`## v${pkgVersion}`);

for (const [name, value] of [
  ['src-tauri/tauri.conf.json', tauriVersion],
  ['docs/update/latest.yml', ymlVersion],
]) {
  if (value !== pkgVersion) problems.push(`${name} is ${value}, package.json is ${pkgVersion}`);
}
if (!changelogHasVersion) problems.push(`CHANGELOG.md has no "## v${pkgVersion}" section`);

if (problems.length) {
  console.error(`[version] FAIL ${pkgVersion}`);
  for (const line of problems) console.error(`  - ${line}`);
  process.exit(1);
}
console.log(`[version] OK ${pkgVersion} (package.json = tauri.conf.json = latest.yml; CHANGELOG section present)`);

