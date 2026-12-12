#!/usr/bin/env node
'use strict';

// 把 Tauri 默认命名的 NSIS 安装包对齐 Electron 版的发布文件名。
//
// 为什么需要它：Tauri v2 的 nsis 配置没有 artifactName（Electron 的 electron-builder 有），
// 产物固定叫 `Mineradio_3.3.0_x64-setup.exe`。发布脚本、下载页和更新日志一直用
// `Mineradio-3.3.0-Setup.exe` 这个名字，所以构建完补一个确定性步骤把名字对上，
// 而不是让每个发布者手改名（手改名一定会漏、会大小写不一致）。
//
// 做法：拷贝而不是移动。默认命名是 Tauri 自己的约定，CI/脚本可能还在用它；
// 对齐名是给人下载的。两份都留，体积代价可以接受（本地构建产物不入库）。
//
// 用法：
//   node scripts/rename-nsis-artifact.js
//   node scripts/rename-nsis-artifact.js --dir D:/mr-target/release/bundle/nsis
//   CARGO_TARGET_DIR=D:/mr-target node scripts/rename-nsis-artifact.js
//
// 退出码：0 = 已有/已产出对齐名；1 = 找不到安装包或元数据不对。

const fs = require('fs');
const path = require('path');

const appRoot = path.resolve(__dirname, '..');

function fail(message) {
  console.error('[rename-nsis-artifact] ' + message);
  process.exit(1);
}

function argValue(flag) {
  const i = process.argv.indexOf(flag);
  if (i === -1) return '';
  const value = process.argv[i + 1] || '';
  return value && !value.startsWith('--') ? value : '';
}

const configPath = path.join(appRoot, 'src-tauri', 'tauri.conf.json');
if (!fs.existsSync(configPath)) fail('缺少 src-tauri/tauri.conf.json');
const config = JSON.parse(fs.readFileSync(configPath, 'utf8'));
const productName = config.productName;
const version = config.version;
if (!productName || !version) fail('tauri.conf.json 缺少 productName/version');

const explicitDir = argValue('--dir');
const cargoTargetDir = process.env.CARGO_TARGET_DIR
  ? path.resolve(appRoot, process.env.CARGO_TARGET_DIR)
  : '';
const bundleDir = explicitDir
  ? path.resolve(explicitDir)
  : (cargoTargetDir
      ? path.join(cargoTargetDir, 'release', 'bundle', 'nsis')
      : path.join(appRoot, 'src-tauri', 'target', 'release', 'bundle', 'nsis'));

if (!fs.existsSync(bundleDir)) fail('找不到 NSIS 产物目录：' + bundleDir + '（先跑 npx tauri build --bundles nsis）');

const expectedName = productName + '-' + version + '-Setup.exe';
const expectedPath = path.join(bundleDir, expectedName);

function sizeText(file) {
  const bytes = fs.statSync(file).size;
  return (bytes / 1024 / 1024).toFixed(1) + ' MiB / ' + bytes + ' bytes';
}

if (fs.existsSync(expectedPath)) {
  console.log('[rename-nsis-artifact] 已存在对齐名产物：' + expectedPath + '（' + sizeText(expectedPath) + '）');
  process.exit(0);
}

// Tauri 的默认名：<productName>_<version>_<arch>-setup.exe（大小写随版本可能变，用正则兜住）
const candidates = fs.readdirSync(bundleDir)
  .filter((name) => /\.exe$/i.test(name) && /-setup\.exe$/i.test(name))
  .map((name) => path.join(bundleDir, name))
  .filter((file) => fs.statSync(file).isFile());

if (candidates.length === 0) fail('目录里没有 *-setup.exe：' + bundleDir);

// 取最新的那个，避免历史产物混进发布
candidates.sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs);
const source = candidates[0];

fs.copyFileSync(source, expectedPath);
console.log('[rename-nsis-artifact] ' + path.basename(source) + ' → ' + expectedName);
console.log('[rename-nsis-artifact] 产物：' + expectedPath + '（' + sizeText(expectedPath) + '）');
