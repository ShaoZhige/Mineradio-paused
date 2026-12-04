//! `credential_store` 的回放测试：75 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-credential-store.js` 生成。两块来源：
//! - cookie store（`getCookieFile` 系列、`refreshConfiguredCookieStore`、
//!   `saveConfiguredCookieStore`）从 `server.js` 切片，读写文件用替身以便观测。
//! - 凭据信封（`isEncryptedEnvelope` / `encodeKeyBlob` / `decodeKeyBlob` /
//!   `defaultKeyPathFor`）来自 `desktop/credential-crypto.js` —— 那个模块顶层无 IO，
//!   可以安全 require，不像 `server.js` 一 require 就读凭据。

use mineradio_core::credential_store::*;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/credential-store-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

fn arg_str(args: &[Value], index: usize) -> &str {
    arg(args, index).as_str().unwrap_or("")
}

fn arg_bool(args: &[Value], index: usize) -> bool {
    arg(args, index).as_bool().unwrap_or(false)
}

#[test]
fn recorded_credential_store_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let actual: Value = match kind {
            "get-cookie-file" => Value::String(resolve_cookie_file(
                arg(&args, 0),
                "COOKIE_FILE",
                "/probe/.cookie",
            )),
            "get-qq-cookie-file" => Value::String(resolve_cookie_file(
                arg(&args, 0),
                "QQ_COOKIE_FILE",
                "/probe/.qq-cookie",
            )),
            "get-kugou-cookie-file" => Value::String(resolve_cookie_file(
                arg(&args, 0),
                "KUGOU_COOKIE_FILE",
                "/probe/.kugou-cookie",
            )),
            "get-qishui-cookie-file" => Value::String(resolve_cookie_file(
                arg(&args, 0),
                "QISHUI_COOKIE_FILE",
                "/probe/.qishui-cookie",
            )),
            "refresh-store" => refresh_cookie_store(
                arg(&args, 0),
                arg(&args, 1),
                arg(&args, 2),
                arg_bool(&args, 3),
                arg(&args, 4),
            ),
            "save-store" => save_cookie_store(arg(&args, 0), arg(&args, 1), arg(&args, 2)),
            "is-envelope" => Value::Bool(is_credential_envelope(arg(&args, 0))),
            "default-key-path" => Value::String(default_credential_key_path(arg(&args, 0))),
            "encode-key-blob" => Value::String(encode_master_key_envelope(arg_str(&args, 0))),
            "decode-key-blob" => decode_master_key_envelope(arg(&args, 0)),
            "split-envelope" => split_credential_envelope(arg(&args, 0)),
            "join-envelope" => Value::String(join_credential_envelope(
                arg_str(&args, 0),
                arg_str(&args, 1),
                arg_str(&args, 2),
            )),
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 88, "用例条数应与录制时一致");
}
