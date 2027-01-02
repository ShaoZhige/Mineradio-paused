# Mineradio 架构说明

Mineradio 4.0.0 起是 **Tauri 2 + Rust** 实现：一个 Rust 本地 HTTP 服务 + 一个 Tauri 桌面壳 + 一份零构建的前端静态资源。Electron 版源码归档在 `Electron` 分支（tag `v3.3.0-electron-final`）。

相关文档：[README](../README.md)（用户向功能/安装/构建）、[播放链路术语](PLAYBACK_RUNTIME_TERMS.md)、[日志约定](LOGGING.md)、[自定义音源](LX_CUSTOM_SOURCE.md)、[无边框窗口](FRAMELESS-WINDOW.md)、[第三方移植与授权](THIRD_PARTY_PORTS.md)、[隐私与用户数据](../PRIVACY.md)。

## 目录

| 路径 | 作用 |
|---|---|
| `crates/mineradio-core` | 业务逻辑与纯函数：各平台 API 客户端、登录/歌单/歌词/播放数据层、可单测的纯逻辑 |
| `crates/mineradio-http` | reqwest 薄封装：超时、重试、Cookie、解码 |
| `crates/mineradio-log` | 日志初始化（`<安装目录>\data\app.log`；不可写时回退 `%APPDATA%\Mineradio\app.log`） |
| `crates/mineradio-server` | axum 本地服务，提供 125 条 `/api/*` 路由 |
| `crates/mineradio-native` | Win32 原生层：DWM 圆角/边框、HID（Halo PixelBar）、WPE 缩略图合成、整桌模式窗口处理 |
| `src-tauri` | 桌面壳：起服务、建主窗/桌面歌词窗、`window.desktopWindow` 桥（shim + 手写 commands）、NSIS 模板与 capability |
| `public` | 前端：`index.html` + classic script 模块 + 样式 + vendor 库（无打包步骤） |
| `public/fonts` | 内置歌词字体（woff2 + 授权文本，随安装包分发；字体栈唯一来源是 `lyricFontStackForKey()`，family 名与 `public/css/fonts.css` 的 `@font-face` 必须一致） |
| `server/qishui-auth-v6` | 汽水音乐签名桥的运行时资源（随安装包分发） |
| `build/apple-music-native/windows` | 苹果音乐本机 companion（随安装包分发，运行时可独立升级） |

内置字体说明：歌词渲染不再依赖用户系统字体，`public/css/fonts.css` 用
`font-display: swap` 声明 9 个 family（HarmonyOS Sans SC / Noto Sans SC /
Noto Serif SC / LXGW WenKai / MR Playful Sans / Inter / JetBrains Mono /
MR Antique Display / MR Fraktur），`lyricFontStackForKey()` 按 family 名
命中内置字体并在切换样式时用 `document.fonts.load()` 主动预载、加载完成后
重测歌词布局。`public/index.html` 已不再引用 `fonts.googleapis.com` 的远程
样式。字体来源、授权与体积见 `docs/THIRD_PARTY_PORTS.md` 的
「Bundled lyric fonts」小节；独立文档 `public/desktop-lyrics.html` 需要自带
`<link rel="stylesheet" href="css/fonts.css">` 才能使用同一套 family。

## 运行时形态

- 启动时 `src-tauri/src/main.rs` 先在 `127.0.0.1` 起 axum 服务，再把服务地址注入 `window.desktopWindow` 的 shim，主窗加载 `public/index.html`。
- `window.desktopWindow` 由 `src-tauri/src/bridge/shim.js`（基础实现）与 `bridge/commands*.js`（各模块覆写）拼接而成；每个命令都要在 `main.rs` 的 `generate_handler!`、`src/build.rs` 的命令清单、以及对应窗口的 capability（`src-tauri/capabilities/<window>.json`）的 `allow-<kebab>` 里登记。
- 安全边界（P2-1）：四个页面窗口各有一份 capability（`main.json` / `desktop-lyrics.json` / `music-widget.json` / `wpe-burn.json`），`windows` 只列自己、`remote.urls` 按 IPC `Origin` 头（仅 `http://127.0.0.1:<port>`，不含路径——Tauri 的 URLPattern 只在 `pathname` 为 `/` 时当作任意路径，写成 `/index.html` 这类精确路径会匹配不到 Origin，导致该窗口全部 invoke 被 ACL 拒）放行本地服务；页面隔离靠 `windows` + 权限最小化 + `nav_guard` 导航白名单（`nav_guard.rs` 的 `capabilities_match_ipc_origin` 测试锁住这一点）；三个覆盖层只拿到各自必需的少数 `allow-*`（桌面歌词 5 条、悬浮窗 5 条、燃烧覆盖层 3 条）加 `core:default`，歌单/登录/外链/文件 IO 只属主窗。登录窗（`login-window-*`、`qishui-auth`）加载第三方页面，不授予任何 capability。各窗口的 `WebviewWindowBuilder` 还挂了 `nav_guard::allow_local_page`（只放行同端口本页与 `about:blank`，外链必须走 `open_external_url`）。本地服务的 `guard` 校验 Host / Origin / 跨站 / `/internal` token，以及 `/api` 非 GET 请求的 `x-mineradio-session` 头（token 由 shim 注入 `window.__MINERADIO_SESSION__`；前端走 `apiJson`，`src-tauri/src/bridge/*.js` 里若直接 `fetch('/api/...')` 也必须手动带上，否则 403 `bad-session`），所有响应补 `X-Content-Type-Options`、`Referrer-Policy`、`Cross-Origin-Resource-Policy`、`Permissions-Policy`，HTML 响应另带 `Content-Security-Policy`；CSP 由本地服务发响应头而不是写 `tauri.conf.json` 的 `app.security.csp`——Tauri 只对自己的协议响应注入 `csp`，对 `WebviewUrl::External(http://127.0.0.1:*)` 页面不生效（`crates/mineradio-server/src/http.rs` 的 `content_security_policy(port)`）。已知口子：`style-src` 仍留 `'unsafe-inline'`（`index.html` 的 `style=` 属性与 `<style>` 块尚未迁移）；`script-src` 已于 2027-01-02 收紧为 `'self'`——`index.html` 与模块模板的 300+ 内联 `on*` 属性全部改为 `data-on-*` 属性，由 `public/js/legacy/inline-actions.js` 的 document 级委托分发器接管（表达式子集与语义对齐说明见该文件头注释），三个覆盖层页面的内联 `<script>` 外置为 `js/overlays/*.js`，回流守卫在 `scripts/check-inline-actions.mjs`；`index-loader.js` 原先用 `el.text` 动态注入的 boot 钩子地基与惰性加载运行时同样是内联脚本、同样会被 CSP 拦（会令 boot hooks 全部静默失效、面板滚动懒渲染不退，虚拟列表底部出现永久空白），已外置为 `js/legacy/boot-hooks.js` 与 `js/legacy/runtime-lazy.js`（与模块同队列 async=false 注入，排在全部模块之后自行 flush）；`img-src` / `media-src` / `connect-src` 显式列出本地曲库回环媒体服务的 8 个端口（47840–47847）和 WPE 的 `mineradio-wallpaper:` / `http://mineradio-wallpaper.*`；其中 `img-src` 另放行 `http://127.0.0.1:*` —— WPE「捕获渲染」（`wallpaperEngineCaptureRender`）的捕获流 worker 每次 `TcpListener::bind("127.0.0.1:0")` 取随机端口，壁纸 `<img id="wallpaper-engine-capture-image">` 加载 `captureStreamUrl` 时端口不可预知（2027-01-02 修复：此前只列 47840–47847，命中时被 CSP 拦成空白壁纸，`app.log` 记 `csp-violation directive:img-src`；`tests.rs` 的 `csp_source_matches` 相应支持端口通配 `*`）；`img-src`（封面/头像）与 `media-src`（音频/MV）对 `https:` 放行，对 `http:` 只按平台 CDN 白名单放行（网易云 `*.music.126.net`、QQ `*.gtimg.cn`/`*.qlogo.cn`/`*.qqmusic.qq.com`、酷狗 `*.kugou.com`、汽水 `*.douyinpic.com`/`*.byteimg.com`/`*.douyinvod.com` 等，裸域与通配成对写），不开全量 `http:`；`script-src` 额外放行 `https://cdn.jsdelivr.net`（AI 深度 `15-ripples-cover-depth.js` 动态 import transformers.js、手势识别 `00-gesture-control.js` 加载 mediapipe）与 `'wasm-unsafe-eval'`（onnxruntime/mediapipe 编译 wasm），`connect-src` 另放行 Tauri IPC（`http://ipc.localhost`）、jsdelivr 与 HuggingFace（`huggingface.co` / `*.hf.co` 模型权重下载），`worker-src` 放行 `blob:` 与 jsdelivr；平台资源放行矩阵与拒绝非白名单断言由 `crates/mineradio-server/src/tests.rs` 的 `csp_platform_resource_matrix` 测试保证。
- 用户数据：**全部在安装目录下的 `data\`**（`<data>`，见下节「数据目录」）；不再写 `%APPDATA%` / `%LOCALAPPDATA%`，只有安装目录不可写时才回退 `%APPDATA%\Mineradio` 并在 `app.log` 记 warning。
- 用户配置落盘（统一入口，均在 `<data>`）：
  - `current-fx-autosave.json`：视觉存档（背景、歌词样式、桌面歌词、整桌模式开关等），渲染进程经回环 `/p3/fx-autosave/*` 同步读写。
  - `user-prefs.json`：`localStorage` 里 `mineradio-*` 键的镜像（关闭行为、音源偏好、VIP 审计、用户视觉预设列表等）。渲染进程在模块加载最前面同步读回填缺失键，之后写键时防抖 400ms 回写。这样即使 WebView2 数据目录被重建，偏好也能从磁盘恢复。
- 整桌模式（`window.desktopWindow` 的 `wallpaperMode`）：进入时由 `src-tauri/src/p3/desktop.rs` 记录窗口快照（位置/尺寸/是否最大化/是否全屏），退出时按快照恢复。若进入时主窗处于**全屏**，先退出全屏再取快照，并把「全屏或铺满整屏的窗口矩形」归一成默认窗口尺寸（1280×800 居中，屏幕更小时收窄）——否则退出桌面模式会得到一块 1920×1080 的"全屏化窗口"（还带圆角）。恢复后主窗只应处于「普通小窗」或「最大化」两种窗口态，全屏态只由全屏/沉浸流程控制。

## 无边框窗口（失焦不露原生标题栏）

主窗是无边框透明窗口（`decorations(false)` + `transparent(true)`）。Tauri/tao 在 Windows 上仍会把 `WM_NCACTIVATE` 交给 `DefWindowProc`，失焦瞬间会重画一次原生标题栏 / 1px 边框，在透明页面下就会透出来。根治做法是在 `crates/mineradio-native/src/dwm.rs` 里对主窗做进程内 WndProc 子类化（`install_frameless_proc`）：`WM_NCACTIVATE` 返回 1 且不转发，`WM_NCPAINT` / `WM_NCUAHDRAWCAPTION` / `WM_NCUAHDRAWFRAME` 返回 0，其余消息转发给 tao 的原窗口过程；主窗 setup 时安装一次。这样所有失焦来源（点桌面、右键桌面、Alt+Tab、弹窗、锁屏……）都被统一覆盖，`Focused` 事件不再重剥（避免整窗重绘 / 闪一下），只有 `Resized` 会 `strip_caption` 并刷新壁纸圆角。调研与失焦来源矩阵见 `docs/FRAMELESS-WINDOW.md`。

## 壁纸引擎（WPE）

- 场景合成：`src-tauri/src/p3/wpe.rs` 启动 `wallpaper64/32.exe` 后用 `DwmRegisterThumbnail` 把场景窗口缩略到主窗后面的 `WpeSurface`（`crates/mineradio-native/src/wpe_surface.rs`），宿主页面壁纸区域整页透明，UI 照常画在宿主上；`captureMode` 对外是 `dwm-thumbnail`。
- 合成正确性（DWM 跟随）：DWM 模式下 `follow_loop` 让**源窗口跟随宿主窗口**——`SetWindowPos` 同位置、同步尺寸（`sourceWindowRect == hostWindowRect`），z-order 压在合成层下，DWM 缩略图按窗口矩形 1:1 映射，所以移动/全屏/小窗/最小化都不需要重建会话；源窗口只在捕获渲染或宿主隐藏时停泊到虚拟桌面右下角外 1px（`park_source_window()` / 带尺寸的 `park_source_window_sized()`，`SetWindowPos(HWND_BOTTOM)`），避免源窗口与缩略图重复绘制或旧尺寸残留。调试可用 `MINERADIO_WPE_PARK_SOURCE=0` 关闭停泊做对比。缩略图属性按 `ThumbnailCache`（目标矩形 + 源窗口尺寸 + 透明度）去重，只在变化时下发；下发时**显式带 `TNP_RECTSOURCE = (0, 0, w, h)`**，并先移动源窗口再更新缩略图（`follow_loop` 内顺序与 Electron `FollowHost` 一致）。省略源矩形时 DWM 会缓存源窗口客户区尺寸，全屏→窗口快速往返后会按旧尺寸缩放，WPE 壁纸在窗口里只剩左上 2/3 且之后一直重影；该回归由 `thumbnail_cache_invalidates_when_source_window_resizes` 单测锁定。
- 启动清扫：`sweep_stale_scenes()` 在 setup 后后台枚举标题以 `Mineradio Wallpaper ` 开头的旧窗口逐个发 `closeWallpaper`，再对没有当前会话的引擎进程兜底强杀，清理上次崩溃/强杀遗留的壁纸窗口。
- 冷启动自动恢复与上次壁纸缓存：选中记录（`mineradio-wallpaper-engine-selection-v1`）随 `user-prefs.json` 镜像回填。启动时先等模块顶层跑完（boot 钩子）再探测选中项并按需懒加载 WPE 模块；模块顶层的 `initializeWallpaperEngineLibrary()` 用选中项直接发起一次启动（不必等库扫描），随后并行的库扫描只刷新标题/元数据，不重复启动。主进程 `native_scene_target()` 启动前先读 `<data>\cache\wallpaper-engine\last-wallpaper.json`（单槽：`version`/`id`/`fingerprint`/`savedAt`/`target`；指纹取 `projectFile`/`scenePackage`/`media` 的 mtime+字节数，`cached_target_is_usable` 再校验 scene 包非空 / video 文件存在），命中即跳过库扫描与 manifest 解析，`app.log` 记 `wpe-last-wallpaper`（命中不带 `saved`，写入带 `saved:1`）；未命中、源文件被改或校验失败则回落原库扫描路径，成功启动后覆盖缓存。未启用（`active=false`）不自动拉起。修复前的竞态：惰性运行时在模块顶层执行前就同步读未水合的 localStorage，自动恢复从不触发。
- 圆角裁切：`follow_loop` 用 `CreateRoundRectRgn` + `SetWindowRgn` 同时裁 **合成层与源窗口**；半径由 `host_corner_radius()` 决定——整桌模式、最大化、或窗口铺满显示器时为 0，壁纸模式下的普通浮窗仍取用户圆角（默认 20）。只裁合成层时，源窗口的方形内容会从宿主圆角外露出。
- 任务栏图标：WPE 源窗口是 `wallpaper64.exe` 的顶层弹出窗，引擎默认不设 `WS_EX_TOOLWINDOW`，启用壁纸后任务栏会多出一个「Mineradio Wallpaper …」图标。`start_native_scene` 在 pre-park 命中源窗口时与拿到 `child_hwnd` 后各调用一次 `wpe_surface::hide_source_window_from_taskbar()`：补 `WS_EX_TOOLWINDOW`、去掉 `WS_EX_APPWINDOW`，只改 exstyle，不动几何 / 可见性 / DWM 缩略图与抓帧；任务栏与 Alt-Tab 只保留 Mineradio 自己的图标。
- 捕获渲染（`captureRender`）：`startWallpaperEngineScene` 带 `captureRender: true` 时改走 `capture-worker`——`crates/mineradio-native/src/wpe_capture/` 用 `PrintWindow(PW_CLIENTONLY|PW_RENDERFULLCONTENT)` 抓场景窗口帧（抓帧上限随 `fps`（默认 60、夹 15..=240；渲染端按 `foregroundFpsMode` 传运行期目标帧率，vsync 取估计刷新率）、JPEG 质量 70、4:2:0），经回环 HTTP `http://127.0.0.1:<port>/stream/<token>` 以 `multipart/x-mixed-replace` 输出，渲染页用 `#wallpaper-engine-capture-image` 显示；捕获模式下源窗口停泊离屏但**按宿主矩形同步尺寸**（离屏重渲染），全屏↔小窗后抓到的帧就是当前窗口分辨率；`captureMode` 为 `capture-worker` 并返回 `captureStreamUrl`，会话状态 `captureStats` 暴露帧数/连接数/抓取与编码耗时用于诊断。抓帧与编码解耦：`CaptureOptions.grab_workers` 控制并行抓帧线程数（0=自动：目标 ≤30fps 取 1、≤60fps 取 3、更高取 4，上限 4；`MINERADIO_WPE_CAPTURE_WORKERS` 可本地覆盖），各线程用 `PrintWindow` 抓最新原始帧写入 raw 槽位，独立编码线程取最新帧做 JPEG 并发布（旧原始帧被覆盖丢弃，RGB 缓冲池复用），HTTP 推流再按 `fps` 限速——单次 PrintWindow 约 26–65ms/帧（随系统负载波动）、编码约 7ms/帧，单线程抓帧只有约 30fps，并行抓帧才能让高刷新/高帧率档真正生效。推流节拍按排定时刻累加（`next_send = scheduled + interval`，落后超过一拍再对齐当前时刻），避免条件变量唤醒过冲与写入耗时把 60fps 压到约 44fps。DWM 模式仍返回 `dwm-thumbnail`。
- 默认静音：与 Electron v3.3.0 一致，只通过 Wallpaper Engine 的 `-control applyProperties` 把当前场景的静音属性（`volume: 0` 及 `autoMuted` 属性的 `muteValue`）写回去，并在场景重建后按 Electron 节奏重申（首次重试 0/120/320/700/1300/2200ms、截止 8s，之后密集重发并在稳态约每 5s 补发，直到会话结束）。**不修改 Windows 音频会话**：同一 `wallpaper64.exe` 进程同时承载 Mineradio 场景与桌面 WPE 壁纸，像 4.0～4.2 那样按进程族调用 WASAPI `SetMute(true)` 会把桌面壁纸一起静音，导致 Wallpaper Engine 的音频响应失效（GitHub issue #10）。`audioMuted` 以属性命令成功下发为准。
- 用户属性：`crates/mineradio-native/src/wpe_user_props.rs` 读 Wallpaper Engine 的 `config.json`（`<用户>.wproperties[规范化项目路径].Monitor0`，规范化先 `\`→`/` 再剥 `//?/` 前缀、合并斜杠、小写），按场景 manifest 的属性描述符过滤（未知键丢弃、滑块/开关/下拉/文本/颜色类型校验、上限 256 条 / 512 字符），与静音属性合并成一次 `applyProperties`：**用户属性先放、静音属性后放**，同名键以静音为准（`volume` 恒为 0）；启用/无配置/解析失败都写 `app.log` 的 `wpe-user-properties` 事件（`saved`/`applied`/`error`），会话状态带 `userPropertyCount`。属性命令的参数拼法与引擎控制协议对齐：`-properties` 后的 `RAW~({...})~END` 必须**原样透传**（Windows 上 `CommandExt::raw_arg`，与 Electron `windowsVerbatimArguments` 相同），其余参数按 Windows 规则加引号；若用 Rust 默认参数转义，JSON 里的 `"` 会变成 `\"`，引擎仍返回 0 但会静默丢弃整条属性载荷（用户配置与 `volume: 0` 都会失效）。`quote_windows_argument` / `wallpaper_raw_properties_index` / `append_control_args` 负责该拼装，并有单测 `control_arguments_quote_like_electron_and_keep_raw_properties_verbatim` 锁定。
- 生命周期：切换/停止/退出统一走 `close_scene_session_and_wait`（销毁合成层 → `closeWallpaper` → 轮询窗口消失 ≤6s → 对 `wallpaper64/32.exe` 强杀兜底），不再 fire-and-forget，避免旧壁纸窗残留在桌面上。
- 已知限制：Authenticode 签名校验未做（找到的引擎直接视为可用）、静音只依赖属性接口（不改写 `project.json` / `scene.pkg`，不修改 Windows 音频会话；没有音频属性的场景不会强制静音）、场景标题排序用大小写不敏感比较、文件选择框不设扩展名过滤（选完再校验）；玻璃表面采样仅影响玻璃 GUI，不在壁纸主路径。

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
| `<data>\cache-settings.json`、`cache\lyrics\` | 歌词缓存设置与缓存；`cache\beatmaps\` 是节拍图缓存；`cache\wallpaper-engine\last-wallpaper.json` 是上次成功启动的 WPE 壁纸目标缓存（单槽，冷启动免扫盘自动恢复） |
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
- `MINERADIO_STARTUP_QA_USER_DATA` 优先级最高：设了它时主窗 WebView2 用该目录，测试结束可整份删掉，不污染真实 data。

安装/升级/卸载（`src-tauri/windows/installer.nsi`）：

- 升级安装只覆盖程序文件，**绝不删除 `$INSTDIR\data`**；安装器还会在 `data` 里补写 `.mineradio-data-root` 归属标记。
- 卸载确认页由 Tauri 模板提供复选框「删除应用程序数据」（`deleteAppData`），**默认不勾选**。勾选 → 连 `$INSTDIR\data` 一起删（登录/配置/缓存全部不可恢复）；不勾 → 只删程序文件、快捷方式与注册表项，卸载后安装目录里只剩 `data\`。
- 保留数据的卸载会让 `$INSTDIR\data\.mineradio-data-root` 留下，重新安装到**同一位置**时安装器能认领该目录（即使 `.mineradio-install-root` 已被删），应用启动后直接读回原有数据。
- 安装位置变了（换盘/换目录）视为找不到旧数据，不做跨位置迁移；想搬就把整个 `data\` 文件夹一起复制过去。静默卸载 `/DELETEAPPDATA` 等价于勾选删除数据。

## 4.2.0 移植自二改版的功能（模块地图）

4.2.0 合并了上游二改版（Electron 2.1.3）里用户确认保留的功能；均为产品功能，不改变既有模块边界。总览：

- 收听统计：`public/js/modules/05-playback/12-listen-stats-panel.js` + `public/css/listen-stats-panel.css`（`#listen-stats-mask` 静态 modal 在 `index.html`，数据复用 `05-playback/02-listen-stats.js` 的 `mineradio-listen-stats-v1` / `mineradio-listen-rollup-v2`；入口 `openListenStatsPanel()`）。
- 播放历史：`06-lyrics/07-playback-history.js` + `playback-history.css`（`mineradio-playback-history-v1`，上限 50 首、60s 去重、10s 进度落盘、`restorePlaybackHistoryEntry()` 续播+本地文件重导入提示）；入口在「我的歌单」工具条 `#pl-toolbar`（弹层 portal 挂 `body`；若歌单面板不可见会自动收起）。
- 队列扩展：`05-playback/10-queue-actions.js` 的 `sortQueueBy`（默认/标题/歌手/时长/随机；默认恢复歌单原始顺序——载入歌单时由 `captureQueueDefaultOrder()` 记基线、续页按 `appendQueueDefaultOrderSongs()` 追加，其它来源在首次排序前懒捕获基线；随机即打乱当前队列）与 `PLAYLIST_ORDER_STORE_KEY` 持久化；`06-lyrics/01-playlist-panel-shell.js` 的 `refreshQueueSummaryBar()` 驱动 `#queue-summary-bar`（`#playlist-panel-tools` 内只含 `#queue-summary-meta` 一段细字，不再有下一首/预计播完；随页签切换内容并挪到当前页签的动作行与搜索框之间：队列=共 N 首 · 总时长；歌单=共 N 个歌单；播客=共 N 个播客；歌单/播客的总数不随搜索过滤变化）与排序菜单 `toggleQueueSortMenu()` / `chooseQueueSortMode()` / `updateQueueSortToolbarActive()` 驱动 `#queue-sort-btn` + 挂 `body` 的毛玻璃浮层 `#queue-sort-menu`（默认/标题/歌手/时长/随机；`queueSortMode` 为空时归一为默认态：默认项高亮、按钮不高亮；按钮文字显示当前模式名：默认/标题/歌手/时长/随机）；队列/歌单/播客三个页签各有自己的搜索框（`#queue-search` / `#pl-search` / `#podcast-search`），播客搜索由 `podcastSearchQuery` / `setPodcastSearch()` / `syncPodcastSearchInputs()` 驱动、`06-lyrics/02-playlist-detail.js` 的 `renderMyPodcastCollections()` 按标题/副标题过滤并在无匹配时显示 `pl_search_no_podcast_html`；`08-local-library-browser.js` 把「导出 M3U」注入 `#queue-toolbar .queue-actions`；`queue-extras.css` 提供动作按钮 `.queue-action-btn`、排序按钮/菜单与信息条样式。顶部三个图标按钮（`#playlist-pin-btn`、`#eq-control`、`#music-widget-entry`）统一用播放栏 `.ctrl-btn` 外观并做视觉大小对齐（18/20/22）；EQ/历史浮层在按钮位于面板内时贴着面板右侧打开。面板头部与各工具条不再各套玻璃卡片，只有 `#playlist-panel` 一层毛玻璃。
- 均衡器：`00-state/00-core-stores.js` 的 EQ 常量/读写（`mineradio-eq-settings-v1`、`EQ_FREQUENCIES`、`EQ_GAIN_RANGE_DB`）+ `08-audio-graph-controls.js` 的 10 段 Biquad 链与响度归一化 AGC + `05-playback/21-eq-controls.js` UI + `equalizer.css`；主循环 `11-main-loop.js` 驱动 AGC tick。
- 睡眠定时：`features/playback/sleep-timer.js` + `sleep-timer.css`（`mineradio-sleep-timer-v1`，到点暂停播放、不退出程序；状态可被用户存档保存/恢复）。
- 桌面悬浮窗：`src-tauri/src/p3/music_widget.rs`（`Mineradio 桌面悬浮窗` 窗口，`public/music-widget.html`；命令 `toggle_music_widget` / `update_music_widget` / `music_widget_*`；主窗经 `features/playback/music-widget-sync.js` 以 300ms 签名推送状态；入口按钮 `#music-widget-entry` 的 title / 翻译 `music_widget_entry_title` 只写「桌面悬浮窗」，不再附带时钟/封面/歌词/进度说明）+ `music-widget-entry.css`。
- 壁纸轮换/燃烧过渡：`js/features/wallpaper/rotation.js` 的 `wallpaperEngineRotation*`（集合 `mineradio-we-rotation-set-v1`、配置 `-config-v1`，仅定时轮换，切歌不再触发；原 `07-fx/03-wallpaper-engine-library.js` 已拆为 `js/features/wallpaper/*.js`，见下文）；`07-fx/04b-wpe-burn.js` + `public/wpe-burn.html` + `src-tauri/src/p3/wpe_burn.rs`（独立覆盖层窗口，`wpe-burn-prepare/reveal/close` 写 `app.log`；主窗不在前台时 `wpe-burn-skip` 退回普通切换）。
- 媒体键/任务栏缩略图按钮：`src-tauri/src/p3/media_keys.rs`（ITaskbarList3 `ThumbBarAdd/UpdateButtons` + `WM_COMMAND` 子类化，点击发既有 `mineradio-global-hotkey` 事件；系统媒体键默认走 SMTC 不抢占 `RegisterHotKey`）；`06-hotkeys.js` 的「系统媒体键」开关（`mineradio-media-keys-enabled-v1`，默认开）与 `19-media-session.js` 的 `setMediaSessionEnabled`。
- 本地歌单/本地库/M3U：`06-lyrics/08-local-library-browser.js` + `local-playlists.css`（`local-library-browser` 覆盖层：全部/专辑/艺人/文件夹/本地歌单、搜索、导入歌曲/文件夹、导入 M3U/M3U8/PLS、新建歌单）；Rust `crates/mineradio-core/src/local_playlists.rs`、`src-tauri/src/p3/local_playlists.rs`、`src-tauri/src/p3/files.rs`（本地曲库索引/监听）；桥 `src-tauri/src/bridge/commands_p3_playlists.js`（`import_local_playlist_files`、`export_local_queue_as_m3u`）；入口在 `#upload-panel`（`#import-local-playlist-btn`、`#open-local-library-browser-btn`）与队列工具条「导出 M3U」。
- 用户存档扩展：`07-fx/00-preset-archive-data.js` 的 `captureMineradioExtraSettings` / `applyMineradioExtraSettings`（eq / 壁纸轮换 / 睡眠定时）。
- 全局热键动作：`07-fx/06-hotkeys.js` 新增 `toggleLike`（Ctrl+Alt+H）、`toggleQueue`（Ctrl+Alt+Q）、`volumeUp/Down`（±5%）。
- 命令与权限：新增命令均已登记 `main.rs`（`generate_handler`）、`build.rs`、窗口对应的 `capabilities/*.json`（覆盖层命令只进覆盖层那份，主窗命令进 `main.json`）；生成的 `src-tauri/permissions/autogenerated/*.toml` 随仓库提交（music_widget_* / wpe_burn_* / p3_media_keys_* / import_local_playlist_files / export_local_queue_as_m3u）。`src-tauri/src/nav_guard.rs` 的测试会核对 capability 的 `remote.urls` 能匹配真实 IPC `Origin`（`http://127.0.0.1:<port>/`，不能带路径）、覆盖层权限不许多给。
- i18n：新模块统一 `xxxText(key, fallback)`，`public/locales/*.json` 7 语言已补齐（当前各 3014 键）；新增模块的测试用兜底 key 可用本地临时 i18n 审计脚本检查（脚本不随仓库分发）。
- 窗口创建约束：凡在 command 内用 `WebviewWindowBuilder::build()` 建窗（桌面歌词、悬浮窗、燃烧覆盖层）必须 async + `run_on_main_thread` + oneshot 派发（见 `p3/window.rs`、`p3/music_widget.rs`、`p3/wpe_burn.rs` 的 `*_on_main` / build helper）；同步命令直接建窗会卡死主线程消息泵（窗口停在 about:blank、后续命令全部超时）。
- 清理逻辑：`crates/mineradio-core` 导出 `local_playlists` 模块；`00-state/10-frame-scheduler.js` 在 `4.0.2` 后无改动。

## 性能与省电（空闲降载 / 遮挡深睡 / 状态轮询）

2026-12-21 的 P0 省电改造；原始方案与实测数据未随仓库分发，以下为当前生效的约定与结论。三层互相独立、可单独关闭：

- **主窗状态轮询（P0-0）**：`src-tauri/src/bridge/commands.js` 在 `api.minimize()` 后补一次状态刷新并加 260ms 复读；`onStateChange` 注册时启动 1s 间隔的 `window_get_state` 轮询（`statePollTimer`，只读、无 IPC 事件），并监听 `window.blur` 与 `document.visibilitychange` 触发刷新。Tauri/WebView2 在最小化、外部遮挡、失焦等场景不保证发 `Resized`/`Focus` 事件，轮询是主窗能及时进入深睡/释放视觉资源的兜底；最小化深睡由此从「不触发」变为 ≤1.2s 生效。
- **空闲降载（P0-1）**：`public/js/modules/01-scene/00-renderer-quality.js` 增加 `RENDER_IDLE_ECO_AFTER_MS = 15000`、`RENDER_IDLE_ECO_FPS = 30` 与 `renderLastInputAt`；`installRenderIdleEcoInputHooks()` 在 window/document 上以 capture+passive 监听 `pointermove/pointerdown/pointerup/pointercancel/wheel/keydown/keyup/touchstart/touchmove/touchend/focus/input/click`，记一次 `noteRenderInputActivity(text)`（更新 `renderLastInputAt` 并 `markRenderInteraction`）。`resolveRenderIdleEcoFps(now)`：深睡、`liveBackgroundKeep`、交互中（`isRenderInteractionActive`）、播放中（`playing && audio && !audio.paused`）、或距上次输入 `< 15s` 时返回 0（保持 60fps）；否则返回 30。`11-main-loop.js` 的 `getAdaptiveRenderFps(now)` 在 `RENDER_VISIBLE_VSYNC` 分支先问 `resolveRenderIdleEcoFps(now)`，得 30 时返回 30——`shouldSkipAdaptiveRenderFrame` 因而走固定 30fps 节拍（实测首页空闲 60fps 的 93.8% CPU → 30fps 的 54.7%；干净环境 101% → 47.2%）。用现有 `liveBackgroundKeep` 关闭（不新增 DIY 开关、不新增 fx 存档键）。
- **遮挡深睡（P0-2）**：`src-tauri/src/p3/occlusion.rs` 后台采样线程（`spawn_occlusion_sampler`，约 1s 周期、启动宽限 ~4s、`MINERADIO_OCCLUSION_SAMPLER=0` 可关；主窗不合法/不可见/最小化时跳过）用 5×5 网格 + 四角对主窗可见区域 `WindowFromPoint` 采样：命中本进程主窗算可见，命中其他进程算遮挡，命中 `Mineradio Wallpaper*`/`Mineradio 桌面歌词`/`Mineradio 桌面悬浮窗`/`Mineradio 燃烧` 等自有顶层窗按可见处理；`GetForegroundWindow()==main` 时快路径 `visible:1 valid:1`。遮挡比例 `1 - visible/valid` 连续 2 次 ≥ `OCCLUSION_HIDE_THRESHOLD (0.20)` 才判定 `isOccluded = true`（部分遮挡保持 60fps）；状态变化时写 `app.log` 的 `occlusion` 事件（`occluded` / `visible` / `valid` / `visibleRatio` / `reason`）并缓存。`window_get_state` 返回 `isOccluded`；JS `08-desktop-render-power.js` 的 `desktopRuntimeState.occluded` 接入 `isDeepBackgroundMode()`（与最小化同一套 `render-deep-sleep`：1fps 定时器 + `applyRendererPowerMode` 4×4 画布 + 缓存裁剪）；`updateDesktopRuntimeState` 在 `wasDeep && !isDeepBackgroundMode()` 时先 `recoverVisualsAfterBackground` 再 `wakeMainLoopFromBackground()`。实测全屏/大窗全遮挡时 WebView2 仍跑 60fps（CPU 81%，85.4% 初测），故必须由 JS 主动深睡：遮挡下树 CPU 6.5%、最小化 17.9–19.4%；恢复时 `focus`/状态变化自动 wake。
- **已知边界**：`WindowFromPoint` 受 topmost 限制——全屏独占/topmost 窗口覆盖主窗时会被命中为遮挡（正确）；普通全屏窗口盖住主窗也算遮挡（正确）；用户侧 WPE 场景源窗口（`wallpaper64.exe` 的 `Mineradio Wallpaper *`）已按自有可见处理，但 WPE 捕获模式的合成层同样属本应用；整桌模式（窗口贴在桌面层）下前台窗口覆盖桌面时同样会判遮挡进入深睡，退出覆盖自动恢复。遮挡采样只读、不改用户桌面或窗口；孤立测试请用隔离实例与本地调试脚本，避免干扰正在运行的用户实例。

## 构建与校验

```bat
npm ci --ignore-scripts          :: 只装 @tauri-apps/cli
npm run dev                      :: tauri dev
npm run build                    :: 产出 NSIS 安装包
npm run notice:check             :: NOTICE-RUST.txt 与 Cargo 元数据一致
npm run js:test                  :: 前端小守卫用例
npm run frontend:guard           :: 前端静态守卫（模块清单/顶层全局重名/内联事件/7 语言包）
npm run frontend:test            :: 上面的夹具回归
npm run frontend:metrics         :: 前端规模与耦合指标（只输出，不阻断）
npm run contract:manifest        :: Tauri 命令三方清单一致（generate_handler/build.rs/capabilities）
npm run panic:budget             :: 生产代码 unwrap/expect/unsafe 基线只降不升
```

前端守卫（`scripts/frontend-guard.mjs`，扫描器在 `scripts/lib/frontend-spec.mjs`）拦七类静默失效：
`public/js/modules/**` 与 `public/*.js` 预设是否与 `index-loader.js` 的 `modulePaths`/`lazyModulePaths`
一一对应（漏登记/重复/不存在）；跨文件的顶层 `function`/`class`/`var`/`let`/`const` 重名；
`public/index.html` 的 `on*` 内联处理器调用的函数是否有任何模块声明或挂到全局；
7 份 `public/locales/*.json` 的 key 集合、空值、占位符是否一致且新增 key 为 snake_case；
ESM 叶子模块（`public/js/{core,store,ui,features}/**`）必须合规——至少有 `export`、不得往
`window` 发布新全局（写 classic 已声明的共享状态除外；状态收口后的共享状态应改走 store）、顶层不用
`var`、`import` 必须是带 `.js` 且真实存在的相对路径、`core` 不得依赖 `features`/`store`/`ui`、
`features` 之间不得互相 `import`；`public/js/store/**` 不得直接使用 `document` / `window` /
`localStorage`（store 只放纯数据 + 订阅）；`public/js/core/**` 除 `core/storage.js` 外不得直接使用
`localStorage` / `sessionStorage`（存储读写只此一处，隐私模式/配额满的兜底由它统一处理）。
`modulePaths` 仍是纯 classic script 清单（ESM 模块不在清单里，它们由 `main.js` 静态 import）；
`classic.esm_files = 0` 表示 classic 侧没有混入 ESM，`esm.leaf_files` / `esm.leaf_lines` 跟踪迁移进度。

命令清单契约（`scripts/check-command-manifest.mjs`）锁 `main.rs` 的 `generate_handler!`、
`build.rs` 的 `AppManifest::commands` 与四份 capability 的 `allow-*` 并集三方一致（kebab/snake
归一化后 160 个命令），并断言 WPE 22 个高风险命令齐全；任何一处漏登记都会在 CI 红，
而不是运行期 `not allowed`。

panic 预算（`scripts/lint-panic-budget.mjs` + `scripts/ci/panic-baseline.json`）按文件统计
生产代码（测试区豁免）的 `.unwrap(`/`.expect(`/`unsafe`，基线只许降不许升；基线由
`node scripts/lint-panic-budget.mjs --update` 重新生成，只应在**下降**后使用。

前端启动：`index.html` 末尾只有 `<script type="module" src="js/main.js">`（ESM 双轨，
方案 02 §3.2）——`main.js` 先装 `js/legacy/bridge.js`（把已迁移的 ESM 叶子模块挂回 classic
侧按全局名访问的 `window.*`，并把它们的延迟初始化排进 `__mineradioBootHooks`），再由
`js/legacy/legacy-loader.js` 动态注入 `index-loader.js` 按原顺序装载剩余 classic 模块；
注入行为与旧 `<script src>` 等价。已迁移的 ESM 叶子模块（`js/core/i18n.js`、`js/core/util.js`、
`js/core/storage.js`、`js/features/playback/sleep-timer.js`、`js/features/playback/music-widget-sync.js`、
`js/features/shell/halo-sync.js`、`js/features/account/easter-egg.js`、`js/features/fx/save-read.js`、
`js/features/fx/actions.js`、`js/features/fx/bindings.js`、
`js/features/shell/preferences-persistence.js`、`js/features/shell/preferences-panel.js`、
`js/features/desktop-overlay/{state,icon-shield,dock,pointer-idle,mode-controls,lyrics-sync,wallpaper-sync,fullscreen}.js`
（入口 `index.js`）、`js/ui/focus-trap.js`、
`js/features/account/login-modal/{state,workflow-graph,node-graph,modal,apple-music,spotify,qr,providers,provider-ui,index}.js`、
`js/features/lyrics/{state,row-layers,stage-prewarm,stage-track,stage-renderer,sonnet,index}.js`、
`js/features/playback/provider-fallback.js`
在 `bridge.js` 静态 import，模块顶层只做定义、**不写 window、不碰 DOM**，对 classic 全局的调用一律在调用时经
`window.*` 取；桥接名与原顶层声明逐一对应（`MineradioI18n`、`MineradioSleepTimer` 及
`sleepTimer*` 裸名、`MineradioMusicWidget`、`haloSync`、`handleLoginEasterEggTap` /
`submitLoginEasterEggWish` / `prepareLoginEasterEggGate` / `requestLoginEasterEggReplayReset`、
`readBooleanPreference` / `toggleDiyMode`、`bindFxPanel` / `toggleFx` / `resetFx`、
`getDesktopWindowApi` / `toggleFullscreen` / `initDesktopOverlay`、
`showLoginModal` / `closeLoginModal` / `updateLoginProviderUi` / `selectLoginProviderNode` 等 25 个登录弹窗入口、
`updateStageLyrics3D` / `refreshCurrentLyricStyle` / `clearStageLyrics` / `makeLyricRowLayerGroup` 等 35 个歌词渲染入口、
`showSourceFallbackNotice` / `resolvePreferredSourceSong` / `tryAutoPlaybackFallback` / `handlePlaybackUnavailable` 等 28 个平台回退入口）。
`js/features/wallpaper/*.js`（9 个模块）是**懒加载特性**，不经 `bridge.js` 静态 import，由自己的入口
在首次加载时挂回 window（见下文「壁纸引擎特性拆分」）。偏好域例外：原 `00-state/02-preferences-ui-modes.js`
是 classic 模块，其读偏好代码依赖 00d 的磁盘镜像回填与 00-core 的 `*_STORE_KEY` 常量，因此保留
一个只调 `hydratePreferencesFromStorage()` 的 classic 泵文件 `00-state/02-preferences-hydrate.js`
（位置在 `00-core-stores.js` 之后、`00b-local-readers.js` 之前），把 localStorage 真值灌进
`store/preferences.js`。
`esm.entry_files` / `esm.entry_lines` / `esm.leaf_files` / `esm.leaf_lines` 指标跟踪双轨进度；
`scripts/test-esm-modules.mjs` 直接 import 这些真实模块断言 i18n 行为与桥接契约。

store 收口（方案 02 Phase 2a/2b/2c，期 3a/3b/3c）：`js/store/` 现持有五个域的状态——
`playback.js`（播放/队列/收藏/本地分析，34 键）、`audio.js`（音频图/分析标量/设备，41 键）、
`account.js`（各平台登录态快照/自动刷新定时器/忙碌标志/扫码轮询，36 键）、`fx.js`（视觉配置整对象
`fx` 1 键，内部 210 个字段的默认表 `FX_DEFAULTS` 冻结，另导出 `VISUAL_PRESET_SCHEMA` /
`MAX_VISUAL_PRESET_INDEX`）、`preferences.js`（偏好 9 键：`diyPlayerMode`、`closeBehaviorPreference`、
`startupResumeModePreference`、`startupAutoplayPreference`、`startupFastSkipPreference`、
`userCapsuleAutoHide`、`fxFabAutoHide`、`playlistPanelPinned`、`controlsAutoHide`，另导出
`normalizeCloseBehavior` / `normalizeStartupResumeMode` / `normalizePlaylistPanelTab`），
共暴露 121 个状态键；前三个域初始值与原 `00-core-stores.js` 顶层 `var` 逐项一致（`account` 的
`vipLabel`/`nickname` 兜底文案与 `zh_cn.json` 同键逐字一致），偏好域初始值为未水合的中性默认。
每个 store 提供 `getXxxState()` / `patchXxx(patch)` / `subscribeXxx(fn, signal)`；`fx` 不做逐属性
访问器（方案 02 §6.1 性能注），`bridge-state.js` 只挂整对象 `window.fx` 代理，属性级变更由写入口
调 `emitFxChanged(key)`（`toggleFx` / `toggleWallpaperModeFromUi` / `resetFx`），订阅方用
`subscribeFxChanged(fn, signal)`。classic 模块仍按裸全局名读写这些名字，由 `js/legacy/bridge-state.js`
在 classic 注入前挂成 `window` 访问器（getter 返回 store 内同一引用，setter 走 `patchXxx`），语义与
顶层 `var` 一致。视觉配置的读层（原 `05a-fx-save-read.js` + `04-fx-defaults.js` 的纯函数）在
`js/features/fx/save-read.js`，由 `js/core/util.js`（原 `00a` 的前 10 个纯工具，按名回挂给 classic）
与 `store/fx.js` 提供依赖；`fx` 的装配仍发生在 classic `06-fx-runtime-layout.js` 原 `var fx = ...`
的位置——它调用 `initStoreFx()`，保证 00d 用户配置回填、00b `customLyricFonts` 都已跑过（时机与迁移
前同序）。默认值由 `scripts/fixtures/fx-defaults.snapshot.json` 逐字段锁定。偏好域（原
`00-state/02-preferences-ui-modes.js`）拆为 `features/shell/preferences-persistence.js`（读写
localStorage、`hydratePreferencesFromStorage()`）与 `features/shell/preferences-panel.js`（按钮点亮、
分段控件、全屏工具行、DIY 模式等界面行为）；读写的存储键仍是 classic 侧 00a/00-core 的同名常量。
`js/core/storage.js` 是唯一的 localStorage 读写层（`readRaw/writeRaw/removeRaw/readJson/writeJson/
readBoolean/writeBoolean/readNumber`，隐私模式/配额满一律降级为 fallback），`core/i18n.js` 与
sleep-timer / easter-egg / save-read 均已改走它。常量（`FFT_SIZE`、各类 `*_STORE_KEY`）、由 classic
读取器在加载期算初值的变量（`audioFadePreference`）、热路径上的 TypedArray 缓冲，以及歌词/布局等
尚未收口的域仍在各自 classic 模块（`00-core-stores.js` 等），后续批次再迁。

Fx 绑定层（方案 02 Phase 3 第 1 项，期 4）：原 classic `07-fx/07-bindings-shelf-immersive.js`
拆成 `features/fx/actions.js`（`bindingsShelfImmersiveText`、`toggleFx` / `toggleFxPanel` /
`handleFxFabClick` / `resetFx` / 歌单架三态与配色 / 沉浸式模式 / `setCamMode` 等动作）与
`features/fx/bindings.js`（`bindFxPanel` 的 44 个 DOM 监听 + 圆钮 `bindFxFabClickToggle`）。
`bindFxPanel` 的全部监听统一走一个 `AbortController` 的 `signal`（capture 级为
`{ capture: true, signal }`），重复调用先 abort 上一轮再重挂，并返回 `{ dispose() }`；圆钮绑定
走独立控制器、由 `bindFxPanel` 调用，原先散落的 `_bound` / `document._colorLabOutsideBound`
一次性标记已删除。`fx` 整对象替换（`resetFx`）改走 `store/fx.js` 的 `setFx()`，
`controlsAutoHide` 写走 `patchPreferences()`，其余 classic 全局经 `root.*` 取；
`fxPanelClickClosed` / `fxPanelPeekOpenedAt` 仍是 classic `10-shell/02-peek-panels-upload.js`
按裸名读写的共享簿记，由 `bridge.js` 挂成访问器转发到 `actions.js` 的状态。原文件的 22 个全局
函数名按原名挂回 `window`（含 `index.html` 的 `data-on-*` 与 classic 调用点）；`bindFxPanel` 的
调用时机未变（仍由 `10-shell/05-startup-bindings.js` 顶层调用）。

壁纸引擎特性拆分（方案 02 Phase 3 第 2 项，期 5）：原 classic `07-fx/03-wallpaper-engine-library.js`
（3488 行，144 个顶层函数 + 82 个顶层变量）拆成 `js/features/wallpaper/` 下 9 个 ESM 模块：
`state.js`（58 个可变状态收进导出对象 `W`，24 个 `WALLPAPER_ENGINE_*` 常量原样导出）、
`persist.js`（localStorage 读写与归一化 + `initWallpaperState()` 按拆分前顶层顺序装配 W）、
`pointer-session.js`（指针活动节流上报）、`host-session.js`（desktopWindow 桥、会话启停、宿主 bounds
变化与静音）、`capture.js`（捕获流/帧率约束/玻璃采样/冻结帧）、`visuals.js`（入口 UI、视觉参数、图层
生命周期与回退）、`library.js`（库扫描/渲染/详情/事件/启动恢复）、`rotation.js`（集合轮换与 burn 过渡）、
`index.js`（懒加载入口）。函数名与签名逐字保留；跨模块调用走 ESM import（模块间存在函数级循环依赖，
依赖函数声明提升，顶层只做定义）。`index-loader.js` 的 `lazyModulePaths` 现登记
`js/features/wallpaper/index.js`，`js/legacy/runtime-lazy.js` 改为 `<script type="module">` 注入
（模块脚本的 `load` 在整张依赖图求值完才触发，12 个转发桩与自动恢复探测逻辑不变；首屏仍不请求该
特性任何文件）。入口在加载时把 12 个桩名 + `index.html` `data-on-*` 与其它模块用到的入口（含
`resetWallpaperEngineCaptureRenderFallback`）挂回 `window`，并把 `wallpaperEngineSelection` /
`wallpaperEngineRotationSet` / `wallpaperEngineRotationConfig` / `wallpaperEngineNativeSessionId` /
`wallpaperEngineCaptureMode` / `wallpaperEngineLayerToken`（后两个 2027-01-02 补齐）挂成 6 个访问器转发到 `W`
（加载前这些名字不存在 → classic 的 `typeof x !== 'undefined'` 判据语义不变）；同时挂回
`applyWallpaperEngineBackground` / `stopWallpaperEngineGlassCaptureStream` /
`scheduleWallpaperEngineGlassSamplerCapture`（`features/fx/actions.js` 在 `typeof` 守卫下按裸名调用，
2027-01-02 补，见下文「漏挂全局名一次性补修」）；
5 个宿主协议 `window.__mineradio*` 仍在入口挂出。`features/fx/actions.js` 以前直接写 classic 全局
`wallpaperEngineCaptureRenderFallback` 清回退标记，现改调 `root.resetWallpaperEngineCaptureRenderFallback()`
（`visuals.js` 导出、入口挂回 window）。`frontend-guard` 相应放宽两条：惰性清单允许登记
`js/features/<特性>/index.js`；ESM「不发布全局」规则对已登记懒加载入口及其同目录模块开唯一白名单
（`ESM_LAZY_ENTRY_MOUNTERS`，覆盖 capture 的 `window.__mineradio*` 调试钩子），并校验白名单入口
确实登记在 `lazyModulePaths`。`test-esm-modules.mjs` 增第 7 节断言 `W` 形状、归一化、旧缩放迁移、
`initWallpaperState()` 装配与各模块导出面（2027-01-02 补挂载断言后共 710 断言）。

桌面 / 悬浮窗控制特性拆分（方案 02 Phase 3 第 3 项，期 6）：原 classic `10-shell/04-desktop-overlay-fullscreen.js`
（87 个顶层函数 + 21 个可变顶层 `var`，末尾自带 320ms 心跳与 `initDesktopWindowShell` 自动执行函数）
拆成 `js/features/desktop-overlay/` 下 9 个 ESM 模块：`state.js`（共享状态 `S` 21 键 +
`DESKTOP_ICON_SHIELD_TARGETS` / `DESKTOP_ICON_SHIELD_SELECTOR` 常量、`desktopOverlayFullscreenText`、
`getDesktopWindowApi`）、`icon-shield.js`（桌面图标排除区几何、盾形上报、`MutationObserver` / `ResizeObserver`
与 250ms 心跳）、`dock.js`（控制器把手展开 / 悬停状态机与按钮可用性同步）、`pointer-idle.js`（指针路由与
控制器区域上报）、`mode-controls.js`（控制器面板事件绑定与图标 / 锁定按钮动作）、`lyrics-sync.js`（桌面歌词
payload 组装与推送）、`wallpaper-sync.js`（整桌壁纸运行时桥与 body class / 安全区变量）、`fullscreen.js`
（窗口外壳、圆角裁剪重算、最小化 / 恢复动画、`toggleFullscreen`）、`index.js`（`initDesktopOverlay` 起 320ms
心跳并初始化窗口外壳）。函数名与签名逐字保留，跨模块调用走 ESM import（同文件内引用变成同模块、跨模块走
import，函数声明提升覆盖 dock ↔ pointer-idle 等循环）。生命周期统一改造：`initDesktopWindowShell` /
`initDesktopModeControls` / `initDesktopIconShieldReporter` 各持一个 `AbortController`，全部
`addEventListener` 带 `{ signal }`（capture 级 `{ capture: true, signal }`、`{ passive: true, signal }`、
`{ once: true, signal }`），重复调用先 abort 上一轮再重挂；`api.onStateChange` /
`onDesktopControllerHover` / `onDesktopLyricsLockState` / `onDesktopLyricsEnabledState` 注册返回值若为函数
收进 disposers 在 dispose 时退订；dispose 同时清计时器（`shelfTimer`、`desktopModeControlDockState.*`、
`MinimizeTimer` / `RestoreTimer` / `CornerClipTimer`、挂起的 `desktopPointerRouteReporter.timer`）、
`disconnect()` 两个观察器、复位 `desktopWallpaperStatusUnsubscribe`。`index-loader.js` 删除该 classic 条目
（清单 126→125），`10-shell/05-startup-bindings.js` 顶层调 `initDesktopOverlay()` 保持原位置与时机；
非桌面模式（无 `window.desktopWindow`）时 `initDesktopWindowShell()` 返回 `null`，只留心跳。`bridge.js`
按原名挂回 15 个函数（含 `getDesktopWindowApi` / `currentDesktopSongMeta` / `currentDesktopLyricSnapshot` /
`notifyDesktopLyricsBeatMapReady` / `pushDesktopLyricsState` / `applyDesktopLyricsState` / `pushWallpaperState` /
`applyWallpaperModeState` / `desktopBackdropUsesDesktopWallpaper` / `syncDesktopWallpaperBodyClasses` /
`desktopWallpaperErrorLabel` / `toggleFullscreen` / `scheduleDesktopWindowCornerClipRefresh` /
`syncDesktopOverlayState` / `initDesktopOverlay`），并把 `desktopWallpaperRuntimeState` /
`desktopFullscreenActive` / `desktopWindowState` 挂成访问器转发到 `S`。`test-esm-modules.mjs` 增第 8 节
断言 `S` 形状、文案兜底、监听清单与 signal / dispose 行为、上报器与入口重导出（共 699 断言）；
`frontend-guard` 通过（清单 126 条 / 顶层声明 3913 个 / 内联处理器 0 / 语言包 28445 项）。

登录弹窗特性拆分（方案 02 Phase 3 第 4 项，期 7）：原 classic `08-account/03-login-modal-flows.js`
（2320 行，107 个顶层函数 + 25 个可变顶层 `var` + 2 个加载期 IIFE）拆成 `js/features/account/login-modal/`
下 9 个 ESM 模块 + 新增共享工具 `js/ui/focus-trap.js`：`state.js`（共享状态 `S` 21 键、4 个常量、
`loginText` 文案、`normalizeLoginProviderKey` / `loginProviderSupportsCookieMode` /
`loginProviderOfficialModeText`、手工 Cookie 面板开关、`loginWorkflowProviders()` 懒取平台清单）、
`workflow-graph.js`（本地已连平台表、连线几何与 SVG 渲染调度）、`node-graph.js`（左侧平台节点图：
拖拽排序、外显开关、退出、选择平台 / 登录模式）、`modal.js`（弹窗开合、Cookie 导出提示、焦点陷阱接入）、
`apple-music.js`（Apple Music 接入向导与状态刷新）、`spotify.js`（Spotify 接入向导、回调检测、自检与
限流退避、授权窗口）、`qr.js`（扫码轮询：网易云 / 汽水音乐世代计数 / QQ / 酷狗）、`providers.js`
（各平台网页登录入口与 Cookie 提交）、`provider-ui.js`（右侧抽屉整块渲染）、`index.js`（装配、重导出与
`initLoginModal()`）。函数名与签名逐字保留；跨模块调用走 ESM import（模块间存在函数级循环依赖，依赖
函数声明提升，顶层只做定义）；原 2 个加载期 IIFE（`onSpotifyOAuthUrl` 授权地址桥接、语言切换重绘弹窗）
收进 `initLoginModal()`，由 `bridge.js` 排进 `__mineradioBootHooks`（classic 模块求值完后执行，与迁移前同序）。
写入 store 状态（account 域的 `loginProvider` / `loginStatus` / `qrKey` / `spotifyLoginStatus` /
`activeAccountProvider` / 各忙碌标志与 Cookie 面板开关等 23 键）改走 `store/account.js` 的
`patchAccount()`（ESM 规则不允许往 window 发布新全局，而读仍经 `bridge-state.js` 访问器）；弹窗可访问性
按方案 02 §8.4 补齐：`#login-modal` 加 `role="dialog" aria-modal="true" aria-labelledby="login-modal-title"`、
面板 `tabindex="-1"`；`ui/focus-trap.js` 提供 `trapFocus(container, { onEscape, initialFocus })` —— Tab /
Shift+Tab 在可见可聚焦元素间循环、`focusin` 越界拉回、Esc 交 `onEscape`（不拦输入框内 Esc、输入法组合中
Esc 与带修饰键组合）、`release()` 解绑并归还触发元素；`modal.js` 在 `showLoginModal` 打开时激活、
`resumeLoginModalAfterGate` 复查、`closeLoginModal` 释放（入场动画期间焦点失败时隔两帧重试）。
`index-loader.js` 删除该 classic 条目并留注释；`bridge.js` 挂回被 `index.html` 的 `data-on-*`、classic
模块（05-playback / 06-lyrics / 08-account / 10-shell）、`features/fx/actions.js` 与
`features/account/easter-egg.js` 引用的 25 个入口（`showLoginModal`、`closeLoginModal`、
`resumeLoginModalAfterGate`、`confirmCookieExportPrompt`、`dismissCookieExportPrompt`、
`selectLoginProviderNode`、`selectLoginMode`、`startSelectedLoginConnection`、`updateLoginNodeGraphUi`、
`updateLoginProviderUi`、`scheduleLoginWorkflowEdges`、`refreshAppleMusicLoginStatus`、
`recheckAppleMusicSetup`、`openAppleMusicLogin`、`openProviderWebLogin`、`submitQQCookieLogin`、
`toggleQQCookiePanel`、`openSpotifyWebLogin`、`openSpotifyDeveloperDashboard`、`copySpotifyRedirectUri`、
`copySpotifySetupAuthUrl`、`saveSpotifySetupClientId`、`verifySpotifySetupCallback`、
`runSpotifySetupDiagnostics`、`reopenSpotifySetupAuth`）。`test-esm-modules.mjs` 增第 9 节断言（focus-trap
过滤 / Tab 循环 / Esc 与输入框豁免 / release 归还、state 常量与纯函数、patchAccount 写 store、入口重导出、
`initLoginModal` 幂等、bridge 25 名与 `index.html` aria 文本断言），断言数 710 → 863；`frontend-guard` 通过
（清单 125 条 / 顶层声明 3781 个 / 内联处理器 0 / 语言包 28389 项）。

歌词渲染特性拆分（方案 02 Phase 3 第 5 项，期 8）：原 3 个 classic 歌词文件
（`02-visual/12-lyrics-row-layers.js`、`14-stage-lyrics-rendering.js`、`18-folia-sonnet-lyrics.js`）删除，
改为 `js/features/lyrics/` 下 7 个 ESM 模块：`state.js`（共享状态 `S` 32 键：12 的 7 个 + 14 的 20 个
顶层 `var`，以及 5 个原直接写 `window.__mineradioLyric*Stats` / `__sonnetLastError` 的调试字段）、
`row-layers.js`（原 12 的行层构建 / 纹理质量队列，64 个函数）、`stage-prewarm.js`（原 14 的单行预暖、
全曲预暖、恢复预暖与常驻行管理，106 个函数）、`stage-track.js`（逐字卡拉 OK 进度、文本测量缓存、
显示行 / 翻译行取词、track entries 与舞台 payload 装配、按秒查行，20 个函数）、`stage-renderer.js`
（`showStageLine` / `refreshCurrentLyricStyle` / `clearStageLyrics` / `updateStageLyrics3D` /
`tickLyricsParticles` 等舞台渲染入口，9 个函数）、`sonnet.js`（原 18 的商籁样式：纯函数板式/镜头/焦点
计算 + DOM 渲染循环，47 个函数，AGPL-3.0）、`index.js`（装配并重导出 35 个入口函数 + `lyricState` +
4 个商籁 QA 导出）。跨模块状态读写经 `S.xxx`；原 12/14 互相引用的 12 个函数改 ESM import（存在函数级
循环依赖，依赖声明提升，顶层只做定义）；其余原 classic 全局按调用时经 `window.*` 取。`index-loader.js`
删除 3 条 classic 登记并留注释；`bridge.js` 挂回 35 个被 classic（02-visual/03/07/08/11/13、00-state/08、
05-playback、06-lyrics、07-fx、11-main-loop）按裸名调用的函数，`stageLyricPrewarm` 与 `stageLyricTrackCache`
挂成转发到 `S` 的读写访问器（`07-lyrics-palette-text-utils.js` 读前者、`08-desktop-render-power.js` 读写后者），
5 个调试钩子（`__mineradioLyricQualityStats` / `__mineradioLyricUploadBudgetStats` /
`__mineradioLyricBuildStats` / `__mineradioLyricResidentStats` / `__sonnetLastError`）落为只读 getter，
`__mineradioSonnetTick` / `__mineradioSonnetState` 常驻（`__mineradioSonnetPure` 仅在 `window.__MINERADIO_TEST__`
下挂出）；商籁的 resize 监听、词典就绪回调与 rAF 循环收进 `initSonnetLyrics()`（幂等），由 `bridge.js`
排进 `__mineradioBootHooks`（第 6 个 boot 钩子，等 classic 模块加载完再启动，与迁移前同序）。原 18 的
顶层 `var root` 与 12 内 `beginLyricRowLayerGroupBuild` 的局部 `var root` 改名（`sonnetRoot` / `rowRoot`），
避免被 `scanGlobalExports` 误判为全局发布。`test-esm-modules.mjs` 增第 10 节断言（35 个桥接函数、两个
状态访问器的读写转发与还原、5 个只读调试钩子、`S` 32 键与默认值、`getLyricLineProgress` 普通/逐词两路、
`findStageLyricIndexAtTime` 与 `stageLyricIndexForSeconds` 边界、`stageLyricCanPreserveSameRender`、
`sonnetPure` 确定性与 `compileProgram` 产出、`sonnetState` 初值、原文件删除与接线文本），断言数
863 → 1089；`frontend-guard` 通过（清单 122 条 / 顶层声明 3555 个 / 内联处理器 0 / 语言包 28190 项）。

平台回退特性拆分（方案 02 Phase 3 第 6 项，期 9）：原 classic `05-playback/11-provider-fallback.js`
（1072 行，58 个顶层函数 + 14 个顶层 `var`）整体迁为单文件 ESM `js/features/playback/provider-fallback.js`：
28 个被外部引用的函数在文件末尾 `export`，由 `bridge.js` 按原名挂回（`showSourceFallbackNotice`、
`closeSourceFallbackNotice`（`index.html` `data-on-click`）、`resolvePreferredSourceSong`、
`tryAutoPlaybackFallback`、`handlePlaybackUnavailable`、`preferredSourceLookupOrder`、
`sourceFallbackRecovery*` 等）；3 个与 classic 共享的可变状态（`firstPlayDone`、`activeSourceFallbackRecovery`、
`sourceFallbackBudgetTimeoutResult`）收进导出的 `pfState`，`bridge.js` 给前两个挂读写访问器、给哨兵对象
`sourceFallbackBudgetTimeoutResult` 挂只读 getter（13-playback-start-audio.js 读写 `firstPlayDone` 并读哨兵对象、
14-player-controls.js 读 `activeSourceFallbackRecovery`）；其余顶层 `var` 改顶层 `let`，classic 全局一律在调用时
经 `win.*` 取；3 处播放域 store 键写入（`playToggleBusy = false`、`audioFadeSerial++`、`playing = false`）改走
`store/playback.js` 的 `patchPlayback()`（`audioFadeSerial` 递增用 `getPlaybackState()` 取旧值 + 1）；
`SOURCE_FALLBACK_DIRECT_PROVIDERS` 原在模块求值时调 `providerRegistryKeysWith('directFallback')`，ESM 早于
classic 加载，改为首次使用时经 `sourceFallbackDirectProviders()` 懒算（注册表静态，结果等价）；
`index-loader.js` 删除该 classic 条目留注释（eager 清单 122 → 121）。`scripts/test-js-guards.mjs` 由
「正则切出 `^async function` + `vm` 沙盒」改为直接 `import` 该 ESM 模块、宿主依赖经 `globalThis.window`
打桩，保留 issue #8 的 3 条回归断言（`js:test` 输出 `js-guards: 3 assertions passed`），并给 `js:test`
入口加上 `--disable-warning=MODULE_TYPELESS_PACKAGE_JSON`（package.json / `scripts/gate.js` / CI `JS guards` 步）。
`test-esm-modules.mjs` 增第 11 节断言（28 个桥接函数 + `pfState` 导出数、2 个读写访问器与 1 个只读哨兵
getter 的转发与还原、`artistNameParts` / `isSameTitleArtist` / 恢复选项取值与身份判定、原文件删除与源码
接线文本、js-guards 脚本文本），断言数 1089 → 1208；`frontend-guard` 通过（清单 121 条 / 顶层声明 3483 个 /
内联处理器 0 / 语言包 28119 项）。

漏挂全局名一次性补修（2027-01-02）：用户反馈「壁纸加载不出来」，排查出直接根因是 CSP `img-src`
未放行 WPE 捕获渲染 worker 的随机回环端口（见「运行时形态」）；同时以「git HEAD 顶层全局名基线
vs 现在 `typeof window[name]`」+ 静态自由标识符扫描交叉审计了全部模块，又补回 8 个迁移 ESM 后漏挂
`window` 的名字（它们都在 `typeof` 守卫下静默失效）：`features/account/easter-egg.js` 新增导出并在
`bridge.js` 挂 `submitLoginEasterEggWish`（`index.html` 许愿按钮 `data-on-click`）、
`prepareLoginEasterEggGate`（登录弹窗 gate 准备）、`requestLoginEasterEggReplayReset`（退出登录重玩复位）；
`features/wallpaper/index.js` 挂 `applyWallpaperEngineBackground` / `stopWallpaperEngineGlassCaptureStream` /
`scheduleWallpaperEngineGlassSamplerCapture` 及 `wallpaperEngineCaptureMode` / `wallpaperEngineLayerToken`
访问器（`features/fx/actions.js` 的捕获渲染开关重施壁纸与玻璃采样开合逻辑）。真机验证（诊断实例 + CDP）：
打开壁纸库后 `wallpaperEngineCaptureMode` 可读、点击 enginePlayable 卡片进 `capture-worker` 模式，
`captureStreamUrl` 为随机端口 `http://127.0.0.1:<port>/stream/<token>`，`<img>` 正常解码（1280×800）、
控制台 0 异常、`app.log` 0 条 `csp-violation`。审计确认非缺陷项：`LYRIC_MASK_LINE_HEIGHT_BASE` 是 classic 顶层
`const`（本就不挂 `window`）、`packagedDefaultLyricLayoutRaw` 只在 ESM `features/fx/save-read.js` 内部调用、
`window.desktopOverlay` 只在桌面歌词窗口由 `commands_p3_window.js` 注入且调用处都有守卫。

CI 见 `.github/workflows/tauri.yml`（`Tauri Windows`）：版本一致性 → JS 守卫 → 前端守卫 + 夹具 + 指标 → 命令清单契约 → panic 预算 → `cargo fmt --check` →
`clippy --workspace --all-targets -D warnings` → 测试（core/http/log/server，再跑 desktop 的同一份
`cargo test`）→ 编译 exe → 冒烟（起 exe、经 WebView2 调试端口反查服务端口、GET `/api/app/version`）
→ NOTICE 校验 → 打 NSIS 包 → 上传构建产物 `mineradio-setup`（`actions/upload-artifact`，
安装器在产物里的 `bundle/nsis/*.exe`）。Actions 引用统一锁 commit SHA；`Tauri Windows` 失败时会把
失败用例日志贴成 commit comment，便于直接从提交页看。
