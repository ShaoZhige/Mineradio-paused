//! `cuefield/section-candidates.js` 的 Rust 复刻：从节拍图 + LRC 里刮出
//! 「可切点候选」（intro / peak / release / outro / chorus / hook / pre-section …），
//! 再给出点 × 入点的打分与排序。
//!
//! | JS | Rust |
//! |---|---|
//! | `analyzeSectionCandidates` | [`analyze_section_candidates`] |
//! | `chooseTransitionCandidates` | [`choose_transition_candidates`] |
//! | `scoreExit` / `scoreLateExit` / `scoreEntry` | [`score_exit`] / [`score_late_exit`] / [`score_entry`] |
//! | `scoreCandidatePair` | [`score_candidate_pair`] / [`score_candidate_pair_with`] |
//!
//! 易错语义：
//! - `uniqueCandidates` 的比较器 `roleDiff || b.confidence - a.confidence || a.time - b.time`
//!   里 `NaN` 是**假值**：`NaN` 的那一段会「落到下一段」，不是「排到最后」。
//! - `(() => …).at(-1)` 系列都是「过滤后取最后一个」，不是取最小时间。
//! - `addEnergyCandidates` 的 rise 判定对每个候选窗口**重新算一遍** `windowStats`，
//!   而不是复用 `earlyWindows` 里的能量（两者相同，但 beatStability 只有这里才算）。
//! - `scoreCandidatePair` 会**就地改写** `evaluation.risks`（插入 near closed outgoing phrase），
//!   返回对象里带着改写后的 `evaluation`。
//!
//! 已知与 JS 的差异：
//! - 候选对象的 `confidence` 若被喂成非空字符串，JS 的 `score + 0.18` 会做字符串拼接；
//!   这里按 `Number(confidence)` 处理（真实候选一定带数值 confidence）。
//! - `map.beats` / `lrcLines` 不是数组时 JS 会抛错；这里按空集合处理（录制器只喂
//!   合法输入，回放不受影响）。

use super::cue_profile::{average, round_cue, to_number_opt};
use super::js_value::{and_prop, max, min};
use super::transition_evaluator::{
    evaluate_transition_pair, infer_style_compatibility, is_closed_outgoing_phrase,
};
use crate::js::{js_len, js_number, js_string, js_truthy, json_number};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;

/// `toNumber(value, fallback = 0)`。
fn to_number(value: Option<&Value>) -> f64 {
    to_number_opt(value, 0.0)
}

/// 不折成 fallback 的 `Number(value)`：`undefined` 给 `NaN`（用于 `<` / `>=` 这类比较）。
fn number_or_nan(value: Option<&Value>) -> f64 {
    match value {
        Some(value) => js_number(value),
        None => f64::NAN,
    }
}

/// `round(value, digits = 3)`。
fn round(value: f64) -> f64 {
    round_cue(value)
}

fn truthy_or(value: Option<&Value>) -> bool {
    match value {
        Some(value) => js_truthy(value),
        None => false,
    }
}

/// `candidate.role === expected`（严格字符串比较）。
fn same_role(candidate: &Value, expected: &str) -> bool {
    candidate.get("role").and_then(Value::as_str) == Some(expected)
}

/// `candidate.type === expected`（严格字符串比较）。
fn same_type(candidate: &Value, expected: &str) -> bool {
    candidate.get("type").and_then(Value::as_str) == Some(expected)
}

/// 候选对象的 `time`（`Number.isFinite` 版本）。
fn finite_time(beat: &Value) -> Option<f64> {
    beat.get("time")
        .and_then(Value::as_f64)
        .filter(|time| time.is_finite())
}

/// `Number.isFinite(candidate.time)` 的严格判断（字符串时间不通过）。
fn is_finite_time(candidate: &Value) -> bool {
    finite_time(candidate).is_some()
}

/// `beatEnergy(beat)`：`Math.max(toNumber(low), body, snap, impact, strength)`。
fn beat_energy(beat: Option<&Value>) -> f64 {
    let Some(beat) = beat else {
        return 0.0;
    };
    if !js_truthy(beat) {
        return 0.0;
    }
    ["low", "body", "snap", "impact", "strength"]
        .into_iter()
        .map(|key| to_number(beat.get(key)))
        .fold(f64::NEG_INFINITY, max)
}

/// `windowBeats(beats, start, duration)`。
fn window_beats(beats: &[Value], start: f64, duration: f64) -> Vec<&Value> {
    let end = start + duration;
    beats
        .iter()
        .filter(|beat| {
            beat.get("time")
                .and_then(Value::as_f64)
                .is_some_and(|time| time >= start && time < end)
        })
        .collect()
}

struct WindowStats {
    energy: f64,
    low_density: f64,
    beat_stability: f64,
}

/// `windowStats(beats, start, duration)`。
fn window_stats(beats: &[Value], start: f64, duration: f64) -> WindowStats {
    let window = window_beats(beats, start, duration);
    let energy_values: Vec<f64> = window.iter().map(|beat| beat_energy(Some(beat))).collect();
    let low_values: Vec<f64> = window
        .iter()
        .map(|beat| to_number(beat.get("low")))
        .collect();
    let beat_stability = if window.is_empty() {
        0.0
    } else {
        let stable = window
            .iter()
            .filter(|beat| to_number_opt(beat.get("confidence"), 0.8) >= 0.75)
            .count();
        stable as f64 / window.len() as f64
    };
    WindowStats {
        energy: round(average(&energy_values)),
        low_density: round(average(&low_values)),
        beat_stability: round(beat_stability),
    }
}

struct CandidateMetrics {
    energy_before: f64,
    energy_after: f64,
    low_density: f64,
    beat_stability: f64,
}

/// `candidateMetric(beats, time)`。
fn candidate_metric(beats: &[Value], time: f64) -> CandidateMetrics {
    let before = window_stats(beats, max(0.0, time - 8.0), 8.0);
    let after = window_stats(beats, time, 8.0);
    CandidateMetrics {
        energy_before: before.energy,
        energy_after: after.energy,
        low_density: after.low_density,
        beat_stability: after.beat_stability,
    }
}

/// 把 `...metrics` 展开进候选对象（键序与 JS 对象字面量一致）。
fn insert_metrics(object: &mut Map<String, Value>, metrics: &CandidateMetrics) {
    object.insert(
        "energyBefore".to_string(),
        json_number(metrics.energy_before),
    );
    object.insert("energyAfter".to_string(), json_number(metrics.energy_after));
    object.insert("vocalDensity".to_string(), json!(0));
    object.insert("lowDensity".to_string(), json_number(metrics.low_density));
    object.insert(
        "beatStability".to_string(),
        json_number(metrics.beat_stability),
    );
}

fn role_rank(candidate: &Value) -> i32 {
    match candidate.get("role").and_then(Value::as_str) {
        Some("exit") => 0,
        Some("entry") => 1,
        Some("avoid-exit") => 2,
        _ => 5,
    }
}

/// `a || b` 里「差值为真值」（`0` / `NaN` 为假值）才采用它。
fn truthy_diff(diff: f64) -> Option<Ordering> {
    if diff.is_nan() || diff == 0.0 {
        None
    } else if diff > 0.0 {
        Some(Ordering::Less)
    } else {
        Some(Ordering::Greater)
    }
}

/// `a || b` 里「差值为真值」才采用它（升序版本：`diff = a - b`）。
fn ascending_diff(diff: f64) -> Option<Ordering> {
    if diff.is_nan() || diff == 0.0 {
        None
    } else if diff > 0.0 {
        Some(Ordering::Greater)
    } else {
        Some(Ordering::Less)
    }
}

/// `uniqueCandidates(candidates)`。
fn unique_candidates(candidates: Vec<Value>) -> Vec<Value> {
    let mut sorted: Vec<Value> = candidates.into_iter().filter(is_finite_time).collect();
    sorted.sort_by(|left, right| {
        let role_diff = role_rank(left) - role_rank(right);
        if role_diff != 0 {
            return role_diff.cmp(&0);
        }
        if let Some(ordering) = truthy_diff(
            number_or_nan(left.get("confidence")) - number_or_nan(right.get("confidence")),
        ) {
            return ordering;
        }
        if let Some(ordering) =
            ascending_diff(number_or_nan(left.get("time")) - number_or_nan(right.get("time")))
        {
            return ordering;
        }
        Ordering::Equal
    });
    let mut out: Vec<Value> = Vec::new();
    for candidate in sorted {
        let duplicate = out.iter().any(|item| {
            item.get("type") == candidate.get("type")
                && (number_or_nan(item.get("time")) - number_or_nan(candidate.get("time"))).abs()
                    < 1.5
        });
        if !duplicate {
            out.push(candidate);
        }
    }
    out
}

/// `repeatedLyricGroups(lines)`：按首次出现顺序返回重复的 `normalized` 组。
fn repeated_lyric_groups(lines: &[Value]) -> Vec<Vec<Value>> {
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    for line in lines {
        let normalized = match line.get("normalized") {
            Some(value) if js_truthy(value) => value,
            _ => continue,
        };
        let length = match normalized {
            Value::String(text) => js_len(text) as f64,
            Value::Array(items) => items.len() as f64,
            _ => f64::NAN,
        };
        // `undefined < 4` 是 false，所以非字符串/数组的 normalized 不会被跳过。
        if length < 4.0 {
            continue;
        }
        let key = js_string(normalized);
        match groups.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, group)) => group.push(line.clone()),
            None => groups.push((key, vec![line.clone()])),
        }
    }
    groups
        .into_iter()
        .filter(|(_, group)| group.len() >= 2)
        .map(|(_, group)| group)
        .collect()
}

/// `addLyricCandidates(candidates, lines, beats)`。
fn add_lyric_candidates(candidates: &mut Vec<Value>, lines: &[Value], beats: &[Value]) {
    for group in repeated_lyric_groups(lines) {
        for line in &group {
            let line_time = number_or_nan(line.get("time"));
            let metrics = candidate_metric(beats, line_time);
            let entry_type = if metrics.energy_after >= metrics.energy_before {
                "chorus"
            } else {
                "hook"
            };
            let mut object = Map::new();
            object.insert("type".to_string(), json!(entry_type));
            object.insert("role".to_string(), json!("entry"));
            object.insert("source".to_string(), json!("lyric"));
            object.insert(
                "time".to_string(),
                json_number(round(to_number(line.get("time")))),
            );
            object.insert(
                "confidence".to_string(),
                json_number(round(min(
                    0.95,
                    0.56 + group.len() as f64 * 0.08
                        + max(0.0, metrics.energy_after - metrics.energy_before) * 0.5,
                ))),
            );
            if let Some(text) = line.get("text") {
                object.insert("text".to_string(), text.clone());
            }
            object.insert("repeats".to_string(), json!(group.len()));
            insert_metrics(&mut object, &metrics);
            candidates.push(Value::Object(object));

            let before = lines
                .iter()
                .rfind(|item| {
                    let item_time = number_or_nan(item.get("time"));
                    item_time < line_time && item_time >= line_time - 10.0
                })
                .cloned();
            if let Some(before) = before {
                let before_time = number_or_nan(before.get("time"));
                let mut resolves_to = Map::new();
                resolves_to.insert("type".to_string(), json!(entry_type));
                resolves_to.insert(
                    "time".to_string(),
                    json_number(round(to_number(line.get("time")))),
                );
                if let Some(text) = line.get("text") {
                    resolves_to.insert("text".to_string(), text.clone());
                }
                let mut object = Map::new();
                object.insert("type".to_string(), json!("pre-section"));
                object.insert("role".to_string(), json!("entry"));
                object.insert("source".to_string(), json!("lyric"));
                object.insert(
                    "time".to_string(),
                    json_number(round(to_number(before.get("time")))),
                );
                object.insert(
                    "confidence".to_string(),
                    json_number(round(min(0.9, 0.5 + group.len() as f64 * 0.07))),
                );
                if let Some(text) = before.get("text") {
                    object.insert("text".to_string(), text.clone());
                }
                object.insert("resolvesTo".to_string(), Value::Object(resolves_to));
                insert_metrics(&mut object, &candidate_metric(beats, before_time));
                candidates.push(Value::Object(object));
            }
        }
    }

    if let Some(last_lyric) = lines.last() {
        let last_time = number_or_nan(last_lyric.get("time"));
        let mut object = Map::new();
        object.insert("type".to_string(), json!("outro"));
        object.insert("role".to_string(), json!("exit"));
        object.insert(
            "time".to_string(),
            json_number(round(to_number(last_lyric.get("time")))),
        );
        object.insert("confidence".to_string(), json!(0.62));
        if let Some(text) = last_lyric.get("text") {
            object.insert("text".to_string(), text.clone());
        }
        insert_metrics(&mut object, &candidate_metric(beats, last_time));
        candidates.push(Value::Object(object));
    }
}

struct EnergyWindow {
    time: f64,
    energy: f64,
}

/// `addEnergyCandidates(candidates, beats, duration)`。
fn add_energy_candidates(candidates: &mut Vec<Value>, beats: &[Value], duration: f64) {
    if beats.is_empty() {
        return;
    }
    let step = max(to_number(beats[0].get("step")), 0.5);
    let scan_step = max(step * 8.0, 4.0);
    let mut windows: Vec<EnergyWindow> = Vec::new();
    let mut time = 0.0;
    while time < duration - 8.0 {
        windows.push(EnergyWindow {
            time: round(time),
            energy: window_stats(beats, time, 8.0).energy,
        });
        time += scan_step;
    }
    if windows.is_empty() {
        return;
    }

    let early_limit = min(24.0, duration - 8.0);
    let early: Vec<&EnergyWindow> = windows
        .iter()
        .filter(|window| window.time <= early_limit)
        .collect();

    let mut rise_index: Option<usize> = None;
    for (index, window) in early.iter().enumerate().skip(1) {
        let mut prior_candidates: Vec<f64> =
            early[..index].iter().map(|item| item.energy).collect();
        prior_candidates.sort_by(|left, right| left.total_cmp(right));
        let prior = prior_candidates[0];
        let stats = window_stats(beats, window.time, 8.0);
        let next = early.get(index + 1);
        let rise = window.energy - prior >= 0.12
            && stats.beat_stability >= 0.35
            && next.is_none_or(|next| next.energy >= window.energy - 0.04);
        if rise {
            rise_index = Some(index);
            break;
        }
    }

    if let Some(index) = rise_index {
        let rise = early[index];
        let mut low_windows: Vec<&EnergyWindow> = early
            .iter()
            .copied()
            .filter(|window| window.time < rise.time)
            .collect();
        low_windows.sort_by(|left, right| {
            left.energy
                .total_cmp(&right.energy)
                .then(left.time.total_cmp(&right.time))
        });
        if let Some(low_window) = low_windows.first() {
            let contrast = rise.energy - low_window.energy;
            let mut resolves_to = Map::new();
            resolves_to.insert("type".to_string(), json!("strong-entry"));
            resolves_to.insert("time".to_string(), json_number(round(rise.time + 4.0)));
            let mut object = Map::new();
            object.insert("type".to_string(), json!("intro"));
            object.insert("role".to_string(), json!("entry"));
            object.insert("source".to_string(), json!("energy"));
            object.insert("time".to_string(), json_number(low_window.time));
            object.insert(
                "confidence".to_string(),
                json_number(round(min(0.9, 0.58 + contrast * 0.4))),
            );
            object.insert("resolvesTo".to_string(), Value::Object(resolves_to));
            insert_metrics(&mut object, &candidate_metric(beats, low_window.time));
            candidates.push(Value::Object(object));
        }
    }

    let mut sorted: Vec<&EnergyWindow> = windows.iter().collect();
    sorted.sort_by(|left, right| right.energy.total_cmp(&left.energy));
    let peak = sorted[0];
    let mut object = Map::new();
    object.insert("type".to_string(), json!("peak"));
    object.insert("role".to_string(), json!("avoid-exit"));
    object.insert("time".to_string(), json_number(peak.time));
    object.insert(
        "confidence".to_string(),
        json_number(round(min(0.95, 0.55 + peak.energy * 0.4))),
    );
    insert_metrics(&mut object, &candidate_metric(beats, peak.time));
    candidates.push(Value::Object(object));

    let mut releases: Vec<&EnergyWindow> = windows
        .iter()
        .filter(|window| window.time > peak.time + 8.0 && window.energy <= peak.energy * 0.82)
        .collect();
    releases.sort_by(|left, right| left.time.total_cmp(&right.time));
    if let Some(release) = releases.first() {
        let mut object = Map::new();
        object.insert("type".to_string(), json!("release"));
        object.insert("role".to_string(), json!("exit"));
        object.insert("time".to_string(), json_number(release.time));
        object.insert(
            "confidence".to_string(),
            json_number(round(min(
                0.92,
                0.5 + max(0.0, peak.energy - release.energy) * 0.6,
            ))),
        );
        insert_metrics(&mut object, &candidate_metric(beats, release.time));
        candidates.push(Value::Object(object));
    }

    let tail_start = max(0.0, duration - 16.0);
    let mut object = Map::new();
    object.insert("type".to_string(), json!("outro"));
    object.insert("role".to_string(), json!("exit"));
    object.insert("time".to_string(), json_number(round(tail_start)));
    object.insert("confidence".to_string(), json!(0.58));
    insert_metrics(&mut object, &candidate_metric(beats, tail_start));
    candidates.push(Value::Object(object));
}

/// `analyzeSectionCandidates(opts = {})`。
pub fn analyze_section_candidates(opts: &Value) -> Value {
    let fixture = truthy_or_object(opts.get("fixture"));
    let map = truthy_or_object(fixture.get("map"));
    let mut beats: Vec<Value> = match map.get("beats") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    beats.sort_by(|left, right| {
        number_or_nan(left.get("time")).total_cmp(&number_or_nan(right.get("time")))
    });

    let track = truthy_or_object(fixture.get("track"));
    let track_duration = to_number(and_prop(&track, "duration"));
    let map_duration = to_number(map.get("duration"));
    let last_beat_time = beats
        .last()
        .map(|beat| number_or_nan(beat.get("time")))
        .unwrap_or(0.0);
    let duration = max(max(track_duration, map_duration), last_beat_time);

    let mut candidates: Vec<Value> = Vec::new();
    add_energy_candidates(&mut candidates, &beats, duration);
    let lrc_lines: Vec<Value> = match opts.get("lrcLines") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    add_lyric_candidates(&mut candidates, &lrc_lines, &beats);

    json!({
        "track": track,
        "duration": json_number(round(duration)),
        "candidates": unique_candidates(candidates),
    })
}

fn truthy_or_object(value: Option<&Value>) -> Value {
    match value {
        Some(value) if js_truthy(value) => value.clone(),
        _ => json!({}),
    }
}

/// `scoreExit(candidate)`。
pub fn score_exit(candidate: Option<&Value>) -> f64 {
    let Some(candidate) = candidate else {
        return 0.0;
    };
    if !same_role(candidate, "exit") {
        return 0.0;
    }
    let confidence = candidate.get("confidence");
    let mut score = if truthy_or(confidence) {
        js_number(confidence.expect("已判真值"))
    } else {
        0.0
    };
    if same_type(candidate, "release") {
        score += 0.18;
    }
    if same_type(candidate, "outro") {
        score += 0.12;
    }
    if number_or_nan(candidate.get("energyAfter")) < number_or_nan(candidate.get("energyBefore")) {
        score += 0.08;
    }
    score
}

/// `scoreLateExit(candidate, duration)`（JS 私有，回放与 `exitBias: 'late'` 需要）。
pub fn score_late_exit(candidate: Option<&Value>, duration: f64) -> f64 {
    let Some(candidate) = candidate else {
        return 0.0;
    };
    if !same_role(candidate, "exit") {
        return 0.0;
    }
    let late_ratio = if duration > 0.0 {
        (number_or_nan(candidate.get("time")) / duration).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut score = score_exit(Some(candidate)) + late_ratio * 0.42;
    if same_type(candidate, "outro") {
        score += 0.26;
    }
    score
}

/// `scoreEntry(candidate)`。
pub fn score_entry(candidate: Option<&Value>) -> f64 {
    let Some(candidate) = candidate else {
        return 0.0;
    };
    if !same_role(candidate, "entry") {
        return 0.0;
    }
    let confidence = candidate.get("confidence");
    let mut score = if truthy_or(confidence) {
        js_number(confidence.expect("已判真值"))
    } else {
        0.0
    };
    if same_type(candidate, "pre-section") {
        score += 0.2;
    }
    if same_type(candidate, "chorus") || same_type(candidate, "hook") {
        score += 0.1;
    }
    if let Some(resolves_to) = candidate.get("resolvesTo") {
        if js_truthy(resolves_to)
            && (same_type(resolves_to, "chorus") || same_type(resolves_to, "hook"))
        {
            score += 0.08;
        }
    }
    score
}

/// `hasNearbyClosedOutgoingPhrase(exit, exits)`。
fn has_nearby_closed_outgoing_phrase(exit: Option<&Value>, exits: &[Value]) -> bool {
    let Some(exit) = exit else {
        return false;
    };
    if truthy_or(exit.get("text")) {
        return false;
    }
    exits.iter().any(|candidate| {
        js_truthy(candidate)
            && truthy_or(candidate.get("text"))
            && (to_number(candidate.get("time")) - to_number(exit.get("time"))).abs() <= 8.0
            && candidate.get("text").is_some_and(is_closed_outgoing_phrase)
    })
}

/// `evaluation.risks` 里是否包含某条风险。
fn risks_contain(evaluation: &Value, risk: &str) -> bool {
    evaluation
        .get("risks")
        .and_then(Value::as_array)
        .is_some_and(|risks| risks.iter().any(|item| item.as_str() == Some(risk)))
}

/// `evaluation.risks = Array.from(new Set([...risks, risk]))`。
fn append_risk(evaluation: &mut Value, risk: &str) {
    let mut risks: Vec<Value> = evaluation
        .get("risks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !risks.iter().any(|item| item.as_str() == Some(risk)) {
        risks.push(Value::String(risk.to_string()));
    }
    if let Some(object) = evaluation.as_object_mut() {
        object.insert("risks".to_string(), Value::Array(risks));
    }
}

fn pair_number(pair: &Value, key: &str) -> f64 {
    pair.get(key).and_then(Value::as_f64).unwrap_or(f64::NAN)
}

fn evaluation_dimension(pair: &Value, key: &str) -> f64 {
    pair.get("evaluation")
        .and_then(|evaluation| evaluation.get("dimensions"))
        .and_then(|dimensions| dimensions.get(key))
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN)
}

/// `scoreCandidatePair(exit, entry, fromAnalysis, toAnalysis, exitScore, exits = [])`
/// 的默认 `exitScore = scoreExit` 版本。
pub fn score_candidate_pair(
    exit: Option<&Value>,
    entry: Option<&Value>,
    from_analysis: &Value,
    to_analysis: &Value,
    exits: &[Value],
) -> Value {
    score_candidate_pair_with(exit, entry, from_analysis, to_analysis, exits, score_exit)
}

/// `scoreCandidatePair` 的自定义 `exitScore` 版本（`exitBias: 'late'` 时会传
/// `scoreLateExit`）。
pub fn score_candidate_pair_with<F>(
    exit: Option<&Value>,
    entry: Option<&Value>,
    from_analysis: &Value,
    to_analysis: &Value,
    exits: &[Value],
    exit_score: F,
) -> Value
where
    F: Fn(Option<&Value>) -> f64,
{
    let base_score = exit_score(exit) * 0.5 + score_entry(entry) * 0.5;
    let from_duration = to_number(and_prop(from_analysis, "duration"));
    let to_duration = to_number(and_prop(to_analysis, "duration"));
    let style_compatibility = infer_style_compatibility(from_analysis, to_analysis);

    let mut evaluation_opts = Map::new();
    evaluation_opts.insert("exit".to_string(), exit.cloned().unwrap_or(Value::Null));
    evaluation_opts.insert("entry".to_string(), entry.cloned().unwrap_or(Value::Null));
    evaluation_opts.insert("fromDuration".to_string(), json_number(from_duration));
    evaluation_opts.insert("toDuration".to_string(), json_number(to_duration));
    evaluation_opts.insert(
        "styleCompatibility".to_string(),
        style_compatibility.map(json_number).unwrap_or(Value::Null),
    );
    let mut evaluation = evaluate_transition_pair(&Value::Object(evaluation_opts));

    let near_closed_phrase = has_nearby_closed_outgoing_phrase(exit, exits);
    let mut pair_score = base_score * 0.7 + pair_number(&evaluation, "score") * 0.3;
    let recipe = evaluation
        .get("recipe")
        .and_then(Value::as_str)
        .unwrap_or("");
    if recipe == "lyric-handoff" {
        pair_score += 0.22;
    } else if recipe == "instrumental-outro-to-vocal-hook" {
        pair_score += 0.07;
    }
    if risks_contain(&evaluation, "closed outgoing phrase") {
        pair_score = min(pair_score, 0.74);
    }
    if near_closed_phrase {
        pair_score = min(pair_score, 0.74);
        append_risk(&mut evaluation, "near closed outgoing phrase");
    }

    let entry_pre_section = entry.is_some_and(|entry| same_type(entry, "pre-section"));
    let recipe_value = match evaluation.get("recipe").and_then(Value::as_str) {
        Some(recipe) if !recipe.is_empty() => Value::String(recipe.to_string()),
        _ => Value::String(
            if entry_pre_section {
                "outro-to-chorus"
            } else {
                "section-jump"
            }
            .to_string(),
        ),
    };

    json!({
        "exit": exit.cloned().unwrap_or(Value::Null),
        "entry": entry.cloned().unwrap_or(Value::Null),
        "recipe": recipe_value,
        "score": json_number(round(min(0.99, pair_score))),
        "evaluation": evaluation,
        "baseScore": json_number(base_score),
    })
}

/// 从 `structureMap` 里取候选集合；为空就回退到分析结果的 `candidates`。
fn candidate_source(structure: &Value, key: &str, analysis: &Value, role: &str) -> Vec<Value> {
    match structure.get(key).and_then(Value::as_array) {
        Some(items) if !items.is_empty() => items.clone(),
        _ => analysis
            .get("candidates")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|candidate| same_role(candidate, role))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// `chooseTransitionCandidates(fromAnalysis, toAnalysis, opts = {})`。
pub fn choose_transition_candidates(
    from_analysis: &Value,
    to_analysis: &Value,
    opts: &Value,
) -> Value {
    let late = opts.get("exitBias").and_then(Value::as_str) == Some("late");
    let from_duration = to_number(and_prop(from_analysis, "duration"));
    let exit_score = move |candidate: Option<&Value>| {
        if late {
            score_late_exit(candidate, from_duration)
        } else {
            score_exit(candidate)
        }
    };

    let from_structure = truthy_or_object(from_analysis.get("structureMap"));
    let to_structure = truthy_or_object(to_analysis.get("structureMap"));
    let protected_until = to_number(from_structure.get("protectedUntil"));

    let source_exits = candidate_source(&from_structure, "exitCandidates", from_analysis, "exit");
    let source_entries = candidate_source(&to_structure, "entryCandidates", to_analysis, "entry");

    let mut exits: Vec<Value> = source_exits
        .into_iter()
        .filter(|candidate| {
            same_role(candidate, "exit") && to_number(candidate.get("time")) >= protected_until
        })
        .collect();
    exits.sort_by(|left, right| {
        if let Some(ordering) = truthy_diff(exit_score(Some(left)) - exit_score(Some(right))) {
            return ordering;
        }
        let diff = if late {
            number_or_nan(right.get("time")) - number_or_nan(left.get("time"))
        } else {
            number_or_nan(left.get("time")) - number_or_nan(right.get("time"))
        };
        ascending_diff(diff).unwrap_or(Ordering::Equal)
    });

    let mut entries: Vec<Value> = source_entries
        .into_iter()
        .filter(|candidate| same_role(candidate, "entry"))
        .collect();
    entries.sort_by(|left, right| {
        if let Some(ordering) = truthy_diff(score_entry(Some(left)) - score_entry(Some(right))) {
            return ordering;
        }
        ascending_diff(number_or_nan(left.get("time")) - number_or_nan(right.get("time")))
            .unwrap_or(Ordering::Equal)
    });

    let mut pairs: Vec<Value> = Vec::new();
    for exit in exits.iter().take(6) {
        for entry in entries.iter().take(6) {
            pairs.push(score_candidate_pair_with(
                Some(exit),
                Some(entry),
                from_analysis,
                to_analysis,
                &exits,
                exit_score,
            ));
        }
    }
    pairs.sort_by(|left, right| {
        if let Some(ordering) =
            truthy_diff(pair_number(left, "score") - pair_number(right, "score"))
        {
            return ordering;
        }
        if let Some(ordering) = truthy_diff(
            evaluation_dimension(left, "lyricHandoff")
                - evaluation_dimension(right, "lyricHandoff"),
        ) {
            return ordering;
        }
        if let Some(ordering) =
            truthy_diff(exit_score(left.get("exit")) - exit_score(right.get("exit")))
        {
            return ordering;
        }
        truthy_diff(score_entry(left.get("entry")) - score_entry(right.get("entry")))
            .unwrap_or(Ordering::Equal)
    });

    let chosen = match pairs.first() {
        Some(chosen) => chosen.clone(),
        None => score_candidate_pair_with(
            exits.first(),
            entries.first(),
            from_analysis,
            to_analysis,
            &exits,
            exit_score,
        ),
    };

    json!({
        "recipe": chosen.get("recipe").cloned().unwrap_or(Value::Null),
        "exit": chosen.get("exit").cloned().unwrap_or(Value::Null),
        "entry": chosen.get("entry").cloned().unwrap_or(Value::Null),
        "score": chosen.get("score").cloned().unwrap_or(Value::Null),
        "evaluation": chosen.get("evaluation").cloned().unwrap_or(Value::Null),
        "protectedUntil": json_number(protected_until),
        "exitCandidateCount": exits.len(),
        "entryCandidateCount": entries.len(),
    })
}
