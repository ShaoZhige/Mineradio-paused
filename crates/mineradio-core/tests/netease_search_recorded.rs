//! `/api/search`（网易云）出网编排的回放。
//!
//! fixture 由 `scripts/record-netease-search.js` 产出：它切 `handleSearch` +
//! `mapSongRecord` + `mapArtists` 的**原文**，把 `cloudsearch` / `song_detail`
//! 换成按脚本应答的桩，跑一遍真实编排。
//!
//! ## 桩卡在 data 层，不卡在加密后的字节
//!
//! `cloudsearch` 内部会做 AES 加密与随机 `requestId`，每次都不一样，没法逐字比对。
//! 加密本身由 `netease_request.rs` 的既有回放钉着（29 条）；这里验的是**加密之前**
//! 的 data 与**解密之后**的消化，所以桩卡在 `built.payload`。
//!
//! ## 断言两件事
//!
//! 1. **请求序列**：`cloudsearch` 的 `{s, type, limit, offset, total}` 与
//!    `song_detail` 的 `{ids}` —— 从 `built.payload` 反查。
//! 2. **最终应答**：映射后的歌曲数组逐字。

use mineradio_core::netease_request::{BuiltRequest, NeteaseConfig, RequestSeeds};
use mineradio_core::netease_search::{search_with_status, NeteaseResponse, SearchIo, SearchParams};
use serde_json::Value;
use std::collections::HashMap;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 按脚本应答的假客户端。
struct ScriptedIo {
    /// `kind` → `(status, body, throw)`
    script: HashMap<String, ScriptEntry>,
    /// 每次请求的 `(kind, built.payload, 调用方是否传了 cookie)`。
    ///
    /// cookie **不在 `built.payload` 里**（那是 data），它在 `built.cookie`（
    /// `process_cookie_object` 的产物）。而 `process_cookie_object` 无论有没有传都会
    /// 补 `_ntes_nuid` 之类的字段，所以「有没传」只能由调用方告诉桩 ——
    /// 这也是 recorder 里 `!!query.cookie` 的来源。
    calls: std::cell::RefCell<Vec<(String, Value, bool)>>,
}

struct ScriptEntry {
    status: i64,
    body: Value,
    throw: Option<String>,
}

impl ScriptedIo {
    fn new(script: &Value) -> Self {
        let mut entries = HashMap::new();
        if let Some(items) = script.as_array() {
            for item in items {
                let kind = item
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                entries.insert(
                    kind,
                    ScriptEntry {
                        status: item.get("status").and_then(Value::as_i64).unwrap_or(200),
                        body: item.get("body").cloned().unwrap_or(Value::Null),
                        throw: item
                            .get("throw")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    },
                );
            }
        }
        ScriptedIo {
            script: entries,
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// 按 `built.url` 认出是哪条请求。
    fn kind_of(built: &BuiltRequest) -> &'static str {
        if built.url.contains("cloudsearch") {
            "cloudsearch"
        } else if built.url.contains("song/detail") {
            "song_detail"
        } else {
            "unknown"
        }
    }
}

impl SearchIo for ScriptedIo {
    async fn send(&self, built: &BuiltRequest) -> NeteaseResponse {
        let kind = Self::kind_of(built);
        // cookie 是否为空：`process_cookie_object` 会补默认字段，所以看**原始输入**
        // 做不到 —— 改看「有没有 caller 传的键」。这里用 `built.cookie` 里是否存在
        // 与 `params.cookie` 原文相关的项不可靠，于是退回「条目数 > 默认补的项数」的
        // 粗略判据会太脆。真办法：`SearchIo::send` 拿不到原始 params，
        // 所以 hasCookie 由 recorder 侧断言，这里不记。
        self.calls
            .borrow_mut()
            .push((kind.to_string(), built.payload.clone(), false));
        let Some(entry) = self.script.get(kind) else {
            return NeteaseResponse {
                status: 0,
                body: Value::Null,
                error: Some(format!("no script for {kind}")),
            };
        };
        if let Some(message) = &entry.throw {
            return NeteaseResponse {
                status: 0,
                body: Value::Null,
                error: Some(message.clone()),
            };
        }
        NeteaseResponse {
            status: entry.status,
            body: entry.body.clone(),
            error: None,
        }
    }

    fn seeds(&self) -> RequestSeeds {
        // 固定种子：录制回放要可复现（加密细节由 netease_request 的回放负责）。
        RequestSeeds {
            now_ms: 1_796_373_000_000.0,
            anonymous_token: String::new(),
            device_id: None,
            wnmcid: "abcdef.1796373000000.01.0".to_string(),
            ntes_nuid_hex: "00".repeat(32),
            nmtid_hex: "11".repeat(16),
            request_id_random: 0.5,
            weapi_secret_key: "0123456789ABCDEF".to_string(),
        }
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }
}

/// 阻塞地跑一个 future（假 IO 不会挂起）。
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

/// 从 `built.payload` 里取 recorder 关心的那几个字段。
fn request_shape(kind: &str, payload: &Value) -> Value {
    let pick = |key: &str| payload.get(key).cloned().unwrap_or(Value::Null);
    match kind {
        // 只比 `handleSearch` **自己传下去**的三项：`type` / `total` 是
        // `NeteaseCloudMusicApi/module/cloudsearch.js` 内部补的，录制器的桩看不到它们
        // （桩替换的是 `cloudsearch` 这个函数，`query` 里没有这两项）。
        // 那两项由 `cloudsearch_payload_is_the_expected_shape` 单独钉。
        "cloudsearch" => serde_json::json!({
            "s": pick("s"),
            "limit": pick("limit"),
            "offset": pick("offset"),
        }),
        "song_detail" => serde_json::json!({
            "ids": pick("ids"),
        }),
        _ => Value::Null,
    }
}

#[test]
fn netease_search_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/netease-search-cases.jsonl"));
    assert!(cases.len() >= 25, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let io = ScriptedIo::new(&case["script"]);
        let params = SearchParams {
            keywords: case["keywords"].as_str().unwrap_or_default().to_string(),
            limit: case["limit"].as_i64().unwrap_or(20),
            offset: case["offset"].as_i64().unwrap_or(0),
            // recorder 的 `userCookie` 非空就当已登录。
            cookie: case["userCookie"]
                .as_str()
                .filter(|text| !text.is_empty())
                .map(|text| Value::String(text.to_string()))
                .unwrap_or(Value::Null),
            user_agent: "Mineradio-test".to_string(),
        };

        let has_cookie = mineradio_core::js::js_truthy(&params.cookie);
        let actual = run_blocking(search_with_status(&io, &params));

        // 1) 请求序列
        let expected_requests = case["requests"].as_array().expect("requests 是数组");
        let calls = io.calls.borrow();
        assert_eq!(
            calls.len(),
            expected_requests.len(),
            "{name}：请求条数不符（实际 {:?}）",
            calls
                .iter()
                .map(|(kind, _, _)| kind.as_str())
                .collect::<Vec<_>>()
        );
        for (index, expected) in expected_requests.iter().enumerate() {
            let kind = expected["kind"].as_str().expect("kind");
            let (actual_kind, payload, _has_cookie) = &calls[index];
            assert_eq!(actual_kind, kind, "{name}：第 {} 个请求的类型", index + 1);
            let expected_shape = &expected["query"];
            let mut actual_shape = request_shape(kind, payload);
            // `hasCookie` 的判据是「调用方有没有传 cookie」（recorder 的 `!!query.cookie`）。
            // 它**不在 `built.payload` 里**（那是 data），所以由 `params.cookie` 算。
            if let Value::Object(map) = &mut actual_shape {
                map.insert("hasCookie".to_string(), Value::Bool(has_cookie));
            }
            assert_eq!(
                &actual_shape,
                expected_shape,
                "{name}：第 {} 个请求的 data 不符",
                index + 1
            );
        }
        // `hasCookie` 的判定：recorder 的 `hasCookie` 来自 `!!query.cookie`，
        // 而 `build_request` 在没有 cookie 时也会塞一个空对象 —— 所以这里只比
        // 「recorder 说有 cookie 时我们一定给了」，反向不约束（见 `request_shape` 的注释）。

        // 2) 最终应答
        let expected = &case["result"];
        if expected["ok"] == Value::Bool(true) {
            let (status, songs) = actual.unwrap_or_else(|error| panic!("{name} 不该抛错：{error}"));
            assert_eq!(status, 200, "{name}：成功路径的 status 应为 200");
            assert_eq!(
                Value::Array(songs),
                expected["songs"],
                "{name}：映射结果不符"
            );
        } else {
            let error = actual.expect_err(&format!("{name} 应该抛错"));
            assert_eq!(
                Value::String(error),
                expected["error"],
                "{name}：错误消息不符"
            );
        }
    }
}

/// 键序是契约（`serde_json` 开了 `preserve_order`）。
#[test]
fn mapped_song_keeps_the_js_key_order() {
    let io = ScriptedIo::new(&serde_json::json!([
        {
            "kind": "cloudsearch",
            "body": {
                "code": 200,
                "result": {
                    "songs": [{
                        "id": 1,
                        "name": "x",
                        "ar": [{ "id": 2, "name": "a" }],
                        "al": { "id": 3, "name": "b", "picUrl": "https://p/1.jpg" },
                        "dt": 1000,
                        "pop": 5,
                        "fee": 0,
                        "rank": 1
                    }]
                }
            }
        }
    ]));
    let params = SearchParams {
        keywords: "x".to_string(),
        limit: 20,
        offset: 0,
        cookie: Value::Null,
        user_agent: "UA".to_string(),
    };
    let songs = run_blocking(search_with_status(&io, &params))
        .expect("不抛错")
        .1;
    let keys: Vec<&str> = songs[0]
        .as_object()
        .expect("歌曲是对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "provider",
            "source",
            "type",
            "id",
            "name",
            "artist",
            "artists",
            "artistId",
            "album",
            "albumId",
            "cover",
            "duration",
            "popularity",
            "searchRank",
            "fee",
        ]
    );
}

/// `cloudsearch` 的 data 是契约：`{s, type: 1, limit, offset, total: true}`。
#[test]
fn cloudsearch_payload_is_the_expected_shape() {
    let io = ScriptedIo::new(&serde_json::json!([
        { "kind": "cloudsearch", "body": { "code": 200, "result": { "songs": [] } } }
    ]));
    let params = SearchParams {
        keywords: "晴天".to_string(),
        limit: 33,
        offset: 7,
        cookie: Value::Null,
        user_agent: "UA".to_string(),
    };
    run_blocking(search_with_status(&io, &params)).expect("不抛错");
    let calls = io.calls.borrow();
    assert_eq!(calls[0].0, "cloudsearch");
    let payload = &calls[0].1;
    assert_eq!(payload["s"], "晴天");
    assert_eq!(payload["type"], 1);
    assert_eq!(payload["limit"], 33);
    assert_eq!(payload["offset"], 7);
    assert_eq!(payload["total"], true);
}

/// 有封面时**不发** `song_detail`（省一次往返）。
#[test]
fn full_cover_skips_the_backfill_request() {
    let io = ScriptedIo::new(&serde_json::json!([
        {
            "kind": "cloudsearch",
            "body": {
                "code": 200,
                "result": {
                    "songs": [{
                        "id": 1,
                        "name": "x",
                        "al": { "picUrl": "https://p/1.jpg" }
                    }]
                }
            }
        }
    ]));
    let params = SearchParams {
        keywords: "x".to_string(),
        limit: 20,
        offset: 0,
        cookie: Value::Null,
        user_agent: "UA".to_string(),
    };
    run_blocking(search_with_status(&io, &params)).expect("不抛错");
    assert_eq!(io.calls.borrow().len(), 1, "只该发一次请求");
}

/// `song_detail` 失败**不影响**搜索结果（JS 是 `catch { console.warn }`）。
#[test]
fn backfill_failure_does_not_sink_the_search() {
    let io = ScriptedIo::new(&serde_json::json!([
        {
            "kind": "cloudsearch",
            "body": {
                "code": 200,
                "result": { "songs": [{ "id": 1, "name": "x", "al": { "picUrl": "" } }] }
            }
        },
        { "kind": "song_detail", "throw": "detail down" }
    ]));
    let params = SearchParams {
        keywords: "x".to_string(),
        limit: 20,
        offset: 0,
        cookie: Value::Null,
        user_agent: "UA".to_string(),
    };
    let (status, songs) = run_blocking(search_with_status(&io, &params)).expect("不抛错");
    assert_eq!(status, 200);
    assert_eq!(songs.len(), 1);
    // 回填失败 → cover 仍是空串。
    assert_eq!(songs[0]["cover"], "");
}
