# 隐私与用户数据说明

Mineradio 是本地桌面应用。项目不应把用户登录状态、Cookie、播放历史、搜索历史、自定义封面、自定义歌词或本地缓存提交到 GitHub。

## 本地数据

应用可能在本机保存以下数据（默认位于安装目录下的 `data\`，安装目录不可写时回退到 `%APPDATA%\Mineradio`，见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#数据目录)）：

- 网易云音乐、QQ 音乐、酷狗音乐、汽水音乐、Spotify、Apple Music 的登录状态（Cookie / Token / 二维码登录状态；部分保存在 `data\webview\main\`）
- 搜索历史
- 自定义专辑封面、自定义歌词
- 歌词布局、视觉控制、均衡器、睡眠定时、壁纸轮换等设置（`user-prefs.json`、`current-fx-autosave.json` 等）
- 收听统计（累计时长、播放次数、时段分布、最常听的歌曲与艺人）与最近播放（最近 50 首及播放进度）——只保存在本机，不上传
- 当前队列、本地歌单、内置歌单与最近播放记录
- 本地音乐库索引（不复制你的音频文件）与 M3U / M3U8 / PLS 导入记录
- 本地节奏分析缓存、歌词缓存
- 壁纸偏好与本机 Wallpaper Engine 项目的匹配结果；上次使用的壁纸缓存（`cache\wallpaper-engine\last-wallpaper.json`）
- 洛雪自定义音源脚本及其启用状态、更新提醒开关（位于数据目录的 `custom-sources/`）
- 运行日志（`app.log` / `renderer.log` 等）与窗口 / 桌面布局状态

这些数据用于本地体验，不属于开源仓库内容。

## 自定义音源脚本的额外提示

自定义音源是用户自行导入的第三方脚本，不属于本项目内容。脚本在**独立 native 线程的嵌入式 QuickJS 运行时**中执行：
不创建窗口、隐藏 WebView2 页面或回环 HTTP 端口；每次运行使用独立的运行时与上下文，只加载 Mineradio 的兼容层和脚本文本，
读不到 Mineradio 的登录 Cookie、用户歌单、本地文件、DOM 或系统命令。脚本发出的请求由宿主代发，只转发脚本自己给出的请求头，
宿主不会在请求上附加任何平台 Cookie 或登录态；宿主侧的请求与响应在落盘前统一脱敏。

但脚本本身可以把它收到的歌曲信息（歌名、歌手、平台歌曲 ID 等）发送到脚本作者指定的网络地址，这一点无法由 Mineradio 阻止。
因此：

- 只导入你信任的脚本；
- 导入前界面会明确提示这一风险；
- 项目不会内置、捆绑或代为分发任何音源脚本，打包版首次启动不存在预装脚本。

实现与边界详见 [docs/LX_CUSTOM_SOURCE.md](docs/LX_CUSTOM_SOURCE.md)。

## 不应上传的内容

以下内容不应提交到 GitHub：

- `data/`（旧版数据目录，含 `.cookie`、`.qq-cookie`、`.spotify-token.json`、`.qishui-qr-login.json` 等登录状态）
- `.cookie`、`.qq-cookie`
- `node_modules/`
- 构建产物（`target/`、`releases/`、`userdata/`、`ztest/`）
- 用户上传的本地音乐文件
- 用户账号信息、Cookie、Token、二维码登录状态
- 用户导入的洛雪音源脚本与其脚本列表（`custom-sources/`）
- 本机日志（`app.log`、`renderer.log` 等）

## 第三方平台

用户通过网易云音乐、QQ 音乐、酷狗音乐、汽水音乐、Spotify、Apple Music 等第三方平台登录时，应遵守对应平台的用户协议。Mineradio 不提供绕过付费、绕过会员、破解音质或重新分发音乐内容的能力。
