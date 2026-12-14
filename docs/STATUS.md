
## 0.58 焦点重绘 / 切壁纸闪窗与漏音修复（2026-12-14，本刀提交）

- **焦点切换重绘**：`main.rs` 的 `Focused` 事件不再无条件 `strip_caption`；新增 `dwm.rs::caption_strip_needed`（样式位或“窗口矩形-客户区”额外边框 >2px 才需要重剥），常规焦点切换不再触发 `SetWindowPos(FRAMECHANGED)+RedrawWindow` 的整窗重绘。`Resized` 仍全量剥并刷新圆角。
- **切壁纸闪窗**：实测 WE 首次开窗忽略 `-x/-y` 与请求尺寸（先出现在 `0,0` 且大 16/39px），从创建到停泊约 0.11s。`wpe_start_scene` 在 `spawn_control` 成功后起 5ms 轮询的 `mineradio-wpe-pre-park` 线程，命中窗口立刻 `park_source_window`；采样验证新窗口首个样本即在 `[1919,1079]`，无 `0,0` 帧。
- **切壁纸漏音**：WASAPI 静音轮询改为启动后前 6s 每 50ms、之后 300ms；实测场景启动后首次状态即 `audioMuted:true`（WE 属性命令 0→1）。外部进程静音仍走 `mineradio-native::audio_mute::mute_process_tree`。
- 验证：release 构建 + NSIS 安装到 `D:\Mineradio` 后用 CDP 实测（窗口采样 20ms、状态 120ms），`MIN_RECT_X=1919`；闸门 fmt/clippy/test(1248)/doc/build/version/notice/shim/schema/js 全绿。提交 `34db09b`（Tauri）。
