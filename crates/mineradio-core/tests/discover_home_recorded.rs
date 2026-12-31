//! `/api/discover/home`（网易云首页推荐）的回放。
//!
//! fixture 由 `scripts/record-discover-home.js` 产出：切 `handleDiscoverHome` 与四个
//! 映射函数原文，桩替换 `getLoginInfo` 与三条上游。

use mineradio_core::discover_home::{
    discover_home, discover_user, map_discover_playlist, DiscoverIo, PERSONALIZED_LIMIT,
};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

struct ScriptedIo {
    script: Value,
    calls: std::cell::RefCell<Vec<(&'static str, Option<i64>)>>,
}

impl ScriptedIo {
    fn from_script(script: &Value) -> Self {
        ScriptedIo {
            script: script.clone(),
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }

    async fn answer(&self, op: &'static str, limit: Option<i64>) -> Result<Value, String> {
        self.calls.borrow_mut().push((op, limit));
        let plan = self.script.get(op).cloned().unwrap_or(Value::Null);
        if !plan.is_object() {
            return Err(format!("no script for {op}"));
        }
        if let Some(message) = plan.get("throw").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        Ok(plan.get("body").cloned().unwrap_or(Value::Null))
    }
}

impl DiscoverIo for ScriptedIo {
    async fn personalized(&self, limit: i64) -> Result<Value, String> {
        self.answer("personalized", Some(limit)).await
    }

    async fn recommend_resource(&self) -> Result<Value, String> {
        self.answer("resource", None).await
    }

    async fn recommend_songs(&self) -> Result<Value, String> {
        self.answer("songs", None).await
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

/// 固定时刻 —— fixture 录制时把 `Date.now()` 钉成了 1700000000000。
const NOW: i64 = 1_700_000_000_000;

#[test]
fn discover_home_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/discover-home-cases.jsonl"));
    assert!(cases.len() >= 30, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let script = &case["script"];
        let io = ScriptedIo::from_script(script);

        // `getLoginInfo()` 抛错 → 路由 catch 成 500，`discover_home` 之前就断了。
        let login_plan = script.get("login").cloned().unwrap_or(Value::Null);
        if let Some(message) = login_plan.get("throw").and_then(Value::as_str) {
            assert_eq!(case["result"]["ok"], Value::Bool(false), "{name}：应当抛错");
            assert_eq!(
                case["result"]["error"].as_str().unwrap_or_default(),
                message,
                "{name}：错误文本"
            );
            continue;
        }

        let info = login_plan.get("value").cloned().unwrap_or(Value::Null);
        let logged_in = if login_plan.is_object() && !login_plan.is_null() {
            login_plan
                .get("value")
                .and_then(|value| value.get("loggedIn"))
                .map(|value| value == &Value::Bool(true))
                .unwrap_or(false)
        } else {
            false
        };
        let user = discover_user(&info);
        let actual = run_blocking(discover_home(&io, logged_in, &user, NOW));

        // 请求序列：未登录时 JS 一次都不出网。
        let expected: Vec<(&str, Option<i64>)> = case["requests"]
            .as_array()
            .expect("requests 是数组")
            .iter()
            .filter_map(|entry| match entry["op"].as_str()? {
                "personalized" => Some(("personalized", entry["limit"].as_i64())),
                "resource" => Some(("resource", None)),
                "songs" => Some(("songs", None)),
                _ => None,
            })
            .collect();
        assert_eq!(*io.calls.borrow(), expected, "{name}：上游调用序列");

        match (case["result"]["ok"].as_bool(), actual) {
            (Some(true), Ok(value)) => {
                assert_eq!(value, case["result"]["value"], "{name}：最终应答不符");
            }
            (Some(false), Err(error)) => {
                assert_eq!(
                    error,
                    case["result"]["error"].as_str().unwrap_or_default(),
                    "{name}：错误文本"
                );
            }
            (ok, other) => panic!("{name}：形状不符（fixture ok={ok:?}，Rust={other:?}）"),
        }
    }
}

/// 键序是契约。
#[test]
fn discover_body_keeps_the_js_key_order() {
    let io = ScriptedIo::from_script(&serde_json::json!({
        "personalized": { "body": { "result": [] } },
        "resource": { "body": { "recommend": [] } },
        "songs": { "body": { "data": { "dailySongs": [] } } },
    }));
    let user = serde_json::json!({ "userId": 1, "nickname": "n", "avatar": "a" });
    let body = run_blocking(discover_home(&io, true, &user, NOW)).expect("正常应答");
    let keys: Vec<&str> = body
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "loggedIn",
            "user",
            "dailySongs",
            "dailySongTotal",
            "dailySongsComplete",
            "playlists",
            "podcasts",
            "updatedAt",
        ]
    );
}

/// 未登录形状里多一个 `mode: "starter"`。
#[test]
fn starter_body_has_the_mode_key_before_updated_at() {
    let io = ScriptedIo::from_script(&Value::Null);
    let body = run_blocking(discover_home(&io, false, &Value::Null, NOW)).expect("starter");
    let keys: Vec<&str> = body
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "loggedIn",
            "user",
            "dailySongs",
            "dailySongTotal",
            "dailySongsComplete",
            "playlists",
            "podcasts",
            "mode",
            "updatedAt",
        ]
    );
    assert!(io.calls.borrow().is_empty(), "未登录不该发任何请求");
}

/// 歌单的键序与 `id` 缺席（整键消失）。
#[test]
fn mapped_playlist_keeps_the_js_key_order_and_drops_absent_id() {
    let playlist = map_discover_playlist(&serde_json::json!({ "name": "x" }), "推荐歌单");
    let keys: Vec<&str> = playlist
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "provider",
            "source",
            "type",
            "name",
            "cover",
            "trackCount",
            "playCount",
            "creator",
            "tag",
        ],
        "缺 id 时整键消失"
    );

    let with_id = map_discover_playlist(&serde_json::json!({ "id": 0, "resourceId": 5 }), "t");
    assert_eq!(with_id["id"], serde_json::json!(5), "0 是 falsy → 回退");
}

/// `personalized` 的 `limit` 恒为 8。
#[test]
fn personalized_always_asks_for_eight() {
    assert_eq!(PERSONALIZED_LIMIT, 8);
}
