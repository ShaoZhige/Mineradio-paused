//! `listen_report` 的回放测试：72 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-update-misc.js` 生成。这一层只管判定：
//! provider 归一、歌曲 id 提取、资格校验（听够时长 + sessionId 够长 + 不是试听/播客/本地）、
//! 以及 journal 的键与条目形状。真正往平台提交与落盘留给宿主。

use mineradio_core::listen_report::*;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/listen-report-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

#[test]
fn recorded_listen_report_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let actual: Value = match kind {
            "normalize-provider" => Value::String(normalize_listen_report_provider(arg(&args, 0))),
            "report-song-id" => Value::String(listen_report_song_id(arg(&args, 0), arg(&args, 1))),
            "validate-report" => validate_listen_report(arg(&args, 0)),
            "journal-account-key" => {
                Value::String(listen_sync_account_key(arg(&args, 0), arg(&args, 1)))
            }
            "journal-key" => Value::String(listen_sync_journal_key(
                arg(&args, 0),
                arg(&args, 1),
                arg(&args, 2),
            )),
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 72, "用例条数应与录制时一致");
}
