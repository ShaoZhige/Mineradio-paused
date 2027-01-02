# Mineradio（维护延续版 / Maintained Fork）

> 本仓库是 [XxHuberrr/Mineradio](https://github.com/XxHuberrr/Mineradio) 的**维护延续版本**。
> 上游原作者已宣布项目长期停更（最后正式版 2.2.0），本仓库在沿用其界面与交互的前提下持续修缺陷、补平台接口。
>
> 当前版本 **4.3.0**。4.0.0 起为 **Tauri 2 + Rust** 实现（Rust 本地服务 + 系统 WebView2，前端零构建）。Electron 时代的源码归档在 `Electron` 分支，tag `v3.3.0-electron-final`。

**许可证**：整体 **GPL-3.0**；其中「流光」「商籁」两个歌词样式模块源自 **AGPL-3.0** 的 [Folia](https://github.com/chthollyphile/folia-major)，按 GPL-3.0 第 13 条组合分发，详见[版权与授权](#版权与授权)。

![Mineradio 首页](docs/assets/readme/home.png)

Mineradio 是一款面向 Windows 10/11（x64）的桌面沉浸式音乐播放器：搜索播放、歌词舞台、粒子视觉、3D 歌单架与整桌模式组合成一个私人音乐空间。Rust 本地服务与 WebView2 界面运行在同一个应用进程树里；登录态、配置与日志都保存在本机 `data\` 目录，不上传服务器。

## 下载

| 下载入口 | 说明 | 链接 |
| --- | --- | --- |
| 阿里云盘（国内推荐） | 直链、下载不限速 | [前往下载](https://www.alipan.com/s/36YiXCzvuKt) |
| 蓝奏云（备用） | 需要提取码 `9izq` | [前往下载](https://wwars.lanzouq.com/b014xlh7gb) |
| GitHub Releases | 版本说明、源码与安装包 | [查看 Releases](https://github.com/ShaoZhige/Mineradio-paused/releases) |

当前版本：**4.3.0**。Release 里的正式安装包文件名是 `Mineradio-<版本>-Setup.exe`（例如 `Mineradio-4.3.0-Setup.exe`），由 NSIS 制作，当前用户安装，安装器首屏可选 7 种语言。Release 里附带的 `Mineradio-<版本>-SHA256SUMS.txt` 是安装包校验文件，`latest.yml` 是更新检查的备用清单，都不是安装包。

## 安装被拦截怎么办

安装包未做代码签名，浏览器、Windows Defender 或 SmartScreen 可能提示风险。先确认安装包来自本仓库的 Release 或上方网盘入口，然后：

1. 浏览器下载栏提示风险：打开下载列表，点该项右侧 `...`，选「保留」/「仍要保留」/「显示更多」后继续；
2. SmartScreen 弹窗：点「更多信息」→「仍要运行」；
3. 仍被拦截：右键安装包 →「属性」→ 勾选「解除锁定」→ 确定后再运行；
4. 杀毒软件明确报木马、高危或已隔离：不要强行运行，删除后重新从 Release 或网盘下载；仍异常请带截图反馈。

## 功能

### 播放与音源

- 跨平台搜索：网易云音乐、QQ 音乐、酷狗音乐、汽水音乐、Spotify、Apple Music
- 自动换源：当前音源不可播时按顺序尝试同名歌曲的其它平台；手动换源不会被默认音源切回，换源失败会恢复队列
- 队列与歌单：当前队列、我的歌单、收藏、播客；内置歌单可跨平台混装
- 最近播放：记录最近 50 首歌曲与播放进度，可一键恢复上次播放
- 收听统计：今日 / 本周 / 本月 / 年度收听时长、时段分布，以及最常听的歌曲与艺人
- 队列增强：按标题 / 歌手 / 时长 / 随机排序，显示总时长、下一首与预计播完时间
- 本地音乐库：按专辑 / 艺人 / 文件夹浏览本地歌曲与本地歌单，支持导入 / 导出 M3U、M3U8、PLS 歌单
- 均衡器与睡眠定时：10 段均衡器（5 组预设 + 响度归一化）；到点自动暂停播放，程序保持打开
- 音质选择与自动降级；VIP / 版权受限曲目提示试听或换源
- 节奏分析、无缝衔接、DJ 模式与长播客视觉模式

### 歌词

- 歌词舞台：逐字 / 逐行、双语翻译、自定义 LRC（可只贴纯文本）
- 「流光」「商籁」两种歌词样式；商籁支持竖排、译文渲染，译文大小 / 透明度 / 距离可在 DIY 控制台调整
- 内置 9 套歌词字体（鸿蒙黑体、思源黑体、思源宋体、霞鹜文楷、MR 俏皮黑体、Inter、JetBrains Mono、MR Antique Display、MR Fraktur），随安装包分发、离线可用
- 桌面歌词：独立置顶窗口，可锁定、可跟随节奏
- 时间轴微调与歌词源切换（原词 / 自定义）

### 视觉

![Mineradio 视觉控制台](docs/assets/readme/console.png)

- 粒子、星河、音域地形、故障字效等多套舞台视觉，以及跟随节奏的电影镜头
- 3D 歌单架（侧栏 / 舞台 / 关闭三种形态）
- Wallpaper Engine 壁纸原生运行：识别本机已有项目，支持读取你在 Wallpaper Engine 里保存的壁纸属性（文字、雨、音量等）；窗口圆角会同步裁切壁纸，全屏 / 小窗 / 移动时壁纸跟随窗口；重新打开应用会自动恢复上次使用的壁纸
- 「静音壁纸」：DIY 控制台的 Wallpaper Engine 区域提供开关，默认开启（静音），并按壁纸分别保存偏好；关闭后该壁纸可发出声音，见[常见问题](#常见问题)
- 本地 MP4 背景
- 壁纸轮换（按设定间隔切换收藏的壁纸，切歌不会自动换壁纸）与切换时的「燃烧殆尽」过渡效果
- 用户存档（视觉预设）会一并保存均衡器、壁纸轮换与睡眠定时设置

### 桌面与壁纸

- 完整桌面模式：把整个播放器放到 Windows 桌面，右上角控制器可显示 / 隐藏桌面图标，并可一键「退出桌面」；整桌模式下不显示全屏和沉浸按钮。进入时若正在使用 Wallpaper Engine 壁纸，会先暂停该壁纸，退出后恢复，避免 WE 画面铺满整屏
- 桌面歌词置顶显示
- 桌面悬浮窗：无边框毛玻璃卡片，显示时钟、日期、当前歌曲、封面、歌词与播放控制；右侧图钉可开启鼠标穿透（只保留图钉和关闭按钮可点），再点图钉即可取消
- 壁纸作为背景时，控制栏玻璃可采样壁纸像素

### DIY 控制台

- 标题栏「DIY」进入玩家模式后，可打开视觉控制台，按「常用 / 界面 / 歌词 / 动效 / 歌单架 / 系统」分组调整主题、玻璃、背景和 Wallpaper Engine、歌词样式与字体、舞台视觉、歌单架及窗口设置
- 可把当前视觉设置保存为用户存档，在控制台内切换；均衡器、壁纸轮换和睡眠定时也会随存档保存

### 账号与同步

- 网易云音乐、QQ 音乐、酷狗音乐、汽水音乐、Spotify、Apple Music 登录（Apple Music 在应用内的官方窗口登录）
- 登录后同步自己的歌单、红心 / 我喜欢、播客、最近播放；汽水登录后同步昵称与头像；Apple Music 可读取歌单并在应用内完整播放、逐词歌词

### 其它

- 洛雪音乐桌面版（LX Music Desktop）`.js` 自定义音源
- Halo PixelBar 音响同步（歌词、氛围灯、内置场景）
- 摄像头手势控制（粒子交互与播放控制）
- 全局 / 局部快捷键：收藏当前歌曲（Ctrl+Alt+H）、打开队列（Ctrl+Alt+Q）、音量加减（Ctrl+Alt+↑/↓）等
- 系统媒体键（播放 / 暂停、上一首、下一首）与任务栏缩略图播放控制按钮
- 7 种界面语言，安装器首屏即可选择
- 应用内更新提示：展示版本说明与下载线路，不静默下载或安装补丁

### 音乐平台支持

| 平台 | 登录 | 搜索 | 播放 |
| --- | --- | --- | --- |
| 网易云音乐 | 扫码 / 网页 | 支持 | 受版权与会员权益限制 |
| QQ 音乐 | 网页 | 支持 | 受版权与官方客户端限制 |
| 酷狗音乐 | 网页 | 支持 | 受版权限制 |
| 汽水音乐 | 扫码 | 支持 | 主要作为匹配源，多数曲目为试听片段 |
| Spotify | OAuth | 支持 | 需本机 Spotify 客户端，作为匹配源 |
| Apple Music | 应用内官方窗口 | 支持 | 支持完整播放与逐词歌词，需已登录 Apple Music |

某个平台不可播时会自动换到其它已登录平台；都不可播则跳过并提示。

### 运行平台

- 当前只发布 **Windows 10/11（x64）** 版本，需要 WebView2 Runtime（Windows 11 通常已自带）；没有 macOS / Linux 官方构建
- 安装包未做代码签名；界面提供 7 种语言，安装器首屏即可选择

## 界面语言

简体中文、繁體中文（台灣）、繁體中文（香港）、English、Español、日本語、Русский。

安装器首屏可选择语言，装好后也可以在界面右上角的 DIY 控制台里切换。

## 更新机制

默认安装不配置在线更新源，应用不会主动联网检查新版本；仅在配置了更新源后，才请求 GitHub Releases 的 latest，GitHub API 不可用时回退读取 Release 附带的 `latest.yml` 清单。有可用更新信息时，应用内弹窗展示版本说明与下载线路（阿里云盘 / 蓝奏云），点「前往」用系统浏览器打开下载页。客户端不会在本地下载或应用补丁，升级需手动下载新版安装包。

可通过 `MINERADIO_UPDATE_OWNER` / `MINERADIO_UPDATE_REPO` 指定 GitHub 仓库启用在线检查；本地验证更新链路时，可用 `MINERADIO_UPDATE_MANIFEST` 指向一个本地 manifest JSON 或 HTTP 地址来模拟线上 Release。

## 快捷键

| 操作 | 窗口内 | 全局 |
| --- | --- | --- |
| 播放 / 暂停 | `Space` | `Ctrl+Alt+Space` |
| 上一首 / 下一首 | `←` / `→` | `Ctrl+Alt+←` / `Ctrl+Alt+→` |
| 音量加 / 减 | `↑` / `↓` | `Ctrl+Alt+↑` / `Ctrl+Alt+↓` |
| 全屏 | `F` | `Ctrl+Alt+F` |
| 桌面歌词开关 | `Alt+L` | `Ctrl+Alt+L` |

以上都可在控制台的「快捷键」里改。

## 常见问题

**为什么有些歌只能听一小段？**
平台侧限制。VIP 曲目、付费专辑或版权受限曲目，客户端只能拿到试听片段；换源到其它已登录平台通常可以完整播放。

**登录会拿到我的什么数据？**
只使用你登录的那份会话读取你自己的歌单、收藏与播放权限，不会上传到本仓库以外的服务器。详见 [PRIVACY.md](PRIVACY.md)。

**支持 macOS / Linux 吗？**
目前只发布 Windows 版本。

**蓝奏云打不开或提示要密码？**
提取码 `9izq`。也可以改用阿里云盘或 GitHub Releases。

**数据存在哪里？**
安装目录下的 `data\`：登录 Cookie、`user-prefs.json`、`current-fx-autosave.json`、日志、歌词缓存与 `webview\` 配置都在这里；安装目录不可写时回退到 `%APPDATA%\Mineradio`。覆盖安装升级不会删除 `data\`；卸载时默认保留，只有勾选「删除应用程序数据」才会删除（不可恢复）。从旧版（Electron 或更早的 Tauri 版）升级，首次启动会自动把旧数据迁入 `data\`，旧目录保留不删。详见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#数据目录)。

**壁纸引擎的壁纸会出声吗？**
默认不会。DIY 控制台的「静音壁纸」默认开启，并按壁纸分别保存偏好：启动壁纸场景时通过 Wallpaper Engine 的 `applyProperties` 接口把当前场景的音量/静音属性压到 0，并在场景重建后重申；只作用于当前场景，因此不影响其它应用的声音，也不会静音桌面 Wallpaper Engine 自己的壁纸。确实想听某张壁纸的声音时，可打开该壁纸后在控制台关闭「静音壁纸」；没有音频属性的壁纸不会因此被强制静音。

## 自定义音源（洛雪）

控制台的「源」入口可以导入洛雪音乐桌面版的 `.js` 音源脚本，为网易云与 QQ 的搜索结果解析播放地址。这是**用户自行提供**的第三方脚本能力：

- 仓库与安装包不包含任何音源脚本，也不随更新分发；脚本只保存在本机 `data\` 数据目录。
- 脚本在独立的嵌入式 QuickJS 运行时中执行，不创建隐藏窗口或 WebView，读不到 Mineradio 的账号 Cookie、歌单、本地文件与 DOM。
- 脚本可能把它收到的歌曲信息发到网络，只应导入你信任的脚本。
- 项目本身不提供绕过付费、绕过会员或破解音质的能力。

实现与边界详见 [docs/LX_CUSTOM_SOURCE.md](docs/LX_CUSTOM_SOURCE.md)。

## 从源码构建

需要：Rust stable（MSVC 工具链）、Node.js 22+、WebView2。

Apple Music 伴生组件（`build/apple-music-native/windows/`，.NET Framework 4.8 + WebView2 宿主）需先用 `buildCompanion.ps1` 构建并放到 `bin\Release\net48\`；缺少它时安装包仍可使用，只是 Apple Music 会提示组件未安装。

```bat
npm ci --ignore-scripts
npm run dev            :: 调试壳
npm run build          :: 产出 target\release\bundle\nsis\Mineradio_<版本>_x64-setup.exe
```

CI 见 `.github/workflows/tauri.yml`：版本一致性 → JS 守卫 → 前端静态守卫（清单/全局重名/内联事件/语言包）+ 夹具 → fmt / clippy / 测试 → 编译 exe → 冒烟 → NOTICE 校验 → 打 NSIS 包 → 上传安装包产物。

常用校验命令：

```bat
npm run notice:check    :: NOTICE-RUST.txt 与 Cargo 依赖一致
npm run js:test         :: 前端小守卫用例
npm run frontend:guard  :: 前端静态守卫（模块清单/顶层全局重名/内联事件/7 语言包）
npm run contract:manifest :: Tauri 命令三方清单一致（generate_handler/build.rs/capabilities）
npm run panic:budget    :: 生产代码 unwrap/expect/unsafe 基线只降不升
```

参与开发前先读 [CONTRIBUTING.md](CONTRIBUTING.md)；漏洞报告流程见 [SECURITY.md](SECURITY.md)。

## 目录

- `crates/`：Rust 侧（`mineradio-core` 业务、`-http` 网络、`-server` 本地服务、`-native` Win32、`-log` 日志）
- `src-tauri/`：桌面壳与 `window.desktopWindow` 桥、capability、NSIS 模板
- `public/`：前端静态资源（零构建）；`public/fonts/` 为内置歌词字体与授权文本
- `server/qishui-auth-v6`、`build/apple-music-native/windows`：随安装包分发的运行时资源
- `docs/`：[架构](docs/ARCHITECTURE.md)、[发布与验证](docs/RELEASE.md)、[播放链路术语](docs/PLAYBACK_RUNTIME_TERMS.md)、[日志约定](docs/LOGGING.md)、[自定义音源](docs/LX_CUSTOM_SOURCE.md)、[无边框窗口](docs/FRAMELESS-WINDOW.md)、[第三方移植与授权](docs/THIRD_PARTY_PORTS.md)

详见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## 使用与数据

- 配置、cookie、日志、缓存默认放在安装目录的 `data\` 下（安装目录不可写时回退到 `%APPDATA%\Mineradio`）；
  `data\app.log` 为运行日志，登录态与页面缓存位于 `data\webview\main`；
- 卸载时可选择是否一并删除 `data\`（默认保留）；
- 所有平台请求都由本机服务直连官方接口，项目不运营任何中转服务器。隐私说明见 [PRIVACY.md](PRIVACY.md)。

## 贡献

- 缺陷与建议走 GitHub Issues；提交 PR 前请确认 `cargo fmt --all -- --check`、
  `cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked` 通过，
  依赖有变动时同步 `npm run notice`；
- 不提交 cookie、二维码登录态、`app.log`、安装包等本机产物。

## 与上游的关系

- **上游**：[XxHuberrr/Mineradio](https://github.com/XxHuberrr/Mineradio)，由 XxHuberrr 主要设计与打造，当前长期停更。
- **本仓库**：上游的维护版本，保留上游功能与视觉，整合社区 PR 与改进；4.0.0 起为 Tauri 2 + Rust 重写，使用体验与此前一致。
- **分支关系**：本仓库从上游 2.2.0 分叉后独立演进，与上游当前代码不保证可直接合并；Electron 版源码见 `Electron` 分支（tag `v3.3.0-electron-final`）。

## 第三方平台说明

Mineradio 不是网易云音乐、QQ 音乐、酷狗音乐、汽水音乐或 Spotify 的官方客户端，也不隶属于任何音乐平台。

第三方平台接入仅用于个人学习、本地客户端体验和自有账号的播放辅助。请遵守对应平台的用户协议、版权规则和会员权益规则。项目不提供绕过付费、绕过会员、破解音质或重新分发音乐内容的能力。

## 致谢

Mineradio 由 XxHuberrr 主要设计与打造。emily 作为早期视觉底层想法与 `emily` 视觉预设改进方向的共创者和灵感来源之一，特此感谢。

同时感谢小天才e宝、应春日、锋将军、軌跡、林中、骊、风痕、花椰菜🥦在早期体验、测试反馈和发布准备中的帮助；本维护版的持续改进也离不开社区提交的 Pull Request 与反馈。

## 版权与授权

Copyright (C) 2026 XxHuberrr 及 Mineradio-paused 贡献者。

本项目整体以 **GPL-3.0** 发布，见 [LICENSE](LICENSE)。上游原作者的全部版权与署名均予保留；本仓库新增与修改部分的版权归相应贡献者所有。

**例外：两个歌词样式模块按 AGPL-3.0 提供。** 「流光」（`public/js/modules/02-visual/16-folia-classic-lyrics.js`）与「商籁」（`public/js/modules/02-visual/18-folia-sonnet-lyrics.js`）参考了 [Folia](https://github.com/chthollyphile/folia-major)（`chthollyphile/folia-major`，**AGPL-3.0**）的视觉语言、镜头模型与时序参数，由本项目用 DOM + Canvas2D 独立重写，不含上游源码、着色器、字体或资源。这两个文件按 AGPL-3.0 提供，其余部分仍为 GPL-3.0，依据 **GPL-3.0 第 13 条**组合分发；AGPL-3.0 全文见 [docs/licenses/AGPL-3.0.txt](docs/licenses/AGPL-3.0.txt)，移植范围与改动见 [docs/THIRD_PARTY_PORTS.md](docs/THIRD_PARTY_PORTS.md)。

- 内置歌词字体（`public/fonts/`）**不属于 GPL-3.0**，各自遵循 SIL OFL 1.1 或 HarmonyOS Sans 字体许可，许可证全文随字体一起分发，详见 [NOTICE.md](NOTICE.md#bundled-fonts)；
- 第三方 Rust crate 的许可证清单由 `npm run notice` 生成到 [NOTICE-RUST.txt](NOTICE-RUST.txt)，其余第三方组件见 [NOTICE.md](NOTICE.md)。

MR Logo、Mineradio 名称、界面视觉设计与原创视觉表达归上游原作者所有；第三方依赖与服务分别遵循其各自授权与条款。
