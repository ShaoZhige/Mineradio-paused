//! `kugou_credentials` 的回放测试。
//!
//! fixture 由 `scripts/record-kugou-credentials.js` 生成：它把 `server/kugou-api.js`
//! 的源码原样写进临时文件、末尾追加一行 `module.exports.__probe = {…}`，再 `require`
//! 那个临时文件 —— 录的是**真实源码路径**，不是照抄一份逻辑。
//!
//! 这里的用例全部是纯函数：不联网、不读盘、不取随机数（`createKugouMid` 的时间与
//! 随机数在录制时被钉住，回放时当参数传）。

use std::fs;
use std::path::PathBuf;

use mineradio_core::js::js_stringify;
use mineradio_core::kugou_credentials::{
    auth_from_any, build_request_cookie, cloud_key, cover_url, create_mid, decode_display_text,
    extract_auth, first_positive_number, normalize_cookie_input, normalize_membership_key,
    object_has_membership_signal, object_user_id, parse_cookie_string, parse_kugoo_compound,
    parse_list_id, pick_play_url, playback_restriction, playback_trial, resolve_album_audio_id,
    sign_key, sign_params_key, signature_android_params, signature_h5_params, strip_file_name,
    strip_html, truthy_param,
};
use serde_json::Value;

/// 录制时钉住的时钟与随机数（见录制器的 `FIXED_NOW` / `FIXED_RANDOM`）。
const FIXED_NOW_MS: f64 = 1_700_000_000_000.0;
const FIXED_RANDOM: f64 = 0.123456789;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("kugou-credentials-cases.jsonl")
}

fn args_value(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

#[test]
fn replayed_cases_match_the_recorded_js_output() {
    let raw =
        fs::read_to_string(fixture_path()).expect("读不到 fixture，先跑 npm run kugoucreds:record");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert!(lines.len() > 1, "fixture 至少要有表头 + 一条用例");

    let head: Value = serde_json::from_str(lines[0]).expect("表头不是合法 JSON");
    assert_eq!(head["shape"], "kugou-credentials/1");

    let mut seen = 0usize;
    for line in &lines[1..] {
        let case: Value = serde_json::from_str(line).expect("用例不是合法 JSON");
        let kind = case["kind"].as_str().expect("用例要有 kind");
        let note = case["note"].as_str().unwrap_or("");
        let args: Vec<Value> = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];
        let tag = format!("{kind} / {note}");

        // 对象与数字一律走 `js_stringify`：键序、`1.0` 写成 `1` 这些差异都在这层归一。
        let same = |actual: Value| {
            assert_eq!(
                js_stringify(&actual),
                js_stringify(expected),
                "{tag}: 结果不一致"
            );
        };

        match kind {
            "normalize" => same(Value::String(normalize_cookie_input(&args_value(&args, 0)))),
            "cookie" => same(parse_cookie_string(&args_value(&args, 0))),
            "compound" => same(parse_kugoo_compound(&args_value(&args, 0))),
            "auth" => same(extract_auth(&args_value(&args, 0)).to_value()),
            "userid" => same(Value::String(auth_from_any(&args_value(&args, 0)).userid)),
            "has-login" => same(Value::Bool(auth_from_any(&args_value(&args, 0)).logged_in)),
            "has-playback" => same(Value::Bool(
                auth_from_any(&args_value(&args, 0)).playback_ready,
            )),
            "membership-key" => same(Value::String(normalize_membership_key(&args_value(
                &args, 0,
            )))),
            "signal" => same(Value::Bool(object_has_membership_signal(
                &args_value(&args, 0),
                false,
            ))),
            "signal-true" => same(Value::Bool(object_has_membership_signal(
                &args_value(&args, 0),
                true,
            ))),
            "object-userid" => same(Value::String(object_user_id(&args_value(&args, 0)))),
            "first-positive" => {
                let objects = args_value(&args, 0);
                let keys: Vec<String> = args_value(&args, 1)
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect();
                let borrowed: Vec<&str> = keys.iter().map(String::as_str).collect();
                let list = objects.as_array().cloned().unwrap_or_default();
                same(serde_json::json!(first_positive_number(&list, &borrowed)));
            }
            "mid" => same(Value::String(create_mid(
                &args_value(&args, 0),
                FIXED_NOW_MS,
                FIXED_RANDOM,
            ))),
            "cloud-key" => same(Value::String(cloud_key(&args_value(&args, 0)))),
            "sign-key" => same(Value::String(sign_key(
                &args_value(&args, 0),
                &args_value(&args, 1),
                &args_value(&args, 2),
                args.get(3),
            ))),
            "sig-android" => same(Value::String(signature_android_params(
                &args_value(&args, 0),
                args.get(1),
            ))),
            "sig-h5" => same(Value::String(signature_h5_params(
                &args_value(&args, 0),
                args.get(1),
            ))),
            "sign-params-key" => same(Value::String(sign_params_key(&args_value(&args, 0)))),
            "request-cookie" => same(Value::String(build_request_cookie(&args_value(&args, 0)))),
            "display" => same(Value::String(decode_display_text(&args_value(&args, 0)))),
            "strip-html" => same(Value::String(strip_html(&args_value(&args, 0)))),
            "file-name" => same(Value::String(strip_file_name(
                &args_value(&args, 0),
                &args_value(&args, 1),
            ))),
            "cover" => same(Value::String(cover_url(&args_value(&args, 0), args.get(1)))),
            "album-audio-id" => same(serde_json::json!(resolve_album_audio_id(&args_value(
                &args, 0
            )))),
            "play-url" => same(Value::String(pick_play_url(&args_value(&args, 0)))),
            "truthy-param" => same(Value::Bool(truthy_param(&args_value(&args, 0)))),
            "trial" => same(Value::Bool(playback_trial(&args_value(&args, 0)))),
            "restriction" => same(playback_restriction(&args_value(&args, 0), args.get(1))),
            "list-id" => same(Value::String(parse_list_id(&args_value(&args, 0)))),
            other => panic!("未知用例类型 {other}"),
        }

        seen += 1;
    }

    assert_eq!(seen, 122, "fixture 里的用例数量变了？");
}

/// `%uXXXX` 里的代理项：JS 会产出孤立代理项（UTF-16 里合法），Rust 的 `String`
/// 装不下。这一层的约定是**保持原文**，绝不悄悄地换成 U+FFFD 或拼成真字符 ——
/// 前者会改变长度，后者会改变后续 `indexOf` 的结果。
#[test]
fn lone_surrogate_percent_u_stays_verbatim() {
    assert_eq!(
        decode_display_text(&Value::String("%uD800".into())),
        "%uD800"
    );
    assert_eq!(decode_display_text(&Value::String("a%u4E2D".into())), "a中");
}

/// `extractKugouAuth` 里的 `membershipKnown` 用的是 `.some(fn)` —— 第二个实参是
/// **下标**，所以 `allowWebSignals === true` 永远不成立。`role` 这类 web 信号因此
/// 不参与判定。这条单测把这个"看起来该生效、实际不生效"的行为钉住。
#[test]
fn web_membership_signals_do_not_count_in_extract_auth() {
    let auth = extract_auth(&Value::String("userid=1; token=t; role=6".into()));
    assert!(!auth.membership_known, "role 不该让 membershipKnown 变真");
    assert!(!auth.is_vip);
    assert!(auth.playback_ready);
}
