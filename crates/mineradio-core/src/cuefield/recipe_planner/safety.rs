//! `recipe_planner` 的 `safety` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::anchors::tempo_family_assessment;
use super::measurement::{measure_window, nearest_candidate};
use super::shared::{
    abs, arr, clamp01, first_truthy, n0, nn, nv, obj, prop, prop_array, r3, string_only,
    string_or_fallback, sv, t0, tn, Assessment, Candidate, Musical, SafetyExec, Tempo,
    WINDOW_THRESHOLD,
};

pub(super) fn musical_assessment(from: &Value, to: &Value) -> Musical {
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

pub(super) fn safety_assessment(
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

pub(super) fn safety_timeline(b_landing_at: f64, class: &str, duration: Option<f64>) -> SafetyExec {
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

pub(super) fn chosen_overlap(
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
