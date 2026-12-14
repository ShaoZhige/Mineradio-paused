//! 第六十六刀「窗口层三个独立依赖」的回放：每行一个用例，
//! `outputs` 全部由原版 JS 自己算出（见 `scripts/record-cuefield-transition-parts.js`），
//! 这里用 Rust 复刻同一个函数并逐字段比对 JSON。
//!
//! fixture 的 `input.fn` 决定调用哪个函数，其余字段就是实参：
//! - 键缺失 = JS `undefined`（缺省参数生效）→ Rust 传 `None`；
//! - 键存在但值为 `null` = 显式传 `null` → Rust 传 `Some(&Value::Null)`。
//!   两者在 JS 语义里经常不同（`Number(undefined) === NaN` vs `Number(null) === 0`）。
//!
//! 比对用 `serde_json::Value` 相等（对象键序不参与比较）。数字经 `json_number`
//! 落成「整数值写成整数」，与 `JSON.stringify` 的形态一致；NaN/Infinity 在 fixture
//! 里是 `null`，Rust 侧同样经 `json_number` 变成 `Null`。

use mineradio_core::cuefield::{
    build_musical_profile, choose_end_crossfade_duration, classify_transition_route,
    compare_local_musical_windows, compare_musical_profiles, distance_to_window, estimate_key,
    evaluate_cadence_boundary, key_compatibility, nearest_reliable_window,
};
use mineradio_core::js::json_number;
use serde_json::Value;

fn load_cases() -> Vec<Value> {
    include_str!("fixtures/cuefield-transition-parts-cases.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 递归找第一处差异；路径形如 `outputs.metrics.tempoDelta`。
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

/// 复刻录制器 `recordCase` 的实参传递：缺失键是 `undefined`，`null` 是显式 null。
fn run_case(input: &Value) -> Value {
    let fn_name = input["fn"].as_str().expect("fn 是字符串");
    match fn_name {
        "classifyTransitionRoute" => classify_transition_route(&input["opts"]),
        "buildMusicalProfile" => {
            build_musical_profile(input.get("noteEvents"), input.get("options"))
        }
        "compareMusicalProfiles" => {
            compare_musical_profiles(input.get("first"), input.get("second"))
        }
        "compareLocalMusicalWindows" => compare_local_musical_windows(
            input.get("first"),
            input.get("second"),
            input.get("firstTime"),
            input.get("secondTime"),
        ),
        // `estimateKey(profile)`：JS 里实参永远是数组（用例存的是数组），直接传引用。
        "estimateKey" => estimate_key(input.get("profile").unwrap_or(&Value::Null)),
        "keyCompatibility" => {
            json_number(key_compatibility(input.get("first"), input.get("second")))
        }
        "distanceToWindow" => {
            json_number(distance_to_window(input.get("time"), input.get("window")))
        }
        "nearestReliableWindow" => nearest_reliable_window(input.get("profile"), input.get("time")),
        "evaluateCadenceBoundary" => {
            evaluate_cadence_boundary(input.get("evidence"), input.get("context"))
        }
        "chooseEndCrossfadeDuration" => choose_end_crossfade_duration(input.get("options")),
        other => panic!("未知函数：{other}"),
    }
}

#[test]
fn cuefield_transition_parts_matches_every_recorded_case() {
    let cases = load_cases();
    assert!(
        cases.len() >= 12,
        "样本太少：{}（任务要求至少 12 个）",
        cases.len()
    );

    let mut transition_cases = 0;
    let mut musical_cases = 0;
    let mut boundary_cases = 0;

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let input = &case["input"];
        let expected = &case["outputs"];

        let actual = run_case(input);
        assert_same_case(name, expected, &actual);

        match input["fn"].as_str().unwrap_or_default() {
            "classifyTransitionRoute" => transition_cases += 1,
            "evaluateCadenceBoundary" | "chooseEndCrossfadeDuration" => boundary_cases += 1,
            _ => musical_cases += 1,
        }
    }

    assert_eq!(
        transition_cases + musical_cases + boundary_cases,
        cases.len(),
        "用例分类数与总数不一致"
    );
    assert!(
        transition_cases >= 12,
        "transition-router 用例太少：{transition_cases}"
    );
    assert!(
        musical_cases >= 20,
        "musical-profile 用例太少：{musical_cases}"
    );
    assert!(
        boundary_cases >= 10,
        "boundary-evidence 用例太少：{boundary_cases}"
    );
}

/// 每个用例都要能被单独定位：名字唯一且非空。
#[test]
fn cuefield_transition_parts_case_names_are_unique() {
    let cases = load_cases();
    let mut names = std::collections::HashSet::new();
    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        assert!(!name.is_empty(), "用例名不能为空");
        assert!(names.insert(name.to_string()), "用例名重复：{name}");
    }
}
