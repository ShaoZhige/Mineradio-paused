//! `/api/audio` 与 `/api/cover` 的**转发语义**：请求头、Content-Type 推断、Range 切分。
//!
//! 这两条路由本身只是搬运字节，出错的地方全在细节里：
//!
//! 1. **Referer 是按域名猜的**，而且酷狗那档会**覆盖**前两档：先看 `qq.com` / `qpic.cn`，
//!    再看汽水那几个域，最后 `kugouAudioReferer` 若命中就整条换掉。顺序错了 QQ 与酷狗的
//!    音频会 403（两家都校验 Referer 白名单）。
//! 2. **Content-Type 先看 URL 后缀，再看上游**：上游给 `application/octet-stream` 时
//!    前端 `<audio>` 不肯播，所以 `.flac` / `.mp3` / `.m4a` / `.ogg` / `.wav` 一律按后缀定
//!    （注意 `.mp4` 与 `.m4a` 同归 `audio/mp4`）。
//! 3. **Range 正则只认 `bytes=a-b` 两种都空也算**：`bytes=-500`（尾 500 字节）在 JS 里
//!    被当成 `start=0, end=500` —— 那是它的**已知 bug**，但前端只用 `bytes=0-`，
//!    所以照抄比"修好"安全：修了会让两版对同一个请求回不同的字节区间。
//! 4. **`end >= total` 会被夹到 `total-1`，`start >= total` 才 416**：`bytes=0-`（end 空）
//!    走的是 `total-1`，不是越界。
//!
//! 真正的字节搬运（流式读写、客户端断开时取消上游）留在宿主的 axum 层。

use serde_json::{json, Map, Value};
use url::Url;

/// 默认 Referer：网易云。三家之外的音频 CDN（比如播客自己托管的）都拿它。
pub const DEFAULT_AUDIO_REFERER: &str = "https://music.163.com/";

/// `kugouAudioReferer(audioUrl)`：只有 `kugou.com` 域返回，其余空串。
pub fn kugou_audio_referer(audio_url: &str) -> &'static str {
    match host_of(audio_url) {
        Some(host) if host.contains("kugou.com") => "https://www.kugou.com/",
        _ => "",
    }
}

/// `new URL(x).hostname.toLowerCase()`；解不出来给 `None`（JS 那边是 `catch {}`）。
fn host_of(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    url.host_str().map(|host| host.to_ascii_lowercase())
}

/// `new URL(x).pathname.toLowerCase()`；解不出来给空串。
fn path_of(raw: &str) -> String {
    Url::parse(raw)
        .ok()
        .map(|url| url.path().to_ascii_lowercase())
        .unwrap_or_default()
}

/// `audioProxyHeadersFor(audioUrl, range)`。
///
/// 返回 `{ "User-Agent", "Referer"[, "Range"] }`，键序与赋值顺序一致
/// （`Referer` 可能被后两档覆盖，但位置不变 —— 前端不关心，可 `http-parity` 会在意）。
pub fn audio_proxy_headers(audio_url: &str, range: &str, user_agent: &str) -> Value {
    let mut referer = DEFAULT_AUDIO_REFERER;
    if let Some(host) = host_of(audio_url) {
        if host.contains("qq.com") || host.contains("qpic.cn") {
            referer = "https://y.qq.com/";
        }
        if host.contains("qishui.com") || host.contains("byteimg.com") || host.contains("douyin") {
            referer = "https://www.qishui.com/";
        }
        // 酷狗这档最后判，会覆盖前两档。
        let kugou = kugou_audio_referer(audio_url);
        if !kugou.is_empty() {
            referer = kugou;
        }
    }
    let mut out = Map::new();
    out.insert(
        "User-Agent".to_string(),
        Value::String(user_agent.to_string()),
    );
    out.insert("Referer".to_string(), Value::String(referer.to_string()));
    if !range.is_empty() {
        out.insert("Range".to_string(), Value::String(range.to_string()));
    }
    Value::Object(out)
}

/// `audioContentTypeForUrl(audioUrl, upstreamType)`。
pub fn audio_content_type_for_url(audio_url: &str, upstream_type: &str) -> String {
    let path = path_of(audio_url);
    if path.ends_with(".flac") {
        return "audio/flac".to_string();
    }
    if path.ends_with(".mp3") {
        return "audio/mpeg".to_string();
    }
    if path.ends_with(".m4a") || path.ends_with(".mp4") {
        return "audio/mp4".to_string();
    }
    if path.ends_with(".ogg") {
        return "audio/ogg".to_string();
    }
    if path.ends_with(".wav") {
        return "audio/wav".to_string();
    }
    if upstream_type.is_empty() {
        "audio/mpeg".to_string()
    } else {
        upstream_type.to_string()
    }
}

/// `sendAudioBuffer` 里"算区间 + 定头"的那一段（真正的 `end(buffer)` 留在宿主）。
///
/// 返回 `{ status, start, end, headers }`：
/// - `416` 时 `start`/`end` 为 `None`，头里只有 `Content-Range: bytes */<total>`
/// - `206` 时是闭区间 `[start, end]`，`Content-Length = end - start + 1`
/// - `200` 时 `start = 0`、`end = total - 1`，`Content-Length = total`
pub fn audio_range_plan(total: usize, range: &str, content_type: &str) -> Value {
    let total_i = total as i64;
    let Some((start_raw, end_raw)) = parse_byte_range(range) else {
        return json!({
            "status": 200,
            "start": 0,
            "end": total_i - 1,
            "headers": whole_headers(total, content_type),
        });
    };
    let mut start = start_raw.unwrap_or(0);
    let mut end = end_raw.unwrap_or(total_i - 1);
    if start < 0 {
        start = 0;
    }
    if end >= total_i {
        end = total_i - 1;
    }
    if start > end || start >= total_i {
        return json!({
            "status": 416,
            "start": Value::Null,
            "end": Value::Null,
            "headers": {
                "Content-Range": format!("bytes */{total}"),
            },
        });
    }
    json!({
        "status": 206,
        "start": start,
        "end": end,
        "headers": {
            "Content-Type": content_type_for_body(content_type),
            "Access-Control-Allow-Origin": "*",
            "Accept-Ranges": "bytes",
            "Content-Length": crate::js::num((end - start + 1) as f64),
            "Content-Range": format!("bytes {start}-{end}/{total}"),
        },
    })
}

/// 整段返回的头。
fn whole_headers(total: usize, content_type: &str) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert(
        "Content-Type".to_string(),
        Value::String(content_type_for_body(content_type)),
    );
    out.insert(
        "Access-Control-Allow-Origin".to_string(),
        Value::String("*".to_string()),
    );
    out.insert(
        "Accept-Ranges".to_string(),
        Value::String("bytes".to_string()),
    );
    out.insert("Content-Length".to_string(), crate::js::num(total as f64));
    out
}

/// `contentType || 'audio/mp4'` —— 注意 `sendAudioBuffer` 的兜底是 **mp4 不是 mpeg**。
fn content_type_for_body(content_type: &str) -> String {
    if content_type.is_empty() {
        "audio/mp4".to_string()
    } else {
        content_type.to_string()
    }
}

/// `^bytes=(\d*)-(\d*)$`（大小写不敏感）。返回 `(start, end)`，空串给 `None`。
///
/// 🔴 只认这一段：`bytes=0-100, 200-300`（多区间）与 `bytes=abc` 都落到"整段返回"，
/// 与 JS 的 `.exec()` 失败一致。
fn parse_byte_range(range: &str) -> Option<(Option<i64>, Option<i64>)> {
    let trimmed = range.trim();
    if !starts_with_ignore_ascii_case(trimmed.as_bytes(), b"bytes=") {
        return None;
    }
    let body = &trimmed[6..];
    let (left, right) = body.split_once('-')?;
    if !left.bytes().all(|b| b.is_ascii_digit()) || !right.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parse = |text: &str| -> Option<i64> {
        if text.is_empty() {
            None
        } else {
            // 超过 i64 的位数按饱和处理，后面的夹紧逻辑会把它压回 total-1。
            Some(text.parse::<i64>().unwrap_or(i64::MAX))
        }
    };
    Some((parse(left), parse(right)))
}

/// 大小写不敏感的前缀比较，按字节比（不切片，避免在多字节字符边界上 panic）。
fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

/// `/api/cover` 的入参校验：空串、非 `http(s)://` 一律非法。
///
/// 源码是 `!coverUrl || !/^https?:\/\//i.test(coverUrl)`。
pub fn is_valid_cover_url(url: &str) -> bool {
    if url.is_empty() {
        return false;
    }
    let bytes = url.as_bytes();
    starts_with_ignore_ascii_case(bytes, b"http://")
        || starts_with_ignore_ascii_case(bytes, b"https://")
}

/// `/api/cover` 的响应头。
///
/// 与音频不同，封面**允许**被 CDN 长缓存（`public, max-age=86400`），因为封面 URL
/// 带尺寸与版本参数、基本不变；少了这个头首页滚动会疯狂回源。
pub fn cover_response_headers(
    content_type: &str,
    content_length: Option<&str>,
) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert(
        "Content-Type".to_string(),
        Value::String(if content_type.is_empty() {
            "image/jpeg".to_string()
        } else {
            content_type.to_string()
        }),
    );
    out.insert(
        "Access-Control-Allow-Origin".to_string(),
        Value::String("*".to_string()),
    );
    out.insert(
        "Cross-Origin-Resource-Policy".to_string(),
        Value::String("cross-origin".to_string()),
    );
    out.insert(
        "Cache-Control".to_string(),
        Value::String("public, max-age=86400".to_string()),
    );
    if let Some(length) = content_length.filter(|value| !value.is_empty()) {
        out.insert(
            "Content-Length".to_string(),
            Value::String(length.to_string()),
        );
    }
    out
}

/// `/api/audio` 转发上游时的响应头（透传 `content-length` / `content-range`）。
pub fn audio_upstream_headers(
    audio_url: &str,
    upstream_type: Option<&str>,
    content_length: Option<&str>,
    content_range: Option<&str>,
) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert(
        "Content-Type".to_string(),
        Value::String(audio_content_type_for_url(
            audio_url,
            upstream_type.unwrap_or(""),
        )),
    );
    out.insert(
        "Access-Control-Allow-Origin".to_string(),
        Value::String("*".to_string()),
    );
    out.insert(
        "Accept-Ranges".to_string(),
        Value::String("bytes".to_string()),
    );
    out.insert(
        "Cache-Control".to_string(),
        Value::String("no-store".to_string()),
    );
    if let Some(length) = content_length.filter(|value| !value.is_empty()) {
        out.insert(
            "Content-Length".to_string(),
            Value::String(length.to_string()),
        );
    }
    if let Some(range) = content_range.filter(|value| !value.is_empty()) {
        out.insert(
            "Content-Range".to_string(),
            Value::String(range.to_string()),
        );
    }
    out
}

/// `/api/cover` 校验失败时的 400 体（源码就是这十四个字符）。
pub const INVALID_COVER_URL_BODY: &str = "Invalid cover url";

/// `/api/audio` 缺 `url` 时的 400 体。
pub const MISSING_AUDIO_URL_BODY: &str = "Missing url";

/// `audioUrl.includes('#auth=')`：汽水的加密音频走本地解密，不走代理。
pub fn has_qishui_auth_fragment(audio_url: &str) -> bool {
    audio_url.contains("#auth=")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn referer_follows_the_domain_whitelist() {
        let ua = "UA";
        let netease = audio_proxy_headers("https://m801.music.126.net/a.mp3", "", ua);
        assert_eq!(netease["Referer"], json!(DEFAULT_AUDIO_REFERER));
        assert!(netease.get("Range").is_none());

        let qq = audio_proxy_headers("https://isure.stream.qqmusic.qq.com/a.mp3", "", ua);
        assert_eq!(qq["Referer"], json!("https://y.qq.com/"));

        let qishui = audio_proxy_headers("https://v.douyin.com/a.mp3", "", ua);
        assert_eq!(qishui["Referer"], json!("https://www.qishui.com/"));

        // 酷狗最后判、覆盖前两档
        let kugou = audio_proxy_headers("https://track.kugou.com/a.mp3", "", ua);
        assert_eq!(kugou["Referer"], json!("https://www.kugou.com/"));
    }

    #[test]
    fn range_header_is_copied_only_when_present() {
        let with = audio_proxy_headers("https://x/a.mp3", "bytes=0-", "UA");
        assert_eq!(with["Range"], json!("bytes=0-"));
        let without = audio_proxy_headers("https://x/a.mp3", "", "UA");
        assert!(without.get("Range").is_none());
    }

    #[test]
    fn content_type_prefers_the_url_suffix() {
        assert_eq!(
            audio_content_type_for_url("https://x/a.FLAC?t=1", ""),
            "audio/flac"
        );
        assert_eq!(
            audio_content_type_for_url("https://x/a.mp3", "application/octet-stream"),
            "audio/mpeg"
        );
        assert_eq!(
            audio_content_type_for_url("https://x/a.m4a", ""),
            "audio/mp4"
        );
        assert_eq!(
            audio_content_type_for_url("https://x/a.mp4", ""),
            "audio/mp4"
        );
        assert_eq!(
            audio_content_type_for_url("https://x/a.ogg", ""),
            "audio/ogg"
        );
        assert_eq!(
            audio_content_type_for_url("https://x/a.wav", ""),
            "audio/wav"
        );
        // 后缀不认识就用上游的；上游也没有就 audio/mpeg
        assert_eq!(
            audio_content_type_for_url("https://x/a", "audio/aac"),
            "audio/aac"
        );
        assert_eq!(audio_content_type_for_url("https://x/a", ""), "audio/mpeg");
        // URL 解不出来 → pathname 空 → 走上游
        assert_eq!(
            audio_content_type_for_url("not a url", "audio/aac"),
            "audio/aac"
        );
    }

    #[test]
    fn range_plan_covers_the_four_branches() {
        let whole = audio_range_plan(100, "", "audio/mp4");
        assert_eq!(whole["status"], json!(200));
        assert_eq!(whole["headers"]["Content-Length"], json!(100));

        let partial = audio_range_plan(100, "bytes=10-19", "audio/mp4");
        assert_eq!(partial["status"], json!(206));
        assert_eq!(partial["start"], json!(10));
        assert_eq!(partial["end"], json!(19));
        assert_eq!(partial["headers"]["Content-Length"], json!(10));
        assert_eq!(
            partial["headers"]["Content-Range"],
            json!("bytes 10-19/100")
        );

        // `bytes=0-`：end 夹到 total-1
        let open = audio_range_plan(100, "bytes=0-", "audio/mp4");
        assert_eq!(open["end"], json!(99));

        // end 越界夹紧
        let clamp = audio_range_plan(100, "bytes=90-999", "audio/mp4");
        assert_eq!(clamp["end"], json!(99));

        // start >= total → 416
        let rejected = audio_range_plan(100, "bytes=100-", "audio/mp4");
        assert_eq!(rejected["status"], json!(416));
        assert_eq!(rejected["headers"]["Content-Range"], json!("bytes */100"));

        // 多区间不是这套逻辑的活 → 整段 200
        assert_eq!(
            audio_range_plan(100, "bytes=0-9, 20-29", "x")["status"],
            json!(200)
        );
        // 非法 → 整段 200
        assert_eq!(
            audio_range_plan(100, "bytes=abc", "x")["status"],
            json!(200)
        );
        // 大小写不敏感
        assert_eq!(
            audio_range_plan(100, "Bytes=0-9", "x")["status"],
            json!(206)
        );
    }

    #[test]
    fn cover_url_must_be_http_or_https() {
        assert!(is_valid_cover_url("https://p1.music.126.net/a.jpg"));
        assert!(is_valid_cover_url("HTTP://x/a.jpg"));
        assert!(is_valid_cover_url("Https://x/a.jpg"));
        assert!(!is_valid_cover_url(""));
        assert!(!is_valid_cover_url("ftp://x/a.jpg"));
        assert!(!is_valid_cover_url("//x/a.jpg"));
        assert!(!is_valid_cover_url("httpx//"));
        assert!(!is_valid_cover_url("http:/"));
    }

    #[test]
    fn qishui_auth_fragment_is_detected() {
        assert!(has_qishui_auth_fragment("https://x/a.mp3#auth=abc"));
        assert!(!has_qishui_auth_fragment("https://x/a.mp3"));
    }
}
