//! `/api/weather/ip-location`：按 IP 猜当前城市（ipwho.is）。
//!
//! JS 实现在 `server.js:2122` 的 `fetchIpWeatherLocation`，一路只有一个上游 GET。
//! 看着简单，但四处判定都容易抄错：
//!
//! 1. **只有 `success === false` 才算失败**：缺这个键不算（`body.success === false`，
//!    不是 `!body.success`）。
//! 2. **经纬度用 `Number.isFinite(Number(x))` 校验** —— `Number(null)` 与 `Number('')`
//!    都是 `0`，也就是**通过**；只有缺键（`undefined` → `NaN`）或非数字才失败。
//! 3. **`city` 兜底是 `||`（真值）不是 `??`**：空串、`0`、`false` 都落成默认「上海」。
//! 4. **`timezone` 取 `body.timezone.id`**，`timezone` 本身是 falsy 时落成 `'auto'`。
//!
//! 回放：`scripts/record-weather-ip-location.js` → `weather-ip-location-cases.jsonl`。

use serde_json::{json, Map, Value};

use crate::js::{js_number, js_string, js_truthy, json_number};

/// 上游地址（`server.js:230`）。
pub const WEATHER_IP_LOCATION_URL: &str = "https://ipwho.is/";

/// `requestText` 的默认超时（`opts.timeoutMs || 10000`）。
pub const WEATHER_IP_LOCATION_TIMEOUT_MS: u64 = 10_000;

/// 默认位置名（`WEATHER_DEFAULT_LOCATION.name`）。
pub const WEATHER_DEFAULT_LOCATION_NAME: &str = "上海";

/// 出网原语。与其它 `*Io` 同一套路子：只回 `Value`，错误用字符串。
#[allow(async_fn_in_trait)]
pub trait IpLocationIo {
    async fn get_json(&self, url: &str) -> Result<Value, String>;
}

/// `new URL(WEATHER_IP_LOCATION_URL)` + `searchParams.set('lang', 'zh-CN')`。
///
/// 原文是把 URL 对象交给 `https.request`，序列化后就是 `https://ipwho.is/?lang=zh-CN`
/// （根路径的 `/` 保留，再跟空 query 的 `?`）。
pub fn ip_location_url() -> String {
    format!("{WEATHER_IP_LOCATION_URL}?lang=zh-CN")
}

/// 把上游应答映射成路由要的形状；失败给错误消息。
///
/// 错误消息规则：`body && body.message || 'IP_LOCATION_FAILED'`（`||` 是真值判断）。
pub fn map_ip_location(body: &Value) -> Result<Value, String> {
    // `!body`：null / 0 / '' / false 全算失败。
    if !js_truthy(body) {
        return Err(error_message(body));
    }
    // 非对象（数组、数字、字符串）走到这里：JS 里 `[].latitude` 是 `undefined`
    // → `Number(undefined)` 是 NaN → 同样失败。
    let map = match body.as_object() {
        Some(map) => map,
        None => return Err(error_message(body)),
    };

    // `body.success === false`：只有显式 false 才失败。
    let explicit_false = map
        .get("success")
        .map(|v| *v == json!(false))
        .unwrap_or(false);
    let latitude_ok = finite(number_of(map, "latitude"));
    let longitude_ok = finite(number_of(map, "longitude"));
    if explicit_false || !latitude_ok || !longitude_ok {
        return Err(error_message(body));
    }

    Ok(json!({
        "provider": "ipwho.is",
        "city": truthy_or(map, "city", json!(WEATHER_DEFAULT_LOCATION_NAME)),
        "region": truthy_or(map, "region", json!("")),
        "country": truthy_or(map, "country", json!("")),
        "latitude": json_number(number_of(map, "latitude")),
        "longitude": json_number(number_of(map, "longitude")),
        "timezone": timezone_of(map),
        "ip": truthy_or(map, "ip", json!("")),
    }))
}

/// `fetchIpWeatherLocation()`：拿一趟上游，映射。
pub async fn fetch_ip_weather_location<I: IpLocationIo>(io: &I) -> Result<Value, String> {
    let body = io.get_json(&ip_location_url()).await?;
    map_ip_location(&body)
}

/// `Number(body[key])`（缺键 → `NaN`，`null` → `0`，空串 → `0`）。
///
/// 🔴 缺键不能传 `Value::Null` 顶替：`Number(null)` 是 `0`（通过校验），
/// `Number(undefined)` 才是 `NaN`（失败）。这两个值在这一处必须分开。
fn number_of(map: &Map<String, Value>, key: &str) -> f64 {
    match map.get(key) {
        Some(value) => js_number(value),
        None => f64::NAN,
    }
}

fn finite(value: f64) -> bool {
    value.is_finite()
}

/// `body[key] || fallback`（真值判断，不是 null 判断）。
fn truthy_or(map: &Map<String, Value>, key: &str, fallback: Value) -> Value {
    match map.get(key) {
        Some(value) if js_truthy(value) => value.clone(),
        _ => fallback,
    }
}

/// `(body.timezone && body.timezone.id) || 'auto'`。
fn timezone_of(map: &Map<String, Value>) -> Value {
    let nested = match map.get("timezone") {
        Some(value) if js_truthy(value) => value
            .as_object()
            .and_then(|inner| inner.get("id"))
            .filter(|id| js_truthy(id))
            .cloned(),
        _ => None,
    };
    nested.unwrap_or_else(|| json!("auto"))
}

/// `new Error(body && body.message || 'IP_LOCATION_FAILED').message`
///
/// `Error(x)` 会把 `x` 转成字符串，所以非字符串的真值要过一遍 `js_string`
/// （对象会变成 `[object Object]`，与 V8 一致 —— 这是既有行为，不是我们想要的，
/// 但它确实是 JS 会给的）。
fn error_message(body: &Value) -> String {
    let message = body
        .as_object()
        .and_then(|map| map.get("message"))
        .filter(|value| js_truthy(value));
    match message {
        Some(value) => js_string(value),
        None => "IP_LOCATION_FAILED".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_keeps_root_slash_and_single_query() {
        assert_eq!(ip_location_url(), "https://ipwho.is/?lang=zh-CN");
    }

    #[test]
    fn only_explicit_false_fails_the_success_flag() {
        // 缺键 → 通过（只要经纬度是数字）。
        let body = json!({ "latitude": 1.0, "longitude": 2.0 });
        assert!(map_ip_location(&body).is_ok());
        // 显式 false → 失败。
        let body = json!({ "success": false, "latitude": 1.0, "longitude": 2.0 });
        assert_eq!(map_ip_location(&body).unwrap_err(), "IP_LOCATION_FAILED");
        // 显式 true / 其它值 → 不影响。
        for flag in [json!(true), json!("yes"), json!(0), Value::Null] {
            let body = json!({ "success": flag, "latitude": 1.0, "longitude": 2.0 });
            assert!(map_ip_location(&body).is_ok(), "success={flag} 不该判失败");
        }
    }

    #[test]
    fn null_and_empty_coordinates_pass_because_js_number_gives_zero() {
        // `Number(null)` = 0、`Number('')` = 0 —— 都通过。
        for lat in [Value::Null, json!("")] {
            let body = json!({ "latitude": lat, "longitude": 0 });
            assert!(map_ip_location(&body).is_ok(), "latitude={lat:?} 该通过");
        }
        // 缺键是 NaN → 失败；非数字也是。
        for body in [
            json!({ "longitude": 0 }),
            json!({ "latitude": "abc", "longitude": 0 }),
            json!({ "latitude": {}, "longitude": 0 }),
        ] {
            assert!(map_ip_location(&body).is_err(), "{body} 该失败");
        }
    }

    #[test]
    fn non_object_bodies_fail_with_default_message() {
        for body in [Value::Null, json!(""), json!(0), json!(false), json!([])] {
            assert!(map_ip_location(&body).is_err(), "{body:?} 该失败");
        }
        // 空数组是真值（JS 里 `![]` 是 false），所以它进到字段映射那一步 ——
        // 而数组没有 latitude，`Number(undefined)` 是 NaN → 仍然失败。
        assert!(map_ip_location(&json!([])).is_err());
    }

    #[test]
    fn city_uses_truthiness_not_null_coalescing() {
        for empty in [json!(""), json!(0), json!(false), Value::Null] {
            let body = json!({ "latitude": 1.0, "longitude": 2.0, "city": empty });
            assert_eq!(
                map_ip_location(&body).unwrap()["city"],
                json!(WEATHER_DEFAULT_LOCATION_NAME),
                "city={empty} 该落成默认"
            );
        }
        let body = json!({ "latitude": 1.0, "longitude": 2.0, "city": "杭州" });
        assert_eq!(map_ip_location(&body).unwrap()["city"], json!("杭州"));
    }

    #[test]
    fn timezone_comes_from_nested_id() {
        let base = json!({ "latitude": 1.0, "longitude": 2.0 });
        assert_eq!(map_ip_location(&base).unwrap()["timezone"], json!("auto"));

        let mut with_null = base.clone();
        with_null["timezone"] = Value::Null;
        assert_eq!(
            map_ip_location(&with_null).unwrap()["timezone"],
            json!("auto")
        );

        let mut with_id = base.clone();
        with_id["timezone"] = json!({ "id": "Asia/Shanghai" });
        assert_eq!(
            map_ip_location(&with_id).unwrap()["timezone"],
            json!("Asia/Shanghai")
        );

        // 有 timezone 但没有 id → 'auto'。
        let mut without_id = base;
        without_id["timezone"] = json!({ "name": "CST" });
        assert_eq!(
            map_ip_location(&without_id).unwrap()["timezone"],
            json!("auto")
        );
    }

    #[test]
    fn failure_message_prefers_body_message() {
        let body = json!({ "success": false, "message": "reserved range" });
        assert_eq!(map_ip_location(&body).unwrap_err(), "reserved range");

        // 空串 message 是 falsy → 默认。
        let body = json!({ "success": false, "message": "" });
        assert_eq!(map_ip_location(&body).unwrap_err(), "IP_LOCATION_FAILED");

        // 数字 message → `String(404)`。
        let body = json!({ "success": false, "message": 404 });
        assert_eq!(map_ip_location(&body).unwrap_err(), "404");
    }
}
