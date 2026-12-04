//! `beatmap_cache` 的回放测试：23 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-update-misc.js` 生成。录制器把 `safeBeatMapCacheFile`
//! 返回的完整路径取了 `path.basename()` —— 目录由宿主拼，这一层只保证
//! 「同一个 key 一定落到同一个文件名」，所以 `\\` 与 `/` 的差异不该进断言。
//!
//! `Date.now` 在录制时固定成 `1700000000000`，`savedAt` 用同一个数。

use mineradio_core::beatmap_cache::*;
use serde_json::Value;

const FIXED_NOW: f64 = 1_700_000_000_000.0;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/beatmap-cache-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

#[test]
fn recorded_beatmap_cache_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let actual: Value = match kind {
            "beatmap-file-name" => match beat_map_cache_file_name(arg(&args, 0)) {
                Some(name) => Value::String(name),
                None => Value::Null,
            },
            "compact-beatmap-payload" => compact_beat_map_cache_payload(arg(&args, 0), FIXED_NOW),
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 23, "用例条数应与录制时一致");
}
