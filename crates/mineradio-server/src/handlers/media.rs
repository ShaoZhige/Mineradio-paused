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
/// `fetch` 走 [`HttpClient::request_stream`] 边收边切 64 KiB 块：不再先把整份音频读进
/// 一个 `Vec` 再复制成块数组（一首 2 小时 128 kbps 的播客约 115 MB，旧路径峰值约 2 倍）。
/// 输出仍是 `Vec<Vec<u8>>`（`dj_pipeline::FetchedAudio` 的形状），切块边界与
/// `.chunks(64 KiB)` 完全一致，`decode.chunks` 调试字段语义不变。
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
        use futures_util::StreamExt;
        const CHUNK: usize = 64 * 1024;

        let request = self.request(user_agent, range);
        let mut raw = self
            .client
            .request_stream(url, &request)
            .await
            .map_err(|error| error.message())?;
        // 单缓冲累积：`pending` 里只留不足一块的尾巴，凑满 64 KiB 就切出一块。
        // 上游一次给的 `Bytes` 若已 ≥ 一块，直接按块切走，不再经 `pending` 复制。
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        let mut pending: Vec<u8> = Vec::with_capacity(CHUNK + 8 * 1024);
        while let Some(item) = raw.stream.next().await {
            let bytes = item.map_err(|error| error.message())?;
            let mut slice: &[u8] = &bytes;
            while !slice.is_empty() {
                if pending.is_empty() && slice.len() >= CHUNK {
                    chunks.push(slice[..CHUNK].to_vec());
                    slice = &slice[CHUNK..];
                    continue;
                }
                let take = (CHUNK - pending.len()).min(slice.len());
                pending.extend_from_slice(&slice[..take]);
                slice = &slice[take..];
                if pending.len() == CHUNK {
                    chunks.push(std::mem::take(&mut pending));
                    pending.reserve(CHUNK + 8 * 1024);
                }
            }
        }
        if !pending.is_empty() {
            chunks.push(pending);
        }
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

/// `Bytes::from_owner` 的所有者适配：`Arc<Vec<u8>>` 自身没有 `AsRef<[u8]>`，
/// 这里借一层薄包装让响应体与缓存共享同一份解密字节（不复制）。
struct SharedAudioBytes(std::sync::Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedAudioBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// `sendAudioBuffer`：按 [`audio_range_plan`] 切 buffer 并铺响应头（416 只有 Content-Range）。
pub(super) fn send_audio_buffer(payload: CachedDecryptedAudio, range: &str) -> Response {
    let total = payload.buffer.len();
    let plan = audio_range_plan(total, range, &payload.content_type);
    let status = StatusCode::from_u16(plan["status"].as_u64().unwrap_or(200) as u16)
        .unwrap_or(StatusCode::OK);
    // 命中缓存时 `payload.buffer` 是 `Arc<Vec<u8>>`（最大 96 MB）：旧实现在 200 分支
    // `buffer.as_ref().clone()` 会把整段再复制一遍。`Bytes::from_owner` 直接接管
    // Arc 的共享所有权（零拷贝），206 分支再对同一份 `Bytes` 切区间。
    let body: axum::body::Bytes = match (
        status.as_u16(),
        plan["start"].as_u64(),
        plan["end"].as_u64(),
    ) {
        (206, Some(start), Some(end)) if (end as usize) < total => {
            axum::body::Bytes::from_owner(SharedAudioBytes(payload.buffer.clone()))
                .slice(start as usize..=end as usize)
        }
        (200, _, _) => axum::body::Bytes::from_owner(SharedAudioBytes(payload.buffer.clone())),
        _ => axum::body::Bytes::new(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    fn payload(bytes: &[u8]) -> CachedDecryptedAudio {
        CachedDecryptedAudio {
            buffer: std::sync::Arc::new(bytes.to_vec()),
            content_type: "audio/mpeg".to_string(),
        }
    }

    #[tokio::test]
    async fn send_audio_buffer_shares_cache_bytes_without_copying() {
        let data: Vec<u8> = (0..32u8).collect();

        // 200 整段：响应体与缓存 `Arc` 是同一块内存（零拷贝），头保持不变。
        let p = payload(&data);
        let arc = p.buffer.clone();
        let res = send_audio_buffer(p, "");
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "audio/mpeg");
        assert_eq!(res.headers()["accept-ranges"], "bytes");
        let chunk = res
            .into_body()
            .into_data_stream()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&chunk[..], &data[..]);
        assert_eq!(chunk.as_ptr(), arc.as_ptr());

        // 206：同一块内存上的切片（指针 = 缓存基址 + start）。
        let p = payload(&data);
        let arc = p.buffer.clone();
        let res = send_audio_buffer(p, "bytes=4-9");
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.headers()["content-range"], "bytes 4-9/32");
        let chunk = res
            .into_body()
            .into_data_stream()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&chunk[..], &data[4..=9]);
        assert_eq!(chunk.as_ptr() as usize, arc.as_ptr() as usize + 4);

        // 416：空 body + `bytes */total`。
        let res = send_audio_buffer(payload(&data), "bytes=100-200");
        assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(res.headers()["content-range"], "bytes */32");
        let rest = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(rest.is_empty());
    }
}
