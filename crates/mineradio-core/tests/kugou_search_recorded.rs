//! `/api/kugou/search`（酷狗搜索）的回放。
//!
//! fixture 由 `scripts/record-kugou-search.js` 产出：切 `handleKugouSearch` /
//! `kugouSearch` 与身份、cookie 拼装、映射函数的原文，桩替换 `requestJson` 与
//! `kugouSearchCache`。
//!
//! 三件事逐条断言：
//! 1. **请求序列** —— URL（参数顺序即契约）+ 方法 + 头（`Cookie` 永远在）+ 体。
//! 2. **最终歌曲表** —— 字段顺序也算契约（`serde_json` 保序）。
//! 3. **缓存键序列** —— 同 key 连打两次时只出网一次，`repeat` 字段钉着这一点。

use mineradio_core::kugou_search::{handle_kugou_search, KugouSearchCache, KugouSearchIo};
use serde_json::{json, Map, Value};
use std::cell::RefCell;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 单条脚本：所有请求都回同一段文本（这条上游一趟只有一个形状）。
struct ScriptedIo {
    plan: Option<Value>,
    log: RefCell<Vec<Value>>,
}

impl ScriptedIo {
    fn from_case(case: &Value) -> Self {
        ScriptedIo {
            plan: case["plan"].as_object().map(|_| case["plan"].clone()),
            log: RefCell::new(Vec::new()),
        }
    }

    fn dispatch(&self, url: &str, headers: &[(&'static str, String)]) -> Result<String, String> {
        let mut header_map = Map::new();
        for (key, value) in headers {
            header_map.insert((*key).to_string(), Value::from(value.clone()));
        }
        self.log.borrow_mut().push(json!({
            "route": "search",
            "url": url,
            "method": "GET",
            "headers": Value::Object(header_map),
            "body": Value::Null,
        }));

        let Some(plan) = self.plan.as_ref() else {
            return Err("no script for search".to_string());
        };
        if let Some(message) = plan["error"].as_str().filter(|text| !text.is_empty()) {
            return Err(message.to_string());
        }
        let status = plan["status"].as_u64().unwrap_or(0);
        if status >= 400 {
            // JS 的 `requestText` 在 `statusCode >= 400` 时 reject `HTTP <status>`。
            return Err(format!("HTTP {status}"));
        }
        Ok(plan["text"].as_str().unwrap_or_default().to_string())
    }
}

impl KugouSearchIo for ScriptedIo {
    async fn get_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
    ) -> Result<String, String> {
        self.dispatch(url, headers)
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
fn kugou_search_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/kugou-search-cases.jsonl"));
    assert!(cases.len() >= 18, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let keywords = case["keywords"].clone();
        let limit = case["limit"].clone();
        let offset = case["offset"].clone();
        let cookie = case["cookie"].clone();
        let repeat = case["repeat"].as_u64().unwrap_or(1).max(1);

        let io = ScriptedIo::from_case(case);
        // 每条用例一份新缓存 —— 与录制脚本一致；`repeat > 1` 的用例才复用同一份。
        let cache = KugouSearchCache::new();
        let mut result = Ok(Vec::new());
        for _ in 0..repeat {
            result = run_blocking(handle_kugou_search(
                &io, &keywords, &limit, &cookie, &offset, &cache, 0.0,
            ));
        }

        let expected_requests = case["requests"].clone();
        let actual_requests = Value::Array(io.log.borrow().clone());
        assert_eq!(actual_requests, expected_requests, "{name}：请求序列");

        let keys = case["cacheKeys"].as_array().expect("cacheKeys 是数组");
        // 空关键词在进缓存之前就早退了，所以这条用例的 keys 是空的（`<=` 而不是 `==`）。
        assert!(
            keys.len() <= repeat as usize,
            "{name}：一条用例最多走 repeat 次 wrap"
        );
        let hint = keywords.as_str().unwrap_or_default().to_lowercase();
        for key in keys {
            let key = key.as_str().expect("缓存键是字符串");
            assert!(key.starts_with("vip|"), "{name}：缓存键前缀 {key}");
            assert!(
                key.contains(&format!(":{hint}:")),
                "{name}：缓存键里要有小写关键词 {key}"
            );
        }

        match &case["result"]["ok"] {
            Value::Bool(true) => {
                let value = result.unwrap_or_else(|error| panic!("{name}：不该抛，却是 {error}"));
                assert_eq!(
                    Value::Array(value),
                    case["result"]["value"].clone(),
                    "{name}：歌曲列表"
                );
            }
            _ => {
                let error = result.expect_err(&format!("{name}：应当抛错"));
                assert_eq!(
                    error,
                    case["result"]["error"].as_str().unwrap_or_default(),
                    "{name}：错误文本"
                );
            }
        }
    }
}
