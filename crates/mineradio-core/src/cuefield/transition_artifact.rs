//! `cuefield/transition-artifact.js` 的 Rust 复刻：把一次过渡裁剪成可校验的 artifact
//! （固定字段白名单 + 稳定 JSON 序列化 + sha256 指纹），并校验指纹。
//!
//! | JS | Rust |
//! |---|---|
//! | `ACTION_FIELDS` | [`ACTION_FIELDS`] |
//! | `compactString` / `finiteOrNull` | [`compact_string`] / [`finite_or_null_js`] |
//! | `compactTrackIdentity` / `compactPolicy` | [`compact_track_identity`] / [`compact_policy`] |
//! | `compactCleanBoundary` / `compactCadenceFallback` | [`compact_clean_boundary`] / [`compact_cadence_fallback`] |
//! | `compactTimeline` / `compactAction` | [`compact_timeline`] / [`compact_action`] |
//! | `stableJson` | [`stable_json`] |
//! | `computeTransitionArtifactId` | [`compute_transition_artifact_id`] |
//! | `verifyTransitionArtifact` | [`verify_transition_artifact`] |
//! | `buildTransitionArtifact` | [`build_transition_artifact`] |
//!
//! 语义要点（逐条对齐源码）：
//! - 这里的 `compactString` **不 trim**（区别于 `feedback-log` 的版本）；number 走
//!   `String(value)` 的数字格式化，boolean 走 `"true"` / `"false"`。
//! - `compactPrimitive`：`null` / boolean 原样保留、number 非有限丢弃、string 截 160、
//!   对象/数组/undefined 丢弃；`compactAction` 里 `!== undefined` 才写键，所以 `null`
//!   字段会写成 `null`。
//! - `stableJson` 对对象键排序后递归序列化，number 非有限写 `'null'`；artifact 指纹
//!   就是 `sha256(stableJson(payload 去掉 artifactId))` 的小写 hex。
//! - `verifyTransitionArtifact` 的任何失败都是同一个错误码
//!   `TRANSITION_ARTIFACT_INTEGRITY_FAILED`（JS 抛 Error，这里返回 `Err`）。
//! - `buildTransitionArtifact` 的 `artifactId` 在 payload 之后追加，`deepFreeze` 只是
//!   冻结对象、不影响 JSON 结构。

use crate::js::{js_number_to_string, js_truncate, js_truthy, json_number};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::js_value::finite_or_null as finite_or_null_js;

/// artifact 里 timeline 单条 action 允许保留的字段（顺序即 JS 的写入顺序）。
pub const ACTION_FIELDS: [&str; 29] = [
    "t",
    "deck",
    "op",
    "at",
    "volume",
    "value",
    "duration",
    "curve",
    "type",
    "bpm",
    "delayBeats",
    "feedback",
    "wet",
    "tailMs",
    "depth",
    "pulses",
    "beats",
    "attack",
    "hold",
    "release",
    "low",
    "mid",
    "high",
    "enabled",
    "startAt",
    "loopBeats",
    "slip",
    "optionalWhenLate",
    "maxLateMs",
];

const STRING_LIMIT: usize = 160;
const TIMELINE_LIMIT: usize = 128;
const FALLBACK_LIMIT: usize = 64;
const MAX_FALLBACK_DEPTH: usize = 2;

/// JS 的 `typeof value === 'object' && !Array.isArray(value)`（`null` 不算对象）。
fn is_plain_object(value: &Value) -> bool {
    value.is_object()
}

/// `compactString(value, maxLength)`：只收 string / 有限 number / boolean，其余空串。
fn compact_string(value: Option<&Value>, max_length: usize) -> String {
    match value {
        Some(Value::String(text)) => js_truncate(text, max_length),
        Some(Value::Number(number)) => {
            let text = js_number_to_string(number.as_f64().unwrap_or(f64::NAN));
            js_truncate(&text, max_length)
        }
        Some(Value::Bool(flag)) => {
            if *flag {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        _ => String::new(),
    }
}

/// `compactTrackIdentity(value)`：track 内层优先，`key` 依次回退 `key→id`。
fn compact_track_identity(value: Option<&Value>) -> Value {
    let empty = Value::Object(Map::new());
    let source = match value {
        Some(value) if is_plain_object(value) => value,
        _ => &empty,
    };
    let track = match source.get("track") {
        Some(track) if is_plain_object(track) => track,
        _ => source,
    };
    // JS 是 `track.key ?? track.id ?? source.key ?? source.id`：`??` 只跳过 null/undefined。
    let mut key_value: Option<&Value> = None;
    for candidate in [
        track.get("key"),
        track.get("id"),
        source.get("key"),
        source.get("id"),
    ]
    .into_iter()
    .flatten()
    {
        if !candidate.is_null() {
            key_value = Some(candidate);
            break;
        }
    }
    let mut out = Map::new();
    out.insert("key".into(), Value::String(compact_string(key_value, 120)));
    out.insert(
        "title".into(),
        Value::String(compact_string(track.get("title"), STRING_LIMIT)),
    );
    out.insert(
        "artist".into(),
        Value::String(compact_string(track.get("artist"), STRING_LIMIT)),
    );
    out.insert(
        "duration".into(),
        finite_or_null_js(track.get("duration")).map_or(Value::Null, json_number),
    );
    Value::Object(out)
}

/// `compactPolicy(value)`：route/level 走紧凑串，reasons 前 4 条非空。
fn compact_policy(value: Option<&Value>) -> Value {
    let empty = Value::Object(Map::new());
    let policy = match value {
        Some(value) if is_plain_object(value) => value,
        _ => &empty,
    };
    let level = match policy.get("level") {
        Some(level) if js_truthy(level) => Some(level),
        _ => policy.get("compatibilityClass"),
    };
    let reasons = match policy.get("reasons") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|reason| compact_string(Some(reason), 96))
            .filter(|reason| !reason.is_empty())
            .take(4)
            .map(Value::String)
            .collect(),
        _ => Vec::new(),
    };
    let mut out = Map::new();
    out.insert(
        "route".into(),
        Value::String(compact_string(policy.get("route"), 40)),
    );
    out.insert("level".into(), Value::String(compact_string(level, 40)));
    out.insert("reasons".into(), Value::Array(reasons));
    Value::Object(out)
}

/// `finiteOrNull` 的结果落成 JSON：`None` 写 `null`。
fn number_field(value: Option<f64>) -> Value {
    value.map_or(Value::Null, json_number)
}

/// `compactCleanBoundary(value)`。
fn compact_clean_boundary(value: Option<&Value>) -> Value {
    let empty = Value::Object(Map::new());
    let diagnostics = match value {
        Some(value) if is_plain_object(value) => value,
        _ => &empty,
    };
    let mut out = Map::new();
    for (key, max_length) in [
        ("variant", 32),
        ("outgoingBoundaryType", 32),
        ("incomingBoundaryType", 32),
    ] {
        out.insert(
            key.into(),
            Value::String(compact_string(diagnostics.get(key), max_length)),
        );
    }
    for key in [
        "aDownbeatOffset",
        "bDownbeatOffset",
        "landingError",
        "aOnlyTailDuration",
        "breathDuration",
        "actualTwoDeckOverlap",
    ] {
        out.insert(
            key.into(),
            number_field(finite_or_null_js(diagnostics.get(key))),
        );
    }
    Value::Object(out)
}

/// `compactCadenceFallback(value)`。
fn compact_cadence_fallback(value: Option<&Value>) -> Value {
    let empty = Value::Object(Map::new());
    let diagnostics = match value {
        Some(value) if is_plain_object(value) => value,
        _ => &empty,
    };
    let reasons = match diagnostics.get("reasons") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|reason| compact_string(Some(reason), 96))
            .filter(|reason| !reason.is_empty())
            .take(4)
            .map(Value::String)
            .collect(),
        _ => Vec::new(),
    };
    let mut out = Map::new();
    out.insert(
        "mode".into(),
        Value::String(compact_string(diagnostics.get("mode"), 32)),
    );
    out.insert(
        "confidence".into(),
        number_field(finite_or_null_js(diagnostics.get("confidence"))),
    );
    out.insert("reasons".into(), Value::Array(reasons));
    for key in [
        "crossfadeDuration",
        "audibleEnd",
        "containerEnd",
        "bSourceAt",
        "bPreRollDuration",
    ] {
        out.insert(
            key.into(),
            number_field(finite_or_null_js(diagnostics.get(key))),
        );
    }
    Value::Object(out)
}

/// `compactPrimitive(value)`：`None` 代表 JS 的 `undefined`（调用方丢弃该键）。
fn compact_primitive(value: &Value) -> Option<Value> {
    match value {
        Value::Null | Value::Bool(_) => Some(value.clone()),
        Value::Number(_) => Some(value.clone()),
        Value::String(text) => Some(Value::String(js_truncate(text, STRING_LIMIT))),
        _ => None,
    }
}

/// `compactTimeline(value, limit, depth)`：非数组给空数组。
fn compact_timeline(value: Option<&Value>, limit: usize, depth: usize) -> Value {
    let items = match value.and_then(|value| value.as_array()) {
        Some(items) => items,
        None => return Value::Array(Vec::new()),
    };
    Value::Array(
        items
            .iter()
            .take(limit)
            .map(|action| compact_action(action, depth))
            .collect(),
    )
}

/// `compactAction(value, depth)`：字段白名单 + 最多两层的 fallbackTimeline。
fn compact_action(value: &Value, depth: usize) -> Value {
    let empty = Value::Object(Map::new());
    let action = if is_plain_object(value) {
        value
    } else {
        &empty
    };
    let mut out = Map::new();
    for key in ACTION_FIELDS {
        if key == "deck" {
            if let Some(deck) = action.get("deck") {
                if deck == "A" || deck == "B" {
                    out.insert("deck".into(), deck.clone());
                }
            }
            continue;
        }
        if let Some(value) = action.get(key) {
            if let Some(compacted) = compact_primitive(value) {
                out.insert(key.to_string(), compacted);
            }
        }
    }
    if depth < MAX_FALLBACK_DEPTH {
        if let Some(fallback) = action
            .get("fallbackTimeline")
            .filter(|value| value.is_array())
        {
            out.insert(
                "fallbackTimeline".into(),
                compact_timeline(Some(fallback), FALLBACK_LIMIT, depth + 1),
            );
        }
    }
    Value::Object(out)
}

/// `stableJson(value)`：键排序、递归、`undefined` 项丢弃、非有限 number 写 `null`。
///
/// 返回 `Option<String>`：`None` 对应 JS 的 `undefined`（值为函数/undefined 时）。
fn stable_json(value: &Value) -> Option<String> {
    match value {
        Value::Null => Some("null".to_string()),
        Value::Bool(flag) => Some(if *flag { "true" } else { "false" }.to_string()),
        Value::Number(number) => {
            let number = number.as_f64().unwrap_or(f64::NAN);
            if number.is_finite() {
                Some(js_number_to_string(number))
            } else {
                Some("null".to_string())
            }
        }
        Value::String(text) => serde_json::to_string(text).ok(),
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| stable_json(item).unwrap_or_else(|| "null".to_string()))
                .collect();
            Some(format!("[{}]", parts.join(",")))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut parts: Vec<String> = Vec::new();
            for key in keys {
                if let Some(serialized) = stable_json(&map[key]) {
                    let quoted = serde_json::to_string(key).ok()?;
                    parts.push(format!("{quoted}:{serialized}"));
                }
            }
            Some(format!("{{{}}}", parts.join(",")))
        }
    }
}

/// `computeTransitionArtifactId(artifact)`：sha256(stableJson(去掉 artifactId)) 小写 hex。
pub fn compute_transition_artifact_id(artifact: &Value) -> String {
    let empty = Value::Object(Map::new());
    let source = if is_plain_object(artifact) {
        artifact
    } else {
        &empty
    };
    let mut payload = source.clone();
    if let Value::Object(map) = &mut payload {
        map.remove("artifactId");
    }
    let serialized = stable_json(&payload).unwrap_or_else(|| "undefined".to_string());
    let digest = Sha256::digest(serialized.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `verifyTransitionArtifact(artifact)`：结构 + 指纹校验，失败统一给同一错误码。
pub fn verify_transition_artifact(artifact: &Value) -> Result<bool, &'static str> {
    const FAILURE: &str = "TRANSITION_ARTIFACT_INTEGRITY_FAILED";
    if !is_plain_object(artifact) {
        return Err(FAILURE);
    }
    let actual = match artifact.get("artifactId") {
        Some(Value::String(text)) => text,
        _ => return Err(FAILURE),
    };
    if actual.len() != 64
        || !actual
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(FAILURE);
    }
    let expected = compute_transition_artifact_id(artifact);
    // JS 用 `crypto.timingSafeEqual` 比较两段 64 字节 hex；这里用等长逐字节异或，
    // 保持常数时间且结果完全一致。
    let mut difference = 0u8;
    for (actual_byte, expected_byte) in actual.bytes().zip(expected.bytes()) {
        difference |= actual_byte ^ expected_byte;
    }
    if difference != 0 {
        return Err(FAILURE);
    }
    Ok(true)
}

/// 逐个 `finiteOrNull` 取首个非 null（对应 JS 的 `firstFinite(...values)`）。
fn first_finite(values: &[Option<&Value>]) -> Value {
    for value in values {
        if let Some(number) = finite_or_null_js(*value) {
            return json_number(number);
        }
    }
    Value::Null
}

/// `buildTransitionArtifact({ from, to, chosen, version })`。
pub fn build_transition_artifact(args: &Value) -> Value {
    let selected = args.get("chosen").filter(|value| is_plain_object(value));
    let with_default = |value: Option<&Value>| -> Value {
        match value {
            Some(value) => value.clone(),
            None => Value::Object(Map::new()),
        }
    };
    let selected_value = with_default(selected);
    let selected = &selected_value;

    let recipe = match selected.get("transitionRecipe") {
        Some(value) if js_truthy(value) => Some(value),
        _ => selected.get("recipe"),
    };
    let entry_time = first_finite(&[
        selected.get("entryTime"),
        selected.get("entry").and_then(|entry| entry.get("time")),
    ]);

    let mut payload = Map::new();
    payload.insert(
        "schema".into(),
        Value::String("cuefield-transition-artifact-v1".to_string()),
    );
    payload.insert("from".into(), compact_track_identity(args.get("from")));
    payload.insert("to".into(), compact_track_identity(args.get("to")));
    payload.insert("recipe".into(), Value::String(compact_string(recipe, 80)));
    payload.insert("policy".into(), compact_policy(selected.get("policy")));
    payload.insert(
        "protectedUntil".into(),
        number_field(finite_or_null_js(selected.get("protectedUntil"))),
    );
    payload.insert(
        "mixStart".into(),
        number_field(finite_or_null_js(selected.get("mixStart"))),
    );
    payload.insert(
        "handoffAt".into(),
        number_field(finite_or_null_js(selected.get("handoffAt"))),
    );
    payload.insert("entryTime".into(), entry_time);
    payload.insert(
        "timeline".into(),
        compact_timeline(selected.get("timeline"), TIMELINE_LIMIT, 0),
    );
    payload.insert(
        "version".into(),
        crate::cuefield_feedback::compact_version(args.get("version").unwrap_or(&Value::Null)),
    );
    if let Some(clean_boundary) = selected
        .get("cleanBoundary")
        .filter(|value| js_truthy(value))
    {
        payload.insert(
            "cleanBoundary".into(),
            compact_clean_boundary(Some(clean_boundary)),
        );
    }
    if let Some(cadence_fallback) = selected
        .get("cadenceFallback")
        .filter(|value| js_truthy(value))
    {
        payload.insert(
            "cadenceFallback".into(),
            compact_cadence_fallback(Some(cadence_fallback)),
        );
    }
    let payload = Value::Object(payload);
    let artifact_id = compute_transition_artifact_id(&payload);
    let mut out = match payload {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    out.insert("artifactId".into(), Value::String(artifact_id));
    Value::Object(out)
}
