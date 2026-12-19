//! 壳层统一的持久化入口：data root、缓存根解析、JSON 原子读写。
//!
//! - [`data_root`] 是壳层取用户数据目录的唯一入口（语义见 [`crate::data_dir`]：
//!   `MINERADIO_DATA_DIR` > `<exe>\data` > `%APPDATA%\Mineradio` 回退，首次启动
//!   的迁移由 [`crate::data_dir::bootstrap`] 在 `main` 早期完成）。
//! - [`write_text_atomic`] 统一「同目录临时文件 + rename」的落盘方式；临时文件名
//!   带 pid 与进程内序号，任何一步失败都会清理残留，不会留下半截目标文件。
//! - [`read_json`] / [`write_json_atomic`] 只是 `serde_json` + 上面的薄封装；
//!   pretty 输出与调用方原来的字节输出保持一致。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

/// data root（见 [`crate::data_dir::resolve_data_root`]）。首次调用会触发解析并
/// 缓存；`main` 已经先调用过 `data_dir::bootstrap()`，这里通常只是读缓存。
pub(crate) fn data_root() -> Option<PathBuf> {
    crate::data_dir::resolve_data_root()
}

/// 生产命令的兜底：拿不到 data root 时退回系统临时目录（与既有调用点一致）。
pub(crate) fn data_root_or_temp() -> PathBuf {
    data_root().unwrap_or_else(std::env::temp_dir)
}

/// 缓存根解析：`<user_data>/cache-settings.json` 的 `rootPath`。
///
/// 与既有的两处实现统一后保持同一结果：
/// - 文件缺失 / 坏 JSON / 非字符串 `rootPath` / 空白 → `<user_data>/cache`；
/// - 相对路径按当前工作目录解析（`std::path::absolute`，对应 JS `path.resolve`）；
/// - 解析失败也回落到默认缓存根。
///
/// 文件名常量沿用 [`crate::lyric_cache::CACHE_SETTINGS_FILE`]，避免两处各写一份。
pub(crate) fn cache_settings_root(user_data: &Path) -> PathBuf {
    let fallback = user_data.join("cache");
    let file = user_data.join(crate::lyric_cache::CACHE_SETTINGS_FILE);
    let Some(parsed) = read_json(&file).ok() else {
        return fallback;
    };
    let Some(root_text) = parsed.get("rootPath").and_then(Value::as_str) else {
        return fallback;
    };
    let trimmed = root_text.trim();
    if trimmed.is_empty() {
        return fallback;
    }
    std::path::absolute(trimmed).unwrap_or(fallback)
}

// ===========================================================================
// 原子写 / JSON 读写
// ===========================================================================

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 与目标同目录的唯一临时文件名：`<file>.<pid>.<seq>.tmp`。
fn temporary_path_for(file: &Path) -> PathBuf {
    let mut temporary = file.as_os_str().to_os_string();
    temporary.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    PathBuf::from(temporary)
}

/// 原子写入文本：先写同目录临时文件，再 `rename` 覆盖目标；失败时清理临时文件。
pub(crate) fn write_text_atomic(file: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let temporary = temporary_path_for(file);
    let result = fs::write(&temporary, text).and_then(|()| fs::rename(&temporary, file));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// 原子写入 pretty JSON（`serde_json::to_string_pretty`，无尾换行）。
pub(crate) fn write_json_atomic(file: &Path, value: &Value) -> io::Result<()> {
    let text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    write_text_atomic(file, &text)
}

/// 读取并反序列化 JSON 文件；IO 错误与解析错误都收在 `io::Result` 里。
pub(crate) fn read_json(file: &Path) -> io::Result<Value> {
    let text = fs::read_to_string(file)?;
    serde_json::from_str(&text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mineradio-storage-{label}-{}-{}",
            std::process::id(),
            crate::util::now_ms_u64()
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    #[test]
    fn atomic_text_write_creates_parent_overwrites_and_leaves_no_tmp() {
        let dir = temp_dir("atomic");
        let file = dir.join("nested").join("state.json");
        write_text_atomic(&file, "first").expect("first write");
        write_text_atomic(&file, "second").expect("overwrite");
        assert_eq!(fs::read_to_string(&file).expect("read back"), "second");
        let leftovers: Vec<String> = fs::read_dir(file.parent().expect("parent"))
            .expect("list parent")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "unexpected temp files: {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_helpers_round_trip_pretty_and_compact() {
        let dir = temp_dir("json");
        let pretty = dir.join("pretty.json");
        let value = json!({ "version": 1, "rootPath": "C:\\cache" });
        write_json_atomic(&pretty, &value).expect("pretty");
        assert!(fs::read_to_string(&pretty)
            .expect("pretty text")
            .contains('\n'));
        let read = read_json(&pretty).expect("read json");
        assert_eq!(read, value);
        let bad = dir.join("bad.json");
        fs::write(&bad, "{not json").expect("write bad json");
        assert!(read_json(&bad).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_settings_root_honors_custom_blank_and_bad_settings() {
        let user_data = temp_dir("cache-root");
        assert_eq!(cache_settings_root(&user_data), user_data.join("cache"));

        let custom = user_data.join("custom-cache");
        fs::write(
            user_data.join(crate::lyric_cache::CACHE_SETTINGS_FILE),
            json!({ "version": 1, "rootPath": custom }).to_string(),
        )
        .expect("write settings");
        assert_eq!(cache_settings_root(&user_data), custom);

        fs::write(
            user_data.join(crate::lyric_cache::CACHE_SETTINGS_FILE),
            json!({ "rootPath": "   " }).to_string(),
        )
        .expect("write blank settings");
        assert_eq!(cache_settings_root(&user_data), user_data.join("cache"));

        fs::write(
            user_data.join(crate::lyric_cache::CACHE_SETTINGS_FILE),
            "{not valid json",
        )
        .expect("write bad settings");
        assert_eq!(cache_settings_root(&user_data), user_data.join("cache"));
        let _ = fs::remove_dir_all(&user_data);
    }
}
