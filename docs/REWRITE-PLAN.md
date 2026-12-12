# Mineradio 重写方案 v2（2026-11-24）— Tauri 2 + Rust

> 本文**取代** `docs/TAURI-REWRITE-PLAN.md`（v1，同日）。v1 保留为第一版决策记录，不再维护。
> 与 v1 的差别：
> 1. 所有数字**重新复核**（v1 的数字基本准确，两处需更正，见 §2.5）；
> 2. 把 **rust-anything 定为 P2 的排序器与验证器**（§6，含具体命令与试点方案）；
> 3. 补上 v1 没回答的问题：文件拖入路径、WebView2 运行时分发、CI 14 条流水线映射、许可扫描、本地端口硬化、napi 桥在 Electron 里的 ABI 验证；
> 4. 每个阶段加了**止损条件**（什么情况停下来重估，而不是硬推）。

> **2026-12-12 状态**：重写已完成。`tauri-rewrite` 已更名 `Tauri` 并成为 GitHub 默认主分支；`main` 已更名 `Electron`，
> 冻结归档于 tag `v3.3.0-electron-final`（与 `v3.3.0` 同提交）。本文件中「`main` 冻结 / P6 才切」等历史表述按此口径理解；
> 剩余验收项见 §11 DoD 与 `docs/REMAINING-PLAN.md` §4（主要是观感逐帧对比与双壳 QA）。

---

## 0. 一页看懂

| 项 | 内容 |
|---|---|
| **目标** | `public/` 107,547 行**逐字节保留**；Electron 主进程、Node 服务、脚本、测试驱动、原生 Windows 助手全部换成 Rust + Tauri 2 |
| **不动的** | `public/`（155 文件）、`cuefield/`（JS 外部进程）、Apple Music C# companion（外部进程） |
| **换掉的** | `desktop/` 30,670 行、`server/` 22,350 行、`scripts/` 17,423 行、`tests/` 36,906 行 |
| **路线** | 单仓库开 `tauri-rewrite` 分支，`main` 冻结在 v3.3.0；双壳并行，P6 才切 |
| **关键工具** | 查顺序用 `rust-anything analyze`；证明行为一致用 `record → diff → gate`；过渡期真机比对用 `shadow` |
| **最大风险** | 凭据不可迁移（R1）、WebView2 ≠ Chromium（R2）、测试网几乎全废（R3）、原生能力重写（R4）、桌面模式/壁纸宿主（R5） |
| **第一刀** | P1 的 400 行壳：axum 托管 `public/` + 空 `/api` + Tauri 窗口 + shim → **首页能渲染**。渲染不出来，后面全部无意义 |
| **第二刀（工具选型）** | 拿 `server/` 一个纯函数模块跑通 `analyze → record → bridge → diff → gate`，并确认 `.node` 能在 Electron 里 require。一天内能判死 |

---

## 1. 决策记录

| # | 决策 | 选择 | 理由 | 改判代价 |
|---|---|---|---|---|
| **D1** | 新代码放哪 | 同仓库开 `tauri-rewrite` 分支，`main` 冻结 v3.3.0 | 保留历史与 release 链路；两套 shell 长期并行对照；不新建仓库避免资产二次拷贝 | 低（只影响分支策略） |
| **D2** | "其余全部 Rust"的边界 | v1 允许 **Apple Music C# companion** 与 **`cuefield/`** 作独立外部进程 | 一个是 WebView2 宿主（4,000+ 行 C#），一个是独立 JS 子项目（19 文件 6,683 行）；硬塞进 Rust 会拖垮主线 | 中（会多 6,683 行 + C# 宿主工作） |
| **D3** | 已加密凭据怎么办 | **强制重新登录，不迁移** | 现 `.credential-key` 是 Electron `safeStorage`（Windows 上按应用身份绑定的 DPAPI），Tauri 新身份解不开；强行迁移＝把主密钥导出来 | 高（用户需重登 6 平台，但设置/歌单不受影响） |
| **D4** | 目标平台 | **v1 仅 Windows x64** | 壁纸/DWM/HID/桌面模式全是 Windows 专属；跨平台要先砍功能，是另一个项目 | 高（几乎等于重做一遍） |
| **D5** | rust-anything 的定位 | **只做"排序 + 验证"**；交付物是 Rust crate，napi 桥是**脚手架**，P6 删除 | 它的桥让原语言进程继续活着 —— 与 Tauri 目标相反。但它的 `record/diff/gate` 正好补上 R3 的窟窿 | 低（随时可退出，产物是普通 crate） |
| **D6** | 切换策略 | 双壳并行 QA，P6 才把 `main` 切到 Tauri；Electron 代码归档不删 | 出问题能立刻回滚到 v3.3.0 | 低 |

> D1~D4 任一条改判，§4 的 crate 划分与 §7 的阶段都要重排。D5 改判只影响 §6。

---

## 2. 实测基线（2026-11-24 复核，非估计）

### 2.1 仓库状态

| 项 | 值 |
|---|---|
| HEAD | `7c493f0` `chore: 发布 v3.3.0（Electron 架构终版结档）` |
| tag | `v3.3.0`（annotated） |
| 工作区 | 干净（`git status` 无输出） |
| `package.json` version | `3.3.0` |
| 生产依赖 | 6 个：`gsap` `mpg123-decoder` `music-metadata` `NeteaseCloudMusicApi` `node-hid` `qrcode` |
| 开发依赖 | 4 个 |

### 2.2 保留区：`public/`

| 类型 | 行数 | 文件数 |
|---|---:|---:|
| JS | 83,097 | 133 |
| CSS | 20,591 | 19 |
| HTML | 3,859 | 3 |
| **合计（代码）** | **107,547** | **155** |
| **含 vendor/assets/locales 的全量** | — | **169**（18.94 MB，`docs/PUBLIC-HASHES.txt` 的基线） |

静态资源：`vendor/` 13 MB（three.js r128、gsap、music-tempo、结巴词典）、`assets/` 1 MB、`locales/` 1.3 MB（7 语言）。
`index.html` 只引用相对路径的 `vendor/*` 与 `js/*`，**没有任何 `node_modules` 引用** → 任何 HTTP 服务器都能托管。

### 2.3 替换区

| 目录 | 行数 | 文件数 | 构成 |
|---|---:|---:|---|
| `desktop/` | 30,670 | 60 | 49 `.js` + 11 `.cjs`；三大文件：`wallpaper-engine-runtime.js`（322 KB）、`main.js`（285 KB）、`full-desktop-mode-runtime.js`（106 KB） |
| `server/` | 22,350 | 24 | 全部 `.js`；`server.js` 单文件用 `http.createServer` 手写 125 条路由 |
| `scripts/` | 17,423 | 30 | 24 `.js` + 6 `.cjs`（另含 4 `.ps1`） |
| `tests/` | 36,906 | 204 | 全部 `.js`，绝大多数断言 `.js` 源码字符串 |
| `cuefield/` | 6,683 | 19 | D2：v1 保留为外部进程 |

### 2.4 工具链与环境

| 项 | 状态 |
|---|---|
| Node / npm | v22.22.2 / 10.9.7 |
| Rust | ✅ **已装**：1.100.0 stable-x86_64-pc-windows-msvc + clippy/rustfmt/llvm-tools；MSVC 2022 在 `E:\VS2022BuildTools`；`tauri info` 全绿（2026-11-24） |
| `userdata/` | 697 MB（含 `.credential-key`），目录里有 `built-in-playlists.json`、`current-fx-autosave.json`、`local-music-library.json`、`custom-sources/`、`logs/`、`cache/`、`exports/`、`startup-state.json`、`login-easter-egg.json` |
| 磁盘 | E: 64 GB，剩 **17 GB**（MSVC 占 3.4 GB）；⚠️ **C: 只剩 3.7 GB**（VS 安装器 + Win SDK + 1.3 GB 包缓存都在 C:）。`cargo build` 的 `target/` 会很大，务必确认 `CARGO_TARGET_DIR` 在 E:（默认就在项目内，没问题）；C 盘紧张时先清 `C:\ProgramData\Microsoft\VisualStudio\Packages` |
| CI | `.github/workflows/` 共 **14** 条 |

### 2.5 数字复核结论（v1 需要更正的两处）

| 项 | v1 写的 | 实测 | 处理 |
|---|---|---|---|
| `build/installer.nsh` | 985 行 | **1,222 行**，含**自定义语言选择页**（7 语言：`zh_cn` `zh_tw` `zh_hk` `en_us` `es_es` `ja_jp` `ru_ru`），写 `.installer-language` 标记文件供 `getInstallerLanguage` 读取 | §9.1 按 1,222 行重估，且明确"自定义页"必须换模板，不是加钩子 |
| `scripts/` | 30 文件 / 17,423 行 | 30 文件确认（24 `.js` + 6 `.cjs`），行数吻合 | 无 |

其余（107,547 / 155、125 路由、116 方法、60 文件、14 workflow）**全部复核通过**。

---

## 3. 契约盘点（这才是重写的真实工作量）

### 3.1 服务端 125 条 `/api/*`（按一级域）

| 域 | 条数 | 备注 |
|---|---:|---|
| `spotify` | 28 | 走 `server/spotify-cdp{,-bridge}.js`，**CDP 控制 Spotify 桌面客户端**，需 WebSocket |
| `qishui` | 20 | 汽水音乐；登录需要 `BrowserWindow` + `qrcode`（当前顶层 `require('electron')`） |
| `kugou` | 12 | 含签名/加密 |
| `qq` | 11 | 含 VIP 权益判断 |
| `podcast` | 7 | |
| `apple-music` | 6 | 转发给 C# companion |
| `update` | 5 | 多镜像 + 版本比对 |
| `song` | 5 | |
| `login` | 5 | 网易云扫码 |
| `playlist` | 4 | |
| `album` | 3 | |
| `weather` / `listen` / `cuefield` / `beatmap` | 各 2 | |
| `app` / `audio` / `cover` / `lyric` / `search` / `user` / `platform` / `logout` / `discover` / `custom-source` / `artist` | 各 1 | |
| **合计** | **125** | 唯一字面量数，已核实 |

前端 `public/js/` 里的 `/api/*` 字面量 106 条（v1 统计，P0 用脚本复核）。

### 3.2 桥 `window.desktopWindow.*` 116 个（按域）

| 域 | 方法 | 说明 |
|---|---|---|
| 窗口控制 | `minimize` `restore` `toggleMaximize` `toggleFullscreen` `exitFullscreenWindowed` `getState` `setWindowCornerRadius` `close` `get/setCloseBehavior` | 圆角走 `send`（单向） |
| 系统/内存 | `getGpuDiagnostics` `getMemorySnapshot` `getAppMemoryMetrics` `configureMemoryReduct` `trimAppMemory` `purgeSystemMemory` | |
| 缓存 | `getCacheSettings` `chooseCacheDirectory` `setCacheSettings` `readLyricCache` `writeLyricCache` | |
| 壁纸引擎 | `listWallpaperEngineProjects` `getWallpaperEngineProjectDetails` `openWallpaperEngineProjectDetails` `chooseWallpaperEngineDirectory` `chooseWallpaperEngineProjectFile` `removeWallpaperEngineDirectory` `getWallpaperEngineRuntimeStatus` `warmupWallpaperEngineRuntime` `startWallpaperEngineScene` `stopWallpaperEngineScene` `reportWallpaperEngineCaptureResult` `prepareWallpaperEngineGlassCapture` `activateWallpaperEngineDwmSurface` `hideWallpaperEngineDwmSurface` `updateWallpaperEngineGlassSurface` `updateWallpaperEngineVisualSettings` `reportWallpaperEnginePointerActivity` | 最重的一块，17 个 |
| 游戏模式 | `getWindowsGameModeStatus` `enableWindowsGameMode` `disableWindowsGameMode` | |
| 本地曲库 / 内置歌单 | `listLocalMusicLibrary` `readLocalMusicLyric` `importLocalMusicFiles` `listBuiltInPlaylists` `readBuiltInPlaylist` `createBuiltInPlaylist` `renameBuiltInPlaylist` `deleteBuiltInPlaylist` `addBuiltInPlaylistTrack` `addBuiltInPlaylistTracks` `removeBuiltInPlaylistTrack` `reorderBuiltInPlaylistTrack` | |
| 导入导出 | `exportPlaylistFile` `importPlaylistFile` `exportJson*` `importJson*` `exportLoginCookie` | |
| 登录 | `openNeteaseMusicLogin` `clearNeteaseMusicLogin` `openQQMusicLogin` `clearQQMusicLogin` `openKugouMusicLogin` `clearKugouMusicLogin` `openSpotifyMusicLogin` `openSpotifyAuthUrl` `verifySpotifyMusicSetup` `clearSpotifyMusicLogin` `clearQishuiMusicLogin` `getLoginEasterEggStatus` `unlockLoginEasterEgg` `resetLoginEasterEgg` | |
| Apple Music | `appleMusicRequest` | 转发 companion |
| 桌面模式 | `setDesktopLyricsEnabled` `updateDesktopLyrics` `setWallpaperMode` `updateWallpaperMode` `getWallpaperModeStatus` `requestGestureCameraPermission` `updateDesktopIcon*` `setDesktopSoftwareLocked` `setDesktopIconsVisible` `requestDesktopKeyboardFocus` `updateDesktopPointerRoute` `setDesktopControllerZone` | |
| 自定义音源 | `listCustomSources` `importCustomSource` `replaceCustomSource` `activateCustomSource` `deactivateCustomSource` `removeCustomSource` `setCustomSourceUpdateAlert` | |
| 其它 | `isDesktop` `systemRelease` `setLocale` `getInstallerLanguage` `logEvent` `copyText` `readText` `configureGlobalHotkeys` `openUpdatePage` `restartApp` `halo` | |
| 事件订阅 `onXxx(cb)` | **10** | 实测清单（`docs/API-CONTRACT.json#events`）：`desktop-window-state`、`mineradio-custom-source-status`、`mineradio-desktop-lyrics-enabled-state`、`mineradio-desktop-lyrics-lock-state`、`mineradio-full-desktop-controller-hover`、`mineradio-global-hotkey`、`mineradio-local-library-changed`、`mineradio-wallpaper-engine-host-bounds-changed`、`mineradio-wallpaper-runtime-state`、`spotify-music-oauth-url` |
| **同步方法** | **2** | `readCurrentFxAutosaveSync` / `saveCurrentFxAutosaveSync`（`preload.js:165-166`，`ipcRenderer.sendSync`）。🔴 Tauri 的 `invoke` 只有异步形态 → 这两个必须靠"启动预读进内存 + 写时异步落盘"伪造同步语义，是 P3 的单独一条 |

**`halo` 是命名空间不是方法**：它一层里有 15 个子方法（`halo.getConfig` … `halo.manualHold`），所以
`desktopWindow` 顶层键 **116**、摊平后是 **130** 项（91+2 invoke、18 send、2 sendSync、10 event、2 clipboard、3 本地、2 常量）。shim 必须把 `halo` 原样作为对象挂上去，前端写的是 `desktopWindow.halo.xxx`。

### 3.3 原生能力清单（windows-rs 要重写的）

| 能力 | 现状实现 | 目标 |
|---|---|---|
| 窗口圆角 / 全屏切换 | Electron `BrowserWindow` + 自绘 | `SetWindowRgn` / `DwmSetWindowAttribute` |
| DWM 缩略图底座 | **C# 源码内嵌字符串**，运行时编译 | `DwmRegisterThumbnail` + `SetWindowPos` |
| 壁纸启停 / 拖动跟手 | `wallpaper-engine-capture-worker.js` + `wallpaper-engine-capture-loop.ps1` | 进程宿主 + WGC 抓帧 IPC |
| Halo PixelBar | `node-hid` | `windows` crate HID（`SetupDi*` + `WriteFile`） |
| 游戏模式 | `windows-game-mode.js`（PowerShell/注册表） | 注册表直调 |
| 桌面图标层 | `desktop-native-icon-layer-runtime.js`（56 KB） | Win32 窗口层级 + `WinEventHook` |
| 完整桌面模式 | `full-desktop-mode-runtime.js`（106 KB） | 同上，最大单体风险 |
| 全局中键 / 热键 | `global-middle-click-poller.js` + `globalShortcut` | 低级鼠标钩子 / `RegisterHotKey` |

### 3.4 外部进程 3 个

| 进程 | 形态 | v1 处置 |
|---|---|---|
| Apple Music companion | C#（`build/apple-music-native/`），WebView2 宿主，JSON 行协议 | 保留，Rust 侧按现有握手协议通信 |
| `cuefield/` | 独立 JS 子项目（6,683 行），`/api/cuefield/*` 两条路由 | 保留，Node 子进程 |
| Wallpaper Engine | 用户自己的 `wallpaper64.exe` + WE 工程目录 | 保留，Rust 只做宿主与配置读写 |

### 3.5 契约冻结机制（新增，v1 没有）— ✅ 已落地

两份可复算的"契约基线"，任何阶段红一条就停（第三份 GUARD-LEDGER 只在文档层退役，不参与计算）：

| 产物 | 生成脚本 | 实测内容 | CI 闸门 |
|---|---|---|---|
| **`docs/API-CONTRACT.json`** | `scripts/contract-extract.js` | 125 路由（26 个域）/ 116 桥顶层键 / 130 摊平项 / 10 事件 / 前端 103 条 `/api/` 字面量全部命中（0 悬空）/ `portOrder` 19 项 | `npm run contract:check` |
| **`docs/PUBLIC-HASHES.txt`** | `scripts/public-hashes.js` | 169 个文件 / 18.94 MB 的 sha256（`sha256sum -c` 可直接验） | `npm run hash:check` |
| `docs/GUARD-LEDGER.md` | — | C 类 715 / B 类 3,187 条源码字符串断言，Rust 侧无对应物 | 只读参考，不维护 |

两条设计约束（踩过才知道）：

1. **产物必须确定性**：所有数组排序、不含时间戳，`--check` 才能做「重新生成 == 文件逐字节相同」的比对。
   `portOrder` / `portOrderSource` 属于外部注入字段，重新生成时**原样保留**（`EXTERNAL_FIELDS`），否则每次 `--check` 都会把自己擦掉。
2. **脚本不能放 `ztest/`**：那个目录整体在 `.gitignore` 里，CI 拿不到。落在 `scripts/`，
   两个都带 `--check`（不一致时打印"改动了哪个文件/哪个路由"并退出 1），已接进 `ci.yml` 的 `test-node` 作业。
3. 重写期间给 `public/` 的摩擦是有意的：改了前端就必须 `npm run hash:public` 重新立基线并在提交里写原因。

---

## 4. 目标架构

### 4.1 目录

```
Mineradio-paused-main/
├── Cargo.toml                     # Cargo workspace（v1 没有，见 4.4）
├── Cargo.lock                     # 二进制项目，锁进仓库
├── public/                        # 🔒 逐字节保留 + 哈希守卫
├── src-tauri/                     # 壳：开窗、注入 shim、编排生命周期（✅ P1 已有）
│   ├── Cargo.toml
│   ├── tauri.conf.json            # frontendDist 指向 placeholder/（不嵌入 19 MB 前端）
│   ├── capabilities/default.toml  # deny-by-default，逐项授权（P3 才开始需要）
│   ├── build.rs
│   ├── icons/icon.ico             # 复用 build/icon.ico
│   ├── placeholder/index.html     # 只为满足 frontendDist，窗口不从 asset 协议加载
│   └── src/
│       ├── main.rs                # tauri::Builder + 窗口 + 注入脚本
│       ├── sysinfo.rs             # systemRelease（RtlGetVersion，不能用 GetVersionExW）
│       ├── shell/                 # P3：托盘、热键、单实例、退出编排
│       ├── commands/              # P3：116 个 #[tauri::command]，按域拆文件
│       ├── events/                # P3：onXxx → tauri::Emitter
│       └── bridge/                # shim.js（脚本生成）+ 占位符注入
├── crates/
│   ├── mineradio-server/          # ✅ P1 已有：axum 装配（静态 + /api 桩 + /internal），不依赖 tauri
│   ├── mineradio-core/            # P2：纯逻辑，无 tauri、无网络语义，可单测（rust-anything 主战场）
│   ├── mineradio-providers/       # P2：6 平台适配器：netease/qq/kugou/qishui/spotify/applemusic
│   ├── mineradio-store/           # P2：设置、fx 存档、内置歌单、曲库索引、缓存、凭据
│   ├── mineradio-native/          # P4：windows-rs：窗口/DWM/壁纸/HID/游戏模式/桌面图标
│   └── mineradio-log/             # P2：按 docs/LOGGING.md 的 JSONL 事件与脱敏
├── apple-music-companion/         # D2：C# 外部进程（现有 build/apple-music-native）
├── cuefield/                      # D2：JS 外部进程
└── docs/
    ├── REWRITE-PLAN.md            # 本文
    ├── API-CONTRACT.json          # P0 生成
    └── PUBLIC-HASHES.txt          # P0 生成
```

**相对 4.1 原文的一处调整**：axum 装配没有放在 `src-tauri/src/server/`，而是独立成
`crates/mineradio-server`。理由和 4.2 的约束一致 —— 放进 `src-tauri` 就绑死了 tauri 依赖，
而"静态托管 + `/api`"这件事恰好是唯一能在无 GUI 环境下被 curl 全量验证的部分（P1 的第一道风险）。
现在它既能被 `src-tauri` 调，也能 `cargo run -p mineradio-server` 单跑、`cargo test` 单测。

### 4.2 crate 划分（为什么不是 v1 的单一 `src-tauri/src/*`）

| crate | 依赖 tauri? | 依赖网络? | 谁调它 | 能否被 rust-anything 桥 |
|---|---|---|---|---|
| `mineradio-core` | ❌ | ❌ | 全部 | ✅ 最适合（纯函数、易录制） |
| `mineradio-providers` | ❌ | ✅ | `mineradio-core` / axum | ⚠️ 只在注入 HTTP 客户端后可录 |
| `mineradio-store` | ❌ | ❌ | axum / commands | ✅（文件 IO 用例） |
| `mineradio-native` | ❌ | ❌ | commands | ❌（录不到 Win32 行为） |
| `mineradio-log` | ❌ | ❌ | 全部 | ✅（序列化/脱敏规则） |
| `src-tauri` | ✅ | ✅ | 系统 | ❌（壳，不搬业务） |

**关键约束：业务 crate 一律不依赖 `tauri`。** 这样它们能独立 `cargo test`、能被 napi 桥接进 Electron 做灰度、也能被 axum 直接调 —— 三用途一套代码。

### 4.3 一次 `/api` 请求的生命周期

```
WebView2 (public/js fetch('/api/search'))
  → axum Router (127.0.0.1:<随机端口>)
    → handlers/search.rs        参数校验、错误码映射（保持现有 JSON 形状）
      → mineradio-providers::qq::search()   网络/签名
        → mineradio-core::sign::qq()        纯函数（录制点）
      ← ProviderError → HTTP status + {ok:false,error}
  ← 响应原样返回，字段名/嵌套层级与 v3.3.0 一致
```

前端一个字都不用改，因为它只认"相对路径 + JSON 形状"。

### 4.4 与 v1 的架构差异

| 点 | v1 | v2 | 原因 |
|---|---|---|---|
| crate 组织 | 全部塞 `src-tauri/src/*` | 根 workspace + 5 个独立 crate | rust-anything 产出的是独立 crate；workspace 让它成为一等公民，`cargo test -p` 可独立跑 |
| 静态托管 | `self` 自研 axum | 同（保留） | Tauri 官方 `tauri-plugin-localhost` 只能托管静态资源，`on_request` 只能改响应头，给不了 125 条自定义路由 |
| 前端通信 | HTTP 保留 106 处 fetch | 同（保留） | 用 invoke 重写会破坏 `public/` 不变的前提，且 106 处调用要逐个改前端 |
| 凭据 | 只说"强制重登" | 补：Credential Manager 具体条目名 + portable 降级 | §5.3 |
| 文件拖入 | 未提 | 补：`webUtils.getPathForFile` 的替代方案 | §5.2.5，这是真实断点 |
| 阶段闸门 | 4 道 | 5 道（加 `rust-anything gate` + 契约快照） | R3 |

---

## 5. 六个技术专题（每节给结论，不留"待研究"）

### 5.1 静态托管 + `/api` 单源

**结论：自研 axum，绑 `127.0.0.1`，随机端口，同时服务静态与 API。**

- 端口选择：沿用现有逻辑（探测可用端口），窗口 URL 保持
  `http://127.0.0.1:<port>/?startupAttempt=<n>&startupAt=<ts>` —— 前端有基于这两个参数的缓存击穿逻辑，**必须保真**。
- 静态：`GET /*` → `public/`，需实现 `Content-Type`（含 `.mjs` `.woff2` `.json`）、`Content-Length`、`Accept-Ranges: bytes`（音频拖动必需）、`Cache-Control`（`vendor/*` 长缓存 + hash/`?v=` 击穿）。
  - **落地现状（P2）**：`Content-Type` / `Content-Length` / 弱 `ETag` / `Last-Modified` / `Cache-Control: no-cache` 已与 Electron 版逐字节对齐（`npm run parity:static` 11/11）。
  - **`Accept-Ranges` 没有做，是故意的**：原 `server/static-assets.js` 本来就不支持 Range，而音频拖动走的是 `/api/audio` 代理（那一段在 P2 后续搬）。静态资源上加 Range 只会引入一处与旧行为不同的地方。
  - MIME 表是**逐字节照抄**旧表的（14 项，`.js` 用 `application/javascript`）。`public/` 下实际只有 js/css/json/html/txt/gz/gif/bin/LICENCE 九种，其中 `.gz`/`.gif` 在旧实现里同样落到 `text/plain`——parity 保持一致；`preview.gif` 目前没有任何地方引用。
  - 与旧实现的**唯一**差异：含 `..` 的路径一律 404（旧实现 `path.join` 不设防，`GET /../package.json` 能读到仓库根）。
- CSP：由我们自己的响应头控制（不走 Tauri asset 协议），保持与 v3.3.0 一致的白名单，避免 three.js 着色器/`blob:` worker 被拦。
- `/internal/*`：只给 shim 用（两个同步方法），见 5.2.4。
- **硬化（新增，前端无感）**：
  - 只绑 `127.0.0.1`，不绑 `0.0.0.0`；
  - 校验 `Sec-Fetch-Site`：`cross-site` 一律 403（防止网页用 `<img>`/`fetch` 打本地端口）；
  - 校验 `Host` 头必须是 `127.0.0.1:<port>` 或 `localhost:<port>`（防 DNS rebinding）；
  - `/internal/*` 额外要求一次性 token（由 shim 在页面加载时从 URL 参数取，再放 `X-MR-Internal` 头）—— 这些都在 shim 里做，`public/` 不动。

### 5.2 桥 shim（116 方法）

**结论：`initialization_script` 注入一个 `src-tauri/src/bridge/shim.js`，逐方法映射到 `invoke()`。**

必须处理的六件事：

1. **注入时机**：`WebviewWindowBuilder::initialization_script()`，在页面脚本之前执行。**每个 webview 都要注入**：主窗口、桌面歌词窗（透明）、`startup.html` 启动壳。
2. **属性型**：`isDesktop: true` 硬编码；`systemRelease` 在生成 shim 时由 Rust 填入 —— **用 `RtlGetVersion`，不要用 `GetVersionExW`**（无 manifest 时后者谎报 6.2 / build 9200，本机已实测；Win11 判定依赖真实 build ≥ 22000）。
3. **事件型**：`onXxx(cb)` → `listen('mr:xxx', e => cb(e.payload))`，返回 `unlisten` 函数（前端有调用方，**不能返回 undefined**）。
4. **两个同步方法**：`readCurrentFxAutosaveSync` / `saveCurrentFxAutosaveSync` 用**同步 `XMLHttpRequest`** 打到 `/internal/fx-autosave/*`。同源本地 HTTP 下可用，语义等价。**备选**：省略这两个方法 —— 前端有 `typeof !== 'function'` 守卫，会退回内存态，但视觉设置持久化失效。**仅在同步 XHR 被 WebView2 限制时使用**。
5. **文件拖入路径（v1 漏掉的真实断点）**：
   `preload.js:83-99` 的 `importLocalMusicFiles(files)` 用 `webUtils.getPathForFile(file)` 把 `File` 换成磁盘路径，再交给主进程授权导入。**WebView2 里 `File` 没有路径，也没有 `webUtils`。** 处置：
   - shim 注册 Tauri `onDragDropEvent`，把每次 drop 的绝对路径压进队列（按文件名 + 序号匹配）；
   - `importLocalMusicFiles(files)` 被调用时从队列取对应路径，走原授权流程；
   - 队列空（例如 `<input type=file>` 路径）→ 降级调 `tauri-plugin-dialog` 让用户重选目录。
   - 验收：拖一个文件夹进窗口，能导入、能播、重启后还在。
6. **剪贴板**：现有代码已按 W3C 异步形态写（`await clipboard.writeText`），映射到 `tauri-plugin-clipboard-manager` 即可，无需改前端。

### 5.3 凭据（D3 落地）

**结论：新方案 = Windows Credential Manager，条目名 `Mineradio/<provider>`，值为 JSON blob；portable 模式降级为 DPAPI 加密文件。**

| 项 | 方案 |
|---|---|
| 存储 | `CredWriteW` / `CredReadW`（`CRED_TYPE_GENERIC`, `CRED_PERSIST_LOCAL_MACHINE`），用户名 `mineradio` |
| 覆盖 | `netease.cookie` / `qishui` / `kugou` / `qq` / `spotify.token` / `spotify.credentials` / `applemusic.session` |
| portable | 检测到便携目录 → 用 `CryptProtectData`（附加熵 `mineradio-v1`）写 `userdata/.credentials.bin`，等价于旧行为 |
| 旧 key 检测 | 启动时若发现 `userdata/.credential-key` 存在且解不开：**绝不尝试导入**，只写一条 `account` scope 日志 + 前端提示"需要重新登录" |
| 迁移 | 不迁移。用户重登后，`settings.json` / `built-in-playlists.json` / `current-fx-autosave.json` / 曲库索引**原样保留**（这些是明文 JSON，与凭据无关） |
| 🔴 红线 | 开发期用 `node_modules/.bin/electron` 或 `cargo run` 指向**生产 userdata** 会让旧 `prepareMasterKeyAsync` 静默重生成主密钥、把全部 `MR1` 凭据作废。任何调试一律用 `--user-data-dir` 指向临时目录 |

### 5.4 原生层（windows-rs）

按 §3.3 的表逐项重写，每项都有**可观测验收**，不验收"看起来对"：

| 能力 | 关键 API | 验收 |
|---|---|---|
| 圆角/全屏 | `DwmSetWindowAttribute(DWMWA_WINDOW_CORNER_PREFERENCE)`、`SetWindowPos` | Win11 圆角在、Win10 直角不崩；全屏切换无黑边 |
| DWM 缩略图底座 | `DwmRegisterThumbnail` / `DwmUpdateThumbnailProperties` | 壁纸在窗口后面跟随，最小化/托盘/退出即全停，无残留窗 |
| 壁纸拖动跟手 | `WM_WINDOWPOSCHANGED` 钩子 + 缩略图属性更新（差值同步） | 拖 200 px 无撕裂、无滞后帧 |
| HID（Halo） | `SetupDiGetClassDevs` + `CreateFile` + `WriteFile` | 歌词同步到设备，拔插后自动重连 |
| 游戏模式 | 注册表 `HKCU\...\GameDVR` 开关 | 开/关后系统设置页状态一致 |
| 桌面图标层 | 分层窗口 + `SetWindowLongPtr` + `WinEventHook` | 图标可选中、可拖、不遮挡其它窗口 |
| 完整桌面模式 | 同上 + 壁纸作为桌面底图 | 切换进/出无残留、Explorer 不受损 |

### 5.5 外部进程协议

- **Apple Music companion**：保持现有 JSON 行协议（`companionRequests.cjs` 里的 `operation` 集合即契约）。Rust 侧用 `tokio::process::Command` + `BufReader` 逐行读写，超时/重试与 v3.3.0 对齐（现有有 `am-start-retry` 一次重试的语义，别丢）。
- **cuefield**：`/api/cuefield/feedback` 与 `/api/cuefield/transition` 两条路由转发到 Node 子进程，保持 stdio JSON。
- **Wallpaper Engine**：只读写用户 WE 的 `config.json`（`wproperties` 跟随）+ 启停 `wallpaper64.exe`，不修改用户工程。

### 5.6 存储与日志

- `userdata/` **布局一字不改**（同名同结构），这样 D3 只影响凭据，其余用户数据零迁移。
- 日志按 `docs/LOGGING.md`：JSON Lines、`{at,level,scope,event,...}`、512 KB 滚动一份 `.1`、`scope` 固定枚举、**脱敏红线**（cookie/token/密码/完整 URL/歌词原文/绝对路径/昵称头像一律不写）。Rust 侧实现 `mineradio-log` crate，字段校验写成单测。

---

## 6. rust-anything 怎么用（本章是 v2 新增的核心）

### 6.1 它是什么 / 不是什么

- **是**：`record`（跑原代码、生成边界用例、存 `cases.jsonl`）→ 你/agent 写 Rust → `diff`（回放比对）→ `gate`（fmt/clippy/test/unsafe 审计/"没有未移植项"）的**证明链**，外加 `bridge`（napi-rs / wasm-bindgen 等）让原语言继续调 Rust。
- **不是**：代码翻译器；也不是"把 Electron 换成 Tauri"的工具。它的桥让**原语言进程继续存在** —— 这与 Tauri 目标相反。

**所以用法只有一句：把它当尺子，不当锤子。**

### 6.2 三种姿势

| 姿势 | 命令 | 用在哪 | 风险 |
|---|---|---|---|
| **排序**（零风险） | `rust-anything analyze server/`、`rust-anything analyze crates/` | P0 决定"先搬哪几个模块"；看它给的风险表（字符串偏移、正则、动态类型、`Map` 顺序、异步） | 无（只读源码） |
| **证明**（主战场） | `record` → 写 Rust → `diff` → `gate` | `server/` 与 `crates/mineradio-core` 的纯逻辑 | 会真跑原代码（见 6.7） |
| **灰度**（过渡期） | `shadow`，`RUST_ANYTHING_MODE=old\|shadow\|new` | Electron 还在跑时，同一路径跑两份、返回旧结果、记录差异 | 需要 napi 桥可用（见 6.6） |

### 6.3 录制分级（决定什么该录，什么不该录）

| 级 | 对象 | 例子 | 处置 |
|---|---|---|---|
| **A 纯函数** | 无 IO、无时钟、无随机 | 各平台签名/加密、URL 组装、歌词解析、歌单树扁平化、`Mineradio` 的 `sanitize()` | ✅ **全录**，这是 rust-anything 最擅长的 |
| **B 确定性 IO** | 只读本地文件/参数固定 | `built-in-playlists` 读取、fx autosave 读写、`app/version`、`cover` 代理的头部、`lyric` 缓存命中 | ✅ 录，用临时目录 fixture |
| **C 活网络** | 打上游、有时效签名、结果随时间变 | `search`、`song/url`（会过期）、`spotify/*`（CDP 依赖外部客户端）、`qishui` 扫码 | ❌ **不录字节级**。改用**结构断言**（status + 字段形状 + 错误码），或录"上游响应样本 → 本地回放"。`record` 只对同一台机器两次运行做 diff，管不了"一周后上游变了" |

> 这条分级是本章最重要的一句：**把录制集中在 A 级，B 级少量，C 级换成契约快照**。否则你会得到一堆一周后就红的用例，然后开始怀疑工具，最后把它删掉。

### 6.4 落地步骤（以 `server/kugou-api.js` 为例）

```bash
# 0) 装工具（Node 22 已就绪；不需要先装 Rust 才能 analyze）
npm i -g rust-anything

# 1) 计划：哪些函数能桥、哪些留在 JS、按什么波次搬
rust-anything analyze server/

# 2) 生成 crate + 桥（把纯函数摘出来，JS 侧 API 不变）
rust-anything bridge server/ server/kugou-api.js --batch

# 3) 录制：生成的边界用例 + 语义陷阱 + 你给的真实输入
rust-anything record <crate> --inputs ztest/ra/kugou-samples.jsonl

# 4) 让 agent（或你自己）按 crate 的 TASK/说明把函数写成 Rust
#    产物落 crates/mineradio-core/src/... 或 crates/mineradio-providers/src/...

# 5) 比对 → 不一致就改，直到全绿
rust-anything diff <crate>

# 6) 补洞：用新种子找录制漏掉的路径，把有价值的用例 --keep 回去
rust-anything fuzz <crate> --time 60 --keep

# 7) 收尾闸门：fmt + clippy -D warnings + 测试 + unsafe 审计 + 无未移植项
rust-anything gate <crate>

# 8) 可选：性能账（写进 release notes 用）
rust-anything bench <crate>
rust-anything report
```

**产物落位约定**（避免工具产物和产品代码打架）：

| 工具产物 | 位置 | 是否提交 |
|---|---|---|
| 生成的 crate 骨架、`cases.jsonl`、`recorded-from.json` | `ztest/rust-anything/<unit>/` | ✅ 提交（用例就是回归资产） |
| 最终 Rust 源码 | `crates/mineradio-core` / `mineradio-providers` | ✅ 提交 |
| napi 桥产物（`*.node`、`index.cjs`） | `ztest/rust-anything/<unit>/dist/` | ❌ gitignore（脚手架） |
| `.rust-anything.bak` | 由 `setup` 生成 | ❌ gitignore |

### 6.5 与 Tauri 的接缝（最关键的一段）

**napi 桥的寿命 = 到 P6 为止。crate 是永久资产。**

```
P2/P3 阶段：Electron(旧 server) --napi--> Rust crate   ← 用 diff/shadow 证明一致
P2/P3 阶段：axum(Rust) -----------------> Rust crate   ← 同一个 crate，无桥
P6 阶段    ：删掉 napi 桥、删掉 Electron，crate 原样留下
```

具体做法：
- `bridge` 生成的 crate **不放在 `ztest/`**，而是直接生成到 `crates/mineradio-core`（或先 `ztest/` 验证再提升）；
- axum handler 只做三件事：取参、调 crate、映射错误码 —— **业务逻辑一行都不许写在 handler 里**，否则录制覆盖不到；
- `gate` 要求"没有未移植项"，对故意留在 JS 的函数用 `--keep "name: reason"` 显式声明，理由写进 `docs/API-CONTRACT.json`。

### 6.6 试点结果（2026-11-24 实跑，`server/static-assets.js`）— ✅ 通过

原计划四步，实际跑完的结论：

| 步骤 | 结果 |
|---|---|
| ① `analyze` 读懂结构 | ⚠️ 能出排序表，但对 `static-assets.js` **误判为 Blocked**（"Uses dynamic code"）。该文件只有 `require('fs')` / `require('path')`，没有 eval/`new Function`/动态 import。必须 `--force` 才能继续 |
| ② `bridge → record → diff` | ✅ 跑通。`bridge` 生成 napi 骨架（`ztest/ra-static-assets`），`diff` 结果 **23/23 一致** |
| ③ `gate` 进 CI | ✅ 14 项检查全过（fmt / clippy / test / unsafe / lockfile / advisories / ported / size / error cases / panics / build / api / behavior） |
| ④ `.node` 在 Electron 主进程 `require` | ⏸ 未做 —— 见下面「结论」，这一条已经不需要了 |

**四条实跑教训（比结论更重要）：**

1. **生成的输入对业务数据几乎没用。** `record --count 80` 编出 98 条用例，其中 12 条 `staticEtag` **全是**喂 `{}` / `null` / `true` 直接抛错，一条都没走到十六进制格式化；`etagMatches` 也只会喂 `"x","x"` 这种退化样本。必须自己写 `--inputs cases.jsonl`，而"写什么输入"正是需要人懂业务的地方。**这是 rust-anything 的真实边界：它给的是回放/比对/闸门这套机器，不是"自动知道该测什么"。**
2. **桥接签名一律降级成 `serde_json::Value`。** JS 是弱类型，`bridge` 只能给 `Value` 进 `Value` 出。用来做验证够，拿来当生产代码不行——所以本项目的规矩是：**录制验证用桥，生产实现写强类型进 `crates/mineradio-core`，两边用同一份 `cases.jsonl` 对齐**。`crates/mineradio-core/tests/static_assets_recorded.rs` 就是这么做的。
3. **回调风格 + 活对象没法桥。** `serveStatic(req, res, path)` 里 `res` 有 `writeHead`/`end`，`record` 一跑就在 `fs.stat` 回调里抛 `res.writeHead is not a function`，直接把进程带崩（未捕获异步异常）。用 `--keep "serveStatic: 理由"` 显式留在 JS 侧。
4. **生成的 crate 会被仓库根 workspace 吸进去。** `cargo build` 报 "current package believes it's in a workspace when it's not"，往生成的 `Cargo.toml` 追加一行 `[workspace]` 即可。

**结论：能用，但只当"尺子"。** 它对纯函数单元的 `record → diff → gate` 是真实可用的（23/23 + 14 项 gate），能进 CI 当"行为没变"的证明；但它不会替你决定测什么、不会替你写强类型接口，误判率也不低（Blocked 误报一次）。§6.5 的"桥到 P6 删、crate 永久留"因此被证实是对的：**价值在录到的 cases 和 crate，不在 `.node`。**


### 6.7 卫生红线（不做这几条会出事）

1. **`record` 会真跑原代码、真发网络请求、真写文件。** 只能在**仓库副本 + 空 `userdata` + 假凭据 + 代理指向 mock** 下跑。绝不允许指向生产 `userdata`（会触发 §5.3 的主密钥覆写事故）。
2. `app record`/`app replay` 的 `--effects http,smtp` 会记录对外请求 —— 网易云/Spotify 的 token 可能落进 `cases.jsonl`。提交前必须 `grep` 一遍 token 形状，或用 `scripts/check-secrets.sh` 同类逻辑过滤。
3. 上游代码一改，`recorded-from.json` 指纹变化 → `diff` 报警、`gate` 失败。这是**特性不是 bug**，别绕过；重录即可。
4. 工具是单人维护的活跃项目（v4.0.0，MIT）。**不把它的运行时写进产品依赖**；只在 `devDependencies`/CI 里出现。哪天它停更，我们损失的是"重录脚本"，不是产品。

### 6.8 万一不可用（退路，提前写好）

| 失败点 | 退路 |
|---|---|
| `analyze` 读不懂（`require` 动态路径、`eval`） | 手工排顺序（§7 P2 已给顺序） |
| `record` 跑不起来（模块顶层就要 electron） | 用 `ztest/electron-stub.js` 做 `require('electron')` 桩，或退到纯函数级手工 fixture |
| `.node` 在 Electron 里崩 | 放弃 `shadow` 灰度，只保留"crate + Rust 单测 + 契约快照" |
| `gate` 太严（`clippy -D warnings` 与既有风格冲突） | 只在 `crates/*` 上跑，`src-tauri` 用项目自己的 lint 配置 |
| 工具完全不可用 | **自建最小录制**：`ztest/contract/` 里存 `/api` 请求/响应样本（`{req, res}` JSONL），Rust 侧 `cargo test` 回放。功能是 rust-anything 的子集，但零依赖 |

---

## 7. 阶段 P0~P6

> **2026-12-11**：P3–P6 的落实方案（现状证据 / 先例链接 / 刀序 / 验收 / 止损）已独立到
> `docs/REMAINING-PLAN.md`；本节保留阶段契约与止损条款，两处冲突以 REMAINING-PLAN 为准。
> 当轮用户拍板：**整桌模式+图标层 v1 必带**、安装器**全部 7 种语言**、桌面模式观感**必须一模一样**
> （=OS 层窗口合成，不是前端 CSS）、P5 更新策略 **notify-only**（只提示、不自动下载，不引入
> `tauri-plugin-updater`）。

**每阶段五道闸门**（全绿才算完成）：

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
npm run contract:check      # 从 P0 起，已接进 ci.yml
npm run hash:check          # public/ 逐字节不动，已接进 ci.yml
# rust-anything gate <crate>          # P2 起
```

| 阶段 | 目标 | 主要交付物 | 止损条件（触发即停下来重估，不硬推） |
|---|---|---|---|
| **P0 准备** | 工具链 + 契约冻结 | Rust ≥ 1.90（Tauri 2.12 的 MSRV）+ MSVC Build Tools + Tauri CLI；`tauri-rewrite` 分支；`API-CONTRACT.json`；`PUBLIC-HASHES.txt`；`analyze` 排序表；v3.3.0 四道闸门基线数字 | Rust 装不上/CI 无法缓存 → 先解决环境，别开写 |
| **P1 壳** | **首页能渲染** | axum 静态 + 空 `/api` 桩 + `/internal`；Tauri 窗口指向 `127.0.0.1`；shim 116 方法返回 `{ok:false,reason:'NOT_IMPLEMENTED'}`；`isDesktop`/`systemRelease` 正确 | **three.js 白屏 / 字体缺失 / CSP 拦截 / WebAudio 静默失败** 任一不解 → 立即评估"是否换 WebView 方案"，这是全局止损点 |
| **P2 服务端 parity** | 按文件搬（不是按路由搬，`server.js` 自己就 6,957 行） | `mineradio-providers` + axum handlers + `cases.jsonl` 回归集；起点见 7.1.1 | A 级录制 < 60% 通过且改不动 → 降级为契约快照，继续但记录缺口 |
| **P3 桥 parity** | 130 项契约（116 个顶层方法）可用 | `commands/` + `events/` + 文件拖入路径方案；同步 XHR 打通；落实方案见 `docs/REMAINING-PLAN.md` §1 | 同步 XHR 被禁 → 走 5.2.4 备选（丢 fx 持久化），并记录为已知回归 |
| **P4 原生 parity** | Windows 行为一致 | `mineradio-native` + 桌面模式 + 壁纸宿主；落实方案见 `docs/REMAINING-PLAN.md` §2 | **整桌模式+图标层 v1 必带（2026-12-11 用户拍板），不再标灰**；风险控制改为排期前置 + 逐帧观感验收（见 §2.6/§2.8） |
| **P5 发布链** | 能装能升 | NSIS 自定义模板（**全部 7 种语言**）、打包 + CI 矩阵、`NOTICE.md`；**更新只提示不自动下载**（与 Electron 一致，不引入 `tauri-plugin-updater`、不生成签名密钥） | 安装器自定义页 hooks 做不出 → **整体替换 NSIS template**（不降语言数）；更新策略固定 notify-only |
| **P6 切换** | 正式版 | 双壳并行 QA，`main` 切 Tauri，Electron 归档 tag | 出现 P4 级回归 → 回滚到 v3.3.0，修完再切 |

### 7.1 P0 立刻可执行（8 条）

> ✅ **2026-11-24 已装好**：Rust 1.100.0（stable-x86_64-pc-windows-msvc）、rustup 1.29.3、MSVC Build Tools 2022
> 17.14.45（`E:\VS2022BuildTools`）+ Windows SDK 10.0.26100、tauri-cli 2.12.6、rust-anything 4.0.0、
> cargo-deny 0.22.0、tauri-driver 2.1.0；WebView2 157.0.4341.60 系统自带。
> `tauri info` 全绿；`cargo build` 调 Win32 API 的二进制链接运行通过。重装细节见 `memory/topics/tauri-rewrite-toolchain.md`。
> 下面 1~3 条留作换机/重装时的参考。

1. 装 Rust：`static.rust-lang.org` 下载 rustup-init（12 MB，约 100 KB/s），再用
   `RUSTUP_DIST_SERVER=https://mirrors.ustc.edu.cn/rust-static` 拉工具链；`rustup component add llvm-tools-preview`
2. 装 VS Build Tools（**需要管理员**）：`winget install --id Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --norestart --installPath E:\VS2022BuildTools --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"`；
   ⚠️ 提权时 `-ArgumentList` 必须传**单个字符串**，传数组会把 `--override` 拆坏
3. `npm i -g @tauri-apps/cli@^2 rust-anything cargo-deny tauri-driver`（npm 那两行走 `registry.npmmirror.com`）
4. ✅ `NODE_OPTIONS="" npm run test:ci` → **194 passed / 0 failed / 61s**（v3.3.0 基线，比 v3.1.0 的 180 多了 14 条商籁与前端断言）
5. ✅ `git switch -c tauri-rewrite` + 远端分支已建（`origin/tauri-rewrite`）
6. ✅ `scripts/contract-extract.js` → **`docs/API-CONTRACT.json`**：
   **125 路由 / 116 桥顶层键 / 130 摊平桥项 / 10 事件**（原方案写"~12 事件"是估的，实测 10）。
   同时校验前端：`public/js` 的 103 条 `/api/` 字面量**全部**能对上路由，0 条悬空。
7. ✅ `scripts/public-hashes.js` → **`docs/PUBLIC-HASHES.txt`**：**169 个文件 / 18.94 MB**
   （方案里的 155 是 `.js/.css/.html` 子集；这里含 `public/vendor/` 的 gif、bin、json）。
8. ✅ `rust-anything analyze server/ --json` → 19 个单元的 wave/readiness 排序已写入
   `docs/API-CONTRACT.json` 的 `portOrder`（`portOrderSource` 记录工具版本 4.0.0）。

> 两个脚本没放 `ztest/`：**`ztest/` 整个被 `.gitignore` 忽略**，放那儿 CI 拿不到。
> 落在 `scripts/contract-extract.js` / `scripts/public-hashes.js`，各带 `--check` 模式，
> 已经接进 `.github/workflows/ci.yml`（`npm run contract:check` / `npm run hash:check`）。

#### 7.1.1 `analyze` 给出的搬运顺序（实测，非拍脑袋）

| # | 单元 | LOC | wave | readiness | 结论 |
|---|---|---|---|---|---|
| 1 | `static-assets.js` | 89 | 0 | 96 | **ready**，纯 MIME/路径拼接，第一块下手的对象 |
| 2 | `spotify-cdp-bridge.js` | 238 | 0 | 92 | **已完成**：注入源码逐字节，见 §7.2 第十六刀 |
| 3 | `qishui-audio-decryptor/` | 333 | 0 | 81 | ready（解密是纯算法，录得最干净） |
| 4 | `apple-music-lyrics.js` | 233 | 0 | 68 | ready |
| 5 | `qq-vip-api.js` | 753 | 0 | 59 | ready |
| 6 | `qishui-client-bridge.js` | 689 | 0 | 42 | **已完成（拆两刀）**：纯逻辑层见 §7.2 第十八刀，宿主 IO / 状态机层见第十九刀；真实 fs 与 `require(.node)` 由 `BridgeHost` 实现方提供 |
| 7 | `spotify-partner.js` | 551 | 0 | 40 | caution |
| 8 | `qishui-auth-v6.js` | 574 | 0 | 38 | caution |
| 9 | `dj-analyzer.js` | 813 | 0 | 37 | caution，**已完成**：拆两刀（纯计算层 + 编排层），见 §7.2 第十一/十二刀 |
| 10 | `kugou-api.js` | 2,276 | 0 | 0 | **已完成**：拆三刀 —— 凭据 / 签名（第二十刀）、会员 / 权益 / 音质（第二十一刀）、响应映射 / 请求参数（第二十二刀）；`handle*` 编排与 TTL 缓存留宿主 |
| 11 | `qishui-auth-v6/` | 279 | 0 | 0 | **keep-in-js**：它是渲染层 UI，工具自己判定不该搬 |
| 12 | `dj-worker.js` | 64 | 1 | 87 | **已完成**：协议层搬进 `dj_worker.rs`，见 §7.2 第十三刀 |
| 13 | `dj-analyzer-host.js` | 138 | 1 | 85 | **已完成**：只搬降级策略，`utilityProcess` 外壳不搬（同上） |
| 14 | `qishui-qr-login.js` | 169 | 1 | 82 | **已完成**：见 §7.2 第十刀 |
| 15 | `apple-music-api.js` | 386 | 1 | 61 | **已完成**：搜索/歌单/歌词桥，见 §7.2 第十四刀 |
| 16 | `spotify-cdp.js` | 692 | 1 | 45 | **已完成**：拆两刀 —— 表达式与比对见第十五刀，传输与编排见第十七刀 |
| 17 | `qishui-api.js` | 3,702 | 1 | 0 | **拆三刀，三刀均已完成**：资料 / 歌词 / 会员归一化（第二十三刀）、音质 / 流候选 / 播放限制（第二十四刀）、媒体条目 / 歌单 / 评论 / 歌词抽取（第二十五刀） |
| 18 | `spotify-api.js` | 2,439 | 1 | 0 | **拆两刀，均已完成**：配置 / URL / 错误 / 曲目歌单资料映射（第二十六刀）、OAuth 配置与 429 冷却状态机（第二十七刀）；`handle*` 编排、令牌文件与网络留宿主 |
| 19 | `server.js` | 7,222 | 2 | 0 | **拆 10 刀**（见 §7.1.2）：请求基座（28）、网易云加密层（29）、请求构造（30）、网易云映射（31）、QQ 纯函数（32）、播客 + 天气（33）、更新 / beatmap / 听歌上报（34）、凭据与凭据信封（35）、`/api` 路由表与分发判定（36）、音频 / 封面代理与本地 handler（37）已完成 |

**与方案第 3 章的差异**：`server.js` 自己就是最大的一块（6,957 行），说明"先搬 Top30 路由"这个切法不对 ——
路由的处理体大量内联在 `server.js` 里，按文件切比按路由切更合理。P2 的第一刀改成
**`static-assets.js` → `qishui-audio-decryptor` → `apple-music-lyrics` → `qq-vip-api`** 这四块
（实际执行时 qishui 与 apple-music 对调了，理由见 §7.2「第二刀」的表头）。

### 7.1.2 `server.js` 调研结论与切分（2026-12-04）

`server.js` 涨到 **7,222 行**。它不是一块均质的巨石：

| 组成 | 行数 | 性质 |
|---|---|---|
| 路由分发（127 条精确路由 + 14 处方法校验） | 2,387 | 宿主（axum） |
| 网易云业务 | 约 990 | 纯映射 358 / 网络编排 632 |
| QQ 业务 | 1,308 | 纯 495 / 编排 813 |
| 更新检查 | 587 | 解析为主（4 条下载/补丁路由已 410） |
| 天气电台 | 371 | 打分 + 一次 fetch |
| 凭据与 cookie store | 268 | 宿主（文件） |
| 听歌上报 journal | 190 | 半纯 |
| 播客 / 音频代理 / beatmap / api utils | 142 / 104 / 65 / 63 | 混合 |

三个必须知道的耦合点：

1. **`NeteaseCloudMusicApi`（9.5 MB npm 包）是最大的外部依赖**：`server.js` 解构了它
   44 个接口，加密在 `util/crypto.js`（weapi 两次 AES-CBC + RSA、eapi AES-ECB + md5、
   linuxapi）+ `util/request.js`。**决定用 Rust 复刻**（用户 2026-12-04 拍板），
   复刻成功后可以整个删掉这个依赖。
2. **127 条路由里只有 14 条校验 HTTP 方法**，其余 GET / POST 通吃 —— axum 必须用
   `any()` 注册，按 `get()` / `post()` 分会改变行为。
3. **完全不碰 Electron**（零 `BrowserWindow` / `ipcMain`），只有两个注入点
   `setCustomSourceResolver` / `setAppleMusicRequester`。它本来就是干净的 HTTP 服务。

原计划 8 刀，第 1、2 刀各拆成两半，实际 10 刀：

| # | 内容 | 规模 | 状态 |
|---|---|---|---|
| 1 | 请求基座 + api utils（`server_common.rs`） | 365 | ✅ 第二十八刀 |
| 2 | 网易云加密层（`netease_crypto.rs`） | 496 | ✅ 第二十九刀 |
| 2b | 网易云请求构造（`netease_request.rs`） | 845 | ✅ 第三十刀 |
| 3 | 网易云映射与源匹配（`netease_mapping.rs`） | 1,461 | ✅ 第三十一刀 |
| 4 | QQ 纯函数（`qq_common.rs`） | 2,028 | ✅ 第三十二刀 |
| 5 | 播客 + 天气（`podcast_mapping.rs` + `weather_radio.rs`） | 1,378 | ✅ 第三十三刀 |
| 6 | 更新 + beatmap 缓存 + 听歌上报（`update_check.rs` + `beatmap_cache.rs` + `listen_report.rs`） | 1,669 | ✅ 第三十四刀 |
| 7 | 凭据与文件落盘（cookie store / 凭据信封） | 326 | ✅ 第三十五刀 |
| 8a | `/api` 路由表 + 分发判定 + 方法守卫 + 彩蛋门 | ~700 | ✅ 第三十六刀 |
| 8b | 音频 / 封面代理 + 本地 handler 认领（`HttpClient::request_bytes`） | ~1,500 | ✅ 第三十七刀 |

第 2 刀是整个 P2 风险最高的一刀：签名或参数写错时，网易云常见表现是「HTTP 200 但
`result` 为空」，不会报错。执行时把它拆成两半：**先做纯算法（`crypto.js`）**，用
「同一明文 + 同一密钥 → 逐字节同一密文」的单向回放钉死，再往上叠 `request.js` 的
请求构造。两层都已搬完（第二十九、三十刀）。

依赖也随之下调：原计划要 `cbc` / `rsa` / `flate2` 三个，实际只用了 `cbc` + `num-bigint`。
`rsa` 表达不了 node-forge 的裸 RSA（`encrypt(str, 'NONE')` 完全不填充），而裸 RSA 就是
一次 `m^e mod n`，借 `num-bigint` 更直接；`flate2` 是 `eapiResDecrypt` 的 `aeapi` 分支
（服务器 gzip 压缩响应）才需要，而 `APP_CONF.encryptResponse` 是 `false`，`use_e_r` 恒假，
Mineradio 永远走不到那条分支。

### 7.2 P1 的"第一刀"（唯一目标：证明能渲染）

不要一上来搬业务。写 400 行以内的壳：

1. axum 起 `127.0.0.1:0`（系统分配），打印实际端口；
2. 静态服务 `public/`，`index.html` 能 200；
3. Tauri 窗口 `url` 指向 `http://127.0.0.1:<port>/?startupAttempt=1`；
4. shim 注入 `window.desktopWindow`，116 方法统一返回 `NOT_IMPLEMENTED`；
5. 截图对照：首页、歌单面板、桌面歌词窗（透明 + 无边框）。

**这一步渲染不出来，后面全部无意义。** 具体看四个点：`three.js` 着色器编译、`backdrop-filter` 玻璃效果、`@font-face` 本地字体、WebAudio 初始化。

#### P1 进度（2026-11-24）

| # | 项 | 状态 |
|---|---|---|
| 1 | axum 绑 `127.0.0.1:0`、打印实际端口 | ✅ `crates/mineradio-server`，`ServerHandle::url()` |
| 2 | 静态 `public/` 能 200 | ✅ 实测：`index.html` 200（182,287 B）、它直引的 **23** 个本地资源全 200、`index-loader` 引的 **124** 个模块全 200 |
| 3 | 窗口 url 指向本地服务 | ✅ `src-tauri/src/main.rs`（`?startupAttempt=1`） |
| 4 | shim 注入 116 方法返回 `NOT_IMPLEMENTED` | ✅ 由 `scripts/gen-shim.js` 生成，顶层键 **116**、桥项 **130**、`npm run shim:check` 进 CI |
| 5 | 截图对照 | ✅ 用 WebView2 的 CDP 实测（见下），three.js / 玻璃 / 字体 / canvas 全在 |

P1 比原计划多做的两件事（都有明确理由）：

- **`/api` 桩返回 501 + JSON 而不是 404**：前端大量代码是 `fetch(...).then(r => r.json())` 再按字段分支，
  404 会变成"接口不存在"的假象，501 + `{ok:false, reason:'NOT_IMPLEMENTED', path}` 才能让它走自己的错误分支。
- **Host / `Sec-Fetch-Site` / `/internal` token 三道守卫**：Electron 时代"只有自家窗口会访问这个端口"是隐式成立的，
  换成 WebView2 + 本地 HTTP 后任何本机网页都能敲，必须显式挡住。

已知风险（都在开窗那一刻才暴露）：`public/index.html` 直连 `https://fonts.googleapis.com`，
断网时字体回退会改变排版观感，别误判成"样式坏了"。

**P1 验收实测（WebView2 CDP，不开肉眼）：** `<script src>` 131、样式表 19、`webgl2` 可用、
font face 475、canvas 8、**JS 异常 0 条**；首屏调用 35 个桥方法全部走 `NOT_IMPLEMENTED` 且页面不崩。
控制台 error 全是 `/api/*` 的 501（尚未搬移，预期内）+ 之前一条 `/favicon.ico` 404（P2 已修）。

#### P2 进度（2026-11-24，第一刀：`static-assets`）

| 项 | 落地 |
|---|---|
| 纯逻辑 crate | **`crates/mineradio-core`**（不依赖 tauri），`static_assets` 模块：MIME 表 / 弱 ETag / `If-None-Match` / 路径解析 |
| 服务端接上 | `crates/mineradio-server` **不再用 `tower-http::ServeDir`**，改调 core。原因：`ServeDir` 的 ETag 是 `"<mtime>.<nanos>-<size>"`、`.js` 的 MIME 是 `text/javascript`，与 Electron 版**都不同**；要"行为一致"只能自己发头 |
| 行为证明 | `crates/mineradio-core/tests/static_assets_recorded.rs` 回放 rust-anything 录到的 23 条 JS 输出 |
| 端到端对照 | `scripts/static-parity.js`（`npm run parity:static`）：同一份 `public/`，原版 Node 服务与 Rust 服务并排比 —— **11/11 一致**（状态码 / Content-Type / Cache-Control / ETag / Last-Modified / Content-Length / 实体 sha256 / 304 往返） |
| 顺带修掉的 | `/favicon.ico` 现在 200（`image/x-icon`，指向 `build/icon.ico`），窗口控制台少一条 404 |

两处**故意**偏离原实现：

1. **拒绝 `..`**：Node 版 `path.join(root,'public',pn)` 对 `GET /../package.json` 是不设防的（能读到仓库根），`resolve()` 直接返回 `None`。前端所有资源都是 `public/` 下的普通路径，不会走到这条分支。
2. **mtime 用整数算毫秒**：`as_secs_f64()*1000.0` 在"刚好整毫秒"时可能算成 `x-ε`，floor 后差 1 就凭空换掉 ETag（表现是一次多余 200，之后自愈）。改 `as_secs()*1000 + subsec_millis()`。

**顺手修掉的 P1 遗留 bug（`src-tauri`）：** 曾在 `RunEvent::Exit` 里 `runtime.block_on(handle.shutdown())`。
实测关窗后 WebView2 子进程全部退出、窗口消失，但**宿主进程卡死不退**且服务仍在 LISTEN —— 阻塞在一个永不完成的优雅关停上。改成句柄直接 drop（进程退出时 OS 本来就会释放端口）。修完实测 WM_CLOSE → 6 秒内正常自退。

#### P2 进度（2026-11-24，第二刀：`apple-music-lyrics`）

> §7.1.1 定的顺序是 `static-assets → qishui-audio-decryptor → apple-music-lyrics`。
> 实际把第 2、3 名对调了，原因是**工具的边界**而不是优先级：
> `rust-anything bridge server/qishui-audio-decryptor/track-decryptor.js` 直接报
> `exports no functions; bridge a unit with an exported function API` —— 那个单元只导出
> `TrackDecryptor` 类，`bridge` 只认"导出函数"的模块。它的录制得自己写，所以先把能走
> 标准链路的 `apple-music-lyrics` 做完，把"record → 写 Rust → 全绿"这条路坐实。

| 项 | 落地 |
|---|---|
| 纯逻辑 crate | `crates/mineradio-core/src/apple_music_lyrics.rs`（251 行 JS → 一处 `regex` 依赖 + 无 unsafe） |
| 唯一新增依赖 | `regex`（workspace 级）。用它而不是手写扫描器，是因为原实现每个切分都是**懒惰正则**，手写扫描器在 `<p>` 嵌套与属性引号上必然跑偏 |
| 行为证明 | `tests/apple_music_lyrics_recorded.rs` 回放 **32/32** 条录制；fixture 与用例生成器在 `ztest/ra-am-lyrics/` |
| 用例来源 | **手写 32 条**（`scripts/record-apple-music-lyrics.js`）：7 条直接取自 `tests/apple-music-lyrics.test.js` 的真实包裹形状，其余覆盖背景人声 / 注音 / 实体 / 三种时间写法 / 空行 / v1-v2 取舍 / 括号替换 / 行序打乱 / `<p>` 缺 begin / `end <= start` |
| 闸门 | `cargo fmt --check` / `clippy -D warnings` / `cargo test --workspace` **21 passed** / `contract:check` / `hash:check` / `shim:check` 全绿 |

**移植时真正会咬人的六处**（都写进了模块头部，改代码前先读）：

1. JS 的 `\s` 含 `U+FEFF` 但不含 `U+0085`，Rust `regex` 的 `\s` 正好相反 —— 用显式字符类 `JS_WS`。
2. JS 的 `\d` 只有 ASCII，Rust `regex` 的 `\d` 认全 Unicode 数字 —— 一律写 `[0-9]`。
3. JS 的 `[\s\S]*?` 等价于 Rust 的 `(?s).*?`，不是 `.*?`。
4. `.length` 是 UTF-16 码元数（`js_len`），不是字符数 —— 影响按字数估算的兜底时长。
5. `Math.round` 是"向 +∞ 取半"，`f64::round` 是"远离零" —— 负数上差 1，写 `js_round`。
6. `decodeTtmlEntities` 的替换顺序不能动：`&amp;` 最后解，否则 `&amp;lt;` 会先变成 `<` 再被当标签吃掉。

刻意接受的偏差（另见模块头部）：代理区码点（`&#55296;`–`&#57343;`）JS 会产出孤立代理，
Rust 的 `char` 表示不了，保留 `&#...;` 字面量。真实 TTML 里不会出现。

#### P2 进度（2026-11-24，第三刀：`qishui-audio-decryptor`）

这一块就是当初逼着把顺序对调的那个单元 —— `bridge` 不认只导出类的模块，所以**录制器自己写**：
`scripts/record-qishui-decrypt.js` 直接 `require` 原模块跑真代码，输出沿用 `{fn,args,ok}` 形状，
只多两条约定：**args 必须是可回放的原始入参**（不写人类说明），**二进制一律 `{"b64": "..."}`**。
Rust 侧照着 args 重建入参，不需要为用例写特判；`note` 字段只给人看，不参与比对。

| 项 | 落地 |
|---|---|
| 纯逻辑 crate | `crates/mineradio-core/src/qishui_decrypt.rs`：MP4 盒子解析 / `stsz`·`stsc`·`senc` / spade 解码 / AES-128-CTR / FLAC·M4A 回封 / 文件名清洗 |
| 新依赖 | `aes` + `ctr`（RustCrypto，纯 Rust 无 C 依赖）；测试侧 `base64` 只在 dev-dependencies |
| 行为证明 | `tests/qishui_decrypt_recorded.rs` 回放 **41/41**；用例由录制器生成，含 **2 条端到端**（m4a / flac）、**8 条错误分支**、**19 条单函数** |
| 端到端怎么造的 | 录制器现场构造一个最小但合法的加密 MP4（`moov/senc/trak/mdia/minf/stbl/{stsd,stsz,stsc,stco}` + `mdat`），样本先用 AES-CTR 加密再写进 `mdat`，所以"解密成功"这件事是被真实验证的，不是拿明文冒充 |
| 负向验证 | 故意把 `fLaC` 魔数改成 `fLbC` 跑一遍 → 测试立刻红并指名是哪条用例；改回来才绿。**证明回放不是空转** |
| 闸门 | `cargo fmt --check` / `clippy -D warnings` / `cargo test --workspace` **22 passed** / `contract:check` / `hash:check` / `shim:check` 全绿 |

**七个必须照抄、不能"优化"的点**（模块头部有完整版）：

1. `bitCount` 是 32 位 popcount，且作用在**下标 i** 上，不是数据上。
2. 负数归一化是 `+= 0xff`（mod 255），**不是** `+= 256`。
3. `Buffer.from(hex,'hex')` 遇非法对**停下不抛**：`"zzzz"` → 空、`"abzz"` → `[0xab]`；只有奇数长度才抛。
4. base64 解码**宽容**：Node 跳过所有非字母表字符，`"not/base64@#$"` 解出 6 字节。
5. `spade_a = "AAAA"` 恰好全是十六进制字符，所以走"当成密钥"这条分支，最终报的是
   **`Invalid key length`** 而不是"解不开" —— 这是录制里真实出现过的分支，别按直觉写。
6. `senc` 只给 **8 字节** IV，要补 8 个零凑满 16；加密侧也是这么构造的。
7. FLAC 分支丢掉 `dfLa` 内容的**头 4 字节**（full box 的 version/flags）再补 `fLaC` 魔数。

刻意偏离（都只影响畸形输入）：越界 `read_u32` 在 Node 里抛 `RangeError`，这里按 0 处理并提前结束解析；
`paddingLength` 为负时 Node 的 `subarray` 会读成"到末尾"，这里直接判为解不出；
`stsz` 的 `sample_count` 加了 1M 上限，防止恶意文件用 2 TB 分配把进程打死。

#### P2 进度（2026-11-24，第四刀：`mineradio-log`）

§5.6 要求"日志按 `docs/LOGGING.md`，Rust 侧实现 `mineradio-log` crate，字段校验写成单测"。
这一刀**不是**搬某个 JS 文件，而是先把"后面每个 handler 都要用的那层"立起来 —— 越晚补，
越多调用点要回头改。所以插在 `qq-vip-api` 之前做。

| 项 | 落地 |
|---|---|
| 新 crate | `crates/mineradio-log`：`level` / `scope` / `sanitize` / `redact` / `timestamp` / `writer`，对外只有 `Logger` + `Fields` + `Scope` |
| 依赖 | **只有 `serde_json`**。不引 `chrono`/`time`：全 crate 只有一处要日期，`civil_from_days` 三十行就够，而且能对着 `node -e "new Date(t).toISOString()"` 逐个钉死 |
| 行为证明 | **47 条测试**（33 单测 + 13 行为 + 1 doctest）：调用顺序、4 线程并发各 50 条、滚动后 `.1` 内容、级别过滤、裁剪上限、脱敏红线、坏目录不 panic、非法文件名不越界写 |
| 首个消费者 | `mineradio-server`：`server-start` / `server-stop` / `guard-rejected`(warn) / `api-not-implemented`(debug)；`src-tauri` 把 logger 建在 `%APPDATA%\Mineradio`（与 Electron 的 `userData` 同一路径，不新建目录） |
| 闸门 | `cargo fmt --check` / `clippy -D warnings` / `cargo test --workspace` **70 passed** |

**比 JS 版多的一层是脱敏。** `docs/LOGGING.md` §2 早就写了"禁止写 cookie / token / 密码 / 完整 URL /
绝对路径"，但旧实现完全靠写日志的人自觉，`sanitize()` 只裁长度和深度。现在落盘前强制：

1. 键名归一化（去非字母数字、转小写）后**完全相等或以敏感词结尾** → 整值替换成 `[redacted]`。
   覆盖 `cookie`、`accessToken`、`X-Auth-Token`、`refresh_token`、`spade_a`。
2. 值是 URL → 只留 `scheme://host[:port]`，路径与 query 全砍。
3. 值是绝对路径 → 只留文件名（`…\app.log`）；嵌在消息里的也算。
4. `Bearer xxx`、JWT（`eyJ…` 三段）、≥64 字符且字符分布像凭据的 hex/base64 块 → 替换。

顺序是**先裁剪再脱敏**：裁剪把第 2 层以下折叠成 `[object]`、把串截到 400 字符，脱敏因此只需处理前两层。

**顺手修掉的两个遗留问题：**

- **滚动作废**：JS 的 `renameSync(target, target+'.1')` 在 Windows 上不能覆盖已存在的 `.1`，失败后它退化成
  `unlinkSync(target)` —— 从第二次滚动起，最近的日志被整个删掉，`.1` 永远是第一次那份。现在先删 `.1` 再改名。
- **字段名不统一**：`desktop/apple-music/companionClient.cjs` 写的是 `{type:'spawn'|'request'|'host'}`，
  不是契约里的 `event`。Rust 侧统一成 `event`，`docs/LOGGING.md` 记了这条迁移债。

刻意偏离（都是往更安全/更可查方向偏，模块头部有完整的差异表）：字段顺序变成字典序；保留键
`at/level/scope/event` 不可被调用方覆写；事件名归一化成小写连字符（`pageFailed` → `pagefailed`）。

#### P2 进度（2026-11-24，第五刀：`mineradio-http` 的 Cookie 底座）

原计划这一刀是 `qq-vip-api`（786 行，C 级活网络）。改成先做请求层的原因：`qq-vip-api`、网易云、
酷狗、汽水四家的 handler 全都要拼 `Cookie:` 头，先搬它会写四遍、再改四遍。

只做了**能录制证明**的部分 —— Cookie 头归一化 + 跨平台 UA 常量。HTTP 客户端**故意没进来**，
理由见本节末尾。

| 项 | 结果 |
|---|---|
| 新 crate | `crates/mineradio-http`：`cookies`（`CookieInput` / `normalize_cookie_header` / `raw_cookie_fallback`）+ `ua`（`DESKTOP_CHROME_UA`）。**零运行时依赖** |
| JS 侧去重 | 抽出 `server/cookie-header.js`。原先 `server.js` 有一份、`qishui-api.js` 有一份**逐字复制**（只有函数名前缀不同），两份并存的代价是"改一处忘一处" |
| 行为证明 | `tests/cookies_recorded.rs` 回放 **50/50** 条录制（`normalize` 42 + `fallback` 8） |
| 常驻闸门 | 新增 `npm run cookie:check`：重跑录制器与 fixture 逐字节比对，接进 CI 的 `test-node` 作业 |

**为什么不能用 `rust-anything bridge`**：它要求导出函数的入参是"普通 JSON"，而这里的入参本身
就是多态 JSON 形状 —— `undefined` 在 JSON 里**没有表示**，`{a: undefined}` 与 `{a: null}` 编码后
会变成同一个东西，但它们在原实现里走的是不同分支。所以录制器自己写（`scripts/record-cookie-header.js`），
用 `{"__undefined__":true}` / `{"__object__":[[k,v],…]}` 两种标记补上 JSON 表达不了的东西。

**`__object__` 用数组而不是对象，是因为键序要保真**：归一化结果是一条按插入顺序拼接的字符串，
而 JSON 对象的键序在 Rust 侧（`serde_json` 默认 `BTreeMap`）会被排序。

六个照抄、不能"优化"的地方（模块头部有完整版）：

1. **`Object.keys()` 会把类数组下标键提前并按数值升序**。`{2:'a',1:'b',x:'c'}` 归一化成
   `1=b; 2=a; x=c`，不是 `2=a; 1=b; x=c`。带前导零的 `"01"` 不算下标。
2. **键和值的 falsy 处理不对称**：键是 `String(key || '')`（`0` / `false` / `''` 塌成空串后被丢），
   值是 `String(value).trim()`（`0` 变 `"0"`、`false` 变 `"false"`）。
3. **`input.name` 要 truthy 才算 name/value 对**。`{name:'', value:'1'}` 不走那个分支，退化成
   普通对象遍历，产出 `"value=1"`（`name` 空串被丢）—— 直觉上会以为结果是空。
4. **`{name:0, value:'1'}` → `"name=0; value=1"`，而 `{name:'0', value:'1'}` → `"0=1"`**。
   数字 `0` 是 falsy、字符串 `"0"` 是 truthy。这就是 `CookieInput` 必须把 `Number` 和 `Text`
   分开的原因 —— 合并成一个变体就丢掉这个区别。
5. **重复键取首次出现的位置 + 最后一次的值**（`Map.set` 语义）。`a=1; b=2; a=3` → `a=3; b=2`。
6. **`typeof null === 'object'` 且 null 是 falsy**，所以 `{a:null}` 两个分支都不进；
   而 `{a:undefined}` 会进 `collectCookiePair` 再被丢。结果一样，路径不同。

一处**不可观测**的写法，特意留了注释：JS 的 `if (idx <= 0) return` 里 `== 0` 那半实际没有作用 ——
把 Rust 侧对应的 `continue` 删掉，全部用例照样通过（`=value` 切出来的键是空串，后面
`collect_cookie_pair` 的 `key.is_empty()` 会再挡一次）。保留它是为了逐行对应，不是唯一防线。
这条是负向验证时发现的：第一次注入错误后测试仍绿，查清后才确认不是测试失效。

另做了一次**有效**的负向验证：把 `set_keep_position` 改成"重复键移到末尾"，第 13 条立刻红并
指名 `[重复键后者覆盖、位置取首次]`（`left: "b=2; a=3"` / `right: "a=3; b=2"`），改回才绿。

**HTTP 客户端为什么没进这一刀**：Node 的 `req.setTimeout` 是**连接空闲超时**（只要还在收数据就
永不超时），`reqwest` 的 `timeout()` 是**总超时**，两者对音频代理这种长连接的意义完全相反 ——
按直觉换过去会让"慢但一直在传"的音频流被腰斩。要正确映射得用 per-read timeout 并配本地服务器
对拍（Node 与 Rust 各发同一批请求，比超时时刻、错误形状、`err.statusCode` / `err.body` 的
携带方式）。那是独立一刀的量，不该混在"纯函数移植"里稀释掉可验证性。

#### P2 进度（2026-11-24，第六刀：HTTP 客户端）

上一节最后那段说的"独立一刀"，就是这一刀。

| 项 | 结果 |
|---|---|
| 新增 | `crates/mineradio-http/src/client.rs`：`HttpClient` / `Request` / `HttpError`，`request_text` + `request_json` |
| 对拍 | `scripts/http-parity.js`（`npm run parity:http`）：16 个用例，Node 用照抄的 `requestText`、Rust 用本 crate，**16/16 一致** |
| 契约测试 | `tests/client_behaviour.rs` 9 条（纯 Rust 起服务器，`cargo test` 就能跑） |
| 负向验证 | 把 `read_timeout` 换成 `timeout`（总超时），`timeout_is_idle_not_total` 立刻红，且整个套件从 0.51s 缩到 0.25s —— 正好是被 250ms 总超时斩断的证据 |

**每个 reqwest 默认值几乎都是错的**，所以全部显式改写：

| 项 | Node `https.request` | reqwest 默认 | 这里 |
|---|---|---|---|
| `Accept-Encoding` / 自动解压 | 不发、不解 | 启 gzip 才发/解 | 不启 |
| 代理 | 不读环境变量与系统设置 | 启 `system-proxy` 才读 | `.no_proxy()` |
| HTTP/2 协商 | 不发 ALPN | 发 | `native-tls-no-alpn` + 无 `http2` |
| body 解码 | 强制 UTF-8（坏字节 → U+FFFD） | 启 `charset` 才按 Content-Type 解 | `.bytes()` + `from_utf8_lossy` |
| **超时** | **socket 空闲** | `timeout()` = 总时长 | `read_timeout` + 补一段等头超时 |
| **重定向** | **不跟随**（302 原样交回） | **最多跟 10 跳** | `Policy::none()` |
| **请求体** | `req.write()` → **chunked** | 定长 body 自动算 `Content-Length` | `Body::wrap_stream` → chunked |

后三条都是对拍**逼出来的**，不是事先想到的：

- **重定向**：有的接口 302 到登录页，跟过去会得到"登录成功但拿不到数据"这种极难排查的现象。
- **请求体 chunked**：`post-echo` 用例第一次跑就红 —— Node 侧服务器收到 `transfer-encoding: chunked`、
  Rust 侧收到 `content-length: 14`。老式 PHP / Java 网关对 chunked 的支持并不可靠，反过来也有只认
  chunked 的，所以必须一致。
- **超时**：`slow-drip` 用例（每 120ms 一块、共 6 块、超时设 300ms）两边都是 ~750ms 成功。
  这条是整个脚本存在的理由。

超时是**两段拼起来**才等于 Node 的语义，这点容易漏：`read_timeout` 只管"读完一个 chunk 到下一个
chunk 之间"，**等待响应头**那段它管不到（reqwest 没有单独的头超时 API）。所以 `request_text` 里
还用 `tokio::time::timeout` 包住 `send()` —— 那是总时长但只覆盖到响应头（通常毫秒级），与"body
一直有数据流动就永不超时"并不冲突。`hang` 与 `slow-first-byte` 两个用例盯的就是这一段。

三个**已知偏差**（都写进 `client.rs` 头部，不偷偷吞掉）：

1. **默认带 `Accept: */*`**。reqwest 在用户没设 accept 时补这一行，Node 什么也不加。对拍脚本把
   服务器收到的头打出来比对，`accept` / `connection` 在允许差异名单里，其余差异一律算回归。
2. **网络错误的 `code` 对不上**。Node 抛 `ECONNREFUSED` / `ENOTFOUND` 这类 libuv errno 字符串，
   reqwest 底层是 hyper + schannel，不复现这些名字。`HttpError::Network` 只留 `detail` 文本，
   **不要**当错误码用 —— `classifyUpdateError` 搬过去时要照文本正则改。
3. **连接被拒时慢 2 秒**（本机实测）。`elapsedMs` 在报告里直接可见：Node 5ms、Rust 2055ms。
   排查过：裸 `tokio::net::TcpStream::connect` 与 `std::net::TcpStream::connect` **都是 2.05s**，
   所以与 tokio/reqwest 无关，是本机 Windows 网络栈在同步 `connect()` 路径上的行为（libuv 的
   `ConnectEx` 异步路径不触发）。只影响"端口没开时多久报错"，不影响正确性。

**没接进 CI**：`parity:http` 需要 Rust 工具链，而 `ci.yml` 目前只有 `test-node` 一个作业（Rust 的
fmt / clippy / test 一直只在本地跑）。给 CI 加 rust 作业是独立决定，不该在搬模块的刀里顺手做。
`cookie:check` 不需要编译，所以它已经在 CI 里了。

#### P2 进度（2026-11-25，第七刀：`qq-vip-api`）

786 行 → `crates/mineradio-core/src/qq_vip.rs`。

方案正文的 P2 清单把这一刀标成"C 级活网络，只做契约快照"，但 §7.1.1 的 `analyze` 表里它本来就是
**ready（59 分）**——工具是对的：模块把取数收成一个注入的 `requestProbe` 参数，整块都能录制，
录的是"给定 payload → 给定结论"，一条网络请求都不发。真正拦路的不是网络，而是三件现成工具
表达不了的东西：注入的函数、`Date.now()`、`process.env.TZ`。

| 项 | 落地 |
|---|---|
| 结构 | `crates/mineradio-core/src/qq_vip.rs`（2043 行）+ `tests/qq_vip_recorded.rs` |
| 用例 | **199 条**回放，覆盖 17 个导出函数，一次过 |
| 新依赖 | `futures-util`（`Promise.allSettled` 的等价物）、`sha2`（会话缓存键）、`serde_json` |
| 常驻闸门 | `npm run qqvip:check`（已接进 CI 的 `test-node`） |

**录制器钉住两件事**（`scripts/record-qq-vip.js`）：

- `process.env.TZ = 'UTC'`。`normalizedExpiryMs` 对字符串到期时间走 `Date.parse`，而无时区的
  日期串在 V8 里按**本地时区**解释 —— 不钉住的话同一份 fixture 换台机器就红。
- `Date.now = () => 1735689600000`。模块里有四处直接读墙钟，其中 `qqVipObjectExpiry` 与
  `combineQQVipResults` 读得很隐蔽（后者在两行里各读一次）。Rust 侧把这些值收成 `now_ms`
  显式参数，测试按 JS 的 `Number(x) || Date.now()` 语义把 `0` / 缺省映射回同一个冻结值。

**状态对象为什么是 `Map` 不是结构体**：12 个字段是所有分支都有的，但 `combine` 多带
`vipSource`/`rawCode`、`resolve` 再多带 11 个计数、`preserve` 又多带 5 个 stale 字段；
`preserveQQVipStalePositive` 的语义还是 `{...cachedStatus, 若干覆盖}`，必须把缓存里**不认识的
字段**原样带出来。用结构体就得为每个分支决定"发不发这个字段"，一处判断错就是线上 JSON
多一个 `"vipSource": ""`。类型安全改由 199 条录制兜底。

**八个照抄不能优化的点**：

1. `Number()` 不是 `parseInt`：`Number('')` 是 `0`、`Number('0x10')` 是 `16`、`Number([])` 是 `0`、
   `Number([5])` 是 `5`、`Number([1,2])` 是 `NaN`。`vip_type: [1]` 这种畸形输入真会被判成"有会员"。
2. `String(v || '')` 会把 `0`/`false` 压成空串，而 `String(v).trim()` 会把它们变成 `"0"`/`"false"`
   —— 同一个文件里两种写法并存，别统一。
3. `primitiveMembershipSignal` 返回三值 `1 / 0 / null`，判定里 `signal === 0`（否定）与
   `signal == null`（没证据）是两条不同的路，混用会把"说不清"当成"不是会员"。
4. `Number.isFinite(numeric) && numeric > 0` 同时排除 `NaN`、`Infinity` 与非正数；只写 `> 0`
   会让 `Infinity` 算成会员。
5. 到期时间有**秒/毫秒自动判定**（`< 1e10` 当秒）与 **2000-01-01 的下限**。低于下限不是
   "已过期"，而是"这个字段不算数" —— 差别在于前者会把会员判成非会员。
6. `Math.max(1, ...[])` 是 `1`：`vipType` 兜底成 1 而不是 0。
7. `negativeQuorum = min(2, max(1, probeCount))`：只有一支探测时，单支否定就算权威否定。
   这是刻意放宽，改成固定 2 会让"只配一支探测"的用户永远判不出非会员。
8. 到期了要**把肯定翻成否定并把类型清零**（`vipPositive = false; vipType = 0`），不是只标记
   "过期" —— 后续 `combine` 只看 `vipPositive`，不清零的话过期会员会被合成成有效会员。

**两处刻意偏差**（都写进模块头部）：

1. **无时区的日期串按 UTC 解释**。JS 按本地时区，结果随机器而变。真实接口的到期字段都是数字秒，
   这条只影响手写 payload。
2. **墙钟改成显式参数**（见上）。

**负向验证**：把 `negativeQuorum` 改成固定 2 之后，**5 条** `resolve` 用例立刻红并指名具体用例；
改回才绿。另外第一次跑回放时 `qqVipPayloadScopesForUin` 的数组用例失败 —— 因为 serde_json 里
数组不是对象，`if !value.is_object() { return }` 写在数组分支之前会把整枝漏掉。这个 bug 只在
"数组里找账号作用域"时出现，靠测试才暴露出来，两处遍历函数都改了顺序。

#### P2 进度（2026-11-25，第八刀：`spotify-partner`）

551 行 → `crates/mineradio-core/src/spotify_partner.rs`（1,787 行）+ 9 条单测 + 68 条回放。
§7.1.1 把它标成 **caution（readiness 40）**，实际不是算法难，而是**依赖全是注入的函数**：
`createSpotifyPartner({requestJson, getAccessToken, refreshAccessToken, log, warn})`。
`bridge` 只认"导出函数 + 普通 JSON 入参"，这种形状表达不了，所以录制器自己写。

| 项 | 落地 |
|---|---|
| 分层 | **纯映射**（`pick_picture` / `id_from_uri` / `plain_text` / `artist_rows` / `song_of` / `playlist_track_count` / `playlist_card` / `album_card` / `library_variables`）+ **传输抽象**（`Transport` / `Auth` trait，RPITIT）+ **通道**（`Partner<T, A>`） |
| 新文件 | `crates/mineradio-core/src/js.rs`：`js_number` / `js_string` / `js_truthy` / `num` 从 `qq_vip.rs` 搬出来共用（那边 `pub use` 保持公开路径不变，原有测试没改一行） |
| 用例 | **68 条**回放，覆盖 15 个能力 + 6 条纯函数单测缺口 |
| 常驻闸门 | `npm run spotifypartner:check`（已接进 CI 的 `test-node`） |
| 新依赖 | **零**（`regex` + `serde_json` + `futures-util` 都是已有的） |

**三个设计决定，每个都是被问题逼出来的：**

1. **`responses` 用字典不用队列。** `readAccount` 用 `Promise.all` 并发发
   `profileAttributes` 与 `product_state` 两个请求，谁先到传输层取决于微任务调度。按顺序录会在
   换机器时翻车，所以按 `pathfinder:<operationName>` / `spclient:<path>` 归组，同 key 多次调用
   按数组顺序消费。`requests` / `tokens` / `notes` 三项比较前**排序**，同样不把顺序当契约。
2. **`PartnerError` 多带 `statusCode` 与 `body`。** 一开始我把传输层失败包成
   `SPOTIFY_PARTNER_TRANSPORT` 并把状态码编进 `detail` 文本 —— 回放立刻有 2 条红。查原实现：
   `call()` **不包装** `requestJson` 的 reject，上层的 `classifySpotifyError` 正是靠 `err.statusCode`
   分 429 / 403 / 404。编进文本就再也解析不回来，所以错误结构扩字段、传输层错误原样透出
   （`code` 为空串，与 JS 一致）。
3. **`set_header` 的覆盖语义当前不可观测。** 见下面第二次负向验证。

**两次负向验证，一次有效一次无效：**

- ✅ 把 `pick_picture` 的 `width > best_width` 改成 `>=`（平局取后者）→ **3 条**立刻红，改回才绿。
- ❌ 把 `set_header` 改成"总是追加"（丢掉 `Object.assign` 的覆盖语义）→ **68 条全绿**。
  查清原因：默认头是 `Accept` / `Accept-Language` / `User-Agent`，而 `init.headers` 里唯一用到的
  `app-platform` 只出现在 `lyrics()`，`Content-Type` 与 `Authorization` 也都是新键 ——
  **没有任何调用点会覆盖已有键**。这不是测试失效，是分支真的走不到。处理方式：函数头写清
  "不可观测 + 保留是为了逐行对应"，另加一条直接调 `set_header` 的单测兜住语义。
  这条与 Cookie 那一刀的结论一模一样，以后遇到"注入后仍绿"先分这两种情况。

**九个照抄不能优化的点**（模块头部有完整版）：`!answer.data` 是 JS 真值（`{}` 为真）；
`following === true` 严格比较；`Object.assign` 的键序；空串 method / timeout 塌到默认；
401 重试只在"令牌不是显式给的"时发生；`playlistTrackCount` 五条候选路径；`Number(width) || 0`
让"没宽度"赢过"负宽度"；`new Set` 去重在校验前；`premium` 可能是 `undefined`（键整个不出现）。

**三处刻意偏差**：`slice` 按码点切（JS 会切出孤立代理）；`init.body` 的"字符串原样发"分支没有
调用点所以只有 JSON 变体；`offset` / `limit` 是 `i64`（JS 传 `undefined` 会让键消失）。

#### P2 进度（2026-11-25，第九刀：`qishui-auth-v6`）

610 行 → `crates/mineradio-core/src/qishui_auth.rs`（1,410 行）+ **38 条回放** + 11 条单测。
§7.1.1 标 **caution（readiness 38）**，但真正的难点不是"算法复杂"，而是**这个文件 80% 是
Electron API 调用**：开 `BrowserWindow`、挂 `session.webRequest` 四个钩子、往页面里
`executeJavaScript` 塞字符串、再起一个本地 http 服务器供页面加载资产。整块搬过去等于用 Rust
重写一遍 Electron，没有意义。

切法：先问"哪几件事没有窗口就做不到"，答案只有四件（起窗口等 `bdms`、在页面里发请求、弹窗
让用户二次验证、读/清分区 cookie），把这四件抽成 `AuthHost` trait；剩下全部搬进 Rust：

| 项 | 落地 |
|---|---|
| 搬进来 | 设备身份补齐规则、每个请求的查询串 / 表单体 / 头部（含 `x-ss-stub` 的 md5）、`a_bogus` 与 `msToken` 的事后校验、二维码应答解析与扫码地址拼装、2046 状态机、`qrGeneration` 代次守卫、cookie 域名过滤与落盘 |
| 留在宿主 | `AuthHost` 的 9 个方法（`initialize` / `request` / `second_verify` / `jar_cookies` / `clear_storage` / `render_qr` / `config` / `patch_config` / `hostname`）+ `last_passport_url`（签名证据） |
| 新依赖 | `md-5` 0.10（与 `sha2` 共用 digest 0.10）+ `url` 2（WHATWG 百分号编码，手写必错） |
| 常驻闸门 | `npm run qishuiauth:check`（已接进 CI 的 `test-node`） |

**录制器的难题：目标模块在纯 Node 下 `require` 不起来。** 顶层就 `require('electron')` 与
`require('qrcode')`。做法是接管 `Module._load` 换掉这两个，其余（`http` / `fs` / `crypto` / `os`）
用真的 —— 于是 `ensureIdentity`、`commonParams`、URL 与表单编码、`x-ss-stub`、2046 分支、
`persistSessionCookies` 全是**真代码**在跑，只有窗口、分区、页面、二维码绘制和随机源是桩。
另外模块在**加载时**就把 `{ BrowserWindow, app, session }` 解构走了，所以桩必须是长期门面 +
转发到"当前用例"，不能每轮换一个对象。

**三个坑，都是这次才踩到的：**

1. **窗口桩共用一个对象 → `isDestroyed()` 永远为真。** `clear()` 把窗口标记成 destroyed 之后，
   下一个用例的 `initialize()` 每次调用都重跑一遍（窗口开三次、`msToken` 重生成三次）。
   表现是某条用例莫名多出 2 条 `window:create` 日志。修法是每次 `BrowserWindow` 都造新对象。
2. **`randoms` 必须剔除宿主自有的那两次。** `bytes(18)` 是资产服务器路径令牌、`bytes(88)` 是
   `msToken`，二者都归宿主。不剔除的话"随机流必须一条不剩地用光"这条断言站不住（Rust 侧
   不消费它们）。剔掉之后，多消费/少消费都会立刻报错。
3. **签名注入是 `set` 不是 `append`。** 真实页面里 `bdms` 会**改写**查询串上的 `a_bogus` /
   `msToken`；桩如果往后追加，`searchParams.get('msToken')` 拿到的还是原来那个，
   "msToken 与运行时不一致"那条用例就永远绿。第一版就是这么写的，回放 38 条全绿才发现的。

**六处负向验证，全部变红**（这是本刀唯一敢说"证明过"的地方）：

| 注入 | 结果 |
|---|---|
| `x-ss-stub` 不再大写 | 红 **20 条**（所有 POST 用例的头部对不上） |
| 重发时 body 覆盖 biz_params（方向反了） | 红 **4 条**（含"撞上 token"那条） |
| 无条件写轮询日志 | 红 **3 条**（等待中 / status "1" / 空 token） |
| 去掉代次守卫 | 红（单测 `stale_poll_never_persists`） |
| 不再校验 `a_bogus` 长度 | 红 **4 条** ← **第一版是绿的**，见下 |
| 不再过滤 cookie 域名 | 红 **2 条** |

**那条"绿的"值得单独记一笔**：一开始只有一条用例踩 `a_bogus` 长度（43 位），但它同时把
`msToken` 写错了 —— `msToken` 那条判断先抛，长度校验成了死代码。补两条**只**踩一个条件的用例
（43 位 + 正确 msToken、空串 + 正确 msToken）之后才红。教训：**负向验证要"只改一个变量"**，
否则前一个条件会把后一个遮住。

还有一处是"录制覆盖不到"的私有分支：`buildCookieString` 的 `filter(name)`。本来以为空名字
只可能来自 cookie 罐（理论情况），写单测时发现 `" =orphan"` 这一段的等号在下标 1（前面有空格），
`index > 0` 成立 —— JS 会老老实实插一个空名字的键。所以它不是防御性代码，是**真实可达**的，
单测里直接把这个形状钉住了。

**JS 语义陷阱**（模块头有完整版）：`request_host` 是**双重编码**（`app%253A%252F%252F...`，
看着像 bug 但改掉就不一致）；`Number(error_code) === 0` 把 `"0"` / `""` / `null` 都算 0，
`undefined` 是 NaN；`verified.status !== true` 严格比较，`"true"` 算没通过；`{...body, ...bizParams}`
是 Object.assign 语义（换值保位置）；`String(indexUrl || '')` 让空串走到 `new URL('')` 的
`ERR_INVALID_URL`。

**三处刻意偏差**：并发 `initialize()` 不做 promise 去重（宿主必须幂等，桥接层对登录流程本就是
串行）；`disposeForQuit` 归窗口生命周期，不进这一层；二维码不逐像素比对（契约是"把这段文本画
出来"，不是"产出同样的 PNG 字节"）。

**这一刀之后 `qishui-auth-v6.js` 还剩什么**：`BrowserWindow` 创建与 `webPreferences`、
四个 `webRequest` 钩子、本地资产服务器（token 前缀 + 6 个资产的 MIME 表）、三个页面脚本
（`__qishuiRequest` / `__qishuiSecondVerify` / `__qishuiBrowserInfo`）、`disposeForQuit`。
全是 P4（原生窗口层）的活，`qishui-auth-v6/` 那 279 行渲染层按工具判定继续 keep-in-js。

#### P2 进度（2026-11-25，第十刀：`qishui-qr-login`）

190 行 → `crates/mineradio-core/src/qishui_qr_login.rs`（548 行）+ **39 条回放** + 6 条单测。
§7.1.1 标 ready（readiness 82），实际上它确实是这批里最干净的一格：没有网络、没有随机、
`auth` 本来就是构造参数注进来的。它做的只有三件事 —— 活动令牌、二维码代次、会话卡落盘。

| 项 | 落地 |
|---|---|
| 搬进来 | 默认值补齐、BOM 剥离、坏配置回落 + 警告、合并语义、落盘格式（`JSON.stringify(v, null, 2)`）、`createQrCode` / `checkQrConnect` / `getStatus` / `getCookie` / `clear` 五个能力 |
| 抽成接口 | `QrAuth`（出码 / 轮询 / 清分区，`qishui_auth::Runtime` 直接实现它）+ `QrConfigStore`（收发**明文**，加解密与临时文件归宿主） |
| 新依赖 | **零**（`regex` 已存在） |
| 常驻闸门 | `npm run qishuiqr:check`（已接进 CI 的 `test-node`） |
| 一处签名调整 | `QrLogin::new` 多收一个 `warn`：JS 的 `readConfig` 在**构造函数里**跑，"坏配置"那条警告只可能在构造期发出来，`with_warn` 那套来不及 |

**录制器只替换三样东西**：`auth`（本来就注入）、配置文件路径（固定成 `ztest/qishui-qr-config.json`）、
`os.hostname`（钉成 `RECORDER-PC`，否则 fixture 会带上本机机器名）。`credential-crypto` **没有换桩** ——
它没有 `safeStorage` 时自己就降级成明文，正好让落盘内容可读、可逐字节比对。

**三个坑：**

1. **`Object.keys` 的整数键序**：这个模块不涉及，但同一套 `preserve_order` 的假设在两处生效
   （配置合并时"同名键换值保位置"）。实测 fixture 里 `fileAfter` 的键序就是
   `deviceId → installId → verifyPortraitId → computerName → cookie → msToken`。
2. **`confirmed` 要塞进 `data` 里，不是顶层**：`{...result, data: {...data, confirmed}}` 我第一版
   写成了 `merged["confirmed"]`，13 条用例同时红，一眼就看出来了。
3. **上游调用序列不能用一个全局游标重放**：`checkAfterRefresh` 那条里，嵌套的 `getQrCode` 是在
   `checkQrConnect` **之后**才被请求的，单游标会拿错条目。改成按调用名分组后正常。

**六处负向验证，全部变红：**

| 注入 | 结果 |
|---|---|
| 去掉确认条件里的 `has_login_cookie` | 红 3 条（空 cookie / `xsessionid` / 值为空） |
| 轮询里不再比代次 | 红 1 条（`checkAfterRefresh`）← 只有它，因为 `checkAfterClear` 还叠了"活动令牌被清空"这一层 |
| 不再复用已确认的结果 | 红（第二次轮询会再打一次上游，脚本直接缺条目） |
| 登录 cookie 少认 `uid_tt_ss` | 红 2 条（含纯函数矩阵那条） |
| 令牌不做 `trim` | 红 3 条 |
| `error_code` 缺键当 0 | 红（单测）← 回放里每条都带 `error_code`，**这条只有单测能抓** |

最后一条值得记：`Number(undefined)` 是 `NaN`，写成"缺键算 0"会让"上游没给码"被误判成功。
录制覆盖不到（真实上游总会带这个字段），所以单测 `error_code_zero_needs_the_key_to_exist`
是唯一的守卫 —— 这类"当前路径走不到的分支"必须靠单测补，回放给不了。

**三处刻意偏差**：`QrLogin` 不保证 `Send`（`AuthHost` 的 async 方法本身没有 `Send` 约束，
硬加会在适配层炸掉；真要跨线程在 P3 桥接层包一层）；配置文件的加密完全不在这里；
`getStatus()` 的 `configFile` 由宿主给，不读 `__dirname`。

#### P2 进度（2026-11-26，第十一刀：`dj-analyzer` 的纯计算层）

864 行 → `crates/mineradio-core/src/dj_analyzer.rs`（1,510 行）+ **22 条回放** + 8 条单测
（原文件重构后 886 行）。

§7.1.1 对这一格标 caution，理由是它有一半是 `mpg123-decoder`（WASM）。所以**切成两刀**：
这一刀只搬「不碰解码器」的部分 —— 解码与 HTTP 留在第二刀，走 trait 注入，
只验「同样 PCM 喂进去得到的能量序列一致」（Rust 的 MP3 解码器不可能与 mpg123 逐字节相同）。

| 项 | 落地 |
|---|---|
| 搬进来 | `buildBeatMapFromLowEnergy`（onset 检测 / 候选合并 / 速度直方图 / 相位搜索 / 分段变速 / 网格生成）、`planPodcastDjRangeWindows`、`buildRangeBeatsFromMaps`、`createPcmEnergyTap`、`percentile` / `median` / `makeBiquad` / `runBiquad` |
| 没搬 | `decodePodcastDjEnergyRange` / `analyzePodcastDjStreamFull` 的 fetch 与 `MPEGDecoder` 调用；`analyzePodcastDjStream` 的三档分流 |
| 新依赖 | **零** |
| 常驻闸门 | `npm run dj:check`（已接进 CI 的 `test-node`） |
| 比对强度 | PCM → 能量 **逐比特**（比 `to_bits()`）；能量 → 拍点 **1e-9 相对容差**（`pow/sin/cos/atan2` 不可复现） |

**三处 JS 等价重构**（不做就没法单独录，行为不变，由回放兜底）：

| 位置 | 改动 |
|---|---|
| `analyzePodcastDjRangeSamples` | 采样窗口规划抽成 `planPodcastDjRangeWindows`；`sampleMaps` 之后的合成抽成 `buildRangeBeatsFromMaps`（函数体整段切出来，不手抄） |
| `decodePodcastDjEnergyRange` / `analyzePodcastDjStreamFull` | 两处**逐字相同**的 `initFilters` / `pushFrame` / `processDecoded` 合成 `createPcmEnergyTap`，顺带去掉了 30 行重复 |

**四个坑（都会让回放红，已做敏感性验证）：**

1. **`onset` 必须是 `Float32Array`**。JS 写 `onset[i] = 标量` 会先舍到 f32。改成 f64 后
   `beats[7].impact` 相对偏差 **2.4e-7** —— 比容差大两个数量级，一定红。这个数组本来只为
   省内存，"换成 f64 更准"是个陷阱。
2. **滑窗不是连续滑动**。主循环从 `f = winN + 4` 起跑，窗口初值是 `[0, winN)`，每轮减
   `onset[f - winN]` 加 `onset[f]` —— 第一次迭代后窗口是 `{0..winN-1} \ {4} ∪ {winN+4}`，
   跳过了 4 号元素。既有行为，改成连续后 `beats[21].impact` 偏 **0.54**。
3. **`cameraActive` 可能是 `null`**。JS 是 `a || b || (bestCand && c)`，`bestCand` 为 null 时
   第三项求值成 `null` 而不是 `false`。所以 `beats[i].primary` / `.camera` 是**三态**，
   Rust 侧必须是 `Option<bool>`；`cameraBeats` 的过滤也要用 `!= Some(false)` 而不是 truthy。
   写成 `false` 会让 3 条用例的 `primary` 与 `visualBeatCount` 一起错。
4. **分位数吃完整数组，`bandAt` 吃 `min(len)`**。`percentile(lowEnergy, ...)` 拿的是
   `lowEnergy` 全长，而 `bandAt` 的索引上界是 `min(low.len, hit.len) - 1`。改成切片后
   `debug.lowRef` 偏 **2.5e-3** —— 只有「low 比 hit 长 3 帧」那条能抓。

负向验证用一次性脚本做的：改 **JS 侧**的同一个变量、跑录制器的输入、算最大相对差异。
不改 Rust 是为了省掉每次半小时的编译 —— 差异远大于 1e-9 就足以证明 Rust 那边写错会红。

**第二刀的边界**：`PcmEnergy` 已经与解码器无关（收 `&[f64]` 声道数据），
第二刀只需要一个 `decode_frames(bytes) -> (samplesDecoded, sampleRate, left, right)` 的 trait，
再加上 fetch / Range / 三档分流的编排。`plan_intro_trim` 也在这一刀，但只有单测
（它内联在 `analyzePodcastDjIntro` 里，抽出来会牵动 `introSec` 的 clamp 顺序，不值得）。

#### P2 进度（2026-11-26，第十二刀：`dj-analyzer` 的编排层）

`crates/mineradio-core/src/dj_pipeline.rs`（约 700 行）+ **15 条回放** + 7 条单测。
fixture 与第十一刀共用（`dj-analyzer-cases.jsonl`，37 条里 15 条属编排层）。

| 项 | 落地 |
|---|---|
| 搬进来 | `decodePodcastDjEnergyRange`、`analyzePodcastDjIntro`、`analyzePodcastDjStreamFull`、`analyzePodcastDjRangeSamples`、`analyzePodcastDjStream`（三档分流） |
| 外部依赖 | 两个 trait：`AudioIo`（`head_content_length` / `fetch`）、`DecoderProvider` + `MpegDecoder`（`decode(&[u8])`，空切片就是「挤尾部残留」那次调用） |
| 解析器 | `analyzed_at` 由调用方给；`warn` 走 `&mut dyn FnMut(&str)`（JS 里是 `console.warn`） |
| 新依赖 | **零** |
| 常驻闸门 | 复用 `npm run dj:check`（同一份 fixture，多出的行由 `fn` 字段分流） |
| 比对强度 | 1e-9 相对容差；**另外逐条比请求序列**（method + Range 头）与 warn 文案 |

**两处 JS 改动**（都保默认行为）：

1. 抽出 `DEFAULT_IO = { fetch, openDecoder }`，五个 async 函数多接一个**可选**尾参 `io`。
   生产调用点不传，走的就是真 `fetch` 与真 `MPEGDecoder`。不这么做的话录制器没法把
   同一串 PCM 灌进三档分流里（`await import('mpg123-decoder')` 走 ESM loader，`Module._load`
   拦不住，也懒得改源码去塞环境变量）。
2. 导出 `analyzePodcastDjRangeSamples` / `analyzePodcastDjStreamFull`，只为录制器直调。

**四个坑：**

1. **两处 fetch 的错误文案不同**。Range 路径是「非 2xx 且非 206 → `Audio fetch failed: <status>`」，
   然后「没有 body → `Audio response has no body`」；整段路径是「`!ok || !body` → 都报
   `Audio fetch failed: <status>`」，无 body 也走这条。合并成一条会让 `#29` 用例红。
2. **206 只在 Range 路径合法**。整段路径 `resp.ok` 不含 206 之外的判断，只是 `!ok` ——
   但 206 是 ok 的，所以两边实际都能过 206，差别只在「非 ok 且等于 206」这个组合不存在。
   真正要钉的是 Range 路径**允许** 206 而 `!ok` 分支不能误伤它。
3. **`Number(opts.introSec) || 180` 不是「夹到 90」**。`introSec: 0` / `NaN` 会退回 180，
   而不是被 `clampRange(..., 90, 240)` 拉成 90。Rust 侧先做 `filter(|v| v != 0.0)` 再 clamp。
4. **`BeatMap` 的末尾键序要看有没有 debug**。正常结果是
   `… analyzedAt, debug, partial, partialUntilSec, fullDuration, decode`；空结果没有 debug 键，
   JS 的 `map.debug = Object.assign({}, {}, {...})` 会在**最末尾**新建一个。所以
   `BeatMap` 加了有序的 `extra: Vec<(String, Value)>`，空结果时 debug 也走 extra 而不是字段。

**三处负向验证**（改 Rust 侧，增量编译几秒）：

| 注入 | 结果 |
|---|---|
| 三档下界 `3300` → `4000` | `#27`（3400 秒）红：`result.debug` 键序不一致 —— 这条用例就是为了这个边界补的 |
| 整段循环的 `chunks += 1` 换成 `+= 100000` | `#23` 红：`result.decode.chunks` 差 1e7 |
| intro 的 debug 一律塞 `extra` | `#33` 红：`result` 键序不一致 |

空块计数的覆盖缺口补成了单测 `empty_chunks_are_not_counted_in_either_path`：
两条路径各有一份 `chunks++`，而 fixture 里 range 那条是空结果（`debug` 里才带 decode 统计，
空结果没有 debug），光靠回放抓不到。

---

#### P2 进度（2026-11-27，第十三刀：`dj-worker` 与 `dj-analyzer-host`）

两个文件合为一刀：`crates/mineradio-core/src/dj_worker.rs`（506 行，含 11 条单测）+
回放测试 200 行 + **32 条回放**。fixture 独立（`dj-worker-cases.jsonl`，11 KB）。

| 项 | 落地 |
|---|---|
| 搬进来 | 线协议（`{id, fn, audioUrl, opts}` → `{id, ok, result\|error}`）、fn 名映射、URL 校验、opts 归一、`String(err)` 的四种形态、reply 键序、串行闸、降级状态机 |
| **不搬** | `utilityProcess` 的 fork / exit / kill / 超时杀进程。Tauri 里分析直接跑在 tokio 上，进程隔离由应用本身提供。只保留三个策略常量（`MAX_START_FAILURES` / `REQUEST_TIMEOUT` / 三个错误码）供 P3 桥接层复用 |
| 外部依赖 | `Analyzer` trait（生产实现 `PipelineAnalyzer` 转给 `dj_pipeline`）。JS 侧本来就是 `impl = analyzer \|\| loadAnalyzer()`，注入点对得上 |
| 串行 | `SerialGate`（`tokio::sync::Mutex`）。选它是因为等待队列是 FIFO 的 —— 先 submit 的先开跑；`std::sync::Mutex` 持锁跨 await 会死锁 |
| 新依赖 | **零**（`tokio::sync` 已由 workspace 的 feature 并集提供） |
| 常驻闸门 | `npm run djworker:check`，已进 CI 的 `test-node` 作业 |

**三处 JS 边角：**

1. **`String(msg && msg.fn)` 有三个结果**。`msg === null` 时短路成 `null`；对象没有 `fn` 键是
   `undefined`；非对象一律 `undefined`，除非 `msg` 自己 falsy（`msg === 0` 时得到 `"0"`）。
   所以 `fn` 缺失与 `fn: null` 报的是**两个不同文案**（`#11` / `#10`）。
2. **`typeof [] === 'object'`**。`opts: [1,2]` 会原样交给分析函数，而 `null` / `0` / `''` 是 falsy，
   换成 `{}`。回放 `#7` 钉住了数组原样透传。
3. **`String(err)` 不是 `err.message`**。`(err && err.message) || String(err)`：字符串原样、
   对象是 `[object Object]`、`null` 是 `"null"`、`42` 是 `"42"`。四种都在 fixture 里。

**一处只有单测能抓的**：`undefined` 的 `id`。JS 的 postMessage 走结构化克隆，`{id: undefined}`
会**保留这个键**；到 JSON 里才消失。Rust 侧用 `Option<Value>` 表示「不必写这个键」，
两种表示在收端等价（`pending.get(undefined)` 一样找不到）。回放比的是 JSON，看不出差别，
所以 `reply_key_order_matches_the_js_literals` 直接断言序列化后的字节。

**录制器的两个坑：**

1. `startWorker()` 只认 `process.parentPort`，投递形状是 `{ data: msg }`（Electron 的
   MessageEvent）。假 port 必须按这个包一层，否则 `event && event.data` 取到 undefined。
2. `throwAt` 最初按 `replies.length` 判定，结果**抛掉的那次不 push、计数不动**，从第二条起
   每条都抛。改成按「第几次投递」计数（`sent++`）才对。

**负向验证**（改 Rust 侧，增量编译约 19 分钟一轮，两批各注入两处）：

| 注入 | 结果 |
|---|---|
| `fn_display` 的 `Value::Null` 分支改成 `"undefined"` | `#32` 红：回复文案变成 `Unknown analyze fn: undefined` |
| `normalize_opts` 把数组也换成 `{}` | `#7` 红：`calls[0]` 的 `opts` 从 `[1,2]` 变 `{}`，`optsType` 从 `array` 变 `object` |
| 把 URL 校验提到 `fn` 校验之前 | `#12` / `#32` 红：`msg = null` 报成 `Invalid audio url`，说明这两条钉的其实是**顺序** |
| 去掉 `SerialGate` 的锁 | `#27` 红：`overlaps != 0`（`call` 里的 `yield_now` 让出执行权时，第二个任务挤了进来） |

前两条在同一批里注入，能被各自的用例分别抓到；后两条也是。四轮里没有出现「注入了却不红」的情况。

---

#### P2 进度（2026-11-28，第十四刀：`apple-music-api`）

`crates/mineradio-core/src/apple_music_api.rs` + 回放测试 + **66 条回放**（10 条单测在模块内）。
fixture 独立（`apple-music-api-cases.jsonl`，66 条 / 72 KB）。

| 项 | 落地 |
|---|---|
| 搬进来 | `handleAppleMusicSearch` / `Playlists` / `PlaylistTracks` / `PlaylistCounts` / `Lyric`，外加 `mapAppleMusicSong` / `mapAppleMusicPlaylist` / `dedupeAppleMusicSongs` / `appleMusicArtwork` |
| 外部依赖 | 两个 trait：`Requester`（`available()` / `request(op, args, budget)`）、`Clock`（`now_ms()`）。`NoRequester` 对应 JS 里 `requester === undefined` 那一态 |
| 缓存 | 歌单缓存挂在 API 实例上（换 requester = 换实例 = 作废）；歌词缓存是 `Arc<Mutex<LyricCache>>`，可跨实例共享（JS 那边本来就不看 requester） |
| 新依赖 | **零** —— 歌词转换直接调 `apple_music_lyrics` 已有的 `convert_apple_music_ttml_to_lyric`，不重复实现 |
| 常驻闸门 | `npm run amapi:check`，已进 CI 的 `test-node` 作业 |
| 比对强度 | JSON 逐字节（含键序）+ 每个 requester 的 `(op, args)` 序列 + 每次读时钟的值 |

**五处 JS 边角：**

1. **抛异常的去向不同**。`search` / `playlists` / `playlistTracks` 里 `await requester(...)` 没有
   try/catch，异常**穿出整个 handler**；`playlistCounts` 与 `lyric` 各自吞掉。所以前三个返回
   `Result<Value, String>`、后两个返回 `Value`。`#26` 钉的就是这条。
2. **`Number.isFinite` 不转类型**。`durationInMillis: "230000"` 是字符串 → `0`；
   `nextOffset: "40"` 也落到 `offset + items.length`。只有 JSON 数字才认。
3. **`Math.max(400, ...)` 会超总预算**。曲目数的预算见底（`deadline - now` 只剩 100 ms）时
   仍然发一个 400 ms 的请求，所以「总预算 2 秒」是软约束。`#53` 钉住的是实际循环次数。
4. **歌单缓存的注释是错的**。JS 上方写「20 秒内直接复用同一个 requester + 同一页」，常量是
   `APPLE_MUSIC_PLAYLISTS_CACHE_TTL_MS = 120000` —— 2 分钟。以常量为准。
5. **`artists` 数组非空但每项都没名字时，不回退到 `artistName`**。回退只发生在数组**为空**时，
   所以 `artist` 有值而 `artists` 是 `[]` 是合法组合。`#11` 钉住。

**录制器的两个坑：**

1. **全局 `Date.now` 只能串行**。并行跑用例会互相覆盖恢复，改成 `for ... await`。
2. **`hang` 用例会让进程提前退出**。handler 的 `Promise.race` 计时器带 `unref()`（生产代码怕它
   拖住退出），脚本里没有别的活动句柄，事件循环一空就结束 —— fixture 根本没写出去，而旧文件
   还在，看起来像「每次都失败」。`main()` 里挂一个 `setInterval` 保活才跑得完。

**时钟是「按次读」不是「按时间」**：`ScriptedClock` 按 fixture 记下的序列逐次吐值，读的次数与
JS 不一致就会错位 → 结果不同 → 红。TTL 判断与预算计算都被它间接钉住，代价是录的时候必须让
`Date.now` 每读一次就记一次（连续相同的读数压缩成一个，因为回放游标走到底就停在末值）。

**为什么没把 `appleMusicText` 单独导出来录**：它是 `mapAppleMusicSong` 的内部依赖，
`slice(0, limit)` 的行为通过各个 `map` 用例的字段长度覆盖；单独录反而要再造一套参数。

---

#### P2 进度（2026-11-28，第十五刀：`spotify-cdp` 的表达式与比对层）

`server/spotify-cdp.js` 692 行里九成是传输（`fetch /json/list` → WebSocket → pending 表）和
时间驱动的编排（等页面就绪、点搜索、轮询确认），那部分留给下一刀。这一刀搬的是**两边都不依赖
网络**的那一层：注入到客户端里执行的 JS 源码，以及"客户端现在放的是不是这一首"。

`crates/mineradio-core/src/spotify_cdp.rs` + 回放测试 + **62 条回放**（9 条单测在模块内）。
fixture 独立（`spotify-cdp-cases.jsonl`，55 KB）。

| 项 | 落地 |
|---|---|
| 搬进来 | `STATE_EXPRESSION`、`commandExpression`、`pickRowExpression`、`bridgeCallExpression`、`normalizeTrackKey`、`trackMatches`、`Object.assign({ name }, payload)` |
| 外部依赖 | **零** —— 这一层没有时钟也没有网络，入参出参全是纯值 |
| 新依赖 | **零**（`regex` 已在）；另给 `js.rs` 补了 `js_stringify`（`JSON.stringify` 的等价物） |
| 常驻闸门 | `npm run spotifycdp:check`，已进 CI 的 `test-node` 作业 |
| 比对强度 | 表达式**逐字节**（26 行的状态表达式也整段比）；清洗与比对看结果值 |

**为什么整段比而不是只比结构**：这几段字符串要 `Runtime.evaluate` 到 Spotify 客户端里执行。
少一个转义、把 `\"` 写成 `"`，客户端那边就是语法错误或者选择器选不中 —— 本地 `cargo test`
全绿也看不出来。所以 fixture 存的是**整段源码**，比的是字节。

**四处 JS 边角：**

1. **`commandExpression(name, payload)` 的 `name` 是死参数**。真正的名字从 `p.name` 读，
   而 `p` 是调用方 `Object.assign({ name }, payload)` 之后的合并对象。所以 Rust 侧只接
   `payload`，合并交给 `command_payload(name, payload)`。
2. **`typeof [] === 'object'`**：数组不会被换成 `{}`，而是原样 `JSON.stringify`；而
   `Object.assign({ name }, [7, 8])` 又会把它摊成 `"0"`/`"1"` 索引键。更阴的是**键序**：
   JS 枚举属性时数组下标键永远排在字符串键前面，所以序列化出来是
   `{"0":7,"1":8,"name":"Play"}`，不是 `name` 打头。`js_stringify` 得自己排（serde 只保插入序）。
3. **`\b` 的方言**：JS 的 `\b` 只认 ASCII 词字符。`Song - Live版` 里 JS 认为 `e` 与 `版`
   之间有词界（后缀能去掉），Rust 按 Unicode 判词界则认为没有。`regex` crate 又不支持断言
   （`(?!)` 直接报 "look-around is not supported"），只好展开成等价的
   `(?:\z|[^0-9A-Za-z_])`；回放里专门放了一条 `Live版` 盯着。
4. **`\s` 与 `trim()` 的字符集**：JS 的 `\s` 含 `U+FEFF`、不含 `U+0085`，Rust 正则的 `\s`
   正相反。`normalizeTrackKey` 里的 `\s+` 因此写死成显式字符类（`JS_WS`），收尾的 `trim()`
   用既有的 `is_js_whitespace`。

**`js_stringify` 的必要性**：两个表达式生成器把 payload 以 JSON 字面量嵌进源码，JS 那边是
`JSON.stringify`。`serde_json::to_string` 有两处不一样 —— `1.0` 写成 `"1.0"`（JS 是 `"1"`）、
`NaN`/`Infinity` 根本写不出来（JS 写 `null`）。键序靠工作区已开的 `preserve_order` 保持一致。

**JS 侧只动了可测性**：把 `bridgeCallExpression` 从闭包里提出来变成带 `nonce` 参数的纯函数
（实例内部保留同名包装、行为不变），并加进 `module.exports`。

---

#### P2 进度（2026-11-28，第十六刀：`spotify-cdp-bridge`）

`server/spotify-cdp-bridge.js` 243 行，只有一件事：按 nonce 拼出注入到客户端主世界的 IIFE。
它本来是 §7.1.1 排第二的单元（readiness 92），一直跳过的原因是"没有可录的输入"——
它的输入只有一个 nonce，输出是 200 行源码。

| 项 | 落地 |
|---|---|
| 搬进来 | `build_bridge_source(nonce)`，模板 `BRIDGE_LINES` 199 行 + 尾行 `})(<nonce JSON>)` |
| 外部依赖 | **零**（用 `js_stringify` 处理 nonce 的 JSON 转义） |
| 新依赖 | **零** |
| 行模板来源 | `ztest/gen-cdp-bridge.js` 从 JS 侧真实输出生成，**不手抄** |
| 常驻闸门 | `npm run cdpbridge:check`，已进 CI |
| 比对强度 | 整段源码逐字节（8 条：32-hex / 空 / 短 / 含引号 / 含反斜杠 / 含控制字符 / emoji / 静态样张） |

**为什么用生成器而不是手抄**：那 200 行里全是 `\\"`、`\\n`、`\\\\` 这种转义，手抄必然错一处，
而错的那一处正好是"本地编译全绿、注入到客户端里语法错误"。生成器的输入是
`buildBridgeSource('__NONCE__').split('\n')`，输出是 Rust raw string 字面量
（`r##"..."##`，因为行里含 `"`）。

**尾行必须拼而不是写死在模板里**：`secret = JSON.stringify(String(nonce || ''))`。
`nonce` 里有引号/反斜杠时，只有走 JSON 序列化才不会把 IIFE 的实参断开。

---

#### P2 进度（2026-11-28，第十七刀：`spotify-cdp` 的传输与编排层）

上一条刀搬了表达式与曲名比对，这一刀搬剩下那 400 行：`readState` 的三档兜底、
`command` 的桥→DOM、`playTrack` 的 ready→already→URI→DOM 搜索点击两轮确认、`status`、`setPort`。

`crates/mineradio-core/src/spotify_cdp_session.rs` + 回放测试 + **30 条回放**（7 条单测在模块内）。
fixture 独立（`spotify-cdp-session-cases.jsonl`，30 条 / 64 KB，第一行是表达式池）。

| 项 | 落地 |
|---|---|
| 三个注入 trait | `CdpSession`（`send` / `evaluate` / `close`）、`CdpTransport`（`open`）、`CdpHost`（`now_ms` / `nonce` / `log` / `sleep_ms`） |
| 为什么不用 `dyn` | `async fn` in trait 不是 object safe。`CdpTransport` 用关联类型 `type Session`，`SpotifyCdp<H, T>` 全泛型，省掉 `Pin<Box<dyn Future>>` 那一套样板 |
| 可变性 | 所有字段 `Cell` / `RefCell`，方法一律 `&self` —— 这样 `transport.open()` 与 `host.now_ms()` 能同时借用（JS 本来就没有借用检查这一层） |
| 新依赖 | **零** |
| 常驻闸门 | `npm run cdpsession:check`，已进 CI |
| 比对强度 | 返回值 `js_stringify` 逐字节（含键序）+ **每次 sleep 的毫秒按序** + 日志事件 + 会话内每一步的表达式原文与 send 参数 + 会话步骤必须正好用完 |

**时钟改成"虚拟的"而不是"按次读"**：`spotify-cdp.js` 里有 27 处 `Date.now()`。
上一刀（`apple-music-api`）用的是"每次读数都记进 fixture、回放按次消费"，那在这里既脆
（要对齐 27 处）又没收益 —— 真正有语义的是"等了多久"。所以 `CdpHost` 只有
`now_ms` / `sleep_ms`，回放时时钟由 `sleep` 与用例的 `@advance` 推进。
`@advance` 记在 `calls` 里（用例在两次调用之间推进时间，比如验证 700ms 缓存失效），
回放时在**同一位置**推进 —— 位置错了分支就会走歪。

**五处 JS 边角：**

1. **`readState` 的失败文案取最后一个**。API 失败、DOM 也失败时，报的是 DOM 的错；
   API 那个被 `failure` 覆盖掉。Rust 侧用 `_api_failure` 明确表达"丢弃"。
2. **`channel-miss` 只在错误变化时写**。轮询每 600ms 一次，同一个错误连报会把日志刷成噪声；
   `channel-ok` 也只在"之前记过 miss"时补一行。两条都是"状态迁移"日志，不是"每次调用"日志。
3. **`command-failed` 的键是 `命令|错误`**。用户在断连状态下连点暂停，只该出一行。
4. **`fast` 的成立条件**：`song.fast === true`（严格）+ 有 URI + `bridgeMode === 'api'`。
   首次接入即使传了 `fast` 也要等页面就绪，否则"还没起来"会被误判成"点播被拒"。
5. **URI 点播失败不改状态**。只往结果里写 `apiError`，`lastPlay` 记的是失败的那次；
   调用方（`server.js`）据此决定要不要换源。绝不假装播上了。

**`status()` 的 `available`** 是 `lastSuccessAt && now - lastSuccessAt < 15000` ——
`lastSuccessAt` 为 0（从没成功过）时是 `false`，别写成 `now - 0 < 15000`。

**回放踩到的两个坑：**

1. **`receivedAt` 对不上**。fixture 里是 `1700000000000`，Rust 侧是 `0` —— 录制器的虚拟时钟
   从 `BASE_MS` 起，测试的 `ScriptedHost` 从 0 起。修法是把基准时间放进 fixture 表头
   （`{"kind":"exprs","items":[...],"baseMs":1700000000000}`），测试读它初始化时钟。
2. **表达式池是必须的**。`STATE_EXPRESSION` 两 KB 一段，一条点播用例会问它二十次；
   不池化的话单条 fixture 就上百 KB。池化后 30 条总共 64 KB，且步骤里存的是池下标，
   比对时仍与池里的原文逐字节比。

---

#### P2 进度（2026-11-29，第十八刀：`qishui-client-bridge` 的纯逻辑层）

这个单元原来标的是 **blocked**（字符串下标 10 处 + 正则方言 3 处 + 动态代码 1 处）。
实际读下来，它 689 行里真正"搬不动"的只有三样东西：`require(bdms.node)` 加载原生模块、
`childProcess.spawn` 拉起客户端、以及真实的 `fs` 读写。**其余全是纯函数**。

`crates/mineradio-core/src/qishui_client_bridge.rs`（~600 行，24 条单测）+
`tests/qishui_bridge_recorded.rs` + **63 条回放** + `scripts/record-qishui-bridge.js`。
新依赖一个：`sha1`（缓存目录名是 `sha1(安装路径).slice(0, 12)`，与 `md-5` 共用 digest 0.10）。

| 项 | 落地 |
|---|---|
| 抽象 | `DirLister` trait：只回答"这个目录里有什么"。搬过来的函数全都不碰 `std::fs` |
| 为什么这样切 | 路径分隔符的方言（Windows `\` vs POSIX `/`）留在宿主；`DirEntry.path` 由宿主拼好，这一层只当不透明字符串往下传 |
| 搬过来的 | `normalizeText` / `isUsableDeviceId` / `cacheDirFor` / `buildHeaderLinePayload` / `parseHeaderLinePayload` / `findNativeModuleDir` / `nativeFilesIn` / `findClientExecutable` |
| 留在宿主 | `require()` 加载 `.node`、`spawn`、真实 `fs.statSync` / `copyFileSync`、`normalizeBinding`（它要调 `loaded()`，属于动态代码） |
| 常驻闸门 | `npm run qishuibridge:check`，已进 CI |
| 跨平台 | 回放只比字符串，不碰磁盘 —— 换台机器（甚至换平台）结果一样 |

**六处 JS 边角：**

1. **`String.prototype.trim()` 不是 `str::trim()`**。Rust 按 Unicode `White_Space` 判空白，
   那个集合含 `U+0085`（NEL）而 JS 的 `WhiteSpace` 生产式不含；反过来 `U+FEFF` 只在 JS
   侧算空白。所以 `"\u{85}abc"` 在 JS 里原样保留 NEL，Rust 会削掉。已经在 `js.rs` 里提出
   `js_trim`（复用 `is_js_whitespace`），这是第二个模块需要它了。
2. **`Object.keys` 的枚举序与插入序无关**。`"12345"` 这种纯数字的**头名**会被排到最前，
   哪怕它是最后插入的。`buildHeaderLinePayload` 的输出字节序、`parseHeaderLinePayload`
   的返回对象都受影响。`js.rs` 里补了 `js_object_keys`（复用 `array_index_key`）。
3. **`String(headers[name]) !== ''` 只看字符串化结果**：`0` 与 `false` 是"有值"，
   会输出 `"0"` / `"false"`；只有 `null` / `undefined` / `''` 被丢掉。
4. **`text == null ? '' : String(text)`**（不是 `||`）：传 `0` 会变成 `"0"`。
5. **`findNativeModuleDir` 的 `visited` 在深度检查之前递增**，所以超深目录也占配额；
   内层 `break` 只跳出 `for`，靠外层 `visited < MAX` 收尾。
6. **`nativeFilesIn` 先判限额再累加**：第 25 个文件不入列，但已收下的 24 个不回退。
   `.exe` 过滤是"包含即排除"，所以 `Setup.exe`（大写 S）也被 `setup` 命中。

**录制器的做法**：在 `<tmp>/mineradio-qishui-bridge-fixture` 下**建一棵真实的目录树**
（bdms.node 在根 / 在两层 / 大写 / 只差一个字母 / 超过深度上限 / 30 个文件 / 64 MiB 稀疏文件 /
混着卸载器的客户端目录 / `.app` 包），然后调 JS 侧真实函数 —— 录的是真实代码路径，不是模拟。
输出前把临时目录前缀换成 `{{ROOT}}` 占位符，Rust 侧换成一个虚拟根，所以 fixture 跨机器一致。
`QISHUI_NATIVE_CACHE_DIR` 必须**在 `require` 之前**设好：`CACHE_ROOT` 是模块加载时求值的，
晚一步就会把录制者的用户目录写进 fixture。

**变异测试抓到了一个用例缺陷（这次最值得记的事）**：把 `pop_front` 改成 `pop_back`
（BFS → DFS）时，回放**没红**。原因是"广度优先"那条用例里，深路径的目录名是 `a`、
浅路径是 `top`，`readdirSync` 按字典序给出 `[a, top]` —— 浅路径反而**最后**入队，
于是 LIFO 恰好也先弹出它，两种遍历同结果。把深路径改成 `zzz/yyy/xxx`、浅路径改成 `aaa`
之后，BFS 命中 `bfs\aaa`、DFS 命中 `bfs\zzz\yyy\xxx`，变异立刻变红。
**结论**：变异测试不只在验证实现，它还在验证用例本身有没有区分力。

另一个变异（`js_trim` → `str::trim()`）当场变红，报的是 `text / trim 掉 U+FEFF` 那条。

---

#### P2 进度（2026-11-29，第十九刀：`qishui-client-bridge` 的宿主 IO 与状态机层）

第十八刀把纯函数剥完之后，剩下的 300 多行全是"碰系统"的：扫候选安装目录、把原生库复制到
缓存目录、读写设备号与授权记录、`spawn` 客户端、`require` 那个 `.node`。看着像薄壳，
但用户真正会撞上的问题全在这一层 —— **7 种 reason 的区分**（`disabled` / `client_not_found` /
`native_module_missing` / `binding_unsupported` / `native_load_failed` / `native_init_failed` /
`signer_unavailable`）、**失败也会被缓存**、**授权记录会自己失效**、以及 `sign` 的降级顺序
（`client_not_authorized` ≠ `signer_unavailable`，前者是没授权，后者是授权了但模块坏了）。

`crates/mineradio-core/src/qishui_client_state.rs`（~700 行）+ `tests/qishui_state_recorded.rs`
（5 条测试）+ **28 个场景回放** + `scripts/record-qishui-state.js`。**零新依赖**。

| 项 | 落地 |
|---|---|
| 抽象 | `BridgeHost: DirLister`，18 个方法，每个对着 JS 里一处具体调用（`statSync` / `mkdirSync` / `copyFileSync` / `chmodSync` / `rmSync` / `readFileSync` / `writeFileSync` / `randomInt` / `spawn` / `require` / `init` / `generateHttpSignatureHeaders`） |
| 主体 | `QishuiClientBridge<H>`，状态全在 `RefCell` / `Cell` 里，方法一律 `&self`（JS 没有借用检查这一层） |
| 为什么不用 `dyn` | 与 `CdpHost` / `DirLister` 一致：泛型单态化，回放时换实现不需要 trait 对象 |
| 覆盖 | 28 个场景：装好/未装/禁用/形状不支持/工厂函数/require 抛错/缺 node/模块被移走/记录指向不存在的目录/首次授权/拒绝拉起/拉起失败/init 失败/空签名/签名抛错/空 URL/7 种设备号路径/环境变量覆盖/浅扫/缓存命中/reset/撤销/macOS/Linux |
| 常驻闸门 | `npm run qishuistate:check`，已进 CI |

**录制器怎么让"碰系统"的代码变得可回放**：用 `new Function` 把源码包起来，把
`require` / `process` / `Buffer` / `setTimeout` / `Date` 当参数注入（源码里没有一处
`globalThis`，所以注入是完整的），`require('fs')` 返回一台内存文件系统。**录的是真实源码
路径**，不是照抄一份逻辑。两个注意点：

- `os` **不能**当参数名 —— 源码顶部有 `const os = require('os')`，同一个函数作用域里
  形参与 `const` 同名会 `SyntaxError`。`os` 只能从假 `require` 里给。
- darwin / linux 场景注入 `path.posix`，win32 注入 `path.win32`。否则源码里写死的
  `/Applications` 在 win32 的 `path.join` 下会变成 `\Applications`，再被 `path.resolve`
  补上录制机的盘符 —— 那既不是 macOS 的样子，回放侧也没法在不碰真盘的前提下复现。

**五处只有读源码才看得见的边角（改之前先读）：**

1. **总开关是 `process.env.QISHUI_CLIENT_BRIDGE !== '0'`**，不是某个可传的 option。
   `head.enabled` 只是录制器的写法糖，最终落成 env。Rust 侧 `bridge_enabled()` 照这个判。
2. **`readOrCreateDeviceId` 的 try 范围**：`readFileSync` 抛错（文件不存在）会中断整个
   `try`，所以**不会顺手把首选值写进文件**；只有"读到了但内容不同"才写。这条在真实使用中
   看不出来（下次还走同一分支），但回放能看见 —— 有一条专门的用例钉住它。
3. **`status` 对象是共享引用的**：`ensureSigner` 里 init 失败会**改**缓存里的那个 status
   （`available=false` / `ready=false` / `reason='native_init_failed'`），之后 `getStatus()`
   必须能看到改后的值。JS 靠对象别名，Rust 靠 `RefCell<Option<Probe>>`。
4. **`launchClient` 的 400ms 是假的**：`spawn` 成功后挂个定时器就当成功（客户端是否真起来
   由用户判断）。所以 `BridgeHost::launch` 同步返回"spawn 有没有抛错"即可。差别只在
   "spawn 后立刻 error 事件"：JS 要等事件，同步实现当场返回失败 —— 更严格，不影响成功路径。
5. **`path.join` 的中间值不必逐字一致**：所有候选路径都要先过 `existingDirectory` 才可能
   进结果，结果里存的是 resolve 之后的规范值。所以回放侧按归一化后的键查表即可，
   但 **`cacheDirFor` 的 sha1 输入必须是规范值** —— 差一个分隔符就换缓存目录。

**三个变异全部变红**（这条用例集有区分力）：

| 变异 | 结果 |
|---|---|
| `if cached.ready \|\| !cached.available` → `if cached.ready` | 单测「失败必须被缓存」+ 回放同时红 |
| 未授权时返回 `signer_unavailable` 而不是 `client_not_authorized` | 「win32 未安装」第 4 步红 |
| 设备号文件不存在时也补写首选值 | 「装好 + 已授权」第 5 步 `files` 红 |

---

#### P2 进度（2026-11-29，第二十刀：`kugou-api` 的凭据 / 签名 / 响应解析层）

`server/kugou-api.js` 2,276 行，计划里标的是 caution（签名/加密密集）。读下来真正
不能搬的只有两样：`http`/`https` 的请求，和模块级的 TTL 缓存（有状态、跟宿主生命周期绑）。
其余大头是纯函数，这一刀先搬**跟"谁在请求"有关**的那一半 —— 之后还剩会员判定
（`normalizeKugouVipPayloadV2` 那条 500 行的链路）与网关编排两层。

`crates/mineradio-core/src/kugou_credentials.rs`（约 900 行，8 条单测）+
`tests/kugou_credentials_recorded.rs` + **122 条回放** + `scripts/record-kugou-credentials.js`。
**零新依赖**（`md-5` 上一批已有）。

| 项 | 落地 |
|---|---|
| 搬进来的 | cookie 三种形状的规范化与解析、`KuGoo` 复合串、`extractKugouAuth` 与会员信号扫描、两套 md5 签名契约、`signKey` / `kg_mid` / `kgcloud`、显示文本清洗、播放地址挑选、受限分类、列表 id |
| 留在宿主 | `requestText` / `requestJson` 与所有 `handle*`；TTL 缓存（`createKugouTtlCache`） |
| 时钟与随机 | 需要"现在"的地方把时间当参数传；`createKugouMid` 额外收一个随机数 —— 这一层不许自己取随机源 |
| 常驻闸门 | `npm run kugoucreds:check`，已进 CI |

**录制器怎么录到没导出的函数**：把 `server/kugou-api.js` 的源码**原样**写进 tmpdir 的
临时文件，末尾追加一行 `module.exports.__probe = { … }`，再 `require` 那个临时文件。
源码里没有相对 `require`，临时文件放哪都能加载；录的仍然是真实源码路径。
`createKugouMid` 读 `Date.now()` 与 `Math.random()`，所以在**顶层那些立即求值的用例之前**
就把两个全局钉住 —— 放文件末尾改就晚了（第一版就是这么错的）。

**九处只有读源码才看得见的边角：**

1. **`parseCookieString` 不做规范化**。它一进来就是 `String(cookie || '')`，所以传对象
   得到的是 `"[object Object]"`，一个键都拆不出来。先规范化再拆的是 `kugouCookieObject`。
   第一版把两步合并成一个函数，回放里"对象输入先规范化"那条当场变红。
2. **`[obj, kugoo].some(kugouObjectHasMembershipSignal)` 的第二个实参是下标**。
   `some` 会把 index 传进去，于是 `allowWebSignals === true` 永远不成立 —— `role` /
   `producttype` 这些 web 信号在 `extractKugouAuth` 里**不参与**判定。Rust 侧显式传
   `false` 并加了单测，免得以后有人"顺手修好"它。
3. **两套签名契约别搞混**：安卓版对对象值走 `JSON.stringify`（`typeof null === 'object'`，
   所以 `null` 变字面量 `null`），H5 版一律 `ToString`（对象退化成 `[object Object]`）。
   参数都按键名排序，前后各夹一次不同的盐。
4. **`decodeKugouDisplayText` 有 CJK 守卫**：串里已经有 `[\u3400-\u9fff]` 时**不解**百分号。
   否则歌名里的 `%xx` 会被 `decodeURIComponent` 吃掉（`中文 %20 x` 会变成 `中文   x`）。
5. **`%uXXXX` 里的代理项录不进来**。JS 的 `String.fromCharCode(0xD800)` 产出孤立代理项，
   `JSON.stringify` 能写、`serde_json` 拒收（`lone leading surrogate`）。录制器现在写盘前
   直接报错，Rust 侧约定**保持原文**（不换成 U+FFFD、也不拼成真字符，两者都会改变长度）。
6. **`buildKugouRequestCookie` 是先拼再拆**：`parts.join('; ').split(';')` 合并一遍，
   键序取**首次出现的位置**、值取**最后一次**。所以 `a=1; a=2` 出来是 `a=2` 且仍排第一。
7. **`resolveKugouAlbumAudioId` 先 trim 再判 `/^\d+$/`**：`" 123 "` 能过，`"1e3"` 不行，
   转出来是 `Number(text)` 而不是整数解析。
8. **`parseKugouListId` 有两条路**：先按 `_` 拆（长度 ≥ 5 且第 4 段非空），不中才落到
   `collection_\d+_\d+_(\d+)_\d+` —— 那个正则**不锚定开头**，所以 `xxcollection_1_2_3_4` 也中。
9. **`upstreamCode` 在 `code === 0` 时不存在**：JS 写的是 `code || undefined`，
   `JSON.stringify` 会把这个键整个丢掉。Rust 侧同样不插这个键，比对才逐字节一致。

**变异三处全红**（用例集有区分力）：

| 变异 | 结果 |
|---|---|
| 去掉"已含汉字就不解百分号"的守卫 | `display / 已含汉字时不解百分号` 红 |
| 安卓签名里对象值也走 `ToString` | `sig-android / 对象值走 JSON.stringify` 红 |
| 付费文案忽略 `playbackReady` | `restriction / 付费文案：未登录` 红 |

---

#### P2 进度（2026-11-29，第二十一刀：`kugou-api` 的会员判定 / 权益 / 音质层）

`crates/mineradio-core/src/kugou_membership.rs`（约 1,060 行，7 条单测）+
`tests/kugou_membership_recorded.rs`（4 条测试）+ **113 条回放** +
`scripts/record-kugou-membership.js`。**零新依赖**（`sha2` 早就有）。

| 项 | 落地 |
|---|---|
| 搬进来的 | `kugouTimeState` / `kugouNumberFieldState` / `kugouMembershipRecordState` / `collectKugouVipObjects` / `normalizeKugouVipPayloadV2` / `kugouMembershipRights` / `kugouEffectiveQuality` / 音质三函数 / `kugouPlaybackParamsRequireVip` / 两个缓存键 / `stabilizeKugouVipProbe` / `attachKugouPlaybackStatus` |
| 留在宿主 | `handleKugou*`、`requestText` / `requestJson`、`kugouSongUrlCache` / `kugouSearchCache` 的 TTL |
| 有状态的部分 | `kugouVerifiedVipHistory` 抽成 [`VipHistoryStore`]，默认实现 [`InMemoryVipHistory`]（保插入序的 `Vec`，上限 24） |
| 时钟 | 一律 `now_ms` 参数；`stabilizeKugouVipProbe` 的 `Number(now) \|\| Date.now()` 语义由调用方决定 |
| 常驻闸门 | `npm run kugoumembership:check`，已进 CI |

**录制器的两个前置钉子**：`Date.now` 与 `TZ=UTC`。前者不钉住，"未来/过去"会随录制时刻漂；
后者不钉住，`Date.parse('2026-01-02T03:04')` 在不同机器上算出不同毫秒数（V8 对无时区的
ISO date-time 按**本地时区**解释）。

🔴 **`module.exports.__probe` 要拿 `require(temp).__probe`，不是 `require(temp)`**：
源码自己的 `module.exports = {…}` 只导了一部分，整体拿不到这些内部函数。

**五处只有读源码才看得见的边角：**

1. **`kugouTimeState` 一次调用只取一次钟**：`nowSec` / `nowMs` 在函数开头算好，之后每个字段
   复用。写成"每字段读一次"会在跨秒边界上与 JS 分叉。
2. **`kugouNumberFieldState` 把数组当对象**（`typeof [] === 'object'`），所以 `arr['0']`
   要能取到 —— serde_json 的 `get(&str)` 对数组返回 `None`，得单独按索引取。
   这与 `kugouObjectUserId` 明确排除数组的写法**相反**，两处都照抄。
3. **`kugouEffectiveQuality` 不看 `canPlayMusicPackageTracks`**：只有音乐包的用户拿到的仍是
   `standard`。变异验证里专门有一条钉它，别"顺手修好"。
4. **`attachKugouPlaybackStatus` 的五个字段是原样透传**：`vipType` / `svipType` / `vipLevel` /
   `isVip` / `isSvip` 直接取自 `vip`，值不存在时 `Object.assign` 写入 `undefined`，
   `JSON.stringify` 会把整个键丢掉。Rust 侧必须"没有就不插"，插 `null` 就多出键。
5. **`normalizeKugouVipPayloadV2` 的 webRole 分支是替换而不是合并**：只要来源是
   `kugou-web-roleinfo` 且存在 `webRoleKnown` 的记录，`apiStates` 整个换成那几条，
   原先的 vip-api 记录被丢弃。且该分支里 `expiresAt` 只读 `vipExpiry`，`svip_expire` 不参与。

**变异三处全红**（用例集有区分力）：

| 变异 | 结果 |
|---|---|
| 音乐包用户也放行高音质 | `effective-quality / 只有音乐包` 红 |
| 秒/毫秒分界从 `1e11` 改成 `1e10` | `time-state / 五万亿以内按秒算` 红（**这条用例是补的**，第一轮没红） |
| 遍历深度 `> 6` 改成 `>= 6` | `collect / 深度超过 6 层就停` 红 |

> 中间那条值得记：第一轮变异**没红**，说明 1e10~1e11 区间没有样本，补了 5e10 之后才立住。
> 变异测试的价值就在这里 —— 它证伪的是用例，不是实现。

---

#### P2 进度（2026-11-29，第二十二刀：`kugou-api` 的响应映射 / 请求参数层）

`crates/mineradio-core/src/kugou_mapping.rs`（1,425 行，10 条单测）+
`tests/kugou_mapping_recorded.rs`（122 行）+ **181 条回放** +
`scripts/record-kugou-mapping.js`（498 行）。**零新依赖**（`regex` / `url` / `serde_json` 都有）。

计划里这一刀原本写的是「网关编排 + TTL 缓存」，读到实现后改成了「响应映射 + 参数构造」——
`handleKugou*` 那一层全是 `await requestJson` + 模块级 TTL 缓存的编排，**没有值得为它引一层
HTTP trait 的纯逻辑**；真正难的是上游 JSON 怎么变成应用内的 song / playlist / profile，那一半
才是这一刀搬的东西。因此 `kugou-api` 到这一刀就算搬完，编排层与 `requestText` / `requestJson`
一起留在宿主，跟 `server.js` 同批处理。

| 项 | 落地 |
|---|---|
| 搬进来的 | `buildKugouH5Params` / `buildKugouGatewayParams`、`mapKugouArtists` / `mapKugouSearchItem` / `mapKugouPlaylistItem` / `mapKugouPlaylistTrack`、`hashCandidatesFromSong`、`decodeKugouLyricContent`、`normalizeKugouWebRoleInfoPayload`、`kugouProfileCacheKey` / `pickKugouProfileFromLists`、`kugouAudioReferer`、`extractKugouGatewayPlaylistLists`、收藏歌单五个小函数、`buildKugouSongResource`、`extractKugouGuessSongList` |
| 留在宿主 | `handleKugou*` 全部、`kugouSearch` / `kugouPlayVia*`、`*GatewayRequest`、`createKugouTtlCache` 与五个实例、`kugouFavoriteListCache` |
| 时钟与随机 | 参数一律显式传（`now_ms` / `random`）—— `createKugouMid` 的随机数不许在这一层取 |
| 常驻闸门 | `npm run kugoumapping:check`，已进 CI |

**录制器这次要钉两个全局**：`Date.now` 之外还有 `Math.random` —— `buildKugouH5Params` 在
`auth.mid` 为空时会走 `createKugouMid('gateway')`，随机数不钉住 md5 每次都不一样。

**八处只有读源码才看得见的边角：**

1. **`artistId: artists[0] && artists[0].id` 会被整个丢掉**：`artists` 空时表达式是
   `undefined`，`JSON.stringify` 不写这个键。同理 `mapKugouArtists` 的 `{id: s.id || s.SingerId}`
   在两者都缺时也没有 `id` 键 —— 第一版无条件插 `null`，回放当场红。
2. **`kugouRank` 的 `null` 是显式写出来的**：`rank` / `Rank` 三级判断落空时返回 `null`
   （不是 `undefined`），所以这个键**在**结果里、值是 `null`。
3. **`albumAudioId` 可能是数字**：`EMixSongID || AlbumAudioID || album_audio_id` 不转字符串。
   搜索接口直接读到数字型 `album_audio_id` 就原样带出数字；歌单曲目那条路径因为先
   `String(mixsongid)` 过一遍，反而是字符串。
4. **`mapKugouPlaylistTrack` 的 `fileId` 排在最后**：它不在 `mapKugouSearchItem` 的字面量里，
   是后加的键；另外三个补丁赋值改的是已有键，位置不变。
5. **`decodeKugouLyricContent` 有"不像歌词就退回原文"的守卫**：必须含 `[` 或汉字才算解码
   成功。所以 `Buffer.from(x,'base64')` 解出一段合法但无意义的 ASCII 时，输出仍是那段 base64。
6. **`buildKugouGatewayParams` 的 `userid` 是字符串**：`auth.userid || 0`，非空原样带字符串，
   空才变数字 `0`。H5 那支是 `Number(auth.userid)` —— 同一个 auth 两种类型。
7. **`Object.assign` 会把字符串和数组铺成下标键**：`Object.assign({}, 'ab')` 得到
   `{0:'a',1:'b'}`。第一版只处理了对象，回放立刻抓到。
8. **`pickKugouFavoritePlaylist` 的第二级只看严格名**：`type === 0` 那一级用的是
   `isKugouPrimaryFavoritePlaylistName`（"liked music" / "my favorite"），不是宽松那个。

**变异三处全红**（用例集有区分力）：

| 变异 | 结果 |
|---|---|
| `artistId` 无条件插入（缺时插 `null`） | `search-item / 只有 FileHash` 红 |
| 去掉歌词解码的"含 `[` 或汉字"守卫 | `lyric / base64 的纯 ASCII 无标记 → 退回原文` 红 |
| `timelen` 的 `duration > 1000` 改成 `>=` | `song-resource / hash 转小写` 红 |

> 另外还有一次**真被抓到**的：第一版 `resolveKugouFavoriteListIdFromItem` 漏了 `list_id`
> 这一级，是回放的 `favorite-list-id / list_id 第三` 直接报出来的。这比事后看代码可靠。

---

#### P2 进度（2026-12-03，第二十三刀：`qishui-api` 的资料 / 歌词 / 会员归一化层）

`crates/mineradio-core/src/qishui_profile.rs`（1,268 行，10 条单测）+
`tests/qishui_profile_recorded.rs`（104 行）+ **212 条回放** +
`scripts/record-qishui-profile.js`（408 行）。**零新依赖**。

`qishui-api` 按三刀搬：这一刀是**纯函数层**（上游 JSON → 应用内 profile / membership，
外加歌词转换与图片地址），后两刀分别是音质与流选择、媒体条目映射。`handleQishui*`
的编排（`await requestJson` + TTL 缓存 + 凭据读写）留在宿主，理由与 `kugou-api` 相同。

| 项 | 落地 |
|---|---|
| 搬进来的 | `normalizeText` / `normalizeLyricBody`、`qishuiLyricTimestamp` / `qishuiConvertLyric`、`firstUrl` / `qishuiImageUrl` / `qishuiFirstImageUrl` / `pickObject`、`qishuiProfileFromUser` / `qishuiProfileFromMeData`、`qishuiNormalizedFieldKey` / `qishuiExplicitPositive` / `qishuiExplicitNegative`、`qishuiMembershipLevelValue` / `qishuiMembershipExpiryMillis` / `qishuiMembershipObjectState` / `qishuiMembershipFromData` / `qishuiPlaybackMembershipFromPayload` |
| 留在宿主 | `handleQishui*` 全部、`qishuiWebRequestJson` / `qishuiPcPostJson`、`createTtlCache`、access token 读写 |
| 时钟 | `now_ms` 一律显式传参（`membership_object_state` / `membership_from_data` / `playback_membership_from_payload` / `profile_from_me_data`） |
| 常驻闸门 | `npm run qishuiprofile:check`，已进 CI |

**录制器有个与酷狗不同的坑**：`qishui-api.js` 顶部 `require('./qishui-client-bridge')` 与
`require('../desktop/credential-crypto')` 是**相对路径**，临时文件放 `os.tmpdir()` 会直接解析失败。
所以临时文件写在 `server/` 下（`.probe-qishui-profile-<pid>.js`），`finally` 里删掉。

**十处只有读源码才看得见的边角：**

1. **`normalizeText` 与 `normalizeLyricBody` 不是一回事**：前者把空白压成单个空格再 trim，
   后者只统一 `\r\n` / `\r`，**不压空格** —— `"a\n\nb"` 在后者里还是两行。
2. **歌词一行都没转成功时 `lyric` 返回规范化原文**（不是空串），`yrc` 才是空串。
3. **逐字时间戳 `<` 与 `(` 语义不同**：`<` 一律 `lineStart + rawStart`；`(` 开头时若
   `rawStart >= max(0, lineStart-500)` 用**绝对值**，否则才相加。
4. **`firstUrl` 用真值选字段**：`url_list || urls || url || …` 里空数组 `[]` 是真值，
   会被先选中再递归出空串，**不会**落到后面的 `url`。
5. **`imageUrl` 的 `suffix` 只在地址不含 `~` 时追加**；已经带七牛缩略参数的地址原样返回。
6. **会员对象状态按层级取过期字段**：查 `vip` 时 SVIP 的过期字段被忽略（反之亦然），
   这样"SVIP 已过期、VIP 仍有效"不会互相取消。通用过期字段只在**本层级没有过期字段**时兜底。
7. **扫描有硬上限**：深度 6 层、最多 600 个节点、每层最多 160 个键，超出的键不参与判定。
   用例「超过 160 个键」把 `is_vip` 放在第 201 个键上，正是为了钉这条。
8. **`status: ''` 既不是正也不是负**：`explicitPositive('')` 与 `explicitNegative('')`
   都是 false，对象状态只会得到 `known: false`。
9. **`membership` / `membership_info` 读了但不用**：`playbackMembershipFromPayload` 只认
   `user_membership` / `account_membership` 这类账号级字段，泛化块在 `track_v2` 里可能是
   曲目自己的限制，正负值都不能改账号权益。
10. **`Date.parse` 只用子集**：V8 对 `"0"` / `"-5"` 这类纯数字串走 legacy 解析（给出
    2000/2001 年），没复刻 —— 两边都落在"早已过期"，业务结果一致。这条**没有录 fixture**，
    写在这里免得下次有人把它当 bug。

**变异四处全红**：

| 变异 | 结果 |
|---|---|
| `normalizeText` 不压空白（只 trim） | `normalize-text / 连续空白压成一个空格` 红 |
| 括号逐字时间戳一律 `lineStart + rawStart` | `convert-lyric / 绝对时间戳贴着行首就用绝对值` 红 |
| 层级过期字段与通用字段混用（`math.max` + 或） | 第一轮**没红** → 补「通用过期但层级仍有效」用例后才红 |
| 去掉每层 160 键上限 | `membership / 超过 160 个键` 红 |

> 第三个是这轮最有价值的一条：原用例里"SVIP 过期 / VIP 有效"根本走不到通用字段与层级
> 字段**同时存在**的分支，所以实现被改坏了测试也不响。补样本，而不是改实现。

---

#### P2 进度（2026-12-03，第二十四刀：`qishui-api` 的音质 / 流候选 / 播放限制层）

`crates/mineradio-core/src/qishui_stream.rs`（1,100 行，10 条单测）+
`tests/qishui_stream_recorded.rs`（162 行）+ **234 条回放** +
`scripts/record-qishui-stream.js`（508 行）。**零新依赖**（`regex` / `url` 都有）。

这一刀在第二十三刀的资料层之上回答三个问题：这条流有多好（`qualityRank`）、
它要不要会员（`streamRequiredTier`）、手上这份会员够不够（`requiredTierAllowed`）。
`qishui-api` 只剩最后一刀：媒体条目 / 歌单 / 评论 / 歌词抽取的映射层。

| 项 | 落地 |
|---|---|
| 搬进来的 | `pickArray`、`qishuiObjectString` / `qishuiObjectNumber`、`qishuiNormalizeDurationSeconds` / `qishuiNormalizeBitrateKbps` / `qishuiBitrateForUi`、`qishuiQualityRank` / `qishuiPlaybackLevel`、`qishuiBetterStreamCandidate` / `qishuiBestStreamCandidate` / `...ForMembership`、`qishuiTrackPlaybackRestriction` / `qishuiTrackRequiresVip`、`qishuiNormalizeRequiredTier` / `qishuiHigherRequiredTier` / `qishuiStreamRequiredTier` / `qishuiMembershipTier` / `qishuiRequiredTierAllowed` / `qishuiStreamAllowedForMembership`、`qishuiStreamUrlFrom`、`qishuiBitrateFromUrl` / `qishuiBitrateFromSize`、`qishuiStreamFromObject`、`qishuiMaybeParseJson`、`qishuiCollectVideoModelStreams`、`qishuiVideoModelPlayAuth` / `qishuiVideoModelQualityHint` |
| 留在宿主 | `handleQishuiSongUrl` / `resolveQishuiDownloadInfo` / `fetchQishuiPlayerInfo*` 的编排，`_test` 之外的网络层 |
| 无外部输入 | 不读钟、不读随机 —— 这一刀是纯函数，表头只有 `shape` |
| 常驻闸门 | `npm run qishuistream:check`，已进 CI |

**八处只有读源码才看得见的边角：**

1. **`qualityRank` 的分数不是序数**：`hires` + 无损证据 → 110，纯无损 → 100，
   只标了 hires 但没有无损证据 → **90**，比无损低。所以"标 Hi-Res 的 320k"输给无损流。
2. **`playbackLevel` 的 88 分落到 `hires`**：`>= 80` 就算 hires，atmos/dolby 那一档也叫 hires。
3. **候选比较的时长容差是 1 秒**：`ad > bd + 1` 才换人，差一秒视为同一首的不同切片。
4. **账号容器键整枝跳过**：`membership` / `account` / `userinfo` / `me` 这些键名下的子树
   `continue` 掉，**连递归都不进** —— 与会员扫描器"扫到就往下走"正好相反。
5. **`fee === 1` 与 `privilege >= 9` 是独立规则**，不走 `explicitPositive` 的词表。
6. **`maybeParseJson` 最多剥三层引号**，每层解析结果仍是字符串才继续；最后失败返回
   **原始入参**。用例「四层嵌套只剥三层」是连做五次 `JSON.stringify` 构造的 —— 剥两层
   会剩更外一层，两者不同。
7. **`streamFromObject` 的 `requiredTier` 是算出来的**：先取声明字段，再按 quality /
   format / bitrate 往上提，最后才写进对象（所以它排最后）。
8. **`bitrateFromUrl` 先认 `new URL()`，认不出才退回正则**：正则要求 `k`/`kbps` 前后
   都是边界，`a-320kbps.mp3` 认 320，`a.3200k.mp3` 认 3200。

**变异四处全红（其中一处先补样本）：**

| 变异 | 结果 |
|---|---|
| `hires` 一律 110（去掉"要有无损证据"） | `quality-rank / hires 无证据` 红 |
| 容器键不再整枝跳过 | `restriction / 账号容器整枝跳过` 红 |
| 去掉 1 秒时长容差 | `better-candidate / 时长差一秒不算差` 红 |
| `maybeParseJson` 只剥两层 | **第一轮没红** → 补「四层嵌套只剥三层」后红 |

> 又一个"用例没覆盖到"的例子：原来那条"三层引号"其实只有两层嵌套（手写转义数错了），
> 改成脚本里用 `JSON.stringify` 循环构造才有区分力。

---

#### P2 进度（2026-12-03，第二十五刀：`qishui-api` 的媒体条目 / 歌单 / 评论 / 歌词抽取层）

`crates/mineradio-core/src/qishui_media.rs`（2,140 行，13 条单测）+
`tests/qishui_media_recorded.rs`（252 行）+ **189 条回放** +
`scripts/record-qishui-media.js`（921 行）。**唯一新依赖**：`unicode-normalization`
（全工作区至此第一次加新 dep，理由见下）。

`qishui-api` 到此**整条搬完**：`handleQishui*` 的编排（`await requestJson` + TTL 缓存 +
凭据读写）留给宿主，与 `kugou-api` 同一口径；所有"上游 JSON → 应用内结构"的纯映射都在这里。

| 项 | 落地 |
|---|---|
| 搬进来的 | `extractQishuiMediaList` / `extractQishuiPlaylistCards` / `extractQishuiPcSearchItems` / `extractQishuiCommentList` / `extractQishuiLyrics` 五个扫描器、`qishuiArtists`、`qishuiLyricPayload` / `cacheQishuiLyric`、`mapQishuiMedia` / `mapQishuiMediaList` / `dedupeQishuiSongs`、`mapQishuiPublicItem`、歌单的两个 like-name 判定与四个 from-item 取值、`buildQishuiVirtualPlaylist` / `buildQishuiFeedPlaylist`、`qishuiSearchComparable` / `qishuiPublicSearchScore` / `rankQishuiPublicSongs`、`qishuiCollectionIds` / `qishuiWriteEnabled`、`mapQishuiComment`、`qishuiLyricTextFromNode`、`qishuiPrimaryTrackFromV2` / `qishuiTrackPlayerFromV2` / `collectQishuiTrackV2Streams`、`qishuiSeoVipOnlySignal`、`qishuiUrlWithAuth` / `qishuiVipClientHint` / `qishuiSeoPlaybackResult`、`qishuiRestriction` / `qishuiUnknownMembership` |
| 留在宿主 | 网络与缓存编排、`createTtlCache` 本体、`qishuiPersistedDeviceId`（读加密凭据文件）、`buildQishuiTrackV2Request`（要读客户端桥状态并签名） |
| 外部状态 | 只有 `Date.now()`（歌词缓存的 `cachedAt` 与 TTL 判定），录制器在顶层用例求值前钉住 |
| 常驻闸门 | `npm run qishuimedia:check`，已进 CI |

**十处只有读源码才看得见的边角：**

1. **`qishuiLyricPayload` 返回的是"没转换过"的歌词**：函数里那份 `lyric` 是
   `normalizeLyricBody` 的结果，`cacheQishuiLyric` 内部把**参数**重新赋值成
   `qishuiConvertLyric` 的输出再落缓存。同名变量遮蔽 —— 一个进缓存、一个进返回值。
2. **`mapQishuiMedia` 的 `fee` 走真值判断**：上游给字符串 `"0"` 也算收费（非空即真），
   与 `explicitPositive` 的词表是两套规则。
3. **媒体列表的候选替换是严格大于**：只有"像曲目的元素更多"的那组才顶掉前一组，
   相等时保留先找到的。
4. **歌单卡片把 `node` 自己也算候选**：一个节点会被检查两遍（一次作为 `playlist` 字段，
   一次作为自身），靠 `id|name` 去重。
5. **公开目录的时长阈值是 `> 10000`**（不是 `>=`），且 `Number('abc')` 是 NaN → `|| 0`。
6. **搜索比较器是 NFKC → 小写 → 去掉 `\s` / `\p{P}` / `\p{S}`**：全角字母与连字要折叠，
   否则「Ｔｅｓｔ」搜不到「Test」。`name.length >= 2` 是 UTF-16 码元数。
7. **`qishuiLyricTextFromNode` 把 http(s) 链接当"没有歌词"**：上游会把歌词字段塞成一个
   下载地址，不当空处理的话 OSS 地址会变成歌词正文。
8. **判翻译看的是"路径任意一段"**：`/translat|tlyric|lang_translation|translated/`，
   不是只看当前键名 —— 所以 `data.translation.lyric` 算翻译，`data.track.lyric` 不算。
9. **`qishuiUrlWithAuth` 幂等**：URL 里已经有 `#auth=` 就不再追加。
10. **`limited_free_info` 的判据是"存在"不是"非空"**：`{}`（空对象）不算，
    `{ expire_time: 0 }` 就算 —— 免费曲给 `null`，受限曲给一个字段都为空的记录。

**唯一新增依赖的理由**：`qishuiSearchComparable` 的 `normalize('NFKC')` 无法手写，
而它直接决定公开搜索的命中率。`unicode-normalization` 0.1 是纯 Rust 小 crate，
无 build script；`\p{P}` / `\p{S}` 则直接用现有的 `regex`（默认开了 `unicode-gencat`）。

**变异五处全红：**

| 变异 | 结果 |
|---|---|
| 缓存歌词不转换（直接存 `normalizeLyricBody`） | `lyric-payload / 带逐字歌词与翻译` 红 |
| `fee` 改走 `explicit_positive` 词表 | `fee 走真值：字符串 "0" 也算收费` 红 |
| 候选替换 `>` 改 `>=` | `两组候选元素相同：保留先找到的` 红 |
| 评论时间分界 `1e10` 改 `1e9` | `map-comment / 秒级时间戳乘 1000` 红 |
| 去掉 NFKC | `search-comparable / Ｔｅｓｔ` 红 |

> 这一轮没有出现"变异不红"，与前几刀不同 —— 因为录制器是照着源码的边界一条条写的，
> 而不是先写完实现再补用例。代价是录制器本身长（921 行），可它同时也是这份行为文档。

---

#### P2 进度（2026-12-04，第二十六刀：`spotify-api` 的配置 / URL / 错误 / 映射层）

`crates/mineradio-core/src/spotify_mapping.rs`（1,638 行，23 条单测）+
`tests/spotify_mapping_recorded.rs`（115 行）+ **195 条回放** +
`scripts/record-spotify-mapping.js`（494 行）。零新 `crate`：`base64` 从
`dev-dependencies` 提升到正式依赖（`spotifyTokenHeaders` 要拼 `Basic`），
`url` / `serde_json` 都是现成的。

覆盖：文本与 scope 归一化、Client ID 校验、回调地址体检、文件配置折叠、
`spotifyUrl` 的查询串、令牌头、错误映射、图片挑选、pathfinder 与 Web API
两套曲目 / 歌单映射、账号转资料、喜欢歌单卡片、曲目数补齐、库 URI、LRC 时间戳、
等待文案。

| 变异 | 让哪条用例红 |
|---|---|
| 查询串空格编码成 `%20`（`url` crate 的写法） | `spotify-url / 空格与符号` 红 |
| 403 的 premium 分支失效 | `error-details / 403 premium JSON` 红 |
| `artist` 无条件插入（缺键变 `""`） | `partner-song / 最小` 红 |
| `typeof [] === 'object'` 改回「只认 map」 | `file-config / spotify 是数组` 红 |
| 去重键不做 `toLowerCase` | `dedupe / 大小写不同算重复` 红 |

> 这轮五处变异**全部当场红**，没有补用例。原因不是实现写得好，而是录制器照着
> 源码的分支逐条铺用例；代价是录制器 494 行，收益是发布前不需要靠"看代码"发现偏差。

三条只有回放才能抓到、读代码很难看出来的语义：

1. **`mapPartnerSong` 与 `mapSpotifyTrack` 的字段处理不一致**：前者
   `artist: entry.artist` 原样带出（缺失就整键消失），后者逐个 `normalizeText`。
   第一版把 `artist` 无条件插成 `""`，`partner-song / 最小` 当场红。
2. **`typeof [] === 'object'`**：`normalizeSpotifyFileConfig` 里 `spotify: []`
   会被当成"有 spotify 块"，配置字段全部取不到；按 Rust 的 `is_object()` 判会
   错误地回落到顶层字段。
3. **`spotifyUrl` 的查询串是 form-urlencoded**：`URLSearchParams.set` 把空格写成
   `+`，`url` crate 写 `%20`。为了字节一致，查询串自己拼再整体塞回。

---

#### P2 进度（2026-12-04，第二十七刀：`spotify-api` 的 OAuth 配置与 429 冷却状态机）

`crates/mineradio-core/src/spotify_auth.rs`（约 720 行，19 条单测）+
`tests/spotify_auth_recorded.rs`（约 130 行）+ **53 条回放** +
`scripts/record-spotify-auth.js`（约 430 行）。零新依赖。

覆盖面分三块：

| 块 | 搬了什么 | 留宿主的部分 |
|---|---|---|
| OAuth 配置 | `firstEnv`、`getSpotifyOAuthConfig` 的折叠逻辑（env / 文件 / 内置默认值、旧版自定义 Client ID 回退） | 读配置文件、`fs.existsSync`、`configSource` 的文件来源 |
| 授权与令牌 | `buildSpotifyOAuthAuthorizeUrl`、`Object.assign({client_id})+URLSearchParams`、`spotifyInvalidGrant`、`tokenExpiresIn` | 发 HTTPS、写 `.spotify-token.json`、refresh 失败时清令牌 |
| 429 冷却 | `RateLimitState`（until / strikes / 指数退避 / QUOTA_EXCEEDED 直上半小时）、`snapshot`、`gate`、`assertAllowed`、`rateLimitError`、`isRateLimited`、`isTransient` | `console.warn` 与频道日志文件（Rust 把日志行作为返回值交回宿主） |

| 变异 | 让哪条用例红 |
|---|---|
| 旧版自定义 Client ID 不回退内置客户端 | `oauth-config / 自定义 Client ID + 内置回调 = 旧配置回退` 红 |
| 退避不按 strikes 翻倍 | `rate-limit / 连续 429 翻倍 30/60/120` 红 |
| `client_id` 被追加到末尾而不是占首位 | `token-body / 授权码兑换` 红 |
| `isTransient` 漏掉 503 | `is-transient / 503` 红 |

四处变异全部当场红，没有补用例。

两条只有回放才能守住的语义：

1. **`spotifyRateLimitGate()` 不只是 `if (partnerUsable)`**：它内部调
   `spotifyPartnerUsable()`，而那个函数读模块级 partner 状态、不可注入。录制时观察到的
   恒是「通道可用」，所以回放只覆盖这一支；`false` 分支改由 Rust 单测守。
2. **`Error.message` 不在 `JSON.stringify` 里**：`spotifyRateLimitError()` 的 `message`
   是非枚举属性，fixture 必须显式摊平，否则宿主拿到的错误对象会少一个字段。

> 录制器带一条保险：配置用例写的是 `ztest/` 下的临时文件，若某条用例的字段全空，
> `readSpotifyFileConfig` 会跳过它并回落到仓库根的 `.spotify-credentials.json` ——
> 那会读到真实凭据。`assertFixtureFile` 会在这种事发生前直接报错退出。

---

#### P2 进度（2026-12-04，第二十八刀：`server.js` 的请求基座）

`server.js` 开工前做了一次完整调研，结论写在 §7.1.2。这一刀搬的是它最底层的
`crates/mineradio-core/src/server_common.rs`（365 行，13 条单测）+
`tests/server_common_recorded.rs`（76 行）+ **77 条回放** +
`scripts/record-server-common.js`（291 行）。零新依赖。

覆盖：`readRequestBody` 的「先 JSON 后表单」、`normalizeApiCode` / `normalizeApiMessage`
的逐级真值、`playbackRestriction` 的对象展开、音质偏好与候选裁剪、`hasNeteaseSvip`、
`clampNumber`、`parseJSONText` 的 JSONP 剥壳。另外把 `Object.assign` 语义从
`kugou_mapping` 提升到 `js::js_assign_into`，两处共用。

| 变异 | 让哪条用例红 |
|---|---|
| `code: 0` 不再往下找 | `api-code / code 为 0 时往下找` 红 |
| `{...extra}` 只展开对象 | `playback-restriction / extra 是字符串` 红 |
| `clampNumber` 夹取顺序反过来 | `clamp-number / min>max 时给 min` 红 |
| 入参不先试 JSON | `request-body / JSON 对象` 红 |

🔴 **录制器绝对不能 `require('server.js')`**：它顶层第 419 行就执行
`refreshConfiguredCookieStores(true)`，会读仓库根的四份 cookie；而读凭据在 Windows 上
要走 `safeStorage` 解密，开发版解不开时会**静默重建主密钥并覆盖**，同目录凭据当场全部
作废（2026-11-19 真踩过）。所以录制器按函数名从源码里**切片**（花括号配平），只拼出
需要的函数体，完全不执行顶层代码。

#### P2 进度（2026-12-04，第二十九刀：网易云加密层 `netease_crypto.rs`）

`crates/mineradio-core/src/netease_crypto.rs`（约 480 行，10 条单测）+
`tests/netease_crypto_recorded.rs` + **169 条回放** + `scripts/record-netease-crypto.js`。
新依赖两个：`cbc`（AES-128-CBC）与 `num-bigint`（裸 RSA 的模幂）。

覆盖 `util/crypto.js` 的六个活函数：`aesEncrypt`（CBC/ECB × base64/hex × 128/192/256 位密钥
× 空串/1/15/16/17 字节/中文/emoji）、`aesDecrypt`、`weapi`、`linuxapi`、`eapi`、
`eapiResDecrypt`、`eapiReqDecrypt`。`decrypt(cipher)` 不移植 —— 它在 SDK 里就是坏的
（key 以字符串传入会触发 CryptoJS 的 OpenSSL KDF 并按随机 salt 派生，永远解不出原文），
Mineradio 也没调用。

三个必须照抄的点（错一个就是「HTTP 200 但内容为空」）：

1. **`encSecKey` 是裸 RSA**：`m^e mod n`，无任何填充，结果**左侧补零到 128 字节**。
   用 `rsa` crate 的 PKCS#1 v1.5 会多一段 `00 02 <nonzero> 00` 填充，服务端直接判非法。
2. **PKCS#7 反填充不校验**：CryptoJS 只按最后一字节截断，不检查前面几个字节是不是同一个值。
   用 cipher 的 `Pkcs7` 严格反填充，遇到坏数据会返回 `Err`，而 JS 会继续往下走。
3. **解密时末尾不足一整块直接丢弃**：15 字节密文在 CryptoJS 里解出空串，不报错。

| 变异 | 结果 |
|---|---|
| PKCS#7 空串不补块 | 红（`k16/cbc/*/empty`） |
| `encSecKey` 不补零 | 红（`zero-prefix/encSecKey 补零`） |
| eapi 少 `nobody` 前缀 | 红（全部 `eapi` 用例） |
| 反填充不裁剪 | 红（`aes-decrypt/*`） |
| 解密不截断非整块 | 红（`hex/长度非整块整数`） |
| secretKey 用 62 取模 | 红（全部 `weapi`） |
| RSA 模数按十进制解析 | 红（全部 `weapi`） |

两条录制侧的坑：

- **`encSecKey` 补零分支的正常覆盖率约 1/256**（`m^e mod n` 首字节为 0），随机跑几百次
  会话都碰不到那行代码。录制器里用 xorshift32 **确定地**搜索一个能触发补零的 secretKey，
  再用反解出的随机序列走一遍 `crypto.weapi` 校验，否则 `--check` 每次都会假红。
  搜索条件必须是 `hex.startsWith('00')`（首**字节**为 0），`'0'` 只代表高 4 位为 0，
  `to_bytes_be()` 仍是 128 字节，覆盖不到补零。
- **`Math.random()` 生成的 secretKey 必须可复现**：录制时换成固定序列，fixture 同时存
  `randoms` 与算出的 `secretKey`，Rust 侧两头都校验（随机数 → key，key → 密文）。

#### P2 进度（2026-12-04，第三十刀：请求构造 `netease_request.rs`）

`crates/mineradio-core/src/netease_request.rs`（845 行，11 条单测）+
`tests/netease_request_recorded.rs` + **38 条回放** + `scripts/record-netease-request.js`。
零新依赖（`encode_uri_component` 与 `form_encode` 归到 `js.rs`，Spotify 那边改用共享实现）。

覆盖 `createRequest` 的前半段：`createOption`、`cookieToJson` / `processCookieObject` /
`createHeaderCookie`、四套 crypto 的 URL 与 header 拼装、`URLSearchParams` 序列化、
`toBoolean`、`generateRequestId`。axios、代理、重试、响应解密留在宿主。

录制方式是这一刀的关键：**真的 require `request.js`，只把 axios 换成桩**（记录 `settings`
并 resolve 一个空响应）。被观测的 `url` / `headers` / `data` 是 SDK 自己算的，不是复刻。
代价是四个随机/时钟源必须在 require **之前**替换 —— `request.js` 顶部就把
`const now = Date.now`、`const random = Math.random` 缓存成模块级常量，之后再改全局无效；
`WNMCID` 也是加载时算一次。

三个「看起来像 bug、其实是行为」的点：

1. **`processCookieObject` 里的 `_ntes_nnid` 用的是本次新生成的 nuid**，不是 cookie 里已有的。
   cookie 只缺 `_ntes_nnid` 时，`_ntes_nuid` 与 `_ntes_nnid` 的前半段会**不一致**。
2. **`deviceId` 是 `undefined`**：进 `data.header`（JSON）被丢掉，进 Cookie 头写成
   `deviceId=undefined`（`encodeURIComponent(undefined)`）。同一份数据在两条路上不一样。
3. **`data.e_r = ''`**：`toBoolean` 遇到空串时原样返回 `''`，所以 JSON 里是 `"e_r":""`
   而不是 `false`。

| 变异 | 结果 |
|---|---|
| `substr(5)` 写成 `skip(4)` | 红 |
| `cookieToJson` 收三段（值含 `=`） | 红（补了 `weapi/cookie 含坏段` 样本才红） |
| `_ntes_nnid` 用已有 nuid | 红 |
| `deviceId` 缺省成空串 | 红 |
| `osMap` 多认 `iPhone OS` | 红 |
| `toBoolean` 不认 `'1'` | 红（补了 `e_r="1"` 样本才红） |
| `use_e_r` 不看 crypto | 红（补了 `api/data 带 e_r=true` 样本才红） |
| `buildver` 取 13 位 | 红 |

其中三条第一轮是 GREEN —— 都是**用例没覆盖到**，按惯例补样本而不是改实现。

#### P2 进度（2026-12-04，第三十一刀：网易云映射与源匹配 `netease_mapping.rs`）

`crates/mineradio-core/src/netease_mapping.rs`（1,461 行，15 条单测）+
`tests/netease_mapping_recorded.rs` + **270 条回放** + `scripts/record-netease-mapping.js`
（539 行）+ 新工具 `scripts/lib/extract-source-function.js`（188 行）。零新依赖。

覆盖四块，全是纯函数：

| 块 | 搬了什么 |
|---|---|
| 映射 | `mapArtists` / `mapSongRecord` / `mapDiscoverPlaylist` / `mapDailyRecommendationSongs` / `mapNeteasePlaylistMeta`、`classifyNeteasePlaybackRestriction` |
| 源匹配 | `neteaseSourceMatch{Text,DurationMs,Artists,VersionTokens,MediaProfiles,FingerprintCount,ArtistSetEqual,CandidateScore,CacheKey,HintArtists}`、`mergeNeteaseSourceMatchSong` |
| 去重 | `uniqueSongsByKey`、`mergeUniqueNeteasePlaylists`、`neteaseRawTrackKey`、`mergeUniqueNeteaseTracks` |
| 歌词 | `lyricNodeText` / `lyricBodyHasPrimary` / `lyricBodyHasTranslation` / `mergeLyricBodies` / `lyricPayloadFromBody`、`writeLyricResponseCache` 的落盘判空（`should_cache_lyric_body`） |

留在宿主：`findNeteaseSameTrackCandidates`（三次网络调用 + 超时预算 + 排序）、
`loadNeteaseLyricBundle`（`Promise.allSettled` 双接口合并 + 缓存/去重）、
`handleNeteaseAlbumDetail`、歌单分页拉取。

**这一刀真正的产出是那个切片器。** 前几刀用的 `extractFunction` 只认字符串和行注释，
碰到 `neteaseSourceMatchText` 里 `.replace(/[（(【\[]/g, '')` 的那个 `'` 就把后面几十行
当字符串吞掉。现在 `scripts/lib/extract-source-function.js` 有完整的词法状态机
（字符串 / 模板插值 / 行注释 / 块注释 / **正则字面量**），正则与除号按
「上一个有效 token 是否允许正则起始」判定（`return` / `typeof` / `case` 等关键字之后是正则）。
后面 QQ、播客、更新几刀可以直接 `loadProbe()` 复用。

六个必须照抄、按 Rust 直觉必错的点：

1. **JS 的 `\b` 是 ASCII 词边界**，`regex` 的 `\b` 是 Unicode 的：`\blive\b` 在
   `"live现场"` 上前者为真、后者为假（中文在 Unicode 里算 word char）。
   `(?-u:\b)` **不管用**（实测 `song live` 都匹配不上，恒假），只能显式展开成
   `(?:^|[^0-9A-Za-z_])(?:…)(?:[^0-9A-Za-z_]|$)`。
2. **`\s` 的字符集两边正好互补**：JS 含 `U+FEFF` 不含 `U+0085`，Rust
   `char::is_whitespace` 反之。分隔符清理走手写扫描 + `js::is_js_whitespace`，不用正则。
3. **`NFKC` 在 `toLowerCase` 之前**：顺序反过来 `㍿` 这类连字折叠不了。
4. **`Number(undefined)` 是 `NaN`，`Number(null)` 是 `0`**：播放限制里的 `code` / `fee`
   在「键缺失」与「值为 null」上序列化结果不同（`null` vs `0`）。
5. **`song.id && song.name` 会把 `id: 0` 的歌滤掉**（每日推荐），真值判断不是 `!= null`。
6. **`a.name || ''` 不做字符串化**：`mapArtists` 的 name 可能是对象，原样传前端。

| 变异 | 结果 |
|---|---|
| 空白集换成 Rust `is_whitespace` | 红（`match-text / U+0085 不是 JS 空白`） |
| 词边界去掉 `^` 分支 | 红 |
| 缺键当 `0` 而不是 `NaN` | 红（`restriction / code/fee 缺失是 NaN`） |
| 官方推荐不放宽到 1800ms | 红 |
| 艺人名字集合不要求非空 | 红 |
| `searchRank` 空串不再归 null | 红（补了 `rank 为空串` 样本才红） |
| 每日推荐 id 用 `is_some` | 红（补了 `id 为 0 的被滤掉` 样本才红） |
| 合并歌曲 detail 先铺 | 红 |
| raw track key 去掉 `id` 分支 | 红 |
| 指纹不比采样率 | 红 |
| hints 名字分隔符改逗号 | 红 |
| 歌词合并只补 `lrc` | 红（补了两条空节点样本才红） |
| `mapArtists` 把 name 字符串化 | 红（补了 `name 是对象` 样本才红） |
| cache key 不取整 | 红 |
| `cover` 只看 `picUrl` | 红 |

15 处变异全部当场红；其中四处第一轮 GREEN，都是用例缺样本，按惯例补样本而不是改实现。

#### P2 进度（2026-12-04，第三十二刀：QQ 纯函数 `qq_common.rs`）

`crates/mineradio-core/src/qq_common.rs`（2,028 行，17 条单测）+
`tests/qq_common_recorded.rs` + **266 条回放** + `scripts/record-qq-common.js`（511 行）。
新依赖一个：`encoding_rs`（`TextDecoder('gb18030')` 的同一份 WHATWG 表）。

覆盖六块：

| 块 | 搬了什么 |
|---|---|
| cookie | `parseCookieString` / `serializeCookieObject` / `normalizeQQUin` / `qqCookieUin` / `qqCookieMusicKey` / `qqCookiePlaybackKey` / `decodeQQCookieValue` / `qqCookieNickname` / `qqCookieAvatar` / `normalizeQQCookieInput` |
| 播放限制 | `classifyQQPlaybackRestriction`、`truthyQQPlaybackHint`、`qqPlaybackMemberHints`、`audioProbeMagic` |
| 歌单 | 五个 `QQ_LIKED_*` 常量、`isQQLikedPlaylistId` / `isQQFavoritePlaylist` / `isQzoneBackgroundPlaylist` / `mapQQPlaylist` |
| 映射 | `qqAlbumCover` / `qqSingerAvatar` / `mapQQArtists` / `mapQQSmartSong` / `mapQQTrack` / `mapQQPlaylistTrack` / `mapQQComment` / `normalizeQQSongId` |
| 会员 | `withQQVipSyncState` / `mergeQQVipStatus`（`Date.now()` 换成 `now_ms` 参数） |
| 歌词 | `decodeHtmlEntities` / `decodeQQLyricText`、搜索签名 `qqSearchSign` |

`normalizeQQProfile` 也搬了，但把模块级 `!!qqCookie` 换成显式 `has_cookie` 参数 ——
Rust 侧没有全局可变 cookie，宿主必须把「有没有 cookie」传进来。

**这一刀最值钱的发现是 `decodeQQCookieValue` 不是解码器，是打分器。** 它把七种解法的
结果全塞进候选表：原文、hex 解、`decodeURIComponent` 解、GB18030 解、UTF-8 解、
`\uXXXX` 反转义、latin1 复原；再用一个惩罚分（U+FFFD ×80、残留百分号转义 ×10、
残留 `\u` 转义 ×8、`Ã`/`Â` ×34、C1 控制符 ×42、C0 控制符 ×50、**汉字 −2**）
挑最低分，`Array#sort` 稳定所以同分保持「先解出来的」。

七个照直觉必错的点（模块头部有全文）：

1. **严格 `decodeURIComponent` 与宽松百分号字节收集并存**：前者一个坏 `%` 就整条丢弃，
   后者照样铺字节。两段不能合并。
2. **百分号字节收集按 UTF-16 码元走**：emoji 被拆成两个孤立代理，各写成 U+FFFD 三字节。
3. **`Buffer.from(str,'latin1')` 是码元低 8 位**，不是码点低字节。
4. **`text.length` 是 UTF-16 码元数**（长度权重封顶 80）。
5. **`&#x` 先于 `&#`、`&amp;` 先于 `&nbsp;`** —— 和 `decode_ttml_entities` 的顺序**正好相反**，
   所以不能复用 Apple Music 那份。
6. **`qqSearchSign` 的 `hash[40]` 是 `undefined`**：`[..].join('')` 把它变成空串，
   part1 只有 **7** 个字符，签名总长 44。
7. **`playbackRestriction` 的 `rawMessage` 拼进去做关键词扫描**时用的是
   `lower + rawMsg`（小写 + 原文），不是单纯小写。

| 变异 | 结果 |
|---|---|
| 全零 uin 不保留 | 红 |
| 中文打分不再减分 | 红 |
| 排序改成不稳定（`<=`） | 红 |
| 不做 latin1 复原 | 红 |
| `ftyp` 长度门槛降到 8 | 红 |
| 签名越界下标给 `'0'` | 红（单测 + 回放双保险） |
| 收藏歌单不去符号 | 红（第一轮变异写错了，改成「完全不过滤」才红） |
| liked 歌单不换成固定 id | 红 |
| `&amp;` 挪到 `&nbsp;` 之后 | 红（补了 `&amp;nbsp;` 样本才红） |
| GB18030 换成 UTF-8 | 红 |
| VIP 证据冲突分支去掉 | 红 |
| 播放提示不认 `"1"` | 红 |

两处**语义等价、不可观测**（不算失败，记录下来免得后来人再试）：

- **严格解码丢掉坏 `%`**：百分号字节收集那条路会补出同样的结果，候选表并集的最优值不变。
- **`dirid === 201` 的双重判断**：`mapQQPlaylist` 与 `isQQFavoritePlaylist` 里各判一次，
  去掉任一处结果都一样，只有两处同时去掉才可观测。


一处**刻意偏离**：`mapArtists('abc')` 在原实现里抛
`String.prototype.map is not a function`（上游真给字符串时 server 会 500）。
Rust 侧返回空表，fixture 用 `{"ok":false}` 记下这个差异，回放只断言我们不 panic。

#### P2 进度（2026-12-04，第三十三刀：播客映射 + 天气电台）

`crates/mineradio-core/src/podcast_mapping.rs`（491 行，9 条单测）+
`crates/mineradio-core/src/weather_radio.rs`（887 行，5 条单测）+
两个回放测试 + **342 条回放**（95 + 247）+ `scripts/record-podcast-weather.js`（676 行）。
无新依赖。

拆成两个模块是因为两者语义无关：播客是字段归一，天气是「打分 + 排序」，
合成一个文件只会让模块头注释要写两套互不相干的坑。

| 模块 | 搬了什么 |
|---|---|
| `podcast_mapping` | `mapPodcastRadio` / `mapPodcastProgram` / `mapPodcastVoice` / `mapPodcastCollectionRadio` / `podcastCollectionMeta` / `firstArrayFrom` |
| `weather_radio` | `openMeteoWeatherLabel`、`buildWeatherMood`、`weatherRadioSeedQueries`、`fallbackWeatherForRadio`、`isLowSignalWeatherSong`、`scoreWeatherSong`、`weatherArtistKey` / `weatherTitleKey` / `uniqueWeatherTitles` / `diversifyWeatherSongs` / `orderWeatherSongs` |

没搬的是编排：`fetchMyPodcastItems`（按 key 分发到 `dj_sublist` / `user_audio` /
`dj_paygift` / `sati_resource_sub_list`）、`resolveOpenMeteoLocation` /
`fetchOpenMeteoWeather` / `fetchIpWeatherLocation`、`buildWeatherRadio` 里的
`Promise.allSettled(handleSearch)` —— 全留给第八刀的 axum。

**这一刀最值钱的发现：`undefined` 在 JSON 里是「键不存在」，不是 `null`。**
`mapPodcastRadio` 返回的 `{ id, rid: id, name, … }` 在 `r.id || r.rid || r.radioId`
全缺时，`id` 与 `rid` 两个键会被 `JSON.stringify` 直接丢掉；`mapPodcastProgram` 的
`fee: mainSong.fee`、`artistId: artists[0] && artists[0].id` 同理。写成 `Value::Null`
会让前端从「没有 id」变成「id 为 null」—— 在 `'id' in song` 这类判断里行为不同。
Rust 侧统一用 `if let Some(x) = … { out.insert(…) }`，只有真的取到值才插键。

六个照直觉必错的点（模块头部有全文）：

1. **`Number(null)` 是 `0` 但 `Number(undefined)` 是 `NaN`**：`buildWeatherMood` 里
   `Number(weather && weather.weatherCode)` 在 `weather = null` 时得 `0`（命中「晴」）、
   在 `weather = {}` 时得 `NaN`（谁都不命中，走默认）。缺键必须走 `NaN`。
2. **`weather.isDay === 0` 是严格等于**，字符串 `'0'` 不算白天/夜间的切换依据。
3. **`String.prototype.replace('电台','夜听')` 只换第一个**，Rust 的 `str::replace`
   换全部，这里必须 `replacen(…, 1)`。
4. **JS 的 `\s` 与 Rust regex 的 `\s` 不是同一个集合**：JS 含 `U+FEFF`、不含 `U+0085`，
   Rust 正好相反。所有正则里的 `\s` 都展开成 `ws_inner!()` 宏里的显式字符类。
5. **`Array.prototype.sort()` 稳定**：`orderWeatherSongs` 里同分歌曲保持收集顺序，
   用 `sort_by` + `partial_cmp(...)` 反转，**不能**用 `sort_unstable_by`。
6. **`new Set()` 去重后 `slice(0, 7)`**：关键词先保序去重再截断，顺序不能变。

另外 `programCount: '88'` 这类字段**不做数值转换** —— JS 的 `||` 只是真值选择，
是字符串就原样透传。用 `js_number` 会把它变成 `88`。

| 变异 | 结果 |
|---|---|
| `id` / `rid` 取值顺序颠倒 | 红（补「id 与 rid 同时存在」样本后才红） |
| `djName` 忽略 `dj.nickname` | 红 |
| `programCount` 强转数字 | 红（补字符串样本后才红） |
| `artistId` 恒为 `null` 而不是缺席 | 红 |
| `album` 兜底文案改掉 | 红 |
| `firstArrayFrom` 不认 `{list}` | 红 |
| `mapPodcastVoice` 的 `Voice` 兜底改字 | 红 |
| `collectionKey` 不做 `key \|\| ''` | 红 |
| `podcastCollectionMeta` 字符串 items 的 `count` 归 0 | 红 |
| `podcastCollectionMeta` 的 cover 不取 `picUrl` | 红 |
| 未知 key 的 `title` 不回填 | 红 |
| WMO 95 码改错 | 红 |
| 夜间边界去掉 `hour >= 20` | 红 |
| 清晨上界放宽到 12 | 红 |
| 大风门槛 `>= 28` 改 `> 28` | 红 |
| 关键词不截 7 个 | 红 |
| 夜间能量 `min` 改 `max` | 红 |
| 毛毛雨不算雨 | 红 |
| seed queries 里 `storm` 不进雨组 | 红 |
| 低信号过滤的括号正则失效 | 红 |
| 打分 `daily` 权重 6→5 | 红 |
| `weatherArtistKey` 的 `unknown` 兜底改字 | 红 |
| `weatherTitleKey` 不剥标点 | 红 |
| `uniqueWeatherTitles` 不去重 | 红 |
| `orderWeatherSongs` 不过滤低信号 | 红 |
| `orderWeatherSongs` 排序方向反了 | 红 |
| 夜间标题不判断 `clear` 前缀 | 红 |

三处**语义等价、不可观测**（不算失败，记录下来免得后来人再试）：

- **`diversifyWeatherSongs` 的 `primary.length >= 8` 改成 `> 8`**：`primary` 恰好 8 首时
  `8 - primary.len()` 是 `0`，`deferred.slice(0, 0)` 什么也不加，两条路径结果相同。
- **`sort_by` 换成 `sort_unstable_by`**：全同分（比较恒相等）时 pdqsort 走相等分区，
  不重排；补了 40 首全同分样本仍然 GREEN。
- **`replacen(…, 1)` 改成 `replace`**：`buildWeatherMood` 的 title 里只有一个「电台」子串。

一处**刻意偏离**：`mapArtists('abc')` 在原实现里抛
`String.prototype.map is not a function`（与第三十二刀记的是同一个上游缺陷）。
`podcast_mapping` 复用 `netease_mapping::map_artists`，对非数组返回空表。

另一处**JSON 表达不了的东西**：`openMeteoWeatherLabel(undefined)` 的 `NaN` 路径没法进
fixture —— `JSON.stringify` 会把数组里的 `undefined` 写成 `null`，重建后 `Number(null)`
是 `0` 而不是 `NaN`。录制器里删掉了这个样本，改由 `'abc'`（`Number('abc')` 同样是 `NaN`）
覆盖同一条分支，并在脚本里留了注释。

闸门：`cargo test -p mineradio-core`（**33 个测试二进制全绿、共 343 passed，lib 284**）、
`clippy --all-targets -D warnings` 干净、`cargo fmt --check` 干净、
`npm run test:ci` 194 passed、`npm run check:quick` 全过、9 个 fixture 全一致
（95 / 247 / 266 / 270 / 169 / 38 / 77 / 53 / 195）。


#### P2 进度（2026-12-04，第三十四刀：更新检查 + beatmap 缓存 + 听歌上报）

三个模块 + 三个回放测试 + **349 条回放**（254 + 23 + 72）+ 13 条单测 +
`scripts/record-update-misc.js`（707 行）。无新依赖（`url` / `sha1` / `sha2` 都在）。

| 模块 | 行数 | 搬了什么 |
|---|---|---|
| `update_check` | 1,190 | 仓库解析、镜像线路、版本比较、release 正文清洗、下载页抽取、清单归一、错误分类、`latest.yml` 解析 |
| `beatmap_cache` | 153 | `compactBeatMapCachePayload`、`safeBeatMapCacheFile` 的文件名部分（sha1 + 标签清洗） |
| `listen_report` | 326 | provider 归一、歌曲 id 提取、`validateListenReport`、journal 键与条目裁剪 |

没搬的是 IO 与网络：`fetchLatestUpdateInfo` / `fetchTextFromCandidates` /
`readUpdateManifest`、`readBeatMapCache` / `writeBeatMapCache`（目录创建与临时文件重命名）、
`persistListenSyncJournal`（写盘与 `process.pid` 临时名）、`handlePlatformListenReport`
的后半段（真正往平台提交）。

**这一刀最值钱的发现是 `RELEASE_*` 那批正则不能抄。** `extractReleaseNotes` 与
`releaseNoteLineIsBoilerplate` 依赖 8 个模块级正则常量；录制器如果手抄一份进 preamble，
源文件以后改了，回放对着过期的副本照样绿 —— 等于白测。改成用 `extractConst()` 从
`server.js` 里按 `const NAME = ` 抠出原文再拼进 preamble，源改回放必然跟着变。

六个照直觉必错的点（模块头部有全文）：

1. **`x || ''` 之后的 `.trim()` 是 JS 的 trim**：`U+FEFF` 算空白、`U+0085` 不算。
2. **`str.length` 与 `slice(0, n)` 都是 UTF-16 码元**：URL 上限 2048、标签截 24、
   key 上限 240、标签截 48、sessionId 截 160 全按码元算（`js_len` / `js_truncate`）。
3. **`parseInt(n, 10)` 不是 `str::parse`**：`parseInt('12abc')` 是 `12`、`parseInt('x')`
   是 `NaN`，而 `compareVersions` 里 `NaN || 0` 归 0。
4. **`new URL(raw).toString()` 会归一化**：host 小写、默认端口去掉、`a/../b` 折成 `b`、
   中文路径转百分号。用 `url` crate 的 `as_str()`，不要自己拼。
5. **`base.replace(/\/+$/, '/')` 只在有尾斜杠时压缩**：`https://m`（无尾斜杠）拼出来是
   `https://mhttps://…`，看着像 bug，线上就是这样。
6. **`readUpdateConfig` / `readUpdateMirrors` 读 `process.env`**：Rust 侧没有全局环境，
   改成显式 `env` 参数；录制时用 `withEnv()` 临时改环境变量、快照进 args。

另外 `readUpdateConfig` 的 `local.disabled === true` 是**严格等于**，`local.provider === 'none'`
同理；`local.preview !== false` 与 `local.preferMirrors !== false` 是「只有显式 false 才关」。

| 变异 | 结果 |
|---|---|
| `normalizeVersion` 不去 `+build` | 红 |
| `normalizeVersion` 不去 `-pre` | 红 |
| `compareVersions` 的 NaN 归一改成 1 | 红 |
| `compareVersions` 比较方向反了 | 红 |
| `safeExternalUpdateUrl` 不校验 scheme | 红 |
| `safeExternalUpdateUrl` 返回原串不归一 | 红 |
| URL 上限改 4096 | 红 |
| `cleanReleaseLine` 不剥 `**` / 不剥反引号 | 红 ×2 |
| 样板判据里「下载」裸行不再命中 | 红 |
| 不按下载小节截断 | 红（补「下载小节后有普通行」样本后才红） |
| 行长上限放开到 400 | 红 |
| 条数上限放开到 40 | 红（顺手删掉末尾冗余的 `notes.truncate`，否则双重保护看不出来） |
| 摘要不做 UTF-16 截断 | 红 |
| 下载页 label 截 12 字符 | 红 |
| 密码不滤空白 | 红 |
| 不做旧版密码兜底 | 红 |
| 可见标记不读 markdown 链接 | 红 |
| 镜像不做尾斜杠压缩 | 红（补 `https://m///` 样本后才红） |
| `{encodedUrl}` 不做 URL 编码 | 红 |
| `preferMirrors` 方向反了 | 红 |
| 候选线路不去重 | 红 |
| 错误分类 403 分支去掉 | 红 |
| 错误分类 5xx 门槛改 600 | 红 |
| 错误分类 hash 检测失效 | 红 |
| `detail` 兜底文案改字 | 红 |
| `yamlScalar` 不去引号 | 红 |
| `yamlScalar` 不转义 key | 红（补「key 含点、文本用别的字符」样本后才红） |
| `latest.yml` 的版本比较方向反了 | 红 |
| `disabled` 判断反了 | 红 |
| `configured` 恒 true | 红 |
| `preview` 恒 true | 红 |
| 清单 `notes` 恒用 fallback | 红 |
| 清单 `updateAvailable` 忽略显式值 | 红 |
| `localUpdateFallback` 的 preview 恒 false | 红 |
| beatmap 标签截 12 字符 | 红 |
| beatmap 不去首尾下划线 | 红 |
| beatmap 的大写也替换成下划线 | 红 |
| beatmap key 上限改 1024 | 红 |
| beatmap mode 兜底改字 | 红（补「有 map 但缺 mode」样本后才红） |
| beatmap 拒绝数组 map | 红（补 `map: []` 样本后才红） |
| beatmap title 截 80 | 红 |
| provider 不认 `cloud` | 红 |
| spotify 前缀不去 | 红 |
| sessionId 门槛 8→9 | 红（补「恰好 8 字符」样本后才红） |
| 时长夹挤 `+2500` 改 `+0` | 红 |
| 时长门槛 `max` 改 `min` | 红 |
| 短歌档 80% 改 70% | 红 |
| 30000 边界 `<=` 改 `<` | 红（补「恰好 30000」样本后才红） |
| 长歌封顶 30000 改 40000 | 红 |
| `trial` 判断去掉 | 红 |
| podcast source 判断去掉 | 红 |
| local 判断去掉 | 红 |
| `requiredMs` 不向上取整 | 红 |
| journal key 取前 12 位 | 红 |
| journal 裁剪升序 | 红（跑 `--lib` 单测，回放层没有 prune 用例） |

**56 个变异全红**，这一刀没有需要记录的「语义等价、不可观测」。

闸门：`cargo test -p mineradio-core`（**36 个测试二进制全绿、共 356 passed**）、
`clippy --all-targets -D warnings` 干净、`cargo fmt --check` 干净、
`npm run test:ci` 194 passed、`npm run check:quick` 全过、12 个 fixture 全一致
（254 / 23 / 72 / 95 / 247 / 266 / 270 / 169 / 38 / 77 / 53 / 195）。

#### P2 进度（2026-12-04，第三十五刀：凭据与文件落盘）

`crates/mineradio-core/src/credential_store.rs`（326 行 / 5 条单测）+
`tests/credential_store_recorded.rs`（**88 条回放**）+ `scripts/record-credential-store.js`（314 行）。
无新依赖（`base64` 早就在）。

| 函数 | 搬了什么 |
|---|---|
| `is_credential_envelope` | `isEncryptedEnvelope`：类型守卫 + 24 码元门槛 + 前缀 |
| `split_credential_envelope` / `join_credential_envelope` | `MR1` + base64(iv 12B / tag 16B / ct) 的切分与重拼 |
| `default_credential_key_path` | `defaultKeyPathFor`：同目录 `.credential-key`，含 `dirname` / `join` 的 posix 语义 |
| `encode_master_key_envelope` / `decode_master_key_envelope` | `MRK1:` + base64（DPAPI 密文必须 base64，见下） |
| `resolve_cookie_file` | `getCookieFile` 系列：`process.env[KEY] \|\| 默认路径` |
| `refresh_cookie_store` | `refreshConfiguredCookieStore`：`.file` 变了或 `force` 才重读 |
| `save_cookie_store` | `saveConfiguredCookieStore`：先字符串化再落盘 |

没搬的是真正的 IO 与加解密：`readConfiguredCookieFile` / `writeConfiguredCookieFile`、
`encryptCredential` / `decryptCredential`（依赖 Electron `safeStorage`）、`ensureMasterKey`。
录制时这三类用替身钩子（`__setReadValue` / `__takeWrites`）把「读了什么、写了什么」记进结果，
这样 `.file` 缓存失效的判定才是可观测的。

**这一刀记下两条不能猜的硬事实：**

1. **主密钥信封必须 base64。** DPAPI 输出是随机字节，直接当 UTF-8 存会把非法序列替换掉
   （实测 64 B → 113 B），读回来永远解不开 —— 于是下次启动静默换一把新密钥，
   之前加密的凭据全部报废。`MRK1:` 不是装饰。
2. **`credential-crypto.js` 可以安全 `require`**（顶层只定义变量与函数，不碰文件也不碰
   `safeStorage`），所以 `isEncryptedEnvelope` / `defaultKeyPathFor` 直接调真模块；
   只有 `encodeKeyBlob` / `decodeKeyBlob` 没进 `module.exports`，才需要切片 + `extractConst('KEY_FILE_MAGIC')`。

四个照直觉必错的点（模块头部有全文）：

1. **门槛 24 是按 UTF-16 码元算的**，不是字节、也不是 `MAGIC.length`：21 字符的 `MR1…`
   是 `false`、24 字符才是 `true`（`js_len`）。
2. **`path.dirname('a')` 是 `'.'`**，而 `path.join('.', '.credential-key')` 会把 `./` 吃掉。
   两步都不能用 `Path::parent()` 顶替。
3. **`typeof text !== 'string'` 先把数组挡掉**：`decodeKeyBlob(['MRK1:AAAA'])` 是 `null`，
   不守的话 `String([...])` 正好拼出合法信封，会被当字符串解出来（Rust 的 `js_string` 也这么拼，
   所以这条必须靠守卫而不是靠「拼不出来」）。
4. **`decodeKeyBlob` 先 `trim()` 再判前缀**，且 `blob.length ? blob : null` ——
   `MRK1:` 后面接非法 base64 时 `Buffer.from` 给空 Buffer，同样归 `null`。

| 变异 | 结果 |
|---|---|
| 信封门槛 24→20 | 红 |
| 信封前缀放宽到 `MR` | 红 |
| 信封前缀比较用 `contains` 而不是 `starts_with` | 红（补「前缀在中间 / 在末尾」样本后才红） |
| `split` 长度门槛 24→20 | 红（补「总 20 / 27 字节」样本后才红） |
| `split` 的 tag 起点错位 | 红 |
| `split` 不去 `MR1` 前缀 | 红 |
| `dirname` 根目录返回空串 | 红 |
| `dirname` 无斜杠返回空串（`.` → `""`） | **绿（语义等价，不可观测）** |
| `join` 点目录不走特例 | 红 |
| `keyPath` 不归一反斜杠 | 红 |
| `keyPath` 空串不兜底成 `.` | 红 |
| `decodeKey` 不 trim | 红 |
| `decodeKey` 空 blob 也返回 | 红 |
| `decodeKey` 非字符串也处理 | 红（补「数组包着合法信封」样本后才红） |
| `resolve` 不判空 | 红 |
| `refresh` 忽略 `force` | 红 |
| `refresh` 文件比较方向反了 | 红 |
| `save` 不做字符串化 | 红 |
| `encodeKey` 直接写十六进制不 base64 | 红 |

**19 个变异，18 红。** 唯一不可观测的一条：`posix_dirname` 的无斜杠分支返回 `"."` 还是 `""`
—— 它唯一的调用方 `posix_join` 把两者走同一分支（`dir == "." || dir.is_empty()`），
所以任何输入下输出都一样，属于「改坏了测不出来但也没改坏」。

闸门：`cargo test -p mineradio-core`（**37 个测试二进制全绿、共 362 passed**）、
`clippy --all-targets -D warnings` 干净、`cargo fmt --check` 干净、
`npm run test:ci` 194 passed、`npm run check:quick` 全过、**全部 32 个 `*:check` 脚本一致**
（新增 `credential-store-cases.jsonl` 88 条，已接进 `package.json` 与 CI）。

#### P2 进度（2026-12-04，第三十六刀：`/api` 路由表与分发判定）

`crates/mineradio-core/src/api_routes.rs`（375 行 / 6 条单测）+
`crates/mineradio-server/src/api.rs`（270 行 / 6 条单测）+
`tests/api_routes_recorded.rs`（5 条回放）+ `scripts/record-api-routes.js`（287 行）+
`mineradio-server/src/lib.rs` 的分发改写（+247 −32）。无新依赖。

**这一刀解决的是一个「数不清」的问题。** `server.js` 的分发是一条约 2,400 行的
`if (pn === '…')` 链，没有注册表。于是「一共有哪些路由」「哪几条校验 HTTP 方法」
「方法不符时回什么」这三件事只能靠数代码 —— 而前端是拿路径硬拼 `fetch()` 的，
少一条就是一片功能静默失效、多一条是能被跨站打的空门。

做法：把 if 链**录成数据**。按顶层 `\n  if (` 切分支（更深缩进的 `if` 属于分支内部），
每个分支收集 `pn === '…'` 字面量、`req.method !== '…'` 守卫、以及 405 应答体
（用 `new Function` 求值 —— 那几行都是纯字面量对象，求值才逐字节真实）。
Rust 侧的表逐条对齐，`npm run apiroutes:check` + 回放测试双向钉住。

| 文件 | 内容 |
|---|---|
| `api_routes` | 127 条路由（125 `/api` + `/` + `/favicon.ico`）、14 条方法守卫、8 条彩蛋保护、门判定 |
| `api`（server） | `resolve_api` 纯判定 + `send_json` 五头 + 423 / 501 应答 |
| `lib.rs` | `/api` 与 `/api/{*rest}` 改走 `api_dispatch`；`GateConfig` 启动时定门配置 |

**四个不能猜的事实：**

1. **只有 14 条路由校验方法，且全是 `POST`**，其余 113 条 GET / POST 通吃。
   axum 里不能"顺手"拆成 `get()` / `post()` —— 前端有拿 POST 打 `/api/search` 的地方。
2. **405 应答体有五种形状**：`{ok,error}` / `{accepted,error}` / `{provider,success,error}` /
   `{provider,ok,reason}` / `{active,handled,error}`。统一成一种会把前端错误分支打歪，
   所以逐条存原文（连键序一起）。
3. **未登记的 `/api/*` 不是 501 而是纯文本 404**：JS 里它掉到静态分支，最终
   `Not Found`。这个差别决定了前端看到的是"接口不存在"还是"接口没搬"。
4. **彩蛋门的兜底方向是反的**：门文件路径为空 → **恒放行**（浏览器直跑服务的状态）；
   文件读不出来 / JSON 非法 → **恒拒绝**。写反了要么登录永远可用、要么永远不可用。

另外 `JSON.parse(text) || {}` 这条兜底在 Rust 里其实是**冗余**的（`Value::get` 对
非对象返回 `None`，等价于空对象），变异测试里它确实测不出来 —— 记在下面表里。

| 变异 | 结果 |
|---|---|
| 表：少一条路由 / 多一条路由 | 红 ×2 |
| 表：方法守卫改 GET / 多给一条 / 少一条 | 红 ×3 |
| 表：405 体换形状 | 红 |
| 彩蛋集合：换掉一条 / 重复一条 | 红 ×2 |
| 门版本号常量改字 / 环境变量名改字 | 红 ×2 |
| 门：未配置也拒绝 | 红 |
| 门：读失败当放行 / 非法 JSON 当放行 | 红 ×2 |
| 门：不校验 `cookieResetVersion` | 红 |
| 门：`resetComplete` 用宽松真值 | 红 |
| 门：`unlocked` 用宽松真值 | 红（补「`'yes'`」样本后才红：原来只有 `false` 一条假值样本） |
| 门：去掉 `\|\| {}` 兜底 | **绿（语义等价：`Value::get` 对非对象本就返回 `None`）** |
| 查表：二分比较方向反了 | 红 |
| 守卫比较大小写敏感 / 守卫无条件拒绝 | 红 ×2 |
| 分发：未知路径也当未实现 | 红 |
| 分发：先判守卫再判彩蛋门 | **绿（语义等价：两个集合当前无交集）** |
| 分发：405 体恒空对象 / 彩蛋门方向反了 | 红 ×2 |
| 门文件：空串也当配置了 / 门版本空串直接用 | 红 ×2 |
| `send_json` 漏掉 `pragma` | 红 |
| 423 体 `error` 改字 / 501 体缺 `reason` | 红 ×2 |

**29 个变异，27 红。** 两条绿的都写清了为什么测不出来（想测出来得先给数据加交集）。

这一刀的变异脚本还立了两条规矩，写在这里免得下次重犯：

- **基线自检**：先跑一遍未变异的测试，必须绿才继续。上一次跑超时被 SIGTERM 打断，
  源码留在改坏的状态，下一轮的"全红"全是假的（20 条里 19 条假红）。
- **任何退出路径都还原**：`try/finally` 兜住整个循环，用启动时的快照回写，
  而不是每条各自回写 —— 被打断时前者才生效。
- **两个测试目标都得跑**：`rejects_method` / `find_api_route` 的单测在 lib 里
  （`--lib`），405 应答体的逐条比对只在集成测试（`--test`）里。只跑一个，
  查表方向反了、守卫恒拒绝这类都会假绿。

闸门：`cargo test -p mineradio-core -p mineradio-server`（**41 个测试二进制全绿、共 391 passed**）、
`clippy -p mineradio-core -p mineradio-server --all-targets -D warnings` 干净、
`cargo fmt --all --check` 干净、`npm run test:ci` 194 passed、`npm run check:quick` 全过、
**全部 33 个 `*:check` 脚本一致**（新增 `apiroutes:check`，已接进 CI；
`API_ROUTES` 挂了 `#[rustfmt::skip]` —— 它是数据表，一条一行才和 fixture 对得上）。

⚠️ `cargo clippy --workspace` 会在 `mineradio-desktop` 上因 `tauri::generate_context!`
失败（缺构建期资源），与本次改动无关；闸门用 `-p mineradio-core -p mineradio-server`。

#### P2 进度（2026-12-04，第三十七刀：音频 / 封面代理与本地 handler）

`crates/mineradio-core/src/audio_proxy.rs`（444 行 / 6 条单测）+
`crates/mineradio-server/src/handlers.rs`（240 行）+ `tests/audio_proxy_recorded.rs`
（**167 条回放** / 2 条测试）+ `scripts/record-audio-proxy.js`（250 行）+
`mineradio-http` 的 `request_bytes`（+77）+ `mineradio-server/src/lib.rs`（+487 −44）。

**这是 `server.js` 十刀里的最后一刀。** 它把"全线 501"变成"能出声"：`/api/audio` 真的
转发字节（含 Range）、`/api/cover` 真的取回封面，另外四条纯本地路由也认领了。

| 函数 / 路由 | 搬了什么 |
|---|---|
| `audio_proxy_headers` | Referer 按域名白名单猜（网易云 / QQ / 汽水 / 酷狗，**酷狗那档覆盖前两档**）+ Range 透传 |
| `kugou_audio_referer` | `kugou.com` 域专用 Referer |
| `audio_content_type_for_url` | **先看 URL 后缀再看上游**：上游给 `application/octet-stream` 时浏览器不肯播 |
| `audio_range_plan` | `sendAudioBuffer` 的区间与三态（200 / 206 / 416） |
| `audio_upstream_headers` / `cover_response_headers` | 转发头；封面允许长缓存、音频一律 `no-store` |
| `is_valid_cover_url` | `/^https?:\/\//i`（正则从源码抠出来重新构造） |
| `/api/update/{download,patch}{,/status}` | 恒定 410 `UPDATE_EXTERNAL_ONLY` |
| `/api/listen/total` | 非网易云直接 `{supported:false}`；网易云要登录态 → 仍 501 |
| `HttpClient::request_bytes` | 新接口：状态码 / 头 / 字节都交出来，**>= 400 不报错**（代理要原样转发） |

**四个不能猜的事实：**

1. **`audioProxyHeadersFor` 的三档 Referer 是有顺序的**：QQ → 汽水 → 酷狗，酷狗最后判并覆盖。
   顺序写错会让两家同时 403（它们都校验 Referer 白名单）。
2. **Content-Type 的兜底是 `audio/mp4` 不是 `audio/mpeg`**：`sendAudioBuffer` 里
   `contentType || 'audio/mp4'`；而 `audioContentTypeForUrl` 的兜底才是 `audio/mpeg`。
   两个兜底不一样，很容易串。
3. **`bytes=-500`（尾 500 字节）被当成 `start=0,end=500`** —— 这是 JS 的已知 bug。
   照抄比"修好"安全：修了会让两版对同一个请求回不同的字节区间。多区间
   （`bytes=0-9, 20-29`）与非法值一律整段 200，也是同一处 `exec()` 失败的后果。
4. **`&Request` 不能带过 `await`**：`axum::body::Body` 是 `Send` 但不是 `Sync`，于是
   `&Request<Body>` 不是 `Send`，整个 handler 的 future 就不是 `Send`，axum 直接拒绝
   注册（报错在 `.route(...)` 那一行，和真正的原因隔着两层）。Range 必须在 await 前
   取成 owned `String`。

**已知偏差（写在这里免得当成 bug 找）：**

> 2026-12-10 第七十刀：本条已修正 —— `/api/audio`、`/api/cover` 改为流式，`#auth=` 接本地解密，
> `bytes=-500` 改为 RFC 7233 后缀语义。以下保留为当时的分析记录，现状见 STATUS §3.2。

- **两条流都是整段缓冲**（JS 是一边收一边吐）。一首 40 MB 的 FLAC 会整份进内存，
  首字节延迟也变成"整首下载完"的延迟。换成流式要再给 `HttpClient` 加 `bytes_stream`，
  并把 Node 那套"空闲 9 秒 / 12 秒"的超时重新表达一遍 —— 独立一刀，留到 P4 音频专项。
- **汽水加密音频（URL 带 `#auth=`）没走本地解密**，直接按普通音频转发。表现为那个源
  可能放不出来（前端拿到密文），不会静默出错。解密器（`qishui_decrypt`）已搬完，
  缺的是把它接到这条路由上。
- **只认领了 6 条路由**：其余 119 条仍是 501 桩。**各平台出网 handler（网易云 / QQ /
  酷狗 / 汽水 / Spotify / Apple Music 的搜索、歌单、点赞、评论）不在这一刀里** ——
  它们每一条都要真实账号才能验证，属于 P3 的活，不是"再搬几千行"能代替的。

| 变异 | 结果 |
|---|---|
| 默认 Referer 换成 QQ | 红 |
| 酷狗那档不再覆盖 | 红 |
| 只认 `qq.com` 不认 `qpic.cn` | 红 |
| 汽水少认 `douyin` | 红 |
| 域名不转小写（`host_of`） | **绿（语义等价：`Url::parse` 已按 WHATWG 把小写化 host）** |
| 空 Range 也带上 | 红 |
| flac 判成 mpeg / 不认 m4a / 上游优先于后缀 / 兜底改 ogg | 红 ×4 |
| 只认小写 `bytes=` | 红 |
| 多区间也当有效（`-` 计数判定） | 红 |
| `end` 不夹到 `total-1` | 红 |
| `start >= total` 不单独判 416 | **绿（等价：`end` 夹紧后 `start > end` 已经成立）** |
| 206 的 Content-Length 差一 / 416 的 Content-Range 改字 / 206 的少了 `/total` | 红 ×3 |
| 整段 Content-Length 用 `u8` 截断 | 红 |
| `sendAudioBuffer` 兜底改成 mpeg | 红 |
| 空串封面 URL 也算合法 | **绿（等价：长度 0 本就过不了前缀比较）** |
| 只认小写协议 / 不要求 `://` / 不认 https | 红 ×3 |
| 酷狗 referer 不转小写 | **绿（同 host 归一化）** |
| 不转 Content-Range | 红 |
| 不转 Content-Length | **绿（等价：整段缓冲后 axum 按实体长度补同一条头）** |
| 音频 `Cache-Control` 改成可缓存 / 封面 `max-age` 改短 | 红 ×2 |

**28 个变异，23 红。** 五条绿的都写清了原因 —— 其中三条是 `url` crate 或前缀比较本身
就等价，一条是 `end` 夹紧的连带结果，一条是"整段缓冲"带来的可观测性丧失。

补充两条变异脚本的规矩（接上一刀）：域名/协议这类**大小写**变异要用真域名样本
（`TRACK.KuGou.COM`），否则只会在默认分支上打转;而"透传头是否存在"在整段缓冲的
实现里天然不可观测 —— 这类变异应该记成等价，而不是硬造一个假样本让它变红。

闸门（**只跑到一半，见下**）：

| 闸门 | 结果 |
|---|---|
| `clippy -p mineradio-core -p mineradio-server -p mineradio-http -p mineradio-log --all-targets -- -D warnings` | ✅ 干净（clippy 在 cargo test 炸掉之前就跑完了） |
| `cargo fmt --all --check` | ✅ 干净 |
| `npm run audioproxy:check` | ✅ 167 条一致 |
| `cargo test -p …`（四 crate） | ❌ **未跑通**：磁盘满 → `os error 112` |
| `npm run test:ci` / `check:quick` / 全部 `*:check` | ⚠️ **本轮未重跑**（环境坏了，见下） |

⚠️ **这一刀的测试闸门没有验过，不能算绿。** 下次开工第一件事就是补跑上表三项，
跑完才准往下接。

**2026-12-04 环境事故（连累闸门，与代码无关）：**

1. **E: 盘被 `target/debug/build` 吃满**（15 GB / 64 GB 分区，只剩 7.3 MB），
   `cargo test` 报 `failed to build archive … 磁盘空间不足 (os error 112)`。
   删 `target/debug/build` 后回收到 3.3 GB，但 **`mineradio-core` / `-log` /
   `-http` / `-server` 四个目录里有十来个 `.o` / `.pdb` / `.rmeta` 删不掉，
   报「拒绝访问」** —— 文件处于 delete-pending 态，句柄被别人占着。
   实测 ACL 正常（owner = `shao`，Authenticated Users 有 Modify）、可读、可新建，
   就是不能改不能删。这个占用者一直没找到（`tasklist` 里没有 rustc / cargo /
   测试二进制，只剩两个 `sandbox-cli`），怀疑是本会话的「修改备份」服务在复制
   这些产物时泄漏了句柄。
2. **C: 盘同时被吃满（0 字节可用）**，元凶是同目录下的会话备份
   `C:\Users\shao\.workbuddy\workspace\sessions\<id>\modify_backup_v2\commits`
   —— **7.7 GB 全是 `target/` 的 `.pdb`/`.exe`/`.rlib`/`.o` 副本**（269 个 pdb 就
   占 6.5 GB）。这等于每次动 Rust 代码，构建产物都被再备份一份到 C:。
   备份目录同样删不掉（同一个 delete-pending 症状），连 0 字节的旧日志都删不掉。
3. 结论：**这台机器现在处于"任何进程都不能删文件"的状态**，`cargo` 连
   "链接完删掉临时 `.rcgu.o`"这一步都过不去，所以第十刀之后**一行都没能重新编译**。
   换过 D: 盘新建 `CARGO_TARGET_DIR`（713 GB 空闲）也一样在删除那步炸——
   证明与空间、与具体目录都无关。

**处置与复验（2026-12-04 14:40）**：

1. ✅ 重启后句柄释放，delete-pending 消失；`cargo` 能正常删除并重建临时产物。
2. ✅ `target/debug/build` 已清，`target/` 现为 **6.5 GB**；E: 剩 8.6 GB，C: 剩 8.7 GB。
3. ⏳ `**/target/**` 还没加进 `excluded_backup_roots.json`（**下次动 Rust 前先加**，
   否则备份服务还会把 `.pdb` 副本写到 C:）。
4. ⏳ `CARGO_TARGET_DIR=D:\mrb-target` 暂缓：当前空间够用，换目标目录要全量重编。
5. ✅ **第三十七刀闸门已补跑，全部通过**（见下）。

| 闸门 | 结果 |
|---|---|
| `cargo test -p mineradio-core -p mineradio-server -p mineradio-http -p mineradio-log` | ✅ 49 个测试二进制全绿、**473 passed**，exit 0 |
| `cargo fmt --all --check` | ✅ 干净 |
| `clippy`（同四 crate，`--all-targets -D warnings`） | ✅ 干净 |
| 34 个 `*:check` | ✅ 34/34 一致 |
| `npm run test:ci` | ✅ 194 passed / 0 failed |
| `npm run check:quick` | ✅ All checks passed |

结论：第三十四 ~ 三十七刀**代码与闸门都成立**，只是尚未提交。
进度总览改看 **`docs/STATUS.md`**，本文件只保留施工细节。

#### P2 进度（2026-12-04，服务端 handler 接线第一刀：`/api/app/version`）

`crates/mineradio-core/src/app_info.rs`（`app_version_body` + 6 条单测）+
`tests/app_info_recorded.rs` + **18 条回放** + `scripts/record-app-info.js`（约 190 行）+
`mineradio-server` 的 `read_package_json` / `env_snapshot` / 一个 match 臂。零新依赖。

选它作为接线第一刀的理由：`/api` 里唯一一条**不读凭据、不出网**的路由，
却覆盖了 host 侧最基础的三件事 —— 读 `package.json`、取环境变量、把纯函数结果发出去。

**录制方式**：响应体是 `server.js` 里内联的对象字面量，所以录制器不照抄，
而是用花括号配平从源码里**抠出那段字面量**，再用 `new Function` 求值。
键序、JS 真值、原类型保留都是源码自己的行为。

| 变异 | 结果 |
|---|---|
| `version` 顺序改成 pkg 优先于 env | 红 |
| `first_truthy` 不看 JS 真值（取到就用） | 红（`name` 为空串的用例） |
| `manifestOverride` 改成"非 null 即真" | 红（`manifest: ''` 用例） |
| 缺省版本改成 `3.3.0` | 红 |
| `configured` 恒 `true` | 红（空包用例） |

**一条只有回放才抓得到的事实**：`readUpdateConfig` 的 `manifest` **只读环境变量**，
`package.json` 里的 `mineradio.update.manifest` 写了也不认 —— 按直觉"把包里的 manifest
也读上"会给前端一个假的 `manifestOverride: true`。这条写进了模块文档与单测
`package_level_manifest_is_ignored`。

闸门：`cargo test -p mineradio-core -p mineradio-server` 全绿、
`clippy -D warnings` / `fmt` 干净、**35 个 `*:check` 全一致**（新增 `appinfo:check`，已进 CI）。


#### P2 进度（2026-12-04，接线第二刀：`/api/beatmap/cache`）

缓存模块（第三十四刀）早已搬完，这刀只把它接到 HTTP 上：`beatmap_cache.rs` +211、
`handlers.rs` +243、`lib.rs` +158、新测试 `tests/beatmap_handler_recorded.rs` 92 行、
录制器 `scripts/record-beatmap-handler.js` 229 行、5 份 fixture。

**测试注入**：`AppState` 加了 `beat_cache_dir: Option<PathBuf>`，配
`start_with_beat_cache()` —— 并行测试不能改进程级环境变量（`MINERADIO_BEAT_CACHE_DIR`），
否则互相串。生产路径仍是「测试注入 > 环境变量 > `<项目根>/userdata/cache/beatmaps`」。

**录制器的双平台手法**：`path.parse` / `path.resolve` 平台相关，录制器用
`path.win32` / `path.posix` **双份产出**同一份 fixture，于是 Windows 开发机与 Ubuntu CI
结果一致，Rust 侧不依赖 `cfg!(windows)`。盘符判定（缓存不许落 C:）完全靠这一层。

**与 JS 的一处有意偏差**：缓存文件不是合法 JSON 时，JS 把 `JSON.parse` 的
`SyntaxError.message` 原样塞进 `reason`（文本随 V8 版本变），Rust 侧统一给
`BEAT_CACHE_READ_FAILED`。前端只把它当诊断字符串，不影响命中判定。


#### P2 进度（2026-12-04，接线第三刀：`/api/beatmap/cache/status`）

`beatmap_cache.rs` 新增 `beat_cache_status_body` + `truthy`、`handlers.rs` 新增
`beatmap_cache_status`、`lib.rs` 新增 1 条服务端测试、录制器
`scripts/record-beatmap-status.js`、fixture **20 条**、`package.json` +1、`ci.yml` +6。

选它的理由：依赖（`beatCacheRootInfo`）在第三十八刀里已经搬完并有 14 条回放钉着，
这刀只差一个纯映射 —— 三条候选里最小的一条。

**录制手法与前两刀不同**：这条路由的映射是 `if (pn === '/api/beatmap/cache/status') { … }`
里的**内联表达式**，没有具名函数可切（`extract-source-function.js` 只能切
`function name(`）。录制器改用「按 `if (pn === …)` 定位 → 同一套花括号配平（要跳过
字符串 / 注释 / 正则字面量）切出整块 → 包一层 IIFE 再 eval」。

🔴 **包 IIFE 不是多余的**：块里有一句裸 `return;`，不包的话它会从 `new Function`
造的工厂函数直接返回，捕获器永远拿不到东西（第一次写就踩了，`read is not a function`）。

于是 `expect` 仍然是 **JS 自己算的**，不是手抄复述 —— 复述会把手抄时的笔误一起固化进 fixture。

**三条要照抄的行为**：

| 行为 | 说明 |
|---|---|
| `reason` 的三元是**嵌套**的 | `!allowed` 优先于 `!available`：`allowed=false, available=true` 仍回 `C_DRIVE_DISABLED`（fixture 第 7/8 条钉着） |
| `dir` / `drive` **原样透传** | 不归一化、不兜底 —— 相对路径与空串都照回 |
| 键序 `enabled / dir / drive / reason / mode` | `serde_json` 开了 `preserve_order`；`Value` 的 `==` 不比较键序，所以单独一条测试钉 |

另外这条路由**没有方法守卫**（路由表 `guard: None`），任何方法都回 200 ——
服务端测试用 GET / POST / PUT / DELETE / HEAD 五种方法各验一遍。

| 变异 | 结果 |
|---|---|
| `enabled` 的 `&&` 改成 `\|\|` | 红（3 failed） |
| `reason` 两个分支调换（`!available` 优先） | 红（3 failed） |
| `mode` 判定改用 `allowed`（不看 `available`） | 红（2 failed） |
| `dir` 做归一化（`to_uppercase`） | 红（2 failed） |
| 键序调换（`drive` 与 `reason` 换位） | 红（1 failed） |
| `truthy` 把缺字段当 `true` | 红（1 failed） |
| `reason` 缺省从 `''` 改成 `TARGET_DRIVE_UNAVAILABLE` | 红（2 failed） |
| `enabled` 字段整个删掉 | 红（5 failed） |

闸门：`cargo test` 四 crate **52 个二进制 / 492 passed**、`fmt` / `clippy` 干净、
**37 个 `*:check` 全一致**（新增 `beatmapstatus:check`，已进 CI）、
`test:ci` 194、`check:quick` 全过。

#### P2 进度（2026-12-04，接线第四刀：`/api/cuefield/feedback`）

新增 `cuefield_feedback.rs`（1,616 行）、`handlers.rs` 的 `cuefield_feedback`、
`lib.rs` 1 条服务端测试 + `AppState.cuefield_feedback_file`、录制器
`scripts/record-cuefield-feedback.js`（988 行）、三份 fixture 共 **274 条**、
`package.json` +1、`ci.yml` +2、**新增两个依赖** `icu_collator` / `icu_locale_core`。

选它的理由：这是剩下**唯一**「纯本地、不出网、不碰凭据且真有功能」的路由。
`/api/platform/capabilities` 要读凭据存储（碰红线）、`/api/custom-source/resolve`
在 Tauri 侧恒走「未启用」分支（那是行为退化伪装成 parity）、`/api/weather/*` 要出网、
Spotify CDP 那组要搬整个会话状态机。

🔴 **这一刀的硬骨头是 `localeCompare`**：`finalizeBuckets` 的第三级 tiebreak 是
`a.key.localeCompare(b.key)` —— ICU collation，**不是字节序**。而 `byPair` 的桶键是
**歌名**（`晴天 -> 稻香`），必然含中文。实测差异：

| 输入 | `localeCompare`（zh-CN） | 字节序 |
|---|---|---|
| 8 个中文/ASCII 混合桶键 | `_x → 123 → 北京 → 七里香 → 晴天 → A → abc → Zebra` | `123 → A → Zebra → _x → abc → 七里香 → 北京 → 晴天` |

**先做 spike 再决定**（`ztest/collation-spike`，已 gitignore）：`icu_collator` 2.4 的
zh-CN / en-US 结果与 V8 **逐项一致**，才敢引进来。手写比较器必错 —— 中文按拼音、
标点前置、大小写只作次级权重。

> 2026-12-10 第七十刀：已改为跟随宿主 locale（`MINERADIO_LOCALE` → 进程 env → Windows API → zh-CN 兜底）。
> 以下保留为当时的权衡记录，现状见 STATUS §3.2。

⚠️ **locale 固定成 zh-CN 是显式选择，不是 bug**：JS 的 `localeCompare` 不带参数时用
**宿主默认 locale**，所以同一份数据在 zh-CN 与 en-US 机器上桶序不同。Rust 侧固定 zh-CN，
理由三条：录制机是 zh-CN（fixture 钉的就是这个行为）、产品面向中文用户、
Rust 侧没有可靠的「当前 locale」来源（进程 locale 与 Node 的 ICU 默认 locale 未必一致，
猜错比固定更糟）。后果已记进 STATUS.md 的已知偏差第 4 条。

另一处 `failedSamples` 的 `String(createdAt).localeCompare(...)` 键是 ISO 时间串，
**collation 与字节序等价**（`js.rs` 里有测试钉着），但仍统一走 `locale_compare` 以免两处语义分叉。

**录制手法**：`cuefield/feedback-log.js` 顶层只有 `require('fs')` / `require('path')`
和一个正则常量，**没有任何副作用**，所以**直接 require** —— 比切片更忠实
（切片会漏掉模块级的 `CUEFIELD_VERSION_IDENTIFIER`，而 `feedbackCohort` 的正则判定正依赖它）。
切片库存在的理由是 `server.js` 顶层会读四份 cookie（safeStorage 红线），这个模块不适用。

🔴 **踩到的两个序列化陷阱**（都是 JSON 表达不了 JS 值导致的）：

1. **`undefined` 与 `null` 在数组里行为不同**：`Number(null)` 是 `0`（有限）、
   `Number(undefined)` 是 `NaN`（`every(isFinite)` 为假）。而
   `JSON.stringify([undefined, 1])` 写成 `[null, 1]` —— 回放会拿另一条输入去对另一份 expect。
2. **`NaN` 也一样**：`JSON.stringify([NaN, 1])` **同样**写成 `[null, 1]`。

解法：录制器用 `nonFinitePaths` 标注这类位置，回放把它们还原成 NaN。
**还原载体是字符串 `"NaN"`** —— `serde_json` 表达不了 NaN（`json!(f64::NAN)` 会直接变成
`Null`、`Number::from_f64(NAN)` 给 `None`），而 `js_number("NaN")` 正确得到 NaN。

逐类核对后确认：**只有 `preferredExitRange` 的数组元素位置**有差异；标量位置
（`score` / `fakeOutMs` / `bridgeBars` / `selectedBars` / `repeatedLineCount` /
`sustainedEnergy` / `presentValue`）的 `null` / `undefined` / `NaN` 三者行为**全部一致**，
不需要标注。

**另两处要照抄的行为**：

| 行为 | 说明 |
|---|---|
| `compactList` **截断但不去重** | `lyricLinkReasons` 用它；去重是 `compactRejectionReasons` / `compactRouteReasons` 才有的（那两个走 `Array.from(new Set(...))`）。第一版我混用了，fixture 立刻红 |
| 默认参数只对 `undefined` 生效 | `pair` / `transition` 收到**显式 `null`** 时 JS 抛 V8 的 `TypeError`（文本随版本变），Rust 回稳定的 `CUEFIELD_NULL_ARGUMENT`。缺键 / `undefined` 则走 `{}` —— `Value` 层面分不开两者，所以入口按「键是否存在」判 |

**14 处变异全部变红**（含 `locale_compare` 换字节序、桶排序三级优先级各自反向、
`byPair` / `failedSamples` 的 `slice(0,20)` 去掉、`lyricLinkReasons` 改成去重、
`rating` 放过 4（越界 panic）、`passRate` 不 round、cohort 正则放开、
`compactString` 截断长度、键序调换、null 不再拒绝、`preferredExitRange` 提前拒 null）。

⚠️ 变异 7 一开始报「0 failed」—— 查下来是**我的 python 替换静默失败**（`assert` 拦住但
没传播），不是测试漏洞。精确匹配缩进重做后确实红（越界 panic + 2 failed）。

闸门：`cargo test` 四 crate **53 个二进制 / 520 passed**、`fmt` / `clippy` 干净、
**38 个 `*:check` 全一致**（新增 `cuefieldfeedback:check`，已进 CI）、
`test:ci` 194、`check:quick` 全过。

🔴 **纯本地候选到此用尽**：剩下 114 条 `/api` 每一条都要么出网、要么读凭据、
要么依赖 Tauri 侧还没有的运行时。下一刀开始必须接 `HttpClient` + 真实账号验证。
#### P2 进度（2026-12-04，接线第五刀：`/api/update/latest`）

**这是第一刀「出网编排」**。新增 `update_fetch.rs`、`handlers.rs` 的 `update_latest`
+ `ReqwestUpdateIo`、`lib.rs` 1 条服务端测试、录制器 `scripts/record-update-latest.js`、
常量模块 `scripts/lib/release-note-constants.js`、fixture **32 条**、`package.json` +1、
`ci.yml` +2。

选它的理由：三条线路的**纯函数早搬完了**（`update_check.rs` 里 `parseLatestYmlUpdateInfo` /
`normalizeManifestUpdateInfo` / `localUpdateFallback` / `classifyUpdateError` /
`uniqueDownloadCandidates` 全有回放），**不需要任何账号凭据** —— 只差「拼 URL → 发请求 →
交给纯函数」这一层。

### 路子：trait 注入 + 编排级回放

```text
fetchLatestUpdateInfo()
  ├─ UPDATE_CONFIG.manifest 有值        → fetchManifestUpdateInfo（URL 或本地文件）
  ├─ !configured || provider != 'github' → localUpdateFallback（不出网）
  └─ GitHub API /releases/latest
       ├─ 2xx → 解析 JSON → 应答
       └─ 失败 → fetchLatestYmlUpdateInfo(reason)
                   ├─ 成功 → parseLatestYmlUpdateInfo
                   └─ 失败 → localUpdateFallback
```

HTTP 走 `UpdateIo` trait（照 `dj_pipeline::AudioIo` 的路子，不加 `Send` 约束）。
录制器把 `fetch` 换成按脚本应答的桩，回放用一个假客户端 —— 断言两件事：
**请求序列**（URL + header + 超时）与**最终应答**（逐字）。

### 🔴 最容易搬错的一处：两条失败路径的 `reason` 不同

它们在 JS 里是**不同语法位置**，各自吃什么完全不一样：

| 情形 | JS 位置 | `reason` | yml 也失败时最终 `reason` |
|---|---|---|---|
| 传输层抛错（DNS / 超时） | 最外层 `catch (err)` | `err.message` | **yml 的聚合文本**（`fallbackErr.message \|\| reason`） |
| 非 2xx | `if (!resp.ok)` 里的 `catch (_)` | `'GitHub Releases ' + status` | **`GitHub Releases <status>`**（下划线参数，不看 yml 的错误） |

`UpdateResponse` 把传输层错表达成 `error: Some(..)` 且 `ok()` 为 false，所以**不能只靠
`!ok()` 判定** —— 那样会把上面两条抹平。第一版就是这么写的，fixture 把两条都抓出来了。

### 🔴 切片库的真缺陷

`extract-source-function.js` 原来从 `function name(` 开始切，**丢掉 `async ` 前缀** ——
切出来的 `fetchWithTimeout` 里 `await` 直接语法错。已改成往回看一个 token。
对其它录制器是纯增益（它们切的全是同步函数，行为不变，已复跑确认 fixture 未漂移）。

### 🔴 模板字符串会吃掉反斜杠

把 `RELEASE_*` 那几个正则直接写进录制器的模板字符串 preamble，`\d` 会被解析成 `\d`、
`\d` 变成 `d` —— 正则全废。**而废掉的后果极其隐蔽**：样板行不过滤 → `notes` 多一条 →
应答看起来"正常"，只是摘要错了，测试还绿着。第一版就踩了。

解法：常量放 `scripts/lib/release-note-constants.js`（普通 JS 文件），录制器 `require` 它、
`preambleSource()` 用 `RegExp.prototype.toString()` 渲染，不经过模板字符串转义。

### 11 处变异全部变红

API / yml 的超时值、两条失败路径合并、`configured=false` 也出网、manifest 优先级去掉、
UA 版本号写死、`Accept` 改成 `*/*`、`updateAvailable` 用 `>=`、notes 空时不用 fallback、
`downloadPageUrl` 永远用 htmlUrl、镜像候选顺序反转。

### 闸门

`cargo test` 四 crate **54 个二进制 / 527 passed**、`fmt` / `clippy` 干净、
**39 个 `*:check` 全一致**（新增 `updatelatest:check`，已进 CI）、
`test:ci` 194、`check:quick` 全过。

⚠️ **「不出网」的路由到此用尽**：剩下 113 条每一条都要读账号凭据或依赖 Tauri 侧
还没有的运行时。但**出网编排的路子已经趟出来了** —— `UpdateIo` 那套 trait 注入 +
假客户端 + 编排级回放可以直接复用到平台搜索。
#### P2 进度（2026-12-04，接线第六刀：`/api/search`）

**出网编排的第二刀**，验证「那套 trait 注入可以复用」不是空话。新增
`netease_search.rs`、`handlers.rs` 的 `netease_search` + `ReqwestNeteaseIo`、
`lib.rs` 1 条服务端测试、录制器 `scripts/record-netease-search.js`、
fixture **30 条**、`package.json` +1、`ci.yml` +2。

选它的理由：网易云搜索的**加密构造**（`build_request`）与**字段映射**
（`map_song_record`）早在 `netease_request.rs` / `netease_mapping.rs` 里搬完并有回放
（29 条 + 若干映射回放），`/api/cloudsearch/pc` 这个 URI 的 data 只有五个字段。
而且 **cookie 是可选的** —— 未登录也能搜，所以这条不碰凭据红线。

### 桩卡在 data 层，不卡在加密字节

`cloudsearch` 内部走 `createRequest`，会做 AES 加密与随机 `requestId`，每次都不一样，
没法逐字比对。加密本身由 `netease_request` 的既有回放钉着；这一刀验的是
**加密之前**的 data 与**解密之后**的消化，所以桩替换的是 `cloudsearch` / `song_detail`
这两个函数本身，记录 `query`。

🔴 **代价**：`type` / `total` 是 `NeteaseCloudMusicApi/module/cloudsearch.js` **内部**补的，
桩看不到它们。所以 fixture 的 `query` 只记 `{s, limit, offset, hasCookie}`，
那两项由 Rust 侧的 `cloudsearch_payload_is_the_expected_shape` 单独钉。

### 三处照抄 JS 的「看着像 bug」的行为

| 行为 | 说明 |
|---|---|
| `songs` 判 truthy **不判数组** | `result.songs ? result.songs : []`。所以 `songs: 'nope'` 会原样取出来，紧接着 `.map()` 抛 `TypeError: songs.map is not a function`。给空数组是"更友好"，但与 JS 不同 —— 前端拿到的是 500 vs 空列表 |
| `missing` 不过滤空 id | `mapSongRecord(null)` 产出的 `id` 是 `undefined`，照样进 `missing`，于是 `join(',')` 带出前导逗号（`',1005'`） |
| 传输层抛错要 `Err` 不是 502 | `NeteaseCloudMusicApi` 的 `.catch` 会 `reject`，于是 `cloudsearch(...)` 抛异常、冒泡到路由 catch 成 500。返回「502 + 空列表」是另一回事 |

### `parseInt` 不是 `Number`

`limit = Math.max(1, Math.min(50, parseInt(q.limit || '20', 10) || 20))`。用 `js_number`
会错：`parseInt('12abc', 10)` 是 12，`Number('12abc')` 是 NaN。所以手写了
`node_parse_int`（跳空白、可选符号、读到非数字为止）并有专门单测。

### 8 处变异全部变红

`limit` 上限 50→100、下限 1→0、`parseInt` 换成 `Number`、`SPECIAL_STATUS_CODES` 去掉 400、
封面回填条件反转、`type` 改 10、非数组 `songs` 给空数组、回填失败时清空结果。

⚠️ 第一轮变异里 4 号报「0 failed 但 exit=101」—— 查下来是 `cargo test` 的参数顺序写错
（`--lib` 放在 `--test` 后面）导致编译失败，不是测试漏洞。重做后确实红。

### 闸门

`cargo test` 四 crate **55 个二进制 / 539 passed**、`fmt` / `clippy` 干净、
**40 个 `*:check` 全一致**（新增 `neteasesearch:check`，已进 CI）、
`test:ci` 194、`check:quick` 全过。

⚠️ 接线时既有三条测试把 `/api/search` 当「未搬移应 501」的样本，换成 `/api/lyric` 了。
#### P2 进度（2026-12-05，接线第七刀：`/api/lyric`）

新增 `netease_lyric.rs`（纯函数 + 编排 + 缓存）、`handlers.rs` 的 `netease_lyric` +
`ReqwestLyricIo`、`AppState.lyric_cache`、`lib.rs` 1 条服务端测试、录制器
`scripts/record-netease-lyric.js`、fixture **13 条**、`package.json` +1、`ci.yml` +2。

### 两趟并发 + 合并

`lyric_new`（`/api/song/lyric/v1`）给逐字歌词，`lyric`（`/api/song/lyric`）常带翻译。
原先是串行，而「没有翻译」最常见 —— 并发后首屏等待从 `sum` 变 `max`。
`Promise.allSettled` 用 `futures_util::future::join` 表达（依赖早就在）。

### 🔴 缓存与 in-flight 合流不进 fixture

它们是有状态的（`Map` + `Date.now()`），录进去就得冻结时钟、模拟并发，脆且不可读。
所以 fixture 的粒度是「给一对应答 → 产出 payload + 合并后 body」，
缓存行为由 Rust 侧单测直接钉（TTL / 上限 / 空结果不存 / 重复写不改序）。

### 🔴 输出字段名与输入不同

`lyricPayloadFromBody` 的输入 `body` 用 `lrc` 这个键，**输出用 `lyric`**：
`{ lyric: body.lrc.lyric, tlyric: …, source }`。两个字面量不一样，抄错前端就拿不到歌词。
第一版就写成了 `lrc`，fixture 立刻红。

### 🔴 缓存必须放 `AppState`

JS 的 `lyricResponseCache` 是模块级 `Map`，跨请求共享。Rust 侧如果在 handler 里
`LyricCache::new()`，每次请求一个新缓存 —— 等于没缓存，而且不能报错（只是慢）。

### 🔴 断言里不能复用常量本身

第一轮变异里「TTL 10min → 5min」「上限 200 → 100」没红：单测断言写的是
`LYRIC_RESPONSE_TTL_MS`，常量一改断言跟着改，两边一起漂。改成**字面量**
（`600_000.0` / `200`）后立刻红。这是写常量单测的通病，值得记一笔。

### 8 处变异全部变红

`source` 拼接、补缺条件反转、TTL、上限、空结果也缓存、`lyric_new` 的 Err 当成功、
payload 的 `lyric` 改回 `lrc`、重复写刷新顺序。

闸门：`cargo test` 四 crate **56 个二进制 / 559 passed**、`fmt` / `clippy` 干净、
**41 个 `*:check` 全一致**（新增 `neteaselyric:check`，已进 CI）、
`test:ci` 194、`check:quick` 全过。

⚠️ 接线时「未搬移样本」又从 `/api/lyric` 换成了 `/api/song/comments`（上一刀刚换到 lyric）。
#### P2 进度（2026-12-05，接线第八刀：`/api/album/detail`）

新增 `netease_album.rs`、`handlers.rs` 的 `netease_album_detail` + `ReqwestAlbumIo`、
`lib.rs` 1 条服务端测试、录制器 `scripts/record-netease-album.js`、fixture **26 条**、
`package.json` +1、`ci.yml` +2。`netease_search::node_parse_int` 顺手导出复用。

### 🔴 内部又夹逼了一次

路由层已经 `Math.max(10, Math.min(120, parseInt(…)))` 过一次，
`handleNeteaseAlbumDetail` **自己还夹一次**（`const num = Math.max(10, …)`）。
两道都在 —— 少一道就会在「路由传了合法但很小的值」时与 JS 不同（JS 仍会抬到 10）。
fixture 的「limit 截断到 1 条」把这条抓出来了。

### 🔴 `publishTime === 0` 是合法值

`info.publishTime || info.publishTime === 0 ? info.publishTime : ''` —— 那个 `=== 0`
特判不是冗余：0 是「未发布」的哨兵，要原样保留成数字 0，不能退成空串。

### 🔴 `info` 的三层回退

`body.album || body.data && (body.data.album || body.data) || {}` —— 中间那层是
`body.data && (…)`，`body.data` 为 falsy 时整段跳过。三层各有 fixture 覆盖。

### 变异 8 处

limit 上下限、info 回退顺序、publishTime 的 0 特判、缺 id 歌曲过滤、`body.data` 那层、
songs 优先级、artist 回退链、`total` 的 `max`。
其中「`total` 直接用 `trackCount`」是**语义等价**的变异（size=99 时两者相同），
换成「`total` 只用 `songs.len()`」才有鉴别力 —— 记一笔：等价变异不算测试漏洞。

闸门：**57 个二进制 / 573 passed**、`fmt` / `clippy` 干净、**42 个 `*:check` 全一致**
（新增 `neteasealbum:check`，已进 CI）、`test:ci` 194、`check:quick` 全过。
#### P2 进度（2026-12-05，接线第九刀：`/api/podcast/hot`）

新增 `podcast_hot.rs`、`handlers.rs` 的 `podcast_hot` + `ReqwestPodcastIo`、
`lib.rs` 1 条服务端测试、录制器 `scripts/record-podcast-hot.js`、fixture **25 条**、
`package.json` +1、`ci.yml` +2。字段映射（`mapPodcastRadio`）早搬完，这刀只差编排。

### `raw` 的四层回退

`body.djRadios || body.djradios || body.radios || body.data || []` —— 上游在不同版本里
用过四种键名，顺序是契约（`djRadios` 优先）。四层各有 fixture。

### 两处等价变异（不算测试漏洞）

- 「`raw` 非数组时当对象用」：`mapPodcastRadio('nope')` 出的对象没有 `id`，被
  `filter(p => p.id)` 滤掉，结果与「给空数组」相同 —— 等价。
- 「`raw` 缺失时 map 一条空对象」：同样被 filter 滤掉 —— 等价。

判「变异没红」时先想是不是等价，再怀疑测试。这一刀两条都是真等价。

闸门：**58 个二进制 / 584 passed**、`fmt` / `clippy` 干净、**43 个 `*:check` 全一致**
（新增 `podcasthot:check`，已进 CI）、`test:ci` 194、`check:quick` 全过。
#### P2 进度（2026-12-05，接线第十刀：`/api/artist/detail`）

新增 `netease_artist.rs`、`handlers.rs` 的 `netease_artist_detail` + `ReqwestArtistIo`、
`lib.rs` 1 条服务端测试、录制器 `scripts/record-netease-artist.js`、fixture **21 条**、
`package.json` +1、`ci.yml` +2。

### 三条上游的失败语义各不相同

| 上游 | 失败时 |
|---|---|
| `artist_detail` | 内层 `catch` → `console.warn`，`detailBody` 保持 `{}`，**不致命** |
| `artist_songs` | 同上，`rawSongs` 保持 `[]` |
| `artist_top_song` | **没有内层 catch** —— 失败会让整个路由抛，外层接成 500 |

只有前一条给不出歌时才走第三条（`if (!rawSongs.length)`）。三条的 crypto 也不同：
前两条默认（`api`），`artist_top_song` 显式 `weapi`。

### 🔴 `map → filter → slice` 的顺序

`rawSongs.map(mapSongRecord).filter(s => s.id).slice(0, limit)` —— **先滤后截**。
先截后滤会在「前几条缺 id」时少给一首。fixture 的「前几条缺 id（先滤后截）」钉住了。

### 变异 9 处

先截后滤、artist 回退顺序、songs 为空不走 top_song、top_song 失败被吞、
avatar / brief 回退顺序、musicSize 的 songSize 回退、limit 上下限、`data.songs` 那层。

闸门：**59 个二进制 / 597 passed**、`fmt` / `clippy` 干净、**44 个 `*:check` 全一致**
（新增 `neteaseartist:check`，已进 CI）、`test:ci` 194、`check:quick` 全过。
#### P2 进度（2026-12-05，接线第十一刀：`/api/playlist/tracks`）

新增 `netease_playlist_tracks.rs`、`handlers.rs` 的 `netease_playlist_tracks` +
`ReqwestPlaylistIo`、`AppState.track_index_cache`、`lib.rs` 1 条服务端测试、录制器
`scripts/record-netease-playlist-tracks.js`、fixture **16 条**、`package.json` +1、`ci.yml` +2。

### 两条路径

有 `limit` / `offset` → **分页**（索引 → 切页 → `song_detail` 补详情）；
两者都 0 → **全量**（`playlist_detail` meta → `playlist_track_all` 循环翻页 + 去重）。

### 🔴 三级回退的 try 范围各不相同

| 级 | 上游 | 失败时 |
|---|---|---|
| 1 | `fetchNeteasePlaylistTrackIndex` | **有**内层 catch —— 吞掉，继续 |
| 2 | `playlist_track_all` | **没有** catch —— 抛错冒泡成 500 |
| 3 | `fetchNeteasePlaylistDetailMeta` | **有**内层 catch —— 吞掉 |

第一版把第二级也写成 `if let Ok`，fixture 的「索引空 + track_all 抛错」立刻红。

### 🔴 `nextOffset` 用 `requestedCount` 不是拿到条数

`offset + Math.max(requestedCount, rawTracks.length)`。两者在 `song_detail` 抛错时不同：
要了 1 条、拿到 0 条，`nextOffset` 仍要前进 1 —— 否则前端一直在同一页打转。

### 🔴 三轮回退之后还有一行 trackCount 回填

`if (!playlistMeta.trackCount && total) playlistMeta.trackCount = total`。漏了的话
「索引失败、只拿到 `track_all` 的 total」时 `playlist.trackCount` 是 0，前端据此判空歌单。

### 索引缓存

10 分钟 / 8 条，`read` 时把键挪到末尾（JS 的 `delete` + `set`）。缓存行为不进 fixture
（有状态、要冻时钟），由模块单测直接钉。

### 8 处变异全部变红

`nextOffset` 丢 `requestedCount`、漏 trackCount 回填、第二级也吞错、三级条件反转、
`song_detail` 结果不按 pageIds 排序、limit 上限、翻页「够数就停」、缓存上限 8。

闸门：**60 个二进制 / 608 passed**、`fmt` / `clippy` 干净、**45 个 `*:check` 全一致**
（新增 `playlisttracks:check`，已进 CI）、`test:ci` 194、`check:quick` 全过。
#### P2 进度（2026-12-05，接线第十二刀：`/api/song/url`）

**这是播放链路最长的一刀**，拆成两个模块：

- `netease_playback.rs` —— 纯函数：音频魔数判定、播放限制分类、音质候选表
- `netease_song_url.rs` —— 编排：音质循环、探针、同曲匹配、超时预算

依赖链：`handleSongUrl` → `resolveNeteaseDirectSongUrl` → `probePlaybackAudioUrl` →
失败走 `resolveNeteaseSameTrackPlayback` → `findNeteaseSameTrackCandidates`（搜索 + 评分）。
评分算法（`source_match_*` 一族）**早在 `netease_mapping` 里搬完**，只差串起来。

### 🔴 魔数判定是「200 不等于有音频」的那道闸

所有平台都会把「版权不可用」渲染成 HTML 或 JSON 错误体，而 `fetch` 照样回 200。
`audio_probe_magic` 认六种容器（`ID3` / `fLaC` / `OggS` / `RIFF`+`WAVE` / `ftyp` /
帧同步字），认不出就是空串。`ProbeResult::from_sample` 还叠三个条件：
状态 200/206、至少 512 字节、content-type 不像文本。

🔴 帧同步那条是**扫描**不是前缀匹配，上界是 `min(len - 1, 2048)` —— `i = 2047` 仍会扫到，
`i = 2048` 不会。差一位很容易写错，有专门测试。

### 🔴 试听不算成功

`if (direct && direct.url && !direct.trial) return direct` —— 拿到**试听片段**要继续找同曲。
少这个 `!direct.trial` 会让用户听到 30 秒就断。

### 🔴 音质候选的 `svip` 标记

`jymaster`（超清母带）标了 `svip: true`，非 SVIP 会被 `.filter(q => !q.svip || svipReady)`
滤掉。另外「空音质」的默认档是 **`hires`** 不是 `jymaster` —— 所以从 `hires` 起取时
母带直接不出现（不需要靠 svip 过滤）。

### 探针在 fixture 里是桩

它不返回 JSON，而是「读几个字节后判定」。所以桩返回 `{ ok, status, bytes, magic }`，
真字节判定由 `netease_playback` 的模块单测逐字节钉。

### 9 处变异全部变红

试听当成功、探针失败不算失败、skipDirect 仍直连、直连成功后仍搜、v1 失败不走旧接口、
预算常量、魔数漏 flac、探针门槛 512→64、fee=1+VIP 退成 vip_required。

闸门：**61 个二进制 / 627 passed**、`fmt` / `clippy` 干净、**46 个 `*:check` 全一致**
（新增 `songurl:check`，已进 CI）、`test:ci` 194、`check:quick` 全过。

⚠️ 核验 Rust 闸门时**不要把 cargo 接 `| tail`** —— 管道会吞掉真实退出码（本刀实跑时
先被误报 failed）。一律 `> /tmp/x.log 2>&1; echo EXIT=$?`。

#### P2 进度（2026-12-05，接线第十三刀：`/api/login/status`）

`netease_login.rs` 一层编排：`login_status` 优先 → 失败降级 `user_account` →
VIP 补全（`vip_info_v2` → `vip_info`），结果**按 cookie 分桶**缓存 30 秒。
四条上游全是 `weapi`，cookie 走 `RequestOptions`。

### 🔴 两个探测接口的失败语义不同

`login_status` 是「code 不为 200 才降级」，`user_account` 是「拿不到 userId 就不算登录」。
两条都失败时**不抛错**，回 `loggedIn: false` —— 前端据此显示未登录，而不是弹错误。

### 🔴 `data` 的包装 fixtures 抓不到

`module/login_status.js` 在 `code === 200` 时把**整份 body** 塞进 `data`
（字符串 `"200"` 不算，`Number` 比较不吃字符串）。而回放桩是在包装**之后**截的
（直接给 `result.body`），所以 46 条 fixture 全绿**不代表包装对** —— 单独加了 4 个单测
钉住 `200` / `301` / `"200"` / 无 `code`。

### 🔴 失效凭据：只回标志，落盘留给 handler

`fetch_login_info` 只回 `clear_cookie`；handler 写空 `.cookie` + 清缓存，且**不写新缓存**。
原因是 JS 的 `saveCookie` 先清了缓存，而写缓存还要求 `userCookie === cookieKey` ——
此时已经不等了。判定口径：「301/401」或「消息像未登录**且** code ≥ 300」，
恰好 300 算失效、299 不算。

### 缓存挂进程级 `OnceLock`，不挂 `AppState`

对齐 JS 的模块级 `let`。挂 `AppState` 的话每个测试实例各一份，语义就偏了。

### 8 处变异全部变红

`vipInfo` 空壳保护、过期套餐判定、昵称 `userName` 回退、布尔旗标 `>0` 改 `>=0`、
登录成功后仍多跑一趟、`vip_info` 降级链断、cookie 候选顺序、`clearCookie` 恒 `false`。

🔴 附带纠了个**等价变异**：`userId === 0` 在 JS 里是死分支 —— `||` 链会把 `0` 当假值
跳过、最终落成 `''`，所以 `if (!(userId || userId === 0))` 的后半段**永远不可达**。
对应的变异无论怎么写都不会变红，换成「昵称不再回退 `userName`」；录制器里那条用例名
也改成与实际结果一致的说法，免得后来人照名字写代码。

闸门：**62 个二进制 / 639 passed**、`fmt` / `clippy` 干净、**47 个 `*:check` 全一致**
（新增 `neteaselogin:check`，已进 CI）、`test:ci` 194、`check:quick` 全过。

### 🔴 MSVC 14.44 的 PDB 上限（环境坑，不是代码）

`mineradio-server` 的 test 二进制链接时报 `LNK1318: 非预期的 PDB 错误: LIMIT (12)`。
`ztest/cargo.bat` 里设 `CARGO_PROFILE_{DEV,TEST}_DEBUG=0` 解决 —— 顺带把
`CARGO_TARGET_DIR` 从 9.9 GB 压到约 2.5 GB。该文件**必须全 ASCII**：中文注释会被 cmd
按 GBK 解码、把 `(12)` 的括号当块语法，直接语法错误。

#### P2 进度（2026-12-05，接线第十四刀：`/api/login/cookie` + `qr/{key,create,check}`）

`netease_login_qr.rs`：手填 cookie 与扫码登录两条入口。前者是「校验 → 落盘 → 探测」，
后者是「拿 unikey → 本地出二维码 → 轮询 → 803 存凭据再补资料」。

### 🔴 录制器这次不再手抄

上一刀 `fetchNeteaseLoginInfo` 是**手抄**进录制器的（它夹着 `promiseWithTimeout`，
没有可切的边界），抄错的地方和实现是同一个错 —— 于是 46 条 fixture 全绿却埋着
`hasCookie` 的真 bug（失效分支少一个 `hasCookie: false`）。

这一刀的录制器改成「按函数名切片 + 路由体按 `if (pn === '…')` 到 `    return;` 切片」：
`getLoginInfo` / `fetchNeteaseLoginInfo` / `enrichNeteaseLoginInfo` / `normalizeLoginInfo`
全是原文，只有上游模块是桩。改了 `server.js` 就会 `--check` 报漂移。

### 🔴 三个照抄点

1. **`login_qr_check` 的 catch 引用了 try 里的 `let result`** —— 死代码，上游一失败抛的是
   `ReferenceError: result is not defined`，路由回 500 `{error:'result is not defined'}`。
   别「修」成空 body + 200。
2. **`noCookie: true` 没有任何读取点**（`createOption` 不看它），首轮与重试只差 `timestamp`。
3. **803 的 `hasCookie` 用的是这一趟响应里的 cookie**，不是落盘后的 `userCookie` ——
   探测刚把凭据判失效清掉，这里仍然回 `true`。

### 🔴 `Set-Cookie` 只有 `request_bytes` 拿得到

`request_text` 只回正文。扫码的凭据全在 `Set-Cookie` 里，所以扫码 Io 走
`request_bytes`，把 `set-cookie` 原样收成数组（模块层再 `join(';')` 塞进 body）。
`/api/login/status` 那条继续用 `request_text`（它不需要 cookie）。

### 二维码：SVG 而不是 PNG

npm 的 `qrcode` 默认出 PNG data URL；这边用 `qrcode` crate 的 SVG 渲染器
（`default-features = false, features = ["svg"]`，不拖 `image`）。前端是 `img.src = q.img`，
两种都认；像素差异不做比对 —— 二维码的标准是「扫得出来」。fixture 只钉
`url` 与 `img_kind: 'data-url'`。

### 9 处变异全部变红

`MUSIC_U=` 空值也算有、cookie 兜底顺序、只按最后一个 `=` 切、缺 key 拼空串而不是 `null`、
803 少了重试、探测用旧 cookie、`hasCookie` 改成「没清凭据就算有」、手填 cookie 的
`hasCookie` 恒真、`pendingProfile` 忽略 body 顶层昵称。

闸门：**63 个二进制 / 652 passed**、`fmt` / `clippy` 干净、**48 个 `*:check` 全一致**
（新增 `neteaseqrlogin:check`，已进 CI）、`test:ci` 194、`check:quick` 全过。
已接 handler 24 条，剩 101 条 501 桩。

### 顺带修掉的旧 bug

`fetchNeteaseLoginInfo` 收尾是 `{ loggedIn: false, hasCookie: !!userCookie, … }` ——
`hasCookie` 键恒在、值可能是 `false`。上一刀写成了「真值才插入」，失效分支因此少了
一个字段。单独一笔 `fix:` 修的，录制器也照原文改回去了。

#### P2 进度（2026-12-05，接线第十五刀：`/api/logout`）

这条路由只有三句，但三处细节都值得钉：

```js
try { await logout({ cookie: userCookie }); } catch (e) {}
saveCookie('');
sendJSON(res, { ok: true });
```

### 🔴 它走 eapi，不是 weapi

`module/logout.js` 是 `request('/api/logout', {}, createOption(query))` —— **没传
`'weapi'` 实参**（`login_status` / `user_account` / `vip_info*` 都传了）。`request.js` 里
crypto 为空时按 `APP_CONF.encrypt` 落成 **eapi**（`util/config.json` 是 `true`）。
所以真实目标是 `https://interface.music.163.com/eapi/logout`。

这一处**没有任何运行时症状**：写成 weapi 会打 `/weapi/logout`（404），而这条路由
`catch (e) {}` 把上游错误全吞了 ——表现为「点了退出、本地清了、网易云那边永远没收到通知」。
所以额外在 `netease-request-cases.jsonl` 里加了一条 `eapi/logout` 请求构造，
并让 core 暴露 `build_logout_request`（`crypto: String::new()` 写在里面），
由 `netease_request_recorded.rs::logout_request_goes_through_eapi` 直接断言 `built.crypto == "eapi"`。

### 🔴 清 cookie 在请求**之后**

要先还带着旧 cookie 才通知得到上游。`perform_logout` 只回 payload，落盘在 handler：
`write_cookie(state, "")` + `login_cache().clear()`（对应 `saveCookie` 里那句
`clearNeteaseLoginInfoCache()`）。

### 🔴 没有 cookie 也发这一趟

原文不判 `userCookie`。空串进 `createOption` 后是 falsy，`request.js` 的
`options.cookie || {}` 把它当「没有用户 cookie」，只剩模块的设备参数 ——
Rust 侧用 `Value::Null` 表达同一件事，但**请求照样发**。

### 上游错误 / TLS 不可用都不影响应答

`perform_logout` 里 `let _ = io.logout(...)`；handler 里 `http` 为 `None` 时直接跳过上游。
登出是本地行为，没有任何理由因为「通知发不出去」把用户留在登录态。

### 6 处变异全部变红

不通知上游、空 cookie 传空串而不是 `null`、上游失败就改应答、`{ ok: false }`、
crypto 写成 `weapi`、`build_logout_request` 忽略参数里的 cookie。

闸门：**64 个二进制 / 658 passed**、`fmt` / `clippy` 干净、**49 个 `*:check` 全一致**
（新增 `neteaselogout:check`，已进 CI）、`test:ci` 194、`check:quick` 全过。
已接 handler 25 条，剩 100 条 501 桩（当时的数字；下一刀做完是 26 / 99）。

> 服务端 handler 的两处副作用（写空 `.cookie`、清缓存）**没有测试覆盖**：要真起服务、
> 真落盘才能观察，而这条路由的可观察面只有「上游怎么被调 / 应答是什么」。
> 这是显式的取舍，不是漏测 —— 记在这里免得后来人以为是疏忽。


---

#### P2 进度（2026-12-06，接线第十六刀：`/api/platform/capabilities`）

一张几乎全静态的能力位表（六家平台 × 8~9 个字段），唯一动态项是汽水的四个布尔。
前端拿它决定「收藏 / 点赞 / 评论」按钮是否可见，所以这张表的**字段集与字段顺序**都是契约。

### 🔴 顺带查明：JS 自己两处「汽水登录判定」不一致

这一刀原本只是"搬一张表"，结果在录 fixture 时被一条「键在、值为空」的样本顶出来了：

| 文件 | 函数 | 正则 | `sessionid=` 的结论 |
|---|---|---|---|
| `server/qishui-api.js` | `qishuiCookieHasLogin` | `(?:^|;\s*)(字段表)=` | **已登录** |
| `server/qishui-qr-login.js` | `hasLoginCookie` | `(?:^|;\s*)(字段表)=[^;\s]+` | **未登录** |

两边注释都写着「本函数必须与另一个保持同步」，实际从 2026-11 起就不一致。
Rust 侧先前只有一份（`qishui_qr_login::has_login_cookie`），是照着**扫码那版**抄的。
能力表要的是 **api 那版**，所以新增 `platform_capabilities::api_has_login_cookie`。

🔴 **不许统一**：扫码链的 `confirmed` 判定依赖"空值算未登录"，api 层的点赞/评论可见性依赖
"空值算已登录"。统一任何一边都是引入回归。core 单测
`api_layer_and_qr_layer_disagree_on_empty_value` 把两个函数的六种写法逐一对照，
分歧点直接断言成 `assert!(api) && assert!(!qr)`。

### 🔴 `Value` 的 `PartialEq` 不看键顺序

`serde_json::Value::Object` 在 `preserve_order` 下是 `IndexMap`，比较时**忽略顺序**。
只比 `Value` 的话，把 `playlists` 从第一个挪到最后一个不会变红。所以 fixture 除了
存 `result.body`，还存 `bodyText` —— JS `JSON.stringify` 的原文 —— Rust 侧拿
`serde_json::to_string` 与它逐字节比。这样连「紧凑格式（无空格）」「键序」一起被钉住。
变异 M7 就是专门挪字段顺序，验证它确实会让测试变红。

### 汽水 cookie 的临时落点

JS 的 `qishuiCookie` 来自 `configuredCookieStores.qishui`（凭据库）。Tauri 侧还没接凭据库，
所以 handler 读 `<project_root>/.qishui-cookie`（与 `.cookie` 同构的明文临时落点）：
文件不存在 → 空串 → 未登录。将来汽水扫码把 cookie 写进这里，能力表自动就对了，
handler 不用再改。

### 11 处变异全部变红

三家平台的 `likeWrite`/`commentsRead` 值错、`listenReport` 归一成 bool、汽水与 Spotify 各少一个字段、
`netease` 的 `playlists` 挪到末尾、汽水四位硬编码 `false`、
api 层判定加回 `[^;\s]+`、api 层漏掉 `uid_tt_ss`、**handler 误用扫码层判定**。

闸门：**65 个二进制 / 665 passed**、`fmt` / `clippy` 干净、**50 个 `*:check` 全一致**
（新增 `platformcaps:check`，已进 CI）、`test:ci` 194、`check:quick` 全过。
已接 handler 26 条，剩 99 条 501 桩。


---

#### P2 进度（2026-12-06，接线第十七刀：`/api/weather/ip-location`）

一路一个上游 GET（`https://ipwho.is/?lang=zh-CN`），但四处判定都容易抄错：

| 判定 | JS 写法 | 容易错成 |
|---|---|---|
| 「成功」 | `body.success === false` 才算失败 | `!body.success`（缺键也判失败） |
| 经纬度 | `Number.isFinite(Number(x))` | 只认非 null；`Number(null)` 与 `Number('')` 都是 `0`，是**通过** |
| `city` 兜底 | `body.city \|\| '上海'`（真值） | `??`（空串会漏过去） |
| `timezone` | `(body.timezone && body.timezone.id) \|\| 'auto'` | 直接回整个 `timezone` 对象 |

### 顺手抽出的 `js::json_number`

`JSON.stringify(1)` 是 `"1"`，而 `serde_json` 把 `1.0_f64` 写成 `"1.0"`。ipwho.is 的经纬度
恰好是整数时（`{"latitude":1,"longitude":2}`），逐字节比立刻炸 —— 这不是测试太严，是前端真的
会拿到两种形状。规则（有限整数值 → i64、`NaN`/`Infinity` → `null`）原先私藏在
`netease_login::number_value` 里，现在提到 `js.rs` 共用。

### 6 处变异全部变红

`success` 改真值判断、缺键当 `null`、`city` 改 null 判断、坐标不过 `json_number`、
`timezone` 取整个对象、默认城市改成「北京」。

闸门见状态页（**67 二进制 / 683 passed**、**52/52 `*:check`**）。

---

#### P2 进度（2026-12-06，接线第十八刀：`/api/podcast/{detail,programs}`）

两条同族路由，一个上游一趟 weapi，映射复用已搬的 `podcast_mapping`。

### 🔴 两个 `limit` 区间不一样

| 路由 | 区间 | 默认 |
|---|---|---|
| `/api/podcast/hot` | 6 ~ 30 | 18 |
| `/api/podcast/programs` | 10 ~ 60 | 30 |

照抄时最容易「复用同一个 clamp」。变异 P2 就是把 programs 的区间换成 hot 的，立刻红。

### 🔴 `asc` 是字面量 `false`

路由体里写死 `asc: false`，**不是从 query 读**。写成 `query.get("asc")` 会让上游按升序返回，
前端看到的节目顺序整个反过来 —— 而且没有任何报错。

### 🔴 两个兜底链

- detail：`body.data || body.djRadio || body.radio || body`（最后那个 `|| body` 不是笔误）
- programs：`raw[0].radio` 不存在时给 `{ id: rid, rid }`（**两个键同值**，前端两个都在读）

### 顺手抽出的 `send_weapi`

`dj_hot` / `dj_detail` / `dj_program` 三条上游的形状完全一致（weapi + JSON body +
非 2xx 也把 body 交回去），差的只是 URI 与 data。抽成一个函数后 `dj_hot` 也改走它，
25 条 hot 回放在改完后仍然全绿。

### 11 处变异全部变红

rid 只看 `id`、limit 用 hot 区间、radio 兜底漏掉 `rid` 键、detail 兜底链少一级、
不过滤缺 `id` 的节目、`total` 不看 `count`（外加天气那 6 处，共 12 处，见 `ztest/mutate_weather_podcast.py`）。

闸门：**67 二进制 / 683 passed**、`fmt` / `clippy` 干净、**52 个 `*:check` 全一致**
（新增 `weatherip:check` / `podcastdetail:check`）、`test:ci` 194、`check:quick` 全过。
已接 handler 29 条，剩 96 条 501 桩。


---

#### P2 进度（2026-12-06，接线第十九刀修正：公共层 `Content-Type`）

**这是本次最重要的发现，修的是「所有出网路由都是空应答」的根因。**

第一次真正把 `mineradio-desktop.exe` 跑起来做冒烟时，`/api/search?keywords=周杰伦`
返回 `200` + `{"songs":[]}`。用 Node 直接调 SDK 的 `cloudsearch` 能拿到 3 首 —— 差异在 Rust 侧。

加临时日志后看到上游回的是**空字符串**（不是 JSON、不是错误码）：

```
[probe] https://interface.music.163.com/eapi/cloudsearch/pc crypto=eapi ->
```

对比 `util/request.js`：JS 走 axios，`data` 是 `new URLSearchParams(...)`，axios **自动**加
`Content-Type: application/x-www-form-urlencoded`。reqwest 不猜，缺这个头网易云直接回空体（状态码仍是 200）。

### 修在哪，为什么不是修在每个 handler

修在 `mineradio-http::Client::request_bytes`：**POST/带 body 且调用方没显式设 Content-Type 时补上**。
理由：

- 缺头是**整个 HTTP 客户端的共性**，不是某条路由的 bug。修在 handler 里要改十几处，且下一条必漏。
- 调用方显式设了就不覆盖 —— 汽水 / Spotify 的 JSON 体靠这个。
- GET / HEAD 不加（音频代理、静态资源不受影响）。

### 为什么 683 条回放测试一条都没抓到

回放测试比的是**请求体构造**（`BuiltRequest.url` / `body` / JS 侧造的那几个 header），
不是真实网络。`Content-Type` 是 axios 在发送时才补的，压根不在 `build_request` 的产物里。
**只有真的起进程、真的出网，才会暴露。** 这条写在这里，提醒后来人：
回放全绿 ≠ 路由能用。

### 顺带交付可运行的测试版

- `npm run desktop:build` → `E:\mr-target\debug\mineradio-desktop.exe`
- `npm run desktop:run` → `ztest\run-desktop.bat`（清 `NODE_OPTIONS` / `ELECTRON_RUN_AS_NODE`）
- `npm run desktop:smoke` → 启动 → 从 stdout 抓端口 → 打 7 条路由 → `taskkill /PID`（不带 `/F`）关窗

冒烟实测：搜索 3 首 → 歌词 1014 字符 → 播放地址非空 → 播客热门 5 条，7/7。

闸门：**67 二进制 / 683 passed**、`fmt` / `clippy` 干净。已接 handler 29 条，剩 96 条 501 桩。

> **`/api/weather/radio` 没接，原因记在这里**：`buildWeatherRadio` 里的
> `buildWeatherMood(weather)` 取 `new Date().getHours()`（**本地**时区）。core 不依赖 chrono、
> 也没有可靠的当前时区来源，硬塞 UTC 小时会让凌晨的 mood 判成白天 —— 比留着 501 更糟。
> 等 P4 的原生层把时区能力接进来再动这条，不要在 core 里自己猜。

### 第十刀：QQ 登录（`/api/qq/login/cookie` + `login/status`）

**为什么这条路先做**：六平台里只有它和酷狗是纯服务端（其余三个要 WebView2 / 浏览器回调 /
完整宿主）。而登录窗口宿主（第九刀）已经把 cookie 送到手上了 —— 差的只是"拿 cookie
去换一份资料"这一段。

**录制怎么绕开网络**：`getQQLoginInfo` 有两个出口，正好都换成桩 ——
`requestText`（资料那一趟）与 `fetchQQVipStatus`（三条 musicu 探头）。
于是一条 fixture 只要给出「资料体 / vip 对象」，剩下的合流规则仍由 JS 原文算。
会员层的纯逻辑不切原文，直接 `require('../server/qq-vip-api.js')` —— 那 786 行本来就是
`qq_vip.rs` 的对照物（已有 92 条回放），重复切一遍只会引入第二份真相。

**Rust 侧为什么要多一个 `compose`**：录制把 `fetchQQVipStatus` 整个桩掉了，
于是回放拿不到"三条 probes 跑出来的 vip"。所以要能把「profile 结果 + vip」当成入参传进去 ——
`compose(profile, vip, cookie_object, cookie_text, now)` 就是那段同步编排。
线上走 `login_info`（内部并发探测，再调 `compose`），回放走 `compose`。
**这不是为测试改结构**：把网络与编排分开，本来就该这么切。

### 四个当场抓住的偏差

| # | 我一开始写的 | 真相 |
|---|---|---|
| 1 | "`qqmusic_key` 只算网页会话，不算播放票据" | `qqCookiePlaybackKey` 收 `qm_keyst / qqmusic_key / music_key / wxskey` —— `qqmusic_key` **就是**播放票据；只算网页会话的是 `p_skey` / `skey`。回放第 5 条直接 200，断言当场红 |
| 2 | `Number(code) === 1000` | JS 是 `=== 1000` 严格相等，`"1000"` 不算。回放里专门一条 |
| 3 | 资料不可用 = 失败 | 不失败：退回 cookie 兜底 + `profileUnavailable: true`，仍然 200（昵称从 `ptnick_*`，头像从 `q1.qlogo.cn` 拼） |
| 4 | uin 原样用 | `normalizeQQUin` 去非数字 + 去前导零（`o000123456` → `123456`）；微信登录走 `wxuin` |

### 刻意没搬的缓存

`fetchQQVipStatus` 有两层缓存：`qqVipInfoCache` 的 2 分钟 TTL，以及
`preserveQQVipStalePositive` 的"陈旧正例宽限 10 分钟"。两者都只影响**打几趟**，
不影响任何字段值。第一版不搬 —— 等接播放链路（`/api/qq/song/url` 那批）时，
真正需要它省请求的地方再补。

### 第十一刀：酷狗登录（`/api/kugou/login/cookie` + `login/status`）

与 QQ 同形，但录制手法换了 —— 库比 QQ 深一层，切函数切不干净。

**为什么不能照 QQ 那样切**：QQ 的两个网络出口就是两个具名函数；酷狗的
`getKugouLoginInfo` 串了「歌单 / roleinfo / 六条探头」三段，而六条探头又藏在
`kugouGatewayRequest` 里按数组遍历 —— 手切会把依赖图（`normalizeKugouVipPayloadV2`
→ `collectKugouVipObjects` → `recordState` → …）一并拖进来。

**做法**：整模块只换**一个**出口。`server/kugou-api.js` 全文读进来，用
`extractSourceFunction` 定位 `requestJson` 原文并原地替换成"按 URL 子串匹配、先到先得"的桩，
再把 `server.js` 的两条路由块接在后面，写进 `ztest/.probe-kugou-login.js` 后 require。
**每条用例 `delete require.cache` 重新 require** —— 模块级的 `kugouProfileCache` /
`kugouVipCache` / `kugouVerifiedVipHistory` 因此都是干净的，与"第一次打这些接口"一致。

**因此回放比 QQ 严**：fixture 同时录了发出去的请求（URL / 方法 / 体 / **每个头** / 超时）
与最终应答。URL 里含 `signature`，所以签名算法一漂立刻红；趟数也钉着（第 7 条用例真的打 8 趟）。

### 六条探头的真实顺序（不是"随便试"）

| # | 路径 | 参数 | 备注 |
|---|---|---|---|
| 0 | `/v1/get_union_vip` | `busi_type=concept` | **抢跑**：`Promise.race` 1.5s |
| 1 | `/v1/vipuser_sub` | `busi_type=concept` | 与 2~5 并发 |
| 2 | `/kugouvip/v2/batch_union_vipinfo` | `busi_type=concept` + `userids` | `userids` 是**字符串** |
| 3 | `/kugouvip/v1/batch_union_vipinfo` | 同上 | |
| 4 | `/mobile/vipinfo` | `plat=0` | **只有它不用 `busi_type`** |
| 5 | `/v1/get_union_vip`（`kugouvip.kugou.com`） | `busi_type=concept` | 同路径换域名 |

选结论的规则是"第一个 `isVip` 赢；没人说会员时，只有**全部**都说'不是会员'才回非会员，
否则回未知"。这一条照抄 JS 的 `allCompletedAreKnownOrdinary` 与 `knownNonMember` 两个变量，
别简化成"取第一个非会员"。

### 跨请求的会员历史要用 tokio 的锁

`stabilizeKugouVipProbe` 的语义是「刚验证过会员 → 上游改口说不知道 → 回 `stale_positive`」，
所以历史必须**跨请求**存活（JS 是模块级 `Map`）。Rust 侧做成
`OnceLock<tokio::sync::Mutex<InMemoryVipHistory>>`：要**持锁跨 `await`** 跑完整段编排，
std 的 guard 不是 `Send`，axum handler 会直接编不过 —— 这个坑在 `shared_history()` 的注释里。

**已知偏差**：JS 的 1.5s / 5s 两个计时器是"到点收手"；Rust 侧 `join_all` 等全部落地
（每条请求仍有 12s 上限）。慢网下会多等几秒，结论不变。

### 第十二刀：汽水本地状态层（`status` / `login/status` / `logout` / `signature/status`）

汽水与 QQ / 酷狗的根本区别：**它的登录不许走 cookie 旁路**。

仓库里有一条产品红线测试（`tests/qishui-passport-qr-login.test.js` 第三个用例）：

```js
assert.doesNotMatch(server, /pn === '\/api\/qishui\/login\/cookie'/);
assert.doesNotMatch(ui, /openQishuiMusicLogin/);
assert.doesNotMatch(main, /ipcMain\.handle\('qishui-music-open-login'/);
assert.doesNotMatch(preload, /openQishuiMusicLogin/);
```

理由在 `qishui-api.js` 的注释里：旧版 OpenAPI token 可以支撑目录与推荐，但
**绝不能绕过官方扫码登录去冒充用户**。所以"开官方窗口抓 cookie 然后立即登录"这条路
（本刀一开始写完的那一版）**已被红线否掉并全部回退**——包括 `server.js` 的路由、
前端 `openQishuiWebLogin`、桥的 `openQishuiMusicLogin`、登录窗口的 `LoginProvider::Qishui`。

留下的只有本地状态层：

| 层 | 文件 | 说明 |
|---|---|---|
| 纯逻辑 | `mineradio-core/src/qishui_status.rs` | `get_status` 的字段合成、`normalize_token`、`oauth_config`、`cookie_user_id`（sha1 前 12 + `web:`）、`logout_body` |
| 宿主 | `mineradio-server/src/qishui_host.rs` | `BridgeHost` 的 `std::fs` 实现；原生签名模块三方法返回失败（`ready` 恒假） |

**录制手法第三次换**：QQ 是"切函数 + 换两个出口"，酷狗是"整模块只换一个出口"，
汽水是**直接 require 真模块**（`getQishuiStatus` / `clearQishuiAccessToken` 都在导出里）。
代价是**加载期常量**（`QISHUI_PUBLIC_ENABLED`）不认运行时设的 env ——
必须每条用例清 `require.cache` 重新 require。第一次录就踩了：`public-search-off` 的
`search` 仍是 `true`。

**依赖从应答反推**：`qishuiAccessToken` / `qishuiAccessTokenInfo` 没有导出，而它们读的是
环境变量 + 令牌文件。所以录制时把 `tokenConfigured` / `tokenFile` / `tokenSource` /
`oauth*` / `signatureBridge` 从应答里取出来当 `StatusDeps` —— 回放因此证明的是
**字段合成规则**，不是"环境解析"。整套做法与 QQ 的 `compose` 同一个角色。

**三处刻意偏差**

1. **没有 profile 增强**。JS 的 `handleQishuiStatus` 在 `webSession` 为真时会打一组
   `/luna/pc/*` 拿真实昵称与会员状态；**失败会整单降级成 `qishuiSessionFailure`，
   那个分支把 `loggedIn` 强行改成 `false`**。Rust 没这层，所以已登录时直接回本地状态
   （昵称是占位的「汽水音乐账号」）。宁可少几个 profile 字段，也不能因为"验证还没实现"
   就报未登录 —— 补增强时要让它**可选**（成功才覆盖，失败保持本地状态）。
2. **加密信封解不开**。`.qishui-token` 的 `MR1` 信封要 `safeStorage` 派生的主密钥，
   Rust 壳还没有那条链路，读到信封按"没有令牌"处理，不会把密文当令牌发出去。
3. **OAuth 配置文件没读**。只认环境变量三组；`.qishui-oauth.json` 的解密同样卡在主密钥上。

**下一个真问题**：`AuthHost` 的 6 个宿主方法 —— 已在第十三刀落地，见下。

### 第十三刀：汽水扫码登录（`login/qrcode` / `login/check` + AuthHost）

`qishui_auth::Runtime` 的纯逻辑（116 条回放）早就在了，这一刀补的是**只有窗口才做得了**的
六件事，以及把结果接到 `/api` 上的两条路由。

| 层 | 文件 | 说明 |
|---|---|---|
| 资产 + 回传通道 | `src-tauri/src/qishui_assets.rs` | 六个资产的本地 HTTP（随机端口 + 36 位 hex 前缀）、`bdms.js` 本地重定向、`POST __reply` |
| 宿主 | `src-tauri/src/qishui_auth_host.rs` | `AuthHost` 九个方法 + `QrConfigStore` 明文实现 + `SystemRng` |
| 装配 | `src-tauri/src/qishui_qr.rs` | 三层串联 + 服务端后端槽适配（专用线程） |
| 服务端 | `mineradio-server` | `QishuiQrBackend` trait、`qishui_qr_slot()`、两条路由 |

**为什么回传通道不是 `eval_with_callback`**：Tauri 2.12 有 `eval_with_callback`（结果序列化成
JSON 回调），但它**不认 Promise** —— `__qishuiRequest` / `__qishuiSecondVerify` 都返回 Promise，
序列化出来是 `{}`。三条备选（IPC invoke / `location.href` / `fetch`）里只有最后一条不导航、
不限长度、且天然走本地资产服务器。`AuthBridge` 用 `oneshot` 把 `{id, ok, value|error}` 收回来。

**四条踩过才知道的坑**

1. 🔴 **`Promise.resolve(源码)` 只认单表达式**。`localStorage.setItem(...); …; true` 这种多语句体
   嵌进去就是语法错误，整段包装脚本一行都不跑 → 报"页面没有回传结果"，看不出原因。
   **必须 `eval(<JSON 字符串>)`**：返回 completion value，与 `executeJavaScript(script, true)` 同义。
2. 🔴 **不能轮询 `document.readyState` 判页面就绪**。导航途中旧文档仍是 `complete`，
   第一条探针在旧上下文里立刻为真，紧接着的求值落进正在拆掉的上下文 → "第一条成功、
   第二条必超时"。用 `WebviewWindowBuilder::on_page_load` 的 `Finished` 事件。
3. 🔴 **独立 data 目录 + `--disable-web-security`，且不带 `--remote-debugging-port`**。
   独立目录是隔离（复用主窗口那份会把主窗口 cookie/localStorage 一起清空）；
   `--disable-web-security` 对应 JS 的 `webSecurity: false`（带凭据的跨站请求遇上上游
   `ACAO: *` 会被拒）；不带调试端口是因为独立目录会建第二个 WebView2 environment，
   端口已被主窗口占用时第二个起不来（窗口壳建好、里面没 webview）。
4. 🔴 **non-`Send` 的 future 交给专用线程**。`qishui_qr_login` 的 `BoxFuture` 刻意不带 `Send`
   （注释原文：P3 桥接层再在调用侧包专用线程）。axum handler 必须 `Send`，所以
   `spawn_blocking` + 线程内自建单线程运行时跑完整段，只回传 `Result<Value, QrLoginError>`。
   **core 里三份 `AuthHost` 实现一行没改**。

**实跑结论**（`ztest/qishui-probe.js`，真起隐藏窗口）：`seed 页就绪 → msToken 写回 →
安全页就绪 → bdms 就绪`，`GET /api/qishui/login/qrcode` 回 200 且带真令牌与 SVG 二维码。
证明资产服务器、本地 `bdms` 重定向、签名注入、`a_bogus` 44 位校验、上游下发**全部成立**；
只剩真人扫一次码。

---

## 8. 测试策略

四层，各管一段，不重叠：

| 层 | 内容 | 数量目标 | 跑在哪 |
|---|---|---|---|
| **L1 录制用例** | `cases.jsonl`（A/B 级）+ 契约快照（C 级） | A 级模块 100% 覆盖；Top 30 路由有快照 | `cargo test -p` / `rust-anything diff` |
| **L2 Rust 单测** | crate 内部逻辑、错误分支、脱敏规则 | 每个 pub fn 至少 1 条 | `cargo test --workspace` |
| **L3 契约守卫** | `public/` sha256 + `/api` 字面量双向比对 + `desktopWindow` 方法数 = 116 | 3 条脚本 | CI |
| **L4 e2e 冒烟** | 启动 → 搜索 → 播放 → 歌词 → 桌面歌词 → 壁纸 → 退出 | 1 条主链 + 3 条分支 | `tauri-driver` + msedgedriver（Windows） |

**明确放弃**：把 204 个源码字符串断言移植成 Rust。它们在 Electron 侧防的是"有人手滑改了 `.js`"，Rust 侧换语言后前提消失，重新写等于复制噪音。`docs/GUARD-LEDGER.md` 转只读。

---

### 第十四刀：汽水 logout 的 `clear()` + Spotify 配置 / 令牌 / OAuth

**汽水**：`/api/qishui/logout` 补上 `qishuiQrLogin.clear()` 的等价物 ——
`backend.clear()`（代次 +1、清 active/confirmed、抹配置里的 cookie/msToken、清分区）→
删令牌 → 写空 cookie。槽空则跳过；`clear()` 失败回 500（分区没清干净不能谎报成功）。

**Spotify**：三层一次接通。

| 层 | 文件 | 说明 |
|---|---|---|
| 存储 | `crates/mineradio-server/src/spotify_store.rs` | 两份 JSON 的读写删；`MR1` 信封读作空、写前备份 |
| 纯逻辑 | `mineradio_core::spotify_auth` | `pkce_pair` / `oauth_state`（base64url 无填充） |
| 路由 | `handlers.rs` | `/api/spotify/{status,config,logout}` |
| OAuth 宿主 | `src-tauri/src/spotify_login.rs` | 本机回调监听 + 系统浏览器 + 换码 + 落盘 |
| 桥 | `src-tauri/src/bridge/commands.js` | 四个方法 + `spotify-oauth-url` 事件 |

**四条定下来的规矩**

1. 🔴 **`MR1` 信封读作空、写前备份**：加密本体是 Electron `safeStorage`（app 绑定），
   Rust 没有对应物；直接覆盖会抹掉旧版授权且无法回滚。
2. 🔴 **`code_challenge` 必须 base64url 无填充**：标准 base64 会被 `invalid_request` 拒，
   错误里不说字母表的问题。
3. 🔴 **`state` 不对的回调只回一句话，不终结本次**；**同一时刻只允许一次授权**
   （Windows `SO_REUSEADDR` 允许重复 bind，回调会落到先绑的那个）。
4. **登出只删令牌，不动配置**（Client ID 是设置，不是凭据）。

### 第十五刀：Apple Music 六条路由接真实语义

`AppleMusicApi<R: Requester>` 早已搬完并有 recorded 回放，缺 `Requester` 真实现。
这一刀先接 `NoRequester`，让六条路由从 501 变成**正确的失败语义**
（`APPLE_MUSIC_RUNTIME_UNAVAILABLE`，与 Electron 未装宿主时完全一致）。
501 会被读成"还没搬"并隐藏入口；两者混淆就永远分不清是没搬还是没装。

**下一步**：`Requester` = 独立原生进程 + stdin/stdout 逐行 JSON（`{id, operation, ...}` /
`{id, ok, data|error}`，并发 24、`native_<n>`）。业务操作不直接透传 —— 父进程要用
`companionRequests.cjs` 的 `requestExpression` 把 `readFromPage` 等六个函数
`toString()` 嵌进页内表达式（462 行）。计划 `include_str!` 原样带着那份脚本，
Rust 只做进程管理与调度；宿主二进制在 P5 随 `resources/apple-music/` 发出。

### 第十六刀：Apple Music 的 `Requester` 真实现（`apple_music_host.rs`）

第十五刀之后唯一缺的就是这个。实现没有重写那 462 行 JS：`scripts/gen-apple-music-expressions.js`
从 `desktop/apple-music/*.cjs` 里 `Function.prototype.toString()` 抽六个函数的源码，
生成 `crates/mineradio-core/src/apple_music_page.rs`（610 行 raw string），Rust 在
`request_expression` 里把它们拼回 `requestExpression` 的同一条表达式。`applemusicexpr:check`
（第 56 个 `*:check`）比对生成物与 JS 源码，改一边不改另一边就红。

进程侧只做：懒启动 / 复用 / 断开、JSON 行协议、`document` 事件（代数 + URL）、
预算与 `not-ready`/`busy` 重试、超时断开。**只接五个读操作**（search / playlists /
playlistTracks / playlistTrackCount / lyrics）—— 播放、账号、电台在渲染层的
`appleMusicRequest` 桥里，`keepVisible` / 播放串行链 / `prepareNext` 代次都没搬。

三个坑：
1. **行协议必须带 `\n`**：宿主按 `\n` 切行，少了它就一直等下一段字符，父进程只能等到超时，
   两侧都没有任何错误可看（`evaluate("1+1")` 白等 20s）。
2. **父进程绝不能主动 `navigate` 去拉起页面**：宿主 `Start()` 自己会 `Navigate`，
   父进程再发一条会让 `NavigationCompleted` 判失败 → 宿主 `Stop()`（实测 745ms 退出）。
3. **`evaluate` 表达式上限 100 KB**（`Encoding.UTF8.GetByteCount`）：六个函数 + JSON
   约 42 KB，安全，但以后往里加函数要先算这笔账。

验收：`cargo test -p mineradio-core --test apple_music_host_live -- --ignored`（真宿主，
临时 profile，未登录 → `auth-required`，与 `ztest/am-node-baseline.js` 走 JS 版的答案
逐字相同）。`/api/apple-music/request` 仍是 503：它转发的是播放/账号/电台/
收藏，不在这一层。

---

### 第十七刀：网易云首页推荐 `/api/discover/home`（`discover_home.rs`）

501 桩里少数「自己就能出结果」的一条：三条上游都是网易云读取，cookie 从 `.cookie` 来，
不碰渲染层。`scripts/record-discover-home.js` 切 `handleDiscoverHome` 与
`mapDiscoverPlaylist` / `mapDailyRecommendationSongs` / `mapSongRecord` / `mapArtists`
的原文，桩替换 `getLoginInfo` 与三条上游，产 32 条回放。

三个不对称点（都是 JS 的现状，别"顺手统一"）：

1. **未登录一次都不出网**：`getLoginInfo()` 在 `userCookie` 空时早退，路由给 starter
   形状（多一个 `mode: 'starter'`）。回放里那条的请求序列只有 `login`。
2. **`personalized` 的 raw 没有 `Array.isArray` 保护**，`resource` 与 `songs` 有。
   前者在 `result` 不是数组时抛 `TypeError` → 500，后两者落空列表。
3. **`playlists` 是私人推荐（≤6）在前、公开歌单（≤8）在后**，合并后 `slice(0, 10)`。

URI：`personalized` → `/api/personalized/playlist`；`recommend_resource` →
`/api/v1/discovery/recommend/resource`；`recommend_songs` → **`/api/v3/…`**（v3 不是 v1）。

副产物：`getLoginInfo()` 抽成 `handlers.rs` 的 `login_info_for`（缓存 + 失效清 cookie），
`/api/login/status` 也改用它 —— 两条路由共用同一份 30 秒缓存。

### 第十八刀：QQ 音乐搜索 `/api/qq/search`（`qq_search.rs`）

播放器在 QQ 源上「能切平台、不能搜」的一刀。三段上游全是**匿名**读取：

| 步骤 | 通道 | 备注 |
|---|---|---|
| `qqFullSongSearch` | `POST musics.fcg?sign=` | 手机端接口，`comm` 20 个字段 |
| `qqSmartboxSearch` | `GET smartbox_new.fcg` | 仅当全量搜索空**且** `offset === 0` |
| `qqSongDetail` | `POST musicu.fcg` | 每首一次，`Promise.all` 并发 |

**签名吃键序**：`qq_common::qq_search_sign` 对 `JSON.stringify(payload)` 做 SHA1，
再从摘要里按固定下标取字符、与 20 个字节常量异或、base64 去 `[/+=]`。
所以 `search_payload` 的插入顺序就是协议 —— 单测
`search_payload_keeps_the_signed_key_order` 钉着 `comm.ct/cv/v/…` 与
`param.searchid/query/page_num/num_per_page/…` 两段前缀与后缀。
`searchid` = `String(Date.now()) + String(Math.random()).slice(2, 8)`，
录制时两者都钉死（`1700000000000123456`），否则 fixture 每次都漂。

**四处不对称**：

1. 三层 clamp：路由 `max(4, min(30, …))`、`handleQQSearch` 与 `qqFullSongSearch`
   各 `max(1, min(30, …))`。
2. 只有全量搜索的错被 `catch` 吞；smartbox 的错直达 500。
3. 兜底条件带 `offset === 0`。
4. `requestJson` 严格 `JSON.parse`（不剥 JSONP），`parseJSONText` 剥 ——
   为了这条，`QqSearchIo` 只发请求、只回文本，解析留在编排层。

**回放钉请求序列**：`tests/qq_search_recorded.rs` 逐条比 URL / 方法 / 头 / 体，
再比最终歌曲表；20 条 fixture 覆盖三种 `item_song` 变体（`body` / `song.list` /
`list`，以及 `data` 直接当 body）、两条去重路径、JSONP（smartbox 与 detail）、
detail 空 `track_info`、smartbox 502、`limit=0→12` / `limit=99→30` /
`offset=25→page_num=3`。

URL 编码用 `url::form_urlencoded`（`URLSearchParams` 的序列化器，空格 → `+`），
`smartbox_url` 的参数顺序即契约。

**实测**：`desktop:smoke` 第 11 条真出网拿到 4 首「七里香」/ 周杰伦 /
`mid=004Z8Ihr0JIu5s`。签名错的话上游只回空结果（静默失败），命中本身就是证明。

---

### 第十九刀：酷狗搜索 `/api/kugou/search`（`kugou_search.rs`）

一趟上游（`song_search.kugou.com/song_search_v2`），没有签名键序、没有并发。
真正要照抄的是三件事：

1. **分页对齐**：`skip = start % lim`，先回退到页边界取一页；第一页满才补第二页，
   不满就 `slice(skip)` 直接收工（否则翻到末尾永远多打一次上游）。
2. **缓存键带身份**：`vip|<sha256(userid\ntoken\nmid\ndfid)>:小写关键词:lim:start`，
   2 分钟 / 120 条，「写入后 size > 120 删 `at` 最老的一条」。
3. **空关键词零请求**（连带不查缓存）。

`KugouSearchIo` 与 QQ 那条同构：只发请求、只回文本，解析与
`Invalid JSON from <url>` 的文案留在编排层。

**回放**：18 条，逐条比 URL（14 个参数的顺序）/ 方法 / 头（`Cookie` 永远在）/
歌曲表；`repeat: 2` 的那条钉「同 key 只出网一次」。

**🔴 真上游探针**（`tests/kugou_search_live.rs`，`#[ignore]`）：**不是 TLS 问题**。
当时的判断是「Node 拿 `total: 480`，reqwest / Python / curl 拿 `total: 0`，已排除代理、编码、
请求头、HTTP 版本、TLS 版本与套件，只剩 ClientHello 指纹差异」，于是怀疑腾讯 KWS 的
「非白名单指纹 → 空结果」策略。**19:00 复核把这个判断证伪了**：第二十刀的可切换 TLS 栈让
schannel 与 rustls 并排跑，命中率一样（各 1/5），而 **Node 自己也只有 1/4**（`0,0,480,0`）；
固定到 `120.233.110.105` 时能拿 480，其余三个解析地址 0/3；同一 IP 也会 `480,0,0`。
真因是**上游边缘实例间歇返回空结果**，客户端改什么都没用。复核表见 `docs/STATUS.md` §0.15。
探针已改成最多 3 次尝试（每次换新 cache，空结果会被缓存 2 分钟）。

### 附：第二十刀的取舍（TLS 栈可切换，`docs/STATUS.md` §0.16 有完整清单）

- **两条腿同时编译**：`reqwest` 的 `tls_backend_native()` / `tls_backend_rustls()` 是运行期选择，
  不是 Cargo feature 二选一 —— 否则「切一下试试」要重编整个工作区。
- **rustls 用 `rustls-no-provider` + 自己的 `ring`**：`aws-lc-rs` 要 cmake + NASM，本机没有；
  `ring` 只调 MSVC 的 `cl`，`ztest/cargo.bat` 已配好 PATH。
- **TLS 配置进 `reqwest::Client` 的缓存键**。不进的话「同一个 `HttpClient` 先后用两套栈」
  会静默复用第一套，表现是「改了 env 却没变化」。
- **`from_env()` 对非法值报错而不是回退**：静默回退会让「切了栈但没生效」伪装成
  「换了后端也一样被挡」——正是这次差点误判的形态。（服务端装配处仍回退，但会打红字，
  因为 `new_http_client()` 返回 `Option`，没有往上抛错的通道。）
- **诊断器与正式路径共用 `TlsConfig::apply_to`**，避免「探针能用、服务不能用」。
  `--resolve` 存在的理由是把 DNS 也控住：酷狗解析出 4 个地址，只有其中一个有时给数据。

---

## 9. 构建与发布

### 9.1 安装器（最容易被低估的一块）

现状：`build/installer.nsh` **1,222 行**，含**自定义语言选择页**（7 语言：简中/繁中/港繁/英/西/日/俄），选中后写 `userdata/.installer-language`，主进程 `getInstallerLanguage()` 读取并决定首启语言。

Tauri 的 NSIS 由 Handlebars 模板生成。**加钩子（`NSIS_HOOK_PREINSTALL`）改不了页面结构** —— 要保留这个语言页，必须：

| 做法 | 说明 |
|---|---|
| `bundle.windows.nsis.template` → 自定义 `installer.nsi` | 复制 Tauri 默认模板，在欢迎页前插入语言选择页（`nsDialogs`），其余逻辑照抄 |
| 复用现有 `installer.nsh` 的业务逻辑 | 目录校验、快捷方式、卸载保留 userdata 等，逐段搬进自定义模板 |
| 7 语言字符串 | Tauri 自带 `SimpChinese/TradChinese/English/Spanish/Japanese/Russian`，但 `zh_TW` 与 `zh_HK` 需自定义 `LangString` |

验收：安装包在 7 种语言下都能选、装完首启语言正确、卸载不删 `userdata`。

### 9.2 WebView2 运行时

`bundle.windows.webviewInstallMode`：

| 模式 | 适用 | 建议 |
|---|---|---|
| `downloadBootstrapper`（默认） | 有网环境 | 体积最小，但国内网络下载 `msedgewebview2` 可能失败 |
| `embedBootstrapper` | 有网、怕下载失败 | ⏩ **推荐**：引导程序内嵌，约 +1.8 MB |
| `offlineInstaller` | 完全离线 | +约 130 MB，安装包翻倍 |
| `fixedRuntime` | 需锁定内核版本 | 体积最大，但能规避"用户系统 WebView2 太旧" |

Win11 自带 WebView2；Win10 绝大多数有。v1 目标 Win x64 → 用 `embedBootstrapper` + 安装失败时给明确提示（别静默退出）。

### 9.3 更新（2026-12-11 锁定：notify-only，与 Electron 一致）

- **不引入 `tauri-plugin-updater`，不生成 Ed25519 密钥。** 客户端只提示新版本并打开发布/下载页，
  **暂时不提供热更新、不自动下载、不自动安装** —— 与 v3.3.0 现行策略一致
  （`desktop/main.js` 无 `electron-updater`/`autoUpdater`；`docs/update/latest.yml` 是 notify 清单；
  `/api/update/download*` 恒 410 `UPDATE_EXTERNAL_ONLY`）。
- 发布物沿用 `latest.yml`（notify 清单，不写 `files/path/url/sha512`）+ 安装包 + `SHA256SUMS`；
  不生成 `latest.json` / `.nsis.zip.sig`。
- 多镜像只影响「打开发布页」的候选链接顺序，不涉及 updater endpoints。
- 将来若要恢复热更新的评估清单见 `docs/REMAINING-PLAN.md` §3.5（密钥托管/镜像/回滚）。

### 9.4 CI 14 条流水线映射

| 现有 workflow | 处置 |
|---|---|
| `ci.yml` | 改：`npm test` → `cargo test --workspace` + `npm run check:quick`（旧分支跑） |
| `windows-build.yml` | 改：`electron-builder` → `tauri build` |
| `release.yml` | 改：产物改 `tauri build` 的 Setup.exe；`latest.yml` 保持 notify-only（不生成 `latest.json`/签名） |
| `release-dry-run.yml` | 改：同上，只构建不发布 |
| `electron-integration.yml` | 删 → 由 L4 e2e 替代 |
| `qa.yml` | 保留（QA 脚本仍在旧分支跑） |
| `codeql.yml` | 改：加 `rust` 语言 |
| `npm-audit.yml` | 保留（`public/` 仍有 vendor 依赖）+ 新增 `cargo-deny` |
| `dependency-review.yml` | 保留 |
| `package-integrity.yml` | 改写为产物校验 |
| `pr-governance.yml` `actions-security.yml` `coverage.yml` `scheduled-integration.yml` | 基本保留，`coverage` 换 `cargo-llvm-cov` |

### 9.5 许可

- 产品仍是 **GPL-3.0-or-later**；`public/` 里两个 AGPL 模块（流光/商籁）原样保留，靠 GPLv3 §13 组合 —— **不许再写 "clean-room"**（见用户级记忆与本仓库 `NOTICE.md`）。
- 新增 `cargo-deny`：`licenses` 白名单 + `bans` 重复版本 + `advisories`。
- `NOTICE.md` 增补 Rust 依赖清单（Tauri/axum/tokio/windows 等）。

---

## 10. 风险登记册

| # | 风险 | 影响 | 处置 | 验收 |
|---|---|---|---|---|
| **R1** | 凭据不可迁移 | 用户需重登 6 平台 | D3：检测旧 key，只提示不导入 | 新装 6 平台全通；旧用户重登后设置/歌单/曲库都在 |
| **R2** | WebView2 ≠ Chromium | 白屏/特效失效/音频异常 | P1 先做渲染冒烟；把 three.js、backdrop-filter、WebAudio、透明歌词窗列为必测 | 截图逐页对照 v3.3.0 |
| **R3** | 测试网几乎全废 | 回归无网 | L1 录制 + L3 契约守卫 | A 级模块录制全覆盖；Top 30 路由有快照 |
| **R4** | 原生能力缺失 | 圆角/DWM/HID 回归 | windows-rs 逐项重写，每项有可观测验收 | §5.4 表逐行过 |
| **R5** | 完整桌面模式（106 KB 单体）| 切进/切出残留、Explorer 异常 | 单独一个子阶段，先做最小可用（图标层 + 壁纸底图），不做花活 | 进出 20 次无残留进程/窗口 |
| **R6** | 文件拖入路径拿不到 | 本地曲库导入失效 | `onDragDropEvent` 队列 + 对话框降级 | 拖文件夹能导入能播 |
| **R7** | 安装器自定义页迁移 | 装完语言错/装不上 | 自定义 NSIS 模板（§9.1） | 7 语言安装矩阵 |
| **R8** | napi 桥在 Electron 里 ABI 不兼容 | `shadow` 灰度不可用 | 试点第 3 步实测；不行就放弃灰度 | `.node` 能被 Electron 45 require |
| **R9** | rust-anything 停更/不适用 | 少一把尺子 | 产物是普通 crate；退路见 6.8 | 去掉工具后 `cargo test` 仍全绿 |

---

## 11. v1 验收清单（DoD）

- [x] `tauri build` 产出 `Mineradio-<ver>-Setup.exe`，7 语言可选（**全部 7 种**：`zh_cn`/`zh_tw`/`zh_hk`/`en_us`/`es_es`/`ja_jp`/`ru_ru`），装完能启动 —— P5-1/P5-2（安装 harness 60/60，产物 15.68 MiB，安装版冒烟 6/6）。
- [ ] `public/` sha256 与 v3.3.0 完全一致（0 处改动） —— **未勾**：4 个文件有意改动（协议适配 / 异步 gate 登录 bug / 全部退出清 WebView2 cookie / 登录卡品牌色），
      提交 `3880a7c` `b768fb0` `af5e012`；需用户逐条签字。未签字前 L3 契约守卫（`node scripts/public-hashes.js --check`）保持红。
- [x] 125 条 `/api` 路由全部有 Rust 实现，Top 30 有契约快照且全绿 —— parity 125/125、0 条 501。
- [ ] 130 项 `desktopWindow` 契约（116 个顶层方法）全部可用，前端控制台零 "非桌面环境" 报错 —— 130/130 已接线（P3），控制台零报错待双壳 QA 复跑。
- [ ] 6 平台登录（网易云/QQ/酷狗/汽水/Spotify/AM）全通；旧用户重登后数据不丢 —— 网易云/QQ/酷狗/汽水/AM 已实测，Spotify 客户机路径待真机复核。
- [ ] 桌面歌词窗透明、无边框、可拖动、歌词跟随 —— 待真机验收。
- [x] 壁纸引擎：列表、启停、拖动跟手、最小化即停、退出无残留 —— P4-5（协议预览/媒体实测、退出清理通过）。
- [ ] 本地曲库：拖入文件夹 → 导入 → 播放 → 重启仍在 —— 待真机验收。
- [ ] **整桌模式 + 图标层（v1 必带）与 v3.3.0 观感一模一样**…… —— 合成/层级/图标层/进出已实测（`docs/P4-VERIFICATION.md`），**逐帧录屏对比待用户执行**。
- [ ] 圆角/全屏/最大化在 Win10 与 Win11 均正常 —— Win10 已验，Win11 未验。
- [x] 更新提示可用：改 `latest.yml` 版本后前端提示出现，点开 GitHub Releases —— P5-4 离线 e2e（`MINERADIO_UPDATE_MANIFEST` 9.9.9 → 提示 → 打开 Releases）。
- [ ] `cargo test --workspace` + `clippy -D warnings` + `cargo-deny` + L3 契约守卫全绿 —— test/clippy/deny 绿（1224 tests、`deny.toml`），public hash 红（见第 2 条）。
- [x] `NOTICE.md` / `docs/THIRD_PARTY_PORTS.md` 更新完毕 —— P5-3（`NOTICE-RUST.txt` 526 crates）。
- [x] Electron 代码归档在 tag `v3.3.0-electron-final`，可一键回滚 —— tag 已推送（`7c493f0`）。
---

### 第二十刀（服务端 parity 系列）：`mineradio-http` 的 TLS 栈可切换（`tls.rs`）

`HttpClient` 带一份 `TlsConfig`（后端 / 版本区间 / 是否跳过证书校验），
native-tls 与 rustls **同时编译**，运行期用 `MINERADIO_TLS_BACKEND` 挑一条
（`reqwest` 的 `tls_backend_native` / `tls_backend_rustls` 本来就是运行期选择）。
缓存键从「超时」变成「(超时, TLS 配置)」，否则两条栈共用连接池。
`examples/tls_probe` 是配套的手工诊断器（`--backend` / `--resolve` / `--header`）。

这套开关的起因是酷狗 `total: 0`，但**结论被推翻了**：两个后端命中率一样，
Node 的 `https.get` 自己也只有 1/4 —— 是上游边缘实例间歇返回空，与 ClientHello 无关。
复核过程与「`&` 被 cmd 截断」的坑见 `docs/STATUS.md` §0.15。

### 第二十七刀：网易云评论 `/api/song/comments`（`netease_song_comments.rs`）

上一刀收尾写「网易云系已清零」—— **错了**。用「`api_routes.rs` 的 path 集合 −
`handlers.rs` 里出现的字符串」做差集才发现 `/api/song/comments` 还躺着 501。
那张「剩下 3 条」的表是肉眼维护的，永远不会自己提醒你漏了一条。
**以后核数字一律用差集，不用表。**

一条路由两种方法：GET 读评论（不需登录，`comment_music`）、POST 发/回复评论
（要登录，`comment`）。六个照抄点：`id` 优先取 body、读取的 `limit` 下限是 **6**、
`hot` 只在 `offset === 0` 且 `hotComments` 为真时整份替换、空内容评论被 filter、
`t = replyTo ? 2 : 1`、`timestamp` 传了但没人读。

两个真正会踩的坑：

1. **业务码非 200 时 `request.js` 会 reject**。上游回 `{code: 250}`（限流）时 `status`
   落在 `(100,600)` 且不在 `SPECIAL_STATUS_CODES` → throw → 路由 catch 成 500。
   第一版只看 `send` 的 `Ok/Err`，把 250 当成 200 + `created:false`，回放当场打红。
2. **登录判定是 GET 开、POST 关**。Rust 侧 GET 不能走 `require_netease_login` ——
   那条为了判登录会再出一次网，而 JS 的 GET 根本没过 `requireLogin`。
   路由测试因此钉住两条相反的顺序：GET 缺 id 是 400、POST 缺 id 是 401。

顺带把三条**把 `/api/song/comments` 当作「501 样本」**的旧测试换成 `/api/kugou/lyric`
（路由接上真 handler 之后，那些断言必然红）。

### 第二十八刀：收听上报 `/api/listen/report`（`listen_report.rs` 补全）

`listen_report.rs` 原本只有 326 行：两个请求的**校验 + journal 键**，没有任何平台上报。
这一刀补到 1113 行，四块：

1. `ListenReportIo` trait —— 宿主只需实现 `netease` / `qishui` / `netease_login` 三条
   上游 + `seeds()` / `config()`，编排与网络彻底分开（回放测试用假 IO，服务端用
   `ReqwestListenReportIo`）。
2. `handle_platform_listen_report` —— 校验 → 重复判定 → 三平台分流 → 写回 journal；
   返回体字段顺序照 `Object.assign` 的顺序。
3. `ListenJournal`（`open` / `entry` / `remember`）—— 顶层 `"version": 1`，
   最多 600 条（按 `submittedAt` 倒序），`写入临时文件 + rename`，损坏文件按空 journal。
4. scrobble 构造器（`build_scrobble_request` / `scrobble_logs`）—— `SCROBBLE_URI =
   /api/feedback/weblog`、`crypto: weapi`、`logs[].json` 里 `action: play`；
   `scrobble_logs` 单独抽出来是为了让测试能跨语言比字段顺序（真实请求体是密文）。

几个只有读源码才会发现的分歧：

1. **重复判定在登录判定之前**。命中 journal 就回 `accepted:true / duplicate:true /
   platformSubmitted:true`，且**不再落盘**；先查登录的话，一首已经上报过的歌在登出后
   重放会变成 `NETEASE_LOGIN_REQUIRED`。
2. **只有「真提交成功」才写 journal**。未登录（`NETEASE_LOGIN_REQUIRED` /
   `QISHUI_LOGIN_REQUIRED`）、不达标、非网易云/汽水平台都不写 —— 路由测试因此断言
   「全软失败时 journal 文件根本不存在」。
3. **journal key 用的是归一化后的 cookie**。`server.js` 启动时
   `userCookie = normalizeCookieHeader(c) || rawCookieFallback(c)`，key 是
   `provider:sha256(credential)[..16]:sessionId`；Rust 在编排入口重做同一步归一
   （`cookies::normalize_cookie_header` + `raw_cookie_fallback`），否则同一账号换一份
   带 `Path=`/`Domain=` 的 cookie 就认不出「重复」。
4. **网易云 scrobble 的非 200 是 throw**：`err.code = 'NETEASE_SCROBBLE_FAILED'`、
   `err.statusCode = code`；路由只在 `statusCode === 401` 时回 401，其余（含限流 250）
   一律 502。`time = max(1, floor(listenMs / 1000))`，`sourceId` 只认纯数字串，否则 `0`。
5. **汽水只发一条 POST**：`/luna/pc/me/recently-played-media`，体是
   `{ media: [{ type: 'track', id: <字符串> }] }`，`timeoutMs: 6500`，
   `errorCode: 'QISHUI_RECENT_PLAY_REPORT_FAILED'`；业务码非 0 时错误码带
   `QISHUI_PC_API_` 前缀（`QISHUI_PC_API_1000016`）。`qishuiCookieHasLogin` 是正则，
   **空值也算登录**（`sessionid=` 就算），与 `normalizeCookieHeader` 的「空值保留」配套。

测试：`mineradio-core/tests/listen_report_submit_recorded.rs` 回放
`scripts/record-listen-report-submit.js` 的录制（11 条 handle + 8 条 qishui）：
handle 侧比结果对象 / 抛出的错误码 / **journal 落盘内容** / `scrobble` 的 `logs` 原文；
汽水侧比 URL 参数顺序、header 顺序与取值、body、6500ms 超时与错误码文案。
服务端 `listen_report_route_reports_rejections_like_js` 钉住路由的软失败（未登录 200、
不达标 200、空体/`[]`/坏 JSON 都归一成 `{}` 走同一分支）与「没提交就不落盘」。

顺带：`record-listen-report-submit.js --check` 进 `package.json` 与 CI
（一致性脚本 66 → **67**）。**本机 `dj:check` 是既存漂移**（fixture 与 recorder 同属
`90e6a7d` 却对不上，`--write` 会改 14 行），与本刀无关，未修。

### 第二十六刀：天气电台 `/api/weather/radio`（`weather_open_meteo.rs`）

第二条把「外部 HTTP」接进编排的路由（第一条是 Apple Music 的宿主）。零件早就在
`weather_radio.rs` 里（情绪合成 / 种子查询 / 打分排序，247 条回放钉着），这一刀补
open-meteo 的 geocode + forecast 与 `buildWeatherRadio` 的 4 + 2 搜索编排。

**最容易写错的一步是「拿输出对象去算情绪」**：JS 内存里缺字段是 `NaN`，序列化才是 `null`，
而 `Number(null) === 0`。第一版直接喂输出对象，`feels` 变成 0 → 命中 `feels <= 3.0` 的
`snow` 分支，缺 `apparent_temperature` 的晴天被排成「冷空气电台」（单测当场打红）。
所以 mood 的输入要先过一层 `mood_input()`：六个「可能为 NaN」的字段为 `null` 时删键。

同一类分歧还有 `open_meteo_weather_label`：`Number(undefined)` 要落到「天气」兜底，
`Number(null)` 才是「晴」。

`clampNumber` 的 `fallback = NaN` 也要留意：`Number('')` 是 `0`，但它先判 `value === ''`
就返回 fallback —— 空串坐标等于「没坐标」（走 geocode），而 `' '` 真的落成 `latitude=0`。

本地时区（`new Date().getHours()`）不引 `chrono`：Windows 上一次 `GetLocalTime` 的
`extern "system"` FFI 就够（`SYSTEMTIME` 16 字节全 `u16`）。`local_hour` 作为注入参数，
回放因此能覆盖「夜里 22 点 → night 前缀」。

搜索侧另开 `WeatherSearchIo` 端口（`-> impl Future + Send`）：`SearchIo::send` 是
`async fn in trait`，直接泛型化推不出 `Send`，而 axum handler 的 future 必须 Send。

15 条回放（11 `weather` + 4 `radio`）逐条比对上游 URL、错误文案、完整输出与搜索调用序列。

剩下的两条都**不属于网易云**：`cuefield/transition`（`cuefield/` 6683 行 JS 的规划器，
只有 feedback 那半边搬了）与 `custom-source/resolve`（`desktop/custom-source/` 1572 行的
用户脚本宿主机，先要决定 Tauri 侧怎么承载 `node:vm`）。

### 第二十五刀：播客 DJ 解码运行时 `/api/podcast/dj-beatmap`（`dj_decoder.rs`）

上一刀把这条路由记成「缺 mp3 解码依赖」。这一刀补运行时：symphonia（纯 Rust，
`default-features = false, features = ["mp3"]`）+ 自己切帧。

**最容易走错的一步**：想用「可增长的 `MediaSource` + 反复 `next_packet()`」做增量解码。
实测不行 —— `MediaSourceStream` 读到 EOF 就把 `end of stream` 记进内部状态，之后 source
再长也不读（300 帧按 1KB 分块只解出 180 帧）。`FormatReader` 又不暴露「回退到上一个包
末尾」，所以只能自己切帧：解析 4 字节帧头算帧长，完整帧交给同一个 `MpaDecoder`。

复用同一个解码器实例不是优化，是正确性要求：MP3 的 bit reservoir（`main_data_begin`）
引用前几帧的主数据，每帧新建解码器会让每帧第一 granule 解成噪声。

第二处坑是**跨块不能重复做「首帧校验下一帧」**：块末尾常是「完整帧 + 半帧」，每块都校验
就永远校验不过，`pending` 不再前进（单测里直接卡死）。用 `synced` 标志：只有第一次同步校验。

`AudioIo` 这一刀从「不加 Send 约束」改成 `-> impl Future + Send`：axum 0.8 要求 handler
future `Send`，而泛型函数里 `I::fetch(..).await` 的 `Send` 性无法从 `async fn` 的 RPITIT
推出来。连带 `MpegDecoder: Send`、五个泛型函数加 `Sync`、`warn` 加 `Send`、回放桩的
`Cell`/`RefCell` 换 `AtomicUsize`/`Mutex`（换之前回放测试编译不过 —— 约束是真的在起作用）。

server 侧整段进内存再按 64 KiB 切块（JS 是流式）。2 小时 128 kbps ≈ 115 MB，与 `/api/audio`
同一笔账，流式改造留给 P4。

这一刀之后网易云系只剩 `weather/radio`：第二十六刀补上了 open-meteo 的两条外部 HTTP
与搜索编排，第二十七刀补上了上一轮漏算的 `song/comments` —— **到这里网易云系清零**。
剩下的 `cuefield/transition`（`planCuefieldTransitionFromCache` 未移植）与
`custom-source/resolve`（音源解析器整套未移植）都不属于网易云，是两个独立子系统。

### 第二十四刀：订阅 / 点赞 / 播客七条（`netease_subscribe.rs` + `netease_podcast_my.rs`）

四条订阅类 + 三条播客。前者是「`requireLogin` → 一条上游 → `{success, code, body}`」，
后者是「`getLoginInfo` → 多路合并」，两套登录语义在同一刀里并存。

**最值钱的一条**：`request.js` reject 出来的是 `{status, body, cookie}`，**没有 `message`**。
七条路由的 `catch` 都写 `error: err.message`，于是 `JSON.stringify({error: undefined})`
把键丢掉 —— 失败回包只剩 `{provider, success: false}` / `{items: []}`。第一版给 `error`
塞字符串，回放立刻打红。

其余照抄的：`String(x) !== 'false'` 的假否定（`0` / `''` / `'no'` 全算订阅）；
`playlist_subscribe` 的 `data.checkToken` 只在 `t === 1` 时塞，但 `query.checkToken = true`
**无条件**执行 → 取消那条也带 `X-antiCheatToken`；`comment_like` 的 query 只认 `commentId`
（`?cid=` 取不到）；`threadId` 是 `'R_SO_4_' + id` 的字符串拼接；`album/subscribe/check`
翻页最多 8 页且 `offset += rows.length`。

播客三处不对称：`my` 三路各自 `try/catch`（单条挂掉只让自己变空）；`my/items` **没有**
那层兜底（上游 reject 直接 500，且回包连 `loggedIn` 都没有）；`liked` 的两级兜底
（sati → record_recent_voice）都吞异常，永不让请求失败，且 sati 完全不吃 limit / offset。

两层 clamp 都进了回放：路由层 `max(6, min(30, parseInt || 18))`、
`fetchMyPodcastItems` 里 `max(8, min(60, Number || 30))`。`parseInt('12abc')` 是 12。

录制脚本仍是「真模块 + request 桩」：四条 / 六条上游 `require` 官方包，播客那五个映射
函数从 `server.js` 切原文（不能 require —— 顶层会碰 safeStorage）。

**网易云系剩下 4 条，各有硬障碍**：`dj-beatmap` 缺 mp3 解码依赖（`dj_pipeline` 本体已搬
且有回放，但没有 `AudioIo` / `DecoderProvider` 的生产实现）；`weather/radio` 缺
`fetchOpenMeteoWeather`（两条外部 HTTP + geocode 兜底）与 33 行编排；`cuefield/transition`
的 `planCuefieldTransitionFromCache` 未移植；`custom-source/resolve` 整套未移植。

### 第二十三刀：建歌单 / 收藏单曲 `/api/playlist/create` + `/api/playlist/add-song`（`netease_playlist_edit.rs`）

三条上游、两种加密：`playlist_create` 与 `playlist_track_add` 是**显式 weapi**，
`playlist_tracks` 只写 `createOption(query)` → 落 **eapi**（连 UA 都从桌面换成
`UA_API_IPHONE`）。

- **create**：`name` 过 `String(…||'')` 再 `trim()`，空 = 400；`privacy` 缺省 `'0'`。
  上游只要 `request()` resolve，路由就回 200 —— **不看** `body.code`（502 在白名单里，
  于是「上游内部错误」也会被当成建成功，JS 就是这样）。
- **add-song**：首选 `playlist_tracks`（eapi），`code === 512` 时把 `trackIds` **翻倍**
  重试一次（重试那趟不再接异常）；失败退 `playlist_track_add`（weapi），两趟都失败回
  409（`code === 401` 时回 401），并带 `attempts` 两条。

最值钱的一条：**`resolved` 不能事后用 `body.code` 反推**。`request.js` 的白名单
（`201/302/400/502/800/801/802/803`）把 `body.code` 抬成 200 并 resolve，而断网时 axios 的
`.catch` 构造的是 `{status:502, body:{code:502,msg}}` 再 **reject** —— `code` 恰好也在白名单里。
于是 `Answer { resolved, value }` 两者一起带着走；只留 `{status,body,cookie}` 会让「连不上」
被判成成功（回放里 `create: 传输失败 → 500 空体` 立刻打红）。

其余四处：成功时 `body` 是**嵌套**的（`playlist_tracks` 把应答对象又包了一层
`{status:200, body:{...res}}`），非 512 失败那条是**扁平**的 `error.body`；
`normalizeApiCode` 是 `body.code || body.body.code || payload.status || 0` 再 `Number()`
（`NaN` → `null`）；`normalizeApiMessage` 的兜底是**空串**；`success` 还要求体里没有 `error`。

30 条回放（`record-netease-playlist-edit.js`）与别的录制器做法不同：三条上游**直接
`require` 官方 API 包的真模块**，只把 `request` 换桩 —— 512 翻倍、`[{type:3,id}]` 摊平、
`createOption` 的实参个数这些规则本身在模块里，手抄等于另写一个实现。白名单那行也是从
`util/request.js` 正则抠出来的。两条都是写操作，回放是唯一的行为证据。

`request_body.rs` 顺手补了 `readRequestBody` 的「JSON 解析失败退成表单体」；
`/api/song/like` 目前仍只认 JSON（已知偏差，待下一刀统一）。

### 第二十二刀：网易云「我的歌单」`/api/user/playlists`（`netease_user_playlists.rs`）

单上游（`user_playlist` → `POST /weapi/user/playlist`，data 是
`{uid, limit, offset, includeVideo: true}`），但两条路：

- **全量**：`offset=0` 起翻，每页 200、最多 80 页，按 `String(pl.id||'').trim()` 去重。
  三条 break 的**顺序**是契约：够 `maxItems` → 本页不满 → 到 `total`。
- **分页**：`requestedLimit || requestedOffset || has('paged')` 任一成立时只发一趟，
  回 `total`（会被抬到 `offset + 本页条数`）/ `nextOffset` / `hasMore` + `partial: true`。

四个 falsy 陷阱（每一条都能单独把行为改错）：

1. **未登录回 200** + `{loggedIn:false, playlists:[]}`，**不是 401**（红心那两条才是 401）。
2. `?offset=0` 与 `?limit=0` 都是 falsy → 走**全量**；`?paged=`（空值）反而算分页，
   因为判断用的是 `has()` 不是 `get()`。
3. `parseInt(x || '0', 10) || 0` 是**前缀**解析：`12abc` → 12、`abc` → NaN → 0、
   `-3` → 夹成 0、`5000` → 分页那趟夹到 200。为此在 `js.rs` 新增了 `js_parse_int`
   ——`Number()` 在这个位置是错的（`Number('12abc')` 是 NaN）。
4. **回包形状**：无 `id` 键的歌单，`pl.id || (pl && pl.id)` 两边都是 `undefined`，
   `JSON.stringify` 会把 `id` 键**整个丢掉**；而 `pl === null` 时保留 `id: null`。
   `map_netease_playlist_meta` 只会给 `null`，所以本模块的 `map_one` 补了
   `shift_remove("id")`。全量那条路到不了这个边界（去重先丢无 id 的），只有分页能走到。

23 条回放同时断言「出网趟数 + 每趟 (uid, limit, offset) + 最终回包」；
`record-netease-user-playlists.js` 抽的是**四个辅助函数原文**（含两个常量），
只把 `user_playlist` 换桩 —— 翻页 / 去重 / total 兜底这些规则不手抄。

### 第二十一刀：网易云红心 `/api/song/like{,/check}`（`netease_like.rs`）

三个上游、两种加密：`like` 走 **weapi**，`song_like_check` 与 `likelist` 走 **eapi**
（后两个的 `createOption(query)` 少个实参，与 `/api/logout` 同一个坑）。

`/api/song/like/check` 有**两级**：先把 `JSON.stringify(ids.map(Number).filter(Boolean))`
喂给 `song_like_check`；一个都没答上来就退到 `likelist` 拉全表求交集。
**首选的失败被吞**（`catch { console.warn }`），兜底那趟才抛成 500 —— 所以
`LikeIo::send` 返回 `Result`，两个调用点对它的处理**故意不一样**。

`/api/song/like` 的 `like` 只认字面量 `"false"`：
`String(body.like ?? (query.like || 'true')) !== 'false'`。

登录判定在参数校验**之前**（`requireLogin` 是第一句）：缺 id 且未登录时回 401 而不是 400，
路由测试专门钉这个顺序。17 条回放记的是「上游收到什么 + 路由回什么」，其中 3 条断言
400 之前**一次都不出网**。

## 附录 A：125 路由清单（按域，P2 搬运顺序）

`app` → `cover` / `audio` → `lyric` → `search` → `song` → `album` → `artist` → `playlist` → `user` → `login`(网易云) → `qq` → `kugou` → `podcast` → `discover` → `weather` → `listen` → `beatmap` → `custom-source` → `cuefield` → `update` → `apple-music` → `qishui`（需 WebView2 扫码）→ `spotify`（CDP，最后）

理由：前 6 组是纯转发/纯解析，最容易验证；最后两组依赖外部客户端，风险最高。

## 附录 B：116 方法分组（P3 搬运顺序）

窗口/系统 → 缓存 → 本地曲库/内置歌单 → 导入导出 → 登录 → 自定义音源 → 更新 → Apple Music → 游戏模式 → 桌面模式/图标 → 壁纸引擎（最重，最后）

## 附录 C：生产依赖替换对照

| 现依赖 | 用途 | Rust 替代 |
|---|---|---|
| `NeteaseCloudMusicApi` | 网易云 weapi/eapi 全套 | 自实现：`aes` + `rsa` + `reqwest`，按 API 逐个对拍 |
| `music-metadata` | 本地曲库读标签 | `lofty` |
| `mpg123-decoder` | `dj-analyzer` 解 MP3 做节奏分析 | `symphonia`（mp3 feature）或 `minimp3` |
| `node-hid` | Halo PixelBar | `windows` crate HID API |
| `qrcode` | 汽水登录二维码 | `qrcode` crate |
| `gsap` | 前端动画 | 不动（`public/vendor/`） |

## 附录 D：P0 一次性脚本产物

| 脚本 | 产物 | 校验方式 |
|---|---|---|
| `ztest/extract-contract.js` | `docs/API-CONTRACT.json` | CI 比对 `public/js` 字面量集合 == 契约集合 |
| `ztest/hash-public.js` | `docs/PUBLIC-HASHES.txt` | `sha256sum -c` |
| `ztest/ra/kugou-samples.jsonl` 等 | 录制输入样本 | 人工审阅（不含 token） |

## 附录 E：QQ 曲库四读施工记录（2026-12-09，未提交）

这一刀的产物：`crates/mineradio-core/src/qq_playlist.rs`（~740 行）、
`qq_artist_album.rs`（~360 行）、录制器 `scripts/record-qq-playlist.js`、
两份 fixture（14 + 8 例）、两份回放测试、`mineradio-server` 四个 handler 与一条契约测试。

### 抄错的点（按踩坑顺序）

1. **数字 id 不是字符串**：`mapQQPlaylist` 的 `id` 与 `mapQQArtist` 的 `id` 在上游是
   number（`77` / `9`）。用 `jsString()` 会变成 `"77"`，逐字节断言立刻红；要保留原类型。
2. **播放量是 `playCount`，`listenCount` 不是它**：喜欢歌单卡没有播放量字段，别补。
3. **喜欢卡 creator 不是 `user`**：JS 写的是 `creator:`，里面放 `mapSinger(user)` 的产物。
4. **`favorite` 缺省是 `true`**：`pl.favorite !== false`，undefined / null 都算收藏。
5. **喜欢卡封面缓存键是 `userId`**：`getQQLikedPlaylistCover` 按 uin 缓存、空串删除；
   算不出时回退 `QQ_DEFAULT_LIKED_COVER`。
6. **喜欢歌单 id 是两个**：页面上是 `"liked"`，内部 `dirId` 是 `"201"` 且带 `dirid:201`；
   `mapQQPlaylist` 会把它改写成 `id:"liked"`。
7. **歌单曲目在服务端又切了一次页**：`total_song_num` 大于当前页时
   `slice(0, limit)`；否则 `slice(offset, offset+limit)`。`total` 用 hint 而不是 current length。
8. **`parseInt` 的 `||` 顺序**：`parseInt(limit || '36') || 36` 对 `"0"` 得 0 再落 36，
   但 `num = Math.max(1, Math.min(500, parseInt(limit || '30', 10) || 30))` 在 0 时才落 1。
   路由层与 handler 各夹一次，别合并。
9. **歌手/专辑都是两段上游**：专辑 = `musicu AlbumSongList.getAlbumSongList` +
   `c.y.qq.com music.trackInfo.getAlbumInfo`（时间/描述）；歌手 =
   `musicu SingerInfo.getSingerInfo` + `c.y.qq.com music.Search.getSingerSongList`
   （还补发一次 `SingerInfo.getSingerInfo` 拿歌手图）。
10. **`Promise.allSettled` 永不 reject**：自建/收藏单路失败当空列表处理；
    「喜欢」失败仍要 `buildQQLikedPlaylistCard(info, null, 'QQ_LIKED_UNAVAILABLE')` 占位。
11. **请求顺序不是契约**：三路并发，回放断言把 `requests` 按 route 排序再比。

### 回放怎么钉

`qq-playlist-recorded.json` 的每个用例带 `login`（cookie 对象 + `userId`）、`coverCache`
（喜欢卡封面缓存）、`upstreams`（按 route 键：`created:<uin>`、`collected:<uin>`、
`playlist:<disstid>`、`liked:<song_begin>`；`musicu` 的响应包成 `resp` 字段）与
`requests`；`qq-artist-album-recorded.json` 的 route 是 `album:<mid>`、`artist:<singermid>`。
上游返回 `callback(...)` 的用例走 `parse_json_text`（JSONP 剥壳），不走 `requestJson`。

### 还剩什么

`/api/qq/song/url`（vkey + 多线路 probe + 降级返回体）、`/api/qq/lyric`
（musicu GetPlayLyricInfo + legacy 歌词兜底）、`/api/qq/logout`（清 `.qq-cookie`）、
`/api/qq/song/comments`（分页评论）。song/url 最大：先做 recorder，把 probe 的
status/reason 也录进去，再按 `quality_candidates` 逐步对拍。

## 附录 F：QQ 播放三读施工记录（2026-12-09，未提交）

附录 E「还剩什么」里的三条（`song/url`、`lyric`、`song/comments`）在这一刀补齐；
`/api/qq/logout` 也已在曲库刀同轮完成（清 `.qq-cookie` + 清喜欢卡封面缓存）。至此 QQ 系清零。

产物：`crates/mineradio-core/src/qq_playback.rs`（~930 行）、`mineradio-http` 新增
`Client::request_prefix`（只读响应前缀，供音频探测）、`handlers.rs` 的
`ReqwestQqPlaybackIo` + 三个 handler + 三条分发臂、`tests/qq_playback_recorded.rs`、
录制器 `scripts/record-qq-playback.js`、fixture `qq-playback-cases.jsonl`（12 条）。

### 抄错的点（按踩坑顺序）

1. **JS 的 probe 有两层**：路由调的是 `probeQQAudioUrl`（server.js:3681 薄包装），
   真正判定在 `probePlaybackAudioUrl`（3634）。录制器桩要对准后者，否则参数/返回值都对不上。
2. **`requestPrefix` 不能只靠 `Range`**：CDN 可能忽略 Range 回整首 200，读完 8 KB
   就断开才是 JS `res.destroy()` 的等价物。
3. **探测成功不只看状态码**：`ok = (200|206) && sample>=512 && 非文本 Content-Type &&
   magic 非空`。`audio_probe_magic` 复用 `qq_common`。
4. **候选是 sip × purl 的笛卡尔积**：外层 sip、内层 purl；每试一次扣
   `min(2000, deadline-now)` 的总预算（6.2s），`remaining<300` 就停。
5. **降级体字段顺序即契约**：`url` 空但 `error/reason/message/qqCode/rawMessage/tried/probeFailures`
   都要在，且 `qqCode`/`rawMessage` 在 info 为假值时整键省略。
6. **歌词 id 的类型**：响应里 `id` 是数字（`0`/`12345`），空时是 `''`；不能用 `jsString` 一刀切。
7. **评论缺 id 时补一次 detail**：`try/catch` 吞错，拿不到就回
   `Missing QQ song id` 空列表（200），不是 400。
8. **vkey 的 `timeoutMs` 是 6s**，其它上游 10s —— 这个字段不进录制对比形状。

### 回放怎么钉

`qq-playback-cases.jsonl` 每条带 `cookie`、`random`、`now`、`upstreams`（键是
`vkey` / `lyric-musicu` / `songdetail:<mid>` / `lyric-legacy:<mid>` / `comments:<topid>:<page>`）、
`requests`、`probes`、`probeCalls`。断言三件事：每次 HTTP 调用的
`{url,method,headers,body}`（去掉 route）逐字节相等；每次探测的 `{url,timeoutMs}` 相等；
最终 body 或错误文本相等。`random`/`now` 由 fixture 固定，`guid` 才可复现。

## 附录 G：酷狗歌单两读施工记录（2026-12-09，K1，未提交）

产物：`crates/mineradio-core/src/kugou_library.rs`（~700 行）、录制器
`scripts/record-kugou-library.js`、fixture `kugou-library-cases.jsonl`（12 条）、
`tests/kugou_library_recorded.rs`、`mineradio-server` 三个 handler + 三条分发臂 + 一条契约测试。
覆盖 `/api/kugou/logout`、`/api/kugou/user/playlists`、`/api/kugou/playlist/tracks`。

### 抄错的点（按踩坑顺序）

1. **JS 的 `id` 是原始入参**：返回体 `id: String(playlistId || listid)`，不是解析后的数字
   listid —— 回放抓出过一次（`collection_1_2_1000_4` vs `1000`）。
2. **`playbackReady` 是两读的硬闸**：没登录/没 token 就回 `KUGOU_AUTH_REQUIRED`，
   一个网关请求都不发；`authExpired` 恒 `true`。
3. **分页是「从尾部切」**：先探第 1 页拿 `total`，`origStart = max(0,total-offset-pagesize)`，
   再按 `pagesize` 折页；`playlistIndex` 的基数是页面 offset（不是接口页起点）。
4. **非 paged 最多 500 轮**：空页 / 不满页 / 已达 `total` 任一即停，最后统一倒序一次。
5. **`hasListShape` 六个位置**任一 `Array.isArray` 即可，但 `status` 必须 `Number()===1`；
   形状不对回 `KUGOU_PLAYLIST_RESPONSE_INVALID`。
6. **`upstreamCode` 有才出现**：网关 `status===0` 时取 `error_code/err_code/errcode/errno`；
   普通网络错误没有这个键，`JSON.stringify` 会整键丢掉。
7. **昵称/头像优先 auth**：`auth.nickname || profile.nickname`（反向），空时是空串，
   不是 `酷狗 <id>`（后者只属于登录接口）。

### 回放怎么钉

录制器不切函数，直接 `require` 真实 `server/kugou-api.js`，把 `http.request` 换成假实现；
按 `{url,bodyIncludes}` 匹配场景（分页页码在 body 里，URL 相同）。每条 fixture 带
`cookie`、`args`、`plan`、`requests`、`result`；测试逐条比对 `{url,method,headers,body}`
请求序列与返回体，`route_paging` 复刻路由层夹取（limit 10..50 / offset >=0）。

### 还剩什么（K2/K3）

K1 只做了两读 + logout。同文件里还有：`song/url`、`lyric`（K2，含探测）；
`recommendations`、`song/like`、`song/like/check`、`playlist/add-song`（K3）。

## 附录 H：酷狗歌词施工记录（2026-12-09，K2-歌词，未提交）

产物：`crates/mineradio-core/src/kugou_lyric.rs`（~200 行，含 4 条单测）、录制器
`scripts/record-kugou-lyric.js`、fixture `kugou-lyric-cases.jsonl`（8 条）、
`tests/kugou_lyric_recorded.rs`、`handlers.rs` 的 `ReqwestKugouLyricIo` + handler + 分发臂 +
一条契约测试。`/api/kugou/lyric` 从 501 变成真编排。

### 抄错的点

1. **`duration` 的 JS 语义**：`String(Math.max(0, Number(x) || 0))` —— `'abc'` → `NaN||0` → `0`，
   不是 `NaN`；空串/缺参也是 `0`。
2. **`accesskey` 是 `candidate.accesskey || ''`**：null 不能变成字符串 `"null"`
   （`jsString(null)` 会，回放抓出过一次）。
3. **尽力 base64**：解出来必须含 `[` 或 CJK 才算歌词，否则原文返回（上游会给纯文本 LRC）。
4. **搜索参数顺序**：`ver,man,client,keyword,duration,hash[,album_audio_id]`，下载是
   `ver,client,id,accesskey,fmt,charset`；查询串顺序也进 fixture。

## 附录 I：酷狗社交四路由施工记录（2026-12-09，K3，未提交）

产物：`crates/mineradio-core/src/kugou_social.rs`（~1,050 行，含 4 条单测：签名/资源形状/网关错误/查询串；行为由 8 条回放钉着）、录制器 `scripts/record-kugou-social.js`、
fixture `kugou-social-cases.jsonl`（8 条）、`tests/kugou_social_recorded.rs`、
`handlers.rs` 的 `ReqwestKugouSocialIo`（同时实现 `KugouSocialIo` 与 `KugouLibraryIo`）+
四个 handler + 分发臂 + 一条契约测试。`/api/kugou/{recommendations,song/like/check,song/like,playlist/add-song}`
从 501 变成真编排。

### 关键语义（照抄 JS 的坑）

1. **安卓签名把请求体当字符串拼**：`signatureAndroidParams(params, bodyObj)` 里
   `${typeof data === 'object' ? JSON.stringify(data) : data}`，而调用方传的是**已字符串化**的
   body —— 所以 Rust 侧要传 `js_stringify(body)` 的字符串，传对象会得到 `[object Object]`。
2. **clienttime 两套单位**：网关 query / params 是 **秒**（`floor(now/1000)`），
   `get_all_list` 与加歌请求体是 **毫秒**；`guess_like` 的 `clienttime` 是毫秒、`key` 用
   `sign_params_key`（appid+clientver+clienttime秒+salt）。
3. **H5 请求体里的 `userid` 是数字**：`Number(auth.userid)`；放字符串会让 `signature_h5_params`
   的 `JSON.stringify(body)` 少一对引号，签名直接错。
4. **「我喜欢」fileid 的缓存键是 `hash.toLowerCase()`**，值 `global_collection_id`；翻页探测
   一次最多 6 页 × 50，命中即停；`typeof global_collection_id === 'number'` 才收。
5. **加歌成功判定**：`data[0].global_collection_id` 或 `data[0].id` 存在；`like=false` 时调
   `del_song`，bizcode 同为 200 才算成功；JS 的 `Number(result.bizcode) !== 200` 会把
   `"200"` 也当 200。
6. **未登录门槛不一致**：`recommendations`/`like/check` 回 **200** + `KUGOU_AUTH_REQUIRED`，
   `song/like`/`playlist/add-song` 回 **401**；`add-song` 的 `Missing playlist id` 在 401 之后。

## 附录 J：酷狗播放地址施工记录（2026-12-09，K4，未提交）

产物：`crates/mineradio-core/src/kugou_playback.rs`（~950 行，含 3 条单测：
会员探测解析 / 试听判定 / 五档降级顺序）、录制器 `scripts/record-kugou-playback.js`、
fixture `kugou-playback-cases.jsonl`（8 条）、`tests/kugou_playback_recorded.rs`、
`handlers.rs` 的 `kugou_song_url` + 分发臂 + 一条契约测试、`AppState.kugou_playback`
（URL 缓存 15 分钟 / 上限 240 条，会员探测 TTL 10 分钟与 JS 模块级缓存对齐）。
`/api/kugou/song/url` 从 501 变成真编排。

### 关键语义（照抄 JS 的坑）

1. **会员探测先于取地址**：`fetchVipInfo` → `attachPlaybackStatus` → `effectiveQuality`；
   会员档没权益时直接 `vip_required`（不发取地址请求），非会员档没权益先回落到
   `quality_standard`。
2. **游客提前返回不发请求**：`hash` 缺失 / `memberTrackHint && !hasSession && !playbackKeyReady`
   都在任何 HTTP 之前短路，回 `MISSING_HASH` / `login_required`（零请求）。
3. **候选文件名的顺序即策略顺序**：`qualityCandidatesFrom(requestedQuality, templates)`
   生成 5 档 × 各自 mediaId；`pickPlayUrl` 严格按下标取第一个非空 `url`，不重排。
4. **试听请求体带 `album_audio_id`**，且 `x-router: trackercdn.kugou.com`；`free_part:1`，
   `area_code:1`，`module` 用**下划线**的 `cdn_trial` / `cdn_tracker`。
5. **五档策略顺序**：H5 签名 → 网页（`userid:0&token:`）→ 移动（Android 签名，
   `x-router:trackercdn.kugou.com`）→ 网页重试 → 安卓网关 `v5/url`（`x-router:gateway.kugou.com`，
   UA 必须带 `Android`）。成功判据：`status===1 && url`（网关 `status===0 && url`）。
6. **限制原因判定**：有 `priviledata.vip` + 没会话 → `client_only`；有会话 → `vip_required`；
   否则看 `privilege` / `fail_process`；`trial` 判定要求 `free_part` 为真且 `privilege<=10`
   （无 privilege 时 `fail_process===501`）。
7. **`fileKey` 取 `album_audio_id` / `mixSongId`**，缺了试听探测必然失败（JS 用 `undefined`，
   请求体里干脆没有该字段）。
8. **探测预算冻结**：JS 的 `budgetDeadline = Date.now()+9000` 在整个循环里会随真实时间推进；
   回放需要确定性，Rust 侧 `now_ms()` 只在入口取一次（写死预算），语义等价但回放可复现。

## 附录 K：汽水「我的歌单 + 歌单详情」施工记录（2026-12-09，Q1，未提交）

**目标**：把 `/api/qishui/user/playlists` 与 `/api/qishui/playlist/tracks` 从 501 变成真编排。
只走**网页会话**线（cookie 有 `sessionid`），打 `api.qishui.com/luna/pc/*`。

### 为什么不需要 a_bogus

`qishui-api.js` 里 `qishuiWebCommonParams()` / `pc_app_params` 这两套 PC 数据接口参数是固定的
`device_platform=web / aid=386088 / app_name=luna / version_code=30010000 / ...`，**没有任何签名字段**。
`a_bogus` 只出现在 `qishuiSignedQuery`（网页歌曲接口）和浏览器桥签名里；`track_v2` 那类原生接口
还要 `X-Helios` 头，本刀不碰。所以「汽水必须吃签名」是个过时的印象。

### 结构

| 文件 | 作用 |
|---|---|
| `crates/mineradio-core/src/qishui_library.rs` | `QishuiLibraryIo{request_json}`、`handle_user_playlists`、`handle_playlist_tracks`、90 秒 library/detail 缓存、cursor 续页（10 分钟、最多 12 个）、`normalize_integral` |
| `crates/mineradio-core/tests/qishui_library_recorded.rs` | 6 条回放：请求序列（URL/header 顺序/cookie 归一）+ 最终应答 |
| `scripts/record-qishui-library.js` | patch `https.request`，固定时钟/随机数；6 用例；记录 `status` 与 `upstreams` |
| `crates/mineradio-server/src/handlers.rs` | `ReqwestQishuiLibraryIo`（client 可为 `None`）+ 两个 handler + 两条分发臂 |
| `crates/mineradio-server/src/lib.rs` | `AppState.qishui_library` 字段 + 无 cookie 路由测试 |

### 编排要点（照 JS 抄，别「优化」）

- 先 `getQishuiStatus` 结果当输入；`webSession` 或 `token` 都没有 → **纯本地拼装，不碰网络**。
  失败体 `qishuiSessionFailure`：只置本地字段，`capabilities.feedSongTab = status.tokenConfigured`，
  其余能力 false。
- `fetchQishuiWebLibrary`：`/luna/pc/me` 决定 `loggedIn`；然后并行（`Promise.allSettled`）
  collection / recent / me-collection，各自失败只记 `libraryErrors`；liked 卡从 me / recent 选，
  选不到给 `buildVirtualPlaylist(QISHUI_LIKED_PLAYLIST_ID, '我喜欢的音乐', ...)`；
  虚拟 feed 兜底同理；最后去重、过滤失效项、`updatedAt` 降序。
- `fetchQishuiWebPlaylistTracks`：liked/recent/feed 走虚拟歌单（`getVirtualPlaylistTracks`），
  其余走 `/luna/pc/playlist/detail` 翻页，cursor 最多 12 个、10 分钟内有效；
  返回 `{playlist,tracks,offset,limit,nextOffset,hasMore,partial,total}`。
- 整数值收口：JS `JSON.stringify(3)` 是 `3`，Rust `f64` 会被写成 `3.0`，必须 `normalize_integral`
  （本刀又踩一次，回放全红）。
- `Number(opts.limit) || 50`：路由只在 `limit || offset` 非零时传 opts；0 在 handler 里回落 50。

### 偏差（如实记录）

1. 旧 token-only 推荐流分支没搬：web 会话缺失时只回 `QISHUI_TOKEN_REQUIRED` /
   `QISHUI_FEED_UNAVAILABLE`，不伪造推荐数据。
2. cache 是值不是 `Promise`，并发请求可能多打一次上游，对结果无影响。
3. 录制机器产生的 `status` 里有 `tokenFile` / `signatureBridge` 这类机器字段，fixture 原样当输入用；
   **不要**在 Rust 侧重算 status。

### 数字

parity 84 → **86 / 125**（剩 39 条 501）；core + server 817 条测试；一致性脚本 73 → **74**。

## 附录 L：汽水剩余 12 条施工记录（2026-12-09，Q2，未提交）

把汽水 14 条数据路由里剩下的 12 条一次接完（`user/playlists` + `playlist/tracks` 是附录 K）。
`track_v2` 原生签名接口**不搬**：它要求官方 SodaMusic 客户端的 `X-Helios`/`X-Medusa` 签名，
Rust 宿主的 `load_binding` 明确不提供；歌词与播放地址改走公开的 SEO 接口兜底。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/qishui_extra.rs` | 1,257 行：搜索 / 推荐流 / 评论读写 / SEO 歌词 / SEO 播放 / 喜欢三件套 / 收藏 / 加歌 / 签名桥骨架 + 单测 |
| `crates/mineradio-core/tests/qishui_extra_recorded.rs` | 11 条回放（请求序列 + 结果逐字段） |
| `crates/mineradio-core/tests/fixtures/qishui-extra-cases.jsonl` | 录制产物，带 `status` 输入与 `upstreams` 计划 |
| `scripts/record-qishui-extra.js` | 录制器；`--check` 与 fixture 逐字节比对 |
| `crates/mineradio-server/src/handlers.rs` | 12 个 handler + `qishui_extra_io` + 12 条分发臂 + POST body 白名单 + 契约测试 |
| `crates/mineradio-server/src/lib.rs` | `AppState.qishui_extra` 字段 + 初始化 |

### 编排要点

- **搜索**：`/luna/pc/search/track`，参数 `q/cursor/count/search_method:'input'`，
  `limit ∈ [1,18]`（路由先 clamp 到 `[4,20]` 缺省 12），120 秒缓存；空关键词不发请求。
  结果里 `nextOffset = offset + songs.length`、`hasMore` 由 cursor 与条数共同决定。
- **推荐流**：先 `/luna/feed/song-tab`，404/空再 `/luna/pc/feed/song-tab`，90 秒缓存；
  两条都空时退回「liked + recent + 前 4 个歌单详情」拼 12 条，失败体 `QISHUI_WEB_FEED_EMPTY`。
- **评论**：GET `/luna/pc/comments`（`group_id/cursor/count/group_type:0`），无 cookie 时
  本地回 `QISHUI_COOKIE_REQUIRED`；POST `/luna/pc/comments/create`，返回带 `comment` 或 `null`。
- **歌词**：先查缓存，再打 `beta-luna.douyin.com/luna/h5/seo_track`，只取
  `track.lyric_info.{lyric,tlyric}`；`extract_lyrics` 负责 base64 / 转义 / LRC 归一。
- **播放地址**：同一条 SEO 接口（3000 ms），`player_info` 里的 `PlayInfoList` 走
  `collect_track_v2_streams` → `best_stream_candidate` → `seo_playback_result`；
  拿不到流就回 `unavailable('source_unavailable')`，错误文案里点明「缺官方签名」。
- **写操作**：喜欢/收藏/加歌都是 `pc_app_params` + JSON body，`strip('qishui:')` 前缀与
  `like`/`collected` 的字符串 `'false'` 判定照抄 JS。
- **签名桥**：`authorize` 打开客户端并写本地绑定，`revoke` 只删记录；两者都回
  `{provider, ok, bridge}`（JS 的 `Object.assign` 顺序）。

### 踩过的坑

1. **`web` 参数不是 `pc_app_params`**：推荐流走 `{aid:386088, app_name:'luna_pc', device_platform:'web', channel:'pc_web'}`
   + `SodaMusic/3.1.0` UA，base 是 `api5-lq.qishui.com` → `api.qishui.com` 回退；
   搜索/详情走 `pc_app_params` + LunaPC UA。混用会 403。
2. **`JSON.stringify(0)` 是 `0`**：`offset/limit/total` 用 `compact_number` 收口，否则回放全是 `0.0`。
3. **`null` 当字符串**：opts 里缺字段时 `text()` 给他 `"null"`；用 `value_text` 把 `Null` 当空串。
4. **`status` 是输入不是输出**：fixture 里录的是 JS `getQishuiStatus()` 的结果，Rust 侧原样用；
   不要重算（机器字段/文件路径都会漂）。
5. **`handleQishuiFeed` 的 `feedSongTab` 能力位**：`status.feedSongTab` 为 false 时 JS 直接走
   library 兜底，fixture 里专门录了这条分支。

### 偏差（如实记录）

1. `track_v2` 原生签名通路不搬；歌词/播放只有 SEO 兜底。JS 在有官方客户端时能拿到更好的流，
   Rust 回 `source_unavailable` 并说明原因。
2. token-only 搜索/推荐分支不搬（`configured` 有 token 但无 web 会话时回 `QISHUI_TOKEN_REQUIRED`）。
3. 播放的 `vipRequired`/`privilege` 提示不参与 Rust 判断，会员档位按流自带 tier 走。
4. 缓存是值不是 Promise（并发可能多打一次）。

### 数字

parity 86 → **98 / 125**（剩 27 条 501）；闸门 core+server 931 条测试；一致性脚本 74 → **75**。

## 附录 M：Spotify Web API 14 条施工记录（2026-12-10，S1）

把 Spotify 14 条数据路由从 501 一次接完：`search`、`recommendations`、`user/playlists`、
`playlist/tracks`、`album/detail`、`lyric`、`song/url`、`song/like{,/check}`、
`album/like{,/check}`、`playlist/{add-song,collect,create}`。实现面 `spotify_extra.rs`
（1,268 行）+ `spotify_web.rs`（263 行，token 读取 / 401 刷新 / 429 限流）。

本刀取舍：
1. **只接 Web API 线**。JS 优先走 pathfinder（`withSpotifyPartner`），录制时把它打成失败，
   强制走官方 Web API 兜底分支；partner 通道要 web-player 的 `client-token` + spclient，
   单独一刀（与 CDP 客户机一起评估）。
2. **歌词**在 spclient `pathfinder` 上，不在 Web API；本刀固定回空歌词（`source:"none"`），
   不伪造。
3. **播放直链**固定 metadata-only（Web API 不提供音频），如实回 `provider_limited`。

坑：
- `requireSpotifyScopes` 读的是**已存令牌里的 scope**。status 接口在未登录时用
  `DEFAULT_SPOTIFY_SCOPES` 兜底，拿 status.scopes 判权限会 401 而不是 403。
- 写操作缺 id 是 500 `SPOTIFY_ITEM_ID_REQUIRED`（JS `throw`），不是 400。
- `song/like` 的 query 形参是 `id` / `spotifyId` / `uri`（不是 `ids` 数组）；
  `ids` 是 `song/like/check` 的。
- `json!` 宏里不能塞含 `let` 的块表达式。

## 附录 N：Spotify 客户机 10 条施工记录（2026-12-10，第七刀 / 第六十一刀）

开工前踏勘结论：核心状态机已搬完（`spotify_cdp_session.rs` 1,039 行 + `spotify_cdp.rs` 461 行 +
`spotify_cdp_bridge.rs` 284 行 + 回放测试），缺的只是生产版传输、host 与 server 接线。
下面是实际做法与踩到的坑。

### N.1 实际做法

1. **依赖**：`mineradio-core/Cargo.toml` 加
   `tokio-tungstenite = { version = "0.24", features = ["rustls-tls-webpki-roots"] }`；
   `futures-util` 补 `sink` feature（`SinkExt`/`StreamExt`），`tokio` 补 `net`/`io-util`。
   走 rustls + webpki-roots，避开 Windows 上的 OpenSSL 链接问题。rsproxy 镜像实证可拉包。
2. **`crates/mineradio-core/src/spotify_ws.rs`**（新，631 行）实现三个东西：
   - `WsCdpTransport`：`open(port, timeout)` 先用 `tokio::net::TcpStream` 发
     `GET /json/list?t=<ts> HTTP/1.1`（`Host: 127.0.0.1:<port>`、`Connection: close`），
     手写解析响应头与 `Content-Length` 定长体（Chromium 的响应带 length，不做 chunked），
     按 `serde_json` 数组挑 `webSocketDebuggerUrl`：优先 `url` 含 `open.spotify.com` 的 page，
     否则第一个带 ws url 的；再 `client_async(url, stream)` 建会话。
     非 200 报 `CDP_HTTP_<code>`，没有目标报 `CDP_NO_TARGET`，连接失败报底层错误。
   - `WsCdpSession`：`send` 发 `{"id":n,"method":…,"params":…}` 文本帧，循环收帧直到 `id` 匹配；
     忽略无 `id` 事件；`Text` 与 continuation 分片聚合；`Ping` 回 `Pong`、`Close` 收尾。
     `evaluate` 走 `Runtime.evaluate{returnByValue:true, awaitPromise:true}`，取 `result.result.value`，
     String 且看起来是 JSON（`{`/`[` 开头且 `serde_json` 能解析）就解析，否则原样返回。
   - `SystemCdpHost`：`now_ms` 取 `SystemTime` 的 UNIX_EPOCH 毫秒；`nonce` 用单调计数 + 时间低位拼
     32 位 hex；`sleep` = `tokio::time::sleep`；`log` = `eprintln!`（Tauri 侧以后可换 tracing）。
3. **server 接线**：`AppState.spotify_cdp = Arc<std::sync::Mutex<SpotifyCdp>>`（对应 JS 的模块级
   `spotifyCdp` 单例，`SpotifyCdp::new(SystemCdpHost, WsCdpTransport, None)`）；
   `handlers.rs` 加 10 个 handler、10 条 dispatch 臂、`command`/`play-track` 的 body 白名单；
   查询参数沿用既有 `query_str` / `query_number` / `clamped_query_int` 风格逐字段对齐 JS。
4. **测试**：`spotify_ws` 6 条本机假 CDP 单测（`TcpListener` 手回 `/json/list` 与 evaluate，
   不出网）+ 10 条「无客户端降级」契约测试（不允许 501/500）。
5. **录制器**：没做，也不补。JS 侧的 CDP 客户端是真 `ws` 连接，没有可注入的 transport 桩，
   桩不出确定性输入，所以本刀不录 fixture，用降级契约测试兜底。

### N.2 坑与偏差

- **`SpotifyCdp` 是 `!Sync`**：内部 `Cell`/`RefCell` 与 JS 单线程语义对齐，所以 `&self` 的 async
  方法返回的 future 全不是 `Send`。`AppState` 里放 `tokio::sync::Mutex<SpotifyCdp>` 时，axum 只在
  `lib.rs` 的 `.with_state` 处报 `the trait bound … Handler<_, _> is not satisfied`，看不出根因。
  解决办法：一次 CDP 操作整体进 `spawn_blocking`，闭包里 `Builder::new_current_thread().enable_all()`
  起 current-thread runtime 再 `block_on` 那个 `!Send` future；外层只拿 `Send` 的 join handle。
  tokio 1.54.1 的 `enter_runtime` 只在「已进入 runtime 的线程」里 panic，blocking 线程不满足该判定，
  所以嵌套 runtime 合法（已用 `AssertSendSync` 断言 + 实测验证）。
- `spawn_blocking` 的 join 失败（panic）回 `CDP_TASK_JOIN_FAILED`，不让 handler panic。
- `cdp-status` 是同步方法，不要绕 `spawn_blocking`，否则 2s 轮询多一次线程调度。
- `play-track` 无客户端时会先等页面就绪（500ms × 最多 12s），契约测试单条要 ~12s；
  全测试实测 21.094s。
- `MINERADIO_SPOTIFY_CDP_PORT` 未接（JS 从 env 读），初始端口固定 9222；`set_port` 只有 `launch`
  成功分支能触发，而 `launch` 本刀不搬。
- 窗口 / UIA 六条（`probe`/`launch`/`player`/`uia`/`media-key`/`minimize`）没有 Rust 等价物：
  `desktop/spotify-client-probe.js` 走 PowerShell WinRT SMTC + user32，属于 Tauri 窗口层，
  本刀按 JS catch 分支如实回 `{ok:false, error:"CDP_UNAVAILABLE"}`（`media-key` 带 `key` 回显）。

## 附录 N：Cuefield 过渡规划器搬迁计划（第六十四刀起，待开工）

`/api/cuefield/transition` 是服务端最后一条 501。它不是薄路由，而是把整个
`cuefield/`（6,683 行 JS）的规划链搬过来才会「真」——照搬 JS 的入口只是壳。

### 真实调用链（`server/server.js:5037`）

```
body(fromKey,toKey,fromLrc,toLrc,exitBias,maxEntryTime,recentRecipes,
     minimumListenUntil,enableLiveEndCrossfadeFallback,enableCadenceFallback,
     boundaryEvidence,tailEvidence)
  → planCuefieldTransitionFromCache({...readBeatMapCache})   // cuefield/mineradio-bridge.js:495
      → entryFromCache / analyzeCacheEntry   // 读 beatmap cache + LRC
          → analyzeStructure / cueProfileFromMap / section candidates
      → chooseTransitionWindow               // cuefield/transition-window-planner.js (1,352)
          → recipe planner                   // cuefield/recipe-planner.js (1,287)
      → transition artifact / bridge plan    // artifact + bridge-planner
  → sendJSON(plan)；catch → 400 {ok:false,error:err.code||err.message}
```

依赖模块（行数）：`structure-map`、`cue-profile`、`lrc-anchors`、`section-candidates`、
`adapter-mineradio`、`transition-window-planner` 1,352、`recipe-planner` 1,287、
`lyric-link`、`bridge-planner`、`transition-artifact`、`planner-contracts`、
`mineradio-bridge` 717（含输出组装）。

### 分刀（每刀都走录制器 + 回放 + 闸门）

| 刀 | 内容 | 判据 |
|---|---|---|
| 第六十四刀 | 数据层：`structure-map` / `cue-profile` / `lrc-anchors` / `planner-contracts` | 对同一 beatmap+LRC 产出与 JS 深度相等 |
| 第六十五刀 | 候选层：`section-candidates` + `adapter-mineradio` | 候选集合与打分序列相等 |
| 第六十六刀 | 窗口层：`transition-window-planner`（含 cadence / live-end 兜底） | 选定窗口、crossfade、preRoll 相等 |
| 第六十七刀 | 配方层：`recipe-planner` + `lyric-link` + `artifact` | 配方诊断与 artifact 相等 |
| 第六十八刀 | 接线：`planCuefieldTransitionFromCache` 入口组装 + 路由（读 beatmap cache、400 分支）+ 录制 12～16 例 | 整链输出与 JS 相等，501 清零 |

### 风险与工具

- 规划器大量使用 JS 数字/字符串隐式转换与排序稳定性；沿用 `js-reference` 技能的
  假值/`Number()`/`String()` 速查，逐处对齐。
- 输出是深嵌套对象，回放测试建议 `serde_json::Value` 全等比较（已有先例：
  `spotify-extra` 14 例、`qishui-library` 6 例）。
- 录制器复用 `scripts/lib` 的 https 桩；`readBeatMapCache` 用固定 JSON 文件替换。
- JS 侧单测（`tests/cuefield-transition-runtime.test.js` 129 行）可作为语义提示，
  但最终 oracle 仍以录制器实跑为准。

### 不做的事

- 不接 `cuefield/index.js` 的浏览器运行时（那是前端播放器侧的），只搬服务端规划链。
- 不做「假成功」：每刀合并前，未搬的链路仍返回 501，直到第六十八刀才切真。

**进展（2026-12-10）**：第六十四刀（数据层）已落地并回放 21 例——
`crates/mineradio-core/src/cuefield/`（`planner_contracts` / `lrc_anchors` / `cue_profile` /
`shadow_diagnostics` / `structure_map`，2,330 行）、`scripts/record-cuefield-data.js`（`--write`/`--check`）、
`tests/cuefield_data_recorded.rs` 全等回放。已知差异见 STATUS §0.29。下一刀：候选层。

**进展（2026-12-10 续）**：第六十五刀（候选层）已落地——`adapter_mineradio.rs` 624 行、
`transition_evaluator.rs` 642 行（JS 隐性依赖）、`section_candidates.rs` 866 行，
录制 17 例（含 28 个打分探针）。下一刀：窗口层 `transition-window-planner`。

**进展（2026-12-10 续 2）**：第六十六刀与第六十七刀之间的拆分已落地第一半——
`transition-router` / `musical-profile` / `boundary-evidence` 三模块 1,113 行 + 78 例回放。
下一个：`recipe-planner`（1,287 行）+ `lyric-link` + `transition-artifact`。

**进展（2026-12-10 续 3）**：第六十七刀（配方层）落地——`recipe-planner.js` 1,287 行 →
`recipe_planner.rs` 2,593 行，`lyric-link.js` 106 → 318，`transition-artifact.js` 196 → 488；
录制 49 例（6 首歌走安全时间线 → 窗口测量 → 配方候选的真实链，636 KB）。
下一个：`transition-window-planner`（1,352）+ `bridge-planner`（202）为第六十八刀；
入口 `mineradio-bridge.js`（717）+ 路由接线为第六十九刀。

**进展（2026-12-10 续 4）**：第六十八刀（窗口规划 + 桥接规划）落地——
`transition-window-planner.js` 1,352 行 → `transition_window_planner.rs` 2,944 行，
`bridge-planner.js` 202 → `bridge_planner.rs` 567；录制 32 例（9 首歌真实链，729 KB）。
顺带修了第六十七刀 `pick_anchors` 的 `null`/`undefined` 混淆（`null &&` 得 0，不是 fallback，
证据见 STATUS §0.33）。最后一个：`mineradio-bridge.js`（717）+ 路由接线 = 第六十九刀。

## 附录 O：Cuefield 入口桥 + 最后一条路由（第六十九刀，2026-12-10）

**目标**：把 `cuefield/mineradio-bridge.js`（717 行）搬成 Rust，并让
`POST /api/cuefield/transition` 从 501 桩变成真编排 —— 完成后 125/125，0 条 501。

**落地**：

- `crates/mineradio-core/src/cuefield/mineradio_bridge.rs` 1,752 行：
  `planCuefieldTransitionFromCache` / `buildLiveTailEvidence` / `analyzeCacheEntry` /
  compact 助手 / `transitionDiagnostics` / `applyBridgePlan`。复用 data / candidates /
  window / recipe 四层，不复制已搬函数。
- `pub trait BeatMapCache { fn read(&self, key: &str) -> Option<Value>; }`：JS 的
  `readBeatMapCache` 由宿主注入；`plan_cuefield_transition_from_cache(cache: &dyn BeatMapCache, args: &Value)`。
  错误通道：`Err("BEATMAP_CACHE_MISS:<key>")`、`Err("CUEFIELD_CACHE_KEYS_REQUIRED")`。
- 录制：`scripts/record-cuefield-bridge.js` 219 行，26 例（22 plan + 4 tail），
  fixture 645,712 字节；`BeatMapCache` 由行内 `cache` 现造，不依赖磁盘缓存。
  map 用 12 槽稀疏数组 beats 压体积（上游 `normalizeMineradioBeatMap` 接受）。
- 回放：`tests/cuefield_bridge_recorded.rs` 187 行，逐 `Value` 全等，mutation 反证
  （改 `chosen.score` 0.001 → FAIL，改回全绿）。
- 路由：`handlers.rs` 新增 `FileBeatMapCache` + `cuefield_transition` + 分发一臂 +
  body 白名单；参数 clamp 照抄 `server.js`：`exitBias || 'late'`、
  `maxEntryTime = Math.max(8, Math.min(32, Number(x) || 32))`、`recentRecipes.slice(-2)`、
  `forceRegenerate` / `enableLiveEndCrossfadeFallback` 严格 `=== true`。
  缺键 400、缓存缺失 400（只回 code，不回 key）、非 POST 由守卫先 405。

**这个仓库特有的坑**：

1. `args` 里 `undefined` 不可表示：桥接内部对「缺键」与「显式 null」的处理不同
   （`null &&` 得 null，`Number(null)=0`）。录制端 `roundTrip` 已把 undefined 落成
   丢键/ null，桥接再按 `get`/`is_some` 区分，不要在路由层补 null。
2. `analyzeCacheEntry` 会原地改写 `from.structureMap.protectedUntil`（`resolveListeningFloor`
   的副作用），下游 `chosen.protectedUntil` 与 artifact 都读它；移植时保留副作用。
3. `trustedExecutableWindowPlan` 在当前 `section-candidates` 下恒 false（48 例穷举），
   `preserved-current-plan` 与 `UNEXPECTED_FALLBACK_RECIPE` 在 JS 侧同样不可达，
   不要为它们造假 fixture。
4. 缓存文件坏 JSON：JS `JSON.parse` 抛错 → 路由 400；Rust trait 只回 `Option`，
   坏文件当 miss（偏差，已在 `FileBeatMapCache` 文档里注明）。
5. 旧测试把 `/api/cuefield/transition` 当 501 样例（`serves_index_and_stubs_api` 与
   登录门测试），接真后要同步改成 400；`parity-status.js` 的 §0 正则要求
   `**N 条**接了真实 handler` 与 `其余 N 条` 的字样，改状态页时按正则写。
