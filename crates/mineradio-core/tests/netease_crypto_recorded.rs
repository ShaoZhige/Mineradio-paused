//! `netease_crypto` 的回放测试：168 条用例逐条与真实 `util/crypto.js` 比对。
//!
//! fixture 由 `scripts/record-netease-crypto.js` 生成。那个录制器**只** require
//! `NeteaseCloudMusicApi/util/crypto.js` —— 纯算法模块，没有顶层副作用（不读凭据、
//! 不建 HTTP agent），可以安全地直接加载。整个 `NeteaseCloudMusicApi` 的入口
//! `main.js` 就不能这么干：它会 require SDK 自己的 express server。
//!
//! weapi 的 secretKey 在 JS 里由 `Math.random()` 生成，录制时把随机源换成固定序列，
//! fixture 里同时存了 `randoms` 与算出来的 `secretKey`，这里两头都校验。

use mineradio_core::netease_crypto::*;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/netease-crypto-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn mode_of(text: &str) -> AesMode {
    match text {
        "ecb" => AesMode::Ecb,
        _ => AesMode::Cbc,
    }
}

fn format_of(text: &str) -> AesFormat {
    match text {
        "hex" => AesFormat::Hex,
        _ => AesFormat::Base64,
    }
}

fn randoms_of(value: &Value) -> Vec<f64> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}

/// `expected` 是 JS 侧 `{ ok, value }` 的形态：JS 抛异常时 `ok` 为 false。
fn expect_string(result: &Value) -> Option<String> {
    if result["ok"].as_bool().unwrap_or(false) {
        result["value"].as_str().map(str::to_string)
    } else {
        None
    }
}

#[test]
fn recorded_netease_crypto_matches_js() {
    let mut checked = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = &case["args"];
        let result = &case["result"];
        let context = format!("{kind} / {note}");

        match kind {
            "aes-encrypt" => {
                let actual = aes_encrypt(
                    args["text"].as_str().unwrap_or(""),
                    mode_of(args["mode"].as_str().unwrap_or("cbc")),
                    args["key"].as_str().unwrap_or(""),
                    args["iv"].as_str().unwrap_or(""),
                    format_of(args["format"].as_str().unwrap_or("base64")),
                );
                assert_eq!(actual, expect_string(result), "{context}");
            }
            "aes-decrypt" => {
                let actual = aes_decrypt_utf8(
                    args["ciphertext"].as_str().unwrap_or(""),
                    args["key"].as_str().unwrap_or(""),
                    format_of(args["format"].as_str().unwrap_or("base64")),
                );
                assert_eq!(actual, expect_string(result), "{context}");
            }
            "weapi" => {
                let secret_key = args["secretKey"].as_str().expect("secretKey");
                // 两头校验：随机数 → secretKey 的生成规则，以及 secretKey → 密文。
                let derived = secret_key_from_randoms(&randoms_of(&args["randoms"]));
                assert_eq!(derived, secret_key, "{context}（随机数复算）");
                let actual = weapi(&args["object"], secret_key);
                assert_eq!(actual, result["value"], "{context}");
            }
            "linuxapi" => {
                assert_eq!(linuxapi(&args["object"]), result["value"], "{context}");
            }
            "eapi" => {
                let actual = eapi(args["url"].as_str().unwrap_or(""), &args["object"]);
                assert_eq!(actual, result["value"], "{context}");
            }
            "eapi-res-decrypt" => {
                let actual = eapi_response_decrypt(args["ciphertext"].as_str().unwrap_or(""));
                // JS 失败时返回 null，Rust 是 None。
                let expected = if result["value"].is_null() {
                    None
                } else {
                    Some(result["value"].clone())
                };
                assert_eq!(actual, expected, "{context}");
            }
            "eapi-req-decrypt" => {
                let actual = eapi_request_decrypt(args["ciphertext"].as_str().unwrap_or(""));
                match &result["value"] {
                    Value::Null => assert!(actual.is_none(), "{context}"),
                    expected => {
                        let actual = actual.unwrap_or_else(|| panic!("{context}: 应当能解回"));
                        assert_eq!(Value::String(actual.url), expected["url"], "{context}");
                        assert_eq!(actual.data, expected["data"], "{context}");
                    }
                }
            }
            other => panic!("未知的 kind: {other}"),
        }
        checked += 1;
    }
    assert_eq!(checked, 169, "fixture 条数变了，同步更新断言");
}

/// 顺序无关的 `Object.keys`：weapi / linuxapi / eapi 都靠 `JSON.stringify` 的键序，
/// 这里只是提醒维护者 —— 加密输入用的是 `js_stringify`（preserve_order），
/// 一旦有人把 fixture 用别的工具重排键序，密文会立刻对不上。
#[test]
fn json_key_order_is_part_of_the_payload() {
    let a = serde_json::json!({"b": 1, "a": 2});
    let b = serde_json::json!({"a": 2, "b": 1});
    assert_ne!(js_stringify_order(&a), js_stringify_order(&b));
}

fn js_stringify_order(value: &Value) -> String {
    mineradio_core::js::js_stringify(value)
}
