//! `audio_proxy` 的回放测试：165 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-audio-proxy.js` 生成。三块来源都在 `server.js` 里切片
//! （`kugouAudioReferer` 从 `kugou-api.js` 切），`/api/cover` 的 URL 正则从源码抠出来后
//! 重新构造 —— 手抄一份正则，改了源码回放照样绿。
//!
//! `range-plan` 的比对要连**字节区间**一起比：`sendAudioBuffer` 的 `writeHead` 只是决策，
//! 真正切出来的那一段在 `res.end(buffer.subarray(...))` 里。录制器把 `res` 换成替身，
//! 于是 `bodyHex` 就是"真的发出去的字节"。回放侧用同样规则造 `[0,1,2,…]` 再按下标切，
//! 切错一格立刻红 —— 只比头的话 `start`/`end` 差 1 是看不出来的。

use mineradio_core::audio_proxy::*;
use mineradio_http::ua::DESKTOP_CHROME_UA;
use serde_json::{json, Value};

fn cases() -> Vec<Value> {
    include_str!("fixtures/audio-proxy-cases.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn suffix_length(range: &str) -> Option<usize> {
    let rest = range.trim().strip_prefix("bytes=-")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn recorded_audio_proxy_matches_js() {
    let mut total_cases = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let arg_str = |index: usize| args.get(index).and_then(Value::as_str).unwrap_or("");

        match kind {
            "proxy-headers" => {
                let actual = audio_proxy_headers(arg_str(0), arg_str(1), DESKTOP_CHROME_UA);
                assert_eq!(&actual, expected, "[proxy-headers / {note}] 请求头不一致");
            }
            "content-type" => {
                let actual = audio_content_type_for_url(arg_str(0), arg_str(1));
                assert_eq!(Value::String(actual), *expected, "[content-type / {note}]");
            }
            "kugou-referer" => {
                assert_eq!(
                    Value::String(kugou_audio_referer(arg_str(0)).to_string()),
                    *expected,
                    "[kugou-referer / {note}]"
                );
            }
            "cover-url-valid" => {
                assert_eq!(
                    Value::Bool(is_valid_cover_url(arg_str(0))),
                    *expected,
                    "[cover-url-valid / {note}]"
                );
            }
            "range-plan" => {
                let total = args.first().and_then(Value::as_u64).unwrap_or(0) as usize;
                let range = arg_str(1);
                let content_type = arg_str(2);
                let plan = audio_range_plan(total, range, content_type);
                // `bytes=-N` 是 suffix-range：JS 有 bug（当成 0..N），这里按 RFC 修正，
                // 所以这几条用例不走 fixture 的 JS 期望，而是直接断言修正后的语义。
                let suffix = suffix_length(range);
                if let Some(n) = suffix {
                    let expected_status = if n == 0 || total == 0 { 416 } else { 206 };
                    assert_eq!(
                        plan["status"],
                        json!(expected_status),
                        "[range-plan / {note}] suffix 状态码不一致"
                    );
                    if expected_status == 416 {
                        assert_eq!(
                            plan["headers"]["Content-Range"],
                            json!(format!("bytes */{total}"))
                        );
                        assert!(plan["start"].is_null() && plan["end"].is_null());
                    } else {
                        let start = total.saturating_sub(n);
                        let end = total - 1;
                        assert_eq!(plan["start"], json!(start), "[range-plan / {note}] start");
                        assert_eq!(plan["end"], json!(end), "[range-plan / {note}] end");
                        assert_eq!(plan["headers"]["Content-Length"], json!(end - start + 1));
                        assert_eq!(
                            plan["headers"]["Content-Range"],
                            json!(format!("bytes {start}-{end}/{total}"))
                        );
                    }
                    total_cases += 1;
                    continue;
                }
                assert_eq!(
                    plan["status"], expected["status"],
                    "[range-plan / {note}] 状态码不一致"
                );
                assert_eq!(
                    plan["headers"], expected["headers"],
                    "[range-plan / {note}] 响应头不一致"
                );
                // 字节区间：按 plan 的 start/end 从 `[0,1,2,…]` 里切，和 JS 实际写出去的那段比。
                let source: Vec<u8> = (0..total).map(|index| index as u8).collect();
                let body: Option<Vec<u8>> = match (plan["start"].as_i64(), plan["end"].as_i64()) {
                    (None, _) | (_, None) => None,
                    (Some(start), Some(end)) => {
                        if plan["status"] == 200 {
                            Some(source.clone())
                        } else {
                            Some(source[start as usize..=end as usize].to_vec())
                        }
                    }
                };
                let actual_hex = match (&body, expected["bodyHex"].as_str()) {
                    (Some(bytes), Some(_)) => Value::String(hex(bytes)),
                    (None, None) => Value::Null,
                    _ => panic!("[range-plan / {note}] 有无实体对不上：{body:?} vs {expected}"),
                };
                assert_eq!(
                    actual_hex, expected["bodyHex"],
                    "[range-plan / {note}] 写出去的字节不一致"
                );
            }
            other => panic!("未知的用例类型：{other}"),
        }
        total_cases += 1;
    }
    assert_eq!(total_cases, 167, "用例条数应与录制时一致");
}

#[test]
fn user_agent_matches_the_js_constant() {
    // 录制器把 `UA` 从源码抠出来用，所以这里只要确认 crate 里的常量与它一致 ——
    // 两边任何一边改了，`proxy-headers` 那 39 条会全部对不上。
    let case = cases()
        .into_iter()
        .find(|case| case["kind"] == "proxy-headers")
        .expect("至少有 1 条 proxy-headers");
    assert_eq!(
        case["expected"]["User-Agent"].as_str(),
        Some(DESKTOP_CHROME_UA),
        "mineradio_http::ua::DESKTOP_CHROME_UA 与 server.js 的 UA 不一致"
    );
}
