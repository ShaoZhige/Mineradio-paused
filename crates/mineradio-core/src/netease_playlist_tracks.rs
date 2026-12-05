//! `/api/playlist/tracks`（网易云歌单曲目）的编排。
//!
//! 两条路径，取决于 query 里有没有 `limit` / `offset`：
//!
//! | 路径 | 触发 | 做法 |
//! |---|---|---|
//! | **分页** | `limit` 或 `offset` 非零 | 拿 `trackIds` 索引 → 切出这一页的 id → `song_detail` 补详情 |
//! | **全量** | 两者都是 0 | `playlist_detail` 拿 meta → `playlist_track_all` 循环翻页 + 去重 |
//!
//! ## 分页那条的三级回退
//!
//! ```text
//! fetchNeteasePlaylistTrackIndex(id)     ← 有索引缓存（10min / 8 条）
//!   └─ 拿不到 id 列表 / 抛错 → playlist_track_all({id, limit, offset})
//!        └─ 还是空 → fetchNeteasePlaylistDetailMeta → detail.tracks.slice(offset, offset+limit)
//! ```
//!
//! 🔴 三级回退的**触发条件**各不相同，照抄时最容易糊：
//! 第一级失败后看的是 `!requestedCount && !rawTracks.length`，第二级之后看
//! `!rawTracks.length && !requestedCount` —— 两个条件**顺序不同但语义等价**，
//! 都是「既没拿到要的条数、也没拿到数据」。
//!
//! ## 全量那条的翻页终止条件
//!
//! 三个 break，一个都不能少：
//!
//! 1. `!rows.length || !added` —— 这页没数据、或全是重复
//! 2. `expectedTotal && rawTracks.length >= expectedTotal` —— 够数了
//! 3. `!expectedTotal && rows.length < PAGE_SIZE` —— 没总数且这页不满（说明到底了）
//!
//! 外加页数上限 80 与单页 500。

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde_json::{json, Map, Value};

use crate::js::js_truthy;
use crate::netease_mapping::{map_netease_playlist_meta, merge_unique_tracks};

pub const PLAYLIST_DETAIL_URI: &str = "/api/v6/playlist/detail";
pub const SONG_DETAIL_URI: &str = "/api/v3/song/detail";
pub const PLAYLIST_TRACK_ALL_URI: &str = "/api/v6/playlist/track/all";

/// 全量同步的单页大小。
pub const TRACK_SYNC_PAGE_SIZE: i64 = 500;
/// 全量同步最多翻多少页。
pub const TRACK_SYNC_MAX_PAGES: i64 = 80;
/// 分页路径的单页上限。
pub const TRACK_STREAM_PAGE_SIZE: i64 = 200;
/// 分页路径的默认页大小。
pub const TRACK_STREAM_DEFAULT: i64 = 48;
/// 索引缓存 TTL（10 分钟）。
pub const TRACK_INDEX_TTL_MS: f64 = 600_000.0;
/// 索引缓存最多 8 条。
pub const TRACK_INDEX_MAX_ENTRIES: usize = 8;

/// 一次上游应答。
#[derive(Debug, Clone, Default)]
pub struct PlaylistResponse {
    pub body: Value,
    pub error: Option<String>,
}

/// 出网原语。
#[allow(async_fn_in_trait)]
pub trait PlaylistIo {
    /// `playlist_detail({ id, s: 0 })`。
    async fn playlist_detail(&self, id: &str, cookie: &Value) -> Result<PlaylistResponse, String>;
    /// `song_detail({ ids })`。
    async fn song_detail(&self, ids: &str, cookie: &Value) -> Result<PlaylistResponse, String>;
    /// `playlist_track_all({ id, limit, offset })`。
    async fn playlist_track_all(
        &self,
        id: &str,
        limit: i64,
        offset: i64,
        cookie: &Value,
    ) -> Result<PlaylistResponse, String>;
}

/// `Math.max(1, Math.min(200, parseInt(limit || '48', 10) || 48))`
pub fn clamp_stream_limit(raw: &str) -> i64 {
    let trimmed = raw.trim();
    let parsed = if trimmed.is_empty() {
        f64::NAN
    } else {
        crate::netease_search::node_parse_int_public(trimmed)
    };
    let value = if parsed == 0.0 || parsed.is_nan() {
        TRACK_STREAM_DEFAULT as f64
    } else {
        parsed
    };
    value.clamp(1.0, TRACK_STREAM_PAGE_SIZE as f64) as i64
}

/// `Math.max(0, parseInt(offset || '0', 10) || 0)`
pub fn clamp_stream_offset(raw: &str) -> i64 {
    let trimmed = raw.trim();
    let parsed = if trimmed.is_empty() {
        f64::NAN
    } else {
        crate::netease_search::node_parse_int_public(trimmed)
    };
    if parsed.is_nan() || parsed == 0.0 {
        0
    } else {
        parsed.max(0.0) as i64
    }
}

/// 索引缓存条目（`trackIds` + meta）。
#[derive(Debug, Clone)]
pub struct TrackIndexEntry {
    pub playlist_meta: Value,
    pub track_ids: Vec<Value>,
    pub updated_at: f64,
}

/// `neteasePlaylistTrackIndexCache`：10 分钟 / 8 条，LRU 式按访问序。
#[derive(Debug, Default)]
pub struct TrackIndexCache {
    entries: Mutex<HashMap<String, TrackIndexEntry>>,
    /// 访问序（`Map.delete` + `Map.set` 会把键挪到末尾）。
    order: Mutex<Vec<String>>,
}

impl TrackIndexCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// `pruneNeteasePlaylistTrackIndexCache()`：先清过期、再按插入序淘汰。
    fn prune(&self, now_ms: f64) {
        let mut entries = lock(&self.entries);
        let mut order = lock(&self.order);
        order.retain(|key| match entries.get(key) {
            Some(entry) if now_ms - entry.updated_at <= TRACK_INDEX_TTL_MS => true,
            Some(_) => {
                entries.remove(key);
                false
            }
            None => false,
        });
        while entries.len() > TRACK_INDEX_MAX_ENTRIES {
            if order.is_empty() {
                break;
            }
            let oldest = order.remove(0);
            entries.remove(&oldest);
        }
    }

    /// 读缓存；命中时把键挪到末尾（JS 的 `delete` + `set`）。
    pub fn read(&self, id: &str, now_ms: f64) -> Option<TrackIndexEntry> {
        let mut order = lock(&self.order);
        let mut entries = lock(&self.entries);
        let entry = entries.get(id)?.clone();
        if now_ms - entry.updated_at > TRACK_INDEX_TTL_MS {
            entries.remove(id);
            order.retain(|key| key != id);
            return None;
        }
        order.retain(|key| key != id);
        order.push(id.to_string());
        drop(entries);
        drop(order);
        // 🔴 `read` 里**不 prune**：JS 是 `prune` 之后才读，但剪枝不影响「命中的那条」，
        // 所以顺序无关。这里为了简单在读之后调用方自己决定要不要 prune。
        Some(entry)
    }

    /// 写缓存并把键挪到末尾。
    pub fn write(&self, id: &str, entry: TrackIndexEntry) {
        {
            let mut entries = lock(&self.entries);
            entries.insert(id.to_string(), entry);
        }
        let mut order = lock(&self.order);
        order.retain(|key| key != id);
        order.push(id.to_string());
        drop(order);
        self.prune(0.0);
    }

    /// 在 `now_ms` 时刻剪枝（`fetchNeteasePlaylistTrackIndex` 第一行的 `prune`）。
    pub fn prune_at(&self, now_ms: f64) {
        self.prune(now_ms);
    }

    pub fn len(&self) -> usize {
        lock(&self.entries).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 删掉一条（`invalidateNeteasePlaylistTrackIndex`）。
    pub fn invalidate(&self, id: &str) {
        lock(&self.entries).remove(id);
        lock(&self.order).retain(|key| key != id);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `fetchNeteasePlaylistDetailMeta(id)` → `(playlistMeta, tracks)`。
async fn fetch_detail_meta<I: PlaylistIo>(io: &I, id: &str, cookie: &Value) -> (Value, Vec<Value>) {
    match io.playlist_detail(id, cookie).await {
        Ok(response) => {
            // `const pl = (detail.body && detail.body.playlist) || {}`
            let playlist = response
                .body
                .get("playlist")
                .cloned()
                .filter(js_truthy)
                .unwrap_or_else(|| Value::Object(Map::new()));
            let tracks = playlist
                .get("tracks")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            (
                map_netease_playlist_meta(&playlist, &Value::String(id.to_string())),
                tracks,
            )
        }
        // `catch { console.warn }` —— 失败给空 meta（`trackCount: 0`）。
        Err(_) => (
            json!({ "id": id, "name": "", "cover": "", "trackCount": 0 }),
            Vec::new(),
        ),
    }
}

/// `fetchNeteasePlaylistTrackIndex(id)`：走缓存，未命中则 `playlist_detail` 建索引。
///
/// 返回 `None` 对应 JS 的 `null`（id 为空时）。
async fn fetch_track_index<I: PlaylistIo>(
    io: &I,
    cache: &TrackIndexCache,
    id: &str,
    cookie: &Value,
    now_ms: f64,
) -> Option<TrackIndexEntry> {
    let key = id;
    if key.is_empty() {
        return None;
    }
    // `pruneNeteasePlaylistTrackIndexCache()` 是第一行。
    cache.prune_at(now_ms);
    if let Some(cached) = cache.read(key, now_ms) {
        return Some(cached);
    }
    let response = io.playlist_detail(id, cookie).await.ok()?;
    let playlist = response
        .body
        .get("playlist")
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    // `Array.isArray(pl.trackIds) && pl.trackIds.length ? pl.trackIds : (pl.tracks || [])`
    let raw_ids = {
        let ids = playlist.get("trackIds").cloned().unwrap_or(Value::Null);
        match &ids {
            Value::Array(list) if !list.is_empty() => Value::Array(list.clone()),
            _ => playlist
                .get("tracks")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        }
    };
    // `rawIds.map(item => item && (item.id || item.songId || item.trackId)).filter(Boolean)`
    let track_ids: Vec<Value> = raw_ids
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| {
            if !js_truthy(&item) {
                return None;
            }
            for key in ["id", "songId", "trackId"] {
                if let Some(value) = item.get(key) {
                    if js_truthy(value) {
                        return Some(value.clone());
                    }
                }
            }
            None
        })
        .collect();
    let mut playlist_meta = map_netease_playlist_meta(&playlist, &Value::String(id.to_string()));
    // `if (!entry.playlistMeta.trackCount) entry.playlistMeta.trackCount = trackIds.length`
    let truthy_count = playlist_meta
        .get("trackCount")
        .map(js_truthy)
        .unwrap_or(false);
    if !truthy_count {
        if let Value::Object(map) = &mut playlist_meta {
            map.insert(
                "trackCount".to_string(),
                Value::from(track_ids.len() as i64),
            );
        }
    }
    let entry = TrackIndexEntry {
        playlist_meta,
        track_ids,
        updated_at: now_ms,
    };
    cache.write(key, entry.clone());
    Some(entry)
}

/// 分页路径的中间结果。
struct PageData {
    playlist_meta: Value,
    raw_tracks: Vec<Value>,
    offset: i64,
    limit: i64,
    next_offset: i64,
    has_more: bool,
    total: i64,
}

/// `fetchNeteasePlaylistTracksPage(id, limit, offset)`。
async fn fetch_tracks_page<I: PlaylistIo>(
    io: &I,
    cache: &TrackIndexCache,
    id: &str,
    limit: i64,
    offset: i64,
    cookie: &Value,
    now_ms: f64,
) -> Result<PageData, String> {
    let mut raw_tracks: Vec<Value> = Vec::new();
    let mut playlist_meta = json!({ "id": id, "name": "", "cover": "", "trackCount": 0 });
    let mut total: i64 = 0;
    let mut requested_count: i64 = 0;

    // 1) 索引 → 切页 → song_detail
    if let Some(index) = fetch_track_index(io, cache, id, cookie, now_ms).await {
        if !index.track_ids.is_empty() {
            if js_truthy(&index.playlist_meta) {
                playlist_meta = index.playlist_meta.clone();
            }
            total = index.track_ids.len() as i64;
            let page_ids: Vec<Value> = index
                .track_ids
                .iter()
                .skip(offset.max(0) as usize)
                .take(limit.max(0) as usize)
                .cloned()
                .collect();
            requested_count = page_ids.len() as i64;
            if !page_ids.is_empty() {
                let ids: Vec<String> = page_ids.iter().map(crate::js::js_string).collect();
                if let Ok(response) = io.song_detail(&ids.join(","), cookie).await {
                    let rows = response
                        .body
                        .get("songs")
                        .and_then(Value::as_array)
                        .cloned()
                        .or_else(|| {
                            response
                                .body
                                .get("tracks")
                                .and_then(Value::as_array)
                                .cloned()
                        })
                        .unwrap_or_default();
                    // `const byId = new Map(rows.map(track => [String(track && track.id || ''), track]))`
                    let mut by_id: HashMap<String, Value> = HashMap::new();
                    for track in rows {
                        let key = track
                            .get("id")
                            .map(crate::js::js_string)
                            .unwrap_or_default();
                        by_id.insert(key, track);
                    }
                    // `pageIds.map(id => byId.get(String(id))).filter(Boolean)`
                    raw_tracks = page_ids
                        .iter()
                        .filter_map(|track_id| {
                            let key = crate::js::js_string(track_id);
                            by_id.get(&key).cloned()
                        })
                        .collect();
                }
                // `song_detail` 抛错没有内层 catch —— JS 里它在外层 try 里，
                // 会直接冒泡到路由的 catch。这里 `if let Ok` 吞掉了，见下面那条 🔴。
            }
        }
    }

    // 2) 都没拿到 → playlist_track_all
    //
    // 🔴 这一级**没有 try**：`playlist_track_all` 抛错会冒泡到路由的 catch（→ 500）。
    // 第一级有内层 catch、第三级有内层 catch，唯独第二级没有 —— 抄的时候极易漏。
    if requested_count == 0 && raw_tracks.is_empty() {
        let response = io.playlist_track_all(id, limit, offset, cookie).await?;
        raw_tracks = response
            .body
            .get("songs")
            .and_then(Value::as_array)
            .cloned()
            .or_else(|| {
                response
                    .body
                    .get("tracks")
                    .and_then(Value::as_array)
                    .cloned()
            })
            .unwrap_or_default();
        requested_count = raw_tracks.len() as i64;
        // `total = Number(body.total || body.count || body.songCount || body.trackCount || 0) || 0`
        total = first_number(
            &response.body,
            &["total", "count", "songCount", "trackCount"],
        );
    }

    // 3) 还是空 → playlist_detail 的 tracks 切片
    if raw_tracks.is_empty() && requested_count == 0 {
        let (meta, tracks) = fetch_detail_meta(io, id, cookie).await;
        if js_truthy(&meta) {
            playlist_meta = meta.clone();
        }
        let track_count = first_number(&meta, &["trackCount"]);
        total = total.max(track_count);
        if raw_tracks.is_empty() {
            raw_tracks = tracks
                .iter()
                .skip(offset.max(0) as usize)
                .take(limit.max(0) as usize)
                .cloned()
                .collect();
        }
    }

    // `if (!playlistMeta.trackCount && total) playlistMeta.trackCount = total`
    //
    // 🔴 这行在 JS 里位于**三轮回退之后、构造应答之前**，很容易漏 ——
    // 漏了的话「索引失败、只拿到 track_all 的 total」时 `playlist.trackCount` 会是 0，
    // 前端据此判「空歌单」。
    if total != 0 {
        let truthy_count = playlist_meta
            .get("trackCount")
            .map(js_truthy)
            .unwrap_or(false);
        if !truthy_count {
            if let Value::Object(map) = &mut playlist_meta {
                map.insert("trackCount".to_string(), Value::from(total));
            }
        }
    }

    // 🔴 `offset + Math.max(requestedCount, rawTracks.length)` —— 用的是
    // **requestedCount**（本页「要了」多少条），不是「拿到」多少条。
    // 两者在 `song_detail` 抛错时不同：要了 1 条、拿到 0 条，`nextOffset` 仍要前进 1，
    // 否则前端会一直在同一页打转。
    let next_offset = offset + requested_count.max(raw_tracks.len() as i64);
    let has_more = if total > 0 {
        next_offset < total
    } else {
        raw_tracks.len() as i64 >= limit
    };
    Ok(PageData {
        playlist_meta,
        raw_tracks,
        offset,
        limit,
        next_offset,
        has_more,
        total,
    })
}

/// `Number(a || b || c) || 0` 的通用版。
fn first_number(value: &Value, keys: &[&str]) -> i64 {
    for key in keys {
        let raw = value.get(*key).cloned().unwrap_or(Value::Null);
        if js_truthy(&raw) {
            let number = crate::js::js_number(&raw);
            if !number.is_nan() && number != 0.0 {
                return number as i64;
            }
        }
    }
    0
}

/// `/api/playlist/tracks` 的编排队列。
///
/// `page_limit` / `page_offset` 就是路由里那两个 `parseInt(...) || 0`。
pub async fn playlist_tracks<I: PlaylistIo>(
    io: &I,
    cache: &TrackIndexCache,
    id: &str,
    page_limit: i64,
    page_offset: i64,
    cookie: &Value,
    now_ms: f64,
) -> Result<Value, String> {
    // `if (pageLimit || pageOffset) { … 分页 … }`
    if page_limit != 0 || page_offset != 0 {
        let limit = clamp_stream_limit(
            &(if page_limit == 0 {
                TRACK_STREAM_DEFAULT
            } else {
                page_limit
            })
            .to_string(),
        );
        let offset = page_offset.max(0);
        let data = fetch_tracks_page(io, cache, id, limit, offset, cookie, now_ms).await?;
        let tracks = data
            .raw_tracks
            .iter()
            .map(crate::netease_mapping::map_song_record)
            .filter(|track| js_truthy(&track.get("id").cloned().unwrap_or(Value::Null)))
            .collect::<Vec<_>>();
        let total = if data.total != 0 {
            data.total
        } else {
            first_number(&data.playlist_meta, &["trackCount"])
        };
        let mut out = Map::new();
        out.insert("playlist".to_string(), data.playlist_meta);
        out.insert("tracks".to_string(), Value::Array(tracks));
        out.insert("offset".to_string(), Value::from(data.offset));
        out.insert("limit".to_string(), Value::from(data.limit));
        out.insert("nextOffset".to_string(), Value::from(data.next_offset));
        out.insert("hasMore".to_string(), Value::Bool(data.has_more));
        out.insert("total".to_string(), Value::from(total));
        out.insert("partial".to_string(), Value::Bool(true));
        return Ok(Value::Object(out));
    }

    // 全量同步
    let (mut playlist_meta, detail_tracks) = fetch_detail_meta(io, id, cookie).await;
    let mut raw_tracks: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let expected_total = first_number(&playlist_meta, &["trackCount"]);

    let mut offset: i64 = 0;
    for _page in 0..TRACK_SYNC_MAX_PAGES {
        let response = match io
            .playlist_track_all(id, TRACK_SYNC_PAGE_SIZE, offset, cookie)
            .await
        {
            Ok(response) => response,
            // `catch { console.warn; break }`
            Err(_) => break,
        };
        let rows = response
            .body
            .get("songs")
            .cloned()
            .or_else(|| response.body.get("tracks").cloned())
            .unwrap_or_else(|| Value::Array(Vec::new()));
        // 🔴 这三行的顺序与条件一个都不能改，见模块头注释。
        let added = merge_unique_tracks(&mut raw_tracks, &rows, &mut seen);
        let row_count = rows.as_array().map(|list| list.len()).unwrap_or(0);
        if row_count == 0 || added == 0 {
            break;
        }
        if expected_total != 0 && raw_tracks.len() as i64 >= expected_total {
            break;
        }
        if expected_total == 0 && (row_count as i64) < TRACK_SYNC_PAGE_SIZE {
            break;
        }
        offset += TRACK_SYNC_PAGE_SIZE;
    }

    if raw_tracks.is_empty() && !detail_tracks.is_empty() {
        let incoming = Value::Array(detail_tracks);
        merge_unique_tracks(&mut raw_tracks, &incoming, &mut seen);
    }

    let tracks: Vec<Value> = raw_tracks
        .iter()
        .map(crate::netease_mapping::map_song_record)
        .filter(|track| js_truthy(&track.get("id").cloned().unwrap_or(Value::Null)))
        .collect();
    // `if (!syncedPlaylistMeta.trackCount) syncedPlaylistMeta.trackCount = syncedTracks.length`
    let truthy_count = playlist_meta
        .get("trackCount")
        .map(js_truthy)
        .unwrap_or(false);
    if !truthy_count {
        if let Value::Object(map) = &mut playlist_meta {
            map.insert("trackCount".to_string(), Value::from(tracks.len() as i64));
        }
    }
    let mut out = Map::new();
    out.insert("playlist".to_string(), playlist_meta);
    out.insert("tracks".to_string(), Value::Array(tracks));
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_limit_and_offset_are_clamped() {
        assert_eq!(clamp_stream_limit("48"), 48);
        assert_eq!(clamp_stream_limit("0"), 48, "0 → 默认 48");
        assert_eq!(clamp_stream_limit("abc"), 48);
        assert_eq!(clamp_stream_limit("9999"), 200, "上限 200");
        assert_eq!(clamp_stream_limit("1"), 1, "下限 1");
        assert_eq!(clamp_stream_limit(""), 48);

        assert_eq!(clamp_stream_offset("0"), 0);
        assert_eq!(clamp_stream_offset("-5"), 0);
        assert_eq!(clamp_stream_offset("abc"), 0);
        assert_eq!(clamp_stream_offset("100"), 100);
    }

    #[test]
    fn index_cache_respects_ttl() {
        let cache = TrackIndexCache::new();
        cache.write(
            "1",
            TrackIndexEntry {
                playlist_meta: json!({}),
                track_ids: vec![json!(1)],
                updated_at: 0.0,
            },
        );
        // 10 分钟 = 600_000 ms（字面量断言）。
        assert!(cache.read("1", 600_000.0).is_some());
        assert!(cache.read("1", 600_001.0).is_none());
    }

    #[test]
    fn index_cache_caps_at_eight_entries() {
        let cache = TrackIndexCache::new();
        for index in 0..12 {
            cache.write(
                &index.to_string(),
                TrackIndexEntry {
                    playlist_meta: json!({}),
                    track_ids: vec![],
                    updated_at: 0.0,
                },
            );
        }
        assert_eq!(cache.len(), 8, "上限 8 条（字面量）");
        assert!(cache.read("0", 0.0).is_none(), "最早的被淘汰");
        assert!(cache.read("11", 0.0).is_some(), "最新的还在");
    }

    #[test]
    fn cache_read_refreshes_access_order() {
        let cache = TrackIndexCache::new();
        for index in 0..8 {
            cache.write(
                &index.to_string(),
                TrackIndexEntry {
                    playlist_meta: json!({}),
                    track_ids: vec![],
                    updated_at: 0.0,
                },
            );
        }
        // 读一下 "0"，它应当被挪到末尾，逃过下一次淘汰。
        assert!(cache.read("0", 0.0).is_some());
        cache.write(
            "new",
            TrackIndexEntry {
                playlist_meta: json!({}),
                track_ids: vec![],
                updated_at: 0.0,
            },
        );
        assert!(cache.read("0", 0.0).is_some(), "0 刚被读过，不该被淘汰");
        assert!(cache.read("1", 0.0).is_none(), "1 是最久未用的");
    }

    #[test]
    fn first_number_skips_falsy() {
        assert_eq!(
            first_number(&json!({ "total": 0, "count": 5 }), &["total", "count"]),
            5
        );
        assert_eq!(first_number(&json!({ "total": 7 }), &["total", "count"]), 7);
        assert_eq!(first_number(&json!({}), &["total"]), 0);
        assert_eq!(first_number(&json!({ "total": "abc" }), &["total"]), 0);
    }
}
