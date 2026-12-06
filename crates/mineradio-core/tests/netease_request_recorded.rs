//! `netease_request` 的回放测试：35 条用例逐条与真实 `util/request.js` 比对。
//!
//! 录制器把**真的** `request.js` require 进来，只把 axios 换成桩（记录 `settings` 并
//! resolve 一个空响应），所以被观测的 `{ url, headers, data }` 是 SDK 自己算的，
//! 不是我复刻的一份。
//!
//! 四个随机/时钟源在录制侧固定：`Math.random`（提交进 request.js 之前替换，因为它顶层
//! 就把 `const random = Math.random` 缓存了）、`Date.now`、`CryptoJS.lib.WordArray.random`
//! （`_ntes_nuid` / `NMTID`），以及模块加载时算一次的 `WNMCID`。
//!
//! 请求体是密文，逐条比对即等于「同一明文 + 同一密钥 → 同一密文」，`netease_crypto`
//! 那一层的正确性在这里被再验一次（端到端，而不是单函数）。

use mineradio_core::netease_request::*;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/netease-request-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn header_pairs(value: &Value) -> Vec<(String, String)> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|pair| {
                    let pair = pair.as_array()?;
                    Some((
                        pair.first()?.as_str()?.to_string(),
                        pair.get(1)?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn seeds_of(value: &Value) -> RequestSeeds {
    RequestSeeds {
        now_ms: value["nowMs"].as_f64().unwrap_or(0.0),
        anonymous_token: value["anonymousToken"].as_str().unwrap_or("").to_string(),
        device_id: value["deviceId"].as_str().map(str::to_string),
        wnmcid: value["wnmcid"].as_str().unwrap_or("").to_string(),
        ntes_nuid_hex: value["ntesNuidHex"].as_str().unwrap_or("").to_string(),
        nmtid_hex: value["nmtidHex"].as_str().unwrap_or("").to_string(),
        request_id_random: value["requestIdRandom"].as_f64().unwrap_or(0.5),
        weapi_secret_key: value["weapiSecretKey"].as_str().unwrap_or("").to_string(),
    }
}

#[test]
fn recorded_request_construction_matches_js() {
    let mut checked = 0;
    for case in cases() {
        let note = case["note"].as_str().unwrap_or("");
        let args = &case["args"];
        let result = &case["result"];
        assert!(
            result["ok"].as_bool().unwrap_or(false),
            "{note}: 录制侧失败了（{}）",
            result["error"].as_str().unwrap_or("")
        );

        let options = RequestOptions::from_query(&args["options"], "");
        let seeds = seeds_of(&args["seeds"]);
        let built = build_request(
            args["uri"].as_str().unwrap_or(""),
            &args["data"],
            &options,
            &seeds,
            &NeteaseConfig::default(),
        );

        assert_eq!(
            built.url,
            result["url"].as_str().unwrap_or(""),
            "{note}（url）"
        );
        assert_eq!(
            built.headers,
            header_pairs(&result["headers"]),
            "{note}（headers）"
        );
        assert_eq!(
            built.body,
            result["body"].as_str().unwrap_or(""),
            "{note}（body）"
        );
        assert_eq!(
            built.use_e_r,
            result["useER"].as_bool().unwrap_or(false),
            "{note}（use_e_r）"
        );
        assert_eq!(built.payload, result["payload"], "{note}（payload）");
        checked += 1;
    }
    assert_eq!(checked, 39, "fixture 条数变了，同步更新断言");
}

/// `/api/logout` 走的是 **eapi**，不是 eapi 那组登录路由用的 weapi。
///
/// `module/logout.js` 只有 `createOption(query)`，没给 `'weapi'` 实参，
/// `request.js` 于是按 `APP_CONF.encrypt = true` 落成 eapi。写成 weapi 会打到
/// `/weapi/logout`（404），而这个路由 `catch (e) {}` 吞掉一切上游错误 ——
/// 表现为「点了退出，网易云那边永远没收到通知」，其它测试全绿也发现不了。
#[test]
fn logout_request_goes_through_eapi() {
    let case = cases()
        .into_iter()
        .find(|case| case["note"] == "eapi/logout（空 data + cookie 字符串）")
        .expect("缺少 eapi/logout 用例");
    let args = &case["args"];
    let result = &case["result"];
    let built = mineradio_core::netease_logout::build_logout_request(
        &args["options"]["cookie"],
        args["options"]["ua"].as_str().unwrap_or(""),
        &seeds_of(&args["seeds"]),
        &NeteaseConfig::default(),
    );
    assert_eq!(built.crypto, "eapi", "登出必须是 eapi");
    assert_eq!(
        built.url, "https://interface.music.163.com/eapi/logout",
        "URL 不一致"
    );
    assert_eq!(
        built.url,
        result["url"].as_str().unwrap_or(""),
        "URL 与 JS 不一致"
    );
    assert_eq!(
        built.headers,
        header_pairs(&result["headers"]),
        "headers 与 JS 不一致"
    );
    assert_eq!(
        built.body,
        result["body"].as_str().unwrap_or(""),
        "请求体（密文）与 JS 不一致"
    );
}

/// cookie 头里的 `deviceId=undefined` 是最容易被「顺手修掉」的一处。
#[test]
fn undefined_device_id_reaches_the_cookie_header_but_not_the_json() {
    let case = cases()
        .into_iter()
        .find(|case| case["note"] == "eapi/无 cookie")
        .expect("缺少 eapi/无 cookie 用例");
    let pair = header_pairs(&case["result"]["headers"])
        .into_iter()
        .find(|(key, _)| key == "Cookie")
        .expect("没有 Cookie 头");
    assert!(
        pair.1.contains("deviceId=undefined"),
        "Cookie 头应含 deviceId=undefined"
    );
    assert!(
        case["result"]["payload"]["header"]
            .get("deviceId")
            .is_none(),
        "data.header 里不该出现 deviceId（JSON.stringify 丢弃 undefined）"
    );
}
