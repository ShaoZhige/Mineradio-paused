//! `cuefield/cue-profile.js` 的 Rust 复刻：把 beatmap 归一化成 cue profile。
//!
//! | JS | Rust |
//! |---|---|
//! | `toNumber` | [`to_number`] / `pub(crate) to_number_opt` |
//! | `round` | `pub(crate) round_cue` / `round_cue_digits` |
//! | `average` | `pub(crate) average` |
//! | `beatEnergy` / `normalizeBeats` / `inferGridStep` | 同名私有函数 |
//! | `isDownbeat` / `beatsInRange` / `buildBars` | 同名私有函数 |
//! | `gridTimingStability` / `buildPhrases` / `buildWindows` | 同名私有函数 |
//! | `bestCandidate` / `buildCuePoints` | 同名私有函数 |
//! | `normalizeAudioMetrics` | 同名私有函数 |
//! | `buildCueProfile` | [`build_cue_profile`] |
//!
//! 三处容易抄错的语义：
//! - `round` 是 `Math.round(toNumber(value) * 10**digits) / 10**digits`，
//!   **没有** `Number.EPSILON`（`planner-contracts.js` / `shadow-diagnostics.js` 才有）。
//! - `map.beats || map.cameraBeats || []` 里空数组是**真值**，`[]` 会压住 `cameraBeats`。
//! - `{...beat, index, time, ...}` 保留 beat 的未知字段（`strength` 还要被
//!   `beatEnergy` 再读一次），所以归一化必须从原对象的拷贝开始做。
//!
//! `structure-map.js` 复用这里的 `round` / `toNumber`，所以它们标成 `pub(crate)`。

use super::js_value::{and_prop, max, min, number_or_nan};
use super::shadow_diagnostics::build_shadow_diagnostics;
use crate::js::{js_number, js_round, js_string, js_truthy, json_number};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;

/// `toNumber(value, fallback = 0)`：`Number.isFinite(Number(value)) ? Number(value) : fallback`。
///
/// `None` 代表属性不存在（`Number(undefined) === NaN`）；**不能**用 `Value::Null`
/// 顶替，因为 `Number(null) === 0` 是有限值。
pub(crate) fn to_number_opt(value: Option<&Value>, fallback: f64) -> f64 {
    let number = number_or_nan(value);
    if number.is_finite() {
        number
    } else {
        fallback
    }
}

/// `toNumber(value)`（fallback 为 0）。
pub fn to_number(value: &Value) -> f64 {
    to_number_opt(Some(value), 0.0)
}

/// `round(value, digits = 3)`：`Math.round(toNumber(value) * 10**digits) / 10**digits`。
pub(crate) fn round_cue(value: f64) -> f64 {
    round_cue_digits(value, 3)
}

/// 带位数的 `round(value, digits)`。`toNumber` 把 `NaN` / `Infinity` 折成 0。
pub(crate) fn round_cue_digits(value: f64, digits: i32) -> f64 {
    let number = if value.is_finite() { value } else { 0.0 };
    let factor = 10f64.powi(digits);
    js_round(number * factor) / factor
}

/// `average(values)`：只统计 `Number.isFinite` 的元素，空集给 0。
pub(crate) fn average(values: &[f64]) -> f64 {
    let mut count = 0usize;
    let mut sum = 0.0f64;
    for value in values {
        if value.is_finite() {
            sum += value;
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        sum / count as f64
    }
}

/// `beatEnergy(beat)`：`impact/strength/body/snap/low` 的最大值（默认 0）。
fn beat_energy(beat: &Value) -> f64 {
    let energy = |key: &str| to_number_opt(and_prop(beat, key), 0.0);
    let mut result = energy("impact");
    result = max(result, energy("strength"));
    result = max(result, energy("body"));
    result = max(result, energy("snap"));
    max(result, energy("low"))
}

/// `normalizeBeats(beats)`：拷贝原字段、补 `index/time/low/body/snap/impact/confidence`，
/// 过滤时间非有限者，按时间稳定升序。
fn normalize_beats(beats: &Value) -> Vec<Value> {
    let Value::Array(items) = beats else {
        return Vec::new();
    };
    let mut normalized: Vec<(f64, Value)> = Vec::with_capacity(items.len());
    for (index, beat) in items.iter().enumerate() {
        let mut entry = Map::new();
        // `{...beat}`：数组/字符串按 JS 展开语义铺下标键，数字/null 拷不到东西。
        crate::js::js_assign_into(&mut entry, beat);
        let time = round_cue(to_number_opt(and_prop(beat, "time"), 0.0));
        entry.insert("index".to_string(), Value::from(index));
        entry.insert("time".to_string(), json_number(time));
        entry.insert(
            "low".to_string(),
            json_number(to_number_opt(and_prop(beat, "low"), 0.0)),
        );
        entry.insert(
            "body".to_string(),
            json_number(to_number_opt(and_prop(beat, "body"), 0.0)),
        );
        entry.insert(
            "snap".to_string(),
            json_number(to_number_opt(and_prop(beat, "snap"), 0.0)),
        );
        let strength_fallback = to_number_opt(and_prop(beat, "strength"), 0.0);
        entry.insert(
            "impact".to_string(),
            json_number(to_number_opt(and_prop(beat, "impact"), strength_fallback)),
        );
        entry.insert(
            "confidence".to_string(),
            json_number(to_number_opt(and_prop(beat, "confidence"), 0.5)),
        );
        if time.is_finite() {
            normalized.push((time, Value::Object(entry)));
        }
    }
    normalized.sort_by(|left, right| left.0.partial_cmp(&right.0).unwrap_or(Ordering::Equal));
    normalized.into_iter().map(|(_, beat)| beat).collect()
}

/// `inferGridStep(map, beats)`：显式正数优先，否则由相邻 beat 间隔均值推导（兜底 0.5）。
fn infer_grid_step(map: &Value, beats: &[Value]) -> f64 {
    let explicit = to_number_opt(map.get("gridStep"), 0.0);
    if explicit > 0.0 {
        return explicit;
    }
    let mut deltas = Vec::new();
    for pair in beats.windows(2) {
        let delta = js_number(&pair[1]["time"]) - js_number(&pair[0]["time"]);
        if delta > 0.0 && delta < 4.0 {
            deltas.push(delta);
        }
    }
    let rounded = round_cue(average(&deltas));
    // JS 的 `x || 0.5`：0 / -0 也走兜底。
    if rounded == 0.0 {
        0.5
    } else {
        rounded
    }
}

/// `isDownbeat(beat, index)`。
fn is_downbeat(beat: &Value, index: usize) -> bool {
    if matches!(beat.get("downbeat"), Some(Value::Bool(true)))
        || matches!(beat.get("phrase"), Some(Value::Bool(true)))
    {
        return true;
    }
    let combo = match beat.get("combo") {
        Some(value) if js_truthy(value) => js_string(value),
        _ => String::new(),
    };
    if combo.to_lowercase() == "downbeat" {
        return true;
    }
    index.is_multiple_of(4)
}

/// `beatsInRange(beats, start, end)`：`time >= start && time < end` 的下标。
fn beats_in_range(beats: &[Value], start: f64, end: f64) -> Vec<usize> {
    beats
        .iter()
        .enumerate()
        .filter(|(_, beat)| {
            let time = js_number(&beat["time"]);
            time >= start && time < end
        })
        .map(|(index, _)| index)
        .collect()
}

/// 归一化后的 downbeat。
#[derive(Clone)]
struct Downbeat {
    time: f64,
    confidence: f64,
    energy: f64,
}

fn downbeat_value(downbeat: &Downbeat) -> Value {
    json!({
        "time": json_number(downbeat.time),
        "confidence": json_number(downbeat.confidence),
        "energy": json_number(downbeat.energy),
    })
}

/// `buildBars(beats, downbeats, gridStep, duration, stableConfidence = 0.75)`。
fn build_bars(
    beats: &[Value],
    downbeats: &[Downbeat],
    grid_step: f64,
    duration: f64,
    stable_confidence: f64,
) -> Vec<Value> {
    let mut bars = Vec::with_capacity(downbeats.len());
    for (index, downbeat) in downbeats.iter().enumerate() {
        let next = downbeats.get(index + 1);
        let start = downbeat.time;
        let end = min(
            duration,
            next.map(|next| next.time)
                .unwrap_or(start + grid_step * 4.0),
        );
        let window_end = if end > start {
            end
        } else {
            start + grid_step * 4.0
        };
        let window = beats_in_range(beats, start, window_end);
        let mut energies = Vec::with_capacity(window.len());
        let mut lows = Vec::with_capacity(window.len());
        let mut bodies = Vec::with_capacity(window.len());
        let mut snaps = Vec::with_capacity(window.len());
        let mut stable = 0usize;
        for &beat_index in &window {
            let beat = &beats[beat_index];
            energies.push(beat_energy(beat));
            lows.push(js_number(&beat["low"]));
            bodies.push(js_number(&beat["body"]));
            snaps.push(js_number(&beat["snap"]));
            if js_number(&beat["confidence"]) >= stable_confidence {
                stable += 1;
            }
        }
        let beat_stability = if window.is_empty() {
            0.0
        } else {
            stable as f64 / window.len() as f64
        };
        bars.push(json!({
            "index": index,
            "start": json_number(round_cue(start)),
            "end": json_number(round_cue(window_end)),
            "energy": json_number(round_cue(average(&energies))),
            "lowDensity": json_number(round_cue(average(&lows))),
            "bodyDensity": json_number(round_cue(average(&bodies))),
            "snapDensity": json_number(round_cue(average(&snaps))),
            "beatStability": json_number(round_cue(beat_stability)),
        }));
    }
    bars
}

/// `gridTimingStability(beats, gridStep)`。
fn grid_timing_stability(beats: &[Value], grid_step: f64) -> f64 {
    if grid_step <= 0.0 || beats.len() < 2 {
        return 0.0;
    }
    let mut stable = 0usize;
    for pair in beats.windows(2) {
        let delta_in_beats =
            (js_number(&pair[1]["time"]) - js_number(&pair[0]["time"])) / grid_step;
        let nearest_multiple = js_round(delta_in_beats);
        if nearest_multiple >= 1.0 && (delta_in_beats - nearest_multiple).abs() <= 0.18 {
            stable += 1;
        }
    }
    round_cue(stable as f64 / (beats.len() - 1) as f64)
}

/// `buildPhrases(bars, duration)`：每 8 小节一句。
fn build_phrases(bars: &[Value], duration: f64) -> Vec<Value> {
    let mut phrases = Vec::new();
    let mut index = 0usize;
    while index < bars.len() {
        let start = &bars[index];
        if !js_truthy(start) {
            index += 8;
            continue;
        }
        let end_index = (index + 8).min(bars.len()) - 1;
        let end = &bars[end_index];
        let end_truthy = js_truthy(end);
        let energies: Vec<f64> = bars[index..(index + 8).min(bars.len())]
            .iter()
            .map(|bar| js_number(&bar["energy"]))
            .collect();
        let mut phrase = Map::new();
        phrase.insert("index".to_string(), json_number(phrases.len() as f64));
        if let Some(value) = start.get("start") {
            phrase.insert("start".to_string(), value.clone());
        }
        // `end ? end.end : duration`：`end` 假值时用 duration；`end.end` 是
        // undefined 时 JSON.stringify 会省略该键，所以只在取到值时插入。
        let end_value = if end_truthy {
            end.get("end").cloned()
        } else {
            Some(json_number(duration))
        };
        if let Some(value) = end_value {
            phrase.insert("end".to_string(), value);
        }
        let bars_count = if end_truthy {
            js_number(&end["index"]) - js_number(&start["index"]) + 1.0
        } else {
            1.0
        };
        phrase.insert("bars".to_string(), json_number(bars_count));
        phrase.insert(
            "energy".to_string(),
            json_number(round_cue(average(&energies))),
        );
        phrases.push(Value::Object(phrase));
        index += 8;
    }
    phrases
}

/// `buildWindows(beats, duration, size = 8)`。
fn build_windows(beats: &[Value], duration: f64) -> Value {
    let mut energy = Vec::new();
    let mut bass = Vec::new();
    let mut vocal = Vec::new();
    let mut start = 0.0f64;
    while start < duration {
        let end = min(duration, start + 8.0);
        let window = beats_in_range(beats, start, end);
        let energies: Vec<f64> = window.iter().map(|&i| beat_energy(&beats[i])).collect();
        let lows: Vec<f64> = window
            .iter()
            .map(|&i| js_number(&beats[i]["low"]))
            .collect();
        energy.push(json!({
            "start": json_number(round_cue(start)),
            "end": json_number(round_cue(end)),
            "value": json_number(round_cue(average(&energies))),
        }));
        bass.push(json!({
            "start": json_number(round_cue(start)),
            "end": json_number(round_cue(end)),
            "value": json_number(round_cue(average(&lows))),
        }));
        vocal.push(json!({
            "start": json_number(round_cue(start)),
            "end": json_number(round_cue(end)),
            "value": 0,
        }));
        start += 8.0;
    }
    json!({ "energy": energy, "bass": bass, "vocal": vocal })
}

fn is_string_field(value: &Value, key: &str, expected: &str) -> bool {
    matches!(value.get(key), Some(Value::String(text)) if text == expected)
}

/// `bestCandidate(candidates, predicate, fallback = null)`。
fn best_candidate(candidates: &Value, predicate: impl Fn(&Value) -> bool) -> Option<Value> {
    let Value::Array(items) = candidates else {
        return None;
    };
    let mut filtered: Vec<&Value> = items
        .iter()
        .filter(|candidate| {
            js_truthy(candidate)
                && candidate
                    .get("time")
                    .map(|time| js_number(time).is_finite())
                    .unwrap_or(false)
                && predicate(candidate)
        })
        .collect();
    filtered.sort_by(|left, right| {
        // `toNumber(b.confidence) - toNumber(a.confidence) || toNumber(a.time) - toNumber(b.time)`
        let left_confidence = to_number_opt(left.get("confidence"), 0.0);
        let right_confidence = to_number_opt(right.get("confidence"), 0.0);
        let ordering = right_confidence
            .partial_cmp(&left_confidence)
            .unwrap_or(Ordering::Equal);
        if ordering != Ordering::Equal {
            return ordering;
        }
        to_number_opt(left.get("time"), 0.0)
            .partial_cmp(&to_number_opt(right.get("time"), 0.0))
            .unwrap_or(Ordering::Equal)
    });
    filtered.first().map(|candidate| (*candidate).clone())
}

fn candidate_number(candidate: &Value, key: &str) -> f64 {
    to_number_opt(candidate.get(key), 0.0)
}

/// `buildCuePoints(candidates, downbeats, bars, duration)`。
fn build_cue_points(
    candidates: &Value,
    downbeats: &[Downbeat],
    bars: &[Value],
    duration: f64,
) -> Value {
    let intro = best_candidate(candidates, |candidate| {
        is_string_field(candidate, "role", "entry")
            && (is_string_field(candidate, "type", "intro")
                || js_number(candidate.get("time").unwrap_or(&Value::Null)) <= 24.0)
    })
    .or_else(|| {
        best_candidate(candidates, |candidate| {
            is_string_field(candidate, "role", "entry")
        })
    });
    let outro = best_candidate(candidates, |candidate| {
        is_string_field(candidate, "role", "exit")
            && (is_string_field(candidate, "type", "outro")
                || is_string_field(candidate, "type", "release"))
    })
    .or_else(|| {
        best_candidate(candidates, |candidate| {
            is_string_field(candidate, "role", "exit")
        })
    });

    let average_energy = average(
        &bars
            .iter()
            .map(|bar| js_number(&bar["energy"]))
            .collect::<Vec<_>>(),
    );
    let first_strong = bars
        .iter()
        .find(|bar| js_number(&bar["energy"]) >= average_energy * 0.95)
        .or_else(|| bars.first());

    let mut exits: Vec<&Value> = match candidates {
        Value::Array(items) => items
            .iter()
            .filter(|candidate| js_truthy(candidate) && is_string_field(candidate, "role", "exit"))
            .collect(),
        _ => Vec::new(),
    };
    exits.sort_by(|left, right| {
        candidate_number(right, "time")
            .partial_cmp(&candidate_number(left, "time"))
            .unwrap_or(Ordering::Equal)
    });
    let last_exit = exits.first().copied();

    let intro_start = match &intro {
        Some(candidate) => candidate_number(candidate, "time"),
        None => downbeats
            .first()
            .map(|downbeat| downbeat.time)
            .unwrap_or(0.0),
    };
    let intro_end = match first_strong {
        Some(bar) => max(
            js_number(&bar["start"]),
            intro
                .as_ref()
                .map(|candidate| candidate_number(candidate, "time"))
                .unwrap_or(0.0),
        ),
        None => min(16.0, duration),
    };
    let first_strong_downbeat = match first_strong {
        Some(bar) => js_number(&bar["start"]),
        None => downbeats
            .first()
            .map(|downbeat| downbeat.time)
            .unwrap_or(0.0),
    };
    let outro_start = match &outro {
        Some(candidate) => candidate_number(candidate, "time"),
        None => max(0.0, duration - 16.0),
    };
    let last_safe_phrase_end = match last_exit {
        Some(candidate) => candidate_number(candidate, "time"),
        None => max(0.0, duration - 8.0),
    };

    json!({
        "introStart": json_number(round_cue(intro_start)),
        "introEnd": json_number(round_cue(intro_end)),
        "firstStrongDownbeat": json_number(round_cue(first_strong_downbeat)),
        "outroStart": json_number(round_cue(outro_start)),
        "outroEnd": json_number(round_cue(duration)),
        "lastSafePhraseEnd": json_number(round_cue(last_safe_phrase_end)),
    })
}

/// `(profile && profile[key]) && profile[key].field` 风格的链式取值：
/// `base` 为 `None` 代表上一层属性不存在（`undefined`），整条链就是 `undefined`。
fn chain_prop<'a>(base: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    match base {
        None => None,
        Some(value) => and_prop(value, key),
    }
}

/// `normalizeAudioMetrics(value)`：越界（`< -80` 或 `> 6`）或不可测 → `null`。
fn normalize_audio_metrics(value: Option<&Value>) -> Value {
    let metric = |input: Option<&Value>| -> Value {
        let number = to_number_opt(input, f64::NAN);
        if number.is_finite() && (-80.0..=6.0).contains(&number) {
            json_number(round_cue(number))
        } else {
            Value::Null
        }
    };
    json!({
        "shortTermLufs": metric(chain_prop(value, "shortTermLufs")),
        "truePeakDbtp": metric(chain_prop(value, "truePeakDbtp")),
    })
}

fn or_object(value: Option<&Value>) -> Value {
    match value {
        Some(value) if js_truthy(value) => value.clone(),
        _ => json!({}),
    }
}

/// `Array.prototype.length` 的真值判断：数组/字符串看 `length`，
/// 普通对象读自己的 `length` 属性（JS 里 `{length: 0}` 是假值）。
fn length_truthy(value: &Value) -> bool {
    match value {
        Value::Array(items) => !items.is_empty(),
        Value::String(text) => !text.is_empty(),
        Value::Object(map) => map.get("length").map(js_truthy).unwrap_or(false),
        _ => false,
    }
}

/// `buildCueProfile(input = {})`：返回与 JS 完全同构的 JSON。
pub fn build_cue_profile(input: &Value) -> Value {
    let map = or_object(input.get("map"));
    let track = or_object(input.get("track"));

    let beats_source = match map.get("beats") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => match map.get("cameraBeats") {
            Some(value) if js_truthy(value) => value.clone(),
            _ => json!([]),
        },
    };
    let beats = normalize_beats(&beats_source);
    let grid_step = infer_grid_step(&map, &beats);
    let last_beat_term = beats
        .last()
        .map(|beat| js_number(&beat["time"]) + grid_step)
        .unwrap_or(0.0);
    let duration = round_cue(max(
        max(
            to_number_opt(track.get("duration"), 0.0),
            to_number_opt(map.get("duration"), 0.0),
        ),
        last_beat_term,
    ));

    let downbeats: Vec<Downbeat> = beats
        .iter()
        .enumerate()
        .filter(|(index, beat)| is_downbeat(beat, *index))
        .map(|(_, beat)| Downbeat {
            time: js_number(&beat["time"]),
            confidence: js_number(&beat["confidence"]),
            energy: round_cue(beat_energy(beat)),
        })
        .collect();
    let bars = build_bars(&beats, &downbeats, grid_step, duration, 0.75);

    let grid_beats = match map.get("gridBeats") {
        Some(value) if js_truthy(value) && length_truthy(value) => normalize_beats(value),
        _ => beats.clone(),
    };
    let grid_downbeats: Vec<Downbeat> = grid_beats
        .iter()
        .enumerate()
        .filter(|(index, beat)| is_downbeat(beat, *index))
        .map(|(_, beat)| Downbeat {
            time: js_number(&beat["time"]),
            confidence: js_number(&beat["confidence"]),
            energy: round_cue(beat_energy(beat)),
        })
        .collect();
    let grid_bars = build_bars(&grid_beats, &grid_downbeats, grid_step, duration, 0.7);

    let candidates_input = input.get("candidates").cloned().unwrap_or(Value::Null);
    let candidates_output = match &candidates_input {
        Value::Array(items) => Value::Array(items.clone()),
        _ => json!([]),
    };

    let grid_quality = json!({
        "downbeatCount": grid_downbeats.len(),
        "downbeatConfidence": json_number(round_cue(average(
            &grid_downbeats.iter().map(|beat| beat.confidence).collect::<Vec<_>>(),
        ))),
        "beatStability": json_number(round_cue(average(
            &grid_bars.iter().map(|bar| js_number(&bar["beatStability"])).collect::<Vec<_>>(),
        ))),
        "timingStability": json_number(grid_timing_stability(&grid_beats, grid_step)),
    });

    let phrases = build_phrases(&bars, duration);
    let cue_points = build_cue_points(&candidates_input, &downbeats, &bars, duration);
    let windows = build_windows(&beats, duration);
    let musical_profile = match map.get("musicalProfile") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => Value::Null,
    };
    let audio_metrics = normalize_audio_metrics(map.get("audioMetrics"));

    let mut profile = Map::new();
    profile.insert("track".to_string(), track);
    profile.insert("duration".to_string(), json_number(duration));
    profile.insert(
        "bpm".to_string(),
        json_number(if grid_step > 0.0 {
            round_cue_digits(60.0 / grid_step, 2)
        } else {
            0.0
        }),
    );
    profile.insert("gridStep".to_string(), json_number(grid_step));
    profile.insert("beats".to_string(), Value::Array(beats));
    profile.insert(
        "downbeats".to_string(),
        Value::Array(downbeats.iter().map(downbeat_value).collect()),
    );
    profile.insert("bars".to_string(), Value::Array(bars));
    profile.insert("gridQuality".to_string(), grid_quality);
    profile.insert("phrases".to_string(), Value::Array(phrases));
    profile.insert("cuePoints".to_string(), cue_points);
    profile.insert("windows".to_string(), windows);
    profile.insert("candidates".to_string(), candidates_output);
    profile.insert("musicalProfile".to_string(), musical_profile);
    profile.insert("audioMetrics".to_string(), audio_metrics);
    let shadow = build_shadow_diagnostics(&Value::Object(profile.clone()));
    profile.insert("shadow".to_string(), shadow);
    Value::Object(profile)
}
