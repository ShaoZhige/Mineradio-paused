//! `/api/qq/album/detail` 与 `/api/qq/artist/detail` 的回放。
//!
//! fixture 由 `scripts/record-qq-playlist.js` 的详情组产出：切 `handleQQAlbumDetail` /
//! `handleQQArtistDetail` 与 `getQQAlbumDetail` / `getQQArtistDetail`，桩替换
//! `qqGetJSON` / `qqMusicRequest`。
//!
//! 断言两件事：**返回体**（含 clamp 后的歌数）与**请求**（专辑是 fcg 老接口的 JSONP，
//! 歌手是 musicu 的 `singer` 块；少一个 `needNewCode=0` 上游都可能回 HTML）。

use mineradio_core::qq_artist_album::{
    handle_qq_album_detail, handle_qq_artist_detail, QqArtistAlbumIo,
};
use mineradio_core::qq_playlist::with_query;
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::HashMap;

const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn route(url: &str, body: &str) -> String {
    if url.contains("fcg_v8_album_info_cp") {
        let query = url.split('?').nth(1).unwrap_or_default();
        let mid = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("albummid="))
            .unwrap_or("?");
        return format!("album:{mid}");
    }
    if url.contains("musicu.fcg") {
        let mid = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|payload| {
                payload
                    .get("singer")
                    .and_then(|singer| singer.get("param"))
                    .and_then(|param| param.get("singermid"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "?".to_string());
        return format!("artist:{mid}");
    }
    "unknown".to_string()
}

struct ScriptedIo {
    upstreams: HashMap<String, Value>,
    log: RefCell<Vec<Value>>,
}

impl ScriptedIo {
    fn from_case(case: &Value) -> Self {
        let mut upstreams = HashMap::new();
        if let Some(map) = case["upstreams"].as_object() {
            for (key, plan) in map {
                upstreams.insert(key.clone(), plan.clone());
            }
        }
        ScriptedIo {
            upstreams,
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

impl QqArtistAlbumIo for ScriptedIo {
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
fn qq_artist_album_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/qq-artist-album-cases.jsonl"));
    assert!(cases.len() >= 8, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let handler = case["handler"].as_str().expect("handler 是字符串");
        let io = ScriptedIo::from_case(case);
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let mid = args.first().and_then(Value::as_str).unwrap_or_default();
        let limit = args.get(1).cloned().unwrap_or(Value::Null);

        let actual = match handler {
            "handleQQAlbumDetail" => run_blocking(handle_qq_album_detail(&io, mid, &limit)),
            "handleQQArtistDetail" => run_blocking(handle_qq_artist_detail(&io, mid, &limit)),
            other => panic!("未知 handler：{other}"),
        };

        let mut actual_requests: Vec<Value> = io.log.borrow().clone();
        actual_requests.sort_by_key(|item| item["route"].as_str().unwrap_or_default().to_string());
        let mut expected_requests: Vec<Value> =
            case["requests"].as_array().cloned().unwrap_or_default();
        expected_requests
            .sort_by_key(|item| item["route"].as_str().unwrap_or_default().to_string());
        assert_eq!(
            Value::Array(actual_requests),
            Value::Array(expected_requests),
            "{name}：请求序列"
        );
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
