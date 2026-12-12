//! 第六十五刀「候选层」的回放：`cuefield-candidates-cases.jsonl` 每行一个用例，
//! `outputs` 全部由 JS 自己算出（见 `scripts/record-cuefield-candidates.js`），
//! 这里用 Rust 复刻同一条链路并逐字段比对 JSON。
//!
//! 调用链与录制器（`cuefield/mineradio-bridge.js:12-80` 的 analyzeCacheEntry）一致：
//!   1. `toTrack(entry)`：id/title/artist 取 track，duration = `rawMap.duration || 0`
//!   2. `normalizeMineradioBeatMap(track, rawMap)`
//!   3. `fixture.map = { ...rawMap, duration, gridStep, beats, gridBeats }`
//!   4. `analyzeSectionCandidates({ fixture, lrcLines: parseLrc(lrc) })`
//!   5. `buildCueProfile({ track, map, candidates })`
//!   6. `buildStructureMap({ profile, lrcLines })`
//!   7. `candidates = analysis.candidates ++ structureMap.exitCandidates ++ structureMap.entryCandidates`
//!   8. `chooseTransitionCandidates(fromCacheEntry, toCacheEntry, opts)`
//!
//! 三类用例：
//! - 主用例（input 里有 rawMap/lrc/to）：比对 normalizedMap / analyzed / chosen；
//! - 手搭 structureMap 的多 pair 用例（input.choose）：比对 chosen 的排序/并列裁决；
//! - 打分探针（input.probes）：比对 scoreExit / scoreEntry / scoreCandidatePair 的边界结果。
//!
//! 比对用 `serde_json::Value` 相等（对象键序不参与比较）。数字经 `json_number`
//! 落成「整数值写成整数」，与 `JSON.stringify` 的形态一致；NaN/Infinity 在
//! fixture 里是 `null`，Rust 侧同样经 `json_number` 变成 `Null`。

use mineradio_core::cuefield::{
    analyze_section_candidates, build_cue_profile, build_structure_map,
    choose_transition_candidates, normalize_mineradio_beat_map, parse_lrc, score_candidate_pair,
    score_entry, score_exit,
};
use mineradio_core::js::{js_truthy, json_number};
use serde_json::{json, Value};

fn load_cases() -> Vec<Value> {
    include_str!("fixtures/cuefield-candidates-cases.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 递归找第一处差异；路径形如 `outputs.chosen.exit.time`。
fn first_diff(expected: &Value, actual: &Value, path: &mut String) -> Option<String> {
    match (expected, actual) {
        (Value::Object(expected_map), Value::Object(actual_map)) => {
            for (key, expected_value) in expected_map {
                path.push('.');
                path.push_str(key);
                match actual_map.get(key) {
                    Some(actual_value) => {
                        if let Some(diff) = first_diff(expected_value, actual_value, path) {
                            return Some(diff);
                        }
                    }
                    None => {
                        return Some(format!("{path}: 缺少字段（期望 {expected_value}）"));
                    }
                }
                path.truncate(path.len() - key.len() - 1);
            }
            for key in actual_map.keys() {
                if !expected_map.contains_key(key) {
                    path.push('.');
                    path.push_str(key);
                    let value = &actual_map[key];
                    return Some(format!("{path}: 多出字段（实际 {value}）"));
                }
            }
            None
        }
        (Value::Array(expected_items), Value::Array(actual_items)) => {
            if expected_items.len() != actual_items.len() {
                return Some(format!(
                    "{path}: 数组长度不同（期望 {}，实际 {}）",
                    expected_items.len(),
                    actual_items.len()
                ));
            }
            for (index, (expected_item, actual_item)) in
                expected_items.iter().zip(actual_items).enumerate()
            {
                path.push_str(&format!("[{index}]"));
                if let Some(diff) = first_diff(expected_item, actual_item, path) {
                    return Some(diff);
                }
                path.truncate(path.len() - format!("[{index}]").len());
            }
            None
        }
        _ if expected == actual => None,
        _ => Some(format!("{path}: 期望 {expected}，实际 {actual}")),
    }
}

fn assert_same_case(name: &str, expected: &Value, actual: &Value) {
    let mut path = String::from("outputs");
    if let Some(diff) = first_diff(expected, actual, &mut path) {
        panic!("[{name}] 第一处差异 {diff}");
    }
}

/// `toTrack(entry)`：`id/title/artist` 取 track（假值回空串），
/// `duration = (entry.map && entry.map.duration) || 0`。
fn to_track(track: &Value, raw_map: &Value) -> Value {
    let truthy_or_empty = |key: &str| match track.get(key) {
        Some(value) if js_truthy(value) => value.clone(),
        _ => Value::String(String::new()),
    };
    let duration = match raw_map.get("duration") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => json!(0),
    };
    json!({
        "id": truthy_or_empty("id"),
        "title": truthy_or_empty("title"),
        "artist": truthy_or_empty("artist"),
        "duration": duration,
    })
}

/// `map = { ...rawMap, duration: analysis.track.duration, gridStep: analysis.analysis.gridStep,
/// beats: analysis.analysis.beats, gridBeats: analysis.analysis.gridBeats }`
fn fixture_map(raw_map: &Value, normalized: &Value) -> Value {
    let mut map = raw_map.as_object().cloned().unwrap_or_default();
    map.insert(
        "duration".to_string(),
        normalized["track"]["duration"].clone(),
    );
    for key in ["gridStep", "beats", "gridBeats"] {
        map.insert(key.to_string(), normalized["analysis"][key].clone());
    }
    Value::Object(map)
}

/// 一侧（from / to）的完整链路，返回 `(normalizedMap, analyzed, cacheEntry)`。
///
/// `cacheEntry` 是 `analyzeCacheEntry` 返回的形状：`{ ...analysis, candidates, structureMap }`，
/// 真实链路把它继续喂给 `chooseTransitionCandidates`。
fn run_side(side: &Value) -> (Value, Value, Value) {
    let track = side.get("track").cloned().unwrap_or_else(|| json!({}));
    let raw_map = side.get("rawMap").cloned().unwrap_or_else(|| json!({}));
    let lrc_text = side.get("lrc").and_then(Value::as_str).unwrap_or("");

    let bridge_track = to_track(&track, &raw_map);
    let normalized = normalize_mineradio_beat_map(&bridge_track, &raw_map);
    let map = fixture_map(&raw_map, &normalized);
    let lrc_lines = parse_lrc(lrc_text);

    let analysis = analyze_section_candidates(&json!({
        "fixture": {
            "track": normalized["track"].clone(),
            "map": map.clone(),
        },
        "lrcLines": lrc_lines.clone(),
    }));
    let profile = build_cue_profile(&json!({
        "track": analysis["track"].clone(),
        "map": map,
        "candidates": analysis["candidates"].clone(),
    }));
    let structure = build_structure_map(&json!({
        "profile": profile,
        "lrcLines": lrc_lines,
    }));

    let mut candidates: Vec<Value> = analysis["candidates"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    candidates.extend(
        structure["exitCandidates"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
    );
    candidates.extend(
        structure["entryCandidates"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
    );
    let mut cache_entry = analysis.as_object().cloned().unwrap_or_default();
    cache_entry.insert("candidates".to_string(), Value::Array(candidates));
    cache_entry.insert("structureMap".to_string(), structure);
    (normalized, analysis, Value::Object(cache_entry))
}

fn run_main_case(input: &Value) -> Value {
    let (from_normalized, from_analysis, from_cache) = run_side(input);
    let (_, _, to_cache) = run_side(&input["to"]);
    let opts = input.get("opts").cloned().unwrap_or_else(|| json!({}));
    let chosen = choose_transition_candidates(&from_cache, &to_cache, &opts);
    json!({
        "normalizedMap": from_normalized,
        "analyzed": from_analysis,
        "chosen": chosen,
    })
}

fn run_choose_case(input: &Value) -> Value {
    let choose = &input["choose"];
    let opts = choose.get("opts").cloned().unwrap_or_else(|| json!({}));
    json!({
        "chosen": choose_transition_candidates(
            &choose["fromAnalysis"],
            &choose["toAnalysis"],
            &opts,
        ),
    })
}

/// 打分探针：把 fixture 里存的字符串数（`'NaN'` / `'Infinity'`）交给 JS 值语义。
fn run_score_probe(probe: &Value) -> Value {
    let fn_name = probe["fn"].as_str().expect("fn 是字符串");
    match fn_name {
        "scoreExit" => json_number(score_exit(probe.get("candidate"))),
        "scoreEntry" => json_number(score_entry(probe.get("candidate"))),
        "scoreCandidatePair" => {
            let from = probe.get("from").cloned().unwrap_or_else(|| json!({}));
            let to = probe.get("to").cloned().unwrap_or_else(|| json!({}));
            let exits: Vec<Value> = probe["exits"].as_array().cloned().unwrap_or_default();
            let pair =
                score_candidate_pair(probe.get("exit"), probe.get("entry"), &from, &to, &exits);
            pair["score"].clone()
        }
        other => panic!("未知探针函数：{other}"),
    }
}

fn run_probe_case(case: &Value) -> Value {
    let input = &case["input"];
    let expected = &case["outputs"]["scores"];
    let probes = input["probes"].as_array().expect("probes 是数组");
    let scores: Vec<Value> = probes
        .iter()
        .enumerate()
        .map(|(index, probe)| {
            let expected_item = &expected[index];
            assert_eq!(
                probe["name"], expected_item["name"],
                "探针顺序与录制器不一致：第 {index} 个"
            );
            json!({
                "name": probe["name"].clone(),
                "result": run_score_probe(probe),
            })
        })
        .collect();
    json!({ "scores": scores })
}

#[test]
fn cuefield_candidates_matches_every_recorded_case() {
    let cases = load_cases();
    assert!(
        cases.len() >= 12,
        "样本太少：{}（任务要求至少 12 个）",
        cases.len()
    );

    let mut main_cases = 0;
    let mut choose_cases = 0;
    let mut probe_cases = 0;
    let mut chosen_null_exit = 0;
    let mut multi_pair_chosen = 0;
    let mut late_bias_chosen = 0;
    let mut analyzed_with_peak = 0;
    let mut analyzed_with_lyric_entry = 0;
    let mut normalized_array_primary = 0;

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let input = &case["input"];
        let expected = &case["outputs"];

        let actual = if let Some(probes) = input.get("probes") {
            probe_cases += 1;
            assert!(
                probes.as_array().is_some_and(|items| items.len() >= 20),
                "[{name}] 打分探针太少"
            );
            run_probe_case(case)
        } else if input.get("choose").is_some() {
            choose_cases += 1;
            run_choose_case(input)
        } else {
            main_cases += 1;
            run_main_case(input)
        };

        assert_same_case(name, expected, &actual);

        // 记录分支覆盖，测试末尾断言这些路径真被 fixture 钉到。
        if let Some(chosen) = expected.get("chosen") {
            if chosen["exit"].is_null() {
                chosen_null_exit += 1;
            }
            if chosen["exitCandidateCount"]
                .as_f64()
                .is_some_and(|n| n > 1.0)
            {
                multi_pair_chosen += 1;
            }
            if chosen["score"].as_f64().is_some_and(|score| score > 0.95) {
                late_bias_chosen += 1;
            }
        }
        if let Some(candidates) = expected
            .get("analyzed")
            .and_then(|a| a["candidates"].as_array())
        {
            if candidates.iter().any(|c| c["type"] == "peak") {
                analyzed_with_peak += 1;
            }
            if candidates
                .iter()
                .any(|c| c["role"] == "entry" && c["source"] == "lyric")
            {
                analyzed_with_lyric_entry += 1;
            }
        }
        if expected
            .get("normalizedMap")
            .and_then(|n| n["analysis"]["beats"].as_array())
            .is_some_and(|beats| {
                beats.iter().any(|beat| {
                    beat["primary"].is_boolean()
                        || beat["camera"].is_boolean()
                        || beat["pulse"].is_boolean()
                })
            })
        {
            normalized_array_primary += 1;
        }
    }

    assert_eq!(
        main_cases + choose_cases + probe_cases,
        cases.len(),
        "用例分类数与总数不一致"
    );
    assert!(main_cases >= 12, "主链路用例太少：{main_cases}");
    assert!(choose_cases >= 2, "多 pair 排序用例太少：{choose_cases}");
    assert!(probe_cases >= 1, "打分探针用例缺失");
    assert!(chosen_null_exit >= 1, "chosen.exit = null 的兜底样本缺失");
    assert!(
        multi_pair_chosen >= 2,
        "多 pair 排序样本太少：{multi_pair_chosen}"
    );
    assert!(
        late_bias_chosen >= 1,
        "exitBias: 'late' 高分样本缺失：{late_bias_chosen}"
    );
    assert!(analyzed_with_peak >= 3, "energy peak 候选样本太少");
    assert!(
        analyzed_with_lyric_entry >= 2,
        "lyric entry 候选样本太少：{analyzed_with_lyric_entry}"
    );
    assert!(
        normalized_array_primary >= 1,
        "数组形态 beat 的 primary/camera/pulse 布尔样本缺失"
    );
}

/// 每个用例都要能被单独定位：名字唯一且非空。
#[test]
fn cuefield_candidates_case_names_are_unique() {
    let cases = load_cases();
    let mut names = std::collections::HashSet::new();
    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        assert!(!name.is_empty(), "用例名不能为空");
        assert!(names.insert(name.to_string()), "用例名重复：{name}");
    }
}
