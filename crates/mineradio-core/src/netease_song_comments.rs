//! `/api/song/comments`：网易云歌曲评论的读（GET）与写（POST）。
//!
//! 一条路由两种方法，语义完全不同：
//!
//! | 方法 | 登录 | 上游 | URI | 加密 |
//! |---|---|---|---|---|
//! | GET | 否 | `comment_music` | `/api/v1/resource/comments/R_SO_4_<id>` | weapi |
//! | POST | **是** | `comment` | `/api/resource/comments/add` 或 `/reply` | weapi |
//!
//! ## 照抄 JS 的六处
//!
//! 1. **`id` 优先取 body**：`requestBody.id || url.searchParams.get('id')`。GET 时
//!    `requestBody` 是 `{}`，所以只看 query。
//! 2. **读取的 `limit` 下限是 6**（不是 1）：`Math.max(6, Math.min(50, parseInt(...) || 20))`。
//!    写死成 1..50 会让 `?limit=1` 得到 6 首评论 —— 前端「加载更多」的步长就错位了。
//! 3. **`hot` 只在 `offset === 0` 且 `hotComments` 为真时成立**，此时**整份列表换成
//!    `hotComments`**（不是拼接）；其它情况取 `comments`。
//! 4. **`.filter(c => c.content)`**：空内容（`''` / null / 缺键）的评论被丢掉，
//!    但它已经过了 `map` —— 也就是说 `likedCount` 之类缺键照样成 `0`，只是整条不出现。
//! 5. **POST 的 `t` 是 `replyTo ? 2 : 1`**：`2` → `reply`（带 `commentId`）、`1` → `add`。
//!    上游 `comment.js` 里还有 `0 → delete` 的分支，本路由**永远不会**走到。
//! 6. **`timestamp: Date.now()` 传了但没用**：`comment.js` / `comment_music.js` 都不读它，
//!    `createOption` 也不读。所以这里不接时间参数（照抄「传了不读」的结果，而不是抄调用形状）。
//!
//! ⚠️ **失败回包没有 `error` 键**：`request.js` reject 出来的是 `{status, body, cookie}`，
//! 没有 `message`；路由 `catch` 里写 `error: err.message` —— `JSON.stringify` 把键整个丢掉。
//! 于是 GET 失败只有 `{comments: []}`，POST 失败也是 `{comments: []}`（连 `created` 都没有）。
//!
//! 录制见 `scripts/record-netease-song-comments.js`，回放见
//! `tests/netease_song_comments_recorded.rs`。

use serde_json::{json, Map, Value};

use crate::js::{js_number, js_string, js_truthy, json_number};
use crate::netease_playlist_edit::{normalize_api_code, EditResponse};
use crate::netease_request::{
    build_request, BuiltRequest, NeteaseConfig, RequestOptions, RequestSeeds,
};

/// `resourceTypeMap[0]` —— 本路由恒传 `type: 0`。
pub const RESOURCE_TYPE_SONG: &str = "R_SO_4_";

/// `comment.js` 的 add 分支。
pub const COMMENT_ADD_URI: &str = "/api/resource/comments/add";
/// `comment.js` 的 reply 分支。
pub const COMMENT_REPLY_URI: &str = "/api/resource/comments/reply";
/// `comment_music.js` 的 URI 前缀（后面拼 `R_SO_4_<id>`）。
pub const COMMENT_MUSIC_PREFIX: &str = "/api/v1/resource/comments/";

/// 出网原语。`Err` = 根本没连上（`request.js` 会包成 502 再 reject）。
#[allow(async_fn_in_trait)]
pub trait CommentIo {
    fn seeds(&self) -> RequestSeeds;
    fn config(&self) -> NeteaseConfig;
    async fn send(&self, built: &BuiltRequest) -> Result<EditResponse, String>;
}

/// `/api/song/comments` 的入参。
pub struct SongCommentRequest<'a> {
    /// `req.method === 'POST'`。
    pub post: bool,
    /// `readRequestBody(req)` 的结果（GET 时是 `{}`）。
    pub body: &'a Value,
    /// `URLSearchParams` 解出来的 query。
    pub query: &'a Map<String, Value>,
    /// `userCookie`。未登录时是空串。
    pub cookie: &'a str,
}

fn options(cookie: &str) -> RequestOptions {
    RequestOptions {
        crypto: "weapi".to_string(),
        cookie: Value::from(cookie),
        ua: String::new(),
        real_ip: String::new(),
        e_r: None,
        domain: String::new(),
        check_token: false,
        headers: Vec::new(),
    }
}

/// `comment({ t: replyTo ? 2 : 1, type: 0, id, commentId: replyTo || '', content })`。
///
/// `comment.js` 先把 `t` 映射成 `add` / `reply`，再拼 `threadId = 'R_SO_4_' + id`。
/// `reply` 才带 `commentId`；`add` 只有 `content`。
pub fn build_song_comment_request(
    id: &Value,
    content: &str,
    reply_to: Option<&str>,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let reply = reply_to.map(js_truthy_str).unwrap_or(false);
    let uri = if reply {
        COMMENT_REPLY_URI
    } else {
        COMMENT_ADD_URI
    };
    let mut data = Map::new();
    data.insert(
        "threadId".to_string(),
        Value::from(format!("{RESOURCE_TYPE_SONG}{}", js_string(id))),
    );
    if reply {
        data.insert(
            "commentId".to_string(),
            Value::from(reply_to.unwrap_or("").to_string()),
        );
    }
    data.insert("content".to_string(), Value::from(content));
    build_request(uri, &Value::Object(data), &options(cookie), seeds, config)
}

/// `String(x)` 的非空判断（`replyTo || ''` 里 `'0'` 也算真）。
fn js_truthy_str(text: &str) -> bool {
    !text.is_empty()
}

/// `comment_music({ id, limit, offset })`。
pub fn build_comment_music_request(
    id: &Value,
    limit: i64,
    offset: i64,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let uri = format!(
        "{COMMENT_MUSIC_PREFIX}{RESOURCE_TYPE_SONG}{}",
        js_string(id)
    );
    let data = json!({
        "rid": id.clone(),
        "limit": limit,
        "offset": offset,
        "beforeTime": 0,
    });
    build_request(&uri, &data, &options(cookie), seeds, config)
}

/// `Math.max(6, Math.min(50, parseInt(q.limit || '20', 10) || 20))`。
pub fn clamp_comments_limit(raw: Option<&Value>) -> i64 {
    let text = match raw {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(Value::String(_)) | None | Some(Value::Null) => "20".to_string(),
        Some(other) => js_string(other),
    };
    let parsed = crate::netease_search::node_parse_int_public(&text);
    let value = if parsed.is_nan() || parsed == 0.0 {
        20.0
    } else {
        parsed
    };
    value.clamp(6.0, 50.0) as i64
}

/// `Math.max(0, parseInt(q.offset || '0', 10) || 0)`。
pub fn clamp_comments_offset(raw: Option<&Value>) -> i64 {
    let text = match raw {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(Value::String(_)) | None | Some(Value::Null) => "0".to_string(),
        Some(other) => js_string(other),
    };
    let parsed = crate::netease_search::node_parse_int_public(&text);
    let value = if parsed.is_nan() || parsed == 0.0 {
        0.0
    } else {
        parsed
    };
    value.max(0.0) as i64
}

/// `c.user ? { id: c.user.userId, nickname: …, avatar: … } : null`。
fn map_comment_user(comment: &Value) -> Value {
    let Some(user) = comment.get("user").filter(|item| js_truthy(item)) else {
        return Value::Null;
    };
    json!({
        "id": user.get("userId").cloned().unwrap_or(Value::Null),
        "nickname": truthy_text(user.get("nickname")),
        "avatar": truthy_text(user.get("avatarUrl")),
    })
}

/// `x || ''`（字符串化）。
fn truthy_text(value: Option<&Value>) -> Value {
    match value {
        Some(item) if js_truthy(item) => Value::from(js_string(item)),
        _ => Value::from(""),
    }
}

/// `x || 0`（保留数字形态；`0` / null / 缺键都落 0）。
fn truthy_number(value: Option<&Value>) -> Value {
    match value {
        Some(item) if js_truthy(item) => json_number(js_number(item)),
        _ => json_number(0.0),
    }
}

/// 单条评论的映射（`comments.map(c => ({ … }))`）。
fn map_comment(comment: &Value) -> Value {
    json!({
        "id": comment.get("commentId").cloned().unwrap_or(Value::Null),
        "content": truthy_text(comment.get("content")),
        "likedCount": truthy_number(comment.get("likedCount")),
        "time": truthy_number(comment.get("time")),
        "user": map_comment_user(comment),
    })
}

/// `/api/song/comments` 的 GET 分支。
async fn read_comments<I: CommentIo>(
    io: &I,
    request: &SongCommentRequest<'_>,
    id: &Value,
) -> (Value, u16) {
    let limit = clamp_comments_limit(request.query.get("limit"));
    let offset = clamp_comments_offset(request.query.get("offset"));

    let built =
        build_comment_music_request(id, limit, offset, request.cookie, &io.seeds(), &io.config());
    let Ok(response) = io.send(&built).await else {
        // `catch` 里 `error: err.message` 是 `undefined` → 键消失，只剩 `{comments: []}`。
        return (json!({ "comments": [] }), 500);
    };
    // `request.js` 在业务码非 200 且不在白名单时 reject —— 于是路由的 catch 走 500。
    if crate::netease_playlist_edit::api_status(&response) != 200.0 {
        return (json!({ "comments": [] }), 500);
    }

    let body = response.body;
    let hot_comments = body.get("hotComments").cloned().unwrap_or(Value::Null);
    let use_hot = js_truthy(&hot_comments) && offset == 0;
    let raw = if use_hot {
        hot_comments
    } else {
        body.get("comments")
            .cloned()
            .unwrap_or(Value::Array(Vec::new()))
    };

    // `raw.map(...)`：不是数组时 JS 抛 TypeError → 500 `{comments: []}`。
    let Some(items) = raw.as_array() else {
        return (json!({ "comments": [] }), 500);
    };
    let comments: Vec<Value> = items
        .iter()
        .map(map_comment)
        // `.filter(c => c.content)`
        .filter(|comment| js_truthy(&comment["content"]))
        .collect();

    (
        json!({
            "id": id.clone(),
            "total": truthy_number(body.get("total")),
            "comments": comments,
            "hot": use_hot,
            "body": body,
        }),
        200,
    )
}

/// `/api/song/comments` 的 POST 分支（调用方已过 `requireLogin`）。
async fn create_comment<I: CommentIo>(
    io: &I,
    request: &SongCommentRequest<'_>,
    id: &Value,
) -> (Value, u16) {
    let content = js_trim_string(&first_truthy(&[
        request.body.get("content"),
        request.body.get("text"),
    ]));
    if !js_truthy(id) || content.is_empty() {
        return (
            json!({ "created": false, "error": "Missing song id or comment content" }),
            400,
        );
    }
    let reply_to = request
        .body
        .get("replyTo")
        .filter(|item| js_truthy(item))
        .map(js_string);

    let built = build_song_comment_request(
        id,
        &content,
        reply_to.as_deref(),
        request.cookie,
        &io.seeds(),
        &io.config(),
    );
    let Ok(response) = io.send(&built).await else {
        return (json!({ "comments": [] }), 500);
    };
    // 业务码非 200（且不在 `SPECIAL_STATUS_CODES` 白名单）时 `request.js` 抛 → catch 500。
    // 注意这与下面 `created: code === 200` 不冲突：能走到那行的都是 200 的应答。
    if crate::netease_playlist_edit::api_status(&response) != 200.0 {
        return (json!({ "comments": [] }), 500);
    }

    let code = normalize_api_code(&response.body);
    let created = code == 200.0;
    (
        json!({
            "provider": "netease",
            "id": id.clone(),
            "created": created,
            "success": created,
            "code": if code.is_nan() { Value::Null } else { json_number(code) },
            "body": response.body,
        }),
        200,
    )
}

/// `String(x || '')` 再 `trim()`。
fn first_truthy(candidates: &[Option<&Value>]) -> Value {
    for value in candidates.iter().flatten() {
        if js_truthy(value) {
            return (*value).clone();
        }
    }
    Value::from("")
}

fn js_trim_string(value: &Value) -> String {
    crate::js::js_trim(&js_string(value)).to_string()
}

/// `/api/song/comments`。
///
/// 返回 `(body, status)`。POST 的登录判定**不在这里** —— `requireLogin(res)` 会先写 401，
/// 与订阅那四条同一个分工（`netease_subscribe` 的注释里写过原因）。
pub async fn handle_song_comments<I: CommentIo>(
    io: &I,
    request: &SongCommentRequest<'_>,
) -> (Value, u16) {
    let body_id = request.body.get("id").cloned().unwrap_or(Value::Null);
    let id = if js_truthy(&body_id) {
        body_id
    } else {
        request.query.get("id").cloned().unwrap_or(Value::Null)
    };

    if request.post {
        create_comment(io, request, &id).await
    } else {
        if !js_truthy(&id) {
            return (json!({ "error": "Missing song id", "comments": [] }), 400);
        }
        read_comments(io, request, &id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_has_a_floor_of_six_not_one() {
        assert_eq!(clamp_comments_limit(Some(&json!("1"))), 6);
        assert_eq!(clamp_comments_limit(Some(&json!("6"))), 6);
        assert_eq!(clamp_comments_limit(Some(&json!("20"))), 20);
        assert_eq!(clamp_comments_limit(Some(&json!("999"))), 50);
        assert_eq!(clamp_comments_limit(Some(&json!(""))), 20);
        assert_eq!(clamp_comments_limit(None), 20);
        // `parseInt('12abc')` 是 12（不是 NaN）
        assert_eq!(clamp_comments_limit(Some(&json!("12abc"))), 12);
    }

    #[test]
    fn offset_has_no_upper_bound() {
        assert_eq!(clamp_comments_offset(Some(&json!("-5"))), 0);
        assert_eq!(clamp_comments_offset(Some(&json!("0"))), 0);
        assert_eq!(clamp_comments_offset(Some(&json!("120"))), 120);
        assert_eq!(clamp_comments_offset(None), 0);
    }

    #[test]
    fn comment_mapping_keeps_zero_values_and_nulls_the_missing_user() {
        let mapped = map_comment(&json!({ "commentId": 7, "content": "hi" }));
        assert_eq!(mapped["likedCount"], json!(0));
        assert_eq!(mapped["time"], json!(0));
        assert_eq!(mapped["user"], Value::Null);

        let with_user = map_comment(&json!({
            "commentId": 8,
            "content": "x",
            "likedCount": 3,
            "user": { "userId": 42, "nickname": "Shao" }
        }));
        assert_eq!(with_user["user"]["id"], json!(42));
        assert_eq!(with_user["user"]["nickname"], json!("Shao"));
        assert_eq!(with_user["user"]["avatar"], json!(""));
    }
}
