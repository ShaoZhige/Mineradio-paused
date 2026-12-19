//! `/api` 路由入口：解析 URL 输入 → 按 [`routes::ROUTES`] 的读体策略读体 → 调用 handler。
//!
//! 路由表（路径 / 读体策略 / handler）在 [`routes`] 里单一声明；这里只留公共的请求预处理。

use self::apple::{
    apple_music_lyric, apple_music_playlist_counts, apple_music_playlist_tracks,
    apple_music_playlists, apple_music_request, apple_music_search,
};
use self::beatmap::{
    beatmap_cache, beatmap_cache_status, cuefield_feedback, cuefield_transition, podcast_dj_beatmap,
};
use self::kugou::{
    kugou_login_cookie, kugou_login_status, kugou_logout, kugou_lyric, kugou_playlist_add_song,
    kugou_playlist_tracks, kugou_recommendations, kugou_search, kugou_song_like,
    kugou_song_like_check, kugou_song_url, kugou_user_playlists,
};
use self::media::{audio_proxy, cover_proxy};
use self::misc::{
    app_version, custom_source_resolve, listen_report, listen_total, platform_capabilities,
    update_external_only, update_latest, weather_ip_location_route, weather_radio,
};
use self::netease::{
    discover_home_route, netease_album_detail, netease_album_subscribe,
    netease_album_subscribe_check, netease_artist_detail, netease_login_cookie,
    netease_login_status, netease_logout, netease_lyric, netease_playlist_add_song,
    netease_playlist_create, netease_playlist_subscribe, netease_playlist_tracks,
    netease_podcast_detail, netease_podcast_my, netease_podcast_my_items, netease_podcast_programs,
    netease_podcast_search, netease_qr_check, netease_qr_create, netease_qr_key, netease_search,
    netease_song_comment_like, netease_song_comments, netease_song_like, netease_song_like_check,
    netease_song_url, netease_user_playlists, podcast_hot,
};
use self::qishui::{
    qishui_album_collect, qishui_comments, qishui_feed, qishui_like, qishui_like_check,
    qishui_logout, qishui_lyric, qishui_playlist_add_song, qishui_playlist_collect,
    qishui_playlist_tracks, qishui_qr_check, qishui_qr_code, qishui_search,
    qishui_signature_authorize, qishui_signature_revoke, qishui_signature_status, qishui_song_url,
    qishui_status_route, qishui_user_playlists,
};
use self::qq::{
    qq_album_detail, qq_artist_detail, qq_login_cookie, qq_login_status, qq_logout, qq_lyric,
    qq_playlist_tracks, qq_search, qq_song_comments, qq_song_url, qq_user_playlists,
};
use self::spotify::{
    spotify_album_detail, spotify_album_like, spotify_client_cdp_status, spotify_client_command,
    spotify_client_degraded, spotify_client_play_track, spotify_client_state, spotify_config_route,
    spotify_like_check, spotify_logout, spotify_lyric_route, spotify_playlist_add_song,
    spotify_playlist_collect, spotify_playlist_create, spotify_playlist_tracks,
    spotify_recommendations, spotify_search, spotify_setup_diagnostics, spotify_song_like,
    spotify_song_url_route, spotify_status_route, spotify_user_playlists,
};
use crate::api::send_json;
use crate::AppState;
use axum::http::header;
use axum::http::Method;
use axum::http::StatusCode;
use axum::response::Response;
use mineradio_log::Fields;
use mineradio_log::Level;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;
use url::form_urlencoded;

mod apple;
mod beatmap;
mod common;
mod kugou;
mod media;
mod misc;
mod netease;
mod qishui;
mod qq;
mod routes;
mod spotify;

pub(crate) use common::new_http_client;
#[cfg(test)]
pub(crate) use misc::weather_radio_params;

/// 所有读体 `/api` 路由共用的请求体上限（8 MiB）。
///
/// JS 侧的 `readRequestBody` 也是按流累积、没有显式上限；这里给一个宽松值，只防"把整个内存吃光"。
const API_BODY_LIMIT: usize = 8 * 1024 * 1024;

/// `/api/*` 的分发入口。
///
/// 职责只有三件：把 URL 输入解析成 owned 值、按路由表读体、调用对应 handler。
/// 路由存在性 / 彩蛋门 / 方法守卫已由 [`crate::api::resolve_api`] 先行判定（它读的是
/// `mineradio_core::api_routes::API_ROUTES`），因此这里不再有按路径枚举的读体白名单、
/// 读体失败回退分支或 501 认领逻辑 —— 这些全部收敛进 [`routes`] 的声明表。
pub(crate) async fn dispatch(state: &AppState, req: axum::extract::Request) -> Response {
    let path = req.uri().path().to_string();
    let query = parse_query(req.uri().query());
    let method = req.method().clone();
    // 🔴 `&Request` 不能带过 `await`：`axum::body::Body` 是 `Send` 但不是 `Sync`，
    // 于是 `&Request<Body>` 不是 `Send`，整个 handler 的 future 就不是 `Send`。
    // 所以 Range 要在 await 之前取成 owned 的 `String`。
    let range = req
        .headers()
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();

    let Some(route) = routes::find_route(&path) else {
        // 路由表与 core 的 `API_ROUTES` 由单测保证一致（`routes_match_core_api_table_exactly`）。
        // 走到这里只可能是"core 加了路由、server 忘了加 handler" —— 回 501 并留日志，不 panic。
        state.log(
            Level::Debug,
            "api-route-unclaimed",
            Fields::new()
                .str("path", &path)
                .str("method", method.as_str()),
        );
        return crate::api::not_implemented(&path, method.as_str());
    };

    let body = if route.reads_body(&method) {
        match axum::body::to_bytes(req.into_body(), API_BODY_LIMIT).await {
            Ok(bytes) => Some(bytes),
            Err(_) => {
                // 读体失败（超限 / 连接中断）统一等价于"没给体"：交给 handler 自己的校验
                // 决定是 400 还是空对象兜底，不再为每条路径复制一份回退调用。
                // 唯一例外是 `/api/beatmap/cache` POST：保持原有的 200 + 固定错误码。
                if path == "/api/beatmap/cache" && method == Method::POST {
                    return send_json(
                        json!({ "ok": false, "error": "INVALID_BEATMAP_CACHE_PAYLOAD" }),
                        StatusCode::OK,
                    );
                }
                None
            }
        }
    } else {
        drop(req);
        None
    };

    let ctx = routes::RouteCtx {
        path: &path,
        query: &query,
        method: &method,
        range: &range,
        body: body.as_deref(),
    };
    routes::call_handler(state, &ctx).await
}

/// `URLSearchParams`：重复键后者覆盖前者，`+` 解成空格（`form_urlencoded` 同语义）。
fn parse_query(raw: Option<&str>) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(text) = raw {
        for (key, value) in form_urlencoded::parse(text.as_bytes()) {
            out.insert(key.into_owned(), Value::String(value.into_owned()));
        }
    }
    out
}
