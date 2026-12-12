//! `cuefield/adapter-mineradio.js` 的 Rust 复刻：把 Mineradio 的原始节拍图规整成
//! 规划器内部使用的 `track` + `analysis` 结构。
//!
//! | JS | Rust |
//! |---|---|
//! | `MINERADIO_BEAT_COMBOS` | [`MINERADIO_BEAT_COMBOS`] |
//! | `normalizeBeatEvent` | 私有 `normalize_beat_event` |
//! | `beatGridQuality` | 私有 `beat_grid_quality` |
//! | `normalizeWindows` | 私有 `normalize_windows` |
//! | `normalizeMineradioBeatMap` | [`normalize_mineradio_beat_map`] / [`normalize_mineradio_beat_map_with_extra`] |
//!
//! 三处容易抄错的语义：
//! - `Math.max(0, Math.round(Number(x)))` 之后 JS 用**位运算**取 flags，位运算是 ToInt32；
//!   这里同样先 `trunc` 再模 2^32，避免大数在 `as i32` 上悄悄饱和。
//! - `rawBeats = map.cameraBeats || map.beats || map.kicks`：**空数组在 JS 里是 truthy**，
//!   所以 `cameraBeats: []` 会直接胜出，不会回退到 `beats`。
//! - 对象分支的 `primary: raw && raw.primary !== false` 在 `raw` 为假值时返回 `raw` 本身
//!   （可能是 `null` / `0` / `''` / `false`），`raw` 为 `undefined` 时整个键在
//!   `JSON.stringify` 里消失——所以这里用「缺键」而不是 `null` 表达。
//!
//! 已知与 JS 的差异：`map.beats` / `map.cameraBeats` 等不是数组时 JS 会抛
//! `TypeError: rawBeats.map is not a function`；Rust 侧按空数组处理（真实链路的数据
//! 一定来自 JSON，录制器也只喂合法数组，回放不受影响）。

use super::cue_profile::to_number_opt;
use super::js_value::{and_prop, max};
use crate::js::{js_round, js_string, js_truthy, json_number};
use serde_json::{json, Map, Value};

/// `MINERADIO_BEAT_COMBOS`：数组事件 `raw[7]` 是这张表的索引。
pub const MINERADIO_BEAT_COMBOS: [&str; 6] = ["", "downbeat", "push", "drop", "rebound", "accent"];

/// `clamp01(value)`：`Math.max(0, Math.min(1, toNumber(value, 0)))`。
fn clamp01(value: Option<&Value>) -> f64 {
    // `to_number_opt` 已经把非有限值折成 fallback，所以这里直接 clamp 与 `Math.max/min` 等价。
    to_number_opt(value, 0.0).clamp(0.0, 1.0)
}

/// `Math.max(0, value)`；`value` 已在 `toNumber` 里折成有限值。
fn max_zero(value: f64) -> f64 {
    value.max(0.0)
}

/// `Math.max(left, right)`：任一为 `NaN` 就给 `NaN`。
fn math_max(left: f64, right: f64) -> f64 {
    max(left, right)
}

/// `median(values)`：过滤非有限值、升序、空集给 0。
fn median(values: &[f64]) -> f64 {
    let mut list: Vec<f64> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if list.is_empty() {
        return 0.0;
    }
    list.sort_by(|left, right| left.total_cmp(right));
    let middle = list.len() / 2;
    if list.len() % 2 == 1 {
        list[middle]
    } else {
        (list[middle - 1] + list[middle]) / 2.0
    }
}

/// JS `ToInt32`（位运算两侧的隐式转换）。
fn to_int32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let modulo = value.trunc().rem_euclid(4_294_967_296.0);
    modulo as u32 as i32
}

/// `raw && raw[key]`：`raw` 缺省按 `undefined` 处理。
fn prop<'a>(raw: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    match raw {
        Some(raw) => and_prop(raw, key),
        None => None,
    }
}

fn truthy_or(value: Option<&Value>) -> bool {
    match value {
        Some(value) => js_truthy(value),
        None => false,
    }
}

/// `raw && raw[key]` 的布尔投影（`!!(...)`）。
fn prop_truthy(raw: Option<&Value>, key: &str) -> bool {
    truthy_or(prop(raw, key))
}

/// `String(raw && raw.combo || '')`。
fn combo_of(raw: Option<&Value>) -> String {
    let source = prop(raw, "combo");
    match source {
        Some(source) if js_truthy(source) => js_string(source),
        _ => String::new(),
    }
}

/// `raw && raw.primary !== false`：返回「要写进 JSON 的值」，`None` 表示 `undefined`（丢键）。
fn not_false_prop(raw: Option<&Value>, key: &str) -> Option<Value> {
    match raw {
        Some(raw) if js_truthy(raw) => Some(Value::Bool(!matches!(
            raw.get(key),
            Some(Value::Bool(false))
        ))),
        Some(raw) => Some(raw.clone()),
        None => None,
    }
}

/// `normalizeBeatEvent(raw, index, gridStep)`。
fn normalize_beat_event(raw: Option<&Value>, index: usize, grid_step: f64) -> Value {
    if let Some(array) = raw.and_then(Value::as_array) {
        let at = |position: usize| array.get(position);
        let time = to_number_opt(at(0), 0.0);
        let flags = to_int32(math_max(0.0, js_round(to_number_opt(at(8), 0.0))));
        let combo_index = math_max(0.0, js_round(to_number_opt(at(7), 0.0)));
        let combo = MINERADIO_BEAT_COMBOS
            .get(combo_index as usize)
            .copied()
            .unwrap_or("");
        return json!({
            "time": json_number(time),
            "index": index,
            "strength": json_number(to_number_opt(at(1), 0.5)),
            "confidence": json_number(to_number_opt(at(2), 0.5)),
            "impact": json_number(to_number_opt(at(3), to_number_opt(at(1), 0.25))),
            "low": json_number(to_number_opt(at(4), to_number_opt(at(9), 0.0))),
            "body": json_number(to_number_opt(at(5), 0.0)),
            "snap": json_number(to_number_opt(at(6), to_number_opt(at(10), 0.0))),
            "combo": combo,
            "downbeat": combo == "downbeat",
            "primary": (flags & 1) != 0,
            "camera": (flags & 2) != 0,
            "pulse": (flags & 4) != 0,
            "dj": (flags & 8) != 0,
            "grid": (flags & 16) != 0,
            "kickOnly": (flags & 32) != 0,
            "mass": json_number(to_number_opt(at(9), 0.0)),
            "sharpness": json_number(to_number_opt(at(10), 0.0)),
            "step": json_number(to_number_opt(at(11), grid_step)),
        });
    }

    // 非数组分支：`const time = typeof raw === 'number' ? raw : toNumber(raw && raw.time, 0);`
    let time = match raw {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        source => to_number_opt(prop(source, "time"), 0.0),
    };
    let combo = combo_of(raw);
    let mut object = Map::new();
    object.insert("time".to_string(), json_number(time));
    object.insert("index".to_string(), json!(index));
    object.insert(
        "strength".to_string(),
        json_number(to_number_opt(prop(raw, "strength"), 0.5)),
    );
    object.insert(
        "confidence".to_string(),
        json_number(to_number_opt(prop(raw, "confidence"), 0.5)),
    );
    object.insert(
        "impact".to_string(),
        json_number(to_number_opt(prop(raw, "impact"), 0.25)),
    );
    object.insert(
        "low".to_string(),
        json_number(to_number_opt(prop(raw, "low"), 0.0)),
    );
    object.insert(
        "body".to_string(),
        json_number(to_number_opt(prop(raw, "body"), 0.0)),
    );
    object.insert(
        "snap".to_string(),
        json_number(to_number_opt(prop(raw, "snap"), 0.0)),
    );
    object.insert("combo".to_string(), Value::String(combo.clone()));
    object.insert(
        "downbeat".to_string(),
        Value::Bool(prop_truthy(raw, "downbeat") || combo == "downbeat"),
    );
    object.insert(
        "phrase".to_string(),
        Value::Bool(prop_truthy(raw, "phrase")),
    );
    for key in ["primary", "camera", "pulse"] {
        if let Some(value) = not_false_prop(raw, key) {
            object.insert(key.to_string(), value);
        }
    }
    object.insert("dj".to_string(), Value::Bool(prop_truthy(raw, "dj")));
    object.insert("grid".to_string(), Value::Bool(prop_truthy(raw, "grid")));
    object.insert(
        "kickOnly".to_string(),
        Value::Bool(prop_truthy(raw, "kickOnly")),
    );
    object.insert(
        "mass".to_string(),
        json_number(to_number_opt(prop(raw, "mass"), 0.0)),
    );
    object.insert(
        "sharpness".to_string(),
        json_number(to_number_opt(prop(raw, "sharpness"), 0.0)),
    );
    object.insert(
        "step".to_string(),
        json_number(to_number_opt(prop(raw, "step"), grid_step)),
    );
    Value::Object(object)
}

/// `beat.time` 的有限性判断（对应 `Number.isFinite(beat.time)`）。
fn beat_time(beat: &Value) -> Option<f64> {
    beat.get("time")
        .and_then(Value::as_f64)
        .filter(|time| time.is_finite())
}

struct GridQuality {
    step: f64,
    tempo_stability: f64,
    beat_confidence: f64,
    downbeat_stability: f64,
    data_confidence: f64,
}

/// `beatGridQuality(beats, gridStep, downbeats, map)`。
fn beat_grid_quality(
    beats: &[Value],
    grid_step: f64,
    downbeats: &[Value],
    map: &Value,
) -> GridQuality {
    let mut intervals: Vec<f64> = Vec::new();
    for pair in beats.windows(2) {
        let (Some(previous), Some(current)) = (beat_time(&pair[0]), beat_time(&pair[1])) else {
            continue;
        };
        let delta = current - previous;
        if delta > 0.18 && delta < 1.8 {
            intervals.push(delta);
        }
    }
    let step = if grid_step > 0.0 {
        grid_step
    } else {
        median(&intervals)
    };
    let deviations: Vec<f64> = intervals.iter().map(|value| (value - step).abs()).collect();
    let relative_mad = if step > 0.0 {
        median(&deviations) / step
    } else {
        1.0
    };
    let tempo_stability = clamp01(Some(&json_number(1.0 - relative_mad / 0.12)));
    let beat_confidence = clamp01(Some(&json_number(if beats.is_empty() {
        0.0
    } else {
        let sum: f64 = beats
            .iter()
            .map(|beat| clamp01(beat.get("confidence")))
            .sum();
        sum / beats.len() as f64
    })));

    let mut downbeat_intervals: Vec<f64> = Vec::new();
    for pair in downbeats.windows(2) {
        let (Some(previous), Some(current)) = (beat_time(&pair[0]), beat_time(&pair[1])) else {
            continue;
        };
        let delta = current - previous;
        if delta > 0.0 {
            downbeat_intervals.push(delta);
        }
    }
    let expected_bar = if step > 0.0 { step * 4.0 } else { 0.0 };
    let downbeat_error = if expected_bar != 0.0 && !downbeat_intervals.is_empty() {
        let errors: Vec<f64> = downbeat_intervals
            .iter()
            .map(|value| (value - expected_bar).abs() / expected_bar)
            .collect();
        median(&errors)
    } else {
        1.0
    };
    let downbeat_stability = clamp01(Some(&json_number(1.0 - downbeat_error / 0.18)));
    let enough_beats = clamp01(Some(&json_number(beats.len() as f64 / 48.0)));
    let range_valid = if (0.3..=1.0).contains(&step) {
        1.0
    } else {
        0.0
    };
    let partial_penalty = if js_truthy(map) && truthy_or(map.get("partial")) {
        0.72
    } else {
        1.0
    };
    let data_confidence = clamp01(Some(&json_number(
        (tempo_stability * 0.36
            + beat_confidence * 0.22
            + downbeat_stability * 0.24
            + enough_beats * 0.18)
            * range_valid
            * partial_penalty,
    )));

    GridQuality {
        step,
        tempo_stability,
        beat_confidence,
        downbeat_stability,
        data_confidence,
    }
}

/// `normalizeWindows(windows)`。
fn normalize_windows(windows: Option<&Value>) -> Value {
    let Some(windows) = windows.and_then(Value::as_array) else {
        return Value::Array(Vec::new());
    };
    let mut normalized: Vec<(f64, f64)> = windows
        .iter()
        .map(|window| {
            let start = max_zero(to_number_opt(prop(Some(window), "start"), 0.0));
            let end = max_zero(to_number_opt(prop(Some(window), "end"), 0.0));
            (start, end)
        })
        .filter(|(start, end)| end > start)
        .collect();
    normalized.sort_by(|left, right| left.0.total_cmp(&right.0));
    Value::Array(
        normalized
            .into_iter()
            .map(|(start, end)| json!({"start": json_number(start), "end": json_number(end)}))
            .collect(),
    )
}

/// `(map && (map.a || map.b || map.c)) || []`。
fn beat_source(map: &Value, keys: &[&str]) -> Vec<Value> {
    let mut chosen: Option<Value> = None;
    if js_truthy(map) {
        for key in keys {
            if let Some(value) = map.get(key) {
                if js_truthy(value) {
                    chosen = Some(value.clone());
                    break;
                }
            }
        }
    }
    match chosen {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

/// `normalizeMineradioBeatMap(track, map)`（`extra` 为空对象）。
pub fn normalize_mineradio_beat_map(track: &Value, map: &Value) -> Value {
    normalize_mineradio_beat_map_with_extra(track, map, &Value::Null)
}

/// `normalizeMineradioBeatMap(track, map, extra = {})`。
pub fn normalize_mineradio_beat_map_with_extra(track: &Value, map: &Value, extra: &Value) -> Value {
    let grid_step = to_number_opt(and_prop(map, "gridStep"), 0.0);

    let mut beats: Vec<Value> = beat_source(map, &["cameraBeats", "beats", "kicks"])
        .iter()
        .enumerate()
        .map(|(index, beat)| normalize_beat_event(Some(beat), index, grid_step))
        .filter(|beat| beat_time(beat).is_some())
        .collect();
    beats.sort_by(|left, right| {
        beat_time(left)
            .unwrap_or(0.0)
            .total_cmp(&beat_time(right).unwrap_or(0.0))
    });

    let mut grid_beats: Vec<Value> =
        beat_source(map, &["pulseBeats", "beats", "cameraBeats", "kicks"])
            .iter()
            .enumerate()
            .map(|(index, beat)| normalize_beat_event(Some(beat), index, grid_step))
            .filter(|beat| beat_time(beat).is_some())
            .collect();
    grid_beats.sort_by(|left, right| {
        beat_time(left)
            .unwrap_or(0.0)
            .total_cmp(&beat_time(right).unwrap_or(0.0))
    });

    let last_beat_time = beats.last().and_then(beat_time).unwrap_or(0.0);
    let map_duration = to_number_opt(and_prop(map, "duration"), last_beat_time);
    let duration = to_number_opt(and_prop(track, "duration"), map_duration);

    let has_explicit_meter = beats.iter().any(|beat| {
        beat_truthy(beat, "downbeat")
            || beat_truthy(beat, "phrase")
            || beat_combo(beat) == "downbeat"
    });
    let downbeats: Vec<Value> = beats
        .iter()
        .enumerate()
        .filter(|(index, beat)| {
            if beat_truthy(beat, "downbeat")
                || beat_truthy(beat, "phrase")
                || beat_combo(beat) == "downbeat"
            {
                return true;
            }
            !has_explicit_meter && grid_step > 0.0 && index.is_multiple_of(4)
        })
        .map(|(_, beat)| beat.clone())
        .collect();

    let grid_has_explicit_meter = grid_beats.iter().any(|beat| {
        beat_truthy(beat, "downbeat")
            || beat_truthy(beat, "phrase")
            || beat_combo(beat) == "downbeat"
    });
    let grid_downbeats: Vec<Value> = grid_beats
        .iter()
        .enumerate()
        .filter(|(index, beat)| {
            if beat_truthy(beat, "downbeat")
                || beat_truthy(beat, "phrase")
                || beat_combo(beat) == "downbeat"
            {
                return true;
            }
            !grid_has_explicit_meter && grid_step > 0.0 && index.is_multiple_of(4)
        })
        .map(|(_, beat)| beat.clone())
        .collect();

    let quality = beat_grid_quality(&beats, grid_step, &downbeats, map);

    let phrase_boundaries: Vec<Value> = downbeats
        .iter()
        .map(|beat| {
            json!({
                "time": json_number(beat_time(beat).unwrap_or(0.0)),
                "confidence": json_number(math_max(
                    beat_f64(beat, "confidence"),
                    beat_f64(beat, "strength"),
                )),
            })
        })
        .collect();

    let energy_curve: Vec<Value> = beats
        .iter()
        .map(|beat| {
            let impact = beat_f64(beat, "impact");
            let strength = beat_f64(beat, "strength");
            let raw = if impact != 0.0 {
                impact
            } else if strength != 0.0 {
                strength
            } else {
                0.0
            };
            json!({
                "time": json_number(beat_time(beat).unwrap_or(0.0)),
                "value": json_number(raw.clamp(0.0, 1.0)),
            })
        })
        .collect();

    let low_band = band(&beats, "low");
    let body_band = band(&beats, "body");
    let snap_band = band(&beats, "snap");

    let has_key_data = truthy_or(and_prop(extra, "camelot")) || truthy_or(and_prop(extra, "key"));
    let has_vocal_data = extra.get("vocalWindows").is_some_and(Value::is_array);

    let step_for_output = if quality.step != 0.0 {
        quality.step
    } else {
        grid_step
    };
    let bpm = if step_for_output > 0.0 {
        60.0 / step_for_output
    } else {
        0.0
    };

    let track_object = json!({
        "id": first_truthy_or_empty(and_prop(track, "id")),
        "title": title_of_track(track),
        "artist": first_truthy_or_empty(and_prop(track, "artist")),
        "duration": json_number(duration),
    });

    let mut analysis = Map::new();
    analysis.insert("source".to_string(), json!("mineradio"));
    analysis.insert("beats".to_string(), Value::Array(beats));
    analysis.insert("downbeats".to_string(), Value::Array(downbeats));
    analysis.insert("gridBeats".to_string(), Value::Array(grid_beats));
    analysis.insert("gridDownbeats".to_string(), Value::Array(grid_downbeats));
    analysis.insert(
        "phraseBoundaries".to_string(),
        Value::Array(phrase_boundaries),
    );
    analysis.insert("energyCurve".to_string(), Value::Array(energy_curve));
    analysis.insert("lowBand".to_string(), Value::Array(low_band));
    analysis.insert("bodyBand".to_string(), Value::Array(body_band));
    analysis.insert("snapBand".to_string(), Value::Array(snap_band));
    analysis.insert("sections".to_string(), Value::Array(Vec::new()));
    analysis.insert("gridStep".to_string(), json_number(step_for_output));
    analysis.insert("bpm".to_string(), json_number(bpm));
    analysis.insert(
        "camelot".to_string(),
        first_truthy_or_empty(and_prop(extra, "camelot")),
    );
    analysis.insert(
        "key".to_string(),
        first_truthy_or_empty(and_prop(extra, "key")),
    );
    analysis.insert(
        "vocalWindows".to_string(),
        normalize_windows(extra.get("vocalWindows")),
    );
    analysis.insert("hasKeyData".to_string(), Value::Bool(has_key_data));
    analysis.insert("hasVocalData".to_string(), Value::Bool(has_vocal_data));
    analysis.insert(
        "tempoStability".to_string(),
        json_number(quality.tempo_stability),
    );
    analysis.insert(
        "beatConfidence".to_string(),
        json_number(quality.beat_confidence),
    );
    analysis.insert(
        "downbeatStability".to_string(),
        json_number(quality.downbeat_stability),
    );
    analysis.insert(
        "dataConfidence".to_string(),
        json_number(quality.data_confidence),
    );
    analysis.insert(
        "musicalProfile".to_string(),
        first_truthy_or_null([
            and_prop(map, "musicalProfile"),
            and_prop(extra, "musicalProfile"),
        ]),
    );
    analysis.insert(
        "audioMetrics".to_string(),
        first_truthy_or_null([
            and_prop(map, "audioMetrics"),
            and_prop(extra, "audioMetrics"),
        ]),
    );

    json!({
        "track": track_object,
        "analysis": Value::Object(analysis),
    })
}

fn beat_truthy(beat: &Value, key: &str) -> bool {
    truthy_or(beat.get(key))
}

fn beat_combo(beat: &Value) -> &str {
    beat.get("combo").and_then(Value::as_str).unwrap_or("")
}

fn beat_f64(beat: &Value, key: &str) -> f64 {
    beat.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn band(beats: &[Value], key: &str) -> Vec<Value> {
    beats
        .iter()
        .map(|beat| {
            json!({
                "time": json_number(beat_time(beat).unwrap_or(0.0)),
                "value": json_number(beat_f64(beat, key)),
            })
        })
        .collect()
}

/// `value || ''`：真值原样返回，假值返回空串。
fn first_truthy_or_empty(value: Option<&Value>) -> Value {
    match value {
        Some(value) if js_truthy(value) => value.clone(),
        _ => Value::String(String::new()),
    }
}

/// `a || b || null`。
fn first_truthy_or_null<const N: usize>(values: [Option<&Value>; N]) -> Value {
    for value in values.into_iter().flatten() {
        if js_truthy(value) {
            return value.clone();
        }
    }
    Value::Null
}

/// `track && (track.title || track.name) || ''`。
fn title_of_track(track: &Value) -> Value {
    if !js_truthy(track) {
        return Value::String(String::new());
    }
    if let Some(title) = track.get("title") {
        if js_truthy(title) {
            return title.clone();
        }
    }
    first_truthy_or_empty(track.get("name"))
}
