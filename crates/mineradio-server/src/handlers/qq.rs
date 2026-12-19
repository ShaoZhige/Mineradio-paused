//! QQ 音乐：搜索、歌单、歌手/专辑、播放地址、歌词、评论与登录态。

use super::common::*;
use crate::api::send_json;
use crate::AppState;
use axum::http::StatusCode;
use axum::response::Response;
use mineradio_core::qq_artist_album::handle_qq_album_detail;
use mineradio_core::qq_artist_album::handle_qq_artist_detail;
use mineradio_core::qq_artist_album::QqArtistAlbumIo;
use mineradio_core::qq_login;
use mineradio_core::qq_login::parse_json_text;
use mineradio_core::qq_login::QqLoginIo;
use mineradio_core::qq_playback;
use mineradio_core::qq_playback::QqHttpCall;
use mineradio_core::qq_playback::QqPlaybackIo;
use mineradio_core::qq_playlist;
use mineradio_core::qq_playlist::handle_qq_playlist_tracks;
use mineradio_core::qq_playlist::handle_qq_user_playlists;
use mineradio_core::qq_playlist::QqPlaylistIo;
use mineradio_http::ua::DESKTOP_CHROME_UA;
use mineradio_http::HttpClient;
use mineradio_http::Request as HttpRequest;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;

// ---------------------------------------------------------------- QQ 登录

/// `.qq-cookie` 的路径。`QQ_COOKIE_FILE` 可覆盖，与 JS 的 `getQQCookieFile()` 一致。
pub(super) fn qq_cookie_path(state: &AppState) -> std::path::PathBuf {
    data_file_with_env(state, "QQ_COOKIE_FILE", ".qq-cookie")
}

pub(super) fn read_qq_cookie(state: &AppState) -> String {
    read_trimmed_file(&qq_cookie_path(state))
}

/// 写失败不该把登录拖垮（JS 的 `saveConfiguredCookieFile` 也吞异常）。
pub(super) fn write_qq_cookie(state: &AppState, text: &str) {
    write_text_file(&qq_cookie_path(state), text);
}

/// [`QqLoginIo`] 的 reqwest 实现。
pub(super) struct ReqwestQqIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
    pub(super) force_vip: bool,
}

impl ReqwestQqIo<'_> {
    /// 发一趟并解 JSON。非 2xx 也把 body 交回去 —— JS 的 `requestText` 不看状态码，
    /// 由上层看 `body.code`。
    async fn send(&self, url: &str, request: HttpRequest) -> Result<Value, String> {
        let text = match self.client.request_text(url, &request).await {
            Ok(text) => text,
            Err(error) => match error.status_code() {
                Some(_) => error.body().unwrap_or_default().to_string(),
                None => return Err(error.message()),
            },
        };
        parse_json_text(&text)
    }
}

impl QqLoginIo for ReqwestQqIo<'_> {
    async fn request_profile(&self, url: &str) -> Result<Value, String> {
        // `forceVip` 时超时收紧到 6.5s（JS 的 `timeoutMs: options.forceVip ? 6500 : 10000`）。
        let timeout = if self.force_vip { 6_500 } else { 10_000 };
        let mut request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(timeout))
            .header("referer", "https://y.qq.com/")
            .header("user-agent", DESKTOP_CHROME_UA);
        if !self.cookie.is_empty() {
            request = request.header("cookie", self.cookie.as_str());
        }
        self.send(url, request).await
    }

    async fn request_musicu(&self, payload: &Value) -> Result<Value, String> {
        let body = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
        let mut request = HttpRequest::get()
            .method("POST")
            .timeout(std::time::Duration::from_millis(4_200))
            .header("referer", "https://y.qq.com/")
            .header("user-agent", DESKTOP_CHROME_UA)
            .header("content-type", "application/json;charset=UTF-8")
            .body(body);
        if !self.cookie.is_empty() {
            request = request.header("cookie", self.cookie.as_str());
        }
        self.send(qq_login::QQ_MUSICU_URI, request).await
    }
}

/// QQ 曲库 IO：歌单、收藏、歌手、专辑四条路由共用。
///
/// 登录资料也走这一份（`QqLoginIo`）：`handleQQUserPlaylists` 的第一步就是
/// `getQQLoginInfo()`，与 `/api/qq/login/status` 同一套「没 uin / musicKey 就一次都不出网」。
pub(super) struct ReqwestQqCatalogIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
    /// 进程级「我的喜欢」封面缓存（对应 JS 的模块级 `qqLikedPlaylistCoverByUser`）。
    pub(super) covers: &'a std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl ReqwestQqCatalogIo<'_> {
    async fn send(&self, url: &str, request: HttpRequest) -> Result<Value, String> {
        let text = match self.client.request_text(url, &request).await {
            Ok(text) => text,
            Err(error) => match error.status_code() {
                Some(_) => error.body().unwrap_or_default().to_string(),
                None => return Err(error.message()),
            },
        };
        parse_json_text(&text)
    }

    /// 带 referer / UA / cookie 的 GET 底子。
    fn get(&self, referer: &str, timeout_ms: u64) -> HttpRequest {
        let mut request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(timeout_ms))
            .header("referer", referer)
            .header("user-agent", DESKTOP_CHROME_UA);
        if !self.cookie.is_empty() {
            request = request.header("cookie", self.cookie.as_str());
        }
        request
    }

    async fn get_json_core(
        &self,
        url: &str,
        params: &[(&str, String)],
        referer: &str,
    ) -> Result<Value, String> {
        let full = qq_playlist::with_query(url, params);
        self.send(&full, self.get(referer, 10_000)).await
    }

    async fn musicu_core(&self, payload: &Value) -> Result<Value, String> {
        let body = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
        let request = self
            .get("https://y.qq.com/", 10_000)
            .method("POST")
            .header("content-type", "application/json;charset=UTF-8")
            .body(body);
        self.send("https://u.y.qq.com/cgi-bin/musicu.fcg", request)
            .await
    }
}

impl QqLoginIo for ReqwestQqCatalogIo<'_> {
    async fn request_profile(&self, url: &str) -> Result<Value, String> {
        self.send(url, self.get("https://y.qq.com/", 10_000)).await
    }

    async fn request_musicu(&self, payload: &Value) -> Result<Value, String> {
        // `getQQLoginInfo` 的 musicu 探头超时 10s（不是 4.2s —— 那是登录页的 probe）。
        let body = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
        let request = self
            .get("https://y.qq.com/", 10_000)
            .method("POST")
            .header("content-type", "application/json;charset=UTF-8")
            .body(body);
        self.send(qq_login::QQ_MUSICU_URI, request).await
    }
}

impl QqPlaylistIo for ReqwestQqCatalogIo<'_> {
    async fn get_json(
        &self,
        url: &str,
        params: &[(&str, String)],
        referer: &str,
    ) -> Result<Value, String> {
        self.get_json_core(url, params, referer).await
    }

    async fn musicu(&self, payload: &Value, _cookie: bool) -> Result<Value, String> {
        self.musicu_core(payload).await
    }

    async fn login_info(&self) -> Value {
        qq_login::login_info(self, &self.cookie, now_ms() as i64).await
    }

    fn cached_liked_cover(&self, user_key: &str) -> String {
        self.covers
            .lock()
            .ok()
            .and_then(|map| map.get(user_key).cloned())
            .unwrap_or_default()
    }

    fn remember_liked_cover(&self, user_key: &str, cover: &str) {
        if let Ok(mut map) = self.covers.lock() {
            if cover.is_empty() {
                map.remove(user_key);
            } else {
                map.insert(user_key.to_string(), cover.to_string());
            }
        }
    }
}

impl QqArtistAlbumIo for ReqwestQqCatalogIo<'_> {
    async fn get_json(
        &self,
        url: &str,
        params: &[(&str, String)],
        referer: &str,
    ) -> Result<Value, String> {
        self.get_json_core(url, params, referer).await
    }

    async fn musicu(&self, payload: &Value, _cookie: bool) -> Result<Value, String> {
        self.musicu_core(payload).await
    }
}

/// `/api/qq/login/cookie`：归一化 → 校验 → 落盘 → 取资料。
pub(super) async fn qq_login_cookie(state: &AppState, body: Option<&[u8]>) -> Response {
    let body = body.map(parse_json_or_form).unwrap_or_else(|| json!({}));
    let check = qq_login::check_cookie(&body);
    if !check.playback_ready {
        return send_json(qq_login::rejection_body(&check), StatusCode::BAD_REQUEST);
    }
    write_qq_cookie(state, &check.normalized);

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "loggedIn": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqIo {
        client,
        cookie: check.normalized.clone(),
        force_vip: true,
    };
    let mut info = qq_login::login_info(&io, &check.normalized, now_ms() as i64).await;
    // `{ ...info, saved: true }`
    if let Value::Object(map) = &mut info {
        map.insert("saved".to_string(), Value::Bool(true));
    }
    send_json(info, StatusCode::OK)
}

/// `/api/qq/login/status`：读已落盘的 cookie 再走同一套编排。
///
/// `forceVip` / `force` 只影响两件事：资料超时收紧（6.5s）与「无条件重探」。
/// 这边没有 JS 的两层缓存，所以「重探」本来就是默认行为。
pub(super) async fn qq_login_status(state: &AppState, query: &Map<String, Value>) -> Response {
    let raw = query
        .get("forceVip")
        .filter(|value| mineradio_core::js::js_truthy(value))
        .or_else(|| {
            query
                .get("force")
                .filter(|value| mineradio_core::js::js_truthy(value))
        })
        .map(mineradio_core::js::js_string)
        .unwrap_or_default();
    let force_vip = matches!(raw.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
    let cookie = read_qq_cookie(state);

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "loggedIn": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqIo {
        client,
        cookie: cookie.clone(),
        force_vip,
    };
    let info = qq_login::login_info(&io, &cookie, now_ms() as i64).await;
    send_json(info, StatusCode::OK)
}

/// `/api/qq/logout`：清 `.qq-cookie` 与喜欢卡封面缓存，恒回成功。
///
/// JS 的 `saveQQCookie('')` 会同时清 `qqVipInfoCache` 与喜欢卡封面缓存；
/// 前者在 Rust 侧没有进程级缓存（每次请求现探），所以这里只清后者。
pub(super) fn qq_logout(state: &AppState) -> Response {
    write_qq_cookie(state, "");
    if let Ok(mut covers) = state.qq_liked_cover_cache.lock() {
        covers.clear();
    }
    send_json(
        json!({ "provider": "qq", "ok": true, "loggedIn": false }),
        StatusCode::OK,
    )
}

/// `/api/qq/user/playlists`：自建 / 收藏 / 喜欢三路并发（`Promise.allSettled` 语义）。
///
/// 前两路失败各自吞成空列表，第三路失败降级成带 warning 的喜欢卡片 —— 都**不**让整个
/// 路由 500。只有「连登录信息都拿不到」这种 infra 问题才走 500。
pub(super) async fn qq_user_playlists(state: &AppState) -> Response {
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "loggedIn": false, "error": "TLS backend unavailable", "playlists": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqCatalogIo {
        client,
        cookie,
        covers: &state.qq_liked_cover_cache,
    };
    send_json(handle_qq_user_playlists(&io).await, StatusCode::OK)
}

/// `/api/qq/playlist/tracks`：普通歌单走 fcg 接口，`liked`/`201` 走 musicu 的 `CgiGetDiss`。
pub(super) async fn qq_playlist_tracks(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = {
        let id = query_str(query, "id");
        if id.is_empty() {
            query_str(query, "disstid")
        } else {
            id
        }
    };
    // JS 收到的是原始字符串（甚至 `undefined`），parseInt 在 core 里做。
    let limit = Value::String(query_str(query, "limit").to_string());
    let offset = Value::String(query_str(query, "offset").to_string());
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "tracks": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqCatalogIo {
        client,
        cookie,
        covers: &state.qq_liked_cover_cache,
    };
    match handle_qq_playlist_tracks(&io, id, &limit, &offset).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "tracks": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qq/artist/detail`：歌手详情 + 前 N 首歌。
pub(super) async fn qq_artist_detail(state: &AppState, query: &Map<String, Value>) -> Response {
    let mid = {
        let mid = query_str(query, "mid");
        if mid.is_empty() {
            query_str(query, "singermid")
        } else {
            mid
        }
    };
    // 路由层先夹：`Math.max(10, Math.min(80, parseInt(limit || '36', 10) || 36))`。
    let limit = Value::from(qq_playlist::clamp_int(
        &Value::String(query_str(query, "limit").to_string()),
        10,
        80,
        36,
    ));
    if mid.is_empty() {
        return send_json(
            json!({ "provider": "qq", "error": "MISSING_SINGER_MID", "artist": null, "songs": [] }),
            StatusCode::BAD_REQUEST,
        );
    }
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "artist": null, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqCatalogIo {
        client,
        cookie,
        covers: &state.qq_liked_cover_cache,
    };
    match handle_qq_artist_detail(&io, mid, &limit).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "artist": null, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qq/album/detail`：专辑详情 + 前 N 首歌。
pub(super) async fn qq_album_detail(state: &AppState, query: &Map<String, Value>) -> Response {
    let mid = {
        let mid = query_str(query, "mid");
        if !mid.is_empty() {
            mid
        } else {
            let album_mid = query_str(query, "albummid");
            if album_mid.is_empty() {
                query_str(query, "albumMid")
            } else {
                album_mid
            }
        }
    };
    // 路由层先夹：`Math.max(10, Math.min(120, parseInt(limit || '80', 10) || 80))`。
    let limit = Value::from(qq_playlist::clamp_int(
        &Value::String(query_str(query, "limit").to_string()),
        10,
        120,
        80,
    ));
    if mid.is_empty() {
        return send_json(
            json!({ "provider": "qq", "error": "MISSING_ALBUM_MID", "album": null, "songs": [] }),
            StatusCode::BAD_REQUEST,
        );
    }
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "album": null, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqCatalogIo {
        client,
        cookie,
        covers: &state.qq_liked_cover_cache,
    };
    match handle_qq_album_detail(&io, mid, &limit).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "album": null, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// QQ 播放三路由（song/url、lyric、song/comments）的 IO：请求、探测、时钟、随机数。
pub(super) struct ReqwestQqPlaybackIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
}

impl ReqwestQqPlaybackIo<'_> {
    async fn send(&self, call: &QqHttpCall) -> Result<String, String> {
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(call.timeout_ms));
        for (name, value) in &call.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if call.body.is_some() || call.method != "GET" {
            request = request.method(call.method);
        }
        if let Some(body) = &call.body {
            request = request.body(body.clone());
        }
        match self.client.request_text(&call.url, &request).await {
            Ok(text) => Ok(text),
            // JS `requestText`：非 2xx 抛 `HTTP <status>`，调用方按这个字符串兜底。
            Err(error) => match error.status_code() {
                Some(status) => Err(format!("HTTP {}", status as i64)),
                None => Err(error.message()),
            },
        }
    }
}

impl QqPlaybackIo for ReqwestQqPlaybackIo<'_> {
    async fn http(&self, call: &QqHttpCall) -> Result<String, String> {
        self.send(call).await
    }

    async fn probe_audio(&self, url: &str, timeout_ms: i64) -> Value {
        let timeout_ms = timeout_ms.max(800) as u64;
        let request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(timeout_ms))
            .header(
                "range",
                format!("bytes=0-{}", qq_playback::AUDIO_URL_PROBE_BYTES - 1),
            )
            .header("accept", "*/*")
            .header("referer", "https://y.qq.com/")
            .header("user-agent", DESKTOP_CHROME_UA);
        match self
            .client
            .request_prefix(url, &request, qq_playback::AUDIO_URL_PROBE_BYTES)
            .await
        {
            Ok(raw) => qq_playback::evaluate_audio_probe(
                raw.status as i64,
                raw.header("content-type").unwrap_or_default(),
                &raw.body,
            ),
            // `probePlaybackAudioUrl` 把超时和其它网络错误都折成 `{ok:false, reason}`。
            Err(mineradio_http::HttpError::Timeout) => {
                json!({ "ok": false, "status": 0, "reason": "timeout" })
            }
            Err(_) => json!({ "ok": false, "status": 0, "reason": "network" }),
        }
    }

    fn cookie(&self) -> &str {
        &self.cookie
    }

    fn now_ms(&self) -> i64 {
        now_ms() as i64
    }

    fn random(&self) -> f64 {
        let mut bytes = [0u8; 8];
        fill_random(&mut bytes);
        let raw = u64::from_le_bytes(bytes);
        // 取高 53 位 → [0,1) 的 double，同 `Math.random`。
        (raw >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// `/api/qq/song/url`：vkey → 候选直链 → 逐个探测，返回第一个可播的。
pub(super) async fn qq_song_url(state: &AppState, query: &Map<String, Value>) -> Response {
    let mid = first_query(query, &["mid", "id"]);
    let media_mid = first_query(query, &["mediaMid", "media_mid"]);
    let quality = query_str(query, "quality");
    // JS 的 `playbackHints` 只取 query 里的这五个键，`||` 语义 → 取第一个非空。
    let hints = json!({
        "vipRequired": first_query(query, &["vipRequired"]),
        "needVip": first_query(query, &["needVip", "need_vip"]),
        "onlyVipPlayable": first_query(query, &["onlyVipPlayable", "only_vip_playable"]),
        "privilege": first_query(query, &["privilege", "mediaPrivilege", "media_privilege"]),
        "fee": first_query(query, &["fee"]),
    });
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "url": "", "playable": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqPlaybackIo { client, cookie };
    match qq_playback::handle_qq_song_url(&io, mid, media_mid, quality, &hints).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "url": "", "playable": false, "error": error }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qq/lyric`：musicu 优先，空则回落老 fcg 接口。
pub(super) async fn qq_lyric(state: &AppState, query: &Map<String, Value>) -> Response {
    let mid = first_query(query, &["mid", "songmid"]);
    let id = first_query(query, &["id", "qqId"]);
    if mid.is_empty() && id.is_empty() {
        return send_json(
            json!({ "provider": "qq", "error": "Missing QQ song mid or id", "lyric": "" }),
            StatusCode::BAD_REQUEST,
        );
    }
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "lyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqPlaybackIo { client, cookie };
    match qq_playback::handle_qq_lyric(&io, mid, &Value::String(id.to_string())).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "lyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qq/song/comments`：`limit` 夹到 [6,50]（缺省 20），`offset` 下限 0。
pub(super) async fn qq_song_comments(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = first_query(query, &["id", "qqId"]);
    let mid = first_query(query, &["mid", "songmid"]);
    let limit = qq_playlist::clamp_int(
        &Value::String(query_str(query, "limit").to_string()),
        6,
        50,
        20,
    );
    let offset = qq_playlist::clamp_int(
        &Value::String(query_str(query, "offset").to_string()),
        0,
        9_007_199_254_740_991,
        0,
    );
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "comments": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqPlaybackIo { client, cookie };
    match qq_playback::handle_qq_song_comments(&io, id, mid, limit, offset).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "comments": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qq/search`：QQ 音乐搜索。
///
/// 编排在 [`mineradio_core::qq_search`]（20 条回放钉着 **请求序列**与**签名 URL**），
/// 这里只做参数 clamp、真实 HTTP 与状态码。
///
/// 三段上游**全程匿名** —— `handleQQSearch(keywords, limit, offset)` 连 cookie 都不收，
/// 所以这里**不读** `.qq-cookie`（登录态只影响播放票据，不影响搜索）。
pub(super) async fn qq_search(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::qq_search::handle_qq_search;

    // 路由层的下限是 4（`Math.max(4, Math.min(30, …))`），比 core 里的 `Math.max(1, …)` 宽一档。
    let limit = clamped_query_int(query, "limit", 4, 30, 12);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let keywords = query_str(query, "keywords");

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };

    // `String(Date.now()) + String(Math.random()).slice(2, 8)` —— 它是签名输入的一部分。
    let search_id = format!("{}{}", now_ms() as i64, random_six_digits());
    let io = ReqwestQqSearchIo { client };
    match handle_qq_search(&io, keywords, limit, offset, &search_id).await {
        Ok(songs) => {
            let count = songs.len() as i64;
            send_json(
                json!({
                    "provider": "qq",
                    "songs": songs,
                    "offset": offset,
                    "limit": limit,
                    "nextOffset": offset + count,
                    "hasMore": count >= limit,
                }),
                StatusCode::OK,
            )
        }
        // 只有 `qqSmartboxSearch` 的错会走到这里（全量搜索与 detail 的错都在编排层吞了）。
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `String(Math.random()).slice(2, 8)`：6 位数字（可能带前导零）。
///
/// 不引 `rand`：`Math.random` 本来也不是密码学随机，只要「每请求不同」即可。
/// 与 [`random_token`] 同一套混合手法，只保留低 6 位。
pub(super) fn random_six_digits() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mixed = nanos ^ (seq + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!("{:06}", mixed % 1_000_000)
}

/// [`QqSearchIo`] 的 reqwest 实现：**只发请求、只回文本**。
///
/// 解析（严格 `JSON.parse` 还是剥 JSONP）留给 `qq_search` 的编排层 —— 那才是
/// 与 JS 的 `requestJson` / `qqMusicRequest` 一一对应的地方。
pub(super) struct ReqwestQqSearchIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl ReqwestQqSearchIo<'_> {
    /// `requestText`：非 2xx 时 reject `HTTP <status>`（JS 就是这条文本）。
    async fn send(&self, request: HttpRequest, url: &str) -> Result<String, String> {
        match self.client.request_text(url, &request).await {
            Ok(text) => Ok(text),
            Err(error) => match error.status_code() {
                Some(status) => Err(format!("HTTP {status}")),
                None => Err(error.message()),
            },
        }
    }
}

impl mineradio_core::qq_search::QqSearchIo for ReqwestQqSearchIo<'_> {
    async fn get_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
    ) -> Result<String, String> {
        // `requestText` 的默认超时是 `opts.timeoutMs || 10000`。
        let mut request = HttpRequest::get().timeout(std::time::Duration::from_millis(10_000));
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        self.send(request, url).await
    }

    async fn post_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
        body: &str,
    ) -> Result<String, String> {
        let mut request = HttpRequest::get()
            .method("POST")
            .timeout(std::time::Duration::from_millis(10_000))
            .body(body.to_string());
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        self.send(request, url).await
    }
}
