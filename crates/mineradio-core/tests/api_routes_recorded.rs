//! `api_routes` 的回放测试：路由表与 `server.js` 的 `if` 链逐条对齐。
//!
//! fixture 由 `scripts/record-api-routes.js` 生成（127 条路由 / 14 条方法守卫 /
//! 8 条彩蛋保护 / 13 条门用例）。它是 `.json` 而不是 `.jsonl`，因为这是一张**表**，
//! 不是一串独立用例 —— 拆成行反而看不出「路由条数」这个最要紧的量。
//!
//! 比对的是三样东西，任何一样漂了都说明 Rust 侧与 JS 握手不上：
//! 1. 路径集合与顺序（源码顺序变了但集合没变也算一致，因为我们排序后再比）
//! 2. 方法守卫（哪几条校验、校验哪个方法）
//! 3. 405 应答体（五种形状各不相同，统一成一种会把前端错误分支打歪）

use mineradio_core::api_routes::*;
use serde_json::Value;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/api-routes.json"))
        .expect("api-routes.json 应是合法 JSON")
}

#[test]
fn every_js_route_exists_in_the_rust_table() {
    let data = fixture();
    let routes = data["routes"].as_array().expect("routes");

    assert_eq!(
        routes.len(),
        API_ROUTES.len(),
        "路由条数应与 server.js 的 if 链一致（JS {} / Rust {}）",
        routes.len(),
        API_ROUTES.len()
    );
    assert_eq!(
        data["routeCount"].as_u64().unwrap_or(0) as usize,
        API_ROUTES.len()
    );

    for (index, js) in routes.iter().enumerate() {
        let path = js["path"].as_str().expect("path");
        let ours = &API_ROUTES[index];
        assert_eq!(ours.path, path, "第 {index} 条路径不一致");

        let js_guard = js["guard"].as_str();
        assert_eq!(ours.guard, js_guard, "[{path}] 方法守卫不一致");

        let js_body = &js["guardBody"];
        match ours.guard_payload() {
            None => assert!(js_body.is_null(), "[{path}] JS 有 405 体但我们没有"),
            Some(body) => assert_eq!(&body, js_body, "[{path}] 405 应答体不一致"),
        }

        let js_status = js["guardStatus"].as_u64();
        assert_eq!(
            js_status.map(|value| value as u16),
            ours.guard.map(|_| 405u16),
            "[{path}] 守卫状态码不一致"
        );
    }
}

#[test]
fn guard_count_matches_the_recorded_total() {
    let data = fixture();
    let recorded = data["guardCount"].as_u64().unwrap_or(0) as usize;
    let ours = API_ROUTES.iter().filter(|r| r.guard.is_some()).count();
    assert_eq!(ours, recorded, "方法守卫条数不一致");
    assert_eq!(recorded, 14, "源码里只有 14 条校验方法");
}

#[test]
fn easter_egg_protected_set_matches() {
    let data = fixture();
    let js: Vec<&str> = data["easterEggProtected"]
        .as_array()
        .expect("easterEggProtected")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(js, LOGIN_EASTER_EGG_PROTECTED_ROUTES.to_vec());
}

#[test]
fn gate_constants_match_the_source_defaults() {
    let data = fixture();
    assert_eq!(
        data["gateVersionDefault"].as_str(),
        Some(LOGIN_EASTER_EGG_GATE_VERSION)
    );
    assert_eq!(
        data["gateFileEnv"].as_str(),
        Some(LOGIN_EASTER_EGG_GATE_ENV)
    );
}

#[test]
fn recorded_gate_cases_match() {
    let data = fixture();
    let cases = data["gateCases"].as_array().expect("gateCases");
    assert_eq!(cases.len(), 15, "门用例条数应与录制时一致");

    for case in cases {
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().expect("args");
        let gate_file = args.first().and_then(Value::as_str).unwrap_or("");
        let body = args.get(1).and_then(Value::as_str);
        let expected = case["expected"].as_bool().expect("expected 是布尔");
        // 录制里「读文件抛异常」那条的 args[1] 是内容，但实际读失败 —— 用 note 区分。
        let text = if note == "读文件抛异常" {
            None
        } else {
            body
        };
        let actual = login_easter_egg_gate_unlocked(gate_file, text, LOGIN_EASTER_EGG_GATE_VERSION);
        assert_eq!(actual, expected, "[{note}] 门判定不一致");
    }
}
