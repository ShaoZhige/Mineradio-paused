//! `/api/kugou/login/cookie` 与 `/api/kugou/login/status` 的回放：
//! `scripts/record-kugou-login-cookie.js` 产出 11 条。
//!
//! 录制手法是「整模块 + 单出口换桩」——`server/kugou-api.js` 里只把 `requestJson`
//! 换成按 URL 匹配的桩，所以这份 fixture 同时钉住了两件事：
//!
//! 1. **发出去的请求**：URL（含查询串顺序）、方法、体、头、超时；
//! 2. **最终应答**：状态码 + 字段 + 键序（按序列化文本逐字节比）。
//!
//! 第 1 点比 QQ 那份更严：QQ 只比资料 URL，这里连 `signature` 与 `Cookie` 头都比 ——
//! 它们一旦漂了，线上就是 200 + 空 body 或者 403。
//!
//! 每条用例都用**全新的** [`InMemoryVipHistory`]：录制时每条用例都是重新 require 的
//! 模块实例，`kugouVerifiedVipHistory` 本来就是空的。

use std::cell::RefCell;
use std::collections::BTreeMap;

use mineradio_core::kugou_login::{check_cookie, login_info, KugouLoginIo, KugouRequest};
use mineradio_core::kugou_membership::InMemoryVipHistory;
use serde_json::{json, Map, Value};

/// 录制脚本里的 `FROZEN_NOW`（`clienttime` / `uuid` / `n` 都靠它）。
const FROZEN_NOW: f64 = 1_767_225_600_000.0;

struct Entry {
    match_text: String,
    used: bool,
    value: Option<Value>,
    error: Option<String>,
}

/// 按 URL 子串匹配、先到先得的桩 —— 与录制脚本里的实现逐行对应。
struct ScriptedIo {
    script: RefCell<Vec<Entry>>,
    calls: RefCell<Vec<Value>>,
}

impl ScriptedIo {
    fn new(script: &Value) -> Self {
        let entries = script
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| Entry {
                        match_text: item["match"].as_str().unwrap_or("").to_string(),
                        used: false,
                        value: item.get("value").cloned(),
                        error: item
                            .get("throw")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            script: RefCell::new(entries),
            calls: RefCell::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.borrow().clone()
    }

    /// 把 Rust 侧拼出来的请求摊成与录制脚本同形状的 JSON。
    fn describe(request: &KugouRequest) -> Value {
        let mut headers = Map::new();
        for (key, value) in &request.headers {
            headers.insert(key.clone(), Value::String(value.clone()));
        }
        json!({
            "url": request.url,
            "method": request.method,
            "body": match &request.body {
                Some(text) => Value::String(text.clone()),
                None => Value::Null,
            },
            "headers": Value::Object(headers),
            "timeoutMs": match request.timeout_ms {
                Some(value) => json!(value),
                None => Value::Null,
            },
        })
    }
}

impl KugouLoginIo for ScriptedIo {
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, String> {
        self.calls.borrow_mut().push(Self::describe(request));
        let mut script = self.script.borrow_mut();
        let entry = script
            .iter_mut()
            .find(|item| !item.used && request.url.contains(&item.match_text));
        let Some(entry) = entry else {
            return Err(format!("UNSCRIPTED_REQUEST {}", request.url));
        };
        entry.used = true;
        match (&entry.error, &entry.value) {
            (Some(error), _) => Err(error.clone()),
            (None, Some(value)) => Ok(value.clone()),
            (None, None) => Ok(Value::Null),
        }
    }
}

/// 头是集合语义：录制脚本里是对象，这里按 `BTreeMap` 比，不care顺序。
fn header_map(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(key, item)| (key.clone(), item.as_str().unwrap_or("").to_string()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn kugou_login_routes_match_js() {
    let text = include_str!("fixtures/kugou-login-cookie-cases.jsonl");
    let cases: Vec<Value> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect();
    assert_eq!(cases.len(), 11, "fixture 条数变了，同步更新断言");

    for case in &cases {
        let name = case["name"].as_str().expect("每条都有 name");
        let kind = case["kind"].as_str().expect("每条都有 kind");
        let script = case.get("script").cloned().unwrap_or(json!([]));
        let io = ScriptedIo::new(&script);
        let mut history = InMemoryVipHistory::default();

        let body = match kind {
            "kugou_login_cookie" => {
                let input = case.get("body").cloned().unwrap_or(json!({}));
                let check = check_cookie(&input);
                if !check.accepted() {
                    mineradio_core::kugou_login::rejection_body()
                } else {
                    let info = futures_lite_block(login_info(
                        &io,
                        &check.normalized,
                        FROZEN_NOW,
                        &mut history,
                    ));
                    let mut info = info;
                    if let Value::Object(map) = &mut info {
                        // `{ ...info, saved: true, partial: auth.loggedIn && !auth.playbackReady }`
                        map.insert("saved".to_string(), Value::Bool(true));
                        map.insert(
                            "partial".to_string(),
                            Value::Bool(check.logged_in && !check.playback_ready),
                        );
                    }
                    info
                }
            }
            "kugou_login_status" => {
                let cookie = case["savedCookie"].as_str().unwrap_or("");
                futures_lite_block(login_info(&io, cookie, FROZEN_NOW, &mut history))
            }
            other => panic!("未知的 kind: {other}"),
        };

        // 1) 状态码
        let expected = &case["result"];
        assert_eq!(
            body, expected["body"],
            "[{name}] 应答体不一致（字段或键序）"
        );
        assert_eq!(
            serde_json::to_string(&body).unwrap(),
            serde_json::to_string(&expected["body"]).unwrap(),
            "[{name}] 序列化文本不一致"
        );

        // 2) 发出去的请求逐条对齐
        let actual_calls = io.calls();
        let recorded = case["calls"].as_array().cloned().unwrap_or_default();
        assert_eq!(
            actual_calls.len(),
            recorded.len(),
            "[{name}] 请求趟数不一致：Rust {} 次，JS {} 次",
            actual_calls.len(),
            recorded.len()
        );
        for (index, (actual, want)) in actual_calls.iter().zip(recorded.iter()).enumerate() {
            assert_eq!(actual["url"], want["url"], "[{name}] 第 {index} 趟 URL");
            assert_eq!(
                actual["method"], want["method"],
                "[{name}] 第 {index} 趟方法"
            );
            assert_eq!(actual["body"], want["body"], "[{name}] 第 {index} 趟请求体");
            assert_eq!(
                actual["timeoutMs"], want["timeoutMs"],
                "[{name}] 第 {index} 趟超时"
            );
            assert_eq!(
                header_map(&actual["headers"]),
                header_map(&want["headers"]),
                "[{name}] 第 {index} 趟请求头"
            );
        }
    }
}

/// `login_info` 是 `async`，但回放里的 io 全是同步返回 —— 用一个极小运行时驱动它。
///
/// 用 `futures_util::block_on` 会要求 `futures-executor` 特性，这里直接借 tokio
/// 的 current-thread 运行时（dev-dependencies 里已经有 `rt`）。
fn futures_lite_block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("建运行时")
        .block_on(future)
}
