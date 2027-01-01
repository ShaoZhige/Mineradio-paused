//! `/api/logout` 的回放：`scripts/record-netease-logout.js` 产出 8 条。
//!
//! 每条样本钉三件事：
//! 1. **上游一定被调用一次**，带的是「清 cookie 之前」的那个值（空 cookie 也照发）。
//! 2. 上游怎么错（抛错 / 500 / 奇怪 body）都不影响应答。
//! 3. `saveCookie('')` 在请求之后发生，且值确实归一化成空串 —— Rust 侧对应
//!    handler 里的 `write_cookie(state, "")`。

use mineradio_core::netease_login::LoginResponse;
use mineradio_core::netease_logout::{perform_logout, LogoutIo};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 按脚本应答的假客户端，记下每次调用带的 cookie。
struct ScriptedLogoutIo {
    script: Value,
    calls: std::cell::RefCell<Vec<Value>>,
}

impl ScriptedLogoutIo {
    fn new(script: &Value) -> Self {
        Self {
            script: script.clone(),
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl LogoutIo for ScriptedLogoutIo {
    async fn logout(&self, cookie: &Value) -> Result<LoginResponse, String> {
        self.calls.borrow_mut().push(cookie.clone());
        if let Some(message) = self.script.get("throw").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        Ok(LoginResponse {
            body: self
                .script
                .get("body")
                .cloned()
                .unwrap_or_else(|| Value::Null),
            cookie: Value::Array(vec![]),
        })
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

/// 把 JS 日志里的 cookie 字符串折成 Rust 侧的 `Value`（空串 → `null`）。
fn cookie_value(arg: &str) -> Value {
    if arg.is_empty() {
        Value::Null
    } else {
        Value::String(arg.to_string())
    }
}

#[test]
fn logout_fixture_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/netease-logout-cases.jsonl"));
    assert!(cases.len() >= 8, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let cookie = case["cookie"].as_str().expect("cookie 是字符串");
        let script = case["script"].get("logout").cloned().unwrap_or(Value::Null);
        let requests = case["requests"].as_array().expect("requests 是数组");

        // --- JS 侧记录的契约：上游一次 + 清一次，且清成空串 ---
        let upstream: Vec<&Value> = requests
            .iter()
            .filter(|item| item["kind"] == "logout")
            .collect();
        let saves: Vec<&Value> = requests
            .iter()
            .filter(|item| item["kind"] == "save")
            .collect();
        assert_eq!(upstream.len(), 1, "{name}：上游应当恰好被调一次");
        assert_eq!(saves.len(), 1, "{name}：应当恰好清一次 cookie");
        assert_eq!(saves[0]["arg"], "", "{name}：清完之后 cookie 必须是空串");
        assert_eq!(
            upstream[0]["arg"].as_str().unwrap_or(""),
            cookie,
            "{name}：上游拿到的必须是**清之前**的 cookie"
        );
        // 顺序：先请求，后清。
        assert_eq!(
            requests[0]["kind"], "logout",
            "{name}：请求要在清 cookie 之前"
        );

        // --- Rust 侧：同输入同输出 ---
        let io = ScriptedLogoutIo::new(&script);
        let payload = run_blocking(perform_logout(&io, cookie));
        assert_eq!(payload, case["result"]["body"], "{name}：应答体不一致");

        let calls = io.calls.borrow().clone();
        assert_eq!(calls.len(), 1, "{name}：上游应当恰好被调一次");
        assert_eq!(
            calls[0],
            cookie_value(cookie),
            "{name}：上游拿到的 cookie 不一致"
        );
    }
}

/// 上游抛错时应答照样是 `{ ok: true }`（`catch (e) {}` 的直译）。
#[test]
fn upstream_error_never_reaches_the_response() {
    let io = ScriptedLogoutIo::new(&serde_json::json!({ "throw": "boom" }));
    let payload = run_blocking(perform_logout(&io, "MUSIC_U=abc"));
    assert_eq!(payload, serde_json::json!({ "ok": true }));
    assert_eq!(io.calls.borrow().len(), 1);
}

/// 没有 cookie 也发这一趟（原文不判 `userCookie`），带的是 `null`。
#[test]
fn empty_cookie_still_calls_upstream() {
    let io = ScriptedLogoutIo::new(&serde_json::json!({ "body": { "code": 200 } }));
    let payload = run_blocking(perform_logout(&io, ""));
    assert_eq!(payload, serde_json::json!({ "ok": true }));
    let calls = io.calls.borrow().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0], Value::Null);
}
