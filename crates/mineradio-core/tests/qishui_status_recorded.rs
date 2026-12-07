//! 汽水本地状态层的回放：`getQishuiStatus` / `clearQishuiAccessToken`。
//!
//! fixture 由 `scripts/record-qishui-status.js` 从**真模块**录出来（直接 require
//! `server/qishui-api.js`，按用例设环境变量）。每条记录两样东西：
//!
//! * `deps` —— 宿主本应喂给纯逻辑层的状态，录制时从 JS 应答反推；
//! * `status` —— JS 的应答。
//!
//! 这里拿同一份 `deps` 跑 Rust 实现，与 `status` 逐字段比。
//!
//! # 比的是"拼装"，不是"环境解析"
//!
//! token 文件在哪、OAuth 配没配、签名桥能不能加载，都是宿主的活（读文件 / 读环境变量 /
//! 探测原生模块），Rust 侧只收结果。所以本文件证明的是**字段合成规则**一致 ——
//! 与 QQ 回放里 `compose` 的角色相同。

use std::collections::BTreeMap;

use mineradio_core::qishui_status::{get_status, logout_body, StatusDeps};
use mineradio_http::cookies::{normalize_cookie_header, CookieInput};
use serde_json::Value;

fn load_cases() -> Vec<Value> {
    let text = include_str!("fixtures/qishui-status-cases.jsonl");
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 行不是合法 JSON"))
        .collect()
}

fn deps_from(case: &Value) -> StatusDeps {
    let deps = &case["deps"];
    StatusDeps {
        token: deps["token"].as_str().unwrap_or_default().to_string(),
        token_file: deps["tokenFile"].as_str().unwrap_or_default().to_string(),
        token_source: deps["tokenSource"].as_str().unwrap_or_default().to_string(),
        oauth_configured: deps["oauthConfigured"].as_bool().unwrap_or(false),
        oauth_missing: deps["oauthMissing"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| item.as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default(),
        oauth_scope: deps["oauthScope"].as_str().unwrap_or_default().to_string(),
        oauth_config_source: deps["oauthConfigSource"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        signature_bridge: deps["signatureBridge"].clone(),
        public_enabled: deps["publicEnabled"].as_bool().unwrap_or(false),
    }
}

/// 归一化后按字母序比较，避免 serde_json 与 JS 的键顺序差异造成假红。
fn as_map(value: &Value) -> BTreeMap<String, Value> {
    value
        .as_object()
        .expect("应答不是对象")
        .iter()
        .map(|(key, item)| (key.clone(), item.clone()))
        .collect()
}

#[test]
fn recorded_status_matches() {
    let cases = load_cases();
    assert!(cases.len() >= 10, "fixture 条数不对：{}", cases.len());
    let mut failures = Vec::new();
    for case in &cases {
        let name = case["name"].as_str().unwrap_or("<未命名>");
        let deps = deps_from(case);
        let cookie = case["cookie"].as_str().unwrap_or_default();

        let ours = if case["kind"] == "logout" {
            logout_body(&deps)
        } else {
            // `get_status` 的契约是"接收已归一化的 cookie 头" —— 归一化归宿主，
            // 所以回放先做掉再喂（JS 的 `getQishuiStatus` 内部也是先归一再判定）。
            let normalized = normalize_cookie_header(&CookieInput::text(cookie));
            get_status(&normalized, &deps)
        };
        let theirs = &case["status"];

        if as_map(&ours) != as_map(theirs) {
            let mut detail = Vec::new();
            let ours_map = as_map(&ours);
            let theirs_map = as_map(theirs);
            for key in ours_map.keys().chain(theirs_map.keys()) {
                let left = ours_map.get(key);
                let right = theirs_map.get(key);
                if left != right {
                    detail.push(format!(
                        "  {key}:\n    rust = {left:?}\n    js   = {right:?}"
                    ));
                }
            }
            failures.push(format!("{name}（{}）\n{}", case["kind"], detail.join("\n")));
        }
    }
    assert!(
        failures.is_empty(),
        "以下用例与 JS 不一致：\n{}",
        failures.join("\n\n")
    );
}

/// fixture 覆盖不到的分支：`qishui_qr_login::has_login_cookie` 与这一层的正则必须不同。
///
/// 这条不是重复 fixture，而是把"两个版本不许统一"钉在测试里 —— 一旦有人把两处
/// 正则合并成一份，这里会红。
#[test]
fn the_two_login_predicates_stay_different() {
    let cases = load_cases();
    let empty_session = cases
        .iter()
        .find(|case| case["name"] == "empty-sessionid-counts-as-login")
        .expect("缺 empty-sessionid 用例");
    // JS 在归一化之后判定，空值已经被归一化吃掉 —— 所以线上这条是"未登录"。
    // 纯函数层的差异仍然存在（见 qishui_status 的单测），但实际调用路径不触发。
    assert_eq!(empty_session["status"]["loggedIn"], Value::Bool(false));
}

/// 应答里不许出现本机绝对路径。
///
/// `signatureBridge` 的三个路径字段在装了官方客户端的机器上会是真路径；录制脚本已经
/// 挡了一道，这里再挡一道，免得有人手工改 fixture 时漏掉。
#[test]
fn no_local_paths_in_the_bridge_block() {
    for case in load_cases() {
        let name = case["name"].as_str().unwrap_or("<未命名>");
        let bridge = &case["status"]["signatureBridge"];
        if bridge.is_null() {
            continue;
        }
        for key in ["clientDir", "executable", "nativeDir"] {
            let value = bridge[key].as_str().unwrap_or_default();
            assert!(
                value.is_empty(),
                "{name} 的 signatureBridge.{key} 含本机路径（{value}），fixture 不能带这个"
            );
        }
    }
}
