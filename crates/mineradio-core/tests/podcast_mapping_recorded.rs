//! `podcast_mapping` 的回放测试：95 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-podcast-weather.js` 生成。录制器不 require `server.js`
//! （顶层会读凭据触发 safeStorage 覆盖），用 `scripts/lib/extract-source-function.js`
//! 切片出 `mapPodcast*` 系列原文。
//!
//! 重点覆盖的是**整键缺席**：`id` / `fee` / `artistId` / `programId` / `radioId`
//! 在 JS 里是 `undefined` 时 `JSON.stringify` 会丢掉这个键，Rust 侧必须同样不插，
//! 而不是插 `null`。

use mineradio_core::podcast_mapping::*;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/podcast-mapping-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

#[test]
fn recorded_podcast_mapping_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let actual: Value = match kind {
            "map-podcast-radio" => map_podcast_radio(arg(&args, 0)),
            "map-podcast-program" => map_podcast_program(arg(&args, 0), arg(&args, 1)),
            "first-array-from" => first_array_from(arg(&args, 0), arg(&args, 1)),
            "map-podcast-voice" => map_podcast_voice(arg(&args, 0)),
            "map-podcast-collection-radio" => {
                map_podcast_collection_radio(arg(&args, 0), arg(&args, 1))
            }
            "podcast-collection-meta" => podcast_collection_meta(arg(&args, 0), arg(&args, 1)),
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 95, "用例条数应与录制时一致");
}
