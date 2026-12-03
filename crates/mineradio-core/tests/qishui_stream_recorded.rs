//! `qishui_stream` 的回放测试。
//!
//! fixture 由 `scripts/record-qishui-stream.js` 生成（同样的 `server/` 临时文件 +
//! `__probe` 注入法，因为源码顶部是相对 require）。
//!
//! 这一层不读钟也不读随机，所以表头只有 `shape`。

use std::fs;
use std::path::PathBuf;

use mineradio_core::js::js_stringify;
use mineradio_core::qishui_stream::{
    best_stream_candidate, best_stream_candidate_for_membership, better_stream_candidate,
    bitrate_for_ui, bitrate_from_size, bitrate_from_url, collect_video_model_streams,
    higher_required_tier, maybe_parse_json, membership_tier, normalize_bitrate_kbps,
    normalize_duration_seconds, normalize_required_tier, object_number, object_string, pick_array,
    playback_level, quality_rank, required_tier_allowed, stream_allowed_for_membership,
    stream_from_object, stream_required_tier, stream_url_from, track_playback_restriction,
    video_model_play_auth, video_model_quality_hint,
};
use serde_json::{json, Value};

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("qishui-stream-cases.jsonl")
}

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

fn arg_str(args: &[Value], index: usize) -> String {
    args.get(index)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

#[test]
fn replayed_cases_match_the_recorded_js_output() {
    let raw = fs::read_to_string(fixture_path())
        .expect("读不到 fixture，先跑 npm run qishuistream:record");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert!(lines.len() > 1, "fixture 至少要有表头 + 一条用例");

    let head: Value = serde_json::from_str(lines[0]).expect("表头不是合法 JSON");
    assert_eq!(head["shape"], "qishui-stream/1");

    let mut seen = 0usize;
    for line in &lines[1..] {
        let case: Value = serde_json::from_str(line).expect("用例不是合法 JSON");
        let kind = case["kind"].as_str().expect("用例要有 kind");
        let note = case["note"].as_str().unwrap_or("");
        let args: Vec<Value> = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];
        let tag = format!("{kind} / {note}");

        let same = |actual: Value| {
            assert_eq!(
                js_stringify(&actual),
                js_stringify(expected),
                "{tag}: 结果不一致"
            );
        };

        match kind {
            "pick-array" => {
                let values: Vec<&Value> = args.iter().collect();
                same(pick_array(&values));
            }
            "object-string" => {
                let keys: Vec<String> = args[1]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| item.as_str().unwrap_or("").to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
                same(Value::String(object_string(&arg(&args, 0), &keys)));
            }
            "object-number" => {
                let keys: Vec<String> = args[1]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| item.as_str().unwrap_or("").to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
                same(json!(object_number(&arg(&args, 0), &keys)));
            }
            "duration-seconds" => same(json!(normalize_duration_seconds(&arg(&args, 0)))),
            "bitrate-kbps" => same(json!(normalize_bitrate_kbps(&arg(&args, 0)))),
            "bitrate-for-ui" => same(json!(bitrate_for_ui(&arg(&args, 0)))),
            "quality-rank" => same(json!(quality_rank(
                &arg(&args, 0),
                &arg(&args, 1),
                &arg(&args, 2)
            ))),
            "playback-level" => same(Value::String(playback_level(
                &arg(&args, 0),
                &arg(&args, 1),
                &arg(&args, 2),
            ))),
            "better-candidate" => {
                let a = arg(&args, 0);
                let b = arg(&args, 1);
                let b = if b.is_null() { None } else { Some(&b) };
                same(Value::Bool(better_stream_candidate(Some(&a), b)));
            }
            "best-candidate" => same(best_stream_candidate(&arg(&args, 0))),
            "restriction" => same(track_playback_restriction(&arg(&args, 0))),
            "required-tier" => same(Value::String(normalize_required_tier(&arg(&args, 0)))),
            "higher-tier" => same(Value::String(higher_required_tier(
                &arg(&args, 0),
                &arg(&args, 1),
            ))),
            "stream-tier" => same(Value::String(stream_required_tier(&arg(&args, 0)))),
            "membership-tier" => same(Value::String(membership_tier(&arg(&args, 0)))),
            "tier-allowed" => same(Value::Bool(required_tier_allowed(
                &arg(&args, 0),
                &arg(&args, 1),
            ))),
            "stream-allowed" => same(Value::Bool(stream_allowed_for_membership(
                &arg(&args, 0),
                &arg(&args, 1),
            ))),
            "best-for-membership" => same(best_stream_candidate_for_membership(
                &arg(&args, 0),
                &arg(&args, 1),
            )),
            "stream-url" => same(Value::String(stream_url_from(&arg(&args, 0)))),
            "bitrate-from-url" => same(json!(bitrate_from_url(&arg(&args, 0)))),
            "bitrate-from-size" => same(json!(bitrate_from_size(&arg(&args, 0), &arg(&args, 1)))),
            "stream-object" => same(stream_from_object(&arg(&args, 0), &arg(&args, 1))),
            "maybe-json" => same(maybe_parse_json(&arg(&args, 0))),
            "collect-streams" => {
                let mut out: Vec<Value> = Vec::new();
                collect_video_model_streams(
                    &arg(&args, 0),
                    &arg_str(&args, 1),
                    &arg(&args, 2),
                    &mut out,
                );
                same(Value::Array(out));
            }
            "play-auth" => same(Value::String(video_model_play_auth(&arg(&args, 0)))),
            "quality-hint" => same(Value::String(video_model_quality_hint(&arg(&args, 0)))),
            other => panic!("未知的用例类型：{other}"),
        }
        seen += 1;
    }

    assert!(seen >= 220, "只回放了 {seen} 条，fixture 好像被截断了");
}
