//! `/api/platform/capabilities` 的回放：`scripts/record-platform-capabilities.js` 产出 10 条。
//!
//! 每条钉三件事：
//! 1. **状态码恒 200**（这张表永不失败）。
//! 2. **应答值逐字一致** —— 六个平台 × 各自的字段集，少一个键前端就少一个按钮。
//! 3. **序列化文本逐字节一致** —— `serde_json::Value` 的 `PartialEq` 不看键顺序，
//!    但前端若遍历键，顺序就是契约。fixture 的 `bodyText` 是 JS `JSON.stringify` 的原文，
//!    这里拿 `to_string` 与它比，顺序（和紧凑格式：无空格）一起被钉住。
//!
//! 汽水那五个布尔位由 `qishui_qr_login::has_login_cookie` 决定 —— handler 也是这么调的，
//! 所以这一层同时证明了「能力表 + 登录判定」的组合行为与 JS 一致。

use mineradio_core::platform_capabilities::{api_has_login_cookie, platform_capabilities_body};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn fixture() -> String {
    include_str!("fixtures/platform-capabilities-cases.jsonl").to_string()
}

#[test]
fn capabilities_route_body_matches_js() {
    let cases = load(&fixture());
    assert_eq!(cases.len(), 10, "fixture 条数变了，同步更新断言");

    for case in &cases {
        let name = case["name"].as_str().expect("每条都有 name");
        let cookie = case["qishuiCookie"].as_str().unwrap_or("");

        // handler 的调用形状：先算登录态，再拿表。
        let body = platform_capabilities_body(api_has_login_cookie(cookie));

        // 1. 状态码
        assert_eq!(
            case["result"]["status"].as_u64(),
            Some(200),
            "{name}: 状态码必须恒 200"
        );

        // 2. 值逐字一致
        assert_eq!(body, case["result"]["body"], "{name}: 表内容不一致");

        // 3. 序列化文本逐字节一致（键顺序 + 紧凑格式）
        let expected = case["bodyText"].as_str().expect("bodyText 是字符串");
        let actual = serde_json::to_string(&body).expect("能力表一定能序列化");
        assert_eq!(actual, expected, "{name}: 序列化文本（含键顺序）不一致");
    }
}

#[test]
fn qishui_fields_track_login_but_other_platforms_do_not() {
    // 回放已经覆盖了「值一致」；这条补一个不依赖 fixture 的因果断言：
    // 同一份表，登录态一变只有汽水那几位变。
    let empty = platform_capabilities_body(false);
    let logged = platform_capabilities_body(true);
    assert_eq!(empty["qishui"]["likeWrite"], Value::Bool(false));
    assert_eq!(logged["qishui"]["likeWrite"], Value::Bool(true));
    for platform in ["netease", "qq", "kugou", "spotify", "applemusic"] {
        assert_eq!(empty[platform], logged[platform], "{platform} 不该受影响");
    }
}
