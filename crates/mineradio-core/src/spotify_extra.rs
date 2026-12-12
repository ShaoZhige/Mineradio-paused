//! Spotify 的 14 条 partner 路由（搜索/推荐/歌单/专辑/收藏/写操作/链接/歌词）。
//!
//! 与 JS 的关系：`server/spotify-api.js` 里这些 handler 先试 pathfinder（`withSpotifyPartner`），
//! 失败才落 Web API。pathfinder 通道由宿主注入（[`Partner`]，见 `crate::spotify_partner`），
//! 核心层按 JS 的规则编排：
//!
//! - partner 成功 → 直接用 partner 的结果，不再打 Web API；
//! - partner 普通失败（含取不到令牌、查询哈希失效）→ 记下 `partnerFailure`，落 Web API；
//! - partner 429 / `SPOTIFY_PARTNER_OWN_PLAYLIST` / `SPOTIFY_PARTNER_INVALID_ITEM` → 直接抛，
//!   不回退（与 JS 一致；「喜欢的歌」「我的歌单」「普通歌单曲目」三条有各自的 try/catch，
//!   见函数注释）；
//! - partner 不可用（宿主传 `None`，或被宿主的状态机禁用）→ 直接走 Web API。
//!
//! 旧的 `handle_*` 签名保留，等价于「partner 不可用」，回放测试钉住的就是这条降级路径。
//! partner 的持久化查询哈希里编码了查询名与变量，与 Web API 的 `/v1` 是两条通道；
//! 令牌刷新、429 冷却、pathfinder 可用性都在 server 侧实现，核心只拿到已经可用的双向注入。
//!
//! 与 JS 的刻意偏差（都写在函数注释里）：
//! - 搜索的两分钟缓存/并发去重不搬：同参数重复调用会再打一次上游，结果不变；
//! - 429 重试/退避不搬：交给 server 的 `SpotifyWebIo` / partner `Transport` 实现；
//! - `handleSpotifyStatus()` 的 profile 后台刷新不搬：信息来自宿主传入的 `profile`；
//! - 歌词的 pathfinder 分支只在 [`handle_lyric_with_partner`] 里，旧 [`handle_lyric`] 仍回空。
//!
//! 所有函数只做编排与映射：HTTP 由 [`SpotifyWebIo`] / [`Partner`] 注入，时间由
//! [`SpotifyContext::now_ms`] 注入，测试才能逐字节回放。

use serde_json::{json, Map, Value};

use crate::js;
use crate::spotify_mapping::{
    apply_playlist_track_counts, dedupe_songs, error_details, library_uri, liked_playlist_card,
    map_partner_playlist, map_partner_song, map_spotify_playlist, map_spotify_track,
    playlist_counts_missing, spotify_image, wait_label,
};
use crate::spotify_partner::{
    Auth, Partner, PartnerError, Transport, ERR_PARTNER_INVALID_ITEM, ERR_PARTNER_OWN_PLAYLIST,
};

/// `SPOTIFY_SEARCH_LIMIT_MAX`。
const SEARCH_LIMIT_MAX: usize = 10;
/// `SPOTIFY_PLAYLIST_PAGE_LIMIT`。
const PLAYLIST_PAGE_LIMIT: usize = 50;
/// `SPOTIFY_LIKED_PLAYLIST_ID`。
pub const LIKED_PLAYLIST_ID: &str = "spotify-liked";
const DEFAULT_MARKET: &str = "US";

// ---------------------------------------------------------------- pathfinder 注入面

/// `withSpotifyPartner` 里 partner 失败的两种处置。
enum PartnerFailure {
    /// 普通失败：记 `partnerFailure` 后落 Web API。
    Fallback(String),
    /// 429 / 自己的歌单 / 无效条目：JS 直接抛，不回退。
    Fatal(PartnerError),
}

fn classify_partner_failure(error: PartnerError) -> PartnerFailure {
    let fatal = error.status_code == Some(429)
        || error.code == ERR_PARTNER_OWN_PLAYLIST
        || error.code == ERR_PARTNER_INVALID_ITEM;
    if fatal {
        return PartnerFailure::Fatal(error);
    }
    PartnerFailure::Fallback(partner_message(&error))
}

/// `err.message || err.code`。
fn partner_message(error: &PartnerError) -> String {
    if !error.message.is_empty() {
        error.message.clone()
    } else {
        error.code.clone()
    }
}

fn partner_api_error(error: &PartnerError) -> SpotifyApiError {
    SpotifyApiError {
        status_code: error.status_code,
        message: partner_message(error),
        body: error.body.clone(),
        code: if error.code.is_empty() {
            None
        } else {
            Some(error.code.clone())
        },
        retry_after_ms: None,
    }
}

fn partner_action_error(error: &PartnerError) -> SpotifyActionError {
    let details = error_details(&json!({
        "message": partner_message(error),
        "code": error.code,
        "statusCode": error.status_code,
        "channel": "pathfinder",
    }));
    SpotifyActionError {
        code: if error.code.is_empty() {
            partner_message(error)
        } else {
            error.code.clone()
        },
        message: partner_message(error),
        status_code: error.status_code.unwrap_or(500),
        missing_scopes: Vec::new(),
        details: Box::new(details),
    }
}

/// 把 partner 的失败原因挂到 Web API 错误体上（JS 的 `err.partnerFailure`）。
fn attach_partner_failure(map: &mut Map<String, Value>, partner_failure: Option<&str>) {
    if let Some(failure) = partner_failure {
        map.insert("partnerFailure".to_string(), json!(failure));
    }
}

/// 普通失败、并且 Web API 也失败时，把 `partnerFailure` 挂到落库的错误详情上。
fn with_partner_failure(
    mut error: SpotifyActionError,
    partner_failure: Option<&str>,
) -> SpotifyActionError {
    if let Some(failure) = partner_failure {
        if let Value::Object(map) = error.details.as_mut() {
            map.insert("partnerFailure".to_string(), json!(failure));
        }
    }
    error
}

/// 把 partner 返回的曲目数组映射成前端形状；`dedupe` 对应 JS 两侧的 `dedupeSongs`。
fn partner_song_list(songs: &Value, offset: f64, query: &str, dedupe: bool) -> Vec<Value> {
    let mut mapped = Vec::new();
    for (index, song) in array_of(songs).iter().enumerate() {
        if let Some(song) = map_partner_song(song, offset + index as f64, query) {
            mapped.push(song);
        }
    }
    if !dedupe {
        return mapped;
    }
    match dedupe_songs(&Value::Array(mapped)) {
        Value::Array(items) => items,
        _ => Vec::new(),
    }
}

/// JS 的 album partner 分支：`getAlbum` 循环到够 `limit` 首或读完。
///
/// `PartnerError` 本身约一百多字节；这里只在内部用一次并立刻转成错误体，
/// 不值得为它引入 `Box`，故局部豁免 clippy 的 `result_large_err`。
#[allow(clippy::result_large_err)]
async fn partner_album<T: Transport, A: Auth>(
    partner: &Partner<T, A>,
    id: &str,
    limit: f64,
) -> Result<Value, PartnerError> {
    let mut songs: Vec<Value> = Vec::new();
    let mut card = Value::Null;
    let mut total = 0.0_f64;
    let mut offset = 0.0_f64;
    while (songs.len() as f64) < limit {
        // pathfinder 的 getAlbum 一次最多给一百行，长专辑照样按 offset 接着读。
        let page_limit = 100.0_f64.min(limit - songs.len() as f64).max(1.0);
        let page = partner.album(id, offset as i64, page_limit as i64).await?;
        if card.is_null() {
            card = get_str(&page, "album").clone();
        }
        let page_total = number(Some(get_str(&page, "total")));
        if page_total != 0.0 {
            total = page_total;
        }
        for song in array_of(get_str(&page, "songs")) {
            if let Some(song) = map_partner_song(&song, songs.len() as f64, &format!("album:{id}"))
            {
                songs.push(song);
            }
        }
        let rows = number(Some(get_str(&page, "rows")));
        offset += rows;
        if rows == 0.0 || offset >= total {
            break;
        }
    }
    Ok(json!({ "card": card, "songs": songs, "total": total }))
}

/// 旧签名（没有 partner 注入）用的空通道；传 `None` 时这些方法不会被调用。
mod no_partner {
    use serde_json::Value;

    use crate::spotify_partner::{
        Auth, Partner, PartnerError, Transport, TransportError, TransportRequest,
        ERR_PARTNER_UNSUPPORTED,
    };

    pub struct NoTransport;

    impl Transport for NoTransport {
        async fn send(&self, _request: TransportRequest) -> Result<Value, TransportError> {
            Err(TransportError::network("pathfinder 通道未注入"))
        }
    }

    pub struct NoAuth;

    impl Auth for NoAuth {
        async fn access_token(&self, _force: bool) -> Result<String, PartnerError> {
            Err(PartnerError::new(
                ERR_PARTNER_UNSUPPORTED,
                "pathfinder 通道未注入",
            ))
        }
    }

    pub type NoPartner = Partner<NoTransport, NoAuth>;
}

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

/// `handleSpotifySearch`：先 pathfinder `searchTracks`，失败落 `/v1/search` 循环。
pub async fn handle_search_with_partner<I, T, A>(
    io: &I,
    partner: Option<&Partner<T, A>>,
    ctx: &SpotifyContext,
    keywords: &str,
    limit: f64,
    offset: f64,
) -> Value
where
    I: SpotifyWebIo + ?Sized,
    T: Transport,
    A: Auth,
{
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

    // pathfinder 一次就返回一页结果，不用再翻 /v1/search。
    if let Some(partner) = partner {
        match partner
            .search_tracks(&keywords, offset as i64, limit as i64)
            .await
        {
            Ok(answer) => {
                let songs = partner_song_list(get_str(&answer, "songs"), offset, &keywords, true);
                let songs: Vec<Value> = songs.into_iter().take(limit as usize).collect();
                let rows = number(Some(get_str(&answer, "rows")));
                let total = number(Some(get_str(&answer, "total")));
                let empty = songs.is_empty();
                return json!({
                    "provider": "spotify",
                    "configured": true,
                    "market": market,
                    "songs": songs,
                    "rawCount": int_json(rows),
                    "total": int_json(total),
                    "offset": int_json(offset),
                    "limit": int_json(limit),
                    "nextOffset": int_json(offset + rows),
                    "hasMore": rows >= limit,
                    "message": if empty { "Spotify 没有返回匹配结果。" } else { "" },
                });
            }
            Err(error) => match classify_partner_failure(error) {
                // 普通失败：回退 Web API；失败体由 Web API 那条路自己拼（JS 路由层 catch）。
                PartnerFailure::Fallback(_failure) => {}
                PartnerFailure::Fatal(error) => {
                    return json!({
                        "provider": "spotify",
                        "configured": configured,
                        "error": partner_message(&error),
                        "songs": [],
                    });
                }
            },
        }
    }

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

/// `handleSpotifySearch`（partner 不可用时的等价入口）。
pub async fn handle_search<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    keywords: &str,
    limit: f64,
    offset: f64,
) -> Value {
    let no_partner: Option<&no_partner::NoPartner> = None;
    handle_search_with_partner(io, no_partner, ctx, keywords, limit, offset).await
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

/// `handleSpotifyRecommendations`：先 pathfinder `fetchLibraryTracks`，再常听/喜欢。
pub async fn handle_recommendations_with_partner<I, T, A>(
    io: &I,
    partner: Option<&Partner<T, A>>,
    ctx: &SpotifyContext,
    limit: f64,
) -> Value
where
    I: SpotifyWebIo + ?Sized,
    T: Transport,
    A: Auth,
{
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

    // JS 的 `liked-affinity` 分支：pathfinder 拿喜欢的第一页，够用就不再打 Web API。
    if let Some(partner) = partner {
        match partner.liked_tracks(0, limit as i64).await {
            Ok(answer) => {
                let songs = partner_song_list(get_str(&answer, "songs"), 0.0, "personal", true);
                let songs: Vec<Value> = songs.into_iter().take(limit as usize).collect();
                let empty = songs.is_empty();
                return json!({
                    "provider": "spotify",
                    "loggedIn": true,
                    "songs": songs,
                    "mode": "liked-affinity",
                    "provenance": "spotify-web-api",
                    "updatedAt": int_json(ctx.now_ms),
                    "message": if empty { "当前授权没有可读取的常听或喜欢歌曲；重新连接 Spotify 可启用个人推荐。" } else { "" },
                });
            }
            Err(error) => match classify_partner_failure(error) {
                PartnerFailure::Fallback(_failure) => {}
                PartnerFailure::Fatal(error) => {
                    return json!({
                        "provider": "spotify",
                        "error": partner_message(&error),
                        "songs": [],
                    });
                }
            },
        }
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

/// `handleSpotifyRecommendations`（partner 不可用时的等价入口）。
pub async fn handle_recommendations<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    limit: f64,
) -> Value {
    let no_partner: Option<&no_partner::NoPartner> = None;
    handle_recommendations_with_partner(io, no_partner, ctx, limit).await
}

// ---------------------------------------------------------------- 我的歌单

/// `handleSpotifyUserPlaylists`：先 pathfinder `libraryPlaylists`，失败落 `/v1/me/playlists`。
pub async fn handle_user_playlists_with_partner<I, T, A>(
    io: &I,
    partner: Option<&Partner<T, A>>,
    ctx: &SpotifyContext,
    limit: f64,
    offset: f64,
) -> Value
where
    I: SpotifyWebIo + ?Sized,
    T: Transport,
    A: Auth,
{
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
    let mut partner_failure: Option<String> = None;
    loop {
        if playlists.len() as f64 >= max_total {
            break;
        }
        let page_limit = PLAYLIST_PAGE_LIMIT
            .min((max_total - playlists.len() as f64) as usize)
            .max(1);
        // 一页歌单：pathfinder 的 libraryV3 优先，失败退回 /me/playlists（JS 的 readPlaylistPage）。
        let partner_page = if let Some(partner) = partner {
            match partner
                .library_playlists(page_offset as i64, page_limit as i64)
                .await
            {
                Ok(answer) => {
                    let cards = array_of(get_str(&answer, "playlists"))
                        .iter()
                        .filter_map(|card| map_partner_playlist(card, &ctx.profile))
                        .collect::<Vec<_>>();
                    Some(json!({
                        "cards": cards,
                        "rows": number(Some(get_str(&answer, "rows"))),
                        "total": number(Some(get_str(&answer, "total"))),
                        "hasMore": Value::Null,
                    }))
                }
                Err(error) => {
                    // JS 把整段分页包在 try/catch 里：429 也在这里被收成 playlistError。
                    match classify_partner_failure(error) {
                        PartnerFailure::Fallback(failure) => {
                            partner_failure = Some(failure);
                            None
                        }
                        PartnerFailure::Fatal(error) => {
                            playlist_error = Some(partner_api_error(&error).details());
                            break;
                        }
                    }
                }
            }
        } else {
            None
        };
        let page = match partner_page {
            Some(page) => page,
            None => {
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
                        let cards = items
                            .iter()
                            .filter_map(|item| map_spotify_playlist(item, &ctx.profile))
                            .collect::<Vec<_>>();
                        json!({
                            "cards": cards,
                            "rows": items.len() as f64,
                            "total": number(Some(get_str(&json, "total"))),
                            "hasMore": js::js_truthy(get_str(&json, "next")),
                        })
                    }
                    Err(error) => {
                        let mut details = error.details();
                        if let Value::Object(map) = &mut details {
                            attach_partner_failure(map, partner_failure.as_deref());
                        }
                        playlist_error = Some(details);
                        break;
                    }
                }
            }
        };
        let cards = array_of(get_str(&page, "cards"));
        let rows = number(Some(get_str(&page, "rows")));
        playlists.extend(cards.iter().cloned());
        remote_total = {
            let total = number(Some(get_str(&page, "total")));
            if total != 0.0 {
                total
            } else {
                remote_total
            }
        };
        // pathfinder 不返回"有没有下一页"，用总数和已取行数自己算。
        has_remote_more = if get_str(&page, "hasMore").is_null() {
            if remote_total > 0.0 {
                (page_offset + rows) < remote_total
            } else {
                rows >= page_limit as f64
            }
        } else {
            js::js_truthy(get_str(&page, "hasMore"))
        };
        if rows == 0.0 || rows < page_limit as f64 || !has_remote_more {
            break;
        }
        page_offset += rows;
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

    // 喜欢的歌手卡：第一首的封面 + 总数（JS 的 buildSpotifyLikedPlaylistCard，内部 try/catch）。
    let head = {
        let mut partner_head: Option<Value> = None;
        if let Some(partner) = partner {
            match partner.liked_tracks(0, 1).await {
                Ok(answer) => {
                    let first = array_of(get_str(&answer, "songs"))
                        .into_iter()
                        .next()
                        .unwrap_or(Value::Null);
                    partner_head = Some(json!({
                        "cover": text(first.get("cover")),
                        "total": int_json(number(Some(get_str(&answer, "total")))),
                    }));
                }
                // 这里任何失败都只把卡片降级成带 warning 的样子，不往上抛（与 JS 一致）。
                Err(error) => {
                    let details = partner_api_error(&error).details();
                    partner_head = Some(json!({
                        "cover": "",
                        "total": 0,
                        "error": get_str(&details, "error").clone(),
                        "message": get_str(&details, "message").clone(),
                    }));
                }
            }
        }
        match partner_head {
            Some(head) => head,
            None => {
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

/// `handleSpotifyUserPlaylists`（partner 不可用时的等价入口）。
pub async fn handle_user_playlists<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    limit: f64,
    offset: f64,
) -> Value {
    let no_partner: Option<&no_partner::NoPartner> = None;
    handle_user_playlists_with_partner(io, no_partner, ctx, limit, offset).await
}

// ---------------------------------------------------------------- 歌单曲目

/// `handleSpotifyPlaylistTracks`：先 pathfinder；喜欢的歌 → `likedTracks`，普通歌单 → `playlistTracks`。
pub async fn handle_playlist_tracks_with_partner<I, T, A>(
    io: &I,
    partner: Option<&Partner<T, A>>,
    ctx: &SpotifyContext,
    playlist_id: &str,
    limit: f64,
    offset: f64,
    market: &str,
) -> Value
where
    I: SpotifyWebIo + ?Sized,
    T: Transport,
    A: Auth,
{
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
        let mut partner_failure: Option<String> = None;
        // 喜欢的歌走 pathfinder 的 fetchLibraryTracks：一条查询，不吃 Web API 配额。
        // JS 这条分支的 withSpotifyPartner 外层有 try/catch：429 也收成错误体，不往上抛。
        if let Some(partner) = partner {
            match partner.liked_tracks(offset as i64, limit as i64).await {
                Ok(answer) => {
                    let tracks =
                        partner_song_list(get_str(&answer, "songs"), offset, "liked", false);
                    let rows = number(Some(get_str(&answer, "rows")));
                    let total = number(Some(get_str(&answer, "total")));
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
                        "nextOffset": int_json(offset + rows),
                        "hasMore": rows >= limit,
                        "partial": true,
                    });
                }
                Err(error) => match classify_partner_failure(error) {
                    // 普通失败：落 Web API，失败体里带 partnerFailure。
                    PartnerFailure::Fallback(failure) => partner_failure = Some(failure),
                    PartnerFailure::Fatal(error) => {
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
                        merge_into(&mut map, &partner_api_error(&error).details());
                        return Value::Object(map);
                    }
                },
            }
        }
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
                attach_partner_failure(&mut map, partner_failure.as_deref());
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

    // 歌单内容走 pathfinder 的 fetchPlaylist：连"关注的他人歌单"也能展开，不再受 /v1 的 403 限制。
    // JS 这里是 `try { withSpotifyPartner(..., async () => null) } catch { null }`：
    // 任何 partner 失败（含 429）都静默落 Web API。
    if let Some(partner) = partner {
        if let Ok(answer) = partner
            .playlist_tracks(&playlist_id, offset as i64, limit as i64)
            .await
        {
            let tracks = partner_song_list(get_str(&answer, "songs"), offset, &playlist_id, false);
            let card = get_str(&answer, "playlist");
            let rows = number(Some(get_str(&answer, "rows")));
            let total = number(Some(get_str(&answer, "total")));
            let total = if total != 0.0 {
                total
            } else {
                tracks.len() as f64
            };
            let name = text(card.get("name"));
            let cover = text(card.get("cover"));
            let creator = {
                let owner_name = text(card.get("ownerName"));
                if owner_name.is_empty() {
                    text(card.get("ownerUsername"))
                } else {
                    owner_name
                }
            };
            let spotify_uri = {
                let uri = text(card.get("uri"));
                if uri.is_empty() {
                    format!("spotify:playlist:{playlist_id}")
                } else {
                    uri
                }
            };
            return json!({
                "provider": "spotify",
                "loggedIn": true,
                "playlist": {
                    "provider": "spotify",
                    "id": playlist_id,
                    "name": name,
                    "cover": cover,
                    "creator": creator,
                    "trackCount": int_json(total),
                    "spotifyUri": spotify_uri,
                },
                "tracks": tracks,
                "total": int_json(total),
                "offset": int_json(offset),
                "limit": int_json(limit),
                "nextOffset": int_json(offset + rows),
                "hasMore": rows >= limit,
                "partial": true,
            });
        }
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

/// `handleSpotifyPlaylistTracks`（partner 不可用时的等价入口）。
pub async fn handle_playlist_tracks<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    playlist_id: &str,
    limit: f64,
    offset: f64,
    market: &str,
) -> Value {
    let no_partner: Option<&no_partner::NoPartner> = None;
    handle_playlist_tracks_with_partner(io, no_partner, ctx, playlist_id, limit, offset, market)
        .await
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

/// `handleSpotifyAlbumDetail`：先 pathfinder `getAlbum`，失败落 `/albums/{id}` + 分页。
pub async fn handle_album_detail_with_partner<I, T, A>(
    io: &I,
    partner: Option<&Partner<T, A>>,
    ctx: &SpotifyContext,
    album_id: &str,
    limit: f64,
    market: &str,
) -> Value
where
    I: SpotifyWebIo + ?Sized,
    T: Transport,
    A: Auth,
{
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

    // pathfinder 的 getAlbum 优先；失败体与 JS 路由层 catch 同形。
    if let Some(partner) = partner {
        match partner_album(partner, &id, limit).await {
            Ok(partner_album) => {
                let card = get_str(&partner_album, "card");
                if !card.is_null() {
                    let rows_total = number(Some(get_str(&partner_album, "total")));
                    let card_track_count = number(Some(get_str(card, "trackCount")));
                    let total = if card_track_count != 0.0 {
                        card_track_count
                    } else if rows_total != 0.0 {
                        rows_total
                    } else {
                        0.0
                    };
                    let songs = get_str(&partner_album, "songs").clone();
                    let songs_len = array_of(&songs).len() as f64;
                    let total_body = if total != 0.0 { total } else { songs_len };
                    return json!({
                        "provider": "spotify",
                        "album": {
                            "provider": "spotify",
                            "id": get_str(card, "id"),
                            "albumId": get_str(card, "id"),
                            "name": get_str(card, "name"),
                            "artist": get_str(card, "artist"),
                            "artists": get_str(card, "artists"),
                            "cover": get_str(card, "cover"),
                            "releaseDate": get_str(card, "releaseDate"),
                            "trackCount": int_json(total),
                            "spotifyUrl": format!(
                                "https://open.spotify.com/album/{}",
                                text(Some(get_str(card, "id")))
                            ),
                            "spotifyUri": get_str(card, "uri"),
                        },
                        "songs": songs,
                        "total": int_json(total_body),
                    });
                }
            }
            Err(error) => match classify_partner_failure(error) {
                PartnerFailure::Fallback(_failure) => {}
                PartnerFailure::Fatal(error) => {
                    return json!({
                        "provider": "spotify",
                        "error": partner_message(&error),
                        "album": null,
                        "songs": [],
                    });
                }
            },
        }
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

/// `handleSpotifyAlbumDetail`（partner 不可用时的等价入口）。
pub async fn handle_album_detail<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    album_id: &str,
    limit: f64,
    market: &str,
) -> Value {
    let no_partner: Option<&no_partner::NoPartner> = None;
    handle_album_detail_with_partner(io, no_partner, ctx, album_id, limit, market).await
}

// ---------------------------------------------------------------- 收藏

/// `handleSpotifyLibraryCheck`：先 pathfinder `libraryLookup`，失败落 `/me/library/contains`。
pub async fn handle_library_check_with_partner<I, T, A>(
    io: &I,
    partner: Option<&Partner<T, A>>,
    kind: &str,
    values: &Value,
) -> Result<Value, SpotifyApiError>
where
    I: SpotifyWebIo + ?Sized,
    T: Transport,
    A: Auth,
{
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
    let uris = pairs.iter().map(|(_, uri)| uri.clone()).collect::<Vec<_>>();

    // pathfinder 的 libraryLookup：一条查询问完所有 uri（429 等致命失败按 JS 直接抛）。
    if let Some(partner) = partner {
        match partner.library_lookup(&uris).await {
            Ok(saved) => {
                let mut liked = Map::new();
                for (id, uri) in &pairs {
                    let value = saved.get(uri) == Some(&Value::Bool(true));
                    liked.insert(id.clone(), json!(value));
                }
                let ids: Vec<Value> = pairs.iter().map(|(id, _)| json!(id)).collect();
                return Ok(json!({
                    "provider": "spotify",
                    "loggedIn": true,
                    "ids": ids,
                    "liked": Value::Object(liked),
                }));
            }
            Err(error) => match classify_partner_failure(error) {
                PartnerFailure::Fallback(_failure) => {}
                PartnerFailure::Fatal(error) => return Err(partner_api_error(&error)),
            },
        }
    }

    let request = SpotifyGet {
        path: "/v1/me/library/contains".to_string(),
        params: vec![("uris".to_string(), uris.join(","))],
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

/// `handleSpotifyLibraryCheck`（partner 不可用时的等价入口）。
pub async fn handle_library_check<I: SpotifyWebIo + ?Sized>(
    io: &I,
    kind: &str,
    values: &Value,
) -> Result<Value, SpotifyApiError> {
    let no_partner: Option<&no_partner::NoPartner> = None;
    handle_library_check_with_partner(io, no_partner, kind, values).await
}

/// `handleSpotifyLibrarySet`：先 pathfinder `setLibrary`，失败落 `PUT/DELETE /me/library`。
pub async fn handle_library_set_with_partner<I, T, A>(
    io: &I,
    partner: Option<&Partner<T, A>>,
    ctx: &SpotifyContext,
    kind: &str,
    value: &Value,
    saved: bool,
) -> Result<Value, SpotifyActionError>
where
    I: SpotifyWebIo + ?Sized,
    T: Transport,
    A: Auth,
{
    let uri = library_uri(&json!(kind), value);
    if uri.is_empty() {
        let mut error = SpotifyActionError::new("SPOTIFY_ITEM_ID_REQUIRED", 500);
        error.message = "SPOTIFY_ITEM_ID_REQUIRED".to_string();
        return Err(error);
    }
    // pathfinder 的收藏改动由账号权限决定，不再看令牌里有没有 user-library-modify；
    // 只有退回 Web API 时才要那道 scope 门（与 JS 一致）。
    let mut partner_failure: Option<String> = None;
    let mut need_web = true;
    if let Some(partner) = partner {
        match partner.set_library(&uri, saved).await {
            Ok(_) => need_web = false,
            Err(error) => match classify_partner_failure(error) {
                PartnerFailure::Fallback(failure) => partner_failure = Some(failure),
                PartnerFailure::Fatal(error) => return Err(partner_action_error(&error)),
            },
        }
    }
    if need_web {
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
        io.send(&request).await.map_err(|error| {
            with_partner_failure(action_error_from_api(error), partner_failure.as_deref())
        })?;
    }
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

/// `handleSpotifyLibrarySet`（partner 不可用时的等价入口）。
pub async fn handle_library_set<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    kind: &str,
    value: &Value,
    saved: bool,
) -> Result<Value, SpotifyActionError> {
    let no_partner: Option<&no_partner::NoPartner> = None;
    handle_library_set_with_partner(io, no_partner, ctx, kind, value, saved).await
}

// ---------------------------------------------------------------- 写操作

/// `handleSpotifyPlaylistAddSong`：先 pathfinder `addToPlaylist`，失败落 Web API。
pub async fn handle_playlist_add_song_with_partner<I, T, A>(
    io: &I,
    partner: Option<&Partner<T, A>>,
    ctx: &SpotifyContext,
    playlist_id: &str,
    song: &Value,
) -> Result<Value, SpotifyActionError>
where
    I: SpotifyWebIo + ?Sized,
    T: Transport,
    A: Auth,
{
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
    // pathfinder 的 addToPlaylist 由账号权限决定，不吃 scope 门；只有 Web API 回退才要。
    let mut partner_failure: Option<String> = None;
    let mut partner_added: Option<Value> = None;
    if let Some(partner) = partner {
        let track_id = uri.rsplit(':').next().unwrap_or_default().to_string();
        match partner.add_to_playlist(&playlist_id, &[track_id]).await {
            Ok(result) => partner_added = Some(result),
            Err(error) => match classify_partner_failure(error) {
                PartnerFailure::Fallback(failure) => partner_failure = Some(failure),
                PartnerFailure::Fatal(error) => return Err(partner_action_error(&error)),
            },
        }
    }
    let added = match partner_added {
        Some(result) => result,
        None => {
            if !ctx.has_scope("playlist-modify-private") && !ctx.has_scope("playlist-modify-public")
            {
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
            let result = io.send(&request).await.map_err(|error| {
                with_partner_failure(action_error_from_api(error), partner_failure.as_deref())
            })?;
            json!({ "snapshotId": text(result.get("snapshot_id")) })
        }
    };
    let snapshot_id = text(added.get("snapshotId"));
    let already_there = matches!(
        added.get("added"),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0)
    );
    let id = uri.rsplit(':').next().unwrap_or_default().to_string();
    Ok(json!({
        "provider": "spotify",
        "loggedIn": true,
        "pid": playlist_id,
        "id": id,
        "uri": uri,
        "snapshotId": snapshot_id,
        "alreadyThere": already_there,
        "success": true,
    }))
}

/// `handleSpotifyPlaylistAddSong`（partner 不可用时的等价入口）。
pub async fn handle_playlist_add_song<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    playlist_id: &str,
    song: &Value,
) -> Result<Value, SpotifyActionError> {
    let no_partner: Option<&no_partner::NoPartner> = None;
    handle_playlist_add_song_with_partner(io, no_partner, ctx, playlist_id, song).await
}

/// `handleSpotifyCreatePlaylist`：先 pathfinder `createPlaylist`，失败落 Web API。
pub async fn handle_playlist_create_with_partner<I, T, A>(
    io: &I,
    partner: Option<&Partner<T, A>>,
    ctx: &SpotifyContext,
    name: &str,
    is_public: bool,
    description: &str,
) -> Result<Value, SpotifyActionError>
where
    I: SpotifyWebIo + ?Sized,
    T: Transport,
    A: Auth,
{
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
    // pathfinder 的 createPlaylist 由账号权限决定，不吃 scope 门；只有 Web API 回退才要。
    let mut partner_failure: Option<String> = None;
    let mut partner_created: Option<(Value, Value)> = None;
    if let Some(partner) = partner {
        match partner.create_playlist(&name).await {
            Ok(made) => {
                let created_id = text(made.get("id"));
                let created_uri = text(made.get("uri"));
                let created_name = text(made.get("name"));
                let owner_name = {
                    let display = text(ctx.profile.get("display_name"));
                    if display.is_empty() {
                        text(ctx.profile.get("id"))
                    } else {
                        display
                    }
                };
                let card = map_partner_playlist(
                    &json!({
                        "id": created_id,
                        "uri": created_uri,
                        "name": created_name,
                        "cover": "",
                        "ownerName": owner_name,
                        "ownerUsername": text(ctx.profile.get("id")),
                        "trackCount": 0,
                    }),
                    &ctx.profile,
                )
                .unwrap_or(Value::Null);
                partner_created = Some((
                    card,
                    json!({ "id": created_id, "uri": created_uri, "name": created_name }),
                ));
            }
            Err(error) => match classify_partner_failure(error) {
                PartnerFailure::Fallback(failure) => partner_failure = Some(failure),
                PartnerFailure::Fatal(error) => return Err(partner_action_error(&error)),
            },
        }
    }
    let (card, body) = match partner_created {
        Some(created) => created,
        None => {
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
            let body = io.send(&request).await.map_err(|error| {
                with_partner_failure(action_error_from_api(error), partner_failure.as_deref())
            })?;
            let card = map_spotify_playlist(&body, &ctx.profile).unwrap_or_else(|| {
                json!({
                    "provider": "spotify",
                    "source": "spotify",
                    "id": text(body.get("id")),
                    "name": text(body.get("name")),
                    "trackCount": 0,
                })
            });
            (card, body)
        }
    };
    Ok(json!({
        "provider": "spotify",
        "loggedIn": true,
        "playlist": card,
        "body": body,
        "success": true,
    }))
}

/// `handleSpotifyCreatePlaylist`（partner 不可用时的等价入口）。
pub async fn handle_playlist_create<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    name: &str,
    is_public: bool,
    description: &str,
) -> Result<Value, SpotifyActionError> {
    let no_partner: Option<&no_partner::NoPartner> = None;
    handle_playlist_create_with_partner(io, no_partner, ctx, name, is_public, description).await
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

/// `handleSpotifyLyric`：歌词在 spclient（pathfinder）上；这个同步入口不接 partner，回空歌词。
pub fn handle_lyric(id: &str) -> Value {
    empty_lyric_body(id.trim())
}

/// `handleSpotifyLyric` 的 pathfinder 版本：先试 `lyrics`，普通失败回空歌词。
pub async fn handle_lyric_with_partner<T, A>(
    id: &str,
    partner: Option<&Partner<T, A>>,
) -> Result<Value, SpotifyApiError>
where
    T: Transport,
    A: Auth,
{
    let track_id = id.trim();
    if let Some(partner) = partner {
        match partner.lyrics(track_id).await {
            Ok(Some(answer)) => {
                let lines = array_of(get_str(&answer, "lines"));
                if !lines.is_empty() && js::js_truthy(get_str(&answer, "timed")) {
                    let mut lyric = Vec::new();
                    for line in &lines {
                        let start = number(Some(get_str(line, "startMs")));
                        let words = text(line.get("words"));
                        let words = words
                            .split('\n')
                            .map(str::trim)
                            .collect::<Vec<_>>()
                            .join(" ");
                        lyric.push(format!("{}{}", lrc_timestamp(start), words.trim()));
                    }
                    return Ok(json!({
                        "provider": "spotify",
                        "id": track_id,
                        "lyric": lyric.join("\n"),
                        "tlyric": "",
                        "yrc": "",
                        "ytlrc": "",
                        "source": "spotify",
                        "message": "",
                    }));
                }
            }
            Ok(None) => {}
            Err(error) => match classify_partner_failure(error) {
                // 普通失败：JS 的 fallback 直接回 null，也就是空歌词。
                PartnerFailure::Fallback(_failure) => {}
                // 429 等致命失败按 JS 直接抛，路由层回 500。
                PartnerFailure::Fatal(error) => return Err(partner_api_error(&error)),
            },
        }
    }
    Ok(empty_lyric_body(track_id))
}

fn empty_lyric_body(track_id: &str) -> Value {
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

/// `lrcTimestamp(ms)`：`[MM:SS.cc]`（两位分/秒/百分秒）。
fn lrc_timestamp(ms: f64) -> String {
    let total = ms.max(0.0);
    let minutes = (total / 60_000.0).floor() as i64;
    let seconds = ((total % 60_000.0) / 1000.0).floor() as i64;
    let hundredths = ((total % 1000.0) / 10.0).floor() as i64;
    format!("[{minutes:02}:{seconds:02}.{hundredths:02}]")
}

// ---------------------------------------------------------------- 单元测试
//
// 录制回放（`tests/spotify_extra_recorded.rs`）钉住的是「partner 不可用 → 走 Web API」，
// 覆盖不到 partner 通道真的被调用时的四类处置。这里用按脚本作答的 `Transport` / `Auth`
// 与 `SpotifyWebIo` 把四类分支各测一遍：成功、普通失败回退、429 不回退、不可用直接 Web。

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;
    use crate::spotify_partner::{TransportError, TransportRequest};

    const TRACK_ID: &str = "4uLU6hMCjMI75M1A2tKUQC";
    const WEB_TRACK_ID: &str = "0VjIjW4GlUZAMYd2vXMi3b";
    const ALBUM_ID: &str = "4uLU6hMCjMI75M1A2tKUQA";

    fn partner_track_uri() -> String {
        format!("spotify:track:{TRACK_ID}")
    }

    /// 按脚本作答的 pathfinder 传输层：记下每次出站请求，依次弹出答案。
    struct ScriptedTransport {
        requests: Mutex<Vec<TransportRequest>>,
        answers: Mutex<VecDeque<Result<Value, TransportError>>>,
    }

    impl ScriptedTransport {
        fn new(answers: Vec<Result<Value, TransportError>>) -> Self {
            ScriptedTransport {
                requests: Mutex::new(Vec::new()),
                answers: Mutex::new(answers.into()),
            }
        }
    }

    impl Transport for ScriptedTransport {
        async fn send(&self, request: TransportRequest) -> Result<Value, TransportError> {
            self.requests.lock().expect("transport 锁").push(request);
            let mut answers = self.answers.lock().expect("transport 答案锁");
            match answers.pop_front() {
                Some(answer) => answer,
                None => Err(TransportError::network("脚本里没有更多的 partner 答案")),
            }
        }
    }

    struct StaticAuth;

    impl Auth for StaticAuth {
        async fn access_token(&self, _force: bool) -> Result<String, PartnerError> {
            Ok("partner-token".to_string())
        }
    }

    /// 按脚本作答的 Web API 注入。
    struct ScriptedWebIo {
        gets: Mutex<Vec<SpotifyGet>>,
        sends: Mutex<Vec<SpotifyWrite>>,
        get_answers: Mutex<VecDeque<Result<Value, SpotifyApiError>>>,
        send_answers: Mutex<VecDeque<Result<Value, SpotifyApiError>>>,
    }

    impl ScriptedWebIo {
        fn new(
            get_answers: Vec<Result<Value, SpotifyApiError>>,
            send_answers: Vec<Result<Value, SpotifyApiError>>,
        ) -> Self {
            ScriptedWebIo {
                gets: Mutex::new(Vec::new()),
                sends: Mutex::new(Vec::new()),
                get_answers: Mutex::new(get_answers.into()),
                send_answers: Mutex::new(send_answers.into()),
            }
        }

        fn get_count(&self) -> usize {
            self.gets.lock().expect("web get 锁").len()
        }

        fn send_count(&self) -> usize {
            self.sends.lock().expect("web send 锁").len()
        }
    }

    impl SpotifyWebIo for ScriptedWebIo {
        async fn get(&self, request: &SpotifyGet) -> Result<Value, SpotifyApiError> {
            self.gets.lock().expect("web get 锁").push(request.clone());
            let mut answers = self.get_answers.lock().expect("web get 答案锁");
            match answers.pop_front() {
                Some(answer) => answer,
                None => Err(SpotifyApiError::new("脚本里没有更多的 Web GET 答案")),
            }
        }

        async fn send(&self, request: &SpotifyWrite) -> Result<Value, SpotifyApiError> {
            self.sends
                .lock()
                .expect("web send 锁")
                .push(request.clone());
            let mut answers = self.send_answers.lock().expect("web send 答案锁");
            match answers.pop_front() {
                Some(answer) => answer,
                None => Err(SpotifyApiError::new("脚本里没有更多的 Web 写答案")),
            }
        }
    }

    fn ctx() -> SpotifyContext {
        SpotifyContext {
            status: json!({
                "configured": true,
                "loggedIn": true,
                "tokenConfigured": true,
                "capabilities": { "search": true },
                "market": "US",
            }),
            profile: json!({ "id": "u1", "display_name": "Tester" }),
            scopes: Vec::new(),
            now_ms: 1_700_000_000_000.0,
        }
    }

    fn ctx_with_scopes(scopes: &[&str]) -> SpotifyContext {
        SpotifyContext {
            scopes: scopes.iter().map(|scope| (*scope).to_string()).collect(),
            ..ctx()
        }
    }

    /// `searchTracks` 的一份最小 pathfinder 应答（walk 到 `song_of` 能吃下的字段）。
    fn partner_search_answer() -> Value {
        json!({
            "data": {
                "searchV2": {
                    "tracksV2": {
                        "items": [{
                            "item": {
                                "data": {
                                    "uri": partner_track_uri(),
                                    "name": "Partner 歌曲",
                                    "artists": {
                                        "items": [{
                                            "uri": format!("spotify:artist:{TRACK_ID}"),
                                            "profile": { "name": "Partner 歌手" },
                                        }],
                                    },
                                    "albumOfTrack": {
                                        "uri": format!("spotify:album:{ALBUM_ID}"),
                                        "name": "Partner 专辑",
                                        "coverArt": { "sources": [] },
                                    },
                                    "duration": { "totalMilliseconds": 180_000 },
                                },
                            },
                        }],
                        "totalCount": 1,
                    },
                },
            },
        })
    }

    /// `/v1/search` 的一份最小 Web API 应答（`map_spotify_track` 能吃下的字段）。
    fn web_search_answer() -> Value {
        json!({
            "tracks": {
                "items": [{
                    "id": WEB_TRACK_ID,
                    "uri": format!("spotify:track:{WEB_TRACK_ID}"),
                    "name": "Web 歌曲",
                    "artists": [{ "name": "Web 歌手" }],
                    "album": { "name": "Web 专辑", "images": [] },
                    "duration_ms": 123_000,
                    "external_urls": {},
                }],
                "total": 1,
                "next": null,
            },
        })
    }

    #[tokio::test]
    async fn partner_search_success_skips_web_api() {
        let transport = ScriptedTransport::new(vec![Ok(partner_search_answer())]);
        let partner = Partner::new(transport, StaticAuth);
        let io = ScriptedWebIo::new(Vec::new(), Vec::new());

        let body = handle_search_with_partner(&io, Some(&partner), &ctx(), "夜曲", 8.0, 0.0).await;

        assert_eq!(io.get_count(), 0, "partner 成功时不应再打 Web API");
        assert_eq!(body["songs"].as_array().expect("songs 数组").len(), 1);
        assert_eq!(body["songs"][0]["id"], json!(TRACK_ID));
        assert_eq!(body["provider"], "spotify");
        assert_eq!(body["configured"], true);
        assert_eq!(body["rawCount"], 1);
    }

    #[tokio::test]
    async fn partner_ordinary_failure_falls_back_to_web_api() {
        let transport = ScriptedTransport::new(vec![Err(TransportError::status(500, "boom"))]);
        let partner = Partner::new(transport, StaticAuth);
        let io = ScriptedWebIo::new(vec![Ok(web_search_answer())], Vec::new());

        let body = handle_search_with_partner(&io, Some(&partner), &ctx(), "夜曲", 8.0, 0.0).await;

        assert_eq!(io.get_count(), 1, "普通失败必须回退 Web API");
        assert_eq!(body["songs"].as_array().expect("songs 数组").len(), 1);
        assert_eq!(body["songs"][0]["id"], json!(WEB_TRACK_ID));
    }

    #[tokio::test]
    async fn partner_429_does_not_fall_back() {
        let transport = ScriptedTransport::new(vec![Err(TransportError::status(429, ""))]);
        let partner = Partner::new(transport, StaticAuth);
        let io = ScriptedWebIo::new(vec![Ok(web_search_answer())], Vec::new());

        let body = handle_search_with_partner(&io, Some(&partner), &ctx(), "夜曲", 8.0, 0.0).await;

        assert_eq!(io.get_count(), 0, "429 是致命失败，JS 不回退");
        assert_eq!(body["songs"].as_array().expect("songs 数组").len(), 0);
        assert_eq!(body["error"], "SPOTIFY_HTTP_429");
    }

    #[tokio::test]
    async fn partner_unavailable_uses_web_api_directly() {
        let io = ScriptedWebIo::new(vec![Ok(web_search_answer())], Vec::new());
        let no_partner: Option<&Partner<ScriptedTransport, StaticAuth>> = None;

        let body = handle_search_with_partner(&io, no_partner, &ctx(), "夜曲", 8.0, 0.0).await;

        assert_eq!(io.get_count(), 1, "partner 不可用应直接走 Web API");
        assert_eq!(body["songs"][0]["id"], json!(WEB_TRACK_ID));
    }

    #[tokio::test]
    async fn partner_library_set_bypasses_scope_gate() {
        let transport = ScriptedTransport::new(vec![Ok(json!({
            "data": { "addToLibrary": {} },
        }))]);
        let partner = Partner::new(transport, StaticAuth);
        let io = ScriptedWebIo::new(Vec::new(), Vec::new());

        // 令牌里没有 user-library-modify：走 partner 时不该撞 scope 门。
        let body = handle_library_set_with_partner(
            &io,
            Some(&partner),
            &ctx(),
            "track",
            &json!(TRACK_ID),
            true,
        )
        .await
        .expect("partner 成功就不该报错");

        assert_eq!(io.send_count(), 0, "partner 成功时不应再打 Web API");
        assert_eq!(body["success"], true);
        assert_eq!(body["saved"], true);
        assert_eq!(body["uri"], json!(partner_track_uri()));
    }

    #[tokio::test]
    async fn partner_library_set_429_does_not_fall_back() {
        let transport = ScriptedTransport::new(vec![Err(TransportError::status(429, ""))]);
        let partner = Partner::new(transport, StaticAuth);
        let io = ScriptedWebIo::new(Vec::new(), Vec::new());

        let error = handle_library_set_with_partner(
            &io,
            Some(&partner),
            &ctx_with_scopes(&["user-library-modify"]),
            "track",
            &json!(TRACK_ID),
            true,
        )
        .await
        .expect_err("429 必须直接抛");

        assert_eq!(error.status_code, 429);
        assert_eq!(io.send_count(), 0, "429 是致命失败，不回退 Web API");
    }

    #[tokio::test]
    async fn partner_failure_attaches_partner_failure_to_web_error() {
        let transport = ScriptedTransport::new(vec![Err(TransportError::status(500, "boom"))]);
        let partner = Partner::new(transport, StaticAuth);
        let io = ScriptedWebIo::new(Vec::new(), vec![Err(SpotifyApiError::new("web 也挂了"))]);

        let error = handle_library_set_with_partner(
            &io,
            Some(&partner),
            &ctx_with_scopes(&["user-library-modify"]),
            "track",
            &json!(TRACK_ID),
            true,
        )
        .await
        .expect_err("两条通道都失败时必须报错");

        assert_eq!(io.send_count(), 1, "普通失败应先回退 Web API");
        assert_eq!(error.details["partnerFailure"], json!("SPOTIFY_HTTP_500"));
    }
}
