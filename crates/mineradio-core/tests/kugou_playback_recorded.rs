//! `/api/kugou/song/url` 的回放：`scripts/record-kugou-playback.js` 的产物。
//!
//! 录制器直接 patch `https.request` 跑真实的 `handleKugouSongUrl`，所以这里
//! 要钉住的不只是返回体，还有**尝试顺序**：guest 先 web、member-track 直接早退、
//! 登录态先 roleinfo 再 h5、h5 失败后 web→mobile→gateway→web 重试。
//!
//! 上游应答按「策略」存在 fixture 的 `upstreams` 里；路由键由本文件与录制器
//! 各实现一份（host + UA 区分 h5/gateway），两边必须一致。

use std::cell::Cell;

use mineradio_core::kugou_login::{KugouLoginIo, KugouRequest};
use mineradio_core::kugou_playback::{handle_kugou_song_url, KugouPlaybackState};
use serde_json::{Map, Value};

const GATEWAY_UA: &str = "Android15-1070-11083-46-0-DiscoveryDRADProtocol-wifi";

fn load() -> Vec<Value> {
    include_str!("fixtures/kugou-playback-cases.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn header<'a>(request: &'a KugouRequest, name: &str) -> &'a str {
    request.header(name).unwrap_or("")
}

/// 与录制脚本 `routeOf` 同一条规则。
fn route_of(request: &KugouRequest) -> String {
    if request.url.contains("vip.kugou.com/recharge/roleinfo") {
        return "roleinfo".to_string();
    }
    if request.url.contains("m.kugou.com/app/i/getSongInfo.php") {
        return "mobile".to_string();
    }
    if request.url.contains("wwwapiretry.kugou.com") {
        return "web-retry".to_string();
    }
    if request.url.contains("wwwapi.kugou.com") {
        return "web".to_string();
    }
    if request.url.contains("gateway.kugou.com/v5/url") {
        return if header(request, "User-Agent") == GATEWAY_UA {
            "gateway".to_string()
        } else {
            "h5".to_string()
        };
    }
    "unknown".to_string()
}

/// 形状与 fixture 的 `requests[i]` 一致（去掉 `route`）。
fn record_of(request: &KugouRequest) -> Value {
    let mut headers = Map::new();
    for (key, value) in &request.headers {
        headers.insert(key.clone(), Value::String(value.clone()));
    }
    let mut map = Map::new();
    map.insert("url".to_string(), Value::String(request.url.clone()));
    map.insert("method".to_string(), Value::String(request.method.clone()));
    map.insert("headers".to_string(), Value::Object(headers));
    map.insert(
        "body".to_string(),
        match &request.body {
            Some(body) => Value::String(body.clone()),
            None => Value::Null,
        },
    );
    if let Some(timeout) = request.timeout_ms {
        map.insert("timeoutMs".to_string(), Value::from(timeout));
    }
    Value::Object(map)
}

struct ScriptedIo {
    case: Value,
    calls: Cell<usize>,
}

impl ScriptedIo {
    fn new(case: &Value) -> Self {
        Self {
            case: case.clone(),
            calls: Cell::new(0),
        }
    }
}

impl KugouLoginIo for ScriptedIo {
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, String> {
        let index = self.calls.get();
        let expected = &self.case["requests"][index];
        assert!(
            !expected.is_null(),
            "多发了请求 #{index}：{} {}",
            request.method,
            request.url
        );
        let route = route_of(request);
        assert_eq!(
            route,
            expected["route"].as_str().unwrap_or(""),
            "请求 #{index} 的路由不符（实际 URL：{}）",
            request.url
        );
        let mut expected_record = expected.clone();
        if let Some(map) = expected_record.as_object_mut() {
            map.remove("route");
        }
        assert_eq!(
            record_of(request),
            expected_record,
            "请求 #{index}（{route}）与录制不一致"
        );
        self.calls.set(index + 1);

        let upstream = &self.case["upstreams"][route.as_str()];
        if upstream.is_null() {
            return Err(format!("no script for {route}"));
        }
        if let Some(status) = upstream["status"].as_i64() {
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
        }
        let body = upstream["body"].as_str().unwrap_or("null");
        serde_json::from_str(body).map_err(|error| format!("坏 fixture：{error}"))
    }
}

async fn run_case(case: &Value) {
    let io = ScriptedIo::new(case);
    let state = KugouPlaybackState::new();
    let cookie = case["cookie"].as_str().unwrap_or("");
    let now = case["now"].as_f64().unwrap_or(0.0);
    let result = handle_kugou_song_url(&io, &case["params"], cookie, now, &state).await;

    assert_eq!(
        io.calls.get(),
        case["requests"]
            .as_array()
            .map(|items| items.len())
            .unwrap_or(0),
        "{}：请求条数不符",
        case["name"]
    );
    let expected = &case["result"];
    assert!(
        expected["ok"].as_bool().unwrap_or(false),
        "{}：录制结果是错误？",
        case["name"]
    );
    assert_eq!(
        result, expected["value"],
        "{}：返回体与录制不一致",
        case["name"]
    );
}

#[tokio::test]
async fn kugou_playback_recorded_cases_match_js() {
    let cases = load();
    assert_eq!(cases.len(), 8, "fixture 用例数变了就更新这里的断言");
    for case in &cases {
        run_case(case).await;
    }
}
