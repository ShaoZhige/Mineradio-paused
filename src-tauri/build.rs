//! Tauri 的构建脚本。
//!
//! 除了默认的 `tauri_build::build()`，这里把**应用自己的命令**登记进 app manifest ——
//! 不登记的话 `tauri-build` 不会为它们生成 `allow-<command>` 权限，`capabilities/default.json`
//! 里就引用不到，invoke 会在运行期回
//! `not allowed. Plugin not found`（实测就是这么被挡住的）。
//!
//! 新增一条 `#[tauri::command]` 就要在这里补一行，否则那条命令永远调不通。
fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "window_minimize",
            "window_toggle_fullscreen",
            "window_close",
            "window_get_state",
            "login_easter_egg_status",
            "login_easter_egg_unlock",
            "login_easter_egg_reset",
            "open_provider_login_window",
        ]),
    ))
    .expect("tauri-build 失败");
}
