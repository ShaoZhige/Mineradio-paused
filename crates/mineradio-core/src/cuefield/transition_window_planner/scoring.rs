//! `transition_window_planner` 的 `scoring` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::evidence::has_reliable_local_musical_clash;
use super::landing::landing_kind;
use super::shared::{
    array_or_empty, clamp01, compare_numbers, is_finite_number, normalize_penalty, set_number,
    set_optional, spread,
};

/// `trustedGrid(from, to, diagnostics)`。
pub(super) fn trusted_grid(
    from: Option<&Value>,
    to: Option<&Value>,
    diagnostics: Option<&Value>,
) -> bool {
    if let Some(diagnostics) = diagnostics {
        if let Some(Value::Bool(trusted)) = diagnostics.get("beatGridTrusted") {
            return *trusted;
        }
    }
    let (Some(from), Some(to)) = (from, to) else {
        return false;
    };
    if !js_truthy(from) || !js_truthy(to) {
        return false;
    }
    let downbeats_or_empty = |value: &Value| -> usize {
        match value.get("downbeats") {
            Some(Value::Array(items)) => items.len(),
            Some(Value::String(text)) => crate::js::js_len(text),
            _ => 0,
        }
    };
    to_number_opt(from.get("gridStep"), 0.0) > 0.0
        && to_number_opt(to.get("gridStep"), 0.0) > 0.0
        && downbeats_or_empty(from) >= 4
        && downbeats_or_empty(to) >= 4
}

/// `nearbyBar(profile, time)`：按 `|start - time|` 升序取第一根，没有则 `{}`。
pub(super) fn nearby_bar(profile: Option<&Value>, time: f64) -> Value {
    let Some(profile) = profile.filter(|value| js_truthy(value)) else {
        return Value::Object(Map::new());
    };
    let mut bars: Vec<Value> = match profile.get("bars") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    bars.sort_by(|left, right| {
        let left_distance = (to_number_opt(left.get("start"), 0.0) - time).abs();
        let right_distance = (to_number_opt(right.get("start"), 0.0) - time).abs();
        compare_numbers(left_distance - right_distance, 0.0)
    });
    bars.into_iter()
        .next()
        .unwrap_or_else(|| Value::Object(Map::new()))
}

/// `grooveContinuity(from, to, exit, entry, diagnostics)`。
pub(super) fn groove_continuity(
    from: Option<&Value>,
    to: Option<&Value>,
    exit: Option<&Value>,
    entry: Option<&Value>,
    diagnostics: Option<&Value>,
) -> f64 {
    if !trusted_grid(from, to, diagnostics) {
        return 0.35;
    }
    let a = nearby_bar(from, to_number_opt(and_prop_opt(exit, "time"), 0.0));
    let b = nearby_bar(to, to_number_opt(and_prop_opt(entry, "landingAt"), 0.0));
    let differences = [
        (to_number_opt(a.get("beatStability"), 0.0) - to_number_opt(b.get("beatStability"), 0.0))
            .abs(),
        (to_number_opt(a.get("snapDensity"), 0.0) - to_number_opt(b.get("snapDensity"), 0.0)).abs(),
        (to_number_opt(a.get("bodyDensity"), 0.0) - to_number_opt(b.get("bodyDensity"), 0.0)).abs(),
    ];
    let sum: f64 = differences.iter().sum();
    round_cue(clamp01(1.0 - sum / differences.len() as f64))
}

/// `recipeSectionEntry(entry)`：把入点的 `time` 折成 `landingAt`，hook 时补 `resolvesTo`。
pub(super) fn recipe_section_entry(entry: &Value) -> Value {
    let mut map = spread(Some(entry));
    set_optional(&mut map, "time", entry.get("landingAt"));
    let hook = entry.get("landingType").and_then(Value::as_str) == Some("hook")
        && to_number_opt(entry.get("playFrom"), 0.0) < to_number_opt(entry.get("landingAt"), 0.0);
    if hook {
        map.insert(
            "resolvesTo".to_string(),
            json!({
                "type": "hook",
                "time": json_number(to_number_opt(entry.get("landingAt"), 0.0)),
            }),
        );
    } else {
        set_optional(&mut map, "resolvesTo", entry.get("resolvesTo"));
    }
    Value::Object(map)
}

/// `isAnchoredLandingDiagnosticValid(entry, window)`。
pub fn is_anchored_landing_diagnostic_valid(entry: Option<&Value>, window: Option<&Value>) -> bool {
    if !["hook", "intro", "drop"].contains(&landing_kind(entry).as_str()) {
        return true;
    }
    match window.and_then(|window| window.get("landingError")) {
        Some(Value::Number(number)) => number
            .as_f64()
            .map(|value| value.is_finite() && value.abs() <= LANDING_TOLERANCE_SEC)
            .unwrap_or(false),
        _ => false,
    }
}

/// `transitionStartOffset(window)`。
pub(super) fn transition_start_offset(window: Option<&Value>) -> f64 {
    let explicit = to_number_opt(and_prop_opt(window, "transitionStart"), f64::NAN);
    if explicit.is_finite() {
        explicit
    } else {
        to_number_opt(and_prop_opt(window, "audibleStart"), 0.0)
    }
}

// ===== 拒绝原因 / 排序 =====

/// `rejectionReasons({...})`。
#[allow(clippy::too_many_arguments)]
pub(super) fn rejection_reasons(
    protected_until: f64,
    source_duration: f64,
    exit: &Value,
    entry: &Value,
    recipe_candidate: &Value,
    diagnostics: &Value,
    vocal_windows: Option<&Value>,
    incoming_vocal_windows: Option<&Value>,
    musical_evidence: Option<&Value>,
    local_musical_evidence: Option<&Value>,
) -> Vec<String> {
    let empty = Value::Object(Map::new());
    let window = recipe_candidate
        .get("window")
        .filter(|value| js_truthy(value))
        .unwrap_or(&empty);
    let mut reasons: Vec<String> = Vec::new();
    let mix_start = to_number_opt(exit.get("time"), 0.0) + transition_start_offset(Some(window));
    let handoff_at =
        to_number_opt(exit.get("time"), 0.0) + to_number_opt(window.get("handoffOffset"), 0.0);
    let clean_tail = to_number_opt(window.get("aOnlyTailDuration"), f64::NAN);
    let outgoing_audible_end = if recipe_candidate.get("recipe").and_then(Value::as_str)
        == Some("clean-boundary-handoff")
        && clean_tail.is_finite()
    {
        mix_start + clean_tail
    } else {
        handoff_at
    };
    let anchored = ["hook", "intro", "drop"].contains(&landing_kind(Some(entry)).as_str());

    if mix_start < protected_until {
        reasons.push("mix start precedes protected section".into());
    }
    if array_or_empty(vocal_windows).iter().any(|vocal| {
        to_number_opt(vocal.get("end"), 0.0) > mix_start
            && to_number_opt(vocal.get("start"), 0.0) < outgoing_audible_end
    }) {
        reasons.push("outgoing vocal phrase incomplete".into());
    }
    if recipe_candidate.get("recipe").and_then(Value::as_str) == Some("clean-boundary-handoff") {
        let entry_start =
            to_number_opt(entry.get("playFrom"), to_number_opt(entry.get("time"), 0.0));
        if array_or_empty(incoming_vocal_windows).iter().any(|vocal| {
            to_number_opt(vocal.get("start"), 0.0) + LANDING_TOLERANCE_SEC < entry_start
                && to_number_opt(vocal.get("end"), 0.0) > entry_start
        }) {
            reasons.push("incoming vocal phrase already active".into());
        }
    }
    if let Some(musical_evidence) = musical_evidence.filter(|value| js_truthy(value)) {
        if to_number_opt(musical_evidence.get("score"), 0.0) < 0.45 {
            let exit_type = text_or_empty(and_prop(exit, "type")).to_lowercase();
            if !["release", "outro", "natural-tail"].contains(&exit_type.as_str()) {
                reasons.push("musical mismatch needs release exit".into());
            } else if to_number_opt(exit.get("time"), 0.0) / max(1.0, source_duration) < 0.72 {
                reasons.push("musical mismatch needs late release".into());
            } else if to_number_opt(window.get("audibleOverlap"), 0.0) > 3.5 {
                reasons.push("musical mismatch needs short overlap".into());
            }
        }
    }
    if has_reliable_local_musical_clash(local_musical_evidence) {
        if recipe_candidate.get("recipe").and_then(Value::as_str) == Some("harmonic-double-drop") {
            reasons.push("local musical clash forbids harmonic double drop".into());
        } else if to_number_opt(window.get("audibleOverlap"), 0.0) > 3.5 {
            reasons.push("local musical clash needs short overlap".into());
        }
    }
    if anchored && window.get("runwayAvailable") == Some(&Value::Bool(false)) {
        reasons.push("landing has no runway".into());
    }
    if anchored && !is_finite_number(window.get("landingError")) {
        reasons.push("landing diagnostic unavailable".into());
    } else if anchored && !is_anchored_landing_diagnostic_valid(Some(entry), Some(window)) {
        reasons.push("landing error exceeds .05".into());
    }
    if landing_kind(Some(entry)) == "hook"
        && entry.get("playFrom") == entry.get("landingAt")
        && to_number_opt(diagnostics.get("relativeTempoDelta"), 0.0) > 0.15
    {
        reasons.push("direct hook has no compatible runway".into());
    }
    if to_number_opt(exit.get("time"), 0.0) + to_number_opt(window.get("handoffOffset"), 0.0)
        > source_duration + 0.000001
    {
        reasons.push("handoff exceeds source duration".into());
    }
    if recipe_candidate
        .get("timeline")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty)
    {
        reasons.push("missing executable timeline".into());
    }
    reasons
}

/// `rangeDistancePenalty(exitRatio, policy)`。
pub(super) fn range_distance_penalty(exit_ratio: f64, policy: Option<&Value>) -> f64 {
    let range: &[Value] = match and_prop_opt(policy, "preferredExitRange") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let min_ratio = range.first().map(js_number).unwrap_or(f64::NAN);
    let max_ratio = range.get(1).map(js_number).unwrap_or(f64::NAN);
    if !min_ratio.is_finite() || !max_ratio.is_finite() || min_ratio > max_ratio {
        return 0.0;
    }
    let distance = if exit_ratio < min_ratio {
        min_ratio - exit_ratio
    } else if exit_ratio > max_ratio {
        exit_ratio - max_ratio
    } else {
        0.0
    };
    clamp01(distance / max(0.04, max_ratio - min_ratio))
}

/// `entryPolicyPenalty(entry, policy)`。
pub(super) fn entry_policy_penalty(entry: &Value, policy: Option<&Value>) -> f64 {
    if policy
        .and_then(|policy| policy.get("route"))
        .and_then(Value::as_str)
        != Some("late-contrast-rise")
    {
        return 0.0;
    }
    let entry_type = text_or_empty(and_prop(entry, "type")).to_lowercase();
    if landing_kind(Some(entry)) == "hook" && entry_type != "pre-hook" {
        0.18
    } else {
        0.0
    }
}

/// `recipeCandidateAllowedByRoute(candidate, policy)`。
pub(super) fn recipe_candidate_allowed_by_route(candidate: &Value, policy: &Value) -> bool {
    if candidate.get("eligible") == Some(&Value::Bool(false)) {
        return false;
    }
    let route = policy.get("route").and_then(Value::as_str);
    let overlap = to_number_opt(
        and_prop_opt(and_prop_opt(Some(candidate), "window"), "audibleOverlap"),
        0.0,
    );
    let recipe = candidate.get("recipe").and_then(Value::as_str);
    match route {
        Some("clean-boundary-handoff") => recipe == Some("clean-boundary-handoff"),
        Some("late-contrast-rise") => {
            matches!(
                recipe,
                Some("filtered-pickup" | "echo-out" | "quick-safe-fade" | "safety-long-blend")
            ) && overlap <= 3.5
        }
        Some("late-contrast-release") => overlap <= 6.0,
        _ => true,
    }
}

/// `rankWindow({...})`。
#[allow(clippy::too_many_arguments)]
pub(super) fn rank_window(
    exit: &Value,
    entry: &Value,
    section_choice: &Value,
    recipe_candidate: &Value,
    diagnostics: &Value,
    from_profile: &Value,
    to_profile: &Value,
    policy: &Value,
    musical_evidence: Option<&Value>,
    local_musical_evidence: Option<&Value>,
) -> Value {
    let energy_continuity = clamp01(to_number_opt(diagnostics.get("energyScore"), 0.0));
    let tempo_compatibility = clamp01(to_number_opt(diagnostics.get("bpmScore"), 0.0));
    let groove = groove_continuity(
        Some(from_profile),
        Some(to_profile),
        Some(exit),
        Some(entry),
        Some(diagnostics),
    );
    let continuity = clamp01(
        (energy_continuity
            + groove
            + tempo_compatibility
            + clamp01(to_number_opt(diagnostics.get("bassScore"), 0.0)))
            / 4.0,
    );
    let supplied_exit_ratio = clamp01(to_number_opt(exit.get("exitRatio"), 0.0));
    let exit_ratio = if supplied_exit_ratio == 0.0 {
        clamp01(
            to_number_opt(exit.get("time"), 0.0)
                / max(1.0, to_number_opt(from_profile.get("duration"), 0.0)),
        )
    } else {
        supplied_exit_ratio
    };
    let structure_boost = if policy.get("route").and_then(Value::as_str) == Some("structure-mix")
        && exit_ratio > 0.78
    {
        0.45
    } else {
        0.0
    };
    let late_penalty = max(normalize_penalty(exit.get("latePenalty")), structure_boost);
    let route_penalty = range_distance_penalty(exit_ratio, Some(policy))
        + entry_policy_penalty(entry, Some(policy));
    let musical_adjustment = match musical_evidence {
        Some(evidence) if js_truthy(evidence) => {
            (to_number_opt(evidence.get("score"), 0.5) - 0.5) * 0.12
        }
        _ => 0.0,
    };
    let local_musical_adjustment = match local_musical_evidence {
        Some(evidence) if js_truthy(evidence) => max(
            -0.08,
            min(
                0.08,
                (to_number_opt(evidence.get("score"), 0.5) - 0.5) * 0.16,
            ),
        ),
        _ => 0.0,
    };
    let raw_recipe_selection_score = match recipe_candidate.get("selectionScore") {
        Some(value) if !value.is_null() => to_number_opt(Some(value), 0.0),
        _ => to_number_opt(recipe_candidate.get("score"), 0.0),
    };
    let recipe_cap = if recipe_candidate.get("recipe").and_then(Value::as_str)
        == Some("tease-roll-double-drop")
    {
        1.7
    } else {
        1.0
    };
    let recipe_selection_score = max(0.0, min(recipe_cap, raw_recipe_selection_score));
    let window = recipe_candidate
        .get("window")
        .filter(|value| js_truthy(value))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let overlap_fit = match window.get("overlapContract") {
        Some(contract) => {
            score_overlap_contract(number_or_nan(window.get("audibleOverlap")), contract)
        }
        None => 0.0,
    };
    let score = clamp01(
        clamp01(to_number_opt(section_choice.get("score"), 0.0)) * 0.34
            + recipe_selection_score * 0.2
            + ((clamp01(to_number_opt(exit.get("confidence"), 0.0))
                + clamp01(to_number_opt(entry.get("confidence"), 0.0)))
                / 2.0)
                * 0.16
            + overlap_fit * 0.12
            + continuity * 0.18
            - late_penalty
            - route_penalty
            + musical_adjustment
            + local_musical_adjustment,
    );
    let mut map = Map::new();
    map.insert("exit".to_string(), exit.clone());
    map.insert("entry".to_string(), entry.clone());
    map.insert("sectionChoice".to_string(), section_choice.clone());
    map.insert("recipeCandidate".to_string(), recipe_candidate.clone());
    set_optional(&mut map, "timeline", recipe_candidate.get("timeline"));
    set_number(
        &mut map,
        "mixStart",
        round_cue(to_number_opt(exit.get("time"), 0.0) + transition_start_offset(Some(&window))),
    );
    set_number(
        &mut map,
        "handoffAt",
        round_cue(
            to_number_opt(exit.get("time"), 0.0) + to_number_opt(window.get("handoffOffset"), 0.0),
        ),
    );
    set_number(
        &mut map,
        "audibleOverlap",
        to_number_opt(window.get("audibleOverlap"), 0.0),
    );
    set_number(
        &mut map,
        "preRollDuration",
        to_number_opt(window.get("preRollDuration"), 0.0),
    );
    set_number(&mut map, "exitRatio", round_cue(clamp01(exit_ratio)));
    set_number(&mut map, "energyContinuity", round_cue(energy_continuity));
    set_number(&mut map, "grooveContinuity", groove);
    set_number(
        &mut map,
        "tempoCompatibility",
        round_cue(tempo_compatibility),
    );
    set_number(&mut map, "overlapFit", round_cue(overlap_fit));
    set_optional(&mut map, "localMusicalEvidence", local_musical_evidence);
    set_number(&mut map, "score", round_cue(score));
    map.insert("rejectionReasons".to_string(), Value::Array(Vec::new()));
    Value::Object(map)
}

/// `compactLocalMusicalEvidence(evidence)`。
pub(super) fn compact_local_musical_evidence(evidence: Option<&Value>) -> Value {
    let Some(evidence) = evidence.filter(|value| js_truthy(value)) else {
        return Value::Null;
    };
    let scalar = |key: &str| -> Value {
        let number = to_number_opt(evidence.get(key), f64::NAN);
        if number.is_finite() {
            json_number(number)
        } else {
            Value::Null
        }
    };
    let risks: Vec<Value> = match evidence.get("risks") {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|risk| risk.is_string())
            .take(4)
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    json!({
        "score": scalar("score"),
        "harmonicSimilarity": scalar("harmonicSimilarity"),
        "keyCompatibility": scalar("keyCompatibility"),
        "melodySimilarity": scalar("melodySimilarity"),
        "confidence": scalar("confidence"),
        "aWindowStart": scalar("aWindowStart"),
        "bWindowStart": scalar("bWindowStart"),
        "aDistance": scalar("aDistance"),
        "bDistance": scalar("bDistance"),
        "risks": Value::Array(risks),
    })
}

/// `compactWindow(window)`。
pub(super) fn compact_window(window: &Value) -> Value {
    let exit = window.get("exit");
    let entry = window.get("entry");
    let mut exit_map = Map::new();
    set_optional(&mut exit_map, "type", and_prop_opt(exit, "type"));
    set_optional(&mut exit_map, "time", and_prop_opt(exit, "time"));
    set_optional(&mut exit_map, "exitRatio", window.get("exitRatio"));
    let mut entry_map = Map::new();
    set_optional(&mut entry_map, "type", and_prop_opt(entry, "type"));
    set_optional(&mut entry_map, "source", and_prop_opt(entry, "source"));
    set_optional(
        &mut entry_map,
        "landingType",
        and_prop_opt(entry, "landingType"),
    );
    set_optional(
        &mut entry_map,
        "landingAt",
        and_prop_opt(entry, "landingAt"),
    );
    let mut map = Map::new();
    map.insert("exit".to_string(), Value::Object(exit_map));
    map.insert("entry".to_string(), Value::Object(entry_map));
    set_optional(
        &mut map,
        "recipe",
        and_prop_opt(and_prop_opt(Some(window), "recipeCandidate"), "recipe"),
    );
    set_number(
        &mut map,
        "score",
        clamp01(to_number_opt(window.get("score"), 0.0)),
    );
    set_number(
        &mut map,
        "audibleOverlap",
        to_number_opt(window.get("audibleOverlap"), 0.0),
    );
    set_optional(&mut map, "mixStart", window.get("mixStart"));
    set_optional(&mut map, "handoffAt", window.get("handoffAt"));
    map.insert(
        "localMusicalEvidence".to_string(),
        compact_local_musical_evidence(window.get("localMusicalEvidence")),
    );
    map.insert(
        "rejectionReasons".to_string(),
        match window.get("rejectionReasons") {
            Some(Value::Array(items)) => Value::Array(items.clone()),
            _ => Value::Array(Vec::new()),
        },
    );
    Value::Object(map)
}

// ===== 兜底策略 / 技术失败 =====
