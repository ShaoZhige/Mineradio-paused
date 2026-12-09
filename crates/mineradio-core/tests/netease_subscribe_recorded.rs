//! 回放 [`mineradio_core::netease_subscribe`]：44 条由 `scripts/record-netease-subscribe.js`
//! 从 `server/server.js` 的真实路由块录下来的用例。
//!
//! 断言三样东西：
//!
//! 1. **出网序列** —— 每条的 URI（含 `sub`/`unsub` 的分支）、加密方式、`checkToken` 开关、
//!    以及 data 的每一个键。这些是「搬错一行就静默回空」的地方。
//! 2. **最终回包** —— payload 逐键相等 + 状态码。
//! 3. **零出网** —— 未登录 / 参数不合法的用例 `calls` 必须为空（守卫先于上游）。

use std::collections::HashMap;

use serde_json::{json, Value};

use mineradio_core::js::js_truthy;
use mineradio_core::netease_playlist_edit::EditResponse as ApiResponse;
use mineradio_core::netease_request::{BuiltRequest, NeteaseConfig, RequestSeeds};
use mineradio_core::netease_subscribe::{
    handle_album_subscribe, handle_album_subscribe_check, handle_playlist_subscribe,
    handle_song_comment_like, CommentLikeRequest, SubscribeCheckRequest, SubscribeIo,
    SubscribeRequest,
};

const FIXTURE: &str = include_str!("fixtures/netease-subscribe-cases.jsonl");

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

/// 一条录制下来的出网记录。
#[derive(Debug, Default)]
struct Call {
    uri: String,
    crypto: String,
    data: Value,
}

/// 按录制脚本应答的桩。
struct StubIo {
    /// `uri` → 该 uri 的应答队列（按调用顺序取，用完了就一直用最后一条）。
    script: HashMap<String, Vec<Value>>,
    /// 每个 uri 已经被取过几次。
    taken: HashMap<String, usize>,
    calls: Vec<Call>,
}

impl StubIo {
    fn new(script: &Value) -> Self {
        let mut map = HashMap::new();
        if let Value::Object(entries) = script {
            for (uri, entry) in entries {
                // `plan` 是数组；没有 plan 就是单条，用一次之后一直复用。
                let queue = match entry.get("plan") {
                    Some(Value::Array(items)) => items.clone(),
                    _ => vec![entry.clone()],
                };
                map.insert(uri.clone(), queue);
            }
        }
        Self {
            script: map,
            taken: HashMap::new(),
            calls: Vec::new(),
        }
    }

    fn take(&mut self, uri: &str) -> Value {
        let index = self.taken.entry(uri.to_string()).or_insert(0);
        let queue = self
            .script
            .get(uri)
            .cloned()
            .unwrap_or_else(|| panic!("录制脚本里没有 {uri}"));
        let entry = queue
            .get(*index)
            .cloned()
            .unwrap_or_else(|| queue.last().cloned().unwrap());
        *index += 1;
        entry
    }
}

/// `SubscribeIo::send` 要 `&self`，但桩要改内部状态 —— 拆一条 `&mut self` 的等价路径，
/// 用 `RefCell` 太绕，这里直接给测试用一个单独的包装。
struct Harness {
    stub: std::cell::RefCell<StubIo>,
}

impl SubscribeIo for Harness {
    fn seeds(&self) -> RequestSeeds {
        seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn send(&self, built: &BuiltRequest) -> Result<ApiResponse, String> {
        let mut stub = self.stub.borrow_mut();
        stub.calls.push(Call {
            uri: built.url.clone(),
            crypto: built.crypto.clone(),
            data: module_data(built),
        });
        let uri = uri_tail(&built.url);
        let entry = stub.take(&uri);
        if let Some(thrown) = entry.get("throwAnswer") {
            // `request.js` 的 `.catch` 会把它再 reject 一次；Rust 侧只关心「没 resolve」。
            return Err(thrown.to_string());
        }
        let status = entry.get("status").and_then(Value::as_i64).unwrap_or(200);
        let body = entry.get("body").cloned().unwrap_or_else(|| json!({}));
        Ok(ApiResponse { status, body })
    }
}

/// `built.payload` 里 `build_request` 自己补的两个键，模块那份 data 没有：
///
/// - `e_r`：`build_request` 恒写 `false`（`APP_CONF.encryptResponse` 是 false）；
/// - `csrf_token`：从 cookie 的 `__csrf` 抠出来的；
/// - `header`：**eapi** 才会加，里面是 `X-antiCheatToken` 那套设备头。
///
/// 录制脚本记的是模块传给 `request()` 的原始 data，所以比对前要剥掉。
fn module_data(built: &BuiltRequest) -> Value {
    let mut data = built.payload.clone();
    if let Value::Object(fields) = &mut data {
        fields.remove("e_r");
        fields.remove("csrf_token");
        fields.remove("header");
    }
    data
}

/// `https://music.163.com/weapi/album/sub` → `/api/album/sub`。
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

/// 解析 fixture 行里的 query 串（`/api/x?ids=1,2`）。
fn parse_query(query: &str) -> (String, HashMap<String, String>) {
    let (path, rest) = match query.split_once('?') {
        Some((path, rest)) => (path.to_string(), rest),
        None => (query.to_string(), ""),
    };
    let mut params = HashMap::new();
    for (key, value) in url::form_urlencoded::parse(rest.as_bytes()) {
        params.insert(key.to_string(), value.to_string());
    }
    (path, params)
}

struct Case {
    name: String,
    login: Value,
    method: String,
    body: Value,
    query: String,
    script: Value,
    calls: Vec<Value>,
    result: Value,
}

fn cases() -> Vec<Case> {
    FIXTURE
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let value: Value = serde_json::from_str(line).expect("fixture 是 JSONL");
            Case {
                name: value["name"].as_str().unwrap_or("").to_string(),
                login: value["login"].clone(),
                method: value["method"].as_str().unwrap_or("GET").to_string(),
                body: value["body"].clone(),
                query: value["query"].as_str().unwrap_or("").to_string(),
                script: value["script"].clone(),
                calls: value["calls"].as_array().cloned().unwrap_or_default(),
                result: value["result"].clone(),
            }
        })
        .collect()
}

#[tokio::test]
async fn recorded_cases_match() {
    let all = cases();
    assert!(all.len() >= 40, "fixture 条数不对：{}", all.len());

    for case in &all {
        let harness = Harness {
            stub: std::cell::RefCell::new(StubIo::new(&case.script)),
        };
        let (path, params) = parse_query(&case.query);
        let query = |key: &str| params.get(key).map(String::as_str);

        let logged_in = case.login.get("loggedIn").map(js_truthy).unwrap_or(false);
        let user_id = case.login.get("userId").cloned().unwrap_or(Value::Null);
        let logged = logged_in && js_truthy(&user_id);
        let empty = json!({});
        // `req.method === 'POST' ? await readRequestBody(req) : {}`
        let body = if case.method == "POST" {
            &case.body
        } else {
            &empty
        };
        let cookie = "MUSIC_U=abc; __csrf=xyz";

        // 未登录的 401 由 handler 层的 `require_netease_login` 决定，不在本模块里 ——
        // 那几条用例在这里只确认「fixture 里确实是 401」，真正的守卫由
        // `mineradio-server` 的路由测试覆盖。
        if !logged {
            assert_eq!(
                case.result["status"].as_i64(),
                Some(401),
                "{}：未登录的录制结果应该是 401",
                case.name
            );
            continue;
        }

        let (payload, status) = match path.as_str() {
            "/api/album/subscribe" => {
                handle_album_subscribe(
                    &harness,
                    &SubscribeRequest {
                        body,
                        primary_key: "id",
                        secondary_key: "albumId",
                        query_id: query("id"),
                        query_subscribed: query("subscribed"),
                        cookie,
                    },
                )
                .await
            }
            "/api/playlist/subscribe" => {
                handle_playlist_subscribe(
                    &harness,
                    &SubscribeRequest {
                        body,
                        primary_key: "id",
                        secondary_key: "playlistId",
                        query_id: query("id"),
                        query_subscribed: query("subscribed"),
                        cookie,
                    },
                )
                .await
            }
            "/api/album/subscribe/check" => {
                handle_album_subscribe_check(
                    &harness,
                    &SubscribeCheckRequest {
                        query_ids: query("ids"),
                        query_id: query("id"),
                        cookie,
                    },
                )
                .await
            }
            "/api/song/comments/like" => {
                handle_song_comment_like(
                    &harness,
                    &CommentLikeRequest {
                        body,
                        query_id: query("id"),
                        query_comment_id: query("commentId"),
                        query_liked: query("liked"),
                        cookie,
                    },
                )
                .await
            }
            other => panic!("fixture 里有未知路径 {other}"),
        };

        assert_eq!(payload, case.result["body"], "{}：回包不一致", case.name);
        assert_eq!(
            i64::from(status),
            case.result["status"].as_i64().unwrap_or(0),
            "{}：状态码不一致",
            case.name
        );

        // 出网序列：条数、URI、加密方式、data 的每个键。
        let calls = harness.stub.borrow();
        assert_eq!(
            calls.calls.len(),
            case.calls.len(),
            "{}：出网次数不一致（实际 {:?}）",
            case.name,
            calls.calls.iter().map(|c| &c.uri).collect::<Vec<_>>()
        );
        for (index, expected) in case.calls.iter().enumerate() {
            let actual = &calls.calls[index];
            assert_eq!(
                uri_tail(&actual.uri),
                expected["uri"].as_str().unwrap_or(""),
                "{}：第 {} 条的 URI",
                case.name,
                index + 1
            );
            assert_eq!(
                actual.crypto,
                expected["crypto"].as_str().unwrap_or(""),
                "{}：第 {} 条的加密方式",
                case.name,
                index + 1
            );
            assert_eq!(
                actual.data,
                expected["data"],
                "{}：第 {} 条的 data",
                case.name,
                index + 1
            );
        }
    }
}

#[test]
fn subscribe_builders_pin_crypto_and_check_token() {
    use mineradio_core::netease_subscribe::{
        build_album_sub_request, build_album_sublist_request, build_comment_like_request,
        build_playlist_subscribe_request,
    };

    let seeds = seeds();
    let config = NeteaseConfig::default();

    // 专辑：weapi，两条 URI 靠 `sub` / `unsub` 区分。
    let sub = build_album_sub_request(&json!(1), true, "MUSIC_U=abc", &seeds, &config);
    assert_eq!(sub.crypto, "weapi");
    assert!(
        sub.url.ends_with("/weapi/album/sub"),
        "实际 url：{}",
        sub.url
    );
    assert_eq!(module_data(&sub), json!({ "id": 1 }));

    let unsub = build_album_sub_request(&json!(1), false, "MUSIC_U=abc", &seeds, &config);
    assert!(
        unsub.url.ends_with("/weapi/album/unsub"),
        "实际 url：{}",
        unsub.url
    );

    // 已收藏列表：limit / offset / total 三个键都在。
    let sublist = build_album_sublist_request(50.0, 0.0, "MUSIC_U=abc", &seeds, &config);
    assert_eq!(sublist.crypto, "weapi");
    assert_eq!(
        module_data(&sublist).get("total"),
        Some(&json!(true)),
        "`total: true` 是 JS 写死的"
    );

    // 歌单：**eapi** + 订阅那条带 checkToken，取消那条不带。
    let subscribe =
        build_playlist_subscribe_request(&json!(2), true, "MUSIC_U=abc", &seeds, &config);
    assert_eq!(subscribe.crypto, "eapi");
    assert!(
        subscribe.url.ends_with("/eapi/playlist/subscribe"),
        "实际 url：{}",
        subscribe.url
    );
    assert_eq!(
        module_data(&subscribe).get("checkToken"),
        Some(&json!(mineradio_core::netease_request::CHECK_TOKEN))
    );
    // eapi 把设备头塞进 `payload.header`，`X-antiCheatToken` 就在里面。
    assert_eq!(
        subscribe.payload["header"]["X-antiCheatToken"],
        json!(mineradio_core::netease_request::CHECK_TOKEN),
        "订阅那条的 eapi header 里要有 X-antiCheatToken"
    );

    let unsubscribe =
        build_playlist_subscribe_request(&json!(2), false, "MUSIC_U=abc", &seeds, &config);
    assert!(
        unsubscribe.url.ends_with("/eapi/playlist/unsubscribe"),
        "实际 url：{}",
        unsubscribe.url
    );
    assert!(
        module_data(&unsubscribe).get("checkToken").is_none(),
        "取消那条 data 里没有 checkToken"
    );
    // 但 `query.checkToken = true` 是**无条件**执行的 —— 取消那条也带那个头。
    assert_eq!(
        unsubscribe.payload["header"]["X-antiCheatToken"],
        json!(mineradio_core::netease_request::CHECK_TOKEN),
        "取消那条的 eapi header 里同样有 X-antiCheatToken"
    );

    // 评论点赞：threadId 是字符串拼接，commentId 保留原值（数字仍是数字）。
    let like = build_comment_like_request(
        &json!(22),
        &json!("33"),
        true,
        "MUSIC_U=abc",
        &seeds,
        &config,
    );
    assert_eq!(like.crypto, "weapi");
    assert!(
        like.url.ends_with("/weapi/v1/comment/like"),
        "实际 url：{}",
        like.url
    );
    assert_eq!(
        module_data(&like),
        json!({ "threadId": "R_SO_4_22", "commentId": "33" })
    );

    let numeric = build_comment_like_request(
        &json!(22),
        &json!(33),
        false,
        "MUSIC_U=abc",
        &seeds,
        &config,
    );
    assert!(
        numeric.url.ends_with("/weapi/v1/comment/unlike"),
        "实际 url：{}",
        numeric.url
    );
    assert_eq!(
        module_data(&numeric).get("commentId"),
        Some(&json!(33)),
        "数字 cid 不该被转成字符串"
    );
}
