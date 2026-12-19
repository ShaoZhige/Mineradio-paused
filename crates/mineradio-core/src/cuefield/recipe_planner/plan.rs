//! `recipe_planner` 的 `plan` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::anchors::{common_scores, pick_anchors};
use super::candidates::{
    make_bass_handoff, make_clean_boundary_handoff, make_echo_out, make_filtered_pickup,
    make_harmonic_double_drop, make_hook_teaser, make_long_blend, make_quick_fade,
    make_safety_long_blend, make_source_loop_roll, make_spectral_emergence,
    make_tease_roll_double_drop,
};
use super::eligibility::{recipe_eligibility, Eligibility, EligibilityContext};
use super::safety::{chosen_overlap, safety_assessment};
use super::shared::{
    arr, n0, num_cmp, nv, obj, prop, r3, string_or_fallback, sv, Assessment, Candidate,
};

pub(super) fn assessment_entries(assessment: &Assessment) -> Vec<(String, Value)> {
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

pub(super) fn anchors_merged(candidate: &Candidate, assessment: Option<&Assessment>) -> Value {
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

pub(super) fn window_value(candidate: &Candidate) -> Value {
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

pub(super) fn candidate_value(candidate: &Candidate, assessment: Option<&Assessment>) -> Value {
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

pub(super) struct EvalItem {
    pub(super) candidate: Candidate,
    pub(super) eligibility: Eligibility,
    pub(super) selection_score: f64,
}

pub(super) fn array_or_empty(value: Option<&Value>) -> &[Value] {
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
    use super::super::measurement::{build_gain_envelope, gain_at_envelope, measure_window};
    use super::super::safety::build_safety_timeline_for_anchors;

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
