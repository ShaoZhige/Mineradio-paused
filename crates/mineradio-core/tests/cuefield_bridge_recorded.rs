//! 第六十九刀「mineradio 桥接」的回放：每行一个用例，`outputs` 全部由原版 JS
//! 自己算出（见 `scripts/record-cuefield-bridge.js`），这里调用 Rust 复刻版并
//! 逐字段比对 JSON。
//!
//! fixture 的 `fn` 决定调用哪个函数：
//! - `plan`：`cache` 是 `{key: beatmap entry}` 映射，`args` 是
//!   `planCuefieldTransitionFromCache` 的 body；JS 抛错时 `outputs` 形如
//!   `{"__throws__": {"name", "message", "code"}}`，这里比对 `Err(message)`；
//! - `tail`：`args = {fromEntry, toEntry}`，对应 `buildLiveTailEvidence`。
//!
//! `cache` 只保留该用例真正会读的 entry（录制器里就是这么裁的），但 JS 的
//! `outputs` 也是在同样输入上算出的，因此可独立重放。

use std::collections::HashMap;

use mineradio_core::cuefield::{
    build_live_tail_evidence, plan_cuefield_transition_from_cache, BeatMapCache,
};
use serde_json::Value;

/// fixture 里的 `cache` 字段：`{key: entry}`。
struct FixtureCache {
    entries: HashMap<String, Value>,
}

impl BeatMapCache for FixtureCache {
    fn read(&self, key: &str) -> Option<Value> {
        self.entries.get(key).cloned()
    }
}

fn load_cases() -> Vec<Value> {
    include_str!("fixtures/cuefield-bridge.jsonl")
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

fn cache_from_case(case: &Value) -> FixtureCache {
    let entries = match case.get("cache") {
        Some(Value::Object(entries)) => entries
            .iter()
            .map(|(key, entry)| (key.clone(), entry.clone()))
            .collect(),
        _ => HashMap::new(),
    };
    FixtureCache { entries }
}

fn run_case(case: &Value) -> Result<Value, String> {
    let function = case.get("fn").and_then(Value::as_str).unwrap_or("");
    let args = case.get("args").cloned().unwrap_or(Value::Null);
    match function {
        "plan" => {
            let cache = cache_from_case(case);
            plan_cuefield_transition_from_cache(&cache, &args)
        }
        "tail" => Ok(build_live_tail_evidence(&args)),
        other => panic!("未知 fixture fn: {other}"),
    }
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

/// 把一个用例的实际结果与 `outputs` 对齐后比对，返回第一处差异。
fn diff_case(case: &Value, actual: &Result<Value, String>) -> Option<String> {
    let expected = case.get("outputs").cloned().unwrap_or(Value::Null);
    let throws = expected.get("__throws__").and_then(Value::as_object);
    match (throws, actual) {
        (Some(throws), Err(message)) => {
            let expected_message = throws.get("message").cloned().unwrap_or(Value::Null);
            let expected_message_text = expected_message.as_str().unwrap_or("");
            if expected_message_text == message {
                None
            } else {
                Some(format!(
                    "outputs.__throws__.message: 期望 {expected_message_text}，实际 {message}"
                ))
            }
        }
        (Some(throws), Ok(value)) => Some(format!("期望抛出 {throws:?}，实际返回 {value}")),
        (None, Err(message)) => Some(format!("期望返回 {expected}，实际抛错 {message}")),
        (None, Ok(value)) => {
            let mut path = String::from("outputs");
            first_diff(&expected, value, &mut path)
        }
    }
}

#[test]
fn cuefield_bridge_matches_every_recorded_case() {
    let cases = load_cases();
    assert!(!cases.is_empty(), "fixture 不应为空");
    let mut failures = Vec::new();
    for case in &cases {
        let name = case_name(case);
        let actual = run_case(case);
        if let Some(diff) = diff_case(case, &actual) {
            failures.push(format!("[{name}] 第一处差异 {diff}"));
        }
    }
    assert!(failures.is_empty(), "回放失败：\n{}", failures.join("\n"));
}

#[test]
fn cuefield_bridge_covers_required_functions() {
    let cases = load_cases();
    let count = |function: &str| {
        cases
            .iter()
            .filter(|case| case.get("fn").and_then(Value::as_str) == Some(function))
            .count()
    };
    assert!(count("plan") >= 20, "plan 用例不足 20 例");
    assert!(count("tail") >= 4, "tail 用例不足 4 例");
    assert!(cases.len() >= 24, "总用例不足 24 例");
    let names: Vec<&str> = cases.iter().map(case_name).collect();
    let mut unique = names.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), names.len(), "用例名必须唯一");
}
