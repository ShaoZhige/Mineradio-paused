//! 歌词缓存桥接命令（实现在 `crate::lyric_cache`）。

use serde_json::Value;

#[tauri::command]
pub fn lyric_cache_read(key: Option<Value>) -> Value {
    crate::lyric_cache::read_lyric_cache(&key.unwrap_or(Value::Null))
}

#[tauri::command]
pub fn lyric_cache_write(key: Option<Value>, payload: Option<Value>) -> Value {
    crate::lyric_cache::write_lyric_cache(
        &key.unwrap_or(Value::Null),
        &payload.unwrap_or(Value::Null),
    )
}
