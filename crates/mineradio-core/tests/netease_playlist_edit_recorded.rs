//! `/api/playlist/create` 与 `/api/playlist/add-song` 的编排级回放。
//!
//! fixture 由 `scripts/record-netease-playlist-edit.js` 让 **JS 原码**跑出来：路由块与
//! `requireLogin` 从 `server.js` 切、`normalizeApiCode` / `normalizeApiMessage` 也切原文，
//! 三条上游直接 `require` 官方 API 包的真模块（`512` 翻倍重试、`[{type:3,id}]` 摊平这些
//! 规则都在模块里），只把 `request` 换成按脚本应答的桩。
//!
//! 于是这份用例钉住的是三件事同时一致：
//!
//! 1. **上游收到了什么**（URI / 加密方式 / data：`op`、`pid`、`trackIds` 那段 JSON 串、
//!    `imme`、`id`、`tracks`）；
//! 2. **路由回了什么**（嵌套还是扁平的 `body`、`attempts` 两条、409/401/500 的选择）；
//! 3. **有没有作废曲目索引缓存**（`invalidateNeteasePlaylistTrackIndex`）。
//!
//! 三条上游都是写操作（真打一次就动用户账号），所以这份回放是它们唯一的行为证据。

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{json, Value};

use mineradio_core::netease_playlist_edit::{
    handle_add_song, handle_playlist_create, AddSongRequest, CreateRequest, EditLogin,
    EditResponse, PlaylistEditIo,
};
use mineradio_core::netease_request::{BuiltRequest, NeteaseConfig, RequestSeeds};

const FIXTURE: &str = include_str!("fixtures/netease-playlist-edit-cases.jsonl");

fn seeds() -> RequestSeeds {
    // 回放只关心「发了几趟、每趟带什么 data」，种子钉死避免加密随机化。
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

/// 按 fixture 的 `script` 应答：键是上游 URI，`plan` 是「第 N 趟回什么」。
struct FixtureIo {
    script: Value,
    /// 全局有序的调用记录（与 fixture 的 `calls` 顺序比）。
    seen: RefCell<Vec<Value>>,
    /// 每个 URI 各自数到第几趟（`plan` 要用）。
    counts: RefCell<HashMap<String, usize>>,
}

impl PlaylistEditIo for FixtureIo {
    fn seeds(&self) -> RequestSeeds {
        seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn send(&self, built: &BuiltRequest) -> Result<EditResponse, String> {
        // fixture 里的 uri 是 `/api/...`；实际 URL 是 `…/weapi/...` 或 `…/eapi/...`。
        let tail = [
            "/api/playlist/create",
            "/api/playlist/manipulate/tracks",
            "/api/playlist/track/add",
        ]
        .into_iter()
        .find(|candidate| built.url.ends_with(candidate.trim_start_matches("/api")))
        .unwrap_or_else(|| panic!("不认识的 URL：{}", built.url));

        self.seen.borrow_mut().push(json!({
            "uri": tail,
            "crypto": built.crypto,
            "data": built.payload,
        }));

        let entry = self
            .script
            .get(tail)
            .unwrap_or_else(|| panic!("fixture 没给 {tail} 的脚本"));
        let index = {
            let mut counts = self.counts.borrow_mut();
            let slot = counts.entry(tail.to_string()).or_insert(0);
            let current = *slot;
            *slot += 1;
            current
        };
        let selected = match entry.get("plan").and_then(Value::as_array) {
            Some(plan) => plan
                .get(index)
                .or_else(|| plan.last())
                .cloned()
                .unwrap_or_else(|| json!({})),
            None => entry.clone(),
        };

        if let Some(answer) = selected.get("throwAnswer") {
            // 桩里抛的是 `request()` reject 出来的那个对象；`as_answer` 只保留 msg
            //（`{status:502, body:{code:502, msg}}`），所以这里断言形状没被改坏。
            assert_eq!(
                answer["status"],
                json!(502),
                "throwAnswer 的形状变了，`as_answer` 需要跟着改"
            );
            assert_eq!(
                answer["body"]["code"],
                json!(502),
                "throwAnswer 的 code 不是 502"
            );
            let message = answer["body"]["msg"].as_str().unwrap_or("");
            return Err(message.to_string());
        }
        Ok(EditResponse {
            status: selected
                .get("status")
                .and_then(Value::as_i64)
                .unwrap_or(200),
            body: selected.get("body").cloned().unwrap_or_else(|| json!({})),
        })
    }
}

/// 从录制的 `path?query` 里取查询串。
fn parse_query(query: &str) -> Vec<(String, String)> {
    let tail = query.split_once('?').map(|(_, rest)| rest).unwrap_or("");
    url::form_urlencoded::parse(tail.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

fn pick<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

#[tokio::test]
async fn recorded_playlist_edit_cases_match() {
    let mut checked = 0;
    for line in FIXTURE.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).expect("fixture 行必须是 JSON");
        let name = case["name"].as_str().unwrap_or("");
        let cookie = case["cookie"].as_str().unwrap_or("").to_string();
        let method = case["method"].as_str().unwrap_or("POST");
        let route = case["query"]
            .as_str()
            .unwrap_or("")
            .split('?')
            .next()
            .unwrap_or("");
        // `req.method === 'POST' ? await readRequestBody(req) : {}`
        let body = if method == "POST" {
            case["body"].clone()
        } else {
            json!({})
        };
        let pairs = parse_query(case["query"].as_str().unwrap_or(""));
        let login = EditLogin {
            logged_in: case["login"]["loggedIn"].as_bool().unwrap_or(false),
            user_id: case["login"]["userId"].clone(),
        };

        let io = FixtureIo {
            script: case["script"].clone(),
            seen: RefCell::new(Vec::new()),
            counts: RefCell::new(HashMap::new()),
        };

        let (payload, status) = match route {
            "/api/playlist/create" => {
                handle_playlist_create(
                    &io,
                    &login,
                    CreateRequest {
                        body: &body,
                        query_name: pick(&pairs, "name"),
                        query_privacy: pick(&pairs, "privacy"),
                        cookie: &cookie,
                    },
                )
                .await
            }
            "/api/playlist/add-song" => {
                handle_add_song(
                    &io,
                    &login,
                    AddSongRequest {
                        body: &body,
                        query_pid: pick(&pairs, "pid"),
                        query_id: pick(&pairs, "id"),
                        query_ids: pick(&pairs, "ids"),
                        cookie: &cookie,
                    },
                )
                .await
            }
            other => panic!("{name}：未知路由 {other}"),
        };

        // 1) 上游调用序列：URI / 加密 / data 的每个键都要一致。
        //
        //    data 只比 fixture 里出现的键 —— `built.payload` 另外带着 `e_r`、
        //    `csrf_token`（weapi）或 `header`（eapi），那些由 `netease_request` 自己的
        //    单测管。加密方式那条：fixture 记的是 `createOption` 的实参，空串意味着
        //    「按 APP_CONF.encrypt 落 eapi」。
        let expected_calls = case["calls"].as_array().cloned().unwrap_or_default();
        let actual_calls = io.seen.borrow().clone();
        assert_eq!(
            actual_calls.len(),
            expected_calls.len(),
            "{name}：出网趟数不一致（实际 {actual_calls:?}，期望 {expected_calls:?}）"
        );
        for (index, (expected, actual)) in
            expected_calls.iter().zip(actual_calls.iter()).enumerate()
        {
            assert_eq!(actual["uri"], expected["uri"], "{name}：第 {index} 趟 URI");
            let expected_crypto = match expected["crypto"].as_str().unwrap_or("") {
                "" => "eapi",
                explicit => explicit,
            };
            assert_eq!(
                actual["crypto"], expected_crypto,
                "{name}：第 {index} 趟加密方式"
            );
            if let Some(data) = expected["data"].as_object() {
                for (key, value) in data {
                    assert_eq!(
                        &actual["data"][key], value,
                        "{name}：第 {index} 趟 data.{key}"
                    );
                }
            }
        }

        // 2) 回包状态码与体。
        assert_eq!(
            status,
            case["result"]["status"].as_u64().unwrap_or(0) as u16,
            "{name}：状态码"
        );
        assert_eq!(payload, case["result"]["body"], "{name}：回包与 JS 不一致");

        // 3) 收藏成功才作废索引（`invalidateNeteasePlaylistTrackIndex(pid)` 是路由的最后一步，
        //    真正的作废在 handler 里；这里只确认「什么时候该作废」）。
        let expected_invalidations = case["invalidations"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if payload["success"] == json!(true) {
            // `String(id || '')`：`pid` 在回包里是数字，作废用的键是字符串。
            assert_eq!(
                expected_invalidations,
                vec![json!(mineradio_core::js::js_string(&payload["pid"]))],
                "{name}：成功时应作废该歌单的曲目索引"
            );
        } else {
            assert!(
                expected_invalidations.is_empty(),
                "{name}：失败时不该动作废"
            );
        }

        checked += 1;
    }
    assert!(checked >= 25, "至少要有 25 条用例真正跑起来");
}

/// 三条上游的 URI 与加密方式：`playlist_tracks` 少一个 crypto 实参就掉到 **eapi**，
/// 另两条是显式 weapi。回放拿到的 `BuiltRequest` 已构造完，所以单独钉一遍。
#[test]
fn request_builders_pick_the_right_crypto() {
    use mineradio_core::netease_playlist_edit::{
        build_create_request, build_manipulate_request, build_track_add_request,
    };

    let config = NeteaseConfig::default();
    let create = build_create_request("名字", "0", "MUSIC_U=abc", &seeds(), &config);
    assert_eq!(create.crypto, "weapi");
    assert!(
        create.url.ends_with("/weapi/playlist/create"),
        "{}",
        create.url
    );
    assert_eq!(create.payload["type"], json!("NORMAL"));
    assert_eq!(create.payload["privacy"], json!("0"));

    let tracks = vec![json!("34"), json!("56")];
    let manipulate = build_manipulate_request("add", &json!("12"), &tracks, "", &seeds(), &config);
    assert_eq!(manipulate.crypto, "eapi");
    assert!(
        manipulate.url.ends_with("/eapi/playlist/manipulate/tracks"),
        "{}",
        manipulate.url
    );
    assert_eq!(manipulate.payload["trackIds"], json!("[\"34\",\"56\"]"));
    assert_eq!(manipulate.payload["imme"], json!("true"));

    let add = build_track_add_request(&json!("12"), &tracks, "MUSIC_U=abc", &seeds(), &config);
    assert_eq!(add.crypto, "weapi");
    assert!(
        add.url.ends_with("/weapi/playlist/track/add"),
        "{}",
        add.url
    );
    assert_eq!(
        add.payload["tracks"],
        json!("[{\"type\":3,\"id\":\"34\"},{\"type\":3,\"id\":\"56\"}]")
    );
}

/// eapi 那条不该带着 weapi 的桌面 UA 出门 —— `createOption(query)` 的 `ua` 是空串，
/// `request.js` 于是挑 `chooseUserAgent('api','iphone')`。
#[test]
fn manipulate_request_uses_the_iphone_ua() {
    use mineradio_core::netease_playlist_edit::build_manipulate_request;
    use mineradio_core::netease_request::UA_API_IPHONE;

    let built = build_manipulate_request(
        "add",
        &json!("12"),
        &[json!("34")],
        "",
        &seeds(),
        &NeteaseConfig::default(),
    );
    let ua = built
        .headers
        .iter()
        .find(|(key, _)| key == "User-Agent")
        .map(|(_, value)| value.clone())
        .expect("eapi 请求必须有 User-Agent");
    assert_eq!(ua, UA_API_IPHONE);
}
