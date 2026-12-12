//! `cuefield/structure-map.js` 的 Rust 复刻：结构图（hook / 段落 / 退出候选）。
//!
//! 这个模块只 `require('./cue-profile')` 的 `round` / `toNumber`，所以复用
//! [`super::cue_profile::round_cue`] / [`super::cue_profile::to_number_opt`]：
//! `round` 没有 `Number.EPSILON`，`toNumber` 对非有限值给 fallback（默认 0）。
//!
//! 两处「引用同一性」必须用下标模拟：
//! - `phrases.indexOf(signature.phrase)` —— 不能按值查重（phrase 可能值相同）；
//! - `signature.phrase.start/end/energy` —— 都按对象下标回读。
//!
//! `signature.end || signature.phrase.end` 与 `...(signature.end ? {end} : {})`
//! 用的是 JS 真值：`0` / `null` / `''` 都算没有 `end`。

use super::cue_profile::{round_cue, to_number_opt};
use crate::js::{js_len, js_string, js_trim, js_truthy, json_number};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::collections::HashMap;

fn to_number(value: &Value) -> f64 {
    to_number_opt(Some(value), 0.0)
}

fn average(values: &[f64]) -> f64 {
    let mut count = 0usize;
    let mut sum = 0.0f64;
    for value in values {
        if value.is_finite() {
            sum += value;
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        sum / count as f64
    }
}

fn array_field<'a>(base: &'a Value, key: &str) -> &'a [Value] {
    if !js_truthy(base) {
        return &[];
    }
    match base.get(key) {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

/// `String(line && line.normalized || '').trim()`。
fn trimmed_normalized(line: &Value) -> String {
    if !js_truthy(line) {
        return String::new();
    }
    let value = match line.get("normalized") {
        Some(value) if js_truthy(value) => value,
        _ => return String::new(),
    };
    let text = js_string(value);
    js_trim(&text).to_string()
}

/// Map 键里的数字部分：`String(time)`。`-0` 与 `0` 在 JS 里都是 `"0"`。
fn number_key(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// `repeatedLyricTimes(lines)`：重复出现的歌词行的时间（组内原序，最后整体升序）。
fn repeated_lyric_times(lines: &[Value]) -> Vec<f64> {
    let mut groups: Vec<Vec<f64>> = Vec::new();
    let mut group_by_key: HashMap<String, usize> = HashMap::new();
    for line in lines {
        let key = trimmed_normalized(line);
        if js_len(&key) < 4 {
            continue;
        }
        let time = to_number_opt(line.get("time"), 0.0);
        match group_by_key.get(&key) {
            Some(&index) => groups[index].push(time),
            None => {
                group_by_key.insert(key, groups.len());
                groups.push(vec![time]);
            }
        }
    }
    let mut times: Vec<f64> = groups
        .into_iter()
        .filter(|group| group.len() >= 2)
        .flatten()
        .collect();
    times.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
    times
}

/// 重复的相邻两块歌词。
struct LyricBlock {
    lines: Vec<Value>,
    occurrences: usize,
    first_time: f64,
}

/// `repeatedLyricBlocks(lines)`：相邻歌词对重复 ≥2 次。
fn repeated_lyric_blocks(lines: &[Value]) -> Vec<LyricBlock> {
    let mut unique: Vec<Value> = Vec::new();
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for line in lines {
        let normalized = trimmed_normalized(line);
        let time = to_number_opt(line.get("time"), f64::NAN);
        if js_len(&normalized) < 4 || !time.is_finite() {
            continue;
        }
        let key = (normalized.clone(), number_key(time));
        if seen.contains_key(&key) {
            continue;
        }
        seen.insert(key, unique.len());
        let mut entry = Map::new();
        crate::js::js_assign_into(&mut entry, line);
        entry.insert("normalized".to_string(), Value::String(normalized));
        entry.insert("time".to_string(), json_number(time));
        unique.push(Value::Object(entry));
    }
    unique.sort_by(|left, right| {
        to_number(&left["time"])
            .partial_cmp(&to_number(&right["time"]))
            .unwrap_or(Ordering::Equal)
    });

    let mut pairs: Vec<Vec<usize>> = Vec::new();
    let mut pair_by_key: HashMap<(String, String), usize> = HashMap::new();
    for index in 0..unique.len().saturating_sub(1) {
        let first = trimmed_normalized(&unique[index]);
        let second = trimmed_normalized(&unique[index + 1]);
        if js_len(&first) < 4 || js_len(&second) < 4 || first == second {
            continue;
        }
        let key = (first, second);
        match pair_by_key.get(&key) {
            Some(&pair_index) => pairs[pair_index].push(index),
            None => {
                pair_by_key.insert(key, pairs.len());
                pairs.push(vec![index]);
            }
        }
    }

    // `repeated.flatMap(indexes => indexes.map(firstIndex => ({...})))`：
    // 组按 pairs 的插入序，组内的块按出现顺序。
    let mut blocks = Vec::new();
    for indexes in pairs.into_iter().filter(|indexes| indexes.len() >= 2) {
        let occurrences = indexes.len();
        for first_index in indexes {
            let end = (first_index + 2).min(unique.len());
            blocks.push(LyricBlock {
                lines: unique[first_index..end].to_vec(),
                occurrences,
                first_time: to_number(&unique[first_index]["time"]),
            });
        }
    }
    blocks.sort_by(|left, right| {
        left.first_time
            .partial_cmp(&right.first_time)
            .unwrap_or(Ordering::Equal)
    });
    blocks
}

/// `phraseForTime(phrases, time)`：时间落进哪一句（返回下标，模拟对象引用）。
fn phrase_for_time(phrases: &[Value], time: f64) -> Option<usize> {
    phrases.iter().position(|phrase| {
        time >= to_number(phrase.get("start").unwrap_or(&Value::Null))
            && time < to_number(phrase.get("end").unwrap_or(&Value::Null))
    })
}

struct Signature {
    phrase_index: Option<usize>,
    end: Option<Value>,
    source: &'static str,
    confidence: f64,
    type_: Option<&'static str>,
    repeated_line_count: Option<usize>,
    repeated_block_count: Option<usize>,
    energy_lift: Option<f64>,
    sustained_energy: Option<bool>,
}

fn signature_phrase(profile: &Value, lrc_lines: &[Value]) -> Signature {
    let phrases = array_field(profile, "phrases");
    let mean = average(
        &phrases
            .iter()
            .map(|phrase| to_number_opt(phrase.get("energy"), f64::NAN))
            .collect::<Vec<_>>(),
    );

    for block in repeated_lyric_blocks(lrc_lines) {
        let block_phrases: Vec<usize> = block
            .lines
            .iter()
            .filter_map(|line| {
                phrase_for_time(phrases, to_number(line.get("time").unwrap_or(&Value::Null)))
            })
            .collect();
        let (Some(&first), Some(&last)) = (block_phrases.first(), block_phrases.last()) else {
            continue;
        };
        let sustained_energy = block_phrases.len() == block.lines.len()
            && block_phrases.iter().all(|&index| {
                to_number(phrases[index].get("energy").unwrap_or(&Value::Null)) >= mean * 0.95
            });
        if sustained_energy {
            let energy_lift = average(
                &block_phrases
                    .iter()
                    .map(|&index| to_number(phrases[index].get("energy").unwrap_or(&Value::Null)))
                    .collect::<Vec<_>>(),
            ) - mean;
            return Signature {
                phrase_index: Some(first),
                end: phrases[last].get("end").cloned(),
                source: "lyric+beat",
                confidence: 0.88,
                type_: None,
                repeated_line_count: Some(block.lines.len()),
                repeated_block_count: Some(block.occurrences),
                energy_lift: Some(energy_lift),
                sustained_energy: Some(true),
            };
        }
    }

    let repeated_times = repeated_lyric_times(lrc_lines);
    let lyric_phrase = repeated_times.iter().find_map(|&time| {
        let index = phrase_for_time(phrases, time)?;
        if to_number(phrases[index].get("energy").unwrap_or(&Value::Null)) >= mean * 0.95 {
            Some(index)
        } else {
            None
        }
    });
    if let Some(index) = lyric_phrase {
        return Signature {
            phrase_index: Some(index),
            end: None,
            source: "lyric+beat",
            confidence: 0.5,
            type_: Some("hook-candidate"),
            repeated_line_count: None,
            repeated_block_count: None,
            energy_lift: None,
            sustained_energy: None,
        };
    }

    let mut sustained: Option<usize> = None;
    for index in 0..phrases.len() {
        if index == 0 {
            continue;
        }
        if to_number(phrases[index].get("energy").unwrap_or(&Value::Null)) >= mean * 1.05
            && phrases.get(index + 1).is_some()
            && to_number(phrases[index + 1].get("energy").unwrap_or(&Value::Null)) >= mean * 0.95
        {
            sustained = Some(index);
            break;
        }
    }
    let fallback_index = match sustained {
        Some(index) => Some(index),
        None => {
            let mut rest: Vec<usize> = (1..phrases.len()).collect();
            rest.sort_by(|&left, &right| {
                to_number(phrases[right].get("energy").unwrap_or(&Value::Null))
                    .partial_cmp(&to_number(
                        phrases[left].get("energy").unwrap_or(&Value::Null),
                    ))
                    .unwrap_or(Ordering::Equal)
            });
            rest.first()
                .copied()
                .or(if phrases.is_empty() { None } else { Some(0) })
        }
    };
    Signature {
        phrase_index: fallback_index,
        end: None,
        source: "beat-only",
        confidence: if sustained.is_some() { 0.62 } else { 0.42 },
        type_: Some("drop"),
        repeated_line_count: None,
        repeated_block_count: None,
        energy_lift: None,
        sustained_energy: None,
    }
}

/// `latePenalty(exitRatio)`。
fn late_penalty(exit_ratio: f64) -> f64 {
    if exit_ratio <= 0.65 {
        return 0.0;
    }
    if exit_ratio <= 0.78 {
        return round_cue((exit_ratio - 0.65) / 0.13 * 0.25);
    }
    round_cue(0.45 + (0.2f64).min((exit_ratio - 0.78) * 0.5))
}

/// `buildVocalWindows(lines, duration)`。
fn build_vocal_windows(lines: &[Value], duration: Option<&Value>) -> Vec<Value> {
    let mut times: Vec<f64> = Vec::new();
    for line in lines {
        if !js_truthy(line) {
            continue;
        }
        let inner = match line.get("normalized") {
            Some(value) if js_truthy(value) => value,
            _ => match line.get("text") {
                Some(value) => value,
                None => continue,
            },
        };
        if !js_truthy(inner) {
            continue;
        }
        let text = js_string(inner);
        if js_trim(&text).is_empty() {
            continue;
        }
        let time = to_number_opt(line.get("time"), f64::NAN);
        if !time.is_finite() {
            continue;
        }
        times.push(time);
    }
    times.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
    let mut seen: Vec<f64> = Vec::new();
    let mut timed: Vec<f64> = Vec::new();
    for time in times {
        let key = round_cue(time);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        timed.push(time);
    }

    let mut windows = Vec::new();
    for (index, &start) in timed.iter().enumerate() {
        let estimated_end = match timed.get(index + 1) {
            Some(&next) => (start + 6.5).min((start + 0.8).max(next - 0.18)),
            None => start + 4.5,
        };
        let end = round_cue((start.max(to_number_opt(duration, estimated_end))).min(estimated_end));
        let start = round_cue(start);
        if end > start {
            windows.push(json!({
                "start": json_number(start),
                "end": json_number(end),
            }));
        }
    }
    windows
}

/// `buildExitCandidates(profile, protectedUntil)`。
fn build_exit_candidates(profile: &Value, protected_until: f64) -> Vec<Value> {
    let phrases = array_field(profile, "phrases");
    let duration = to_number_opt(profile.get("duration"), 0.0);
    let search_start = protected_until;
    let search_end = search_start.max(duration - 8.0);
    let mut candidates = Vec::new();
    for (index, phrase) in phrases.iter().enumerate() {
        let time = to_number(phrase.get("end").unwrap_or(&Value::Null));
        if time < search_start || time > search_end {
            continue;
        }
        let next = phrases.get(index + 1);
        let before = to_number(phrase.get("energy").unwrap_or(&Value::Null));
        let after = match next {
            Some(next) => to_number(next.get("energy").unwrap_or(&Value::Null)),
            None => before,
        };
        let delta = after - before;
        let exit_ratio = if duration > 0.0 {
            round_cue(time / duration)
        } else {
            0.0
        };
        let candidate_type = if time == protected_until {
            "post-hook-boundary"
        } else if delta <= -0.08 {
            "release"
        } else {
            "phrase-boundary"
        };
        candidates.push(json!({
            "type": candidate_type,
            "role": "exit",
            "source": "structure",
            "time": json_number(round_cue(time)),
            "confidence": json_number(round_cue((0.58 - delta * 0.5).clamp(0.35, 0.9))),
            "energyBefore": json_number(round_cue(before)),
            "energyAfter": json_number(round_cue(after)),
            "beatStability": 0,
            "lowDensity": 0,
            "vocalDensity": 0,
            "exitRatio": json_number(exit_ratio),
            "latePenalty": json_number(late_penalty(exit_ratio)),
        }));
    }
    if candidates.is_empty() && duration > protected_until {
        let time = protected_until.max(duration - 2.0);
        let raw_ratio = time / duration;
        candidates.push(json!({
            "type": "natural-tail",
            "role": "exit",
            "source": "structure",
            "time": json_number(round_cue(time)),
            "confidence": 0.35,
            "energyBefore": 0,
            "energyAfter": 0,
            "beatStability": 0,
            "lowDensity": 0,
            "vocalDensity": 0,
            "exitRatio": if duration > 0.0 { json_number(round_cue(raw_ratio)) } else { json_number(0.0) },
            "latePenalty": if duration > 0.0 { json_number(late_penalty(raw_ratio)) } else { json_number(0.0) },
        }));
    }
    candidates
}

/// `...(signature.repeatedLineCount ? {...} : {})` 的公共片段。
fn evidence_fields(signature: &Signature) -> Option<Value> {
    let count = signature.repeated_line_count?;
    let energy_lift = round_cue(signature.energy_lift.unwrap_or(0.0));
    Some(json!({
        "repeatedLineCount": count,
        "repeatedBlockCount": signature.repeated_block_count.unwrap_or(0),
        "energyLift": json_number(energy_lift),
        "sustainedEnergy": signature.sustained_energy.unwrap_or(false),
        "evidence": {
            "repeatedLineCount": count,
            "repeatedBlockCount": signature.repeated_block_count.unwrap_or(0),
            "energyLift": json_number(energy_lift),
            "sustainedEnergy": signature.sustained_energy.unwrap_or(false),
        },
    }))
}

fn apply_evidence(target: &mut Map<String, Value>, signature: &Signature) {
    if let Some(fields) = evidence_fields(signature) {
        for (key, value) in fields.as_object().into_iter().flatten() {
            target.insert(key.clone(), value.clone());
        }
    }
}

/// `buildStructureMap(opts = {})`。
pub fn build_structure_map(opts: &Value) -> Value {
    let empty = json!({});
    let profile = match opts.get("profile") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => empty.clone(),
    };
    let lrc_lines: Vec<Value> = array_field(opts, "lrcLines").to_vec();
    let phrases: Vec<Value> = array_field(&profile, "phrases").to_vec();
    let signature = signature_phrase(&profile, &lrc_lines);

    let protected_until = match signature.phrase_index {
        Some(index) => {
            let phrase = &phrases[index];
            let end_value = match signature.end.as_ref() {
                Some(value) if js_truthy(value) => Some(value.clone()),
                _ => phrase.get("end").cloned(),
            };
            round_cue(to_number(end_value.as_ref().unwrap_or(&Value::Null)))
        }
        None => round_cue(to_number_opt(profile.get("duration"), 0.0).min(32.0)),
    };

    let fallback_entry = json!({
        "type": "start",
        "role": "entry",
        "source": "fallback",
        "time": 0,
        "confidence": 0.35,
        "energyBefore": 0,
        "energyAfter": 0,
        "vocalDensity": 0,
        "lowDensity": 0,
        "beatStability": 0,
        "playFrom": 0,
        "landingAt": 0,
        "landingType": "start",
    });
    let signature_type = if signature.source == "lyric+beat" {
        signature.type_.unwrap_or("hook")
    } else {
        signature.type_.unwrap_or("drop")
    };

    let mut signature_entry: Option<Value> = None;
    if let Some(index) = signature.phrase_index {
        if signature.confidence >= 0.6 {
            let phrase = &phrases[index];
            let start = round_cue(to_number(phrase.get("start").unwrap_or(&Value::Null)));
            let mut entry = Map::new();
            entry.insert(
                "type".to_string(),
                Value::String(signature_type.to_string()),
            );
            entry.insert("role".to_string(), Value::String("entry".to_string()));
            entry.insert(
                "source".to_string(),
                Value::String(signature.source.to_string()),
            );
            entry.insert("time".to_string(), json_number(start));
            entry.insert("confidence".to_string(), json_number(signature.confidence));
            entry.insert("energyBefore".to_string(), json_number(0.0));
            entry.insert(
                "energyAfter".to_string(),
                json_number(round_cue(to_number(
                    phrase.get("energy").unwrap_or(&Value::Null),
                ))),
            );
            entry.insert(
                "vocalDensity".to_string(),
                json_number(if signature.source == "lyric+beat" {
                    0.7
                } else {
                    0.0
                }),
            );
            entry.insert("lowDensity".to_string(), json_number(0.0));
            entry.insert("beatStability".to_string(), json_number(0.0));
            entry.insert("playFrom".to_string(), json_number(start));
            entry.insert("landingAt".to_string(), json_number(start));
            entry.insert(
                "landingType".to_string(),
                Value::String(signature_type.to_string()),
            );
            apply_evidence(&mut entry, &signature);
            signature_entry = Some(Value::Object(entry));
        }
    }

    let prior_phrase: Option<Value> = match signature.phrase_index {
        Some(index) if index > 0 => Some(phrases[index - 1].clone()),
        _ => None,
    };

    let mut pre_hook_entry: Option<Value> = None;
    if let (Some(entry), Some(prior)) = (&signature_entry, &prior_phrase) {
        if let Some(index) = signature.phrase_index {
            let phrase = &phrases[index];
            let prior_start = round_cue(to_number(prior.get("start").unwrap_or(&Value::Null)));
            let mut pre_hook = Map::new();
            pre_hook.insert("type".to_string(), Value::String("pre-hook".to_string()));
            pre_hook.insert("role".to_string(), Value::String("entry".to_string()));
            pre_hook.insert(
                "source".to_string(),
                Value::String(signature.source.to_string()),
            );
            pre_hook.insert("time".to_string(), json_number(prior_start));
            pre_hook.insert(
                "confidence".to_string(),
                json_number(round_cue((signature.confidence - 0.08).max(0.35))),
            );
            pre_hook.insert(
                "resolvesTo".to_string(),
                json!({
                    "type": entry.get("type").cloned().unwrap_or(Value::Null),
                    "time": entry.get("time").cloned().unwrap_or(Value::Null),
                }),
            );
            pre_hook.insert(
                "energyBefore".to_string(),
                json_number(round_cue(to_number(
                    prior.get("energy").unwrap_or(&Value::Null),
                ))),
            );
            pre_hook.insert(
                "energyAfter".to_string(),
                json_number(round_cue(to_number(
                    phrase.get("energy").unwrap_or(&Value::Null),
                ))),
            );
            pre_hook.insert("vocalDensity".to_string(), json_number(0.0));
            pre_hook.insert("lowDensity".to_string(), json_number(0.0));
            pre_hook.insert("beatStability".to_string(), json_number(0.0));
            pre_hook.insert("playFrom".to_string(), json_number(prior_start));
            pre_hook.insert(
                "landingAt".to_string(),
                entry.get("landingAt").cloned().unwrap_or(Value::Null),
            );
            pre_hook.insert(
                "landingType".to_string(),
                entry.get("landingType").cloned().unwrap_or(Value::Null),
            );
            pre_hook_entry = Some(Value::Object(pre_hook));
        }
    }

    let mut sections = Vec::new();
    if let (Some(prior), Some(pre_hook)) = (&prior_phrase, &pre_hook_entry) {
        let mut section = Map::new();
        crate::js::js_assign_into(&mut section, prior);
        section.insert("type".to_string(), Value::String("pre-hook".to_string()));
        section.insert(
            "confidence".to_string(),
            pre_hook.get("confidence").cloned().unwrap_or(Value::Null),
        );
        section.insert(
            "source".to_string(),
            Value::String(signature.source.to_string()),
        );
        apply_evidence(&mut section, &signature);
        sections.push(Value::Object(section));
    }
    if let Some(index) = signature.phrase_index {
        let phrase = &phrases[index];
        let mut section = Map::new();
        crate::js::js_assign_into(&mut section, phrase);
        if let Some(end) = signature.end.as_ref().filter(|value| js_truthy(value)) {
            section.insert("end".to_string(), end.clone());
        }
        section.insert(
            "type".to_string(),
            Value::String(signature_type.to_string()),
        );
        section.insert("confidence".to_string(), json_number(signature.confidence));
        section.insert(
            "source".to_string(),
            Value::String(signature.source.to_string()),
        );
        apply_evidence(&mut section, &signature);
        sections.push(Value::Object(section));
    }

    let mut entry_candidates = vec![fallback_entry];
    if let Some(pre_hook) = pre_hook_entry {
        entry_candidates.push(pre_hook);
    }
    if let Some(entry) = signature_entry {
        entry_candidates.push(entry);
    }

    json!({
        "duration": json_number(round_cue(to_number(
            profile.get("duration").unwrap_or(&Value::Null),
        ))),
        "structureSource": signature.source,
        "structureConfidence": json_number(signature.confidence),
        "protectedUntil": json_number(protected_until),
        "sections": sections,
        "vocalWindows": build_vocal_windows(&lrc_lines, profile.get("duration")),
        "exitCandidates": build_exit_candidates(&profile, protected_until),
        "entryCandidates": entry_candidates,
    })
}
