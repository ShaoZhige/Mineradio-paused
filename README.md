# Mineradio（维护延续版 / Maintained Fork）

> 本仓库是 [XxHuberrr/Mineradio](https://github.com/XxHuberrr/Mineradio) 的**维护延续版本**。
> 上游原作者已宣布项目长期停更（最后正式版 2.2.0），本仓库在沿用其界面与交互的前提下持续修缺陷、补平台接口。
>
> 当前架构：**Tauri 2 + Rust**（4.0.0 起）。Electron 时代的源码归档在 `Electron` 分支，tag `v3.3.0-electron-final`。

**许可证**：整体 **GPL-3.0**；其中「流光」「商籁」两个歌词样式模块源自 **AGPL-3.0** 的 [Folia](https://github.com/chthollyphile/folia-major)，按 GPL-3.0 第 13 条组合分发，详见[版权与授权](#版权与授权)。

![Mineradio 首页](docs/assets/readme/home.png)

Mineradio 是一款 Windows 桌面沉浸式音乐播放器：搜索播放、歌词舞台、粒子视觉、3D 歌单架与整桌模式组合成一个私人音乐空间。本地 HTTP 服务与界面都在同一个进程树里，登录态保存在本机 WebView2 配置中，不上传服务器。

## 下载

| 下载入口 | 说明 | 链接 |
| --- | --- | --- |
| GitHub Releases | 版本说明、源码与安装包 | [查看 Releases](https://github.com/ShaoZhige/Mineradio-paused/releases) |

安装包文件名形如 `Mineradio_<版本>_x64-setup.exe`（NSIS，当前用户安装，可选简体中文/繁体中文/English/Español/日本語/Русский）。

## 安装被拦截怎么办

安装包未做代码签名，浏览器、Windows Defender 或 SmartScreen 可能提示风险。先确认来自本仓库 Release，然后：

1. 浏览器下载栏提示风险：打开下载列表，点该项右侧 `...`，选「保留」/「仍要保留」/「显示更多」后继续；
2. SmartScreen 弹窗：点「更多信息」→「仍要运行」；
3. 仍被拦截：右键安装包 →「属性」→ 勾选「解除锁定」→ 确定后再运行。

## 系统要求

- Windows 10 1809+ / Windows 11（x64）；
- Microsoft Edge WebView2 Runtime（Win11 自带；Win10 若未安装，安装器会引导）。

## 从源码构建

需要：Rust stable（MSVC 工具链）、Node.js 22+、WebView2。

```bat
npm ci --ignore-scripts
npm run build          :: 产出 target\release\bundle\nsis\Mineradio_<版本>_x64-setup.exe
```

本地一键脚本（Windows）：

| 脚本 | 作用 |
| --- | --- |
| `1-check.bat` | 环境检查 + 全量闸门（fmt / clippy / test / doc / build / version / notice） |
| `2-run.bat` | 编译并启动调试壳；`--release` 跑发布版 |
| `3-build.bat` | 打 NSIS 安装包，产出 `target\release\bundle\nsis\Mineradio_<版本>_x64-setup.exe` |
| `4-release.bat` | 校验版本一致性 → 构建 → 打 `v<版本>` tag 并推送 → 可选创建 GitHub Release；`--dry-run` 只检查 |

开发命令等价物：

```bat
npm run dev            :: tauri dev（调试壳）
node scripts/gate.js   :: fmt / clippy / test / doc / build / version / notice
```

CI 见 `.github/workflows/tauri.yml`：编译 exe → 冒烟 → NOTICE 校验 → 打 NSIS 包。

## 目录

- `crates/`：Rust 侧（`mineradio-core` 业务、`-http` 网络、`-server` 本地服务、`-native` Win32、`-log` 日志）
- `src-tauri/`：桌面壳与 `window.desktopWindow` 桥、NSIS 模板
- `public/`：前端静态资源（零构建）
- `server/qishui-auth-v6`、`build/apple-music-native/windows`：随安装包分发的运行时资源

详见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## 使用与数据

- 配置、cookie、日志：`%APPDATA%\Mineradio`（`app.log` 为运行日志）；
- 登录态与页面缓存：`%LOCALAPPDATA%\com.shaozhige.mineradio.dev`；
- 所有平台请求都由本机服务直连官方接口，项目不运营任何中转服务器。隐私说明见 [PRIVACY.md](PRIVACY.md)。

## 贡献

- 缺陷与建议走 GitHub Issues；提交 PR 前请跑 `node scripts/gate.js`；
- 不提交 cookie、二维码登录态、`app.log`、安装包等本机产物。

## 版权与授权

- 本项目整体以 **GPL-3.0** 发布，见 [LICENSE](LICENSE)；
- 「流光」「商籁」歌词样式源自 Folia（AGPL-3.0），按 GPL-3.0 第 13 条与 AGPL-3.0 组合分发，源码见本仓库 `public/js/modules/02-visual/`；
- 第三方 Rust crate 的许可证清单由 `npm run notice` 生成到 [NOTICE-RUST.txt](NOTICE-RUST.txt)，其余第三方组件见 [NOTICE.md](NOTICE.md)。
