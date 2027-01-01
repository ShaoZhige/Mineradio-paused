//! `/api/kugou/user/playlists` 与 `/api/kugou/playlist/tracks` 的回放。
//!
//! fixture 由 `scripts/record-kugou-library.js` 产出：直接 patch `https.request`，
//! 跑的是 `server/kugou-api.js` 的真实控制器代码。
//!
//! 断言三件事：**返回体**、**发出的每一条请求**（URL / 方法 / 头 / 体）、
//! **请求的先后顺序**（`user/playlists` 只有一趟；`playlist/tracks` 分页时
//! 先探第 1 页、再按 `origStart` 折算页码，顺序本身也是契约）。

use mineradio_core::kugou_library::{
    handle_playlist_tracks, handle_user_playlists, KugouIoError, KugouLibraryIo,
};
use mineradio_core::kugou_login::KugouRequest;
use serde_json::{json, Map, Value};
use std::cell::RefCell;

const FIXED_NOW: f64 = 1735689600000.0;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

struct ScriptedIo {
    plan: RefCell<Vec<Value>>,
    log: RefCell<Vec<Value>>,
}

impl ScriptedIo {
    fn from_case(case: &Value) -> Self {
        ScriptedIo {
            plan: RefCell::new(case["plan"].as_array().cloned().unwrap_or_default()),
            log: RefCell::new(Vec::new()),
        }
    }

    fn take_plan(&self, url: &str, body: Option<&str>) -> Option<Value> {
        let body_text = body.unwrap_or_default();
        let mut plan = self.plan.borrow_mut();
        let index = plan.iter().position(|item| {
            let url_matches = item["url"]
                .as_str()
                .is_some_and(|fragment| url.contains(fragment));
            let body_matches = match item["bodyIncludes"].as_str() {
                Some(fragment) => body_text.contains(fragment),
                None => true,
            };
            url_matches && body_matches
        })?;
        Some(plan.remove(index))
    }
}

impl KugouLibraryIo for ScriptedIo {
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, KugouIoError> {
        let mut headers = Map::new();
        for (key, value) in &request.headers {
            headers.insert(key.clone(), Value::from(value.clone()));
        }
        self.log.borrow_mut().push(json!({
            "url": request.url,
            "method": request.method,
            "headers": Value::Object(headers),
            "body": match request.body.as_deref() {
                Some(text) => Value::from(text),
                None => Value::Null,
            },
        }));

        let Some(plan) = self.take_plan(&request.url, request.body.as_deref()) else {
            return Err(KugouIoError::new(format!("no script for {}", request.url)));
        };
        let status = plan["status"].as_u64().unwrap_or(0);
        if status >= 400 {
            return Err(KugouIoError::new(format!("HTTP {status}")));
        }
        let text = plan["body"].as_str().unwrap_or_default();
        let payload: Value = serde_json::from_str(text)
            .map_err(|error| KugouIoError::new(format!("Invalid JSON: {error}")))?;
        if payload.get("status").and_then(Value::as_f64) == Some(0.0) {
            let message = ["error", "msg", "message"]
                .iter()
                .find_map(|key| payload.get(*key).and_then(Value::as_str))
                .unwrap_or("KUGOU_GATEWAY_FAILED")
                .to_string();
            let code = ["error_code", "err_code", "errcode", "errno"]
                .iter()
                .find_map(|key| payload.get(*key).and_then(Value::as_f64))
                .filter(|code| *code != 0.0);
            return Err(match code {
                Some(code) => KugouIoError::with_code(message, code),
                None => KugouIoError::new(message),
            });
        }
        Ok(payload)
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

/// 路由层的夹取规则（与 `server/server.js` 的 `/api/kugou/playlist/tracks` 块一致）：
/// `limit = max(10, min(50, parseInt(limit || '50') || 50))`，`offset = max(0, …)`。
fn route_paging(args: &[Value]) -> (bool, f64, f64) {
    let options = args.get(1).cloned().unwrap_or_else(|| json!({}));
    let paged = options
        .get("paged")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !paged {
        return (false, 50.0, 0.0);
    }
    let limit = options
        .get("limit")
        .and_then(Value::as_f64)
        .filter(|value| *value != 0.0)
        .unwrap_or(50.0)
        .clamp(10.0, 50.0);
    let offset = options
        .get("offset")
        .and_then(Value::as_f64)
        .filter(|value| *value != 0.0)
        .unwrap_or(0.0)
        .max(0.0);
    (true, limit, offset)
}

#[test]
fn kugou_library_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/kugou-library-cases.jsonl"));
    assert!(cases.len() >= 12, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let handler = case["handler"].as_str().expect("handler 是字符串");
        let io = ScriptedIo::from_case(case);
        let cookie = case["cookie"].as_str().unwrap_or_default();
        let args = case["args"].as_array().cloned().unwrap_or_default();

        let actual = match handler {
            "user-playlists" => run_blocking(handle_user_playlists(&io, cookie, FIXED_NOW)),
            "playlist-tracks" => {
                let (paged, pagesize, offset) = route_paging(&args);
                let playlist_id = args.first().cloned().unwrap_or_else(|| json!(""));
                run_blocking(handle_playlist_tracks(
                    &io,
                    &playlist_id,
                    cookie,
                    paged,
                    pagesize,
                    offset,
                    FIXED_NOW,
                ))
            }
            other => panic!("未知 handler：{other}"),
        };

        assert_eq!(
            Value::Array(io.log.borrow().clone()),
            Value::Array(case["requests"].as_array().cloned().unwrap_or_default()),
            "{name}：请求序列"
        );
        assert_eq!(actual, case["result"]["value"].clone(), "{name}：返回体");
    }
}
