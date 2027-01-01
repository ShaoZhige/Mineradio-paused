//! `/api/weather/ip-location` 的回放：`scripts/record-weather-ip-location.js` 产出 18 条。
//!
//! 每条钉三件事：
//! 1. **往哪个 URL 发、带哪个 UA**（`https://ipwho.is/?lang=zh-CN` + UA 头）。
//! 2. **成功 / 失败的分界** —— `success` 只有显式 `false` 才算失败；经纬度走
//!    `Number.isFinite(Number(x))`，于是 `null` 与 `''` 是 `0`（通过）、缺键是 `NaN`（失败）。
//! 3. **应答值与键序** —— 失败统一 `{ok:false, error, location:null}` + 500；
//!    成功是八个字段的固定顺序（`bodyText` 逐字节比）。

use mineradio_core::weather_ip_location::{
    fetch_ip_weather_location, ip_location_url, IpLocationIo, WEATHER_IP_LOCATION_URL,
};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn fixture() -> String {
    include_str!("fixtures/weather-ip-location-cases.jsonl").to_string()
}

/// 按脚本应答的假客户端：记 URL，按 `throw` / `body` 回。
struct ScriptedIpIo {
    script: Value,
    calls: std::cell::RefCell<Vec<String>>,
}

impl ScriptedIpIo {
    fn new(script: &Value) -> Self {
        Self {
            script: script.clone(),
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl IpLocationIo for ScriptedIpIo {
    async fn get_json(&self, url: &str) -> Result<Value, String> {
        self.calls.borrow_mut().push(url.to_string());
        if let Some(message) = self.script.get("throw").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        Ok(self
            .script
            .get("body")
            .cloned()
            .unwrap_or_else(|| Value::Null))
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

    fn noop_waker() -> Waker {
        unsafe { Waker::from_raw(noop_raw_waker()) }
    }

    let waker = noop_waker();
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => continue,
        }
    }
}

#[test]
fn ip_location_route_matches_js() {
    let cases = load(&fixture());
    assert_eq!(cases.len(), 18, "fixture 条数变了，同步更新断言");

    for case in &cases {
        let name = case["name"].as_str().expect("每条都有 name");
        let io = ScriptedIpIo::new(&case["script"]);

        // 路由体是 `try { sendJSON({ok:true, location: await fetch()}) } catch { ... }`：
        // 这里直接跑 core 的那一步，成功/失败两边分别对照 JS 的应答。
        let outcome = run_blocking(fetch_ip_weather_location(&io));

        match outcome {
            Ok(location) => {
                assert_eq!(
                    case["result"]["status"].as_u64(),
                    Some(200),
                    "{name}: 成功分支必须是 200"
                );
                let expected = &case["result"]["body"];
                assert_eq!(expected["ok"], Value::Bool(true), "{name}: 期望成功");
                assert_eq!(&location, &expected["location"], "{name}: location 不一致");

                // 键序 + 紧凑格式。`Value` 的 PartialEq 不看顺序，靠这一层钉。
                let expected_text = &case["bodyText"];
                let full = serde_json::json!({ "ok": true, "location": location });
                assert_eq!(
                    serde_json::to_string(&full).expect("能序列化"),
                    expected_text.as_str().expect("bodyText 是字符串"),
                    "{name}: 序列化文本（含键序）不一致"
                );
            }
            Err(message) => {
                assert_eq!(
                    case["result"]["status"].as_u64(),
                    Some(500),
                    "{name}: 失败分支必须是 500"
                );
                let body = &case["result"]["body"];
                assert_eq!(body["ok"], Value::Bool(false), "{name}: 期望失败");
                assert_eq!(
                    body["error"],
                    Value::String(message.clone()),
                    "{name}: error 文本不一致"
                );
                assert_eq!(
                    body["location"],
                    Value::Null,
                    "{name}: location 必须是 null"
                );
                assert_eq!(
                    serde_json::to_string(body).expect("能序列化"),
                    case["bodyText"].as_str().expect("bodyText 是字符串"),
                    "{name}: 序列化文本（含键序）不一致"
                );
            }
        }

        // 每次都要发一趟，且只发一趟。
        let calls = io.calls.borrow();
        assert_eq!(calls.len(), 1, "{name}: 上游调用次数不对");
        assert_eq!(calls[0], ip_location_url(), "{name}: URL 不对");
        assert_eq!(
            case["upstream"][0]["url"].as_str().unwrap_or_default(),
            ip_location_url(),
            "{name}: fixture 里记的 URL 与 Rust 构造的不一致"
        );
        assert_eq!(
            WEATHER_IP_LOCATION_URL, "https://ipwho.is/",
            "上游基地址变了"
        );
    }
}
