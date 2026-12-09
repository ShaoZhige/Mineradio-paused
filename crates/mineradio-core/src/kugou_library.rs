//! 酷狗「我的歌单」两读：`/api/kugou/user/playlists` 与 `/api/kugou/playlist/tracks`。
//!
//! 对应 `server/kugou-api.js` 的 `handleKugouUserPlaylists` / `handleKugouPlaylistTracks`。
//! 两趟都走 H5 网关（`/v7/get_all_list`、`/v4/get_list_all_file`），`playbackReady`
//! 是硬闸：不能放歌的 cookie 连请求都不发。
//!
//! 容易抄错的地方：
//!
//! 1. **歌单接口没有独立资料请求**：昵称头像从「我的歌单」列表项的建单人字段里抠，
//!    问不到就退 `auth.nickname` / `auth.avatar`（两者都空时仍是空串，不是 `酷狗 <id>`，
//!    后者属于登录接口的 `getKugouLoginInfo`）。
//! 2. **`hasListShape` 的六个位置**：`data.info`、`data.list`、`info.collect`、
//!    `info.love`、`info.self`、`info.list`，任何一个 `Array.isArray` 都算数；
//!    但 `status` 必须是数字 `1`（`Number(status) !== 1` 会抛）。
//! 3. **歌曲列表是倒序的**：接口按「最早在前」返回，页面要「最新在前」，
//!    所以 `reverseKugouTracks` 之后 `playlistIndex` 要按反转后的顺序重排；分页时
//!    `playlistIndex` 的基数是**页面 offset**，不是接口页起点。
//! 4. **分页是"从尾部切"**：先探第 1 页拿 `total`，再算
//!    `origStart = max(0, total - offset - pagesize)`、`origEnd = total - offset`，
//!    按 `pagesize` 折算上游页码，可能跨页拼；`fetchOrigRange` 里 `take <= 0` 就停，
//!    不会因为上游 0 条而无限循环。
//! 5. **非 paged 走"全量循环"**：最多 500 轮，空页 / 不满页 / 已达 total 任一即停；
//!    最后统一倒序一次。`total` 取 `data.count || tracks.length`。
//! 6. **错误体里 `upstreamCode` 是"有才出现"的键**：网关 `status === 0` 时把
//!    `error_code` 抬成 `err.upstreamCode`；普通网络错误没有这个键，
//!    `JSON.stringify` 会把它整个丢掉。
//! 7. **`KUGOU_AUTH_EXPIRED_CODES` 只有 `20017/20018`**，命中时 `authExpired: true`
//!    且 `message` 换成「酷狗登录已过期，请重新登录」，否则统一「酷狗歌单加载失败」。
//!
//! 刻意没搬：`kugouPlaylistTracksCache`（全量歌单 10 分钟缓存）。它只决定"打几趟"，
//! 不改变字段；回放里每条用例都是全新调用，缓存不参与。

use serde_json::{json, Map, Value};

use crate::js::{js_number, js_string, js_truthy, num};
use crate::kugou_credentials::{extract_auth, parse_list_id, KugouAuth};
use crate::kugou_login::{h5_request, H5Options, KugouRequest};
use crate::kugou_mapping::{
    extract_gateway_playlist_lists, map_playlist_item, map_playlist_track, pick_profile_from_lists,
};

/// `KUGOU_AUTH_EXPIRED_CODES`。
pub const KUGOU_AUTH_EXPIRED_CODES: &[f64] = &[20017.0, 20018.0];

/// 网关错误。`upstream_code` 对应 JS 的 `err.upstreamCode`，可有可无。
#[derive(Debug, Clone, PartialEq)]
pub struct KugouIoError {
    pub message: String,
    pub upstream_code: Option<f64>,
}

impl KugouIoError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            upstream_code: None,
        }
    }

    pub fn with_code(message: impl Into<String>, code: f64) -> Self {
        Self {
            message: message.into(),
            upstream_code: Some(code),
        }
    }
}

impl From<String> for KugouIoError {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

/// 酷狗歌单两读的唯一出网入口。
#[allow(async_fn_in_trait)]
pub trait KugouLibraryIo {
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, KugouIoError>;
}

fn is_auth_expired(code: Option<f64>) -> bool {
    matches!(code, Some(value) if KUGOU_AUTH_EXPIRED_CODES.contains(&value))
}

fn text_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        _ => js_string(value),
    }
}

/// JS `Number(auth.userid)` —— 空串是 `0`，非数字是 `NaN`（序列化成 `null`）。
fn userid_number(auth: &KugouAuth) -> Value {
    let number = js_number(&Value::String(auth.userid.clone()));
    if number.is_finite() {
        num(number)
    } else {
        Value::Null
    }
}

/// JS 的 `a || b || c` 链，返回第一个「truthy」的引用。
fn first_truthy<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|value| js_truthy(value))
}

/// `[a, b, c].some(Array.isArray)`。
fn any_array(values: &[Option<&Value>]) -> bool {
    values
        .iter()
        .flatten()
        .any(|value| value.as_array().is_some())
}

/// `mapKugouPlaylistItem(pl).filter(pl => pl.id && pl.name)`。
fn mapped_playlists(lists: &Value) -> Vec<Value> {
    let items: &[Value] = lists.as_array().map(Vec::as_slice).unwrap_or(&[]);
    items
        .iter()
        .map(map_playlist_item)
        .filter(|playlist| {
            js_truthy(playlist.get("id").unwrap_or(&Value::Null))
                && js_truthy(playlist.get("name").unwrap_or(&Value::Null))
        })
        .collect()
}

/// `handleKugouUserPlaylists(cookie)`。
pub async fn handle_user_playlists<I: KugouLibraryIo>(io: &I, cookie: &str, now_ms: f64) -> Value {
    let auth = extract_auth(&Value::String(cookie.to_string()));
    let mut body = Map::new();
    body.insert("provider".into(), Value::String("kugou".into()));
    body.insert("loggedIn".into(), Value::Bool(auth.logged_in));
    if !auth.playback_ready {
        body.insert("playbackReady".into(), Value::Bool(false));
        body.insert("playlists".into(), json!([]));
        body.insert("error".into(), Value::String("KUGOU_AUTH_REQUIRED".into()));
        body.insert("authExpired".into(), Value::Bool(true));
        body.insert(
            "message".into(),
            Value::String("酷狗登录已过期，请重新登录".into()),
        );
        return Value::Object(body);
    }

    let request = match h5_request(
        &auth,
        cookie,
        now_ms,
        &H5Options {
            path: "/v7/get_all_list",
            router: Some("cloudlist.service.kugou.com"),
            params: json!({ "plat": num(1.0) }),
            body: Some(json!({
                "userid": userid_number(&auth),
                "token": auth.token,
                "total_ver": num(979.0),
                "type": num(2.0),
                "page": num(1.0),
                "pagesize": num(50.0),
            })),
            timeout_ms: None,
        },
    ) {
        Ok(request) => request,
        Err(message) => return playlists_error(message, None),
    };

    let payload = match io.request_json(&request).await {
        Ok(payload) => payload,
        Err(error) => return playlists_error(error.message, error.upstream_code),
    };

    match playlists_success(&payload, &auth) {
        Ok(value) => value,
        Err(message) => playlists_error(message, None),
    }
}

fn playlists_success(payload: &Value, auth: &KugouAuth) -> Result<Value, String> {
    let data = payload.get("data").cloned().unwrap_or(json!({}));
    let info = first_truthy(&[data.get("info"), Some(&data)])
        .cloned()
        .unwrap_or(json!({}));
    let has_list_shape = any_array(&[
        data.get("info"),
        data.get("list"),
        info.get("collect"),
        info.get("love"),
        info.get("self"),
        info.get("list"),
    ]);
    let status = payload.get("status").unwrap_or(&Value::Null);
    if js_number(status) != 1.0 || !has_list_shape {
        return Err("KUGOU_PLAYLIST_RESPONSE_INVALID".to_string());
    }
    let lists = extract_gateway_playlist_lists(&data);
    let profile = pick_profile_from_lists(&lists, auth);
    let playlists = mapped_playlists(&lists);

    let mut body = Map::new();
    body.insert("provider".into(), Value::String("kugou".into()));
    body.insert("loggedIn".into(), Value::Bool(true));
    body.insert("playbackReady".into(), Value::Bool(true));
    body.insert("libraryReady".into(), Value::Bool(true));
    body.insert("userId".into(), Value::String(auth.userid.clone()));
    body.insert(
        "nickname".into(),
        Value::String(if auth.nickname.is_empty() {
            text_value(profile.get("nickname").unwrap_or(&Value::Null))
        } else {
            auth.nickname.clone()
        }),
    );
    body.insert(
        "avatar".into(),
        Value::String(if auth.avatar.is_empty() {
            text_value(profile.get("avatar").unwrap_or(&Value::Null))
        } else {
            auth.avatar.clone()
        }),
    );
    body.insert("playlists".into(), Value::Array(playlists));
    Ok(Value::Object(body))
}

fn playlists_error(message: String, upstream_code: Option<f64>) -> Value {
    let auth_expired = is_auth_expired(upstream_code);
    let mut body = Map::new();
    body.insert("provider".into(), Value::String("kugou".into()));
    body.insert("loggedIn".into(), Value::Bool(true));
    body.insert("playbackReady".into(), Value::Bool(true));
    body.insert("libraryReady".into(), Value::Bool(false));
    body.insert("playlists".into(), json!([]));
    body.insert(
        "error".into(),
        Value::String(if message.is_empty() {
            "KUGOU_PLAYLIST_FAILED".to_string()
        } else {
            message
        }),
    );
    if let Some(code) = upstream_code {
        body.insert("upstreamCode".into(), num(code));
    }
    body.insert("authExpired".into(), Value::Bool(auth_expired));
    body.insert(
        "message".into(),
        Value::String(if auth_expired {
            "酷狗登录已过期，请重新登录".to_string()
        } else {
            "酷狗歌单加载失败，请稍后重试".to_string()
        }),
    );
    Value::Object(body)
}

/// 单页结果。
struct Page {
    tracks: Vec<Value>,
    total: f64,
}

/// `fetchPage(pageNo, baseOffset)`。
#[allow(clippy::too_many_arguments)]
async fn fetch_page<I: KugouLibraryIo>(
    io: &I,
    auth: &KugouAuth,
    cookie: &str,
    listid: &str,
    pagesize: f64,
    page_no: f64,
    base_offset: f64,
    now_ms: f64,
) -> Result<Page, KugouIoError> {
    let listid_value = {
        let number = js_number(&Value::String(listid.to_string()));
        if number.is_finite() && number != 0.0 {
            num(number)
        } else {
            Value::String(listid.to_string())
        }
    };
    let request = h5_request(
        auth,
        cookie,
        now_ms,
        &H5Options {
            path: "/v4/get_list_all_file",
            router: Some("cloudlist.service.kugou.com"),
            params: json!({ "plat": num(1.0) }),
            body: Some(json!({
                "listid": listid_value,
                "userid": userid_number(auth),
                "area_code": num(1.0),
                "show_relate_goods": num(0.0),
                "pagesize": num(pagesize),
                "allplatform": num(1.0),
                "show_cover": num(1.0),
                "type": num(0.0),
                "token": auth.token,
                "page": num(page_no),
            })),
            timeout_ms: None,
        },
    )?;
    let payload = io.request_json(&request).await?;

    let data = payload.get("data").cloned().unwrap_or(json!({}));
    let chunk = first_truthy(&[
        data.get("info"),
        data.get("songs"),
        data.get("lists"),
        data.get("file"),
    ])
    .cloned()
    .unwrap_or(json!([]));
    let valid = js_number(payload.get("status").unwrap_or(&Value::Null)) == 1.0
        && any_array(&[
            data.get("info"),
            data.get("songs"),
            data.get("lists"),
            data.get("file"),
            chunk.get("file"),
        ]);
    if !valid {
        return Err(KugouIoError::new("KUGOU_PLAYLIST_TRACKS_RESPONSE_INVALID"));
    }
    let list: &[Value] = match chunk.as_array() {
        Some(items) => items,
        None => chunk
            .get("file")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
    };
    let mut tracks = Vec::new();
    for (index, item) in list.iter().enumerate() {
        let mut mapped = map_playlist_track(item);
        if let Value::Object(map) = &mut mapped {
            let mut added_at = 0.0;
            for key in [
                "addtime",
                "add_time",
                "collect_time",
                "ctime",
                "belong_cd_addtime",
            ] {
                let value = js_number(item.get(key).unwrap_or(&Value::Null));
                if value != 0.0 {
                    added_at = value;
                    break;
                }
            }
            map.insert("addedAt".into(), num(added_at));
            map.insert("playlistIndex".into(), num(base_offset + index as f64));
        }
        if js_truthy(mapped.get("name").unwrap_or(&Value::Null))
            && (js_truthy(mapped.get("hash").unwrap_or(&Value::Null))
                || js_truthy(mapped.get("id").unwrap_or(&Value::Null)))
        {
            tracks.push(mapped);
        }
    }
    let total = {
        let counted = js_number(data.get("count").unwrap_or(&Value::Null));
        if counted != 0.0 {
            counted
        } else {
            tracks.len() as f64
        }
    };
    Ok(Page { tracks, total })
}

/// `reverseKugouTracks(tracks, listOffset)`：倒序并把 `playlistIndex` 重排成
/// `listOffset + i`。
fn reverse_tracks(tracks: &mut [Value], list_offset: f64) {
    tracks.reverse();
    for (index, track) in tracks.iter_mut().enumerate() {
        if let Value::Object(map) = track {
            map.insert("playlistIndex".into(), num(list_offset + index as f64));
        }
    }
}

/// 分页「从尾部切」的跨页拼接。
#[allow(clippy::too_many_arguments)]
async fn fetch_orig_range<I: KugouLibraryIo>(
    io: &I,
    auth: &KugouAuth,
    cookie: &str,
    listid: &str,
    pagesize: f64,
    orig_start: f64,
    count: f64,
    now_ms: f64,
) -> Result<Vec<Value>, KugouIoError> {
    let mut out = Vec::new();
    let mut remaining = count;
    let mut pos = orig_start;
    while remaining > 0.0 {
        let page_no = (pos / pagesize).floor() + 1.0;
        let base_offset = (page_no - 1.0) * pagesize;
        let chunk = fetch_page(
            io,
            auth,
            cookie,
            listid,
            pagesize,
            page_no,
            base_offset,
            now_ms,
        )
        .await?;
        if chunk.tracks.is_empty() {
            break;
        }
        let in_page = pos - base_offset;
        let take = remaining.min(chunk.tracks.len() as f64 - in_page);
        if take <= 0.0 {
            break;
        }
        let start = in_page as usize;
        let end = (in_page + take) as usize;
        out.extend_from_slice(&chunk.tracks[start..end]);
        remaining -= take;
        pos += take;
    }
    Ok(out)
}

/// `handleKugouPlaylistTracks(playlistId, cookie, opts)`。
///
/// `pagesize` / `offset` 由路由层先按 `paged` 规则夹好（见 `server/server.js`
/// 的 `/api/kugou/playlist/tracks` 块）；`paged` 决定走「尾部切片」还是全量循环。
#[allow(clippy::too_many_arguments)]
pub async fn handle_playlist_tracks<I: KugouLibraryIo>(
    io: &I,
    playlist_id: &Value,
    cookie: &str,
    paged: bool,
    pagesize: f64,
    offset: f64,
    now_ms: f64,
) -> Value {
    let auth = extract_auth(&Value::String(cookie.to_string()));
    let mut body = Map::new();
    body.insert("provider".into(), Value::String("kugou".into()));
    if !auth.playback_ready {
        body.insert("tracks".into(), json!([]));
        body.insert("total".into(), num(0.0));
        body.insert("error".into(), Value::String("KUGOU_AUTH_REQUIRED".into()));
        body.insert("message".into(), Value::String("酷狗登录未完成".into()));
        return Value::Object(body);
    }
    let listid = parse_list_id(playlist_id);
    let display_id = {
        let raw = text_value(playlist_id);
        if raw.is_empty() {
            listid.clone()
        } else {
            raw
        }
    };
    if listid.is_empty() {
        body.insert("tracks".into(), json!([]));
        body.insert("total".into(), num(0.0));
        body.insert("error".into(), Value::String("MISSING_PLAYLIST_ID".into()));
        return Value::Object(body);
    }

    let outcome = tracks_outcome(
        io,
        &auth,
        cookie,
        &listid,
        &display_id,
        paged,
        pagesize,
        offset,
        now_ms,
    )
    .await;
    match outcome {
        Ok(value) => value,
        Err(error) => {
            let mut body = Map::new();
            body.insert("provider".into(), Value::String("kugou".into()));
            body.insert("id".into(), Value::String(display_id));
            body.insert("tracks".into(), json!([]));
            body.insert("total".into(), num(0.0));
            body.insert(
                "error".into(),
                Value::String(if error.message.is_empty() {
                    "KUGOU_PLAYLIST_TRACKS_FAILED".to_string()
                } else {
                    error.message
                }),
            );
            if let Some(code) = error.upstream_code {
                body.insert("upstreamCode".into(), num(code));
            }
            body.insert(
                "message".into(),
                Value::String("酷狗歌单歌曲加载失败".into()),
            );
            Value::Object(body)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn tracks_outcome<I: KugouLibraryIo>(
    io: &I,
    auth: &KugouAuth,
    cookie: &str,
    listid: &str,
    display_id: &str,
    paged: bool,
    pagesize: f64,
    offset: f64,
    now_ms: f64,
) -> Result<Value, KugouIoError> {
    if paged {
        let probe = fetch_page(io, auth, cookie, listid, pagesize, 1.0, 0.0, now_ms).await?;
        let total = if probe.total != 0.0 {
            probe.total
        } else {
            probe.tracks.len() as f64
        };
        if total == 0.0 {
            let mut tracks = probe.tracks;
            reverse_tracks(&mut tracks, offset);
            let mut body = Map::new();
            body.insert("provider".into(), Value::String("kugou".into()));
            body.insert("id".into(), Value::String(display_id.to_string()));
            let count = tracks.len() as f64;
            body.insert("tracks".into(), Value::Array(tracks));
            body.insert("total".into(), num(count));
            body.insert("offset".into(), num(offset));
            body.insert("limit".into(), num(pagesize));
            body.insert("hasMore".into(), Value::Bool(false));
            return Ok(Value::Object(body));
        }
        let orig_start = 0.0_f64.max(total - offset - pagesize);
        let orig_end = total - offset;
        let count = pagesize.min(0.0_f64.max(orig_end - orig_start));
        if count <= 0.0 {
            let mut body = Map::new();
            body.insert("provider".into(), Value::String("kugou".into()));
            body.insert("id".into(), Value::String(display_id.to_string()));
            body.insert("tracks".into(), json!([]));
            body.insert("total".into(), num(total));
            body.insert("offset".into(), num(offset));
            body.insert("limit".into(), num(pagesize));
            body.insert("hasMore".into(), Value::Bool(false));
            return Ok(Value::Object(body));
        }
        let mut page_tracks = fetch_orig_range(
            io, auth, cookie, listid, pagesize, orig_start, count, now_ms,
        )
        .await?;
        reverse_tracks(&mut page_tracks, offset);
        let mut body = Map::new();
        body.insert("provider".into(), Value::String("kugou".into()));
        body.insert("id".into(), Value::String(display_id.to_string()));
        let page_len = page_tracks.len() as f64;
        body.insert("tracks".into(), Value::Array(page_tracks));
        body.insert("total".into(), num(total));
        body.insert("offset".into(), num(offset));
        body.insert("limit".into(), num(pagesize));
        body.insert("hasMore".into(), Value::Bool(offset + page_len < total));
        return Ok(Value::Object(body));
    }

    let mut tracks: Vec<Value> = Vec::new();
    let mut total = 0.0_f64;
    for round in 0..500 {
        let chunk = fetch_page(
            io,
            auth,
            cookie,
            listid,
            pagesize,
            (round + 1) as f64,
            tracks.len() as f64,
            now_ms,
        )
        .await?;
        if chunk.total != 0.0 {
            total = chunk.total;
        }
        if chunk.tracks.is_empty() {
            break;
        }
        let chunk_len = chunk.tracks.len() as f64;
        tracks.extend(chunk.tracks);
        if chunk_len < pagesize || (total != 0.0 && tracks.len() as f64 >= total) {
            break;
        }
    }
    reverse_tracks(&mut tracks, 0.0);
    let count = if total != 0.0 {
        total
    } else {
        tracks.len() as f64
    };
    let mut body = Map::new();
    body.insert("provider".into(), Value::String("kugou".into()));
    body.insert("id".into(), Value::String(display_id.to_string()));
    body.insert("tracks".into(), Value::Array(tracks));
    body.insert("total".into(), num(count));
    Ok(Value::Object(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_expired_codes_are_the_two_known_ones() {
        assert!(is_auth_expired(Some(20017.0)));
        assert!(is_auth_expired(Some(20018.0)));
        assert!(!is_auth_expired(Some(20019.0)));
        assert!(!is_auth_expired(None));
    }

    #[test]
    fn userid_number_matches_js_number_cast() {
        let auth = KugouAuth {
            userid: "1234567".into(),
            token: "t".into(),
            mid: "m".into(),
            dfid: "-".into(),
            nickname: String::new(),
            avatar: String::new(),
            vip_type: 0.0,
            svip_type: 0.0,
            vip_level: String::new(),
            is_vip: false,
            is_svip: false,
            membership_known: false,
            logged_in: true,
            playback_ready: true,
        };
        assert_eq!(userid_number(&auth), num(1234567.0));
    }
}
