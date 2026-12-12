//! `cuefield/lrc-anchors.js` 的 Rust 复刻：LRC 解析与段落锚点。
//!
//! | JS | Rust |
//! |---|---|
//! | `toSeconds` | 私有 [`to_seconds`] |
//! | `cleanText` | 私有 [`clean_text`] |
//! | `normalizeText` | [`normalize_text`] |
//! | `parseLrc` | [`parse_lrc`] |
//! | `findSectionEntries` / `findSectionEntry` | [`find_section_entries`] / [`find_section_entry`] |
//! | `findHookEntry` | [`find_hook_entry`] |
//! | `findOutgoingPhrase` | [`find_outgoing_phrase`] |
//!
//! 两处 regex 的语义按 JS 逐字对齐：
//! - `\p{L}` / `\p{N}` 用 `regex` crate 的 Unicode General_Category 类；
//! - 空白用 [`crate::js::is_js_whitespace`] 的集合（JS `\s` 含 `U+FEFF`、不含 `U+0085`，
//!   与 Rust regex 的 Unicode `\s` 恰好互有差异，所以不能用 `\s`）；
//! - LRC 行的 `.` 在 JS 里不匹配任何 LineTerminator（`\n` `\r` `\u2028` `\u2029`），
//!   Rust regex 的 `.` 只排除 `\n`，因此显式展开成字符类。
//!
//! 已知边界：`findSectionEntries` 假定 `lines` 是 [`parse_lrc`] 的产物（每行都有
//! 数字 `time` 与字符串 `normalized`）。JS 对畸形行会在 `line.normalized.split` 处抛
//! `TypeError`，本实现不模拟抛错。

use super::js_value::number_or_nan;
use crate::js::{
    collapse_whitespace, js_len, js_number, js_string, js_trim, js_truthy, json_number,
};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::OnceLock;

/// JS `\s` 的精确字符集合（`WhiteSpace` + `LineTerminator`，含 `U+FEFF`、不含 `U+0085`）。
const JS_WHITESPACE_CLASS: &str = concat!(
    "[",
    "\\t",
    "\\x0B",
    "\\x0C",
    "\\r",
    " ",
    "\\u{00A0}",
    "\\u{1680}",
    "\\u{2000}-\\u{200A}",
    "\\u{2028}",
    "\\u{2029}",
    "\\u{202F}",
    "\\u{205F}",
    "\\u{3000}",
    "\\u{FEFF}",
    "]",
);

/// JS `.`（无 `s` flag）：除 LineTerminator 之外的任意字符。
const JS_DOT_CLASS: &str = "[^\\n\\r\\u{2028}\\u{2029}]";

fn lrc_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let pattern = format!(
            "^\\[([0-9]{{1,2}}):([0-9]{{2}})(?:[.:]([0-9]{{1,3}}))?\\]{ws}*({dot}*)$",
            ws = JS_WHITESPACE_CLASS,
            dot = JS_DOT_CLASS,
        );
        Regex::new(&pattern).expect("LRC 行正则固定，必须能编译")
    })
}

fn non_letter_or_number() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^\p{L}\p{N}]+").expect("固定正则"))
}

fn to_seconds(mm: &str, ss: &str, frac: Option<&str>) -> f64 {
    // `Number('0.' + (frac || '0'))`：按字符串解析，避免手搓 `12 / 100` 的舍入路径差异。
    let fraction: f64 = format!("0.{}", frac.unwrap_or("0"))
        .parse()
        .unwrap_or(f64::NAN);
    let minutes: f64 = mm.parse().unwrap_or(f64::NAN);
    let seconds: f64 = ss.parse().unwrap_or(f64::NAN);
    minutes * 60.0 + seconds + fraction
}

/// `String(text || '').replace(/\s+/g, ' ').trim()`。
fn clean_text(text: &str) -> String {
    let collapsed = collapse_whitespace(text);
    js_trim(&collapsed).to_string()
}

/// `cleanText(text).toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').replace(/\s+/g, ' ').trim()`。
pub fn normalize_text(text: &str) -> String {
    let lowered = clean_text(text).to_lowercase();
    let replaced = non_letter_or_number()
        .replace_all(&lowered, " ")
        .to_string();
    let collapsed = collapse_whitespace(&replaced);
    js_trim(&collapsed).to_string()
}

/// `parseLrc(text)`：只保留能匹配 `[mm:ss]` / `[mm:ss.xxx]` / `[mm:ss:xx]` 且
/// 歌词非空的行，按时间稳定升序排序。
pub fn parse_lrc(text: &str) -> Vec<Value> {
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let Some(captures) = lrc_regex().captures(raw) else {
            continue;
        };
        let lyric = clean_text(captures.get(4).map(|m| m.as_str()).unwrap_or(""));
        if lyric.is_empty() {
            continue;
        }
        let time = to_seconds(
            captures.get(1).map(|m| m.as_str()).unwrap_or("0"),
            captures.get(2).map(|m| m.as_str()).unwrap_or("0"),
            captures.get(3).map(|m| m.as_str()),
        );
        let normalized = normalize_text(&lyric);
        lines.push(json!({
            "time": json_number(time),
            "text": lyric,
            "normalized": normalized,
        }));
    }
    // JS 的 Array.prototype.sort 自 Node 12 起稳定：时间相同的行保持输入顺序。
    lines.sort_by(|left, right| {
        let a = js_number(&left["time"]);
        let b = js_number(&right["time"]);
        a.partial_cmp(&b).unwrap_or(Ordering::Equal)
    });
    lines
}

/// 一行 `normalized` 的「有效键」：假值或过短（UTF-16 `.length < 4`）返回 `None`。
fn normalized_key(line: &Value) -> Option<String> {
    let value = line.get("normalized");
    if !value.map(js_truthy).unwrap_or(false) {
        return None;
    }
    let text = js_string(value.expect("已判定为真值"));
    if js_len(&text) < 4 {
        return None;
    }
    Some(text)
}

fn line_time(line: &Value) -> f64 {
    js_number(line.get("time").unwrap_or(&Value::Null))
}

fn entries_prefer_after(opts: Option<&Value>) -> f64 {
    let opts = opts.unwrap_or(&Value::Null);
    let number = number_or_nan(opts.get("preferAfter"));
    if number.is_finite() {
        number
    } else {
        30.0
    }
}

/// `findSectionEntries(lines, opts)`：重复歌词行 → 段落入口候选（+ pre-section 锚点）。
pub fn find_section_entries(lines: &[Value], opts: Option<&Value>) -> Vec<Value> {
    let prefer_after = entries_prefer_after(opts);

    // `repeatedGroups`：Map 的键序即插入序，分组内的行序也保持输入序。
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut group_by_key: HashMap<String, usize> = HashMap::new();
    for (index, line) in lines.iter().enumerate() {
        let Some(key) = normalized_key(line) else {
            continue;
        };
        match group_by_key.get(&key) {
            Some(&group_index) => groups[group_index].push(index),
            None => {
                group_by_key.insert(key, groups.len());
                groups.push(vec![index]);
            }
        }
    }

    let mut repeated = Vec::new();
    for group in &groups {
        if group.len() < 2 {
            continue;
        }
        for &line_index in group {
            let line = &lines[line_index];
            let time = line_time(line);
            let normalized = js_string(line.get("normalized").unwrap_or(&Value::Null));
            let token_count = normalized.split(' ').count();
            let score = group.len() as i64 * 10
                + if time >= prefer_after { 3 } else { 0 }
                + token_count.min(4) as i64;
            repeated.push(json!({
                "kind": "section-entry",
                "sectionType": "repeated-vocal",
                "time": line.get("time").cloned().unwrap_or(Value::Null),
                "text": line.get("text").cloned().unwrap_or(Value::Null),
                "repeats": group.len(),
                "score": score,
            }));
        }
    }
    repeated.retain(|candidate| {
        let time = js_number(candidate.get("time").unwrap_or(&Value::Null));
        time >= prefer_after
    });

    let mut pre_sections = Vec::new();
    for candidate in &repeated {
        let candidate_time = js_number(candidate.get("time").unwrap_or(&Value::Null));
        let anchor = lines.iter().rfind(|line| {
            let time = line_time(line);
            time < candidate_time && time >= candidate_time - 16.0
        });
        let Some(anchor) = anchor else {
            continue;
        };
        pre_sections.push(json!({
            "kind": "section-entry",
            "sectionType": "pre-section",
            "time": anchor.get("time").cloned().unwrap_or(Value::Null),
            "text": anchor.get("text").cloned().unwrap_or(Value::Null),
            "repeats": candidate.get("repeats").cloned().unwrap_or(Value::Null),
            "score": json_number(
                js_number(candidate.get("score").unwrap_or(&Value::Null)) - 1.0,
            ),
            "resolvesTo": {
                "time": candidate.get("time").cloned().unwrap_or(Value::Null),
                "text": candidate.get("text").cloned().unwrap_or(Value::Null),
                "sectionType": candidate.get("sectionType").cloned().unwrap_or(Value::Null),
            },
        }));
    }

    let mut candidates = repeated;
    candidates.extend(pre_sections);
    if !candidates.is_empty() {
        // `b.score - a.score || a.time - b.time`：分数降序、时间升序，稳定。
        candidates.sort_by(|left, right| {
            let left_score = js_number(left.get("score").unwrap_or(&Value::Null));
            let right_score = js_number(right.get("score").unwrap_or(&Value::Null));
            let ordering = right_score
                .partial_cmp(&left_score)
                .unwrap_or(Ordering::Equal);
            if ordering != Ordering::Equal {
                return ordering;
            }
            js_number(left.get("time").unwrap_or(&Value::Null))
                .partial_cmp(&js_number(right.get("time").unwrap_or(&Value::Null)))
                .unwrap_or(Ordering::Equal)
        });
        return candidates;
    }

    let fallback = lines
        .iter()
        .find(|line| line_time(line) >= prefer_after)
        .or_else(|| lines.first());
    let Some(fallback) = fallback else {
        return Vec::new();
    };
    vec![json!({
        "kind": "section-candidate",
        "sectionType": "timed-entry",
        "time": fallback.get("time").cloned().unwrap_or(Value::Null),
        "text": fallback.get("text").cloned().unwrap_or(Value::Null),
        "repeats": 1,
        "score": 0,
    })]
}

/// `findSectionEntry(lines, opts)`：首候选，没有则 `null`。
pub fn find_section_entry(lines: &[Value], opts: Option<&Value>) -> Value {
    find_section_entries(lines, opts)
        .into_iter()
        .next()
        .unwrap_or(Value::Null)
}

fn insert_prop(target: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        target.insert(key.to_string(), value.clone());
    }
}

/// `findHookEntry(lines, opts)`：段落入口换 `kind`（`section-entry` → `hook`，
/// 否则 `hook-candidate`），其余字段原样保留。
pub fn find_hook_entry(lines: &[Value], opts: Option<&Value>) -> Value {
    let entry = find_section_entry(lines, opts);
    let Value::Object(mut map) = entry else {
        return Value::Null;
    };
    let kind = if matches!(map.get("kind"), Some(Value::String(text)) if text == "section-entry") {
        "hook"
    } else {
        "hook-candidate"
    };
    map.insert("kind".to_string(), Value::String(kind.to_string()));
    Value::Object(map)
}

/// `findOutgoingPhrase(lines, opts)`：`before` 之前最近的一句歌词。
pub fn find_outgoing_phrase(lines: &[Value], opts: Option<&Value>) -> Value {
    let opts = opts.unwrap_or(&Value::Null);
    let before = {
        let number = number_or_nan(opts.get("before"));
        if number.is_finite() {
            number
        } else {
            f64::INFINITY
        }
    };
    let max_lookback = {
        let number = number_or_nan(opts.get("maxLookback"));
        if number.is_finite() {
            number
        } else {
            24.0
        }
    };
    let chosen = lines
        .iter()
        .rfind(|line| {
            let time = line_time(line);
            time <= before && time >= before - max_lookback
        })
        .or_else(|| lines.iter().rfind(|line| line_time(line) <= before));
    let Some(chosen) = chosen else {
        return Value::Null;
    };
    let mut result = Map::new();
    result.insert(
        "kind".to_string(),
        Value::String("outgoing-phrase".to_string()),
    );
    insert_prop(&mut result, "time", chosen.get("time"));
    insert_prop(&mut result, "text", chosen.get("text"));
    Value::Object(result)
}
