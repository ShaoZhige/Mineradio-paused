//! `/api/album/detail`（网易云专辑详情）的回放。
//!
//! fixture 由 `scripts/record-netease-album.js` 产出：切 `handleNeteaseAlbumDetail` +
//! `mapArtists` + `mapSongRecord` 的原文，桩替换 `album`。

use mineradio_core::netease_album::{
    album_detail, build_album_detail_body, clamp_album_limit, AlbumIo, AlbumResponse,
};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

struct ScriptedIo {
    script: Option<Result<Value, String>>,
    calls: std::cell::RefCell<Vec<String>>,
}

impl ScriptedIo {
    fn from_script(script: &Value) -> Self {
        let script = if script.is_null() {
            None
        } else if let Some(message) = script.get("throw").and_then(Value::as_str) {
            Some(Err(message.to_string()))
        } else {
            Some(Ok(script.get("body").cloned().unwrap_or(Value::Null)))
        };
        ScriptedIo {
            script,
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl AlbumIo for ScriptedIo {
    async fn album(&self, id: &str, _cookie: &Value) -> Result<AlbumResponse, String> {
        self.calls.borrow_mut().push(id.to_string());
        match &self.script {
            None => Err("no script for album".to_string()),
            Some(Ok(body)) => Ok(AlbumResponse {
                body: body.clone(),
                error: None,
            }),
            Some(Err(message)) => Err(message.clone()),
        }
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
fn album_detail_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/netease-album-cases.jsonl"));
    assert!(cases.len() >= 20, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let io = ScriptedIo::from_script(&case["script"]);
        let id = case["id"].as_str().unwrap_or_default();
        let limit = case["limit"].as_i64().unwrap_or(80);
        let actual = run_blocking(album_detail(&io, id, limit, &Value::Null));

        // 缺 id 时不发请求。
        let expected_requests = case["requests"].as_array().expect("requests 是数组");
        assert_eq!(
            io.calls.borrow().len(),
            expected_requests.len(),
            "{name}：请求条数不符"
        );
        if let Some(first) = expected_requests.first() {
            assert_eq!(
                io.calls.borrow().first().map(String::as_str),
                first["id"].as_str(),
                "{name}：请求的 id 不符"
            );
        }

        // `album 抛错` 那条 JS 会 reject → 路由 500；我们折成 `{provider, album:null, songs:[]}`。
        if case["result"]["ok"] == Value::Bool(false) {
            assert_eq!(
                actual["album"],
                Value::Null,
                "{name}：抛错时 album 应为 null"
            );
            assert_eq!(actual["songs"], serde_json::json!([]), "{name}");
            continue;
        }
        assert_eq!(actual, case["result"]["value"], "{name}：最终应答不符");
    }
}

/// 键序是契约。
#[test]
fn album_body_keeps_the_js_key_order() {
    let body = build_album_detail_body(
        "1",
        80,
        &AlbumResponse {
            body: serde_json::json!({
                "album": { "id": 1, "name": "X", "size": 1 },
                "songs": [{ "id": 9, "name": "s" }]
            }),
            error: None,
        },
    );
    let keys: Vec<&str> = body
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["provider", "album", "songs", "total"]);

    let album_keys: Vec<&str> = body["album"]
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        album_keys,
        [
            "provider",
            "id",
            "albumId",
            "name",
            "artist",
            "artists",
            "cover",
            "releaseDate",
            "trackCount",
        ]
    );
}

/// `limit` 的夹逼：字面量断言（不复用常量，见 `netease_lyric` 的教训）。
#[test]
fn limit_clamp_uses_literal_bounds() {
    assert_eq!(clamp_album_limit("1"), 10, "下限 10");
    assert_eq!(clamp_album_limit("999"), 120, "上限 120");
    assert_eq!(clamp_album_limit("0"), 80, "0 → 默认 80");
}

/// `artist` 的三层回退：`artists` 拼接 → `info.artist.name` → 第一首歌的 artist。
#[test]
fn artist_falls_back_through_three_layers() {
    // 1) artists 能拼
    let body = build_album_detail_body(
        "1",
        80,
        &AlbumResponse {
            body: serde_json::json!({
                "album": { "id": 1, "artists": [{ "id": 1, "name": "A" }, { "id": 2, "name": "B" }] },
                "songs": []
            }),
            error: None,
        },
    );
    assert_eq!(body["album"]["artist"], "A / B");

    // 2) 没有 artists，用 info.artist.name
    let body = build_album_detail_body(
        "1",
        80,
        &AlbumResponse {
            body: serde_json::json!({
                "album": { "id": 1, "artist": { "name": "单个" } },
                "songs": []
            }),
            error: None,
        },
    );
    assert_eq!(body["album"]["artist"], "单个");

    // 3) 都没有，用第一首歌的 artist
    let body = build_album_detail_body(
        "1",
        80,
        &AlbumResponse {
            body: serde_json::json!({
                "album": { "id": 1 },
                "songs": [{ "id": 5, "name": "s", "ar": [{ "id": 7, "name": "来自歌曲" }] }]
            }),
            error: None,
        },
    );
    assert_eq!(body["album"]["artist"], "来自歌曲");

    // 4) 全无 → 空串
    let body = build_album_detail_body(
        "1",
        80,
        &AlbumResponse {
            body: serde_json::json!({ "album": { "id": 1 }, "songs": [] }),
            error: None,
        },
    );
    assert_eq!(body["album"]["artist"], "");
}

/// `total` = `max(trackCount, songs.len())` —— size 大于实际返回时取 size。
#[test]
fn total_takes_the_larger_of_track_count_and_returned_songs() {
    let body = build_album_detail_body(
        "1",
        80,
        &AlbumResponse {
            body: serde_json::json!({
                "album": { "id": 1, "size": 99 },
                "songs": [{ "id": 1, "name": "s" }]
            }),
            error: None,
        },
    );
    assert_eq!(body["songs"].as_array().expect("数组").len(), 1);
    assert_eq!(body["total"], 99, "size 更大时 total 取 size");
}

/// `rawSongs` **body 层优先**：两层都有时用 `body.songs`。
#[test]
fn body_songs_win_over_info_songs() {
    let body = build_album_detail_body(
        "1",
        80,
        &AlbumResponse {
            body: serde_json::json!({
                "album": { "id": 1, "songs": [{ "id": 999, "name": "info" }] },
                "songs": [{ "id": 1, "name": "body" }]
            }),
            error: None,
        },
    );
    let songs = body["songs"].as_array().expect("数组");
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0]["id"], 1, "应当用 body.songs");
}

/// 缺 id 时不发请求（`handleNeteaseAlbumDetail` 的第一行就早退）。
#[test]
fn empty_id_short_circuits_before_any_request() {
    let io = ScriptedIo::from_script(&serde_json::json!({ "body": {} }));
    let body = run_blocking(album_detail(&io, "   ", 80, &Value::Null));
    assert!(io.calls.borrow().is_empty(), "不该发请求");
    assert_eq!(body["error"], "MISSING_ALBUM_ID");
}
