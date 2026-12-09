//! `server/server.js` 的**open-meteo 上游 + 天气电台编排**。
//!
//! 这是 [`crate::weather_radio`] 的姊妹篇：那边搬的是「给同样输入必然给同样输出」的
//! 纯函数（WMO 码牌、情绪合成、种子查询、打分排序），这边搬的是两条**外部 HTTP**
//! （geocode + forecast）与 `buildWeatherRadio` 的装配。
//!
//! ```text
//! fetchOpenMeteoWeather
//!   ├─ clampNumber(params.lat / lon) 命中  → 直接用坐标，名字取 city || '当前位置'
//!   └─ 否则 resolveOpenMeteoLocation    → geocode（查不到回上海 + fallback:true）
//!        └─ forecast?current=…&hourly=…&timezone=…
//!             └─ buildWeatherMood(weather)  ← 用**本机**时区的当前小时
//! buildWeatherRadio
//!   ├─ 前 4 条种子查询各 search(…, 6)（并发，失败即忽略）
//!   ├─ 不足 10 首再拿 mood.keywords 前 2 条补一轮
//!   └─ orderWeatherSongs → 前 18 首
//! ```
//!
//! ## 五个按 Rust 直觉会写错的地方
//!
//! 1. **`clampNumber` 的 fallback 是 `NaN` 而不是 0**。`Number('')` 是 `0`，但
//!    `clampNumber` 先看 `value === ''` 就返回 fallback —— 于是「空串坐标」是
//!    **没坐标**（走 geocode），不是「赤道原点」。同理 `Number(' ')` 是 `0`，
//!    但 `' '` 不等于 `''`，它真的会落成 `latitude=0`。
//! 2. **`String(location.latitude)` 拼进 URL，不是 `Number`**。缺键时 JS 得到的是
//!    字符串 `"undefined"`；用 `Value::Null` 顶替会拼成 `"null"` —— 上游两个都拒，
//!    但回放能看出差别，所以这里显式区分 `undefined` 与 `null`。
//! 3. **JSON 里 `undefined` 会整键消失**。`{ latitude: first.latitude }` 在
//!    `first.latitude` 是 `undefined` 时，`JSON.stringify` 后**没有 `latitude` 键**。
//!    所以 geocode 成功分支那几个字段是「有才插」，不是「插 null」。
//! 4. **`body.timezone || location.timezone || ''`** 是按 truthy 短路：`timezone: ''`
//!    会继续往后落，不是保留空串。
//! 5. **`buildWeatherMood` 用的是本机时区的小时**（`new Date().getHours()`），
//!    不是目标城市的。所以 [`fetch_open_meteo_weather`] 的 `local_hour` 由调用方注入，
//!    默认实现见 [`system_local_hour`]。
//!
//! 录制见 `scripts/record-weather-open-meteo.js`，回放见
//! `tests/weather_open_meteo_recorded.rs`。

use std::future::Future;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::js::{js_number, js_string, js_stringify, js_trim, js_truthy, json_number};
use crate::weather_radio::{
    build_weather_mood, fallback_weather_for_radio, open_meteo_weather_label, order_weather_songs,
    weather_radio_seed_queries, WEATHER_DEFAULT_LOCATION_NAME, WEATHER_DEFAULT_LOCATION_TIMEZONE,
};

/// `OPEN_METEO_FORECAST_URL`。
pub const OPEN_METEO_FORECAST_URL: &str = "https://api.open-meteo.com/v1/forecast";

/// `OPEN_METEO_GEOCODE_URL`。
pub const OPEN_METEO_GEOCODE_URL: &str = "https://geocoding-api.open-meteo.com/v1/search";

/// `WEATHER_DEFAULT_LOCATION.country`（`weather_radio` 里只有 name / timezone）。
pub const WEATHER_DEFAULT_LOCATION_COUNTRY: &str = "China";

/// `WEATHER_DEFAULT_LOCATION.latitude`。
pub const WEATHER_DEFAULT_LOCATION_LATITUDE: f64 = 31.2304;

/// `WEATHER_DEFAULT_LOCATION.longitude`。
pub const WEATHER_DEFAULT_LOCATION_LONGITUDE: f64 = 121.4737;

/// `current=` 的字段清单（顺序照抄，上游对顺序不敏感但回放要能对上）。
const CURRENT_FIELDS: &str = "temperature_2m,relative_humidity_2m,apparent_temperature,is_day,precipitation,rain,showers,snowfall,weather_code,cloud_cover,wind_speed_10m,wind_gusts_10m";

/// `hourly=` 的字段清单。
const HOURLY_FIELDS: &str = "precipitation_probability,weather_code,temperature_2m";

/// open-meteo 两条 GET 的出网原语。
///
/// 显式写 `impl Future + Send`：这条编排最终在 axum handler 里 await，而
/// `AsyncFnInTrait` 的 RPITIT 推不出 `Send` —— 与 [`crate::dj_pipeline::AudioIo`]
/// 踩的是同一个坑（见 `docs/STATUS.md` §0.21）。
pub trait OpenMeteoIo {
    /// 发一次 GET 并解析 JSON。对应 `requestJson(url, { headers: { 'User-Agent': UA } })`。
    ///
    /// 语义照 `requestText`：状态码 `>= 400` 算失败（`HTTP <code>`），
    /// body 不是 JSON 也算失败（`Invalid JSON from <url>`）。
    fn get_json(&self, url: &str) -> impl Future<Output = Result<Value, String>> + Send;
}

/// `WEATHER_DEFAULT_LOCATION`。
pub fn default_location() -> Value {
    let mut map = Map::new();
    map.insert(
        "name".to_string(),
        Value::from(WEATHER_DEFAULT_LOCATION_NAME),
    );
    map.insert(
        "country".to_string(),
        Value::from(WEATHER_DEFAULT_LOCATION_COUNTRY),
    );
    map.insert(
        "latitude".to_string(),
        json_number(WEATHER_DEFAULT_LOCATION_LATITUDE),
    );
    map.insert(
        "longitude".to_string(),
        json_number(WEATHER_DEFAULT_LOCATION_LONGITUDE),
    );
    map.insert(
        "timezone".to_string(),
        Value::from(WEATHER_DEFAULT_LOCATION_TIMEZONE),
    );
    Value::Object(map)
}

/// `clampNumber(value, min, max, fallback)`。
///
/// `None` 对应 JS 的 `undefined`；`Value::Null` 对应 `null`。两者都返回 `fallback`。
/// 空串同样返回 `fallback`（**不是** `Number('') = 0`）。
pub fn clamp_number(value: Option<&Value>, min: f64, max: f64, fallback: f64) -> f64 {
    let Some(value) = value else {
        return fallback;
    };
    match value {
        Value::Null => fallback,
        Value::String(text) if text.is_empty() => fallback,
        other => {
            let number = js_number(other);
            if number.is_finite() {
                number.max(min).min(max)
            } else {
                fallback
            }
        }
    }
}

/// `String(v)` 但区分 `undefined`（字符串 `"undefined"`）与 `null`（字符串 `"null"`）。
fn string_or_undefined(value: Option<&Value>) -> String {
    match value {
        Some(item) => js_string(item),
        None => "undefined".to_string(),
    }
}

/// `Number(v)` 之后放进应答：`undefined` 落 `null`（`JSON.stringify` 对 NaN 的写法）。
fn number_field(value: Option<&Value>) -> Value {
    let number = match value {
        Some(item) => js_number(item),
        None => f64::NAN,
    };
    json_number(number)
}

/// `{ ...base }` 里的 `key: obj[key] || fallback` 取值（按 truthy 短路）。
fn truthy_string(value: Option<&Value>, fallback: &str) -> String {
    match value {
        Some(item) if js_truthy(item) => js_string(item),
        _ => fallback.to_string(),
    }
}

/// 拼 `?` 查询串。语义等于 `URLSearchParams` + `application/x-www-form-urlencoded`：
/// 空格变 `+`，逗号变 `%2C`。
fn with_query(base: &str, pairs: &[(&str, String)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        serializer.append_pair(key, value);
    }
    format!("{base}?{}", serializer.finish())
}

/// `resolveOpenMeteoLocation(query)`。
///
/// 空查询直接给默认地点（**不带** `query` / `fallback`，与 JS 返回同一个对象等价）。
/// 查不到时给 `{...默认, query, fallback: true}`。
pub async fn resolve_open_meteo_location<I: OpenMeteoIo + Sync>(
    io: &I,
    query: Option<&Value>,
) -> Result<Value, String> {
    // `String(query || '').trim()`：`undefined` / `null` / `''` 都是假值 → 空串。
    let raw = match query {
        Some(item) if js_truthy(item) => js_trim(&js_string(item)).to_string(),
        _ => String::new(),
    };
    if raw.is_empty() {
        return Ok(default_location());
    }

    let url = with_query(
        OPEN_METEO_GEOCODE_URL,
        &[
            ("name", raw.clone()),
            ("count", "1".to_string()),
            ("language", "zh".to_string()),
            ("format", "json".to_string()),
        ],
    );
    let body = io.get_json(&url).await?;
    let first = body
        .get("results")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .cloned();

    let Some(first) = first else {
        let mut map = match default_location() {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        map.insert("query".to_string(), Value::from(raw));
        map.insert("fallback".to_string(), Value::Bool(true));
        return Ok(Value::Object(map));
    };

    // `first.name || raw`：空串 / null 都回落到原始查询词。
    let mut map = Map::new();
    map.insert(
        "name".to_string(),
        Value::from(truthy_string(first.get("name"), &raw)),
    );
    map.insert(
        "country".to_string(),
        Value::from(truthy_string(first.get("country"), "")),
    );
    map.insert(
        "admin1".to_string(),
        Value::from(truthy_string(first.get("admin1"), "")),
    );
    // 🔴 `latitude` / `longitude` 是 undefined 时**整键消失**，不是 null。
    if let Some(value) = first.get("latitude") {
        if !value.is_null() {
            map.insert("latitude".to_string(), value.clone());
        }
    }
    if let Some(value) = first.get("longitude") {
        if !value.is_null() {
            map.insert("longitude".to_string(), value.clone());
        }
    }
    map.insert(
        "timezone".to_string(),
        Value::from(truthy_string(first.get("timezone"), "auto")),
    );
    Ok(Value::Object(map))
}

/// `fetchOpenMeteoWeather(params)`。
///
/// `params` 是路由拼出来的对象（`city` / `q` / `location` / `lat` / `lon` / `timezone`，
/// 值都是字符串或缺失）。`local_hour` 是 `new Date().getHours()`，见 [`system_local_hour`]。
pub async fn fetch_open_meteo_weather<I: OpenMeteoIo + Sync>(
    io: &I,
    params: &Value,
    local_hour: i64,
    now_ms: f64,
) -> Result<Value, String> {
    let get = |key: &str| params.as_object().and_then(|map| map.get(key));

    let lat = clamp_number(get("lat"), -90.0, 90.0, f64::NAN);
    let lon = clamp_number(get("lon"), -180.0, 180.0, f64::NAN);

    let location = if lat.is_finite() && lon.is_finite() {
        // `String(params.city || params.name || '当前位置').trim() || '当前位置'`
        let raw = match get("city") {
            Some(item) if js_truthy(item) => Some(js_string(item)),
            _ => match get("name") {
                Some(item) if js_truthy(item) => Some(js_string(item)),
                _ => None,
            },
        };
        let trimmed = raw
            .as_deref()
            .map(|text| js_trim(text).to_string())
            .unwrap_or_default();
        let name = if trimmed.is_empty() {
            "当前位置".to_string()
        } else {
            trimmed
        };
        let mut map = Map::new();
        map.insert("name".to_string(), Value::from(name));
        map.insert("country".to_string(), Value::from(""));
        map.insert("latitude".to_string(), json_number(lat));
        map.insert("longitude".to_string(), json_number(lon));
        map.insert(
            "timezone".to_string(),
            Value::from(truthy_string(get("timezone"), "auto")),
        );
        Value::Object(map)
    } else {
        // `params.city || params.q || params.location`
        let candidate = ["city", "q", "location"]
            .iter()
            .find_map(|key| get(key).filter(|item| js_truthy(item)).cloned());
        resolve_open_meteo_location(io, candidate.as_ref()).await?
    };

    let latitude = string_or_undefined(location.get("latitude"));
    let longitude = string_or_undefined(location.get("longitude"));
    let timezone = truthy_string(location.get("timezone"), WEATHER_DEFAULT_LOCATION_TIMEZONE);
    let url = with_query(
        OPEN_METEO_FORECAST_URL,
        &[
            ("latitude", latitude),
            ("longitude", longitude),
            ("current", CURRENT_FIELDS.to_string()),
            ("hourly", HOURLY_FIELDS.to_string()),
            ("forecast_days", "1".to_string()),
            ("timezone", timezone.clone()),
        ],
    );
    let body = io.get_json(&url).await?;

    let current = body
        .get("current")
        .filter(|item| js_truthy(item))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let cur = |key: &str| current.get(key);

    // `Number(cur.precipitation || cur.rain || cur.showers || cur.snowfall || 0)`
    let precipitation = ["precipitation", "rain", "showers", "snowfall"]
        .iter()
        .find_map(|key| cur(key).filter(|item| js_truthy(item)).cloned())
        .unwrap_or_else(|| Value::from(0));

    let mut loc = Map::new();
    if let Some(name) = location.get("name") {
        if !name.is_null() {
            loc.insert("name".to_string(), name.clone());
        }
    }
    loc.insert(
        "country".to_string(),
        Value::from(truthy_string(location.get("country"), "")),
    );
    loc.insert(
        "admin1".to_string(),
        Value::from(truthy_string(location.get("admin1"), "")),
    );
    if let Some(value) = location.get("latitude") {
        if !value.is_null() {
            loc.insert("latitude".to_string(), value.clone());
        }
    }
    if let Some(value) = location.get("longitude") {
        if !value.is_null() {
            loc.insert("longitude".to_string(), value.clone());
        }
    }
    loc.insert(
        "timezone".to_string(),
        Value::from(truthy_string(
            body.get("timezone"),
            &truthy_string(location.get("timezone"), ""),
        )),
    );
    loc.insert(
        "fallback".to_string(),
        Value::Bool(js_truthy(
            &location.get("fallback").cloned().unwrap_or(Value::Null),
        )),
    );

    let code = cur("weather_code").cloned().unwrap_or(Value::Null);
    // `Number(undefined)` 是 `NaN` → label 走到最后的兜底「天气」。
    // （`Number(null)` 是 `0` → 「晴」，两者不能混：缺键与 null 在上游都可能出现。）
    let label = match cur("weather_code") {
        Some(_) => open_meteo_weather_label(&code),
        None => "天气",
    };
    let mut weather = Map::new();
    weather.insert("provider".to_string(), Value::from("open-meteo"));
    weather.insert("location".to_string(), Value::Object(loc));
    weather.insert("label".to_string(), Value::from(label));
    weather.insert("weatherCode".to_string(), number_field(cur("weather_code")));
    weather.insert(
        "temperature".to_string(),
        number_field(cur("temperature_2m")),
    );
    weather.insert(
        "apparentTemperature".to_string(),
        number_field(cur("apparent_temperature")),
    );
    weather.insert(
        "humidity".to_string(),
        number_field(cur("relative_humidity_2m")),
    );
    weather.insert(
        "precipitation".to_string(),
        number_field(Some(&precipitation)),
    );
    weather.insert("cloudCover".to_string(), number_field(cur("cloud_cover")));
    weather.insert("windSpeed".to_string(), number_field(cur("wind_speed_10m")));
    weather.insert("windGusts".to_string(), number_field(cur("wind_gusts_10m")));
    weather.insert("isDay".to_string(), number_field(cur("is_day")));
    weather.insert(
        "time".to_string(),
        Value::from(truthy_string(cur("time"), "")),
    );
    weather.insert("updatedAt".to_string(), json_number(now_ms));

    let mut weather = Value::Object(weather);
    let mood = build_weather_mood(&mood_input(&weather), local_hour);
    if let Value::Object(map) = &mut weather {
        map.insert("mood".to_string(), mood);
    }
    Ok(weather)
}

/// `buildWeatherMood` 的输入视图：把「输出用的 `null`」还原成「内存态 `NaN`」。
///
/// 🔴 JS 里 `weather.apparentTemperature = Number(undefined)` 是 **`NaN`**，
/// `JSON.stringify` 之后才变成 `null`。而 `Number(null) === 0` —— 直接拿输出对象
/// 去算情绪，缺 `apparent_temperature` 的天气会被判成「0 度」→ 落进 `snow` 分支
/// （`feels <= 3.0`）。所以这六个字段为 `null` 时必须**删键**（缺键的 `Number` 才是 NaN）。
///
/// `humidity` / `windSpeed` 不用删：它们走 `Number(x) || 0`，NaN 与 null 都是 0。
fn mood_input(weather: &Value) -> Value {
    let mut view = weather.clone();
    if let Value::Object(fields) = &mut view {
        for key in [
            "weatherCode",
            "temperature",
            "apparentTemperature",
            "cloudCover",
            "windGusts",
            "isDay",
        ] {
            if matches!(fields.get(key), Some(Value::Null)) {
                fields.remove(key);
            }
        }
    }
    view
}

/// `buildWeatherRadio` 收尾用的搜索端口：`handleSearch(keywords, 6)`。
///
/// 与 [`OpenMeteoIo`] 分开，是因为它的实现在 server 侧要复用网易云那条
/// `search_with_status`（cookie / UA / 封面回填全都已经在那儿了）。
pub trait WeatherSearchIo {
    /// 搜一页，最多 `limit` 首。`Err` 对应 JS 的 reject —— `allSettled` 会把它吞掉。
    fn search(
        &self,
        keywords: &str,
        limit: i64,
    ) -> impl Future<Output = Result<Vec<Value>, String>> + Send;
}

/// `buildWeatherRadio(params)`。
///
/// 天气失败不抛：`fetchOpenMeteoWeather` 的 `Err` 会被折成 `fallbackWeatherForRadio`，
/// 然后用 `fallback` 情绪那组关键词继续搜 —— 与 JS 的 `try/catch` 一致。
pub async fn build_weather_radio<M, S>(
    meteo: &M,
    search: &S,
    params: &Value,
    local_hour: i64,
    now_ms: f64,
) -> Value
where
    M: OpenMeteoIo + Sync,
    S: WeatherSearchIo + Sync,
{
    let weather = match fetch_open_meteo_weather(meteo, params, local_hour, now_ms).await {
        Ok(weather) => weather,
        Err(error) => fallback_weather_for_radio(params, &error, now_ms),
    };
    let mood = weather.get("mood").cloned().unwrap_or(Value::Null);

    // `queries` 是全量 5 条：前 4 条拿去搜，`radio.seedQueries` 再 slice(0, 4)。
    let queries = crate::weather_radio::weather_radio_seed_queries(&mood);
    let first = weather_radio_searches(&mood);

    let mut songs: Vec<Value> = Vec::new();
    let settled = futures_util::future::join_all(
        first
            .iter()
            .map(|keywords| search.search(keywords, 6))
            .collect::<Vec<_>>(),
    )
    .await;
    // `Promise.allSettled` 语义：失败的查询整条丢掉，成功的按顺序拼起来。
    for list in settled.into_iter().flatten() {
        songs.extend(list);
    }

    // `songs.length < 10` 时再拿 `mood.keywords` 前 2 条补一轮。
    if songs.len() < 10 {
        let more = weather_radio_more_searches(&mood);
        let settled = futures_util::future::join_all(
            more.iter()
                .map(|keywords| search.search(keywords, 6))
                .collect::<Vec<_>>(),
        )
        .await;
        for list in settled.into_iter().flatten() {
            songs.extend(list);
        }
    }

    finish_weather_radio(weather, &Value::Array(songs), &queries, now_ms)
}

/// `buildWeatherRadio` 的搜索计划：`weatherRadioSeedQueries(mood)` 的**前 4 条**。
///
/// 调用方拿这四条去并发 `handleSearch(q, 6)`。
pub fn weather_radio_searches(mood: &Value) -> Vec<String> {
    let queries = weather_radio_seed_queries(mood);
    let items = queries.as_array().cloned().unwrap_or_default();
    items.iter().take(4).map(js_string).collect()
}

/// `songs.length < 10` 时的补量查询：`mood.keywords.slice(0, 2)`。
///
/// `keywords` 不是数组时 JS 走 `map` 会抛 —— 但 `weather.mood.keywords` 恒为数组
/// （`buildWeatherMood` 与 `fallbackWeatherForRadio` 都写了），这里按空表兜底。
pub fn weather_radio_more_searches(mood: &Value) -> Vec<String> {
    let Some(keywords) = mood.get("keywords").and_then(Value::as_array) else {
        return Vec::new();
    };
    keywords.iter().take(2).map(js_string).collect()
}

/// `buildWeatherRadio` 的收尾装配（排序 + 截断 + `radio` 对象）。
///
/// `queries` 是**全量** 5 条种子查询（`radio.seedQueries` 再 `slice(0, 4)`）。
pub fn finish_weather_radio(weather: Value, songs: &Value, queries: &Value, now_ms: f64) -> Value {
    let mood = weather.get("mood").cloned().unwrap_or(Value::Null);
    let ordered = order_weather_songs(songs, &mood);
    let seed_queries: Vec<Value> = queries
        .as_array()
        .map(|items| items.iter().take(4).cloned().collect())
        .unwrap_or_default();

    let mut radio = Map::new();
    radio.insert(
        "title".to_string(),
        mood.get("title").cloned().unwrap_or(Value::Null),
    );
    radio.insert(
        "subtitle".to_string(),
        mood.get("tagline").cloned().unwrap_or(Value::Null),
    );
    radio.insert("seedQueries".to_string(), Value::Array(seed_queries));
    radio.insert(
        "songs".to_string(),
        Value::Array(ordered.into_iter().take(18).collect()),
    );
    radio.insert("updatedAt".to_string(), json_number(now_ms));

    let mut out = Map::new();
    out.insert("ok".to_string(), Value::Bool(true));
    out.insert("weather".to_string(), weather);
    out.insert("radio".to_string(), Value::Object(radio));
    Value::Object(out)
}

/// 路由 `catch` 的 500 体（`console.error('[WeatherRadio]', err)` 那一段）。
pub fn weather_radio_failure(error: &str) -> Value {
    let mut radio = Map::new();
    radio.insert("title".to_string(), Value::from("天气电台"));
    radio.insert(
        "subtitle".to_string(),
        Value::from("天气暂时没有回来，可以先听今日推荐。"),
    );
    radio.insert("seedQueries".to_string(), Value::Array(Vec::new()));
    radio.insert("songs".to_string(), Value::Array(Vec::new()));

    let mut out = Map::new();
    out.insert("ok".to_string(), Value::Bool(false));
    out.insert("error".to_string(), Value::from(error));
    out.insert("weather".to_string(), Value::Null);
    out.insert("radio".to_string(), Value::Object(radio));
    Value::Object(out)
}

/// 天气拿不到时的兜底（`buildWeatherRadio` 里那个 `try/catch`）。
pub fn weather_radio_fallback_weather(params: &Value, error: &str, now_ms: f64) -> Value {
    fallback_weather_for_radio(params, error, now_ms)
}

/// `Date.now()`。
pub fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as f64)
        .unwrap_or(0.0)
}

/// `new Date().getHours()` —— **本机时区**的当前小时。
///
/// Windows 走 `GetLocalTime`（零依赖的一次 FFI，比为一个整数引 `chrono` 便宜）。
/// 其它平台暂时给 UTC 小时并在返回值上不做伪装：本项目当前只发 Windows，
/// 这一支是「能编译、语义不精确」的占位，真要在 macOS/Linux 上跑再补。
#[cfg(windows)]
pub fn system_local_hour() -> i64 {
    #[repr(C)]
    struct SystemTimeParts {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTimeParts);
    }

    let mut parts = SystemTimeParts {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    // SAFETY: `GetLocalTime` 只写这一个 `SYSTEMTIME` 大小的结构体（16 字节，全 `u16`），
    // `repr(C)` 的布局与 `SYSTEMTIME` 一致，指针指向栈上有效内存。
    unsafe { GetLocalTime(&mut parts) };
    i64::from(parts.hour)
}

/// `new Date().getHours()` 的非 Windows 占位实现（UTC 小时）。
#[cfg(not(windows))]
pub fn system_local_hour() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    ((secs / 3600) % 24) as i64
}

/// 调试用：把参数对象序列化（回放失败时打日志）。
pub fn debug_params(params: &Value) -> String {
    js_stringify(params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// 回放桩：按调用顺序吐出预置应答。
    struct FakeIo {
        responses: Mutex<VecDeque<Result<Value, String>>>,
        urls: Mutex<Vec<String>>,
    }

    impl FakeIo {
        fn new(responses: Vec<Result<Value, String>>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                urls: Mutex::new(Vec::new()),
            }
        }

        fn urls(&self) -> Vec<String> {
            self.urls.lock().unwrap().clone()
        }
    }

    impl OpenMeteoIo for FakeIo {
        fn get_json(&self, url: &str) -> impl Future<Output = Result<Value, String>> + Send {
            self.urls.lock().unwrap().push(url.to_string());
            let next = self.responses.lock().unwrap().pop_front();
            async move { next.unwrap_or_else(|| Err("no more responses".to_string())) }
        }
    }

    #[test]
    fn empty_query_returns_the_default_location_verbatim() {
        let io = FakeIo::new(Vec::new());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let location = runtime
            .block_on(resolve_open_meteo_location(&io, None))
            .unwrap();
        assert_eq!(location["name"], json!("上海"));
        assert_eq!(location["country"], json!("China"));
        assert_eq!(location["latitude"], json!(31.2304));
        // 空查询一次网都不出。
        assert!(io.urls().is_empty());
        assert!(location.get("fallback").is_none());
    }

    #[test]
    fn geocode_miss_falls_back_to_shanghai_with_the_query_kept() {
        let io = FakeIo::new(vec![Ok(json!({ "results": [] }))]);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let location = runtime
            .block_on(resolve_open_meteo_location(
                &io,
                Some(&json!("不存在的地方")),
            ))
            .unwrap();
        assert_eq!(location["name"], json!("上海"));
        assert_eq!(location["query"], json!("不存在的地方"));
        assert_eq!(location["fallback"], json!(true));
        assert_eq!(
            io.urls()[0],
            "https://geocoding-api.open-meteo.com/v1/search?name=%E4%B8%8D%E5%AD%98%E5%9C%A8%E7%9A%84%E5%9C%B0%E6%96%B9&count=1&language=zh&format=json"
        );
    }

    #[test]
    fn geocode_hit_keeps_undefined_fields_out_of_the_object() {
        let io = FakeIo::new(vec![Ok(json!({
            "results": [{ "name": "杭州", "latitude": 30.2937, "longitude": 120.1614 }]
        }))]);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let location = runtime
            .block_on(resolve_open_meteo_location(&io, Some(&json!("杭州"))))
            .unwrap();
        assert_eq!(location["name"], json!("杭州"));
        assert_eq!(location["country"], json!(""));
        assert_eq!(location["timezone"], json!("auto"));
        assert!(location.get("fallback").is_none());
    }

    #[test]
    fn clamp_number_treats_empty_string_as_missing_but_space_as_zero() {
        assert!(clamp_number(None, -90.0, 90.0, f64::NAN).is_nan());
        assert!(clamp_number(Some(&json!(null)), -90.0, 90.0, f64::NAN).is_nan());
        assert!(clamp_number(Some(&json!("")), -90.0, 90.0, f64::NAN).is_nan());
        // `Number(' ')` 是 0 —— 它真的会落成 0 纬度。
        assert_eq!(clamp_number(Some(&json!(" ")), -90.0, 90.0, f64::NAN), 0.0);
        assert_eq!(
            clamp_number(Some(&json!("31.5")), -90.0, 90.0, f64::NAN),
            31.5
        );
        assert_eq!(
            clamp_number(Some(&json!("120")), -90.0, 90.0, f64::NAN),
            90.0
        );
        assert!(clamp_number(Some(&json!("abc")), -90.0, 90.0, f64::NAN).is_nan());
    }

    #[test]
    fn explicit_coordinates_skip_geocode_and_name_falls_back_to_current_position() {
        let io = FakeIo::new(vec![Ok(json!({
            "timezone": "Asia/Shanghai",
            "current": { "weather_code": 3, "temperature_2m": 12.5, "is_day": 1 }
        }))]);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let params = json!({ "lat": "31.2", "lon": "121.4" });
        let weather = runtime
            .block_on(fetch_open_meteo_weather(
                &io,
                &params,
                10,
                1_700_000_000_000.0,
            ))
            .unwrap();
        assert_eq!(io.urls().len(), 1);
        assert!(io.urls()[0].contains("latitude=31.2&longitude=121.4"));
        assert_eq!(weather["location"]["name"], json!("当前位置"));
        assert_eq!(weather["label"], json!("阴"));
        assert_eq!(weather["temperature"], json!(12.5));
        assert_eq!(weather["updatedAt"], json!(1_700_000_000_000i64));
        assert_eq!(weather["mood"]["key"], json!("cloudy"));
    }

    #[test]
    fn weather_radio_failure_shape_matches_the_route_catch() {
        let body = weather_radio_failure("boom");
        assert_eq!(body["ok"], json!(false));
        assert_eq!(body["error"], json!("boom"));
        assert_eq!(body["weather"], Value::Null);
        assert_eq!(body["radio"]["title"], json!("天气电台"));
        assert_eq!(body["radio"]["seedQueries"], json!([]));
        assert_eq!(body["radio"]["songs"], json!([]));
    }
}
