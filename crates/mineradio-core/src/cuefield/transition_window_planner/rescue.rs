//! `transition_window_planner` 的 `rescue` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::evidence::local_musical_evidence_for;
use super::exits::source_exits;
use super::landing::landing_kind;
use super::shared::{
    array_or_empty, ceil_millisecond, clamp01, compare_numbers, floor_millisecond, set_number,
    spread, structure_vocal_windows, MINIMUM_TERMINAL_OVERLAP,
};

/// `terminalRescuePolicy(policy, fromProfile, protectedUntil)`。
pub(super) fn terminal_rescue_policy(
    policy: &Value,
    from_profile: &Value,
    protected_until: f64,
) -> Value {
    let duration = max(1.0, to_number_opt(from_profile.get("duration"), 0.0));
    let protected_ratio =
        clamp01(to_number_opt(Some(&json_number(protected_until)), 0.0) / duration);
    let mut reasons: Vec<Value> = array_or_empty(and_prop_opt(Some(policy), "reasons")).to_vec();
    reasons.push(Value::String("no-valid-window".into()));
    reasons.truncate(4);
    let mut map = spread(Some(policy));
    map.insert("route".to_string(), Value::String("terminal-rescue".into()));
    map.insert(
        "compatibilityClass".to_string(),
        Value::String("uncertain".into()),
    );
    map.insert(
        "contrastDirection".to_string(),
        Value::String("unknown".into()),
    );
    map.insert(
        "preferredExitRange".to_string(),
        json!([
            json_number(max(0.88, protected_ratio)),
            json_number(max(0.96, protected_ratio)),
        ]),
    );
    map.insert(
        "entryPolicy".to_string(),
        Value::String("start-or-downbeat".into()),
    );
    map.insert("overlapClass".to_string(), Value::String("short".into()));
    map.insert(
        "recipe".to_string(),
        Value::String("terminal-rescue".into()),
    );
    map.insert("reasons".to_string(), Value::Array(reasons));
    Value::Object(map)
}

/// `technicalFailure(errorCode, rejected = [])`。
pub(super) fn technical_failure(error_code: &str, rejected: &[Value]) -> Value {
    let mut rejection_reasons: Vec<Value> =
        vec![Value::String("no valid complete transition window".into())];
    if !rejected.is_empty() {
        rejection_reasons.push(Value::String("structural windows rejected".into()));
    }
    json!({
        "exit": null,
        "entry": {
            "type": "start",
            "role": "entry",
            "source": "fallback",
            "time": 0,
            "playFrom": 0,
            "landingAt": 0,
            "landingType": "start",
            "confidence": 0.35,
        },
        "sectionChoice": null,
        "recipeCandidate": {
            "recipe": "technical-failure",
            "score": 0,
            "timeline": [],
            "window": {
                "audibleStart": null,
                "audibleEnd": null,
                "audibleOverlap": null,
                "preRollDuration": null,
                "handoffOffset": null,
                "runwayAvailable": false,
                "landingError": null,
            },
        },
        "timeline": [],
        "mixStart": null,
        "handoffAt": null,
        "audibleOverlap": null,
        "preRollDuration": null,
        "exitRatio": null,
        "energyContinuity": null,
        "grooveContinuity": null,
        "tempoCompatibility": null,
        "localMusicalEvidence": null,
        "score": 0,
        "rejectionReasons": Value::Array(rejection_reasons),
        "errorCode": error_code,
        "technicalFailure": true,
        "routeFallbackUsed": false,
    })
}

/// `terminalStartAfterVocal(windows, requested, duration)`。
pub(super) fn terminal_start_after_vocal(
    windows: Option<&Value>,
    requested: f64,
    duration: f64,
) -> f64 {
    let mut candidate = requested;
    let mut sorted: Vec<Value> = array_or_empty(windows).to_vec();
    sorted.sort_by(|left, right| {
        compare_numbers(
            to_number_opt(and_prop_opt(Some(left), "start"), 0.0)
                - to_number_opt(and_prop_opt(Some(right), "start"), 0.0),
            0.0,
        )
    });
    for window in &sorted {
        let start = to_number_opt(and_prop_opt(Some(window), "start"), f64::NAN);
        let end = to_number_opt(and_prop_opt(Some(window), "end"), f64::NAN);
        if start.is_finite() && end.is_finite() && end > candidate && start < candidate + 0.6 {
            candidate = end + 0.12;
        }
    }
    if duration - candidate >= MINIMUM_TERMINAL_OVERLAP {
        ceil_millisecond(candidate)
    } else {
        ceil_millisecond(requested)
    }
}

/// `effectiveSourceEnd(profile)`：按能量窗尾巴推可听结束点。
pub(super) fn effective_source_end(profile: &Value) -> f64 {
    let duration = max(0.0, to_number_opt(profile.get("duration"), 0.0));
    let energy_windows = and_prop_opt(and_prop_opt(Some(profile), "windows"), "energy");
    let mut energy: Vec<(f64, f64, f64)> = array_or_empty(energy_windows)
        .iter()
        .map(|window| {
            (
                to_number_opt(window.get("start"), f64::NAN),
                to_number_opt(window.get("end"), f64::NAN),
                to_number_opt(window.get("value"), f64::NAN),
            )
        })
        .filter(|(start, end, value)| {
            start.is_finite() && end.is_finite() && value.is_finite() && end > start
        })
        .collect();
    energy.sort_by(|left, right| compare_numbers(left.0, right.0));
    let Some(last) = energy.last() else {
        return duration;
    };
    if last.1 < duration - 0.25 {
        return duration;
    }
    let mut index: isize = energy.len() as isize - 1;
    while index >= 0 && energy[index as usize].2 <= 0.001 {
        index -= 1;
    }
    if index < 0 || index == energy.len() as isize - 1 {
        return duration;
    }
    let trailing_start = energy[(index + 1) as usize].0;
    if duration - trailing_start >= MINIMUM_TERMINAL_OVERLAP {
        floor_millisecond(trailing_start)
    } else {
        duration
    }
}

/// `classCIntroTrim(toAnalysis, toProfile, overlapDuration)`。
pub(super) fn class_c_intro_trim(
    to_analysis: &Value,
    to_profile: &Value,
    overlap_duration: f64,
) -> f64 {
    let bars: Vec<&Value> = array_or_empty(and_prop_opt(Some(to_profile), "bars"))
        .iter()
        .filter(|bar| {
            js_number_opt(and_prop_opt(Some(bar), "start")).is_finite()
                && js_number_opt(and_prop_opt(Some(bar), "end")).is_finite()
        })
        .collect();
    let mut bars = bars;
    bars.sort_by(|left, right| {
        compare_numbers(
            to_number_opt(and_prop_opt(Some(left), "start"), 0.0)
                - to_number_opt(and_prop_opt(Some(right), "start"), 0.0),
            0.0,
        )
    });
    let Some(current) = bars.iter().find(|bar| {
        to_number_opt(and_prop_opt(Some(bar), "start"), 0.0) <= overlap_duration
            && to_number_opt(and_prop_opt(Some(bar), "end"), 0.0) > overlap_duration
    }) else {
        return 0.0;
    };
    let Some(next) = bars.iter().find(|bar| {
        to_number_opt(and_prop_opt(Some(bar), "start"), 0.0) > overlap_duration
            && to_number_opt(and_prop_opt(Some(bar), "start"), 0.0) <= overlap_duration + 1.5
    }) else {
        return 0.0;
    };
    let mut vocal_starts: Vec<f64> = array_or_empty(structure_vocal_windows(to_analysis))
        .iter()
        .map(|window| to_number_opt(window.get("start"), f64::NAN))
        .filter(|value| value.is_finite())
        .collect();
    vocal_starts.sort_by(|left, right| compare_numbers(*left, *right));
    let Some(first_vocal_start) = vocal_starts.first().copied() else {
        return 0.0;
    };
    if first_vocal_start < to_number_opt(next.get("start"), 0.0) + 0.5 {
        return 0.0;
    }
    let energy_safe =
        to_number_opt(next.get("energy"), 0.0) >= to_number_opt(current.get("energy"), 0.0) * 0.98;
    let current_body = to_number_opt(current.get("bodyDensity"), 0.0);
    let body_lift =
        to_number_opt(next.get("bodyDensity"), 0.0) >= max(current_body + 0.04, current_body * 1.5);
    let current_snap = to_number_opt(current.get("snapDensity"), 0.0);
    let snap_lift =
        to_number_opt(next.get("snapDensity"), 0.0) >= max(current_snap + 0.02, current_snap * 1.5);
    if energy_safe && (body_lift || snap_lift) {
        round_cue(to_number_opt(next.get("start"), 0.0) - overlap_duration)
    } else {
        0.0
    }
}

/// `terminalRescueMode(windows, mixStart, overlapDuration, policy)`。
pub(super) fn terminal_rescue_mode(
    windows: Option<&Value>,
    mix_start: f64,
    overlap_duration: f64,
    policy: &Value,
) -> (&'static str, &'static str, &'static str) {
    let vocal_conflict = array_or_empty(windows).iter().any(|window| {
        let start = to_number_opt(window.get("start"), f64::NAN);
        let end = to_number_opt(window.get("end"), f64::NAN);
        start.is_finite()
            && end.is_finite()
            && end > mix_start + 0.05
            && start < mix_start + overlap_duration
    });
    if vocal_conflict {
        return ("A", "vocal-release", "outgoing-vocal-conflict");
    }
    let energy_contrast_reasons = [
        "snap-rise",
        "snap-release",
        "energy-tempo-rise",
        "energy-tempo-release",
        "style-bridge-mismatch",
    ];
    let has_energy_contrast = array_or_empty(and_prop_opt(Some(policy), "reasons"))
        .iter()
        .any(|reason| {
            reason
                .as_str()
                .is_some_and(|reason| energy_contrast_reasons.contains(&reason))
        });
    if has_energy_contrast {
        return ("B", "staged-energy-bridge", "energy-contrast");
    }
    ("C", "limited-window-crossfade", "limited-transition-window")
}

/// `terminalRescueTimeline(...)` 的执行参数与动作序列。
pub(super) struct RescueTimeline {
    a_fade_duration: f64,
    b_rise_at: f64,
    b_rise_duration: f64,
    timeline: Vec<Value>,
}

/// `terminalRescueTimeline(mode, opts)`。
pub(super) fn terminal_rescue_timeline(
    rescue_class: &str,
    b_start: f64,
    landing_offset: f64,
    overlap_duration: f64,
    a_fade_at: f64,
) -> RescueTimeline {
    let handoff = json!({
        "t": json_number(overlap_duration),
        "deck": "B",
        "op": "handoff",
    });
    let play = json!({
        "t": 0,
        "deck": "B",
        "op": "play",
        "at": json_number(b_start),
        "volume": 0,
    });
    if rescue_class == "A" {
        let b_rise_at = 0.0;
        let b_rise_duration = js_round(max(0.8, landing_offset) * 1000.0);
        let a_fade_duration = b_rise_duration;
        let timeline = vec![
            play,
            json!({
                "t": json_number(a_fade_at),
                "deck": "A",
                "op": "volume",
                "value": 0,
                "duration": json_number(a_fade_duration),
                "curve": "equal-power-out",
            }),
            json!({
                "t": json_number(b_rise_at),
                "deck": "B",
                "op": "volume",
                "value": 1,
                "duration": json_number(b_rise_duration),
                "curve": "equal-power-in",
            }),
            handoff,
        ];
        return RescueTimeline {
            a_fade_duration,
            b_rise_at,
            b_rise_duration,
            timeline,
        };
    }
    if rescue_class == "B" {
        let a_fade_duration = js_round(overlap_duration * 1000.0);
        let b_rise_at = round_cue(min(0.35, landing_offset * 0.14));
        let b_rise_duration = js_round(max(0.8, landing_offset - b_rise_at) * 1000.0);
        let stage_at = round_cue(min(0.35, landing_offset * 0.16));
        let final_at = round_cue(max(stage_at + 0.9, overlap_duration * 0.5));
        let stage_duration = js_round(max(0.2, final_at - stage_at) * 1000.0);
        let final_duration = js_round(max(0.2, overlap_duration - final_at) * 1000.0);
        let timeline = vec![
            play,
            json!({"t": 0, "deck": "B", "op": "bass", "value": 0.25, "duration": 0}),
            json!({"t": 0, "deck": "B", "op": "filter", "type": "highpass", "value": 900, "duration": 0}),
            json!({
                "t": 0,
                "deck": "A",
                "op": "bass",
                "value": 0.82,
                "duration": json_number(js_round(overlap_duration * 1000.0)),
            }),
            json!({
                "t": json_number(a_fade_at),
                "deck": "A",
                "op": "volume",
                "value": 0,
                "duration": json_number(a_fade_duration),
                "curve": "equal-power-out",
            }),
            json!({
                "t": json_number(b_rise_at),
                "deck": "B",
                "op": "volume",
                "value": 1,
                "duration": json_number(b_rise_duration),
                "curve": "equal-power-in",
            }),
            json!({
                "t": json_number(stage_at),
                "deck": "B",
                "op": "filter",
                "type": "highpass",
                "value": 450,
                "duration": json_number(stage_duration),
            }),
            json!({
                "t": json_number(stage_at),
                "deck": "B",
                "op": "bass",
                "value": 0.55,
                "duration": json_number(stage_duration),
            }),
            json!({
                "t": json_number(final_at),
                "deck": "B",
                "op": "filter",
                "type": "none",
                "value": 0,
                "duration": json_number(final_duration),
            }),
            json!({
                "t": json_number(final_at),
                "deck": "B",
                "op": "bass",
                "value": 1,
                "duration": json_number(final_duration),
            }),
            handoff,
        ];
        return RescueTimeline {
            a_fade_duration,
            b_rise_at,
            b_rise_duration,
            timeline,
        };
    }
    let a_fade_duration = js_round(max(0.2, overlap_duration - a_fade_at) * 1000.0);
    let b_rise_at = 0.0;
    let b_rise_duration = js_round(landing_offset * 1000.0);
    let timeline = vec![
        play,
        json!({
            "t": json_number(a_fade_at),
            "deck": "A",
            "op": "volume",
            "value": 0,
            "duration": json_number(a_fade_duration),
            "curve": "equal-power-out",
        }),
        json!({
            "t": json_number(b_rise_at),
            "deck": "B",
            "op": "volume",
            "value": 1,
            "duration": json_number(b_rise_duration),
            "curve": "equal-power-in",
        }),
        handoff,
    ];
    RescueTimeline {
        a_fade_duration,
        b_rise_at,
        b_rise_duration,
        timeline,
    }
}

/// `Number(value)` 的 `Option` 版本（缺失是 `NaN`，`null` 是 `0`）。
pub(super) fn js_number_opt(value: Option<&Value>) -> f64 {
    match value {
        Some(value) => js_number(value),
        None => f64::NAN,
    }
}

/// `terminalRescue(fromAnalysis, toAnalysis, fromProfile, toProfile, protectedUntil, policy, rejected, entries = [])`。
#[allow(clippy::too_many_arguments)]
pub(super) fn terminal_rescue(
    from_analysis: &Value,
    to_analysis: &Value,
    from_profile: &Value,
    to_profile: &Value,
    protected_until: f64,
    policy: &Value,
    rejected: &[Value],
    entries: &[Value],
) -> Value {
    let duration = max(0.0, to_number_opt(from_profile.get("duration"), 0.0));
    let source_end = effective_source_end(from_profile);
    let target_duration = max(0.0, to_number_opt(to_profile.get("duration"), 0.0));
    let protected_boundary = to_number_opt(Some(&json_number(protected_until)), 0.0);
    if duration <= 0.0 || duration.is_nan() {
        return technical_failure("TERMINAL_RESCUE_INVALID_DURATION", rejected);
    }
    if target_duration <= 0.0 || target_duration.is_nan() {
        return technical_failure("TERMINAL_RESCUE_INVALID_TARGET_DURATION", rejected);
    }
    if target_duration < MINIMUM_TERMINAL_OVERLAP - 0.000001 {
        return technical_failure("TERMINAL_RESCUE_INSUFFICIENT_TARGET_RUNWAY", rejected);
    }
    if source_end - protected_boundary < MINIMUM_TERMINAL_OVERLAP - 0.000001 {
        return technical_failure(
            "TERMINAL_RESCUE_INSUFFICIENT_POST_PROTECTION_RUNWAY",
            rejected,
        );
    }
    let range: &[Value] = match policy.get("preferredExitRange") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let min_ratio = range.first().map(js_number).unwrap_or(f64::NAN);
    let max_ratio = range.get(1).map(js_number).unwrap_or(f64::NAN);
    let mut range_exits: Vec<Value> = source_exits(from_analysis, protected_until)
        .into_iter()
        .filter(|candidate| {
            let time = to_number_opt(candidate.get("time"), f64::NAN);
            let ratio = time / max(1.0, duration);
            time.is_finite()
                && ratio >= min_ratio
                && ratio <= max_ratio
                && source_end - time >= MINIMUM_TERMINAL_OVERLAP - 0.000001
        })
        .collect();
    range_exits.sort_by(|left, right| {
        compare_numbers(
            to_number_opt(right.get("time"), 0.0) - to_number_opt(left.get("time"), 0.0),
            0.0,
        )
    });
    let selected_exit = range_exits.first().cloned();
    let preferred_start = match &selected_exit {
        Some(exit) => to_number_opt(exit.get("time"), 0.0),
        None => max(protected_boundary, min(source_end - 3.6, duration * 0.92)),
    };
    let requested_mix_start = match &selected_exit {
        Some(exit) => ceil_millisecond(max(
            protected_boundary,
            to_number_opt(exit.get("time"), 0.0),
        )),
        None => ceil_millisecond(max(
            protected_boundary,
            min(source_end - MINIMUM_TERMINAL_OVERLAP, preferred_start),
        )),
    };
    let vocal_windows = structure_vocal_windows(from_analysis);
    let safe_mix_start = terminal_start_after_vocal(vocal_windows, requested_mix_start, duration);
    let safe_overlap_duration = floor_millisecond(max(
        0.0,
        min(3.4, min(source_end - safe_mix_start, target_duration)),
    ));
    let (rescue_class, variant, rescue_reason) =
        terminal_rescue_mode(vocal_windows, safe_mix_start, safe_overlap_duration, policy);
    let vocal_bed_lead = round_cue(max(0.0, safe_mix_start - requested_mix_start));
    let use_vocal_bed = rescue_class == "C"
        && vocal_bed_lead >= 0.5
        && source_end - requested_mix_start >= 4.6
        && target_duration >= 4.6;
    let mix_start = if use_vocal_bed {
        requested_mix_start
    } else {
        safe_mix_start
    };
    let overlap_duration = floor_millisecond(max(
        0.0,
        min(
            if use_vocal_bed { 5.8 } else { 3.4 },
            min(source_end - mix_start, target_duration),
        ),
    ));
    let a_fade_at = if use_vocal_bed { vocal_bed_lead } else { 0.0 };
    let landing_offset = round_cue(max(
        1.65,
        min(overlap_duration - 0.35, overlap_duration * 0.72),
    ));
    let fallback_intro_trim = if rescue_class == "C" && !use_vocal_bed {
        class_c_intro_trim(to_analysis, to_profile, overlap_duration)
    } else {
        0.0
    };
    let trusted_entry = entries
        .iter()
        .find(|candidate| {
            let kind = landing_kind(Some(candidate));
            let landing_at = to_number_opt(candidate.get("landingAt"), 0.0);
            (kind == "hook" || kind == "drop")
                && to_number_opt(candidate.get("confidence"), 0.0) >= 0.6
                && landing_at >= landing_offset
                && landing_at + overlap_duration - landing_offset <= target_duration
        })
        .cloned();
    let requested_landing = match &trusted_entry {
        Some(entry) => to_number_opt(entry.get("landingAt"), 0.0),
        None => landing_offset + fallback_intro_trim,
    };
    let b_start = round_cue(max(0.0, requested_landing - landing_offset));
    let actual_landing = round_cue(b_start + landing_offset);
    let entry = match &trusted_entry {
        Some(entry) => {
            let mut map = spread(Some(entry));
            set_number(&mut map, "playFrom", b_start);
            set_number(&mut map, "landingAt", requested_landing);
            Value::Object(map)
        }
        None => json!({
            "type": "start",
            "role": "entry",
            "source": "fallback",
            "time": 0,
            "playFrom": json_number(b_start),
            "landingAt": json_number(actual_landing),
            "landingType": "start",
            "confidence": 0.35,
        }),
    };
    let execution = terminal_rescue_timeline(
        rescue_class,
        b_start,
        landing_offset,
        overlap_duration,
        a_fade_at,
    );
    let fallback_timeline = vec![
        json!({
            "t": 0,
            "deck": "B",
            "op": "play",
            "at": json_number(b_start),
            "volume": 0,
        }),
        json!({
            "t": json_number(a_fade_at),
            "deck": "A",
            "op": "volume",
            "value": 0,
            "duration": json_number(execution.a_fade_duration),
            "curve": "equal-power-out",
        }),
        json!({
            "t": json_number(execution.b_rise_at),
            "deck": "B",
            "op": "volume",
            "value": 1,
            "duration": json_number(execution.b_rise_duration),
            "curve": "equal-power-in",
        }),
        json!({
            "t": json_number(overlap_duration),
            "deck": "B",
            "op": "handoff",
        }),
    ];
    let audible_start = execution.b_rise_at
        + (execution.b_rise_duration / 1000.0) * (0.08f64.asin() / (std::f64::consts::PI / 2.0));
    let audible_end = a_fade_at
        + (execution.a_fade_duration / 1000.0) * (0.08f64.acos() / (std::f64::consts::PI / 2.0));
    let audible_overlap = round_cue(max(0.0, audible_end - audible_start));
    let exit = match &selected_exit {
        Some(exit) => {
            let mut map = spread(Some(exit));
            set_number(&mut map, "time", mix_start);
            Value::Object(map)
        }
        None => json!({
            "type": "terminal-boundary",
            "role": "exit",
            "source": "fallback",
            "time": json_number(mix_start),
        }),
    };
    let local_musical_evidence =
        local_musical_evidence_for(from_analysis, to_analysis, Some(&exit), Some(&entry));
    let mut rejection_reasons: Vec<Value> =
        vec![Value::String("no valid complete transition window".into())];
    if !rejected.is_empty() {
        rejection_reasons.push(Value::String("structural windows rejected".into()));
    }
    json!({
        "exit": exit,
        "entry": entry,
        "sectionChoice": null,
        "recipeCandidate": {
            "recipe": "terminal-rescue",
            "variant": variant,
            "rescueClass": rescue_class,
            "rescueReason": rescue_reason,
            "score": 0,
            "timeline": Value::Array(execution.timeline.clone()),
            "fallbackTimeline": Value::Array(fallback_timeline),
            "window": {
                "audibleStart": 0,
                "audibleEnd": json_number(round_cue(audible_end)),
                "audibleOverlap": json_number(audible_overlap),
                "preRollDuration": json_number(round_cue(audible_start)),
                "handoffOffset": json_number(overlap_duration),
                "runwayAvailable": true,
                "landingError": json_number(round_cue(actual_landing - requested_landing)),
            },
        },
        "timeline": Value::Array(execution.timeline),
        "rescueClass": rescue_class,
        "rescueReason": rescue_reason,
        "effectiveSourceEnd": json_number(source_end),
        "mixStart": json_number(mix_start),
        "handoffAt": json_number(round_cue(mix_start + overlap_duration)),
        "audibleOverlap": json_number(audible_overlap),
        "preRollDuration": json_number(round_cue(audible_start)),
        "exitRatio": json_number(round_cue(mix_start / max(1.0, duration))),
        "energyContinuity": 0.35,
        "grooveContinuity": 0.35,
        "tempoCompatibility": 0,
        "localMusicalEvidence": local_musical_evidence,
        "score": 0,
        "rejectionReasons": Value::Array(rejection_reasons),
        "routeFallbackUsed": true,
    })
}

// ===== cadence 兜底链 =====

/// `evidenceForTime(records, time)`：时间差 <= 0.05 的第一条记录。
pub(super) fn evidence_for_time(records: Option<&Value>, time: f64) -> Value {
    for record in array_or_empty(records) {
        let number = js_number_opt(and_prop_opt(Some(record), "time"));
        if number.is_finite() && (number - time).abs() <= LANDING_TOLERANCE_SEC {
            return record.clone();
        }
    }
    Value::Null
}

/// `overlapsWindow(windows, start, end)`。
pub(super) fn overlaps_window(windows: Option<&Value>, start: f64, end: f64) -> bool {
    array_or_empty(windows).iter().any(|window| {
        to_number_opt(window.get("end"), f64::NAN) > start
            && to_number_opt(window.get("start"), f64::NAN) < end
    })
}
