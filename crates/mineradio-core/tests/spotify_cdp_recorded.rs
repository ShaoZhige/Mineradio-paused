//! `spotify-cdp-cases.jsonl` 的回放：逐条重建入参，比对 JS 生成的那段源码/判断结果。
//!
//! 这一层没有时钟、没有网络，所以不需要桩 —— 每条用例都是「同样的入参 → 逐字节相同的
//! 字符串」或「同样的两个对象 → 相同的布尔」。真正要防的是**抄错一个字符**：
//! 表达式会被注入到 Spotify 客户端里执行，本地编译通过不代表点得动。
//!
//! fixture 里 `undefined` 已经变成 `null`（JSON 数组的规则），所以 Rust 侧一律按
//! 「缺参」处理。这不会漏掉语义：JS 里 `String(undefined || '')` 与
//! `String(null || '')` 本来就同值。

use serde_json::{json, Value};

use mineradio_core::spotify_cdp::{
    bridge_call_expression, command_expression, command_payload, normalize_track_key,
    pick_row_expression, state_expression, track_matches,
};

const FIXTURE: &str = include_str!("fixtures/spotify-cdp-cases.jsonl");

/// 数组下标取值，越界给 `Value::Null`（对应 fixture 里的 `null`）。
fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

/// `null` 与缺参都算「没给」。
fn optional(args: &[Value], index: usize) -> Option<&Value> {
    match args.get(index) {
        None | Some(Value::Null) => None,
        Some(value) => Some(value),
    }
}

#[test]
fn replayed_cases_match_the_recorded_js_output() {
    let mut seen = 0;
    for (line_no, line) in FIXTURE.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let case: Value = serde_json::from_str(line)
            .unwrap_or_else(|err| panic!("第 {} 行不是合法 JSON：{err}", line_no + 1));
        let note = case["note"].as_str().unwrap_or("");
        let kind = case["kind"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        match kind {
            "state" => assert_eq!(
                json!(state_expression()),
                *expected,
                "{note}：状态表达式不一致"
            ),
            "command" => {
                let name = arg(&args, 0).as_str().unwrap_or("");
                let payload = command_payload(name, optional(&args, 1));
                assert_eq!(
                    json!(command_expression(&payload)),
                    *expected,
                    "{note}：命令表达式不一致"
                );
            }
            "pick" => {
                let built = pick_row_expression(optional(&args, 0), optional(&args, 1));
                assert_eq!(json!(built), *expected, "{note}：搜索结果行表达式不一致");
            }
            "bridge" => {
                let method = arg(&args, 0).as_str().unwrap_or("");
                let arg_json = arg(&args, 1).as_str();
                let nonce = arg(&args, 2).as_str().unwrap_or("");
                assert_eq!(
                    json!(bridge_call_expression(method, arg_json, nonce)),
                    *expected,
                    "{note}：桥调用表达式不一致"
                );
            }
            "normalize" => {
                let got = normalize_track_key(optional(&args, 0));
                assert_eq!(json!(got), *expected, "{note}：曲名清洗不一致");
            }
            "matches" => {
                let got = track_matches(optional(&args, 0), optional(&args, 1));
                assert_eq!(json!(got), *expected, "{note}：曲目比对不一致");
            }
            other => panic!("{note}：未知的 kind `{other}`"),
        }
        seen += 1;
    }
    assert_eq!(seen, 62, "fixture 里的用例数量变了？");
}
