//! `cuefield/transition-window-planner.js` 的 Rust 复刻：窗口规划 + 兜底链。
//!
//! | JS | Rust |
//! |---|---|
//! | `clamp` / `ceilMillisecond` / `floorMillisecond` / `normalizePenalty` | 私有同名 snake_case |
//! | `normalizeRecentRecipes` | 私有 `normalize_recent_recipes` |
//! | `profileOf` / `musicalEvidenceFor` / `localMusicalEvidenceFor` | 私有 `profile_of` / `musical_evidence_for` / `local_musical_evidence_for` |
//! | `landingKind` / `normalizeEntry` / `landingOptions` | 私有 `landing_kind` / `normalize_entry` / `landing_options` |
//! | `scoreWindowExit` / `exitOptions` / `exitsForPolicy` | 私有 `score_window_exit` / `exit_options` / `exits_for_policy` |
//! | `rankWindow` / `rejectionReasons` | 私有 `rank_window` / `rejection_reasons` |
//! | `terminalRescue` / `technicalFailure` / `terminalRescuePolicy` | 私有 `terminal_rescue` / `technical_failure` / `terminal_rescue_policy` |
//! | `chooseCadenceFallbackWindow` / `cadenceCompleteResult` / `trustedFullOutroIntro` / `endOfTrackCrossfade` | 私有同名 |
//! | `isAnchoredLandingDiagnosticValid` | [`is_anchored_landing_diagnostic_valid`] |
//! | `chooseTransitionWindow` | [`choose_transition_window`] |
//!
//! 语义要点（逐条对齐源码；`round` 是 cue-profile 的三位 `round`，**没有**
//! `Number.EPSILON`，所以走 [`super::cue_profile::round_cue`]）：
//! - `normalizePenalty` 的入参是**原值**而不是 `toNumber`：字符串 `'0.5'`、
//!   `null`、`undefined`、`NaN` 全因 `Number.isFinite` 为假而返回 0，只有
//!   真数字才按 `min(1, value)` 计。
//! - `landingTime` 用 `Number.isFinite(Number(item))` 找第一个可用时间：
//!   `null` 会命中 `0`，`''` 也会命中 `0`，`undefined` 才算缺失。
//! - `landingKind` 的 `String(x || '')` 先做真值判断（`0` / `false` / `null`
//!   都变空串），且**不 trim**。
//! - `normalizeEntry` 是 `{...candidate, time, playFrom, landingAt, landingType}`：
//!   未知字段保留、已有键覆盖后仍在原位置。
//! - 排序比较器返回 `NaN` 时 JS 按 `+0` 处理（等价于稳定排序的「相等」），
//!   所以所有比较都经 `compare_numbers` 把 `NaN` 折成 `Equal`。
//! - 数字一律经 [`crate::js::json_number`] 落盘；`undefined` 属性在
//!   `JSON.stringify` 里会被丢弃，这里用 `Option<&Value>` 表示「键存在与否」。
//!
//! 已知与 JS 的差异（录不到的畸形输入）：JS 在 `fromAnalysis.structureMap`
//! 为 `null` 或候选数组不是数组时会抛 TypeError，这里按空对象 / 空数组处理；
//! 数字按 `f64` 计算，与 JS 的 IEEE-754 双精度一致。

use super::boundary_evidence::{choose_end_crossfade_duration, evaluate_cadence_boundary};
use super::cue_profile::{round_cue, to_number_opt};
use super::js_value::{and_prop, and_prop_opt, max, min, number_or_nan};
use super::musical_profile::{compare_local_musical_windows, compare_musical_profiles};
use super::planner_contracts::{score_overlap_contract, LANDING_TOLERANCE_SEC};
use super::recipe_planner::plan_recipe_candidates;
use super::section_candidates::score_candidate_pair_with;
use super::transition_router::classify_transition_route;
use crate::js::text_or_empty;
use crate::js::{js_number, js_round, js_string, js_trim, js_truthy, json_number};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;

mod cadence;
mod evidence;
mod exits;
mod landing;
mod rescue;
mod scoring;
mod selection;
mod shared;

pub use scoring::is_anchored_landing_diagnostic_valid;
pub use selection::choose_transition_window;
