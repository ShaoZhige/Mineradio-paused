//! `mineradio-bridge` 的 diagnostics 子模块（从原单文件按职责拆出，行为不变）。

use super::*;

use super::adapter::array_slice_or_empty;
use super::compact::*;

/// `transitionDiagnostics(from, to, windowPlan, chosen, structureSource)`。
pub(super) fn transition_diagnostics(
    from: &Value,
    to: &Value,
    window_plan: &Value,
    chosen: &Value,
    structure_source: &str,
) -> Value {
    let from_structure = object_or_empty(from.get("structureMap"));
    let to_structure = object_or_empty(to.get("structureMap"));
    let from_hook = credible_first_hook(&from_structure);
    let recipe_diagnostics = object_or_empty(window_plan.get("diagnostics"));
    let policy = first_truthy(&[chosen.get("policy"), window_plan.get("policy")])
        .cloned()
        .unwrap_or_else(empty_object);
    let entry = object_or_empty(chosen.get("entry"));
    let local_musical: Option<&Value> = chosen
        .get("localMusicalEvidence")
        .filter(|value| js_truthy(value));
    let raw_landing_type = {
        let raw = first_truthy(&[entry.get("landingType"), entry.get("type")])
            .map(js_string)
            .unwrap_or_else(|| "start".to_string());
        raw.to_lowercase()
    };
    let to_is_lyric_beat = matches!(
        to_structure.get("structureSource"),
        Some(Value::String(source)) if source == "lyric+beat"
    );
    let landing_type = if !to_is_lyric_beat && raw_landing_type == "hook" {
        if matches!(entry.get("source"), Some(Value::String(source)) if source == "fallback") {
            "start".to_string()
        } else {
            "drop".to_string()
        }
    } else {
        raw_landing_type
    };

    let mut diagnostics = Map::new();
    js_assign_into(&mut diagnostics, &recipe_diagnostics);
    diagnostics.insert("structureSource".to_string(), json!(structure_source));
    diagnostics.insert("shadow".to_string(), compact_shadow_pair(from, to));
    diagnostics.insert(
        "structureConfidence".to_string(),
        minimum_finite_or_null(&[
            from_structure.get("structureConfidence"),
            to_structure.get("structureConfidence"),
        ]),
    );
    diagnostics.insert(
        "protectedUntil".to_string(),
        numeric_or_null(chosen.get("protectedUntil")),
    );
    diagnostics.insert("firstHookStart".to_string(), Value::Null);
    diagnostics.insert("firstHookEnd".to_string(), Value::Null);
    diagnostics.insert("hookConfidence".to_string(), Value::Null);
    diagnostics.insert("hookEvidence".to_string(), json!([]));
    if let Some(from_hook) = &from_hook {
        diagnostics.insert(
            "firstHookStart".to_string(),
            numeric_or_null(from_hook.get("start")),
        );
        diagnostics.insert(
            "firstHookEnd".to_string(),
            numeric_or_null(from_hook.get("end")),
        );
        diagnostics.insert(
            "hookConfidence".to_string(),
            numeric_or_null(from_hook.get("confidence")),
        );
        if let Some(evidence) = from_hook.get("evidence").filter(|value| js_truthy(value)) {
            diagnostics.insert("hookEvidence".to_string(), evidence.clone());
        }
    }
    let exit = chosen.get("exit");
    diagnostics.insert(
        "exitType".to_string(),
        Value::String(text_or_empty(and_prop_opt(exit, "type"))),
    );
    diagnostics.insert(
        "exitConfidence".to_string(),
        numeric_or_null(and_prop_opt(exit, "confidence")),
    );
    diagnostics.insert(
        "exitRatio".to_string(),
        numeric_or_null(chosen.get("exitRatio")),
    );
    diagnostics.insert("entryType".to_string(), Value::String(landing_type));
    diagnostics.insert(
        "entrySource".to_string(),
        Value::String(text_or_empty(entry.get("source"))),
    );
    diagnostics.insert(
        "entryConfidence".to_string(),
        numeric_or_null(entry.get("confidence")),
    );
    diagnostics.insert(
        "landingAt".to_string(),
        numeric_or_null(entry.get("landingAt")),
    );
    diagnostics.insert(
        "effectiveSourceEnd".to_string(),
        numeric_or_null(chosen.get("effectiveSourceEnd")),
    );
    diagnostics.insert(
        "mixStart".to_string(),
        numeric_or_null(chosen.get("mixStart")),
    );
    diagnostics.insert(
        "handoffAt".to_string(),
        numeric_or_null(chosen.get("handoffAt")),
    );
    diagnostics.insert(
        "audibleOverlap".to_string(),
        numeric_or_null(chosen.get("audibleOverlap")),
    );
    diagnostics.insert(
        "preRollDuration".to_string(),
        numeric_or_null(chosen.get("preRollDuration")),
    );
    diagnostics.insert(
        "energyContinuity".to_string(),
        numeric_or_null(chosen.get("energyContinuity")),
    );
    diagnostics.insert(
        "grooveContinuity".to_string(),
        numeric_or_null(chosen.get("grooveContinuity")),
    );
    diagnostics.insert(
        "tempoCompatibility".to_string(),
        numeric_or_null(chosen.get("tempoCompatibility")),
    );
    diagnostics.insert(
        "localMusicalEvidence".to_string(),
        Value::Bool(local_musical.is_some()),
    );
    diagnostics.insert(
        "localMusicalCompatibility".to_string(),
        numeric_or_null(and_prop_opt(local_musical, "score")),
    );
    diagnostics.insert(
        "localHarmonicSimilarity".to_string(),
        numeric_or_null(and_prop_opt(local_musical, "harmonicSimilarity")),
    );
    diagnostics.insert(
        "localKeyCompatibility".to_string(),
        numeric_or_null(and_prop_opt(local_musical, "keyCompatibility")),
    );
    diagnostics.insert(
        "localMelodySimilarity".to_string(),
        numeric_or_null(and_prop_opt(local_musical, "melodySimilarity")),
    );
    diagnostics.insert(
        "localMusicalConfidence".to_string(),
        numeric_or_null(and_prop_opt(local_musical, "confidence")),
    );
    diagnostics.insert(
        "localAWindowStart".to_string(),
        numeric_or_null(and_prop_opt(local_musical, "aWindowStart")),
    );
    diagnostics.insert(
        "localBWindowStart".to_string(),
        numeric_or_null(and_prop_opt(local_musical, "bWindowStart")),
    );
    diagnostics.insert(
        "localAWindowDistance".to_string(),
        numeric_or_null(and_prop_opt(local_musical, "aDistance")),
    );
    diagnostics.insert(
        "localBWindowDistance".to_string(),
        numeric_or_null(and_prop_opt(local_musical, "bDistance")),
    );
    let local_risks: Vec<Value> = match local_musical.and_then(|local| local.get("risks")) {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|risk| risk.is_string())
            .take(3)
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    diagnostics.insert("localMusicalRisks".to_string(), Value::Array(local_risks));
    diagnostics.insert(
        "musicalEvidence".to_string(),
        Value::Bool(matches!(
            recipe_diagnostics.get("musicalEvidence"),
            Some(Value::Bool(true))
        )),
    );
    diagnostics.insert(
        "musicalCompatibility".to_string(),
        numeric_or_null(recipe_diagnostics.get("musicalCompatibility")),
    );
    diagnostics.insert(
        "harmonicSimilarity".to_string(),
        numeric_or_null(recipe_diagnostics.get("harmonicSimilarity")),
    );
    diagnostics.insert(
        "keyCompatibility".to_string(),
        numeric_or_null(recipe_diagnostics.get("keyCompatibility")),
    );
    diagnostics.insert(
        "melodySimilarity".to_string(),
        numeric_or_null(recipe_diagnostics.get("melodySimilarity")),
    );
    diagnostics.insert(
        "musicalRisks".to_string(),
        array_slice_or_empty(recipe_diagnostics.get("musicalRisks"), 3),
    );
    diagnostics.insert(
        "bpmA".to_string(),
        numeric_or_null(and_prop_opt(from.get("cueProfile"), "bpm")),
    );
    diagnostics.insert(
        "bpmB".to_string(),
        numeric_or_null(and_prop_opt(to.get("cueProfile"), "bpm")),
    );
    diagnostics.insert(
        "windowRejectionReasons".to_string(),
        match chosen.get("rejectionReasons") {
            Some(Value::Array(items)) => Value::Array(items.clone()),
            _ => json!([]),
        },
    );
    diagnostics.insert(
        "route".to_string(),
        Value::String(text_or_empty(policy.get("route"))),
    );
    diagnostics.insert(
        "compatibilityClass".to_string(),
        Value::String(text_or_empty(policy.get("compatibilityClass"))),
    );
    diagnostics.insert(
        "contrastDirection".to_string(),
        Value::String(text_or_empty(policy.get("contrastDirection"))),
    );
    diagnostics.insert(
        "preferredExitRange".to_string(),
        array_slice_or_empty(policy.get("preferredExitRange"), 2),
    );
    diagnostics.insert(
        "routeReasons".to_string(),
        array_slice_or_empty(policy.get("reasons"), 4),
    );
    diagnostics.insert(
        "routeFallbackUsed".to_string(),
        Value::Bool(matches!(
            chosen.get("routeFallbackUsed"),
            Some(Value::Bool(true))
        )),
    );
    diagnostics.insert(
        "terminalRescueClass".to_string(),
        Value::String(compact_string(chosen.get("rescueClass"), 1)),
    );
    diagnostics.insert(
        "terminalRescueReason".to_string(),
        Value::String(compact_string(chosen.get("rescueReason"), 40)),
    );
    diagnostics.insert(
        "technicalFailure".to_string(),
        Value::Bool(matches!(
            chosen.get("technicalFailure"),
            Some(Value::Bool(true))
        )),
    );
    diagnostics.insert(
        "errorCode".to_string(),
        Value::String(compact_string(chosen.get("errorCode"), 80)),
    );
    diagnostics.insert(
        "sourceExitCount".to_string(),
        numeric_or_null(recipe_diagnostics.get("sourceExitCount")),
    );
    diagnostics.insert(
        "sourceLandingCount".to_string(),
        numeric_or_null(recipe_diagnostics.get("sourceLandingCount")),
    );
    diagnostics.insert(
        "consideredExitCount".to_string(),
        numeric_or_null(recipe_diagnostics.get("consideredExitCount")),
    );
    diagnostics.insert(
        "consideredLandingCount".to_string(),
        numeric_or_null(recipe_diagnostics.get("consideredLandingCount")),
    );
    diagnostics.insert(
        "exitCandidateCount".to_string(),
        numeric_or_null(length_of(from_structure.get("exitCandidates")).as_ref()),
    );
    diagnostics.insert(
        "entryCandidateCount".to_string(),
        numeric_or_null(length_of(to_structure.get("entryCandidates")).as_ref()),
    );
    diagnostics.insert(
        "cleanBoundary".to_string(),
        match chosen.get("cleanBoundary") {
            Some(value) if js_truthy(value) => value.clone(),
            _ => Value::Null,
        },
    );
    Value::Object(diagnostics)
}

// ---------------------------------------------------------------------------
// 缓存 entry → 分析结果
