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

// ================================================================ 缓存目录与盘符判定
//
// 这一节是 `beatCacheRootInfo()` 里唯一值得单独测的部分：**盘符判定必须与 Node 的
// `path.parse(...).root` 对齐**，因为「缓存不许落 C: 盘」这条规则完全靠它。
//
// ## 为什么把 `platform` 做成参数
//
// Node 的 `path` 默认实现是平台相关的，但 `path.win32` / `path.posix` 在任何平台都能用。
// 录制器（`scripts/record-beatmap-handler.js`）用这两套显式录出同一批用例的两种语义，
// 于是 fixture 在 Windows 与 Ubuntu CI 上都一致，Rust 侧不必依赖编译目标。
//
// ## 实现的是子集
//
// 只覆盖真实会出现的输入：`X:\…`、`X:/…`、`\\host\share\…`、posix `/…`，以及
// drive-relative（`E:foo`，按 Node 规则拼 cwd 或退回 `E:\`）。
// 不覆盖 `\\?\…` 设备路径的规范形式与 `\\` 这类残缺 UNC —— 真出现时按「尽力而为」处理，
// 结果与 Node 可能不同，但 `BEATMAP_CACHE_DIR` 不会是那种形状。

fn is_win_sep(byte: u8) -> bool {
    byte == b'\\' || byte == b'/'
}

/// `path.parse(dir).root`：只取根部分。`platform == "win32"` 走 Windows 语义，其余按 posix。
pub fn node_path_root(dir: &str, platform: &str) -> String {
    if platform != "win32" {
        return if dir.starts_with('/') {
            "/".to_string()
        } else {
            String::new()
        };
    }
    let bytes = dir.as_bytes();
    if bytes.is_empty() {
        return String::new();
    }
    if bytes.len() == 1 {
        return if is_win_sep(bytes[0]) {
            dir.to_string()
        } else {
            String::new()
        };
    }
    if is_win_sep(bytes[0]) && is_win_sep(bytes[1]) {
        // UNC：`\\host\share`。host 或 share 缺一段时 Node 退成单个分隔符。
        let mut index = 2;
        let host_start = index;
        while index < bytes.len() && !is_win_sep(bytes[index]) {
            index += 1;
        }
        let host = &dir[host_start..index];
        if host.is_empty() {
            return dir[..1].to_string();
        }
        while index < bytes.len() && is_win_sep(bytes[index]) {
            index += 1;
        }
        let share_start = index;
        while index < bytes.len() && !is_win_sep(bytes[index]) {
            index += 1;
        }
        let share = &dir[share_start..index];
        if share.is_empty() {
            return dir[..1].to_string();
        }
        let mut out = format!("\\\\{host}\\{share}");
        // `\\host\share` 后面还有内容时 root 带尾分隔符；正好到结尾则不带。
        if index < bytes.len() {
            out.push('\\');
        }
        return out;
    }
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        if bytes.len() >= 3 && is_win_sep(bytes[2]) {
            return dir[..3].to_string();
        }
        return dir[..2].to_string();
    }
    if is_win_sep(bytes[0]) {
        return dir[..1].to_string();
    }
    String::new()
}

fn is_absolute_path(text: &str, platform: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if platform != "win32" {
        return bytes[0] == b'/';
    }
    is_win_sep(bytes[0])
        || (bytes.len() >= 3
            && bytes[1] == b':'
            && bytes[0].is_ascii_alphabetic()
            && is_win_sep(bytes[2]))
}

fn normalize_path(text: &str, win: bool) -> String {
    let platform = if win { "win32" } else { "posix" };
    let root = node_path_root(text, platform);
    let sep = if win { '\\' } else { '/' };
    let root = if win { root.replace('/', "\\") } else { root };
    let rest = &text[root_len_raw(text, platform)..];
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split(['\\', '/']) {
        match part {
            "" | "." => {}
            ".." => {
                // 越过根的 `..` 直接丢弃（Node 同行为）
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return root;
    }
    let joined = parts.join(&sep.to_string());
    if root.is_empty() {
        joined
    } else if root.ends_with(sep) {
        format!("{root}{joined}")
    } else {
        format!("{root}{sep}{joined}")
    }
}

/// `node_path_root` 在**原始串**上的字节长度（root 只由 ASCII 分隔符与盘符组成）。
fn root_len_raw(text: &str, platform: &str) -> usize {
    node_path_root(text, platform).len()
}

/// `path.resolve(...)`：`input` 相对时拼到 `cwd` 下，然后归一化 `.` / `..` / 重复分隔符。
pub fn node_path_resolve(input: &str, cwd: &str, platform: &str) -> String {
    let win = platform == "win32";
    let sep = if win { '\\' } else { '/' };
    if input.is_empty() {
        return normalize_path(cwd, win);
    }
    if win {
        let bytes = input.as_bytes();
        // drive-relative：`E:` / `E:foo`。同盘拼 cwd，异盘退回该盘根。
        let drive_relative = bytes.len() >= 2
            && bytes[1] == b':'
            && bytes[0].is_ascii_alphabetic()
            && !(bytes.len() >= 3 && is_win_sep(bytes[2]));
        if drive_relative {
            let drive = &input[..2];
            let tail = &input[2..];
            let cwd_root = node_path_root(cwd, "win32");
            let same_drive = cwd_root.len() >= 2
                && cwd_root.as_bytes()[..2].eq_ignore_ascii_case(drive.as_bytes());
            let base = if same_drive {
                format!("{}{}{}", cwd.trim_end_matches(['\\', '/']), sep, tail)
            } else {
                format!("{drive}{sep}{tail}")
            };
            return normalize_path(&base, true);
        }
    }
    if is_absolute_path(input, platform) {
        return normalize_path(input, win);
    }
    let base = format!("{}{}{}", cwd.trim_end_matches(['\\', '/']), sep, input);
    normalize_path(&base, win)
}

/// `beatCacheRootInfo()` 的纯部分。`dir` 应是已 `path.resolve` 过的绝对路径，
/// `root_exists` 对应 `fs.existsSync(root)`。
pub fn beat_cache_root_info(dir: &str, platform: &str, root_exists: bool) -> Value {
    let root = node_path_root(dir, platform);
    let drive = if root.is_empty() {
        String::new()
    } else {
        root.trim_end_matches(['\\', '/']).to_uppercase()
    };
    let allowed = !root.is_empty() && drive != "C:";
    let available = allowed && root_exists;
    serde_json::json!({
        "dir": dir,
        "root": root,
        "drive": drive,
        "allowed": allowed,
        "available": available,
    })
}

/// `/api/beatmap/cache/status` 的应答体。
///
/// JS 原文（`server.js`，`sendJSON` 的第三个参数缺省 = 200）：
///
/// ```js
/// const info = beatCacheRootInfo();
/// sendJSON(res, {
///   enabled: info.allowed && info.available,
///   dir: info.dir,
///   drive: info.drive,
///   reason: !info.allowed ? 'C_DRIVE_DISABLED' : (!info.available ? 'TARGET_DRIVE_UNAVAILABLE' : ''),
///   mode: info.allowed && info.available ? 'disk' : 'memory-only',
/// });
/// ```
///
/// 三条要照抄的行为：
///
/// 1. `reason` 的三元是**嵌套**的：`!allowed` 优先于 `!available`。所以
///    `allowed=false, available=true` 仍回 `C_DRIVE_DISABLED`（fixture 第 7/8 条钉着）。
/// 2. `dir` 与 `drive` **原样透传**，不做归一化、不兜底 —— 相对路径与空串都照回。
/// 3. 键序是 `enabled / dir / drive / reason / mode`（`serde_json` 开了 `preserve_order`）。
///
/// `info` 传 [`beat_cache_root_info`] 的返回值；缺字段按 JS 的 `undefined` 语义退化成
/// falsy（`&&` 短路、`!undefined` 为真）。
pub fn beat_cache_status_body(info: &Value) -> Value {
    let allowed = truthy(info.get("allowed"));
    let available = truthy(info.get("available"));
    let dir = info.get("dir").and_then(Value::as_str).unwrap_or("");
    let drive = info.get("drive").and_then(Value::as_str).unwrap_or("");
    let enabled = allowed && available;
    let reason = if !allowed {
        "C_DRIVE_DISABLED"
    } else if !available {
        "TARGET_DRIVE_UNAVAILABLE"
    } else {
        ""
    };
    let mode = if enabled { "disk" } else { "memory-only" };
    serde_json::json!({
        "enabled": enabled,
        "dir": dir,
        "drive": drive,
        "reason": reason,
        "mode": mode,
    })
}

/// JS 的真值判定：`undefined` / `null` / `false` / `0` / `''` / `NaN` 为假。
///
/// `info` 里 `allowed` / `available` 都是布尔，理论上走不到别的分支；这里仍然按
/// 通用真值表判，是为了与 JS 的 `&&` / `!` 语义对齐（万一将来字段类型变了）。
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number
            .as_f64()
            .map(|n| n != 0.0 && !n.is_nan())
            .unwrap_or(false),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

/// `BEATMAP_CACHE_DIR` 的计算：`MINERADIO_BEAT_CACHE_DIR` 优先，否则
/// `<project_root>/userdata/cache/beatmaps`，最后统一 `path.resolve`。
pub fn resolve_beat_cache_dir(
    configured: Option<&str>,
    project_root: &str,
    cwd: &str,
    platform: &str,
) -> String {
    let sep = if platform == "win32" { "\\" } else { "/" };
    let raw = match configured {
        Some(value) if !crate::js::js_trim(value).is_empty() => value.to_string(),
        _ => {
            let base = project_root.trim_end_matches(['\\', '/']);
            if base.is_empty() {
                format!("userdata{sep}cache{sep}beatmaps")
            } else {
                format!("{base}{sep}userdata{sep}cache{sep}beatmaps")
            }
        }
    };
    node_path_resolve(&raw, cwd, platform)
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
