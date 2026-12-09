"use strict";

// 本仓库的 cargo 统一走 `ztest/cargo.bat`，它在 bat 里 `set CARGO_TARGET_DIR=E:\mr-target`。
// 直接 `node scripts/xxx.js` 时没有这个环境变量，脚本如果要找编译产物（mineradio-server.exe、
// examples/http_probe.exe），必须按同样的规则解析 target 目录，否则会去仓库根下找 `target/`
// 并误报「先 cargo build」。解析顺序：
//   1. 环境变量 CARGO_TARGET_DIR（CI / 手动指定）
//   2. ztest/cargo.bat 里的 CARGO_TARGET_DIR 行（本机开发）
//   3. 仓库根/target（标准 cargo 布局）

const fs = require("node:fs");
const path = require("node:path");

const PROJECT_ROOT = path.join(__dirname, "..", "..");

function resolveCargoTargetDir() {
  if (process.env.CARGO_TARGET_DIR) return path.resolve(process.env.CARGO_TARGET_DIR);
  const bat = path.join(PROJECT_ROOT, "ztest", "cargo.bat");
  if (fs.existsSync(bat)) {
    const m = fs.readFileSync(bat, "utf8").match(/^\s*set\s+"?CARGO_TARGET_DIR=([^"\r\n]+)"?/im);
    if (m) return path.resolve(m[1].trim());
  }
  return path.join(PROJECT_ROOT, "target");
}

function debugBinary(...parts) {
  return path.join(resolveCargoTargetDir(), "debug", ...parts);
}

module.exports = { PROJECT_ROOT, resolveCargoTargetDir, debugBinary };
