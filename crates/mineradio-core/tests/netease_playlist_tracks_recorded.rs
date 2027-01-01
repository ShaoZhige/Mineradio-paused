//! `/api/playlist/tracks`（网易云歌单曲目）的回放。
//!
//! fixture 由 `scripts/record-netease-playlist-tracks.js` 产出，**时钟冻在 0**，
//! 每个 case 从空索引缓存开始。缓存本身的行为（TTL / 上限 / 访问序）由
//! `netease_playlist_tracks` 的模块单测直接钉。

use mineradio_core::netease_playlist_tracks::{
    playlist_tracks, PlaylistIo, PlaylistResponse, TrackIndexCache,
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

    fn pick(&self, kind: &'static str) -> Result<PlaylistResponse, String> {
        // 按调用次序计数（与 recorder 的数组桩同语义）。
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
        Ok(PlaylistResponse {
            body: entry.get("body").cloned().unwrap_or(Value::Null),
            error: None,
        })
    }
}

impl PlaylistIo for ScriptedIo {
    async fn playlist_detail(
        &self,
        _id: &str,
        _cookie: &Value,
    ) -> Result<PlaylistResponse, String> {
        self.pick("playlist_detail")
    }

    async fn song_detail(&self, _ids: &str, _cookie: &Value) -> Result<PlaylistResponse, String> {
        self.pick("song_detail")
    }

    async fn playlist_track_all(
        &self,
        _id: &str,
        _limit: i64,
        _offset: i64,
        _cookie: &Value,
    ) -> Result<PlaylistResponse, String> {
        self.pick("playlist_track_all")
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
fn playlist_tracks_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/netease-playlist-tracks-cases.jsonl"));
    assert!(cases.len() >= 12, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let io = ScriptedIo::from_script(&case["script"]);
        // 每个 case 一份新缓存 —— 与 recorder 的 `__reset()` 对齐。
        let cache = TrackIndexCache::new();
        let id = case["id"].as_str().unwrap_or("100");
        let page_limit = case["pageLimit"].as_i64().unwrap_or(0);
        let page_offset = case["pageOffset"].as_i64().unwrap_or(0);
        let actual = run_blocking(playlist_tracks(
            &io,
            &cache,
            id,
            page_limit,
            page_offset,
            &Value::Null,
            0.0,
        ));

        // 请求序列。
        let expected_requests = case["requests"].as_array().expect("requests 是数组");
        let expected: Vec<&str> = expected_requests
            .iter()
            .filter_map(|item| item["kind"].as_str())
            .collect();
        assert_eq!(&*io.calls.borrow(), &expected, "{name}：请求序列不符");

        if case["result"]["ok"] == Value::Bool(false) {
            assert!(actual.is_err(), "{name}：应当失败");
            continue;
        }
        let body = actual.unwrap_or_else(|error| panic!("{name} 不该失败：{error}"));
        assert_eq!(body, case["result"]["value"], "{name}：最终应答不符");
    }
}

/// 键序是契约：分页路径七个键、全量路径两个键。
#[test]
fn output_keys_match_the_js_shape() {
    let io = ScriptedIo::from_script(&serde_json::json!({
        "playlist_detail": { "body": { "playlist": { "id": 1, "trackIds": [{ "id": 1 }], "tracks": [], "trackCount": 1 } } },
        "song_detail": { "body": { "songs": [{ "id": 1, "name": "a" }] } }
    }));
    let cache = TrackIndexCache::new();
    let paged =
        run_blocking(playlist_tracks(&io, &cache, "1", 1, 0, &Value::Null, 0.0)).expect("不失败");
    let keys: Vec<&str> = paged
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "playlist",
            "tracks",
            "offset",
            "limit",
            "nextOffset",
            "hasMore",
            "total",
            "partial"
        ]
    );

    let io = ScriptedIo::from_script(&serde_json::json!({
        "playlist_detail": { "body": { "playlist": { "id": 1, "trackCount": 0, "tracks": [] } } },
        "playlist_track_all": { "body": { "songs": [] } }
    }));
    let cache = TrackIndexCache::new();
    let full =
        run_blocking(playlist_tracks(&io, &cache, "1", 0, 0, &Value::Null, 0.0)).expect("不失败");
    let keys: Vec<&str> = full
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["playlist", "tracks"]);
}

/// 第二次调用应当命中索引缓存 —— 不再发 `playlist_detail`。
#[test]
fn second_call_hits_the_index_cache() {
    let script = serde_json::json!({
        "playlist_detail": { "body": { "playlist": { "id": 1, "trackIds": [{ "id": 1 }], "tracks": [], "trackCount": 1 } } },
        "song_detail": { "body": { "songs": [{ "id": 1, "name": "a" }] } }
    });
    let cache = TrackIndexCache::new();

    let io1 = ScriptedIo::from_script(&script);
    run_blocking(playlist_tracks(&io1, &cache, "1", 1, 0, &Value::Null, 0.0)).expect("不失败");
    assert_eq!(&*io1.calls.borrow(), &["playlist_detail", "song_detail"]);

    let io2 = ScriptedIo::from_script(&script);
    run_blocking(playlist_tracks(&io2, &cache, "1", 1, 0, &Value::Null, 0.0)).expect("不失败");
    assert_eq!(
        &*io2.calls.borrow(),
        &["song_detail"],
        "第二次不该再打 playlist_detail"
    );
}

/// 全量路径的翻页终止：`total` 够了就停。
#[test]
fn full_sync_stops_when_total_is_reached() {
    let io = ScriptedIo::from_script(&serde_json::json!({
        "playlist_detail": { "body": { "playlist": { "id": 1, "trackCount": 2, "tracks": [] } } },
        "playlist_track_all": { "body": { "songs": [{ "id": 1 }, { "id": 2 }] } }
    }));
    let cache = TrackIndexCache::new();
    let body =
        run_blocking(playlist_tracks(&io, &cache, "1", 0, 0, &Value::Null, 0.0)).expect("不失败");
    assert_eq!(body["tracks"].as_array().expect("数组").len(), 2);
    // 只翻了**一页**（2 < 500 且 total 已够）。
    let calls = io.calls.borrow();
    let pages = calls
        .iter()
        .filter(|item| **item == "playlist_track_all")
        .count();
    assert_eq!(pages, 1, "够数就该停，不该翻第二页");
}

/// `track_all` 抛错时全量路径**静默 break**（内层 catch），用 detail.tracks 兜底。
#[test]
fn full_sync_breaks_on_track_all_failure() {
    let io = ScriptedIo::from_script(&serde_json::json!({
        "playlist_detail": { "body": { "playlist": { "id": 1, "trackCount": 2, "tracks": [{ "id": 1 }, { "id": 2 }] } } },
        "playlist_track_all": { "throw": "down" }
    }));
    let cache = TrackIndexCache::new();
    let body =
        run_blocking(playlist_tracks(&io, &cache, "1", 0, 0, &Value::Null, 0.0)).expect("不失败");
    assert_eq!(
        body["tracks"].as_array().expect("数组").len(),
        2,
        "应当用 detail.tracks 兜底"
    );
}
