//! `/api/song/url`（网易云取播放地址）的回放。
//!
//! fixture 由 `scripts/record-netease-song-url.js` 产出，**时钟冻在 0**。
//! 探针是桩（返回判定结果而非真字节），魔数判定本身由
//! `netease_playback` 的模块单测逐字节钉着。

use mineradio_core::netease_playback::ProbeResult;
use mineradio_core::netease_song_url::{handle_song_url, SongUrlIo, SongUrlParams, UrlResponse};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

struct ScriptedIo {
    script: Option<Value>,
    calls: std::cell::RefCell<Vec<&'static str>>,
}

impl ScriptedIo {
    fn from_script(script: &Value) -> Self {
        ScriptedIo {
            script: if script.is_null() {
                None
            } else {
                Some(script.clone())
            },
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }

    fn pick(&self, kind: &'static str) -> Result<UrlResponse, String> {
        let seen = {
            let calls = self.calls.borrow();
            calls.iter().filter(|item| **item == kind).count()
        };
        self.calls.borrow_mut().push(kind);
        let Some(script) = &self.script else {
            return Err(format!("no script for {kind}"));
        };
        let Some(raw) = script.get(kind) else {
            return Err(format!("no script for {kind}"));
        };
        let entry = if let Some(list) = raw.as_array() {
            list.get(seen.min(list.len().saturating_sub(1)))
                .cloned()
                .unwrap_or(Value::Null)
        } else {
            raw.clone()
        };
        if let Some(message) = entry.get("throw").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        Ok(UrlResponse {
            body: entry.get("body").cloned().unwrap_or(Value::Null),
            error: None,
        })
    }
}

impl SongUrlIo for ScriptedIo {
    async fn song_url_v1(
        &self,
        _id: &str,
        _level: &str,
        _cookie: &Value,
    ) -> Result<UrlResponse, String> {
        self.pick("song_url_v1")
    }

    async fn song_url(&self, _id: &str, _br: i64, _cookie: &Value) -> Result<UrlResponse, String> {
        self.pick("song_url")
    }

    async fn probe_audio(&self, _url: &str, _budget_ms: f64) -> ProbeResult {
        let seen = {
            let calls = self.calls.borrow();
            calls.iter().filter(|item| **item == "probe").count()
        };
        self.calls.borrow_mut().push("probe");
        let Some(script) = &self.script else {
            return ProbeResult::network_failure("network");
        };
        let Some(raw) = script.get("probe") else {
            return ProbeResult::network_failure("network");
        };
        let entry = if let Some(list) = raw.as_array() {
            list.get(seen.min(list.len().saturating_sub(1)))
                .cloned()
                .unwrap_or(Value::Null)
        } else {
            raw.clone()
        };
        let ok = entry
            .get("ok")
            .map(|value| *value == Value::Bool(true))
            .unwrap_or(false);
        ProbeResult {
            ok,
            status: entry
                .get("status")
                .and_then(Value::as_u64)
                .map(|value| value as u16)
                .unwrap_or(if ok { 200 } else { 0 }),
            bytes: entry
                .get("bytes")
                .and_then(Value::as_u64)
                .map(|value| value as usize)
                .unwrap_or(if ok { 8192 } else { 0 }),
            content_type: String::new(),
            magic: entry
                .get("magic")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if ok {
                        "mp3-id3".to_string()
                    } else {
                        String::new()
                    }
                }),
            reason: entry
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }
    }

    async fn cloudsearch(&self, _keywords: &str, _cookie: &Value) -> Result<UrlResponse, String> {
        self.pick("cloudsearch")
    }

    async fn song_detail(&self, _ids: &str, _cookie: &Value) -> Result<UrlResponse, String> {
        self.pick("song_detail")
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

#[test]
fn song_url_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/netease-song-url-cases.jsonl"));
    assert!(cases.len() >= 10, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let io = ScriptedIo::from_script(&case["script"]);
        let mut query = serde_json::Map::new();
        query.insert("id".to_string(), case["id"].clone());
        query.insert("quality".to_string(), case["quality"].clone());
        if let Some(hints) = case["hints"].as_object() {
            for (key, value) in hints {
                if key == "skipDirect" {
                    query.insert(
                        key.clone(),
                        Value::String(
                            if value == &Value::Bool(true) { "1" } else { "" }.to_string(),
                        ),
                    );
                } else if let Some(text) = value.as_str() {
                    query.insert(key.clone(), Value::String(text.to_string()));
                }
            }
        }
        let params = SongUrlParams::from_query(&query, case["loginInfo"].clone());
        let actual = run_blocking(handle_song_url(&io, &params, 0.0, &Value::Null));

        assert_eq!(
            actual, case["result"]["value"],
            "{name}：最终应答不符\n实际：{actual}"
        );

        // 请求序列（探针也记进去）。
        let expected: Vec<&str> = case["requests"]
            .as_array()
            .expect("requests")
            .iter()
            .filter_map(|item| item["kind"].as_str())
            .collect();
        assert_eq!(&*io.calls.borrow(), &expected, "{name}：请求序列不符");
    }
}

/// 成功应答的键序是契约。
#[test]
fn direct_success_keeps_the_js_key_order() {
    let io = ScriptedIo::from_script(&serde_json::json!({
        "song_url_v1": {
            "body": { "data": [{ "id": 1, "url": "https://x/a.mp3", "br": 320000, "fee": 0, "code": 200 }] }
        },
        "probe": { "ok": true, "magic": "mp3-id3" }
    }));
    let mut query = serde_json::Map::new();
    query.insert("id".to_string(), serde_json::json!("1"));
    query.insert("quality".to_string(), serde_json::json!("hires"));
    let params = SongUrlParams::from_query(&query, serde_json::json!({ "loggedIn": true }));
    let body = run_blocking(handle_song_url(&io, &params, 0.0, &Value::Null));
    let keys: Vec<&str> = body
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
            "url",
            "trial",
            "playable",
            "level",
            "quality",
            "br",
            "requestedQuality",
            "probeStatus",
            "probeBytes",
            "probeMagic",
        ]
    );
}

/// 直连拿到非试听 url 时**不再**找同曲（省一次搜索）。
#[test]
fn direct_success_skips_the_same_track_lookup() {
    let io = ScriptedIo::from_script(&serde_json::json!({
        "song_url_v1": {
            "body": { "data": [{ "id": 1, "url": "https://x/a.mp3", "br": 320000, "fee": 0, "code": 200 }] }
        },
        "probe": { "ok": true }
    }));
    let mut query = serde_json::Map::new();
    query.insert("id".to_string(), serde_json::json!("1"));
    query.insert("name".to_string(), serde_json::json!("晴天"));
    query.insert("artist".to_string(), serde_json::json!("周杰伦"));
    let params = SongUrlParams::from_query(&query, serde_json::json!({ "loggedIn": true }));
    run_blocking(handle_song_url(&io, &params, 0.0, &Value::Null));
    assert!(
        !io.calls.borrow().contains(&"cloudsearch"),
        "直连成功不该再搜"
    );
}

/// 探针拒绝所有 url 时，`probeFailures` 会带上每档的原因。
#[test]
fn probe_failures_are_reported() {
    let io = ScriptedIo::from_script(&serde_json::json!({
        "song_url_v1": [
            { "body": { "data": [{ "id": 1, "url": "https://x/a.mp3", "br": 0, "fee": 0, "code": 200 }] } },
            { "body": { "data": [{ "id": 1, "url": "https://x/b.mp3", "br": 0, "fee": 0, "code": 200 }] } },
            { "body": { "data": [{ "id": 1, "url": "https://x/c.mp3", "br": 0, "fee": 0, "code": 200 }] } },
            { "body": { "data": [{ "id": 1, "url": "https://x/d.mp3", "br": 0, "fee": 0, "code": 200 }] } },
            { "body": { "data": [{ "id": 1, "url": "https://x/e.mp3", "br": 0, "fee": 0, "code": 200 }] } }
        ],
        "probe": { "ok": false, "status": 200, "bytes": 1024, "magic": "" }
    }));
    let mut query = serde_json::Map::new();
    query.insert("id".to_string(), serde_json::json!("1"));
    query.insert("quality".to_string(), serde_json::json!("hires"));
    let params = SongUrlParams::from_query(&query, serde_json::json!({ "loggedIn": true }));
    let body = run_blocking(handle_song_url(&io, &params, 0.0, &Value::Null));
    let failures = body["probeFailures"].as_array().expect("数组");
    assert!(!failures.is_empty(), "应当记录探针失败：{body}");
    assert!(
        failures.iter().all(|item| {
            item.as_str()
                .map(|text| text.contains(":200"))
                .unwrap_or(false)
        }),
        "失败原因应当含状态码：{body}"
    );
}
