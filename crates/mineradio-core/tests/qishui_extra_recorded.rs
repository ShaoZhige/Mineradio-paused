//! 汽水剩余路由（搜索 / 推荐流 / 评论 / 歌词 / 播放地址 / 收藏动作）的回放。
//!
//! fixture 由 `scripts/record-qishui-extra.js` 从**真模块**（`server/qishui-api.js`）录出：
//! patch `https.request`，按用例喂上游应答，记录真模块发出的每个请求与最终应答。
//!
//! 已知有意偏差（见 `crates/mineradio-core/src/qishui_extra.rs` 模块头）：
//! token / public-search / track_v2 原生签名分支没有移植，相应用例不进 fixture。

use std::sync::Mutex;

use mineradio_core::qishui_extra::{
    handle_check_tracks_liked, handle_comments, handle_feed, handle_lyric,
    handle_playlist_add_song, handle_search, handle_set_track_liked, handle_song_url,
    QishuiExtraCache,
};
use mineradio_core::qishui_library::{
    QishuiIoError, QishuiLibraryCache, QishuiLibraryIo, QishuiRequest,
};
use serde_json::{json, Value};

/// 录制时的固定时钟：`scripts/record-qishui-extra.js` 里写死 `Date.now()`。
const FIXED_NOW: f64 = 1_735_689_600_000.0;

fn load_cases() -> Vec<Value> {
    let text = include_str!("fixtures/qishui-extra-cases.jsonl");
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

fn normalized_headers(value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        return value.clone();
    };
    let mut out = serde_json::Map::new();
    for (name, value) in map {
        let text = match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        out.insert(name.clone(), Value::String(text));
    }
    Value::Object(out)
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
            normalized_headers(&actual["headers"]),
            normalized_headers(&expected["headers"]),
            "{}:第 {} 条的 headers",
            case["name"],
            index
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
    let cache = QishuiExtraCache::new();
    let library_cache = QishuiLibraryCache::new();
    let cookie = case["cookie"].as_str().unwrap_or_default();
    let status = &case["status"];
    let args = case["args"].as_array().cloned().unwrap_or_default();
    let arg = |index: usize| args.get(index).cloned().unwrap_or(Value::Null);
    let outcome = match case["handler"].as_str().unwrap_or_default() {
        "search" => {
            handle_search(
                &io,
                cookie,
                status,
                &arg(0),
                &arg(1),
                &arg(2),
                &cache,
                FIXED_NOW,
            )
            .await
        }
        "feed" => handle_feed(&io, cookie, &arg(0), &library_cache, &cache, FIXED_NOW).await,
        "comments" => {
            let opts = arg(1);
            handle_comments(
                &io,
                cookie,
                &text(&arg(0)),
                opts.get("limit").unwrap_or(&Value::Null),
                opts.get("cursor").unwrap_or(&Value::Null),
                FIXED_NOW,
            )
            .await
        }
        "lyric" => handle_lyric(&io, &text(&arg(0)), &cache, FIXED_NOW).await,
        "song-url" => handle_song_url(&io, cookie, &arg(0), FIXED_NOW).await,
        "like-check" => {
            handle_check_tracks_liked(&io, cookie, &arg(0), &library_cache, FIXED_NOW).await
        }
        "set-liked" => {
            handle_set_track_liked(&io, cookie, &text(&arg(0)), &arg(1), FIXED_NOW).await
        }
        "playlist-add-song" => {
            handle_playlist_add_song(&io, cookie, &text(&arg(0)), &arg(1), FIXED_NOW).await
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
async fn replay_qishui_extra_fixtures() {
    let cases = load_cases();
    assert!(!cases.is_empty(), "fixture 为空");
    for case in &cases {
        run_case(case).await;
    }
}
