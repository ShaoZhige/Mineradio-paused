//! 第六十八刀「窗口规划 + 桥接规划」的回放：每行一个用例，
//! `outputs` 全部由原版 JS 自己算出（见 `scripts/record-cuefield-windows.js`），
//! 这里调用 Rust 复刻版并逐字段比对 JSON。
//!
//! fixture 的 `fn` 决定调用哪个函数：
//! - `chooseTransitionWindow`：`args = {from, to, opts}`；
//! - `isAnchoredLandingDiagnosticValid`：`args = {entry, window}`；
//! - `planBridge`：`args` 即 `planBridge(opts)` 的 opts。
//!
//! 分析对象只保留规划器真正读取的字段（录制器里 `trimAnalysis`），
//! 但 JS 侧的 outputs 也是在同样裁剪后的输入上算出的，因此可独立重放。

use mineradio_core::cuefield::{
    choose_transition_window, is_anchored_landing_diagnostic_valid, plan_bridge,
};
use serde_json::Value;

fn load_cases() -> Vec<Value> {
    include_str!("fixtures/cuefield-windows.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn case_name(case: &Value) -> &str {
    case.get("name")
        .and_then(Value::as_str)
        .unwrap_or("<unnamed>")
}

/// 递归找第一处差异；路径形如 `outputs.chosen.recipeCandidate.window.landingError`。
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
                    "{path}.length: 数组长度不同（期望 {}，实际 {}）",
                    expected_items.len(),
                    actual_items.len()
                ));
            }
            for (index, (expected_item, actual_item)) in
                expected_items.iter().zip(actual_items.iter()).enumerate()
            {
                path.push_str(&format!("[{index}]"));
                if let Some(diff) = first_diff(expected_item, actual_item, path) {
                    return Some(diff);
                }
                path.truncate(path.len() - format!("[{index}]").len());
            }
            None
        }
        (Value::Number(expected_number), Value::Number(actual_number)) => {
            if expected_number.as_f64() == actual_number.as_f64() {
                None
            } else {
                Some(format!("{path}: 期望 {expected}，实际 {actual}"))
            }
        }
        _ if expected == actual => None,
        _ => Some(format!("{path}: 期望 {expected}，实际 {actual}")),
    }
}

fn run_case(case: &Value) -> Value {
    let function = case.get("fn").and_then(Value::as_str).unwrap_or("");
    let args = case.get("args").cloned().unwrap_or(Value::Null);
    let missing = Value::Null;
    match function {
        "chooseTransitionWindow" => choose_transition_window(
            args.get("from").unwrap_or(&missing),
            args.get("to").unwrap_or(&missing),
            args.get("opts").unwrap_or(&missing),
        ),
        "isAnchoredLandingDiagnosticValid" => {
            let entry = args.get("entry");
            let window = args.get("window");
            Value::Bool(is_anchored_landing_diagnostic_valid(entry, window))
        }
        "planBridge" => plan_bridge(&args),
        other => panic!("未知 fixture fn: {other}"),
    }
}

#[test]
fn recorded_windows_match_original_js() {
    let cases = load_cases();
    assert!(!cases.is_empty(), "fixture 不应为空");
    let mut failures = Vec::new();
    for case in &cases {
        let name = case_name(case);
        let expected = case.get("outputs").expect("用例缺少 outputs");
        let actual = run_case(case);
        let mut path = String::from("outputs");
        if let Some(diff) = first_diff(expected, &actual, &mut path) {
            failures.push(format!("[{name}] 第一处差异 {diff}"));
        }
    }
    assert!(failures.is_empty(), "回放失败：\n{}", failures.join("\n"));
}

#[test]
fn fixture_covers_window_and_bridge_planes() {
    let cases = load_cases();
    let count = |function: &str| {
        cases
            .iter()
            .filter(|case| case.get("fn").and_then(Value::as_str) == Some(function))
            .count()
    };
    assert!(count("chooseTransitionWindow") >= 10, "窗口用例不足 10 例");
    assert!(count("planBridge") >= 8, "桥接用例不足 8 例");
    assert!(
        count("isAnchoredLandingDiagnosticValid") >= 4,
        "anchored landing 诊断用例不足 4 例"
    );
    let names: Vec<&str> = cases.iter().map(case_name).collect();
    let mut unique = names.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), names.len(), "用例名必须唯一");
}
