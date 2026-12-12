//! `cuefield/` 数据层五个模块的回放：`cuefield-data-cases.jsonl` 每行一个用例，
//! `outputs` 全部由 JS 自己算出（见 `scripts/record-cuefield-data.js`），
//! 这里用 Rust 复刻同样的调用链，逐字段比对 JSON。
//!
//! 调用链与录制器一致：
//!   1. `parseLrc(input.lrc)` 得到 lrcLines
//!   2. `map` 合并 `input.musicalProfile` / `input.audioMetrics`（只在该键存在时覆盖）
//!   3. `buildCueProfile({ map, track, candidates })`
//!   4. `buildShadowDiagnostics(profile)`、`buildStructureMap({ profile, lrcLines })`
//!   5. 三个 `resolveListeningFloor`（可信结构图 / 固定不可信 map / duration 0）
//!
//! 比对用 `serde_json::Value` 相等（对象键序不参与比较）。数字全部经
//! `json_number` 落成「整数值写成整数」，与 `JSON.stringify` 的形态一致。

use mineradio_core::cuefield::{
    build_cue_profile, build_shadow_diagnostics, build_structure_map, fallback_listen_floor,
    find_hook_entry, find_outgoing_phrase, find_section_entries, find_section_entry,
    overlap_contract_for, parse_lrc, resolve_listening_floor, score_overlap_contract,
};
use mineradio_core::js::{js_number, js_truthy, json_number};
use serde_json::{json, Map, Value};

fn load_cases() -> Vec<Value> {
    include_str!("fixtures/cuefield-data-cases.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 递归找第一处差异；路径形如 `outputs.cueProfile.beats[3].time`。
fn first_diff(expected: &Value, actual: &Value, path: &mut String) -> Option<String> {
    match (expected, actual) {
        (Value::Object(expected_map), Value::Object(actual_map)) => {
            for (key, expected_value) in expected_map {
                path.push('.');
                path.push_str(key);
                match actual_map.get(key) {
                    Some(actual_value) => {
                        if let Some(diff) = first_diff(expected_value, actual_value, path) {
                            return Some(diff);
                        }
                    }
                    None => {
                        return Some(format!("{path}: 缺少字段（期望 {expected_value}）"));
                    }
                }
                path.truncate(path.len() - key.len() - 1);
            }
            for key in actual_map.keys() {
                if !expected_map.contains_key(key) {
                    path.push('.');
                    path.push_str(key);
                    let value = &actual_map[key];
                    return Some(format!("{path}: 多出字段（实际 {value}）"));
                }
            }
            None
        }
        (Value::Array(expected_items), Value::Array(actual_items)) => {
            if expected_items.len() != actual_items.len() {
                return Some(format!(
                    "{path}: 数组长度不同（期望 {}，实际 {}）",
                    expected_items.len(),
                    actual_items.len()
                ));
            }
            for (index, (expected_item, actual_item)) in
                expected_items.iter().zip(actual_items).enumerate()
            {
                path.push_str(&format!("[{index}]"));
                if let Some(diff) = first_diff(expected_item, actual_item, path) {
                    return Some(diff);
                }
                path.truncate(path.len() - format!("[{index}]").len());
            }
            None
        }
        _ if expected == actual => None,
        _ => Some(format!("{path}: 期望 {expected}，实际 {actual}")),
    }
}

fn assert_same_case(name: &str, expected: &Value, actual: &Value) {
    let mut path = String::from("outputs");
    if let Some(diff) = first_diff(expected, actual, &mut path) {
        panic!("[{name}] 第一处差异 {diff}");
    }
}

/// `Number(track && track.duration) || 0`：
/// `track` 是假值 → `Number(undefined)=NaN`；`duration` 缺失同理；最后 `NaN/0` 归 0。
fn duration_sec(input: &Value) -> f64 {
    let raw = match input.get("track") {
        Some(track) if js_truthy(track) => js_number(track.get("duration").unwrap_or(&Value::Null)),
        _ => f64::NAN,
    };
    if raw == 0.0 || raw.is_nan() {
        0.0
    } else {
        raw
    }
}

/// `{ preferAfter: input.preferAfter, before: input.preferAfterBefore }`：
/// JS 里 `undefined` 的键在 `JSON.stringify` 后不存在，这里也只插存在的键。
fn section_opts(input: &Value) -> Value {
    let mut opts = Map::new();
    if let Some(value) = input.get("preferAfter") {
        opts.insert("preferAfter".to_string(), value.clone());
    }
    if let Some(value) = input.get("preferAfterBefore") {
        opts.insert("before".to_string(), value.clone());
    }
    Value::Object(opts)
}

/// `{ before: input.outgoingBefore, maxLookback: input.outgoingLookback }`。
fn outgoing_opts(input: &Value) -> Value {
    let mut opts = Map::new();
    if let Some(value) = input.get("outgoingBefore") {
        opts.insert("before".to_string(), value.clone());
    }
    if let Some(value) = input.get("outgoingLookback") {
        opts.insert("maxLookback".to_string(), value.clone());
    }
    Value::Object(opts)
}

/// 录制器里 `map = { ...input.map }` 后再覆盖文件级 `musicalProfile` / `audioMetrics`。
fn profile_map(input: &Value) -> Value {
    let mut map = input
        .get("map")
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    if let Some(object) = map.as_object_mut() {
        if let Some(value) = input.get("musicalProfile") {
            object.insert("musicalProfile".to_string(), value.clone());
        }
        if let Some(value) = input.get("audioMetrics") {
            object.insert("audioMetrics".to_string(), value.clone());
        }
    }
    map
}

#[test]
fn cuefield_data_matches_every_recorded_case() {
    let cases = load_cases();
    assert!(
        cases.len() >= 12,
        "样本太少：{}（任务要求至少 12 个）",
        cases.len()
    );

    let fallback_map = json!({
        "structureSource": "fallback",
        "structureConfidence": 0.3,
        "protectedUntil": 45,
    });

    let mut lyric_beat_high = 0;
    let mut sustained_drop = 0;
    let mut release_exit = 0;
    let mut natural_tail = 0;
    let mut stable_phrase = 0;
    let mut loudness_available = 0;
    let mut trusted_differs_from_fallback = 0;

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let input = &case["input"];
        let expected = &case["outputs"];

        let lrc_text = input.get("lrc").and_then(Value::as_str).unwrap_or("");
        let lrc_lines = parse_lrc(lrc_text);

        let cue_profile = build_cue_profile(&json!({
            "map": profile_map(input),
            "track": input.get("track").cloned().unwrap_or_else(|| json!({})),
            "candidates": input.get("candidates").cloned().unwrap_or_else(|| json!([])),
        }));
        let shadow = build_shadow_diagnostics(&cue_profile);
        let structure = build_structure_map(&json!({
            "profile": cue_profile,
            "lrcLines": lrc_lines,
        }));

        let duration = duration_sec(input);
        let section_opts = section_opts(input);
        let outgoing_opts = outgoing_opts(input);
        let probes = expected["scoreOverlapContract"]
            .as_array()
            .expect("scoreOverlapContract 是数组");

        let actual = json!({
            "fallbackListenFloor": json_number(fallback_listen_floor(duration)),
            "resolveListeningFloor": {
                "trusted": json_number(resolve_listening_floor(&structure, duration)),
                "fallback": json_number(resolve_listening_floor(&fallback_map, duration)),
                "floor": json_number(resolve_listening_floor(&structure, 0.0)),
            },
            "overlapContractFor": {
                "clean": overlap_contract_for("clean-boundary-handoff"),
                "unknown": overlap_contract_for("definitely-not-a-recipe"),
            },
            "scoreOverlapContract": probes
                .iter()
                .map(|probe| json!({
                    "overlap": probe["overlap"],
                    "contract": probe["contract"],
                    "score": json_number(score_overlap_contract(
                        js_number(&probe["overlap"]),
                        &probe["contract"],
                    )),
                }))
                .collect::<Vec<_>>(),
            "parseLrc": lrc_lines,
            "sectionEntries": find_section_entries(&lrc_lines, Some(&section_opts)),
            "sectionEntry": find_section_entry(&lrc_lines, Some(&section_opts)),
            "hookEntry": find_hook_entry(&lrc_lines, Some(&section_opts)),
            "outgoingPhrase": find_outgoing_phrase(&lrc_lines, Some(&outgoing_opts)),
            "cueProfile": cue_profile,
            "shadowDiagnostics": shadow,
            "structureMap": structure,
        });

        assert_same_case(name, expected, &actual);

        // 记录分支覆盖，测试末尾断言这些路径真被 fixture 钉到。
        if expected["structureMap"]["structureSource"] == "lyric+beat"
            && expected["structureMap"]["structureConfidence"]
                .as_f64()
                .is_some_and(|value| value > 0.8)
        {
            lyric_beat_high += 1;
        }
        if expected["structureMap"]["structureSource"] == "beat-only"
            && expected["structureMap"]["structureConfidence"]
                .as_f64()
                .is_some_and(|value| value > 0.6)
        {
            sustained_drop += 1;
        }
        if expected["structureMap"]["exitCandidates"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["type"] == "release"))
        {
            release_exit += 1;
        }
        if expected["structureMap"]["exitCandidates"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["type"] == "natural-tail"))
        {
            natural_tail += 1;
        }
        if expected["shadowDiagnostics"]["phrase"]["stable"] == Value::Bool(true) {
            stable_phrase += 1;
        }
        if expected["shadowDiagnostics"]["loudness"]["available"] == Value::Bool(true) {
            loudness_available += 1;
        }
        // 三个 floor 调用必须真的分出不同结果，否则「可信/不可信」没被测到。
        let floors = &expected["resolveListeningFloor"];
        if floors["trusted"].as_f64().is_some_and(|value| value > 0.0)
            && floors["trusted"] != floors["fallback"]
        {
            trusted_differs_from_fallback += 1;
        }
    }

    assert!(
        lyric_beat_high >= 2,
        "lyric+beat 0.88 样本太少：{lyric_beat_high}"
    );
    assert!(sustained_drop >= 1, "beat-only sustained 样本缺失");
    assert!(release_exit >= 1, "release exit 样本缺失");
    assert!(natural_tail >= 1, "natural-tail exit 样本缺失");
    assert!(stable_phrase >= 1, "shadow.phrase.stable 样本缺失");
    assert!(loudness_available >= 1, "valid audioMetrics 样本缺失");
    assert!(
        trusted_differs_from_fallback >= 2,
        "结构图可信 / 不可信的 floor 必须有区分：{trusted_differs_from_fallback}"
    );
}

/// 每个用例都要能被单独定位：名字唯一且非空。
#[test]
fn cuefield_case_names_are_unique() {
    let cases = load_cases();
    let mut names = std::collections::HashSet::new();
    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        assert!(!name.is_empty(), "用例名不能为空");
        assert!(names.insert(name.to_string()), "用例名重复：{name}");
    }
}
