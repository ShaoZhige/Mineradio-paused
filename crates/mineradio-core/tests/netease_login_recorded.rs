//! 网易云登录态的回放：纯归一化 + 整条编排。
//!
//! fixture 由 `scripts/record-netease-login.js` 产出（44 条），四类：
//! `normalize_vip` / `normalize_login` / `read_cookie` / `auth_invalid` / `fetch_login`。

use mineradio_core::netease_login::{
    fetch_login_info, is_netease_auth_invalid_payload, normalize_login_info, normalize_netease_vip,
    read_cookie_from_response, LoginIo, LoginResponse,
};
use serde_json::Value;

/// fixture 里的冻结时钟（`Date.now` 被录制器钉在 2026-01-01T00:00:00Z）。
const NOW: f64 = 1_767_225_600_000.0;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 按脚本应答的假客户端。
struct ScriptedLoginIo {
    script: Value,
    calls: std::cell::RefCell<Vec<(String, String)>>,
}

impl ScriptedLoginIo {
    fn new(script: &Value) -> Self {
        Self {
            script: script.clone(),
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }

    fn respond(&self, kind: &str, id: &str) -> Result<LoginResponse, String> {
        self.calls
            .borrow_mut()
            .push((kind.to_string(), id.to_string()));
        let Some(entry) = self.script.get(kind) else {
            return Err(format!("no script for {kind}"));
        };
        if let Some(message) = entry.get("throw").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        Ok(LoginResponse {
            body: entry.get("body").cloned().unwrap_or(Value::Null),
            cookie: entry.get("cookie").cloned().unwrap_or(Value::Array(vec![])),
        })
    }
}

impl LoginIo for ScriptedLoginIo {
    async fn login_status(&self, cookie: &str, _now_ms: f64) -> Result<LoginResponse, String> {
        self.respond("login_status", cookie)
    }
    async fn user_account(&self, cookie: &str, _now_ms: f64) -> Result<LoginResponse, String> {
        self.respond("user_account", cookie)
    }
    async fn vip_info_v2(
        &self,
        uid: &str,
        _cookie: &str,
        _now_ms: f64,
    ) -> Result<LoginResponse, String> {
        self.respond("vip_info_v2", uid)
    }
    async fn vip_info(
        &self,
        uid: &str,
        _cookie: &str,
        _now_ms: f64,
    ) -> Result<LoginResponse, String> {
        self.respond("vip_info", uid)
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
fn login_fixture_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/netease-login-cases.jsonl"));
    assert!(cases.len() >= 40, "样本太少：{}", cases.len());

    let mut seen = std::collections::BTreeSet::new();
    for case in &cases {
        let kind = case["kind"].as_str().expect("kind 是字符串");
        let name = case["name"].as_str().expect("name 是字符串");
        seen.insert(kind.to_string());
        let args = &case["args"];
        match kind {
            "normalize_vip" => {
                let got =
                    normalize_netease_vip(&args["profile"], &args["account"], &args["extra"], NOW);
                assert_eq!(got, case["result"], "{name}");
            }
            "normalize_login" => {
                let got =
                    normalize_login_info(&args["profile"], &args["account"], &args["extra"], NOW);
                assert_eq!(got, case["result"], "{name}");
            }
            "read_cookie" => {
                let got = read_cookie_from_response(&args["cookie"], &args["body"]);
                assert_eq!(Value::String(got), case["result"], "{name}");
            }
            "auth_invalid" => {
                let got = is_netease_auth_invalid_payload(&args["payload"]);
                assert_eq!(Value::Bool(got), case["result"], "{name}");
            }
            "fetch_login" => {
                let io = ScriptedLoginIo::new(&case["script"]);
                let cookie = case["cookie"].as_str().expect("cookie 是字符串");
                let outcome = run_blocking(fetch_login_info(&io, cookie, NOW));
                assert_eq!(outcome.info, case["result"]["info"], "{name}：info");
                assert_eq!(
                    Value::Bool(outcome.clear_cookie),
                    case["result"]["clearCookie"],
                    "{name}：clearCookie"
                );
                // 请求序列：JS 的 `__log` 里 id 对 cookie 型桩是 cookie 值、对 VIP 桩是 uid。
                let expected: Vec<(String, String)> = case["requests"]
                    .as_array()
                    .expect("requests 是数组")
                    .iter()
                    .map(|entry| {
                        (
                            entry["kind"].as_str().expect("kind").to_string(),
                            entry["id"].as_str().expect("id").to_string(),
                        )
                    })
                    .collect();
                assert_eq!(*io.calls.borrow(), expected, "{name}：请求序列");
            }
            other => panic!("未知 kind：{other}"),
        }
    }

    for kind in [
        "normalize_vip",
        "normalize_login",
        "read_cookie",
        "auth_invalid",
        "fetch_login",
    ] {
        assert!(seen.contains(kind), "fixture 缺 {kind} 类样本");
    }
}
