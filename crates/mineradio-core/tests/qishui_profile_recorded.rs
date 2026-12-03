//! `qishui_profile` 的回放测试。
//!
//! fixture 由 `scripts/record-qishui-profile.js` 生成：源码原样写进 `server/` 下的
//! 临时文件、末尾追加 `module.exports.__probe = {…}` 再 `require` —— 录的是真实
//! 源码路径（临时文件必须留在 `server/` 里，否则源码顶部的相对 require 会断）。
//!
//! 表头给了 `fixedNow`：会员判定的"过期没有"全看这个钟。

use std::fs;
use std::path::PathBuf;

use mineradio_core::js::js_stringify;
use mineradio_core::qishui_profile::{
    convert_lyric, explicit_negative, explicit_positive, first_image_url, first_url, image_url,
    lyric_timestamp, membership_expiry_millis, membership_from_data, membership_level_value,
    membership_object_state, normalize_lyric_body, normalize_text, normalized_field_key,
    pick_object, playback_membership_from_payload, profile_from_me_data, profile_from_user,
};
use serde_json::{json, Value};

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("qishui-profile-cases.jsonl")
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
        .expect("读不到 fixture，先跑 npm run qishuiprofile:record");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert!(lines.len() > 1, "fixture 至少要有表头 + 一条用例");

    let head: Value = serde_json::from_str(lines[0]).expect("表头不是合法 JSON");
    assert_eq!(head["shape"], "qishui-profile/1");
    let now_ms = head["fixedNow"].as_f64().expect("表头缺 fixedNow");

    let mut seen = 0usize;
    for line in &lines[1..] {
        let case: Value = serde_json::from_str(line).expect("用例不是合法 JSON");
        let kind = case["kind"].as_str().expect("用例要有 kind");
        let note = case["note"].as_str().unwrap_or("");
        let args: Vec<Value> = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];
        let tag = format!("{kind} / {note}");

        // 所有结果统一走 `js_stringify` 比对：键序、`1.0` → `1` 都在这一层归一。
        let same = |actual: Value| {
            assert_eq!(
                js_stringify(&actual),
                js_stringify(expected),
                "{tag}: 结果不一致"
            );
        };

        match kind {
            "normalize-text" => same(Value::String(normalize_text(&arg(&args, 0)))),
            "lyric-body" => same(Value::String(normalize_lyric_body(&arg(&args, 0)))),
            "lyric-timestamp" => same(Value::String(lyric_timestamp(&arg(&args, 0)))),
            "convert-lyric" => same(convert_lyric(&arg(&args, 0))),
            "first-url" => same(Value::String(first_url(&arg(&args, 0)))),
            "image-url" => same(Value::String(image_url(&arg(&args, 0), &arg_str(&args, 1)))),
            "first-image-url" => {
                let suffix = arg_str(&args, 0);
                let values: Vec<&Value> = args[1..].iter().collect();
                same(Value::String(first_image_url(&suffix, &values)));
            }
            "pick-object" => {
                let values: Vec<&Value> = args.iter().collect();
                same(pick_object(&values));
            }
            "profile-user" => same(profile_from_user(&arg(&args, 0))),
            "field-key" => same(Value::String(normalized_field_key(&arg(&args, 0)))),
            "explicit-positive" => same(Value::Bool(explicit_positive(&arg(&args, 0)))),
            "explicit-negative" => same(Value::Bool(explicit_negative(&arg(&args, 0)))),
            "member-level" => same(Value::String(membership_level_value(&arg(&args, 0)))),
            "member-expiry" => same(json!(membership_expiry_millis(&arg(&args, 0)))),
            "object-state" => same(membership_object_state(
                &arg(&args, 0),
                &arg_str(&args, 1),
                now_ms,
            )),
            "membership" => same(membership_from_data(&arg(&args, 0), now_ms)),
            "playback-membership" => same(playback_membership_from_payload(&arg(&args, 0), now_ms)),
            "profile-me" => same(profile_from_me_data(&arg(&args, 0), now_ms)),
            other => panic!("未知的用例类型：{other}"),
        }
        seen += 1;
    }

    assert!(seen >= 200, "只回放了 {seen} 条，fixture 好像被截断了");
}
