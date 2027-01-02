//! Apple Music：通用 request 代理、搜索、歌单与歌词。

use super::common::*;
use crate::api::send_json;
use crate::AppState;
use axum::http::Method;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;

// ── Apple Music ─────────────────────────────────────────────────────────────

/// Apple Music 的六条路由。
///
/// requester 是 [`mineradio_core::apple_music_host::Companion`]：宿主是**独立原生进程**
/// （随安装包放在 `<安装目录>/apple-music/windows/`，开发态在 `target/<profile>/apple-music/windows/`），
/// 走 stdin/stdout 的逐行 JSON。
/// 业务操作在父进程里被翻成**页内脚本** —— `companionRequests.cjs` 的
/// `requestExpression` 把 `readFromPage` 等六个函数 `toString()` 嵌进表达式，那六个函数
/// 的源码由 `scripts/gen-apple-music-expressions.js` 生成成 Rust 常量
/// （`apple_music_page.rs`），所以页面里跑的就是 JS 写的同一份逻辑。
///
/// exe 不在盘上时 `Companion::available()` 是 `false`，六条路由如实回
/// `APPLE_MUSIC_RUNTIME_UNAVAILABLE` / `configured: false` —— 与 Electron 版「宿主没编出来」
/// 时的应答**完全一致**，前端据此把 AM 面板标成 runtime-unavailable 并禁用按钮。
/// 这比 501 强：501 会被读成「这个版本还没搬」，而真话是「本机没有宿主」。
///
/// 这一层只接五个**读**操作（search / playlists / playlistTracks / playlistTrackCount /
/// lyrics）。播放、账号、电台、登录窗口都在渲染层的 `appleMusicRequest` 桥里，不在服务端。
pub(super) fn apple_music_api(
    state: &AppState,
) -> mineradio_core::apple_music_api::AppleMusicApi<
    mineradio_core::apple_music_host::Companion,
    mineradio_core::apple_music_api::SystemClock,
> {
    mineradio_core::apple_music_api::AppleMusicApi::new(
        mineradio_core::apple_music_host::Companion::clone(&state.apple_music_companion),
        mineradio_core::apple_music_api::SystemClock,
    )
    .with_lyric_cache(std::sync::Arc::clone(&state.apple_music_lyrics))
    // Tauri 链路比 Electron 多一次 WebView2 evaluate 往返：JS 原版的 700 ms 单次预算实测
    // 每次都超时（710/758/766 ms），「N 首」于是永远是 0。放宽到 1500 ms 单次 / 3500 ms 总预算。
    // The Tauri path adds a WebView2 evaluate round-trip; the JS 700 ms attempt budget timed
    // out on every measured call, so widen it here (not in the recorded-parity defaults).
    .with_count_budgets(3500, 1500)
}

/// `/api/apple-music/request`：渲染层 `appleMusicRequest` 的通用入口。
///
/// 请求体 `{ operation, params }`，返回宿主/页面给的那个对象（`{ok,data|error}`），
/// 与 Electron 主进程 `requestAppleMusic()` 的返回**逐字段一致**：前端按
/// `result.ok` / `result.error` 分支，不包一层。
pub(super) async fn apple_music_request(
    state: &AppState,
    method: &Method,
    body: Option<&[u8]>,
) -> Response {
    if *method != Method::POST {
        return send_json(
            json!({ "provider": "appleMusic", "ok": false, "error": "METHOD_NOT_ALLOWED" }),
            StatusCode::METHOD_NOT_ALLOWED,
        );
    }
    let request: Value = match body.and_then(|bytes| serde_json::from_slice(bytes).ok()) {
        Some(value) => value,
        None => {
            return send_json(
                json!({ "ok": false, "error": "invalid-request" }),
                StatusCode::OK,
            );
        }
    };
    let Some(operation) = request.get("operation").and_then(Value::as_str) else {
        return send_json(
            json!({ "ok": false, "error": "invalid-request" }),
            StatusCode::OK,
        );
    };
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = state
        .apple_music_companion
        .request_op(operation, &params)
        .await;
    send_json(result, StatusCode::OK)
}

pub(super) async fn apple_music_search(state: &AppState, query: &Map<String, Value>) -> Response {
    let keywords = {
        let given = query_str(query, "keywords");
        if given.is_empty() {
            query_str(query, "q")
        } else {
            given
        }
    };
    let limit = clamped_query_int(query, "limit", 1, 20, 10);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let api = apple_music_api(state);
    match api
        .search(&json!(keywords), &json!(limit), &json!(offset))
        .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(_) => send_json(
            json!({
                "provider": "applemusic",
                "configured": false,
                "error": "request-failed",
                "songs": [],
            }),
            StatusCode::BAD_GATEWAY,
        ),
    }
}

pub(super) async fn apple_music_playlists(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    let limit = clamped_query_int(query, "limit", 1, 100, 25);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let api = apple_music_api(state);
    match api.playlists(&json!(limit), &json!(offset)).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(_) => send_json(
            json!({
                "provider": "applemusic",
                "configured": false,
                "error": "request-failed",
                "playlists": [],
            }),
            StatusCode::BAD_GATEWAY,
        ),
    }
}

pub(super) async fn apple_music_playlist_counts(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    // `String(ids || '').split(',').filter(Boolean)`
    let raw = query_str(query, "ids");
    let ids: Vec<Value> = raw
        .split(',')
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .map(|item| json!(item))
        .collect();
    let api = apple_music_api(state);
    send_json(
        api.playlist_counts(&Value::Array(ids)).await,
        StatusCode::OK,
    )
}

pub(super) async fn apple_music_playlist_tracks(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    let id = query_str(query, "id");
    let limit = clamped_query_int(query, "limit", 1, 100, 25);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let api = apple_music_api(state);
    match api
        .playlist_tracks(&json!(id), &json!(limit), &json!(offset))
        .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(_) => send_json(
            json!({
                "provider": "applemusic",
                "configured": false,
                "error": "request-failed",
                "songs": [],
            }),
            StatusCode::BAD_GATEWAY,
        ),
    }
}

pub(super) async fn apple_music_lyric(state: &AppState, query: &Map<String, Value>) -> Response {
    // `id || catalogId`
    let id = {
        let given = query_str(query, "id");
        if given.is_empty() {
            query_str(query, "catalogId")
        } else {
            given
        }
    };
    let api = apple_music_api(state);
    send_json(api.lyric(&json!(id)).await, StatusCode::OK)
}
