//! P2-1 本地歌单：M3U / M3U8 / PLS 导入、多本地歌单的解析结果落库、队列导出 M3U。
//!
//! 纯解析/解码/路径归一/序列化在 `mineradio_core::local_playlists`（可单测、不做 I/O）；
//! 这里只做「读歌单文件 → 校验条目在磁盘上确实存在 → 用现有本地曲库入库 → 把每条条目
//! 关联到曲库曲目（`localFileId` / `trackId` / `inLibrary`）」，以及「队列 → 原生保存框 →
//! 写 UTF-8 BOM + CRLF 的 .m3u」。
//!
//! 与二改版（`desktop/local-music-library.js` / `desktop/main.js`）的对应关系：
//! - 解析器逐条照抄 `parseM3U` / `parsePLS` / `serializeM3U` 的语义，并补上方案 §4.8 的
//!   GBK 回退、`#EXTINF` 时长/歌手拆分、`file://`、非音频过滤与缺失/URL/重复统计；
//! - 二改版是「选歌单文件 → 直接读路径行」的只读流程；4.2.0 在此之上把解析出且**存在**的
//!   本地音频交给 `files::import_files_at` 入库（复用同一份 `local-music-library.json`、
//!   同一套 `local:<24hex>` 曲目 id 与同一套 `localUrl` 播放链路），前端据此把曲目引用写进
//!   共享的 localStorage 歌单模型（`mineradio-local-playlists-v1`，多个本地歌单 + 虚拟歌单
//!   同构），因此不需要第二条播放通道。
//! - 导出走 `files::pick_paths` 的 SaveFile 对话框（与二改版 `ipcRenderer.invoke('mineradio-
//!   export-m3u-file')` 同为原生保存框），显式 `payload.path` 可跳过对话框（自动化/测试）。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::files::{
    audio_path_for_id, import_files_at, list_tracks_with_port, local_file_id_for_path, pick_paths,
    port_or_zero, resolve_existing_audio_file, run_blocking, window_owner, DialogMode,
    DialogOutcome,
};
use mineradio_core::local_playlists::{
    decode_playlist_bytes, parse_playlist_text, playlist_format_for_path, serialize_m3u_bytes,
    M3uExportEntry, ParsedPlaylistEntry, ParsedPlaylistSkip, ParsedPlaylistUrl,
};

/// 单个歌单文件大小上限（与 `PLAYLIST_TRANSFER_MAX_FILE_BYTES` 一致）。
const MAX_PLAYLIST_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// 一次调用最多处理的歌单文件数（去重后的输入数量；超出的逐个记 `TOO_MANY_FILES`）。
const MAX_PLAYLIST_FILES: usize = 200;
/// 一次导出最多接受的队列曲目数。
const MAX_EXPORT_TRACKS: usize = 20_000;

fn file_name_str(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn zero_summary() -> Value {
    json!({
        "files": 0,
        "failedFiles": 0,
        "playlists": 0,
        "entries": 0,
        "resolved": 0,
        "missing": 0,
        "urls": 0,
        "skipped": 0,
        "imported": 0,
        "importFailed": 0,
    })
}

fn canceled_import_response() -> Value {
    json!({
        "ok": true,
        "canceled": true,
        "playlists": [],
        "summary": zero_summary(),
    })
}

fn failed_import_response(error: &str, message: &str) -> Value {
    json!({
        "ok": false,
        "canceled": false,
        "playlists": [],
        "summary": zero_summary(),
        "error": error,
        "message": message,
    })
}

/// 一个歌单文件的处理结果（JSON 化之前）。
struct PlaylistFileResult {
    ok: bool,
    name: String,
    path: String,
    format: &'static str,
    playlist_name: String,
    encoding: &'static str,
    had_bom: bool,
    entries: Vec<ParsedPlaylistEntry>,
    urls: Vec<ParsedPlaylistUrl>,
    skipped: Vec<ParsedPlaylistSkip>,
    missing: Vec<Value>,
    error: &'static str,
}

impl PlaylistFileResult {
    fn failed(name: String, path: &str, format: &'static str, error: &'static str) -> Self {
        PlaylistFileResult {
            ok: false,
            name,
            path: path.to_string(),
            format,
            playlist_name: String::new(),
            encoding: "",
            had_bom: false,
            entries: Vec::new(),
            urls: Vec::new(),
            skipped: Vec::new(),
            missing: Vec::new(),
            error,
        }
    }
}

/// 读入并解析一个歌单文件，校验条目为磁盘上存在的音频；不写曲库（入库在调用方统一做一次）。
fn read_playlist_file(raw: &str) -> PlaylistFileResult {
    let path = Path::new(raw);
    let name = file_name_str(path);
    if !path.is_absolute() {
        return PlaylistFileResult::failed(name, raw, "", "NOT_ABSOLUTE");
    }
    let Some(format) = playlist_format_for_path(raw) else {
        return PlaylistFileResult::failed(name, raw, "", "UNSUPPORTED_PLAYLIST_FORMAT");
    };
    let format_name = format.as_str();
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => return PlaylistFileResult::failed(name, raw, format_name, "FILE_NOT_FOUND"),
    };
    if !metadata.is_file() {
        return PlaylistFileResult::failed(name, raw, format_name, "NOT_A_FILE");
    }
    if metadata.len() > MAX_PLAYLIST_FILE_BYTES {
        return PlaylistFileResult::failed(name, raw, format_name, "FILE_TOO_LARGE");
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return PlaylistFileResult::failed(name, raw, format_name, "READ_FAILED"),
    };
    let decoded = decode_playlist_bytes(&bytes);
    // 相对路径相对于歌单文件所在目录解析；解析器输出的是词法归一的绝对路径。
    let base_directory = path
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parsed = parse_playlist_text(&decoded.text, format, &base_directory);
    let mut entries: Vec<ParsedPlaylistEntry> = Vec::with_capacity(parsed.entries.len());
    let mut missing: Vec<Value> = Vec::new();
    for entry in parsed.entries {
        // 词法路径 → 磁盘上真实存在的受支持音频（canonical，与曲库 audioPath 同形）。
        match resolve_existing_audio_file(&entry.path) {
            Some(canonical) => entries.push(ParsedPlaylistEntry {
                path: canonical,
                ..entry
            }),
            None => {
                let reason = if Path::new(&entry.path).is_file() {
                    "UNREADABLE"
                } else {
                    "MISSING"
                };
                missing.push(json!({
                    "path": entry.path,
                    "title": entry.title,
                    "artist": entry.artist,
                    "duration": entry.duration,
                    "reason": reason,
                }));
            }
        }
    }
    PlaylistFileResult {
        ok: true,
        name,
        path: raw.to_string(),
        format: format_name,
        playlist_name: parsed.playlist_name,
        encoding: decoded.encoding,
        had_bom: decoded.had_bom,
        entries,
        urls: parsed.urls,
        skipped: parsed.skipped,
        missing,
        error: "",
    }
}

/// 导入一组歌单文件（同步、可单测）。`paths` 为绝对路径字符串；调用方负责对话框。
///
/// 流程：逐文件解析 → 把各歌单里「存在」的本地音频去重后统一交给 `files::import_files_at`
/// （`replace = false`，与拖拽/本地导入共用同一曲库文件）→ 用入库后的曲库快照给每条 entry
/// 标 `inLibrary`（以 `localFileId` 匹配）。不改动任何歌单的 localStorage 模型（那是前端的）。
pub(crate) fn import_playlist_files_at(base: &Path, paths: &[String], port: u16) -> Value {
    let mut seen: HashSet<String> = HashSet::new();
    let mut files: Vec<PlaylistFileResult> = Vec::new();
    for raw in paths {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let key = if cfg!(windows) {
            raw.to_ascii_lowercase()
        } else {
            raw.to_string()
        };
        if !seen.insert(key) {
            continue;
        }
        if files.len() >= MAX_PLAYLIST_FILES {
            let path = Path::new(raw);
            let format_name = playlist_format_for_path(raw)
                .map(|f| f.as_str())
                .unwrap_or("");
            files.push(PlaylistFileResult::failed(
                file_name_str(path),
                raw,
                format_name,
                "TOO_MANY_FILES",
            ));
            continue;
        }
        files.push(read_playlist_file(raw));
    }
    if files.is_empty() {
        return json!({
            "ok": false,
            "canceled": false,
            "playlists": [],
            "summary": zero_summary(),
            "error": "NO_PLAYLIST_FILES",
        });
    }
    let mut import_paths: Vec<String> = Vec::new();
    for file in &files {
        for entry in &file.entries {
            import_paths.push(entry.path.clone());
        }
    }
    // 没有任何存在的本地音频时也要给出当前曲库快照，前端可以无脑用 library.tracks 覆盖本地曲库状态。
    let library = if import_paths.is_empty() {
        list_tracks_with_port(base, port)
    } else {
        import_files_at(base, &import_paths, false, port)
    };
    let mut in_library: HashSet<String> = HashSet::new();
    if let Some(tracks) = library.get("tracks").and_then(Value::as_array) {
        for track in tracks {
            if let Some(id) = track.get("localFileId").and_then(Value::as_str) {
                in_library.insert(id.to_string());
            }
        }
    }
    let mut playlists_json: Vec<Value> = Vec::with_capacity(files.len());
    let mut total_files = 0usize;
    let mut failed_files = 0usize;
    let mut ok_playlists = 0usize;
    let mut total_entries = 0usize;
    let mut total_resolved = 0usize;
    let mut total_missing = 0usize;
    let mut total_urls = 0usize;
    let mut total_skipped = 0usize;
    let mut imported = 0usize;
    let mut import_failed = 0usize;
    for file in files {
        total_files += 1;
        if !file.ok {
            failed_files += 1;
        } else {
            ok_playlists += 1;
            total_resolved += file.entries.len();
            total_missing += file.missing.len();
            total_entries += file.entries.len() + file.missing.len();
            total_urls += file.urls.len();
            total_skipped += file.skipped.len();
        }
        let mut entries_json: Vec<Value> = Vec::with_capacity(file.entries.len());
        for entry in &file.entries {
            let id = local_file_id_for_path(Path::new(&entry.path));
            let present = in_library.contains(&id);
            if present {
                imported += 1;
            } else {
                import_failed += 1;
            }
            entries_json.push(json!({
                "path": entry.path,
                "title": entry.title,
                "artist": entry.artist,
                "duration": entry.duration,
                "localFileId": id,
                "trackId": format!("local:{id}"),
                "inLibrary": present,
            }));
        }
        let urls_json: Vec<Value> = file
            .urls
            .iter()
            .map(|url| {
                json!({
                    "url": url.url,
                    "title": url.title,
                    "artist": url.artist,
                    "duration": url.duration,
                })
            })
            .collect();
        let skipped_json: Vec<Value> = file
            .skipped
            .iter()
            .map(|skip| {
                json!({
                    "value": skip.value,
                    "reason": skip.reason.as_str(),
                })
            })
            .collect();
        let mut object = json!({
            "ok": file.ok,
            "name": file.name,
            "path": file.path,
            "format": file.format,
            "playlistName": file.playlist_name,
            "encoding": file.encoding,
            "hadBom": file.had_bom,
            "entries": entries_json,
            "missing": file.missing,
            "urls": urls_json,
            "skipped": skipped_json,
        });
        if !file.ok {
            object["error"] = json!(file.error);
        }
        playlists_json.push(object);
    }
    let all_failed = ok_playlists == 0;
    let mut response = json!({
        "ok": !all_failed,
        "canceled": false,
        "playlists": playlists_json,
        "summary": {
            "files": total_files,
            "failedFiles": failed_files,
            "playlists": ok_playlists,
            "entries": total_entries,
            "resolved": total_resolved,
            "missing": total_missing,
            "urls": total_urls,
            "skipped": total_skipped,
            "imported": imported,
            "importFailed": import_failed,
        },
        "library": library,
    });
    if all_failed {
        response["error"] = json!("PLAYLIST_IMPORT_FAILED");
    }
    response
}

/// 导入本地歌单（M3U/M3U8/PLS）。`paths` 非空数组时直接处理这些绝对路径；否则弹原生多选
/// 文件对话框（不过滤扩展名，选中后逐个校验）。返回见 `contracts/local-playlists.md`。
#[tauri::command]
pub async fn import_local_playlist_files(
    window: tauri::WebviewWindow,
    paths: Option<Value>,
) -> Value {
    let base = crate::storage::data_root_or_temp();
    let port = port_or_zero();
    let provided: Vec<String> = match paths {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| item.as_str().map(ToString::to_string))
            .collect(),
        _ => Vec::new(),
    };
    if !provided.is_empty() {
        return match run_blocking(move || import_playlist_files_at(&base, &provided, port)).await {
            Ok(value) => value,
            Err(error) => failed_import_response("IMPORT_TASK_FAILED", &error),
        };
    }
    // WebView2 拿不到 <input type=file> 的真实路径（与 import_local_music_files 相同的偏差），
    // 所以走原生多选对话框；对话框在阻塞线程里跑 COM STA，不阻塞主线程。
    let owner = window_owner(&window);
    let base_for_dialog = base.clone();
    let result = run_blocking(move || {
        match pick_paths(
            owner,
            DialogMode::OpenFile { multiple: true },
            "导入本地歌单 (M3U / M3U8 / PLS)",
            None,
        ) {
            DialogOutcome::Picked(paths) => {
                if paths.is_empty() {
                    return canceled_import_response();
                }
                let paths: Vec<String> = paths
                    .into_iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect();
                import_playlist_files_at(&base_for_dialog, &paths, port)
            }
            DialogOutcome::Canceled => canceled_import_response(),
            DialogOutcome::Failed(message) => failed_import_response("DIALOG_FAILED", &message),
        }
    })
    .await;
    match result {
        Ok(value) => value,
        Err(error) => failed_import_response("IMPORT_TASK_FAILED", &error),
    }
}

// ---------------------------------------------------------------------------
// 队列导出 M3U
// ---------------------------------------------------------------------------

fn default_export_file_name(requested: &str) -> String {
    let cleaned: String = requested
        .chars()
        .filter(|ch| {
            !ch.is_control() && !matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    let base: String = if trimmed.is_empty() {
        "Mineradio 播放队列".chars().take(80).collect()
    } else {
        trimmed.chars().take(80).collect()
    };
    let lower = base.to_ascii_lowercase();
    if lower.ends_with(".m3u") || lower.ends_with(".m3u8") {
        base
    } else {
        format!("{base}.m3u")
    }
}

fn ensure_m3u_extension(path: PathBuf) -> PathBuf {
    match path.extension() {
        Some(extension) if !extension.is_empty() => path,
        _ => {
            let mut name = path.into_os_string();
            name.push(".m3u");
            PathBuf::from(name)
        }
    }
}

/// 从一条队列曲目里取要写进歌单的绝对路径：
/// 1. `path` 字段是绝对路径 → 直接用（不要求文件此刻存在）；
/// 2. 否则依次用 `localFileId` / `localKey` / `id`（`local:<24hex>` 或 24hex）查本地曲库的
///    `audioPath`。网络曲目（id 不是本地 24hex）走到这里返回 `None`，导出时写成 `# 注释` 占位。
fn export_track_path(base: &Path, track: &Value) -> Option<String> {
    if let Some(raw) = track.get("path").and_then(Value::as_str) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_absolute() {
            return Some(trimmed.to_string());
        }
    }
    for key in ["localFileId", "localKey", "id"] {
        if let Some(value) = track.get(key).and_then(Value::as_str) {
            if let Some(path) = audio_path_for_id(base, value) {
                return Some(path);
            }
        }
    }
    None
}

fn export_entries_for_tracks(base: &Path, tracks: &[Value]) -> Vec<M3uExportEntry> {
    let mut entries: Vec<M3uExportEntry> = Vec::with_capacity(tracks.len());
    for track in tracks {
        let path = export_track_path(base, track).unwrap_or_default();
        let name = track
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| track.get("title").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let artist = track
            .get("artist")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let duration = track
            .get("duration")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .unwrap_or(-1.0);
        entries.push(M3uExportEntry {
            path,
            name,
            artist,
            duration,
        });
    }
    entries
}

/// 把队列曲目写成 M3U 文件（同步、可单测）：UTF-8 BOM + CRLF，`.m3u`/`.m3u8` 均可。
fn export_m3u_to_path(base: &Path, target: &Path, tracks: &[Value]) -> Value {
    let entries = export_entries_for_tracks(base, tracks);
    let written = entries
        .iter()
        .filter(|entry| !entry.path.is_empty())
        .count();
    let bytes = serialize_m3u_bytes(&entries);
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            if let Err(error) = fs::create_dir_all(parent) {
                return json!({
                    "ok": false,
                    "canceled": false,
                    "error": "WRITE_FAILED",
                    "message": error.to_string(),
                    "path": target.to_string_lossy(),
                });
            }
        }
    }
    match fs::write(target, &bytes) {
        Ok(()) => json!({
            "ok": true,
            "canceled": false,
            "path": target.to_string_lossy(),
            "name": file_name_str(target),
            "bytes": bytes.len(),
            "count": entries.len(),
            "written": written,
            "skipped": entries.len() - written,
            "encoding": "utf-8-bom",
            "lineEnding": "crlf",
        }),
        Err(error) => json!({
            "ok": false,
            "canceled": false,
            "error": "WRITE_FAILED",
            "message": error.to_string(),
            "path": target.to_string_lossy(),
        }),
    }
}

/// 把当前播放队列导出为 M3U（UTF-8 BOM / CRLF）。
///
/// `payload.tracks` 为队列曲目数组（完整曲目对象或 `{ path, name, artist, duration }` 均可）；
/// `payload.path` 非空时直接写该绝对路径（不弹框）；否则弹原生保存框，默认名取
/// `payload.name`（缺省 `Mineradio 播放队列`，无 `.m3u` 后缀时自动补）。
#[tauri::command]
pub async fn export_local_queue_as_m3u(
    window: tauri::WebviewWindow,
    payload: Option<Value>,
) -> Value {
    let payload = payload.unwrap_or(Value::Null);
    let tracks: Vec<Value> = payload
        .get("tracks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if tracks.is_empty() {
        return json!({ "ok": false, "canceled": false, "error": "NO_TRACKS" });
    }
    if tracks.len() > MAX_EXPORT_TRACKS {
        return json!({ "ok": false, "canceled": false, "error": "TOO_MANY_TRACKS" });
    }
    let base = crate::storage::data_root_or_temp();
    let explicit: Option<PathBuf> = payload
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(PathBuf::from);
    if let Some(target) = &explicit {
        if !target.is_absolute() {
            return json!({ "ok": false, "canceled": false, "error": "INVALID_EXPORT_PATH" });
        }
    }
    let requested_name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let owner = if explicit.is_none() {
        window_owner(&window)
    } else {
        None
    };
    let result = run_blocking(move || {
        let target = match explicit {
            Some(target) => target,
            None => {
                let default_name = default_export_file_name(&requested_name);
                match pick_paths(
                    owner,
                    DialogMode::SaveFile,
                    "导出播放队列为 M3U",
                    Some(&default_name),
                ) {
                    DialogOutcome::Picked(paths) => match paths.into_iter().next() {
                        Some(path) => path,
                        None => return json!({ "ok": true, "canceled": true }),
                    },
                    DialogOutcome::Canceled => return json!({ "ok": true, "canceled": true }),
                    DialogOutcome::Failed(message) => {
                        return json!({
                            "ok": false,
                            "canceled": false,
                            "error": "DIALOG_FAILED",
                            "message": message,
                        })
                    }
                }
            }
        };
        let target = ensure_m3u_extension(target);
        export_m3u_to_path(&base, &target, &tracks)
    })
    .await;
    match result {
        Ok(value) => value,
        Err(error) => json!({
            "ok": false,
            "canceled": false,
            "error": "EXPORT_TASK_FAILED",
            "message": error,
        }),
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    use mineradio_core::local_playlists::{parse_playlist_text, PlaylistFormat};

    /// 临时目录：先 canonicalize 再去掉 Windows verbatim 前缀（与 `files.rs` 测试同样的考虑：
    /// GitHub runner 的 `%TEMP%` 可能是 8.3 短路径，直接拼路径会与 canonical 路径对不上）。
    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "mr-local-playlists-{}-{}-{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        let canonical = fs::canonicalize(&dir).unwrap();
        let text = canonical.to_string_lossy().into_owned();
        let trimmed = text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
        PathBuf::from(trimmed)
    }

    /// 最小可解析 WAV：8kHz / 8bit / 单声道，data 块大小 = byte_rate * seconds。
    fn wav_sample(seconds: u32) -> Vec<u8> {
        let sample_rate: u32 = 8_000;
        let channels: u16 = 1;
        let bits: u16 = 8;
        let byte_rate = sample_rate * channels as u32 * (bits as u32 / 8);
        let data_size = byte_rate * seconds;
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&(channels * (bits / 8)).to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        bytes.resize(bytes.len() + data_size as usize, 128u8);
        bytes
    }

    fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, bytes).unwrap();
        path
    }

    fn playlist_named<'a>(response: &'a Value, name: &str) -> &'a Value {
        response["playlists"]
            .as_array()
            .unwrap()
            .iter()
            .find(|playlist| playlist["name"] == name)
            .unwrap_or_else(|| panic!("playlists 里没有 {name}"))
    }

    #[test]
    fn imports_mixed_m3u_and_links_library_tracks() {
        let base = temp_dir("library");
        let media = temp_dir("media");
        let lists = temp_dir("lists");
        let song_a = write_file(&media, "晴天.wav", &wav_sample(2));
        let song_b = write_file(&media.join("sub"), "第二首.wav", &wav_sample(1));
        let media_name = media.file_name().unwrap().to_string_lossy().to_string();
        let relative_a = format!("..\\{}\\晴天.wav", media_name);
        let text = format!(
            "\u{feff}#EXTM3U\r\n#PLAYLIST:混合歌单\r\n#EXTINF:200,周杰伦 - 晴天\r\n{}\r\n#EXTINF:1.5,Artist - Title With, Comma\r\n{}\r\n#EXTINF:12,No Such - Song\r\nmissing.mp3\r\n#EXTINF:60,Radio - Live\r\nhttps://example.com/a.mp3\r\ncover.jpg\r\n",
            relative_a,
            song_b.to_string_lossy()
        );
        let playlist = write_file(&lists, "混合.m3u", text.as_bytes());

        let response =
            import_playlist_files_at(&base, &[playlist.to_string_lossy().to_string()], 0);
        assert_eq!(response["ok"], true);
        assert_eq!(response["canceled"], false);
        assert_eq!(response["summary"]["files"], 1);
        assert_eq!(response["summary"]["failedFiles"], 0);
        assert_eq!(response["summary"]["playlists"], 1);
        assert_eq!(response["summary"]["entries"], 3);
        assert_eq!(response["summary"]["resolved"], 2);
        assert_eq!(response["summary"]["missing"], 1);
        assert_eq!(response["summary"]["urls"], 1);
        assert_eq!(response["summary"]["skipped"], 1);
        assert_eq!(response["summary"]["imported"], 2);
        assert_eq!(response["summary"]["importFailed"], 0);

        let playlist_json = &response["playlists"][0];
        assert_eq!(playlist_json["ok"], true);
        assert_eq!(playlist_json["name"], "混合.m3u");
        assert_eq!(playlist_json["format"], "m3u");
        assert_eq!(playlist_json["playlistName"], "混合歌单");
        assert_eq!(playlist_json["encoding"], "utf-8");
        assert_eq!(playlist_json["hadBom"], true);

        let entries = playlist_json["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["path"], song_a.to_string_lossy().as_ref());
        assert_eq!(entries[0]["title"], "晴天");
        assert_eq!(entries[0]["artist"], "周杰伦");
        assert_eq!(entries[0]["duration"], 200.0);
        assert_eq!(entries[0]["inLibrary"], true);
        assert_eq!(entries[1]["path"], song_b.to_string_lossy().as_ref());
        assert_eq!(entries[1]["title"], "Title With, Comma");
        assert_eq!(entries[1]["artist"], "Artist");
        assert_eq!(entries[1]["duration"], 1.5);
        assert_eq!(entries[1]["inLibrary"], true);
        let id_a = entries[0]["localFileId"].as_str().unwrap();
        assert_eq!(entries[0]["trackId"], format!("local:{id_a}"));
        assert_eq!(id_a.len(), 24);

        let missing = playlist_json["missing"].as_array().unwrap();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0]["reason"], "MISSING");
        assert_eq!(missing[0]["title"], "Song");
        assert_eq!(missing[0]["artist"], "No Such");
        assert_eq!(
            missing[0]["path"],
            lists.join("missing.mp3").to_string_lossy().as_ref()
        );
        assert_eq!(playlist_json["urls"][0]["url"], "https://example.com/a.mp3");
        assert_eq!(playlist_json["urls"][0]["artist"], "Radio");
        assert_eq!(playlist_json["urls"][0]["title"], "Live");
        assert_eq!(playlist_json["skipped"][0]["reason"], "NOT_AUDIO");
        assert_eq!(playlist_json["skipped"][0]["value"], "cover.jpg");

        let library = &response["library"];
        assert_eq!(library["ok"], true);
        assert_eq!(library["count"], 2);
        let tracks = library["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 2);
        for entry in entries {
            let id = entry["localFileId"].as_str().unwrap();
            let track = tracks
                .iter()
                .find(|track| track["localFileId"] == id)
                .unwrap_or_else(|| panic!("曲库快照里找不到 {id}"));
            assert_eq!(track["id"], format!("local:{id}"));
            // 测试里端口为 0，按 files::list_tracks_with_port 的约定 localUrl 为空串。
            assert_eq!(track["localMissing"], false);
        }
    }

    #[test]
    fn imports_gbk_pls_with_lengths_and_missing_entries() {
        let base = temp_dir("library");
        let media = temp_dir("media");
        let lists = temp_dir("lists");
        let song = write_file(&media, "night.wav", &wav_sample(1));
        let media_name = media.file_name().unwrap().to_string_lossy().to_string();
        let mut bytes: Vec<u8> = b"[playlist]\r\nNumberOfEntries=2\r\n; ".to_vec();
        // GBK 编码的「夜曲」（D2B9 C7FA），不是合法 UTF-8 → 触发 GB18030 回退。
        bytes.extend_from_slice(&[0xD2, 0xB9, 0xC7, 0xFA]);
        bytes.extend_from_slice(
            format!(
                "\r\nFile1=..\\{}\\night.wav\r\nTitle1=Artist - Night\r\nLength1=222\r\nFile2=gone.mp3\r\nTitle2=Lost\r\nLength2=10\r\n",
                media_name
            )
            .as_bytes(),
        );
        let playlist = write_file(&lists, "night.PLS", &bytes);

        let response =
            import_playlist_files_at(&base, &[playlist.to_string_lossy().to_string()], 0);
        assert_eq!(response["ok"], true);
        let playlist_json = &response["playlists"][0];
        assert_eq!(playlist_json["ok"], true);
        assert_eq!(playlist_json["format"], "pls");
        assert_eq!(playlist_json["encoding"], "gb18030");
        assert_eq!(playlist_json["entries"].as_array().unwrap().len(), 1);
        assert_eq!(
            playlist_json["entries"][0]["path"],
            song.to_string_lossy().as_ref()
        );
        assert_eq!(playlist_json["entries"][0]["title"], "Night");
        assert_eq!(playlist_json["entries"][0]["artist"], "Artist");
        assert_eq!(playlist_json["entries"][0]["duration"], 222.0);
        assert_eq!(playlist_json["missing"].as_array().unwrap().len(), 1);
        assert_eq!(playlist_json["missing"][0]["title"], "Lost");
        assert_eq!(response["summary"]["resolved"], 1);
        assert_eq!(response["summary"]["missing"], 1);
        assert_eq!(response["summary"]["imported"], 1);
        assert_eq!(response["library"]["count"], 1);
    }

    #[test]
    fn reports_per_file_failures_and_all_failed() {
        let base = temp_dir("library");
        let lists = temp_dir("lists");
        let text_file = write_file(&lists, "notes.txt", b"hello");
        let missing_file = lists.join("missing.m3u");
        let directory = lists.join("dir.m3u");
        fs::create_dir_all(&directory).unwrap();
        let empty = write_file(&lists, "empty.pls", b"[playlist]\r\nNumberOfEntries=0\r\n");
        let big = write_file(
            &lists,
            "big.m3u",
            &vec![b'#'; (MAX_PLAYLIST_FILE_BYTES + 1) as usize],
        );
        let paths = vec![
            text_file.to_string_lossy().to_string(),
            missing_file.to_string_lossy().to_string(),
            directory.to_string_lossy().to_string(),
            empty.to_string_lossy().to_string(),
            "relative.m3u".to_string(),
            big.to_string_lossy().to_string(),
            empty.to_string_lossy().to_string(),
        ];
        let response = import_playlist_files_at(&base, &paths, 0);
        assert_eq!(response["ok"], true);
        assert_eq!(response["summary"]["files"], 6, "重复的 empty.pls 被去重");
        assert_eq!(response["summary"]["failedFiles"], 5);
        assert_eq!(response["summary"]["playlists"], 1);
        assert_eq!(response["summary"]["entries"], 0);
        assert_eq!(
            playlist_named(&response, "notes.txt")["error"],
            "UNSUPPORTED_PLAYLIST_FORMAT"
        );
        assert_eq!(
            playlist_named(&response, "missing.m3u")["error"],
            "FILE_NOT_FOUND"
        );
        assert_eq!(playlist_named(&response, "dir.m3u")["error"], "NOT_A_FILE");
        assert_eq!(
            playlist_named(&response, "relative.m3u")["error"],
            "NOT_ABSOLUTE"
        );
        assert_eq!(
            playlist_named(&response, "big.m3u")["error"],
            "FILE_TOO_LARGE"
        );
        let empty_json = playlist_named(&response, "empty.pls");
        assert_eq!(empty_json["ok"], true);
        assert_eq!(empty_json["entries"].as_array().unwrap().len(), 0);
        assert!(empty_json.get("error").is_none());
        assert_eq!(response["library"]["ok"], true);
        assert_eq!(response["library"]["count"], 0);
        assert!(response["library"]["tracks"].as_array().unwrap().is_empty());

        let only_failed =
            import_playlist_files_at(&base, &[text_file.to_string_lossy().to_string()], 0);
        assert_eq!(only_failed["ok"], false);
        assert_eq!(only_failed["error"], "PLAYLIST_IMPORT_FAILED");
        assert_eq!(only_failed["summary"]["failedFiles"], 1);
        assert_eq!(only_failed["library"]["ok"], true);

        let nothing = import_playlist_files_at(&base, &["   ".to_string()], 0);
        assert_eq!(nothing["ok"], false);
        assert_eq!(nothing["error"], "NO_PLAYLIST_FILES");
    }

    #[test]
    fn exports_queue_with_library_ids_paths_and_placeholders() {
        let base = temp_dir("library");
        let media = temp_dir("media");
        let out_dir = temp_dir("out");
        let song = write_file(&media, "晴天.wav", &wav_sample(2));
        let imported = import_files_at(&base, &[song.to_string_lossy().to_string()], false, 0);
        assert_eq!(imported["ok"], true);
        let track = imported["tracks"][0].clone();
        let direct = media.join("direct.mp3");
        let tracks = vec![
            track.clone(),
            json!({ "path": direct.to_string_lossy(), "name": "直连", "artist": "歌手", "duration": 12.6 }),
            json!({ "path": "relative/ignored.mp3", "name": "相对路径被忽略", "artist": "", "duration": 5 }),
            json!({ "id": 12345, "name": "在线歌曲", "artist": "在线歌手", "duration": 30 }),
        ];
        let target = ensure_m3u_extension(out_dir.join("queue"));
        assert_eq!(target, out_dir.join("queue.m3u"));
        let response = export_m3u_to_path(&base, &target, &tracks);
        assert_eq!(response["ok"], true);
        assert_eq!(response["canceled"], false);
        assert_eq!(response["path"], target.to_string_lossy().as_ref());
        assert_eq!(response["name"], "queue.m3u");
        assert_eq!(response["count"], 4);
        assert_eq!(response["written"], 2);
        assert_eq!(response["skipped"], 2);
        assert_eq!(response["encoding"], "utf-8-bom");
        assert_eq!(response["lineEnding"], "crlf");

        let bytes = fs::read(&target).unwrap();
        assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        assert_eq!(response["bytes"], bytes.len());
        let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
        assert!(text.starts_with("#EXTM3U\r\n"));
        assert!(text.ends_with("\r\n"));
        let display = format!(
            "{} - {}",
            track["artist"].as_str().unwrap(),
            track["name"].as_str().unwrap()
        );
        assert_eq!(
            text,
            format!(
                "#EXTM3U\r\n#EXTINF:2,{}\r\n{}\r\n#EXTINF:13,歌手 - 直连\r\n{}\r\n# 相对路径被忽略\r\n# 在线歌曲 - 在线歌手\r\n",
                display,
                song.to_string_lossy(),
                direct.to_string_lossy()
            )
        );
        // 导出文件能被同一套解析器读回：两个本地条目保留顺序，注释占位不算条目。
        let parsed = parse_playlist_text(&text, PlaylistFormat::M3u, &out_dir.to_string_lossy());
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].path, song.to_string_lossy().as_ref());
        assert_eq!(parsed.entries[1].path, direct.to_string_lossy().as_ref());
        assert!(parsed.urls.is_empty());
        assert!(parsed.skipped.is_empty());
    }

    #[test]
    fn export_reports_write_failure_and_default_names() {
        let base = temp_dir("library");
        let out_dir = temp_dir("out");
        let blocked = out_dir.join("taken.m3u");
        fs::create_dir_all(&blocked).unwrap();
        let tracks = vec![json!({ "path": "C:\\Music\\a.mp3", "name": "a" })];
        let response = export_m3u_to_path(&base, &blocked, &tracks);
        assert_eq!(response["ok"], false);
        assert_eq!(response["error"], "WRITE_FAILED");
        assert!(!response["message"].as_str().unwrap().is_empty());

        // 父目录不存在时自动创建（显式 payload.path 场景）。
        let nested = out_dir.join("nested").join("deeper").join("q.m3u");
        let tracks =
            vec![json!({ "path": "C:\\Music\\a.mp3", "name": "a", "artist": "b", "duration": 1 })];
        let response = export_m3u_to_path(&base, &nested, &tracks);
        assert_eq!(response["ok"], true);
        assert!(nested.is_file());

        assert_eq!(default_export_file_name(""), "Mineradio 播放队列.m3u");
        assert_eq!(default_export_file_name("  我的队列  "), "我的队列.m3u");
        assert_eq!(default_export_file_name("我的队列.m3u8"), "我的队列.m3u8");
        assert_eq!(default_export_file_name("我的队列.M3U"), "我的队列.M3U");
        assert_eq!(default_export_file_name("a/b:c*?"), "abc.m3u");
        assert_eq!(
            ensure_m3u_extension(out_dir.join("plain")),
            out_dir.join("plain.m3u")
        );
        assert_eq!(
            ensure_m3u_extension(out_dir.join("typed.m3u8")),
            out_dir.join("typed.m3u8")
        );
    }

    #[test]
    fn audio_path_for_id_and_existing_audio_checks() {
        let base = temp_dir("library");
        let media = temp_dir("media");
        let song = write_file(&media, "night.wav", &wav_sample(1));
        let imported = import_files_at(&base, &[song.to_string_lossy().to_string()], false, 0);
        assert_eq!(imported["ok"], true);
        let id = imported["tracks"][0]["localFileId"]
            .as_str()
            .unwrap()
            .to_string();
        let expected = song.to_string_lossy().to_string();
        assert_eq!(
            audio_path_for_id(&base, &format!("local:{id}")).as_deref(),
            Some(expected.as_str())
        );
        assert_eq!(
            audio_path_for_id(&base, &id.to_ascii_uppercase()).as_deref(),
            Some(expected.as_str())
        );
        assert_eq!(audio_path_for_id(&base, "local:nothex"), None);
        assert_eq!(audio_path_for_id(&base, &"f".repeat(24)), None);

        assert_eq!(
            resolve_existing_audio_file(&expected).as_deref(),
            Some(expected.as_str())
        );
        assert_eq!(resolve_existing_audio_file("relative.wav"), None);
        assert_eq!(
            resolve_existing_audio_file(&media.join("nope.wav").to_string_lossy()),
            None
        );
        let text_file = write_file(&media, "cover.txt", b"hi");
        assert_eq!(
            resolve_existing_audio_file(&text_file.to_string_lossy()),
            None
        );
        let dir_named_mp3 = media.join("folder.mp3");
        fs::create_dir_all(&dir_named_mp3).unwrap();
        assert_eq!(
            resolve_existing_audio_file(&dir_named_mp3.to_string_lossy()),
            None
        );
        assert_eq!(local_file_id_for_path(Path::new(&expected)), id);
    }
}
