//! `/api/spotify/setup/diagnostics`：Spotify 设置自检（`handleSpotifySetupDiagnostics`）。
//!
//! JS 版本（`server/spotify-api.js`）会依次检查 Client ID、回调地址、OAuth 授权、
//! `/me` 账号、权限范围、喜欢歌曲、歌单接口七项，并在 429 冷却期内**一次上游都不打**。
//!
//! 与 JS 的偏差（与 `spotify_extra` 一致）：
//! - pathfinder 通道不可用，`channel` 恒为 `web-api`；缺 scope 时不会因为 pathfinder 可用而判绿；
//! - 429 冷却状态由宿主传入 [`DiagnosticsGate`]，核心只在探针返回 429 时把 `rateLimited`
//!   升级为 true（宿主随后会用它开冷却）。
//!
//! 所有上游读取都走注入的 [`SpotifyWebIo`]，时间只用于错误细节，因此回放/单测可以钉死。

use serde_json::{json, Map, Value};

use crate::spotify_auth;
use crate::spotify_extra::{SpotifyContext, SpotifyGet, SpotifyWebIo};
use crate::spotify_mapping::{normalize_text, wait_label};

/// JS 里 `spotifyRateLimitGate()` 的宿主快照。
#[derive(Debug, Clone, Default)]
pub struct DiagnosticsGate {
    pub rate_limited: bool,
    pub retry_after_seconds: f64,
}

impl DiagnosticsGate {
    pub fn new(rate_limited: bool, retry_after_seconds: f64) -> Self {
        Self {
            rate_limited,
            retry_after_seconds,
        }
    }
}

/// 诊断要求的读取权限（`user-read-private` 之外的两项用于喜欢与私人歌单）。
const REQUIRED_READ_SCOPES: [&str; 3] = [
    "user-read-private",
    "user-library-read",
    "playlist-read-private",
];

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key)
}

fn text(value: &Value, key: &str) -> String {
    match field(value, key) {
        Some(Value::String(text)) => normalize_text(&Value::String(text.clone())),
        Some(Value::Null) | None => String::new(),
        Some(other) => normalize_text(other),
    }
}

fn truthy(value: &Value, key: &str) -> bool {
    field(value, key).map(crate::js::js_truthy).unwrap_or(false)
}

/// `checks.push(Object.assign({ id, ok, title, message }, extra))`。
fn push_check(
    checks: &mut Vec<Value>,
    id: &str,
    ok: bool,
    title: &str,
    message: impl Into<String>,
    extra: Option<Value>,
) {
    let mut map = Map::new();
    map.insert("id".to_string(), json!(id));
    map.insert("ok".to_string(), json!(ok));
    map.insert("title".to_string(), json!(title));
    map.insert("message".to_string(), json!(message.into()));
    if let Some(Value::Object(extra_map)) = extra {
        for (key, value) in extra_map {
            map.insert(key, value);
        }
    }
    checks.push(Value::Object(map));
}

fn rate_limit_message(retry_after_seconds: f64) -> String {
    format!(
        "Spotify 接口正在限流，约 {}后自动重试；授权本身没有问题。",
        wait_label(&json!(retry_after_seconds))
    )
}

fn error_flag(detail: &Value, key: &str) -> bool {
    detail.get(key).map(crate::js::js_truthy).unwrap_or(false)
}

/// 一次诊断读取：成功回 `true`，失败把错误细节推进 checks 并回 `false`。
async fn probe<I: SpotifyWebIo + ?Sized>(
    io: &I,
    checks: &mut Vec<Value>,
    request: SpotifyGet,
    id: &str,
    title: &str,
    ok_message: &str,
) -> bool {
    match io.get(&request).await {
        Ok(_) => {
            push_check(checks, id, true, title, ok_message, None);
            true
        }
        Err(error) => {
            let detail = error.details();
            let message = text(&detail, "message");
            let message = if message.is_empty() {
                normalize_text(&Value::String(error.message.clone()))
            } else {
                message
            };
            push_check(checks, id, false, title, message, Some(detail));
            false
        }
    }
}

/// `handleSpotifySetupDiagnostics()`。
pub async fn handle_setup_diagnostics<I: SpotifyWebIo + ?Sized>(
    io: &I,
    ctx: &SpotifyContext,
    gate: &DiagnosticsGate,
) -> Value {
    let status = &ctx.status;
    let oauth_configured = truthy(status, "oauthConfigured");
    let client_id = text(status, "clientId");
    let client_id_valid = truthy(status, "clientIdValid");
    let redirect_uri = text(status, "redirectUri");
    let redirect_valid = truthy(status, "redirectValid");
    let has_token = ctx.logged_in();
    let partner = json!({
        "channel": "web-api",
        "lastError": "",
        "retiredQueries": [],
    });
    let mut checks: Vec<Value> = Vec::new();

    // 冷却期内一次上游都不打：自检会连打三个接口，被限流时跑一遍只会延长窗口。
    if gate.rate_limited {
        let message = rate_limit_message(gate.retry_after_seconds);
        return json!({
            "provider": "spotify",
            "ok": false,
            "ready": false,
            "loggedIn": has_token,
            "configured": oauth_configured,
            "clientId": client_id,
            "clientIdValid": client_id_valid,
            "redirectUri": redirect_uri,
            "redirectValid": redirect_valid,
            "nickname": "",
            "product": "unknown",
            "checks": [],
            "channel": "web-api",
            "partner": partner,
            "rateLimited": true,
            "retryAfterSeconds": gate.retry_after_seconds,
            "currentStep": if !oauth_configured { 1 } else if has_token { 4 } else { 3 },
            "message": message,
        });
    }

    push_check(
        &mut checks,
        "client",
        !client_id.is_empty() && client_id_valid,
        "Client ID",
        if !client_id.is_empty() && client_id_valid {
            "Client ID 格式有效并已安全保存在本机。"
        } else {
            "请粘贴 Spotify Dashboard 中的 Client ID。"
        },
        None,
    );
    push_check(
        &mut checks,
        "redirect",
        redirect_valid,
        "回调地址",
        if redirect_valid {
            "回调地址符合 Spotify 的 127.0.0.1 精确匹配规则。"
        } else {
            "回调必须使用 Mineradio 显示的 127.0.0.1 地址。"
        },
        Some(json!({ "redirectUri": redirect_uri })),
    );
    push_check(
        &mut checks,
        "token",
        has_token,
        "OAuth 授权",
        if has_token {
            "已取得并保存 PKCE 用户授权。"
        } else {
            "尚未从 Spotify 收到用户授权。"
        },
        None,
    );

    let mut profile: Option<Value> = None;
    let mut profile_detail: Option<Value> = None;
    let mut rate_limited = false;
    if has_token {
        let request = SpotifyGet {
            path: "/v1/me".to_string(),
            params: Vec::new(),
            timeout_ms: 9000,
        };
        match io.get(&request).await {
            Ok(value) => {
                let label = display_label(&value);
                push_check(
                    &mut checks,
                    "profile",
                    true,
                    "账号验证",
                    format!("已通过 Spotify /me 验证：{label}。"),
                    None,
                );
                profile = Some(value);
            }
            Err(error) => {
                let detail = error.details();
                let limited = spotify_auth::is_rate_limited(&error.to_js_error())
                    || detail
                        .get("statusCode")
                        .map(crate::js::js_number)
                        .unwrap_or(0.0)
                        == 429.0
                    || error_flag(&detail, "quotaExceeded");
                if limited {
                    rate_limited = true;
                }
                let message = text(&detail, "message");
                let message = if message.is_empty() {
                    normalize_text(&Value::String(error.message.clone()))
                } else {
                    message
                };
                push_check(
                    &mut checks,
                    "profile",
                    false,
                    "账号验证",
                    message,
                    Some(detail.clone()),
                );
                profile_detail = Some(detail);
            }
        }
    } else {
        push_check(
            &mut checks,
            "profile",
            false,
            "账号验证",
            "完成 OAuth 授权后由 Mineradio 自动验证。",
            None,
        );
    }

    let missing_read_scopes: Vec<&str> = REQUIRED_READ_SCOPES
        .iter()
        .copied()
        .filter(|scope| !ctx.has_scope(scope))
        .collect();
    let scopes_ok = profile.is_some() && missing_read_scopes.is_empty();
    let scopes_message = if profile.is_none() {
        "等待账号验证。".to_string()
    } else if missing_read_scopes.is_empty() {
        "账号方案、喜欢歌曲和私人歌单权限齐全。".to_string()
    } else {
        format!("缺少权限：{}，请重新授权。", missing_read_scopes.join(", "))
    };
    push_check(
        &mut checks,
        "scopes",
        scopes_ok,
        "权限范围",
        scopes_message,
        Some(json!({ "missingScopes": missing_read_scopes })),
    );

    let mut library_ready = false;
    let mut playlists_ready = false;
    if rate_limited {
        push_check(
            &mut checks,
            "library",
            false,
            "喜欢歌曲",
            "Spotify 正在限流，稍后自动重试。",
            None,
        );
        push_check(
            &mut checks,
            "playlists",
            false,
            "歌单接口",
            "Spotify 正在限流，稍后自动重试。",
            None,
        );
    } else if profile.is_some() && missing_read_scopes.is_empty() {
        let market = ctx.market();
        library_ready = probe(
            io,
            &mut checks,
            SpotifyGet {
                path: "/v1/me/tracks".to_string(),
                params: vec![
                    ("limit".to_string(), "1".to_string()),
                    ("offset".to_string(), "0".to_string()),
                    ("market".to_string(), market),
                ],
                timeout_ms: 9000,
            },
            "library",
            "喜欢歌曲",
            "Liked Songs 接口已接通。",
        )
        .await;
        playlists_ready = probe(
            io,
            &mut checks,
            SpotifyGet {
                path: "/v1/me/playlists".to_string(),
                params: vec![
                    ("limit".to_string(), "1".to_string()),
                    ("offset".to_string(), "0".to_string()),
                ],
                timeout_ms: 9000,
            },
            "playlists",
            "歌单接口",
            "个人歌单接口已接通。",
        )
        .await;
    } else {
        push_check(
            &mut checks,
            "library",
            false,
            "喜欢歌曲",
            "权限验证通过后自动检测。",
            None,
        );
        push_check(
            &mut checks,
            "playlists",
            false,
            "歌单接口",
            "权限验证通过后自动检测。",
            None,
        );
    }

    // 探针返回 429 时，冷却已经开了一层；把 gate 升级成 true 才能和 JS 的 gateAfter 对齐。
    if rate_limited && gate.retry_after_seconds <= 0.0 {
        // JS 的默认下限在 RateLimitState 里（退避至少 60 秒），这里只给消息用的近似值。
        rate_limited = true;
    }
    let retry_after_seconds = if rate_limited {
        gate.retry_after_seconds.max(60.0)
    } else {
        0.0
    };

    let ready =
        profile.is_some() && missing_read_scopes.is_empty() && library_ready && playlists_ready;
    let nickname = profile.as_ref().map(display_label).unwrap_or_default();
    let product = profile
        .as_ref()
        .and_then(|value| field(value, "product"))
        .map(normalize_text)
        .map(|value| value.to_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let logged_in = profile.is_some() || (rate_limited && has_token);
    let current_step = if !oauth_configured {
        1
    } else if !has_token {
        3
    } else if ready {
        4
    } else {
        3
    };
    let message = if ready {
        "Spotify 账号、喜欢歌曲和歌单接口均已接通。".to_string()
    } else if rate_limited {
        rate_limit_message(retry_after_seconds)
    } else {
        profile_detail
            .as_ref()
            .map(|detail| text(detail, "message"))
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| "按当前步骤继续，Mineradio 会在每一步自动检测。".to_string())
    };

    json!({
        "provider": "spotify",
        "ok": ready,
        "ready": ready,
        "loggedIn": logged_in,
        "configured": oauth_configured,
        "clientId": client_id,
        "clientIdValid": client_id_valid,
        "redirectUri": redirect_uri,
        "redirectValid": redirect_valid,
        "nickname": nickname,
        "product": product,
        "checks": checks,
        "channel": "web-api",
        "partner": partner,
        "rateLimited": rate_limited,
        "retryAfterSeconds": retry_after_seconds,
        "currentStep": current_step,
        "message": message,
    })
}

/// `normalizeText(profile.display_name || profile.id)`，都没有时给 "Spotify"。
fn display_label(profile: &Value) -> String {
    for key in ["display_name", "id"] {
        if let Some(value) = field(profile, key) {
            if crate::js::js_truthy(value) {
                let label = normalize_text(value);
                if !label.is_empty() {
                    return label;
                }
            }
        }
    }
    "Spotify".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spotify_extra::SpotifyApiError;

    struct Offline;

    impl SpotifyWebIo for Offline {
        async fn get(&self, _request: &SpotifyGet) -> Result<Value, SpotifyApiError> {
            Err(SpotifyApiError::new("offline"))
        }

        async fn send(
            &self,
            _request: &crate::spotify_extra::SpotifyWrite,
        ) -> Result<Value, SpotifyApiError> {
            Err(SpotifyApiError::new("offline"))
        }
    }

    fn context(status: Value) -> SpotifyContext {
        SpotifyContext {
            status,
            profile: json!({}),
            scopes: Vec::new(),
            now_ms: 0.0,
        }
    }

    #[tokio::test]
    async fn diagnostics_without_token_reports_three_local_checks() {
        let ctx = context(json!({
            "oauthConfigured": true,
            "clientId": "abc123",
            "clientIdValid": true,
            "redirectUri": "http://127.0.0.1:43879/callback",
            "redirectValid": true,
            "loggedIn": false,
        }));
        let body = handle_setup_diagnostics(&Offline, &ctx, &DiagnosticsGate::default()).await;
        assert_eq!(body["provider"], json!("spotify"));
        assert_eq!(body["ok"], json!(false));
        assert_eq!(body["ready"], json!(false));
        assert_eq!(body["currentStep"], json!(3));
        assert_eq!(body["channel"], json!("web-api"));
        assert_eq!(body["checks"].as_array().unwrap().len(), 7);
        assert_eq!(body["checks"][0]["id"], json!("client"));
        assert_eq!(body["checks"][0]["ok"], json!(true));
        assert_eq!(body["checks"][3]["id"], json!("profile"));
        assert_eq!(body["checks"][3]["ok"], json!(false));
        assert_eq!(body["partner"]["retiredQueries"], json!([]));
    }

    #[tokio::test]
    async fn diagnostics_is_short_circuited_during_rate_limit() {
        let ctx = context(json!({
            "oauthConfigured": false,
            "clientId": "",
            "clientIdValid": false,
            "redirectUri": "",
            "redirectValid": false,
            "loggedIn": true,
        }));
        let gate = DiagnosticsGate::new(true, 90.0);
        let body = handle_setup_diagnostics(&Offline, &ctx, &gate).await;
        assert_eq!(body["checks"], json!([]));
        assert_eq!(body["ok"], json!(false));
        assert_eq!(body["rateLimited"], json!(true));
        assert_eq!(body["retryAfterSeconds"], json!(90.0));
        assert_eq!(body["currentStep"], json!(1));
        assert_eq!(
            body["message"],
            json!("Spotify 接口正在限流，约 2 分钟后自动重试；授权本身没有问题。")
        );
    }
}
