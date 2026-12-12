//! `cuefield/shadow-diagnostics.js` 的 Rust 复刻：观察期诊断（影子指标）。
//!
//! 与 `planner-contracts.js` / `cue-profile.js` 的数值语义都不同，三套 helper 别混用：
//! - [`finite`]：`value === null || undefined || ''` → fallback，否则 `Number(value)`；
//! - [`clamp`]：`Math.max(min, Math.min(max, finite(value, 0)))`；
//! - [`round`]：`Math.round((number + Number.EPSILON) * factor) / factor`，
//!   且 `Object.is(result, -0)` 时返回 `0`（`cue-profile.js` 的 round **没有** EPSILON）。
//!
//! `stable` 判定用「四舍五入前」还是「四舍五入后」的字段，各函数并不一致：
//! `phraseShadow` 用已 round 的 `confidence`，`tempoShadow` / `downbeatShadow` 用
//! round 之前的值。这里逐处照抄。

use super::js_value::{and_prop, max, min};
use crate::js::{js_number, js_round, js_truthy, json_number};
use serde_json::{json, Value};
use std::cmp::Ordering;

const PHRASE_BAR_COUNTS: [usize; 4] = [4, 8, 16, 32];

/// `Number.EPSILON`。
const EPSILON: f64 = 2.220_446_049_250_313e-16;

/// `finite(value, fallback = null)`；`Option::None` 代表 `undefined`。
fn finite(value: Option<&Value>, fallback: Option<f64>) -> Option<f64> {
    match value {
        None => fallback,
        Some(Value::Null) => fallback,
        Some(Value::String(text)) if text.is_empty() => fallback,
        Some(value) => {
            let number = js_number(value);
            if number.is_finite() {
                Some(number)
            } else {
                fallback
            }
        }
    }
}

/// `clamp(value, min, max)`，默认区间 `[0, 1]`。
fn clamp(value: Option<&Value>, min_value: f64, max_value: f64) -> f64 {
    let number = finite(value, Some(0.0)).unwrap_or(0.0);
    max(min_value, min(max_value, number))
}

/// 数值版 `clamp`（输入已经是 `f64`）。
fn clamp_number(value: f64, min_value: f64, max_value: f64) -> f64 {
    max(min_value, min(max_value, value))
}

/// `round(value, digits = 3)`：带 `Number.EPSILON`，并把 `-0` 归成 `0`。
fn round_shadow(value: f64, digits: i32) -> f64 {
    let number = if value.is_finite() { value } else { 0.0 };
    let factor = 10f64.powi(digits);
    let result = js_round((number + EPSILON) * factor) / factor;
    if result == 0.0 {
        0.0
    } else {
        result
    }
}

fn round_default(value: f64) -> f64 {
    round_shadow(value, 3)
}

fn median(values: &[f64]) -> Option<f64> {
    let mut sorted: Vec<f64> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        Some(sorted[middle])
    } else {
        Some((sorted[middle - 1] + sorted[middle]) / 2.0)
    }
}

fn average(values: &[f64]) -> f64 {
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

fn array_field<'a>(base: &'a Value, key: &str) -> &'a [Value] {
    if !js_truthy(base) {
        return &[];
    }
    match base.get(key) {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

fn optional_number(value: Option<f64>) -> Value {
    match value {
        Some(number) => json_number(number),
        None => Value::Null,
    }
}

#[derive(Clone)]
struct Bar {
    start: f64,
    energy: f64,
    body_density: f64,
    snap_density: f64,
    beat_stability: f64,
}

/// `normalizedBars(profile)`。
fn normalized_bars(profile: &Value) -> Vec<Bar> {
    let mut bars = Vec::new();
    for bar in array_field(profile, "bars") {
        let start = finite(and_prop(bar, "start"), None);
        let end = finite(and_prop(bar, "end"), None);
        let (Some(start), Some(end)) = (start, end) else {
            continue;
        };
        if end <= start {
            continue;
        }
        bars.push(Bar {
            start,
            energy: finite(and_prop(bar, "energy"), Some(0.0)).unwrap_or(0.0),
            body_density: finite(and_prop(bar, "bodyDensity"), Some(0.0)).unwrap_or(0.0),
            snap_density: finite(and_prop(bar, "snapDensity"), Some(0.0)).unwrap_or(0.0),
            beat_stability: clamp(and_prop(bar, "beatStability"), 0.0, 1.0),
        });
    }
    bars.sort_by(|left, right| {
        left.start
            .partial_cmp(&right.start)
            .unwrap_or(Ordering::Equal)
    });
    bars
}

/// `boundaryLift(previous, current)`。
fn boundary_lift(previous: &Bar, current: &Bar) -> f64 {
    let energy = max(0.0, current.energy - previous.energy) * 1.6;
    let body = max(0.0, current.body_density - previous.body_density) * 0.9;
    let snap = max(0.0, current.snap_density - previous.snap_density) * 0.9;
    clamp_number(energy + body + snap, 0.0, 1.0)
}

#[derive(Clone)]
struct PhraseCandidate {
    bar_count: usize,
    offset_bars: usize,
    boundaries: usize,
    stability: f64,
    score: f64,
}

/// `phraseCandidates(bars)`。
fn phrase_candidates(bars: &[Bar]) -> Vec<PhraseCandidate> {
    let mut candidates = Vec::new();
    for bar_count in PHRASE_BAR_COUNTS {
        if bars.len() < bar_count * 2 {
            continue;
        }
        let max_offset = (bar_count - 1).min(bars.len() - bar_count * 2);
        for offset_bars in 0..=max_offset {
            let mut boundaries = Vec::new();
            let mut index = offset_bars + bar_count;
            while index < bars.len() {
                boundaries.push(boundary_lift(&bars[index - 1], &bars[index]));
                index += bar_count;
            }
            if boundaries.is_empty() {
                continue;
            }
            let complete_groups = (bars.len() - offset_bars) / bar_count;
            let coverage = clamp_number(
                (complete_groups * bar_count) as f64 / bars.len() as f64,
                0.0,
                1.0,
            );
            let stability = average(
                &bars[offset_bars..offset_bars + complete_groups * bar_count]
                    .iter()
                    .map(|bar| bar.beat_stability)
                    .collect::<Vec<_>>(),
            );
            let evidence = clamp_number(boundaries.len() as f64 / 3.0, 0.0, 1.0);
            let novelty = average(&boundaries);
            let score = clamp_number(
                (stability * 0.35 + novelty * 0.45 + coverage * 0.2) * (0.55 + evidence * 0.45),
                0.0,
                1.0,
            );
            candidates.push(PhraseCandidate {
                bar_count,
                offset_bars,
                boundaries: boundaries.len(),
                stability,
                score,
            });
        }
    }
    candidates.sort_by(|left, right| {
        // `b.score - a.score || b.boundaries - a.boundaries || a.barCount - b.barCount
        //  || a.offsetBars - b.offsetBars`
        let ordering = right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(Ordering::Equal);
        if ordering != Ordering::Equal {
            return ordering;
        }
        let ordering = right.boundaries.cmp(&left.boundaries);
        if ordering != Ordering::Equal {
            return ordering;
        }
        let ordering = left.bar_count.cmp(&right.bar_count);
        if ordering != Ordering::Equal {
            return ordering;
        }
        left.offset_bars.cmp(&right.offset_bars)
    });
    candidates
}

/// `phraseShadow(profile)`。
fn phrase_shadow(profile: &Value) -> Value {
    let bars = normalized_bars(profile);
    let candidates = phrase_candidates(&bars);
    let Some(selected) = candidates.first() else {
        return json!({
            "selectedBars": 8,
            "offsetBars": 0,
            "confidence": 0,
            "candidateCount": 0,
            "stable": false,
        });
    };
    let confidence = round_default(selected.score);
    json!({
        "selectedBars": selected.bar_count,
        "offsetBars": selected.offset_bars,
        "confidence": json_number(confidence),
        "candidateCount": candidates.len(),
        "stable": selected.boundaries >= 2 && selected.stability >= 0.7 && confidence >= 0.65,
    })
}

/// `beatIntervals(profile)`。
fn beat_intervals(profile: &Value) -> Vec<f64> {
    let mut times: Vec<f64> = array_field(profile, "beats")
        .iter()
        .filter_map(|beat| finite(and_prop(beat, "time"), None))
        .collect();
    times.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
    let mut intervals = Vec::new();
    for pair in times.windows(2) {
        let interval = pair[1] - pair[0];
        if (0.15..=2.0).contains(&interval) {
            intervals.push(interval);
        }
    }
    intervals
}

#[derive(Clone)]
struct TempoShadow {
    median_step: Option<f64>,
    local_bpm: Option<f64>,
    drift_ratio: Option<f64>,
    confidence: f64,
    stable: bool,
}

/// `tempoShadow(profile)`。
fn tempo_shadow(profile: &Value) -> TempoShadow {
    let intervals = beat_intervals(profile);
    let Some(median_step) = median(&intervals) else {
        return TempoShadow {
            median_step: None,
            local_bpm: None,
            drift_ratio: None,
            confidence: 0.0,
            stable: false,
        };
    };
    let deviation = median(
        &intervals
            .iter()
            .map(|interval| (interval - median_step).abs())
            .collect::<Vec<_>>(),
    )
    .unwrap_or(0.0);
    let drift_ratio = deviation / median_step;
    let confidence = clamp_number(
        (intervals.len() as f64 / 32.0) * (1.0 - clamp_number(drift_ratio * 4.0, 0.0, 1.0)),
        0.0,
        1.0,
    );
    TempoShadow {
        median_step: Some(round_shadow(median_step, 6)),
        local_bpm: Some(round_shadow(60.0 / median_step, 2)),
        drift_ratio: Some(round_shadow(drift_ratio, 6)),
        confidence,
        // stable 用 round 之前的 driftRatio / confidence。
        stable: intervals.len() >= 16 && drift_ratio <= 0.025 && confidence >= 0.65,
    }
}

fn tempo_shadow_value(tempo: &TempoShadow) -> Value {
    json!({
        "medianStep": optional_number(tempo.median_step),
        "localBpm": optional_number(tempo.local_bpm),
        "driftRatio": optional_number(tempo.drift_ratio),
        "confidence": json_number(round_default(tempo.confidence)),
        "stable": tempo.stable,
    })
}

/// `downbeatShadow(profile, tempo)`。
fn downbeat_shadow(profile: &Value, tempo: &TempoShadow) -> Value {
    let mut downbeats: Vec<(f64, f64)> = array_field(profile, "downbeats")
        .iter()
        .filter_map(|beat| {
            let time = finite(and_prop(beat, "time"), None)?;
            Some((time, clamp(and_prop(beat, "confidence"), 0.0, 1.0)))
        })
        .collect();
    downbeats.sort_by(|left, right| left.0.partial_cmp(&right.0).unwrap_or(Ordering::Equal));
    let Some(median_step) = tempo.median_step else {
        return json!({ "confidence": 0, "phaseErrorMs": null, "stable": false });
    };
    if downbeats.len() < 2 {
        return json!({ "confidence": 0, "phaseErrorMs": null, "stable": false });
    }
    let expected_bar = median_step * 4.0;
    let mut errors = Vec::new();
    for pair in downbeats.windows(2) {
        let interval = pair[1].0 - pair[0].0;
        let bars = max(1.0, js_round(interval / expected_bar));
        errors.push((interval - expected_bar * bars).abs());
    }
    let phase_error_ms = median(&errors).unwrap_or(0.0) * 1000.0;
    let confidence = clamp_number(
        average(&downbeats.iter().map(|beat| beat.1).collect::<Vec<_>>())
            * clamp_number((downbeats.len() - 1) as f64 / 8.0, 0.0, 1.0)
            * (1.0 - clamp_number(phase_error_ms / 120.0, 0.0, 1.0)),
        0.0,
        1.0,
    );
    json!({
        "confidence": json_number(round_default(confidence)),
        "phaseErrorMs": json_number(round_default(phase_error_ms)),
        // stable 用 round 之前的 phaseErrorMs / confidence。
        "stable": tempo.stable && downbeats.len() >= 4 && phase_error_ms <= 40.0 && confidence >= 0.65,
    })
}

/// `loudnessShadow(profile)`。
fn loudness_shadow(profile: &Value) -> Value {
    let empty = json!({});
    let metrics = if !js_truthy(profile) {
        &empty
    } else {
        match profile.get("audioMetrics") {
            Some(value) if js_truthy(value) => value,
            _ => &empty,
        }
    };
    let short_term = finite(metrics.get("shortTermLufs"), None);
    let true_peak = finite(metrics.get("truePeakDbtp"), None);
    let valid = match (short_term, true_peak) {
        (Some(short_term), Some(true_peak)) => {
            (-80.0..=6.0).contains(&short_term) && (-80.0..=6.0).contains(&true_peak)
        }
        _ => false,
    };
    if valid {
        json!({
            "available": true,
            "shortTermLufs": json_number(round_default(short_term.unwrap_or(0.0))),
            "truePeakDbtp": json_number(round_default(true_peak.unwrap_or(0.0))),
            "reason": "",
        })
    } else {
        json!({
            "available": false,
            "shortTermLufs": null,
            "truePeakDbtp": null,
            "reason": "measurement-unavailable",
        })
    }
}

/// `buildShadowDiagnostics(profile = {})`。
pub fn build_shadow_diagnostics(profile: &Value) -> Value {
    let empty = json!({});
    let profile = if js_truthy(profile) { profile } else { &empty };
    let tempo = tempo_shadow(profile);
    json!({
        "schema": "cuefield-shadow-v1",
        "phrase": phrase_shadow(profile),
        "tempo": tempo_shadow_value(&tempo),
        "downbeat": downbeat_shadow(profile, &tempo),
        "loudness": loudness_shadow(profile),
    })
}
