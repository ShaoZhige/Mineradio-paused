//! 少数几条真正接进 Rust 的桥接命令（P3 起点）。
//!
//! `bridge/shim.js` 里 116 个方法原先全是 `NOT_IMPLEMENTED` 占位。这里只挑出
//! **没有它就拿不到可用窗口**的那几条先接上：
//!
//! - 窗口：`decorations(false)` 之后系统标题栏没了，最小化 / 全屏 / 关闭只剩前端
//!   自绘的三个按钮，它们调的就是这三条命令。
//! - 登录彩蛋：账号登录的前置门，状态住在 `userdata/login-easter-egg.dev.json`
//!   （**开发期专用文件**，理由见 `LOGIN_EASTER_EGG_DEV_STATE_FILE` 的注释），
//!   判断逻辑在 `mineradio_core::login_easter_egg`。
//!
//! 接法（前端）在 `bridge/commands.js`：它把 `window.desktopWindow` 上对应的方法
//! 覆写成 `__TAURI_INTERNALS__.invoke`。shim 本身仍由 `gen-shim.js` 生成，不手改。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use mineradio_core::login_easter_egg as gate;

/// 毫秒时间戳，与 JS 的 `Date.now()` 同一个基准。
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_millis() as i64)
        .unwrap_or(0)
}

/// 彩蛋状态文件的绝对路径。
///
/// `%APPDATA%\Mineradio` 必须与 Electron 时代的 `app.getPath('userData')` 一致 ——
/// 两个版本共用同一份状态，谁先解锁谁想让对方重做一遍都靠这个文件沟通。
pub fn easter_egg_state_file() -> Option<PathBuf> {
    crate::locate_user_data_dir().map(|dir| dir.join(gate::LOGIN_EASTER_EGG_DEV_STATE_FILE))
}

fn read_state_text(file: &Path) -> Option<String> {
    std::fs::read_to_string(file).ok()
}

/// `writeJsonAtomic`：先写临时文件再 rename，断电不会留下半个 JSON。
fn write_state_atomic(file: &Path, state: &Map<String, Value>) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let body = serde_json::to_string_pretty(state).map_err(std::io::Error::other)?;
    let mut temp = file.as_os_str().to_os_string();
    temp.push(format!(".{}.{}.tmp", std::process::id(), now_ms()));
    let temp = PathBuf::from(temp);
    std::fs::write(&temp, body)?;
    std::fs::rename(&temp, file)
}

fn write_failure(error: std::io::Error) -> Value {
    let mut out = Map::new();
    out.insert("ok".to_string(), Value::Bool(false));
    out.insert("unlocked".to_string(), Value::Bool(false));
    out.insert(
        "error".to_string(),
        Value::String("LOGIN_EASTER_EGG_STATE_WRITE_FAILED".to_string()),
    );
    out.insert("message".to_string(), Value::String(error.to_string()));
    Value::Object(out)
}

/// 启动时做一次「轻量初始化」：文件不存在、版本对不上、或上次初始化没写完，
/// 就补一份可解锁的基线。
///
/// **刻意不删任何凭据文件。** JS 版 `initialize()` 会在这个位置把 `.cookie`、
/// `.spotify-token.json` 等一并清掉；Tauri 外壳和 Electron 正式版共用同一个
/// `%APPDATA%\Mineradio`，让开发版动手删生产凭据是红线。少清一次凭据的代价是
/// 「解锁动作本身不再具有清空登录态的效果」，这个偏差记在 `docs/STATUS.md`。
///
/// 已经 `unlocked: true` 且版本匹配的文件一律不动 —— 用户在正式版里解过锁，
/// 换到这边不该被要求再解一遍。
pub fn initialize_easter_egg_state() {
    let Some(file) = easter_egg_state_file() else {
        return;
    };
    let text = read_state_text(&file);
    let state = gate::read_state(text.as_deref());
    let version = gate::LOGIN_EASTER_EGG_GATE_VERSION;
    let gate_matches = state.get("gateVersion") == Some(&Value::String(version.to_string()));
    let reset_complete = state.get("resetComplete") == Some(&Value::Bool(true));
    if gate_matches && reset_complete {
        return;
    }
    let fresh = gate::reset_for_replay_state(version, now_ms());
    if let Err(error) = write_state_atomic(&file, &fresh) {
        eprintln!(
            "[mineradio] 彩蛋状态初始化失败（{}）：{error}",
            file.display()
        );
    }
}

// ---------------------------------------------------------------- 登录彩蛋门

#[tauri::command]
pub fn login_easter_egg_status() -> Value {
    let Some(file) = easter_egg_state_file() else {
        return gate::public_status(&Map::new(), gate::LOGIN_EASTER_EGG_GATE_VERSION);
    };
    let text = read_state_text(&file);
    let state = gate::read_state(text.as_deref());
    gate::public_status(&state, gate::LOGIN_EASTER_EGG_GATE_VERSION)
}

#[tauri::command]
pub fn login_easter_egg_unlock(value: String) -> Value {
    let Some(file) = easter_egg_state_file() else {
        return Value::Object({
            let mut out = Map::new();
            out.insert("ok".to_string(), Value::Bool(false));
            out.insert("unlocked".to_string(), Value::Bool(false));
            out.insert(
                "error".to_string(),
                Value::String("LOGIN_EASTER_EGG_STATE_WRITE_FAILED".to_string()),
            );
            out.insert(
                "message".to_string(),
                Value::String("找不到 %APPDATA%，状态无处可写".to_string()),
            );
            out
        });
    };
    let text = read_state_text(&file);
    let version = gate::LOGIN_EASTER_EGG_GATE_VERSION;
    let patch = match gate::plan_unlock(text.as_deref(), &value, version, now_ms()) {
        Ok(patch) => patch,
        Err(reply) => return reply,
    };
    let state = gate::read_state(text.as_deref());
    let merged = gate::merge_state(&state, &patch);
    if let Err(error) = write_state_atomic(&file, &merged) {
        return write_failure(error);
    }
    gate::public_status(&merged, version)
}

/// 重放重置：把解锁标记清掉，让前端可以再看一遍动画。
///
/// 与 JS 版的差别同 [`initialize_easter_egg_state`]：不清凭据文件。
#[tauri::command]
pub fn login_easter_egg_reset() -> Value {
    let Some(file) = easter_egg_state_file() else {
        return gate::reset_for_replay_result(gate::LOGIN_EASTER_EGG_GATE_VERSION);
    };
    let version = gate::LOGIN_EASTER_EGG_GATE_VERSION;
    let state = gate::reset_for_replay_state(version, now_ms());
    if let Err(error) = write_state_atomic(&file, &state) {
        return write_failure(error);
    }
    gate::reset_for_replay_result(version)
}

// ---------------------------------------------------------------- 窗口控制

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
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_leaves_no_temp_behind() {
        let dir = std::env::temp_dir().join(format!(
            "mineradio-easter-egg-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let file = dir.join(gate::LOGIN_EASTER_EGG_DEV_STATE_FILE);
        let state = gate::reset_for_replay_state(gate::LOGIN_EASTER_EGG_GATE_VERSION, 1);
        write_state_atomic(&file, &state).expect("写状态");
        let text = std::fs::read_to_string(&file).expect("读回来");
        let reread = gate::read_state(Some(&text));
        assert_eq!(
            reread.get("resetComplete"),
            Some(&Value::Bool(true)),
            "写回来的状态应可解锁"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("列目录")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "临时文件没被 rename 掉");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
