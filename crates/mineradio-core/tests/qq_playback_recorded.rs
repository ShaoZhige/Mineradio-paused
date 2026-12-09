//! `/api/qq/song/url`、`/api/qq/lyric`、`/api/qq/song/comments` 的回放。
//!
//! fixture 由 `scripts/record-qq-playback.js` 产出：切 `handleQQSongUrl` /
//! `handleQQLyric` / `handleQQSongComments` 及其依赖，桩替换 `requestText` /
//! `qqGetJSON` / `qqMusicRequest` / `probePlaybackAudioUrl`。
//!
//! 与另外两份 QQ 回放的区别有两点：
//!
//! 1. **探测调用也是契约**：`probeCalls` 记下每次探测的 URL 与超时。guid 由
//!    `Math.random()` 固定、探测预算由 `Date.now()` 固定，所以这组值可以钉死。
//! 2. **请求体逐字节比对**：vkey 的 `songmid[]` 会按候选数重复、`filename[]` 的顺序
//!    决定「先试哪个音质」，键序也照 JS 原样 —— 差一个键位，线上表现就是另一首歌。

use mineradio_core::qq_playback::{
    handle_qq_lyric, handle_qq_song_comments, handle_qq_song_url, QqHttpCall, QqPlaybackIo,
};
use serde_json::{Map, Value};
use std::cell::Cell;

fn load() -> Vec<Value> {
    let text = include_str!("fixtures/qq-playback-cases.jsonl");
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 与录制脚本里的 `__route` 同一条规则。
fn route_of(call: &QqHttpCall) -> String {
    let query = |key: &str| -> String {
        call.url
            .split('?')
            .nth(1)
            .unwrap_or_default()
            .split('&')
            .find_map(|pair| {
                let mut parts = pair.splitn(2, '=');
                let name = parts.next()?;
                if name == key {
                    Some(parts.next().unwrap_or("").to_string())
                } else {
                    None
                }
            })
            .unwrap_or_default()
    };
    if call.url.contains("musicu.fcg") {
        let payload: Value =
            serde_json::from_str(call.body.as_deref().unwrap_or("")).unwrap_or(Value::Null);
        if let Some(block) = payload.get("req_0") {
            if block.get("method").and_then(Value::as_str) == Some("CgiGetVkey") {
                return "vkey".to_string();
            }
        }
        if payload.get("lyric").is_some() {
            return "lyric-musicu".to_string();
        }
        if let Some(songinfo) = payload.get("songinfo") {
            let mid = songinfo
                .get("param")
                .and_then(|param| param.get("song_mid"))
                .and_then(Value::as_str)
                .unwrap_or("");
            return format!("songdetail:{mid}");
        }
        return "musicu:?".to_string();
    }
    if call.url.contains("fcg_query_lyric_new") {
        return format!("lyric-legacy:{}", query("songmid"));
    }
    if call.url.contains("fcg_global_comment_h5") {
        return format!("comments:{}:{}", query("topid"), query("pagenum"));
    }
    "unknown".to_string()
}

/// 造一条「实际发出的请求」记录，形状与 fixture 的 `requests[i]` 一致（去掉 `route`）。
fn record_of(call: &QqHttpCall) -> Value {
    let mut headers = Map::new();
    for (key, value) in &call.headers {
        headers.insert(key.clone(), Value::String(value.clone()));
    }
    let mut map = Map::new();
    map.insert("url".to_string(), Value::String(call.url.clone()));
    map.insert("method".to_string(), Value::String(call.method.to_string()));
    map.insert("headers".to_string(), Value::Object(headers));
    map.insert(
        "body".to_string(),
        match &call.body {
            Some(body) => Value::String(body.clone()),
            None => Value::Null,
        },
    );
    Value::Object(map)
}

/// 按 fixture 的 `requests` 顺序逐条比对，然后回放该路由的「上游应答」。
struct ScriptedIo {
    case: Value,
    calls: Cell<usize>,
    probes: Cell<usize>,
}

impl ScriptedIo {
    fn new(case: &Value) -> Self {
        Self {
            case: case.clone(),
            calls: Cell::new(0),
            probes: Cell::new(0),
        }
    }
}

impl QqPlaybackIo for ScriptedIo {
    async fn http(&self, call: &QqHttpCall) -> Result<String, String> {
        let index = self.calls.get();
        let expected = &self.case["requests"][index];
        assert!(
            !expected.is_null(),
            "多发了请求 #{index}：{} {}",
            call.method,
            call.url
        );
        let expected_route = expected["route"].as_str().unwrap_or("");
        assert_eq!(
            route_of(call),
            expected_route,
            "请求 #{index} 的路由不符（实际 URL：{}）",
            call.url
        );
        let mut expected_record = expected.clone();
        if let Some(map) = expected_record.as_object_mut() {
            map.remove("route");
        }
        assert_eq!(
            record_of(call),
            expected_record,
            "请求 #{index}（{expected_route}）与录制不一致"
        );
        self.calls.set(index + 1);

        let plan = &self.case["upstreams"][expected_route];
        if plan.is_null() {
            return Err(format!("no script for {expected_route}"));
        }
        if let Some(error) = plan["error"].as_str() {
            return Err(error.to_string());
        }
        if let Some(status) = plan["status"].as_i64() {
            if status >= 400 {
                return Err(format!("HTTP {status}"));
            }
        }
        if let Some(text) = plan["text"].as_str() {
            return Ok(text.to_string());
        }
        Ok(serde_json::to_string(&plan["json"]).unwrap_or_else(|_| "null".to_string()))
    }

    async fn probe_audio(&self, url: &str, timeout_ms: i64) -> Value {
        let index = self.probes.get();
        let expected = &self.case["probeCalls"][index];
        assert!(
            !expected.is_null(),
            "多做了探测 #{index}：{url} ({timeout_ms}ms)"
        );
        let actual = serde_json::json!({ "url": url, "timeoutMs": timeout_ms });
        assert_eq!(&actual, expected, "探测 #{index} 与录制不一致");
        self.probes.set(index + 1);
        self.case["probes"][index].clone()
    }

    fn cookie(&self) -> &str {
        // `cookie` 是 `String`，借用生命周期够用；这里用 `Box::leak` 反而脏，
        // 直接读 case 里的字符串切片。
        self.case["cookie"].as_str().unwrap_or("")
    }

    fn now_ms(&self) -> i64 {
        self.case["now"].as_i64().unwrap_or(0)
    }

    fn random(&self) -> f64 {
        self.case["random"].as_f64().unwrap_or(0.5)
    }
}

async fn run_case(case: &Value) {
    let io = ScriptedIo::new(case);
    let args = &case["args"];
    let handler = case["handler"].as_str().unwrap();
    let outcome = match handler {
        "handleQQSongUrl" => {
            let hints = if args.get(3).is_some() {
                args[3].clone()
            } else {
                Value::Null
            };
            handle_qq_song_url(
                &io,
                args[0].as_str().unwrap_or(""),
                args[1].as_str().unwrap_or(""),
                args[2].as_str().unwrap_or(""),
                &hints,
            )
            .await
        }
        "handleQQLyric" => handle_qq_lyric(&io, args[0].as_str().unwrap_or(""), &args[1]).await,
        "handleQQSongComments" => {
            handle_qq_song_comments(
                &io,
                args[0].as_str().unwrap_or(""),
                args[1].as_str().unwrap_or(""),
                args[2].as_i64().unwrap_or(20),
                args[3].as_i64().unwrap_or(0),
            )
            .await
        }
        other => panic!("未知 handler：{other}"),
    };
    assert_eq!(
        io.calls.get(),
        case["requests"]
            .as_array()
            .map(|items| items.len())
            .unwrap_or(0),
        "{}：请求条数不符",
        case["name"]
    );
    assert_eq!(
        io.probes.get(),
        case["probeCalls"]
            .as_array()
            .map(|items| items.len())
            .unwrap_or(0),
        "{}：探测条数不符",
        case["name"]
    );

    let expected = &case["result"];
    if expected["ok"].as_bool().unwrap_or(false) {
        assert_eq!(
            outcome.as_ref().ok(),
            Some(&expected["value"]),
            "{}：返回体与录制不一致",
            case["name"]
        );
    } else {
        assert_eq!(
            outcome.err().as_deref(),
            expected["error"].as_str(),
            "{}：错误文本与录制不一致",
            case["name"]
        );
    }
}

#[tokio::test]
async fn qq_playback_recorded_cases_match_js() {
    let cases = load();
    assert_eq!(cases.len(), 12, "fixture 用例数变了就更新这里的断言");
    for case in &cases {
        run_case(case).await;
    }
}
