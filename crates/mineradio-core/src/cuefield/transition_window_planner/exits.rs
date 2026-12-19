//! `transition_window_planner` 的 `exits` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::shared::{
    array_or_empty, clamp01, compare_numbers, non_empty_array, normalize_penalty, profile_of,
    set_number, spread, structure_map_of, structure_vocal_windows,
};

/// `exitSourceCandidates(analysis)`。
pub(super) fn exit_source_candidates(analysis: &Value) -> Vec<Value> {
    let structure_exits = structure_map_of(analysis)
        .and_then(|structure| non_empty_array(structure.get("exitCandidates")))
        .unwrap_or(&[]);
    let source: Vec<&Value> = if structure_exits.is_empty() {
        array_or_empty(and_prop(analysis, "candidates").filter(|value| js_truthy(value)))
            .iter()
            .filter(|candidate| {
                js_truthy(candidate)
                    && candidate.get("role").and_then(Value::as_str) == Some("exit")
            })
            .collect()
    } else {
        structure_exits.iter().collect()
    };
    source
        .into_iter()
        .filter(|candidate| {
            js_truthy(candidate) && candidate.get("role").and_then(Value::as_str) == Some("exit")
        })
        .cloned()
        .collect()
}

/// `sourceExits(analysis, protectedUntil)`。
pub(super) fn source_exits(analysis: &Value, protected_until: f64) -> Vec<Value> {
    exit_source_candidates(analysis)
        .into_iter()
        .filter(|candidate| to_number_opt(candidate.get("time"), 0.0) >= protected_until)
        .collect()
}

/// `scoreWindowExit(candidate)`。
pub(crate) fn score_window_exit(candidate: Option<&Value>) -> f64 {
    let mut score = clamp01(to_number_opt(and_prop_opt(candidate, "confidence"), 0.0));
    if and_prop_opt(candidate, "type").and_then(Value::as_str) == Some("release") {
        score += 0.18;
    }
    if to_number_opt(and_prop_opt(candidate, "energyAfter"), 0.0)
        < to_number_opt(and_prop_opt(candidate, "energyBefore"), 0.0)
    {
        score += 0.08;
    }
    clamp01(score - normalize_penalty(and_prop_opt(candidate, "latePenalty")))
}

/// `activeVocalWindow(windows, time)`：返回命中的窗口（没有则 `None`）。
pub(super) fn active_vocal_window(windows: Option<&Value>, time: f64) -> Option<Value> {
    array_or_empty(windows)
        .iter()
        .find(|window| {
            to_number_opt(window.get("start"), 0.0) + LANDING_TOLERANCE_SEC < time
                && to_number_opt(window.get("end"), 0.0) > time
        })
        .cloned()
}

/// `completeCleanExit(candidate, vocalWindows, duration)`。
pub(super) fn complete_clean_exit(
    candidate: &Value,
    vocal_windows: Option<&Value>,
    duration: f64,
) -> Value {
    let time = to_number_opt(candidate.get("time"), 0.0);
    let Some(active) = active_vocal_window(vocal_windows, time) else {
        return candidate.clone();
    };
    let completed_at = round_cue(to_number_opt(active.get("end"), 0.0));
    let mut map = spread(Some(candidate));
    map.insert(
        "type".to_string(),
        Value::String("vocal-end-boundary".into()),
    );
    set_number(&mut map, "time", completed_at);
    set_number(
        &mut map,
        "exitRatio",
        if duration > 0.0 {
            round_cue(completed_at / duration)
        } else {
            0.0
        },
    );
    Value::Object(map)
}

/// `restoreCleanEntry(candidate, vocalWindows)`。
pub(super) fn restore_clean_entry(candidate: &Value, vocal_windows: Option<&Value>) -> Value {
    let play_from = to_number_opt(
        candidate.get("playFrom"),
        to_number_opt(candidate.get("time"), 0.0),
    );
    match active_vocal_window(vocal_windows, play_from) {
        Some(active) => {
            let mut map = spread(Some(candidate));
            set_number(
                &mut map,
                "playFrom",
                round_cue(to_number_opt(active.get("start"), 0.0)),
            );
            Value::Object(map)
        }
        None => candidate.clone(),
    }
}

/// `exitsForPolicy(exits, duration, policy)`。
pub(super) fn exits_for_policy(exits: &[Value], duration: f64, policy: &Value) -> Vec<Value> {
    let range: &[Value] = match and_prop(policy, "preferredExitRange") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let min_ratio = range.first().map(js_number).unwrap_or(f64::NAN);
    let max_ratio = range.get(1).map(js_number).unwrap_or(f64::NAN);
    if !min_ratio.is_finite() || !max_ratio.is_finite() {
        return exits.to_vec();
    }
    let target = max(1.0, duration);
    let in_range: Vec<Value> = exits
        .iter()
        .filter(|candidate| {
            let ratio = to_number_opt(candidate.get("time"), 0.0) / target;
            ratio >= min_ratio && ratio <= max_ratio
        })
        .cloned()
        .collect();
    if !in_range.is_empty()
        || !js_truthy(policy)
        || policy.get("route").and_then(Value::as_str) == Some("structure-mix")
    {
        if !in_range.is_empty() {
            in_range
        } else {
            exits.to_vec()
        }
    } else {
        Vec::new()
    }
}

/// `exitOptions(analysis, protectedUntil, policy)`。
pub(super) fn exit_options(analysis: &Value, protected_until: f64, policy: &Value) -> Vec<Value> {
    let profile = profile_of(Some(analysis));
    let duration = to_number_opt(profile.get("duration"), 0.0);
    let vocal_windows = structure_vocal_windows(analysis);
    let exits = exits_for_policy(&source_exits(analysis, protected_until), duration, policy);
    let mut completed: Vec<Value> =
        if policy.get("route").and_then(Value::as_str) == Some("clean-boundary-handoff") {
            exits
                .iter()
                .map(|candidate| complete_clean_exit(candidate, vocal_windows, duration))
                .collect()
        } else {
            exits
        };
    completed.sort_by(|left, right| {
        let primary = compare_numbers(
            score_window_exit(Some(right)) - score_window_exit(Some(left)),
            0.0,
        );
        if primary != Ordering::Equal {
            return primary;
        }
        compare_numbers(
            to_number_opt(left.get("time"), 0.0) - to_number_opt(right.get("time"), 0.0),
            0.0,
        )
    });
    completed.truncate(8);
    completed
}

// ===== 连续性 =====
