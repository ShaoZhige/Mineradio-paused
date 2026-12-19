//! `transition_window_planner` 的 `cadence` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::evidence::{local_musical_evidence_for, musical_evidence_for};
use super::exits::{exit_source_candidates, score_window_exit};
use super::landing::{landing_kind, source_landings};
use super::rescue::{evidence_for_time, overlaps_window};
use super::scoring::{rank_window, recipe_section_entry};
use super::shared::{
    array_or_empty, clamp, clamp01, compare_numbers, set_number, set_optional, spread,
    structure_vocal_windows,
};

/// `cadencePolicy(protectedUntil, duration)`。
pub(super) fn cadence_policy(protected_until: f64, duration: f64) -> Value {
    json!({
        "route": "clean-boundary-handoff",
        "compatibilityClass": "conservative",
        "contrastDirection": "unknown",
        "preferredExitRange": [
            json_number(clamp(
                to_number_opt(Some(&json_number(protected_until)), 0.0) / max(1.0, duration),
                0.0,
                1.0,
            )),
            1,
        ],
        "entryPolicy": "natural-entry",
        "overlapClass": "none",
        "recipe": "clean-boundary-handoff",
        "reasons": ["cadence-evidence-verified"],
    })
}

/// `strictFallbackPolicy(reasons)`：`Set` 去重后取前 4 条。
pub(super) fn strict_fallback_policy(reasons: &[String]) -> Value {
    let mut unique: Vec<String> = Vec::new();
    for reason in reasons {
        if !unique.contains(reason) {
            unique.push(reason.clone());
        }
    }
    unique.truncate(4);
    json!({
        "route": "cadence-fallback",
        "compatibilityClass": "conservative",
        "contrastDirection": "unknown",
        "preferredExitRange": [0.8, 1],
        "entryPolicy": "source-zero",
        "overlapClass": "short",
        "recipe": "end-of-track-crossfade",
        "reasons": Value::Array(unique.into_iter().map(Value::String).collect::<Vec<_>>()),
    })
}

/// `cadenceCompleteResult(...)`：返回 `null` 或 `{ chosen, policy }`。
#[allow(clippy::too_many_arguments)]
pub(super) fn cadence_complete_result(
    from_analysis: &Value,
    to_analysis: &Value,
    from_profile: &Value,
    to_profile: &Value,
    protected_until: f64,
    exits: &[Value],
    entries: &[Value],
    decisions: &[Value],
    recent_recipes: &[String],
) -> Option<(Value, Value)> {
    let mut accepted: Vec<&Value> = decisions
        .iter()
        .filter(|decision| {
            and_prop_opt(Some(decision), "result")
                .and_then(|result| result.get("eligible"))
                .map(js_truthy)
                .unwrap_or(false)
        })
        .collect();
    accepted.sort_by(|left, right| {
        let left_time = to_number_opt(and_prop_opt(and_prop_opt(Some(left), "exit"), "time"), 0.0);
        let right_time =
            to_number_opt(and_prop_opt(and_prop_opt(Some(right), "exit"), "time"), 0.0);
        compare_numbers(left_time - right_time, 0.0)
    });
    let entry = entries
        .iter()
        .find(|candidate| {
            ["start", "intro", "drop"].contains(&landing_kind(Some(candidate)).as_str())
                && to_number_opt(candidate.get("confidence"), 0.0) >= 0.65
        })
        .cloned();
    let entry = entry?;
    if accepted.is_empty() {
        return None;
    }
    for decision in accepted {
        let decision_exit = and_prop_opt(Some(decision), "exit")
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let result = and_prop_opt(Some(decision), "result")
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let mut exit = spread(Some(&decision_exit));
        exit.insert("type".to_string(), Value::String("cadence-boundary".into()));
        set_optional(&mut exit, "originalType", decision_exit.get("type"));
        set_number(
            &mut exit,
            "confidence",
            min(
                to_number_opt(decision_exit.get("confidence"), 1.0),
                to_number_opt(result.get("confidence"), 0.0),
            ),
        );
        let exit = Value::Object(exit);
        let policy = cadence_policy(
            protected_until,
            to_number_opt(from_profile.get("duration"), 0.0),
        );
        let scored = score_candidate_pair_with(
            Some(&exit),
            Some(&entry),
            from_analysis,
            to_analysis,
            exits,
            score_window_exit,
        );
        let mut section_choice = spread(Some(&scored));
        set_number(
            &mut section_choice,
            "score",
            clamp01(to_number_opt(scored.get("score"), 0.0)),
        );
        section_choice.insert("entry".to_string(), recipe_section_entry(&entry));
        let section_choice = Value::Object(section_choice);
        let recipe_opts = json!({
            "sectionChoice": section_choice,
            "routePolicy": policy,
            "recentRecipes": Value::Array(recent_recipes.iter().cloned().map(Value::String).collect::<Vec<_>>()),
        });
        let recipe_plan = plan_recipe_candidates(from_profile, to_profile, &recipe_opts);
        let recipe_candidate = array_or_empty(recipe_plan.get("candidates"))
            .iter()
            .find(|candidate| {
                candidate.get("recipe").and_then(Value::as_str) == Some("clean-boundary-handoff")
                    && candidate.get("eligible") != Some(&Value::Bool(false))
            })
            .cloned();
        let Some(recipe_candidate) = recipe_candidate else {
            continue;
        };
        let local_musical_evidence =
            local_musical_evidence_for(from_analysis, to_analysis, Some(&exit), Some(&entry));
        let diagnostics = recipe_plan
            .get("diagnostics")
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let musical_evidence = musical_evidence_for(from_analysis, to_analysis);
        let chosen = rank_window(
            &exit,
            &entry,
            &section_choice,
            &recipe_candidate,
            &diagnostics,
            from_profile,
            to_profile,
            &policy,
            Some(&musical_evidence),
            Some(&local_musical_evidence),
        );
        let mut chosen_map = spread(Some(&chosen));
        chosen_map.insert(
            "cadenceFallback".to_string(),
            json!({
                "mode": "cadence-complete",
                "confidence": result.get("confidence").cloned().unwrap_or(Value::Null),
                "reasons": [],
                "crossfadeDuration": 0,
                "audibleEnd": null,
                "containerEnd": json_number(to_number_opt(from_profile.get("duration"), 0.0)),
                "bSourceAt": json_number(to_number_opt(
                    entry.get("playFrom"),
                    to_number_opt(entry.get("time"), 0.0),
                )),
            }),
        );
        chosen_map.insert("routeFallbackUsed".to_string(), Value::Bool(false));
        chosen_map.insert("policy".to_string(), policy.clone());
        return Some((Value::Object(chosen_map), policy));
    }
    None
}

/// `trustedFullOutroIntro(...)`：返回 `null` 或 `{ chosen, policy }`。
#[allow(clippy::too_many_arguments)]
pub(super) fn trusted_full_outro_intro(
    from_analysis: &Value,
    to_analysis: &Value,
    from_profile: &Value,
    to_profile: &Value,
    protected_until: f64,
    exits: &[Value],
    entries: &[Value],
    cadence_reasons: &[String],
    tail_evidence: Option<&Value>,
) -> Option<(Value, Value)> {
    let source_duration = max(0.0, to_number_opt(from_profile.get("duration"), 0.0));
    let target_duration = max(0.0, to_number_opt(to_profile.get("duration"), 0.0));
    let measured_end = to_number_opt(
        tail_evidence.and_then(|evidence| evidence.get("audibleEnd")),
        f64::NAN,
    );
    let audible_end = if measured_end.is_finite() {
        max(0.0, min(source_duration, measured_end))
    } else {
        source_duration
    };
    let mut outgoing_candidates: Vec<&Value> = exits
        .iter()
        .filter(|candidate| {
            ["outro", "natural-tail"].contains(
                &text_or_empty(and_prop(candidate, "type"))
                    .to_lowercase()
                    .as_str(),
            ) && to_number_opt(candidate.get("confidence"), 0.0) >= 0.65
                && to_number_opt(candidate.get("time"), 0.0) >= protected_until
        })
        .collect();
    outgoing_candidates.sort_by(|left, right| {
        compare_numbers(
            to_number_opt(left.get("time"), 0.0) - to_number_opt(right.get("time"), 0.0),
            0.0,
        )
    });
    let outgoing = outgoing_candidates
        .first()
        .map(|candidate| (*candidate).clone());
    let incoming = entries
        .iter()
        .find(|candidate| {
            let play_from = to_number_opt(
                candidate.get("playFrom"),
                to_number_opt(candidate.get("time"), 0.0),
            );
            let landing_at = to_number_opt(
                candidate.get("landingAt"),
                to_number_opt(candidate.get("time"), 0.0),
            );
            text_or_empty(and_prop(candidate, "type")).to_lowercase() == "intro"
                && to_number_opt(candidate.get("confidence"), 0.0) >= 0.65
                && play_from.abs() <= 0.001
                && (0.8..=6.0).contains(&landing_at)
                && landing_at <= target_duration
        })
        .cloned();
    let (Some(outgoing), Some(incoming)) = (outgoing, incoming) else {
        return None;
    };
    let intro_duration = to_number_opt(
        incoming.get("landingAt"),
        to_number_opt(incoming.get("time"), 0.0),
    );
    let mix_start = round_cue(audible_end - intro_duration);
    if mix_start < to_number_opt(outgoing.get("time"), 0.0) || mix_start < protected_until {
        return None;
    }
    let outgoing_vocals = structure_vocal_windows(from_analysis);
    let incoming_vocals = structure_vocal_windows(to_analysis);
    if overlaps_window(outgoing_vocals, mix_start, audible_end)
        || overlaps_window(incoming_vocals, 0.0, intro_duration)
    {
        return None;
    }
    let fade_ms = js_round(intro_duration * 1000.0);
    let timeline = vec![
        json!({"t": 0, "deck": "B", "op": "play", "at": 0, "volume": 0}),
        json!({
            "t": 0,
            "deck": "A",
            "op": "volume",
            "value": 0,
            "duration": json_number(fade_ms),
            "curve": "equal-power-out",
        }),
        json!({
            "t": 0,
            "deck": "B",
            "op": "volume",
            "value": 1,
            "duration": json_number(fade_ms),
            "curve": "equal-power-in",
        }),
        json!({"t": json_number(intro_duration), "deck": "B", "op": "handoff"}),
    ];
    let mut policy = strict_fallback_policy(cadence_reasons);
    if let Value::Object(map) = &mut policy {
        map.insert(
            "entryPolicy".to_string(),
            Value::String("full-intro".into()),
        );
        map.insert("overlapClass".to_string(), Value::String("medium".into()));
        map.insert(
            "recipe".to_string(),
            Value::String("intro-outro-long-blend".into()),
        );
    }
    let mut entry_map = spread(Some(&incoming));
    set_number(&mut entry_map, "playFrom", 0.0);
    let entry = Value::Object(entry_map);
    let mut exit_map = spread(Some(&outgoing));
    set_number(&mut exit_map, "time", mix_start);
    let exit = Value::Object(exit_map);
    let chosen = json!({
        "exit": exit,
        "entry": entry,
        "sectionChoice": null,
        "recipeCandidate": {
            "recipe": "intro-outro-long-blend",
            "score": 0,
            "timeline": Value::Array(timeline.clone()),
            "window": {
                "audibleStart": 0,
                "audibleEnd": json_number(intro_duration),
                "audibleOverlap": json_number(intro_duration),
                "preRollDuration": 0,
                "handoffOffset": json_number(intro_duration),
                "runwayAvailable": true,
                "landingError": 0,
                "overlapContract": {"min": 5, "max": 9},
            },
        },
        "timeline": Value::Array(timeline),
        "effectiveSourceEnd": json_number(audible_end),
        "mixStart": json_number(mix_start),
        "handoffAt": json_number(audible_end),
        "audibleOverlap": json_number(intro_duration),
        "preRollDuration": 0,
        "exitRatio": json_number(round_cue(mix_start / max(1.0, source_duration))),
        "energyContinuity": 0.5,
        "grooveContinuity": 0.5,
        "tempoCompatibility": 0.5,
        "score": 0,
        "rejectionReasons": Value::Array(
            cadence_reasons
                .iter()
                .take(4)
                .cloned()
                .map(Value::String)
                .collect::<Vec<_>>(),
        ),
        "routeFallbackUsed": true,
        "cadenceFallback": {
            "mode": "full-outro-intro",
            "confidence": json_number(min(
                to_number_opt(outgoing.get("confidence"), 0.0),
                to_number_opt(incoming.get("confidence"), 0.0),
            )),
            "reasons": Value::Array(
                cadence_reasons
                    .iter()
                    .take(4)
                    .cloned()
                    .map(Value::String)
                    .collect::<Vec<_>>(),
            ),
            "crossfadeDuration": json_number(intro_duration),
            "audibleEnd": json_number(audible_end),
            "containerEnd": json_number(source_duration),
            "bSourceAt": 0,
        },
        "policy": policy,
    });
    Some((chosen, policy))
}

/// `endOfTrackCrossfade(fromProfile, toProfile, protectedUntil, cadenceReasons, tailEvidence)`。
pub(super) fn end_of_track_crossfade(
    from_profile: &Value,
    to_profile: &Value,
    protected_until: f64,
    cadence_reasons: &[String],
    tail_evidence: Option<&Value>,
) -> (Value, Value) {
    let source_duration = max(0.0, to_number_opt(from_profile.get("duration"), 0.0));
    let target_duration = max(0.0, to_number_opt(to_profile.get("duration"), 0.0));
    let measured_end = to_number_opt(
        tail_evidence.and_then(|evidence| evidence.get("audibleEnd")),
        f64::NAN,
    );
    let audible_end = if measured_end.is_finite() {
        max(0.0, min(source_duration, measured_end))
    } else {
        source_duration
    };
    let mut crossfade_options = Map::new();
    crossfade_options.insert("fromAvailable".to_string(), json_number(audible_end));
    crossfade_options.insert("toDuration".to_string(), json_number(target_duration));
    if let Some(evidence) = tail_evidence {
        if let Some(requested) = evidence.get("requestedDuration") {
            crossfade_options.insert("requestedDuration".to_string(), requested.clone());
        }
        if let Some(state) = evidence.get("fromVocalState") {
            crossfade_options.insert("fromVocalState".to_string(), state.clone());
        }
        if let Some(state) = evidence.get("toVocalState") {
            crossfade_options.insert("toVocalState".to_string(), state.clone());
        }
    }
    let fade_sec = to_number_opt(
        Some(&choose_end_crossfade_duration(Some(&Value::Object(
            crossfade_options,
        )))),
        0.0,
    );
    let _ = protected_until;
    let b_pre_roll_duration = round_cue(max(
        0.0,
        min(
            5.0,
            min(
                target_duration,
                to_number_opt(
                    tail_evidence.and_then(|evidence| evidence.get("toAudibleStart")),
                    0.0,
                ),
            ),
        ),
    ));
    let mix_start = round_cue(max(0.0, audible_end - fade_sec));
    let fade_ms = js_round(fade_sec * 1000.0);
    let b_play_at = if b_pre_roll_duration > 0.0 {
        -b_pre_roll_duration
    } else {
        0.0
    };
    let timeline = vec![
        json!({
            "t": json_number(b_play_at),
            "deck": "B",
            "op": "play",
            "at": 0,
            "volume": 0,
        }),
        json!({
            "t": 0,
            "deck": "A",
            "op": "volume",
            "value": 0,
            "duration": json_number(fade_ms),
            "curve": "equal-power-out",
        }),
        json!({
            "t": 0,
            "deck": "B",
            "op": "volume",
            "value": 1,
            "duration": json_number(fade_ms),
            "curve": "equal-power-in",
        }),
        json!({"t": json_number(fade_sec), "deck": "B", "op": "handoff"}),
    ];
    let mut reasons: Vec<String> = cadence_reasons.to_vec();
    reasons.push("outro-or-intro-untrusted".into());
    let mut unique: Vec<String> = Vec::new();
    for reason in reasons {
        if !unique.contains(&reason) {
            unique.push(reason);
        }
    }
    unique.truncate(4);
    let policy = strict_fallback_policy(&unique);
    let exit = json!({
        "type": "terminal-boundary",
        "role": "exit",
        "source": "fallback",
        "time": json_number(mix_start),
        "confidence": 1,
    });
    let entry = json!({
        "type": "start",
        "role": "entry",
        "source": "fallback",
        "time": 0,
        "playFrom": 0,
        "landingAt": 0,
        "landingType": "start",
        "confidence": 1,
    });
    let chosen = json!({
        "exit": exit,
        "entry": entry,
        "sectionChoice": null,
        "recipeCandidate": {
            "recipe": "end-of-track-crossfade",
            "score": 0,
            "timeline": Value::Array(timeline.clone()),
            "window": {
                "audibleStart": 0,
                "audibleEnd": json_number(fade_sec),
                "audibleOverlap": json_number(fade_sec),
                "preRollDuration": json_number(b_pre_roll_duration),
                "handoffOffset": json_number(fade_sec),
                "runwayAvailable": fade_sec > 0.0,
                "landingError": 0,
                "overlapContract": {"min": 0.1, "max": 3},
            },
        },
        "timeline": Value::Array(timeline),
        "effectiveSourceEnd": json_number(audible_end),
        "mixStart": json_number(mix_start),
        "handoffAt": json_number(audible_end),
        "audibleOverlap": json_number(fade_sec),
        "preRollDuration": json_number(b_pre_roll_duration),
        "exitRatio": json_number(round_cue(mix_start / max(1.0, source_duration))),
        "energyContinuity": 0.5,
        "grooveContinuity": 0.5,
        "tempoCompatibility": 0.5,
        "score": 0,
        "rejectionReasons": Value::Array(unique.iter().cloned().map(Value::String).collect::<Vec<_>>()),
        "routeFallbackUsed": true,
        "cadenceFallback": {
            "mode": "end-of-track-crossfade",
            "confidence": 1,
            "reasons": Value::Array(unique.iter().cloned().map(Value::String).collect::<Vec<_>>()),
            "crossfadeDuration": json_number(fade_sec),
            "audibleEnd": json_number(audible_end),
            "containerEnd": json_number(source_duration),
            "bSourceAt": 0,
            "bPreRollDuration": json_number(b_pre_roll_duration),
        },
        "policy": policy,
    });
    (chosen, policy)
}

/// `chooseCadenceFallbackWindow(...)`。
#[allow(clippy::too_many_arguments)]
pub(super) fn choose_cadence_fallback_window(
    from_analysis: &Value,
    to_analysis: &Value,
    opts: &Value,
    from_profile: &Value,
    to_profile: &Value,
    protected_until: f64,
    source_exit_options: &[Value],
    entries: &[Value],
    recent_recipes: &[String],
) -> Value {
    let boundary_evidence = opts.get("boundaryEvidence");
    let vocal_windows = structure_vocal_windows(from_analysis);
    let decisions: Vec<Value> = source_exit_options
        .iter()
        .map(|exit| {
            let time = to_number_opt(exit.get("time"), 0.0);
            let evidence = evidence_for_time(boundary_evidence, time);
            let evidence_value = if js_truthy(&evidence) {
                evidence
            } else {
                Value::Object(Map::new())
            };
            let timed_vocal_section = overlaps_window(
                vocal_windows,
                time - LANDING_TOLERANCE_SEC,
                time + LANDING_TOLERANCE_SEC,
            );
            let context = json!({"timedVocalSection": timed_vocal_section});
            let result = evaluate_cadence_boundary(Some(&evidence_value), Some(&context));
            json!({"exit": exit.clone(), "result": result})
        })
        .collect();
    let cadence_rejected: Vec<Value> = decisions
        .iter()
        .filter(|decision| {
            !and_prop_opt(Some(decision), "result")
                .and_then(|result| result.get("eligible"))
                .map(js_truthy)
                .unwrap_or(false)
        })
        .map(|decision| {
            let exit = and_prop_opt(Some(decision), "exit");
            let result = and_prop_opt(Some(decision), "result");
            json!({
                "time": json_number(to_number_opt(
                    and_prop_opt(exit, "time"),
                    0.0,
                )),
                "reasons": Value::Array(
                    array_or_empty(and_prop_opt(result, "reasons"))
                        .iter()
                        .take(4)
                        .cloned()
                        .collect::<Vec<_>>(),
                ),
            })
        })
        .collect();
    let mut cadence_reasons: Vec<String> = Vec::new();
    for item in &cadence_rejected {
        for reason in array_or_empty(item.get("reasons")) {
            if let Some(reason) = reason.as_str() {
                if !cadence_reasons.iter().any(|existing| existing == reason) {
                    cadence_reasons.push(reason.to_string());
                }
            }
        }
    }
    cadence_reasons.truncate(4);
    let cadence = cadence_complete_result(
        from_analysis,
        to_analysis,
        from_profile,
        to_profile,
        protected_until,
        source_exit_options,
        entries,
        &decisions,
        recent_recipes,
    );
    let (chosen, policy) = match cadence {
        Some(result) => result,
        None => match trusted_full_outro_intro(
            from_analysis,
            to_analysis,
            from_profile,
            to_profile,
            protected_until,
            source_exit_options,
            entries,
            &cadence_reasons,
            opts.get("tailEvidence"),
        ) {
            Some(result) => result,
            None => end_of_track_crossfade(
                from_profile,
                to_profile,
                protected_until,
                &cadence_reasons,
                opts.get("tailEvidence"),
            ),
        },
    };
    let cadence_fallback_mode = chosen
        .get("cadenceFallback")
        .and_then(|fallback| fallback.get("mode"))
        .cloned()
        .unwrap_or(Value::Null);
    json!({
        "chosen": chosen,
        "candidates": [],
        "rejected": [],
        "diagnostics": {
            "protectedUntil": json_number(protected_until),
            "sourceExitCount": json_number(exit_source_candidates(from_analysis).len() as f64),
            "sourceLandingCount": json_number(source_landings(to_analysis).len() as f64),
            "consideredExitCount": json_number(source_exit_options.len() as f64),
            "consideredLandingCount": json_number(entries.len() as f64),
            "cadenceRejected": Value::Array(cadence_rejected),
            "cadenceFallbackMode": cadence_fallback_mode,
        },
        "policy": policy,
    })
}
