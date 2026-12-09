//! 回放 [`mineradio_core::netease_podcast_my`]：28 条由
//! `scripts/record-netease-podcast.js` 从 `server/server.js` 的真实路由块录下来的用例。
//!
//! 特别钉住的几处：
//!
//! - `my` 与 `my/items` **未登录是 200**（不是 401），而且零出网；
//! - `my` 的三路各自 `try/catch`，单条上游挂掉只影响那一条；
//! - `my/items` 没有那层兜底 —— 上游 reject 直接 500 `{items: []}`（**没有 `loggedIn`**）；
//! - `liked` 的两级兜底（sati → record_recent_voice）都吞异常；
//! - clamp 链：路由 `max(6, min(30, parseInt || 18))`、`fetchMyPodcastItems` 里
//!   `max(8, min(60, Number || 30))`。

use std::collections::HashMap;

use serde_json::{json, Value};

use mineradio_core::js::js_truthy;
use mineradio_core::netease_playlist_edit::EditResponse as ApiResponse;
use mineradio_core::netease_podcast_my::{
    handle_podcast_my, handle_podcast_my_items, handle_podcast_search, PodcastIo,
    PodcastMyItemsRequest, PodcastMyRequest, PodcastSearchRequest,
};
use mineradio_core::netease_request::{BuiltRequest, NeteaseConfig, RequestSeeds};

const FIXTURE: &str = include_str!("fixtures/netease-podcast-cases.jsonl");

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

#[derive(Debug, Default)]
struct Call {
    uri: String,
    crypto: String,
    data: Value,
}

struct StubIo {
    script: HashMap<String, Vec<Value>>,
    taken: HashMap<String, usize>,
    calls: Vec<Call>,
}

impl StubIo {
    fn new(script: &Value) -> Self {
        let mut map = HashMap::new();
        if let Value::Object(entries) = script {
            for (uri, entry) in entries {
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

struct Harness {
    stub: std::cell::RefCell<StubIo>,
}

impl PodcastIo for Harness {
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
            return Err(thrown.to_string());
        }
        let status = entry.get("status").and_then(Value::as_i64).unwrap_or(200);
        let body = entry.get("body").cloned().unwrap_or_else(|| json!({}));
        Ok(ApiResponse { status, body })
    }
}

/// `https://music.163.com/weapi/djradio/get/subed` → `/api/djradio/get/subed`。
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

/// `build_request` 自己补的键，模块那份 data 没有。
fn module_data(built: &BuiltRequest) -> Value {
    let mut data = built.payload.clone();
    if let Value::Object(fields) = &mut data {
        fields.remove("e_r");
        fields.remove("csrf_token");
        fields.remove("header");
    }
    data
}

/// 录制脚本记的是 `options.crypto` 原文；空串在 `APP_CONF.encrypt` 为真时落 **eapi**。
fn expected_crypto(raw: &str) -> &str {
    if raw.is_empty() {
        "eapi"
    } else {
        raw
    }
}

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
    cookie: String,
    login: Value,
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
                cookie: value["cookie"].as_str().unwrap_or("").to_string(),
                login: value["login"].clone(),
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
    assert!(all.len() >= 25, "fixture 条数不对：{}", all.len());

    for case in &all {
        let harness = Harness {
            stub: std::cell::RefCell::new(StubIo::new(&case.script)),
        };
        let (path, params) = parse_query(&case.query);
        let query = |key: &str| params.get(key).map(String::as_str);

        let logged_in = case.login.get("loggedIn").map(js_truthy).unwrap_or(false);
        let user_id = case.login.get("userId").cloned().unwrap_or(Value::Null);
        let cookie = "MUSIC_U=abc; __csrf=xyz";

        let (payload, status) = match path.as_str() {
            "/api/podcast/search" => {
                let empty = String::new();
                handle_podcast_search(
                    &harness,
                    &PodcastSearchRequest {
                        keywords: query("keywords").unwrap_or(&empty),
                        query_limit: query("limit"),
                        cookie: if case.cookie.is_empty() { "" } else { cookie },
                    },
                )
                .await
            }
            "/api/podcast/my" => {
                handle_podcast_my(
                    &harness,
                    &PodcastMyRequest {
                        logged_in,
                        user_id,
                        cookie: if case.cookie.is_empty() { "" } else { cookie },
                    },
                )
                .await
            }
            "/api/podcast/my/items" => {
                handle_podcast_my_items(
                    &harness,
                    &PodcastMyItemsRequest {
                        logged_in,
                        user_id,
                        query_key: query("key"),
                        query_limit: query("limit"),
                        query_offset: query("offset"),
                        cookie: if case.cookie.is_empty() { "" } else { cookie },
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
            let want = expected_crypto(expected["crypto"].as_str().unwrap_or(""));
            assert_eq!(
                actual.crypto,
                want,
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

/// 两条 clamp 链各钉一组边界。
#[test]
fn clamps_match_the_js_chain() {
    use mineradio_core::netease_podcast_my::{
        clamp_podcast_limit, clamp_podcast_offset, clamp_search_limit,
    };

    // 路由层：`max(6, min(30, parseInt(limit || '18') || 18))`
    assert_eq!(clamp_search_limit(None), 18);
    assert_eq!(clamp_search_limit(Some("")), 18);
    assert_eq!(clamp_search_limit(Some("100")), 30);
    assert_eq!(clamp_search_limit(Some("1")), 6);
    assert_eq!(clamp_search_limit(Some("abc")), 18);
    // `parseInt` 是前缀解析：`12abc` → 12
    assert_eq!(clamp_search_limit(Some("12abc")), 12);
    assert_eq!(clamp_search_limit(Some("0")), 18);

    // fetchMyPodcastItems 里：`max(8, min(60, Number(limit) || 30))`
    assert_eq!(clamp_podcast_limit(0.0), 30);
    assert_eq!(clamp_podcast_limit(f64::NAN), 30);
    assert_eq!(clamp_podcast_limit(2.0), 8);
    assert_eq!(clamp_podcast_limit(100.0), 60);
    assert_eq!(clamp_podcast_limit(12.0), 12);

    // `max(0, Number(offset) || 0)`
    assert_eq!(clamp_podcast_offset(-5.0), 0);
    assert_eq!(clamp_podcast_offset(f64::NAN), 0);
    assert_eq!(clamp_podcast_offset(20.0), 20);
}

/// 六条上游的加密方式与 URI 各钉一条。
#[test]
fn builders_pin_crypto_and_uri() {
    use mineradio_core::netease_podcast_my::{
        build_dj_paygift_request, build_dj_sublist_request, build_podcast_search_request,
        build_recent_voice_request, build_sati_sub_list_request, build_user_audio_request,
    };

    let seeds = seeds();
    let config = NeteaseConfig::default();
    let cookie = "MUSIC_U=abc";

    let search = build_podcast_search_request("kw", 18, cookie, &seeds, &config);
    assert_eq!(search.crypto, "eapi", "cloudsearch 不给 crypto 实参 → eapi");
    assert!(
        search.url.ends_with("/eapi/cloudsearch/pc"),
        "{}",
        search.url
    );
    assert_eq!(search.payload["type"], json!(1009));

    let sublist = build_dj_sublist_request(12, 0, cookie, &seeds, &config);
    assert_eq!(sublist.crypto, "weapi");
    assert!(sublist.url.ends_with("/weapi/djradio/get/subed"));
    assert_eq!(sublist.payload["total"], json!(true));

    let created = build_user_audio_request(&json!("42"), cookie, &seeds, &config);
    assert_eq!(created.crypto, "weapi");
    assert_eq!(created.payload["userId"], json!("42"));
    assert!(
        created.payload.get("limit").is_none(),
        "user_audio 不吃 limit"
    );

    let paid = build_dj_paygift_request(48, 0, cookie, &seeds, &config);
    assert_eq!(paid.crypto, "weapi");
    assert_eq!(paid.payload["_nmclfl"], json!(1));

    let sati = build_sati_sub_list_request(cookie, &seeds, &config);
    assert_eq!(sati.crypto, "eapi", "sati 也不给 crypto 实参");
    assert_eq!(module_data(&sati), json!({}), "data 是空对象");

    let recent = build_recent_voice_request(48, cookie, &seeds, &config);
    assert_eq!(recent.crypto, "weapi");
    assert_eq!(recent.payload["limit"], json!(48));
}
