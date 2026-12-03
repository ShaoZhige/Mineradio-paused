//! `server_common` 的回放测试：77 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-server-common.js` 生成。那个录制器**不 require server.js**，
//! 而是按函数名切片 —— 因为 `server.js` 顶层会读凭据文件，碰它会触发 safeStorage 解密。
//!
//! `readRequestBody` 是异步流式的，录制侧用 `PassThrough` 造了真实的 `data` / `end` 事件；
//! 这里比对的是「拿到完整文本之后」的解析结果。

use mineradio_core::server_common::*;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/server-common-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

fn js_num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

#[test]
fn recorded_server_common_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let actual: Value = match kind {
            "request-body" => parse_request_body(arg(&args, 0).as_str().unwrap_or("")),
            "api-code" => js_num(normalize_api_code(arg(&args, 0))),
            "api-message" => normalize_api_message(arg(&args, 0)),
            "playback-restriction" => playback_restriction(
                arg(&args, 0).as_str().unwrap_or(""),
                arg(&args, 1).as_str().unwrap_or(""),
                arg(&args, 2).as_str().unwrap_or(""),
                arg(&args, 3).as_str().unwrap_or(""),
                arg(&args, 4),
            ),
            "quality-preference" => {
                Value::String(normalize_quality_preference(arg(&args, 0)).to_string())
            }
            "quality-candidates" => {
                Value::Array(quality_candidates_from(arg(&args, 0), arg(&args, 1)))
            }
            "has-svip" => Value::Bool(has_netease_svip(arg(&args, 0))),
            "clamp-number" => js_num(clamp_number(
                arg(&args, 0),
                arg(&args, 1).as_f64().unwrap_or(0.0),
                arg(&args, 2).as_f64().unwrap_or(0.0),
                arg(&args, 3).as_f64().unwrap_or(0.0),
            )),
            "parse-json-text" => match parse_json_text(arg(&args, 0)) {
                Ok(value) => serde_json::json!({ "ok": true, "value": value }),
                Err(_) => serde_json::json!({ "ok": false }),
            },
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 77, "用例条数应与录制时一致");
}
