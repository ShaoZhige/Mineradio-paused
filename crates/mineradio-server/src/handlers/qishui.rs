//! 汽水音乐：搜索、Feed、评论、歌词、播放地址、红心、歌单/专辑收藏与登录态。

use super::common::*;
use crate::api::send_json;
use crate::AppState;
use axum::http::Method;
use axum::http::StatusCode;
use axum::response::Response;
use mineradio_core::qishui_extra;
use mineradio_core::qishui_library;
use mineradio_core::qishui_library::QishuiLibraryIo;
use mineradio_core::qishui_status;
use mineradio_core::qishui_status::OAuthInput;
use mineradio_core::qishui_status::StatusDeps;
use mineradio_http::HttpClient;
use mineradio_http::Request as HttpRequest;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;

pub(super) fn qishui_cookie_path(state: &AppState) -> std::path::PathBuf {
    data_file_with_env(state, "QISHUI_COOKIE_FILE", ".qishui-cookie")
}

pub(super) fn qishui_token_path(state: &AppState) -> std::path::PathBuf {
    data_file_with_env(state, "QISHUI_TOKEN_FILE", ".qishui-token")
}

pub(super) fn read_qishui_cookie(state: &AppState) -> String {
    read_trimmed_file(&qishui_cookie_path(state))
}

pub(super) fn write_qishui_cookie(state: &AppState, text: &str) {
    write_text_file(&qishui_cookie_path(state), text);
}

/// `qishuiAccessTokenInfo()` 的宿主半边：先看三个环境变量，再看令牌文件。
///
/// 🔴 **加密信封解不开**。JS 用 `safeStorage` 派生主密钥解 `.qishui-token` 的 `MR1` 信封；
/// Rust 壳目前没有那条主密钥链路（P4 的凭据层才管这个），所以读到信封时按"没有令牌"处理，
/// 而不是把密文当令牌发出去。明文令牌（环境变量 / 手写的文件）照常工作。
pub(super) fn read_qishui_token(state: &AppState) -> (String, String) {
    for key in [
        "QISHUI_ACCESS_TOKEN",
        "DOUYIN_ACCESS_TOKEN",
        "DOUYIN_OPEN_ACCESS_TOKEN",
    ] {
        if let Ok(raw) = std::env::var(key) {
            let token = qishui_status::normalize_token(&raw);
            if !token.is_empty() {
                return (token, format!("env:{key}"));
            }
        }
    }
    let file = qishui_token_path(state);
    let Ok(raw) = std::fs::read_to_string(&file) else {
        return (String::new(), String::new());
    };
    let trimmed = raw.trim();
    if mineradio_core::credential_store::is_credential_envelope(&serde_json::Value::String(
        trimmed.to_string(),
    )) {
        return (String::new(), String::new());
    }
    let token = qishui_status::normalize_token(trimmed);
    if token.is_empty() {
        (String::new(), String::new())
    } else {
        (token, "file".to_string())
    }
}

/// 组装 [`StatusDeps`]：宿主只管把环境变量与令牌文件翻译成结构化状态。
///
/// OAuth 的**配置文件**（`.qishui-oauth.json`）这一版没读：DEV 环境基本都走环境变量，
/// 而文件配置的解密同样卡在主密钥上。缺的三项会原样出现在 `oauthMissing` 里。
pub(super) fn qishui_deps(state: &AppState) -> StatusDeps {
    let (token, token_source) = read_qishui_token(state);

    let first_env = |keys: &[&str]| -> String {
        keys.iter()
            .filter_map(|key| std::env::var(key).ok())
            .map(|value| value.trim().to_string())
            .find(|value| !value.is_empty())
            .unwrap_or_default()
    };
    let client_key = first_env(&[
        "QISHUI_OAUTH_CLIENT_KEY",
        "QISHUI_CLIENT_KEY",
        "DOUYIN_CLIENT_KEY",
    ]);
    let client_secret = first_env(&[
        "QISHUI_OAUTH_CLIENT_SECRET",
        "QISHUI_CLIENT_SECRET",
        "DOUYIN_CLIENT_SECRET",
    ]);
    let redirect_uri = first_env(&[
        "QISHUI_OAUTH_REDIRECT_URI",
        "QISHUI_REDIRECT_URI",
        "DOUYIN_REDIRECT_URI",
    ]);
    let scope = first_env(&["QISHUI_OAUTH_SCOPE", "DOUYIN_OAUTH_SCOPE"]);
    let config_source = if client_key.is_empty()
        && client_secret.is_empty()
        && redirect_uri.is_empty()
        && scope.is_empty()
    {
        String::new()
    } else {
        "env".to_string()
    };

    let (oauth_configured, oauth_missing, oauth_scope, oauth_config_source) =
        qishui_status::oauth_config(&OAuthInput {
            client_key,
            client_secret,
            redirect_uri,
            scope,
            config_source,
        });

    StatusDeps {
        token,
        token_file: qishui_token_path(state).display().to_string(),
        token_source,
        oauth_configured,
        oauth_missing,
        oauth_scope,
        oauth_config_source,
        signature_bridge: crate::qishui_host::FsBridgeHost::new().probe_status(),
        public_enabled: std::env::var("QISHUI_PUBLIC_ENABLED")
            .map(|value| value != "0")
            .unwrap_or(true),
    }
}

/// `/api/qishui/status` 与 `/api/qishui/login/status`。
///
/// 已登录（`webSession`）时补一层和 JS `handleQishuiStatus` 相同的“网络增强”：
/// 拉一次 web library 的 `/luna/pc/me`，把昵称 / 头像 / 会员字段并进状态
/// （[`mineradio_core::qishui_library::enrich_status`]）。**与 JS 的刻意偏差**：JS 在
/// 增强失败时走 `qishuiSessionFailure`，会把 `loggedIn` 强行改成 `false`；这里失败就
/// 原样返回本地状态 —— 宁可少几个 profile 字段，也不把已登录误报成未登录。
///
/// 浏览、搜索、歌单、歌词走的都只是 web 通道（带 cookie），不依赖这层增强，
/// 所以增强失败不影响可用性。library 结果按 cookie 指纹缓存 90s，轮询不会打爆上游。
pub(super) async fn qishui_status_route(state: &AppState) -> Response {
    let cookie = read_qishui_cookie(state);
    let body = qishui_status_enhanced(state, &cookie).await;
    send_json(body, StatusCode::OK)
}

/// 本地状态 + web library 的 profile 增强（失败时退回本地状态）。
pub(super) async fn qishui_status_enhanced(state: &AppState, cookie: &str) -> Value {
    let base = qishui_status_value(state, cookie);
    let io = ReqwestQishuiLibraryIo {
        client: state.http.as_deref(),
    };
    qishui_library::enrich_status(&io, cookie, base, &state.qishui_library, now_ms()).await
}

/// 状态体本身。`/check` 确认登录后要把这份状态摊进应答里，所以抽出来共用 ——
/// `get_status` 是纯本地计算（不打上游），两次调用代价可以忽略。
pub(super) fn qishui_status_value(state: &AppState, cookie: &str) -> Value {
    let normalized = mineradio_http::cookies::normalize_cookie_header(
        &mineradio_http::cookies::CookieInput::text(cookie.to_string()),
    );
    let deps = qishui_deps(state);
    qishui_status::get_status(&normalized, &deps)
}

/// `String(data[key] || '')`。
pub(super) fn qishui_text(data: &Value, key: &str) -> String {
    match data.get(key) {
        Some(value) if mineradio_core::js::js_truthy(value) => mineradio_core::js::js_string(value),
        _ => String::new(),
    }
}

/// `Number(data[key] || 0)`。
pub(super) fn qishui_number(data: &Value, key: &str) -> f64 {
    match data.get(key) {
        Some(value) if mineradio_core::js::js_truthy(value) => mineradio_core::js::js_number(value),
        _ => 0.0,
    }
}

/// 同上，但按 JS 的字面量落成 JSON 值。
///
/// 🔴 `f64` 直接进 `json!` 会输出 `2.0`，而 JS 的 `Number(2)` 输出 `2`。
/// JSON 层面两者等价（前端 `JSON.parse` 都得到同一个数），但契约文档与回放比对是按
/// **字节**看的，`2.0` 会在 diff 里刺眼地跳出来。整数值落成整数。
pub(super) fn qishui_number_json(data: &Value, key: &str) -> Value {
    let value = qishui_number(data, key);
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// `/api/qishui/logout`：删令牌文件 + 清空 cookie，然后回空状态。
///
/// 顺序照 JS：`await qishuiQrLogin.clear()` → `saveQishuiCookie('')` → `clearQishuiAccessToken()`。
/// `qishuiQrLogin.clear()` 只是把扫码会话卡的代次推进一格（本地文件），
/// 在 Rust 侧属于扫码路由的地盘（`qishui_qr_login`），这一版还没有它的实例，跳过即可 ——
/// 效果是"上一次扫码的确认结果不会被复用"，而登出后本来就要重新扫。
pub(super) async fn qishui_logout(state: &AppState) -> Response {
    // 顺序与 `server.js` 一致：先让会话卡 `clear()`（它会顺手清扫码分区、把 cookie 与
    // msToken 从配置文件里抹掉、代次 +1 让在飞的轮询立刻作废），再删令牌、再清 cookie。
    //
    // 槽是空的（裸跑服务、测试）就跳过这一步 —— 没有扫码窗口，也就没有分区可清。
    // 填了槽但 `clear()` 报错时照 JS 回 500：分区没清干净而谎报成功，用户会以为
    // 已经登出，下次扫码却还挂在旧账号上。
    if let Some(backend) = state.qishui_qr.get() {
        if let Err(error) = backend.clear().await {
            return send_json(
                json!({
                    "provider": "qishui",
                    "ok": false,
                    "error": if error.message.is_empty() {
                        "QISHUI_LOGOUT_FAILED".to_string()
                    } else {
                        error.message.clone()
                    },
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    }
    let token_path = qishui_token_path(state);
    let _ = std::fs::remove_file(&token_path);
    write_qishui_cookie(state, "");
    let body = qishui_status::logout_body(&qishui_deps(state));
    send_json(body, StatusCode::OK)
}

/// `/api/qishui/signature/status`：`{ provider, bridge }`，纯本机探测、不出网。
pub(super) async fn qishui_signature_status(_state: &AppState) -> Response {
    let bridge = crate::qishui_host::FsBridgeHost::new().probe_status();
    send_json(
        serde_json::json!({ "provider": "qishui", "bridge": bridge }),
        StatusCode::OK,
    )
}

/// `handleQishuiUserPlaylists` / `handleQishuiPlaylistTracks` 的宿主半边。
///
/// 请求构造（URL、header 顺序、cookie 归一）在 core 里，这里只负责发出去并翻译错误：
/// JS 的 `requestText` 把非 2xx 折成 `HTTP <status>`，`requestJson` 再把 JSON 解析失败
/// 折成错误 —— 上层要按这个字符串决定是会话失效（401）还是普通失败。
pub(super) struct ReqwestQishuiLibraryIo<'a> {
    pub(super) client: Option<&'a HttpClient>,
}

impl QishuiLibraryIo for ReqwestQishuiLibraryIo<'_> {
    async fn request_json(
        &self,
        request: &qishui_library::QishuiRequest,
    ) -> Result<Value, qishui_library::QishuiIoError> {
        let Some(client) = self.client else {
            return Err(qishui_library::QishuiIoError {
                message: "TLS backend unavailable".to_string(),
                status: None,
                code: None,
            });
        };
        let mut builder = HttpRequest::get().timeout(std::time::Duration::from_millis(
            request.timeout_ms.max(1.0) as u64,
        ));
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        if request.method != "GET" || request.body.is_some() {
            builder = builder.method(request.method.clone());
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }
        match client.request_text(&request.url, &builder).await {
            Ok(text) => {
                serde_json::from_str(&text).map_err(|error| qishui_library::QishuiIoError {
                    message: error.to_string(),
                    status: None,
                    code: None,
                })
            }
            Err(error) => Err(qishui_library::QishuiIoError {
                message: match error.status_code() {
                    Some(status) => format!("HTTP {}", status as i64),
                    None => error.message(),
                },
                status: error.status_code().map(f64::from),
                code: None,
            }),
        }
    }
}

/// `/api/qishui/user/playlists`：`handleQishuiUserPlaylists(qishuiCookie)`。
///
/// JS 的 catch 用 `getQishuiStatus(qishuiCookie).configured` 填 `loggedIn`/`configured`，
/// 两个字段同源；这里照抄。
pub(super) async fn qishui_user_playlists(state: &AppState) -> Response {
    let cookie = read_qishui_cookie(state);
    let status = qishui_status_value(state, &cookie);
    let io = ReqwestQishuiLibraryIo {
        client: state.http.as_deref(),
    };
    let body = qishui_library::handle_user_playlists(
        &io,
        &cookie,
        &status,
        &state.qishui_library,
        now_ms(),
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/qishui/playlist/tracks`：`handleQishuiPlaylistTracks(id, opts, qishuiCookie)`。
///
/// 路由层的 `opts` 规则：只有 `limit || offset` 非零才传对象，否则传 `{}`；
/// `limit` 缺省回落 50。查询串按 JS 的 `parseInt(...) || 0` 解析。
pub(super) async fn qishui_playlist_tracks(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    let id = {
        let raw = query_str(query, "id");
        if raw.is_empty() {
            "qishui-feed".to_string()
        } else {
            raw.to_string()
        }
    };
    let limit = clamped_query_int(query, "limit", 0, 50, 0);
    let offset = clamped_query_int(query, "offset", 0, 500, 0);
    let opts = if limit != 0 || offset != 0 {
        json!({ "limit": if limit != 0 { limit } else { 50 }, "offset": offset })
    } else {
        json!({})
    };
    let cookie = read_qishui_cookie(state);
    let status = qishui_status_value(state, &cookie);
    let configured = status
        .get("configured")
        .cloned()
        .unwrap_or(Value::Bool(false));
    let io = ReqwestQishuiLibraryIo {
        client: state.http.as_deref(),
    };
    match qishui_library::handle_playlist_tracks(
        &io,
        &json!(id),
        &opts,
        &cookie,
        &status,
        &state.qishui_library,
        now_ms(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "configured": configured, "error": error.message, "tracks": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

// ---------------------------------------------------------------- 汽水剩余路由

/// 搜索/推荐流的主机半边：cookie、状态与缓存都从 `AppState` 取。
pub(super) fn qishui_extra_io<'a>(state: &'a AppState) -> ReqwestQishuiLibraryIo<'a> {
    ReqwestQishuiLibraryIo {
        client: state.http.as_deref(),
    }
}

/// `/api/qishui/search`：`handleQishuiSearch(kw, limit, qishuiCookie, offset)`。
///
/// 路由层 clamp 照 JS：`limit ∈ [4,20]` 缺省 12、`offset ≥ 0` 缺省 0。
pub(super) async fn qishui_search(state: &AppState, query: &Map<String, Value>) -> Response {
    let keywords = query_str(query, "keywords").to_string();
    let limit = clamped_query_int(query, "limit", 4, 20, 12);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let cookie = read_qishui_cookie(state);
    let status = qishui_status_value(state, &cookie);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_search(
        &io,
        &cookie,
        &status,
        &json!(keywords),
        &json!(limit),
        &json!(offset),
        &state.qishui_extra,
        now_ms(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({
                "provider": "qishui",
                "configured": status.get("configured").cloned().unwrap_or(Value::Bool(false)),
                "error": error.message,
                "songs": [],
            }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/feed`：`handleQishuiFeed(limit, qishuiCookie)`，路由层 clamp `[4,12]` 缺省 8。
pub(super) async fn qishui_feed(state: &AppState, query: &Map<String, Value>) -> Response {
    let limit = clamped_query_int(query, "limit", 4, 12, 8);
    let cookie = read_qishui_cookie(state);
    let status = qishui_status_value(state, &cookie);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_feed(
        &io,
        &cookie,
        &json!(limit),
        &state.qishui_library,
        &state.qishui_extra,
        now_ms(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({
                "provider": "qishui",
                "configured": status.get("configured").cloned().unwrap_or(Value::Bool(false)),
                "error": error.message,
                "songs": [],
            }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/song/comments`：GET 读评论、POST 发评论（`handleQishuiCreateComment`）。
pub(super) async fn qishui_comments(
    state: &AppState,
    method: &Method,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let id = {
        let given = query_str(query, "id");
        if given.is_empty() {
            query_str(query, "trackId").to_string()
        } else {
            given.to_string()
        }
    };
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    if *method == Method::POST {
        let payload = mineradio_core::request_body::parse_request_body(body);
        let track_id = if id.is_empty() {
            payload
                .get("id")
                .or_else(|| payload.get("trackId"))
                .map(mineradio_core::js::js_string)
                .unwrap_or_default()
        } else {
            id
        };
        let content = payload
            .get("content")
            .or_else(|| payload.get("text"))
            .map(mineradio_core::js::js_string)
            .unwrap_or_default();
        return match qishui_extra::handle_create_comment(
            &io,
            &cookie,
            &track_id,
            &json!(content),
            now_ms(),
        )
        .await
        {
            Ok(body) => send_json(body, StatusCode::OK),
            Err(error) => send_json(
                json!({ "provider": "qishui", "comments": [], "error": error.message }),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        };
    }
    let limit = clamped_query_int(query, "limit", 1, 50, 18);
    let cursor = query_str(query, "cursor").to_string();
    match qishui_extra::handle_comments(&io, &cookie, &id, &json!(limit), &json!(cursor), now_ms())
        .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "comments": [], "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/lyric`：`handleQishuiLyric(id, qishuiCookie)`。
pub(super) async fn qishui_lyric(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = {
        let given = query_str(query, "id");
        if given.is_empty() {
            query_str(query, "trackId").to_string()
        } else {
            given.to_string()
        }
    };
    let io = qishui_extra_io(state);
    match qishui_extra::handle_lyric(&io, &id, &state.qishui_extra, now_ms()).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "error": error.message, "lyric": "", "tlyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/song/url`：`handleQishuiSongUrl({id, quality, ...}, qishuiCookie)`。
///
/// 播放提示字段（`vipRequired` / `privilege` / `fee`）JS 会传进 opts，但 Rust 的
/// SEO-only 通路不消费它们（会员判断在 `seo_playback_result` 里按流自带 tier 做）。
pub(super) async fn qishui_song_url(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = {
        let given = query_str(query, "id");
        if given.is_empty() {
            query_str(query, "trackId").to_string()
        } else {
            given.to_string()
        }
    };
    let quality = query_str(query, "quality").to_string();
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_song_url(
        &io,
        &cookie,
        &json!({ "id": id, "quality": quality }),
        now_ms(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "url": "", "playable": false, "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/song/like/check`：`handleQishuiCheckTracksLiked(ids, qishuiCookie)`。
///
/// 路由层把 `ids`/`id` 按逗号切开、trim、去空，与 JS 一致。
pub(super) async fn qishui_like_check(state: &AppState, query: &Map<String, Value>) -> Response {
    let raw = {
        let given = query_str(query, "ids");
        if given.is_empty() {
            query_str(query, "id").to_string()
        } else {
            given.to_string()
        }
    };
    let ids: Vec<Value> = raw
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| json!(value))
        .collect();
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_check_tracks_liked(
        &io,
        &cookie,
        &Value::Array(ids),
        &state.qishui_library,
        now_ms(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "liked": {}, "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// JS 的路由 catch 按文案判断 401：`/COOKIE_REQUIRED|login/i`。
pub(super) fn qishui_auth_error(error: &qishui_library::QishuiIoError) -> bool {
    let haystack = format!(
        "{} {} {}",
        error.message,
        error.code.as_deref().unwrap_or_default(),
        error.status.map(|value| value as i64).unwrap_or_default()
    );
    haystack.contains("COOKIE_REQUIRED") || haystack.to_ascii_lowercase().contains("login")
}

/// `/api/qishui/song/like`：`handleQishuiSetTrackLiked(id, liked, qishuiCookie)`。
pub(super) async fn qishui_like(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let song = payload.get("song").unwrap_or(&payload);
    let id = song
        .get("providerSongId")
        .or_else(|| song.get("trackId"))
        .or_else(|| song.get("id"))
        .or_else(|| query.get("id"))
        .or_else(|| query.get("trackId"))
        .map(mineradio_core::js::js_string)
        .unwrap_or_default();
    let liked = payload
        .get("like")
        .map(|value| mineradio_core::js::js_string(value) != "false")
        .unwrap_or(true);
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_set_track_liked(&io, &cookie, &id, &json!(liked), now_ms()).await {
        Ok(mut body) => {
            if let Some(map) = body.as_object_mut() {
                map.insert("success".into(), Value::Bool(true));
            }
            send_json(body, StatusCode::OK)
        }
        Err(error) => {
            let status = if qishui_auth_error(&error) {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            send_json(
                json!({ "provider": "qishui", "success": false, "error": error.message }),
                status,
            )
        }
    }
}

/// `/api/qishui/playlist/collect`：`handleQishuiSetPlaylistCollected(id, collected, cookie)`。
pub(super) async fn qishui_playlist_collect(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let id = payload
        .get("id")
        .or_else(|| payload.get("playlistId"))
        .or_else(|| query.get("id"))
        .map(mineradio_core::js::js_string)
        .unwrap_or_default();
    let collected = payload
        .get("collected")
        .map(|value| mineradio_core::js::js_string(value) != "false")
        .unwrap_or(true);
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_set_playlist_collected(
        &io,
        &cookie,
        &id,
        &json!(collected),
        now_ms(),
    )
    .await
    {
        Ok(mut body) => {
            if let Some(map) = body.as_object_mut() {
                map.insert("success".into(), Value::Bool(true));
            }
            send_json(body, StatusCode::OK)
        }
        Err(error) => send_json(
            json!({ "provider": "qishui", "success": false, "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/playlist/add-song`：`handleQishuiPlaylistAddSong(pid, song, cookie)`。
pub(super) async fn qishui_playlist_add_song(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let pid = payload
        .get("pid")
        .or_else(|| payload.get("playlistId"))
        .or_else(|| query.get("pid"))
        .map(mineradio_core::js::js_string)
        .unwrap_or_default();
    let track = payload
        .get("song")
        .cloned()
        .unwrap_or_else(|| payload.clone());
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_playlist_add_song(&io, &cookie, &pid, &track, now_ms()).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "success": false, "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/album/collect`：`handleQishuiSetAlbumCollected(id, collected, cookie)`。
pub(super) async fn qishui_album_collect(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let id = payload
        .get("id")
        .or_else(|| payload.get("albumId"))
        .or_else(|| query.get("id"))
        .map(mineradio_core::js::js_string)
        .unwrap_or_default();
    let collected = payload
        .get("collected")
        .map(|value| mineradio_core::js::js_string(value) != "false")
        .unwrap_or(true);
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_set_album_collected(&io, &cookie, &id, &json!(collected), now_ms())
        .await
    {
        Ok(mut body) => {
            if let Some(map) = body.as_object_mut() {
                map.insert("success".into(), Value::Bool(true));
            }
            send_json(body, StatusCode::OK)
        }
        Err(error) => send_json(
            json!({ "provider": "qishui", "success": false, "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// 签名桥的共享实例。授权/撤销都写在本地文件里，`device_id` 也在文件里，
/// 所以一次请求一个实例就够（`QishuiClientBridge` 内部是 `RefCell`，不是 `Sync`）。
pub(super) fn qishui_signature_bridge(
) -> mineradio_core::qishui_client_state::QishuiClientBridge<crate::qishui_host::FsBridgeHost> {
    mineradio_core::qishui_client_state::QishuiClientBridge::new(
        crate::qishui_host::FsBridgeHost::new(),
    )
}

/// `/api/qishui/signature/authorize`：打开客户端并记录设备身份。
pub(super) async fn qishui_signature_authorize(_state: &AppState) -> Response {
    let bridge = qishui_signature_bridge();
    let result = bridge.authorize(None);
    let mut body = result;
    if let Some(map) = body.as_object_mut() {
        map.insert("provider".into(), json!("qishui"));
        map.insert("bridge".into(), bridge.status());
    }
    send_json(body, StatusCode::OK)
}

/// `/api/qishui/signature/revoke`：只删本地授权记录。
pub(super) async fn qishui_signature_revoke(_state: &AppState) -> Response {
    let bridge = qishui_signature_bridge();
    let ok = bridge.revoke();
    send_json(
        json!({ "provider": "qishui", "ok": ok, "bridge": bridge.status() }),
        StatusCode::OK,
    )
}

/// `/api/qishui/login/qrcode`：起窗口、算签名、出码。
///
/// 应答体逐字段照 `server.js` 的同一分支。`qrcode` 是 SVG 的 data URL（JS 那边是 PNG，
/// 前端是 `<img src>`，两种都认）。
pub(super) async fn qishui_qr_code(state: &AppState) -> Response {
    let Some(backend) = state.qishui_qr.get() else {
        return crate::api::not_implemented("/api/qishui/login/qrcode", "GET");
    };
    match backend.create_qr_code().await {
        Ok(result) => {
            let data = result.get("data").cloned().unwrap_or_else(|| json!({}));
            send_json(
                json!({
                    "provider": "qishui",
                    "token": qishui_text(&data, "token"),
                    "qrcode": qishui_text(&data, "qrcode"),
                    "qrcodeIndexUrl": qishui_text(&data, "qrcode_index_url"),
                    "expireTime": qishui_number_json(&data, "expire_time"),
                    "message": "请用汽水音乐 App 扫码并确认登录",
                }),
                StatusCode::OK,
            )
        }
        Err(error) => {
            let code = if error.code.is_empty() {
                "QISHUI_QR_CREATE_FAILED".to_string()
            } else {
                error.code.clone()
            };
            send_json(
                json!({
                    "provider": "qishui",
                    "token": "",
                    "qrcode": "",
                    "error": code,
                    "message": if error.message.is_empty() {
                        "汽水音乐二维码生成失败".to_string()
                    } else {
                        error.message.clone()
                    },
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    }
}

/// `/api/qishui/login/check`：轮询扫码状态，确认后把会话 cookie 落盘。
///
/// 三种结局各走一条分支，与 JS 一一对应：
///
/// * **确认**（`confirmed && error_code === 0 && 会话卡说已登录`）→ 进一步看本地状态：
///   `reauth_required` / `verifying` / 成功落盘。
/// * **还没确认** → 把上游的 `status` 归一化成 `waiting` / `scanned` / `expired` /
///   `rate_limited` / `verifying`。
/// * **二次验证被取消** → 409 + `mfa_cancelled`（前端据此提示"验证未完成"，不是"失败"）。
pub(super) async fn qishui_qr_check(state: &AppState, query: &Map<String, Value>) -> Response {
    let Some(backend) = state.qishui_qr.get() else {
        return crate::api::not_implemented("/api/qishui/login/check", "GET");
    };
    let token = query_str(query, "token").trim().to_string();
    if token.is_empty() {
        return send_json(
            json!({
                "provider": "qishui",
                "loggedIn": false,
                "status": "missing_token",
                "error": "QISHUI_QR_TOKEN_REQUIRED",
                "message": "二维码登录 token 缺失",
            }),
            StatusCode::BAD_REQUEST,
        );
    }

    let result = match backend.check_qr_connect(&token).await {
        Ok(result) => result,
        Err(error) => {
            let cancelled = error.code == mineradio_core::qishui_auth::ERR_MFA_CANCELLED;
            let code = if error.code.is_empty() {
                "QISHUI_QR_CHECK_FAILED".to_string()
            } else {
                error.code.clone()
            };
            return send_json(
                json!({
                    "provider": "qishui",
                    "loggedIn": false,
                    "status": if cancelled { "mfa_cancelled" } else { "error" },
                    "error": code,
                    "message": if error.message.is_empty() {
                        "汽水音乐登录状态检查失败".to_string()
                    } else {
                        error.message.clone()
                    },
                }),
                if cancelled {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                },
            );
        }
    };

    let data = result.get("data").cloned().unwrap_or_else(|| json!({}));
    let error_code = qishui_number(&data, "error_code");
    let confirmed = data.get("confirmed") == Some(&Value::Bool(true));
    let card = backend.status();
    let card_logged_in = card.get("loggedIn") == Some(&Value::Bool(true));

    if confirmed && error_code == 0.0 && card_logged_in {
        let cookie = backend.cookie();
        if !mineradio_core::qishui_qr_login::has_login_cookie(&cookie) {
            return send_json(
                json!({
                    "provider": "qishui",
                    "loggedIn": false,
                    "status": "error",
                    "error": "QISHUI_QR_CHECK_FAILED",
                    "message": "QISHUI_QR_SESSION_COOKIE_MISSING",
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
        let status = qishui_status_enhanced(state, &cookie).await;
        let reauth = status.get("reauthRequired") == Some(&Value::Bool(true));
        let logged_in = status.get("loggedIn") == Some(&Value::Bool(true));
        if reauth {
            let mut body = status;
            body["ok"] = Value::Bool(false);
            body["status"] = json!("reauth_required");
            return send_json(body, StatusCode::OK);
        }
        if !logged_in {
            let mut body = status;
            body["ok"] = Value::Bool(false);
            body["status"] = json!("verifying");
            return send_json(body, StatusCode::OK);
        }
        write_qishui_cookie(state, &cookie);
        let mut body = status;
        body["provider"] = json!("qishui");
        body["ok"] = Value::Bool(true);
        body["loggedIn"] = Value::Bool(true);
        body["webSession"] = Value::Bool(true);
        body["cookieReady"] = Value::Bool(true);
        body["status"] = json!("confirmed");
        body["errorCode"] = json!(0);
        body["error_code"] = json!(0);
        body["message"] = json!("登录成功");
        return send_json(body, StatusCode::OK);
    }

    // `String(data.status || '').trim()` 之后按 error_code 与字面量归一化。
    let raw = qishui_text(&data, "status").trim().to_string();
    let status_text = if error_code == 2.0 {
        "expired"
    } else if error_code == 7.0 {
        "rate_limited"
    } else if raw == "2" || raw == "scanned" {
        "scanned"
    } else if raw == "3" || raw == "confirmed" {
        // 上游确认了，但会话 cookie 还没落到本地。老实说"正在验证"，
        // 否则前端会一直停在"等待扫码确认"，看着像码没扫上。
        "verifying"
    } else if raw.is_empty() || raw == "1" || raw == "new" {
        "waiting"
    } else {
        // 认不出的状态原样透出（JS 里 `status` 就是那个字符串）。
        raw.as_str()
    };
    let message = {
        let from_result = result
            .get("message")
            .map(mineradio_core::js::js_string)
            .unwrap_or_default();
        if from_result.is_empty() {
            qishui_text(&data, "description")
        } else {
            from_result
        }
    };
    send_json(
        json!({
            "provider": "qishui",
            "loggedIn": false,
            "status": status_text,
            "errorCode": qishui_number_json(&data, "error_code"),
            "error_code": qishui_number_json(&data, "error_code"),
            "retryAfterMs": if error_code == 7.0 { 60000 } else { 0 },
            "message": message,
        }),
        StatusCode::OK,
    )
}
