//! `cuefield/mineradio-bridge.js` 的 Rust 复刻：把「缓存里的 beatmap entry」
//! 加工成完整的 cuefield 过渡计划。
//!
//! | JS | Rust |
//! |---|---|
//! | `planCuefieldTransitionFromCache(opts)` | [`plan_cuefield_transition_from_cache`] |
//! | `buildLiveTailEvidence(fromEntry, toEntry)` | [`build_live_tail_evidence`] |
//! | `readBeatMapCache` 注入 | [`BeatMapCache`] trait |
//!
//! 语义要点（逐条对齐 JS）：
//! - 缓存读取是同步注入：JS 的 `readBeatMapCache` 在这里换成
//!   [`BeatMapCache::read`]；条目缺失或 `entry.map` 假值时 JS 抛
//!   `BEATMAP_CACHE_MISS:<key>`，Rust 侧是 `Err("BEATMAP_CACHE_MISS:<key>")`
//!   （错误串与 JS `error.message` 逐字一致，`code` 由 `:` 前缀表达）。
//! - `Number(x) || 0`、`Math.max/min/round`、`??` 与 `||` 的区别、`String(x)`
//!   都走 [`crate::js`] 的助手；`NaN` 一律经 [`crate::js::json_number`] 落成
//!   JSON `null`（对齐 `JSON.stringify(NaN)`）。
//! - 属性「不存在」（`undefined`）在 `serde_json::Value` 里是**缺键**，与显式
//!   `null` 不是一回事：JS 对象字面量里的 `undefined` 会在序列化时丢键，所以
//!   这里凡是 JS 可能得到 `undefined` 的组装点，都用 `if let Some(...)` 决定
//!   是否插键。
//! - 输出里数字的规范化（整数值写成整数）由 [`crate::js::json_number`] 负责，
//!   与其它 cuefield 模块一致。
//!
//! 路由层（`server.js` 的 `/api/cuefield/transition`）**没有**接入这里：
//! `exitBias` / `maxEntryTime` 在原 JS 的这个函数里根本没有被读取，因此这里
//! 也不处理（见报告）。

use serde_json::{json, Map, Value};

use crate::cuefield::adapter_mineradio::normalize_mineradio_beat_map;
use crate::cuefield::bridge_planner::{plan_bridge, trusted_climax};
use crate::cuefield::cue_profile::build_cue_profile;
use crate::cuefield::js_value::{
    and_prop, and_prop_opt, finite_or_null, max, min, number_or_nan, or_zero,
};
use crate::cuefield::lrc_anchors::parse_lrc;
use crate::cuefield::planner_contracts::resolve_listening_floor;
use crate::cuefield::section_candidates::analyze_section_candidates;
use crate::cuefield::structure_map::build_structure_map;
use crate::cuefield::transition_artifact::build_transition_artifact;
use crate::cuefield::transition_window_planner::choose_transition_window;
use crate::js::text_or_empty;
use crate::js::{
    js_assign_into, js_len, js_round, js_string, js_trim, js_truncate, js_truthy, json_number,
};

/// `BOUNDARY_SOURCE_LABELS`：`normalizeBoundaryEvidence` 允许的来源标签。
const BOUNDARY_SOURCE_LABELS: [&str; 6] = [
    "audio-envelope",
    "spectral-change",
    "beat-grid",
    "lyric",
    "section",
    "stem",
];

/// `['ended', 'active', 'unknown', 'inactive']`：人声状态白名单。
const VOCAL_STATES: [&str; 4] = ["ended", "active", "unknown", "inactive"];

/// JS 里注入的 `readBeatMapCache(key)`，同步返回 beatmap entry（或 `null`）。
pub trait BeatMapCache {
    fn read(&self, key: &str) -> Option<Value>;
}

mod adapter;
mod compact;
mod diagnostics;
mod plan;

pub use plan::{build_live_tail_evidence, plan_cuefield_transition_from_cache};

#[cfg(test)]
mod tests {
    use super::adapter::{trusted_executable_window_plan, valid_live_end_crossfade_window};
    use serde_json::json;

    #[test]
    fn trusted_executable_window_plan_matches_js_gates() {
        let trusted = json!({
            "chosen": {
                "recipeCandidate": { "recipe": "quick-safe-fade" },
                "timeline": [{ "op": "play" }, { "op": "handoff" }],
                "sectionChoice": { "evaluation": { "tier": "usable" } }
            }
        });
        assert!(trusted_executable_window_plan(&trusted));
        let weak_tier = json!({
            "chosen": {
                "recipeCandidate": { "recipe": "quick-safe-fade" },
                "timeline": [{ "op": "handoff" }],
                "sectionChoice": { "evaluation": { "tier": "weak" } }
            }
        });
        assert!(!trusted_executable_window_plan(&weak_tier));
        let no_handoff = json!({
            "chosen": {
                "recipeCandidate": { "recipe": "quick-safe-fade" },
                "timeline": [{ "op": "play" }],
                "sectionChoice": { "evaluation": { "tier": "magic" } }
            }
        });
        assert!(!trusted_executable_window_plan(&no_handoff));
        let fallback_recipe = json!({
            "chosen": {
                "recipeCandidate": { "recipe": "honest-start-fallback" },
                "timeline": [{ "op": "handoff" }],
                "sectionChoice": { "evaluation": { "tier": "magic" } }
            }
        });
        assert!(!trusted_executable_window_plan(&fallback_recipe));
        let technical = json!({
            "chosen": {
                "technicalFailure": true,
                "recipeCandidate": { "recipe": "quick-safe-fade" },
                "timeline": [{ "op": "handoff" }],
                "sectionChoice": { "evaluation": { "tier": "usable" } }
            }
        });
        assert!(!trusted_executable_window_plan(&technical));
    }

    #[test]
    fn valid_live_end_crossfade_window_matches_js_gates() {
        let valid = json!({
            "chosen": {
                "recipeCandidate": { "recipe": "end-of-track-crossfade" },
                "timeline": [{ "deck": "B", "op": "play", "at": 0 }],
                "cadenceFallback": { "crossfadeDuration": 1.6 },
                "mixStart": 94.2,
                "handoffAt": 95.8
            }
        });
        assert!(valid_live_end_crossfade_window(&valid));
        let mut bad = valid.clone();
        bad["chosen"]["timeline"][0]["at"] = json!(0.5);
        assert!(!valid_live_end_crossfade_window(&bad));
        let mut bad = valid.clone();
        bad["chosen"]["handoffAt"] = json!(94.0);
        assert!(!valid_live_end_crossfade_window(&bad));
        let mut bad = valid.clone();
        bad["chosen"]["cadenceFallback"]["crossfadeDuration"] = json!(0);
        assert!(!valid_live_end_crossfade_window(&bad));
        let mut bad = valid.clone();
        bad["chosen"]["recipeCandidate"]["recipe"] = json!("quick-safe-fade");
        assert!(!valid_live_end_crossfade_window(&bad));
    }
}
