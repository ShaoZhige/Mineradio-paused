//! `server/server.js` 的**天气电台**层：WMO 码牌、情绪合成、种子查询、
//! 低信号过滤、打分与多样性排序。
//!
//! 网络部分（`fetchOpenMeteoWeather` / `resolveOpenMeteoLocation` /
//! `fetchIpWeatherLocation` / `buildWeatherRadio` 里的 `handleSearch` 并发）
//! 留给 axum 分发那一刀，这里只做「给同样的输入必然给同样的输出」的部分。
//!
//! ## 六个按 Rust 直觉会写错的地方
//!
//! 1. **`Number(null)` 是 `0` 但 `Number(undefined)` 是 `NaN`**。`buildWeatherMood`
//!    里 `Number(weather && weather.weatherCode)` 在 `weather = null` 时得 `0`、
//!    在 `weather = {}` 时得 `NaN` —— 前者会命中 `code === 0` 的「晴」，后者谁都不命中
//!    走默认。所以缺键必须走 `NaN`，不能拿 `Value::Null` 顶替。
//! 2. **`weather.isDay === 0` 是严格等于**，字符串 `'0'` 不算。写成 `js_truthy` 取反
//!    会把 `isDay: '0'` 也当白天。
//! 3. **`String.prototype.replace('电台','夜听')` 只换第一个**：Rust 的 `str::replace`
//!    换全部，这里要用 [`str::replacen`] 并限 1 次。
//! 4. **JS 的 `\s` 与 Rust regex 的 `\s` 不是同一个集合**：JS 含 `U+FEFF`、不含
//!    `U+0085`，Rust 正好相反。所有正则里的 `\s` 都展开成 [`WS_INNER`]。
//! 5. **`Array.prototype.sort()` 是稳定的**：`orderWeatherSongs` 里同分歌曲保持
//!    收集顺序，用 `sort_by` + `partial_cmp(...).reverse()`（不是 `sort_unstable_by`）。
//! 6. **`new Set()` 去重后 `slice(0, 7)`**：关键词列表先保序去重再截断，顺序不能变。
//!
//! 录制见 `scripts/record-podcast-weather.js`（247 条），回放见
//! `tests/weather_radio_recorded.rs`。

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::js::{js_number, js_string, js_trim, js_truthy, num};
use crate::netease_mapping::unique_songs_by_key;

/// JS `\s` 的字符集（**不含** `U+0085`，**含** `U+FEFF`）。
macro_rules! ws_inner {
    () => {
        r"\t\n\x0B\x0C\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}"
    };
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// `weather && weather[key]`：`weather` 为假值时把 `weather` 本身当结果（`None` = `undefined`）。
fn and_field(weather: &Value, key: &str) -> Option<Value> {
    if js_truthy(weather) {
        field(weather, key).cloned()
    } else {
        Some(weather.clone())
    }
}

/// `Number(x)`，`undefined` → `NaN`。
fn number_or_nan(value: Option<Value>) -> f64 {
    match value {
        Some(item) => js_number(&item),
        None => f64::NAN,
    }
}

/// `Number(x) || 0`。
fn number_or_zero(value: Option<Value>) -> f64 {
    let parsed = number_or_nan(value);
    if parsed.is_finite() && parsed != 0.0 {
        parsed
    } else {
        0.0
    }
}

/// `(x || '')`，falsy 一律空串。
fn text_or_empty(value: Option<&Value>) -> String {
    value
        .filter(|item| js_truthy(item))
        .map(js_string)
        .unwrap_or_default()
}

fn any_of(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

/// WMO 天气码 → 中文标签。
pub fn open_meteo_weather_label(code: &Value) -> &'static str {
    let code = js_number(code);
    if code == 0.0 {
        return "晴";
    }
    if code == 1.0 || code == 2.0 {
        return "少云";
    }
    if code == 3.0 {
        return "阴";
    }
    if code == 45.0 || code == 48.0 {
        return "雾";
    }
    if code == 51.0 || code == 53.0 || code == 55.0 {
        return "毛毛雨";
    }
    if code == 56.0 || code == 57.0 {
        return "冻雨";
    }
    if code == 61.0 || code == 63.0 || code == 65.0 {
        return "雨";
    }
    if code == 66.0 || code == 67.0 {
        return "冻雨";
    }
    if code == 71.0 || code == 73.0 || code == 75.0 || code == 77.0 {
        return "雪";
    }
    if code == 80.0 || code == 81.0 || code == 82.0 {
        return "阵雨";
    }
    if code == 85.0 || code == 86.0 {
        return "阵雪";
    }
    if code == 95.0 || code == 96.0 || code == 99.0 {
        return "雷雨";
    }
    "天气"
}

struct Mood {
    key: String,
    title: String,
    tagline: String,
    energy: f64,
    warmth: f64,
    focus: f64,
    melancholy: f64,
    keywords: Vec<String>,
}

impl Mood {
    fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("key".to_string(), Value::from(self.key.as_str()));
        out.insert("title".to_string(), Value::from(self.title.as_str()));
        out.insert("tagline".to_string(), Value::from(self.tagline.as_str()));
        out.insert("energy".to_string(), num(self.energy));
        out.insert("warmth".to_string(), num(self.warmth));
        out.insert("focus".to_string(), num(self.focus));
        out.insert("melancholy".to_string(), num(self.melancholy));
        out.insert(
            "keywords".to_string(),
            Value::Array(
                self.keywords
                    .iter()
                    .map(|item| Value::from(item.as_str()))
                    .collect(),
            ),
        );
        Value::Object(out)
    }
}

/// 情绪预设。参数多但每一项都是一次性常量，拆成结构体字面量只会更吵。
#[allow(clippy::too_many_arguments)]
fn mood(
    key: &str,
    title: &str,
    tagline: &str,
    energy: f64,
    warmth: f64,
    focus: f64,
    melancholy: f64,
    keywords: &[&str],
) -> Mood {
    Mood {
        key: key.to_string(),
        title: title.to_string(),
        tagline: tagline.to_string(),
        energy,
        warmth,
        focus,
        melancholy,
        keywords: keywords.iter().map(|item| item.to_string()).collect(),
    }
}

/// `buildWeatherMood(weather, date)`。`hour` 是 `date.getHours()` 的结果。
pub fn build_weather_mood(weather: &Value, hour: i64) -> Value {
    let code = number_or_nan(and_field(weather, "weatherCode"));
    let temp = number_or_nan(and_field(weather, "temperature"));
    let apparent = number_or_nan(and_field(weather, "apparentTemperature"));
    let rain = number_or_zero(and_field(weather, "precipitation"));
    let humidity = number_or_zero(and_field(weather, "humidity"));
    let wind = number_or_zero(and_field(weather, "windSpeed"));

    let is_night = (js_truthy(weather)
        && matches!(field(weather, "isDay"), Some(Value::Number(value)) if value.as_f64() == Some(0.0)))
        || !(6..20).contains(&hour);
    let is_morning = (5..11).contains(&hour);
    let is_dusk = (17..20).contains(&hour);
    let is_rain = rain > 0.0
        || [
            51.0, 53.0, 55.0, 56.0, 57.0, 61.0, 63.0, 65.0, 66.0, 67.0, 80.0, 81.0, 82.0, 95.0,
            96.0, 99.0,
        ]
        .contains(&code);
    let is_snow = [71.0, 73.0, 75.0, 77.0, 85.0, 86.0].contains(&code);
    let is_cloud = [2.0, 3.0, 45.0, 48.0].contains(&code);
    let is_storm = [95.0, 96.0, 99.0].contains(&code);
    let feels = if apparent.is_finite() { apparent } else { temp };

    let mut state = mood(
        "clear",
        "晴朗电台",
        "让节奏亮一点，像窗边的光",
        0.62,
        0.58,
        0.48,
        0.24,
        &[
            "轻快 华语",
            "city pop",
            "indie pop",
            "chill pop",
            "阳光 歌单",
        ],
    );
    if is_storm {
        state = mood(
            "storm",
            "雷雨电台",
            "低频更厚，适合把世界关小一点",
            0.46,
            0.34,
            0.66,
            0.62,
            &[
                "暗色 R&B",
                "trip hop",
                "夜晚 电子",
                "氛围 摇滚",
                "雨夜 歌单",
            ],
        );
    } else if is_rain {
        state = mood(
            "rain",
            "雨天电台",
            "留一点潮湿的空间给旋律",
            0.38,
            0.42,
            0.64,
            0.66,
            &[
                "雨天 R&B",
                "lofi rainy",
                "华语 慢歌",
                "dream pop",
                "雨夜 歌单",
            ],
        );
    } else if is_snow || feels <= 3.0 {
        state = mood(
            "snow",
            "冷空气电台",
            "干净、慢速、带一点冬天的颗粒感",
            0.34,
            0.28,
            0.72,
            0.54,
            &[
                "冬天 民谣",
                "ambient piano",
                "日系 冬天",
                "indie folk",
                "安静 歌单",
            ],
        );
    } else if feels >= 31.0 || humidity >= 78.0 {
        state = mood(
            "humid",
            "闷热电台",
            "降低密度，留出一点呼吸",
            0.48,
            0.76,
            0.46,
            0.30,
            &[
                "夏日 chill",
                "bossa nova",
                "city pop 夏天",
                "轻电子",
                "海边 歌单",
            ],
        );
    } else if is_cloud {
        state = mood(
            "cloudy",
            "阴天电台",
            "不急着明亮，先让声音变软",
            0.40,
            0.46,
            0.58,
            0.52,
            &[
                "阴天 华语",
                "indie rock mellow",
                "neo soul",
                "chillhop",
                "独立 民谣",
            ],
        );
    }

    if is_night {
        state.key.push_str("-night");
        // `mood.title.replace('电台', '夜听')` 只换第一处。
        state.title = if state.key.starts_with("clear") {
            "夜色电台".to_string()
        } else {
            state.title.replacen("电台", "夜听", 1)
        };
        state.tagline = "音量放低一点，让夜色参与编曲".to_string();
        state.energy = state.energy.min(0.42);
        state.focus = state.focus.max(0.68);
        state.melancholy = state.melancholy.max(0.52);
        let mut keywords = vec![
            "夜晚 R&B".to_string(),
            "late night jazz".to_string(),
            "ambient".to_string(),
            "lofi sleep".to_string(),
            "夜跑 歌单".to_string(),
        ];
        keywords.extend(state.keywords.iter().take(3).cloned());
        state.keywords = keywords;
    } else if is_morning {
        state.title = if state.key.starts_with("rain") {
            "雨晨电台".to_string()
        } else {
            "早晨电台".to_string()
        };
        state.energy = state.energy.max(0.52);
        let mut keywords = vec![
            "早晨 通勤".to_string(),
            "morning acoustic".to_string(),
            "清晨 indie".to_string(),
            "轻快 华语".to_string(),
        ];
        keywords.extend(state.keywords.iter().take(3).cloned());
        state.keywords = keywords;
    } else if is_dusk {
        state.title = if state.key.starts_with("rain") {
            "黄昏雨声".to_string()
        } else {
            "黄昏电台".to_string()
        };
        state.melancholy = state.melancholy.max(0.48);
        let mut keywords = vec![
            "黄昏 city pop".to_string(),
            "日落 歌单".to_string(),
            "落日飞车".to_string(),
            "soul pop".to_string(),
        ];
        keywords.extend(state.keywords.iter().take(3).cloned());
        state.keywords = keywords;
    }

    if wind >= 28.0 {
        state.energy = state.energy.max(0.56);
        let mut keywords = vec!["公路 摇滚".to_string(), "windy day playlist".to_string()];
        keywords.extend(state.keywords.iter().take(4).cloned());
        state.keywords = keywords;
    }

    let mut seen = HashSet::new();
    let deduped: Vec<String> = state
        .keywords
        .iter()
        .filter(|item| seen.insert((*item).clone()))
        .take(7)
        .cloned()
        .collect();
    state.keywords = deduped;
    state.to_value()
}

/// `weatherRadioSeedQueries(mood)`。
pub fn weather_radio_seed_queries(mood: &Value) -> Value {
    let key = text_or_empty(field(mood, "key"));
    let list: [&str; 5] = if key.contains("rain") || key.contains("storm") {
        [
            "陈奕迅 阴天快乐",
            "周杰伦 雨下一整晚",
            "孙燕姿 遇见",
            "林宥嘉 说谎",
            "毛不易 消愁",
        ]
    } else if key.contains("snow") || key.contains("cloudy") {
        [
            "陈奕迅 好久不见",
            "莫文蔚 阴天",
            "李健 贝加尔湖畔",
            "朴树 平凡之路",
            "蔡健雅 达尔文",
        ]
    } else if key.contains("humid") {
        [
            "落日飞车 My Jinji",
            "告五人 爱人错过",
            "夏日入侵企画 想去海边",
            "陈绮贞 旅行的意义",
            "王若琳 Lost in Paradise",
        ]
    } else if key.contains("night") {
        [
            "方大同 特别的人",
            "陶喆 爱很简单",
            "Frank Ocean Pink + White",
            "林忆莲 夜太黑",
            "Norah Jones Don't Know Why",
        ]
    } else {
        [
            "孙燕姿 天黑黑",
            "周杰伦 晴天",
            "五月天 温柔",
            "陈奕迅 稳稳的幸福",
            "王菲",
        ]
    };
    Value::Array(list.iter().map(|item| Value::from(*item)).collect())
}

/// 默认位置：`fetchOpenMeteoWeather` 与 `fallbackWeatherForRadio` 共用。
pub const WEATHER_DEFAULT_LOCATION_NAME: &str = "上海";
pub const WEATHER_DEFAULT_LOCATION_TIMEZONE: &str = "Asia/Shanghai";

/// `fallbackWeatherForRadio(params, err)`。`error` 是 `err && err.message || ''`。
pub fn fallback_weather_for_radio(params: &Value, error: &str, now_ms: f64) -> Value {
    let source: &Value = if js_truthy(params) {
        params
    } else {
        &Value::Null
    };
    let name = {
        let raw = text_or_empty(
            field(source, "city")
                .filter(|item| js_truthy(item))
                .or_else(|| field(source, "q").filter(|item| js_truthy(item)))
                .or_else(|| field(source, "location").filter(|item| js_truthy(item))),
        );
        let trimmed = js_trim(&raw).to_string();
        if trimmed.is_empty() {
            WEATHER_DEFAULT_LOCATION_NAME.to_string()
        } else {
            trimmed
        }
    };
    let timezone = text_or_empty(field(source, "timezone").filter(|item| js_truthy(item)));
    let timezone = if timezone.is_empty() {
        WEATHER_DEFAULT_LOCATION_TIMEZONE.to_string()
    } else {
        timezone
    };

    let mut location = Map::new();
    location.insert("name".to_string(), Value::from(name));
    location.insert("country".to_string(), Value::from(""));
    location.insert("admin1".to_string(), Value::from(""));
    location.insert("latitude".to_string(), Value::Null);
    location.insert("longitude".to_string(), Value::Null);
    location.insert("timezone".to_string(), Value::from(timezone));
    location.insert("fallback".to_string(), Value::Bool(true));

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::from("open-meteo"));
    out.insert("location".to_string(), Value::Object(location));
    out.insert("label".to_string(), Value::from("天气暂不可用"));
    for key in [
        "weatherCode",
        "temperature",
        "apparentTemperature",
        "humidity",
        "precipitation",
        "cloudCover",
        "windSpeed",
        "windGusts",
        "isDay",
    ] {
        out.insert(key.to_string(), Value::Null);
    }
    out.insert("time".to_string(), Value::from(""));
    out.insert("updatedAt".to_string(), num(now_ms));
    out.insert("error".to_string(), Value::from(error));
    let mut mood_map = Map::new();
    mood_map.insert("key".to_string(), Value::from("fallback"));
    mood_map.insert("title".to_string(), Value::from("临时电台"));
    mood_map.insert(
        "tagline".to_string(),
        Value::from("天气暂时没有回来，先放一组稳妥的歌"),
    );
    mood_map.insert("energy".to_string(), num(0.54));
    mood_map.insert("warmth".to_string(), num(0.55));
    mood_map.insert("focus".to_string(), num(0.55));
    mood_map.insert("melancholy".to_string(), num(0.35));
    mood_map.insert(
        "keywords".to_string(),
        Value::Array(
            [
                "华语 流行",
                "indie pop",
                "city pop",
                "轻快 歌单",
                "chill pop",
            ]
            .iter()
            .map(|item| Value::from(*item))
            .collect(),
        ),
    );
    out.insert("mood".to_string(), Value::Object(mood_map));
    Value::Object(out)
}

fn low_signal_regexes() -> &'static [Regex] {
    static CELL: OnceLock<Vec<Regex>> = OnceLock::new();
    CELL.get_or_init(|| {
        let specs: [&str; 5] = [
            concat!(
                "(?:^|[",
                ws_inner!(),
                r"\-_/（(])ai(?:[",
                ws_inner!(),
                r"]*(?:歌|歌曲|音乐|cover|翻唱|生成|作曲|演唱|女声|男声)|$|[",
                ws_inner!(),
                r"\-_/）)])"
            ),
            concat!(
                r"suno|udio|人工智能|生成歌曲|ai歌曲|虚拟歌手|测试音频|demo|beat[",
                ws_inner!(),
                "]*maker"
            ),
            concat!(
                r"翻自|翻唱|cover|remix|伴奏|纯音乐|钢琴|dj|live[",
                ws_inner!(),
                r"]*版|唯美钢琴|karaoke|instrumental"
            ),
            r"白噪音|雨声|睡眠|助眠|冥想|疗愈频率|环境音|自然声音|asmr",
            r"[（(](r&b|lofi|jazz|dj|edm|trap|remix|伴奏|纯音乐|钢琴|电子|治愈|古风|女声|男声|英文|中文版|抖音|ai)[）)]",
        ];
        specs
            .iter()
            .map(|spec| Regex::new(spec).expect("低信号正则字面量"))
            .collect()
    })
}

fn pure_title_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(r"(?i)^(?:纯音乐|轻音乐|治愈系|放松|睡眠|雨天|阴天|夜晚|夏日|海边)$")
            .expect("纯标题正则字面量")
    })
}

/// `isLowSignalWeatherSong(song)`。
pub fn is_low_signal_weather_song(song: &Value) -> bool {
    let parts: Vec<String> = ["name", "artist", "album"]
        .iter()
        .filter_map(|key| {
            if js_truthy(song) {
                field(song, key).filter(|item| js_truthy(item))
            } else {
                None
            }
        })
        .map(js_string)
        .collect();
    let text = parts.join(" ").to_lowercase();
    if text.is_empty() {
        return true;
    }
    if low_signal_regexes()
        .iter()
        .any(|regex| regex.is_match(&text))
    {
        return true;
    }
    let name = text_or_empty(field(song, "name"));
    let name = js_trim(&name);
    pure_title_regex().is_match(name)
}

/// `scoreWeatherSong(song, mood)`。
pub fn score_weather_song(song: &Value, mood: &Value) -> f64 {
    let source: &Value = if js_truthy(song) { song } else { &Value::Null };
    let text = format!(
        "{} {} {}",
        text_or_empty(field(source, "name")),
        text_or_empty(field(source, "artist")),
        text_or_empty(field(source, "album")),
    )
    .to_lowercase();
    let mut score = 0.0;
    if js_truthy(field(source, "cover").unwrap_or(&Value::Null)) {
        score += 4.0;
    }
    if js_truthy(field(source, "duration").unwrap_or(&Value::Null)) {
        score += 2.0;
    }
    let weather_source = text_or_empty(field(source, "weatherSource"));
    if weather_source == "daily" {
        score += 6.0;
    }
    if weather_source == "private" {
        score += 4.0;
    }
    if any_of(
        &text,
        &[
            "周杰伦",
            "陈奕迅",
            "孙燕姿",
            "五月天",
            "王菲",
            "陶喆",
            "方大同",
            "林宥嘉",
            "蔡健雅",
            "莫文蔚",
            "李健",
            "毛不易",
            "告五人",
            "落日飞车",
            "陈绮贞",
            "朴树",
        ],
    ) {
        score += 10.0;
    }
    let key = text_or_empty(field(mood, "key"));
    if key.contains("rain")
        && any_of(
            &text,
            &[
                "雨",
                "阴",
                "夜",
                "慢",
                "r&b",
                "soul",
                "陈奕迅",
                "林宥嘉",
                "孙燕姿",
            ],
        )
    {
        score += 5.0;
    }
    if key.contains("humid")
        && any_of(
            &text,
            &[
                "夏",
                "海",
                "city",
                "pop",
                "落日",
                "告五人",
                "方大同",
                "陶喆",
            ],
        )
    {
        score += 5.0;
    }
    if key.contains("night")
        && any_of(
            &text,
            &[
                "夜",
                "moon",
                "jazz",
                "soul",
                "r&b",
                "方大同",
                "陶喆",
                "王菲",
            ],
        )
    {
        score += 5.0;
    }
    if key.contains("cloudy") && any_of(&text, &["阴", "民谣", "indie", "陈绮贞", "朴树", "李健"])
    {
        score += 5.0;
    }
    score
}

fn artist_split_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(&format!("[{}]*/[{}]*|、|,|&", ws_inner!(), ws_inner!()))
            .expect("艺人分隔正则字面量")
    })
}

/// `weatherArtistKey(song)`。
pub fn weather_artist_key(song: &Value) -> String {
    let raw = if js_truthy(song) {
        field(song, "artist")
            .filter(|item| js_truthy(item))
            .or_else(|| field(song, "name").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new()))
    } else {
        Value::String(String::new())
    };
    let raw = js_string(&raw);
    let first = artist_split_regex().split(&raw).next().unwrap_or_default();
    let trimmed = js_trim(first).to_lowercase();
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed
    }
}

fn paren_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"[（(][^）)]*[）)]").expect("括号正则字面量"))
}

fn strip_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(concat!("[", ws_inner!(), r#"._\-·'’"“”「」《》:：/\\|]+"#))
            .expect("标点正则字面量")
    })
}

/// `weatherTitleKey(song)`。
pub fn weather_title_key(song: &Value) -> String {
    let name = if js_truthy(song) {
        field(song, "name")
            .filter(|item| js_truthy(item))
            .map(js_string)
            .unwrap_or_default()
    } else {
        String::new()
    };
    let lowered = name.to_lowercase();
    let without_paren = paren_regex().replace_all(&lowered, "");
    let stripped = strip_regex().replace_all(&without_paren, "");
    js_trim(&stripped).to_string()
}

/// `uniqueWeatherTitles(sorted)`：标题归一后去重，保留首个。
pub fn unique_weather_titles(sorted: &Value) -> Vec<Value> {
    let list = sorted.as_array().cloned().unwrap_or_default();
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(list.len());
    for song in list {
        let key = weather_title_key(&song);
        if !key.is_empty() {
            if seen.contains(&key) {
                continue;
            }
            seen.insert(key);
        }
        out.push(song);
    }
    out
}

/// `diversifyWeatherSongs(sorted, artistLimit)`：同艺人超过上限的往后排。
pub fn diversify_weather_songs(sorted: &Value, artist_limit: &Value) -> Vec<Value> {
    let limit = js_number(artist_limit);
    let list = sorted.as_array().cloned().unwrap_or_default();
    let mut primary = Vec::new();
    let mut deferred = Vec::new();
    let mut counts: HashMap<String, f64> = HashMap::new();
    for song in list {
        let key = weather_artist_key(&song);
        let count = counts.get(&key).copied().unwrap_or(0.0);
        if count < limit {
            primary.push(song);
            counts.insert(key, count + 1.0);
        } else {
            deferred.push(song);
        }
    }
    if primary.len() >= 8 {
        return primary;
    }
    let want = 8 - primary.len();
    primary.extend(deferred.into_iter().take(want));
    primary
}

/// `orderWeatherSongs(songs, mood)`：去重 → 过滤 → 打分排序 → 标题去重 → 艺人打散。
pub fn order_weather_songs(songs: &Value, mood: &Value) -> Vec<Value> {
    let mut scored: Vec<(f64, Value)> = unique_songs_by_key(songs)
        .into_iter()
        .filter(|song| {
            js_truthy(field(song, "name").unwrap_or(&Value::Null))
                && js_truthy(field(song, "id").unwrap_or(&Value::Null))
                && !is_low_signal_weather_song(song)
        })
        .map(|song| (score_weather_song(&song, mood), song))
        .collect();
    // `Array.prototype.sort` 稳定：同分保持收集顺序。
    scored.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let sorted = Value::Array(scored.into_iter().map(|(_, song)| song).collect());
    let deduped = unique_weather_titles(&sorted);
    diversify_weather_songs(&Value::Array(deduped), &Value::from(2))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn label_covers_unknown_codes() {
        assert_eq!(open_meteo_weather_label(&json!(0)), "晴");
        assert_eq!(open_meteo_weather_label(&json!("61")), "雨");
        assert_eq!(open_meteo_weather_label(&json!(4)), "天气");
        assert_eq!(open_meteo_weather_label(&json!(null)), "晴");
    }

    #[test]
    fn mood_night_renames_second_title_only() {
        let value = build_weather_mood(
            &json!({ "weatherCode": 61, "temperature": 12, "isDay": 1 }),
            21,
        );
        assert_eq!(value["key"], json!("rain-night"));
        assert_eq!(value["title"], json!("雨天夜听"));
        assert_eq!(value["energy"], json!(0.38));
    }
}

#[cfg(test)]
mod extra_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn night_keywords_dedup_and_truncate() {
        let value = build_weather_mood(&json!({ "weatherCode": 0, "isDay": 1 }), 22);
        let keywords = value["keywords"].as_array().expect("关键词是数组");
        assert_eq!(keywords.len(), 7);
        assert_eq!(keywords[5], json!("轻快 华语"));
    }

    #[test]
    fn order_keeps_collection_order_for_equal_scores() {
        let songs = json!([
            { "id": 1, "name": "a", "artist": "A" },
            { "id": 2, "name": "b", "artist": "B" },
            { "id": 3, "name": "c", "artist": "C" },
        ]);
        let ordered = order_weather_songs(&songs, &json!({ "key": "clear" }));
        assert_eq!(ordered[0]["id"], json!(1));
        assert_eq!(ordered[2]["id"], json!(3));
    }

    #[test]
    fn seed_queries_group_by_key() {
        assert_eq!(
            weather_radio_seed_queries(&json!({ "key": "storm-night" }))[0],
            json!("陈奕迅 阴天快乐")
        );
        assert_eq!(
            weather_radio_seed_queries(&json!({ "key": "clear-night" }))[0],
            json!("方大同 特别的人")
        );
    }
}
