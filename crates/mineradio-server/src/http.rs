//! `/api/*` 判定 → 分发、`/internal/ping`、以及前置 `guard`（Host / 跨站 / token）。
//!
//! 静态资源与 404 在 [`super::assets`]；路由表与 handler 在 [`super::handlers`]。

use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use mineradio_log::{Fields, Level};

use super::api;
use super::assets::not_found;
use super::handlers;
use super::AppState;

/// 本地页面（index.html 与三个覆盖层页面）的内容安全策略。
///
/// 为什么由本地服务发响应头、而不是写进 `tauri.conf.json` 的 `app.security.csp`：
/// 这些页面都用 `WebviewUrl::External(http://127.0.0.1:<port>)` 加载，而 Tauri 的 `csp`
/// 只注入它自己协议的响应（tauri-2.12.7 `manager/webview.rs` 只在 data URL 与资产协议里
/// 注入）。本地服务的 HTML 响应带上的这一份才是真正生效的。
///
/// 两条不能省的口子：
/// - `script-src` / `style-src` 仍要 `'unsafe-inline'`：`index.html` 有近 300 个内联
///   `onclick` 属性，三个覆盖层页面的脚本也都是内联 `<script>`；迁完之前收紧会直接让
///   界面点不动。它挡不住内联注入，但仍挡住外部脚本源、任意 `connect-src`、`object-src`、
///   被内嵌与表单外发。
/// - 本地曲库的封面 / 音频 / 节拍分析走独立的回环媒体服务（`127.0.0.1:47840..47847`，
///   见 `src-tauri/src/p3/files.rs` 的 `LOOPBACK_PORT_START` / `LOOPBACK_PORT_COUNT`），
///   与页面不是同源（端口不同），所以 `img-src` / `media-src` / `connect-src` 里必须逐个
///   列出；两张 `mineradio-wallpaper.*` 是 WPE 预览与媒体（Tauri 自定义协议在 WebView2
///   下映射成 `http://mineradio-wallpaper.<kind>/`）。
const CONTENT_SECURITY_POLICY: &str = concat!(
    "default-src 'self'; ",
    "script-src 'self' 'unsafe-inline'; ",
    "style-src 'self' 'unsafe-inline'; ",
    "img-src 'self' data: blob: https: ",
    "http://127.0.0.1:47840 http://127.0.0.1:47841 http://127.0.0.1:47842 http://127.0.0.1:47843 ",
    "http://127.0.0.1:47844 http://127.0.0.1:47845 http://127.0.0.1:47846 http://127.0.0.1:47847 ",
    "http://mineradio-wallpaper.preview http://mineradio-wallpaper.media; ",
    "media-src 'self' blob: https: ",
    "http://127.0.0.1:47840 http://127.0.0.1:47841 http://127.0.0.1:47842 http://127.0.0.1:47843 ",
    "http://127.0.0.1:47844 http://127.0.0.1:47845 http://127.0.0.1:47846 http://127.0.0.1:47847 ",
    "http://mineradio-wallpaper.media; ",
    "connect-src 'self' blob: ",
    "http://127.0.0.1:47840 http://127.0.0.1:47841 http://127.0.0.1:47842 http://127.0.0.1:47843 ",
    "http://127.0.0.1:47844 http://127.0.0.1:47845 http://127.0.0.1:47846 http://127.0.0.1:47847; ",
    "font-src 'self' data:; ",
    "worker-src 'self' blob:; ",
    "frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
);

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

    // 带 Origin 的请求必须是本服务自己的源：挡掉别的本地页面/浏览器页面的跨源读写
    // （GET 同源导航不带 Origin，保持放行；`null` 之类的序列化源一律拒）。
    if let Some(origin) = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
    {
        let own = format!("http://127.0.0.1:{port}");
        let own_localhost = format!("http://localhost:{port}");
        if !origin.eq_ignore_ascii_case(&own) && !origin.eq_ignore_ascii_case(&own_localhost) {
            state.log(
                Level::Warn,
                "guard-rejected",
                Fields::new().str("reason", "bad-origin").str("path", &path),
            );
            return (StatusCode::FORBIDDEN, "bad origin").into_response();
        }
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

    let mut res = next.run(req).await;
    // 所有响应统一补安全头（静态资源 + 覆盖层的 404/304 都要有；CSP 只对 HTML 有意义）。
    // 用 or_insert：handler 自己显式写过的值优先（例如 `/api/cover` 故意给跨源缓存用的
    // `Cross-Origin-Resource-Policy: cross-origin`，不能被这里盖掉）。
    let is_html = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/html"));
    let headers = res.headers_mut();
    headers
        .entry("x-content-type-options")
        .or_insert(HeaderValue::from_static("nosniff"));
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("no-referrer"));
    headers
        .entry("cross-origin-resource-policy")
        .or_insert(HeaderValue::from_static("same-origin"));
    headers
        .entry("permissions-policy")
        .or_insert(HeaderValue::from_static(
            "camera=(self), microphone=(), geolocation=()",
        ));
    if is_html {
        headers
            .entry(header::CONTENT_SECURITY_POLICY)
            .or_insert(HeaderValue::from_static(CONTENT_SECURITY_POLICY));
    }
    res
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
