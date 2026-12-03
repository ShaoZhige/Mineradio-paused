//! `server/server.js` 的**请求基座**：入参解析、上游响应包装解壳、播放限制对象、
//! 音质偏好与候选裁剪。
//!
//! 这一层没有平台归属 —— 网易云、QQ、播客、天气都走同一套。搬它的目的是让后面每一刀
//! 都不用再抄一遍「`payload.body || payload`」「`Number(code) || 0`」这类隐式语义。
//!
//! 四个容易按 Rust 直觉写错的地方：
//!
//! 1. **`readRequestBody` 先试 JSON、失败才按 URLSearchParams**：前端有的地方发
//!    `application/json`、有的地方发表单，而 `fetch` 不带 body 时是空串 → `{}`。
//!    `JSON.parse('null')` 是合法的，所以空以外的 `null` 会原样返回，不是 `{}`。
//! 2. **`normalizeApiCode` 的 `||` 是逐级真值判断**：`code: 0` 会继续往下找
//!    `body.body.code`，而 `code: "0"` 是非空字符串（真值）→ 直接 `Number("0")` 得 0。
//! 3. **`normalizeApiMessage` 返回的是原值**：上游偶尔给对象或数字，`sendJSON` 会原样
//!    序列化；转成字符串反而改变了对外契约。
//! 4. **`playbackRestriction` 的 `...(extra || {})` 是对象展开**：传字符串会铺成下标键，
//!    不是「忽略」。用 [`js_assign_into`] 才能连这个退化路径一起对上。

use regex::Regex;
use serde_json::{json, Map, Value};
use url::form_urlencoded;

use crate::js::{js_assign_into, js_number, js_string, js_trim, js_truthy, num};

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// `readRequestBody` 里「拿到完整文本之后」的那段：先 `JSON.parse`，失败再按表单解析。
///
/// 真正的读流留在宿主（axum 里是 `Bytes`）。源码按 chunk 拼字符串，多字节字符跨块会乱码；
/// 这里拿的是完整字节，所以**不会**复刻那个乱码（记录为已知偏差，属于修好而不是改坏）。
pub fn parse_request_body(raw: &str) -> Value {
    if raw.is_empty() {
        return json!({});
    }
    if let Ok(value) = serde_json::from_str(raw) {
        return value;
    }
    let mut out = Map::new();
    for (key, value) in form_urlencoded::parse(raw.as_bytes()) {
        // `URLSearchParams` 的 `forEach` 按出现序，重复键后者覆盖前者。
        out.insert(key.into_owned(), Value::String(value.into_owned()));
    }
    Value::Object(out)
}

/// `normalizeApiCode(payload)`：`Number(body.code || body.body.code || payload.status || 0)`。
pub fn normalize_api_code(payload: &Value) -> f64 {
    let body = match field(payload, "body").filter(|value| js_truthy(value)) {
        Some(value) => value.clone(),
        None => payload.clone(),
    };
    let candidates = [
        field(&body, "code"),
        field(field(&body, "body").unwrap_or(&Value::Null), "code"),
        field(payload, "status"),
    ];
    for candidate in candidates.into_iter().flatten() {
        if js_truthy(candidate) {
            let number = js_number(candidate);
            return if number.is_finite() { number } else { 0.0 };
        }
    }
    0.0
}

/// `normalizeApiMessage(payload)`：返回**原值**（可能是对象 / 数字），不是字符串。
pub fn normalize_api_message(payload: &Value) -> Value {
    let body = match field(payload, "body").filter(|value| js_truthy(value)) {
        Some(value) => value.clone(),
        None => payload.clone(),
    };
    let inner = field(&body, "body").cloned().unwrap_or(Value::Null);
    let pick = |source: &Value, keys: [&str; 3]| -> Option<Value> {
        for key in keys {
            if let Some(value) = field(source, key).filter(|value| js_truthy(value)) {
                return Some(value.clone());
            }
        }
        None
    };
    pick(&body, ["message", "msg", "error"])
        .or_else(|| pick(&inner, ["message", "msg", "error"]))
        .unwrap_or_else(|| Value::String(String::new()))
}

/// `playbackRestriction(provider, category, message, action, extra)`。
pub fn playback_restriction(
    provider: &str,
    category: &str,
    message: &str,
    action: &str,
    extra: &Value,
) -> Value {
    let mut out = Map::new();
    out.insert("provider".to_string(), Value::from(provider));
    out.insert("category".to_string(), Value::from(category));
    out.insert("action".to_string(), Value::from(action));
    out.insert("message".to_string(), Value::from(message));
    js_assign_into(&mut out, extra);
    Value::Object(out)
}

/// `normalizeQualityPreference(value)`：只认这几个词，其余（含空）一律 `hires`。
pub fn normalize_quality_preference(value: &Value) -> &'static str {
    // `String(value || '')`：假值一律变空串（`null` 不能变成 "null"）。
    let text = if js_truthy(value) {
        js_string(value)
    } else {
        String::new()
    };
    let raw = js_trim(&text).to_lowercase();
    match raw.as_str() {
        "jymaster" | "master" | "studio" | "svip" => "jymaster",
        "hires" | "hi-res" | "highres" | "zhenyin" | "spatial" => "hires",
        "lossless" | "flac" | "sq" => "lossless",
        "exhigh" | "high" | "320" | "320k" | "hq" => "exhigh",
        "standard" | "normal" | "128" | "128k" | "std" => "standard",
        _ => "hires",
    }
}

/// `qualityCandidatesFrom(target, candidates)`：从目标档位开始往后取（找不到就全给）。
pub fn quality_candidates_from(target: &Value, candidates: &Value) -> Vec<Value> {
    let target = normalize_quality_preference(target);
    let list = candidates.as_array().cloned().unwrap_or_default();
    let start = list
        .iter()
        .position(|item| {
            field(item, "level")
                .and_then(|value| value.as_str())
                .map(|level| level == target)
                .unwrap_or(false)
        })
        .unwrap_or(0);
    list.into_iter().skip(start).collect()
}

/// `hasNeteaseSvip(loginInfo)`：`loggedIn && (vipLevel === 'svip' || isSvip)`。
pub fn has_netease_svip(login_info: &Value) -> bool {
    if !field(login_info, "loggedIn")
        .map(js_truthy)
        .unwrap_or(false)
    {
        return false;
    }
    let level_is_svip = field(login_info, "vipLevel")
        .and_then(|value| value.as_str())
        .map(|level| level == "svip")
        .unwrap_or(false);
    level_is_svip || field(login_info, "isSvip").map(js_truthy).unwrap_or(false)
}

/// `clampNumber(value, min, max, fallback)`：`null` / 缺省 / 空串 / 非有限数都走 fallback。
///
/// 注意 `Math.max(min, Math.min(max, n))` 在 `min > max` 时给 `min`，与「先夹再夹」
/// 的直觉相反 —— 这里照抄顺序。
pub fn clamp_number(value: &Value, min: f64, max: f64, fallback: f64) -> f64 {
    if value.is_null() {
        return fallback;
    }
    if let Value::String(text) = value {
        if text.is_empty() {
            return fallback;
        }
    }
    let number = js_number(value);
    if !number.is_finite() {
        return fallback;
    }
    min.max(max.min(number))
}

/// `parseJSONText(text)`：剥一层 JSONP 壳（`callback(...)` / `callback(...);`）再解析。
pub fn parse_json_text(text: &Value) -> Result<Value, String> {
    let raw = js_trim(&js_string(text)).to_string();
    let stripped = jsonp_pattern().replace(&raw, "$1").into_owned();
    serde_json::from_str(&stripped).map_err(|error| error.to_string())
}

fn jsonp_pattern() -> &'static Regex {
    // 每次 `replace` 都编译一次太浪费；用一个进程内只建一次的静态正则。
    static PATTERN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?s)^callback\((.*)\);?$").expect("JSONP 正则合法"))
}

/// `sendJSON` 会写死的响应头。放在这里是为了让 axum 层与 Node 版逐项对齐，
/// 免得「Content-Type 少个 charset」这种差异把前端 `res.json()` 的路径换掉。
pub const JSON_HEADERS: [(&str, &str); 5] = [
    ("Content-Type", "application/json; charset=utf-8"),
    ("Access-Control-Allow-Origin", "*"),
    (
        "Cache-Control",
        "no-store, no-cache, must-revalidate, proxy-revalidate",
    ),
    ("Pragma", "no-cache"),
    ("Expires", "0"),
];

/// 把 [`normalize_api_code`] 的结果放回 JSON（整数值给整数，与 JS 输出一致）。
pub fn code_value(payload: &Value) -> Value {
    num(normalize_api_code(payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_body_is_an_empty_object() {
        assert_eq!(parse_request_body(""), json!({}));
    }

    #[test]
    fn json_body_wins_over_form_parsing() {
        assert_eq!(
            parse_request_body(r#"{"a":1,"b":"x"}"#),
            json!({ "a": 1, "b": "x" })
        );
        // 裸 null 是合法 JSON，原样返回，不回落成 {}。
        assert_eq!(parse_request_body("null"), Value::Null);
        assert_eq!(parse_request_body("123"), json!(123));
    }

    #[test]
    fn form_body_decodes_plus_and_percent() {
        assert_eq!(
            parse_request_body("a=1&b=x+y&c=%E4%B8%AD&d"),
            json!({ "a": "1", "b": "x y", "c": "中", "d": "" })
        );
    }

    #[test]
    fn form_body_keeps_the_last_duplicate() {
        assert_eq!(parse_request_body("k=1&k=2"), json!({ "k": "2" }));
    }

    #[test]
    fn api_code_falls_through_zero_to_the_nested_body() {
        // 顶层 `code` 会被 `payload.body` 遮住，所以探针要放进 body 里。
        assert_eq!(
            normalize_api_code(&json!({ "body": { "code": 0, "body": { "code": 200 } } })),
            200.0
        );
        // 字符串 "0" 是真值，直接 Number("0")，不再往下找。
        assert_eq!(
            normalize_api_code(&json!({ "body": { "code": "0", "body": { "code": 200 } } })),
            0.0
        );
        assert_eq!(normalize_api_code(&json!({ "status": 403 })), 403.0);
        assert_eq!(normalize_api_code(&Value::Null), 0.0);
        assert_eq!(normalize_api_code(&json!({})), 0.0);
    }

    #[test]
    fn api_message_keeps_the_original_value() {
        assert_eq!(
            normalize_api_message(&json!({ "message": "boom" })),
            json!("boom")
        );
        assert_eq!(
            normalize_api_message(&json!({ "body": { "msg": "内层" } })),
            json!("内层")
        );
        assert_eq!(
            normalize_api_message(&json!({ "error": { "code": 1 } })),
            json!({ "code": 1 })
        );
        assert_eq!(normalize_api_message(&json!({})), json!(""));
    }

    #[test]
    fn restriction_spreads_extra_in_place() {
        let out = playback_restriction(
            "netease",
            "login_required",
            "请先登录",
            "login",
            &json!({ "code": 301, "fee": 1 }),
        );
        assert_eq!(out["provider"], "netease");
        assert_eq!(out["action"], "login");
        assert_eq!(out["code"], 301);
        assert_eq!(out["fee"], 1);
    }

    #[test]
    fn restriction_spreads_a_string_into_index_keys() {
        // `{ ...'ab' }` 在 JS 里是 `{0:'a',1:'b'}` —— 退化路径也要对上。
        let out = playback_restriction("qq", "x", "m", "", &json!("ab"));
        assert_eq!(out["0"], "a");
        assert_eq!(out["1"], "b");
    }

    #[test]
    fn quality_preference_defaults_to_hires() {
        assert_eq!(normalize_quality_preference(&json!("FLAC")), "lossless");
        assert_eq!(normalize_quality_preference(&json!(" 320K ")), "exhigh");
        assert_eq!(normalize_quality_preference(&json!("nonsense")), "hires");
        assert_eq!(normalize_quality_preference(&Value::Null), "hires");
        assert_eq!(normalize_quality_preference(&json!("")), "hires");
    }

    #[test]
    fn quality_candidates_start_at_the_requested_level() {
        let candidates = json!([
            { "level": "jymaster" },
            { "level": "hires" },
            { "level": "lossless" },
            { "level": "exhigh" },
        ]);
        let picked = quality_candidates_from(&json!("lossless"), &candidates);
        assert_eq!(picked.len(), 2);
        assert_eq!(picked[0]["level"], "lossless");
        // 找不到档位就从第一个开始，不返回空数组。
        assert_eq!(
            quality_candidates_from(&json!("standard"), &candidates).len(),
            4
        );
    }

    #[test]
    fn svip_needs_login_and_a_flag() {
        assert!(has_netease_svip(
            &json!({ "loggedIn": true, "isSvip": true })
        ));
        assert!(has_netease_svip(
            &json!({ "loggedIn": true, "vipLevel": "svip" })
        ));
        assert!(!has_netease_svip(
            &json!({ "loggedIn": false, "vipLevel": "svip" })
        ));
        assert!(!has_netease_svip(
            &json!({ "loggedIn": true, "vipLevel": "vip" })
        ));
    }

    #[test]
    fn clamp_number_uses_fallback_for_junk() {
        assert_eq!(clamp_number(&json!("12"), 1.0, 50.0, 20.0), 12.0);
        assert_eq!(clamp_number(&json!(""), 1.0, 50.0, 20.0), 20.0);
        assert_eq!(clamp_number(&Value::Null, 1.0, 50.0, 20.0), 20.0);
        assert_eq!(clamp_number(&json!("abc"), 1.0, 50.0, 20.0), 20.0);
        assert_eq!(clamp_number(&json!(999), 1.0, 50.0, 20.0), 50.0);
        assert_eq!(clamp_number(&json!(0), 1.0, 50.0, 20.0), 1.0);
    }

    #[test]
    fn jsonp_shell_is_stripped() {
        assert_eq!(
            parse_json_text(&json!("callback({\"a\":1})")).unwrap(),
            json!({ "a": 1 })
        );
        assert_eq!(
            parse_json_text(&json!(" callback({\"a\":1}); ")).unwrap(),
            json!({ "a": 1 })
        );
        assert_eq!(
            parse_json_text(&json!("{\"a\":1}")).unwrap(),
            json!({ "a": 1 })
        );
        assert!(parse_json_text(&json!("oops")).is_err());
    }
}
