//! 移植自 `cuefield/recipe-planner.js`（1287 行）。
//!
//! 三个导出：`build_safety_timeline_for_anchors`、`measure_timeline_window`、
//! `plan_recipe_candidates`。语义要点：
//!
//! - `Math.min` / `Math.max` 一律走 JS 的 NaN 传播版本（[`super::js_value`]）。
//! - `round` 来自 `cue-profile`：内部先 `toNumber`，因此 **`round(NaN) === 0`**，
//!   不能换成 `f64::round`。
//! - `toNumber(x)` 默认 0，`toNumber(x, NaN)` 用来显式传播 NaN；两者不可混用。
//! - JS 的稳定排序用 Rust 稳定 `sort_by` + 原顺序；比较器里的 NaN 视为相等。

use std::cmp::Ordering;
use std::f64::consts::PI;

use serde_json::{Map, Value};

use super::cue_profile::{average, round_cue, to_number_opt};
use super::js_value::{and_prop_opt, max, min, number_or_nan};
use super::musical_profile::compare_musical_profiles;
use super::planner_contracts::{overlap_contract_for, LANDING_TOLERANCE_SEC};
use crate::js::{js_number, js_round, js_string, js_truthy, json_number};

#[macro_use]
mod shared;
mod anchors;
mod candidates;
mod eligibility;
mod measurement;
mod plan;
mod safety;

pub use plan::plan_recipe_candidates;
pub use safety::{build_safety_timeline_for_anchors, measure_timeline_window};
