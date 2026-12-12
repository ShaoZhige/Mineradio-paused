# Mineradio 当前状态（2026-12-11 00:15 实测核验）

> 这份是**状态页**，只回答「现在在哪、什么绿了、下一步做什么」。
> 施工细节与每一刀的取舍在 `docs/REWRITE-PLAN.md` §7.2（204 KB，按需检索，不要通读）。
> 架构冻结说明在 `docs/ARCHITECTURE.md`（Electron 时代 · v3.3.0 终版）。
> **接手第一天先读 `docs/HANDOFF-DEEPSEEK-2026-12-09.md`**（本机环境坑 / 闸门 / 红线 / 下一刀顺序）。

## 0. 一句话

P0（工具链 + 契约冻结）与 P1（壳能渲染）已完成；P2 的「按文件搬迁」已全部搬完
（19 个单元 + `server.js` 十九刀）。**服务端 parity 已达成**：125 条 `/api` 里
**125 条**接了真实 handler，其余 0 条 501 桩（口径 = `api_routes.rs` 的去重 path 减去
`handlers.rs` 里出现过的字符串；不要凭肉眼维护的表报数，见 §0.23）。
**网易云系已清零**（含上一轮漏掉的 `/api/song/comments`，见 §0.23）——
Cuefield 全链（6,683 行 JS）由第六十四～六十九刀搬完，入口桥与最后一条路由见 §0.34。
第五十一~五十七刀（听歌上报、QQ 曲库/播放、酷狗 K1~K3、酷狗播放地址）
**全部已提交并推送**（`78cb8d7` `3d83087` `b390760` `46c7e37` `64aa15a` `e44faf1` `fd2bb9b`）；
**第五十八/五十九刀（汽水 14 条路由）已提交并推送（`3e5d66c`）**；
**第六十刀（Spotify Web API 14 条路由）已提交并推送（`45ad8bd`）**；
**第七刀 / 第六十一刀（Spotify 客户机 10 条 CDP 路由）已提交并推送（`a109006`）**；
**第六十二刀（Spotify 设置诊断）已提交 `c6cca68`**；
**第六十三刀（自定义音源解析转发）已提交 `618689c`**；
**第六十四刀（Cuefield 数据层）已提交 `7617952`**；**第六十五刀（候选层）已提交 `95e6e31`**；**第六十六刀（窗口层部件）已提交 `03db44b`**；**第六十七刀（配方层）已提交 `d6c6244`**；**第六十八刀（窗口规划+桥接规划）已提交 `a25dada`**（§0.33）；**第六十九刀（入口桥 + `/api/cuefield/transition` 接线）已提交 `8dc11be`** —— **125/125，0 条 501**（§0.34）；**第七十刀（§3.2 偏差修正）已提交 `5002ce7`**（§0.35）。

- 分支：`tauri-rewrite` · HEAD `abbfdd4`（本地已提交，推送待网络恢复）
- 已推送：`Content-Type` 修复（`06ffa1c`）→ 服务端四条 parity 路由（`5155dd1`）→
  Tauri 壳窗口/彩蛋/登录窗口宿主（`78cde8f`）→ 登录卡 UI（`3880a7c`）→
  `desktop:*` 脚本入口（`d775092`）→ 状态页（`489e096`）→ 六平台登录与 AM 六条路由（`11f4a71`）
  → **AM 真宿主（`34dc71c`）** → **首页推荐（`172aff7`）** → 第十八~二十七刀（见下）
- 已推送 · `a2a2adc`：**第十八刀 = QQ 音乐搜索**（`qq_search.rs` + 20 条回放 + 5 条单测 +
  `tests/qq_search_recorded.rs` 2 条 + 1 条服务端路由测试；`/api/qq/search` 从 501 变成真编排）
- 已推送 · `1c8174e`：**第十九刀 = 酷狗搜索**（`kugou_search.rs` + 18 条回放 + 7 条单测 +
  `tests/kugou_search_recorded.rs` 1 条 + `tests/kugou_search_live.rs` 探针（`#[ignore]`，3 次重试）+
  1 条服务端路由测试；`/api/kugou/search` 从 501 变成真编排）
- 已推送 · `25b3144`：**第二十刀 = 可切换 TLS 栈**（`mineradio-http/src/tls.rs` + `HttpClient` 带
  TLS 配置 + `examples/tls_probe.rs`；`MINERADIO_TLS_BACKEND=system|rustls`）
- 已推送 · `294080f`：**第二十二刀 = 网易云「我的歌单」**（`netease_user_playlists.rs` + 23 条回放 +
  9 条单测 + 1 条路由测试 + `scripts/record-netease-user-playlists.js`；`/api/user/playlists` 从 501 变成真编排）
- 已推送 · `b07385f`：**第二十三刀 = 建歌单 / 收藏单曲**（`netease_playlist_edit.rs` + `request_body.rs` +
  30 条回放 + 4 条单测 + 5 条 `request_body` 单测 + 1 条路由测试 +
  `scripts/record-netease-playlist-edit.js`；`/api/playlist/create` 与 `/api/playlist/add-song` 从 501 变成真编排）
- 已推送 · `c510df1`：**第二十四刀 = 订阅 / 点赞 / 播客七条**（`netease_subscribe.rs` + `netease_podcast_my.rs` +
  72 条回放 + 6 条单测 + 2 条路由测试 + 两个录制脚本；`album/subscribe{,/check}`、
  `playlist/subscribe`、`song/comments/like`、`podcast/{search,my,my/items}` 从 501 变成真编排）
- 已推送 · `0970f16`：**第二十五刀 = 播客 DJ 解码运行时**（`dj_decoder.rs` 自己切帧 + symphonia `MpaDecoder`；
  `AudioIo` 改成 `impl Future + Send`；`ReqwestAudioIo` + `/api/podcast/dj-beatmap` 接线；
  12 条解码器单测 + 2 条端到端 + 1 条路由测试）
- 已推送 · `ad66271`：**第二十六刀 = 天气电台**（`weather_open_meteo.rs` 791 行 + 6 单测 +
  15 条回放 + 1 条 `weather_radio_params` 单测；`/api/weather/radio` 从 501 变成真编排）
- 已推送 · `e0ce029`：**第二十七刀 = 网易云评论**（`netease_song_comments.rs` 402 行 + 15 条回放 +
  3 单测 + 1 条路由测试；`/api/song/comments` 从 501 变成真编排，**网易云系清零**）
- 上一轮事故（磁盘写满 + 文件 delete-pending）**已恢复**
- 📌 **接手人先读 `docs/HANDOFF-DEEPSEEK-2026-12-09.md`**（环境坑 / 闸门 / 下一刀顺序 / 红线）

## 0.12 第十六刀：Apple Music 的 `Requester` 真实现（2026-12-07，已推送 `34dc71c`）

第十五刀把六条路由接到了 `NoRequester`（无宿主时如实回 `APPLE_MUSIC_RUNTIME_UNAVAILABLE`）。
这一刀把 `NoRequester` 换成真进程 —— 六条路由现在**在有登录态的机器上真的能搜索 / 拉歌单 /
拉歌词**。

| 层 | 文件 | 内容 |
|---|---|---|
| 进程 + 管道 + 调度 | `crates/mineradio-core/src/apple_music_host.rs`（新，约 900 行 + 8 条单测） | 懒启动 / 复用 / 断开；JSON 行协议；`document` 事件代数与 URL；预算与 `not-ready`/`busy` 重试；超时断开；`HostPaths` 的三处候选与 profile 定位 |
| 页内表达式 | `crates/mineradio-core/src/apple_music_page.rs`（**生成物**，42 KB） | `readFromPage` 等六个函数的源码原文，来自 `desktop/apple-music/*.cjs` |
| 生成器 | `scripts/gen-apple-music-expressions.js` + `npm run applemusicexpr:{gen,check}` | 从 `Function.prototype.toString()` 抽源码；`--check` 进 CI（第 56 个 `*:check`，现在的第 57 个是 `discoverhome:check`） |
| 接线 | `mineradio-server/src/lib.rs` + `handlers.rs` | `AppState.apple_music_companion`；`apple_music_api()` 的类型换成 `AppleMusicApi<Companion, SystemClock>` |

**实测（真宿主，本机 WebView2）**：

```
live search -> {"ok":false,"error":"auth-required"}     （临时 profile = 未登录）
```

`auth-required` 这个答案本身就说明整条链成立：宿主 → 页面 → MusicKit → 上游。
页面没起来会是 `not-ready` 超时，表达式写错会是 `request-failed`。同一台机器上用
**同一份 JS**（`ztest/am-node-baseline.js`，走 `companionClient.cjs`）跑，答案逐字相同。

### 🔴 这一刀踩的三个坑（都写进了注释）

1. **🔴🔴 行协议必须带 `\n`**。宿主按 `\n` 切行（`jsonLineProtocol.cs` 的 `Read`），
   少了换行它就一直等下一段字符 —— 父进程只能等到超时，**没有任何错误可看**
   （宿主那边也不报错）。这一条吃掉了一整轮排查：`evaluate("1+1")` 活活等了 20s。
2. **父进程绝不能主动 `navigate` 去"把页面拉起来"**。宿主启动时自己
   `Core.Navigate("https://music.apple.com/")`；父进程再发一条 `navigate` 会让
   `NavigationCompleted` 走到 `!IsSuccess` 分支，宿主直接 `Stop()` 退出（实测 745ms）。
3. **`evaluate` 的表达式有 100 KB 上限**（`webViewHost.Evaluate` 的
   `Encoding.UTF8.GetByteCount(expression) > 100 * 1024`）。六个函数的源码 + JSON 一共
   约 42 KB，安全；但以后要往页内塞新函数得先算这笔账，超了只回 `not-ready`。

### 与 JS 的两处有意偏差

1. **超时直接换进程，不先换文档**。JS 读超时先 `navigate(about:blank)` + 回首页
   （`recover()`），救不回才断开。这里直接断开、下次重新 spawn：profile 在磁盘上，
   重 spawn 不丢会话，只是页面重载；也少一条「导航失败会让宿主整个退出」的路径。
2. **没有 `READ_TIMEOUT_STRIKES` 的计数**。JS 那个 3 次计数是为了「窗口可见时别换掉
   用户正在填的登录表单」；服务端这一侧不驱动登录窗口。

### 这一层刻意没搬的（接播放时要补）

`nativeSpawn.cjs` 的三件事**全部不在这条链上**：起播可见性（`keepVisible`）、播放串行链
（只对 `PLAYBACK_COMMANDS` 排队）、`prepareNext` 的代次淘汰。`/api/apple-music/request`
因此仍是 503 —— 它转发的是播放/账号/电台/收藏，那些都在渲染层 `appleMusicRequest` 桥里。

**怎么验**：

```bash
# 单测（不需要 WebView2 / 宿主）
cargo test -p mineradio-core --lib apple_music_host
# 端到端（本机有 exe；临时 profile，不碰用户登录态）
WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--no-sandbox \
  cargo test -p mineradio-core --test apple_music_host_live -- --ignored --nocapture
```

⚠️ 本机 Chromium 沙箱坏着（见 §0.2 坑二），跑端到端与 `desktop:*` 都要
`--no-sandbox`。宿主与 Electron 版同一份源码（`build/apple-music-native/windows/`），
所以这个环境问题两版一样。

## 0.13 第十七刀：网易云首页推荐 `/api/discover/home`（2026-12-07 21:10，已推送 `172aff7`）

这条在 501 桩里算「能自己出结果」的一类：三条上游都是网易云读取，cookie 由
`.cookie` 提供，不需要渲染层。规模与 `podcast_hot` 一个量级，但有三个不对称点必须照抄。

| 层 | 文件 | 内容 |
|---|---|---|
| 编排 + 映射 | `crates/mineradio-core/src/discover_home.rs`（新，约 400 行） | 三条上游的 `allSettled` 结算、`mapDiscoverPlaylist`、`mapDailyRecommendationSongs`、两套形状（starter / 登录） |
| 录制 | `scripts/record-discover-home.js` + `discoverhome:check` | 切 `handleDiscoverHome` 与四个映射函数原文，桩替换 `getLoginInfo` 与三条上游；`Date.now()` 钉成 1700000000000 |
| 回放 | `crates/mineradio-core/tests/discover_home_recorded.rs` | 32 条用例 + 5 条断言（含键序两条） |
| 接线 | `mineradio-server/src/handlers.rs` | `discover_home_route` + `ReqwestDiscoverIo`（三条 weapi）；顺带把 `getLoginInfo()` 抽成 `login_info_for`，`/api/login/status` 也改用它 |

**三个不对称点**：

1. **未登录时一次都不出网**。`getLoginInfo()` 在 `.cookie` 为空时立刻回
   `{ loggedIn: false }`，路由直接给 starter 形状 —— 三条上游都不碰。所以回放里
   「未登录」那条的 `requests` 只有 `login` 一项。
2. **`personalized` 的 raw 没有 `Array.isArray` 保护，另两条有**。
   `(personalizedBody.result || personalizedBody.data || []).map(...)` 在 `result` 是
   字符串时直接抛 `TypeError` → 路由 500；而 `resource` 是 `Array.isArray(raw) ? raw : []`、
   `songs` 是 `Array.isArray(raw) ? raw : []`，非数组只落空列表。这个不对称是 JS 的现状。
3. **`playlists` 是「私人推荐」在前、「推荐歌单」在后**，各截 6 / 8，合并后再 `slice(0, 10)`。
   顺序反了会得到不同的 10 条。

**上游 URI 的一处小坑**：`recommend_songs` 是 `/api/v3/discovery/recommend/songs`
（**v3**），`recommend_resource` 是 `/api/v1/…`（v1），`personalized` 是
`/api/personalized/playlist`。照抄 `node_modules/NeteaseCloudMusicApi/module/*.js`。

**`updatedAt`** 在 JS 里是 `Date.now()`，录制时钉死成固定值；Rust 侧由 handler 传
`now_millis()`。这是唯一「每跑一次都会变」的字段，回放里必须固定。

**没搬的部分**：`handleDiscoverHome` 的 `podcasts` 恒为 `[]`（JS 也从不填），
所以这一条不接播客；`mode: 'starter'` 只在未登录分支出现，登录分支没有这个键。

**实测（本机真登录态，`desktop:smoke` 第 10 条）**：

```
OK  200 /api/discover/home   14932B  {"loggedIn":true,"user":{"userId":540781088,"nickname":"少之歌",…}}
     首页推荐：loggedIn=true，歌单 10 个，今日推荐 32 首
```

`ztest/smoke-desktop.js`（本地工具，整个 `ztest/` 被 `.gitignore` 排除，不入库）也加了这条，
以后每刀冒烟都覆盖（未登录的机器上会是 `loggedIn:false` + starter，同样 200）。

## 0.3 第七刀：用户在界面上复查出的四个问题（2026-12-06 12:34）

第六刀让壳能跑之后，用户实测报的四条。**三条是壳缺状态/缺样式，一条是纯 CSS 排版事故**，
全部用 CDP 量出证据再改，没靠猜：

| 现象 | 根因（实测） | 修法 |
|---|---|---|
| **全屏后仍有圆角**，四角露出后面的底色 | 窗口确实进了全屏（`innerWidth/Height = 1920×1080 = screen`），但 `body` 上**没有** `desktop-fullscreen` 类 —— `getState` / `onStateChange` 还是占位桩，页面的 `applyState()` 从没被调过，`#desktop-window-shell` 照旧 `clip-path: inset(0 round 20px)` | 新增 `#[tauri::command] window_get_state`（字段与 Electron `getWindowState()` 逐字对齐）+ `bridge/commands.js` 实现 `getState` / `onStateChange`：resize / focus 回查、订阅即补一次、`toggleFullscreen` 后补两枪 |
| **平台图标没有各自的颜色** | `--fc-accent-rgb` = `255,255,255`（`defaultUiAccentColor()` 的默认白），基础规则 `background: rgba(var(--fc-accent-rgb), .14)` 让六个徽章全白，只靠字母区分 | `modal.css` 给 `.login-node-providers button.<provider> .provider-logo` 各加一条品牌色；色值沿用 `search.css` 的 `.tag-source.*` 与 `topbar.css` 的 `.account-source-dot.*`（红/黄绿/青/绿/绿/红），登录面板是唯一漏掉的地方 |
| **登录卡里「展示」右边一条细线** | `.login-node-graph::before` 画的 1px 竖向渐变"导轨"（`left: calc(50% + 8px)`，两端透明），悬在两列中间、跟任何东西都不连 —— 真正的连线是那层虚线 SVG | 删掉该伪元素（窄屏媒体查询里那条 `display:none` 一并删） |
| **Apple Music 提示叠在一起** | `.login-auth-drawer` 是 `1fr + 168px` 两列（右列原本给二维码）。AM 没有二维码，向导被塞进 **168px**：四步各 **30.25px** 而标题要 **73px** 且 `white-space: nowrap` → 四个标题横向叠字；页脚前后只剩 70px，「正在确认…」折行压在「重新检测」下 | AM 模式抽屉收成单列（`grid-template-columns: minmax(0,1fr)`）+ 向导 `grid-column: 1 / -1` 整幅铺开 + 步骤标题与页脚说明补 `overflow:hidden / ellipsis`（宽度再窄也只是省略号，不叠字）+ `.show` 上限 420 → 640（内容真变高了，弹窗本身是唯一滚动容器） |

实测（`ztest/inspect-login-ui.js`，CDP 直读 computed style 与矩形）：
抽屉单列后四步各 **138px**、`scrollWidth == clientWidth`（不再溢出）；六个徽章底色分别是
`rgba(217,91,103,.2)` / `rgba(191,214,107,.2)` / `rgba(86,224,255,.2)` / `rgba(69,214,143,.2)` /
`rgba(30,215,96,.2)` / `rgba(250,45,72,.2)`；全屏后 `body` 带 `desktop-fullscreen`、
`clip-path: none`、`border-radius: 0px`，退出全屏三类状态全复位。

`public/css/modal.css` 变了 → `docs/PUBLIC-HASHES.txt` 重新生成（169 文件 / 18.94 MB 里只有它一行变化）。

## 0.4 入口脚本改造：四个 bat 全部切到 Tauri 主线（2026-12-06 14:05）

根目录那四个编号 bat 是 Electron 时代写的，重写分支上三死一半残：`1-run.bat` 起的还是
`node_modules\electron\dist\electron.exe .`，`3-build.bat` 出的是 electron-builder 的 NSIS 包，
`2-test.bat` 完全不碰 Rust。现在统一成「Tauri 为主线、Electron v3.3.0 留作对照」。

| 脚本 | 之前 | 现在 |
|---|---|---|
| `0-setup.bat` | 查 Node → `npm ci` → 下载 Electron 运行时 | 四步：Node → **Rust 工具链（走 `ztest\cargo.bat --version`，失败只警告不中断）** → `npm ci` → Electron 运行时（**已解包就跳过**，Tauri 壳不需要它） |
| `1-run.bat` | 默认起 Electron 源码树 | **默认起 Tauri 调试壳**（增量 `cargo build -p mineradio-desktop` → `ztest\run-desktop.bat`）；`2` = Electron v3.3.0 对照，`3` = 已打包的 Electron 目录版 |
| `2-test.bat` | `test:ci` + `check:quick` + `audit:prod` | 三档：**默认**（Rust 四 crate 测试 + desktop 测试 + `fmt --check` + `clippy -D warnings` + `test:ci` + `check:quick`）、`fast`（只 Node 侧）、`full`（默认 + 52 个 `*:check` + `audit:prod`） |
| `3-build.bat` | 目录版 / NSIS 两选项 | `1` = **Tauri 调试构建**（含 `CLOSETAURI`：按进程名关掉运行中的 shell，避免链接期 "Access is denied"）；`2` / `3` = Electron 目录版与 NSIS（标注 v3.3.0 冻结） |
| `4-release.bat` | `git add -A` + `git commit` + **`git push origin main`** | 改成**只本地提交**：显示当前分支、按路径暂存（`all` 需二次确认）、提交后只打印 `git push origin <当前分支>`，**绝不自动推送** |
| `ztest\probe-run.bat` | Electron 探针 | **已删除**（指向不存在的 `electron-detach-probe.js`） |

两条硬约束：

1. **Tauri 安装包还做不出来** —— `src-tauri/tauri.conf.json` 里 `bundle.active: false`、
   没配图标、也没装 `tauri-cli`。这是 P5 的活，在那之前 `3-build.bat` 的 Tauri 侧**只出 exe**。
2. **bat 必须纯 ASCII**：cmd 用 GBK 解码批处理，中文注释会被当成命令执行。所有新注释都是英文，
   `4-release.bat` 只在开头加了一行 `chcp 65001`（为了让手动输入的**中文 commit message** 正确到达 git，
   脚本自身仍是 ASCII 字节）。

新增 `ztest/run-all-checks.js`：枚举 `package.json` 里所有 `*:check`（当前 **52 个**）逐个跑，
**收齐全部失败项再报**，而不是撞到第一条红就停。实测全绿 **19.5s**。

## 0.5 登录六个平台：两个共性根因 + 一条真通的链路（2026-12-06 14:55）

用户报「六个平台的登录每一个能用，啥也拉不起来」。这不是六个 bug，是**两条共性阻塞**：

### 根因一：抽屉被一个迟到的回调关掉（这是"啥也拉不起来"的真身）

`public/js/modules/08-account/03-login-modal-flows.js` 的 `resumeLoginModalAfterGate()` 里
无条件 `setLoginAuthDrawerOpen(false)`。而这个函数是 `await prepareLoginEasterEggGate()` 的延续 ——
gate 要过一次 IPC 才解析（Electron 是同步读文件，Tauri 是 `invoke` 异步），解析时刻完全可能
**晚于**用户已经把接口拖到 MR、抽屉已经打开。于是刚开的那一屏连二维码一起被收掉。

用 CDP 把 `setLoginAuthDrawerOpen` 包了一层带调用栈的钩子，四次调用一目了然：

```
CLOSE <- selectLoginProviderNode:254     （点节点，本就不该开，正常）
open  <- connectLoginProviderToMr:266    （拖到 MR）
open  <- connectLoginMode:621
open  <- resumeLoginModalAfterGate:711   ← 应该是 close，把前两个 open 一起冲掉
```

症状就是「点登录，闪一下就回到未登录」。**六个平台全中**，所以看起来像登录整体坏死。
修法：改成与 `selectLoginProviderNode` 同一条判据 —— 已经连过、或正在等待接入就保留抽屉。

### 根因二：占位桥用假函数骗过了页面的能力探测

页面每个平台的官方登录都这样判断能力：

```js
if (!api.isDesktop || typeof api.openNeteaseMusicLogin !== 'function') { ...降级... }
```

而 `bridge/shim.js` 给 116 个方法统统装了函数壳（返回 `NOT_IMPLEMENTED`），判断于是恒为
「能力齐全」—— 页面走进一条必定失败的路，连降级分支都不给。

修法（`src-tauri/src/bridge/commands.js`）：把**被 `typeof` 探测过**的那 6 个删掉
（`openNeteaseMusicLogin` / `openQQMusicLogin` / `openKugouMusicLogin` / `openSpotifyMusicLogin` /
`openSpotifyAuthUrl` / `appleMusicRequest`）。**`isDesktop` 必须留着** —— 它一假，标题栏、托盘、
壁纸全都会退化。这也是为什么不能"把没实现的方法统统删掉"。

### 修完之后的真实状态（`ztest/probe-login-platforms.js` 实测）

| 平台 | 抽屉 | 结果 | 剩下的阻塞 |
|---|---|---|---|
| **网易云** | 开 | ✅ **真通了**：`/api/login/qr/key` 200 → `/create` 200 → 二维码图片（base64 14.6 KB）上屏，`/check` 轮询 200 | 只剩"真人扫一下"这一步没验 |
| QQ | 开 | ✅ 面板 + 服务端都通了（`login/cookie` / `login/status` 已接，见 §0.6） | 只差真人粘一次 cookie |
| 酷狗 | 开 | ✅ 同上（见 §0.7） | 只差真人粘一次 cookie |
| 汽水 | 开 | ⚠️ 裸 server 下二维码 501 | 六条路由已实现，缺的是 WebView2 + 反爬 SDK 宿主注入（Tauri 宿主已在 §0.13 验过出码，尚未接进打包） |
| Spotify | 开 | ⚠️ 四步向导在，授权按钮仍无效 | 状态与客户端状态已接（第六十/六十一刀），缺的是浏览器 OAuth + 本地回调 |
| Apple Music | 开 | ❌「组件未安装或未能启动」 | `appleMusicRequest` 整套宿主（窗口 + companion 协议） |

### 剩下五个的工作量分级（别按"补个路由"估）

| 级别 | 平台 | 缺什么 | 规模参考 |
|---|---|---|---|
| ~~纯服务端~~ | ~~QQ、酷狗~~ | **已完成**（§0.6 / §0.7） | `qq-vip-api.js` 786 行、`kugou-api.js` 2276 行 |
| **要隐藏 WebView2** | 汽水 | **两条扫码路由已通、实测拿到真二维码**（§0.9）；登录窗口 / 二次验证 / cookie 罐全接上，只差真人扫码确认。**不许走 cookie 旁路**（红线测试） | `qishui-auth-v6.js` 610 行 |
| **要浏览器 + 回调** | Spotify | OAuth 授权、本地 5588 回调、`/api/spotify/*` 全套 | `spotify-api.js` 2541 行 |
| **要完整宿主** | Apple Music | WebView2 窗口 + companion 协议（`desktop/apple-music/*` 1439 行） | 最大，也是唯一"窗口本身就是产品"的 |

排查工具：`ztest/probe-login-platforms.js` —— 逐个平台调 `connectLoginProviderToMr()`，
抓该阶段所有 `/api` 请求的状态码、各面板可见性、以及 `setLoginAuthDrawerOpen` 的调用栈，
并对每个平台落一张截图。**"登录能不能用"别靠眼睛猜，跑它。**

### 第九刀：官方登录窗口宿主（2026-12-06 15:20，网易云 / QQ / 酷狗 三平台验证通过）

这是上面那张表里「要隐藏 WebView2」「要完整宿主」之前必须先有的地基 ——
Electron 的 `desktop/login-windows.js`（699 行）在 Tauri 里的等价物。

**做了什么**

| 层 | 文件 | 内容 |
|---|---|---|
| 纯逻辑 | `crates/mineradio-core/src/login_window.rs`（新，9 条单测） | `parse_cookie_header` / 域名过滤 / QQ 域打分 / 同名 cookie tie-break / 优先级排序 / 三平台的「算不算登录」判定 |
| 宿主 | `src-tauri/src/login_window.rs`（新） | `#[tauri::command] open_provider_login_window(provider)`：开窗 → 轮询 cookie → 命中就关窗交回 Cookie 头 |
| 桥接 | `bridge/commands.js` | `openNeteaseMusicLogin` / `openQQMusicLogin` / `openKugouMusicLogin` 三条接上真命令 |
| ACL | `build.rs` + `capabilities/default.json` | 登记 + `allow-open-provider-login-window` |

**踩到的三个坑（都在代码注释里留了）**

1. **建窗必须回主线程**。`async` 命令里直接 `WebviewWindowBuilder::build()` 会**永不返回**
   —— 连 `Err` 都拿不到，表现是"点了没反应"，很容易误判成 ACL 或参数问题。
   用 `app.run_on_main_thread` + `oneshot` 把窗口句柄接回来。
2. **必须复用主窗口的整套 WebView2 环境（args + data_directory）**。只给同样 args 不够：
   user data folder 不同就会创建**第二个 environment**，而调试模式下两边都带
   `--remote-debugging-port`，第二个因端口占用起不来 —— 窗口壳建出来了（`build()` 返回 `Ok`），
   里面却没有 webview，CDP `/json/list` 里也找不到 target。参数串与 data dir 现在由
   `main.rs` 的 `WebviewEnv` 统一登记，登录窗口照着用。
3. **`cookies()` 不能在主线程调**（Tauri 文档与 wry#583 明写 Windows 会死锁）。
   所以命令是 `async`，轮询跑在 tokio worker 上；`on_window_event` 回调**只置一个标志位**，
   绝不读 cookie。用户点 X 时先 `prevent_close()`，让下一轮把 cookie 读完再 `destroy()` ——
   直接关掉就再也读不到了。

**验收（`ztest/probe-login-window-cookie.js`，往登录窗口里注入假凭据再等结果）**

| 平台 | 窗口 | 交回的 Cookie 头 |
|---|---|---|
| 网易云 | `https://music.163.com/#/login` ✅ | ✅ 18 条，`MUSIC_U` 排第一 |
| QQ | `https://y.qq.com/n/ryqq_v2/profile` ✅ | ✅ 10 条，`uin` + `qm_keyst` 排前二 |
| 酷狗 | `https://www.kugou.com/` ✅ | ✅ 11 条，`KuGoo` + `token` 排前二 |

注入的假凭据跑完会删掉（与主窗口同一个 cookie jar）。**真人扫码那一步还没验**，
但它之后的链路（抓 cookie → 判定 → 交回 → 前端 POST）已经机器验过。

⚠️ **三个平台现在共享同一个 cookie jar**（因为复用了主窗口的 environment）。
读取时按域严格过滤，所以不会串；反而顺手得到"系统里已登录就直接复用"。
Electron 用 `session.fromPartition` 做的隔离在这里换成了域过滤，这是刻意的取舍。

**还没接通的一环**：QQ 已随 §0.6 接通（`login/cookie` + `login/status` 两条），
**酷狗的 `POST /api/kugou/login/cookie` 已接**（K1，`b390760`）—— 窗口能扫码、cookie 也能抓，
登录校验链路已通，待真人验证。网易云与 QQ 同样是端到端可用（都待真人验证）。

## 0.6 第十刀：QQ 登录两条路由（2026-12-06 16:40，工作区，未提交）

这是「先把登录都做好」的第二刀，也是六平台里第一个走完整资料的平台。

| 层 | 文件 | 内容 |
|---|---|---|
| 纯逻辑 | `crates/mineradio-core/src/qq_login.rs`（新） | 资料 URL（13 个参数，顺序是契约）/ `parseJSONText` 的 JSONP 剥离 / 三条 VIP 探头 / cookie 归一化与两种 400 形状 / `compose` 合流 |
| 回放 | `qq-login-cookie-cases.jsonl`（29 条）+ `qq_login_recorded.rs`（2 条测试） | 24 条 cookie + 5 条 status；会员层直接 `require` 真的 `server/qq-vip-api.js`，不是复述 |
| 接线 | `handlers.rs` | `/api/qq/login/cookie`（POST）、`/api/qq/login/status`（GET）、`.qq-cookie` 的读写（`QQ_COOKIE_FILE` 覆盖） |

**四个容易抄错的地方（都在注释里）**

1. **400 分两种**：`uin` 在但播放票据不在 → `QQ_PLAYBACK_AUTH_INCOMPLETE` + `partial: true`
   （前端据此提示"重新授权"）；连 `uin` 都没有 → `INVALID_QQ_COOKIE` + `partial: false`。
   🔴 `qqmusic_key` **是**播放票据，真正只算"网页会话"的是 `p_skey` / `skey` 这类 ——
   我第一次就写错了这条断言，回放当场抓住。
2. **`body.code === 1000 || body.result === 301` 是严格相等**：上游把 code 写成字符串
   `"1000"` 时 JS 判 false，这里也必须 false（回放里专门有一条）。
3. **资料不可用（含请求抛错）不是失败**：退回 cookie 兜底 + `profileUnavailable: true`，
   仍然 200 —— 用户名与头像从 cookie 的 `ptnick_*` / `q1.qlogo.cn` 拼出来。
4. **`uin` 会被归一化**：`o000123456` → `123456`（去非数字 + 去掉前导零），
   微信登录（`wxopenid` + `login_type=2`）走 `wxuin`。

**刻意没搬的**：`fetchQQVipStatus` 的两层缓存（2 分钟 TTL 与 `preserveQQVipStalePositive`
的陈旧正例宽限）。缓存只影响"打几趟"，不影响任何字段；第一版先不搬，接播放链路时再补。

`/api/kugou/login/cookie` 与 `login/status` 是同一形状的下一条（`getKugouLoginInfo` +
`get_all_list` + VIP 网关），留给第十一刀 → 已完成，见 §0.7。

## 0.8 第十二刀：汽水本地状态层（2026-12-06 19:20，工作区，未提交）

汽水原来四条本地路由全是 501 桩，而前端每 45 秒轮询 `/api/qishui/status`。这一刀把它们接上。

| 层 | 文件 | 内容 |
|---|---|---|
| 纯逻辑 | `crates/mineradio-core/src/qishui_status.rs`（新） | `getQishuiStatus` 的字段合成、`normalizeQishuiToken`、`oauth_config`（缺项与 https 校验）、`cookie_user_id`（sha1 前 12 + `web:` 前缀）、`logout_body` |
| 回放 | `qishui-status-cases.jsonl`（12 条）+ `qishui_status_recorded.rs` | **不用切函数也不用打桩**：`getQishuiStatus` 与 `clearQishuiAccessToken` 就在 `qishui-api.js` 的导出里，按用例设环境变量后重载模块即可 |
| 宿主 | `crates/mineradio-server/src/qishui_host.rs`（新） | `BridgeHost` 的 `std::fs` 实现（21 个方法）；原生签名模块三方法**明确返回失败** |
| 接线 | `handlers.rs` | `status` / `login/status` / `logout` / `signature/status` 四条 + `.qishui-token` 读写 |

**录制手法与前两刀都不同**：QQ 是"切函数 + 两个出口换桩"，酷狗是"整模块只换一个出口"，
汽水是**直接 require 真模块**。代价是 `QISHUI_PUBLIC_ENABLED` 这类**加载期常量**必须靠
"每条用例清 `require.cache` 重新 require"才按用例生效 —— 第一次录就踩了（12 条里
`public-search-off` 的 `search` 仍是 `true`），修好后才对。

**三个真相**

1. **api 层的登录判定与扫码层不同**：`qishuiCookieHasLogin` 的正则是 `(?:^|;\s*)(?:sessionid|…)=`，
   **只看键名**；`qishui_qr_login::has_login_cookie` 要求**值非空**。但实际调用路径总会先
   `normalizeCookieHeader`，而它会把空值过滤掉 —— 所以"`sessionid=` 算登录"在线上**永远不触发**，
   只有纯函数层能看到差异。fixture 里 `empty-sessionid-counts-as-login` 这条记录的正是这个
   "归一化之后其实没登录"的真实结果。
2. **`Cookie: xxx` 前缀会被当成键名**：用户从 DevTools 粘整段头时，`normalizeCookieHeader` 产出的是
   `Cookie: sessionid=abc` —— 前缀成了键名的一部分。这是 JS 的既有行为，照抄不改。
3. **加密信封解不开**：`.qishui-token` 的 `MR1` 信封要 `safeStorage` 派生的主密钥，Rust 壳还没有
   那条链路（P4 的凭据层），所以读到信封按"没有令牌"处理，**不会把密文当令牌发出去**。
4. **登出没有清扫码会话卡**：JS 的 `logout` 先 `qishuiQrLogin.clear()`（把代次推进一格，让上一次
   确认结果作废）。`qishui_qr_login` 的实例还没接（扫码路由本身还是 501 桩），所以这一版跳过了 ——
   效果是"登出后不会复用旧的扫码确认"，而登出后本来就要重新扫。

### 🔴 撞上的红线：汽水不许有 cookie 旁路

这一刀最初还包括"官方登录窗口抓 cookie → `POST /api/qishui/login/cookie` → 立即登录"，
代码写完、路由录完，`test:ci` 直接红 —— 仓库里有一条**产品红线测试**
（`tests/qishui-passport-qr-login.test.js` 的第三个用例）：

```js
assert.doesNotMatch(server, /pn === '\/api\/qishui\/login\/cookie'/);
assert.doesNotMatch(ui, /openQishuiMusicLogin/);
assert.doesNotMatch(main, /ipcMain\.handle\('qishui-music-open-login'/);
assert.doesNotMatch(preload, /openQishuiMusicLogin/);
```

标题写得很清楚：**"Qishui login product surface uses only the signed Passport QR flow"**。
理由在 `qishui-api.js` 的注释里：旧版 OpenAPI token 可以支撑目录与推荐，但
**绝不能绕过官方扫码登录去冒充用户**。所以汽水唯一正路是签名扫码
（`a_bogus` + `bdms` + `passport/web/get_qrcode`），cookie 旁路一律不许。

那一整块改动（`server.js` 路由、前端 `openQishuiWebLogin`、桥的 `openQishuiMusicLogin`、
登录窗口的 `LoginProvider::Qishui`、Rust 的 `qishui_login_cookie`）**已全部回退**。

## 0.9 第十三刀：汽水扫码登录（AuthHost + 两条路由）（2026-12-06 20:40，工作区，未提交）

第十二刀留下的最后一层：`qishui_auth::Runtime` 的纯逻辑早就搬完了（116 条回放），
缺的是**只有窗口才做得了**的那六件事，以及把结果接到 `/api` 上的两条路由。

| 层 | 文件 | 内容 |
|---|---|---|
| 资产 + 回传通道 | `src-tauri/src/qishui_assets.rs`（新） | 六个资产的本地 HTTP 服务（随机端口 + 36 位 hex 前缀）、`bdms.js` 的本地重定向补丁、页面 → Rust 的 `POST __reply` 通道 |
| 宿主 | `src-tauri/src/qishui_auth_host.rs`（新） | `AuthHost` 的 9 个方法：隐藏窗口（独立 WebView2 分区 + 汽水 UA + `--disable-web-security`）、seed → host 两页、等 bdms、页面里发请求、二次验证、cookie 罐、清分区、画二维码；外加 `QrConfigStore` 的明文实现与 `SystemRng` |
| 装配 | `src-tauri/src/qishui_qr.rs`（新） | `QrLogin` + `Runtime` + 宿主三层串起来；服务端后端槽的适配（专用线程，见下） |
| 服务端 | `mineradio-server` | `QishuiQrBackend` trait + `qishui_qr_slot()`（`OnceLock`）+ `/api/qishui/login/qrcode`、`/api/qishui/login/check` |

**实跑通了**（`ztest/qishui-probe.js`，真起隐藏窗口）：

```
[qishui-auth] 资产服务器 127.0.0.1:63892 /432056f8…
[qishui-auth] seed 页就绪
[qishui-auth] 已存 msToken 长度 0（形状无效，重新生成）
[qishui-auth] msToken 已写回 localStorage
[qishui-auth] 安全页就绪，等 bdms
[qishui-auth] bdms 就绪
GET /api/qishui/login/qrcode -> 200 {token:"e7f02de86fe379ec65eeff03e2bb295b_hl", qrcode:"data:image/svg+xml;base64,…"}
```

最后一步 QR 出现说明整条链路都成立：资产服务器 → 隐藏窗口 → `bdms` 在 WebView2 里
跑起来（本地重定向生效）→ 签名注入 → `a_bogus` 44 位 + `msToken` 校验通过 → 上游真的
下发了二维码令牌。**只差真人扫一次码**。

### 🔴 四条踩过才知道的坑

1. **`Promise.resolve(源码)` 只认单表达式**。回传通道最初把脚本原样嵌进
   `Promise.resolve(...)`，`localStorage.setItem(...); …; true` 这种多语句体直接是
   语法错误 → 整段包装脚本一行都不跑 → 表现为"页面没有回传结果（脚本超时）"，
   完全看不出原因。**改成 `eval(<JSON 字符串>)`**：它返回脚本的 completion value
   （最后一句的值），与 Electron 的 `executeJavaScript(script, true)` 同义。
2. **不能靠轮询 `document.readyState` 判页面就绪**。导航途中旧文档仍是 `complete`，
   于是第一条探针在旧上下文里立刻为真，紧接着的求值落进正在拆掉的上下文 →
   "第一条成功、第二条必超时"。改用 `WebviewWindowBuilder::on_page_load` 的
   `Finished` 事件（`PageLoadWatch`）。
3. **登录窗口必须用独立 data 目录 + `--disable-web-security`**。前者不只是 cookie 串味：
   `clear_storage` 会把主窗口的 cookie / localStorage / IndexedDB 一起清空（等于把用户
   从所有平台登出并抹掉播放器设置）。后者是必需品：带凭据的跨站请求遇上上游的
   `Access-Control-Allow-Origin: *` 会被浏览器拒掉，JS 版靠 `webSecurity: false` 才活下来。
   代价是**不能带 `--remote-debugging-port`**（独立 data 目录会创建第二个 WebView2
   environment，调试端口已被主窗口占用，第二个起不来）。
4. **non-`Send` 的 future 要用专用线程**。`qishui_qr_login` 的 `BoxFuture` 刻意不带
   `Send`（那边注释写的就是"P3 桥接层再在调用侧包专用线程"）。axum handler 必须
   `Send`，于是 `qishui_qr.rs` 用 `spawn_blocking` + 线程内自建单线程运行时把整段跑完，
   只把 `Result<Value, QrLoginError>` 带回来 —— core 里三份 `AuthHost` 实现一行没改。

**还差的两件**（都不是这一刀的范围）：配置文件仍是明文（`MR1` 信封要 P4 的凭据层）、
`server/qishui-auth-v6/` 六个资产要在 P5 打包时作为 resources 发出去。

`/api/qishui/logout` 的后端 `clear()` **已在第十四刀补上**（见 §0.10）。
留下的只有与红线不冲突的本地状态层。

## 0.14 第十八刀：QQ 音乐搜索 `/api/qq/search`（2026-12-07 22:00，工作区，未提交）

网易云的 `/api/search` 接完之后，播放器在 QQ 源上仍然只能看到 501 桩 —— 平台切换器
是通的，搜索不是。这一刀补上，**三段上游、全程匿名**（`handleQQSearch` 连 cookie 都不收）。

| 步骤 | 通道 | 关键点 |
|---|---|---|
| `qqFullSongSearch` | `POST u.y.qq.com/cgi-bin/musics.fcg?sign=…` | 手机端接口；`sign` 是 `qq_common::qq_search_sign`（SHA1 + 数组置换 + base64 去字符）**吃整个 body 的键序** |
| `qqSmartboxSearch` | `GET c.y.qq.com/…/smartbox_new.fcg` | 只在「全量搜索空**且** `offset === 0`」时兜底；URL 参数顺序即契约 |
| `qqSongDetail` | `POST u.y.qq.com/cgi-bin/musicu.fcg` | 每首一次、`Promise.all` 并发；单个失败保底原 item |

**四处不能「顺手统一」的不对称**（都是 JS 现状）：

1. **三次 clamp 不同**：路由层 `Math.max(4, Math.min(30, …))`、`handleQQSearch` 与
   `qqFullSongSearch` 各再 `Math.max(1, Math.min(30, …))`。core 只照抄后两层，
   路由层留在 handler（服务端路由测试钉着 `limit=1 → 4`）。
2. **只有全量搜索的错被吞**（`catch` → `base = []`）。smartbox 的错**直达路由 500**，
   只有 detail 的错逐个吞。
3. **兜底条件带 `offset === 0`** —— 翻页后空结果不再兜底，否则第 2 页永远回第 1 页内容。
4. **`requestJson` 不剥 JSONP、`parseJSONText` 剥**：全量搜索严格 `JSON.parse`
   （上游回 `callback(...)` 就抛「Invalid JSON」→ 被吞成空 → 走 smartbox），
   smartbox 与 detail 都剥壳。为了这条不对称，`QqSearchIo` **只发请求、只回文本**，
   解析留在编排层 —— 拆成 `post_json` 就看不见这个差别了。

**实测（本机真出网，`desktop:smoke` 第 11 条）**：

```
OK  200 /api/qq/search?keywords=七里香&limit=4   2115B  {"provider":"qq","songs":[…4 首…]}
     QQ 搜索：4 首，首条「七里香」/ 周杰伦 mid=004Z8Ihr0JIu5s playable=false
```

签名错的话上游只会回空结果（「静默失败」），所以 4 首命中本身就是签名正确的证明。

**回放钉的是「请求序列」不只结果**：`tests/qq_search_recorded.rs` 逐条比
URL / 方法 / 头 / 体，再比最终歌曲表 —— 20 条 fixture 覆盖三种 `item_song` 变体、
两条去重路径、smartbox 的 JSONP 剥壳、`detail` 空 `track_info`、smartbox 502，
以及 `limit=0→12` / `limit=99→30` / `offset=25→page_num=3` 三个 clamp。

## 0.10 第十四刀：汽水 logout 的 `clear()` + Spotify 配置 / 令牌 / OAuth（2026-12-06 21:40，工作区，未提交）

### 汽水 logout 补上后端 `clear()`

`/api/qishui/logout` 原先只删令牌文件、清 cookie，**没清扫码分区**。JS 是
`await qishuiQrLogin.clear()` 打头 —— 它会代次 +1（在飞的轮询立刻作废）、清 active/confirmed
令牌、把 `cookie` / `msToken` 从配置文件里抹掉、再调宿主的 `clear_storage`。现在照这个顺序：

```
backend.clear() → 删 .qishui-token → 写空 .qishui-cookie → logout_body()
```

槽是空的（裸跑服务、测试）就跳过第一步 —— 没有扫码窗口就没有分区可清。填了槽但
`clear()` 报错时**回 500**：分区没清干净却谎报成功，用户会以为已登出，下次扫码还挂在旧账号上。

### Spotify：三条本地路由 + 浏览器 PKCE + 本机 5588 回调

| 层 | 文件 | 内容 |
|---|---|---|
| 存储 | `crates/mineradio-server/src/spotify_store.rs`（新，9 条单测） | `.spotify-credentials.json` / `.spotify-token.json` 的读 / 写 / 删；`MR1` 信封的降级语义 |
| 纯逻辑 | `mineradio_core::spotify_auth` 追加 | `pkce_pair`（48 字节 → base64url 无填充；challenge 是它的 SHA-256）、`oauth_state`（16 字节 hex） |
| 路由 | `handlers.rs` | `/api/spotify/{status,config,logout}` |
| OAuth 宿主 | `src-tauri/src/spotify_login.rs`（新，33 条桌面单测里 8 条） | 本机回调监听、系统浏览器、换码、落盘；`spotify_open_login` / `spotify_verify_setup` / `spotify_clear_login` / `open_external_url` |
| 桥 | `src-tauri/src/bridge/commands.js` | 五个方法 + Tauri 事件 `spotify-oauth-url` |

**配置层早就搬完了**：`spotify_mapping.rs`（归一化 / 校验 / 映射）与 `spotify_auth.rs`
（OAuth 折叠 / 授权 URL / 令牌请求体 / 429 状态机）合计 2400+ 行，这一刀只是把
「碰磁盘」与「碰浏览器」两圈接上，所以能一次接通三条路由 + 整条 OAuth。

### 🔴 四条这一刀才定下来的规矩

1. **`MR1` 信封读作"空"，但写前必须备份**。加密本体是 Electron `safeStorage`（app 绑定），
   Rust 侧没有对应物。直接覆盖等于把旧版的授权悄悄抹掉且无法回滚，所以
   `write_json_file` 检测到信封时先留一份 `<名>.mr1-backup-<毫秒>`。
2. **`code_challenge` 必须用 base64url 无填充**。标准 base64 会被 Spotify 以
   `invalid_request` 拒掉，错误里**不会**说"你用了错的字母表"。
3. **`state` 不对的回调只回一句话，绝不终结本次**。5588 对整台机器开放：浏览器预连接、
   旧书签、别的程序都会打进来。同理，**同一时刻只允许一次授权** —— Windows 的
   `SO_REUSEADDR` 允许重复 bind，两次监听时回调会落到先绑的那个，新的永远等不到。
4. **登出只删令牌，不动配置**。Client ID 是用户的设置，不是凭据。

实测（`ztest/qishui-probe.js` 之外的桌面单测）：假上游 + 真回调 + 真落盘走通，
断言了 `POST /api/token` 的 `Content-Type`、`grant_type`、`code_verifier` 三个关键字段。

## 0.11 第十五刀：Apple Music 六条路由接真实语义（2026-12-06 21:55，工作区，未提交）

`AppleMusicApi<R: Requester>` **早就搬完并有 recorded 回放**
（`apple_music_api.rs` 900+ 行 + `apple_music_lyrics.rs`），缺的是 `Requester` 的真实现。
这一刀先把它接到 `NoRequester`，让六条路由从 501 变成**正确的失败语义**：

| 路由 | 无宿主时的应答 |
|---|---|
| `/api/apple-music/search` | 200 + `APPLE_MUSIC_RUNTIME_UNAVAILABLE` + `songs: []` |
| `/api/apple-music/playlists` | 200 + 同上 + `playlists: []` |
| `/api/apple-music/playlist/counts` | 200 + `counts: {}` |
| `/api/apple-music/playlist/tracks` | 200 + 同上 + `tracks: []`（不是 `songs`） |
| `/api/apple-music/lyric` | 非纯数字 id → 200 + `invalid-song-id`（本地拒，不打宿主） |
| `/api/apple-music/request` | GET → 405；POST → 503 + `runtime-unavailable` |

**为什么这比 501 强**：501 会被前端读成「这个版本还没搬」并隐藏入口；
`APPLE_MUSIC_RUNTIME_UNAVAILABLE` 是「本机没有宿主」—— 与 Electron 版宿主没编出来时
**完全一致**，前端显示可重试的提示。两件事混了，就永远分不清是没搬还是没装。

### 下一步：已完成（见 §0.12）

`Requester` 的真实现已于第十六刀接通：独立原生进程 + stdin/stdout 逐行 JSON
（`{id, operation, …}` / `{id, ok, data|error}`），业务操作由父进程翻成页内表达式。
那 462 行 JS **没有重写**：六个函数的源码由 `scripts/gen-apple-music-expressions.js`
从 `desktop/apple-music/*.cjs` 抽成 Rust 常量（`applemusic:check` 守着漂移）。
宿主二进制在 P5 打包时随 `resources/apple-music/` 发出（`package.json` 的
`build.win.extraResources` 已有那条映射）。

→ **汽水登录的真实下一步是 `AuthHost`**：隐藏 WebView2（`show: false`、
`persist:mineradio-qishui-auth-v6`、`--disable-web-security`）+ 页面内跑 `bdms` 算 `a_bogus`。
`qishui_auth::Runtime` 的纯逻辑（含 116 条回放）早就搬完了，缺的只有那 6 个宿主方法。

## 0.7 第十一刀：酷狗登录两条路由（2026-12-06 18:35，工作区，未提交）

形状与 QQ 同构，但上游是**三段 + 六条探头**，比 QQ 深一层。

| 层 | 文件 | 内容 |
|---|---|---|
| 纯逻辑 | `crates/mineradio-core/src/kugou_login.rs`（新） | 请求拼装（H5 契约 / 安卓契约 / roleinfo）/ 六条 VIP 探头的参数表 / `fetch_profile` / `fetch_web_vip_info` / `fetch_vip_info` / `login_info` 合流 / 路由前置校验 |
| 回放 | `kugou-login-cookie-cases.jsonl`（11 条）+ `kugou_login_recorded.rs` | **整模块只换 `requestJson` 一个出口**，六条探头的次序、`signature`、`Cookie` 头都是 JS 自己跑出来的 |
| 接线 | `handlers.rs` | `/api/kugou/login/cookie`（POST）、`/api/kugou/login/status`（GET）、`.kugou-cookie` 的读写（`KUGOU_COOKIE_FILE` 覆盖） |

**回放比 QQ 那份严的地方**：QQ 只比资料的 URL；这份除 URL 外还比方法、请求体、**每个请求头**、
超时，而且比**趟数**（第 7 条用例会真的打 8 趟：歌单 + roleinfo + 六条探头）。
`signature` 是 URL 的一部分，所以签名算法漂了这里立刻红。

**六个反直觉的真相**

1. **三段上游分两层保险**：web roleinfo 先问（2.5s 超时），问得出来就**完全不碰**六条网关探头；
   问不出来、且 cookie 能放歌，才走 `Promise.race` 抢跑（第一条 1.5s）+ 五条并发（总预算 5s）。
2. **`/mobile/vipinfo` 的参数是 `plat=0`**，不是其余五条的 `busi_type=concept` —— 按前面套会全错。
3. **`userids` 是字符串**（`auth.userid`），而 H5 通道里的 `userid` 走 `Number()`：
   同一个身份在两个契约里类型不同，抄错就是签名对但上游不认。
4. **`nickname` / `avatar` 已在 cookie 里就不打歌单那趟**（`!auth.nickname || !auth.avatar`）；
   歌单那趟失败也不失败整个请求，昵称退到 `酷狗 <userid>`。
5. **roleinfo 的"不知道"是占位对象**（`__kugouMembershipUnknown` + `__kugouMembershipOrigin`），
   不是 `null` —— 后面 `normalize_vip_payload_v2` / `stabilize_vip_probe` 全靠这两个键。
6. **`stabilizeKugouVipProbe` 要跨请求历史**：刚验证过会员、下一次上游说"不知道"时要回
   `stale_positive`。Rust 侧把它做成进程级 `tokio::sync::Mutex<InMemoryVipHistory>`
   （`shared_history()`）—— 用 tokio 的锁是因为**要持锁跨 `await`**，std 的 guard 不是 `Send`，
   axum handler 直接编不过。

**刻意没搬**：`kugouVipCache` / `kugouProfileCache` 两层 TTL 缓存（2 分钟 / 5 分钟）。
它们只决定"打几趟"，不改任何字段；回放里每条用例都是全新模块实例，缓存本来就不参与。

**已知偏差**：JS 的 1.5s / 5s 两个计时器是"到点就收手"，Rust 侧用 `join_all` 等全部落地
（每条请求仍有 12s 上限）。慢网下 Rust 会多等几秒才放弃，不影响结论 —— 这一条写进了注释。

## 0.2 第六刀：窗口外壳 + 登录彩蛋（2026-12-06 11:55，代码已过全部闸门与 GUI 探针）

两个用户报的现场问题，根因都不是"某个功能没写"，而是**壳缺了三件事**：

| 现象 | 根因 | 修法 |
|---|---|---|
| 窗口外圈一圈白框 | ① 窗口没开 `transparent`，圆角外露出 WebView2 默认白底；② Tauri 2 在 Windows 上给**无边框**窗口开 `shadow(true)` 会画一条 **1px 白边**（`WindowBuilder::shadow` 的平台说明） | `decorations(false)` + `transparent(true)` + **`shadow(false)`**，全部对齐 Electron 版 `createWindowOnce` 的 `frame:false / transparent:true / backgroundColor:#00000000` |
| 「世界和平」彩蛋点进去只显示「再试一次」 | `getLoginEasterEggStatus` / `unlockLoginEasterEgg` / `resetLoginEasterEgg` 三个桥方法都是 `NOT_IMPLEMENTED` 桩，`submitLoginEasterEggWish()` 拿到 `{ok:false,reason}` 就落到 `egg_status_retry` 分支 | 新增 `crates/mineradio-core/src/login_easter_egg.rs`（照抄 gate 的读/校验/重置）+ `src-tauri/src/commands.rs` 三条 `#[tauri::command]` + `bridge/commands.js` 覆写 |

`decorations(false)` 之后系统标题栏没了，所以**必须**同时接上自绘标题栏那三颗按钮：
`window_minimize` / `window_toggle_fullscreen` / `window_close`（对应
`public/js/modules/10-shell/04-desktop-overlay-fullscreen.js` 里的 `data-window-action`）。
另在 `bridge/commands.js` 里给 `#desktop-titlebar` 补 `data-tauri-drag-region="deep"` ——
前端为 Electron 写的 `-webkit-app-region: drag` 在 WebView2 里不生效。

**彩蛋状态文件用 `login-easter-egg.dev.json`，不是正式版的 `login-easter-egg.json`**：
JS 版 `initialize()` 只要发现状态不齐就会**清空全部登录凭据**，让开发壳写坏那份状态
等于删用户凭据（2026-11-19 事故同款）。因此 `initialize_easter_egg_state()` 只补状态、
**不删任何凭据文件**，代价是「解锁动作不再具有清空登录态的效果」。等 P3 搬完凭据层再合并。

### ⚠️ 调试这条路上踩到的两个坑（都已解决，但下次别再踩）

#### 坑一：Tauri 2 的 ACL 默认拒绝**应用自己的命令**（最隐蔽的一条）

第一次跑 probe 时页面里 `window.desktopWindow` 根本没有 —— 不是脚本没注入，是
`initialization_script` 抛在**拼接后的整段脚本**上？不，是 invoke 被 ACL 挡了：

```
login_easter_egg_status not allowed. Plugin not found
→ login_easter_egg_status not allowed on window "main", URL: http://127.0.0.1:5xxxx/
   allowed on: [windows: "main", URL: local]
```

三件事必须同时做对，缺一条就是上面那两句错误之一：

1. **`src-tauri/build.rs` 里登记命令**：`tauri_build::try_build(Attributes::new()
   .app_manifest(AppManifest::new().commands(&["window_minimize", …])))` —— 不登记，
   `tauri-build` 就不会生成 `allow-<command-with-dashes>` 权限。
2. **`src-tauri/capabilities/default.json`** 里逐条引用 `allow-window-minimize` 等
   （`_` 全替换成 `-`）。
3. **capability 的 `remote.urls` 必须包含 `http://127.0.0.1:*/`** —— 默认 capability 只覆盖
   `URL: local`（tauri:// 自己的 origin），而我们的页面是 **HTTP 本地服务**，属于 remote。

> **对 P3 的意义**：以后每接一个 `#[tauri::command]`，都要在 build.rs 的 `commands(&[…])`
> 和 capabilities 里各补一行，否则命令永远调不通、而且报错说的是"Plugin not found"，
> 完全看不出是 ACL 干的。

#### 坑二：Chromium 沙箱在本机初始化失败（`--no-sandbox` 绕过）

`msedgewebview2.exe` 的 browser 进程一启动就崩：Crashpad 稳定复现
`SubCode=0x80000003 / ModuleName=msedge.dll / ModuleOffset=150284900 / ProcessType=browser`。
表现是 `builder.build()` 永远等不到环境回调 —— 窗口出现、内存卡在 25.3 MB、
**页面完全不加载**（`msedgewebview2` 进程数 0）。加 `--no-sandbox` 立刻恢复（webview 进程 7 个）。

已排除（全部实测，别再重复）：
- 与代码无关：**回到 P1 原版源码构建，一样崩**
- 与 profile 无关：把 `EBWebView` 整个移开重建、换 `data_directory` 到全新目录，一样崩
- 与调试参数无关：不带 `--remote-debugging-port`、不带任何 `additional_browser_args`，一样崩
- 与环境变量无关：`env -u http(s)_proxy -u NODE_OPTIONS …` 干净启动，一样崩
- 与调用方沙箱无关：`dangerouslyDisableSandbox` 直连桌面会话，一样崩
- 与路径/文件名无关：exe 复制到 `D:\Temp\mineradio-x.exe`，一样崩
- 与杀软无关：只有 Windows Defender，`Get-MpThreatDetection` 无记录
- 运行时版本未变：WebView2 Runtime `158.0.4370.61`（12-05 20:38 安装），11:07 / 11:23 两次启动都正常
- **不是** `--disable-features` 的 feature 名、不是 `WS_EX_NOREDIRECTIONBITMAP`、不是
  `shadow(true)`、也不是 `data_directory`

11:23（用户截图那次）到 11:36（第一次从 shell 启动）之间唯一发生的事是**反复
`taskkill /T /F` 结束调试实例**。重启机器大概率能让沙箱恢复；在那之前 `ztest/run-desktop.bat`
里设 `MINERADIO_WEBVIEW2_ARGS=--no-sandbox` 顶着（**重启后记得删那一行**）。

**代码本身已用 probe 验收过**：`npm run desktop:probe` **17/17 通过** —— 彩蛋走完
「重置 → 未解锁 → 错词被拒 → `世界和平` 解锁 → 已解锁 → 重置 → 未解锁」一整圈、
标题栏 `data-tauri-drag-region=deep`、`body` 背景 `rgba(0,0,0,0)`、
`#desktop-window-shell` 的 `clip-path: inset(0px round 20px)`、
**全屏后 `body.desktop-fullscreen` + `clip-path: none` + `border-radius: 0px` + 内尺寸 == 屏幕**、
`window_close` 之后进程真的退出。**唯一没被机器验的是"白框肉眼没了"** —— 那需要人看一眼。

## 0.1 现在就能跑起来测（2026-12-06 11:20 实测）

```bash
npm run desktop:build     # ~1m45s（增量 5s），出 E:\mr-target\debug\mineradio-desktop.exe
npm run desktop:run       # 双击 ztest\run-desktop.bat 等效
npm run desktop:smoke     # 启动 → 抓端口 → 打 7 条路由 → 温和关窗
npm run desktop:probe     # 走 WebView2 CDP，验桥接命令（彩蛋一整圈 + 窗口拖拽区 + 圆角）
```

`desktop:smoke` 实测 **0 失败**（9 条路由：版本 / 平台能力 / 登录态 / 410 下载 / 登录路由桩 /
搜索 3 首 → 歌词 1014 字符 → 播放地址非空 → 播客热门 5 条）。
其中 `/api/qq/login/cookie` 的期望是 `[501, 423]` 二选一 —— 它是 501 桩，但登录彩蛋锁着时
闸门先把它挡成 423（与 Electron 同一套门），两种都算"未接实现"。冒烟脚本的退出码只看
失败条数；"关窗后进程是否真退出"由 `desktop:probe` 断言（冒烟里那条只做提示：从测试宿主
起的 exe 挂在 job object 上，宿主一退子进程必被回收，测不出来）。
`desktop:probe` 实测 **17/17**（2026-12-06 12:30，见 §0.2 坑一、坑二）。

⚠️ 从 Git Bash / 工具里启动 exe 时**必须**带 `MINERADIO_WEBVIEW2_ARGS=--no-sandbox`
（本机 Chromium 沙箱坏着，见 §0.2）；`npm run desktop:probe` 与 `desktop:run` 已各自设好。

**能测**：网易云搜索 / 歌词 / 播放地址 / 专辑详情 / 歌单曲目 / 歌手详情 / 播客热门+详情+节目 /
登录态查询 / 手填 cookie 登录 / 扫码登录 / 登出 / 平台能力表 / 天气 IP 定位 / beatmap 缓存 / 更新检查。
**不能测**（当时口径）：其余 58 条 `/api`（501）；`desktopWindow` 的 116 个顶层方法（契约 130 项）里只接了 **8 个**
（`minimize` / `toggleFullscreen` / `close` / `getState` / `onStateChange` / 登录彩蛋三条），
其余返回 `NOT_IMPLEMENTED` ——
托盘、桌面歌词、壁纸、全局热键、本地音乐库这些宿主能力都还没有。

## 0.15 第十九刀：酷狗搜索 `/api/kugou/search`（2026-12-08 12:40，工作区，未提交）

QQ 搜完就轮到酷狗。这条比 QQ 简单得多：**一趟上游**，没有签名键序、没有并发；
难点在**分页对齐**和一层**按身份分的缓存**。

| 步骤 | 通道 | 关键点 |
|---|---|---|
| `kugouSearch` | `GET songsearch.kugou.com/song_search_v2` | 14 个查询参数，顺序即契约；`page = floor(offset/pagesize)+1` |
| `handleKugouSearch` | — | `skip = start % lim`：先回退到页边界取一页，**只有满页**才补第二页 |
| `kugouSearchCache` | — | 2 分钟 / 120 条，键是 `vip|<sha256(userid\ntoken\nmid\ndfid)>:小写关键词:lim:start` |

**三处不能「顺手统一」的不对称**：

1. **分页对齐**：上游只认整页，所以 `offset=5&limit=10` 会先取第 1 页丢掉前 5 条；
   第一页不满（`first.length < lim`）就直接 `slice(skip)`，**不补**第二页 ——
   否则翻到末尾时永远多打一次上游。
2. **缓存键里带身份**：换账号 / 换 `kg_mid` 就换命名空间（`vip_cache_key` 是
   `sha256(userid\ntoken\nmid\ndfid)`）。抄成「只按关键词」会把别人的结果喂给你。
3. **空关键词零请求**：`String(keywords).trim()` 之后为空就早退，连缓存都不查。

**回放钉的是请求序列**：`tests/kugou_search_recorded.rs` 逐条比 URL（参数顺序）/
方法 / 头（`Cookie` 永远在，空 cookie 也会拼出 `kg_mid=…; kg_dfid=-`）/ 歌曲表，
18 条 fixture 覆盖 `Singers` 数组与 `SingerName` 拆分两条映射路径、
`status !== 1` / `lists` 非数组 / HTTP 502 / 非 JSON 四条错路、满页与不满页两种分页、
三个 clamp（`limit 0→10`、`99→20`、`offset -7→0`），以及「同 key 连打两次只出网一次」。

### 🔴 `total: 0` 是上游边缘实例返回空，**与 TLS 栈无关**（18:50 复核，12:40 的判断已证伪）

`tests/kugou_search_live.rs`（`#[ignore]`）打真上游时常拿到
`{"status":1,"data":{"total":0,"lists":[]}}`。12:40 的结论是「被腾讯 KWS 按 TLS
ClientHello 指纹挡」，**18:50 用 `examples/tls_probe` 控制变量复核后不成立**。

原始观测（这部分仍然成立）：

| 客户端 | 结果 |
|---|---|
| Node `https.get`（OpenSSL） | 当时 `total: 480` / 4 首 |
| Python `ssl` 手写 GET（OpenSSL） | 当时 `total: 0` |
| reqwest + schannel | 当时 `total: 0` |

### 复核：把「后端」和「节点」两个变量分开

| 变量 | 观测（2026-12-08 18:40–19:00） |
|---|---|
| 后端 `system`（schannel）× 5 | `4,0,0,0,0` → **1/5 命中** |
| 后端 `rustls` × 5 | `0,0,0,0,0` → **0/5** |
| 固定 `120.233.110.105` × 3 | `480,0,0` |
| 固定 `120.233.110.154` / `.139` / `120.232.67.122` 各 × 3 | `0,0,0` |
| 冷却 30 秒再打（排除短时限流） | 仍 `0` |
| **Node `https.get` 同一 URL × 4** | `0,0,480,0` → **1/4** |

三点结论：

1. **不是 TLS 指纹**。schannel 与 rustls 的 ClientHello 差别极大，命中率却一样；
   更关键的是 **Node 自己也只有 1/4** —— 客户端换成谁都一样。
2. **不是请求头 / 编码 / 代理 / HTTP 版本**（12:40 排掉的这几项继续成立）。
3. 是**上游某个边缘入口（或其后端实例）返回空结果**：同一 IP 也会 `480,0,0`，
   说明是集群内部实例级的不稳定，Rust 侧无从控制。

**一个差点又踩进去的坑**：最初用 `ztest\cargo.bat run -- --url $u …` 传 URL 时，
URL 里的 `&` 被 cmd 当成命令分隔符，`tls_probe` 实际只收到 `…?keyword=七里香`，
而**只带 keyword 的请求每次都回 480** —— 差点得出「完整 URL 才被挡」的又一个错误结论。
给 `.bat` 传含 `&` 的参数要么走 exe 直调，要么落进文件。

**给后面的人**：不要在业务层为酷狗加 TLS 补丁，**也不要**为它去换 BoringSSL / 浏览器桥。
搜索拿到空结果是上游行为；探针已改成**最多 3 次尝试**（每次换新 cache，因为空结果会被
缓存 2 分钟）。

## 0.16 第二十刀：`mineradio-http` 的 TLS 栈可切换（2026-12-08，工作区）

起因是上面那个被证伪的怀疑，但这一层本身是独立成立的底座能力：**同一份业务代码能换
传输层**，且换的时候能被观测到。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-http/src/tls.rs`（新，462 行 + 7 条单测） | `TlsBackend`（`System` / `Rustls`）、`TlsVersion`、`TlsConfig`（版本区间 / 是否跳过证书校验 / `describe` / `from_env` / `apply_to`）、`ensure_rustls_provider` |
| `crates/mineradio-http/src/client.rs` | `HttpClient` 带 `TlsConfig`；缓存键从 `millis` 变成 `(millis, TlsConfig)`；新增 `with_tls` / `from_env` / `tls()`；+2 条单测 |
| `crates/mineradio-http/examples/tls_probe.rs`（新，155 行） | 手工诊断器：`--backend` / `--resolve` / `--header` / `--timeout-ms`，打印 `status` / `remote` / `body.total` |
| `Cargo.toml`（workspace） | `reqwest` 加 `rustls-no-provider`；新增 `rustls 0.23`（`ring`，不用 `aws-lc-rs` —— 后者要 cmake + NASM） |

**开关**（非法值报错，不静默回退 —— 「以为切了栈其实没切」是这里最贵的故障）：

```text
MINERADIO_TLS_BACKEND=system|rustls     # 默认 system
MINERADIO_TLS_MIN_VERSION=1.2|1.3
MINERADIO_TLS_MAX_VERSION=1.2|1.3
MINERADIO_TLS_ACCEPT_INVALID_CERTS=0|1  # 只给抓包/自签
```

**两条腿都是编译进来的**：`reqwest` 的 `tls_backend_native()` / `tls_backend_rustls()`
是运行时选择，不是 Cargo feature 二选一。`rustls-no-provider` 不带密码学实现，由
`tls.rs` 装一次 `ring` 的 `CryptoProvider`（`OnceLock`，重复调用不算失败）。

**为什么默认仍是 schannel**：已搬完的十几个平台全在它上面实测通过；换默认会动到
`test:ci` / 冒烟的全套基线，收益为零。

**没做的**：BoringSSL（`boring` crate）能做到 Chrome 式指纹伪装，但 `boring-sys` 要
cmake + NASM/Go，本机三个都没有。留的出口是 `TlsConfig::apply_to` 里加一个分支。

## 0.17 第二十一刀：网易云红心 `/api/song/like{,/check}`（2026-12-08 21:40，已提交 `968ac65`）

红心按钮一直是 501。这一刀把它接上，顺带把「登录判定必须先于参数校验」钉成测试。

| 上游 | URI | 加密 | 用在哪 |
|---|---|---|---|
| `like` | `/api/radio/like` | **weapi** | `/api/song/like` |
| `song_like_check` | `/api/song/like/check` | **eapi** | `check` 的首选 |
| `likelist` | `/api/song/like/get` | **eapi** | `check` 的兜底 |

三处照抄 JS 的地方：

1. **加密方式不统一**：`like.js` 写的是 `createOption(query, 'weapi')`，而
   `song_like_check.js` / `likelist.js` 只写 `createOption(query)` —— `APP_CONF.encrypt`
   是 `true`，后两条落在 **eapi**。跟 `/api/logout` 同一个坑（少个实参就换协议）。
2. **`check` 的两级兜底**：先把 id 列表（`JSON.stringify(ids.map(Number).filter(Boolean))`）
   喂给 `song_like_check`；只要一个都没答上来（抛错 / 空数组 / 空对象）就退到 `likelist`
   拉全表求交集。**首选的失败是吞掉的**（`catch { console.warn }`），兜底那趟才抛到路由 500。
3. **`like` 只认字面量 `"false"`**：`String(body.like != null ? body.like : (query.like || 'true')) !== 'false'`。
   所以布尔 `false` 与字符串 `"false"` 等价，而 `0` / `"False"` 都算「要红心」。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/netease_like.rs`（新，约 560 行 + 9 条单测） | 三个请求构造器、`parse_ids` / `ids_payload_json` / `like_flag`、`check_likes`（两级兜底）与 `like_song` |
| `crates/mineradio-core/tests/netease_like_recorded.rs`（新） | 17 条回放（14 条真跑 + 3 条「400 之前零出网」）：断言**调用序列**（种类 + `trackIds` / `uid` / `like`）与最终回包 |
| `scripts/record-netease-like.js`（新） | 切两条路由块 + `requireLogin`，三个上游换桩；`neteaselike:check` 守漂移 |
| `crates/mineradio-server/src/handlers.rs` | `require_netease_login`（401 前置，`Err` 装箱避免 `result_large_err`）、`ReqwestLikeIo`、两条路由；`/api/song/like` 进 POST 读体白名单 |
| `crates/mineradio-server/src/lib.rs` | 1 条路由测试：无 cookie 时两条路由都是 **401 且零出网**，且**登录判定在参数校验之前**（缺 id 也是 401，不是 400） |

⚠️ `ids.map(Number).filter(Boolean)` 会把 `0` 与非数字丢掉，但**回包里的 `ids` 仍是原始
字符串**（`["abc","0"]` → `trackIds` 是 `"[]"`，`liked` 里两个键都 `false`）—— 回放里专门有一条钉它。

## 0.18 第二十二刀：网易云「我的歌单」`/api/user/playlists`（2026-12-09 01:20，已提交 `294080f`）

左侧歌单栏一直是 501。这一条只有**一个**上游（`user_playlist` → `POST /weapi/user/playlist`），
但分出两条完全不同的路，而且两个分支的判断条件都是 falsy 陷阱。

| 分支 | 触发条件 | 行为 |
|---|---|---|
| 全量 | 三个参数都"假" | `offset=0` 起翻，每页 **200**、最多 **80** 页，按 id 去重，回 `{loggedIn, userId, playlists}` |
| 分页 | `requestedLimit \|\| requestedOffset \|\| has('paged')` | 只发一趟，回 `total` / `offset` / `limit` / `nextOffset` / `hasMore` + `partial: true` |

四个照抄 JS 的地方（每一个都能单独把行为改错）：

1. **未登录不是 401**：回 **200** + `{ loggedIn: false, playlists: [] }`。红心那两条是 401，
   两者守卫不同 —— 别顺手统一成 `require_netease_login`。
2. **`?offset=0` 走的是全量**：`requestedOffset` 是 `0`（falsy），既不用分页也不用它当偏移。
   同理 `?limit=0` 也是全量。回放里两条分别钉住。
3. **`?paged=`（空值）算分页**：判断用的是 `searchParams.has('paged')`，不是 `get()`。
4. **`parseInt(x || '0', 10) || 0` 是前缀解析**：`limit=12abc` → 12（→ 分页，limit=12）；
   `limit=abc` → `NaN` → 0（→ 全量）；`limit=-3` → 被 `Math.max(0, ·)` 夹成 0（→ 全量）；
   `limit=5000` → 分页那趟被 `Math.min(200, ·)` 夹到 200。

还有两处只有回放能兜住的**回包形状**：

- **没有 `id` 键的歌单**：`mapNeteasePlaylistMeta(pl, pl && pl.id)` 两边都是 `undefined`，
  `JSON.stringify` 会把整个 `id` 键**丢掉**（不是 `null`）。Rust 的
  `map_netease_playlist_meta` 照 `None` 会给 `id: null`，所以本模块的 `map_one` 补了一步
  `shift_remove("id")`。全量那条路到不了这个边界（去重按 `String(pl.id||'')` 先把无 id 的丢了），
  只有**分页**能走到 —— 回放用例专门走分页。
- **`pl === null`**：fallback 是 `null` 本身，`id: null` 反而**保留**。与上一条是相反形状，
  两条用例一左一右钉着。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/netease_user_playlists.rs`（新，约 640 行 + 9 条单测） | 请求构造、`requested_number`（`parseInt(x\|\|'0',10)\|\|0`）、`clamp_page_limit` / `clamp_page_offset`、`fetch_page` / `fetch_all`（三条 break 顺序即契约）、`map_one`（`undefined` vs `null`）、`handle_user_playlists` |
| `crates/mineradio-core/src/js.rs` | 新增 `js_parse_int`（前缀解析 + `NaN`）—— 这是唯一不能拿 `js_number` 顶替的语义 |
| `crates/mineradio-core/tests/netease_user_playlists_recorded.rs`（新） | 23 条回放：断言**出网趟数** + 每趟 `(uid, limit, offset)` + 最终回包（500 那条比错误文案）；另 1 条单测钉 URI / weapi / 四个 data 字段 |
| `scripts/record-netease-user-playlists.js`（新） | 切路由块 + **四个辅助函数原文**（`fetchAll…` / `fetchNeteaseUserPlaylistsPage` / `mergeUnique…` / `mapNeteasePlaylistMeta`）+ 两个常量，只把 `user_playlist` 换桩；`neteaseuserplaylists:check` 守漂移 |
| `crates/mineradio-server/src/handlers.rs` | `ReqwestUserPlaylistsIo`、`netease_user_playlists`（用 `login_info_for` 而不是 `require_netease_login`）；`/api/user/playlists` 进路由表 |
| `crates/mineradio-server/src/lib.rs` | 1 条路由测试：无 cookie 时 `plain` / `?limit&offset` / `?paged=` / `?limit=abc&offset=-5` 四种形态都是 **200 + 空列表** |

## 0.19 第二十三刀：建歌单 / 收藏单曲 `/api/playlist/create` + `/api/playlist/add-song`（2026-12-09 02:05，工作区，未提交）

两条写路由。真打一次就动用户账号，所以**回放是唯一的行为证据**：录制脚本不走「切原文再
手抄一遍」，而是直接 `require` 官方 API 包里的**真模块**，只把 `request` 换成按脚本应答的桩。

| 上游 | URI | 加密 | 谁在用 |
|---|---|---|---|
| `playlist_create` | `/api/playlist/create` | **weapi** | `/api/playlist/create` |
| `playlist_tracks` | `/api/playlist/manipulate/tracks` | **eapi** | `/api/playlist/add-song` 首选 |
| `playlist_track_add` | `/api/playlist/track/add` | **weapi** | `/api/playlist/add-song` 兜底 |

### 🔴 这一刀最值钱的一条：**`resolved` 不能事后用 `body.code` 反推**

`request.js` 的白名单 `SPECIAL_STATUS_CODES = [201,302,400,502,800,801,802,803]` 会把
`body.code` 抬成 200 并 **resolve**。而断网时 axios 的 `.catch` 构造的是
`{status:502, body:{code:502, msg}}` 然后 **reject** —— 它的 `code` 恰好就在白名单里。
第一版把应答折成 `{status, body, cookie}` 再用 `api_status` 事后判断，于是
「连不上」被判成「成功」，回放里 `create: 传输失败 → 500 空体` 立刻打红。
现在 `Answer` 直接把 `resolved` 与应答对象一起带着走。

其余五处照抄 JS（都在回放里钉住）：

1. **`playlist_tracks` 少一个 crypto 实参** → 落 eapi；另两条显式 weapi。eapi 那条的 UA
   也跟着变成 `UA_API_IPHONE`（`createOption` 的 `ua` 是空串），**别再塞 `UA_WEAPI_PC`**。
2. **`code === 512` 翻倍重试**：`[...tracks, ...tracks]`。512 不在白名单里，所以它是
   「reject 被模块自己接住」的那条路；**重试这一趟不接** —— 再失败就直接抛到路由 → 500 `{}`。
3. **成功时 `body` 是嵌套的**：`playlist_tracks` 把整个应答 `{status, body, cookie}` 又包了
   一层（`{status:200, body:{...res}}`），失败（非 512）那条回的是**扁平**的 `error.body`。
   两种形状都照抄，别拍平。
4. **`normalizeApiCode` = `body.code || body.body.code || payload.status || 0` 再 `Number()`**；
   取值失败是 `NaN`，`JSON.stringify(NaN)` 是 `null`（走 `json_number`）。
   `normalizeApiMessage` 的最终兜底是**空串**，`attempts[].message` 会照抄它。
5. **`success = code === 200 && !body.error`**：上游回 200 但带 `error` 也算失败、要走兜底。
   两趟都失败才是 409，`code === 401` 时回 401。

参数侧的两个 falsy 陷阱：`String(body.name || get('name') || '')` 后 `trim()`（全空白 = 400），
`body.privacy || get('privacy') || '0'`（`privacy: 0` 是 falsy → 落 query）。`readRequestBody`
的「JSON 解析失败退成表单体」也补了（`request_body.rs`），`/api/song/like` 目前还是只认 JSON
（**已知偏差**，见下方待办）。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/netease_playlist_edit.rs`（新，约 700 行 + 4 条单测） | `Answer`（`resolved` + `{status,body,cookie}`）、`api_status`（白名单只看 `body.code`）、`normalize_api_code` / `normalize_api_message`、三个请求构造器、`handle_playlist_create` / `handle_add_song` |
| `crates/mineradio-core/src/request_body.rs`（新，5 条单测） | `readRequestBody` 的等价物：空体 → `{}`、JSON 失败退表单、重复键后者覆盖、非对象 JSON 当空 |
| `crates/mineradio-core/tests/netease_playlist_edit_recorded.rs`（新） | 30 条回放：断言**出网序列**（URI / 加密 / data 的每个 fixture 键）+ 最终回包 + 「成功才作废索引」；另 2 条单测钉三条上游的 crypto 与 eapi 的 iPhone UA |
| `scripts/record-netease-playlist-edit.js`（新） | 路由块 + `requireLogin` / `normalizeApiCode` / `normalizeApiMessage` 原文，三条上游 `require` **真模块**，`__request` 复刻 `request.js` 的 resolve / reject（白名单那行从真源码里正则抠出来）；`playlistedit:check` 守漂移 |
| `crates/mineradio-server/src/handlers.rs` | `ReqwestPlaylistEditIo`、`netease_playlist_create` / `netease_playlist_add_song`（都过 `require_netease_login`）；成功后 `track_index_cache.invalidate(String(pid))`；两条路由进路由表 + POST 读体白名单 |
| `crates/mineradio-server/src/lib.rs` | 1 条路由测试：无 cookie 时 GET / POST / 带 pid&id 四种形态都是 **401 `LOGIN_REQUIRED`**（登录判定先于参数校验） |
| `crates/mineradio-core/src/lib.rs` | 注册两个新模块 |

## 0.20 第二十四刀：订阅 / 点赞 / 播客七条（2026-12-09 13:09，已提交 `c510df1`）

七条路由，两个模块。四条的形态是「`requireLogin` → 一条上游 → `{success, code, body}`」，
三条是播客的「`getLoginInfo` → 多路合并」。

| 上游 | URI | 加密 | 谁在用 |
|---|---|---|---|
| `album_sub` | `/api/album/sub` 或 `/api/album/unsub` | weapi | `album/subscribe` |
| `album_sublist` | `/api/album/sublist` | weapi | `album/subscribe/check` |
| `playlist_subscribe` | `/api/playlist/subscribe` 或 `…/unsubscribe` | **eapi** | `playlist/subscribe` |
| `comment_like` | `/api/v1/comment/like` 或 `…/unlike` | weapi | `song/comments/like` |
| `cloudsearch` (type 1009) | `/api/cloudsearch/pc` | **eapi** | `podcast/search` |
| `dj_sublist` / `user_audio` / `dj_paygift` | `/api/djradio/{get/subed,get/byuser,home/paygift/list}` | weapi | `podcast/my{,/items}` |
| `sati_resource_sub_list` / `record_recent_voice` | `/api/voice/sati/resource/sub/list`、`/api/play-record/voice/list` | **eapi** / weapi | `liked` 的首选与兜底 |

### 🔴 这一刀最值钱的一条：**失败回包没有 `error` 键**

`request.js` reject 出来的是 `{status, body, cookie}` —— **没有 `message`**。而七条路由的
`catch` 全都写 `sendJSON(res, { …, error: err.message }, 500)`，于是
`JSON.stringify({ error: undefined })` 把整个键丢掉，回包只剩 `{provider, success: false}`
或 `{items: []}`。第一版给 `error` 塞了个字符串，回放立刻打红。**别"顺手补"文案。**

### 其余七处照抄 JS

1. **`String(x) !== 'false'` 的假否定**：`subscribed` / `liked` 只在**真的是字符串 `'false'`**
   或布尔 `false` 时才算取消。`0` / `''` / `'no'` 全部**算订阅**（`String(0)` 是 `'0'`）。
2. **`body != null` 的宽松判空**：`undefined`（键不存在）与 `null` 都退到 query，再退到
   `'true'`。`body.subscribed = null` 与不传是同一件事。
3. **`playlist_subscribe` 取消那条也带 `X-antiCheatToken`**：`data.checkToken` 只在
   `t === 1` 时塞（值恒为 `APP_CONF.checkToken`），但 `query.checkToken = true` 是
   **无条件**执行的，于是两条的 eapi `header` 里都有那个头。回放钉住了这个不对称。
4. **`?cid=` 不是 `commentId`**：`comment_like` 的 query 只认 `commentId`，body 认
   `commentId` 与 `cid` 两个。写成 `?cid=` 直接 400。
5. **`threadId` 是字符串拼接**：`'R_SO_4_' + id`，不是数字运算；`commentId` 保留原值
   （数字 `33` 与字符串 `'33'` 是两个不同的 eapi 载荷）。
6. **`album/subscribe/check` 的翻页**：最多 8 页、`offset += rows.length`（不是 50）、
   退出条件是 `!body.hasMore || rows.length < 50`；`rows` 取
   `Array.isArray(body.data) ? body.data : (body.albums || [])` —— `albums` 不是数组时
   `forEach` 抛 TypeError，JS 侧就是 500。
7. **播客两套登录语义**：`my` 与 `my/items` **未登录是 200**（`my` 回三条空集合的 meta，
   `my/items` 回 `{loggedIn:false, items:[]}`），与订阅那四条相反。

### 播客三条的三处不对称

- **`my` 三路各自 `try/catch`**：`collect` / `created` / `liked` 一条挂掉只让它自己
  变空集合，整体仍 200、`loggedIn: true`。
- **`my/items` 没有那层兜底**：上游 reject 直接 500 `{items: []}`（**连 `loggedIn` 都没有**）。
- **`liked` 两级兜底都吞异常**：`sati` 失败换 `record_recent_voice`，再失败就给空 ——
  这一路永远不会让请求失败。而 `sati` 完全不吃 `limit` / `offset`（data 是空对象）。

### 两层 clamp 都在回放里

路由层 `max(6, min(30, parseInt(get('limit') || '18') || 18))` 在
`clamp_search_limit`；`fetchMyPodcastItems` 里 `max(8, min(60, Number(limit) || 30))` 在
`clamp_podcast_limit`。两层各有一组边界用例（`100 / 1 / abc / 12abc / 0`）——
`parseInt('12abc')` 是 **12**（前缀解析），这一条专门钉了。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/netease_subscribe.rs`（新，约 560 行） | 四个请求构造器 + 四个 `handle_*`；借 `netease_playlist_edit` 的 `api_status` / `normalize_api_code` |
| `crates/mineradio-core/src/netease_podcast_my.rs`（新，约 460 行） | 六个上游构造器 + 两层 clamp + `fetch_my_podcast_items` + 三个 `handle_*` |
| `crates/mineradio-core/tests/netease_subscribe_recorded.rs`（新） | 44 条回放 + 2 条构造器单测 |
| `crates/mineradio-core/tests/netease_podcast_recorded.rs`（新） | 28 条回放 + 2 条单测（clamp 链、六条上游的 crypto/URI） |
| `scripts/record-netease-subscribe.js` / `record-netease-podcast.js`（新） | 四条 / 六条上游 `require` **真模块**，只换 `request`；播客那五个映射函数从 `server.js` 切原文 |
| `crates/mineradio-server/src/handlers.rs` | 一个 `SubscribeIo` / `PodcastIo` 的转调 impl（复用 `ReqwestPlaylistEditIo`）+ 七个 handler + 七条路由 + 三条进 POST 读体白名单 |
| `crates/mineradio-server/src/lib.rs` | 2 条路由测试：订阅四条「未登录先 401、零出网」；播客三条「未登录 200、空关键词零出网」 |

### 网易云系剩下 4 条，各有硬障碍

| 路由 | 障碍 |
|---|---|
| `/api/podcast/dj-beatmap` | `dj_pipeline` 的 `analyze_intro` / `analyze_stream` **已移植且有回放**，但 Rust 侧**没有任何 mp3 解码依赖**（`grep mpg123\|symphonia\|minimp3` 全空），也缺 `AudioIo` / `DecoderProvider` 的生产实现。要新引解码 crate + 两个 Io —— 是独立一刀，不是接路由 |
| `/api/weather/radio` | `weather_radio.rs` 已有 `build_weather_mood` / `seed_queries` / `order_weather_songs` 等全部零件，缺的是 `fetchOpenMeteoWeather`（open-meteo 预报 + geocode 两条外部 HTTP + `WEATHER_DEFAULT_LOCATION` 兜底）与 `buildWeatherRadio` 的 33 行编排。外部 API 与「本地时区算 hour」两件事要一起解决 |
| `/api/cuefield/transition` | `planCuefieldTransitionFromCache` 未移植（只有 `cuefield_feedback.rs` 那 1616 行的记录/统计半边） |
| `/api/custom-source/resolve` | 自定义音源解析器整套未移植 |

## 0.21 第二十五刀：播客 DJ 解码运行时 `/api/podcast/dj-beatmap`（2026-12-09 13:56，已提交 `0970f16`）

上一刀把网易云系清到只剩 4 条时，`podcast/dj-beatmap` 的障碍写的是「Rust 侧没有任何 mp3
解码依赖」。这一刀补的就是那个运行时：**引 symphonia（纯 Rust，只开 `mp3` 一个 feature）**，
把它接进 `dj_pipeline` 已经验过回放的编排层。

| 上游 | 谁在用 | 加密 |
|---|---|---|
| 无（直接取音频 URL） | `/api/podcast/dj-beatmap` | — |

### 🔴 这一刀最值钱的发现：`MediaSourceStream` 读到 EOF 之后**不会恢复**

第一直觉是「用自己的可增长 `MediaSource` 包一层，反复 `next_packet()`」。实测**不行**：

```
一次性喂完：packets=300 samples=345600   ← 300 帧 × 1152，正确
按 1KB 分块：packets=180 samples=207360   ← 少了 40%
```

`symphonia-core` 的 `MediaSourceStream` 一旦读到 EOF 就把 `end of stream` 记在内部状态里，
之后 source 再长出新数据它也不读了。而 `FormatReader` 接口不暴露「回退到上一个包末尾」，
所以「增量喂流」这条路在 symphonia 上走不通。

现在改成**自己做帧边界**：解析 4 字节帧头算帧长 → 把完整帧交给 `MpaDecoder::decode`。

```
一次性喂完：packets=300 samples=345600
自切帧分块：packets=299 samples=344448   ← 差额是最后不足一帧的尾巴，符合预期
```

四个必须照抄的细节：

1. **复用同一个 `MpaDecoder`**。MP3 有 bit reservoir（`main_data_begin` 引用前几帧的主数据），
   每帧新建解码器会让每帧的第一 granule 解成噪声。切帧可以自己做，解码器状态不能自己管。
2. **跨块时不能再做「首帧校验下一帧」**。第一版每块都校验，于是「块末尾正好是完整帧 + 半帧」
   时永远校验不过，`pending` 再也不前进（回放里 `chunked_decoding_matches_single_shot`
   少一帧、`half_frames_are_released_once_completed` 直接卡死）。现在用一个 `synced`
   标志：只有**第一次**同步要校验下一帧，之后按帧长顺序推进。
3. **ID3v2 要跳过**（播客流常见），长度是 syncsafe 的，`flag bit 4` 时再加 10 字节 footer。
4. **同步不上时截断 buffer**。上游回一页 HTML 时不能让 `pending` 无限涨 —— 超过 64 KiB
   就只留尾巴 2 KiB。

### `AudioIo` 从「无 Send 约束」改成 `impl Future + Send`

`dj_pipeline` 原来的注释写着「不加 `Send` 约束，这几条编排函数本身就在单线程的 axum handler
里 await」—— 那句话是错的：axum 0.8 要求 handler 的 future `Send`，而泛型函数里
`I::fetch(..).await` 的 `Send` 性无法从 `async fn` 的 RPITIT 推出来（`trait X { async fn f() }`
的 future 对编译期来说不一定 Send）。

改动四处：

- `AudioIo` 的两个方法显式写 `-> impl Future<Output = …> + Send`（实现方用 `async fn` 仍然可以，
  编译器会替你验 `Send`）；
- `MpegDecoder: Send`（symphonia 的 `Decoder` 本来就是 `Send + Sync`）；
- 五个泛型函数加 `I: AudioIo + Sync`、`P: DecoderProvider + Sync`；
- `analyze_stream` 的 `warn: &mut (dyn FnMut(&str) + Send)`，`PipelineAnalyzer` 的 `W: Fn(&str) + Sync`。

连带把回放桩里的 `Cell` / `RefCell` 换成 `AtomicUsize` / `Mutex`（`Cell` 不是 `Sync`，
换之前回放测试根本编译不过 —— 这正好说明约束是真的在起作用）。

### server 侧：整段进内存，与 `/api/audio` 同一笔账

JS 是 `resp.body.getReader()` 流式喂解码器；`HttpClient` 现在只有 `request_bytes`，
所以整份音频会一次性进内存再按 64 KiB 切块。一首 2 小时 128 kbps 的播客约 **115 MB** ——
和 `/api/audio` 那条整段缓冲是同一类问题，流式改造留到 P4 的音频链路专项。

三个照抄 JS 的点：HEAD 只取 `content-length`（失败 / 没这个头 / 不是数字都静默回落）；
两条取流分支恒带 `Referer: https://music.163.com/`；`has_body` 只在 204/205 时为假
（200 + 0 字节仍然算「有流」，JS 走完 while 循环就结束）。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/dj_decoder.rs`（新，约 470 行 + 12 条单测） | `parse_frame_header`（MPEG1/2/2.5 × Layer I/II/III 的比特率表与帧长公式）、`id3v2_length`、`split_frames`、`MpaStreamDecoder`、`SymphoniaDecoders` |
| `crates/mineradio-core/src/dj_pipeline.rs` | `MpegDecoder: Send`、`AudioIo` 改 `impl Future + Send`、五个泛型函数加 `Sync`、`warn` 加 `Send`；测试桩同步 |
| `crates/mineradio-core/src/dj_worker.rs` | `PipelineAnalyzer` 的 `I`/`P`/`W` 加 `Sync` |
| `crates/mineradio-core/tests/dj_decoder_pipeline.rs`（新） | 2 条端到端：真解码器 + 假 HTTP，验 `decodedSamples = 帧数×1152`、`sampleRate` 44100 / `effectiveSampleRate` 11025、intro 路径不带 Range、`limitSec` 掐断生效 |
| `crates/mineradio-core/tests/dj_pipeline_recorded.rs` | 回放桩的 `Cell`/`RefCell` → `AtomicUsize`/`Mutex`（`Sync` 要求） |
| `crates/mineradio-server/src/handlers.rs` | `ReqwestAudioIo`（HEAD / GET + Range + Referer，5 分钟预算）、`query_number`、`podcast_dj_beatmap`、路由表一行 |
| `crates/mineradio-server/src/lib.rs` | 1 条路由测试：5 种非法 url 全 400 `{error}` 且零出网；合法但连不上 `127.0.0.1:1` 回 500 `{ok:false}` |
| `crates/mineradio-core/Cargo.toml` + `Cargo.lock` | `symphonia = { version = "0.5", default-features = false, features = ["mp3"] }`（默认特性会拖 aac/flac/isomp4 一大票） |

### 剩下 2 条（都不属于网易云）

| 路由 | 归属 | 障碍 |
|---|---|---|
| `/api/cuefield/transition` | DJ 跨歌过渡规划 | `planCuefieldTransitionFromCache` 未移植。依赖整个 `cuefield/` 库（**6683 行 JS**，20 个模块）：`section-candidates`(346) / `cue-profile`(218) / `structure-map`(307) / `lrc-anchors`(131) / `lyric-link`(106) / `bridge-planner`(202) / `transition-artifact`(196) / `planner-contracts`(81) / `adapter-mineradio`(186) / `transition-window-planner`(**1352**) + `recipe-planner`(**1287**) + `mineradio-bridge`(717)。只有 `feedback-log`(466) 那半边已搬（`cuefield_feedback.rs`，1616 行） |
| `/api/custom-source/resolve` | 自定义音源自定义脚本宿主 | `desktop/custom-source/` 整套未移植（1572 行：`runtime`(590) / `manager`(334) / `store`(265) / `protocol`(135) / `runtime-preload`(147) / `music-info`(75) / `redact`(26)）。**它不是一条网易云上游**，而是一个「用户脚本 + 沙箱宿主」子系统：路由只做转发，宿主在 Electron 主进程里用 `node:vm` + 独立进程跑用户脚本。Tauri 侧要先决定脚本宿主怎么承载（`rusty_v8` / 子进程 Node / 禁用），才谈得上接线 |

## 0.22 第二十六刀：天气电台 `/api/weather/radio`（2026-12-09 14:5x，已提交 `ad66271`）

网易云系的最后一条**能闭环的**路由。零件（情绪合成 / 种子查询 / 打分排序）早就在
`weather_radio.rs` 里并由 247 条回放钉着；这一刀补的是两条外部 HTTP 与装配。

| 上游 | 谁在用 | 加密 |
|---|---|---|
| `api.open-meteo.com/v1/forecast` | `/api/weather/radio` | — |
| `geocoding-api.open-meteo.com/v1/search` | 同上（无坐标时） | — |
| 网易云 `cloudsearch` | 同上（4 + 2 条关键词各搜 6 首） | 明文 `api` 通道 |

### 🔴 这一刀最值钱的发现：`Number(null)` 是 `0`，会把「没数据」判成「冰点」

第一版直接拿「输出用的 weather 对象」去调 `build_weather_mood`，结果**缺
`apparent_temperature` 的天气被判成 `snow`**（单测当场打红：期望 `cloudy` 实得 `snow`）。

原因链：JS 内存里 `weather.apparentTemperature = Number(undefined)` 是 **`NaN`**，
`is_finite` 为假 → `feels` 回落到 `temperature`；而 `JSON.stringify` 之后 `NaN` 变
**`null`**，`Number(null)` 是 **`0`** → `feels = 0` → 命中 `feels <= 3.0` 的 `snow` 分支。

所以 mood 的输入必须是**内存态视图**：`weatherCode` / `temperature` /
`apparentTemperature` / `cloudCover` / `windGusts` / `isDay` 为 `null` 时要**删键**
（缺键的 `Number` 才是 NaN）。见 `mood_input()`。`humidity` / `windSpeed` 不用删 ——
它们走 `Number(x) || 0`，NaN 与 null 都落 0。

另有一条同源分歧：`open_meteo_weather_label` 对 `Number(undefined)` 应得「天气」兜底，
对 `Number(null)` 应得「晴」。第一版用 `Value::Null` 顶替缺键，label 也跟着错了。

### 五个照抄 JS 的细节

1. **`clampNumber` 的 fallback 是 `NaN`**：`Number('')` 是 `0`，但它先判 `value === ''`
   就返回 fallback —— 于是「空串坐标」= 没坐标（走 geocode）。而 `' '` 不等于 `''`，
   它**真的**会落成 `latitude=0`（单测钉着）。
2. **`lat` / `lon` 缺失在 `params` 里是 `null`，不是 `''`**。`clampNumber` 对两者都给 NaN，
   但路由回放能看出形状差别，所以 `weather_radio_params` 显式分开（单测钉着）。
3. **`String(location.latitude)` 拼 URL**：缺键时 JS 得 `"undefined"`，不是 `"null"`。
   `string_or_undefined` 专门区分这两种。
4. **JSON 里 `undefined` 整键消失**：geocode 成功分支的 `latitude` / `longitude` /
   `admin1` 是「有才插」，不是「插 null」。
5. **`body.timezone || location.timezone || ''`** 按 truthy 短路，空串要继续往后落。

### 本地时区：`GetLocalTime` 的一次 FFI

`buildWeatherMood(weather)` 用的是 **`new Date().getHours()`（本机时区）**，不是目标城市的。
为一个整数引 `chrono`（连带 `iana-time-zone`）不划算，所以 `system_local_hour()` 在
Windows 上直接 `#[link(name = "kernel32")] extern "system" { fn GetLocalTime(...) }`
（`SYSTEMTIME` 16 字节全 `u16`，`repr(C)` 布局一致）。非 Windows 给 UTC 小时并在注释里
写明「能编译、语义不精确」—— 本项目当前只发 Windows。

`local_hour` 是**注入参数**而不是函数内取，所以回放的 15 条用例能把「夜里 22 点 → night
前缀」这类分支也钉住。

### `WeatherSearchIo`：把 `handleSearch` 折成端口

`build_weather_radio` 缺一不可地要搜网易云，但 `SearchIo::send` 是 `async fn in trait`，
泛型化后推不出 `Send`（axum handler 的 future 必须 Send，与 §0.21 的 `AudioIo` 同一个坑）。
所以另开一个**只声明搜索意图**的端口：

```rust
trait WeatherSearchIo {
    fn search(&self, keywords: &str, limit: i64) -> impl Future<Output = …> + Send;
}
```

server 侧 `ReqwestWeatherSearchIo` 内部转调 `search_with_status`（顺带白拿封面回填），
失败折成 `Err` —— `join_all` 之后 `into_iter().flatten()` 就是 `Promise.allSettled` 的
「失败的整条丢掉」。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/weather_open_meteo.rs`（新，约 800 行 + 6 条单测） | `default_location` / `clamp_number` / `OpenMeteoIo` / `WeatherSearchIo` / `resolve_open_meteo_location` / `fetch_open_meteo_weather`（含 `mood_input`）/ `build_weather_radio` / `weather_radio_searches` / `weather_radio_more_searches` / `finish_weather_radio` / `weather_radio_failure` / `system_local_hour` |
| `crates/mineradio-core/tests/weather_open_meteo_recorded.rs`（新） | 15 条回放（11 条 `weather` + 4 条 `radio`），逐条比对上游 URL、错误文案、完整输出、**搜索调用序列** |
| `crates/mineradio-core/tests/fixtures/weather-open-meteo-cases.jsonl`（新，15 条） | 录制产物 |
| `scripts/record-weather-open-meteo.js`（新） | 从 `server.js` 切 16 个函数原文，`requestJson` / `handleSearch` 换成本地桩；`Date.now` 与 `getHours` 都钉死 |
| `crates/mineradio-server/src/handlers.rs` | `weather_radio` / `weather_radio_params`（`pub(crate)`）/ `ReqwestOpenMeteoIo` / `ReqwestWeatherSearchIo` + 路由表一行 |
| `crates/mineradio-server/src/lib.rs` | 1 条单测：`weather_radio_params` 的 `null` vs `''`、`city`→`q` 回落（**不起服务** —— 起了就会真出网等满 10s 超时） |
| `package.json` + `.github/workflows/ci.yml` | `weatherradio:check` 进 CI（一致性脚本 64 → **65**） |

## 0.23 第二十七刀：网易云评论 `/api/song/comments`（2026-12-09 15:5x，已提交（本笔，SHA 见 `git log`））

> ⚠️ **上一刀末尾那句「网易云系已清零」是错的**。核对 `api_routes.rs` 与 `handlers.rs` 的
> 差集时才发现漏了 `/api/song/comments` —— 它一直躺在「剩下 56 条」里，但没人把它算回
> 网易云（因为它不在 §0.21 那张「剩下 3 条」表的视野里）。这一刀补上，才是真的清零。
> 教训：**「剩几条」要用差集算，不要靠肉眼维护的那张表**（一次性脚本见
> `ztest/.route-audit.js` 的形态：`api_routes.rs` 的 path 集合 − `handlers.rs` 里出现的字符串）。

一条路由两种方法，语义完全不同：

| 方法 | 登录 | 上游 | URI | 加密 |
|---|---|---|---|---|
| GET | **否** | `comment_music` | `/api/v1/resource/comments/R_SO_4_<id>` | weapi |
| POST | **是** | `comment` | `/api/resource/comments/add` 或 `/reply` | weapi |

### 六个照抄 JS 的点

1. **`id` 优先取 body**：`requestBody.id || url.searchParams.get('id')`。GET 时
   `requestBody` 是 `{}`，所以只看 query。
2. **读取的 `limit` 下限是 6**（不是 1）：`Math.max(6, Math.min(50, parseInt(...) || 20))`。
   写成 1..50 会让 `?limit=1` 得到 6 首 —— 前端「加载更多」的步长错位。
3. **`hot` 只在 `offset === 0` 且 `hotComments` 为真时成立**，此时**整份列表换成
   `hotComments`**（不是拼接）。
4. **`.filter(c => c.content)`**：空内容整条丢掉，但它已经过了 `map`。
5. **POST 的 `t` 是 `replyTo ? 2 : 1`** → `reply` / `add`；`comment.js` 里 `0 → delete`
   的分支本路由永远走不到。
6. **`timestamp: Date.now()` 传了但没用** —— 两个模块与 `createOption` 都不读它。
   所以这一层不接时间参数（抄的是结果，不是调用形状）。

### 🔴 业务码非 200 时 `request.js` 会 reject，不是 resolve

这条把「`send` 返回 `Ok` 就继续」的直觉打掉了：`comment` 上游回 `{code: 250}`（限流）时，
`request.js` 的 `status = Number(body.code || httpStatus)` 算出 250，落在 `(100,600)` 内
且不在 `SPECIAL_STATUS_CODES` 白名单 → **throw**，于是路由 `catch` → 500 `{comments: []}`。

第一版只看 `send` 的 `Ok/Err`，把 code 250 当成 200 + `created:false`，回放当场打红
（期望 500 实得 200）。现在两条分支都先过 `api_status(&response) != 200` 的闸。

### 登录策略是「GET 开、POST 关」，不是在 handler 里判

`requireLogin(res)` 在 JS 里只包了 POST 分支。Rust 侧照抄这个分工，并且**GET 不能走**
`require_netease_login` —— 那条为了判登录会再出一次网（`user/account`），而 JS 的 GET
根本没过这一步。GET 直接 `read_cookie(state)`。

路由表测试因此钉住两条相反的顺序：GET 缺 id 是 **400**、POST 缺 id 是 **401**（登录在前）。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/netease_song_comments.rs`（新，约 470 行 + 3 条单测） | `CommentIo` / 两个上游构造器 / `clamp_comments_limit`（下限 6）/ `clamp_comments_offset` / `map_comment` / `handle_song_comments`（GET/POST 分流） |
| `crates/mineradio-core/tests/netease_song_comments_recorded.rs`（新） | 15 条回放：比对上游 URI / 加密 / 明文 data、回包状态码与 body；未登录的 POST 断言「零出网」 |
| `crates/mineradio-core/tests/fixtures/netease-song-comments-cases.jsonl`（新，15 条） | 录制产物 |
| `scripts/record-netease-song-comments.js`（新） | 切 `/api/song/comments` 路由块原文 + `requireLogin` / `normalizeApiCode`；`comment` / `comment_music` 直接 require 官方模块 |
| `crates/mineradio-server/src/handlers.rs` | `netease_song_comments` / `CommentIo` impl（转调 `ReqwestPlaylistEditIo`）+ 路由表一行 + POST 读体白名单 |
| `crates/mineradio-server/src/lib.rs` | 1 条路由测试（GET 缺 id → 400 零出网；POST 无 cookie → 401）；**三条把 `/api/song/comments` 当「501 样本」的旧测试换成 `/api/kugou/lyric`** |
| `package.json` + `.github/workflows/ci.yml` | `songcomments:check` 进 CI（一致性脚本 65 → **66**） |

## 0.24 第五十八刀：汽水「我的歌单 + 歌单详情」两读（2026-12-09 23:5x，已提交 `3e5d66c`）

两条路由从 501 变成真编排：`/api/qishui/user/playlists`、`/api/qishui/playlist/tracks`。
走的是**网页会话**（cookie 里有 `sessionid` 等）那条线，打 `api.qishui.com/luna/pc/*`，
**不需要 a_bogus**（那是登录 / 浏览器桥才要的签名）；`track_v2` 那类原生签名接口不在本刀范围。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/qishui_library.rs`（新，~1,180 行） | `QishuiLibraryIo` trait（`request_json`）+ `handle_user_playlists` / `handle_playlist_tracks` + 90 秒 library / 歌单缓存 + cursor 续页（最多 12 个、10 分钟）+ 4 条单测 |
| `crates/mineradio-core/tests/qishui_library_recorded.rs`（新） | 6 条回放：请求序列（URL / header 顺序 / cookie 归一）+ 最终应答；`upstreams` 按顺序消费 |
| `scripts/record-qishui-library.js`（新，~330 行） | patch `https.request` + 固定时钟 / 随机数；6 个用例：web-library、401 会话失效、collection 500 局部失败、detail 一页、liked 虚拟歌单、未知歌单 |
| `crates/mineradio-core/tests/fixtures/qishui-library-cases.jsonl`（新，6 条） | 每行带 `status`（`getQishuiStatus` 原样）与 `upstreams` |
| `crates/mineradio-server/src/handlers.rs` | `ReqwestQishuiLibraryIo`（HTTP 状态折成 `HTTP <status>`）+ 两个 handler + 分发两条臂 |
| `crates/mineradio-server/src/lib.rs` | 1 条路由测试：无 cookie 时两条路由都 200 空壳（不起网络） |
| `package.json` + `.github/workflows/ci.yml` | `qishuilibrary:record` / `qishuilibrary:check` 进 CI（74 个 `*:check`） |

两处如实记录的偏差：①旧 token-only 推荐流分支没搬（只回 `QISHUI_TOKEN_REQUIRED` / `QISHUI_FEED_UNAVAILABLE`，
不伪造数据）；②cache 是值不是 Promise，并发可能多打一次上游（对结果无影响）。

本刀踩到的坑：
- **JS 的 `qishuiSessionFailure` 会覆盖 `capabilities.feedSongTab = status.tokenConfigured`**，
  漏掉这一行回放立刻红（其余四个能力字段都直接置 false）。
- **`JSON.stringify(3)` 是 `3` 不是 `3.0`**：`total/offset/limit/nextOffset` 这类整数值要在收口时
  从 `f64` 落成整数，否则回放全红（已有先例，见 §0 的 `qishui_number_json`）。
- **`Number(opts.limit) || 50`**：路由只在 `limit || offset` 非零时才传 opts，handler 里 0 要回落 50。
- **无 cookie 时不能碰网络**：没有 `webSession` 的分支是纯本地拼装，测试里 `http: None`
  也应回 200（把 `client` 做成 `Option`，缺 TLS 只在真要发请求时报错）。
- 录制器的 `status` 含 `tokenFile` / `signatureBridge` 机器字段，**原样当输入**，
  不要试图在 Rust 侧重算；重算就必然和录制机器绑死。

## 0.25 第六十刀：Spotify Web API 14 条（2026-12-10 12:5x，已提交 `45ad8bd`）

把 Spotify 除客户机通道外的 14 条路由从 501 变成真编排：
`/api/spotify/{search,recommendations,user/playlists,playlist/tracks,album/detail,lyric,song/url,
song/like,song/like/check,album/like,album/like/check,playlist/{add-song,collect,create}}`。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/spotify_extra.rs`（新，1,268 行） | `SpotifyWebIo` / `SpotifyContext` + 14 个 handler + 30 秒搜索缓存 + liked/专辑/歌单三套降级形状 |
| `crates/mineradio-server/src/spotify_web.rs`（新，263 行） | `SpotifyWebApi`：令牌读写 + 401 刷新 + 429 限流折成 `SPOTIFY_RATE_LIMITED` |
| `crates/mineradio-core/tests/spotify_extra_recorded.rs`（新） | 14 条回放：请求序列 + 最终应答；未登录 / 缺 scope / 上游 500 三个分支 |
| `scripts/record-spotify-extra.js`（新）+ `fixtures/spotify-extra-cases.jsonl`（14 条） | 录制时把 `withSpotifyPartner` 打成失败，强制走 Web API 兜底分支 |
| `crates/mineradio-server/src/handlers.rs` | `ReqwestSpotifyWebIo` + 14 个 handler（路由层 clamp）+ 分发 14 臂 + body 白名单 5 条 |
| `crates/mineradio-server/src/lib.rs` | 契约测试：无令牌时 14 条全走本地降级，写操作 403 / 方法守卫 405 |
| `package.json` + `.github/workflows/ci.yml` | `spotifyextra:record` / `spotifyextra:check` 进 CI（76 个 `*:check`） |

三处如实记录的偏差：①**pathfinder（partner）通道没接**，搜索/歌单/收藏都走官方 Web API；
②**歌词走 spclient**（`pathfinder` 里的 `lyrics`），这一刀没接，固定回空歌词；
③**播放直链固定 metadata-only**（Spotify Web API 不提供可播放音频），不伪造换源结果。

本刀踩到的坑：
- **scope 要看已存令牌，不是 `status.scopes`**：状态接口在未登录时用默认全量 scope 兜底，
  拿它判 `has_scope` 会把 403 误放行成 401（实测：写喜欢返回 `SPOTIFY_AUTH_REQUIRED` 而非
  `SPOTIFY_WRITE_SCOPE_REQUIRED`）。
- **`json!` 里不能塞含 `let` 的块表达式**：先算好局部变量再进宏，否则编译期报
  `expected value`（本刀三处）。
- **有方法守卫的写路由 405 体是路由级契约**：`PUT /api/spotify/playlist/add-song` 要回
  `{"provider":"spotify","success":false,"error":"METHOD_NOT_ALLOWED"}`，不是通用 405。
- **缺 id 的写操作是 500 不是 400**：`SPOTIFY_ITEM_ID_REQUIRED` 由 handler 抛，
  与 JS 的 `throw new Error` 保持一致。

## 0.26 第七刀（第六十一刀）：Spotify 客户机 10 条 CDP 路由（2026-12-10，已提交 `a109006`）

把最后一块 501 里的 Spotify 客户机通道接成真 handler：
`/api/spotify/client/{cdp-status,command,launch,media-key,minimize,play-track,player,probe,state,uia}`。
状态机的「怎么读、怎么控、怎么点播」此前已经搬进 core（`spotify_cdp_session.rs`
1,039 行 + `spotify_cdp.rs` 表达式层），这一刀补的是**传输层与接线**。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/Cargo.toml` | `tokio-tungstenite = "0.24"`（`rustls-tls-webpki-roots`，不引 OpenSSL）+ `futures-util/sink` + `tokio` 的 `net`/`io-util` |
| `crates/mineradio-core/src/spotify_ws.rs`（新，631 行） | `WsCdpTransport`：`TcpStream` 手写 `GET /json/list?t=` 解析 page 列表（优先 `open.spotify.com` 的 `webSocketDebuggerUrl`）→ `tokio_tungstenite::client_async`；`WsCdpSession` 收帧循环按 `id` 匹配、忽略事件、分片聚合、ping/pong/close 收尾；`evaluate` 走 `Runtime.evaluate{returnByValue,awaitPromise}` 且结果像 JSON 就解析。`SystemCdpHost`：`std::time` 毫秒 + 单调计数拼 32 位 hex nonce + `tokio::time::sleep`；log 走 `eprintln!` 一次（无 logger 可注入）。6 条单测用本机假 CDP（先回 `/json/list` 再回 evaluate），不出网 |
| `crates/mineradio-core/src/lib.rs` | `pub mod spotify_ws;` |
| `crates/mineradio-server/src/lib.rs` | `AppState` 加 `spotify_cdp: Arc<std::sync::Mutex<SpotifyCdp>>`（进程内单例，与 JS 的模块级 `spotifyCdp` 对应）+ 10 条降级契约测试 |
| `crates/mineradio-server/src/handlers.rs` | 10 个 handler + 分发 10 臂 + `spotify_cdp_call`（见下） |

**关键设计**：`SpotifyCdp` 内部是 `Cell`/`RefCell`（与 JS 的单线程语义一致）→ `!Sync`，
任何 `&self` 的 async 方法返回的 future 都 **不是 `Send`**，不能跨 axum handler 的
`.await`（强行用 `tokio::sync::Mutex` 只会得到 `Handler is not satisfied` 编译错）。
所以一次 CDP 操作整体进 `spawn_blocking`：闭包里新建 current-thread runtime、
`block_on` 那个 `!Send` future，外层只看到 `Send` 的 join handle。`cdp-status` 是同步
方法，不需要过这一层。

**如实降级**（不是 501、不伪造「能控」）：`state`/`command`/`play-track` 过状态机，
没客户端时 `{ok:false, error:"SPOTIFY_CDP_…"}`；`play-track` 缺 title/uri 是唯一一条
400（`SPOTIFY_CDP_NO_TITLE`）；`cdp-status` 报会话对象本身（`ok:true` + `port`）；
六条 Electron 窗口 / UIA 路由（`probe`/`launch`/`player`/`uia`/`media-key`/`minimize`）
按 JS catch 分支回 `{ok:false,error:"CDP_UNAVAILABLE"}`。

三处偏差：①**窗口 / UIA / 启动客户端没有搬**（`desktop/spotify-client-probe.js` 走
PowerShell + user32，属于 Tauri 侧后续的窗口层），如实报不可用；②`MINERADIO_SPOTIFY_CDP_PORT`
环境变量未接，初始端口固定 9222；③**本刀没有录制 fixture**：JS 侧没有可在 Node 里
替换的 transport（`ws` 是真连接），桩不出确定性输入，改为「无客户端降级」契约测试。

## 0.27 第六十二刀：Spotify 设置诊断 `/api/spotify/setup/diagnostics`（2026-12-10，本刀）

把「Spotify 播放设置」页的诊断接口从 501 接成真 handler：七项检查
（`client`/`redirect`/`token`/`profile`/`scopes`/`library`/`playlists`）+ 429 冷却早退。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/spotify_diagnostics.rs`（新，514 行） | `handle_setup_diagnostics`：无 token 只做三项本地检查（OAuth 配置 / 回环重定向 / 令牌存在性）；有 token 时再打 `/v1/me`、`/v1/me/tracks?limit=1`、`/v1/me/playlists?limit=1` 三探针，失败把 `error.details()` 并入 check。`DiagnosticsGate` 负责 429 冷却早退（`checks:[]`、`ready:false`、`retryAfterSeconds`）。2 条单测 |
| `crates/mineradio-server/src/spotify_web.rs` | 进程内 429 记录（`OnceLock<Mutex<RateLimitState>>`）+ `rate_limit_snapshot`；`request()` 收到 429 时落一条，诊断接口读它 |
| `crates/mineradio-server/src/handlers.rs` | `spotify_setup_diagnostics` + 分发一条臂 |
| `crates/mineradio-server/src/lib.rs` | 契约测试 `spotify_setup_diagnostics_reports_local_checks_without_token`（七项 id 顺序、`channel:"web-api"`、`rateLimited:false`、POST 也 200） |

**与 JS 的偏差**：① partner 通道恒报 `web-api`（partner 未接，与第六十刀一致）；
② 429 冷却时间从「最近一次 429 响应头」推得，进程重启后清零；③ 探针的 `market` 用存档值
（与 JS 一致）。

## 0.28 第六十三刀：自定义音源解析转发 `/api/custom-source/resolve`（2026-12-10，本刀）

JS 里这条路由只做转发：真正的脚本宿主在 Electron 主进程（`CustomSourceManager`），
`server.js` 通过模块级 `customSourceResolver` 转达；浏览器直接访问（没有注入）时回
`{active:false,handled:false}`。这一刀照同一形状搬到 Rust。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-server/src/custom_source.rs`（新，150 行） | `CustomSourceResolver` trait（boxed future，可进 `dyn`）· 进程级注入点 `set_custom_source_resolver`（对应 JS 模块级变量）· `quality_value` 直译 `String(body?.quality \|\| 'hires')`（假值落 hires、数字转字符串、数组 join、对象 `[object Object]`）· 2 条单测 |
| `crates/mineradio-server/src/handlers.rs` | `custom_source_resolve`（读体 → 取 `song`/`quality` → 转发；未注入回 inactive；错误 502）· 分发一臂 · body 白名单加 POST |
| `crates/mineradio-server/src/lib.rs` | `pub use` 注入点与 trait；契约测试 `custom_source_route_forwards_to_the_injected_resolver`（GET 405 / 未注入 inactive / 注入后透传 song+quality / 抛错 502 且体逐字一致） |

**与 JS 的偏差**：① 请求中断（前端 abort）没有往下传——axum 侧拿不到可靠的
「客户端断开」信号，解析会跑完再丢弃应答；② 脚本宿主本身不在服务端，Tauri 壳层
要等桌面侧实现后调 `set_custom_source_resolver` 才有真解析（与 Electron 的分层一致，
不算缺实现）。

## 0.29 第六十四刀：Cuefield 数据层（2026-12-10，进行中）

`/api/cuefield/transition` 的规划链第一层（纯函数、无网络）已搬完并录制回放：

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/cuefield/planner_contracts.rs` 157 行 | `LANDING_TOLERANCE_SEC`、13 个 overlap 契约、`fallbackListenFloor`、`resolveListeningFloor`（结构图可信判定：source ∈ {lyric+beat, beat-only}、confidence ≥ 0.6、protectedUntil ∈ [0, duration]）、`scoreOverlapContract` |
| `…/lrc_anchors.rs` 343 行 | `parseLrc`（`[mm:ss.xxx]`/`[mm:ss:xx]`、空文本行丢弃、按 time 稳定排序）、`findSectionEntries`（重复段 + pre-section + timed-entry 兜底）、`findSectionEntry`/`findHookEntry`/`findOutgoingPhrase` |
| `…/cue_profile.rs` 642 行 | `buildCueProfile`：beats 归一化（impact←strength）、gridStep 推导、downbeats/bars/phrases/windows、cuePoints、gridQuality、audioMetrics（−80..6 越界为 null），末尾调 shadow |
| `…/shadow_diagnostics.rs` 422 行 | `buildShadowDiagnostics`：phrase 候选（4/8/16/32 小节）、boundary lift、稳定度与响度诊断 |
| `…/structure_map.rs` 666 行 | `buildStructureMap`：signature phrase（lyric+beat 重复块 → hook、beat-only sustained drop）、protectedUntil、sections、vocalWindows、exit/entry candidates |
| `crates/mineradio-core/tests/cuefield_data_recorded.rs` 297 行 | 21 条录制回放，比对上述全部输出（含 `resolveListeningFloor` 三次调用与 `scoreOverlapContract` 非法输入探针） |
| `scripts/record-cuefield-data.js` 571 行 + `fixtures/cuefield-data-cases.jsonl`（21 条） | 纯函数录制器，`--write`/`--check`；21 例覆盖空输入、乱序 beat、cameraBeats/gridBeats 覆盖、LRC 重复段/colon 小数/空行、candidates 全 role、audioMetrics 越界、自然尾、shadow 稳定分支 |

**已知差异**（详见各文件头注释）：① `overlapContractFor` 不模拟 JS 原型链键
（`constructor` 等），只精确匹配 13 个 recipe；② `find*` 的 `opts` 用 `Option<&Value>`，
`None`/`Null` 都按空对象，不抛 JS 的 `TypeError`；③ 畸形 LRC 行对象（缺 time）在比较时
按 0 处理，真实链路只喂 `parseLrc` 产物；④ 打开 `serde_json` 的 `float_roundtrip`
feature（默认 fast-path 解析 `0.9359999999999999` 会偏 1 ulp，与 JS `JSON.parse` 不一致）。

下一步（第六十五刀）：section-candidates + adapter-mineradio。

## 0.30 第六十五刀：Cuefield 候选层（2026-12-10，本刀）

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/cuefield/adapter_mineradio.rs` 624 行 | `normalizeMineradioBeatMap`：beat combo 归一化、energy 字段补齐、拍点排序 |
| `…/transition_evaluator.rs` 642 行 | `section-candidates` 的隐性依赖（273 行 JS）：`evaluateTransitionPair`、`inferStyleCompatibility`、`isClosedOutgoingPhrase` |
| `…/section_candidates.rs` 866 行 | `analyzeSectionCandidates` / `chooseTransitionCandidates` / `scoreExit` / `scoreEntry` / `scoreCandidatePair`（候选去重、打分、窗口贪心选择） |
| `crates/mineradio-core/tests/cuefield_candidates_recorded.rs` 373 行 | 17 条录制回放（14 条真实链路 + 2 条多 pair choose + 1 条 28 探针打分） |
| `scripts/record-cuefield-candidates.js` 1,065 行 + `fixtures/cuefield-candidates-cases.jsonl`（17 条，635 KB） | 录制链：`normalize` → `buildCueProfile` → `buildStructureMap` → `analyzeSectionCandidates` → 合并候选后再 profile → `chooseTransitionCandidates` |

**已知差异**：① 非数组输入 JS 会抛 TypeError、Rust 按空数组继续；② `confidence` 为非数值
字符串时 JS 会字符串拼接（`'NaN0.12'`），Rust 按 `Number()` 处理（真实候选恒为数值）；
③ `toLowerCase` 的土耳其 `İ` 等边界未逐码点验证。

本刀还修了自测抓到的排序比较器反向 bug（4 处 `b-a` 降序被写成升序），已更正并回放全等。

下一步（第六十六刀）：`transition-window-planner`（1,352 行）。

## 0.31 第六十六刀：Cuefield 窗口层部件（2026-12-10，本刀）

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/cuefield/transition_router.rs` 396 行 | `classifyTransitionRoute`（过渡路由分类：direct/…，风格冲突 0.18、BPM/能量/关键边界） |
| `…/musical_profile.rs` 534 行 | `buildMusicalProfile` / `compareMusicalProfiles` / `compareLocalMusicalWindows` / `distanceToWindow` / `nearestReliableWindow` / `keyCompatibility` / `estimateKey`（旋律轮廓、调性距离、窗口匹配） |
| `…/boundary_evidence.rs` 183 行 | `evaluateCadenceBoundary` / `chooseEndCrossfadeDuration`（边界证据、淡出时长：requested/available 夹取、未知人声状态） |
| `tests/cuefield_transition_parts_recorded.rs` 181 行 | 78 条录制回放（21 路由 + 13 边界 + 10 淡出 + 11 调性 + 6/5/5/3/2/2 其余函数） |

`scripts/record-cuefield-transition-parts.js` 619 行 + `fixtures/cuefield-transition-parts-cases.jsonl`（78 例，36 739 B）。

**已知差异**：① `melodyContour` 的 `frameSize <= 0` 在 JS 会死循环，Rust 退化为空轮廓；
② 三个入口传 `null` 时 JS 抛 TypeError，Rust 当空对象；③ 类数组字符串按下标取值的行为
只认数组；④ 数字 `mode` 按缺失处理（与 JS `===` 一致）。`planner_contracts::round`
（带 `Number.EPSILON`）改为 `pub(crate)` 被 boundary 复用，行为未变。


## 0.32 第六十七刀：Cuefield 配方层（2026-12-10，本刀）

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/cuefield/recipe_planner.rs` 2,593 行 | `buildSafetyTimelineForAnchors` / `measureTimelineWindow` / `planRecipeCandidates`：安全时间线（保护窗、跨曲重叠扣减）、可听窗口测量（每步 +0.005 逐位照抄）、12 个候选与档位选择（route 强制 short/medium、recentRecipes 降权、tempo 0.5/2 倍速、passiveTempoDelta 严格 `===`、严格 number 的 bImpactOffset） |
| `…/lyric_link.rs` 318 行 | `scoreLyricLink`：token 重叠、call-response、suffix link、vocal collision、climax 行、空歌词 |
| `…/transition_artifact.rs` 488 行 | `buildTransitionArtifact` / `computeTransitionArtifactId` / `verifyTransitionArtifact`：29 字段白名单、稳定 JSON（键排序）、sha256 指纹（core 已有 `sha2`）；这里的 `compactString` **不 trim**（与 feedback-log 的版本分开） |
| `tests/cuefield_recipes_recorded.rs` 197 行 | 49 条录制回放（recipe 9 + measure 17 + timeline 6 + lyric 7 + artifact 10） |
| `scripts/record-cuefield-recipes.js` 930 行 + `fixtures/cuefield-recipes.jsonl`（49 例，636 KB） | 6 首歌走真实链：`buildSafetyTimelineForAnchors` → `measureTimelineWindow` → `planRecipeCandidates`，覆盖保护窗、出/入点多组合、reject tier、clean-boundary-handoff、tease-roll 冷却与最小 profile |

三个移植期偏差（均由回放证伪后修正）：① `clamp` 必须先 `toNumber` 折叠（否则 `Infinity/Infinity=NaN`
污染 gain 包络，measure 找不到可听窗口）；② `chosenOverlapDiagnostics.duration` 用 cue-profile 的
3 位 `round`，不是整数 `Math.round`；③ `barLength` 的 `toNumber(gridStep, 0.5)` 缺省值是 0.5 不是 0。

后续：`transition-window-planner`(1,352) + `bridge-planner`(202) 已由第六十八刀搬完（见 §0.33）；
入口 `mineradio-bridge.js`(717) + 路由接线已由第六十九刀完成（见 §0.34）。

## 0.33 第六十八刀：Cuefield 窗口规划 + 桥接规划（2026-12-10，本刀）

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/cuefield/transition_window_planner.rs` 2,944 行 | `chooseTransitionWindow`：窗口候选（landingOptions/exitOptions 各 6/8 上限）、`rejectionReasons` 9 类、`rankWindow` 权重、`compactWindow`；`terminal-rescue` 的 A/B/C 三档时间线与 technical-failure 兜底；cadence 三兜底 `cadence-complete` / `full-outro-intro` / `end-of-track-crossfade`；`isAnchoredLandingDiagnosticValid` |
| `…/bridge_planner.rs` 567 行 | `planBridge` / `trustedClimax`：usableGrid、climax 排序（typeDelta→confidence→time）、bars 4/8/16、模板 drum-build/impact-drop/echo-break/loop-rise、11 步时间线、predictedScore/improvement 门限 |
| `crates/mineradio-core/tests/cuefield_windows_recorded.rs` 149 行 | 32 条录制回放（window 17 + anchored 6 + bridge 9），逐 `Value` 全等；失败打印用例名与第一处差异路径 |
| `scripts/record-cuefield-windows.js` 434 行 + `crates/mineradio-core/tests/fixtures/cuefield-windows.jsonl`（32 例，729,431 字节） | 9 首歌走真实链（normalize → section candidates → cue profile → structure map），覆盖 structure-mix / late-contrast-rise / clean-boundary-handoff / cadence 三兜底 / terminal-rescue A·B·C / technical-failure / preRoll 5 与 2.5 夹取；bridge 覆盖 contrast、loop-rise、echo-break、bars-medium 与各 null 分支 |

两个移植期结论：

1. **anchored landing 失败的三个理由从真实链不可达**：recipe 层 `recipeEligibility` 先用
   `window.runwayAvailable` 把候选标成 `eligible: false` 过滤掉，而 `validateLanding` 的 runway
   判定与 `isAnchoredLandingDiagnosticValid` 同为 0.05 容差。全枚举 9 歌 × 9 × 7 组 option
   只出现 4 类 rejection（`direct hook has no compatible runway` / `handoff exceeds source duration` /
   `mix start precedes protected section` / `outgoing vocal phrase incomplete`）。
   anchored 语义因此改成直接录制导出函数（6 例：hook 0.02 / hook 0.4 / intro −0.08 /
   drop 缺 `landingError` / 非 anchored start / direct-hook entry）。
2. **原版 `bridge-planner.js` 在 `directPlan` 缺 `exit` 时会抛 `TypeError`**：`chooseExit` 的
   `valid` 先算 `Number.isFinite(Number(candidate && candidate.time))`，`Number(null) = 0` 有限，
   随后 `candidate.time` 属性访问崩溃（bridge-planner.js:91）。Rust 侧 `choose_exit` 对该输入
   保守返回 `false`，不 panic（回放不覆盖崩溃路径）。

3. **前几刀 `recipe_planner.rs` 的 `pickAnchors` 有 null/undefined 混淆 bug（本刀回放暴露并已修）**：
   JS 写的是 `toNumber(intro && intro.time, toNumber(toCue.introStart, 0))`，而 `firstCandidate`
   找不到时返回 `null`（不是 `undefined`），`null && ...` 得 `null`、`Number(null) === 0`，
   因此缺 intro/hook/resolvesTo 时 JS 取 **0**；旧 Rust 用 `and_then` 把 null 与 undefined
   都折成 `None`→fallback（例如 bStart=19.2 而不是 0），把 `bassScore` 算到别的锚点窗上
   （0.756 vs JS 0.729），窗口 `rankWindow` 分数就差 0.001（0.088 vs 0.087）。修复按
   `match { None => fallback, Some(Null) => 0, Some(_) => time }` 逐处拆开；回放 32 例全等，
   配方层 3 个 fixture 测试无回归。

32 例最终全等，无容差调整；clippy 只做了等价改写（`is_none_or`、范围 `contains`、
`partial_cmp`，`!(x > 0)` 保留 NaN 语义）。


## 0.34 第六十九刀：Cuefield 入口桥 + 最后一条路由（2026-12-10，已提交 `8dc11be`）

`cuefield/mineradio-bridge.js`（717 行）→ `cuefield/mineradio_bridge.rs` 1,752 行，26 例真实 JS 录制回放；
`/api/cuefield/transition` 从 501 桩变成真编排 —— **125/125 条 `/api` 全部接真 handler，0 条 501**。

| 文件 | 内容 |
|---|---|
| `crates/mineradio-core/src/cuefield/mineradio_bridge.rs` 1,752 行 | `planCuefieldTransitionFromCache` / `buildLiveTailEvidence` / `analyzeCacheEntry` / compact 助手 / `transitionDiagnostics` / `applyBridgePlan`；复用 data/candidates/window/recipe 四层 |
| `crates/mineradio-core/tests/cuefield_bridge_recorded.rs` 187 行 | 26 例逐 `Value` 全等（22 plan + 4 tail），mutation 反证有效 |
| `scripts/record-cuefield-bridge.js` 219 行 + `tests/fixtures/cuefield-bridge.jsonl`（26 例，645,712 字节） | 稀疏 beats 压体积；miss/键缺/technical-failure/live/cadence/tail 全分支 |
| `crates/mineradio-server/src/handlers.rs` | `FileBeatMapCache`（宿主 `readBeatMapCache`）+ `cuefield_transition` + 分发一臂 + body 白名单 |
| `crates/mineradio-server/src/lib.rs` | 契约 `cuefield_transition_route_reports_cache_misses`；两条把该路由当 501 样例的老测试改成 400 / 真 handler |

端口形状与 clamp：

- `pub trait BeatMapCache { fn read(&self, key: &str) -> Option<Value>; }`（同步，宿主注入）；`plan_cuefield_transition_from_cache(cache: &dyn BeatMapCache, args: &Value)`；错误 `BEATMAP_CACHE_MISS:<key>` / `CUEFIELD_CACHE_KEYS_REQUIRED`。
- 路由层照抄 `server.js`：`exitBias || 'late'`、`maxEntryTime = Math.max(8, Math.min(32, Number(x) || 32))`、`recentRecipes` 只留最后两条、两个开关严格 `=== true`；缺键 400、缓存缺失 400（只回 code 不回 key）、非 POST 先被守卫 405。
- 两处宿主偏差：缓存文件坏 JSON 当 miss（JS 抛 SyntaxError → 400）；缓存目录沿用 `beat_cache_dir()`（`MINERADIO_BEAT_CACHE_DIR` > `userdata/cache/beatmaps`）。
- 原版事实：`trustedExecutableWindowPlan` 恒 false（48 例穷举），JS 与 Rust 两侧同不可达；`analyzeCacheEntry` 对 `from.structureMap.protectedUntil` 的原地改写保留（否则 `chosen.protectedUntil`/artifact 会偏）。

## 1. 本次核验的闸门（2026-12-10 22:5x 实测）

| 闸门 | 命令 | 结果 |
|---|---|---|
| Rust 测试 | `node scripts/gate.js`（内部 `cargo nextest run --workspace --no-fail-fast`） | ✅ **1000 passed / 0 failed / 2 skipped**，exit 0 |
| 桌面壳单测 | `cargo test -p mineradio-desktop` | ✅ **54 passed**（2026-12-11 凌晨实测，含 §0.37 的 21 条新增） |
| 格式 | `cargo fmt --all --check` | ✅ 干净（含 `src-tauri`） |
| 静态检查 | `cargo clippy -p …（同四 crate）--all-targets -- -D warnings` | ✅ 干净 |
| 静态检查（壳） | `cargo clippy -p mineradio-desktop --all-targets -- -D warnings` | ✅ 干净（**单 crate 可以跑**，`--workspace` 不行）（本轮未重跑） |
| 一致性脚本 | 81 个 `*:check` 逐个跑 | ✅ **82/82 一致**（0 失败，`node scripts/gate.js` 的 js/quick/status 三步覆盖） |
| 前端 / Node | `npm run test:ci` | ✅ **194 passed / 0 failed**（60s） |
| 守卫 | `npm run check:quick` | ✅ All checks passed（Electron 冒烟按设计跳过） |
| **真宿主** | `cargo test -p mineradio-core --test apple_music_host_live -- --ignored` | ✅ 1 passed：WebView2 真页面回 `auth-required`（4.2s，与 JS 基线逐字相同；**本轮未重跑**） |
| **真实启动** | `npm run desktop:smoke` | ✅ **0 失败**（**本轮未重跑** —— 这一刀只加一条服务端路由；上次 2026-12-08 12:50 实测，12 条路由；真登录态下搜索/歌词/播放地址/播客/首页推荐/QQ 搜索/**酷狗搜索**都通 —— 酷狗那一条上游回 0 首，原因见 §0.15：上游边缘实例间歇返回空，与 TLS 无关） |
| **桥接命令** | `npm run desktop:probe`（CDP 注入页面实测） | ✅ **17/17**（彩蛋一整圈 + 拖拽区 + 透明底 + 圆角 + **全屏三类状态** + `window_close` 退进程；本轮未重跑） |

`contract:check` 仍与 v3.3.0 一致：**125 路由 / 130 桥项 / 10 事件**（这一刀只加实现，
没动契约）。`public/` 从本刀起**不再逐字节等于 v3.3.0**：只有 `public/css/modal.css`
改了（品牌色 / 删导轨 / AM 单列），`docs/PUBLIC-HASHES.txt` 已重新生成，
`hash:check` 对的是新清单（169 文件 / 18.94 MB，只有 modal.css 那一行变化）。

⚠️ `cargo clippy --workspace` 会因 `mineradio-desktop` 的 `tauri::generate_context!`
（缺构建期资源）失败，与代码无关；闸门固定用上面四个 `-p`。

⚠️ 核验 Rust 闸门时**不要把 cargo 接 `| tail`** —— 管道会吞掉真实退出码（曾误报 failed）。
一律落到文件再解析：`> ztest/.gate-test.log 2>&1; echo EXIT=$?`（`/tmp` 在这台机器的沙箱里
写不进去，2026-12-09 实测；用完 `rm -f` 掉，根目录不许留垃圾）。

## 0.35 第七十刀：§3.2 偏差修正（2026-12-11，已提交 `5002ce7`）

把 §3.2 里六条挂了很久的偏差逐条处理：四条修正、一条接真、一条判定不可移植。

| 偏差 | 处理 |
|---|---|
| 音频 / 封面整段缓冲 | `mineradio-http` 新增 `request_stream`（只对响应头等 9 秒，正文 `bytes_stream` 边收边发）；`/api/audio`、`/api/cover` 的普通转发改流式，客户端断开即断上游。`/api/podcast/dj-beatmap` 仍整段缓冲。 |
| 汽水 `#auth=` 加密音频 | `/api/audio` 识别 fragment：剥掉 `#auth=` 取明文 + 本地 `qishui_decrypt` 解密，96 MB LRU 缓存；解密失败回 502 `AUDIO_DECRYPT_FAILED`，不再静默吐密文。 |
| `bytes=-500` | 改为 RFC 7233 后缀语义（最后 500 字节），越界/零后缀回 416。有意不再复刻 JS 的 bug，两版对同一请求会返回不同区间。 |
| `localeCompare` 固定 zh-CN | 跟随宿主：`MINERADIO_LOCALE` → `LC_ALL`/`LC_COLLATE`/`LANG` → Windows `GetUserDefaultLocaleName` → zh-CN 兜底。 |
| Spotify partner(pathfinder) 未接 | `spotify_partner_mod.rs` 实现 `Transport`/`Auth`（用户令牌 + 401 强刷）；10 个 handler 增加 `*_with_partner`：先 pathfinder，429 / `SPOTIFY_PARTNER_OWN_PLAYLIST` / `SPOTIFY_PARTNER_INVALID_ITEM` 不回退，其余回退 Web API；`/api/spotify/status` 的 `channel`/`partnerError` 用真实通道状态。 |
| `track_v2` 原生签名 | 判定**不可移植**：`bdms.node` 是字节专有 N-API 二进制，仓库禁止分发；纯 Rust 无 Node ABI 宿主。§3.2 第 7 条已改写清楚；汽水歌词/直链继续走公开 SEO 兜底。 |

测试增量：`audio_proxy` +4 单测、`js` locale +1、`spotify_extra` partner +7、server `spotify_partner_mod` +3，`audio_proxy_recorded` 的后缀用例改为断言修正后的语义。闸门 10/10，**979 tests**，parity 125/125 不变。

踩到的坑：`status_fields` 在持锁状态下又调 `usable()` 重复加锁（std `Mutex` 不可重入），所有 Spotify 路由挂死 —— 改成单次快照读。

## 0.36 第七十一刀：P3–P6 落实方案 + 四项拍板（2026-12-11，纯文档，本刀同批提交）

把「剩下的计划」从口号变成可执行方案，并把用户当轮四个决定写死进文档。

**新文件** `docs/REMAINING-PLAN.md`（313 行）：P3–P6 逐阶段「现状证据 → 先例链接 → 刀序 → 验收 → 止损」。
P3 按 130 项契约（已接 16、94 项被前端使用）分 8 刀；P4 逐项给 Rust 方案（圆角 / DWM 缩略图 / HID /
游戏模式 / WPE / 整桌+图标层）；P5 固定 notify-only；P6 切换与回滚；§5 是 20+ 条前辈项目/官方文档索引
（壁纸 .pkg 解析、WGC、DWM thumbnail、NSIS hooks、桌面图标读写 C#、Halo HID、hidapi、lofty、sync XHR 与
WebView2 回环限制等），并写成工作规则：**重写任何一块前先在网络上检索先例，记进 §5**。

**用户 2026-12-11 拍板（已写进文档）**：

| # | 问题 | 决定 | 落点 |
|---|---|---|---|
| 1 | 整桌模式 + 图标层是否 v1 必带 | **v1 必带**（不再有"标灰不带"止损） | REMAINING-PLAN §2.6/§2.8；REWRITE-PLAN §7 P4、§11 |
| 2 | 自定义音源宿主选型 | **已定方案 A**（隐藏 WebView2 页 + 同源 sync XHR 提供 crypto/buffer），4h 探针后按 A 排 P3-3 | REMAINING-PLAN §1.2.3/§6 |
| 3 | 安装器语言 | **全部 7 种**（`zh_cn`/`zh_tw`/`zh_hk`/`en_us`/`es_es`/`ja_jp`/`ru_ru`） | REMAINING-PLAN §3.2/§3.4；REWRITE-PLAN §7 P5、§11 |
| 4 | 观感差异 | **必须一模一样**；观感 = OS 层窗口合成（层级/圆角/缩略图刷新/动画帧序），**不是前端 CSS** | REMAINING-PLAN §2.6（录屏逐帧对比验收） |

**P5 依据**：`docs/HANDOFF.md:66`（客户端只打开下载页）、`desktop/main.js` 无 `electron-updater`、
`docs/update/latest.yml` 是纯 notify 清单、`/api/update/download*` 恒 410 `UPDATE_EXTERNAL_ONLY`。
**同步改动**：REWRITE-PLAN §7 指针 + P3/P4/P5 行、§9.3 更新整节、§9.4 release.yml、§11 DoD（第 10 条改
notify-only，新增整桌模式观感条）；本节与 §3.3/§5；HANDOFF §10 补记。
**验证**：`npm run parity:status` → 125/125、STATUS.md 一致；`npm run check:quick` → All checks passed；
纯文档无 Rust 改动，未跑 cargo 闸门。

## 0.37 第七十二刀：P3 桥接第一、二批（2026-12-11 凌晨，已提交）

按 `docs/REMAINING-PLAN.md` §1 刀序开工，先做「完全在 Rust/Tauri 侧就能实现」的两批共 17 项：
P3 已接 16 → **33 项**，前端使用的 94 项里剩 **77 项**（其余都要新机制/新依赖，见下）。

| 批次 | 桥项 | 落点 |
|---|---|---|
| 第一刀：内置歌单库（9 项） | `listBuiltInPlaylists` / `readBuiltInPlaylist` / `createBuiltInPlaylist` / `renameBuiltInPlaylist` / `deleteBuiltInPlaylist` / `addBuiltInPlaylistTrack` / `addBuiltInPlaylistTracks` / `removeBuiltInPlaylistTrack` / `reorderBuiltInPlaylistTrack` | 新 `src-tauri/src/playlists.rs`（1,241 行：`%APPDATA%\Mineradio\built-in-playlists.json`、66 字段 `TRACK_FIELDS` 白名单、`sanitizeTrack/sanitizePlaylist` 的 `cleanText/cleanValue` 规则、跨进程互斥、`touch/prune`、6 个错误码原样）；`commands.rs` +9 命令；`bridge/commands.js` 覆写；`commands.rs` 9 条单测 |
| 第二刀：窗口/语言/更新/歌词缓存（8 项） | `getCloseBehavior` / `setCloseBehavior` / `setLocale` / `installerLanguage` / `openUpdatePage` / `restartApp` / `readLyricCache` / `writeLyricCache` | `commands.rs`（关闭行为、`normalizeDesktopLocale` 七语言白名单、`.installer-language` 读后即删、更新页 `https`+长度校验复用 `open_external_url`、`app.restart()` 后台线程先回包）；新 `src-tauri/src/lyric_cache.rs`（sha256 文件名、`cache-settings.json` 的 `rootPath`、1 MiB/96 MiB 上限、写后同步裁剪）；`bridge/commands.js` 覆写；`bridge/mod.rs` 命令名对账 +8；`src-tauri/Cargo.toml` +`sha2`（workspace 已有）；`commands.rs` +6 单测、`lyric_cache.rs` +6 单测 |

**与 Electron 的偏差（如实记录）**：① 关闭行为默认值 `exit`（Electron 默认 `tray`）——Tauri 侧还没有托盘，按
`tray` 会让窗口消失后无处唤回；P4 接托盘后改回。② 安装器语言只读 `%APPDATA%\Mineradio\.installer-language`
（Electron 还查便携版目录，Tauri 暂无便携版）。③ 歌词缓存裁剪改为写后同步执行（JS 异步
fire-and-forget），对调用方更保守。④ `desktop-window-close` 的 behavior 参数（P4 托盘用）未接。

**P3 剩余 77 项的去处**：系统信息/内存（`getAppMemoryMetrics`、`configureMemoryReduct` 等，要 windows crate）、
壁纸引擎 19 项（要 WGC + IPC，P4）、自定义音源 8 项（方案 A 宿主页，服务端转发已就绪）、文件对话框
（`importJsonFile`/`chooseCacheDirectory` 等，要 tauri-plugin-dialog）、同步 XHR（fx-autosave）与文件拖入（收尾两刀）。

**验证**：`cargo test -p mineradio-desktop` → **54 passed**（原 33，+21）；`cargo fmt -p mineradio-desktop` 干净；
`cargo clippy -p mineradio-desktop --all-targets -- -D warnings` 干净；core/server 未改（979 tests 基线不变）。

## 0.38 第七十三刀：P3 全量桥接（2026-12-11，本刀提交）

`desktopWindow` 的 130 项契约**全部接上**：`node .workbuddy/bridge-count.js` →
`implemented 130 missing 0`（`isDesktop` / `systemRelease` 是值不是函数，按"存在即实现"计入）。
本刀把 P3 剩余的 97 项一次接完（第一批两批已接 33 项），共 8 个模块：

| 批次 | 文件 | 命令数 | 单测 | 主要偏差（详见模块文件头） |
|---|---|---|---|---|
| 窗口 UX + 桌面歌词 | `src-tauri/src/p3/window.rs`（952 行） | 15 | 10 | `toggleMaximize` 仍走全屏（Electron 同名历史包袱）；歌词窗 hover/点击穿透在真机不可验证 |
| 系统信息/内存/剪贴板/缓存/游戏模式/诊断 | `src-tauri/src/p3/system.rs`（2,527 行） | 14 | 18 | 游戏模式注册项用 Win32 只读探测；剪贴板读写走 Win32 而非插件 |
| 本地曲库 / fx 同步存档 / 登录清理 / 导入导出 | `src-tauri/src/p3/files.rs`（3,973 行） | 22 | 22 | 同步 XHR 走本机回环 47840–47847；曲库监听 5s 轮询；登录清理只清 WebView2 cookie 不删凭据文件；JSON 导出无扩展名过滤器；只解 ID3/FLAC/WAV 标签 |
| halo 音频同步 | `src-tauri/src/p3/halo.rs`（2,037 行） | 15 | 45 | 前端只引用了 14 项；HID 协议按桌面侧原样转发，真机未验证 |
| 壁纸引擎（WPE） | `src-tauri/src/p3/wpe.rs`（3,412 行） | 21 | 16 | 原生嵌入保留 seam（`capture_host_ready=false`，调试开关 `MINERADIO_WPE_NATIVE_EMBED=1`）；整桌模式返回 `supported:false`；**`mineradio-wallpaper://` 协议未注册**（预览 `<video>/<img>` 可能加载失败，P4 补协议处理器） |
| 托盘/单实例/全局热键/苹果音乐/桌面图标/相机授权 | `src-tauri/src/p3/misc.rs`（1,720 行） | 9 | 26 | 托盘/热键/单实例用 Win32（不改 Cargo 依赖）；苹果音乐 companion 仍 runtime-unavailable；图标显隐/盾牌降级；相机授权只回执（WebView2 自弹权限条） |
| 自定义音源宿主（方案 A） | `src-tauri/src/p3/custom_source.rs`（3,405 行） | 9 | 19 | 同步 XHR 走回环 47860–47867；`zlib`/`rsaEncrypt` 降级为同形失败；文件对话框无扩展名过滤器；拖放拿到真实路径后走 files 导入；状态 80ms 轮询 |
| 桥接补丁 | `src-tauri/src/bridge/commands_p3_*.js`（8 个文件） | — | — | 全部排在 shim 之后拼接；custom 排在 files 之后（覆写 `importLocalMusicFiles`） |

**壳接线（本刀）**：`src-tauri/build.rs` 的 `app_manifest` 白名单 +40 行（134 个 app 命令）；
`capabilities/default.json` +42 条 `allow-*`，`windows` 加 `desktop-lyrics` / `custom-source-host`；
`main.rs` 的 `generate_handler!` 134 项；setup 里在窗口建好后调 `p3::misc::init(app.handle())`
（托盘/热键/单实例宿主）与 `p3::custom_source::init_on_startup(app.handle())`（解析器 + 恢复活跃音源）；
`bridge/mod.rs` 按 `shim → commands.js → system → window → files → halo → wpe → misc → custom` 顺序拼接。
`build.rs` 的 `app_manifest` 机制是本刀发现的硬约束：`#[tauri::command]` 即使列进
`generate_handler!`，不在清单里也会在 build 阶段 panic（`Permission allow-* not found`），
所以命令清单必须与 handler 列表双向对称 —— 由 `.workbuddy/p3-wire.js` 一次性生成。

**验证**：`cargo nextest -p mineradio-desktop` → **210 passed / 0 failed**；`clippy -p mineradio-desktop --all-targets -- -D warnings` 干净；
core/server 未改（979 tests 基线不动）；`node .workbuddy/bridge-count.js` → 130/130；`npm run js:test` 5/5。

**必须真机冒烟（单测覆盖不到）**：托盘左键/右键菜单与退出、全局热键占用冲突、单实例第二次启动聚焦、
无边框窗口全屏切换与任务栏、桌面歌词窗 hover 与点击穿透、桌面模式图标层、WPE 预览加载（协议缺失风险）、
拖入真实文件路径、自定义音源真实 JS 导入/激活、相机授权。

## 0.39 第七十四刀：登录隔离 + 掉线轮询退避（2026-12-11，本刀提交）

用户报告四件事：退出登录不清账号；QQ 登录闪退；网易云扫码后仍是上一个账号；点设置卡一两分钟、退出也要卡很久。

**根因 1（登录串号）**：Electron 每个平台一个 session partition，cookie 互不相干
（`desktop/login-windows.js` 的 `partition: neteasePartition / qqPartition / kugouPartition`）。Tauri 版所有窗口共用同一个
WebView2 user data 目录，于是 QQ 窗口一打开就摸到旧的 `qqmusic_key` 立刻关窗，网易云扫码直接复用旧 `MUSIC_U`。
修法：`login_window.rs` 给每个 provider 一份 `data_directory`（`%LOCALAPPDATA%\<id>\EBWebView\login-window-<provider>`，
目录名复用 `LoginProvider::data_dir_name()`）；建窗先隐藏，首轮轮询读到登录态就直接销毁返回（无闪烁），读不到才 show。
`p3/files.rs` 的 `clear*MusicLogin` 额外把该 provider 的整个 WebView2 目录删掉（下次开窗即干净 jar；目录被占用时忽略失败）。
调试端口不进登录窗口的 env（同一个 `--remote-debugging-port` 在两个 environment 里会直接建窗失败）。

**根因 2（卡顿）**：本机 9222 没人监听且 SYN 被丢（不回 RST），`spotify_cdp_session` 每次探测要等满 3.5s，
`read_state` 两次尝试合计 ~7s；前端 1s 一轮轮询，浏览器 6 条连接池很快占满，`/api/logout` 与设置面板的同步 XHR
全排到队尾——这就是"点设置没反应、退出卡很久"。修法：探测失败后进入 2.5s 冷却（`MISS_BACKOFF_MS`），
冷却期内 `read_state` 直接回缓存/不可用、一次网都不出。
**这是 Rust 侧有意偏差**：JS 没有冷却期，每轮都探（JS 里探测超时更短，不会积压到这个程度）。

**验证**：`cargo nextest -p mineradio-core` → 780 passed；`-p mineradio-desktop` → 210 passed；
`cargo check --workspace --all-targets` 干净。真机实测：`/api/spotify/client/state` 首探 0.51s、其后 0.0009s；
`/api/logout` 0.19s（8 路并发轮询下 0.14s）；`/api/update/latest` 1.09s。
（副作用：Spotify 客户端在冷却期内刚启动时，最迟 2.5s 后才被识别；`force=1` 的校准请求不受冷却影响。）


## 0.40 第七十五刀：苹果音乐 companion 后端接入（2026-12-11，本刀提交）

用户要求把苹果音乐从「明确提示未接入」改成真实现。JS 链路是：`window.desktopWindow.appleMusicRequest`
→ preload ipc `apple-music-request` → `desktop/apple-music/companionClient.cjs`（校验/超时/重试/窗口可见性）
→ `nativeSpawn.cjs`（C# companion 的 stdin/stdout 行协议）→ companion 在 Apple Music 页里
`evaluateJavaScript`（5 个读取表达式 + show/hide/keepVisible/navigate/evaluate/clear）。Rust 侧原先只搬了 5 个读操作。

**落点**：
- `crates/mineradio-core/src/apple_music_host.rs`：新增 `Companion::request_op(operation, params)`——
  完整校验（`validateOperation` + `validateRequest` 的必填/类型/枚举/逐操作参数，`invalid-request` 原文），
  `hideWindow` 无窗口即 ok，预算（冷启动 70s、普通 25s 不可覆盖），`not-ready|busy` 每 250ms 重试直到预算耗尽，
  超时断开；窗口可见性（`windowsVisible` / `sessionBusy` / `keptAway`）、播放命令串行链（`playSong`/
  `playStation`/`resume`/`warm` 之后 `playbackStatus` 等最长 12s，revision 变化即跳出）、keepVisible 钉住
  （3s 预算 / 65s 上限 / ticket 回滚）、登录窗口三步（about:blank → clear → home）、`prepareNext` 链式预取、
  `logout` 三步 + storefront 对齐。
- `crates/mineradio-server/src/handlers.rs`：`/api/apple-music/request` 从 503 改为解析 `{operation, params}`
  并调 companion；非 POST 仍 405。**这是对 JS 的有意补全**：Electron 里这条走 ipc 不经 HTTP，Rust 壳没有对应桥，
  所以前端 JS 覆写改走本机 HTTP。
- `src-tauri/src/bridge/commands_p3_misc.js`：`appleMusicRequest` 不再调未实现的 Tauri 命令，改同源 fetch；
  网络失败回 `{ok:false, error:'disconnected'}`（JS 侧原样返回）。

**验证**：`cargo test -p mineradio-core --lib` 572 passed（`apple_music_host` 10 条，含 playSong/prepareNext/
addPlaylistTracks/station/storefront）；`cargo test -p mineradio-server --lib` 含 `/request` 的 405/无效操作/
无宿主降级三条断言；`node .workbuddy/bridge-count.js` 130/130；全量闸门 10/10（1158 tests）。

**已知偏差**：`pause` 不抢串行链（JS 允许 urgent pause 打断长链）；keepVisible 的 `supported:false` 分支
未单独建模（用 storefront 回包推断）；真机播放/登录窗口流程待冒烟（§0.39 的登录隔离对 Apple Music 同样生效）。

**真机冒烟（2026-12-11 深夜）**：应用起在 `127.0.0.1:62465`；`POST /api/apple-music/request
{"operation":"accountStatus"}` → `{"ok":false,"error":"auth-required"}`，并拉起 `MineradioAppleMusicCompanion`
（PID 11860，宿主行协议正常）；`showWindow` → `{"ok":true}`（登录页窗口打开）。等用户 Apple ID 登录后
再验 `accountStatus`/`search`/`playSong`。

**下一步**：真机登录 + 播放冒烟；`/request` 的 25 条操作逐条对照 `companionClient` 的测试用例补回放。

## 0.41 第七十六刀：P4 原生层第一批（DWM / HID / 整桌模式，2026-12-12，本刀提交）

用户拍板「把 P4 全做完」（m09328）。本刀先把原生层从零建起来，并让 P3 已经接线的命令真正走 Win32：

**落点**：
- 新 crate `crates/mineradio-native`（workspace member，`src-tauri` 依赖）：只做 Win32 薄封装 + 可单测纯逻辑，
  不依赖 tauri，测试不需要起 WebView2。
  - `dwm.rs`：`DwmSetWindowAttribute` 圆角（属性 33，2=ROUND/1=DONOTROUND）、边框色（属性 34，
    `BORDER_COLOR_NONE=0xFFFFFFFE`）、`apply_borderless_look`；`Thumbnail` 包装 `DwmRegisterThumbnail` /
    `DwmUpdateThumbnailProperties` / `DwmUnregisterThumbnail`（TNP 标志 0x1/0x2/0x4/0x8/0x10），
    句柄无效或注册失败返回 `None/false`，不 panic。
  - `hid.rs`：Halo PixelBar 的 SetupAPI 枚举（`HidD_GetHidGuid` + `SetupDiGetClassDevsW` +
    `SetupDiGetDeviceInterfaceDetailW` + `HidD_GetAttributes` / `HidD_GetPreparsedData` + `HidP_GetCaps`）
    与 `CreateFileW` 打开/`WriteFile` 写入；匹配顺序与 JS 一致（usage page 0xFF14/usage 1 优先，再 VID 0x2D99/PID 0xA106）。
  - `desktop.rs`：整桌模式原语 —— `SHELLDLL_DefView` 查找（Progman 或 WorkerW 子窗）、`SysListView32` 图标列表、
    图标显隐、WorkerW 壁纸宿主（向 Progman 发 0x052C 后沿 z 序找）、`SetParent` 挂载/解除、
    跨进程 `LVM_GETITEMPOSITION`（远端缓冲区 + `ReadProcessMemory`）与 `LVM_SETITEMPOSITION`、
    虚拟屏铺满/还原（`SM_XVIRTUALSCREEN` 等）。跨进程消息统一 `SMTO_ABORTIFHUNG` + 1s 超时。
- `src-tauri/src/p3/halo.rs`：`connect()` 走真实 `HidDevice::open`，`list_devices()` 走真实枚举并按 `is_halo()` 过滤，
  `send_raw()` 真写、失败重开一次（对应 JS `_reopenLocal`），仍失败置 `connected=false`。
- `src-tauri/src/p3/window.rs`：新增 `set_main_hwnd` / `main_hwnd`，`toggle_maximize` / `exit_fullscreen_windowed` /
  `set_window_corner_radius` 调 `DwmSetWindowAttribute`（全屏直角、恢复圆角）。
- `src-tauri/src/main.rs`：窗口 build 后存 HWND 并 `apply_borderless_look(hwnd, true)`。
- `src-tauri/src/p3/wpe.rs`：`wallpaper_mode_set` 真实现 —— `backdrop:"desktop"` 时铺满虚拟屏 → 挂到 WorkerW →
  隐藏系统图标 → 关圆角；停掉应用内 WE 会话（与 Electron 一致）；退出时解挂、恢复图标、还原窗口矩形与圆角。
  `backdrop:"mineradio"` 如实拒绝（没有独立壁纸窗口）。状态里 `supported/active/iconLayerMode/dwmDesktopIconLayering/
  iconCount/desktopIconsVisible` 改为真实值。
- `src-tauri/src/p3/misc.rs`：`setDesktopIconsVisible` 真正 `ShowWindow(SHELLDLL_DefView)`，返回 `nativeApplied` 与真实 `iconsVisible`。

**验证**：`mineradio-native` 10/10（含 `#[ignore]` 的真实桌面探针：本机 `shellView != 0` 通过）；
`p3::halo` 45/45、`p3::window` 10/10、`p3::misc` 26/26；`cargo check -p mineradio-desktop` 通过；
全量闸门见提交前记录。**Halo 真机无设备**（本机 PnP 无 VID_2D99），HID 写入只能靠单测与模拟模式验证。

**已知偏差**：
- 整桌模式未做真机冒烟（进入/退出会移动真实桌面窗口，留待用户手动点一次）；IPC 能力排序与图标层绘制仍由渲染端负责，
  本批只提供隐藏/位置原语，没有自绘图标层。
- WPE 原生嵌入仍被 `capture_host_ready()` 挡住：Electron 用 `desktopCapturer`/DWM 缩略图把 engine 画面合成进页面，
  Tauri 壳没有这一层；`MINERADIO_WPE_NATIVE_EMBED=1` 仍可强制走真实 `SetParent` 路径。
- Spotify SMTC/媒体键探针（`desktop/spotify-client-probe.js` 584 行）未接：它没有进 `main.js`，属实验代码，
  本批不搬。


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
| `mineradio-core` | 100,933（193 个 `.rs`，含测试） |
| `mineradio-http` | 2,284 |
| `mineradio-log` | 1,930 |
| `mineradio-server` | 14,341（含 `handlers.rs` 与 `lib.rs` 的服务端测试） |
| **合计** | **119,488 行 / 219 个 `.rs`** |

测试资源：`mineradio-core` 下 **88 个集成测试文件 / 90 份 fixture**（另加一条
`#[ignore]` 的 AM 真宿主端到端 + 酷狗搜索真上游探针）；`package.json` 里 **82 个 `*:check`** 全部接进 CI（另有 QQ 曲库 / 播放、酷狗歌单 / 歌词 / 社交 / 播放、汽水歌单 / 剩余路由、Spotify 剩余路由、Cuefield 数据层十组录制器）。
第十六刀之后 `mineradio-core` 多了 1,484 行，其中 **610 行是生成物**
（`apple_music_page.rs`，六个 JS 函数的源码原文）。

## 3. 未完成

### 3.1 服务端 handler 接线（已完成，保留清单）

`/api` 共 125 条去重 path（`api_routes.rs` 里 130 条登记项 —— 同一 path 的 GET / POST
各占一行；`/` 与 `/favicon.ico` 另有两条）。已接真实 handler 的 **125 条**（全部；0 条 501）：

- `/api/app/version` —— 包信息 + 更新配置折叠（`app_info.rs`，18 条回放）
- `/api/audio`（含 Range）、`/api/cover`
- `/api/update/{download,patch}{,/status}` —— 恒定 410 `UPDATE_EXTERNAL_ONLY`
- `/api/listen/total` —— 非网易云 `{supported:false}`，网易云仍需登录态 → 501
- `/api/listen/report` —— 听满一首的平台上报（第五十一刀，已提交 `78cb8d7`）：core 侧
  `handle_platform_listen_report` 负责校验、重复判定与三平台编排，服务端
  `ReqwestListenReportIo` 接登录态 / scrobble / 汽水 PC 接口，进程内 `ListenJournal`
  落 `data/listen-sync-journal.json`（600 条上限、命中重复不再落盘）；路由 200/401/502
  与 `{accepted, platformSubmitted, error, message}` 体照抄 `server.js`。
  测试：`listen_report_submit_recorded.rs`（录制的真源应答 + 请求序列断言）与
  `listen_report_route_reports_rejections_like_js`（未登录 / 门槛 / 坏体的软失败）
- `/api/qq/{user/playlists,playlist/tracks,artist/detail,album/detail}` —— QQ 曲库四路由
  （第五十二刀，已提交 `3d83087`；`qq_playlist.rs` + `qq_artist_album.rs`，14 + 8 条回放）
- `/api/qq/{song/url,lyric,song/comments}` —— QQ 播放三读（第五十三刀，已提交 `3d83087`；
  `qq_playback.rs` 931 行，12 条回放含探测顺序与随机 guid）
- `/api/kugou/{logout,user/playlists,playlist/tracks}` —— 酷狗歌单两读（第五十四刀，已提交 `b390760`）
- `/api/kugou/lyric` —— krcs 搜索 → 下载 → 尽力 base64（第五十五刀，已提交 `46c7e37`；`kugou_lyric.rs` + 8 条回放）
- `/api/kugou/{recommendations,song/like/check,song/like,playlist/add-song}` —— 酷狗社交四路由
  （第五十六刀，已提交 `64aa15a`；`kugou_social.rs` 安卓网关签名 / H5 取喜欢歌单 id / 翻页找 fileid，8 条回放）
- `/api/kugou/song/url` —— H5 签名 → 网页 → 移动 → 网关五档降级 + 试听判定 + 本进程 URL 缓存
  （第五十七刀，已提交 `fd2bb9b`；`kugou_playback.rs` + 8 条回放 + 3 单测；VIP 探测走 `kugou_membership.rs`）
- `/api/qishui/user/playlists` + `/api/qishui/playlist/tracks` —— 汽水网页会话两读
  （第五十八刀，已提交 `3e5d66c`；`qishui_library.rs` + 6 条回放 + 4 单测；liked / recent / feed 虚拟歌单 + 90 秒缓存）
- `/api/qishui/{search,feed,song/comments,lyric,song/url,song/like{,/check},playlist/{collect,add-song},album/collect,signature/{authorize,revoke}}` —— 汽水剩余 12 条
  （第五十九刀，已提交 `3e5d66c`；`qishui_extra.rs` 1,257 行 + 11 条回放 + 契约测试。SEO 兜底歌词/播放、
  网页会话搜索与推荐流、评论读写、喜欢/收藏/加歌、签名桥授权撤销；`track_v2` 原生签名接口不搬）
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
  探测不成功但有 cookie 时给 `pendingProfile`（第五十刀，已推送）
- `/api/login/qr/{key,create,check}` —— 扫码登录：拿 `unikey` → 本地出二维码（SVG data URL）→
  轮询；803 时把上游 `Set-Cookie` 落盘、重试拿凭据、`normalizeLoginInfo` 三级兜底
  （第五十刀，已推送；`netease_login_qr.rs` + 35 条回放 + 10 条单测，9 处变异全红）
- `/api/logout` —— 网易云登出：**尽力**通知上游（错误一律吞）→ 清 `.cookie` + 登录态缓存 →
  恒回 `{ ok: true }`。⚠️ 这条走 **eapi** 不是 weapi（模块没传 crypto 实参），
  写成 weapi 会打到 `/weapi/logout` 且被 `catch {}` 静默吞掉
  （第五十一刀，**未提交**；`netease_logout.rs` + 8 条回放 + 2 条单测 + 请求侧 eapi 断言，6 处变异全红）
- `/api/platform/capabilities` —— 六家平台能力位表（`netease` / `qq` / `kugou` / `qishui` /
  `spotify` / `applemusic`），汽水四位随 `.qishui-cookie` 变化
  （第五十二刀，**未提交**；`platform_capabilities.rs` + 10 条回放 + 5 条单测 +
  1 条服务端路由测试，11 处变异全红）
  ⚠️ 这一刀顺带查明：JS 自己两处「汽水登录判定」在**空值**上结论相反 ——
  `qishui-api.js` 的 `qishuiCookieHasLogin` 到 `=` 为止（`sessionid=` 判已登录），
  `qishui-qr-login.js` 的 `hasLoginCookie` 要求 `=` 后有值（判未登录）。
  Rust 侧两个函数各自照抄，**不许统一**（core 单测专门钉住这个分歧）
- `/api/weather/ip-location` —— 按 IP 猜城市（ipwho.is）：只有 `success === false` 算失败、
  经纬度走 `Number.isFinite(Number(x))`（`null` / `''` 是 `0`，**通过**；缺键是 `NaN`，失败）、
  `city` 兜底用真值判断（空串落「上海」）（第五十三刀，**未提交**；
  `weather_ip_location.rs` + 18 条回放 + 7 条单测，6 处变异全红）
  ⚠️ 这一刀顺带把「`Number` 形状的 JSON 数字」抽成 `js::json_number`：
  JS 的 `JSON.stringify(1)` 是 `"1"`、Rust 的 `f64` 1.0 是 `"1.0"`，不过这一层逐字节就不一样
- `/api/podcast/detail` —— 电台详情：一个 weapi 上游 + `mapPodcastRadio`，
  radio 四级兜底 `body.data || body.djRadio || body.radio || body`
  （第五十四刀，**未提交**；`podcast_detail.rs` + 7 条回放）
- `/api/podcast/programs` —— 节目列表：`asc` 恒 `false`、limit 区间 10~60（**不是** hot 的 6~30）、
  `radio` 兜底是 `{ id: rid, rid }`（两个键同值）、节目按 `id && name` 过滤
  （第五十四刀，**未提交**；+ 64 条回放，11 处变异全红）
- `/api/qq/login/{cookie,status}` —— 手填 cookie：两种 400（`INVALID_QQ_COOKIE` /
  `QQ_PLAYBACK_AUTH_INCOMPLETE` + `partial`）→ 落盘 `.qq-cookie` → 资料与三条 VIP 探头并发
  （第十刀，**未提交**；`qq_login.rs` + 29 条回放 + 6 条单测 + 2 条服务端路由测试）
- `/api/kugou/login/{cookie,status}` —— 手填 cookie：只有 `kg_mid` 也放行（`partial: false`）→
  落盘 `.kugou-cookie` → 歌单补昵称 + roleinfo + 六条 VIP 探头（含跨请求的会员历史）
  （第十一刀，**未提交**；`kugou_login.rs` + 11 条回放 + 6 条单测 + 1 条服务端路由测试）
- `/api/qq/{user/playlists,playlist/tracks,artist/detail,album/detail}` —— QQ 曲库四读：
  自建 + 收藏 + 喜欢卡三路**并发**（`Promise.allSettled`，单个失败当空），喜欢卡置顶、
  去重、按名字排序；歌单曲目在服务端按 `total_song_num` 再切一次页；歌手/专辑各两段上游，
  limit 路由层先夹（10~80 / 10~120），缺 mid 回 400 专体（`MISSING_SINGER_MID` /
  `MISSING_ALBUM_MID`）（QQ 曲库刀，**未提交**；`qq_playlist.rs` 740 行 +
  `qq_artist_album.rs` 360 行 + 22 条回放 + 1 条服务端路由测试）
- `/api/qq/{song/url,lyric,song/comments}` —— QQ 播放三读：vkey 拿五个音质的候选文件名 →
  多线路（sip）逐个探测（`Range: bytes=0-8191`，2s/次、总预算 6.2s），全失败回降级体
  （`QQ_URL_UNAVAILABLE` + `restriction`/`tried`/`probeFailures`）；歌词 musicu
  `GetPlayLyricInfo` 优先、空则回落老 fcg（`songmid`/`g_tk=5381`），base64/HTML 实体都解；
  评论按 `offset/limit` 换算 page，缺 id 时先用 songdetail 补（QQ 播放三读刀，**未提交**；
  `qq_playback.rs` ~930 行 + 12 条回放 + 1 条服务端路由测试；`mineradio-http`
  新增 `request_prefix` 只读响应前缀）
- `/api/qishui/{status,login/status,logout,signature/status}` —— 汽水本地状态层：
  cookie 会话判定 / `userId` 哈希 / OAuth 缺项 / 签名桥本机探测（第十二刀，**未提交**；
  `qishui_status.rs` + `qishui_host.rs` + 12 条回放 + 16 条单测 + 1 条服务端路由测试）
- `/api/qishui/{login/qrcode,login/check}` —— 汽水扫码：真窗口算 `a_bogus` + 本机资产服务器 +
  页面回传通道 + 二次验证（第十三刀，**未提交**；`qishui_assets.rs` +
  `qishui_auth_host.rs` + `qishui_qr.rs` + 2 条服务端路由测试，实测拿到真二维码）
- `/api/spotify/{status,config,logout}` —— 配置 / 令牌 / 状态（第十四刀，**未提交**；
  `spotify_store.rs` 9 条单测 + `spotify_auth::pkce_pair` 2 条单测 +
  1 条服务端路由测试；配置文件的 `MR1` 信封**读作空、写前备份**）
- `/api/spotify/client/{cdp-status,command,launch,media-key,minimize,play-track,player,probe,state,uia}` ——
  Spotify 官方客户机的 CDP 通道：`spotify_ws.rs` 真实 WebSocket 传输 + `SystemCdpHost` +
  `AppState` 单例会话（第七刀 / 第六十一刀，已提交 `a109006`；`spotify_ws.rs` 631 行 + 6 条本机假 CDP 单测 +
  10 条降级契约测试）。`state`/`command`/`play-track` 过状态机，没客户端时
  `{ok:false,error:"SPOTIFY_CDP_…"}`；六条窗口 / UIA 路由如实回 `CDP_UNAVAILABLE`）
- `/api/apple-music/{request,search,playlists,playlist/counts,playlist/tracks,lyric}` ——
  六条路由接 **`AppleMusicApi<Companion>`**：`Companion` 是 WebView2 宿主的进程客户端，
  页内表达式由 `apple_music_page.rs`（生成的六个 JS 函数源码）拼成。
  **没装宿主**（exe 不在盘上）时如实回 `APPLE_MUSIC_RUNTIME_UNAVAILABLE`，与 Electron 版一致
  （第十六刀，已推送 `34dc71c`；`apple_music_host.rs` 8 条单测 + 1 条 `#[ignore]` 端到端，
  实测未登录 profile 回 `auth-required`，与 JS 基线逐字相同；`/request` 仍是 503 ——
  播放/账号/电台不在这一层）
- `/api/discover/home` —— 网易云首页推荐：`personalized` / `recommend_resource` /
  `recommend_songs` 三条上游 `Promise.allSettled` 并发（任一条抛错只影响它自己），
  私人推荐在前、公开歌单在后，合并后 `slice(0, 10)`；未登录**一次都不出网**，直接
  starter 形状（第十七刀，已推送 `172aff7`；`discover_home.rs` + 32 条回放 + 5 条回放测试 +
  1 条服务端路由测试）
- `/api/qq/search` —— QQ 音乐搜索：全量搜索（`musics.fcg?sign=`，签名吃整个 body 的键序）
  → 逐首 `detail` 并发（`Promise.all`，每个失败保底原 item）→ 去重 + 丢无名条目；
  全量搜索**空结果且 `offset === 0`** 才走 smartbox 兜底，而 smartbox 的错**不吞**（直达 500）；
  三段全程匿名，不读 `.qq-cookie`（第十八刀，**未提交**；`qq_search.rs` + 20 条回放 +
  `tests/qq_search_recorded.rs` 2 条 + 1 条服务端路由测试）
- `/api/kugou/search` —— 酷狗搜索：一趟 `song_search_v2`（14 个参数、顺序即契约），
  分页先回退到页边界、**只有满页才补第二页**；结果按 2 分钟 / 120 条缓存，键是
  `vip|<sha256(userid\ntoken\nmid\ndfid)>:小写关键词:lim:start`（换账号就不命中）；
  空关键词零请求（第十九刀，已提交 `1c8174e`；
  `kugou_search.rs` + 18 条回放 + 7 条单测 + 真上游探针（`#[ignore]`，现红，见 §0.15）+
  1 条服务端路由测试）

- `/api/song/like` / `/api/song/like/check` —— 网易云红心：
  `like`（weapi）与 `song_like_check` + `likelist`（**eapi**）三个上游；
  `check` 先逐 id 问，问不出来才拉全表，**首选的失败被吞**；
  `like` 只认字面量 `"false"`（第二十一刀，已提交 `968ac65`；
  `netease_like.rs` + 17 条回放 + 9 条单测 + 1 条路由测试）

- `/api/user/playlists` —— 网易云「我的歌单」：单上游 `user_playlist`（**weapi**）
  两条路（全量翻页 / 分页只发一趟）；**未登录回 200 空列表而不是 401**；
  `?offset=0` 与 `?limit=0` 都是 falsy → 走全量，`?paged=` 空值算分页，
  `parseInt` 是前缀解析（第二十二刀，**未提交**；
  `netease_user_playlists.rs` + 23 条回放 + 9 条单测 + 1 条路由测试）

- `/api/album/subscribe{,/check}` / `/api/playlist/subscribe` / `/api/song/comments/like` ——
  订阅与点赞四条：album / playlist 走 weapi，`comment_like` 走 **eapi**（`createOption` 的
  第二个实参不同就换加密）；`String(x) !== 'false'` 只有字面量 `'false'` 与布尔 `false`
  算取消，`0` / `''` / `'no'` 全算订阅；取消那条也带 `X-antiCheatToken`；`comment_like`
  的 query 只认 `commentId`。四条都是先 401 再校参（第二十四刀，已提交 `c510df1`；
  `netease_subscribe.rs` 543 行 + 44 条回放 + 2 单测 + 1 条路由测试）
- `/api/podcast/{search,my,my/items}` —— 播客三条：两层 clamp（路由 6..30、
  `fetchMyPodcastItems` 8..60，`parseInt` 前缀解析）；未登录**不是 401**（200 + 空集合）；
  `search` 空关键词连 http client 都不用（第二十四刀，已提交 `c510df1`；
  `netease_podcast_my.rs` 526 行 + 28 条回放 + 2 单测 + 1 条路由测试）
- `/api/podcast/dj-beatmap` —— 播客 DJ 节拍图：symphonia 只开 mp3 feature，**自己切帧**
  （`MediaSourceStream` 读到 EOF 不恢复，增量喂流只解出 40% 的帧），帧内不完整的部分跳过
  但复用同一个 `MpaDecoder`（bit reservoir 要跨帧取尾字节）；`AudioIo` 改
  `-> impl Future + Send`（axum 0.8 要求 handler future 是 Send）。**整段进内存**
  （2h / 128 kbps ≈ 115 MB），流式化在 P4（第二十五刀，已提交 `0970f16`；
  `dj_decoder.rs` 559 行 + 12 单测 + 2 条端到端回放 + 1 条路由测试）
- `/api/weather/radio` —— 天气电台：open-meteo 的 geocode + forecast 两条外部 HTTP，
  加 `buildWeatherRadio` 的 4 + 2 搜索编排。`Number(null) === 0` 但内存里缺字段是 `NaN`，
  所以序列化视图与 `mood_input()` 分开；`clampNumber` 的 fallback 是 NaN（空串走 geocode）；
  本地时区用 `GetLocalTime` FFI（第二十六刀，已提交 `ad66271`；
  `weather_open_meteo.rs` 791 行 + 6 单测 + 15 条回放 + 1 条 params 单测）
- `/api/song/comments` —— 网易云评论：GET 读（不需登录，直接 `read_cookie`，**不走**
  `require_netease_login` —— 那条为了判登录会再出一次网）/ POST 发或回复（要登录）；
  业务码非 200 时 `request.js` 会 **reject**，路由 catch 成 500 `{comments: []}`
  （第二十七刀，已提交；`netease_song_comments.rs` 402 行 + 15 条回放 + 3 单测）

**剩余 0 条 501 桩**：`/api/cuefield/transition` 已由第六十九刀接上（§0.34），
125 条 `/api` 全部落在真实 handler 上。往后不再有「501 桩清单」，只剩真实宿主
（Tauri 运行时 / 账号凭据）才通的边角与 P3/P4 的优化。

⚠️ **「不出网」的路由已用尽**。第七刀之后（现为 124 条），
**每一条**都要读账号凭据（Spotify token / 汽水浏览器桥）
或依赖 Tauri 侧还没有的运行时（自定义音源 resolver、cuefield 过渡层）。

出网编排的路子已经趟熟（两刀验证过）：`*Io` trait 注入 + 按脚本应答的假客户端 +
编排级回放（断言请求序列与最终应答）。`UpdateIo` 与 `SearchIo` 是同一套形状，
后续平台搜索可以照抄。

### 3.2 已知偏差

**已修正（第七十刀，2026-12-10）**

1. ~~音频 / 封面整段缓冲~~：`/api/audio`、`/api/cover` 的普通转发改为流式（`HttpClient::request_stream`，只对响应头等 9 秒，正文边收边发，客户端断开即断上游）。`#auth=` 解密分支仍整段解密 —— 解密算法本身就是整体解码，无法边解边放。
2. ~~汽水 `#auth=` 未本地解密~~：`/api/audio` 现在识别 fragment，剥离后取明文再本地 `qishui_decrypt` 解密，96 MB LRU 缓存；解密失败回 502 `AUDIO_DECRYPT_FAILED`（不会静默吐密文）。
3. ~~`bytes=-500` 当成 `start=0,end=500`~~：改为 RFC 7233 后缀语义（最后 500 字节）；越界/零后缀回 416。这是**有意偏离** JS 的既有 bug —— 两版对同一请求会返回不同区间，见 `audio_proxy.rs` 的 `audio_range_plan` 文档。
4. ~~`localeCompare` 固定 zh-CN~~：跟随宿主 locale（`MINERADIO_LOCALE` → `LC_ALL`/`LC_COLLATE`/`LANG` → Windows `GetUserDefaultLocaleName` → zh-CN 兜底），见 `js.rs` 的 `host_locale`。

**仍存在（引擎差异，行为一致，无法逐字对齐）**

5. `pair` / `transition` 收到显式 `null` 时错误文本不同：JS 抛 V8 的 `TypeError: Cannot read properties of null (reading '…')`，Rust 回稳定的 `CUEFIELD_NULL_ARGUMENT`。
6. `/api/update/latest` 的 `reason` 可能嵌解析器错误文本：JS 是 V8 文本，Rust 是 serde 文本。只作诊断用，前端不解析。

**不可移植（需官方专有二进制）**

7. 汽水 `/luna/pc/track_v2` 的 `X-Helios` 签名：原版把专有 N-API 模块 `bdms.node`（字节二进制，仓库禁止提交与分发）`require()` 进 Node 生成签名。本仓库是纯 Rust，没有 Node ABI 宿主，`qishui_host` 的 `load_binding`/`generate_signature` 因此是显式桩。后果：汽水歌词与直链只走公开 SEO 通道（与 JS 的兜底路径一致），登录态专属音质/歌词拿不到。**这不是“还没搬”，是搬不了**，除非允许随包分发官方二进制或引入 Node 运行时。

Spotify 的 partner(pathfinder) 通道已接（第七十刀）：有用户令牌时先走 pathfinder，按 JS 规则 429 / OWN_PLAYLIST / INVALID_ITEM 不回退，其余错误回退 Web API。
### 3.3 后续阶段

| 阶段 | 内容 | 状态 |
|---|---|---|
| P3 | `desktopWindow` 130 项契约（**已接 130/130**，§0.38 全量桥接；含同步 XHR 与文件拖入） | **完成（2026-12-11，待真机冒烟）** · 偏差见 §0.38 |
| P4 | 原生层（圆角 / DWM / HID / 壁纸宿主 / 桌面模式） | **完成（2026-12-12，7 项全落地；逐项验证见 `docs/P4-VERIFICATION.md`）** · 整桌模式+图标层 v1 必带已实现 |
| P5 | NSIS 自定义模板（**全部 7 种语言**）+ 打包 / CI + **更新只提示、不自动下载**（与 Electron 一致，不引入 updater） | **P5-1 完成（2026-12-12）**：NSIS 当前用户安装 + resources 打包，安装→启动→`desktop:probe` 17/17；P5-2/3/4 未开始 · 方案见 §3 |
| P6 | 双壳并行 QA、`main` 切 Tauri、Electron 归档 tag | 未开始 · 方案见 §4 |

**计划正文 = `docs/REMAINING-PLAN.md`**（每阶段：现状证据 / 先例链接 / 刀序 / 验收 / 止损；
工作规则：重写前先检索前辈项目/官方文档）。DoD 清单见 `docs/REWRITE-PLAN.md` §11
（第 10 条已按 notify-only 策略改写，新增整桌模式观感条）。

## 4. 已提交的刀（截至 2026-12-06 10:57）

| 提交 | 内容 |
|---|---|
| `c2781ae` | 更新检查 / beatmap 缓存 / 听歌上报（2,978 行 + 349 条回放 + 13 单测） |
| `5e6724f` | 凭据信封与主密钥封装（826 行 + 88 条回放 + 5 单测） |
| `dad696b` | `/api` 路由分发与音频封面代理（3,788 行 + 172 条回放 + 19 单测） |
| `82a675c` | 状态页 + 计划数字校正 |
| `f21356c` | 接线第一刀 `/api/app/version`（18 条回放 + 6 单测 + 1 服务端测试） |
| `a6a7f69` | 记录 app/version 接线刀与闸门数字 |
| `2489030` | 第四十九刀 `/api/login/status`（46 条回放 + 12 单测） |
| `d831b73` | 修「未登录应答的 `hasCookie` 恒为 true」 |
| `2443362` | 第五十刀 扫码登录四条路由（35 条回放 + 10 单测） |
| `8e09757` | 记录扫码登录接线刀与闸门数字 |

36 / 37 两刀合在一个提交里：它们的接缝都在 `mineradio-server/src/lib.rs`
（`api_dispatch` 的判定与 handler 认领是同一段 match），硬拆出来的中间态不是真实形态。

### 已提交的汽水两刀（`3e5d66c`）

| 刀 | 路由 | 内容 |
|---|---|---|
| 第五十一刀 | `/api/logout` | `netease_logout.rs` 119 行（`build_logout_request` / `perform_logout` / `LogoutIo`）· `handlers.rs` +68（`ReqwestLogoutIo` + `netease_logout` + 分发一条臂）· 新测试 149 行 / 3 条 + 模块单测 2 条 · 录制器 `scripts/record-netease-logout.js` 229 行 · fixture 8 条 · 请求 fixture +1 条（`eapi/logout`）· `package.json` +1 · `ci.yml` +2 |
| 第五十二刀 | `/api/platform/capabilities` | `platform_capabilities.rs` 190 行（能力表 + `api_has_login_cookie` + 5 条单测）· `handlers.rs` +26（`qishui_cookie_path` / `platform_capabilities` + 分发一条臂）· `lib.rs` +42（路由级测试）· 新测试 45 行 / 2 条 · 录制器 `scripts/record-platform-capabilities.js` 148 行 · fixture 10 条（含 `bodyText` 逐字节基线）· `package.json` +1 · `ci.yml` +2 |
| 第五十三刀 | `/api/weather/ip-location` | `weather_ip_location.rs` 250 行（URL + `map_ip_location` + `IpLocationIo` + 7 条单测）· `js.rs` 新增 `json_number`（`netease_login` 改调它）· `handlers.rs` +50（`ReqwestIpLocationIo` / `weather_ip_location_route` + 分发一条臂）· `lib.rs` +40（路由级测试）· 新测试 140 行 / 1 条 · 录制器 `scripts/record-weather-ip-location.js` 200 行 · fixture 18 条 · `package.json` +1 · `ci.yml` +2 |
| 第五十四/五十五刀 | `/api/podcast/{detail,programs}` | `podcast_detail.rs` 330 行（两个 build + 两个 clamp + `PodcastDetailIo` + 6 条单测）· `handlers.rs` +150（`send_weapi` 抽公共 + `ReqwestPodcastDetailIo` + 两个 handler + 两条分发臂；`dj_hot` 改走 `send_weapi`）· `lib.rs` +45（路由级测试）· 新测试 150 行 / 2 条 · 录制器 `scripts/record-podcast-detail.js` 265 行 · fixture 7 + 64 条 · `package.json` +1 · `ci.yml` +2 |
| 第五十八刀 | `/api/qishui/{user/playlists,playlist/tracks}` | `qishui_library.rs` 1,180 行（两个 handler + web 会话参数 + 90 秒缓存 + cursor + 4 单测）· `handlers.rs` +230（`ReqwestQishuiLibraryIo` + 两个 handler + 两条分发臂）· `lib.rs` +95（AppState 字段 + 路由测试）· 新测试 265 行 / 6 条回放 · 录制器 `scripts/record-qishui-library.js` 330 行 · fixture 6 条 · `package.json` +2 · `ci.yml` +2 |
| 第五十九刀 | `/api/qishui/{search,feed,song/comments,lyric,song/url,song/like{,/check},playlist/{collect,add-song},album/collect,signature/{authorize,revoke}}` | `qishui_extra.rs` 1,257 行（SEO 歌词/播放 + 网页搜索/推荐流 + 评论读写 + 喜欢/收藏/加歌 + 签名桥）· `handlers.rs` +约 700（12 个 handler + 分发 12 臂 + body 白名单）· `lib.rs` +`qishui_extra` 字段 + 契约测试 · 11 条回放 · 录制器 `scripts/record-qishui-extra.js` · fixture 11 条 · `package.json` +2 · `ci.yml` +2 |
| 第六十刀 | `/api/spotify/{search,recommendations,user/playlists,playlist/tracks,album/detail,lyric,song/url,song/like{,/check},album/like{,/check},playlist/{add-song,collect,create}}` | `spotify_extra.rs` 1,268 行（Web API 14 handler + 降级形状）· `spotify_web.rs` 263 行（token/刷新/限流）· `handlers.rs` +约 700（14 handler + 分发 + body 白名单）· 契约测试 · 14 条回放 · 录制器 `scripts/record-spotify-extra.js` · `package.json` +2 · `ci.yml` +2 |
| 第七刀 / 第六十一刀 | `/api/spotify/client/{cdp-status,command,launch,media-key,minimize,play-track,player,probe,state,uia}` | `spotify_ws.rs` 631 行（`WsCdpTransport` + `WsCdpSession` + `SystemCdpHost` + 6 条本机假 CDP 单测）· `handlers.rs` +197（10 handler + `spotify_cdp_call` + 分发 10 臂）· `lib.rs` +`spotify_cdp` 字段 + 10 条降级契约测试 · `Cargo.toml` +`tokio-tungstenite 0.24`；无录制器、无 fixture（JS 侧桩不出确定性输入） |
| 第六十二刀 | `/api/spotify/setup/diagnostics` | `spotify_diagnostics.rs` 514 行（七项检查 + 429 冷却早退 + 2 单测）· `spotify_web.rs` +36（进程内 429 记录）· `handlers.rs` +18（handler + 分发一臂）· `lib.rs` +新增契约测试（7 项 id 顺序）· 无录制器（同一批 `/v1/me*` 探针已由 `spotify-extra` fixture 覆盖形状） |
| 第六十六刀 | Cuefield 窗口层部件（3 模块，1,113 行 Rust） | `transition_router.rs` 396 · `musical_profile.rs` 534 · `boundary_evidence.rs` 183 · 回放 78 条 · 录制器 `record-cuefield-transition-parts.js` |
| 第六十七刀 | Cuefield 配方层（3 模块，3,399 行 Rust） | `recipe_planner.rs` 2,593 · `lyric_link.rs` 318 · `transition_artifact.rs` 488 · 回放 49 条（636 KB）· 录制器 `record-cuefield-recipes.js` |
| 第六十八刀（已提交 `a25dada`） | Cuefield 窗口规划 + 桥接规划（2 模块，3,511 行 Rust） | `transition_window_planner.rs` 2,944 · `bridge_planner.rs` 567 · 回放 32 条（729 KB）· 录制器 `record-cuefield-windows.js`；顺带修 `pick_anchors` 的 null/undefined 混淆 |
| 第六十五刀 | Cuefield 候选层（3 模块，2,132 行 Rust） | `adapter_mineradio.rs` 624 · `transition_evaluator.rs` 642 · `section_candidates.rs` 866 · 回放 17 条（635 KB）· 录制器 `record-cuefield-candidates.js` |
| 第六十四刀 | Cuefield 数据层（5 模块，2,330 行 Rust） | `planner_contracts.rs` 157 · `lrc_anchors.rs` 343 · `cue_profile.rs` 642 · `shadow_diagnostics.rs` 422 · `structure_map.rs` 666 · 回放 21 条（`cuefield-data-cases.jsonl`）· 录制器 `record-cuefield-data.js` |
| 第六十九刀（本刀） | Cuefield 入口桥 + `/api/cuefield/transition` | `mineradio_bridge.rs` 1,752 行 · 回放 26 例（645 KB）· 录制器 `record-cuefield-bridge.js` 219 行 · `handlers.rs` +164（FileBeatMapCache + handler + 分发 + body 白名单）· `lib.rs` 契约测试 1 条 · **125/125，0 条 501** |
| 第六十三刀 | `/api/custom-source/resolve` | `custom_source.rs` 150 行（trait + 进程级注入点 + quality 直译 + 2 单测）· `handlers.rs` +45（handler + 分发一臂 + body 白名单）· `lib.rs` +契约测试（无解析器 / 注入透传 / 错误 502）· 无录制器（解析器在桌面侧，服务端只转发） |

第三十九刀的手法值得记一笔：这条路由的映射是 `if (pn === …) { … }` 里的**内联表达式**，
没有具名函数可切，录制器改用「按 `if (pn === …)` 定位 + 同一套花括号配平切出整块 + 包一层 IIFE
再 eval」（块里有一句裸 `return;`，不包 IIFE 会从工厂函数直接返回）。于是 `expect` 仍然是
JS 自己算的，不是手抄复述。变异 8 处全红。

第五十一刀补记：三条语句的路由照样值得录制 —— 真正容易错的是
「`saveCookie('')` 在请求**之后**」「没有 cookie 也发一趟」「crypto 空串落成 eapi」这三处，
其中 eapi 那一处**没有任何运行时症状**（上游 404 被 `catch {}` 吞掉），
所以额外在 `netease_request-cases.jsonl` 里钉了一条 `/api/logout` 请求构造。

第五十二刀补记（重要）：这一刀顺手查明 **JS 自己两处「汽水登录判定」不一致**。
`qishui-api.js` 的 `qishuiCookieHasLogin` 正则是 `(字段表)=`，到等号为上；
`qishui-qr-login.js` 的 `hasLoginCookie` 是 `(字段表)=[^;\s]+`，要求等号后有值。
于是 `sessionid=`（键在、值为空）在 api 层判**已登录**、在扫码层判**未登录** ——
两边注释都写着「必须保持同步」，实际并不一致。
Rust 侧只能各自照抄：`qishui_qr_login::has_login_cookie` 保留 `[^;\s]+`
（扫码链的 `confirmed` 判定依赖它），`platform_capabilities::api_has_login_cookie` 不带
（能力表用的是 api 层那版）。**统一任何一边都是引入回归**，core 单测
`api_layer_and_qr_layer_disagree_on_empty_value` 专门钉住这个分歧。
另一个手法收获：fixture 除了存 `result` 还存 `bodyText`（JS `JSON.stringify` 原文），
Rust 拿 `serde_json::to_string` 逐字节比 —— `Value` 的 `PartialEq` 不看键顺序，
少了这一层，把字段挪个位置是不会变红的（变异 M7 验证：挪 `playlists` 到末尾立刻红）。

第五十三~五十五刀补记：

- **`Number` 形状的数字**：`js::json_number` 是这一轮抽出来的公共件。`JSON.stringify(1)` 给 `"1"`，
  而 `serde_json` 把 `1.0_f64` 写 `"1.0"`；ipwho.is 的经纬度恰好是整数值时，逐字节比立刻暴露。
- **天气 radio 被时区卡住**：`buildWeatherRadio` 里 `buildWeatherMood(weather)` 用
  `new Date().getHours()`（**本地**时区）。core 不依赖 chrono，也没有可靠的「当前时区」来源，
  所以 `/api/weather/radio` 暂不接 —— 硬塞一个 UTC 小时会让凌晨的 mood 判成白天，比 501 更糟。
- **播客这两条的 `limit` 区间不一样**：`podcast/hot` 是 6~30、`podcast/programs` 是 10~60，
  两套 clamp 各写一份（变异 P2 就是把后者的区间换成前者，立刻红）。
- **`send_weapi`**：`dj_hot` / `dj_detail` / `dj_program` 三条上游形状完全一致，
  抽成一个函数，`dj_hot` 改走它 —— 25 条 hot 回放在改完后仍然全绿。

## 5. 文档地图

| 文档 | 定位 | 是否现行 |
|---|---|---|
| `README.md` | 面向用户：v3.3.0 发布版 | ✅ 现行（发版用） |
| `docs/STATUS.md` | 本页：进度与下一步 | ✅ 现行，**先读这份** |
| `docs/REWRITE-PLAN.md` | 方案 v2 + 施工日志（§7.2） | ✅ 现行，按节检索 |
| `docs/REMAINING-PLAN.md` | P3–P6 落实方案（现状证据 / 先例链接 / 刀序 / 验收 / 止损；用户四项拍板） | ✅ 现行，P3 起开工前必读 |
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

## 0.42 第七十七刀：P4-6 整桌模式 runtime 移植（2026-12-12，本刀提交）

把 Electron 的整桌模式 main-process 实现搬成 Rust，语义对齐 `desktop/full-desktop-mode-runtime.js` +
`desktop/desktop-native-icon-layer-runtime.js`（含内嵌 C# guard）与 `tests/desktop-native-icon-layer-runtime.test.js` 的断言。

**关键语义（与「隐藏图标」相反，已纠正）**：整桌模式不隐藏 Explorer 图标，也不自绘图标层；而是
① 用 `SetLayeredWindowAttributes(COLORREF(0),255,LWA_COLORKEY)` 把 `SysListView32` 背景色键透明，
② `LVM_SETBKCOLOR(CLR_NONE)` 去掉图标标签底色，
③ 主窗 `SetParent` 到 `SHELLDLL_DefView` + `SetWindowPos(HWND_BOTTOM)` 压在图标层之下；
进入前快照 ListView 可见性/ExStyle/背景色，退出按「背景 → 透明 → 可见性」恢复，跨进程消息一律
`SMTO_ABORTIFHUNG` + **500ms**（C# guard 的 `DESKTOP_ICON_LAYER_BACKGROUND_*_TIMEOUT`）。

**落点**：
- `crates/mineradio-native/src/desktop_mode.rs`（1456 行）：`IconHost` 枚举与校验（pid/tid/根类，
  `GetParent(list)==view && GetAncestor(list,GA_ROOT)==host`）、`IconLayerGuard::attach/restore/set_icons_visible`、
  `attach_main_to_icon_host`/`detach_main_from_icon_host`/`keep_main_at_bottom`/`host_is_current`，ACK JSON 字段与
  `parseNativeIconLayerLayout` 一致（`compositionMode:"layered-color-key"`、`nativeBackgroundKeyApplied` 等）。
- `src-tauri/src/p3/desktop.rs`（1034 行）：`Disabled/Overlay/Coexist` 状态机（默认 `Overlay`，与 `main.js` 的
  `overlayMode:true` 一致；`payload.mode==="coexist"` 才进完整 guard）、快照/还原窗口、`desktopIconsVisible`
  独立开关（默认 true，显隐写 `%TEMP%/mineradio-desktop-icons-hidden.flag` 供崩溃恢复）、60ms 指针轮询
  （`softwareLocked && !hover` → 鼠标穿透）、250ms guard 轮询（`keep_main_at_bottom` + host 失效重绑）、
  `build_status` 与 `p3::window` 的锁/hover 状态合并。
- `src-tauri/src/bridge/commands_p3_desktop.js`（265 行）：覆写 `setWallpaperMode`/`updateWallpaperMode`/
  `getWallpaperModeStatus`/`onWallpaperModeState`（200ms 轮询 diff）/`setDesktopIconsVisible`/
  `updateDesktopIconShields`；`backdrop:"mineradio"` 仍回退给 wpe 的旧实现。
- `p3/wpe.rs` 的 `wallpaper_mode_set` 改为委托 `p3::desktop::desktop_mode_set`（`backdrop:"mineradio"` 仍拒绝），
  旧「隐藏图标 + 挂 WorkerW」分支整体退役；新增 5 条命令进 `build.rs` 清单、`capabilities/default.json`、
  `generate_handler!`，`p3-wire.js` 的同步只多生成了 5 个 autogenerated 权限文件。

**验证**：`nextest` desktop+native **249/249**（1 skipped 为既存真实桌面探针）；全量闸门 **10/10**、
**1197 tests / 1197 passed**；`bridge-count.js` 仍 **130/130**；`p3 commands=111 handlers=140`。

**已知偏差**：
- 无 PowerShell 子进程/命名管道 RPC：C# guard 改为进程内 Win32，控制协议行解析（`L|/V|/Z|/Q`）保留但无传输层。
- 图标盾形窗口（shield HWND）未做：只做矩形清洗（裁视口/64 上限/DIP→物理）并写入状态；
  `iconRevealRects` 来源是渲染端上报而非原生 `LVM_GETITEMRECT`（原生侧只读坐标，宽高 0）。
- `workArea == bounds`、`safeInsets` 全 0、`display_id` 固定 0（Tauri `Monitor` 不暴露工作区）。
- 恢复熔断简化：host 失效 250ms 立即重绑，失败 fail-closed；没有 Electron 的 12s/2 次熔断窗口。
- 指针穿透没有 `setIgnoreMouseEvents(...,{forward:true})` 的 forward 选项，用 60ms 光标轮询等价实现。
- overlay 路径不隐藏 Explorer 图标（按 lead 澄清改为独立开关），`desktopIconsVisible` 默认 true。

**下一步**：WPE 合成层（desktopCapturer/DWM 缩略图替代）与 `mineradio-wallpaper://` 协议注册；整桌模式真机逐帧对比。

## 0.43 第七十八刀：`mineradio-wallpaper://` 协议（2026-12-12，本刀提交）

**做了什么**：把 Electron `desktop/wallpaper-engine-library.js:888-941` 的 `protocol.handle` 搬到 Rust，
让渲染端壁纸库的预览图/媒体文件走 Tauri 自定义协议。

**落点**：
- `src-tauri/src/p3/wpe.rs`（+838 行）：`wallpaper_protocol_response()`（GET/HEAD、host=`preview|media`、
  token 必须等于最近一次 `snapshot.mediaToken`、id 必须 24 位 hex）、`resolve_media()`（路径必须在
  `project_root` 内、扩展名在 `SAFE_MIME` 表）、`parse_byte_range`/MIME 表逐行照抄 JS；
  新增 `Record.preview` 字段（索引时用 Electron 同款 `first_project_file` 算好，不请求时临时找）；
  16 个单测（method/token/id/kind/200/Range 206+416/HEAD/目录穿越/空文件/MIME/range 语义）。
- `src-tauri/src/main.rs`（+6 行）：`register_uri_scheme_protocol("mineradio-wallpaper", …)`。
- `public/js/modules/07-fx/03-wallpaper-engine-library.js:384`：`wallpaperEngineMediaUrl()` 在
  `window.__TAURI_INTERNALS__` 存在时改用 `http://mineradio-wallpaper.<kind>/...`（WebView2 只拦截
  http(s) 形式的自定义协议；Electron 仍用字面 scheme）。

**验证**（真机，非单测）：
- `nextest -p mineradio-desktop` **230/230**；`-E test(/p3::wpe/)` **27/27**。
- 重启调试版后，在真实页面里 `openWallpaperEngineLibrary()`，DOM 里
  `img[src^="http://mineradio-wallpaper.preview/"]` 全部 `complete && naturalWidth>0`
  （实测 192/1024/526/256/864 px 五张真图），即协议 → 真实项目预览图端到端可用。

**已知偏差**：
- 200 响应整文件读进内存（Tauri 自定义协议响应体是 `Cow<'static,[u8]>`，不能流式）；Range 只读区间。
- 不按 TTL 重扫：只有“完全无快照”时才扫描，避免换 `mediaToken` 让页面已发 URL 全部 404（与 Electron 一致）。
- 字面 `mineradio-wallpaper://` 在 WebView2 页面内不可达（wry 只注册 `http(s)://mineradio-wallpaper.*` 过滤器），
  故渲染端按壳切换 URL 形式；Electron 侧代码路径保持不变。

**下一步**：WPE 合成层（engine 窗口 → 页面内的 DWM 缩略图/抓帧表面，Electron 的
`native-dwm-thumbnail-surface` 替代）；整桌模式真机逐帧对比；shield 窗口。

## 0.44 第七十九刀：WPE DWM 缩略图合成层（2026-12-12，本刀提交）

**做了什么**：把 Electron `desktop/wallpaper-engine-runtime.js` 内嵌的 C# `native-dwm-thumbnail-surface`
helper（约 900 行）移植成 Rust，让壁纸引擎（Wallpaper Engine）场景真正显示在页面壁纸区域，
不再永远回退封面图。

**落点**：
- `crates/mineradio-native/src/wpe_surface.rs`（新增 1052 行）：独立线程 + 消息泵创建顶层
  `WS_POPUP` 窗口（`WS_EX_LAYERED|TOOLWINDOW|NOACTIVATE|TRANSPARENT`，`LWA_COLORKEY` 色键 `RGB(0,1,0)`），
  `DwmRegisterThumbnail(engine_hwnd)` → `DwmUpdateThumbnailProperties`（dest 矩形随宿主窗口、
  60ms 空闲/16ms 变化拍跟随、每 8 拍重申 z-order），`destroy` 时 unregister + `DestroyWindow`。
  **层级照 C# 原样**：不 SetParent；`SetWindowPos(surface, host)` 让 surface 在宿主之下，
  `SetWindowPos(source, surface)` 让 WE 源窗口在 surface 之下（自底向上：源 → surface → 宿主）。
- `src-tauri/src/p3/wpe.rs`（+348/−104）：`capture_host_ready()` 改为真实探测
  (`wpe_surface::composition_available()`，`MINERADIO_WPE_NATIVE_EMBED=1` 仍可强制)；
  `start_native_scene` 建 surface、`stop_scene` 销毁、`shutdown_surface()` 挂到 `RunEvent::Exit`；
  `session_json` 上报 `captureMode:"dwm-thumbnail"`、`dwmSurfaceActive/Ready/RegisterResult/destination`；
  `hide/activate`、ACK `captureReady` 链路全部走真实 surface。
- `crates/mineradio-native/src/dwm.rs`（+18）：`Thumbnail::register_checked` 返回 HRESULT（证据用）。
- `crates/mineradio-native/Cargo.toml`（+4）：新增 `Win32_Graphics_Gdi` feature（`WNDCLASSW` 被 GDI feature
  门控，色键背景需要 `CreateSolidBrush`）；版本与 `Cargo.lock` 未动。
- `src-tauri/src/main.rs`（+4）：`RunEvent::Exit` → `p3::wpe::shutdown_surface()`。

**真机验证**（`E:\mr-target\debug\mineradio-desktop.exe`，CDP 驱动真实页面）：
- `startWallpaperEngineScene({id:'bcd2d679a25f8aa29fa15670',…})` 315ms 返回
  `captureMode:"dwm-thumbnail"`、`dwmSurfaceRegisterResult:"S_OK Thumbnail(1)"`、
  `dwmSurfaceDestination:{0,0,1280,800}`、`dwmSurfaceHelperPid:15600`；engine 进程 `wallpaper64.exe`
  带 `-control openWallpaper -playInWindow "Mineradio Wallpaper <session>"` 启动。
- **像素级证据**：渲染端 ACK 后（真实类 `wallpaper-engine-dwm-active` + 临时隐藏 splash）截图宿主窗口，
  `D:\Temp\wpe-final.png` 里黑洞场景完整显示在 UI 控件之下；未加类时只有 splash 深色背景。
- ACK：`reportWallpaperEngineCaptureResult({captureReady:true})` → `accepted:true`，`followTicks` 约 16/s；
  `hide` → surface 隐藏、`activate` → 恢复；`stop` → surface HWND 已销毁、无残留 WE 窗口（engine 进程常驻
  是 WE 设计）；进程退出（`WM_CLOSE`）→ 宿主/surface 全部 `IsWindow=false`。
- 测试：`cargo test -p mineradio-native` **38 passed / 2 ignored**（ignored 为交互桌面的真机 smoke）；
  `cargo check -p mineradio-desktop` 通过；单测覆盖 ex 样式位、SWP flags 语义、矩形归一化/clamp、
  Visual 缩放→destination 换算。

**已知偏差**：
- 输入/指针转发未做：交互式场景收不到鼠标/键盘（`wpe_pointer_activity` 只写状态）。
- 桌面图标共存层级（`iconHost=Progman/WorkerW(SHELLDLL_DefView)` 分支）未移植；普通顶层宿主不需要，
  `dwmDesktopIconLayering:false` 如实上报。
- surface 圆角未做（C# 用 `SetWindowRgn+CreateRoundRectRgn`），当前整矩形 + 色键。
- 多显示器/DPI 缩放只做每拍重算，未跨 DPI 验证；Win11 未实测（本机 Win10 19045）。
- `R|` 视觉重定位用缩略图 dest 缩放/位移 + opacity 实现，未逐像素比对；glass sampler 仍是失败桩。
- 端到端「从 UI 壁纸库点应用」路径未点击验证（ACK 字段/类名已对齐渲染端代码）。

**下一步**：真实 UI 点击路径回放、指针/输入转发、surface 圆角、Win11 复核；整桌模式逐帧对比。

## 0.45 第七十九刀：P4-6 整桌模式真机收口（2026-12-12，本刀提交）

- **修复**：`crates/mineradio-native/src/desktop_mode.rs` 误把 `SendMessageTimeoutW` 的返回值当消息
  结果；`LVM_GETBKCOLOR` 恒读成 1 → 色键背景校验永远失败 + `WS_EX_LAYERED` 泄漏到 Explorer 图标
  ListView。改为读 `lpdwresult`，并在 `apply_layer()` 失败时按快照回滚背景色。
- **coexist 模式真机可用**：`coexisting:true`、`parentWindowId:65878`（`SHELLDLL_DefView`）、
  `iconLayerMode:"explorer-layered-colorkey"`；`SysListView32` 在 `Tauri Window` 之上，截图
  `D:/Temp/p4-coexist2.png` 桌面图标完整浮在应用之上。
- **overlay 模式**（Electron 生产默认，`FullDesktopModeRuntime({overlayMode:true})` + 透明主窗）：
  经渲染端真实路径（`fx.wallpaperMode=true` → `applyWallpaperModeState`）验证——窗口全屏、
  页面 `body.desktop-wallpaper-mode.desktop-backdrop-desktop` 生效、背景透明，桌面壁纸与图标透出
  （`D:/Temp/p4-ui-overlay.png`）；退出恢复 1280×800、body 类名清空、图标可见（`p4-ui-exit.png`）。
- 闸门：10/10，**1216 tests**；两 crate `cargo check` 干净。
- 未做：图标点击穿透 / 指针转发真机回放、双屏与 DPI、与 Electron 逐帧对比。

## 0.46 第八十刀：P4-7 Spotify 客户端探测宿主（2026-12-12，本刀提交）

- 新增 `crates/mineradio-native/src/spotify_probe.rs`：按 Electron `desktop/spotify-client-probe.js`
  的同一路径（PowerShell 5.1 + WinRT，一次 `-File` 调用 + UTF-8 BOM + 8s 超时）实现——
  `read_media_sessions()`（GlobalSystemMediaTransportControls 全量会话：appId/status/曲目/进度/时长）、
  `send_media_key(kind)`（`keybd_event` 成对发 VK_MEDIA_*）、`is_client_running()`（Toolhelp 快照找
  `Spotify.exe`）；`parse_sessions` 容错单对象/数组/空表。
- 未搬：debug-port 启动/存取（服务端 CDP 路由已有）、窗口最小化/抑制轮询（无消费方，Electron 也未接线）。
  本层是**探测宿主**，不是 UI 功能，故不新增桥命令（前端零引用，与 Electron 基线一致）。
- 验证：`cargo check -p mineradio-native` 干净；`nextest -p mineradio-native -E "test(spotify_probe)"`
  **7/7 PASS**（含真机 SMTC 往返）；全量闸门 10/10，**1223 tests**。
- 另：E: 盘 target 打满（0.1 GB 余量）导致闸门磁盘错误；已停掉旧进程、清掉 `E:\mr-target`，
  `ztest/cargo.bat` 的 `CARGO_TARGET_DIR` 改指 `D:\mr-target`（D: 剩余 702 GB）。

## 0.47 P4 验收记录汇总（2026-12-12）

逐项证据、重放命令与残项见 **`docs/P4-VERIFICATION.md`**。本轮补验：
全屏（1920×1080 无边框，`p4-fullscreen.png`）、游戏模式（真实 HKCU：Children `Type=1/Flags=17/Revision=2639`，
Parents `Children` 多字符串；关闭后两键删除）、Spotify 探测宿主（7/7）。
WPE 协议已用本机真实库补验（24 个项目：预览 `<img>` 1024×1024、媒体 `<video>` 3.8s/814×720，见 §2.5）。残项：Electron 逐帧对比、图标点击穿透（Electron 亦未接线）、多屏/DPI、Win11 圆角、Halo/HID 真机。

## 0.48 第八十一刀：汽水扫码登录「确认后仍停在等待」修复（2026-12-12，本刀提交）

- 现象：汽水音乐扫码，手机端已确认（上游也收到登录请求），MR 侧一直等到二维码过期，
  始终不进登录态（用户 2026-12-11 报告）。
- 根因：`mineradio-core` 的 `QrLogin` 构造期把配置读进内存副本；`check_qr_connect` 里
  `auth.check_qr_connect()` 返回后，宿主 `QishuiAuthHost::patch_config` 已把会话 cookie 写进
  `.qishui-qr-login.json`，但 `has_login_cookie(config.cookie)` 读的还是扫码前的空 cookie，
  `confirmed` 恒为 false，前端只能一直轮询到过期。对照 `server/qishui-qr-login.js`：JS 的
  `config` 是共享对象（`auth.configure({updateConfig})` 写回同一对象），所以原版没有这个时序问题。
- 修复：`QrLogin::sync_config_from_store()`——`await` 返回后重读配置文件；磁盘上还没有文件时
  什么都不做（保住构造期 `initialConfig` 覆盖与 `clear()` 刚抹掉的值）；重读走静默解析，
  坏配置警告仍只在构造期发一次。
- 回归测试：`crates/mineradio-core/tests/qishui_qr_login_recorded.rs` 新增
  `check_sees_cookie_patched_by_host_mid_check`（MockAuth 在 check 的 await 期间模拟宿主
  `patch_config` 写入 `sessionid_ss=abc; uid_tt_ss=def`，断言 `data.confirmed===true`、
  `get_status().loggedIn===true`、`get_cookie()` 含新 cookie）；`qishui_qr_login` 2/2 PASS。
- 顺带：`tests/spotify-bundled-login.test.js` 在仓库根真实存在 `.spotify-credentials.json`
  （应用内保存 Spotify 凭据后产生）时会误判 `configSource`，改为测试期间临时挪开、退出还原。
- 闸门：10/10，**1224 tests**；bridge 130/130、parity 125/125 不变。

## 0.49 第八十二刀：全部退出没清 WebView2 登录态（2026-12-12，本刀提交）

- 现象：单平台「退出」能真正清掉登录（下次要重新扫码），但「全部退出」后下次打开登录窗会
  自动登回旧账号（用户 2026-12-12 报告）。
- 根因：单平台退出走「服务端 logout + 桥 `clear<Provider>MusicLogin`」两半——服务端清
  cookie 文件，桥清 WebView2 profile 里的登录 cookie；「全部退出」（`logoutAllAccountsAndResetEasterEgg`）
  只调了四个服务端 logout，没调桥的 clear，WebView2 里的会话还在。
- 修复：`public/js/modules/08-account/04-user-modal-logout.js` 增加 `clearDesktopProviderLogin()`
  （按 provider 调 `clearNetease/QQ/Kugou/Qishui/SpotifyMusicLogin`，带存在性判断，Electron 下自然 no-op），
  并把它并入全部退出的 `Promise.allSettled`。
- 偏差：这是对冻结前端（v3.3.0）的**有意修补**（Electron 同样存在该 bug，但 Electron 没有这些桥命令，
  行为保持原样）；已在 HANDOFF §20 记录。
- 验证：`node --check` 通过；全量闸门 10/10（js 步骤含 provider 静态检查），1224 tests 不变。

## 0.50 第八十三刀：P5-1 打包链（NSIS 当前用户安装 + resources）（2026-12-12，本刀提交）

- 目标（`docs/REMAINING-PLAN.md` §3.3 P5-1）：`tauri bundle` 配置 → 本地出 Setup.exe（默认 NSIS 页）
  → 干净 Win 安装 → 启动 → `desktop:probe` 17/17。
- `src-tauri/tauri.conf.json`：`bundle.active=true`、`version` 3.3.0、`targets=["nsis"]`、
  `windows.nsis`（`installMode="currentUser"`、`languages` 6 个 NSIS 语言覆盖 7 个 locale、
  `displayLanguageSelector=true`、`lzma`）、`resources` 映射：
  `../public→public`、`../server/qishui-auth-v6→server/qishui-auth-v6`、
  `../build/apple-music-native/windows→apple-music/windows`、`icons→icons`。
- 产物：`npx tauri build --bundles nsis`（release 1m45s）→
  `D:\mr-target\release\bundle\nsis\Mineradio_3.3.0_x64-setup.exe`（15.69 MiB，含 resources；无 resources 时 7.67 MiB）。
- 验收证据：
  - `/S` 静默安装到 `%LOCALAPPDATA%\Mineradio`（用户级，57 MB），目录含 `public/`、`server/qishui-auth-v6/`、
    `apple-music/windows/`、`icons/`、`uninstall.exe`；
  - `ztest/probe-desktop-ipc.js` 对安装版连跑两次 **17/17、0 失败**（含窗口状态/全屏/圆角/桥接/彩蛋/退出）；
  - **自包含验证**：把安装目录整份复制到 `D:\Temp\mr-clean-test`，临时把仓库 `public/` 改名藏起，
    从复制目录启动 —— 页面正常加载（title=Mineradio、`window.desktopWindow` 在场），证明资源来自安装包而非仓库回退；
  - 卸载干净（`uninstall.exe /S` 后目录消失）。
- 两个坑（都已写进探针）：
  1. 关闭行为是持久偏好（共用 `%APPDATA%\Mineradio`）：偏好为 `tray` 时 `window.desktopWindow.close()`
     只隐藏窗口、进程故意不退，探针会误判「window_close 后进程还活着」。探针关闭步骤先
     `setCloseBehavior("exit")` 再 `close()`。
  2. 启动 splash 未退场时 `body` 背景/圆角读数是过渡态（`rgb(0,0,0)`、`clipPath=none`），探针先等
     `#desktop-window-shell` 出现且 `body.splash-active` 退场。
- 未做（留给 P5-2/3）：`artifactName`/`win.executableName` 与 Electron 产物命名对齐（当前默认
  `Mineradio_3.3.0_x64-setup.exe`）、NSIS 自定义页 7 语言（产物命名在 P5-2 换模板时一起收）。
- 验证：全量闸门 10/10（1224 tests）。

## 0.51 第八十四刀：P5-2 NSIS 自定义安装器（2026-12-12，本刀提交）

- 目标（`docs/REMAINING-PLAN.md` §3.3 P5-2）：把 Electron 的 NSIS 自定义安装器移植到 Tauri 打包链：
  7 种语言、目录页固定盘逻辑、旧卸载器隔离/清理、语言码落盘、产物命名对齐 Electron。
- 做法：Tauri v2 的 `installerHooks` 只有 PRE/POSTINSTALL、PREUNINSTALL 三个宏，做不出自定义页面，
  所以按 §3.4 止损**整替模板**：`src-tauri/windows/installer.nsi`（2194 行）以本地 CLI 2.13 对应的
  tauri-bundler 官方 `installer.nsi` 为基线，保留 WebView2 bootstrapper、currentUser 安装、资源安装、
  注册表/卸载注册、`/P /NS /UPDATE` 等全部原逻辑，只替换页面与自定义 Function（注释中英双语，风格同仓库）。
- 页面：欢迎页自绘（7 语言下拉 + 安装位置说明）、目录页自绘（固定盘默认 + 桌面快捷方式勾选）、
  finish 页官方模板加主题色；`tauri.conf.json` 加 `bundle.windows.nsis.template="windows/installer.nsi"`、
  `displayLanguageSelector=false`（语言在自绘欢迎页选）。
- 7 语言（用户拍板不降数）：`zh_cn`/`zh_tw`/`zh_hk`/`en_us`/`es_es`/`ja_jp`/`ru_ru` ↔ NSIS LCID
  2052/1028/3076/1033/3082/1041/1049。NSIS 只有 6 个 MUI 语言资源（没有香港中文），`zh_hk` 复用
  TradChinese 文案，但落盘语言码仍是 `zh_hk`。静默参数：`/S`、`/LANG=<lcid>`、`/APP_LANG=<code>`、
  `/D=<dir>`（必须最后、不带引号）、`/UPDATE`、`/NS`。
- 语言标记：显式语言（页面选择或 `/LANG=`/`/APP_LANG=`）写**两处** ——
  `%APPDATA%\Mineradio\.installer-language`（`src-tauri/src/commands.rs:375-397` 读）与
  `$INSTDIR\userdata\.installer-language`（Electron 兼容）；裸 `/S` 无显式语言不写标记
  （与 Electron `customInstall` 同规则），静默更新不覆盖旧标记。
- 目录页固定盘：默认 = 第一个非系统本地固定盘（本机 `D:`）；没有 D 盘时回退系统盘（`$WINDIR` 前两位，
  不写死 `C:`）。显式 `/D=` 先规范化（`E:`→`E:\Mineradio`、`E:\Games`→`E:\Games\Mineradio`），
  再按 `MineradioGetInstallDirProblem` 校验：C 盘但存在其它固定盘（1）/ 末级不是独立 Mineradio 文件夹（2）/
  已有文件的非专属目录（3）→ 交互弹窗中止、静默 `SetErrorLevel 2` 退出；已有安装（注册表位置 +
  归属标记 `.mineradio-install-root`）可沿用。
- 旧卸载器隔离：`MineradioDisableUnsafeOldUninstallers` 读旧 Electron 的 4 组注册表位置
  （HKCU/HKLM × `Software\<APP_GUID>` / Uninstall 键），能沿用的保留；目录已不能认领的删旧卸载器文件
  并摘掉两组键，避免新旧卸载器同时删文件、ARP 里出现两个 Mineradio。
- 产物命名：Tauri v2 没有 `artifactName`；`scripts/rename-nsis-artifact.js` 构建后把
  `Mineradio_3.3.0_x64-setup.exe` 拷成 `Mineradio-3.3.0-Setup.exe`（读 `tauri.conf.json` 的
  productName/version，支持 `--dir` 与 `CARGO_TARGET_DIR`；拷贝而非移动，Tauri 默认名给 CI 用）。
- 验收证据（本机 2026-12-12）：
  - 构建：`CARGO_TARGET_DIR=D:/mr-target npx tauri build --bundles nsis` 成功；产物
    `D:\mr-target\release\bundle\nsis\Mineradio-3.3.0-Setup.exe`，`ls -l` = 16445597 bytes（15.68 MiB），
    resources（public/server/apple-music/icons）仍在。
  - 安装验收 harness（`D:\Temp\p52\run-tests-v3.ps1`，真装真卸）**60/60 PASS**：
    A 默认目录/卸载 5 项；B 7 语言 × 6 项（安装退出码、InstallLocation=目标目录、两处 marker 内容、
    静默不写原 `MineradioLanguage` 注册表值、卸载干净）；C 静默更新 3 项（沿用旧目录 + 不覆盖 marker）；
    D 非法目录 2 项（`C:\Windows\System32` exit 2、预置文件目录 exit 2 且不写任何文件）；E 旧卸载器隔离 6 项
    （伪造旧 appId 键 + 假卸载器 + 无关文件，验证旧键/假卸载器被清、无关文件保留、新卸载器可用）。
  - 冒烟：安装版启动后 CDP probe `window.desktopWindow.getLoginEasterEggStatus()` 返回
    `{"ok":true,"gateVersion":"world-peace-v1","unlocked":false,"resetComplete":true}`（冒烟脚本 6/6）。
  - 闸门：`node scripts/gate.js` 10/10，**1224 tests**。
- 坑：
  1. NSIS 的 `$0-$5` 是**所有函数共享**的全局寄存器，被调函数会覆盖它们。初版照抄 Electron 的
     `MineradioUseRegisteredInstallDir` 时踩中：`ReadRegStr $0` → `Call`（内部用 $0-$5）→ 再 `Push "$0"`，
     推的是垃圾 → 静默更新不沿用旧目录（C3 一直 FAIL）。修法：跨 Call 的路径/标志一律放进 `Var`；
     同批修了 `ExistingInstallPathCanBeAdopted`、`RegisteredInstallDirCanBeAdopted`、
     `OldInstallPathNeedsQuarantine`、`DisableUnsafeOldUninstallers`。
  2. 模板文件必须 UTF-8 **no BOM**：makensis 会把 BOM 当脚本首字符，报 `!ifmacrodef: open at EOF`。
  3. `/D=` 必须是最后一个参数且不带引号；PowerShell 里 `@('/S','/D=' + $dir)` 的逗号优先级坑会把路径
     拆成两个参数，NSIS 收到空 `/D=` 落默认盘（验收脚本已改为单字符串参数）。
  4. 静默拒绝非法目录用 `SetErrorLevel 2; Quit`，不要 MessageBox（自动化会挂住）；卸载 `uninstall.exe /S`。
- 遗留/风险：`zh_hk` 的 MUI 文案复用 TradChinese（语言码仍落 `zh_hk`）；7 语言文案是机器翻译后人工过一遍，
  仍建议母语校对；未在干净 Windows 虚拟机验证（与 P5-1 同限制）；自定义页为 Win32/NSD 自绘控件，
  键盘可达性只覆盖 Tab/空格/Enter 基本路径；`template` 能力依赖 tauri CLI 2.13（本机构建已验证生效）。
- 验证：全量闸门 10/10（1224 tests）。

## 0.52 第八十五刀：P5-3 Windows CI + 第三方声明（2026-12-12，本刀提交）

- 目标（`docs/REMAINING-PLAN.md` §3.3 P5-3）：GitHub Actions 跑通 Tauri 产物链（编译 → 冒烟 → NSIS 安装包），
  并让 `NOTICE.md` / `docs/THIRD_PARTY_PORTS.md` 覆盖 Rust/Tauri 依赖。
- CI：新增 `.github/workflows/tauri.yml`（push/PR `main` + 手动触发；`windows-latest`、45 分钟超时、actions 全部 pin SHA）：
  checkout → setup-node 22（npm cache）→ rust-toolchain stable → rust-cache → `npm ci --ignore-scripts`
  （只要 `@tauri-apps/cli`，不拉 Electron 340MB）→ `cargo build --release -p mineradio-desktop --locked`
  → `node scripts/ci/tauri-smoke.mjs target/release/mineradio-desktop.exe` → `node scripts/gen-notice-rust.mjs --check`
  → `npx tauri build --bundles nsis` → `node scripts/rename-nsis-artifact.js --dir target/release/bundle/nsis`
  → 上传 artifact。
- 冒烟脚本 `scripts/ci/tauri-smoke.mjs`：以 `MINERADIO_WEBVIEW2_DEBUG_PORT`（随机 9300-9399）起 exe，轮询 `/json/list`，
  从页面 URL 反查本地服务端口，`GET /api/app/version` 并与 `package.json` 的 version 比对（不一致即红），最后杀进程。
- NOTICE：`scripts/gen-notice-rust.mjs` 用 `cargo metadata --locked` 从 workspace members 遍历依赖闭包，生成
  `NOTICE-RUST.txt`（526 crates，0 UNKNOWN；`--check` 供 CI 用）；`NOTICE.md` 增「Rust Crates」小节；
  `docs/THIRD_PARTY_PORTS.md` 增「Tauri native layer（reimplemented, no upstream source）」小节。
- 版本修复（冒烟抓出的真 bug）：安装版没有 `package.json`，`/api/app/version` 回退成 `2.2.0`。两处修：
  1) `src-tauri/tauri.conf.json` resources 增加 `"../package.json": "package.json"`；
  2) `src-tauri/build.rs` 解析 `tauri.conf.json` 的 `version` 注入 `MINERADIO_APP_VERSION`，`main.rs` 启动服务前设置
     `MINERADIO_VERSION`（edition 2021 内 `std::env::set_var` 可安全调用），不再依赖 cwd。
  修复后冒烟 PASS `version=3.3.0`。
- P5-4 离线端到端（本刀一并验证，`latest.yml` live 拉取被 GitHub 网络限制卡住）：`MINERADIO_UPDATE_MANIFEST=D:/Temp/update-test.json`
  （version 9.9.9，`release.htmlUrl` 指向 GitHub Releases tag）启动 → `GET /api/update/latest` 返回 `updateAvailable=true`、
  `latestVersion=9.9.9`；前端更新提示出现（`#update-entry` class `update-entry available`，hero「P5-4 端到端测试版本」），
  stub `window.desktopWindow.openUpdatePage` 后点 `#update-primary-btn` 打开对应 GitHub Releases URL，状态 `opened`。
- 清理：测试用的 `u4.json` / `u5.json` / `update-test.json` 已删，安装版进程已杀；随后重建，避免用旧 exe 误测。
- 限制（记录在案）：本机无 GitHub 网络，`tauri.yml` 尚未在 Actions 上真跑；`docs/update/latest.yml`（GitHub raw 回退路径）
  只用录制 fixture 验证解析，未做 live 拉取；干净 Windows 虚拟机安装仍未验证（P5-1/P5-2 同限制）。
- 验证：全量闸门 10/10（1224 tests）；`mineradio-native` clippy 5 个告警已顺手清掉（文档列表符、`POINT`→`Point`、
  `%` 判零改 `is_multiple_of`）。

## 0.53 分支更名：Electron / Tauri（2026-12-12，本刀提交）

- 用户指令（2026-12-12）：`main` 更名 `Electron`，`tauri-rewrite` 更名 `Tauri`，并把 `Tauri` 设为默认主分支。
- 远端（GitHub API，与本地 ref 同步）：`main` → `Electron`（HEAD `7c493f0`，Electron 架构终版结档 `v3.3.0`）；
  `tauri-rewrite` → `Tauri`（HEAD `076171d`）；仓库 `default_branch = "Tauri"`。本地 `origin/HEAD` 指向 `origin/Tauri`，
  两个本地分支的 upstream 已改到新名字。
- CI 触发器同步：`tauri.yml` / `ci.yml` / `qa.yml` / `coverage.yml` / `codeql.yml` / `actions-security.yml` /
  `npm-audit.yml` / `dependency-review.yml` / `pr-governance.yml` 的 `branches: [main]` → `[Tauri]`；
  Electron 专属的 `electron-integration.yml` / `windows-build.yml` → `[Electron]`（保留归档后再跑的能力）。
- 后续：P6 不再有「tauri-rewrite 并入 main」这一步——`Tauri` 就是主分支；`Electron` 分支仅作归档/对照，
  迁移文档与 README 里的分支名按此口径更新。

## 0.54 P6 切换（第一段：归档与口径）（2026-12-12，本刀提交）

- 分支：`main` → `Electron`（HEAD `7c493f0`，与 `v3.3.0` 同提交，tag `v3.3.0-electron-final` 已推送）；
  `tauri-rewrite` → `Tauri`（HEAD `a62971f` 起），GitHub 默认分支 = `Tauri`；CI 触发器已按新分支名改。
- DoD（`docs/REWRITE-PLAN.md` §11）逐条标注：已完成 7 条（安装器 7 语言、125 路由、壁纸引擎、更新提示、NOTICE、Electron 归档 tag 等）；
  未完成集中在「观感逐帧对比、Win11、双壳 QA、public/ 签字」。
- `public/` 与 v3.3.0 有 4 个文件差异（均为修 bug / Tauri 适配，未签字）：
  `07-fx/03-wallpaper-engine-library.js`（自定义协议在 WebView2 的 http 形态）、
  `08-account/03-login-modal-flows.js`（异步 gate 把已打开的登录抽屉关掉）、
  `08-account/04-user-modal-logout.js`（全部退出补清 WebView2 cookie）、
  `css/modal.css`（登录卡品牌色/中缝线/AM 提示重叠，提交 `3880a7c`）。
- `cargo-deny`：补 `deny.toml`（GPL-3.0-only 白名单等）并把 `serde_json`/`serde`/`pin-project-lite` 升级到无 RUSTSEC 的版本；
  `cargo deny check` 四类全绿。
- 用户 2026-12-12 **已签字保留** `public/` 4 处差异（不算回归；L3 哈希守卫显示这 4 处为签字例外）。
- 待用户执行：装 `Mineradio-3.3.0-Setup.exe` 验收整桌模式与登录观感；P6 双壳 QA 进行中。

## 0.55 P6 双壳 QA（2026-12-12，本刀提交）

- `qa/` 壳无关化：新增 `qa/shell.js`（`MINERADIO_QA_SHELL=tauri|electron` 选择、启动、CDP target 等待、整树收尸），
  `qa:lyrics:tauri` / `qa:desktop:tauri` 脚本；Tauri 侧 QA 隔离新增
  `MINERADIO_STARTUP_QA_USER_DATA`（主窗 `data_directory` + 登录窗沿用）、`_HIDDEN=1`（`.visible(false)`）、
  `_EXIT_MS`（兜底自退，上限 120s），未设环境变量时正常启动路径不变。
- 结果（全部 PASS，无跳过）：`qa:lyrics` Electron / Tauri（6 词、seam `outCam 17.2/outDur 0.22/in1/out1`、ghost 0）、
  `qa:desktop` Electron / Tauri（`phase:"interactive"`、Tauri `iconCount:74`、`iconShapeActive:true`、恢复 `phase:"disabled"`）。
  两次整桌 QA 后确认 explorer 响应、无残留进程（截图 `qa/.tmp/desktop-restored-final.png`）。
- 真产品 bug：无。所有失败均为 QA 脚本假设（Tauri 服务端口非固定 3xxxx、Tauri 启动时序、隐藏窗 transition 冻结），
  已就地修正；`public/`/`server/`/`bridge/` 未改。
- 提交：`af3b3e0`（主）+ `5b5d13a`（隐藏窗 seam 稳定化），已推送；闸门 10/10（1224 tests）。

## 0.56 整桌模式顶部「Mineradio」灰条修复（2026-12-12，本刀提交）

- **现象**：整桌模式（透明覆盖层）顶部**偶发**一条 ~31px 浅蓝系统标题栏，左侧图标 + 黑字「Mineradio」，盖在壁纸/桌面图标之上、页面 UI 之下。
- **根因**：Tauri/wry 用 `DwmExtendFrameIntoClientArea(-1)` 实现逐像素透明；DWM 仍在「扩展边框」里画窗口的**非客户区标题栏**，页面顶部恰好透明，于是这条 DWM 标题栏就露出来。DWM 在 resize / 全屏切换后会**异步**按缓存 frame 重画一次，所以表现为「时有时无」。
- **排除**：去 `WS_CAPTION`（style 已到 `0x14000000`）、`DWMWA_NCRENDERING_POLICY=DISABLED`、清空 `WM_SETTEXT` 后条都还在 → 不是实时标题文字，是 DWM 合成层。
- **修法**（`crates/mineradio-native/src/dwm.rs::strip_caption`）：
  1. `DwmExtendFrameIntoClientArea(hwnd, {0,0,0,0})` 把扩展边框收回；
  2. **每次**都发 `SetWindowPos(SWP_FRAMECHANGED)`（之前只在样式位变化时发，所以 resize 后不生效）；
  3. `RedrawWindow(RDW_INVALIDATE|RDW_FRAME|RDW_UPDATENOW)` 强制立刻重画非客户区；
  4. `p3/desktop.rs` 进整桌模式剥一次 + 350ms 后再剥一次（覆盖 DWM 的异步重画）。
- **验证**：debug 构建真机铺到桌面（截图 `D:/Temp/fix8.png`），顶部干净无条；退出整桌正常。闸门 10/10（1224 tests）。
- 新 feature：`mineradio-native` 打开 `Win32_UI_Controls`（`MARGINS`）。
- 观测：`app.log` 新增 `desktop-mode`（enabled/disabled、mode、hwnd）与 `desktop-mode-strip`（when=enter/delayed、applied）事件，下次再复现可以直接看这两类事件。
- 若用户在**共存模式**下不触发（那是 SetParent 进 DefView，没有顶层窗口 frame），但覆盖层是默认路径，仍必须修。

## 0.57 桌面控制按钮/面板材质统一（2026-12-13）

- **现象**：整桌模式右上角「桌面控制」把手与展开面板是近实心黑（`rgba(10,14,18,.72)` / `rgba(0,0,0,.90)`），和软件里其它悬浮按钮、DIY 面板的毛玻璃不是一套材质。
- **修法**（`public/css/core.css`）：
  - `#desktop-mode-control-handle` 换成与 `#fx-fab` 同配方：`linear-gradient(145deg, rgba(255,255,255,.16), rgba(255,255,255,.055) 48%, rgba(0,245,212,.055))` + `1px rgba(0,245,212,.30)` 描边 + `blur(26px) saturate(1.34)` + 同款投影。
  - `#desktop-mode-control-panel` 换成与 DIY/搜索面板同配方：`var(--glass-bg)` 渐变 + `1px rgba(0,245,212,.16)` 细边 + `var(--glass-shadow)` + `blur(44px) saturate(1.34)`。
- **为什么在整桌模式下也成立**：整桌模式窗口本身逐像素透明，玻璃渐变里的 alpha 直接透出桌面壁纸，所以看上去是「真玻璃」而不是一块黑；backdrop-filter 在没有页内背景时无副作用。
- **验证**：dev 构建真机核过计算样式（handle：渐变/描边/blur 26px saturate1.34；panel：`--glass-bg` 生效，面板底色已是渐变）；闸门 10/10（1224 tests）。

## 0.58 商籁补译文 + 流光/商籁译文接入 DIY（2026-12-13）

- **现象**：用户反馈商籁（sonnet）样式没有歌词译文；流光的译文大小/透明度/距离也没有跟随 DIY 面板的「双语翻译」三项滑杆。
- **修法**：
  - `public/js/modules/02-visual/18-folia-sonnet-lyrics.js`：DOM 增加 `.folia-sonnet-translation`，`tick()` 每帧按播放时间取当前行 `translation` 渲染；`syncTranslation()` 写入 `--folia-translation-scale/opacity/lift` 三个 CSS 变量，并受「双语翻译」开关（`lyricTranslationMode !== off`）控制。
  - `public/js/modules/02-visual/16-folia-classic-lyrics.js`：`syncTranslationStyle()` 同样每帧写三个变量、按开关控制显隐；原来写死的 `font-size: clamp(13px,1.05vw,17px)` 改为乘 `--folia-translation-scale`。
  - `public/css/lyrics.css`：`.folia-classic-translation` 用上三个变量；新增 `.folia-sonnet-translation`（与流光同观感：居中、`max-width:72vw`、ellipsis、`rgba(205,228,255,.58)`）。
- **验证**（QA 隐藏壳 + CDP 注入两行带译文歌词）：商籁 `.folia-sonnet-translation` 文本 = 「你好，世界」；`--folia-translation-scale/opacity/lift` = 0.8/0.9/8.4px 时计算字号 10.75px、透明度 0.9；流光同歌词 fs 13.44px（scale 1）、opacity 1、lift 42px（gap 2.0）。
- 提交：本刀；闸门 10/10（1224 tests）。
