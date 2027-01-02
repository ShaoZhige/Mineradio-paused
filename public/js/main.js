// Mineradio 的唯一 ESM 入口（方案 02 §3.2）。
//
// 执行顺序（module script 为 defer：文档解析完、DOMContentLoaded 之前运行）：
//   1. vendor classic（head 里，先于一切）+ preload-mode.js；
//   2. 本文件（ESM 先行）；
//   3. loadLegacyScripts() 注入 index-loader.js，按原顺序装载全部 classic 模块。
//
// 铁律（方案 02 R-ORDER）：本文件与它静态 import 的模块**顶层只允许定义**，
// 禁止读 DOM / localStorage / legacy 全局 —— 那些都发生在 loadLegacyScripts() 之后。
// 已迁移的 ESM 模块在这里 import；被 classic 或 on* 调用的桥接（R-BRIDGE）
// 将集中在 legacy/bridge.js 登记，本文件不直接写 window.*（诊断标记除外）。
// 已迁移的 ESM 模块在 bridge.js 里挂回 window；classic 模块按全局名访问它们，
// 所以 bridge 必须在注入 legacy 脚本之前同步装好（尤其 window.MineradioI18n）。
import { installLegacyBridges } from './legacy/bridge.js';
import { loadLegacyScripts } from './legacy/legacy-loader.js';

// 诊断标记：Rust 侧/日志排查「ESM 入口有没有跑到」用。
window.__MINERADIO_ESM_BOOT__ = true;

installLegacyBridges();
loadLegacyScripts();
