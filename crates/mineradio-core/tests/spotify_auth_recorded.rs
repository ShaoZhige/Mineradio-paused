//! `spotify_auth` 的回放测试：53 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-spotify-auth.js` 生成。两处测试侧补偿：
//!
//! - 时钟：录制器把 `Date.now` 钉成可控值，每一步的 `now` 都写在 `steps` 里；
//!   Rust 侧是值类型，直接按 `now` 推进，不需要全局时钟。
//! - 日志行：`noteSpotifyRateLimit` 会 `console.warn` 一行，fixture 里没记；
//!   Rust 侧返回的 `Option<String>` 只做「有没有开冷却」的存在性检查，
//!   内容由 `spotify_auth` 的单测钉住。

use mineradio_core::spotify_auth::*;
use mineradio_core::spotify_mapping::retry_after_ms;
use serde_json::{json, Value};

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/spotify-auth-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 整数值给整数，避免 `12.0` 与 `12` 判不等。
fn js_num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

#[test]
fn recorded_spotify_auth_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = &case["args"];
        let expected = &case["expected"];

        let actual: Value = match kind {
            "oauth-config" => {
                let env = args.get("env").cloned().unwrap_or_else(|| json!({}));
                let file = args.get("fileConfig").cloned().unwrap_or_else(|| json!({}));
                oauth_config(&env, &file)
            }
            "first-env" => {
                let env = args.get("env").cloned().unwrap_or_else(|| json!({}));
                let keys: Vec<&str> = args["keys"]
                    .as_array()
                    .map(|list| list.iter().filter_map(|v| v.as_str()).collect())
                    .unwrap_or_default();
                Value::String(first_env(&env, &keys))
            }
            "authorize-url" => {
                let base = args["accountsBase"].as_str().unwrap_or("");
                match authorize_url(base, &args["config"], &args["options"]) {
                    Ok(url) => json!({ "ok": true, "url": url }),
                    Err(err) => json!({
                        "ok": false,
                        "code": err["code"],
                        "missing": err["missing"].clone(),
                    }),
                }
            }
            "token-body" => match token_body(&args["config"], &args["params"]) {
                Ok(body) => json!({ "ok": true, "body": body }),
                Err(err) => json!({
                    "ok": false,
                    "code": err["code"],
                    "missing": err["missing"].clone(),
                }),
            },
            "invalid-grant" => Value::Bool(invalid_grant(&args["err"])),
            "token-expires-in" => js_num(token_expires_in(&args["json"])),
            "is-rate-limited" => {
                Value::Bool(mineradio_core::spotify_auth::is_rate_limited(&args["err"]))
            }
            "is-transient" => Value::Bool(mineradio_core::spotify_auth::is_transient(&args["err"])),
            "retry-after-ms" => js_num(retry_after_ms(&args["err"])),
            "rate-limit" => run_rate_limit(args),
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 53, "用例条数应与录制时一致");
}

fn run_rate_limit(args: &Value) -> Value {
    let mut state = RateLimitState::new();
    let mut outputs: Vec<Value> = Vec::new();
    for step in args["steps"].as_array().cloned().unwrap_or_default() {
        let op = step["op"].as_str().unwrap_or("");
        let now = step["now"].as_f64().unwrap_or(0.0);
        let output = match op {
            "note-rate-limit" => {
                let (snapshot, log) = state.note_rate_limit(&step["err"], now);
                // `note-rate-limit` 只在开了冷却时返回日志行；这一点也要守住。
                if step["err"].get("statusCode").and_then(|v| v.as_f64()) == Some(429.0) {
                    assert!(log.is_some(), "429 必须产生冷却日志");
                }
                snapshot
            }
            "success" => {
                state.note_success();
                json!({ "ok": true })
            }
            "snapshot" => state.snapshot(now),
            "gate" => state.gate(step["partnerUsable"].as_bool().unwrap_or(false), now),
            "remaining" => js_num(state.remaining_ms(now)),
            "error" => state.rate_limit_error(now),
            "assert" => match state.assert_allowed(now) {
                None => json!({ "allowed": true }),
                Some(err) => json!({ "allowed": false, "error": err }),
            },
            other => panic!("未知的 step：{other}"),
        };
        outputs.push(output);
    }
    json!({
        "outputs": outputs,
        "state": {
            "until": js_num(state.until),
            "seconds": js_num(state.seconds),
            "message": state.message,
            "strikes": js_num(state.strikes),
        },
    })
}

/// 默认 scope 表要跟 JS 的 `DEFAULT_SPOTIFY_SCOPES` 一致（录制器与 Rust 各一份）。
#[test]
fn default_scopes_match_the_js_table() {
    assert_eq!(DEFAULT_SCOPES.len(), 8);
    assert_eq!(DEFAULT_SCOPES[0], "user-read-private");
    assert_eq!(DEFAULT_SCOPES[7], "playlist-modify-public");
    assert_eq!(DEFAULT_CLIENT_ID, "65b708073fc0480ea92a077233ca87bd");
    assert_eq!(DEFAULT_REDIRECT_URI, "http://127.0.0.1:5588/login");
}
