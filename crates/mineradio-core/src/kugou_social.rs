//! 酷狗「推荐 / 喜欢 / 加歌」。
//!
//! 对应 `server/kugou-api.js` 的 `handleKugouGuessLike`、`handleKugouLikeCheck`、
//! `handleKugouLikeToggle`（内部再分 `handleKugouAddSongToList` /
//! `handleKugouRemoveSongFromList`）和 `handleKugouPlaylistAddSong`。
//!
//! 这一组都走「网关注解 + 网关请求」：H5 契约用 `signatureH5Params`（md5(盐 +
//! 排序后的 `k=v` + JSON.stringify(body) + 盐)），安卓契约用 `signatureAndroidParams`
//! （盐 + 排序后的 `k=v` + body 原串 + 盐）。参数**顺序**、`signature` 的位置、
//! `Cookie` 头都是契约，回放测试逐字段比。
//!
//! 进程级缓存（`kugouFavoriteListCache`、`kugouLikeFileIdByHash`）是纯优化，
//! 这里不搬：多打几次 `get_all_list` 不影响结果。真机慢一点再补缓存。

use serde_json::{json, Map, Value};

use crate::js::{js_number, js_string, js_stringify};
use crate::kugou_credentials::{
    build_request_cookie, create_mid, extract_auth, parse_list_id, resolve_album_audio_id,
    signature_android_params, KugouAuth, APPID, CLIENTVER,
};
use crate::kugou_library::handle_playlist_tracks;
use crate::kugou_login::{h5_request, H5Options, KugouRequest, KUGOU_GATEWAY, KUGOU_GATEWAY_UA};
use crate::kugou_mapping::map_playlist_track;

/// 喜欢歌单最多翻几页（JS：`fetchKugouFavoriteHashSet(cookie, hashSet, 6)`）。
pub const FAVORITE_SCAN_PAGES: usize = 6;
/// 每页 50 首（JS 写死）。
pub const FAVORITE_PAGE_SIZE: f64 = 50.0;
/// 网关失败且没有 `error/msg/message` 时的兜底。
pub const GATEWAY_FAILED: &str = "KUGOU_GATEWAY_FAILED";

/// 这一组需要的出网能力。
#[allow(async_fn_in_trait)]
pub trait KugouSocialIo {
    /// `requestJson(url, { method, headers }, body)`：返回解析后的 JSON。
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, String>;
    /// `handleKugouPlaylistTracks(listId, cookie, { limit: 50, offset, paged: true })`。
    async fn tracks_page(&self, list_id: &str, cookie: &str, offset: f64, now_ms: f64) -> Value;
}

fn trimmed(value: Option<&Value>) -> String {
    value
        .map(|item| js_string(item).trim().to_string())
        .unwrap_or_default()
}

/// `Number(x) || fallback`。
fn number_or(value: Option<&Value>, fallback: f64) -> f64 {
    value.map(js_number).unwrap_or(fallback)
}

/// JSON 里的数值：整数写整数（`JSON.stringify(1005)` → `1005`，不能是 `1005.0`）。
fn num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// `buildKugouSongResource(song)`：加歌时塞进 `data` 的那一条。
pub fn build_song_resource(song: &Value) -> Value {
    let hash = trimmed(
        song.get("hash")
            .or_else(|| song.get("fileHash"))
            .or_else(|| song.get("id")),
    )
    .to_lowercase();
    let name = trimmed(song.get("name").or_else(|| song.get("title")));
    let album_id = number_or(song.get("albumId").or_else(|| song.get("album_id")), 0.0);
    let mixsongid = resolve_album_audio_id(song);
    let duration_ms = number_or(song.get("duration"), 0.0);
    let timelen = if duration_ms > 1000.0 {
        duration_ms.round()
    } else {
        (duration_ms * 1000.0).round()
    };
    json!({
        "number": 1,
        "name": name,
        "hash": hash,
        "size": 0,
        "sort": 0,
        "timelen": num(timelen),
        "bitrate": 0,
        "album_id": num(album_id),
        "mixsongid": num(mixsongid),
    })
}

/// `extractKugouGatewayPlaylistLists(data)`。
pub fn extract_playlist_lists(json: &Value) -> Vec<Value> {
    let data = json.get("data").unwrap_or(json);
    if let Some(Value::Array(items)) = data.get("info") {
        return items.clone();
    }
    let info = data.get("info").unwrap_or(data);
    let mut lists: Vec<Value> = Vec::new();
    for key in ["collect", "love", "self", "list"] {
        if let Some(Value::Array(items)) = info.get(key) {
            lists.extend(items.iter().cloned());
        }
    }
    if let Some(Value::Array(items)) = data.get("list") {
        lists.extend(items.iter().cloned());
    }
    lists
}

fn playlist_display_name(item: &Value) -> String {
    trimmed(
        item.get("name")
            .or_else(|| item.get("listname"))
            .or_else(|| item.get("specialname")),
    )
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    let lower = text.to_lowercase();
    needles.iter().any(|needle| lower.contains(needle))
}

/// `pickKugouFavoritePlaylist(lists)`。
pub fn pick_favorite_playlist(lists: &[Value]) -> Option<Value> {
    let primary = |item: &Value| {
        let name = playlist_display_name(item);
        name.contains("我喜欢") || contains_any(&name, &["liked music", "my favorite"])
    };
    let loose = |item: &Value| {
        let name = playlist_display_name(item);
        name.contains("我喜欢")
            || name.contains("我的收藏")
            || contains_any(&name, &["favorite", "liked"])
    };
    lists
        .iter()
        .find(|item| primary(item))
        .or_else(|| {
            lists
                .iter()
                .find(|item| number_or(item.get("type"), -1.0) == 0.0 && primary(item))
        })
        .or_else(|| lists.iter().find(|item| loose(item)))
        .or_else(|| {
            lists.iter().find(|item| {
                number_or(item.get("is_default"), 0.0) == 1.0
                    || number_or(item.get("default"), 0.0) == 1.0
            })
        })
        .cloned()
}

/// `resolveKugouFavoriteListIdFromItem(item)`。
pub fn favorite_list_id_from_item(item: &Value) -> String {
    for key in ["list_create_listid", "listid", "list_id"] {
        let candidate = trimmed(item.get(key));
        if !candidate.is_empty() {
            return candidate;
        }
    }
    let parsed = parse_list_id(item.get("global_collection_id").unwrap_or(&Value::Null));
    if !parsed.is_empty() {
        return parsed;
    }
    trimmed(item.get("id"))
}

fn build_h5_session_request(
    auth: &KugouAuth,
    cookie: &str,
    now_ms: f64,
    options: &H5Options<'_>,
) -> Result<KugouRequest, String> {
    h5_request(auth, cookie, now_ms, options)
}

/// 安卓网关请求（带请求体）：`kugouGatewayRequest` 的完整版。
fn android_request(
    auth: &KugouAuth,
    cookie: &str,
    path: &str,
    body: &Value,
    router: &str,
    now_ms: f64,
) -> Result<KugouRequest, String> {
    if !auth.playback_ready {
        return Err("KUGOU_AUTH_REQUIRED".to_string());
    }
    let clienttime = (now_ms / 1000.0).floor();
    let mut params = json!({
        "dfid": if auth.dfid.is_empty() { "-".to_string() } else { auth.dfid.clone() },
        "mid": if auth.mid.is_empty() { create_mid(&json!("gateway"), now_ms, 0.0) } else { auth.mid.clone() },
        "uuid": "-",
        "appid": APPID,
        "clientver": CLIENTVER,
        "clienttime": num(clienttime),
        "token": auth.token.clone(),
        "userid": auth.userid.clone(),
    });
    let signature = signature_android_params(&params, Some(&json!(js_stringify(body))));
    if let Value::Object(map) = &mut params {
        map.insert("signature".to_string(), json!(signature));
    }
    let url = format!("{KUGOU_GATEWAY}{path}{}", query_suffix(&params));
    let body_text = js_stringify(body);
    let mut headers: Vec<(String, String)> = vec![
        ("Referer".to_string(), "https://www.kugou.com/".to_string()),
        ("User-Agent".to_string(), KUGOU_GATEWAY_UA.to_string()),
        (
            "dfid".to_string(),
            if auth.dfid.is_empty() {
                "-".to_string()
            } else {
                auth.dfid.clone()
            },
        ),
        ("mid".to_string(), auth.mid.clone()),
        ("clienttime".to_string(), js_string(&num(clienttime))),
        ("kg-rc".to_string(), "1".to_string()),
        ("kg-thash".to_string(), "5d816a0".to_string()),
        ("kg-rec".to_string(), "1".to_string()),
        (
            "kg-rf".to_string(),
            "B9EDA08A64250DEFFBCADDEE00F8F25F".to_string(),
        ),
        ("Cookie".to_string(), build_request_cookie(&json!(cookie))),
        ("x-router".to_string(), router.to_string()),
        ("Content-Type".to_string(), "application/json".to_string()),
    ];
    headers.dedup_by(|a, b| a.0 == b.0);
    Ok(KugouRequest {
        url,
        method: "POST".to_string(),
        headers,
        body: Some(body_text),
        timeout_ms: None,
    })
}

/// 简版 `URLSearchParams`：`k=v` 用 `&` 拼，值按 JS `String()` 转义。
fn query_suffix(params: &Value) -> String {
    let Value::Object(map) = params else {
        return String::new();
    };
    let mut out = String::new();
    for (key, value) in map {
        out.push_str(if out.is_empty() { "?" } else { "&" });
        out.push_str(&encode_component(key));
        out.push('=');
        out.push_str(&encode_component(&js_string(value)));
    }
    out
}

/// `encodeURIComponent` 的近亲：字母数字与 `-_.!~*'()` 原样。
fn encode_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// 网关应答：`status === 0` 视为失败并抛出（JS 的 `throw err`）。
fn gateway_value(json: &Value) -> Result<Value, String> {
    if number_or(json.get("status"), -1.0) == 0.0 {
        let message = trimmed(
            json.get("error")
                .or_else(|| json.get("msg"))
                .or_else(|| json.get("message")),
        );
        return Err(if message.is_empty() {
            GATEWAY_FAILED.to_string()
        } else {
            message
        });
    }
    Ok(json.clone())
}

/// `resolveKugouFavoriteListId(cookie)`；失败返回空串（JS 也返回 `''`）。
async fn resolve_favorite_list_id<I: KugouSocialIo>(
    io: &I,
    auth: &KugouAuth,
    cookie: &str,
    now_ms: f64,
) -> Result<String, String> {
    let options = H5Options {
        path: "/v7/get_all_list",
        router: Some("cloudlist.service.kugou.com"),
        params: json!({ "plat": 1 }),
        body: Some(json!({
            "userid": num(number_or(Some(&json!(auth.userid)), 0.0)),
            "token": auth.token,
            "total_ver": 979,
            "type": 2,
            "page": 1,
            "pagesize": 50,
        })),
        timeout_ms: None,
    };
    let request = build_h5_session_request(auth, cookie, now_ms, &options)?;
    let json = gateway_value(&io.request_json(&request).await?)?;
    Ok(pick_favorite_playlist(&extract_playlist_lists(&json))
        .map(|item| favorite_list_id_from_item(&item))
        .unwrap_or_default())
}

fn track_hash(track: &Value) -> String {
    trimmed(track.get("hash").or_else(|| track.get("fileHash"))).to_lowercase()
}

fn track_file_id(track: &Value) -> String {
    trimmed(track.get("fileId"))
}

/// `fetchKugouFavoriteHashSet(cookie, hashSet, 6)`。
async fn fetch_favorite_hash_set<I: KugouSocialIo>(
    io: &I,
    auth: &KugouAuth,
    cookie: &str,
    hashes: &[String],
    now_ms: f64,
) -> Result<(Map<String, Value>, String), String> {
    let list_id = resolve_favorite_list_id(io, auth, cookie, now_ms).await?;
    if list_id.is_empty() {
        return Ok((Map::new(), String::new()));
    }
    let mut liked = Map::new();
    for page in 0..FAVORITE_SCAN_PAGES {
        let chunk = io
            .tracks_page(&list_id, cookie, page as f64 * FAVORITE_PAGE_SIZE, now_ms)
            .await;
        let tracks = chunk
            .get("tracks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if tracks.is_empty() {
            continue;
        }
        for track in &tracks {
            let hash = track_hash(track);
            if hash.is_empty() || !hashes.contains(&hash) {
                continue;
            }
            liked.insert(hash, Value::Bool(true));
        }
        if liked.len() >= hashes.len() {
            break;
        }
    }
    Ok((liked, list_id))
}

/// `findKugouFavoriteFileId(song, cookie, listId)`：翻喜欢歌单找 `fileId`。
async fn find_favorite_file_id<I: KugouSocialIo>(
    io: &I,
    auth: &KugouAuth,
    cookie: &str,
    song: &Value,
    list_id: &str,
    now_ms: f64,
) -> Result<String, String> {
    let hash = trimmed(
        song.get("hash")
            .or_else(|| song.get("fileHash"))
            .or_else(|| song.get("id")),
    )
    .to_lowercase();
    if hash.is_empty() {
        return Ok(String::new());
    }
    let list_id = if list_id.trim().is_empty() {
        resolve_favorite_list_id(io, auth, cookie, now_ms).await?
    } else {
        list_id.trim().to_string()
    };
    if list_id.is_empty() {
        return Ok(String::new());
    }
    for page in 0..FAVORITE_SCAN_PAGES {
        let chunk = io
            .tracks_page(&list_id, cookie, page as f64 * FAVORITE_PAGE_SIZE, now_ms)
            .await;
        let tracks = chunk
            .get("tracks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for track in &tracks {
            if track_hash(track) == hash {
                let file_id = track_file_id(track);
                if !file_id.is_empty() {
                    return Ok(file_id);
                }
            }
        }
        if tracks.len() < FAVORITE_PAGE_SIZE as usize {
            break;
        }
    }
    Ok(String::new())
}

fn body_with_provider(provider: &str, extra: Value) -> Value {
    let mut map = Map::new();
    map.insert("provider".to_string(), json!(provider));
    if let Value::Object(extra) = extra {
        for (key, value) in extra {
            map.insert(key, value);
        }
    }
    Value::Object(map)
}

/// `handleKugouGuessLike(cookie, limit)`。
pub async fn handle_guess_like<I: KugouSocialIo>(
    io: &I,
    cookie: &str,
    limit: f64,
    now_ms: f64,
) -> Value {
    let limit = number_or(Some(&num(limit)), 12.0).clamp(1.0, 20.0);
    let auth = extract_auth(&json!(cookie));
    if !auth.playback_ready {
        return body_with_provider(
            "kugou",
            json!({
                "loggedIn": false,
                "songs": [],
                "error": "KUGOU_AUTH_REQUIRED",
            }),
        );
    }
    let payload = json!({
        "appid": APPID,
        "area_code": 1,
        "clienttime": num(now_ms),
        "clientver": CLIENTVER,
        "data": [{ "fmid": "0", "fmtype": 2, "offset": -1, "size": num(limit), "singername": "" }],
        "get_tracker": 1,
        "key": crate::kugou_credentials::sign_params_key(&num(now_ms)),
        "mid": auth.mid,
        "uid": num(number_or(Some(&json!(auth.userid)), 0.0)),
    });
    let attempt = match android_request(
        &auth,
        cookie,
        "/v1/app_song_list_offset",
        &payload,
        "fm.service.kugou.com",
        now_ms,
    ) {
        Ok(request) => io.request_json(&request).await,
        Err(message) => Err(message),
    };
    if let Ok(json) = attempt {
        let songs: Vec<Value> = extract_guess_songs(&json)
            .iter()
            .map(map_playlist_track)
            .filter(|song| {
                let name = trimmed(song.get("name"));
                let id = trimmed(song.get("hash").or_else(|| song.get("id")));
                !name.is_empty() && !id.is_empty()
            })
            .take(limit as usize)
            .collect();
        if !songs.is_empty() {
            return body_with_provider(
                "kugou",
                json!({
                    "loggedIn": true,
                    "songs": songs,
                    "updatedAt": num(now_ms),
                }),
            );
        }
    }
    body_with_provider(
        "kugou",
        json!({
            "loggedIn": true,
            "songs": [],
            "error": "KUGOU_GUESS_EMPTY",
            "updatedAt": num(now_ms),
        }),
    )
}

fn extract_guess_songs(json: &Value) -> Vec<Value> {
    let data = json.get("data");
    let candidates = [
        data.and_then(|item| item.get("info")),
        data.and_then(|item| item.get("song_list")),
        data.and_then(|item| item.get("songs")),
        data.and_then(|item| item.get("list")),
        data.and_then(|item| item.get("songlist")),
        json.get("info"),
        json.get("list"),
    ];
    for candidate in candidates.into_iter().flatten() {
        if let Value::Array(items) = candidate {
            if !items.is_empty() {
                return items.clone();
            }
        }
    }
    Vec::new()
}

/// `handleKugouLikeCheck(params, cookie)`。
pub async fn handle_like_check<I: KugouSocialIo>(
    io: &I,
    cookie: &str,
    hashes_raw: &str,
    now_ms: f64,
) -> Value {
    let hashes: Vec<String> = hashes_raw
        .split(',')
        .map(|item| item.trim().to_lowercase())
        .filter(|item| !item.is_empty())
        .collect();
    if hashes.is_empty() {
        return body_with_provider("kugou", json!({ "liked": {} }));
    }
    let auth = extract_auth(&json!(cookie));
    if !auth.playback_ready {
        return body_with_provider(
            "kugou",
            json!({ "liked": {}, "error": "KUGOU_AUTH_REQUIRED" }),
        );
    }
    match fetch_favorite_hash_set(io, &auth, cookie, &hashes, now_ms).await {
        Ok((liked, list_id)) => {
            body_with_provider("kugou", json!({ "liked": liked, "listId": list_id }))
        }
        Err(message) => body_with_provider("kugou", json!({ "liked": {}, "error": message })),
    }
}

async fn add_song_to_list<I: KugouSocialIo>(
    io: &I,
    cookie: &str,
    list_id: &str,
    song: &Value,
    now_ms: f64,
) -> Result<Value, String> {
    let auth = extract_auth(&json!(cookie));
    if !auth.playback_ready {
        return Ok(body_with_provider(
            "kugou",
            json!({ "success": false, "error": "KUGOU_AUTH_REQUIRED" }),
        ));
    }
    let target = if list_id.trim().is_empty() {
        resolve_favorite_list_id(io, &auth, cookie, now_ms).await?
    } else {
        list_id.trim().to_string()
    };
    if target.is_empty() {
        return Ok(body_with_provider(
            "kugou",
            json!({ "success": false, "error": "KUGOU_FAVORITE_LIST_NOT_FOUND" }),
        ));
    }
    let resource = build_song_resource(song);
    let body = json!({
        "userid": num(number_or(Some(&json!(auth.userid)), 0.0)),
        "token": auth.token,
        "listid": num_or_text(&target),
        "list_ver": 0,
        "type": 0,
        "slow_upload": 1,
        "scene": "false;null",
        "data": [resource],
    });
    let options = H5Options {
        path: "/v6/add_song",
        router: Some("cloudlist.service.kugou.com"),
        params: json!({
            "last_time": num((now_ms / 1000.0).floor()),
            "last_area": "gztx",
            "userid": num(number_or(Some(&json!(auth.userid)), 0.0)),
            "token": auth.token,
        }),
        body: Some(body),
        timeout_ms: None,
    };
    let request = build_h5_session_request(&auth, cookie, now_ms, &options)?;
    let json = gateway_value(&io.request_json(&request).await?)?;
    Ok(body_with_provider(
        "kugou",
        json!({
            "success": true,
            "liked": true,
            "listId": target,
            "body": json,
        }),
    ))
}

fn num_or_text(text: &str) -> Value {
    text.parse::<i64>()
        .map(|item| json!(item))
        .unwrap_or_else(|_| json!(text))
}

async fn remove_song_from_list<I: KugouSocialIo>(
    io: &I,
    cookie: &str,
    list_id: &str,
    song: &Value,
    now_ms: f64,
) -> Result<Value, String> {
    let auth = extract_auth(&json!(cookie));
    if !auth.playback_ready {
        return Ok(body_with_provider(
            "kugou",
            json!({ "success": false, "error": "KUGOU_AUTH_REQUIRED" }),
        ));
    }
    let target = if list_id.trim().is_empty() {
        resolve_favorite_list_id(io, &auth, cookie, now_ms).await?
    } else {
        list_id.trim().to_string()
    };
    if target.is_empty() {
        return Ok(body_with_provider(
            "kugou",
            json!({ "success": false, "error": "KUGOU_FAVORITE_LIST_NOT_FOUND" }),
        ));
    }
    let file_id = find_favorite_file_id(io, &auth, cookie, song, &target, now_ms).await?;
    if file_id.is_empty() {
        return Ok(body_with_provider(
            "kugou",
            json!({ "success": false, "error": "KUGOU_SONG_NOT_IN_LIST" }),
        ));
    }
    let body = json!({
        "listid": num_or_text(&target),
        "userid": num(number_or(Some(&json!(auth.userid)), 0.0)),
        "token": auth.token,
        "type": 0,
        "list_ver": 0,
        "data": [{ "fileid": num_or_text(&file_id) }],
    });
    let options = H5Options {
        path: "/v4/delete_songs",
        router: Some("cloudlist.service.kugou.com"),
        params: json!({}),
        body: Some(body),
        timeout_ms: None,
    };
    let request = build_h5_session_request(&auth, cookie, now_ms, &options)?;
    let json = gateway_value(&io.request_json(&request).await?)?;
    Ok(body_with_provider(
        "kugou",
        json!({
            "success": true,
            "liked": false,
            "listId": target,
            "body": json,
        }),
    ))
}

/// `handleKugouLikeToggle(song, like, cookie)`。
pub async fn handle_like_toggle<I: KugouSocialIo>(
    io: &I,
    cookie: &str,
    song: &Value,
    like: bool,
    now_ms: f64,
) -> Result<Value, String> {
    if like {
        add_song_to_list(io, cookie, "", song, now_ms).await
    } else {
        remove_song_from_list(io, cookie, "", song, now_ms).await
    }
}

/// `handleKugouPlaylistAddSong(listId, song, cookie)`。
pub async fn handle_add_song<I: KugouSocialIo>(
    io: &I,
    cookie: &str,
    list_id: &str,
    song: &Value,
    now_ms: f64,
) -> Result<Value, String> {
    add_song_to_list(io, cookie, list_id, song, now_ms).await
}

/// 复用 `kugou_library::handle_playlist_tracks` 的「翻页取喜欢歌单」适配器：
/// 服务端与回放测试都只需要实现 [`KugouSocialIo::tracks_page`] 时调用它。
pub async fn tracks_page_via_library<L: crate::kugou_library::KugouLibraryIo>(
    io: &L,
    list_id: &str,
    cookie: &str,
    offset: f64,
    now_ms: f64,
) -> Value {
    handle_playlist_tracks(io, &json!(list_id), cookie, true, 50.0, offset, now_ms).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn song_resource_matches_js_shape() {
        let resource = build_song_resource(&json!({
            "hash": "ABC",
            "name": " 歌名 ",
            "duration": 240,
            "albumId": "88",
            "mixsongid": "12345",
        }));
        assert_eq!(resource["hash"], json!("abc"));
        assert_eq!(resource["name"], json!("歌名"));
        assert_eq!(resource["timelen"], json!(240_000));
        assert_eq!(resource["album_id"], json!(88));
        assert_eq!(resource["mixsongid"], json!(12345));
    }

    #[test]
    fn favorite_playlist_pick_prefers_primary_name() {
        let lists = json!([
            { "name": "我的收藏", "listid": "b" },
            { "name": "我喜欢", "listid": "a" }
        ]);
        let picked = pick_favorite_playlist(lists.as_array().unwrap()).unwrap();
        assert_eq!(favorite_list_id_from_item(&picked), "a");
    }

    #[test]
    fn gateway_status_zero_is_an_error() {
        assert_eq!(
            gateway_value(&json!({ "status": 0, "error": "bad" })),
            Err("bad".to_string())
        );
        assert!(gateway_value(&json!({ "status": 1 })).is_ok());
    }

    #[test]
    fn query_suffix_keeps_order() {
        let suffix = query_suffix(&json!({ "b": 2, "a": "x y" }));
        assert_eq!(suffix, "?b=2&a=x%20y");
    }
}
