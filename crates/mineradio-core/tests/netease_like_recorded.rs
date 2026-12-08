//! `/api/song/like` 与 `/api/song/like/check` 的编排级回放。
//!
//! 每行 fixture 是 `scripts/record-netease-like.js` 让 **JS 原码** 跑出来的：
//! 「上游收到了什么参数」+「路由回了什么」。这里用同一份输入驱动 Rust 侧，
//! 断言这两件事都一致。
//!
//! 为什么不是逐字段抄断言：`check` 有**两级**（直接问 / 拉全表），哪一级被调到、
//! 顺序如何、`trackIds` 那个 JSON 字符串长什么样，都只能靠原码定。手写断言迟早会
//! 把「先问再兜底」写成「直接拉全表」而看不出来。

use std::cell::RefCell;

use serde_json::{json, Map, Value};

use mineradio_core::js::js_string;
use mineradio_core::netease_like::{
    build_like_check_request, build_like_request, build_likelist_request, check_likes, like_flag,
    like_song, LikeIo, LikeResponse, LIKELIST_URI, LIKE_CHECK_URI, LIKE_URI,
};
use mineradio_core::netease_request::{BuiltRequest, NeteaseConfig, RequestSeeds};

const FIXTURE: &str = include_str!("fixtures/netease-like-cases.jsonl");

fn seeds() -> RequestSeeds {
    // 与录制侧无关的部分：这里只关心「发到哪个 URI、带什么 data」。
    RequestSeeds {
        now_ms: 1_700_000_000_000.0,
        anonymous_token: "anon".to_string(),
        device_id: Some("dev".to_string()),
        wnmcid: "wnm".to_string(),
        ntes_nuid_hex: "ab".repeat(16),
        nmtid_hex: "cd".repeat(16),
        request_id_random: 0.25,
        weapi_secret_key: "secret".to_string(),
    }
}

/// 按 fixture 的 `script` 应答的假上游。
struct FixtureIo {
    script: Map<String, Value>,
    seen: RefCell<Vec<(String, Value)>>,
    uid: Option<Value>,
}

impl FixtureIo {
    /// 从 URI 反推是哪一个上游 —— 顺便把「加密方式选错」也变成断言失败。
    ///
    /// 请求构造会把 `"/api/xxx"` 折成 `"/{crypto}/xxx"`（`/api/song/like/check` →
    /// `/eapi/song/like/check`），所以这里比的是**去掉 `/api` 之后**的尾巴。
    fn kind_of(url: &str) -> Option<&'static str> {
        let tail = |uri: &'static str, crypto: &str| {
            let rest = uri.trim_start_matches("/api");
            format!("/{crypto}{rest}")
        };
        if url.ends_with(&tail(LIKE_CHECK_URI, "eapi")) {
            Some("song_like_check")
        } else if url.ends_with(&tail(LIKELIST_URI, "eapi")) {
            Some("likelist")
        } else if url.ends_with(&tail(LIKE_URI, "weapi")) {
            Some("like_song")
        } else {
            None
        }
    }
}

impl LikeIo for FixtureIo {
    fn seeds(&self) -> RequestSeeds {
        seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    fn likelist_uid(&self) -> Option<Value> {
        self.uid.clone()
    }

    async fn send(&self, built: &BuiltRequest) -> Result<LikeResponse, String> {
        let kind =
            Self::kind_of(&built.url).unwrap_or_else(|| panic!("未预期的上游 URI：{}", built.url));
        self.seen
            .borrow_mut()
            .push((kind.to_string(), built.payload.clone()));
        let entry = self
            .script
            .get(kind)
            .cloned()
            .unwrap_or_else(|| panic!("fixture 没给 {kind} 的应答"));
        if let Some(message) = entry.get("throw").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        Ok(LikeResponse {
            status: entry.get("status").and_then(Value::as_i64).unwrap_or(200),
            body: entry.get("body").cloned().unwrap_or(Value::Null),
        })
    }
}

/// 把回放记录的 `calls[].args` 折成「与 Rust payload 同样的形状」，便于逐字比较。
fn expected_args(kind: &str, args: &Value) -> Value {
    match kind {
        "song_like_check" => json!({ "trackIds": args["ids"].clone() }),
        "likelist" => json!({ "uid": args["uid"].clone() }),
        "like_song" => json!({
            "trackId": args["id"].clone(),
            "like": args["like"] == json!("true"),
        }),
        other => panic!("未知的上游：{other}"),
    }
}

/// 只要 payload 里这两个键（其余（alg / time / 加密包装）由请求构造的单测钉）。
fn pick_payload(kind: &str, payload: &Value) -> Value {
    match kind {
        "song_like_check" => json!({ "trackIds": payload["trackIds"].clone() }),
        "likelist" => json!({ "uid": payload["uid"].clone() }),
        "like_song" => json!({
            "trackId": payload["trackId"].clone(),
            "like": payload["like"].clone(),
        }),
        other => panic!("未知的上游：{other}"),
    }
}

/// 从录制下来的 query 里取 `ids`（`|| id` 的语义和路由一致）。
fn raw_ids(query: &str) -> Option<String> {
    // 录制下来的是整条 `path?query`，`form_urlencoded` 只吃问号之后那段。
    let tail = query.split_once('?').map(|(_, rest)| rest).unwrap_or("");
    let parsed: Vec<(String, String)> = url::form_urlencoded::parse(tail.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let pick = |name: &str| {
        parsed
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .filter(|value| !value.is_empty())
    };
    pick("ids").or_else(|| pick("id"))
}

fn cookie_value(case: &Value) -> String {
    case["cookie"].as_str().unwrap_or("").to_string()
}

#[tokio::test]
async fn recorded_like_cases_match() {
    let mut checked = 0;
    for line in FIXTURE.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).expect("fixture 行必须是 JSON");
        let name = case["name"].as_str().unwrap_or("");
        let kind = case["kind"].as_str().unwrap_or("");
        let cookie = cookie_value(&case);
        let script = case["script"].as_object().cloned().unwrap_or_default();

        // 400 那几条：守卫在**任何上游之前**就该拦住。
        if case["result"]["status"].as_i64() == Some(400) {
            assert!(
                case["calls"].as_array().map(Vec::is_empty).unwrap_or(true),
                "{name}：400 之前不该出网"
            );
            continue;
        }

        let io = FixtureIo {
            script,
            seen: RefCell::new(Vec::new()),
            uid: Some(json!("42")),
        };

        let payload = if kind == "check" {
            let query = case["query"].as_str().unwrap_or("");
            check_likes(&io, raw_ids(query).as_deref(), &cookie)
                .await
                .unwrap_or_else(|error| panic!("{name}：不该失败（{error}）"))
        } else {
            // like：id 的优先级（body 先于 query）由 handler 决定，这里只用录制下来的那个。
            let first = case["calls"]
                .as_array()
                .and_then(|calls| calls.first())
                .unwrap_or_else(|| panic!("{name}：没有上游调用"));
            let id = first["args"]["id"].clone();
            let body = case["body"].clone();
            // `url.searchParams.get('like')`：缺键是 `null`，空值也是 falsy。
            let query_like: Option<String> = url::form_urlencoded::parse(
                case["query"]
                    .as_str()
                    .unwrap_or("")
                    .split_once('?')
                    .map(|(_, rest)| rest)
                    .unwrap_or("")
                    .as_bytes(),
            )
            .find(|(key, _)| key == "like")
            .map(|(_, value)| value.into_owned())
            .filter(|value| !value.is_empty());
            let next_like = like_flag(body.get("like"), query_like.as_deref());
            like_song(&io, &id, next_like, &cookie)
                .await
                .unwrap_or_else(|error| panic!("{name}：不该失败（{error}）"))
        };

        // 1) 上游调用序列（种类 + 关键参数）
        let expected_calls: Vec<(String, Value)> = case["calls"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|call| {
                let kind = call["kind"].as_str().expect("call.kind");
                (kind.to_string(), expected_args(kind, &call["args"]))
            })
            .collect();
        let actual_calls: Vec<(String, Value)> = io
            .seen
            .borrow()
            .iter()
            .map(|(kind, payload)| (kind.clone(), pick_payload(kind, payload)))
            .collect();
        assert_eq!(actual_calls, expected_calls, "{name}：上游调用序列不一致");

        // 2) 最终回包
        assert_eq!(
            payload,
            case["result"]["body"],
            "{name}：回包与 JS 不一致（{}）",
            js_string(&case["result"]["body"])
        );
        checked += 1;
    }
    assert!(checked >= 14, "至少要有 14 条真正跑起来的用例");
}

/// 请求构造的两条腿：`like` 是 weapi，`check` / `likelist` 是 eapi。
///
/// 这不在回放里（回放用的是 `send()` 拿到的 `BuiltRequest`，已经构造完了），
/// 但它是**最容易搬错**的一处 —— `createOption(query)` 少个实参就从 weapi 掉到 eapi。
#[test]
fn request_builders_pick_the_same_crypto_as_js() {
    let config = NeteaseConfig::default();
    let seeds = seeds();
    let like = build_like_request(&json!("1"), true, "", "ua", &seeds, &config);
    assert_eq!(like.crypto, "weapi");
    assert!(like.url.starts_with("https://"), "{}", like.url);

    let check = build_like_check_request("[1]", "", "ua", &seeds, &config);
    assert_eq!(check.crypto, "eapi");

    let list = build_likelist_request(&json!("42"), "", "ua", &seeds, &config);
    assert_eq!(list.crypto, "eapi");
}
