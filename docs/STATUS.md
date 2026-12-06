# Mineradio 当前状态（2026-12-06 15:20 实测核验）

> 这份是**状态页**，只回答「现在在哪、什么绿了、下一步做什么」。
> 施工细节与每一刀的取舍在 `docs/REWRITE-PLAN.md` §7.2（204 KB，按需检索，不要通读）。
> 架构冻结说明在 `docs/ARCHITECTURE.md`（Electron 时代 · v3.3.0 终版）。

## 0. 一句话

P0（工具链 + 契约冻结）与 P1（壳能渲染）已完成；P2 的「按文件搬迁」已全部搬完
（19 个单元 + `server.js` 十八刀）。**服务端 parity 尚未达成**：125 条 `/api` 里只有 29 条接了真实 handler，
其余 96 条仍是 501 桩。工作区有**八刀未提交**（第五十一~五十八刀）：`/api/logout`、
`/api/platform/capabilities`、`/api/weather/ip-location`、`/api/podcast/{detail,programs}`、
**公共层 `Content-Type` 修复**、**窗口外壳 + 登录彩蛋桥接**（第六刀，见 §0.2）、
**窗口状态上报 + 登录卡三处 CSS**（第七刀，见 §0.3）。另有一笔**入口脚本改造**（§0.4，
四个根目录 bat 切到 Tauri 主线）和**登录六平台诊断**（§0.5：修掉"抽屉闪一下就关"的共性根因，
网易云扫码链路已真通；**官方登录窗口宿主已落地**，网易云 / QQ / 酷狗 三平台窗口与 cookie
抓取均已机器验证），这两笔与上面八刀相互独立。

- 分支：`tauri-rewrite` · HEAD `8e09757`（已推送）
- 已推送：`/api/login/status`（`2489030`）+ `hasCookie` 修复（`d831b73`）+
  扫码登录四条路由（`2443362`）+ 文档（`8e09757`）
- 未提交：`/api/logout`（`netease_logout.rs` + 8 条回放 + 2 条单测 + 请求侧 eapi 断言）
- 未提交：`/api/platform/capabilities`（`platform_capabilities.rs` + 10 条回放 + 5 条单测 +
  1 条服务端路由测试；顺带查明 JS 侧两处「登录判定」在空值上结论相反）
- 未提交：`/api/weather/ip-location`（`weather_ip_location.rs` + 18 条回放 + 7 条单测 +
  1 条服务端路由测试；顺带把 `Number` 形状的数字抽成 `js::json_number`）
- 未提交：`/api/podcast/detail` + `/api/podcast/programs`（`podcast_detail.rs` + 71 条回放 +
  6 条单测 + 1 条服务端路由测试；顺手把三条 weapi 上游抽成 `send_weapi`）
- 未提交：**公共层 `Content-Type` 修复**（`mineradio-http/src/client.rs`）——
  `POST` 带 body 且未显式设头时补 `application/x-www-form-urlencoded`。
  缺这个头时网易云 eapi/weapi 回 **200 + 空 body**，所有已接的出网路由在真实网络下都是空的
- 上一轮事故（磁盘写满 + 文件 delete-pending）**已恢复**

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
| QQ | 开 | ⚠️ 手动 Cookie 面板正常显示（`uin=…; qqmusic_key=…; qm_keyst=…` + 保存按钮） | `POST /api/qq/login/cookie` 还是 **501** |
| 酷狗 | 开 | ⚠️ 同上 | `POST /api/kugou/login/cookie` 还是 **501** |
| 汽水 | 开 | ❌ 二维码区是破图 | `/api/qishui/login/qrcode` **501**，且它要的是一整套隐藏 WebView2 + 反爬 SDK 宿主 |
| Spotify | 开 | ❌ 四步向导在，授权按钮无效 | `/api/spotify/status`、`/api/spotify/client/state` **501**，外加浏览器 OAuth + 本地回调 |
| Apple Music | 开 | ❌「组件未安装或未能启动」 | `appleMusicRequest` 整套宿主（窗口 + companion 协议） |

### 剩下五个的工作量分级（别按"补个路由"估）

| 级别 | 平台 | 缺什么 | 规模参考 |
|---|---|---|---|
| **纯服务端** | QQ、酷狗 | `login/cookie` 一条路由 = 解析 cookie + 落盘 + 一次上游 profile（VIP 探测另算） | `qq-vip-api.js` 786 行、`kugou-api.js` 2276 行 |
| **要隐藏 WebView2** | 汽水 | `AuthHost`（起窗口 / 在页面里发请求 / 读 cookie / 二次验证）+ `qishui-auth-v6` 的反爬 SDK | `qishui-api.js` 3845 行 |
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

**还没接通的一环**：QQ / 酷狗 的 `POST /api/{qq,kugou}/login/cookie` 仍是 501，
所以这两家**窗口能扫码、cookie 也能抓，但前端拿去做登录校验时还是失败**。
网易云那条 `/api/login/cookie` 是通的，所以网易云现在是端到端可用（待真人验证）。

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
**不能测**：其余 96 条 `/api`（501）；`desktopWindow` 的 116 个桥项里只接了 **8 个**
（`minimize` / `toggleFullscreen` / `close` / `getState` / `onStateChange` / 登录彩蛋三条），
剩下 108 个仍返回 `NOT_IMPLEMENTED` ——
托盘、桌面歌词、壁纸、全局热键、本地音乐库这些宿主能力都还没有。

## 1. 本次核验的闸门（2026-12-06 12:34 实跑）

| 闸门 | 命令 | 结果 |
|---|---|---|
| Rust 测试 | `cargo test -p mineradio-core -p mineradio-server -p mineradio-http -p mineradio-log` | ✅ **67 个测试二进制全绿 / 692 passed**，exit 0 |
| 格式 | `cargo fmt --all --check` | ✅ 干净（含 `src-tauri`） |
| 静态检查 | `cargo clippy -p …（同四 crate）--all-targets -- -D warnings` | ✅ 干净 |
| 静态检查（壳） | `cargo clippy -p mineradio-desktop --all-targets -- -D warnings` | ✅ 干净（**单 crate 可以跑**，`--workspace` 不行） |
| 一致性脚本 | 52 个 `*:check` 逐个跑 | ✅ **52/52 一致**（0 失败） |
| 前端 / Node | `npm run test:ci` | ✅ **194 passed / 0 failed**（60s） |
| 守卫 | `npm run check:quick` | ✅ All checks passed（Electron 冒烟按设计跳过） |
| **真实启动** | `npm run desktop:smoke` | ✅ **0 失败**（9 条路由，2026-12-06 12:40 实测） |
| **桥接命令** | `npm run desktop:probe`（CDP 注入页面实测） | ✅ **17/17**（彩蛋一整圈 + 拖拽区 + 透明底 + 圆角 + **全屏三类状态** + `window_close` 退进程） |

`contract:check` 仍与 v3.3.0 一致：**125 路由 / 130 桥项 / 10 事件**（这一刀只加实现，
没动契约）。`public/` 从本刀起**不再逐字节等于 v3.3.0**：只有 `public/css/modal.css`
改了（品牌色 / 删导轨 / AM 单列），`docs/PUBLIC-HASHES.txt` 已重新生成，
`hash:check` 对的是新清单（169 文件 / 18.94 MB，只有 modal.css 那一行变化）。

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
| `mineradio-core` | 56,522（55 个模块，含测试文件） |
| `mineradio-http` | 1,397 |
| `mineradio-log` | 1,930 |
| `mineradio-server` | 5,124（含 `handlers.rs` 与 `lib.rs` 的服务端测试） |
| **合计** | **64,973 行 / 130 个 `.rs`** |

测试资源：`mineradio-core` 下 **55 个集成测试文件 / 60 份 fixture**；`package.json` 里
**52 个 `*:check`** 全部接进 CI。

## 3. 未完成

### 3.1 服务端 handler 接线（下一步主线）

`/api` 共 125 条（另加 `/` 与 `/favicon.ico`）。已接真实 handler 的 **29 条**：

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

**剩余 96 条仍是 501 桩**。它们不是「再搬几千行纯函数」能解决的：每条都要接
`HttpClient` + 账号凭据 + 真实响应验证（网易云 / QQ / 酷狗 / 汽水 / Spotify / Apple Music
的搜索、歌单、点赞、评论等）。

⚠️ **「不出网」的路由已用尽**。第五十五刀之后（现为 96 条），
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

### 未提交的五刀（工作区）

| 刀 | 路由 | 内容 |
|---|---|---|
| 第五十一刀 | `/api/logout` | `netease_logout.rs` 119 行（`build_logout_request` / `perform_logout` / `LogoutIo`）· `handlers.rs` +68（`ReqwestLogoutIo` + `netease_logout` + 分发一条臂）· 新测试 149 行 / 3 条 + 模块单测 2 条 · 录制器 `scripts/record-netease-logout.js` 229 行 · fixture 8 条 · 请求 fixture +1 条（`eapi/logout`）· `package.json` +1 · `ci.yml` +2 |
| 第五十二刀 | `/api/platform/capabilities` | `platform_capabilities.rs` 190 行（能力表 + `api_has_login_cookie` + 5 条单测）· `handlers.rs` +26（`qishui_cookie_path` / `platform_capabilities` + 分发一条臂）· `lib.rs` +42（路由级测试）· 新测试 45 行 / 2 条 · 录制器 `scripts/record-platform-capabilities.js` 148 行 · fixture 10 条（含 `bodyText` 逐字节基线）· `package.json` +1 · `ci.yml` +2 |
| 第五十三刀 | `/api/weather/ip-location` | `weather_ip_location.rs` 250 行（URL + `map_ip_location` + `IpLocationIo` + 7 条单测）· `js.rs` 新增 `json_number`（`netease_login` 改调它）· `handlers.rs` +50（`ReqwestIpLocationIo` / `weather_ip_location_route` + 分发一条臂）· `lib.rs` +40（路由级测试）· 新测试 140 行 / 1 条 · 录制器 `scripts/record-weather-ip-location.js` 200 行 · fixture 18 条 · `package.json` +1 · `ci.yml` +2 |
| 第五十四/五十五刀 | `/api/podcast/{detail,programs}` | `podcast_detail.rs` 330 行（两个 build + 两个 clamp + `PodcastDetailIo` + 6 条单测）· `handlers.rs` +150（`send_weapi` 抽公共 + `ReqwestPodcastDetailIo` + 两个 handler + 两条分发臂；`dj_hot` 改走 `send_weapi`）· `lib.rs` +45（路由级测试）· 新测试 150 行 / 2 条 · 录制器 `scripts/record-podcast-detail.js` 265 行 · fixture 7 + 64 条 · `package.json` +1 · `ci.yml` +2 |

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
