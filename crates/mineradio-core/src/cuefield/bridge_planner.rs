//! `cuefield/bridge-planner.js` 的 Rust 复刻：在直接过渡收益不够时规划
//! 「桥接段」（bridge）。
//!
//! | JS | Rust |
//! |---|---|
//! | `planBridge(opts)` | [`plan_bridge`] |
//! | `trustedClimax(analysis)` | [`trusted_climax`] |
//! | `usableGrid` / `climaxTime` / `chooseBars` / `chooseExit` / `buildTimeline` | 同名私有函数 |
//!
//! 语义要点（逐条对齐 JS）：
//! - `profileOf(analysis) = analysis && analysis.cueProfile || {}`，
//!   `structureOf(analysis) = analysis && analysis.structureMap || {}`。
//! - `candidate.start ?? candidate.time`：`??` 只跳过 `null` / `undefined`，`0` 会保留。
//! - `String(x || '')`：`0` / `false` / `null` 都变成空串，再 `toLowerCase()`。
//! - 排序是稳定排序：`typeDelta || confidence 降序 || climaxTime 升序`。
//! - `round` 来自 `cue-profile`（默认 3 位、`Number.EPSILON`），与
//!   [`crate::cuefield::planner_contracts::round`] 不同，这里统一用
//!   [`crate::cuefield::cue_profile::round_cue`] 与 `round_cue_digits`。
//! - 被拒绝的分支返回 `null`（Rust 侧是 [`serde_json::Value::Null`]）。

use std::cmp::Ordering;

use serde_json::{json, Map, Value};

use crate::cuefield::cue_profile::{round_cue, round_cue_digits, to_number_opt};
use crate::cuefield::js_value::{and_prop_opt, max, min};
use crate::js::{js_round, js_string, js_truthy, json_number};

/// JS 里「可信高潮段」的类型集合。
const TRUSTED_CLIMAX_TYPES: [&str; 2] = ["hook", "drop"];

/// `clamp(value)`：`Math.max(0, Math.min(1, toNumber(value)))`，`toNumber` 缺省是 0。
fn clamp01(value: f64) -> f64 {
    max(0.0, min(1.0, value))
}

/// JS 的 `String(x || '')`。
fn text_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(value) if js_truthy(value) => js_string(value),
        _ => String::new(),
    }
}

/// `candidate.type || candidate.landingType || ''` 的小写形式。
fn type_text(candidate: &Value) -> String {
    let raw_type = candidate.get("type");
    let picked = if raw_type.map(js_truthy).unwrap_or(false) {
        raw_type
    } else {
        candidate
            .get("landingType")
            .filter(|value| js_truthy(value))
    };
    text_or_empty(picked).to_lowercase()
}

/// `profileOf(analysis)`：`cueProfile` 为假值时退回对象本身。
fn profile_of(analysis: Option<&Value>) -> Value {
    if let Some(analysis) = analysis.filter(|value| js_truthy(value)) {
        if let Some(profile) = analysis.get("cueProfile").filter(|value| js_truthy(value)) {
            return profile.clone();
        }
        return analysis.clone();
    }
    Value::Object(Map::new())
}

/// `structureOf(analysis)`：`analysis && analysis.structureMap || {}`。
fn structure_of(analysis: Option<&Value>) -> Value {
    if let Some(analysis) = analysis.filter(|value| js_truthy(value)) {
        if let Some(structure) = analysis
            .get("structureMap")
            .filter(|value| js_truthy(value))
        {
            return structure.clone();
        }
    }
    Value::Object(Map::new())
}

/// `usableGrid(analysis)`。
fn usable_grid(analysis: Option<&Value>) -> bool {
    let profile = profile_of(analysis);
    let bpm = to_number_opt(profile.get("bpm"), 0.0);
    (40.0..=240.0).contains(&bpm)
        && to_number_opt(profile.get("gridStep"), 0.0) > 0.0
        && matches!(profile.get("downbeats"), Some(Value::Array(items)) if items.len() >= 4)
}

/// `climaxTime(candidate)`：`toNumber(candidate && (candidate.start ?? candidate.time), NaN)`。
fn climax_time(candidate: Option<&Value>) -> f64 {
    let Some(candidate) = candidate else {
        return f64::NAN;
    };
    if !js_truthy(candidate) {
        return to_number_opt(Some(candidate), f64::NAN);
    }
    let picked = match candidate.get("start") {
        Some(Value::Null) | None => candidate.get("time"),
        Some(start) => Some(start),
    };
    to_number_opt(picked, f64::NAN)
}

/// `trustedClimax(analysis)`：返回候选或 `null`。
pub fn trusted_climax(analysis: &Value) -> Value {
    trusted_climax_value(Some(analysis)).unwrap_or(Value::Null)
}

/// [`trusted_climax`] 的 `Option` 版本（`None` 对应 JS 的 `undefined`）。
fn trusted_climax_value(analysis: Option<&Value>) -> Option<Value> {
    let structure = structure_of(analysis);
    let mut candidates: Vec<Value> = match structure.get("sections") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    if let Some(Value::Array(entries)) = structure.get("entryCandidates") {
        candidates.extend(entries.iter().cloned());
    }
    let mut trusted: Vec<Value> = candidates
        .into_iter()
        .filter(|candidate| {
            js_truthy(candidate)
                && TRUSTED_CLIMAX_TYPES.contains(&type_text(candidate).as_str())
                && to_number_opt(candidate.get("confidence"), 0.0) >= 0.72
                && climax_time(Some(candidate)).is_finite()
        })
        .collect();
    trusted.sort_by(|left, right| {
        let type_delta = |candidate: &Value| -> f64 {
            let raw_type = candidate.get("type");
            let normalised = match raw_type {
                Some(value) => js_string(value).to_lowercase(),
                None => "undefined".to_string(),
            };
            if normalised == "hook" {
                0.0
            } else {
                1.0
            }
        };
        let primary = compare_numbers(type_delta(left) - type_delta(right), 0.0);
        if primary != Ordering::Equal {
            return primary;
        }
        let secondary = compare_numbers(
            to_number_opt(right.get("confidence"), 0.0)
                - to_number_opt(left.get("confidence"), 0.0),
            0.0,
        );
        if secondary != Ordering::Equal {
            return secondary;
        }
        compare_numbers(climax_time(Some(left)) - climax_time(Some(right)), 0.0)
    });
    trusted.into_iter().next()
}

/// `routeOf(directPlan)`。
fn route_of(direct_plan: &Value) -> String {
    text_or_empty(and_prop_opt(
        and_prop_opt(Some(direct_plan), "policy"),
        "route",
    ))
}

/// `compatibilityOf(directPlan)`。
fn compatibility_of(direct_plan: &Value) -> String {
    text_or_empty(and_prop_opt(
        and_prop_opt(Some(direct_plan), "policy"),
        "compatibilityClass",
    ))
}

/// `directScore(directPlan)`。
fn direct_score(direct_plan: &Value) -> f64 {
    let evaluation: Value = if js_truthy(direct_plan) {
        match direct_plan.get("evaluation") {
            Some(value) if js_truthy(value) => value.clone(),
            _ => Value::Object(Map::new()),
        }
    } else {
        Value::Object(Map::new())
    };
    let picked: Option<&Value> = match evaluation.get("score") {
        None | Some(Value::Null) => {
            if js_truthy(direct_plan) {
                direct_plan.get("score")
            } else {
                Some(direct_plan)
            }
        }
        Some(score) => Some(score),
    };
    let score = to_number_opt(picked, f64::NAN);
    if score.is_finite() {
        clamp01(score)
    } else {
        0.0
    }
}

/// `totalDurationForBars(bars, bpmFrom, bpmTo)`。
fn total_duration_for_bars(bars: f64, bpm_from: f64, bpm_to: f64) -> f64 {
    let average_bpm = max(40.0, (bpm_from + bpm_to) / 2.0);
    round_cue(bars * 4.0 * 60.0 / average_bpm)
}

/// `chooseBars(...)`：返回 0 表示不规划桥接。
fn choose_bars(
    route: &str,
    compatibility: &str,
    available: f64,
    bpm_from: f64,
    bpm_to: f64,
) -> f64 {
    let duration_4 = total_duration_for_bars(4.0, bpm_from, bpm_to);
    let duration_8 = total_duration_for_bars(8.0, bpm_from, bpm_to);
    let duration_16 = total_duration_for_bars(16.0, bpm_from, bpm_to);
    if available < duration_4 {
        return 0.0;
    }
    if route == "terminal-rescue" {
        return 4.0;
    }
    if compatibility == "contrast" && available >= duration_16 {
        return 16.0;
    }
    if available >= duration_8 {
        return 8.0;
    }
    4.0
}

/// `templateFor(directPlan, lyricLink)`。
fn template_for(direct_plan: &Value, lyric_link: &Value) -> &'static str {
    let route = route_of(direct_plan);
    let direction = text_or_empty(and_prop_opt(
        and_prop_opt(Some(direct_plan), "policy"),
        "contrastDirection",
    ));
    if route == "terminal-rescue" {
        return "echo-break";
    }
    if to_number_opt(lyric_link.get("score"), 0.0) >= 0.65 {
        return "loop-rise";
    }
    if direction == "rising" || route.contains("rise") {
        return "drum-build";
    }
    "impact-drop"
}

/// `chooseExit(fromAnalysis, directPlan, stage1Duration)`。
fn choose_exit(from_analysis: &Value, direct_plan: &Value, stage1_duration: f64) -> Option<Value> {
    let structure = structure_of(Some(from_analysis));
    let protected_until = to_number_opt(structure.get("protectedUntil"), 0.0);
    let duration = to_number_opt(
        structure.get("duration"),
        to_number_opt(profile_of(Some(from_analysis)).get("duration"), 0.0),
    );
    let valid = |candidate: Option<&Value>| -> bool {
        let Some(candidate) = candidate else {
            return false;
        };
        if !js_truthy(candidate) {
            // `undefined && ...` 先让 `Number.isFinite(Number(undefined))` 短路为 false；
            // `null` / `0` / `''` 走到下一句会在 JS 里抛 TypeError（属性访问），
            // 这类输入不会出现在真实链路里，这里保守地判为不可用。
            return false;
        }
        let time = to_number_opt(candidate.get("time"), f64::NAN);
        time.is_finite()
            && to_number_opt(candidate.get("time"), 0.0) >= protected_until
            && duration - to_number_opt(candidate.get("time"), 0.0)
                >= min(1.5, stage1_duration * 0.6)
    };
    let direct_exit = if js_truthy(direct_plan) {
        direct_plan.get("exit")
    } else {
        None
    };
    if valid(direct_exit) {
        return direct_exit.cloned();
    }
    let mut candidates: Vec<Value> = match structure.get("exitCandidates") {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|candidate| valid(Some(candidate)))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    candidates.sort_by(|left, right| {
        compare_numbers(
            to_number_opt(left.get("time"), 0.0) - to_number_opt(right.get("time"), 0.0),
            0.0,
        )
    });
    candidates.into_iter().next()
}

/// `predictedScore(directPlan, climax, lyricLink)`。
fn predicted_score(direct_plan: &Value, climax: &Value, lyric_link: &Value) -> f64 {
    let contrast = if compatibility_of(direct_plan) == "contrast" {
        0.12
    } else {
        0.0
    };
    round_cue(clamp01(
        0.52 + to_number_opt(climax.get("confidence"), 0.0) * 0.18
            + to_number_opt(lyric_link.get("score"), 0.0) * 0.15
            + contrast
            + 0.05,
    ))
}

/// `buildTimeline(plan, fallbackTimeline)`。
#[allow(clippy::too_many_arguments)]
fn build_timeline(
    template: &str,
    bars: f64,
    bpm_from: f64,
    bpm_to: f64,
    stage_durations: [f64; 3],
    total_duration: f64,
    climax_time: f64,
    fallback_timeline: &[Value],
) -> Vec<Value> {
    let [stage1, stage2, stage3] = stage_durations;
    let b_start_t = round_cue(stage1 + stage2);
    let b_play_at = round_cue(max(0.0, climax_time - stage3));
    let bridge_payload = json!({
        "template": template,
        "bars": json_number(bars),
        "bpmFrom": json_number(bpm_from),
        "bpmTo": json_number(bpm_to),
        "stageDurations": [
            json_number(stage1),
            json_number(stage2),
            json_number(stage3),
        ],
    });
    let actions = vec![
        json!({
            "t": 0,
            "deck": "A",
            "op": "bridge",
            "duration": json_number(js_round(total_duration * 1000.0)),
            "bridge": bridge_payload,
            "fallbackTimeline": Value::Array(fallback_timeline.to_vec()),
        }),
        json!({
            "t": 0,
            "deck": "A",
            "op": "bass",
            "value": 0.18,
            "duration": json_number(js_round(stage1 * 800.0)),
        }),
        json!({
            "t": 0,
            "deck": "A",
            "op": "filter",
            "type": "highpass",
            "value": 1100,
            "duration": json_number(js_round(stage1 * 900.0)),
        }),
        json!({
            "t": 0,
            "deck": "A",
            "op": "volume",
            "value": 0,
            "duration": json_number(js_round(stage1 * 1000.0)),
            "curve": "equal-power-out",
        }),
        json!({
            "t": json_number(b_start_t),
            "deck": "B",
            "op": "play",
            "at": json_number(b_play_at),
            "volume": 0,
        }),
        json!({
            "t": json_number(b_start_t),
            "deck": "B",
            "op": "filter",
            "type": "highpass",
            "value": 1200,
            "duration": 0,
        }),
        json!({
            "t": json_number(b_start_t),
            "deck": "B",
            "op": "bass",
            "value": 0.2,
            "duration": 0,
        }),
        json!({
            "t": json_number(b_start_t),
            "deck": "B",
            "op": "volume",
            "value": 1,
            "duration": json_number(js_round(stage3 * 1000.0)),
            "curve": "equal-power-in",
        }),
        json!({
            "t": json_number(b_start_t),
            "deck": "B",
            "op": "filter",
            "type": "none",
            "value": 0,
            "duration": json_number(js_round(stage3 * 1000.0)),
        }),
        json!({
            "t": json_number(b_start_t),
            "deck": "B",
            "op": "bass",
            "value": 1,
            "duration": json_number(js_round(stage3 * 1000.0)),
        }),
        json!({
            "t": json_number(total_duration),
            "deck": "B",
            "op": "handoff",
        }),
    ];
    actions
}

/// JS 的 `String(x).toLowerCase() === 'hook'` 归一化后比较用的小工具。
fn compare_numbers(left: f64, right: f64) -> Ordering {
    if left.is_nan() && right.is_nan() {
        return Ordering::Equal;
    }
    if left.is_nan() {
        return Ordering::Greater;
    }
    if right.is_nan() {
        return Ordering::Less;
    }
    left.partial_cmp(&right).unwrap_or(Ordering::Equal)
}

/// `planBridge(opts = {})`：规划失败返回 `null`。
pub fn plan_bridge(opts: &Value) -> Value {
    let from_analysis = opts.get("fromAnalysis");
    let to_analysis = opts.get("toAnalysis");
    let direct_plan: Value = match opts.get("directPlan") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => Value::Object(Map::new()),
    };
    if !usable_grid(from_analysis) || !usable_grid(to_analysis) {
        return Value::Null;
    }
    let Some(climax) = trusted_climax_value(to_analysis) else {
        return Value::Null;
    };
    let from_profile = profile_of(from_analysis);
    let to_profile = profile_of(to_analysis);
    let bpm_from = to_number_opt(from_profile.get("bpm"), 0.0);
    let bpm_to = to_number_opt(to_profile.get("bpm"), 0.0);
    let from_structure = structure_of(from_analysis);
    let from_duration = to_number_opt(
        from_structure.get("duration"),
        to_number_opt(from_profile.get("duration"), 0.0),
    );
    let protected_until = to_number_opt(from_structure.get("protectedUntil"), 0.0);
    let climax_at = climax_time(Some(&climax));
    let available = max(0.0, from_duration - protected_until) + max(0.0, climax_at);
    let route = route_of(&direct_plan);
    let compatibility = compatibility_of(&direct_plan);
    let bars = choose_bars(&route, &compatibility, available, bpm_from, bpm_to);
    if bars == 0.0 {
        return Value::Null;
    }
    let total_duration = total_duration_for_bars(bars, bpm_from, bpm_to);
    let mut stage_durations = [
        round_cue(total_duration * 0.25),
        round_cue(total_duration * 0.5),
        round_cue(total_duration * 0.25),
    ];
    stage_durations[2] = round_cue(total_duration - stage_durations[0] - stage_durations[1]);
    if climax_at < stage_durations[2] {
        return Value::Null;
    }
    let Some(exit) = choose_exit(
        from_analysis.unwrap_or(&Value::Null),
        &direct_plan,
        stage_durations[0],
    ) else {
        return Value::Null;
    };
    let lyric_link: Value = match opts.get("lyricLink") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => json!({"score": 0, "reasons": []}),
    };
    let score = predicted_score(&direct_plan, &climax, &lyric_link);
    let improvement = round_cue(score - direct_score(&direct_plan));
    let strong_lyric = to_number_opt(lyric_link.get("score"), 0.0) >= 0.65;
    let contrast_route =
        compatibility == "contrast" || route == "terminal-rescue" || route.contains("contrast");
    if improvement < 0.12 && !contrast_route && !strong_lyric {
        return Value::Null;
    }
    let fallback_timeline: Vec<Value> = match direct_plan.get("timeline") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let template = template_for(&direct_plan, &lyric_link);
    let rounded_bpm_from = round_cue_digits(bpm_from, 2);
    let rounded_bpm_to = round_cue_digits(bpm_to, 2);
    let climax_time_rounded = round_cue(climax_at);
    let climax_type_text = text_or_empty({
        let raw_type = climax.get("type").filter(|value| js_truthy(value));
        match raw_type {
            Some(value) => Some(value),
            None => climax.get("landingType").filter(|value| js_truthy(value)),
        }
    })
    .to_lowercase();
    let mix_start = round_cue(to_number_opt(exit.get("time"), 0.0));
    let mut reasons: Vec<Value> = vec![Value::String(if contrast_route {
        "contrast-route".to_string()
    } else {
        "score-improvement".to_string()
    })];
    reasons.push(Value::String(format!("trusted-{climax_type_text}")));
    if strong_lyric {
        reasons.push(Value::String("lyric-link".to_string()));
    }
    let timeline = build_timeline(
        template,
        bars,
        rounded_bpm_from,
        rounded_bpm_to,
        stage_durations,
        total_duration,
        climax_time_rounded,
        &fallback_timeline,
    );
    json!({
        "template": template,
        "bars": json_number(bars),
        "bpmFrom": json_number(rounded_bpm_from),
        "bpmTo": json_number(rounded_bpm_to),
        "climax": {
            "time": json_number(climax_time_rounded),
            "type": climax_type_text,
            "confidence": json_number(round_cue(to_number_opt(climax.get("confidence"), 0.0))),
        },
        "stageDurations": [
            json_number(stage_durations[0]),
            json_number(stage_durations[1]),
            json_number(stage_durations[2]),
        ],
        "totalDuration": json_number(total_duration),
        "mixStart": json_number(mix_start),
        "handoffAt": json_number(round_cue(to_number_opt(exit.get("time"), 0.0) + total_duration)),
        "predictedScore": json_number(score),
        "improvement": json_number(improvement),
        "lyricLinkScore": json_number(round_cue(to_number_opt(lyric_link.get("score"), 0.0))),
        "reasons": Value::Array(reasons),
        "fallbackTimeline": Value::Array(fallback_timeline),
        "timeline": Value::Array(timeline),
    })
}
