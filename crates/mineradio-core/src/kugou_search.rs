//! `/api/kugou/search`（酷狗搜索）的编排。
//!
//! 与 QQ 那一刀相比这条简单得多：**一趟上游**（`songsearch.kugou.com/song_search_v2`），
//! 没有并发、没有签名的键序要求 —— 只有一条分页对齐的怪逻辑和一层按身份分的缓存。
//!
//! ## 两处容易写错的地方
//!
//! 1. **分页是按 `offset % limit` 对齐的**：`kugouSearch` 只能按整页取（`page =
//!    floor(offset/pageSize)+1`），所以 `handleKugouSearch` 先回退到页边界取一页，
//!    丢掉前 `skip` 条；**只有这一页装满**才再取下一页补齐。页面不满时直接
//!    `slice(skip)`，不补 —— 翻到末尾时不会多打一次上游。
//! 2. **缓存键里有身份**：`vip|<sha256(userid\ntoken\nmid\ndfid)>:关键词小写:limit:offset`。
//!    换账号或者换设备 id 就换命名空间，不会把别人的结果喂给你。TTL 2 分钟 / 120 条。
//!
//! 录制见 `scripts/record-kugou-search.js`（18 条），回放见
//! `tests/kugou_search_recorded.rs`。
//!
//! ## 与 JS 的两处有意偏差
//!
//! - **in-flight 合流没搬**。JS 的 `createKugouTtlCache.wrap` 会把同一 key 的并发请求
//!   合成一次 Promise；这里只做「结果缓存」。并发同关键词会各打一次上游（结果相同）。
//! - **JSON 解析失败的文案**。JS 的 `JSON.parse` 抛 V8 的 `SyntaxError`（`Unexpected
//!   token < in JSON at position 0`），逐字复刻不了；实现与录制器统一成
//!   `Invalid JSON from <url>`（与 QQ 那一刀同一约定）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use crate::js::{js_number, js_string, js_truthy};
use crate::kugou_credentials::{build_request_cookie, extract_auth, KugouAuth};
use crate::kugou_login::{KUGOU_H5_UA, KUGOU_REFERER};
use crate::kugou_mapping::map_search_item;
use crate::kugou_membership::vip_cache_key;

/// `KUGOU_SEARCH_URL`。
pub const SEARCH_URL: &str = "https://songsearch.kugou.com/song_search_v2";
/// `KUGOU_WEB_APPID`。
pub const WEB_APPID: u64 = 1014;
/// 搜索结果缓存的容量（`createKugouTtlCache(120, …)`）。
pub const CACHE_MAX_ENTRIES: usize = 120;
/// 搜索结果缓存的 TTL（2 分钟）。
pub const CACHE_TTL_MS: f64 = 120_000.0;
/// 上游返回 `status !== 1` / 形状不对时的文案（路由 500 的 `error`）。
pub const UNAVAILABLE_MESSAGE: &str = "酷狗搜索服务暂时不可用，请稍后重试";

/// 出网原语：**只发请求、只回文本**。
///
/// 解析留给编排层 —— 这条上游的 `requestJson` 是严格 `JSON.parse`（不剥 JSONP），
/// 解析失败的文案也归编排层，实现只负责把 HTTP 状态码翻成 `HTTP <status>`。
#[allow(async_fn_in_trait)]
pub trait KugouSearchIo {
    /// `requestText(url, { headers })`：GET 文本。
    async fn get_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
    ) -> Result<String, String>;
}

// ---------------------------------------------------------------- 缓存

#[derive(Debug)]
struct CacheEntry {
    at: f64,
    /// 插入序号：`at` 相同时按「先写入者先被淘汰」，复刻原 Vec 线性 `min_by` 的稳定语义。
    seq: u64,
    /// 命中时只克隆 `Arc`；`Vec<Value>` 的深拷贝在锁外进行。
    value: Arc<Vec<Value>>,
}

/// 单锁保护的缓存内容：条目表 + 插入序号计数器。
#[derive(Debug, Default)]
struct CacheInner {
    entries: HashMap<String, CacheEntry>,
    next_seq: u64,
}

/// `kugouSearchCache`：结果缓存，2 分钟 / 120 条，按「身份 + 关键词 + 分页」分键。
///
/// 淘汰规则照 JS：写入后若 `size > 120`，删掉 `at` 最老的一条（不是 LRU，是「最老」）。
#[derive(Debug, Default)]
pub struct KugouSearchCache {
    inner: Mutex<CacheInner>,
}

impl KugouSearchCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// 命中返回 `Some`（`now - at > ttl` 才算过期 —— JS 是严格大于）。
    pub fn read(&self, key: &str, now_ms: f64) -> Option<Vec<Value>> {
        let value = {
            let guard = self.inner.lock().ok()?;
            let hit = guard.entries.get(key)?;
            if now_ms - hit.at > CACHE_TTL_MS {
                return None;
            }
            Arc::clone(&hit.value)
        };
        Some((*value).clone())
    }

    pub fn write(&self, key: &str, value: &[Value], now_ms: f64) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let value = Arc::new(value.to_vec());
        // `Map.set` 是**替换**同一个键，不是追加；替换不改变它原来的插入位置。
        if let Some(entry) = guard.entries.get_mut(key) {
            entry.at = now_ms;
            entry.value = value;
            return;
        }
        let seq = guard.next_seq;
        guard.next_seq = seq.wrapping_add(1);
        guard.entries.insert(
            key.to_string(),
            CacheEntry {
                at: now_ms,
                seq,
                value,
            },
        );
        if guard.entries.len() > CACHE_MAX_ENTRIES {
            // 淘汰「`at` 最老」的一条；`at` 相等时淘汰最先写入的（原 Vec 的稳定 `min_by`）。
            let oldest = guard
                .entries
                .iter()
                .min_by(|a, b| {
                    a.1.at
                        .total_cmp(&b.1.at)
                        .then_with(|| a.1.seq.cmp(&b.1.seq))
                })
                .map(|(key, _)| key.clone());
            if let Some(key) = oldest {
                guard.entries.remove(&key);
            }
        }
    }

    /// `kugouSearchCache.clear()`（`clearKugouSessionCaches()` 的一部分）。
    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.entries.clear();
            guard.next_seq = 0;
        }
    }
}

// ---------------------------------------------------------------- 拼装

/// `handleKugouSearch` 的缓存键：`kugouVipCacheKey(auth) + ':' + 小写关键词 + ':' + lim + ':' + start`。
pub fn cache_key(auth: &KugouAuth, keywords: &str, limit: usize, start: i64) -> String {
    format!(
        "{}:{}:{}:{}",
        vip_cache_key(auth),
        keywords.to_lowercase(),
        limit,
        start
    )
}

/// `kugouSearch` 的请求头：`{ ...KUGOU_HEADERS, Cookie: buildKugouRequestCookie(cookie) }`。
///
/// Cookie 头**永远存在**（空 cookie 也会拼出 `kg_mid=…; kg_dfid=-`）。
fn search_headers(cookie: &Value) -> Vec<(&'static str, String)> {
    vec![
        ("Referer", KUGOU_REFERER.to_string()),
        ("User-Agent", KUGOU_H5_UA.to_string()),
        ("Cookie", build_request_cookie(cookie)),
    ]
}

/// `kugouSearch` 的 URL：参数顺序即契约（与 `URLSearchParams.set` 的调用顺序一致）。
pub fn search_url(keywords: &str, page_size: usize, offset: i64, auth: &KugouAuth) -> String {
    let page = offset.div_euclid(page_size as i64) + 1;
    let params: [(&str, String); 14] = [
        ("keyword", keywords.to_string()),
        ("page", page.to_string()),
        ("pagesize", page_size.to_string()),
        (
            "userid",
            if auth.userid.is_empty() {
                "-1".to_string()
            } else {
                auth.userid.clone()
            },
        ),
        ("clientver", "2000".to_string()),
        ("platform", "WebFilter".to_string()),
        ("tag", "em".to_string()),
        ("filter", "2".to_string()),
        ("iscorrection", "1".to_string()),
        ("privilege_filter", "0".to_string()),
        ("filter_ver", "2".to_string()),
        ("appid", WEB_APPID.to_string()),
        ("token", auth.token.clone()),
        ("mid", auth.mid.clone()),
    ];
    let mut url = match url::Url::parse(SEARCH_URL) {
        Ok(url) => url,
        // 常量写死在这里，解析失败只可能是 crate 出问题 —— 拼个空串比 panic 好。
        Err(_) => return SEARCH_URL.to_string(),
    };
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in &params {
            pairs.append_pair(key, value);
        }
    }
    url.to_string()
}

// ---------------------------------------------------------------- 编排

/// `kugouSearch`：取**一整页**并映射。
///
/// `Err` 对应 JS 的 throw：
/// - `HTTP <status>`（`requestText` 在 `statusCode >= 400` 时抛）
/// - `Invalid JSON from <url>`（`JSON.parse` 失败，见模块头部说明）
/// - [`UNAVAILABLE_MESSAGE`]（`status !== 1` / `data` 缺失 / `lists` 不是数组）
pub async fn search_page<I: KugouSearchIo>(
    io: &I,
    keywords: &str,
    limit: usize,
    cookie: &Value,
    offset: f64,
) -> Result<Vec<Value>, String> {
    let auth = extract_auth(cookie);
    let page_size = limit.clamp(1, 20);
    let start = if js_truthy(&Value::from(offset)) {
        offset.max(0.0)
    } else {
        0.0
    };
    let url = search_url(keywords, page_size, start as i64, &auth);
    let text = io.get_text(&url, &search_headers(cookie)).await?;
    let json: Value =
        serde_json::from_str(&text).map_err(|_| format!("Invalid JSON from {url}"))?;

    // `Number(json.status) !== 1 || !json.data || !Array.isArray(json.data.lists)`
    let ok = js_number(&json.get("status").cloned().unwrap_or(Value::Null)) == 1.0
        && json.get("data").is_some_and(js_truthy)
        && json
            .get("data")
            .and_then(|data| data.get("lists"))
            .is_some_and(Value::is_array);
    if !ok {
        return Err(UNAVAILABLE_MESSAGE.to_string());
    }

    let lists = json
        .get("data")
        .and_then(|data| data.get("lists"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(lists
        .iter()
        .map(map_search_item)
        .filter(|song| {
            // `s.name && (s.hash || s.id)`
            let has_name = song.get("name").is_some_and(js_truthy);
            let has_key =
                song.get("hash").is_some_and(js_truthy) || song.get("id").is_some_and(js_truthy);
            has_name && has_key
        })
        .collect())
}

/// `handleKugouSearch(keywords, limit, cookie, offset)`。
///
/// 分页对齐的怪逻辑在注释里展开：上游只能整页取，所以先回退到页边界，再按需补一页。
pub async fn handle_kugou_search<I: KugouSearchIo>(
    io: &I,
    keywords: &Value,
    limit: &Value,
    cookie: &Value,
    offset: &Value,
    cache: &KugouSearchCache,
    now_ms: f64,
) -> Result<Vec<Value>, String> {
    let kw = js_string(keywords).trim().to_string();
    // `Math.max(1, Math.min(Math.floor(Number(limit) || 10), 20))`
    let raw_limit = js_number(limit);
    let hinted = if raw_limit == 0.0 { 10.0 } else { raw_limit };
    let lim = (hinted.floor().clamp(1.0, 20.0)) as usize;
    let raw_offset = js_number(offset);
    let hinted_offset = if raw_offset == 0.0 { 0.0 } else { raw_offset };
    let start = hinted_offset.floor().max(0.0) as i64;
    if kw.is_empty() {
        return Ok(Vec::new());
    }

    let key = cache_key(&extract_auth(cookie), &kw, lim, start);
    if let Some(hit) = cache.read(&key, now_ms) {
        return Ok(hit);
    }

    // 🔴 `skip = start % lim`：上游只认整页，所以先回退到页边界取一页，丢掉前 `skip` 条。
    let skip = (start % lim as i64) as usize;
    let first = search_page(io, &kw, lim, cookie, (start - skip as i64) as f64).await?;
    // 一页没装满就没有下一页了 —— 此时只 `slice(skip)`，不再多打一次上游。
    let songs = if skip == 0 || first.len() < lim {
        first.into_iter().skip(skip).collect::<Vec<_>>()
    } else {
        let next = search_page(
            io,
            &kw,
            lim,
            cookie,
            (start - skip as i64 + lim as i64) as f64,
        )
        .await?;
        let mut merged = first;
        merged.extend(next);
        merged.into_iter().skip(skip).take(lim).collect::<Vec<_>>()
    };
    cache.write(&key, &songs, now_ms);
    Ok(songs)
}

/// 给路由用的空壳：没有 TLS 后端时的响应体形状。
pub fn unavailable_body() -> Value {
    let mut out = Map::new();
    out.insert("provider".to_string(), Value::String("kugou".to_string()));
    out.insert(
        "error".to_string(),
        Value::String(UNAVAILABLE_MESSAGE.to_string()),
    );
    out.insert("songs".to_string(), Value::Array(Vec::new()));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 只回一段固定文本、并记下每次请求的桩。
    struct StubIo {
        answers: std::sync::Mutex<Vec<String>>,
        calls: std::sync::Mutex<Vec<String>>,
    }

    impl StubIo {
        fn new(answers: Vec<&str>) -> Self {
            Self {
                answers: std::sync::Mutex::new(answers.into_iter().map(str::to_string).collect()),
                calls: std::sync::Mutex::new(Vec::new()),
            }
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl KugouSearchIo for StubIo {
        async fn get_text(
            &self,
            url: &str,
            _headers: &[(&'static str, String)],
        ) -> Result<String, String> {
            self.calls.lock().unwrap().push(url.to_string());
            let mut answers = self.answers.lock().unwrap();
            if answers.is_empty() {
                return Err("HTTP 500".to_string());
            }
            Ok(answers.remove(0))
        }
    }

    fn page(hashes: &[&str]) -> String {
        let lists: Vec<Value> = hashes
            .iter()
            .map(|hash| json!({ "FileHash": hash, "SongName": format!("歌 {hash}") }))
            .collect();
        json!({ "status": 1, "data": { "lists": lists } }).to_string()
    }

    #[tokio::test]
    async fn empty_keywords_do_not_reach_the_network() {
        let io = StubIo::new(vec![]);
        let cache = KugouSearchCache::new();
        let songs = handle_kugou_search(
            &io,
            &json!("  "),
            &json!(12),
            &json!(""),
            &json!(0),
            &cache,
            0.0,
        )
        .await
        .expect("不该抛");
        assert!(songs.is_empty());
        assert!(io.calls().is_empty());
    }

    #[tokio::test]
    async fn the_same_key_hits_the_cache_and_does_not_go_out_again() {
        let io = StubIo::new(vec![&page(&["A"])]);
        let cache = KugouSearchCache::new();
        let keywords = json!("缓存");
        let limit = json!(3);
        let cookie = json!("kg_mid=x");
        let offset = json!(0);
        let first = handle_kugou_search(&io, &keywords, &limit, &cookie, &offset, &cache, 0.0)
            .await
            .expect("第一次");
        let second = handle_kugou_search(&io, &keywords, &limit, &cookie, &offset, &cache, 1_000.0)
            .await
            .expect("第二次");
        assert_eq!(first, second);
        assert_eq!(io.calls().len(), 1, "同一 key 只该出网一次");
        // TTL 到了才重新出网（JS 是 `now - at > ttl`，严格大于）。
        let third = handle_kugou_search(
            &io,
            &keywords,
            &limit,
            &cookie,
            &offset,
            &cache,
            CACHE_TTL_MS + 1.0,
        )
        .await;
        assert!(third.is_err(), "TTL 过了要重新打上游（桩里只有一份答案）");
    }

    #[tokio::test]
    async fn a_full_first_page_pulls_a_second_one_and_slices_the_alignment() {
        let io = StubIo::new(vec![&page(&["0", "1", "2", "3", "4"]), &page(&["5", "6"])]);
        let cache = KugouSearchCache::new();
        // offset 2 / limit 5 → skip 2，第一页满 → 取第二页，拼起来取 [2..7]
        let songs = handle_kugou_search(
            &io,
            &json!("x"),
            &json!(5),
            &json!(""),
            &json!(2),
            &cache,
            0.0,
        )
        .await
        .expect("不该抛");
        let names: Vec<String> = songs.iter().map(|song| js_string(&song["hash"])).collect();
        assert_eq!(names, ["2", "3", "4", "5", "6"]);
        let calls = io.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].contains("page=1&pagesize=5"), "{}", calls[0]);
        assert!(calls[1].contains("page=2&pagesize=5"), "{}", calls[1]);
    }

    #[tokio::test]
    async fn a_short_first_page_is_not_padded_by_a_second_request() {
        let io = StubIo::new(vec![&page(&["0", "1"])]);
        let cache = KugouSearchCache::new();
        let songs = handle_kugou_search(
            &io,
            &json!("x"),
            &json!(5),
            &json!(""),
            &json!(1),
            &cache,
            0.0,
        )
        .await
        .expect("不该抛");
        assert_eq!(songs.len(), 1, "第一页只有两条 → slice(1) 剩一条");
        assert_eq!(io.calls().len(), 1);
    }

    #[tokio::test]
    async fn limit_zero_falls_back_to_ten_and_offset_negative_to_zero() {
        let io = StubIo::new(vec![&page(&["A"])]);
        let cache = KugouSearchCache::new();
        let _ = handle_kugou_search(
            &io,
            &json!("x"),
            &json!(0),
            &json!(""),
            &json!(-7),
            &cache,
            0.0,
        )
        .await;
        let calls = io.calls();
        assert!(calls[0].contains("page=1&pagesize=10"), "{}", calls[0]);
    }

    #[test]
    fn cache_key_namespaces_by_identity() {
        let guest = extract_auth(&json!("kg_mid=abc"));
        let logged = extract_auth(&json!("userid=1; token=t; kg_mid=abc"));
        assert_ne!(
            cache_key(&guest, "晴天", 10, 0),
            cache_key(&logged, "晴天", 10, 0)
        );
        assert!(cache_key(&guest, "晴天", 10, 0).ends_with(":晴天:10:0"));
    }

    #[test]
    fn cache_evicts_the_oldest_entry_when_it_overflows() {
        let cache = KugouSearchCache::new();
        for index in 0..=CACHE_MAX_ENTRIES {
            cache.write(&format!("k{index}"), &[json!(index)], index as f64);
        }
        assert!(cache.read("k0", 0.0).is_none(), "最老的一条被淘汰");
        assert!(cache.read("k1", 0.0).is_some());
    }

    #[test]
    fn replacing_a_key_keeps_its_original_eviction_position() {
        let cache = KugouSearchCache::new();
        for index in 0..CACHE_MAX_ENTRIES {
            cache.write(&format!("k{index}"), &[json!(index)], index as f64);
        }
        // 重写 k0：它的 `at` 变新，但插入位置不变。
        cache.write("k0", &[json!("new")], 10_000.0);
        cache.write("k-new", &[json!("new")], 10_001.0);
        assert_eq!(cache.read("k0", 10_000.0), Some(vec![json!("new")]));
        assert!(
            cache.read("k1", 0.0).is_none(),
            "k1 的 at 最老，应被淘汰（不是被重写的 k0）"
        );
        assert!(cache.read("k-new", 10_001.0).is_some());
    }

    #[test]
    fn equal_timestamps_evict_the_first_written_entry() {
        let cache = KugouSearchCache::new();
        for index in 0..=CACHE_MAX_ENTRIES {
            cache.write(&format!("k{index}"), &[json!(index)], 0.0);
        }
        assert!(cache.read("k0", 0.0).is_none(), "同一时间戳下先写先淘汰");
        assert!(cache.read("k1", 0.0).is_some());
        assert!(cache.read(&format!("k{CACHE_MAX_ENTRIES}"), 0.0).is_some());
    }

    #[test]
    fn clear_drops_entries_and_resets_the_insertion_counter() {
        let cache = KugouSearchCache::new();
        cache.write("k0", &[json!(0)], 0.0);
        cache.clear();
        assert!(cache.read("k0", 0.0).is_none());
        cache.write("k0", &[json!(1)], 0.0);
        assert_eq!(cache.read("k0", 0.0), Some(vec![json!(1)]));
    }

    #[test]
    fn the_unavailable_body_always_has_an_empty_song_list() {
        let body = unavailable_body();
        assert_eq!(body["provider"], json!("kugou"));
        assert_eq!(body["error"], json!(UNAVAILABLE_MESSAGE));
        assert_eq!(body["songs"], json!([]));
    }
}
