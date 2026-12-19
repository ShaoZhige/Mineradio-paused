//! `transition_window_planner` 的 `evidence` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

/// `musicalEvidenceFor(fromAnalysis, toAnalysis)`。
pub(super) fn musical_evidence_for(from_analysis: &Value, to_analysis: &Value) -> Value {
    let first = and_prop(from_analysis, "musicalProfile");
    let second = and_prop(to_analysis, "musicalProfile");
    let reliable = |profile: Option<&Value>| -> bool {
        match profile {
            Some(profile) if js_truthy(profile) => {
                to_number_opt(profile.get("confidence"), 0.0) >= 0.55
                    && to_number_opt(profile.get("noteCount"), 0.0) >= 12.0
            }
            _ => false,
        }
    };
    if reliable(first) && reliable(second) {
        compare_musical_profiles(first, second)
    } else {
        Value::Null
    }
}

/// `localMusicalEvidenceFor(fromAnalysis, toAnalysis, exit, entry)`。
pub(super) fn local_musical_evidence_for(
    from_analysis: &Value,
    to_analysis: &Value,
    exit: Option<&Value>,
    entry: Option<&Value>,
) -> Value {
    let (Some(exit), Some(entry)) = (exit, entry) else {
        return Value::Null;
    };
    if !js_truthy(exit) || !js_truthy(entry) {
        return Value::Null;
    }
    let landing_fallback = to_number_opt(and_prop_opt(Some(entry), "landingAt"), f64::NAN);
    let first_time = json_number(to_number_opt(and_prop_opt(Some(exit), "time"), f64::NAN));
    let second_time = json_number(to_number_opt(
        and_prop_opt(Some(entry), "playFrom"),
        landing_fallback,
    ));
    compare_local_musical_windows(
        and_prop(from_analysis, "musicalProfile"),
        and_prop(to_analysis, "musicalProfile"),
        Some(&first_time),
        Some(&second_time),
    )
}

/// `hasReliableLocalMusicalClash(evidence)`。
pub(super) fn has_reliable_local_musical_clash(evidence: Option<&Value>) -> bool {
    match evidence {
        Some(evidence) if js_truthy(evidence) => {
            to_number_opt(evidence.get("confidence"), 0.0) >= 0.55
                && (to_number_opt(evidence.get("score"), 0.5) < 0.42
                    || to_number_opt(evidence.get("harmonicSimilarity"), 0.5) < 0.4)
        }
        _ => false,
    }
}

// ===== 入点 =====
