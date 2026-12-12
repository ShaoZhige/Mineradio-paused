# 剩余工程计划（P3–P6）：现状证据与落实方案

> 2026-12-11 修订（纯文档刀，未提交）。
> **2026-12-11 晚更新**：P3 已全量完成（130/130，见 `docs/STATUS.md` §0.38），本文 §1 保留为实施记录。
> 2026-12-11 第二轮用户拍板：整桌模式/图标层 **v1 必带**；安装器 **全部 7 种语言**；
> 桌面模式观感必须与 v3.3.0 **一模一样**（观感 = OS 窗口合成/层级/缩略图/动画帧序，不是前端 CSS）；
> 自定义音源宿主 = **方案 A（隐藏 WebView2 页宿主）**（2026-12-11 用户拍板，见 §6）。
> P0–P2 已完成：125/125 条 `/api` 落在真 handler（STATUS §3.1），1000 tests / 0 failed。
> 本文件是 P3–P6 的**可执行方案**：每阶段写清「现状证据 → 要造的新机制 → 先例链接 →
> 刀序 → 验收 → 止损」。`docs/REWRITE-PLAN.md` §7 仍是阶段表的权威定义，这里是它的落实版；
> 两者冲突时以本文件为准（§7 只保留一行摘要 + 指向本文）。
>
> **工作规则（2026-12-11 用户确认）**：重写任何一块前，**先在网络上检索前辈项目/实现/官方文档**，
> 把参考链接记进本文 §5；没有先例可查的，先写探针验证再动主体。不要闭门造车。

## 0. 一页总览

| 阶段 | 目标 | 现状（2026-12-11 实测） | 预估刀数 | 最大风险 |
|---|---|---|---|---|
| P3 桥 parity | 130 项 `desktopWindow` 可用 + 同步 XHR + 文件拖入 | **130/130 已接（2026-12-11）**，剩真机冒烟（托盘/热键/桌面歌词窗/拖入路径/自定义音源） | 已完成 | 真机行为与 Electron 观感 |
| P4 原生 parity | Windows 行为与 Electron 一致 | **四批已落（2026-12-12，STATUS §0.41/§0.42/§0.43/§0.44）**：`crates/mineradio-native`（DWM 圆角/边框/thumbnail、Halo HID、整桌模式原语）+ 整桌模式 runtime（`p3/desktop.rs`，Overlay/Coexist、图标色键透明、指针/guard 轮询）+ `mineradio-wallpaper://` 协议（预览图真机可加载）+ WPE DWM 缩略图合成层（动态壁纸真机可见）；剩指针转发/图标共存层级/圆角/Win11 与整桌模式逐帧对比 | 7–9 | 整桌模式 + 图标层（约 3.6k JS + C#，**v1 必带**） |
| P5 发布链 | 能装能升 | 未开始；`bundle.active=false` | 3–4 | NSIS 自定义页（7 语言 + 固定盘逻辑） |
| P6 切换 | main 切 Tauri | 未开始 | 2–3 | 双壳并行回归 |

P5 的「升」有明确边界（2026-12-11 决定，见 §3）：**只提示更新、打开发布页，不做热更新/自动下载**，
与 Electron v3.3.0 现行策略完全一致，不引入 `tauri-plugin-updater`。

---

## 1. P3 桥 parity

> **状态（2026-12-11）**：P3-1..P3-8 全部落地（8 个 p3 模块 + 8 个 JS 补丁 + `build.rs` 命令清单）；
> 详细偏差与真机冒烟清单见 `docs/STATUS.md` §0.38。

### 1.1 现状证据（2026-12-11 实测）

- 契约：`docs/API-CONTRACT.json` = **125 路由 / 116 顶层键 / 130 摊平项 / 10 事件**；
  `npm run contract:check` 与 `shim:check` 守着。
- `src-tauri/src/bridge/shim.js`（188 行，`scripts/gen-shim.js` 生成物）：未实现的项返回
  `{ ok: false, reason: 'NOT_IMPLEMENTED', api: '<name>' }`，并把调用记进 `__mineradioBridge.calls`
  （`desktop:probe` 靠它断言）。
- `src-tauri/src/bridge/commands.js`（210 行，手写补丁，由 `bridge/mod.rs` 的 `COMMANDS_JS`
  拼在 shim 后注入）：已接真通道 **16 项** —— 窗口控制 3（minimize / toggleFullscreen / close）、
  窗口状态 2（getState / onStateChange）、登录彩蛋 3、平台登录入口 6（网易云/QQ/酷狗/汽水/Spotify 授权、
  Spotify 验证）、其余仍是占位。
- 前端使用面（对 `public/js` 的 130 项引用扫描）：**112 项被引用**，其中 **94 项已用但未实现**；
  **18 项前端完全未引用** —— `halo.*` 15 项、`getCloseBehavior`、`reorderBuiltInPlaylistTrack`、
  `toggleMaximize`（最后一项疑似扫描误报，前端也可能写 `api.toggleMaximize`，动手前先用
  `desktop:probe` 核对）。
- 分组与实现要点：

| 组 | 项数 | 例子 | 实现手段（含先例，见 §5） |
|---|---:|---|---|
| 桌面模式 / 图标层 | 8 | enterDesktopMode / showDesktopIconLayer / desktopIconShape… | 窗口层 + 图标层（C# 逻辑重写）；P4-6 依赖 |
| WPE | 19 | list/launch/stop/pause/next/setWallpaper/properties… | 壁纸宿主（P4-5），命令层先接假/真宿主 |
| 缓存 / 内存 | 11 | cache settings、system-memory、app-memory | 纯 Rust（fs + `EmptyWorkingSet`） |
| 自定义音源 | 8 | manager/store/runtime IPC | 服务端已接 `/api/custom-source/resolve` 转发；宿主方案见 §6 |
| 内置歌单 / 本地曲库 / 导入导出 | 8 / 4 / 2 | built-in-playlist、local-library、playlist export/import | 纯 Rust（`lofty` 读音频元数据） |
| 桌面歌词 | 4 | desktopLyrics 显示/拖动/字号 | 多窗口（照抄 `login_window.rs` 的建窗方式） |
| 窗口 / 托盘 / 热键 / 单实例 | 8 | tray、globalShortcut、setIgnoreCursorEvents、单实例 | Tauri API + 官方插件 |
| 注销 / locale / 日志 / 更新 / 游戏模式 | 4 / 4 / 4 / 3 / 3 | logout、setLocale、exportLog、openDownloads、gameMode | 混合：文件/注册表/`tauri-plugin-opener` |
| fx 自动保存 | 2 | readCurrentFxAutosaveSync / saveCurrentFxAutosaveSync | 同步 XHR（§1.2.1） |
| 杂项 | 6 | 窗口行为、重启等 | 逐项接 |

### 1.2 三个必须造的新机制

#### 1.2.1 同步 XHR（`/internal/fx-autosave/*`）

- 需求：`preload.js:165-166` 的两个 `sendSync` 通道，shim 需要**同步**返回字符串（用于 fx 自动保存
  的「读回上次状态」）。异步 API 做不了「同步」语义。
- 方案：页面本身由 axum 静态托管在 `127.0.0.1:<port>`，同源同步 XHR 可用 —— 在服务端加两条
  `POST /internal/fx-autosave/{read,write}`（复用现有 `/internal` token 守卫），shim 用
  `XMLHttpRequest` + `open(..., false)` 调它。风险在 `beforeunload`/`visibilitychange` 的写回，
  Chromium 可能丢弃同步请求 —— 先写探针验证，失败则退化为内存态（REWRITE-PLAN §5.2.4 备选）。
- 先例检索关键词：「tauri sync xhr webview」「local http server sync xhr」。

#### 1.2.2 文件拖入真实路径

- 需求：前端拖入文件夹/音频要拿到**真实路径**；WebView2 没有 Electron 的 `webUtils.getPathForFile`。
- 方案：`dragDropEnabled: true` + `getCurrentWebview().onDragDropEvent()` 把路径队列推给页面
  （自定义事件），页面 HTML5 `drop` 只做视觉反馈。先例：agentmux 的 Tauri 拖放迁移复盘（§5）。
- 验收：拖入 1 个文件夹 + 3 个音频 → 页面收到 4 条绝对路径，无 BOM/编码问题。

#### 1.2.3 自定义音源宿主（架构已定：**方案 A**，2026-12-11 用户拍板）

服务端那一半已接（`custom_source.rs` + `/api/custom-source/resolve` 转发、`set_custom_source_resolver`
注入点）。Electron 原实现 = **沙箱渲染进程跑脚本 + 主进程白名单 IPC**：`desktop/custom-source/` 共
**1,572 行**（manager 334 / runtime 590 / runtime-preload 147 / store 265 / protocol 135 / music-info 75）；
白名单能力 6 条：bootstrap（同步）、http（可取消）、crypto（**同步**：md5/aesEncrypt/rsaEncrypt/randomBytes）、
buffer（**同步**：from/bufToString）、zlib（inflate/deflate）、inited/updateAlert/response 事件。
**关键约束：LX 脚本对 crypto/buffer 的调用是同步的**（`lx.utils.crypto.aesEncrypt(...)` 直接返回 Buffer），
异步 IPC 做不了原语义。

| 方案 | 做法 | 优点 | 代价 / 风险 | 预估 |
|---|---|---|---|---|
| **A. WebView2 隐藏页宿主（建议）** | 隐藏 `WebviewWindow` 承载 runtime 页 + 注入等价的 `lx` 全局；能力由 Rust 实现（http→reqwest、crypto→`md-5`/`aes`/`rsa`/`rand`、buffer→Rust 字节操作、zlib→`flate2`）；同步 crypto/buffer 用**同源同步 XHR**（与 §1.2.1 同一机制）打本机 `/internal/lx/*` | 与 Electron 架构 1:1（本来就是「沙箱渲染 + 白名单 IPC」）；不额外带第二个 JS 引擎/Node 二进制（安装包不涨 ~50MB，无新公证/杀软风险）；沿用 WebView2 进程隔离；`runtime-preload.js` 147 行基本可照搬（`ipcRenderer`→Tauri invoke / sync XHR） | 需自建隐藏窗口生命周期（照抄 `login_window.rs`）；同步 crypto/buffer 依赖 sync XHR（阻塞隐藏页，行为与 Electron `sendSync` 一致）；Rust 侧补 crypto/buffer 能力约 300 行 | 2–3 刀 |
| B. 子进程 Node 宿主 | 随包分发 `node.exe`，复用 manager/store/protocol/music-info；把 runtime.js 的「BrowserWindow 沙箱」改成 `node:vm` 上下文；server↔子进程用 stdio/HTTP 桥 | 复用 JS 最多（crypto/zlib 直接用 Node 原生）；LX 兼容性最好 | 安装包 +50–70MB；多一个未签名 exe（SmartScreen/杀软信誉风险）；`vm` 沙箱比渲染进程隔离弱；进程生命周期/孤儿/日志要自管；两套 JS 引擎内存开销 | 1–2 刀 |
| C. 砍掉自定义音源 | 前端入口标灰；服务端转发保留但无宿主 | 零成本、零风险、0 依赖 | v3.3.0 功能回退；已接的转发层闲置；用户已导入脚本失效 | 0.1 刀 |

**已定方案 A**（2026-12-11 用户拍板）：与 Electron 架构同构、包体最小、安全面最好。P3-3 先做 **4h 探针**：隐藏页启动 →
sync XHR 拿 crypto/buffer → http 代理跑通一个真实 LX 脚本，再正式实现。若 sync XHR 在 WebView2 被限
（见 §5 的 GeoLibre 记录），**退回 B 并先报告用户**（包体与安全评估要重开一页）。

### 1.3 刀序（建议）

1. **P3-1 纯逻辑批**：缓存/内存/locale/日志/更新提示开关（无窗口、无文件对话框）。1 刀。
   → **部分完成（2026-12-11 凌晨）**：`setLocale` / `installerLanguage` / `openUpdatePage` / `restartApp` /
   `readLyricCache` / `writeLyricCache` / `getCloseBehavior` / `setCloseBehavior` 已接（见 STATUS §0.37）；
   `getAppMemoryMetrics` 等内存项要 windows crate，归入 P4 前置。
2. **P3-2 文件批**：本地曲库（`lofty`）、导入/导出、内置歌单、播放列表导出。1–2 刀。
   → **内置歌单已接（9 项，2026-12-11 凌晨，STATUS §0.37）**；本地曲库（`lofty`）与导入/导出（tauri-plugin-dialog）
   待做，需新增依赖（本机 cargo 缓存没有这些 crate）。
3. **P3-3 自定义音源宿主**（§1.2.3 探针 → 实现）。1–2 刀。
4. **P3-4 桌面歌词窗**（多窗口 + 拖动 + 字号跟随）。1 刀。
5. **P3-5 fx 同步 XHR**（§1.2.1）。1 刀。
6. **P3-6 窗口/托盘/热键/单实例/点击穿透/游戏模式/注销**。2 刀。
7. **P3-7 桌面模式 + 图标层**（依赖 P4-6，先做可降级版：钉住窗口 + 不碰图标）。1–2 刀。
8. **P3-8 WPE 命令层**（依赖 P4-5；宿主未就绪时如实回 `{ok:false}`，不伪造）。1 刀。

**2026-12-11 晚补记**：P3-1/P3-2/P3-4/P3-6/P3-7 已由 §0.38 全量桥接落地（130/130）；
P3-5 fx 同步 XHR 已落地；Apple Music companion 的 `/request` 由 §0.40 接入（播放/账号/登录窗口），不再是 503。
P3-3 自定义音源按方案 A 接入（宿主未就绪时如实拒绝），剩余是真机冒烟与 WPE 协议注册。

每刀验收：对应 shim 项从 `NOT_IMPLEMENTED` → 真通道；`shim:check` / `contract:check` 不漂移；
`desktop:probe` 增加一条断言；前端控制台零「非桌面环境」报错；涉及服务端的新端点配 1 条契约测试。

### 1.4 止损

- 同步 XHR 被 Chromium 丢弃 → 退内存态，记为已知回归（不阻塞 P3）。自定义音源若同时需要
  sync crypto/buffer（§1.2.3 A），则 P3-3 改走 B（子进程 Node）。
- 桌面模式/图标层 **v1 必带（2026-12-11 用户拍板），不存在「标灰」**；探针只用于拆刀与排期，
  不用于砍功能（见 §2.6 / §2.8）。

---

## 2. P4 原生层

> **2026-12-12 更新**：前两批已落（STATUS §0.41/§0.42）—— `crates/mineradio-native` 提供 DWM 圆角/边框/live thumbnail、
> Halo PixelBar HID、整桌模式原语（SHELLDLL_DefView / 图标显隐 / WorkerW 挂载 / 跨进程图标位置 / 虚拟屏铺满），
> `wallpaper_mode_set` 的 `backdrop:"desktop"` 已能真进整桌模式。**未做**：WPE 合成层（desktopCapturer 替代）、
> 自绘图标层（图标位置驱动的透明层与盾形遮罩）、整桌模式逐帧回放对比。

现状：`src-tauri/src/commands.rs` 259 行、7 个 `#[tauri::command]`（3 彩蛋 + 4 窗口）；
workspace `Cargo.toml` **没有 windows crate 直接依赖**（`Cargo.lock` 里只有 tauri/reqwest 传递进来的
windows-sys）；DWM / HID / 图标层 / 整桌 / WPE 全部未搬。Electron 侧对应代码量（主进程 JS）：
`wallpaper-engine-runtime.js` 6,499、`full-desktop-mode-runtime.js` 2,338、`desktop-native-icon-layer-runtime.js`
1,306 + 内嵌 C#、`desktop-icon-shape-runtime.js` 965、`halo-lyric-sync.js` 816、`windows-game-mode.js` 289。

### 2.1 圆角 / 全屏 /最大化
- 新建 `mineradio-native` crate（`#[cfg(windows)]` + `windows` crate），第一步只含
  `DwmSetWindowAttribute(DWMWA_WINDOW_CORNER_PREFERENCE)`、全屏窗口样式修补。
- 先例：nuphus PR #47（windows-sys 0.59 用法，§5）。验收：Win10/Win11 截图对比；
  现有 `desktop:probe` 的全屏三类状态与圆角断言不变。

### 2.2 DWM live thumbnail（桌面模式缩略图/壁纸预览）
- `DwmRegisterThumbnail` / `DwmUpdateThumbnailProperties` / `DwmUnregisterThumbnail`。
- 先例：winpane（Rust + Tauri 托盘 PiP，§5）。验收：缩略图跟随源窗尺寸/可见性，关窗即注销。

### 2.3 HID（Halo PixelBar）
- `hidapi` crate（open/enumerate/read/write）+ 协议实现：包格式 `2F BB EC <cmd> <len-hi> <len-lo>
  <payload> <checksum> 00…`；屏色 0xEF；氛围灯 0x6B 连发 3 次、间隔 30ms（§5 先例）。
- 接 P3 的 `halo.*` 15 项（前端只 2 处引用，可最后做）。
- 验收：HID 字节序列单测（录制的协议轨迹）+ 真机手测；无设备时 `{ok:false}` 如实降级。

### 2.4 游戏模式
- `windows-game-mode.js`（289 行）的注册表 GameDVR 读写 + powershell 等价物 → `winreg` crate。
- 验收：开启/关闭后注册表键值对比，与 Electron 版逐字节一致。

### 2.5 WPE（壁纸引擎）——风险最高，先探针
- 拆三段：① `.pkg`/`.tex` 解析与库管理（先例 `wqLouis/pkg_parser`）；② 壁纸窗口宿主：
  无边框置底窗口 + WGC 采样（`windows-capture` crate）替代 Electron 内嵌 C# 的
  `DwmRegisterThumbnail`/`desktopCapturer` 方案；③ 玻璃/录制（WGC 硬件编码）。
- 探针顺序：pkg 解析 1 天 → 单个 WPE 项目上屏 2 天 → 采样与暂停/恢复 2 天。
- 止损：单项目上屏不稳 → WPE 标灰（与 P4-6 一起拍板）。

### 2.6 整桌模式 + 图标层（**v1 必带**，2026-12-11 用户拍板）
- 对应 `full-desktop-mode-runtime.js`(2,338) + `desktop-native-icon-layer-runtime.js`(1,306 + C#)
  + `desktop-icon-shape-runtime.js`(965)。C# 核心逻辑（`SendMessageTimeout` + `LVM_GETITEMPOSITION`
  + 跨进程 `ReadProcessMemory`/`WriteProcessMemory`）用 windows crate 重写，先例见 §5。
- **观感定义（用户口径）**：观感不是前端 CSS，而是 **OS 层窗口合成结果** —— 壁纸窗口层级/置底、
  DWM 缩略图的位置与刷新、图标层的透明与点击穿透、进入/退出动画的帧序。验收必须与 Electron
  v3.3.0 **一模一样**：同一桌面、同分辨率/缩放比下，两壳各录 10s 同操作视频逐帧对比 + 关键帧截图 diff；
  允许差异只能是「实现确实无法复现」且须用户逐条签字，不能以「前端视觉差不多」过关。
- 工作量：约 3.6k JS + C# 关键段 → Rust（windows crate），估 **3–4 周**；2 天探针（钉住桌面窗口 +
  读到图标位置）只用于**排期与拆刀**，不作为砍功能依据。

### 2.7 其它
- Spotify 客户端窗口/UIA/PowerShell 探测（`spotify-client-probe.js` 584 行）：**已完成宿主层**
  （`crates/mineradio-native/src/spotify_probe.rs`，STATUS §0.46：SMTC 会话读取、媒体键、进程检测，7 单测）；
  未搬 debug-port 启动与窗口抑制（服务端 CDP 覆盖前者、后者 Electron 也未接线）。
- Apple Music companion（C# 外部进程）与 Cuefield/AM 的 Node 子进程：**保留外部进程**，不在 P4 重写。
- AM `/request` 已接（STATUS §0.40，2026-12-12）：播放/账号/登录窗口走 companion 行协议，不再是 503；
  真机已验到登录成功 + 搜索 + playbackStatus。

### 2.8 止损（2026-12-11 用户拍板后修订）

- **整桌模式 + 图标层 v1 必带**，不再有「标灰、v1 不带」选项；原 REWRITE-PLAN §7 P4 止损条款据此作废。
- 风险控制改为**排期前置**：P4-6 探针（2 天）→ 最小可用（钉住 + 缩略图 + 图标读写）→ 逐项补齐；
  每 3 天一次真桌面回放对比，出现 2 天以上无进展立即上报，而不是自行降级。
- **观感必须一模一样**（§2.6 定义），不允许「伪一致」；确实无法复现的点必须单独列出、用户逐条签字。
- WPE（§2.5）与 Halo HID（§2.3）仍按后置项处理，其标灰不涉及整桌模式。

---

## 3. P5 发布链（2026-12-11 决定：只提示更新，不热更新）

### 3.1 决定与依据

- **决定**：与 Electron v3.3.0 现行策略完全一致 —— 客户端只**提示**新版本并**打开发布页/下载页**，
  **暂时不提供热更新、不自动下载、不自动安装**。**不引入 `tauri-plugin-updater`，不生成新签名密钥。**
  （若将来要恢复热更新，见 §3.5 的评估清单，不影响本届 DoD。）
- 依据：`docs/HANDOFF.md:66`「更新：electron-builder + GitHub Releases + 网盘；客户端内只打开下载页，
  不自动更新」；`desktop/main.js` 无 `electron-updater`/`autoUpdater` 引用；`docs/update/latest.yml`
  是 notify 清单（明确禁写 `files/path/url/sha512`）；服务端 `/api/update/{download,patch}{,/status}`
  恒 410 `UPDATE_EXTERNAL_ONLY`。
- 好处：少一套签名/密钥/多镜像故障面；安全边界与现版一致。

### 3.2 需要做的

1. `src-tauri/tauri.conf.json`：`bundle.active=true`、`productName: Mineradio`、按发布号填 `version`、
   `bundle.windows.nsis`（`installerMode`/`languages`/`displayLanguageSelector`）与图标。
2. NSIS 自定义页：Electron 的 `build/installer.nsh`（1,222 行）有 7 语言自写页、目录页固定盘逻辑、
   旧卸载器清理。Tauri NSIS 两条路：`bundle.windows.nsis.installerHooks`（preinstall/postinstall 等）
   或 `template` 整体替换（官方文档，§5）。**移植目标：全部 7 种语言
   （`zh_cn` / `zh_tw` / `zh_hk` / `en_us` / `es_es` / `ja_jp` / `ru_ru`，与 `installer.nsh` 现有页
   一一对应，2026-12-11 用户拍板「全部」）+ 目录页逻辑；优先 hooks，不够就整体换模板。**
3. 打包：`cargo tauri build --bundles nsis` → `Mineradio-<ver>-Setup.exe`；`artifactName`、
   `win.executableName` 对齐 Electron 产物命名。
4. CI：新增 windows-latest Rust job（build + `cargo tauri build` + 冒烟），Electron 专属 workflow 标 archived；
   `NOTICE.md` 生成/更新。
5. 更新提示：`docs/update/latest.yml` 仍由发布脚本生成（notify-only），Tauri 版不解析/不下载。

### 3.3 刀序与验收

- P5-1 **完成（2026-12-12）** `tauri bundle` 配置 + 本地出 Setup.exe（默认 NSIS 页，15.69 MiB，含 public/qishui-auth-v6/apple-music/icons resources）→ 安装到 `%LOCALAPPDATA%\Mineradio` → `desktop:probe` 17/17（含「复制安装目录 + 藏起仓库 public」的自包含验证）。遗留：产物命名对齐（`Mineradio-<ver>-Setup.exe`）留 P5-2。
- P5-2 **完成（2026-12-12）** NSIS 自定义模板（`src-tauri/windows/installer.nsi`，2194 行，`bundle.windows.nsis.template`）：7 语言自绘欢迎页（zh_cn/zh_tw/zh_hk/en_us/es_es/ja_jp/ru_ru ↔ LCID 2052/1028/3076/1033/3082/1041/1049，zh_hk 复用 TradChinese 文案）、目录页固定盘优先 + 非法路径校验（C 盘/非空/末级规则，静默 exit 2）、旧卸载器隔离、`.installer-language` 两处落盘；安装验收 harness 60/60、安装版冒烟 probe `{"ok":true,...}`、产物 `Mineradio-3.3.0-Setup.exe`（15.68 MiB）。遗留：zh_hk MUI 文案复用、母语校对、干净 Windows 虚拟机未验。
- P5-3 **完成（2026-12-12）** `.github/workflows/tauri.yml`（windows-latest：release 构建 → 冒烟 → NOTICE 校验 → NSIS 包 + rename + artifact）；`scripts/ci/tauri-smoke.mjs` 从 WebView2 调试端口反查服务端口并断言 `/api/app/version`（顺带修掉安装版 version 回退 2.2.0 的 bug）；`scripts/gen-notice-rust.mjs` 生成 `NOTICE-RUST.txt`（526 crates），`NOTICE.md`/`docs/THIRD_PARTY_PORTS.md` 补 Rust/Tauri 小节。限制：Actions 未真跑（本机无 GitHub 网络）、干净 VM 未验。
- P5-4 **离线完成（2026-12-12）** 用 `MINERADIO_UPDATE_MANIFEST` 注入 9.9.9 清单 → `/api/update/latest` `updateAvailable=true` → 前端提示出现 → 点按钮打开 GitHub Releases（stub `openUpdatePage`）；`latest.yml`（GitHub raw 回退路径）仅 fixture 解析验证，不做 live 拉取（维持 notify-only）。

### 3.4 止损

**不允许降语言数**（用户拍板全部 7 种）。若 hooks 做不出目录页固定盘逻辑 / 旧卸载器清理 →
**整体替换 NSIS template**（官方支持）；只有「某一种语言在 Tauri 模板里确实无法实现」才降级，
且必须先列出具体语言与原因、经用户确认。更新策略本身已固定为 notify-only，无签名/镜像风险。

### 3.5 将来若要恢复热更新（暂不实施，仅登记评估清单）

- 需要：`tauri-plugin-updater` + Ed25519 新密钥（与旧 electron-builder 签名不通用）+ `latest.json`
  + `.nsis.zip`/`.sig` + `plugins.updater.endpoints` 多镜像；发布脚本 `archive-release`/`verify-package`
  要改写。官方文档：https://v2.tauri.app/plugin/updater/
- 前置调研：密钥托管/轮换、镜像可用性、失败回滚（不改变用户已装版本）、自动检查频率与隐私。
- 触发条件：产品明确要求客户端内直接升级，且愿意承担签名/密钥/镜像三条运维线 —— 届时应单独立刀，
  不在 P5 里预埋。

---

## 4. P6 切换

> 2026-12-12 分支调整后：`main` 已更名 `Electron`（归档，tag `v3.3.0-electron-final`）、
> `tauri-rewrite` 已更名 `Tauri` 并设为 GitHub 默认分支。因此本节第 2 条不再需要合并动作。
> 状态（2026-12-12 22:20）：第 1/2/3 条已完成，第 4 条剩观感逐帧对比与真机验收项（见 §4.1）。

1. ✅ 双壳并行 QA：新增 `qa/shell.js` + `qa:lyrics:tauri` / `qa:desktop:tauri`，
   Electron 与 Tauri 各跑一遍全部 PASS：`qa:lyrics`（Electron/Tauri）、`qa:desktop`（Electron/Tauri）
   都通过（desktop 两次都 `phase:"interactive"` 且恢复 `phase:"disabled"`；歌词两次 6 词/seam/ghost 全绿）。
   Tauri 侧 QA 隔离靠 `MINERADIO_STARTUP_QA_USER_DATA/_HIDDEN/_EXIT_MS`（`src-tauri/src/main.rs`）。
2. ✅ 归档与口径：`Electron` 分支 + tag `v3.3.0-electron-final` 已就位（`7c493f0`，与 `v3.3.0` 同提交）；
   README/STATUS 口径已更新（STATUS §0.53/§0.54）；`docs/REWRITE-PLAN.md` 顶部已标完成。
3. ✅ 回滚预案：tag + release artifact；`docs/RELEASE-CHECKLIST.md` 的「发布前删脚手架」流程沿用。
4. ⏳ 验收：`docs/REWRITE-PLAN.md` §11 DoD 已勾 7 条（安装器 7 语言、125 路由、壁纸引擎、更新提示、
   NOTICE、Electron 归档 tag、public/ 签字例外）；剩余为观感逐帧对比、Win11、Spotify 真机、歌词/曲库真机验收。

### 4.1 与 DoD §11 的差异

- 第 10 条「自动更新能从这里一版升到下一版（含镜像回退）」→ 改为
  **「更新提示可用：`/api/update/latest` + 打开发布页；不要求自动更新/自动下载」**。
- 其余 12 条不变。已同步改 `docs/REWRITE-PLAN.md` §11 与 §7 P5 行。

---

## 5. 先例索引（持续补充；开工前先查这里，再补链接）

| 主题 | 先例 / 文档 | 链接 | 用在哪 |
|---|---|---|---|
| 壁纸 `.pkg`/`.tex` 解析 | `wqLouis/pkg_parser`（纯 Rust） | https://github.com/wqLouis/pkg_parser | P4-2.5① |
| WGC 抓屏/录屏 | `windows-capture` crate（WGC+DXGI，2.0 硬件编码） | https://crates.io/crates/windows-capture/2.0.1 | P4-2.5②③ |
| DWM live thumbnail | `peteretelej/winpane`（Rust Tauri PiP） | https://deepwiki.com/peteretelej/winpane/3.3-picture-in-picture-(pip) | P4-2.2 |
| 同上（实现导读） | winpane tray & PiP | https://deepwiki.com/peteretelej/winpane/6.3-rust:-tray-and-picture-in-picture | P4-2.2 |
| 透明窗点击穿透 | Tauri `setIgnoreCursorEvents`（权限 `core:window:allow-set-ignore-cursor-events`） | https://v2.tauri.org.cn/reference/javascript/api/namespacewebviewwindow/ | P3-1.2、P4 |
| 穿透实例（BongoCat） | 切换 passThrough 的写法 | https://raw.githubusercontent.com/ayangweb/BongoCat/v0.9.0/src/pages/main/index.vue | P3-1.2 |
| 圆角（windows-sys 0.59） | nuphus PR #47 `DwmSetWindowAttribute` | https://github.com/mrpulor-gh/nuphus/pull/47 | P4-2.1 |
| DWM 常量表 | egui-pop-win32 dwm 模块 | https://docs.rs/egui-pop-win32/0.2.0/egui_pop_win32/dwm/index.html | P4-2.1 |
| 文件拖入路径 | agentmux Tauri 拖放迁移复盘 | https://github.com/agentmuxai/agentmux/blob/c80210017b5dc02eacd651219386a2c83e7b07c6/docs/retro/dnd-rearchitecture.md | P3-1.2.2 |
| NSIS 自定义安装器 | Tauri v2 Windows installer 文档 | https://v2.tauri.app/distribute/windows-installer/ | P5-3.2 |
| 同上（中文镜像） | Tauri v2 中文文档 | https://v2.tauri.org.cn/distribute/windows-installer/ | P5-3.2 |
| 桌面图标位置读写 | `00mjk/DesktopIconsSaveRestoreTool`（C#: LVM 消息 + 跨进程内存） | https://raw.githubusercontent.com/00mjk/DesktopIconsSaveRestoreTool/master/Desktop.cs | P4-2.6 |
| 图标位置 SO 讨论 | SendMessageTimeout/ListView 跨进程 | https://stackoverflow.com/posts/77978506/timeline | P4-2.6 |
| Halo PixelBar HID 协议 | `SilverlingFox/dsh-pixelbar`（包格式/命令字） | https://github.com/SilverlingFox/dsh-pixelbar | P4-2.3 |
| Halo HID（Python 实现） | `nxz1026/HaloLyricSync` | https://github.com/nxz1026/HaloLyricSync/tree/master | P4-2.3 |
| 进程工作集裁剪 | `Kiowx/MemCleaner`（`EmptyWorkingSet` Rust） | https://github.com/Kiowx/MemCleaner/commit/279de40a6863ef09afa74ef8c822ba0f957df277 | P3-1.1 |
| HID 底层库 | `hidapi` crate | https://crates.io/crates/hidapi | P4-2.3 |
| 音频元数据 | `lofty` crate | https://crates.io/crates/lofty/0.23.2 | P3-1.2 |
| 托盘 | Tauri v2 system tray（`TrayIconBuilder`） | https://v2.tauri.app/learn/system-tray/ | P3-1.6 |
| 全局热键 | `tauri-plugin-global-shortcut` | https://tauri.app/start/migrate/from-tauri-1/ | P3-1.6 |
| 单实例 + deep link | `tauri-plugin-single-instance` | https://v2.tauri.app/release/single-instance/ | P3-1.6 |
| 同步 XHR | 同源 `127.0.0.1:<port>` 的同步 XHR 不受 WebView2 回环限制（页面与端点同源）；风险在 `beforeunload` 时机，先写探针 | （待补具体先例；检索关键词「tauri sync xhr」「webview2 loopback cors」） | P3-1.2.1 |
| WebView2 回环访问限制 | GeoLibre PR #2133：WebView2 对 sidecar 回环端点的 CORS/Local Network Access 限制（同类问题记录） | https://github.com/opengeos/GeoLibre/pull/2133 | P3-1.2.1（若改自定义协议/iframe 方案需复核） |
| 自定义音源宿主：iframe 注入 | Tauri `WebviewWindowBuilder::initialization_script` 注入所有 frame（含跨源 iframe） | https://raw.githubusercontent.com/silo-code/silo/8fcfa53944f54d49d554dbd95eb7b5582bd766ac/docs/proposals/0011-iframe-navigation-events.md | P3-1.2.3 方案① |
| 自定义协议替代本地 HTTP | wry custom protocols（`app://` 自定义协议，绕 CORS、免本地服务器） | https://deepwiki.com/tauri-apps/wry/4.1-custom-protocols | P3-1.2.1 备选 |
| 隔离型注入（isolation pattern） | Tauri v2 隔离模式：注入脚本与页面脚本分离 | https://v2.tauri.app/concept/inter-process-communication/isolation/ | P3-1.2.3 用户脚本隔离 |

## 6. 用户拍板结果（2026-12-11）

1. **整桌模式 + 图标层：v1 必带** → 已落到 §2.6 / §2.8（取消「标灰」止损，改为排期前置 + 逐帧验收）。
2. **自定义音源宿主：已定方案 A**（隐藏 WebView2 页 + 同源 sync XHR 提供 crypto/buffer；2026-12-11
   用户拍板，详见 §1.2.3）→ 按 A 排 P3-3；若 4h 探针证明 sync XHR 被 WebView2 限制，退 B 前先报告。
3. **安装器语言：全部 7 种**（`zh_cn`/`zh_tw`/`zh_hk`/`en_us`/`es_es`/`ja_jp`/`ru_ru`）→ §3.2 / §3.4。
4. **观感：必须一模一样**；「观感」= **OS 层窗口合成**（层级/圆角/缩略图刷新/动画帧序），**不是前端 CSS**；
   验收方式见 §2.6（同操作录屏逐帧对比，例外须用户逐条签字）。

---

## 7. 闸门（每刀必须全绿，与 STATUS §1 同口径）

```bash
cargo fmt --all --check
cargo clippy -p mineradio-core -p mineradio-server -p mineradio-desktop --all-targets -- -D warnings
cargo nextest run --workspace --no-fail-fast
npm run contract:check   # 125 路由 / 130 桥项 / 10 事件不漂移
npm run shim:check
npm run hash:check       # public/ 逐字节不动
npm run desktop:probe    # 桥接实测（有真窗口时）
```

不 commit、不 push；临时脚本放 `ztest/`。
