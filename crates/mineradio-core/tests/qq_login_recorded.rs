//! `/api/qq/login/cookie` 与 `/api/qq/login/status` 的回放：
//! `scripts/record-qq-login-cookie.js` 产出 29 条（24 cookie + 5 status）。
//!
//! 录制把两个网络出口换成了桩（`requestText` → 资料体、`fetchQQVipStatus` → vip 对象），
//! 所以回放侧只需要复现「拿到 profile 与 vip 之后」的那段编排 —— 也就是
//! [`mineradio_core::qq_login::compose`]。这样 `mergeQQVipStatus` 的全部合流规则
//! （positive/negative/stale/authorization_incomplete）仍然由 JS 原文的录制结果钉着。
//!
//! 每条钉三件事：
//! 1. **状态码**（400 的两种形状不一样，`partial` 必须是真布尔）；
//! 2. **应答值逐字一致**；
//! 3. **序列化文本逐字节一致**（键顺序 + 紧凑格式）。

use mineradio_core::qq_common::parse_cookie_string;
use mineradio_core::qq_login::{check_cookie, compose, parse_json_text, rejection_body};
use serde_json::Value;

/// 录制脚本里的 `FROZEN_NOW`，两边必须同一个数，否则 `vipCheckedAt` 会差。
const FROZEN_NOW: i64 = 1_767_225_600_000;

/// `script.profile` / `script.vip` 两个桩还原成 core 的入参。
fn profile_and_vip(script: &Value) -> (Result<Value, String>, Value) {
    let profile = match script.get("profile") {
        Some(profile) if profile.get("throw").is_some() => {
            Err(profile["throw"].as_str().unwrap_or("error").to_string())
        }
        Some(profile) if profile.get("text").is_some() => {
            parse_json_text(profile["text"].as_str().unwrap_or(""))
        }
        Some(profile) => Ok(profile.get("body").cloned().unwrap_or(Value::Null)),
        None => Ok(Value::Null),
    };
    let vip = match script.get("vip") {
        Some(vip) if vip.get("throw").is_some() => Value::Null,
        Some(vip) => vip.get("value").cloned().unwrap_or(Value::Null),
        None => Value::Null,
    };
    (profile, vip)
}

#[test]
fn qq_login_routes_match_js() {
    let text = include_str!("fixtures/qq-login-cookie-cases.jsonl");
    let cases: Vec<Value> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect();
    assert_eq!(cases.len(), 29, "fixture 条数变了，同步更新断言");

    for case in &cases {
        let kind = case["kind"].as_str().expect("每条都有 kind");
        let name = case["name"].as_str().expect("每条都有 name");
        let script = case.get("script").cloned().unwrap_or(Value::Null);
        let (profile, vip) = profile_and_vip(&script);

        let body = match kind {
            // 路由的调用形状：先归一化 + 校验，通过才落盘再编排。
            "qq_login_cookie" => {
                let check = check_cookie(&case["body"]);
                if check.playback_ready {
                    let cookie_object =
                        parse_cookie_string(&Value::String(check.normalized.clone()));
                    let mut info =
                        compose(profile, &vip, &cookie_object, &check.normalized, FROZEN_NOW);
                    if let Value::Object(map) = &mut info {
                        // `{ ...info, saved: true }`
                        map.insert("saved".to_string(), Value::Bool(true));
                    }
                    info
                } else {
                    rejection_body(&check)
                }
            }
            "qq_login_status" => {
                let cookie = case["savedCookie"].as_str().unwrap_or("");
                compose(
                    profile,
                    &vip,
                    &parse_cookie_string(&Value::String(cookie.to_string())),
                    cookie,
                    FROZEN_NOW,
                )
            }
            other => panic!("fixture 里出现了没覆盖的 kind：{other}"),
        };

        // 1. 状态码
        let expected_status = case["result"]["status"]
            .as_u64()
            .expect("result.status 是数字");
        let actual_status = if body.get("error").is_some() && body.get("message").is_some() {
            400
        } else {
            200
        };
        assert_eq!(actual_status, expected_status, "{name}: 状态码不一致");

        // 2. 值逐字一致
        assert_eq!(body, case["result"]["body"], "{name}: 应答体不一致");

        // 3. 序列化文本逐字节一致
        let expected_text = case["bodyText"].as_str().expect("bodyText 是字符串");
        let actual_text = serde_json::to_string(&body).expect("应答一定能序列化");
        assert_eq!(
            actual_text, expected_text,
            "{name}: 序列化文本（含键顺序）不一致"
        );
    }
}

#[test]
fn playback_key_decides_the_partial_branch() {
    // 这两条不依赖 fixture 的细节，把「400 为什么分两种」钉死。
    //
    // 🔴 `qqmusic_key` **是**播放票据（`qqCookiePlaybackKey` 收 qm_keyst / qqmusic_key /
    // music_key / wxskey），真正只算「网页会话」的是 `p_skey` / `skey` 这类。
    let check = check_cookie(&serde_json::json!({ "cookie": "p_uin=123; p_skey=P" }));
    assert!(check.has_web_session, "p_skey 算网页会话");
    assert!(!check.playback_ready, "p_skey 不是播放票据");
    let body = rejection_body(&check);
    assert_eq!(body["partial"], Value::Bool(true));
    assert_eq!(
        body["error"],
        Value::String("QQ_PLAYBACK_AUTH_INCOMPLETE".into())
    );

    // `qqmusic_key` 直接过闸，不走 400。
    let check = check_cookie(&serde_json::json!({ "cookie": "uin=123; qqmusic_key=K" }));
    assert!(check.playback_ready, "qqmusic_key 是播放票据");

    let check = check_cookie(&serde_json::json!({ "cookie": "theme=dark" }));
    assert!(!check.has_web_session);
    let body = rejection_body(&check);
    assert_eq!(body["partial"], Value::Bool(false));
    assert_eq!(body["error"], Value::String("INVALID_QQ_COOKIE".into()));
}
