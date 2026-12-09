//! 播客三条路由的编排：`/api/podcast/search`、`/api/podcast/my`、
//! `/api/podcast/my/items`。
//!
//! 映射函数（`mapPodcastRadio` / `mapPodcastCollectionRadio` / `mapPodcastVoice` /
//! `firstArrayFrom` / `podcastCollectionMeta`）在上一批已经搬进
//! [`crate::podcast_mapping`](crate::podcast_mapping)，这里只做**编排**。
//!
//! | 上游 | URI | 加密 | 谁在用 |
//! |---|---|---|---|
//! | `cloudsearch` (type 1009) | `/api/cloudsearch/pc` | **eapi**（`createOption(query)` 不给 crypto） | `podcast/search` |
//! | `dj_sublist` | `/api/djradio/get/subed` | weapi | `my` / `my/items` 的 `collect` |
//! | `user_audio` | `/api/djradio/get/byuser` | weapi | `created` |
//! | `dj_paygift` | `/api/djradio/home/paygift/list` | weapi | `paid`（`my/items` 可传） |
//! | `sati_resource_sub_list` | `/api/voice/sati/resource/sub/list` | **eapi** | `liked` 首选 |
//! | `record_recent_voice` | `/api/play-record/voice/list` | weapi | `liked` 兜底 |
//!
//! ## 照抄 JS 的六处
//!
//! 1. **`my` 与 `my/items` 未登录是 200，不是 401**（与 `/api/user/playlists` 一致，
//!    与订阅那四条相反）。`my` 回三条空集合的 meta，`my/items` 回 `{loggedIn:false, items:[]}`。
//! 2. **`my` 的三路是 `Promise.all`**，每路自己 `try/catch` —— 单条上游挂掉只让那一条
//!    变空集合，不影响另外两条，整体仍是 200。
//! 3. **`my/items` 没有那层 try/catch**：上游 reject 直接冒泡 → 500
//!    `{error: undefined, items: []}`（`error` 键在序列化时消失）。
//! 4. **`liked` 分支的两级兜底都吞异常**（`sati` 失败换 `record_recent_voice`，再失败就空），
//!    所以这一路**永远不会让请求失败**。
//! 5. **clamp 在 `fetchMyPodcastItems` 里**，不在路由里：
//!    `limit = max(8, min(60, Number(limit) || 30))`、`offset = max(0, Number(offset) || 0)`。
//!    于是 `my` 传 12、`my/items` 传 48，都被这层夹一遍。
//! 6. **`sati_resource_sub_list` 完全不吃 `limit` / `offset`**（data 是空对象），
//!    所以 `liked` 那一页的条数跟传进来的 limit 无关。

use serde_json::{json, Map, Value};

use crate::js::{js_parse_int, js_truthy};
use crate::netease_playlist_edit::{api_status, EditResponse as ApiResponse};
use crate::netease_request::{
    build_request, BuiltRequest, NeteaseConfig, RequestOptions, RequestSeeds,
};
use crate::podcast_mapping::{
    first_array_from, map_podcast_collection_radio, map_podcast_radio, map_podcast_voice,
    podcast_collection_meta,
};

/// `cloudsearch`。
pub const CLOUDSEARCH_URI: &str = "/api/cloudsearch/pc";
/// `dj_sublist`。
pub const DJ_SUBLIST_URI: &str = "/api/djradio/get/subed";
/// `user_audio`。
pub const USER_AUDIO_URI: &str = "/api/djradio/get/byuser";
/// `dj_paygift`。
pub const DJ_PAYGIFT_URI: &str = "/api/djradio/home/paygift/list";
/// `sati_resource_sub_list`。
pub const SATI_SUB_LIST_URI: &str = "/api/voice/sati/resource/sub/list";
/// `record_recent_voice`。
pub const RECENT_VOICE_URI: &str = "/api/play-record/voice/list";

/// 播客电台在 `cloudsearch` 里的类型码。
pub const PODCAST_SEARCH_TYPE: i64 = 1009;

#[allow(async_fn_in_trait)]
pub trait PodcastIo {
    fn seeds(&self) -> RequestSeeds;
    fn config(&self) -> NeteaseConfig;
    async fn send(&self, built: &BuiltRequest) -> Result<ApiResponse, String>;
}

/// `/api/podcast/search` 的入参。
#[derive(Debug, Clone, Default)]
pub struct PodcastSearchRequest<'a> {
    pub keywords: &'a str,
    /// `url.searchParams.get('limit')` 的原文 —— clamp 在 [`clamp_search_limit`] 里做，
    /// 放进 core 是为了让回放能覆盖 `max(6, min(30, parseInt || 18))` 这条链。
    pub query_limit: Option<&'a str>,
    pub cookie: &'a str,
}

/// `/api/podcast/my` 的入参。
#[derive(Debug, Clone, Default)]
pub struct PodcastMyRequest<'a> {
    pub logged_in: bool,
    pub user_id: Value,
    pub cookie: &'a str,
}

/// `/api/podcast/my/items` 的入参。
#[derive(Debug, Clone, Default)]
pub struct PodcastMyItemsRequest<'a> {
    pub logged_in: bool,
    pub user_id: Value,
    pub query_key: Option<&'a str>,
    pub query_limit: Option<&'a str>,
    pub query_offset: Option<&'a str>,
    pub cookie: &'a str,
}

fn options(crypto: &str, cookie: &str) -> RequestOptions {
    RequestOptions {
        crypto: crypto.to_string(),
        cookie: if cookie.is_empty() {
            Value::Null
        } else {
            Value::String(cookie.to_string())
        },
        ua: String::new(),
        real_ip: String::new(),
        e_r: None,
        domain: String::new(),
        check_token: false,
        headers: Vec::new(),
    }
}

/// `cloudsearch({ keywords, type: 1009, limit, offset: 0, total: true })`。
///
/// `createOption(query)` 没给 crypto → `''` → `APP_CONF.encrypt` 为真 → **eapi**。
pub fn build_podcast_search_request(
    keywords: &str,
    limit: i64,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = json!({
        "s": keywords,
        "type": PODCAST_SEARCH_TYPE,
        "limit": limit,
        "offset": 0,
        "total": true,
    });
    build_request(CLOUDSEARCH_URI, &data, &options("", cookie), seeds, config)
}

/// `dj_sublist({ limit, offset })`。
pub fn build_dj_sublist_request(
    limit: i64,
    offset: i64,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = json!({ "limit": limit, "offset": offset, "total": true });
    build_request(
        DJ_SUBLIST_URI,
        &data,
        &options("weapi", cookie),
        seeds,
        config,
    )
}

/// `user_audio({ uid })` —— **不吃 limit / offset**。
pub fn build_user_audio_request(
    uid: &Value,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = json!({ "userId": uid.clone() });
    build_request(
        USER_AUDIO_URI,
        &data,
        &options("weapi", cookie),
        seeds,
        config,
    )
}

/// `dj_paygift({ limit, offset })` —— `_nmclfl: 1` 是上游要求的埋点字段。
pub fn build_dj_paygift_request(
    limit: i64,
    offset: i64,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = json!({ "limit": limit, "offset": offset, "_nmclfl": 1 });
    build_request(
        DJ_PAYGIFT_URI,
        &data,
        &options("weapi", cookie),
        seeds,
        config,
    )
}

/// `sati_resource_sub_list({})` —— **eapi**，data 是空对象。
pub fn build_sati_sub_list_request(
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    build_request(
        SATI_SUB_LIST_URI,
        &json!({}),
        &options("", cookie),
        seeds,
        config,
    )
}

/// `record_recent_voice({ limit })`。
pub fn build_recent_voice_request(
    limit: i64,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = json!({ "limit": limit });
    build_request(
        RECENT_VOICE_URI,
        &data,
        &options("weapi", cookie),
        seeds,
        config,
    )
}

/// `Math.max(8, Math.min(60, Number(limit) || 30))` —— 未登录时这是唯一生效的 clamp。
pub fn clamp_podcast_limit(limit: f64) -> i64 {
    // `Number(x) || 30`：NaN / 0 都落 30。
    let base = if limit.is_nan() || limit == 0.0 {
        30.0
    } else {
        limit
    };
    let clamped = base.clamp(8.0, 60.0);
    clamped as i64
}

/// `Math.max(0, Number(offset) || 0)`。
pub fn clamp_podcast_offset(offset: f64) -> i64 {
    let base = if offset.is_nan() || offset == 0.0 {
        0.0
    } else {
        offset
    };
    let clamped = base.max(0.0);
    clamped as i64
}

/// `fetchMyPodcastItems(key, info, limit, offset)` 的返回：`{ itemType, items }`。
///
/// `Err` = collect / created / paid 三条的主上游 reject（`liked` 分支自己吞掉异常，
/// 永远 `Ok`）。
async fn fetch_my_podcast_items<I: PodcastIo>(
    io: &I,
    key: &str,
    user_id: &Value,
    limit_raw: f64,
    offset_raw: f64,
    cookie: &str,
) -> Result<Value, String> {
    let limit = clamp_podcast_limit(limit_raw);
    let offset = clamp_podcast_offset(offset_raw);
    let seeds = io.seeds();
    let config = io.config();

    match key {
        "collect" => {
            let built = build_dj_sublist_request(limit, offset, cookie, &seeds, &config);
            let body = send_ok(io.send(&built).await)?;
            let raw = first_array_from(&body, &json!(["djRadios", "djradios", "radios", "data"]));
            Ok(json!({
                "itemType": "radio",
                "items": map_collection_items(&raw, key),
            }))
        }
        "created" => {
            let built = build_user_audio_request(user_id, cookie, &seeds, &config);
            let body = send_ok(io.send(&built).await)?;
            let raw = first_array_from(&body, &json!(["data", "djRadios", "djradios", "radios"]));
            Ok(json!({
                "itemType": "radio",
                "items": map_collection_items(&raw, key),
            }))
        }
        "paid" => {
            let built = build_dj_paygift_request(limit, offset, cookie, &seeds, &config);
            let body = send_ok(io.send(&built).await)?;
            let raw = first_array_from(&body, &json!(["data", "djRadios", "djradios", "radios"]));
            Ok(json!({
                "itemType": "radio",
                "items": map_collection_items(&raw, key),
            }))
        }
        "liked" => {
            // 两级兜底，两层 `try/catch` 都吞异常 —— 这一路永远不会失败。
            let mut raw = Vec::new();
            let built = build_sati_sub_list_request(cookie, &seeds, &config);
            if let Ok(response) = io.send(&built).await {
                if api_status(&response) == 200.0 {
                    let found =
                        first_array_from(&response.body, &json!(["data", "resources", "list"]));
                    raw = found.as_array().cloned().unwrap_or_default();
                }
            }
            if raw.is_empty() {
                let built = build_recent_voice_request(limit, cookie, &seeds, &config);
                if let Ok(response) = io.send(&built).await {
                    if api_status(&response) == 200.0 {
                        let found =
                            first_array_from(&response.body, &json!(["data", "list", "resources"]));
                        raw = found.as_array().cloned().unwrap_or_default();
                    }
                }
            }
            let items: Vec<Value> = raw
                .iter()
                .map(map_podcast_voice)
                .filter(|item| {
                    js_truthy(item.get("id").unwrap_or(&Value::Null))
                        && js_truthy(item.get("name").unwrap_or(&Value::Null))
                })
                .collect();
            Ok(json!({ "itemType": "voice", "items": items }))
        }
        _ => Ok(json!({ "itemType": "radio", "items": [] })),
    }
}

/// `raw.map(mapPodcastCollectionRadio).filter(x => x.id)`
fn map_collection_items(raw: &Value, key: &str) -> Value {
    let key = Value::String(key.to_string());
    let items: Vec<Value> = raw
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| map_podcast_collection_radio(row, &key))
                .filter(|item| js_truthy(item.get("id").unwrap_or(&Value::Null)))
                .collect()
        })
        .unwrap_or_default();
    Value::Array(items)
}

/// 把一次 `send` 的结果折成「模块能用的 body」。
///
/// `Err` = reject（`request.js` 的非 200 或传输失败）—— 调用方决定是吞还是冒泡。
fn send_ok(result: Result<ApiResponse, String>) -> Result<Value, String> {
    match result {
        Ok(response) => {
            if api_status(&response) == 200.0 {
                Ok(response.body)
            } else {
                Err("rejected".to_string())
            }
        }
        Err(message) => Err(message),
    }
}

/// 路由那层：`Math.max(6, Math.min(30, parseInt(get('limit') || '18', 10) || 18))`。
pub fn clamp_search_limit(query_limit: Option<&str>) -> i64 {
    let text = query_limit.filter(|text| !text.is_empty()).unwrap_or("18");
    let parsed = js_parse_int(text, 10);
    // `parseInt(...) || 18` —— NaN 与 0 都是 falsy。
    let base = if parsed.is_nan() || parsed == 0.0 {
        18.0
    } else {
        parsed
    };
    base.clamp(6.0, 30.0) as i64
}

/// `/api/podcast/search`。
pub async fn handle_podcast_search<I: PodcastIo>(
    io: &I,
    request: &PodcastSearchRequest<'_>,
) -> (Value, u16) {
    // `const kw = String(get('keywords') || '').trim(); if (!kw) → 200 { podcasts: [] }`
    let keywords = request.keywords.trim();
    if keywords.is_empty() {
        return (json!({ "podcasts": [] }), 200);
    }
    let limit = clamp_search_limit(request.query_limit);

    let built =
        build_podcast_search_request(keywords, limit, request.cookie, &io.seeds(), &io.config());
    let body = match send_ok(io.send(&built).await) {
        Ok(body) => body,
        // `catch (err)` 的 `err.message` 是 undefined → `error` 键消失。
        Err(_) => return (json!({ "podcasts": [] }), 500),
    };

    // `const result = (r.body && r.body.result) || {};`
    let result = match body.get("result") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => json!({}),
    };
    // `result.djRadios || result.djradios || result.radios || []`
    let raw = ["djRadios", "djradios", "radios"]
        .iter()
        .find_map(|key| match result.get(*key) {
            Some(value) if js_truthy(value) => Some(value.clone()),
            _ => None,
        })
        .unwrap_or_else(|| json!([]));

    let podcasts: Vec<Value> = raw
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(map_podcast_radio)
                .filter(|item| js_truthy(item.get("id").unwrap_or(&Value::Null)))
                .collect()
        })
        .unwrap_or_default();

    // `total: result.djRadiosCount || result.djradiosCount || podcasts.length`
    let total = ["djRadiosCount", "djradiosCount"]
        .iter()
        .find_map(|key| match result.get(*key) {
            Some(value) if js_truthy(value) => Some(value.clone()),
            _ => None,
        })
        .unwrap_or_else(|| json!(podcasts.len()));

    (json!({ "podcasts": podcasts, "total": total }), 200)
}

/// `/api/podcast/my`：三条集合的 meta，未登录回三条空集合（**200**）。
pub async fn handle_podcast_my<I: PodcastIo>(
    io: &I,
    request: &PodcastMyRequest<'_>,
) -> (Value, u16) {
    if !request.logged_in || !js_truthy(&request.user_id) {
        // `['collect','created','liked'].map(k => podcastCollectionMeta(k, []))`
        let empty: Vec<Value> = ["collect", "created", "liked"]
            .iter()
            .map(|key| podcast_collection_meta(&json!(key), &json!([])))
            .collect();
        return (json!({ "loggedIn": false, "collections": empty }), 200);
    }

    // JS 是 `Promise.all`；三条互不依赖，串行在语义上等价（单条失败只影响它自己）。
    let mut collections = Vec::new();
    for key in ["collect", "created", "liked"] {
        let meta = match fetch_my_podcast_items(
            io,
            key,
            &request.user_id,
            12.0,
            0.0,
            request.cookie,
        )
        .await
        {
            Ok(data) => {
                podcast_collection_meta(&json!(key), data.get("items").unwrap_or(&Value::Null))
            }
            // `catch (e) { console.warn(...); return podcastCollectionMeta(key, []) }`
            Err(_) => podcast_collection_meta(&json!(key), &json!([])),
        };
        collections.push(meta);
    }
    (json!({ "loggedIn": true, "collections": collections }), 200)
}

/// `/api/podcast/my/items`：单条集合的完整列表，未登录回空（**200**）。
///
/// ⚠️ 这里**没有** `my` 那层 try/catch：上游 reject 直接 500（`error` 键消失）。
pub async fn handle_podcast_my_items<I: PodcastIo>(
    io: &I,
    request: &PodcastMyItemsRequest<'_>,
) -> (Value, u16) {
    if !request.logged_in || !js_truthy(&request.user_id) {
        return (json!({ "loggedIn": false, "items": [] }), 200);
    }

    // `String(get('key') || 'collect')`
    let key = match request.query_key {
        Some(text) if !text.is_empty() => text.to_string(),
        _ => "collect".to_string(),
    };
    // `parseInt(get('limit') || '48', 10) || 48`
    let limit = request
        .query_limit
        .filter(|text| !text.is_empty())
        .map(|text| js_parse_int(text, 10))
        .unwrap_or(48.0);
    // `parseInt(...) || 48`：NaN 与 0 都是 falsy，落 48。
    let limit = if limit == 0.0 || limit.is_nan() {
        48.0
    } else {
        limit
    };
    // `parseInt(get('offset') || '0', 10) || 0`
    let offset = request
        .query_offset
        .filter(|text| !text.is_empty())
        .map(|text| js_parse_int(text, 10))
        .unwrap_or(0.0);
    let offset = if offset.is_nan() || offset == 0.0 {
        0.0
    } else {
        offset
    };

    let data =
        match fetch_my_podcast_items(io, &key, &request.user_id, limit, offset, request.cookie)
            .await
        {
            Ok(data) => data,
            // `sendJSON(res, { error: err.message, items: [] }, 500)` —— `err.message` 是
            // `undefined`，`error` 键消失；**也没有 `loggedIn`**。
            Err(_) => return (json!({ "items": [] }), 500),
        };

    let items = data.get("items").cloned().unwrap_or_else(|| json!([]));
    let mut payload = Map::new();
    payload.insert("loggedIn".to_string(), json!(true));
    payload.insert("key".to_string(), json!(key));
    // `...podcastCollectionMeta(key, data.items || [])`
    if let Value::Object(meta) = podcast_collection_meta(&json!(key), &items) {
        for (field, value) in meta {
            payload.insert(field, value);
        }
    }
    payload.insert(
        "itemType".to_string(),
        data.get("itemType").cloned().unwrap_or(Value::Null),
    );
    payload.insert("items".to_string(), items);
    (Value::Object(payload), 200)
}
