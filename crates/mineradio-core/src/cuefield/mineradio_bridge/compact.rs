//! `mineradio-bridge` 的 compact 子模块（从原单文件按职责拆出，行为不变）。

use super::*;

pub(super) fn empty_object() -> Value {
    Value::Object(Map::new())
}

/// JS 的 `x || {}`（假值换成空对象）。
pub(super) fn object_or_empty(value: Option<&Value>) -> Value {
    match value {
        Some(value) if js_truthy(value) => value.clone(),
        _ => empty_object(),
    }
}

/// JS 的 `values.map(...)` 里「第一个真值」，找不到返回 `None`（`undefined`）。
pub(super) fn first_truthy<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|value| js_truthy(value))
}

/// JS 的 `a ?? b ?? c`：只跳过 `null` / `undefined`，保留 `0`、`''`、`false`。
pub(super) fn first_non_nullish<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|value| !value.is_null())
}

/// `finiteOrNull(value)` 的 `Value` 版本：保留 `null` 形态。
pub(super) fn numeric_or_null(value: Option<&Value>) -> Value {
    finite_or_null(value)
        .map(json_number)
        .unwrap_or(Value::Null)
}

/// JS 的 `x == null ? '' : String(x)`。
pub(super) fn null_to_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_string(value),
    }
}

/// JS 的 `String(x)`，缺失属性按 `undefined` 处理。
pub(super) fn js_string_of(value: Option<&Value>) -> String {
    match value {
        Some(value) => js_string(value),
        None => "undefined".to_string(),
    }
}

pub(super) fn is_true(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
}

pub(super) fn is_plain_object(value: &Value) -> bool {
    matches!(value, Value::Object(_))
}

/// `compactString(value, maxLength)`：`String(value == null ? '' : value).trim()`
/// 后按 UTF-16 截断。
pub(super) fn compact_string(value: Option<&Value>, max_length: usize) -> String {
    let text = null_to_empty(value);
    let trimmed = js_trim(&text);
    js_truncate(trimmed, max_length)
}

/// `compactCount(value)`：`Math.max(0, Math.min(24, Math.round(Number(value))))`，
/// 非有限值返回 0。
pub(super) fn compact_count_value(value: Option<&Value>) -> Value {
    let number = number_or_nan(value);
    if number.is_finite() {
        json_number(max(0.0, min(24.0, js_round(number))))
    } else {
        json!(0)
    }
}

/// JS 的 `.length`：数组/字符串取长度，对象读 `length` 属性。
pub(super) fn length_of(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::Array(items)) => Some(json!(items.len())),
        Some(Value::String(text)) => Some(json!(js_len(text))),
        Some(Value::Object(map)) => map.get("length").cloned(),
        _ => None,
    }
}

/// 对应 `compactCount((x || []).length)`。
pub(super) fn compact_length_count(value: Option<&Value>) -> Value {
    let length = if value.map(js_truthy).unwrap_or(false) {
        length_of(value)
    } else {
        Some(json!(0))
    };
    compact_count_value(length.as_ref())
}

/// `normalizeRecentRecipes(value)`：字符串 → trim/截 80 → 丢空 → `slice(-2)`。
pub(super) fn normalize_recent_recipes(value: Option<&Value>) -> Value {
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
pub(super) fn compact_numeric_fields(
    source: Option<&Value>,
    fields: &[&str],
) -> Map<String, Value> {
    let mut result = Map::new();
    for field in fields {
        if let Some(number) = finite_or_null(and_prop_opt(source, field)) {
            result.insert((*field).to_string(), json_number(number));
        }
    }
    result
}

pub(super) fn vocal_state(value: Option<&Value>) -> String {
    let text = js_string_of(value);
    if VOCAL_STATES.contains(&text.as_str()) {
        text
    } else {
        "unknown".to_string()
    }
}

/// `(Array.isArray(item.sources) ? item.sources : []).map(...)`：trim+小写、
/// 只留白名单、按首次出现去重、最多 5 个。
pub(super) fn boundary_sources(value: Option<&Value>) -> Value {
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
pub(super) fn normalize_boundary_evidence(value: Option<&Value>) -> Value {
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
pub(super) fn normalize_tail_evidence(value: Option<&Value>) -> Value {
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
pub(super) fn compact_cadence_fallback(value: Option<&Value>) -> Value {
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
pub(super) fn compact_track(track: Option<&Value>) -> Value {
    let track = track.filter(|value| is_plain_object(value));
    json!({
        "id": compact_string(track.and_then(|track| track.get("id")), 120),
        "title": compact_string(track.and_then(|track| track.get("title")), 160),
        "artist": compact_string(track.and_then(|track| track.get("artist")), 160),
        "duration": numeric_or_null(track.and_then(|track| track.get("duration"))),
    })
}

/// `compactStructureMap(structureMap = {})`。
pub(super) fn compact_structure_map(structure_map: Option<&Value>) -> Value {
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
pub(super) fn compact_analysis_summary(analysis: Option<&Value>) -> Value {
    let analysis = analysis.filter(|value| is_plain_object(value));
    json!({
        "track": compact_track(analysis.and_then(|analysis| analysis.get("track"))),
        "structureMap": compact_structure_map(
            analysis.and_then(|analysis| analysis.get("structureMap"))
        ),
    })
}

/// `compactTransitionPoint(point)`：假值返回 `null`。
pub(super) fn compact_transition_point(point: Option<&Value>) -> Value {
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
pub(super) fn compact_transition_candidates(candidates: Option<&Value>, limit: usize) -> Value {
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
pub(super) fn compact_clean_boundary_diagnostics(
    selected: &Value,
    recipe_candidate: &Value,
) -> Value {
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
pub(super) fn compact_bridge_plan(plan: Option<&Value>) -> Value {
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
pub(super) fn minimum_finite_or_null(values: &[Option<&Value>]) -> Value {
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
pub(super) fn bounded_number(value: Option<&Value>, lower: f64, upper: f64, fallback: f64) -> f64 {
    match finite_or_null(value) {
        None => fallback,
        Some(number) => max(lower, min(upper, number)),
    }
}

/// `compactShadowSide(profile)`。
pub(super) fn compact_shadow_side(profile: Option<&Value>) -> Value {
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
pub(super) fn compact_shadow_pair(from: &Value, to: &Value) -> Value {
    json!({
        "schema": "cuefield-shadow-v1",
        "from": compact_shadow_side(and_prop(from, "cueProfile")),
        "to": compact_shadow_side(and_prop(to, "cueProfile")),
    })
}

/// `credibleFirstHook(structureMap)`：返回可信 hook 段或 `null`。
pub(super) fn credible_first_hook(structure_map: &Value) -> Option<Value> {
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
