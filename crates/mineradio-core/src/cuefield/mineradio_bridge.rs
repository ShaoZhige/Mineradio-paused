//! `cuefield/mineradio-bridge.js` 的 Rust 复刻：把「缓存里的 beatmap entry」
//! 加工成完整的 cuefield 过渡计划。
//!
//! | JS | Rust |
//! |---|---|
//! | `planCuefieldTransitionFromCache(opts)` | [`plan_cuefield_transition_from_cache`] |
//! | `buildLiveTailEvidence(fromEntry, toEntry)` | [`build_live_tail_evidence`] |
//! | `readBeatMapCache` 注入 | [`BeatMapCache`] trait |
//!
//! 语义要点（逐条对齐 JS）：
//! - 缓存读取是同步注入：JS 的 `readBeatMapCache` 在这里换成
//!   [`BeatMapCache::read`]；条目缺失或 `entry.map` 假值时 JS 抛
//!   `BEATMAP_CACHE_MISS:<key>`，Rust 侧是 `Err("BEATMAP_CACHE_MISS:<key>")`
//!   （错误串与 JS `error.message` 逐字一致，`code` 由 `:` 前缀表达）。
//! - `Number(x) || 0`、`Math.max/min/round`、`??` 与 `||` 的区别、`String(x)`
//!   都走 [`crate::js`] 的助手；`NaN` 一律经 [`crate::js::json_number`] 落成
//!   JSON `null`（对齐 `JSON.stringify(NaN)`）。
//! - 属性「不存在」（`undefined`）在 `serde_json::Value` 里是**缺键**，与显式
//!   `null` 不是一回事：JS 对象字面量里的 `undefined` 会在序列化时丢键，所以
//!   这里凡是 JS 可能得到 `undefined` 的组装点，都用 `if let Some(...)` 决定
//!   是否插键。
//! - 输出里数字的规范化（整数值写成整数）由 [`crate::js::json_number`] 负责，
//!   与其它 cuefield 模块一致。
//!
//! 路由层（`server.js` 的 `/api/cuefield/transition`）**没有**接入这里：
//! `exitBias` / `maxEntryTime` 在原 JS 的这个函数里根本没有被读取，因此这里
//! 也不处理（见报告）。

use serde_json::{json, Map, Value};

use crate::cuefield::adapter_mineradio::normalize_mineradio_beat_map;
use crate::cuefield::bridge_planner::{plan_bridge, trusted_climax};
use crate::cuefield::cue_profile::build_cue_profile;
use crate::cuefield::js_value::{
    and_prop, and_prop_opt, finite_or_null, max, min, number_or_nan, or_zero,
};
use crate::cuefield::lrc_anchors::parse_lrc;
use crate::cuefield::planner_contracts::resolve_listening_floor;
use crate::cuefield::section_candidates::analyze_section_candidates;
use crate::cuefield::structure_map::build_structure_map;
use crate::cuefield::transition_artifact::build_transition_artifact;
use crate::cuefield::transition_window_planner::choose_transition_window;
use crate::js::{
    js_assign_into, js_len, js_round, js_string, js_trim, js_truncate, js_truthy, json_number,
};

/// `BOUNDARY_SOURCE_LABELS`：`normalizeBoundaryEvidence` 允许的来源标签。
const BOUNDARY_SOURCE_LABELS: [&str; 6] = [
    "audio-envelope",
    "spectral-change",
    "beat-grid",
    "lyric",
    "section",
    "stem",
];

/// `['ended', 'active', 'unknown', 'inactive']`：人声状态白名单。
const VOCAL_STATES: [&str; 4] = ["ended", "active", "unknown", "inactive"];

/// JS 里注入的 `readBeatMapCache(key)`，同步返回 beatmap entry（或 `null`）。
pub trait BeatMapCache {
    fn read(&self, key: &str) -> Option<Value>;
}

/// `buildLiveTailEvidence(fromEntry, toEntry)` 的导出形态：
/// `args = { fromEntry, toEntry }`（JS 的两个位置参数在这里收成一个对象）。
pub fn build_live_tail_evidence(args: &Value) -> Value {
    let from_entry = args.get("fromEntry").unwrap_or(&Value::Null);
    let to_entry = args.get("toEntry").unwrap_or(&Value::Null);
    build_live_tail_evidence_entries(from_entry, to_entry)
}

/// `planCuefieldTransitionFromCache(opts)`：`args` 就是路由 body 形状；
/// 路由层的 clamp 由调用方负责（本函数只做 JS 函数自己的默认值处理）。
pub fn plan_cuefield_transition_from_cache(
    cache: &dyn BeatMapCache,
    args: &Value,
) -> Result<Value, String> {
    let from_key = key_text(args.get("fromKey"));
    let to_key = key_text(args.get("toKey"));
    if from_key.is_empty() || to_key.is_empty() {
        return Err("CUEFIELD_CACHE_KEYS_REQUIRED".to_string());
    }
    let from_entry = entry_from_cache(cache, &from_key)?;
    let to_entry = entry_from_cache(cache, &to_key)?;
    let mut from = analyze_cache_entry(&from_entry, &from_key, args.get("fromLrc"));
    let to = analyze_cache_entry(&to_entry, &to_key, args.get("toLrc"));

    let cue_duration = number_or_nan(and_prop_opt(from.get("cueProfile"), "duration"));
    let duration = max(0.0, or_zero(cue_duration));
    let structural_floor =
        resolve_listening_floor(from.get("structureMap").unwrap_or(&Value::Null), duration);
    let requested_floor = finite_or_null(args.get("minimumListenUntil"));
    let listen_floor = match requested_floor {
        None => structural_floor,
        Some(requested) => max(structural_floor, max(0.0, min(duration, requested))),
    };
    if let Some(Value::Object(structure)) = from.get_mut("structureMap") {
        structure.insert("protectedUntil".to_string(), json_number(listen_floor));
    }

    let recent_recipes = normalize_recent_recipes(args.get("recentRecipes"));
    let cadence_fallback_enabled = is_true(args.get("enableCadenceFallback"));
    let mut base_window_options = Map::new();
    base_window_options.insert("recentRecipes".to_string(), recent_recipes.clone());
    base_window_options.insert(
        "enableCleanBoundary".to_string(),
        Value::Bool(is_true(args.get("enableCleanBoundary"))),
    );
    base_window_options.insert(
        "enableCadenceFallback".to_string(),
        Value::Bool(cadence_fallback_enabled),
    );
    if cadence_fallback_enabled {
        base_window_options.insert(
            "boundaryEvidence".to_string(),
            normalize_boundary_evidence(args.get("boundaryEvidence")),
        );
        base_window_options.insert(
            "tailEvidence".to_string(),
            normalize_tail_evidence(args.get("tailEvidence")),
        );
    }

    let mut window_plan = choose_transition_window(&from, &to, &Value::Object(base_window_options));
    let mut live_end_crossfade_diagnostics: Option<Value> = None;
    if is_true(args.get("enableLiveEndCrossfadeFallback")) && !cadence_fallback_enabled {
        if trusted_executable_window_plan(&window_plan) {
            live_end_crossfade_diagnostics = Some(json!({
                "mode": "preserved-current-plan",
                "duration": Value::Null,
                "preRollDuration": Value::Null,
                "evidenceConfidence": Value::Null,
                "failureCode": "",
            }));
        } else {
            let tail_evidence = build_live_tail_evidence_entries(&from_entry, &to_entry);
            if !js_truthy(&tail_evidence) {
                live_end_crossfade_diagnostics = Some(json!({
                    "mode": "",
                    "duration": Value::Null,
                    "preRollDuration": Value::Null,
                    "evidenceConfidence": Value::Null,
                    "failureCode": "EDGE_EVIDENCE_UNAVAILABLE",
                }));
            } else {
                let fallback_plan = choose_transition_window(
                    &from,
                    &to,
                    &json!({
                        "recentRecipes": recent_recipes.clone(),
                        "enableCadenceFallback": true,
                        "boundaryEvidence": [],
                        "tailEvidence": tail_evidence.clone(),
                    }),
                );
                if valid_live_end_crossfade_window(&fallback_plan) {
                    window_plan = fallback_plan;
                    let fallback_chosen = window_plan.get("chosen").unwrap_or(&Value::Null);
                    live_end_crossfade_diagnostics = Some(json!({
                        "mode": "end-of-track-crossfade",
                        "duration": numeric_or_null(and_prop_opt(
                            and_prop_opt(Some(fallback_chosen), "cadenceFallback"),
                            "crossfadeDuration",
                        )),
                        "preRollDuration": numeric_or_null(fallback_chosen.get("preRollDuration")),
                        "evidenceConfidence": tail_evidence.get("confidence").cloned().unwrap_or(Value::Null),
                        "failureCode": "",
                    }));
                } else {
                    live_end_crossfade_diagnostics = Some(json!({
                        "mode": "",
                        "duration": Value::Null,
                        "preRollDuration": Value::Null,
                        "evidenceConfidence": tail_evidence.get("confidence").cloned().unwrap_or(Value::Null),
                        "failureCode": "UNEXPECTED_FALLBACK_RECIPE",
                    }));
                }
            }
        }
    }

    let selected_value = window_plan
        .get("chosen")
        .cloned()
        .unwrap_or_else(empty_object);
    let selected = if js_truthy(&selected_value) {
        selected_value
    } else {
        empty_object()
    };
    let section_choice = object_or_empty(selected.get("sectionChoice"));
    let recipe_candidate = object_or_empty(selected.get("recipeCandidate"));
    let policy = first_truthy(&[window_plan.get("policy"), selected.get("policy")])
        .cloned()
        .unwrap_or_else(empty_object);
    let chosen_score = first_non_nullish(&[
        section_choice.get("score"),
        selected.get("score"),
        recipe_candidate.get("score"),
    ])
    .cloned()
    .unwrap_or_else(|| json!(0));
    let clean_boundary = compact_clean_boundary_diagnostics(&selected, &recipe_candidate);
    let cadence_fallback = compact_cadence_fallback(selected.get("cadenceFallback"));

    let mut chosen_map = Map::new();
    js_assign_into(&mut chosen_map, &section_choice);
    chosen_map.insert(
        "recipe".to_string(),
        Value::String(
            first_truthy(&[section_choice.get("recipe"), recipe_candidate.get("recipe")])
                .map(js_string)
                .unwrap_or_else(|| "honest-start-fallback".to_string()),
        ),
    );
    chosen_map.insert("score".to_string(), chosen_score.clone());
    let evaluation = match section_choice.get("evaluation") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => json!({
            "score": chosen_score.clone(),
            "tier": "weak",
            "risks": match selected.get("rejectionReasons") {
                Some(value) if js_truthy(value) => value.clone(),
                _ => json!([]),
            },
        }),
    };
    chosen_map.insert("evaluation".to_string(), evaluation);
    chosen_map.insert(
        "exit".to_string(),
        compact_transition_point(selected.get("exit")),
    );
    chosen_map.insert(
        "entry".to_string(),
        compact_transition_point(selected.get("entry")),
    );
    chosen_map.insert(
        "protectedUntil".to_string(),
        and_prop_opt(from.get("structureMap"), "protectedUntil")
            .cloned()
            .unwrap_or(Value::Null),
    );
    insert_cloned(
        &mut chosen_map,
        "transitionRecipe",
        recipe_candidate.get("recipe"),
    );
    insert_cloned(&mut chosen_map, "timeline", selected.get("timeline"));
    chosen_map.insert("recipeCandidate".to_string(), recipe_candidate.clone());
    for key in [
        "effectiveSourceEnd",
        "mixStart",
        "handoffAt",
        "audibleOverlap",
        "preRollDuration",
        "exitRatio",
        "energyContinuity",
        "grooveContinuity",
        "tempoCompatibility",
    ] {
        insert_cloned(&mut chosen_map, key, selected.get(key));
    }
    chosen_map.insert(
        "localMusicalEvidence".to_string(),
        match selected.get("localMusicalEvidence") {
            Some(value) if js_truthy(value) => value.clone(),
            _ => Value::Null,
        },
    );
    chosen_map.insert(
        "rejectionReasons".to_string(),
        match selected.get("rejectionReasons") {
            Some(value) if js_truthy(value) => value.clone(),
            _ => json!([]),
        },
    );
    let mut policy_map = Map::new();
    js_assign_into(&mut policy_map, &policy);
    policy_map.insert(
        "preferredExitRange".to_string(),
        array_slice_or_empty(policy.get("preferredExitRange"), 2),
    );
    policy_map.insert(
        "reasons".to_string(),
        array_slice_or_empty(policy.get("reasons"), 4),
    );
    policy_map.insert(
        "metrics".to_string(),
        match policy.get("metrics") {
            Some(value) if js_truthy(value) => {
                let mut metrics = Map::new();
                js_assign_into(&mut metrics, value);
                Value::Object(metrics)
            }
            _ => empty_object(),
        },
    );
    chosen_map.insert("policy".to_string(), Value::Object(policy_map));
    chosen_map.insert(
        "rescueClass".to_string(),
        Value::String(compact_string(selected.get("rescueClass"), 1)),
    );
    chosen_map.insert(
        "rescueReason".to_string(),
        Value::String(compact_string(selected.get("rescueReason"), 40)),
    );
    chosen_map.insert(
        "routeFallbackUsed".to_string(),
        Value::Bool(matches!(
            selected.get("routeFallbackUsed"),
            Some(Value::Bool(true))
        )),
    );
    chosen_map.insert(
        "technicalFailure".to_string(),
        Value::Bool(matches!(
            selected.get("technicalFailure"),
            Some(Value::Bool(true))
        )),
    );
    chosen_map.insert(
        "errorCode".to_string(),
        Value::String(compact_string(selected.get("errorCode"), 80)),
    );
    if js_truthy(&clean_boundary) {
        chosen_map.insert("cleanBoundary".to_string(), clean_boundary);
    }
    if js_truthy(&cadence_fallback) {
        chosen_map.insert("cadenceFallback".to_string(), cadence_fallback.clone());
    }
    let mut chosen = Value::Object(chosen_map);

    let from_lrc_lines = parse_maybe_lrc(args.get("fromLrc"));
    let to_lrc_lines = parse_maybe_lrc(args.get("toLrc"));
    let climax = trusted_climax(&to);
    let mut lyric_args = Map::new();
    lyric_args.insert("fromLines".to_string(), from_lrc_lines);
    lyric_args.insert("toLines".to_string(), to_lrc_lines);
    let exit_time = match chosen.get("exit") {
        Some(value) if js_truthy(value) => value.get("time").cloned(),
        _ => Some(Value::Null),
    };
    if let Some(exit_time) = exit_time {
        lyric_args.insert("exitTime".to_string(), exit_time);
    }
    let climax_time = if js_truthy(&climax) {
        match climax.get("start") {
            Some(start) if !start.is_null() => Some(start.clone()),
            _ => climax.get("time").cloned(),
        }
    } else {
        Some(Value::Null)
    };
    if let Some(climax_time) = climax_time {
        lyric_args.insert("climaxTime".to_string(), climax_time);
    }
    lyric_args.insert("vocalOverlapSec".to_string(), json!(0));
    let lyric_link = score_lyric_link_value(&Value::Object(lyric_args));

    let synthetic_bridge_enabled =
        is_true(args.get("syntheticBridgeEnabled")) && !cadence_fallback_enabled;
    let bridge: Option<Value> = if !synthetic_bridge_enabled
        || matches!(chosen.get("technicalFailure"), Some(Value::Bool(true)))
    {
        None
    } else {
        let planned = plan_bridge(&json!({
            "fromAnalysis": from.clone(),
            "toAnalysis": to.clone(),
            "directPlan": chosen.clone(),
            "lyricLink": lyric_link.clone(),
        }));
        if js_truthy(&planned) {
            Some(planned)
        } else {
            None
        }
    };
    if let Some(bridge) = &bridge {
        chosen = apply_bridge_plan(&chosen, bridge, &from);
    }

    let structure_source = if from
        .get("structureMap")
        .and_then(|structure| structure.get("structureSource"))
        .and_then(Value::as_str)
        == Some("lyric+beat")
        && to
            .get("structureMap")
            .and_then(|structure| structure.get("structureSource"))
            .and_then(Value::as_str)
            == Some("lyric+beat")
    {
        "lyric+beat"
    } else {
        "beat-only"
    };
    let technical_failure = matches!(chosen.get("technicalFailure"), Some(Value::Bool(true)));
    let mut diagnostics =
        transition_diagnostics(&from, &to, &window_plan, &chosen, structure_source);
    if let Some(diagnostics_map) = diagnostics.as_object_mut() {
        diagnostics_map.insert(
            "lyricLinkScore".to_string(),
            numeric_or_null(lyric_link.get("score")),
        );
        diagnostics_map.insert(
            "lyricLinkReasons".to_string(),
            array_slice_or_empty(lyric_link.get("reasons"), 4),
        );
        diagnostics_map.insert("bridgeSelected".to_string(), Value::Bool(bridge.is_some()));
        diagnostics_map.insert(
            "syntheticBridgeEnabled".to_string(),
            Value::Bool(synthetic_bridge_enabled),
        );
        match &bridge {
            Some(bridge) => {
                if let Some(template) = bridge.get("template") {
                    diagnostics_map.insert("bridgeTemplate".to_string(), template.clone());
                }
                if let Some(bars) = bridge.get("bars") {
                    diagnostics_map.insert("bridgeBars".to_string(), bars.clone());
                }
            }
            None => {
                diagnostics_map.insert("bridgeTemplate".to_string(), json!(""));
                diagnostics_map.insert("bridgeBars".to_string(), Value::Null);
            }
        }
        diagnostics_map.insert("cadenceFallback".to_string(), cadence_fallback);
        if let Some(live) = live_end_crossfade_diagnostics {
            diagnostics_map.insert("liveEndCrossfade".to_string(), live);
        }
    }

    let mut artifact_args = Map::new();
    artifact_args.insert("from".to_string(), from.clone());
    artifact_args.insert("to".to_string(), to.clone());
    artifact_args.insert("chosen".to_string(), chosen.clone());
    if let Some(version) = args.get("version") {
        artifact_args.insert("version".to_string(), version.clone());
    }
    let artifact = build_transition_artifact(&Value::Object(artifact_args));

    let mut result = Map::new();
    result.insert("ok".to_string(), Value::Bool(!technical_failure));
    if technical_failure {
        let error = match chosen.get("errorCode") {
            Some(Value::String(text)) if !text.is_empty() => text.clone(),
            Some(value) if js_truthy(value) => js_string(value),
            _ => "CUEFIELD_TECHNICAL_FAILURE".to_string(),
        };
        result.insert("error".to_string(), Value::String(error));
    }
    result.insert("from".to_string(), compact_analysis_summary(Some(&from)));
    result.insert("to".to_string(), compact_analysis_summary(Some(&to)));
    result.insert("chosen".to_string(), chosen);
    result.insert("artifact".to_string(), artifact);
    if let Some(candidates) = window_plan.get("candidates") {
        result.insert("candidates".to_string(), candidates.clone());
    }
    if let Some(rejected) = window_plan.get("rejected") {
        result.insert("rejected".to_string(), rejected.clone());
    }
    result.insert("diagnostics".to_string(), diagnostics);
    Ok(Value::Object(result))
}

// ---------------------------------------------------------------------------
// 小工具（对应 JS 顶部的 helper）
// ---------------------------------------------------------------------------

fn empty_object() -> Value {
    Value::Object(Map::new())
}

/// JS 的 `x || {}`（假值换成空对象）。
fn object_or_empty(value: Option<&Value>) -> Value {
    match value {
        Some(value) if js_truthy(value) => value.clone(),
        _ => empty_object(),
    }
}

/// JS 的 `values.map(...)` 里「第一个真值」，找不到返回 `None`（`undefined`）。
fn first_truthy<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|value| js_truthy(value))
}

/// JS 的 `a ?? b ?? c`：只跳过 `null` / `undefined`，保留 `0`、`''`、`false`。
fn first_non_nullish<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|value| !value.is_null())
}

/// `finiteOrNull(value)` 的 `Value` 版本：保留 `null` 形态。
fn numeric_or_null(value: Option<&Value>) -> Value {
    finite_or_null(value)
        .map(json_number)
        .unwrap_or(Value::Null)
}

/// JS 的 `x == null ? '' : String(x)`。
fn null_to_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_string(value),
    }
}

/// JS 的 `String(x || '')`。
fn text_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(value) if js_truthy(value) => js_string(value),
        _ => String::new(),
    }
}

/// JS 的 `String(x)`，缺失属性按 `undefined` 处理。
fn js_string_of(value: Option<&Value>) -> String {
    match value {
        Some(value) => js_string(value),
        None => "undefined".to_string(),
    }
}

fn is_true(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
}

fn is_plain_object(value: &Value) -> bool {
    matches!(value, Value::Object(_))
}

/// `compactString(value, maxLength)`：`String(value == null ? '' : value).trim()`
/// 后按 UTF-16 截断。
fn compact_string(value: Option<&Value>, max_length: usize) -> String {
    let text = null_to_empty(value);
    let trimmed = js_trim(&text);
    js_truncate(trimmed, max_length)
}

/// `compactCount(value)`：`Math.max(0, Math.min(24, Math.round(Number(value))))`，
/// 非有限值返回 0。
fn compact_count_value(value: Option<&Value>) -> Value {
    let number = number_or_nan(value);
    if number.is_finite() {
        json_number(max(0.0, min(24.0, js_round(number))))
    } else {
        json!(0)
    }
}

/// JS 的 `.length`：数组/字符串取长度，对象读 `length` 属性。
fn length_of(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::Array(items)) => Some(json!(items.len())),
        Some(Value::String(text)) => Some(json!(js_len(text))),
        Some(Value::Object(map)) => map.get("length").cloned(),
        _ => None,
    }
}

/// 对应 `compactCount((x || []).length)`。
fn compact_length_count(value: Option<&Value>) -> Value {
    let length = if value.map(js_truthy).unwrap_or(false) {
        length_of(value)
    } else {
        Some(json!(0))
    };
    compact_count_value(length.as_ref())
}

/// `normalizeRecentRecipes(value)`：字符串 → trim/截 80 → 丢空 → `slice(-2)`。
fn normalize_recent_recipes(value: Option<&Value>) -> Value {
    let mut recipes: Vec<Value> = Vec::new();
    if let Some(Value::Array(items)) = value {
        for item in items {
            if let Value::String(text) = item {
                let compact = compact_string(Some(&Value::String(text.clone())), 80);
                if !compact.is_empty() {
                    recipes.push(Value::String(compact));
                }
            }
        }
    }
    let start = recipes.len().saturating_sub(2);
    Value::Array(recipes.split_off(start))
}

/// `compactNumericFields(source, fields)`：只写入 `finiteOrNull` 非 `null` 的字段。
fn compact_numeric_fields(source: Option<&Value>, fields: &[&str]) -> Map<String, Value> {
    let mut result = Map::new();
    for field in fields {
        if let Some(number) = finite_or_null(and_prop_opt(source, field)) {
            result.insert((*field).to_string(), json_number(number));
        }
    }
    result
}

fn vocal_state(value: Option<&Value>) -> String {
    let text = js_string_of(value);
    if VOCAL_STATES.contains(&text.as_str()) {
        text
    } else {
        "unknown".to_string()
    }
}

/// `(Array.isArray(item.sources) ? item.sources : []).map(...)`：trim+小写、
/// 只留白名单、按首次出现去重、最多 5 个。
fn boundary_sources(value: Option<&Value>) -> Value {
    let mut result: Vec<Value> = Vec::new();
    if let Some(Value::Array(items)) = value {
        for item in items {
            let label = js_trim(&text_or_empty(Some(item))).to_lowercase();
            if BOUNDARY_SOURCE_LABELS.contains(&label.as_str())
                && !result
                    .iter()
                    .any(|existing| matches!(existing, Value::String(text) if *text == label))
            {
                result.push(Value::String(label));
                if result.len() >= 5 {
                    break;
                }
            }
        }
    }
    Value::Array(result)
}

/// `normalizeBoundaryEvidence(value)`。
fn normalize_boundary_evidence(value: Option<&Value>) -> Value {
    let items: Vec<&Value> = match value {
        Some(Value::Array(items)) => items.iter().collect(),
        _ => Vec::new(),
    };
    let mut result: Vec<Value> = Vec::new();
    for item in items
        .into_iter()
        .filter(|item| js_truthy(item) && is_plain_object(item))
        .take(16)
    {
        let mut entry = compact_numeric_fields(
            Some(item),
            &[
                "time",
                "audioBoundaryDistance",
                "barBoundaryDistance",
                "levelBeforeDb",
                "levelAfterDb",
                "levelDropDb",
                "spectralChange",
                "sustainRatio",
                "silenceAfterMs",
                "silenceAfterDb",
                "confidence",
            ],
        );
        entry.insert(
            "vocalState".to_string(),
            Value::String(vocal_state(item.get("vocalState"))),
        );
        entry.insert("sources".to_string(), boundary_sources(item.get("sources")));
        result.push(Value::Object(entry));
    }
    Value::Array(result)
}

/// `normalizeTailEvidence(value)`。
fn normalize_tail_evidence(value: Option<&Value>) -> Value {
    let source: Option<&Value> = value.filter(|value| is_plain_object(value));
    let mut result = compact_numeric_fields(
        source,
        &[
            "audibleEnd",
            "containerEnd",
            "toAudibleStart",
            "requestedDuration",
            "confidence",
        ],
    );
    result.insert(
        "fromVocalState".to_string(),
        Value::String(vocal_state(
            source.and_then(|source| source.get("fromVocalState")),
        )),
    );
    result.insert(
        "toVocalState".to_string(),
        Value::String(vocal_state(
            source.and_then(|source| source.get("toVocalState")),
        )),
    );
    Value::Object(result)
}

/// `compactCadenceFallback(value)`：非普通对象返回 `null`。
fn compact_cadence_fallback(value: Option<&Value>) -> Value {
    let Some(value) = value.filter(|value| is_plain_object(value)) else {
        return Value::Null;
    };
    let reasons: Vec<Value> = match value.get("reasons") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|reason| compact_string(Some(reason), 96))
            .filter(|text| !text.is_empty())
            .take(4)
            .map(Value::String)
            .collect(),
        _ => Vec::new(),
    };
    json!({
        "mode": compact_string(value.get("mode"), 32),
        "confidence": numeric_or_null(value.get("confidence")),
        "reasons": Value::Array(reasons),
        "crossfadeDuration": numeric_or_null(value.get("crossfadeDuration")),
        "audibleEnd": numeric_or_null(value.get("audibleEnd")),
        "containerEnd": numeric_or_null(value.get("containerEnd")),
        "bSourceAt": numeric_or_null(value.get("bSourceAt")),
        "bPreRollDuration": numeric_or_null(value.get("bPreRollDuration")),
    })
}

/// `compactTrack(track = {})`。
fn compact_track(track: Option<&Value>) -> Value {
    let track = track.filter(|value| is_plain_object(value));
    json!({
        "id": compact_string(track.and_then(|track| track.get("id")), 120),
        "title": compact_string(track.and_then(|track| track.get("title")), 160),
        "artist": compact_string(track.and_then(|track| track.get("artist")), 160),
        "duration": numeric_or_null(track.and_then(|track| track.get("duration"))),
    })
}

/// `compactStructureMap(structureMap = {})`。
fn compact_structure_map(structure_map: Option<&Value>) -> Value {
    let structure_map = structure_map.filter(|value| is_plain_object(value));
    json!({
        "structureSource": compact_string(structure_map.and_then(|map| map.get("structureSource")), 24),
        "structureConfidence": numeric_or_null(structure_map.and_then(|map| map.get("structureConfidence"))),
        "protectedUntil": numeric_or_null(structure_map.and_then(|map| map.get("protectedUntil"))),
        "exitCandidateCount": compact_length_count(structure_map.and_then(|map| map.get("exitCandidates"))),
        "entryCandidateCount": compact_length_count(structure_map.and_then(|map| map.get("entryCandidates"))),
        "exitCandidates": compact_transition_candidates(
            structure_map.and_then(|map| map.get("exitCandidates")),
            8,
        ),
        "entryCandidates": compact_transition_candidates(
            structure_map.and_then(|map| map.get("entryCandidates")),
            6,
        ),
    })
}

/// `compactAnalysisSummary(analysis = {})`。
fn compact_analysis_summary(analysis: Option<&Value>) -> Value {
    let analysis = analysis.filter(|value| is_plain_object(value));
    json!({
        "track": compact_track(analysis.and_then(|analysis| analysis.get("track"))),
        "structureMap": compact_structure_map(
            analysis.and_then(|analysis| analysis.get("structureMap"))
        ),
    })
}

/// `compactTransitionPoint(point)`：假值返回 `null`。
fn compact_transition_point(point: Option<&Value>) -> Value {
    match point {
        Some(point) if js_truthy(point) => json!({
            "type": compact_string(point.get("type"), 32),
            "role": compact_string(point.get("role"), 16),
            "source": compact_string(point.get("source"), 24),
            "time": numeric_or_null(point.get("time")),
            "confidence": numeric_or_null(point.get("confidence")),
            "playFrom": numeric_or_null(point.get("playFrom")),
            "landingAt": numeric_or_null(point.get("landingAt")),
            "landingType": compact_string(point.get("landingType"), 32),
        }),
        _ => Value::Null,
    }
}

/// `compactTransitionCandidates(candidates, limit)`。
fn compact_transition_candidates(candidates: Option<&Value>, limit: usize) -> Value {
    let items = match candidates {
        Some(Value::Array(items)) => items,
        _ => return json!([]),
    };
    Value::Array(
        items
            .iter()
            .take(limit)
            .map(|item| compact_transition_point(Some(item)))
            .filter(js_truthy)
            .collect(),
    )
}

/// `compactCleanBoundaryDiagnostics(selected, recipeCandidate)`。
fn compact_clean_boundary_diagnostics(selected: &Value, recipe_candidate: &Value) -> Value {
    let is_clean = matches!(
        recipe_candidate.get("recipe"),
        Some(Value::String(recipe)) if recipe == "clean-boundary-handoff"
    );
    if !is_clean {
        return Value::Null;
    }
    let anchors = object_or_empty(recipe_candidate.get("anchors"));
    let window = object_or_empty(recipe_candidate.get("window"));
    let exit = object_or_empty(selected.get("exit"));
    let entry = object_or_empty(selected.get("entry"));
    let variant = first_truthy(&[recipe_candidate.get("variant"), window.get("variant")]);
    let incoming_type = first_truthy(&[entry.get("landingType"), entry.get("type")]);
    json!({
        "variant": compact_string(variant, 32),
        "outgoingBoundaryType": compact_string(exit.get("type"), 32),
        "incomingBoundaryType": compact_string(incoming_type, 32),
        "aDownbeatOffset": numeric_or_null(anchors.get("aDownbeatOffset")),
        "bDownbeatOffset": numeric_or_null(anchors.get("bDownbeatOffset")),
        "landingError": numeric_or_null(window.get("landingError")),
        "aOnlyTailDuration": numeric_or_null(window.get("aOnlyTailDuration")),
        "breathDuration": numeric_or_null(window.get("breathDuration")),
        "actualTwoDeckOverlap": numeric_or_null(window.get("actualTwoDeckOverlap")),
    })
}

/// `compactBridgePlan(plan)`：假值返回 `null`。
fn compact_bridge_plan(plan: Option<&Value>) -> Value {
    let Some(plan) = plan.filter(|plan| js_truthy(plan)) else {
        return Value::Null;
    };
    let stage_durations: Vec<Value> = match plan.get("stageDurations") {
        Some(Value::Array(items)) => items
            .iter()
            .take(3)
            .map(|item| numeric_or_null(Some(item)))
            .collect(),
        _ => Vec::new(),
    };
    let reasons: Vec<Value> = match plan.get("reasons") {
        Some(Value::Array(items)) => items
            .iter()
            .take(4)
            .map(|reason| Value::String(compact_string(Some(reason), 40)))
            .collect(),
        _ => Vec::new(),
    };
    let climax = match plan.get("climax") {
        Some(climax) if js_truthy(climax) => json!({
            "time": numeric_or_null(climax.get("time")),
            "type": compact_string(climax.get("type"), 16),
            "confidence": numeric_or_null(climax.get("confidence")),
        }),
        _ => Value::Null,
    };
    json!({
        "template": compact_string(plan.get("template"), 32),
        "bars": numeric_or_null(plan.get("bars")),
        "bpmFrom": numeric_or_null(plan.get("bpmFrom")),
        "bpmTo": numeric_or_null(plan.get("bpmTo")),
        "climax": climax,
        "stageDurations": Value::Array(stage_durations),
        "totalDuration": numeric_or_null(plan.get("totalDuration")),
        "predictedScore": numeric_or_null(plan.get("predictedScore")),
        "improvement": numeric_or_null(plan.get("improvement")),
        "lyricLinkScore": numeric_or_null(plan.get("lyricLinkScore")),
        "reasons": Value::Array(reasons),
    })
}

/// `minimumFiniteOrNull(...values)`。
fn minimum_finite_or_null(values: &[Option<&Value>]) -> Value {
    let numbers: Vec<f64> = values
        .iter()
        .filter_map(|value| finite_or_null(*value))
        .collect();
    match numbers.first() {
        Some(&first) => {
            let minimum = numbers
                .iter()
                .skip(1)
                .fold(first, |left, &right| min(left, right));
            json_number(minimum)
        }
        None => Value::Null,
    }
}

/// `boundedNumber(value, min, max, fallback = 0)`。
fn bounded_number(value: Option<&Value>, lower: f64, upper: f64, fallback: f64) -> f64 {
    match finite_or_null(value) {
        None => fallback,
        Some(number) => max(lower, min(upper, number)),
    }
}

/// `compactShadowSide(profile)`。
fn compact_shadow_side(profile: Option<&Value>) -> Value {
    let shadow = object_or_empty(and_prop_opt(profile, "shadow"));
    let phrase = object_or_empty(shadow.get("phrase"));
    let tempo = object_or_empty(shadow.get("tempo"));
    let downbeat = object_or_empty(shadow.get("downbeat"));
    let loudness = object_or_empty(shadow.get("loudness"));
    let selected_bars_raw = number_or_nan(phrase.get("selectedBars"));
    let selected_bars = if [4.0, 8.0, 16.0, 32.0].contains(&selected_bars_raw) {
        selected_bars_raw
    } else {
        8.0
    };
    json!({
        "phrase": {
            "selectedBars": json_number(selected_bars),
            "offsetBars": json_number(js_round(bounded_number(phrase.get("offsetBars"), 0.0, 31.0, 0.0))),
            "confidence": json_number(bounded_number(phrase.get("confidence"), 0.0, 1.0, 0.0)),
            "candidateCount": json_number(js_round(bounded_number(phrase.get("candidateCount"), 0.0, 128.0, 0.0))),
            "stable": matches!(phrase.get("stable"), Some(Value::Bool(true))),
        },
        "tempo": {
            "medianStep": numeric_or_null(tempo.get("medianStep")),
            "localBpm": numeric_or_null(tempo.get("localBpm")),
            "driftRatio": numeric_or_null(tempo.get("driftRatio")),
            "confidence": json_number(bounded_number(tempo.get("confidence"), 0.0, 1.0, 0.0)),
            "stable": matches!(tempo.get("stable"), Some(Value::Bool(true))),
        },
        "downbeat": {
            "confidence": json_number(bounded_number(downbeat.get("confidence"), 0.0, 1.0, 0.0)),
            "phaseErrorMs": numeric_or_null(downbeat.get("phaseErrorMs")),
            "stable": matches!(downbeat.get("stable"), Some(Value::Bool(true))),
        },
        "loudness": {
            "available": matches!(loudness.get("available"), Some(Value::Bool(true))),
            "shortTermLufs": numeric_or_null(loudness.get("shortTermLufs")),
            "truePeakDbtp": numeric_or_null(loudness.get("truePeakDbtp")),
            "reason": compact_string(loudness.get("reason"), 40),
        },
    })
}

/// `compactShadowPair(from, to)`。
fn compact_shadow_pair(from: &Value, to: &Value) -> Value {
    json!({
        "schema": "cuefield-shadow-v1",
        "from": compact_shadow_side(and_prop(from, "cueProfile")),
        "to": compact_shadow_side(and_prop(to, "cueProfile")),
    })
}

/// `credibleFirstHook(structureMap)`：返回可信 hook 段或 `null`。
fn credible_first_hook(structure_map: &Value) -> Option<Value> {
    let is_lyric_beat = matches!(
        structure_map.get("structureSource"),
        Some(Value::String(source)) if source == "lyric+beat"
    );
    if !is_lyric_beat {
        return None;
    }
    let sections = match structure_map.get("sections") {
        Some(Value::Array(items)) => items,
        _ => return None,
    };
    sections
        .iter()
        .find(|section| {
            js_truthy(section)
                && text_or_empty(section.get("type")).to_lowercase() == "hook"
                && number_or_nan(section.get("confidence")) >= 0.65
        })
        .cloned()
}

/// `transitionDiagnostics(from, to, windowPlan, chosen, structureSource)`。
fn transition_diagnostics(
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
// ---------------------------------------------------------------------------

fn key_text(value: Option<&Value>) -> String {
    js_trim(&text_or_empty(value)).to_string()
}

fn entry_from_cache(cache: &dyn BeatMapCache, key: &str) -> Result<Value, String> {
    match cache.read(key) {
        Some(entry) if entry.get("map").map(js_truthy).unwrap_or(false) => Ok(entry),
        _ => Err(format!("BEATMAP_CACHE_MISS:{key}")),
    }
}

/// `toTrack(entry, fallbackKey)`。
fn to_track(entry: &Value, fallback_key: &str) -> Value {
    let meta = object_or_empty(entry.get("meta"));
    let id = first_truthy(&[entry.get("key")])
        .map(js_string)
        .unwrap_or_else(|| fallback_key.to_string());
    let title = first_truthy(&[meta.get("title"), entry.get("title")])
        .map(js_string)
        .unwrap_or_else(|| fallback_key.to_string());
    let artist = first_truthy(&[meta.get("artist"), entry.get("artist")])
        .map(js_string)
        .unwrap_or_default();
    let duration = first_truthy(&[and_prop_opt(and_prop(entry, "map"), "duration")])
        .cloned()
        .unwrap_or_else(|| json!(0));
    json!({
        "id": id,
        "title": title,
        "artist": artist,
        "duration": duration,
    })
}

/// `parseMaybeLrc(value)`：`value ? parseLrc(String(value)) : []`。
fn parse_maybe_lrc(value: Option<&Value>) -> Value {
    match value {
        Some(value) if js_truthy(value) => {
            Value::Array(parse_lrc(&js_string(value)).into_iter().collect())
        }
        _ => json!([]),
    }
}

/// `normalizedFixture(entry, key)`。
fn normalized_fixture(entry: &Value, key: &str) -> Value {
    let track = to_track(entry, key);
    let entry_map = object_or_empty(entry.get("map"));
    let analysis = normalize_mineradio_beat_map(&track, &entry_map);
    let mut map = Map::new();
    js_assign_into(&mut map, &entry_map);
    if let Some(track_duration) = analysis
        .get("track")
        .and_then(|track| track.get("duration"))
    {
        map.insert("duration".to_string(), track_duration.clone());
    }
    let analysis_body = analysis.get("analysis");
    for (target, source) in [
        ("gridStep", "gridStep"),
        ("beats", "beats"),
        ("gridBeats", "gridBeats"),
    ] {
        if let Some(value) = analysis_body.and_then(|body| body.get(source)) {
            map.insert(target.to_string(), value.clone());
        }
    }
    json!({
        "track": track,
        "map": Value::Object(map),
    })
}

/// `analyzeCacheEntry(entry, key, lrcText)`。
fn analyze_cache_entry(entry: &Value, key: &str, lrc_text: Option<&Value>) -> Value {
    let fixture = normalized_fixture(entry, key);
    let lrc_lines = parse_maybe_lrc(lrc_text);
    let analysis = analyze_section_candidates(&json!({
        "fixture": fixture,
        "lrcLines": lrc_lines,
    }));
    let base_profile = build_cue_profile(&json!({
        "track": analysis.get("track").cloned().unwrap_or(Value::Null),
        "map": fixture.get("map").cloned().unwrap_or(Value::Null),
        "candidates": analysis.get("candidates").cloned().unwrap_or(Value::Null),
    }));
    let structure_map = build_structure_map(&json!({
        "profile": base_profile,
        "lrcLines": lrc_lines,
    }));
    let mut candidates: Vec<Value> = match analysis.get("candidates") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    for source in ["exitCandidates", "entryCandidates"] {
        if let Some(Value::Array(items)) = structure_map.get(source) {
            candidates.extend(items.iter().cloned());
        }
    }
    let fixture_map = fixture.get("map").cloned().unwrap_or_else(empty_object);
    let musical_profile = match fixture_map.get("musicalProfile") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => Value::Null,
    };
    let cue_profile = build_cue_profile(&json!({
        "track": analysis.get("track").cloned().unwrap_or(Value::Null),
        "map": fixture_map,
        "candidates": Value::Array(candidates.clone()),
    }));
    let mut result = Map::new();
    js_assign_into(&mut result, &analysis);
    result.insert("candidates".to_string(), Value::Array(candidates));
    result.insert("structureMap".to_string(), structure_map);
    result.insert("musicalProfile".to_string(), musical_profile);
    result.insert("cueProfile".to_string(), cue_profile);
    Value::Object(result)
}

// ---------------------------------------------------------------------------
// live tail / 窗口计划闸门
// ---------------------------------------------------------------------------

/// `cachedEdgeEvidence(entry)`：校验并收窄 `entry.map.edgeEvidence`。
fn cached_edge_evidence(entry: &Value) -> Option<Value> {
    let map = object_or_empty(entry.get("map"));
    let source = map
        .get("edgeEvidence")
        .filter(|value| is_plain_object(value))?;
    let duration = finite_or_null(map.get("duration"))?;
    let audible_start = finite_or_null(source.get("audibleStart"))?;
    let audible_end = finite_or_null(source.get("audibleEnd"))?;
    let container_end = finite_or_null(source.get("containerEnd"))?;
    let confidence = finite_or_null(source.get("confidence"))?;
    if duration <= 0.0
        || audible_start < 0.0
        || audible_start > 5.05
        || audible_end < audible_start
        || container_end <= 0.0
        || audible_end > container_end + 0.05
        || (container_end - duration).abs() > 0.5
        || !(0.5..=1.0).contains(&confidence)
    {
        return None;
    }
    Some(json!({
        "audibleStart": json_number(audible_start),
        "audibleEnd": json_number(min(audible_end, min(container_end, duration))),
        "containerEnd": json_number(min(container_end, duration)),
        "confidence": json_number(confidence),
    }))
}

/// `buildLiveTailEvidence(fromEntry, toEntry)`。
fn build_live_tail_evidence_entries(from_entry: &Value, to_entry: &Value) -> Value {
    let from = match cached_edge_evidence(from_entry) {
        Some(value) => value,
        None => return Value::Null,
    };
    let to = match cached_edge_evidence(to_entry) {
        Some(value) => value,
        None => return Value::Null,
    };
    let from_confidence = number_or_nan(from.get("confidence"));
    let to_confidence = number_or_nan(to.get("confidence"));
    json!({
        "audibleEnd": from.get("audibleEnd").cloned().unwrap_or(Value::Null),
        "containerEnd": from.get("containerEnd").cloned().unwrap_or(Value::Null),
        "toAudibleStart": to.get("audibleStart").cloned().unwrap_or(Value::Null),
        "requestedDuration": json_number(1.6),
        "fromVocalState": "unknown",
        "toVocalState": "unknown",
        "confidence": json_number(js_round(min(from_confidence, to_confidence) * 1000.0) / 1000.0),
    })
}

/// `trustedExecutableWindowPlan(windowPlan)`。
fn trusted_executable_window_plan(window_plan: &Value) -> bool {
    let chosen = object_or_empty(window_plan.get("chosen"));
    let recipe = text_or_empty(and_prop_opt(chosen.get("recipeCandidate"), "recipe"));
    let timeline = match chosen.get("timeline") {
        Some(Value::Array(items)) => items,
        _ => &Vec::new(),
    };
    let tier = text_or_empty(and_prop_opt(
        and_prop_opt(chosen.get("sectionChoice"), "evaluation"),
        "tier",
    ));
    let trusted_tier = ["magic", "usable", "usable_but_not_magic"].contains(&tier.as_str());
    !matches!(chosen.get("technicalFailure"), Some(Value::Bool(true)))
        && !recipe.is_empty()
        && recipe != "technical-failure"
        && recipe != "honest-start-fallback"
        && trusted_tier
        && timeline
            .iter()
            .any(|action| js_truthy(action) && action.get("op") == Some(&json!("handoff")))
}

/// `validLiveEndCrossfadeWindow(windowPlan)`。
fn valid_live_end_crossfade_window(window_plan: &Value) -> bool {
    let chosen = object_or_empty(window_plan.get("chosen"));
    let timeline = match chosen.get("timeline") {
        Some(Value::Array(items)) => items,
        _ => &Vec::new(),
    };
    let play: Vec<&Value> = timeline
        .iter()
        .filter(|action| {
            js_truthy(action)
                && action.get("deck") == Some(&json!("B"))
                && action.get("op") == Some(&json!("play"))
        })
        .collect();
    let duration = finite_or_null(
        chosen
            .get("cadenceFallback")
            .and_then(|cadence| cadence.get("crossfadeDuration")),
    );
    let signature_ok = matches!(
        chosen.get("recipeCandidate"),
        Some(Value::Object(recipe)) if matches!(
            recipe.get("recipe"),
            Some(Value::String(recipe)) if recipe == "end-of-track-crossfade"
        )
    );
    let Some(duration) = duration else {
        return false;
    };
    if !signature_ok
        || play.len() != 1
        || finite_or_null(play[0].get("at")) != Some(0.0)
        || duration <= 0.0
    {
        return false;
    }
    let Some(mix_start) = finite_or_null(chosen.get("mixStart")) else {
        return false;
    };
    let Some(handoff_at) = finite_or_null(chosen.get("handoffAt")) else {
        return false;
    };
    handoff_at > mix_start
}

// ---------------------------------------------------------------------------
// 组装辅助
// ---------------------------------------------------------------------------

fn insert_cloned(map: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        map.insert(key.to_string(), value.clone());
    }
}

/// `Array.isArray(value) ? value.slice(0, limit) : []`。
fn array_slice_or_empty(value: Option<&Value>, limit: usize) -> Value {
    match value {
        Some(Value::Array(items)) => Value::Array(items.iter().take(limit).cloned().collect()),
        _ => json!([]),
    }
}

/// `scoreLyricLink` 的调用（单独抽出便于锁定输入形状）。
fn score_lyric_link_value(options: &Value) -> Value {
    crate::cuefield::lyric_link::score_lyric_link(options)
}

/// `applyBridgePlan`：合成桥接选中后对 `chosen` 的覆盖组装。
fn apply_bridge_plan(direct_chosen: &Value, bridge: &Value, from: &Value) -> Value {
    let mut map = Map::new();
    js_assign_into(&mut map, direct_chosen);
    map.insert("recipe".to_string(), json!("synthetic-bridge"));
    map.insert("transitionRecipe".to_string(), json!("synthetic-bridge"));
    let mut recipe_candidate = Map::new();
    recipe_candidate.insert("recipe".to_string(), json!("synthetic-bridge"));
    if let Some(fallback_timeline) = bridge.get("fallbackTimeline") {
        recipe_candidate.insert("fallbackTimeline".to_string(), fallback_timeline.clone());
    }
    map.insert(
        "recipeCandidate".to_string(),
        Value::Object(recipe_candidate),
    );
    let predicted_score = bridge.get("predictedScore");
    if let Some(predicted_score) = predicted_score {
        map.insert("score".to_string(), predicted_score.clone());
    }
    let mut evaluation = Map::new();
    if let Some(predicted_score) = predicted_score {
        evaluation.insert("score".to_string(), predicted_score.clone());
    }
    let predicted_number = number_or_nan(predicted_score);
    evaluation.insert(
        "tier".to_string(),
        json!(if predicted_number >= 0.84 {
            "magic"
        } else {
            "usable"
        }),
    );
    evaluation.insert("risks".to_string(), json!([]));
    map.insert("evaluation".to_string(), Value::Object(evaluation));

    let mut exit = Map::new();
    if let Some(direct_exit) = direct_chosen.get("exit") {
        js_assign_into(&mut exit, direct_exit);
    }
    exit.insert("role".to_string(), json!("exit"));
    exit.insert("source".to_string(), json!("structure"));
    if let Some(mix_start) = bridge.get("mixStart") {
        exit.insert("time".to_string(), mix_start.clone());
    }
    map.insert("exit".to_string(), Value::Object(exit));

    let stage3 = match bridge.get("stageDurations") {
        Some(Value::Array(items)) => items.get(2).cloned(),
        _ => None,
    };
    let entry_time = bridge
        .get("climax")
        .and_then(|climax| climax.get("time"))
        .cloned();
    let mut entry = Map::new();
    if let Some(climax) = bridge.get("climax") {
        if let Some(climax_type) = climax.get("type") {
            entry.insert("type".to_string(), climax_type.clone());
            entry.insert("landingType".to_string(), climax_type.clone());
        }
        if let Some(confidence) = climax.get("confidence") {
            entry.insert("confidence".to_string(), confidence.clone());
        }
    }
    entry.insert("role".to_string(), json!("entry"));
    entry.insert("source".to_string(), json!("bridge"));
    if let Some(entry_time) = &entry_time {
        entry.insert("time".to_string(), entry_time.clone());
        entry.insert("landingAt".to_string(), entry_time.clone());
    }
    let play_from = max(
        0.0,
        number_or_nan(entry_time.as_ref()) - number_or_nan(stage3.as_ref()),
    );
    entry.insert("playFrom".to_string(), json_number(play_from));
    map.insert("entry".to_string(), Value::Object(entry));

    insert_cloned(&mut map, "timeline", bridge.get("timeline"));
    insert_cloned(&mut map, "mixStart", bridge.get("mixStart"));
    insert_cloned(&mut map, "handoffAt", bridge.get("handoffAt"));
    map.insert("audibleOverlap".to_string(), json!(0));
    insert_cloned(&mut map, "preRollDuration", stage3.as_ref());
    let cue_duration = number_or_nan(and_prop_opt(from.get("cueProfile"), "duration"));
    let mix_start = number_or_nan(bridge.get("mixStart"));
    let exit_ratio = if cue_duration > 0.0 {
        mix_start / cue_duration
    } else {
        0.0
    };
    map.insert("exitRatio".to_string(), json_number(exit_ratio));
    map.insert("bridgePlan".to_string(), compact_bridge_plan(Some(bridge)));
    let mut direct_transition = Map::new();
    if let Some(recipe) = first_truthy(&[
        direct_chosen.get("transitionRecipe"),
        direct_chosen.get("recipe"),
    ]) {
        direct_transition.insert("recipe".to_string(), Value::String(js_string(recipe)));
    }
    let evaluation_score = {
        let lhs = match direct_chosen.get("evaluation") {
            Some(Value::Object(evaluation)) => evaluation.get("score").cloned(),
            Some(value) if !value.is_null() => Some(value.clone()),
            _ => None,
        };
        match lhs {
            Some(value) if !value.is_null() => Some(value),
            _ => direct_chosen.get("score").cloned(),
        }
    };
    direct_transition.insert(
        "score".to_string(),
        numeric_or_null(evaluation_score.as_ref()),
    );
    map.insert(
        "directTransition".to_string(),
        Value::Object(direct_transition),
    );
    map.remove("cleanBoundary");
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::{trusted_executable_window_plan, valid_live_end_crossfade_window};
    use serde_json::json;

    #[test]
    fn trusted_executable_window_plan_matches_js_gates() {
        let trusted = json!({
            "chosen": {
                "recipeCandidate": { "recipe": "quick-safe-fade" },
                "timeline": [{ "op": "play" }, { "op": "handoff" }],
                "sectionChoice": { "evaluation": { "tier": "usable" } }
            }
        });
        assert!(trusted_executable_window_plan(&trusted));
        let weak_tier = json!({
            "chosen": {
                "recipeCandidate": { "recipe": "quick-safe-fade" },
                "timeline": [{ "op": "handoff" }],
                "sectionChoice": { "evaluation": { "tier": "weak" } }
            }
        });
        assert!(!trusted_executable_window_plan(&weak_tier));
        let no_handoff = json!({
            "chosen": {
                "recipeCandidate": { "recipe": "quick-safe-fade" },
                "timeline": [{ "op": "play" }],
                "sectionChoice": { "evaluation": { "tier": "magic" } }
            }
        });
        assert!(!trusted_executable_window_plan(&no_handoff));
        let fallback_recipe = json!({
            "chosen": {
                "recipeCandidate": { "recipe": "honest-start-fallback" },
                "timeline": [{ "op": "handoff" }],
                "sectionChoice": { "evaluation": { "tier": "magic" } }
            }
        });
        assert!(!trusted_executable_window_plan(&fallback_recipe));
        let technical = json!({
            "chosen": {
                "technicalFailure": true,
                "recipeCandidate": { "recipe": "quick-safe-fade" },
                "timeline": [{ "op": "handoff" }],
                "sectionChoice": { "evaluation": { "tier": "usable" } }
            }
        });
        assert!(!trusted_executable_window_plan(&technical));
    }

    #[test]
    fn valid_live_end_crossfade_window_matches_js_gates() {
        let valid = json!({
            "chosen": {
                "recipeCandidate": { "recipe": "end-of-track-crossfade" },
                "timeline": [{ "deck": "B", "op": "play", "at": 0 }],
                "cadenceFallback": { "crossfadeDuration": 1.6 },
                "mixStart": 94.2,
                "handoffAt": 95.8
            }
        });
        assert!(valid_live_end_crossfade_window(&valid));
        let mut bad = valid.clone();
        bad["chosen"]["timeline"][0]["at"] = json!(0.5);
        assert!(!valid_live_end_crossfade_window(&bad));
        let mut bad = valid.clone();
        bad["chosen"]["handoffAt"] = json!(94.0);
        assert!(!valid_live_end_crossfade_window(&bad));
        let mut bad = valid.clone();
        bad["chosen"]["cadenceFallback"]["crossfadeDuration"] = json!(0);
        assert!(!valid_live_end_crossfade_window(&bad));
        let mut bad = valid.clone();
        bad["chosen"]["recipeCandidate"]["recipe"] = json!("quick-safe-fade");
        assert!(!valid_live_end_crossfade_window(&bad));
    }
}
