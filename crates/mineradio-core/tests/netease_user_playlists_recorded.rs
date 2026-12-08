//! `/api/user/playlists` 的编排级回放。
//!
//! 每行 fixture 是 `scripts/record-netease-user-playlists.js` 让 **JS 原码**跑出来的：
//! 「上游收到了什么（uid / limit / offset）」+「路由回了什么」。这里用同一份输入驱动
//! Rust 侧，断言这两件事都一致。
//!
//! 为什么不逐字段手写断言：翻页的停止条件有三条且**顺序**是契约（够数 → 本页不满 →
//! 到总数），分页与全量的分叉靠 `requestedLimit || requestedOffset || has('paged')`
//! 三个 falsy 判断，手抄迟早写错。fixture 里专门有一条 `offset=0` 证明它走的是**全量**。
//!
//! 另一处只有回放能兜住的是**回包形状**：无 `id` 的歌单在 JS 里 `id` 键会整体消失
//! （`undefined` → `JSON.stringify` 丢掉），而 `pl === null` 时保留的是 `id: null`。
//! 两条用例分别钉住。

use std::cell::RefCell;

use serde_json::{json, Value};

use mineradio_core::netease_request::{BuiltRequest, NeteaseConfig, RequestSeeds};
use mineradio_core::netease_user_playlists::{
    handle_user_playlists, PlaylistResponse, PlaylistsLogin, PlaylistsQuery, UserPlaylistsIo,
};

const FIXTURE: &str = include_str!("fixtures/netease-user-playlists-cases.jsonl");

fn seeds() -> RequestSeeds {
    // 回放只关心「发了几趟、每趟带什么 limit/offset」，种子钉死避免加密随机化。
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

/// 按 fixture 的 `script.user_playlist` 应答（支持 `plan` 的逐趟脚本）。
struct FixtureIo {
    plan: Vec<Value>,
    seen: RefCell<Vec<(Value, Value, Value)>>,
}

impl UserPlaylistsIo for FixtureIo {
    fn seeds(&self) -> RequestSeeds {
        seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn send(&self, built: &BuiltRequest) -> Result<PlaylistResponse, String> {
        let index = self.seen.borrow().len();
        self.seen.borrow_mut().push((
            built.payload["uid"].clone(),
            built.payload["limit"].clone(),
            built.payload["offset"].clone(),
        ));
        let entry = self
            .plan
            .get(index)
            .or_else(|| self.plan.last())
            .cloned()
            .unwrap_or_else(|| json!({}));
        if let Some(message) = entry.get("throw").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        Ok(PlaylistResponse {
            status: entry.get("status").and_then(Value::as_i64).unwrap_or(200),
            body: entry.get("body").cloned().unwrap_or_else(|| json!({})),
        })
    }
}

/// 从录制下来的 `path?query` 里取 (limit, offset, paged)。
fn parse_query(query: &str) -> (Option<String>, Option<String>, bool) {
    let tail = query.split_once('?').map(|(_, rest)| rest).unwrap_or("");
    let parsed: Vec<(String, String)> = url::form_urlencoded::parse(tail.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let pick = |name: &str| {
        parsed
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    // `searchParams.has('paged')`：有键就算，空值也算。
    let paged = parsed.iter().any(|(key, _)| key == "paged");
    (pick("limit"), pick("offset"), paged)
}

#[tokio::test]
async fn recorded_user_playlist_cases_match() {
    let mut checked = 0;
    for line in FIXTURE.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).expect("fixture 行必须是 JSON");
        let name = case["name"].as_str().unwrap_or("");
        let cookie = case["cookie"].as_str().unwrap_or("").to_string();
        let (limit, offset, paged) = parse_query(case["query"].as_str().unwrap_or(""));
        let login = PlaylistsLogin {
            logged_in: case["login"]["loggedIn"].as_bool().unwrap_or(false),
            user_id: case["login"]["userId"].clone(),
        };

        // `script.user_playlist`：没有这个键说明该用例一次都不该出网。
        let plan: Vec<Value> = match case["script"]["user_playlist"].get("plan") {
            Some(Value::Array(entries)) => entries.clone(),
            _ => {
                if case["script"]["user_playlist"].is_null() {
                    Vec::new()
                } else {
                    vec![case["script"]["user_playlist"].clone()]
                }
            }
        };
        let io = FixtureIo {
            plan,
            seen: RefCell::new(Vec::new()),
        };

        let outcome = handle_user_playlists(
            &io,
            &login,
            PlaylistsQuery {
                limit: limit.as_deref(),
                offset: offset.as_deref(),
                paged,
            },
            &cookie,
        )
        .await;

        // 1) 上游调用序列：趟数 + 每趟的 (uid, limit, offset)
        let expected_calls = case["calls"].as_array().cloned().unwrap_or_default();
        let actual_calls: Vec<(Value, Value, Value)> = io.seen.borrow().clone();
        assert_eq!(
            actual_calls.len(),
            expected_calls.len(),
            "{name}：出网趟数不一致（实际 {:?}，期望 {:?}）",
            actual_calls,
            expected_calls
        );
        for (index, (expected, actual)) in
            expected_calls.iter().zip(actual_calls.iter()).enumerate()
        {
            assert_eq!(actual.0, expected["uid"], "{name}：第 {index} 趟 uid");
            assert_eq!(actual.1, expected["limit"], "{name}：第 {index} 趟 limit");
            assert_eq!(actual.2, expected["offset"], "{name}：第 {index} 趟 offset");
        }

        // 2) 最终回包（500 那条 core 只回 Err，错误文案要一致）
        let status = case["result"]["status"].as_i64().unwrap_or(200);
        if status >= 400 {
            let error = outcome.expect_err("JS 侧这条是失败的，Rust 侧不该成功");
            assert_eq!(
                error,
                case["result"]["body"]["error"].as_str().unwrap_or(""),
                "{name}：错误文案不一致"
            );
        } else {
            let payload = outcome.unwrap_or_else(|error| panic!("{name}：不该失败（{error}）"));
            assert_eq!(payload, case["result"]["body"], "{name}：回包与 JS 不一致");
        }
        checked += 1;
    }
    assert!(checked >= 20, "至少要有 20 条用例真正跑起来");
}

/// 上游 URI 与加密方式：`user_playlist` 是**显式** weapi（`createOption(query, 'weapi')`）。
///
/// 这条不在回放里（回放拿到的 `BuiltRequest` 已经构造完了），但「少写一个实参就掉到
/// eapi」是这个仓库反复踩的坑，值得单独钉一下。
#[test]
fn request_builder_uses_weapi() {
    use mineradio_core::netease_request::build_request;
    use mineradio_core::netease_user_playlists::build_user_playlist_request;

    let built = build_user_playlist_request(
        &json!("42"),
        200,
        0,
        "MUSIC_U=abc",
        mineradio_core::netease_request::UA_WEAPI_PC,
        &seeds(),
        &NeteaseConfig::default(),
    );
    assert_eq!(built.crypto, "weapi");
    assert!(built.url.starts_with("https://"), "{}", built.url);
    assert_eq!(built.payload["uid"], json!("42"));
    assert_eq!(built.payload["limit"], json!(200));
    assert_eq!(built.payload["offset"], json!(0));
    assert_eq!(built.payload["includeVideo"], json!(true));

    // 顺手确认构造器与 `build_request` 是同一份 URI 常量（防止改一处漏一处）。
    let manual = build_request(
        mineradio_core::netease_user_playlists::USER_PLAYLIST_URI,
        &json!({
            "uid": "42",
            "limit": 200,
            "offset": 0,
            "includeVideo": true
        }),
        &mineradio_core::netease_request::RequestOptions {
            crypto: "weapi".to_string(),
            cookie: json!("MUSIC_U=abc"),
            ua: mineradio_core::netease_request::UA_WEAPI_PC.to_string(),
            real_ip: String::new(),
            e_r: None,
            domain: String::new(),
            check_token: false,
            headers: Vec::new(),
        },
        &seeds(),
        &NeteaseConfig::default(),
    );
    assert_eq!(manual.url, built.url);
    assert_eq!(manual.body, built.body);
}
