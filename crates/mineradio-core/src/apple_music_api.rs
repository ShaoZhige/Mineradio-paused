//! `server/apple-music-api.js` 的 Rust 移植：Apple Music 的搜索 / 歌单 / 歌词桥。
//!
//! companion（WebView2 宿主）持有登录态与 MusicKit，本地这一侧只做三件事：
//! 转发一次操作、把页面结果规整成各 provider 共用的 `SongResult`、以及缓存。
//!
//! 一致性的判定依据是 `tests/fixtures/apple-music-api-cases.jsonl`
//! （用录制器跑原 JS 录下来的输入输出），不是"看起来对"。
//!
//! # 与 JS 版的逐点对齐（改代码前先读这一节）
//!
//! 1. **`requester` 可能不存在**。JS 里它是 `undefined`（companion 还没起来），
//!    `typeof requester !== 'function'` 就把请求挡掉。这里用 [`Requester::available`]
//!    表达同一件事，[`NoRequester`] 是配套的空实现。
//! 2. **抛异常的去向不同**。`search` / `playlists` / `playlistTracks` 里 `await requester(...)`
//!    没有 try/catch，异常**穿出整个 handler**；`playlistCounts` 与 `lyric` 各自吞掉。
//!    所以前三个返回 `Result`，后两个返回 `Value`。
//! 3. **缓存的作用域不一样**。歌单列表缓存的键是 `limit|offset`，但 JS 还靠
//!    `appleMusicPlaylistsCacheRequester !== requester` 的**引用比较**决定要不要整体作废；
//!    这里把缓存挂在 API 实例上，换 requester 就得新建实例 —— 语义等价。歌词缓存**不看**
//!    requester（换实例仍命中），所以它单独用 `Arc` 共享。
//! 4. **淘汰不是 LRU**。歌词缓存的 `Map` 只在写入时按插入顺序淘汰，命中的条目**不重排**。
//!    所以 [`LyricCache`] 用 `Vec` 保序，而不是 `HashMap` + 访问计数。
//! 5. **`Number.isFinite` 不转类型**。`durationInMillis: "230000"` 是字符串 → `false` → 0。
//!    只有 JSON 数字才认。
//! 6. **`Number.isSafeInteger`** 才收进 `counts`。字符串 `"12"`、`12.5`、`1e300` 都不算。
//! 7. **`slice` 按 UTF-16 码元**。JS 切在代理对中间会留下孤立代理，Rust 的 `String` 不允许，
//!    这里退一个字符（[`slice_js`]）—— 只在截断点正好压在 emoji 上时有 1 码元的差。

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::apple_music_lyrics::convert_apple_music_ttml_to_lyric;
use crate::js::{is_js_whitespace, js_number, js_round, js_string, js_truthy, num};

// ── 常量：全部照抄 JS，改之前先确认那边没动 ──────────────────────────────────

/// 歌单曲目数接口的默认总预算（JS 原值是 2000；生产装配会放宽，见
/// `with_count_budgets`）。到点就不再发新的请求。
const COUNT_BUDGET_MS: i64 = 2000;
/// 一次最多问几个歌单。
const COUNT_MAX: usize = 4;
/// 单个歌单的尝试超时上限（JS 原值 700 ms）。
const COUNT_ATTEMPT_MS: i64 = 700;
/// 单个歌单的尝试超时下限 —— 预算见底时也要给到 400 ms。
const COUNT_ATTEMPT_FLOOR_MS: i64 = 400;

/// 歌单列表的进程内缓存 TTL。**注意**：JS 上方注释写的是「20 秒」，常量实际是 120 秒
/// （`120000`）。以常量为准 —— 注释是早期版本留下的。
const PLAYLISTS_CACHE_TTL_MS: i64 = 120_000;
/// 歌词缓存 TTL（30 分钟）。
const LYRIC_CACHE_TTL_MS: i64 = 30 * 60 * 1000;
/// 歌词缓存条数上限。
const LYRIC_CACHE_MAX: usize = 200;

// ── 注入点 ────────────────────────────────────────────────────────────────

/// 当前时间。缓存 TTL 与曲目数的总预算都要它。
///
/// 生产用 [`SystemClock`]；回放测试用一段脚本化的读数序列，这样「第几次读时钟」
/// 也能被逐条比对。
pub trait Clock {
    fn now_ms(&self) -> i64;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as i64)
            .unwrap_or(0)
    }
}

/// companion 的一次操作。字符串名就是 JS 传给 `requester` 的第一个参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Search,
    Playlists,
    PlaylistTracks,
    PlaylistTrackCount,
    Lyrics,
}

impl Op {
    pub fn js_name(self) -> &'static str {
        match self {
            Op::Search => "search",
            Op::Playlists => "playlists",
            Op::PlaylistTracks => "playlistTracks",
            Op::PlaylistTrackCount => "playlistTrackCount",
            Op::Lyrics => "lyrics",
        }
    }
}

/// companion 通道。JS 里就是一个 `async (op, args) => ({ ok, data, error })` 函数。
///
/// 和其它几个移植模块一样不承诺 `Send`：真实现的 future 能不能跨线程要由宿主决定
/// （P3 桥接层如果走 `tokio::spawn`，在那里包一层即可）。
#[allow(async_fn_in_trait)]
pub trait Requester {
    /// JS 的 `typeof requester === 'function'`。companion 没起来时是 `false`。
    fn available(&self) -> bool {
        true
    }

    /// 发一次请求。
    ///
    /// - `Ok(Some(v))`：companion 原样回了东西（`{ ok, data, error }` 那一坨）
    /// - `Ok(None)`：这次调用被超时放弃（`Promise.race` 里计时器先到，JS 拿到 `null`）
    /// - `Err(text)`：JS 那边抛了异常，`text` 已经做过 `(err && err.message) || String(err)`
    async fn request(
        &self,
        op: Op,
        args: Value,
        budget_ms: Option<u64>,
    ) -> Result<Option<Value>, String>;
}

/// companion 未就绪：对应 JS 里 `requester` 是 `undefined`。
pub struct NoRequester;

impl Requester for NoRequester {
    fn available(&self) -> bool {
        false
    }

    async fn request(
        &self,
        _op: Op,
        _args: Value,
        _budget_ms: Option<u64>,
    ) -> Result<Option<Value>, String> {
        // `available()` 为 false 时所有 handler 都会提前返回，走不到这里。
        Err("APPLE_MUSIC_RUNTIME_UNAVAILABLE".to_string())
    }
}

// ── 缓存 ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct CacheEntry {
    at: i64,
    payload: Value,
}

/// 歌单列表缓存。挂在 API 实例上 —— 见模块头部第 3 条。
#[derive(Debug, Default)]
struct PlaylistsCache {
    entries: std::collections::HashMap<String, CacheEntry>,
}

/// 歌词缓存。用 `Vec` 保插入顺序，淘汰从队首砍（不是 LRU，见模块头部第 4 条）。
#[derive(Debug, Default)]
pub struct LyricCache {
    entries: Vec<(String, CacheEntry)>,
}

impl LyricCache {
    /// 命中才读时钟 —— JS 的 `readAppleMusicLyricCache` 在 `!hit` 时直接返回，
    /// 不会碰到 `Date.now()`。回放按「第几次读时钟」比对，这里多读一次就会错位。
    fn read<C: Clock>(&mut self, id: &str, clock: &C) -> Option<Value> {
        let index = self.entries.iter().position(|(key, _)| key == id)?;
        let now = clock.now_ms();
        // JS 是 `Date.now() - hit.at > TTL` 才删，正好等于 TTL 仍然算命中。
        if now - self.entries[index].1.at > LYRIC_CACHE_TTL_MS {
            self.entries.remove(index);
            return None;
        }
        Some(self.entries[index].1.payload.clone())
    }

    fn write<C: Clock>(&mut self, id: &str, payload: Value, clock: &C) {
        // JS 的 `if (!songId || !payload) return;` —— id 空串在这里就被挡掉了。
        if id.is_empty() {
            return;
        }
        // `at: Date.now()` 是写入时现读的，别用调用方那次。
        let now = clock.now_ms();
        if let Some(slot) = self.entries.iter_mut().find(|(key, _)| key == id) {
            // `Map.set` 对已存在的键只改值，位置不动。
            slot.1 = CacheEntry { at: now, payload };
            return;
        }
        self.entries
            .push((id.to_string(), CacheEntry { at: now, payload }));
        while self.entries.len() > LYRIC_CACHE_MAX {
            self.entries.remove(0);
        }
    }

    /// 当前条数。给桥接层做健康检查用，不参与业务。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// ── 主体 ──────────────────────────────────────────────────────────────────

pub struct AppleMusicApi<R: Requester, C: Clock = SystemClock> {
    requester: R,
    clock: C,
    playlists: Mutex<PlaylistsCache>,
    lyrics: Arc<Mutex<LyricCache>>,
    /// 曲目数接口的总预算；JS 原值 2000 ms，生产装配用更宽的值。
    count_budget_ms: i64,
    /// 单个歌单计数的尝试上限；JS 原值 700 ms。
    count_attempt_ms: i64,
}

impl<R: Requester, C: Clock> AppleMusicApi<R, C> {
    pub fn new(requester: R, clock: C) -> Self {
        Self {
            requester,
            clock,
            playlists: Mutex::new(PlaylistsCache::default()),
            lyrics: Arc::new(Mutex::new(LyricCache::default())),
            count_budget_ms: COUNT_BUDGET_MS,
            count_attempt_ms: COUNT_ATTEMPT_MS,
        }
    }

    /// 放宽曲目数接口的预算。**必须**在 Tauri 壳里调用：计数走的是
    /// 「Rust → host 通道 → WebView2 evaluate → 页面 fetch」，比 Electron 的直连 IPC
    /// 多一次往返，实测 700 ms 单次预算几乎每次都超时（卡片一直 0 首）。
    /// Widen the count budgets. Required in the Tauri shell: the count path adds a WebView2
    /// evaluate round-trip on top of the host channel, and the JS-shaped 700 ms attempt
    /// budget timed out on every real call.
    pub fn with_count_budgets(mut self, budget_ms: i64, attempt_ms: i64) -> Self {
        self.count_budget_ms = budget_ms;
        self.count_attempt_ms = attempt_ms;
        self
    }

    /// 共享另一份歌词缓存。JS 的歌词缓存不绑 requester，换实例仍然命中；
    /// 回放测试用它复现这个边界。
    pub fn with_lyric_cache(mut self, cache: Arc<Mutex<LyricCache>>) -> Self {
        self.lyrics = cache;
        self
    }

    pub fn lyric_cache(&self) -> Arc<Mutex<LyricCache>> {
        Arc::clone(&self.lyrics)
    }

    // ── 搜索 ──────────────────────────────────────────────────────────────

    /// `handleAppleMusicSearch`。
    ///
    /// 返回 `Err` 对应 JS 里 requester 抛异常——那条路没有 try/catch。
    pub async fn search(
        &self,
        keywords: &Value,
        limit: &Value,
        offset: &Value,
    ) -> Result<Value, String> {
        // `String(keywords || '').trim().slice(0, 200)`
        let keywords = slice_js(text_or_empty(keywords).trim_matches(is_js_whitespace), 200);
        // `Math.max(1, Math.min(20, Number(limit) || 8))`
        let limit = clamp_with_default(limit, 1.0, 20.0, 8.0);
        // `Math.max(0, Number(offset) || 0)`
        let offset = non_negative(offset);

        let mut map = Map::new();
        map.insert("provider".to_string(), json!("applemusic"));
        map.insert("configured".to_string(), json!(self.requester.available()));
        map.insert("songs".to_string(), json!([]));
        map.insert("message".to_string(), json!(""));
        // 空关键词：`{ provider, configured, songs, message }` —— 注意**没有** error 字段，
        // 且 configured 仍是 `!!requester`。这条分支必须在 requester 检查之前。
        if keywords.is_empty() {
            return Ok(Value::Object(map));
        }
        if !self.requester.available() {
            return Ok(json!({
                "provider": "applemusic",
                "configured": false,
                "songs": [],
                "error": "APPLE_MUSIC_RUNTIME_UNAVAILABLE",
                "message": "Apple Music 组件尚未就绪。",
            }));
        }

        let args = json!({
            "query": keywords,
            "limit": num(limit),
            "offset": num(offset),
        });
        let answer = self
            .requester
            .request(Op::Search, args, None)
            .await?
            .unwrap_or(Value::Null);

        if !ok_flag(&answer) {
            let error =
                truthy_field(&answer, "error").unwrap_or_else(|| "request-failed".to_string());
            let message = if error == "auth-required" {
                "请先在 Apple Music 中登录。"
            } else {
                "Apple Music 搜索失败，请稍后再试。"
            };
            return Ok(json!({
                "provider": "applemusic",
                "configured": true,
                "songs": [],
                "error": error,
                "message": message,
            }));
        }

        let data = data_of(&answer);
        let items = array_field(&data, "items");
        let songs: Vec<Value> = dedupe_songs(
            items
                .iter()
                .enumerate()
                .filter_map(|(index, item)| map_song(item, index, &keywords))
                .collect(),
        )
        .into_iter()
        // `slice(0, limit)`：limit 可能是小数（`8.7`），ToInteger 是截断。
        .take(limit as usize)
        .collect();

        let message = if songs.is_empty() {
            "Apple Music 没有返回匹配结果。"
        } else {
            ""
        };
        Ok(json!({
            "provider": "applemusic",
            "configured": true,
            "songs": songs,
            "rawCount": items.len(),
            "offset": num(offset),
            "limit": num(limit),
            "nextOffset": num(next_offset(&data, offset + items.len() as f64)),
            "hasMore": strict_true(&data, "hasMore"),
            "message": message,
        }))
    }

    // ── 歌单列表 ──────────────────────────────────────────────────────────

    /// `handleAppleMusicPlaylists`。
    pub async fn playlists(&self, limit: &Value, offset: &Value) -> Result<Value, String> {
        // `Math.max(1, Math.min(100, Number(limit) || 25))`
        let limit = clamp_with_default(limit, 1.0, 100.0, 25.0);
        let offset = non_negative(offset);

        if !self.requester.available() {
            return Ok(json!({
                "provider": "applemusic",
                "configured": false,
                "playlists": [],
                "error": "APPLE_MUSIC_RUNTIME_UNAVAILABLE",
                "message": "Apple Music 组件尚未就绪。",
            }));
        }

        let cache_key = format!("{}|{}", num(limit), num(offset));
        {
            let cache = lock(&self.playlists);
            if let Some(entry) = cache.entries.get(&cache_key) {
                // `Date.now() - cached.at < TTL` —— 严格小于，正好等于要重取。
                if self.clock.now_ms() - entry.at < PLAYLISTS_CACHE_TTL_MS {
                    return Ok(entry.payload.clone());
                }
            }
        }

        let args = json!({ "limit": num(limit), "offset": num(offset) });
        let answer = self
            .requester
            .request(Op::Playlists, args, None)
            .await?
            .unwrap_or(Value::Null);

        if !ok_flag(&answer) {
            let error =
                truthy_field(&answer, "error").unwrap_or_else(|| "request-failed".to_string());
            let message = if error == "auth-required" {
                "请先在 Apple Music 中登录。"
            } else {
                "Apple Music 歌单加载失败，请稍后再试。"
            };
            return Ok(json!({
                "provider": "applemusic",
                "configured": true,
                "playlists": [],
                "error": error,
                "message": message,
            }));
        }

        let data = data_of(&answer);
        let items = array_field(&data, "items");
        let playlists: Vec<Value> = items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| map_playlist(item, index))
            .take(limit as usize)
            .collect();

        let payload = json!({
            "provider": "applemusic",
            "configured": true,
            "playlists": playlists,
            "offset": num(offset),
            "limit": num(limit),
            "nextOffset": num(next_offset(&data, offset + items.len() as f64)),
            "hasMore": strict_true(&data, "hasMore"),
            "total": match data.get("total") {
                Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()).map(num).unwrap_or(Value::Null),
                _ => Value::Null,
            },
        });

        lock(&self.playlists).entries.insert(
            cache_key,
            CacheEntry {
                at: self.clock.now_ms(),
                payload: payload.clone(),
            },
        );
        Ok(payload)
    }

    // ── 歌单曲目 ──────────────────────────────────────────────────────────

    /// `handleAppleMusicPlaylistTracks`。
    ///
    /// 注意返回的唯一键是 `tracks`（不是 `songs`）：左栏详情与队列续页读的都是它。
    pub async fn playlist_tracks(
        &self,
        playlist_id: &Value,
        limit: &Value,
        offset: &Value,
    ) -> Result<Value, String> {
        // `String(playlistId || '')`
        let playlist_id = text_or_empty(playlist_id);
        // 空 id / 超长 / 含控制字符（正则只放行 `[A-Za-z0-9._-]`）都拒。
        if playlist_id.is_empty() || playlist_id.len() > 256 || !is_plain_id(&playlist_id) {
            return Ok(json!({
                "provider": "applemusic",
                "configured": self.requester.available(),
                "tracks": [],
                "error": "invalid-playlist",
            }));
        }
        let limit = clamp_with_default(limit, 1.0, 100.0, 25.0);
        let offset = non_negative(offset);

        if !self.requester.available() {
            return Ok(json!({
                "provider": "applemusic",
                "configured": false,
                "tracks": [],
                "error": "APPLE_MUSIC_RUNTIME_UNAVAILABLE",
                "message": "Apple Music 组件尚未就绪。",
            }));
        }

        let args = json!({
            "playlistId": playlist_id,
            "limit": num(limit),
            "offset": num(offset),
        });
        let answer = self
            .requester
            .request(Op::PlaylistTracks, args, None)
            .await?
            .unwrap_or(Value::Null);

        if !ok_flag(&answer) {
            let error =
                truthy_field(&answer, "error").unwrap_or_else(|| "request-failed".to_string());
            let message = if error == "auth-required" {
                "请先在 Apple Music 中登录。"
            } else {
                "Apple Music 歌单加载失败，请稍后再试。"
            };
            return Ok(json!({
                "provider": "applemusic",
                "configured": true,
                "tracks": [],
                "error": error,
                "message": message,
            }));
        }

        let data = data_of(&answer);
        let items = array_field(&data, "items");
        // 歌单里的曲目不再带关键词，`appleMusicQuery` 是空串。
        let tracks: Vec<Value> = items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| map_song(item, index, ""))
            .collect();

        // `playlistTracks` 现在把上游 `meta.total` 带回来（见 `apple_music_page.rs`），
        // 这里转成 `total` / `playlist.trackCount`。前端用 `r.total || r.playlist.trackCount`
        // 补分页总数并把「N 首」写回目录卡片；两个字段都没有时保持 null，前端退回 `tracks.length`。
        // The page op now returns the upstream `meta.total`; expose it as `total` (+ the
        // catalogue's `trackCount`) so the frontend can fill the pager total and the card count.
        let total = safe_integer(data.get("total")).filter(|value| *value >= 0);
        let mut playlist = json!({
            "id": playlist_id,
            "provider": "applemusic",
            "source": "applemusic",
            "type": "applemusic",
        });
        if let Some(total) = total {
            playlist["trackCount"] = json!(total);
        }

        Ok(json!({
            "provider": "applemusic",
            "configured": true,
            "playlist": playlist,
            "tracks": tracks,
            "offset": num(offset),
            "limit": num(limit),
            "total": match total {
                Some(total) => json!(total),
                None => Value::Null,
            },
            "nextOffset": num(next_offset(&data, offset + items.len() as f64)),
            "hasMore": strict_true(&data, "hasMore"),
        }))
    }

    // ── 歌单曲目数 ────────────────────────────────────────────────────────

    /// `handleAppleMusicPlaylistCounts`。
    ///
    /// 严格串行、总预算 2 秒、单个最多 700 ms（见底时保底 400 ms）。读不到就**不写**这个键，
    /// 前端保持「0 首」。requester 抛异常也吞掉 —— 计数是可选的，不能拖垮整页目录。
    pub async fn playlist_counts(&self, ids: &Value) -> Value {
        let wanted: Vec<String> = match ids {
            Value::Array(items) => items
                .iter()
                .map(text_or_empty)
                .filter(|id| is_playlist_id(id))
                .take(COUNT_MAX)
                .collect(),
            _ => Vec::new(),
        };

        if !self.requester.available() || wanted.is_empty() {
            return json!({
                "provider": "applemusic",
                "counts": {},
                "error": if wanted.is_empty() { "" } else { "APPLE_MUSIC_RUNTIME_UNAVAILABLE" },
            });
        }

        let mut counts = Map::new();
        let deadline = self.clock.now_ms() + self.count_budget_ms;
        for id in &wanted {
            // 这两次读时钟的顺序就是 JS 里 `if (Date.now() >= deadline)` 与
            // `deadline - Date.now()` 的顺序，别合并成一次。
            if self.clock.now_ms() >= deadline {
                break;
            }
            let budget =
                count_attempt_budget_with(deadline - self.clock.now_ms(), self.count_attempt_ms);
            let args = json!({ "playlistId": id, "limit": 1, "offset": 0 });
            let answer = self
                .requester
                .request(Op::PlaylistTrackCount, args, Some(budget as u64))
                .await;
            // `answer && answer.ok === true && answer.data ? answer.data.total : null`
            let total = match answer {
                Ok(Some(answer)) if ok_flag(&answer) => {
                    let data = data_of(&answer);
                    if js_truthy(&data) {
                        safe_integer(data.get("total"))
                    } else {
                        None
                    }
                }
                // 超时（`Ok(None)`）与抛异常都当「没读到」。
                _ => None,
            };
            if let Some(total) = total.filter(|value| *value >= 0) {
                counts.insert(id.clone(), json!(total));
            }
        }

        json!({
            "provider": "applemusic",
            "counts": Value::Object(counts),
        })
    }

    // ── 歌词 ──────────────────────────────────────────────────────────────

    /// `handleAppleMusicLyric`。
    ///
    /// 空歌词也回信封（`lyric: ''`），前端据此退回占位文本，不会当成失败去重试。
    /// Apple 的歌词资源只认 catalog id（纯数字），`i.xxx` 必须先换算。
    pub async fn lyric(&self, song_id: &Value) -> Value {
        let id = text_or_empty(song_id)
            .trim_matches(is_js_whitespace)
            .to_string();
        let base = lyric_base(&id);

        if !is_digits(&id) {
            let mut map = base;
            map.insert("error".to_string(), json!("invalid-song-id"));
            map.insert(
                "message".to_string(),
                json!("Apple Music 歌词需要 catalog id。"),
            );
            return Value::Object(map);
        }

        if let Some(cached) = lock(&self.lyrics).read(&id, &self.clock) {
            return cached;
        }

        if !self.requester.available() {
            let mut map = base;
            map.insert("configured".to_string(), json!(false));
            map.insert(
                "error".to_string(),
                json!("APPLE_MUSIC_RUNTIME_UNAVAILABLE"),
            );
            map.insert("message".to_string(), json!("Apple Music 组件尚未就绪。"));
            return Value::Object(map);
        }

        let answer = self
            .requester
            .request(Op::Lyrics, json!({ "songId": id }), None)
            .await;
        let answer = match answer {
            Ok(Some(value)) => value,
            // 这条路径不该超时（没传 budget），真发生了就按「没答案」处理。
            Ok(None) => Value::Null,
            Err(text) => {
                let mut map = base;
                map.insert("configured".to_string(), json!(true));
                map.insert("error".to_string(), json!("request-failed"));
                map.insert("message".to_string(), json!(slice_js(&text, 200)));
                return Value::Object(map);
            }
        };

        // `result && result.ok === true && result.data ? result.data.ttml : ''`
        let data = data_of(&answer);
        let ttml = if ok_flag(&answer) && js_truthy(&data) {
            data.get("ttml").cloned()
        } else {
            None
        };
        // 转换器只吃字符串；非字符串按空串处理（与 JS 的 `typeof === 'string'` 一致）。
        let ttml_text = match &ttml {
            Some(Value::String(text)) => text.as_str(),
            _ => "",
        };
        let converted = convert_apple_music_ttml_to_lyric(ttml_text);

        let Some(converted) = converted else {
            // 纯音乐 / Apple 没上歌词 / 这一版拿不到逐字：都算「没有」，不是错误。
            let error = truthy_field(&answer, "error").unwrap_or_else(|| {
                let truthy_ttml = ttml.as_ref().map(js_truthy).unwrap_or(false);
                if truthy_ttml {
                    "lyric-unusable".to_string()
                } else {
                    "lyrics-unavailable".to_string()
                }
            });
            let payload = json!({
                "provider": "applemusic",
                "id": id,
                "lyric": "",
                "tlyric": "",
                "yrc": "",
                "ytlrc": "",
                "source": "none",
                "configured": true,
                "error": error,
                "message": "Apple Music 没有这首的歌词。",
            });
            // 只有 `lyrics-unavailable` 才缓存：纯音乐反复切歌不必每次都打一趟 Apple。
            if error == "lyrics-unavailable" {
                lock(&self.lyrics).write(&id, payload.clone(), &self.clock);
            }
            return payload;
        };

        let mut map = lyric_base(&id);
        map.insert("configured".to_string(), json!(true));
        map.insert("lyric".to_string(), json!(converted.lyric));
        map.insert("yrc".to_string(), json!(converted.yrc));
        map.insert("source".to_string(), json!("applemusic"));
        map.insert("timing".to_string(), json!(converted.timing));
        map.insert("lineCount".to_string(), json!(converted.line_count));
        map.insert("message".to_string(), json!(""));
        let payload = Value::Object(map);
        lock(&self.lyrics).write(&id, payload.clone(), &self.clock);
        payload
    }
}

// ── 纯映射（公开：桥接层与测试都要单独调） ────────────────────────────────

/// `mapAppleMusicSong`。不可播的条目（艺人、音乐视频、缺 id/name）返回 `None`，
/// 对应 JS 里的 `return null` 再过一层 `filter(Boolean)`。
pub fn map_song(item: &Value, index: usize, query: &str) -> Option<Value> {
    let id = field_text(item, "id", 256);
    let attributes = object_field(item, "attributes");
    let name = field_text(&attributes, "name", 1024);
    if id.is_empty() || name.is_empty() {
        return None;
    }

    let play_params = object_field(&attributes, "playParams");
    let catalog_from_params = field_text(&play_params, "catalogId", 256);
    let catalog_numeric = is_digits(&catalog_from_params);
    // 🔴 `a.` 既是「艺人/非歌曲」的前缀，也是**新版资料库歌曲**的 id 空间。只按前缀拦
    // 会把整个歌单丢空（实测：98 首的歌单变成 0 首）。判据是「带合法 catalogId 的 `a.`」
    // 才算可播，并且 kind 必须是 song。
    let id_playable = is_digits(&id)
        || is_prefixed_id(&id, "i.")
        || (is_prefixed_id(&id, "a.") && catalog_numeric);
    let kind = {
        let raw = match play_params.get("kind") {
            Some(value) if js_truthy(value) => js_string(value),
            _ => String::new(),
        };
        raw.to_lowercase()
    };
    if !id_playable || (!kind.is_empty() && kind != "song") {
        return None;
    }

    // `Number.isFinite` 不转类型：字符串 `"230000"` 会落到 0。
    let duration_ms = match attributes.get("durationInMillis") {
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .map(|value| value.max(0.0))
            .unwrap_or(0.0),
        _ => 0.0,
    };
    let albums = array_field(&attributes, "catalogAlbums");
    let artists = array_field(&attributes, "catalogArtists");
    // `albums[0] || {}`
    let album = albums
        .first()
        .filter(|entry| js_truthy(entry))
        .cloned()
        .unwrap_or_else(|| json!({}));

    let artist_name = field_text(&attributes, "artistName", 1024);
    let artist = if !artist_name.is_empty() {
        artist_name.clone()
    } else {
        // 这里的上限是 512，而下面 artists 数组里是 1024 —— JS 两处不同，照抄。
        artists
            .iter()
            .map(|entry| field_text(entry, "name", 512))
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
            .join(" / ")
    };

    // `(artists.length ? artists : (artist ? [{name: artist}] : []))`
    // 注意：artists 非空但每项都没名字时，filter 之后是空数组，**不会**回退到 artist。
    let source_artists: Vec<Value> = if !artists.is_empty() {
        artists.clone()
    } else if !artist.is_empty() {
        vec![json!({ "name": artist })]
    } else {
        Vec::new()
    };
    let mapped_artists: Vec<Value> = source_artists
        .iter()
        .map(|entry| {
            json!({
                "id": field_text(entry, "id", 256),
                "name": field_text(entry, "name", 1024),
            })
        })
        .filter(|entry| js_truthy(&entry["name"]))
        .collect();

    // catalogId 只认数字；资料库条目退回自己的 `i.` id，交给渲染端 resolveSong 换算。
    // 带 catalogId 的 `a.` 资料库歌曲直接用那个数字。
    let catalog_id = if catalog_numeric {
        catalog_from_params
    } else if is_digits(&id) || id.starts_with("i.") {
        id.clone()
    } else {
        // 走不到：能活到这里的 `a.` 一定 catalogNumeric。
        String::new()
    };

    // `a.artwork && a.artwork.url`
    let artwork_url = match attributes.get("artwork") {
        Some(artwork) if js_truthy(artwork) => artwork.get("url"),
        _ => None,
    };
    let cover = match artwork_url {
        Some(Value::String(url)) => apple_music_artwork(url),
        _ => String::new(),
    };

    // 键序就是 JS 字面量的顺序，序列化后逐键对齐。
    let mut map = Map::new();
    map.insert("provider".to_string(), json!("applemusic"));
    map.insert("source".to_string(), json!("applemusic"));
    map.insert("type".to_string(), json!("applemusic"));
    map.insert("id".to_string(), json!(id));
    map.insert("providerSongId".to_string(), json!(id));
    map.insert("appleMusicId".to_string(), json!(id));
    map.insert("catalogId".to_string(), json!(catalog_id));
    map.insert("name".to_string(), json!(name));
    map.insert("artist".to_string(), json!(artist));
    map.insert("artists".to_string(), Value::Array(mapped_artists));
    map.insert(
        "album".to_string(),
        json!(field_text(&attributes, "albumName", 1024)),
    );
    map.insert("albumId".to_string(), json!(field_text(&album, "id", 256)));
    map.insert("cover".to_string(), json!(cover));
    map.insert("duration".to_string(), num(js_round(duration_ms / 1000.0)));
    map.insert("durationMs".to_string(), num(duration_ms));
    map.insert(
        "isrc".to_string(),
        json!(field_text(&attributes, "isrc", 64)),
    );
    map.insert("fee".to_string(), json!(0));
    // 没有直链：播放者是 companion 的 WebView，播放层必须看 externalPlayback 分支，
    // 不能把这个对象喂给 <audio>。
    map.insert("playable".to_string(), json!(true));
    map.insert("externalPlayback".to_string(), json!(true));
    map.insert("playbackMode".to_string(), json!("external"));
    map.insert("companionOperation".to_string(), json!("playSong"));
    map.insert("appleMusicIndex".to_string(), json!(index));
    map.insert("appleMusicQuery".to_string(), json!(query));
    Some(Value::Object(map))
}

/// `mapAppleMusicPlaylist`。
pub fn map_playlist(item: &Value, index: usize) -> Option<Value> {
    let id = field_text(item, "id", 256);
    let attributes = object_field(item, "attributes");
    let name = field_text(&attributes, "name", 1024);
    if id.is_empty() || name.is_empty() {
        return None;
    }
    // `Number.isSafeInteger(a.trackCount) && a.trackCount >= 0`
    let track_count = safe_integer(attributes.get("trackCount"))
        .filter(|value| *value >= 0)
        .unwrap_or(0);

    let mut map = Map::new();
    map.insert("id".to_string(), json!(id));
    map.insert("provider".to_string(), json!("applemusic"));
    map.insert("source".to_string(), json!("applemusic"));
    map.insert("type".to_string(), json!("applemusic"));
    map.insert("name".to_string(), json!(name));
    // 卡片只有一行副标题，创建者截到 256。
    map.insert(
        "creator".to_string(),
        json!(field_text(&attributes, "artistName", 256)),
    );
    let artwork_url = match attributes.get("artwork") {
        Some(artwork) if js_truthy(artwork) => artwork.get("url"),
        _ => None,
    };
    map.insert(
        "cover".to_string(),
        json!(match artwork_url {
            Some(Value::String(url)) => apple_music_artwork(url),
            _ => String::new(),
        }),
    );
    map.insert("trackCount".to_string(), json!(track_count));
    // `=== true` 不是 truthy：`canEdit: 1` 不算。
    map.insert(
        "canEdit".to_string(),
        json!(matches!(attributes.get("canEdit"), Some(Value::Bool(true)))),
    );
    map.insert(
        "isFavoritePlaylist".to_string(),
        json!(matches!(
            attributes.get("isFavoritePlaylist"),
            Some(Value::Bool(true))
        )),
    );
    map.insert("externalPlayback".to_string(), json!(true));
    map.insert("appleMusicIndex".to_string(), json!(index));
    Some(Value::Object(map))
}

/// `dedupeAppleMusicSongs`：按 `id|name(小写)|artist(小写)` 去重，保留先出现的。
pub fn dedupe_songs(songs: Vec<Value>) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for song in songs {
        if !js_truthy(&song) {
            continue;
        }
        let name = song.get("name").cloned().unwrap_or(Value::Null);
        if !js_truthy(&name) {
            continue;
        }
        let key = format!(
            "{}|{}|{}",
            js_string(song.get("id").unwrap_or(&Value::Null)),
            js_string(&name).to_lowercase(),
            js_string(song.get("artist").unwrap_or(&Value::Null)).to_lowercase(),
        );
        if !seen.insert(key) {
            continue;
        }
        out.push(song);
    }
    out
}

/// `appleMusicArtwork`：把 MusicKit 的 `.../{w}x{h}bb.jpg` 模板填成 600。
pub fn apple_music_artwork(url: &str) -> String {
    let text = slice_js(url, 2048);
    if text.is_empty() {
        return String::new();
    }
    text.replace("{w}x{h}", "600x600")
        .replace("{w}", "600")
        .replace("{h}", "600")
}

/// 单次曲目数请求的超时预算：`Math.max(400, Math.min(700, remaining))`。
///
/// `clamp(400, 700)` 与「先 min 再 max」在 `400 <= 700` 时完全等价，这里用前者。
/// 公开是为了单测 —— 这个下限在回放里观测不到（budget 不经过 requester）。
pub fn count_attempt_budget(remaining_ms: i64) -> i64 {
    count_attempt_budget_with(remaining_ms, COUNT_ATTEMPT_MS)
}

/// 同上，但尝试上限可配（生产装配把上限放宽到和 Tauri 链路相称的值）。
pub fn count_attempt_budget_with(remaining_ms: i64, attempt_ms: i64) -> i64 {
    remaining_ms.clamp(
        COUNT_ATTEMPT_FLOOR_MS,
        attempt_ms.max(COUNT_ATTEMPT_FLOOR_MS),
    )
}

// ── 内部工具 ──────────────────────────────────────────────────────────────

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // 缓存不该因为某次 panic 就永久不可用。
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// JS 的 `String(v || '')`：falsy 当空串，其余走 `String()`。
fn text_or_empty(value: &Value) -> String {
    if js_truthy(value) {
        js_string(value)
    } else {
        String::new()
    }
}

/// `typeof v === 'string' ? v.slice(0, limit) : ''`。
fn field_text(value: &Value, key: &str, limit: usize) -> String {
    if !js_truthy(value) {
        return String::new();
    }
    match value.get(key) {
        Some(Value::String(text)) => slice_js(text, limit),
        _ => String::new(),
    }
}

/// `(v && v[key]) || {}`。
fn object_field(value: &Value, key: &str) -> Value {
    if !js_truthy(value) {
        return json!({});
    }
    match value.get(key) {
        Some(inner) if js_truthy(inner) => inner.clone(),
        _ => json!({}),
    }
}

/// `(v && v[key]) || ''` 的字符串版：falsy 字段给 `None`。
fn truthy_field(value: &Value, key: &str) -> Option<String> {
    if !js_truthy(value) {
        return None;
    }
    match value.get(key) {
        Some(inner) if js_truthy(inner) => Some(js_string(inner)),
        _ => None,
    }
}

/// `v.ok === true`。非对象一律 false（属性访问得到 undefined）。
fn ok_flag(value: &Value) -> bool {
    matches!(value, Value::Object(map) if map.get("ok") == Some(&Value::Bool(true)))
}

/// `(v && v.data) || {}`。
fn data_of(value: &Value) -> Value {
    object_field(value, "data")
}

/// `Array.isArray(v[key]) ? v[key] : []`。
fn array_field(value: &Value, key: &str) -> Vec<Value> {
    match value.get(key) {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

/// `v[key] === true`。
fn strict_true(value: &Value, key: &str) -> bool {
    matches!(value.get(key), Some(Value::Bool(true)))
}

/// `Number.isFinite(v[key]) ? v[key] : fallback`。
fn next_offset(data: &Value, fallback: f64) -> f64 {
    match data.get("nextOffset") {
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .unwrap_or(fallback),
        _ => fallback,
    }
}

/// `Number.isSafeInteger(v)`。
fn safe_integer(value: Option<&Value>) -> Option<i64> {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64()?,
        _ => return None,
    };
    if !number.is_finite() || number.fract() != 0.0 {
        return None;
    }
    if number.abs() > 9_007_199_254_740_991.0 {
        return None;
    }
    Some(number as i64)
}

/// `Math.max(lo, Math.min(hi, Number(v) || fallback))`。
fn clamp_with_default(value: &Value, lo: f64, hi: f64, fallback: f64) -> f64 {
    let number = js_number(value);
    let number = if number == 0.0 || number.is_nan() {
        fallback
    } else {
        number
    };
    number.min(hi).max(lo)
}

/// `Math.max(0, Number(v) || 0)`。
fn non_negative(value: &Value) -> f64 {
    let number = js_number(value);
    let number = if number == 0.0 || number.is_nan() {
        0.0
    } else {
        number
    };
    number.max(0.0)
}

/// 歌词信封的公共部分，键序：provider / id / lyric / tlyric / yrc / ytlrc / source。
fn lyric_base(id: &str) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("provider".to_string(), json!("applemusic"));
    map.insert("id".to_string(), json!(id));
    map.insert("lyric".to_string(), json!(""));
    map.insert("tlyric".to_string(), json!(""));
    map.insert("yrc".to_string(), json!(""));
    map.insert("ytlrc".to_string(), json!(""));
    map.insert("source".to_string(), json!("none"));
    map
}

/// `str.slice(0, max)` 按 UTF-16 码元。见模块头部第 7 条。
fn slice_js(text: &str, max: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for ch in text.chars() {
        let width = ch.len_utf16();
        if units + width > max {
            break;
        }
        units += width;
        out.push(ch);
    }
    out
}

/// `/^\d{1,40}$/`
fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.len() <= 40 && text.bytes().all(|b| b.is_ascii_digit())
}

/// `/^[A-Za-z0-9._-]+$/`（长度另判）。
fn is_plain_id(text: &str) -> bool {
    text.bytes().all(is_id_byte)
}

/// `/^p\.[A-Za-z0-9._-]{1,198}$/`
fn is_playlist_id(text: &str) -> bool {
    is_prefixed_id(text, "p.")
}

/// `/^(i|a)\.[A-Za-z0-9._-]{1,198}$/`
fn is_prefixed_id(text: &str, prefix: &str) -> bool {
    match text.strip_prefix(prefix) {
        Some(rest) => !rest.is_empty() && rest.len() <= 198 && rest.bytes().all(is_id_byte),
        None => false,
    }
}

fn is_id_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'_' || byte == b'-'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_floors_at_400_even_when_the_deadline_is_gone() {
        assert_eq!(count_attempt_budget(2000), 700);
        assert_eq!(count_attempt_budget(700), 700);
        assert_eq!(count_attempt_budget(699), 699);
        assert_eq!(count_attempt_budget(500), 500);
        // 预算见底时仍然给 400 —— 这一条会超出总预算，但 JS 就是这么写的。
        assert_eq!(count_attempt_budget(100), 400);
        assert_eq!(count_attempt_budget(0), 400);
        assert_eq!(count_attempt_budget(-50), 400);
    }

    #[test]
    fn budget_ceiling_is_configurable_for_the_tauri_path() {
        // 生产装配：单次上限 1500 ms、下限仍然是 400 ms。
        assert_eq!(count_attempt_budget_with(3500, 1500), 1500);
        assert_eq!(count_attempt_budget_with(1200, 1500), 1200);
        assert_eq!(count_attempt_budget_with(100, 1500), 400);
        // 上限比下限还小时退回下限，不会产出倒挂的区间。
        assert_eq!(count_attempt_budget_with(1000, 0), 400);
    }

    #[test]
    fn slice_js_counts_utf16_units_not_chars() {
        // 汉字一个码元。
        assert_eq!(slice_js("周杰伦的歌", 3), "周杰伦");
        // emoji 两个码元，正好压在边界上时整只保留。
        assert_eq!(slice_js("a😀b", 2), "a");
        assert_eq!(slice_js("a😀b", 3), "a😀");
        assert_eq!(slice_js("abc", 0), "");
        assert_eq!(slice_js("abc", 99), "abc");
    }

    #[test]
    fn id_predicates_match_the_js_regexes() {
        assert!(is_digits("6825256856"));
        assert!(!is_digits("a.6825256856"));
        assert!(!is_digits(""));
        assert!(!is_digits(&"1".repeat(41)));

        assert!(is_prefixed_id("i.abc_DEF-1.2", "i."));
        assert!(!is_prefixed_id("i.", "i."));
        assert!(!is_prefixed_id("i.a b", "i."));
        assert!(!is_prefixed_id(&format!("i.{}", "a".repeat(199)), "i."));

        assert!(is_playlist_id("p.abc123"));
        assert!(!is_playlist_id("i.abc123"));
        assert!(!is_playlist_id("p."));
    }

    #[test]
    fn artwork_fills_the_musickit_template_in_order() {
        assert_eq!(
            apple_music_artwork("https://x/{w}x{h}bb.jpg"),
            "https://x/600x600bb.jpg"
        );
        // 只有 `{w}` 时第二步替换，`{h}` 那条不会误伤已经写好的 600。
        assert_eq!(
            apple_music_artwork("https://x/{w}bb.jpg"),
            "https://x/600bb.jpg"
        );
        assert_eq!(apple_music_artwork(""), "");
    }

    #[test]
    fn song_mapping_rejects_unplayable_ids_but_keeps_library_songs() {
        let song = json!({
            "id": "a.6825256856",
            "attributes": {
                "name": "曲名",
                "playParams": { "kind": "song", "catalogId": "6825256856" }
            }
        });
        let mapped = map_song(&song, 3, "关键词").expect("带 catalogId 的 a. 是可播的");
        assert_eq!(mapped["catalogId"], json!("6825256856"));
        assert_eq!(mapped["appleMusicIndex"], json!(3));
        assert_eq!(mapped["appleMusicQuery"], json!("关键词"));

        // 同样的 `a.` 但没有 catalogId：不可播。
        let artist = json!({
            "id": "a.6824409350",
            "attributes": { "name": "某艺人", "playParams": { "kind": "song" } }
        });
        assert!(map_song(&artist, 0, "").is_none());

        // kind 不是 song 一律拒。
        let video = json!({
            "id": "1234",
            "attributes": { "name": "MV", "playParams": { "kind": "musicVideo" } }
        });
        assert!(map_song(&video, 0, "").is_none());

        // kind 缺失 / 空串放行。
        let no_kind = json!({ "id": "1234", "attributes": { "name": "曲名" } });
        assert!(map_song(&no_kind, 0, "").is_some());
    }

    #[test]
    fn duration_only_accepts_json_numbers() {
        let numeric = json!({
            "id": "1",
            "attributes": { "name": "x", "durationInMillis": 230_500 }
        });
        assert_eq!(map_song(&numeric, 0, "").unwrap()["duration"], json!(231));
        assert_eq!(
            map_song(&numeric, 0, "").unwrap()["durationMs"],
            json!(230_500)
        );

        // 字符串不认：`Number.isFinite("230000")` 是 false。
        let textual = json!({
            "id": "1",
            "attributes": { "name": "x", "durationInMillis": "230000" }
        });
        assert_eq!(map_song(&textual, 0, "").unwrap()["durationMs"], json!(0));

        // 负数被 max(0) 拉平。
        let negative = json!({
            "id": "1",
            "attributes": { "name": "x", "durationInMillis": -5 }
        });
        assert_eq!(map_song(&negative, 0, "").unwrap()["durationMs"], json!(0));
    }

    #[test]
    fn artists_fall_back_to_the_joined_names_only_when_the_array_is_absent() {
        // 数组为空 → 用 artistName。
        let single = json!({
            "id": "1",
            "attributes": { "name": "x", "artistName": "A / B" }
        });
        let mapped = map_song(&single, 0, "").unwrap();
        assert_eq!(mapped["artists"], json!([{ "id": "", "name": "A / B" }]));

        // 数组非空但全都没名字 → 结果为空数组，**不**回退到 artistName。
        let nameless = json!({
            "id": "1",
            "attributes": {
                "name": "x",
                "artistName": "A",
                "catalogArtists": [{ "id": "7" }]
            }
        });
        let mapped = map_song(&nameless, 0, "").unwrap();
        assert_eq!(mapped["artist"], json!("A"));
        assert_eq!(mapped["artists"], json!([]));
    }

    #[test]
    fn playlist_flags_are_strict_booleans() {
        let playlist = json!({
            "id": "p.1",
            "attributes": { "name": "歌单", "canEdit": 1, "isFavoritePlaylist": true, "trackCount": 12 }
        });
        let mapped = map_playlist(&playlist, 5).unwrap();
        assert_eq!(mapped["canEdit"], json!(false), "`1 === true` 不成立");
        assert_eq!(mapped["isFavoritePlaylist"], json!(true));
        assert_eq!(mapped["trackCount"], json!(12));
        assert_eq!(mapped["appleMusicIndex"], json!(5));

        // trackCount 是字符串时落到 0。
        let textual = json!({
            "id": "p.1",
            "attributes": { "name": "歌单", "trackCount": "12" }
        });
        assert_eq!(map_playlist(&textual, 0).unwrap()["trackCount"], json!(0));
    }

    #[test]
    fn dedupe_ignores_id_repeats_with_the_same_name_and_artist() {
        let songs = vec![
            json!({ "id": "1", "name": "Song", "artist": "A" }),
            json!({ "id": "1", "name": "song", "artist": "a" }),
            json!({ "id": "1", "name": "song", "artist": "B" }),
            json!({ "id": "2", "name": "" }),
            Value::Null,
        ];
        let out = dedupe_songs(songs);
        assert_eq!(out.len(), 2, "只该剩下 1|song|a 与 1|song|b");
    }

    #[test]
    fn clamps_follow_the_js_or_default_order() {
        assert_eq!(clamp_with_default(&json!(null), 1.0, 20.0, 8.0), 8.0);
        assert_eq!(clamp_with_default(&json!(0), 1.0, 20.0, 8.0), 8.0);
        assert_eq!(clamp_with_default(&json!("abc"), 1.0, 20.0, 8.0), 8.0);
        assert_eq!(clamp_with_default(&json!(-3), 1.0, 20.0, 8.0), 1.0);
        assert_eq!(clamp_with_default(&json!(100), 1.0, 20.0, 8.0), 20.0);
        // 小数原样留着，`slice` 的时候才截断。
        assert_eq!(clamp_with_default(&json!(8.7), 1.0, 20.0, 8.0), 8.7);
        assert_eq!(clamp_with_default(&json!("12"), 1.0, 20.0, 8.0), 12.0);

        assert_eq!(non_negative(&json!(null)), 0.0);
        assert_eq!(non_negative(&json!(-5)), 0.0);
        assert_eq!(non_negative(&json!(7.5)), 7.5);
    }
}
