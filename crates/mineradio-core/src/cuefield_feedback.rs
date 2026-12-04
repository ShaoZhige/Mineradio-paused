//! `cuefield/feedback-log.js` 的 Rust 复刻：切歌过渡的本地反馈记录与统计。
//!
//! 反馈只落在本机（`data/cuefield-feedback.jsonl`），不出网、不碰凭据 —— 这是
//! `/api/cuefield/feedback` 能成为「纯本地」接线刀的原因。
//!
//! ## 与 JS 的对应关系
//!
//! | JS | Rust |
//! |---|---|
//! | `roundNumber` | [`round_number`] |
//! | `compactString` | [`compact_string`] |
//! | `compactVersion` | [`compact_version`] |
//! | `compactPair` | [`compact_pair`] |
//! | `compactTransition` | [`compact_transition`] |
//! | `buildCuefieldFeedbackRecord` | [`build_feedback_record`] |
//! | `readCuefieldFeedbackStats` | [`read_feedback_stats`] |
//!
//! 行为由 `tests/cuefield_feedback_recorded.rs` 回放 `scripts/record-cuefield-feedback.js`
//! 录下的 270 条 fixture 钉住。
//!
//! ## 两处排序
//!
//! `finalizeBuckets` 的第三级 tiebreak 是 `a.key.localeCompare(b.key)` —— ICU collation，
//! 走 [`crate::js::locale_compare`]（locale 固定 zh-CN，理由见那边的文档）。
//! `failedSamples` 的第二级是 `String(createdAt).localeCompare(...)`，键是 ISO 时间串，
//! collation 与字节序等价（`js.rs` 里有测试钉着），但仍统一走 `locale_compare` 以免
//! 两处语义分叉。

use crate::js::{js_number, js_round, js_string, js_trim, js_truthy, locale_compare};
use serde_json::{Map, Value};

/// `cuefield-feedback-v2` 的记录 schema。
pub const FEEDBACK_SCHEMA: &str = "cuefield-feedback-v2";

/// `pair` / `transition` 收到 `null` 时的稳定错误码。
///
/// JS 在这两种情况抛 `TypeError: Cannot read properties of null (reading '…')` ——
/// 文本随 V8 版本变（早期版本是 `Cannot read property '…' of null`），逐字复刻没有意义。
/// 行为（**拒绝 null**）与 JS 一致，只有消息文本不同。
pub const NULL_ARGUMENT: &str = "CUEFIELD_NULL_ARGUMENT";

/// `CUEFIELD_VERSION_IDENTIFIER = /^[A-Za-z0-9][A-Za-z0-9._-]*$/`。
///
/// `feedbackCohort` 用它判 buildSha / auditionCohort 是否是合法标识符。
/// **不合法就整条降级成 `legacy-unversioned`** —— 少认一个字符都会让统计里的
/// cohort 分组与 JS 不同。
fn is_version_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-')
}

// ---------------------------------------------------------------------------
// 基础紧凑化
// ---------------------------------------------------------------------------

/// `roundNumber(value, digits = 3)`：`null` / `''` / 非有限数给 `None`，否则四舍五入。
///
/// JS 的 `Math.round` 是「向 +∞ 取整」（`-0.5 → -0`），[`js_round`] 已复刻。
/// 结果是 `0` 时 JS 给 `0` 而不是 `-0`，`num()` 会把 `-0.0` 归一成整数 0。
pub fn round_number(value: &Value) -> Option<f64> {
    if value.is_null() {
        return None;
    }
    if let Value::String(text) = value {
        if text.is_empty() {
            return None;
        }
    }
    let number = js_number(value);
    if !number.is_finite() {
        return None;
    }
    let factor = 10f64.powi(3);
    Some(js_round(number * factor) / factor)
}

/// `roundNumber` 的 `Value` 形态：算不出就给 `Value::Null`。
fn round_value(value: &Value) -> Value {
    match round_number(value) {
        Some(number) => crate::js::num(number),
        None => Value::Null,
    }
}

/// `compactString(value, maxLength)`：`String(value == null ? '' : value).trim()` 后截断。
///
/// 截断按 **UTF-16 码元**（JS 的 `String.prototype.slice`），不是字符数 ——
/// [`js_truncate`] 已按码元实现。
pub fn compact_string(value: &Value, max_length: usize) -> String {
    let text = match value {
        Value::Null => String::new(),
        other => js_string(other),
    };
    let trimmed = js_trim(&text);
    crate::js::js_truncate(trimmed, max_length)
}

/// `compactList(value, maxItems)`：非数组给 `[]`，截断后逐项紧凑化并丢掉空串。
pub fn compact_list(value: &Value, max_items: usize) -> Value {
    let Some(items) = value.as_array() else {
        return Value::Array(Vec::new());
    };
    let out: Vec<Value> = items
        .iter()
        .take(max_items)
        .map(|item| Value::String(compact_string(item, 80)))
        .filter(|item| item.as_str() != Some(""))
        .collect();
    Value::Array(out)
}

/// `presentValue(value)`：`null` / `''` / 空数组 / 非有限数都算「不存在」。
fn present_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Number(_) => js_number(value).is_finite(),
        _ => true,
    }
}

/// `firstPresent(...values)`：第一个「存在」的候选，全都没有就给 `undefined`。
fn first_present<'a>(candidates: &[&'a Value]) -> Option<&'a Value> {
    candidates
        .iter()
        .copied()
        .find(|value| present_value(value))
}

/// `isPlainObject(value)`：原型是 `Object.prototype` 或 `null`。
///
/// JSON 解析出来的对象在 JS 里都是 plain object；数组 / null / 标量都不是。
/// `sanitizeShadowDiagnostics` 靠它拒掉数组形式的 `from` / `to`。
fn is_plain_object(value: &Value) -> bool {
    matches!(value, Value::Object(_))
}

/// 「键不存在」的哨兵 —— 对应 JS 的 `undefined`。
///
/// **必须与 `Value::Null` 区分开**：JS 的默认参数（`function f(x = {})`）只对
/// `undefined` 生效，`null` 会原样传进去，于是 `null.fromKey` 抛 TypeError。
/// 缺键与显式 `null` 在这里走的是两条完全不同的路：
///
/// | 形态 | JS | Rust |
/// |---|---|---|
/// | 缺键 / `undefined` | 默认参数生效 → `{}` | `UNDEFINED` → `plain_map` 给空 map |
/// | 显式 `null` | 抛 TypeError | `compact_pair` / `compact_transition` 返回 `Err` |
static UNDEFINED: Value = Value::Null;

/// 读字段：缺键给 [`UNDEFINED`]（JS 的 `undefined`），显式 `null` 原样给 `Value::Null`。
fn field<'a>(map: &'a Map<String, Value>, key: &str) -> &'a Value {
    map.get(key).unwrap_or(&UNDEFINED)
}

/// 把 `Value` 当对象用；不是对象就给空 map（对应 JS 的 `value && typeof value === 'object'`）。
fn as_map(value: &Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    }
}

/// 「是对象且不是数组」的 map 视图 —— `compactVersion` / `sanitizeShadowSide` 用。
///
/// `undefined` / `null` / 数组 / 标量都退化成空 map（JS 的 `version = {}` 默认参数 +
/// `isPlainObject` 判定）。
fn plain_map(value: &Value) -> Map<String, Value> {
    if is_plain_object(value) {
        as_map(value)
    } else {
        Map::new()
    }
}

// 缺键（`undefined`）与显式 `null` 的区分只在 `compact_pair` / `compact_transition`
// 的入口需要 —— 那里要复刻「默认参数只对 undefined 生效」。
// `Value` 层面分不开两者，所以调用点按「键是否存在」判（见 `build_feedback_record`），
// 这两个函数只负责**拒绝传进来的 `Value::Null`**。

// ---------------------------------------------------------------------------
// version / pair
// ---------------------------------------------------------------------------

/// `compactVersion(version = {})`：八个字段各自紧凑化，空串走 `||` 兜底。
pub fn compact_version(version: &Value) -> Value {
    let source = plain_map(version);
    let mut out = Map::new();
    // `compactString(x, n) || '兜底'`：紧凑化后为空串才用兜底值。
    let or_default = |key: &str, max: usize, fallback: &str| -> Value {
        let text = compact_string(field(&source, key), max);
        if text.is_empty() {
            Value::String(fallback.to_string())
        } else {
            Value::String(text)
        }
    };
    out.insert("buildSha".into(), or_default("buildSha", 40, "dev"));
    out.insert(
        "plannerVersion".into(),
        or_default("plannerVersion", 48, "legacy-planner"),
    );
    out.insert(
        "runtimeVersion".into(),
        or_default("runtimeVersion", 48, "legacy-runtime"),
    );
    out.insert(
        "capabilityLevel".into(),
        or_default("capabilityLevel", 40, "whole-track-baseline"),
    );
    // 这三个**没有兜底**：紧凑化后是空串就留空串。
    out.insert(
        "stemAnalyzer".into(),
        Value::String(compact_string(field(&source, "stemAnalyzer"), 40)),
    );
    out.insert(
        "stemModelVersion".into(),
        Value::String(compact_string(field(&source, "stemModelVersion"), 64)),
    );
    out.insert(
        "auditionCohort".into(),
        or_default("auditionCohort", 48, "live"),
    );
    out.insert("variantId".into(), or_default("variantId", 48, "current"));
    Value::Object(out)
}

/// `compactPair(pair = {})`：六个字段各自紧凑化（键 120、标题/艺术家 160）。
///
/// ## `null` 会抛错（与 JS 一致），但错误文本不同
///
/// JS 的默认参数只对 `undefined` 生效：传 `null` 时 `pair.fromKey` 抛
/// `TypeError: Cannot read properties of null (reading 'fromKey')`。这里同样**拒绝 null**
/// （返回 `Err`），但消息是稳定的 `CUEFIELD_NULL_ARGUMENT` —— V8 的 TypeError 文本
/// 随版本变（早期是 `Cannot read property 'fromKey' of null`），逐字复刻没有意义。
/// 路由层的 catch 会把它当 `err.message` 回给前端，前端只当诊断串用。
pub fn compact_pair(pair: &Value) -> Result<Value, String> {
    if pair.is_null() {
        return Err(NULL_ARGUMENT.to_string());
    }
    let source = plain_map(pair);
    let mut out = Map::new();
    out.insert(
        "fromKey".into(),
        Value::String(compact_string(field(&source, "fromKey"), 120)),
    );
    out.insert(
        "toKey".into(),
        Value::String(compact_string(field(&source, "toKey"), 120)),
    );
    out.insert(
        "fromTitle".into(),
        Value::String(compact_string(field(&source, "fromTitle"), 160)),
    );
    out.insert(
        "fromArtist".into(),
        Value::String(compact_string(field(&source, "fromArtist"), 160)),
    );
    out.insert(
        "toTitle".into(),
        Value::String(compact_string(field(&source, "toTitle"), 160)),
    );
    out.insert(
        "toArtist".into(),
        Value::String(compact_string(field(&source, "toArtist"), 160)),
    );
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// 数值辅助
// ---------------------------------------------------------------------------

/// `normalizeHookCount(value)`：非有限给 `null`，否则 `max(0, round(n))`。
fn normalize_hook_count(value: &Value) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    let number = js_number(value);
    if !number.is_finite() {
        return Value::Null;
    }
    crate::js::num(js_round(number).max(0.0))
}

/// `normalizeSustainedEnergy(value)`：布尔原样、数字四舍五入、其余 `null`。
fn normalize_sustained_energy(value: &Value) -> Value {
    match value {
        Value::Bool(_) => value.clone(),
        Value::Number(_) => round_value(value),
        _ => Value::Null,
    }
}

/// `boundedRoundedNumber(value, min, max, fallback)`：算不出给 fallback，否则夹逼。
fn bounded_rounded_number(value: &Value, min: f64, max: f64, fallback: f64) -> f64 {
    match round_number(value) {
        Some(number) => number.max(min).min(max),
        None => fallback,
    }
}

/// `validatedRoundedNumber(value, min, max)`：`null` / `''` / 越界 / 非有限都给 `null`。
fn validated_rounded_number(value: &Value, min: f64, max: f64) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    if let Value::String(text) = value {
        if text.is_empty() {
            return Value::Null;
        }
    }
    let number = js_number(value);
    if !number.is_finite() || number < min || number > max {
        return Value::Null;
    }
    round_value(value)
}

/// 去重 + 截断的列表紧凑化（`compactRejectionReasons` / `compactRouteReasons` 共用）。
///
/// `Array.from(new Set(...))` 保插入序，去重发生在**紧凑化与过滤之后**。
fn compact_unique_list(value: &Value, max_items: usize, max_length: usize) -> Value {
    let Some(items) = value.as_array() else {
        return Value::Array(Vec::new());
    };
    let mut seen: Vec<String> = Vec::new();
    for item in items {
        let text = compact_string(item, max_length);
        if text.is_empty() || seen.contains(&text) {
            continue;
        }
        seen.push(text);
    }
    seen.truncate(max_items);
    Value::Array(seen.into_iter().map(Value::String).collect())
}

/// `compactTerminalRescueClass(value)`：取首字符大写，白名单 `A`/`B`/`C`。
fn compact_terminal_rescue_class(value: &Value) -> Value {
    let text = compact_string(value, 1);
    let upper = text.to_uppercase();
    if matches!(upper.as_str(), "A" | "B" | "C") {
        Value::String(upper)
    } else {
        Value::String(String::new())
    }
}

/// `compactPreferredExitRange(value)`：必须恰好两个有限数，夹到 0..1 后升序。
fn compact_preferred_exit_range(value: &Value) -> Value {
    let Some(items) = value.as_array() else {
        return Value::Array(Vec::new());
    };
    if items.len() != 2 {
        return Value::Array(Vec::new());
    }
    let mut bounded = Vec::with_capacity(2);
    for item in items {
        // `value.map(Number)`：`Number(null)` 是 0（有限，**不拒绝**），
        // `Number(undefined)` 是 NaN（`range.every(Number.isFinite)` 为假 → 整体给 []）。
        let number = js_number(item);
        if !number.is_finite() {
            return Value::Array(Vec::new());
        }
        // `roundNumber(Math.max(0, Math.min(1, number)))` —— 传进 roundNumber 的已经是
        // 数字（不是 null / ''），所以这里直接算，别再走一遍 round_number 的 null 判定。
        let clamped = number.clamp(0.0, 1.0);
        bounded.push(js_round(clamped * 1000.0) / 1000.0);
    }
    let low = bounded[0].min(bounded[1]);
    let high = bounded[0].max(bounded[1]);
    Value::Array(vec![crate::js::num(low), crate::js::num(high)])
}

/// `compactFakeOutMs(value)`：`null` / `''` / 非有限给 `null`，否则夹到 0..200 取整。
fn compact_fake_out_ms(value: &Value) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    if let Value::String(text) = value {
        if text.is_empty() {
            return Value::Null;
        }
    }
    let number = js_number(value);
    if !number.is_finite() {
        return Value::Null;
    }
    crate::js::num(js_round(number.clamp(0.0, 200.0)))
}

/// `Math.max(0, Math.min(12, Number(v) || 0))` —— candidateCount 的夹逼。
fn candidate_count(value: &Value) -> Value {
    let number = js_number(value);
    // `Number(v) || 0`：NaN / 0 都落到 0。
    let number = if number == 0.0 || number.is_nan() {
        0.0
    } else {
        number
    };
    crate::js::num(number.clamp(0.0, 12.0))
}

// ---------------------------------------------------------------------------
// shadow diagnostics
// ---------------------------------------------------------------------------

/// `sanitizeShadowSide(value)`：单侧的 phrase / tempo / downbeat / loudness。
fn sanitize_shadow_side(value: &Value) -> Value {
    let source = plain_map(value);
    let phrase = plain_map(field(&source, "phrase"));
    let tempo = plain_map(field(&source, "tempo"));
    let downbeat = plain_map(field(&source, "downbeat"));
    let loudness = plain_map(field(&source, "loudness"));

    // `[4, 8, 16, 32].includes(Number(phrase.selectedBars))`：注意 `Number('16')` 是 16，
    // 所以字符串 '16' 也命中；`'16x'` 是 NaN，不命中。
    let selected_bars_raw = js_number(field(&phrase, "selectedBars"));
    let selected_bars = if [4.0, 8.0, 16.0, 32.0].contains(&selected_bars_raw) {
        selected_bars_raw
    } else {
        8.0
    };

    let short_term_lufs = validated_rounded_number(field(&loudness, "shortTermLufs"), -80.0, 6.0);
    let true_peak_dbtp = validated_rounded_number(field(&loudness, "truePeakDbtp"), -80.0, 6.0);
    let loudness_available = field(&loudness, "available") == &Value::Bool(true)
        && !short_term_lufs.is_null()
        && !true_peak_dbtp.is_null();

    let mut phrase_out = Map::new();
    phrase_out.insert("selectedBars".into(), crate::js::num(selected_bars));
    phrase_out.insert(
        "offsetBars".into(),
        crate::js::num(js_round(bounded_rounded_number(
            field(&phrase, "offsetBars"),
            0.0,
            31.0,
            0.0,
        ))),
    );
    phrase_out.insert(
        "confidence".into(),
        crate::js::num(bounded_rounded_number(
            field(&phrase, "confidence"),
            0.0,
            1.0,
            0.0,
        )),
    );
    phrase_out.insert(
        "candidateCount".into(),
        crate::js::num(js_round(bounded_rounded_number(
            field(&phrase, "candidateCount"),
            0.0,
            128.0,
            0.0,
        ))),
    );
    phrase_out.insert(
        "stable".into(),
        Value::Bool(field(&phrase, "stable") == &Value::Bool(true)),
    );

    let mut tempo_out = Map::new();
    tempo_out.insert(
        "medianStep".into(),
        validated_rounded_number(field(&tempo, "medianStep"), 0.1, 4.0),
    );
    tempo_out.insert(
        "localBpm".into(),
        validated_rounded_number(field(&tempo, "localBpm"), 20.0, 400.0),
    );
    tempo_out.insert(
        "driftRatio".into(),
        validated_rounded_number(field(&tempo, "driftRatio"), 0.0, 1.0),
    );
    tempo_out.insert(
        "confidence".into(),
        crate::js::num(bounded_rounded_number(
            field(&tempo, "confidence"),
            0.0,
            1.0,
            0.0,
        )),
    );
    tempo_out.insert(
        "stable".into(),
        Value::Bool(field(&tempo, "stable") == &Value::Bool(true)),
    );

    let mut downbeat_out = Map::new();
    downbeat_out.insert(
        "confidence".into(),
        crate::js::num(bounded_rounded_number(
            field(&downbeat, "confidence"),
            0.0,
            1.0,
            0.0,
        )),
    );
    downbeat_out.insert(
        "phaseErrorMs".into(),
        validated_rounded_number(field(&downbeat, "phaseErrorMs"), 0.0, 5000.0),
    );
    downbeat_out.insert(
        "stable".into(),
        Value::Bool(field(&downbeat, "stable") == &Value::Bool(true)),
    );

    let mut loudness_out = Map::new();
    loudness_out.insert("available".into(), Value::Bool(loudness_available));
    loudness_out.insert(
        "shortTermLufs".into(),
        if loudness_available {
            short_term_lufs
        } else {
            Value::Null
        },
    );
    loudness_out.insert(
        "truePeakDbtp".into(),
        if loudness_available {
            true_peak_dbtp
        } else {
            Value::Null
        },
    );
    loudness_out.insert(
        "reason".into(),
        Value::String(compact_string(field(&loudness, "reason"), 40)),
    );

    let mut out = Map::new();
    out.insert("phrase".into(), Value::Object(phrase_out));
    out.insert("tempo".into(), Value::Object(tempo_out));
    out.insert("downbeat".into(), Value::Object(downbeat_out));
    out.insert("loudness".into(), Value::Object(loudness_out));
    Value::Object(out)
}

/// `sanitizeShadowDiagnostics(value)`：schema 与 from/to 都要是 plain object，否则整块 `null`。
pub fn sanitize_shadow_diagnostics(value: &Value) -> Value {
    if !is_plain_object(value) {
        return Value::Null;
    }
    let source = as_map(value);
    if field(&source, "schema") != &Value::String("cuefield-shadow-v1".to_string()) {
        return Value::Null;
    }
    let from = field(&source, "from");
    let to = field(&source, "to");
    if !is_plain_object(from) || !is_plain_object(to) {
        return Value::Null;
    }
    let mut out = Map::new();
    out.insert(
        "schema".into(),
        Value::String("cuefield-shadow-v1".to_string()),
    );
    out.insert("from".into(), sanitize_shadow_side(from));
    out.insert("to".into(), sanitize_shadow_side(to));
    Value::Object(out)
}

/// `compactDiagnostics(diagnostics = {})`：三个 roundNumber + 可选 shadow。
fn compact_diagnostics(diagnostics: &Value) -> Value {
    let source = plain_map(diagnostics);
    let mut out = Map::new();
    out.insert(
        "outroCompleteness".into(),
        round_value(field(&source, "outroCompleteness")),
    );
    out.insert(
        "bIntroAggression".into(),
        round_value(field(&source, "bIntroAggression")),
    );
    out.insert(
        "styleTextureDistance".into(),
        round_value(field(&source, "styleTextureDistance")),
    );
    // `if (shadow) compact.shadow = shadow` —— shadow 为 null 时**不插这个键**。
    let shadow = sanitize_shadow_diagnostics(field(&source, "shadow"));
    if !shadow.is_null() {
        out.insert("shadow".into(), shadow);
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------
// transition 的各分区
// ---------------------------------------------------------------------------

/// `compactBridge(transition = {})`。
fn compact_bridge(transition: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    out.insert(
        "selected".into(),
        Value::Bool(field(transition, "bridgeSelected") == &Value::Bool(true)),
    );
    out.insert(
        "template".into(),
        Value::String(compact_string(field(transition, "bridgeTemplate"), 32)),
    );
    // `[4, 8, 16].includes(Number(v)) ? Number(v) : null`
    let bars_raw = js_number(field(transition, "bridgeBars"));
    out.insert(
        "bars".into(),
        if [4.0, 8.0, 16.0].contains(&bars_raw) {
            crate::js::num(bars_raw)
        } else {
            Value::Null
        },
    );
    out.insert(
        "climaxType".into(),
        Value::String(compact_string(field(transition, "bridgeClimaxType"), 16)),
    );
    out.insert(
        "climaxTime".into(),
        round_value(field(transition, "bridgeClimaxTime")),
    );
    out.insert(
        "climaxConfidence".into(),
        round_value(field(transition, "bridgeClimaxConfidence")),
    );
    out.insert(
        "lyricLinkScore".into(),
        round_value(field(transition, "lyricLinkScore")),
    );
    out.insert(
        "lyricLinkReasons".into(),
        // `compactList(…, 4)` —— **截断但不去重**。去重是 `compactRejectionReasons` /
        // `compactRouteReasons` 才有的（那两个走 `Array.from(new Set(...))`）。
        // fixture 里 `["hook","hook","chorus","verse","bridge","extra"]` → `["hook","hook","chorus","verse"]`。
        compact_list(field(transition, "lyricLinkReasons"), 4),
    );
    Value::Object(out)
}

/// `compactMusical(transition = {})`。
fn compact_musical(transition: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    out.insert(
        "evidence".into(),
        Value::Bool(field(transition, "musicalEvidence") == &Value::Bool(true)),
    );
    out.insert(
        "compatibility".into(),
        round_value(field(transition, "musicalCompatibility")),
    );
    out.insert(
        "harmonicSimilarity".into(),
        round_value(field(transition, "harmonicSimilarity")),
    );
    out.insert(
        "keyCompatibility".into(),
        round_value(field(transition, "keyCompatibility")),
    );
    out.insert(
        "melodySimilarity".into(),
        round_value(field(transition, "melodySimilarity")),
    );
    out.insert(
        "risks".into(),
        compact_list(field(transition, "musicalRisks"), 3),
    );
    Value::Object(out)
}

/// `compactLocalMusical(transition = {})`：嵌套 canonical > 嵌套 interim > flat 三层回退。
///
/// `value(flatField, ...nestedFields)` = `roundNumber(firstPresent(...nested, transition[flat]))`。
/// 注意 `firstPresent` 的 `presentValue` 判否：`0` / `false` / `[]` / `NaN` 都算「不存在」，
/// 会继续往下找 —— 这是最容易搬错的一处。
fn compact_local_musical(transition: &Map<String, Value>) -> Value {
    let local = as_map(field(transition, "localMusical"));

    let value = |flat_key: &str, nested_keys: &[&str]| -> Value {
        let mut candidates: Vec<&Value> =
            nested_keys.iter().map(|key| field(&local, key)).collect();
        candidates.push(field(transition, flat_key));
        match first_present(&candidates) {
            Some(found) => round_value(found),
            None => Value::Null,
        }
    };

    let evidence_candidates = [
        field(&local, "evidence"),
        field(transition, "localMusicalEvidence"),
    ];
    let risks_candidates = [
        field(&local, "risks"),
        field(transition, "localMusicalRisks"),
    ];

    let mut out = Map::new();
    out.insert(
        "evidence".into(),
        Value::Bool(first_present(&evidence_candidates) == Some(&Value::Bool(true))),
    );
    out.insert(
        "compatibility".into(),
        value("localMusicalCompatibility", &["compatibility"]),
    );
    out.insert(
        "harmonicSimilarity".into(),
        value("localHarmonicSimilarity", &["harmonicSimilarity"]),
    );
    out.insert(
        "keyCompatibility".into(),
        value("localKeyCompatibility", &["keyCompatibility"]),
    );
    out.insert(
        "melodySimilarity".into(),
        value("localMelodySimilarity", &["melodySimilarity"]),
    );
    out.insert(
        "confidence".into(),
        value("localMusicalConfidence", &["confidence"]),
    );
    out.insert(
        "aWindowStart".into(),
        value("localAWindowStart", &["aWindowStart"]),
    );
    out.insert(
        "bWindowStart".into(),
        value("localBWindowStart", &["bWindowStart"]),
    );
    out.insert(
        "aDistance".into(),
        value("localAWindowDistance", &["aDistance", "aWindowDistance"]),
    );
    out.insert(
        "bDistance".into(),
        value("localBWindowDistance", &["bDistance", "bWindowDistance"]),
    );
    // `compactList(risks, 3)`：risks 本身可能来自 flat 字段。
    let risks = first_present(&risks_candidates)
        .cloned()
        .unwrap_or(Value::Null);
    out.insert("risks".into(), compact_list(&risks, 3));
    Value::Object(out)
}

/// `compactStructure(structure = {})`。
fn compact_structure(structure: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    // `transition.structureSource || transition.source`：falsy 就退到第二个。
    let source_text = {
        let primary = field(structure, "structureSource");
        if js_truthy(primary) {
            compact_string(primary, 24)
        } else {
            compact_string(field(structure, "source"), 24)
        }
    };
    out.insert("source".into(), Value::String(source_text));
    // `structureConfidence == null ? confidence : structureConfidence`：
    // `== null` 同时命中 null 与 undefined，**0 不命中**。
    let confidence = match field(structure, "structureConfidence") {
        Value::Null => field(structure, "confidence"),
        other => other,
    };
    out.insert("confidence".into(), round_value(confidence));
    out.insert(
        "protectedUntil".into(),
        round_value(field(structure, "protectedUntil")),
    );
    out.insert(
        "exitType".into(),
        Value::String(compact_string(field(structure, "exitType"), 32)),
    );
    out.insert(
        "exitConfidence".into(),
        round_value(field(structure, "exitConfidence")),
    );
    out.insert(
        "entryType".into(),
        Value::String(compact_string(field(structure, "entryType"), 32)),
    );
    out.insert(
        "entryConfidence".into(),
        round_value(field(structure, "entryConfidence")),
    );
    out.insert(
        "exitCandidateCount".into(),
        candidate_count(field(structure, "exitCandidateCount")),
    );
    out.insert(
        "entryCandidateCount".into(),
        candidate_count(field(structure, "entryCandidateCount")),
    );
    Value::Object(out)
}

/// `compactWindow(window = {})`。
fn compact_window(window: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    out.insert(
        "firstHookStart".into(),
        round_value(field(window, "firstHookStart")),
    );
    out.insert(
        "firstHookEnd".into(),
        round_value(field(window, "firstHookEnd")),
    );
    out.insert(
        "hookConfidence".into(),
        round_value(field(window, "hookConfidence")),
    );

    // `window.hookEvidence && window.hookEvidence.repeatedLineCount`：
    // hookEvidence 为 falsy 时整串是 falsy → normalize* 收到 falsy。
    let evidence = field(window, "hookEvidence");
    let evidence_map = if js_truthy(evidence) {
        as_map(evidence)
    } else {
        Map::new()
    };
    let mut hook_evidence = Map::new();
    hook_evidence.insert(
        "repeatedLineCount".into(),
        normalize_hook_count(field(&evidence_map, "repeatedLineCount")),
    );
    hook_evidence.insert(
        "repeatedBlockCount".into(),
        normalize_hook_count(field(&evidence_map, "repeatedBlockCount")),
    );
    hook_evidence.insert(
        "energyLift".into(),
        round_value(field(&evidence_map, "energyLift")),
    );
    hook_evidence.insert(
        "sustainedEnergy".into(),
        normalize_sustained_energy(field(&evidence_map, "sustainedEnergy")),
    );
    out.insert("hookEvidence".into(), Value::Object(hook_evidence));

    for key in [
        "exitRatio",
        "effectiveSourceEnd",
        "mixStart",
        "handoffAt",
        "landingAt",
        "audibleOverlap",
        "preRollDuration",
        "energyContinuity",
        "grooveContinuity",
        "tempoCompatibility",
    ] {
        out.insert(key.into(), round_value(field(window, key)));
    }

    // `window.rejectionReasons != null ? … : window.windowRejectionReasons`
    // —— `!= null` 只排除 null/undefined，**0 / '' / false 都会走第一支**。
    let rejection = match field(window, "rejectionReasons") {
        Value::Null => field(window, "windowRejectionReasons"),
        other => other,
    };
    out.insert(
        "rejectionReasons".into(),
        compact_unique_list(rejection, 8, 96),
    );
    Value::Object(out)
}

/// `compactTransition(transition = {})`：切歌过渡记录的完整紧凑化。
///
/// 键序与 JS 逐字一致（`serde_json` 开了 `preserve_order`）—— fixture 的 `expect`
/// 是 `JSON.stringify` 的产物，键序漂了回放会红。
///
/// 与 [`compact_pair`] 一样，**拒绝 `null`**（JS 会抛 TypeError），见那边的说明。
pub fn compact_transition(transition: &Value) -> Result<Value, String> {
    if transition.is_null() {
        return Err(NULL_ARGUMENT.to_string());
    }
    // 非对象的标量（字符串 / 数字 / 数组）在 JS 里读属性得 undefined，不抛错。
    let source = as_map(transition);

    let mut out = Map::new();
    out.insert(
        "recipe".into(),
        Value::String(compact_string(field(&source, "recipe"), 80)),
    );
    out.insert(
        "transitionRecipe".into(),
        Value::String(compact_string(field(&source, "transitionRecipe"), 80)),
    );
    out.insert(
        "executionMode".into(),
        Value::String(compact_string(field(&source, "executionMode"), 80)),
    );
    out.insert(
        "tier".into(),
        Value::String(compact_string(field(&source, "tier"), 60)),
    );
    out.insert("score".into(), round_value(field(&source, "score")));
    out.insert("evalScore".into(), round_value(field(&source, "evalScore")));
    out.insert("exitTime".into(), round_value(field(&source, "exitTime")));
    out.insert("entryTime".into(), round_value(field(&source, "entryTime")));
    out.insert(
        "overlapClass".into(),
        Value::String(compact_string(field(&source, "overlapClass"), 24)),
    );
    out.insert(
        "overlapDuration".into(),
        round_value(field(&source, "overlapDuration")),
    );
    out.insert(
        "entrySource".into(),
        Value::String(compact_string(field(&source, "entrySource"), 24)),
    );
    out.insert(
        "entryConfidence".into(),
        round_value(field(&source, "entryConfidence")),
    );
    out.insert("bpmA".into(), round_value(field(&source, "bpmA")));
    out.insert("bpmB".into(), round_value(field(&source, "bpmB")));
    out.insert(
        "relativeTempoDelta".into(),
        round_value(field(&source, "relativeTempoDelta")),
    );
    out.insert(
        "beatGridTrusted".into(),
        Value::Bool(field(&source, "beatGridTrusted") == &Value::Bool(true)),
    );
    out.insert(
        "impactEligible".into(),
        Value::Bool(field(&source, "impactEligible") == &Value::Bool(true)),
    );
    out.insert(
        "teaserUsed".into(),
        Value::Bool(field(&source, "teaserUsed") == &Value::Bool(true)),
    );
    out.insert(
        "fakeOutMs".into(),
        compact_fake_out_ms(field(&source, "fakeOutMs")),
    );
    out.insert(
        "impactFallbackRecipe".into(),
        Value::String(compact_string(field(&source, "impactFallbackRecipe"), 80)),
    );
    out.insert(
        "runtimeDowngrade".into(),
        Value::String(compact_string(field(&source, "runtimeDowngrade"), 40)),
    );
    // `['sequential', 'smart'].includes(transition.setMode) ? … : ''`
    out.insert(
        "setMode".into(),
        match field(&source, "setMode").as_str() {
            Some(mode @ ("sequential" | "smart")) => Value::String(mode.to_string()),
            _ => Value::String(String::new()),
        },
    );
    out.insert(
        "minimumListenUntil".into(),
        round_value(field(&source, "minimumListenUntil")),
    );
    out.insert("musical".into(), compact_musical(&source));
    out.insert("localMusical".into(), compact_local_musical(&source));
    out.insert("bridge".into(), compact_bridge(&source));
    out.insert(
        "route".into(),
        Value::String(compact_string(field(&source, "route"), 40)),
    );
    out.insert(
        "compatibilityClass".into(),
        Value::String(compact_string(field(&source, "compatibilityClass"), 40)),
    );
    out.insert(
        "contrastDirection".into(),
        Value::String(compact_string(field(&source, "contrastDirection"), 40)),
    );
    out.insert(
        "preferredExitRange".into(),
        compact_preferred_exit_range(field(&source, "preferredExitRange")),
    );
    out.insert(
        "routeReasons".into(),
        compact_unique_list(field(&source, "routeReasons"), 4, 96),
    );
    out.insert(
        "routeFallbackUsed".into(),
        Value::Bool(field(&source, "routeFallbackUsed") == &Value::Bool(true)),
    );
    out.insert(
        "terminalRescueClass".into(),
        compact_terminal_rescue_class(field(&source, "terminalRescueClass")),
    );
    out.insert(
        "terminalRescueReason".into(),
        Value::String(compact_string(field(&source, "terminalRescueReason"), 40)),
    );
    out.insert(
        "diagnostics".into(),
        compact_diagnostics(field(&source, "diagnostics")),
    );
    // `transition.structure || transition`：falsy（含 0 / '' / null）就退到自身。
    let structure_source = match field(&source, "structure") {
        value if js_truthy(value) => as_map(value),
        _ => source.clone(),
    };
    out.insert("structure".into(), compact_structure(&structure_source));
    out.insert("risks".into(), compact_list(field(&source, "risks"), 8));
    // `transition.window || transition`
    let window_source = match field(&source, "window") {
        value if js_truthy(value) => as_map(value),
        _ => source.clone(),
    };
    out.insert("window".into(), compact_window(&window_source));
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// 记录构造
// ---------------------------------------------------------------------------

/// `normalizeRating(value)`：只有 1 / 2 / 3 合法，其余抛 `RATING_MUST_BE_1_2_OR_3`。
///
/// 注意 JS 先 `Number(value)` 再比 —— 所以字符串 `'1'` 合法、`' 3 '` 也合法。
pub fn normalize_rating(value: &Value) -> Result<i64, String> {
    let rating = js_number(value);
    if rating != 1.0 && rating != 2.0 && rating != 3.0 {
        return Err("RATING_MUST_BE_1_2_OR_3".to_string());
    }
    Ok(rating as i64)
}

/// `buildCuefieldFeedbackRecord(input, now)` 的 `createdAt`：`now.toISOString()`。
///
/// 时间戳由调用方给（JS 侧是 `new Date()`），这里只做 ISO 8601 的格式化 ——
/// 毫秒固定 3 位、`Z` 结尾，与 `Date.prototype.toISOString` 一致。
pub fn iso_timestamp(millis: i64) -> String {
    // Howard Hinnant 的 civil_from_days：把 Unix 天数换成公历年月日，不引 chrono。
    let days = millis.div_euclid(86_400_000);
    let ms_of_day = millis.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    let hour = ms_of_day / 3_600_000;
    let minute = (ms_of_day % 3_600_000) / 60_000;
    let second = (ms_of_day % 60_000) / 1000;
    let milli = ms_of_day % 1000;
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

/// `buildCuefieldFeedbackRecord(input = {}, now)`。
///
/// `created_at_millis` 是 `now.getTime()`；调用方负责取当前时间（这样回放可钉住）。
pub fn build_feedback_record(input: &Value, created_at_millis: i64) -> Result<Value, String> {
    let source = as_map(input);
    let rating = normalize_rating(field(&source, "rating"))?;

    // 缺键 / `undefined` 走默认参数（等价 `{}`）；**显式 `null` 要抛**。
    // `Value` 层面分不开 undefined 与 null，所以按「键是否存在」判。
    let pair = match source.get("pair") {
        None => Value::Object(Map::new()),
        Some(value) => value.clone(),
    };
    let transition = match source.get("transition") {
        None => Value::Object(Map::new()),
        Some(value) => value.clone(),
    };

    let mut out = Map::new();
    out.insert("schema".into(), Value::String(FEEDBACK_SCHEMA.to_string()));
    out.insert("version".into(), compact_version(field(&source, "version")));
    out.insert(
        "createdAt".into(),
        Value::String(iso_timestamp(created_at_millis)),
    );
    out.insert("rating".into(), Value::from(rating));
    out.insert(
        "note".into(),
        Value::String(compact_string(field(&source, "note"), 240)),
    );
    out.insert("pair".into(), compact_pair(&pair)?);
    out.insert("transition".into(), compact_transition(&transition)?);
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// 统计聚合
// ---------------------------------------------------------------------------

/// 桶的累加器：`{ key, total, passed, failed, pending }`。
#[derive(Clone)]
struct Bucket {
    key: String,
    total: i64,
    passed: i64,
    failed: i64,
    pending: i64,
}

/// `emptyBucket(key)`。
fn empty_bucket(key: &str) -> Bucket {
    Bucket {
        key: key.to_string(),
        total: 0,
        passed: 0,
        failed: 0,
        pending: 0,
    }
}

/// `addToBucket(map, key, rating)`：`key || 'unknown'` 紧凑化后再建桶。
///
/// `compactString(key || 'unknown', 120) || 'unknown'`：key 是 falsy（含 `0` / `''`）
/// 或紧凑化后为空，都归到 `unknown`。
fn bucket_key(key: &Value) -> String {
    let candidate = if js_truthy(key) {
        key.clone()
    } else {
        Value::String("unknown".to_string())
    };
    let text = compact_string(&candidate, 120);
    if text.is_empty() {
        "unknown".to_string()
    } else {
        text
    }
}

/// 往桶里记一条。`Map` 用 `Vec` 模拟以保住插入序（JS 的 `Map` 保插入序，
/// 而 `finalizeBuckets` 的排序是稳定的 —— 插入序是排序的最后一层 tiebreak）。
fn add_to_bucket(buckets: &mut Vec<Bucket>, key: &Value, rating: i64) {
    let key = bucket_key(key);
    let index = match buckets.iter().position(|bucket| bucket.key == key) {
        Some(index) => index,
        None => {
            buckets.push(empty_bucket(&key));
            buckets.len() - 1
        }
    };
    let bucket = &mut buckets[index];
    bucket.total += 1;
    match rating {
        1 => bucket.passed += 1,
        2 => bucket.failed += 1,
        3 => bucket.pending += 1,
        _ => {}
    }
}

/// `finalizeBuckets(map)`：补 `passRate` 后按 `total↓, failed↓, key(localeCompare)↑` 排序。
///
/// 排序是稳定的（Rust 的 `sort_by` 与 V8 的 `Array.prototype.sort` 都是稳定排序），
/// 所以 collation 等价的键保持插入序。
fn finalize_buckets(buckets: Vec<Bucket>) -> Value {
    let mut items: Vec<(Bucket, f64)> = buckets
        .into_iter()
        .map(|bucket| {
            let pass_rate = round_number(&crate::js::num(if bucket.total > 0 {
                bucket.passed as f64 / bucket.total as f64
            } else {
                0.0
            }))
            .unwrap_or(0.0);
            (bucket, pass_rate)
        })
        .collect();
    items.sort_by(|left, right| {
        right
            .0
            .total
            .cmp(&left.0.total)
            .then_with(|| right.0.failed.cmp(&left.0.failed))
            .then_with(|| locale_compare(&left.0.key, &right.0.key))
    });
    Value::Array(
        items
            .into_iter()
            .map(|(bucket, pass_rate)| {
                let mut out = Map::new();
                out.insert("key".into(), Value::String(bucket.key));
                out.insert("total".into(), Value::from(bucket.total));
                out.insert("passed".into(), Value::from(bucket.passed));
                out.insert("failed".into(), Value::from(bucket.failed));
                out.insert("pending".into(), Value::from(bucket.pending));
                out.insert("passRate".into(), crate::js::num(pass_rate));
                Value::Object(out)
            })
            .collect(),
    )
}

/// `feedbackCohort(record)`：`auditionCohort@buildSha`，不合法就 `legacy-unversioned`。
pub fn feedback_cohort(record: &Value) -> String {
    let source = as_map(record);
    if field(&source, "schema") != &Value::String(FEEDBACK_SCHEMA.to_string()) {
        return "legacy-unversioned".to_string();
    }
    let version = field(&source, "version");
    if !is_plain_object(version) {
        return "legacy-unversioned".to_string();
    }
    let version_map = as_map(version);
    // `typeof version.buildSha !== 'string' || !version.buildSha.trim()`
    match field(&version_map, "buildSha") {
        Value::String(text) if !js_trim(text).is_empty() => {}
        _ => return "legacy-unversioned".to_string(),
    }
    match field(&version_map, "auditionCohort") {
        Value::String(text) if !js_trim(text).is_empty() => {}
        _ => return "legacy-unversioned".to_string(),
    }
    let compacted = compact_version(version);
    let compacted_map = as_map(&compacted);
    let build_sha = field(&compacted_map, "buildSha").as_str().unwrap_or("");
    let cohort = field(&compacted_map, "auditionCohort")
        .as_str()
        .unwrap_or("");
    if !is_version_identifier(build_sha) || !is_version_identifier(cohort) {
        return "legacy-unversioned".to_string();
    }
    format!("{cohort}@{build_sha}")
}

/// 一条 `failedSamples` 的原始形态（排序前）。
struct FailedSample {
    created_at: String,
    rating: i64,
    note: String,
    pair: Value,
    transition: Value,
}

/// `readCuefieldFeedbackStats` 的纯计算部分：喂**已解析的记录列表**。
///
/// IO（读文件、按行切、`JSON.parse`）留给调用方 —— 这样回放测试不用真文件，
/// 宿主也能自己决定读哪份。JS 里 `safeParseJsonLine` 失败给 `null`、`.filter(Boolean)`
/// 丢掉，与「调用方只喂解析成功的对象」等价。
pub fn feedback_stats_from_records(records: &[Value]) -> Result<Value, String> {
    let mut by_cohort: Vec<Bucket> = Vec::new();
    let mut by_recipe: Vec<Bucket> = Vec::new();
    let mut by_tier: Vec<Bucket> = Vec::new();
    let mut by_overlap_class: Vec<Bucket> = Vec::new();
    let mut by_risk: Vec<Bucket> = Vec::new();
    let mut by_pair: Vec<Bucket> = Vec::new();
    let mut rating_counts = [0i64; 3];
    let mut failed_samples: Vec<FailedSample> = Vec::new();

    for record in records {
        let source = as_map(record);
        // `const rating = Number(record.rating); if (rating !== 1 && …) return;`
        let rating = js_number(field(&source, "rating"));
        if rating != 1.0 && rating != 2.0 && rating != 3.0 {
            continue;
        }
        let rating = rating as i64;

        // `const pair = record.pair || {}` / `const transition = record.transition || {}` ——
        // 这里的 `||` 是**真值**兜底（null / 0 / '' / false 都换成 `{}`），所以统计路径
        // 永远不会碰到 `compactPair` / `compactTransition` 的 null 抛错分支。
        let pair = field(&source, "pair");
        let pair = if js_truthy(pair) {
            pair
        } else {
            &Value::Object(Map::new())
        };
        let transition = field(&source, "transition");
        let transition = if js_truthy(transition) {
            transition
        } else {
            &Value::Object(Map::new())
        };
        let transition_map = as_map(transition);
        let pair_map = as_map(pair);

        // `transition.transitionRecipe || transition.recipe || transition.executionMode || 'unknown'`
        let recipe = {
            let candidates = [
                field(&transition_map, "transitionRecipe"),
                field(&transition_map, "recipe"),
                field(&transition_map, "executionMode"),
            ];
            match candidates.iter().copied().find(|value| js_truthy(value)) {
                Some(found) => found.clone(),
                None => Value::String("unknown".to_string()),
            }
        };
        let tier = {
            let value = field(&transition_map, "tier");
            if js_truthy(value) {
                value.clone()
            } else {
                Value::String("unknown".to_string())
            }
        };
        let overlap_class = {
            let value = field(&transition_map, "overlapClass");
            if js_truthy(value) {
                value.clone()
            } else {
                Value::String("unknown".to_string())
            }
        };
        // `[pair.fromTitle || pair.fromKey || 'A', pair.toTitle || pair.toKey || 'B'].join(' -> ')`
        let side = |title_key: &str, key_key: &str, fallback: &str| -> Value {
            let candidates = [field(&pair_map, title_key), field(&pair_map, key_key)];
            match candidates.iter().copied().find(|value| js_truthy(value)) {
                Some(found) => found.clone(),
                None => Value::String(fallback.to_string()),
            }
        };
        let pair_key = Value::String(format!(
            "{} -> {}",
            js_string(&side("fromTitle", "fromKey", "A")),
            js_string(&side("toTitle", "toKey", "B"))
        ));

        rating_counts[(rating - 1) as usize] += 1;
        add_to_bucket(
            &mut by_cohort,
            &Value::String(feedback_cohort(record)),
            rating,
        );
        add_to_bucket(&mut by_recipe, &recipe, rating);
        add_to_bucket(&mut by_tier, &tier, rating);
        add_to_bucket(&mut by_overlap_class, &overlap_class, rating);
        add_to_bucket(&mut by_pair, &pair_key, rating);

        // `(Array.isArray(risks) && risks.length ? risks : ['none']).forEach(...)`
        let risks = field(&transition_map, "risks");
        match risks.as_array() {
            Some(items) if !items.is_empty() => {
                for risk in items {
                    add_to_bucket(&mut by_risk, risk, rating);
                }
            }
            _ => add_to_bucket(&mut by_risk, &Value::String("none".to_string()), rating),
        }

        if rating != 1 {
            // 上面已把 pair / transition 兜成对象，`?` 不会真的触发。
            failed_samples.push(FailedSample {
                created_at: compact_string(field(&source, "createdAt"), 40),
                rating,
                note: compact_string(field(&source, "note"), 180),
                pair: compact_pair(pair)?,
                transition: compact_transition(transition)?,
            });
        }
    }

    let total = rating_counts[0] + rating_counts[1] + rating_counts[2];
    let pass_rate = round_number(&crate::js::num(if total > 0 {
        rating_counts[0] as f64 / total as f64
    } else {
        0.0
    }))
    .unwrap_or(0.0);

    // `failedSamples.sort((a, b) => a.rating - b.rating || String(b.createdAt).localeCompare(String(a.createdAt)))`
    failed_samples.sort_by(|left, right| {
        left.rating
            .cmp(&right.rating)
            .then_with(|| locale_compare(&right.created_at, &left.created_at))
    });
    failed_samples.truncate(20);

    let failed_samples_value: Vec<Value> = failed_samples
        .into_iter()
        .map(|sample| {
            let mut out = Map::new();
            out.insert("createdAt".into(), Value::String(sample.created_at));
            out.insert("rating".into(), Value::from(sample.rating));
            out.insert("note".into(), Value::String(sample.note));
            out.insert("pair".into(), sample.pair);
            out.insert("transition".into(), sample.transition);
            Value::Object(out)
        })
        .collect();

    // `byPair: finalizeBuckets(byPair).slice(0, 20)`
    let by_pair_value = {
        let mut value = finalize_buckets(by_pair);
        if let Value::Array(items) = &mut value {
            items.truncate(20);
        }
        value
    };

    let mut out = Map::new();
    out.insert("total".into(), Value::from(total));
    out.insert("allVersions".into(), Value::Bool(true));
    let mut counts = Map::new();
    counts.insert("1".into(), Value::from(rating_counts[0]));
    counts.insert("2".into(), Value::from(rating_counts[1]));
    counts.insert("3".into(), Value::from(rating_counts[2]));
    out.insert("ratingCounts".into(), Value::Object(counts));
    out.insert("passRate".into(), crate::js::num(pass_rate));
    out.insert("byCohort".into(), finalize_buckets(by_cohort));
    out.insert("byRecipe".into(), finalize_buckets(by_recipe));
    out.insert("byTier".into(), finalize_buckets(by_tier));
    out.insert("byOverlapClass".into(), finalize_buckets(by_overlap_class));
    out.insert("byRisk".into(), finalize_buckets(by_risk));
    out.insert("byPair".into(), by_pair_value);
    out.insert("failedSamples".into(), Value::Array(failed_samples_value));
    Ok(Value::Object(out))
}

/// 把 JSONL 文本切成「解析成功的记录」—— `readCuefieldFeedbackStats` 的 IO 前半段。
///
/// 照 JS：`raw.split(/\r?\n/).map(trim).filter(Boolean).map(safeParseJsonLine).filter(Boolean)`。
/// 解析失败的行**静默跳过**（不报错、不计数）。
pub fn parse_feedback_lines(raw: &str) -> Vec<Value> {
    raw.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .map(js_trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(js_truthy)
        .collect()
}

/// `readCuefieldFeedbackStats(filePath)` 的完整形态：读文件 + 解析 + 聚合。
///
/// 文件不存在时按空内容处理（JS 的 `fs.existsSync(filePath) ? read : ''`）。
pub fn read_feedback_stats(file_path: &std::path::Path) -> Result<Value, String> {
    let raw = match std::fs::read_to_string(file_path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.to_string()),
    };
    feedback_stats_from_records(&parse_feedback_lines(&raw))
}

/// `appendCuefieldFeedback(filePath, input, now)` 的纯计算部分：构造记录 + 落盘串。
///
/// 返回 `(record, 要追加的文本)`。文本是 `JSON.stringify(record) + '\n'`。
pub fn append_feedback(input: &Value, created_at_millis: i64) -> Result<(Value, String), String> {
    let record = build_feedback_record(input, created_at_millis)?;
    let mut text = crate::js::js_stringify(&record);
    text.push('\n');
    Ok((record, text))
}

/// `fs.appendFileSync` 的等价：目录不存在先建（`mkdirSync(..., { recursive: true })`）。
pub fn append_feedback_to_file(
    file_path: &std::path::Path,
    input: &Value,
    created_at_millis: i64,
) -> Result<Value, String> {
    let (record, text) = append_feedback(input, created_at_millis)?;
    if let Some(parent) = file_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
    }
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file_path)
        .map_err(|error| error.to_string())?;
    file.write_all(text.as_bytes())
        .map_err(|error| error.to_string())?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::js_len;
    use serde_json::json;

    /// `js_len` 是 UTF-16 码元长度 —— `compactString` 的截断按它算，不是按字符数。
    #[test]
    fn compact_string_truncates_by_utf16_code_units() {
        // 一个 emoji 是 2 个码元：截到 1 会把代理对劈开。
        let value = json!("😀abc");
        assert_eq!(js_len("😀abc"), 5);
        let truncated = compact_string(&value, 1);
        // 劈开后是孤立代理项，Rust 里表现为替换字符；关键是长度不超过 1 个码元。
        assert!(truncated.chars().count() <= 1);
    }

    /// `iso_timestamp` 与 `Date.prototype.toISOString` 一致。
    #[test]
    fn iso_timestamp_matches_js_to_iso_string() {
        assert_eq!(iso_timestamp(0), "1970-01-01T00:00:00.000Z");
        // 2026-12-04T08:30:00.000Z
        assert_eq!(iso_timestamp(1_796_373_000_000), "2026-12-04T08:30:00.000Z");
        // 闰年 2 月 29 日
        assert_eq!(iso_timestamp(1_709_164_800_000), "2024-02-29T00:00:00.000Z");
        // 毫秒补零到 3 位
        assert_eq!(iso_timestamp(7), "1970-01-01T00:00:00.007Z");
    }

    /// `normalizeRating` 先 `Number()` 再比：字符串 '1' 与 ' 3 ' 都合法。
    #[test]
    fn normalize_rating_accepts_numeric_strings() {
        assert_eq!(normalize_rating(&json!(1)), Ok(1));
        assert_eq!(normalize_rating(&json!("1")), Ok(1));
        assert_eq!(normalize_rating(&json!(" 3 ")), Ok(3));
        assert_eq!(
            normalize_rating(&json!(4)),
            Err("RATING_MUST_BE_1_2_OR_3".to_string())
        );
        assert_eq!(
            normalize_rating(&json!(null)),
            Err("RATING_MUST_BE_1_2_OR_3".to_string())
        );
        // 1.5 不是 1/2/3 之一
        assert!(normalize_rating(&json!(1.5)).is_err());
    }

    /// 版本标识符正则：首字符必须 alphanumeric，其余允许 `.` `_` `-`。
    #[test]
    fn version_identifier_matches_the_js_regex() {
        assert!(is_version_identifier("abc"));
        assert!(is_version_identifier("a_b.c-d"));
        assert!(is_version_identifier("A1"));
        assert!(!is_version_identifier(".abc"));
        assert!(!is_version_identifier("-abc"));
        assert!(!is_version_identifier("_abc"));
        assert!(!is_version_identifier("abc!"));
        assert!(!is_version_identifier("li ve"));
        assert!(!is_version_identifier(""));
    }

    /// `feedbackCohort` 的四道门：schema / version 是对象 / 两个字段非空串 / 正则。
    #[test]
    fn feedback_cohort_falls_back_to_legacy() {
        let good = json!({
            "schema": "cuefield-feedback-v2",
            "version": { "buildSha": "abc", "auditionCohort": "live" },
        });
        assert_eq!(feedback_cohort(&good), "live@abc");

        let bad_schema = json!({
            "schema": "other",
            "version": { "buildSha": "abc", "auditionCohort": "live" },
        });
        assert_eq!(feedback_cohort(&bad_schema), "legacy-unversioned");

        let no_version = json!({ "schema": "cuefield-feedback-v2" });
        assert_eq!(feedback_cohort(&no_version), "legacy-unversioned");

        let blank = json!({
            "schema": "cuefield-feedback-v2",
            "version": { "buildSha": "  ", "auditionCohort": "live" },
        });
        assert_eq!(feedback_cohort(&blank), "legacy-unversioned");

        let illegal = json!({
            "schema": "cuefield-feedback-v2",
            "version": { "buildSha": "abc!", "auditionCohort": "live" },
        });
        assert_eq!(feedback_cohort(&illegal), "legacy-unversioned");
    }

    /// 空记录列表：total=0、passRate=0、六个桶都是空数组。
    #[test]
    fn empty_records_give_zeroed_stats() {
        let stats = feedback_stats_from_records(&[]).expect("空记录不抛错");
        assert_eq!(stats["total"], json!(0));
        assert_eq!(stats["passRate"], json!(0));
        assert_eq!(stats["allVersions"], json!(true));
        assert_eq!(stats["ratingCounts"], json!({"1": 0, "2": 0, "3": 0}));
        for key in [
            "byCohort",
            "byRecipe",
            "byTier",
            "byOverlapClass",
            "byRisk",
            "byPair",
            "failedSamples",
        ] {
            assert_eq!(stats[key], json!([]), "{key} 应为空数组");
        }
    }

    /// 坏行静默跳过：**只有 JSON 解析失败的行**被丢掉。
    ///
    /// JS 是 `.map(safeParseJsonLine).filter(Boolean)` —— `filter(Boolean)` 只滤 falsy，
    /// 而 `1` / `"x"` / `[1,2]` / `true` 都是真值，**会进 records**（后续在 rating 判定
    /// 那一关才被 `Number(record.rating) !== 1/2/3` 跳过）。
    #[test]
    fn parse_feedback_lines_only_drops_unparsable_lines() {
        let raw = "{\"rating\":1}\n\n   \n{bad\nnull\n1\n\"x\"\n[1,2]\ntrue\n{\"rating\":2}\r\n";
        let records = parse_feedback_lines(raw);
        assert_eq!(records.len(), 6);
        assert_eq!(records[0]["rating"], json!(1));
        assert_eq!(records[5]["rating"], json!(2));
        // 中间四个是非对象值，原样保留。
        assert_eq!(records[1], json!(1));
        assert_eq!(records[2], json!("x"));
        assert_eq!(records[3], json!([1, 2]));
        assert_eq!(records[4], json!(true));
    }

    /// 这些非对象记录不会污染统计：`Number(record.rating)` 对它们都拿不到 1/2/3。
    #[test]
    fn non_object_records_never_reach_the_buckets() {
        let records = parse_feedback_lines("1\n\"x\"\n[1,2]\ntrue\nnull");
        let stats = feedback_stats_from_records(&records).expect("不抛错");
        assert_eq!(stats["total"], json!(0));
    }
}
