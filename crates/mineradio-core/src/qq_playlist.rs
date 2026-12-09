//! `/api/qq/user/playlists` 与 `/api/qq/playlist/tracks` 的编排。
//!
//! 两个路由共用一个登录态：`getQQLoginInfo()`。会话判断只看
//! `loggedIn && userId`，与 JS 一致 —— 搜索是匿名的，曲库不是。
//!
//! ## 四段上游
//!
//! | 步骤 | 通道 | 说明 |
//! |---|---|---|
//! | `fetchQQCreatedPlaylists` | `GET c.y.qq.com/rsc/…fcg_user_created_diss` | 自建歌单，按 `sin` 翻页，每页 200，最多 25 页 |
//! | `fetchQQCollectedPlaylists` | `GET c.y.qq.com/fav/…fcg_get_profile_order_asset.fcg` | 收藏歌单，`reqtype=3` |
//! | `fetchQQLikedPlaylistPage` | `POST u.y.qq.com/cgi-bin/musicu.fcg`（`CgiGetDiss`, `dirid=201`） | 「我的喜欢」 |
//! | `handleQQPlaylistTracks` 的普通歌单 | `GET c.y.qq.com/qzone/…fcg_ucc_getcdinfo_byids_cp.fcg` | 单歌单详情 |
//!
//! ## 容易写错的点
//!
//! 1. **`Promise.allSettled` 吞错**：自建/收藏/喜欢三路任一失败都只让那一路为空，
//!    整个应答仍然 200。
//! 2. **喜欢卡片的 warning 是「上一条错误码」**，不是布尔。没有播放票据 →
//!    `QQ_LIKED_REQUIRES_PLAYBACK_LOGIN`；拉取失败 → 错误码或 `QQ_LIKED_UNAVAILABLE`。
//! 3. **普通歌单的切片依赖 `totalHint`**：只有 `rawTracks.length > pageLimit` 时才切，
//!    且 `rawTracks.length < totalHint` 时从 0 切，否则从 `pageOffset` 切。
//! 4. **`hasMore` 的算法**：有 `pageLimit` 时 `offset+len < total || len >= pageLimit`，
//!    没有 `pageLimit` 恒为 `false`。
//! 5. **封面缓存是模块级的**：喜欢卡片第一页会记住第一首的封面，翻页时用作稳定封面。
//!
//! 录制见 `scripts/record-qq-playlist.js`，回放见 `tests/qq_playlist_recorded.rs`。

use serde_json::{json, Value};

use crate::js::{js_number, js_string, js_truthy};
use crate::qq_common::{
    is_qq_favorite_playlist, is_qq_liked_playlist_id, is_qzone_background_playlist,
    map_qq_playlist, map_qq_playlist_track, QQ_LIKED_AUTH_MESSAGE, QQ_LIKED_PLAYLIST_COVER,
    QQ_LIKED_PLAYLIST_ID, QQ_LIKED_PLAYLIST_NAME,
};

/// 自建/收藏歌单每页条数。
pub const QQ_PLAYLIST_SYNC_PAGE_SIZE: i64 = 200;
/// 自建/收藏歌单最多翻多少页。
pub const QQ_PLAYLIST_SYNC_MAX_PAGES: i64 = 25;

/// `fetchQQCreatedPlaylists` 的地址。
pub const QQ_CREATED_DISS_URL: &str = "https://c.y.qq.com/rsc/fcgi-bin/fcg_user_created_diss";
/// `fetchQQCollectedPlaylists` 的地址。
pub const QQ_COLLECTED_DISS_URL: &str =
    "https://c.y.qq.com/fav/fcgi-bin/fcg_get_profile_order_asset.fcg";
/// 普通歌单详情的地址。
pub const QQ_PLAYLIST_INFO_URL: &str =
    "https://c.y.qq.com/qzone/fcg-bin/fcg_ucc_getcdinfo_byids_cp.fcg";

/// 出网原语：GET 拼参、POST musicu、读登录态、喜欢封面缓存。
///
/// 登录态由服务端用 `.qq-cookie` 走 [`crate::qq_login`] 那套拿，core 只消费结果 ——
/// 这样回放测试才能把「登录信息」钉成 fixture 的第一行。
#[allow(async_fn_in_trait)]
pub trait QqPlaylistIo {
    /// `qqGetJSON(url, params, { headers: { Referer } })`：GET 拼参，回解析后的 JSON。
    async fn get_json(
        &self,
        url: &str,
        params: &[(&str, String)],
        referer: &str,
    ) -> Result<Value, String>;

    /// `qqMusicRequest(payload, { cookie })`：POST musicu，回解析后的 JSON（剥 JSONP）。
    async fn musicu(&self, payload: &Value, cookie: bool) -> Result<Value, String>;

    /// `getQQLoginInfo()`：已经拼好的应答体（`loggedIn` / `userId` / `playbackKeyReady` / `nickname`…）。
    async fn login_info(&self) -> Value;

    /// `getCachedQQLikedPlaylistCover(info)`。
    fn cached_liked_cover(&self, user_key: &str) -> String;

    /// `rememberQQLikedPlaylistCover(info, cover)`：空串表示删除。
    fn remember_liked_cover(&self, user_key: &str, cover: &str);
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// `a.b || a.c || …`：第一个真值。
fn chain<'a>(source: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
}

fn array(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// `parseInt(v, 10)`：允许前导空白与正负号，读到第一个非数字为止；无数字 → `NaN`。
fn parse_int(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN).trunc(),
        Value::String(text) => {
            let trimmed = text.trim_start();
            let mut chars = trimmed.chars().peekable();
            let mut sign = 1.0;
            if let Some(&first) = chars.peek() {
                if first == '+' || first == '-' {
                    if first == '-' {
                        sign = -1.0;
                    }
                    chars.next();
                }
            }
            let mut digits = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_ascii_digit() {
                    digits.push(ch);
                    chars.next();
                } else {
                    break;
                }
            }
            if digits.is_empty() {
                f64::NAN
            } else {
                sign * digits.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

/// `Math.max(min, Math.min(max, parseInt(v || fallback, 10) || fallback))`。
/// JS 的 `Math.max(min, Math.min(max, parseInt(v, 10) || fallback))`。
///
/// 路由层也要先夹一次（专辑 10…120、歌手 10…80），所以公开给 server 复用。
pub fn clamp_int(value: &Value, min: i64, max: i64, fallback: i64) -> i64 {
    let raw = parse_int(value);
    let number = if raw.is_finite() && raw != 0.0 {
        raw
    } else {
        fallback as f64
    };
    (number.max(min as f64).min(max as f64)) as i64
}

/// `Number(x) || 0`，但保留 `x` 为字符串时的语义。
fn number_or_zero(value: Option<&Value>) -> f64 {
    value.map(js_number).filter(|n| *n != 0.0).unwrap_or(0.0)
}

/// `new URL(url)` + 依序 `searchParams.set(k, String(v))`。
///
/// 所有调用点的值都是数字/ASCII，编码规则与 [`crate::js::form_encode`] 一致。
pub fn with_query(url: &str, params: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(url.len() + 32 * params.len());
    out.push_str(url);
    if params.is_empty() {
        return out;
    }
    out.push('?');
    for (index, (key, value)) in params.iter().enumerate() {
        if index > 0 {
            out.push('&');
        }
        out.push_str(key);
        out.push('=');
        out.push_str(&crate::js::form_encode(value));
    }
    out
}

/// 喜欢歌单的一页。
#[derive(Debug, Clone)]
pub struct QqLikedPlaylistPage {
    pub tracks: Vec<Value>,
    pub total: f64,
    pub offset: f64,
    pub limit: f64,
    pub page_span: f64,
    pub next_offset: f64,
    pub has_more: bool,
    pub dirinfo: Value,
}

/// `fetchQQLikedPlaylistPage` 的失败：`err.code` 就是 warning 的来源。
#[derive(Debug, Clone)]
pub struct QqLikedPlaylistError {
    pub code: String,
}

impl QqLikedPlaylistError {
    fn new(code: impl Into<String>) -> Self {
        Self { code: code.into() }
    }
}

const QQ_LIKED_LOGIN_CODES: [f64; 5] = [1000.0, 10004.0, 104003.0, 301.0, -100008.0];

/// `fetchQQCreatedPlaylists(uin)`：按 `sin` 翻页，`disslist` 少于 200 就停。
pub async fn fetch_qq_created_playlists<I: QqPlaylistIo>(
    io: &I,
    uin: &str,
) -> Result<Vec<Value>, String> {
    let mut out: Vec<Value> = Vec::new();
    for page in 0..QQ_PLAYLIST_SYNC_MAX_PAGES {
        let sin = page * QQ_PLAYLIST_SYNC_PAGE_SIZE;
        let params = vec![
            ("hostUin", "0".to_string()),
            ("hostuin", uin.to_string()),
            ("sin", sin.to_string()),
            ("size", QQ_PLAYLIST_SYNC_PAGE_SIZE.to_string()),
            ("g_tk", "5381".to_string()),
            ("loginUin", uin.to_string()),
            ("format", "json".to_string()),
            ("inCharset", "utf8".to_string()),
            ("outCharset", "utf-8".to_string()),
            ("notice", "0".to_string()),
            ("platform", "yqq.json".to_string()),
            ("needNewCode", "0".to_string()),
        ];
        let body = io
            .get_json(
                QQ_CREATED_DISS_URL,
                &params,
                "https://y.qq.com/portal/profile.html",
            )
            .await?;
        let rows = array(chain(&body, &["data"]).and_then(|data| field(data, "disslist")));
        out.extend(rows.iter().cloned());
        if (rows.len() as i64) < QQ_PLAYLIST_SYNC_PAGE_SIZE {
            break;
        }
    }
    Ok(out)
}

/// `fetchQQCollectedPlaylists(uin)`：收藏歌单，`reqtype=3`，`ein = sin + 199`。
pub async fn fetch_qq_collected_playlists<I: QqPlaylistIo>(
    io: &I,
    uin: &str,
) -> Result<Vec<Value>, String> {
    let mut out: Vec<Value> = Vec::new();
    for page in 0..QQ_PLAYLIST_SYNC_MAX_PAGES {
        let sin = page * QQ_PLAYLIST_SYNC_PAGE_SIZE;
        let ein = sin + QQ_PLAYLIST_SYNC_PAGE_SIZE - 1;
        let params = vec![
            ("ct", "20".to_string()),
            ("cid", "205360956".to_string()),
            ("userid", uin.to_string()),
            ("reqtype", "3".to_string()),
            ("sin", sin.to_string()),
            ("ein", ein.to_string()),
        ];
        let body = io
            .get_json(
                QQ_COLLECTED_DISS_URL,
                &params,
                "https://y.qq.com/portal/profile.html",
            )
            .await?;
        let rows = array(chain(&body, &["data"]).and_then(|data| field(data, "cdlist")));
        out.extend(rows.iter().cloned());
        if (rows.len() as i64) < QQ_PLAYLIST_SYNC_PAGE_SIZE {
            break;
        }
    }
    Ok(out)
}

/// `fetchQQLikedPlaylistPage({ limit, offset })`。
pub async fn fetch_qq_liked_playlist_page<I: QqPlaylistIo>(
    io: &I,
    limit: i64,
    offset: i64,
) -> Result<QqLikedPlaylistPage, QqLikedPlaylistError> {
    let payload = json!({
        "comm": { "ct": 24, "cv": 0 },
        "req_0": {
            "module": "music.srfDissInfo.DissInfo",
            "method": "CgiGetDiss",
            "param": {
                "disstid": 0,
                "dirid": 201,
                "tag": 1,
                "song_begin": offset,
                "song_num": limit,
                "userinfo": 1,
                "orderlist": 1,
            },
        },
    });
    let body = io
        .musicu(&payload, true)
        .await
        .map_err(QqLikedPlaylistError::new)?;
    let block = field(&body, "req_0");
    let data = block
        .and_then(|block| field(block, "data"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    // `Number(body.code) || Number(block.code) || Number(data.code) || Number(data.subcode) || 0`
    let mut code = 0.0;
    for candidate in [
        field(&body, "code"),
        block.and_then(|block| field(block, "code")),
        field(&data, "code"),
        field(&data, "subcode"),
    ]
    .into_iter()
    .flatten()
    {
        let number = js_number(candidate);
        if number != 0.0 {
            code = number;
            break;
        }
    }
    if block.is_none() || code != 0.0 {
        let message = format!("QQ_LIKED_SYNC_FAILED_{}", js_number_text(code));
        let error_code = if QQ_LIKED_LOGIN_CODES.contains(&code) {
            "QQ_LIKED_REQUIRES_PLAYBACK_LOGIN".to_string()
        } else {
            "QQ_LIKED_SYNC_FAILED".to_string()
        };
        return Err(QqLikedPlaylistError::new(
            if error_code == "QQ_LIKED_SYNC_FAILED" {
                message
            } else {
                error_code
            },
        ));
    }
    let raw_tracks = array(field(&data, "songlist"));
    let tracks: Vec<Value> = raw_tracks
        .iter()
        .map(map_qq_playlist_track)
        .filter(song_name_ok)
        .collect();
    let page_span = number_or_zero(field(&data, "songlist_size")).max(raw_tracks.len() as f64);
    let upstream_total = number_or_zero(field(&data, "total_song_num")).max(0.0);
    let total = if upstream_total != 0.0 {
        upstream_total
    } else {
        offset as f64 + page_span
    };
    let next_offset = offset as f64 + page_span;
    Ok(QqLikedPlaylistPage {
        tracks,
        total,
        offset: offset as f64,
        limit: limit as f64,
        page_span,
        next_offset,
        has_more: js_number(field(&data, "hasmore").unwrap_or(&Value::Null)) != 0.0
            || next_offset < total,
        dirinfo: field(&data, "dirinfo")
            .cloned()
            .unwrap_or_else(|| json!({})),
    })
}

fn js_number_text(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn song_name_ok(song: &Value) -> bool {
    let name = field(song, "name").map(js_truthy).unwrap_or(false);
    let id_ok = chain(song, &["mid", "id"]).is_some();
    name && id_ok
}

/// `qqLikedPlaylistUserKey(info)`。
pub fn liked_cover_key(info: &Value) -> String {
    chain(info, &["userId", "uin"])
        .map(js_string)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// `buildQQLikedPlaylistCard(info, likedPage, warning)`。
fn build_liked_card<I: QqPlaylistIo>(
    io: &I,
    info: &Value,
    page: Option<&QqLikedPlaylistPage>,
    warning: &str,
) -> Value {
    let tracks = page.map(|page| page.tracks.as_slice()).unwrap_or(&[]);
    let first_track = tracks.first();
    let page_offset = page.map(|page| page.offset).unwrap_or(0.0);
    let key = liked_cover_key(info);
    if page_offset == 0.0 {
        let cover = first_track
            .and_then(|track| field(track, "cover"))
            .map(js_string)
            .unwrap_or_default();
        io.remember_liked_cover(&key, &cover);
    }
    let stable_cover = io.cached_liked_cover(&key);
    let count = page
        .and_then(|page| (page.total != 0.0).then_some(page.total))
        .unwrap_or(0.0);
    let count = if count != 0.0 {
        count
    } else if !tracks.is_empty() {
        tracks.len() as f64
    } else {
        0.0
    };
    let creator = chain(info, &["nickname", "userId"])
        .map(js_string)
        .unwrap_or_else(|| "QQ 音乐".to_string());
    let cover = if !stable_cover.is_empty() {
        stable_cover
    } else if page_offset == 0.0 {
        first_track
            .and_then(|track| field(track, "cover"))
            .map(js_string)
            .filter(|cover| !cover.is_empty())
            .unwrap_or_else(|| QQ_LIKED_PLAYLIST_COVER.to_string())
    } else {
        QQ_LIKED_PLAYLIST_COVER.to_string()
    };
    json!({
        "provider": "qq",
        "source": "qq",
        "id": QQ_LIKED_PLAYLIST_ID,
        "dirid": "201",
        "virtual": true,
        "name": QQ_LIKED_PLAYLIST_NAME,
        "cover": cover,
        "trackCount": crate::js::json_number(count),
        "playCount": 0,
        "creator": creator,
        "subscribed": false,
        "specialType": 5,
        "requiresPlaybackKey": warning == "QQ_LIKED_REQUIRES_PLAYBACK_LOGIN",
        "warning": warning,
    })
}

/// `getQQLikedPlaylistCard(info)`。
pub async fn get_qq_liked_playlist_card<I: QqPlaylistIo>(io: &I, info: &Value) -> Value {
    let ready = field(info, "playbackKeyReady")
        .map(js_truthy)
        .unwrap_or(false);
    if !ready {
        return build_liked_card(io, info, None, "QQ_LIKED_REQUIRES_PLAYBACK_LOGIN");
    }
    match fetch_qq_liked_playlist_page(io, 1, 0).await {
        Ok(page) => build_liked_card(io, info, Some(&page), ""),
        Err(error) => {
            let warning = if error.code.is_empty() {
                "QQ_LIKED_UNAVAILABLE".to_string()
            } else {
                error.code
            };
            build_liked_card(io, info, None, &warning)
        }
    }
}

/// `handleQQLikedPlaylistTracks(info, opts)`。
pub async fn handle_qq_liked_playlist_tracks<I: QqPlaylistIo>(
    io: &I,
    info: &Value,
    limit: &Value,
    offset: &Value,
) -> Value {
    let page_limit = clamp_int(limit, 0, 500, 0);
    let page_offset = clamp_int(offset, 0, i64::MAX, 0);
    let ready = field(info, "playbackKeyReady")
        .map(js_truthy)
        .unwrap_or(false);
    if !ready {
        return json!({
            "loggedIn": true,
            "provider": "qq",
            "playlist": build_liked_card(io, info, None, "QQ_LIKED_REQUIRES_PLAYBACK_LOGIN"),
            "tracks": [],
            "error": "QQ_LIKED_REQUIRES_PLAYBACK_LOGIN",
            "message": QQ_LIKED_AUTH_MESSAGE,
            "requiresPlaybackKey": true,
        });
    }
    let warmup = if page_offset > 0 && io.cached_liked_cover(&liked_cover_key(info)).is_empty() {
        Some(get_qq_liked_playlist_card(io, info))
    } else {
        None
    };
    let page_limit_for_page = if page_limit == 0 { 48 } else { page_limit };
    let page = fetch_qq_liked_playlist_page(io, page_limit_for_page, page_offset).await;
    let warmup_value = match warmup {
        Some(future) => Some(future.await),
        None => None,
    };
    let _ = warmup_value;
    match page {
        Err(error) => {
            let requires_playback_key = error.code == "QQ_LIKED_REQUIRES_PLAYBACK_LOGIN";
            let warning = if error.code.is_empty() {
                "QQ_LIKED_UNAVAILABLE".to_string()
            } else {
                error.code
            };
            json!({
                "loggedIn": true,
                "provider": "qq",
                "playlist": build_liked_card(io, info, None, &warning),
                "tracks": [],
                "error": warning,
                "message": if requires_playback_key { QQ_LIKED_AUTH_MESSAGE } else { "QQ 音乐“我的喜欢”同步失败，请稍后刷新重试。" },
                "requiresPlaybackKey": requires_playback_key,
            })
        }
        Ok(page) => json!({
            "loggedIn": true,
            "provider": "qq",
            "playlist": build_liked_card(io, info, Some(&page), ""),
            "tracks": page.tracks,
            "total": crate::js::json_number(page.total),
            "offset": crate::js::json_number(page.offset),
            "limit": crate::js::json_number(page.limit),
            "nextOffset": crate::js::json_number(page.next_offset),
            "hasMore": page.has_more,
            "partial": page_limit != 0,
        }),
    }
}

fn logged_in(info: &Value) -> bool {
    field(info, "loggedIn").map(js_truthy).unwrap_or(false) && chain(info, &["userId"]).is_some()
}

/// `handleQQUserPlaylists()`：三路并发、`allSettled` 语义合并。
pub async fn handle_qq_user_playlists<I: QqPlaylistIo>(io: &I) -> Value {
    let info = io.login_info().await;
    if !logged_in(&info) {
        return json!({ "loggedIn": false, "provider": "qq", "playlists": [] });
    }
    let uin = chain(&info, &["userId"]).map(js_string).unwrap_or_default();
    let (created, collected, liked) = futures_util::future::join3(
        fetch_qq_created_playlists(io, &uin),
        fetch_qq_collected_playlists(io, &uin),
        get_qq_liked_playlist_card(io, &info),
    )
    .await;
    let created: Vec<Value> = created
        .map(|rows| {
            rows.iter()
                .map(|row| map_qq_playlist(row, "created"))
                .collect()
        })
        .unwrap_or_default();
    let collected: Vec<Value> = collected
        .map(|rows| {
            rows.iter()
                .map(|row| map_qq_playlist(row, "collect"))
                .collect()
        })
        .unwrap_or_default();

    let mut base: Vec<Value> = Vec::with_capacity(created.len() + collected.len() + 1);
    for playlist in created.into_iter().chain(collected) {
        if !is_qq_favorite_playlist(&playlist) {
            base.push(playlist);
        }
    }
    base.insert(0, liked);

    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut playlists: Vec<Value> = Vec::with_capacity(base.len());
    for playlist in base {
        let id = field(&playlist, "id").map(js_string).unwrap_or_default();
        let name = field(&playlist, "name")
            .map(|name| js_string(name).trim().to_string())
            .unwrap_or_default();
        if id.is_empty() || name.is_empty() || seen.contains(&id) {
            continue;
        }
        if is_qzone_background_playlist(&playlist) {
            continue;
        }
        seen.insert(id);
        playlists.push(playlist);
    }
    playlists.sort_by_key(|playlist| {
        let favorite = is_qq_favorite_playlist(playlist);
        std::cmp::Reverse(if favorite { 1 } else { 0 })
    });
    json!({
        "loggedIn": true,
        "provider": "qq",
        "userId": uin,
        "playlists": playlists,
    })
}

/// `handleQQPlaylistTracks(id, opts)`：喜欢歌单分流、普通歌单切片、上游错直达路由。
pub async fn handle_qq_playlist_tracks<I: QqPlaylistIo>(
    io: &I,
    id: &str,
    limit: &Value,
    offset: &Value,
) -> Result<Value, String> {
    let info = io.login_info().await;
    if !logged_in(&info) {
        return Ok(json!({ "loggedIn": false, "provider": "qq", "tracks": [] }));
    }
    let pid = id.trim();
    if pid.is_empty() {
        return Ok(json!({
            "loggedIn": true,
            "provider": "qq",
            "error": "Missing QQ playlist id",
            "tracks": [],
        }));
    }
    if is_qq_liked_playlist_id(&Value::String(pid.to_string())) {
        return Ok(handle_qq_liked_playlist_tracks(io, &info, limit, offset).await);
    }
    let page_limit = clamp_int(limit, 0, 500, 0);
    let page_offset = clamp_int(offset, 0, i64::MAX, 0);
    let uin = chain(&info, &["userId"]).map(js_string).unwrap_or_default();
    let mut params: Vec<(&str, String)> = vec![
        ("type", "1".to_string()),
        ("utf8", "1".to_string()),
        ("disstid", pid.to_string()),
        ("song_begin", page_offset.to_string()),
    ];
    if page_limit != 0 {
        params.push(("song_num", page_limit.to_string()));
    }
    params.extend([
        ("loginUin", uin),
        ("format", "json".to_string()),
        ("inCharset", "utf8".to_string()),
        ("outCharset", "utf-8".to_string()),
        ("notice", "0".to_string()),
        ("platform", "yqq.json".to_string()),
        ("needNewCode", "0".to_string()),
    ]);
    let body = io
        .get_json(
            QQ_PLAYLIST_INFO_URL,
            &params,
            "https://y.qq.com/n/yqq/playlist",
        )
        .await?;
    let detail = field(&body, "cdlist")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut raw_tracks: Vec<Value> = array(field(&detail, "songlist")).to_vec();
    let total_hint = number_or_zero(chain(
        &detail,
        &["total_song_num", "songnum", "song_cnt", "song_count"],
    ));
    if page_limit != 0 && raw_tracks.len() as i64 > page_limit {
        raw_tracks = if total_hint != 0.0 && (raw_tracks.len() as f64) < total_hint {
            raw_tracks[..page_limit as usize].to_vec()
        } else {
            let start = page_offset as usize;
            let end = (page_offset + page_limit) as usize;
            if start >= raw_tracks.len() {
                Vec::new()
            } else {
                raw_tracks[start..end.min(raw_tracks.len())].to_vec()
            }
        };
    }
    let tracks: Vec<Value> = raw_tracks
        .iter()
        .map(map_qq_playlist_track)
        .filter(song_name_ok)
        .collect();
    let total = if total_hint != 0.0 {
        total_hint
    } else {
        tracks.len() as f64
    };
    let playlist = json!({
        "provider": "qq",
        "id": pid,
        "name": chain(&detail, &["dissname", "diss_name", "name"]).map(js_string).unwrap_or_default(),
        "cover": chain(&detail, &["logo", "diss_cover"]).map(js_string).unwrap_or_default(),
        "trackCount": crate::js::json_number(total),
    });
    let next_offset = page_offset as f64 + tracks.len() as f64;
    let has_more = if page_limit != 0 {
        next_offset < total || tracks.len() as i64 >= page_limit
    } else {
        false
    };
    Ok(json!({
        "loggedIn": true,
        "provider": "qq",
        "playlist": playlist,
        "tracks": tracks,
        "offset": crate::js::json_number(page_offset as f64),
        "limit": crate::js::json_number(if page_limit != 0 { page_limit as f64 } else { tracks.len() as f64 }),
        "nextOffset": crate::js::json_number(next_offset),
        "hasMore": has_more,
        "partial": page_limit != 0,
        "total": crate::js::json_number(total),
    }))
}
