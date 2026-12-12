//! Spotify 14 条 Web API 路由的回放。
//!
//! fixture 由 `scripts/record-spotify-extra.js` 从**真模块**（`server/spotify-api.js`）录出：
//! 打桩 `withSpotifyPartner`（pathfinder 视为不可用）与令牌刷新，patch `https.request`，
//! 记录真模块发出的每个 Web API 请求与最终应答。
//!
//! 已知有意偏差（见 `crates/mineradio-core/src/spotify_extra.rs` 模块头）：
//! pathfinder 通路与 429 冷却没有移植，相应用例不进 fixture。

use std::sync::Mutex;

use mineradio_core::spotify_extra::{
    handle_album_detail, handle_library_check, handle_library_set, handle_lyric,
    handle_playlist_add_song, handle_playlist_create, handle_playlist_tracks,
    handle_recommendations, handle_search, handle_song_url, handle_user_playlists, SpotifyApiError,
    SpotifyContext, SpotifyGet, SpotifyWebIo, SpotifyWrite,
};
use serde_json::{json, Value};

/// 录制时的固定时钟：`scripts/record-spotify-extra.js` 里写死 `Date.now()`。
const FIXED_NOW: f64 = 1_735_689_600_000.0;

const TEST_PROFILE: &str =
    r#"{"id":"u1","display_name":"Tester","country":"US","product":"premium"}"#;

fn load_cases() -> Vec<Value> {
    let text = include_str!("fixtures/spotify-extra-cases.jsonl");
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 行不是合法 JSON"))
        .collect()
}

/// `encodeURIComponent`：Spotify id 与查询值里出现的字符都在保留集内。
fn encode_uri_component(value: &str) -> String {
    value
        .chars()
        .map(|ch| match ch {
            'A'..='Z'
            | 'a'..='z'
            | '0'..='9'
            | '-'
            | '_'
            | '.'
            | '!'
            | '~'
            | '*'
            | '\''
            | '('
            | ')' => ch.to_string(),
            _ => {
                let mut buf = [0u8; 4];
                ch.encode_utf8(&mut buf)
                    .bytes()
                    .map(|byte| format!("%{byte:02X}"))
                    .collect()
            }
        })
        .collect()
}

fn render_url(path: &str, params: &[(String, String)]) -> String {
    let query: Vec<String> = params
        .iter()
        .map(|(name, value)| {
            format!(
                "{}={}",
                encode_uri_component(name),
                encode_uri_component(value)
            )
        })
        .collect();
    if query.is_empty() {
        format!("https://api.spotify.com{path}")
    } else {
        format!("https://api.spotify.com{path}?{}", query.join("&"))
    }
}

fn error_message(body: &str, status: f64) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| format!("HTTP {}", status as i64))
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

    fn take(&self, path: &str, url: &str, method: &str) -> Result<(f64, String), SpotifyApiError> {
        let mut used = self.used.lock().expect("上游计划锁被毒化");
        for (index, entry) in self.plan.iter().enumerate() {
            if used[index] {
                continue;
            }
            if entry["path"].as_str() != Some(path) {
                continue;
            }
            if let Some(want) = entry["method"].as_str() {
                if want != method {
                    continue;
                }
            }
            if let Some(needle) = entry["urlIncludes"].as_str() {
                if !url.contains(needle) {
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
        Err(SpotifyApiError::new(format!(
            "没有录制到这条上游：{method} {url}"
        )))
    }
}

impl SpotifyWebIo for ScriptedIo {
    async fn get(&self, request: &SpotifyGet) -> Result<Value, SpotifyApiError> {
        let url = render_url(&request.path, &request.params);
        self.requests.lock().expect("请求记录锁被毒化").push(json!({
            "url": url,
            "method": "GET",
            "body": Value::Null,
        }));
        let (status, body) = self.take(&request.path, &url, "GET")?;
        if status >= 400.0 {
            return Err(SpotifyApiError {
                status_code: Some(status as u16),
                message: error_message(&body, status),
                body: Some(body),
                code: None,
                retry_after_ms: None,
            });
        }
        serde_json::from_str(&body).map_err(|_| SpotifyApiError::new("Invalid JSON"))
    }

    async fn send(&self, request: &SpotifyWrite) -> Result<Value, SpotifyApiError> {
        let url = render_url(&request.path, &request.params);
        self.requests.lock().expect("请求记录锁被毒化").push(json!({
            "url": url,
            "method": request.method,
            "body": request.body.clone().unwrap_or(Value::Null),
        }));
        let (status, body) = self.take(&request.path, &url, &request.method)?;
        if status >= 400.0 {
            return Err(SpotifyApiError {
                status_code: Some(status as u16),
                message: error_message(&body, status),
                body: Some(body),
                code: None,
                retry_after_ms: None,
            });
        }
        if body.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&body).map_err(|_| SpotifyApiError::new("Invalid JSON"))
    }
}

fn context(case: &Value) -> SpotifyContext {
    SpotifyContext {
        status: case["status"].clone(),
        profile: serde_json::from_str(TEST_PROFILE).expect("固定资料是合法 JSON"),
        scopes: case["scopes"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|scope| scope.as_str().map(str::to_string))
            .collect(),
        now_ms: FIXED_NOW,
    }
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// 跑一条用例，返回核心层产物（Ok 或错误）。
async fn run_case(case: &Value) -> Result<Value, SpotifyApiError> {
    let io = ScriptedIo::new(case);
    let ctx = context(case);
    let args = case["args"].as_array().cloned().unwrap_or_default();
    let handler = case["handler"].as_str().unwrap_or_default();
    let result: Result<Value, SpotifyApiError> = match handler {
        "search" => Ok(handle_search(
            &io,
            &ctx,
            &string(&args[0]),
            number(&args[1]),
            number(&args[2]),
        )
        .await),
        "recommendations" => Ok(handle_recommendations(&io, &ctx, number(&args[0])).await),
        "user-playlists" => {
            let opts = &args[0];
            Ok(
                handle_user_playlists(&io, &ctx, number(&opts["limit"]), number(&opts["offset"]))
                    .await,
            )
        }
        "playlist-tracks" => {
            let opts = &args[1];
            Ok(handle_playlist_tracks(
                &io,
                &ctx,
                &string(&args[0]),
                number(&opts["limit"]),
                number(&opts["offset"]),
                &string(&opts["market"]),
            )
            .await)
        }
        "album-detail" => {
            let opts = &args[1];
            Ok(handle_album_detail(
                &io,
                &ctx,
                &string(&args[0]),
                number(&opts["limit"]),
                &string(&opts["market"]),
            )
            .await)
        }
        "library-check" => handle_library_check(&io, &string(&args[0]), &args[1]).await,
        "library-set" => handle_library_set(
            &io,
            &ctx,
            &string(&args[0]),
            &args[1],
            args[2].as_bool().unwrap_or(false),
        )
        .await
        .map_err(action_to_api),
        "playlist-add-song" => handle_playlist_add_song(&io, &ctx, &string(&args[0]), &args[1])
            .await
            .map_err(action_to_api),
        "playlist-create" => {
            let opts = &args[1];
            handle_playlist_create(
                &io,
                &ctx,
                &string(&args[0]),
                opts["public"].as_bool().unwrap_or(false),
                &string(&opts["description"]),
            )
            .await
            .map_err(action_to_api)
        }
        "song-url" => Ok(handle_song_url(&args[0])),
        "lyric" => Ok(handle_lyric(&string(&args[0]))),
        other => panic!("fixture 里的 handler 不认识：{other}"),
    };

    let used = io.used.lock().expect("上游计划锁被毒化").clone();
    for (index, hit) in used.iter().enumerate() {
        assert!(
            *hit,
            "[{}] 第 {index} 条上游计划没有被用掉：{}",
            case["name"], io.plan[index]
        );
    }
    assert_requests(case, &io);
    result
}

fn action_to_api(error: mineradio_core::spotify_extra::SpotifyActionError) -> SpotifyApiError {
    SpotifyApiError {
        status_code: Some(error.status_code),
        message: error.message,
        body: None,
        code: None,
        retry_after_ms: None,
    }
}

fn assert_requests(case: &Value, io: &ScriptedIo) {
    let expected = case["requests"].as_array().cloned().unwrap_or_default();
    let actual = io.requests.lock().expect("请求记录锁被毒化").clone();
    assert_eq!(
        actual.len(),
        expected.len(),
        "[{}] 请求条数不对，actual={actual:?}",
        case["name"]
    );
    for (index, (got, want)) in actual.iter().zip(expected.iter()).enumerate() {
        assert_eq!(
            got["url"], want["url"],
            "[{}] 第 {index} 条请求 URL 不对",
            case["name"]
        );
        assert_eq!(
            got["method"], want["method"],
            "[{}] 第 {index} 条请求方法不对",
            case["name"]
        );
        if want["body"].is_object() || want["body"].is_array() {
            assert_eq!(
                normalize(&got["body"]),
                normalize(&want["body"]),
                "[{}] 第 {index} 条请求体不对",
                case["name"]
            );
        }
    }
}

/// 数值统一成 f64 比较（fixture 里 `1` 与 `1.0` 都可能出现）。
fn normalize(value: &Value) -> Value {
    match value {
        Value::Number(_) => json!(value.as_f64().unwrap_or(0.0)),
        Value::Array(items) => Value::Array(items.iter().map(normalize).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, val)| (key.clone(), normalize(val)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn assert_result(case: &Value, actual: Result<Value, SpotifyApiError>) {
    let expected = &case["result"];
    let ok = expected["ok"].as_bool().unwrap_or(false);
    if ok {
        let actual = actual
            .unwrap_or_else(|error| panic!("[{}] 期望 Ok，实际 Err：{error:?}", case["name"]));
        assert_eq!(
            normalize(&actual),
            normalize(&expected["value"]),
            "[{}] 结果不一致",
            case["name"]
        );
        return;
    }
    let error = actual.expect_err(&format!("[{}] 期望 Err，实际 Ok", case["name"]));
    assert_eq!(
        error.code.as_deref(),
        expected["code"].as_str(),
        "[{}] 错误 code 不一致",
        case["name"]
    );
    assert_eq!(
        error.status_code,
        expected["statusCode"].as_u64().map(|value| value as u16),
        "[{}] 错误 statusCode 不一致",
        case["name"]
    );
}

#[tokio::test]
async fn spotify_extra_matches_recorded_cases() {
    let cases = load_cases();
    assert!(!cases.is_empty(), "fixture 为空");
    let mut checked = 0;
    for case in &cases {
        let result = run_case(case).await;
        assert_result(case, result);
        checked += 1;
    }
    assert_eq!(checked, cases.len());
}
