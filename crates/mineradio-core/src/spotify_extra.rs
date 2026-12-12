//! Spotify 走 Web API 的 14 条 partner 路由（搜索/推荐/歌单/专辑/收藏/写操作/链接/歌词）。
//!
//! 与 JS 的关系：`server/spotify-api.js` 里这些 handler 先试 pathfinder（`withSpotifyPartner`），
//! 失败才落 Web API。pathfinder 需要 Spotify 官方客户端的持久化查询哈希与配套会话，这一刀
//! **只移植 Web API 路径**；pathfinder 视为不可用，录制器把它打桩成失败，回放钉住的就是
//! "降级之后"的行为。`/v1` 的令牌刷新、429 冷却在 server 侧实现，核心只拿到已经可用的令牌。
//!
//! 与 JS 的刻意偏差（都写在函数注释里）：
//! - 搜索的两分钟缓存/并发去重不搬：同参数重复调用会再打一次上游，结果不变；
//! - 429 重试/退避不搬：交给 server 的 `SpotifyWebIo` 实现（它本来就管令牌与限流）；
//! - `handleSpotifyStatus()` 的 profile 后台刷新不搬：信息来自宿主传入的 `profile`。
//!
//! 所有函数只做编排与映射：HTTP 由 [`SpotifyWebIo`] 注入，时间由 [`SpotifyContext::now_ms`]
//! 注入，测试才能逐字节回放。

use serde_json::{json, Map, Value};

use crate::js;
use crate::spotify_mapping::{
    apply_playlist_track_counts, dedupe_songs, error_details, library_uri, liked_playlist_card,
    map_spotify_playlist, map_spotify_track, playlist_counts_missing, spotify_image, wait_label,
};

/// `SPOTIFY_SEARCH_LIMIT_MAX`。
const SEARCH_LIMIT_MAX: usize = 10;
/// `SPOTIFY_PLAYLIST_PAGE_LIMIT`。
const PLAYLIST_PAGE_LIMIT: usize = 50;
/// `SPOTIFY_LIKED_PLAYLIST_ID`。
pub const LIKED_PLAYLIST_ID: &str = "spotify-liked";
const DEFAULT_MARKET: &str = "US";

// ---------------------------------------------------------------- 注入面

/// 一次 Web API 读取。
#[derive(Debug, Clone, PartialEq)]
pub struct SpotifyGet {
    /// 形如 `/v1/search`（完整 URL 由宿主拼）。
    pub path: String,
    pub params: Vec<(String, String)>,
    pub timeout_ms: u64,
}

/// 一次 Web API 写操作。
#[derive(Debug, Clone, PartialEq)]
pub struct SpotifyWrite {
    pub method: String,
    pub path: String,
    pub params: Vec<(String, String)>,
    pub body: Option<Value>,
    pub timeout_ms: u64,
}

/// Web API 失败。`body` 保留上游原文，`error_details` 才能解析出
/// `spotifyApiMessage` / `quotaExceeded` / `retryAfter` 那些字段。
#[derive(Debug, Clone)]
pub struct SpotifyApiError {
    pub status_code: Option<u16>,
    pub message: String,
    pub body: Option<String>,
    pub code: Option<String>,
    pub retry_after_ms: Option<f64>,
}

impl SpotifyApiError {
    pub fn new(message: impl Into<String>) -> Self {
        SpotifyApiError {
            status_code: None,
            message: message.into(),
            body: None,
            code: None,
            retry_after_ms: None,
        }
    }

    /// 落成 `spotifyErrorDetails` 认的 JS 错误形状。
    pub fn to_js_error(&self) -> Value {
        let mut map = Map::new();
        if let Some(status) = self.status_code {
            map.insert("statusCode".to_string(), json!(status));
        }
        map.insert("message".to_string(), json!(self.message));
        if let Some(code) = &self.code {
            map.insert("code".to_string(), json!(code));
        }
        if let Some(body) = &self.body {
            map.insert("body".to_string(), json!(body));
        }
        if let Some(retry) = self.retry_after_ms {
            map.insert("retryAfterMs".to_string(), json!(retry));
        }
        Value::Object(map)
    }

    pub fn details(&self) -> Value {
        error_details(&self.to_js_error())
    }
}

/// 宿主注入：Web API 的 GET / 写操作。
#[allow(async_fn_in_trait)]
pub trait SpotifyWebIo {
    async fn get(&self, request: &SpotifyGet) -> Result<Value, SpotifyApiError>;
    async fn send(&self, request: &SpotifyWrite) -> Result<Value, SpotifyApiError>;
}

/// 一次调用需要的本地上下文。
#[derive(Debug, Clone, Default)]
pub struct SpotifyContext {
    /// `handleSpotifyStatus()` 的形状（配置 + 能力 + 提示语）。
    pub status: Value,
    /// `getSpotifyProfile()` 的形状；没拿到时给空对象，映射会回退成 "Spotify"。
    pub profile: Value,
    /// 令牌里的 scope 列表（写操作与 403 判定用）。
    pub scopes: Vec<String>,
    pub now_ms: f64,
}

impl SpotifyContext {
    pub fn logged_in(&self) -> bool {
        js::js_truthy(self.status.get("loggedIn").unwrap_or(&Value::Null))
    }

    pub fn market(&self) -> String {
        let market = text(self.status.get("market"));
        if market.is_empty() {
            DEFAULT_MARKET.to_string()
        } else {
            market
        }
    }

    pub fn status_text(&self, key: &str) -> String {
        text(self.status.get(key))
    }

    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|item| item == scope)
    }
}

/// 写操作失败（路由层要按 `code` / `statusCode` 拼错误体）。
#[derive(Debug, Clone)]
pub struct SpotifyActionError {
    pub code: String,
    pub message: String,
    pub status_code: u16,
    pub missing_scopes: Vec<String>,
    pub details: Box<Value>,
}

impl SpotifyActionError {
    fn new(code: &str, status_code: u16) -> Self {
        SpotifyActionError {
            code: code.to_string(),
            message: code.to_string(),
            status_code,
            missing_scopes: Vec::new(),
            details: Box::new(Value::Object(Map::new())),
        }
    }
}

// ---------------------------------------------------------------- 小工具

/// `String(value || '')`。
fn text(value: Option<&Value>) -> String {
    match value {
        Some(value) if js::js_truthy(value) => js::js_string(value),
        _ => String::new(),
    }
}

/// `Number(value || 0)`。
fn number(value: Option<&Value>) -> f64 {
    match value {
        Some(value) if js::js_truthy(value) => js::js_number(value),
        _ => 0.0,
    }
}

/// `Math.max(min, Math.min(max, Number(value) || fallback))`。
fn clamp(value: Option<&Value>, min: f64, max: f64, fallback: f64) -> f64 {
    let parsed = number(value);
    let parsed = if parsed.is_nan() || parsed == 0.0 {
        fallback
    } else {
        parsed
    };
    parsed.max(min).min(max)
}

/// 整数落成 JSON 整数，避免 `2.0` 出现在契约里。
fn int_json(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn get_str<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

fn array_of(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items.clone(),
        _ => Vec::new(),
    }
}

fn merge_into(base: &mut Map<String, Value>, extra: &Value) {
    if let Value::Object(map) = extra {
        for (key, value) in map {
            base.insert(key.clone(), value.clone());
        }
    }
}

// ---------------------------------------------------------------- 搜索

/// `handleSpotifySearch`：`/v1/search` 循环取页。
pub async fn handle_search<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    keywords: &str,
    limit: f64,
    offset: f64,
) -> Value {
    let keywords = keywords.trim().to_string();
    let limit = clamp(Some(&json!(limit)), 1.0, 20.0, 8.0);
    let offset = js::js_number(&json!(offset)).max(0.0);
    let configured = js::js_truthy(get_str(&ctx.status, "configured"));
    if keywords.is_empty() {
        return json!({
            "provider": "spotify",
            "configured": configured,
            "songs": [],
            "message": ctx.status_text("message"),
        });
    }
    if !js::js_truthy(
        get_str(&ctx.status, "capabilities")
            .get("search")
            .unwrap_or(&Value::Null),
    ) {
        let missing = get_str(&ctx.status, "oauthMissing");
        let missing = if matches!(missing, Value::Array(items) if !items.is_empty()) {
            missing.clone()
        } else {
            get_str(&ctx.status, "missing").clone()
        };
        return json!({
            "provider": "spotify",
            "configured": configured,
            "songs": [],
            "error": "SPOTIFY_AUTH_REQUIRED",
            "reason": "missing_spotify_auth",
            "message": ctx.status_text("message"),
            "missing": missing,
        });
    }

    let market = ctx.market();
    let mut pages: Vec<Value> = Vec::new();
    let mut page_offset = offset;
    let mut has_more = false;
    let mut total = 0.0_f64;
    while (pages.len() as f64) < limit {
        let page_limit = SEARCH_LIMIT_MAX
            .min((limit - pages.len() as f64) as usize)
            .max(1);
        let request = SpotifyGet {
            path: "/v1/search".to_string(),
            params: vec![
                ("q".to_string(), keywords.clone()),
                ("type".to_string(), "track".to_string()),
                ("market".to_string(), market.clone()),
                ("limit".to_string(), page_limit.to_string()),
                ("offset".to_string(), (page_offset as i64).to_string()),
            ],
            timeout_ms: 9000,
        };
        let json = match io.get(&request).await {
            Ok(value) => value,
            Err(error) => return search_error_body(&error),
        };
        let tracks = get_str(&json, "tracks");
        let items = array_of(get_str(tracks, "items"));
        pages.extend(items.iter().cloned());
        total = number(Some(get_str(tracks, "total"))).max(total.min(0.0));
        if total == 0.0 {
            total = number(Some(get_str(tracks, "total")));
        }
        has_more = js::js_truthy(get_str(tracks, "next"));
        if items.is_empty() || !has_more {
            break;
        }
        page_offset += items.len() as f64;
    }

    let mut songs = Vec::new();
    for (index, item) in pages.iter().enumerate() {
        if let Some(song) = map_spotify_track(item, index as f64, &keywords) {
            songs.push(song);
        }
    }
    let songs = dedupe_songs(&Value::Array(songs));
    let songs: Vec<Value> = match songs {
        Value::Array(items) => items.into_iter().take(limit as usize).collect(),
        _ => Vec::new(),
    };
    let empty = songs.is_empty();
    json!({
        "provider": "spotify",
        "configured": true,
        "market": market,
        "songs": songs,
        "rawCount": pages.len(),
        "total": int_json(total),
        "offset": int_json(offset),
        "limit": int_json(limit),
        "nextOffset": int_json(offset + pages.len() as f64),
        "hasMore": has_more,
        "message": if empty { "Spotify 没有返回匹配结果。" } else { "" },
    })
}

fn search_error_body(error: &SpotifyApiError) -> Value {
    json!({
        "provider": "spotify",
        "configured": false,
        "error": error.message,
        "songs": [],
    })
}

// ---------------------------------------------------------------- 推荐

/// `handleSpotifyRecommendations`：常听（`user-top-read`）→ 喜欢（`user-library-read`）。
pub async fn handle_recommendations<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    limit: f64,
) -> Value {
    let limit = clamp(Some(&json!(limit)), 1.0, SEARCH_LIMIT_MAX as f64, 10.0);
    if !js::js_truthy(get_str(&ctx.status, "tokenConfigured")) {
        return json!({
            "provider": "spotify",
            "loggedIn": false,
            "songs": [],
            "mode": "unavailable",
            "provenance": "spotify-web-api",
            "error": "SPOTIFY_AUTH_REQUIRED",
            "message": "连接 Spotify 后显示你的常听歌曲。",
        });
    }

    let mut items: Vec<Value> = Vec::new();
    let mut mode = String::new();
    if ctx.has_scope("user-top-read") {
        let request = SpotifyGet {
            path: "/v1/me/top/tracks".to_string(),
            params: vec![
                ("limit".to_string(), (limit as i64).to_string()),
                ("offset".to_string(), "0".to_string()),
                ("time_range".to_string(), "medium_term".to_string()),
            ],
            timeout_ms: 9000,
        };
        if let Ok(json) = io.get(&request).await {
            items = array_of(get_str(&json, "items"));
            mode = "personal-top".to_string();
        }
    }
    if items.is_empty() && ctx.has_scope("user-library-read") {
        let request = SpotifyGet {
            path: "/v1/me/tracks".to_string(),
            params: vec![
                ("limit".to_string(), (limit as i64).to_string()),
                ("offset".to_string(), "0".to_string()),
                ("market".to_string(), ctx.market()),
            ],
            timeout_ms: 9000,
        };
        if let Ok(json) = io.get(&request).await {
            items = array_of(get_str(&json, "items"));
            mode = "liked-affinity".to_string();
        }
    }

    let mut songs = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if let Some(song) = map_spotify_track(item, index as f64, "personal") {
            songs.push(song);
        }
    }
    let songs = dedupe_songs(&Value::Array(songs));
    let songs: Vec<Value> = match songs {
        Value::Array(items) => items.into_iter().take(limit as usize).collect(),
        _ => Vec::new(),
    };
    let empty = songs.is_empty();
    json!({
        "provider": "spotify",
        "loggedIn": true,
        "songs": songs,
        "mode": if mode.is_empty() { "unavailable".to_string() } else { mode },
        "provenance": "spotify-web-api",
        "updatedAt": int_json(ctx.now_ms),
        "message": if empty { "当前授权没有可读取的常听或喜欢歌曲；重新连接 Spotify 可启用个人推荐。" } else { "" },
    })
}

// ---------------------------------------------------------------- 我的歌单

/// `handleSpotifyUserPlaylists`：`/v1/me/playlists` 分页 + 喜欢的歌手卡。
pub async fn handle_user_playlists<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    limit: f64,
    offset: f64,
) -> Value {
    if js::js_truthy(get_str(&ctx.status, "rateLimited")) {
        let retry = number(Some(get_str(&ctx.status, "retryAfterSeconds")));
        return json!({
            "provider": "spotify",
            "loggedIn": js::js_truthy(get_str(&ctx.status, "tokenConfigured")),
            "playlists": [],
            "total": 0,
            "offset": 0,
            "limit": 0,
            "nextOffset": 0,
            "hasMore": false,
            "partial": true,
            "authExpired": false,
            "rateLimited": true,
            "retryAfterSeconds": int_json(retry),
            "error": "SPOTIFY_RATE_LIMITED",
            "message": format!("Spotify 接口正在限流，约 {}后自动重试。", wait_label(&json!(retry))),
        });
    }
    if !ctx.logged_in() {
        return json!({
            "provider": "spotify",
            "loggedIn": false,
            "playlists": [],
            "message": ctx.status_text("message"),
            "error": ctx.status_text("error"),
        });
    }

    let max_total = clamp(Some(&json!(limit)), 1.0, 500.0, 300.0);
    let start_offset = js::js_number(&json!(offset)).max(0.0);
    let mut playlists: Vec<Value> = Vec::new();
    let mut page_offset = start_offset;
    let mut playlist_error: Option<Value> = None;
    let mut remote_total = 0.0_f64;
    let mut has_remote_more = false;
    loop {
        if playlists.len() as f64 >= max_total {
            break;
        }
        let page_limit = PLAYLIST_PAGE_LIMIT
            .min((max_total - playlists.len() as f64) as usize)
            .max(1);
        let request = SpotifyGet {
            path: "/v1/me/playlists".to_string(),
            params: vec![
                ("limit".to_string(), page_limit.to_string()),
                ("offset".to_string(), (page_offset as i64).to_string()),
            ],
            timeout_ms: 9000,
        };
        match io.get(&request).await {
            Ok(json) => {
                let items = array_of(get_str(&json, "items"));
                for item in &items {
                    if let Some(card) = map_spotify_playlist(item, &ctx.profile) {
                        playlists.push(card);
                    }
                }
                remote_total = {
                    let total = number(Some(get_str(&json, "total")));
                    if total != 0.0 {
                        total
                    } else {
                        remote_total
                    }
                };
                has_remote_more = js::js_truthy(get_str(&json, "next"));
                if items.is_empty() || items.len() < page_limit || !has_remote_more {
                    break;
                }
                page_offset += items.len() as f64;
            }
            Err(error) => {
                playlist_error = Some(error.details());
                break;
            }
        }
    }

    // 整页都没曲目数时补一次（只补这一页）。
    if playlist_counts_missing(&Value::Array(playlists.clone())) {
        let request = SpotifyGet {
            path: "/v1/me/playlists".to_string(),
            params: vec![
                (
                    "limit".to_string(),
                    (PLAYLIST_PAGE_LIMIT.min(playlists.len().max(20)) as i64).to_string(),
                ),
                ("offset".to_string(), (start_offset as i64).to_string()),
            ],
            timeout_ms: 8000,
        };
        if let Ok(json) = io.get(&request).await {
            let (filled, _) = apply_playlist_track_counts(
                &Value::Array(playlists.clone()),
                get_str(&json, "items"),
            );
            playlists = match filled {
                Value::Array(items) => items,
                _ => playlists,
            };
        }
    }

    // 喜欢的歌手卡：第一首的封面 + 总数。
    let head = {
        let request = SpotifyGet {
            path: "/v1/me/tracks".to_string(),
            params: vec![
                ("limit".to_string(), "1".to_string()),
                ("offset".to_string(), "0".to_string()),
                ("market".to_string(), ctx.market()),
            ],
            timeout_ms: 9000,
        };
        match io.get(&request).await {
            Ok(json) => {
                let items = array_of(get_str(&json, "items"));
                let first = items.first().map(|item| get_str(item, "track")).cloned();
                let cover = first
                    .as_ref()
                    .map(|track| spotify_image(get_str(get_str(track, "album"), "images")))
                    .unwrap_or_default();
                json!({ "cover": cover, "total": int_json(number(Some(get_str(&json, "total")))) })
            }
            Err(error) => {
                let details = error.details();
                json!({
                    "cover": "",
                    "total": 0,
                    "error": get_str(&details, "error").clone(),
                    "message": get_str(&details, "message").clone(),
                })
            }
        }
    };
    let liked_card = if head.get("error").is_some() {
        let mut card = liked_playlist_card(&ctx.profile, &json!({ "cover": "", "total": 0 }));
        if let Value::Object(map) = &mut card {
            map.insert("warning".to_string(), get_str(&head, "message").clone());
            map.insert("error".to_string(), get_str(&head, "error").clone());
            map.insert("message".to_string(), get_str(&head, "message").clone());
        }
        card
    } else {
        liked_playlist_card(&ctx.profile, &head)
    };

    let next_offset = start_offset + playlists.len() as f64;
    let total = playlists.len() as f64 + start_offset;
    let total = total.max(remote_total) + 1.0;
    let mut cards: Vec<Value> = Vec::new();
    if start_offset == 0.0 {
        cards.push(liked_card);
    }
    cards.extend(playlists.iter().cloned());

    let (error, message) = match &playlist_error {
        Some(details) => (text(details.get("error")), text(details.get("message"))),
        None => (String::new(), String::new()),
    };
    json!({
        "provider": "spotify",
        "loggedIn": true,
        "userId": text(ctx.profile.get("id")),
        "playlists": cards,
        "total": int_json(total),
        "offset": int_json(start_offset),
        "limit": int_json(max_total),
        "nextOffset": int_json(next_offset),
        "hasMore": has_remote_more && next_offset < total,
        "partial": true,
        "error": error,
        "message": message,
    })
}

// ---------------------------------------------------------------- 歌单曲目

/// `handleSpotifyPlaylistTracks`：喜欢的歌 → `/me/tracks`，普通歌单 → `/playlists/{id}/items`。
pub async fn handle_playlist_tracks<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    playlist_id: &str,
    limit: f64,
    offset: f64,
    market: &str,
) -> Value {
    let playlist_id = playlist_id.trim().to_string();
    if !ctx.logged_in() {
        return json!({
            "provider": "spotify",
            "loggedIn": false,
            "playlist": { "id": playlist_id, "provider": "spotify", "name": "" },
            "tracks": [],
            "message": ctx.status_text("message"),
            "error": ctx.status_text("error"),
        });
    }
    let limit = clamp(Some(&json!(limit)), 1.0, PLAYLIST_PAGE_LIMIT as f64, 48.0);
    let offset = js::js_number(&json!(offset)).max(0.0);
    let market = {
        let trimmed = market.trim();
        if trimmed.is_empty() {
            let status_market = ctx.market();
            if status_market.is_empty() {
                DEFAULT_MARKET.to_string()
            } else {
                status_market
            }
        } else {
            trimmed.to_string()
        }
    };
    let liked =
        playlist_id.is_empty() || playlist_id == LIKED_PLAYLIST_ID || playlist_id == "liked";
    if liked {
        let request = SpotifyGet {
            path: "/v1/me/tracks".to_string(),
            params: vec![
                ("limit".to_string(), (limit as i64).to_string()),
                ("offset".to_string(), (offset as i64).to_string()),
                ("market".to_string(), market),
            ],
            timeout_ms: 12000,
        };
        let json = match io.get(&request).await {
            Ok(value) => value,
            Err(error) => {
                let mut map = Map::new();
                map.insert("provider".to_string(), json!("spotify"));
                map.insert("loggedIn".to_string(), json!(true));
                map.insert(
                    "playlist".to_string(),
                    json!({ "provider": "spotify", "id": LIKED_PLAYLIST_ID, "name": "Spotify 喜欢的歌曲", "trackCount": 0 }),
                );
                map.insert("tracks".to_string(), json!([]));
                map.insert("total".to_string(), json!(0));
                map.insert("offset".to_string(), int_json(offset));
                map.insert("limit".to_string(), int_json(limit));
                map.insert("nextOffset".to_string(), int_json(offset));
                map.insert("hasMore".to_string(), json!(false));
                map.insert("partial".to_string(), json!(true));
                merge_into(&mut map, &error.details());
                return Value::Object(map);
            }
        };
        let items = array_of(get_str(&json, "items"));
        let mut tracks = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if let Some(track) =
                map_spotify_track(get_str(item, "track"), offset + index as f64, "liked")
            {
                tracks.push(track);
            }
        }
        let total = number(Some(get_str(&json, "total")));
        let total = if total != 0.0 {
            total
        } else {
            tracks.len() as f64
        };
        return json!({
            "provider": "spotify",
            "loggedIn": true,
            "playlist": {
                "provider": "spotify",
                "id": LIKED_PLAYLIST_ID,
                "name": "Spotify 喜欢的歌曲",
                "trackCount": int_json(total),
            },
            "tracks": tracks,
            "total": int_json(total),
            "offset": int_json(offset),
            "limit": int_json(limit),
            "nextOffset": int_json(offset + items.len() as f64),
            "hasMore": items.len() as f64 >= limit,
            "partial": true,
        });
    }

    let encoded = urlencoding_encode(&playlist_id);
    let request = SpotifyGet {
        path: format!("/v1/playlists/{encoded}/items"),
        params: vec![
            ("limit".to_string(), (limit as i64).to_string()),
            ("offset".to_string(), (offset as i64).to_string()),
            ("market".to_string(), market),
        ],
        timeout_ms: 12000,
    };
    let json = match io.get(&request).await {
        Ok(value) => value,
        Err(error) => {
            let mut map = Map::new();
            map.insert("provider".to_string(), json!("spotify"));
            map.insert("loggedIn".to_string(), json!(true));
            map.insert(
                "playlist".to_string(),
                json!({ "provider": "spotify", "id": playlist_id, "name": "", "trackCount": 0 }),
            );
            map.insert("tracks".to_string(), json!([]));
            map.insert("total".to_string(), json!(0));
            map.insert("offset".to_string(), int_json(offset));
            map.insert("limit".to_string(), int_json(limit));
            map.insert("nextOffset".to_string(), int_json(offset));
            map.insert("hasMore".to_string(), json!(false));
            map.insert("partial".to_string(), json!(true));
            merge_into(&mut map, &error.details());
            if error.status_code == Some(403) {
                let required = ["playlist-read-private", "playlist-read-collaborative"];
                let missing: Vec<Value> = required
                    .iter()
                    .filter(|scope| !ctx.has_scope(scope))
                    .map(|scope| json!(scope))
                    .collect();
                if !missing.is_empty() {
                    map.insert(
                        "message".to_string(),
                        json!("Spotify 当前授权缺少歌单读取范围，请在账号页重新授权后再试。"),
                    );
                    map.insert(
                        "error".to_string(),
                        json!("SPOTIFY_PLAYLIST_SCOPE_REQUIRED"),
                    );
                    map.insert("missingScopes".to_string(), Value::Array(missing));
                    return Value::Object(map);
                }
                map.insert("message".to_string(), json!("Spotify 当前只允许展开本账号自己创建或参与协作的歌单；关注的他人歌单只能同步名称和封面。"));
                map.insert(
                    "error".to_string(),
                    json!("SPOTIFY_PLAYLIST_ITEMS_RESTRICTED"),
                );
                return Value::Object(map);
            }
            merge_into(&mut map, &error.details());
            return Value::Object(map);
        }
    };
    let items = array_of(get_str(&json, "items"));
    let mut tracks = Vec::new();
    for (index, entry) in items.iter().enumerate() {
        let item = {
            let direct = get_str(entry, "item");
            if !direct.is_null() {
                direct
            } else {
                get_str(entry, "track")
            }
        };
        let is_track = match item.get("type") {
            Some(Value::String(kind)) => kind == "track",
            _ => true,
        };
        if !is_track {
            continue;
        }
        if let Some(track) = map_spotify_track(item, offset + index as f64, &playlist_id) {
            tracks.push(track);
        }
    }
    let total = number(Some(get_str(&json, "total")));
    let total = if total != 0.0 {
        total
    } else {
        tracks.len() as f64
    };
    json!({
        "provider": "spotify",
        "loggedIn": true,
        "playlist": {
            "provider": "spotify",
            "id": playlist_id,
            "name": "",
            "trackCount": int_json(total),
        },
        "tracks": tracks,
        "total": int_json(total),
        "offset": int_json(offset),
        "limit": int_json(limit),
        "nextOffset": int_json(offset + items.len() as f64),
        "hasMore": js::js_truthy(get_str(&json, "next")),
        "partial": true,
    })
}

/// `encodeURIComponent`（只处理 path 段里可能出现的字符，Spotify id 是 base62）。
fn urlencoding_encode(value: &str) -> String {
    value
        .chars()
        .map(|ch| match ch {
            'A'..='Z'
            | 'a'..='z'
            | '0'..='9'
            | '-'
            | '_'
            | '.'
            | '!'
            | '~'
            | '*'
            | '\''
            | '('
            | ')' => ch.to_string(),
            _ => {
                let mut buf = [0u8; 4];
                ch.encode_utf8(&mut buf)
                    .bytes()
                    .map(|byte| format!("%{byte:02X}"))
                    .collect()
            }
        })
        .collect()
}

// ---------------------------------------------------------------- 专辑

/// `handleSpotifyAlbumDetail`：`/albums/{id}` + 继续翻 `/albums/{id}/tracks`。
pub async fn handle_album_detail<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    album_id: &str,
    limit: f64,
    market: &str,
) -> Value {
    let id = album_id.trim().to_string();
    let limit = clamp(Some(&json!(limit)), 1.0, 100.0, 80.0);
    let market = {
        let trimmed = market.trim();
        if trimmed.is_empty() {
            ctx.market()
        } else {
            trimmed.to_string()
        }
    };
    if id.is_empty() {
        return json!({
            "provider": "spotify",
            "error": "MISSING_ALBUM_ID",
            "album": null,
            "songs": [],
        });
    }
    let encoded = urlencoding_encode(&id);
    let mut params: Vec<(String, String)> = Vec::new();
    if !market.is_empty() {
        params.push(("market".to_string(), market.clone()));
    }
    let request = SpotifyGet {
        path: format!("/v1/albums/{encoded}"),
        params,
        timeout_ms: 12000,
    };
    let album = match io.get(&request).await {
        Ok(value) => value,
        Err(error) => {
            let mut map = Map::new();
            map.insert("provider".to_string(), json!("spotify"));
            map.insert("error".to_string(), json!(error.message));
            map.insert("album".to_string(), Value::Null);
            map.insert("songs".to_string(), json!([]));
            return Value::Object(map);
        }
    };
    let album_id = {
        let raw = text(album.get("id"));
        if raw.is_empty() {
            encoded.clone()
        } else {
            raw
        }
    };
    let artists = array_of(get_str(&album, "artists"));
    let artist_names = artists
        .iter()
        .map(|artist| text(artist.get("name")))
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    let artist_entries: Vec<Value> = artists
        .iter()
        .filter(|artist| !text(artist.get("name")).is_empty())
        .map(|artist| {
            json!({
                "id": text(artist.get("id")),
                "name": text(artist.get("name")),
                "uri": text(artist.get("uri")),
            })
        })
        .collect();
    let album_info = json!({
        "provider": "spotify",
        "id": album_id,
        "albumId": album_id,
        "name": text(album.get("name")),
        "artist": artist_names,
        "artists": artist_entries,
        "cover": spotify_image(get_str(&album, "images")),
        "releaseDate": text(album.get("release_date")),
        "trackCount": int_json(number(Some(get_str(&album, "total_tracks")))),
        "spotifyUrl": text(get_str(&album, "external_urls").get("spotify")),
        "spotifyUri": text(album.get("uri")),
    });
    let tracks_field = get_str(&album, "tracks");
    let mut items = array_of(get_str(tracks_field, "items"));
    let mut offset = items.len() as f64;
    while (items.len() as f64) < limit && !text(tracks_field.get("next")).is_empty() {
        let page_limit = 50_usize.min((limit - items.len() as f64) as usize).max(1);
        let mut params = vec![
            ("limit".to_string(), page_limit.to_string()),
            ("offset".to_string(), (offset as i64).to_string()),
        ];
        if !market.is_empty() {
            params.push(("market".to_string(), market.clone()));
        }
        let request = SpotifyGet {
            path: format!("/v1/albums/{encoded}/tracks"),
            params,
            timeout_ms: 12000,
        };
        let page = match io.get(&request).await {
            Ok(value) => value,
            Err(_) => break,
        };
        let page_items = array_of(get_str(&page, "items"));
        items.extend(page_items.iter().cloned());
        offset += page_items.len() as f64;
        if text(page.get("next")).is_empty() || page_items.is_empty() {
            break;
        }
    }
    let album_name = text(album.get("name"));
    let album_uri = text(album.get("uri"));
    let mut songs = Vec::new();
    for (index, item) in items.iter().take(limit as usize).enumerate() {
        let mut track = item.clone();
        if let Value::Object(map) = &mut track {
            map.insert(
                "album".to_string(),
                json!({
                    "id": text(album.get("id")),
                    "name": album_name,
                    "uri": album_uri,
                    "images": get_str(&album, "images").clone(),
                }),
            );
        }
        if let Some(song) = map_spotify_track(&track, index as f64, &format!("album:{id}")) {
            songs.push(song);
        }
    }
    let track_count = number(Some(get_str(&album, "total_tracks")));
    let total = if track_count != 0.0 {
        track_count
    } else {
        songs.len() as f64
    };
    json!({
        "provider": "spotify",
        "album": album_info,
        "songs": songs,
        "total": int_json(total),
    })
}

// ---------------------------------------------------------------- 收藏

/// `handleSpotifyLibraryCheck`：`/me/library/contains`。
pub async fn handle_library_check<I: SpotifyWebIo + ?Sized>(
    io: &I,
    kind: &str,
    values: &Value,
) -> Result<Value, SpotifyApiError> {
    let raw = match values {
        Value::Array(items) => items.clone(),
        other => {
            let text = text(Some(other));
            text.split(',').map(|item| json!(item)).collect()
        }
    };
    let mut pairs: Vec<(String, String)> = Vec::new();
    for value in &raw {
        let (id, uri) = if matches!(value, Value::Object(_)) {
            let id = {
                let candidate = [
                    text(value.get("spotifyId")),
                    text(value.get("providerSongId")),
                    text(value.get("albumId")),
                    text(value.get("id")),
                    text(value.get("spotifyUri")),
                    text(value.get("uri")),
                ];
                candidate
                    .into_iter()
                    .find(|item| !item.is_empty())
                    .unwrap_or_default()
            };
            (id.trim().to_string(), library_uri(&json!(kind), value))
        } else {
            let text = text(Some(value));
            (text.trim().to_string(), library_uri(&json!(kind), value))
        };
        if !id.is_empty() && !uri.is_empty() {
            pairs.push((id, uri));
        }
    }
    pairs.truncate(40);
    if pairs.is_empty() {
        return Ok(json!({ "provider": "spotify", "ids": [], "liked": {} }));
    }
    let uris = pairs
        .iter()
        .map(|(_, uri)| uri.clone())
        .collect::<Vec<_>>()
        .join(",");
    let request = SpotifyGet {
        path: "/v1/me/library/contains".to_string(),
        params: vec![("uris".to_string(), uris)],
        timeout_ms: 9000,
    };
    let result = io.get(&request).await?;
    let values = array_of(&result);
    let mut liked = Map::new();
    for (index, (id, _)) in pairs.iter().enumerate() {
        let value = values.get(index).map(js::js_truthy).unwrap_or(false);
        liked.insert(id.clone(), json!(value));
    }
    let ids: Vec<Value> = pairs.iter().map(|(id, _)| json!(id)).collect();
    Ok(json!({
        "provider": "spotify",
        "loggedIn": true,
        "ids": ids,
        "liked": Value::Object(liked),
    }))
}

/// `handleSpotifyLibrarySet`：`PUT/DELETE /me/library`。
pub async fn handle_library_set<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    kind: &str,
    value: &Value,
    saved: bool,
) -> Result<Value, SpotifyActionError> {
    let uri = library_uri(&json!(kind), value);
    if uri.is_empty() {
        let mut error = SpotifyActionError::new("SPOTIFY_ITEM_ID_REQUIRED", 500);
        error.message = "SPOTIFY_ITEM_ID_REQUIRED".to_string();
        return Err(error);
    }
    if !ctx.has_scope("user-library-modify") {
        let mut error = SpotifyActionError::new("SPOTIFY_WRITE_SCOPE_REQUIRED", 403);
        error.message = "SPOTIFY_WRITE_SCOPE_REQUIRED".to_string();
        error.missing_scopes = vec!["user-library-modify".to_string()];
        return Err(error);
    }
    let request = SpotifyWrite {
        method: if saved {
            "PUT".to_string()
        } else {
            "DELETE".to_string()
        },
        path: "/v1/me/library".to_string(),
        params: vec![("uris".to_string(), uri.clone())],
        body: None,
        timeout_ms: 9000,
    };
    io.send(&request).await.map_err(action_error_from_api)?;
    Ok(json!({
        "provider": "spotify",
        "loggedIn": true,
        "id": uri.rsplit(':').next().unwrap_or_default(),
        "uri": uri,
        "liked": saved,
        "saved": saved,
        "success": true,
    }))
}

fn action_error_from_api(error: SpotifyApiError) -> SpotifyActionError {
    SpotifyActionError {
        code: error.code.clone().unwrap_or_else(|| error.message.clone()),
        message: error.message.clone(),
        status_code: error.status_code.unwrap_or(500),
        missing_scopes: Vec::new(),
        details: Box::new(error.details()),
    }
}

// ---------------------------------------------------------------- 写操作

/// `handleSpotifyPlaylistAddSong`。
pub async fn handle_playlist_add_song<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    playlist_id: &str,
    song: &Value,
) -> Result<Value, SpotifyActionError> {
    let mut playlist_id = playlist_id.trim().to_string();
    if let Some(stripped) = playlist_id.strip_prefix("spotify:") {
        playlist_id = stripped.to_string();
    }
    let uri = library_uri(&json!("track"), song);
    if playlist_id.is_empty() || uri.is_empty() {
        let mut error = SpotifyActionError::new("SPOTIFY_PLAYLIST_OR_TRACK_REQUIRED", 500);
        error.message = "SPOTIFY_PLAYLIST_OR_TRACK_REQUIRED".to_string();
        return Err(error);
    }
    if !ctx.has_scope("playlist-modify-private") && !ctx.has_scope("playlist-modify-public") {
        let mut error = SpotifyActionError::new("SPOTIFY_WRITE_SCOPE_REQUIRED", 403);
        error.message = "SPOTIFY_WRITE_SCOPE_REQUIRED".to_string();
        error.missing_scopes = vec!["playlist-modify-private".to_string()];
        return Err(error);
    }
    let request = SpotifyWrite {
        method: "POST".to_string(),
        path: format!("/v1/playlists/{}/items", urlencoding_encode(&playlist_id)),
        params: Vec::new(),
        body: Some(json!({ "uris": [uri.clone()] })),
        timeout_ms: 10000,
    };
    let result = io.send(&request).await.map_err(action_error_from_api)?;
    let snapshot_id = text(result.get("snapshot_id"));
    let id = uri.rsplit(':').next().unwrap_or_default().to_string();
    Ok(json!({
        "provider": "spotify",
        "loggedIn": true,
        "pid": playlist_id,
        "id": id,
        "uri": uri,
        "snapshotId": snapshot_id,
        "alreadyThere": false,
        "success": true,
    }))
}

/// `handleSpotifyCreatePlaylist`。
pub async fn handle_playlist_create<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    name: &str,
    is_public: bool,
    description: &str,
) -> Result<Value, SpotifyActionError> {
    let name = name.trim().to_string();
    if name.is_empty() {
        let mut error = SpotifyActionError::new("SPOTIFY_PLAYLIST_NAME_REQUIRED", 500);
        error.message = "SPOTIFY_PLAYLIST_NAME_REQUIRED".to_string();
        return Err(error);
    }
    let required = if is_public {
        "playlist-modify-public"
    } else {
        "playlist-modify-private"
    };
    if !ctx.has_scope(required) {
        let mut error = SpotifyActionError::new("SPOTIFY_WRITE_SCOPE_REQUIRED", 403);
        error.message = "SPOTIFY_WRITE_SCOPE_REQUIRED".to_string();
        error.missing_scopes = vec![required.to_string()];
        return Err(error);
    }
    let description = {
        let trimmed = description.trim();
        if trimmed.is_empty() {
            "Created with Mineradio".to_string()
        } else {
            trimmed.to_string()
        }
    };
    let request = SpotifyWrite {
        method: "POST".to_string(),
        path: "/v1/me/playlists".to_string(),
        params: Vec::new(),
        body: Some(json!({
            "name": name,
            "public": is_public,
            "collaborative": false,
            "description": description,
        })),
        timeout_ms: 10000,
    };
    let body = io.send(&request).await.map_err(action_error_from_api)?;
    let card = map_spotify_playlist(&body, &ctx.profile).unwrap_or_else(|| {
        json!({
            "provider": "spotify",
            "source": "spotify",
            "id": text(body.get("id")),
            "name": text(body.get("name")),
            "trackCount": 0,
        })
    });
    Ok(json!({
        "provider": "spotify",
        "loggedIn": true,
        "playlist": card,
        "body": body,
        "success": true,
    }))
}

// ---------------------------------------------------------------- 链接与歌词

/// `handleSpotifySongUrl`：Spotify 不提供可播放直链，固定回 metadata-only。
pub fn handle_song_url(track: &Value) -> Value {
    let id = {
        let candidate = [
            text(track.get("id")),
            text(track.get("providerSongId")),
            text(track.get("spotifyId")),
        ];
        candidate
            .into_iter()
            .find(|item| !item.is_empty())
            .unwrap_or_default()
    };
    json!({
        "provider": "spotify",
        "id": id,
        "url": "",
        "playable": false,
        "playbackMode": "recommend-match",
        "reason": "provider_limited",
        "restriction": {
            "category": "provider_limited",
            "reason": "spotify_metadata_only",
            "message": "Spotify 官方 Web API 不提供可交给 Mineradio 播放的音频直链，正在自动换源。",
            "action": "switch_source",
        },
    })
}

/// `handleSpotifyLyric`：歌词只在 spclient（pathfinder）上，这一刀不接，回空歌词。
pub fn handle_lyric(id: &str) -> Value {
    let track_id = id.trim();
    json!({
        "provider": "spotify",
        "id": track_id,
        "lyric": "",
        "tlyric": "",
        "yrc": "",
        "ytlrc": "",
        "source": "none",
        "message": "Spotify 这次没有给出这首歌词，Mineradio 会沿用跨平台歌词兜底。",
    })
}
