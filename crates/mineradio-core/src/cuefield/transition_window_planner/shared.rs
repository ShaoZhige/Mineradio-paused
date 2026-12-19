//! `transition_window_planner` 的 `shared` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

pub(super) const MINIMUM_TERMINAL_OVERLAP: f64 = 2.2;

// ===== 小工具 =====

/// `Math.max(min, Math.min(max, toNumber(value)))`；`NaN` 会一路传成 `NaN`。
pub(super) fn clamp(value: f64, min_value: f64, max_value: f64) -> f64 {
    max(min_value, min(max_value, value))
}

/// `clamp(value)`：默认区间 `[0, 1]`。
pub(super) fn clamp01(value: f64) -> f64 {
    clamp(value, 0.0, 1.0)
}

/// `ceilMillisecond(value)`：`Math.ceil(value * 1000 - 0.000001) / 1000`。
pub(super) fn ceil_millisecond(value: f64) -> f64 {
    (value * 1000.0 - 0.000001).ceil() / 1000.0
}

/// `floorMillisecond(value)`：`Math.floor(value * 1000 + 0.000001) / 1000`。
pub(super) fn floor_millisecond(value: f64) -> f64 {
    (value * 1000.0 + 0.000001).floor() / 1000.0
}

/// `normalizePenalty(value)`：`Infinity` → 1，非数字 / 非有限 / `<= 0` → 0。
pub(super) fn normalize_penalty(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => {
            let value = number.as_f64().unwrap_or(f64::NAN);
            if value == f64::INFINITY {
                1.0
            } else if !value.is_finite() || value <= 0.0 {
                0.0
            } else {
                min(1.0, value)
            }
        }
        _ => 0.0,
    }
}

/// `value && ` 的 `Option` 版本：`None` 与假值都算「没有」。
pub(super) fn array_or_empty(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

/// `(x && x.length) ? x : []` 的数组版本：只认非空数组。
pub(super) fn non_empty_array(value: Option<&Value>) -> Option<&[Value]> {
    match value {
        Some(Value::Array(items)) if !items.is_empty() => Some(items),
        _ => None,
    }
}

/// `Number.isFinite(value)`：只认真数字（`null` / 字符串都不算）。
pub(super) fn is_finite_number(value: Option<&Value>) -> bool {
    matches!(
        value,
        Some(Value::Number(number)) if number.as_f64().map(f64::is_finite).unwrap_or(false)
    )
}

/// JS 比较器把 `NaN` 当 `+0` 处理；这里把 `partial_cmp` 的 `None` 折成 `Equal`。
pub(super) fn compare_numbers(left: f64, right: f64) -> Ordering {
    left.partial_cmp(&right).unwrap_or(Ordering::Equal)
}

/// 把一个对象展开成 `Map`（JS `{...value}`）。
pub(super) fn spread(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

/// `{...base, key: value}`：`value` 为 `None`（JS `undefined`）时键被丢弃。
pub(super) fn set_optional(map: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    match value {
        Some(value) => {
            map.insert(key.to_string(), value.clone());
        }
        None => {
            map.remove(key);
        }
    }
}

/// `{...base, key: number}`。
pub(super) fn set_number(map: &mut Map<String, Value>, key: &str, value: f64) {
    map.insert(key.to_string(), json_number(value));
}

// ===== 输入整理 =====

/// `normalizeRecentRecipes(value)`：只留字符串，`trim().slice(0, 80)`，
/// 丢掉空串，最后取末两个。
pub(super) fn normalize_recent_recipes(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(js_trim)
            .map(|text| crate::js::js_truncate(text, 80))
            .filter(|text| !text.is_empty())
            .collect::<Vec<String>>()
            .into_iter()
            .rev()
            .take(2)
            .rev()
            .collect(),
        _ => Vec::new(),
    }
}

/// `profileOf(analysis) = analysis && analysis.cueProfile || analysis || {}`。
pub(super) fn profile_of(analysis: Option<&Value>) -> Value {
    match analysis {
        Some(analysis) if js_truthy(analysis) => match and_prop(analysis, "cueProfile") {
            Some(profile) if js_truthy(profile) => profile.clone(),
            _ => analysis.clone(),
        },
        _ => Value::Object(Map::new()),
    }
}

/// `structureMap` 的 `|| {}` 版本：只返回真值。
pub(super) fn structure_map_of(analysis: &Value) -> Option<&Value> {
    and_prop(analysis, "structureMap").filter(|value| js_truthy(value))
}

/// `analysis && analysis.structureMap && analysis.structureMap.vocalWindows`。
pub(super) fn structure_vocal_windows(analysis: &Value) -> Option<&Value> {
    and_prop_opt(structure_map_of(analysis), "vocalWindows")
}
