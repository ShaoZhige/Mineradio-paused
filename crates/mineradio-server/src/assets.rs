//! 静态资源托管（`public/` 与 `/favicon.ico`）：条件请求、ETag、304、404。
//!
//! 语义逐条对齐 `server/static-assets.js`；没有用 `tower-http` 的 `ServeDir`（ETag 格式
//! 与 MIME 取法都和 Electron 版不同），而是直接调 `mineradio_core::static_assets`。

use std::io;
use std::path::{Path, PathBuf};

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use tokio::io::AsyncReadExt;

use mineradio_core::static_assets;

use super::AppState;

/// 静态资源：条件请求 + ETag + 304。
///
/// 语义逐条对齐 `server/static-assets.js`：弱 ETag（size + 毫秒 mtime）、
/// `Cache-Control: no-cache`（"用之前必须验证"，不是"不要缓存"）、未命中时 404 + `Not Found`。
pub(crate) async fn static_handler(State(state): State<AppState>, req: Request) -> Response {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return (StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed").into_response();
    }

    let url_path = req.uri().path();
    let target = if url_path == "/favicon.ico" {
        match &state.favicon {
            Some(path) => path.clone(),
            None => return not_found(),
        }
    } else {
        // `resolve` 只做路径拼接与穿越拦截，是否真实存在由下面的 stat 判定。
        let Some(path) = static_assets::resolve(&state.public_dir, url_path) else {
            return not_found();
        };
        path
    };

    serve_file(&target, req.method() == Method::HEAD, req.headers()).await
}

pub(crate) fn not_found() -> Response {
    let mut res = (StatusCode::NOT_FOUND, "Not Found").into_response();
    // 与 JS 一致：404 也带 no-cache，免得代理把"暂时没有"缓存成"永远没有"。
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

async fn serve_file(
    file_path: &Path,
    head_only: bool,
    headers: &axum::http::HeaderMap,
) -> Response {
    // `tokio::fs` 的每次调用自己会进阻塞池，只做 stat/open/按块 read 这类小步；
    // 内容不再一次性读进 Vec（旧实现最大要整读 ~19 MB 的字体/词表）。
    let stat = tokio::fs::metadata(file_path).await.ok();

    let Some(stat) = stat.filter(|s| s.is_file()) else {
        return not_found();
    };

    // 用整数算毫秒，不走浮点：`as_secs_f64() * 1000.0` 在"刚好是整毫秒"的时刻可能算成
    // x-ε，floor 之后差 1，就会凭空换掉 ETag（表现是有一次多余的 200，之后自愈）。
    // `subsec_millis()` 本身就是截断，与 JS 的 Math.floor 同义。
    let mtime_ms = stat
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs() * 1000 + u64::from(d.subsec_millis())) as f64)
        .unwrap_or(0.0);
    let etag = static_assets::etag_for(stat.len(), mtime_ms);

    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok());
    if static_assets::etag_matches(if_none_match, &etag) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        let h = res.headers_mut();
        h.insert(header::ETAG, HeaderValue::from_str(&etag).unwrap());
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        return res;
    }

    // HEAD 不开文件、不产生 body；GET 打开文件后按 256 KiB 一块流式写出。
    let body = if head_only {
        Body::empty()
    } else {
        match tokio::fs::File::open(file_path).await {
            Ok(file) => file_body(file, stat.len()),
            Err(_) => return not_found(),
        }
    };

    let mut res = Response::new(body);
    *res.status_mut() = StatusCode::OK;
    let h = res.headers_mut();
    // 必须按**解析后的文件名**取类型，不能按 URL：`/` 对应的实体是 `index.html`，
    // 按 URL 取会得到 "text/plain"（原实现同样是 `path.extname(filePath)`）。
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(static_assets::mime_for_path(&file_path.to_string_lossy())),
    );
    // HEAD 的 Content-Length 必须报实体长度，不能是 0。
    h.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&stat.len().to_string()).unwrap(),
    );
    h.insert(header::ETAG, HeaderValue::from_str(&etag).unwrap());
    if let Ok(system_time) = stat.modified() {
        if let Ok(value) = HeaderValue::from_str(&httpdate(system_time)) {
            h.insert(header::LAST_MODIFIED, value);
        }
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

/// 把已打开的文件包装成 `Body`：每次最多读 `CHUNK` 字节，读完一块即释放，
/// 峰值内存是常数级，而不是旧实现的「整个文件进 Vec」。
///
/// 流在读完 `len` 字节后主动结束（`stat.len()` 与 `Content-Length` 对齐）；
/// 读到 0 字节（文件被截短）也结束；读错误作为流错误交给 hyper 终止响应。
fn file_body(file: tokio::fs::File, len: u64) -> Body {
    // `tokio::fs::File::read` 每块都要走一次阻塞池派发（`File` 未开 `BufReader` 时
    // 一次 read = 一次 spawn_blocking）。64 KiB 块在 19 MiB 文件上要 304 次派发，
    // 实测比整读还慢 ~2x；256 KiB 把派发次数降到 76 次，峰值内存仍只有 256 KiB/请求
    // （旧实现是 19 MiB/请求），在「内存常数级」与「延迟」之间取这个折中。
    const CHUNK: u64 = 256 * 1024;
    let state = if len == 0 { None } else { Some((file, len)) };
    Body::from_stream(stream::unfold(state, |state| async move {
        let (mut file, remaining) = state?;
        let mut buf = vec![0u8; remaining.min(CHUNK) as usize];
        match file.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                let remaining = remaining.saturating_sub(n as u64);
                let next = if remaining == 0 {
                    None
                } else {
                    Some((file, remaining))
                };
                Some((Ok::<Bytes, io::Error>(Bytes::from(buf)), next))
            }
            Err(err) => Some((Err(err), None)),
        }
    }))
}

/// `Date.prototype.toUTCString()` 的等价格式（IMF-fixdate）。
///
/// 自己拼而不额外引 `httpdate` 依赖：这里只有一处用法，格式固定。
pub(crate) fn httpdate(t: std::time::SystemTime) -> String {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);

    // 民用历反算（Howard Hinnant 的 civil_from_days）
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };

    const WD: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MO: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        WD[days.rem_euclid(7) as usize],
        d,
        MO[(mo - 1) as usize],
        y,
        h,
        m,
        s
    )
}

/// 给调用方的默认静态目录：仓库里的 `public/`。
pub fn default_public_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("public")
}
