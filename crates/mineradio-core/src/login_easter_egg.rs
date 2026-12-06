//! 登录彩蛋门的状态文件（`desktop/login-easter-egg-gate.js` 的 Rust 版）。
//!
//! 只搬**三件事**：读状态、校验许愿词并解锁、重放重置。JS 里 `initialize()` 那套
//! 「首启清空全部登录凭据」的副作用**刻意不搬** —— Tauri 外壳和 Electron 正式版共用
//! `%APPDATA%\Mineradio`，让开发版去删生产凭据是红线（见 `docs/REWRITE-PLAN.md`
//! 里 2026-11-19 那次事故）。真要接，得等 P3 把凭据层整体搬完、并且能证明它只碰
//! 自己的目录。
//!
//! 因此 `resetComplete` 在这里永远按「已完成」写：真正该做的清理没做，但写 `false`
//! 会让 `unlock()` 恒返回 `LOGIN_EASTER_EGG_RESET_INCOMPLETE`，用户永远进不了门 ——
//! 那比「少清一次凭据」糟得多。

use serde_json::{Map, Value};

use crate::js::js_string;

/// `login-easter-egg.json`，与 JS 版同一个文件名（同一个 userdata 目录）。
pub const LOGIN_EASTER_EGG_STATE_FILE: &str = "login-easter-egg.json";

/// Tauri 开发期**专用**的状态文件，生产版（Electron）读的是上面那个。
///
/// 为什么不共用：JS 版的 `initialize()` 只要发现「版本号对不上 / `resetComplete` 不齐 /
/// `unlocked` 不是 true」就会**清空全部登录凭据**（`.cookie`、`.spotify-token.json`、
/// 汽水 cookie…）。两个版本共用同一份状态意味着这个 Tauri 外壳写下的 `unlocked: false`
/// 会让下一次启动的**正式版**把用户凭据删光 —— 那是 2026-11-19 事故的同款后果。
///
/// 隔离的代价是「在 Tauri 这边解锁，切回正式版还要再解一次」。等 P3 把凭据层整体搬完、
/// 能证明清理动作只落在自己目录里，再把两个文件合回一个。
pub const LOGIN_EASTER_EGG_DEV_STATE_FILE: &str = "login-easter-egg.dev.json";

/// 版本号：只在「必须让所有人重做一遍解锁」时改。**必须与 JS 版常量逐字相同**，
/// 否则两个版本各自认为对方的状态文件过期，会互相把对方踢下线。
pub const LOGIN_EASTER_EGG_GATE_VERSION: &str = "world-peace-v1";

/// 各语言里的「世界和平」。界面显示哪个词就提交哪个词，所以四种写法都要能过。
/// **必须与四份词典的 `egg_wish_world_peace` 完全一致。**
pub const LOGIN_EASTER_EGG_ANSWERS: [&str; 4] =
    ["世界和平", "World Peace", "世界平和", "Мир во всём мире"];

/// `readState()`：任何读失败都退化成「空状态」，绝不抛错。
///
/// `text` 为 `None` 表示文件不存在 / 读不动，与 JS 的 `catch (_) => {}` 等价。
pub fn read_state(text: Option<&str>) -> Map<String, Value> {
    let raw = text
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or(Value::Null);
    // `JSON.parse(...) || {}`：null / false / 0 / "" 都退化成空对象。
    let raw = if crate::js::js_truthy(&raw) {
        raw
    } else {
        Value::Object(Map::new())
    };
    let object = raw.as_object().cloned().unwrap_or_default();
    let field = |key: &str| object.get(key).cloned().unwrap_or(Value::Null);
    // `String(x || '')`：假值一律空串，其余走 `String()`（数字、true 都会被转成文本）。
    let text_field = |key: &str| {
        let value = field(key);
        if crate::js::js_truthy(&value) {
            js_string(&value)
        } else {
            String::new()
        }
    };
    // `Number(x || 0) || 0`：非数字或 0 都落到 0。这里只接受有限数，字符串数字
    // （`Number('5')` 在 JS 里是 5）不会出现 —— 文件是我们自己写的。
    let number_field = |key: &str| {
        let value = field(key);
        if !crate::js::js_truthy(&value) {
            return Value::from(0);
        }
        crate::js::json_number(crate::js::js_number(&value))
    };

    let mut state = Map::new();
    state.insert("schema".to_string(), Value::from(1));
    state.insert(
        "gateVersion".to_string(),
        Value::String(text_field("gateVersion")),
    );
    state.insert(
        "cookieResetVersion".to_string(),
        Value::String(text_field("cookieResetVersion")),
    );
    // 严格相等：字符串 "true" 不算。
    state.insert(
        "resetComplete".to_string(),
        Value::Bool(field("resetComplete") == Value::Bool(true)),
    );
    state.insert(
        "unlocked".to_string(),
        Value::Bool(field("unlocked") == Value::Bool(true)),
    );
    state.insert("resetAt".to_string(), number_field("resetAt"));
    state.insert("unlockedAt".to_string(), number_field("unlockedAt"));
    state.insert(
        "resetError".to_string(),
        Value::String(text_field("resetError")),
    );
    state
}

/// `publicStatus()`：渲染给前端的应答。
///
/// `ok` 恒 `true`；`resetComplete` 只看 `gateVersion`，**不看** `cookieResetVersion`
/// （JS 就是这样，改宽了会让半初始化过的状态被当成可用）。
pub fn public_status(state: &Map<String, Value>, version: &str) -> Value {
    let gate_matches = state.get("gateVersion") == Some(&Value::String(version.to_string()));
    let unlocked = gate_matches && state.get("unlocked") == Some(&Value::Bool(true));
    let reset_complete = gate_matches && state.get("resetComplete") == Some(&Value::Bool(true));
    let mut out = Map::new();
    out.insert("ok".to_string(), Value::Bool(true));
    out.insert(
        "gateVersion".to_string(),
        Value::String(version.to_string()),
    );
    out.insert("unlocked".to_string(), Value::Bool(unlocked));
    out.insert("resetComplete".to_string(), Value::Bool(reset_complete));
    Value::Object(out)
}

/// 常量时间比较：长度不同直接判否（与 JS 的 `expected.length !== received.length`
/// 跳过一致），等长时把差异累积到一个字节再判 —— 不提前返回，观察不到「第几个字符错了」。
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for index in 0..left.len() {
        diff |= left[index] ^ right[index];
    }
    diff == 0
}

/// `securePasswordMatch()`：逐个答案比完再合并结果，不对第一个命中就返回。
pub fn secure_password_match(input: &str) -> bool {
    let received = input.as_bytes();
    let mut matched = false;
    for answer in LOGIN_EASTER_EGG_ANSWERS {
        if constant_time_eq(received, answer.as_bytes()) {
            matched = true;
        }
    }
    matched
}

fn invalid_unlock() -> Value {
    let mut out = Map::new();
    out.insert("ok".to_string(), Value::Bool(false));
    out.insert("unlocked".to_string(), Value::Bool(false));
    out.insert(
        "error".to_string(),
        Value::String("LOGIN_EASTER_EGG_INVALID".to_string()),
    );
    Value::Object(out)
}

fn incomplete_reset_unlock() -> Value {
    let mut out = Map::new();
    out.insert("ok".to_string(), Value::Bool(false));
    out.insert("unlocked".to_string(), Value::Bool(false));
    out.insert(
        "error".to_string(),
        Value::String("LOGIN_EASTER_EGG_RESET_INCOMPLETE".to_string()),
    );
    Value::Object(out)
}

/// `unlock(input)` 的纯判定部分：返回「要写回的补丁」或「直接给前端的失败应答」。
///
/// 抽成纯函数是为了让写盘留在调用方（Tauri 命令），测试里不需要真文件。
pub fn plan_unlock(
    text: Option<&str>,
    input: &str,
    version: &str,
    now_ms: i64,
) -> Result<Map<String, Value>, Value> {
    let state = read_state(text);
    let gate_matches = state.get("gateVersion") == Some(&Value::String(version.to_string()));
    let reset_complete = state.get("resetComplete") == Some(&Value::Bool(true));
    if !gate_matches || !reset_complete {
        return Err(incomplete_reset_unlock());
    }
    if !secure_password_match(input) {
        return Err(invalid_unlock());
    }
    let mut patch = Map::new();
    patch.insert("unlocked".to_string(), Value::Bool(true));
    patch.insert("unlockedAt".to_string(), Value::from(now_ms));
    patch.insert("resetError".to_string(), Value::String(String::new()));
    Ok(patch)
}

/// 把补丁合并到读到的状态上（`writeState` 里的 `Object.assign`），得到要落盘的对象。
pub fn merge_state(state: &Map<String, Value>, patch: &Map<String, Value>) -> Map<String, Value> {
    let mut merged = state.clone();
    for (key, value) in patch {
        merged.insert(key.clone(), value.clone());
    }
    merged.insert("schema".to_string(), Value::from(1));
    merged
}

/// `resetForReplay()` 要写的状态：清掉解锁标记、把版本号两项都对齐。
pub fn reset_for_replay_state(version: &str, now_ms: i64) -> Map<String, Value> {
    let mut state = Map::new();
    state.insert("schema".to_string(), Value::from(1));
    state.insert(
        "gateVersion".to_string(),
        Value::String(version.to_string()),
    );
    state.insert(
        "cookieResetVersion".to_string(),
        Value::String(version.to_string()),
    );
    state.insert("resetComplete".to_string(), Value::Bool(true));
    state.insert("unlocked".to_string(), Value::Bool(false));
    state.insert("resetAt".to_string(), Value::from(now_ms));
    state.insert("unlockedAt".to_string(), Value::from(0));
    state.insert("resetError".to_string(), Value::String(String::new()));
    state
}

/// `resetForReplay()` 的应答。
pub fn reset_for_replay_result(version: &str) -> Value {
    let mut out = Map::new();
    out.insert("ok".to_string(), Value::Bool(true));
    out.insert(
        "gateVersion".to_string(),
        Value::String(version.to_string()),
    );
    out.insert("unlocked".to_string(), Value::Bool(false));
    out.insert("resetComplete".to_string(), Value::Bool(true));
    out.insert("replayReset".to_string(), Value::Bool(true));
    out.insert("error".to_string(), Value::String(String::new()));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VER: &str = LOGIN_EASTER_EGG_GATE_VERSION;

    fn good_state() -> String {
        format!(
            r#"{{"gateVersion":"{VER}","cookieResetVersion":"{VER}","resetComplete":true,"unlocked":false}}"#
        )
    }

    #[test]
    fn four_answers_all_pass() {
        for answer in LOGIN_EASTER_EGG_ANSWERS {
            assert!(secure_password_match(answer), "{answer} 应该通过");
        }
        assert!(!secure_password_match("世界和平 "));
        assert!(!secure_password_match(""));
        assert!(!secure_password_match("world peace"));
    }

    #[test]
    fn missing_file_reads_as_empty_state() {
        let state = read_state(None);
        assert_eq!(state.get("schema"), Some(&Value::from(1)));
        assert_eq!(
            state.get("gateVersion"),
            Some(&Value::String(String::new()))
        );
        assert_eq!(state.get("resetComplete"), Some(&Value::Bool(false)));
        assert_eq!(state.get("resetAt"), Some(&Value::from(0)));
    }

    #[test]
    fn broken_json_reads_as_empty_state() {
        let state = read_state(Some("{bad"));
        assert_eq!(state.get("unlocked"), Some(&Value::Bool(false)));
    }

    #[test]
    fn string_booleans_are_not_booleans() {
        let raw = r#"{"gateVersion":"world-peace-v1","cookieResetVersion":"world-peace-v1","resetComplete":"true","unlocked":"true"}"#;
        let state = read_state(Some(raw));
        assert_eq!(state.get("resetComplete"), Some(&Value::Bool(false)));
        assert_eq!(state.get("unlocked"), Some(&Value::Bool(false)));
        let status = public_status(&state, VER);
        assert_eq!(status["resetComplete"], Value::Bool(false));
        assert_eq!(status["unlocked"], Value::Bool(false));
    }

    #[test]
    fn unlock_needs_a_completed_reset() {
        let raw = r#"{"gateVersion":"world-peace-v1","cookieResetVersion":"","resetComplete":false,"unlocked":false}"#;
        let err = plan_unlock(Some(raw), "世界和平", VER, 1).unwrap_err();
        assert_eq!(
            err["error"],
            Value::String("LOGIN_EASTER_EGG_RESET_INCOMPLETE".to_string())
        );
        // 文件不存在也一样：不能凭空解锁。
        let err = plan_unlock(None, "世界和平", VER, 1).unwrap_err();
        assert_eq!(
            err["error"],
            Value::String("LOGIN_EASTER_EGG_RESET_INCOMPLETE".to_string())
        );
    }

    #[test]
    fn unlock_rejects_a_wrong_wish() {
        let err = plan_unlock(Some(&good_state()), "世界和平!", VER, 1).unwrap_err();
        assert_eq!(
            err["error"],
            Value::String("LOGIN_EASTER_EGG_INVALID".to_string())
        );
    }

    #[test]
    fn unlock_accepts_and_merge_keeps_old_fields() {
        let state = read_state(Some(&good_state()));
        let patch = plan_unlock(Some(&good_state()), "World Peace", VER, 1699999999999).unwrap();
        let merged = merge_state(&state, &patch);
        assert_eq!(merged.get("unlocked"), Some(&Value::Bool(true)));
        assert_eq!(
            merged.get("unlockedAt"),
            Some(&Value::from(1699999999999i64))
        );
        // 旧字段不能丢：读回来的 cookieResetVersion 还在。
        assert_eq!(
            merged.get("cookieResetVersion"),
            Some(&Value::String(VER.to_string()))
        );
        let status = public_status(&merged, VER);
        assert_eq!(status["ok"], Value::Bool(true));
        assert_eq!(status["unlocked"], Value::Bool(true));
        assert_eq!(status["resetComplete"], Value::Bool(true));
    }

    #[test]
    fn wrong_version_locks_everything_again() {
        let raw = r#"{"gateVersion":"older","cookieResetVersion":"world-peace-v1","resetComplete":true,"unlocked":true}"#;
        let state = read_state(Some(raw));
        let status = public_status(&state, VER);
        assert_eq!(status["unlocked"], Value::Bool(false));
        assert_eq!(status["resetComplete"], Value::Bool(false));
        assert_eq!(status["gateVersion"], Value::String(VER.to_string()));
    }

    #[test]
    fn replay_reset_round_trips_to_unlockable() {
        let state = reset_for_replay_state(VER, 42);
        let status = public_status(&state, VER);
        assert_eq!(status["unlocked"], Value::Bool(false));
        assert_eq!(status["resetComplete"], Value::Bool(true));
        // 重置之后必须能再次解锁，否则「重看一遍」就变成永久锁死。
        assert!(plan_unlock(
            Some(&crate::js::js_stringify(&Value::Object(state))),
            "世界和平",
            VER,
            43
        )
        .is_ok());
        assert_eq!(
            reset_for_replay_result(VER)["replayReset"],
            Value::Bool(true)
        );
    }
}
