//! `update_check` 的回放测试：254 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-update-misc.js` 生成。录制器不 require `server.js`
//! （顶层会读凭据触发 safeStorage 覆盖），用 `scripts/lib/extract-source-function.js`
//! 切片；`RELEASE_*` 那批正则常量也**从源码里抠出来**拼进 preamble，而不是抄一份。
//!
//! `readUpdateConfig` / `readUpdateMirrors` 读 `process.env`，录制时用 `withEnv()`
//! 临时改环境变量，快照本身也进 args —— Rust 侧当 `env` 对象参数收。

use mineradio_core::js::js_truthy;
use mineradio_core::update_check::*;
use serde_json::{json, Value};

const APP_VERSION: &str = "3.3.0";
const OWNER: &str = "ShaoZhige";
const REPO: &str = "Mineradio-paused";

/// `UPDATE_FALLBACK_NOTES`。源文件改了这里要跟着改，否则 fixture 会对不上。
fn fallback_notes() -> Value {
    json!([
        "本次下载入口已更换，请使用公告中的新网盘链接，并更新旧收藏。",
        "修复音乐接口的登录、账号识别与播放稳定性问题。",
    ])
}

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/update-check-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

fn arg_bool(args: &[Value], index: usize) -> bool {
    arg(args, index).as_bool().unwrap_or(false)
}

fn js_num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

#[test]
fn recorded_update_check_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let actual: Value = match kind {
            "parse-repo" => parse_github_repository(arg(&args, 0)),
            "read-update-config" => read_update_config(arg(&args, 0), arg(&args, 1)),
            "parse-mirror-list" => parse_update_mirror_list(arg(&args, 0)),
            "read-mirrors" => read_update_mirrors(arg(&args, 0), arg(&args, 1)),
            "build-mirror-url" => Value::String(build_mirror_url(arg(&args, 0), arg(&args, 1))),
            "unique-download-candidates" => unique_download_candidates(
                arg(&args, 0),
                arg_bool(&args, 1),
                arg(&args, 2),
                arg_bool(&args, 3),
            ),
            "normalize-version" => Value::String(normalize_version(arg(&args, 0))),
            "compare-versions" => js_num(compare_versions(arg(&args, 0), arg(&args, 1)) as f64),
            "clean-release-line" => Value::String(clean_release_line(arg(&args, 0))),
            "release-line-boilerplate" => {
                Value::Bool(release_note_line_is_boilerplate(arg(&args, 0)))
            }
            "extract-release-notes" => Value::Array(
                extract_release_notes(arg(&args, 0))
                    .into_iter()
                    .map(Value::from)
                    .collect(),
            ),
            "release-note-summary" => {
                let notes = extract_release_notes(arg(&args, 0));
                Value::String(release_note_summary(&Value::Array(
                    notes.into_iter().map(Value::from).collect(),
                )))
            }
            "release-note-summary-only" => Value::String(release_note_summary(arg(&args, 0))),
            "safe-external-url" => Value::String(safe_external_update_url(arg(&args, 0))),
            "normalize-download-pages" => {
                normalize_update_download_pages(arg(&args, 0), arg(&args, 1))
            }
            "extract-download-pages" => extract_release_download_pages(arg(&args, 0)),
            "normalize-manifest" => {
                normalize_manifest_update_info(arg(&args, 0), APP_VERSION, &fallback_notes())
            }
            "local-update-fallback" => {
                let opts = arg(&args, 1);
                let configured = match opts.get("configured") {
                    Some(value) if !value.is_null() => js_truthy(value),
                    _ => false,
                };
                local_update_fallback(
                    arg(&args, 0),
                    configured,
                    true,
                    APP_VERSION,
                    &fallback_notes(),
                )
            }
            "classify-update-error" => classify_update_error(arg(&args, 0)),
            "yaml-scalar" => Value::String(yaml_scalar(arg(&args, 0), arg(&args, 1))),
            "parse-latest-yml" => {
                parse_latest_yml_update_info(arg(&args, 0), APP_VERSION, OWNER, REPO, arg(&args, 1))
            }
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 254, "用例条数应与录制时一致");
}
