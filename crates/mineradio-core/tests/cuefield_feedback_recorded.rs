//! `cuefield/feedback-log.js` 的回放：270 条 fixture 钉住记录构造、统计聚合与落盘格式。
//!
//! fixture 由 `scripts/record-cuefield-feedback.js` 产出 —— 它**直接 require**
//! `cuefield/feedback-log.js`（那个模块顶层只有 `require('fs')` / `require('path')`
//! 和一个正则常量，没有任何副作用，所以不需要像 `server.js` 那样切片）。
//! `expect` 全部由 JS 自己算出，绝不手抄复述逻辑。
//!
//! ## 三份 fixture
//!
//! | 文件 | 钉什么 |
//! |---|---|
//! | `cuefield-feedback-record-cases.jsonl` | `buildCuefieldFeedbackRecord`（含抛错） |
//! | `cuefield-feedback-stats-cases.jsonl` | `readCuefieldFeedbackStats`（聚合与排序） |
//! | `cuefield-feedback-append-cases.jsonl` | `appendCuefieldFeedback`（落盘文本） |

use mineradio_core::cuefield_feedback::{
    append_feedback, build_feedback_record, feedback_stats_from_records, parse_feedback_lines,
};
use serde_json::Value;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 这组 fixture 的桶序（以及中文歌名的并列顺序）按 zh-CN 的 ICU collation 录制。
///
/// 生产行为跟随宿主 locale（JS 的 `localeCompare` 不带参数也是这么做的），
/// 所以非 zh-CN 宿主上不能拿录制机的顺序当产品契约。
fn host_locale_is_zh_cn() -> bool {
    let locale = mineradio_core::js::host_locale();
    locale.eq_ignore_ascii_case("zh-CN") || locale.eq_ignore_ascii_case("zh")
}

/// 把统计里的各个桶数组按 key 的字节序重排，用于在非 zh-CN 宿主上做与 locale 无关的比对。
///
/// 统计里的 `byCohort` / `byRecipe` / `byTier` / `byOverlapClass` / `byRisk` / `byPair`
/// 都是「含 key 的对象数组」，生产按 `localeCompare` 排序；这里只在比对前规范化顺序。
fn canonicalize_bucket_order(value: &mut Value) {
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    for bucket in fields.values_mut() {
        let Some(items) = bucket.as_array_mut() else {
            continue;
        };
        let all_have_key = !items.is_empty()
            && items
                .iter()
                .all(|item| item.is_object() && item["key"].is_string());
        if !all_have_key {
            continue;
        }
        items.sort_by(|left, right| {
            let key = |item: &Value| item["key"].as_str().unwrap_or_default().to_string();
            key(left).cmp(&key(right))
        });
    }
}

/// `now.toISOString()` → 毫秒。fixture 里的 `now` 是 ISO 串，回放要转回毫秒。
///
/// 不用 `chrono`：格式固定（`YYYY-MM-DDTHH:MM:SS.mmmZ`），手解析够用且零依赖。
fn iso_to_millis(text: &str) -> i64 {
    let body = text.strip_suffix('Z').expect("ISO 串以 Z 结尾");
    let (date, time) = body.split_once('T').expect("ISO 串含 T");
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next().unwrap().parse().unwrap();
    let month: i64 = date_parts.next().unwrap().parse().unwrap();
    let day: i64 = date_parts.next().unwrap().parse().unwrap();
    let (clock, millis) = time.split_once('.').unwrap_or((time, "0"));
    let mut clock_parts = clock.split(':');
    let hour: i64 = clock_parts.next().unwrap().parse().unwrap();
    let minute: i64 = clock_parts.next().unwrap().parse().unwrap();
    let second: i64 = clock_parts.next().unwrap().parse().unwrap();
    let millis: i64 = millis.parse().unwrap();

    // days_from_civil（Howard Hinnant）：公历年月日 → Unix 天数。
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1000 + millis
}

/// JSON 没有 `undefined` 也没有 `NaN`：`JSON.stringify([undefined, 1])` 与
/// `JSON.stringify([NaN, 1])` **都**写成 `[null, 1]`，而 `Number(null)` 是 0（有限）、
/// `Number(undefined)` / `Number(NaN)` 都是 NaN（`every(isFinite)` 为假 → 整体给 `[]`）。
/// 录制器用 `nonFinitePaths` 标出这类位置，回放把它们还原成 NaN。
///
/// 还原载体是字符串 `"NaN"`：`serde_json` 表达不了 NaN（`json!(f64::NAN)` 会直接变成
/// `Null`、`Number::from_f64(NAN)` 给 `None`），而 `js_number("NaN")` 正确得到 NaN。
/// 路径形如 `input.transition.preferredExitRange.0`（`input.` 前缀之后才是数据本体）。
fn restore_non_finite(input: &Value, paths: &[Value]) -> Value {
    let mut out = input.clone();
    for path in paths {
        let Some(text) = path.as_str() else { continue };
        let segments: Vec<&str> = text.split('.').collect();
        // 跳过 `input.` 前缀。
        if segments.first() != Some(&"input") {
            continue;
        }
        let rest = &segments[1..];
        let mut cursor = &mut out;
        for (index, segment) in rest.iter().enumerate() {
            let is_last = index + 1 == rest.len();
            if is_last {
                // 数组下标或对象键。
                match cursor {
                    Value::Array(items) => {
                        if let Ok(position) = segment.parse::<usize>() {
                            if position < items.len() {
                                items[position] = serde_json::json!("NaN");
                            }
                        }
                    }
                    Value::Object(map) if map.contains_key(*segment) => {
                        map.insert((*segment).to_string(), serde_json::json!("NaN"));
                    }
                    _ => {}
                }
            } else {
                match cursor {
                    Value::Array(items) => {
                        let Ok(position) = segment.parse::<usize>() else {
                            break;
                        };
                        let Some(next) = items.get_mut(position) else {
                            break;
                        };
                        cursor = next;
                    }
                    Value::Object(map) => {
                        let Some(next) = map.get_mut(*segment) else {
                            break;
                        };
                        cursor = next;
                    }
                    _ => break,
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 1. buildCuefieldFeedbackRecord
// ---------------------------------------------------------------------------

#[test]
fn build_feedback_record_matches_every_recorded_case() {
    let cases = load(include_str!(
        "fixtures/cuefield-feedback-record-cases.jsonl"
    ));
    assert!(cases.len() >= 180, "样本太少：{}", cases.len());

    let mut thrown = 0;
    let mut null_argument = 0;
    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        // 含 `undefined` 的输入：把 JSON 往返丢掉的 undefined 还原成 NaN。
        let restored;
        let input = match case.get("nonFinitePaths").and_then(Value::as_array) {
            Some(paths) => {
                restored = restore_non_finite(&case["input"], paths);
                &restored
            }
            None => &case["input"],
        };
        let millis = iso_to_millis(case["now"].as_str().expect("now 是 ISO 串"));
        let expected = &case["result"];

        let actual = build_feedback_record(input, millis);
        if expected["ok"] == Value::Bool(true) {
            let value = actual.unwrap_or_else(|error| panic!("{name} 不该抛错：{error}"));
            assert_eq!(&value, &expected["value"], "{name}");
        } else {
            thrown += 1;
            let error = actual.expect_err(&format!("{name} 应该抛错"));
            let expected_message = expected["error"]["message"].as_str().expect("错误消息");
            if expected_message.starts_with("Cannot read properties of null") {
                // JS 抛的是 V8 的 TypeError，文本随 V8 版本变（早期是
                // `Cannot read property '…' of null`）。Rust 侧统一给稳定码，
                // 行为（**拒绝 null**）一致，只有消息不同 —— 见 `NULL_ARGUMENT` 的文档。
                null_argument += 1;
                assert_eq!(error, "CUEFIELD_NULL_ARGUMENT", "{name} 的稳定错误码");
            } else {
                assert_eq!(
                    Value::String(error),
                    expected["error"]["message"],
                    "{name} 的错误消息"
                );
            }
        }
    }
    // 抛错分支必须真被覆盖到，否则 rating 判定等于没测。
    assert!(thrown >= 15, "抛错样本太少：{thrown}");
    assert!(null_argument >= 2, "null 抛错样本太少：{null_argument}");
}

/// 键序是契约：`serde_json` 开了 `preserve_order`，前端按顺序读。
/// `Value` 的 `==` 不比较键序，所以单独钉一次。
#[test]
fn feedback_record_keeps_the_js_key_order() {
    let record = build_feedback_record(&serde_json::json!({"rating": 1}), 0).expect("rating 合法");
    let keys: Vec<&str> = record
        .as_object()
        .expect("记录是对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "schema",
            "version",
            "createdAt",
            "rating",
            "note",
            "pair",
            "transition"
        ]
    );

    let version_keys: Vec<&str> = record["version"]
        .as_object()
        .expect("version 是对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        version_keys,
        [
            "buildSha",
            "plannerVersion",
            "runtimeVersion",
            "capabilityLevel",
            "stemAnalyzer",
            "stemModelVersion",
            "auditionCohort",
            "variantId",
        ]
    );
}

/// `compactVersion` 的 `|| '兜底'`：紧凑化后为空串才用兜底，`stemAnalyzer` 那三个没有兜底。
#[test]
fn version_defaults_only_kick_in_for_empty_strings() {
    let record = build_feedback_record(
        &serde_json::json!({
            "rating": 1,
            "version": {
                "buildSha": "   ",
                "plannerVersion": "custom",
                "stemAnalyzer": "   ",
            },
        }),
        0,
    )
    .expect("rating 合法");
    assert_eq!(record["version"]["buildSha"], "dev");
    assert_eq!(record["version"]["plannerVersion"], "custom");
    // 没有兜底：留空串。
    assert_eq!(record["version"]["stemAnalyzer"], "");
    assert_eq!(record["version"]["auditionCohort"], "live");
    assert_eq!(record["version"]["variantId"], "current");
}

// ---------------------------------------------------------------------------
// 2. readCuefieldFeedbackStats
// ---------------------------------------------------------------------------

#[test]
fn feedback_stats_match_every_recorded_case() {
    let cases = load(include_str!("fixtures/cuefield-feedback-stats-cases.jsonl"));
    assert!(cases.len() >= 55, "样本太少：{}", cases.len());
    let zh_host = host_locale_is_zh_cn();

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let raw = case["raw"].as_str().expect("raw 是字符串");
        let expected = &case["result"];
        assert_eq!(expected["ok"], Value::Bool(true), "{name} 录制时不该抛错");

        // 走与宿主相同的路径：切行 → 解析 → 聚合。
        let records = parse_feedback_lines(raw);
        let mut actual = feedback_stats_from_records(&records)
            .unwrap_or_else(|error| panic!("{name} 不该抛错：{error}"));
        let mut expected_value = expected["value"].clone();
        if !zh_host {
            // 桶按 localeCompare 排序：录制机是 zh-CN，这里与录制顺序无关地比内容。
            canonicalize_bucket_order(&mut actual);
            canonicalize_bucket_order(&mut expected_value);
        }
        assert_eq!(&actual, &expected_value, "{name}");
    }
}

/// 统计应答的键序同样钉住。
#[test]
fn feedback_stats_keeps_the_js_key_order() {
    let stats = feedback_stats_from_records(&[]).expect("空记录不抛错");
    let keys: Vec<&str> = stats
        .as_object()
        .expect("统计是对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "total",
            "allVersions",
            "ratingCounts",
            "passRate",
            "byCohort",
            "byRecipe",
            "byTier",
            "byOverlapClass",
            "byRisk",
            "byPair",
            "failedSamples",
        ]
    );
}

/// 桶的键序：`{ key, total, passed, failed, pending, passRate }`。
#[test]
fn bucket_keeps_the_js_key_order() {
    let records = parse_feedback_lines(
        r#"{"schema":"cuefield-feedback-v2","version":{"buildSha":"abc","auditionCohort":"live"},"rating":1,"transition":{"tier":"gold"}}"#,
    );
    let stats = feedback_stats_from_records(&records).expect("不抛错");
    let bucket = &stats["byTier"][0];
    let keys: Vec<&str> = bucket
        .as_object()
        .expect("桶是对象")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        ["key", "total", "passed", "failed", "pending", "passRate"]
    );
}

/// **最关键的一条**：`finalizeBuckets` 的第三级 tiebreak 是 `localeCompare`。
///
/// 把 `locale_compare` 换回 `str::cmp`（字节序），`北京 -> 上海` 会排到 `A -> B` 后面。
/// 这条测试直接钉住中文歌名的桶序，不依赖 fixture 的间接覆盖。
#[test]
fn bucket_tiebreak_uses_icu_collation_not_byte_order() {
    // total / failed 全都相同 → 只有 key 的 collation 决定次序。
    let raw = [
        r#"{"rating":2,"pair":{"fromTitle":"晴天","toTitle":"稻香"}}"#,
        r#"{"rating":2,"pair":{"fromTitle":"北京","toTitle":"上海"}}"#,
        r#"{"rating":2,"pair":{"fromTitle":"A","toTitle":"B"}}"#,
        r#"{"rating":2,"pair":{"fromTitle":"_x","toTitle":"y"}}"#,
        r#"{"rating":2,"pair":{"fromTitle":"123","toTitle":"456"}}"#,
        r#"{"rating":2,"pair":{"fromTitle":"Zebra","toTitle":"Apple"}}"#,
        r#"{"rating":2,"pair":{"fromTitle":"abc","toTitle":"def"}}"#,
        r#"{"rating":2,"pair":{"fromTitle":"七里香","toTitle":"晴天"}}"#,
    ]
    .join("\n");
    let stats = feedback_stats_from_records(&parse_feedback_lines(&raw)).expect("不抛错");
    let keys: Vec<&str> = stats["byPair"]
        .as_array()
        .expect("byPair 是数组")
        .iter()
        .map(|bucket| bucket["key"].as_str().expect("key 是字符串"))
        .collect();
    if !host_locale_is_zh_cn() {
        // 宿主 locale 不是 zh-CN 时 localeCompare 的顺序本来就不同：这里只钉「不是字节序」，
        // 精确顺序只在 zh-CN 宿主上断言（生产行为跟随宿主 locale）。
        let mut byte_order = keys.clone();
        byte_order.sort_unstable();
        assert_ne!(keys, byte_order, "bucket 顺序不能是字节序");
        return;
    }
    assert_eq!(
        keys,
        [
            "_x -> y",
            "123 -> 456",
            "北京 -> 上海",
            "七里香 -> 晴天",
            "晴天 -> 稻香",
            "A -> B",
            "abc -> def",
            "Zebra -> Apple",
        ]
    );

    // 字节序会给出完全不同的次序 —— 确认这条测试真的能拦住「顺手改成 str::cmp」。
    let mut byte_sorted = keys.clone();
    byte_sorted.sort_unstable();
    assert_ne!(
        keys, byte_sorted,
        "collation 顺序不该等于字节序，否则这条测试没有鉴别力"
    );
}

/// 排序的三级优先级：`total↓` > `failed↓` > `key↑(collation)`。
#[test]
fn bucket_sort_priority_is_total_then_failed_then_key() {
    let raw = [
        // total=1 的两条（key 字典序更靠前也不该排到前面）
        r#"{"rating":1,"transition":{"tier":"aaa"}}"#,
        r#"{"rating":1,"transition":{"tier":"bbb"}}"#,
        // total=2：failed=0
        r#"{"rating":1,"transition":{"tier":"zzz"}}"#,
        r#"{"rating":1,"transition":{"tier":"zzz"}}"#,
        // total=2：failed=2
        r#"{"rating":2,"transition":{"tier":"mmm"}}"#,
        r#"{"rating":2,"transition":{"tier":"mmm"}}"#,
    ]
    .join("\n");
    let stats = feedback_stats_from_records(&parse_feedback_lines(&raw)).expect("不抛错");
    let order: Vec<(&str, i64, i64)> = stats["byTier"]
        .as_array()
        .expect("byTier 是数组")
        .iter()
        .map(|bucket| {
            (
                bucket["key"].as_str().expect("key"),
                bucket["total"].as_i64().expect("total"),
                bucket["failed"].as_i64().expect("failed"),
            )
        })
        .collect();
    // total=2 的两条在前；其中 failed=2 的（mmm）排在 failed=0 的（zzz）前。
    assert_eq!(
        order,
        [("mmm", 2, 2), ("zzz", 2, 0), ("aaa", 1, 0), ("bbb", 1, 0)]
    );
}

/// `failedSamples`：`rating↑` 优先，同 rating 按 `createdAt` **降序**。
#[test]
fn failed_samples_sort_by_rating_then_created_at_descending() {
    let raw = [
        r#"{"rating":3,"createdAt":"2026-12-04T01:00:00.000Z"}"#,
        r#"{"rating":2,"createdAt":"2026-12-04T02:00:00.000Z"}"#,
        r#"{"rating":3,"createdAt":"2026-12-04T03:00:00.000Z"}"#,
        r#"{"rating":2,"createdAt":"2026-12-04T04:00:00.000Z"}"#,
    ]
    .join("\n");
    let stats = feedback_stats_from_records(&parse_feedback_lines(&raw)).expect("不抛错");
    let samples: Vec<(i64, &str)> = stats["failedSamples"]
        .as_array()
        .expect("failedSamples 是数组")
        .iter()
        .map(|sample| {
            (
                sample["rating"].as_i64().expect("rating"),
                sample["createdAt"].as_str().expect("createdAt"),
            )
        })
        .collect();
    assert_eq!(
        samples,
        [
            (2, "2026-12-04T04:00:00.000Z"),
            (2, "2026-12-04T02:00:00.000Z"),
            (3, "2026-12-04T03:00:00.000Z"),
            (3, "2026-12-04T01:00:00.000Z"),
        ]
    );
}

/// `byPair` 与 `failedSamples` 都 `slice(0, 20)`。
#[test]
fn pair_and_failed_samples_are_capped_at_twenty() {
    let lines: Vec<String> = (0..30)
        .map(|index| {
            format!(
                r#"{{"rating":2,"createdAt":"2026-12-04T{:02}:00:00.000Z","pair":{{"fromTitle":"song{:02}","toTitle":"x"}}}}"#,
                index % 24,
                index
            )
        })
        .collect();
    let stats =
        feedback_stats_from_records(&parse_feedback_lines(&lines.join("\n"))).expect("不抛错");
    assert_eq!(stats["byPair"].as_array().expect("数组").len(), 20);
    assert_eq!(stats["failedSamples"].as_array().expect("数组").len(), 20);
    // byRecipe 等其它桶**不截断**。
    assert_eq!(stats["byCohort"].as_array().expect("数组").len(), 1);
}

/// rating 只有 1/2/3 计入：`Number(record.rating)` 之后比，字符串 `'1'` 合法。
#[test]
fn only_ratings_one_two_three_are_counted() {
    let raw = [
        r#"{"rating":1}"#,
        r#"{"rating":"2"}"#,
        r#"{"rating":3.0}"#,
        r#"{"rating":0}"#,
        r#"{"rating":4}"#,
        r#"{"rating":1.5}"#,
        r#"{"rating":null}"#,
        r#"{"rating":"x"}"#,
        r#"{}"#,
    ]
    .join("\n");
    let stats = feedback_stats_from_records(&parse_feedback_lines(&raw)).expect("不抛错");
    assert_eq!(stats["total"], 3);
    assert_eq!(
        stats["ratingCounts"],
        serde_json::json!({"1": 1, "2": 1, "3": 1})
    );
}

/// `passRate` 四舍五入到 3 位；total=0 时给 0（不是 NaN）。
#[test]
fn pass_rate_is_rounded_and_never_nan() {
    let stats = feedback_stats_from_records(&[]).expect("空记录不抛错");
    assert_eq!(stats["passRate"], serde_json::json!(0));

    // 1 passed / 3 total = 0.3333… → 0.333
    let raw = [r#"{"rating":1}"#, r#"{"rating":2}"#, r#"{"rating":3}"#].join("\n");
    let stats = feedback_stats_from_records(&parse_feedback_lines(&raw)).expect("不抛错");
    assert_eq!(stats["passRate"], serde_json::json!(0.333));
}

/// `byPair` 的键回退链：`fromTitle || fromKey || 'A'`，`toTitle || toKey || 'B'`。
#[test]
fn pair_key_falls_back_through_title_then_key_then_literal() {
    let raw = [
        r#"{"rating":1,"pair":{"fromTitle":"T","fromKey":"k","toTitle":"U","toKey":"l"}}"#,
        r#"{"rating":1,"pair":{"fromKey":"k2","toKey":"l2"}}"#,
        r#"{"rating":1,"pair":{}}"#,
        r#"{"rating":1,"pair":null}"#,
    ]
    .join("\n");
    let stats = feedback_stats_from_records(&parse_feedback_lines(&raw)).expect("不抛错");
    let keys: Vec<&str> = stats["byPair"]
        .as_array()
        .expect("数组")
        .iter()
        .map(|bucket| bucket["key"].as_str().expect("key"))
        .collect();
    // 三条各一个桶（第四条 pair=null 与第三条同键 `A -> B`，合并成 total=2）。
    assert!(keys.contains(&"T -> U"));
    assert!(keys.contains(&"k2 -> l2"));
    let fallback = keys
        .iter()
        .find(|key| **key == "A -> B")
        .expect("有 A -> B 桶");
    assert_eq!(*fallback, "A -> B");
    assert_eq!(stats["byPair"].as_array().expect("数组").len(), 3);
}

/// `byRisk`：`risks` 是非空数组才逐条建桶，否则归 `none`。
#[test]
fn risks_bucket_per_entry_or_none() {
    let raw = [
        r#"{"rating":1,"transition":{"risks":["a","b"]}}"#,
        r#"{"rating":2,"transition":{"risks":[]}}"#,
        r#"{"rating":3,"transition":{"risks":"x"}}"#,
        r#"{"rating":1,"transition":{}}"#,
    ]
    .join("\n");
    let stats = feedback_stats_from_records(&parse_feedback_lines(&raw)).expect("不抛错");
    let buckets: Vec<(&str, i64)> = stats["byRisk"]
        .as_array()
        .expect("数组")
        .iter()
        .map(|bucket| {
            (
                bucket["key"].as_str().expect("key"),
                bucket["total"].as_i64().expect("total"),
            )
        })
        .collect();
    // `none` 有 3 条（空数组 / 非数组 / 缺键），a 与 b 各 1 条。
    assert_eq!(buckets[0], ("none", 3));
    assert_eq!(buckets.len(), 3);
}

// ---------------------------------------------------------------------------
// 3. appendCuefieldFeedback
// ---------------------------------------------------------------------------

#[test]
fn append_feedback_matches_every_recorded_case() {
    let cases = load(include_str!(
        "fixtures/cuefield-feedback-append-cases.jsonl"
    ));
    assert!(cases.len() >= 3, "样本太少：{}", cases.len());

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        let expected = &case["result"];
        let written = case["written"].as_str();

        // 落盘文本这一支：两次追加的用例 `input` 为 null，只验 `written`。
        if case["input"].is_null() {
            let text = written.expect("written 存在");
            assert_eq!(text.lines().count(), 2, "{name} 应有两行");
            assert!(text.ends_with('\n'), "{name} 末尾带换行");
            continue;
        }

        let input = &case["input"];
        let actual = append_feedback(input, iso_to_millis("2026-12-04T08:30:00.000Z"));
        if expected["ok"] == Value::Bool(true) {
            let (record, text) = actual.unwrap_or_else(|error| panic!("{name} 不该抛错：{error}"));
            assert_eq!(&record, &expected["value"], "{name}");
            // 落盘文本 = JSON.stringify(record) + '\n'
            let expected_text = format!("{}\n", serde_json::to_string(&record).expect("可序列化"));
            assert_eq!(text, expected_text, "{name} 的落盘文本");
            assert_eq!(Some(text.as_str()), written, "{name} 的文件内容");
        } else {
            let error = actual.expect_err(&format!("{name} 应该抛错"));
            assert_eq!(
                Value::String(error),
                expected["error"]["message"],
                "{name} 的错误消息"
            );
        }
    }
}

/// `JSON.stringify` 的键序与紧凑度：没有空格、键序即插入序。
#[test]
fn append_text_is_compact_json_with_trailing_newline() {
    let (record, text) =
        append_feedback(&serde_json::json!({"rating": 1}), 0).expect("rating 合法");
    assert!(text.ends_with('\n'));
    assert!(!text.contains(": "), "JSON.stringify 不带空格");
    let parsed: Value = serde_json::from_str(text.trim_end()).expect("落盘文本是合法 JSON");
    assert_eq!(parsed, record);
}
