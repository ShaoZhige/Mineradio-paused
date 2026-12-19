//! 媒体转发：封面 `/api/cover`、音频 `/api/audio` 及其解密缓存与 Range 处理。

use super::common::*;
use crate::AppState;
use axum::http::header;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Response;
use mineradio_core::audio_proxy::audio_proxy_headers;
use mineradio_core::audio_proxy::audio_range_plan;
use mineradio_core::audio_proxy::audio_upstream_headers;
use mineradio_core::audio_proxy::cover_response_headers;
use mineradio_core::audio_proxy::decrypted_audio_content_type;
use mineradio_core::audio_proxy::is_valid_cover_url;
use mineradio_core::audio_proxy::qishui_audio_cache_key;
use mineradio_core::audio_proxy::split_qishui_auth_url;
use mineradio_core::audio_proxy::CachedDecryptedAudio;
use mineradio_core::audio_proxy::INVALID_COVER_URL_BODY;
use mineradio_core::audio_proxy::MISSING_AUDIO_URL_BODY;
use mineradio_http::ua::DESKTOP_CHROME_UA;
use mineradio_http::HttpClient;
use mineradio_http::Request as HttpRequest;
use mineradio_log::Fields;
use mineradio_log::Level;
use serde_json::Map;
use serde_json::Value;

/// 音频转发给上游的超时（`fetchWithTimeout(audioUrl, …, 9000)`）。
pub(super) const AUDIO_UPSTREAM_TIMEOUT_MS: u64 = 9_000;

/// `/api/podcast/dj-beatmap` 的单次分析预算。
///
/// JS 侧这里没有显式超时（`fetch` 默认无限等），但一条 2 小时的播客要取 100 MB 再整段
/// 解码，几分钟是常态。给 5 分钟：短到能拦住挂死的上游，长到不会误杀真实分析。
pub(super) const DJ_BEATMAP_TIMEOUT_MS: u64 = 300_000;

/// `dj_pipeline::AudioIo` 的 reqwest 实现。
///
/// 与 JS 的差别只有一处：JS 用 `resp.body.getReader()` 流式喂解码器，这里
/// [`HttpClient::request_bytes`] 会把整份音频一次性读进内存，再按 64 KiB 切成「块」交给
/// 编排层（`decode.chunks` 这个调试字段因此与 Node 的流块数同量级）。
/// 一首 2 小时 128 kbps 的播客约 115 MB —— 与 `/api/audio` 那条整段缓冲同一笔账，
/// 流式改造留到 P4 的音频链路专项。
pub(super) struct ReqwestAudioIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl ReqwestAudioIo<'_> {
    fn request(&self, user_agent: Option<&str>, range: Option<&str>) -> HttpRequest {
        let mut request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(DJ_BEATMAP_TIMEOUT_MS))
            .header(
                "User-Agent",
                user_agent.unwrap_or(mineradio_core::dj_pipeline::DEFAULT_UA),
            )
            // JS 两条取流分支都恒带这个 Referer，缺了网易云的 CDN 会回 403。
            .header("Referer", "https://music.163.com/");
        if let Some(value) = range {
            request = request.header("Range", value);
        }
        request
    }
}

impl mineradio_core::dj_pipeline::AudioIo for ReqwestAudioIo<'_> {
    async fn head_content_length(&self, url: &str, user_agent: Option<&str>) -> Option<f64> {
        // HEAD 失败 / 没这个头 / 不是数字，全都退成 `None` —— 编排层静默回落到整段分析。
        let request = self.request(user_agent, None).method("HEAD");
        let raw = self.client.request_bytes(url, &request).await.ok()?;
        raw.header("content-length")
            .and_then(|value| value.trim().parse::<f64>().ok())
            .filter(|value| value.is_finite() && *value > 0.0)
    }

    async fn fetch(
        &self,
        url: &str,
        user_agent: Option<&str>,
        range: Option<&str>,
    ) -> Result<mineradio_core::dj_pipeline::FetchedAudio, String> {
        let request = self.request(user_agent, range);
        let raw = self
            .client
            .request_bytes(url, &request)
            .await
            .map_err(|error| error.message())?;
        let body = raw.body;
        let chunks = body
            .chunks(64 * 1024)
            .map(|chunk| chunk.to_vec())
            .collect::<Vec<_>>();
        Ok(mineradio_core::dj_pipeline::FetchedAudio {
            status: raw.status,
            // JS 判的是 `resp.body` 存不存在：只有 204 / 205 这类「规范上不许带体」的
            // 响应才没有流。200 + 0 字节仍然算有体（走完 while 循环就结束）。
            has_body: !matches!(raw.status, 204 | 205),
            chunks,
        })
    }
}

/// `/api/cover`：带 CORS 头的封面代理（`canvas` 提像素要跨域许可）。
pub(super) async fn cover_proxy(state: &AppState, query: &Map<String, Value>) -> Response {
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
    let upstream = match client.request_stream(cover_url, &request).await {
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

    // 先把头和状态取出来，再交出去 body —— `upstream` 拆开用，stream 是 move 的。
    let outgoing = cover_response_headers(
        upstream.header("content-type").unwrap_or(""),
        upstream.header("content-length"),
    );
    let status = status_of(upstream.status);
    let mut res = Response::new(axum::body::Body::from_stream(upstream.stream));
    *res.status_mut() = status;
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
/// 汽水的加密音频（URL 带 `#auth=`）走本地解密：按 `(cleanUrl, auth)` 查 96 MB 缓存，
/// 未命中就取密文、`qishui_decrypt::decrypt` 后按 buffer 出（Range 在 buffer 上切）。
/// 解密链路任何一步失败都回 502/504 —— 与 JS 的路由 catch 一致，不退回普通转发。
pub(super) async fn audio_proxy(
    state: &AppState,
    query: &Map<String, Value>,
    range: &str,
) -> Response {
    let audio_url = query_str(query, "url");
    if audio_url.is_empty() {
        return (StatusCode::BAD_REQUEST, MISSING_AUDIO_URL_BODY).into_response();
    }
    let Some(client) = state.http.as_deref() else {
        return empty_with_no_store(StatusCode::BAD_GATEWAY);
    };

    if let Some((clean_url, auth)) = split_qishui_auth_url(audio_url) {
        if !auth.is_empty() {
            match decrypted_audio_payload(state, client, &clean_url, &auth).await {
                Ok(payload) => return send_audio_buffer(payload, range),
                Err(status) => return empty_with_no_store(status),
            }
        }
    }

    let mut request =
        HttpRequest::get().timeout(std::time::Duration::from_millis(AUDIO_UPSTREAM_TIMEOUT_MS));
    if let Some(headers) = audio_proxy_headers(audio_url, range, DESKTOP_CHROME_UA).as_object() {
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str().unwrap_or_default());
        }
    }

    let upstream = match client.request_stream(audio_url, &request).await {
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
    let mut res = Response::new(axum::body::Body::from_stream(upstream.stream));
    *res.status_mut() = status;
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

/// 汽水解密音频：先查缓存，未命中取密文 + 解密 + 写回缓存。失败映射成 502/504。
pub(super) async fn decrypted_audio_payload(
    state: &AppState,
    client: &mineradio_http::HttpClient,
    clean_url: &str,
    auth: &str,
) -> Result<CachedDecryptedAudio, StatusCode> {
    let key = qishui_audio_cache_key(clean_url, auth);
    if let Some(hit) = state
        .qishui_audio_cache
        .lock()
        .ok()
        .and_then(|mut cache| cache.get(&key, now_ms() as u64))
    {
        return Ok(hit);
    }

    let mut request =
        HttpRequest::get().timeout(std::time::Duration::from_millis(AUDIO_UPSTREAM_TIMEOUT_MS));
    if let Some(headers) = audio_proxy_headers(clean_url, "", DESKTOP_CHROME_UA).as_object() {
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str().unwrap_or_default());
        }
    }
    let upstream = client
        .request_bytes(clean_url, &request)
        .await
        .map_err(|err| {
            state.log(
                Level::Warn,
                "qishui-decrypt-fetch-failed",
                Fields::new().str("error", err.message()),
            );
            match err {
                mineradio_http::HttpError::Timeout => StatusCode::GATEWAY_TIMEOUT,
                _ => StatusCode::BAD_GATEWAY,
            }
        })?;
    // JS：`if (!up.ok) throw` —— 非 2xx 直接落路由 catch → 502。
    if !(200..300).contains(&upstream.status) {
        state.log(
            Level::Warn,
            "qishui-decrypt-fetch-failed",
            Fields::new().num("status", upstream.status as i64),
        );
        return Err(StatusCode::BAD_GATEWAY);
    }

    let decrypted = mineradio_core::qishui_decrypt::decrypt(
        &upstream.body,
        auth,
        mineradio_core::qishui_decrypt::TrackMedia::default(),
    )
    .map_err(|err| {
        state.log(
            Level::Warn,
            "qishui-decrypt-failed",
            Fields::new().str("error", err.message()),
        );
        StatusCode::BAD_GATEWAY
    })?;
    let payload = CachedDecryptedAudio {
        buffer: std::sync::Arc::new(decrypted.buffer),
        content_type: decrypted_audio_content_type(decrypted.extension).to_string(),
    };
    if let Ok(mut cache) = state.qishui_audio_cache.lock() {
        cache.insert(key, payload.clone(), now_ms() as u64);
    }
    Ok(payload)
}

/// `sendAudioBuffer`：按 [`audio_range_plan`] 切 buffer 并铺响应头（416 只有 Content-Range）。
pub(super) fn send_audio_buffer(payload: CachedDecryptedAudio, range: &str) -> Response {
    let total = payload.buffer.len();
    let plan = audio_range_plan(total, range, &payload.content_type);
    let status = StatusCode::from_u16(plan["status"].as_u64().unwrap_or(200) as u16)
        .unwrap_or(StatusCode::OK);
    let body = match (
        status.as_u16(),
        plan["start"].as_u64(),
        plan["end"].as_u64(),
    ) {
        (206, Some(start), Some(end)) if (end as usize) < total => {
            payload.buffer[start as usize..=end as usize].to_vec()
        }
        (200, _, _) => payload.buffer.as_ref().clone(),
        _ => Vec::new(),
    };
    let mut res = (status, body).into_response();
    if let Some(headers) = plan["headers"].as_object() {
        for (name, value) in headers {
            if let (Ok(name), Ok(value)) = (
                axum::http::HeaderName::try_from(name.as_str()),
                HeaderValue::try_from(value.as_str().unwrap_or_default()),
            ) {
                res.headers_mut().insert(name, value);
            }
        }
    }
    res
}
