//! `spotify-cdp-bridge` 的回放测试：注入源码逐字节比对。
//!
//! fixture 是录制器跑原 JS 得到的整段源码。这里比的是**字节**，不是结构 ——
//! 那段字符串要 `Runtime.evaluate` 到客户端里执行，差一个转义就是语法错误。

use std::fs;
use std::path::PathBuf;

use mineradio_core::spotify_cdp_bridge::build_bridge_source;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("spotify-cdp-bridge-cases.jsonl")
}

#[test]
fn replayed_bridge_sources_match_the_recorded_js_output() {
    let text = fs::read_to_string(fixture_path()).expect("读不到 fixture");
    let mut seen = 0usize;

    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let case: serde_json::Value = serde_json::from_str(line).expect("fixture 行不是 JSON");
        let note = case["note"].as_str().unwrap_or("");
        let nonce = case["nonce"].as_str().expect("nonce 必须是字符串");
        let expected = case["source"].as_str().expect("source 必须是字符串");
        let lines = case["lines"].as_u64().expect("lines 必须是数字") as usize;

        let produced = build_bridge_source(nonce);
        assert_eq!(produced.lines().count(), lines, "{note}：行数对不上");
        assert_eq!(produced, expected, "{note}：注入源码不一致");
        seen += 1;
    }

    assert_eq!(seen, 8, "fixture 里的用例数量变了？");
}
