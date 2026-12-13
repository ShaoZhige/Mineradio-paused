//! 内置歌单库（契约里的 `listBuiltInPlaylists` / `getBuiltInPlaylistPage` /
//! `createBuiltInPlaylist` / `renameBuiltInPlaylist` / `deleteBuiltInPlaylist` /
//! `addBuiltInPlaylistTrack` / `addBuiltInPlaylistTracks` /
//! `removeBuiltInPlaylistTrack` / `reorderBuiltInPlaylistTrack`）。
//!
//! 逻辑照抄 `desktop/built-in-playlist-library.js`（348 行）：读写 data 根下的
//! `built-in-playlists.json`（旧版在 `%APPDATA%\Mineradio`，首次启动会迁移），同一套
//! 清洗规则、去重身份、上限和错误码 —— 两个版本必须能互相读对方的歌单，否则用户换版本
//! 就丢"我的歌单"。
//!
//! 刻意的取舍与偏差（同步记在 `docs/STATUS.md`）：
//!
//! - 文件读写是同步的（文件 ≤32MB），调用方是 Tauri 命令；写用临时文件 + rename，
//!   与 `writeJsonAtomic` 同套路。
//! - 内存里保留一份 `Mutex<Vec<Map>>`，等价于 JS 的 `this.playlists`；同进程内的变更
//!   由 `mutation` 锁串行化，跨进程并发写不做隔离（JS 版同样只靠进程内串行化）。
//! - Electron 在 `page()` 里会按 `localFileId` 回查本地曲库、刷新 `localUrl`/`cover`
//!   （`resolveBuiltInPlaylistLocalTracks`）。本地曲库还没进 Tauri，这里跳过该步：
//!   带 local provider 的曲目会保留导入时刻的快照 URL，直到本地曲库搬完。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

/// 歌单索引文件名；与 Electron 的 `BUILT_IN_PLAYLIST_FILE` 相同。
pub const BUILT_IN_PLAYLIST_FILE: &str = "built-in-playlists.json";
/// 索引格式版本；与 Electron 的 `BUILT_IN_PLAYLIST_VERSION` 相同。
pub const BUILT_IN_PLAYLIST_VERSION: f64 = 1.0;

const MAX_PLAYLISTS: usize = 100;
const MAX_TRACKS_PER_PLAYLIST: usize = 5000;
const MAX_INDEX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TRACK_BYTES: usize = 48 * 1024;

/// 允许进歌单的 provider；Apple Music 必须在内（见 JS 文件顶部注释）。
const ALLOWED_PROVIDERS: [&str; 7] = [
    "netease",
    "qq",
    "kugou",
    "qishui",
    "local",
    "spotify",
    "applemusic",
];

/// 单曲落盘时保留的字段白名单；与 JS 的 `TRACK_FIELDS` 逐项对应。
const TRACK_FIELDS: [&str; 66] = [
    "provider",
    "source",
    "type",
    "id",
    "providerSongId",
    "provider_song_id",
    "trackId",
    "track_id",
    "mid",
    "songmid",
    "mediaMid",
    "media_mid",
    "qqId",
    "hash",
    "fileHash",
    "audioHash",
    "albumId",
    "album_id",
    "albumMid",
    "albummid",
    "albumAudioId",
    "album_audio_id",
    "mixSongId",
    "mix_song_id",
    "hqHash",
    "hq_hash",
    "sqHash",
    "sq_hash",
    "resHash",
    "res_hash",
    "name",
    "title",
    "artist",
    "album",
    "cover",
    "duration",
    "durationMs",
    "dt",
    "fee",
    "Fee",
    "playable",
    "playbackMode",
    "recommendationSource",
    "localKey",
    "localFileId",
    "localUrl",
    "localPath",
    "localMissing",
    "hasLyric",
    "lyricSource",
    "vipRequired",
    "needVip",
    "onlyVipPlayable",
    "only_vip_playable",
    "privilege",
    "Privilege",
    "mediaPrivilege",
    "media_privilege",
    "spotifyId",
    "spotifyUri",
    "uri",
    "previewUrl",
    "restriction",
    // Apple Music 的可播 id：`id` 可能是 `a.<数字>` 资料库行号，真正的 catalogId 也要带。
    "catalogId",
    "appleMusicId",
    "storefront",
];

const FORBIDDEN_KEYS: [&str; 3] = ["__proto__", "prototype", "constructor"];

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_millis() as i64)
        .unwrap_or(0)
}

/// JS `String(value == null ? '' : value)` 的近似实现。
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number_string(number.as_f64().unwrap_or(0.0)),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn js_number_string(number: f64) -> String {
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

/// JS `Number(value)`：非法/缺失返回 `NaN`，`null` 返回 0。
fn js_number(value: Option<&Value>) -> f64 {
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

/// JS 真值判断（空串、0、null、undefined、false、NaN 为假）。
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

fn take_chars(text: &str, max_length: usize) -> String {
    text.chars().take(max_length).collect()
}

fn clean_text_value(value: &Value, fallback: &str, max_length: usize) -> String {
    let text = js_string(value);
    let text: String = text.chars().filter(|ch| *ch != '\0').collect();
    let text = text.trim();
    let chosen = if text.is_empty() { fallback } else { text };
    take_chars(chosen, max_length)
}

/// JS `String(value == null ? '' : value)` 后 trim（用于 id 这类本来就是字符串的值）。
fn clean_text(value: Option<&Value>, fallback: &str, max_length: usize) -> String {
    match value {
        Some(value) => clean_text_value(value, fallback, max_length),
        None => take_chars(fallback, max_length),
    }
}

/// JS `cleanValue`：限深 2、数组 20 项、对象 24 键；`depth >= 2` 的标量丢弃。
fn clean_value(value: &Value, depth: usize) -> Option<Value> {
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

fn pick_truthy(track: &Value, keys: &[&str]) -> Value {
    for key in keys {
        if let Some(value) = track.get(*key) {
            if truthy(Some(value)) {
                return value.clone();
            }
        }
    }
    Value::Null
}

fn normalize_provider(track: &Value) -> String {
    let raw = clean_text_value(&pick_truthy(track, &["provider", "source", "type"]), "", 32);
    let source = raw.to_lowercase();
    if source == "applemusic" || source == "apple_music" {
        return "applemusic".to_string();
    }
    if truthy(track.get("appleMusicId")) {
        return "applemusic".to_string();
    }
    if source == "spotify" || truthy(track.get("spotifyId")) || truthy(track.get("spotifyUri")) {
        return "spotify".to_string();
    }
    if source == "local"
        || truthy(track.get("localFileId"))
        || truthy(track.get("localKey"))
        || truthy(track.get("localUrl"))
    {
        return "local".to_string();
    }
    if source == "qq" {
        return "qq".to_string();
    }
    if source == "kugou"
        || truthy(track.get("hash"))
        || truthy(track.get("fileHash"))
        || truthy(track.get("audioHash"))
    {
        return "kugou".to_string();
    }
    if source == "qishui" {
        return "qishui".to_string();
    }
    "netease".to_string()
}

/// JS `trackIdentity`：按 provider 选身份字段，拼成 `provider:value`。
pub fn track_identity(track: &Value) -> String {
    let provider = normalize_provider(track);
    let value = match provider.as_str() {
        "local" => {
            let picked = pick_truthy(track, &["localFileId", "localKey"]);
            if truthy(Some(&picked)) {
                picked
            } else {
                let id = js_string(track.get("id").unwrap_or(&Value::Null));
                Value::String(id.strip_prefix("local:").unwrap_or(&id).to_string())
            }
        }
        "qq" => pick_truthy(track, &["mid", "songmid", "id"]),
        "kugou" => pick_truthy(track, &["hash", "fileHash", "audioHash", "id"]),
        "qishui" => pick_truthy(track, &["id", "providerSongId", "trackId", "track_id"]),
        "spotify" => pick_truthy(track, &["spotifyId", "providerSongId", "id"]),
        "applemusic" => pick_truthy(track, &["catalogId", "appleMusicId", "id"]),
        _ => pick_truthy(track, &["id"]),
    };
    let value = clean_text_value(&value, "", 512);
    if value.is_empty() {
        String::new()
    } else if provider == "kugou" {
        format!("{provider}:{}", value.to_lowercase())
    } else {
        format!("{provider}:{value}")
    }
}

/// JS `sanitizeTrack`：白名单字段清洗 + 默认值 + 身份去重键 + 48KB 上限。
pub fn sanitize_track(source: &Value) -> Option<Value> {
    if !source.is_object() {
        return None;
    }
    let provider = normalize_provider(source);
    if !ALLOWED_PROVIDERS.contains(&provider.as_str()) {
        return None;
    }
    let mut track = Map::new();
    for field in TRACK_FIELDS {
        let Some(raw) = source.get(field) else {
            continue;
        };
        if raw.is_null() || raw.as_str() == Some("") {
            continue;
        }
        if let Some(cleaned) = clean_value(raw, 0) {
            if cleaned.as_str() != Some("") {
                track.insert(field.to_string(), cleaned);
            }
        }
    }
    track.insert("provider".to_string(), Value::String(provider.clone()));
    track.insert("source".to_string(), Value::String(provider.clone()));
    if !truthy(track.get("type")) {
        let default_type = match provider.as_str() {
            "local" => "local",
            "qq" => "qq",
            "spotify" => "spotify",
            "applemusic" => "applemusic",
            _ => "song",
        };
        track.insert("type".to_string(), Value::String(default_type.to_string()));
    }
    let name = clean_text_value(
        &pick_truthy(&Value::Object(track.clone()), &["name", "title"]),
        "未知歌曲",
        1000,
    );
    let title = clean_text_value(
        &pick_truthy(&Value::Object(track.clone()), &["title"]),
        &name,
        1000,
    );
    let title = if title.is_empty() {
        take_chars(&name, 1000)
    } else {
        title
    };
    let artist_fallback = if provider == "local" {
        "本地文件"
    } else {
        "未知歌手"
    };
    let artist = match track.get("artist") {
        Some(value) => clean_text_value(value, artist_fallback, 1000),
        None => artist_fallback.to_string(),
    };
    track.insert("name".to_string(), Value::String(name));
    track.insert("title".to_string(), Value::String(title));
    track.insert("artist".to_string(), Value::String(artist));
    let identity = track_identity(&Value::Object(track.clone()));
    if identity.is_empty() {
        return None;
    }
    track.insert("builtInIdentity".to_string(), Value::String(identity));
    let serialized = serde_json::to_string(&Value::Object(track.clone())).ok()?;
    if serialized.len() > MAX_TRACK_BYTES {
        return None;
    }
    Some(Value::Object(track))
}

fn is_playlist_id(text: &str) -> bool {
    text.len() == 24
        && text
            .chars()
            .all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch))
}

fn number_or_now(value: Option<&Value>) -> i64 {
    let number = js_number(value);
    let chosen = if number.is_finite() && number != 0.0 {
        number
    } else {
        now_ms() as f64
    };
    chosen.max(0.0).floor() as i64
}

/// JS `sanitizePlaylist`：id 校验、曲目逐条清洗去重、时间戳兜底。
fn sanitize_playlist(source: &Value) -> Option<Value> {
    if !source.is_object() {
        return None;
    }
    let id = clean_text(source.get("id"), "", 64).to_lowercase();
    if !is_playlist_id(&id) {
        return None;
    }
    let mut tracks: Vec<Value> = Vec::new();
    let mut seen = HashSet::new();
    if let Some(Value::Array(items)) = source.get("tracks") {
        for item in items.iter().take(MAX_TRACKS_PER_PLAYLIST) {
            let Some(track) = sanitize_track(item) else {
                continue;
            };
            let identity = track
                .get("builtInIdentity")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if identity.is_empty() || !seen.insert(identity) {
                continue;
            }
            tracks.push(track);
        }
    }
    let mut playlist = Map::new();
    playlist.insert("id".to_string(), Value::String(id));
    playlist.insert(
        "name".to_string(),
        Value::String(clean_text(source.get("name"), "未命名歌单", 80)),
    );
    playlist.insert(
        "createdAt".to_string(),
        Value::from(number_or_now(source.get("createdAt"))),
    );
    playlist.insert(
        "updatedAt".to_string(),
        Value::from(number_or_now(source.get("updatedAt"))),
    );
    playlist.insert("tracks".to_string(), Value::Array(tracks));
    Some(Value::Object(playlist))
}

fn playlist_summary(playlist: &Map<String, Value>) -> Value {
    let tracks = playlist
        .get("tracks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cover = tracks
        .first()
        .and_then(|track| track.get("cover"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut summary = Map::new();
    summary.insert(
        "id".to_string(),
        playlist.get("id").cloned().unwrap_or(Value::Null),
    );
    summary.insert(
        "provider".to_string(),
        Value::String("mineradio".to_string()),
    );
    summary.insert("source".to_string(), Value::String("mineradio".to_string()));
    summary.insert("builtin".to_string(), Value::Bool(true));
    summary.insert(
        "name".to_string(),
        playlist.get("name").cloned().unwrap_or(Value::Null),
    );
    summary.insert(
        "creator".to_string(),
        Value::String("Mineradio".to_string()),
    );
    summary.insert("trackCount".to_string(), Value::from(tracks.len() as i64));
    summary.insert(
        "cover".to_string(),
        Value::String(clean_text_value(&cover, "", 4096)),
    );
    summary.insert(
        "createdAt".to_string(),
        playlist.get("createdAt").cloned().unwrap_or(Value::Null),
    );
    summary.insert(
        "updatedAt".to_string(),
        playlist.get("updatedAt").cloned().unwrap_or(Value::Null),
    );
    summary.insert("shelfPane".to_string(), Value::String("mine".to_string()));
    summary.insert("subscribed".to_string(), Value::Bool(false));
    Value::Object(summary)
}

/// 内置歌单库；一个进程一份，目录取 data 根（安装目录 `data/`）。
pub struct BuiltInPlaylistLibrary {
    index_path: PathBuf,
    playlists: Mutex<Vec<Map<String, Value>>>,
    mutation: Mutex<()>,
}

impl BuiltInPlaylistLibrary {
    pub fn new(user_data_path: impl AsRef<Path>) -> Self {
        let library = Self {
            index_path: user_data_path.as_ref().join(BUILT_IN_PLAYLIST_FILE),
            playlists: Mutex::new(Vec::new()),
            mutation: Mutex::new(()),
        };
        library.load_index();
        library
    }

    fn playlists_lock(&self) -> MutexGuard<'_, Vec<Map<String, Value>>> {
        self.playlists
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn mutation_lock(&self) -> MutexGuard<'_, ()> {
        self.mutation
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn load_index(&self) {
        let Ok(metadata) = fs::metadata(&self.index_path) else {
            return;
        };
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_INDEX_BYTES {
            return;
        }
        let Ok(text) = fs::read_to_string(&self.index_path) else {
            return;
        };
        let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        if parsed.get("version").and_then(Value::as_f64) != Some(BUILT_IN_PLAYLIST_VERSION) {
            return;
        }
        let Some(Value::Array(items)) = parsed.get("playlists") else {
            return;
        };
        let mut seen = HashSet::new();
        let mut playlists = Vec::new();
        for item in items.iter().take(MAX_PLAYLISTS) {
            let Some(playlist) = sanitize_playlist(item) else {
                continue;
            };
            let id = playlist
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if seen.insert(id) {
                playlists.push(playlist.as_object().cloned().unwrap_or_default());
            }
        }
        *self.playlists_lock() = playlists;
    }

    fn snapshot(&self) -> Vec<Map<String, Value>> {
        self.playlists_lock().clone()
    }

    fn persist(&self, playlists: &[Map<String, Value>]) -> Result<(), String> {
        if let Some(dir) = self.index_path.parent() {
            if !dir.as_os_str().is_empty() {
                fs::create_dir_all(dir).map_err(|error| error.to_string())?;
            }
        }
        let mut payload = Map::new();
        payload.insert(
            "version".to_string(),
            Value::from(BUILT_IN_PLAYLIST_VERSION as i64),
        );
        payload.insert("updatedAt".to_string(), Value::from(now_ms()));
        payload.insert(
            "playlists".to_string(),
            Value::Array(playlists.iter().cloned().map(Value::Object).collect()),
        );
        let text =
            serde_json::to_string(&Value::Object(payload)).map_err(|error| error.to_string())?;
        if text.len() > MAX_INDEX_BYTES as usize {
            return Err("BUILT_IN_PLAYLIST_INDEX_TOO_LARGE".to_string());
        }
        let mut temporary = self.index_path.as_os_str().to_os_string();
        temporary.push(format!(".{}.{}.tmp", std::process::id(), now_ms()));
        let temporary = PathBuf::from(temporary);
        let result =
            fs::write(&temporary, text).and_then(|_| fs::rename(&temporary, &self.index_path));
        if let Err(error) = result {
            let _ = fs::remove_file(&temporary);
            return Err(error.to_string());
        }
        Ok(())
    }

    /// JS `mutate`：串行化地「拷贝 → 改 → 落盘 → 换内存」。
    fn mutate<F>(&self, worker: F) -> Result<Value, String>
    where
        F: FnOnce(&mut Vec<Map<String, Value>>) -> Result<Map<String, Value>, String>,
    {
        let _serial = self.mutation_lock();
        let mut next = self.snapshot();
        let result = worker(&mut next)?;
        self.persist(&next)?;
        *self.playlists_lock() = next;
        let mut output = match self.list_sync() {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        for (key, value) in result {
            output.insert(key, value);
        }
        Ok(Value::Object(output))
    }

    /// JS `listSync`。
    pub fn list_sync(&self) -> Value {
        let playlists = self.playlists_lock();
        let summaries: Vec<Value> = playlists.iter().map(playlist_summary).collect();
        let mut output = Map::new();
        output.insert("ok".to_string(), Value::Bool(true));
        output.insert(
            "version".to_string(),
            Value::from(BUILT_IN_PLAYLIST_VERSION as i64),
        );
        output.insert("count".to_string(), Value::from(playlists.len() as i64));
        output.insert("playlists".to_string(), Value::Array(summaries));
        Value::Object(output)
    }

    /// JS `page`：offset/limit 兜底与夹取、越界失败体。
    pub fn page(&self, id: &Value, options: &Value) -> Value {
        let wanted = clean_text(Some(id), "", 64).to_lowercase();
        let playlists = self.playlists_lock();
        let Some(playlist) = playlists
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(wanted.as_str()))
        else {
            let mut output = Map::new();
            output.insert("ok".to_string(), Value::Bool(false));
            output.insert(
                "error".to_string(),
                Value::String("BUILT_IN_PLAYLIST_NOT_FOUND".to_string()),
            );
            output.insert("playlist".to_string(), Value::Null);
            output.insert("tracks".to_string(), Value::Array(Vec::new()));
            output.insert("total".to_string(), Value::from(0));
            output.insert("nextOffset".to_string(), Value::from(0));
            output.insert("hasMore".to_string(), Value::Bool(false));
            return Value::Object(output);
        };
        let tracks = playlist
            .get("tracks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let raw_offset = js_number(options.get("offset"));
        let offset = if raw_offset.is_finite() {
            raw_offset.max(0.0).floor() as usize
        } else {
            0
        };
        let raw_limit = js_number(options.get("limit"));
        let limit = if raw_limit.is_finite() && raw_limit != 0.0 {
            raw_limit.floor().clamp(1.0, 500.0) as usize
        } else {
            96
        };
        let total = tracks.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let slice: Vec<Value> = tracks[start..end].to_vec();
        let next_offset = start.saturating_add(slice.len());
        let mut output = Map::new();
        output.insert("ok".to_string(), Value::Bool(true));
        output.insert("playlist".to_string(), playlist_summary(playlist));
        output.insert("tracks".to_string(), Value::Array(slice));
        output.insert("total".to_string(), Value::from(total as i64));
        output.insert("nextOffset".to_string(), Value::from(next_offset as i64));
        output.insert("hasMore".to_string(), Value::Bool(next_offset < total));
        Value::Object(output)
    }

    /// JS `create`：随机 24 位 hex id，新歌单排最前。
    pub fn create(&self, name: &Value) -> Result<Value, String> {
        self.mutate(|next| {
            if next.len() >= MAX_PLAYLISTS {
                return Err("BUILT_IN_PLAYLIST_LIMIT_REACHED".to_string());
            }
            let timestamp = now_ms();
            let mut playlist = Map::new();
            playlist.insert("id".to_string(), Value::String(random_playlist_id()));
            playlist.insert(
                "name".to_string(),
                Value::String(clean_text(Some(name), "我的歌单", 80)),
            );
            playlist.insert("createdAt".to_string(), Value::from(timestamp));
            playlist.insert("updatedAt".to_string(), Value::from(timestamp));
            playlist.insert("tracks".to_string(), Value::Array(Vec::new()));
            next.insert(0, playlist.clone());
            let mut result = Map::new();
            result.insert("playlist".to_string(), playlist_summary(&playlist));
            Ok(result)
        })
    }

    /// JS `rename`。
    pub fn rename(&self, id: &Value, name: &Value) -> Result<Value, String> {
        self.mutate(|next| {
            let wanted = clean_text(Some(id), "", 64).to_lowercase();
            let Some(index) = next
                .iter()
                .position(|item| item.get("id").and_then(Value::as_str) == Some(wanted.as_str()))
            else {
                return Err("BUILT_IN_PLAYLIST_NOT_FOUND".to_string());
            };
            let fallback = next[index]
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let playlist = &mut next[index];
            playlist.insert(
                "name".to_string(),
                Value::String(clean_text(Some(name), &fallback, 80)),
            );
            playlist.insert("updatedAt".to_string(), Value::from(now_ms()));
            let mut result = Map::new();
            result.insert("playlist".to_string(), playlist_summary(playlist));
            Ok(result)
        })
    }

    /// JS `delete`。
    pub fn delete(&self, id: &Value) -> Result<Value, String> {
        self.mutate(|next| {
            let wanted = clean_text(Some(id), "", 64).to_lowercase();
            let Some(index) = next
                .iter()
                .position(|item| item.get("id").and_then(Value::as_str) == Some(wanted.as_str()))
            else {
                return Err("BUILT_IN_PLAYLIST_NOT_FOUND".to_string());
            };
            let removed = next.remove(index);
            let mut result = Map::new();
            result.insert(
                "removedId".to_string(),
                removed.get("id").cloned().unwrap_or(Value::Null),
            );
            Ok(result)
        })
    }

    /// JS `addTrack`：单曲清洗失败直接拒绝，重复返回 `duplicate: true`。
    pub fn add_track(&self, id: &Value, source: &Value) -> Result<Value, String> {
        let Some(track) = sanitize_track(source) else {
            return Err("BUILT_IN_PLAYLIST_TRACK_INVALID".to_string());
        };
        let identity = track
            .get("builtInIdentity")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        self.mutate(|next| {
            let wanted = clean_text(Some(id), "", 64).to_lowercase();
            let Some(index) = next
                .iter()
                .position(|item| item.get("id").and_then(Value::as_str) == Some(wanted.as_str()))
            else {
                return Err("BUILT_IN_PLAYLIST_NOT_FOUND".to_string());
            };
            let playlist = &mut next[index];
            let existing = playlist
                .get("tracks")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if existing.iter().any(|item| {
                item.get("builtInIdentity").and_then(Value::as_str) == Some(identity.as_str())
            }) {
                let mut result = Map::new();
                result.insert("playlist".to_string(), playlist_summary(playlist));
                result.insert("duplicate".to_string(), Value::Bool(true));
                return Ok(result);
            }
            if existing.len() >= MAX_TRACKS_PER_PLAYLIST {
                return Err("BUILT_IN_PLAYLIST_TRACK_LIMIT_REACHED".to_string());
            }
            let mut tracks = existing;
            tracks.push(track.clone());
            playlist.insert("tracks".to_string(), Value::Array(tracks));
            playlist.insert("updatedAt".to_string(), Value::from(now_ms()));
            let mut result = Map::new();
            result.insert("playlist".to_string(), playlist_summary(playlist));
            result.insert("added".to_string(), Value::Bool(true));
            Ok(result)
        })
    }

    /// JS `addTracks`：一次 mutate 批量入库，重复/超限/非法分别计数。
    pub fn add_tracks(&self, id: &Value, sources: &Value) -> Result<Value, String> {
        let list: Vec<&Value> = match sources {
            Value::Array(items) => items.iter().take(MAX_TRACKS_PER_PLAYLIST).collect(),
            _ => Vec::new(),
        };
        let mut sanitized: Vec<Value> = Vec::new();
        let mut invalid = 0i64;
        for source in list {
            match sanitize_track(source) {
                Some(track) => sanitized.push(track),
                None => invalid += 1,
            }
        }
        if sanitized.is_empty() {
            let mut output = match self.list_sync() {
                Value::Object(map) => map,
                _ => Map::new(),
            };
            output.insert("playlist".to_string(), Value::Null);
            output.insert("added".to_string(), Value::from(0));
            output.insert("duplicate".to_string(), Value::from(0));
            output.insert("invalid".to_string(), Value::from(invalid));
            output.insert("overflow".to_string(), Value::from(0));
            return Ok(Value::Object(output));
        }
        self.mutate(|next| {
            let wanted = clean_text(Some(id), "", 64).to_lowercase();
            let Some(index) = next
                .iter()
                .position(|item| item.get("id").and_then(Value::as_str) == Some(wanted.as_str()))
            else {
                return Err("BUILT_IN_PLAYLIST_NOT_FOUND".to_string());
            };
            let playlist = &mut next[index];
            let mut tracks = playlist
                .get("tracks")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut added = 0i64;
            let mut duplicate = 0i64;
            let mut overflow = 0i64;
            for track in &sanitized {
                let identity = track
                    .get("builtInIdentity")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if tracks.iter().any(|item| {
                    item.get("builtInIdentity").and_then(Value::as_str) == Some(identity)
                }) {
                    duplicate += 1;
                    continue;
                }
                if tracks.len() >= MAX_TRACKS_PER_PLAYLIST {
                    overflow += 1;
                    continue;
                }
                tracks.push(track.clone());
                added += 1;
            }
            if added > 0 {
                playlist.insert("updatedAt".to_string(), Value::from(now_ms()));
            }
            playlist.insert("tracks".to_string(), Value::Array(tracks));
            let mut result = Map::new();
            result.insert("playlist".to_string(), playlist_summary(playlist));
            result.insert("added".to_string(), Value::from(added));
            result.insert("duplicate".to_string(), Value::from(duplicate));
            result.insert("invalid".to_string(), Value::from(invalid));
            result.insert("overflow".to_string(), Value::from(overflow));
            Ok(result)
        })
    }

    /// JS `removeTrack`：index 必须是非负整数且在范围内。
    pub fn remove_track(&self, id: &Value, index: &Value) -> Result<Value, String> {
        self.mutate(|next| {
            let wanted = clean_text(Some(id), "", 64).to_lowercase();
            let Some(position) = next
                .iter()
                .position(|item| item.get("id").and_then(Value::as_str) == Some(wanted.as_str()))
            else {
                return Err("BUILT_IN_PLAYLIST_NOT_FOUND".to_string());
            };
            let playlist = &mut next[position];
            let mut tracks = playlist
                .get("tracks")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let raw = js_number(Some(index));
            if !raw.is_finite() || raw < 0.0 {
                return Err("BUILT_IN_PLAYLIST_TRACK_NOT_FOUND".to_string());
            }
            let target = raw.floor();
            if target >= tracks.len() as f64 {
                return Err("BUILT_IN_PLAYLIST_TRACK_NOT_FOUND".to_string());
            }
            let target = target as usize;
            tracks.remove(target);
            playlist.insert("tracks".to_string(), Value::Array(tracks));
            playlist.insert("updatedAt".to_string(), Value::from(now_ms()));
            let mut result = Map::new();
            result.insert("playlist".to_string(), playlist_summary(playlist));
            result.insert("removedIndex".to_string(), Value::from(target as i64));
            Ok(result)
        })
    }

    /// JS `reorderTrack`：from/to 都必须落在 [0, len)。
    pub fn reorder_track(&self, id: &Value, from: &Value, to: &Value) -> Result<Value, String> {
        self.mutate(|next| {
            let wanted = clean_text(Some(id), "", 64).to_lowercase();
            let Some(position) = next
                .iter()
                .position(|item| item.get("id").and_then(Value::as_str) == Some(wanted.as_str()))
            else {
                return Err("BUILT_IN_PLAYLIST_NOT_FOUND".to_string());
            };
            let playlist = &mut next[position];
            let mut tracks = playlist
                .get("tracks")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let raw_from = js_number(Some(from));
            let raw_to = js_number(Some(to));
            let valid = |value: f64, len: usize| {
                value.is_finite() && value >= 0.0 && value.floor() < len as f64
            };
            if !valid(raw_from, tracks.len()) || !valid(raw_to, tracks.len()) {
                return Err("BUILT_IN_PLAYLIST_TRACK_NOT_FOUND".to_string());
            }
            let from_index = raw_from.floor() as usize;
            let to_index = raw_to.floor() as usize;
            let track = tracks.remove(from_index);
            tracks.insert(to_index, track);
            playlist.insert("tracks".to_string(), Value::Array(tracks));
            playlist.insert("updatedAt".to_string(), Value::from(now_ms()));
            let mut result = Map::new();
            result.insert("playlist".to_string(), playlist_summary(playlist));
            Ok(result)
        })
    }
}

fn random_playlist_id() -> String {
    let mut buffer = [0u8; 12];
    if getrandom::fill(&mut buffer).is_err() {
        // 理论上不会失败；真失败也别抛，用时间戳兜底，id 形状保持不变。
        let seed = now_ms() as u128;
        for (index, slot) in buffer.iter_mut().enumerate() {
            *slot = ((seed >> ((index % 8) * 8)) & 0xff) as u8;
        }
    }
    buffer.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "mineradio-playlists-{}-{}-{}",
            tag,
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&path).expect("建测试目录");
        path
    }

    fn create_library(tag: &str) -> (PathBuf, BuiltInPlaylistLibrary) {
        let dir = temp_dir(tag);
        let library = BuiltInPlaylistLibrary::new(&dir);
        (dir, library)
    }

    fn netease_track(id: &str) -> Value {
        json!({ "provider": "netease", "id": id, "name": "测试歌曲", "artist": "测试歌手", "cover": "https://example.com/c.jpg" })
    }

    #[test]
    fn track_identity_uses_provider_specific_fields() {
        assert_eq!(
            track_identity(&json!({ "provider": "netease", "id": "123" })),
            "netease:123"
        );
        assert_eq!(
            track_identity(&json!({ "provider": "qq", "id": "1", "mid": "abc" })),
            "qq:abc"
        );
        assert_eq!(
            track_identity(&json!({ "provider": "kugou", "hash": "ABC" })),
            "kugou:abc"
        );
        assert_eq!(
            track_identity(&json!({ "provider": "local", "id": "local:/tmp/a.mp3" })),
            "local:/tmp/a.mp3"
        );
        assert_eq!(
            track_identity(&json!({ "provider": "spotify", "spotifyId": "sp1", "id": "x" })),
            "spotify:sp1"
        );
        assert_eq!(
            track_identity(&json!({ "provider": "applemusic", "catalogId": "c9", "id": "a.1" })),
            "applemusic:c9"
        );
    }

    #[test]
    fn sanitize_track_fills_defaults_and_rejects_missing_identity() {
        let track = sanitize_track(&json!({ "provider": "qq", "mid": "m1", "name": "歌" }))
            .expect("清洗成功");
        assert_eq!(track["provider"], "qq");
        assert_eq!(track["source"], "qq");
        assert_eq!(track["type"], "qq");
        assert_eq!(track["title"], "歌");
        assert_eq!(track["artist"], "未知歌手");
        assert_eq!(track["builtInIdentity"], "qq:m1");
        assert!(sanitize_track(&json!({ "name": "无 id" })).is_none());
        assert!(sanitize_track(&json!([1, 2, 3])).is_none());
    }

    #[test]
    fn create_and_persist_round_trip() {
        let (dir, library) = create_library("round-trip");
        let created = library.create(&json!("晨间")).expect("创建");
        let id = created["playlist"]["id"].as_str().expect("id").to_string();
        assert_eq!(id.len(), 24);
        assert!(is_playlist_id(&id));
        assert_eq!(created["playlist"]["trackCount"], 0);
        assert_eq!(created["count"], 1);

        let added = library
            .add_track(&json!(id), &netease_track("100"))
            .expect("加曲");
        assert_eq!(added["added"], true);
        assert_eq!(added["playlist"]["trackCount"], 1);

        // 换一个实例（模拟重启）也能读到同一份文件。
        let reloaded = BuiltInPlaylistLibrary::new(&dir);
        let listed = reloaded.list_sync();
        assert_eq!(listed["count"], 1);
        assert_eq!(listed["playlists"][0]["id"], id);
        assert_eq!(listed["playlists"][0]["trackCount"], 1);
        assert_eq!(listed["playlists"][0]["cover"], "https://example.com/c.jpg");

        let page = reloaded.page(&json!(id), &json!({ "offset": 0, "limit": 96 }));
        assert_eq!(page["ok"], true);
        assert_eq!(page["tracks"].as_array().expect("tracks").len(), 1);
        assert_eq!(page["total"], 1);
        assert_eq!(page["hasMore"], false);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn duplicate_track_is_reported_not_added() {
        let (_dir, library) = create_library("duplicate");
        let created = library.create(&json!("")).expect("创建");
        let playlist_id = created["playlist"]["id"].clone();
        library
            .add_track(&playlist_id, &netease_track("100"))
            .expect("首次加入");
        let duplicate = library
            .add_track(&playlist_id, &netease_track("100"))
            .expect("重复加入");
        assert_eq!(duplicate["duplicate"], true);
        assert_eq!(duplicate["playlist"]["trackCount"], 1);
    }

    #[test]
    fn add_tracks_counts_invalid_duplicate_and_adds_rest() {
        let (_dir, library) = create_library("add-tracks");
        let created = library.create(&json!("批量")).expect("创建");
        let playlist_id = created["playlist"]["id"].clone();
        let result = library
            .add_tracks(
                &playlist_id,
                &json!([
                    netease_track("1"),
                    netease_track("1"),
                    { "provider": "no-such-provider" },
                    { "name": "无 id" },
                ]),
            )
            .expect("批量");
        assert_eq!(result["added"], 1);
        assert_eq!(result["duplicate"], 1);
        assert_eq!(result["invalid"], 2);
        assert_eq!(result["playlist"]["trackCount"], 1);

        let all_invalid = library
            .add_tracks(&playlist_id, &json!([{ "provider": "unknown" }]))
            .expect("全非法不落盘");
        assert_eq!(all_invalid["added"], 0);
        assert_eq!(all_invalid["invalid"], 1);
        assert_eq!(all_invalid["playlist"], Value::Null);
    }

    #[test]
    fn page_clamps_limit_and_reports_invalid_id() {
        let (_dir, library) = create_library("page");
        let created = library.create(&json!("翻页")).expect("创建");
        let playlist_id = created["playlist"]["id"].clone();
        for index in 0..5 {
            library
                .add_track(&playlist_id, &netease_track(&index.to_string()))
                .expect("加曲");
        }
        let page = library.page(&playlist_id, &json!({ "offset": 3, "limit": -5 }));
        assert_eq!(page["tracks"].as_array().expect("tracks").len(), 1);
        assert_eq!(page["nextOffset"], 4);
        assert_eq!(page["hasMore"], true);
        let bad_limit = library.page(&playlist_id, &json!({ "offset": 0, "limit": 1000 }));
        assert_eq!(bad_limit["tracks"].as_array().expect("tracks").len(), 5);
        let missing = library.page(&json!("000000000000000000000000"), &json!({}));
        assert_eq!(missing["ok"], false);
        assert_eq!(missing["error"], "BUILT_IN_PLAYLIST_NOT_FOUND");
        assert_eq!(missing["total"], 0);
    }

    #[test]
    fn rename_delete_remove_and_reorder_validate_input() {
        let (_dir, library) = create_library("mutations");
        let created = library.create(&json!("改名")).expect("创建");
        let playlist_id = created["playlist"]["id"].clone();
        for index in 0..3 {
            library
                .add_track(&playlist_id, &netease_track(&index.to_string()))
                .expect("加曲");
        }
        let renamed = library
            .rename(&playlist_id, &json!("新名字"))
            .expect("改名");
        assert_eq!(renamed["playlist"]["name"], "新名字");
        assert_eq!(
            library.rename(&json!("ffffffffffffffffffffffff"), &json!("x")),
            Err("BUILT_IN_PLAYLIST_NOT_FOUND".to_string())
        );

        let reordered = library
            .reorder_track(&playlist_id, &json!(0), &json!(2))
            .expect("排序");
        assert_eq!(reordered["playlist"]["trackCount"], 3);
        let tracks = library.list_sync()["playlists"][0].clone();
        assert_eq!(tracks["trackCount"], 3);
        assert_eq!(
            library.reorder_track(&playlist_id, &json!(0), &json!(9)),
            Err("BUILT_IN_PLAYLIST_TRACK_NOT_FOUND".to_string())
        );

        let removed = library
            .remove_track(&playlist_id, &json!(0))
            .expect("删除曲目");
        assert_eq!(removed["removedIndex"], 0);
        assert_eq!(removed["playlist"]["trackCount"], 2);
        assert_eq!(
            library.remove_track(&playlist_id, &json!(9)),
            Err("BUILT_IN_PLAYLIST_TRACK_NOT_FOUND".to_string())
        );

        let deleted = library.delete(&playlist_id).expect("删歌单");
        assert_eq!(deleted["removedId"], playlist_id);
        assert_eq!(deleted["count"], 0);
    }

    #[test]
    fn create_limit_is_enforced() {
        let dir = temp_dir("limit");
        let mut playlists = Vec::new();
        for index in 0..MAX_PLAYLISTS {
            playlists.push(json!({
                "id": format!("{:024x}", index),
                "name": format!("歌单 {index}"),
                "createdAt": 1,
                "updatedAt": 1,
                "tracks": [],
            }));
        }
        let payload = json!({ "version": 1, "updatedAt": 1, "playlists": playlists });
        fs::write(
            dir.join(BUILT_IN_PLAYLIST_FILE),
            serde_json::to_string(&payload).expect("序列化"),
        )
        .expect("写索引");
        let library = BuiltInPlaylistLibrary::new(&dir);
        assert_eq!(library.list_sync()["count"], MAX_PLAYLISTS);
        assert_eq!(
            library.create(&json!("溢出")),
            Err("BUILT_IN_PLAYLIST_LIMIT_REACHED".to_string())
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn corrupt_index_is_ignored() {
        let dir = temp_dir("corrupt");
        fs::write(dir.join(BUILT_IN_PLAYLIST_FILE), "{ not json").expect("写坏文件");
        let library = BuiltInPlaylistLibrary::new(&dir);
        assert_eq!(library.list_sync()["count"], 0);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sanitize_playlist_dedupes_tracks_and_requires_hex_id() {
        let playlist = sanitize_playlist(&json!({
            "id": "0123456789abcdef01234567",
            "name": "",
            "createdAt": 0,
            "tracks": [netease_track("1"), netease_track("1"), netease_track("2")],
        }))
        .expect("歌单清洗");
        assert_eq!(playlist["name"], "未命名歌单");
        assert_eq!(playlist["tracks"].as_array().expect("tracks").len(), 2);
        assert!(sanitize_playlist(&json!({ "id": "not-an-id" })).is_none());
    }
}
