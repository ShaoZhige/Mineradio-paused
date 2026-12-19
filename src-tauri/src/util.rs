//! 壳层共享的纯函数工具：时间戳、JS 语义转换、文本清洗。
//!
//! 这里只放无状态、无 Tauri / Windows 依赖的小工具，便于单元测试；文件系统与
//! data root 的统一入口在 [`crate::storage`]。
//!
//! 注意：`js_string` 系列并不完全等价，注释里标明了各自对齐的 JS 写法，调用方
//! 不要随意互换：
//!
//! - [`js_string`]：`String(value == null ? '' : value)`（playlists 用）。
//! - [`js_string_strict`]：`String(value)`（custom-source 用，`null` → `"null"`）。
//! - [`js_string_or_empty`] / [`js_string_or`]：`String(x || '')`（system 剪贴板等用）。
//! - [`js_or_string`]：`value || fallback`（custom-source 用）。

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

const FORBIDDEN_KEYS: [&str; 3] = ["__proto__", "prototype", "constructor"];

// ===========================================================================
// 时间戳
// ===========================================================================

/// 当前 Unix 毫秒时间戳（有符号，用于 JSON 的 `updatedAt` / 缓存时间等字段）。
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_millis() as i64)
        .unwrap_or(0)
}

/// 当前 Unix 毫秒时间戳（无符号，用于文件名/唯一后缀等）。
pub(crate) fn now_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_millis() as u64)
        .unwrap_or(0)
}

// ===========================================================================
// JS 字符串 / 数字语义
// ===========================================================================

/// JS `String(number)` 对 Number 的近似实现。
pub(crate) fn js_number_string(number: f64) -> String {
    if number.is_nan() {
        "NaN".to_string()
    } else if number.is_infinite() {
        if number.is_sign_negative() {
            "-Infinity".to_string()
        } else {
            "Infinity".to_string()
        }
    } else if number.fract() == 0.0 && number.abs() < 1e15 {
        format!("{}", number as i64)
    } else {
        format!("{number}")
    }
}

/// JS `String(value == null ? '' : value)` 的近似实现（playlists 用）。
pub(crate) fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number_string(number.as_f64().unwrap_or(0.0)),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// JS `String(value)` 的标量分支（custom-source 用）：`null` → `"null"`，数字保留
/// serde_json 的原始文本（不做整数化）。
pub(crate) fn js_string_strict(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(js_string_strict)
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// JS `Number(value)`：非法/缺失返回 `NaN`，`null` 返回 0。
pub(crate) fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Array(_)) | Some(Value::Object(_)) => f64::NAN,
    }
}

/// halo 用的 `Number(x) || 0`：非数字、`null`、`NaN` 都折成 0。
pub(crate) fn js_number_or_zero(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().filter(|x| x.is_finite()).unwrap_or(0.0),
        Some(Value::Bool(flag)) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// JS 真值判断（空串、0、null、undefined、false、NaN 为假）。
pub(crate) fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

/// halo 风格的真值判断：等价于 [`truthy`]，但入参是 `&Value`（JSON 里没有 NaN，
/// 两种写法在 serde_json 能表示的值上结果一致）。
pub(crate) fn js_truthy(value: &Value) -> bool {
    truthy(Some(value))
}

/// 复刻 `String(x || '')` 对常见标量的行为（剪贴板写入等用）。
pub(crate) fn js_string_or_empty(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => {
            let float = number.as_f64().unwrap_or(0.0);
            if float == 0.0 {
                String::new()
            } else {
                number.to_string()
            }
        }
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => String::new(),
        Value::Null => String::new(),
        Value::Array(items) => items
            .iter()
            .map(js_string_or_empty)
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// 复刻 `String(x || fallback)`（空串也走 fallback）。
pub(crate) fn js_string_or(value: &Value, fallback: &str) -> String {
    let text = js_string_or_empty(value);
    if text.is_empty() {
        fallback.to_string()
    } else {
        text
    }
}

/// JS 的 `value || fallback`（用于 custom-source 的 `item.name || key` 这类写法）。
pub(crate) fn js_or_string(value: Option<&Value>, fallback: &str) -> String {
    match value {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(Value::Number(number)) if number.as_f64() != Some(0.0) => number.to_string(),
        Some(Value::Bool(true)) => "true".to_string(),
        Some(Value::Array(items)) if !items.is_empty() => {
            js_string_strict(&Value::Array(items.clone()))
        }
        _ => fallback.to_string(),
    }
}

// ===========================================================================
// 文本清洗 / 值规范化
// ===========================================================================

pub(crate) fn take_chars(text: &str, max_length: usize) -> String {
    text.chars().take(max_length).collect()
}

pub(crate) fn truncate_chars(text: &str, max_length: usize) -> String {
    if text.chars().count() <= max_length {
        return text.to_string();
    }
    text.chars().take(max_length).collect()
}

/// playlists 的 `cleanText`：先按 JS 字符串语义转换，再 trim、回退、按字符截断。
pub(crate) fn clean_text_value(value: &Value, fallback: &str, max_length: usize) -> String {
    let text = js_string(value);
    let text: String = text.chars().filter(|ch| *ch != '\0').collect();
    let text = text.trim();
    let chosen = if text.is_empty() { fallback } else { text };
    take_chars(chosen, max_length)
}

/// playlists 的 `cleanText`（可空入参）。
pub(crate) fn clean_text(value: Option<&Value>, fallback: &str, max_length: usize) -> String {
    match value {
        Some(value) => clean_text_value(value, fallback, max_length),
        None => take_chars(fallback, max_length),
    }
}

/// files 的 `clean_text`：只对字符串取原文，其它标量走 `serde_json::Value::to_string`
/// （与 playlists 的 JS 字符串语义不同，音轨记录必须保留这一差异）。
pub(crate) fn clean_text_scalar(
    value: Option<&Value>,
    fallback: &str,
    max_length: usize,
) -> String {
    let raw = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let cleaned = raw.replace('\0', "");
    let trimmed = cleaned.trim();
    let text = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    truncate_chars(text, max_length)
}

/// JS `cleanValue`（playlists 用）：嵌套容器最多两层、数组 20 项、对象 24 键；
/// `depth >= 2` 的数组/对象会被丢弃（标量仍保留）。
pub(crate) fn clean_value(value: &Value, depth: usize) -> Option<Value> {
    match value {
        Value::Null => Some(Value::Null),
        Value::Bool(_) => Some(value.clone()),
        Value::Number(number) => Some(if number.as_f64().is_some_and(f64::is_finite) {
            value.clone()
        } else {
            Value::from(0)
        }),
        Value::String(_) => Some(Value::String(clean_text_value(value, "", 4096))),
        Value::Array(items) => {
            if depth >= 2 {
                return None;
            }
            let cleaned: Vec<Value> = items
                .iter()
                .take(20)
                .filter_map(|item| clean_value(item, depth + 1))
                .collect();
            Some(Value::Array(cleaned))
        }
        Value::Object(object) => {
            if depth >= 2 {
                return None;
            }
            let mut output = Map::new();
            for (key, item) in object.iter().take(24) {
                if FORBIDDEN_KEYS.contains(&key.as_str()) {
                    continue;
                }
                if let Some(cleaned) = clean_value(item, depth + 1) {
                    output.insert(key.clone(), cleaned);
                }
            }
            Some(Value::Object(output))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn now_ms_is_post_epoch() {
        assert!(now_ms() > 1_600_000_000_000);
        assert!(now_ms_u64() > 1_600_000_000_000);
    }

    #[test]
    fn js_string_variants_keep_their_own_semantics() {
        assert_eq!(js_string(&Value::Null), "");
        assert_eq!(js_string_strict(&Value::Null), "null");
        assert_eq!(js_string(&json!([1, 2, 3])), "1,2,3");
        assert_eq!(js_string(&json!({"a": 1})), "[object Object]");
        assert_eq!(js_string_strict(&json!(1.0)), "1.0");
        assert_eq!(js_string_or_empty(&json!(0)), "");
        assert_eq!(js_string_or(&json!(""), "fallback"), "fallback");
        assert_eq!(js_or_string(Some(&json!("")), "fallback"), "fallback");
        assert_eq!(js_or_string(Some(&json!(7)), "fallback"), "7");
    }

    #[test]
    fn js_number_and_truthy_match_js() {
        assert_eq!(js_number(None), 0.0);
        assert_eq!(js_number(Some(&json!(" 2.5 "))), 2.5);
        assert!(js_number(Some(&json!("nope"))).is_nan());
        assert_eq!(js_number_or_zero(Some(&json!("nope"))), 0.0);
        assert!(truthy(Some(&json!(1))));
        assert!(!truthy(Some(&json!(0))));
        assert!(!truthy(Some(&json!(""))));
        assert!(js_truthy(&json!({})));
    }

    #[test]
    fn clean_text_scalar_differs_from_playlist_variant() {
        assert_eq!(clean_text(Some(&json!(1.0)), "", 10), "1");
        assert_eq!(clean_text_scalar(Some(&json!(1.0)), "", 10), "1.0");
        assert_eq!(clean_text_scalar(None, "fallback", 4), "fall");
        assert_eq!(clean_text(Some(&json!("  a\0b  ")), "", 10), "ab");
    }

    #[test]
    fn clean_value_limits_depth_and_blocks_proto_keys() {
        let cleaned = clean_value(
            &json!({
                "__proto__": {"x": 1},
                "ok": [1, " a "],
                "deep": {"k": "v", "deeper": {"z": 1}}
            }),
            0,
        )
        .expect("object survives");
        assert!(cleaned.get("__proto__").is_none());
        assert_eq!(cleaned["ok"], json!([1, "a"]));
        assert_eq!(cleaned["deep"], json!({"k": "v"}));
    }
}
