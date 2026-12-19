//! `recipe_planner` 的 `shared` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

/// `Number.MAX_SAFE_INTEGER`：时间线无法计算落地方程时的哨兵。
pub(super) const INVALID_LANDING_ERROR: f64 = 9_007_199_254_740_991.0;
pub(super) const EMPTY: Value = Value::Null;
pub(super) const SAMPLE_STEP: f64 = 0.005;
pub(super) const WINDOW_THRESHOLD: f64 = 0.08;

// ===== 数值与值语义小工具 =====

/// `round(value, 3)`：`cue-profile` 版本（**NaN / Infinity 折成 0**）。
pub(super) fn r3(value: f64) -> f64 {
    round_cue(value)
}

/// `toNumber(f64)` 的等价：非有限值折成 0。
pub(super) fn t0(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// `toNumber(f64, fallback)` 的等价。
pub(super) fn tn(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// `toNumber(value)`（fallback 0）。
pub(super) fn n0(value: Option<&Value>) -> f64 {
    to_number_opt(value, 0.0)
}

/// `toNumber(value, NaN)`。
pub(super) fn nn(value: Option<&Value>) -> f64 {
    to_number_opt(value, f64::NAN)
}

pub(super) fn nv(value: f64) -> Value {
    json_number(value)
}

pub(super) fn sv(value: &str) -> Value {
    Value::String(value.to_string())
}

pub(super) fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

pub(super) fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

pub(super) fn prop<'a>(base: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    base.and_then(|base| base.get(key))
}

pub(super) fn prop_array<'a>(base: Option<&'a Value>, key: &str) -> &'a [Value] {
    prop(base, key).map(arr).unwrap_or(&[])
}

/// JS 的 `a || b`（值层面）。
pub(super) fn first_truthy<'a>(
    first: Option<&'a Value>,
    second: Option<&'a Value>,
) -> Option<&'a Value> {
    match first {
        Some(value) if js_truthy(value) => Some(value),
        _ => second,
    }
}

/// `String(value || fallback)`。
pub(super) fn string_or_fallback(value: Option<&Value>, fallback: &str) -> String {
    match value {
        Some(value) if js_truthy(value) => js_string(value),
        _ => fallback.to_string(),
    }
}

/// `String(value || '')`，但只在原本就是字符串时取原串（用于 `===` 比较）。
pub(super) fn string_only(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

/// JS 比较器的数值比较：`NaN` 参与时视为相等（`Array#sort` 把 NaN 当 +0）。
pub(super) fn num_cmp(left: f64, right: f64) -> Ordering {
    left.partial_cmp(&right).unwrap_or(Ordering::Equal)
}

pub(super) fn clamp(value: f64, low: f64, high: f64) -> f64 {
    // JS `clamp` 内层是 `toNumber(value)`（非有限折 0），再 Math.max/min。
    max(low, min(high, t0(value)))
}

pub(super) fn clamp01(value: f64) -> f64 {
    clamp(value, 0.0, 1.0)
}

pub(super) fn abs(value: f64) -> f64 {
    value.abs()
}

// ===== 结构体 =====

#[derive(Clone)]
pub(super) struct Anchors {
    pub(super) a_exit: f64,
    pub(super) b_start: f64,
    pub(super) b_anchor: f64,
    pub(super) bar_length: f64,
    pub(super) a_downbeat_offset: f64,
    pub(super) b_downbeat_offset: f64,
    pub(super) downbeat_offset: f64,
    pub(super) b_impact_offset: Option<f64>,
}

#[derive(Clone)]
pub(super) struct Tempo {
    pub(super) bpm_a: f64,
    pub(super) bpm_b: f64,
    pub(super) normalized_bpm_b: f64,
    pub(super) tempo_scale: f64,
    pub(super) tempo_family_delta: f64,
    pub(super) passive_tempo_delta: f64,
    pub(super) relative_tempo_delta: f64,
    pub(super) target_playback_rate: f64,
    pub(super) tempo_lock_available: bool,
}

#[derive(Clone)]
pub(super) struct Scores {
    pub(super) a_energy: f64,
    pub(super) b_energy: f64,
    pub(super) a_bass: f64,
    pub(super) b_bass: f64,
    pub(super) beat_score: f64,
    pub(super) energy_score: f64,
    pub(super) bass_score: f64,
    pub(super) bpm_score: f64,
    pub(super) outro_completeness: f64,
    pub(super) b_intro_aggression: f64,
    pub(super) style_texture_distance: f64,
}

#[derive(Clone, Copy)]
pub(super) struct Texture {
    pub(super) energy: f64,
    pub(super) low: f64,
    pub(super) body: f64,
    pub(super) snap: f64,
}

#[derive(Clone)]
pub(super) struct Measured {
    pub(super) pre_roll_duration: f64,
    pub(super) audible_overlap: f64,
    pub(super) audible_start: f64,
    pub(super) audible_end: f64,
    /// `handoffOffset`：`handoff` 存在时是 `handoff.t` 原值（可能缺 key），
    /// 不存在时是 `0`（对应 JS 的 `handoff ? handoff.t : 0`）。
    pub(super) handoff_offset: Option<Value>,
}

#[derive(Clone, Copy)]
pub(super) struct Landing {
    pub(super) runway_available: bool,
    pub(super) landing_error: f64,
}

#[derive(Clone)]
pub(super) struct Musical {
    pub(super) musical_evidence: bool,
    pub(super) musical_compatibility: f64,
    pub(super) harmonic_similarity: f64,
    pub(super) key_compatibility: f64,
    pub(super) melody_similarity: f64,
    pub(super) musical_risks: Vec<Value>,
}

#[derive(Clone)]
pub(super) struct Assessment {
    pub(super) entry_source: String,
    pub(super) entry_confidence: f64,
    pub(super) entry_trusted: bool,
    pub(super) exit_type: String,
    pub(super) exit_source: String,
    pub(super) exit_confidence: f64,
    pub(super) exit_trusted: bool,
    pub(super) source_runway: f64,
    pub(super) tempo: Tempo,
    pub(super) beat_grid_trusted: bool,
    pub(super) overlap_class: String,
    pub(super) overlap_duration: f64,
    pub(super) musical: Musical,
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub(super) recipe: &'static str,
    pub(super) score: f64,
    pub(super) confidence: f64,
    pub(super) reason: Value,
    pub(super) risks: Vec<Value>,
    pub(super) anchors: Anchors,
    pub(super) anchor_extras: Vec<(&'static str, Value)>,
    pub(super) timeline: Vec<Value>,
    pub(super) window_meta: Vec<(&'static str, Value)>,
    pub(super) fallback_timeline: Option<Vec<Value>>,
    pub(super) fallback_recipe: Option<&'static str>,
    pub(super) top_extras: Vec<(&'static str, Value)>,
    pub(super) runway_available: bool,
    pub(super) landing_error: f64,
    pub(super) measured: Measured,
}

#[derive(Clone)]
pub(super) struct SafetyExec {
    pub(super) lead: f64,
    pub(super) b_start: f64,
    pub(super) runway_available: bool,
    pub(super) landing_error: f64,
    pub(super) timeline: Vec<Value>,
}

#[derive(Clone)]
pub(super) struct GainSegment {
    pub(super) start: f64,
    pub(super) end: f64,
    pub(super) gain_start: f64,
    pub(super) gain_end: f64,
    pub(super) curve: Option<Value>,
}

// ===== gain envelope / measure =====

macro_rules! act {
    ($($key:expr => $value:expr),* $(,)?) => {
        obj(vec![$(($key, $value)),*])
    };
}
