//! `/api/*` 判定 → 分发、`/internal/ping`、以及前置 `guard`（Host / 跨站 / token）。
//!
//! 静态资源与 404 在 [`super::assets`]；路由表与 handler 在 [`super::handlers`]。

use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use mineradio_log::{Fields, Level};

use super::api;
use super::assets::not_found;
use super::handlers;
use super::AppState;

/// `/api/*` 的分发。
///
/// 判定逻辑全在 [`api::resolve_api`]（纯函数，有单测），这里只负责把结论转成响应并记日志。
/// 顺序照抄 `server.js`：彩蛋门 → 方式守卫 → 路由表 handler。
pub(crate) async fn api_dispatch(State(state): State<AppState>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().as_str().to_string();
    let response = match api::resolve_api(&path, &method, state.gate.unlocked()) {
        // 表里没有：与 JS 一样掉到静态分支，最终是 404 `Not Found`
        api::ApiOutcome::Unknown => not_found(),
        api::ApiOutcome::EasterEggLocked => {
            state.log(
                Level::Debug,
                "api-easter-egg-locked",
                Fields::new().str("path", &path).str("method", &method),
            );
            api::easter_egg_locked()
        }
        api::ApiOutcome::MethodNotAllowed(body) => {
            state.log(
                Level::Debug,
                "api-method-not-allowed",
                Fields::new().str("path", &path).str("method", &method),
            );
            api::send_json(body, StatusCode::METHOD_NOT_ALLOWED)
        }
        // 判定已通过（路由存在、彩蛋门解锁、方法符合守卫）：路由表里必有对应 handler。
        api::ApiOutcome::Allow => handlers::dispatch(&state, req).await,
    };
    response
}

pub(crate) async fn internal_ping(State(state): State<AppState>) -> Response {
    Json(json!({ "ok": true, "port": state.port })).into_response()
}

/// 前置守卫：Host 必须是本机回环，跨站请求一律拒，`/internal/*` 还要 token。
///
/// 这三条在 Electron 版里靠"只有自家窗口会访问"隐式成立；换成 WebView2 + 本地 HTTP 后
/// 任何本机网页都能敲这个端口，所以必须显式挡住。
pub(crate) async fn guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let port = state.port;
    // 记路径不记整条 URL：query 里可能带 token，而脱敏只拦得住"看得出来的"。
    let path = req.uri().path().to_string();

    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|host| {
            let host = host.to_ascii_lowercase();
            host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
        })
        .unwrap_or(false);
    if !host_ok {
        state.log(
            Level::Warn,
            "guard-rejected",
            Fields::new().str("reason", "bad-host").str("path", &path),
        );
        return (StatusCode::FORBIDDEN, "bad host").into_response();
    }

    if let Some(site) = req
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
    {
        if site.eq_ignore_ascii_case("cross-site") {
            state.log(
                Level::Warn,
                "guard-rejected",
                Fields::new().str("reason", "cross-site").str("path", &path),
            );
            return (StatusCode::FORBIDDEN, "cross-site blocked").into_response();
        }
    }

    if req.uri().path().starts_with("/internal/") {
        let token_ok = req
            .headers()
            .get("x-mineradio-token")
            .and_then(|v| v.to_str().ok())
            .map(|got| constant_time_eq(got.as_bytes(), state.token.as_bytes()))
            .unwrap_or(false);
        if !token_ok {
            state.log(
                Level::Warn,
                "guard-rejected",
                Fields::new().str("reason", "bad-token").str("path", &path),
            );
            return (StatusCode::FORBIDDEN, "bad token").into_response();
        }
    }

    next.run(req).await
}

/// 定时比较，避免 token 被逐字节试探出前缀。
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
