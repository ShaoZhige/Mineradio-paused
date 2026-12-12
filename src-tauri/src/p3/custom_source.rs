#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    unused_mut,
    unused_assignments
)]
//! P3 桥项：自定义音源宿主（8 条）+ 同步 XHR 宿主 + 文件拖入真实路径。
//!
//! Electron 原实现是唯一真相：`desktop/main.js` 的 8 个 `mineradio-custom-source-*`
//! IPC 处理器、`desktop/custom-source/{store,protocol,music-info,runtime,manager}.js`
//! 的脚本宿主，以及 `desktop/preload.js` 的 `webUtils.getPathForFile` 拖入路径。
//!
//! ## 宿主设计（方案 A 的 Tauri 落法）
//!
//! 自定义音源脚本是**洛雪（lx-music）格式**的浏览器脚本：它要在页面里跑、要用
//! `lx.request` 发网络请求、要用 `lx.utils.crypto/buffer/zlib` 做**同步**加解密。
//! WebView2 里同步 XHR 会阻塞 JS 线程，所以宿主通道必须是「本机、另一个线程服务、
//! 同步返回」的东西。本模块用一个只在 127.0.0.1 上监听的极小回环 HTTP 服务
//! （端口段 47860–47867，**故意避开 p3-files 的 47840–47847**），由隐藏窗口
//! `custom-source-host` 加载 `http://127.0.0.1:<port>/lx/host.html?rt=<runtimeId>`：
//!
//! - **同步 XHR**（`/lx/runtime/bootstrap`、`/lx/crypto`、`/lx/buffer`、`/lx/zlib`）：
//!   服务端每连接一个线程，页面 JS 只在 RTT（本机 <1ms）内被阻塞，不会 hang；
//! - **异步 XHR**（`/lx/runtime/poll`、`/lx/runtime/inited|action|error|update-alert`、
//!   `/lx/http`）：长轮询拿动作请求、回送结果，`lx.request` 由 Rust 侧
//!   （`mineradio_http`）真正发网络请求，天然绕过 CSP/CORS，并保留 Electron 的
//!   20MB 上限、20s 超时、JSON 自动解析语义。
//!
//! 为什么不用 `fetch` 拦截 / 自定义 protocol / `webview.eval`：
//! - fetch 拦截：Tauri 2 没有跨进程 fetch 钩子；`webview.eval` 无法同步返回结果，
//!   也拿不到页面里的回调，做不到 `sendSync` 语义；
//! - 自定义 protocol（`tauri://` / `mineradio-lx://`）：只能 `register_uri_scheme_protocol`
//!   在 main.rs 里注册（本批次禁改 main.rs），且协议处理器不能跨进程请求 Rust 内存状态；
//! - 回环 HTTP 是 Electron 侧已有的成熟做法（本仓库 p3-files 的 FX 同步存档就用它），
//!   同源、可同步、无需 capability/ACL，隐藏窗口也不必在 `capabilities` 里开 IPC 白名单。
//!
//! ## 与 Electron 的已知偏差（都在注释里标了「偏差」）
//!
//! 1. 同步 XHR 走本机回环（服务端同步应答），Electron 是 `ipcRenderer.sendSync`；
//!    语义等价：同样阻塞到拿到结果，同样不经过网络。
//! 2. 脚本 JS 需要 `Buffer`：没有 Node 运行时，宿主页内置了 Buffer 兼容层
//!    （`Uint8Array` + `toString(encoding)`），字节级转换在 Rust 侧用同一套编码实现。
//! 3. `lx.utils.zlib` / `lx.utils.crypto.rsaEncrypt` 降级：Cargo.toml 禁改，本 crate 没有
//!    flate2 / RSA 后端，`mineradio-core` 也没有导出可复用的 inflate/RSA 公共函数，所以
//!    这两个操作返回脚本运行时同形的失败（`ZLIB_FAILED: ...` / `CRYPTO_FAILED: ...`），
//!    脚本侧会走自己的 try/catch 分支；md5 / AES(CBC/ECB, 128/192/256) / randomBytes /
//!    Buffer 全部按 Node 语义实现（有单测向量）。
//! 4. 原生文件选择框用 `windows` 0.62 的 `IFileOpenDialog`（COM/STA），与 p3-files 同一做法；
//!    该 crate 的 feature 集没有 `Win32_UI_Shell_Common`，无法给对话框挂扩展名过滤器，
//!    拿到路径后自己校验 `.js`（Electron 的 `IMPORT_INVALID: 请选择 .js 音源脚本` 原样保留）。
//! 5. 拖入真实路径：WebView2 没有 `webUtils.getPathForFile`，改用 Tauri 的
//!    `tauri://drag-drop` 事件（`getCurrentWebview().onDragDropEvent` 的 JS 等价物）拿
//!    绝对路径，再合成一个 DOM `drop` 事件走前端原有 `handleFiles` 流水线
//!    （`commands_p3_custom_source.js` 里实现）。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------
// 常量（逐个对应 Electron 侧的同名常量）
// ---------------------------------------------------------------------------

const API_VERSION: &str = "2.0.0";
const INIT_TIMEOUT: Duration = Duration::from_secs(10);
const ACTION_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_HTTP_BODY_BYTES: usize = 20 * 1024 * 1024;
const MAX_ZLIB_INPUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_ZLIB_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_SCRIPT_BYTES: u64 = 5 * 1024 * 1024;
const HOST_LABEL: &str = "custom-source-host";
const HOST_PAGE_PATH: &str = "/lx/host.html";

const LOOPBACK_PORT_START: u16 = 47_860;
const LOOPBACK_PORT_COUNT: u16 = 8;

const SOURCE_KEYS: [&str; 6] = ["kw", "kg", "tx", "wy", "mg", "local"];
const QUALITY_KEYS: [&str; 4] = ["128k", "320k", "flac", "flac24bit"];
const META_LIMITS: [(&str, usize); 5] = [
    ("name", 24),
    ("description", 36),
    ("author", 56),
    ("homepage", 1024),
    ("version", 36),
];

const EVENT_STATUS: &str = "status";
const EVENT_UPDATE_ALERT: &str = "updateAlert";
const EVENT_RUNTIME_ERROR: &str = "runtimeError";

fn actions_for(source: &str) -> &'static [&'static str] {
    match source {
        "kw" | "kg" | "tx" | "wy" | "mg" => &["musicUrl"],
        "local" => &["musicUrl", "lyric", "pic"],
        _ => &[],
    }
}

fn target_quality(target: &str) -> Option<&'static str> {
    match target {
        "standard" => Some("128k"),
        "exhigh" => Some("320k"),
        "lossless" => Some("flac"),
        "hires" => Some("flac24bit"),
        "jymaster" => Some("flac24bit"),
        _ => None,
    }
}

fn quality_level(quality: &str) -> Option<&'static str> {
    match quality {
        "128k" => Some("standard"),
        "320k" => Some("exhigh"),
        "flac" => Some("lossless"),
        "flac24bit" => Some("hires"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    let _ = getrandom::fill(&mut buffer);
    buffer.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn wide(text: &str) -> Vec<u16> {
    let mut buffer: Vec<u16> = text.encode_utf16().collect();
    buffer.push(0);
    buffer
}

/// JS 的 `String(value)`（只实现脚本元信息会用到的标量分支）。
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// JS 的 `value || fallback`（用于 `item.name || key` 这类写法）。
fn js_or_string(value: Option<&Value>, fallback: &str) -> String {
    match value {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(Value::Number(number)) if number.as_f64() != Some(0.0) => number.to_string(),
        Some(Value::Bool(true)) => "true".to_string(),
        Some(Value::Array(items)) if !items.is_empty() => js_string(&Value::Array(items.clone())),
        _ => fallback.to_string(),
    }
}

fn safe_item_id(value: &str) -> bool {
    !value.is_empty() && !value.contains('/') && !value.contains('\\') && !value.contains('\0')
}

fn user_data_dir() -> PathBuf {
    crate::locate_user_data_dir().unwrap_or_else(std::env::temp_dir)
}

fn store_base() -> PathBuf {
    user_data_dir().join("custom-sources")
}

// ---------------------------------------------------------------------------
// 协议层（照抄 desktop/custom-source/protocol.js）
// ---------------------------------------------------------------------------

fn truncate_meta(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return text.to_string();
    }
    let keep = limit.saturating_sub(3);
    let mut output: String = chars.into_iter().take(keep).collect();
    output.push_str("...");
    output
}

/// `parseScriptInfo(script)`：只认脚本最开头的 `/* ... */` 注释块里的
/// `@name @description @author @homepage @version`。
fn parse_script_info(script: &str) -> Result<Value, String> {
    if !script.starts_with("/*") {
        return Err("IMPORT_INVALID: 无效的自定义源文件".to_string());
    }
    let end = script
        .find("*/")
        .ok_or_else(|| "IMPORT_INVALID: 无效的自定义源文件".to_string())?;
    let block = &script[..end + 2];
    let mut info = Map::new();
    for raw_line in block.lines() {
        let mut line = raw_line;
        if let Some(rest) = line.strip_prefix(' ') {
            line = rest;
        }
        let Some(rest) = line.strip_prefix('*') else {
            continue;
        };
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        let Some(rest) = rest.strip_prefix('@') else {
            continue;
        };
        let mut index = 0usize;
        for byte in rest.bytes() {
            if byte.is_ascii_alphanumeric() || byte == b'_' {
                index += 1;
            } else {
                break;
            }
        }
        if index == 0 {
            continue;
        }
        let name = &rest[..index];
        let after = &rest[index..];
        let Some(first) = after.chars().next() else {
            continue;
        };
        if !first.is_whitespace() {
            continue;
        }
        let value = &after[first.len_utf8()..];
        if value.is_empty() {
            continue;
        }
        if let Some((_, limit)) = META_LIMITS.iter().find(|(key, _)| *key == name) {
            let _ = info.insert(name.to_string(), json!(truncate_meta(value, *limit)));
        }
    }
    match info.get("name").and_then(Value::as_str) {
        Some(name) if !name.is_empty() => {}
        _ => {
            let _ = info.insert("name".to_string(), json!(format!("user_api_{}", now_ms())));
        }
    }
    Ok(Value::Object(info))
}

/// `filterInitPayload(payload)`：只保留白名单 source/action/quality。
fn filter_init_payload(payload: &Value) -> Result<Value, String> {
    let Some(object) = payload.as_object() else {
        return Err("INIT_FAILED: Missing init info".to_string());
    };
    let Some(sources) = object.get("sources").and_then(Value::as_object) else {
        return Err("INIT_FAILED: Missing init info".to_string());
    };
    let mut filtered = Map::new();
    for key in SOURCE_KEYS {
        let Some(item) = sources.get(key).and_then(Value::as_object) else {
            continue;
        };
        if item.get("type").and_then(Value::as_str) != Some("music") {
            continue;
        }
        let mut entry = Map::new();
        let _ = entry.insert(
            "name".to_string(),
            json!(js_or_string(item.get("name"), key)),
        );
        let _ = entry.insert("type".to_string(), json!("music"));
        let declared: Vec<String> = item
            .get("actions")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let actions: Vec<&str> = actions_for(key)
            .iter()
            .filter(|action| declared.iter().any(|declared| declared == *action))
            .copied()
            .collect();
        let _ = entry.insert("actions".to_string(), json!(actions));
        let qualitys: Vec<&str> = if key == "local" {
            Vec::new()
        } else {
            let declared_quality: Vec<String> = item
                .get("qualitys")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            QUALITY_KEYS
                .iter()
                .filter(|quality| declared_quality.iter().any(|declared| declared == *quality))
                .copied()
                .collect()
        };
        let _ = entry.insert("qualitys".to_string(), json!(qualitys));
        let _ = filtered.insert(key.to_string(), Value::Object(entry));
    }
    Ok(json!({
        "openDevTools": object.get("openDevTools") == Some(&Value::Bool(true)),
        "sources": Value::Object(filtered),
    }))
}

/// `selectLxQuality(target, supported)`：从目标档位向下找第一个脚本支持的档位。
fn select_lx_quality(target: &str, supported: &[String]) -> Option<String> {
    let desired = target_quality(target).unwrap_or("flac24bit");
    let start = QUALITY_KEYS
        .iter()
        .position(|quality| *quality == desired)
        .unwrap_or(QUALITY_KEYS.len() - 1);
    for index in (0..=start).rev() {
        let quality = QUALITY_KEYS[index];
        if supported.iter().any(|item| item == quality) {
            return Some(quality.to_string());
        }
    }
    None
}

fn has_control_chars(text: &str) -> bool {
    text.chars()
        .any(|character| ('\u{0}'..='\u{1f}').contains(&character) || character == '\u{7f}')
}

fn validate_http_url(text: &Value) -> Result<String, String> {
    let error = "INVALID_RESPONSE: Expected an HTTP URL".to_string();
    let Some(value) = text.as_str() else {
        return Err(error);
    };
    if value.trim() != value || value.is_empty() || value.len() > 2048 || has_control_chars(value) {
        return Err(error);
    }
    let lower = value.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(error);
    }
    if url::Url::parse(value).is_err() {
        return Err(error);
    }
    Ok(value.to_string())
}

fn validate_action_response(action: &str, value: &Value) -> Result<Value, String> {
    match action {
        "musicUrl" | "pic" => validate_http_url(value).map(|url| json!(url)),
        "lyric" => {
            let error = "INVALID_RESPONSE: Expected lyric data".to_string();
            let Some(object) = value.as_object() else {
                return Err(error);
            };
            let Some(lyric) = object.get("lyric").and_then(Value::as_str) else {
                return Err(error);
            };
            if lyric.len() > 51_200 {
                return Err(error);
            }
            let mut output = Map::new();
            let _ = output.insert("lyric".to_string(), json!(lyric));
            for (key, limit) in [
                ("tlyric", 5_120usize),
                ("rlyric", 5_120usize),
                ("lxlyric", 8_192usize),
            ] {
                let text = object
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|item| item.len() <= limit);
                let _ = output.insert(
                    key.to_string(),
                    match text {
                        Some(item) => json!(item),
                        None => Value::Null,
                    },
                );
            }
            Ok(Value::Object(output))
        }
        _ => Err("INVALID_RESPONSE: Unsupported action".to_string()),
    }
}

// ---------------------------------------------------------------------------
// music-info（照抄 desktop/custom-source/music-info.js 的 toLxMusicInfo）
// ---------------------------------------------------------------------------

fn platform_key(song: &Value) -> Option<&'static str> {
    let provider = song
        .get("provider")
        .or_else(|| song.get("source"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    match provider.as_str() {
        "qq" | "tx" => Some("tx"),
        "netease" | "wy" => Some("wy"),
        _ => None,
    }
}

fn format_interval(raw: f64) -> String {
    if !raw.is_finite() || raw <= 0.0 {
        return "00:00".to_string();
    }
    let total = if raw > 10_000.0 {
        (raw / 1000.0).round() as u64
    } else {
        raw.round() as u64
    };
    format!("{:02}:{:02}", total / 60, total % 60)
}

fn json_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn first_number(song: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter()
        .find_map(|key| song.get(*key).and_then(json_number))
}

fn text_field(song: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| song.get(*key).and_then(Value::as_str))
        .unwrap_or("")
        .to_string()
}

/// `toLxMusicInfo(song)`：Mineradio 歌曲 → 洛雪 `musicInfo`。
fn to_lx_music_info(song: &Value) -> Result<Value, String> {
    let Some(source) = platform_key(song) else {
        return Err("SOURCE_UNSUPPORTED: Unknown Mineradio provider".to_string());
    };
    let song_id = if source == "tx" {
        text_field(song, &["mid", "songmid", "id"])
    } else {
        let id = song.get("id").map(js_string).unwrap_or_default();
        if id.is_empty() {
            text_field(song, &["id", "songId"])
        } else {
            id
        }
    };
    if song_id.is_empty() {
        return Err("SOURCE_UNSUPPORTED: Missing song id".to_string());
    }
    let album_id = text_field(song, &["albumMid", "albumId"]);
    let interval_seconds = if source == "wy" {
        first_number(song, &["duration", "dt"]).map(|value| value / 1000.0)
    } else {
        first_number(song, &["duration", "dt", "interval"])
    };
    let interval = format_interval(interval_seconds.unwrap_or(0.0));
    let mut meta = Map::new();
    let _ = meta.insert("songId".to_string(), json!(song_id));
    let _ = meta.insert(
        "albumName".to_string(),
        json!(text_field(song, &["album", "albumName"])),
    );
    let _ = meta.insert("albumId".to_string(), json!(album_id));
    let cover = text_field(song, &["cover", "picUrl"]);
    let _ = meta.insert(
        "picUrl".to_string(),
        if cover.is_empty() {
            Value::Null
        } else {
            json!(cover)
        },
    );
    let _ = meta.insert("qualitys".to_string(), json!(Vec::<String>::new()));
    let _ = meta.insert("_qualitys".to_string(), json!({}));
    if source == "tx" {
        let _ = meta.insert(
            "strMediaMid".to_string(),
            json!(text_field(song, &["strMediaMid", "mid", "songmid"])),
        );
        let _ = meta.insert("id".to_string(), json!(text_field(song, &["id", "songId"])));
        let _ = meta.insert("albumMid".to_string(), json!(album_id));
    }
    let id = song
        .get("id")
        .map(js_string)
        .unwrap_or_else(|| song_id.clone());
    Ok(json!({
        "id": if id.is_empty() { song_id.clone() } else { id },
        "name": text_field(song, &["name", "title"]),
        "singer": text_field(song, &["artist", "singer"]),
        "source": source,
        "interval": interval,
        "meta": Value::Object(meta),
        "songmid": song_id,
        "albumId": album_id,
        "strMediaMid": text_field(song, &["strMediaMid"]),
        "copyrightId": "",
        "hash": "",
    }))
}

// ---------------------------------------------------------------------------
// 存储（照抄 desktop/custom-source/store.js）
// ---------------------------------------------------------------------------

fn scripts_dir(base: &Path) -> PathBuf {
    base.join("scripts")
}

fn state_path(base: &Path) -> PathBuf {
    base.join("sources.json")
}

fn state_script_path(base: &Path, id: &str) -> PathBuf {
    scripts_dir(base).join(format!("{id}.js"))
}

fn default_state() -> Value {
    json!({ "activeId": "", "items": [] })
}

fn normalize_state(value: &Value) -> Result<Value, String> {
    let Some(object) = value.as_object() else {
        return Err("CUSTOM_SOURCE_STORE_INVALID".to_string());
    };
    let items = object
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| "CUSTOM_SOURCE_STORE_INVALID".to_string())?;
    let active_id = match object.get("activeId") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(_) => return Err("CUSTOM_SOURCE_STORE_INVALID".to_string()),
    };
    for item in items {
        let Some(entry) = item.as_object() else {
            return Err("CUSTOM_SOURCE_STORE_INVALID".to_string());
        };
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            return Err("CUSTOM_SOURCE_STORE_INVALID".to_string());
        };
        if !safe_item_id(id) {
            return Err("CUSTOM_SOURCE_STORE_INVALID".to_string());
        }
    }
    Ok(json!({ "activeId": active_id, "items": items }))
}

fn read_state(base: &Path) -> Value {
    let file = state_path(base);
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let initial = default_state();
            let _ = write_state(base, &initial);
            return initial;
        }
        Err(_) => return default_state(),
    };
    match serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|value| normalize_state(&value).ok())
    {
        Some(state) => state,
        None => {
            // 损坏索引：按 JS 的做法备份后重建空状态（不退化成启动失败）。
            let backup = base.join(format!(
                "sources.json.corrupt.{}_{}",
                now_ms(),
                random_hex(3)
            ));
            let _ = fs::copy(&file, &backup);
            let initial = default_state();
            let _ = write_state(base, &initial);
            initial
        }
    }
}

fn write_state(base: &Path, state: &Value) -> Result<(), String> {
    fs::create_dir_all(base).map_err(|error| format!("CUSTOM_SOURCE_STORE_IO: {error}"))?;
    let text = serde_json::to_string_pretty(state)
        .map_err(|error| format!("CUSTOM_SOURCE_STORE_IO: {error}"))?;
    let tmp = state_path(base).with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|error| format!("CUSTOM_SOURCE_STORE_IO: {error}"))?;
    fs::rename(&tmp, state_path(base)).map_err(|error| format!("CUSTOM_SOURCE_STORE_IO: {error}"))
}

fn write_script(base: &Path, id: &str, script: &str) -> Result<(), String> {
    fs::create_dir_all(scripts_dir(base))
        .map_err(|error| format!("CUSTOM_SOURCE_STORE_IO: {error}"))?;
    let tmp = state_script_path(base, id).with_extension("js.tmp");
    fs::write(&tmp, script).map_err(|error| format!("CUSTOM_SOURCE_STORE_IO: {error}"))?;
    fs::rename(&tmp, state_script_path(base, id))
        .map_err(|error| format!("CUSTOM_SOURCE_STORE_IO: {error}"))
}

fn list_items(base: &Path) -> Vec<Value> {
    let state = read_state(base);
    let active_id = state
        .get("activeId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut items = Vec::new();
    for item in state
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let mut item = item;
        let active = item.get("id").and_then(Value::as_str) == Some(active_id.as_str());
        if let Some(object) = item.as_object_mut() {
            let _ = object.insert("active".to_string(), json!(active));
        }
        items.push(item);
    }
    items
}

fn get_item(base: &Path, id: &str) -> Option<Value> {
    let state = read_state(base);
    state
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
        })
        .cloned()
}

fn read_script(base: &Path, id: &str) -> Result<String, String> {
    if !safe_item_id(id) {
        return Err("SOURCE_NOT_FOUND".to_string());
    }
    fs::read_to_string(state_script_path(base, id)).map_err(|_| "SOURCE_NOT_FOUND".to_string())
}

fn set_active_id(base: &Path, id: &str) -> Result<(), String> {
    if !id.is_empty() && get_item(base, id).is_none() {
        return Err("SOURCE_NOT_FOUND".to_string());
    }
    let mut state = read_state(base);
    if let Some(object) = state.as_object_mut() {
        let _ = object.insert("activeId".to_string(), json!(id));
    }
    write_state(base, &state)
}

fn update_item(
    base: &Path,
    id: &str,
    mutate: impl FnOnce(&mut Map<String, Value>),
) -> Result<(), String> {
    let mut state = read_state(base);
    let mut found = false;
    let mut mutate = Some(mutate);
    if let Some(items) = state.get_mut("items").and_then(Value::as_array_mut) {
        for item in items.iter_mut() {
            let matches = item.get("id").and_then(Value::as_str) == Some(id);
            if !matches {
                continue;
            }
            if let Some(object) = item.as_object_mut() {
                if let Some(mutate) = mutate.take() {
                    mutate(object);
                }
                found = true;
            }
        }
    }
    if !found {
        return Err("SOURCE_NOT_FOUND".to_string());
    }
    write_state(base, &state)
}

fn set_status(
    base: &Path,
    id: &str,
    status: &str,
    message: &str,
    sources: Option<Value>,
) -> Result<(), String> {
    update_item(base, id, |item| {
        let _ = item.insert("status".to_string(), json!(status));
        let _ = item.insert("message".to_string(), json!(message));
        if let Some(sources) = sources {
            let _ = item.insert("sources".to_string(), sources);
        }
    })
}

fn set_allow_update_alert(base: &Path, id: &str, enabled: bool) -> Result<(), String> {
    update_item(base, id, |item| {
        let _ = item.insert("allowUpdateAlert".to_string(), json!(enabled));
    })
}

fn import_script_at(base: &Path, original_path: &str, script: &str) -> Result<Value, String> {
    let info = parse_script_info(script)?;
    let hash = sha256_hex(script.as_bytes());
    let state = read_state(base);
    let duplicated = state
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .any(|item| item.get("hash").and_then(Value::as_str) == Some(hash.as_str()))
        })
        .unwrap_or(false);
    if duplicated {
        return Err("IMPORT_INVALID: duplicate script".to_string());
    }
    let id = format!("user_api_{}_{}", now_ms(), random_hex(3));
    let mut item = Map::new();
    let _ = item.insert("id".to_string(), json!(id));
    if let Some(info) = info.as_object() {
        for (key, value) in info {
            let _ = item.insert(key.clone(), value.clone());
        }
    }
    let _ = item.insert("originalPath".to_string(), json!(original_path));
    let _ = item.insert("hash".to_string(), json!(hash));
    let _ = item.insert("allowUpdateAlert".to_string(), json!(true));
    let _ = item.insert("status".to_string(), json!("idle"));
    let _ = item.insert("message".to_string(), json!(""));
    write_script(base, &id, script)?;
    let mut next = state.clone();
    if let Some(items) = next.get_mut("items").and_then(Value::as_array_mut) {
        items.push(Value::Object(item.clone()));
    }
    if let Err(error) = write_state(base, &next) {
        let _ = fs::remove_file(state_script_path(base, &id));
        return Err(error);
    }
    Ok(Value::Object(item))
}

fn replace_script_at(base: &Path, id: &str, script: &str) -> Result<(), String> {
    if get_item(base, id).is_none() {
        return Err("SOURCE_NOT_FOUND".to_string());
    }
    let info = parse_script_info(script)?;
    let hash = sha256_hex(script.as_bytes());
    let target = state_script_path(base, id);
    let previous = target.with_extension("js.previous");
    if target.exists() {
        fs::rename(&target, &previous)
            .map_err(|error| format!("CUSTOM_SOURCE_STORE_IO: {error}"))?;
    }
    if let Err(error) = write_script(base, id, script) {
        let _ = fs::rename(&previous, &target);
        return Err(error);
    }
    let update = update_item(base, id, |item| {
        if let Some(info) = info.as_object() {
            for (key, value) in info {
                let _ = item.insert(key.clone(), value.clone());
            }
        }
        let _ = item.insert("hash".to_string(), json!(hash));
    });
    if let Err(error) = update {
        let _ = fs::remove_file(&target);
        let _ = fs::rename(&previous, &target);
        return Err(error);
    }
    let _ = fs::remove_file(&previous);
    Ok(())
}

fn remove_item_at(base: &Path, id: &str) -> Result<(), String> {
    if get_item(base, id).is_none() {
        return Err("SOURCE_NOT_FOUND".to_string());
    }
    let mut state = read_state(base);
    if let Some(object) = state.as_object_mut() {
        if object.get("activeId").and_then(Value::as_str) == Some(id) {
            let _ = object.insert("activeId".to_string(), json!(""));
        }
        if let Some(items) = object.get_mut("items").and_then(Value::as_array_mut) {
            items.retain(|item| item.get("id").and_then(Value::as_str) != Some(id));
        }
    }
    write_state(base, &state)?;
    let target = state_script_path(base, id);
    if target.exists() {
        let removed = target.with_extension("js.remove");
        let _ = fs::rename(&target, &removed);
        let _ = fs::remove_file(&removed);
    }
    Ok(())
}
// ---------------------------------------------------------------------------
// 引擎：运行态 + 回环宿主（同步 XHR 与动作分发的中枢）
// ---------------------------------------------------------------------------

struct PendingAction {
    action: String,
    sender: tokio::sync::oneshot::Sender<Result<Value, String>>,
}

struct Runtime {
    id: String,
    source_id: String,
    script: String,
    script_info: Value,
    sources: Value,
    init_tx: Option<mpsc::Sender<Result<Value, String>>>,
    init_done: bool,
    alert_used: bool,
    allow_alert: bool,
    pending_alert: Option<Value>,
    queue: VecDeque<Value>,
    actions: BTreeMap<String, PendingAction>,
}

struct EngineState {
    loopback: Option<Result<u16, String>>,
    runtime: Option<Runtime>,
    started: bool,
    alert_out: Option<Value>,
}

struct Engine {
    state: Mutex<EngineState>,
    cv: Condvar,
}

static ENGINE: OnceLock<Arc<Engine>> = OnceLock::new();

fn engine() -> Arc<Engine> {
    ENGINE
        .get_or_init(|| {
            Arc::new(Engine {
                state: Mutex::new(EngineState {
                    loopback: None,
                    runtime: None,
                    started: false,
                    alert_out: None,
                }),
                cv: Condvar::new(),
            })
        })
        .clone()
}

impl Engine {
    fn lock(&self) -> std::sync::MutexGuard<'_, EngineState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn loopback_port(&self) -> Result<u16, String> {
        if let Some(result) = self.lock().loopback.clone() {
            return result;
        }
        let result = (|| -> Result<u16, String> {
            for offset in 0..LOOPBACK_PORT_COUNT {
                let port = LOOPBACK_PORT_START + offset;
                let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) else {
                    continue;
                };
                std::thread::spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(stream) = stream else {
                            continue;
                        };
                        std::thread::spawn(move || handle_host_connection(stream));
                    }
                });
                return Ok(port);
            }
            Err("CUSTOM_SOURCE_HOST_UNAVAILABLE".to_string())
        })();
        self.lock().loopback = Some(result.clone());
        result
    }

    fn runtime_summary(&self) -> (bool, String, Value) {
        let state = self.lock();
        match state.runtime.as_ref() {
            Some(runtime) => (true, runtime.source_id.clone(), runtime.sources.clone()),
            None => (false, String::new(), json!({})),
        }
    }

    fn take_alert(&self) -> Option<Value> {
        self.lock().alert_out.take()
    }

    /// 长轮询取一条动作请求；无人应答时最多等 500ms 返回 null。
    fn poll_request(&self) -> Value {
        let mut state = self.lock();
        loop {
            if let Some(runtime) = state.runtime.as_mut() {
                if let Some(item) = runtime.queue.pop_front() {
                    return item;
                }
            } else {
                return json!({ "stopped": true });
            }
            let (next, timeout) = match self.cv.wait_timeout(state, Duration::from_millis(500)) {
                Ok(pair) => pair,
                Err(poison) => poison.into_inner(),
            };
            state = next;
            if timeout.timed_out() {
                return Value::Null;
            }
        }
    }
}

struct HostResponse {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl HostResponse {
    fn json(status: u16, value: &Value) -> HostResponse {
        HostResponse {
            status,
            content_type: "application/json; charset=utf-8",
            body: value.to_string().into_bytes(),
        }
    }
    fn html(text: String) -> HostResponse {
        HostResponse {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: text.into_bytes(),
        }
    }
    fn error(status: u16, message: &str) -> HostResponse {
        HostResponse::json(status, &json!({ "ok": false, "error": message }))
    }
}

fn host_status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "OK",
    }
}

fn find_byte_pair(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn read_host_request(stream: &mut TcpStream) -> Option<HttpRequest> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_byte_pair(&buffer, b"\r\n\r\n") {
            break position;
        }
        if buffer.len() > 256 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (target, String::new()),
    };
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            headers.push((key.trim().to_string(), value.trim().to_string()));
        }
    }
    let content_length = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    Some(HttpRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn write_host_response(stream: &mut TcpStream, response: &HostResponse) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n",
        response.status,
        host_status_text(response.status)
    );
    head.push_str(&format!("Content-Type: {}\r\n", response.content_type));
    head.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
    head.push_str("Cache-Control: no-store\r\nConnection: close\r\n\r\n");
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

fn host_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name == key {
            return Some(value.to_string());
        }
    }
    None
}

fn handle_host_connection(mut stream: TcpStream) {
    let Some(request) = read_host_request(&mut stream) else {
        return;
    };
    let response = handle_host_request(&request);
    write_host_response(&mut stream, &response);
}

fn body_value(request: &HttpRequest) -> Value {
    if request.body.is_empty() {
        return json!({});
    }
    serde_json::from_slice::<Value>(&request.body).unwrap_or_else(|_| json!({}))
}

fn handle_host_request(request: &HttpRequest) -> HostResponse {
    let runtime_id = host_query_param(&request.query, "rt").unwrap_or_default();
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", HOST_PAGE_PATH) => HostResponse::html(HOST_PAGE.to_string()),
        ("GET", "/lx/bootstrap") => match bootstrap_response(&runtime_id) {
            Ok(value) => HostResponse::json(200, &value),
            Err(error) => HostResponse::error(404, &error),
        },
        ("POST", "/lx/runtime/poll") => HostResponse::json(200, &engine().poll_request()),
        ("POST", "/lx/runtime/inited") => match handle_inited(&runtime_id, &body_value(request)) {
            Ok(()) => HostResponse::json(200, &json!({ "ok": true })),
            Err(error) => HostResponse::error(400, &error),
        },
        ("POST", "/lx/runtime/action") => {
            match handle_action_response(&runtime_id, &body_value(request)) {
                Ok(()) => HostResponse::json(200, &json!({ "ok": true })),
                Err(error) => HostResponse::error(400, &error),
            }
        }
        ("POST", "/lx/runtime/error") => {
            let value = body_value(request);
            let message = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("INIT_FAILED")
                .to_string();
            handle_init_error(&runtime_id, &message);
            HostResponse::json(200, &json!({ "ok": true }))
        }
        ("POST", "/lx/runtime/update-alert") => {
            match handle_update_alert(&runtime_id, &body_value(request)) {
                Ok(()) => HostResponse::json(200, &json!({ "ok": true })),
                Err(error) => HostResponse::error(400, &error),
            }
        }
        ("POST", "/lx/http") => {
            let value = body_value(request);
            let url = value
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let options = value.get("options").cloned().unwrap_or_else(|| json!({}));
            match http_runtime().block_on(lx_http(&url, &options)) {
                Ok(value) => HostResponse::json(200, &value),
                Err(error) => HostResponse::json(200, &json!({ "error": error })),
            }
        }
        ("POST", "/lx/crypto") => {
            let value = body_value(request);
            let operation = value.get("op").and_then(Value::as_str).unwrap_or("");
            let args = value.get("args").cloned().unwrap_or_else(|| json!([]));
            match crypto_operation(operation, &args) {
                Ok(result) => HostResponse::json(200, &json!({ "ok": true, "result": result })),
                Err(error) => HostResponse::json(200, &json!({ "ok": false, "error": error })),
            }
        }
        ("POST", "/lx/buffer") => {
            let value = body_value(request);
            let operation = value.get("op").and_then(Value::as_str).unwrap_or("");
            let args = value.get("args").cloned().unwrap_or_else(|| json!([]));
            match buffer_operation(operation, &args) {
                Ok(result) => HostResponse::json(200, &json!({ "ok": true, "result": result })),
                Err(error) => HostResponse::json(200, &json!({ "ok": false, "error": error })),
            }
        }
        ("POST", "/lx/zlib") => {
            let value = body_value(request);
            let operation = value.get("op").and_then(Value::as_str).unwrap_or("");
            let args = value.get("args").cloned().unwrap_or_else(|| json!([]));
            match zlib_operation(operation, &args) {
                Ok(result) => HostResponse::json(200, &json!({ "ok": true, "result": result })),
                Err(error) => HostResponse::json(200, &json!({ "ok": false, "error": error })),
            }
        }
        _ => HostResponse::error(404, "HOST_ROUTE_NOT_FOUND"),
    }
}

// ---------------------------------------------------------------------------
// 隐藏窗口页面：洛雪脚本宿主（同步 XHR 由本机回环服务即时应答）
// ---------------------------------------------------------------------------

static HOST_PAGE: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><title>custom-source-host</title>
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval'; connect-src http://127.0.0.1:*">
</head><body>
<script>
(function () {
  'use strict';
  var params = new URLSearchParams(location.search);
  var RUNTIME = params.get('rt') || '';
  var HOST = location.origin;
  var HANDLERS = [];
  var INITED = false;
  var ALERT_SENT = false;

  function endpoint(path) { return HOST + path + (path.indexOf('?') >= 0 ? '&' : '?') + 'rt=' + encodeURIComponent(RUNTIME); }
  function request(method, path, payload, onok, onerr, timeout) {
    var xhr = new XMLHttpRequest();
    xhr.open(method, endpoint(path), true);
    xhr.setRequestHeader('Content-Type', 'application/json');
    if (typeof timeout === 'number') { xhr.timeout = timeout; }
    xhr.onload = function () {
      var data = null;
      try { data = JSON.parse(xhr.responseText); } catch (e) { data = null; }
      if (xhr.status === 200 && data !== null) { onok(data); } else if (onerr) { onerr((data && data.error) || ('HOST_FAILED_HTTP_' + xhr.status)); }
    };
    xhr.onerror = function () { if (onerr) { onerr('HOST_UNREACHABLE'); } };
    xhr.ontimeout = function () { if (onerr) { onerr('HOST_TIMEOUT'); } };
    xhr.send(payload === null || payload === undefined ? null : JSON.stringify(payload));
  }
  function syncRequest(path, payload) {
    var xhr = new XMLHttpRequest();
    xhr.open('POST', endpoint(path), false);
    xhr.setRequestHeader('Content-Type', 'application/json');
    xhr.send(JSON.stringify(payload || {}));
    if (xhr.status !== 200) { throw new Error('HOST_FAILED_HTTP_' + xhr.status); }
    return JSON.parse(xhr.responseText);
  }

  var B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  function bytesToBinary(bytes) {
    var out = '';
    for (var i = 0; i < bytes.length; i += 8192) { out += String.fromCharCode.apply(null, bytes.subarray(i, i + 8192)); }
    return out;
  }
  function binaryToBytes(binary) {
    var out = new Uint8Array(binary.length);
    for (var i = 0; i < binary.length; i++) { out[i] = binary.charCodeAt(i) & 255; }
    return out;
  }
  function base64Decode(text) { return binaryToBytes(atob(String(text))); }
  function base64Encode(bytes) {
    var binary = bytesToBinary(bytes);
    return btoa(binary);
  }
  function utf8Encode(text) { return new TextEncoder().encode(String(text)); }
  function utf8Decode(bytes) { return new TextDecoder('utf-8', { fatal: false }).decode(bytes); }
  function hexDecode(text) {
    var clean = String(text).replace(/[^0-9a-fA-F]/g, '');
    var out = new Uint8Array(clean.length >> 1);
    for (var i = 0; i < out.length; i++) { out[i] = parseInt(clean.substr(i * 2, 2), 16); }
    return out;
  }
  function stringToBytes(text, encoding) {
    var name = String(encoding || 'utf8').toLowerCase();
    if (name === 'base64') { return base64Decode(text); }
    if (name === 'hex') { return hexDecode(text); }
    if (name === 'binary' || name === 'latin1' || name === 'ascii') {
      var out = new Uint8Array(String(text).length);
      for (var i = 0; i < text.length; i++) { out[i] = text.charCodeAt(i) & 255; }
      return out;
    }
    return utf8Encode(text);
  }
  function bytesToString(bytes, encoding) {
    var name = String(encoding || 'utf8').toLowerCase();
    if (name === 'base64') { return base64Encode(bytes); }
    if (name === 'hex') {
      var out = '';
      for (var i = 0; i < bytes.length; i++) { out += (bytes[i] < 16 ? '0' : '') + bytes[i].toString(16); }
      return out;
    }
    if (name === 'binary' || name === 'latin1' || name === 'ascii') { return bytesToBinary(bytes); }
    return utf8Decode(bytes);
  }

  function Buffer(input, encoding) {
    var out;
    if (typeof input === 'number') { out = new Uint8Array(input); }
    else if (typeof input === 'string') { out = stringToBytes(input, encoding); }
    else if (input instanceof ArrayBuffer) { out = new Uint8Array(input.slice(0)); }
    else if (ArrayBuffer.isView(input)) { out = new Uint8Array(input.buffer.slice(input.byteOffset, input.byteOffset + input.byteLength)); }
    else if (Array.isArray(input)) { out = Uint8Array.from(input); }
    else { out = new Uint8Array(0); }
    Object.setPrototypeOf(out, Buffer.prototype);
    return out;
  }
  Buffer.prototype = Object.create(Uint8Array.prototype);
  Buffer.prototype.constructor = Buffer;
  Buffer.prototype.toString = function (encoding, start, end) {
    return bytesToString(this.subarray(start || 0, end === undefined ? this.length : end), encoding);
  };
  Buffer.from = function (input, encoding) { return Buffer(input, encoding); };
  Buffer.alloc = function (size) { return Buffer(Number(size) || 0); };
  Buffer.isBuffer = function (value) { return value instanceof Uint8Array && Object.getPrototypeOf(value) === Buffer.prototype; };
  Buffer.concat = function (list) {
    var total = 0;
    for (var i = 0; i < list.length; i++) { total += list[i].length; }
    var out = Buffer(total);
    var offset = 0;
    for (var j = 0; j < list.length; j++) { out.set(list[j], offset); offset += list[j].length; }
    return out;
  };

  function decodeResult(result) {
    if (!result || typeof result !== 'object') { return result; }
    if (result.k === 'buf') { return Buffer(base64Decode(result.v)); }
    return result.v;
  }
  function syncCrypto(operation, args) {
    var res = syncRequest('/lx/crypto', { op: operation, args: args });
    if (!res.ok) { throw new Error(res.error || 'CRYPTO_FAILED'); }
    return decodeResult(res.result);
  }
  function syncBuffer(operation, args) {
    var res = syncRequest('/lx/buffer', { op: operation, args: args });
    if (!res.ok) { throw new Error(res.error || 'BUFFER_FAILED'); }
    return decodeResult(res.result);
  }
  function requestJson(path, payload, callback) {
    request('POST', path, payload, callback, function (error) {
      callback({ ok: false, error: String(error) });
    }, 30000);
  }

  var lx = {
    version: '2.0.0',
    env: 'desktop',
    EVENT_NAMES: Object.freeze({ request: 'request', inited: 'inited', updateAlert: 'updateAlert' }),
    currentScriptInfo: null,
    request: function (url, options, callback) {
      var opts = options && typeof options === 'object' ? options : {};
      var cb = typeof callback === 'function' ? callback : (typeof options === 'function' ? options : function () {});
      request('POST', '/lx/http', { url: url, options: opts }, function (result) {
        if (result && result.error) { cb(new Error(String(result.error)), null, null); return; }
        cb(null, result.response, result.body);
      }, function (error) { cb(new Error(String(error)), null, null); }, 0);
      return function () {};
    },
    on: function (name, handler) {
      if (name !== 'request') { return Promise.reject(new Error('The event is not supported: ' + name)); }
      if (typeof handler !== 'function') { return Promise.reject(new Error('The event handler is invalid')); }
      HANDLERS.push(handler);
      return Promise.resolve();
    },
    send: function (name, data) {
      if (name === 'inited') {
        if (INITED) { return Promise.reject(new Error('Script is inited')); }
        INITED = true;
        return new Promise(function (resolve, reject) {
          requestJson('/lx/runtime/inited', { data: data }, function (result) {
            if (result && result.ok) { resolve(); } else { reject(new Error((result && result.error) || 'INIT_FAILED')); }
          });
        });
      }
      if (name === 'updateAlert') {
        if (ALERT_SENT) { return Promise.reject(new Error('The update alert can only be called once.')); }
        ALERT_SENT = true;
        return new Promise(function (resolve, reject) {
          requestJson('/lx/runtime/update-alert', { data: data }, function (result) {
            if (result && result.ok) { resolve(); } else { reject(new Error((result && result.error) || 'UPDATE_ALERT_FAILED')); }
          });
        });
      }
      return Promise.reject(new Error('The event is not supported: ' + name));
    },
    utils: {
      crypto: {
        md5: function (value) { return syncCrypto('md5', [value]); },
        aesEncrypt: function (buffer, mode, key, iv) { return syncCrypto('aesEncrypt', [buffer, mode, key, iv]); },
        rsaEncrypt: function (buffer, key) { return syncCrypto('rsaEncrypt', [buffer, key]); },
        randomBytes: function (size) { return syncCrypto('randomBytes', [size]); }
      },
      buffer: {
        from: function () { return syncBuffer('from', Array.prototype.slice.call(arguments)); },
        bufToString: function (buffer, format) { return syncBuffer('bufToString', [buffer, format]); }
      },
      zlib: {
        inflate: function (data) {
          return new Promise(function (resolve, reject) {
            requestJson('/lx/zlib', { op: 'inflate', args: [data] }, function (result) {
              if (result && result.ok) { resolve(decodeResult(result.result)); } else { reject(new Error((result && result.error) || 'ZLIB_FAILED')); }
            });
          });
        },
        deflate: function (data) {
          return new Promise(function (resolve, reject) {
            requestJson('/lx/zlib', { op: 'deflate', args: [data] }, function (result) {
              if (result && result.ok) { resolve(decodeResult(result.result)); } else { reject(new Error((result && result.error) || 'ZLIB_FAILED')); }
            });
          });
        }
      }
    }
  };

  window.lx = lx;
  window.Buffer = Buffer;

  function reportFatal(error) {
    var message = String((error && (error.stack || error.message)) || error || 'INIT_FAILED').replace(/^Uncaught\s+(?:Error:\s*)?/, '').slice(0, 1024);
    request('POST', '/lx/runtime/error', { error: message }, function () {}, function () {}, 5000);
  }
  window.addEventListener('error', function (event) { reportFatal(event.error || event.message); });
  window.addEventListener('unhandledrejection', function (event) { reportFatal(event.reason); });

  function dispatchRequest(requestKey, data) {
    function reply(payload) { requestJson('/lx/runtime/action', { request_key: requestKey, result: payload.result, error: payload.error }, function () {}); }
    var handler = HANDLERS[0];
    if (!handler) { reply({ error: 'No request handler' }); return; }
    var result;
    try { result = handler(data); } catch (error) { reply({ error: String((error && error.message) || error) }); return; }
    Promise.resolve(result).then(function (value) { reply({ result: value }); }, function (error) { reply({ error: String((error && error.message) || error) }); });
  }
  function poll() {
    request('POST', '/lx/runtime/poll', {}, function (payload) {
      if (!payload) { setTimeout(poll, 0); return; }
      if (payload.stopped) { return; }
      if (payload.request_key) { dispatchRequest(payload.request_key, payload.data); }
      setTimeout(poll, 0);
    }, function () { setTimeout(poll, 500); }, 0);
  }
  function boot() {
    var xhr = new XMLHttpRequest();
    xhr.open('GET', endpoint('/lx/bootstrap'), true);
    xhr.onload = function () {
      var payload = null;
      try { payload = JSON.parse(xhr.responseText); } catch (error) { payload = null; }
      if (xhr.status !== 200 || !payload) { reportFatal((payload && payload.error) || 'SCRIPT_LOAD_FAILED'); return; }
      lx.currentScriptInfo = payload.script_info;
      try { (0, eval)(payload.script); } catch (error) { reportFatal(error); return; }
      setTimeout(poll, 0);
    };
    xhr.onerror = function () { reportFatal('HOST_UNREACHABLE'); };
    xhr.send();
  }
  window.__MINERADIO_HOST_START__ = function () {};
  boot();
})();
</script>
</body></html>"##;

// ---------------------------------------------------------------------------
// 同步宿主通道的纯函数：字节编码 / md5 / aes（与 Node Buffer、crypto-js 对齐）
// ---------------------------------------------------------------------------

fn b64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0] as u32;
        let b = chunk.get(1).copied().unwrap_or(0) as u32;
        let c = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (a << 16) | (b << 8) | c;
        out.push(TABLE[((triple >> 18) & 63) as usize] as char);
        out.push(TABLE[((triple >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64_value(text: &str) -> Vec<u8> {
    let mut table = [255u8; 256];
    for (index, byte) in b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
        .iter()
        .enumerate()
    {
        if *byte != b'=' {
            table[*byte as usize] = index as u8;
        }
    }
    let mut out: Vec<u8> = Vec::with_capacity(text.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = table[byte as usize];
        if value == 255 {
            continue;
        }
        acc = (acc << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 15) as usize] as char);
    }
    out
}

fn hex_to_bytes(text: &str) -> Vec<u8> {
    let clean: Vec<u8> = text
        .bytes()
        .filter(|byte| byte.is_ascii_hexdigit())
        .collect();
    let mut out = Vec::with_capacity(clean.len() / 2);
    for pair in clean.chunks(2) {
        if pair.len() == 1 {
            out.push((hex_digit(pair[0]) << 4) as u8);
            continue;
        }
        out.push(((hex_digit(pair[0]) << 4) | hex_digit(pair[1])) as u8);
    }
    out
}

fn hex_digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

fn encode_bytes(bytes: &[u8], format: &str) -> String {
    match format.to_ascii_lowercase().as_str() {
        "base64" => b64_encode(bytes),
        "hex" => bytes_to_hex(bytes),
        "binary" | "latin1" | "ascii" => bytes.iter().map(|byte| *byte as char).collect(),
        _ => String::from_utf8_lossy(bytes).to_string(),
    }
}

fn decode_bytes(text: &str, format: &str) -> Vec<u8> {
    match format.to_ascii_lowercase().as_str() {
        "base64" => base64_value(text),
        "hex" => hex_to_bytes(text),
        "binary" | "latin1" | "ascii" => text.chars().map(|ch| (ch as u32 & 0xff) as u8).collect(),
        _ => text.as_bytes().to_vec(),
    }
}

fn md5_bytes(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_le_bytes());
    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;
    for block in message.chunks(64) {
        let words: Vec<u32> = (0..16)
            .map(|index| {
                u32::from_le_bytes([
                    block[index * 4],
                    block[index * 4 + 1],
                    block[index * 4 + 2],
                    block[index * 4 + 3],
                ])
            })
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for index in 0..64 {
            let (f, g) = match index / 16 {
                0 => ((b & c) | (!b & d), index),
                1 => ((d & b) | (!d & c), (5 * index + 1) % 16),
                2 => (b ^ c ^ d, (3 * index + 5) % 16),
                _ => (c ^ (b | !d), (7 * index) % 16),
            };
            let next_d = d;
            d = c;
            c = b;
            let temp = a
                .wrapping_add(f)
                .wrapping_add(K[index])
                .wrapping_add(words[g]);
            b = b.wrapping_add(temp.rotate_left(S[index]));
            a = next_d;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut digest = [0u8; 16];
    for (index, value) in [a0, b0, c0, d0].iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    digest
}

fn aes_sbox() -> &'static [u8; 256] {
    static SBOX: [u8; 256] = [
        0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab,
        0x76, 0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4,
        0x72, 0xc0, 0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71,
        0xd8, 0x31, 0x15, 0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2,
        0xeb, 0x27, 0xb2, 0x75, 0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6,
        0xb3, 0x29, 0xe3, 0x2f, 0x84, 0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb,
        0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf, 0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45,
        0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8, 0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5,
        0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2, 0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44,
        0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73, 0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a,
        0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb, 0xe0, 0x32, 0x3a, 0x0a, 0x49,
        0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79, 0xe7, 0xc8, 0x37, 0x6d,
        0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08, 0xba, 0x78, 0x25,
        0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a, 0x70, 0x3e,
        0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e, 0xe1,
        0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
        0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb,
        0x16,
    ];
    &SBOX
}

fn aes_round_keys(key: &[u8]) -> Result<Vec<[u8; 16]>, String> {
    let nk = key.len() / 4;
    if key.len() % 4 != 0 || !(4..=8).contains(&nk) {
        return Err("CRYPTO_FAILED: Invalid AES key length".to_string());
    }
    let rounds = nk + 6;
    let total_words = 4 * (rounds + 1);
    let mut words: Vec<[u8; 4]> = key
        .chunks(4)
        .map(|chunk| [chunk[0], chunk[1], chunk[2], chunk[3]])
        .collect();
    let mut rcon = 1u8;
    while words.len() < total_words {
        let mut temp = words[words.len() - 1];
        if words.len() % nk == 0 {
            temp = [
                aes_sbox()[temp[1] as usize] ^ rcon,
                aes_sbox()[temp[2] as usize],
                aes_sbox()[temp[3] as usize],
                aes_sbox()[temp[0] as usize],
            ];
            rcon = if rcon & 0x80 != 0 {
                (rcon << 1) ^ 0x1b
            } else {
                rcon << 1
            };
        } else if nk > 6 && words.len() % nk == 4 {
            temp = [
                aes_sbox()[temp[0] as usize],
                aes_sbox()[temp[1] as usize],
                aes_sbox()[temp[2] as usize],
                aes_sbox()[temp[3] as usize],
            ];
        }
        let last = words[words.len() - nk];
        words.push([
            last[0] ^ temp[0],
            last[1] ^ temp[1],
            last[2] ^ temp[2],
            last[3] ^ temp[3],
        ]);
    }
    Ok(words
        .chunks(4)
        .map(|chunk| {
            let mut round = [0u8; 16];
            for (index, word) in chunk.iter().enumerate() {
                round[index * 4..index * 4 + 4].copy_from_slice(word);
            }
            round
        })
        .collect())
}

fn aes_xor(a: &[u8; 16], b: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for index in 0..16 {
        out[index] = a[index] ^ b[index];
    }
    out
}

fn aes_shift_rows(state: &mut [u8; 16], inverse: bool) {
    let mut copy = *state;
    for row in 0..4 {
        for column in 0..4 {
            let source = if inverse {
                (column + 4 - row) % 4
            } else {
                (column + row) % 4
            };
            copy[row + 4 * column] = state[row + 4 * source];
        }
    }
    *state = copy;
}

fn aes_mix_columns(state: &mut [u8; 16], inverse: bool) {
    for column in 0..4 {
        let offset = 4 * column;
        let a = [
            state[offset],
            state[offset + 1],
            state[offset + 2],
            state[offset + 3],
        ];
        let mix = |index: usize| -> u8 {
            if !inverse {
                let b = (index + 1) % 4;
                let c = (index + 2) % 4;
                let d = (index + 3) % 4;
                aes_xtime(a[index]) ^ (a[b] ^ aes_xtime(a[b])) ^ a[c] ^ a[d]
            } else {
                let b = (index + 1) % 4;
                let c = (index + 2) % 4;
                let d = (index + 3) % 4;
                let x = |value: u8| {
                    if value & 0x80 != 0 {
                        (value << 1) ^ 0x1b
                    } else {
                        value << 1
                    }
                };
                let mul = |value: u8, factor: u8| -> u8 {
                    let mut result = 0u8;
                    let mut base = value;
                    let mut index = 0;
                    while index < 8 {
                        if factor & (1 << index) != 0 {
                            result ^= base;
                        }
                        base = x(base);
                        index += 1;
                    }
                    result
                };
                mul(a[index], 14) ^ mul(a[b], 11) ^ mul(a[c], 13) ^ mul(a[d], 9)
            }
        };
        let mixed = [mix(0), mix(1), mix(2), mix(3)];
        state[offset..offset + 4].copy_from_slice(&mixed);
    }
}

fn aes_xtime(value: u8) -> u8 {
    if value & 0x80 != 0 {
        (value << 1) ^ 0x1b
    } else {
        value << 1
    }
}

fn aes_encrypt_block(block: &[u8; 16], round_keys: &[[u8; 16]]) -> [u8; 16] {
    let rounds = round_keys.len() - 1;
    let mut state = aes_xor(block, &round_keys[0]);
    for round in 1..=rounds {
        for byte in state.iter_mut() {
            *byte = aes_sbox()[*byte as usize];
        }
        aes_shift_rows(&mut state, false);
        if round != rounds {
            aes_mix_columns(&mut state, false);
        }
        state = aes_xor(&state, &round_keys[round]);
    }
    state
}

fn aes_cipher(mode: &str, data: &[u8], key: &[u8], iv: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let lower = mode.to_ascii_lowercase();
    let key_len = if lower.contains("128") {
        16
    } else if lower.contains("192") {
        24
    } else if lower.contains("256") {
        32
    } else {
        return Err("CRYPTO_FAILED: Unsupported AES mode".to_string());
    };
    if key.len() != key_len {
        return Err("CRYPTO_FAILED: Invalid AES key length".to_string());
    }
    let round_keys = aes_round_keys(key)?;
    let mut padded = data.to_vec();
    let remainder = padded.len() % 16;
    let pad = 16 - remainder;
    padded.extend(std::iter::repeat_n(pad as u8, pad));
    if lower.contains("ecb") {
        let mut out = Vec::with_capacity(padded.len());
        for block in padded.chunks(16) {
            let mut buffer = [0u8; 16];
            buffer.copy_from_slice(block);
            out.extend_from_slice(&aes_encrypt_block(&buffer, &round_keys));
        }
        return Ok(out);
    }
    if lower.contains("cbc") {
        let iv = iv.ok_or_else(|| "CRYPTO_FAILED: Invalid AES iv".to_string())?;
        if iv.len() != 16 {
            return Err("CRYPTO_FAILED: Invalid AES iv".to_string());
        }
        let mut previous = [0u8; 16];
        previous.copy_from_slice(iv);
        let mut out = Vec::with_capacity(padded.len());
        for block in padded.chunks(16) {
            let mut buffer = [0u8; 16];
            buffer.copy_from_slice(block);
            let mixed = aes_xor(&buffer, &previous);
            previous = aes_encrypt_block(&mixed, &round_keys);
            out.extend_from_slice(&previous);
        }
        return Ok(out);
    }
    Err("CRYPTO_FAILED: Unsupported AES mode".to_string())
}

// ---------------------------------------------------------------------------
// 同步宿主通道：HTTP / crypto / buffer / zlib
// ---------------------------------------------------------------------------

struct HttpRequest {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn http_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("mineradio custom-source http runtime")
    })
}

fn value_bytes(value: &Value) -> Vec<u8> {
    match value {
        Value::String(text) => text.clone().into_bytes(),
        Value::Array(items) => items
            .iter()
            .map(|item| item.as_u64().unwrap_or(0) as u8)
            .collect(),
        Value::Object(map) => {
            if let Some(data) = map.get("data") {
                return value_bytes(data);
            }
            let mut keys: Vec<usize> = map
                .keys()
                .filter_map(|key| key.parse::<usize>().ok())
                .collect();
            keys.sort_unstable();
            keys.into_iter()
                .map(|key| {
                    map.get(&key.to_string())
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u8
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

fn value_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(other) => String::from_utf8_lossy(&value_bytes(other)).to_string(),
        None => String::new(),
    }
}

fn buf_result(bytes: &[u8]) -> Value {
    json!({ "k": "buf", "v": b64_encode(bytes) })
}
fn string_result(text: String) -> Value {
    json!({ "k": "str", "v": text })
}

fn crypto_operation(operation: &str, args: &Value) -> Result<Value, String> {
    let list: Vec<Value> = args.as_array().cloned().unwrap_or_default();
    match operation {
        "md5" => {
            let digest = md5_bytes(value_text(list.first()).as_bytes());
            Ok(string_result(bytes_to_hex(&digest)))
        }
        "aesEncrypt" => {
            let mode = value_text(list.get(1));
            let data = value_bytes(list.first().unwrap_or(&Value::Null));
            let key = value_bytes(list.get(2).unwrap_or(&Value::Null));
            let iv = list
                .get(3)
                .map(value_bytes)
                .filter(|bytes| !bytes.is_empty());
            let output = aes_cipher(&mode, &data, &key, iv.as_deref())?;
            Ok(buf_result(&output))
        }
        "rsaEncrypt" => {
            Err("CRYPTO_FAILED: rsaEncrypt 在 Tauri 宿主不可用（未引入 RSA 后端）".to_string())
        }
        "randomBytes" => {
            let size = list.first().and_then(Value::as_f64).unwrap_or(-1.0);
            if size < 0.0 || size.fract() != 0.0 || size > 65536.0 {
                return Err("CRYPTO_FAILED: Invalid random byte count".to_string());
            }
            let mut buffer = vec![0u8; size as usize];
            getrandom::fill(&mut buffer).map_err(|error| format!("CRYPTO_FAILED: {error}"))?;
            Ok(buf_result(&buffer))
        }
        _ => Err("CRYPTO_FAILED: Unsupported operation".to_string()),
    }
}

fn buffer_operation(operation: &str, args: &Value) -> Result<Value, String> {
    let list: Vec<Value> = args.as_array().cloned().unwrap_or_default();
    match operation {
        "from" => match list.first() {
            Some(Value::String(text)) => {
                let format = list.get(1).and_then(Value::as_str).unwrap_or("utf8");
                Ok(buf_result(&decode_bytes(text, format)))
            }
            Some(Value::Null) | None => Ok(buf_result(&[])),
            Some(other) => Ok(buf_result(&value_bytes(other))),
        },
        "bufToString" => {
            let bytes = value_bytes(list.first().unwrap_or(&Value::Null));
            let format = list.get(1).and_then(Value::as_str).unwrap_or("utf8");
            Ok(string_result(encode_bytes(&bytes, format)))
        }
        _ => Err("BUFFER_FAILED: Unsupported operation".to_string()),
    }
}

fn zlib_operation(operation: &str, _args: &Value) -> Result<Value, String> {
    match operation {
        "inflate" | "deflate" => Err(format!(
            "ZLIB_FAILED: zlib.{operation} 在 Tauri 宿主不可用（本批次无压缩后端依赖）"
        )),
        _ => Err("ZLIB_FAILED: Unsupported operation".to_string()),
    }
}

fn normalize_request_url(url_value: &Value, _options: &Value) -> Result<String, String> {
    let Some(text) = url_value.as_str().map(str::to_string) else {
        return Err("HTTP_FAILED: Invalid URL".to_string());
    };
    if text.is_empty() || text != text.trim() || text.chars().count() > 2048 {
        return Err("HTTP_FAILED: Invalid URL".to_string());
    }
    if text.chars().any(|ch| ch.is_control()) {
        return Err("HTTP_FAILED: Invalid URL".to_string());
    }
    let parsed = url::Url::parse(&text).map_err(|_| "HTTP_FAILED: Invalid URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("HTTP_FAILED: Invalid URL".to_string());
    }
    Ok(parsed.to_string())
}

fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn form_pairs(value: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Value::Object(map) = value {
        for (key, item) in map {
            match item {
                Value::Array(items) => {
                    for entry in items {
                        out.push((key.clone(), value_text(Some(entry))));
                    }
                }
                Value::Null => {}
                other => out.push((key.clone(), value_text(Some(other)))),
            }
        }
    }
    out
}

fn multipart_body(value: &Value, boundary: &str) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    for (key, entry) in form_pairs(value) {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{entry}\r\n"
            )
            .as_bytes(),
        );
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

fn parse_http_body(body: &[u8], content_type: &str) -> Value {
    let text = String::from_utf8_lossy(body).to_string();
    if content_type.to_ascii_lowercase().contains("json")
        || text.trim_start().starts_with(['{', '['])
    {
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            return value;
        }
    }
    Value::String(text)
}

async fn lx_http(url_value: &str, options: &Value) -> Result<Value, String> {
    let url = normalize_request_url(&json!(url_value), options)?;
    let method = options
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let timeout_ms = options
        .get("timeout")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(1.0, 60_000.0) as u64)
        .unwrap_or(60_000);
    let mut request = mineradio_http::Request::get()
        .method(method)
        .timeout(Duration::from_millis(timeout_ms));
    let mut headers: Vec<(String, String)> = Vec::new();
    if let Some(Value::Object(map)) = options.get("headers") {
        for (key, value) in map {
            headers.push((key.clone(), value_text(Some(value))));
        }
    }
    let mut request_url = url;
    let mut body: Option<Vec<u8>> = None;
    if let Some(form) = options.get("form") {
        let pairs = form_pairs(form);
        body = Some(
            pairs
                .iter()
                .map(|(key, value)| format!("{}={}", url_encode(key), url_encode(value)))
                .collect::<Vec<_>>()
                .join("&")
                .into_bytes(),
        );
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        {
            headers.push((
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ));
        }
    } else if let Some(form_data) = options.get("formData") {
        let boundary = format!("----MineradioBoundary{}", random_hex(8));
        body = Some(multipart_body(form_data, &boundary));
        headers.push((
            "content-type".to_string(),
            format!("multipart/form-data; boundary={boundary}"),
        ));
    } else if let Some(raw) = options.get("body") {
        body = Some(value_bytes(raw));
    }
    if let Some(query) = options.get("query") {
        let pairs = form_pairs(query);
        if !pairs.is_empty() {
            let suffix = pairs
                .iter()
                .map(|(key, value)| format!("{}={}", url_encode(key), url_encode(value)))
                .collect::<Vec<_>>()
                .join("&");
            request_url.push(if request_url.contains('?') { '&' } else { '?' });
            request_url.push_str(&suffix);
        }
    }
    for (name, value) in headers {
        request = request.header(name, value);
    }
    if let Some(body) = body {
        request = request.body(body);
    }
    let client = mineradio_http::HttpClient::new()
        .map_err(|error| format!("HTTP_FAILED: {}", error.message()))?;
    let response = client
        .request_bytes(&request_url, &request)
        .await
        .map_err(|error| format!("HTTP_FAILED: {}", error.message()))?;
    if response.body.len() > MAX_HTTP_BODY_BYTES {
        return Err("HTTP_FAILED: Response too large".to_string());
    }
    let content_type = response.header("content-type").unwrap_or("").to_string();
    let mut header_map = Map::new();
    for (name, value) in &response.headers {
        header_map.insert(name.to_ascii_lowercase(), Value::String(value.clone()));
    }
    let parsed_body = parse_http_body(&response.body, &content_type);
    Ok(json!({
        "response": {
            "statusCode": response.status,
            "statusMessage": "",
            "headers": Value::Object(header_map),
            "bytes": response.body.len(),
            "raw": b64_encode(&response.body),
            "body": parsed_body.clone(),
        },
        "body": parsed_body,
    }))
}

// ---------------------------------------------------------------------------
// 文件：脚本选择框 + 拖入真实路径展开
// ---------------------------------------------------------------------------

const AUDIO_EXTENSIONS: [&str; 12] = [
    "mp3", "flac", "wav", "m4a", "aac", "ogg", "opus", "wma", "ape", "aiff", "aif", "mp4",
];

fn is_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|value| AUDIO_EXTENSIONS.contains(&value.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn is_script_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|value| value.eq_ignore_ascii_case("js"))
        .unwrap_or(false)
}

struct DropExpansion {
    paths: Vec<String>,
    directories: usize,
    skipped: Vec<Value>,
}

fn expand_drop_paths(inputs: &[String]) -> DropExpansion {
    let mut expansion = DropExpansion {
        paths: Vec::new(),
        directories: 0,
        skipped: Vec::new(),
    };
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for input in inputs {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        if path.is_file() {
            let key = path.to_string_lossy().to_string();
            if seen.insert(key.clone()) {
                expansion.paths.push(key);
            }
            continue;
        }
        if path.is_dir() {
            expansion.directories += 1;
            collect_audio_files(
                &path,
                0,
                &mut expansion.paths,
                &mut seen,
                &mut expansion.skipped,
            );
            continue;
        }
        expansion
            .skipped
            .push(json!({ "path": trimmed, "reason": "NOT_FOUND" }));
    }
    expansion
}

fn collect_audio_files(
    directory: &Path,
    depth: usize,
    out: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
    skipped: &mut Vec<Value>,
) {
    if depth > 6 || out.len() >= 5000 {
        return;
    }
    let Ok(entries) = fs::read_dir(directory) else {
        skipped.push(json!({ "path": directory.to_string_lossy(), "reason": "READ_FAILED" }));
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= 5000 {
            return;
        }
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect_audio_files(&path, depth + 1, out, seen, skipped);
        } else if kind.is_file() && is_audio_path(&path) {
            let key = path.to_string_lossy().to_string();
            if seen.insert(key.clone()) {
                out.push(key);
            }
        }
    }
}

fn read_script_file(path: &Path) -> Result<String, String> {
    if !is_script_path(path) {
        return Err("IMPORT_INVALID: 请选择 .js 音源脚本".to_string());
    }
    let metadata = fs::metadata(path).map_err(|error| format!("IMPORT_INVALID: {error}"))?;
    if metadata.len() > MAX_SCRIPT_BYTES {
        return Err("IMPORT_INVALID: 音源脚本不能超过 5 MB".to_string());
    }
    let bytes = fs::read(path).map_err(|error| format!("IMPORT_INVALID: {error}"))?;
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

type ScriptSelection = Result<Option<(PathBuf, String)>, String>;

fn choose_script_file(owner_raw: Option<usize>) -> ScriptSelection {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileDialog, IFileOpenDialog, IModalWindow, IShellItem, FOS_FILEMUSTEXIST,
        FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
    };
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let initialized =
            hr == windows::Win32::Foundation::S_OK || hr == windows::Win32::Foundation::S_FALSE;
        let changed_mode = hr == windows::Win32::Foundation::RPC_E_CHANGED_MODE;
        if !initialized && !changed_mode {
            return Err(format!(
                "CUSTOM_SOURCE_DIALOG_FAILED: CO_INIT_0x{:08X}",
                hr.0 as u32
            ));
        }
        let dialog: IFileOpenDialog = CoCreateInstance(
            &FileOpenDialog,
            None::<&windows::core::IUnknown>,
            CLSCTX_INPROC_SERVER,
        )
        .map_err(|error| format!("CUSTOM_SOURCE_DIALOG_FAILED: {}", error.message()))?;
        let file_dialog: &IFileDialog = (&dialog).into();
        file_dialog
            .SetTitle(&HSTRING::from("选择自定义音源脚本"))
            .ok();
        file_dialog
            .SetOptions(
                FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR,
            )
            .ok();
        let owner: HWND = owner_raw
            .map(|raw| HWND(raw as *mut core::ffi::c_void))
            .unwrap_or_default();
        let owner = if owner.is_invalid() {
            None
        } else {
            Some(owner)
        };
        let modal: &IModalWindow = (&dialog).into();
        if let Err(error) = modal.Show(owner) {
            if error.code().0 as u32 == 0x800704C7 {
                return Ok(None);
            }
            return Err(format!("CUSTOM_SOURCE_DIALOG_FAILED: {}", error.message()));
        }
        let item: IShellItem = dialog
            .GetResult()
            .map_err(|error| format!("CUSTOM_SOURCE_DIALOG_FAILED: {}", error.message()))?;
        let display = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|error| format!("CUSTOM_SOURCE_DIALOG_FAILED: {}", error.message()))?;
        let path = PathBuf::from(
            display
                .to_string()
                .map_err(|error| format!("CUSTOM_SOURCE_DIALOG_FAILED: {error}"))?,
        );
        CoTaskMemFree(Some(display.as_ptr() as *const core::ffi::c_void));
        if initialized {
            CoUninitialize();
        }
        let script = read_script_file(&path)?;
        Ok(Some((path, script)))
    }
}

// ---------------------------------------------------------------------------
// 隐藏窗口生命周期 + 宿主状态机
// ---------------------------------------------------------------------------

use tauri::webview::PageLoadEvent;

fn host_page_url(port: u16, runtime_id: &str) -> Result<url::Url, String> {
    url::Url::parse(&format!(
        "http://127.0.0.1:{port}{HOST_PAGE_PATH}?rt={}",
        url_encode(runtime_id)
    ))
    .map_err(|error| format!("CUSTOM_SOURCE_HOST_FAILED: {error}"))
}

fn main_frontend_port(app: &AppHandle) -> Option<u16> {
    app.get_webview_window("main")
        .and_then(|window| window.url().ok())
        .and_then(|url| url.port())
}

fn show_host_window(app: &AppHandle, runtime_id: &str) -> Result<(), String> {
    let port = engine().loopback_port()?;
    let url = host_page_url(port, runtime_id)?;
    if let Some(window) = app.get_webview_window(HOST_LABEL) {
        window
            .navigate(url)
            .map_err(|error| format!("CUSTOM_SOURCE_HOST_FAILED: {error}"))?;
        return Ok(());
    }
    let shim = match main_frontend_port(app) {
        Some(port) => crate::bridge::shim_for(port, &crate::sysinfo::system_release()),
        None => String::new(),
    };
    let builder = WebviewWindowBuilder::new(app, HOST_LABEL, WebviewUrl::External(url))
        .title("custom-source-host")
        .visible(false)
        .inner_size(480.0, 320.0)
        .skip_taskbar(true)
        .focused(false)
        .initialization_script(&shim)
        .on_page_load(|window, payload| {
            if matches!(payload.event(), PageLoadEvent::Finished) {
                let _ = window
                    .eval("window.__MINERADIO_HOST_START__ && window.__MINERADIO_HOST_START__();");
            }
        });
    builder
        .build()
        .map(|_| ())
        .map_err(|error| format!("CUSTOM_SOURCE_HOST_FAILED: {error}"))
}

fn new_runtime(
    id: String,
    source_id: &str,
    script: &str,
    script_info: &Value,
    allow_alert: bool,
) -> Runtime {
    Runtime {
        id,
        source_id: source_id.to_string(),
        script: script.to_string(),
        script_info: script_info.clone(),
        sources: json!({}),
        init_tx: None,
        init_done: false,
        alert_used: false,
        allow_alert,
        pending_alert: None,
        queue: VecDeque::new(),
        actions: BTreeMap::new(),
    }
}

fn fail_runtime(runtime: &mut Runtime, message: &str) {
    if let Some(sender) = runtime.init_tx.take() {
        let _ = sender.send(Err(message.to_string()));
    }
    for (_, pending) in std::mem::take(&mut runtime.actions) {
        let _ = pending.sender.send(Err(message.to_string()));
    }
    runtime.queue.clear();
}

fn wait_runtime_init(
    receiver: mpsc::Receiver<Result<Value, String>>,
    timeout: Duration,
) -> Result<Value, String> {
    match receiver.recv_timeout(timeout) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err("INIT_TIMEOUT: Script did not initialize".to_string())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err("INIT_FAILED: Runtime channel closed".to_string())
        }
    }
}

impl Engine {
    fn runtime_info(&self) -> Option<(String, String, Value)> {
        let state = self.lock();
        state.runtime.as_ref().map(|runtime| {
            (
                runtime.id.clone(),
                runtime.source_id.clone(),
                runtime.sources.clone(),
            )
        })
    }
}

async fn start_runtime(
    app: &AppHandle,
    source_id: &str,
    script_info: &Value,
    script: &str,
    allow_alert: bool,
) -> Result<Value, String> {
    engine().loopback_port()?;
    let runtime_id = format!("rt_{}", random_hex(8));
    let (sender, receiver) = mpsc::channel::<Result<Value, String>>();
    {
        let engine = engine();
        let mut state = engine.lock();
        if let Some(mut previous) = state.runtime.take() {
            fail_runtime(&mut previous, "Runtime stopped");
        }
        let mut runtime = new_runtime(
            runtime_id.clone(),
            source_id,
            script,
            script_info,
            allow_alert,
        );
        runtime.init_tx = Some(sender);
        state.runtime = Some(runtime);
        engine.cv.notify_all();
    }
    let app_for_window = app.clone();
    let runtime_for_window = runtime_id.clone();
    let shown = tauri::async_runtime::spawn_blocking(move || {
        show_host_window(&app_for_window, &runtime_for_window)
    })
    .await;
    if let Ok(Err(error)) = shown {
        stop_runtime(app, &runtime_id);
        return Err(error);
    }
    if shown.is_err() {
        stop_runtime(app, &runtime_id);
        return Err("CUSTOM_SOURCE_HOST_FAILED: window task failed".to_string());
    }
    let waited =
        tauri::async_runtime::spawn_blocking(move || wait_runtime_init(receiver, INIT_TIMEOUT))
            .await;
    match waited {
        Ok(Ok(payload)) => Ok(payload),
        Ok(Err(error)) => {
            stop_runtime(app, &runtime_id);
            Err(error)
        }
        Err(error) => {
            stop_runtime(app, &runtime_id);
            Err(format!("INIT_FAILED: {error}"))
        }
    }
}

fn stop_runtime(app: &AppHandle, runtime_id: &str) {
    {
        let engine = engine();
        let mut state = engine.lock();
        let matches = state
            .runtime
            .as_ref()
            .map(|runtime| runtime_id.is_empty() || runtime.id == runtime_id)
            .unwrap_or(false);
        if matches {
            if let Some(mut runtime) = state.runtime.take() {
                fail_runtime(&mut runtime, "Runtime stopped");
            }
            engine.cv.notify_all();
        }
    }
    let app = app.clone();
    let stopped_id = format!("stopped_{}", random_hex(6));
    let _ = tauri::async_runtime::spawn_blocking(move || {
        if let Some(window) = app.get_webview_window(HOST_LABEL) {
            if let Ok(port) = engine().loopback_port() {
                if let Ok(url) = host_page_url(port, &stopped_id) {
                    let _ = window.navigate(url);
                }
            }
        }
    });
}

fn bootstrap_response(runtime_id: &str) -> Result<Value, String> {
    let engine = engine();
    let state = engine.lock();
    let Some(runtime) = state.runtime.as_ref() else {
        return Err("RUNTIME_STOPPED: Runtime is not running".to_string());
    };
    if runtime.id != runtime_id {
        return Err("RUNTIME_STOPPED: Runtime is not running".to_string());
    }
    Ok(json!({
        "runtime_id": runtime.id,
        "script_info": runtime.script_info,
        "script": runtime.script,
        "sources": runtime.sources,
    }))
}

fn handle_inited(runtime_id: &str, value: &Value) -> Result<(), String> {
    let data = value.get("data").cloned().unwrap_or_else(|| json!({}));
    let payload = filter_init_payload(&data)?;
    let engine = engine();
    let mut state = engine.lock();
    let Some(runtime) = state.runtime.as_mut() else {
        return Err("RUNTIME_STOPPED: Runtime is not running".to_string());
    };
    if runtime.id != runtime_id {
        return Err("RUNTIME_STOPPED: Runtime is not running".to_string());
    }
    if runtime.init_done {
        return Err("INIT_FAILED: Script is already initialized".to_string());
    }
    runtime.init_done = true;
    runtime.sources = payload.get("sources").cloned().unwrap_or_else(|| json!({}));
    let sources = runtime.sources.clone();
    let open_dev_tools = payload
        .get("openDevTools")
        .cloned()
        .unwrap_or(Value::Bool(false));
    let pending_alert = runtime.pending_alert.take();
    if let Some(sender) = runtime.init_tx.take() {
        let _ = sender.send(Ok(
            json!({ "sources": sources, "openDevTools": open_dev_tools }),
        ));
    }
    if let Some(alert) = pending_alert {
        state.alert_out = Some(alert);
    }
    engine.cv.notify_all();
    Ok(())
}

fn handle_init_error(runtime_id: &str, message: &str) {
    let engine = engine();
    let mut state = engine.lock();
    if let Some(runtime) = state.runtime.as_mut() {
        if runtime.id != runtime_id {
            return;
        }
        runtime.init_done = true;
        let text = message.chars().take(1024).collect::<String>();
        if let Some(sender) = runtime.init_tx.take() {
            let _ = sender.send(Err(format!("INIT_FAILED: {text}")));
        }
    }
    engine.cv.notify_all();
}

fn handle_action_response(runtime_id: &str, value: &Value) -> Result<(), String> {
    let request_key = value
        .get("request_key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let engine = engine();
    let mut state = engine.lock();
    let Some(runtime) = state.runtime.as_mut() else {
        return Err("RUNTIME_STOPPED: Runtime is not running".to_string());
    };
    if runtime.id != runtime_id {
        return Err("RUNTIME_STOPPED: Runtime is not running".to_string());
    }
    let Some(pending) = runtime.actions.remove(&request_key) else {
        return Ok(());
    };
    let result = match value.get("error").and_then(Value::as_str) {
        Some(error) => Err(error.chars().take(1024).collect::<String>()),
        None => {
            validate_action_response(&pending.action, value.get("result").unwrap_or(&Value::Null))
                .map_err(|error| error)
        }
    };
    let _ = pending.sender.send(result);
    Ok(())
}

fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    const EXACT: [&str; 9] = [
        "cookie",
        "set-cookie",
        "authorization",
        "proxy-authorization",
        "auth",
        "authheader",
        "basicauth",
        "proxyauth",
        "authentication",
    ];
    if EXACT.contains(&lower.as_str()) {
        return true;
    }
    lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("pwd")
        || lower.contains("credential")
        || lower.contains("apikey")
        || lower.contains("api_key")
        || lower.contains("api-key")
}

fn redact_log(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, entry) in map {
                out.insert(
                    key.clone(),
                    if is_secret_key(key) {
                        Value::String("[REDACTED]".to_string())
                    } else {
                        redact_log(entry)
                    },
                );
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_log).collect()),
        other => other.clone(),
    }
}

fn normalize_update_url(value: Option<&Value>) -> Result<Option<String>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(text) = value.as_str() else {
        return Err("UPDATE_ALERT_FAILED: Invalid update URL".to_string());
    };
    if text.is_empty() {
        return Ok(None);
    }
    if text != text.trim() || text.chars().count() > 1024 {
        return Err("UPDATE_ALERT_FAILED: Invalid update URL".to_string());
    }
    let parsed =
        url::Url::parse(text).map_err(|_| "UPDATE_ALERT_FAILED: Invalid update URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("UPDATE_ALERT_FAILED: Invalid update URL".to_string());
    }
    Ok(Some(text.to_string()))
}

fn sanitize_update_alert(data: &Value) -> Result<Value, String> {
    if !data.is_object() {
        return Err("UPDATE_ALERT_FAILED: Invalid data".to_string());
    }
    let redacted = redact_log(data);
    let Some(log) = redacted.get("log").and_then(Value::as_str) else {
        return Err("UPDATE_ALERT_FAILED: Invalid data".to_string());
    };
    let update_url = normalize_update_url(data.get("updateUrl"))?;
    Ok(json!({ "log": log.chars().take(1024).collect::<String>(), "updateUrl": update_url }))
}

fn handle_update_alert(runtime_id: &str, value: &Value) -> Result<(), String> {
    let data = value.get("data").cloned().unwrap_or_else(|| json!({}));
    let engine = engine();
    let (source_id, allow_alert, deliver_now) = {
        let mut state = engine.lock();
        let Some(runtime) = state.runtime.as_mut() else {
            return Err("UPDATE_ALERT_FAILED: Runtime is not running".to_string());
        };
        if runtime.id != runtime_id {
            return Err("UPDATE_ALERT_FAILED: Runtime is not running".to_string());
        }
        if runtime.alert_used {
            return Err("UPDATE_ALERT_FAILED: Update alert already sent".to_string());
        }
        runtime.alert_used = true;
        (
            runtime.source_id.clone(),
            runtime.allow_alert,
            runtime.init_done,
        )
    };
    let alert = sanitize_update_alert(&data)?;
    if !allow_alert {
        return Ok(());
    }
    // Electron：manager 的 updateAlert 事件是 `{id, ...data}`，主进程 `sendCustomSourceStatus({updateAlert: payload})`，
    // 所以快照里是 `updateAlert.id/.log/.updateUrl` 平铺一层。
    let mut payload = alert;
    payload["id"] = json!(source_id);
    let mut state = engine.lock();
    if deliver_now {
        state.alert_out = Some(payload);
    } else if let Some(runtime) = state.runtime.as_mut() {
        runtime.pending_alert = Some(payload);
    }
    engine.cv.notify_all();
    Ok(())
}

async fn request_action(data: Value, action: String) -> Result<Value, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let request_key = {
        let engine = engine();
        let mut state = engine.lock();
        let Some(runtime) = state.runtime.as_mut() else {
            return Err("RUNTIME_STOPPED: Runtime is not running".to_string());
        };
        if !runtime.init_done {
            return Err("RUNTIME_STOPPED: Runtime is not initialized".to_string());
        }
        let request_key = format!("req_{}", random_hex(16));
        runtime
            .actions
            .insert(request_key.clone(), PendingAction { action, sender });
        runtime
            .queue
            .push_back(json!({ "request_key": request_key, "data": data }));
        request_key
    };
    engine().cv.notify_all();
    match tokio::time::timeout(ACTION_TIMEOUT, receiver).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("RUNTIME_STOPPED: Runtime is not running".to_string()),
        Err(_) => {
            let engine = engine();
            let mut state = engine.lock();
            if let Some(runtime) = state.runtime.as_mut() {
                runtime.actions.remove(&request_key);
            }
            Err("REQUEST_FAILED: Timed out".to_string())
        }
    }
}

async fn resolve_music_url(song: &Value, quality: &str) -> Result<Value, String> {
    let runtime = engine().runtime_info();
    let Some((_runtime_id, _source_id, sources)) = runtime else {
        return Ok(json!({ "active": false, "handled": false }));
    };
    let lx_song = match to_lx_music_info(song) {
        Ok(value) => value,
        Err(_) => {
            return Ok(
                json!({ "active": true, "handled": false, "reason": "source_unsupported", "lxSource": "" }),
            )
        }
    };
    let source = lx_song
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let declared = sources.get(&source);
    let actions = declared
        .and_then(|entry| entry.get("actions"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if declared.is_none() || !actions.iter().any(|item| item.as_str() == Some("musicUrl")) {
        return Ok(
            json!({ "active": true, "handled": false, "reason": "source_unsupported", "lxSource": source }),
        );
    }
    let supported: Vec<String> = declared
        .and_then(|entry| entry.get("qualitys"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let Some(lx_quality) = select_lx_quality(quality, &supported) else {
        return Ok(
            json!({ "active": true, "handled": true, "url": "", "reason": "quality_unsupported", "error": "QUALITY_UNSUPPORTED", "lxSource": source }),
        );
    };
    let data = json!({ "source": source, "action": "musicUrl", "info": { "type": lx_quality, "musicInfo": lx_song } });
    match request_action(data, "musicUrl".to_string()).await {
        Ok(url) => Ok(json!({
            "active": true,
            "handled": true,
            "provider": "lx-custom-source",
            "source": "lx-custom-source",
            "lxSource": source,
            "url": url,
            "level": quality_level(&lx_quality),
            "lxQuality": lx_quality,
        })),
        Err(error) => Ok(
            json!({ "active": true, "handled": true, "url": "", "reason": "request_failed", "error": error, "lxSource": source }),
        ),
    }
}

struct EngineResolver {
    app: AppHandle,
}

impl mineradio_server::CustomSourceResolver for EngineResolver {
    fn resolve<'a>(
        &'a self,
        request: mineradio_server::CustomSourceRequest<'a>,
    ) -> mineradio_server::ResolveFuture<'a> {
        let app = self.app.clone();
        let song = request.song;
        let quality = request.quality;
        Box::pin(async move {
            let _ = app;
            resolve_music_url(song, quality).await
        })
    }
}

/// 把自定义音源解析器接到 Rust 服务端（`/api/custom-source/resolve`）。
pub fn install_resolver(app: &AppHandle) {
    mineradio_server::set_custom_source_resolver(Some(Arc::new(EngineResolver {
        app: app.clone(),
    })));
}

async fn start_active(app: &AppHandle) -> Result<Value, String> {
    let base = store_base();
    let state = read_state(&base);
    let active_id = state
        .get("activeId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if active_id.is_empty() {
        return Ok(snapshot(None));
    }
    if engine()
        .runtime_info()
        .map(|(_, source_id, _)| source_id == active_id)
        .unwrap_or(false)
    {
        return Ok(snapshot(None));
    }
    let Some(item) = get_item(&base, &active_id) else {
        return Ok(snapshot(None));
    };
    let Ok(script) = read_script(&base, &active_id) else {
        return Ok(snapshot(None));
    };
    let allow_alert = item
        .get("allowUpdateAlert")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    match start_runtime(app, &active_id, &item, &script, allow_alert).await {
        Ok(payload) => {
            let sources = payload.get("sources").cloned().unwrap_or_else(|| json!({}));
            let _ = set_status(&base, &active_id, "ready", "", Some(sources));
            Ok(snapshot(None))
        }
        Err(error) => {
            let _ = set_status(&base, &active_id, "failed", &error, None);
            Ok(snapshot(Some(json!({ "error": error }))))
        }
    }
}

/// 启动时调用一次（幂等）：接上解析器，并尝试激活上次选中的自定义音源。
pub fn init_on_startup(app: &AppHandle) {
    install_resolver(app);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = start_active(&app).await;
    });
}

// ---------------------------------------------------------------------------
// 桥命令（preload 参数名/返回结构与 desktop/main.js 对齐）
// ---------------------------------------------------------------------------

fn merge_json(mut base: Value, extra: Value) -> Value {
    if let (Some(target), Some(source)) = (base.as_object_mut(), extra.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
    base
}

fn snapshot(extra: Option<Value>) -> Value {
    let base = store_base();
    let mut items = list_items(&base);
    let runtime = engine().runtime_info();
    let (active, active_id, sources) = match runtime {
        Some((_runtime_id, source_id, sources)) => (true, source_id, sources),
        None => (false, String::new(), json!({})),
    };
    if active {
        for item in items.iter_mut() {
            if item.get("id").and_then(Value::as_str) == Some(active_id.as_str()) {
                if let Some(object) = item.as_object_mut() {
                    object.insert("active".to_string(), Value::Bool(true));
                    object.insert("status".to_string(), Value::String("ready".to_string()));
                    object.insert("message".to_string(), Value::String(String::new()));
                    object.insert("sources".to_string(), sources.clone());
                }
            }
        }
    }
    let value =
        json!({ "items": items, "active": active, "activeId": active_id, "sources": sources });
    match extra {
        Some(extra) => merge_json(value, extra),
        None => value,
    }
}

fn guard_main(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("CUSTOM_SOURCE_UNAUTHORIZED: 自定义音源接口只允许主窗口调用".to_string())
    }
}

fn active_id_of(base: &Path) -> String {
    read_state(base)
        .get("activeId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

#[tauri::command]
pub async fn custom_source_list(window: tauri::WebviewWindow) -> Result<Value, String> {
    guard_main(&window)?;
    Ok(snapshot(None))
}

#[tauri::command]
pub async fn custom_source_snapshot(window: tauri::WebviewWindow) -> Result<Value, String> {
    guard_main(&window)?;
    let alert = engine().take_alert();
    let value = snapshot(None);
    Ok(match alert {
        // Electron 的 runtimeError 事件：sendCustomSourceStatus({error}) → 顶层 error 字段。
        Some(alert) if alert.get("error").is_some() => {
            merge_json(value, json!({ "error": alert["error"].clone() }))
        }
        // Electron 的 updateAlert 事件：sendCustomSourceStatus({updateAlert}) → 顶层 updateAlert 对象。
        Some(alert) => merge_json(value, json!({ "updateAlert": alert })),
        None => value,
    })
}

#[tauri::command]
pub async fn custom_source_import(window: tauri::WebviewWindow) -> Result<Value, String> {
    guard_main(&window)?;
    let app = window.app_handle().clone();
    let owner = window.hwnd().ok().map(|handle| handle.0 as usize);
    let selected = tauri::async_runtime::spawn_blocking(move || choose_script_file(owner))
        .await
        .map_err(|error| format!("IMPORT_INVALID: {error}"))??;
    let Some((path, script)) = selected else {
        return Ok(snapshot(Some(json!({ "canceled": true }))));
    };
    let info = parse_script_info(&script)?;
    let placeholder = format!("import_{}", now_ms());
    let candidate = merge_json(json!({ "id": placeholder, "allowUpdateAlert": true }), info);
    if let Err(error) = start_runtime(&app, &placeholder, &candidate, &script, true).await {
        stop_runtime(&app, &placeholder);
        return Err(error);
    }
    stop_runtime(&app, &placeholder);
    import_script_at(&store_base(), &path.to_string_lossy(), &script)?;
    Ok(snapshot(None))
}

#[tauri::command]
pub async fn custom_source_replace(
    window: tauri::WebviewWindow,
    id: String,
) -> Result<Value, String> {
    guard_main(&window)?;
    let app = window.app_handle().clone();
    let base = store_base();
    let id = String::from(id);
    let Some(item) = get_item(&base, &id) else {
        return Err("SOURCE_NOT_FOUND: 自定义音源不存在".to_string());
    };
    let owner = window.hwnd().ok().map(|handle| handle.0 as usize);
    let selected = tauri::async_runtime::spawn_blocking(move || choose_script_file(owner))
        .await
        .map_err(|error| format!("IMPORT_INVALID: {error}"))??;
    let Some((_path, script)) = selected else {
        return Ok(snapshot(Some(json!({ "canceled": true }))));
    };
    let info = parse_script_info(&script)?;
    let candidate = merge_json(item.clone(), info);
    let allow_alert = candidate
        .get("allowUpdateAlert")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if let Err(error) = start_runtime(&app, &id, &candidate, &script, allow_alert).await {
        stop_runtime(&app, &id);
        return Err(error);
    }
    if let Err(error) = replace_script_at(&base, &id, &script) {
        stop_runtime(&app, &id);
        return Err(error);
    }
    let active = active_id_of(&base) == id;
    if !active {
        stop_runtime(&app, &id);
    }
    Ok(snapshot(None))
}

#[tauri::command]
pub async fn custom_source_activate(
    window: tauri::WebviewWindow,
    id: String,
) -> Result<Value, String> {
    guard_main(&window)?;
    let app = window.app_handle().clone();
    let base = store_base();
    let id = String::from(id);
    let Some(item) = get_item(&base, &id) else {
        return Err("SOURCE_NOT_FOUND: 自定义音源不存在".to_string());
    };
    if engine()
        .runtime_info()
        .map(|(_, source_id, _)| source_id == id)
        .unwrap_or(false)
    {
        return Ok(snapshot(None));
    }
    let script = read_script(&base, &id)?;
    let allow_alert = item
        .get("allowUpdateAlert")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    match start_runtime(&app, &id, &item, &script, allow_alert).await {
        Ok(payload) => {
            if let Err(error) = set_active_id(&base, &id) {
                stop_runtime(&app, &id);
                return Err(error);
            }
            let sources = payload.get("sources").cloned().unwrap_or_else(|| json!({}));
            let _ = set_status(&base, &id, "ready", "", Some(sources));
            Ok(snapshot(None))
        }
        Err(error) => {
            let _ = set_status(&base, &id, "failed", &error, None);
            stop_runtime(&app, &id);
            Err(error)
        }
    }
}

#[tauri::command]
pub async fn custom_source_deactivate(window: tauri::WebviewWindow) -> Result<Value, String> {
    guard_main(&window)?;
    let app = window.app_handle().clone();
    let base = store_base();
    set_active_id(&base, "")?;
    stop_runtime(&app, "");
    Ok(snapshot(None))
}

#[tauri::command]
pub async fn custom_source_remove(
    window: tauri::WebviewWindow,
    id: String,
) -> Result<Value, String> {
    guard_main(&window)?;
    let app = window.app_handle().clone();
    let base = store_base();
    let id = String::from(id);
    if get_item(&base, &id).is_none() {
        return Err("SOURCE_NOT_FOUND: 自定义音源不存在".to_string());
    }
    let was_active = active_id_of(&base) == id
        || engine()
            .runtime_info()
            .map(|(_, source_id, _)| source_id == id)
            .unwrap_or(false);
    if was_active {
        stop_runtime(&app, &id);
        let _ = set_active_id(&base, "");
    }
    remove_item_at(&base, &id)?;
    Ok(snapshot(None))
}

#[tauri::command]
pub async fn custom_source_set_update_alert(
    window: tauri::WebviewWindow,
    id: String,
    enabled: bool,
) -> Result<Value, String> {
    guard_main(&window)?;
    let base = store_base();
    let id = String::from(id);
    set_allow_update_alert(&base, &id, enabled)?;
    {
        let engine = engine();
        let mut state = engine.lock();
        if let Some(runtime) = state.runtime.as_mut() {
            if runtime.source_id == id {
                runtime.allow_alert = enabled;
            }
        }
    }
    Ok(snapshot(None))
}

#[tauri::command]
pub async fn custom_source_expand_drop_paths(
    window: tauri::WebviewWindow,
    paths: Vec<String>,
) -> Result<Value, String> {
    guard_main(&window)?;
    let expansion = tauri::async_runtime::spawn_blocking(move || expand_drop_paths(&paths))
        .await
        .map_err(|error| format!("DROP_EXPAND_FAILED: {error}"))?;
    Ok(
        json!({ "paths": expansion.paths, "directories": expansion.directories, "skipped": expansion.skipped }),
    )
}

// ---------------------------------------------------------------------------
// 单测：纯逻辑（请求队列 / 超时 / 路径 / 协议 / 加解密）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_runtime() -> Runtime {
        new_runtime(
            "rt_test".to_string(),
            "user_api_1",
            "lx.on('request', () => '')",
            &json!({}),
            true,
        )
    }

    #[test]
    fn request_queue_fifo() {
        let mut runtime = sample_runtime();
        runtime.queue.push_back(json!({ "request_key": "a" }));
        runtime.queue.push_back(json!({ "request_key": "b" }));
        assert_eq!(runtime.queue.pop_front().unwrap()["request_key"], "a");
        assert_eq!(runtime.queue.pop_front().unwrap()["request_key"], "b");
        assert!(runtime.queue.pop_front().is_none());
    }

    #[test]
    fn wait_init_timeout_reports_init_timeout() {
        let (_sender, receiver) = mpsc::channel::<Result<Value, String>>();
        let error = wait_runtime_init(receiver, Duration::from_millis(20)).unwrap_err();
        assert!(error.starts_with("INIT_TIMEOUT"), "{error}");
    }

    #[test]
    fn parse_script_info_meta_and_truncation() {
        let script = "/*\n * @name 超长名字超长名字超长名字超长名字超长名字超长名字超长名字超长名字\n * @version 1.2.3\n * @author tester\n */\nlx.on('request', () => '')";
        let info = parse_script_info(script).unwrap();
        let name = info.get("name").and_then(Value::as_str).unwrap();
        assert_eq!(name.chars().count(), 24);
        assert!(name.ends_with("..."));
        assert_eq!(info.get("version").and_then(Value::as_str), Some("1.2.3"));
    }

    #[test]
    fn parse_script_info_requires_comment_block() {
        let error = parse_script_info("lx.on('request', () => '')").unwrap_err();
        assert_eq!(error, "IMPORT_INVALID: 无效的自定义源文件");
    }

    #[test]
    fn filter_init_payload_keeps_music_sources_only() {
        let payload = json!({ "openDevTools": true, "sources": {
            "kw": { "name": "酷我", "type": "music", "actions": ["musicUrl", "lyric"], "qualitys": ["128k", "flac"] },
            "bogus": { "name": "x", "type": "music", "actions": ["musicUrl"], "qualitys": [] },
            "video": { "name": "y", "type": "video", "actions": ["musicUrl"], "qualitys": [] }
        }});
        let filtered = filter_init_payload(&payload).unwrap();
        assert_eq!(
            filtered.get("openDevTools").and_then(Value::as_bool),
            Some(true)
        );
        let sources = filtered.get("sources").and_then(Value::as_object).unwrap();
        assert_eq!(sources.len(), 1);
        assert!(sources.contains_key("kw"));
        // 与 protocol.js 一致：kw/kg/tx/wy/mg 只保留 musicUrl，交集后 lyric 被裁掉。
        assert_eq!(sources["kw"]["actions"], json!(["musicUrl"]));
    }

    #[test]
    fn filter_init_payload_requires_sources() {
        let error = filter_init_payload(&json!({})).unwrap_err();
        assert_eq!(error, "INIT_FAILED: Missing init info");
    }

    #[test]
    fn select_quality_falls_back() {
        let supported = vec!["128k".to_string(), "320k".to_string()];
        assert_eq!(
            select_lx_quality("lossless", &supported),
            Some("320k".to_string())
        );
        assert_eq!(
            select_lx_quality("exhigh", &supported),
            Some("320k".to_string())
        );
        assert_eq!(
            select_lx_quality("standard", &supported),
            Some("128k".to_string())
        );
        assert_eq!(select_lx_quality("hires", &[]), None);
    }

    #[test]
    fn validate_music_url_requires_http() {
        assert!(validate_action_response("musicUrl", &json!("ftp://example.com/a.mp3")).is_err());
        assert!(validate_action_response("musicUrl", &json!("https://example.com/a.mp3")).is_ok());
        // JS 的 URL 解析会把路径里的空格 percent-encode 而不是报错，所以空格算合法；
        // 真正被拒的是首尾空白与控制字符。
        assert!(
            validate_action_response("musicUrl", &json!("https://example.com/a b.mp3")).is_ok()
        );
        assert!(
            validate_action_response("musicUrl", &json!(" https://example.com/a.mp3")).is_err()
        );
        assert!(
            validate_action_response("musicUrl", &json!("https://example.com/a\u{1}.mp3")).is_err()
        );
    }

    #[test]
    fn validate_lyric_shape() {
        assert!(validate_action_response("lyric", &json!("plain text")).is_err());
        assert!(validate_action_response("lyric", &json!({ "lyric": "[00:00]hi" })).is_ok());
    }

    #[test]
    fn music_info_maps_providers() {
        let song = json!({ "id": 42, "name": "歌名", "artist": "歌手", "provider": "netease", "duration": 240, "albumMid": "mid" });
        let info = to_lx_music_info(&song).unwrap();
        assert_eq!(info["source"], json!("wy"));
        assert_eq!(info["songmid"], json!("42"));
        let qq = json!({ "id": 7, "name": "q", "provider": "tx", "mid": "MID", "albumMid": "ALB" });
        assert_eq!(to_lx_music_info(&qq).unwrap()["source"], json!("tx"));
        assert!(to_lx_music_info(&json!({ "id": 1, "provider": "kugou" })).is_err());
    }

    #[test]
    fn normalize_url_rejects_garbage() {
        assert!(normalize_request_url(&json!("ftp://x/y"), &json!({})).is_err());
        assert!(normalize_request_url(&json!("https://example.com/a"), &json!({})).is_ok());
        assert!(normalize_request_url(&json!(" https://example.com"), &json!({})).is_err());
        assert!(normalize_request_url(&json!(12), &json!({})).is_err());
    }

    #[test]
    fn url_encode_escapes_query_values() {
        assert_eq!(url_encode("a b&c"), "a+b%26c");
        assert_eq!(url_encode("~-_.!*"), "~-_.%21%2A");
    }

    #[test]
    fn md5_matches_known_vectors() {
        assert_eq!(
            bytes_to_hex(&md5_bytes(b"")),
            "d41d8cd98f00b204e9800998ecf8427e"
        );
        assert_eq!(
            bytes_to_hex(&md5_bytes(b"abc")),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        let result = crypto_operation("md5", &json!(["abc"])).unwrap();
        assert_eq!(
            result,
            json!({ "k": "str", "v": "900150983cd24fb0d6963f7d28e17f72" })
        );
    }

    #[test]
    fn aes128_ecb_matches_nist_vector() {
        let key: Vec<u8> = (0u8..16).collect();
        let round_keys = aes_round_keys(&key).unwrap();
        let block: [u8; 16] = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        assert_eq!(
            bytes_to_hex(&aes_encrypt_block(&block, &round_keys)),
            "69c4e0d86a7b0430d8cdb78070b4c55a"
        );
        let cipher = aes_cipher("aes-128-ecb", b"0123456789abcdef", &key, None).unwrap();
        assert_eq!(cipher.len(), 32);
        let plain = aes_cipher("aes-128-ecb", b"0123456789abcdef", &key, None).unwrap();
        assert_eq!(bytes_to_hex(&plain), bytes_to_hex(&cipher));
    }

    #[test]
    fn base64_roundtrips() {
        let bytes = b"mineradio-custom-source";
        assert_eq!(base64_value(&b64_encode(bytes)), bytes.to_vec());
        assert_eq!(base64_value("aGVsbG8="), b"hello".to_vec());
    }

    #[test]
    fn buffer_operation_roundtrips_encodings() {
        let hex = buffer_operation("bufToString", &json!([{ "0": 104, "1": 105 }, "hex"])).unwrap();
        assert_eq!(hex, json!({ "k": "str", "v": "6869" }));
        let from = buffer_operation("from", &json!(["6869", "hex"])).unwrap();
        assert_eq!(from, json!({ "k": "buf", "v": "aGk=" }));
    }

    #[test]
    fn redaction_and_update_alert_validation() {
        let redacted = redact_log(
            &json!({ "log": "ok", "headers": { "Authorization": "Bearer x", "token": "y", "url": "https://e.com" } }),
        );
        assert_eq!(redacted["headers"]["Authorization"], json!("[REDACTED]"));
        assert_eq!(redacted["headers"]["token"], json!("[REDACTED]"));
        assert_eq!(redacted["headers"]["url"], json!("https://e.com"));
        assert!(sanitize_update_alert(&json!({ "log": 12 })).is_err());
        assert!(sanitize_update_alert(&json!({ "log": "x", "updateUrl": "file:///x" })).is_err());
        let ok = sanitize_update_alert(
            &json!({ "log": "x", "updateUrl": "https://example.com/new.js" }),
        )
        .unwrap();
        assert_eq!(ok["updateUrl"], json!("https://example.com/new.js"));
    }

    #[test]
    fn state_defaults_and_validation() {
        assert_eq!(default_state(), json!({ "activeId": "", "items": [] }));
        assert!(normalize_state(&json!({ "activeId": "x", "items": [] })).is_ok());
        assert!(normalize_state(&json!({ "activeId": "x", "items": [{}] })).is_err());
        assert!(normalize_state(&json!({ "activeId": "x", "items": [{ "id": "a/b" }] })).is_err());
    }

    #[test]
    fn expand_drop_paths_walks_directories() {
        let root = std::env::temp_dir().join(format!("mineradio-drop-{}", random_hex(6)));
        let nested = root.join("album");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("one.mp3"), b"x").unwrap();
        fs::write(nested.join("two.txt"), b"x").unwrap();
        fs::write(root.join("cover.jpg"), b"x").unwrap();
        fs::write(root.join("single.flac"), b"x").unwrap();
        let expansion = expand_drop_paths(&[root.to_string_lossy().to_string()]);
        assert_eq!(expansion.directories, 1);
        assert_eq!(expansion.paths.len(), 2);
        assert!(expansion.paths.iter().any(|path| path.ends_with("one.mp3")));
        assert!(expansion
            .paths
            .iter()
            .any(|path| path.ends_with("single.flac")));
        assert!(expansion.skipped.is_empty());
        let missing = expand_drop_paths(&[root.join("nope.mp3").to_string_lossy().to_string()]);
        assert_eq!(missing.skipped.len(), 1);
        let _ = fs::remove_dir_all(&root);
    }
}
