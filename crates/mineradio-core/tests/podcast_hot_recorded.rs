//! `/api/podcast/hot`（网易云热门电台）的回放。
//!
//! fixture 由 `scripts/record-podcast-hot.js` 产出：切 `mapPodcastRadio` 的原文，
//! 桩替换 `dj_hot`，路由里那段内联表达式照抄。

use mineradio_core::podcast_hot::{
    build_podcast_hot_body, clamp_podcast_limit, clamp_podcast_offset, podcast_hot, PodcastIo,
    PodcastResponse,
};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

struct ScriptedIo {
    script: Option<Result<Value, String>>,
    calls: std::cell::RefCell<Vec<(i64, i64)>>,
}

impl ScriptedIo {
    fn from_script(script: &Value) -> Self {
        let script = if script.is_null() {
            None
        } else if let Some(message) = script.get("throw").and_then(Value::as_str) {
            Some(Err(message.to_string()))
        } else {
            Some(Ok(script.get("body").cloned().unwrap_or(Value::Null)))
        };
        ScriptedIo {
            script,
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl PodcastIo for ScriptedIo {
    async fn dj_hot(
        &self,
        limit: i64,
        offset: i64,
        _cookie: &Value,
    ) -> Result<PodcastResponse, String> {
        self.calls.borrow_mut().push((limit, offset));
        match &self.script {
            None => Err("no script for dj_hot".to_string()),
            Some(Ok(body)) => Ok(PodcastResponse {
                body: body.clone(),
                error: None,
            }),
            Some(Err(message)) => Err(message.clone()),
        }
    }
}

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
fn podcast_hot_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/podcast-hot-cases.jsonl"));
    assert!(cases.len() >= 22, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let io = ScriptedIo::from_script(&case["script"]);
        let limit = case["limit"].as_i64().unwrap_or(18);
        let offset = case["offset"].as_i64().unwrap_or(0);
        let actual = run_blocking(podcast_hot(&io, limit, offset, &Value::Null));

        // 请求参数照抄。
        let expected_requests = case["requests"].as_array().expect("requests 是数组");
        assert_eq!(
            io.calls.borrow().len(),
            expected_requests.len(),
            "{name}：请求条数"
        );
        if let Some(first) = expected_requests.first() {
            let (sent_limit, sent_offset) = io.calls.borrow()[0];
            assert_eq!(
                sent_limit,
                first["limit"].as_i64().unwrap_or(18),
                "{name}：limit"
            );
            assert_eq!(
                sent_offset,
                first["offset"].as_i64().unwrap_or(0),
                "{name}：offset"
            );
        }

        if case["result"]["ok"] == Value::Bool(false) {
            // 抛错 → 只有 `{ podcasts: [] }`。
            assert_eq!(actual["podcasts"], serde_json::json!([]), "{name}");
            assert!(actual.get("more").is_none(), "{name}：抛错时不该有 more");
            continue;
        }
        assert_eq!(actual, case["result"]["value"], "{name}：最终应答不符");
    }
}

/// 键序是契约。
#[test]
fn podcast_body_keeps_the_js_key_order() {
    let body = build_podcast_hot_body(&PodcastResponse {
        body: serde_json::json!({ "djRadios": [] }),
        error: None,
    });
    let keys: Vec<&str> = body
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["podcasts", "more"]);
}

/// 频段的键序。
#[test]
fn mapped_podcast_keeps_the_js_key_order() {
    let body = build_podcast_hot_body(&PodcastResponse {
        body: serde_json::json!({ "djRadios": [{ "id": 1, "name": "x" }] }),
        error: None,
    });
    let keys: Vec<&str> = body["podcasts"][0]
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "id",
            "rid",
            "name",
            "cover",
            "desc",
            "djName",
            "category",
            "programCount",
            "subCount",
        ]
    );
}

/// 夹逼用字面量断言。
#[test]
fn clamp_bounds_are_literal() {
    assert_eq!(clamp_podcast_limit("1"), 6, "下限 6");
    assert_eq!(clamp_podcast_limit("999"), 30, "上限 30");
    assert_eq!(clamp_podcast_limit("0"), 18, "0 → 默认 18");
    assert_eq!(clamp_podcast_offset("-5"), 0);
}
