# Mineradio 架构说明

Mineradio 4.0.0 起是 **Tauri 2 + Rust** 实现：一个 Rust 本地 HTTP 服务 + 一个 Tauri 桌面壳 + 一份零构建的前端静态资源。Electron 版源码归档在 `Electron` 分支（tag `v3.3.0-electron-final`）。

## 目录

| 路径 | 作用 |
|---|---|
| `crates/mineradio-core` | 业务逻辑与纯函数：各平台 API 客户端、登录/歌单/歌词/播放数据层、可单测的纯逻辑 |
| `crates/mineradio-http` | reqwest 薄封装：超时、重试、Cookie、解码 |
| `crates/mineradio-log` | 日志初始化（`<安装目录>\data\app.log`；不可写时回退 `%APPDATA%\Mineradio\app.log`） |
| `crates/mineradio-server` | axum 本地服务，复刻 Electron 版 `server.js` 的 125 条 `/api/*` 路由 |
| `crates/mineradio-native` | Win32 原生层：DWM 圆角/边框、HID（Halo PixelBar）、WPE 缩略图合成、整桌模式窗口处理 |
| `src-tauri` | 桌面壳：起服务、建主窗/桌面歌词窗、`window.desktopWindow` 桥（shim + 手写 commands）、NSIS 模板与 capability |
| `public` | 前端：`index.html` + classic script 模块 + 样式 + vendor 库（无打包步骤） |
| `public/fonts` | 内置歌词字体（woff2 + 授权文本，随安装包分发；字体栈唯一来源是 `lyricFontStackForKey()`，family 名与 `public/css/fonts.css` 的 `@font-face` 必须一致） |
| `server/qishui-auth-v6` | 汽水音乐签名桥的运行时资源（随安装包分发） |
| `build/apple-music-native/windows` | 苹果音乐本机 companion（随安装包分发，运行时可独立升级） |

内置字体说明：歌词渲染不再依赖用户系统字体，`public/css/fonts.css` 用
`font-display: swap` 声明 9 个 family（HarmonyOS Sans SC / Noto Sans SC /
Noto Serif SC / LXGW WenKai / Smiley Sans / Inter / JetBrains Mono /
Cinzel Decorative / UnifrakturCook），`lyricFontStackForKey()` 按 family 名
命中内置字体并在切换样式时用 `document.fonts.load()` 主动预载、加载完成后
重测歌词布局。`public/index.html` 已不再引用 `fonts.googleapis.com` 的远程
样式。字体来源、授权与体积见 `docs/THIRD_PARTY_PORTS.md` 的
「Bundled lyric fonts」小节；独立文档 `public/desktop-lyrics.html` 需要自带
`<link rel="stylesheet" href="css/fonts.css">` 才能使用同一套 family。

## 运行时形态

- 启动时 `src-tauri/src/main.rs` 先在 `127.0.0.1` 起 axum 服务，再把服务地址注入 `window.desktopWindow` 的 shim，主窗加载 `public/index.html`。
- `window.desktopWindow` 的契约由 `src-tauri/src/bridge/shim.js`（生成）与 `bridge/commands.js`（覆写）拼接；每个命令都要在 `main.rs` 的 `generate_handler!` 和 `src-tauri/capabilities/default.json` 的 `allow-<kebab>` 里登记。
  - 契约源文件是冻结的 `docs/API-CONTRACT.json`（130 条桥接项）：`scripts/gen-shim.js` 从它生成 `shim.js`，`scripts/gen-bridge-schema.mjs` 从它生成 `src-tauri/src/bridge/generated/bridge-commands.json`、`generated/commands.ts` 和 `docs/schemas/bridge-commands.md`。两者都有 `--check`，已进闸门；改契约后跑 `npm run shim:gen` / `npm run schema:gen` 重生成。
- 用户数据：**全部在安装目录下的 `data\`**（`<data>`，见下节「数据目录」）；不再写 `%APPDATA%` / `%LOCALAPPDATA%`，只有安装目录不可写时才回退 `%APPDATA%\Mineradio` 并在 `app.log` 记 warning。
- 用户配置落盘（统一入口，均在 `<data>`）：
  - `current-fx-autosave.json`：视觉存档（背景、歌词样式、桌面歌词、整桌模式开关等），渲染进程经回环 `/p3/fx-autosave/*` 同步读写。
  - `user-prefs.json`：`localStorage` 里 `mineradio-*` 键的镜像（关闭行为、音源偏好、VIP 审计、用户视觉预设列表等）。渲染进程在模块加载最前面同步读回填缺失键，之后写键时防抖 400ms 回写。这样即使 WebView2 数据目录被重建，偏好也能从磁盘恢复。

## 壁纸引擎（WPE）

- 场景合成：`src-tauri/src/p3/wpe.rs` 启动 `wallpaper64/32.exe` 后用 `DwmRegisterThumbnail` 把场景窗口缩略到主窗后面的 `WpeSurface`（`crates/mineradio-native/src/wpe_surface.rs`），宿主页面壁纸区域整页透明，UI 照常画在宿主上；`captureMode` 对外是 `dwm-thumbnail`。
- 合成正确性（源窗口停泊）：场景窗口渲染期间由合成层 `follow_loop` 调 `park_source_window()` 挪到虚拟桌面右下角外 1px（`SetWindowPos(HWND_BOTTOM)`），避免源窗口和缩略图在同一屏幕上重复绘制；DWM 缩略图在源窗口离屏后仍实时刷新。调试可用 `MINERADIO_WPE_PARK_SOURCE=0` 关闭停车做对比。
- 启动清扫：`sweep_stale_scenes()` 在 setup 后后台枚举标题以 `Mineradio Wallpaper ` 开头的旧窗口逐个发 `closeWallpaper`，再对没有当前会话的引擎进程兜底强杀，清理上次崩溃/强杀遗留的壁纸窗口。
- 圆角裁切：`follow_loop` 用 `CreateRoundRectRgn` + `SetWindowRgn` 同时裁 **合成层与源窗口**（Electron `DwmSurfaceHost.ApplyCornerRegion(sourceWindow)` 的同等行为）；半径由 `host_corner_radius()` 决定——整桌模式、最大化、或窗口铺满显示器时为 0，壁纸模式下的普通浮窗仍取用户圆角（默认 20）。只裁合成层时，源窗口的方形内容会从宿主圆角外露出。
- 默认静音：启动后对 `-control applyProperties -properties RAW~(...)~END -location <窗口标题>` 并发重试（0/120/320/700/1300/2200ms，截止 8s），成功后按 80/220/650/1500/3200/6500/10000ms 重发覆盖场景重建；`audioMuted` 只有在控制进程真退出后才置 true。
- 生命周期：切换/停止/退出统一走 `close_scene_session_and_wait`（销毁合成层 → `closeWallpaper` → 轮询窗口消失 ≤6s → 对 `wallpaper64/32.exe` 强杀兜底），不再 fire-and-forget，避免旧壁纸窗残留在桌面上。
- 圆角：合成层窗口用 `CreateRoundRectRgn` + `SetWindowRgn` 裁切，半径跟随外壳圆角（DIP×DPI，最大化/全屏/整桌模式归零），窗口尺寸或圆角变化时重算。
- 仍与 Electron 有差异：Authenticode 签名校验未做（找到的引擎直接视为可用）、静音不再复制工程改 `project.json`（改为接口静音）、场景标题排序用大小写不敏感比较代替 `localeCompare('zh-CN')`、文件选择框不设扩展名过滤（选完再校验）；玻璃表面采样仅影响玻璃 GUI，不在壁纸主路径。

## 数据目录

所有运行数据（登录 cookie、配置/自动保存、用户偏好、日志、歌词缓存、WebView2 用户数据与缓存）都在**安装目录下的固定文件夹 `data\`** 里。规则由 `src-tauri/src/data_dir.rs` 统一实现，其它模块只通过 `locate_user_data_dir()` / `MINERADIO_DATA_DIR` 拿根，不再自己拼 `%APPDATA%`。

解析优先级（`resolve_data_root()`）：

1. 环境变量 `MINERADIO_DATA_DIR`（测试/开发隔离用；桌面壳启动时会把最终值写回该变量，服务端与子进程都从它读）；
2. `<exe 所在目录>\data`（安装后就是安装目录；开发时是 `target\debug` / `target\release`）；
3. 若 2 的目录不能创建/写入（例如装进只读的 `Program Files`），回退 `%APPDATA%\Mineradio`，并往 `app.log` 写一条 `data-dir-warning`，保证应用仍可用。

布局（文件名沿用 Electron 时代，避免无谓改动面）：

| 路径 | 内容 |
|---|---|
| `<data>\.cookie`、`.qq-cookie`、`.kugou-cookie`、`.qishui-cookie`、`.qishui-token` | 各平台登录凭据（服务端写） |
| `<data>\.spotify-token.json`、`.spotify-credentials.json`、`.qishui-qr-login.json` | Spotify 凭据、汽水扫码会话卡 |
| `<data>\user-prefs.json`、`current-fx-autosave.json`、`built-in-playlists.json` | 偏好镜像、视觉自动保存、内置歌单库 |
| `<data>\cache-settings.json`、`cache\lyrics\` | 歌词缓存设置与缓存；`cache\beatmaps\` 是节拍图缓存 |
| `<data>\login-easter-egg.json`、`login-easter-egg.dev.json`、`listen-sync-journal.json`、`cuefield-feedback.jsonl` | 彩蛋门状态、监听上报账本、音域反馈 |
| `<data>\app.log` | 应用日志 |
| `<data>\webview\main\` | 主窗口 WebView2 user data（登录态/缓存） |
| `<data>\webview\login\<provider>\` | 官方登录窗口（网易云/QQ/酷狗等）各自的 WebView2 profile |
| `<data>\webview\qishui-auth-v6\` | 汽水扫码签名桥窗口的 WebView2 profile |
| `<data>\.layout-v1`、`.mineradio-data-root` | 布局/迁移 marker、目录归属 marker（安装器与卸载器靠它认领目录） |

启动时（`data_dir::bootstrap()`，在初始化 logger **之前**）：

- 若 `<data>\.layout-v1` 不存在：说明是新布局首次启动，把旧 `%APPDATA%\Mineradio` 里的普通文件复制进 `<data>`（`.cookie`、`user-prefs.json`、`current-fx-autosave.json`、`custom-sources`、`exports` 等）；顶层 `cache/`、`lyric-cache/`、旧 WebView2 profile 目录、旧 Electron 版留下的整套 Chromium profile 目录（`Cache`、`Code Cache`、`Network`、`Local Storage`、`Partitions`、`login-window-*`、`qishui-auth-v6` 等）**不搬**（缓存可重建、profile 新版本不用），但会把旧 `cache-settings.json` 的 `rootPath` 改指 `<data>\cache`。旧 Tauri 版写在 `<安装目录>\userdata\.installer-language` 的语言标记、以及旧版放在安装目录根的 `.spotify-credentials.json` / `.spotify-token.json` / `.qishui-qr-login.json` 也会迁过来。
- 例外：`%APPDATA%\Mineradio\apple-music-companion`（Apple Music 伴生进程的 WebView2 profile）仍被新版本使用，会排掉 `Cache` 等缓存子目录、>16MiB 的大文件和 `native.lock` 后复制到 `<data>\apple-music-companion`。
- 旧 `%LOCALAPPDATA%\com.shaozhige.mineradio.dev\EBWebView` 存在且新主窗 profile 为空时，把主窗口 WebView2 profile 复制到 `<data>\webview\main`，跳过 `Cache`/`Code Cache`/`GPUCache`/`ShaderCache`/`Dawn*` 等缓存子目录及 >16MiB 的大文件（登录态主要靠 `.cookie` 迁移，WebView2 缓存不搬也不影响登录）。
- 迁移幂等：目标文件已存在时**不覆盖**；单个文件复制失败只记 warning、不阻塞启动；旧目录**保留不删**（磁盘上还有一份，用户想回滚/核对随时能看）。
- 写 `.layout-v1` 后迁移不再执行，旧目录后续的变化不会回灌。
- `MINERADIO_STARTUP_QA_USER_DATA` 优先级最高：设了它时主窗 WebView2 用该目录，QA 结束后可整份删掉，不污染真实 data。

安装/升级/卸载（`src-tauri/windows/installer.nsi`）：

- 升级安装只覆盖程序文件，**绝不删除 `$INSTDIR\data`**；安装器还会在 `data` 里补写 `.mineradio-data-root` 归属标记。
- 卸载确认页由 Tauri 模板提供复选框「删除应用程序数据」（`deleteAppData`），**默认不勾选**。勾选 → 连 `$INSTDIR\data` 一起删（登录/配置/缓存全部不可恢复）；不勾 → 只删程序文件、快捷方式与注册表项，卸载后安装目录里只剩 `data\`。
- 保留数据的卸载会让 `$INSTDIR\data\.mineradio-data-root` 留下，重新安装到**同一位置**时安装器能认领该目录（即使 `.mineradio-install-root` 已被删），应用启动后直接读回原有数据。
- 安装位置变了（换盘/换目录）视为找不到旧数据，不做跨位置迁移；想搬就把整个 `data\` 文件夹一起复制过去。静默卸载 `/DELETEAPPDATA` 等价于勾选删除数据。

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

CI 见 `.github/workflows/tauri.yml`（`Tauri Windows`）：版本/桥接契约一致性 → `cargo fmt --check` →
`clippy --workspace --all-targets -D warnings` → 测试（core/http/log/server，再跑 desktop 的同一份
`cargo test`）→ 编译 exe → 冒烟（起 exe、经 WebView2 调试端口反查服务端口、GET `/api/app/version`
应为 4.0.0）→ NOTICE 校验 → 打 NSIS 包 → 上传构建产物 `mineradio-setup`（Windows runner 用
`actions/upload-artifact`，安装器在产物里的 `bundle/nsis/*.exe`）。Actions 引用统一锁 commit SHA；
`Tauri Windows` 失败时会把失败用例日志贴成 commit comment，便于直接从提交页看。
