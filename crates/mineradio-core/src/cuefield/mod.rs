//! `cuefield/` 八个纯数据模块的 Rust 复刻（「cuefield 过渡规划器」数据层 + 候选层）。
//!
//! | JS | Rust 模块 |
//! |---|---|
//! | `cuefield/planner-contracts.js` | [`planner_contracts`] |
//! | `cuefield/lrc-anchors.js` | [`lrc_anchors`] |
//! | `cuefield/cue-profile.js` | [`cue_profile`] |
//! | `cuefield/shadow-diagnostics.js` | [`shadow_diagnostics`] |
//! | `cuefield/structure-map.js` | [`structure_map`] |
//! | `cuefield/adapter-mineradio.js` | [`adapter_mineradio`] |
//! | `cuefield/transition-evaluator.js` | [`transition_evaluator`] |
//! | `cuefield/section-candidates.js` | [`section_candidates`] |
//! | `cuefield/transition-router.js` | [`transition_router`] |
//! | `cuefield/musical-profile.js` | [`musical_profile`] |
//! | `cuefield/boundary-evidence.js` | [`boundary_evidence`] |
//! | `cuefield/bridge-planner.js` | [`bridge_planner`] |
//! | `cuefield/mineradio-bridge.js` | [`mineradio_bridge`] |
//! | `cuefield/transition-window-planner.js` | [`transition_window_planner`] |
//!
//! 行为由 `scripts/record-cuefield-data.js` / `scripts/record-cuefield-candidates.js` /
//! `scripts/record-cuefield-transition-parts.js` / `scripts/record-cuefield-windows.js` /
//! `scripts/record-cuefield-bridge.js`
//! 录下的 fixture
//! （`crates/mineradio-core/tests/fixtures/cuefield-data-cases.jsonl`、
//! `crates/mineradio-core/tests/fixtures/cuefield-candidates-cases.jsonl`、
//! `crates/mineradio-core/tests/fixtures/cuefield-transition-parts-cases.jsonl`、
//! `crates/mineradio-core/tests/fixtures/cuefield-windows.jsonl`、
//! `crates/mineradio-core/tests/fixtures/cuefield-bridge.jsonl`）钉住，
//! 回放测试是 `crates/mineradio-core/tests/cuefield_data_recorded.rs`、
//! `crates/mineradio-core/tests/cuefield_candidates_recorded.rs`、
//! `crates/mineradio-core/tests/cuefield_transition_parts_recorded.rs`、
//! `crates/mineradio-core/tests/cuefield_windows_recorded.rs` 与
//! `crates/mineradio-core/tests/cuefield_bridge_recorded.rs`。
//! 约定：JS 返回的 JSON 结构与这里的 `serde_json::Value` **逐字段相等**，
//! 数字一律经 [`crate::js::json_number`] 落成「整数值写成整数」的形态
//! （`JSON.stringify(1.0)` 是 `"1"`，`serde_json` 的 `1.0f64` 是 `"1.0"`）。
//!
//! 模块组合关系照抄 JS：`cue_profile` 调 `shadow_diagnostics`，
//! `structure_map` 复用 `cue_profile` 的 `round` / `toNumber` 语义。

pub mod adapter_mineradio;
pub mod boundary_evidence;
pub mod bridge_planner;
pub mod cue_profile;
pub mod lrc_anchors;
pub mod lyric_link;
pub mod mineradio_bridge;
pub mod musical_profile;
pub mod planner_contracts;
pub mod recipe_planner;
pub mod section_candidates;
pub mod shadow_diagnostics;
pub mod structure_map;
pub mod transition_artifact;
pub mod transition_evaluator;
pub mod transition_router;
pub mod transition_window_planner;

pub use adapter_mineradio::{normalize_mineradio_beat_map, MINERADIO_BEAT_COMBOS};
pub use boundary_evidence::{choose_end_crossfade_duration, evaluate_cadence_boundary};
pub use bridge_planner::{plan_bridge, trusted_climax};
pub use cue_profile::build_cue_profile;
pub use lrc_anchors::{
    find_hook_entry, find_outgoing_phrase, find_section_entries, find_section_entry,
    normalize_text, parse_lrc,
};
pub use lyric_link::score_lyric_link;
pub use mineradio_bridge::{
    build_live_tail_evidence, plan_cuefield_transition_from_cache, BeatMapCache,
};
pub use musical_profile::{
    build_musical_profile, compare_local_musical_windows, compare_musical_profiles,
    distance_to_window, estimate_key, key_compatibility, nearest_reliable_window,
};
pub use planner_contracts::{
    fallback_listen_floor, overlap_contract_for, resolve_listening_floor, score_overlap_contract,
    LANDING_TOLERANCE_SEC,
};
pub use recipe_planner::{
    build_safety_timeline_for_anchors, measure_timeline_window, plan_recipe_candidates,
};
pub use section_candidates::{
    analyze_section_candidates, choose_transition_candidates, score_candidate_pair, score_entry,
    score_exit,
};
pub use shadow_diagnostics::build_shadow_diagnostics;
pub use structure_map::build_structure_map;
pub use transition_artifact::{
    build_transition_artifact, compute_transition_artifact_id, verify_transition_artifact,
    ACTION_FIELDS,
};
pub use transition_evaluator::{
    evaluate_transition_pair, infer_style_compatibility, is_closed_outgoing_phrase,
};
pub use transition_router::classify_transition_route;
pub use transition_window_planner::{
    choose_transition_window, is_anchored_landing_diagnostic_valid,
};

/// JS 值语义里几个在两个以上模块都会用到的小工具。
///
/// 放在这里而不是每个文件各抄一份，是因为 `Number(undefined) === NaN`、
/// `Math.max(NaN, x) === NaN` 这类规则一旦抄错一处，回放测试会以
/// 「某个数字差 0.001」的形式暴露，很难反推到具体是哪份抄写。
pub(crate) mod js_value {
    use crate::js::{js_number, js_truthy};
    use serde_json::Value;

    /// `Number(undefined)` 是 `NaN`：属性不存在用 `None` 表示（**不能**用 `Null`，
    /// `Number(null)` 是 `0`，两者在 `toNumber`/`Number.isFinite` 判定上行为不同）。
    pub(crate) fn number_or_nan(value: Option<&Value>) -> f64 {
        match value {
            Some(value) => js_number(value),
            None => f64::NAN,
        }
    }

    /// JS 的 `Math.max`：任一操作数是 `NaN` 就返回 `NaN`。
    ///
    /// Rust 的 `f64::max` 会**忽略** `NaN`（返回另一个操作数），直接用会把
    /// `Math.max(0, NaN) === 0` 这种错误结果带进输出。
    pub(crate) fn max(left: f64, right: f64) -> f64 {
        if left.is_nan() || right.is_nan() {
            f64::NAN
        } else if left >= right {
            left
        } else {
            right
        }
    }

    /// JS 的 `Math.min`：任一操作数是 `NaN` 就返回 `NaN`。
    pub(crate) fn min(left: f64, right: f64) -> f64 {
        if left.is_nan() || right.is_nan() {
            f64::NAN
        } else if left <= right {
            left
        } else {
            right
        }
    }

    /// JS 的 `base && base[key]`：`base` 为假值时整个表达式的值就是 `base`
    /// （而不是 `undefined`）。`Number(false)` 是 `0`、`Number(null)` 是 `0`，
    /// 与 `Number(undefined)` 的 `NaN` 不同，所以这里必须把 `base` 原样返回。
    pub(crate) fn and_prop<'a>(base: &'a Value, key: &str) -> Option<&'a Value> {
        if js_truthy(base) {
            base.get(key)
        } else {
            Some(base)
        }
    }

    /// [`and_prop`] 的 `Option` 版本：`base` 缺失时整个表达式是 `undefined`。
    pub(crate) fn and_prop_opt<'a>(base: Option<&'a Value>, key: &str) -> Option<&'a Value> {
        base.and_then(|base| and_prop(base, key))
    }

    /// JS 的 `finiteOrNull(value)`：`null` / `undefined` / 空串先折成 `null`，
    /// 其余走 `Number()`，非有限值也折成 `null`。
    ///
    /// 注意空串是**显式**判断：`Number('') === 0` 是有限值，`' '` 则真的按 `0` 处理。
    pub(crate) fn finite_or_null(value: Option<&Value>) -> Option<f64> {
        match value {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if text.is_empty() => None,
            Some(value) => {
                let number = js_number(value);
                if number.is_finite() {
                    Some(number)
                } else {
                    None
                }
            }
        }
    }

    /// JS 的 `n || 0`：`0`、`-0`、`NaN` 为假值时换成 `0`，其余原样。
    pub(crate) fn or_zero(value: f64) -> f64 {
        if value == 0.0 || value.is_nan() {
            0.0
        } else {
            value
        }
    }
}
