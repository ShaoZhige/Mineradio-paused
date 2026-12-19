//! `mineradio-bridge` 的规划服务层：读取缓存输入、选窗、组装 chosen、合成桥接并拼装响应。
//!
//! 原先 393 行的 `plan_cuefield_transition_from_cache` 在这里按阶段拆成可独立阅读的步骤；
//! 每一步都保持原实现的计算顺序与 JSON 形状不变。

use super::*;

use super::adapter::*;
use super::compact::*;
use super::diagnostics::*;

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
    let inputs = resolve_transition_inputs(cache, args)?;
    let window = resolve_window_plan(
        &inputs.from,
        &inputs.to,
        &inputs.from_entry,
        &inputs.to_entry,
        args,
    );
    let ChosenBuild {
        mut chosen,
        cadence_fallback,
    } = build_chosen(&inputs.from, &window.window_plan);
    let lyric_link = resolve_transition_lyric_link(&chosen, &inputs.to, args);
    let (synthetic_bridge_enabled, bridge) = plan_synthetic_bridge(
        &inputs.from,
        &inputs.to,
        &chosen,
        args,
        window.cadence_fallback_enabled,
        &lyric_link,
    );
    if let Some(bridge) = &bridge {
        chosen = apply_bridge_plan(&chosen, bridge, &inputs.from);
    }

    let context = ResponseContext {
        inputs: &inputs,
        window: &window,
        chosen: &chosen,
        lyric_link: &lyric_link,
        bridge: &bridge,
        synthetic_bridge_enabled,
        cadence_fallback: &cadence_fallback,
    };
    let diagnostics = build_transition_diagnostics(&context);
    let artifact = build_response_artifact(&context, args);
    Ok(assemble_transition_result(&context, diagnostics, artifact))
}

/// 从缓存读取的输入，以及归一化/分析后的双边结构。
struct PreparedInputs {
    from: Value,
    to: Value,
    from_entry: Value,
    to_entry: Value,
}

/// 读取缓存条目、跑 beatmap/LRC 分析，并把 `minimumListenUntil` 写进 `from.structureMap.protectedUntil`。
fn resolve_transition_inputs(
    cache: &dyn BeatMapCache,
    args: &Value,
) -> Result<PreparedInputs, String> {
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

    Ok(PreparedInputs {
        from,
        to,
        from_entry,
        to_entry,
    })
}

/// 选窗结果及候选 live-end 交叉淡出回退路径所需的附带信息。
struct WindowResolution {
    window_plan: Value,
    live_end_crossfade_diagnostics: Option<Value>,
    cadence_fallback_enabled: bool,
}

/// 调 `choose_transition_window`；若启用 live-end 交叉淡出回退且当前计划不可执行，
/// 则用 `buildLiveTailEvidence` 生成的尾部证据再选一次。
fn resolve_window_plan(
    from: &Value,
    to: &Value,
    from_entry: &Value,
    to_entry: &Value,
    args: &Value,
) -> WindowResolution {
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

    let mut window_plan = choose_transition_window(from, to, &Value::Object(base_window_options));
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
            let tail_evidence = build_live_tail_evidence_entries(from_entry, to_entry);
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
                    from,
                    to,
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

    WindowResolution {
        window_plan,
        live_end_crossfade_diagnostics,
        cadence_fallback_enabled,
    }
}

/// 从选窗结果的 `chosen` 里抽出的公共输入字段。
struct Selection {
    selected: Value,
    section_choice: Value,
    recipe_candidate: Value,
    policy: Value,
    chosen_score: Value,
    clean_boundary: Value,
    cadence_fallback: Value,
}

/// 拆出原始 `chosen`、`sectionChoice`、`recipeCandidate`、策略与分数。
fn selection_from_window(window_plan: &Value) -> Selection {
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

    Selection {
        selected,
        section_choice,
        recipe_candidate,
        policy,
        chosen_score,
        clean_boundary,
        cadence_fallback,
    }
}

/// 组装后的 `chosen` 以及诊断里单独展示的 `cadenceFallback`。
struct ChosenBuild {
    chosen: Value,
    cadence_fallback: Value,
}

/// 把选窗结果转成 planner 的 `chosen` 过渡计划（策略与 rescue 字段在下一阶段补齐）。
fn build_chosen(from: &Value, window_plan: &Value) -> ChosenBuild {
    let selection = selection_from_window(window_plan);
    let mut chosen_map = Map::new();
    fill_chosen_core(&selection, from, &mut chosen_map);
    fill_chosen_policy_and_rescue(&selection, &mut chosen_map);
    let chosen = Value::Object(chosen_map);
    ChosenBuild {
        chosen,
        cadence_fallback: selection.cadence_fallback,
    }
}

/// `chosen` 的核心字段：选点、评估、时间线与连续性指标。
fn fill_chosen_core(selection: &Selection, from: &Value, chosen_map: &mut Map<String, Value>) {
    let selected = &selection.selected;
    let section_choice = &selection.section_choice;
    let recipe_candidate = &selection.recipe_candidate;
    let chosen_score = &selection.chosen_score;

    js_assign_into(chosen_map, section_choice);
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
        chosen_map,
        "transitionRecipe",
        recipe_candidate.get("recipe"),
    );
    insert_cloned(chosen_map, "timeline", selected.get("timeline"));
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
        insert_cloned(chosen_map, key, selected.get(key));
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
}

/// `chosen` 的策略与 rescue 元数据。
fn fill_chosen_policy_and_rescue(selection: &Selection, chosen_map: &mut Map<String, Value>) {
    let selected = &selection.selected;
    let policy = &selection.policy;

    let mut policy_map = Map::new();
    js_assign_into(&mut policy_map, policy);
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
    if js_truthy(&selection.clean_boundary) {
        chosen_map.insert(
            "cleanBoundary".to_string(),
            selection.clean_boundary.clone(),
        );
    }
    if js_truthy(&selection.cadence_fallback) {
        chosen_map.insert(
            "cadenceFallback".to_string(),
            selection.cadence_fallback.clone(),
        );
    }
}

/// 歌词锚点与 `to` 的 climax 信息（用于 bridge 与诊断）。
///
/// 说明：原实现从 `chosen` / `args` 组装，这里保持相同的读取来源与默认值。
fn resolve_transition_lyric_link(chosen: &Value, to: &Value, args: &Value) -> Value {
    let from_lrc_lines = parse_maybe_lrc(args.get("fromLrc"));
    let to_lrc_lines = parse_maybe_lrc(args.get("toLrc"));
    let climax = trusted_climax(to);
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
    score_lyric_link_value(&Value::Object(lyric_args))
}

/// 调 `plan_bridge` 生成合成桥接；返回 `(syntheticBridgeEnabled, bridge)`。
fn plan_synthetic_bridge(
    from: &Value,
    to: &Value,
    chosen: &Value,
    args: &Value,
    cadence_fallback_enabled: bool,
    lyric_link: &Value,
) -> (bool, Option<Value>) {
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
    (synthetic_bridge_enabled, bridge)
}

/// 诊断与最终响应组装所需的上下文。
struct ResponseContext<'a> {
    inputs: &'a PreparedInputs,
    window: &'a WindowResolution,
    chosen: &'a Value,
    lyric_link: &'a Value,
    bridge: &'a Option<Value>,
    synthetic_bridge_enabled: bool,
    cadence_fallback: &'a Value,
}

/// 两侧结构都来自歌词+节拍时标注 `lyric+beat`，否则 `beat-only`。
fn structure_source_label(from: &Value, to: &Value) -> &'static str {
    if from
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
    }
}

/// 生成 `diagnostics`：窗口诊断 + 歌词链接、桥接与 cadence 回退信息。
fn build_transition_diagnostics(ctx: &ResponseContext) -> Value {
    let structure_source = structure_source_label(&ctx.inputs.from, &ctx.inputs.to);
    let mut diagnostics = transition_diagnostics(
        &ctx.inputs.from,
        &ctx.inputs.to,
        &ctx.window.window_plan,
        ctx.chosen,
        structure_source,
    );
    if let Some(diagnostics_map) = diagnostics.as_object_mut() {
        diagnostics_map.insert(
            "lyricLinkScore".to_string(),
            numeric_or_null(ctx.lyric_link.get("score")),
        );
        diagnostics_map.insert(
            "lyricLinkReasons".to_string(),
            array_slice_or_empty(ctx.lyric_link.get("reasons"), 4),
        );
        diagnostics_map.insert(
            "bridgeSelected".to_string(),
            Value::Bool(ctx.bridge.is_some()),
        );
        diagnostics_map.insert(
            "syntheticBridgeEnabled".to_string(),
            Value::Bool(ctx.synthetic_bridge_enabled),
        );
        match ctx.bridge {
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
        diagnostics_map.insert("cadenceFallback".to_string(), ctx.cadence_fallback.clone());
        if let Some(live) = &ctx.window.live_end_crossfade_diagnostics {
            diagnostics_map.insert("liveEndCrossfade".to_string(), live.clone());
        }
    }
    diagnostics
}

/// 根据最终 `chosen` 构建 `artifact`（带版本号时一并传入）。
fn build_response_artifact(ctx: &ResponseContext, args: &Value) -> Value {
    let mut artifact_args = Map::new();
    artifact_args.insert("from".to_string(), ctx.inputs.from.clone());
    artifact_args.insert("to".to_string(), ctx.inputs.to.clone());
    artifact_args.insert("chosen".to_string(), ctx.chosen.clone());
    if let Some(version) = args.get("version") {
        artifact_args.insert("version".to_string(), version.clone());
    }
    build_transition_artifact(&Value::Object(artifact_args))
}

/// 拼装路由响应：`ok` / `error`、压缩后的 from/to、chosen、artifact、候选与诊断。
fn assemble_transition_result(ctx: &ResponseContext, diagnostics: Value, artifact: Value) -> Value {
    let technical_failure = matches!(ctx.chosen.get("technicalFailure"), Some(Value::Bool(true)));
    let mut result = Map::new();
    result.insert("ok".to_string(), Value::Bool(!technical_failure));
    if technical_failure {
        let error = match ctx.chosen.get("errorCode") {
            Some(Value::String(text)) if !text.is_empty() => text.clone(),
            Some(value) if js_truthy(value) => js_string(value),
            _ => "CUEFIELD_TECHNICAL_FAILURE".to_string(),
        };
        result.insert("error".to_string(), Value::String(error));
    }
    result.insert(
        "from".to_string(),
        compact_analysis_summary(Some(&ctx.inputs.from)),
    );
    result.insert(
        "to".to_string(),
        compact_analysis_summary(Some(&ctx.inputs.to)),
    );
    result.insert("chosen".to_string(), ctx.chosen.clone());
    result.insert("artifact".to_string(), artifact);
    if let Some(candidates) = ctx.window.window_plan.get("candidates") {
        result.insert("candidates".to_string(), candidates.clone());
    }
    if let Some(rejected) = ctx.window.window_plan.get("rejected") {
        result.insert("rejected".to_string(), rejected.clone());
    }
    result.insert("diagnostics".to_string(), diagnostics);
    Value::Object(result)
}
