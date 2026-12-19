//! `cuefield/lyric-link.js` 的 Rust 复刻：给 A→B 的歌词衔接打一个「唱词是否连得上」的分。
//!
//! | JS | Rust |
//! |---|---|
//! | `clamp` / `round` | 私有 [`clamp`] / [`round`] |
//! | `normalize` | 私有 [`normalize`] |
//! | `units` / `lastLineBefore` / `linesAtClimax` | 私有 [`units`] / [`last_line_before`] / [`lines_at_climax`] |
//! | `containsPronoun` / `isCallResponse` / `suffixLinked` | 私有 [`contains_pronoun`] / [`is_call_response`] / [`suffix_linked`] |
//! | `scoreLyricLink` | [`score_lyric_link`] |
//!
//! 语义要点（逐条对齐源码）：
//! - `normalize` 先把非 `[a-z0-9_]` 与 CJK/假名/谚文之外的字符**整段**换成空格，再压
//!   空白、`trim`；`String(value || '')` 决定 `0` / `false` / `null` 都变空串。
//! - `units` 先取全部 latin 词、再取全部 CJK 单字，拼接后 `Array.from(new Set())` 保序去重。
//! - `lastLineBefore` 的时间比较是 `Number(line && line.time)`：`line` 为 `null` 时是
//!   `Number(null) === 0`，而普通对象缺 `time` 是 `NaN`。
//! - 排序比较器可能返回 `NaN`（`NaN - NaN`）：JS 把它当 `0`（稳定），这里同样按
//!   `Equal` 处理并保持原顺序。
//! - `linesAtClimax` 的窗口是 `[time - 0.75, time + 12]`，只取前两条。
//! - `suffixLinked` 的后缀比较按 JS 的 `length`（UTF-16 码元）；`normalize` 只留下
//!   BMP 字符与 ASCII，所以按 `char` 计数等价。
//! - `score` 最终 `Math.round(clamp(score) * 1000) / 1000`；`reasons` 只在对应分支 push。
//! - `containsPronoun` 自 2026-12-20 起对齐上游 PR #496：仅单字符 CJK 表意文字做子串匹配，
//!   拉丁代词（含单字母 `i`）一律按空格整词匹配，避免 `this` 里的 `i` 被误当成第一人称。

use super::js_value::{max, min};
use crate::js::text_or_empty;
use crate::js::{js_len, js_number, js_round, js_string, js_trim, js_truthy};
use serde_json::{json, Value};

/// `Math.max(min, Math.min(max, Number(value) || 0))`。
fn clamp(value: Option<&Value>, min_value: f64, max_value: f64) -> f64 {
    let number = match value {
        Some(value) => crate::js::js_number(value),
        None => f64::NAN,
    };
    let number = if number == 0.0 || number.is_nan() {
        0.0
    } else {
        number
    };
    max(min_value, min(max_value, number))
}

/// `Math.round(clamp(value) * 1000) / 1000`。
fn round(value: Option<&Value>) -> f64 {
    js_round(clamp(value, 0.0, 1.0) * 1000.0) / 1000.0
}

/// `[a-z0-9_\u3400-\u9fff\u3040-\u30ff\uac00-\ud7af]`。
fn is_allowed_char(ch: char) -> bool {
    matches!(ch, 'a'..='z' | '0'..='9' | '_')
        || matches!(ch as u32, 0x3400..=0x9fff | 0x3040..=0x30ff | 0xac00..=0xd7af)
}

/// `normalize(value)`：`String(value || '').toLowerCase()` 后清洗成词。
fn normalize(value: Option<&Value>) -> String {
    let text = text_or_empty(value).to_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if is_allowed_char(ch) {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
        } else {
            pending_space = true;
        }
    }
    js_trim(&out).to_string()
}

/// `normalize(line && (line.normalized || line.text))`：`line` 为假值时整个实参就是它本身。
fn normalize_line(line: &Value) -> String {
    let text = if js_truthy(line) {
        match line.get("normalized") {
            Some(value) if js_truthy(value) => Some(value),
            _ => line.get("text").filter(|value| js_truthy(value)),
        }
    } else {
        Some(line)
    };
    normalize(text)
}

/// `Number(line && line.time)`。
fn line_time(line: &Value) -> f64 {
    let value = if js_truthy(line) {
        line.get("time")
    } else {
        Some(line)
    };
    match value {
        Some(value) => js_number(value),
        None => f64::NAN,
    }
}

/// `units(value)`：latin 词在前、CJK 单字在后，拼接后保序去重。
fn units(value: &str) -> Vec<String> {
    let normalized = normalize(Some(&Value::String(value.to_string())));
    let mut out: Vec<String> = Vec::new();
    let mut latin = String::new();
    for ch in normalized.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            latin.push(ch);
        } else if !latin.is_empty() {
            out.push(std::mem::take(&mut latin));
        }
    }
    if !latin.is_empty() {
        out.push(latin);
    }
    for ch in normalized.chars() {
        if is_allowed_char(ch) && !ch.is_ascii_alphanumeric() && ch != '_' {
            out.push(ch.to_string());
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|unit| seen.insert(unit.clone()));
    out
}

/// 排序用比较器：返回 `NaN` 时按 `Equal` 处理（JS 的 `sort` 对 `NaN` 比较结果即视作 0）。
fn compare_numbers(left: f64, right: f64) -> std::cmp::Ordering {
    left.partial_cmp(&right)
        .unwrap_or(std::cmp::Ordering::Equal)
}

fn line_number(line: &Value, key: &str) -> f64 {
    match line.get(key) {
        Some(value) => js_number(value),
        None => f64::NAN,
    }
}

/// `lastLineBefore(lines, before)`：时间 `<= before` 且有词的歌词行里时间最大的一条。
fn last_line_before(lines: Option<&Value>, before: f64) -> Option<&Value> {
    let items = lines.and_then(|value| value.as_array())?;
    let mut picked: Vec<&Value> = items
        .iter()
        .filter(|line| line_time(line) <= before && !normalize_line(line).is_empty())
        .collect();
    picked.sort_by(|a, b| compare_numbers(line_number(a, "time"), line_number(b, "time")));
    picked.last().copied()
}

/// `linesAtClimax(lines, time)`：时间窗口内的前两条；空则取 `time` 之后的前两条。
fn lines_at_climax(lines: Option<&Value>, time: f64) -> Vec<Value> {
    let items = match lines.and_then(|value| value.as_array()) {
        Some(items) => items,
        None => return Vec::new(),
    };
    let mut sorted: Vec<&Value> = items
        .iter()
        .filter(|line| !normalize_line(line).is_empty())
        .collect();
    sorted.sort_by(|a, b| compare_numbers(line_number(a, "time"), line_number(b, "time")));
    let near: Vec<Value> = sorted
        .iter()
        .filter(|line| {
            let at = line_number(line, "time");
            at >= time - 0.75 && at <= time + 12.0
        })
        .take(2)
        .map(|line| (*line).clone())
        .collect();
    if !near.is_empty() {
        return near;
    }
    sorted
        .iter()
        .filter(|line| line_number(line, "time") >= time)
        .take(2)
        .map(|line| (*line).clone())
        .collect()
}

/// `/[\u3400-\u9fff]/`：CJK 统一表意文字（含扩展 A）。
fn is_cjk_ideograph(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x9fff)
}

/// `containsPronoun(text, values)`：单字符 CJK 按子串、其余（含拉丁单字母 `i`）按整词匹配。
fn contains_pronoun(text: &str, values: &[&str]) -> bool {
    let normalized = format!(" {} ", normalize(Some(&Value::String(text.to_string()))));
    values.iter().any(|value| {
        if js_len(value) == 1 && value.chars().any(is_cjk_ideograph) {
            normalized.contains(value)
        } else {
            normalized.contains(&format!(" {value} "))
        }
    })
}

/// `isCallResponse(fromText, toText)`：一方向另一方、或反过来的称呼对。
fn is_call_response(from_text: &str, to_text: &str) -> bool {
    const FIRST: [&str; 5] = ["我", "i", "me", "we", "us"];
    const SECOND: [&str; 2] = ["你", "you"];
    let from_first = contains_pronoun(from_text, &FIRST);
    let from_second = contains_pronoun(from_text, &SECOND);
    let to_first = contains_pronoun(to_text, &FIRST);
    let to_second = contains_pronoun(to_text, &SECOND);
    (from_first && to_second) || (from_second && to_first)
}

/// `finalUnit(value)`：normalize 后按空格切词的最后一段。
fn final_unit(value: &str) -> String {
    let normalized = normalize(Some(&Value::String(value.to_string())));
    normalized
        .split(' ')
        .rfind(|word| !word.is_empty())
        .map(str::to_string)
        .unwrap_or(normalized)
}

/// `suffixLinked(fromText, toText)`：两段词尾共享 2–4 个字符的后缀。
fn suffix_linked(from_text: &str, to_text: &str) -> bool {
    let from = final_unit(from_text);
    let to = final_unit(to_text);
    if from.is_empty() || to.is_empty() || from == to {
        return false;
    }
    // normalize 的输出只含 BMP 字符，`char` 数与 JS 的 UTF-16 `length` 一致。
    let from_chars: Vec<char> = from.chars().collect();
    let to_chars: Vec<char> = to.chars().collect();
    let max_length = from_chars.len().min(to_chars.len()).min(4);
    (2..=max_length).rev().any(|length| {
        from_chars[from_chars.len() - length..] == to_chars[to_chars.len() - length..]
    })
}

/// 逐字对齐的 `Number(opts.x)`：缺字段走 `NaN`（与 `Number(undefined)` 一致）。
fn option_number(options: Option<&Value>, key: &str) -> f64 {
    match options.and_then(|options| options.get(key)) {
        Some(value) => js_number(value),
        None => f64::NAN,
    }
}

/// `scoreLyricLink(opts)`：A 出点最后一句与 B 高潮前两句的唱词衔接分。
pub fn score_lyric_link(options: &Value) -> Value {
    let exit_time = {
        let number = option_number(Some(options), "exitTime");
        if number.is_finite() {
            number
        } else {
            f64::INFINITY
        }
    };
    let climax_time = {
        let number = option_number(Some(options), "climaxTime");
        if number.is_finite() {
            number
        } else {
            0.0
        }
    };
    let outgoing = last_line_before(options.get("fromLines"), exit_time);
    let incoming = lines_at_climax(options.get("toLines"), climax_time);
    let outgoing = match outgoing {
        Some(line) => line,
        None => return json!({"score": 0, "reasons": ["missing-lines"]}),
    };
    if incoming.is_empty() {
        return json!({"score": 0, "reasons": ["missing-lines"]});
    }

    let line_text = |line: &Value| -> String {
        let normalized = line.get("normalized").filter(|value| js_truthy(value));
        match normalized {
            Some(value) => js_string(value),
            None => match line.get("text").filter(|value| js_truthy(value)) {
                Some(value) => js_string(value),
                None => String::new(),
            },
        }
    };
    let from_text = line_text(outgoing);
    let to_text = incoming.iter().map(line_text).collect::<Vec<_>>().join(" ");

    let from_units = units(&from_text);
    let to_units = units(&to_text);
    let to_set: std::collections::HashSet<&String> = to_units.iter().collect();
    let overlap = from_units
        .iter()
        .filter(|unit| to_set.contains(unit))
        .count();
    let denominator = max(1.0, min(from_units.len() as f64, to_units.len() as f64));
    let overlap_ratio = overlap as f64 / denominator;

    let mut reasons: Vec<Value> = Vec::new();
    let mut score = overlap_ratio * 0.65;
    if overlap_ratio >= 0.2 {
        reasons.push(json!("token-overlap"));
    }
    if is_call_response(&from_text, &to_text) {
        score += 0.18;
        reasons.push(json!("call-response"));
    }
    if suffix_linked(&from_text, &to_text) {
        score += 0.17;
        reasons.push(json!("suffix-link"));
    }
    if option_number(Some(options), "vocalOverlapSec") > 1.5 {
        score -= 0.25;
        reasons.push(json!("vocal-collision"));
    }
    if reasons.is_empty() {
        reasons.push(json!("no-link"));
    }
    json!({
        "score": crate::js::json_number(round(Some(&Value::from(score)))),
        "reasons": Value::Array(reasons),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(from_text: &str, to_text: &str) -> Value {
        score_lyric_link(&json!({
            "fromLines": [{"time": 0, "text": from_text, "normalized": from_text}],
            "toLines": [{"time": 10, "text": to_text, "normalized": to_text}],
            "exitTime": 5,
            "climaxTime": 10,
        }))
    }

    fn has_reason(result: &Value, reason: &str) -> bool {
        result["reasons"]
            .as_array()
            .map(|items| items.iter().any(|item| item.as_str() == Some(reason)))
            .unwrap_or(false)
    }

    #[test]
    fn latin_i_inside_a_word_is_not_a_first_person_pronoun() {
        let result = score("this rhythm moves", "you know the way");
        assert!(
            !has_reason(&result, "call-response"),
            "`this` 中的 i 不应被当成第一人称：{result}"
        );
        assert_eq!(
            result["score"].as_f64(),
            Some(0.0),
            "不应白加 0.18 分：{result}"
        );
    }

    #[test]
    fn genuine_call_response_still_matches_whole_word_pronouns() {
        let result = score("i will go", "you know");
        assert!(
            has_reason(&result, "call-response"),
            "整词 i / you 仍应判为 call-response：{result}"
        );
        assert_eq!(result["score"].as_f64(), Some(0.18));
    }

    #[test]
    fn single_char_cjk_pronouns_still_match_as_substrings() {
        let result = score("我在这里", "你在那里");
        assert!(
            has_reason(&result, "call-response"),
            "中文单字代词 我 / 你 仍应命中：{result}"
        );
    }

    #[test]
    fn latin_pronouns_match_whole_words_only() {
        for word in ["time", "week", "user", "mine"] {
            assert!(
                !contains_pronoun(word, &["我", "i", "me", "we", "us"]),
                "{word} 不应命中任何英文代词"
            );
        }
        assert!(contains_pronoun("i", &["我", "i", "me", "we", "us"]));
        assert!(contains_pronoun("you", &["你", "you"]));
        assert!(contains_pronoun("我在这里", &["我", "i", "me", "we", "us"]));
    }
}
