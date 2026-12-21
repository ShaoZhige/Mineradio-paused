//! 自绘标题栏需要的最小窗口控制与状态上报。

use serde_json::{Map, Value};

/// 最小化。Electron 的 `win.minimize()`。
#[tauri::command]
pub fn window_minimize(window: tauri::WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|error| error.to_string())
}

/// 全屏 / 退出全屏。对应前端 `data-window-action="maximize"` 按钮
/// （Electron 那边它的标题也是「全屏」，走的是 `setFullScreen`，不是最大化）。
#[tauri::command]
pub fn window_toggle_fullscreen(window: tauri::WebviewWindow) -> Result<(), String> {
    let fullscreen = window.is_fullscreen().map_err(|error| error.to_string())?;
    window
        .set_fullscreen(!fullscreen)
        .map_err(|error| error.to_string())
}

/// 关闭。Electron 版在这里还要按 `close-behavior` 决定「最小化到托盘」还是真退出；
/// Tauri 还没有托盘（P3），所以先直关。
#[tauri::command]
pub fn window_close(window: tauri::WebviewWindow) -> Result<(), String> {
    window.close().map_err(|error| error.to_string())
}

/// 当前窗口状态。字段名与 `desktop/main.js` 的 `getWindowState()` 一字不差 ——
/// 前端的 `applyState()` 直接读这些键决定 `body` 上的
/// `desktop-fullscreen` / `desktop-maximized` 两个类，而**圆角就是靠这两个类收掉的**。
///
/// 缺了这条命令时的现场：窗口真的进了全屏（内尺寸 1920×1080 == 屏幕），但页面毫不知情，
/// `body` 上没有 `desktop-fullscreen`，`#desktop-window-shell` 仍按 `inset(0 round 20px)`
/// 裁圆角 —— 四角露出窗口后面的底色。这类"全屏了但还有圆角"的问题只有状态上报能解。
///
/// 没搬过来的几项给固定值而不是省略：`applyState` 用 `Object.assign` 合并，
/// 键不在会让上一份状态残留（例如桌面壁纸模式的开/关）。
#[tauri::command]
pub fn window_get_state(window: tauri::WebviewWindow) -> Value {
    let fullscreen = window.is_fullscreen().unwrap_or(false);
    let mut out = Map::new();
    out.insert(
        "isMaximized".to_string(),
        Value::Bool(window.is_maximized().unwrap_or(false)),
    );
    out.insert("isNativeFullScreen".to_string(), Value::Bool(fullscreen));
    out.insert("isHtmlFullScreen".to_string(), Value::Bool(false));
    out.insert("isWindowFullScreen".to_string(), Value::Bool(fullscreen));
    out.insert("isFullScreen".to_string(), Value::Bool(fullscreen));
    out.insert(
        "isMinimized".to_string(),
        Value::Bool(window.is_minimized().unwrap_or(false)),
    );
    out.insert(
        "isVisible".to_string(),
        Value::Bool(window.is_visible().unwrap_or(true)),
    );
    out.insert(
        "isFocused".to_string(),
        Value::Bool(window.is_focused().unwrap_or(false)),
    );
    // 全桌面壁纸模式（P4）与图标共存都还没搬，先固定 false。
    out.insert("isDesktopEmbedded".to_string(), Value::Bool(false));
    out.insert("isDesktopInteractive".to_string(), Value::Bool(false));
    out.insert("isDesktopIconCoexisting".to_string(), Value::Bool(false));
    // 多屏判断前端只读不写，给一份单屏基线，免得 `displayBounds` 为 undefined 时算越界。
    out.insert("isPrimaryDisplay".to_string(), Value::Bool(true));
    out.insert("hasDisplayOnLeft".to_string(), Value::Bool(false));
    out.insert("hasDisplayOnRight".to_string(), Value::Bool(false));
    out.insert("displayBounds".to_string(), Value::Null);
    // P0-2：Rust 后台遮挡采样（1.2s 节拍）。前端 1s 轮询/窗口事件刷新读到它后，
    // 复用 `08-desktop-render-power.js` 的深睡链路（render-deep-sleep）。
    out.insert(
        "isOccluded".to_string(),
        Value::Bool(crate::p3::occlusion::is_occluded()),
    );
    Value::Object(out)
}
