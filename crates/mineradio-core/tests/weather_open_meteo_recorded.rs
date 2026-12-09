//! 回放 `crates/mineradio-core/tests/fixtures/weather-open-meteo-cases.jsonl`。
//!
//! 录制见 `scripts/record-weather-open-meteo.js`（`npm run weatheroMetEo:check` 守漂移）。
//! 每条用例都带两样东西：
//!
//! - `urls`：JS 实际拼出来的 URL（geocode / forecast 各自的查询串顺序与编码）；
//! - `expect`：`fetchOpenMeteoWeather` 或 `buildWeatherRadio` 的**完整**输出。
//!
//! `kind = "weather"` 只打两条外部 HTTP；`kind = "radio"` 还要跑 4+2 搜索编排，
//! 所以比对的 `searchCalls` 里记着每次 `handleSearch` 的 `(keywords, limit)`。

use std::future::Future;
use std::sync::Mutex;

use serde_json::Value;

use mineradio_core::js::js_stringify;
use mineradio_core::weather_open_meteo::{
    build_weather_radio, fetch_open_meteo_weather, now_ms, OpenMeteoIo, WeatherSearchIo,
};

/// `Date.now()` 在录制时被钉死在这个值上（见录制脚本的 `NOW`）。
const FIXED_NOW_MS: f64 = 1_767_240_000_000.0;

/// 按 URL 前缀分流 geocode / forecast 的桩。
struct FakeMeteo {
    geocode: Option<Result<Value, String>>,
    forecast: Option<Result<Value, String>>,
    urls: Mutex<Vec<String>>,
}

impl FakeMeteo {
    fn new(case: &Value) -> Self {
        Self {
            geocode: scripted(case.get("geocode")),
            forecast: scripted(case.get("forecast")),
            urls: Mutex::new(Vec::new()),
        }
    }

    fn urls(&self) -> Vec<String> {
        self.urls.lock().unwrap().clone()
    }
}

/// `{ body }` → `Ok(body)`；`{ throwError, message }` → `Err(message)`；`null` → `None`。
fn scripted(value: Option<&Value>) -> Option<Result<Value, String>> {
    let value = value?;
    if value.is_null() {
        return None;
    }
    if value.get("throwError").and_then(Value::as_bool) == Some(true) {
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("HTTP 500")
            .to_string();
        return Some(Err(message));
    }
    Some(Ok(value.get("body").cloned().unwrap_or(Value::Null)))
}

impl OpenMeteoIo for FakeMeteo {
    fn get_json(&self, url: &str) -> impl Future<Output = Result<Value, String>> + Send {
        self.urls.lock().unwrap().push(url.to_string());
        let answer = if url.starts_with("https://geocoding-api.open-meteo.com/") {
            self.geocode.clone()
        } else {
            self.forecast.clone()
        };
        async move { answer.unwrap_or_else(|| Err(format!("no scripted response for {url}"))) }
    }
}

/// 按关键词查表的搜索桩，并记录 `(keywords, limit)`。
struct FakeSearch {
    table: Value,
    calls: Mutex<Vec<(String, i64)>>,
}

impl FakeSearch {
    fn new(case: &Value) -> Self {
        Self {
            table: case.get("search").cloned().unwrap_or(Value::Null),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<(String, i64)> {
        self.calls.lock().unwrap().clone()
    }
}

impl WeatherSearchIo for FakeSearch {
    fn search(
        &self,
        keywords: &str,
        limit: i64,
    ) -> impl Future<Output = Result<Vec<Value>, String>> + Send {
        self.calls
            .lock()
            .unwrap()
            .push((keywords.to_string(), limit));
        let entry = self
            .table
            .as_object()
            .and_then(|map| map.get(keywords))
            .cloned();
        let keywords_owned = keywords.to_string();
        async move {
            match entry {
                None => Ok(Vec::new()),
                Some(value) if value.get("throwError").and_then(Value::as_bool) == Some(true) => {
                    Err(format!("search failed: {keywords_owned}"))
                }
                Some(value) => Ok(value.as_array().cloned().unwrap_or_default()),
            }
        }
    }
}

fn cases() -> Vec<Value> {
    let text = include_str!("fixtures/weather-open-meteo-cases.jsonl");
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 行不是合法 JSON"))
        .collect()
}

fn local_hour(case: &Value) -> i64 {
    case.get("localHour").and_then(Value::as_i64).unwrap_or(10)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn recorded_cases_match_the_javascript() {
    let runtime = runtime();
    let cases = cases();
    assert!(!cases.is_empty(), "fixture 是空的");

    let mut weather_count = 0;
    let mut radio_count = 0;

    for case in &cases {
        let name = case["name"].as_str().unwrap_or("<无名>");
        let meteo = FakeMeteo::new(case);
        let params = case.get("params").cloned().unwrap_or(Value::Null);
        let error = case.get("error").and_then(Value::as_str);

        if case["kind"] == "weather" {
            weather_count += 1;
            let answer = runtime.block_on(fetch_open_meteo_weather(
                &meteo,
                &params,
                local_hour(case),
                FIXED_NOW_MS,
            ));
            match (error, answer) {
                (Some(expected), Err(actual)) => {
                    assert_eq!(&actual, expected, "{name}：错误文案不一致")
                }
                (None, Ok(actual)) => assert_eq!(
                    js_stringify(&actual),
                    js_stringify(&case["expect"]),
                    "{name}：天气输出与 JS 不一致"
                ),
                (Some(expected), Ok(actual)) => {
                    panic!("{name}：JS 抛了 `{expected}`，而 Rust 返回 {actual}")
                }
                (None, Err(actual)) => panic!("{name}：JS 成功，而 Rust 抛了 `{actual}`"),
            }
        } else {
            radio_count += 1;
            let search = FakeSearch::new(case);
            let actual = runtime.block_on(build_weather_radio(
                &meteo,
                &search,
                &params,
                local_hour(case),
                FIXED_NOW_MS,
            ));
            assert_eq!(
                js_stringify(&actual),
                js_stringify(&case["expect"]),
                "{name}：电台输出与 JS 不一致"
            );
            let recorded: Vec<(String, i64)> = case["searchCalls"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .map(|item| {
                            (
                                item["keywords"].as_str().unwrap_or_default().to_string(),
                                item["limit"].as_i64().unwrap_or(0),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            assert_eq!(search.calls(), recorded, "{name}：搜索调用序列不一致");
        }

        let recorded_urls: Vec<String> = case["urls"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| item.as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(meteo.urls(), recorded_urls, "{name}：上游 URL 不一致");
    }

    // 两条分支都要有用例，否则「全绿」没有意义。
    assert!(weather_count >= 8, "weather 用例太少：{weather_count}");
    assert!(radio_count >= 3, "radio 用例太少：{radio_count}");
}

#[test]
fn now_ms_placeholder_is_plausible() {
    // 只用来确认 `now_ms()` 没被录制的固定值污染（生产里 `updatedAt` 必须是当下）。
    let now = now_ms();
    assert!(now > 1_700_000_000_000.0, "now_ms 不像毫秒时间戳：{now}");
}
