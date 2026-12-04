//! `app_info` 的回放测试：`/api/app/version` 的应答体逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-app-info.js` 生成。录制器不照抄那段对象字面量，
//! 而是从 `server.js` 里把它抠出来用 `new Function` 求值 —— 键序、真值判断、
//! 原类型保留都是源码自己的行为。
//!
//! 每条用例的 `args` 是 `[package.json 解析结果, 环境变量快照]`。

use mineradio_core::app_info::app_version_body;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/app-info-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

#[test]
fn recorded_app_version_matches_js() {
    let all = cases();
    assert!(!all.is_empty(), "fixture 不能为空");

    for case in all {
        let label = case["label"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let pkg = args.first().cloned().unwrap_or(Value::Null);
        let env = args.get(1).cloned().unwrap_or(Value::Null);
        let expected = &case["expect"];

        let actual = app_version_body(&pkg, &env);
        assert_eq!(&actual, expected, "用例「{label}」与 JS 不一致");
    }
}
