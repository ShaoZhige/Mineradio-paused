//! 桌面壳自带的一小组桥接命令（P3 起点），按域拆成子模块：
//!
//! - [`easter_egg`]：登录彩蛋门（`login-easter-egg.dev.json`）；
//! - [`window`]：自绘标题栏需要的最小化 / 全屏 / 关闭 / 状态上报；
//! - [`playlists`]：内置歌单库（`built-in-playlists.json`，逻辑在 `crate::playlists`）；
//! - [`app`]：关闭行为、界面语言、安装器语言、更新页、重启；
//! - [`lyrics`]：歌词缓存读写（逻辑在 `crate::lyric_cache`）。
//!
//! `main.rs` 的 `generate_handler!` 使用 `commands::<子模块>::<命令>` 路径
//! （`#[tauri::command]` 生成的 `__cmd__*` 辅助项只在定义它的模块里可见）；
//! 启动初始化与 `p3::window` 仍走下面两个 `pub use` 的稳定路径。

pub mod app;
pub mod easter_egg;
pub mod lyrics;
pub mod playlists;
pub mod window;

/// 启动初始化入口仍保持 `crate::commands::initialize_easter_egg_state` 路径。
pub use easter_egg::initialize_easter_egg_state;
/// `p3::window` 读取窗口状态仍保持 `crate::commands::window_get_state` 路径。
pub use window::window_get_state;
