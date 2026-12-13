//! 歌词缓存（与 Electron `desktop/main.js` 的
//! `mineradio-cache-read-lyric` / `mineradio-cache-write-lyric` 对等）。
//!
//! 布局规则照抄 `desktop/cache-settings.js`：
//! - 设置文件 `<data>\cache-settings.json`（`rootPath` 可自定义缓存根）；
//! - 缓存根默认 `<data>\cache`，歌词落在 `<rootPath>/lyrics`；
//!   （`<data>` = 安装目录下的 `data\`，见 `crate::data_dir`；旧版是 `%APPDATA%\Mineradio`，
//!   首次启动会迁移过来。）
//! - 文件名是 `sha256(key)` 的小写 hex + `.json`（与 JS 的
//!   `crypto.createHash('sha256').update(...).digest('hex')` 逐字节一致）；
//! - 记录形如 `{version:1, cachedAt, payload}`，单条上限 1 MiB，整目录上限 96 MiB
//!   （超出后按 mtime 从旧到新删）。
//!
//! 与 JS 的一处刻意差异：JS 的 `pruneLyricCache()` 是异步 fire-and-forget，
//! 这里写完后**同步**裁剪（同一条命令内完成），结果是下一次 read 已经看不到超龄条目，
//! 对调用方更保守。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// 与 `desktop/main.js:150` 的 `LYRIC_CACHE_VERSION` 一致。
pub const LYRIC_CACHE_VERSION: i64 = 1;
/// 与 `desktop/main.js:152` 的 `LYRIC_CACHE_ENTRY_MAX_BYTES` 一致。
pub const LYRIC_CACHE_ENTRY_MAX_BYTES: u64 = 1024 * 1024;
/// 与 `desktop/main.js:151` 的 `LYRIC_CACHE_MAX_BYTES` 一致。
pub const LYRIC_CACHE_MAX_BYTES: u64 = 96 * 1024 * 1024;
/// 与 `desktop/main.js:149` 的 `CACHE_SETTINGS_FILE` 一致。
pub const CACHE_SETTINGS_FILE: &str = "cache-settings.json";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_millis() as i64)
        .unwrap_or(0)
}

/// 缓存根设置里的 `rootPath`：空值 / 非法值回落到 `<userData>/cache`（与 JS 的
/// `normalizeRootPath` 同一套回落），相对路径按当前工作目录解析（对应 `path.resolve`）。
fn normalize_root_path(candidate: &str) -> Option<PathBuf> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        Some(path)
    } else {
        std::env::current_dir().ok().map(|cwd| cwd.join(path))
    }
}

/// 歌词目录：`<rootPath>/lyrics`。`user_data` 只给测试用，生产传 data 根。
fn lyrics_dir_in(user_data: &Path) -> PathBuf {
    let default_root = user_data.join("cache");
    let root = std::fs::read_to_string(user_data.join(CACHE_SETTINGS_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|settings| {
            settings
                .get("rootPath")
                .and_then(Value::as_str)
                .and_then(normalize_root_path)
        })
        .unwrap_or(default_root);
    root.join("lyrics")
}

fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn lyric_cache_path(lyrics: &Path, key: &str) -> PathBuf {
    lyrics.join(format!("{}.json", sha256_hex(key)))
}

/// 目录里只认 `[0-9a-f]{64}.json`（与 JS prune 的正则一致）。
fn is_digest_name(name: &str) -> bool {
    match name.strip_suffix(".json") {
        Some(stem) => stem.len() == 64 && stem.bytes().all(|byte| byte.is_ascii_hexdigit()),
        None => false,
    }
}

fn touch(file: &Path) {
    if let Ok(handle) = std::fs::OpenOptions::new().write(true).open(file) {
        let now = SystemTime::now();
        let _ = handle.set_times(
            std::fs::FileTimes::new()
                .set_accessed(now)
                .set_modified(now),
        );
    }
}

fn read_failure(error: impl std::fmt::Display) -> Value {
    json!({ "ok": false, "hit": false, "error": error.to_string() })
}

fn write_failure(error: impl std::fmt::Display) -> Value {
    json!({ "ok": false, "error": error.to_string() })
}

fn read_lyric_cache_in(user_data: &Path, key: &Value) -> Value {
    // JS 对空 key 仍会算 sha256('') 的路径；只有 write 拒绝空 key。
    let key = key.as_str().unwrap_or("");
    let file = lyric_cache_path(&lyrics_dir_in(user_data), key);
    if !file.exists() {
        return json!({ "ok": true, "hit": false });
    }
    let metadata = match std::fs::metadata(&file) {
        Ok(metadata) => metadata,
        Err(error) => return read_failure(error),
    };
    if metadata.len() == 0 || metadata.len() > LYRIC_CACHE_ENTRY_MAX_BYTES {
        return json!({ "ok": true, "hit": false });
    }
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) => return read_failure(error),
    };
    let record: Value = match serde_json::from_str(&text) {
        Ok(record) => record,
        Err(error) => return read_failure(error),
    };
    let version_ok = record.get("version").and_then(Value::as_i64) == Some(LYRIC_CACHE_VERSION);
    let payload_ok = record.get("payload").map(Value::is_object).unwrap_or(false);
    if !version_ok || !payload_ok {
        return json!({ "ok": true, "hit": false });
    }
    // 读取即刷新 mtime：prune 按 mtime 淘汰，常用条目不该先被删。
    touch(&file);
    json!({
        "ok": true,
        "hit": true,
        "payload": record.get("payload").cloned().unwrap_or_else(|| json!({})),
        "cachedAt": record.get("cachedAt").and_then(Value::as_f64).unwrap_or(0.0),
    })
}

fn write_lyric_cache_in(user_data: &Path, key: &Value, payload: &Value) -> Value {
    let key = key.as_str().unwrap_or("");
    if key.is_empty() || !payload.is_object() || payload.is_array() {
        return json!({ "ok": false, "error": "INVALID_LYRIC_CACHE_PAYLOAD" });
    }
    let record = json!({
        "version": LYRIC_CACHE_VERSION,
        "cachedAt": now_ms(),
        "payload": payload,
    });
    // JS 用 JSON.stringify（紧凑），Rust 的 to_string 同样紧凑。
    let text = record.to_string();
    if text.len() as u64 > LYRIC_CACHE_ENTRY_MAX_BYTES {
        return json!({ "ok": false, "error": "LYRIC_CACHE_ENTRY_TOO_LARGE" });
    }
    let lyrics = lyrics_dir_in(user_data);
    if let Err(error) = std::fs::create_dir_all(&lyrics) {
        return write_failure(error);
    }
    let file = lyric_cache_path(&lyrics, key);
    let mut temporary = file.clone().into_os_string();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    if let Err(error) = std::fs::write(&temporary, text.as_bytes()) {
        let _ = std::fs::remove_file(&temporary);
        return write_failure(error);
    }
    if let Err(error) = std::fs::rename(&temporary, &file) {
        let _ = std::fs::remove_file(&temporary);
        return write_failure(error);
    }
    prune_lyric_cache(&lyrics);
    json!({ "ok": true })
}

/// 整目录超过 96 MiB 就从最旧删到回到上限内（对应 JS 的 `pruneLyricCache`）。
fn prune_lyric_cache(lyrics: &Path) {
    let Ok(entries) = std::fs::read_dir(lyrics) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !is_digest_name(&name) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
        files.push((entry.path(), metadata.len(), modified));
    }
    let mut total: u64 = files.iter().map(|(_, size, _)| *size).sum();
    files.sort_by_key(|(_, _, modified)| *modified);
    for (path, size, _) in files {
        if total <= LYRIC_CACHE_MAX_BYTES {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}

/// 生产入口：用真实的 data 根（安装目录 `data/`，不可写时回退 `%APPDATA%\Mineradio`）。
pub fn read_lyric_cache(key: &Value) -> Value {
    read_lyric_cache_in(
        &crate::locate_user_data_dir().unwrap_or_else(std::env::temp_dir),
        key,
    )
}

pub fn write_lyric_cache(key: &Value, payload: &Value) -> Value {
    write_lyric_cache_in(
        &crate::locate_user_data_dir().unwrap_or_else(std::env::temp_dir),
        key,
        payload,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_user_data(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mineradio-lyric-cache-{}-{}-{}",
            label,
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    #[test]
    fn write_then_read_round_trips_payload() {
        let user_data = temp_user_data("roundtrip");
        let payload = json!({ "lrc": "[00:01.00]hello", "translated": "你好" });
        let written = write_lyric_cache_in(&user_data, &json!("track:1"), &payload);
        assert_eq!(written["ok"], json!(true), "{written}");
        let read = read_lyric_cache_in(&user_data, &json!("track:1"));
        assert_eq!(read["ok"], json!(true), "{read}");
        assert_eq!(read["hit"], json!(true), "{read}");
        assert_eq!(read["payload"], payload);
        assert!(read["cachedAt"].as_f64().unwrap_or(0.0) > 0.0);
        let _ = std::fs::remove_dir_all(&user_data);
    }

    #[test]
    fn missing_entry_is_a_miss_not_an_error() {
        let user_data = temp_user_data("missing");
        let read = read_lyric_cache_in(&user_data, &json!("track:404"));
        assert_eq!(read["ok"], json!(true), "{read}");
        assert_eq!(read["hit"], json!(false), "{read}");
        let _ = std::fs::remove_dir_all(&user_data);
    }

    #[test]
    fn write_rejects_bad_payloads_and_oversized_records() {
        let user_data = temp_user_data("invalid");
        let array = write_lyric_cache_in(&user_data, &json!("k"), &json!([1, 2]));
        assert_eq!(array["error"], json!("INVALID_LYRIC_CACHE_PAYLOAD"));
        let empty_key = write_lyric_cache_in(&user_data, &json!(""), &json!({ "a": 1 }));
        assert_eq!(empty_key["error"], json!("INVALID_LYRIC_CACHE_PAYLOAD"));
        let huge = json!({ "lrc": "a".repeat(1024 * 1024) });
        let oversized = write_lyric_cache_in(&user_data, &json!("k"), &huge);
        assert_eq!(oversized["error"], json!("LYRIC_CACHE_ENTRY_TOO_LARGE"));
        let _ = std::fs::remove_dir_all(&user_data);
    }

    #[test]
    fn version_mismatch_and_empty_file_are_misses() {
        let user_data = temp_user_data("version");
        let lyrics = lyrics_dir_in(&user_data);
        std::fs::create_dir_all(&lyrics).expect("建歌词目录");
        let file = lyric_cache_path(&lyrics, "k");
        std::fs::write(&file, r#"{"version":2,"payload":{}}"#).expect("写坏版本");
        let read = read_lyric_cache_in(&user_data, &json!("k"));
        assert_eq!(read["hit"], json!(false), "{read}");
        std::fs::write(&file, b"").expect("写空文件");
        let read = read_lyric_cache_in(&user_data, &json!("k"));
        assert_eq!(read["ok"], json!(true), "{read}");
        assert_eq!(read["hit"], json!(false), "{read}");
        let _ = std::fs::remove_dir_all(&user_data);
    }

    #[test]
    fn custom_root_path_is_honored() {
        let user_data = temp_user_data("rootpath");
        let custom = user_data.join("custom-cache");
        std::fs::write(
            user_data.join(CACHE_SETTINGS_FILE),
            json!({ "version": 1, "rootPath": custom }).to_string(),
        )
        .expect("写设置");
        let written = write_lyric_cache_in(&user_data, &json!("k"), &json!({ "lrc": "x" }));
        assert_eq!(written["ok"], json!(true), "{written}");
        let expected = custom
            .join("lyrics")
            .join(format!("{}.json", sha256_hex("k")));
        assert!(expected.exists(), "歌词应落在自定义缓存根下");
        let _ = std::fs::remove_dir_all(&user_data);
    }

    #[test]
    fn digest_names_match_sha256_hex() {
        assert_eq!(
            sha256_hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(is_digest_name(&format!("{}.json", sha256_hex("k"))));
        assert!(!is_digest_name("not-a-digest.json"));
    }
}
