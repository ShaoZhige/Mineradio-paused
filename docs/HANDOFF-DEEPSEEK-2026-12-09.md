# 交接：WorkBuddy → DeepSeek Harness（2026-12-09 16:05）

> **这份是接手当天要读的第一份文档**。它只回答「现在在哪、什么绿了、接下来按什么顺序做、
> 哪些坑会让你白干一天」。
> 施工细节看 `docs/STATUS.md`（状态页）与 `docs/REWRITE-PLAN.md`（每一刀的取舍，204 KB，
> **按需检索不要通读**）；架构冻结说明看 `docs/ARCHITECTURE.md`（Electron 时代 · v3.3.0）。
> 前任在 `docs/HANDOFF-DSH.md`（2026-11-03）写的目录地图与 `.workbuddy` 结构仍然有效，不重复。

## 1. 一句话状态

分支 `tauri-rewrite`，HEAD = 已提交 `5002ce7`（第七十刀：§3.2 偏差修正）；上一刀 `a109006`（客户机 10 条 CDP 路由）已推送；汽水四刀已提交（`3e5d66c`/`eff5645`）；Spotify 第六十刀已提交（`45ad8bd`）；**Spotify 第七刀 / 第六十一刀（客户机 10 条 CDP 路由）`a109006`；第六十二刀（设置诊断）`c6cca68`；第六十三刀（自定义音源转发）`618689c`；第六十九刀（Cuefield 入口桥）`8dc11be`；第七十刀（§3.2 偏差修正）本刀**；酷狗五批全部已提交（K1 `b390760`、歌词 `46c7e37`、K3 `64aa15a`、`song/url` `fd2bb9b`）；Cuefield 六刀已提交（`7617952` `95e6e31` `03db44b` `d6c6244` `a25dada`，入口桥本刀），
**汽水 14 条路由（第五十八/五十九刀）已提交并推送**（`qishui_library.rs` + `qishui_extra.rs`）。
Tauri 重写的「按文件搬迁」全部完成，**服务端 parity 完成 125 / 125 条，0 条 501 桩**
（Cuefield 入口桥与 `custom-source/resolve` 均已接真编排）。
网易云系**清零**，**QQ 系清零**，**酷狗系清零**，**汽水系清零**（数据读 14 条全接；`track_v2` 原生签名需官方专有二进制、不可移植，SEO 兜底），
**Spotify 系清零**（Web API 14 条 + 客户机 10 条 + 设置诊断均已接）。
四 crate 全量测试 **以闸门实跑为准**（本轮闸门 1000 passed），一致性脚本 **82/82**（本机 `dj:check` 为既存漂移，与本轮无关），`test:ci` 194，`check:quick` 通过。

## 2. 目录与入口（三分钟上手）

```
<workspace>\                           ← 外层工作区（不是仓库，只有一个说明 md）
└── Mineradio-paused-main\             ← ★ 仓库根，所有命令都在这里跑（本机是 E:\Mineradio-paused-main\Mineradio-paused-main）
    ├── crates/
    │   ├── mineradio-core\            ← 纯逻辑，100,933 行（含测试），193 个 .rs，业务都在这里
    │   ├── mineradio-server\          ← axum 路由层，14,341 行（handlers.rs 是主体）
    │   ├── mineradio-http\  mineradio-log\  mineradio-desktop\ (Tauri 壳)
    ├── server\                        ← **Electron 时代的 JS 后端，仍然是最好的行为参照**
    │   ├── server.js                  ← 7,222 行，2,400 行 if (pn === '/api/…') 链
    │   ├── kugou-api.js qishui-api.js spotify-api.js qq-vip-api.js
    ├── cuefield\                      ← 切歌过渡规划库（6,683 行 / 20 模块，已搬数据/候选/窗口/配方/窗口规划五层）
    ├── desktop\custom-source\         ← 洛雪音源宿主（1,580 行，依赖 Electron BrowserWindow）
    ├── scripts\                       ← 录制器 record-*.js + 守卫 check-*.js
    ├── ztest\                         ← 临时脚本区（**被 .gitignore**，160 MB 历史垃圾，见 §6）
    ├── docs\                          ← STATUS / REWRITE-PLAN / API-CONTRACT.json / 本文件
    └── .workbuddy\memory\             ← 项目长期记忆（MEMORY.md + topics/*.md + 每日日志）
```

**先读这三处的顺序**：本文件 → `docs/STATUS.md` §0 与 §1（现状与闸门）→
`.workbuddy/memory/MEMORY.md`（会咬人的红线索引）。

## 3. 闸门（提交前必须全绿）

| 项 | 命令 | 期望 |
|---|---|---|
| Rust 测试 | `node scripts/gate.js`（nextest 全量） | 1000 passed / 0 failed / 2 skipped |
| 格式 | `cargo fmt --all --check` | 干净 |
| 静态检查 | `cargo clippy -p mineradio-core -p mineradio-server -p mineradio-http -p mineradio-log --all-targets -- -D warnings` | 干净 |
| 一致性脚本 | `node ztest/run-all-checks.js`（或逐个 `npm run *:check`） | 82/82（同上：`dj:check` 既存漂移），约 40 s |
| 前端 / Node | `npm run test:ci` | 194 passed，约 60 s |
| 守卫 | `npm run check:quick` | All checks passed |
| 桌面壳 | `cargo test -p mineradio-desktop` | 33 passed |
| 真实启动 | `npm run desktop:smoke` | 12/12（要现行 `npm run desktop:build`） |

🔴 **`cargo clippy --workspace` 会失败**（`mineradio-desktop` 的 `generate_context!`），
只能按 crate 跑 —— 这不是你的改动引起的。

## 4. 🔴🔴 本机环境的五个必踩坑（先看完再动手）

1. **`NODE_OPTIONS` 被注入了一个 safe-delete shim**。所有 npm / node 命令前加
   `NODE_OPTIONS=""`，否则 `npm ci` 会整单回滚、electron-builder 清理 dist 时静默卡死。
2. **`ELECTRON_RUN_AS_NODE=1` 也在环境里**。启动 Electron 前 `env -u ELECTRON_RUN_AS_NODE`，
   否则应用一启动就 exit 0、无窗口，`electron --version` 还会打印错版本（假故障）。
3. **cargo 一律走 `ztest/cargo.bat`**，不要用 vcvars（沙箱把 `reg.exe` 拉黑了）。
   本机 MSVC 在 `D:\VS2022BuildTools`（换机器的话改 `ztest/cargo.bat` 里的路径）。
4. **给 `.bat` / `cargo run --` 传含 `&` 的 URL 会被 cmd 截断**。含 `&` 一律直调 exe。
5. **`package.json` 与 `ci.yml` 是 CRLF**。改它们要用 PowerShell
   `[IO.File]::WriteAllText(..., UTF8Encoding($false))`，别用会转 LF 的工具；
   `node -e` 里写正则时反斜杠会被 bash 吃掉 —— 复杂脚本写成 `ztest/xxx.js` 再跑。

红线（**违反会毁数据或毁仓库**）：

- 🔴 **不擅自 `git commit` / `git push`**，也不擅自对外发消息。要做先说一句「这构成一个单元，
  是否提交？」然后停。
- 🔴 **禁止强杀进程**（`taskkill /F` 绕过 `before-quit`，WE 壁纸窗口会留在桌面）。
- 🔴 **临时脚本放 `ztest/`**，不放仓库根（`server-module-relocation` 会断言根目录无 `.js`）。
- 🔴🔴 **改动 4000+ 行的大文件禁止用「按行号切片再拼接」**。2026-12-09 一次
  `handlers.rs` 被两个 `index()` 切片从 4,612 行截成 773 行，靠
  `~/.workbuddy/file-history/<sessionId>/<hash>@vN` 才救回。改法：`assert count(old)==1` 再 `replace`。
- 🔴🔴 **不要让开发版 Electron 碰生产 `userdata` 凭据**（`safeStorage` 会静默重生成主密钥，
  同目录所有 `MR1` 凭据作废）。

## 5. 接下来做什么（按建议顺序，含评估）

已用差集核过（`api_routes.rs` 的去重 path 125 条 − `handlers.rs` 出现过的字符串）：

| 平台 | 未接 | JS 侧成本 | 判断 |
|---|---|---|---|
| **QQ** | 0 条 | ✅ 曲库四读 + 播放三读 + 登出全部接完（第五十二/五十三刀） | — |
| **酷狗** | 0 条 | ✅ 歌单两读 + 登出 + 歌词 + 社交四路由 + `song/url` 全部接完（第五十四~五十七刀，`song/url` 已提交 `fd2bb9b`） | — |
| **汽水** | 0 条 | ✅ 14 条全部接完（第五十八/五十九刀，未提交）：`qishui_library.rs` + `qishui_extra.rs`（2,437 行） | 数据读不需要 `a_bogus`；`track_v2` 原生签名不可移植，歌词/播放走 SEO 兜底 |
| **Spotify** | 1 条（`setup/diagnostics`） | ✅ Web API 14 条（第六十刀）+ **客户机 10 条 CDP 路由（第七刀 / 第六十一刀）**已接：`spotify_ws.rs`（`WsCdpTransport` over `tokio-tungstenite 0.24` + `WsCdpSession` + `SystemCdpHost`）+ `AppState.spotify_cdp` 单例 | ⚠️ 剩 `setup/diagnostics` 要读本机客户端与凭据的运行时快照；客户机六条窗口 / UIA 路由（`probe`/`launch`/`player`/`uia`/`media-key`/`minimize`）在 Rust 侧如实回 `CDP_UNAVAILABLE`，等 Tauri 窗口层 |
| `cuefield/transition` | 1 条 | 入口 34 行，但吃 `transition-window-planner.js`(1,352) + `recipe-planner.js`(1,287) + 十几个模块，**只搬了 feedback 半边** | ⚠️ 独立子系统，3~4 刀 |
| `custom-source/resolve` | 1 条 | `desktop/custom-source/` 1,580 行，靠 Electron `BrowserWindow` + `runtime-preload.js` 跑用户脚本 | 🔴 **先定架构**，不是搬函数（见下） |
| `listen/report` | 1 条 | ✅ **已接**（2026-12-09 晚，未提交）：`listen_report.rs` 编排 + `ReqwestListenReportIo` + `AppState.listen_journal`（`data/listen-sync-journal.json`）+ 录制回放测试 + 路由契约测试（已提交 `78cb8d7`） | — |

**建议的刀序**（汽水 / Spotify 客户机已清零）：Spotify `setup/diagnostics` 1 条 →
cuefield（3~4 刀）→ custom-source（先拍板架构）。

### 5.1 `custom-source` 的架构题（要你先拍板）

洛雪音源的执行模型：用户在 `runtime.html`（CSP 只允许 `unsafe-eval`）里跑他自己写的 `.js`，
通过 `runtime-preload.js` 暴露的桥拿 HTTP。它是**跑任意第三方代码**，不是算数据。

三条路，代价差别很大：
1. **内嵌 V8**（`rusty_v8` / `deno_core`）：几十 MB 的二进制与编译时间，但同一套 JS 语义；
2. **起子进程 Node / 找系统 Node**：依赖外部运行时，装机会变复杂，但实现最省；
3. **不做**：Tauri 版直接砍掉自定义音源，路由保持 501 并在 UI 里藏入口。
   **Tauri 版的 webview 可以用 WebView2 承载 `runtime.html`（与 Apple Music 宿主同一招）**，
   这是第四条路，可能比 1 便宜得多 —— 但需要先确认 IPC 桥能覆盖 `runtime-preload` 的接口面。

## 6. 工作区怎么用（前任整理过的约定）

- **`ztest/` 被 gitignore**，交接时从 160 MB 清到 **47 MB**（删的是
  `collation-spike/target` 那 113 MB cargo 编译产物，结论早已进 `REWRITE-PLAN`）。
  剩下**不要为了「干净」整目录删**：`ztest/cargo.bat`、`run-all-checks.js`、
  `smoke-desktop.js`、`probe-desktop-ipc.js` 是**闸门件**；`ztest/am-profile`（27 MB）是
  三个 AM 探针脚本共用的 WebView2 profile。
- **`userdata/` 与 `.cookie` 系列全是真凭据**，已在 gitignore 里，别提交、别打印。
- 新增一致性检查要同时改三处：`package.json` 的 `*:check`、`.github/workflows/ci.yml`、
  `scripts/record-*.js --check`。漏了 CI 不会红，只会悄悄不跑。
- 每刀收尾要动四处文档：`docs/STATUS.md`（状态页 + §0.x 小节 + 闸门表）、
  `docs/REWRITE-PLAN.md`（刀节）、`.workbuddy/memory/YYYY-MM-DD.md`（append）、
  `.workbuddy/memory/MEMORY.md`（只在与红线有关时改）。

## 7. 「网易云系清零」是怎么做到的（方法论，比结论重要）

- **「还剩几条 501」永远用差集算**，不要维护肉眼表：
  `api_routes.rs` 的去重 path 集合 减去 `handlers.rs` 里出现过的字符串。
  前任连喊两轮「网易云清零」都是错的，漏的是 `/api/song/comments`。
- **每条路由的证据是「回放」**：`scripts/record-*.js` 切片 `server.js` 的**原文函数**，
  只把 `request` / `handleSearch` 换成本地桩，把桩的调用序列与最终回包一起落成
  `tests/fixtures/*.jsonl`，Rust 侧逐条比对 URI / 加密方式 / 明文字段 / 回包。
  新增一条路由的标准工作量 ≈ 200~500 行录制器 + 200~400 行回放 + 实现。
- **`*Io` trait 注入**是统一的写法：`seeds()` / `config()` / `send()`，server 侧实现成
  reqwest 转调。它同时让「不出网的路由测试」变得可能。
- 🔴 **有四个 JS 语义陷阱反复咬人**（都写在 `MEMORY.md` 里了）：
  `Number(null)===0` 但内存里缺字段是 `NaN`；失败回包没有 `error` 键；
  `request.js` 的 `resolved` 不能事后用 `body.code` 反推；`String(x) !== 'false'` 只认
  `'false'` 与布尔 `false`。

## 8. 绝对不要做的事

1. 不要「顺手现代化」前端零构建（`classic <script>` 是刻意选择）。
2. 不要把汽水登录改回 cookie 注入（必须走签名扫码，有测试守着）。
3. 不要统一两版「汽水登录判定 JS」（api 层与扫码层方向相反，各自照抄）。
4. 不要为酷狗 `total: 0` 在业务层补逻辑（上游边缘实例间歇返回空）。
5. 不要用 `p_skey` 当 QQ 播放票据（是 `qqmusic_key`）。
6. 不要在没被要求时提交、推送、或改发版脚本（`0-setup`~`4-release` 的 bat 必须纯 ASCII，
   `4-release` 不许自动 push）。

## 9. 未完成事项一览（接手即可查证）

- 🔊 **音频/封面已流式**（第七十刀：`HttpClient::request_stream` + `Body::from_stream`）；
  `/api/podcast/dj-beatmap` 与汽水 `#auth=` 解密分支仍整段缓冲（后者是解密算法决定的），
  见 STATUS §3.2。
- 🖼 **壁纸引擎（WE）**：Electron 侧那一套（`desktop/wallpaper-engine-*.js`）在 Tauri 侧还没对等实现。
- 🎛 **`desktopWindow` 桥**：契约 130 项（116 个顶层方法）**已全部接上**（§0.38 全量桥接，
  `node .workbuddy/bridge-count.js` → 130/130），不再是占位。
- 🎵 Apple Music 的 `/request` **已接**（§0.40，2026-12-11 晚）：播放/账号/登录窗口走 companion 行协议，
  不再是 503；真机播放/登录窗口流程待冒烟。
- 🧪 `dj-beatmap` 只有 2 条端到端回放，真播客的节拍图还没跟 Electron 版对比过。

## 10. 2026-12-11 补记（用户四项拍板 + 剩余计划落盘）

- **P5 更新策略已锁定，与 Electron 一致**：只提示更新（`docs/update/latest.yml` notify + `/api/update/latest`），
  **暂时不提供热更新、不自动下载、不自动安装**；不引入 `tauri-plugin-updater`、不生成 Ed25519 密钥。
  依据：`HANDOFF.md:66`、`desktop/main.js` 无 `electron-updater`、`/api/update/download*` 恒 410
  `UPDATE_EXTERNAL_ONLY`。将来若要恢复，评估清单见 `docs/REMAINING-PLAN.md` §3.5。
- **用户 2026-12-11 拍板四项**：① 整桌模式 + 图标层 **v1 必带**（不再是"标灰不带"的可选止损）；
  ② 自定义音源宿主先看取舍（A 隐藏 WebView2 页 / B 子进程 Node / C 砍掉），建议 A、待最终确认；
  ③ 安装器语言 **全部 7 种**（`zh_cn`/`zh_tw`/`zh_hk`/`en_us`/`es_es`/`ja_jp`/`ru_ru`）；
  ④ 桌面模式观感与 v3.3.0 **一模一样**（观感指 OS 层窗口合成/层级/缩略图刷新/动画帧序，不是前端 CSS）。
- **剩余计划正文 = `docs/REMAINING-PLAN.md`**（P3–P6 逐阶段：现状证据 / 先例链接 / 刀序 / 验收 / 止损）。
  它把「重写前先在网络上检索前辈项目/官方文档」写成工作规则，§5 收了 25+ 条参考（壁纸 .pkg 解析、
  WGC、DWM thumbnail、NSIS hooks、桌面图标读写、Halo HID、hidapi、lofty、sync XHR 等）。
- **现状校正**（2026-12-11 实测）：HEAD `3d66eb3`（本刀提交前；`tauri-rewrite`）；`npm run parity:status` → 125/125、
  STATUS.md 一致；workspace nextest 1000 passed（979 + 桌面壳 21 条新增），前端 194、契约 125 路由/130
  桥项/10 事件、82 个 `*:check`；`desktopWindow` 契约 130 项、已接 33 项。
- 本文档 §9 的两条「未完成」已被现实推进但仍成立：壁纸引擎 Tauri 侧仍无对等实现；`desktopWindow` 桥仍剩
  97 项。`docs/REWRITE-PLAN.md` §7/§9/§11 已同步本轮拍板；`docs/STATUS.md` §0.36 记录本轮改动。
- **已提交**（发版红线：仍不 tag）；文档回退/草稿细节见 `.workbuddy/memory/2026-12-11.md`。

## 11. 2026-12-11 晚补记：P3 全量桥接完成

- `desktopWindow` 130 项契约全部接上（`node .workbuddy/bridge-count.js` → 130/130），改动见 `docs/STATUS.md` §0.38。
- 新增 `src-tauri/src/p3/{system,files,halo,wpe,misc,custom_source}.rs` 与 8 个 `commands_p3_*.js`；
  `build.rs` 的 `app_manifest` 决定 app 命令的 allow-* 是否生成（命令不在清单里 build 阶段 panic），
  `.workbuddy/p3-wire.js` 负责同步 handler/清单/capability 四处。
- 验证：workspace nextest 1095（core/server 979 + 桌面 210 中新增 156 p3 用例）、clippy 全绿、bridge 130/130。
- 必须真机冒烟：托盘/热键/单实例、无边框全屏、桌面歌词窗 hover/穿透、桌面模式图标层、WPE 预览协议、
  文件拖入路径、自定义音源真实 JS、相机授权（WebView2 自弹权限条）。
- 已知集成缺口：`mineradio-wallpaper://` 自定义协议未注册（WPE 预览图/视频可能加载失败），P4 补。

## 12. 2026-12-11 深夜补记：登录隔离 + 苹果音乐后端

- **登录串号/闪退**（§0.39）：每个 provider 专用 WebView2 `data_directory`；登录窗口先隐藏、首轮轮询命中即销毁；
  `clear*MusicLogin` 删除整个 provider 目录。**登出卡顿**：9222 探测失败 2.5s 冷却，避免 6 条连接被 3.5s 探测占满。
  提交 `8ddc5d1`，已推送；实测 `/api/spotify/client/state` 24–49ms、`/api/logout` 0.19s。
- **苹果音乐**（§0.40）：`apple_music_host::Companion::request_op` 完整实现 companion 协议（校验/预算/重试/
  可见性/播放串行链/keepVisible 钉窗/登录三步）；`/api/apple-music/request` 由 503 改为真转发；
  `commands_p3_misc.js` 的 `appleMusicRequest` 改同源 fetch。已知偏差：`pause` 不抢串行链。
- **仍需真机验证**：苹果音乐登录窗口 → 播放 → 账号状态；以及用户报的四项登录问题（网易云/QQ/酷狗/苹果）。
- **真机冒烟（当晚）**：`/api/apple-music/request` 的 `accountStatus` 返回 `auth-required` 并拉起 C# companion；
  `showWindow` 打开登录页。待 Apple ID 登录后验 `search`/`playSong`/`prepareNext`。

## 13. 2026-12-12 凌晨补记：P4 原生层第一批

- 用户拍板「把 P4 全做完」。新增 `crates/mineradio-native`（DWM 圆角/边框 + live thumbnail、Halo PixelBar HID
  枚举/打开/写入、整桌模式原语：SHELLDLL_DefView + 图标显隐 + WorkerW 挂载 + 跨进程图标位置读写 + 虚拟屏铺满/还原）。
- `p3/halo.rs`、`p3/window.rs`、`main.rs`、`p3/wpe.rs`（`wallpaper_mode_set` 真挂桌面）、`p3/misc.rs`
  （图标显隐真调用）全部接到 Win32；`mineradio-native` 单测 10/10。
- 已知缺口：整桌模式未真机冒烟（会动真实桌面，需用户手动点一次）；WPE 原生嵌入仍受 `capture_host_ready()`
  限制（Electron 的 desktopCapturer/DWM 缩略图合成层没搬）；Spotify SMTC 探针（实验代码、未进 main.js）未搬。
- 下一刀：WPE 合成层（WGC `windows-capture`）或整桌模式真机回放对比（逐帧）。

## 14. 2026-12-12 凌晨补记：整桌模式 runtime

- 新增 `crates/mineradio-native/src/desktop_mode.rs`（IconHost/IconLayerGuard/主窗置底）+ `src-tauri/src/p3/desktop.rs`
  （Overlay/Coexist 状态机、指针/guard 轮询）+ `commands_p3_desktop.js`（覆写 6 个方法）。
- 关键纠正：整桌模式**不隐藏** Explorer 图标，用 ListView 背景色键透明 + 主窗 `HWND_BOTTOM`；`wpe.rs` 的
  `wallpaper_mode_set` 已委托给 `desktop_mode_set`。
- 验证：desktop+native nextest 249/249、全量闸门 10/10（1197 tests）、bridge 130/130。
- 未做：shield 窗口、`workArea` 真实值、WPE 合成层、真机逐帧对比。

## 15. 2026-12-12 凌晨补记：wallpaper 协议

- `mineradio-wallpaper://` 已由 Rust 实现（`p3/wpe.rs::wallpaper_protocol_response` + main.rs 注册），
  渲染端在 Tauri 壳里改用 `http://mineradio-wallpaper.<kind>/`；壁纸库预览图真机可加载。
- 验证：desktop nextest 230/230；DOM 里预览 img 全部 naturalWidth>0。
- 下一步仍是 WPE 合成层（engine 窗口 → 页面内表面）与整桌模式逐帧对比。

## 16. 2026-12-12 凌晨补记：WPE 合成层

- `crates/mineradio-native/src/wpe_surface.rs`：DWM 缩略图合成层（顶层 popup、色键透明、60ms 跟随、
  不 SetParent、z-order 源→surface→宿主）；`p3/wpe.rs` 的 `capture_host_ready()` 改为真探测。
- 真机验证：`startWallpaperEngineScene` 返回 `captureMode:"dwm-thumbnail"`、DWM `S_OK`；截图
  `D:\Temp/wpe-final.png` 证明场景在页面壁纸区可见；stop/退出无残留。
- 未做：输入转发、图标共存层级、圆角、多 DPI/Win11、真实 UI 点击回放。

## 17. 2026-12-12 凌晨补记：整桌模式真机收口（overlay 透明 + coexist 图标层）

- 根因：`crates/mineradio-native/src/desktop_mode.rs` 把 `SendMessageTimeoutW` 的返回值（成功/超时）
  当成消息结果；`LVM_GETBKCOLOR` 恒被读成 1，色键（0）永远校验失败，且 `WS_EX_LAYERED` 泄漏到
  Explorer 的 `SysListView32`。改成读 `lpdwresult`（`Some(&mut result)`），失败时按快照回滚背景色。
- coexist 模式真机可用：`parentWindowId=65878`（`SHELLDLL_DefView`）、`iconLayerMode="explorer-layered-colorkey"`，
  Win32 窗口树里 `SysListView32` 在 `Tauri Window` 之上，截图 `D:/Temp/p4-coexist2.png` 图标完整浮在应用上。
- overlay 模式（Electron 生产默认）由渲染端真实路径验证：`fx.wallpaperMode=true` → `applyWallpaperModeState`
  → 窗口全屏、`body.desktop-wallpaper-mode.desktop-backdrop-desktop` 生效、`body` 背景透明，桌面壁纸与
  图标透出（`D:/Temp/p4-ui-overlay.png`）；退出后窗口恢复 1280×800、类名清空、图标可见（`p4-ui-exit.png`）。
- 注意：主窗本来就是 `transparent(true)`；直接 CDP 调 `setWallpaperMode` 若不先置 `fx.wallpaperMode`，
  页面会自己画底色，看上去是纯黑覆盖——不是缺陷。
- 验证：`cargo check` 两 crate 干净；全量闸门 10/10（**1216 tests**）。
- 未做：桌面图标点击穿透/指针转发真机回放、双屏与 DPI、与 Electron 逐帧对比。

## 18. 2026-12-12 凌晨补记：P4-7 Spotify 探测宿主

- `crates/mineradio-native/src/spotify_probe.rs`：SMTC 全量会话读取（PowerShell+WinRT，8s 超时）、
  媒体键 `keybd_event`、`Spotify.exe` 检测；7 条单测（解析/键位/真机往返）。
- 未搬 debug-port / 窗口抑制：服务端 CDP 覆盖前者、后者无消费方（Electron 也未接线）。
- 环境事故：E: 盘被 `E:\mr-target` 打满（20G）；已删并改 `ztest/cargo.bat` → `D:\mr-target`。

## 19. 2026-12-12 晚间补记：汽水扫码登录时序修复

- 现象：汽水扫码手机已确认，MR 直到二维码过期都不进登录态。
- 根因：`QrLogin` 的 `state.config` 是构造期的内存副本；宿主的 `patch_config` 在
  `check_qr_connect` 的 `await` 期间已把会话 cookie 写进 `.qishui-qr-login.json`，
  但内存没重读 → `has_login_cookie` 恒 false → `confirmed` 恒 false。
  （`server/qishui-qr-login.js` 里 `config` 是共享对象，原版无此问题。）
- 修复：`sync_config_from_store()` 在 check 的 `await` 之后重读；无文件时不动内存
  （保 `initialConfig` 与 `clear()` 语义）；重读静默，不重复发坏配置警告。
- 测试：新增 `check_sees_cookie_patched_by_host_mid_check`；`qishui_qr_login` 2/2。
- 闸门 10/10、1224 tests；另修 `tests/spotify-bundled-login.test.js` 对真实
  `.spotify-credentials.json` 的非隔离假设（临时挪开/还原）。

## 20. 2026-12-12 晚间补记：全部退出的 WebView2 清理

- 单平台退出 = 服务端 logout（清文件）+ 桥 `clear<Provider>MusicLogin`（清 WebView2 cookie）；
- 「全部退出」原来只发四个服务端 logout，桥命令没发 → WebView2 旧会话残留 → 下次自动登录。
- 已在 `public/js/modules/08-account/04-user-modal-logout.js` 补 `clearDesktopProviderLogin()` 并并入
  全部退出；这是对冻结前端的**有意修补**（Electron 行为不变，因为它没有这些桥命令）。

## 21. 2026-12-12 晚补记：P5-1 打包链

- `tauri.conf.json` 打开 `bundle`（NSIS `currentUser`、6 个 NSIS 语言 = 7 个 locale、lzma、图标）并加
  `resources`：`public/`、`server/qishui-auth-v6/`、`apple-music/windows/`（companion）、`icons/`。
- 产物 `Mineredio_3.3.0_x64-setup.exe`（15.69 MiB）→ `/S` 装到 `%LOCALAPPDATA%\Mineradio`（57 MB）→
  `desktop:probe` 17/17（连跑两次）。
- **自包含已证明**：安装目录整份复制到 `D:\Temp`、把仓库 `public/` 临时改名藏起后仍能正常启动 ——
  资源确实来自安装包。
- 探针补了两个环境假设：先 `setCloseBehavior("exit")` 再关窗（持久 tray 偏好会让 close 只隐藏窗口）；
  等 splash 退场后再读 body/clipPath。
- 未做：产物命名对齐 Electron（`Mineradio-<ver>-Setup.exe`）——P5-2 换模板时一起收。

## 22. 2026-12-12 晚补记：P5-2 NSIS 自定义安装器

- `src-tauri/windows/installer.nsi`（2194 行）：以 tauri-bundler 官方 `installer.nsi` 为基线整替模板
  （`tauri.conf.json` 的 `bundle.windows.nsis.template`），保留 WebView2 bootstrapper、currentUser、
  resources 安装、注册表/卸载注册逻辑；自绘欢迎页（7 语言下拉）与目录页（固定盘优先、快捷方式勾选）。
- 7 语言：`zh_cn`/`zh_tw`/`zh_hk`/`en_us`/`es_es`/`ja_jp`/`ru_ru` ↔ LCID 2052/1028/3076/1033/3082/1041/1049；
  `zh_hk` 复用 TradChinese 文案（NSIS 无港中资源），语言码仍落 `zh_hk`。语言标记写
  `%APPDATA%\Mineradio\.installer-language` 与 `$INSTDIR\userdata\.installer-language`；裸 `/S` 不写。
- 目录页：默认第一个非系统固定盘，无 D 盘回退系统盘；`/D=` 非法路径（C 盘且存在其它固定盘 / 末级非 Mineradio /
  非空非专属目录）交互中止、静默 exit 2；已有安装可沿用。旧 Electron 卸载器按 4 组注册表位置隔离/摘键。
- **踩坑（值得记）**：NSIS `$0-$5` 是所有函数共享的全局寄存器，`Call` 会覆盖；照抄 Electron 逻辑时
  「`ReadRegStr $0` → `Call` → `Push "$0"`」导致静默更新不沿用旧目录。跨 Call 的值必须放 `Var`。
- 产物命名：`scripts/rename-nsis-artifact.js`（Tauri v2 无 artifactName）→ `Mineradio-3.3.0-Setup.exe`
  （16445597 bytes / 15.68 MiB）。
- 验收：安装 harness 60/60（A 默认目录 5、B 7 语言×6、C 更新 3、D 非法目录 2、E 旧卸载器 6）；
  冒烟 CDP `getLoginEasterEggStatus` 返回 `{"ok":true,...}`；全量闸门 10/10（1224 tests）。
- 遗留：zh_hk 文案复用、母语校对、未上干净 Windows 虚拟机；P5-3 的 CI job 需把
  `npx tauri build --bundles nsis` + `node scripts/rename-nsis-artifact.js` 串进 workflow（P5-3 处理）。

## 23. 2026-12-12 深夜补记：P5-3 Windows CI + NOTICE

- 新增 `.github/workflows/tauri.yml`：windows-latest 上 `npm ci --ignore-scripts` → release 构建 → 冒烟
  → `gen-notice-rust.mjs --check` → `npx tauri build --bundles nsis` → `rename-nsis-artifact.js` → 上传 artifact。
- 冒烟 `scripts/ci/tauri-smoke.mjs` 从 WebView2 `/json/list` 反查本地服务端口，断言 `/api/app/version` 等于 `package.json`；
  因此抓出安装版缺 `package.json` 回退成 `2.2.0` 的真 bug：resources 加 `../package.json`，并让 build.rs 把
  `tauri.conf.json` 的 version 注入 `MINERADIO_VERSION`（cwd 无关）。
- `scripts/gen-notice-rust.mjs` 由 `cargo metadata --locked` 生成 `NOTICE-RUST.txt`（526 crates，0 UNKNOWN），
  `NOTICE.md` 增 Rust 小节、`docs/THIRD_PARTY_PORTS.md` 增 Tauri native layer 小节。
- P5-4 离线 e2e 也做了：`MINERADIO_UPDATE_MANIFEST` 指向 9.9.9 → `updateAvailable=true` → 提示出现 → 点按钮打开 GitHub
  Releases（stub `openUpdatePage`）。live `latest.yml` 拉取受 GitHub 网络限制，未做。
- 限制：Actions 未真跑（无 GitHub 网络）；干净 VM 未验证；`zh_hk` MUI 文案复用 TradChinese。

## 24. 2026-12-12 晚：分支更名 Electron / Tauri

- 用户指令：`main` → `Electron`，`tauri-rewrite` → `Tauri`，`Tauri` 设为 GitHub 默认分支。
- 执行：GitHub API 两次 rename（`origin` 上 `Electron@7c493f0`、`Tauri@076171d`），`PATCH repo` 设 `default_branch=Tauri`；
  本地 `git branch -m`、`git update-ref` 远程跟踪、`origin/HEAD` 指 `origin/Tauri`。
- CI：所有 `branches: [main]` 按用途改为 `[Tauri]`（常规）或 `[Electron]`（electron-integration/windows-build）。
- 注意：仓库主页、克隆命令、PR base 默认都已是 `Tauri`；`Electron` 分支只保留归档 `v3.3.0` 结档，不再合入。

## 25. 2026-12-12 夜：P6 双壳 QA

- 现在两个壳都能跑同一组 QA：`npm run qa:lyrics` / `qa:lyrics:tauri`、`npm run qa:desktop` / `qa:desktop:tauri`。
  Tauri 侧用 `MINERADIO_QA_SHELL=tauri` 由 `qa/shell.js` 启动 `D:/mr-target/debug/mineradio-desktop.exe`，
  以 `MINERADIO_WEBVIEW2_DEBUG_PORT` 暴露 CDP；隔离用 `MINERADIO_STARTUP_QA_USER_DATA`/`_HIDDEN`/`_EXIT_MS`。
- 已知 QA 环境坑（不是产品 bug）：Tauri 服务端口不固定（别用 `:3\d{3}` 谓词）；隐藏窗里 CSS transition 的
  `getComputedStyle` 会冻结，seam 断言要读内联 `style.translate` 并轮询收尸。
- 整桌 QA 会接管桌面 10–20 秒，跑完务必确认 `phase:"disabled"` 且 `iconCount` 恢复。

## 26. 2026-12-12 深夜：整桌模式顶部「Mineradio」灰条

- 根因是 DWM 在 `DwmExtendFrameIntoClientArea(-1)` 的扩展边框里画非客户区标题栏；页面顶部透明即露出。DWM 缓存 frame，resize 后异步重画 → 时有时无。
- `dwm::strip_caption` 现在：扩展边框收回（全 0 边距）+ **每次** `SWP_FRAMECHANGED` + `RedrawWindow(RDW_FRAME|RDW_INVALIDATE|RDW_UPDATENOW)`；`p3/desktop.rs` 进入覆盖层后 350ms 再刷一次。
- 仅改样式位 / NCRENDERING_POLICY / 清标题都不够（都实测过）。改动在 `mineradio-native`（新增 `Win32_UI_Controls` feature）。
