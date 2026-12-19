//! 汽水「我的歌单」两读：`/api/qishui/user/playlists`、`/api/qishui/playlist/tracks`。
//!
//! 对应 JS：`handleQishuiUserPlaylists`（`server/qishui-api.js:2624`）、
//! `handleQishuiPlaylistTracks`（`:2712`）、`fetchQishuiWebLibrary`（`:2066`）、
//! `fetchQishuiWebPlaylistTracks`（`:2210`）。
//!
//! 数据面全部走 **Passport Web session**（cookie 里的 `sessionid` 族）打
//! `api.qishui.com/luna/pc/*`，与登录浏览器桥的 a_bogus 无关；这不是 `/luna/pc/track_v2`
//! 那种需要官方客户端原生签名的接口。
//!
//! ## 有意收窄（与 JS 的偏差，写在这里而不是假装没有）
//!
//! - 旧版 **OpenAPI token-only** 分支（没有 Web session、但有 token 时预取「汽水推荐」
//!   `feed/song-tab`）没有搬：这里只接 Web session 的账号歌单。token-only 时两个路由返回
//!   `QISHUI_FEED_UNAVAILABLE` / `QISHUI_TOKEN_REQUIRED`，见 `feed_unavailable_body`。
//!   这样做的原因：推荐流不是「账号歌单」的语义，且它要另一套 token 文件读取；等 Spotify /
//!   cuefield 之后的推荐刀再补。
//! - JS 的 `qishuiWebLibraryCache` 缓存的是 **Promise**（并发只打一份上游）；这里缓存结果，
//!   并发时可能多打一次上游。回放测试是串行的，不影响判定。
//! - JS 的墙钟 deadline 由宿主 HTTP 层负责（`timeoutMs` 字段原样带给宿主）。

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::js::{js_string, js_truthy};
use crate::qishui_media::{
    build_feed_playlist, build_virtual_playlist_slice, extract_media_list_ref,
    extract_playlist_cards, map_media_list_slice, playlist_cover_from_item,
    playlist_name_from_item, playlist_primary_like_name, unknown_membership, DiscardLyrics,
    QISHUI_FEED_PLAYLIST_ID,
};
use crate::qishui_profile::profile_from_me_data;

/// Web PC 数据面基址（`QISHUI_WEB_PC_API_BASE`）。
pub const QISHUI_WEB_PC_API_BASE: &str = "https://api.qishui.com";
/// PC 客户端 UA（`QISHUI_PC_APP_UA`）。
pub const QISHUI_PC_APP_UA: &str = "LunaPC/3.3.0(359450208)";

const WEB_LIKED_PLAYLIST_ID: &str = "qishui-liked";
const WEB_RECENT_PLAYLIST_ID: &str = "qishui-recent";

/// 一次待发请求。宿主负责真正发出去，并把 `timeout_ms` 落成硬 deadline。
#[derive(Debug, Clone, PartialEq)]
pub struct QishuiRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub timeout_ms: f64,
}

/// 宿主侧的失败。`status` 是上游 HTTP 状态码，`code` 是业务错误码（`QISHUI_PC_API_*`）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct QishuiIoError {
    pub message: String,
    pub status: Option<f64>,
    pub code: Option<String>,
}

impl QishuiIoError {
    pub fn message_only(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
            code: None,
        }
    }
}

/// 网络 + CLI 注入面。核心只发请求、不碰 socket。
#[allow(async_fn_in_trait)]
pub trait QishuiLibraryIo: Send + Sync {
    async fn request_json(&self, request: &QishuiRequest) -> Result<Value, QishuiIoError>;
}

// ---------------------------------------------------------------- 缓存

#[derive(Default)]
struct CacheInner {
    entries: HashMap<String, (Value, f64)>,
    cursors: HashMap<String, CursorState>,
}

#[derive(Clone)]
struct CursorState {
    /// 跨页累计的原始条目；`Arc` 让 `cursor()`/`set_cursor()` 的克隆变成引用计数。
    raw_items: Arc<Vec<Value>>,
    cursor: String,
    has_more: bool,
    /// 最近一页的原始响应（用于取歌单元信息）；同样用 `Arc` 避免整段深拷贝。
    last_json: Arc<Value>,
    updated_at: f64,
}

/// `qishuiWebLibraryCache` + `qishuiWebPlaylistCache` + cursor 的状态。
#[derive(Default)]
pub struct QishuiLibraryCache {
    inner: Mutex<CacheInner>,
}

impl QishuiLibraryCache {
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

    fn cursor(&self, key: &str, now_ms: f64) -> Option<CursorState> {
        let inner = self.inner.lock().ok()?;
        let state = inner.cursors.get(key)?;
        (now_ms - state.updated_at <= 10.0 * 60.0 * 1000.0).then(|| state.clone())
    }

    fn set_cursor(&self, key: &str, state: CursorState) {
        if let Ok(mut inner) = self.inner.lock() {
            while inner.cursors.len() >= 12 && !inner.cursors.contains_key(key) {
                let Some(first) = inner.cursors.keys().next().cloned() else {
                    break;
                };
                inner.cursors.remove(&first);
            }
            inner.cursors.insert(key.to_string(), state);
        }
    }
}

// ---------------------------------------------------------------- cookie / 指纹

/// `normalizeCookieHeader(x) || rawCookieFallback(x)`。
pub fn normalize_qishui_cookie(raw: &str) -> String {
    let input = mineradio_http::cookies::CookieInput::text(raw);
    let normalized = mineradio_http::cookies::normalize_cookie_header(&input);
    if normalized.is_empty() {
        mineradio_http::cookies::raw_cookie_fallback(&input)
    } else {
        normalized
    }
}

/// `qishuiSessionCookieHeader(cookieText)`：优先原样；调不出 sessionid 时只留 session 族。
pub(crate) fn session_cookie_header(cookie: &str) -> String {
    if crate::qishui_status::cookie_has_login(cookie) {
        return cookie.to_string();
    }
    let mut kept: Vec<String> = Vec::new();
    for part in cookie.split(';') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if matches!(
            key,
            "sessionid"
                | "sessionid_ss"
                | "sid_guard"
                | "sid_tt"
                | "uid_tt"
                | "uid_tt_ss"
                | "passport_csrf_token"
        ) {
            kept.push(format!("{key}={value}"));
        }
    }
    kept.join("; ")
}

fn cookie_fingerprint(cookie: &str) -> String {
    let mut first = std::collections::hash_map::DefaultHasher::new();
    cookie.hash(&mut first);
    let a = first.finish();
    let mut second = std::collections::hash_map::DefaultHasher::new();
    format!("{cookie}|2").hash(&mut second);
    format!("{a:016x}{:016x}", second.finish())
}

// ---------------------------------------------------------------- JS 小工具

fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

fn text(value: &Value) -> String {
    if value.is_null() {
        return String::new();
    }
    js_string(value).trim().to_string()
}

fn truthy_text(value: &Value) -> String {
    let out = text(value);
    if out.is_empty() {
        String::new()
    } else {
        out
    }
}

fn first_truthy_text(value: &Value, keys: &[&str]) -> String {
    keys.iter()
        .map(|key| truthy_text(get(value, key)))
        .find(|out| !out.is_empty())
        .unwrap_or_default()
}

fn number_text(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(0.0),
        Value::String(text) => {
            let trimmed = text.trim();
            trimmed.parse::<f64>().unwrap_or(0.0)
        }
        Value::Bool(true) => 1.0,
        _ => 0.0,
    }
}

fn pick_object(candidates: &[&Value]) -> Value {
    candidates
        .iter()
        .find(|candidate| candidate.is_object())
        .map(|candidate| (*candidate).clone())
        .unwrap_or_else(|| Value::Object(Map::new()))
}

/// `urlWithParams`：`null` 与空串跳过，其余按 URLSearchParams 编码。
pub fn url_with_params(base: &str, params: &Value) -> String {
    let Some(map) = params.as_object() else {
        return base.to_string();
    };
    let mut out = base.to_string();
    let mut first = !base.contains('?');
    for (key, value) in map {
        if value.is_null() {
            continue;
        }
        let text = js_string(value);
        if text.is_empty() {
            continue;
        }
        out.push(if first { '?' } else { '&' });
        first = false;
        out.push_str(&form_encode(key));
        out.push('=');
        out.push_str(&form_encode(&text));
    }
    out
}

/// URLSearchParams 风格编码：空格变 `+`，保留 `-_.!~*'()`。
fn form_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `qishuiPcAppParams(extra)`：键序照抄 JS。
pub(crate) fn pc_app_params(extra: &[(&str, Value)], now_ms: f64) -> Value {
    let now_text = format!("{}", now_ms.trunc() as i64);
    let mut map = Map::new();
    map.insert("aid".into(), json!("386088"));
    map.insert("app_name".into(), json!("luna_pc"));
    map.insert("region".into(), json!("cn"));
    map.insert("geo_region".into(), json!("cn"));
    map.insert("os_region".into(), json!("cn"));
    map.insert("sim_region".into(), json!(""));
    map.insert("device_id".into(), json!(now_text));
    map.insert("cdid".into(), json!(""));
    map.insert(
        "iid".into(),
        json!(format!("{}", now_ms.trunc() as i64 + 1)),
    );
    map.insert("version_name".into(), json!("3.3.0"));
    map.insert("version_code".into(), json!("30030000"));
    map.insert("channel".into(), json!("official"));
    map.insert("build_mode".into(), json!("master"));
    map.insert("network_carrier".into(), json!(""));
    map.insert("ac".into(), json!("wifi"));
    map.insert("tz_name".into(), json!("Asia/Shanghai"));
    map.insert("resolution".into(), json!(""));
    map.insert("device_platform".into(), json!("windows"));
    map.insert("device_type".into(), json!("Windows"));
    map.insert("os_version".into(), json!("Windows 11"));
    map.insert("fp".into(), json!(now_text));
    for (key, value) in extra {
        map.insert((*key).to_string(), value.clone());
    }
    Value::Object(map)
}

pub(crate) fn web_headers(cookie: &str) -> Vec<(String, String)> {
    vec![
        ("Accept".into(), "application/json,text/plain,*/*".into()),
        (
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        ),
        ("User-Agent".into(), QISHUI_PC_APP_UA.into()),
        ("x-luna-background-type".into(), "foreground".into()),
        ("x-luna-is-background-req".into(), "0".into()),
        ("x-luna-is-local-user".into(), "1".into()),
        ("Cookie".into(), session_cookie_header(cookie)),
    ]
}

pub(crate) fn web_get(
    cookie: &str,
    api_path: &str,
    params: &Value,
    timeout_ms: f64,
) -> QishuiRequest {
    QishuiRequest {
        url: url_with_params(&format!("{QISHUI_WEB_PC_API_BASE}{api_path}"), params),
        method: "GET".into(),
        headers: web_headers(cookie),
        body: None,
        timeout_ms,
    }
}

// ---------------------------------------------------------------- 状态

pub(crate) fn session_expired(error: &QishuiIoError) -> bool {
    error.status == Some(401.0)
        || error.status == Some(1000016.0)
        || error.code.as_deref() == Some("QISHUI_PC_API_1000016")
}

/// `qishuiSessionFailure(error, cookieText)`。
fn session_failure(error: &QishuiIoError, status: &Value) -> Value {
    let reauth = session_expired(error);
    let mut body = status.clone();
    let Some(map) = body.as_object_mut() else {
        return json!({});
    };
    let unknown = unknown_membership(&Value::String(error.message.clone()));
    if let Some(unknown) = unknown.as_object() {
        for (key, value) in unknown {
            map.insert(key.clone(), value.clone());
        }
    }
    map.insert("loggedIn".into(), json!(false));
    map.insert("webSession".into(), json!(false));
    map.insert("sessionValidated".into(), json!(false));
    map.insert("profileReady".into(), json!(false));
    map.insert("libraryReady".into(), json!(false));
    map.insert("stale".into(), json!(!reauth));
    map.insert("reauthRequired".into(), json!(reauth));
    map.insert(
        "error".into(),
        json!(if reauth {
            "QISHUI_SESSION_EXPIRED"
        } else {
            error.code.as_deref().unwrap_or("QISHUI_SESSION_UNVERIFIED")
        }),
    );
    map.insert(
        "message".into(),
        json!(if reauth {
            "汽水音乐登录状态已失效，请重新扫码登录。"
        } else {
            "汽水音乐暂时无法验证登录状态，请稍后重试。"
        }),
    );
    let capabilities = map
        .get("capabilities")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut capabilities = capabilities;
    if let Some(cap) = capabilities.as_object_mut() {
        for key in [
            "playableUrl",
            "userPlaylists",
            "playlistTracks",
            "webSession",
        ] {
            cap.insert(key.into(), json!(false));
        }
        cap.insert(
            "feedSongTab".into(),
            json!(js_truthy(get(status, "tokenConfigured"))),
        );
    }
    map.insert("capabilities".into(), capabilities);
    body
}

// ---------------------------------------------------------------- 网络读

pub(crate) async fn web_request_json<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie: &str,
    api_path: &str,
    params: &Value,
    timeout_ms: f64,
) -> Result<Value, QishuiIoError> {
    let request = web_get(cookie, api_path, params, timeout_ms);
    let json = io.request_json(&request).await?;
    if let Some(error) = pc_status_error(&json, "QISHUI_WEB_REQUEST_FAILED") {
        return Err(error);
    }
    Ok(json)
}

/// `qishuiPcStatusError(payload, fallback)`。
pub(crate) fn pc_status_error(payload: &Value, fallback: &str) -> Option<QishuiIoError> {
    if !payload.is_object() {
        return None;
    }
    let raw_code = get(payload, "status_code");
    let code = if raw_code.is_null() {
        get(payload, "statusCode")
    } else {
        raw_code
    };
    if code.is_null() || number_text(code) == 0.0 {
        return None;
    }
    let code_number = number_text(code);
    let code_text = if code.is_string() {
        text(code)
    } else if code_number.fract() == 0.0 {
        format!("{}", code_number as i64)
    } else {
        format!("{code_number}")
    };
    let status_info = pick_object(&[get(payload, "status_info")]);
    let mut message = first_truthy_text(&status_info, &["status_msg"]);
    if message.is_empty() {
        message = first_truthy_text(payload, &["message", "status_msg"]);
    }
    Some(QishuiIoError {
        message: if message.is_empty() {
            fallback.to_string()
        } else {
            message
        },
        status: Some(code_number),
        code: Some(format!("QISHUI_PC_API_{code_text}")),
    })
}

async fn try_read<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie: &str,
    label: &str,
    api_path: &str,
    params: &Value,
    errors: &mut Vec<String>,
    now_ms: f64,
) -> Result<Option<Value>, QishuiIoError> {
    match web_request_json(io, cookie, api_path, params, 6500.0).await {
        Ok(json) => Ok(Some(json)),
        Err(error) => {
            if session_expired(&error) {
                return Err(error);
            }
            errors.push(format!("{label}:{}", error.message));
            let _ = now_ms;
            Ok(None)
        }
    }
}

// ---------------------------------------------------------------- 库

/// `fetchQishuiWebLibrary(cookieText)`。
///
/// 路由层用它取「我的歌单」，状态层用它取 profile（见 [`enrich_status`]）。
pub async fn web_library<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    cache: &QishuiLibraryCache,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let cookie = normalize_qishui_cookie(cookie_raw);
    if !crate::qishui_status::cookie_has_login(&cookie) {
        return Ok(json!({
            "provider": "qishui",
            "loggedIn": false,
            "webSession": false,
            "playlists": [],
            "likedTracks": [],
            "recentTracks": [],
        }));
    }
    let cache_key = format!("library|{}", cookie_fingerprint(&cookie));
    if let Some(hit) = cache.get(&cache_key, now_ms) {
        return Ok(hit);
    }

    let mut playlists: Vec<Value> = Vec::new();
    let mut liked_tracks: Vec<Value> = Vec::new();
    let mut recent_tracks: Vec<Value> = Vec::new();
    let mut card_tracks: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    let me_json = web_request_json(
        io,
        &cookie,
        "/luna/pc/me",
        &pc_app_params(&[], now_ms),
        6500.0,
    )
    .await?;
    let me_data = if js_truthy(get(&me_json, "data")) {
        get(&me_json, "data").clone()
    } else {
        me_json.clone()
    };
    let profile = profile_from_me_data(&me_data, now_ms);
    let user_id = text(get(&profile, "userId"));
    if user_id.is_empty() {
        return Err(QishuiIoError {
            message: "汽水账号接口未返回可验证的用户身份。".into(),
            status: None,
            code: Some("QISHUI_PROFILE_INCOMPLETE".into()),
        });
    }

    let reads = [
        (
            "created",
            "/luna/pc/user/playlist",
            vec![
                ("user_id", json!(user_id)),
                ("cursor", json!("")),
                ("count", json!(50)),
            ],
        ),
        (
            "collection",
            "/luna/pc/me/collection/mixed",
            vec![("cursor", json!("")), ("count", json!(50))],
        ),
        (
            "recent",
            "/luna/pc/me/recently-played-media",
            vec![("cursor", json!("")), ("count", json!(50))],
        ),
    ];
    for (label, path, extra) in reads {
        let params = pc_app_params(&extra, now_ms);
        let json = try_read(io, &cookie, label, path, &params, &mut errors, now_ms).await?;
        let Some(json) = json else { continue };
        if label.contains("created") || label.contains("collection") || label.contains("collect") {
            for mut pl in extract_playlist_cards(&json)
                .as_array()
                .cloned()
                .unwrap_or_default()
            {
                let primary = playlist_primary_like_name(get(&pl, "name"));
                let created = label.contains("created");
                if let Some(map) = pl.as_object_mut() {
                    map.insert(
                        "shelfPane".into(),
                        json!(if created || primary { "mine" } else { "fav" }),
                    );
                    map.insert("owned".into(), json!(created || primary));
                    map.insert("subscribed".into(), json!(!(created || primary)));
                }
                playlists.push(pl);
            }
        }
        let raw_items = extract_media_list_ref(&json);
        let songs = map_media_list_slice(
            raw_items.as_array().map(Vec::as_slice).unwrap_or(&[]),
            label,
            true,
            &mut DiscardLyrics,
            now_ms,
        );
        if label.contains("recent") {
            recent_tracks.extend(songs.as_array().cloned().unwrap_or_default());
        } else if label.contains("liked") || label.contains("favorite") || label.contains("collect")
        {
            liked_tracks.extend(songs.as_array().cloned().unwrap_or_default());
        } else {
            card_tracks.extend(songs.as_array().cloned().unwrap_or_default());
        }
    }
    let _ = card_tracks;

    let mut unique: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for pl in playlists {
        let id = text(get(&pl, "id"));
        if id.is_empty() || seen.contains(&id) {
            continue;
        }
        seen.push(id);
        unique.push(pl);
    }

    let liked_card = unique
        .iter()
        .find(|pl| js_truthy(get(pl, "isLiked")) && playlist_primary_like_name(get(pl, "name")))
        .or_else(|| unique.iter().find(|pl| js_truthy(get(pl, "isLiked"))))
        .cloned()
        .unwrap_or(Value::Null);

    let dedupe =
        |songs: Vec<Value>| -> Value { crate::qishui_media::dedupe_songs(&Value::Array(songs)) };
    let library_ready = errors.is_empty();
    let body = json!({
        "provider": "qishui",
        "loggedIn": true,
        "configured": true,
        "webSession": true,
        "playlists": unique,
        "likedCard": liked_card,
        "likedTracks": dedupe(liked_tracks),
        "recentTracks": dedupe(recent_tracks),
        "profile": profile,
        "libraryReady": library_ready,
        "errors": errors,
    });
    let ttl = if errors.is_empty() { 90_000.0 } else { 0.0 };
    cache.put(&cache_key, body.clone(), now_ms, ttl);
    Ok(body)
}

/// `handleQishuiStatus` 里的 profile 合并段（纯函数）。
///
/// JS 在 `profile.profileReady` 为真时覆盖身份与会员字段；无论 ready 与否，都把这单
/// 网络增强落成 `sessionValidated` / `stale: false` / `reauthRequired: false`，
/// 并带上 library 的 `libraryReady` / `libraryErrors`。
pub fn apply_library_to_status(mut status: Value, library: &Value) -> Value {
    let profile = get(library, "profile");
    let profile_ready = js_truthy(get(profile, "profileReady"));
    if profile_ready {
        copy_text_field(&mut status, profile, "userId");
        copy_text_field(&mut status, profile, "nickname");
        copy_text_field(&mut status, profile, "avatar");

        status["douyinId"] = Value::String(js_string(get(profile, "douyinId")));
        status["vipType"] = if js_truthy(get(profile, "vipType")) {
            get(profile, "vipType").clone()
        } else {
            json!(0)
        };
        let membership_known = js_truthy(get(profile, "membershipKnown"));
        if membership_known {
            let level = js_string(get(profile, "vipLevel"));
            status["vipLevel"] = if level.is_empty() {
                json!("none")
            } else {
                Value::String(level)
            };
        } else {
            status["vipLevel"] = json!("unknown");
        }
        status["isVip"] = json!(js_truthy(get(profile, "isVip")));
        status["isSvip"] = json!(js_truthy(get(profile, "isSvip")));
        if membership_known {
            let label = js_string(get(profile, "vipLabel"));
            let level = js_string(get(&status, "vipLevel"));
            status["vipLabel"] = if !label.is_empty() {
                Value::String(label)
            } else if level == "svip" {
                json!("SVIP")
            } else if level == "vip" {
                json!("VIP")
            } else {
                json!("无VIP")
            };
        } else {
            status["vipLabel"] = json!("未知会员状态");
        }
        status["membershipKnown"] = json!(membership_known);
        status["profileReady"] = json!(true);
    }
    status["sessionValidated"] = json!(profile_ready);
    status["stale"] = json!(false);
    status["reauthRequired"] = json!(false);
    status["libraryReady"] = json!(js_truthy(get(library, "libraryReady")));
    if let Some(errors) = library.get("errors") {
        status["libraryErrors"] = errors.clone();
    } else if status.get("libraryErrors").is_none() {
        status["libraryErrors"] = json!([]);
    }
    status
}

/// `String(source[key] || '')` 非空才覆盖 `status[key]`（JS 的 `x || status.x`）。
fn copy_text_field(status: &mut Value, source: &Value, key: &str) {
    let value = js_string(get(source, key));
    if !value.is_empty() {
        status[key] = Value::String(value);
    }
}

/// `handleQishuiStatus` 的网络增强：`webSession` 为真时拉一次 web library，把资料并进状态。
///
/// 与 JS 的刻意偏差：JS 在增强失败时走 `qishuiSessionFailure`（把 `loggedIn` 强行改成
/// false）；这里失败就原样返回本地状态 —— 宁可少几个 profile 字段，也不把已登录误报成未登录。
pub async fn enrich_status<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    status: Value,
    cache: &QishuiLibraryCache,
    now_ms: f64,
) -> Value {
    if !js_truthy(get(&status, "webSession")) {
        return status;
    }
    match web_library(io, cookie_raw, cache, now_ms).await {
        Ok(library) => apply_library_to_status(status, &library),
        Err(_) => status,
    }
}

// ---------------------------------------------------------------- 歌单曲目

/// `fetchQishuiWebPlaylistTracks(playlistId, cookieText, opts)`。
pub(crate) async fn web_playlist_tracks<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    playlist_id: &str,
    cookie_raw: &str,
    limit: f64,
    offset: f64,
    cache: &QishuiLibraryCache,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let cookie = normalize_qishui_cookie(cookie_raw);
    let id = strip_qishui_prefix(playlist_id);
    if !crate::qishui_status::cookie_has_login(&cookie) || id.is_empty() {
        return Ok(json!({
            "provider": "qishui",
            "configured": false,
            "webSession": false,
            "tracks": [],
            "total": 0,
            "error": "QISHUI_COOKIE_REQUIRED",
        }));
    }
    let cache_key = format!(
        "playlist|{}|{}|{}|{}",
        cookie_fingerprint(&cookie),
        id,
        limit,
        offset
    );
    if let Some(hit) = cache.get(&cache_key, now_ms) {
        return Ok(hit);
    }
    let target_count = offset + limit;
    let cursor_key = format!("{}|{}", cookie_fingerprint(&cookie), id);
    let mut state = cache.cursor(&cursor_key, now_ms).unwrap_or(CursorState {
        raw_items: Arc::new(Vec::new()),
        cursor: String::new(),
        has_more: true,
        last_json: Arc::new(Value::Null),
        updated_at: now_ms,
    });

    while (state.raw_items.len() as f64) < target_count && state.has_more {
        let remaining = (target_count - state.raw_items.len() as f64).max(1.0);
        let params = pc_app_params(
            &[
                ("playlist_id", json!(id)),
                (
                    "cursor",
                    Value::String(if state.cursor.is_empty() {
                        String::new()
                    } else {
                        state.cursor.clone()
                    }),
                ),
                ("count", json!(remaining.min(100.0).floor() as i64)),
            ],
            now_ms,
        );
        let json =
            web_request_json(io, &cookie, "/luna/pc/playlist/detail", &params, 9000.0).await?;
        // 先并入条目；`extract_media_list_ref` 命中已知数组时只借用 `json`，
        // 只有深度扫描得到的数组才整体移交。
        match extract_media_list_ref(&json) {
            Cow::Borrowed(value) => {
                if let Some(items) = value.as_array() {
                    Arc::make_mut(&mut state.raw_items).extend(items.iter().cloned());
                }
            }
            Cow::Owned(Value::Array(items)) => {
                Arc::make_mut(&mut state.raw_items).extend(items);
            }
            Cow::Owned(_) => {}
        }
        let last_json = Arc::new(json);
        // 本页分页信息直接借用 `last_json`，不再克隆 `json` / `data`。
        let page_data = if js_truthy(get(&last_json, "data")) {
            get(&last_json, "data")
        } else {
            last_json.as_ref()
        };
        let next_cursor = {
            let a = truthy_text(get(page_data, "next_cursor"));
            if a.is_empty() {
                truthy_text(get(page_data, "nextCursor"))
            } else {
                a
            }
        };
        state.has_more = (js_truthy(get(page_data, "has_more"))
            || js_truthy(get(page_data, "hasMore")))
            && !next_cursor.is_empty();
        state.cursor = next_cursor;
        state.updated_at = now_ms;
        if state.raw_items.is_empty() {
            state.has_more = false;
        }
        state.last_json = last_json;
    }
    cache.set_cursor(&cursor_key, state.clone());

    // 以下只读：直接借用游标状态里的 `Arc`，不再复制整份条目/响应。
    let upstream_has_more = state.has_more;
    let last_json = state.last_json.as_ref();
    let data = if js_truthy(get(last_json, "data")) {
        get(last_json, "data")
    } else {
        last_json
    };
    let meta = pick_object(&[
        get(data, "playlist"),
        get(last_json, "playlist"),
        get(data, "playlist_info"),
        get(last_json, "playlist_info"),
    ]);
    let playlist_cover = playlist_cover_from_item(&meta);
    let all_tracks = map_media_list_slice(
        state.raw_items.as_slice(),
        "web-playlist",
        true,
        &mut DiscardLyrics,
        now_ms,
    );
    let all_tracks = match all_tracks {
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|song| {
                    if song
                        .get("cover")
                        .map(|cover| text(cover).is_empty())
                        .unwrap_or(true)
                        && !playlist_cover.is_empty()
                    {
                        let mut song = song;
                        if let Some(map) = song.as_object_mut() {
                            map.insert("cover".into(), json!(playlist_cover));
                        }
                        song
                    } else {
                        song
                    }
                })
                .collect(),
        ),
        other => other,
    };
    let tracks: Vec<Value> = all_tracks
        .as_array()
        .map(|items| items.as_slice())
        .unwrap_or(&[])
        .iter()
        .skip(offset as usize)
        .take(limit as usize)
        .cloned()
        .collect();

    let total = first_nonzero_number(&[
        get(&meta, "count_tracks"),
        get(&meta, "track_count"),
        get(data, "total"),
        get(data, "count"),
        get(data, "total_num"),
        &json!(state.raw_items.len()),
        &json!(all_tracks.as_array().map(|items| items.len()).unwrap_or(0)),
    ]);

    let mut playlist = build_virtual_playlist_slice(
        &id,
        &{
            let name = playlist_name_from_item(&meta);
            if name.is_empty() {
                "汽水歌单".to_string()
            } else {
                name
            }
        },
        &tracks,
        &json!({
            "cover": playlist_cover,
            "trackCount": total,
            "subscribed": true,
            "webSession": true,
        }),
    );
    if let Some(map) = playlist.as_object_mut() {
        map.insert("virtual".into(), json!(false));
    }

    let raw_count = state.raw_items.len();
    let has_more = upstream_has_more || (offset + tracks.len() as f64) < total;
    let body = json!({
        "provider": "qishui",
        "loggedIn": true,
        "configured": true,
        "webSession": true,
        "playlist": playlist,
        "tracks": tracks,
        "total": total,
        "offset": offset,
        "limit": limit,
        "nextOffset": offset + tracks.len() as f64,
        "hasMore": has_more,
        "rawCount": raw_count,
    });
    cache.put(&cache_key, body.clone(), now_ms, 90_000.0);
    Ok(body)
}

/// JS 的数字都是 double，但 `JSON.stringify(3)` 输出 `3` 而不是 `3.0`。
/// 收口时把整数值的浮点换成整数，避免回放里全是 `3.0` 的假红。
fn normalize_integral(value: &mut Value) {
    match value {
        Value::Number(number) => {
            if let Some(float) = number.as_f64() {
                if float.is_finite()
                    && float.fract() == 0.0
                    && float.abs() <= 9_007_199_254_740_992.0
                {
                    *value = json!(float as i64);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize_integral),
        Value::Object(map) => map.values_mut().for_each(normalize_integral),
        _ => {}
    }
}

fn first_nonzero_number(values: &[&Value]) -> f64 {
    for value in values {
        let number = number_text(value);
        if number != 0.0 {
            return number;
        }
    }
    0.0
}

fn strip_qishui_prefix(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("qishui:") {
        trimmed[7..].to_string()
    } else {
        trimmed.to_string()
    }
}

// ---------------------------------------------------------------- 对外

/// `handleQishuiUserPlaylists(cookieText)`。
pub async fn handle_user_playlists<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    status: &Value,
    cache: &QishuiLibraryCache,
    now_ms: f64,
) -> Value {
    let mut body = user_playlists_body(io, cookie_raw, status, cache, now_ms).await;
    normalize_integral(&mut body);
    body
}

async fn user_playlists_body<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    cookie_raw: &str,
    status: &Value,
    cache: &QishuiLibraryCache,
    now_ms: f64,
) -> Value {
    if js_truthy(get(status, "webSession")) {
        match web_library(io, cookie_raw, cache, now_ms).await {
            Ok(library) => {
                let feed_songs: Vec<Value> = Vec::new();
                let liked_tracks = get(&library, "likedTracks").clone();
                let liked_list = liked_tracks.as_array().cloned().unwrap_or_default();
                let liked_card = get(&library, "likedCard").clone();
                let profile = get(&library, "profile").clone();
                let recent_list = get(&library, "recentTracks")
                    .as_array()
                    .cloned()
                    .unwrap_or_default();

                let mut playlists: Vec<Value> = Vec::new();
                let liked_track_count = if liked_list.is_empty() {
                    get(&liked_card, "trackCount").clone()
                } else {
                    json!(liked_list.len())
                };
                let liked_creator = {
                    let nickname = truthy_text(get(&profile, "nickname"));
                    if nickname.is_empty() {
                        get(&liked_card, "creator").clone()
                    } else {
                        json!(nickname)
                    }
                };
                playlists.push(build_virtual_playlist_slice(
                    WEB_LIKED_PLAYLIST_ID,
                    "汽水我的喜欢",
                    &liked_list,
                    &json!({
                        "subscribed": false,
                        "shelfPane": "mine",
                        "owned": true,
                        "webSession": true,
                        "cover": get(&liked_card, "cover").clone(),
                        "trackCount": liked_track_count,
                        "creator": liked_creator,
                    }),
                ));
                for pl in get(&library, "playlists")
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                {
                    let id = text(get(&pl, "id"));
                    if id.is_empty() || playlists.iter().any(|item| text(get(item, "id")) == id) {
                        continue;
                    }
                    playlists.push(pl);
                }
                if !recent_list.is_empty() {
                    playlists.push(build_virtual_playlist_slice(
                        WEB_RECENT_PLAYLIST_ID,
                        "汽水最近播放",
                        &recent_list,
                        &json!({
                            "subscribed": false,
                            "shelfPane": "mine",
                            "owned": true,
                            "webSession": true,
                        }),
                    ));
                }
                playlists.push(build_feed_playlist(&Value::Array(feed_songs)));
                json!({
                    "provider": "qishui",
                    "loggedIn": true,
                    "configured": true,
                    "webSession": true,
                    "playlists": playlists,
                    "tracksPreview": liked_list.iter().take(8).cloned().collect::<Vec<_>>(),
                    "rawCount": 0,
                    "libraryErrors": get(&library, "errors").clone(),
                    "libraryReady": js_truthy(get(&library, "libraryReady")),
                    "profile": profile,
                    "userId": text(get(&library, "profile").get("userId").unwrap_or(&Value::Null)),
                    "nickname": truthy_text(get(&profile, "nickname")),
                    "avatar": truthy_text(get(&profile, "avatar")),
                })
            }
            Err(error) => {
                let mut body = session_failure(&error, status);
                if let Some(map) = body.as_object_mut() {
                    map.insert("playlists".into(), json!([]));
                }
                body
            }
        }
    } else if !js_truthy(get(status, "configured")) {
        token_required_body(status)
    } else {
        feed_unavailable_body()
    }
}

fn token_required_body(status: &Value) -> Value {
    json!({
        "provider": "qishui",
        "loggedIn": false,
        "configured": false,
        "playlists": [],
        "error": "QISHUI_TOKEN_REQUIRED",
        "message": text(get(status, "message")),
    })
}

/// token-only 分支的占位（不实现推荐流，见模块文档）。
fn feed_unavailable_body() -> Value {
    json!({
        "provider": "qishui",
        "loggedIn": false,
        "configured": true,
        "playlists": [],
        "error": "QISHUI_FEED_UNAVAILABLE",
        "message": "汽水推荐歌单暂时同步失败，请稍后重试。",
    })
}

/// `handleQishuiPlaylistTracks(playlistId, opts, cookieText)`。
pub async fn handle_playlist_tracks<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    playlist_id: &Value,
    opts: &Value,
    cookie_raw: &str,
    status: &Value,
    cache: &QishuiLibraryCache,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let mut body =
        playlist_tracks_body(io, playlist_id, opts, cookie_raw, status, cache, now_ms).await?;
    normalize_integral(&mut body);
    Ok(body)
}

async fn playlist_tracks_body<I: QishuiLibraryIo + ?Sized>(
    io: &I,
    playlist_id: &Value,
    opts: &Value,
    cookie_raw: &str,
    status: &Value,
    cache: &QishuiLibraryCache,
    now_ms: f64,
) -> Result<Value, QishuiIoError> {
    let id = strip_qishui_prefix(&text(playlist_id));
    // `Number(opts.limit) || 50`：0 / 空串 / 缺省都回落到 50，再夹到 1..50。
    let requested_limit = number_text(get(opts, "limit"));
    let limit = if requested_limit == 0.0 || requested_limit.is_nan() {
        50.0
    } else {
        requested_limit.clamp(1.0, 50.0)
    };
    let offset = number_text(get(opts, "offset")).max(0.0);

    if js_truthy(get(status, "webSession")) {
        if id == WEB_LIKED_PLAYLIST_ID || id == "liked" || id == "favorite" {
            let library = web_library(io, cookie_raw, cache, now_ms).await?;
            let all_songs: &[Value] = get(&library, "likedTracks")
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let liked_card = get(&library, "likedCard");
            if all_songs.is_empty() && !text(get(liked_card, "id")).is_empty() {
                let detail = web_playlist_tracks(
                    io,
                    &text(get(liked_card, "id")),
                    cookie_raw,
                    limit,
                    offset,
                    cache,
                    now_ms,
                )
                .await
                .ok();
                if let Some(detail) = detail {
                    if detail.get("tracks").and_then(Value::as_array).is_some() {
                        let detail_tracks: &[Value] = get(&detail, "tracks")
                            .as_array()
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        let detail_cover = {
                            let cover = text(get(liked_card, "cover"));
                            if cover.is_empty() {
                                get(&detail, "playlist")
                                    .get("cover")
                                    .cloned()
                                    .unwrap_or(Value::Null)
                            } else {
                                json!(cover)
                            }
                        };
                        let detail_track_count = {
                            let total = number_text(get(&detail, "total"));
                            if total > 0.0 {
                                json!(total)
                            } else {
                                get(liked_card, "trackCount").clone()
                            }
                        };
                        let detail_creator = get(&library, "profile")
                            .get("nickname")
                            .cloned()
                            .unwrap_or(Value::Null);
                        let playlist = build_virtual_playlist_slice(
                            WEB_LIKED_PLAYLIST_ID,
                            "汽水我的喜欢",
                            detail_tracks,
                            &json!({
                                "subscribed": false,
                                "shelfPane": "mine",
                                "owned": true,
                                "webSession": true,
                                "cover": detail_cover,
                                "trackCount": detail_track_count,
                                "creator": detail_creator,
                            }),
                        );
                        let total = {
                            let t = number_text(get(&detail, "total"));
                            if t > 0.0 {
                                t
                            } else {
                                detail_tracks.len() as f64
                            }
                        };
                        return Ok(json!({
                            "provider": "qishui",
                            "loggedIn": true,
                            "configured": true,
                            "webSession": true,
                            "playlist": playlist,
                            "tracks": detail_tracks,
                            "total": total,
                            "offset": offset,
                            "limit": limit,
                            "nextOffset": get(&detail, "nextOffset").clone(),
                            "hasMore": js_truthy(get(&detail, "hasMore")),
                        }));
                    }
                }
            }
            let tracks: Vec<Value> = all_songs
                .iter()
                .skip(offset as usize)
                .take(limit as usize)
                .cloned()
                .collect();
            let playlist = build_virtual_playlist_slice(
                WEB_LIKED_PLAYLIST_ID,
                "汽水我的喜欢",
                all_songs,
                &json!({
                    "subscribed": false,
                    "shelfPane": "mine",
                    "owned": true,
                    "webSession": true,
                    "cover": get(liked_card, "cover").clone(),
                    "trackCount": if !all_songs.is_empty() { json!(all_songs.len()) } else { get(liked_card, "trackCount").clone() },
                    "creator": get(&library, "profile").get("nickname").cloned().unwrap_or(Value::Null),
                }),
            );
            return Ok(json!({
                "provider": "qishui",
                "loggedIn": true,
                "configured": true,
                "webSession": true,
                "playlist": playlist,
                "tracks": tracks,
                "total": all_songs.len(),
                "offset": offset,
                "limit": limit,
                "nextOffset": offset + tracks.len() as f64,
                "hasMore": (offset + tracks.len() as f64) < all_songs.len() as f64,
            }));
        }
        if id == WEB_RECENT_PLAYLIST_ID || id == "recent" {
            let library = web_library(io, cookie_raw, cache, now_ms).await?;
            let all_songs: &[Value] = get(&library, "recentTracks")
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let tracks: Vec<Value> = all_songs
                .iter()
                .skip(offset as usize)
                .take(limit as usize)
                .cloned()
                .collect();
            let playlist = build_virtual_playlist_slice(
                WEB_RECENT_PLAYLIST_ID,
                "汽水最近播放",
                all_songs,
                &json!({
                    "subscribed": false,
                    "shelfPane": "mine",
                    "owned": true,
                    "webSession": true,
                }),
            );
            return Ok(json!({
                "provider": "qishui",
                "loggedIn": true,
                "configured": true,
                "webSession": true,
                "playlist": playlist,
                "tracks": tracks,
                "total": all_songs.len(),
                "offset": offset,
                "limit": limit,
                "nextOffset": offset + tracks.len() as f64,
                "hasMore": (offset + tracks.len() as f64) < all_songs.len() as f64,
            }));
        }
        if !id.is_empty() && id != QISHUI_FEED_PLAYLIST_ID && id != "feed" {
            return web_playlist_tracks(io, &id, cookie_raw, limit, offset, cache, now_ms).await;
        }
    }

    if !js_truthy(get(status, "configured")) {
        return Ok(json!({
            "provider": "qishui",
            "loggedIn": false,
            "configured": false,
            "playlist": build_feed_playlist(&Value::Array(Vec::new())),
            "tracks": [],
            "total": 0,
            "error": "QISHUI_TOKEN_REQUIRED",
            "message": text(get(status, "message")),
        }));
    }
    if !id.is_empty() && id != QISHUI_FEED_PLAYLIST_ID && id != "feed" {
        return Ok(json!({
            "provider": "qishui",
            "loggedIn": true,
            "configured": true,
            "playlist": build_feed_playlist(&Value::Array(Vec::new())),
            "tracks": [],
            "total": 0,
            "error": "QISHUI_PLAYLIST_NOT_FOUND",
            "message": "当前汽水接入只支持官方推荐歌单。",
        }));
    }
    Ok(json!({
        "provider": "qishui",
        "loggedIn": false,
        "configured": true,
        "playlist": build_feed_playlist(&Value::Array(Vec::new())),
        "tracks": [],
        "total": 0,
        "playlistCount": 0,
        "error": "QISHUI_FEED_UNAVAILABLE",
        "message": "汽水推荐歌单暂时同步失败，请稍后重试。",
    }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn cookie_normalization_falls_back_to_raw_text() {
        assert_eq!(normalize_qishui_cookie("sessionid=abc"), "sessionid=abc");
        assert_eq!(
            normalize_qishui_cookie("  token-only-value  "),
            "token-only-value"
        );
    }

    #[test]
    fn pc_app_params_match_js_order_and_skip_empty_values_in_url() {
        let params = pc_app_params(&[("playlist_id", json!("pl-1"))], 1_735_689_600_000.0);
        let url = url_with_params("https://api.qishui.com/luna/pc/playlist/detail", &params);
        assert!(url.contains("aid=386088"));
        assert!(url.contains("device_id=1735689600000"));
        assert!(url.contains("tz_name=Asia%2FShanghai"));
        assert!(url.contains("playlist_id=pl-1"));
        assert!(!url.contains("sim_region"));
        assert!(!url.contains("resolution"));
    }

    #[test]
    fn strip_qishui_prefix_handles_the_js_regex() {
        assert_eq!(strip_qishui_prefix("qishui:pl-1"), "pl-1");
        assert_eq!(strip_qishui_prefix("QISHUI:pl-1"), "pl-1");
        assert_eq!(strip_qishui_prefix("pl-1"), "pl-1");
        assert_eq!(strip_qishui_prefix("  qishui-liked "), "qishui-liked");
    }

    #[test]
    fn pc_status_error_maps_code_and_message() {
        let payload = json!({ "status_code": 1000016, "message": "session expired" });
        let error = pc_status_error(&payload, "QISHUI_WEB_REQUEST_FAILED").expect("有错误");
        assert_eq!(error.code.as_deref(), Some("QISHUI_PC_API_1000016"));
        assert_eq!(error.status, Some(1000016.0));
        assert_eq!(error.message, "session expired");
        assert!(pc_status_error(&json!({ "status_code": 0 }), "x").is_none());
    }
}
