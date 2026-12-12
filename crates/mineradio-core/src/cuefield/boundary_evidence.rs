//! `cuefield/boundary-evidence.js` 的 Rust 复刻：判断某个候选出点的边界证据是否足够，
//! 以及按前景人声状态与可用时长选择收尾 crossfade 时长。
//!
//! | JS | Rust |
//! |---|---|
//! | `finiteOrNull` | [`super::js_value::finite_or_null`] |
//! | `round` | [`super::planner_contracts::round`]（带 `Number.EPSILON`） |
//! | `sourceFamily` / `evidenceFamilies` | 私有 `source_family` / `evidence_families` |
//! | `normalizedVocalState` | 私有 `normalized_vocal_state` |
//! | `evaluateCadenceBoundary` | [`evaluate_cadence_boundary`] |
//! | `chooseEndCrossfadeDuration` | [`choose_end_crossfade_duration`] |
//!
//! 语义要点（逐条对齐源码）：
//! - `finiteOrNull` 把 `null` / `undefined` / **空串** 显式折成 `null`；`' '` 之类会走
//!   `Number(' ') === 0`，所以空白串是有限值 `0`。
//! - `sourceFamily` 是 `String(value || '').trim().toLowerCase()`，`0` / `false` / `null`
//!   都先变空串；同族去重用的是 `Set`，保留首次出现顺序。
//! - 每个 reason 只在同一处 push 一次，最后 `Array.from(new Set(...)).slice(0, 8)`。
//! - `fromAvailable` / `toDuration` 的 `finiteOrNull(x) || 0`：`-0` 与 `null` 都归 `0`。
//! - `requested === null` 只对 `null` 分支生效，`0` 是有限值、会走 `Math.max(0.8, 0)`。
//!
//! 已知与 JS 的差异（录不到的畸形输入）：JS 在 `evidence === null` 或 `options === null`
//! 时会抛 TypeError，这里把非对象入参按空对象处理。

use super::js_value::{finite_or_null, max, min};
use super::planner_contracts::round;
use crate::js::{js_string, js_trim, js_truthy, json_number};
use serde_json::{json, Value};

/// `String(value || '')`：真值判断在前，`null` / `undefined` / `0` / `''` 都给空串。
fn text_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(value) if js_truthy(value) => js_string(value),
        _ => String::new(),
    }
}

/// `sourceFamily(value)`：把来源标签归到固定的证据家族，认不出给空串。
fn source_family(value: Option<&Value>) -> &'static str {
    let source = js_trim(&text_or_empty(value)).to_lowercase();
    match source.as_str() {
        "lyric" | "lyrics" | "lrc" => "lyric",
        "audio-envelope" | "rms" | "level" => "audio-envelope",
        "spectral-change" | "spectrum" => "spectral-change",
        "beat-grid" | "bar" | "downbeat" => "beat-grid",
        "section" | "structure" => "section",
        "stem" | "vocal-stem" | "accompaniment-stem" => "stem",
        _ => "",
    }
}

/// `evidenceFamilies(value)`：`Set` 去重并保留首次出现顺序。
fn evidence_families(value: Option<&Value>) -> Vec<&'static str> {
    let items: &[Value] = match value {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let mut families: Vec<&'static str> = Vec::new();
    for item in items {
        let family = source_family(Some(item));
        if !family.is_empty() && !families.contains(&family) {
            families.push(family);
        }
    }
    families
}

/// `normalizedVocalState(value)`：只认四个值，其余（含缺失）都给 `unknown`。
fn normalized_vocal_state(value: Option<&Value>) -> &'static str {
    let state = js_trim(&text_or_empty(value)).to_lowercase();
    match state.as_str() {
        "ended" => "ended",
        "active" => "active",
        "unknown" => "unknown",
        "inactive" => "inactive",
        _ => "unknown",
    }
}

/// `evaluateCadenceBoundary(evidence = {}, context = {})`。
pub fn evaluate_cadence_boundary(evidence: Option<&Value>, context: Option<&Value>) -> Value {
    let empty_object = json!({});
    let evidence = match evidence {
        Some(value) if js_truthy(value) => value,
        _ => &empty_object,
    };
    let context = match context {
        Some(value) if js_truthy(value) => value,
        _ => &empty_object,
    };
    let confidence = finite_or_null(evidence.get("confidence"));
    let audio_distance = finite_or_null(evidence.get("audioBoundaryDistance"));
    let bar_distance = finite_or_null(evidence.get("barBoundaryDistance"));
    let before = finite_or_null(evidence.get("levelBeforeDb"));
    let after = finite_or_null(evidence.get("levelAfterDb"));
    let spectral_change = finite_or_null(evidence.get("spectralChange"));
    let silence_after_ms = finite_or_null(evidence.get("silenceAfterMs"));
    let silence_after_db = finite_or_null(evidence.get("silenceAfterDb"));
    let vocal_state = normalized_vocal_state(evidence.get("vocalState"));
    let families = evidence_families(evidence.get("sources"));
    let support_count = families.iter().filter(|family| **family != "lyric").count();
    let has_audio = families
        .iter()
        .any(|family| matches!(*family, "audio-envelope" | "spectral-change" | "stem"));
    let has_bar = families.contains(&"beat-grid");

    let mut reasons: Vec<&str> = Vec::new();
    if !has_audio || audio_distance.is_none_or(|distance| distance > 0.1) {
        reasons.push("audio-boundary-missing");
    }
    if !has_bar || bar_distance.is_none_or(|distance| distance > 0.1) {
        reasons.push("bar-boundary-missing");
    }
    if support_count < 2 {
        reasons.push("evidence-consensus-missing");
    }
    if confidence.is_none_or(|value| value < 0.72) {
        reasons.push("boundary-confidence-low");
    }
    if vocal_state == "active" {
        reasons.push("vocal-active");
    }
    if vocal_state == "unknown" && context.get("timedVocalSection") == Some(&Value::Bool(true)) {
        let measured_silence = silence_after_ms.is_some_and(|value| value >= 120.0)
            && silence_after_db.is_some_and(|value| value <= -45.0);
        if !measured_silence {
            reasons.push("vocal-state-unknown");
        }
    }

    let level_drop = match (before, after) {
        (Some(before), Some(after)) => Some(before - after),
        _ => None,
    };
    let strong_section_change =
        spectral_change.is_some_and(|value| value >= 0.65) && families.contains(&"section");
    if level_drop.is_none_or(|drop| drop < 3.0 && !strong_section_change) {
        reasons.push("post-boundary-energy-continues");
    }

    let mut unique: Vec<&str> = Vec::new();
    for reason in &reasons {
        if !unique.contains(reason) {
            unique.push(reason);
        }
    }
    unique.truncate(8);

    let confidence_value = confidence.map_or(0.0, |value| round(max(0.0, min(1.0, value))));
    json!({
        "eligible": reasons.is_empty(),
        "confidence": json_number(confidence_value),
        "reasons": Value::Array(unique.iter().map(|reason| json!(*reason)).collect()),
    })
}

/// `chooseEndCrossfadeDuration(options = {})`。
pub fn choose_end_crossfade_duration(options: Option<&Value>) -> Value {
    let empty_object = json!({});
    let options = match options {
        Some(value) if js_truthy(value) => value,
        _ => &empty_object,
    };
    let from_available = max(
        0.0,
        finite_or_null(options.get("fromAvailable")).unwrap_or(0.0),
    );
    let to_duration = max(
        0.0,
        finite_or_null(options.get("toDuration")).unwrap_or(0.0),
    );
    let from_vocal_state = normalized_vocal_state(options.get("fromVocalState"));
    let to_vocal_state = normalized_vocal_state(options.get("toVocalState"));
    let foreground_safe = from_vocal_state == "inactive" && to_vocal_state == "inactive";
    let requested = finite_or_null(options.get("requestedDuration"));
    let target = if foreground_safe {
        max(0.8, min(3.0, requested.unwrap_or(2.0)))
    } else {
        max(0.8, min(1.6, requested.unwrap_or(0.8)))
    };
    let chosen = min(min(target, from_available), to_duration);
    json_number(round(chosen))
}
