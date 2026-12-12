//! 移植自 `cuefield/recipe-planner.js`（1287 行）。
//!
//! 三个导出：`build_safety_timeline_for_anchors`、`measure_timeline_window`、
//! `plan_recipe_candidates`。语义要点：
//!
//! - `Math.min` / `Math.max` 一律走 JS 的 NaN 传播版本（[`super::js_value`]）。
//! - `round` 来自 `cue-profile`：内部先 `toNumber`，因此 **`round(NaN) === 0`**，
//!   不能换成 `f64::round`。
//! - `toNumber(x)` 默认 0，`toNumber(x, NaN)` 用来显式传播 NaN；两者不可混用。
//! - JS 的稳定排序用 Rust 稳定 `sort_by` + 原顺序；比较器里的 NaN 视为相等。

use std::cmp::Ordering;
use std::f64::consts::PI;

use serde_json::{Map, Value};

use super::cue_profile::{average, round_cue, to_number_opt};
use super::js_value::{and_prop_opt, max, min, number_or_nan};
use super::musical_profile::compare_musical_profiles;
use super::planner_contracts::{overlap_contract_for, LANDING_TOLERANCE_SEC};
use crate::js::{js_number, js_round, js_string, js_truthy, json_number};

/// `Number.MAX_SAFE_INTEGER`：时间线无法计算落地方程时的哨兵。
const INVALID_LANDING_ERROR: f64 = 9_007_199_254_740_991.0;
const EMPTY: Value = Value::Null;
const SAMPLE_STEP: f64 = 0.005;
const WINDOW_THRESHOLD: f64 = 0.08;

// ===== 数值与值语义小工具 =====

/// `round(value, 3)`：`cue-profile` 版本（**NaN / Infinity 折成 0**）。
fn r3(value: f64) -> f64 {
    round_cue(value)
}

/// `toNumber(f64)` 的等价：非有限值折成 0。
fn t0(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// `toNumber(f64, fallback)` 的等价。
fn tn(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// `toNumber(value)`（fallback 0）。
fn n0(value: Option<&Value>) -> f64 {
    to_number_opt(value, 0.0)
}

/// `toNumber(value, NaN)`。
fn nn(value: Option<&Value>) -> f64 {
    to_number_opt(value, f64::NAN)
}

fn nv(value: f64) -> Value {
    json_number(value)
}

fn sv(value: &str) -> Value {
    Value::String(value.to_string())
}

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn prop<'a>(base: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    base.and_then(|base| base.get(key))
}

fn prop_array<'a>(base: Option<&'a Value>, key: &str) -> &'a [Value] {
    prop(base, key).map(arr).unwrap_or(&[])
}

/// JS 的 `a || b`（值层面）。
fn first_truthy<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    match first {
        Some(value) if js_truthy(value) => Some(value),
        _ => second,
    }
}

/// `String(value || fallback)`。
fn string_or_fallback(value: Option<&Value>, fallback: &str) -> String {
    match value {
        Some(value) if js_truthy(value) => js_string(value),
        _ => fallback.to_string(),
    }
}

/// `String(value || '')`，但只在原本就是字符串时取原串（用于 `===` 比较）。
fn string_only(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

/// JS 比较器的数值比较：`NaN` 参与时视为相等（`Array#sort` 把 NaN 当 +0）。
fn num_cmp(left: f64, right: f64) -> Ordering {
    left.partial_cmp(&right).unwrap_or(Ordering::Equal)
}

fn clamp(value: f64, low: f64, high: f64) -> f64 {
    // JS `clamp` 内层是 `toNumber(value)`（非有限折 0），再 Math.max/min。
    max(low, min(high, t0(value)))
}

fn clamp01(value: f64) -> f64 {
    clamp(value, 0.0, 1.0)
}

fn abs(value: f64) -> f64 {
    value.abs()
}

// ===== 结构体 =====

#[derive(Clone)]
struct Anchors {
    a_exit: f64,
    b_start: f64,
    b_anchor: f64,
    bar_length: f64,
    a_downbeat_offset: f64,
    b_downbeat_offset: f64,
    downbeat_offset: f64,
    b_impact_offset: Option<f64>,
}

#[derive(Clone)]
struct Tempo {
    bpm_a: f64,
    bpm_b: f64,
    normalized_bpm_b: f64,
    tempo_scale: f64,
    tempo_family_delta: f64,
    passive_tempo_delta: f64,
    relative_tempo_delta: f64,
    target_playback_rate: f64,
    tempo_lock_available: bool,
}

#[derive(Clone)]
struct Scores {
    a_energy: f64,
    b_energy: f64,
    a_bass: f64,
    b_bass: f64,
    beat_score: f64,
    energy_score: f64,
    bass_score: f64,
    bpm_score: f64,
    outro_completeness: f64,
    b_intro_aggression: f64,
    style_texture_distance: f64,
}

#[derive(Clone, Copy)]
struct Texture {
    energy: f64,
    low: f64,
    body: f64,
    snap: f64,
}

#[derive(Clone)]
struct Measured {
    pre_roll_duration: f64,
    audible_overlap: f64,
    audible_start: f64,
    audible_end: f64,
    /// `handoffOffset`：`handoff` 存在时是 `handoff.t` 原值（可能缺 key），
    /// 不存在时是 `0`（对应 JS 的 `handoff ? handoff.t : 0`）。
    handoff_offset: Option<Value>,
}

#[derive(Clone, Copy)]
struct Landing {
    runway_available: bool,
    landing_error: f64,
}

#[derive(Clone)]
struct Musical {
    musical_evidence: bool,
    musical_compatibility: f64,
    harmonic_similarity: f64,
    key_compatibility: f64,
    melody_similarity: f64,
    musical_risks: Vec<Value>,
}

#[derive(Clone)]
struct Assessment {
    entry_source: String,
    entry_confidence: f64,
    entry_trusted: bool,
    exit_type: String,
    exit_source: String,
    exit_confidence: f64,
    exit_trusted: bool,
    source_runway: f64,
    tempo: Tempo,
    beat_grid_trusted: bool,
    overlap_class: String,
    overlap_duration: f64,
    musical: Musical,
}

#[derive(Clone)]
struct Candidate {
    recipe: &'static str,
    score: f64,
    confidence: f64,
    reason: Value,
    risks: Vec<Value>,
    anchors: Anchors,
    anchor_extras: Vec<(&'static str, Value)>,
    timeline: Vec<Value>,
    window_meta: Vec<(&'static str, Value)>,
    fallback_timeline: Option<Vec<Value>>,
    fallback_recipe: Option<&'static str>,
    top_extras: Vec<(&'static str, Value)>,
    runway_available: bool,
    landing_error: f64,
    measured: Measured,
}

#[derive(Clone)]
struct SafetyExec {
    lead: f64,
    b_start: f64,
    runway_available: bool,
    landing_error: f64,
    timeline: Vec<Value>,
}

#[derive(Clone)]
struct GainSegment {
    start: f64,
    end: f64,
    gain_start: f64,
    gain_end: f64,
    curve: Option<Value>,
}

// ===== gain envelope / measure =====

fn curve_gain(progress: f64, curve: Option<&Value>) -> f64 {
    let p = clamp01(progress);
    match curve.and_then(Value::as_str) {
        Some("equal-power-in") => (p * PI / 2.0).sin(),
        Some("equal-power-out") => 1.0 - (p * PI / 2.0).cos(),
        _ => p,
    }
}

fn gain_at_envelope(envelope: &[GainSegment], time: f64) -> f64 {
    let mut segment: Option<&GainSegment> = None;
    for candidate in envelope.iter().rev() {
        if candidate.start <= time {
            segment = Some(candidate);
            break;
        }
    }
    let Some(segment) = segment else {
        return 0.0;
    };
    if segment.end.partial_cmp(&segment.start) != Some(Ordering::Greater) || time >= segment.end {
        return clamp01(segment.gain_end);
    }
    let progress = (time - segment.start) / (segment.end - segment.start);
    clamp01(
        segment.gain_start
            + (segment.gain_end - segment.gain_start)
                * curve_gain(progress, segment.curve.as_ref()),
    )
}

fn build_gain_envelope(timeline: &[Value], deck: &str) -> Vec<GainSegment> {
    let base_gain = if deck == "A" { 1.0 } else { 0.0 };
    let mut envelope = vec![GainSegment {
        start: f64::NEG_INFINITY,
        end: f64::INFINITY,
        gain_start: base_gain,
        gain_end: base_gain,
        curve: None,
    }];
    let mut actions: Vec<&Value> = timeline
        .iter()
        .filter(|action| {
            action.get("deck").and_then(Value::as_str) == Some(deck)
                && matches!(
                    action.get("op").and_then(Value::as_str),
                    Some("play") | Some("volume")
                )
        })
        .collect();
    actions.sort_by(|a, b| num_cmp(nn(a.get("t")), nn(b.get("t"))));
    for action in actions {
        let start = nn(action.get("t"));
        if !start.is_finite() {
            continue;
        }
        let start_gain = gain_at_envelope(&envelope, start);
        envelope = envelope
            .into_iter()
            .filter(|segment| segment.start < start)
            .map(|segment| {
                if segment.end > start {
                    GainSegment {
                        end: start,
                        ..segment
                    }
                } else {
                    segment
                }
            })
            .collect();
        if action.get("op").and_then(Value::as_str) == Some("play") {
            let gain = clamp01(n0(action.get("volume")));
            envelope.push(GainSegment {
                start,
                end: f64::INFINITY,
                gain_start: gain,
                gain_end: gain,
                curve: None,
            });
            continue;
        }
        let duration = max(0.0, n0(action.get("duration")) / 1000.0);
        let target = clamp01(n0(action.get("value")));
        if duration > 0.0 {
            let end = start + duration;
            envelope.push(GainSegment {
                start,
                end,
                gain_start: start_gain,
                gain_end: target,
                curve: action.get("curve").cloned(),
            });
            envelope.push(GainSegment {
                start: end,
                end: f64::INFINITY,
                gain_start: target,
                gain_end: target,
                curve: None,
            });
        } else {
            envelope.push(GainSegment {
                start,
                end: f64::INFINITY,
                gain_start: target,
                gain_end: target,
                curve: None,
            });
        }
    }
    envelope.sort_by(|a, b| num_cmp(a.start, b.start));
    envelope
}

/// `action && action.t`：`action` 为假值时整个表达式的值就是 `action`。
fn action_t(action: &Value) -> Option<&Value> {
    if js_truthy(action) {
        action.get("t")
    } else {
        Some(action)
    }
}

fn measure_window(timeline: &[Value], threshold: f64) -> Measured {
    let play = timeline.iter().find(|action| {
        action.get("deck").and_then(Value::as_str) == Some("B")
            && action.get("op").and_then(Value::as_str) == Some("play")
    });
    let handoff = timeline
        .iter()
        .rfind(|action| action.get("op").and_then(Value::as_str) == Some("handoff"));
    let play_at = play.map_or(0.0, |play| to_number_opt(play.get("t"), 0.0));
    let handoff_at = handoff.map_or(play_at, |handoff| to_number_opt(handoff.get("t"), play_at));
    let mut starts = vec![play_at, handoff_at];
    let mut ends = vec![play_at, handoff_at];
    for action in timeline {
        let start = to_number_opt(action_t(action), f64::NAN);
        if !start.is_finite() {
            continue;
        }
        starts.push(start);
        let duration = max(0.0, n0(action.get("duration")) / 1000.0);
        if duration > 0.0 {
            ends.push(start + duration);
        }
    }
    let start_time = starts
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .fold(f64::INFINITY, f64::min);
    let end_time = ends
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .fold(f64::NEG_INFINITY, f64::max);
    let envelope_a = build_gain_envelope(timeline, "A");
    let envelope_b = build_gain_envelope(timeline, "B");
    let mut intervals: Vec<(f64, f64)> = Vec::new();
    let mut active_start: Option<f64> = None;
    let mut time = start_time;
    while time < end_time {
        let start = r3(time);
        let end = f64::min(end_time, start + SAMPLE_STEP);
        let midpoint = start + (end - start) / 2.0;
        let audible = gain_at_envelope(&envelope_a, midpoint) >= threshold
            && gain_at_envelope(&envelope_b, midpoint) >= threshold;
        if audible && active_start.is_none() {
            active_start = Some(start);
        }
        if !audible && active_start.is_some() {
            intervals.push((active_start.take().unwrap_or(0.0), start));
        }
        time += SAMPLE_STEP;
    }
    if let Some(start) = active_start {
        intervals.push((start, end_time));
    }
    intervals.sort_by(|a, b| num_cmp(b.1 - b.0, a.1 - a.0).then(num_cmp(a.0, b.0)));
    let longest = intervals.first().copied();
    let has_audible_window = longest.is_some();
    let audible_start = longest.map_or(handoff_at, |(start, _)| start);
    let audible_end = longest.map_or(audible_start, |(_, end)| end);
    let start = if has_audible_window {
        audible_start
    } else {
        handoff_at
    };
    let end = if has_audible_window {
        audible_end
    } else {
        start
    };
    Measured {
        pre_roll_duration: r3(max(0.0, start - play_at)),
        audible_overlap: r3(max(0.0, end - start)),
        audible_start: r3(start),
        audible_end: r3(end),
        handoff_offset: match handoff {
            Some(handoff) => handoff.get("t").cloned(),
            None => Some(nv(0.0)),
        },
    }
}

fn landing_diagnostics(timeline: &[Value], anchors: &Anchors) -> Landing {
    let handoff = timeline
        .iter()
        .rfind(|action| action.get("op").and_then(Value::as_str) == Some("handoff"));
    let plays: Vec<&Value> = timeline
        .iter()
        .filter(|action| {
            action.get("deck").and_then(Value::as_str) == Some("B")
                && action.get("op").and_then(Value::as_str) == Some("play")
                && handoff
                    .map(|handoff| n0(action.get("t")) <= n0(handoff.get("t")))
                    .unwrap_or(true)
        })
        .collect();
    let play = plays.last().copied();
    let requested_landing = anchors.b_anchor;
    let landing_offset = anchors
        .b_impact_offset
        .unwrap_or_else(|| nn(handoff.and_then(|handoff| handoff.get("t"))));
    let play_t = to_number_opt(play.and_then(|play| play.get("t")), f64::NEG_INFINITY);
    let rate = timeline
        .iter()
        .filter(|action| {
            action.get("deck").and_then(Value::as_str) == Some("B")
                && action.get("op").and_then(Value::as_str) == Some("rate")
                && to_number_opt(action.get("t"), f64::INFINITY) <= play_t
        })
        .map(|action| to_number_opt(action.get("value"), 1.0))
        .next_back()
        .map_or(1.0, |value| {
            if value == 0.0 || value.is_nan() {
                1.0
            } else {
                value
            }
        });
    let actual_landing = if landing_offset.is_finite() && play.is_some() {
        let play = play.unwrap_or(&EMPTY);
        to_number_opt(play.get("at"), f64::NAN)
            + (landing_offset - to_number_opt(play.get("t"), f64::NAN)) * rate
    } else if play.is_some() && handoff.is_some() {
        let play = play.unwrap_or(&EMPTY);
        let handoff = handoff.unwrap_or(&EMPTY);
        to_number_opt(play.get("at"), f64::NAN)
            + (to_number_opt(handoff.get("t"), f64::NAN) - to_number_opt(play.get("t"), f64::NAN))
    } else {
        f64::NAN
    };
    if !requested_landing.is_finite() || !actual_landing.is_finite() {
        return Landing {
            runway_available: false,
            landing_error: INVALID_LANDING_ERROR,
        };
    }
    let landing_error = r3(actual_landing - requested_landing);
    Landing {
        runway_available: to_number_opt(play.and_then(|play| play.get("at")), f64::NAN) >= 0.0
            && abs(landing_error) <= LANDING_TOLERANCE_SEC,
        landing_error,
    }
}

fn natural_entry_diagnostics(timeline: &[Value], natural_entry: f64, audible_at: f64) -> Landing {
    let plays: Vec<&Value> = timeline
        .iter()
        .filter(|action| {
            action.get("deck").and_then(Value::as_str) == Some("B")
                && action.get("op").and_then(Value::as_str) == Some("play")
                && to_number_opt(action.get("t"), f64::INFINITY) <= audible_at
        })
        .collect();
    let play = plays.last().copied();
    let play_t = to_number_opt(play.and_then(|play| play.get("t")), f64::NEG_INFINITY);
    let rate = timeline
        .iter()
        .filter(|action| {
            action.get("deck").and_then(Value::as_str) == Some("B")
                && action.get("op").and_then(Value::as_str) == Some("rate")
                && to_number_opt(action.get("t"), f64::INFINITY) <= play_t
        })
        .map(|action| to_number_opt(action.get("value"), 1.0))
        .next_back()
        .map_or(1.0, |value| {
            if value == 0.0 || value.is_nan() {
                1.0
            } else {
                value
            }
        });
    let actual = if play.is_some() && audible_at.is_finite() {
        let play = play.unwrap_or(&EMPTY);
        to_number_opt(play.get("at"), f64::NAN)
            + (audible_at - to_number_opt(play.get("t"), f64::NAN)) * rate
    } else {
        f64::NAN
    };
    if !natural_entry.is_finite() || !actual.is_finite() {
        return Landing {
            runway_available: false,
            landing_error: INVALID_LANDING_ERROR,
        };
    }
    let landing_error = r3(actual - natural_entry);
    Landing {
        runway_available: to_number_opt(play.and_then(|play| play.get("at")), f64::NAN) >= 0.0
            && abs(landing_error) <= LANDING_TOLERANCE_SEC,
        landing_error,
    }
}

// ===== profile 读取 =====

fn density_at(windows: &Value, time: f64) -> f64 {
    let list = arr(windows);
    let found = list
        .iter()
        .find(|window| time >= n0(window.get("start")) && time < n0(window.get("end")));
    if let Some(found) = found {
        return clamp01(n0(found.get("value")));
    }
    let mut sorted: Vec<&Value> = list.iter().collect();
    sorted.sort_by(|a, b| {
        num_cmp(
            abs(n0(a.get("start")) - time),
            abs(n0(b.get("start")) - time),
        )
    });
    match sorted.first() {
        Some(nearest) => clamp01(n0(nearest.get("value"))),
        None => 0.0,
    }
}

fn bars_in_range(profile: &Value, start: f64, end: f64) -> Vec<&Value> {
    prop_array(Some(profile), "bars")
        .iter()
        .filter(|bar| n0(bar.get("end")) > start && n0(bar.get("start")) < end)
        .collect()
}

fn texture_at(profile: &Value, start: f64, end: f64) -> Texture {
    let bars = bars_in_range(profile, start, end);
    let collect = |key: &str| -> Vec<f64> { bars.iter().map(|bar| nn(bar.get(key))).collect() };
    Texture {
        energy: clamp01(average(&collect("energy"))),
        low: clamp01(average(&collect("lowDensity"))),
        body: clamp01(average(&collect("bodyDensity"))),
        snap: clamp01(average(&collect("snapDensity"))),
    }
}

fn nearest_candidate<'a>(profile: &'a Value, role: &str, time: f64) -> Option<&'a Value> {
    let candidates = prop_array(Some(profile), "candidates");
    let mut items: Vec<&Value> = candidates
        .iter()
        .filter(|candidate| {
            candidate.get("role").and_then(Value::as_str) == Some(role)
                && nn(candidate.get("time")).is_finite()
        })
        .collect();
    items.sort_by(|a, b| num_cmp(abs(n0(a.get("time")) - time), abs(n0(b.get("time")) - time)));
    items.first().copied()
}

fn first_candidate(profile: &Value, predicate: impl Fn(&Value) -> bool) -> Option<&Value> {
    let candidates = prop_array(Some(profile), "candidates");
    let mut items: Vec<&Value> = candidates
        .iter()
        .filter(|candidate| nn(candidate.get("time")).is_finite() && predicate(candidate))
        .collect();
    items.sort_by(|a, b| {
        num_cmp(n0(b.get("confidence")), n0(a.get("confidence")))
            .then(num_cmp(n0(a.get("time")), n0(b.get("time"))))
    });
    items.first().copied()
}

/// `Number(downbeat && typeof downbeat === 'object' ? downbeat.time : downbeat)`。
fn downbeat_value(downbeat: &Value) -> f64 {
    if js_truthy(downbeat) && (downbeat.is_object() || downbeat.is_array()) {
        number_or_nan(downbeat.get("time"))
    } else {
        js_number(downbeat)
    }
}

fn nearest_downbeat_offset(profile: &Value, time: f64) -> f64 {
    let downbeats = prop_array(Some(profile), "downbeats");
    let offsets: Vec<f64> = downbeats
        .iter()
        .map(downbeat_value)
        .filter(|value| value.is_finite())
        .map(|value| abs(value - time))
        .collect();
    if offsets.is_empty() {
        return f64::NAN;
    }
    r3(offsets.iter().copied().fold(f64::INFINITY, f64::min))
}

fn bar_length(profile: &Value) -> f64 {
    let bars = prop_array(Some(profile), "bars");
    let first = bars
        .iter()
        .find(|bar| n0(bar.get("end")) > n0(bar.get("start")));
    match first {
        Some(first) => r3(n0(first.get("end")) - n0(first.get("start"))),
        None => max(1.0, to_number_opt(profile.get("gridStep"), 0.5) * 4.0),
    }
}

fn pick_anchors(from: &Value, to: &Value, opts: &Value) -> Anchors {
    let section_choice = opts.get("sectionChoice");
    let from_cue = from.get("cuePoints");
    let to_cue = to.get("cuePoints");
    let hook = first_candidate(to, |candidate| {
        candidate.get("role").and_then(Value::as_str) == Some("entry")
            && matches!(
                candidate.get("type").and_then(Value::as_str),
                Some("hook") | Some("chorus")
            )
    });
    let intro = first_candidate(to, |candidate| {
        candidate.get("role").and_then(Value::as_str) == Some("entry")
            && candidate.get("type").and_then(Value::as_str) == Some("intro")
    });
    let a_exit_fallback = to_number_opt(
        prop(from_cue, "outroStart"),
        max(0.0, nn(from.get("duration")) - 16.0),
    );
    // JS 侧是 `toNumber(sectionChoice.exit && sectionChoice.exit.time, fallback)`：
    // `exit` 为 `null` 时 `null && ...` 得到 `null`，`Number(null) === 0`；
    // 只有属性缺失（undefined）才走 fallback。原实现用 and_then 把两者折成 None，
    // 会把 `null` 误当 undefined，进而把 bassScore 等诊断算到别的锚点上。
    let a_exit = r3(match prop(section_choice, "exit") {
        Some(Value::Null) => 0.0,
        exit => to_number_opt(exit.and_then(|exit| exit.get("time")), a_exit_fallback),
    });
    let b_intro_fallback = to_number_opt(prop(to_cue, "introStart"), 0.0);
    // `firstCandidate` 找不到时返回 `null`：`null && intro.time` 是 `null` → 0。
    let b_intro = r3(match intro {
        Some(intro) => to_number_opt(intro.get("time"), b_intro_fallback),
        None => 0.0,
    });
    let section_entry = prop(section_choice, "entry");
    let hook_fallback = to_number_opt(prop(to_cue, "firstStrongDownbeat"), b_intro);
    // 同理 `toNumber(hook && hook.time, fallback)`：`hook` 为 `null` → 0。
    let hook_time = match hook {
        Some(hook) => to_number_opt(hook.get("time"), hook_fallback),
        None => 0.0,
    };
    let b_anchor_fallback =
        to_number_opt(section_entry.and_then(|entry| entry.get("time")), hook_time);
    // `toNumber(sectionEntry.resolvesTo && resolvesTo.time, fallback)`：
    // resolvesTo 为 `null` → 0，缺失 → fallback，`time: null` → 0。
    let b_anchor = r3(
        match section_entry.and_then(|entry| entry.get("resolvesTo")) {
            None => b_anchor_fallback,
            Some(Value::Null) => 0.0,
            Some(resolves_to) => to_number_opt(resolves_to.get("time"), b_anchor_fallback),
        },
    );
    let b_start = r3(max(0.0, min(b_intro, b_anchor)));
    let bar = bar_length(from);
    let a_downbeat_offset = nearest_downbeat_offset(from, a_exit);
    let b_downbeat_offset = nearest_downbeat_offset(to, b_anchor);
    let measured_offsets: Vec<f64> = [a_downbeat_offset, b_downbeat_offset]
        .into_iter()
        .filter(|value| value.is_finite())
        .collect();
    Anchors {
        a_exit,
        b_start,
        b_anchor,
        bar_length: bar,
        a_downbeat_offset,
        b_downbeat_offset,
        downbeat_offset: if measured_offsets.len() == 2 {
            f64::max(measured_offsets[0], measured_offsets[1])
        } else {
            f64::NAN
        },
        b_impact_offset: None,
    }
}

fn tempo_family_assessment(first_bpm: Option<&Value>, second_bpm: Option<&Value>) -> Tempo {
    let bpm_a = max(0.0, n0(first_bpm));
    let bpm_b = max(0.0, n0(second_bpm));
    if bpm_a.partial_cmp(&0.0) != Some(Ordering::Greater)
        || bpm_b.partial_cmp(&0.0) != Some(Ordering::Greater)
    {
        return Tempo {
            bpm_a,
            bpm_b,
            normalized_bpm_b: bpm_b,
            tempo_scale: 1.0,
            tempo_family_delta: 1.0,
            passive_tempo_delta: 1.0,
            relative_tempo_delta: 1.0,
            target_playback_rate: 1.0,
            tempo_lock_available: false,
        };
    }
    let mut matches: Vec<(f64, f64, f64)> = [1.0, 0.5, 2.0]
        .into_iter()
        .map(|scale| {
            let normalized = bpm_b * scale;
            (
                scale,
                normalized,
                abs(bpm_a - normalized) / max(bpm_a, normalized),
            )
        })
        .collect();
    matches.sort_by(|a, b| num_cmp(a.2, b.2).then(num_cmp(abs(1.0 - a.0), abs(1.0 - b.0))));
    let (scale, normalized_bpm_b, delta) = matches[0];
    let requested_rate = bpm_a / max(normalized_bpm_b, 1.0);
    let tempo_lock_available = (0.94..=1.06).contains(&requested_rate);
    let target_playback_rate = if tempo_lock_available {
        r3(requested_rate)
    } else {
        1.0
    };
    let direct_tempo_delta = abs(bpm_a - bpm_b) / max(bpm_a, bpm_b);
    let passive_tempo_delta = if scale == 1.0 || abs(target_playback_rate - 1.0) <= 0.001 {
        delta
    } else {
        direct_tempo_delta
    };
    Tempo {
        bpm_a,
        bpm_b,
        normalized_bpm_b: r3(normalized_bpm_b),
        tempo_scale: scale,
        tempo_family_delta: r3(delta),
        passive_tempo_delta: r3(passive_tempo_delta),
        relative_tempo_delta: r3(passive_tempo_delta),
        target_playback_rate,
        tempo_lock_available,
    }
}

fn common_scores(from: &Value, to: &Value, anchors: &Anchors) -> Scores {
    let from_windows = from.get("windows");
    let to_windows = to.get("windows");
    let a_energy = density_at(
        &and_prop_opt(from_windows, "energy")
            .cloned()
            .unwrap_or(EMPTY),
        anchors.a_exit,
    );
    let b_energy = density_at(
        &and_prop_opt(to_windows, "energy").cloned().unwrap_or(EMPTY),
        anchors.b_anchor,
    );
    let a_bass = density_at(
        &and_prop_opt(from_windows, "bass").cloned().unwrap_or(EMPTY),
        anchors.a_exit,
    );
    let b_bass = density_at(
        &and_prop_opt(to_windows, "bass").cloned().unwrap_or(EMPTY),
        anchors.b_start,
    );
    let tempo = tempo_family_assessment(from.get("bpm"), to.get("bpm"));
    let bpm_diff = if tempo.passive_tempo_delta == tempo.tempo_family_delta {
        abs(tempo.bpm_a - tempo.normalized_bpm_b)
    } else {
        abs(tempo.bpm_a - tempo.bpm_b)
    };
    let beat_score = if anchors.downbeat_offset.is_finite() {
        1.0 - min(
            1.0,
            anchors.downbeat_offset / max(anchors.bar_length / 2.0, 0.001),
        )
    } else {
        0.5
    };
    let energy_score = 1.0 - min(1.0, abs(a_energy - b_energy) / 0.65);
    let bass_score = 1.0 - min(1.0, max(0.0, a_bass + b_bass - 0.88) / 0.7);
    let bpm_score = 1.0 - min(1.0, bpm_diff / 18.0);
    let outro_texture = texture_at(from, anchors.a_exit, nn(from.get("duration")) + 0.001);
    let intro_texture = texture_at(to, anchors.b_start, anchors.b_start + 12.0);
    let exit_candidate = nearest_candidate(from, "exit", anchors.a_exit);
    let outro_length_score = clamp01((n0(from.get("duration")) - anchors.a_exit) / 16.0);
    let outro_confidence = clamp01(n0(
        exit_candidate.and_then(|candidate| candidate.get("confidence"))
    ));
    let outro_completeness = clamp01(
        outro_length_score * 0.45 + outro_confidence * 0.35 + (1.0 - outro_texture.energy) * 0.2,
    );
    let b_intro_aggression =
        clamp01(intro_texture.energy * 0.55 + intro_texture.low * 0.25 + intro_texture.snap * 0.2);
    let style_texture_distance = clamp01(
        average(&[
            abs(outro_texture.energy - intro_texture.energy),
            abs(outro_texture.low - intro_texture.low),
            abs(outro_texture.body - intro_texture.body),
            abs(outro_texture.snap - intro_texture.snap),
        ]) / 0.7,
    );
    Scores {
        a_energy,
        b_energy,
        a_bass,
        b_bass,
        beat_score,
        energy_score,
        bass_score,
        bpm_score,
        outro_completeness,
        b_intro_aggression,
        style_texture_distance,
    }
}

// ===== 候选构造 =====

macro_rules! act {
    ($($key:expr => $value:expr),* $(,)?) => {
        obj(vec![$(($key, $value)),*])
    };
}

fn reason_list(items: &[&str]) -> Value {
    Value::Array(items.iter().map(|item| sv(item)).collect())
}

fn risk_list(items: &[&str]) -> Vec<Value> {
    items.iter().map(|item| sv(item)).collect()
}

#[allow(clippy::too_many_arguments)]
fn base_candidate(
    recipe: &'static str,
    score: f64,
    confidence: f64,
    reason: Value,
    risks: Vec<Value>,
    anchors: Anchors,
    timeline: Vec<Value>,
    window_meta: Vec<(&'static str, Value)>,
    natural_entry: Option<(f64, f64)>,
) -> Candidate {
    let landing = match natural_entry {
        Some((natural, audible_at)) => natural_entry_diagnostics(&timeline, natural, audible_at),
        None => landing_diagnostics(&timeline, &anchors),
    };
    let measured = measure_window(&timeline, WINDOW_THRESHOLD);
    Candidate {
        recipe,
        score: r3(score),
        confidence: r3(confidence),
        reason,
        risks,
        anchors,
        anchor_extras: Vec::new(),
        timeline,
        window_meta,
        fallback_timeline: None,
        fallback_recipe: None,
        top_extras: Vec::new(),
        runway_available: landing.runway_available,
        landing_error: landing.landing_error,
        measured,
    }
}

fn clean_boundary_timing(exit: Option<&Value>) -> (&'static str, f64, f64) {
    let kind = string_or_fallback(prop(exit, "type"), "").to_lowercase();
    match kind.as_str() {
        "natural-tail" => ("a-tail-release", 0.6, 0.0),
        "release" | "outro" => ("a-tail-release", 0.45, 0.0),
        "post-hook-boundary" => ("short-breath", 0.08, 0.18),
        _ => ("dry-downbeat", 0.08, 0.0),
    }
}

fn make_clean_boundary_handoff(
    anchors: &Anchors,
    scores: &Scores,
    section_choice: Option<&Value>,
) -> Candidate {
    let entry = prop(section_choice, "entry");
    let (variant, tail, breath) = clean_boundary_timing(prop(section_choice, "exit"));
    let audible_at = r3(tail + breath);
    let natural_entry = max(
        0.0,
        to_number_opt(prop(entry, "playFrom"), n0(prop(entry, "time"))),
    );
    let pre_roll = min(min(0.25, audible_at), natural_entry);
    let play_at = r3(audible_at - pre_roll);
    let source_at = r3(natural_entry - pre_roll);
    let handoff_at = r3(audible_at + 0.12);
    let timeline = vec![
        act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("play"), "at" => nv(source_at), "volume" => nv(0.0)),
        act!("t" => nv(0.0), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(js_round(tail * 1000.0)), "curve" => sv("equal-power-out")),
        act!("t" => nv(audible_at), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(1.0), "duration" => nv(120.0), "curve" => sv("equal-power-in")),
        act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
    ];
    let mut candidate = base_candidate(
        "clean-boundary-handoff",
        0.68 + scores.beat_score * 0.12 + scores.energy_score * 0.08,
        0.88,
        sv("A completes before B begins at its natural source boundary"),
        Vec::new(),
        anchors.clone(),
        timeline,
        vec![
            ("transitionStart", nv(0.0)),
            ("landingMode", sv("natural-entry")),
            ("naturalEntry", nv(natural_entry)),
            ("naturalEntryAudibleAt", nv(audible_at)),
            ("variant", sv(variant)),
            ("aOnlyTailDuration", nv(tail)),
            ("breathDuration", nv(breath)),
            ("actualTwoDeckOverlap", nv(0.0)),
            ("preRollDuration", nv(r3(pre_roll))),
        ],
        Some((natural_entry, audible_at)),
    );
    candidate.anchor_extras = vec![
        ("bStart", nv(source_at)),
        ("bAnchor", nv(natural_entry)),
        ("lead", nv(0.0)),
    ];
    candidate.top_extras = vec![("variant", sv(variant))];
    candidate
}

fn aligned_b_start(anchors: &Anchors, play_at: f64, handoff_at: f64) -> f64 {
    max(
        0.0,
        r3(t0(anchors.b_anchor) - (t0(handoff_at) - t0(play_at))),
    )
}

fn make_long_blend(anchors: &Anchors, scores: &Scores) -> Candidate {
    let lead = 8.0;
    let handoff_at = 2.6;
    let b_start = aligned_b_start(anchors, -lead, handoff_at);
    let score = 0.28
        + scores.beat_score * 0.28
        + scores.energy_score * 0.18
        + scores.bass_score * 0.18
        + scores.bpm_score * 0.08;
    let mut risk_items: Vec<&str> = Vec::new();
    if scores.bass_score < 0.45 {
        risk_items.push("bass overlap needs eq");
    }
    let mut candidate = base_candidate(
        "intro-outro-long-blend",
        score,
        min(0.9, score + 0.04),
        reason_list(&[
            "A outro supports longer bed",
            "B intro can enter before anchor",
        ]),
        risk_list(&risk_items),
        anchors.clone(),
        vec![
            act!("t" => nv(-lead), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(-lead), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.58), "duration" => nv(5200.0)),
            act!("t" => nv(-4.5), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("highpass"), "value" => nv(650.0), "duration" => nv(2600.0)),
            act!("t" => nv(-2.4), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(4800.0), "curve" => sv("equal-power-out")),
            act!("t" => nv(-2.0), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.72), "duration" => nv(3000.0)),
            act!("t" => nv(-1.2), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.82), "duration" => nv(1400.0)),
            act!("t" => nv(0.0), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("none"), "value" => nv(0.0), "duration" => nv(900.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
        Vec::new(),
        None,
    );
    candidate.anchor_extras = vec![("bStart", nv(b_start)), ("lead", nv(lead))];
    candidate
}

fn make_filtered_pickup(
    anchors: &Anchors,
    scores: &Scores,
    route: &str,
    assessment: &Assessment,
) -> Candidate {
    let short_route = route == "late-contrast-rise";
    let lead = if short_route { 2.8 } else { 4.0 };
    let handoff_at = if short_route { 0.6 } else { 2.2 };
    let b_start = aligned_b_start(anchors, -lead, handoff_at);
    let bpm_a = assessment.tempo.bpm_a;
    let score = 0.34
        + scores.beat_score * 0.3
        + scores.energy_score * 0.18
        + scores.bass_score * 0.12
        + scores.bpm_score * 0.06;
    let mut risk_items: Vec<&str> = Vec::new();
    if scores.energy_score < 0.35 {
        risk_items.push("noticeable energy change");
    }
    let timeline = if short_route {
        vec![
            act!("t" => nv(-lead), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(-lead), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("highpass"), "value" => nv(900.0), "duration" => nv(1300.0)),
            act!("t" => nv(-2.6), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(1.0), "duration" => nv(2500.0), "curve" => sv("equal-power-in")),
            act!("t" => nv(-1.7), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.35), "duration" => nv(900.0)),
            act!("t" => nv(-1.5), "deck" => sv("A"), "op" => sv("duck"), "bpm" => nv(bpm_a), "depth" => nv(0.32), "pulses" => nv(4.0), "beats" => nv(1.0), "attack" => nv(18.0), "hold" => nv(65.0), "release" => nv(130.0)),
            act!("t" => nv(-0.7), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(1000.0), "curve" => sv("equal-power-out")),
            act!("t" => nv(-0.6), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.8), "duration" => nv(700.0)),
            act!("t" => nv(-0.5), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("none"), "value" => nv(0.0), "duration" => nv(800.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ]
    } else {
        vec![
            act!("t" => nv(-lead), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(-lead), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("highpass"), "value" => nv(900.0), "duration" => nv(1800.0)),
            act!("t" => nv(-3.6), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.72), "duration" => nv(2600.0)),
            act!("t" => nv(-2.2), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.35), "duration" => nv(1300.0)),
            act!("t" => nv(-2.0), "deck" => sv("A"), "op" => sv("duck"), "bpm" => nv(bpm_a), "depth" => nv(0.26), "pulses" => nv(4.0), "beats" => nv(1.0), "attack" => nv(18.0), "hold" => nv(65.0), "release" => nv(140.0)),
            act!("t" => nv(-0.4), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.8), "duration" => nv(900.0)),
            act!("t" => nv(0.0), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("none"), "value" => nv(0.0), "duration" => nv(900.0)),
            act!("t" => nv(1.1), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(1000.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ]
    };
    let mut candidate = base_candidate(
        "filtered-pickup",
        score,
        min(0.92, score + 0.05),
        reason_list(&[
            "B pickup is filtered before downbeat",
            "A low end clears before handoff",
        ]),
        risk_list(&risk_items),
        anchors.clone(),
        timeline,
        Vec::new(),
        None,
    );
    candidate.anchor_extras = vec![("bStart", nv(b_start)), ("lead", nv(lead))];
    candidate
}

fn make_bass_handoff(anchors: &Anchors, scores: &Scores, assessment: &Assessment) -> Candidate {
    let lead = 5.2;
    let handoff_at = 1.8;
    let b_start = aligned_b_start(anchors, -lead, handoff_at);
    let bpm_a = assessment.tempo.bpm_a;
    let score = 0.3
        + scores.beat_score * 0.28
        + scores.bass_score * 0.24
        + scores.energy_score * 0.12
        + scores.bpm_score * 0.06;
    let mut risk_items: Vec<&str> = Vec::new();
    if scores.a_bass > 0.65 && scores.b_bass > 0.55 {
        risk_items.push("requires bass swap");
    }
    let mut candidate = base_candidate(
        "bass-eq-handoff",
        score,
        min(0.88, score + 0.03),
        reason_list(&[
            "bass is exchanged instead of stacked",
            "handoff lands near downbeat",
        ]),
        risk_list(&risk_items),
        anchors.clone(),
        vec![
            act!("t" => nv(-lead), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(-lead), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.15), "duration" => nv(0.0)),
            act!("t" => nv(-4.8), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.68), "duration" => nv(2600.0)),
            act!("t" => nv(-2.6), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.18), "duration" => nv(1800.0)),
            act!("t" => nv(-2.2), "deck" => sv("A"), "op" => sv("duck"), "bpm" => nv(bpm_a), "depth" => nv(0.3), "pulses" => nv(4.0), "beats" => nv(1.0), "attack" => nv(16.0), "hold" => nv(70.0), "release" => nv(145.0)),
            act!("t" => nv(-1.0), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.92), "duration" => nv(1100.0)),
            act!("t" => nv(0.3), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(1200.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
        Vec::new(),
        None,
    );
    candidate.anchor_extras = vec![("bStart", nv(b_start)), ("lead", nv(lead))];
    candidate
}

fn safety_fallback(anchors: &Anchors) -> Vec<Value> {
    safety_timeline(t0(anchors.b_anchor), "short", Some(3.4)).timeline
}

fn make_spectral_emergence(
    anchors: &Anchors,
    scores: &Scores,
    assessment: &Assessment,
) -> Candidate {
    let play_at = -7.2;
    let handoff_at = 1.0;
    let rate = assessment.tempo.target_playback_rate;
    let bpm_a = assessment.tempo.bpm_a;
    let b_start = max(0.0, r3(anchors.b_anchor - (handoff_at - play_at) * rate));
    let score = 0.44
        + scores.beat_score * 0.12
        + scores.energy_score * 0.08
        + scores.bass_score * 0.08
        + scores.outro_completeness * 0.08
        + assessment.musical.musical_compatibility * 0.14
        - scores.style_texture_distance * 0.05;
    let timeline = vec![
        act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("rate"), "value" => nv(rate), "duration" => nv(0.0)),
        act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
        act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("spectrum"), "low" => nv(0.82), "mid" => nv(0.18), "high" => nv(0.12), "duration" => nv(0.0)),
        act!("t" => nv(play_at + 0.2), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.58), "duration" => nv(2400.0), "curve" => sv("equal-power-in")),
        act!("t" => nv(-4.8), "deck" => sv("B"), "op" => sv("spectrum"), "low" => nv(0.86), "mid" => nv(0.58), "high" => nv(0.42), "duration" => nv(1900.0)),
        act!("t" => nv(-3.2), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.82), "duration" => nv(1800.0), "curve" => sv("equal-power-in")),
        act!("t" => nv(-2.2), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.18), "duration" => nv(1400.0)),
        act!("t" => nv(-2.0), "deck" => sv("A"), "op" => sv("duck"), "bpm" => nv(bpm_a), "depth" => nv(0.26), "pulses" => nv(4.0), "beats" => nv(1.0), "attack" => nv(18.0), "hold" => nv(65.0), "release" => nv(140.0)),
        act!("t" => nv(-0.8), "deck" => sv("B"), "op" => sv("spectrum"), "low" => nv(1.0), "mid" => nv(1.0), "high" => nv(1.0), "duration" => nv(900.0)),
        act!("t" => nv(-1.8), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(2800.0), "curve" => sv("equal-power-out")),
        act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("rate"), "value" => nv(1.0), "duration" => nv(2400.0)),
        act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
    ];
    let mut candidate = base_candidate(
        "spectral-emergence",
        score,
        min(0.94, score + 0.06),
        reason_list(&[
            "B groove emerges before its melody",
            "three spectrum stages preserve body before the full reveal",
        ]),
        Vec::new(),
        anchors.clone(),
        timeline,
        Vec::new(),
        None,
    );
    candidate.anchor_extras = vec![("bStart", nv(b_start)), ("lead", nv(-play_at))];
    candidate.fallback_timeline = Some(safety_fallback(anchors));
    candidate
}

fn make_quick_fade(anchors: &Anchors, scores: &Scores) -> Candidate {
    let lead = 2.6;
    let handoff_at = 1.0;
    let b_start = aligned_b_start(anchors, -lead, handoff_at);
    let score =
        0.24 + scores.beat_score * 0.32 + scores.energy_score * 0.16 + scores.bpm_score * 0.1;
    let mut candidate = base_candidate(
        "quick-safe-fade",
        score,
        min(0.78, score),
        reason_list(&["fallback when longer overlap is risky"]),
        risk_list(&["short transition"]),
        anchors.clone(),
        vec![
            act!("t" => nv(-lead), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(-lead), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.76), "duration" => nv(1800.0)),
            act!("t" => nv(-0.6), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.2), "duration" => nv(800.0)),
            act!("t" => nv(0.3), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(600.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
        Vec::new(),
        None,
    );
    candidate.anchor_extras = vec![("bStart", nv(b_start)), ("lead", nv(lead))];
    candidate
}

fn make_echo_out(anchors: &Anchors, scores: &Scores, assessment: &Assessment) -> Candidate {
    let play_at = -2.8;
    let handoff_at = 1.8;
    let b_start = aligned_b_start(anchors, play_at, handoff_at);
    let bpm_a = assessment.tempo.bpm_a;
    let fallback = safety_timeline(t0(anchors.b_anchor), "short", Some(3.4));
    let score = 0.4
        + scores.beat_score * 0.16
        + scores.energy_score * 0.08
        + scores.outro_completeness * 0.12
        + (1.0 - scores.style_texture_distance) * 0.04;
    let mut candidate = base_candidate(
        "echo-out",
        score,
        min(0.9, score + 0.08),
        reason_list(&[
            "A echo tail masks the dry cut",
            "B enters on a protected short runway",
        ]),
        Vec::new(),
        anchors.clone(),
        vec![
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.15), "duration" => nv(0.0)),
            act!("t" => nv(-1.4), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(1.0), "duration" => nv(1600.0), "curve" => sv("equal-power-in")),
            act!("t" => nv(-2.0), "deck" => sv("A"), "op" => sv("echo"), "enabled" => Value::Bool(true), "bpm" => nv(bpm_a), "delayBeats" => nv(0.5), "feedback" => nv(0.56), "wet" => nv(0.34), "duration" => nv(180.0)),
            act!("t" => nv(-1.4), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.45), "duration" => nv(600.0)),
            act!("t" => nv(-1.2), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.32), "duration" => nv(1400.0), "curve" => sv("equal-power-out")),
            act!("t" => nv(-0.4), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(1.0), "duration" => nv(800.0)),
            act!("t" => nv(0.2), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(1400.0), "curve" => sv("equal-power-out")),
            act!("t" => nv(0.7), "deck" => sv("A"), "op" => sv("echo"), "enabled" => Value::Bool(false), "bpm" => nv(bpm_a), "delayBeats" => nv(0.5), "feedback" => nv(0.56), "wet" => nv(0.34), "duration" => nv(160.0), "tailMs" => nv(1200.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
        Vec::new(),
        None,
    );
    candidate.anchor_extras = vec![("bStart", nv(b_start)), ("lead", nv(2.8))];
    candidate.fallback_timeline = Some(fallback.timeline);
    candidate
}

fn make_source_loop_roll(anchors: &Anchors, scores: &Scores, assessment: &Assessment) -> Candidate {
    let play_at = -3.2;
    let handoff_at = 0.8;
    let b_start = aligned_b_start(anchors, play_at, handoff_at);
    let loop_start = max(0.0, r3(anchors.a_exit - 4.0));
    let bpm_a = assessment.tempo.bpm_a;
    let score =
        0.36 + scores.beat_score * 0.18 + scores.energy_score * 0.12 + scores.bpm_score * 0.08;
    let mut candidate = base_candidate(
        "source-loop-roll",
        score,
        min(0.86, score + 0.08),
        reason_list(&[
            "A source phrase tightens over three stages",
            "slip release preserves the original song position",
        ]),
        risk_list(&["requires stable source looping"]),
        anchors.clone(),
        vec![
            act!("t" => nv(-4.0), "deck" => sv("A"), "op" => sv("loop"), "enabled" => Value::Bool(true), "startAt" => nv(loop_start), "bpm" => nv(bpm_a), "loopBeats" => nv(4.0), "slip" => Value::Bool(true)),
            act!("t" => nv(-3.2), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(-3.2), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.12), "duration" => nv(0.0)),
            act!("t" => nv(-3.0), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.72), "duration" => nv(2400.0), "curve" => sv("equal-power-in")),
            act!("t" => nv(-2.4), "deck" => sv("A"), "op" => sv("loop"), "enabled" => Value::Bool(true), "startAt" => nv(loop_start), "bpm" => nv(bpm_a), "loopBeats" => nv(2.0), "slip" => Value::Bool(true)),
            act!("t" => nv(-1.2), "deck" => sv("A"), "op" => sv("loop"), "enabled" => Value::Bool(true), "startAt" => nv(loop_start), "bpm" => nv(bpm_a), "loopBeats" => nv(1.0), "slip" => Value::Bool(true)),
            act!("t" => nv(-1.0), "deck" => sv("A"), "op" => sv("duck"), "bpm" => nv(bpm_a), "depth" => nv(0.36), "pulses" => nv(4.0), "beats" => nv(0.5), "attack" => nv(12.0), "hold" => nv(55.0), "release" => nv(100.0)),
            act!("t" => nv(-0.6), "deck" => sv("A"), "op" => sv("loop"), "enabled" => Value::Bool(false), "slip" => Value::Bool(true)),
            act!("t" => nv(-0.5), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(700.0), "curve" => sv("equal-power-out")),
            act!("t" => nv(-0.4), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(1.0), "duration" => nv(700.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
        vec![("audibleStart", nv(-4.0)), ("preRollDuration", nv(0.0))],
        None,
    );
    candidate.anchor_extras = vec![("bStart", nv(b_start)), ("lead", nv(4.0))];
    candidate.fallback_timeline = Some(safety_fallback(anchors));
    candidate
}

fn make_hook_teaser(anchors: &Anchors, scores: &Scores, assessment: &Assessment) -> Candidate {
    let final_play_at = -3.2;
    let handoff_at = 0.8;
    let b_start = aligned_b_start(anchors, final_play_at, handoff_at);
    let teaser_at = max(0.0, r3(anchors.b_anchor));
    let bpm_a = assessment.tempo.bpm_a;
    let score = 0.38
        + scores.beat_score * 0.12
        + scores.energy_score * 0.08
        + assessment.musical.musical_compatibility * 0.14;
    let mut candidate = base_candidate(
        "hook-teaser",
        score,
        min(0.88, score + 0.08),
        reason_list(&[
            "B hook is previewed before its phrase-aligned landing",
            "the teaser clears before the final entry",
        ]),
        risk_list(&["requires a trusted isolated hook"]),
        anchors.clone(),
        vec![
            act!("t" => nv(-7.0), "deck" => sv("B"), "op" => sv("play"), "at" => nv(teaser_at), "volume" => nv(0.0)),
            act!("t" => nv(-6.8), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("highpass"), "value" => nv(1200.0), "duration" => nv(0.0)),
            act!("t" => nv(-7.0), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.32), "duration" => nv(260.0)),
            act!("t" => nv(-5.8), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(320.0)),
            act!("t" => nv(-5.4), "deck" => sv("B"), "op" => sv("stop")),
            act!("t" => nv(final_play_at), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(final_play_at), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.12), "duration" => nv(0.0)),
            act!("t" => nv(-3.0), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.78), "duration" => nv(2400.0), "curve" => sv("equal-power-in")),
            act!("t" => nv(-1.8), "deck" => sv("A"), "op" => sv("duck"), "bpm" => nv(bpm_a), "depth" => nv(0.28), "pulses" => nv(4.0), "beats" => nv(1.0), "attack" => nv(18.0), "hold" => nv(60.0), "release" => nv(130.0)),
            act!("t" => nv(-0.7), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.2), "duration" => nv(600.0)),
            act!("t" => nv(-0.5), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("none"), "value" => nv(0.0), "duration" => nv(600.0)),
            act!("t" => nv(-0.4), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(1.0), "duration" => nv(700.0)),
            act!("t" => nv(-0.3), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(700.0), "curve" => sv("equal-power-out")),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
        vec![("audibleStart", nv(-7.0)), ("preRollDuration", nv(0.0))],
        None,
    );
    candidate.anchor_extras = vec![("bStart", nv(b_start)), ("lead", nv(7.0))];
    candidate.fallback_timeline = Some(safety_fallback(anchors));
    candidate
}

fn make_harmonic_double_drop(
    anchors: &Anchors,
    scores: &Scores,
    assessment: &Assessment,
) -> Candidate {
    let play_at = -1.6;
    let handoff_at = 0.6;
    let b_start = aligned_b_start(anchors, play_at, handoff_at);
    let bpm_a = assessment.tempo.bpm_a;
    let score = 0.42
        + scores.beat_score * 0.12
        + scores.energy_score * 0.1
        + assessment.musical.musical_compatibility * 0.18;
    let mut candidate = base_candidate(
        "harmonic-double-drop",
        score,
        min(0.94, score + 0.08),
        reason_list(&[
            "A and B land together on a tightly matched hook",
            "kick ducking protects the double drop",
        ]),
        risk_list(&["high impact recipe"]),
        anchors.clone(),
        vec![
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.08), "duration" => nv(0.0)),
            act!("t" => nv(-1.3), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.82), "duration" => nv(900.0), "curve" => sv("equal-power-in")),
            act!("t" => nv(-0.8), "deck" => sv("A"), "op" => sv("duck"), "bpm" => nv(bpm_a), "depth" => nv(0.42), "pulses" => nv(4.0), "beats" => nv(0.5), "attack" => nv(10.0), "hold" => nv(55.0), "release" => nv(95.0)),
            act!("t" => nv(-0.45), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.18), "duration" => nv(320.0)),
            act!("t" => nv(-0.2), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(1.0), "duration" => nv(320.0)),
            act!("t" => nv(0.0), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(420.0), "curve" => sv("equal-power-out")),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
        Vec::new(),
        None,
    );
    candidate.anchor_extras = vec![("bStart", nv(b_start)), ("lead", nv(1.6))];
    candidate.fallback_timeline = Some(safety_fallback(anchors));
    candidate
}

fn make_tease_roll_double_drop(
    anchors: &Anchors,
    scores: &Scores,
    assessment: &Assessment,
) -> Candidate {
    let teaser_at = -7.2;
    let final_play_at = -1.6;
    let handoff_at = 0.6;
    let fake_out_ms = 140.0;
    let bpm_a = assessment.tempo.bpm_a;
    let four_beat_duration = 240.0 / max(bpm_a, 1.0);
    let loop_start = max(0.0, r3(anchors.a_exit - four_beat_duration));
    let b_start = max(0.0, r3(anchors.b_anchor - (0.0 - final_play_at)));
    let fallback_timeline = make_bass_handoff(anchors, scores, assessment).timeline;
    let score = 0.44
        + scores.beat_score * 0.14
        + scores.energy_score * 0.1
        + assessment.musical.musical_compatibility * 0.16;
    let mut tease_anchors = anchors.clone();
    tease_anchors.b_impact_offset = Some(0.0);
    let mut candidate = base_candidate(
        "tease-roll-double-drop",
        score,
        min(0.96, score + 0.08),
        reason_list(&[
            "B hook teaser previews the impact",
            "A source roll tightens into a protected double drop",
        ]),
        risk_list(&["high impact recipe"]),
        tease_anchors,
        vec![
            act!("t" => nv(teaser_at), "deck" => sv("B"), "op" => sv("play"), "at" => nv(anchors.b_anchor), "volume" => nv(0.0)),
            act!("t" => nv(teaser_at), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("highpass"), "value" => nv(1200.0), "duration" => nv(0.0)),
            act!("t" => nv(teaser_at), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.1), "duration" => nv(0.0)),
            act!("t" => nv(-7.0), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.32), "duration" => nv(220.0)),
            act!("t" => nv(-6.1), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(180.0)),
            act!("t" => nv(-5.8), "deck" => sv("B"), "op" => sv("stop")),
            act!("t" => nv(-4.0), "deck" => sv("A"), "op" => sv("loop"), "enabled" => Value::Bool(true), "startAt" => nv(loop_start), "bpm" => nv(bpm_a), "loopBeats" => nv(4.0), "slip" => Value::Bool(true)),
            act!("t" => nv(-2.0), "deck" => sv("A"), "op" => sv("loop"), "enabled" => Value::Bool(true), "startAt" => nv(loop_start), "bpm" => nv(bpm_a), "loopBeats" => nv(2.0), "slip" => Value::Bool(true)),
            act!("t" => nv(final_play_at), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(final_play_at), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("none"), "value" => nv(0.0), "duration" => nv(0.0)),
            act!("t" => nv(final_play_at), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.08), "duration" => nv(0.0)),
            act!("t" => nv(-1.0), "deck" => sv("A"), "op" => sv("loop"), "enabled" => Value::Bool(true), "startAt" => nv(loop_start), "bpm" => nv(bpm_a), "loopBeats" => nv(1.0), "slip" => Value::Bool(true)),
            act!("t" => nv(-0.5), "deck" => sv("A"), "op" => sv("loop"), "enabled" => Value::Bool(true), "startAt" => nv(loop_start), "bpm" => nv(bpm_a), "loopBeats" => nv(0.5), "slip" => Value::Bool(true)),
            act!("t" => nv(-0.14), "deck" => sv("A"), "op" => sv("loop"), "enabled" => Value::Bool(false), "slip" => Value::Bool(true)),
            act!("t" => nv(-0.14), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.08), "duration" => nv(0.0), "optionalWhenLate" => Value::Bool(true), "maxLateMs" => nv(60.0)),
            act!("t" => nv(0.0), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(0.0)),
            act!("t" => nv(0.0), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("none"), "value" => nv(0.0), "duration" => nv(0.0)),
            act!("t" => nv(0.0), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(1.0), "duration" => nv(0.0)),
            act!("t" => nv(0.0), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(1.0), "duration" => nv(0.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
        vec![
            ("audibleStart", nv(teaser_at)),
            ("preRollDuration", nv(0.0)),
        ],
        None,
    );
    candidate.anchor_extras = vec![
        ("bStart", nv(b_start)),
        ("lead", nv(7.2)),
        ("fakeOutMs", nv(fake_out_ms)),
        ("teaserUsed", Value::Bool(true)),
        ("bImpactOffset", nv(0.0)),
    ];
    candidate.fallback_timeline = Some(fallback_timeline);
    candidate.fallback_recipe = Some("bass-eq-handoff");
    candidate
}

// ===== 评估 =====

fn musical_assessment(from: &Value, to: &Value) -> Musical {
    let first = from.get("musicalProfile").filter(|value| js_truthy(value));
    let second = to.get("musicalProfile").filter(|value| js_truthy(value));
    let musical_evidence = first.is_some()
        && second.is_some()
        && n0(first.and_then(|value| value.get("confidence"))) >= 0.55
        && n0(second.and_then(|value| value.get("confidence"))) >= 0.55
        && n0(first.and_then(|value| value.get("noteCount"))) >= 12.0
        && n0(second.and_then(|value| value.get("noteCount"))) >= 12.0;
    let (compatibility, harmonic, key, melody, risks) = if musical_evidence {
        let comparison = compare_musical_profiles(first, second);
        let risks = comparison
            .get("risks")
            .filter(|value| value.is_array())
            .map(|value| arr(value).to_vec())
            .unwrap_or_default();
        (
            n0(comparison.get("score")),
            n0(comparison.get("harmonicSimilarity")),
            n0(comparison.get("keyCompatibility")),
            n0(comparison.get("melodySimilarity")),
            risks,
        )
    } else {
        (0.0, 0.0, 0.0, 0.0, Vec::new())
    };
    Musical {
        musical_evidence,
        musical_compatibility: compatibility,
        harmonic_similarity: harmonic,
        key_compatibility: key,
        melody_similarity: melody,
        musical_risks: risks,
    }
}

fn safety_assessment(
    from: &Value,
    to: &Value,
    section_choice: Option<&Value>,
    route_policy: Option<&Value>,
) -> Assessment {
    let entry = prop(section_choice, "entry");
    let exit = prop(section_choice, "exit");
    let exit_candidate = nearest_candidate(from, "exit", n0(prop(exit, "time")));
    let entry_source = string_or_fallback(prop(entry, "source"), "fallback");
    let entry_confidence = clamp01(n0(prop(entry, "confidence")));
    let entry_trusted = entry_source != "fallback" && entry_confidence >= 0.6;
    let exit_type_ref = first_truthy(
        prop(exit, "type"),
        exit_candidate.and_then(|candidate| candidate.get("type")),
    );
    let exit_type = string_or_fallback(exit_type_ref, "");
    let exit_source_ref = first_truthy(
        prop(exit, "source"),
        exit_candidate.and_then(|candidate| candidate.get("source")),
    );
    let exit_source = string_or_fallback(exit_source_ref, "");
    let exit_confidence_value = match prop(exit, "confidence") {
        Some(value) if !value.is_null() => Some(value),
        _ => exit_candidate.and_then(|candidate| candidate.get("confidence")),
    };
    let exit_confidence = clamp01(n0(exit_confidence_value));
    let exit_trusted = exit_confidence >= 0.72;
    let source_duration = max(0.0, n0(from.get("duration")));
    let exit_time = to_number_opt(
        prop(exit, "time"),
        n0(exit_candidate.and_then(|candidate| candidate.get("time"))),
    );
    let source_runway = max(0.0, source_duration - exit_time);
    let tempo = tempo_family_assessment(from.get("bpm"), to.get("bpm"));
    let from_grid = from.get("gridQuality");
    let to_grid = to.get("gridQuality");
    let from_downbeats = prop_array(Some(from), "downbeats");
    let to_downbeats = prop_array(Some(to), "downbeats");
    let from_bars = prop_array(Some(from), "bars");
    let to_bars = prop_array(Some(to), "bars");
    let from_downbeat_confidence = to_number_opt(
        prop(from_grid, "downbeatConfidence"),
        average(
            &from_downbeats
                .iter()
                .map(|beat| nn(beat.get("confidence")))
                .collect::<Vec<_>>(),
        ),
    );
    let to_downbeat_confidence = to_number_opt(
        prop(to_grid, "downbeatConfidence"),
        average(
            &to_downbeats
                .iter()
                .map(|beat| nn(beat.get("confidence")))
                .collect::<Vec<_>>(),
        ),
    );
    let from_bar_stability = to_number_opt(
        prop(from_grid, "beatStability"),
        average(
            &from_bars
                .iter()
                .map(|bar| nn(bar.get("beatStability")))
                .collect::<Vec<_>>(),
        ),
    );
    let to_bar_stability = to_number_opt(
        prop(to_grid, "beatStability"),
        average(
            &to_bars
                .iter()
                .map(|bar| nn(bar.get("beatStability")))
                .collect::<Vec<_>>(),
        ),
    );
    let from_downbeat_count = to_number_opt(
        prop(from_grid, "downbeatCount"),
        from_downbeats.len() as f64,
    );
    let to_downbeat_count =
        to_number_opt(prop(to_grid, "downbeatCount"), to_downbeats.len() as f64);
    let from_timing_stability = to_number_opt(prop(from_grid, "timingStability"), 1.0);
    let to_timing_stability = to_number_opt(prop(to_grid, "timingStability"), 1.0);
    let beat_grid_trusted = js_truthy(from)
        && js_truthy(to)
        && n0(from.get("gridStep")) > 0.0
        && n0(to.get("gridStep")) > 0.0
        && from_downbeat_count >= 4.0
        && to_downbeat_count >= 4.0
        && from_downbeat_confidence >= 0.65
        && to_downbeat_confidence >= 0.65
        && from_bar_stability >= 0.35
        && to_bar_stability >= 0.35
        && from_timing_stability >= 0.85
        && to_timing_stability >= 0.85;
    let relative_tempo_delta = tempo.relative_tempo_delta;
    let mut overlap_class = "short".to_string();
    if entry_trusted && beat_grid_trusted && relative_tempo_delta <= 0.08 {
        overlap_class = "long".to_string();
    } else if entry_trusted && relative_tempo_delta <= 0.15 {
        overlap_class = "medium".to_string();
    }
    let route = string_or_fallback(prop(route_policy, "route"), "");
    if route == "late-contrast-rise" || route == "terminal-rescue" {
        overlap_class = "short".to_string();
    } else if route == "late-contrast-release" && overlap_class == "long" {
        overlap_class = "medium".to_string();
    }
    let overlap_duration = match overlap_class.as_str() {
        "long" => 10.5,
        "medium" => 5.6,
        _ => 3.4,
    };
    Assessment {
        entry_source,
        entry_confidence: r3(entry_confidence),
        entry_trusted,
        exit_type,
        exit_source,
        exit_confidence: r3(exit_confidence),
        exit_trusted,
        source_runway: r3(source_runway),
        tempo: Tempo {
            bpm_a: r3(tempo.bpm_a),
            bpm_b: r3(tempo.bpm_b),
            normalized_bpm_b: tempo.normalized_bpm_b,
            tempo_scale: tempo.tempo_scale,
            tempo_family_delta: tempo.tempo_family_delta,
            passive_tempo_delta: tempo.passive_tempo_delta,
            relative_tempo_delta: tempo.relative_tempo_delta,
            target_playback_rate: tempo.target_playback_rate,
            tempo_lock_available: tempo.tempo_lock_available,
        },
        beat_grid_trusted,
        overlap_class,
        overlap_duration,
        musical: musical_assessment(from, to),
    }
}

fn safety_timeline(b_landing_at: f64, class: &str, duration: Option<f64>) -> SafetyExec {
    let fallback = match class {
        "long" => 10.5,
        "medium" => 5.6,
        _ => 3.4,
    };
    let duration = duration.map_or(fallback, |value| tn(value, fallback));
    let handoff_at = if class == "long" { 1.0 } else { 0.6 };
    let play_at = r3(handoff_at - duration);
    let requested_landing = t0(b_landing_at);
    let b_start = max(0.0, r3(requested_landing - duration));
    let actual_landing = r3(b_start + (handoff_at - play_at));
    let landing_error = r3(actual_landing - requested_landing);
    let runway_available = abs(landing_error) <= LANDING_TOLERANCE_SEC;
    let timeline = match class {
        "short" => vec![
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.15), "duration" => nv(0.0)),
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(1.0), "duration" => nv(js_round(duration * 1000.0)), "curve" => sv("equal-power-in")),
            act!("t" => nv(-1.6), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.5), "duration" => nv(700.0)),
            act!("t" => nv(play_at), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(js_round(duration * 1000.0)), "curve" => sv("equal-power-out")),
            act!("t" => nv(-0.8), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.85), "duration" => nv(700.0)),
            act!("t" => nv(0.0), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(1.0), "duration" => nv(300.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
        "medium" => vec![
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.12), "duration" => nv(0.0)),
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("highpass"), "value" => nv(850.0), "duration" => nv(0.0)),
            act!("t" => nv(play_at + 0.2), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(1.0), "duration" => nv(js_round((duration - 0.2) * 1000.0)), "curve" => sv("equal-power-in")),
            act!("t" => nv(-1.8), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.3), "duration" => nv(1000.0)),
            act!("t" => nv(-1.2), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("none"), "value" => nv(0.0), "duration" => nv(1000.0)),
            act!("t" => nv(play_at + 0.2), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(js_round((duration - 0.2) * 1000.0)), "curve" => sv("equal-power-out")),
            act!("t" => nv(-0.8), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(1.0), "duration" => nv(900.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
        _ => vec![
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("play"), "at" => nv(b_start), "volume" => nv(0.0)),
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(0.08), "duration" => nv(0.0)),
            act!("t" => nv(play_at), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("highpass"), "value" => nv(1100.0), "duration" => nv(0.0)),
            act!("t" => nv(play_at + 1.0), "deck" => sv("B"), "op" => sv("volume"), "value" => nv(1.0), "duration" => nv(js_round((duration - 1.0) * 1000.0)), "curve" => sv("equal-power-in")),
            act!("t" => nv(-2.0), "deck" => sv("A"), "op" => sv("filter"), "type" => sv("highpass"), "value" => nv(160.0), "duration" => nv(1600.0)),
            act!("t" => nv(-1.8), "deck" => sv("A"), "op" => sv("bass"), "value" => nv(0.24), "duration" => nv(1200.0)),
            act!("t" => nv(-1.2), "deck" => sv("B"), "op" => sv("filter"), "type" => sv("none"), "value" => nv(0.0), "duration" => nv(1100.0)),
            act!("t" => nv(play_at + 1.0), "deck" => sv("A"), "op" => sv("volume"), "value" => nv(0.0), "duration" => nv(js_round((duration - 1.0) * 1000.0)), "curve" => sv("equal-power-out")),
            act!("t" => nv(-0.8), "deck" => sv("B"), "op" => sv("bass"), "value" => nv(1.0), "duration" => nv(900.0)),
            act!("t" => nv(handoff_at), "deck" => sv("B"), "op" => sv("handoff")),
        ],
    };
    SafetyExec {
        lead: r3(-play_at),
        b_start,
        runway_available,
        landing_error,
        timeline,
    }
}

fn make_safety_long_blend(
    anchors: &Anchors,
    scores: &Scores,
    section_choice: Option<&Value>,
    from: &Value,
    to: &Value,
    route_policy: Option<&Value>,
) -> Candidate {
    let assessment = safety_assessment(from, to, section_choice, route_policy);
    let execution = safety_timeline(
        anchors.b_anchor,
        &assessment.overlap_class,
        Some(assessment.overlap_duration),
    );
    let lead = execution.lead;
    let b_start = execution.b_start;
    let score = 0.48
        + scores.bpm_score * 0.08
        + scores.beat_score * 0.05
        + scores.outro_completeness * 0.08
        - scores.b_intro_aggression * 0.04
        - scores.style_texture_distance * 0.03;
    let tier = prop(prop(section_choice, "evaluation"), "tier").and_then(Value::as_str);
    let mut risk_items: Vec<&str> = vec!["safety fallback"];
    if tier == Some("reject") {
        risk_items.push("masked rejected pair");
    }
    if scores.bass_score < 0.5 {
        risk_items.push("bass protected");
    }
    if scores.b_intro_aggression > 0.68 {
        risk_items.push("intro aggression masked");
    }
    if scores.style_texture_distance > 0.45 {
        risk_items.push("texture distance masked");
    }
    if !execution.runway_available {
        risk_items.push("insufficient B runway");
    }
    let mut candidate = base_candidate(
        "safety-long-blend",
        score,
        0.72,
        reason_list(&[
            "universal conservative blend for weak or rejected pairs",
            "B enters from intro or low-density start instead of hook",
            "low end is delayed to avoid bass collision",
        ]),
        risk_list(&risk_items),
        anchors.clone(),
        execution.timeline,
        vec![
            ("runwayAvailable", Value::Bool(execution.runway_available)),
            ("landingError", nv(execution.landing_error)),
        ],
        None,
    );
    candidate.anchor_extras = vec![
        ("bStart", nv(b_start)),
        ("lead", nv(lead)),
        ("runwayAvailable", Value::Bool(execution.runway_available)),
        ("landingError", nv(execution.landing_error)),
        ("safetyFallback", Value::Bool(true)),
    ];
    candidate
}

fn chosen_overlap(
    candidate: &Candidate,
    fallback_class: &str,
    fallback_duration: f64,
) -> (String, f64) {
    let timeline = &candidate.timeline;
    let handoff = timeline
        .iter()
        .rfind(|action| action.get("op").and_then(Value::as_str) == Some("handoff"));
    let plays: Vec<&Value> = timeline
        .iter()
        .filter(|action| {
            action.get("deck").and_then(Value::as_str) == Some("B")
                && action.get("op").and_then(Value::as_str) == Some("play")
                && handoff
                    .map(|handoff| n0(action.get("t")) <= n0(handoff.get("t")))
                    .unwrap_or(true)
        })
        .collect();
    let play = plays.last().copied();
    let duration = match (play, handoff) {
        (Some(play), Some(handoff)) => r3(n0(handoff.get("t")) - n0(play.get("t"))),
        _ => 0.0,
    };
    if duration.partial_cmp(&0.0) != Some(Ordering::Greater) {
        return (fallback_class.to_string(), fallback_duration);
    }
    let class = if duration <= 4.0 {
        "short"
    } else if duration <= 7.0 {
        "medium"
    } else {
        "long"
    };
    (class.to_string(), duration)
}

struct EligibilityContext<'a> {
    assessment: &'a Assessment,
    route: &'a str,
    scores: &'a Scores,
    severe_overlap_risk: bool,
    section_tier: Option<&'a str>,
    section_risks: &'a [String],
    entry_type: Option<&'a str>,
    recent_recipes: &'a [String],
    source_duration: f64,
}

#[derive(Clone, Copy)]
struct Eligibility {
    eligible: bool,
    reason: &'static str,
    preference: f64,
}

fn ineligible(reason: &'static str) -> Eligibility {
    Eligibility {
        eligible: false,
        reason,
        preference: 0.0,
    }
}

fn eligible_with(preference: f64) -> Eligibility {
    Eligibility {
        eligible: true,
        reason: "",
        preference,
    }
}

const EXIT_SAFE_TYPES: [&str; 4] = ["release", "phrase-boundary", "outro", "natural-tail"];
const CLIMAX_TYPES: [&str; 3] = ["hook", "chorus", "drop"];

fn recipe_eligibility(candidate: &Candidate, context: &EligibilityContext) -> Eligibility {
    let assessment = context.assessment;
    if !candidate.runway_available {
        return ineligible("insufficient B runway");
    }
    if context.route == "clean-boundary-handoff" && candidate.recipe != "clean-boundary-handoff" {
        return ineligible("clean route forbids foreground overlap");
    }
    match candidate.recipe {
        "clean-boundary-handoff" => {
            if context.route != "clean-boundary-handoff" {
                return ineligible("clean route is not selected");
            }
            let exit_type_lower = assessment.exit_type.to_lowercase();
            let clean_structure_boundary = assessment.exit_source == "structure"
                && assessment.exit_confidence >= 0.55
                && [
                    "cadence-boundary",
                    "post-hook-boundary",
                    "phrase-boundary",
                    "vocal-end-boundary",
                    "release",
                    "outro",
                    "natural-tail",
                ]
                .contains(&exit_type_lower.as_str());
            if !assessment.entry_trusted || !(assessment.exit_trusted || clean_structure_boundary) {
                return ineligible("entry or exit evidence is not trusted");
            }
            eligible_with(0.5)
        }
        "safety-long-blend" => ineligible("fallback only"),
        "intro-outro-long-blend" => {
            if !context.route.is_empty() && context.route != "structure-mix" {
                return ineligible("route requires shorter overlap");
            }
            if !assessment.entry_trusted {
                return ineligible("entry evidence is not trusted");
            }
            if !assessment.beat_grid_trusted {
                return ineligible("beat grid is not trusted");
            }
            if assessment.tempo.relative_tempo_delta > 0.08 {
                return ineligible("tempo delta exceeds long blend limit");
            }
            if assessment.overlap_class != "long" {
                return ineligible("long overlap is not available");
            }
            eligible_with(0.12)
        }
        "bass-eq-handoff" => {
            if context.route == "late-contrast-rise" || context.route == "terminal-rescue" {
                return ineligible("route requires a short protected handoff");
            }
            if !assessment.entry_trusted {
                return ineligible("entry evidence is not trusted");
            }
            if !assessment.beat_grid_trusted {
                return ineligible("beat grid is not trusted");
            }
            if assessment.tempo.relative_tempo_delta > 0.12 {
                return ineligible("tempo delta exceeds bass handoff limit");
            }
            if assessment.overlap_class == "short" {
                return ineligible("bass handoff needs medium runway");
            }
            eligible_with(if context.route == "late-contrast-release" {
                0.28
            } else {
                0.18
            })
        }
        "spectral-emergence" => {
            if context.route != "structure-mix" {
                return ineligible("route does not support a staged spectrum reveal");
            }
            if !assessment.entry_trusted || !assessment.exit_trusted {
                return ineligible("entry or exit evidence is not trusted");
            }
            if !EXIT_SAFE_TYPES.contains(&assessment.exit_type.as_str()) {
                return ineligible("exit is not a spectrum-safe release");
            }
            if !assessment.beat_grid_trusted
                || assessment.tempo.tempo_family_delta > 0.06
                || !assessment.tempo.tempo_lock_available
            {
                return ineligible("beat or tempo evidence is unsafe");
            }
            if !assessment.musical.musical_evidence
                || assessment.musical.musical_compatibility < 0.68
                || assessment.musical.key_compatibility < 0.58
            {
                return ineligible("musical commonality is not strong enough");
            }
            if context.scores.a_bass > 0.5 || context.scores.b_bass < 0.25 {
                return ineligible("low-first reveal would cause weak or stacked bass");
            }
            if context.severe_overlap_risk {
                return ineligible("vocal or style overlap is unsafe");
            }
            eligible_with(0.4)
        }
        "filtered-pickup" => {
            if !assessment.entry_trusted {
                return ineligible("entry evidence is not trusted");
            }
            if context.route == "terminal-rescue" || context.route == "late-contrast-release" {
                return ineligible("route does not support an energy pickup");
            }
            if !assessment.beat_grid_trusted {
                return ineligible("beat grid is not trusted");
            }
            if assessment.tempo.relative_tempo_delta > 0.1 {
                return ineligible("tempo delta exceeds filtered pickup limit");
            }
            let rising = context.route == "late-contrast-rise"
                || context.scores.b_energy > context.scores.a_energy + 0.08
                || context.scores.b_intro_aggression >= 0.58;
            if !rising {
                return ineligible("no controlled energy rise");
            }
            eligible_with(if context.route == "late-contrast-rise" {
                0.35
            } else {
                0.08
            })
        }
        "echo-out" => {
            let late_route = matches!(
                context.route,
                "late-contrast-rise" | "late-contrast-release" | "terminal-rescue"
            );
            if !late_route && !context.severe_overlap_risk {
                return ineligible("echo is reserved for difficult transitions");
            }
            let preference = if context.severe_overlap_risk {
                0.7
            } else if context.route == "late-contrast-release" {
                0.22
            } else {
                0.08
            };
            eligible_with(preference)
        }
        "source-loop-roll" => {
            if context.route != "structure-mix" && context.route != "late-contrast-release" {
                return ineligible("route does not support a loop roll");
            }
            if !assessment.entry_trusted || !assessment.exit_trusted {
                return ineligible("entry or exit evidence is not trusted");
            }
            if !EXIT_SAFE_TYPES.contains(&assessment.exit_type.as_str()) {
                return ineligible("exit is not a loop-safe phrase");
            }
            if !assessment.beat_grid_trusted {
                return ineligible("beat grid is not trusted");
            }
            if assessment.tempo.relative_tempo_delta > 0.08 {
                return ineligible("tempo delta exceeds loop roll limit");
            }
            if assessment.source_runway < 2.0 {
                return ineligible("source runway is too short for loop release");
            }
            if context.severe_overlap_risk {
                return ineligible("vocal or style overlap is unsafe");
            }
            eligible_with(0.16)
        }
        "hook-teaser" => {
            if context.route != "structure-mix" {
                return ineligible("route does not support a hook teaser");
            }
            if !assessment.entry_trusted
                || !context
                    .entry_type
                    .is_some_and(|entry_type| CLIMAX_TYPES.contains(&entry_type))
            {
                return ineligible("landing is not a trusted climax");
            }
            if !assessment.musical.musical_evidence
                || assessment.musical.musical_compatibility < 0.72
                || assessment.musical.melody_similarity < 0.55
            {
                return ineligible("musical evidence is not compatible enough");
            }
            if !assessment.beat_grid_trusted || assessment.tempo.relative_tempo_delta > 0.1 {
                return ineligible("beat or tempo evidence is unsafe");
            }
            if context.severe_overlap_risk {
                return ineligible("vocal or style overlap is unsafe");
            }
            eligible_with(0.18)
        }
        "harmonic-double-drop" => {
            if context.route != "structure-mix" || context.section_tier != Some("magic") {
                return ineligible("double drop requires a magic structure route");
            }
            if !assessment.entry_trusted
                || !context
                    .entry_type
                    .is_some_and(|entry_type| CLIMAX_TYPES.contains(&entry_type))
            {
                return ineligible("landing is not a trusted climax");
            }
            if !assessment.musical.musical_evidence
                || assessment.musical.musical_compatibility < 0.78
                || assessment.musical.key_compatibility < 0.72
            {
                return ineligible("harmonic match is not tight enough");
            }
            if !assessment.beat_grid_trusted
                || assessment.tempo.relative_tempo_delta > 0.06
                || context.scores.energy_score < 0.7
            {
                return ineligible("beat, tempo, or energy match is unsafe");
            }
            if context.severe_overlap_risk {
                return ineligible("vocal or style overlap is unsafe");
            }
            eligible_with(0.42)
        }
        "tease-roll-double-drop" => {
            if context
                .recent_recipes
                .iter()
                .any(|recipe| recipe == candidate.recipe)
            {
                return ineligible("impact recipe cooldown");
            }
            if context.route != "structure-mix" {
                return ineligible("route does not support the impact recipe");
            }
            if context
                .section_risks
                .iter()
                .any(|risk| risk == "directionality mismatch")
            {
                return ineligible("outgoing phrase direction is not loop-safe");
            }
            if assessment.entry_source == "fallback"
                || context.entry_type.is_none()
                || !context
                    .entry_type
                    .is_some_and(|entry_type| CLIMAX_TYPES.contains(&entry_type))
                || assessment.entry_confidence < 0.78
            {
                return ineligible("landing is not a trusted climax");
            }
            if !assessment.exit_trusted {
                return ineligible("entry or exit evidence is not trusted");
            }
            if !EXIT_SAFE_TYPES.contains(&assessment.exit_type.as_str()) {
                return ineligible("exit is not a loop-safe phrase");
            }
            if !assessment.beat_grid_trusted || assessment.tempo.relative_tempo_delta > 0.06 {
                return ineligible("beat or tempo evidence is unsafe");
            }
            let musical_clash = assessment
                .musical
                .musical_risks
                .iter()
                .filter_map(Value::as_str)
                .any(|risk| risk == "harmonic-clash" || risk == "melody-contour-contrast");
            if !assessment.musical.musical_evidence
                || assessment.musical.musical_compatibility < 0.72
                || musical_clash
            {
                return ineligible("musical evidence is not compatible enough");
            }
            let four_beat_duration = 240.0 / max(assessment.tempo.bpm_a, 1.0);
            let source_exit = candidate.anchors.a_exit;
            let source_start = source_exit - four_beat_duration;
            if !source_start.is_finite()
                || source_start < 0.0
                || source_exit > context.source_duration
            {
                return ineligible("source runway is too short for four beats");
            }
            if context.severe_overlap_risk {
                return ineligible("vocal or style overlap is unsafe");
            }
            eligible_with(0.56)
        }
        "quick-safe-fade" => eligible_with(0.04),
        _ => ineligible("unsupported recipe"),
    }
}

// ===== 序列化 =====

fn assessment_entries(assessment: &Assessment) -> Vec<(String, Value)> {
    vec![
        ("entrySource".into(), sv(&assessment.entry_source)),
        ("entryConfidence".into(), nv(assessment.entry_confidence)),
        ("entryTrusted".into(), Value::Bool(assessment.entry_trusted)),
        ("exitType".into(), sv(&assessment.exit_type)),
        ("exitSource".into(), sv(&assessment.exit_source)),
        ("exitConfidence".into(), nv(assessment.exit_confidence)),
        ("exitTrusted".into(), Value::Bool(assessment.exit_trusted)),
        ("sourceRunway".into(), nv(assessment.source_runway)),
        ("bpmA".into(), nv(assessment.tempo.bpm_a)),
        ("bpmB".into(), nv(assessment.tempo.bpm_b)),
        (
            "relativeTempoDelta".into(),
            nv(assessment.tempo.relative_tempo_delta),
        ),
        (
            "normalizedBpmB".into(),
            nv(assessment.tempo.normalized_bpm_b),
        ),
        ("tempoScale".into(), nv(assessment.tempo.tempo_scale)),
        (
            "tempoFamilyDelta".into(),
            nv(assessment.tempo.tempo_family_delta),
        ),
        (
            "passiveTempoDelta".into(),
            nv(assessment.tempo.passive_tempo_delta),
        ),
        (
            "targetPlaybackRate".into(),
            nv(assessment.tempo.target_playback_rate),
        ),
        (
            "tempoLockAvailable".into(),
            Value::Bool(assessment.tempo.tempo_lock_available),
        ),
        (
            "beatGridTrusted".into(),
            Value::Bool(assessment.beat_grid_trusted),
        ),
        ("overlapClass".into(), sv(&assessment.overlap_class)),
        ("overlapDuration".into(), nv(assessment.overlap_duration)),
        (
            "musicalEvidence".into(),
            Value::Bool(assessment.musical.musical_evidence),
        ),
        (
            "musicalCompatibility".into(),
            nv(assessment.musical.musical_compatibility),
        ),
        (
            "harmonicSimilarity".into(),
            nv(assessment.musical.harmonic_similarity),
        ),
        (
            "keyCompatibility".into(),
            nv(assessment.musical.key_compatibility),
        ),
        (
            "melodySimilarity".into(),
            nv(assessment.musical.melody_similarity),
        ),
        (
            "musicalRisks".into(),
            Value::Array(assessment.musical.musical_risks.clone()),
        ),
    ]
}

fn anchors_merged(candidate: &Candidate, assessment: Option<&Assessment>) -> Value {
    let anchors = &candidate.anchors;
    let mut map = Map::new();
    map.insert("aExit".into(), nv(anchors.a_exit));
    map.insert("bStart".into(), nv(anchors.b_start));
    map.insert("bAnchor".into(), nv(anchors.b_anchor));
    map.insert("barLength".into(), nv(anchors.bar_length));
    map.insert("aDownbeatOffset".into(), nv(anchors.a_downbeat_offset));
    map.insert("bDownbeatOffset".into(), nv(anchors.b_downbeat_offset));
    map.insert("downbeatOffset".into(), nv(anchors.downbeat_offset));
    for (key, value) in &candidate.anchor_extras {
        map.insert((*key).to_string(), value.clone());
    }
    if let Some(assessment) = assessment {
        for (key, value) in assessment_entries(assessment) {
            map.insert(key, value);
        }
    }
    Value::Object(map)
}

fn window_value(candidate: &Candidate) -> Value {
    let measured = &candidate.measured;
    let mut map = Map::new();
    map.insert("preRollDuration".into(), nv(measured.pre_roll_duration));
    map.insert("audibleOverlap".into(), nv(measured.audible_overlap));
    map.insert("audibleStart".into(), nv(measured.audible_start));
    map.insert("audibleEnd".into(), nv(measured.audible_end));
    if let Some(offset) = &measured.handoff_offset {
        map.insert("handoffOffset".into(), offset.clone());
    }
    map.insert(
        "overlapContract".into(),
        overlap_contract_for(candidate.recipe),
    );
    for (key, value) in &candidate.window_meta {
        map.insert((*key).to_string(), value.clone());
    }
    map.insert(
        "runwayAvailable".into(),
        Value::Bool(candidate.runway_available),
    );
    map.insert("landingError".into(), nv(candidate.landing_error));
    Value::Object(map)
}

fn candidate_value(candidate: &Candidate, assessment: Option<&Assessment>) -> Value {
    let mut map = Map::new();
    map.insert("recipe".into(), sv(candidate.recipe));
    map.insert("score".into(), nv(candidate.score));
    map.insert("confidence".into(), nv(candidate.confidence));
    map.insert("reason".into(), candidate.reason.clone());
    map.insert("risks".into(), Value::Array(candidate.risks.clone()));
    map.insert("anchors".into(), anchors_merged(candidate, assessment));
    map.insert("timeline".into(), Value::Array(candidate.timeline.clone()));
    map.insert("window".into(), window_value(candidate));
    for (key, value) in &candidate.top_extras {
        map.insert((*key).to_string(), value.clone());
    }
    if let Some(fallback) = &candidate.fallback_timeline {
        map.insert("fallbackTimeline".into(), Value::Array(fallback.clone()));
    }
    if let Some(recipe) = candidate.fallback_recipe {
        map.insert("fallbackRecipe".into(), sv(recipe));
    }
    Value::Object(map)
}

// ===== 对外入口 =====

/// `buildSafetyTimelineForAnchors({ bLandingAt, overlapClass, overlapDuration })`。
pub fn build_safety_timeline_for_anchors(args: &Value) -> Value {
    let class = string_only(args.get("overlapClass"));
    let duration = args.get("overlapDuration").map(js_number);
    let execution = safety_timeline(nn(args.get("bLandingAt")), &class, duration);
    let mut map = Map::new();
    map.insert("lead".into(), nv(execution.lead));
    map.insert("bStart".into(), nv(execution.b_start));
    map.insert(
        "runwayAvailable".into(),
        Value::Bool(execution.runway_available),
    );
    map.insert("landingError".into(), nv(execution.landing_error));
    map.insert("timeline".into(), Value::Array(execution.timeline));
    Value::Object(map)
}

/// `measureTimelineWindow(timeline, threshold = 0.08)`。
pub fn measure_timeline_window(timeline: &[Value], threshold: Option<f64>) -> Value {
    let measured = measure_window(timeline, threshold.unwrap_or(WINDOW_THRESHOLD));
    let mut map = Map::new();
    map.insert("preRollDuration".into(), nv(measured.pre_roll_duration));
    map.insert("audibleOverlap".into(), nv(measured.audible_overlap));
    map.insert("audibleStart".into(), nv(measured.audible_start));
    map.insert("audibleEnd".into(), nv(measured.audible_end));
    if let Some(offset) = measured.handoff_offset {
        map.insert("handoffOffset".into(), offset);
    }
    Value::Object(map)
}

struct EvalItem {
    candidate: Candidate,
    eligibility: Eligibility,
    selection_score: f64,
}

fn array_or_empty(value: Option<&Value>) -> &[Value] {
    value.map(arr).unwrap_or(&[])
}

/// `planRecipeCandidates(fromProfile, toProfile, opts = {})`。
pub fn plan_recipe_candidates(from: &Value, to: &Value, opts: &Value) -> Value {
    let anchors = pick_anchors(from, to, opts);
    let scores = common_scores(from, to, &anchors);
    let section_choice = opts.get("sectionChoice").filter(|value| js_truthy(value));
    let evaluation = prop(section_choice, "evaluation");
    let section_tier = prop(evaluation, "tier").and_then(Value::as_str);
    let section_risks: Vec<String> = array_or_empty(prop(evaluation, "risks"))
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let needs_safety_fallback = section_tier == Some("weak")
        || section_tier == Some("reject")
        || section_risks
            .iter()
            .any(|risk| risk == "directionality mismatch" || risk == "style bridge mismatch");
    let route_policy = opts.get("routePolicy").filter(|value| js_truthy(value));
    let route = string_or_fallback(prop(route_policy, "route"), "");
    let safety = make_safety_long_blend(&anchors, &scores, section_choice, from, to, route_policy);
    let assessment = safety_assessment(from, to, section_choice, route_policy);
    let severe_overlap_risk = section_risks.iter().any(|risk| {
        matches!(
            risk.as_str(),
            "style bridge mismatch" | "vocal collision" | "vocal overlap"
        )
    });
    let mut candidates: Vec<Candidate> = Vec::new();
    candidates.push(safety);
    if route == "clean-boundary-handoff" {
        candidates.push(make_clean_boundary_handoff(
            &anchors,
            &scores,
            section_choice,
        ));
    }
    candidates.push(make_long_blend(&anchors, &scores));
    candidates.push(make_filtered_pickup(&anchors, &scores, &route, &assessment));
    candidates.push(make_bass_handoff(&anchors, &scores, &assessment));
    candidates.push(make_spectral_emergence(&anchors, &scores, &assessment));
    candidates.push(make_quick_fade(&anchors, &scores));
    candidates.push(make_echo_out(&anchors, &scores, &assessment));
    candidates.push(make_source_loop_roll(&anchors, &scores, &assessment));
    candidates.push(make_hook_teaser(&anchors, &scores, &assessment));
    candidates.push(make_harmonic_double_drop(&anchors, &scores, &assessment));
    candidates.push(make_tease_roll_double_drop(&anchors, &scores, &assessment));
    candidates.sort_by(|a, b| num_cmp(b.score, a.score).then(num_cmp(b.confidence, a.confidence)));
    let entry_type = prop(prop(section_choice, "entry"), "type").and_then(Value::as_str);
    let recent_recipes: Vec<String> = array_or_empty(opts.get("recentRecipes"))
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let context = EligibilityContext {
        assessment: &assessment,
        route: &route,
        scores: &scores,
        severe_overlap_risk,
        section_tier,
        section_risks: &section_risks,
        entry_type,
        recent_recipes: &recent_recipes,
        source_duration: max(0.0, n0(from.get("duration"))),
    };
    let mut evaluated: Vec<EvalItem> = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let eligibility = recipe_eligibility(&candidate, &context);
        let selection_score = r3(candidate.score + eligibility.preference);
        evaluated.push(EvalItem {
            candidate,
            eligibility,
            selection_score,
        });
    }
    let candidate_values: Vec<Value> = evaluated
        .iter()
        .map(|item| {
            let mut value = candidate_value(&item.candidate, Some(&assessment));
            if let Value::Object(map) = &mut value {
                map.insert("eligible".into(), Value::Bool(item.eligibility.eligible));
                map.insert("eligibilityReason".into(), sv(item.eligibility.reason));
                map.insert("selectionScore".into(), nv(item.selection_score));
            }
            value
        })
        .collect();
    let mut eligible_indices: Vec<usize> = (0..evaluated.len())
        .filter(|index| evaluated[*index].eligibility.eligible)
        .collect();
    eligible_indices.sort_by(|a, b| {
        num_cmp(evaluated[*b].selection_score, evaluated[*a].selection_score).then(num_cmp(
            evaluated[*b].candidate.confidence,
            evaluated[*a].candidate.confidence,
        ))
    });
    let safety_index = evaluated
        .iter()
        .position(|item| item.candidate.recipe == "safety-long-blend")
        .unwrap_or(0);
    let preserve_unrouted_safety =
        route.is_empty() && (needs_safety_fallback || !assessment.entry_trusted);
    let chosen_index = if preserve_unrouted_safety {
        safety_index
    } else {
        eligible_indices.first().copied().unwrap_or(safety_index)
    };
    let (chosen_overlap_class, chosen_overlap_duration) = chosen_overlap(
        &evaluated[chosen_index].candidate,
        &assessment.overlap_class,
        assessment.overlap_duration,
    );
    let chosen = &evaluated[chosen_index].candidate;
    let mut diagnostics = Map::new();
    diagnostics.insert("aEnergy".into(), nv(r3(scores.a_energy)));
    diagnostics.insert("bEnergy".into(), nv(r3(scores.b_energy)));
    diagnostics.insert("aBass".into(), nv(r3(scores.a_bass)));
    diagnostics.insert("bBass".into(), nv(r3(scores.b_bass)));
    diagnostics.insert("beatScore".into(), nv(r3(scores.beat_score)));
    diagnostics.insert(
        "aDownbeatOffset".into(),
        if anchors.a_downbeat_offset.is_finite() {
            nv(r3(anchors.a_downbeat_offset))
        } else {
            Value::Null
        },
    );
    diagnostics.insert(
        "bDownbeatOffset".into(),
        if anchors.b_downbeat_offset.is_finite() {
            nv(r3(anchors.b_downbeat_offset))
        } else {
            Value::Null
        },
    );
    diagnostics.insert(
        "downbeatOffset".into(),
        if anchors.downbeat_offset.is_finite() {
            nv(r3(anchors.downbeat_offset))
        } else {
            Value::Null
        },
    );
    diagnostics.insert("energyScore".into(), nv(r3(scores.energy_score)));
    diagnostics.insert("bassScore".into(), nv(r3(scores.bass_score)));
    diagnostics.insert("bpmScore".into(), nv(r3(scores.bpm_score)));
    diagnostics.insert(
        "outroCompleteness".into(),
        nv(r3(scores.outro_completeness)),
    );
    diagnostics.insert("bIntroAggression".into(), nv(r3(scores.b_intro_aggression)));
    diagnostics.insert(
        "styleTextureDistance".into(),
        nv(r3(scores.style_texture_distance)),
    );
    diagnostics.insert("entrySource".into(), sv(&assessment.entry_source));
    diagnostics.insert("entryConfidence".into(), nv(assessment.entry_confidence));
    diagnostics.insert("entryTrusted".into(), Value::Bool(assessment.entry_trusted));
    diagnostics.insert("exitType".into(), sv(&assessment.exit_type));
    diagnostics.insert("exitConfidence".into(), nv(assessment.exit_confidence));
    diagnostics.insert("exitTrusted".into(), Value::Bool(assessment.exit_trusted));
    diagnostics.insert("sourceRunway".into(), nv(assessment.source_runway));
    diagnostics.insert("bpmA".into(), nv(assessment.tempo.bpm_a));
    diagnostics.insert("bpmB".into(), nv(assessment.tempo.bpm_b));
    diagnostics.insert(
        "relativeTempoDelta".into(),
        nv(assessment.tempo.relative_tempo_delta),
    );
    diagnostics.insert(
        "normalizedBpmB".into(),
        nv(assessment.tempo.normalized_bpm_b),
    );
    diagnostics.insert("tempoScale".into(), nv(assessment.tempo.tempo_scale));
    diagnostics.insert(
        "tempoFamilyDelta".into(),
        nv(assessment.tempo.tempo_family_delta),
    );
    diagnostics.insert(
        "passiveTempoDelta".into(),
        nv(assessment.tempo.passive_tempo_delta),
    );
    diagnostics.insert(
        "targetPlaybackRate".into(),
        nv(assessment.tempo.target_playback_rate),
    );
    diagnostics.insert(
        "tempoLockAvailable".into(),
        Value::Bool(assessment.tempo.tempo_lock_available),
    );
    diagnostics.insert(
        "beatGridTrusted".into(),
        Value::Bool(assessment.beat_grid_trusted),
    );
    diagnostics.insert(
        "musicalEvidence".into(),
        Value::Bool(assessment.musical.musical_evidence),
    );
    diagnostics.insert(
        "musicalCompatibility".into(),
        nv(r3(assessment.musical.musical_compatibility)),
    );
    diagnostics.insert(
        "harmonicSimilarity".into(),
        nv(r3(assessment.musical.harmonic_similarity)),
    );
    diagnostics.insert(
        "keyCompatibility".into(),
        nv(r3(assessment.musical.key_compatibility)),
    );
    diagnostics.insert(
        "melodySimilarity".into(),
        nv(r3(assessment.musical.melody_similarity)),
    );
    diagnostics.insert("overlapClass".into(), sv(&chosen_overlap_class));
    diagnostics.insert("overlapDuration".into(), nv(chosen_overlap_duration));
    diagnostics.insert(
        "runwayAvailable".into(),
        Value::Bool(chosen.runway_available),
    );
    diagnostics.insert("landingError".into(), nv(chosen.landing_error));
    diagnostics.insert(
        "eligibleRecipes".into(),
        Value::Array(
            eligible_indices
                .iter()
                .map(|index| sv(evaluated[*index].candidate.recipe))
                .collect(),
        ),
    );
    let mut rejected: Vec<Value> = Vec::new();
    for item in &evaluated {
        if item.eligibility.eligible {
            continue;
        }
        rejected.push(obj(vec![
            ("recipe", sv(item.candidate.recipe)),
            ("reason", sv(item.eligibility.reason)),
        ]));
    }
    diagnostics.insert("rejectedRecipes".into(), Value::Array(rejected));
    let mut result = Map::new();
    result.insert("chosen".into(), candidate_values[chosen_index].clone());
    result.insert("candidates".into(), Value::Array(candidate_values));
    result.insert("diagnostics".into(), Value::Object(diagnostics));
    Value::Object(result)
}

#[cfg(test)]
mod debug_tmp {
    use super::*;

    #[test]
    fn dbg_measure() {
        let args =
            serde_json::json!({"bLandingAt": 64, "overlapClass": "long", "overlapDuration": 10.5});
        let safety = build_safety_timeline_for_anchors(&args);
        let timeline = safety["timeline"].as_array().unwrap().clone();
        let env_a = build_gain_envelope(&timeline, "A");
        let env_b = build_gain_envelope(&timeline, "B");
        for segment in &env_a {
            eprintln!(
                "A start={} end={} gs={} ge={} curve={:?}",
                segment.start, segment.end, segment.gain_start, segment.gain_end, segment.curve
            );
        }
        for segment in &env_b {
            eprintln!(
                "B start={} end={} gs={} ge={} curve={:?}",
                segment.start, segment.end, segment.gain_start, segment.gain_end, segment.curve
            );
        }
        for mid in [-8.02, -8.0125, -1.0, 0.0, 0.5] {
            eprintln!(
                "mid={mid} A={} B={}",
                gain_at_envelope(&env_a, mid),
                gain_at_envelope(&env_b, mid)
            );
        }
        let m = measure_window(&timeline, 0.08);
        eprintln!(
            "measured pre={} overlap={} start={} end={}",
            m.pre_roll_duration, m.audible_overlap, m.audible_start, m.audible_end
        );
    }
}
