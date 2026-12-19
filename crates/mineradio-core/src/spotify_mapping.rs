//! `server/spotify-api.js` 的纯逻辑层：配置归一化、URL 构造、错误映射、
//! 曲目 / 歌单 / 资料映射、库 URI 与歌词行组装。
//!
//! 编排层（`handleSpotify*`：网络请求、TTL 缓存、凭据文件读写、限流状态机）
//! 留宿主，与 `kugou-api` / `qishui-api` 的处理标准一致 —— 这里只做
//! 「入参 / 上游 JSON → 应用内结构」的确定性变换。
//!
//! 几个容易写错的语义，实现里都按 JS 原样处理：
//!
//! 1. **`normalizeText` 先压空白再 trim**：`String(v == null ? '' : v).replace(/\s+/g,' ').trim()`。
//!    空白的集合是 JS 的 `\s`（含 `U+FEFF`、不含 `U+0085`），不是 Rust 的 `White_Space`。
//! 2. **`mapPartnerSong` 不规范化字段**：`entry.artist` / `entry.album` / `entry.uri`
//!    都是原样带出，上游不给就**整键消失**（`JSON.stringify` 丢 `undefined`），
//!    与 `mapSpotifyTrack` 逐字段 `normalizeText` 的写法不同。
//! 3. **`spotifyUrl` 的查询串是 form-urlencoded**：`URLSearchParams.set` 把空格写成 `+`，
//!    `url` crate 会写 `%20`。为了字节一致，查询串自己拼，再整体塞回 URL。
//! 4. **`spotifyErrorDetails` 的 403 有两条岔路**：正文含 `premium` 时换成
//!    `SPOTIFY_PREMIUM_REQUIRED`（Spotify 2026-02 收紧后 App 所有者必须有 Premium），
//!    其余 403 说「应用被拒」。解析不出 JSON 时要把纯文本留成 apiMessage，否则整段分类失效。
//! 5. **`inspectSpotifyRedirectUri` 的 `value` 是规范化后的串**：连 catch 分支返回的也是
//!    重新赋值过的那份，不是原始入参。
//! 6. **`dedupeSpotifySongs` 的键里 id 不 trim**：`(song.id || '') + '|' + name + '|' + artist`，
//!    只有 name / artist 走 `normalizeText(...).toLowerCase()`。
//! 7. **`spotifyImage` 是稳定排序**：宽度相同保留原序，`Array.prototype.sort` 在 V8 里稳定。

use base64::Engine as _;
use serde_json::{json, Map, Value};

use crate::js::field;
use crate::js::{
    collapse_whitespace, js_len, js_number, js_number_to_string, js_round, js_string, js_trim,
    js_truthy, num,
};

/// 与 `server/spotify-api.js` 的 `SPOTIFY_API_BASE` 默认值一致。
const DEFAULT_API_BASE: &str = "https://api.spotify.com/v1";
/// `SPOTIFY_LIKED_PLAYLIST_ID`
const LIKED_PLAYLIST_ID: &str = "spotify-liked";

fn empty_object() -> Map<String, Value> {
    Map::new()
}

fn as_object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

/// `String(value == null ? '' : value)` 之后压空白、trim。
pub fn normalize_text(value: &Value) -> String {
    if value.is_null() {
        return String::new();
    }
    js_trim(&collapse_whitespace(&js_string(value))).to_string()
}

/// `normalizeText(v)` 的字符串入参版本，省得调用方每次包 `Value`。
pub fn normalize_str(text: &str) -> String {
    js_trim(&collapse_whitespace(text)).to_string()
}

/// `uniqueList(items)`：非数组当空；逐项 `normalizeText`，丢空与重复（保序）。
pub fn unique_list(items: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let Some(list) = items.as_array() else {
        return out;
    };
    for item in list {
        let text = normalize_text(item);
        if text.is_empty() || out.iter().any(|seen| seen == &text) {
            continue;
        }
        out.push(text);
    }
    out
}

/// `normalizeScopes(value)`：数组直接走 `uniqueList`，其余按 `[\s,;]+` 切再归一。
pub fn normalize_scopes(value: &Value) -> Vec<String> {
    if value.is_array() {
        return unique_list(value);
    }
    // `String(value || '')`：假值（含 `0` / `false` / `null`）先变空串。
    let raw = if js_truthy(value) {
        js_string(value)
    } else {
        String::new()
    };
    let mut pieces: Vec<Value> = Vec::new();
    let mut current = String::new();
    for ch in raw.chars() {
        if crate::js::is_js_whitespace(ch) || ch == ',' || ch == ';' {
            if !current.is_empty() {
                pieces.push(Value::String(std::mem::take(&mut current)));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        pieces.push(Value::String(current));
    }
    unique_list(&Value::Array(pieces))
}

/// `spotifyClientIdLooksValid`：`/^[A-Za-z0-9]{16,128}$/`。
pub fn client_id_looks_valid(value: &Value) -> bool {
    let text = normalize_text(value);
    let count = text.chars().count();
    (16..=128).contains(&count) && text.chars().all(|ch| ch.is_ascii_alphanumeric())
}

/// `inspectSpotifyRedirectUri`：只接受本机 http 的 `/callback` 或 `/login`，且必须带端口。
pub fn inspect_redirect_uri(value: &Value, default_uri: &str) -> Value {
    let raw = if js_truthy(value) {
        js_string(value)
    } else {
        default_uri.to_string()
    };
    let normalized = normalize_text(&Value::String(raw));
    let Ok(parsed) = url::Url::parse(&normalized) else {
        return json!({ "ok": false, "value": normalized, "error": "SPOTIFY_REDIRECT_URI_INVALID" });
    };
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    let loopback = host == "127.0.0.1" || host == "[::1]" || host == "::1";
    let trimmed = parsed.path().trim_end_matches('/');
    let path_name = if trimmed.is_empty() { "/" } else { trimmed };
    let ok = parsed.scheme() == "http"
        && loopback
        && parsed.port().is_some()
        && (path_name == "/callback" || path_name == "/login")
        && parsed.username().is_empty()
        && parsed.password().is_none();
    json!({
        "ok": ok,
        "value": parsed.to_string(),
        "protocol": format!("{}:", parsed.scheme()),
        "host": host,
        "port": num(parsed.port().map(f64::from).unwrap_or(0.0)),
        "path": path_name,
        "loopback": loopback,
    })
}

/// `normalizeSpotifyFileConfig(raw, file)`：`raw.spotify` 有对象就只看它，否则看 `raw` 自己。
pub fn normalize_file_config(raw: &Value, file: &str) -> Value {
    // `typeof [] === 'object'` —— 数组也要按"对象"走这一支，否则 `spotify: []`
    // 会让配置回落到顶层字段，而 JS 那边是彻底取不到。
    let raw = if raw.is_object() || raw.is_array() {
        raw.clone()
    } else {
        Value::Object(empty_object())
    };
    let spotify = match field(&raw, "spotify") {
        Some(value) if value.is_object() || value.is_array() => value.clone(),
        _ => raw.clone(),
    };
    // `a || b || c`：逐个取真值，最后 `normalizeText`。
    let pick = |keys: &[&str]| -> String {
        for key in keys {
            if let Some(value) = field(&spotify, key) {
                if js_truthy(value) {
                    return normalize_text(value);
                }
            }
        }
        String::new()
    };
    let scopes = match field(&spotify, "scopes").filter(|value| js_truthy(value)) {
        Some(value) => normalize_scopes(value),
        None => match field(&spotify, "scope").filter(|value| js_truthy(value)) {
            Some(value) => normalize_scopes(value),
            None => Vec::new(),
        },
    };
    json!({
        "clientId": pick(&["clientId", "client_id", "id"]),
        "clientSecret": pick(&["clientSecret", "client_secret", "secret"]),
        "redirectUri": pick(&["redirectUri", "redirect_uri", "callbackUrl", "callback_url"]),
        "scopes": scopes,
        "market": pick(&["market", "country"]),
        "file": file,
        "source": if file.is_empty() { "" } else { "file" },
    })
}

/// `spotifyUrl(pathname, params)`：`new URL(cleanPath, BASE + '/')` 再逐个
/// `searchParams.set`（跳过 `null` / `undefined` / 空串）。
pub fn spotify_url(pathname: &str, params: &Value) -> String {
    spotify_url_with_base(DEFAULT_API_BASE, pathname, params)
}

/// `spotifyUrl` 的可换基址版本（宿主与测试都会用到，测试里不必依赖线上域名）。
pub fn spotify_url_with_base(base: &str, pathname: &str, params: &Value) -> String {
    let clean = pathname.trim_start_matches('/');
    let base_with_slash = format!("{}/", base.trim_end_matches('/'));
    let Ok(mut url) = url::Url::parse(&base_with_slash) else {
        return String::new();
    };
    let Ok(joined) = url.join(clean) else {
        return String::new();
    };
    url = joined;
    let Some(map) = as_object(params) else {
        return url.to_string();
    };
    // `URLSearchParams.set`：同名键替换值、位置不变；新键追加到最后。
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    for (key, value) in map {
        if value.is_null() || matches!(value, Value::String(text) if text.is_empty()) {
            continue;
        }
        let encoded = js_string(value);
        match pairs.iter_mut().find(|(existing, _)| existing == key) {
            Some(slot) => slot.1 = encoded,
            None => pairs.push((key.clone(), encoded)),
        }
    }
    if pairs.is_empty() {
        return url.to_string();
    }
    let query = pairs
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                crate::js::form_encode(key),
                crate::js::form_encode(value)
            )
        })
        .collect::<Vec<_>>()
        .join("&");
    url.set_query(Some(&query));
    url.to_string()
}

/// `spotifyTokenHeaders(config, useClientSecret)`：只有要 client secret 时才加 Basic 头。
pub fn token_headers(config: &Value, use_client_secret: bool) -> Value {
    let mut out = Map::new();
    out.insert(
        "Content-Type".into(),
        Value::String("application/x-www-form-urlencoded".into()),
    );
    out.insert("Accept".into(), Value::String("application/json".into()));
    let secret = field(config, "clientSecret");
    if use_client_secret && secret.is_some_and(js_truthy) {
        let id = normalize_text(field(config, "clientId").unwrap_or(&Value::Null));
        let secret = normalize_text(secret.unwrap_or(&Value::Null));
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{id}:{secret}"));
        out.insert(
            "Authorization".into(),
            Value::String(format!("Basic {encoded}")),
        );
    }
    Value::Object(out)
}

/// `spotifyRetryAfterMs(err)`：`numberOf(err.retryAfter) >= 0` 才乘 1000 向上取整。
pub fn retry_after_ms(err: &Value) -> f64 {
    let Some(value) = field(err, "retryAfter") else {
        return 0.0;
    };
    let seconds = js_number(value);
    if seconds.is_finite() && seconds >= 0.0 {
        seconds.mul_add(1000.0, 0.0).ceil()
    } else {
        0.0
    }
}

/// `JSON.parse(String(err.body))`，失败给 `{}`（`spotifyTokenErrorBody` 用的那份）。
fn parse_body(err: &Value) -> Value {
    let body = match field(err, "body") {
        Some(value) if js_truthy(value) => js_string(value),
        _ => return Value::Object(empty_object()),
    };
    serde_json::from_str(&body).unwrap_or_else(|_| Value::Object(empty_object()))
}

/// `.slice(0, 400)` 按 UTF-16 码元切（与 JS 的字符串下标一致）。
fn slice_utf16(text: &str, limit: usize) -> String {
    if js_len(text) <= limit {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let width = ch.len_utf16();
        if used + width > limit {
            break;
        }
        out.push(ch);
        used += width;
    }
    out
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// `spotifyErrorDetails(err)`：把上游错误折成界面能读的一条。
pub fn error_details(err: &Value) -> Value {
    let err = if err.is_object() {
        err.clone()
    } else {
        Value::Object(empty_object())
    };
    let mut api_message = String::new();
    let mut api_status = Value::Null;
    let mut api_reason = String::new();
    let raw_body = match field(&err, "body") {
        Some(value) if js_truthy(value) => js_string(value),
        _ => String::new(),
    };
    let parsed: Option<Value> = if raw_body.is_empty() {
        None
    } else {
        serde_json::from_str(&raw_body).ok()
    };
    match parsed {
        Some(body) => {
            if let Some(error) = field(&body, "error") {
                if js_truthy(error) {
                    if let Value::String(text) = error {
                        // `body.error_description || body.error`
                        api_message = match field(&body, "error_description") {
                            Some(desc) if js_truthy(desc) => js_string(desc),
                            _ => text.clone(),
                        };
                    } else {
                        api_message = match field(error, "message") {
                            Some(message) if js_truthy(message) => js_string(message),
                            _ => match field(error, "reason") {
                                Some(reason) if js_truthy(reason) => js_string(reason),
                                _ => String::new(),
                            },
                        };
                        api_status = field(error, "status").cloned().unwrap_or(Value::Null);
                        api_reason = match field(error, "reason") {
                            Some(reason) if js_truthy(reason) => js_string(reason),
                            _ => String::new(),
                        };
                    }
                }
            }
        }
        None => {
            // 403 有时是纯文本，例如 "Active premium subscription required..."。
            // 丢掉原文会让下面按原因分类的分支全部失效。
            if !raw_body.is_empty() {
                api_message = slice_utf16(&normalize_text(&Value::String(raw_body.clone())), 400);
            }
        }
    }
    // `Number(err.statusCode || apiStatus || 0) || 0`
    let status_raw = match field(&err, "statusCode").filter(|value| js_truthy(value)) {
        Some(value) => value.clone(),
        None => {
            if js_truthy(&api_status) {
                api_status.clone()
            } else {
                Value::from(0)
            }
        }
    };
    let status_number = js_number(&status_raw);
    let status_code = if status_number.is_finite() {
        status_number
    } else {
        0.0
    };
    // `code` 是字符串，`statusCode` 参与拼接时按 JS 的数字转字符串。
    let oauth_code = normalize_text(&parse_body(&err)["error"].clone());
    let code_source = match field(&err, "code").filter(|value| js_truthy(value)) {
        Some(value) => js_string(value),
        None => {
            if !oauth_code.is_empty() {
                oauth_code.clone()
            } else if status_code != 0.0 {
                format!("SPOTIFY_HTTP_{}", js_number_to_string(status_code))
            } else {
                match field(&err, "message") {
                    Some(value) => js_string(value),
                    None => String::new(),
                }
            }
        }
    };
    let mut code = normalize_text(&Value::String(code_source));
    if code.is_empty() {
        code = "SPOTIFY_ERROR".to_string();
    }
    let err_message = normalize_text(field(&err, "message").unwrap_or(&Value::Null));
    let mut message = if !api_message.is_empty() {
        api_message.clone()
    } else if !err_message.is_empty() {
        err_message
    } else {
        "Spotify 请求失败".to_string()
    };
    let reauth_required = field(&err, "reauthRequired")
        .map(js_truthy)
        .unwrap_or(false)
        || code == "SPOTIFY_REAUTH_REQUIRED"
        || oauth_code == "invalid_grant";
    if reauth_required || status_code == 401.0 || code == "SPOTIFY_REFRESH_TOKEN_MISSING" {
        message = "Spotify 登录已过期，请重新连接 Spotify。".to_string();
    } else if status_code == 429.0 {
        let retry = match field(&err, "retryAfterMs").filter(|value| js_truthy(value)) {
            Some(value) => js_number(value),
            None => retry_after_ms(&err),
        };
        let seconds = 1f64.max((retry / 1000.0).ceil());
        message = if api_reason == "QUOTA_EXCEEDED" {
            "Spotify 开发者账号的共享 API 配额已用完，请稍后再试。".to_string()
        } else {
            format!(
                "Spotify 请求过于频繁，请约 {} 秒后重试。",
                js_number_to_string(seconds)
            )
        };
    } else if status_code == 403.0 {
        if contains_ci(&api_message, "premium") {
            code = "SPOTIFY_PREMIUM_REQUIRED".to_string();
            message = "Spotify 要求开发应用的所有者持有有效的 Premium 订阅，否则接口一律返回 403。开通或续费后，Spotify 侧最多需要等几小时才会放行。".to_string();
        } else {
            message = "Spotify 拒绝了当前开发应用。请确认 App 所有者是 Premium，并且当前登录账号已加入 Users Management。".to_string();
        }
    } else if status_code == 404.0 {
        message = "Spotify 没找到这个歌单，可能已删除、未公开或当前账号无权访问。".to_string();
    } else if status_code == 500.0 || status_code == 502.0 || status_code == 503.0 {
        message = "Spotify 服务暂时不可用，Mineradio 已完成有限重试，请稍后再试。".to_string();
    } else {
        // `apiMessage || code`
        let probe = if api_message.is_empty() {
            code.clone()
        } else {
            api_message.clone()
        };
        if contains_ci(&probe, "scope")
            || contains_ci(&probe, "permission")
            || contains_ci(&probe, "insufficient")
        {
            message = "Spotify 授权权限不够，请重新连接 Spotify 后再同步歌单。".to_string();
        }
    }
    // 前面分支可能把 code 换掉，但 `reauthRequired` 是早期算出来的，保持不变。
    let retry_raw = match field(&err, "retryAfterMs").filter(|value| js_truthy(value)) {
        Some(value) => js_number(value),
        None => retry_after_ms(&err),
    };
    let retry_seconds = 0f64.max((retry_raw / 1000.0).ceil());
    json!({
        "error": code,
        "message": message,
        "statusCode": num(status_code),
        "spotifyApiMessage": api_message,
        "spotifyApiReason": api_reason,
        "quotaExceeded": api_reason == "QUOTA_EXCEEDED",
        "retryAfterSeconds": num(retry_seconds),
        "reauthRequired": reauth_required,
        "channel": normalize_text(field(&err, "channel").unwrap_or(&Value::Null)),
        "partnerFailure": normalize_text(field(&err, "partnerFailure").unwrap_or(&Value::Null)),
    })
}

/// `spotifyImage(images)`：只留有 `url` 的，按 `width` 降序（稳定），取第一个。
pub fn spotify_image(images: &Value) -> String {
    let Some(list) = images.as_array() else {
        return String::new();
    };
    let mut candidates: Vec<&Value> = list
        .iter()
        .filter(|item| field(item, "url").is_some_and(js_truthy))
        .collect();
    if candidates.is_empty() {
        return String::new();
    }
    candidates.sort_by(|a, b| {
        let left = js_number(field(a, "width").unwrap_or(&Value::Null));
        let right = js_number(field(b, "width").unwrap_or(&Value::Null));
        right
            .partial_cmp(&left)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    match field(candidates[0], "url") {
        Some(value) if js_truthy(value) => js_string(value),
        _ => String::new(),
    }
}

/// `Math.max(0, Math.round((Number(v) || 0) / 1000))`：秒数。
fn duration_seconds(value: &Value) -> f64 {
    let raw = js_number(value);
    let raw = if raw.is_finite() && raw != 0.0 {
        raw
    } else {
        0.0
    };
    0f64.max(js_round(raw / 1000.0))
}

/// `Number(v) || 0`：`NaN` 与 `0` 都归零。
fn number_or_zero(value: &Value) -> f64 {
    let raw = js_number(value);
    if raw.is_finite() && raw != 0.0 {
        raw
    } else {
        0.0
    }
}

/// `mapPartnerSong(entry, index, query)`：pathfinder 的曲目 → 界面认的 song。
///
/// 注意这里的字段**不做 normalizeText**：`artist` / `album` / `uri` 原样带出，
/// 上游不给就整键消失。
pub fn map_partner_song(entry: &Value, index: f64, query: &str) -> Option<Value> {
    if !js_truthy(field(entry, "id").unwrap_or(&Value::Null))
        || !js_truthy(field(entry, "name").unwrap_or(&Value::Null))
    {
        return None;
    }
    let id = field(entry, "id").cloned().unwrap_or(Value::Null);
    let artists: Vec<Value> = match field(entry, "artists") {
        Some(Value::Array(list)) => list
            .iter()
            .map(|artist| {
                let mut item = Map::new();
                item.insert(
                    "id".into(),
                    field(artist, "id")
                        .filter(|value| js_truthy(value))
                        .cloned()
                        .unwrap_or_else(|| Value::String(String::new())),
                );
                // `name: artist.name` —— 原样，缺失则整键消失。
                if let Some(name) = field(artist, "name") {
                    item.insert("name".into(), name.clone());
                }
                item.insert(
                    "mid".into(),
                    field(artist, "id")
                        .filter(|value| js_truthy(value))
                        .cloned()
                        .unwrap_or_else(|| Value::String(String::new())),
                );
                item.insert(
                    "uri".into(),
                    field(artist, "uri")
                        .filter(|value| js_truthy(value))
                        .cloned()
                        .unwrap_or_else(|| Value::String(String::new())),
                );
                Value::Object(item)
            })
            .collect(),
        _ => Vec::new(),
    };
    let duration_ms = number_or_zero(field(entry, "durationMs").unwrap_or(&Value::Null));
    let mut out = Map::new();
    out.insert("provider".into(), Value::String("spotify".into()));
    out.insert("source".into(), Value::String("spotify".into()));
    out.insert("type".into(), Value::String("spotify".into()));
    out.insert("id".into(), id.clone());
    out.insert("providerSongId".into(), id.clone());
    out.insert("spotifyId".into(), id.clone());
    // `uri: entry.uri, spotifyUri: entry.uri` —— 原样，缺失则丢键。
    if let Some(uri) = field(entry, "uri") {
        out.insert("uri".into(), uri.clone());
        out.insert("spotifyUri".into(), uri.clone());
    }
    out.insert(
        "spotifyUrl".into(),
        Value::String(format!("https://open.spotify.com/track/{}", js_string(&id))),
    );
    if let Some(name) = field(entry, "name") {
        out.insert("name".into(), name.clone());
    }
    // 顺序照抄源码：`artist` → `artists` → `album` 系列。
    if let Some(artist) = field(entry, "artist") {
        out.insert("artist".into(), artist.clone());
    }
    out.insert("artists".into(), Value::Array(artists));
    for key in ["album", "albumId", "albumUri", "cover"] {
        if let Some(value) = field(entry, key) {
            out.insert(key.into(), value.clone());
        }
    }
    out.insert(
        "duration".into(),
        num(duration_seconds(
            field(entry, "durationMs").unwrap_or(&Value::Null),
        )),
    );
    out.insert("durationMs".into(), num(duration_ms));
    out.insert("popularity".into(), Value::from(0));
    out.insert("explicit".into(), Value::Bool(false));
    out.insert("fee".into(), Value::from(0));
    out.insert("playable".into(), Value::Bool(false));
    out.insert(
        "playbackMode".into(),
        Value::String("recommend-match".into()),
    );
    out.insert(
        "recommendationSource".into(),
        Value::String("spotify-partner".into()),
    );
    out.insert("spotifyRank".into(), num(index));
    out.insert("spotifyQuery".into(), Value::String(query.to_string()));
    out.insert("previewUrl".into(), Value::String(String::new()));
    out.insert(
        "restriction".into(),
        json!({
            "category": "provider_limited",
            "reason": "spotify_metadata_only",
            "message": "Spotify 提供歌曲资料，播放会自动寻找其它可播版本。",
            "action": "switch_source",
        }),
    );
    Some(Value::Object(out))
}

/// `mapPartnerPlaylist(card, profileId)`：pathfinder 的歌单卡片 → 左侧面板的 playlist。
pub fn map_partner_playlist(card: &Value, profile_id: &Value) -> Option<Value> {
    let id = field(card, "id")?;
    if !js_truthy(id) {
        return None;
    }
    let owner_id = normalize_text(field(card, "ownerUsername").unwrap_or(&Value::Null));
    let normalized_profile = normalize_text(profile_id);
    // 两种情况都算「我的」：owner 对得上，或 Spotify 说这个账号能改它的曲目。
    let owned =
        (!normalized_profile.is_empty() && !owner_id.is_empty() && owner_id == normalized_profile)
            || field(card, "canEdit").map(js_truthy).unwrap_or(false);
    let name = match field(card, "name").filter(|value| js_truthy(value)) {
        Some(value) => value.clone(),
        None => Value::String("Spotify Playlist".into()),
    };
    let creator = match field(card, "ownerName").filter(|value| js_truthy(value)) {
        Some(value) => value.clone(),
        None => match field(card, "ownerUsername").filter(|value| js_truthy(value)) {
            Some(value) => value.clone(),
            None => Value::String("Spotify".into()),
        },
    };
    let spotify_uri = match field(card, "uri").filter(|value| js_truthy(value)) {
        Some(value) => value.clone(),
        None => Value::String(format!("spotify:playlist:{}", js_string(id))),
    };
    let mut out = Map::new();
    out.insert("provider".into(), Value::String("spotify".into()));
    out.insert("source".into(), Value::String("spotify".into()));
    out.insert("id".into(), id.clone());
    out.insert("name".into(), name);
    out.insert(
        "cover".into(),
        field(card, "cover")
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    );
    out.insert("creator".into(), creator);
    out.insert(
        "trackCount".into(),
        num(number_or_zero(
            field(card, "trackCount").unwrap_or(&Value::Null),
        )),
    );
    out.insert("playCount".into(), Value::from(0));
    out.insert("subscribed".into(), Value::Bool(!owned));
    out.insert(
        "shelfPane".into(),
        Value::String(if owned { "mine" } else { "fav" }.into()),
    );
    // `public: undefined` —— `JSON.stringify` 会丢掉这个键。
    out.insert(
        "collaborative".into(),
        Value::Bool(field(card, "collaborative").map(js_truthy).unwrap_or(false)),
    );
    out.insert(
        "spotifyUrl".into(),
        Value::String(format!(
            "https://open.spotify.com/playlist/{}",
            js_string(id)
        )),
    );
    out.insert("spotifyUri".into(), spotify_uri);
    Some(Value::Object(out))
}

/// `partnerAccountAsProfile(account)`：pathfinder 的账号 → `/me` 的形状。
pub fn partner_account_as_profile(account: &Value) -> Value {
    let product = match field(account, "product") {
        Some(Value::String(text)) if text == "premium" => "premium",
        Some(Value::String(text)) if text == "free" => "free",
        _ => "",
    };
    let images = match field(account, "avatar").filter(|value| js_truthy(value)) {
        Some(avatar) => json!([{ "url": avatar, "width": 300 }]),
        None => Value::Array(Vec::new()),
    };
    json!({
        "id": normalize_text(field(account, "id").unwrap_or(&Value::Null)),
        "display_name": normalize_text(field(account, "nickname").unwrap_or(&Value::Null)),
        "images": images,
        "product": product,
        "country": "",
        "partnerChannel": true,
    })
}

/// `mapSpotifyTrack(track, index, query)`：Web API 的 track → 界面认的 song。
pub fn map_spotify_track(track: &Value, index: f64, query: &str) -> Option<Value> {
    let id = normalize_text(field(track, "id").unwrap_or(&Value::Null));
    let name = normalize_text(field(track, "name").unwrap_or(&Value::Null));
    if id.is_empty() || name.is_empty() || field(track, "is_local").map(js_truthy).unwrap_or(false)
    {
        return None;
    }
    let album = field(track, "album").cloned().unwrap_or(Value::Null);
    let artists: Vec<Value> = match field(track, "artists") {
        Some(Value::Array(list)) => list
            .iter()
            .map(|artist| {
                json!({
                    "id": normalize_text(field(artist, "id").unwrap_or(&Value::Null)),
                    "name": normalize_text(field(artist, "name").unwrap_or(&Value::Null)),
                    "mid": normalize_text(field(artist, "id").unwrap_or(&Value::Null)),
                    "uri": normalize_text(field(artist, "uri").unwrap_or(&Value::Null)),
                })
            })
            .filter(|artist| js_truthy(&artist["name"]))
            .collect(),
        _ => Vec::new(),
    };
    let artist_text = artists
        .iter()
        .map(|artist| js_string(&artist["name"]))
        .collect::<Vec<_>>()
        .join(" / ");
    let uri = normalize_text(field(track, "uri").unwrap_or(&Value::Null));
    let duration_ms = number_or_zero(field(track, "duration_ms").unwrap_or(&Value::Null));
    let mut out = Map::new();
    out.insert("provider".into(), Value::String("spotify".into()));
    out.insert("source".into(), Value::String("spotify".into()));
    out.insert("type".into(), Value::String("spotify".into()));
    out.insert("id".into(), Value::String(id.clone()));
    out.insert("providerSongId".into(), Value::String(id.clone()));
    out.insert("spotifyId".into(), Value::String(id));
    out.insert("uri".into(), Value::String(uri.clone()));
    out.insert("spotifyUri".into(), Value::String(uri));
    out.insert(
        "spotifyUrl".into(),
        field(track, "external_urls")
            .and_then(|urls| field(urls, "spotify"))
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    );
    out.insert("name".into(), Value::String(name));
    out.insert("artist".into(), Value::String(artist_text));
    out.insert("artists".into(), Value::Array(artists));
    out.insert(
        "album".into(),
        Value::String(normalize_text(
            field(&album, "name").unwrap_or(&Value::Null),
        )),
    );
    out.insert(
        "albumId".into(),
        Value::String(normalize_text(field(&album, "id").unwrap_or(&Value::Null))),
    );
    out.insert(
        "albumUri".into(),
        Value::String(normalize_text(field(&album, "uri").unwrap_or(&Value::Null))),
    );
    out.insert(
        "cover".into(),
        Value::String(spotify_image(
            field(&album, "images").unwrap_or(&Value::Null),
        )),
    );
    out.insert(
        "duration".into(),
        num(duration_seconds(
            field(track, "duration_ms").unwrap_or(&Value::Null),
        )),
    );
    out.insert("durationMs".into(), num(duration_ms));
    out.insert(
        "popularity".into(),
        num(number_or_zero(
            field(track, "popularity").unwrap_or(&Value::Null),
        )),
    );
    out.insert(
        "explicit".into(),
        Value::Bool(field(track, "explicit").map(js_truthy).unwrap_or(false)),
    );
    out.insert("fee".into(), Value::from(0));
    out.insert("playable".into(), Value::Bool(false));
    out.insert(
        "playbackMode".into(),
        Value::String("recommend-match".into()),
    );
    out.insert(
        "recommendationSource".into(),
        Value::String("spotify-web-api".into()),
    );
    out.insert("spotifyRank".into(), num(index));
    out.insert("spotifyQuery".into(), Value::String(query.to_string()));
    out.insert(
        "previewUrl".into(),
        field(track, "preview_url")
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    );
    out.insert(
        "restriction".into(),
        json!({
            "category": "provider_limited",
            "reason": "spotify_metadata_only",
            "message": "Spotify 官方 Web API 当前作为搜索/歌单资料源接入，播放会自动寻找其它可播版本。",
            "action": "switch_source",
        }),
    );
    Some(Value::Object(out))
}

/// `dedupeSpotifySongs(songs)`：键是 `id|name|artist`，只把后两段归一化。
pub fn dedupe_songs(songs: &Value) -> Value {
    let mut out: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let Some(list) = songs.as_array() else {
        return Value::Array(out);
    };
    for song in list {
        // 注意 `song.id` 不 trim，也没有 normalizeText。
        let id = match field(song, "id") {
            Some(value) if js_truthy(value) => js_string(value),
            _ => String::new(),
        };
        let name = normalize_text(field(song, "name").unwrap_or(&Value::Null)).to_lowercase();
        let artist = normalize_text(field(song, "artist").unwrap_or(&Value::Null)).to_lowercase();
        let key = format!("{id}|{name}|{artist}");
        if !js_truthy(field(song, "name").unwrap_or(&Value::Null)) || seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(song.clone());
    }
    Value::Array(out)
}

/// `normalizeSpotifyProfile(profile)`：`/me` 或 pathfinder 账号 → 应用内资料。
pub fn normalize_profile(profile: &Value) -> Value {
    let product = normalize_text(field(profile, "product").unwrap_or(&Value::Null)).to_lowercase();
    let is_premium = product == "premium";
    let vip_label = if is_premium {
        "Premium".to_string()
    } else if product.is_empty() {
        "方案未知".to_string()
    } else {
        product.to_uppercase()
    };
    let display_name = match field(profile, "display_name").filter(|value| js_truthy(value)) {
        Some(value) => js_string(value),
        None => "Spotify".to_string(),
    };
    json!({
        "userId": normalize_text(field(profile, "id").unwrap_or(&Value::Null)),
        "accountId": normalize_text(field(profile, "account_id").unwrap_or(&Value::Null)),
        "nickname": normalize_str(&display_name),
        "avatar": spotify_image(field(profile, "images").unwrap_or(&Value::Null)),
        "country": normalize_text(field(profile, "country").unwrap_or(&Value::Null)),
        "product": if product.is_empty() { "unknown".to_string() } else { product.clone() },
        "vipType": if is_premium { 1 } else { 0 },
        "vipLevel": if is_premium { "vip" } else { "none" },
        "vipLabel": vip_label,
        "membershipKnown": !product.is_empty(),
        "isVip": is_premium,
        "isSvip": false,
    })
}

/// `mapSpotifyPlaylist(item, profile)`：Web API 的 playlist → 左侧面板的 playlist。
pub fn map_spotify_playlist(item: &Value, profile: &Value) -> Option<Value> {
    let id = normalize_text(field(item, "id").unwrap_or(&Value::Null));
    if id.is_empty() {
        return None;
    }
    let owner = field(item, "owner").cloned().unwrap_or(Value::Null);
    let owner_id = normalize_text(field(&owner, "id").unwrap_or(&Value::Null));
    let profile_id = normalize_text(field(profile, "id").unwrap_or(&Value::Null));
    let owned = !profile_id.is_empty() && owner_id == profile_id;
    let name = match field(item, "name").filter(|value| js_truthy(value)) {
        Some(value) => js_string(value),
        None => "Spotify Playlist".to_string(),
    };
    let creator = match field(&owner, "display_name").filter(|value| js_truthy(value)) {
        Some(value) => js_string(value),
        None => match field(&owner, "id").filter(|value| js_truthy(value)) {
            Some(value) => js_string(value),
            None => "Spotify".to_string(),
        },
    };
    // `Number(items.total) || Number(tracks.total) || 0`：注意 `Number("0")` 是 0（假），
    // 会继续落到下一支 —— 判断得用数值，不能用真值。
    let primary = field(item, "items")
        .and_then(|items| field(items, "total"))
        .map(js_number)
        .unwrap_or(f64::NAN);
    let track_count = if primary.is_finite() && primary != 0.0 {
        primary
    } else {
        let secondary = field(item, "tracks")
            .and_then(|tracks| field(tracks, "total"))
            .map(js_number)
            .unwrap_or(f64::NAN);
        if secondary.is_finite() && secondary != 0.0 {
            secondary
        } else {
            0.0
        }
    };
    let mut out = Map::new();
    out.insert("provider".into(), Value::String("spotify".into()));
    out.insert("source".into(), Value::String("spotify".into()));
    out.insert("id".into(), Value::String(id));
    out.insert("name".into(), Value::String(normalize_str(&name)));
    out.insert(
        "cover".into(),
        Value::String(spotify_image(field(item, "images").unwrap_or(&Value::Null))),
    );
    out.insert("creator".into(), Value::String(normalize_str(&creator)));
    out.insert("trackCount".into(), num(track_count));
    out.insert("playCount".into(), Value::from(0));
    out.insert("subscribed".into(), Value::Bool(!owned));
    out.insert(
        "shelfPane".into(),
        Value::String(if owned { "mine" } else { "fav" }.into()),
    );
    // `public: item.public` —— 缺失就整键消失。
    if let Some(public) = field(item, "public") {
        out.insert("public".into(), public.clone());
    }
    out.insert(
        "collaborative".into(),
        Value::Bool(field(item, "collaborative").map(js_truthy).unwrap_or(false)),
    );
    out.insert(
        "spotifyUrl".into(),
        field(item, "external_urls")
            .and_then(|urls| field(urls, "spotify"))
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    );
    out.insert(
        "spotifyUri".into(),
        Value::String(normalize_text(field(item, "uri").unwrap_or(&Value::Null))),
    );
    Some(Value::Object(out))
}

/// 「Spotify 喜欢的歌曲」卡片：成功拿到首页与总数时的形状。
pub fn liked_playlist_card(profile: &Value, head: &Value) -> Value {
    let creator_raw = match field(profile, "display_name").filter(|value| js_truthy(value)) {
        Some(value) => js_string(value),
        None => match field(profile, "id").filter(|value| js_truthy(value)) {
            Some(value) => js_string(value),
            None => String::new(),
        },
    };
    let creator = if creator_raw.is_empty() {
        "Spotify".to_string()
    } else {
        normalize_str(&creator_raw)
    };
    json!({
        "provider": "spotify",
        "source": "spotify",
        "id": LIKED_PLAYLIST_ID,
        "virtual": true,
        "name": "Spotify 喜欢的歌曲",
        "cover": field(head, "cover").filter(|value| js_truthy(value)).cloned().unwrap_or_else(|| Value::String(String::new())),
        "creator": creator,
        "trackCount": num(number_or_zero(field(head, "total").unwrap_or(&Value::Null))),
        "playCount": 0,
        "subscribed": false,
        "shelfPane": "fav",
    })
}

/// 「Spotify 喜欢的歌曲」卡片：取不到时仍要给出可点的行，外加原因。
pub fn liked_playlist_error_card(profile: &Value, detail: &Value) -> Value {
    let mut card = liked_playlist_card(profile, &json!({ "cover": "", "total": 0 }));
    let map = card.as_object_mut().expect("刚构造的对象");
    map.insert(
        "warning".into(),
        field(detail, "message").cloned().unwrap_or(Value::Null),
    );
    map.insert(
        "error".into(),
        field(detail, "error").cloned().unwrap_or(Value::Null),
    );
    map.insert(
        "message".into(),
        field(detail, "message").cloned().unwrap_or(Value::Null),
    );
    card
}

/// `spotifyPlaylistCountsMissing`：一页里只要有一张带数，就不值得再补。
pub fn playlist_counts_missing(playlists: &Value) -> bool {
    let Some(list) = playlists.as_array() else {
        return false;
    };
    playlist_counts_missing_slice(list)
}

/// 同 [`playlist_counts_missing`]，但直接借用切片（调用方不必为了判空构造
/// `Value::Array` 的整数组深拷贝）。
pub fn playlist_counts_missing_slice(playlists: &[Value]) -> bool {
    !playlists.is_empty()
        && playlists
            .iter()
            .all(|item| js_number(field(item, "trackCount").unwrap_or(&Value::Null)) <= 0.0)
}

/// `applySpotifyPlaylistTrackCounts`：按 id 贴回曲目数，返回 (新列表, 补了几张)。
pub fn apply_playlist_track_counts(playlists: &Value, items: &Value) -> (Value, f64) {
    let Some(list) = playlists.as_array() else {
        return (Value::Array(Vec::new()), 0.0);
    };
    let (out, filled) = apply_playlist_track_counts_slice(list, items);
    (Value::Array(out), filled)
}

/// 同 [`apply_playlist_track_counts`]，但直接借用切片，只克隆需要输出的歌单；
/// 返回 `(新列表, 补了几张)`。
pub fn apply_playlist_track_counts_slice(playlists: &[Value], items: &Value) -> (Vec<Value>, f64) {
    let mut counts: Vec<(String, f64)> = Vec::new();
    if let Some(list) = items.as_array() {
        for item in list {
            let id = normalize_text(field(item, "id").unwrap_or(&Value::Null));
            let total = match field(item, "tracks").and_then(|tracks| field(tracks, "total")) {
                Some(value) => js_number(value),
                None => f64::NAN,
            };
            if !id.is_empty() && total.is_finite() && total >= 0.0 {
                match counts.iter_mut().find(|(key, _)| key == &id) {
                    Some(slot) => slot.1 = total,
                    None => counts.push((id, total)),
                }
            }
        }
    }
    let mut filled = 0.0;
    let mut out: Vec<Value> = Vec::with_capacity(playlists.len());
    for playlist in playlists {
        let mut next = playlist.clone();
        let id = normalize_text(field(playlist, "id").unwrap_or(&Value::Null));
        if let Some((_, total)) = counts.iter().find(|(key, _)| key == &id) {
            let current = js_number(field(playlist, "trackCount").unwrap_or(&Value::Null));
            if current != *total {
                if let Some(map) = next.as_object_mut() {
                    map.insert("trackCount".into(), num(*total));
                }
                filled += 1.0;
            }
        }
        out.push(next);
    }
    (out, filled)
}

/// `spotifyLibraryUri(type, value)`：把各种形状的入参折成 `spotify:<type>:<id>`。
pub fn library_uri(kind: &Value, value: &Value) -> String {
    let kind_raw = if js_truthy(kind) {
        js_string(kind)
    } else {
        "track".to_string()
    };
    let kind = normalize_str(&kind_raw).to_lowercase();
    let value_text = if value.is_object() {
        let keys = [
            "spotifyUri",
            "uri",
            "spotifyId",
            "providerSongId",
            "albumId",
            "id",
        ];
        keys.iter()
            .find_map(|key| field(value, key).filter(|item| js_truthy(item)))
            .map(js_string)
            .unwrap_or_default()
    } else {
        match value {
            Value::Null => String::new(),
            other => js_string(other),
        }
    };
    let value = normalize_text(&Value::String(value_text));
    if is_full_spotify_uri(&value) {
        return value;
    }
    let stripped = strip_spotify_prefix(&value);
    const KINDS: [&str; 8] = [
        "track",
        "album",
        "playlist",
        "episode",
        "show",
        "audiobook",
        "artist",
        "user",
    ];
    if !KINDS.contains(&kind.as_str()) || stripped.is_empty() {
        return String::new();
    }
    format!("spotify:{kind}:{stripped}")
}

/// `/^spotify:(?:track|album|playlist|episode|show|audiobook|artist|user):[^:]+$/i`
fn is_full_spotify_uri(text: &str) -> bool {
    let lower = text.to_lowercase();
    let Some(rest) = lower.strip_prefix("spotify:") else {
        return false;
    };
    let Some((kind, id)) = rest.split_once(':') else {
        return false;
    };
    const KINDS: [&str; 8] = [
        "track",
        "album",
        "playlist",
        "episode",
        "show",
        "audiobook",
        "artist",
        "user",
    ];
    KINDS.contains(&kind) && !id.is_empty() && !id.contains(':')
}

/// `value.replace(/^spotify:(?:track|album|playlist):/i, '')`
fn strip_spotify_prefix(text: &str) -> String {
    let lower = text.to_lowercase();
    for kind in ["track", "album", "playlist"] {
        let prefix = format!("spotify:{kind}:");
        if lower.starts_with(&prefix) {
            return text[prefix.len()..].to_string();
        }
    }
    text.to_string()
}

/// `lrcTimestamp(ms)`：`[mm:ss.cc]`，两位补零（超过 99 分钟不截断，与 `padStart` 一致）。
pub fn lrc_timestamp(ms: &Value) -> String {
    let raw = js_number(ms);
    let total = if raw.is_finite() { 0f64.max(raw) } else { 0.0 };
    let minutes = (total / 60000.0).floor();
    let seconds = ((total % 60000.0) / 1000.0).floor();
    let hundredths = ((total % 1000.0) / 10.0).floor();
    format!(
        "[{:02}:{:02}.{:02}]",
        minutes as i64, seconds as i64, hundredths as i64
    )
}

/// `handleSpotifyLyric` 的行组装：每行 `[mm:ss.cc]` + 压过换行的词，行间 `\n`。
pub fn lyric_lines_to_lrc(lines: &Value) -> String {
    let Some(list) = lines.as_array() else {
        return String::new();
    };
    list.iter()
        .map(|line| {
            let words = field(line, "words")
                .map(js_string)
                .unwrap_or_default()
                .replace("\r\n", "\n")
                .replace('\r', "\n");
            // `words.replace(/\s*\n\s*/g, ' ').trim()`：换行两侧的空白一起吃掉。
            let mut flattened = String::new();
            let mut pending_space = false;
            for ch in words.chars() {
                if ch == '\n' {
                    while flattened.ends_with(' ') {
                        flattened.pop();
                    }
                    pending_space = true;
                } else if crate::js::is_js_whitespace(ch) {
                    pending_space = true;
                } else {
                    if pending_space && !flattened.is_empty() {
                        flattened.push(' ');
                    }
                    pending_space = false;
                    flattened.push(ch);
                }
            }
            format!(
                "{}{}",
                lrc_timestamp(field(line, "startMs").unwrap_or(&Value::Null)),
                js_trim(&flattened)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `spotifyWaitLabel(seconds)`：超过一分半换成「N 分钟」。
pub fn wait_label(seconds: &Value) -> String {
    let total = 1f64.max(js_round(js_number(seconds)));
    if total >= 90.0 {
        format!("{} 分钟", js_number_to_string(js_round(total / 60.0)))
    } else {
        format!("{} 秒", js_number_to_string(total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_text_collapses_whitespace_and_trims() {
        assert_eq!(normalize_text(&json!(" a \n\n b \t")), "a b");
        assert_eq!(normalize_text(&Value::Null), "");
        assert_eq!(normalize_text(&json!(12)), "12");
        assert_eq!(normalize_text(&json!({"a": 1})), "[object Object]");
    }

    #[test]
    fn unique_list_drops_empties_and_duplicates_in_order() {
        assert_eq!(
            unique_list(&json!([
                " user-read-private ",
                "",
                "user-read-private",
                "a"
            ])),
            vec!["user-read-private".to_string(), "a".to_string()]
        );
        assert!(unique_list(&json!("not-an-array")).is_empty());
    }

    #[test]
    fn normalize_scopes_splits_on_whitespace_comma_semicolon() {
        assert_eq!(
            normalize_scopes(&json!("a b,c;d  a")),
            vec![
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
                "d".to_string()
            ]
        );
        assert_eq!(normalize_scopes(&json!(["a", "a"])), vec!["a".to_string()]);
        assert!(normalize_scopes(&Value::Null).is_empty());
    }

    #[test]
    fn client_id_must_be_16_to_128_alphanumerics() {
        assert!(client_id_looks_valid(&json!(
            "65b708073fc0480ea92a077233ca87bd"
        )));
        assert!(!client_id_looks_valid(&json!("short")));
        assert!(!client_id_looks_valid(&json!(
            "has-dash-in-the-middle-xxxx"
        )));
    }

    #[test]
    fn redirect_uri_requires_loopback_http_with_port_and_known_path() {
        let ok = inspect_redirect_uri(&json!("http://127.0.0.1:5588/login"), "");
        assert_eq!(ok["ok"], json!(true));
        assert_eq!(ok["port"], json!(5588));

        // 路径不在白名单里
        let bad_path = inspect_redirect_uri(&json!("http://127.0.0.1:5588/other"), "");
        assert_eq!(bad_path["ok"], json!(false));

        // 没有端口
        let no_port = inspect_redirect_uri(&json!("http://127.0.0.1/login"), "");
        assert_eq!(no_port["ok"], json!(false));
        assert_eq!(no_port["port"], json!(0));

        // 解析不了时，返回的是规范化后的串，不是原始入参
        let invalid = inspect_redirect_uri(&json!("  not a url  "), "");
        assert_eq!(invalid["error"], json!("SPOTIFY_REDIRECT_URI_INVALID"));
        assert_eq!(invalid["value"], json!("not a url"));
    }

    #[test]
    fn file_config_prefers_nested_spotify_block() {
        let config = normalize_file_config(
            &json!({
                "spotify": {
                    "client_id": "abc",
                    "secret": "shh",
                    "scope": "a b",
                    "country": "jp"
                },
                "clientId": "ignored"
            }),
            "cfg.json",
        );
        assert_eq!(config["clientId"], json!("abc"));
        assert_eq!(config["clientSecret"], json!("shh"));
        assert_eq!(config["scopes"], json!(["a", "b"]));
        assert_eq!(config["market"], json!("jp"));
        assert_eq!(config["source"], json!("file"));

        let flat = normalize_file_config(&json!({ "id": "x", "scopes": ["a"] }), "");
        assert_eq!(flat["clientId"], json!("x"));
        assert_eq!(flat["source"], json!(""));
    }

    #[test]
    fn spotify_url_encodes_query_like_url_search_params() {
        let url = spotify_url_with_base(
            "https://api.spotify.com/v1",
            "/search",
            &json!({ "q": "a b", "limit": 5, "offset": 0, "skip": null, "empty": "" }),
        );
        // 空格是 `+` 而不是 `%20`，这是 URLSearchParams 的序列化方式。
        assert_eq!(
            url,
            "https://api.spotify.com/v1/search?q=a+b&limit=5&offset=0"
        );
        // 同名键替换值、位置不变。
        let url = spotify_url_with_base(
            "https://api.spotify.com/v1",
            "/me/tracks?limit=1",
            &json!({ "limit": 50 }),
        );
        assert_eq!(url, "https://api.spotify.com/v1/me/tracks?limit=50");
    }

    #[test]
    fn token_headers_only_include_basic_when_secret_is_used() {
        let config = json!({ "clientId": "id", "clientSecret": "secret" });
        let plain = token_headers(&config, false);
        assert!(plain.get("Authorization").is_none());
        let basic = token_headers(&config, true);
        assert_eq!(basic["Authorization"], json!("Basic aWQ6c2VjcmV0"));
        // 没有 secret 时即使要求也不加。
        let without = token_headers(&json!({ "clientId": "id" }), true);
        assert!(without.get("Authorization").is_none());
    }

    #[test]
    fn error_details_prefers_premium_branch_on_403() {
        let err = json!({
            "statusCode": 403,
            "body": "{\"error\":{\"status\":403,\"message\":\"Active premium subscription required for the owner of the app.\"}}"
        });
        let detail = error_details(&err);
        assert_eq!(detail["error"], json!("SPOTIFY_PREMIUM_REQUIRED"));

        // 纯文本正文也要能进分类分支。
        let err = json!({
            "statusCode": 403,
            "body": "Active premium subscription required"
        });
        let detail = error_details(&err);
        assert_eq!(detail["error"], json!("SPOTIFY_PREMIUM_REQUIRED"));
        assert_eq!(
            detail["spotifyApiMessage"],
            json!("Active premium subscription required")
        );
    }

    #[test]
    fn error_details_marks_revoked_tokens_as_reauth() {
        let detail = error_details(&json!({ "statusCode": 401 }));
        // `reauthRequired` 只看 err.reauthRequired / 错误码 / invalid_grant，
        // 401 只负责把 message 换成「登录已过期」。
        assert_eq!(detail["reauthRequired"], json!(false));
        assert_eq!(detail["error"], json!("SPOTIFY_HTTP_401"));
        assert!(detail["message"].as_str().unwrap().contains("登录已过期"));

        let detail = error_details(&json!({ "body": "{\"error\":\"invalid_grant\"}" }));
        assert_eq!(detail["reauthRequired"], json!(true));
        assert_eq!(detail["error"], json!("invalid_grant"));
    }

    #[test]
    fn error_details_reports_quota_exceeded_and_retry_seconds() {
        let detail = error_details(&json!({
            "statusCode": 429,
            "retryAfter": 12.2,
            "body": "{\"error\":{\"status\":429,\"reason\":\"QUOTA_EXCEEDED\"}}"
        }));
        assert_eq!(detail["quotaExceeded"], json!(true));
        assert_eq!(detail["retryAfterSeconds"], json!(13));
        assert!(detail["message"].as_str().unwrap().contains("配额已用完"));
    }

    #[test]
    fn spotify_image_prefers_the_widest_and_is_stable() {
        assert_eq!(
            spotify_image(&json!([
                { "url": "small", "width": 64 },
                { "url": "big", "width": 640 },
                { "url": "none" },
            ])),
            "big"
        );
        // 宽度相同保留原序。
        assert_eq!(
            spotify_image(&json!([{ "url": "a", "width": 300 }, { "url": "b", "width": 300 }])),
            "a"
        );
        assert_eq!(spotify_image(&json!([{ "width": 300 }])), "");
        assert_eq!(spotify_image(&Value::Null), "");
    }

    #[test]
    fn partner_song_drops_keys_the_upstream_did_not_give() {
        let song = map_partner_song(&json!({ "id": "t1", "name": "曲" }), 0.0, "q").unwrap();
        // `artist` / `album` / `uri` 上游没给 → 整键消失。
        assert!(song.get("artist").is_none());
        assert!(song.get("album").is_none());
        assert!(song.get("uri").is_none());
        assert_eq!(
            song["spotifyUrl"],
            json!("https://open.spotify.com/track/t1")
        );
        assert_eq!(song["duration"], json!(0));
        assert_eq!(song["playbackMode"], json!("recommend-match"));

        // 缺 id 或 name 直接丢。
        assert!(map_partner_song(&json!({ "name": "曲" }), 0.0, "q").is_none());
        assert!(map_partner_song(&json!({ "id": "t1" }), 0.0, "q").is_none());
    }

    #[test]
    fn map_track_joins_artists_and_rejects_local_tracks() {
        let song = map_spotify_track(
            &json!({
                "id": "t1",
                "name": " 曲 ",
                "uri": "spotify:track:t1",
                "duration_ms": 199_600,
                "artists": [{ "id": "a1", "name": "甲" }, { "name": "乙" }, { "id": "a3" }],
                "album": { "name": "集", "images": [{ "url": "cover", "width": 640 }] },
                "external_urls": { "spotify": "https://open.spotify.com/track/t1" }
            }),
            3.0,
            "查询",
        )
        .unwrap();
        assert_eq!(song["name"], json!("曲"));
        // 没有 name 的 artist 被过滤掉。
        assert_eq!(song["artist"], json!("甲 / 乙"));
        assert_eq!(song["cover"], json!("cover"));
        assert_eq!(song["duration"], json!(200));
        assert_eq!(song["durationMs"], json!(199_600));
        assert_eq!(song["spotifyRank"], json!(3));
        assert_eq!(song["spotifyQuery"], json!("查询"));

        assert!(map_spotify_track(
            &json!({ "id": "t", "name": "n", "is_local": true }),
            0.0,
            ""
        )
        .is_none());
    }

    #[test]
    fn dedupe_keeps_first_and_uses_untrimmed_id() {
        let songs = json!([
            { "id": "a", "name": "夜曲", "artist": "甲" },
            { "id": "a", "name": " 夜曲 ", "artist": "甲" },
            { "id": " a ", "name": "夜曲", "artist": "甲" },
            { "name": "没 id" }
        ]);
        let out = dedupe_songs(&songs);
        let list = out.as_array().unwrap();
        // 第 2 条 name 归一后撞键被丢；第 3 条 id 带空格，不算重复；
        // 第 4 条没有 id 但只要 name 在就保留。
        assert_eq!(list.len(), 3);
        assert_eq!(list[0]["id"], json!("a"));
        assert_eq!(list[1]["id"], json!(" a "));
        assert!(list[2].get("id").is_none());
    }

    #[test]
    fn profile_maps_premium_and_unknown_products() {
        let premium = normalize_profile(&json!({
            "id": "u1", "display_name": "Shao", "product": "PREMIUM",
            "images": [{ "url": "pic", "width": 300 }], "country": "CN"
        }));
        assert_eq!(premium["vipType"], json!(1));
        assert_eq!(premium["vipLabel"], json!("Premium"));
        assert_eq!(premium["nickname"], json!("Shao"));
        assert_eq!(premium["avatar"], json!("pic"));

        let unknown = normalize_profile(&json!({}));
        assert_eq!(unknown["product"], json!("unknown"));
        assert_eq!(unknown["nickname"], json!("Spotify"));
        assert_eq!(unknown["vipLabel"], json!("方案未知"));
        assert_eq!(unknown["membershipKnown"], json!(false));

        let free = normalize_profile(&json!({ "product": "free" }));
        assert_eq!(free["vipLabel"], json!("FREE"));
        assert_eq!(free["membershipKnown"], json!(true));
    }

    #[test]
    fn playlist_ownership_accepts_can_edit_flag() {
        let card = map_partner_playlist(
            &json!({ "id": "p1", "name": "单", "ownerUsername": "other", "canEdit": true }),
            &json!("me"),
        )
        .unwrap();
        assert_eq!(card["subscribed"], json!(false));
        assert_eq!(card["shelfPane"], json!("mine"));
        assert_eq!(card["spotifyUri"], json!("spotify:playlist:p1"));
        // `public` 是 undefined → 键不存在。
        assert!(card.get("public").is_none());

        let foreign = map_partner_playlist(&json!({ "id": "p2" }), &json!("me")).unwrap();
        assert_eq!(foreign["name"], json!("Spotify Playlist"));
        assert_eq!(foreign["creator"], json!("Spotify"));
        assert_eq!(foreign["subscribed"], json!(true));
        assert_eq!(foreign["shelfPane"], json!("fav"));
    }

    #[test]
    fn web_playlist_reads_count_from_items_then_tracks() {
        let owned = map_spotify_playlist(
            &json!({
                "id": "p",
                "name": " 我的 ",
                "owner": { "id": "me" },
                "items": { "total": 7 },
                "tracks": { "total": 9 },
                "images": [{ "url": "c" }],
                "public": true
            }),
            &json!({ "id": "me" }),
        )
        .unwrap();
        assert_eq!(owned["trackCount"], json!(7));
        assert_eq!(owned["name"], json!("我的"));
        assert_eq!(owned["public"], json!(true));
        assert_eq!(owned["shelfPane"], json!("mine"));

        let fallback = map_spotify_playlist(
            &json!({ "id": "p", "owner": { "id": "x" }, "tracks": { "total": 9 } }),
            &json!({ "id": "me" }),
        )
        .unwrap();
        assert_eq!(fallback["trackCount"], json!(9));
        assert_eq!(fallback["creator"], json!("x"));
        assert!(fallback.get("public").is_none());
    }

    #[test]
    fn playlist_counts_are_backfilled_by_id_not_position() {
        let lists = json!([
            { "id": "p1", "trackCount": 0 },
            { "id": "p2", "trackCount": 3 }
        ]);
        assert_eq!(playlist_counts_missing(&lists), json!(false));
        assert_eq!(
            playlist_counts_missing(&json!([{ "id": "p1", "trackCount": 0 }])),
            json!(true)
        );

        let (next, filled) = apply_playlist_track_counts(
            &json!([{ "id": "p1", "trackCount": 0 }, { "id": "p2", "trackCount": 3 }]),
            &json!([{ "id": "p2", "tracks": { "total": 3 } }, { "id": "p1", "tracks": { "total": 5 } }]),
        );
        assert_eq!(filled, json!(1));
        assert_eq!(next[0]["trackCount"], json!(5));
        // 已经相等的（p2）不算补，也不动。
        assert_eq!(next[1]["trackCount"], json!(3));
    }

    #[test]
    fn library_uri_accepts_objects_ids_and_full_uris() {
        assert_eq!(
            library_uri(&json!("track"), &json!("abc")),
            "spotify:track:abc"
        );
        assert_eq!(
            library_uri(&json!("album"), &json!("spotify:album:xyz")),
            "spotify:album:xyz"
        );
        // 已经是完整 URI 就原样返回，**不按 type 重建**。
        assert_eq!(
            library_uri(&json!("track"), &json!("spotify:album:xyz")),
            "spotify:album:xyz"
        );
        assert_eq!(
            library_uri(&json!("track"), &json!({ "spotifyId": "s1", "id": "i1" })),
            "spotify:track:s1"
        );
        // 未知 type / 空值 → 空串。
        assert_eq!(library_uri(&json!("bogus"), &json!("abc")), "");
        assert_eq!(library_uri(&json!("track"), &json!("  ")), "");
    }

    #[test]
    fn lrc_timestamp_pads_to_two_digits() {
        assert_eq!(lrc_timestamp(&json!(0)), "[00:00.00]");
        assert_eq!(lrc_timestamp(&json!(65_430)), "[01:05.43]");
        assert_eq!(lrc_timestamp(&json!(-5)), "[00:00.00]");
        assert_eq!(lrc_timestamp(&Value::Null), "[00:00.00]");
    }

    #[test]
    fn lyric_lines_flatten_newlines_and_join_with_lf() {
        let lrc = lyric_lines_to_lrc(&json!([
            { "startMs": 0, "words": " 第一行 " },
            { "startMs": 1500, "words": "跨\n行 " }
        ]));
        assert_eq!(lrc, "[00:00.00]第一行\n[00:01.50]跨 行");
    }

    #[test]
    fn wait_label_switches_to_minutes_at_ninety_seconds() {
        assert_eq!(wait_label(&json!(45)), "45 秒");
        assert_eq!(wait_label(&json!(89)), "89 秒");
        assert_eq!(wait_label(&json!(90)), "2 分钟");
        assert_eq!(wait_label(&json!(1800)), "30 分钟");
        assert_eq!(wait_label(&json!(0)), "1 秒");
    }
}
