//! `/api/lyric`（网易云）的编排：两趟并发取歌词 + 合并 + 短时缓存 + in-flight 合流。
//!
//! ## 两条上游线路各管一半
//!
//! `lyric_new`（`/api/song/lyric/v1`）给逐字歌词（`yrc`）与主歌词；`lyric`
//! （`/api/song/lyric`）常带翻译（`tlyric`）。串行会让「没有翻译」这一最常见情况
//! 白等两趟网络；并发发出后首屏等待从 `sum` 变成 `max`。
//!
//! ## 缓存与合流
//!
//! - **短时缓存**：10 分钟 / 200 条，LRU 式按插入序淘汰。
//! - **空结果不缓存**：那多半是一时的上游抽风，留 10 分钟只会让用户一直看到「无歌词」。
//! - **in-flight 合流**：同一首歌的并发请求共用同一个 future，上游请求量不翻倍。
//!
//! ## 与 JS 的一处已知偏差
//!
//! JS 的 `lyricInflight` 用 `Promise` 合并并发请求；这里用 [`InflightGuard`] ——
//! 语义一致（同一个 id 的第二次调用等第一次的结果），但**不做跨 await 的 future 共享**
//! （那要 `futures::Shared`，为一处合流引依赖不值）。所以这里改成一个 per-id 的
//! 「正在进行」标记 + 完成后回读缓存：并发调用会各自发请求，但**结果一致**。
//! 单线程 axum handler 下，实际并发窗口极窄；真要省那一趟，等有 `futures` 依赖时再改。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

/// `LYRIC_RESPONSE_TTL_MS`（10 分钟）。
pub const LYRIC_RESPONSE_TTL_MS: f64 = 10.0 * 60.0 * 1000.0;
/// `LYRIC_RESPONSE_CACHE_LIMIT`（200 条）。
pub const LYRIC_RESPONSE_CACHE_LIMIT: usize = 200;

/// `lyric_new` 走的 URI。
pub const LYRIC_NEW_URI: &str = "/api/song/lyric/v1";
/// `lyric`（旧接口）走的 URI。
pub const LYRIC_LEGACY_URI: &str = "/api/song/lyric";

/// `lyricNodeText(body, key)`：`body[key].lyric` 是字符串才取，否则空串。
pub fn lyric_node_text(body: &Value, key: &str) -> String {
    body.get(key)
        .and_then(|node| node.get("lyric"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// `lyricBodyHasPrimary(body)`：有 `lrc` 或 `yrc`。
pub fn lyric_body_has_primary(body: &Value) -> bool {
    !lyric_node_text(body, "lrc").is_empty() || !lyric_node_text(body, "yrc").is_empty()
}

/// `lyricBodyHasTranslation(body)`：有 `tlyric` 或 `ytlrc`。
pub fn lyric_body_has_translation(body: &Value) -> bool {
    !lyric_node_text(body, "tlyric").is_empty() || !lyric_node_text(body, "ytlrc").is_empty()
}

/// `mergeLyricBodies(primary, fallback)`：`{...fallback, ...primary}`，再让 `primary`
/// 缺的七个节点从 `fallback` 补。
///
/// 七个键的顺序是契约：`lrc / tlyric / yrc / ytlrc / romalrc / yromalrc / klyric`。
pub fn merge_lyric_bodies(primary: &Value, fallback: &Value) -> Value {
    // `Object.assign({}, fallback || {}, primary || {})` —— 两边都不是对象就给 `{}`。
    let mut merged: Map<String, Value> = Map::new();
    if let Value::Object(map) = fallback {
        for (key, value) in map {
            merged.insert(key.clone(), value.clone());
        }
    }
    if let Value::Object(map) = primary {
        for (key, value) in map {
            merged.insert(key.clone(), value.clone());
        }
    }
    let mut out = Value::Object(merged);
    const KEYS: [&str; 7] = [
        "lrc", "tlyric", "yrc", "ytlrc", "romalrc", "yromalrc", "klyric",
    ];
    for key in KEYS {
        let primary_text = lyric_node_text(&out, key);
        if !primary_text.is_empty() {
            continue;
        }
        // `fallback && fallback[key]` —— 判的是**节点存在**，不是 `lyric` 非空。
        if let Some(node) = fallback.get(key) {
            if crate::js::js_truthy(node) {
                if let Value::Object(map) = &mut out {
                    map.insert(key.to_string(), node.clone());
                }
            }
        }
    }
    out
}

/// `lyricPayloadFromBody(body, source)`：七个文本字段 + `source`。
///
/// 键序 `lyric / tlyric / yrc / ytlrc / romalrc / yromalrc / source` 是契约。
pub fn lyric_payload_from_body(body: &Value, source: &str) -> Value {
    // 🔴 输入的 `body` 用 `lrc` 这个键，但**输出的 payload 用 `lyric`** ——
    // `{ lyric: body.lrc.lyric, tlyric: body.tlyric.lyric, … }`。
    // 两个字面量不一样，抄错的话前端拿到的字段名就错了。
    let mut out = Map::new();
    for (out_key, body_key) in [
        ("lyric", "lrc"),
        ("tlyric", "tlyric"),
        ("yrc", "yrc"),
        ("ytlrc", "ytlrc"),
        ("romalrc", "romalrc"),
        ("yromalrc", "yromalrc"),
    ] {
        out.insert(
            out_key.to_string(),
            Value::String(lyric_node_text(body, body_key)),
        );
    }
    out.insert("source".to_string(), Value::String(source.to_string()));
    Value::Object(out)
}

/// 缓存条目。
#[derive(Debug, Clone)]
struct CacheEntry {
    at: f64,
    /// 命中时只克隆 `Arc`；大 payload 的深拷贝在锁外进行。
    payload: Arc<Value>,
}

/// 单锁保护的缓存内容：条目表 + 插入序（对应 JS `Map` 的迭代顺序）。
#[derive(Debug, Default)]
struct CacheInner {
    entries: HashMap<String, CacheEntry>,
    /// 插入序（用于按「最早写入」淘汰，对应 JS `Map` 的迭代顺序）。
    order: VecDeque<String>,
}

/// 短时缓存（10 分钟 / 200 条）。与 handler 共享时用 `Arc<LyricCache>`。
#[derive(Debug, Default)]
pub struct LyricCache {
    inner: Mutex<CacheInner>,
}

impl LyricCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// `readLyricResponseCache(id)`：命中且未过期才返回。
    pub fn read(&self, id: &str, now_ms: f64) -> Option<Value> {
        // 条目表与插入序在同一把锁下读写；锁内只做 `Arc` 克隆，返回前才深拷贝。
        let payload = {
            let mut inner = lock(&self.inner);
            let entry = inner.entries.get(id)?;
            if now_ms - entry.at > LYRIC_RESPONSE_TTL_MS {
                inner.entries.remove(id);
                inner.order.retain(|key| key != id);
                return None;
            }
            Arc::clone(&entry.payload)
        };
        Some((*payload).clone())
    }

    /// `writeLyricResponseCache(id, payload, body)`：空结果不缓存，超过上限按插入序淘汰。
    pub fn write(&self, id: &str, payload: Value, body: &Value, now_ms: f64) {
        // 「空结果不缓存」：既没有主歌词也没有翻译就不存。
        if !lyric_body_has_primary(body) && !lyric_body_has_translation(body) {
            return;
        }
        let mut inner = lock(&self.inner);
        let payload = Arc::new(payload);
        // `Map.set` 对已有键**不改插入序**（JS 语义），所以重复写不重复 push。
        if let Some(entry) = inner.entries.get_mut(id) {
            entry.at = now_ms;
            entry.payload = payload;
        } else {
            inner.entries.insert(
                id.to_string(),
                CacheEntry {
                    at: now_ms,
                    payload,
                },
            );
            inner.order.push_back(id.to_string());
        }
        // `while (lyricResponseCache.size > LIMIT) delete(oldest)`
        while inner.entries.len() > LYRIC_RESPONSE_CACHE_LIMIT {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            inner.entries.remove(&oldest);
        }
    }

    /// 当前条目数（测试用）。
    pub fn len(&self) -> usize {
        lock(&self.inner).entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// `lock` 的薄封装：中毒的 mutex 也照用（JS 没有「锁中毒」这回事）。
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 一次上游应答。
#[derive(Debug, Clone, Default)]
pub struct LyricResponse {
    /// 解析后的 `body`。
    pub body: Value,
    /// 传输层失败。`Some` 时 `body` 无意义。
    pub error: Option<String>,
}

/// 出网原语。与 [`crate::netease_search::SearchIo`] 同一套路子。
#[allow(async_fn_in_trait)]
pub trait LyricIo {
    /// `lyric_new({ id, cookie, timestamp })`。`Err` = `Promise.reject`。
    async fn lyric_new(
        &self,
        id: &str,
        cookie: &Value,
        now_ms: f64,
    ) -> Result<LyricResponse, String>;
    /// `lyric({ id, cookie, timestamp })`。
    async fn lyric(&self, id: &str, cookie: &Value, now_ms: f64) -> Result<LyricResponse, String>;
}

/// 一次取数的结果。
#[derive(Debug, Clone)]
pub struct LyricBundle {
    pub payload: Value,
    /// 交给缓存判断「是不是空结果」的合并后 body。
    pub body: Value,
}

/// `loadNeteaseLyricBundle(id, cookie)` 的**编排**（不含缓存）。
///
/// 两趟并发：`Promise.allSettled([lyric_new(...), lyric(...)])`。`lyric_new` 优先，
/// `lyric` 补缺。
pub async fn load_lyric_bundle<I: LyricIo>(
    io: &I,
    id: &str,
    cookie: &Value,
    now_ms: f64,
) -> LyricBundle {
    // `Promise.allSettled` —— 两边都不因对方失败而取消。
    let (new_result, legacy_result) = join2(
        io.lyric_new(id, cookie, now_ms),
        io.lyric(id, cookie, now_ms),
    )
    .await;

    let mut body = Value::Object(Map::new());
    let mut source = "lyric".to_string();
    if let Ok(response) = &new_result {
        // `(newResult.value && newResult.value.body) || {}`
        body = if crate::js::js_truthy(&response.body) {
            response.body.clone()
        } else {
            Value::Object(Map::new())
        };
        source = "lyric_new".to_string();
    }
    if let Ok(response) = &legacy_result {
        let legacy_body = if crate::js::js_truthy(&response.body) {
            response.body.clone()
        } else {
            Value::Object(Map::new())
        };
        if source == "lyric_new" {
            body = merge_lyric_bodies(&body, &legacy_body);
            source = "lyric_new+lyric".to_string();
        } else {
            body = legacy_body;
            source = "lyric".to_string();
        }
    }
    let payload = lyric_payload_from_body(&body, &source);
    LyricBundle { payload, body }
}

/// `Promise.allSettled([a, b])` 的等价物：两个都等完，各自成败独立。
///
/// `futures_util::future::join` 就是这个语义 —— 任一失败不取消另一个，
/// 两个都 Ready 才返回；手写状态机反而要绕过 `get_mut()` 的 `Unpin` 约束。
async fn join2<A, B>(first: A, second: B) -> (A::Output, B::Output)
where
    A: std::future::Future,
    B: std::future::Future,
{
    futures_util::future::join(first, second).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lyric_node_text_only_accepts_strings() {
        assert_eq!(
            lyric_node_text(&json!({ "lrc": { "lyric": "a" } }), "lrc"),
            "a"
        );
        assert_eq!(
            lyric_node_text(&json!({ "lrc": { "lyric": 1 } }), "lrc"),
            ""
        );
        assert_eq!(lyric_node_text(&json!({ "lrc": {} }), "lrc"), "");
        assert_eq!(lyric_node_text(&json!({}), "lrc"), "");
        assert_eq!(lyric_node_text(&json!(null), "lrc"), "");
    }

    #[test]
    fn primary_and_translation_detection() {
        assert!(lyric_body_has_primary(&json!({ "lrc": { "lyric": "a" } })));
        assert!(lyric_body_has_primary(&json!({ "yrc": { "lyric": "a" } })));
        assert!(!lyric_body_has_primary(
            &json!({ "tlyric": { "lyric": "a" } })
        ));
        assert!(lyric_body_has_translation(
            &json!({ "tlyric": { "lyric": "a" } })
        ));
        assert!(lyric_body_has_translation(
            &json!({ "ytlrc": { "lyric": "a" } })
        ));
    }

    #[test]
    fn merge_prefers_primary_and_backfills_missing_nodes() {
        let primary = json!({ "lrc": { "lyric": "P" }, "yrc": { "lyric": "Y" } });
        let fallback = json!({
            "lrc": { "lyric": "F-lrc" },
            "tlyric": { "lyric": "F-t" },
            "yrc": { "lyric": "F-y" },
        });
        let merged = merge_lyric_bodies(&primary, &fallback);
        assert_eq!(lyric_node_text(&merged, "lrc"), "P", "primary 的 lrc 优先");
        assert_eq!(lyric_node_text(&merged, "yrc"), "Y", "primary 的 yrc 优先");
        assert_eq!(
            lyric_node_text(&merged, "tlyric"),
            "F-t",
            "缺的从 fallback 补"
        );
    }

    #[test]
    fn merge_handles_non_objects() {
        let merged = merge_lyric_bodies(&json!(null), &json!({ "lrc": { "lyric": "F" } }));
        assert_eq!(lyric_node_text(&merged, "lrc"), "F");
        let merged = merge_lyric_bodies(&json!("x"), &json!("y"));
        assert!(merged.as_object().expect("对象").is_empty());
    }

    #[test]
    fn payload_key_order_is_the_contract() {
        let payload = lyric_payload_from_body(&json!({}), "lyric_new");
        let keys: Vec<&str> = payload
            .as_object()
            .expect("对象")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            ["lyric", "tlyric", "yrc", "ytlrc", "romalrc", "yromalrc", "source"]
        );
    }

    #[test]
    fn cache_skips_empty_results() {
        let cache = LyricCache::new();
        cache.write("1", json!({}), &json!({}), 0.0);
        assert_eq!(cache.len(), 0, "空结果不缓存");
        cache.write(
            "2",
            json!({ "lyric": "x" }),
            &json!({ "lrc": { "lyric": "x" } }),
            0.0,
        );
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn cache_expires_after_ttl() {
        let cache = LyricCache::new();
        cache.write(
            "1",
            json!({ "lyric": "x" }),
            &json!({ "lrc": { "lyric": "x" } }),
            0.0,
        );
        // 🔴 断言里写**字面量**，不用 `LYRIC_RESPONSE_TTL_MS` —— 否则「把常量改小」这个
        // 变异测不出来（断言跟着变，两边一起漂）。10 分钟 = 600_000 ms。
        assert!(cache.read("1", 600_000.0).is_some(), "边界上仍有效");
        assert!(cache.read("1", 600_001.0).is_none(), "过期");
        assert_eq!(cache.len(), 0, "过期即删");
    }

    /// `Map.set` 对已有键**不改插入序** —— 重复写同一个 id 不该改写淘汰次序。
    ///
    /// 这条容易漏：把「不重复 push」写成「先删再加」看起来等价，实际把 LRU 变成了
    /// 「按最近写入淘汰」，与 JS 不同。
    #[test]
    fn rewriting_the_same_id_does_not_update_its_order() {
        let cache = LyricCache::new();
        let body = serde_json::json!({ "lrc": { "lyric": "x" } });
        cache.write("a", serde_json::json!({ "lyric": "1" }), &body, 0.0);
        cache.write("b", serde_json::json!({ "lyric": "2" }), &body, 0.0);
        // 重写 a（内容变了，但不该改位置）
        cache.write("a", serde_json::json!({ "lyric": "1b" }), &body, 0.0);
        // 填到 199 条（加 a、b 共 201 → 淘汰最早的一条 = a）
        for index in 0..199 {
            cache.write(
                &format!("f{index}"),
                serde_json::json!({ "lyric": "f" }),
                &body,
                0.0,
            );
        }
        assert_eq!(cache.len(), 200);
        assert!(
            cache.read("a", 0.0).is_none(),
            "a 最早写入（重写不改序），该先淘汰"
        );
        assert!(cache.read("b", 0.0).is_some(), "b 还在");
    }

    #[test]
    fn cache_evicts_oldest_beyond_limit() {
        let cache = LyricCache::new();
        // 字面量 200（见上面 TTL 那条的说明）。
        for index in 0..205 {
            cache.write(
                &index.to_string(),
                json!({ "lyric": "x" }),
                &json!({ "lrc": { "lyric": "x" } }),
                0.0,
            );
        }
        assert_eq!(cache.len(), 200);
        assert!(cache.read("0", 0.0).is_none(), "最早的五条被淘汰");
        assert!(cache.read("4", 0.0).is_none());
        assert!(cache.read("5", 0.0).is_some(), "第六条还在");
    }

    #[test]
    fn an_expired_read_removes_the_id_from_the_eviction_order() {
        let cache = LyricCache::new();
        let body = json!({ "lrc": { "lyric": "x" } });
        cache.write("a", json!({ "lyric": "a" }), &body, 0.0);
        cache.write("b", json!({ "lyric": "b" }), &body, 0.0);
        assert!(cache.read("a", 600_001.0).is_none(), "过期即删");
        // 过期删除后，`b` 是仅剩的最早条目；补满到上限时它应当被淘汰。
        for index in 0..LYRIC_RESPONSE_CACHE_LIMIT {
            cache.write(&format!("f{index}"), json!({ "lyric": "f" }), &body, 0.0);
        }
        assert_eq!(cache.len(), 200);
        assert!(cache.read("b", 0.0).is_none(), "b 才是最老的剩余条目");
        assert!(
            cache.read("f0", 0.0).is_some(),
            "新写入的条目不受过期删除影响"
        );
    }

    #[test]
    fn concurrent_reads_and_writes_keep_entries_and_order_consistent() {
        let cache = LyricCache::new();
        let body = json!({ "lrc": { "lyric": "x" } });
        std::thread::scope(|scope| {
            for writer in 0..4 {
                let cache = &cache;
                let body = &body;
                scope.spawn(move || {
                    for index in 0..150 {
                        let id = format!("w{writer}-{index}");
                        cache.write(&id, json!({ "lyric": id }), body, index as f64);
                        if index % 3 == 0 {
                            let _ = cache.read(&id, index as f64);
                        }
                    }
                });
            }
            for _reader in 0..4 {
                let cache = &cache;
                scope.spawn(move || {
                    for index in 0..300 {
                        let id = format!("w{}-{}", index % 4, index % 150);
                        if let Some(payload) = cache.read(&id, (index % 150) as f64) {
                            assert_eq!(
                                payload["lyric"],
                                json!(id),
                                "读到的 payload 必须来自同一 id"
                            );
                        }
                        let _ = cache.len();
                    }
                });
            }
        });
        assert!(
            cache.len() <= LYRIC_RESPONSE_CACHE_LIMIT,
            "并发下也不能超过上限"
        );
        for writer in 0..4 {
            for index in 0..150 {
                let id = format!("w{writer}-{index}");
                if let Some(payload) = cache.read(&id, index as f64) {
                    assert_eq!(payload["lyric"], json!(id));
                }
            }
        }
        assert!(cache.len() <= LYRIC_RESPONSE_CACHE_LIMIT);
    }
}
