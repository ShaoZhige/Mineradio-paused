//! `cuefield/transition-evaluator.js` 的 Rust 复刻：给「出点 × 入点」打一个过渡评估分。
//!
//! | JS | Rust |
//! |---|---|
//! | `toNumber` / `round` / `clamp01` | [`super::cue_profile::to_number_opt`] / `round_cue` / 私有 `clamp01` |
//! | `textOf` / `normalizedText` | 私有 `text_of` / `normalized_text` |
//! | `isClosedOutgoingPhrase` | [`is_closed_outgoing_phrase`] |
//! | `inferStyleCompatibility` | [`infer_style_compatibility`] |
//! | `evaluateTransitionPair` | [`evaluate_transition_pair`] |
//!
//! `section-candidates.js` 从本模块 import 三个函数
//! （`evaluateTransitionPair` / `inferStyleCompatibility` / `isClosedOutgoingPhrase`），
//! 所以第六十五刀必须先把这一层搬过来；`transition-window-planner.js` 第六十六刀再直接复用。
//!
//! 三处容易抄错的语义：
//! - `scoreStyleCompatibility(value)` 的 `value == null` 只认 `null` / `undefined`，
//!   **不认** `0` / `''` / `false`（它们会走 `clamp01` 变成 0）。
//! - `profileForTitle` 的 `text.includes(pattern)` 是**子串**匹配（`'acdc'` 命中
//!   `'acdc highway to hell'`），不是分词。
//! - `titleOfAnalysis` 的 `[artist, title].filter(Boolean).join(' ')`：假值（含 `0` / `''`）
//!   会被丢掉，剩下的按 `String()` 拼起来再 `normalizedText`。
//!
//! 已知与 JS 的差异（只影响非 ASCII 歌名，见文件末尾 `known divergences`）：
//! - `String.prototype.toLowerCase()` 的个别 Unicode 特例（如 `İ` → `i̇`）在 Rust 里是
//!   `to_lowercase()`，两者对土耳其语等少数码点展开不同；本仓 fixture 只用 ASCII 歌名。

use super::cue_profile::{round_cue, to_number_opt};
use super::js_value::{and_prop, max, min};
use crate::js::{js_number, js_string, js_trim, js_truthy, json_number};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::OnceLock;

/// `toNumber(value)`（fallback 为 0）。
fn to_number(value: &Value) -> f64 {
    to_number_opt(Some(value), 0.0)
}

/// `clamp01(value)`：`Math.max(0, Math.min(1, toNumber(value)))`。
fn clamp01(value: &Value) -> f64 {
    let number = to_number(value);
    max(0.0, min(1.0, number))
}

/// `String(candidate && candidate.text || '').trim()`。
fn text_of(candidate: Option<&Value>) -> String {
    let raw = match candidate {
        // `candidate && candidate.text`：candidate 为假值时整个表达式就是 candidate。
        Some(candidate) if js_truthy(candidate) => {
            candidate.get("text").cloned().unwrap_or(Value::Null)
        }
        Some(candidate) => candidate.clone(),
        None => Value::Null,
    };
    // `... || ''`：`undefined` 在 Rust 侧统一用 `Null` 表示（`String(null)` 会变 "null"，
    // 所以必须先判假值再 `String()`）。
    let chosen = if js_truthy(&raw) {
        raw
    } else {
        Value::String(String::new())
    };
    js_trim(&js_string(&chosen)).to_string()
}

fn non_word_regex() -> &'static regex::Regex {
    static REGEX: OnceLock<regex::Regex> = OnceLock::new();
    REGEX.get_or_init(|| regex::Regex::new(r"[^\p{L}\p{N}'\s]+").expect("合法正则"))
}

fn whitespace_regex() -> &'static regex::Regex {
    static REGEX: OnceLock<regex::Regex> = OnceLock::new();
    REGEX.get_or_init(|| regex::Regex::new(r"\s+").expect("合法正则"))
}

/// `String(value || '').toLowerCase().replace(/[^\p{L}\p{N}'\s]+/gu, ' ').replace(/\s+/g, ' ').trim()`。
fn normalized_text(value: &Value) -> String {
    let raw = if js_truthy(value) {
        value.clone()
    } else {
        Value::String(String::new())
    };
    let lowercased = js_string(&raw).to_lowercase();
    let spaced = non_word_regex().replace_all(&lowercased, " ");
    let collapsed = whitespace_regex().replace_all(&spaced, " ");
    js_trim(&collapsed).to_string()
}

/// `normalizedText(value).split(/\s+/).filter(Boolean)`。
fn tokens(value: &str) -> Vec<String> {
    normalized_text(&Value::String(value.to_string()))
        .split(' ')
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

const STOPWORDS: [&str; 17] = [
    "a", "an", "and", "are", "i", "i'm", "in", "is", "it", "me", "my", "of", "on", "the", "to",
    "we", "you",
];

/// `contentTokens(value)`：`tokens(value).filter((token) => token.length > 2 && !STOPWORDS.has(token))`。
fn content_tokens(value: &str) -> Vec<String> {
    tokens(value)
        .into_iter()
        .filter(|token| crate::js::js_len(token) > 2 && !STOPWORDS.contains(&token.as_str()))
        .collect()
}

/// `includesAny(value, patterns)`：先 `normalizedText` 再逐个 `includes`。
fn includes_any(value: &str, patterns: &[&str]) -> bool {
    let text = normalized_text(&Value::String(value.to_string()));
    patterns.iter().any(|pattern| text.contains(pattern))
}

/// `isClosedOutgoingPhrase(value)`。
pub fn is_closed_outgoing_phrase(value: &Value) -> bool {
    let text = normalized_text(value);
    if text.is_empty() {
        return false;
    }
    includes_any(
        &text,
        &[
            "what's going on",
            "whats going on",
            "what is going on",
            "boss bitch",
        ],
    )
}

/// `scoreExitSuitability(exit)`。
fn score_exit_suitability(exit: Option<&Value>) -> f64 {
    let Some(exit) = exit else {
        return 0.0;
    };
    if !js_truthy(exit) {
        return 0.0;
    }
    let text = text_of(Some(exit));
    let mut score = if is_string_field(exit, "type", "outro") {
        0.74
    } else {
        0.64
    };
    if is_string_field(exit, "type", "release") {
        score += 0.08;
    }
    if text.is_empty() {
        score += 0.04;
    }
    if to_number_opt(and_prop(exit, "energyAfter"), 0.0)
        < to_number_opt(and_prop(exit, "energyBefore"), 0.0)
    {
        score += 0.07;
    }
    if is_closed_outgoing_phrase(&Value::String(text)) {
        score = min(score, 0.36);
    }
    round_cue(clamp01(&json_number(score)))
}

/// `scoreEntryPromise(entry)`。
fn score_entry_promise(entry: Option<&Value>) -> f64 {
    let Some(entry) = entry else {
        return 0.0;
    };
    if !js_truthy(entry) {
        return 0.0;
    }
    let confidence = entry.get("confidence");
    let mut score = match confidence {
        Some(value) if js_truthy(value) => js_number(value),
        _ => 0.5,
    };
    if is_string_field(entry, "type", "pre-section") {
        score += 0.16;
    }
    if is_string_field(entry, "type", "chorus") || is_string_field(entry, "type", "hook") {
        score += 0.12;
    }
    if let Some(resolves_to) = entry.get("resolvesTo") {
        if json_string_equals(resolves_to, "type", "chorus")
            || json_string_equals(resolves_to, "type", "hook")
        {
            score += 0.12;
        }
    }
    if !text_of(Some(entry)).is_empty() {
        score += 0.04;
    }
    round_cue(clamp01(&json_number(score)))
}

/// `scorePairCompatibility(exit, entry)`。
fn score_pair_compatibility(exit: Option<&Value>, entry: Option<&Value>) -> f64 {
    let (Some(exit), Some(entry)) = (exit, entry) else {
        return 0.35;
    };
    if !js_truthy(exit) || !js_truthy(entry) {
        return 0.35;
    }
    let exit_low = to_number_opt(
        and_prop(exit, "lowDensity"),
        to_number_opt(and_prop(exit, "energyAfter"), f64::NAN),
    );
    let entry_low = to_number_opt(
        and_prop(entry, "lowDensity"),
        to_number_opt(and_prop(entry, "energyAfter"), f64::NAN),
    );
    let exit_energy = to_number_opt(and_prop(exit, "energyAfter"), f64::NAN);
    let entry_energy = to_number_opt(and_prop(entry, "energyAfter"), f64::NAN);
    let low_diff = if exit_low.is_finite() && entry_low.is_finite() {
        (exit_low - entry_low).abs()
    } else {
        0.18
    };
    let energy_diff = if exit_energy.is_finite() && entry_energy.is_finite() {
        (exit_energy - entry_energy).abs()
    } else {
        low_diff
    };
    round_cue(clamp01(&json_number(
        1.0 - (low_diff * 1.4) - (energy_diff * 0.8),
    )))
}

/// `scoreLyricHandoff(exit, entry)`。
fn score_lyric_handoff(exit: Option<&Value>, entry: Option<&Value>) -> f64 {
    let exit_text = text_of(exit);
    let entry_text = text_of(entry);
    if exit_text.is_empty() || entry_text.is_empty() {
        return 0.0;
    }
    let exit_content: HashSet<String> = content_tokens(&exit_text).into_iter().collect();
    let entry_content: HashSet<String> = content_tokens(&entry_text).into_iter().collect();
    let shared = exit_content
        .iter()
        .filter(|token| entry_content.contains(*token))
        .count();
    let mut score = if shared > 0 {
        min(0.78, 0.48 + shared as f64 * 0.16)
    } else {
        0.0
    };
    let directional_exit = includes_any(
        &exit_text,
        &[
            "break through",
            "through",
            "help me",
            "rise",
            "above",
            "away",
            "out",
        ],
    );
    let pickup_entry = includes_any(
        &entry_text,
        &[
            "take me to",
            "take me",
            "to the",
            "into",
            "come with",
            "go to",
        ],
    );
    if directional_exit && pickup_entry {
        score = max(score, 0.84);
    }
    round_cue(clamp01(&json_number(score)))
}

/// `scoreDirectionality(exit, entry)`。
fn score_directionality(exit: Option<&Value>, entry: Option<&Value>) -> f64 {
    let (Some(exit), Some(entry)) = (exit, entry) else {
        return 0.5;
    };
    if !js_truthy(exit) || !js_truthy(entry) {
        return 0.5;
    }
    let delta = to_number_opt(and_prop(entry, "energyAfter"), 0.0)
        - to_number_opt(and_prop(exit, "energyAfter"), 0.0);
    if delta > 0.18 {
        0.46
    } else if delta > 0.04 {
        0.72
    } else if delta < -0.16 {
        0.42
    } else {
        0.68
    }
}

/// `scoreStyleCompatibility(value)`：`value == null`（只认 null/undefined）返回 `null`。
fn score_style_compatibility(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(value) => Some(round_cue(clamp01(value))),
    }
}

struct StyleProfile {
    patterns: &'static [&'static str],
    families: &'static [&'static str],
    moods: &'static [&'static str],
}

const STYLE_PROFILES: [StyleProfile; 13] = [
    StyleProfile {
        patterns: &["avicii"],
        families: &["electronic", "dance"],
        moods: &["uplifting", "anthemic"],
    },
    StyleProfile {
        patterns: &["bingo players"],
        families: &["electronic", "dance"],
        moods: &["uplifting"],
    },
    StyleProfile {
        patterns: &["odesza"],
        families: &["electronic", "cinematic"],
        moods: &["uplifting", "warm"],
    },
    StyleProfile {
        patterns: &["apashe"],
        families: &["electronic", "cinematic"],
        moods: &["dark", "theatrical"],
    },
    StyleProfile {
        patterns: &["acdc", "highway to hell"],
        families: &["rock"],
        moods: &["raw", "anthemic"],
    },
    StyleProfile {
        patterns: &["nirvana"],
        families: &["rock"],
        moods: &["grunge", "dark"],
    },
    StyleProfile {
        patterns: &["marilyn manson", "sweet dreams"],
        families: &["rock"],
        moods: &["gothic", "dark"],
    },
    StyleProfile {
        patterns: &["glass animals", "heat waves"],
        families: &["alt-pop", "electronic"],
        moods: &["warm", "melodic"],
    },
    StyleProfile {
        patterns: &["flume", "never be like you"],
        families: &["electronic", "alt-pop"],
        moods: &["warm", "future"],
    },
    StyleProfile {
        patterns: &["lorde"],
        families: &["alt-pop"],
        moods: &["melancholic"],
    },
    StyleProfile {
        patterns: &["snakehips"],
        families: &["electronic", "pop"],
        moods: &["warm"],
    },
    StyleProfile {
        patterns: &["2hollis"],
        families: &["electronic", "hyperpop"],
        moods: &["bright"],
    },
    StyleProfile {
        patterns: &[
            "doja",
            "cardi",
            "lizzo",
            "lil wayne",
            "drake",
            "kanye",
            "connor price",
        ],
        families: &["rap"],
        moods: &["rhythmic"],
    },
];

fn profile_for_title(title: &str) -> Option<&'static StyleProfile> {
    let text = normalized_text(&Value::String(title.to_string()));
    STYLE_PROFILES.iter().find(|profile| {
        profile
            .patterns
            .iter()
            .any(|pattern| text.contains(pattern))
    })
}

fn set_overlap(left: &[&str], right: &[&str]) -> usize {
    left.iter().filter(|item| right.contains(item)).count()
}

fn has_tag(profile: &StyleProfile, tag: &str) -> bool {
    profile.families.contains(&tag) || profile.moods.contains(&tag)
}

/// `titleOfAnalysis(analysis)`：`[track.artist, track.title].filter(Boolean).join(' ')`。
fn title_of_analysis(analysis: &Value) -> String {
    let track = match analysis.get("track") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => json!({}),
    };
    let mut parts = Vec::new();
    for key in ["artist", "title"] {
        if let Some(value) = track.get(key) {
            if js_truthy(value) {
                parts.push(js_string(value));
            }
        }
    }
    parts.join(" ")
}

/// `inferStyleCompatibility(fromAnalysis, toAnalysis)`：任一侧没有画像就返回 `null`。
pub fn infer_style_compatibility(from_analysis: &Value, to_analysis: &Value) -> Option<f64> {
    let from = profile_for_title(&title_of_analysis(from_analysis))?;
    let to = profile_for_title(&title_of_analysis(to_analysis))?;

    let family_overlap = set_overlap(from.families, to.families);
    let mood_overlap = set_overlap(from.moods, to.moods);
    let mut score = 0.5;
    score += if family_overlap > 0 {
        min(0.3, family_overlap as f64 * 0.16)
    } else {
        -0.04
    };
    score += if mood_overlap > 0 {
        min(0.18, mood_overlap as f64 * 0.12)
    } else {
        0.0
    };

    let uplifting_into_dark =
        has_tag(from, "uplifting") && (has_tag(to, "dark") || has_tag(to, "gothic"));
    let raw_rock_jump = has_tag(from, "electronic") && has_tag(to, "rock") && family_overlap == 0;
    let gothic_jump = has_tag(to, "gothic") && mood_overlap == 0;
    if uplifting_into_dark {
        score -= 0.18;
    }
    if raw_rock_jump {
        score -= 0.08;
    }
    if gothic_jump {
        score -= 0.06;
    }
    Some(round_cue(clamp01(&json_number(score))))
}

struct PairContext {
    entry: Value,
    lyric_handoff: f64,
    entry_promise: f64,
    has_exit_text: bool,
    has_entry_text: bool,
    exit_is_outro: bool,
    exit_late_enough: bool,
}

fn recipe_for(ctx: &PairContext) -> &'static str {
    if ctx.lyric_handoff >= 0.75 {
        return "lyric-handoff";
    }
    if !ctx.has_exit_text
        && ctx.has_entry_text
        && ctx.exit_is_outro
        && ctx.exit_late_enough
        && ctx.entry_promise >= 0.75
    {
        return "instrumental-outro-to-vocal-hook";
    }
    if json_string_equals(&ctx.entry, "type", "pre-section") {
        return "outro-to-chorus";
    }
    "section-jump"
}

fn classify_tier(
    score: f64,
    recipe: &str,
    pair_compatibility: f64,
    entry_promise: f64,
    directionality: f64,
    risks: &[String],
) -> &'static str {
    if risks.iter().any(|risk| risk == "closed outgoing phrase") {
        return "reject";
    }
    if score < 0.55 {
        return "reject";
    }
    if score < 0.7 {
        return "weak";
    }
    if risks.iter().any(|risk| risk == "style bridge mismatch") {
        return "usable_but_not_magic";
    }
    let magic_recipe = recipe == "lyric-handoff" || recipe == "instrumental-outro-to-vocal-hook";
    if magic_recipe && pair_compatibility >= 0.8 && entry_promise >= 0.75 && directionality >= 0.6 {
        return "magic";
    }
    if score < 0.84 {
        return "usable_but_not_magic";
    }
    "usable"
}

/// `evaluateTransitionPair(opts = {})`：返回与 JS 同构的评估对象。
pub fn evaluate_transition_pair(opts: &Value) -> Value {
    let exit = truthy_or_null(opts.get("exit"));
    let entry = truthy_or_null(opts.get("entry"));
    let from_duration = to_number_opt(opts.get("fromDuration"), 0.0);

    let pair_compatibility = score_pair_compatibility(Some(&exit), Some(&entry));
    let exit_suitability = score_exit_suitability(Some(&exit));
    let entry_promise = score_entry_promise(Some(&entry));
    let lyric_handoff = score_lyric_handoff(Some(&exit), Some(&entry));
    let directionality = score_directionality(Some(&exit), Some(&entry));

    let style_compatibility = score_style_compatibility(opts.get("styleCompatibility"));

    let mut dimensions = Map::new();
    dimensions.insert(
        "pairCompatibility".to_string(),
        json_number(pair_compatibility),
    );
    dimensions.insert("exitSuitability".to_string(), json_number(exit_suitability));
    dimensions.insert("entryPromise".to_string(), json_number(entry_promise));
    dimensions.insert("lyricHandoff".to_string(), json_number(lyric_handoff));
    dimensions.insert("directionality".to_string(), json_number(directionality));
    if let Some(style_compatibility) = style_compatibility {
        dimensions.insert(
            "styleCompatibility".to_string(),
            json_number(style_compatibility),
        );
    }

    let exit_is_outro =
        is_string_field(&exit, "type", "outro") || is_string_field(&exit, "type", "release");
    let ctx = PairContext {
        entry: entry.clone(),
        lyric_handoff,
        entry_promise,
        has_exit_text: !text_of(Some(&exit)).is_empty(),
        has_entry_text: !text_of(Some(&entry)).is_empty(),
        exit_is_outro,
        exit_late_enough: from_duration == 0.0
            || (js_truthy(&exit)
                && to_number_opt(and_prop(&exit, "time"), 0.0) / from_duration >= 0.89),
    };
    let recipe = recipe_for(&ctx);

    let mut reasons: Vec<Value> = Vec::new();
    let mut risks: Vec<Value> = Vec::new();
    if lyric_handoff >= 0.75 {
        reasons.push(json!("lyric handoff"));
    }
    if recipe == "instrumental-outro-to-vocal-hook" {
        reasons.push(json!("instrumental outro to vocal hook"));
    }
    if pair_compatibility >= 0.8 {
        reasons.push(json!("stable energy handoff"));
    }
    if is_closed_outgoing_phrase(&Value::String(text_of(Some(&exit)))) {
        risks.push(json!("closed outgoing phrase"));
    }
    if directionality < 0.5 {
        risks.push(json!("directionality mismatch"));
    }
    if let Some(style_compatibility) = style_compatibility {
        if style_compatibility < 0.62 {
            risks.push(json!("style bridge mismatch"));
        }
    }

    let recipe_bonus = if recipe == "lyric-handoff" {
        0.1
    } else if recipe == "instrumental-outro-to-vocal-hook" {
        0.18
    } else {
        0.0
    };
    let raw_score = exit_suitability * 0.25
        + entry_promise * 0.25
        + pair_compatibility * 0.2
        + lyric_handoff * 0.2
        + directionality * 0.1
        + recipe_bonus;
    let score = round_cue(clamp01(&json_number(raw_score)));
    let risk_strings: Vec<String> = risks.iter().map(js_string).collect();
    let tier = classify_tier(
        score,
        recipe,
        pair_compatibility,
        entry_promise,
        directionality,
        &risk_strings,
    );

    json!({
        "recipe": recipe,
        "score": json_number(score),
        "tier": tier,
        "dimensions": Value::Object(dimensions),
        "reasons": reasons,
        "risks": risks,
    })
}

/// `base && base[key]` 风格里「为假值就返回 base 本身」的 `|| null` 归一化。
fn truthy_or_null(value: Option<&Value>) -> Value {
    match value {
        Some(value) if js_truthy(value) => value.clone(),
        _ => Value::Null,
    }
}

/// `value.type === expected`（严格字符串比较）。
fn is_string_field(value: &Value, key: &str, expected: &str) -> bool {
    json_string_equals(value, key, expected)
}

fn json_string_equals(value: &Value, key: &str, expected: &str) -> bool {
    matches!(value.get(key), Some(Value::String(text)) if text == expected)
}

// ---------------------------------------------------------------------------
// 已知与 JS 的差异
// ---------------------------------------------------------------------------
// 1. `normalizedText` 用 Rust `to_lowercase()` 代替 JS `toLowerCase()`。Unicode 的
//    `İ`（U+0130）在 JS 里展开成 `i` + combining dot，Rust 展开成 `i` + U+0307，
//    两者对 STOPWORDS / 画像子串匹配只在这类非 ASCII 歌名上有理论差异；fixture 全 ASCII。
// 2. `scoreEntryPromise` / `scoreExitSuitability` 假定 `confidence` 是数值。JS 里
//    `let score = candidate.confidence || 0.5` 若拿到非空字符串会走字符串 `+=` 拼接；
//    真实链路（本仓候选生成器 / structure-map）只产出数值，所以不复制该退化行为。
