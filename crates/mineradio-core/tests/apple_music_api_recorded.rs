//! `apple-music-api-cases.jsonl` 的回放：逐条重建输入，比对输出、请求序列与每次读时钟的值。
//!
//! 三件东西是脚本化的（对应 `scripts/record-apple-music-api.js` 里的三个桩）：
//!
//! - [`ScriptedClock`]：按 fixture 里记下的读数序列吐时间。**读的次数不一致就会错位**，
//!   所以 TTL 判断与「曲目数」的预算计算都被它间接钉住了。
//! - [`ScriptedRequester`]：按脚本回应（正常 / 抛异常 / 超时），并记下每次 `(op, args)`。
//! - API 实例：JS 的「换 requester 就整体作废歌单缓存」在这里靠**重建实例**表达，
//!   歌词缓存用 `Arc` 跨实例共享 —— 正好复现「歌词缓存不绑 requester」。

// 回放全程单线程（`#[tokio::test]` 的 current_thread 运行时），`Arc` 只是为了让
// `Handle` 的形状与生产实现一致；`ScriptedRequester` 里的 `RefCell` 因此不满足 `Sync`，
// clippy 的 `arc_with_non_send_sync` 在这一处是误报 —— 没有任何线程会共享它。
#![allow(clippy::arc_with_non_send_sync)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use mineradio_core::apple_music_api::{
    apple_music_artwork, dedupe_songs, map_playlist, map_song, AppleMusicApi, Clock, LyricCache,
    Op, Requester,
};

const FIXTURE: &str = include_str!("fixtures/apple-music-api-cases.jsonl");

// ── 桩 ────────────────────────────────────────────────────────────────────

/// 按序列吐时间；游标走到底就停在最后一个值（与录制器的 `compactReadings` 配套）。
#[derive(Clone)]
struct ScriptedClock {
    readings: Rc<Vec<i64>>,
    cursor: Rc<Cell<usize>>,
}

impl ScriptedClock {
    fn new(readings: &Value) -> Self {
        let values: Vec<i64> = readings
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        // 纯映射用例整条都不碰时钟，记下来的是空数组 —— 那种用例里一次都不该问时间。
        ScriptedClock {
            readings: Rc::new(values),
            cursor: Rc::new(Cell::new(0)),
        }
    }

    fn reads(&self) -> usize {
        self.cursor.get()
    }
}

impl Clock for ScriptedClock {
    fn now_ms(&self) -> i64 {
        assert!(
            !self.readings.is_empty(),
            "fixture 里这条用例没读过时钟，回放却问了时间"
        );
        let index = self.cursor.get();
        let value = self.readings[index.min(self.readings.len() - 1)];
        if index + 1 < self.readings.len() {
            self.cursor.set(index + 1);
        }
        value
    }
}

/// 一种回应。`Hang` 对应 JS 那边 `Promise.race` 的计时器先到。
enum Reply {
    Answer(Value),
    Thrown(String),
    Hang,
}

struct ScriptedRequester {
    script: Vec<Reply>,
    index: Cell<usize>,
    calls: RefCell<Vec<Value>>,
}

impl ScriptedRequester {
    /// `script` 是 fixture 里的数组：`{answer}` / `{throw}` / `{hang: true}`。
    fn new(script: &Value) -> Self {
        let items = script.as_array().cloned().unwrap_or_default();
        let script = items
            .iter()
            .map(|item| {
                if let Some(text) = item.get("throw").and_then(Value::as_str) {
                    Reply::Thrown(text.to_string())
                } else if item.get("hang").and_then(Value::as_bool) == Some(true) {
                    Reply::Hang
                } else {
                    Reply::Answer(item.get("answer").cloned().unwrap_or(Value::Null))
                }
            })
            .collect();
        ScriptedRequester {
            script,
            index: Cell::new(0),
            calls: RefCell::new(Vec::new()),
        }
    }

    fn calls(&self) -> Value {
        Value::Array(self.calls.borrow().clone())
    }
}

impl Requester for ScriptedRequester {
    async fn request(
        &self,
        op: Op,
        args: Value,
        _budget_ms: Option<u64>,
    ) -> Result<Option<Value>, String> {
        self.calls
            .borrow_mut()
            .push(json!({ "op": op.js_name(), "args": args }));

        // JS 是 `script[Math.min(index, script.length - 1)]`：越界就复用最后一条。
        let index = self.index.get();
        self.index.set(index + 1);
        let reply = self.script.get(index).or_else(|| self.script.last());
        match reply {
            None => Ok(Some(json!({ "ok": true, "data": {} }))),
            Some(Reply::Answer(value)) => Ok(Some(value.clone())),
            Some(Reply::Thrown(text)) => Err(text.clone()),
            Some(Reply::Hang) => Ok(None),
        }
    }
}

/// 交给 `AppleMusicApi` 的 requester：`None` 对应 JS 里那个 `undefined`。
enum Handle {
    Req(Arc<ScriptedRequester>),
    Missing,
}

impl Requester for Handle {
    fn available(&self) -> bool {
        matches!(self, Handle::Req(_))
    }

    async fn request(
        &self,
        op: Op,
        args: Value,
        budget_ms: Option<u64>,
    ) -> Result<Option<Value>, String> {
        match self {
            Handle::Req(requester) => requester.request(op, args, budget_ms).await,
            // `available()` 为 false 时 handler 会提前返回，走不到这里。
            Handle::Missing => Ok(None),
        }
    }
}

// ── 回放 ──────────────────────────────────────────────────────────────────

fn compile(value: &Value) -> String {
    serde_json::to_string(value).expect("回放只处理能序列化的值")
}

fn args_of(step: &Value) -> Vec<Value> {
    step["args"].as_array().cloned().unwrap_or_default()
}

/// 纯函数：不经 requester。
fn call_pure(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "mapAppleMusicSong" => {
            let index = arg(args, 1).as_u64().unwrap_or(0) as usize;
            let query = arg(args, 2).as_str().unwrap_or("");
            Ok(map_song(arg(args, 0), index, query).unwrap_or(Value::Null))
        }
        "mapAppleMusicPlaylist" => {
            let index = arg(args, 1).as_u64().unwrap_or(0) as usize;
            Ok(map_playlist(arg(args, 0), index).unwrap_or(Value::Null))
        }
        "dedupeAppleMusicSongs" => {
            let songs = arg(args, 0).as_array().cloned().unwrap_or_default();
            Ok(Value::Array(dedupe_songs(songs)))
        }
        "appleMusicArtwork" => Ok(json!(apple_music_artwork(
            arg(args, 0).as_str().unwrap_or("")
        ))),
        other => Err(format!("no such export: {other}")),
    }
}

/// 少传的参数在 JS 里是 `undefined`，对应 `Value::Null`（fixture 里有只传一个参数的用例）。
fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

async fn call_handler(
    api: &AppleMusicApi<Handle, ScriptedClock>,
    name: &str,
    args: &[Value],
) -> Result<Value, String> {
    match name {
        "handleAppleMusicSearch" => api.search(arg(args, 0), arg(args, 1), arg(args, 2)).await,
        "handleAppleMusicPlaylists" => api.playlists(arg(args, 0), arg(args, 1)).await,
        "handleAppleMusicPlaylistTracks" => {
            api.playlist_tracks(arg(args, 0), arg(args, 1), arg(args, 2))
                .await
        }
        "handleAppleMusicPlaylistCounts" => Ok(api.playlist_counts(arg(args, 0)).await),
        "handleAppleMusicLyric" => Ok(api.lyric(arg(args, 0)).await),
        other => Err(format!("no such export: {other}")),
    }
}

async fn run_case(case: &Value) -> (Vec<Value>, HashMap<String, Value>, usize) {
    let clock = ScriptedClock::new(&case["readings"]);

    // 每个名字一个 requester 实例；`none` 不建。
    let mut requesters: HashMap<String, Arc<ScriptedRequester>> = HashMap::new();
    if let Some(map) = case["requesters"].as_object() {
        for (name, script) in map {
            requesters.insert(name.clone(), Arc::new(ScriptedRequester::new(script)));
        }
    }

    // JS 是 `if (!requesters.main) requesters.main = makeRequester([])`：即使这条用例
    // 只用到 `none`，`calls` 里也留着一条空的 main。
    requesters
        .entry("main".to_string())
        .or_insert_with(|| Arc::new(ScriptedRequester::new(&json!([]))));

    // 歌词缓存跨 API 实例共享 —— JS 的歌词缓存不绑 requester。
    let lyrics = Arc::new(Mutex::new(LyricCache::default()));
    let mut api: Option<AppleMusicApi<Handle, ScriptedClock>> = None;
    let mut current = String::new();

    let mut results = Vec::new();
    let steps = case["steps"].as_array().cloned().unwrap_or_default();
    for step in &steps {
        let name = step["requester"].as_str().unwrap_or("main");
        // JS 里 `appleMusicPlaylistsCacheRequester !== requester` 就整体作废；这边的
        // 表达方式是「requester 变了就换一个实例」，歌单缓存自然重置。
        if name != current {
            let handle = if name == "none" {
                Handle::Missing
            } else {
                // JS 是 `if (!requesters.main) requesters.main = makeRequester([])`：
                // 纯映射用例根本没声明 requester，也要有一条（只是永远不会被调用）。
                let requester = requesters
                    .entry(name.to_string())
                    .or_insert_with(|| Arc::new(ScriptedRequester::new(&json!([]))));
                Handle::Req(Arc::clone(requester))
            };
            api = Some(
                AppleMusicApi::new(handle, clock.clone()).with_lyric_cache(Arc::clone(&lyrics)),
            );
            current = name.to_string();
        }
        let api = api.as_ref().expect("上一步刚建好");

        let fn_name = step["fn"].as_str().unwrap_or("");
        let args = args_of(step);
        let outcome = match call_pure(fn_name, &args) {
            Ok(value) => Ok(value),
            // 纯函数清单里没有的，走 handler。
            Err(_) => call_handler(api, fn_name, &args).await,
        };
        // 回放的是 Electron 原版 JS 的**录像**；`playlistTracks` 这一版**故意**多带了
        // `total`（以及 `playlist.trackCount`），用来补「N 首」和分页总数。录像里没有这两个
        // 字段，所以在比对前把它们剥掉；新增字段本身由
        // `playlist_tracks_exposes_upstream_total` 单独覆盖。
        // The fixtures are recordings of the original JS; this port intentionally adds
        // `total` / `playlist.trackCount`. Strip them before replay comparison and cover the
        // extension with its own unit test.
        let outcome = match (fn_name, outcome) {
            ("handleAppleMusicPlaylistTracks", Ok(mut value)) => {
                if let Some(object) = value.as_object_mut() {
                    // `serde_json::Map::remove` 是 swap_remove，会把最后一个键换到被删的位置，
                    // 键序就跟录像对不上了；用 shift_remove 保持其余键的原顺序。
                    object.shift_remove("total");
                    if let Some(playlist) =
                        object.get_mut("playlist").and_then(|v| v.as_object_mut())
                    {
                        playlist.shift_remove("trackCount");
                    }
                }
                Ok(value)
            }
            (_, outcome) => outcome,
        };
        results.push(match outcome {
            Ok(value) => json!({ "ok": true, "value": value }),
            Err(text) => json!({ "ok": false, "error": text }),
        });
    }

    let calls: HashMap<String, Value> = requesters
        .iter()
        .map(|(name, requester)| (name.clone(), requester.calls()))
        .collect();
    (results, calls, clock.reads())
}

#[tokio::test]
async fn replayed_cases_match_the_recorded_js_output() {
    let mut seen = 0;
    for (index, line) in FIXTURE
        .lines()
        .filter(|line| !line.trim().is_empty())
        .enumerate()
    {
        let case: Value = serde_json::from_str(line).expect("fixture 每行都是合法 JSON");
        let note = case["note"].as_str().unwrap_or("");
        let tag = format!("#{} {note}", index + 1);

        let (results, calls, reads) = run_case(&case).await;

        let expected = case["results"].as_array().cloned().unwrap_or_default();
        assert_eq!(results.len(), expected.len(), "{tag}：步骤数不一致");
        for (step, (actual, want)) in results.iter().zip(expected.iter()).enumerate() {
            assert_eq!(
                compile(actual),
                compile(want),
                "{tag} 第 {} 步：输出不一致",
                step + 1
            );
        }

        let expected_calls = case["calls"].as_object().cloned().unwrap_or_default();
        assert_eq!(
            calls.len(),
            expected_calls.len(),
            "{tag}：requester 数量不一致"
        );
        for (name, want) in &expected_calls {
            let actual = calls
                .get(name)
                .unwrap_or_else(|| panic!("{tag}：少记录了 requester {name} 的调用"));
            assert_eq!(
                compile(actual),
                compile(want),
                "{tag}：{name} 的请求序列不一致"
            );
        }

        // 读过时钟就至少要走完 fixture 里记下的序列，否则说明某次 `now_ms` 被漏掉了。
        let recorded = case["readings"].as_array().map(Vec::len).unwrap_or(0);
        if recorded == 0 {
            assert_eq!(reads, 0, "{tag}：这条用例不该读时钟");
        } else if recorded > 1 {
            assert_eq!(
                reads,
                recorded - 1,
                "{tag}：读时钟的次数与 fixture 不符（多于序列长度会停在末尾，所以只能查「是否走到底」）"
            );
        }

        seen += 1;
    }

    assert_eq!(seen, 66, "fixture 里的用例数量变了？");
}

/// 「换 requester 就作废歌单缓存、歌词缓存却保留」是这一刀最容易写错的地方，
/// 单独立一条：不依赖 fixture 里那两条用例的顺序。
#[tokio::test]
async fn playlist_cache_is_per_requester_while_lyric_cache_is_shared() {
    let clock = ScriptedClock::new(&json!([1_700_000_000_000i64]));
    let lyrics = Arc::new(Mutex::new(LyricCache::default()));

    let playlists = json!({ "answer": { "ok": true, "data": { "items": [] } } });
    let lyrics_ttml = json!({
        "answer": { "ok": true, "data": { "ttml":
            "<tt xmlns=\"http://www.w3.org/ns/ttml\"><body><div>\
             <p begin=\"0.0\" end=\"2.0\"><span begin=\"0.0\" end=\"2.0\">一行</span></p>\
             </div></body></tt>" } }
    });
    // first：第 1 次 playlists、第 2 次歌词。second：只有 playlists，歌词不该落到它头上。
    let first = Arc::new(ScriptedRequester::new(&json!([playlists, lyrics_ttml])));
    let second = Arc::new(ScriptedRequester::new(&json!([playlists])));

    let api_a = AppleMusicApi::new(Handle::Req(Arc::clone(&first)), clock.clone())
        .with_lyric_cache(Arc::clone(&lyrics));
    let api_b = AppleMusicApi::new(Handle::Req(Arc::clone(&second)), clock.clone())
        .with_lyric_cache(Arc::clone(&lyrics));

    // 同一个实例问两次：第二次命中缓存，不再打 requester。
    api_a.playlists(&json!(25), &json!(0)).await.unwrap();
    api_a.playlists(&json!(25), &json!(0)).await.unwrap();
    assert_eq!(first.calls().as_array().unwrap().len(), 1, "歌单缓存没命中");

    // 换实例（= 换 requester）：缓存作废。
    api_b.playlists(&json!(25), &json!(0)).await.unwrap();
    assert_eq!(second.calls().as_array().unwrap().len(), 1);

    // 歌词：api_a 拿到并缓存，api_b 自己的 requester 脚本里没有歌词 —— 仍能命中。
    let via_a = api_a.lyric(&json!("1440857781")).await;
    let via_b = api_b.lyric(&json!("1440857781")).await;
    assert_eq!(via_a["source"], json!("applemusic"), "TTML 该转出歌词");
    assert_eq!(via_b["lyric"], via_a["lyric"], "歌词缓存该跨实例共享");

    // api_a 打了两次（playlists + lyrics），api_b 只打了一次（playlists）。
    assert_eq!(first.calls().as_array().unwrap().len(), 2);
    assert_eq!(second.calls().as_array().unwrap().len(), 1);
}

/// `playlistTracks` 的扩展字段：上游 `meta.total` → `total` + `playlist.trackCount`。
/// 前端靠它补分页总数、把「N 首」写回目录卡片（`01-playlist-panel-shell.js`）。
/// 没有 `total` 时必须是 `null`（而不是 0），前端才会退回 `tracks.length`。
#[tokio::test]
async fn playlist_tracks_exposes_upstream_total() {
    let clock = ScriptedClock::new(&json!([]));
    let with_total = Arc::new(ScriptedRequester::new(&json!([
        { "answer": { "ok": true, "data": {
            "items": [{ "id": "1440857781", "type": "songs", "attributes": { "name": "晴天", "artistName": "周杰伦" } }],
            "hasMore": false, "nextOffset": null, "total": 42
        } } }
    ])));
    let api = AppleMusicApi::new(Handle::Req(Arc::clone(&with_total)), clock.clone());
    let page = api
        .playlist_tracks(&json!("p.ABC"), &json!(25), &json!(0))
        .await
        .expect("歌单曲目不该报错");
    assert_eq!(page["total"], json!(42), "上游 total 要透传");
    assert_eq!(
        page["playlist"]["trackCount"],
        json!(42),
        "卡片计数用同一个值"
    );
    assert_eq!(page["tracks"][0]["name"], json!("晴天"));

    let without_total = Arc::new(ScriptedRequester::new(&json!([
        { "answer": { "ok": true, "data": { "items": [], "hasMore": false } } }
    ])));
    let api = AppleMusicApi::new(Handle::Req(without_total), clock);
    let page = api
        .playlist_tracks(&json!("p.DEF"), &json!(25), &json!(0))
        .await
        .expect("歌单曲目不该报错");
    assert!(page["total"].is_null(), "没有 total 时必须给 null");
    assert!(
        page["playlist"].get("trackCount").is_none(),
        "没有 total 时不写 trackCount"
    );
}
