//! `beatmap_cache.rs` 的路径语义回放：`path.parse().root`、`path.resolve`、`beatCacheRootInfo()`。
//!
//! fixture 由 `scripts/record-beatmap-handler.js` 用 `path.win32` / `path.posix` 双份产出，
//! 所以同一份数据在 Windows 与 Linux 上都成立 —— 这里**不能**用 `cfg!(windows)` 决定 platform，
//! platform 一律从 fixture 读。

use mineradio_core::beatmap_cache::{
    beat_cache_root_info, node_path_resolve, node_path_root, resolve_beat_cache_dir,
};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

#[test]
fn node_path_root_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/beatmap-path-root-cases.jsonl"));
    assert!(cases.len() >= 20, "样本太少：{}", cases.len());
    for case in &cases {
        let platform = text(case, "platform");
        let dir = text(case, "dir");
        let expected = text(case, "root");
        assert_eq!(
            node_path_root(dir, platform),
            expected,
            "path.parse({dir:?}).root @{platform}"
        );
    }
}

#[test]
fn node_path_resolve_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/beatmap-path-resolve-cases.jsonl"));
    assert!(cases.len() >= 15, "样本太少：{}", cases.len());
    for case in &cases {
        let platform = text(case, "platform");
        let cwd = text(case, "cwd");
        let input = text(case, "input");
        let expected = text(case, "expect");
        assert_eq!(
            node_path_resolve(input, cwd, platform),
            expected,
            "path.resolve({cwd:?}, {input:?}) @{platform}"
        );
    }
}

#[test]
fn resolve_beat_cache_dir_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/beatmap-cache-dir-cases.jsonl"));
    assert!(cases.len() >= 8, "样本太少：{}", cases.len());
    for case in &cases {
        let platform = text(case, "platform");
        let project_root = text(case, "projectRoot");
        let cwd = text(case, "cwd");
        let expected = text(case, "expect");
        let configured = case.get("configured").and_then(Value::as_str);
        assert_eq!(
            resolve_beat_cache_dir(configured, project_root, cwd, platform),
            expected,
            "resolveBeatCacheDir(configured={configured:?}) @{platform}"
        );
    }
}

#[test]
fn beat_cache_root_info_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/beatmap-root-info-cases.jsonl"));
    assert!(cases.len() >= 12, "样本太少：{}", cases.len());
    for case in &cases {
        let platform = text(case, "platform");
        let dir = text(case, "dir");
        let root_exists = case
            .get("rootExists")
            .and_then(Value::as_bool)
            .expect("rootExists 是布尔");
        let expected = case.get("expect").expect("expect 存在");
        assert_eq!(
            &beat_cache_root_info(dir, platform, root_exists),
            expected,
            "beatCacheRootInfo({dir:?}) @{platform}"
        );
    }
}
