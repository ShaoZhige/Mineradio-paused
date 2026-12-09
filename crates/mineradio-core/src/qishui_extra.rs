//! 汽水剩余路由：搜索、推荐流、评论、歌词、播放地址与五个写操作。
//!
//! 对应 JS：`handleQishuiSearch`（`server/qishui-api.js:2498`）、
//! `handleQishuiPcSearch`（`:2450`）、`fetchQishuiWebFeedSongs`（`:2004`）、
//! `handleQishuiComments`（`:3024`）、`handleQishuiCreateComment`（`:3063`）、
//! `handleQishuiLyric`（`:3157`）、`handleQishuiSongUrl`（`:3584`）、
//! `handleQishuiCheckTracksLiked`（`:2865`）与五个写操作（`:2916` 起）。
//!
//! 数据面与 `qishui_library` 一致：Passport Web session 打 `api.qishui.com/luna/pc/*`，
//! 不需要 a_bogus。
//!
//! ## 有意收窄（与 JS 的偏差）
//!
//! - **token-only / public 分支**（没有 Web session 时的 OpenAPI token 搜索、公开 SEO 搜索）
//!   没有搬：`QISHUI_TOKEN_REQUIRED` 之外直接返回 `QISHUI_SEARCH_UNAVAILABLE`。这些分支要
//!   token 文件与公开 SEO 端点，等推荐刀再补。
//! - **`/luna/pc/track_v2` 不搬**：它要求官方汽水客户端产出的 `X-Helios/X-Medusa` 原生签名，
//!   本机没有可移植的签名实现。因此 `song/url` 与 `lyric` 只走公开的 SEO 通路
//!   （`beta-luna.douyin.com/luna/h5/seo_track` + `player_info`）。登录态的 track_v2 完整
//!   能力缺失属于已知边界，不是「假装完成」。
//! - JS 的搜索缓存按 value.pcSearchError 决定 TTL；这里统一 120 秒。

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use serde_json::{json, Map, Value};

use crate::js::{js_string, js_truthy};
use crate::qishui_library::{
    normalize_qishui_cookie, pc_app_params, pc_status_error, session_expired, url_with_params,
    web_headers, web_library, web_playlist_tracks, web_request_json, QishuiIoError,
    QishuiLibraryCache, QishuiLibraryIo, QishuiRequest, QISHUI_WEB_PC_API_BASE,
};
use crate::qishui_media::{
    cache_lyric, collection_ids, dedupe_songs, extract_comment_list, extract_lyrics,
    extract_media_list, extract_pc_search_items, map_comment, map_media_list, seo_playback_result,
    seo_vip_only_signal, DiscardLyrics,
};
use crate::qishui_stream::{best_stream_candidate, object_number, stream_from_object};

const QISHUI_SCOPE: &str = "luna.openapi.platform.play_core";
const QISHUI_SEO_TRACK_URL: &str = "https://beta-luna.douyin.com/luna/h5/seo_track";
const QISHUI_WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) SodaMusic/3.1.0 Chrome/136.0.7103.59 Electron/36.4.0-rs.22.release.main.1 TTElectron/36.4.0-rs.22.release.main.1 Safari/537.36";

// ---------------------------------------------------------------- 缓存

#[derive(Default)]
struct CacheInner {
    entries: HashMap<String, (Value, f64)>,
}

/// 搜索（120s）、推荐流（90s）、歌词（不失效）与写操作失效标记。
#[derive(Default)]
pub struct QishuiExtraCache {
    inner: Mutex<CacheInner>,
}

impl QishuiExtraCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn get(&self, key: &str, now_ms: f64) -> Option<Value> {
        let inner = self.inner.lock().ok()?;
        let (value, expires_at) = inner.entries.get(key)?;
        (now_ms < *expires_at).then(|| value.clone())
    }

    fn put(&self, key: &str, value: Value, now_ms: f64, ttl_ms: f64) {
        if let Ok(mut inner) = self.inner.lock() {
            inner
                .entries
                .insert(key.to_string(), (value, now_ms + ttl_ms));
        }
    }
}

// ---------------------------------------------------------------- 小工具

fn text(value: &Value) -> String {
    js_string(value).trim().to_string()
}

fn number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(0.0),
        Value::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Value::Null => 0.0,
        _ => f64::NAN,
    }
}

/// `Math.max(min, Math.min(max, Math.trunc(Number(v) || default)))`。
fn clamp_number(value: &Value, default: f64, min: f64, max: f64) -> f64 {
    let n = number(value);
    let n = if n.is_nan() || n == 0.0 { default } else { n };
    n.trunc().clamp(min, max)
}

fn fingerprint(cookie: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    cookie.hash(&mut hasher);
    hasher.finish().to_string()
}

fn join_errors(errors: &[String]) -> String {
    errors
        .iter()
        .filter(|item| !item.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("; ")
}

fn public_enabled() -> bool {
    std::env::var("QISHUI_PUBLIC_ENABLED")
        .map(|value| value != "0")
        .unwrap_or(true)
}

/// `qishuiUnavailable(message, category, extra)`。
pub fn unavailable(message: &str, category: &str, extra: &Value) -> Value {
    let message = if message.is_empty() { "" } else { message };
    let restriction = json!({
        "provider": "qishui",
        "category": category,
        "action": "switch_source",
        "message": message,
        "playbackMode": "recommend-match",
        "scope": QISHUI_SCOPE,
    });
    let mut out = Map::new();
    out.insert("provider".into(), json!("qishui"));
    out.insert("playbackMode".into(), json!("recommend-match"));
    out.insert("url".into(), json!(""));
    out.insert("playable".into(), json!(false));
    out.insert("trial".into(), json!(false));
    out.insert(
        "loggedIn".into(),
        json!(extra.get("loggedIn").is_some_and(js_truthy)),
    );
    out.insert("playbackKeyReady".into(), json!(false));
    out.insert("restriction".into(), restriction);
    out.insert("reason".into(), json!(category));
    out.insert("message".into(), json!(message));
    if let Some(extra) = extra.as_object() {
        for (key, value) in extra {
            if key != "loggedIn" {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(out)
}

/// `qishuiWriteEnabled(value)`。
fn write_enabled(value: &Value) -> bool {
    if matches!(value, Value::Bool(false)) || number(value) == 0.0 && value.is_number() {
        return false;
    }
    let text = text(value);
    !matches!(
        text.to_ascii_lowercase().as_str(),
        "false" | "0" | "off" | "no"
    )
}

// ---------------------------------------------------------------- 搜索

/// `handleQishuiPcSearch`：只走 PC Web session。
async fn pc_search<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie: &str,
    keywords: &str,
    limit: f64,
    offset: f64,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    if !crate::qishui_status::cookie_has_login(cookie) {
        return Err(QishuiIoError {
            message: "QISHUI_COOKIE_REQUIRED".into(),
            ..Default::default()
        });
    }
    let request_count = limit.clamp(1.0, 50.0);
    let params = pc_app_params(
        &[
            ("q", json!(keywords)),
            ("cursor", json!(format!("{offset}"))),
            ("count", json!(request_count)),
            ("search_method", json!("input")),
        ],
        now_ms,
    );
    let json = web_request_json(io, cookie, "/luna/pc/search/track", &params, 8500.0).await?;
    let raw_items = extract_pc_search_items(&json);
    let mut sink = DiscardLyrics;
    let songs = map_media_list(&raw_items, keywords, true, &mut sink, now_ms);
    let songs = take_array_prefix(&songs, limit);
    let data = if js_truthy(&json["data"]) {
        json["data"].clone()
    } else {
        json.clone()
    };
    let result_data = pick_object(&[
        data.get("search_result"),
        data.get("searchResult"),
        Some(&data),
    ]);
    let next_cursor = first_text(&[
        result_data.get("next_cursor"),
        result_data.get("nextCursor"),
        data.get("next_cursor"),
        data.get("nextCursor"),
    ]);
    let has_more_flag = result_data.get("has_more");
    let songs_len = songs.as_array().map(|items| items.len()).unwrap_or(0) as f64;
    let has_more = match has_more_flag {
        Some(flag) if !flag.is_null() => {
            *flag == Value::Bool(true) || text(flag) == "true" || number(flag) > 0.0
        }
        _ => !next_cursor.is_empty() || songs_len >= limit,
    };
    Ok(json!({
        "provider": "qishui",
        "configured": true,
        "loggedIn": true,
        "webSession": true,
        "source": "qishui-pc-search",
        "songs": songs,
        "rawCount": raw_items.as_array().map(|items| items.len()).unwrap_or(0),
        "offset": compact_number(offset),
        "limit": compact_number(limit),
        "nextOffset": compact_number(offset + songs_len),
        "nextCursor": next_cursor,
        "hasMore": has_more,
    }))
}

fn compact_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9e15 {
        return serde_json::json!(value as i64);
    }
    serde_json::json!(value)
}

fn take_array_prefix(value: &Value, limit: f64) -> Value {
    let items = value.as_array().cloned().unwrap_or_default();
    Value::Array(items.into_iter().take(limit.max(0.0) as usize).collect())
}

fn pick_object(candidates: &[Option<&Value>]) -> Value {
    for value in candidates.iter().flatten() {
        if value.is_object() || value.is_array() {
            return (*value).clone();
        }
    }
    Value::Object(Map::new())
}

fn first_text(candidates: &[Option<&Value>]) -> String {
    for value in candidates.iter().flatten() {
        let text = text(value);
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

/// `handleQishuiSearch`。
#[allow(clippy::too_many_arguments)]
pub async fn handle_search<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    status: &Value,
    keywords: &Value,
    limit: &Value,
    offset: &Value,
    cache: &QishuiExtraCache,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let keywords = text(keywords);
    let limit = clamp_number(limit, 8.0, 1.0, 18.0);
    let offset = clamp_number(offset, 0.0, 0.0, f64::MAX);
    let cookie = normalize_qishui_cookie(cookie_raw);
    let configured = status.get("configured").is_some_and(js_truthy);
    if keywords.is_empty() {
        return Ok(json!({
            "provider": "qishui",
            "songs": [],
            "configured": configured,
            "message": status.get("message").cloned().unwrap_or(Value::Null),
        }));
    }
    let web_session = status.get("webSession").is_some_and(js_truthy);
    let token_configured = status.get("tokenConfigured").is_some_and(js_truthy);
    if !web_session && !token_configured && !public_enabled() {
        return Ok(json!({
            "provider": "qishui",
            "configured": false,
            "songs": [],
            "error": "QISHUI_TOKEN_REQUIRED",
            "reason": "missing_access_token",
            "message": status.get("message").cloned().unwrap_or(Value::Null),
        }));
    }
    let cache_key = format!(
        "search|{}|{}|{}|{}",
        keywords.to_ascii_lowercase(),
        limit,
        offset,
        if web_session {
            fingerprint(&cookie)
        } else {
            "token".to_string()
        }
    );
    if let Some(hit) = cache.get(&cache_key, now_ms) {
        return Ok(hit);
    }
    let mut pc_search_error = String::new();
    if web_session {
        match pc_search(io, &cookie, &keywords, limit, offset, now_ms).await {
            Ok(hit) => {
                cache.put(&cache_key, hit.clone(), now_ms, 120.0 * 1000.0);
                return Ok(hit);
            }
            Err(error) => {
                if session_expired(&error) {
                    return Err(error);
                }
                pc_search_error = error.message;
            }
        }
    }
    if !token_configured || offset > 0.0 {
        if !public_enabled() {
            return Err(QishuiIoError {
                message: if pc_search_error.is_empty() {
                    "QISHUI_SEARCH_UNAVAILABLE".into()
                } else {
                    pc_search_error
                },
                code: Some("QISHUI_SEARCH_UNAVAILABLE".into()),
                ..Default::default()
            });
        }
        // public 分支未移植（需要公开 SEO 搜索端点）。
        return Err(QishuiIoError {
            message: "QISHUI_SEARCH_UNAVAILABLE".into(),
            code: Some("QISHUI_SEARCH_UNAVAILABLE".into()),
            ..Default::default()
        });
    }
    // token-only 分支未移植。
    Ok(json!({
        "provider": "qishui",
        "configured": false,
        "songs": [],
        "error": "QISHUI_TOKEN_REQUIRED",
        "reason": "missing_access_token",
        "message": status.get("message").cloned().unwrap_or(Value::Null),
    }))
}

// ---------------------------------------------------------------- 推荐流

async fn web_feed_candidates<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie: &str,
    limit: f64,
    now_ms: f64,
    errors: &mut Vec<String>,
) -> Option<Value> {
    let _ = now_ms;
    let candidates = ["/luna/feed/song-tab", "/luna/pc/feed/song-tab"];
    for path in candidates {
        let params = web_api_params(&[
            ("cursor", json!(0)),
            ("cnt", json!(limit)),
            ("count", json!(limit)),
        ]);
        match web_api_request(io, cookie, path, &params, 8000.0).await {
            Ok(json) => {
                let raw_items = extract_media_list(&json);
                let mut sink = DiscardLyrics;
                let songs = map_media_list(&raw_items, "web-feed", true, &mut sink, now_ms);
                let songs = take_array_prefix(&songs, limit);
                if songs
                    .as_array()
                    .map(|items| !items.is_empty())
                    .unwrap_or(false)
                {
                    return Some(json!({
                        "provider": "qishui",
                        "configured": true,
                        "webSession": true,
                        "songs": songs,
                        "rawCount": raw_items.as_array().map(|items| items.len()).unwrap_or(0),
                    }));
                }
            }
            Err(error) => errors.push(error.message),
        }
    }
    None
}

fn web_api_params(extra: &[(&str, Value)]) -> Value {
    let mut map = Map::new();
    map.insert("aid".into(), json!("386088"));
    map.insert("app_name".into(), json!("luna_pc"));
    map.insert("device_platform".into(), json!("web"));
    map.insert("channel".into(), json!("pc_web"));
    for (key, value) in extra {
        map.insert((*key).to_string(), value.clone());
    }
    Value::Object(map)
}

fn web_api_headers(cookie: &str) -> Vec<(String, String)> {
    vec![
        ("Accept".into(), "application/json,text/plain,*/*".into()),
        (
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        ),
        ("User-Agent".into(), QISHUI_WEB_UA.into()),
        (
            "Cookie".into(),
            crate::qishui_library::session_cookie_header(cookie),
        ),
    ]
}

async fn web_api_request<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie: &str,
    api_path: &str,
    params: &Value,
    timeout_ms: f64,
) -> Result<Value, QishuiIoError> {
    let mut last = QishuiIoError::default();
    for base in ["https://api5-lq.qishui.com", "https://api.qishui.com"] {
        let request = QishuiRequest {
            url: crate::qishui_library::url_with_params(&format!("{base}{api_path}"), params),
            method: "GET".into(),
            headers: web_api_headers(cookie),
            body: None,
            timeout_ms,
        };
        match io.request_json(&request).await {
            Ok(json) => {
                if let Some(error) =
                    crate::qishui_library::pc_status_error(&json, "QISHUI_WEB_REQUEST_FAILED")
                {
                    last = error;
                    continue;
                }
                return Ok(json);
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

async fn library_feed_fallback<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie: &str,
    limit: f64,
    library_cache: &QishuiLibraryCache,
    now_ms: f64,
) -> Result<Option<Value>, QishuiIoError> {
    let library = web_library(io, cookie, library_cache, now_ms).await?;
    let mut songs = dedupe_songs(&Value::Array(
        library
            .get("likedTracks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .chain(
                library
                    .get("recentTracks")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            )
            .collect(),
    ));
    let mut candidates: Vec<Value> = Vec::new();
    if let Some(card) = library.get("likedCard") {
        if js_truthy(card) {
            candidates.push(card.clone());
        }
    }
    if let Some(playlists) = library.get("playlists").and_then(Value::as_array) {
        for playlist in playlists {
            if js_truthy(playlist.get("id").unwrap_or(&Value::Null)) {
                candidates.push(playlist.clone());
            }
        }
    }
    let mut errors: Vec<String> = Vec::new();
    for playlist in candidates.iter().take(4) {
        let count = songs.as_array().map(|items| items.len()).unwrap_or(0) as f64;
        if count >= limit {
            break;
        }
        let Some(id) = playlist.get("id") else {
            continue;
        };
        let detail = web_playlist_tracks(
            io,
            &text(id),
            cookie,
            limit.max(12.0),
            0.0,
            library_cache,
            now_ms,
        )
        .await;
        match detail {
            Ok(detail) => {
                let known = songs.as_array().cloned().unwrap_or_default();
                let extra = detail
                    .get("tracks")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let merged: Vec<Value> = known.into_iter().chain(extra).collect();
                songs = dedupe_songs(&Value::Array(merged));
            }
            Err(error) => errors.push(error.message),
        }
    }
    let songs = take_array_prefix(&songs, limit);
    let length = songs.as_array().map(|items| items.len()).unwrap_or(0);
    if length == 0 {
        return Ok(None);
    }
    Ok(Some(json!({
        "provider": "qishui",
        "configured": true,
        "webSession": true,
        "songs": songs,
        "rawCount": length,
        "source": "qishui-web-library-fallback",
        "fallback": true,
        "error": "",
    })))
}

/// `fetchQishuiWebFeedSongs`。
pub async fn handle_feed<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    limit: &Value,
    library_cache: &QishuiLibraryCache,
    cache: &QishuiExtraCache,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let cookie = normalize_qishui_cookie(cookie_raw);
    if !crate::qishui_status::cookie_has_login(&cookie) {
        return Ok(json!({
            "provider": "qishui",
            "configured": false,
            "webSession": false,
            "songs": [],
            "error": "QISHUI_COOKIE_REQUIRED",
        }));
    }
    let limit = clamp_number(limit, 8.0, 1.0, 50.0);
    let cache_key = format!("feed|{}|{}", fingerprint(&cookie), limit);
    if let Some(hit) = cache.get(&cache_key, now_ms) {
        return Ok(hit);
    }
    let mut errors: Vec<String> = Vec::new();
    let result =
        if let Some(hit) = web_feed_candidates(io, &cookie, limit, now_ms, &mut errors).await {
            hit
        } else {
            match library_feed_fallback(io, &cookie, limit, library_cache, now_ms).await {
                Ok(Some(fallback)) => fallback,
                Ok(None) => {
                    let mut errors = errors.clone();
                    errors.push("QISHUI_WEB_FEED_EMPTY".into());
                    json!({
                        "provider": "qishui",
                        "configured": true,
                        "webSession": true,
                        "songs": [],
                        "rawCount": 0,
                        "error": join_errors(&errors),
                    })
                }
                Err(error) => {
                    errors.push(error.message);
                    json!({
                        "provider": "qishui",
                        "configured": true,
                        "webSession": true,
                        "songs": [],
                        "rawCount": 0,
                        "error": join_errors(&errors),
                    })
                }
            }
        };
    cache.put(&cache_key, result.clone(), now_ms, 90.0 * 1000.0);
    Ok(result)
}

// ---------------------------------------------------------------- 评论

/// `handleQishuiComments`。
pub async fn handle_comments<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    id: &str,
    limit: &Value,
    cursor: &Value,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let id = text_value(id);
    if id.is_empty() {
        return Ok(json!({
            "provider": "qishui",
            "id": "",
            "comments": [],
            "total": 0,
            "error": "Missing Qishui track id",
        }));
    }
    let cookie = normalize_qishui_cookie(cookie_raw);
    if !crate::qishui_status::cookie_has_login(&cookie) {
        return Ok(json!({
            "provider": "qishui",
            "id": id,
            "loggedIn": false,
            "comments": [],
            "total": 0,
            "error": "QISHUI_COOKIE_REQUIRED",
        }));
    }
    let count = clamp_number(limit, 20.0, 1.0, 50.0);
    let cursor = text(cursor);
    let params = pc_app_params(
        &[
            ("group_id", json!(id)),
            ("cursor", json!(cursor)),
            ("count", json!(count)),
            ("group_type", json!(0)),
        ],
        now_ms,
    );
    let json = web_request_json(io, &cookie, "/luna/pc/comments", &params, 8500.0).await?;
    let raw_comments = extract_comment_list(&json);
    let mut comments: Vec<Value> = raw_comments
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(map_comment)
        .filter(|comment| js_truthy(comment.get("content").unwrap_or(&Value::Null)))
        .collect();
    comments.retain(|comment| js_truthy(comment.get("content").unwrap_or(&Value::Null)));
    let data = if js_truthy(json.get("data").unwrap_or(&Value::Null)) {
        json.get("data").cloned().unwrap_or(Value::Null)
    } else {
        json.clone()
    };
    let next_cursor = first_text(&[
        data.get("next_cursor"),
        data.get("nextCursor"),
        data.get("cursor"),
        json.get("next_cursor"),
        json.get("cursor"),
    ]);
    let total_value = data
        .get("total")
        .or_else(|| data.get("total_count"))
        .or_else(|| data.get("totalCount"))
        .or_else(|| data.get("count"))
        .or_else(|| json.get("total"))
        .or_else(|| json.get("count"))
        .cloned();
    let total = total_value
        .and_then(|value| {
            let n = number(&value);
            (!n.is_nan() && n != 0.0).then_some(n)
        })
        .unwrap_or(comments.len() as f64);
    let has_more = data.get("has_more").is_some_and(js_truthy)
        || data.get("hasMore").is_some_and(js_truthy)
        || !next_cursor.is_empty();
    Ok(json!({
        "provider": "qishui",
        "id": id,
        "loggedIn": true,
        "comments": comments,
        "total": compact_number(total),
        "cursor": cursor,
        "nextCursor": next_cursor,
        "hasMore": has_more,
    }))
}

fn value_text(value: &Value) -> String {
    if value.is_null() {
        return String::new();
    }
    text(value)
}

fn text_value(value: &str) -> String {
    text(&Value::String(value.to_string()))
}

/// `handleQishuiCreateComment`。
pub async fn handle_create_comment<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    id: &str,
    body: &Value,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let id = text_value(id);
    let content = text(body);
    if id.is_empty() {
        return Err(QishuiIoError {
            message: "Missing Qishui track id".into(),
            ..Default::default()
        });
    }
    if content.is_empty() {
        return Err(QishuiIoError {
            message: "Missing Qishui comment text".into(),
            ..Default::default()
        });
    }
    let payload = json!({"group_id": id, "text": content, "group_type": 0});
    let json = pc_post_json(
        io,
        cookie_raw,
        "/luna/pc/comments/create",
        &payload,
        9000.0,
        "QISHUI_COMMENT_CREATE_FAILED",
        now_ms,
    )
    .await?;
    let raw_comments = extract_comment_list(&json);
    let comment = if let Some(first) = raw_comments.as_array().and_then(|items| items.first()) {
        map_comment(first)
    } else if js_truthy(json.get("data").unwrap_or(&Value::Null)) {
        map_comment(json.get("data").unwrap_or(&Value::Null))
    } else {
        map_comment(&json)
    };
    Ok(json!({
        "provider": "qishui",
        "id": id,
        "loggedIn": true,
        "created": true,
        "ok": true,
        "comment": if js_truthy(comment.get("content").unwrap_or(&Value::Null)) { comment } else { Value::Null },
    }))
}

// ---------------------------------------------------------------- 写操作

/// `qishuiPcPostJson`：URL 上带 `pc_app_params`，Body 是原始 payload。
#[allow(clippy::too_many_arguments)]
async fn pc_post_json<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    api_path: &str,
    payload: &Value,
    timeout_ms: f64,
    error_code: &str,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let cookie = normalize_qishui_cookie(cookie_raw);
    if !crate::qishui_status::cookie_has_login(&cookie) {
        return Err(QishuiIoError {
            message: "QISHUI_COOKIE_REQUIRED".into(),
            code: Some("QISHUI_COOKIE_REQUIRED".into()),
            ..Default::default()
        });
    }
    let body = serde_json::to_string(payload).unwrap_or_default();
    let mut headers = web_headers(&cookie);
    headers.push(("Content-Length".into(), format!("{}", body.len())));
    headers.push(("Referer".into(), "https://www.qishui.com/".into()));
    let url = url_with_params(
        &format!("{QISHUI_WEB_PC_API_BASE}{api_path}"),
        &pc_app_params(&[], now_ms),
    );
    let request = QishuiRequest {
        url,
        method: "POST".into(),
        headers,
        body: Some(body),
        timeout_ms,
    };
    let json = io.request_json(&request).await?;
    if let Some(error) = pc_status_error(&json, error_code) {
        return Err(error);
    }
    Ok(json)
}

/// `handleQishuiSetTrackLiked`。
pub async fn handle_set_track_liked<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    id: &str,
    liked: &Value,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let id = text_value(id);
    if id.is_empty() {
        return Err(QishuiIoError {
            message: "Missing Qishui track id".into(),
            ..Default::default()
        });
    }
    let liked = write_enabled(liked);
    let (path, code) = if liked {
        ("/luna/pc/me/collection/media", "QISHUI_LIKE_FAILED")
    } else {
        (
            "/luna/pc/me/collection/media/delete",
            "QISHUI_UNLIKE_FAILED",
        )
    };
    let payload = json!({"media": [{"type": "track", "id": id}], "scene": ""});
    pc_post_json(io, cookie_raw, path, &payload, 9000.0, code, now_ms).await?;
    Ok(json!({"provider": "qishui", "loggedIn": true, "id": id, "liked": liked, "ok": true}))
}

/// `handleQishuiSetPlaylistCollected`。
pub async fn handle_set_playlist_collected<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    id: &str,
    collected: &Value,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let id = strip_qishui_prefix(&text_value(id));
    if id.is_empty() {
        return Err(QishuiIoError {
            message: "Missing Qishui playlist id".into(),
            ..Default::default()
        });
    }
    let collected = write_enabled(collected);
    let (path, code) = if collected {
        (
            "/luna/pc/me/collection/playlist",
            "QISHUI_PLAYLIST_COLLECT_FAILED",
        )
    } else {
        (
            "/luna/pc/me/collection/playlist/delete",
            "QISHUI_PLAYLIST_UNCOLLECT_FAILED",
        )
    };
    let payload = json!({"playlist_ids": [id]});
    pc_post_json(io, cookie_raw, path, &payload, 9000.0, code, now_ms).await?;
    Ok(
        json!({"provider": "qishui", "loggedIn": true, "id": id, "collected": collected, "ok": true}),
    )
}

/// `handleQishuiPlaylistAddSong`。
pub async fn handle_playlist_add_song<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    playlist_id: &str,
    track: &Value,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let pid = strip_qishui_prefix(&text_value(playlist_id));
    let track_id = if track.is_object() {
        text(
            track
                .get("providerSongId")
                .or_else(|| track.get("trackId"))
                .or_else(|| track.get("track_id"))
                .or_else(|| track.get("id"))
                .unwrap_or(&Value::Null),
        )
    } else {
        text(track)
    };
    if pid.is_empty() || track_id.is_empty() {
        return Err(QishuiIoError {
            message: "Missing Qishui playlist or track id".into(),
            ..Default::default()
        });
    }
    let payload = json!({
        "playlist_id": pid,
        "media": [{"id": track_id, "type": "track"}],
    });
    pc_post_json(
        io,
        cookie_raw,
        "/luna/pc/me/playlist/media/append",
        &payload,
        9000.0,
        "QISHUI_PLAYLIST_ADD_FAILED",
        now_ms,
    )
    .await?;
    Ok(json!({
        "provider": "qishui",
        "loggedIn": true,
        "pid": pid,
        "id": track_id,
        "success": true,
        "ok": true,
    }))
}

/// `handleQishuiSetAlbumCollected`。
pub async fn handle_set_album_collected<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    id: &str,
    collected: &Value,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let id = text_value(id);
    if id.is_empty() {
        return Err(QishuiIoError {
            message: "Missing Qishui album id".into(),
            ..Default::default()
        });
    }
    let collected = write_enabled(collected);
    let (path, code) = if collected {
        (
            "/luna/pc/me/collection/album",
            "QISHUI_ALBUM_COLLECT_FAILED",
        )
    } else {
        (
            "/luna/pc/me/collection/album/delete",
            "QISHUI_ALBUM_UNCOLLECT_FAILED",
        )
    };
    let payload = json!({"album_ids": [id]});
    pc_post_json(io, cookie_raw, path, &payload, 9000.0, code, now_ms).await?;
    Ok(
        json!({"provider": "qishui", "loggedIn": true, "id": id, "collected": collected, "ok": true}),
    )
}

fn strip_qishui_prefix(id: &str) -> String {
    let trimmed = id.trim();
    trimmed
        .strip_prefix("qishui:")
        .map(|rest| rest.trim().to_string())
        .unwrap_or_else(|| trimmed.to_string())
}

/// `handleQishuiCheckTracksLiked`。
pub async fn handle_check_tracks_liked<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    tracks: &Value,
    library_cache: &QishuiLibraryCache,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let ids = collection_ids(tracks);
    let ids_vec = ids.as_array().cloned().unwrap_or_default();
    let cookie = normalize_qishui_cookie(cookie_raw);
    let logged_in = crate::qishui_status::cookie_has_login(&cookie);
    if ids_vec.is_empty() {
        return Ok(json!({
            "provider": "qishui",
            "loggedIn": logged_in,
            "ids": [],
            "liked": {},
            "complete": true,
        }));
    }
    if !logged_in {
        return Ok(json!({
            "provider": "qishui",
            "loggedIn": false,
            "ids": ids,
            "liked": {},
            "complete": false,
            "error": "QISHUI_COOKIE_REQUIRED",
        }));
    }
    let library = web_library(io, &cookie, library_cache, now_ms).await?;
    let mut known_tracks = dedupe_songs(
        &library
            .get("likedTracks")
            .cloned()
            .unwrap_or(Value::Array(Vec::new())),
    );
    let mut complete = false;
    if let Some(card) = library.get("likedCard") {
        if js_truthy(card.get("id").unwrap_or(&Value::Null)) {
            let id = text(card.get("id").unwrap_or(&Value::Null));
            let detail = web_playlist_tracks(io, &id, &cookie, 50.0, 0.0, library_cache, now_ms)
                .await
                .ok();
            if let Some(detail) = detail {
                let known = known_tracks.as_array().cloned().unwrap_or_default();
                let extra = detail
                    .get("tracks")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let merged: Vec<Value> = known.into_iter().chain(extra).collect();
                known_tracks = dedupe_songs(&Value::Array(merged));
                complete = !detail.get("hasMore").is_some_and(js_truthy);
            }
        }
    }
    let mut known: Vec<String> = Vec::new();
    for song in known_tracks.as_array().cloned().unwrap_or_default().iter() {
        let key = text(
            song.get("providerSongId")
                .filter(|value| js_truthy(value))
                .or_else(|| song.get("id"))
                .unwrap_or(&Value::Null),
        );
        if !key.is_empty() {
            known.push(key);
        }
    }
    let mut liked = Map::new();
    for id in &ids_vec {
        let id_text = text(id);
        liked.insert(
            id_text.clone(),
            Value::Bool(known.iter().any(|item| item == &id_text)),
        );
    }
    Ok(json!({
        "provider": "qishui",
        "loggedIn": true,
        "ids": ids,
        "liked": liked,
        "complete": complete,
        "checkedCount": known.len(),
    }))
}

// ---------------------------------------------------------------- 歌词（SEO）

fn seo_track_request(id: &str, timeout_ms: f64) -> QishuiRequest {
    QishuiRequest {
        url: url_with_params(
            QISHUI_SEO_TRACK_URL,
            &json!({"track_id": id, "device_platform": "web"}),
        ),
        method: "GET".into(),
        headers: vec![
            ("Accept".into(), "application/json,text/plain,*/*".into()),
            ("User-Agent".into(), QISHUI_WEB_UA.into()),
            ("Referer".into(), "https://www.douyin.com/".into()),
        ],
        body: None,
        timeout_ms,
    }
}

/// `handleQishuiLyric`（只走 SEO + 本地缓存；track_v2 需要原生签名，未移植）。
pub async fn handle_lyric<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    id: &str,
    cache: &QishuiExtraCache,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let id = text_value(id);
    if id.is_empty() {
        return Ok(json!({
            "provider": "qishui",
            "lyric": "",
            "tlyric": "",
            "source": "none",
            "error": "Missing Qishui id",
        }));
    }
    let cache_key = format!("lyric|{id}");
    if let Some(hit) = cache.get(&cache_key, now_ms) {
        return Ok(hit);
    }
    let mut errors: Vec<String> = Vec::new();
    let payload = io
        .request_json(&seo_track_request(&id, 8000.0))
        .await
        .inspect_err(|error| {
            errors.push(format!("seo:{}", error.message));
        });
    if let Ok(payload) = payload {
        let lyrics = extract_lyrics(&payload);
        if let Some(cached) = cache_lyric(
            &json!(id),
            &lyrics["lyric"],
            &lyrics["tlyric"],
            "qishui-beta-seo-track",
            now_ms,
        ) {
            cache.put(&cache_key, cached.clone(), now_ms, f64::MAX / 4.0);
            return Ok(cached);
        }
    } else if let Err(error) = payload {
        errors.push(format!("seo:{}", error.message));
    }
    Ok(json!({
        "provider": "qishui",
        "lyric": "",
        "tlyric": "",
        "yrc": "",
        "ytlrc": "",
        "source": "none",
        "error": join_errors(&errors),
    }))
}

// ---------------------------------------------------------------- 播放地址（SEO）

async fn resolve_seo_playback<I: QishuiLibraryIo + ?Sized>(io: &I, id: &str) -> Option<Value> {
    let payload = io.request_json(&seo_track_request(id, 3000.0)).await.ok()?;
    if js_truthy(payload.get("status_code").unwrap_or(&Value::Null))
        && !js_truthy(payload.get("seo_track").unwrap_or(&Value::Null))
    {
        return None;
    }
    let collected = crate::qishui_media::collect_track_v2_streams(&payload);
    let mut streams: Vec<Value> = collected
        .get("streams")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let player_info_url = first_text(&[
        collected
            .get("player")
            .and_then(|player| player.get("url_player_info")),
        collected
            .get("player")
            .and_then(|player| player.get("URLPlayerInfo")),
        collected
            .get("player")
            .and_then(|player| player.get("urlPlayerInfo")),
    ]);
    if player_info_url.starts_with("http") {
        if let Ok(json) = io
            .request_json(&QishuiRequest {
                url: player_info_url,
                method: "GET".into(),
                headers: vec![
                    ("Accept".into(), "application/json,text/plain,*/*".into()),
                    ("User-Agent".into(), QISHUI_WEB_UA.into()),
                    ("Referer".into(), "https://api.qishui.com/".into()),
                ],
                body: None,
                timeout_ms: 3000.0,
            })
            .await
        {
            let result = json
                .get("Result")
                .filter(|value| js_truthy(value))
                .or_else(|| json.get("result"))
                .cloned()
                .unwrap_or(Value::Null);
            let data = result
                .get("Data")
                .or_else(|| result.get("data"))
                .or_else(|| json.get("Data"))
                .or_else(|| json.get("data"))
                .cloned()
                .unwrap_or(Value::Null);
            let empty = Value::Object(Map::new());
            let list = data
                .get("PlayInfoList")
                .or_else(|| data.get("playInfoList"))
                .or_else(|| data.get("play_info_list"))
                .or_else(|| json.get("PlayInfoList"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let inherited = empty;
            for item in list {
                let stream = stream_from_object(&item, &inherited);
                if js_truthy(&stream) {
                    streams.push(stream);
                }
            }
        }
    }
    let streams_value = Value::Array(streams.clone());
    let best = best_stream_candidate(&streams_value);
    if !js_truthy(&best) {
        return None;
    }
    let track = collected.get("track").cloned().unwrap_or(Value::Null);
    let full_duration = object_number(&track, &["duration_ms", "durationMs", "duration"]);
    Some(json!({
        "track": track,
        "streams": streams_value,
        "best": best,
        "fullDuration": full_duration,
        "vipOnlySignal": seo_vip_only_signal(&payload),
    }))
}

/// `handleQishuiSongUrl`（SEO 通路；track_v2 需要原生签名，未移植）。
pub async fn handle_song_url<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    opts: &Value,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let cookie = normalize_qishui_cookie(cookie_raw);
    let id = value_text(
        opts.get("id")
            .or_else(|| opts.get("trackId"))
            .or_else(|| opts.get("track_id"))
            .unwrap_or(&Value::Null),
    );
    let logged_in = crate::qishui_status::cookie_has_login(&cookie);
    if id.is_empty() {
        return Ok(unavailable(
            "Missing Qishui track id",
            "missing_id",
            &json!({"loggedIn": logged_in, "playbackKeyReady": false}),
        ));
    }
    let mut sink = DiscardLyrics;
    let _ = &mut sink;
    let requested_quality = value_text(opts.get("quality").unwrap_or(&Value::Null));
    if let Some(seo) = resolve_seo_playback(io, &id).await {
        return Ok(seo_playback_result(
            &seo,
            &json!({"loggedIn": logged_in, "requestedQuality": requested_quality}),
        ));
    }
    let _ = now_ms;
    Ok(unavailable(
        "Qishui did not return a playable audio source: /luna/pc/track_v2 requires the official client signature, which this build does not have.",
        "source_unavailable",
        &json!({
            "loggedIn": logged_in,
            "webSession": logged_in,
            "playbackKeyReady": logged_in,
            "stale": false,
            "membershipKnown": false,
            "vipLevel": "unknown",
            "requestedQuality": requested_quality,
        }),
    ))
}
