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
//!
//! 行为由 `scripts/record-cuefield-data.js` / `scripts/record-cuefield-candidates.js`
//! 录下的 fixture（`crates/mineradio-core/tests/fixtures/cuefield-data-cases.jsonl`、
//! `crates/mineradio-core/tests/fixtures/cuefield-candidates-cases.jsonl`）钉住，
//! 回放测试是 `crates/mineradio-core/tests/cuefield_data_recorded.rs` 与
//! `crates/mineradio-core/tests/cuefield_candidates_recorded.rs`。
//! 约定：JS 返回的 JSON 结构与这里的 `serde_json::Value` **逐字段相等**，
//! 数字一律经 [`crate::js::json_number`] 落成「整数值写成整数」的形态
//! （`JSON.stringify(1.0)` 是 `"1"`，`serde_json` 的 `1.0f64` 是 `"1.0"`）。
//!
//! 模块组合关系照抄 JS：`cue_profile` 调 `shadow_diagnostics`，
//! `structure_map` 复用 `cue_profile` 的 `round` / `toNumber` 语义。

pub mod adapter_mineradio;
pub mod cue_profile;
pub mod lrc_anchors;
pub mod planner_contracts;
pub mod section_candidates;
pub mod shadow_diagnostics;
pub mod structure_map;
pub mod transition_evaluator;

pub use adapter_mineradio::{normalize_mineradio_beat_map, MINERADIO_BEAT_COMBOS};
pub use cue_profile::build_cue_profile;
pub use lrc_anchors::{
    find_hook_entry, find_outgoing_phrase, find_section_entries, find_section_entry,
    normalize_text, parse_lrc,
};
pub use planner_contracts::{
    fallback_listen_floor, overlap_contract_for, resolve_listening_floor, score_overlap_contract,
    LANDING_TOLERANCE_SEC,
};
pub use section_candidates::{
    analyze_section_candidates, choose_transition_candidates, score_candidate_pair, score_entry,
    score_exit,
};
pub use shadow_diagnostics::build_shadow_diagnostics;
pub use structure_map::build_structure_map;
pub use transition_evaluator::{
    evaluate_transition_pair, infer_style_compatibility, is_closed_outgoing_phrase,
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

    /// JS 的 `n || 0`：`0`、`-0`、`NaN` 为假值时换成 `0`，其余原样。
    pub(crate) fn or_zero(value: f64) -> f64 {
        if value == 0.0 || value.is_nan() {
            0.0
        } else {
            value
        }
    }
}
