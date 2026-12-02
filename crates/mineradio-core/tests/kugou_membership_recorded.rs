//! `kugou_membership` 的回放测试。
//!
//! fixture 由 `scripts/record-kugou-membership.js` 生成：源码写进临时文件、末尾追加
//! `module.exports.__probe = {…}` 再 `require` —— 录的是真实源码路径。
//!
//! 时钟在录制时钉成 `FIXED_NOW`（表头里有 `fixedNow`），所有"未来/过去"都相对它。

use std::fs;
use std::path::PathBuf;

use mineradio_core::js::js_stringify;
use mineradio_core::kugou_credentials::{extract_auth, KugouAuth};
use mineradio_core::kugou_membership::{
    attach_playback_status, collect_vip_objects, effective_quality, membership_record_state,
    membership_rights, membership_time, normalize_quality_preference, normalize_vip_payload_v2,
    number_field_state, playback_cache_scope, playback_params_require_vip, quality_from_param,
    quality_param, stabilize_vip_probe, time_state, vip_cache_key, InMemoryVipHistory, TimeState,
    VipHistoryEntry, VipHistoryStore,
};
use serde_json::Value;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("kugou-membership-cases.jsonl")
}

fn args_value(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

fn keys_of(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// 只填 `userid` 的 auth：`stabilizeKugouVipProbe` 只读这一个字段。
fn auth_with_userid(userid: &str) -> KugouAuth {
    KugouAuth {
        userid: userid.to_string(),
        token: String::new(),
        mid: String::new(),
        dfid: String::new(),
        nickname: String::new(),
        avatar: String::new(),
        vip_type: 0.0,
        svip_type: 0.0,
        vip_level: "none".into(),
        is_vip: false,
        is_svip: false,
        membership_known: false,
        logged_in: false,
        playback_ready: false,
    }
}

/// 直接构造一条历史记录（只需要 `at` 与 `staleUntil` 参与淘汰判定）。
#[allow(dead_code)]
fn entry(at: f64, stale_until: f64) -> VipHistoryEntry {
    VipHistoryEntry {
        payload: Value::Null,
        stale_until,
        at,
    }
}

#[test]
fn replayed_cases_match_the_recorded_js_output() {
    let raw = fs::read_to_string(fixture_path())
        .expect("读不到 fixture，先跑 npm run kugoumembership:record");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert!(lines.len() > 1, "fixture 至少要有表头 + 一条用例");

    let head: Value = serde_json::from_str(lines[0]).expect("表头不是合法 JSON");
    assert_eq!(head["shape"], "kugou-membership/1");
    let now_ms = head["fixedNow"].as_f64().expect("表头缺 fixedNow");

    let mut seen = 0usize;
    for line in &lines[1..] {
        let case: Value = serde_json::from_str(line).expect("用例不是合法 JSON");
        let kind = case["kind"].as_str().expect("用例要有 kind");
        let note = case["note"].as_str().unwrap_or("");
        let args: Vec<Value> = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];
        let tag = format!("{kind} / {note}");

        // 对象与数字一律走 `js_stringify`：键序与 `1.0` → `1` 都在这层归一。
        let same = |actual: Value| {
            assert_eq!(
                js_stringify(&actual),
                js_stringify(expected),
                "{tag}: 结果不一致"
            );
        };

        match kind {
            "membership-time" => same(serde_json::json!(membership_time(&args_value(&args, 0)))),
            "time-state" => {
                let objects = args_value(&args, 0);
                let objects = objects.as_array().cloned().unwrap_or_default();
                let keys = keys_of(&args_value(&args, 1));
                let borrowed: Vec<&str> = keys.iter().map(String::as_str).collect();
                same(time_state(&objects, &borrowed, now_ms).to_value());
            }
            "number-field" => {
                let objects = args_value(&args, 0);
                let objects = objects.as_array().cloned().unwrap_or_default();
                let keys = keys_of(&args_value(&args, 1));
                let borrowed: Vec<&str> = keys.iter().map(String::as_str).collect();
                same(number_field_state(&objects, &borrowed).to_value());
            }
            "record-state" => {
                let allow = args_value(&args, 1).as_bool().unwrap_or(false);
                same(membership_record_state(&args_value(&args, 0), allow, now_ms).to_value());
            }
            "collect" => {
                let expected_user = args_value(&args, 1).as_str().unwrap_or("").to_string();
                let objects = collect_vip_objects(&args_value(&args, 0), &expected_user, "");
                same(Value::Array(objects));
            }
            "normalize" => same(normalize_vip_payload_v2(
                &args_value(&args, 0),
                &args_value(&args, 1),
                now_ms,
            )),
            "rights" => same(membership_rights(&args_value(&args, 0), now_ms)),
            "effective-quality" => same(Value::String(effective_quality(
                &args_value(&args, 0),
                &args_value(&args, 1),
                now_ms,
            ))),
            "quality" => same(Value::String(normalize_quality_preference(&args_value(
                &args, 0,
            )))),
            "quality-param" => same(quality_param(&args_value(&args, 0))),
            "quality-from-param" => same(Value::String(quality_from_param(
                &args_value(&args, 0),
                &args_value(&args, 1),
            ))),
            "require-vip" => same(Value::Bool(playback_params_require_vip(&args_value(
                &args, 0,
            )))),
            "cache-scope" => {
                let auth = extract_auth(&args_value(&args, 0));
                same(Value::String(playback_cache_scope(
                    &auth,
                    &args_value(&args, 1),
                    now_ms,
                )));
            }
            "vip-cache-key" => {
                let auth = extract_auth(&args_value(&args, 0));
                same(Value::String(vip_cache_key(&auth)));
            }
            "stabilize" => {
                let steps = args_value(&args, 0);
                let steps = steps.as_array().cloned().unwrap_or_default();
                let expected_items = expected.as_array().cloned().unwrap_or_default();
                let mut store = InMemoryVipHistory::default();
                for (index, step) in steps.iter().enumerate() {
                    let key = step["key"].as_str().unwrap_or("");
                    let auth_raw = &step["auth"];
                    let auth = auth_raw
                        .as_object()
                        .and_then(|map| map.get("userid"))
                        .map(|value| auth_with_userid(value.as_str().unwrap_or("")));
                    let actual = stabilize_vip_probe(
                        &mut store,
                        key,
                        &step["payload"],
                        auth.as_ref(),
                        step["now"].as_f64().unwrap_or(0.0),
                    );
                    let want = expected_items.get(index).cloned().unwrap_or(Value::Null);
                    assert_eq!(
                        js_stringify(&actual),
                        js_stringify(&want),
                        "{tag}: 第 {} 步结果不一致",
                        index + 1
                    );
                }
                seen += 1;
                continue;
            }
            "attach" => {
                // 这一条的 `args` 是一个对象：`{ payload, cookie, membership }`。
                let outer = &case["args"];
                let payload = outer.get("payload").cloned().unwrap_or(Value::Null);
                let empty = Value::Null;
                let cookie = outer.get("cookie").unwrap_or(&empty);
                let membership = outer.get("membership").cloned().unwrap_or(Value::Null);
                let membership = if membership.is_null() {
                    None
                } else {
                    Some(membership)
                };
                same(attach_playback_status(
                    &payload,
                    cookie,
                    None,
                    membership.as_ref(),
                    now_ms,
                ));
            }
            other => panic!("{tag}: 未处理的 kind `{other}`"),
        }
        seen += 1;
    }
    assert_eq!(seen, 113, "fixture 里的用例数量变了？");
}

#[test]
fn history_store_keeps_insertion_order_on_overwrite() {
    // `Map.set` 对已有键只换值不换位置 —— 淘汰顺序依赖这一点。
    let mut store = InMemoryVipHistory::default();
    store.set(
        "a",
        VipHistoryEntry {
            payload: Value::Bool(true),
            stale_until: 1.0,
            at: 1.0,
        },
    );
    store.set(
        "b",
        VipHistoryEntry {
            payload: Value::Bool(true),
            stale_until: 2.0,
            at: 2.0,
        },
    );
    store.set(
        "a",
        VipHistoryEntry {
            payload: Value::Bool(false),
            stale_until: 3.0,
            at: 3.0,
        },
    );
    let keys: Vec<String> = store.entries().into_iter().map(|(key, _)| key).collect();
    assert_eq!(keys, vec!["a".to_string(), "b".to_string()]);
    assert_eq!(store.get("a").unwrap().at, 3.0);
}

#[test]
fn history_evicts_the_oldest_entry_past_the_limit() {
    let mut store = InMemoryVipHistory::default();
    for index in 0..30 {
        store.set(
            &format!("k{index}"),
            VipHistoryEntry {
                payload: Value::Null,
                stale_until: 0.0,
                at: index as f64,
            },
        );
        while store.len() > 24 {
            let mut ranked = store.entries();
            ranked.sort_by(|left, right| left.1.at.partial_cmp(&right.1.at).unwrap());
            let oldest = ranked.first().unwrap().0.clone();
            store.delete(&oldest);
        }
    }
    assert_eq!(store.len(), 24);
    assert!(store.get("k0").is_none(), "最早的那条应该被淘汰");
    assert!(store.get("k29").is_some(), "最新那条必须留下");
}

#[test]
fn time_state_without_any_field_is_empty() {
    let state = time_state(
        &[serde_json::json!({})],
        &["vip_expire"],
        1_780_000_000_000.0,
    );
    assert_eq!(state, TimeState::default());
}
