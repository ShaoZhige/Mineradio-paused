# Mineradio 架构说明

Mineradio 4.0.0 起是 **Tauri 2 + Rust** 实现：一个 Rust 本地 HTTP 服务 + 一个 Tauri 桌面壳 + 一份零构建的前端静态资源。Electron 版源码归档在 `Electron` 分支（tag `v3.3.0-electron-final`）。

## 目录

| 路径 | 作用 |
|---|---|
| `crates/mineradio-core` | 业务逻辑与纯函数：各平台 API 客户端、登录/歌单/歌词/播放数据层、可单测的纯逻辑 |
| `crates/mineradio-http` | reqwest 薄封装：超时、重试、Cookie、解码 |
| `crates/mineradio-log` | 日志初始化（`%APPDATA%\Mineradio\app.log`） |
| `crates/mineradio-server` | axum 本地服务，复刻 Electron 版 `server.js` 的 125 条 `/api/*` 路由 |
| `crates/mineradio-native` | Win32 原生层：DWM 圆角/边框、HID（Halo PixelBar）、WPE 缩略图合成、整桌模式窗口处理 |
| `src-tauri` | 桌面壳：起服务、建主窗/桌面歌词窗、`window.desktopWindow` 桥（shim + 手写 commands）、NSIS 模板与 capability |
| `public` | 前端：`index.html` + classic script 模块 + 样式 + vendor 库（无打包步骤） |
| `server/qishui-auth-v6` | 汽水音乐签名桥的运行时资源（随安装包分发） |
| `build/apple-music-native/windows` | 苹果音乐本机 companion（随安装包分发，运行时可独立升级） |

## 运行时形态

- 启动时 `src-tauri/src/main.rs` 先在 `127.0.0.1` 起 axum 服务，再把服务地址注入 `window.desktopWindow` 的 shim，主窗加载 `public/index.html`。
- `window.desktopWindow` 的契约由 `src-tauri/src/bridge/shim.js`（生成）与 `bridge/commands.js`（覆写）拼接；每个命令都要在 `main.rs` 的 `generate_handler!` 和 `src-tauri/capabilities/default.json` 的 `allow-<kebab>` 里登记。
  - 契约源文件是冻结的 `docs/API-CONTRACT.json`（130 条桥接项）：`scripts/gen-shim.js` 从它生成 `shim.js`，`scripts/gen-bridge-schema.mjs` 从它生成 `src-tauri/src/bridge/generated/bridge-commands.json`、`generated/commands.ts` 和 `docs/schemas/bridge-commands.md`。两者都有 `--check`，已进闸门；改契约后跑 `npm run shim:gen` / `npm run schema:gen` 重生成。
- 用户数据：配置/cookie/日志在 `%APPDATA%\Mineradio`；WebView2 配置与缓存（登录态）在 `%LOCALAPPDATA%\com.shaozhige.mineradio.dev`。
- 用户配置落盘（统一入口，均在 `%APPDATA%\Mineradio`）：
  - `current-fx-autosave.json`：视觉存档（背景、歌词样式、桌面歌词、整桌模式开关等），渲染进程经回环 `/p3/fx-autosave/*` 同步读写。
  - `user-prefs.json`：`localStorage` 里 `mineradio-*` 键的镜像（关闭行为、音源偏好、VIP 审计、用户视觉预设列表等）。渲染进程在模块加载最前面同步读回填缺失键，之后写键时防抖 400ms 回写。这样即使 WebView2 数据目录被重建，偏好也能从磁盘恢复。

## 构建与校验

```bat
npm ci --ignore-scripts          :: 只装 @tauri-apps/cli
npm run dev                      :: tauri dev
npm run build                    :: 产出 NSIS 安装包
node scripts/gate.js             :: fmt / clippy / test / doc / build / version / notice / shim / schema
npm run notice:check             :: NOTICE-RUST.txt 与 Cargo 元数据一致
```

本地一键脚本：`1-check.bat`（检查 + 全量闸门）、`2-run.bat`（编译并运行）、
`3-build.bat`（打安装包）、`4-release.bat`（校验 → 构建 → tag/推送 → 可选 GitHub Release）。

CI 见 `.github/workflows/tauri.yml`：编译 exe → 冒烟（起 exe、经 WebView2 调试端口反查服务端口、GET `/api/app/version`）→ NOTICE 校验 → 打 NSIS 包。
