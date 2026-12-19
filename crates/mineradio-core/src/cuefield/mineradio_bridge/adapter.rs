//! `mineradio-bridge` 的 adapter 子模块（从原单文件按职责拆出，行为不变）。

use super::*;

use super::compact::*;

pub(super) fn key_text(value: Option<&Value>) -> String {
    js_trim(&text_or_empty(value)).to_string()
}

pub(super) fn entry_from_cache(cache: &dyn BeatMapCache, key: &str) -> Result<Value, String> {
    match cache.read(key) {
        Some(entry) if entry.get("map").map(js_truthy).unwrap_or(false) => Ok(entry),
        _ => Err(format!("BEATMAP_CACHE_MISS:{key}")),
    }
}

/// `toTrack(entry, fallbackKey)`。
pub(super) fn to_track(entry: &Value, fallback_key: &str) -> Value {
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
pub(super) fn parse_maybe_lrc(value: Option<&Value>) -> Value {
    match value {
        Some(value) if js_truthy(value) => {
            Value::Array(parse_lrc(&js_string(value)).into_iter().collect())
        }
        _ => json!([]),
    }
}

/// `normalizedFixture(entry, key)`。
pub(super) fn normalized_fixture(entry: &Value, key: &str) -> Value {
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
pub(super) fn analyze_cache_entry(entry: &Value, key: &str, lrc_text: Option<&Value>) -> Value {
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
pub(super) fn cached_edge_evidence(entry: &Value) -> Option<Value> {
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
pub(super) fn build_live_tail_evidence_entries(from_entry: &Value, to_entry: &Value) -> Value {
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
pub(super) fn trusted_executable_window_plan(window_plan: &Value) -> bool {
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
pub(super) fn valid_live_end_crossfade_window(window_plan: &Value) -> bool {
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

pub(super) fn insert_cloned(map: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        map.insert(key.to_string(), value.clone());
    }
}

/// `Array.isArray(value) ? value.slice(0, limit) : []`。
pub(super) fn array_slice_or_empty(value: Option<&Value>, limit: usize) -> Value {
    match value {
        Some(Value::Array(items)) => Value::Array(items.iter().take(limit).cloned().collect()),
        _ => json!([]),
    }
}

/// `scoreLyricLink` 的调用（单独抽出便于锁定输入形状）。
pub(super) fn score_lyric_link_value(options: &Value) -> Value {
    crate::cuefield::lyric_link::score_lyric_link(options)
}

/// `applyBridgePlan`：合成桥接选中后对 `chosen` 的覆盖组装。
pub(super) fn apply_bridge_plan(direct_chosen: &Value, bridge: &Value, from: &Value) -> Value {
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
