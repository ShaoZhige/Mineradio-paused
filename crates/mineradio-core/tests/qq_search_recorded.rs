//! `/api/qq/search`（QQ 音乐搜索）的回放。
//!
//! fixture 由 `scripts/record-qq-search.js` 产出：切 `handleQQSearch`、三段上游
//! （`qqFullSongSearch` / `qqSmartboxSearch` / `qqSongDetail`）、签名与四个映射的原文，
//! 桩替换 `requestText` / `requestJson` / `qqMusicRequest` 与 `qqCookie`。
//!
//! 这里断言两件事：**最终歌曲列表**，以及**发出的每一条请求**（URL + 方法 + 头 + 体）。
//! 后者才是真正的契约：`musics.fcg` 的 URL 里那串 `?sign=` 吃整个 body 的键序，
//! 键序错了签名就错，而签名错了上游只会回空 —— 静默失败。

use mineradio_core::qq_search::{handle_qq_search, QqSearchIo};
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::HashMap;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 上游分类，与录制脚本里的 `__route` 同一条规则。
fn route(url: &str, body: &str) -> String {
    if url.contains("musics.fcg") {
        return "search".to_string();
    }
    if url.contains("smartbox_new.fcg") {
        return "smartbox".to_string();
    }
    if url.contains("musicu.fcg") {
        let mid = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|payload| {
                payload
                    .get("songinfo")
                    .and_then(|songinfo| songinfo.get("param"))
                    .and_then(|param| param.get("song_mid"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "?".to_string());
        return format!("detail:{mid}");
    }
    "unknown".to_string()
}

struct ScriptedIo {
    upstreams: HashMap<String, Value>,
    log: RefCell<Vec<Value>>,
}

impl ScriptedIo {
    fn from_case(case: &Value) -> Self {
        let mut upstreams = HashMap::new();
        if let Some(map) = case["upstreams"].as_object() {
            for (key, plan) in map {
                upstreams.insert(key.clone(), plan.clone());
            }
        }
        ScriptedIo {
            upstreams,
            log: RefCell::new(Vec::new()),
        }
    }

    fn dispatch(
        &self,
        method: &str,
        url: &str,
        headers: &[(&'static str, String)],
        body: Option<&str>,
    ) -> Result<String, String> {
        let route = route(url, body.unwrap_or_default());
        let mut header_map = Map::new();
        for (key, value) in headers {
            header_map.insert((*key).to_string(), Value::from(value.clone()));
        }
        self.log.borrow_mut().push(json!({
            "route": route,
            "url": url,
            "method": method,
            "headers": Value::Object(header_map),
            "body": match body {
                Some(text) => Value::from(text),
                None => Value::Null,
            },
        }));

        let Some(plan) = self.upstreams.get(&route) else {
            return Err(format!("no script for {route}"));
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

impl QqSearchIo for ScriptedIo {
    async fn get_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
    ) -> Result<String, String> {
        self.dispatch("GET", url, headers, None)
    }

    async fn post_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
        body: &str,
    ) -> Result<String, String> {
        self.dispatch("POST", url, headers, Some(body))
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

fn arg_i64(case: &Value, key: &str) -> i64 {
    case[key].as_i64().unwrap_or_default()
}

#[test]
fn qq_search_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/qq-search-cases.jsonl"));
    assert!(cases.len() >= 18, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let keywords = case["keywords"].as_str().unwrap_or_default();
        let limit = arg_i64(case, "limit");
        let offset = arg_i64(case, "offset");
        let search_id = case["searchId"].as_str().expect("searchId 是字符串");

        let io = ScriptedIo::from_case(case);
        let actual = run_blocking(handle_qq_search(&io, keywords, limit, offset, search_id));

        // 请求序列：逐条比 URL / 方法 / 头 / 体。
        let expected_requests = case["requests"].clone();
        let actual_requests = Value::Array(io.log.borrow().clone());
        assert_eq!(actual_requests, expected_requests, "{name}：请求序列");

        match &case["result"]["ok"] {
            Value::Bool(true) => {
                let value = actual.unwrap_or_else(|error| panic!("{name}：不该抛，却是 {error}"));
                assert_eq!(
                    Value::Array(value),
                    case["result"]["value"].clone(),
                    "{name}：歌曲列表"
                );
            }
            _ => {
                let error = actual.expect_err(&format!("{name}：应当抛错"));
                assert_eq!(
                    error,
                    case["result"]["error"].as_str().unwrap_or_default(),
                    "{name}：错误文本"
                );
            }
        }
    }
}

#[test]
fn empty_keywords_never_touch_the_network() {
    let case = json!({
        "name": "空关键词",
        "keywords": "   ",
        "limit": 12,
        "offset": 0,
        "searchId": "x",
        "upstreams": {},
        "requests": [],
        "result": { "ok": true, "value": [] },
    });
    let io = ScriptedIo::from_case(&case);
    let songs = run_blocking(handle_qq_search(&io, "  ", 12, 0, "x")).expect("不该抛");
    assert!(songs.is_empty());
    assert!(io.log.borrow().is_empty(), "一次都不该出网");
}
