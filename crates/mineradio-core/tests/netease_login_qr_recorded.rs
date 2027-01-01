//! 网易云扫码登录的回放：`/api/login/cookie` + `qr/{key,create,check}`。
//!
//! fixture 由 `scripts/record-netease-login-qr.js` 产出（35 条）。与上一个登录录制器
//! 最大的差别：那边的 `fetchNeteaseLoginInfo` 是**手抄**的（抄错一次就埋了 `hasCookie`
//! 那个 bug），这边 `getLoginInfo` / `fetchNeteaseLoginInfo` / `enrichNeteaseLoginInfo`
//! 全按原名切片，路由体也是从 `server.js` 原样切出来的 —— 钉的是整条真链路，
//! 只有上游模块是桩。
//!
//! 断三样：
//! 1. 应答体（逐字）；
//! 2. `saveCookie` 的落盘值（`saved` / `cleared`）；
//! 3. 上游请求序列（**用哪个 cookie 探测**，这一条最容易写错）。

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use mineradio_core::netease_login::{LoginInfoCache, LoginIo, LoginResponse};
use mineradio_core::netease_login_qr::{
    check_qr_login, create_qr_key, create_qr_payload, submit_cookie, QrLoginIo,
};
use serde_json::{json, Value};

/// fixture 里的冻结时钟（录制器把 `Date.now` 钉在 2026-01-01T00:00:00Z）。
const NOW: f64 = 1_767_225_600_000.0;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 按脚本应答的假上游。脚本值可以是对象（答一次）或数组（依次答，用于 `qr_check` 重试）。
struct ScriptedQrIo {
    queues: RefCell<HashMap<String, VecDeque<Value>>>,
    /// 上游请求序列：`(kind, 参数)` —— 对身份探测是 cookie，对 VIP 是 uid。
    calls: RefCell<Vec<(String, String)>>,
}

impl ScriptedQrIo {
    fn new(script: &Value) -> Self {
        let mut queues = HashMap::new();
        if let Value::Object(map) = script {
            for (kind, value) in map {
                let mut queue = VecDeque::new();
                match value {
                    Value::Array(items) => queue.extend(items.iter().cloned()),
                    other => queue.push_back(other.clone()),
                }
                queues.insert(kind.clone(), queue);
            }
        }
        Self {
            queues: RefCell::new(queues),
            calls: RefCell::new(Vec::new()),
        }
    }

    /// 取下一个脚本项。队列缺失 / 用尽都算「这条桩没有应答」。
    fn next(&self, kind: &str) -> Result<Value, String> {
        let mut queues = self.queues.borrow_mut();
        let Some(queue) = queues.get_mut(kind) else {
            return Err(format!("no script for {kind}"));
        };
        queue
            .pop_front()
            .ok_or_else(|| format!("no script for {kind}"))
    }

    fn respond(&self, kind: &str, arg: &str) -> Result<LoginResponse, String> {
        self.calls
            .borrow_mut()
            .push((kind.to_string(), arg.to_string()));
        let entry = self.next(kind)?;
        if let Some(message) = entry.get("throw").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        Ok(LoginResponse {
            // 录制器桩的默认 body 是 `{}`（不是 null）。
            body: entry.get("body").cloned().unwrap_or(json!({})),
            cookie: entry.get("cookie").cloned().unwrap_or(Value::Array(vec![])),
        })
    }
}

impl LoginIo for ScriptedQrIo {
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

impl QrLoginIo for ScriptedQrIo {
    async fn qr_key(&self, _now_ms: f64) -> Result<LoginResponse, String> {
        let entry = self.next("qr_key")?;
        if let Some(message) = entry.get("throw").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        // 模块层：`body: { data: result.body, code: 200 }`。
        Ok(LoginResponse {
            body: json!({
                "data": entry.get("body").cloned().unwrap_or(json!({})),
                "code": 200,
            }),
            cookie: entry.get("cookie").cloned().unwrap_or(Value::Array(vec![])),
        })
    }

    async fn qr_check(&self, _key: &Value, _now_ms: f64) -> Result<LoginResponse, String> {
        let entry = self.next("qr_check")?;
        // 🔴 真实模块的 catch 引用 try 里的 `let result`，上游失败抛的是
        // `ReferenceError: result is not defined` —— 不是「空 body + 200」。
        if entry.get("throw").is_some() {
            return Err("result is not defined".to_string());
        }
        let cookie = entry.get("cookie").cloned().unwrap_or(Value::Array(vec![]));
        // 模块层：`body: { ...result.body, cookie: result.cookie.join(';') }`。
        let mut body = match entry.get("body").cloned().unwrap_or(json!({})) {
            Value::Object(map) => map,
            // `{...'abc'}` 在 JS 里会拆成下标键 —— 这里没样本，按空对象处理。
            _ => serde_json::Map::new(),
        };
        let joined = cookie
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| item.as_str().unwrap_or("").to_string())
                    .collect::<Vec<_>>()
                    .join(";")
            })
            .unwrap_or_default();
        body.insert("cookie".to_string(), Value::from(joined));
        Ok(LoginResponse {
            body: Value::Object(body),
            cookie,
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

/// 把 JS 的日志拆成「落盘」「上游调用」两段（落盘由 Rust 的返回值表达，不占调用序列）。
fn split_log(case: &Value) -> (Vec<String>, Vec<(String, String)>) {
    let mut saves = Vec::new();
    let mut calls = Vec::new();
    if let Some(entries) = case["log"].as_array() {
        for entry in entries {
            let kind = entry["kind"].as_str().expect("kind");
            let arg = entry["arg"].as_str().unwrap_or("").to_string();
            if kind == "save" {
                saves.push(arg);
            } else {
                calls.push((kind.to_string(), arg));
            }
        }
    }
    (saves, calls)
}

#[test]
fn qr_login_fixture_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/netease-login-qr-cases.jsonl"));
    assert!(cases.len() >= 30, "样本太少：{}", cases.len());

    let mut seen = std::collections::BTreeSet::new();
    for case in &cases {
        let kind = case["kind"].as_str().expect("kind 是字符串");
        let name = case["name"].as_str().expect("name 是字符串");
        seen.insert(kind.to_string());
        let expected = &case["result"];
        let io = ScriptedQrIo::new(&case["script"]);

        match kind {
            "qr_key" => {
                let got = run_blocking(create_qr_key(&io, NOW));
                match got {
                    Ok(payload) => {
                        assert_eq!(expected["status"], 200, "{name}：状态码");
                        assert_eq!(payload, expected["payload"], "{name}：应答");
                    }
                    Err(message) => {
                        assert_eq!(expected["status"], 500, "{name}：状态码");
                        assert_eq!(expected["payload"]["error"], message, "{name}：错误");
                    }
                }
            }
            "qr_create" => {
                let key = case["key"].clone();
                let payload = create_qr_payload(&key).expect("二维码要能编出来");
                assert_eq!(payload["url"], expected["url"], "{name}：url");
                let img = payload["img"].as_str().expect("img 是字符串");
                assert_eq!(
                    expected["img_kind"], "data-url",
                    "{name}：JS 应给了 data URL"
                );
                // JS 出 PNG、Rust 出 SVG，只钉「是 data URL」——见模块头注释。
                assert!(
                    img.starts_with("data:image/svg+xml;base64,"),
                    "{name}：img 不是 SVG data URL"
                );
            }
            "login_cookie" => {
                let body = case["body"].clone();
                let body = if body.is_null() { json!({}) } else { body };
                let cache = LoginInfoCache::new();
                let outcome = run_blocking(submit_cookie(&io, &cache, &body, NOW))
                    .expect("submit_cookie 不返回错误");
                assert_eq!(outcome.payload, expected["payload"], "{name}：应答");
                assert_eq!(
                    outcome.invalid,
                    expected["status"].as_u64() == Some(400),
                    "{name}：invalid 标志"
                );

                let (saves, calls) = split_log(case);
                assert_eq!(outcome.saved, saves.first().cloned(), "{name}：落盘值");
                if outcome.cleared {
                    // 失效时 JS 会再 `saveCookie('')` 一次。
                    assert_eq!(
                        saves.get(1).map(String::as_str),
                        Some(""),
                        "{name}：失效后要清 cookie"
                    );
                }
                assert_eq!(*io.calls.borrow(), calls, "{name}：上游请求序列");
            }
            "qr_check" => {
                let key = Value::from(case["key"].as_str().expect("key"));
                let cookie = case["cookie"].as_str().unwrap_or("");
                let cache = LoginInfoCache::new();
                let got = run_blocking(check_qr_login(&io, &cache, &key, cookie, NOW));
                let (saves, calls) = split_log(case);
                match got {
                    Ok(outcome) => {
                        assert_eq!(expected["status"], 200, "{name}：状态码");
                        assert_eq!(outcome.payload, expected["payload"], "{name}：应答");
                        assert_eq!(outcome.saved, saves.first().cloned(), "{name}：落盘值");
                        if outcome.cleared {
                            assert_eq!(
                                saves.get(1).map(String::as_str),
                                Some(""),
                                "{name}：失效后要清 cookie"
                            );
                        }
                        assert_eq!(*io.calls.borrow(), calls, "{name}：上游请求序列");
                    }
                    Err(message) => {
                        assert_eq!(expected["status"], 500, "{name}：状态码");
                        assert_eq!(expected["payload"]["error"], message, "{name}：错误");
                    }
                }
            }
            other => panic!("未知 kind：{other}"),
        }
    }

    for kind in ["qr_key", "qr_create", "login_cookie", "qr_check"] {
        assert!(seen.contains(kind), "fixture 缺少 {kind} 这一类样本");
    }
}
