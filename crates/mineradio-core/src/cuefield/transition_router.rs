//! `cuefield/transition-router.js` 的 Rust 复刻：根据两侧 profile、出点/入点证据与风险标记，
//! 选出一条过渡路线（`structure-mix` / `late-contrast-rise` / `late-contrast-release` /
//! `clean-boundary-handoff` / `terminal-rescue`），并给出推荐出点区间与打分指标。
//!
//! | JS | Rust |
//! |---|---|
//! | `finiteOrNull` | `super::js_value::finite_or_null` |
//! | `clamp` / `firstFinite` / `barTime` / `nearestBar` | 私有同名函数 |
//! | `chooseExit` / `chooseEntry` | 私有 `choose_exit` / `choose_entry` |
//! | `preferredExitRange` / `terminalPolicy` | 私有同名函数 |
//! | `classifyTransitionRoute` | [`classify_transition_route`] |
//!
//! 语义要点（逐条对齐源码）：
//! - `fromProfile = opts.fromProfile || {}`：`0` / `''` / `null` / `false` 都落到 `{}`，
//!   不是 `??`。
//! - `chooseExit` 的跳过条件是 `exit && exit.source === 'fallback'`：`exit` 本身是
//!   假值时**不会**被跳过，要等 `finiteOrNull(exit && exit.time)` 判定。
//! - `String(exit.type || '').toLowerCase()` 先做真值判断再 `String()`，所以
//!   `type: 0` 是空串、`type: ['release']` 会变 `'release'` 并吃到 +10 分。
//! - `opts.enableCleanBoundary === true` 与 `overlapEvidence.safe === true` 都是
//!   **严格布尔**比较，字符串 `"true"` 不算。
//! - `nearestBar` 用严格 `distance < nearestDistance`（不是 `<=`），并列时保留先出现的 bar。
//!
//! 已知与 JS 的差异：JS 在 `opts === null` 时读 `opts.fromProfile` 会抛 TypeError；
//! 这里把非对象 opts 按空对象处理（录制器只喂对象，回放不受影响）。

use super::js_value::{and_prop_opt, finite_or_null, max, min};
use crate::js::{js_string, js_truthy, json_number};
use serde_json::{json, Value};

/// `firstFinite(...values)`：返回第一个 `finiteOrNull` 非 null 的值。
fn first_finite(values: &[Option<&Value>]) -> Option<f64> {
    values.iter().find_map(|value| finite_or_null(*value))
}

/// `clamp(value, min, max)`：`Math.min(max, Math.max(min, value))`（NaN 传播方向同 JS）。
fn clamp(value: f64, min_value: f64, max_value: f64) -> f64 {
    min(max_value, max(min_value, value))
}

/// `barTime(bar)`：`firstFinite(bar && bar.start, bar && bar.time)`。
fn bar_time(bar: Option<&Value>) -> Option<f64> {
    first_finite(&[and_prop_opt(bar, "start"), and_prop_opt(bar, "time")])
}

/// `nearestBar(profile, target)`：返回距离 `target` 最近的 bar（严格小于才替换）。
///
/// 目标时间在调用点一定已是有限值（来自 `chooseExit` / `chooseEntry`），所以这里直接收
/// `f64`；`barTime` 不可用的 bar 在过滤阶段就被丢掉。
fn nearest_bar(profile: &Value, time: f64) -> Option<&Value> {
    let bars: Vec<&Value> = match profile.get("bars") {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|bar| bar_time(Some(bar)).is_some())
            .collect(),
        _ => Vec::new(),
    };

    let mut nearest: Option<&Value> = None;
    for bar in bars {
        match nearest {
            None => nearest = Some(bar),
            Some(best) => {
                // `barTime` 在过滤阶段已经确认可用，`unwrap` 不会触发。
                let distance = (bar_time(Some(bar)).unwrap() - time).abs();
                let nearest_distance = (bar_time(Some(best)).unwrap() - time).abs();
                if distance < nearest_distance {
                    nearest = Some(bar);
                }
            }
        }
    }
    nearest
}

/// `String(value || '')`：真值判断在前，`null` / `undefined` / `0` / `''` 都给空串。
fn text_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(value) if js_truthy(value) => js_string(value),
        _ => String::new(),
    }
}

struct Chosen {
    time: f64,
    score: f64,
}

/// `chooseExit(exits)`：`source === 'fallback'` 的出点直接跳过；分数并列时保留先出现的。
fn choose_exit(exits: &[Value]) -> Option<Chosen> {
    let mut best: Option<Chosen> = None;
    for exit in exits {
        if js_truthy(exit) && exit.get("source").and_then(Value::as_str) == Some("fallback") {
            continue;
        }
        let Some(time) = finite_or_null(and_prop_opt(Some(exit), "time")) else {
            continue;
        };
        let type_text = text_or_empty(and_prop_opt(Some(exit), "type")).to_lowercase();
        let confidence = first_finite(&[and_prop_opt(Some(exit), "confidence")]).unwrap_or(0.0);
        let late_penalty = first_finite(&[and_prop_opt(Some(exit), "latePenalty")]).unwrap_or(0.0);
        let source_score = match exit.get("source").and_then(Value::as_str) {
            Some("fallback") => 0.0,
            _ => 100.0,
        };
        let score = source_score + if type_text == "release" { 10.0 } else { 0.0 } + confidence
            - late_penalty;
        if best.as_ref().is_none_or(|current| score > current.score) {
            best = Some(Chosen { time, score });
        }
    }
    best
}

/// `chooseEntry(entries)`：入点时间优先取 `landingAt`，其次 `time`。
fn choose_entry(entries: &[Value]) -> Option<Chosen> {
    let mut best: Option<Chosen> = None;
    for entry in entries {
        if js_truthy(entry) && entry.get("source").and_then(Value::as_str) == Some("fallback") {
            continue;
        }
        let Some(time) = first_finite(&[
            and_prop_opt(Some(entry), "landingAt"),
            and_prop_opt(Some(entry), "time"),
        ]) else {
            continue;
        };
        let confidence = first_finite(&[and_prop_opt(Some(entry), "confidence")]).unwrap_or(0.0);
        let source_score = match entry.get("source").and_then(Value::as_str) {
            Some("fallback") => 0.0,
            _ => 100.0,
        };
        let score = source_score + confidence;
        if best.as_ref().is_none_or(|current| score > current.score) {
            best = Some(Chosen { time, score });
        }
    }
    best
}

/// `preferredExitRange(baseMin, baseMax, protectedRatio)`。
fn preferred_exit_range(base_min: f64, base_max: f64, protected_ratio: f64) -> Value {
    let lower = max(base_min, protected_ratio);
    json!([json_number(lower), json_number(max(base_max, lower))])
}

/// `metrics` 的形状：两次 `fromSnap` / `toSnap` 等字段，顺序照抄 JS。
fn metrics_value(
    from_snap: f64,
    to_snap: f64,
    snap_delta: f64,
    energy_delta: f64,
    tempo_delta: f64,
    tempo_known: f64,
    directionality_mismatch: f64,
) -> Value {
    json!({
        "fromSnap": json_number(from_snap),
        "toSnap": json_number(to_snap),
        "snapDelta": json_number(snap_delta),
        "energyDelta": json_number(energy_delta),
        "tempoDelta": json_number(tempo_delta),
        "tempoKnown": json_number(tempo_known),
        "directionalityMismatch": json_number(directionality_mismatch),
    })
}

/// `reasons.slice(0, 4)`。
fn reasons_value(reasons: &[&str]) -> Value {
    Value::Array(
        reasons
            .iter()
            .take(4)
            .map(|reason| json!(*reason))
            .collect(),
    )
}

/// `terminalPolicy(protectedRatio, reasons, metrics)`。
fn terminal_policy(protected_ratio: f64, reasons: &[&str], metrics: &Value) -> Value {
    json!({
        "route": "terminal-rescue",
        "compatibilityClass": "uncertain",
        "contrastDirection": "unknown",
        "preferredExitRange": preferred_exit_range(0.88, 0.96, protected_ratio),
        "entryPolicy": "start-or-downbeat",
        "overlapClass": "short",
        "recipe": "terminal-rescue",
        "reasons": reasons_value(reasons),
        "metrics": metrics.clone(),
    })
}

/// `classifyTransitionRoute(opts)`。
pub fn classify_transition_route(opts: &Value) -> Value {
    let empty = json!({});
    let from_profile = match opts.get("fromProfile") {
        Some(value) if js_truthy(value) => value,
        _ => &empty,
    };
    let to_profile = match opts.get("toProfile") {
        Some(value) if js_truthy(value) => value,
        _ => &empty,
    };
    let exits: &[Value] = match opts.get("exits") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let entries: &[Value] = match opts.get("entries") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let risks: &[Value] = match opts.get("risks") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };

    let directionality_mismatch = if risks
        .iter()
        .any(|risk| risk.as_str() == Some("directionality mismatch"))
    {
        1.0
    } else {
        0.0
    };
    let style_bridge_mismatch = risks
        .iter()
        .any(|risk| risk.as_str() == Some("style bridge mismatch"));

    let duration_a = finite_or_null(from_profile.get("duration"));
    let duration_b = finite_or_null(to_profile.get("duration"));
    let bpm_a = finite_or_null(from_profile.get("bpm"));
    let bpm_b = finite_or_null(to_profile.get("bpm"));

    let tempo_known = matches!((bpm_a, bpm_b), (Some(a), Some(b)) if a > 0.0 && b > 0.0);
    let tempo_known_value = if tempo_known { 1.0 } else { 0.0 };
    let tempo_delta = if tempo_known {
        let first = bpm_a.unwrap();
        let second = bpm_b.unwrap();
        (first - second).abs() / max(first, second)
    } else {
        1.0
    };
    let protected_ratio = clamp(
        finite_or_null(opts.get("protectedUntil")).unwrap_or(0.0)
            / max(1.0, duration_a.unwrap_or(0.0)),
        0.0,
        1.0,
    );

    let base_metrics = metrics_value(
        0.0,
        0.0,
        0.0,
        0.0,
        tempo_delta,
        tempo_known_value,
        directionality_mismatch,
    );

    let invalid_duration =
        duration_a.is_none_or(|duration| duration <= 0.0) || duration_b.is_none_or(|d| d <= 0.0);
    if invalid_duration {
        return terminal_policy(protected_ratio, &["invalid-duration"], &base_metrics);
    }
    if !tempo_known {
        return terminal_policy(protected_ratio, &["invalid-bpm"], &base_metrics);
    }

    let exit = choose_exit(exits);
    let entry = choose_entry(entries);
    let (Some(exit), Some(entry)) = (exit, entry) else {
        return terminal_policy(protected_ratio, &["missing-structure"], &base_metrics);
    };

    let from_bar = nearest_bar(from_profile, exit.time);
    let to_bar = nearest_bar(to_profile, entry.time);
    let from_snap = first_finite(&[
        and_prop_opt(from_bar, "snapDensity"),
        and_prop_opt(from_bar, "snap"),
    ]);
    let to_snap = first_finite(&[
        and_prop_opt(to_bar, "snapDensity"),
        and_prop_opt(to_bar, "snap"),
    ]);
    let from_energy = finite_or_null(and_prop_opt(from_bar, "energy"));
    let to_energy = finite_or_null(and_prop_opt(to_bar, "energy"));
    let (Some(from_snap), Some(to_snap), Some(from_energy), Some(to_energy)) =
        (from_snap, to_snap, from_energy, to_energy)
    else {
        return terminal_policy(protected_ratio, &["missing-analysis"], &base_metrics);
    };

    let snap_delta = to_snap - from_snap;
    let energy_delta = to_energy - from_energy;
    let metrics = metrics_value(
        from_snap,
        to_snap,
        snap_delta,
        energy_delta,
        tempo_delta,
        tempo_known_value,
        directionality_mismatch,
    );

    let mut reasons: Vec<&str> = Vec::new();
    if directionality_mismatch == 1.0 {
        reasons.push("directionality-mismatch");
    }
    if style_bridge_mismatch && tempo_delta >= 0.18 {
        let mut terminal_reasons = reasons.clone();
        terminal_reasons.push("style-bridge-mismatch");
        return terminal_policy(protected_ratio, &terminal_reasons, &metrics);
    }

    let urgent_rise = to_snap >= 0.42 && snap_delta >= 0.18;
    let urgent_release = from_snap >= 0.42 && snap_delta <= -0.18;
    let secondary_rise = energy_delta >= 0.25
        && tempo_delta >= 0.08
        && (directionality_mismatch == 1.0 || snap_delta > 0.0);
    let secondary_release = energy_delta <= -0.25
        && tempo_delta >= 0.08
        && (directionality_mismatch == 1.0 || snap_delta < 0.0);

    if urgent_rise || secondary_rise {
        let mut branch_reasons = reasons;
        branch_reasons.push(if urgent_rise {
            "snap-rise"
        } else {
            "energy-tempo-rise"
        });
        return json!({
            "route": "late-contrast-rise",
            "compatibilityClass": "contrast",
            "contrastDirection": "rising",
            "preferredExitRange": preferred_exit_range(0.75, 0.9, protected_ratio),
            "entryPolicy": "filtered-runway",
            "overlapClass": "short",
            "recipe": "late-contrast-rise",
            "reasons": reasons_value(&branch_reasons),
            "metrics": metrics,
        });
    }

    if urgent_release || secondary_release {
        let mut branch_reasons = reasons;
        branch_reasons.push(if urgent_release {
            "snap-release"
        } else {
            "energy-tempo-release"
        });
        return json!({
            "route": "late-contrast-release",
            "compatibilityClass": "contrast",
            "contrastDirection": "falling",
            "preferredExitRange": preferred_exit_range(0.72, 0.9, protected_ratio),
            "entryPolicy": "quiet-runway",
            "overlapClass": "short-or-medium",
            "recipe": "late-contrast-release",
            "reasons": reasons_value(&branch_reasons),
            "metrics": metrics,
        });
    }

    let overlap_evidence_safe = match opts.get("overlapEvidence") {
        Some(evidence) if js_truthy(evidence) => evidence.get("safe") == Some(&Value::Bool(true)),
        _ => false,
    };
    if opts.get("enableCleanBoundary") == Some(&Value::Bool(true)) && !overlap_evidence_safe {
        let mut branch_reasons = reasons;
        branch_reasons.push("overlap-evidence-absent");
        return json!({
            "route": "clean-boundary-handoff",
            "compatibilityClass": "conservative",
            "contrastDirection": "balanced",
            "preferredExitRange": preferred_exit_range(0.32, 0.78, protected_ratio),
            "entryPolicy": "natural-boundary",
            "overlapClass": "none",
            "recipe": "clean-boundary-handoff",
            "reasons": reasons_value(&branch_reasons),
            "metrics": metrics,
        });
    }

    json!({
        "route": "structure-mix",
        "compatibilityClass": "compatible",
        "contrastDirection": "balanced",
        "preferredExitRange": preferred_exit_range(0.32, 0.78, protected_ratio),
        "entryPolicy": "best-supported",
        "overlapClass": "adaptive",
        "recipe": "structure-window",
        "reasons": reasons_value(&reasons),
        "metrics": metrics,
    })
}
