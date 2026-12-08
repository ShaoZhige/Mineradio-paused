//! `/api/user/playlists`（网易云「我的歌单」，左侧列表）。
//!
//! 一条上游（`user_playlist` → `POST /weapi/user/playlist`）分出两条路：
//!
//! - **全量**：从 `offset=0` 一页页翻，每页 200 条、最多 80 页，按 id 去重。
//! - **分页**（带 `limit` / `offset` / `paged` 任意一个）：只发一趟，回
//!   `total` / `nextOffset` / `hasMore` 并打上 `partial: true`。
//!
//! ## 照抄 JS 的四处
//!
//! 1. **未登录不是 401**：这条路由回 **200** + `{ loggedIn: false, playlists: [] }`。
//!    红心那两条是 401 —— 两者守卫不同，别顺手统一。
//! 2. **`paged` 只判断「有没有这个键」**：`?paged=`（空值）也算分页，因为 JS 用的是
//!    `searchParams.has('paged')` 而不是 `get()`。同理 `?limit=0` 走的是**全量**那条路
//!    （`requestedLimit` 为 0 是 falsy）。
//! 3. **`parseInt(x || '0', 10) || 0` 是前缀解析**：`'12abc'` → 12，解析不出是 `NaN`
//!    被 `|| 0` 折成 0，负数被 `Math.max(0, …)` 夹成 0。
//! 4. **分页的 `total` 会被抬到 `offset + 本页条数`**，而全量那趟在 `total` 缺失时
//!    沿用**上一页**留下的值（`body.total || body.count || total`）。
//!
//! 回包里的歌单对象统一过 [`map_netease_playlist_meta`]，`creator` 只取昵称、
//! `subscribed` 是布尔、`specialType` 缺省是数字 0。

use serde_json::{json, Value};

use crate::js::{js_number, js_parse_int, js_string, js_truthy, json_number};
use crate::netease_mapping::map_netease_playlist_meta;
use crate::netease_request::{
    build_request, BuiltRequest, NeteaseConfig, RequestOptions, RequestSeeds,
};

/// `user_playlist.js` 打的 URI。
pub const USER_PLAYLIST_URI: &str = "/api/user/playlist";
/// `NETEASE_PLAYLIST_SYNC_PAGE_SIZE`。
pub const SYNC_PAGE_SIZE: i64 = 200;
/// `NETEASE_PLAYLIST_SYNC_MAX_PAGES`。
pub const SYNC_MAX_PAGES: usize = 80;
/// 分页模式没给 `limit` 时的缺省值（`fetchNeteaseUserPlaylistsPage` 的 `'48'`）。
pub const DEFAULT_PAGE_LIMIT: f64 = 48.0;

/// 一次上游应答：`{status, body}`（JS 的 `r.status` / `r.body`）。
#[derive(Debug, Clone, Default)]
pub struct PlaylistResponse {
    pub status: i64,
    pub body: Value,
}

/// 出网原语。只有一趟 `send`：这条路由不并发、不重试。
#[allow(async_fn_in_trait)]
pub trait UserPlaylistsIo {
    fn seeds(&self) -> RequestSeeds;
    fn config(&self) -> NeteaseConfig;
    /// `Err` = 没发出去 / 网络层失败（JS 那边是 promise reject → 路由 500）。
    async fn send(&self, built: &BuiltRequest) -> Result<PlaylistResponse, String>;
}

/// `getLoginInfo()` 里这条路由关心的两个字段。
#[derive(Debug, Clone, Default)]
pub struct PlaylistsLogin {
    pub logged_in: bool,
    pub user_id: Value,
}

/// 路由从 `url.searchParams` 取到的三个值。
///
/// `paged` 是 `has('paged')` 的结果 —— **空值也算有**，所以不能与 `limit` 合成一个
/// `Option<&str>`。
#[derive(Debug, Clone, Default)]
pub struct PlaylistsQuery<'a> {
    pub limit: Option<&'a str>,
    pub offset: Option<&'a str>,
    pub paged: bool,
}

/// 空 cookie 在 JS 里是 falsy —— `request.js` 的 `options.cookie || {}` 把它当
/// 「没有用户 cookie」。用 `null` 表达同一件事。
fn cookie_value(cookie: &str) -> Value {
    if cookie.is_empty() {
        Value::Null
    } else {
        Value::String(cookie.to_string())
    }
}

fn options(cookie: &str, ua: &str) -> RequestOptions {
    RequestOptions {
        // `createOption(query, 'weapi')` —— 这条上游**显式**要 weapi。
        crypto: "weapi".to_string(),
        cookie: cookie_value(cookie),
        ua: ua.to_string(),
        real_ip: String::new(),
        e_r: None,
        domain: String::new(),
        check_token: false,
        headers: Vec::new(),
    }
}

/// `user_playlist({ uid, limit, offset, cookie, timestamp })` →
/// `POST /weapi/user/playlist`。
///
/// data 是 `{ uid, limit, offset, includeVideo: true }`，键序照模块原样。
/// `timestamp` 在 `createOption` 里没被用到（`option.js` 只挑 crypto / cookie / ua /
/// proxy / realIP / e_r / domain / checkToken），所以这里不传。
pub fn build_user_playlist_request(
    uid: &Value,
    limit: i64,
    offset: i64,
    cookie: &str,
    ua: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = json!({
        "uid": uid.clone(),
        "limit": limit,
        "offset": offset,
        "includeVideo": true,
    });
    build_request(
        USER_PLAYLIST_URI,
        &data,
        &options(cookie, ua),
        seeds,
        config,
    )
}

/// `Math.max(0, parseInt(raw || '0', 10) || 0)`。
pub fn requested_number(raw: Option<&str>) -> f64 {
    // `x || '0'`：缺键、空串都落到 '0'。
    let text = raw.filter(|text| !text.is_empty()).unwrap_or("0");
    let parsed = js_parse_int(text, 10);
    // `|| 0`：NaN 折成 0。
    let value = if parsed.is_nan() { 0.0 } else { parsed };
    value.max(0.0)
}

/// `Math.max(1, Math.min(200, parseInt(limit || '48', 10) || 48))`。
fn clamp_page_limit(limit: f64) -> i64 {
    let parsed = if limit.is_nan() { f64::NAN } else { limit };
    let value = if parsed.is_nan() || parsed == 0.0 {
        DEFAULT_PAGE_LIMIT
    } else {
        parsed
    };
    // `Math.max(1, Math.min(200, ·))`：`-5` → 1，`5000` → 200。
    let clamped = value.min(SYNC_PAGE_SIZE as f64).max(1.0);
    clamped as i64
}

/// `Math.max(0, parseInt(offset || '0', 10) || 0)`。
fn clamp_page_offset(offset: f64) -> i64 {
    let value = if offset.is_nan() { 0.0 } else { offset };
    if value < 0.0 {
        0
    } else if value > i64::MAX as f64 {
        i64::MAX
    } else {
        value as i64
    }
}

/// `const body = r.body || r || {}`。
fn response_body(response: &PlaylistResponse) -> Value {
    if js_truthy(&response.body) {
        response.body.clone()
    } else {
        // `r` 在 API 包里是 `{status, headers, body}`；这里只保留可观测的两个字段。
        json!({ "status": response.status, "body": response.body })
    }
}

/// `Array.isArray(body.playlist) ? body.playlist : []`。
fn raw_playlists(body: &Value) -> Vec<Value> {
    match body.get("playlist") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

/// `Number(body.total || body.count || fallback) || fallback`。
fn pick_total(body: &Value, fallback: f64) -> f64 {
    let candidate = body
        .get("total")
        .filter(|value| js_truthy(value))
        .or_else(|| body.get("count").filter(|value| js_truthy(value)))
        .cloned()
        .unwrap_or_else(|| json_number(fallback));
    let parsed = js_number(&candidate);
    // `Number(...) || total`：NaN / 0 都回到 fallback。
    if parsed.is_nan() || parsed == 0.0 {
        fallback
    } else {
        parsed
    }
}

/// `mergeUniqueNeteasePlaylists` 的单条判定：`String(pl && pl.id || '').trim()`。
fn playlist_key(pl: &Value) -> String {
    let id = if js_truthy(pl) {
        pl.get("id").cloned().unwrap_or(Value::Null)
    } else {
        pl.clone()
    };
    let id = if js_truthy(&id) { id } else { json!("") };
    js_string(&id).trim().to_string()
}

/// `mapNeteasePlaylistMeta(pl, pl && pl.id)`。
///
/// 这里比 [`map_netease_playlist_meta`] 多一步：**JS 的 `undefined` 与 `null` 不同**。
/// `pl && pl.id` 在 `pl` 没有 `id` 键时是 `undefined`，而 `id: pl.id || fallbackId`
/// 两边都 falsy 就得到 `undefined` —— `JSON.stringify` 会把**整个 `id` 键丢掉**，
/// 不是写成 `null`。`pl` 本身是 `null` 时 fallback 就是 `null`，那个 `id: null`
/// 反而会**保留**。回放里两条用例分别钉住这两种形状。
fn map_one(pl: &Value) -> Value {
    // `pl && pl.id`，附带「它是 undefined 吗」。
    let (fallback, fallback_is_undefined) = if js_truthy(pl) {
        match pl.get("id") {
            Some(id) => (id.clone(), false),
            // 没有 `id` 键 ⇒ JS 取到 undefined（JSON 里根本表达不了这个值）。
            None => (Value::Null, true),
        }
    } else {
        // `pl` 本身 falsy：整条表达式就是 `pl`（`null` 会原样落到回包里）。
        (pl.clone(), false)
    };

    let mut mapped = map_netease_playlist_meta(pl, &fallback);
    if fallback_is_undefined {
        if let Some(map) = mapped.as_object_mut() {
            map.shift_remove("id");
        }
    }
    mapped
}

/// `fetchNeteaseUserPlaylistsPage(uid, limit, offset)`：只发一趟。
pub async fn fetch_page<I: UserPlaylistsIo>(
    io: &I,
    uid: &Value,
    limit: f64,
    offset: f64,
    cookie: &str,
) -> Result<Value, String> {
    let limit = clamp_page_limit(limit);
    let offset = clamp_page_offset(offset);
    let ua = crate::netease_request::UA_WEAPI_PC;
    let built =
        build_user_playlist_request(uid, limit, offset, cookie, ua, &io.seeds(), &io.config());
    let response = io.send(&built).await?;
    let body = response_body(&response);
    let playlists = raw_playlists(&body);

    let total = pick_total(&body, 0.0);
    let total = total.max(offset as f64 + playlists.len() as f64);
    let next_offset = offset as f64 + playlists.len() as f64;
    // `total ? nextOffset < total : playlists.length >= limit`
    let has_more = if total != 0.0 {
        next_offset < total
    } else {
        playlists.len() as i64 >= limit
    };

    Ok(json!({
        "playlists": playlists,
        "total": json_number(total),
        "offset": json_number(offset as f64),
        "limit": json_number(limit as f64),
        "nextOffset": json_number(next_offset),
        "hasMore": has_more,
    }))
}

/// `fetchAllNeteaseUserPlaylists(uid, maxItems)`：翻页直到尽头 / 够数 / 满 80 页。
///
/// `max_items` 是 `requestedLimit`（可能是 0 = 不限，JS 里 0 是 falsy）。
pub async fn fetch_all<I: UserPlaylistsIo>(
    io: &I,
    uid: &Value,
    max_items: f64,
    cookie: &str,
) -> Result<Vec<Value>, String> {
    let ua = crate::netease_request::UA_WEAPI_PC;
    let seeds = io.seeds();
    let config = io.config();

    let mut playlists: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut total = 0.0_f64;
    let mut offset = 0_i64;

    for _ in 0..SYNC_MAX_PAGES {
        let built =
            build_user_playlist_request(uid, SYNC_PAGE_SIZE, offset, cookie, ua, &seeds, &config);
        let response = io.send(&built).await?;
        let body = response_body(&response);
        let raw = raw_playlists(&body);

        total = pick_total(&body, total);
        for pl in &raw {
            let key = playlist_key(pl);
            // `if (!id || seen.has(id)) return;`
            if key.is_empty() || seen.contains(&key) {
                continue;
            }
            seen.push(key);
            playlists.push(pl.clone());
        }

        // 这三条 break 的**顺序**是契约：`maxItems` 先于「本页不满」。
        if max_items != 0.0 && playlists.len() as f64 >= max_items {
            break;
        }
        if raw.is_empty() || (raw.len() as i64) < SYNC_PAGE_SIZE {
            break;
        }
        if total != 0.0 && playlists.len() as f64 >= total {
            break;
        }
        offset += SYNC_PAGE_SIZE;
    }

    if max_items != 0.0 && playlists.len() as f64 > max_items {
        let take = max_items.max(0.0) as usize;
        playlists.truncate(take);
    }
    Ok(playlists)
}

/// `/api/user/playlists` 的完整编排（含未登录那条分支）。
///
/// `Err` = 外层 `catch`（JS 回 500 `{ error, loggedIn: false, playlists: [] }`）。
pub async fn handle_user_playlists<I: UserPlaylistsIo>(
    io: &I,
    login: &PlaylistsLogin,
    query: PlaylistsQuery<'_>,
    cookie: &str,
) -> Result<Value, String> {
    // `if (!info.loggedIn || !info.userId)` —— 这里**不是** 401。
    if !login.logged_in || !js_truthy(&login.user_id) {
        return Ok(json!({ "loggedIn": false, "playlists": [] }));
    }

    let requested_limit = requested_number(query.limit);
    let requested_offset = requested_number(query.offset);

    // `requestedLimit || requestedOffset || has('paged')`
    if requested_limit != 0.0 || requested_offset != 0.0 || query.paged {
        let page_limit = if requested_limit != 0.0 {
            requested_limit
        } else {
            DEFAULT_PAGE_LIMIT
        };
        let page = fetch_page(io, &login.user_id, page_limit, requested_offset, cookie).await?;
        let raw = page
            .get("playlists")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mapped: Vec<Value> = raw.iter().map(map_one).collect();
        return Ok(json!({
            "loggedIn": true,
            "userId": login.user_id.clone(),
            "playlists": mapped,
            "total": page.get("total").cloned().unwrap_or(Value::Null),
            "offset": page.get("offset").cloned().unwrap_or(Value::Null),
            "limit": page.get("limit").cloned().unwrap_or(Value::Null),
            "nextOffset": page.get("nextOffset").cloned().unwrap_or(Value::Null),
            "hasMore": page.get("hasMore").cloned().unwrap_or(Value::from(false)),
            "partial": true,
        }));
    }

    let raw = fetch_all(io, &login.user_id, requested_limit, cookie).await?;
    let list: Vec<Value> = raw.iter().map(map_one).collect();
    Ok(json!({
        "loggedIn": true,
        "userId": login.user_id.clone(),
        "playlists": list,
    }))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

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

    /// 按顺序回包，顺便记下每次的 (limit, offset)。
    struct FakeIo {
        pages: RefCell<Vec<Value>>,
        seen: RefCell<Vec<(Value, Value)>>,
        fail_at: Option<usize>,
    }

    impl FakeIo {
        fn new(pages: Vec<Value>) -> Self {
            FakeIo {
                pages: RefCell::new(pages),
                seen: RefCell::new(Vec::new()),
                fail_at: None,
            }
        }
    }

    impl UserPlaylistsIo for FakeIo {
        fn seeds(&self) -> RequestSeeds {
            seeds()
        }
        fn config(&self) -> NeteaseConfig {
            NeteaseConfig::default()
        }
        async fn send(&self, built: &BuiltRequest) -> Result<PlaylistResponse, String> {
            let index = self.seen.borrow().len();
            self.seen.borrow_mut().push((
                built.payload["limit"].clone(),
                built.payload["offset"].clone(),
            ));
            if self.fail_at == Some(index) {
                return Err("boom".to_string());
            }
            let body = self
                .pages
                .borrow()
                .get(index)
                .cloned()
                .unwrap_or_else(|| json!({}));
            Ok(PlaylistResponse { status: 200, body })
        }
    }

    fn login() -> PlaylistsLogin {
        PlaylistsLogin {
            logged_in: true,
            user_id: json!("42"),
        }
    }

    #[test]
    fn requested_number_follows_parse_int() {
        // 前缀解析：`'12abc'` → 12。
        assert_eq!(requested_number(Some("12abc")), 12.0);
        // 解析不出 → NaN → `|| 0` → 0。
        assert_eq!(requested_number(Some("abc")), 0.0);
        // 缺键 / 空串都落 '0'。
        assert_eq!(requested_number(None), 0.0);
        assert_eq!(requested_number(Some("")), 0.0);
        // 负数被 Math.max(0, ·) 夹成 0。
        assert_eq!(requested_number(Some("-5")), 0.0);
        // 前导空白与正号。
        assert_eq!(requested_number(Some("  7 ")), 7.0);
        assert_eq!(requested_number(Some("+8")), 8.0);
        // `, 10` 的基数：`0x10` 在十进制下读到 x 就停 → 0。
        assert_eq!(requested_number(Some("0x10")), 0.0);
    }

    #[test]
    fn page_limit_clamps_like_js() {
        assert_eq!(clamp_page_limit(0.0), 48);
        assert_eq!(clamp_page_limit(5000.0), 200);
        assert_eq!(clamp_page_limit(-9.0), 1);
        assert_eq!(clamp_page_limit(12.0), 12);
    }

    #[tokio::test]
    async fn guest_gets_empty_list_not_401() {
        let io = FakeIo::new(vec![]);
        let payload = handle_user_playlists(
            &io,
            &PlaylistsLogin::default(),
            PlaylistsQuery::default(),
            "",
        )
        .await
        .expect("未登录不该失败");
        assert_eq!(payload, json!({ "loggedIn": false, "playlists": [] }));
        // 一次都不该出网。
        assert!(io.seen.borrow().is_empty());
    }

    #[tokio::test]
    async fn paged_query_returns_partial_fields() {
        let io = FakeIo::new(vec![json!({
            "playlist": [
                { "id": 1, "name": "a", "trackCount": 3, "creator": { "nickname": "shao" } },
                { "id": 2, "name": "b", "subscribed": true, "specialType": 5 }
            ],
            "total": 10
        })]);
        let payload = handle_user_playlists(
            &io,
            &login(),
            PlaylistsQuery {
                limit: Some("2"),
                offset: Some("4"),
                paged: false,
            },
            "MUSIC_U=abc",
        )
        .await
        .expect("不该失败");

        assert_eq!(payload["partial"], json!(true));
        assert_eq!(payload["total"], json!(10));
        assert_eq!(payload["offset"], json!(4));
        assert_eq!(payload["limit"], json!(2));
        assert_eq!(payload["nextOffset"], json!(6));
        assert_eq!(payload["hasMore"], json!(true));
        assert_eq!(payload["playlists"][0]["creator"], json!("shao"));
        assert_eq!(payload["playlists"][1]["specialType"], json!(5));
        // 上游拿到的是 (limit=2, offset=4)。
        assert_eq!(
            *io.seen.borrow(),
            vec![(json!(2), json!(4))],
            "分页只该发一趟"
        );
    }

    #[tokio::test]
    async fn empty_paged_flag_still_goes_paged() {
        // `?paged=`（空值）也走分页：JS 用的是 `has('paged')`。
        let io = FakeIo::new(vec![json!({ "playlist": [], "total": 0 })]);
        let payload = handle_user_playlists(
            &io,
            &login(),
            PlaylistsQuery {
                limit: None,
                offset: None,
                paged: true,
            },
            "",
        )
        .await
        .expect("不该失败");
        assert_eq!(payload["partial"], json!(true));
        assert_eq!(payload["limit"], json!(48), "缺 limit 时落 48");
        assert_eq!(payload["hasMore"], json!(false));
    }

    #[tokio::test]
    async fn full_sync_stops_on_short_page() {
        // id 从 1 开始：`id: 0` 会被去重逻辑当成空键丢掉（见下一个测试）。
        let first_page: Vec<Value> = (1..=SYNC_PAGE_SIZE)
            .map(|index| json!({ "id": index, "name": format!("p{index}") }))
            .collect();
        let io = FakeIo::new(vec![
            json!({ "playlist": first_page, "total": 500 }),
            json!({ "playlist": [{ "id": 999, "name": "last" }], "total": 500 }),
        ]);
        let payload = handle_user_playlists(&io, &login(), PlaylistsQuery::default(), "")
            .await
            .expect("不该失败");
        let list = payload["playlists"].as_array().expect("数组");
        assert_eq!(list.len(), SYNC_PAGE_SIZE as usize + 1);
        // 两趟：(200,0) 与 (200,200)。
        assert_eq!(
            *io.seen.borrow(),
            vec![(json!(200), json!(0)), (json!(200), json!(SYNC_PAGE_SIZE)),]
        );
    }

    #[tokio::test]
    async fn zero_limit_without_offset_is_still_full_sync() {
        // `?limit=0`：`requestedLimit` 是 0（falsy），所以走**全量**那条路，
        // 而且 `maxItems` 也是 0 ⇒ 不限条数。
        let io = FakeIo::new(vec![json!({
            "playlist": [{ "id": 1 }, { "id": 2 }],
            "total": 2
        })]);
        let payload = handle_user_playlists(
            &io,
            &login(),
            PlaylistsQuery {
                limit: Some("0"),
                offset: None,
                paged: false,
            },
            "",
        )
        .await
        .expect("不该失败");
        assert!(payload.get("partial").is_none(), "limit=0 不该走到分页分支");
        assert_eq!(payload["playlists"].as_array().map(Vec::len), Some(2));
        // 全量那条路每页固定 200。
        assert_eq!(*io.seen.borrow(), vec![(json!(200), json!(0))]);
    }

    #[tokio::test]
    async fn full_sync_dedupes_by_id_and_ignores_empty_ids() {
        let io = FakeIo::new(vec![json!({
            "playlist": [
                { "id": 1, "name": "first" },
                { "id": 1, "name": "dup" },
                { "id": 0, "name": "zero-id-is-dropped" },
                { "name": "no-id" },
                { "id": 2, "name": "second" }
            ],
            "total": 2
        })]);
        let payload = handle_user_playlists(&io, &login(), PlaylistsQuery::default(), "")
            .await
            .expect("不该失败");
        let names: Vec<&str> = payload["playlists"]
            .as_array()
            .expect("数组")
            .iter()
            .map(|item| item["name"].as_str().unwrap_or(""))
            .collect();
        // `String(pl.id || '').trim()`：id=0 与无 id 都被当成空键丢掉，重复的 1 只留第一次。
        assert_eq!(names, vec!["first", "second"]);
    }

    #[tokio::test]
    async fn upstream_failure_surfaces_as_error() {
        let mut io = FakeIo::new(vec![json!({ "playlist": [] })]);
        io.fail_at = Some(0);
        let error = handle_user_playlists(&io, &login(), PlaylistsQuery::default(), "")
            .await
            .expect_err("上游抛错应当变成 Err");
        assert_eq!(error, "boom");
    }
}
