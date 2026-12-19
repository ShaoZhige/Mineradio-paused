//! `transition_window_planner` 的 `selection` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::cadence::choose_cadence_fallback_window;
use super::evidence::{local_musical_evidence_for, musical_evidence_for};
use super::exits::{
    exit_options, exit_source_candidates, restore_clean_entry, score_window_exit, source_exits,
};
use super::landing::{landing_options, source_landings};
use super::rescue::{terminal_rescue, terminal_rescue_policy};
use super::scoring::{
    compact_window, rank_window, recipe_candidate_allowed_by_route, recipe_section_entry,
    rejection_reasons, trusted_grid,
};
use super::shared::{
    array_or_empty, clamp01, compare_numbers, normalize_recent_recipes, profile_of,
    structure_map_of, structure_vocal_windows,
};

/// `representativeRelationshipRisks(fromAnalysis, toAnalysis, exits, entries)`。
pub(super) fn representative_relationship_risks(
    from_analysis: &Value,
    to_analysis: &Value,
    exits: &[Value],
    entries: &[Value],
) -> Vec<Value> {
    let mut sorted: Vec<&Value> = exits.iter().collect();
    sorted.sort_by(|left, right| {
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
    let (Some(exit), Some(entry)) = (sorted.first().copied(), entries.first()) else {
        return Vec::new();
    };
    let scored = score_candidate_pair_with(
        Some(exit),
        Some(entry),
        from_analysis,
        to_analysis,
        exits,
        score_window_exit,
    );
    let mut risks: Vec<Value> = Vec::new();
    for risk in array_or_empty(and_prop_opt(
        and_prop_opt(Some(&scored), "evaluation"),
        "risks",
    )) {
        if risk.is_string() && js_truthy(risk) && !risks.contains(risk) {
            risks.push(risk.clone());
        }
    }
    risks.truncate(4);
    risks
}

/// `positiveOverlapEvidence(...)`：`fromAnalysis` 在 JS 里没被用到，这里保留占位。
#[allow(clippy::too_many_arguments)]
pub(super) fn positive_overlap_evidence(
    _from_analysis: &Value,
    to_analysis: &Value,
    from_profile: &Value,
    to_profile: &Value,
    protected_until: f64,
    exits: &[Value],
    entries: &[Value],
    risks: &[Value],
    musical_evidence: Option<&Value>,
) -> Value {
    let mut reasons: Vec<&str> = Vec::new();
    let musical_score = musical_evidence
        .filter(|evidence| js_truthy(evidence))
        .map(|evidence| to_number_opt(evidence.get("score"), 0.0));
    if musical_score.is_none_or(|score| score < 0.72) {
        reasons.push("musical-evidence");
    }
    if let Some(evidence) = musical_evidence.filter(|evidence| js_truthy(evidence)) {
        if !array_or_empty(evidence.get("risks")).is_empty() {
            reasons.push("musical-risk");
        }
    }
    if risks.iter().any(|risk| {
        matches!(
            risk.as_str(),
            Some("vocal collision" | "vocal overlap" | "style bridge mismatch")
        )
    }) {
        reasons.push("relationship-risk");
    }
    if !trusted_grid(Some(from_profile), Some(to_profile), None) {
        reasons.push("beat-grid");
    }
    let trusted_exit = exits.iter().any(|exit| {
        js_truthy(exit)
            && exit.get("source").and_then(Value::as_str) != Some("fallback")
            && to_number_opt(exit.get("confidence"), 0.0) >= 0.6
            && to_number_opt(exit.get("time"), 0.0) >= protected_until
    });
    if !trusted_exit {
        reasons.push("outgoing-boundary");
    }
    let to_structure = structure_map_of(to_analysis);
    let vocal_windows: &[Value] =
        match to_structure.and_then(|structure| structure.get("vocalWindows")) {
            Some(Value::Array(items)) => items,
            _ => &[],
        };
    let vocal_evidence_available = to_structure
        .and_then(|structure| structure.get("structureSource"))
        .and_then(Value::as_str)
        == Some("lyric+beat")
        && !vocal_windows.is_empty();
    let instrumental_runway = vocal_evidence_available
        && entries.iter().any(|entry| {
            if !js_truthy(entry)
                || entry.get("source").and_then(Value::as_str) == Some("fallback")
                || to_number_opt(entry.get("confidence"), 0.0) < 0.72
            {
                return false;
            }
            let entry_type = text_or_empty(and_prop(entry, "type")).to_lowercase();
            let play_from = to_number_opt(entry.get("playFrom"), f64::NAN);
            let landing_at = to_number_opt(entry.get("landingAt"), f64::NAN);
            if entry_type != "intro" && entry_type != "pre-hook" {
                return false;
            }
            if play_from.partial_cmp(&landing_at) != Some(std::cmp::Ordering::Less) {
                return false;
            }
            !vocal_windows.iter().any(|window| {
                to_number_opt(window.get("end"), 0.0) > play_from
                    && to_number_opt(window.get("start"), 0.0) < landing_at
            })
        });
    if !instrumental_runway {
        reasons.push("instrumental-runway");
    }
    reasons.truncate(4);
    json!({
        "safe": reasons.is_empty(),
        "reasons": Value::Array(reasons.iter().map(|reason| Value::String((*reason).into())).collect::<Vec<_>>()),
    })
}

// ===== 入口 =====

/// `chooseTransitionWindow(fromAnalysis = {}, toAnalysis = {}, opts = {})`。
pub fn choose_transition_window(from_analysis: &Value, to_analysis: &Value, opts: &Value) -> Value {
    let from_profile = profile_of(Some(from_analysis));
    let to_profile = profile_of(Some(to_analysis));
    let recent_recipes = normalize_recent_recipes(opts.get("recentRecipes"));
    let protected_until = to_number_opt(
        and_prop_opt(
            and_prop_opt(Some(from_analysis), "structureMap"),
            "protectedUntil",
        ),
        0.0,
    );
    let source_exit_options = source_exits(from_analysis, protected_until);
    let entries = landing_options(to_analysis);
    if opts.get("enableCadenceFallback") == Some(&Value::Bool(true)) {
        return choose_cadence_fallback_window(
            from_analysis,
            to_analysis,
            opts,
            &from_profile,
            &to_profile,
            protected_until,
            &source_exit_options,
            &entries,
            &recent_recipes,
        );
    }
    let musical_evidence = musical_evidence_for(from_analysis, to_analysis);
    let risks = representative_relationship_risks(
        from_analysis,
        to_analysis,
        &source_exit_options,
        &entries,
    );
    let overlap_evidence = positive_overlap_evidence(
        from_analysis,
        to_analysis,
        &from_profile,
        &to_profile,
        protected_until,
        &source_exit_options,
        &entries,
        &risks,
        Some(&musical_evidence),
    );
    let route_opts = json!({
        "fromProfile": from_profile,
        "toProfile": to_profile,
        "protectedUntil": json_number(protected_until),
        "exits": Value::Array(source_exit_options.clone()),
        "entries": Value::Array(entries.clone()),
        "risks": Value::Array(risks),
        "enableCleanBoundary": opts.get("enableCleanBoundary") == Some(&Value::Bool(true)),
        "overlapEvidence": overlap_evidence,
    });
    let policy = classify_transition_route(&route_opts);
    let exits = exit_options(from_analysis, protected_until, &policy);
    let planned_entries: Vec<Value> = if policy.get("route").and_then(Value::as_str)
        == Some("clean-boundary-handoff")
    {
        entries
            .iter()
            .map(|candidate| restore_clean_entry(candidate, structure_vocal_windows(to_analysis)))
            .collect()
    } else {
        entries
    };
    let music = |key: &str| -> Value {
        if js_truthy(&musical_evidence) {
            musical_evidence.get(key).cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        }
    };
    let musical_risks = if js_truthy(&musical_evidence) {
        match musical_evidence.get("risks") {
            Some(value) => value.clone(),
            None => Value::Array(Vec::new()),
        }
    } else {
        Value::Array(Vec::new())
    };
    let mut diagnostics = json!({
        "protectedUntil": json_number(protected_until),
        "sourceExitCount": json_number(exit_source_candidates(from_analysis).len() as f64),
        "sourceLandingCount": json_number(source_landings(to_analysis).len() as f64),
        "consideredExitCount": json_number(exits.len() as f64),
        "consideredLandingCount": json_number(planned_entries.len() as f64),
        "exitCount": json_number(exits.len() as f64),
        "landingCount": json_number(planned_entries.len() as f64),
        "recipeCandidatesConsidered": 0,
        "musicalEvidence": js_truthy(&musical_evidence),
        "musicalCompatibility": music("score"),
        "harmonicSimilarity": music("harmonicSimilarity"),
        "keyCompatibility": music("keyCompatibility"),
        "melodySimilarity": music("melodySimilarity"),
        "musicalRisks": musical_risks,
        "overlapEvidence": overlap_evidence.get("safe").map(js_truthy).unwrap_or(false),
        "overlapEvidenceReasons": overlap_evidence
            .get("reasons")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    });

    if policy.get("route").and_then(Value::as_str) == Some("terminal-rescue") {
        let mut chosen = terminal_rescue(
            from_analysis,
            to_analysis,
            &from_profile,
            &to_profile,
            protected_until,
            &policy,
            &[],
            &planned_entries,
        );
        if let Value::Object(map) = &mut chosen {
            map.insert("policy".to_string(), policy.clone());
        }
        return json!({
            "chosen": chosen,
            "candidates": [],
            "rejected": [],
            "diagnostics": diagnostics,
            "policy": policy,
        });
    }

    let mut candidate_windows: Vec<Value> = Vec::new();
    let mut rejected: Vec<Value> = Vec::new();
    let mut considered: f64 = 0.0;
    for exit in &exits {
        for entry in &planned_entries {
            let scored_section_choice = score_candidate_pair_with(
                Some(exit),
                Some(entry),
                from_analysis,
                to_analysis,
                &exits,
                score_window_exit,
            );
            let mut section_choice = scored_section_choice;
            if let Value::Object(map) = &mut section_choice {
                let score = clamp01(to_number_opt(map.get("score"), 0.0));
                map.insert("score".to_string(), json_number(score));
            }
            let local_musical_evidence =
                local_musical_evidence_for(from_analysis, to_analysis, Some(exit), Some(entry));
            let mut recipe_section_choice = section_choice.clone();
            if let Value::Object(map) = &mut recipe_section_choice {
                map.insert("entry".to_string(), recipe_section_entry(entry));
            }
            let recipe_opts = json!({
                "sectionChoice": recipe_section_choice,
                "routePolicy": policy,
                "recentRecipes": Value::Array(recent_recipes.iter().cloned().map(Value::String).collect::<Vec<_>>()),
            });
            let recipe_plan = plan_recipe_candidates(&from_profile, &to_profile, &recipe_opts);
            let recipe_diagnostics = recipe_plan
                .get("diagnostics")
                .filter(|value| js_truthy(value))
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()));
            for candidate in array_or_empty(recipe_plan.get("candidates")) {
                if !recipe_candidate_allowed_by_route(candidate, &policy) {
                    continue;
                }
                let mut recipe_candidate = candidate.clone();
                if let Value::Object(map) = &mut recipe_candidate {
                    let score = clamp01(to_number_opt(map.get("score"), 0.0));
                    map.insert("score".to_string(), json_number(score));
                }
                considered += 1.0;
                let reasons = rejection_reasons(
                    protected_until,
                    to_number_opt(from_profile.get("duration"), 0.0),
                    exit,
                    entry,
                    &recipe_candidate,
                    &recipe_diagnostics,
                    structure_vocal_windows(from_analysis),
                    structure_vocal_windows(to_analysis),
                    Some(&musical_evidence),
                    Some(&local_musical_evidence),
                );
                let window = rank_window(
                    exit,
                    entry,
                    &section_choice,
                    &recipe_candidate,
                    &recipe_diagnostics,
                    &from_profile,
                    &to_profile,
                    &policy,
                    Some(&musical_evidence),
                    Some(&local_musical_evidence),
                );
                if !reasons.is_empty() {
                    let mut rejected_window = window;
                    if let Value::Object(map) = &mut rejected_window {
                        map.insert(
                            "rejectionReasons".to_string(),
                            Value::Array(reasons.into_iter().map(Value::String).collect()),
                        );
                    }
                    rejected.push(rejected_window);
                } else {
                    candidate_windows.push(window);
                }
            }
        }
    }
    if let Value::Object(map) = &mut diagnostics {
        map.insert(
            "recipeCandidatesConsidered".to_string(),
            json_number(considered),
        );
    }
    candidate_windows.sort_by(|left, right| {
        let impact = |window: &Value| -> f64 {
            match and_prop_opt(and_prop_opt(Some(window), "recipeCandidate"), "recipe")
                .and_then(Value::as_str)
            {
                Some("tease-roll-double-drop") => to_number_opt(
                    and_prop_opt(
                        and_prop_opt(Some(window), "recipeCandidate"),
                        "selectionScore",
                    ),
                    0.0,
                ),
                _ => 0.0,
            }
        };
        let primary = compare_numbers(
            to_number_opt(right.get("score"), 0.0) - to_number_opt(left.get("score"), 0.0),
            0.0,
        );
        if primary != Ordering::Equal {
            return primary;
        }
        let secondary = compare_numbers(impact(right) - impact(left), 0.0);
        if secondary != Ordering::Equal {
            return secondary;
        }
        let tertiary = compare_numbers(
            to_number_opt(and_prop_opt(and_prop_opt(Some(left), "exit"), "time"), 0.0)
                - to_number_opt(and_prop_opt(and_prop_opt(Some(right), "exit"), "time"), 0.0),
            0.0,
        );
        if tertiary != Ordering::Equal {
            return tertiary;
        }
        compare_numbers(
            to_number_opt(
                and_prop_opt(and_prop_opt(Some(left), "entry"), "landingAt"),
                0.0,
            ) - to_number_opt(
                and_prop_opt(and_prop_opt(Some(right), "entry"), "landingAt"),
                0.0,
            ),
            0.0,
        )
    });
    let selected_policy = if candidate_windows.is_empty() {
        terminal_rescue_policy(&policy, &from_profile, protected_until)
    } else {
        policy
    };
    let mut chosen = match candidate_windows.first() {
        Some(window) => window.clone(),
        None => terminal_rescue(
            from_analysis,
            to_analysis,
            &from_profile,
            &to_profile,
            protected_until,
            &selected_policy,
            &rejected,
            &planned_entries,
        ),
    };
    if let Value::Object(map) = &mut chosen {
        map.insert("policy".to_string(), selected_policy.clone());
        let fallback_used = map.get("routeFallbackUsed").map(js_truthy).unwrap_or(false);
        if !fallback_used {
            map.insert("routeFallbackUsed".to_string(), Value::Bool(false));
        }
    }
    json!({
        "chosen": chosen,
        "candidates": Value::Array(candidate_windows.iter().skip(1).map(compact_window).collect::<Vec<_>>()),
        "rejected": Value::Array(rejected.iter().map(compact_window).collect::<Vec<_>>()),
        "diagnostics": diagnostics,
        "policy": selected_policy,
    })
}
