//! `server/server.js` 的 **beatmap 缓存**层：缓存 payload 压缩与缓存文件名。
//!
//! 真正的磁盘读写（`readBeatMapCache` / `writeBeatMapCache` / 目录创建）留给宿主 ——
//! 这一层只负责「同样的 key 一定落到同一个文件名」和「payload 该保留哪些字段」。
//!
//! ## 三个按 Rust 直觉会写错的地方
//!
//! 1. **`str.length > 240` 与 `slice(0, 48)` 都是 UTF-16 码元**，用 [`js_len`] 与
//!    [`js_truncate`]，不是字节数也不是字符数。
//! 2. **`/[^a-z0-9_.-]+/gi` 带 `i`**：大写字母保留原样，不会被替换成下划线。
//! 3. **`typeof map === 'object'` 对数组也为真**，所以 `map: []` 是合法 payload；
//!    只有 `null` / 缺键 / 标量才会被挡。
//!
//! 录制见 `scripts/record-update-misc.js`（23 条），回放见
//! `tests/beatmap_cache_recorded.rs`。

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};

use crate::js::{js_len, js_string, js_trim, js_truncate, js_truthy};

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

fn text_or_empty(value: Option<&Value>) -> String {
    value
        .filter(|item| js_truthy(item))
        .map(js_string)
        .unwrap_or_default()
}

fn unsafe_label_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"[^A-Za-z0-9_.-]+").expect("标签清洗正则"))
}

fn edge_underscore_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"^_+|_+$").expect("首尾下划线正则"))
}

/// `safeBeatMapCacheFile(key)` 的文件名部分：`<label>-<sha1>.json`，非法时 `None`。
///
/// 目录由宿主拼 —— 这里只保证文件名与 key 一一对应。
pub fn beat_map_cache_file_name(key: &Value) -> Option<String> {
    let raw = js_trim(&text_or_empty(Some(key))).to_string();
    if raw.is_empty() || js_len(&raw) > 240 {
        return None;
    }
    let hash = {
        let mut hasher = Sha1::new();
        hasher.update(raw.as_bytes());
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let replaced = unsafe_label_regex().replace_all(&raw, "_").to_string();
    let trimmed = edge_underscore_regex()
        .replace_all(&replaced, "")
        .to_string();
    let sliced = js_truncate(&trimmed, 48);
    let label = if sliced.is_empty() {
        "beatmap".to_string()
    } else {
        sliced
    };
    Some(format!("{label}-{hash}.json"))
}

/// `compactBeatMapCachePayload(body)`。`Date.now()` 换成 `now_ms` 参数。
pub fn compact_beat_map_cache_payload(body: &Value, now_ms: f64) -> Value {
    let key = js_trim(&text_or_empty(field(body, "key"))).to_string();
    let map = field(body, "map");
    let map_ok = matches!(map, Some(Value::Object(_)) | Some(Value::Array(_)));
    if key.is_empty() || !map_ok {
        return Value::Null;
    }
    let map = map.cloned().unwrap_or(Value::Null);
    let mut meta = Map::new();
    meta.insert(
        "provider".to_string(),
        Value::String(js_truncate(&text_or_empty(field(body, "provider")), 32)),
    );
    meta.insert(
        "title".to_string(),
        Value::String(js_truncate(&text_or_empty(field(body, "title")), 160)),
    );
    meta.insert(
        "artist".to_string(),
        Value::String(js_truncate(&text_or_empty(field(body, "artist")), 160)),
    );
    // `String(body.mode || 'mr').slice(0, 32)`
    let mode = {
        let raw = text_or_empty(field(body, "mode"));
        let chosen = if raw.is_empty() {
            "mr".to_string()
        } else {
            raw
        };
        js_truncate(&chosen, 32)
    };
    meta.insert("mode".to_string(), Value::String(mode));

    let mut out = Map::new();
    out.insert("v".to_string(), Value::from(1));
    out.insert("key".to_string(), Value::String(key));
    out.insert("savedAt".to_string(), crate::js::num(now_ms));
    out.insert("meta".to_string(), Value::Object(meta));
    out.insert("map".to_string(), map);
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn file_name_keeps_dots_and_dashes() {
        let name = beat_map_cache_file_name(&json!("netease:123456")).expect("有文件名");
        assert!(name.starts_with("netease_123456-"));
        assert!(name.ends_with(".json"));
    }

    #[test]
    fn file_name_falls_back_to_beatmap_label() {
        let name = beat_map_cache_file_name(&json!("!!!")).expect("有文件名");
        assert!(name.starts_with("beatmap-"));
    }

    #[test]
    fn file_name_rejects_too_long_and_empty() {
        assert!(beat_map_cache_file_name(&json!("")).is_none());
        assert!(beat_map_cache_file_name(&json!("k".repeat(241))).is_none());
        assert!(beat_map_cache_file_name(&json!("k".repeat(240))).is_some());
    }

    #[test]
    fn payload_rejects_scalar_map() {
        assert_eq!(
            compact_beat_map_cache_payload(&json!({ "key": "k", "map": "x" }), 1.0),
            Value::Null
        );
        assert!(compact_beat_map_cache_payload(&json!({ "key": "k", "map": [] }), 1.0).is_object());
    }
}
