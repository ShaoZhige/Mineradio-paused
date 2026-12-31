//! `/api/qq/user/playlists` 与 `/api/qq/playlist/tracks` 的回放。
//!
//! fixture 由 `scripts/record-qq-playlist.js` 产出：切 `handleQQUserPlaylists` /
//! `handleQQPlaylistTracks` 及其依赖，桩替换 `qqGetJSON` / `qqMusicRequest` /
//! `getQQLoginInfo` 与「我的喜欢」封面缓存。
//!
//! 断言三件事：**返回体**、**发出的每一条请求**（URL / 方法 / 头 / 体）、**封面缓存的变化**。
//! 请求序列是真正的契约：分页游标（`sin` / `song_begin`）错一页，上游不会报错，只会回错数据。

use mineradio_core::qq_playlist::{
    handle_qq_playlist_tracks, handle_qq_user_playlists, with_query, QqPlaylistIo,
};
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::HashMap;

/// 与 JS `QQ_HEADERS` 相同的桌面 UA（录制里每条请求都带）。
const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 上游分类，与录制脚本里的 `__route` 同一条规则。
fn route(url: &str, body: &str) -> String {
    if url.contains("fcg_user_created_diss") {
        let query = url.split('?').nth(1).unwrap_or_default();
        let sin = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("sin="))
            .unwrap_or("0");
        return format!("created:{sin}");
    }
    if url.contains("fcg_get_profile_order_asset") {
        let query = url.split('?').nth(1).unwrap_or_default();
        let sin = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("sin="))
            .unwrap_or("0");
        return format!("collected:{sin}");
    }
    if url.contains("fcg_ucc_getcdinfo_byids_cp") {
        let query = url.split('?').nth(1).unwrap_or_default();
        let disstid = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("disstid="))
            .unwrap_or("?");
        return format!("playlist:{disstid}");
    }
    if url.contains("musicu.fcg") {
        let begin = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|payload| {
                payload
                    .get("req_0")
                    .and_then(|req| req.get("param"))
                    .and_then(|param| param.get("song_begin"))
                    .and_then(Value::as_i64)
            })
            .unwrap_or(0);
        return format!("liked:{begin}");
    }
    "unknown".to_string()
}

struct ScriptedIo {
    login: Value,
    upstreams: HashMap<String, Value>,
    covers: RefCell<HashMap<String, String>>,
    log: RefCell<Vec<Value>>,
}

impl ScriptedIo {
    fn from_case(case: &Value, logged_out: Value) -> Self {
        let mut upstreams = HashMap::new();
        if let Some(map) = case["upstreams"].as_object() {
            for (key, plan) in map {
                upstreams.insert(key.clone(), plan.clone());
            }
        }
        let mut covers = HashMap::new();
        if let Some(map) = case["coverCache"].as_object() {
            for (key, value) in map {
                covers.insert(key.clone(), value.as_str().unwrap_or_default().to_string());
            }
        }
        ScriptedIo {
            login: if case["login"].is_null() {
                logged_out
            } else {
                case["login"].clone()
            },
            upstreams,
            covers: RefCell::new(covers),
            log: RefCell::new(Vec::new()),
        }
    }

    fn dispatch(
        &self,
        method: &str,
        url: &str,
        headers: Vec<(&str, String)>,
        body: Option<&str>,
    ) -> Result<String, String> {
        let route = route(url, body.unwrap_or_default());
        let mut header_map = Map::new();
        for (key, value) in headers {
            header_map.insert(key.to_string(), Value::from(value));
        }
        self.log.borrow_mut().push(json!({
            "route": route,
            "url": url,
            "method": method,
            "headers": Value::Object(header_map),
            "body": match body {
                Some(text) => Value::from(text),
                None => Value::Null,
            },
        }));

        let Some(plan) = self.upstreams.get(&route) else {
            return Err(format!("no script for {route}"));
        };
        if let Some(message) = plan["error"].as_str().filter(|text| !text.is_empty()) {
            return Err(message.to_string());
        }
        let status = plan["status"].as_u64().unwrap_or(0);
        if status >= 400 {
            return Err(format!("HTTP {status}"));
        }
        Ok(plan["text"].as_str().unwrap_or_default().to_string())
    }
}

impl QqPlaylistIo for ScriptedIo {
    async fn get_json(
        &self,
        url: &str,
        params: &[(&str, String)],
        referer: &str,
    ) -> Result<Value, String> {
        let full = with_query(url, params);
        let headers = vec![
            ("Referer", referer.to_string()),
            ("User-Agent", UA.to_string()),
        ];
        let text = self.dispatch("GET", &full, headers, None)?;
        mineradio_core::qq_login::parse_json_text(&text)
    }

    async fn musicu(&self, payload: &Value, _cookie: bool) -> Result<Value, String> {
        let body = serde_json::to_string(payload).expect("payload 可序列化");
        let headers = vec![
            ("Referer", "https://y.qq.com/".to_string()),
            ("User-Agent", UA.to_string()),
            ("Content-Type", "application/json;charset=UTF-8".to_string()),
            ("Content-Length", body.len().to_string()),
        ];
        let text = self.dispatch(
            "POST",
            "https://u.y.qq.com/cgi-bin/musicu.fcg",
            headers,
            Some(&body),
        )?;
        serde_json::from_str(&text).map_err(|error| format!("Invalid JSON: {error}"))
    }

    async fn login_info(&self) -> Value {
        self.login.clone()
    }

    fn cached_liked_cover(&self, user_key: &str) -> String {
        self.covers
            .borrow()
            .get(user_key)
            .cloned()
            .unwrap_or_default()
    }

    fn remember_liked_cover(&self, user_key: &str, cover: &str) {
        if cover.is_empty() {
            self.covers.borrow_mut().remove(user_key);
        } else {
            self.covers
                .borrow_mut()
                .insert(user_key.to_string(), cover.to_string());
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

/// 请求按 route 稳定排序后再比：三条并发支路（自建 / 收藏 / 喜欢）在 JS 里由
/// `Promise.allSettled` 同时发出，真实的完成顺序取决于事件循环，不是契约；
/// 契约是「每条请求的参数完全一致、每条路线内部顺序一致」。
fn sorted_requests(value: &Value) -> Vec<Value> {
    let mut requests: Vec<Value> = value.as_array().cloned().unwrap_or_default();
    requests.sort_by_key(|item| item["route"].as_str().unwrap_or_default().to_string());
    requests
}

fn assert_requests(case: &Value, io: &ScriptedIo) {
    let name = case["name"].as_str().unwrap_or_default();
    assert_eq!(
        Value::Array(sorted_requests(&Value::Array(io.log.borrow().clone()))),
        Value::Array(sorted_requests(&case["requests"])),
        "{name}：请求序列"
    );
}

fn assert_covers(case: &Value, io: &ScriptedIo) {
    if !case["coverCacheAfter"].is_object() {
        return;
    }
    let name = case["name"].as_str().unwrap_or_default();
    let expected = case["coverCacheAfter"].clone();
    let actual = Value::Object(
        io.covers
            .borrow()
            .iter()
            .map(|(key, value)| (key.clone(), Value::from(value.clone())))
            .collect(),
    );
    assert_eq!(actual, expected, "{name}：封面缓存");
}

#[test]
fn qq_playlist_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/qq-playlist-cases.jsonl"));
    assert!(cases.len() >= 14, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let handler = case["handler"].as_str().expect("handler 是字符串");
        let io = ScriptedIo::from_case(case, json!({ "provider": "qq", "loggedIn": false }));
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let limit = args.get(1).cloned().unwrap_or_else(|| json!({}));
        let offset = limit.get("offset").cloned().unwrap_or(Value::Null);
        let page_limit = limit.get("limit").cloned().unwrap_or(Value::Null);

        let actual = match handler {
            "handleQQUserPlaylists" => Ok(run_blocking(handle_qq_user_playlists(&io))),
            "handleQQPlaylistTracks" => run_blocking(handle_qq_playlist_tracks(
                &io,
                args.first().and_then(Value::as_str).unwrap_or_default(),
                &page_limit,
                &offset,
            )),
            other => panic!("未知 handler：{other}"),
        };

        assert_requests(case, &io);
        assert_covers(case, &io);

        match &case["result"]["ok"] {
            Value::Bool(true) => {
                let value = actual.unwrap_or_else(|error| panic!("{name}：不该抛，却是 {error}"));
                assert_eq!(value, case["result"]["value"].clone(), "{name}：返回体");
            }
            _ => {
                let error = actual.expect_err(&format!("{name}：应当抛错"));
                assert_eq!(
                    error,
                    case["result"]["error"].as_str().unwrap_or_default(),
                    "{name}：错误文本"
                );
            }
        }
    }
}
