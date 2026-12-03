//! `weather_radio` 的回放测试：247 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-podcast-weather.js` 生成。录制器不 require `server.js`
//! （顶层会读凭据触发 safeStorage 覆盖），用 `scripts/lib/extract-source-function.js`
//! 切片；`WEATHER_DEFAULT_LOCATION` 由 preamble 补齐。
//!
//! `buildWeatherMood(weather, date)` 的第二个参数在 JS 里是 `Date` 对象，JSON 存不下，
//! 所以 fixture 记 `hour`，Rust 侧把它当 `i64` 传进去。
//! `Date.now` 在录制时固定成 `1700000000000`，`fallbackWeatherForRadio` 的 `updatedAt`
//! 用同一个数。

use mineradio_core::weather_radio::*;
use serde_json::Value;

const FIXED_NOW: f64 = 1_700_000_000_000.0;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/weather-radio-cases.jsonl");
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

fn arg_i64(args: &[Value], index: usize) -> i64 {
    arg(args, index).as_i64().unwrap_or(0)
}

/// `f64` 放回 `Value`：整数值给整数（`2.0` → `2`），与 `JSON.stringify` 对齐。
fn js_num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

#[test]
fn recorded_weather_radio_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let actual: Value = match kind {
            "weather-label" => Value::String(open_meteo_weather_label(arg(&args, 0)).to_string()),
            "weather-mood" => build_weather_mood(arg(&args, 0), arg_i64(&args, 1)),
            "weather-seed-queries" => weather_radio_seed_queries(arg(&args, 0)),
            "weather-fallback-no-error" => fallback_weather_for_radio(arg(&args, 0), "", FIXED_NOW),
            "weather-fallback-with-error" => {
                fallback_weather_for_radio(arg(&args, 0), arg_str(&args, 1), FIXED_NOW)
            }
            "weather-low-signal" => Value::Bool(is_low_signal_weather_song(arg(&args, 0))),
            "weather-score" => js_num(score_weather_song(arg(&args, 0), arg(&args, 1))),
            "weather-artist-key" => Value::String(weather_artist_key(arg(&args, 0))),
            "weather-title-key" => Value::String(weather_title_key(arg(&args, 0))),
            "weather-unique-titles" => Value::Array(unique_weather_titles(arg(&args, 0))),
            "weather-diversify" => {
                Value::Array(diversify_weather_songs(arg(&args, 0), arg(&args, 1)))
            }
            "weather-order" => Value::Array(order_weather_songs(arg(&args, 0), arg(&args, 1))),
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 247, "用例条数应与录制时一致");
}
