//! `/api/podcast/detail` 与 `/api/podcast/programs` 的回放。
//!
//! 录制器：`scripts/record-podcast-detail.js` → 两份 fixture（7 条 + 64 条）。
//!
//! 每条钉四件事：
//! 1. **`rid` 的取法**：`id` 空串会继续看 `rid`；两者都空则 handler 直接 400（不发上游）。
//! 2. **上游参数**：`dj_program` 收到 `limit`（clamp 到 10~60）、`offset`（≥0）、`asc: false`。
//! 3. **映射**：`mapPodcastRadio` / `mapPodcastProgram` 的真实现（本仓 core 侧同源），
//!    包括 `.filter(p => p.id && p.name)` 这一层过滤。
//! 4. **应答键序**：`bodyText` 逐字节比 —— `Value` 的 `PartialEq` 不看顺序。

use mineradio_core::podcast_detail::{
    build_podcast_detail_body, build_podcast_programs_body, clamp_program_limit,
    clamp_program_offset, podcast_radio_id,
};
use mineradio_core::podcast_hot::PodcastResponse;
use serde_json::{Map, Value};

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn detail_cases() -> Vec<Value> {
    load(include_str!("fixtures/podcast-detail-cases.jsonl"))
}

fn programs_cases() -> Vec<Value> {
    load(include_str!("fixtures/podcast-programs-cases.jsonl"))
}

/// `?id=…&rid=…&limit=…&offset=…` 解析成查询表（与 `parse_query` 同语义）。
fn parse_query(raw: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in url::form_urlencoded::parse(raw.trim_start_matches('?').as_bytes()) {
        out.insert(key.into_owned(), Value::String(value.into_owned()));
    }
    out
}

#[test]
fn podcast_detail_route_matches_js() {
    let cases = detail_cases();
    assert_eq!(cases.len(), 7, "fixture 条数变了，同步更新断言");

    for case in &cases {
        let name = case["name"].as_str().expect("每条都有 name");
        let script = &case["script"]["dj_detail"];
        let response = if let Some(message) = script.get("throw").and_then(Value::as_str) {
            PodcastResponse {
                body: Value::Null,
                error: Some(message.to_string()),
            }
        } else {
            PodcastResponse {
                body: script.get("body").cloned().unwrap_or_else(|| Value::Null),
                error: None,
            }
        };
        // 500 的应答（形如 {error}）由 handler 组装，core 只负责成功路径。
        if case["result"]["status"].as_u64() == Some(500) {
            assert!(script.get("throw").is_some(), "{name}: 500 但没有 throw");
            let upstream = &case["upstream"][0];
            assert_eq!(
                upstream["kind"],
                Value::String("dj_detail".into()),
                "{name}"
            );
            continue;
        }

        let body = build_podcast_detail_body(&response);

        let expected = &case["result"]["body"];
        assert_eq!(&body, expected, "{name}: 应答不一致");
        assert_eq!(
            serde_json::to_string(&body).expect("能序列化"),
            case["bodyText"].as_str().expect("bodyText 是字符串"),
            "{name}: 序列化文本（含键序）不一致"
        );

        // 上游参数：rid 是字符串，cookie 原样，timestamp 是数字。
        let upstream = &case["upstream"][0];
        assert_eq!(
            upstream["kind"],
            Value::String("dj_detail".into()),
            "{name}"
        );
        assert_eq!(
            upstream["cookie"],
            Value::String("MUSIC_U=abc".into()),
            "{name}"
        );
        assert_eq!(
            upstream["timestampType"],
            Value::String("number".into()),
            "{name}"
        );
    }
}

#[test]
fn podcast_programs_route_matches_js() {
    let cases = programs_cases();
    assert_eq!(cases.len(), 64, "fixture 条数变了，同步更新断言");

    for case in &cases {
        let name = case["name"].as_str().expect("每条都有 name");
        let query = case["query"].as_str().unwrap_or("");
        let query_map = parse_query(query);

        let status = case["result"]["status"].as_u64().unwrap_or(0);
        let Some(rid) = podcast_radio_id(&query_map) else {
            // 400：handler 的早退，不发上游。core 不参与。
            assert_eq!(status, 400, "{name}: 缺 rid 时应当是 400");
            assert!(
                case["upstream"]
                    .as_array()
                    .map(Vec::is_empty)
                    .unwrap_or(true),
                "{name}: 400 时不该发上游"
            );
            continue;
        };
        assert!(
            status == 200 || status == 500,
            "{name}: 状态码意外 {status}"
        );
        assert!(!rid.is_empty(), "{name}: rid 不该是空串");

        let script = &case["script"]["dj_program"];
        let response = if let Some(message) = script.get("throw").and_then(Value::as_str) {
            PodcastResponse {
                body: Value::Null,
                error: Some(message.to_string()),
            }
        } else {
            PodcastResponse {
                body: script.get("body").cloned().unwrap_or_else(|| Value::Null),
                error: None,
            }
        };
        // 500 的应答由 handler 组装（形如 {error, programs: []}）。
        if status == 500 {
            assert!(script.get("throw").is_some(), "{name}: 500 但没有 throw");
            assert_eq!(
                case["upstream"][0]["asc"],
                Value::Bool(false),
                "{name}: 失败前也该按 asc:false 发出去"
            );
            continue;
        }

        let body = build_podcast_programs_body(&response, &rid);

        let expected = &case["result"]["body"];
        assert_eq!(&body, expected, "{name}: 应答不一致");
        assert_eq!(
            serde_json::to_string(&body).expect("能序列化"),
            case["bodyText"].as_str().expect("bodyText 是字符串"),
            "{name}: 序列化文本（含键序）不一致"
        );

        // 上游参数：limit / offset 必须与 clamp 的结果一致，asc 恒 false。
        let upstream = &case["upstream"][0];
        let limit =
            clamp_program_limit(query_map.get("limit").and_then(Value::as_str).unwrap_or(""));
        let offset = clamp_program_offset(
            query_map
                .get("offset")
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        assert_eq!(upstream["rid"], Value::String(rid.clone()), "{name}");
        assert_eq!(
            upstream["limit"],
            Value::from(limit),
            "{name}: limit 不一致"
        );
        assert_eq!(
            upstream["offset"],
            Value::from(offset),
            "{name}: offset 不一致"
        );
        assert_eq!(
            upstream["asc"],
            Value::Bool(false),
            "{name}: asc 必须恒 false"
        );
        assert_eq!(
            upstream["cookie"],
            Value::String("MUSIC_U=abc".into()),
            "{name}"
        );
    }
}
