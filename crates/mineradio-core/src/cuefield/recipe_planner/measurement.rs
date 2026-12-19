//! `recipe_planner` 的 `measurement` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::shared::{
    abs, arr, clamp01, n0, nn, num_cmp, nv, prop_array, r3, Anchors, GainSegment, Landing,
    Measured, Texture, EMPTY, INVALID_LANDING_ERROR, SAMPLE_STEP,
};

pub(super) fn curve_gain(progress: f64, curve: Option<&Value>) -> f64 {
    let p = clamp01(progress);
    match curve.and_then(Value::as_str) {
        Some("equal-power-in") => (p * PI / 2.0).sin(),
        Some("equal-power-out") => 1.0 - (p * PI / 2.0).cos(),
        _ => p,
    }
}

pub(super) fn gain_at_envelope(envelope: &[GainSegment], time: f64) -> f64 {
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

pub(super) fn build_gain_envelope(timeline: &[Value], deck: &str) -> Vec<GainSegment> {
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
pub(super) fn action_t(action: &Value) -> Option<&Value> {
    if js_truthy(action) {
        action.get("t")
    } else {
        Some(action)
    }
}

pub(super) fn measure_window(timeline: &[Value], threshold: f64) -> Measured {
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

pub(super) fn landing_diagnostics(timeline: &[Value], anchors: &Anchors) -> Landing {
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

pub(super) fn natural_entry_diagnostics(
    timeline: &[Value],
    natural_entry: f64,
    audible_at: f64,
) -> Landing {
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

pub(super) fn density_at(windows: &Value, time: f64) -> f64 {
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

pub(super) fn bars_in_range(profile: &Value, start: f64, end: f64) -> Vec<&Value> {
    prop_array(Some(profile), "bars")
        .iter()
        .filter(|bar| n0(bar.get("end")) > start && n0(bar.get("start")) < end)
        .collect()
}

pub(super) fn texture_at(profile: &Value, start: f64, end: f64) -> Texture {
    let bars = bars_in_range(profile, start, end);
    let collect = |key: &str| -> Vec<f64> { bars.iter().map(|bar| nn(bar.get(key))).collect() };
    Texture {
        energy: clamp01(average(&collect("energy"))),
        low: clamp01(average(&collect("lowDensity"))),
        body: clamp01(average(&collect("bodyDensity"))),
        snap: clamp01(average(&collect("snapDensity"))),
    }
}

pub(super) fn nearest_candidate<'a>(
    profile: &'a Value,
    role: &str,
    time: f64,
) -> Option<&'a Value> {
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

pub(super) fn first_candidate(
    profile: &Value,
    predicate: impl Fn(&Value) -> bool,
) -> Option<&Value> {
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
pub(super) fn downbeat_value(downbeat: &Value) -> f64 {
    if js_truthy(downbeat) && (downbeat.is_object() || downbeat.is_array()) {
        number_or_nan(downbeat.get("time"))
    } else {
        js_number(downbeat)
    }
}

pub(super) fn nearest_downbeat_offset(profile: &Value, time: f64) -> f64 {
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

pub(super) fn bar_length(profile: &Value) -> f64 {
    let bars = prop_array(Some(profile), "bars");
    let first = bars
        .iter()
        .find(|bar| n0(bar.get("end")) > n0(bar.get("start")));
    match first {
        Some(first) => r3(n0(first.get("end")) - n0(first.get("start"))),
        None => max(1.0, to_number_opt(profile.get("gridStep"), 0.5) * 4.0),
    }
}
