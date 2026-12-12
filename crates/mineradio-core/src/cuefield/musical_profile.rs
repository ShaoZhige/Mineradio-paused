//! `cuefield/musical-profile.js` 的 Rust 复刻：音高类别 / 旋律轮廓 / 调性估计与两段音乐的相似度。
//!
//! | JS | Rust |
//! |---|---|
//! | `normalize` / `cosine` | 私有同名函数（`clamp` 使用 `js_value::max/min`） |
//! | `normalizeNote` | 私有 `normalize_note` |
//! | `estimateKey` | [`estimate_key`] |
//! | `buildMusicalProfile` | [`build_musical_profile`] |
//! | `keyCompatibility` | [`key_compatibility`] |
//! | `compareMusicalProfiles` | [`compare_musical_profiles`] |
//! | `distanceToWindow` | [`distance_to_window`] |
//! | `nearestReliableWindow` | [`nearest_reliable_window`] |
//! | `compareLocalMusicalWindows` | [`compare_local_musical_windows`] |
//!
//! 语义要点（逐条对齐源码）：
//! - `round(value, digits)` 来自 `cue-profile.js`：**不带** `Number.EPSILON`，`NaN`/`Infinity`
//!   先被 `toNumber` 折成 `0` —— 即 [`super::cue_profile::round_cue_digits`]。
//! - `toNumber(value, fallback)` 的缺省 `fallback` 是 `0`，音符字段上显式传了 `NaN`，
//!   因此「字段缺失」与「字段是 `null`」在这里结果不同：`Number(null) === 0` 是有限值。
//! - `note && (note.pitchMidi ?? note.pitch_midi)`：`note` 本身是假值时整个表达式取 `note`，
//!   不是 `undefined`（[`prop_chain`] 负责这个分支）。
//! - `nearestReliableWindow` 的排序是 `distance` 升序、并列时 `confidence` 降序，依赖 V8
//!   的稳定排序；Rust 侧用 `slice::sort_by`（同样稳定）并保持元素原始顺序。
//!
//! 已知与 JS 的差异（都只在录制器不喂的畸形输入上出现）：
//! - 本模块按数组处理音高/轮廓序列；JS 对字符串等「类数组」也会按下标取值。
//! - `mode` 一律按字符串比较，数字 `mode` 视为缺失（JS 的 `===` 同样不会把数字和字符串
//!   混为一谈，只有 `0 === 0` 这种同类型相等这里也会判等）。
//!
//! 零时长 `frameSize` 在 JS 里是死循环（`for (time = 0; time <= end; time += frameSize)`），
//! 这里直接返回空轮廓并把 `intervalProfile` 归零；录制器不会覆盖这种输入。

use super::cue_profile::{round_cue, round_cue_digits, to_number_opt};
use super::js_value::{and_prop, max, min};
use crate::js::{js_number, js_round, js_truthy, json_number};
use serde_json::{json, Value};
use std::cmp::Ordering;

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

const MAJOR_TEMPLATE: [f64; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];

const MINOR_TEMPLATE: [f64; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.6, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

/// `Math.min(max, Math.max(min, value))`：`clamp` 的默认参数是 `0` / `1`。
fn clamp(value: f64, min_value: f64, max_value: f64) -> f64 {
    min(max_value, max(min_value, value))
}

/// JS 的 `base && (base.a ?? base.b ?? ...)`。
///
/// `base` 为假值时整个表达式就是 `base` 本身；否则按 `??` 依次取第一个非 `null` 的字段，
/// 全缺失时得到 `undefined`（`None`）。
fn prop_chain<'a>(base: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    let base = base?;
    if !js_truthy(base) {
        return Some(base);
    }
    for key in keys {
        if let Some(value) = base.get(*key) {
            if !value.is_null() {
                return Some(value);
            }
        }
    }
    None
}

/// `toNumber(base && (base.a ?? ...), fallback)`。
fn chain_number(base: Option<&Value>, keys: &[&str], fallback: f64) -> f64 {
    to_number_opt(prop_chain(base, keys), fallback)
}

/// `cosine` 的输入：`Array.isArray(x) ? x : []`，元素走 `toNumber`（`NaN` → `0`）。
fn numeric_array(value: Option<&Value>) -> Vec<f64> {
    let items: &[Value] = match value {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    items
        .iter()
        .map(|item| {
            let number = js_number(item);
            if number.is_finite() {
                number
            } else {
                0.0
            }
        })
        .collect()
}

/// `normalize(values)`：正数归一化后按 6 位小数取整；总和为 0 时保持全 0。
fn normalize(values: &[f64]) -> Vec<f64> {
    let total: f64 = values.iter().map(|value| max(0.0, *value)).sum();
    if total > 0.0 {
        values
            .iter()
            .map(|value| round_cue_digits(max(0.0, *value) / total, 6))
            .collect()
    } else {
        vec![0.0; values.len()]
    }
}

/// JS 的余弦相似度：只看两边都存在的下标，为零向量时返回 `0`。
fn cosine(first: &[f64], second: &[f64]) -> f64 {
    let length = first.len().min(second.len());
    let mut dot = 0.0;
    let mut a = 0.0;
    let mut b = 0.0;
    for index in 0..length {
        dot += first[index] * second[index];
        a += first[index] * first[index];
        b += second[index] * second[index];
    }
    if a > 0.0 && b > 0.0 {
        clamp(dot / (a * b).sqrt(), 0.0, 1.0)
    } else {
        0.0
    }
}

/// `normalizeNote(note)` 的结果；三项时间/音高非有限时返回 `None`。
struct Note {
    pitch: f64,
    start: f64,
    duration: f64,
    amplitude: f64,
}

fn normalize_note(note: Option<&Value>) -> Option<Note> {
    let pitch = chain_number(note, &["pitchMidi", "pitch_midi"], f64::NAN);
    let start = chain_number(note, &["startTimeSeconds", "start_time", "start"], f64::NAN);
    let duration = chain_number(note, &["durationSeconds", "duration"], f64::NAN);
    let amplitude = clamp(
        chain_number(note, &["amplitude", "confidence", "velocity"], 0.0),
        0.0,
        1.0,
    );
    if !(pitch.is_finite() && start.is_finite() && duration.is_finite()) {
        return None;
    }
    Some(Note {
        pitch: js_round(pitch),
        start,
        duration,
        amplitude,
    })
}

/// `estimateKey(profile)` 的核心：对 12 个 root × major/minor 模板打分，稳定排序取前二。
fn estimate_key_from_numbers(profile: &[f64]) -> Value {
    let mut candidates: Vec<(usize, &'static str, f64)> = Vec::with_capacity(24);
    for (mode, template) in [("major", &MAJOR_TEMPLATE), ("minor", &MINOR_TEMPLATE)] {
        for root in 0..12usize {
            let rotated: Vec<f64> = (0..profile.len())
                .map(|pitch_class| template[(pitch_class + 12 - root) % 12])
                .collect();
            candidates.push((root, mode, cosine(profile, &rotated)));
        }
    }
    candidates.sort_by(|left, right| right.2.partial_cmp(&left.2).unwrap_or(Ordering::Equal));
    let best = &candidates[0];
    let second = &candidates[1];
    let confidence = round_cue(clamp((best.2 - second.2) * 4.0, 0.0, 1.0));
    json!({
        "root": json_number(best.0 as f64),
        "mode": best.1,
        "name": format!("{} {}", NOTE_NAMES[best.0], best.1),
        "confidence": json_number(confidence),
    })
}

/// `estimateKey(profile)`：对 12 个 root × major/minor 模板打分，稳定排序取前二。
pub fn estimate_key(profile: &Value) -> Value {
    estimate_key_from_numbers(&numeric_array(Some(profile)))
}

/// `melodyContour(notes, frameSize)`：(intervalProfile, contour[..64], pitchRange)。
fn melody_contour(notes: &[Note], frame_size: f64) -> (Vec<f64>, Vec<f64>, f64) {
    let empty = || (vec![0.0; 25], Vec::new(), 0.0);
    if notes.is_empty() {
        return empty();
    }
    // JS 在 frameSize <= 0 时死循环；这里退化为空轮廓（见模块文档）。
    if !frame_size.is_finite() || frame_size <= 0.0 {
        return empty();
    }
    let end = notes
        .iter()
        .map(|note| note.start + note.duration)
        .fold(f64::NEG_INFINITY, f64::max);

    let mut contour: Vec<f64> = Vec::new();
    let mut time = 0.0f64;
    while time <= end {
        let mut active: Vec<&Note> = notes
            .iter()
            .filter(|note| note.start <= time && note.start + note.duration > time)
            .collect();
        if active.is_empty() {
            time += frame_size;
            continue;
        }
        // JS：`(b.amplitude * sqrt(b.duration) - a...) || (b.pitch - a.pitch)`，稳定排序。
        active.sort_by(|left, right| {
            let right_weight = right.amplitude * right.duration.sqrt();
            let left_weight = left.amplitude * left.duration.sqrt();
            match right_weight.partial_cmp(&left_weight) {
                Some(Ordering::Equal) | None => right
                    .pitch
                    .partial_cmp(&left.pitch)
                    .unwrap_or(Ordering::Equal),
                Some(ordering) => ordering,
            }
        });
        let pitch = active[0].pitch;
        if contour.last() != Some(&pitch) {
            contour.push(pitch);
        }
        time += frame_size;
    }

    let mut intervals = vec![0.0f64; 25];
    for index in 1..contour.len() {
        let interval = clamp(contour[index] - contour[index - 1], -12.0, 12.0);
        intervals[(interval + 12.0) as usize] += 1.0;
    }
    let interval_profile = normalize(&intervals);
    let contour_slice: Vec<f64> = contour.iter().take(64).copied().collect();
    let pitch_range = if contour.is_empty() {
        0.0
    } else {
        let max_pitch = contour.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let min_pitch = contour.iter().copied().fold(f64::INFINITY, f64::min);
        max_pitch - min_pitch
    };
    (interval_profile, contour_slice, pitch_range)
}

/// `buildMusicalProfile(noteEvents, options)`。
pub fn build_musical_profile(note_events: Option<&Value>, options: Option<&Value>) -> Value {
    let empty_object = json!({});
    let options = match options {
        Some(value) if js_truthy(value) => value,
        _ => &empty_object,
    };
    let minimum_duration = to_number_opt(options.get("minimumDuration"), 0.08);
    let minimum_amplitude = to_number_opt(options.get("minimumAmplitude"), 0.25);
    let minimum_pitch = to_number_opt(options.get("minimumPitch"), 36.0);
    let maximum_pitch = to_number_opt(options.get("maximumPitch"), 96.0);

    let note_values: &[Value] = match note_events {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let mut notes: Vec<Note> = note_values
        .iter()
        .filter_map(|note| normalize_note(Some(note)))
        .filter(|note| {
            note.duration >= minimum_duration
                && note.amplitude >= minimum_amplitude
                && note.pitch >= minimum_pitch
                && note.pitch <= maximum_pitch
        })
        .collect();
    notes.sort_by(|left, right| match left.start.partial_cmp(&right.start) {
        Some(Ordering::Equal) | None => right
            .amplitude
            .partial_cmp(&left.amplitude)
            .unwrap_or(Ordering::Equal),
        Some(ordering) => ordering,
    });

    let mut pitch_classes = vec![0.0f64; 12];
    for note in &notes {
        let raw = note.pitch % 12.0;
        let pitch_class = ((raw + 12.0) % 12.0) as usize;
        pitch_classes[pitch_class] += note.duration * note.amplitude;
    }
    let pitch_class_profile = normalize(&pitch_classes);
    let (interval_profile, melody_contour_values, pitch_range) =
        melody_contour(&notes, to_number_opt(options.get("frameSize"), 0.25));
    let duration = notes
        .iter()
        .map(|note| note.start + note.duration)
        .fold(0.0f64, f64::max);
    let note_density = round_cue(if duration > 0.0 {
        notes.len() as f64 / duration
    } else {
        0.0
    });
    let key = estimate_key_from_numbers(&pitch_class_profile);
    let confidence = round_cue(clamp(notes.len() as f64 / 24.0, 0.0, 1.0));

    json!({
        "source": "basic-pitch",
        "noteCount": json_number(notes.len() as f64),
        "noteDensity": json_number(note_density),
        "pitchClassProfile": Value::Array(pitch_class_profile.iter().map(|value| json_number(*value)).collect()),
        "key": key,
        "intervalProfile": Value::Array(interval_profile.iter().map(|value| json_number(*value)).collect()),
        "melodyContour": Value::Array(melody_contour_values.iter().map(|value| json_number(*value)).collect()),
        "pitchRange": json_number(pitch_range),
        "confidence": json_number(confidence),
    })
}

/// `keyCompatibility(first, second)`：两侧 root 不是有限数字时一律 `0.5`。
pub fn key_compatibility(first: Option<&Value>, second: Option<&Value>) -> f64 {
    let (Some(first), Some(second)) = (first, second) else {
        return 0.5;
    };
    if !js_truthy(first) || !js_truthy(second) {
        return 0.5;
    }
    let (Some(first_root), Some(second_root)) = (
        first.get("root").and_then(Value::as_f64),
        second.get("root").and_then(Value::as_f64),
    ) else {
        return 0.5;
    };
    if !(first_root.is_finite() && second_root.is_finite()) {
        return 0.5;
    }
    let first_mode = first.get("mode").and_then(Value::as_str);
    let second_mode = second.get("mode").and_then(Value::as_str);
    // JS 的 `%` 是截断取余（符号随被除数），与 Rust 的 `%` 一致。
    let distance = min(
        (first_root - second_root + 12.0) % 12.0,
        (second_root - first_root + 12.0) % 12.0,
    );
    if first_root == second_root && first_mode == second_mode {
        return 1.0;
    }
    let relative = (first_mode == Some("major")
        && second_mode == Some("minor")
        && second_root == (first_root + 9.0) % 12.0)
        || (first_mode == Some("minor")
            && second_mode == Some("major")
            && second_root == (first_root + 3.0) % 12.0);
    if relative {
        return 0.94;
    }
    if first_root == second_root {
        return 0.78;
    }
    if distance == 5.0 {
        return if first_mode == second_mode {
            0.86
        } else {
            0.72
        };
    }
    if distance == 2.0 {
        return if first_mode == second_mode {
            0.68
        } else {
            0.58
        };
    }
    if distance == 1.0 {
        return 0.42;
    }
    if distance == 6.0 {
        return 0.18;
    }
    0.5
}

/// `compareMusicalProfiles(first = {}, second = {})`。
pub fn compare_musical_profiles(first: Option<&Value>, second: Option<&Value>) -> Value {
    let empty_object = json!({});
    let first = match first {
        Some(value) if js_truthy(value) => value,
        _ => &empty_object,
    };
    let second = match second {
        Some(value) if js_truthy(value) => value,
        _ => &empty_object,
    };
    let harmonic_similarity = cosine(
        &numeric_array(and_prop(first, "pitchClassProfile")),
        &numeric_array(and_prop(second, "pitchClassProfile")),
    );
    let key_score = key_compatibility(and_prop(first, "key"), and_prop(second, "key"));
    let melody_similarity = cosine(
        &numeric_array(and_prop(first, "intervalProfile")),
        &numeric_array(and_prop(second, "intervalProfile")),
    );
    let score = clamp(
        harmonic_similarity * 0.45 + key_score * 0.35 + melody_similarity * 0.2,
        0.0,
        1.0,
    );
    let mut risks: Vec<&str> = Vec::new();
    if harmonic_similarity < 0.62 && key_score < 0.5 {
        risks.push("harmonic-clash");
    }
    if melody_similarity < 0.28 {
        risks.push("melody-contour-contrast");
    }
    json!({
        "score": json_number(round_cue(score)),
        "harmonicSimilarity": json_number(round_cue(harmonic_similarity)),
        "keyCompatibility": json_number(round_cue(key_score)),
        "melodySimilarity": json_number(round_cue(melody_similarity)),
        "risks": Value::Array(risks.iter().map(|risk| json!(*risk)).collect()),
    })
}

/// `distanceToWindow(time, window)`：窗口外部返回距离，内部（含端点）返回 `0`，
/// 参数不合法（含 `time` 不是有限数字）返回 `Infinity`（落 JSON 时是 `null`）。
pub fn distance_to_window(time: Option<&Value>, window: Option<&Value>) -> f64 {
    let start = chain_number(window, &["start"], f64::NAN);
    let duration = chain_number(window, &["duration"], f64::NAN);
    let Some(time) = time
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
    else {
        return f64::INFINITY;
    };
    if !start.is_finite() || !duration.is_finite() || duration < 0.0 {
        return f64::INFINITY;
    }
    let end = start + duration;
    if time < start {
        return start - time;
    }
    if time > end {
        return time - end;
    }
    0.0
}

/// `nearestReliableWindow(profile, time)` 的一个候选。
struct WindowMatch<'a> {
    window: &'a Value,
    distance: f64,
}

/// `nearestReliableWindow(profile, time)`：只考虑 confidence ≥ 0.55、noteCount ≥ 12
/// 且距离在 `max(2, duration * 1.5)` 内的窗口；`distance` 升序、并列按 `confidence` 降序。
fn nearest_reliable_match<'a>(
    profile: Option<&'a Value>,
    time: Option<&Value>,
) -> Option<WindowMatch<'a>> {
    let profile = profile?;
    let windows: &[Value] = match and_prop(profile, "windows") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let mut matches: Vec<WindowMatch<'a>> = Vec::new();
    for window in windows {
        let confidence = chain_number(Some(window), &["confidence"], 0.0);
        let note_count = chain_number(Some(window), &["noteCount"], 0.0);
        if confidence < 0.55 || note_count < 12.0 {
            continue;
        }
        let distance = distance_to_window(time, Some(window));
        let duration = chain_number(Some(window), &["duration"], 0.0);
        if distance <= max(2.0, duration * 1.5) {
            matches.push(WindowMatch { window, distance });
        }
    }
    matches.sort_by(
        |left, right| match left.distance.partial_cmp(&right.distance) {
            Some(Ordering::Equal) | None => {
                let left_confidence = chain_number(Some(left.window), &["confidence"], 0.0);
                let right_confidence = chain_number(Some(right.window), &["confidence"], 0.0);
                right_confidence
                    .partial_cmp(&left_confidence)
                    .unwrap_or(Ordering::Equal)
            }
            Some(ordering) => ordering,
        },
    );
    matches.into_iter().next()
}

/// `nearestReliableWindow(profile, time)`：返回 `{ window, distance }`；没命中给 `null`。
///
/// 注意 JS 返回的是 `{ window, distance }` 对象（`map` 之后的 match），不是裸窗口。
pub fn nearest_reliable_window(profile: Option<&Value>, time: Option<&Value>) -> Value {
    match nearest_reliable_match(profile, time) {
        Some(matched) => json!({
            "window": matched.window.clone(),
            "distance": json_number(matched.distance),
        }),
        None => Value::Null,
    }
}

/// `compareLocalMusicalWindows(first, second, firstTime, secondTime)`：任一侧找不到窗口时给 `null`。
pub fn compare_local_musical_windows(
    first: Option<&Value>,
    second: Option<&Value>,
    first_time: Option<&Value>,
    second_time: Option<&Value>,
) -> Value {
    let Some(first_match) = nearest_reliable_match(first, first_time) else {
        return Value::Null;
    };
    let Some(second_match) = nearest_reliable_match(second, second_time) else {
        return Value::Null;
    };
    let first_window = first_match.window;
    let second_window = second_match.window;
    let comparison = compare_musical_profiles(Some(first_window), Some(second_window));
    let Value::Object(mut map) = comparison else {
        return Value::Null;
    };
    let confidence = round_cue(min(
        chain_number(Some(first_window), &["confidence"], 0.0),
        chain_number(Some(second_window), &["confidence"], 0.0),
    ));
    let first_start = round_cue(chain_number(Some(first_window), &["start"], 0.0));
    let second_start = round_cue(chain_number(Some(second_window), &["start"], 0.0));
    let first_distance = round_cue(first_match.distance);
    let second_distance = round_cue(second_match.distance);
    map.insert("confidence".to_string(), json_number(confidence));
    map.insert("aWindowStart".to_string(), json_number(first_start));
    map.insert("bWindowStart".to_string(), json_number(second_start));
    map.insert("aDistance".to_string(), json_number(first_distance));
    map.insert("bDistance".to_string(), json_number(second_distance));
    Value::Object(map)
}
