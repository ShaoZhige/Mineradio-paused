//! `/api/discover/home`（网易云首页推荐）的编排。
//!
//! 三条上游（`personalized` / `recommend_resource` / `recommend_songs`）用
//! `Promise.allSettled` 并发，**任一条抛错只影响它自己** —— 另外两条照常出结果。
//! 这与顺序 `try/catch` 不同，`allSettled` 的语义必须照抄。
//!
//! ## 三个容易写错的地方
//!
//! 1. **未登录时一次都不出网**。`getLoginInfo()` 在 `userCookie` 为空时立刻返回
//!    `{ loggedIn: false, … }`，`handleDiscoverHome` 直接返回 starter 形状，连上游
//!    都不碰。所以 `discover_home` 在 `logged_in == false` 时**不发请求**。
//! 2. **`playlists` 是「私人推荐」在前、「推荐歌单」在后**，拼起来再 `slice(0, 10)`。
//!    先 public 后 private 会得到不同的顺序（而且是不同的 10 条）。
//! 3. **`(personalizedBody.result || …).map(...)` 没有 `Array.isArray` 保护**。
//!    `result` 是字符串之类的 truthy 时，JS 抛
//!    `TypeError: ….map is not a function` → 路由 500；而 `resource` 与 `songs`
//!    两条**有**保护（`Array.isArray(raw) ? raw : []`）。这个不对称必须保留。
//!
//! 录制见 `scripts/record-discover-home.js`（32 条），回放见
//! `tests/discover_home_recorded.rs`。

use serde_json::{Map, Value};

use crate::js::js_truthy;
use crate::netease_mapping::map_song_record;

/// `personalized` 走的 URI。
pub const PERSONALIZED_URI: &str = "/api/personalized/playlist";
/// `recommend_resource` 走的 URI。
pub const RECOMMEND_RESOURCE_URI: &str = "/api/v1/discovery/recommend/resource";
/// `recommend_songs` 走的 URI（**v3**，不是 v1）。
pub const RECOMMEND_SONGS_URI: &str = "/api/v3/discovery/recommend/songs";

/// `personalized({ limit: 8 })` —— 路由写死 8，取完再 `slice(0, 8)`。
pub const PERSONALIZED_LIMIT: i64 = 8;
/// 公开歌单上限。
pub const PUBLIC_PLAYLIST_LIMIT: usize = 8;
/// 私人推荐上限。
pub const PRIVATE_PLAYLIST_LIMIT: usize = 6;
/// 合并后的歌单上限。
pub const PLAYLIST_LIMIT: usize = 10;

/// 出网原语。cookie 由实现持有（三条都带同一份登录 cookie）。
#[allow(async_fn_in_trait)]
pub trait DiscoverIo {
    /// `personalized({ limit, cookie })` → 解析后的 `body`。
    ///
    /// `Err` = JS 那边这条 `reject` 了（`allSettled` 里 `status !== 'fulfilled'`）。
    async fn personalized(&self, limit: i64) -> Result<Value, String>;

    /// `recommend_resource({ cookie })`。
    async fn recommend_resource(&self) -> Result<Value, String>;

    /// `recommend_songs({ cookie })`。
    async fn recommend_songs(&self) -> Result<Value, String>;
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// `a.b || a.c || …`：返回第一个真值，没有就 `None`。
fn chain(source: &Value, keys: &[&str]) -> Option<Value> {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
        .cloned()
}

/// `a.b || a.c || … || ''`。
fn chain_or_empty(source: &Value, keys: &[&str]) -> Value {
    chain(source, keys).unwrap_or_else(|| Value::String(String::new()))
}

/// `a.b || a.c || … || 0`。
fn chain_or_zero(source: &Value, keys: &[&str]) -> Value {
    chain(source, keys).unwrap_or_else(|| Value::from(0))
}

/// `mapDiscoverPlaylist(pl, tag)`。
///
/// 🔴 `id` 缺失时**整键消失**（JS 里是 `undefined`，`JSON.stringify` 会丢掉它），
/// 不能写成 `"id": null`。
pub fn map_discover_playlist(pl: &Value, tag: &str) -> Value {
    let source: &Value = if js_truthy(pl) { pl } else { &Value::Null };
    // `pl.creator || pl.user || {}`
    let creator = chain(source, &["creator", "user"]).unwrap_or_else(|| Value::Object(Map::new()));

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::String("netease".to_string()));
    out.insert("source".to_string(), Value::String("netease".to_string()));
    out.insert("type".to_string(), Value::String("playlist".to_string()));
    // `pl.id || pl.resourceId || pl.creativeId`
    if let Some(id) = chain(source, &["id", "resourceId", "creativeId"]) {
        out.insert("id".to_string(), id);
    }
    // `pl.name || pl.title || ''`
    out.insert(
        "name".to_string(),
        chain_or_empty(source, &["name", "title"]),
    );
    // `pl.picUrl || pl.coverImgUrl || pl.coverUrl || (pl.uiElement && pl.uiElement.image &&
    //  pl.uiElement.image.imageUrl) || ''`
    let cover = chain(source, &["picUrl", "coverImgUrl", "coverUrl"])
        .or_else(|| {
            let ui = chain(source, &["uiElement"])?;
            let image = chain(&ui, &["image"])?;
            chain(&image, &["imageUrl"]).filter(js_truthy)
        })
        .unwrap_or_else(|| Value::String(String::new()));
    out.insert("cover".to_string(), cover);
    // `pl.trackCount || pl.songCount || pl.programCount || 0`
    out.insert(
        "trackCount".to_string(),
        chain_or_zero(source, &["trackCount", "songCount", "programCount"]),
    );
    // `pl.playCount || pl.playcount || 0`
    out.insert(
        "playCount".to_string(),
        chain_or_zero(source, &["playCount", "playcount"]),
    );
    // `creator.nickname || creator.name || ''`
    out.insert(
        "creator".to_string(),
        chain_or_empty(&creator, &["nickname", "name"]),
    );
    // `tag || pl.alg || ''`
    out.insert(
        "tag".to_string(),
        if tag.is_empty() {
            chain_or_empty(source, &["alg"])
        } else {
            Value::String(tag.to_string())
        },
    );
    Value::Object(out)
}

/// `mapDailyRecommendationSongs(raw)`。
fn map_daily_recommendation_songs(raw: &Value) -> Vec<Value> {
    let items = raw.as_array().cloned().unwrap_or_default();
    items
        .iter()
        .map(map_song_record)
        .filter(|song| {
            // `song && song.id && song.name`
            js_truthy(&song.get("id").cloned().unwrap_or(Value::Null))
                && js_truthy(&song.get("name").cloned().unwrap_or(Value::Null))
        })
        .collect()
}

/// `{ userId: info.userId, nickname: info.nickname || '', avatar: info.avatar || '' }`。
///
/// `userId` 缺失时整键消失（JS 的 `undefined`）。
pub fn discover_user(info: &Value) -> Value {
    let mut out = Map::new();
    if let Some(user_id) = field(info, "userId").filter(|value| js_truthy(value)) {
        out.insert("userId".to_string(), user_id.clone());
    }
    out.insert("nickname".to_string(), chain_or_empty(info, &["nickname"]));
    out.insert("avatar".to_string(), chain_or_empty(info, &["avatar"]));
    Value::Object(out)
}

/// 未登录时的 starter 形状。
pub fn starter_discover_body(now_millis: i64) -> Value {
    let mut out = Map::new();
    out.insert("loggedIn".to_string(), Value::Bool(false));
    out.insert("user".to_string(), Value::Null);
    out.insert("dailySongs".to_string(), Value::Array(Vec::new()));
    out.insert("dailySongTotal".to_string(), Value::from(0));
    out.insert("dailySongsComplete".to_string(), Value::Bool(true));
    out.insert("playlists".to_string(), Value::Array(Vec::new()));
    out.insert("podcasts".to_string(), Value::Array(Vec::new()));
    out.insert("mode".to_string(), Value::String("starter".to_string()));
    out.insert("updatedAt".to_string(), Value::from(now_millis));
    Value::Object(out)
}

/// 三条上游的结算结果（`Promise.allSettled` 的 `fulfilled` 部分）。
#[derive(Debug, Clone)]
pub struct DiscoverResults {
    pub personalized: Result<Value, String>,
    pub resource: Result<Value, String>,
    pub songs: Result<Value, String>,
}

/// 把三条结算结果折成 `/api/discover/home` 的应答。
///
/// `Err` = JS 抛错（只有 `personalized` 的 `result` 非数组会走到这里），
/// 路由层把它 catch 成 500 + 兜底形状。
pub fn build_discover_body(
    user: &Value,
    results: &DiscoverResults,
    now_millis: i64,
) -> Result<Value, String> {
    // `const personalizedBody = fulfilled && value && value.body || {}`
    let personalized_body = results
        .personalized
        .as_ref()
        .ok()
        .filter(|body| js_truthy(body))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));

    // `(personalizedBody.result || personalizedBody.data || [])`
    //
    // 🔴 **没有 `Array.isArray` 保护** —— 不是数组就炸。
    let public_raw =
        chain(&personalized_body, &["result", "data"]).unwrap_or_else(|| Value::Array(Vec::new()));
    let Some(public_items) = public_raw.as_array() else {
        return Err(
            "(personalizedBody.result || personalizedBody.data || []).map is not a function"
                .to_string(),
        );
    };
    let public_playlists: Vec<Value> = public_items
        .iter()
        .map(|pl| map_discover_playlist(pl, "推荐歌单"))
        .filter(playlist_keeps)
        .take(PUBLIC_PLAYLIST_LIMIT)
        .collect();

    // `const body = fulfilled && value && value.body || {}`
    let resource_body = results
        .resource
        .as_ref()
        .ok()
        .filter(|body| js_truthy(body))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    // `body.recommend || body.data || []`
    let private_raw =
        chain(&resource_body, &["recommend", "data"]).unwrap_or_else(|| Value::Array(Vec::new()));
    // `(Array.isArray(raw) ? raw : [])`
    let private_items = private_raw.as_array().cloned().unwrap_or_default();
    let private_playlists: Vec<Value> = private_items
        .iter()
        .map(|pl| map_discover_playlist(pl, "私人推荐"))
        .filter(playlist_keeps)
        .take(PRIVATE_PLAYLIST_LIMIT)
        .collect();

    // `const body = fulfilled && value && value.body || {}`
    let songs_body = results
        .songs
        .as_ref()
        .ok()
        .filter(|body| js_truthy(body))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    // `body.data && (body.data.dailySongs || body.data.recommend) || body.recommend || []`
    let daily_raw = chain(&songs_body, &["data"])
        .and_then(|data| chain(&data, &["dailySongs", "recommend"]))
        .or_else(|| chain(&songs_body, &["recommend"]))
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let daily_songs = map_daily_recommendation_songs(&daily_raw);

    // `privatePlaylists.concat(publicPlaylists).slice(0, 10)`
    let mut playlists: Vec<Value> = private_playlists;
    playlists.extend(public_playlists);
    playlists.truncate(PLAYLIST_LIMIT);

    // 🔴 键序是契约：`dailySongs` 在 `dailySongTotal` **之前**（照 JS 的对象字面量顺序）。
    let daily_total = daily_songs.len();
    let mut out = Map::new();
    out.insert("loggedIn".to_string(), Value::Bool(true));
    out.insert("user".to_string(), user.clone());
    out.insert("dailySongs".to_string(), Value::Array(daily_songs));
    out.insert("dailySongTotal".to_string(), Value::from(daily_total));
    out.insert("dailySongsComplete".to_string(), Value::Bool(true));
    out.insert("playlists".to_string(), Value::Array(playlists));
    out.insert("podcasts".to_string(), Value::Array(Vec::new()));
    out.insert("updatedAt".to_string(), Value::from(now_millis));
    Ok(Value::Object(out))
}

/// `.filter(pl => pl.id && pl.name)`。
fn playlist_keeps(playlist: &Value) -> bool {
    js_truthy(&playlist.get("id").cloned().unwrap_or(Value::Null))
        && js_truthy(&playlist.get("name").cloned().unwrap_or(Value::Null))
}

/// `/api/discover/home` 的编排。
pub async fn discover_home<I: DiscoverIo>(
    io: &I,
    logged_in: bool,
    user: &Value,
    now_millis: i64,
) -> Result<Value, String> {
    if !logged_in {
        return Ok(starter_discover_body(now_millis));
    }
    let (personalized, resource, songs) = futures_util::future::join3(
        io.personalized(PERSONALIZED_LIMIT),
        io.recommend_resource(),
        io.recommend_songs(),
    )
    .await;
    build_discover_body(
        user,
        &DiscoverResults {
            personalized,
            resource,
            songs,
        },
        now_millis,
    )
}
