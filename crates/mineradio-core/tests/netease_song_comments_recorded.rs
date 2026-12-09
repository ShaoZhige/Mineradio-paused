//! 回放 `crates/mineradio-core/tests/fixtures/netease-song-comments-cases.jsonl`。
//!
//! 录制见 `scripts/record-netease-song-comments.js`（`npm run songcomments:check` 守漂移）。
//!
//! 每条用例比对三样：
//! - `calls`：上游 URI / 加密方式 / 明文 data（`rid` 的字符串形态也在里面）；
//! - `result.status` 与 `result.body`：路由回包；
//! - 未登录的 POST 在 JS 里由 `requireLogin(res)` 提前写 401 —— 那一步在 server 层，
//!   core 只保证「调用方已经判过登录」，所以这里用断言把它钉成「零出网」的契约。

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{json, Value};

use mineradio_core::js::js_stringify;
use mineradio_core::netease_playlist_edit::EditResponse;
use mineradio_core::netease_request::{BuiltRequest, NeteaseConfig, RequestSeeds};
use mineradio_core::netease_song_comments::{handle_song_comments, CommentIo, SongCommentRequest};

#[derive(Debug, Clone)]
struct Call {
    uri: String,
    crypto: String,
    data: Value,
}

#[derive(Default)]
struct Stub {
    /// `uri` → 该 uri 的应答队列（按调用顺序取，用完了就一直用最后一条）。
    responses: HashMap<String, Vec<Value>>,
    taken: HashMap<String, usize>,
    calls: Vec<Call>,
}

impl Stub {
    fn take(&mut self, uri: &str) -> Value {
        let index = self.taken.entry(uri.to_string()).or_insert(0);
        let list = self
            .responses
            .get(uri)
            .cloned()
            .unwrap_or_else(|| panic!("录制脚本里没有 {uri}"));
        let picked = list
            .get(*index)
            .or_else(|| list.last())
            .cloned()
            .unwrap_or_else(|| json!({}));
        *index += 1;
        picked
    }
}

struct Harness {
    stub: RefCell<Stub>,
}

fn seeds() -> RequestSeeds {
    RequestSeeds {
        now_ms: 1_767_225_600_000.0,
        anonymous_token: "anon".to_string(),
        device_id: Some("dev".to_string()),
        wnmcid: "wnm".to_string(),
        ntes_nuid_hex: "ab".repeat(16),
        nmtid_hex: "cd".repeat(16),
        request_id_random: 0.25,
        weapi_secret_key: "secret".to_string(),
    }
}

impl CommentIo for Harness {
    fn seeds(&self) -> RequestSeeds {
        seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn send(&self, built: &BuiltRequest) -> Result<EditResponse, String> {
        let uri = uri_tail(&built.url);
        let call = Call {
            uri: built.url.clone(),
            crypto: built.crypto.clone(),
            data: module_data(built),
        };
        let answer = {
            let mut stub = self.stub.borrow_mut();
            stub.calls.push(call);
            stub.take(&uri)
        };
        if let Some(thrown) = answer.get("throwAnswer") {
            return Err(thrown.to_string());
        }
        let status = answer.get("status").and_then(Value::as_i64).unwrap_or(200);
        let body = answer.get("body").cloned().unwrap_or_else(|| json!({}));
        Ok(EditResponse { status, body })
    }
}

/// `built.payload` 里 `build_request` 自己补的三个键（见 `netease_subscribe_recorded`）。
fn module_data(built: &BuiltRequest) -> Value {
    let mut data = built.payload.clone();
    if let Value::Object(fields) = &mut data {
        fields.remove("e_r");
        fields.remove("csrf_token");
        fields.remove("header");
    }
    data
}

/// `https://music.163.com/weapi/resource/comments/add` → `/api/resource/comments/add`。
fn uri_tail(url: &str) -> String {
    let path = match url.split_once("://") {
        Some((_, rest)) => match rest.find('/') {
            Some(index) => &rest[index..],
            None => "",
        },
        None => url,
    };
    let path = path.split('?').next().unwrap_or("");
    for prefix in ["/weapi", "/eapi", "/linuxapi", "/api"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return format!("/api{rest}");
        }
    }
    path.to_string()
}

/// 解析 fixture 行里的 query 串（`/api/song/comments?id=1001`）。
fn parse_query(query: &str) -> (String, serde_json::Map<String, Value>) {
    let (path, rest) = match query.split_once('?') {
        Some((path, rest)) => (path.to_string(), rest),
        None => (query.to_string(), ""),
    };
    let mut params = serde_json::Map::new();
    for (key, value) in url::form_urlencoded::parse(rest.as_bytes()) {
        // `URLSearchParams` 是「后者覆盖前者」。
        params.insert(key.to_string(), Value::from(value.to_string()));
    }
    (path, params)
}

fn cases() -> Vec<Value> {
    let text = include_str!("fixtures/netease-song-comments-cases.jsonl");
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 行不是合法 JSON"))
        .collect()
}

#[test]
fn recorded_cases_match_the_javascript() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cases = cases();
    assert!(cases.len() >= 10, "用例太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().unwrap_or("<无名>");
        let method = case["method"].as_str().unwrap_or("GET");
        let body = case.get("body").cloned().unwrap_or_else(|| json!({}));
        let login = case
            .get("login")
            .and_then(|value| value.get("loggedIn"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (_, query) = parse_query(case["query"].as_str().unwrap_or(""));
        let expected_status = case["result"]["status"].as_i64().unwrap_or(0);
        let expected_body = case["result"]["body"].clone();

        // JS 的 `requireLogin(res)`：未登录的 POST 直接 401，核心逻辑一次都不跑。
        if method == "POST" && !login {
            assert_eq!(expected_status, 401, "{name}：未登录应是 401");
            assert_eq!(expected_body["error"], json!("LOGIN_REQUIRED"), "{name}");
            assert_eq!(
                case["calls"].as_array().map(Vec::len).unwrap_or(0),
                0,
                "{name}：未登录不该出网"
            );
            continue;
        }

        let mut stub = Stub::default();
        if let Some(script) = case["script"].as_object() {
            for (uri, entry) in script {
                stub.responses.insert(uri.clone(), vec![entry.clone()]);
            }
        }
        let harness = Harness {
            stub: RefCell::new(stub),
        };

        let cookie = case["cookie"].as_str().unwrap_or("");
        let request = SongCommentRequest {
            post: method == "POST",
            body: &body,
            query: &query,
            cookie,
        };
        let (actual_body, actual_status) =
            runtime.block_on(handle_song_comments(&harness, &request));

        assert_eq!(
            actual_status as i64,
            expected_status,
            "{name}：状态码不一致 —— {}",
            js_stringify(&actual_body)
        );
        assert_eq!(
            js_stringify(&actual_body),
            js_stringify(&expected_body),
            "{name}：回包不一致"
        );

        let recorded_calls: Vec<Value> = case["calls"].as_array().cloned().unwrap_or_default();
        let actual_calls = harness.stub.borrow().calls.clone();
        assert_eq!(
            actual_calls.len(),
            recorded_calls.len(),
            "{name}：出网次数不一致（{} vs {}）",
            actual_calls.len(),
            recorded_calls.len()
        );
        for (index, (actual, expected)) in
            actual_calls.iter().zip(recorded_calls.iter()).enumerate()
        {
            assert_eq!(
                uri_tail(&actual.uri),
                expected["uri"].as_str().unwrap_or(""),
                "{name}：第 {index} 次 URI"
            );
            assert_eq!(
                &actual.crypto, &expected["crypto"],
                "{name}：第 {index} 次加密方式"
            );
            let expected_data = expected["data"].clone();
            if !expected_data.is_null() {
                assert_eq!(
                    js_stringify(&actual.data),
                    js_stringify(&expected_data),
                    "{name}：第 {index} 次 data"
                );
            }
        }
    }
}
