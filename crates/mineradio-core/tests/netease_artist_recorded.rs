//! `/api/artist/detail`（网易云歌手详情）的回放。
//!
//! fixture 由 `scripts/record-netease-artist.js` 产出：桩替换三条上游，
//! 路由里那段内联表达式照抄。

use mineradio_core::netease_artist::{
    artist_detail, build_artist_detail_body, clamp_artist_limit, ArtistIo, ArtistResponse,
};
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

    fn pick(&self, kind: &'static str) -> Result<ArtistResponse, String> {
        self.calls.borrow_mut().push(kind);
        let Some(script) = &self.script else {
            return Err(format!("no script for {kind}"));
        };
        let Some(entry) = script.get(kind) else {
            return Err(format!("no script for {kind}"));
        };
        if let Some(message) = entry.get("throw").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        Ok(ArtistResponse {
            body: entry.get("body").cloned().unwrap_or(Value::Null),
            error: None,
        })
    }
}

impl ArtistIo for ScriptedIo {
    async fn artist_detail(&self, _id: &str, _cookie: &Value) -> Result<ArtistResponse, String> {
        self.pick("artist_detail")
    }

    async fn artist_songs(
        &self,
        _id: &str,
        _limit: i64,
        _cookie: &Value,
    ) -> Result<ArtistResponse, String> {
        self.pick("artist_songs")
    }

    async fn artist_top_song(&self, _id: &str, _cookie: &Value) -> Result<ArtistResponse, String> {
        self.pick("artist_top_song")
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
fn artist_detail_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/netease-artist-cases.jsonl"));
    assert!(cases.len() >= 16, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let io = ScriptedIo::from_script(&case["script"]);
        let id = case["id"].as_str().unwrap_or("6452");
        let limit = case["limit"].as_i64().unwrap_or(30);
        let actual = run_blocking(artist_detail(&io, id, limit, &Value::Null));

        // 请求序列（调了哪几条、什么顺序）。
        let expected_requests = case["requests"].as_array().expect("requests 是数组");
        let expected: Vec<&str> = expected_requests
            .iter()
            .filter_map(|item| item["kind"].as_str())
            .collect();
        assert_eq!(&*io.calls.borrow(), &expected, "{name}：请求序列不符");

        if case["result"]["ok"] == Value::Bool(false) {
            assert!(actual.is_err(), "{name}：应当抛错");
            continue;
        }
        let body = actual.unwrap_or_else(|error| panic!("{name} 不该抛错：{error}"));
        assert_eq!(body, case["result"]["value"], "{name}：最终应答不符");
    }
}

/// 键序是契约。
#[test]
fn artist_body_keeps_the_js_key_order() {
    let body = build_artist_detail_body("1", 30, &serde_json::json!({}), &[]);
    let keys: Vec<&str> = body
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["id", "artist", "songs", "body"]);

    let artist_keys: Vec<&str> = body["artist"]
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        artist_keys,
        ["id", "name", "avatar", "brief", "musicSize", "albumSize"]
    );
}

/// 夹逼用字面量断言。
#[test]
fn clamp_bounds_are_literal() {
    assert_eq!(clamp_artist_limit("1"), 10, "下限 10");
    assert_eq!(clamp_artist_limit("999"), 80, "上限 80");
    assert_eq!(clamp_artist_limit("0"), 30, "0 → 默认 30");
}

/// `songs` 非空时**不发** `top_song`（省一次往返）。
#[test]
fn non_empty_songs_skips_the_top_song_fallback() {
    let io = ScriptedIo::from_script(&serde_json::json!({
        "artist_detail": { "body": {} },
        "artist_songs": { "body": { "songs": [{ "id": 1, "name": "a" }] } }
    }));
    run_blocking(artist_detail(&io, "1", 30, &Value::Null)).expect("不抛错");
    assert_eq!(&*io.calls.borrow(), &["artist_detail", "artist_songs"]);
}

/// `top_song` 失败会让整个路由抛（JS 里它没被内层 catch 包住）。
#[test]
fn top_song_failure_propagates() {
    let io = ScriptedIo::from_script(&serde_json::json!({
        "artist_detail": { "body": {} },
        "artist_songs": { "throw": "down" },
        "artist_top_song": { "throw": "top down" }
    }));
    let result = run_blocking(artist_detail(&io, "1", 30, &Value::Null));
    assert!(result.is_err(), "top_song 失败应当冒泡");
}

/// `detail` / `songs` 失败**不致命**（JS 是内层 catch + console.warn）。
#[test]
fn detail_and_songs_failures_are_swallowed() {
    let io = ScriptedIo::from_script(&serde_json::json!({
        "artist_detail": { "throw": "down" },
        "artist_songs": { "body": { "songs": [{ "id": 1, "name": "a" }] } }
    }));
    let body = run_blocking(artist_detail(&io, "1", 30, &Value::Null)).expect("不该抛");
    assert_eq!(body["songs"].as_array().expect("数组").len(), 1);
    assert_eq!(
        body["body"],
        serde_json::json!({}),
        "detail 失败时 body 应当为空对象"
    );
}
