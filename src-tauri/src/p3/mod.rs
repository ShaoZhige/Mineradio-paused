//! P3 剩余桥项的落地模块。每个子模块只依赖 std / serde_json / windows，
//! 不依赖 tauri 之外的业务 crate；命令由 `main.rs` 的 `generate_handler!` 注册，
//! 前端覆写在 `src-tauri/src/bridge/commands_p3_*.js`。

pub mod custom_source;
pub mod desktop;
pub mod files;
pub mod halo;
pub mod local_playlists;
pub mod media_keys;
pub mod misc;
pub mod music_widget;
pub mod occlusion;
pub mod system;
pub mod window;
pub mod wpe;
pub mod wpe_burn;
