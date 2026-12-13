//! 汽水「我的歌单 + 歌单详情」两读的回放。
//!
//! fixture 由 `scripts/record-qishui-library.js` 从**真模块**
//! （`server/qishui-api.js`）录出：patch `https.request`，按用例喂上游应答，
//! 记录真模块发出的每个请求与最终应答。
//!
//! 每条 fixture 行：
//!
//! * `args` —— 路由层原样传进来的参数（`playlist/tracks` 的 `id`，可能带 `qishui:` 前缀）；
//! * `cookie` —— `.qishui-cookie` 文件原文；
//! * `status` —— 录制时 `getQishuiStatus(cookie)` 的应答，Rust 侧直接当输入；
//! * `upstreams` —— 上游计划（`{url, body, status?, bodyIncludes?}`），按顺序消费；
//! * `requests` —— 真模块实际发出的请求；
//! * `result` —— 真模块的应答。
//!
//! `status` 里含 `tokenFile`、`signatureBridge` 这类宿主字段，原样入 fixture 当输入更省事，
//! 也避免测试依赖跑测试这台机器上有没有登录态。

use std::sync::Mutex;

use mineradio_core::qishui_library::{
    enrich_status, handle_playlist_tracks, handle_user_playlists, QishuiIoError,
    QishuiLibraryCache, QishuiLibraryIo, QishuiRequest,
};
use serde_json::{json, Value};

/// 录制时的固定时钟：`scripts/record-qishui-library.js` 里写死 `Date.now()`。
const FIXED_NOW: f64 = 1_735_689_600_000.0;

fn load_cases() -> Vec<Value> {
    let text = include_str!("fixtures/qishui-library-cases.jsonl");
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 行不是合法 JSON"))
        .collect()
}

fn text(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| value.to_string())
}

fn request_record(request: &QishuiRequest) -> Value {
    let mut headers = serde_json::Map::new();
    for (name, value) in &request.headers {
        headers.insert(name.clone(), Value::String(value.clone()));
    }
    json!({
        "url": request.url,
        "method": request.method,
        "headers": Value::Object(headers),
        "body": request.body.clone().map(Value::String).unwrap_or(Value::Null),
    })
}

/// 顺序消费 fixture 里的上游计划，并记下实际请求。
struct ScriptedIo {
    plan: Vec<Value>,
    used: Mutex<Vec<bool>>,
    requests: Mutex<Vec<Value>>,
}

impl ScriptedIo {
    fn new(case: &Value) -> Self {
        let plan = case["upstreams"].as_array().cloned().unwrap_or_default();
        Self {
            used: Mutex::new(vec![false; plan.len()]),
            requests: Mutex::new(Vec::new()),
            plan,
        }
    }

    fn take(&self, url: &str, body: Option<&str>) -> Result<(f64, String), String> {
        let mut used = self.used.lock().expect("上游计划锁被毒化");
        for (index, entry) in self.plan.iter().enumerate() {
            if used[index] {
                continue;
            }
            let want = entry["url"].as_str().unwrap_or_default();
            if !url.contains(want) {
                continue;
            }
            if let Some(needle) = entry["bodyIncludes"].as_str() {
                if !body.unwrap_or_default().contains(needle) {
                    continue;
                }
            }
            used[index] = true;
            let status = entry["status"].as_f64().unwrap_or(200.0);
            return Ok((
                status,
                entry["body"].as_str().unwrap_or_default().to_string(),
            ));
        }
        Err(format!("没有录制到这条上游：{url}"))
    }
}

impl QishuiLibraryIo for ScriptedIo {
    async fn request_json(&self, request: &QishuiRequest) -> Result<Value, QishuiIoError> {
        self.requests
            .lock()
            .expect("请求记录锁被毒化")
            .push(request_record(request));
        let (status, body) =
            self.take(&request.url, request.body.as_deref())
                .map_err(|message| QishuiIoError {
                    message,
                    status: None,
                    code: None,
                })?;
        if status >= 400.0 {
            return Err(QishuiIoError {
                message: format!("HTTP {}", status as i64),
                status: Some(status),
                code: None,
            });
        }
        serde_json::from_str(&body).map_err(|error| QishuiIoError {
            message: error.to_string(),
            status: None,
            code: None,
        })
    }
}

fn assert_requests(case: &Value, io: &ScriptedIo) {
    let actual = io.requests.lock().expect("请求记录锁被毒化").clone();
    let expected = case["requests"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        actual.len(),
        expected.len(),
        "{}：请求条数不一致",
        case["name"]
    );
    for (index, (actual, expected)) in actual.iter().zip(expected.iter()).enumerate() {
        assert_eq!(
            text(&actual["method"]),
            text(&expected["method"]),
            "{}:第 {} 条的 method",
            case["name"],
            index
        );
        assert_eq!(
            text(&actual["url"]),
            text(&expected["url"]),
            "{}:第 {} 条的 url",
            case["name"],
            index
        );
        assert_eq!(
            &actual["headers"], &expected["headers"],
            "{}:第 {} 条的 headers",
            case["name"], index
        );
        assert_eq!(
            &actual["body"], &expected["body"],
            "{}:第 {} 条的 body",
            case["name"], index
        );
    }
}

async fn run_case(case: &Value) {
    let io = ScriptedIo::new(case);
    let cache = QishuiLibraryCache::new();
    let cookie = case["cookie"].as_str().unwrap_or_default();
    let status = &case["status"];
    let outcome = match case["handler"].as_str().unwrap_or_default() {
        "user-playlists" => Ok(handle_user_playlists(&io, cookie, status, &cache, FIXED_NOW).await),
        "playlist-tracks" => {
            let args = case["args"].as_array().cloned().unwrap_or_default();
            let playlist_id = args.first().cloned().unwrap_or(Value::Null);
            let opts = args.get(1).cloned().unwrap_or(Value::Null);
            handle_playlist_tracks(&io, &playlist_id, &opts, cookie, status, &cache, FIXED_NOW)
                .await
        }
        other => panic!("未知 handler：{other}"),
    };
    let result = &case["result"];
    if result["ok"].as_bool().unwrap_or(false) {
        let value = outcome
            .unwrap_or_else(|error| panic!("{}：Rust 报错而 JS 成功：{error:?}", case["name"]));
        assert_eq!(&value, &result["value"], "{}：应答不一致", case["name"]);
    } else {
        let error = outcome.expect_err("JS 抛错但 Rust 成功");
        assert!(!error.message.is_empty(), "{}：错误文案为空", case["name"]);
    }
    assert_requests(case, &io);
}

#[tokio::test]
async fn replay_qishui_library_fixtures() {
    let cases = load_cases();
    assert!(!cases.is_empty(), "fixture 为空");
    for case in &cases {
        run_case(case).await;
    }
}

/// `/api/qishui/status` 的 profile 增强：已登录时把 web library 的昵称/头像并进状态，
/// 且增强不管成功失败都不能把 `loggedIn` 改成 false。
#[tokio::test]
async fn enrich_status_merges_profile_from_web_library() {
    let cases = load_cases();
    let case = cases
        .iter()
        .find(|case| {
            case["handler"].as_str() == Some("user-playlists")
                && case["result"]["ok"].as_bool() == Some(true)
        })
        .expect("fixture 里至少有一条 user-playlists 成功用例");
    let io = ScriptedIo::new(case);
    let cache = QishuiLibraryCache::new();
    let cookie = case["cookie"].as_str().unwrap_or_default();
    let status = case["status"].clone();
    let enriched = enrich_status(&io, cookie, status, &cache, FIXED_NOW).await;

    let profile = &case["result"]["value"]["profile"];
    assert_eq!(
        enriched["nickname"], profile["nickname"],
        "昵称应与 web library 的 profile 一致"
    );
    assert_eq!(
        enriched["avatar"], profile["avatar"],
        "头像应与 web library 的 profile 一致"
    );
    assert_eq!(enriched["profileReady"], json!(true));
    assert_eq!(enriched["sessionValidated"], json!(true));
    assert_eq!(
        enriched["loggedIn"],
        json!(true),
        "增强不得把已登录改成未登录"
    );
}
