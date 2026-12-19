//! 登录彩蛋门。
//!
//! 状态住在数据目录的 `login-easter-egg.dev.json`（**开发期专用文件**，理由见
//! `LOGIN_EASTER_EGG_DEV_STATE_FILE` 的注释），判断逻辑在
//! `mineradio_core::login_easter_egg`。

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::util::now_ms;
use mineradio_core::login_easter_egg as gate;

/// 彩蛋状态文件的绝对路径。
///
/// 放在 data 根（`<安装目录>\data`，不可写时回退 `%APPDATA%\Mineradio`）下，文件名沿用
/// Electron 时代的 `login-easter-egg.json`；旧版 `%APPDATA%\Mineradio` 里的同名文件会在
/// 首次启动时被迁移进来，所以升级不会让人重新解一遍锁。
pub fn easter_egg_state_file() -> Option<PathBuf> {
    crate::storage::data_root().map(|dir| dir.join(gate::LOGIN_EASTER_EGG_DEV_STATE_FILE))
}

fn read_state_text(file: &Path) -> Option<String> {
    std::fs::read_to_string(file).ok()
}

/// `writeJsonAtomic`：先写临时文件再 rename，断电不会留下半个 JSON。
fn write_state_atomic(file: &Path, state: &Map<String, Value>) -> std::io::Result<()> {
    crate::storage::write_json_atomic(file, &Value::Object(state.clone()))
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
/// `.spotify-token.json` 等一并清掉；这些凭据现在住在安装目录的 `data/` 里，是用户
/// 唯一的登录态，让开发版动手删生产凭据是红线。少清一次凭据的代价是
/// 「解锁动作本身不再具有清空登录态的效果」。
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
                Value::String("找不到可写的数据目录（安装目录 data/），状态无处可写".to_string()),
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
