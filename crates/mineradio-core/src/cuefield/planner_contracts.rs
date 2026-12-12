//! `cuefield/planner-contracts.js` 的 Rust 复刻：过渡规划器的数值契约。
//!
//! 四个函数都是纯数值/字符串判定，没有任何外部状态：
//!
//! | JS | Rust |
//! |---|---|
//! | `clamp` / `round` | 私有 [`clamp`] / [`round`] |
//! | `fallbackListenFloor` | [`fallback_listen_floor`] |
//! | `resolveListeningFloor` | [`resolve_listening_floor`] |
//! | `overlapContractFor` | [`overlap_contract_for`] |
//! | `scoreOverlapContract` | [`score_overlap_contract`] |
//!
//! 注意 `round` 是 **`Math.round((value + Number.EPSILON) * 1000) / 1000`**：
//! 与 `cue-profile.js` 的 `round`（无 `Number.EPSILON`、支持 `digits` 参数）不是同一个，
//! 别合并。

use super::js_value::{max, min, number_or_nan, or_zero};
use crate::js::{js_number, js_round, js_truthy, json_number};
use serde_json::{json, Value};

/// `LANDING_TOLERANCE_SEC`：落点容差，规划器后续层（本层不消费）的公开常量。
pub const LANDING_TOLERANCE_SEC: f64 = 0.05;

/// `Number.EPSILON` = 2.220446049250313e-16（**不是** `1e-9`）。
const EPSILON: f64 = 2.220_446_049_250_313e-16;

/// `Math.min(max, Math.max(min, value))`，保持 JS 的 NaN 传播方向。
fn clamp(value: f64, min_value: f64, max_value: f64) -> f64 {
    min(max_value, max(min_value, value))
}

/// `Math.round((value + Number.EPSILON) * 1000) / 1000`。
///
/// 与 `cue_profile::round` 的差别只在这里的 `Number.EPSILON`；`boundary_evidence` 的
/// `round` 是同一份语义，因此复用这个实现而不是再抄一遍。
pub(crate) fn round(value: f64) -> f64 {
    js_round((value + EPSILON) * 1000.0) / 1000.0
}

/// `OVERLAP_CONTRACTS` 表。返回值是 `(min, max)`。
fn contract_table(recipe: &str) -> Option<(f64, f64)> {
    Some(match recipe {
        "clean-boundary-handoff" => (0.0, 0.0),
        "end-of-track-crossfade" => (0.1, 3.0),
        "quick-safe-fade" => (1.2, 2.6),
        "safety-long-blend" => (3.0, 8.0),
        "filtered-pickup" => (2.5, 4.5),
        "bass-eq-handoff" => (2.5, 4.5),
        "intro-outro-long-blend" => (5.0, 9.0),
        "echo-out" => (1.5, 3.5),
        "spectral-emergence" => (5.0, 7.5),
        "harmonic-double-drop" => (1.0, 2.5),
        "tease-roll-double-drop" => (0.8, 1.6),
        "source-loop-roll" => (1.5, 3.5),
        "hook-teaser" => (2.0, 4.0),
        _ => return None,
    })
}

/// `fallbackListenFloor(durationSec)`。
///
/// JS 内部先做 `Number(durationSec) || 0`，所以 `NaN` / `0` / `-0` 都按 `0` 处理；
/// 调用方传入的 `duration_sec` 按「已经过 `Number()`」的值理解。
pub fn fallback_listen_floor(duration_sec: f64) -> f64 {
    let duration = max(0.0, or_zero(duration_sec));
    if duration <= 0.0 {
        return 0.0;
    }
    round(max(
        0.0,
        min(duration - 12.0, max(24.0, min(72.0, duration * 0.35))),
    ))
}

/// `resolveListeningFloor(structureMap, durationSec)`。
///
/// 可信条件：`structureSource` 是 `lyric+beat` / `beat-only`，
/// `structureConfidence ?? confidence >= 0.6`，`protectedUntil` 有限且落在 `[0, duration]`。
/// 注意 `Number.isFinite(protectedUntil)` 是对 `Number(map.protectedUntil)` 说的：
/// 字段缺失是 `NaN`（不可信），显式 `null` 是 `0`（**可能可信**）。
pub fn resolve_listening_floor(structure_map: &Value, duration_sec: f64) -> f64 {
    let empty = json!({});
    let map = if js_truthy(structure_map) {
        structure_map
    } else {
        &empty
    };
    let duration = max(0.0, or_zero(duration_sec));
    let protected_until = number_or_nan(map.get("protectedUntil"));
    let confidence = match map.get("structureConfidence") {
        // `map.structureConfidence ?? map.confidence`：`??` 只对 null/undefined 让位。
        Some(value) if !value.is_null() => js_number(value),
        _ => number_or_nan(map.get("confidence")),
    };
    let trusted_source = matches!(
        map.get("structureSource"),
        Some(Value::String(source)) if source == "lyric+beat" || source == "beat-only"
    );
    let trusted = trusted_source
        && confidence >= 0.6
        && protected_until.is_finite()
        && protected_until >= 0.0
        && protected_until <= duration;
    if trusted {
        round(protected_until)
    } else {
        fallback_listen_floor(duration)
    }
}

/// `overlapContractFor(recipe)`：返回 `{ min, max }`；未知 recipe 落到
/// `clean-boundary-handoff`（`0, 0`）。
///
/// 已知差异：JS 用普通对象查表，`OVERLAP_CONTRACTS['constructor']` 这类
/// `Object.prototype` 键会命中原型链（返回 `{}`）；本函数按字符串精确匹配，
/// 不模拟原型链。规划器只会传上表里的 13 个名字，见交付报告。
pub fn overlap_contract_for(recipe: &str) -> Value {
    let (min_value, max_value) = contract_table(recipe).unwrap_or((0.0, 0.0));
    json!({
        "min": json_number(min_value),
        "max": json_number(max_value),
    })
}

/// `Number(contract && contract.min)`：`contract` 为假值时取 `Number(contract)` 本身。
fn contract_number(contract: &Value, key: &str) -> f64 {
    if js_truthy(contract) {
        number_or_nan(contract.get(key))
    } else {
        js_number(contract)
    }
}

/// `scoreOverlapContract(overlapSec, contract)`。
///
/// `overlap_sec` 与 `contract` 的字段都按 `Number()` 解释（调用方负责把
/// `"2.5"` 这类值先转成数字；本函数不再二次转换字符串）。
pub fn score_overlap_contract(overlap_sec: f64, contract: &Value) -> f64 {
    let overlap = overlap_sec;
    let min_value = contract_number(contract, "min");
    let max_value = contract_number(contract, "max");
    if !overlap.is_finite()
        || !min_value.is_finite()
        || !max_value.is_finite()
        || min_value < 0.0
        || max_value < min_value
    {
        return 0.0;
    }
    if overlap >= min_value && overlap <= max_value {
        return 1.0;
    }
    let distance = if overlap < min_value {
        min_value - overlap
    } else {
        overlap - max_value
    };
    let scale = max(0.5, max_value - min_value);
    round(clamp(1.0 - distance / scale, 0.0, 1.0))
}
