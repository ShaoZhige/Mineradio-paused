//! `server/server.js` 的 **QQ 播放三条路由**：`/api/qq/song/url`、`/api/qq/lyric`、
//! `/api/qq/song/comments`。
//!
//! 与曲库那两条读接口不同，这里全都碰上游：vkey 取直链、歌词两路兜底、评论翻页。
//! 编排照 JS 逐行搬；**唯一新增的抽象是 `now_ms` / `random`** ——
//! `handleQQSongUrl` 用 `Math.random()` 编 guid、用 `Date.now()` 算探测预算，
//! 这两样不注入就没法回放（fixture 会漂）。
//!
//! ## 四个照直觉写必错的地方
//!
//! 1. **`sips` 为空才用默认线路**，不是「没探通就用默认」：`['https://ws.stream.qqmusic.qq.com/']`
//!    是候选列表本身；有 `sip` 但全是空串时 `.filter(Boolean)` 之后列表为空，
//!    探测循环一次都不跑，直接落降级返回体。
//! 2. **探测失败的分支把「状态码」拼进 `probeFailures`**：`403`、不是 `HTTP 403`；
//!    状态为 0 时用 `reason`（`timeout`/`network`），两者都空才是 `failed`。
//! 3. **`tried` 是全部候选 × 全部 mediaId 的笛卡尔积**，不只是命中的那个：
//!    `mediaMid` 与 `songmid` 不同时列表会翻倍，且顺序是先 mediaMid 那一组。
//! 4. **`qqCode` / `rawMessage` 在 `info` 为假值时整个键消失**（JS `undefined` 被
//!    `JSON.stringify` 丢掉），不是 `null`、也不是 `0`。
//!
//! 另外：`id` 在歌词接口里是**数字**（`normalizeQQSongId` 的结果），空时是 `''`；
//! 评论接口的 `id` 是**字符串**（`String(...)`）。

use serde_json::{Map, Value};

use crate::js::{js_number, js_string, js_truthy, num};
use crate::qq_common::{
    audio_probe_magic, classify_qq_restriction, decode_qq_lyric_text, map_qq_comment,
    normalize_qq_song_id, qq_cookie_object, qq_cookie_playback_key, qq_cookie_uin,
    qq_playback_member_hints,
};
use crate::qq_login::parse_json_text;

pub const QQ_MUSICU_URL: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";
pub const QQ_REFERER: &str = "https://y.qq.com/";
pub const LEGACY_LYRIC_URL: &str = "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg";
pub const COMMENTS_URL: &str = "https://c.y.qq.com/base/fcgi-bin/fcg_global_comment_h5.fcg";
pub const QQ_VKEY_REQUEST_TIMEOUT_MS: i64 = 6000;
pub const QQ_AUDIO_PROBE_TOTAL_MS: i64 = 6200;
pub const QQ_AUDIO_PROBE_ATTEMPT_MS: i64 = 2000;
pub const AUDIO_URL_PROBE_BYTES: usize = 8192;

/// `QQ_QUALITY_CANDIDATE_TEMPLATES` 的一行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqQualityTemplate {
    pub level: &'static str,
    pub prefix: &'static str,
    pub ext: &'static str,
    pub label: &'static str,
}

pub const QQ_QUALITY_TEMPLATES: [QqQualityTemplate; 5] = [
    QqQualityTemplate {
        level: "hires",
        prefix: "RS01",
        ext: ".flac",
        label: "Hi-Res FLAC",
    },
    QqQualityTemplate {
        level: "lossless",
        prefix: "F000",
        ext: ".flac",
        label: "无损 FLAC",
    },
    QqQualityTemplate {
        level: "exhigh",
        prefix: "M800",
        ext: ".mp3",
        label: "320k MP3",
    },
    QqQualityTemplate {
        level: "standard",
        prefix: "M500",
        ext: ".mp3",
        label: "128k MP3",
    },
    QqQualityTemplate {
        level: "aac",
        prefix: "C400",
        ext: ".m4a",
        label: "AAC/M4A",
    },
];

/// `normalizeQualityPreference`：只认这几个别名，其余一律 `hires`。
pub fn normalize_quality_preference(value: &str) -> &'static str {
    let raw = value.trim().to_lowercase();
    match raw.as_str() {
        "jymaster" | "master" | "studio" | "svip" => "jymaster",
        "hires" | "hi-res" | "highres" | "zhenyin" | "spatial" => "hires",
        "lossless" | "flac" | "sq" => "lossless",
        "exhigh" | "high" | "320" | "320k" | "hq" => "exhigh",
        "standard" | "normal" | "128" | "128k" | "std" => "standard",
        _ => "hires",
    }
}

/// `qualityCandidatesFrom`：从归一化档位那一行开始切到末尾；
/// 找不到（`jymaster` 没有对应模板）时 `start = 0`，也就是全部候选。
pub fn quality_candidates(target: &str) -> &'static [QqQualityTemplate] {
    let normalized = normalize_quality_preference(target);
    let start = QQ_QUALITY_TEMPLATES
        .iter()
        .position(|item| item.level == normalized)
        .unwrap_or(0);
    &QQ_QUALITY_TEMPLATES[start..]
}

/// 一次上游调用：`url + method + 有序 headers + 可选 body`。
///
/// headers 用 `Vec` 而不是 map：`Content-Length`、`Cookie` 的插入顺序在 JS 对象里
/// 是固定的，录制器把顺序也记进了 fixture。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QqHttpCall {
    pub url: String,
    pub method: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    /// 本次调用在 JS 里的 `timeoutMs`（缺省 10s，vkey 是 6s）。不进录制对比形状。
    pub timeout_ms: u64,
}

impl QqHttpCall {
    /// 录制器/Fixture 的比较形状：`{url, method, headers, body}`。
    pub fn to_record(&self) -> Value {
        let mut headers = Map::new();
        for (key, value) in &self.headers {
            headers.insert(key.clone(), Value::String(value.clone()));
        }
        let mut map = Map::new();
        map.insert("url".to_string(), Value::String(self.url.clone()));
        map.insert("method".to_string(), Value::String(self.method.to_string()));
        map.insert("headers".to_string(), Value::Object(headers));
        map.insert(
            "body".to_string(),
            match &self.body {
                Some(body) => Value::String(body.clone()),
                None => Value::Null,
            },
        );
        Value::Object(map)
    }
}

#[allow(async_fn_in_trait)]
pub trait QqPlaybackIo {
    /// 发一次请求并回原文。实现应把非 2xx 变成 `Err("HTTP <status>")`，
    /// 与 JS `requestText` 的抛错文本一致。
    async fn http(&self, call: &QqHttpCall) -> Result<String, String>;

    /// 探测直链是否真是音频，返回 `{ok, status, bytes, contentType, magic}`。
    /// 这个函数**不抛错**，异常也折进 `{ok:false, reason}`。
    async fn probe_audio(&self, url: &str, timeout_ms: i64) -> Value;

    /// `qqCookie` 原文（`.qq-cookie` 文件内容），空串表示未登录。
    fn cookie(&self) -> &str;

    fn now_ms(&self) -> i64;

    fn random(&self) -> f64;
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// JS 数字里的「整数」在 JSON 里不带小数点，这里转成同形的 `Value`。
fn num_value(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.0e15 {
        Value::from(value as i64)
    } else {
        num(value)
    }
}

fn stringify(payload: &Value) -> String {
    serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string())
}

fn ua() -> String {
    mineradio_http::ua::DESKTOP_CHROME_UA.to_string()
}

fn cookie_of(io: &impl QqPlaybackIo) -> String {
    io.cookie().to_string()
}

/// `qqMusicRequest` 的 headers：`Referer, User-Agent, Content-Type, Content-Length[, Cookie]`。
fn musicu_headers(cookie: &str, body: &str) -> Vec<(String, String)> {
    let mut headers = vec![
        ("Referer".to_string(), QQ_REFERER.to_string()),
        ("User-Agent".to_string(), ua()),
        (
            "Content-Type".to_string(),
            "application/json;charset=UTF-8".to_string(),
        ),
        ("Content-Length".to_string(), body.len().to_string()),
    ];
    if !cookie.is_empty() {
        headers.push(("Cookie".to_string(), cookie.to_string()));
    }
    headers
}

/// `qqGetJSON` 的 headers：`Referer[, User-Agent][, Cookie]`，Referer 可被覆盖。
fn get_headers(referer: &str, cookie: &str) -> Vec<(String, String)> {
    let mut headers = vec![
        ("Referer".to_string(), referer.to_string()),
        ("User-Agent".to_string(), ua()),
    ];
    if !cookie.is_empty() {
        headers.push(("Cookie".to_string(), cookie.to_string()));
    }
    headers
}

/// `URLSearchParams` 的编码：字母数字与 `*-._` 原样，空格转 `+`，其余百分号编码。
fn query_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn build_get(cookie: &str, url: &str, referer: &str, params: &[(&str, String)]) -> QqHttpCall {
    let query = params
        .iter()
        .map(|(key, value)| format!("{}={}", query_encode(key), query_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    QqHttpCall {
        url: format!("{url}?{query}"),
        method: "GET",
        headers: get_headers(referer, cookie),
        body: None,
        timeout_ms: 10_000,
    }
}

fn build_musicu(cookie: &str, payload: Value) -> QqHttpCall {
    let body = stringify(&payload);
    QqHttpCall {
        url: QQ_MUSICU_URL.to_string(),
        method: "POST",
        headers: musicu_headers(cookie, &body),
        body: Some(body),
        timeout_ms: 10_000,
    }
}

/// `probePlaybackAudioUrl` 的判定部分：`ok = 2xx && ≥512 字节 && 不像文本 && 有 magic`。
pub fn evaluate_audio_probe(status: i64, content_type: &str, sample: &[u8]) -> Value {
    let magic = audio_probe_magic(sample);
    let lower = content_type.to_lowercase();
    let looks_text = lower.contains("text/html")
        || lower.contains("application/json")
        || lower.contains("application/xml")
        || lower.contains("text/plain");
    let mut map = Map::new();
    map.insert(
        "ok".to_string(),
        Value::Bool(
            (status == 200 || status == 206)
                && sample.len() >= 512
                && !looks_text
                && !audio_probe_magic(sample).is_empty(),
        ),
    );
    map.insert("status".to_string(), Value::from(status));
    map.insert("bytes".to_string(), Value::from(sample.len()));
    map.insert(
        "contentType".to_string(),
        Value::String(content_type.to_string()),
    );
    map.insert("magic".to_string(), Value::String(magic.to_string()));
    Value::Object(map)
}

/// 候选文件：`{level, prefix, ext, label, mediaId, filename}`。
#[derive(Debug, Clone)]
pub struct QqFileCandidate {
    pub level: String,
    pub prefix: &'static str,
    pub ext: &'static str,
    pub label: &'static str,
    pub media_id: String,
    pub filename: String,
}

fn file_candidates(media_ids: &[String], requested: &str) -> Vec<QqFileCandidate> {
    let mut out = Vec::new();
    for media_id in media_ids {
        for template in quality_candidates(requested) {
            out.push(QqFileCandidate {
                level: template.level.to_string(),
                prefix: template.prefix,
                ext: template.ext,
                label: template.label,
                media_id: media_id.clone(),
                filename: format!("{}{}{}", template.prefix, media_id, template.ext),
            });
        }
    }
    out
}

/// `handleQQSongUrl(mid, mediaMid, qualityPreference, playbackHints)`。
pub async fn handle_qq_song_url<I: QqPlaybackIo>(
    io: &I,
    mid: &str,
    media_mid: &str,
    quality_preference: &str,
    playback_hints: &Value,
) -> Result<Value, String> {
    let songmid = mid.trim().to_string();
    if songmid.is_empty() {
        let mut map = Map::new();
        map.insert("provider".to_string(), Value::from("qq"));
        map.insert("url".to_string(), Value::from(""));
        map.insert("error".to_string(), Value::from("MISSING_MID"));
        map.insert("message".to_string(), Value::from("Missing QQ song mid"));
        return Ok(Value::Object(map));
    }

    let guid = format!("{:.0}", 10_000_000.0 + (io.random() * 90_000_000.0).floor());
    let cookie = cookie_of(io);
    let cookie_obj = qq_cookie_object(&Value::String(cookie.clone()));
    let uin = {
        let uin = qq_cookie_uin(&cookie_obj);
        if uin.is_empty() {
            "0".to_string()
        } else {
            uin
        }
    };
    let playback_key = qq_cookie_playback_key(&cookie_obj);
    let music_key = playback_key.clone();
    let file_media_mid = media_mid.trim().to_string();
    let requested_quality = normalize_quality_preference(quality_preference);
    let member_track_hint = qq_playback_member_hints(playback_hints);
    let has_playback_session = uin != "0" && !music_key.is_empty();

    let mut media_ids: Vec<String> = Vec::new();
    if !file_media_mid.is_empty() {
        media_ids.push(file_media_mid);
    }
    if !media_ids.iter().any(|item| item == &songmid) {
        media_ids.push(songmid.clone());
    }
    let candidates = file_candidates(&media_ids, requested_quality);
    let filenames: Vec<String> = candidates
        .iter()
        .map(|item| item.filename.clone())
        .collect();

    let mut param = Map::new();
    param.insert("guid".to_string(), Value::String(guid));
    param.insert(
        "songmid".to_string(),
        Value::Array(
            filenames
                .iter()
                .map(|_| Value::String(songmid.clone()))
                .collect(),
        ),
    );
    param.insert(
        "songtype".to_string(),
        Value::Array(filenames.iter().map(|_| Value::from(0)).collect()),
    );
    param.insert("uin".to_string(), Value::String(uin.clone()));
    param.insert("loginflag".to_string(), Value::from(1));
    param.insert("platform".to_string(), Value::from("20"));
    if !filenames.is_empty() {
        param.insert(
            "filename".to_string(),
            Value::Array(
                filenames
                    .iter()
                    .map(|item| Value::String(item.clone()))
                    .collect(),
            ),
        );
    }

    let mut comm = Map::new();
    comm.insert("uin".to_string(), Value::String(uin.clone()));
    comm.insert("format".to_string(), Value::from("json"));
    comm.insert(
        "ct".to_string(),
        Value::from(if music_key.is_empty() { 24 } else { 19 }),
    );
    comm.insert("cv".to_string(), Value::from(0));
    if !music_key.is_empty() {
        comm.insert("authst".to_string(), Value::String(music_key.clone()));
    }

    let payload = serde_json::json!({
        "comm": Value::Object(comm),
        "req_0": {
            "module": "vkey.GetVkeyServer",
            "method": "CgiGetVkey",
            "param": Value::Object(param),
        },
    });
    let mut call = build_musicu(&cookie, payload);
    call.timeout_ms = QQ_VKEY_REQUEST_TIMEOUT_MS as u64;
    let text = io.http(&call).await?;
    let json = parse_json_text(&text)?;
    let data = field(&json, "req_0").and_then(|item| field(item, "data"));
    let infos: Vec<Value> = data
        .and_then(|item| field(item, "midurlinfo"))
        .and_then(|item| item.as_array())
        .cloned()
        .unwrap_or_default();
    let purl_infos: Vec<Value> = infos
        .iter()
        .filter(|item| field(item, "purl").map(js_truthy).unwrap_or(false))
        .cloned()
        .collect();
    let sips: Vec<String> = data
        .and_then(|item| field(item, "sip"))
        .and_then(|item| item.as_array())
        .filter(|items| !items.is_empty())
        .map(|items| {
            items
                .iter()
                .filter(|item| js_truthy(item))
                .map(js_string)
                .collect()
        })
        .unwrap_or_else(|| vec!["https://ws.stream.qqmusic.qq.com/".to_string()]);

    let probe_deadline = io.now_ms() + QQ_AUDIO_PROBE_TOTAL_MS;
    let mut probe_failures: Vec<String> = Vec::new();
    let mut playable_info: Option<Value> = None;
    let mut playable_url = String::new();

    'outer: for candidate_info in &purl_infos {
        for sip in &sips {
            let remaining = probe_deadline - io.now_ms();
            if remaining < 300 {
                break 'outer;
            }
            let candidate_url = format!(
                "{}{}",
                sip,
                js_string(field(candidate_info, "purl").unwrap_or(&Value::Null))
            );
            let timeout = QQ_AUDIO_PROBE_ATTEMPT_MS.min(remaining);
            let probe = io.probe_audio(&candidate_url, timeout).await;
            if field(&probe, "ok").map(js_truthy).unwrap_or(false) {
                playable_info = Some(candidate_info.clone());
                playable_url = candidate_url;
                break 'outer;
            }
            let filename = js_string(field(candidate_info, "filename").unwrap_or(&Value::Null));
            let meta = candidates.iter().find(|item| item.filename == filename);
            let label = meta
                .map(|item| item.label.to_string())
                .filter(|item| !item.is_empty())
                .unwrap_or_else(|| {
                    if filename.is_empty() {
                        "unknown".to_string()
                    } else {
                        filename.clone()
                    }
                });
            let status = field(&probe, "status").map(js_number).unwrap_or(0.0);
            let reason = field(&probe, "reason").map(js_string).unwrap_or_default();
            let suffix = if status != 0.0 && status.is_finite() {
                format!("{:.0}", status)
            } else if !reason.is_empty() {
                reason
            } else {
                "failed".to_string()
            };
            probe_failures.push(format!("{label}:{suffix}"));
            if probe_failures.len() >= 12 {
                // JS 是 slice(0, 12) 之后再返回，但后续失败仍继续探测；这里只控制返回长度。
                probe_failures.truncate(12);
            }
        }
    }

    let info = playable_info
        .clone()
        .or_else(|| purl_infos.first().cloned())
        .or_else(|| infos.first().cloned());

    if !playable_url.is_empty() && playable_info.is_some() {
        let info = playable_info.unwrap_or(Value::Null);
        let filename = js_string(field(&info, "filename").unwrap_or(&Value::Null));
        let meta = candidates.iter().find(|item| item.filename == filename);
        let mut map = Map::new();
        map.insert("provider".to_string(), Value::from("qq"));
        map.insert("url".to_string(), Value::String(playable_url));
        map.insert("trial".to_string(), Value::Bool(false));
        map.insert("playable".to_string(), Value::Bool(true));
        map.insert("playbackReady".to_string(), Value::Bool(true));
        map.insert("loggedIn".to_string(), Value::Bool(has_playback_session));
        map.insert(
            "userId".to_string(),
            if has_playback_session {
                Value::String(uin.clone())
            } else {
                Value::from("")
            },
        );
        map.insert(
            "playbackKeyReady".to_string(),
            Value::Bool(uin != "0" && !playback_key.is_empty()),
        );
        map.insert("vipRequired".to_string(), Value::Bool(member_track_hint));
        map.insert(
            "level".to_string(),
            meta.map(|item| Value::String(item.level.clone()))
                .unwrap_or_else(|| {
                    if filename.is_empty() {
                        Value::from("")
                    } else {
                        Value::String(filename.clone())
                    }
                }),
        );
        map.insert(
            "quality".to_string(),
            meta.map(|item| Value::String(item.label.to_string()))
                .unwrap_or_else(|| {
                    if filename.is_empty() {
                        Value::from("")
                    } else {
                        Value::String(filename.clone())
                    }
                }),
        );
        map.insert("filename".to_string(), Value::String(filename));
        map.insert(
            "probeFailures".to_string(),
            Value::Array(
                probe_failures
                    .iter()
                    .take(12)
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        map.insert(
            "requestedQuality".to_string(),
            Value::from(requested_quality),
        );
        return Ok(Value::Object(map));
    }

    let info = info.unwrap_or(Value::Null);
    let session = serde_json::json!({
        "hasSession": uin != "0" && !music_key.is_empty(),
        "hasPlaybackKey": uin != "0" && !playback_key.is_empty(),
    });
    let restriction = classify_qq_restriction(&info, &session);
    let mut map = Map::new();
    map.insert("provider".to_string(), Value::from("qq"));
    map.insert("url".to_string(), Value::from(""));
    map.insert("playable".to_string(), Value::Bool(false));
    map.insert("error".to_string(), Value::from("QQ_URL_UNAVAILABLE"));
    map.insert("loggedIn".to_string(), Value::Bool(has_playback_session));
    map.insert(
        "playbackKeyReady".to_string(),
        Value::Bool(uin != "0" && !playback_key.is_empty()),
    );
    map.insert(
        "userId".to_string(),
        if has_playback_session {
            Value::String(uin.clone())
        } else {
            Value::from("")
        },
    );
    map.insert("vipRequired".to_string(), Value::Bool(member_track_hint));
    map.insert("restriction".to_string(), restriction.clone());
    map.insert(
        "reason".to_string(),
        field(&restriction, "category")
            .cloned()
            .unwrap_or(Value::from("")),
    );
    map.insert(
        "message".to_string(),
        field(&restriction, "message")
            .cloned()
            .unwrap_or(Value::from("")),
    );
    if js_truthy(&info) {
        let qq_code = field(&info, "result")
            .filter(|item| js_truthy(item))
            .or_else(|| field(&info, "code").filter(|item| js_truthy(item)))
            .or_else(|| field(&info, "errtype").filter(|item| js_truthy(item)));
        if let Some(code) = qq_code {
            map.insert("qqCode".to_string(), num_value(js_number(code)));
        }
        let raw_message = field(&info, "msg")
            .filter(|item| js_truthy(item))
            .or_else(|| field(&info, "tips").filter(|item| js_truthy(item)))
            .or_else(|| field(&info, "errmsg").filter(|item| js_truthy(item)))
            .map(js_string)
            .unwrap_or_default();
        if !raw_message.is_empty() {
            map.insert("rawMessage".to_string(), Value::String(raw_message));
        }
    }
    map.insert(
        "tried".to_string(),
        Value::Array(
            candidates
                .iter()
                .map(|item| Value::String(format!("{} · {}", item.label, item.filename)))
                .collect(),
        ),
    );
    map.insert(
        "probeFailures".to_string(),
        Value::Array(
            probe_failures
                .iter()
                .take(12)
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    );
    map.insert(
        "requestedQuality".to_string(),
        Value::from(requested_quality),
    );
    Ok(Value::Object(map))
}

/// `handleQQLyric(mid, id)`。
pub async fn handle_qq_lyric<I: QqPlaybackIo>(
    io: &I,
    mid: &str,
    id: &Value,
) -> Result<Value, String> {
    let song_mid = mid.trim().to_string();
    let song_id = normalize_qq_song_id(id);
    if song_mid.is_empty() && song_id == 0.0 {
        let mut map = Map::new();
        map.insert("provider".to_string(), Value::from("qq"));
        map.insert(
            "error".to_string(),
            Value::from("Missing QQ song mid or id"),
        );
        map.insert("lyric".to_string(), Value::from(""));
        return Ok(Value::Object(map));
    }

    let mut lyric_text = String::new();
    let mut trans_text = String::new();
    let mut qrc_text = String::new();
    let mut roma_text = String::new();
    let mut source = "qq-musicu".to_string();
    let cookie = cookie_of(io);

    let mut param = Map::new();
    if !song_mid.is_empty() {
        param.insert("songMID".to_string(), Value::String(song_mid.clone()));
    }
    if song_id != 0.0 {
        param.insert("songID".to_string(), num_value(song_id));
    }
    let payload = serde_json::json!({
        "comm": { "ct": 24, "cv": 0 },
        "lyric": {
            "module": "music.musichallSong.PlayLyricInfo",
            "method": "GetPlayLyricInfo",
            "param": Value::Object(param),
        },
    });
    let musicu_call = build_musicu(&cookie, payload);
    // `try { … } catch { console.warn }`：失败只吞掉，继续走旧接口。
    if let Ok(text) = io.http(&musicu_call).await {
        if let Ok(json) = parse_json_text(&text) {
            let data = field(&json, "lyric").and_then(|item| field(item, "data"));
            lyric_text = decode_qq_lyric_text(
                data.and_then(|item| field(item, "lyric"))
                    .unwrap_or(&Value::Null),
            );
            trans_text = decode_qq_lyric_text(
                data.and_then(|item| field(item, "trans"))
                    .unwrap_or(&Value::Null),
            );
            qrc_text = decode_qq_lyric_text(
                data.and_then(|item| field(item, "qrc"))
                    .unwrap_or(&Value::Null),
            );
            roma_text = decode_qq_lyric_text(
                data.and_then(|item| field(item, "roma"))
                    .unwrap_or(&Value::Null),
            );
        }
    }

    if lyric_text.is_empty() && !song_mid.is_empty() {
        let uin = {
            let uin = qq_cookie_uin(&qq_cookie_object(&Value::String(cookie.clone())));
            if uin.is_empty() {
                "0".to_string()
            } else {
                uin
            }
        };
        let call = build_get(
            &cookie,
            LEGACY_LYRIC_URL,
            "https://y.qq.com/portal/player.html",
            &[
                ("songmid", song_mid.clone()),
                ("songtype", "0".to_string()),
                ("format", "json".to_string()),
                ("nobase64", "1".to_string()),
                ("g_tk", "5381".to_string()),
                ("loginUin", uin),
                ("hostUin", "0".to_string()),
                ("inCharset", "utf8".to_string()),
                ("outCharset", "utf-8".to_string()),
                ("notice", "0".to_string()),
                ("platform", "yqq.json".to_string()),
                ("needNewCode", "0".to_string()),
            ],
        );
        // `try { … } catch { console.warn }`：同样只吞。
        if let Ok(text) = io.http(&call).await {
            if let Ok(body) = parse_json_text(&text) {
                lyric_text = decode_qq_lyric_text(field(&body, "lyric").unwrap_or(&Value::Null));
                let legacy_trans = decode_qq_lyric_text(
                    field(&body, "trans")
                        .filter(|item| js_truthy(item))
                        .or_else(|| field(&body, "tlyric"))
                        .unwrap_or(&Value::Null),
                );
                if !legacy_trans.is_empty() {
                    trans_text = legacy_trans;
                }
                source = "qq-legacy".to_string();
            }
        }
    }

    let mut map = Map::new();
    map.insert("provider".to_string(), Value::from("qq"));
    map.insert(
        "id".to_string(),
        if song_id == 0.0 {
            Value::from("")
        } else {
            num_value(song_id)
        },
    );
    map.insert("mid".to_string(), Value::String(song_mid));
    map.insert("lyric".to_string(), Value::String(lyric_text.clone()));
    map.insert("tlyric".to_string(), Value::String(trans_text));
    map.insert("yrc".to_string(), Value::from(""));
    map.insert("qrc".to_string(), Value::String(qrc_text));
    map.insert("roma".to_string(), Value::String(roma_text));
    map.insert(
        "source".to_string(),
        Value::String(if lyric_text.is_empty() {
            "qq-empty".to_string()
        } else {
            source
        }),
    );
    Ok(Value::Object(map))
}

fn strip_digits(value: &str) -> String {
    value.chars().filter(|item| item.is_ascii_digit()).collect()
}

/// `qqSongDetail(mid, { mid })` 只用来补 `qqId`，失败返回空串。
async fn qq_song_detail_id<I: QqPlaybackIo>(io: &I, mid: &str) -> Option<String> {
    let payload = serde_json::json!({
        "comm": { "ct": 24, "cv": 0 },
        "songinfo": {
            "module": "music.pf_song_detail_svr",
            "method": "get_song_detail_yqq",
            "param": { "song_mid": mid },
        },
    });
    let call = build_musicu(&cookie_of(io), payload);
    let text = io.http(&call).await.ok()?;
    let json = parse_json_text(&text).ok()?;
    let track = field(&json, "songinfo")
        .and_then(|item| field(item, "data"))
        .and_then(|item| field(item, "track_info"));
    let raw = track
        .and_then(|item| field(item, "id"))
        .filter(|item| js_truthy(item))
        .map(js_number)
        .unwrap_or(0.0);
    if raw == 0.0 {
        return None;
    }
    let id = strip_digits(&format!("{raw:.0}"));
    if id.is_empty() {
        None
    } else {
        Some(id)
    }
}

/// `handleQQSongComments(id, mid, limit, offset)`。
pub async fn handle_qq_song_comments<I: QqPlaybackIo>(
    io: &I,
    id: &str,
    mid: &str,
    limit: i64,
    offset: i64,
) -> Result<Value, String> {
    let mut topid = strip_digits(id);
    if topid.is_empty() && !mid.is_empty() {
        // `try { … } catch { console.warn }`：详情补 id 失败就当没有。
        if let Some(detail_id) = qq_song_detail_id(io, mid).await {
            topid = detail_id;
        }
    }
    if topid.is_empty() {
        let mut map = Map::new();
        map.insert("provider".to_string(), Value::from("qq"));
        map.insert("error".to_string(), Value::from("Missing QQ song id"));
        map.insert("comments".to_string(), Value::Array(vec![]));
        return Ok(Value::Object(map));
    }

    let page = ((offset as f64 / (limit.max(1) as f64)).floor()).max(0.0) as i64;
    let uin = {
        let uin = qq_cookie_uin(&qq_cookie_object(&Value::String(cookie_of(io))));
        if uin.is_empty() {
            "0".to_string()
        } else {
            uin
        }
    };
    let referer = format!(
        "https://y.qq.com/n/ryqq/songDetail/{}",
        if mid.is_empty() {
            topid.clone()
        } else {
            mid.to_string()
        }
    );
    let call = build_get(
        &cookie_of(io),
        COMMENTS_URL,
        &referer,
        &[
            ("g_tk", "5381".to_string()),
            ("loginUin", uin),
            ("hostUin", "0".to_string()),
            ("format", "json".to_string()),
            ("inCharset", "utf8".to_string()),
            ("outCharset", "utf-8".to_string()),
            ("notice", "0".to_string()),
            ("platform", "yqq.json".to_string()),
            ("needNewCode", "0".to_string()),
            ("cid", "205360772".to_string()),
            ("reqtype", "2".to_string()),
            ("biztype", "1".to_string()),
            ("topid", topid.clone()),
            ("cmd", "8".to_string()),
            ("needmusiccrit", "0".to_string()),
            ("pagenum", page.to_string()),
            ("pagesize", limit.max(1).to_string()),
        ],
    );
    let text = io.http(&call).await?;
    let body = parse_json_text(&text)?;

    let hot_list = field(&body, "hot_comment")
        .and_then(|item| field(item, "commentlist"))
        .and_then(|item| item.as_array())
        .cloned();
    let normal_list = field(&body, "comment")
        .and_then(|item| field(item, "commentlist"))
        .and_then(|item| item.as_array())
        .cloned();
    let hot = offset == 0
        && hot_list
            .as_ref()
            .map(|items| !items.is_empty())
            .unwrap_or(false);
    let raw = if hot {
        hot_list.unwrap_or_default()
    } else {
        normal_list.unwrap_or_default()
    };
    let comments: Vec<Value> = raw
        .iter()
        .map(map_qq_comment)
        .filter(|comment| field(comment, "content").map(js_truthy).unwrap_or(false))
        .collect();

    let total = {
        let picked = field(&body, "comment")
            .and_then(|item| field(item, "commenttotal"))
            .filter(|item| js_truthy(item))
            .or_else(|| field(&body, "comment").and_then(|item| field(item, "comment_total")));
        let parsed = picked.map(js_number).unwrap_or(0.0);
        if parsed.is_finite() && parsed != 0.0 {
            num_value(parsed)
        } else {
            Value::from(comments.len() as i64)
        }
    };

    let mut map = Map::new();
    map.insert("provider".to_string(), Value::from("qq"));
    map.insert("id".to_string(), Value::String(topid));
    map.insert("total".to_string(), total);
    map.insert("comments".to_string(), Value::Array(comments));
    map.insert("hot".to_string(), Value::Bool(hot));
    Ok(Value::Object(map))
}
