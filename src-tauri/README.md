# src-tauri

Mineradio 的 Tauri 桌面壳：启动本地 axum 服务、创建主窗与桌面歌词窗、注入 `window.desktopWindow` 桥。

- `src/main.rs`：入口、窗口、命令注册（`generate_handler!`）
- `src/bridge/`：`shim.js`（`window.desktopWindow` 的静态基础实现）与手写 `commands.js` 覆写
- `capabilities/default.json`：每个 app 命令都需要 `allow-<kebab-name>` 权限
- `windows/installer.nsi`：NSIS 安装模板

新增或改名命令时，需同步 `src/main.rs` 的 `generate_handler!`、`src/build.rs` 的命令清单、
`capabilities/default.json` 与 `bridge/` 下的 JS 实现。构建与开发见仓库根 `README.md` 与 `docs/ARCHITECTURE.md`。
