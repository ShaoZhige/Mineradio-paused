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
//! 3. **Range 正则只认 `bytes=a-b` 两种都空也算**：JS 把 `bytes=-500`（尾 500 字节）
//!    当成 `start=0, end=500`，这是它的**已知 bug**（违反 RFC 7233 的 suffix-range 语义）。
//!    本移植**按 RFC 修好**：`bytes=-N` 取末尾 N 字节，`bytes=-0` 与空体回 416。
//!    这是与 JS 的一处**有意偏差**，`audio_proxy_recorded.rs` 对这几条用例单独断言修正值。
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
    // suffix-range：`bytes=-N` 取末尾 N 字节（RFC 7233 §2.1）。JS 把它当
    // `start=0, end=N`，这里按规范修正；`bytes=-0` 不可满足，回 416。
    if start_raw.is_none() && end_raw.is_some() {
        let suffix = end_raw.unwrap_or(0);
        if suffix <= 0 || total_i <= 0 {
            return json!({
                "status": 416,
                "start": Value::Null,
                "end": Value::Null,
                "headers": {
                    "Content-Range": format!("bytes */{total}"),
                },
            });
        }
        start = (total_i - suffix).max(0);
        end = total_i - 1;
    }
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

/// 汽水解密音频缓存的上限：JS 的 `QISHUI_AUDIO_DECRYPT_CACHE_MAX_BYTES = 96 * 1024 * 1024`。
pub const QISHUI_AUDIO_DECRYPT_CACHE_MAX_BYTES: usize = 96 * 1024 * 1024;

/// 缓存里的一条：buffer 用 `Arc` 共享，命中时不用把几十 MB 再拷一遍。
#[derive(Debug, Clone)]
pub struct CachedDecryptedAudio {
    pub buffer: std::sync::Arc<Vec<u8>>,
    pub content_type: String,
}

/// 一条链上的缓存槽。`payload` 为 `None` 表示槽位已回收、等待复用。
struct CacheSlot {
    key: String,
    payload: Option<CachedDecryptedAudio>,
    prev: Option<usize>,
    next: Option<usize>,
}

/// `qishuiAudioDecryptCache`：按 (cleanUrl, auth) 的 sha1 存解密结果，超 96 MB 按 at 淘汰。
///
/// 生产路径的 `now` 来自 `Date.now()`，单调递增，因此「淘汰最小 at」等价于 LRU：
/// 命中 / 覆盖都把条目移到队尾，淘汰从队头取。内部用 `HashMap + 侵入式双向链表`
/// 实现 O(1) 命中刷新、插入与淘汰（旧实现每次淘汰都全表扫描并 clone key）。
pub struct QishuiAudioDecryptCache {
    entries: std::collections::HashMap<String, usize>,
    slots: Vec<CacheSlot>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
    bytes: usize,
    max_bytes: usize,
}

impl Default for QishuiAudioDecryptCache {
    fn default() -> Self {
        Self {
            entries: std::collections::HashMap::new(),
            slots: Vec::new(),
            free: Vec::new(),
            head: None,
            tail: None,
            bytes: 0,
            max_bytes: QISHUI_AUDIO_DECRYPT_CACHE_MAX_BYTES,
        }
    }
}

impl QishuiAudioDecryptCache {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            ..Self::default()
        }
    }

    fn unlink(&mut self, index: usize) {
        let (prev, next) = {
            let slot = &mut self.slots[index];
            (slot.prev.take(), slot.next.take())
        };
        match prev {
            Some(prev) => self.slots[prev].next = next,
            None => self.head = next,
        }
        match next {
            Some(next) => self.slots[next].prev = prev,
            None => self.tail = prev,
        }
    }

    fn push_back(&mut self, index: usize) {
        self.slots[index].prev = self.tail;
        self.slots[index].next = None;
        match self.tail {
            Some(tail) => self.slots[tail].next = Some(index),
            None => self.head = Some(index),
        }
        self.tail = Some(index);
    }

    fn move_to_back(&mut self, index: usize) {
        if self.tail == Some(index) {
            return;
        }
        self.unlink(index);
        self.push_back(index);
    }

    fn place_slot(&mut self, index: usize, key: String, payload: CachedDecryptedAudio) {
        let slot = CacheSlot {
            key,
            payload: Some(payload),
            prev: None,
            next: None,
        };
        if index == self.slots.len() {
            self.slots.push(slot);
        } else {
            self.slots[index] = slot;
        }
    }

    /// 命中时刷新 `at`（JS 的 `cached.at = Date.now()`），淘汰按最旧 at。
    pub fn get(&mut self, key: &str, now: u64) -> Option<CachedDecryptedAudio> {
        // `now` 只影响 at 排序；在单调时钟下等价于 LRU 队尾，因此不再单独存 at。
        let _ = now;
        let &index = self.entries.get(key)?;
        self.move_to_back(index);
        self.slots[index].payload.clone()
    }

    pub fn insert(&mut self, key: String, payload: CachedDecryptedAudio, now: u64) {
        let _ = now;
        let new_len = payload.buffer.len();
        if let Some(&index) = self.entries.get(&key) {
            // 覆盖同 key：先扣掉旧 payload 的占用，再记新的；并刷新到队尾。
            let old_len = self.slots[index]
                .payload
                .as_ref()
                .map_or(0, |old| old.buffer.len());
            self.slots[index].payload = Some(payload);
            self.bytes = self.bytes.saturating_sub(old_len).saturating_add(new_len);
            self.move_to_back(index);
        } else {
            let index = match self.free.pop() {
                Some(index) => index,
                None => {
                    self.slots.push(CacheSlot {
                        key: String::new(),
                        payload: None,
                        prev: None,
                        next: None,
                    });
                    self.slots.len() - 1
                }
            };
            self.place_slot(index, key.clone(), payload);
            self.entries.insert(key, index);
            self.bytes += new_len;
            self.push_back(index);
        }
        while self.bytes > self.max_bytes && self.entries.len() > 1 {
            let Some(index) = self.head else {
                break;
            };
            let old_len = self.slots[index]
                .payload
                .as_ref()
                .map_or(0, |old| old.buffer.len());
            let old_key = std::mem::take(&mut self.slots[index].key);
            self.entries.remove(&old_key);
            self.unlink(index);
            self.slots[index].payload = None;
            self.free.push(index);
            self.bytes = self.bytes.saturating_sub(old_len);
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// `qishuiAudioAuthFromUrl`：拆出 `#auth=` 前的 cleanUrl 与（percent-decode 过的）auth。
///
/// 没有 `#auth=` 返回 `None`（JS 返回 `{ cleanUrl, auth: '' }`，调用方据此回退普通代理）。
pub fn split_qishui_auth_url(audio_url: &str) -> Option<(String, String)> {
    let index = audio_url.find("#auth=")?;
    let clean = audio_url[..index].to_string();
    let raw = &audio_url[index + 6..];
    let auth = percent_decode_uri_component(raw).unwrap_or_else(|| raw.to_string());
    Some((clean, auth))
}

/// `decodeURIComponent`：只解 `%XX`，**不**把 `+` 当空格（`decodeURIComponent` 与
/// `decodeURI` 都不转 `+`）。非法序列返回 `None`，调用方按原串兜底。
fn percent_decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex_digit(bytes.get(index + 1).copied()?)?;
            let low = hex_digit(bytes.get(index + 2).copied()?)?;
            out.push(high * 16 + low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `qishuiAudioCacheKey`：sha1(cleanUrl + '\n' + auth) 的十六进制。
pub fn qishui_audio_cache_key(clean_url: &str, auth: &str) -> String {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(clean_url.as_bytes());
    hasher.update(b"\n");
    hasher.update(auth.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// `decrypted.contentType`：`.flac` → audio/flac，其余 → audio/mp4。
pub fn decrypted_audio_content_type(extension: &str) -> &'static str {
    if extension == ".flac" {
        "audio/flac"
    } else {
        "audio/mp4"
    }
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
    fn qishui_auth_fragment_is_split_and_decoded() {
        let (clean, auth) = split_qishui_auth_url("https://x/a.mp4#auth=abc%2Fdef").unwrap();
        assert_eq!(clean, "https://x/a.mp4");
        assert_eq!(auth, "abc/def");
        // decodeURIComponent 不把 + 当空格
        assert_eq!(
            split_qishui_auth_url("https://x/a.mp4#auth=a+b").unwrap().1,
            "a+b"
        );
        // 非法序列按原串兜底
        assert_eq!(
            split_qishui_auth_url("https://x/a.mp4#auth=%zz").unwrap().1,
            "%zz"
        );
        assert!(split_qishui_auth_url("https://x/a.mp4").is_none());
        assert!(has_qishui_auth_fragment("https://x/a.mp4#auth="));
    }

    #[test]
    fn qishui_audio_cache_key_is_sha1_of_clean_and_auth() {
        assert_eq!(
            qishui_audio_cache_key("https://x/a.mp4", "abc"),
            "4eeb7d400662e8cb0ecba6411df81c51bfd6a3df"
        );
    }

    #[test]
    fn qishui_cache_refreshes_and_reports_size() {
        let mut cache = QishuiAudioDecryptCache::new();
        let payload = CachedDecryptedAudio {
            buffer: std::sync::Arc::new(vec![0u8; 10]),
            content_type: "audio/mp4".into(),
        };
        cache.insert("k".into(), payload, 1);
        assert!(cache.get("k", 5).is_some());
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), 10);
        assert!(cache.get("missing", 5).is_none());
    }

    fn cached_audio(len: usize, fill: u8) -> CachedDecryptedAudio {
        CachedDecryptedAudio {
            buffer: std::sync::Arc::new(vec![fill; len]),
            content_type: "audio/mp4".into(),
        }
    }

    #[test]
    fn qishui_cache_overwrite_replaces_bytes_accounting() {
        let mut cache = QishuiAudioDecryptCache::new();
        cache.insert("k".into(), cached_audio(80, 1), 1);
        assert_eq!(cache.bytes(), 80);
        // 旧实现会把旧 payload 的长度也累加进去（80 + 30 = 110），覆盖后 bytes 虚高。
        cache.insert("k".into(), cached_audio(30, 2), 2);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), 30);
        let hit = cache.get("k", 3).expect("覆盖后的条目应命中");
        assert_eq!(hit.buffer.len(), 30);
        assert_eq!(hit.buffer[0], 2);
        assert_eq!(cache.bytes(), 30);
    }

    #[test]
    fn qishui_cache_evicts_oldest_insertions_when_over_limit() {
        let mut cache = QishuiAudioDecryptCache::with_max_bytes(100);
        cache.insert("a".into(), cached_audio(40, 1), 1);
        cache.insert("b".into(), cached_audio(40, 2), 2);
        assert_eq!(cache.bytes(), 80);
        cache.insert("c".into(), cached_audio(40, 3), 3);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.bytes(), 80);
        assert!(cache.get("a", 4).is_none(), "最旧的 a 应被淘汰");
        assert!(cache.get("b", 4).is_some());
        assert!(cache.get("c", 4).is_some());
    }

    #[test]
    fn qishui_cache_get_refreshes_recency() {
        let mut cache = QishuiAudioDecryptCache::with_max_bytes(100);
        cache.insert("a".into(), cached_audio(40, 1), 1);
        cache.insert("b".into(), cached_audio(40, 2), 2);
        // a 被访问后比 b 新；再插入 c 应淘汰 b。
        assert!(cache.get("a", 10).is_some());
        cache.insert("c".into(), cached_audio(40, 3), 11);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.bytes(), 80);
        assert!(cache.get("b", 12).is_none(), "b 才是被刷新后的最旧项");
        assert!(cache.get("a", 12).is_some());
        assert!(cache.get("c", 12).is_some());
    }

    #[test]
    fn qishui_cache_overwrite_moves_entry_to_back_before_eviction() {
        let mut cache = QishuiAudioDecryptCache::with_max_bytes(100);
        cache.insert("a".into(), cached_audio(30, 1), 1);
        cache.insert("b".into(), cached_audio(30, 2), 2);
        // 覆盖 a 使其成为最新，淘汰时先出 b。
        cache.insert("a".into(), cached_audio(30, 3), 3);
        cache.insert("c".into(), cached_audio(50, 4), 4);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.bytes(), 80);
        assert!(cache.get("b", 5).is_none());
        let a = cache.get("a", 5).expect("a 应保留");
        assert_eq!(a.buffer[0], 3);
        assert!(cache.get("c", 5).is_some());
    }

    #[test]
    fn qishui_cache_keeps_single_oversized_entry_and_evicts_until_fit() {
        let mut cache = QishuiAudioDecryptCache::with_max_bytes(100);
        // len == 1 时不淘汰，即使单条超过上限。
        cache.insert("big".into(), cached_audio(150, 1), 1);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), 150);
        // 插入第二条后必须淘汰最旧的 big，直到回到上限内。
        cache.insert("small".into(), cached_audio(10, 2), 2);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), 10);
        assert!(cache.get("big", 3).is_none());
        assert!(cache.get("small", 3).is_some());

        // 多条连续超限：逐条从队头淘汰到 bytes <= max。
        let mut cache = QishuiAudioDecryptCache::with_max_bytes(100);
        cache.insert("a".into(), cached_audio(60, 1), 1);
        cache.insert("b".into(), cached_audio(60, 2), 2);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), 60);
        cache.insert("c".into(), cached_audio(60, 3), 3);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), 60);
        assert!(cache.get("c", 4).is_some());
        cache.insert("d".into(), cached_audio(10, 4), 4);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.bytes(), 70);
        assert!(cache.get("c", 5).is_some());
        assert!(cache.get("d", 5).is_some());
    }

    #[test]
    fn qishui_cache_overwrite_with_oversized_payload_counts_new_only() {
        let mut cache = QishuiAudioDecryptCache::with_max_bytes(100);
        cache.insert("k".into(), cached_audio(40, 1), 1);
        cache.insert("k".into(), cached_audio(150, 2), 2);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), 150);
        let hit = cache.get("k", 3).expect("单条超限仍保留");
        assert_eq!(hit.buffer.len(), 150);
    }

    #[test]
    fn decrypted_content_type_follows_extension() {
        assert_eq!(decrypted_audio_content_type(".flac"), "audio/flac");
        assert_eq!(decrypted_audio_content_type(".m4a"), "audio/mp4");
    }

    #[test]
    fn suffix_range_follows_rfc_7233() {
        //  是“末尾 N 字节”，不是 0..N（JS 的 bug）。
        let tail = audio_range_plan(1000, "bytes=-500", "audio/mp4");
        assert_eq!(tail["status"], json!(206));
        assert_eq!(tail["start"], json!(500));
        assert_eq!(tail["end"], json!(999));
        assert_eq!(tail["headers"]["Content-Length"], json!(500));
        assert_eq!(
            tail["headers"]["Content-Range"],
            json!("bytes 500-999/1000")
        );
        // 后缀超过总长 → 整段
        let whole = audio_range_plan(100, "bytes=-500", "audio/mp4");
        assert_eq!(whole["start"], json!(0));
        assert_eq!(whole["end"], json!(99));
        // 后缀 0 与空体 → 416
        assert_eq!(audio_range_plan(100, "bytes=-0", "x")["status"], json!(416));
        assert_eq!(audio_range_plan(0, "bytes=-1", "x")["status"], json!(416));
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
