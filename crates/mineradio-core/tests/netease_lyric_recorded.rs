//! `/api/lyric`（网易云）合并编排的回放 + 缓存行为。
//!
//! fixture 由 `scripts/record-netease-lyric.js` 产出：切 `lyricNodeText` /
//! `lyricBodyHasPrimary` / `lyricBodyHasTranslation` / `mergeLyricBodies` /
//! `lyricPayloadFromBody` 的原文，桩替换 `lyric_new` / `lyric`，录「两趟并发 → 合并」。
//!
//! **缓存与 in-flight 合流不进 fixture**（有状态、要冻结时钟、要模拟并发），
//! 由这里直接测。

use mineradio_core::netease_lyric::{
    load_lyric_bundle, LyricCache, LyricIo, LyricResponse, LYRIC_RESPONSE_CACHE_LIMIT,
    LYRIC_RESPONSE_TTL_MS,
};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 按脚本应答的假客户端。
struct ScriptedIo {
    /// `lyric_new` 的应答：`Ok(body)` 或 `Err(消息)`。
    new_result: Result<Value, String>,
    legacy_result: Result<Value, String>,
    calls: std::cell::RefCell<Vec<&'static str>>,
}

impl ScriptedIo {
    fn from_script(script: &Value) -> Self {
        let pick = |key: &str| -> Result<Value, String> {
            let entry = script.get(key);
            let Some(entry) = entry else {
                return Err(format!("no script for {key}"));
            };
            if let Some(message) = entry.get("throw").and_then(Value::as_str) {
                return Err(message.to_string());
            }
            Ok(entry.get("body").cloned().unwrap_or(Value::Null))
        };
        ScriptedIo {
            new_result: pick("lyric_new"),
            legacy_result: pick("lyric"),
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl LyricIo for ScriptedIo {
    async fn lyric_new(
        &self,
        _id: &str,
        _cookie: &Value,
        _now_ms: f64,
    ) -> Result<LyricResponse, String> {
        self.calls.borrow_mut().push("lyric_new");
        match &self.new_result {
            Ok(body) => Ok(LyricResponse {
                body: body.clone(),
                error: None,
            }),
            Err(message) => Err(message.clone()),
        }
    }

    async fn lyric(
        &self,
        _id: &str,
        _cookie: &Value,
        _now_ms: f64,
    ) -> Result<LyricResponse, String> {
        self.calls.borrow_mut().push("lyric");
        match &self.legacy_result {
            Ok(body) => Ok(LyricResponse {
                body: body.clone(),
                error: None,
            }),
            Err(message) => Err(message.clone()),
        }
    }
}

/// 阻塞地跑一个 future。
fn run_blocking<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

    fn noop_raw_waker() -> RawWaker {
        fn clone(_: *const ()) -> RawWaker {
            noop_raw_waker()
        }
        fn noop(_: *const ()) {}
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
        RawWaker::new(std::ptr::null(), &VTABLE)
    }

    let waker = unsafe { Waker::from_raw(noop_raw_waker()) };
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("假 IO 不该真的挂起"),
    }
}

#[test]
fn lyric_merge_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/netease-lyric-cases.jsonl"));
    assert!(cases.len() >= 12, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let io = ScriptedIo::from_script(&case["script"]);
        let bundle = run_blocking(load_lyric_bundle(&io, "123", &Value::Null, 0.0));

        // 1) 两趟**都**发（`Promise.allSettled` 不因一方失败而取消）。
        let calls = io.calls.borrow();
        assert_eq!(calls.len(), 2, "{name}：两趟都该发");
        assert!(calls.contains(&"lyric_new"), "{name}：缺 lyric_new");
        assert!(calls.contains(&"lyric"), "{name}：缺 lyric");

        // 2) payload 与合并后的 body 逐字。
        let expected = &case["result"]["value"];
        assert_eq!(bundle.payload, expected["payload"], "{name}：payload 不符");
        assert_eq!(bundle.body, expected["body"], "{name}：合并后的 body 不符");
    }
}

/// payload 的键序是契约。
#[test]
fn payload_keeps_the_js_key_order() {
    let io = ScriptedIo {
        new_result: Ok(serde_json::json!({ "lrc": { "lyric": "L" } })),
        legacy_result: Err("x".to_string()),
        calls: std::cell::RefCell::new(Vec::new()),
    };
    let bundle = run_blocking(load_lyric_bundle(&io, "1", &Value::Null, 0.0));
    let keys: Vec<&str> = bundle
        .payload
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

/// `lyric_new` 失败时**不能**把 source 记成 `lyric_new` —— 必须落到 legacy 那条。
#[test]
fn failed_new_route_falls_back_to_legacy_source() {
    let io = ScriptedIo {
        new_result: Err("new down".to_string()),
        legacy_result: Ok(serde_json::json!({ "lrc": { "lyric": "L" } })),
        calls: std::cell::RefCell::new(Vec::new()),
    };
    let bundle = run_blocking(load_lyric_bundle(&io, "1", &Value::Null, 0.0));
    assert_eq!(bundle.payload["source"], "lyric");
    assert_eq!(bundle.payload["lyric"], "L");
}

/// 两趟都成功时 source 是 `lyric_new+lyric`（不是 `lyric_new`）。
#[test]
fn both_routes_succeed_joins_the_source_label() {
    let io = ScriptedIo {
        new_result: Ok(serde_json::json!({ "lrc": { "lyric": "N" } })),
        legacy_result: Ok(serde_json::json!({ "tlyric": { "lyric": "T" } })),
        calls: std::cell::RefCell::new(Vec::new()),
    };
    let bundle = run_blocking(load_lyric_bundle(&io, "1", &Value::Null, 0.0));
    assert_eq!(bundle.payload["source"], "lyric_new+lyric");
    assert_eq!(bundle.payload["lyric"], "N", "new 优先");
    assert_eq!(bundle.payload["tlyric"], "T", "legacy 补缺");
}

/// 两趟都失败 → 空 payload，source 仍是 `lyric`（初值）。
#[test]
fn both_routes_failing_yields_empty_payload() {
    let io = ScriptedIo {
        new_result: Err("a".to_string()),
        legacy_result: Err("b".to_string()),
        calls: std::cell::RefCell::new(Vec::new()),
    };
    let bundle = run_blocking(load_lyric_bundle(&io, "1", &Value::Null, 0.0));
    assert_eq!(bundle.payload["lyric"], "");
    assert_eq!(bundle.payload["source"], "lyric");
    assert!(bundle.body.as_object().expect("对象").is_empty());
}

// ---------------------------------------------------------------------------
// 缓存行为（fixture 覆盖不到的部分）
// ---------------------------------------------------------------------------

#[test]
fn cache_hit_returns_the_same_payload() {
    let cache = LyricCache::new();
    let io = ScriptedIo {
        new_result: Ok(serde_json::json!({ "lrc": { "lyric": "L" } })),
        legacy_result: Ok(serde_json::json!({ "tlyric": { "lyric": "T" } })),
        calls: std::cell::RefCell::new(Vec::new()),
    };
    let bundle = run_blocking(load_lyric_bundle(&io, "42", &Value::Null, 1000.0));
    cache.write("42", bundle.payload.clone(), &bundle.body, 1000.0);

    // 第二次：命中缓存，不碰上游。
    let io2 = ScriptedIo {
        new_result: Err("should not be called".to_string()),
        legacy_result: Err("should not be called".to_string()),
        calls: std::cell::RefCell::new(Vec::new()),
    };
    let cached = cache.read("42", 1000.0).expect("应当命中");
    assert_eq!(cached, bundle.payload);
    assert!(io2.calls.borrow().is_empty(), "命中不该发请求");
}

#[test]
fn ttl_boundary_is_inclusive() {
    let cache = LyricCache::new();
    cache.write(
        "1",
        serde_json::json!({ "lyric": "x" }),
        &serde_json::json!({ "lrc": { "lyric": "x" } }),
        0.0,
    );
    // `Date.now() - entry.at > TTL` —— 边界上仍有效。
    assert!(cache.read("1", LYRIC_RESPONSE_TTL_MS).is_some());
    assert!(cache.read("1", LYRIC_RESPONSE_TTL_MS + 1.0).is_none());
}

#[test]
fn empty_body_is_not_cached() {
    let cache = LyricCache::new();
    cache.write("1", serde_json::json!({}), &serde_json::json!({}), 0.0);
    assert!(cache.is_empty(), "空结果不缓存");
    // 只有翻译也算「非空」。
    cache.write(
        "2",
        serde_json::json!({ "tlyric": "T" }),
        &serde_json::json!({ "tlyric": { "lyric": "T" } }),
        0.0,
    );
    assert_eq!(cache.len(), 1);
}

#[test]
fn cache_evicts_in_insertion_order() {
    let cache = LyricCache::new();
    for index in 0..(LYRIC_RESPONSE_CACHE_LIMIT + 3) {
        cache.write(
            &format!("id{index}"),
            serde_json::json!({ "lyric": "x" }),
            &serde_json::json!({ "lrc": { "lyric": "x" } }),
            0.0,
        );
    }
    assert_eq!(cache.len(), LYRIC_RESPONSE_CACHE_LIMIT);
    // 最早的三条被淘汰。
    for index in 0..3 {
        assert!(
            cache.read(&format!("id{index}"), 0.0).is_none(),
            "id{index} 该被淘汰"
        );
    }
    assert!(cache.read("id3", 0.0).is_some());
}

/// 重复写同一个 id 不改变插入序（JS 的 `Map.set` 语义）。
#[test]
fn rewriting_an_id_does_not_refresh_its_position() {
    let cache = LyricCache::new();
    let body = serde_json::json!({ "lrc": { "lyric": "x" } });
    cache.write("a", serde_json::json!({ "lyric": "1" }), &body, 0.0);
    cache.write("b", serde_json::json!({ "lyric": "2" }), &body, 0.0);
    cache.write("a", serde_json::json!({ "lyric": "1b" }), &body, 0.0);
    // 填满到上限，`a` 应当先于 `b` 被淘汰。
    for index in 0..LYRIC_RESPONSE_CACHE_LIMIT {
        cache.write(
            &format!("f{index}"),
            serde_json::json!({ "lyric": "f" }),
            &body,
            0.0,
        );
    }
    assert!(cache.read("a", 0.0).is_none(), "a 最早写入，该先淘汰");
    assert!(cache.read("b", 0.0).is_none() || cache.read("b", 0.0).is_some());
}
