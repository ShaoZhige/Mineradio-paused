//! `cuefield/transition-window-planner.js` 的 Rust 复刻：窗口规划 + 兜底链。
//!
//! | JS | Rust |
//! |---|---|
//! | `clamp` / `ceilMillisecond` / `floorMillisecond` / `normalizePenalty` | 私有同名 snake_case |
//! | `normalizeRecentRecipes` | 私有 `normalize_recent_recipes` |
//! | `profileOf` / `musicalEvidenceFor` / `localMusicalEvidenceFor` | 私有 `profile_of` / `musical_evidence_for` / `local_musical_evidence_for` |
//! | `landingKind` / `normalizeEntry` / `landingOptions` | 私有 `landing_kind` / `normalize_entry` / `landing_options` |
//! | `scoreWindowExit` / `exitOptions` / `exitsForPolicy` | 私有 `score_window_exit` / `exit_options` / `exits_for_policy` |
//! | `rankWindow` / `rejectionReasons` | 私有 `rank_window` / `rejection_reasons` |
//! | `terminalRescue` / `technicalFailure` / `terminalRescuePolicy` | 私有 `terminal_rescue` / `technical_failure` / `terminal_rescue_policy` |
//! | `chooseCadenceFallbackWindow` / `cadenceCompleteResult` / `trustedFullOutroIntro` / `endOfTrackCrossfade` | 私有同名 |
//! | `isAnchoredLandingDiagnosticValid` | [`is_anchored_landing_diagnostic_valid`] |
//! | `chooseTransitionWindow` | [`choose_transition_window`] |
//!
//! 语义要点（逐条对齐源码；`round` 是 cue-profile 的三位 `round`，**没有**
//! `Number.EPSILON`，所以走 [`super::cue_profile::round_cue`]）：
//! - `normalizePenalty` 的入参是**原值**而不是 `toNumber`：字符串 `'0.5'`、
//!   `null`、`undefined`、`NaN` 全因 `Number.isFinite` 为假而返回 0，只有
//!   真数字才按 `min(1, value)` 计。
//! - `landingTime` 用 `Number.isFinite(Number(item))` 找第一个可用时间：
//!   `null` 会命中 `0`，`''` 也会命中 `0`，`undefined` 才算缺失。
//! - `landingKind` 的 `String(x || '')` 先做真值判断（`0` / `false` / `null`
//!   都变空串），且**不 trim**。
//! - `normalizeEntry` 是 `{...candidate, time, playFrom, landingAt, landingType}`：
//!   未知字段保留、已有键覆盖后仍在原位置。
//! - 排序比较器返回 `NaN` 时 JS 按 `+0` 处理（等价于稳定排序的「相等」），
//!   所以所有比较都经 `compare_numbers` 把 `NaN` 折成 `Equal`。
//! - 数字一律经 [`crate::js::json_number`] 落盘；`undefined` 属性在
//!   `JSON.stringify` 里会被丢弃，这里用 `Option<&Value>` 表示「键存在与否」。
//!
//! 已知与 JS 的差异（录不到的畸形输入）：JS 在 `fromAnalysis.structureMap`
//! 为 `null` 或候选数组不是数组时会抛 TypeError，这里按空对象 / 空数组处理；
//! 数字按 `f64` 计算，与 JS 的 IEEE-754 双精度一致。

use super::boundary_evidence::{choose_end_crossfade_duration, evaluate_cadence_boundary};
use super::cue_profile::{round_cue, to_number_opt};
use super::js_value::{and_prop, and_prop_opt, max, min, number_or_nan};
use super::musical_profile::{compare_local_musical_windows, compare_musical_profiles};
use super::planner_contracts::{score_overlap_contract, LANDING_TOLERANCE_SEC};
use super::recipe_planner::plan_recipe_candidates;
use super::section_candidates::score_candidate_pair_with;
use super::transition_router::classify_transition_route;
use crate::js::{js_number, js_round, js_string, js_trim, js_truthy, json_number};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;

const MINIMUM_TERMINAL_OVERLAP: f64 = 2.2;

// ===== 小工具 =====

/// `Math.max(min, Math.min(max, toNumber(value)))`；`NaN` 会一路传成 `NaN`。
fn clamp(value: f64, min_value: f64, max_value: f64) -> f64 {
    max(min_value, min(max_value, value))
}

/// `clamp(value)`：默认区间 `[0, 1]`。
fn clamp01(value: f64) -> f64 {
    clamp(value, 0.0, 1.0)
}

/// `ceilMillisecond(value)`：`Math.ceil(value * 1000 - 0.000001) / 1000`。
fn ceil_millisecond(value: f64) -> f64 {
    (value * 1000.0 - 0.000001).ceil() / 1000.0
}

/// `floorMillisecond(value)`：`Math.floor(value * 1000 + 0.000001) / 1000`。
fn floor_millisecond(value: f64) -> f64 {
    (value * 1000.0 + 0.000001).floor() / 1000.0
}

/// `normalizePenalty(value)`：`Infinity` → 1，非数字 / 非有限 / `<= 0` → 0。
fn normalize_penalty(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => {
            let value = number.as_f64().unwrap_or(f64::NAN);
            if value == f64::INFINITY {
                1.0
            } else if !value.is_finite() || value <= 0.0 {
                0.0
            } else {
                min(1.0, value)
            }
        }
        _ => 0.0,
    }
}

/// `String(value || '')`：真值判断在前，`null` / `undefined` / `0` / `''` 都给空串。
fn text_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(value) if js_truthy(value) => js_string(value),
        _ => String::new(),
    }
}

/// `value && ` 的 `Option` 版本：`None` 与假值都算「没有」。
fn array_or_empty(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

/// `(x && x.length) ? x : []` 的数组版本：只认非空数组。
fn non_empty_array(value: Option<&Value>) -> Option<&[Value]> {
    match value {
        Some(Value::Array(items)) if !items.is_empty() => Some(items),
        _ => None,
    }
}

/// `Number.isFinite(value)`：只认真数字（`null` / 字符串都不算）。
fn is_finite_number(value: Option<&Value>) -> bool {
    matches!(
        value,
        Some(Value::Number(number)) if number.as_f64().map(f64::is_finite).unwrap_or(false)
    )
}

/// JS 比较器把 `NaN` 当 `+0` 处理；这里把 `partial_cmp` 的 `None` 折成 `Equal`。
fn compare_numbers(left: f64, right: f64) -> Ordering {
    left.partial_cmp(&right).unwrap_or(Ordering::Equal)
}

/// 把一个对象展开成 `Map`（JS `{...value}`）。
fn spread(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

/// `{...base, key: value}`：`value` 为 `None`（JS `undefined`）时键被丢弃。
fn set_optional(map: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    match value {
        Some(value) => {
            map.insert(key.to_string(), value.clone());
        }
        None => {
            map.remove(key);
        }
    }
}

/// `{...base, key: number}`。
fn set_number(map: &mut Map<String, Value>, key: &str, value: f64) {
    map.insert(key.to_string(), json_number(value));
}

// ===== 输入整理 =====

/// `normalizeRecentRecipes(value)`：只留字符串，`trim().slice(0, 80)`，
/// 丢掉空串，最后取末两个。
fn normalize_recent_recipes(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(js_trim)
            .map(|text| crate::js::js_truncate(text, 80))
            .filter(|text| !text.is_empty())
            .collect::<Vec<String>>()
            .into_iter()
            .rev()
            .take(2)
            .rev()
            .collect(),
        _ => Vec::new(),
    }
}

/// `profileOf(analysis) = analysis && analysis.cueProfile || analysis || {}`。
fn profile_of(analysis: Option<&Value>) -> Value {
    match analysis {
        Some(analysis) if js_truthy(analysis) => match and_prop(analysis, "cueProfile") {
            Some(profile) if js_truthy(profile) => profile.clone(),
            _ => analysis.clone(),
        },
        _ => Value::Object(Map::new()),
    }
}

/// `structureMap` 的 `|| {}` 版本：只返回真值。
fn structure_map_of(analysis: &Value) -> Option<&Value> {
    and_prop(analysis, "structureMap").filter(|value| js_truthy(value))
}

/// `analysis && analysis.structureMap && analysis.structureMap.vocalWindows`。
fn structure_vocal_windows(analysis: &Value) -> Option<&Value> {
    and_prop_opt(structure_map_of(analysis), "vocalWindows")
}

/// `musicalEvidenceFor(fromAnalysis, toAnalysis)`。
fn musical_evidence_for(from_analysis: &Value, to_analysis: &Value) -> Value {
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
fn local_musical_evidence_for(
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
fn has_reliable_local_musical_clash(evidence: Option<&Value>) -> bool {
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

/// `landingKind(entry)`：显式 `landingType` 优先，其次按 `type` 映射。
fn landing_kind(entry: Option<&Value>) -> String {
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
fn normalize_entry(candidate: &Value) -> Value {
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
fn credible_hook_evidence(candidate: Option<&Value>) -> bool {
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
fn landing_time(candidate: Option<&Value>) -> Option<f64> {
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
fn same_landing(first: Option<&Value>, second: Option<&Value>) -> bool {
    match (landing_time(first), landing_time(second)) {
        (Some(first), Some(second)) => (first - second).abs() < 1.5,
        _ => false,
    }
}

/// `trustedStructureHookEntries(structure)`。
fn trusted_structure_hook_entries(structure: Option<&Value>) -> Vec<Value> {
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
fn natural_landing(candidate: &Value) -> bool {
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
fn source_landings(analysis: &Value) -> Vec<Value> {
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
fn landing_options(analysis: &Value) -> Vec<Value> {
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

/// `exitSourceCandidates(analysis)`。
fn exit_source_candidates(analysis: &Value) -> Vec<Value> {
    let structure_exits = structure_map_of(analysis)
        .and_then(|structure| non_empty_array(structure.get("exitCandidates")))
        .unwrap_or(&[]);
    let source: Vec<&Value> = if structure_exits.is_empty() {
        array_or_empty(and_prop(analysis, "candidates").filter(|value| js_truthy(value)))
            .iter()
            .filter(|candidate| {
                js_truthy(candidate)
                    && candidate.get("role").and_then(Value::as_str) == Some("exit")
            })
            .collect()
    } else {
        structure_exits.iter().collect()
    };
    source
        .into_iter()
        .filter(|candidate| {
            js_truthy(candidate) && candidate.get("role").and_then(Value::as_str) == Some("exit")
        })
        .cloned()
        .collect()
}

/// `sourceExits(analysis, protectedUntil)`。
fn source_exits(analysis: &Value, protected_until: f64) -> Vec<Value> {
    exit_source_candidates(analysis)
        .into_iter()
        .filter(|candidate| to_number_opt(candidate.get("time"), 0.0) >= protected_until)
        .collect()
}

/// `scoreWindowExit(candidate)`。
pub(crate) fn score_window_exit(candidate: Option<&Value>) -> f64 {
    let mut score = clamp01(to_number_opt(and_prop_opt(candidate, "confidence"), 0.0));
    if and_prop_opt(candidate, "type").and_then(Value::as_str) == Some("release") {
        score += 0.18;
    }
    if to_number_opt(and_prop_opt(candidate, "energyAfter"), 0.0)
        < to_number_opt(and_prop_opt(candidate, "energyBefore"), 0.0)
    {
        score += 0.08;
    }
    clamp01(score - normalize_penalty(and_prop_opt(candidate, "latePenalty")))
}

/// `activeVocalWindow(windows, time)`：返回命中的窗口（没有则 `None`）。
fn active_vocal_window(windows: Option<&Value>, time: f64) -> Option<Value> {
    array_or_empty(windows)
        .iter()
        .find(|window| {
            to_number_opt(window.get("start"), 0.0) + LANDING_TOLERANCE_SEC < time
                && to_number_opt(window.get("end"), 0.0) > time
        })
        .cloned()
}

/// `completeCleanExit(candidate, vocalWindows, duration)`。
fn complete_clean_exit(candidate: &Value, vocal_windows: Option<&Value>, duration: f64) -> Value {
    let time = to_number_opt(candidate.get("time"), 0.0);
    let Some(active) = active_vocal_window(vocal_windows, time) else {
        return candidate.clone();
    };
    let completed_at = round_cue(to_number_opt(active.get("end"), 0.0));
    let mut map = spread(Some(candidate));
    map.insert(
        "type".to_string(),
        Value::String("vocal-end-boundary".into()),
    );
    set_number(&mut map, "time", completed_at);
    set_number(
        &mut map,
        "exitRatio",
        if duration > 0.0 {
            round_cue(completed_at / duration)
        } else {
            0.0
        },
    );
    Value::Object(map)
}

/// `restoreCleanEntry(candidate, vocalWindows)`。
fn restore_clean_entry(candidate: &Value, vocal_windows: Option<&Value>) -> Value {
    let play_from = to_number_opt(
        candidate.get("playFrom"),
        to_number_opt(candidate.get("time"), 0.0),
    );
    match active_vocal_window(vocal_windows, play_from) {
        Some(active) => {
            let mut map = spread(Some(candidate));
            set_number(
                &mut map,
                "playFrom",
                round_cue(to_number_opt(active.get("start"), 0.0)),
            );
            Value::Object(map)
        }
        None => candidate.clone(),
    }
}

/// `exitsForPolicy(exits, duration, policy)`。
fn exits_for_policy(exits: &[Value], duration: f64, policy: &Value) -> Vec<Value> {
    let range: &[Value] = match and_prop(policy, "preferredExitRange") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let min_ratio = range.first().map(js_number).unwrap_or(f64::NAN);
    let max_ratio = range.get(1).map(js_number).unwrap_or(f64::NAN);
    if !min_ratio.is_finite() || !max_ratio.is_finite() {
        return exits.to_vec();
    }
    let target = max(1.0, duration);
    let in_range: Vec<Value> = exits
        .iter()
        .filter(|candidate| {
            let ratio = to_number_opt(candidate.get("time"), 0.0) / target;
            ratio >= min_ratio && ratio <= max_ratio
        })
        .cloned()
        .collect();
    if !in_range.is_empty()
        || !js_truthy(policy)
        || policy.get("route").and_then(Value::as_str) == Some("structure-mix")
    {
        if !in_range.is_empty() {
            in_range
        } else {
            exits.to_vec()
        }
    } else {
        Vec::new()
    }
}

/// `exitOptions(analysis, protectedUntil, policy)`。
fn exit_options(analysis: &Value, protected_until: f64, policy: &Value) -> Vec<Value> {
    let profile = profile_of(Some(analysis));
    let duration = to_number_opt(profile.get("duration"), 0.0);
    let vocal_windows = structure_vocal_windows(analysis);
    let exits = exits_for_policy(&source_exits(analysis, protected_until), duration, policy);
    let mut completed: Vec<Value> =
        if policy.get("route").and_then(Value::as_str) == Some("clean-boundary-handoff") {
            exits
                .iter()
                .map(|candidate| complete_clean_exit(candidate, vocal_windows, duration))
                .collect()
        } else {
            exits
        };
    completed.sort_by(|left, right| {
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
    completed.truncate(8);
    completed
}

// ===== 连续性 =====

/// `trustedGrid(from, to, diagnostics)`。
fn trusted_grid(from: Option<&Value>, to: Option<&Value>, diagnostics: Option<&Value>) -> bool {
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
fn nearby_bar(profile: Option<&Value>, time: f64) -> Value {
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
fn groove_continuity(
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
fn recipe_section_entry(entry: &Value) -> Value {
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
fn transition_start_offset(window: Option<&Value>) -> f64 {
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
fn rejection_reasons(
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
fn range_distance_penalty(exit_ratio: f64, policy: Option<&Value>) -> f64 {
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
fn entry_policy_penalty(entry: &Value, policy: Option<&Value>) -> f64 {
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
fn recipe_candidate_allowed_by_route(candidate: &Value, policy: &Value) -> bool {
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
fn rank_window(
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
fn compact_local_musical_evidence(evidence: Option<&Value>) -> Value {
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
fn compact_window(window: &Value) -> Value {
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

/// `terminalRescuePolicy(policy, fromProfile, protectedUntil)`。
fn terminal_rescue_policy(policy: &Value, from_profile: &Value, protected_until: f64) -> Value {
    let duration = max(1.0, to_number_opt(from_profile.get("duration"), 0.0));
    let protected_ratio =
        clamp01(to_number_opt(Some(&json_number(protected_until)), 0.0) / duration);
    let mut reasons: Vec<Value> = array_or_empty(and_prop_opt(Some(policy), "reasons")).to_vec();
    reasons.push(Value::String("no-valid-window".into()));
    reasons.truncate(4);
    let mut map = spread(Some(policy));
    map.insert("route".to_string(), Value::String("terminal-rescue".into()));
    map.insert(
        "compatibilityClass".to_string(),
        Value::String("uncertain".into()),
    );
    map.insert(
        "contrastDirection".to_string(),
        Value::String("unknown".into()),
    );
    map.insert(
        "preferredExitRange".to_string(),
        json!([
            json_number(max(0.88, protected_ratio)),
            json_number(max(0.96, protected_ratio)),
        ]),
    );
    map.insert(
        "entryPolicy".to_string(),
        Value::String("start-or-downbeat".into()),
    );
    map.insert("overlapClass".to_string(), Value::String("short".into()));
    map.insert(
        "recipe".to_string(),
        Value::String("terminal-rescue".into()),
    );
    map.insert("reasons".to_string(), Value::Array(reasons));
    Value::Object(map)
}

/// `technicalFailure(errorCode, rejected = [])`。
fn technical_failure(error_code: &str, rejected: &[Value]) -> Value {
    let mut rejection_reasons: Vec<Value> =
        vec![Value::String("no valid complete transition window".into())];
    if !rejected.is_empty() {
        rejection_reasons.push(Value::String("structural windows rejected".into()));
    }
    json!({
        "exit": null,
        "entry": {
            "type": "start",
            "role": "entry",
            "source": "fallback",
            "time": 0,
            "playFrom": 0,
            "landingAt": 0,
            "landingType": "start",
            "confidence": 0.35,
        },
        "sectionChoice": null,
        "recipeCandidate": {
            "recipe": "technical-failure",
            "score": 0,
            "timeline": [],
            "window": {
                "audibleStart": null,
                "audibleEnd": null,
                "audibleOverlap": null,
                "preRollDuration": null,
                "handoffOffset": null,
                "runwayAvailable": false,
                "landingError": null,
            },
        },
        "timeline": [],
        "mixStart": null,
        "handoffAt": null,
        "audibleOverlap": null,
        "preRollDuration": null,
        "exitRatio": null,
        "energyContinuity": null,
        "grooveContinuity": null,
        "tempoCompatibility": null,
        "localMusicalEvidence": null,
        "score": 0,
        "rejectionReasons": Value::Array(rejection_reasons),
        "errorCode": error_code,
        "technicalFailure": true,
        "routeFallbackUsed": false,
    })
}

/// `terminalStartAfterVocal(windows, requested, duration)`。
fn terminal_start_after_vocal(windows: Option<&Value>, requested: f64, duration: f64) -> f64 {
    let mut candidate = requested;
    let mut sorted: Vec<Value> = array_or_empty(windows).to_vec();
    sorted.sort_by(|left, right| {
        compare_numbers(
            to_number_opt(and_prop_opt(Some(left), "start"), 0.0)
                - to_number_opt(and_prop_opt(Some(right), "start"), 0.0),
            0.0,
        )
    });
    for window in &sorted {
        let start = to_number_opt(and_prop_opt(Some(window), "start"), f64::NAN);
        let end = to_number_opt(and_prop_opt(Some(window), "end"), f64::NAN);
        if start.is_finite() && end.is_finite() && end > candidate && start < candidate + 0.6 {
            candidate = end + 0.12;
        }
    }
    if duration - candidate >= MINIMUM_TERMINAL_OVERLAP {
        ceil_millisecond(candidate)
    } else {
        ceil_millisecond(requested)
    }
}

/// `effectiveSourceEnd(profile)`：按能量窗尾巴推可听结束点。
fn effective_source_end(profile: &Value) -> f64 {
    let duration = max(0.0, to_number_opt(profile.get("duration"), 0.0));
    let energy_windows = and_prop_opt(and_prop_opt(Some(profile), "windows"), "energy");
    let mut energy: Vec<(f64, f64, f64)> = array_or_empty(energy_windows)
        .iter()
        .map(|window| {
            (
                to_number_opt(window.get("start"), f64::NAN),
                to_number_opt(window.get("end"), f64::NAN),
                to_number_opt(window.get("value"), f64::NAN),
            )
        })
        .filter(|(start, end, value)| {
            start.is_finite() && end.is_finite() && value.is_finite() && end > start
        })
        .collect();
    energy.sort_by(|left, right| compare_numbers(left.0, right.0));
    let Some(last) = energy.last() else {
        return duration;
    };
    if last.1 < duration - 0.25 {
        return duration;
    }
    let mut index: isize = energy.len() as isize - 1;
    while index >= 0 && energy[index as usize].2 <= 0.001 {
        index -= 1;
    }
    if index < 0 || index == energy.len() as isize - 1 {
        return duration;
    }
    let trailing_start = energy[(index + 1) as usize].0;
    if duration - trailing_start >= MINIMUM_TERMINAL_OVERLAP {
        floor_millisecond(trailing_start)
    } else {
        duration
    }
}

/// `classCIntroTrim(toAnalysis, toProfile, overlapDuration)`。
fn class_c_intro_trim(to_analysis: &Value, to_profile: &Value, overlap_duration: f64) -> f64 {
    let bars: Vec<&Value> = array_or_empty(and_prop_opt(Some(to_profile), "bars"))
        .iter()
        .filter(|bar| {
            js_number_opt(and_prop_opt(Some(bar), "start")).is_finite()
                && js_number_opt(and_prop_opt(Some(bar), "end")).is_finite()
        })
        .collect();
    let mut bars = bars;
    bars.sort_by(|left, right| {
        compare_numbers(
            to_number_opt(and_prop_opt(Some(left), "start"), 0.0)
                - to_number_opt(and_prop_opt(Some(right), "start"), 0.0),
            0.0,
        )
    });
    let Some(current) = bars.iter().find(|bar| {
        to_number_opt(and_prop_opt(Some(bar), "start"), 0.0) <= overlap_duration
            && to_number_opt(and_prop_opt(Some(bar), "end"), 0.0) > overlap_duration
    }) else {
        return 0.0;
    };
    let Some(next) = bars.iter().find(|bar| {
        to_number_opt(and_prop_opt(Some(bar), "start"), 0.0) > overlap_duration
            && to_number_opt(and_prop_opt(Some(bar), "start"), 0.0) <= overlap_duration + 1.5
    }) else {
        return 0.0;
    };
    let mut vocal_starts: Vec<f64> = array_or_empty(structure_vocal_windows(to_analysis))
        .iter()
        .map(|window| to_number_opt(window.get("start"), f64::NAN))
        .filter(|value| value.is_finite())
        .collect();
    vocal_starts.sort_by(|left, right| compare_numbers(*left, *right));
    let Some(first_vocal_start) = vocal_starts.first().copied() else {
        return 0.0;
    };
    if first_vocal_start < to_number_opt(next.get("start"), 0.0) + 0.5 {
        return 0.0;
    }
    let energy_safe =
        to_number_opt(next.get("energy"), 0.0) >= to_number_opt(current.get("energy"), 0.0) * 0.98;
    let current_body = to_number_opt(current.get("bodyDensity"), 0.0);
    let body_lift =
        to_number_opt(next.get("bodyDensity"), 0.0) >= max(current_body + 0.04, current_body * 1.5);
    let current_snap = to_number_opt(current.get("snapDensity"), 0.0);
    let snap_lift =
        to_number_opt(next.get("snapDensity"), 0.0) >= max(current_snap + 0.02, current_snap * 1.5);
    if energy_safe && (body_lift || snap_lift) {
        round_cue(to_number_opt(next.get("start"), 0.0) - overlap_duration)
    } else {
        0.0
    }
}

/// `terminalRescueMode(windows, mixStart, overlapDuration, policy)`。
fn terminal_rescue_mode(
    windows: Option<&Value>,
    mix_start: f64,
    overlap_duration: f64,
    policy: &Value,
) -> (&'static str, &'static str, &'static str) {
    let vocal_conflict = array_or_empty(windows).iter().any(|window| {
        let start = to_number_opt(window.get("start"), f64::NAN);
        let end = to_number_opt(window.get("end"), f64::NAN);
        start.is_finite()
            && end.is_finite()
            && end > mix_start + 0.05
            && start < mix_start + overlap_duration
    });
    if vocal_conflict {
        return ("A", "vocal-release", "outgoing-vocal-conflict");
    }
    let energy_contrast_reasons = [
        "snap-rise",
        "snap-release",
        "energy-tempo-rise",
        "energy-tempo-release",
        "style-bridge-mismatch",
    ];
    let has_energy_contrast = array_or_empty(and_prop_opt(Some(policy), "reasons"))
        .iter()
        .any(|reason| {
            reason
                .as_str()
                .is_some_and(|reason| energy_contrast_reasons.contains(&reason))
        });
    if has_energy_contrast {
        return ("B", "staged-energy-bridge", "energy-contrast");
    }
    ("C", "limited-window-crossfade", "limited-transition-window")
}

/// `terminalRescueTimeline(...)` 的执行参数与动作序列。
struct RescueTimeline {
    a_fade_duration: f64,
    b_rise_at: f64,
    b_rise_duration: f64,
    timeline: Vec<Value>,
}

/// `terminalRescueTimeline(mode, opts)`。
fn terminal_rescue_timeline(
    rescue_class: &str,
    b_start: f64,
    landing_offset: f64,
    overlap_duration: f64,
    a_fade_at: f64,
) -> RescueTimeline {
    let handoff = json!({
        "t": json_number(overlap_duration),
        "deck": "B",
        "op": "handoff",
    });
    let play = json!({
        "t": 0,
        "deck": "B",
        "op": "play",
        "at": json_number(b_start),
        "volume": 0,
    });
    if rescue_class == "A" {
        let b_rise_at = 0.0;
        let b_rise_duration = js_round(max(0.8, landing_offset) * 1000.0);
        let a_fade_duration = b_rise_duration;
        let timeline = vec![
            play,
            json!({
                "t": json_number(a_fade_at),
                "deck": "A",
                "op": "volume",
                "value": 0,
                "duration": json_number(a_fade_duration),
                "curve": "equal-power-out",
            }),
            json!({
                "t": json_number(b_rise_at),
                "deck": "B",
                "op": "volume",
                "value": 1,
                "duration": json_number(b_rise_duration),
                "curve": "equal-power-in",
            }),
            handoff,
        ];
        return RescueTimeline {
            a_fade_duration,
            b_rise_at,
            b_rise_duration,
            timeline,
        };
    }
    if rescue_class == "B" {
        let a_fade_duration = js_round(overlap_duration * 1000.0);
        let b_rise_at = round_cue(min(0.35, landing_offset * 0.14));
        let b_rise_duration = js_round(max(0.8, landing_offset - b_rise_at) * 1000.0);
        let stage_at = round_cue(min(0.35, landing_offset * 0.16));
        let final_at = round_cue(max(stage_at + 0.9, overlap_duration * 0.5));
        let stage_duration = js_round(max(0.2, final_at - stage_at) * 1000.0);
        let final_duration = js_round(max(0.2, overlap_duration - final_at) * 1000.0);
        let timeline = vec![
            play,
            json!({"t": 0, "deck": "B", "op": "bass", "value": 0.25, "duration": 0}),
            json!({"t": 0, "deck": "B", "op": "filter", "type": "highpass", "value": 900, "duration": 0}),
            json!({
                "t": 0,
                "deck": "A",
                "op": "bass",
                "value": 0.82,
                "duration": json_number(js_round(overlap_duration * 1000.0)),
            }),
            json!({
                "t": json_number(a_fade_at),
                "deck": "A",
                "op": "volume",
                "value": 0,
                "duration": json_number(a_fade_duration),
                "curve": "equal-power-out",
            }),
            json!({
                "t": json_number(b_rise_at),
                "deck": "B",
                "op": "volume",
                "value": 1,
                "duration": json_number(b_rise_duration),
                "curve": "equal-power-in",
            }),
            json!({
                "t": json_number(stage_at),
                "deck": "B",
                "op": "filter",
                "type": "highpass",
                "value": 450,
                "duration": json_number(stage_duration),
            }),
            json!({
                "t": json_number(stage_at),
                "deck": "B",
                "op": "bass",
                "value": 0.55,
                "duration": json_number(stage_duration),
            }),
            json!({
                "t": json_number(final_at),
                "deck": "B",
                "op": "filter",
                "type": "none",
                "value": 0,
                "duration": json_number(final_duration),
            }),
            json!({
                "t": json_number(final_at),
                "deck": "B",
                "op": "bass",
                "value": 1,
                "duration": json_number(final_duration),
            }),
            handoff,
        ];
        return RescueTimeline {
            a_fade_duration,
            b_rise_at,
            b_rise_duration,
            timeline,
        };
    }
    let a_fade_duration = js_round(max(0.2, overlap_duration - a_fade_at) * 1000.0);
    let b_rise_at = 0.0;
    let b_rise_duration = js_round(landing_offset * 1000.0);
    let timeline = vec![
        play,
        json!({
            "t": json_number(a_fade_at),
            "deck": "A",
            "op": "volume",
            "value": 0,
            "duration": json_number(a_fade_duration),
            "curve": "equal-power-out",
        }),
        json!({
            "t": json_number(b_rise_at),
            "deck": "B",
            "op": "volume",
            "value": 1,
            "duration": json_number(b_rise_duration),
            "curve": "equal-power-in",
        }),
        handoff,
    ];
    RescueTimeline {
        a_fade_duration,
        b_rise_at,
        b_rise_duration,
        timeline,
    }
}

/// `Number(value)` 的 `Option` 版本（缺失是 `NaN`，`null` 是 `0`）。
fn js_number_opt(value: Option<&Value>) -> f64 {
    match value {
        Some(value) => js_number(value),
        None => f64::NAN,
    }
}

/// `terminalRescue(fromAnalysis, toAnalysis, fromProfile, toProfile, protectedUntil, policy, rejected, entries = [])`。
#[allow(clippy::too_many_arguments)]
fn terminal_rescue(
    from_analysis: &Value,
    to_analysis: &Value,
    from_profile: &Value,
    to_profile: &Value,
    protected_until: f64,
    policy: &Value,
    rejected: &[Value],
    entries: &[Value],
) -> Value {
    let duration = max(0.0, to_number_opt(from_profile.get("duration"), 0.0));
    let source_end = effective_source_end(from_profile);
    let target_duration = max(0.0, to_number_opt(to_profile.get("duration"), 0.0));
    let protected_boundary = to_number_opt(Some(&json_number(protected_until)), 0.0);
    if duration <= 0.0 || duration.is_nan() {
        return technical_failure("TERMINAL_RESCUE_INVALID_DURATION", rejected);
    }
    if target_duration <= 0.0 || target_duration.is_nan() {
        return technical_failure("TERMINAL_RESCUE_INVALID_TARGET_DURATION", rejected);
    }
    if target_duration < MINIMUM_TERMINAL_OVERLAP - 0.000001 {
        return technical_failure("TERMINAL_RESCUE_INSUFFICIENT_TARGET_RUNWAY", rejected);
    }
    if source_end - protected_boundary < MINIMUM_TERMINAL_OVERLAP - 0.000001 {
        return technical_failure(
            "TERMINAL_RESCUE_INSUFFICIENT_POST_PROTECTION_RUNWAY",
            rejected,
        );
    }
    let range: &[Value] = match policy.get("preferredExitRange") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let min_ratio = range.first().map(js_number).unwrap_or(f64::NAN);
    let max_ratio = range.get(1).map(js_number).unwrap_or(f64::NAN);
    let mut range_exits: Vec<Value> = source_exits(from_analysis, protected_until)
        .into_iter()
        .filter(|candidate| {
            let time = to_number_opt(candidate.get("time"), f64::NAN);
            let ratio = time / max(1.0, duration);
            time.is_finite()
                && ratio >= min_ratio
                && ratio <= max_ratio
                && source_end - time >= MINIMUM_TERMINAL_OVERLAP - 0.000001
        })
        .collect();
    range_exits.sort_by(|left, right| {
        compare_numbers(
            to_number_opt(right.get("time"), 0.0) - to_number_opt(left.get("time"), 0.0),
            0.0,
        )
    });
    let selected_exit = range_exits.first().cloned();
    let preferred_start = match &selected_exit {
        Some(exit) => to_number_opt(exit.get("time"), 0.0),
        None => max(protected_boundary, min(source_end - 3.6, duration * 0.92)),
    };
    let requested_mix_start = match &selected_exit {
        Some(exit) => ceil_millisecond(max(
            protected_boundary,
            to_number_opt(exit.get("time"), 0.0),
        )),
        None => ceil_millisecond(max(
            protected_boundary,
            min(source_end - MINIMUM_TERMINAL_OVERLAP, preferred_start),
        )),
    };
    let vocal_windows = structure_vocal_windows(from_analysis);
    let safe_mix_start = terminal_start_after_vocal(vocal_windows, requested_mix_start, duration);
    let safe_overlap_duration = floor_millisecond(max(
        0.0,
        min(3.4, min(source_end - safe_mix_start, target_duration)),
    ));
    let (rescue_class, variant, rescue_reason) =
        terminal_rescue_mode(vocal_windows, safe_mix_start, safe_overlap_duration, policy);
    let vocal_bed_lead = round_cue(max(0.0, safe_mix_start - requested_mix_start));
    let use_vocal_bed = rescue_class == "C"
        && vocal_bed_lead >= 0.5
        && source_end - requested_mix_start >= 4.6
        && target_duration >= 4.6;
    let mix_start = if use_vocal_bed {
        requested_mix_start
    } else {
        safe_mix_start
    };
    let overlap_duration = floor_millisecond(max(
        0.0,
        min(
            if use_vocal_bed { 5.8 } else { 3.4 },
            min(source_end - mix_start, target_duration),
        ),
    ));
    let a_fade_at = if use_vocal_bed { vocal_bed_lead } else { 0.0 };
    let landing_offset = round_cue(max(
        1.65,
        min(overlap_duration - 0.35, overlap_duration * 0.72),
    ));
    let fallback_intro_trim = if rescue_class == "C" && !use_vocal_bed {
        class_c_intro_trim(to_analysis, to_profile, overlap_duration)
    } else {
        0.0
    };
    let trusted_entry = entries
        .iter()
        .find(|candidate| {
            let kind = landing_kind(Some(candidate));
            let landing_at = to_number_opt(candidate.get("landingAt"), 0.0);
            (kind == "hook" || kind == "drop")
                && to_number_opt(candidate.get("confidence"), 0.0) >= 0.6
                && landing_at >= landing_offset
                && landing_at + overlap_duration - landing_offset <= target_duration
        })
        .cloned();
    let requested_landing = match &trusted_entry {
        Some(entry) => to_number_opt(entry.get("landingAt"), 0.0),
        None => landing_offset + fallback_intro_trim,
    };
    let b_start = round_cue(max(0.0, requested_landing - landing_offset));
    let actual_landing = round_cue(b_start + landing_offset);
    let entry = match &trusted_entry {
        Some(entry) => {
            let mut map = spread(Some(entry));
            set_number(&mut map, "playFrom", b_start);
            set_number(&mut map, "landingAt", requested_landing);
            Value::Object(map)
        }
        None => json!({
            "type": "start",
            "role": "entry",
            "source": "fallback",
            "time": 0,
            "playFrom": json_number(b_start),
            "landingAt": json_number(actual_landing),
            "landingType": "start",
            "confidence": 0.35,
        }),
    };
    let execution = terminal_rescue_timeline(
        rescue_class,
        b_start,
        landing_offset,
        overlap_duration,
        a_fade_at,
    );
    let fallback_timeline = vec![
        json!({
            "t": 0,
            "deck": "B",
            "op": "play",
            "at": json_number(b_start),
            "volume": 0,
        }),
        json!({
            "t": json_number(a_fade_at),
            "deck": "A",
            "op": "volume",
            "value": 0,
            "duration": json_number(execution.a_fade_duration),
            "curve": "equal-power-out",
        }),
        json!({
            "t": json_number(execution.b_rise_at),
            "deck": "B",
            "op": "volume",
            "value": 1,
            "duration": json_number(execution.b_rise_duration),
            "curve": "equal-power-in",
        }),
        json!({
            "t": json_number(overlap_duration),
            "deck": "B",
            "op": "handoff",
        }),
    ];
    let audible_start = execution.b_rise_at
        + (execution.b_rise_duration / 1000.0) * (0.08f64.asin() / (std::f64::consts::PI / 2.0));
    let audible_end = a_fade_at
        + (execution.a_fade_duration / 1000.0) * (0.08f64.acos() / (std::f64::consts::PI / 2.0));
    let audible_overlap = round_cue(max(0.0, audible_end - audible_start));
    let exit = match &selected_exit {
        Some(exit) => {
            let mut map = spread(Some(exit));
            set_number(&mut map, "time", mix_start);
            Value::Object(map)
        }
        None => json!({
            "type": "terminal-boundary",
            "role": "exit",
            "source": "fallback",
            "time": json_number(mix_start),
        }),
    };
    let local_musical_evidence =
        local_musical_evidence_for(from_analysis, to_analysis, Some(&exit), Some(&entry));
    let mut rejection_reasons: Vec<Value> =
        vec![Value::String("no valid complete transition window".into())];
    if !rejected.is_empty() {
        rejection_reasons.push(Value::String("structural windows rejected".into()));
    }
    json!({
        "exit": exit,
        "entry": entry,
        "sectionChoice": null,
        "recipeCandidate": {
            "recipe": "terminal-rescue",
            "variant": variant,
            "rescueClass": rescue_class,
            "rescueReason": rescue_reason,
            "score": 0,
            "timeline": Value::Array(execution.timeline.clone()),
            "fallbackTimeline": Value::Array(fallback_timeline),
            "window": {
                "audibleStart": 0,
                "audibleEnd": json_number(round_cue(audible_end)),
                "audibleOverlap": json_number(audible_overlap),
                "preRollDuration": json_number(round_cue(audible_start)),
                "handoffOffset": json_number(overlap_duration),
                "runwayAvailable": true,
                "landingError": json_number(round_cue(actual_landing - requested_landing)),
            },
        },
        "timeline": Value::Array(execution.timeline),
        "rescueClass": rescue_class,
        "rescueReason": rescue_reason,
        "effectiveSourceEnd": json_number(source_end),
        "mixStart": json_number(mix_start),
        "handoffAt": json_number(round_cue(mix_start + overlap_duration)),
        "audibleOverlap": json_number(audible_overlap),
        "preRollDuration": json_number(round_cue(audible_start)),
        "exitRatio": json_number(round_cue(mix_start / max(1.0, duration))),
        "energyContinuity": 0.35,
        "grooveContinuity": 0.35,
        "tempoCompatibility": 0,
        "localMusicalEvidence": local_musical_evidence,
        "score": 0,
        "rejectionReasons": Value::Array(rejection_reasons),
        "routeFallbackUsed": true,
    })
}

// ===== cadence 兜底链 =====

/// `evidenceForTime(records, time)`：时间差 <= 0.05 的第一条记录。
fn evidence_for_time(records: Option<&Value>, time: f64) -> Value {
    for record in array_or_empty(records) {
        let number = js_number_opt(and_prop_opt(Some(record), "time"));
        if number.is_finite() && (number - time).abs() <= LANDING_TOLERANCE_SEC {
            return record.clone();
        }
    }
    Value::Null
}

/// `overlapsWindow(windows, start, end)`。
fn overlaps_window(windows: Option<&Value>, start: f64, end: f64) -> bool {
    array_or_empty(windows).iter().any(|window| {
        to_number_opt(window.get("end"), f64::NAN) > start
            && to_number_opt(window.get("start"), f64::NAN) < end
    })
}

/// `cadencePolicy(protectedUntil, duration)`。
fn cadence_policy(protected_until: f64, duration: f64) -> Value {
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
fn strict_fallback_policy(reasons: &[String]) -> Value {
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
fn cadence_complete_result(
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
fn trusted_full_outro_intro(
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
fn end_of_track_crossfade(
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
fn choose_cadence_fallback_window(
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

/// `representativeRelationshipRisks(fromAnalysis, toAnalysis, exits, entries)`。
fn representative_relationship_risks(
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
fn positive_overlap_evidence(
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
