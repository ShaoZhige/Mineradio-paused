//! `/api/kugou/lyric` 的回放。
//!
//! fixture 由 `scripts/record-kugou-lyric.js` 产出：直接 patch `https.request`，
//! 跑的是 `server/kugou-api.js` 的真实 `handleKugouLyric`（搜索 → 下载 → base64 判定）。
//!
//! 断言两件事：**返回体**与**每一条请求**（URL 的查询串顺序本身也是契约：
//! `ver,man,client,keyword,duration,hash[,album_audio_id]`）。

use mineradio_core::kugou_lyric::{handle_kugou_lyric, KugouLyricIo};
use serde_json::{json, Map, Value};
use std::cell::RefCell;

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

    fn take_plan(&self, url: &str) -> Option<Value> {
        let mut plan = self.plan.borrow_mut();
        let index = plan.iter().position(|item| {
            item["url"]
                .as_str()
                .is_some_and(|fragment| url.contains(fragment))
        })?;
        Some(plan.remove(index))
    }
}

impl KugouLyricIo for ScriptedIo {
    async fn request_json(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
        _timeout_ms: f64,
    ) -> Result<Value, String> {
        let mut header_map = Map::new();
        for (key, value) in headers {
            header_map.insert((*key).to_string(), Value::from(value.clone()));
        }
        self.log.borrow_mut().push(json!({
            "url": url,
            "method": "GET",
            "headers": Value::Object(header_map),
            "body": Value::Null,
        }));

        let Some(plan) = self.take_plan(url) else {
            return Err(format!("no script for {url}"));
        };
        let status = plan["status"].as_u64().unwrap_or(0);
        if status >= 400 {
            return Err(format!("HTTP {status}"));
        }
        serde_json::from_str(plan["body"].as_str().unwrap_or_default())
            .map_err(|error| format!("Invalid JSON: {error}"))
    }
}

#[tokio::test]
async fn kugou_lyric_matches_every_recorded_case() {
    let text = include_str!("fixtures/kugou-lyric-cases.jsonl");
    let cases = load(text);
    assert!(!cases.is_empty(), "fixture 不能为空");
    for case in cases {
        let name = case["name"].as_str().unwrap_or("?");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let arg = |index: usize| args.get(index).cloned().unwrap_or(Value::Null);

        let io = ScriptedIo::from_case(&case);
        let actual = handle_kugou_lyric(&io, &json_string(&arg(0)), &json_string(&arg(1)), &arg(2))
            .await
            .unwrap_or_else(|error| json!({ "error": error }));

        assert_eq!(actual, case["result"]["value"].clone(), "{name}：返回体");
        assert_eq!(
            Value::Array(io.log.borrow().clone()),
            case["requests"].clone(),
            "{name}：请求序列"
        );
        assert!(
            io.plan.borrow().is_empty(),
            "{name}：还有 {} 条场景没用上",
            io.plan.borrow().len()
        );
    }
}

fn json_string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}
