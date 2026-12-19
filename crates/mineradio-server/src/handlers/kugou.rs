//! 酷狗音乐：搜索、歌单、歌词、播放地址、推荐、红心/加歌与登录态。

use super::common::*;
use crate::api::send_json;
use crate::AppState;
use axum::http::StatusCode;
use axum::response::Response;
use mineradio_core::kugou_login;
use mineradio_core::kugou_login::KugouLoginIo;
use mineradio_core::kugou_login::KugouRequest;
use mineradio_http::HttpClient;
use mineradio_http::Request as HttpRequest;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;

pub(super) fn kugou_cookie_path(state: &AppState) -> std::path::PathBuf {
    data_file_with_env(state, "KUGOU_COOKIE_FILE", ".kugou-cookie")
}

pub(super) fn read_kugou_cookie(state: &AppState) -> String {
    read_trimmed_file(&kugou_cookie_path(state))
}

/// 写失败不该把登录拖垮（JS 的 `saveKugouCookie` 里也是吞异常）。
pub(super) fn write_kugou_cookie(state: &AppState, text: &str) {
    write_text_file(&kugou_cookie_path(state), text);
}

/// [`KugouLoginIo`] 的 reqwest 实现。
///
/// 酷狗这边失败语义与 QQ 不同：JS 的 `requestText` 在 **HTTP >= 400** 时直接 throw，
/// 不看 body —— 所以这里也回 `Err`，交给上层各自 catch。
pub(super) struct ReqwestKugouIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl KugouLoginIo for ReqwestKugouIo<'_> {
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, String> {
        // JS：`Math.max(250, Number(opts.timeoutMs) || 12000)`。
        let timeout =
            std::time::Duration::from_millis(request.timeout_ms.unwrap_or(12_000).max(250));
        let mut http = HttpRequest::get()
            .method(request.method.clone())
            .timeout(timeout);
        for (name, value) in &request.headers {
            http = http.header(name.clone(), value.clone());
        }
        if let Some(body) = &request.body {
            http = http.body(body.clone());
        }
        // `client.request_json` = `requestText` + `JSON.parse`，与 JS 的 `requestJson` 同形。
        self.client
            .request_json(&request.url, &http)
            .await
            .map_err(|error| match error.status_code() {
                Some(code) => format!("HTTP {code}"),
                None => error.message(),
            })
    }
}

/// `/api/kugou/login/cookie`：归一化 → 校验 → 落盘 → 取资料。
///
/// 放行条件是 `auth.loggedIn || parseCookieString(normalized).kg_mid` ——
/// **只有 `kg_mid` 也能存**（那是游客态的设备 id），此时 `partial` 为 `false`。
pub(super) async fn kugou_login_cookie(state: &AppState, body: Option<&[u8]>) -> Response {
    let body = body.map(parse_json_or_form).unwrap_or_else(|| json!({}));
    let check = kugou_login::check_cookie(&body);
    if !check.accepted() {
        return send_json(kugou_login::rejection_body(), StatusCode::BAD_REQUEST);
    }
    write_kugou_cookie(state, &check.normalized);

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "loggedIn": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouIo { client };
    // 会员历史要跨请求共享，所以整段编排持着锁跑（JS 是单线程，语义一致）。
    let mut history = kugou_login::shared_history().lock().await;
    let mut info = kugou_login::login_info(&io, &check.normalized, now_ms(), &mut *history).await;
    drop(history);
    // `{ ...info, saved: true, partial: auth.loggedIn && !auth.playbackReady }`
    if let Value::Object(map) = &mut info {
        map.insert("saved".to_string(), Value::Bool(true));
        map.insert(
            "partial".to_string(),
            Value::Bool(check.logged_in && !check.playback_ready),
        );
    }
    send_json(info, StatusCode::OK)
}

/// `/api/kugou/login/status`：读已落盘的 cookie 再走同一套编排。
pub(super) async fn kugou_login_status(state: &AppState) -> Response {
    let cookie = read_kugou_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "loggedIn": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouIo { client };
    let mut history = kugou_login::shared_history().lock().await;
    let info = kugou_login::login_info(&io, &cookie, now_ms(), &mut *history).await;
    drop(history);
    send_json(info, StatusCode::OK)
}

/// [`mineradio_core::kugou_library::KugouLibraryIo`] 的 reqwest 实现。
///
/// 与 JS 的 `requestJson` 同形：HTTP >= 400 时 `requestText` 先 throw、body 不解析，
/// 所以这里直接 `Err`（错误文案 `HTTP <status>` 或底层 message）。
pub(super) struct ReqwestKugouLibraryIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl mineradio_core::kugou_library::KugouLibraryIo for ReqwestKugouLibraryIo<'_> {
    async fn request_json(
        &self,
        request: &KugouRequest,
    ) -> Result<Value, mineradio_core::kugou_library::KugouIoError> {
        let timeout =
            std::time::Duration::from_millis(request.timeout_ms.unwrap_or(12_000).max(250));
        let mut http = HttpRequest::get()
            .method(request.method.clone())
            .timeout(timeout);
        for (name, value) in &request.headers {
            http = http.header(name.clone(), value.clone());
        }
        if let Some(body) = &request.body {
            http = http.body(body.clone());
        }
        self.client
            .request_json(&request.url, &http)
            .await
            .map_err(|error| match error.status_code() {
                Some(code) => {
                    mineradio_core::kugou_library::KugouIoError::new(format!("HTTP {code}"))
                }
                None => mineradio_core::kugou_library::KugouIoError::new(error.message()),
            })
    }
}

/// `/api/kugou/logout`：清 cookie 文件（JS 的 `saveKugouCookie('')`），回 `{ok:true}`。
pub(super) async fn kugou_logout(state: &AppState) -> Response {
    write_kugou_cookie(state, "");
    send_json(
        json!({ "provider": "kugou", "loggedIn": false, "ok": true }),
        StatusCode::OK,
    )
}

/// `/api/kugou/user/playlists`：自建 + 收藏歌单。
pub(super) async fn kugou_user_playlists(state: &AppState) -> Response {
    use mineradio_core::kugou_library::handle_user_playlists;

    let cookie = read_kugou_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "loggedIn": false, "error": "TLS backend unavailable", "playlists": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouLibraryIo { client };
    let body = handle_user_playlists(&io, &cookie, now_ms()).await;
    send_json(body, StatusCode::OK)
}

/// `/api/kugou/playlist/tracks`：歌单曲目（含 `limit`/`offset` 分页探测）。
pub(super) async fn kugou_playlist_tracks(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    use mineradio_core::kugou_library::handle_playlist_tracks;

    // `const id = url.searchParams.get('id') || url.searchParams.get('global_collection_id') || '';`
    let id = if !query_str(query, "id").is_empty() {
        query_str(query, "id")
    } else {
        query_str(query, "global_collection_id")
    };
    // `paged = url.searchParams.has('limit') || url.searchParams.has('offset')`
    let paged = query.contains_key("limit") || query.contains_key("offset");
    let limit = clamped_query_int(query, "limit", 10, 50, 50);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);

    let cookie = read_kugou_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "tracks": [], "total": 0, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouLibraryIo { client };
    let body = handle_playlist_tracks(
        &io,
        &Value::String(id.to_string()),
        &cookie,
        paged,
        limit as f64,
        offset as f64,
        now_ms(),
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// [`mineradio_core::kugou_social::KugouSocialIo`] 与 [`KugouLibraryIo`] 的 reqwest 实现。
///
/// K3 的四条路由既走安卓网关（`request_json`），又要借歌单翻页去「我喜欢」里找 fileid，
/// 所以同一个 io 同时实现两个 trait。
pub(super) struct ReqwestKugouSocialIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl ReqwestKugouSocialIo<'_> {
    async fn request_json_value(&self, request: &KugouRequest) -> Result<Value, String> {
        let timeout =
            std::time::Duration::from_millis(request.timeout_ms.unwrap_or(12_000).max(250));
        let mut http = HttpRequest::get()
            .method(request.method.clone())
            .timeout(timeout);
        for (name, value) in &request.headers {
            http = http.header(name.clone(), value.clone());
        }
        if let Some(body) = &request.body {
            http = http.body(body.clone());
        }
        self.client
            .request_json(&request.url, &http)
            .await
            .map_err(|error| match error.status_code() {
                Some(code) => format!("HTTP {code}"),
                None => error.message(),
            })
    }
}

impl mineradio_core::kugou_library::KugouLibraryIo for ReqwestKugouSocialIo<'_> {
    async fn request_json(
        &self,
        request: &KugouRequest,
    ) -> Result<Value, mineradio_core::kugou_library::KugouIoError> {
        self.request_json_value(request)
            .await
            .map_err(mineradio_core::kugou_library::KugouIoError::new)
    }
}

impl mineradio_core::kugou_social::KugouSocialIo for ReqwestKugouSocialIo<'_> {
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, String> {
        self.request_json_value(request).await
    }

    async fn tracks_page(&self, list_id: &str, cookie: &str, offset: f64, now_ms: f64) -> Value {
        mineradio_core::kugou_social::tracks_page_via_library(self, list_id, cookie, offset, now_ms)
            .await
    }
}

/// `/api/kugou/recommendations`：猜你喜欢（登录门槛按 JS 回 200 + `KUGOU_AUTH_REQUIRED`）。
pub(super) async fn kugou_recommendations(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    use mineradio_core::kugou_social::handle_guess_like;

    // `limit = Math.max(4, Math.min(20, parseInt(limit || '12', 10) || 12))`
    let limit = clamped_query_int(query, "limit", 4, 20, 12);
    let cookie = read_kugou_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "error": "TLS backend unavailable", "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouSocialIo { client };
    let body = handle_guess_like(&io, &cookie, limit as f64, now_ms()).await;
    send_json(body, StatusCode::OK)
}

/// `/api/kugou/song/like/check`：批量查「喜欢」状态。
pub(super) async fn kugou_song_like_check(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    use mineradio_core::kugou_social::handle_like_check;

    // `hashes = url.searchParams.get('hashes') || url.searchParams.get('hash') || ''`
    let raw = if !query_str(query, "hashes").is_empty() {
        query_str(query, "hashes")
    } else {
        query_str(query, "hash")
    };
    let cookie = read_kugou_cookie(state);
    // JS 先判 `kugouCookieHasPlayback`：未登录根本不打上游，直接回 200。
    let auth = mineradio_core::kugou_credentials::extract_auth(&json!(cookie));
    if !auth.playback_ready {
        return send_json(
            json!({ "provider": "kugou", "loggedIn": false, "liked": {}, "error": "KUGOU_AUTH_REQUIRED" }),
            StatusCode::OK,
        );
    }
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "liked": {}, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouSocialIo { client };
    let body = handle_like_check(&io, &cookie, raw, now_ms()).await;
    send_json(body, StatusCode::OK)
}

/// `/api/kugou/song/like`：喜欢 / 取消喜欢（未登录时 JS 回 **401**）。
pub(super) async fn kugou_song_like(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::kugou_social::handle_like_toggle;

    let cookie = read_kugou_cookie(state);
    let auth = mineradio_core::kugou_credentials::extract_auth(&json!(cookie));
    if !auth.playback_ready {
        return send_json(
            json!({ "provider": "kugou", "success": false, "error": "KUGOU_AUTH_REQUIRED" }),
            StatusCode::UNAUTHORIZED,
        );
    }
    let parsed: Value = body
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .unwrap_or_else(|| json!({}));
    let song = parsed.get("song").cloned().unwrap_or_else(|| json!({}));
    // `String(body.like != null ? body.like : (url.searchParams.get('like') || 'true')) !== 'false'`
    let like_value = parsed.get("like").cloned().unwrap_or(Value::Null);
    let like_text = if like_value.is_null() {
        let from_query = query_str(query, "like");
        if from_query.is_empty() {
            "true".to_string()
        } else {
            from_query.to_string()
        }
    } else {
        match &like_value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        }
    };
    let like = like_text != "false";
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "success": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouSocialIo { client };
    match handle_like_toggle(&io, &cookie, &song, like, now_ms()).await {
        Ok(payload) => send_json(payload, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "kugou", "success": false, "error": error }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/kugou/playlist/add-song`：把一首歌加进指定歌单（同样有 401 门槛）。
pub(super) async fn kugou_playlist_add_song(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::kugou_social::handle_add_song;

    let cookie = read_kugou_cookie(state);
    let auth = mineradio_core::kugou_credentials::extract_auth(&json!(cookie));
    if !auth.playback_ready {
        return send_json(
            json!({ "provider": "kugou", "success": false, "error": "KUGOU_AUTH_REQUIRED" }),
            StatusCode::UNAUTHORIZED,
        );
    }
    let parsed: Value = body
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .unwrap_or_else(|| json!({}));
    // `const pid = body.pid || url.searchParams.get('pid') || ''`
    let pid = parsed
        .get("pid")
        .map(|value| match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| query_str(query, "pid").to_string());
    if pid.is_empty() {
        return send_json(
            json!({ "provider": "kugou", "success": false, "error": "Missing playlist id" }),
            StatusCode::BAD_REQUEST,
        );
    }
    // `const song = body.song || body;`
    let song = parsed
        .get("song")
        .cloned()
        .unwrap_or_else(|| parsed.clone());
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "success": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouSocialIo { client };
    match handle_add_song(&io, &cookie, &pid, &song, now_ms()).await {
        Ok(payload) => send_json(payload, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "kugou", "success": false, "error": error }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// [`mineradio_core::kugou_lyric::KugouLyricIo`] 的 reqwest 实现。
pub(super) struct ReqwestKugouLyricIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl mineradio_core::kugou_lyric::KugouLyricIo for ReqwestKugouLyricIo<'_> {
    async fn request_json(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
        timeout_ms: f64,
    ) -> Result<Value, String> {
        let timeout = std::time::Duration::from_millis((timeout_ms.max(250.0)) as u64);
        let mut request = HttpRequest::get().timeout(timeout);
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        match self.client.request_json(url, &request).await {
            Ok(payload) => Ok(payload),
            Err(error) => match error.status_code() {
                Some(code) => Err(format!("HTTP {code}")),
                None => Err(error.message()),
            },
        }
    }
}

/// `/api/kugou/lyric`：krcs 搜索 → 下载 → 尽力 base64。
pub(super) async fn kugou_lyric(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::kugou_lyric::handle_kugou_lyric;

    // `const hash = url.searchParams.get('hash') || url.searchParams.get('id') || '';`
    let hash = if !query_str(query, "hash").is_empty() {
        query_str(query, "hash")
    } else {
        query_str(query, "id")
    };
    let album_audio_id = if !query_str(query, "albumAudioId").is_empty() {
        query_str(query, "albumAudioId")
    } else {
        query_str(query, "album_audio_id")
    };
    // `const duration = url.searchParams.get('duration') || '';`
    let duration = Value::String(query_str(query, "duration").to_string());
    if hash.is_empty() {
        return send_json(
            json!({ "provider": "kugou", "error": "Missing Kugou hash", "lyric": "" }),
            StatusCode::BAD_REQUEST,
        );
    }

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "error": "TLS backend unavailable", "lyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouLyricIo { client };
    match handle_kugou_lyric(&io, hash, album_audio_id, &duration).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "kugou", "error": error, "lyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/kugou/song/url`：播放地址编排。
///
/// 参数映射照 JS 路由块：每个 query 键先取 camelCase 再取 snake_case 兜底；核心只认
/// JS 的对象键名（`vipRequired` / `needVip` / `onlyVipPlayable` / `privilege`），
/// 所以兜底在 server 层做完。错误也写在 payload 里（200）——与 JS 一致。
pub(super) async fn kugou_song_url(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::kugou_playback::handle_kugou_song_url;

    let pick = |first: &str, second: &str| -> Value {
        let value = query_str(query, first);
        Value::String(if value.is_empty() {
            query_str(query, second).to_string()
        } else {
            value.to_string()
        })
    };
    let pick3 = |first: &str, second: &str, third: &str| -> Value {
        for key in [first, second, third] {
            let value = query_str(query, key);
            if !value.is_empty() {
                return Value::String(value.to_string());
            }
        }
        Value::String(String::new())
    };

    let mut params = Map::new();
    params.insert("hash".into(), pick("hash", "id"));
    params.insert("albumId".into(), pick("albumId", "album_id"));
    params.insert("hqHash".into(), pick("hqHash", "hq_hash"));
    params.insert("sqHash".into(), pick("sqHash", "sq_hash"));
    params.insert("resHash".into(), pick("resHash", "res_hash"));
    params.insert(
        "quality".into(),
        Value::String(query_str(query, "quality").to_string()),
    );
    params.insert(
        "vipRequired".into(),
        Value::String(query_str(query, "vipRequired").to_string()),
    );
    params.insert("needVip".into(), pick("needVip", "need_vip"));
    params.insert(
        "onlyVipPlayable".into(),
        pick("onlyVipPlayable", "only_vip_playable"),
    );
    params.insert(
        "privilege".into(),
        pick3("privilege", "mediaPrivilege", "media_privilege"),
    );
    params.insert(
        "fee".into(),
        Value::String(query_str(query, "fee").to_string()),
    );
    // 两个 id 各有自己的兜底链（JS 里是两次独立的三元），不能互相借用。
    let mut album_audio_id = query_str(query, "albumAudioId");
    if album_audio_id.is_empty() {
        album_audio_id = query_str(query, "album_audio_id");
    }
    if album_audio_id.is_empty() {
        album_audio_id = query_str(query, "mixSongId");
    }
    let mut mix_song_id = query_str(query, "mixSongId");
    if mix_song_id.is_empty() {
        mix_song_id = query_str(query, "albumAudioId");
    }
    if mix_song_id.is_empty() {
        mix_song_id = query_str(query, "album_audio_id");
    }
    params.insert(
        "albumAudioId".into(),
        Value::String(album_audio_id.to_string()),
    );
    params.insert("mixSongId".into(), Value::String(mix_song_id.to_string()));

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "url": "", "playable": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let cookie = read_kugou_cookie(state);
    let io = ReqwestKugouIo { client };
    let body = handle_kugou_song_url(
        &io,
        &Value::Object(params),
        &cookie,
        now_ms(),
        &state.kugou_playback,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/kugou/search`：酷狗搜索。
///
/// 编排在 [`mineradio_core::kugou_search`]（18 条回放钉着 **请求序列**、映射与分页），
/// 这里只做参数 clamp、真实 HTTP、共享缓存与状态码。
///
/// 与 QQ 那条不同：**要读 `.kugou-cookie`**。搜索本身不校验登录，但请求串里的
/// `userid` / `token` / `mid`（以及 `Cookie:` 头）都来自它 —— 登录态影响的是
/// 上游给的 `Privilege`（进而 `playable`），所以同一句关键词换个账号结果不同。
pub(super) async fn kugou_search(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::kugou_search::handle_kugou_search;

    // 路由层的 clamp：`Math.max(4, Math.min(20, …))` / `Math.max(0, …)`（比 core 宽一档）。
    let limit = clamped_query_int(query, "limit", 4, 20, 12);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let keywords = query_str(query, "keywords");

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "error": "TLS backend unavailable", "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };

    let io = ReqwestKugouSearchIo { client };
    let cookie = Value::String(read_kugou_cookie(state));
    let outcome = handle_kugou_search(
        &io,
        &Value::String(keywords.to_string()),
        &json!(limit),
        &cookie,
        &json!(offset),
        &state.kugou_search_cache,
        now_ms(),
    )
    .await;
    match outcome {
        Ok(songs) => {
            let count = songs.len() as i64;
            send_json(
                json!({
                    "provider": "kugou",
                    "songs": songs,
                    "offset": offset,
                    "limit": limit,
                    "nextOffset": offset + count,
                    "hasMore": count >= limit,
                }),
                StatusCode::OK,
            )
        }
        // 上游 `status !== 1` / 形状不对 / HTTP 错误都走这里（JS 的 catch 只有这一层）。
        Err(error) => send_json(
            json!({ "provider": "kugou", "error": error, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// [`KugouSearchIo`] 的 reqwest 实现：**只发请求、只回文本**。
///
/// 解析（严格 `JSON.parse` 与那句 `Invalid JSON from <url>`）留给编排层 ——
/// 与 QQ 那一刀同一个约定，这里只把 HTTP 状态码翻成 `HTTP <status>`。
pub(super) struct ReqwestKugouSearchIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl mineradio_core::kugou_search::KugouSearchIo for ReqwestKugouSearchIo<'_> {
    async fn get_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
    ) -> Result<String, String> {
        // 酷狗自己的 `requestText` 默认超时是 `opts.timeoutMs || 12000`（不是 qq 那边的 10000）。
        let mut request = HttpRequest::get().timeout(std::time::Duration::from_millis(12_000));
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        match self.client.request_text(url, &request).await {
            Ok(text) => Ok(text),
            Err(error) => match error.status_code() {
                Some(status) => Err(format!("HTTP {status}")),
                None => Err(error.message()),
            },
        }
    }
}
