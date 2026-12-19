//! 内置歌单库（P3：契约里 `listBuiltInPlaylists` 等 9 个方法）。
//!
//! 逻辑在 `crate::playlists`，读写 data 根下的 `built-in-playlists.json`
//! （旧版在 `%APPDATA%\Mineradio`，首次启动会迁移过来）。前端调用点是
//! `public/js/modules/06-lyrics/00-built-in-playlists.js` 等处的
//! `window.desktopWindow.*`，覆写在 `bridge/commands.js`。

use serde_json::Value;

/// 内置歌单库单例：第一次调用时才读盘（测试不会碰真用户目录）。
static BUILT_IN_PLAYLISTS: std::sync::OnceLock<crate::playlists::BuiltInPlaylistLibrary> =
    std::sync::OnceLock::new();

fn built_in_playlists() -> &'static crate::playlists::BuiltInPlaylistLibrary {
    BUILT_IN_PLAYLISTS.get_or_init(|| {
        crate::playlists::BuiltInPlaylistLibrary::new(crate::storage::data_root_or_temp())
    })
}

/// JS 的 `undefined` 与 `null` 在这里都折成 `null`：两端对「没有值」的语义一致。
fn null_if_missing(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
}

#[tauri::command]
pub fn builtin_playlists_list() -> Value {
    built_in_playlists().list_sync()
}

#[tauri::command]
pub fn builtin_playlist_page(id: Option<Value>, options: Option<Value>) -> Value {
    built_in_playlists().page(&null_if_missing(id), &null_if_missing(options))
}

#[tauri::command]
pub fn builtin_playlist_create(name: Option<Value>) -> Result<Value, String> {
    built_in_playlists().create(&null_if_missing(name))
}

#[tauri::command]
pub fn builtin_playlist_rename(id: Option<Value>, name: Option<Value>) -> Result<Value, String> {
    built_in_playlists().rename(&null_if_missing(id), &null_if_missing(name))
}

#[tauri::command]
pub fn builtin_playlist_delete(id: Option<Value>) -> Result<Value, String> {
    built_in_playlists().delete(&null_if_missing(id))
}

#[tauri::command]
pub fn builtin_playlist_add_track(
    id: Option<Value>,
    track: Option<Value>,
) -> Result<Value, String> {
    built_in_playlists().add_track(&null_if_missing(id), &null_if_missing(track))
}

#[tauri::command]
pub fn builtin_playlist_add_tracks(
    id: Option<Value>,
    tracks: Option<Value>,
) -> Result<Value, String> {
    built_in_playlists().add_tracks(&null_if_missing(id), &null_if_missing(tracks))
}

#[tauri::command]
pub fn builtin_playlist_remove_track(
    id: Option<Value>,
    index: Option<Value>,
) -> Result<Value, String> {
    built_in_playlists().remove_track(&null_if_missing(id), &null_if_missing(index))
}

#[tauri::command]
pub fn builtin_playlist_reorder_track(
    id: Option<Value>,
    from: Option<Value>,
    to: Option<Value>,
) -> Result<Value, String> {
    built_in_playlists().reorder_track(
        &null_if_missing(id),
        &null_if_missing(from),
        &null_if_missing(to),
    )
}
