//! Spotify：状态/配置、搜索/推荐/歌单/专辑/红心/歌词与 CDP 客户机通道。

use super::common::*;
use crate::api::send_json;
use crate::AppState;
use crate::SpotifyCdp;
use axum::http::Method;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;
use std::future::Future;

/// 凭据文件的目录：宿主指定的 data root 优先；没设置时退回**项目根**
/// （`public/` 的上一级，与 JS 的 `path.join(__dirname, '..')` 同一个位置）。
pub(super) fn spotify_root(state: &AppState) -> std::path::PathBuf {
    if let Some(root) = crate::configured_data_root() {
        return root;
    }
    state
        .public_dir
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| state.public_dir.clone())
}

/// `handleSpotifyStatus()` 的本地部分。
///
/// 账号资料（`/v1/me`）**不接**：那要打上游、要 429 冷却、要后台刷新，
/// 是独立的一层。这里如实交出 `nickname: "Spotify"` + `membershipKnown: false`，
/// 登录态则完全由本地令牌决定 —— JS 版也是这个优先级（令牌在就是已登录，
/// 绝不拿 `/v1/me` 当状态探测，那是每 45 秒烧一次共享配额）。
pub(super) fn spotify_status_value(state: &AppState) -> Value {
    let root = spotify_root(state);
    let env = crate::spotify_store::env_snapshot();
    let config = crate::spotify_store::get_config(&env, &root);
    let token = crate::spotify_store::read_stored_token(&env, &root);

    let token_text = |key: &str| -> String {
        token
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let token_number = |key: &str| -> f64 {
        token
            .get(key)
            .map(mineradio_core::js::js_number)
            .unwrap_or(0.0)
    };
    let access_token = token_text("accessToken");
    let refresh_token = token_text("refreshToken");
    let has_token = !(access_token.is_empty() && refresh_token.is_empty());
    let logged_in = has_token;

    let scopes =
        mineradio_core::spotify_mapping::normalize_scopes(&Value::String(token_text("scope")));
    let missing_write_scopes: Vec<Value> = [
        "user-library-modify",
        "playlist-modify-private",
        "playlist-modify-public",
    ]
    .iter()
    .filter(|scope| !scopes.iter().any(|item| item == *scope))
    .map(|scope| json!(scope))
    .collect();

    let mut map = match config {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    mineradio_core::js::js_assign_into(
        &mut map,
        &mineradio_core::spotify_mapping::normalize_profile(&Value::Null),
    );

    let client_credentials = map
        .get("clientCredentialsConfigured")
        .map(mineradio_core::js::js_truthy)
        .unwrap_or(false);
    let like_write = logged_in && scopes.iter().any(|scope| scope == "user-library-modify");
    let playlist_write = logged_in
        && scopes
            .iter()
            .any(|scope| scope == "playlist-modify-private" || scope == "playlist-modify-public");
    let account_write_ready = logged_in && missing_write_scopes.is_empty();

    // `capabilities` 是 `Object.assign({}, config.capabilities, {...})`：在原有键上覆盖，
    // 不能整块替换（外层还留着 `lyric` / `playableUrl` 与将来的键）。
    let mut capabilities = match map.get("capabilities") {
        Some(Value::Object(items)) => items.clone(),
        _ => Map::new(),
    };
    capabilities.insert("search".to_string(), json!(client_credentials || logged_in));
    capabilities.insert(
        "metadata".to_string(),
        json!(client_credentials || logged_in),
    );
    capabilities.insert("userPlaylists".to_string(), json!(logged_in));
    capabilities.insert("likedTracks".to_string(), json!(logged_in));
    capabilities.insert("likeWrite".to_string(), json!(like_write));
    capabilities.insert("playlistWrite".to_string(), json!(playlist_write));

    let base_message = map
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let message = if logged_in {
        if missing_write_scopes.is_empty() {
            "Spotify 登录态已保存，可同步会员状态、喜欢和歌单；播放仍会自动换源。".to_string()
        } else {
            "Spotify 已连接；重新授权一次后可写入喜欢和歌单。播放仍会自动换源。".to_string()
        }
    } else {
        base_message
    };

    map.insert("clientSecret".to_string(), json!(""));
    map.insert("loggedIn".to_string(), json!(logged_in));
    map.insert(
        "configured".to_string(),
        json!(
            map.get("configured")
                .map(mineradio_core::js::js_truthy)
                .unwrap_or(false)
                || logged_in
        ),
    );
    map.insert("profileReady".to_string(), json!(logged_in));
    map.insert("tokenConfigured".to_string(), json!(has_token));
    map.insert(
        "tokenReady".to_string(),
        json!(
            !access_token.is_empty()
                && crate::spotify_store::now_ms() < token_number("expiresAt") - 30_000.0
        ),
    );
    map.insert(
        "authorizedAt".to_string(),
        json!(token_number("authorizedAt")),
    );
    map.insert("stale".to_string(), json!(!logged_in && has_token));
    map.insert("reauthRequired".to_string(), json!(false));
    map.insert("rateLimited".to_string(), json!(false));
    map.insert("retryAfterSeconds".to_string(), json!(0));
    map.insert("error".to_string(), json!(""));
    map.insert("errorMessage".to_string(), json!(""));
    map.insert("capabilities".to_string(), Value::Object(capabilities));
    map.insert(
        "missingWriteScopes".to_string(),
        Value::Array(missing_write_scopes),
    );
    map.insert("accountWriteReady".to_string(), json!(account_write_ready));
    // pathfinder 通道的真实状态：没令牌/被环境变量关掉/刚被上游退役时如实报 web-api。
    let (channel, partner_error) = crate::spotify_partner_mod::status_fields(has_token);
    map.insert("channel".to_string(), json!(channel));
    map.insert("partnerError".to_string(), json!(partner_error));
    map.insert("message".to_string(), json!(message));

    Value::Object(map)
}

pub(super) fn spotify_status_route(state: &AppState) -> Response {
    send_json(spotify_status_value(state), StatusCode::OK)
}

/// `/api/spotify/setup/diagnostics`：Spotify 设置自检（`handleSpotifySetupDiagnostics`）。
///
/// 路由没有方法守卫（与 JS 一致）；核心在冷却期内一次上游都不打，这里只把进程级
/// 429 快照传进去，冷却是 `spotify_web::request` 在收到 429 时开的。
pub(super) async fn spotify_setup_diagnostics(state: &AppState) -> Response {
    let ctx = spotify_web_context(state);
    let snapshot = crate::spotify_web::rate_limit_snapshot(crate::spotify_store::now_ms());
    let gate = mineradio_core::spotify_diagnostics::DiagnosticsGate::new(
        mineradio_core::js::js_truthy(&snapshot["rateLimited"]),
        mineradio_core::js::js_number(&snapshot["retryAfterSeconds"]),
    );
    let io = spotify_web_io(state);
    let body =
        mineradio_core::spotify_diagnostics::handle_setup_diagnostics(&io, &ctx, &gate).await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/config`：保存 Client ID / 回调地址。
///
/// 与 JS 一致：**先保存再重新算一遍状态**，应答是"状态 + 保存回执"的合并体。
/// 校验失败的状态码按 `SPOTIFY_(CLIENT_ID|REDIRECT_URI)_` 前缀分成 400 / 500。
pub(super) fn spotify_config_route(
    state: &AppState,
    method: &Method,
    body: Option<&[u8]>,
) -> Response {
    if *method != Method::POST {
        return send_json(
            json!({ "provider": "spotify", "ok": false, "error": "METHOD_NOT_ALLOWED" }),
            StatusCode::METHOD_NOT_ALLOWED,
        );
    }
    let input = match body {
        Some(bytes) if !bytes.is_empty() => {
            serde_json::from_slice::<Value>(bytes).unwrap_or_else(|_| json!({}))
        }
        _ => json!({}),
    };
    let root = spotify_root(state);
    let env = crate::spotify_store::env_snapshot();
    match crate::spotify_store::save_config(&env, &root, &input) {
        Ok(saved) => {
            let mut body = spotify_status_value(state);
            if let Value::Object(map) = &mut body {
                mineradio_core::js::js_assign_into(map, &saved);
            }
            let logged_in = body
                .get("loggedIn")
                .map(mineradio_core::js::js_truthy)
                .unwrap_or(false);
            let message = if logged_in {
                body.get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            } else {
                "Spotify Client ID 已保存，可打开官方 OAuth 授权。".to_string()
            };
            body["ok"] = json!(true);
            body["configured"] = json!(true);
            body["oauthConfigured"] = json!(true);
            body["message"] = json!(message);
            send_json(body, StatusCode::OK)
        }
        Err(error) => {
            let code = error
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("SPOTIFY_CONFIG_SAVE_FAILED")
                .to_string();
            let status = if code.starts_with("SPOTIFY_CLIENT_ID_")
                || code.starts_with("SPOTIFY_REDIRECT_URI_")
            {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            let message = match code.as_str() {
                "SPOTIFY_CLIENT_ID_REQUIRED" | "SPOTIFY_CLIENT_ID_INVALID" => {
                    "Client ID 格式不正确，请只复制 Spotify Dashboard 中的 Client ID。".to_string()
                }
                "SPOTIFY_REDIRECT_URI_INVALID" | "SPOTIFY_REDIRECT_URI_MISSING" => {
                    "回调地址无效，请使用 Mineradio 显示的 127.0.0.1 回调地址。".to_string()
                }
                _ => error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Spotify 配置保存失败。")
                    .to_string(),
            };
            let config = crate::spotify_store::get_config(&env, &root);
            send_json(
                json!({
                    "provider": "spotify",
                    "ok": false,
                    "configured": config
                        .get("configured")
                        .map(mineradio_core::js::js_truthy)
                        .unwrap_or(false),
                    "loggedIn": false,
                    "error": code,
                    "message": message,
                    "missing": error.get("missing").cloned().unwrap_or_else(|| json!([])),
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/logout`：删令牌文件。
///
/// 只清令牌，**不动配置**（Client ID 是用户的设置，不是凭据）。扫码 / 授权窗口的
/// 分区由 Tauri 侧的登录模块自己清，与 JS 的 `clearSpotifyMusicLoginSession` 分工一致。
pub(super) fn spotify_logout(state: &AppState) -> Response {
    let root = spotify_root(state);
    let env = crate::spotify_store::env_snapshot();
    send_json(
        crate::spotify_store::clear_token(&env, &root),
        StatusCode::OK,
    )
}

// ---------------------------------------------------------------- Spotify Web API 路由

/// 组装核心层需要的上下文：状态（含能力位）、资料、令牌 scope 与时钟。
///
/// JS 的 `getSpotifyProfile()` 返回完整资料对象；这里从状态里拼一个等价子集，
/// 映射用到的是 `display_name`（歌单创建人）。
pub(super) fn spotify_web_context(
    state: &AppState,
) -> mineradio_core::spotify_extra::SpotifyContext {
    let status = spotify_status_value(state);
    // JS 的 requireSpotifyScopes 读的是**已存令牌里的 scope**，不是 status.scopes
    // （status 在没登录时用 DEFAULT_SPOTIFY_SCOPES 兜底，直接拿来判权限会误放行）。
    let root = spotify_root(state);
    let env = crate::spotify_store::env_snapshot();
    let token = crate::spotify_store::read_stored_token(&env, &root);
    let scopes: Vec<String> = mineradio_core::spotify_mapping::normalize_scopes(
        token.get("scope").unwrap_or(&Value::Null),
    );
    let avatar = status["avatar"].as_str().unwrap_or("");
    let images = if avatar.is_empty() {
        json!([])
    } else {
        json!([{ "url": avatar }])
    };
    let profile = json!({
        "id": status["userId"].clone(),
        "display_name": status["nickname"].clone(),
        "country": status["country"].clone(),
        "product": status["product"].clone(),
        "images": images,
    });
    mineradio_core::spotify_extra::SpotifyContext {
        status,
        profile,
        scopes,
        now_ms: crate::spotify_store::now_ms(),
    }
}

pub(super) fn spotify_web_io(state: &AppState) -> crate::spotify_web::SpotifyWebApi {
    crate::spotify_web::SpotifyWebApi::new(state.http.clone(), spotify_root(state))
}

/// 本次请求可用的 pathfinder 通道；`None` 表示直接走 Web API。
///
/// 对应 JS 的 `spotifyPartnerUsable()`：没授权、被 `MINERADIO_SPOTIFY_CHANNEL=web-api`
/// 关掉、或 pathfinder 刚被上游退役（5 分钟窗口内）都返回 `None`。
pub(super) fn spotify_partner(
    state: &AppState,
    ctx: &mineradio_core::spotify_extra::SpotifyContext,
) -> Option<crate::spotify_partner_mod::PartnerHandle> {
    let has_token = mineradio_core::js::js_truthy(&ctx.status["tokenConfigured"]);
    crate::spotify_partner_mod::partner_handle(state.http.clone(), spotify_root(state), has_token)
}

/// 组装一次 Spotify Web API 路由所需的运行时依赖：上下文、IO 适配器、pathfinder 通道。
///
/// 所有 Web API 路由都按同一口径装配这三样（上下文里带 status 与已存令牌的 scope）；
/// 收在一处，避免新增路由时漏掉某一项或装反顺序。
pub(super) fn spotify_web_runtime(
    state: &AppState,
) -> (
    mineradio_core::spotify_extra::SpotifyContext,
    crate::spotify_web::SpotifyWebApi,
    Option<crate::spotify_partner_mod::PartnerHandle>,
) {
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    (ctx, io, partner)
}

/// `String(url.searchParams.get('ids') || url.searchParams.get('id') || '').split(',')`。
pub(super) fn spotify_id_list(query: &Map<String, Value>, key: &str) -> Value {
    let raw = {
        let primary = query_str(query, key);
        if primary.is_empty() {
            query_str(query, "id")
        } else {
            primary
        }
    };
    Value::Array(
        raw.split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(|item| json!(item))
            .collect(),
    )
}

/// JS 的 `String(value) !== 'false'`：`undefined`/`null` 落回默认 true。
pub(super) fn spotify_like_flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::String(text)) => text != "false",
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.to_string() != "false",
        Some(Value::Null) | None => true,
        Some(other) => match other.as_str() {
            Some(value_str) => value_str != "false",
            None => mineradio_core::js::js_truthy(other),
        },
    }
}

pub(super) fn spotify_payload(body: Option<&[u8]>) -> Value {
    mineradio_core::request_body::parse_request_body(body)
}

pub(super) fn spotify_body_text(payload: &Value, key: &str) -> String {
    match payload.get(key) {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// `/api/spotify/search`：路由层 clamp `limit ∈ [4,20]` 缺省 10。
pub(super) async fn spotify_search(state: &AppState, query: &Map<String, Value>) -> Response {
    let keywords = query_str(query, "keywords").to_string();
    let limit = clamped_query_int(query, "limit", 4, 20, 10);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let (ctx, io, partner) = spotify_web_runtime(state);
    let body = mineradio_core::spotify_extra::handle_search_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        &keywords,
        limit as f64,
        offset as f64,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/recommendations`：路由层 clamp `limit ∈ [4,10]` 缺省 10。
pub(super) async fn spotify_recommendations(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    let limit = clamped_query_int(query, "limit", 4, 10, 10);
    let (ctx, io, partner) = spotify_web_runtime(state);
    let body = mineradio_core::spotify_extra::handle_recommendations_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        limit as f64,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/user/playlists`：`handleSpotifyUserPlaylists({ limit, offset })`。
pub(super) async fn spotify_user_playlists(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    let limit = clamped_query_int(query, "limit", 1, 500, 300);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let (ctx, io, partner) = spotify_web_runtime(state);
    let body = mineradio_core::spotify_extra::handle_user_playlists_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        limit as f64,
        offset as f64,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/playlist/tracks`：`id || playlistId`，`limit ∈ [1,100]` 缺省 48。
pub(super) async fn spotify_playlist_tracks(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    let id = {
        let primary = query_str(query, "id");
        if primary.is_empty() {
            query_str(query, "playlistId")
        } else {
            primary
        }
    }
    .to_string();
    let limit = clamped_query_int(query, "limit", 1, 100, 48);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let market = query_str(query, "market").to_string();
    let (ctx, io, partner) = spotify_web_runtime(state);
    let body = mineradio_core::spotify_extra::handle_playlist_tracks_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        &id,
        limit as f64,
        offset as f64,
        &market,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/album/detail`：`id || albumId`，`limit ∈ [1,100]` 缺省 80。
pub(super) async fn spotify_album_detail(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = {
        let primary = query_str(query, "id");
        if primary.is_empty() {
            query_str(query, "albumId")
        } else {
            primary
        }
    }
    .to_string();
    let limit = clamped_query_int(query, "limit", 1, 100, 80);
    let market = query_str(query, "market").to_string();
    let (ctx, io, partner) = spotify_web_runtime(state);
    let body = mineradio_core::spotify_extra::handle_album_detail_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        &id,
        limit as f64,
        &market,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/song/like/check` 与 `/api/spotify/album/like/check` 的共用实现。
pub(super) async fn spotify_like_check(
    state: &AppState,
    query: &Map<String, Value>,
    kind: &str,
) -> Response {
    let ids = spotify_id_list(query, "ids");
    let (_, io, partner) = spotify_web_runtime(state);
    match mineradio_core::spotify_extra::handle_library_check_with_partner(
        &io,
        partner.as_ref(),
        kind,
        &ids,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => {
            let status = error
                .status_code
                .map(|code| StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "liked": {},
                    "error": error.code.clone().unwrap_or_else(|| error.message.clone()),
                    "message": error.message,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/song/like`：`body.song` 或 `{ id, spotifyId, spotifyUri }` 三元组。
pub(super) async fn spotify_song_like(
    state: &AppState,
    method: &Method,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = if *method == Method::POST {
        spotify_payload(body)
    } else {
        json!({})
    };
    let body_id = spotify_body_text(&payload, "id");
    let body_spotify_id = spotify_body_text(&payload, "spotifyId");
    let body_uri = {
        let uri = spotify_body_text(&payload, "spotifyUri");
        if uri.is_empty() {
            spotify_body_text(&payload, "uri")
        } else {
            uri
        }
    };
    let song = match payload.get("song") {
        Some(value) if value.is_object() => value.clone(),
        _ => json!({
            "id": if body_id.is_empty() { query_str(query, "id") } else { body_id.as_str() },
            "spotifyId": if body_spotify_id.is_empty() { query_str(query, "spotifyId") } else { body_spotify_id.as_str() },
            "spotifyUri": if body_uri.is_empty() { query_str(query, "uri") } else { body_uri.as_str() },
        }),
    };

    let liked = {
        let raw = match payload.get("like") {
            Some(Value::Null) | None => Some(json!(query_str(query, "like"))),
            other => other.cloned(),
        };
        spotify_like_flag(raw.as_ref())
    };
    let (ctx, io, partner) = spotify_web_runtime(state);
    match mineradio_core::spotify_extra::handle_library_set_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        "track",
        &song,
        liked,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => {
            let message = if error.code == "SPOTIFY_WRITE_SCOPE_REQUIRED" {
                "请在账号面板重新连接 Spotify，授予资料库写入权限。".to_string()
            } else {
                error.message.clone()
            };
            let status = StatusCode::from_u16(error.status_code)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "success": false,
                    "error": error.code,
                    "message": message,
                    "missingScopes": error.missing_scopes,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/album/like`：`body.album` 或 `{ id, albumId, spotifyUri }` 三元组。
pub(super) async fn spotify_album_like(
    state: &AppState,
    method: &Method,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = if *method == Method::POST {
        spotify_payload(body)
    } else {
        json!({})
    };
    let body_album_id = spotify_body_text(&payload, "albumId");
    let body_id = if body_album_id.is_empty() {
        spotify_body_text(&payload, "id")
    } else {
        body_album_id.clone()
    };
    let body_uri = {
        let uri = spotify_body_text(&payload, "spotifyUri");
        if uri.is_empty() {
            spotify_body_text(&payload, "uri")
        } else {
            uri
        }
    };
    let album = match payload.get("album") {
        Some(value) if value.is_object() => value.clone(),
        _ => json!({
            "id": if body_id.is_empty() { query_str(query, "id") } else { body_id.as_str() },
            "albumId": body_album_id,
            "spotifyUri": body_uri,
        }),
    };

    let liked = {
        let raw = match payload.get("like") {
            Some(Value::Null) | None => Some(json!(query_str(query, "like"))),
            other => other.cloned(),
        };
        spotify_like_flag(raw.as_ref())
    };
    let (ctx, io, partner) = spotify_web_runtime(state);
    match mineradio_core::spotify_extra::handle_library_set_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        "album",
        &album,
        liked,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => {
            let message = error.message.clone();
            let status = StatusCode::from_u16(error.status_code)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "success": false,
                    "error": error.code,
                    "message": message,
                    "missingScopes": error.missing_scopes,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/playlist/add-song`：POST，`body.pid || body.playlistId`。
pub(super) async fn spotify_playlist_add_song(state: &AppState, body: Option<&[u8]>) -> Response {
    let payload = spotify_payload(body);
    let pid = {
        let primary = spotify_body_text(&payload, "pid");
        if primary.is_empty() {
            spotify_body_text(&payload, "playlistId")
        } else {
            primary
        }
    };
    let song = match payload.get("song") {
        Some(value) if value.is_object() => value.clone(),
        _ => payload.clone(),
    };
    let (ctx, io, partner) = spotify_web_runtime(state);
    match mineradio_core::spotify_extra::handle_playlist_add_song_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        &pid,
        &song,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => {
            let message = if error.code == "SPOTIFY_WRITE_SCOPE_REQUIRED" {
                "请重新连接 Spotify，授予歌单写入权限。".to_string()
            } else {
                error.message.clone()
            };
            let status = StatusCode::from_u16(error.status_code)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "success": false,
                    "error": error.code,
                    "message": message,
                    "missingScopes": error.missing_scopes,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/playlist/create`：POST，`body.name / body.public / body.description`。
pub(super) async fn spotify_playlist_create(state: &AppState, body: Option<&[u8]>) -> Response {
    let payload = spotify_payload(body);
    let name = spotify_body_text(&payload, "name");
    let is_public = payload
        .get("public")
        .map(Value::is_boolean)
        .unwrap_or(false)
        && payload["public"].as_bool().unwrap_or(false);
    let description = spotify_body_text(&payload, "description");
    let (ctx, io, partner) = spotify_web_runtime(state);
    match mineradio_core::spotify_extra::handle_playlist_create_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        &name,
        is_public,
        &description,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => {
            let status = StatusCode::from_u16(error.status_code)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "success": false,
                    "error": error.code,
                    "message": error.message,
                    "missingScopes": error.missing_scopes,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/playlist/collect`：POST，把歌单加入/移出资料库。
pub(super) async fn spotify_playlist_collect(state: &AppState, body: Option<&[u8]>) -> Response {
    let payload = spotify_payload(body);
    let collected = spotify_like_flag(payload.get("collected"));
    let playlist_id = {
        let primary = spotify_body_text(&payload, "id");
        if primary.is_empty() {
            spotify_body_text(&payload, "playlistId")
        } else {
            primary
        }
    };
    let playlist_uri = {
        let uri = spotify_body_text(&payload, "spotifyUri");
        if uri.is_empty() {
            spotify_body_text(&payload, "uri")
        } else {
            uri
        }
    };
    let playlist = json!({ "id": playlist_id, "spotifyUri": playlist_uri });

    let (ctx, io, partner) = spotify_web_runtime(state);
    match mineradio_core::spotify_extra::handle_library_set_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        "playlist",
        &playlist,
        collected,
    )
    .await
    {
        Ok(result) => {
            let mut merged = match result.clone() {
                Value::Object(map) => map,
                _ => Map::new(),
            };
            merged.insert("collected".to_string(), json!(collected));
            merged.insert("success".to_string(), json!(true));
            send_json(Value::Object(merged), StatusCode::OK)
        }
        Err(error) => {
            let status = StatusCode::from_u16(error.status_code)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "success": false,
                    "error": error.code,
                    "message": error.message,
                    "missingScopes": error.missing_scopes,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/song/url`：Spotify 不提供播放直链（固定 metadata-only）。
pub(super) fn spotify_song_url_route(query: &Map<String, Value>) -> Response {
    let track = json!({
        "id": query_str(query, "id"),
        "providerSongId": query_str(query, "providerSongId"),
        "spotifyId": query_str(query, "spotifyId"),
        "uri": query_str(query, "uri"),
    });
    send_json(
        mineradio_core::spotify_extra::handle_song_url(&track),
        StatusCode::OK,
    )
}

/// `/api/spotify/lyric`：先走 pathfinder 的 `Lyrics` 查询，失败回退固定空歌词。
pub(super) async fn spotify_lyric_route(state: &AppState, query: &Map<String, Value>) -> Response {
    let (_, _, partner) = spotify_web_runtime(state);
    match mineradio_core::spotify_extra::handle_lyric_with_partner(
        query_str(query, "id"),
        partner.as_ref(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({
                "provider": "spotify",
                "error": error.message,
                "lyric": "",
                "tlyric": "",
                "yrc": "",
                "ytlrc": "",
            }),
            StatusCode::from_u16(error.status_code.unwrap_or(500))
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        ),
    }
}

// ── Spotify 官方客户机（第七刀）：CDP 通道十条路由 ──────────────────────────────
//
// 这十条在 JS 里分两类实现：`cdp-status`/`state`/`command`/`play-track` 走
// `server/spotify-cdp.js`（CDP 会话 + 表达式层，已整块搬进
// `mineradio_core::spotify_cdp_session` / `spotify_cdp_bridge`）；其余六条走
// `desktop/spotify-client-probe.js` —— 那里是 `spawn powershell` 调 Win32
// SMTC/UIA 与 Electron 窗口操作，Rust 侧没有对应能力（服务 crate 刻意不依赖 tauri）。
//
// 降级口径与 JS 的 catch 分支逐字同形：`{ok:false,error}` + HTTP 200。窗口/系统类
// 操作报 `CDP_UNAVAILABLE`，不 501（会被读成"这个版本还没搬"）、不 500、更不伪造
// "已经控住客户端"。能拿到真状态的两条（cdp-status / state）如实回状态机的输出。

/// 系统媒体/窗口类客户机路由的降级体。
///
/// 对应 JS 十段里六段（`probe` / `launch` / `player` / `uia` / `media-key` /
/// `minimize`）的失败分支形状：HTTP 200 + `{ok:false,error}`。前端据此把按钮标成
/// 不可用，而不是把整条链路读成"未实现"。
pub(super) fn spotify_client_degraded() -> Response {
    send_json(
        json!({ "ok": false, "error": "CDP_UNAVAILABLE" }),
        StatusCode::OK,
    )
}

/// 一次 CDP 状态机操作在独立线程 runtime 里执行时的 boxed future 别名。
///
/// `SpotifyCdp` 内部是 `Cell`/`RefCell`（与 JS 的单线程语义一致）→ 它不是 `Sync`，
/// 任何 `&self` 的 async 方法返回的 future 都**不是 `Send`**；而 axum handler 的
/// future 必须是 `Send`。这个别名把「借用 + 生命周期」写死，闭包参数类型才能被推断。
pub(super) type SpotifyCdpFuture<'a, R> = std::pin::Pin<Box<dyn Future<Output = R> + 'a>>;

/// 把一次 CDP 会话操作搬到 `spawn_blocking` 里跑。
///
/// 线程里新建一个 current-thread runtime 再 `block_on`：`CdpSession` 的单线程语义
/// 保持原样（`Cell`/`RefCell` 不跨线程），而外层 axum 只看到一个 `Send` 的
/// `spawn_blocking` future。锁用 `std::sync::Mutex`，只在阻塞线程里短暂持有。
///
/// 一次请求一个 runtime（不是常驻线程）：避免 `spawn_blocking` 里跑永不结束的
/// future，外层 runtime 关闭时不会被卡住。
pub(super) async fn spotify_cdp_call<F, R>(state: &AppState, f: F) -> Result<R, String>
where
    F: for<'a> FnOnce(&'a SpotifyCdp) -> SpotifyCdpFuture<'a, R> + Send + 'static,
    R: Send + 'static,
{
    let cdp = state.spotify_cdp.clone();
    match tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let guard = cdp
            .lock()
            .map_err(|_| "SPOTIFY_CDP_LOCK_POISONED".to_string())?;
        Ok::<R, String>(runtime.block_on(f(&guard)))
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(error.to_string()),
    }
}

/// `/api/spotify/client/cdp-status`：CDP 通道自身的状态，不连客户端、不联网。
///
/// 与 JS 一致，没客户端时也是 `ok:true` —— 这一条报的是会话对象的状态（`port`、
/// `available`、`lastError`、缓存的 `state`），不是"客户端活着"。方法是同步的，
/// 没有 `.await`，所以这里短暂持锁即可（不会跨 await）。
pub(super) async fn spotify_client_cdp_status(state: &AppState) -> Response {
    match state.spotify_cdp.lock() {
        Ok(cdp) => send_json(cdp.status(), StatusCode::OK),
        Err(_) => send_json(
            json!({ "ok": false, "error": "SPOTIFY_CDP_LOCK_POISONED" }),
            StatusCode::OK,
        ),
    }
}

/// `/api/spotify/client/state`：读客户端播放态。
///
/// 没客户端时是 `{ok:false,available:false,error,state:null}`（`error` 来自最后一次
/// 探测，形如 `SPOTIFY_CDP_HTTP_FAILED: ...`），HTTP 200 —— 与 JS 的 catch 分支同形。
/// `force=1` 跳过 700ms 缓存，与 JS 的 `get('force') === '1'` 一致。
pub(super) async fn spotify_client_state(state: &AppState, query: &Map<String, Value>) -> Response {
    let force = query_str(query, "force") == "1";
    match spotify_cdp_call(state, move |cdp| Box::pin(cdp.read_state(force))).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "ok": false, "available": false, "error": error }),
            StatusCode::OK,
        ),
    }
}

/// `/api/spotify/client/command`：播放控制。
///
/// 参数全在 query（`name` 必填；`position` / `level` 只在出现时才进 payload），
/// 与 JS 的 `url.searchParams` 读法逐字段对齐。白名单外的命令仍是 200 +
/// `{ok:false,error:"unsupported command"}`（JS 原文）。**不读请求体**：JS 这一段
/// 全部用 `searchParams`，与其它 POST 路由不同。
pub(super) async fn spotify_client_command(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    const ALLOWED: [&str; 7] = [
        "Play",
        "Pause",
        "TogglePlay",
        "NextSong",
        "PreviousSong",
        "Seek",
        "SetVolume",
    ];
    let name = query_str(query, "name").to_string();
    if !ALLOWED.contains(&name.as_str()) {
        return send_json(
            json!({ "ok": false, "error": "unsupported command" }),
            StatusCode::OK,
        );
    }
    // JS 只在 `searchParams.has(key)` 为真时放这个键，值走 `Number(...) || 0`。
    let mut payload = Map::new();
    for key in ["position", "level"] {
        if query.contains_key(key) {
            payload.insert(key.to_string(), spotify_query_number(query, key));
        }
    }
    let payload = Value::Object(payload);
    match spotify_cdp_call(state, move |cdp| {
        Box::pin(async move { cdp.command(&name, Some(&payload)).await })
    })
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(json!({ "ok": false, "error": error }), StatusCode::OK),
    }
}

/// `/api/spotify/client/play-track`：搜索 + 点结果行点播。
///
/// `title` 与 `uri` 都为空时 400 + `SPOTIFY_CDP_NO_TITLE` —— 这是十条里唯一一条
/// 非 200 的应答（JS 原文）。其余情况交给状态机；没客户端时约 12 秒后
/// `{ok:false,error:"SPOTIFY_CDP_PAGE_NOT_READY"}`（状态机的页面就绪等待）。
pub(super) async fn spotify_client_play_track(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    let title = query_str(query, "title").trim();
    let uri = query_str(query, "uri").trim();
    if title.is_empty() && uri.is_empty() {
        return send_json(
            json!({ "ok": false, "error": "SPOTIFY_CDP_NO_TITLE" }),
            StatusCode::BAD_REQUEST,
        );
    }
    let payload = json!({
        "title": title,
        "artist": query_str(query, "artist").trim(),
        "uri": uri,
        // fast=1：桥接受点播就返回，不在服务端等 7 秒确认（JS 原文）。
        "fast": query_str(query, "fast") == "1",
    });
    match spotify_cdp_call(state, move |cdp| {
        Box::pin(async move { cdp.play_track(Some(&payload)).await })
    })
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(json!({ "ok": false, "error": error }), StatusCode::OK),
    }
}

/// `Number(query[key]) || 0`：JS 的 `|| 0` 同时吃掉 NaN 与 0。
///
/// 整数保持整数形态，免得 `JSON.stringify` 把 `12` 写成 `12.0`（CDP 表达式里
/// 是 `JSON.stringify` 后的字符串，数字形态会原样进页面的 JS）。
pub(super) fn spotify_query_number(query: &Map<String, Value>, key: &str) -> Value {
    let parsed = query
        .get(key)
        .map(mineradio_core::js::js_number)
        .unwrap_or(0.0);
    let value = if parsed.is_finite() { parsed } else { 0.0 };
    if value == 0.0 {
        json!(0)
    } else if value.fract() == 0.0 && value.abs() <= i64::MAX as f64 {
        json!(value as i64)
    } else {
        json!(value)
    }
}
