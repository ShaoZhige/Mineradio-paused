//! 四条「订阅 / 点赞」写路由：`/api/album/subscribe`、
//! `/api/album/subscribe/check`、`/api/playlist/subscribe`、`/api/song/comments/like`。
//!
//! 四条形状高度一致：过 `requireLogin` → 取 id → 调一条上游 → 回
//! `{ provider: 'netease', …, success: code === 200, code, body }`。差异全在参数
//! 取值链与加密方式上。
//!
//! | 上游 | URI | 加密 | 谁在用 |
//! |---|---|---|---|
//! | `album_sub` | `/api/album/sub` 或 `/api/album/unsub` | **weapi** | `/api/album/subscribe` |
//! | `album_sublist` | `/api/album/sublist` | **weapi** | `/api/album/subscribe/check` |
//! | `playlist_subscribe` | `/api/playlist/subscribe` 或 `…/unsubscribe` | **eapi** | `/api/playlist/subscribe` |
//! | `comment_like` | `/api/v1/comment/like` 或 `…/unlike` | **weapi** | `/api/song/comments/like` |
//!
//! ## 照抄 JS 的六处
//!
//! 1. **三真一假的「否定」语义**：`subscribed` / `liked` 都是
//!    `String(x != null ? x : (query || 'true')) !== 'false'`。于是 `false` → 取消，
//!    `0` / `''` / `'no'` 全部**算订阅**（`String(0)` 是 `'0'`，不等于 `'false'`）。
//! 2. **`playlist_subscribe` 落 eapi**（显式实参），且 `t === 1` 时 data 带
//!    `checkToken: APP_CONF.checkToken`（路由没传 query 的 checkToken，所以永远是常量），
//!    同时 `query.checkToken = true` 让请求头带上 `X-antiCheatToken`。其余三条是 weapi，
//!    **不带**那个头。
//! 3. **`comment_like` 的 `type` 是数字 0 → `R_SO_4_`**，`threadId` 是字符串拼接
//!    `R_SO_4_` + id（`0` 会变成 `'0'`，不做数字运算）。`query.type == 'A_EV_2_'`
//!    那条分支在本路由不会命中（路由恒传 0）。
//! 4. **`cid` 的 query 键只有 `commentId`**：body 里认 `commentId` 与 `cid` 两个，
//!    query 只认 `commentId`。写成 `?cid=` 是取不到的。
//! 5. **`subscribed/check` 的翻页**最多 8 页、`offset += rows.length`（不是 50），
//!    退出条件是 `!body.hasMore || rows.length < 50`。`rows` 取
//!    `Array.isArray(body.data) ? body.data : (body.albums || [])` —— `albums` 不是数组时
//!    `forEach` 会抛，JS 就是这样（catch → 500）。
//! 6. **`album/subscribe/check` 未登录是 401**，但**空 ids 是 200 + `subscribed: {}`**
//!    —— 登录判在参数校验之前。
//!
//! ## 与 `netease_playlist_edit` 的关系
//!
//! [`api_status`] 与 [`normalize_api_code`] 是 `request.js` 的**通用**语义，上一刀把它们
//! 写在了 [`crate::netease_playlist_edit`] 里。这里直接借过来，不再复制一份（复制就会漂移）。
//! 后续若要抽出独立模块，改动只在这两处 import。
//!
//! ⚠️ **失败回包没有 `error` 键**：`request.js` reject 出来的是 `{status, body, cookie}`，
//! 没有 `message`；路由 `catch` 里写的是 `error: err.message` —— 于是
//! `JSON.stringify({ error: undefined })` 把键整个丢掉。回包只剩
//! `{provider, success: false}`。别"顺手补"一个文案。

use serde_json::{json, Map, Value};

use crate::js::{js_string, js_truthy, json_number};
use crate::netease_playlist_edit::{api_status, normalize_api_code, EditResponse as ApiResponse};
use crate::netease_request::{
    build_request, BuiltRequest, NeteaseConfig, RequestOptions, RequestSeeds, CHECK_TOKEN,
};

/// `album_sub.js`：收藏。
pub const ALBUM_SUB_URI: &str = "/api/album/sub";
/// `album_sub.js`：取消收藏。
pub const ALBUM_UNSUB_URI: &str = "/api/album/unsub";
/// `album_sublist.js`。
pub const ALBUM_SUBLIST_URI: &str = "/api/album/sublist";
/// `playlist_subscribe.js`：订阅。
pub const PLAYLIST_SUBSCRIBE_URI: &str = "/api/playlist/subscribe";
/// `playlist_subscribe.js`：取消订阅。
pub const PLAYLIST_UNSUBSCRIBE_URI: &str = "/api/playlist/unsubscribe";
/// `comment_like.js`：点赞。
pub const COMMENT_LIKE_URI: &str = "/api/v1/comment/like";
/// `comment_like.js`：取消点赞。
pub const COMMENT_UNLIKE_URI: &str = "/api/v1/comment/unlike";

/// `resourceTypeMap[0]` —— 路由恒传 `type: 0`。
pub const RESOURCE_TYPE_SONG: &str = "R_SO_4_";

/// 出网原语。`Err` = 根本没连上（`request.js` 会包成 502 再 reject）。
#[allow(async_fn_in_trait)]
pub trait SubscribeIo {
    fn seeds(&self) -> RequestSeeds;
    fn config(&self) -> NeteaseConfig;
    async fn send(&self, built: &BuiltRequest) -> Result<ApiResponse, String>;
}

/// `/api/album/subscribe` 与 `/api/playlist/subscribe` 的入参。
///
/// `primary_key` / `secondary_key` 是 body 里的两个候选字段名（如 `id` / `albumId`），
/// `query_id` 是 `url.searchParams.get('id')` 的原文。
#[derive(Debug, Clone, Default)]
pub struct SubscribeRequest<'a> {
    pub body: &'a Value,
    pub primary_key: &'a str,
    pub secondary_key: &'a str,
    pub query_id: Option<&'a str>,
    pub query_subscribed: Option<&'a str>,
    pub cookie: &'a str,
}

/// `/api/album/subscribe/check` 的入参。
#[derive(Debug, Clone, Default)]
pub struct SubscribeCheckRequest<'a> {
    pub query_ids: Option<&'a str>,
    pub query_id: Option<&'a str>,
    pub cookie: &'a str,
}

/// `/api/song/comments/like` 的入参。
#[derive(Debug, Clone, Default)]
pub struct CommentLikeRequest<'a> {
    pub body: &'a Value,
    pub query_id: Option<&'a str>,
    pub query_comment_id: Option<&'a str>,
    pub query_liked: Option<&'a str>,
    pub cookie: &'a str,
}

fn options(crypto: &str, cookie: &str) -> RequestOptions {
    RequestOptions {
        crypto: crypto.to_string(),
        // 空 cookie 在 JS 里是 falsy —— `options.cookie || {}` 把它当「没有用户 cookie」。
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

/// `a || b || c || ''` 的物件取值链。
fn first_truthy_body(body: &Value, keys: &[&str]) -> Option<Value> {
    for key in keys {
        if let Some(value) = body.get(*key) {
            if js_truthy(value) {
                return Some(value.clone());
            }
        }
    }
    None
}

/// `body.k1 || body.k2 || query || ''`。
fn pick_id(body: &Value, keys: &[&str], query: Option<&str>) -> Value {
    if let Some(found) = first_truthy_body(body, keys) {
        return found;
    }
    match query {
        Some(text) if !text.is_empty() => Value::String(text.to_string()),
        _ => Value::String(String::new()),
    }
}

/// `String(x != null ? x : (query || 'true')) !== 'false'`。
///
/// JS 的 `!= null` 同时吃掉 `undefined` 与 `null`，所以「键不存在」和「显式 null」
/// 都退到 query。`0` / `''` / `false` 里**只有 `false` 算取消**。
fn is_affirmative(body: &Value, key: &str, query: Option<&str>) -> bool {
    let chosen = match body.get(key) {
        Some(value) if !value.is_null() => value.clone(),
        // `undefined != null` 是 false —— 键不存在也算「没给」。
        _ => match query {
            Some(text) if !text.is_empty() => Value::String(text.to_string()),
            _ => Value::String("true".to_string()),
        },
    };
    js_string(&chosen) != "false"
}

/// `album_sub({ id, t: subscribed ? 1 : 0 })`。
pub fn build_album_sub_request(
    id: &Value,
    subscribed: bool,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let uri = if subscribed {
        ALBUM_SUB_URI
    } else {
        ALBUM_UNSUB_URI
    };
    let data = json!({ "id": id.clone() });
    build_request(uri, &data, &options("weapi", cookie), seeds, config)
}

/// `album_sublist({ limit, offset })` —— 路由恒传 `limit: 50`，`total` 恒 `true`。
pub fn build_album_sublist_request(
    limit: f64,
    offset: f64,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    // `limit: query.limit || 25` / `offset: query.offset || 0` —— 0 是 falsy，
    // 但路由这边 offset 从 0 起，`0 || 25` 会变成 25？不会：那是 `limit` 的缺省，
    // `offset` 的缺省是 0，`0 || 0` 还是 0。照抄两个 `||` 即可。
    let limit_value = if js_truthy(&json_number(limit)) {
        json_number(limit)
    } else {
        json!(25)
    };
    let offset_value = if js_truthy(&json_number(offset)) {
        json_number(offset)
    } else {
        json!(0)
    };
    let mut data = Map::new();
    data.insert("limit".to_string(), limit_value);
    data.insert("offset".to_string(), offset_value);
    data.insert("total".to_string(), json!(true));
    build_request(
        ALBUM_SUBLIST_URI,
        &Value::Object(data),
        &options("weapi", cookie),
        seeds,
        config,
    )
}

/// `playlist_subscribe({ id, t: subscribed ? 1 : 0 })`。
///
/// ⚠️ **eapi**（`createOption(query, 'eapi')`）。`t === 1` 时 data 多带一个
/// `checkToken`（`query.checkToken || APP_CONF.checkToken` → 路由恒用常量），并且
/// `query.checkToken = true` 让请求头带上 `X-antiCheatToken`。取消那条两样都没有。
pub fn build_playlist_subscribe_request(
    id: &Value,
    subscribed: bool,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let uri = if subscribed {
        PLAYLIST_SUBSCRIBE_URI
    } else {
        PLAYLIST_UNSUBSCRIBE_URI
    };
    let mut data = Map::new();
    data.insert("id".to_string(), id.clone());
    if subscribed {
        data.insert("checkToken".to_string(), json!(CHECK_TOKEN));
    }
    let mut opts = options("eapi", cookie);
    // `query.checkToken = true` 是在 `data` 构造**之后**赋的，但 `createOption(query)`
    // 在 `request(...)` 调用时才求值 —— 所以这边两条都带。
    opts.check_token = true;
    build_request(uri, &Value::Object(data), &opts, seeds, config)
}

/// `comment_like({ type: 0, id, cid, t: liked ? 1 : 0 })`。
///
/// `threadId` 是 `'R_SO_4_' + id` 的**字符串拼接**；`commentId` 是 `cid` 的原值
/// （字符串 `'123'` 与数字 `123` 发出去是不同的 eapi 载荷，日志里能看出来）。
pub fn build_comment_like_request(
    id: &Value,
    cid: &Value,
    liked: bool,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let uri = if liked {
        COMMENT_LIKE_URI
    } else {
        COMMENT_UNLIKE_URI
    };
    let thread_id = format!("{RESOURCE_TYPE_SONG}{}", js_string(id));
    let data = json!({
        "threadId": thread_id,
        "commentId": cid.clone(),
    });
    build_request(uri, &data, &options("weapi", cookie), seeds, config)
}

/// `/api/album/subscribe`。
///
/// 登录 → id（`body.id || body.albumId || ?id=`）→ `subscribed` →
/// 上游 `/api/album/sub` 或 `/api/album/unsub`（weapi）。
pub async fn handle_album_subscribe<I: SubscribeIo>(
    io: &I,
    request: &SubscribeRequest<'_>,
) -> (Value, u16) {
    let id = pick_id(
        request.body,
        &[request.primary_key, request.secondary_key],
        request.query_id,
    );
    let subscribed = is_affirmative(request.body, "subscribed", request.query_subscribed);
    if js_string(&id).is_empty() {
        return (
            json!({ "success": false, "error": "Missing album id" }),
            400,
        );
    }

    let built = build_album_sub_request(&id, subscribed, request.cookie, &io.seeds(), &io.config());
    pack_subscribe_answer(
        io.send(&built).await,
        json!({ "id": id.clone(), "subscribed": subscribed }),
    )
}

/// `/api/playlist/subscribe`。
pub async fn handle_playlist_subscribe<I: SubscribeIo>(
    io: &I,
    request: &SubscribeRequest<'_>,
) -> (Value, u16) {
    let id = pick_id(
        request.body,
        &[request.primary_key, request.secondary_key],
        request.query_id,
    );
    let subscribed = is_affirmative(request.body, "subscribed", request.query_subscribed);
    if js_string(&id).is_empty() {
        return (
            json!({ "success": false, "error": "Missing playlist id" }),
            400,
        );
    }

    let built = build_playlist_subscribe_request(
        &id,
        subscribed,
        request.cookie,
        &io.seeds(),
        &io.config(),
    );
    pack_subscribe_answer(
        io.send(&built).await,
        json!({ "id": id.clone(), "subscribed": subscribed }),
    )
}

/// 订阅类两条共用的收尾：`{ provider, …, success, code, body }` 或 500 `{ provider, success:false, error }`。
fn pack_subscribe_answer(result: Result<ApiResponse, String>, extra: Value) -> (Value, u16) {
    let outcome = judge(result);
    match outcome {
        Judged::Resolved { code, body } => {
            let mut payload = Map::new();
            payload.insert("provider".to_string(), json!("netease"));
            if let Value::Object(fields) = extra {
                for (key, item) in fields {
                    payload.insert(key, item);
                }
            }
            payload.insert("success".to_string(), json!(code == 200.0));
            payload.insert(
                "code".to_string(),
                if code.is_nan() {
                    Value::Null
                } else {
                    json_number(code)
                },
            );
            payload.insert("body".to_string(), body);
            (Value::Object(payload), 200)
        }
        // `catch (err)` 里的 `err` 是 `request.js` reject 出来的 answer 对象，
        // 它**没有 `message` 键** —— 于是 `{ error: undefined }` 序列化后 `error`
        // 整个消失。回包就是 `{provider, success: false}`。
        Judged::Rejected => (json!({ "provider": "netease", "success": false }), 500),
    }
}

enum Judged {
    Resolved { code: f64, body: Value },
    Rejected,
}

fn judge(result: Result<ApiResponse, String>) -> Judged {
    match result {
        Ok(response) => {
            let value = json!({
                "status": response.status,
                "body": response.body,
                "cookie": [],
            });
            if api_status(&response) == 200.0 {
                // `body: result.body || result`
                let body = match value.get("body") {
                    Some(inner) if js_truthy(inner) => inner.clone(),
                    _ => value.clone(),
                };
                Judged::Resolved {
                    code: normalize_api_code(&value),
                    body,
                }
            } else {
                Judged::Rejected
            }
        }
        // 连不上：`request.js` 的 `.catch` 把 axios 的错误换成
        // `{status:502, body:{code:502,msg}}` 再 reject，那个对象没有 `message`
        // 键 —— 路由 `catch` 里的 `err.message` 照样是 `undefined`。
        Err(_message) => Judged::Rejected,
    }
}

/// `/api/album/subscribe/check`：翻 8 页 `album/sublist` 找命中的 id。
pub async fn handle_album_subscribe_check<I: SubscribeIo>(
    io: &I,
    request: &SubscribeCheckRequest<'_>,
) -> (Value, u16) {
    let raw = match request.query_ids {
        Some(text) if !text.is_empty() => text,
        _ => request.query_id.unwrap_or(""),
    };
    // `String(x).split(',').map(trim).filter(Boolean)`
    let ids: Vec<String> = raw
        .split(',')
        .map(|piece| piece.trim().to_string())
        .filter(|piece| !piece.is_empty())
        .collect();
    if ids.is_empty() {
        return (json!({ "provider": "netease", "subscribed": {} }), 200);
    }

    let wanted: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut found: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut offset = 0.0_f64;

    for _page in 0..8 {
        if found.len() >= wanted.len() {
            break;
        }
        let built =
            build_album_sublist_request(50.0, offset, request.cookie, &io.seeds(), &io.config());
        let response = match io.send(&built).await {
            Ok(response) => response,
            // 上游 reject → 路由 catch → 500。
            // reject → 路由 catch → `{provider, subscribed: {}, error: undefined}`
            // —— `error` 键在序列化时消失。
            Err(_) => return (json!({ "provider": "netease", "subscribed": {} }), 500),
        };
        if api_status(&response) != 200.0 {
            return (json!({ "provider": "netease", "subscribed": {} }), 500);
        }

        // `const body = result.body || result || {};`
        let payload = json!({ "status": response.status, "body": response.body, "cookie": [] });
        let body = match payload.get("body") {
            Some(inner) if js_truthy(inner) => inner.clone(),
            _ => payload.clone(),
        };

        // `Array.isArray(body.data) ? body.data : (body.albums || [])`
        let rows = match body.get("data") {
            Some(Value::Array(items)) => items.clone(),
            _ => match body.get("albums") {
                Some(Value::Array(items)) => items.clone(),
                Some(other) if js_truthy(other) => {
                    // `rows.forEach` 对非数组会抛（TypeError 带 message）→ 500。
                    return (
                        json!({
                            "provider": "netease",
                            "subscribed": {},
                            "error": "rows.forEach is not a function",
                        }),
                        500,
                    );
                }
                _ => Vec::new(),
            },
        };

        for item in &rows {
            // `String(item && item.id || '')`
            let id = match item.get("id") {
                Some(value) if js_truthy(value) => js_string(value),
                _ => String::new(),
            };
            if wanted.contains(id.as_str()) {
                found.insert(id);
            }
        }

        let has_more = body.get("hasMore").map(js_truthy).unwrap_or(false);
        if !has_more || rows.len() < 50 {
            break;
        }
        offset += rows.len() as f64;
    }

    let mut subscribed = Map::new();
    for id in &ids {
        subscribed.insert(id.clone(), json!(found.contains(id)));
    }
    (
        json!({ "provider": "netease", "ids": ids, "subscribed": subscribed }),
        200,
    )
}

/// `/api/song/comments/like`：给某条歌曲评论点赞 / 取消。
pub async fn handle_song_comment_like<I: SubscribeIo>(
    io: &I,
    request: &CommentLikeRequest<'_>,
) -> (Value, u16) {
    // `body.id || url.searchParams.get('id') || ''`
    let id = match request.body.get("id") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => match request.query_id {
            Some(text) if !text.is_empty() => Value::String(text.to_string()),
            _ => Value::String(String::new()),
        },
    };
    // `body.commentId || body.cid || url.searchParams.get('commentId') || ''`
    // ⚠️ query 只认 `commentId`，`?cid=` 取不到。
    let cid = match first_truthy_body(request.body, &["commentId", "cid"]) {
        Some(value) => value,
        None => match request.query_comment_id {
            Some(text) if !text.is_empty() => Value::String(text.to_string()),
            _ => Value::String(String::new()),
        },
    };
    let liked = is_affirmative(request.body, "liked", request.query_liked);

    if js_string(&id).is_empty() || js_string(&cid).is_empty() {
        return (
            json!({ "success": false, "error": "Missing song id or comment id" }),
            400,
        );
    }

    let built =
        build_comment_like_request(&id, &cid, liked, request.cookie, &io.seeds(), &io.config());
    let outcome = judge(io.send(&built).await);
    match outcome {
        Judged::Resolved { code, body, .. } => (
            json!({
                "provider": "netease",
                "id": id,
                "commentId": cid,
                "liked": liked,
                "success": code == 200.0,
                "code": if code.is_nan() { Value::Null } else { json_number(code) },
                "body": body,
            }),
            200,
        ),
        Judged::Rejected => (json!({ "provider": "netease", "success": false }), 500),
    }
}
