//! `transition_window_planner` 的 `landing` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::shared::{array_or_empty, compare_numbers, set_number, spread, structure_map_of};

/// `landingKind(entry)`：显式 `landingType` 优先，其次按 `type` 映射。
pub(super) fn landing_kind(entry: Option<&Value>) -> String {
    let explicit = text_or_empty(and_prop_opt(entry, "landingType")).to_lowercase();
    if !explicit.is_empty() {
        return explicit;
    }
    let type_value = and_prop_opt(entry, "type");
    let type_text = match type_value {
        Some(value) if js_truthy(value) => js_string(value),
        _ => "start".to_string(),
    };
    let type_text = type_text.to_lowercase();
    match type_text.as_str() {
        "pre-hook" | "hook" | "chorus" => "hook".to_string(),
        "low-density-start" => "start".to_string(),
        "intro" | "drop" | "start" => type_text,
        _ => {
            if and_prop_opt(entry, "source").and_then(Value::as_str) == Some("fallback") {
                "start".to_string()
            } else {
                type_text
            }
        }
    }
}

/// `normalizeEntry(candidate)`：补 `time` / `playFrom` / `landingAt` / `landingType`。
pub(super) fn normalize_entry(candidate: &Value) -> Value {
    let landing_type = landing_kind(Some(candidate));
    let landing_at = to_number_opt(
        and_prop_opt(Some(candidate), "landingAt"),
        to_number_opt(
            and_prop_opt(and_prop_opt(Some(candidate), "resolvesTo"), "time"),
            to_number_opt(and_prop_opt(Some(candidate), "time"), 0.0),
        ),
    );
    let play_from = to_number_opt(
        and_prop_opt(Some(candidate), "playFrom"),
        to_number_opt(and_prop_opt(Some(candidate), "time"), landing_at),
    );
    let time = to_number_opt(and_prop_opt(Some(candidate), "time"), landing_at);
    let mut map = spread(Some(candidate));
    set_number(&mut map, "time", time);
    set_number(&mut map, "playFrom", play_from);
    set_number(&mut map, "landingAt", landing_at);
    map.insert("landingType".to_string(), Value::String(landing_type));
    Value::Object(map)
}

/// `credibleHookEvidence(candidate)`。
pub(super) fn credible_hook_evidence(candidate: Option<&Value>) -> bool {
    let evidence = match and_prop_opt(candidate, "evidence") {
        Some(evidence) if js_truthy(evidence) => Some(evidence),
        _ => candidate,
    };
    let evidence = match evidence {
        Some(evidence) if js_truthy(evidence) => evidence,
        _ => return false,
    };
    to_number_opt(evidence.get("repeatedLineCount"), 0.0) >= 2.0
        && to_number_opt(evidence.get("repeatedBlockCount"), 0.0) >= 2.0
        && evidence.get("sustainedEnergy") == Some(&Value::Bool(true))
}

/// `landingTime(candidate)`：四个候选里第一个 `Number.isFinite(Number(item))` 的 `Number`。
pub(super) fn landing_time(candidate: Option<&Value>) -> Option<f64> {
    let values = [
        and_prop_opt(candidate, "landingAt"),
        and_prop_opt(and_prop_opt(candidate, "resolvesTo"), "time"),
        and_prop_opt(candidate, "time"),
        and_prop_opt(candidate, "start"),
    ];
    for item in values.into_iter().flatten() {
        let number = js_number(item);
        if number.is_finite() {
            return Some(number);
        }
    }
    None
}

/// `sameLanding(first, second)`：两个落地时间都存在且相距 < 1.5 秒。
pub(super) fn same_landing(first: Option<&Value>, second: Option<&Value>) -> bool {
    match (landing_time(first), landing_time(second)) {
        (Some(first), Some(second)) => (first - second).abs() < 1.5,
        _ => false,
    }
}

/// `trustedStructureHookEntries(structure)`。
pub(super) fn trusted_structure_hook_entries(structure: Option<&Value>) -> Vec<Value> {
    let Some(structure) = structure else {
        return Vec::new();
    };
    if !js_truthy(structure) {
        return Vec::new();
    }
    if and_prop(structure, "structureSource").and_then(Value::as_str) != Some("lyric+beat") {
        return Vec::new();
    }
    let sections: Vec<&Value> = array_or_empty(structure.get("sections"))
        .iter()
        .filter(|section| {
            js_truthy(section)
                && {
                    let section_type = text_or_empty(section.get("type")).to_lowercase();
                    section_type == "hook" || section_type == "chorus"
                }
                && to_number_opt(section.get("confidence"), 0.0) >= 0.65
                && credible_hook_evidence(Some(section))
        })
        .collect();
    let entries: Vec<&Value> = array_or_empty(structure.get("entryCandidates"))
        .iter()
        .filter(|candidate| {
            js_truthy(candidate) && candidate.get("role").and_then(Value::as_str) == Some("entry")
        })
        .collect();
    let mut direct_hooks: Vec<Value> = Vec::new();
    for candidate in &entries {
        let candidate_type = text_or_empty(candidate.get("type")).to_lowercase();
        if (candidate_type == "hook" || candidate_type == "chorus")
            && landing_kind(Some(candidate)) == "hook"
            && to_number_opt(candidate.get("confidence"), 0.0) >= 0.65
            && credible_hook_evidence(Some(candidate))
            && sections
                .iter()
                .any(|section| same_landing(Some(candidate), Some(section)))
        {
            direct_hooks.push((*candidate).clone());
        }
    }
    let mut pre_hooks: Vec<Value> = Vec::new();
    for candidate in &entries {
        if text_or_empty(candidate.get("type")).to_lowercase() != "pre-hook"
            || landing_kind(Some(candidate)) != "hook"
            || to_number_opt(candidate.get("confidence"), 0.0) < 0.65
        {
            continue;
        }
        let Some(resolves_to) = candidate.get("resolvesTo").filter(|value| js_truthy(value)) else {
            continue;
        };
        let resolves_type = text_or_empty(resolves_to.get("type")).to_lowercase();
        if resolves_type != "hook" && resolves_type != "chorus" {
            continue;
        }
        let matched = direct_hooks.iter().any(|hook| {
            same_landing(Some(resolves_to), Some(hook)) && same_landing(Some(candidate), Some(hook))
        });
        if matched {
            pre_hooks.push((*candidate).clone());
        }
    }
    direct_hooks.extend(pre_hooks);
    direct_hooks
}

/// `naturalLanding(candidate)`。
pub(super) fn natural_landing(candidate: &Value) -> bool {
    if !js_truthy(candidate)
        || candidate.get("role").and_then(Value::as_str) != Some("entry")
        || text_or_empty(and_prop(candidate, "source")).to_lowercase() == "lyric"
    {
        return false;
    }
    let candidate_type = text_or_empty(and_prop(candidate, "type")).to_lowercase();
    if ["hook", "chorus", "pre-hook", "pre-section"].contains(&candidate_type.as_str()) {
        return false;
    }
    ["start", "intro", "drop"].contains(&landing_kind(Some(candidate)).as_str())
}

/// `sourceLandings(analysis)`。
pub(super) fn source_landings(analysis: &Value) -> Vec<Value> {
    let structure = structure_map_of(analysis);
    let mut landings: Vec<Value> = Vec::new();
    if let Some(structure) = structure {
        for candidate in array_or_empty(structure.get("entryCandidates")) {
            if natural_landing(candidate) {
                landings.push(candidate.clone());
            }
        }
    }
    landings.extend(trusted_structure_hook_entries(structure));
    for candidate in
        array_or_empty(and_prop(analysis, "candidates").filter(|value| js_truthy(value)))
    {
        if natural_landing(candidate) {
            landings.push(candidate.clone());
        }
    }
    landings
}

/// `landingOptions(analysis)`：按置信度降序、时间升序，去重后取前 6 个。
pub(super) fn landing_options(analysis: &Value) -> Vec<Value> {
    let mut candidates: Vec<Value> = source_landings(analysis)
        .iter()
        .map(normalize_entry)
        .collect();
    candidates.sort_by(|left, right| {
        let primary = compare_numbers(
            to_number_opt(right.get("confidence"), 0.0)
                - to_number_opt(left.get("confidence"), 0.0),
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
    let mut unique: Vec<Value> = Vec::new();
    for candidate in candidates {
        let landing_type = candidate
            .get("landingType")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let landing_at = to_number_opt(candidate.get("landingAt"), 0.0);
        let duplicate = unique.iter().any(|item| {
            item.get("landingType")
                .and_then(Value::as_str)
                .unwrap_or("")
                == landing_type
                && (to_number_opt(item.get("landingAt"), 0.0) - landing_at).abs() < 1.5
        });
        if !duplicate {
            unique.push(candidate);
        }
    }
    unique.truncate(6);
    unique
}

// ===== 出点 =====
