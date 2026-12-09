//! `/api/playlist/create` 与 `/api/playlist/add-song`（网易云建歌单 / 收藏单曲）。
//!
//! 三条上游：
//!
//! | 上游 | URI | 加密 | 谁在用 |
//! |---|---|---|---|
//! | `playlist_create` | `/api/playlist/create` | **weapi** | `/api/playlist/create` |
//! | `playlist_tracks` | `/api/playlist/manipulate/tracks` | **eapi** | `/api/playlist/add-song` 首选 |
//! | `playlist_track_add` | `/api/playlist/track/add` | **weapi** | `/api/playlist/add-song` 兜底 |
//!
//! ## 照抄 JS 的六处
//!
//! 1. **加密方式三种写法**：`playlist_create` 与 `playlist_track_add` 写的是
//!    `createOption(query, 'weapi')`，而 `playlist_tracks` 只写 `createOption(query)` ——
//!    `APP_CONF.encrypt` 是 `true`，所以它**落在 eapi**。跟 `/api/logout`、红心的
//!    `song_like_check` 同一个坑。
//! 2. **两条路由都要先过 `requireLogin`**：未登录 401 `{ error: 'LOGIN_REQUIRED',
//!    loggedIn: false }`（与红心一致，与 `/api/user/playlists` 相反）。
//! 3. **`playlist_tracks` 对 `code === 512` 会重试一次**，把 `trackIds` **翻倍**
//!    （`[...tracks, ...tracks]`）。512 不在 `request.js` 的白名单里，所以它走的是
//!    「reject 之后被模块自己接住」那条路。
//! 4. **`playlist_tracks` 成功时把整个应答对象又包了一层**：`{status:200, body:{...res}}`
//!    —— `res` 是 `{status, body, cookie}`。于是路由回给前端的 `body` 是**嵌套**的
//!    `{status, body, cookie}`，而失败（非 512）那条回的是**扁平**的 `error.body`。
//!    两种形状都保留，别「顺手拍平」。
//! 5. **`normalizeApiCode` 的取值链**：`body.code || body.body.code || payload.status || 0`
//!    再 `Number()`。取值失败是 `NaN`，`JSON.stringify(NaN)` 落成 `null`。
//! 6. **`success` 还要求体里没有 `error` 字段**：`code === 200 && !body.error`。
//!    上游回 200 但带 `error`，照样走兜底/失败。
//!
//! ## 两处留在服务端、不进本模块
//!
//! - `readRequestBody`：POST 才算体，JSON 解析失败退成 `URLSearchParams`（表单体）。
//!   本模块只接已解析好的对象，原始字节的解析在 [`crate::request_body`]。
//! - `invalidateNeteasePlaylistTrackIndex(pid)`：收藏成功后要作废
//!   `/api/playlist/tracks` 的曲目索引缓存。它属于服务端状态，由 handler 调
//!   `TrackIndexCache::invalidate`；本模块只把 `success` 告诉它。

use serde_json::{json, Value};

use crate::js::{js_number, js_string, js_stringify, js_truthy, json_number};
use crate::netease_request::{
    build_request, BuiltRequest, NeteaseConfig, RequestOptions, RequestSeeds,
};

/// `playlist_create.js` 打的 URI。
pub const PLAYLIST_CREATE_URI: &str = "/api/playlist/create";
/// `playlist_tracks.js` 打的 URI。
pub const MANIPULATE_TRACKS_URI: &str = "/api/playlist/manipulate/tracks";
/// `playlist_track_add.js` 打的 URI。
pub const TRACK_ADD_URI: &str = "/api/playlist/track/add";

/// `request.js` 里「不算失败」的状态码集合（`SPECIAL_STATUS_CODES`）。
///
/// 命中它的 `body.code` 会被抬回 200 —— 于是 promise **resolve**，模块那层看不到异常。
pub const SPECIAL_STATUS_CODES: [i64; 8] = [201, 302, 400, 502, 800, 801, 802, 803];

/// 一次上游应答：`{status, body}`（JS 的 `answer.status` / `answer.body`）。
#[derive(Debug, Clone, Default)]
pub struct EditResponse {
    pub status: i64,
    pub body: Value,
}

/// 出网原语。
///
/// `Err` = 根本没连上。`request.js` 会把它包成 `{status:502, body:{code:502, msg}}` 再
/// reject，所以两条路由对它的处理**不是** 500（见 [`as_answer`]）。
#[allow(async_fn_in_trait)]
pub trait PlaylistEditIo {
    fn seeds(&self) -> RequestSeeds;
    fn config(&self) -> NeteaseConfig;
    async fn send(&self, built: &BuiltRequest) -> Result<EditResponse, String>;
}

/// `requireLogin` 关心的两个字段。
#[derive(Debug, Clone, Default)]
pub struct EditLogin {
    pub logged_in: bool,
    pub user_id: Value,
}

impl EditLogin {
    /// `if (!info.loggedIn || !info.userId)` —— `userId` 是 0 或空串也算没登录。
    fn ok(&self) -> bool {
        self.logged_in && js_truthy(&self.user_id)
    }
}

/// `/api/playlist/create` 的入参。
///
/// `body` 是 POST 体（GET 时给 `{}`）；`query_*` 是 `url.searchParams.get` 的原文，
/// 缺键给 `None`；`cookie` 是登录态原文（空串 = 没有用户 cookie）。
#[derive(Debug, Clone, Default)]
pub struct CreateRequest<'a> {
    pub body: &'a Value,
    pub query_name: Option<&'a str>,
    pub query_privacy: Option<&'a str>,
    pub cookie: &'a str,
}

/// `/api/playlist/add-song` 的入参。
#[derive(Debug, Clone, Default)]
pub struct AddSongRequest<'a> {
    pub body: &'a Value,
    pub query_pid: Option<&'a str>,
    pub query_id: Option<&'a str>,
    pub query_ids: Option<&'a str>,
    pub cookie: &'a str,
}

/// 未登录的 401 体（两条路由共用）。
pub fn login_required_body() -> Value {
    json!({ "error": "LOGIN_REQUIRED", "loggedIn": false })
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
        // 路由从不给 `ua`，`createOption` 于是留空 → `build_request` 自己挑默认值
        // （weapi 桌面 UA / eapi iPhone UA）。别在这里塞 `UA_WEAPI_PC`：那会让
        // eapi 那条带着 weapi 的 UA 出门。
        ua: String::new(),
        real_ip: String::new(),
        e_r: None,
        domain: String::new(),
        check_token: false,
        headers: Vec::new(),
    }
}

/// `playlist_create({ name, privacy, cookie })` → `POST /weapi/playlist/create`。
pub fn build_create_request(
    name: &str,
    privacy: &str,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    // `privacy: query.privacy || '0'` / `type: query.type || 'NORMAL'`：
    // 路由只传 name 与 privacy，`type` 恒为缺省。
    let data = json!({
        "name": name,
        "privacy": if privacy.is_empty() { "0" } else { privacy },
        "type": "NORMAL",
    });
    build_request(
        PLAYLIST_CREATE_URI,
        &data,
        &options("weapi", cookie),
        seeds,
        config,
    )
}

/// `playlist_tracks({ op, pid, tracks })` 的 data。
///
/// `trackIds` 是 `JSON.stringify(string[])` —— 元素是**字符串**，`imme` 是字符串
/// `"true"`。512 重试那次把数组接在自己后面。
fn manipulate_data(op: &str, pid: &Value, tracks: &[Value]) -> Value {
    json!({
        "op": op,
        "pid": pid.clone(),
        "trackIds": js_stringify(&Value::Array(tracks.to_vec())),
        "imme": "true",
    })
}

/// `playlist_tracks({ op, pid, tracks, cookie })` → `POST /eapi/playlist/manipulate/tracks`。
///
/// ⚠️ `createOption(query)` 没给 crypto 实参 → 落 eapi。
pub fn build_manipulate_request(
    op: &str,
    pid: &Value,
    tracks: &[Value],
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = manipulate_data(op, pid, tracks);
    build_request(
        MANIPULATE_TRACKS_URI,
        &data,
        &options("", cookie),
        seeds,
        config,
    )
}

/// `playlist_track_add({ pid, ids })` 的 data。
///
/// `id`（歌单）用 `query.pid`；`tracks` 是 `[{ type: 3, id: '…' }]` —— `id` 是
/// **字符串**（`ids.split(',')` 的产物），`type` 是数字 3。
fn track_add_data(pid: &Value, ids: &[Value]) -> Value {
    let tracks: Vec<Value> = ids
        .iter()
        .map(|id| json!({ "type": 3, "id": id.clone() }))
        .collect();
    json!({
        "id": pid.clone(),
        "tracks": js_stringify(&Value::Array(tracks)),
    })
}

/// `playlist_track_add({ pid, ids, cookie })` → `POST /weapi/playlist/track/add`。
pub fn build_track_add_request(
    pid: &Value,
    ids: &[Value],
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = track_add_data(pid, ids);
    build_request(
        TRACK_ADD_URI,
        &data,
        &options("weapi", cookie),
        seeds,
        config,
    )
}

/// `String(id).split(',')` —— **不 trim**，空段保留（`'1,,2'` 会带一个空串过去）。
pub fn split_track_ids(id: &Value) -> Vec<Value> {
    js_string(id)
        .split(',')
        .map(|piece| Value::String(piece.to_string()))
        .collect()
}

/// `request.js` 推导出来的「业务状态码」：resolve 当且仅当它是 200。
///
/// ```js
/// answer.body.code = Number(answer.body.code)   // 仅在 code 为真时
/// answer.status = Number(answer.body.code || res.status)
/// if (SPECIAL_STATUS_CODES.has(answer.body.code)) answer.status = 200
/// answer.status = 100 < status < 600 ? status : 400
/// ```
///
/// 白名单只看 `body.code`，**不看**推导后的 status —— 所以「HTTP 400 + 空体」仍然是
/// 400（reject），而「HTTP 200 + `code: 502`」会被抬回 200。
pub fn api_status(response: &EditResponse) -> f64 {
    let code = response.body.get("code").cloned().unwrap_or(Value::Null);
    let has_code = js_truthy(&code);
    let mut status = if has_code {
        js_number(&code)
    } else {
        response.status as f64
    };
    if has_code && status.fract() == 0.0 && SPECIAL_STATUS_CODES.contains(&(status as i64)) {
        status = 200.0;
    }
    if status > 100.0 && status < 600.0 {
        status
    } else {
        400.0
    }
}

/// `request.js` 交出去的一次应答，外加「这个 promise 到底 resolve 了没有」。
///
/// 只存 `{status, body, cookie}` 是不够的：`SPECIAL_STATUS_CODES` 的抬升发生在
/// **request 内部**，所以「传输失败（reject）」不能事后用 `body.code` 反推 ——
/// 它的 `code` 恰好是白名单里的 502，反推就会把一次断网当成成功。
struct Answer {
    /// `request()` 是 resolve（`true`）还是 reject（`false`）。
    resolved: bool,
    /// `{status, body, cookie}`。
    value: Value,
}

fn answer_of(result: Result<EditResponse, String>) -> Answer {
    match result {
        Ok(response) => Answer {
            resolved: api_status(&response) == 200.0,
            value: json!({
                "status": response.status,
                "body": response.body,
                // `res.headers['set-cookie'] || []`：这里恒为空数组。这几条上游不下发
                // 需要回存的 cookie（登录 cookie 由 `/api/login/cookie` 管），录制桩也是空。
                "cookie": [],
            }),
        },
        // 连不上时 `axios` 的 `.catch` 构造 `{status:502, body:{code:502, msg}}` 再 reject，
        // 于是模块的 `catch` 拿到的是**这个对象**而不是 `Error`。
        Err(message) => Answer {
            resolved: false,
            value: json!({
                "status": 502,
                "body": { "code": 502, "msg": message },
                "cookie": [],
            }),
        },
    }
}

/// `payload.body || payload`。
fn payload_body(payload: &Value) -> Value {
    match payload.get("body") {
        Some(body) if js_truthy(body) => body.clone(),
        _ => payload.clone(),
    }
}

/// `Number((body && body.code) || (body && body.body && body.body.code) || payload.status || 0)`。
pub fn normalize_api_code(payload: &Value) -> f64 {
    let body = payload_body(payload);
    let direct = body.get("code").cloned().unwrap_or(Value::Null);
    let nested = body
        .get("body")
        .and_then(|inner| inner.get("code"))
        .cloned()
        .unwrap_or(Value::Null);
    let picked = if js_truthy(&direct) { direct } else { nested };
    if js_truthy(&picked) {
        return js_number(&picked);
    }
    // `payload.status` 也走 `|| 0`（0 与缺键同样落 0）。
    let status = payload.get("status").cloned().unwrap_or(Value::Null);
    if js_truthy(&status) {
        js_number(&status)
    } else {
        0.0
    }
}

/// `(body.message || body.msg || body.error) || (body.body && (…)) || ''`。
///
/// 原值返回（可能是数字 / 对象），`JSON.stringify` 之后才是 `error` 字段的内容。
pub fn normalize_api_message(payload: &Value) -> Value {
    let body = payload_body(payload);
    let pick = |object: &Value| -> Value {
        for key in ["message", "msg", "error"] {
            if let Some(value) = object.get(key) {
                if js_truthy(value) {
                    return value.clone();
                }
            }
        }
        Value::Null
    };
    let direct = pick(&body);
    if js_truthy(&direct) {
        return direct;
    }
    if let Some(inner) = body.get("body") {
        if js_truthy(inner) {
            let nested = pick(inner);
            if js_truthy(&nested) {
                return nested;
            }
        }
    }
    // `|| ''`：什么都没有时是**空串**（不是 null）。`attempts[].message` 会照抄。
    Value::String(String::new())
}

/// `body.<key> || url.searchParams.get(<key>)`：体优先、query 兜底。
fn body_or_query(body: &Value, key: &str, query: Option<&str>) -> Option<Value> {
    if let Some(value) = body.get(key) {
        if js_truthy(value) {
            return Some(value.clone());
        }
    }
    // `searchParams.get` 缺键是 `null`，空串也是 falsy —— 两种都当没给。
    query
        .filter(|text| !text.is_empty())
        .map(|text| Value::String(text.to_string()))
}

/// `String(body.<key> || get(<key>) || '')`。
fn coalesce_text(body: &Value, key: &str, query: Option<&str>) -> String {
    if let Some(value) = body.get(key) {
        if js_truthy(value) {
            return js_string(value);
        }
    }
    query
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or_default()
}

/// `/api/playlist/create` 全流程（含登录门与 400）。
///
/// 返回 `(payload, status)`。500 那两条的体是**空对象** —— 外层 `catch` 抛出来的是
/// `{status, body}` 普通对象，`err.message` 是 `undefined`，`JSON.stringify` 把它丢掉。
pub async fn handle_playlist_create<I: PlaylistEditIo>(
    io: &I,
    login: &EditLogin,
    request: CreateRequest<'_>,
) -> (Value, u16) {
    if !login.ok() {
        return (login_required_body(), 401);
    }
    let name = coalesce_text(request.body, "name", request.query_name)
        .trim()
        .to_string();
    let mut privacy = coalesce_text(request.body, "privacy", request.query_privacy);
    if privacy.is_empty() {
        privacy = "0".to_string();
    }
    if name.is_empty() {
        return (json!({ "error": "Missing playlist name" }), 400);
    }

    let built = build_create_request(&name, &privacy, request.cookie, &io.seeds(), &io.config());
    let answer = answer_of(io.send(&built).await);
    // `request()` 只在 status === 200 时 resolve，否则 reject → 路由 `catch` → 500 `{}`。
    if !answer.resolved {
        return (json!({}), 500);
    }

    // `const created = (r.body && (r.body.playlist || r.body.data)) || {};`
    let upstream = answer.value["body"].clone();
    let created = if !js_truthy(&upstream) {
        json!({})
    } else {
        let playlist = upstream.get("playlist").cloned().unwrap_or(Value::Null);
        if js_truthy(&playlist) {
            playlist
        } else {
            let data = upstream.get("data").cloned().unwrap_or(Value::Null);
            if js_truthy(&data) {
                data
            } else {
                json!({})
            }
        }
    };
    // `body: r.body || r`
    let body = if js_truthy(&upstream) {
        upstream
    } else {
        answer.value.clone()
    };
    (
        json!({ "loggedIn": true, "playlist": created, "body": body }),
        200,
    )
}

/// `/api/playlist/add-song` 全流程。
///
/// 首选 `playlist_tracks`（eapi），失败退 `playlist_track_add`（weapi），两趟都失败回
/// 409（`code === 401` 时回 401）。`attempts` 把每一趟都记下来，前端靠它显示原因。
pub async fn handle_add_song<I: PlaylistEditIo>(
    io: &I,
    login: &EditLogin,
    request: AddSongRequest<'_>,
) -> (Value, u16) {
    if !login.ok() {
        return (login_required_body(), 401);
    }
    let pid = body_or_query(request.body, "pid", request.query_pid);
    // `body.id || body.ids || get('id') || get('ids')`
    let id = body_or_query(request.body, "id", request.query_id)
        .or_else(|| body_or_query(request.body, "ids", None))
        .or_else(|| {
            request
                .query_ids
                .filter(|text| !text.is_empty())
                .map(|text| Value::String(text.to_string()))
        });
    let (Some(pid), Some(id)) = (pid, id) else {
        return (json!({ "error": "Missing playlist id or song id" }), 400);
    };

    let tracks = split_track_ids(&id);
    let mut attempts: Vec<Value> = Vec::new();

    // ---- 首选：playlist_tracks（eapi），512 会翻倍重试一次 ----
    let built = build_manipulate_request(
        "add",
        &pid,
        &tracks,
        request.cookie,
        &io.seeds(),
        &io.config(),
    );
    let first = answer_of(io.send(&built).await);

    // 首选这条的返回形状：成功时 `{status:200, body:{...res}}`（**嵌套**），
    // 其它非 512 失败时 `{status:200, body:error.body}`（**扁平**）。
    let primary = if first.resolved {
        json!({ "status": 200, "body": first.value.clone() })
    } else if js_number(&first.value["body"]["code"]) == 512.0 {
        // `if (error.body.code === 512)` —— 严格相等，`request.js` 已把 code 归一成数字。
        let doubled: Vec<Value> = tracks.iter().chain(tracks.iter()).cloned().collect();
        let built = build_manipulate_request(
            "add",
            &pid,
            &doubled,
            request.cookie,
            &io.seeds(),
            &io.config(),
        );
        // 重试这一趟**不接**：resolve 就原样返回，reject 就直接抛到路由的 `catch`。
        let retry = answer_of(io.send(&built).await);
        if !retry.resolved {
            return (json!({}), 500);
        }
        retry.value
    } else {
        json!({ "status": 200, "body": first.value["body"].clone() })
    };

    let mut final_body = payload_body(&primary);
    let mut final_code = normalize_api_code(&primary);
    let mut final_message = normalize_api_message(&primary);
    let mut success = final_code == 200.0 && !js_truthy(&final_body["error"].clone());
    attempts.push(json!({
        "api": "playlist_tracks",
        "code": json_number(final_code),
        "message": final_message,
        "body": final_body,
    }));

    if !success {
        // ---- 兜底：playlist_track_add（weapi） ----
        let built =
            build_track_add_request(&pid, &tracks, request.cookie, &io.seeds(), &io.config());
        let answer = answer_of(io.send(&built).await);
        if answer.resolved {
            // resolve：`fallback.body || fallback`，code 还能用 `fallback.status` 兜底。
            let resolved = json!({
                "status": 200,
                "body": answer.value["body"].clone(),
                "cookie": [],
            });
            final_body = payload_body(&resolved);
            final_code = normalize_api_code(&resolved);
            final_message = normalize_api_message(&resolved);
        } else {
            // reject → 路由 `catch`：`errBody = err.body || err.response || {}`，
            // 之后 code / message 都只从 `errBody` 里取（没有 `payload.status` 兜底）。
            let err_body = answer.value["body"].clone();
            final_body = if js_truthy(&err_body) {
                err_body
            } else {
                json!({})
            };
            final_code = normalize_api_code(&final_body);
            final_message = normalize_api_message(&final_body);
        }
        success = final_code == 200.0 && !js_truthy(&final_body["error"].clone());
        attempts.push(json!({
            "api": "playlist_track_add",
            "code": json_number(final_code),
            "message": final_message,
            "body": final_body,
        }));
    }

    if !success {
        let error = if js_truthy(&final_message) {
            final_message
        } else {
            Value::String("PLAYLIST_ADD_FAILED".to_string())
        };
        let status = if final_code == 401.0 { 401 } else { 409 };
        let payload = json!({
            "loggedIn": true,
            "pid": pid,
            "id": id,
            "success": false,
            "code": json_number(final_code),
            "error": error,
            "attempts": attempts,
        });
        return (payload, status);
    }

    // `invalidateNeteasePlaylistTrackIndex(pid)` 由 handler 做（要动 TrackIndexCache）。
    let payload = json!({
        "loggedIn": true,
        "pid": pid,
        "id": id,
        "success": true,
        "code": json_number(final_code),
        "body": final_body,
        "attempts": attempts,
    });
    (payload, 200)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netease_request::RequestSeeds;

    fn seeds() -> RequestSeeds {
        RequestSeeds {
            now_ms: 1_700_000_000_000.0,
            anonymous_token: "anon".to_string(),
            device_id: Some("dev".to_string()),
            wnmcid: "wnm".to_string(),
            ntes_nuid_hex: "ab".repeat(16),
            nmtid_hex: "cd".repeat(16),
            request_id_random: 0.25,
            weapi_secret_key: "secret".to_string(),
        }
    }

    #[test]
    fn api_status_only_whitelists_body_code() {
        // HTTP 400 + 空体：body.code 不存在 → 不抬升 → 400（reject）。
        let response = EditResponse {
            status: 400,
            body: json!({}),
        };
        assert_eq!(api_status(&response), 400.0);

        // HTTP 200 + body.code 400：白名单抬回 200（resolve）。
        let response = EditResponse {
            status: 200,
            body: json!({ "code": 400 }),
        };
        assert_eq!(api_status(&response), 200.0);

        // code 是字符串也一样（`Number()` 归一）。
        let response = EditResponse {
            status: 200,
            body: json!({ "code": "502" }),
        };
        assert_eq!(api_status(&response), 200.0);

        // 超出 100..600 的落 400。
        let response = EditResponse {
            status: 200,
            body: json!({ "code": 999 }),
        };
        assert_eq!(api_status(&response), 400.0);

        // code 为 0（falsy）→ 退回 HTTP 状态。
        let response = EditResponse {
            status: 200,
            body: json!({ "code": 0 }),
        };
        assert_eq!(api_status(&response), 200.0);
    }

    #[test]
    fn normalize_code_and_message_read_both_levels() {
        // `payload.status` 兜底（扁平空体那条用例）。
        assert_eq!(
            normalize_api_code(&json!({ "status": 200, "body": {} })),
            200.0
        );
        // 嵌套体。
        assert_eq!(
            normalize_api_code(&json!({
                "status": 200,
                "body": { "status": 200, "body": { "code": 512 } },
            })),
            512.0
        );
        // 什么都没有 → 0。
        assert_eq!(normalize_api_code(&json!({})), 0.0);
        // `Number({})` 是 NaN —— 落成 `null` 由 `json_number` 负责。
        assert!(normalize_api_code(&json!({ "body": { "code": {} } })).is_nan());

        // 消息的取值顺序：message → msg → error，然后是嵌套体。
        assert_eq!(
            normalize_api_message(&json!({ "body": { "msg": "第一层" } })),
            json!("第一层")
        );
        assert_eq!(
            normalize_api_message(&json!({ "body": { "body": { "error": "第二层" } } })),
            json!("第二层")
        );
        // 什么都没有是**空串**，`attempts[].message` 会照抄它。
        assert_eq!(normalize_api_message(&json!({})), json!(""));
    }

    #[test]
    fn track_ids_are_split_without_trimming() {
        assert_eq!(
            split_track_ids(&json!("34, 56")),
            vec![json!("34"), json!(" 56")]
        );
        assert_eq!(split_track_ids(&json!(123)), vec![json!("123")]);
        // 空段保留（跟 `String(id).split(',')` 一致）。
        assert_eq!(
            split_track_ids(&json!("1,,2")),
            vec![json!("1"), json!(""), json!("2")]
        );
    }

    /// 传输失败**不是**白名单里的 502 成功：`resolved` 是 `request()` 内部算的，
    /// 不能事后用 `body.code` 反推。
    #[tokio::test]
    async fn transport_failure_is_not_a_whitelisted_success() {
        struct FailingIo;
        impl PlaylistEditIo for FailingIo {
            fn seeds(&self) -> RequestSeeds {
                seeds()
            }
            fn config(&self) -> NeteaseConfig {
                NeteaseConfig::default()
            }
            async fn send(&self, _built: &BuiltRequest) -> Result<EditResponse, String> {
                Err("boom".to_string())
            }
        }

        let login = EditLogin {
            logged_in: true,
            user_id: json!("42"),
        };
        let body = json!({ "name": "x" });
        let (payload, status) = handle_playlist_create(
            &FailingIo,
            &login,
            CreateRequest {
                body: &body,
                query_name: None,
                query_privacy: None,
                cookie: "MUSIC_U=abc",
            },
        )
        .await;
        assert_eq!(status, 500);
        assert_eq!(payload, json!({}));

        // 收藏：首选 502 → 兜底也 502 → 409，错误文案取 `msg`。
        let body = json!({ "pid": "12", "id": "34" });
        let (payload, status) = handle_add_song(
            &FailingIo,
            &login,
            AddSongRequest {
                body: &body,
                query_pid: None,
                query_id: None,
                query_ids: None,
                cookie: "MUSIC_U=abc",
            },
        )
        .await;
        assert_eq!(status, 409);
        assert_eq!(payload["success"], json!(false));
        assert_eq!(payload["code"], json!(502));
        assert_eq!(payload["error"], json!("boom"));
        assert_eq!(payload["attempts"].as_array().map(Vec::len), Some(2));
    }
}
