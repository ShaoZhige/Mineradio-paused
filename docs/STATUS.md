# Mineradio 当前状态（2026-12-05 21:35 实测核验）

> 这份是**状态页**，只回答「现在在哪、什么绿了、下一步做什么」。
> 施工细节与每一刀的取舍在 `docs/REWRITE-PLAN.md` §7.2（204 KB，按需检索，不要通读）。
> 架构冻结说明在 `docs/ARCHITECTURE.md`（Electron 时代 · v3.3.0 终版）。

## 0. 一句话

P0（工具链 + 契约冻结）与 P1（壳能渲染）已完成；P2 的「按文件搬迁」已全部搬完
（19 个单元 + `server.js` 十刀）。**服务端 parity 尚未达成**：125 条 `/api` 里只有 20 条接了真实 handler，
其余 101 条仍是 501 桩。工作区有**一刀未提交**（第五十刀：扫码登录四条路由）。

- 分支：`tauri-rewrite` · HEAD `d831b73`（已推送）
- 已提交：`/api/song/url`（代码 `133716d` + 文档 `a14758f`）
- 已提交：`/api/login/status`（`2489030`）+ `hasCookie` 修复（`d831b73`）
- 未提交：`/api/login/cookie`、`qr/{key,create,check}`（`netease_login_qr.rs` + 35 条回放 + 10 条单测）
- 上一轮事故（磁盘写满 + 文件 delete-pending）**已恢复**

## 1. 本次核验的闸门（2026-12-05 21:35 实跑）

| 闸门 | 命令 | 结果 |
|---|---|---|
| Rust 测试 | `cargo test -p mineradio-core -p mineradio-server -p mineradio-http -p mineradio-log` | ✅ **63 个测试二进制全绿 / 652 passed**，exit 0 |
| 格式 | `cargo fmt --all --check` | ✅ 干净 |
| 静态检查 | `cargo clippy -p …（同四 crate）--all-targets -- -D warnings` | ✅ 干净 |
| 一致性脚本 | 48 个 `*:check` 逐个跑 | ✅ **48/48 一致**（0 失败） |
| 前端 / Node | `npm run test:ci` | ✅ **194 passed / 0 failed**（60s） |
| 守卫 | `npm run check:quick` | ✅ All checks passed（Electron 冒烟按设计跳过） |

`contract:check` 与 `hash:check` 仍与 v3.3.0 一致：**125 路由 / 130 桥项 / 10 事件**、
`public/` **169 文件 / 18.94 MB** 逐字节未动。

⚠️ `cargo clippy --workspace` 会因 `mineradio-desktop` 的 `tauri::generate_context!`
（缺构建期资源）失败，与代码无关；闸门固定用上面四个 `-p`。

⚠️ 核验 Rust 闸门时**不要把 cargo 接 `| tail`** —— 管道会吞掉真实退出码（曾误报 failed）。
一律 `> /tmp/x.log 2>&1; echo EXIT=$?`。

## 2. 已完成

### P0 / P1

| 项 | 状态 |
|---|---|
| 工具链（Rust 1.100 / MSVC 2022 / tauri-cli 2.12.6 / rust-anything 4.0.0） | ✅ 细节见 `memory/topics/tauri-rewrite-toolchain.md` |
| 契约冻结 `docs/API-CONTRACT.json` + `docs/PUBLIC-HASHES.txt` | ✅ 两个脚本带 `--check`，已进 CI |
| axum 静态托管 + `/api` 501 桩 + Host / `Sec-Fetch-Site` / `/internal` token 三道守卫 | ✅ `crates/mineradio-server` |
| Tauri 窗口指向本地服务、shim 116 方法返回 `NOT_IMPLEMENTED` | ✅ `src-tauri/`、`scripts/gen-shim.js` |
| WebView2 CDP 渲染验收（three.js / 玻璃 / 字体 / canvas，JS 异常 0） | ✅ 见 §7 P1 进度 |

### P2：`server/` 19 个单元全部搬完

| 单元 | 落地 | 备注 |
|---|---|---|
| `static-assets` | `static_assets.rs` | 23 条回放 + 端到端 11/11 一致 |
| `spotify-cdp-bridge` / `spotify-cdp` / `spotify-cdp-session` | 三模块 | 注入源码逐字节 |
| `qishui-audio-decryptor` | `qishui_decrypt.rs` | 纯算法 |
| `apple-music-lyrics` / `apple-music-api` | 两模块 | — |
| `qq-vip-api` | `qq_vip.rs` | — |
| `qishui-client-bridge` | `qishui_client_bridge.rs` + `qishui_client_state.rs` | 宿主 IO 由 trait 提供 |
| `spotify-partner` / `qishui-auth-v6` | 两模块 | `qishui-auth-v6/` 是渲染层 UI，工具判定 keep-in-js |
| `dj-analyzer` / `dj-worker` / `dj-analyzer-host` | 三模块 | `utilityProcess` 外壳不搬 |
| `qishui-qr-login` | `qishui_qr_login.rs` | — |
| `kugou-api` | 三刀：`kugou_credentials` / `kugou_membership` / `kugou_mapping` | `handle*` 编排留宿主 |
| `qishui-api` | 三刀：`qishui_profile` / `qishui_stream` / `qishui_media` | 同上 |
| `spotify-api` | 两刀：`spotify_mapping` / `spotify_auth` | 同上 |

### P2：`server.js` 十刀（全部完成）

| # | 模块 | 状态 |
|---|---|---|
| 1 | `server_common.rs` | ✅ |
| 2 | `netease_crypto.rs` | ✅ |
| 2b | `netease_request.rs` | ✅ |
| 3 | `netease_mapping.rs` | ✅ |
| 4 | `qq_common.rs` | ✅ |
| 5 | `podcast_mapping.rs` + `weather_radio.rs` | ✅ |
| 6 | `update_check.rs` + `beatmap_cache.rs` + `listen_report.rs` | ✅（未提交） |
| 7 | `credential_store.rs` | ✅（未提交） |
| 8a | `api_routes.rs` + `mineradio-server/src/api.rs` | ✅（未提交） |
| 8b | `audio_proxy.rs` + `mineradio-server/src/handlers.rs` | ✅（未提交） |

### 代码规模（实测）

| crate | 行数 |
|---|---:|
| `mineradio-core` | 43,344（39 个模块） |
| `mineradio-http` | 1,397 |
| `mineradio-log` | 1,930 |
| `mineradio-server` | 1,829 |
| **合计** | **48,500 行 / 97 个 `.rs`** |

测试资源：`mineradio-core` 下 **38 个集成测试文件 / 37 份 fixture**；`package.json` 里
**35 个 `*:check`** 全部接进 CI。

## 3. 未完成

### 3.1 服务端 handler 接线（下一步主线）

`/api` 共 125 条（另加 `/` 与 `/favicon.ico`）。已接真实 handler 的 **24 条**：

- `/api/app/version` —— 包信息 + 更新配置折叠（`app_info.rs`，18 条回放）
- `/api/audio`（含 Range）、`/api/cover`
- `/api/update/{download,patch}{,/status}` —— 恒定 410 `UPDATE_EXTERNAL_ONLY`
- `/api/listen/total` —— 非网易云 `{supported:false}`，网易云仍需登录态 → 501
- `/api/beatmap/cache` —— GET/POST + 405 方法守卫（第三十八刀）
- `/api/beatmap/cache/status` —— 缓存启用状态与盘符（第三十九刀）
- `/api/cuefield/feedback` —— 切歌过渡的本地反馈，GET 读统计 / POST 追加 / 其余 405
  （第四十刀，已推送；`cuefield_feedback.rs` 1,616 行 + 274 条回放）
- `/api/update/latest` —— 更新检查的三条线路降级链（API → latest.yml → 本地兜底），
  含镜像候选与 manifest 线路（第四十一刀，已推送；`update_fetch.rs` + 32 条编排级回放）
- `/api/search` —— 网易云单曲搜索 + 缺封面回填（第四十二刀，已推送；
  `netease_search.rs` + 30 条编排级回放；cookie 可选，未登录也能搜）
- `/api/lyric` —— 网易云歌词：两趟并发 + 合并 + 10 分钟/200 条缓存（第四十三刀，已提交；
  `netease_lyric.rs` + 13 条回放 + 10 条缓存单测）
- `/api/album/detail` —— 网易云专辑详情：三层 info 回退 + 歌曲映射（第四十四刀，已推送；
  `netease_album.rs` + 26 条回放）
- `/api/podcast/hot` —— 网易云热门电台：四层 raw 回退 + 频段映射（第四十五刀，已推送；
  `podcast_hot.rs` + 25 条回放）
- `/api/artist/detail` —— 网易云歌手详情：三条上游 + 空歌曲时 top_song 兜底 +
  三层 artist 回退（第四十六刀，已推送；`netease_artist.rs` + 21 条回放）
- `/api/playlist/tracks` —— 网易云歌单曲目：分页（索引缓存 + 三级回退）与全量同步
  （循环翻页 + 去重）两条路径（第四十七刀，已推送；
  `netease_playlist_tracks.rs` + 16 条回放 + 5 条缓存单测）
- `/api/song/url` —— 网易云取播放地址：音质降级 → 探针验字节 → 同曲匹配兜底
  （第四十八刀，已提交；`netease_playback.rs` + `netease_song_url.rs` +
  11 条回放 + 14 条单测）
- `/api/login/status` —— 网易云登录态：`login_status` 优先 → 降级 `user_account` →
  VIP 补全（v2 → v1）+ 30 秒按 cookie 结果缓存；凭据失效（301/401 或「消息像未登录」且 code ≥ 300）
  落一次清 cookie 的副作用（第四十九刀，已提交；`netease_login.rs` + 46 条回放 + 12 条单测，
  8 处变异全红）
- `/api/login/cookie` —— 手填 cookie 登录：`MUSIC_U` 校验（缺了 400）→ 落盘 → 探测 →
  探测不成功但有 cookie 时给 `pendingProfile`（第五十刀，**未提交**）
- `/api/login/qr/{key,create,check}` —— 扫码登录：拿 `unikey` → 本地出二维码（SVG data URL）→
  轮询；803 时把上游 `Set-Cookie` 落盘、重试拿凭据、`normalizeLoginInfo` 三级兜底
  （第五十刀，**未提交**；`netease_login_qr.rs` + 35 条回放 + 10 条单测，9 处变异全红）

**剩余 101 条仍是 501 桩**。它们不是「再搬几千行纯函数」能解决的：每条都要接
`HttpClient` + 账号凭据 + 真实响应验证（网易云 / QQ / 酷狗 / 汽水 / Spotify / Apple Music
的搜索、歌单、点赞、评论等）。

⚠️ **「不出网」的路由已用尽**。第四十六刀之后（现为 101 条），
**每一条**都要读账号凭据（QQ / 酷狗 / 汽水 / Spotify token；网易云的搜索 / 歌词 / 专辑已接）
或依赖 Tauri 侧还没有的运行时（Spotify CDP 会话状态机、自定义音源 resolver）。

出网编排的路子已经趟熟（两刀验证过）：`*Io` trait 注入 + 按脚本应答的假客户端 +
编排级回放（断言请求序列与最终应答）。`UpdateIo` 与 `SearchIo` 是同一套形状，
后续平台搜索可以照抄。

### 3.2 已知偏差（照抄 JS 行为，不要当 bug 修）

1. **音频 / 封面整段缓冲**：一首 40 MB FLAC 会整份进内存，首字节延迟 = 整首下载完。
   流式化要给 `HttpClient` 加 `bytes_stream` 并重表达 Node 的空闲超时，独立一刀（P4 音频专项）。
2. **汽水加密音频（URL 带 `#auth=`）没走本地解密**，按普通音频转发 → 该源可能放不出。
   `qishui_decrypt` 已搬完，缺的是把它接到 `/api/audio`。
3. **`bytes=-500` 被当成 `start=0,end=500`**：JS 的既有 bug，修了会让两版回不同字节区间。
4. **`localeCompare` 的 locale 固定成 zh-CN**（第四十刀引入）：JS 用**宿主默认 locale**，
   同一份数据在 zh-CN 与 en-US 机器上桶序不同。Rust 侧固定 zh-CN（录制机是 zh-CN、
   产品面向中文用户、且 Rust 侧没有可靠的「当前 locale」来源）。后果：在一台 en-US 机器上，
   Rust 的桶序会与那台机器上的 JS 不同 —— 这是显式选择，见 `js.rs` 里 `locale_compare` 的文档。
5. **`pair` / `transition` 收到显式 `null` 时错误文本不同**：JS 抛 V8 的
   `TypeError: Cannot read properties of null (reading '…')`（文本随 V8 版本变），
   Rust 回稳定的 `CUEFIELD_NULL_ARGUMENT`。行为（拒绝 null）一致，只有消息不同。
6. **`/api/update/latest` 的 `reason` 可能嵌 JSON 解析器错误文本**：JS 是 V8 的
   `Expected property name or '}' in JSON at position 1`，Rust 是 serde 的
   `key must be a string at line 1 column 2`。引擎不同无法逐字一致；这段文本只作诊断用
   （前端不解析），行为（走 latest.yml 降级）完全一致。

### 3.3 后续阶段

| 阶段 | 内容 | 状态 |
|---|---|---|
| P3 | 116 个 `desktopWindow` 方法 + 同步 XHR + 文件拖入 | 未开始 |
| P4 | 原生层（圆角 / DWM / HID / 壁纸宿主 / 桌面模式） | 未开始 |
| P5 | NSIS 自定义模板、`tauri-plugin-updater` 新密钥、CI 矩阵 | 未开始 |
| P6 | 双壳并行 QA、`main` 切 Tauri、Electron 归档 tag | 未开始 |

DoD 清单见 `docs/REWRITE-PLAN.md` §11。

## 4. 已提交的刀（截至 2026-12-04 17:25）

| 提交 | 内容 |
|---|---|
| `c2781ae` | 更新检查 / beatmap 缓存 / 听歌上报（2,978 行 + 349 条回放 + 13 单测） |
| `5e6724f` | 凭据信封与主密钥封装（826 行 + 88 条回放 + 5 单测） |
| `dad696b` | `/api` 路由分发与音频封面代理（3,788 行 + 172 条回放 + 19 单测） |
| `82a675c` | 状态页 + 计划数字校正 |
| `f21356c` | 接线第一刀 `/api/app/version`（18 条回放 + 6 单测 + 1 服务端测试） |
| `a6a7f69` | 记录 app/version 接线刀与闸门数字 |

36 / 37 两刀合在一个提交里：它们的接缝都在 `mineradio-server/src/lib.rs`
（`api_dispatch` 的判定与 handler 认领是同一段 match），硬拆出来的中间态不是真实形态。

### 未提交的两刀（工作区）

| 刀 | 路由 | 内容 |
|---|---|---|
| 第三十八刀 | `/api/beatmap/cache` | `beatmap_cache.rs` +211 · `handlers.rs` +243 · `lib.rs` +158 · 新测试 92 行 · 录制器 229 行 · 5 份 fixture（32+19+14+10 条）· `package.json` +1 · `ci.yml` +6 |
| 第三十九刀 | `/api/beatmap/cache/status` | `beatmap_cache.rs` 新增 `beat_cache_status_body` + `truthy` · `handlers.rs` 新增 `beatmap_cache_status` · `lib.rs` 新增 1 条服务端测试 · 录制器 `scripts/record-beatmap-status.js` · fixture 20 条 · `package.json` +1 · `ci.yml` +6 |

第三十九刀的手法值得记一笔：这条路由的映射是 `if (pn === …) { … }` 里的**内联表达式**，
没有具名函数可切，录制器改用「按 `if (pn === …)` 定位 + 同一套花括号配平切出整块 + 包一层 IIFE
再 eval」（块里有一句裸 `return;`，不包 IIFE 会从工厂函数直接返回）。于是 `expect` 仍然是
JS 自己算的，不是手抄复述。变异 8 处全红。

## 5. 文档地图

| 文档 | 定位 | 是否现行 |
|---|---|---|
| `README.md` | 面向用户：v3.3.0 发布版 | ✅ 现行（发版用） |
| `docs/STATUS.md` | 本页：进度与下一步 | ✅ 现行，**先读这份** |
| `docs/REWRITE-PLAN.md` | 方案 v2 + 施工日志（§7.2） | ✅ 现行，按节检索 |
| `docs/ARCHITECTURE.md` | Electron 时代架构 | 🧊 冻结于 v3.3.0，只用于维护发布版 |
| `docs/TAURI-REWRITE-PLAN.md` | 方案 v1 | 🧊 已被 v2 取代 |
| `docs/HANDOFF*.md` | 2026-11 之前的会话交接 | ⚠️ 已过期，gitignore，仅供追溯 |
| `docs/API-CONTRACT.json` / `PUBLIC-HASHES.txt` | 契约与字节基线 | ✅ 由 `*:check` 守着 |
| `memory/topics/*.md` | 各模块踩坑与红线 | ✅ 现行（动对应模块前必读） |

## 6. 红线（跨会话有效）

1. **录制器绝不 `require('server.js')`**：顶层会跑 `refreshConfiguredCookieStores(true)`，
   开发版 `safeStorage` 解不开时会重建主密钥并覆盖，同目录全部凭据作废。
2. **开发版不能碰生产 `userdata`**（`D:\Mineradio`）：同上。
3. **禁止强杀进程**：`taskkill /F` 会留下 WE 窗口。
4. **临时脚本放 `ztest/`**（整目录 gitignore），不放仓库根。
5. **`public/` 逐字节不动**：`hash:check` 会拦。
