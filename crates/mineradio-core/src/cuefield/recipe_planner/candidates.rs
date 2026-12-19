//! `recipe_planner` 的 `candidates` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::measurement::{landing_diagnostics, measure_window, natural_entry_diagnostics};
use super::safety::{safety_assessment, safety_timeline};
use super::shared::{
    n0, nv, obj, prop, r3, string_or_fallback, sv, t0, Anchors, Assessment, Candidate, Scores,
    WINDOW_THRESHOLD,
};

pub(super) fn reason_list(items: &[&str]) -> Value {
    Value::Array(items.iter().map(|item| sv(item)).collect())
}

pub(super) fn risk_list(items: &[&str]) -> Vec<Value> {
    items.iter().map(|item| sv(item)).collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn base_candidate(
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

pub(super) fn clean_boundary_timing(exit: Option<&Value>) -> (&'static str, f64, f64) {
    let kind = string_or_fallback(prop(exit, "type"), "").to_lowercase();
    match kind.as_str() {
        "natural-tail" => ("a-tail-release", 0.6, 0.0),
        "release" | "outro" => ("a-tail-release", 0.45, 0.0),
        "post-hook-boundary" => ("short-breath", 0.08, 0.18),
        _ => ("dry-downbeat", 0.08, 0.0),
    }
}

pub(super) fn make_clean_boundary_handoff(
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

pub(super) fn aligned_b_start(anchors: &Anchors, play_at: f64, handoff_at: f64) -> f64 {
    max(
        0.0,
        r3(t0(anchors.b_anchor) - (t0(handoff_at) - t0(play_at))),
    )
}

pub(super) fn make_long_blend(anchors: &Anchors, scores: &Scores) -> Candidate {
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

pub(super) fn make_filtered_pickup(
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

pub(super) fn make_bass_handoff(
    anchors: &Anchors,
    scores: &Scores,
    assessment: &Assessment,
) -> Candidate {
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

pub(super) fn safety_fallback(anchors: &Anchors) -> Vec<Value> {
    safety_timeline(t0(anchors.b_anchor), "short", Some(3.4)).timeline
}

pub(super) fn make_spectral_emergence(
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

pub(super) fn make_quick_fade(anchors: &Anchors, scores: &Scores) -> Candidate {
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

pub(super) fn make_echo_out(
    anchors: &Anchors,
    scores: &Scores,
    assessment: &Assessment,
) -> Candidate {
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

pub(super) fn make_source_loop_roll(
    anchors: &Anchors,
    scores: &Scores,
    assessment: &Assessment,
) -> Candidate {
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

pub(super) fn make_hook_teaser(
    anchors: &Anchors,
    scores: &Scores,
    assessment: &Assessment,
) -> Candidate {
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

pub(super) fn make_harmonic_double_drop(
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

pub(super) fn make_tease_roll_double_drop(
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

pub(super) fn make_safety_long_blend(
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
