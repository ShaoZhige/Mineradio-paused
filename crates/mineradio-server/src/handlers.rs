//! 已搬移的 `/api` handler。
//!
//! 这一层只放**不需要登录态、不需要平台账号**的那些路由 —— 它们的判定全在
//! [`mineradio_core`] 里录过回放，这里只负责把字节搬来搬去。
//!
//! 每条都被 [`api::resolve_api`] 认定成"已登记"，然后在这里被认领；
//! 返回 `None` 表示"这条还没搬"，由调用方回 501。
//!
//! ## 两条流路由的取舍
//!
//! `/api/audio` 与 `/api/cover` 都是**整段缓冲**再一次性写出去，而 JS 版是一边收一边吐。
//! 差别在首字节延迟与峰值内存（一首 40 MB 的 FLAC 会整份进内存）。换成流式要给
//! [`mineradio_http::HttpClient`] 加一个 `bytes_stream`，并把 Node 那套
//! "socket 空闲 9 秒 / 12 秒"的超时语义重新表达一遍 —— 那是独立的一刀，
//! 现在先保证**字节与头完全正确**，性能留到 P4 的音频链路专项里做。

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Map, Value};
use url::form_urlencoded;

use mineradio_core::app_info::app_version_body;
use mineradio_core::audio_proxy::{
    audio_proxy_headers, audio_upstream_headers, cover_response_headers, is_valid_cover_url,
    INVALID_COVER_URL_BODY, MISSING_AUDIO_URL_BODY,
};
use mineradio_core::listen_report::normalize_listen_report_provider;
use mineradio_http::ua::DESKTOP_CHROME_UA;
use mineradio_http::{HttpClient, Request as HttpRequest};
use mineradio_log::{Fields, Level};

use crate::api::send_json;
use crate::AppState;

/// 音频转发给上游的超时（`fetchWithTimeout(audioUrl, …, 9000)`）。
const AUDIO_UPSTREAM_TIMEOUT_MS: u64 = 9_000;

/// 认领一条路由。`None` = 没搬，调用方回 501。
pub(crate) async fn dispatch(state: &AppState, req: axum::extract::Request) -> Option<Response> {
    let path = req.uri().path().to_string();
    let query = parse_query(req.uri().query());
    // 🔴 `&Request` 不能带过 `await`：`axum::body::Body` 是 `Send` 但不是 `Sync`，
    // 于是 `&Request<Body>` 不是 `Send`，整个 handler 的 future 就不是 `Send`。
    // 所以 Range 要在 await 之前取成 owned 的 `String`。
    let range = req
        .headers()
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    drop(req);
    match path.as_str() {
        "/api/cover" => Some(cover_proxy(state, &query).await),
        "/api/audio" => Some(audio_proxy(state, &query, &range).await),
        "/api/app/version" => Some(app_version(state)),
        "/api/update/download"
        | "/api/update/download/status"
        | "/api/update/patch"
        | "/api/update/patch/status" => Some(update_external_only()),
        "/api/listen/total" => listen_total(&query),
        _ => None,
    }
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

fn query_str<'a>(query: &'a Map<String, Value>, key: &str) -> &'a str {
    query.get(key).and_then(Value::as_str).unwrap_or("")
}

/// 更新下载一族：Electron 时代就停用了，恒定 410。
fn update_external_only() -> Response {
    send_json(
        json!({
            "ok": false,
            "externalOnly": true,
            "error": "UPDATE_EXTERNAL_ONLY",
            "message": "Mineradio 已停用客户端本地下载与快速补丁，请使用外部下载页面。",
        }),
        StatusCode::GONE,
    )
}

/// `/api/app/version`：包信息 + 更新配置折叠成一条应答。
///
/// 折叠逻辑在 [`mineradio_core::app_info::app_version_body`]（18 条回放钉着），
/// 这里只补两样宿主数据：启动时读好的 `package.json` 与当前环境变量快照。
fn app_version(state: &AppState) -> Response {
    send_json(
        app_version_body(&state.app_package, &env_snapshot()),
        StatusCode::OK,
    )
}

/// `app_version_body` 会读到的环境变量。
///
/// 只收这些键：整个 `std::env::vars()` 不适合塞进 JSON（含无关变量，也可能带上敏感值）。
const APP_INFO_ENV_KEYS: [&str; 10] = [
    "MINERADIO_VERSION",
    "MINERADIO_UPDATE_REPOSITORY",
    "GITHUB_REPOSITORY",
    "MINERADIO_UPDATE_OWNER",
    "MINERADIO_UPDATE_REPO",
    "MINERADIO_UPDATE_MANIFEST",
    "MINERADIO_UPDATE_MANIFEST_URL",
    "MINERADIO_UPDATE_MANIFEST_FILE",
    "MINERADIO_UPDATE_MIRRORS",
    "MINERADIO_UPDATE_MIRROR",
];

/// 环境变量快照。缺失的键**不插**（JS 里是 `undefined`，与空串的语义不同）。
fn env_snapshot() -> Value {
    let mut map = Map::new();
    for key in APP_INFO_ENV_KEYS {
        if let Ok(value) = std::env::var(key) {
            map.insert(key.to_string(), Value::String(value));
        }
    }
    Value::Object(map)
}

/// `/api/listen/total`：只有网易云有这条数据，其余平台直接说"不支持"。
///
/// 网易云那条要登录态与上游调用，还没搬 → `None`（回 501）。
fn listen_total(query: &Map<String, Value>) -> Option<Response> {
    let raw = query.get("provider").cloned().unwrap_or(Value::Null);
    // `url.searchParams.get('provider') || 'netease'`：缺参数时 `get` 给 null，走缺省值。
    let raw = if mineradio_core::js::js_truthy(&raw) {
        raw
    } else {
        Value::String("netease".to_string())
    };
    let provider = normalize_listen_report_provider(&raw);
    if provider == "netease" {
        return None;
    }
    Some(send_json(
        json!({
            "provider": provider,
            "supported": false,
            "accountDurationSync": "unsupported",
        }),
        StatusCode::OK,
    ))
}

/// `/api/cover`：带 CORS 头的封面代理（`canvas` 提像素要跨域许可）。
async fn cover_proxy(state: &AppState, query: &Map<String, Value>) -> Response {
    let cover_url = query_str(query, "url");
    if !is_valid_cover_url(cover_url) {
        let mut res = (StatusCode::BAD_REQUEST, INVALID_COVER_URL_BODY).into_response();
        res.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        return res;
    }

    let request = HttpRequest::get()
        .header("User-Agent", DESKTOP_CHROME_UA)
        .header("Referer", "https://music.163.com/");
    let Some(client) = state.http.as_deref() else {
        return (StatusCode::BAD_GATEWAY, "").into_response();
    };
    let upstream = match client.request_bytes(cover_url, &request).await {
        Ok(raw) => raw,
        Err(err) => {
            state.log(
                Level::Warn,
                "cover-proxy-failed",
                Fields::new().str("error", err.message()),
            );
            return (StatusCode::INTERNAL_SERVER_ERROR, "").into_response();
        }
    };

    // 先把头和状态取出来，再交出去 body —— `upstream` 是整体 move 不进去的。
    let outgoing = cover_response_headers(
        upstream.header("content-type").unwrap_or(""),
        upstream.header("content-length"),
    );
    let status = status_of(upstream.status);
    let mut res = (status, upstream.body).into_response();
    let headers = res.headers_mut();
    for (name, value) in outgoing {
        if let (Ok(name), Ok(value)) = (
            axum::http::HeaderName::try_from(name.as_str()),
            HeaderValue::try_from(value.as_str().unwrap_or_default()),
        ) {
            headers.insert(name, value);
        }
    }
    res
}

/// `/api/audio`：支持 Range 的音频代理。
///
/// 🔴 汽水的加密音频（URL 带 `#auth=`）本该走本地解密再吐 buffer；解密器还没搬，
/// 所以这里**直接按普通音频转发**。表现为汽水的高音质源可能放不出来（上游拿到的是
/// 密文），但不会静默出错 —— 前端会拿到一个解不开的流。已记录在 REWRITE-PLAN 的缺口清单。
async fn audio_proxy(state: &AppState, query: &Map<String, Value>, range: &str) -> Response {
    let audio_url = query_str(query, "url");
    if audio_url.is_empty() {
        return (StatusCode::BAD_REQUEST, MISSING_AUDIO_URL_BODY).into_response();
    }
    let mut request =
        HttpRequest::get().timeout(std::time::Duration::from_millis(AUDIO_UPSTREAM_TIMEOUT_MS));
    if let Some(headers) = audio_proxy_headers(audio_url, range, DESKTOP_CHROME_UA).as_object() {
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str().unwrap_or_default());
        }
    }

    let Some(client) = state.http.as_deref() else {
        return empty_with_no_store(StatusCode::BAD_GATEWAY);
    };
    let upstream = match client.request_bytes(audio_url, &request).await {
        Ok(raw) => raw,
        Err(err) => {
            state.log(
                Level::Warn,
                "audio-proxy-failed",
                Fields::new().str("error", err.message()),
            );
            // JS：`AbortError` → 504，其余 → 502；两者都带 `Cache-Control: no-store`。
            let status = match err {
                mineradio_http::HttpError::Timeout => StatusCode::GATEWAY_TIMEOUT,
                _ => StatusCode::BAD_GATEWAY,
            };
            return empty_with_no_store(status);
        }
    };

    let outgoing = audio_upstream_headers(
        audio_url,
        upstream.header("content-type"),
        upstream.header("content-length"),
        upstream.header("content-range"),
    );
    let status = status_of(upstream.status);
    let mut res = (status, upstream.body).into_response();
    let headers = res.headers_mut();
    for (name, value) in outgoing {
        if let (Ok(name), Ok(value)) = (
            axum::http::HeaderName::try_from(name.as_str()),
            HeaderValue::try_from(value.as_str().unwrap_or_default()),
        ) {
            headers.insert(name, value);
        }
    }
    res
}

/// 上游状态码 → axum 的 [`StatusCode`]。非法值一律按 502（上游坏了）。
fn status_of(status: u16) -> StatusCode {
    StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY)
}

/// 空体 + `Cache-Control: no-store`：音频代理失败时的固定形状。
fn empty_with_no_store(status: StatusCode) -> Response {
    let mut res = (status, "").into_response();
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// 建一个带默认超时的 HTTP 客户端。服务启动时建一次，所有 handler 共用
/// （`HttpClient` 内部按超时值缓存 `reqwest::Client`，复用才有意义）。
pub(crate) fn new_http_client() -> Option<HttpClient> {
    HttpClient::new().ok()
}
