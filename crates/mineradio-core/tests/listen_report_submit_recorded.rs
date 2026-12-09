//! `/api/listen/report` 提交层的录制回放测试。
//!
//! fixture 由 `scripts/record-listen-report-submit.js` 生成，包含两块：
//! - `handleCases`：`server.js` 的 `handlePlatformListenReport` 编排。出网全部打桩，
//!   回放里只比对「结果对象 / 异常 / journal 落盘内容 / scrobble 的 logs 原文」。
//! - `qishuiCases`：`handleQishuiReportRecentlyPlayed` 的请求构造（URL 参数顺序、
//!   header 顺序与取值、Content-Length、6500ms 超时）以及 `qishuiPcStatusError`
//!   的错误码/文案。
//!
//! 时间固定成 `frozenNowMs`，所以 journal 的 `submittedAt` 与汽水 URL 里的
//! `device_id`/`iid`/`fp` 都可复现。

use std::sync::Mutex;

use mineradio_core::listen_report::{
    build_qishui_recent_play_request, handle_platform_listen_report, qishui_status_error,
    scrobble_logs, ListenJournal, ListenReportIo, QishuiReportRequest, QishuiRequestError,
};
use mineradio_core::netease_playlist_edit::EditResponse;
use mineradio_core::netease_request::{BuiltRequest, NeteaseConfig, RequestSeeds};
use serde_json::{json, Value};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/listen-report-submit-recording.json"))
        .expect("fixture 是合法 JSON")
}

fn fixed_seeds(now_ms: f64) -> RequestSeeds {
    RequestSeeds {
        now_ms,
        anonymous_token: "anon".to_string(),
        device_id: Some("dev".to_string()),
        wnmcid: "wnm".to_string(),
        ntes_nuid_hex: "ab".repeat(16),
        nmtid_hex: "cd".repeat(16),
        request_id_random: 0.25,
        weapi_secret_key: "secret".to_string(),
    }
}

/// JS 的 `===` 对数字不分整数/浮点，这里按 f64 比；对象比键集合，不比顺序。
fn js_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => match (a.as_f64(), b.as_f64()) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        },
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| js_equal(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(key, value)| {
                    b.get(key)
                        .map(|other| js_equal(value, other))
                        .unwrap_or(false)
                })
        }
        _ => left == right,
    }
}

fn error_code(value: &Value) -> Option<String> {
    value
        .get("code")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn error_status(value: &Value) -> Option<f64> {
    value.get("statusCode").and_then(Value::as_f64)
}

struct FakeIo {
    login: Value,
    /// `(HTTP status, body.message)`：模拟 `scrobble` reject 之前拿到的应答。
    scrobble_error: Option<(i64, String)>,
    qishui_error: Option<QishuiRequestError>,
    seeds: RequestSeeds,
    netease_calls: Mutex<Vec<BuiltRequest>>,
    qishui_calls: Mutex<Vec<QishuiReportRequest>>,
}

impl ListenReportIo for FakeIo {
    fn seeds(&self) -> RequestSeeds {
        self.seeds.clone()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn netease_login(&self, _cookie: &str) -> Result<Value, String> {
        Ok(self.login.clone())
    }

    async fn netease(&self, built: &BuiltRequest) -> Result<EditResponse, String> {
        self.netease_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(built.clone());
        match &self.scrobble_error {
            Some((status, message)) => Ok(EditResponse {
                status: *status,
                body: json!({ "code": status, "msg": message }),
            }),
            None => Ok(EditResponse {
                status: 200,
                body: json!({ "code": 200, "data": {} }),
            }),
        }
    }

    async fn qishui(&self, request: &QishuiReportRequest) -> Result<Value, QishuiRequestError> {
        self.qishui_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(request.clone());
        match &self.qishui_error {
            Some(error) => Err(error.clone()),
            None => Ok(json!({ "status_code": 0 })),
        }
    }
}

#[tokio::test]
async fn recorded_handle_platform_listen_report_matches_js() {
    let fixture = fixture();
    let frozen = fixture["frozenNowMs"].as_f64().expect("frozenNowMs");
    let cases = fixture["handleCases"].as_array().expect("handleCases");

    for (index, case) in cases.iter().enumerate() {
        let name = case["name"].as_str().unwrap_or("?");
        let user_cookie = case["userCookie"].as_str().unwrap_or("");
        let qishui_cookie = case["qishuiCookie"].as_str().unwrap_or("");
        let body = &case["body"];
        let expected = &case["result"];
        let expected_error = &case["error"];

        let scrobble_error =
            if error_code(expected_error).as_deref() == Some("NETEASE_SCROBBLE_FAILED") {
                Some((
                    error_status(expected_error).unwrap_or(502.0) as i64,
                    expected_error["message"].as_str().unwrap_or("").to_string(),
                ))
            } else {
                None
            };
        let qishui_error = error_code(expected_error)
            .filter(|code| code.starts_with("QISHUI_"))
            .map(|code| QishuiRequestError {
                message: expected_error["message"].as_str().unwrap_or("").to_string(),
                code: Some(code),
                status_code: error_status(expected_error),
            });

        let io = FakeIo {
            login: case["calls"]["loginResult"].clone(),
            scrobble_error,
            qishui_error,
            seeds: fixed_seeds(frozen),
            netease_calls: Mutex::new(Vec::new()),
            qishui_calls: Mutex::new(Vec::new()),
        };
        let journal_file = std::env::temp_dir().join(format!(
            "mineradio-listen-recording-{index}-{}.json",
            std::process::id()
        ));
        #[allow(clippy::redundant_clone)]
        let journal_value = case["journalBefore"].clone();
        let journal = Mutex::new(ListenJournal::from_value(
            journal_file.clone(),
            json!({ "version": 1, "entries": journal_value }),
        ));

        let result =
            handle_platform_listen_report(&io, &journal, user_cookie, qishui_cookie, body, frozen)
                .await;

        match result {
            Ok(value) => {
                assert!(
                    !expected.is_null(),
                    "{name}: JS 抛了异常，Rust 却返回 {value}"
                );
                assert!(
                    js_equal(&value, expected),
                    "{name}: 返回对象不一致\nrust: {value}\njs:   {expected}"
                );
            }
            Err(error) => {
                assert!(
                    !expected_error.is_null(),
                    "{name}: Rust 抛了异常，JS 却成功：{error:?}"
                );
                assert_eq!(
                    error.message,
                    expected_error["message"].as_str().unwrap_or(""),
                    "{name}: message"
                );
                assert_eq!(error.code, error_code(expected_error), "{name}: code");
                assert_eq!(
                    error.status_code,
                    error_status(expected_error),
                    "{name}: statusCode"
                );
            }
        }

        {
            let guard = journal
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert!(
                js_equal(guard.entries(), &case["journalAfter"]),
                "{name}: journal 不一致\nrust: {}\njs:   {}",
                guard.entries(),
                case["journalAfter"]
            );
        }

        // scrobble 的 `logs` 原文（字段顺序是契约）。
        let scrobble_calls = case["calls"]["scrobble"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let recorded = io
            .netease_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(
            recorded.len(),
            scrobble_calls.len(),
            "{name}: scrobble 调用次数"
        );
        for call in &scrobble_calls {
            let logs = call["logs"].as_str().expect("录制的 scrobble logs");
            let actual = scrobble_logs(
                call["id"].as_str().unwrap_or(""),
                &call["sourceid"],
                call["time"].as_f64().unwrap_or(0.0),
            );
            assert_eq!(
                actual,
                Value::String(logs.to_string()),
                "{name}: scrobble logs"
            );
        }
        if let Some(call) = scrobble_calls.first() {
            if let Some(cookie) = call["cookie"].as_str() {
                let built = recorded.first().expect("scrobble 已调用");
                let header = built.cookie.to_header_string();
                if cookie.contains("MUSIC_U") {
                    assert!(
                        header.contains("MUSIC_U"),
                        "{name}: scrobble cookie 丢失：{header:?}"
                    );
                }
            }
        }

        let qishui_calls = case["calls"]["qishui"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let logged_qishui = io
            .qishui_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(
            logged_qishui.len(),
            qishui_calls.len(),
            "{name}: qishui 调用次数"
        );
        for (call, request) in qishui_calls.iter().zip(logged_qishui.iter()) {
            let track_id = call["trackId"].as_str().unwrap_or("");
            if !track_id.is_empty() {
                assert!(
                    request.body.contains(&format!("\"id\":\"{track_id}\"")),
                    "{name}: 汽水请求体没带 track id：{}",
                    request.body
                );
            }
        }

        let _ = std::fs::remove_file(journal_file);
    }
}

#[tokio::test]
async fn recorded_qishui_recent_play_request_matches_js() {
    let fixture = fixture();
    let frozen = fixture["frozenNowMs"].as_f64().expect("frozenNowMs");
    let base = fixture["frozenBase"].as_str().expect("frozenBase");
    let cases = fixture["qishuiCases"].as_array().expect("qishuiCases");

    for case in cases {
        let name = case["name"].as_str().unwrap_or("?");
        let track_id = &case["trackId"];
        let cookie = case["cookie"].as_str().unwrap_or("");
        let requests = case["requests"].as_array().cloned().unwrap_or_default();
        let expected_error = &case["error"];

        let built = build_qishui_recent_play_request(track_id, cookie, base, frozen);

        if requests.is_empty() {
            let error = built.expect_err(&format!("{name}: 应当构造失败"));
            assert_eq!(
                error.message,
                expected_error["message"].as_str().unwrap_or(""),
                "{name}: message"
            );
            assert_eq!(error.code, error_code(expected_error), "{name}: code");
            assert_eq!(
                error.status_code,
                error_status(expected_error),
                "{name}: statusCode"
            );
        } else {
            let request = built.unwrap_or_else(|_| panic!("{name}: 应当构造成功"));
            let recorded = &requests[0];
            assert_eq!(
                request.url,
                recorded["url"].as_str().unwrap_or(""),
                "{name}: url"
            );
            assert_eq!(
                request.body,
                recorded["body"].as_str().unwrap_or(""),
                "{name}: body"
            );
            assert_eq!(request.timeout_ms, 6500, "{name}: timeout");
            let order: Vec<String> = recorded["headerOrder"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            let actual_order: Vec<String> =
                request.headers.iter().map(|(key, _)| key.clone()).collect();
            assert_eq!(actual_order, order, "{name}: header 顺序");
            let headers = recorded["headers"].as_object().cloned().unwrap_or_default();
            for (key, value) in &request.headers {
                let expected = headers
                    .get(key)
                    .unwrap_or_else(|| panic!("{name}: 少录制了 header {key}"));
                let expected_text = match expected {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                assert_eq!(value, &expected_text, "{name}: header {key} 不一致");
            }
        }

        // `qishuiPcStatusError`：非 0 的 status_code / error_code 的错误码与文案。
        // 只有「请求已经发出去之后拿到的应答」才走这段；缺 track id 是构造期直接抛错。
        if let Some(response) = case.get("response").filter(|value| value.is_object()) {
            let status_error = expected_error["code"]
                .as_str()
                .map(|code| code.starts_with("QISHUI_PC_API_"))
                .unwrap_or(false);
            if status_error {
                let actual = qishui_status_error(response, "QISHUI_RECENT_PLAY_REPORT_FAILED");
                let actual = actual.unwrap_or_else(|| panic!("{name}: 应当有 status error"));
                assert_eq!(
                    actual.message,
                    expected_error["message"].as_str().unwrap_or(""),
                    "{name}: status error message"
                );
                assert_eq!(
                    actual.code,
                    error_code(expected_error),
                    "{name}: status error code"
                );
                assert_eq!(
                    actual.status_code,
                    error_status(expected_error),
                    "{name}: status error statusCode"
                );
            }
        }
    }
}
