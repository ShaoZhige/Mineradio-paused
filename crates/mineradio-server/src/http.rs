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
/// 口子与历史：
/// - `script-src` 已经**不含** `'unsafe-inline'`（2027-01-02）：`index.html` 的 300+
///   内联 `on*` 属性全部改写成 `data-on-*` 属性，由 `js/legacy/inline-actions.js`
///   的 document 级委托分发器接管（解析器支持的表达式子集见该文件头注释）；
///   三个覆盖层页面（desktop-lyrics / music-widget / wpe-burn）的内联 `<script>`
///   同步外置到 `js/overlays/*.js`。守卫在 `scripts/check-inline-actions.mjs`：
///   任何内联事件属性回流、或 `data-on-*` 值解析器不支持，CI 直接红。
///   它挡不住内联注入，但仍挡住外部脚本源、任意 `connect-src`、`object-src`、
///   被内嵌与表单外发。
/// - `style-src` 仍要 `'unsafe-inline'`：`index.html` 还有 `style=` 属性与
///   `<style>` 块，迁移是独立的一批工作，此处未收紧。
/// - 本地曲库的封面 / 音频 / 节拍分析走独立的回环媒体服务（`127.0.0.1:47840..47847`，
///   见 `src-tauri/src/p3/files.rs` 的 `LOOPBACK_PORT_START` / `LOOPBACK_PORT_COUNT`），
///   与页面不是同源（端口不同），所以 `img-src` / `media-src` / `connect-src` 里必须逐个
///   列出；两张 `mineradio-wallpaper.*` 是 WPE 预览与媒体（Tauri 自定义协议在 WebView2
///   下映射成 `http://mineradio-wallpaper.<kind>/`）。
/// - `img-src` 额外按端口通配放行 `http://127.0.0.1:*`：WPE「捕获渲染」的抓帧进程
///   （`crates/mineradio-native/src/wpe_capture/mod.rs`）每次绑定 `127.0.0.1:0` 拿一个
///   随机端口，往 `<img id="wallpaper-engine-capture-image">` 提供 MJPEG 流
///   （`features/wallpaper/visuals.js` 写 `captureImage.src = result.captureStreamUrl`）。
///   端口每次会话都不同，无法逐个枚举；只放回环地址且只在 `img-src` 开这个口子，
///   外网 / 内网 http 图片仍受平台白名单约束。
// 各平台 http 封面 / 头像 CDN。https 已由 `https:` 整段放行，这里只补 http 形态；
// 不做裸 `http:` 全放行（否则任意第三方追踪像素/内网探测图片都能发请求）。
// CSP 的 `*.example.com` 不匹配裸域 `example.com`，所以裸域与通配成对列出。
const PLATFORM_HTTP_IMG_ORIGINS: &str = concat!(
    "http://music.126.net http://*.music.126.net ",
    "http://qlogo.cn http://*.qlogo.cn http://gtimg.cn http://*.gtimg.cn ",
    "http://kugou.com http://*.kugou.com http://kugou.net http://*.kugou.net ",
    "http://douyinpic.com http://*.douyinpic.com http://byteimg.com http://*.byteimg.com ",
    "http://qishui.com http://*.qishui.com ",
    "http://mzstatic.com http://*.mzstatic.com ",
    "http://scdn.co http://*.scdn.co http://spotifycdn.com http://*.spotifycdn.com ",
);

/// 各平台 http 音频流 / MV CDN（音乐流 CDN 大量用 http 防盗链，如酷狗 webfs.*、网易 m*.music.126.net、
/// QQ *.stream.qqmusic.qq.com）。同理按平台给域名白名单，不开全量 `http:`。
const PLATFORM_HTTP_MEDIA_ORIGINS: &str = concat!(
    "http://music.126.net http://*.music.126.net http://126.net http://*.126.net ",
    "http://qqmusic.qq.com http://*.qqmusic.qq.com ",
    "http://kugou.com http://*.kugou.com http://kugou.net http://*.kugou.net ",
    "http://douyinvod.com http://*.douyinvod.com http://douyin.com http://*.douyin.com ",
    "http://qishui.com http://*.qishui.com ",
    "http://mzstatic.com http://*.mzstatic.com http://itunes.apple.com http://*.itunes.apple.com ",
    "http://scdn.co http://*.scdn.co http://spotifycdn.com http://*.spotifycdn.com ",
);

// CSP 外部资源口径（按「指令 × 平台 × 资源类型」矩阵维护，勿开粗放全量口子）：
// - 图片 https 全放行（图片不执行脚本），http 只放上面 5 大平台 + Apple/Spotify 的已知 CDN 域；
//   音频同理。CSP 的 `*.example.com` 不匹配裸域，所以成对写。
// - script-src 放行 `https://cdn.jsdelivr.net`：AI 深度波纹动态 import transformers.js、
//   手势识别 loadScriptOnce mediapipe 都从 jsdelivr 拉；`'wasm-unsafe-eval'` 只放行
//   WebAssembly 编译（onnxruntime / mediapipe 必需），不等于放行 JS eval。内联脚本仍全禁。
// - connect-src 除同源 /api、本地回环端口与 Tauri IPC（`http://ipc.localhost`）外，只额外放行
//   AI 模型下载链路：jsdelivr（wasm/data 文件）与 HuggingFace（模型权重，302 跳 *.hf.co CDN）。
// - img-src 的 `http://127.0.0.1:*` 端口通配是给 WPE 捕获渲染 worker 的随机回环端口（见上），
//   只放 img，不放 media / connect / 其它主机。
pub(crate) fn content_security_policy(port: u16) -> String {
    format!(
        "default-src 'self'; \
         script-src 'self' https://cdn.jsdelivr.net 'wasm-unsafe-eval'; \
         style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: blob: https: {PLATFORM_HTTP_IMG_ORIGINS}\
         http://127.0.0.1:47840 http://127.0.0.1:47841 http://127.0.0.1:47842 http://127.0.0.1:47843 \
         http://127.0.0.1:47844 http://127.0.0.1:47845 http://127.0.0.1:47846 http://127.0.0.1:47847 \
         http://127.0.0.1:* \
         http://mineradio-wallpaper.preview http://mineradio-wallpaper.media mineradio-wallpaper:; \
         media-src 'self' blob: https: {PLATFORM_HTTP_MEDIA_ORIGINS}\
         http://127.0.0.1:47840 http://127.0.0.1:47841 http://127.0.0.1:47842 http://127.0.0.1:47843 \
         http://127.0.0.1:47844 http://127.0.0.1:47845 http://127.0.0.1:47846 http://127.0.0.1:47847 \
         http://mineradio-wallpaper.media mineradio-wallpaper:; \
         connect-src 'self' blob: http://ipc.localhost \
         https://cdn.jsdelivr.net https://huggingface.co https://*.huggingface.co https://hf.co https://*.hf.co \
         http://127.0.0.1:47840 http://127.0.0.1:47841 http://127.0.0.1:47842 http://127.0.0.1:47843 \
         http://127.0.0.1:47844 http://127.0.0.1:47845 http://127.0.0.1:47846 http://127.0.0.1:47847; \
         font-src 'self' data:; \
         worker-src 'self' blob: https://cdn.jsdelivr.net; \
         frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; \
         report-uri http://127.0.0.1:{port}/internal/csp-report"
    )
}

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

/// CSP 违规上报接收端（方案 04 §3.5）。
///
/// 免 token：`report-uri` 请求由浏览器自动发，带不了 `x-mineradio-token` 头。
/// Host/Origin/Sec-Fetch-Site 的 guard 仍然生效；伪造报告只能污染日志（不执行、
/// 不落任何状态），字段全部脱敏 + 截断后落盘，值得为可观测性接受这个口子。
pub(crate) async fn internal_csp_report(State(state): State<AppState>, req: Request) -> Response {
    // 上限 4 KiB：一份 csp-report 的 original-policy 可能很长，但 4 KiB 足够字段用。
    let body = axum::body::to_bytes(req.into_body(), 4 * 1024).await;
    let report: serde_json::Value = match body {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        Err(_) => serde_json::Value::Null,
    };
    let entry = report.get("csp-report").cloned().unwrap_or_default();
    let truncated = |value: &serde_json::Value| -> Option<String> {
        value.as_str().map(|raw| raw.chars().take(256).collect())
    };
    let fields = Fields::new()
        .str(
            "directive",
            entry
                .get("effective-directive")
                .or_else(|| entry.get("violated-directive"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown"),
        )
        .opt_str(
            "blockedUri",
            truncated(&entry.get("blocked-uri").cloned().unwrap_or_default()).as_deref(),
        )
        // document-uri 只记 path：query 里可能有 token/歌单 id，没有分析价值。
        .str(
            "documentUri",
            entry
                .get("document-uri")
                .and_then(|v| v.as_str())
                .map(|raw| raw.split('?').next().unwrap_or(raw))
                .unwrap_or("unknown"),
        )
        .opt_str(
            "sourceFile",
            truncated(&entry.get("source-file").cloned().unwrap_or_default()).as_deref(),
        )
        .str(
            "sample",
            entry
                .get("script-sample")
                .and_then(|v| v.as_str())
                .map(|s| s.chars().take(120).collect::<String>())
                .unwrap_or_default(),
        );
    state.log(Level::Info, "csp-violation", fields);
    StatusCode::NO_CONTENT.into_response()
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

    if req.uri().path().starts_with("/internal/") && req.uri().path() != "/internal/csp-report" {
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

    // `/api` 的非幂等请求（POST/PUT/DELETE/PATCH）要求会话头。GET/HEAD 不校验：
    // `/api/audio`、`/api/cover` 是 `<audio>`/`<img>` 的 src，浏览器元素请求带不了
    // 自定义头；读路径已有 Host/Origin/Sec-Fetch-Site 三层挡外面。写路径必须证明
    // 请求来自注入了 token 的自家页面（shim 注入 `window.__MINERADIO_SESSION__`，
    // 前端 `apiJson` 统一带头）——同机其它进程/网页猜到端口也写不进任何状态。
    let method = req.method();
    let method_write = method != axum::http::Method::GET
        && method != axum::http::Method::HEAD
        && method != axum::http::Method::OPTIONS;
    if method_write && req.uri().path().starts_with("/api") {
        let session_ok = req
            .headers()
            .get("x-mineradio-session")
            .and_then(|v| v.to_str().ok())
            .map(|got| constant_time_eq(got.as_bytes(), state.token.as_bytes()))
            .unwrap_or(false);
        if !session_ok {
            state.log(
                Level::Warn,
                "guard-rejected",
                Fields::new()
                    .str("reason", "bad-session")
                    .str("path", &path),
            );
            return (StatusCode::FORBIDDEN, "bad session").into_response();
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
        // CSP 里的 report-uri 必须是绝对 URL，端口运行时才知道，所以不能放进静态常量，
        // 在这里按实例端口拼上（guard 前面已判过 is_html）。
        let csp = content_security_policy(port);
        headers
            .entry(header::CONTENT_SECURITY_POLICY)
            .or_insert_with(|| HeaderValue::from_str(&csp).expect("CSP 常量应为合法 ASCII 头值"));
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
