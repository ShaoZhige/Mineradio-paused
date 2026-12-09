//! 回放「酷狗推荐 / 喜欢 / 加歌」录制：`scripts/record-kugou-social.js` 的产物。

use std::cell::RefCell;

use mineradio_core::kugou_library::KugouLibraryIo;
use mineradio_core::kugou_login::KugouRequest;
use mineradio_core::kugou_social::{
    handle_add_song, handle_guess_like, handle_like_check, handle_like_toggle,
    tracks_page_via_library, KugouSocialIo,
};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/kugou-social-cases.jsonl");
const COOKIE: &str = "userid=1234567; token=kugou-token; mid=kugou-mid-1; dfid=kugou-dfid-1";

struct Call {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
}

struct ScriptedIo {
    calls: RefCell<Vec<Call>>,
    empty_lists: bool,
    empty_tracks: bool,
    fm_empty: bool,
}

impl ScriptedIo {
    fn new(case: &Value) -> Self {
        let requests = case
            .get("requests")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let routes: Vec<String> = requests
            .iter()
            .map(|request| request["route"].as_str().unwrap_or_default().to_string())
            .collect();
        Self {
            calls: RefCell::new(Vec::new()),
            empty_lists: routes.iter().any(|route| route == "lists") && {
                // 只有「找不到喜欢歌单」的用例把 lists 应答设空：用例结果里带那个错误。
                case["result"]["value"]["error"] == json!("KUGOU_FAVORITE_LIST_NOT_FOUND")
            },
            empty_tracks: case["result"]["value"]["error"] == json!("KUGOU_SONG_NOT_IN_LIST")
                && case["result"]["value"]["success"] == json!(false),
            fm_empty: case["result"]["value"]["error"] == json!("KUGOU_GUESS_EMPTY"),
        }
    }

    fn response(&self, url: &str) -> Value {
        if url.contains("/v1/app_song_list_offset") {
            if self.fm_empty {
                json!({ "status": 1, "data": { "info": [] } })
            } else {
                json!({ "status": 1, "data": { "info": [
                    { "SongName": "推荐一", "FileHash": "FMH1", "SingerName": "歌手甲", "Duration": 200, "AlbumID": 9 },
                    { "SongName": "推荐二", "FileHash": "FMH2", "SingerName": "歌手乙", "Duration": 210, "AlbumID": 10 },
                ] } })
            }
        } else if url.contains("/v7/get_all_list") {
            if self.empty_lists {
                json!({ "status": 1, "data": { "info": { "love": [] } } })
            } else {
                json!({ "status": 1, "data": { "info": { "love": [
                    { "name": "我喜欢", "list_create_listid": "4321", "global_collection_id": "collection_1_2_4321_4" }
                ] } } })
            }
        } else if url.contains("/v4/get_list_all_file") {
            if self.empty_tracks {
                json!({ "status": 1, "data": { "info": [], "total": 0 } })
            } else {
                json!({ "status": 1, "data": {
                    "info": [{ "hash": "H2", "filename": "歌手 - 歌曲", "name": "歌曲", "duration": 180 }],
                    "total": 1
                } })
            }
        } else if url.contains("/v6/add_song") {
            json!({ "status": 1, "error_code": 0, "data": { "listid": "4321" } })
        } else if url.contains("/v4/delete_songs") {
            json!({ "status": 1, "error_code": 0 })
        } else {
            json!({ "status": 1 })
        }
    }

    fn record(&self, request: &KugouRequest) {
        self.calls.borrow_mut().push(Call {
            url: request.url.clone(),
            method: request.method.clone(),
            headers: request.headers.clone(),
            body: request.body.clone(),
        });
    }
}

impl KugouSocialIo for ScriptedIo {
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, String> {
        self.record(request);
        Ok(self.response(&request.url))
    }

    async fn tracks_page(&self, list_id: &str, cookie: &str, offset: f64, now_ms: f64) -> Value {
        tracks_page_via_library(self, list_id, cookie, offset, now_ms).await
    }
}

impl KugouLibraryIo for ScriptedIo {
    async fn request_json(
        &self,
        request: &KugouRequest,
    ) -> Result<Value, mineradio_core::kugou_library::KugouIoError> {
        self.record(request);
        Ok(self.response(&request.url))
    }
}

fn cases() -> Vec<Value> {
    FIXTURE
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn js_headers(value: &Value) -> Vec<(String, String)> {
    value
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn first_diff(left: &str, right: &str) -> String {
    for (index, (a, b)) in left.chars().zip(right.chars()).enumerate() {
        if a != b {
            return format!("第 {index} 个字符：左 {a:?} / 右 {b:?}");
        }
    }
    format!("长度 {} vs {}", left.chars().count(), right.chars().count())
}

#[tokio::test]
async fn kugou_social_recorded_replay_matches_js() {
    let mut checked = 0;
    for case in cases() {
        let name = case["name"].as_str().unwrap();
        let io = ScriptedIo::new(&case);
        let args = &case["args"];
        let cookie = case["cookie"].as_str().unwrap();
        let now = case["now"].as_f64().unwrap();
        let outcome: Result<Value, String> = match case["handler"].as_str().unwrap() {
            "guess_like" => {
                Ok(handle_guess_like(&io, cookie, args["limit"].as_f64().unwrap(), now).await)
            }
            "like_check" => {
                Ok(handle_like_check(&io, cookie, args["hashes"].as_str().unwrap(), now).await)
            }
            "add_song" => {
                handle_add_song(
                    &io,
                    cookie,
                    args["pid"].as_str().unwrap(),
                    &args["song"],
                    now,
                )
                .await
            }
            "like" => {
                handle_like_toggle(
                    &io,
                    cookie,
                    &args["song"],
                    args["like"].as_bool().unwrap(),
                    now,
                )
                .await
            }
            other => panic!("未知 handler {other}"),
        };
        let expected = &case["result"];
        match &outcome {
            Ok(value) => {
                assert_eq!(expected["ok"], json!(true), "{name}");
                assert_eq!(
                    value,
                    &expected["value"],
                    "{name} 结果不一致：{}",
                    first_diff(
                        &serde_json::to_string(value).unwrap(),
                        &serde_json::to_string(&expected["value"]).unwrap()
                    )
                );
            }
            Err(message) => {
                assert_eq!(expected["ok"], json!(false), "{name}");
                assert_eq!(message, expected["error"].as_str().unwrap(), "{name}");
            }
        }
        let wanted = case["requests"].as_array().unwrap();
        let calls = io.calls.borrow();
        assert_eq!(calls.len(), wanted.len(), "{name} 请求条数");
        for (call, wanted) in calls.iter().zip(wanted) {
            if call.url != wanted["url"].as_str().unwrap() {
                eprintln!("[body] {}", call.body.as_deref().unwrap_or(""));
                eprintln!("[body-js] {}", wanted["body"].as_str().unwrap_or(""));
            }
            assert_eq!(call.url, wanted["url"].as_str().unwrap(), "{name} url");
            assert_eq!(
                call.method,
                wanted["method"].as_str().unwrap(),
                "{name} method"
            );
            assert_eq!(
                call.headers,
                js_headers(&wanted["headers"]),
                "{name} headers"
            );
            assert_eq!(
                call.body.as_deref().unwrap_or(""),
                wanted["body"].as_str().unwrap_or(""),
                "{name} body"
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 8);
}

const _: &str = COOKIE;
