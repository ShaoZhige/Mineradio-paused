//! `readRequestBody(req)` 的等价物：POST 体的解析。
//!
//! ```js
//! function readRequestBody(req) {
//!   return new Promise(resolve => {
//!     let raw = '';
//!     req.on('data', chunk => { raw += chunk; if (raw.length > 8 * 1024 * 1024) req.destroy(); });
//!     req.on('end', () => {
//!       if (!raw) { resolve({}); return; }
//!       try { resolve(JSON.parse(raw)); }
//!       catch (e) {
//!         const params = new URLSearchParams(raw);
//!         const out = {};
//!         params.forEach((v, k) => { out[k] = v; });
//!         resolve(out);
//!       }
//!     });
//!     req.on('error', () => resolve({}));
//!   });
//! }
//! ```
//!
//! 三个容易漏掉的点：
//!
//! 1. **JSON 解析失败不会报错，会退成表单体**。前端有两条路都用 `Content-Type:
//!    application/json`，但外部调用方（curl、脚本）发 `a=1&b=2` 也能用 —— 退化成
//!    `URLSearchParams` 之后值全是字符串。
//! 2. **空体给 `{}` 而不是 `null`**：`if (!raw)` 在 `''` 上就返回了。
//! 3. **重复键后者覆盖前者**（`out[k] = v`），`+` 解成空格。
//!
//! 体是合法 JSON 但**不是对象**（`null` / `123` / `"x"`）时，JS 会拿到那个值再去点
//! `.name` —— `null` 那种会抛 TypeError（路由 500 `{ error }`）。这里统一当空对象：
//! 那是病态输入，不值得为它留一条 500 分支。

use serde_json::{Map, Value};

/// 8 MB。与 `server.js` 的 `raw.length > 8 * 1024 * 1024` 同一个上限
/// （读体那一层已经用这个值限制了 `axum::body::to_bytes`）。
pub const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

/// 把原始字节解析成路由里那个 `body` 对象。
///
/// `None` = 这条路由不读体（GET，或者没有 `Content-Length` 的空体）。
pub fn parse_request_body(raw: Option<&[u8]>) -> Value {
    let Some(raw) = raw else {
        return Value::Object(Map::new());
    };
    if raw.is_empty() {
        return Value::Object(Map::new());
    }
    let text = String::from_utf8_lossy(raw);
    if text.trim().is_empty() {
        // `if (!raw)` 只吃空串，但纯空白在 `JSON.parse` 里也是失败 → 走表单分支，
        // 而 `URLSearchParams('   ')` 也是空对象。两条路同终点。
        return Value::Object(Map::new());
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Value::Object(map),
        // 合法 JSON 但不是对象：字段访问一律 `undefined`，与空对象等价。
        Ok(_) => Value::Object(Map::new()),
        Err(_) => {
            let mut out = Map::new();
            for (key, value) in url::form_urlencoded::parse(text.as_bytes()) {
                out.insert(key.into_owned(), Value::String(value.into_owned()));
            }
            Value::Object(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_body_is_empty_object() {
        assert_eq!(parse_request_body(None), json!({}));
        assert_eq!(parse_request_body(Some(b"")), json!({}));
    }

    #[test]
    fn json_object_wins() {
        assert_eq!(
            parse_request_body(Some(br#"{"pid":1,"id":"9"}"#)),
            json!({ "pid": 1, "id": "9" })
        );
    }

    #[test]
    fn broken_json_falls_back_to_form() {
        assert_eq!(
            parse_request_body(Some(b"pid=12&id=34")),
            json!({ "pid": "12", "id": "34" })
        );
    }

    #[test]
    fn form_repeats_and_plus_follow_urlsearchparams() {
        // 后者覆盖前者；`+` 解成空格。
        assert_eq!(
            parse_request_body(Some(b"name=a+b&name=c%20d")),
            json!({ "name": "c d" })
        );
    }

    #[test]
    fn non_object_json_is_treated_as_empty() {
        assert_eq!(parse_request_body(Some(b"null")), json!({}));
        assert_eq!(parse_request_body(Some(b"123")), json!({}));
        assert_eq!(parse_request_body(Some(b"[1,2]")), json!({}));
    }
}
