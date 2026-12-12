//! 第六十七刀「配方层」的回放：每行一个用例，
//! `outputs` 全部由原版 JS 自己算出（见 `scripts/record-cuefield-recipes.js`），
//! 这里用 Rust 复刻同一组函数并逐字段比对 JSON。
//!
//! fixture 的 `fn` 决定调用哪个函数，`args` 就是实参：
//! - 键缺失 = JS `undefined`（缺省参数生效）→ Rust 传 `None`；
//! - 键存在但值为 `null` = 显式传 `null` → Rust 传 `Some(&Value::Null)`。
//!
//! 多参数函数（measureTimelineWindow / planRecipeCandidates / scoreLyricLink 等）
//! 在 `args` 里用命名对象承载实参，避免位置参数歧义。
//!
//! 比对用 `serde_json::Value` 相等（对象键序不参与比较）。数字经 `json_number`
//! 落成「整数值写成整数」，与 `JSON.stringify` 的形态一致；NaN/Infinity 在 fixture
//! 里是 `null`，Rust 侧同样经 `json_number` 变成 `Null`。

use mineradio_core::cuefield::{
    build_safety_timeline_for_anchors, build_transition_artifact, compute_transition_artifact_id,
    measure_timeline_window, plan_recipe_candidates, score_lyric_link, verify_transition_artifact,
};
use serde_json::{json, Value};

fn load_cases() -> Vec<Value> {
    include_str!("fixtures/cuefield-recipes.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 递归找第一处差异；路径形如 `outputs.chosen.window.landingError`。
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

fn run_case(case: &Value) -> Value {
    let fn_name = case["fn"].as_str().expect("fn 是字符串");
    let args = &case["args"];
    match fn_name {
        "buildSafetyTimelineForAnchors" => build_safety_timeline_for_anchors(args),
        "measureTimelineWindow" => {
            let timeline = args["timeline"]
                .as_array()
                .expect("measureTimelineWindow 的 timeline 是数组");
            let threshold = args.get("threshold").and_then(Value::as_f64);
            measure_timeline_window(timeline, threshold)
        }
        "planRecipeCandidates" => plan_recipe_candidates(
            args.get("from").unwrap_or(&Value::Null),
            args.get("to").unwrap_or(&Value::Null),
            args.get("opts").unwrap_or(&Value::Null),
        ),
        "scoreLyricLink" => score_lyric_link(args.get("options").unwrap_or(&Value::Null)),
        "buildTransitionArtifact" => build_transition_artifact(args),
        "computeTransitionArtifactId" => {
            let artifact = args.get("artifact").unwrap_or(&Value::Null);
            Value::String(compute_transition_artifact_id(artifact))
        }
        "verifyTransitionArtifact" => {
            let artifact = args.get("artifact").unwrap_or(&Value::Null);
            match verify_transition_artifact(artifact) {
                Ok(_) => json!({ "ok": true }),
                Err(code) => json!({ "ok": false, "code": code }),
            }
        }
        other => panic!("未知函数：{other}"),
    }
}

#[test]
fn cuefield_recipes_match_every_recorded_case() {
    let cases = load_cases();
    assert!(
        cases.len() >= 40,
        "样本太少：{}（任务要求至少 8 recipe + 6 lyric + 6 artifact）",
        cases.len()
    );

    let mut recipe_cases = 0;
    let mut lyric_cases = 0;
    let mut artifact_cases = 0;

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let expected = &case["outputs"];

        let actual = run_case(case);
        assert_same_case(name, expected, &actual);

        match case["fn"].as_str().unwrap_or_default() {
            "buildSafetyTimelineForAnchors" | "measureTimelineWindow" => recipe_cases += 1,
            "planRecipeCandidates" => recipe_cases += 1,
            "scoreLyricLink" => lyric_cases += 1,
            "buildTransitionArtifact"
            | "computeTransitionArtifactId"
            | "verifyTransitionArtifact" => artifact_cases += 1,
            _ => {}
        }
    }

    assert_eq!(
        recipe_cases + lyric_cases + artifact_cases,
        cases.len(),
        "用例分类数与总数不一致"
    );
    assert!(recipe_cases >= 8, "recipe 用例太少：{recipe_cases}");
    assert!(lyric_cases >= 6, "lyric-link 用例太少：{lyric_cases}");
    assert!(artifact_cases >= 6, "artifact 用例太少：{artifact_cases}");
}

/// 每个用例都要能被单独定位：名字唯一且非空。
#[test]
fn cuefield_recipes_case_names_are_unique() {
    let cases = load_cases();
    let mut names = std::collections::HashSet::new();
    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        assert!(!name.is_empty(), "用例名不能为空");
        assert!(names.insert(name.to_string()), "用例名重复：{name}");
    }
}

/// 任务要求：至少 8 例 recipe（含 plan 本身）、6 例 lyric-link、6 例 artifact。
#[test]
fn cuefield_recipes_cover_required_functions() {
    let cases = load_cases();
    let count = |fn_name: &str| cases.iter().filter(|case| case["fn"] == fn_name).count();
    assert!(count("planRecipeCandidates") >= 8, "plan 用例不足");
    assert!(count("measureTimelineWindow") >= 6, "measure 用例不足");
    assert!(
        count("buildSafetyTimelineForAnchors") >= 6,
        "safety 用例不足"
    );
    assert!(count("scoreLyricLink") >= 6, "lyric-link 用例不足");
    assert!(
        count("buildTransitionArtifact") >= 4,
        "buildTransitionArtifact 用例不足"
    );
    assert!(
        count("verifyTransitionArtifact") >= 2,
        "verifyTransitionArtifact 用例不足"
    );
}
