//! `qishui_client_bridge` 的回放测试。
//!
//! fixture 由 `scripts/record-qishui-bridge.js` 生成：录制器在 tmpdir 下建一棵真实的
//! 假客户端目录树，调 JS 侧的真实函数，然后把**目录快照**连同结果一起写进 fixture。
//!
//! 这里的 `{{ROOT}}` 占位符会被换成一个虚拟根（[`VIRTUAL_ROOT`]）。因为被搬过来的函数
//! 全都不碰文件系统 —— 目录内容由 [`SnapshotLister`] 提供，路径只是字符串 ——
//! 所以这个测试在任何平台上跑出来的结果都一样，不必只在 Windows 上跑。

use std::fs;
use std::path::PathBuf;

use mineradio_core::js::js_stringify;
use mineradio_core::qishui_client_bridge::{
    build_header_line_payload, cache_dir_for, find_client_executable, find_native_module_dir,
    is_usable_device_id, native_files_in, normalize_text, parse_header_line_payload, DirEntry,
    SnapshotLister,
};
use serde_json::{json, Value};

/// 录制器的临时目录在这里被替换掉的那个虚拟根。
///
/// 用反斜杠是有意的：fixture 是在 win32 上录的，`path.join` 拼出来就是反斜杠。
/// 换成正斜杠会让所有路径字符串都对不上 —— 但**不影响任何判断逻辑**，因为这条层从不
/// 拆解路径，只做字符串相等比较。
const VIRTUAL_ROOT: &str = "X:\\fixture-root";

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("qishui-bridge-cases.jsonl")
}

/// 把 `{{ROOT}}` 换回虚拟根。
fn expand(text: &str) -> String {
    text.replace("{{ROOT}}", VIRTUAL_ROOT)
}

/// 递归展开 JSON 里的所有字符串（`files` 用例的期望值里带路径）。
fn expand_value(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(expand(text)),
        Value::Array(items) => Value::Array(items.iter().map(expand_value).collect()),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                out.insert(key.clone(), expand_value(item));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// 从 fixture 表头里的目录快照建一个 lister。
fn build_lister(head: &Value) -> SnapshotLister {
    let mut lister = SnapshotLister::new();
    let tree = head["tree"].as_object().expect("表头要有 tree");
    for (dir, entries) in tree {
        let items = entries.as_array().expect("目录条目是数组");
        let parsed: Vec<DirEntry> = items
            .iter()
            .map(|item| DirEntry {
                name: item["name"].as_str().unwrap_or("").to_string(),
                path: expand(item["path"].as_str().unwrap_or("")),
                is_file: item["isFile"].as_bool().unwrap_or(false),
                is_dir: item["isDir"].as_bool().unwrap_or(false),
                size: item["size"].as_u64(),
                executable: item["executable"].as_bool().unwrap_or(false),
            })
            .collect();
        lister.insert(expand(dir), parsed);
    }
    lister
}

#[test]
fn replayed_cases_match_the_recorded_js_output() {
    let raw = fs::read_to_string(fixture_path())
        .expect("读不到 fixture，先跑 npm run qishuibridge:record");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert!(lines.len() > 1, "fixture 至少要有表头 + 一条用例");

    let head: Value = serde_json::from_str(lines[0]).expect("表头不是合法 JSON");
    let lister = build_lister(&head);
    let cache_root = expand(head["cacheRoot"].as_str().expect("表头要有 cacheRoot"));

    let mut seen = 0usize;
    for line in &lines[1..] {
        let case: Value = serde_json::from_str(line).expect("用例不是合法 JSON");
        let kind = case["kind"].as_str().expect("用例要有 kind");
        let note = case["note"].as_str().unwrap_or("");
        let args: Vec<Value> = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];
        let tag = format!("{kind} / {note}");

        // `args: []` 表示零参数调用（JS 里那个实参是 undefined）；`args: [null]` 是
        // 一个真正的 null 实参。两者在 JS 里经常等价，但 `parseHeaderLinePayload`
        // 走的是 `text == null ? '' : String(text)`，路径不同，所以得区分。
        let argc = case["argc"].as_u64().unwrap_or(0) as usize;
        assert_eq!(argc, args.len(), "{tag}：argc 与 args 长度不一致");

        let path_arg = || -> String {
            args.first()
                .and_then(|value| value.as_str())
                .map(expand)
                .unwrap_or_default()
        };

        match kind {
            "header" => {
                let actual = build_header_line_payload(args.first());
                assert_eq!(actual, expected.as_str().unwrap_or_default(), "{tag}");
            }
            "parse" => {
                let actual = parse_header_line_payload(args.first());
                assert_eq!(
                    js_stringify(&actual),
                    js_stringify(expected),
                    "{tag}：解析结果不一致"
                );
            }
            "device" => {
                let actual = is_usable_device_id(args.first());
                assert_eq!(json!(actual), *expected, "{tag}");
            }
            "text" => {
                let actual = normalize_text(args.first());
                assert_eq!(json!(actual), *expected, "{tag}");
            }
            "cache" => {
                let source = args.first().and_then(|value| value.as_str()).unwrap_or("");
                let actual = cache_dir_for(source, &cache_root);
                assert_eq!(
                    actual,
                    expand(expected.as_str().unwrap_or_default()),
                    "{tag}"
                );
            }
            "scan" => {
                let actual = find_native_module_dir(&path_arg(), &lister);
                assert_eq!(
                    actual,
                    expand(expected.as_str().unwrap_or_default()),
                    "{tag}"
                );
            }
            "exe" => {
                let actual = find_client_executable(&path_arg(), &lister);
                assert_eq!(
                    actual,
                    expand(expected.as_str().unwrap_or_default()),
                    "{tag}"
                );
            }
            "files" => {
                let found = native_files_in(&path_arg(), &lister);
                let actual: Vec<Value> = found
                    .iter()
                    .map(|item| {
                        json!({
                            "name": item.name,
                            "path": item.path,
                            "size": item.size,
                        })
                    })
                    .collect();
                assert_eq!(
                    js_stringify(&Value::Array(actual)),
                    js_stringify(&expand_value(expected)),
                    "{tag}：文件清单不一致"
                );
            }
            other => panic!("未知用例类型 {other}"),
        }

        seen += 1;
    }

    assert_eq!(seen, 63, "fixture 里的用例数量变了？");
}

/// 目录快照里缺席的目录等于「读不到」：`listDirectorySafe` 会吞掉异常返回空表。
#[test]
fn a_missing_directory_lists_as_empty() {
    let lister = SnapshotLister::new();
    assert_eq!(find_native_module_dir("X:\\nope", &lister), "");
    assert!(native_files_in("X:\\nope", &lister).is_empty());
    assert_eq!(find_client_executable("X:\\nope", &lister), "");
}
