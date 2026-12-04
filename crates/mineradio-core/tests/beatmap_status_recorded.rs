//! `/api/beatmap/cache/status` 应答映射的回放。
//!
//! fixture 由 `scripts/record-beatmap-status.js` 产出：它从 `server/server.js` 里按
//! `if (pn === '/api/beatmap/cache/status')` **切出整个块原文再 eval**（块里没有具名函数，
//! 只能用这种手法），所以 `expect` 是 JS 自己算出来的，不是手抄复述的。
//!
//! `platform` 字段在这里**不参与判定** —— 映射本身不碰 `path`，录制时双份产出只是为了
//! 与 `beatmap-root-info-cases.jsonl` 保持同构。回放一律从 fixture 读，不引入 `cfg!(windows)`。

use mineradio_core::beatmap_cache::{beat_cache_root_info, beat_cache_status_body};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

#[test]
fn beat_cache_status_body_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/beatmap-cache-status-cases.jsonl"));
    assert!(cases.len() >= 16, "样本太少：{}", cases.len());
    for case in &cases {
        let info = case.get("info").expect("info 存在");
        let expected = case.get("expect").expect("expect 存在");
        assert_eq!(
            &beat_cache_status_body(info),
            expected,
            "beat_cache_status_body({info})"
        );
    }
}

/// 键序也是契约：`serde_json` 开了 `preserve_order`，前端按顺序读。
/// `Value` 的 `==` 不比较键序，所以单独钉一次。
#[test]
fn beat_cache_status_body_keeps_the_js_key_order() {
    let body = beat_cache_status_body(&serde_json::json!({
        "dir": "E:\\beatmaps",
        "drive": "E:",
        "allowed": true,
        "available": true,
    }));
    let keys: Vec<&str> = body
        .as_object()
        .expect("应答体是对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["enabled", "dir", "drive", "reason", "mode"]);
}

/// `reason` 的嵌套三元：`!allowed` 优先于 `!available`。
///
/// fixture 里 `allowed=false, available=true` 那两条也覆盖了，这里再直白地钉一次
/// 意图 —— 将来有人把两个分支调换，这一条会立刻红。
#[test]
fn c_drive_reason_wins_over_unavailable() {
    let body = beat_cache_status_body(&serde_json::json!({
        "dir": "C:\\beatmaps",
        "drive": "C:",
        "allowed": false,
        "available": true,
    }));
    assert_eq!(body["reason"], "C_DRIVE_DISABLED");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["mode"], "memory-only");
}

/// 与 `beat_cache_root_info` 接起来跑一遍：这才是 handler 里的真实调用形态。
///
/// 三个组合各一条：C 盘（禁用）、盘不在（不可用）、正常（disk）。
#[test]
fn status_body_composes_with_root_info() {
    let c_drive = beat_cache_root_info("C:\\Users\\shao\\beatmaps", "win32", true);
    let body = beat_cache_status_body(&c_drive);
    assert_eq!(body["enabled"], false);
    assert_eq!(body["reason"], "C_DRIVE_DISABLED");
    assert_eq!(body["mode"], "memory-only");
    assert_eq!(body["dir"], "C:\\Users\\shao\\beatmaps");
    assert_eq!(body["drive"], "C:");

    let missing = beat_cache_root_info("E:\\beatmaps", "win32", false);
    let body = beat_cache_status_body(&missing);
    assert_eq!(body["enabled"], false);
    assert_eq!(body["reason"], "TARGET_DRIVE_UNAVAILABLE");
    assert_eq!(body["mode"], "memory-only");

    let ok = beat_cache_root_info("E:\\beatmaps", "win32", true);
    let body = beat_cache_status_body(&ok);
    assert_eq!(body["enabled"], true);
    assert_eq!(body["reason"], "");
    assert_eq!(body["mode"], "disk");
}

/// 缺字段按 JS 的 `undefined` 语义退化：`!undefined` 为真 → `C_DRIVE_DISABLED`。
#[test]
fn missing_fields_fall_back_to_js_undefined_semantics() {
    let body = beat_cache_status_body(&serde_json::json!({}));
    assert_eq!(body["enabled"], false);
    assert_eq!(body["reason"], "C_DRIVE_DISABLED");
    assert_eq!(body["mode"], "memory-only");
    assert_eq!(body["dir"], "");
    assert_eq!(body["drive"], "");
}
