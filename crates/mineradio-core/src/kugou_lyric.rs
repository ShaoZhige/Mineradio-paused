//! 酷狗歌词：`/api/kugou/lyric`（两趟 krcs 请求）。
//!
//! 对应 `server/kugou-api.js` 的 `handleKugouLyric`。语义很小，但有两个坑：
//!
//! 1. **`duration` 是 `String(Math.max(0, Number(durationSec) || 0))`**：`Number('abc')`
//!    是 `NaN`、`NaN || 0` 是 `0`，所以垃圾输入也只会变成 `duration=0`。
//! 2. **歌词内容是"尽力 base64"**：先按 base64 解，解出来含 `[` 或 CJK 才算歌词，
//!    否则原文返回（上游有时直接给纯文本 LRC）。
//!
//! 没有搬 `kugouLyricCache`：只影响打几趟，不改返回体。

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use serde_json::{json, Map, Value};

use crate::js::{js_number, js_string, js_truthy};

/// `KUGOU_LYRIC_SEARCH`。
pub const KUGOU_LYRIC_SEARCH: &str = "https://krcs.kugou.com/search";
/// `KUGOU_LYRIC_DOWNLOAD`。
pub const KUGOU_LYRIC_DOWNLOAD: &str = "https://krcs.kugou.com/download";
/// `KUGOU_HEADERS`（两趟都只带这两个头）。
pub const KUGOU_HEADERS: &[(&str, &str)] = &[
    ("Referer", "https://www.kugou.com/"),
    (
        "User-Agent",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
    ),
];

/// 酷狗歌词的唯一出网入口（两趟都是 JSON，超时沿用 JS `requestJson` 的 12s）。
#[allow(async_fn_in_trait)]
pub trait KugouLyricIo {
    async fn request_json(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
        timeout_ms: f64,
    ) -> Result<Value, String>;
}

/// `decodeKugouLyricContent(content)`。
pub fn decode_lyric_content(content: &Value) -> String {
    let raw = js_string(content);
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    if let Ok(bytes) = BASE64.decode(raw) {
        if let Ok(decoded) = String::from_utf8(bytes) {
            let decoded = decoded.strip_prefix('\u{FEFF}').unwrap_or(&decoded);
            if !decoded.is_empty()
                && (decoded.contains('[')
                    || decoded
                        .chars()
                        .any(|c| ('\u{4e00}'..='\u{9fa5}').contains(&c)))
            {
                return decoded.to_string();
            }
        }
    }
    raw.to_string()
}

/// JS 的 `a || ''`：假值（null / 0 / false / 空串）一律变空串，真值才 `String()`。
fn or_empty_string(value: &Value) -> String {
    if js_truthy(value) {
        js_string(value)
    } else {
        String::new()
    }
}

/// JS `String(Math.max(0, Number(durationSec) || 0))`（只覆盖歌单里会出现的量级）。
pub fn duration_text(duration_sec: &Value) -> String {
    let parsed = js_number(duration_sec);
    let value = if js_truthy(&json!(parsed)) {
        parsed.max(0.0)
    } else {
        0.0
    };
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn build_url(base: &str, pairs: &[(&str, String)]) -> String {
    let mut url = url::Url::parse(base).expect("static krcs url");
    {
        let mut query = url.query_pairs_mut();
        for (key, value) in pairs {
            query.append_pair(key, value);
        }
    }
    url.to_string()
}

/// `handleKugouLyric(hash, albumAudioId, durationSec)`。
pub async fn handle_kugou_lyric<I: KugouLyricIo>(
    io: &I,
    hash: &str,
    album_audio_id: &str,
    duration_sec: &Value,
) -> Result<Value, String> {
    let file_hash = hash.trim().to_string();
    if file_hash.is_empty() {
        let mut body = Map::new();
        body.insert("provider".into(), Value::String("kugou".into()));
        body.insert("error".into(), Value::String("Missing Kugou hash".into()));
        body.insert("lyric".into(), Value::String(String::new()));
        return Ok(Value::Object(body));
    }

    let mut search_pairs = vec![
        ("ver", "1".to_string()),
        ("man", "yes".to_string()),
        ("client", "pc".to_string()),
        ("keyword", String::new()),
        ("duration", duration_text(duration_sec)),
        ("hash", file_hash.clone()),
    ];
    if js_truthy(&Value::String(album_audio_id.to_string())) {
        search_pairs.push(("album_audio_id", album_audio_id.to_string()));
    }
    let search_url = build_url(KUGOU_LYRIC_SEARCH, &search_pairs);
    let headers = KUGOU_HEADERS
        .iter()
        .map(|(name, value)| (*name, (*value).to_string()))
        .collect::<Vec<_>>();
    let search = io.request_json(&search_url, &headers, 12_000.0).await?;

    let candidate = search
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|list| list.first())
        .filter(|candidate| js_truthy(candidate.get("id").unwrap_or(&Value::Null)))
        .cloned();
    let Some(candidate) = candidate else {
        return Ok(json!({ "provider": "kugou", "hash": file_hash, "lyric": "", "trans": "" }));
    };

    let download_pairs = vec![
        ("ver", "1".to_string()),
        ("client", "pc".to_string()),
        ("id", js_string(candidate.get("id").unwrap_or(&Value::Null))),
        (
            "accesskey",
            or_empty_string(candidate.get("accesskey").unwrap_or(&Value::Null)),
        ),
        ("fmt", "lrc".to_string()),
        ("charset", "utf8".to_string()),
    ];
    let download_url = build_url(KUGOU_LYRIC_DOWNLOAD, &download_pairs);
    let payload = io.request_json(&download_url, &headers, 12_000.0).await?;
    let lyric = decode_lyric_content(payload.get("content").unwrap_or(&Value::Null));
    Ok(json!({ "provider": "kugou", "hash": file_hash, "lyric": lyric, "trans": "" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64_with_lrc_markers() {
        let raw = BASE64.encode("[00:01.00]hello");
        assert_eq!(decode_lyric_content(&Value::String(raw)), "[00:01.00]hello");
    }

    #[test]
    fn decodes_base64_with_cjk_without_brackets() {
        let raw = BASE64.encode("纯中文歌词");
        assert_eq!(decode_lyric_content(&Value::String(raw)), "纯中文歌词");
    }

    #[test]
    fn keeps_plain_and_non_lyric_base64_raw() {
        assert_eq!(
            decode_lyric_content(&Value::String("[00:01.00]plain".into())),
            "[00:01.00]plain"
        );
        let raw = BASE64.encode("abcdef");
        assert_eq!(decode_lyric_content(&Value::String(raw.clone())), raw);
        assert_eq!(decode_lyric_content(&Value::String("  ".into())), "");
    }

    #[test]
    fn duration_uses_js_number_semantics() {
        assert_eq!(duration_text(&Value::String("215".into())), "215");
        assert_eq!(duration_text(&Value::String("12.5".into())), "12.5");
        assert_eq!(duration_text(&Value::String("".into())), "0");
        assert_eq!(duration_text(&Value::String("abc".into())), "0");
        assert_eq!(duration_text(&Value::Null), "0");
    }
}
