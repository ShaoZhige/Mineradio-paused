# P4 原生层验收记录（2026-12-12）

依据：`docs/REMAINING-PLAN.md` §2 与 `docs/REWRITE-PLAN.md` §7。每项给出**实现位置 → 证据 → 结论**；
证据文件都在本机 `D:\Temp\`，命令可在本仓库直接重放（需要应用带 `MINERADIO_WEBVIEW2_DEBUG_PORT=9333` 启动）。

## 1. 汇总

| P4 项 | 实现 | 验证 | 结论 |
|---|---|---|---|
| DWM 圆角 / 边框色 | `mineradio-native::dwm::apply_borderless_look`，`main.rs` setup 与 `p3/window.rs` 都调用 | `cargo check` + setup 日志 `DWM 圆角/边框已应用=false`（Win10 19045 不支持 attr 33/34，按设计降级）；Win11 未验 | Win10 按设计无圆角；Win11 待真机 |
| 全屏 / 无边框 | `p3/window.rs` 的 `toggle_fullscreen` / `set_fullscreen`，`dwm` 边框关闭 | 桥调用 `toggleFullscreen()` → `innerWidth/Height=1920×1080`、无标题栏、页面铺满（`p4-fullscreen.png`）；再调一次恢复 1280×800 | ✅ |
| DWM live thumbnail | `dwm::Thumbnail::register/update/show/hide/unregister` | `wpe_surface` 冒烟：`startWallpaperEngineScene` 返回 `captureMode:"dwm-thumbnail"`、DWM `S_OK`，场景在页面壁纸区可见（`wpe-final.png`，STATUS §0.44） | ✅（手动停/退无残留） |
| Halo PixelBar HID | `mineradio-native::hid`（枚举/打开/写）+ `p3/halo.rs` | nextest 45 项 halo（协议 golden 字节、重连、屏色/氛围灯时序）；本机无 HID 设备 → 运行时如实 `no-device` | ⚠️ 协议已验，真机待设备 |
| 游戏模式注册表 | `mineradio-native::desktop_mode` + `p3/system.rs` | 桥 `enableWindowsGameMode()` → `guid=babd3459-…`、`parentName=mineradio-ee161ca9…`；注册表 `Children\{guid}` = Type 1 / Flags 17 / Revision 2639 / GameDVR_GameGUID / MatchedExeFullPath，`Parents\{hash}` 的 `Children` 多字符串指向该 GUID；`disableWindowsGameMode()` 后两键均删除（`Test-Path=False`） | ✅（与 Electron `windows-game-mode.js` 同形） |
| WPE 壁纸协议 | `p3/wpe.rs::wallpaper_protocol_response` + `main.rs` 注册 | 真机壁纸库 **24 个项目**：`http://mineradio-wallpaper.preview/<id>?token=…` 用 `<img>` 解码成功（1024×1024）；`…/media/` 用 `<video preload=metadata>` 读到时长 3.8s / 814×720（走 Range）；见 §2.5 | ✅（真项目） |
| 整桌模式 + 图标层（v1 必带） | `mineradio-native::desktop_mode` + `p3/desktop.rs` + `p3/desktop.rs` 状态机 | coexist：`coexisting=true`、`parentClassName=SHELLDLL_DefView`、`iconLayerMode=explorer-layered-colorkey`，窗口树 `SysListView32` 在 `Tauri Window` 之上（`p4-coexist2.png`）；overlay：渲染端路径 `fx.wallpaperMode=true` → 全屏透明、壁纸与图标透出（`p4-transparent4.png` / `p4-ui-overlay.png`）；关闭后 1280×800 恢复、body 类名清空（`p4-ui-exit.png`） | ✅（overlay 为 Electron 生产默认） |
| Spotify 客户端探测宿主 | `mineradio-native::spotify_probe` | `nextest -p mineradio-native -E "test(spotify_probe)"` 7/7，含真机 SMTC 往返 0.38s；`send_media_key` 键位单测；`is_client_running` Toolhelp | ✅（探测性质，未接 UI，与 Electron 基线一致） |

## 2. 重放命令

```bash
# 应用（带 CDP 调试口）
MINERADIO_WEBVIEW2_DEBUG_PORT=9333 ./target/debug/mineradio-desktop.exe
# 全屏
node .workbuddy/cdp_probe.mjs 'window.desktopWindow.toggleFullscreen()'
# 整桌模式（渲染端真实路径）
node .workbuddy/cdp_probe.mjs '(function(){fx.wallpaperMode=true;return applyWallpaperModeState(true)})()'
# 游戏模式（写真实 HKCU，关闭时整棵删除）
node .workbuddy/cdp_probe.mjs 'window.desktopWindow.enableWindowsGameMode().then(JSON.stringify)'
node .workbuddy/cdp_probe.mjs 'window.desktopWindow.disableWindowsGameMode().then(JSON.stringify)'
# 探测宿主
cargo nextest run -p mineradio-native -E "test(spotify_probe)"
```

整桌模式回滚兜底：`disableWindowsGameMode` 不依赖 IPC 状态，直接按 exe 路径重算 Parents 键并整棵删除；
若应用崩溃残留，可在 `HKCU\System\GameConfigStore\{Children,Parents}` 下按 `mineradio-*` 前缀手工清理
（Electron 版同样如此）。

## 2.5 WPE 协议真项目验证（2026-12-12）

用本机 `Y:\Wallpaper_Engine` 的真实库（`listWallpaperEngineProjects` 返回 24 项，含 Steam 创意工坊项目）验证：

- 预览：`http://mineradio-wallpaper.preview/<24hex>?v=<updatedAt>&token=<mediaToken>` 放进 `<img>`，
  `onload` 触发，`naturalWidth×naturalHeight = 1024×1024`；响应带正确 `Content-Type`。
- 媒体：`…/media/` 放进 `<video preload="metadata">`，`loadedmetadata` 在 104ms 内触发，
  `duration=3.8s`、`videoWidth×videoHeight=814×720`（Range 生效才能读到元数据）。
- 注意：`fetch()` 打该协议会被 CORS 挡（自定义协议不带 `Access-Control-Allow-Origin`），
  但渲染端只用 `<img>/<video>/<audio>` 加载，浏览器原生加载器不受影响——与 Electron `protocol.handle`
  的行为一致，刻意不加 CORS 头以免扩大暴露面。
- 点「开始场景」会拉起 `wallpaper64.exe` 并替换用户当前壁纸，属于有副作用操作，本轮未自动执行；
  合成层本身已用 DWM 缩略图冒烟验证（`wpe-final.png`）。

## 3. 未完成 / 残项（如实登记）

1. **与 Electron v3.3.0 逐帧对比**：需要同时跑 Electron 壳（`npm run desktop`）录制同操作 10s 视频，
   本轮未做；整桌模式观感验收口径见 `REMAINING-PLAN.md` §2.6。
2. **桌面图标点击穿透 / 指针转发**：Electron `full-desktop-mode-runtime.js` 里该能力本身是未接线死代码，
   本移植保持同基线；若 v1 要求图标可点，需要新设计（窗口级 `WM_NCHITTEST` 转发或 `WS_EX_TRANSPARENT` 分区）。
3. **多屏 / DPI**：只在 1920×1080 / 100% 上验过。
4. **Win11 圆角**：本机是 Win10 19045，DWM attr 33/34 不支持（`apply_borderless_look` 返回 false 属预期）。
5. **Halo 真机**：无 PixelBar 设备，协议字节与降级路径已测。
6. **WPE 真实项目上屏**：合成层已验，但需装有 Wallpaper Engine 的项目才能验真实场景（`Y:\Wallpaper_Engine`）。
