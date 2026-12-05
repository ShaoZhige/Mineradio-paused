//! `/api/search` 的出网编排：网易云 `cloudsearch` + 缺封面回填。
//!
//! 加密构造（`build_request`）与字段映射（`map_song_record`）早就在
//! [`crate::netease_request`] / [`crate::netease_mapping`] 里搬完并有回放。这里只补
//! 「拼请求 → 发 → 解出 `result.songs` → 映射 → 补封面」这一层。
//!
//! ## cookie 是可选的
//!
//! 未登录也能搜（只是拿不到个人化结果）。所以这条路由**不碰凭据红线** ——
//! `RequestOptions.cookie` 缺省就是 `null`，`build_request` 会造一个空 Cookie 头。
//! handler 侧只在调用方已登录时把 cookie 传进来。
//!
//! ## `SPECIAL_STATUS_CODES`
//!
//! `NeteaseCloudMusicApi/util/request.js` 把这一组业务码当成功（`status = 200`）：
//! `{201, 302, 400, 502, 800, 801, 802, 803}`。照抄 —— 少一个就会把「需要登录」
//! 之类的正常应答当成失败，前端看到的是整片空列表。
//!
//! ## 与 JS 的一处已知偏差
//!
//! `map_song_record` 已经搬好，但 JS 的 `console.log('[Search] …')` 这类日志不进应答；
//! 这里用 [`SearchIo`] 的回调把「补封面失败」之类的可控信息**不**写进应答 ——
//! JS 的做法是 `console.warn`，不影响返回值。

use serde_json::{json, Map, Value};

use crate::js::js_number;
use crate::netease_mapping::map_song_record;
use crate::netease_request::{build_request, NeteaseConfig, RequestOptions, RequestSeeds};

/// `cloudsearch` 走的 URI。
pub const CLOUDSEARCH_URI: &str = "/api/cloudsearch/pc";

/// `song_detail` 走的 URI（缺封面回填）。
pub const SONG_DETAIL_URI: &str = "/api/v3/song/detail";

/// `SPECIAL_STATUS_CODES`：这组业务码在 `NeteaseCloudMusicApi` 里算成功。
///
/// 出处：`util/request.js` 第 99 行。
pub const SPECIAL_STATUS_CODES: [i64; 8] = [201, 302, 400, 502, 800, 801, 802, 803];

/// 一次上游应答（编排只关心这三样）。
#[derive(Debug, Clone, Default)]
pub struct NeteaseResponse {
    /// `NeteaseCloudMusicApi` 归一化后的 `status`（已按 `SPECIAL_STATUS_CODES` 处理）。
    pub status: i64,
    /// 解析后的 `body`（`api` / `weapi` 都是明文 JSON）。
    pub body: Value,
    /// 传输层失败：超时 / DNS / 连接断开。`Some` 时 `status` 无意义。
    pub error: Option<String>,
}

/// 出网原语 + 加密构造所需的种子。
///
/// 与 [`crate::update_fetch::UpdateIo`] 同一套路子：不加 `Send` 约束。
#[allow(async_fn_in_trait)]
pub trait SearchIo {
    /// 按 `BuiltRequest` 发一次请求，返回归一化后的应答。
    ///
    /// `built.url` / `built.body` / `built.headers` 都已按 JS 的 `createRequest` 造好，
    /// 实现只管发。
    async fn send(&self, built: &crate::netease_request::BuiltRequest) -> NeteaseResponse;

    /// 请求种子（`randomString` 之类）。录制回放用固定种子，生产用随机。
    fn seeds(&self) -> RequestSeeds;

    /// `APP_CONF` 里的域名等常量。
    fn config(&self) -> NeteaseConfig;
}

/// 编排的入参。
#[derive(Debug, Clone)]
pub struct SearchParams {
    pub keywords: String,
    /// `Math.max(1, Math.min(50, Number(limit) || 20))` 之后的 `limit`。
    pub limit: i64,
    pub offset: i64,
    /// 已登录时传 cookie 原文；未登录传 `Value::Null`。
    pub cookie: Value,
    /// `UA` 常量（`server.js` 顶部的 `UA`）。
    pub user_agent: String,
}

impl SearchParams {
    /// 按路由的原始 query 造：`limit` / `offset` 的夹逼全在 JS 里，这里照抄。
    ///
    /// `limit = Math.max(1, Math.min(50, parseInt(q.limit || '20', 10) || 20))`
    /// `offset = Math.max(0, parseInt(q.offset || '0', 10) || 0)`
    pub fn from_query(query: &Map<String, Value>, user_agent: String) -> Self {
        let raw_limit = query.get("limit").and_then(Value::as_str).unwrap_or("20");
        let raw_offset = query.get("offset").and_then(Value::as_str).unwrap_or("0");
        Self {
            keywords: query
                .get("keywords")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            limit: clamp_limit(raw_limit),
            offset: clamp_offset(raw_offset),
            cookie: Value::Null,
            user_agent,
        }
    }
}

/// `parseInt(text, 10) || 20` 再夹到 `1..=50`。
///
/// 🔴 `parseInt` 不是 `Number`：`'12abc'` 得 12、`' 7 '` 得 7、`'abc'` 得 `NaN`（→ 20）。
/// 用 `js_number` 会错（它把 `'12abc'` 判成 NaN）。
fn clamp_limit(raw: &str) -> i64 {
    let parsed = node_parse_int(raw);
    // `parseInt(...) || 20`：0 与 NaN 都落到 20。
    let value = if parsed == 0.0 { 20.0 } else { parsed };
    let value = if value.is_nan() { 20.0 } else { value };
    value.clamp(1.0, 50.0) as i64
}

/// `parseInt(text, 10) || 0` 再夹到 `>= 0`。
fn clamp_offset(raw: &str) -> i64 {
    let parsed = node_parse_int(raw);
    let value = if parsed.is_nan() || parsed == 0.0 {
        0.0
    } else {
        parsed
    };
    value.max(0.0) as i64
}

/// 复刻 `parseInt(text, 10)` 的公开入口（供 `netease_album` 等处复用）。
pub fn node_parse_int_public(text: &str) -> f64 {
    node_parse_int(text)
}

/// 复刻 `parseInt(text, 10)`：跳过前导空白、可带符号、读到非数字为止。
///
/// 只处理十进制（调用点都是 `parseInt(x, 10)`），不做 `0x` 前缀。
fn node_parse_int(text: &str) -> f64 {
    let trimmed = text.trim_start_matches(crate::js::is_js_whitespace);
    let mut chars = trimmed.chars().peekable();
    let mut sign = 1.0;
    if let Some(&first) = chars.peek() {
        if first == '-' || first == '+' {
            sign = if first == '-' { -1.0 } else { 1.0 };
            chars.next();
        }
    }
    let mut digits = String::new();
    for ch in chars {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            break;
        }
    }
    if digits.is_empty() {
        return f64::NAN;
    }
    // `parseInt` 允许超长数字（返回 Infinity 量级的近似），这里按 f64 解析即可。
    match digits.parse::<f64>() {
        Ok(value) => sign * value,
        Err(_) => f64::NAN,
    }
}

/// `cloudsearch({ keywords, limit, offset, cookie })` 构造出的响应归一化结果。
///
/// 只保留编排用得到的两项：`songs` 数组与 `status`。
fn normalize_cloudsearch_response(response: &NeteaseResponse) -> Result<(i64, Vec<Value>), String> {
    // 传输层失败：`answer.status = 502; answer.body = { code: 502, msg }`。
    // 传输层抛错：`NeteaseCloudMusicApi` 的 `.catch` 会 `reject({status:502, body})`，
    // 于是 `cloudsearch(...)` **抛异常**，`handleSearch` 不接 → 冒泡到路由的 catch → 500。
    // 所以这里给 `Err`，不是「返回 502 空列表」。
    if let Some(error) = &response.error {
        return Err(error.clone());
    }
    let body = &response.body;
    // `answer.body.code` 存在就转 Number。
    let code = body
        .get("code")
        .map(js_number)
        .filter(|value| !value.is_nan());
    // `answer.status = Number(answer.body.code || res.status)`
    let mut status = match code {
        Some(value) if value != 0.0 => value as i64,
        _ => response.status,
    };
    // `if (SPECIAL_STATUS_CODES.has(answer.body.code)) answer.status = 200`
    if let Some(value) = code {
        let as_int = value as i64;
        if SPECIAL_STATUS_CODES.contains(&as_int) {
            status = 200;
        }
    }
    // `answer.status = answer.status > 100 && answer.status < 600 ? answer.status : 400`
    let status = if status > 100 && status < 600 {
        status
    } else {
        400
    };
    if status != 200 {
        return Ok((status, Vec::new()));
    }
    // `result.body && result.body.result && result.body.result.songs ? result.body.result.songs : []`
    //
    // 🔴 这里判的是 **truthy**，不是「是数组」。所以 `songs: 'nope'` 会原样取出来，
    // 紧接着 `songs.map(...)` 抛 `TypeError: songs.map is not a function`。
    // 照抄这个行为 —— 给空数组是"更友好"，但那与 JS 不同，前端拿到的会是 500 vs 空列表。
    let raw = body
        .get("result")
        .and_then(|result| result.get("songs"))
        .cloned()
        .unwrap_or(Value::Null);
    let raw = if crate::js::js_truthy(&raw) {
        raw
    } else {
        Value::Array(Vec::new())
    };
    match raw {
        Value::Array(songs) => Ok((status, songs)),
        _ => Err("songs.map is not a function".to_string()),
    }
}

/// `handleSearch` 的纯编排部分：构造请求 → 发送 → 映射 → 补封面。
///
/// 返回映射后的歌曲数组；上游失败时返回空数组（JS 是 `throw`，路由层 catch 成 500 ——
/// 这里把「失败」也表达成返回值，由调用方决定状态码，见 [`search_with_status`]）。
pub async fn search<I: SearchIo>(io: &I, params: &SearchParams) -> Result<Vec<Value>, String> {
    let (_, songs) = search_with_status(io, params).await?;
    Ok(songs)
}

/// 带状态的版本：`(status, songs)`。`status != 200` 时 `songs` 为空。
///
/// `Err` 只在**上游应答形态非法**时出现（`songs` 不是数组 → JS 的
/// `TypeError: songs.map is not a function`），路由层把它 catch 成 500。
pub async fn search_with_status<I: SearchIo>(
    io: &I,
    params: &SearchParams,
) -> Result<(i64, Vec<Value>), String> {
    let seeds = io.seeds();
    let config = io.config();
    // `cloudsearch` 的 data：`{ s, type: 1, limit, offset, total: true }`
    let data = json!({
        "s": params.keywords,
        "type": 1,
        "limit": params.limit,
        "offset": params.offset,
        "total": true,
    });
    // `createOption(query)`：`crypto` 缺省 → `''` → 走 `api`（非加密）。
    let options = RequestOptions {
        crypto: String::new(),
        cookie: params.cookie.clone(),
        ua: params.user_agent.clone(),
        real_ip: String::new(),
        e_r: None,
        domain: String::new(),
        check_token: false,
        headers: Vec::new(),
    };
    let built = build_request(CLOUDSEARCH_URI, &data, &options, &seeds, &config);
    let response = io.send(&built).await;
    let (status, songs) = normalize_cloudsearch_response(&response)?;
    if status != 200 {
        return Ok((status, Vec::new()));
    }

    let mut mapped: Vec<Value> = songs.iter().map(map_song_record).collect();

    // 兜底：补齐缺失的封面（`missing = mapped.filter(s => !s.cover).map(s => s.id)`）。
    // `missing = mapped.filter(s => !s.cover).map(s => s.id)`
    //
    // 🔴 **不过滤空 id**：`mapSongRecord(null)` 产出的 `id` 是 `undefined`，
    // 它照样进 `missing`，于是 `missing.join(',')` 会带出前导逗号（`',1005'`）。
    // 看着像 bug，但那是 JS 的实际行为 —— 少一次过滤就与线上不同。
    let missing: Vec<String> = mapped
        .iter()
        .filter(|song| {
            // `!s.cover`：cover 是空串 / 缺键 / null 都算「没有封面」。
            !crate::js::js_truthy(&song.get("cover").cloned().unwrap_or(Value::Null))
        })
        .map(|song| {
            song.get("id")
                .map(crate::js::js_string)
                // 缺键在 JS 里是 `undefined`，`[undefined].join(',')` 给空串。
                .unwrap_or_default()
        })
        .collect();
    if !missing.is_empty() {
        // `song_detail({ ids: missing.join(','), cookie })`
        let detail_data = json!({ "ids": missing.join(",") });
        let detail_options = RequestOptions {
            crypto: String::new(),
            cookie: params.cookie.clone(),
            ua: params.user_agent.clone(),
            real_ip: String::new(),
            e_r: None,
            domain: String::new(),
            check_token: false,
            headers: Vec::new(),
        };
        let detail_built = build_request(
            SONG_DETAIL_URI,
            &detail_data,
            &detail_options,
            &seeds,
            &config,
        );
        let detail_response = io.send(&detail_built).await;
        // `try { … } catch (e) { console.warn('backfill failed') }` —— 回填失败**不影响**结果。
        if detail_response.error.is_none() {
            let id_to_pic = song_detail_pictures(&detail_response.body);
            mapped = mapped
                .into_iter()
                .map(|song| {
                    let has_cover = song
                        .get("cover")
                        .and_then(Value::as_str)
                        .map(|cover| !cover.is_empty())
                        .unwrap_or(false);
                    if has_cover {
                        return song;
                    }
                    let key = song.get("id").map(crate::js::js_string).unwrap_or_default();
                    let pic = id_to_pic.get(&key).cloned().unwrap_or_default();
                    match song {
                        Value::Object(mut map) => {
                            map.insert("cover".to_string(), Value::String(pic));
                            Value::Object(map)
                        }
                        other => other,
                    }
                })
                .collect();
        }
    }
    Ok((status, mapped))
}

/// `song_detail` 应答 → `{ id: picUrl }`。
///
/// `(s.al && s.al.picUrl) || (s.album && s.album.picUrl) || ''`
fn song_detail_pictures(body: &Value) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let songs = body
        .get("songs")
        .and_then(|songs| songs.as_array())
        .cloned()
        .unwrap_or_default();
    for song in songs {
        let pick = |path: &[&str]| -> Option<String> {
            let mut cursor = &song;
            for key in path {
                cursor = cursor.get(key)?;
            }
            cursor.as_str().map(str::to_string)
        };
        let pic = pick(&["al", "picUrl"])
            .or_else(|| pick(&["album", "picUrl"]))
            .unwrap_or_default();
        if pic.is_empty() {
            continue;
        }
        let id = song.get("id").map(crate::js::js_string).unwrap_or_default();
        out.insert(id, pic);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `parseInt(text, 10)` 与 `Number(text)` 不同：`'12abc'` 前者 12、后者 NaN。
    #[test]
    fn node_parse_int_stops_at_first_non_digit() {
        assert_eq!(node_parse_int("12abc"), 12.0);
        assert_eq!(node_parse_int(" 7 "), 7.0);
        assert_eq!(node_parse_int("-3xyz"), -3.0);
        assert_eq!(node_parse_int("+5"), 5.0);
        assert!(node_parse_int("abc").is_nan());
        assert!(node_parse_int("").is_nan());
        assert_eq!(node_parse_int("0"), 0.0);
    }

    /// `limit` 的夹逼：`parseInt || 20` 再 `max(1, min(50, ·))`。
    #[test]
    fn limit_is_clamped_like_the_js_route() {
        assert_eq!(clamp_limit("20"), 20);
        assert_eq!(clamp_limit("0"), 20, "0 是 falsy → 20");
        assert_eq!(clamp_limit("abc"), 20, "NaN → 20");
        assert_eq!(clamp_limit("99"), 50, "上限 50");
        assert_eq!(clamp_limit("-5"), 1, "下限 1");
        assert_eq!(clamp_limit("12abc"), 12, "parseInt 截断");
        assert_eq!(clamp_limit(""), 20);
    }

    /// `offset` 的夹逼：`parseInt || 0` 再 `max(0, ·)`。
    #[test]
    fn offset_is_clamped_like_the_js_route() {
        assert_eq!(clamp_offset("0"), 0);
        assert_eq!(clamp_offset("-5"), 0, "下限 0");
        assert_eq!(clamp_offset("abc"), 0);
        assert_eq!(clamp_offset("40"), 40);
        assert_eq!(clamp_offset(""), 0);
    }

    /// `SPECIAL_STATUS_CODES` 里的码算成功，其余非 200 算失败。
    #[test]
    fn special_status_codes_are_treated_as_success() {
        for code in SPECIAL_STATUS_CODES {
            let response = NeteaseResponse {
                status: 200,
                body: json!({ "code": code, "result": { "songs": [{ "id": 1, "name": "x" }] } }),
                error: None,
            };
            let (status, songs) = normalize_cloudsearch_response(&response).expect("合法应答");
            assert_eq!(status, 200, "code {code} 应当算成功");
            assert_eq!(songs.len(), 1, "code {code} 应当带出 songs");
        }
        // 非特殊码 → 失败，songs 为空。
        let response = NeteaseResponse {
            status: 200,
            body: json!({ "code": 301, "result": { "songs": [{ "id": 1 }] } }),
            error: None,
        };
        let (status, songs) = normalize_cloudsearch_response(&response).expect("合法应答");
        assert_eq!(status, 301);
        assert!(songs.is_empty());
    }

    /// `result.songs` 缺失 / 为 null → 空数组。
    #[test]
    fn missing_songs_yields_empty_list() {
        for body in [
            json!({ "code": 200 }),
            json!({ "code": 200, "result": {} }),
            json!({ "code": 200, "result": { "songs": null } }),
        ] {
            let response = NeteaseResponse {
                status: 200,
                body,
                error: None,
            };
            let (status, songs) = normalize_cloudsearch_response(&response).expect("合法应答");
            assert_eq!(status, 200);
            assert!(songs.is_empty(), "应当给空数组");
        }
    }

    /// `songs` 是 truthy 但**不是数组** → 复刻 JS 的 `TypeError: songs.map is not a function`。
    ///
    /// JS 的取值是 `result.songs ? result.songs : []`（判 truthy 不判数组），紧接着
    /// `.map()` 就炸。给空数组是"更友好"，但那与 JS 不同 —— 前端拿到的是 500 vs 空列表。
    #[test]
    fn non_array_songs_reproduces_the_js_type_error() {
        for body in [
            json!({ "code": 200, "result": { "songs": "nope" } }),
            json!({ "code": 200, "result": { "songs": 42 } }),
            json!({ "code": 200, "result": { "songs": {} } }),
            json!({ "code": 200, "result": { "songs": true } }),
        ] {
            let response = NeteaseResponse {
                status: 200,
                body,
                error: None,
            };
            let error =
                normalize_cloudsearch_response(&response).expect_err("非数组 songs 应当报错");
            assert_eq!(error, "songs.map is not a function");
        }
    }
}
