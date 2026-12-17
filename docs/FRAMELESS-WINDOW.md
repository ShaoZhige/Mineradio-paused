# 无边框窗口：失焦时露出原生标题栏 / 1px 边框 —— 调研与根治

> 现象：「整桌模式」或「壁纸引擎 DWM 合成」下（宿主页面整页透明），窗口一失焦，顶部会冒出约 30px 的浅灰蓝系统标题栏（左侧「Mineradio」、右侧原生最小化/最大化/关闭按钮）和一条 1px 圆角边框；在「右键桌面」等路径上能稳定复现，有时一闪而过。
> 目标：不做按失焦来源逐项打补丁的特例守卫，而是从窗口消息入口把**所有**失焦来源一次堵死，同时不产生「切换焦点整窗重绘/闪一下/壁纸重载」。

## 1. 窗口当前形态

- 主窗配置（`src-tauri/src/main.rs`）：`.decorations(false).transparent(true).shadow(false)`，透明页面由 WebView2 承载（wry 把 WebView2 默认背景设为透明，tao 创建时调用 `DwmEnableBlurBehindWindow`）。
- Tauri 2 的窗口过程来自 tao 0.37（`tao/src/platform_impl/windows/`）：
  - 创建时样式固定包含 `WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME`（`window.rs:241`）。`decorations(false)` 并不在创建时移除这些位，而是靠 `WM_NCCALCSIZE`（`event_loop.rs:2080`）把客户区扩到整窗。
  - tao 不自行处理 `WM_NCACTIVATE`：`event_loop.rs:1729` 直接交给 `DefWindowProc`。
  - Tauri 的 `WindowEvent::Focused` 来自 `WM_SETFOCUS / WM_KILLFOCUS`。
- 应用启动后 `mineradio_native::dwm::strip_caption` 已做的处理：`DwmSetWindowAttribute(DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED)` → `DwmExtendFrameIntoClientArea(0,0,0,0)` → 去掉 `WS_CAPTION/SYSMENU/MINIMIZEBOX/MAXIMIZEBOX` → `SetWindowPos(SWP_FRAMECHANGED)` → `RedrawWindow(RDW_INVALIDATE|RDW_FRAME|RDW_UPDATENOW)`；并用 `DwmSetWindowAttribute(DWMWA_BORDER_COLOR, 0xFFFFFFFE)` 尝试隐藏 Win11 边框。

## 2. 根因

失焦（不论原因）会让窗口失去激活态，系统向窗口发 `WM_NCACTIVATE(FALSE)`（以及 `WM_NCPAINT` / UAH 的 `WM_NCUAHDRAWCAPTION(0x00AE)`、`WM_NCUAHDRAWFRAME(0x00AF)`）：

1. tao 的 WndProc 把 `WM_NCACTIVATE` 交给 `DefWindowProcW`；`DefWindowProcW` 按窗口缓存的 frame 重画**非客户区**（原生标题栏 + 1px 边框，DWM 合成层）。
2. 页面在整桌/壁纸 DWM 模式下整页透明，只画 UI 卡片，于是这层由系统画出的原生标题栏/边框从页面底下「透出来」。
3. 该重画是 DWM 异步完成的，与 `Focused(false)` 事件没有确定的先后关系；且并非所有失焦路径都会产生 Tauri 的焦点事件（例如右键桌面弹出系统菜单、部分系统弹窗、锁屏/切虚拟桌面）。
4. 之前「在每次焦点变化时重新 `strip_caption`」的做法有两个问题：
   - 稳态下 `caption_strip_needed()` 为 false（样式位/几何没有又被改回去），所以重剥逻辑直接跳过 → 边框留下；只有在某些恰好改变了样式/几何的路径上才修到。
   - 即使真的重剥，`SWP_FRAMECHANGED + RedrawWindow(RDW_INVALIDATE|FRAME|UPDATENOW)` 会强制整窗重排重绘 → 用户看到「切换焦点时窗口闪一下/重载」。
5. 历史对照：Electron/Chromium 的定制窗口在 Windows 上也有同类问题（electron#46882 / #47440：frameless/transparent 窗口失焦冒出标题栏）；Chromium 的做法是对 `WM_NCACTIVATE` 用 `lParam=-1` 调 `DefWindowProc` 避免重画，并且不把 NC 激活交给默认过程处理。

## 3. 失焦来源矩阵（全部汇入同一组消息）

| 场景 | 实际发生 | 旧的事件守卫 | 消息入口钩子 |
|---|---|---|---|
| 点桌面空白 | 窗口失活 → WM_NCACTIVATE(FALSE) + WM_NCPAINT | 时序不定，常漏 | 覆盖 |
| 右键桌面弹系统菜单（稳定复现） | 系统菜单抢激活 → 同上 | 漏 | 覆盖 |
| 点其它应用窗口 / 任务栏按钮 | 同上 | 时序漏 | 覆盖 |
| Alt+Tab / Win+Tab / 任务视图 | 同上 | 时序漏 | 覆盖 |
| 托盘图标 / 托盘菜单 | 同上 | 漏 | 覆盖 |
| 开始菜单 / 搜索 / 通知中心 | 同上 | 漏 | 覆盖 |
| 锁屏 / 切换用户 / UAC 安全桌面 | 同上 | 漏 | 覆盖 |
| 切换虚拟桌面 | 同上 | 漏 | 覆盖 |
| 拖到屏幕边缘触发 Snap 布局浮层 | 同上 | 漏 | 覆盖 |
| 应用内/系统模态弹窗（消息框等） | 窗口失活/子模态 | 漏 | 覆盖 |
| 程序自己 SetForegroundWindow 再还焦点 | 同上 | 覆盖 | 覆盖 |
| 最大化 / 全屏 / 退出全屏 / DPI 变化 | Tauri `Resized` → `strip_caption` + 圆角刷新 | 覆盖 | 保留（处理样式/几何） |
| 最小化到托盘再恢复 | 窗口隐藏/显示 + `Resized` | 部分 | 保留 + 钩子 |
| 其它任何让窗口失去/获得激活的路径 | 系统最终都发 WM_NCACTIVATE（可能伴随 NC 绘制请求） | 不一定 | 覆盖 |

结论：这些路径最终都汇到「窗口激活态变化」这一件事上；只要在 WndProc 入口吞掉 `WM_NCACTIVATE` / `WM_NCPAINT` / UAH 绘制消息，就能统一覆盖，不用按来源逐项守卫。

## 4. 根治方案（WndProc 子类化钩子）

实现位置：`crates/mineradio-native/src/dwm.rs`；接入位置：`src-tauri/src/main.rs` 主窗 setup。

- `install_frameless_proc(raw: isize) -> bool`
  - 用 `GetWindowLongPtrW(hwnd, GWLP_WNDPROC)` 取 tao 的原始窗口过程，存入 `static ORIGINAL_WNDPROC: AtomicIsize`；
  - `SetWindowLongPtrW(hwnd, GWLP_WNDPROC, frameless_wnd_proc)` 替换为应用层钩子；取不到原值或设置失败则回滚并返回 `false`（幂等，重复调用只装一次）。
- `unsafe extern "system" fn frameless_wnd_proc(hwnd, msg, wparam, lparam) -> LRESULT`
  - `frameless_message_result(msg)` 命中时直接返回：
    - `WM_NCACTIVATE` → `LRESULT(1)`：告诉系统「激活态已处理、客户区未变」，不转发给 `DefWindowProc` → 不触发非客户区重画；
    - `WM_NCPAINT`、`WM_NCUAHDRAWCAPTION(0x00AE)`、`WM_NCUAHDRAWFRAME(0x00AF)` → `LRESULT(0)`：拒绝系统绘制/重画非客户区；
  - 其余消息全部经 `CallWindowProcW(Some(original), ...)` 转发给 tao 的原窗口过程（输入、标题栏拖动、尺寸、焦点、DPI、关闭等行为完全保留）；原值缺失时退 `DefWindowProcW`。
- `main.rs`
  - setup 里主窗创建并 `set_main_hwnd(raw)` 之后立即 `install_frameless_proc(raw)`（日志：`setup：无边框消息钩子已安装=true`）；
  - `on_window_event` 只保留 `WindowEvent::Resized` 分支：`strip_caption` + `p3::wpe::refresh_host_corner_radius()` + 150ms 延迟复查；**删掉** `Focused(true/false)` 里的条件重剥（这是之前闪窗/重载感的来源）。

为什么不选别的办法：

- **每次焦点都 `strip_caption`**：`SWP_FRAMECHANGED + RedrawWindow` 导致整窗重绘（用户已反馈「闪一下/重载」）；且漏掉不产生焦点事件的失焦路径。
- **去掉 `WS_THICKFRAME`**：会失去拉伸/贴边/Snap，不可接受。
- **`DWMNCRP_DISABLED` + 去 `WS_CAPTION`**：`strip_caption` 已经做了；DWM 仍会在失焦时通过 `DefWindowProc` 按缓存 frame 重画 NC，这是本次根因。
- **`DWMWA_BORDER_COLOR = DWMWA_COLOR_NONE`**：只影响 Win11 的 1px 窗口边框颜色，不处理标题栏，Win10 也无效。
- **用 `SetWindowRgn` 裁圆角**：只改变可见区域，不能阻止 NC 绘制，还会裁掉阴影和可交互边缘。
- **改 tao/Tauri 依赖**：tao 没有暴露自定义 WndProc 的接口；主窗 WndProc 是 tao 私有，应用层子类化是唯一不改依赖的做法。若未来 Tauri/tao 提供 `custom_frame`/`WM_NCACTIVATE` 透传能力，可移除此钩子。

## 5. 验证

环境：Windows 10.0.19045；debug 构建 `D:\mr-target\debug\mineradio-desktop.exe`，测试数据目录 `D:\Temp\wpe-qa`，WebView2 调试端口 9333；真机用 Miku / P3R 场景做壁纸（DWM 合成模式）。

1. **确定性复现（合成失焦）**：对运行中的真实 app 发 `SendMessageW(hwnd, WM_NCACTIVATE, 0, 0)`。
   - 修复前：`D:\Temp\dwmt\g2-blur.png` 顶部出现浅灰蓝原生标题栏（「Mineradio」+ 原生按钮）和 1px 边框；
   - 修复后：同样操作截屏无标题栏/边框（`D:\Temp\dwmt\g2-blur.png` 覆盖后的结果）。
2. **真实失焦**：`AppActivate` 切到另一个窗口再切回（`D:\Temp\dwmt\realfocus.mjs`）：
   - 截屏 `rf1-blur.png` 无标题栏/边框；`rf2-focus.png` 正常；页面 `focus`/`blur` 事件仍触发（计数 0→1）；会话 `active:true, sid 不变, mode:"dwm-thumbnail", muted:true, corner:20`，未重载。
3. **全屏 / 最大化回归**：
   - `toggleMaximize` → 1920×1080、`corner:0`、WPE 源窗随宿主、无幽灵条（`rf3-full.png`）；
   - `exitFullscreenWindowed` → 1280×800、`corner:20`、无幽灵条（`rf4-back.png`）；
   - `Resized` 路径的 `strip_caption` 与圆角刷新仍生效。
4. **单元测试**：`cargo test -p mineradio-native dwm` → 5 passed；其中 `frameless_frame_messages_are_swallowed` 断言四种消息返回值，`install_frameless_proc_rejects_invalid_handles` 验证无效句柄不崩溃。
5. **与壁纸其它回归的联动**：DWM 模式下捕获/静音/切换/停止状态均保持正常（见 `D:\Temp\wpe-qa\` 会话脚本与 `docs/ARCHITECTURE.md` 壁纸引擎一节）。

## 6. 已知边界

- 钩子只服务主窗（全局保留一份 `ORIGINAL_WNDPROC`）；应用当前只有一个需要此处理的主窗。若以后有第二个同类窗口，应把原 WndProc 按窗口存表，而不是单值。
- 吞掉 `WM_NCACTIVATE` 不转发：窗口的「激活/失活」视觉差异由页面自己画（CSS 不区分激活态）；tao 的焦点事件来自 `WM_SETFOCUS/WM_KILLFOCUS/WM_ACTIVATE`，不受影响（实测 focus/blur 计数正常）。
- `WM_NCCALCSIZE` 仍由 tao 处理（它重算客户区、处理最大化边界），未被钩子改动。
- 若将来改用 Win11 原生圆角（DWM corner preference）而不是 `strip_caption` + region 方案，需要重新评估 `DWMNCRP_DISABLED` 与 `SetWindowRgn` 的配合。
