//! `server/spotify-api.js` 的第二层：OAuth 配置折叠、授权 / 令牌请求的**纯**构造，
//! 以及 429 冷却状态机。
//!
//! 与 [`crate::spotify_mapping`] 的分工：那边只管「上游 JSON → 应用内结构」的确定性变换，
//! 这边管「本地配置 / 环境变量 → OAuth 参数」和「一次 429 → 下一次调用该不该发」的判定。
//!
//! **网络与文件仍然留宿主**：`requestSpotifyToken` / `refreshSpotifyUserToken` /
//! `getSpotifyUserAccessToken` 要发 HTTPS 请求、读写 `.spotify-token.json`，这些属于
//! 宿主职责（同 `kugou-api` 的 `handle*` 与 `qishui-api` 的客户端桥）。这里只提供
//! 它们需要的入参构造与状态推进，调用方拿到 [`RateLimitState`] 后自己持有。
//!
//! 三处容易搬错的地方：
//!
//! 1. **`firstEnv` 会先压空白再 trim**：`normalizeText(process.env[key])`，所以
//!    `SPOTIFY_CLIENT_ID='  '` 视同未设置，而不是一个两空格的 Client ID。
//! 2. **`Object.assign({client_id}, bodyParams)` 的键序**：`client_id` 永远在第一个，
//!    `bodyParams` 里若也有 `client_id` 则**只换值不换位置**。Rust 侧用有序 `Vec` 复刻。
//! 3. **`URLSearchParams` 的编码是 form-urlencoded**：空格写 `+`、`~` 写 `%7E`，
//!    与 `encodeURIComponent` 不同。`authorize_url` 与 `token_body` 都走这套。

use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use url::form_urlencoded;
use url::Url;

use crate::js::{js_number, js_number_to_string, js_round, js_string, js_truthy, num};
use crate::qishui_auth::Rng;
use crate::spotify_mapping::{
    error_details, inspect_redirect_uri, normalize_scopes, normalize_text, unique_list,
};

/// Folia 内置的公开桌面客户端（PKCE，无 secret）。
pub const DEFAULT_CLIENT_ID: &str = "65b708073fc0480ea92a077233ca87bd";
/// 与内置 Client ID 一起登记的回调地址。
pub const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:5588/login";
/// `DEFAULT_SPOTIFY_MARKET` 的兜底值。
pub const DEFAULT_MARKET: &str = "US";
/// `DEFAULT_SPOTIFY_SCOPES`，顺序即授权页上的顺序。
pub const DEFAULT_SCOPES: [&str; 8] = [
    "user-read-private",
    "playlist-read-private",
    "playlist-read-collaborative",
    "user-library-read",
    "user-library-modify",
    "user-top-read",
    "playlist-modify-private",
    "playlist-modify-public",
];

/// `base64Url(buffer)`：`+/` 换 `-_`，去掉尾部 `=`。
///
/// PKCE 的 `code_verifier` 与 `code_challenge` 都必须是这个字母表 —— 用标准 base64 会被
/// Spotify 以 `invalid_request` 拒掉，而且错误里不会说"你用了错的字母表"。
fn base64_url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// `createSpotifyPkcePair()`。
///
/// `code_verifier` = 48 字节随机数的 base64url（64 字符，落在 RFC 7636 的 43–128 内）；
/// `code_challenge` = 它自己的 SHA-256 再 base64url（S256）。
pub fn pkce_pair(rng: &dyn Rng) -> Value {
    let verifier = base64_url(&rng.bytes(48));
    let digest = Sha256::digest(verifier.as_bytes());
    json!({
        "codeVerifier": verifier,
        "codeChallenge": base64_url(&digest),
    })
}

/// `crypto.randomBytes(16).toString('hex')`：32 位小写十六进制。
pub fn oauth_state(rng: &dyn Rng) -> String {
    rng.bytes(16)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// 冷却下限：短于这个值的退避会被滚动窗口立刻再撞一次。
pub const RATE_LIMIT_MIN_COOLDOWN_MS: f64 = 20_000.0;
/// 冷却上限：30 分钟。固定上限会变成「每 N 分钟撞一次墙」的永动循环，所以连续 429 指数退避。
pub const RATE_LIMIT_MAX_COOLDOWN_MS: f64 = 30.0 * 60.0 * 1000.0;

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

fn number_or_zero(value: Option<&Value>) -> f64 {
    match value.map(js_number) {
        Some(number) if number.is_finite() => number,
        _ => 0.0,
    }
}

/// `firstEnv(keys)`：按顺序取第一个「压空白 + trim 后非空」的环境变量。
pub fn first_env(env: &Value, keys: &[&str]) -> String {
    for key in keys {
        let value = normalize_text(field(env, key).unwrap_or(&Value::Null));
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

/// `DEFAULT_SPOTIFY_SCOPES` 的 `Value` 形态，省得调用方每次自己拼数组。
pub fn default_scopes_value() -> Value {
    Value::Array(
        DEFAULT_SCOPES
            .iter()
            .map(|scope| Value::from(*scope))
            .collect(),
    )
}

/// `getSpotifyOAuthConfig()` 去掉文件 I/O 之后的部分。
///
/// `env` 是一个普通对象（键为环境变量名，值同 `process.env`）；`file_config` 是
/// [`crate::spotify_mapping::normalize_file_config`] 的输出。两者都由宿主传入，
/// 所以这层不碰 `fs`、也不读 `process.env` 之外的任何东西。
///
/// `staleCustomClient` 的判定是这段逻辑里唯一有「业务判断」的地方：旧版 Mineradio 会把
/// 用户自己的 Client ID 和旧的 `43879/callback` 一起存下来，后来一次保存又把它跟内置的
/// `5588/login` 拼在一起 —— 这个组合 Spotify 一定会以 `redirect_uri: Not matching
/// configuration` 拒绝，不可能是用户想要的配置，所以回落到内置客户端。
pub fn oauth_config(env: &Value, file_config: &Value) -> Value {
    let env_client_id = first_env(env, &["SPOTIFY_CLIENT_ID", "MINERADIO_SPOTIFY_CLIENT_ID"]);
    let env_client_secret = first_env(
        env,
        &["SPOTIFY_CLIENT_SECRET", "MINERADIO_SPOTIFY_CLIENT_SECRET"],
    );
    let env_redirect_uri = first_env(
        env,
        &["SPOTIFY_REDIRECT_URI", "MINERADIO_SPOTIFY_REDIRECT_URI"],
    );
    let env_scopes = normalize_scopes(&Value::String(first_env(
        env,
        &[
            "SPOTIFY_SCOPES",
            "SPOTIFY_SCOPE",
            "MINERADIO_SPOTIFY_SCOPES",
        ],
    )));

    let file_client_id = normalize_text(field(file_config, "clientId").unwrap_or(&Value::Null));
    let file_redirect_uri =
        normalize_text(field(file_config, "redirectUri").unwrap_or(&Value::Null));
    let stale_custom_client = !file_client_id.is_empty()
        && file_client_id != DEFAULT_CLIENT_ID
        && (file_redirect_uri.is_empty() || file_redirect_uri == DEFAULT_REDIRECT_URI);

    let client_id = if !env_client_id.is_empty() {
        env_client_id.clone()
    } else if stale_custom_client {
        DEFAULT_CLIENT_ID.to_string()
    } else if !file_client_id.is_empty() {
        file_client_id.clone()
    } else {
        DEFAULT_CLIENT_ID.to_string()
    };
    // Desktop PKCE 不能依赖打进安装包或用户 JSON 里的 secret：只接受后端控制的环境变量。
    let client_secret = env_client_secret.clone();

    let redirect_uri = if !env_redirect_uri.is_empty() {
        env_redirect_uri.clone()
    } else if stale_custom_client {
        DEFAULT_REDIRECT_URI.to_string()
    } else if !file_redirect_uri.is_empty() {
        file_redirect_uri.clone()
    } else {
        DEFAULT_REDIRECT_URI.to_string()
    };

    // Mineradio 自己发起授权，所以默认 scope 永远带上；用户配的追加在后。
    let configured_scopes = if !env_scopes.is_empty() {
        Value::Array(env_scopes.iter().map(|s| Value::from(s.as_str())).collect())
    } else {
        field(file_config, "scopes").cloned().unwrap_or(Value::Null)
    };
    let mut joined = DEFAULT_SCOPES
        .iter()
        .map(|scope| Value::from(*scope))
        .collect::<Vec<_>>();
    if let Some(extra) = configured_scopes.as_array() {
        joined.extend(extra.iter().cloned());
    }
    let scopes = unique_list(&Value::Array(joined));

    let market = {
        let from_env = first_env(env, &["SPOTIFY_MARKET", "MINERADIO_SPOTIFY_MARKET"]);
        if !from_env.is_empty() {
            from_env
        } else {
            let from_file = normalize_text(field(file_config, "market").unwrap_or(&Value::Null));
            if !from_file.is_empty() {
                from_file
            } else {
                DEFAULT_MARKET.to_string()
            }
        }
    }
    .to_uppercase();

    let client_id_valid =
        crate::spotify_mapping::client_id_looks_valid(&Value::String(client_id.clone()));
    let redirect_check =
        inspect_redirect_uri(&Value::String(redirect_uri.clone()), DEFAULT_REDIRECT_URI);
    let redirect_valid = field(&redirect_check, "ok").map(js_truthy).unwrap_or(false);

    let mut missing: Vec<Value> = Vec::new();
    if client_id.is_empty() || !client_id_valid {
        missing.push(Value::from("SPOTIFY_CLIENT_ID"));
    }
    if !redirect_valid {
        missing.push(Value::from("SPOTIFY_REDIRECT_URI"));
    }

    let file_source = normalize_text(field(file_config, "source").unwrap_or(&Value::Null));
    let config_source = if !env_client_id.is_empty()
        || !env_client_secret.is_empty()
        || !env_redirect_uri.is_empty()
        || !env_scopes.is_empty()
    {
        "env".to_string()
    } else if stale_custom_client {
        "bundled-fallback".to_string()
    } else if !file_source.is_empty() {
        file_source
    } else {
        "bundled".to_string()
    };

    let scope_line = scopes.join(" ");
    json!({
        "provider": "spotify",
        "configured": missing.is_empty() && client_id_valid && redirect_valid,
        "clientId": client_id,
        "clientIdBundled": env_client_id.is_empty() && (file_client_id.is_empty() || stale_custom_client),
        "clientSecret": client_secret,
        "redirectUri": redirect_uri,
        "clientIdValid": client_id_valid,
        "redirectValid": redirect_valid,
        "redirectCheck": redirect_check,
        "scopes": scopes,
        "scope": scope_line,
        "market": market,
        "credentialsFile": normalize_text(field(file_config, "file").unwrap_or(&Value::Null)),
        "configSource": config_source,
        "ignoredCustomClient": stale_custom_client,
        "missing": missing,
    })
}

/// `buildSpotifyOAuthAuthorizeUrl(options)`：拼授权页地址。
///
/// `accounts_base` 对应模块顶层的 `SPOTIFY_ACCOUNTS_BASE`（可被环境变量覆盖，
/// 去掉尾部斜杠后的形态），由宿主传入。
pub fn authorize_url(
    accounts_base: &str,
    config: &Value,
    options: &Value,
) -> Result<String, Value> {
    if !field(config, "configured").map(js_truthy).unwrap_or(false) {
        return Err(json!({
            "code": "SPOTIFY_OAUTH_NOT_CONFIGURED",
            "missing": field(config, "missing").cloned().unwrap_or_else(|| json!([])),
        }));
    }
    let code_challenge = normalize_text(
        field(options, "codeChallenge")
            .or_else(|| field(options, "code_challenge"))
            .unwrap_or(&Value::Null),
    );
    if code_challenge.is_empty() {
        // 与 `MISSING` 的其它错误保持同一形状：`missing` 一律是数组，宿主不用判 null。
        return Err(json!({ "code": "SPOTIFY_PKCE_CHALLENGE_REQUIRED", "missing": [] }));
    }
    let redirect_uri = {
        let explicit = normalize_text(field(options, "redirectUri").unwrap_or(&Value::Null));
        if !explicit.is_empty() {
            explicit
        } else {
            normalize_text(field(config, "redirectUri").unwrap_or(&Value::Null))
        }
    };
    let scope = {
        let explicit = normalize_text(field(options, "scope").unwrap_or(&Value::Null));
        if !explicit.is_empty() {
            explicit
        } else {
            let from_config = normalize_text(field(config, "scope").unwrap_or(&Value::Null));
            if !from_config.is_empty() {
                from_config
            } else {
                DEFAULT_SCOPES.join(" ")
            }
        }
    };

    let base = format!("{}/", accounts_base.trim_end_matches('/'));
    let mut url =
        Url::parse(&base).map_err(|_| json!({ "code": "SPOTIFY_ACCOUNTS_BASE_INVALID" }))?;
    url = url
        .join("authorize")
        .map_err(|_| json!({ "code": "SPOTIFY_ACCOUNTS_BASE_INVALID" }))?;

    let client_id = normalize_text(field(config, "clientId").unwrap_or(&Value::Null));
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("client_id", &client_id);
        pairs.append_pair("response_type", "code");
        pairs.append_pair("redirect_uri", &redirect_uri);
        pairs.append_pair("code_challenge_method", "S256");
        pairs.append_pair("code_challenge", &code_challenge);
        pairs.append_pair("scope", &scope);
        if let Some(state) = field(options, "state").filter(|value| js_truthy(value)) {
            pairs.append_pair("state", &js_string(state));
        }
        if field(options, "showDialog").map(js_truthy).unwrap_or(false) {
            pairs.append_pair("show_dialog", "true");
        }
    }
    Ok(url.to_string())
}

/// `Object.assign({ client_id }, bodyParams)` + `URLSearchParams.toString()`。
///
/// 返回 ok 时是一个可以直接写进请求体的字符串；`client_id` 缺失时返回
/// `{"code":"SPOTIFY_CLIENT_ID_REQUIRED","missing":[..]}`。
pub fn token_body(config: &Value, params: &Value) -> Result<String, Value> {
    let client_id = normalize_text(field(config, "clientId").unwrap_or(&Value::Null));
    if client_id.is_empty() {
        return Err(json!({
            "code": "SPOTIFY_CLIENT_ID_REQUIRED",
            "missing": ["SPOTIFY_CLIENT_ID"],
        }));
    }
    // 键序：client_id 先占位，后续同名键只换值不换位置 —— 与 `Object.assign` 一致。
    let mut entries: Vec<(String, Value)> = vec![("client_id".to_string(), Value::from(client_id))];
    if let Some(map) = params.as_object() {
        for (key, value) in map {
            if let Some(slot) = entries.iter_mut().find(|(name, _)| name == key) {
                slot.1 = value.clone();
            } else {
                entries.push((key.clone(), value.clone()));
            }
        }
    }
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for (key, value) in &entries {
        serializer.append_pair(key, &js_string(value));
    }
    Ok(serializer.finish())
}

/// `spotifyInvalidGrant(err)`：令牌端点回了 `invalid_grant` 说明 refresh token 已作废，
/// 必须让用户重新授权，而不是继续重试。
pub fn invalid_grant(err: &Value) -> bool {
    let body = match field(err, "body") {
        Some(value) if js_truthy(value) => js_string(value),
        _ => String::new(),
    };
    if body.is_empty() {
        return false;
    }
    let parsed: Value = match serde_json::from_str(&body) {
        Ok(value) => value,
        Err(_) => return false,
    };
    normalize_text(field(&parsed, "error").unwrap_or(&Value::Null)).to_lowercase()
        == "invalid_grant"
}

/// `Math.max(60, Number(json.expires_in) || 3600)`：令牌有效期下限一分钟。
pub fn token_expires_in(json: &Value) -> f64 {
    let raw = number_or_zero(field(json, "expires_in"));
    let value = if raw == 0.0 { 3600.0 } else { raw };
    value.max(60.0)
}

/// 429 冷却状态。
///
/// 全局一份（配额是应用级的），但这里做成值类型：宿主持有一个实例，跨请求复用即可。
#[derive(Clone, Debug, Default)]
pub struct RateLimitState {
    pub until: f64,
    pub seconds: f64,
    pub message: String,
    pub strikes: f64,
}

impl RateLimitState {
    pub fn new() -> Self {
        Self::default()
    }

    /// `spotifyRateLimitRemainingMs(now)`：剩余冷却毫秒，已过期给 0。
    pub fn remaining_ms(&self, now: f64) -> f64 {
        let until = if self.until.is_finite() {
            self.until
        } else {
            0.0
        };
        let left = until - now;
        if left > 0.0 {
            left
        } else {
            0.0
        }
    }

    /// `spotifyRateLimitSnapshot(now)`。
    pub fn snapshot(&self, now: f64) -> Value {
        let left_ms = self.remaining_ms(now);
        if left_ms > 0.0 {
            json!({
                "rateLimited": true,
                "retryAfterSeconds": num(1f64.max((left_ms / 1000.0).ceil())),
                "message": self.message,
            })
        } else {
            json!({
                "rateLimited": false,
                "retryAfterSeconds": 0,
                "message": "",
            })
        }
    }

    /// `spotifyRateLimitGate()`：pathfinder 可用时不看冷却，两条通道的配额互不相干。
    pub fn gate(&self, partner_usable: bool, now: f64) -> Value {
        if partner_usable {
            return json!({ "rateLimited": false, "retryAfterSeconds": 0, "message": "" });
        }
        self.snapshot(now)
    }

    /// 清空状态（`resetSpotifyRateLimit`）。
    pub fn reset(&mut self) {
        self.until = 0.0;
        self.seconds = 0.0;
        self.message.clear();
        self.strikes = 0.0;
    }

    /// 一次成功的上游调用证明配额恢复，退避档位归零。
    pub fn note_success(&mut self) {
        if self.strikes == 0.0 && self.until == 0.0 {
            return;
        }
        self.reset();
    }

    /// `noteSpotifyRateLimit(err)`：只有 429 / QUOTA_EXCEEDED 才开冷却。
    ///
    /// 返回推进后的快照，以及**需要宿主打印**的日志行（没有开冷却时为 `None`）。
    /// `now` 由调用方给，测试才能钉住时间。
    pub fn note_rate_limit(&mut self, err: &Value, now: f64) -> (Value, Option<String>) {
        let detail = error_details(err);
        let status = number_or_zero(field(&detail, "statusCode"));
        let quota_exceeded = field(&detail, "quotaExceeded")
            .map(js_truthy)
            .unwrap_or(false);
        if status != 429.0 && !quota_exceeded {
            return (self.snapshot(now), None);
        }

        let wait_ms = number_or_zero(field(err, "retryAfterMs"))
            .max(number_or_zero(field(&detail, "retryAfterSeconds")) * 1000.0)
            .max(0.0);
        let base_ms = wait_ms.clamp(RATE_LIMIT_MIN_COOLDOWN_MS, RATE_LIMIT_MAX_COOLDOWN_MS);
        let strikes = if self.strikes.is_finite() {
            self.strikes
        } else {
            0.0
        } + 1.0;
        // QUOTA_EXCEEDED 是开发模式的滚动配额（按小时/天），短退避毫无意义：直接半小时。
        let cooldown_ms = if quota_exceeded {
            RATE_LIMIT_MAX_COOLDOWN_MS
        } else {
            (base_ms * 2f64.powi((strikes - 1.0) as i32)).min(RATE_LIMIT_MAX_COOLDOWN_MS)
        };
        self.until = now + cooldown_ms;
        self.seconds = (cooldown_ms / 1000.0).ceil();
        self.message = normalize_text(field(&detail, "message").unwrap_or(&Value::Null));
        self.strikes = strikes;

        let detail_code = normalize_text(field(&detail, "error").unwrap_or(&Value::Null));
        let mut line = format!(
            "[SpotifyRateLimit] 429 retry-after={}s cooldown={}s strikes={} channel={} reason={} code={}",
            js_number_to_string(js_round(wait_ms / 1000.0)),
            js_number_to_string(js_round(cooldown_ms / 1000.0)),
            js_number_to_string(strikes),
            non_empty_or_dash(field(&detail, "channel")),
            non_empty_or_dash(field(&detail, "spotifyApiReason")),
            if detail_code.is_empty() || detail_code == "[object Object]" {
                "-".to_string()
            } else {
                detail_code
            },
        );
        if let Some(partner) = field(&detail, "partnerFailure").filter(|value| js_truthy(value)) {
            line.push_str(&format!(" partner={}", normalize_text(partner)));
        }
        (self.snapshot(now), Some(line))
    }

    /// `spotifyRateLimitError()`：形状与真实 429 一致，上层不用另开分支。
    pub fn rate_limit_error(&self, now: f64) -> Value {
        let snapshot = self.snapshot(now);
        let message = normalize_text(field(&snapshot, "message").unwrap_or(&Value::Null));
        let message = if message.is_empty() {
            "Spotify rate limit in effect".to_string()
        } else {
            message
        };
        let retry_seconds = number_or_zero(field(&snapshot, "retryAfterSeconds"));
        json!({
            "code": "SPOTIFY_RATE_LIMITED",
            "statusCode": 429,
            "rateLimited": true,
            "retryAfterMs": num(retry_seconds * 1000.0),
            "body": format!(
                "{{\"error\":{{\"status\":429,\"message\":{}}}}}",
                serde_json::to_string(&message).unwrap_or_else(|_| "\"\"".to_string())
            ),
            "message": "SPOTIFY_RATE_LIMITED",
        })
    }

    /// `assertSpotifyUpstreamAllowed()`：冷却期内返回要抛的错误，否则 `None`。
    pub fn assert_allowed(&self, now: f64) -> Option<Value> {
        if self.remaining_ms(now) > 0.0 {
            Some(self.rate_limit_error(now))
        } else {
            None
        }
    }
}

fn non_empty_or_dash(value: Option<&Value>) -> String {
    let text = normalize_text(value.unwrap_or(&Value::Null));
    if text.is_empty() {
        "-".to_string()
    } else {
        text
    }
}

/// `spotifyRateLimitedError(err)`。
pub fn is_rate_limited(err: &Value) -> bool {
    if err.is_null() {
        return false;
    }
    if field(err, "rateLimited").map(js_truthy).unwrap_or(false) {
        return true;
    }
    number_or_zero(field(err, "statusCode")) == 429.0
}

/// `spotifyTransientError(err)`：5xx 与一组可重试的网络错误码。
pub fn is_transient(err: &Value) -> bool {
    let status = number_or_zero(field(err, "statusCode"));
    if status == 500.0 || status == 502.0 || status == 503.0 {
        return true;
    }
    let raw = match field(err, "code").filter(|value| js_truthy(value)) {
        Some(value) => js_string(value),
        None => match field(err, "message") {
            Some(value) => js_string(value),
            None => String::new(),
        },
    };
    let lower = raw.to_lowercase();
    [
        "spotify_request_timeout",
        "econnreset",
        "econnrefused",
        "eai_again",
        "enetunreach",
        "etimedout",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(pairs: &[(&str, Value)]) -> Value {
        let mut map = serde_json::Map::new();
        for (key, value) in pairs {
            map.insert((*key).to_string(), value.clone());
        }
        Value::Object(map)
    }

    #[test]
    fn first_env_skips_blank_values() {
        let env = object(&[
            ("A", Value::from("   ")),
            ("B", Value::from("  hello \n world ")),
        ]);
        assert_eq!(first_env(&env, &["A", "B"]), "hello world");
        assert_eq!(first_env(&env, &["C"]), "");
    }

    #[test]
    fn stale_custom_client_falls_back_to_bundled() {
        let file = json!({
            "clientId": "myownclientid1234",
            "redirectUri": DEFAULT_REDIRECT_URI,
            "scopes": [],
            "market": "",
            "file": "/tmp/x.json",
            "source": "file",
        });
        let config = oauth_config(&json!({}), &file);
        assert_eq!(config["clientId"], DEFAULT_CLIENT_ID);
        assert_eq!(config["ignoredCustomClient"], true);
        assert_eq!(config["configSource"], "bundled-fallback");
    }

    #[test]
    fn custom_client_with_custom_redirect_is_honored() {
        let file = json!({
            "clientId": "myownclientid1234",
            "redirectUri": "http://127.0.0.1:43879/callback",
            "scopes": [],
            "market": "gb",
            "file": "/tmp/x.json",
            "source": "file",
        });
        let config = oauth_config(&json!({}), &file);
        assert_eq!(config["clientId"], "myownclientid1234");
        assert_eq!(config["ignoredCustomClient"], false);
        assert_eq!(config["market"], "GB");
    }

    #[test]
    fn authorize_url_encodes_redirect_uri_and_scope() {
        let config = json!({
            "configured": true,
            "clientId": DEFAULT_CLIENT_ID,
            "redirectUri": DEFAULT_REDIRECT_URI,
            "scope": "user-read-private playlist-read-private",
            "missing": [],
        });
        let url = authorize_url(
            "https://accounts.spotify.com",
            &config,
            &json!({ "codeChallenge": "abc 123", "state": 7, "showDialog": true }),
        )
        .expect("url");
        assert!(url.starts_with("https://accounts.spotify.com/authorize?"));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A5588%2Flogin"));
        assert!(url.contains("scope=user-read-private+playlist-read-private"));
        assert!(url.contains("code_challenge=abc+123"));
        assert!(url.contains("state=7"));
        assert!(url.contains("show_dialog=true"));
    }

    #[test]
    fn authorize_url_requires_pkce() {
        let config = json!({ "configured": true, "clientId": DEFAULT_CLIENT_ID, "missing": [] });
        let err = authorize_url("https://accounts.spotify.com", &config, &json!({}))
            .expect_err("missing challenge");
        assert_eq!(err["code"], "SPOTIFY_PKCE_CHALLENGE_REQUIRED");
    }

    #[test]
    fn token_body_keeps_client_id_first_and_encodes_space_as_plus() {
        let config = json!({ "clientId": "abc" });
        let body = token_body(
            &config,
            &json!({ "grant_type": "authorization_code", "code": "a b~c", "code_verifier": "v" }),
        )
        .expect("body");
        assert_eq!(
            body,
            "client_id=abc&grant_type=authorization_code&code=a+b%7Ec&code_verifier=v"
        );
    }

    #[test]
    fn token_body_overwrites_client_id_without_moving_it() {
        let config = json!({ "clientId": "abc" });
        let body = token_body(
            &config,
            &json!({ "client_id": "zzz", "grant_type": "refresh_token" }),
        )
        .expect("body");
        assert_eq!(body, "client_id=zzz&grant_type=refresh_token");
    }

    #[test]
    fn invalid_grant_only_matches_the_exact_error() {
        assert!(invalid_grant(
            &json!({ "body": "{\"error\":\"invalid_grant\"}" })
        ));
        assert!(!invalid_grant(
            &json!({ "body": "{\"error\":\"invalid_client\"}" })
        ));
        assert!(!invalid_grant(&json!({ "body": "not json" })));
    }

    #[test]
    fn token_expires_in_has_minute_floor() {
        assert_eq!(token_expires_in(&json!({ "expires_in": 3600 })), 3600.0);
        assert_eq!(token_expires_in(&json!({ "expires_in": 5 })), 60.0);
        assert_eq!(token_expires_in(&json!({})), 3600.0);
    }

    #[test]
    fn first_429_opens_a_minimum_window() {
        let mut state = RateLimitState::new();
        let err = json!({ "statusCode": 429, "retryAfter": "0", "body": "" });
        let (snapshot, line) = state.note_rate_limit(&err, 1_000.0);
        assert_eq!(snapshot["rateLimited"], true);
        // 20s 下限，strikes=1 → 20s。
        assert_eq!(state.until, 21_000.0);
        assert_eq!(state.strikes, 1.0);
        assert!(line.unwrap().contains("cooldown=20s strikes=1"));
    }

    #[test]
    fn consecutive_429_doubles_until_the_cap() {
        let mut state = RateLimitState::new();
        let err = json!({ "statusCode": 429, "retryAfter": "30", "body": "" });
        state.note_rate_limit(&err, 0.0);
        assert_eq!(state.seconds, 30.0);
        state.until = 0.0;
        state.note_rate_limit(&err, 0.0);
        assert_eq!(state.seconds, 60.0);
        state.until = 0.0;
        state.note_rate_limit(&err, 0.0);
        assert_eq!(state.seconds, 120.0);
    }

    #[test]
    fn quota_exceeded_jumps_straight_to_the_cap() {
        let mut state = RateLimitState::new();
        let err = json!({
            "statusCode": 403,
            "body": "{\"error\":{\"status\":403,\"message\":\"quota\",\"reason\":\"QUOTA_EXCEEDED\"}}",
        });
        let (snapshot, _) = state.note_rate_limit(&err, 0.0);
        assert_eq!(snapshot["rateLimited"], true);
        assert_eq!(state.seconds, RATE_LIMIT_MAX_COOLDOWN_MS / 1000.0);
    }

    #[test]
    fn non_429_does_not_touch_the_state() {
        let mut state = RateLimitState::new();
        let err = json!({ "statusCode": 500, "body": "" });
        let (snapshot, line) = state.note_rate_limit(&err, 0.0);
        assert_eq!(snapshot["rateLimited"], false);
        assert!(line.is_none());
        assert_eq!(state.strikes, 0.0);
    }

    #[test]
    fn success_resets_only_when_something_is_armed() {
        let mut state = RateLimitState::new();
        state.note_success();
        assert_eq!(state.until, 0.0);
        state.until = 10_000.0;
        state.strikes = 3.0;
        state.note_success();
        assert_eq!(state.until, 0.0);
        assert_eq!(state.strikes, 0.0);
    }

    #[test]
    fn gate_ignores_cooldown_when_partner_is_usable() {
        let mut state = RateLimitState::new();
        state.until = 5_000.0;
        assert_eq!(state.gate(true, 1_000.0)["rateLimited"], false);
        assert_eq!(state.gate(false, 1_000.0)["rateLimited"], true);
        assert_eq!(state.gate(false, 1_000.0)["retryAfterSeconds"], 4);
    }

    #[test]
    fn rate_limit_error_has_a_json_body() {
        let mut state = RateLimitState::new();
        state.until = 2_500.0;
        state.message = "慢慢来".to_string();
        let err = state.rate_limit_error(1_000.0);
        assert_eq!(err["statusCode"], 429);
        assert_eq!(err["retryAfterMs"], 2000);
        let body: Value = serde_json::from_str(err["body"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["status"], 429);
        assert_eq!(body["error"]["message"], "慢慢来");
    }

    #[test]
    fn assert_allowed_returns_an_error_inside_the_window() {
        let mut state = RateLimitState::new();
        state.until = 2_000.0;
        assert!(state.assert_allowed(1_000.0).is_some());
        assert!(state.assert_allowed(3_000.0).is_none());
    }

    #[test]
    fn transient_error_covers_5xx_and_network_codes() {
        assert!(is_transient(&json!({ "statusCode": 503 })));
        assert!(is_transient(&json!({ "code": "ETIMEDOUT" })));
        assert!(is_transient(&json!({ "message": "read ECONNRESET" })));
        assert!(!is_transient(&json!({ "statusCode": 404 })));
    }

    struct FixedRng(u8);

    impl Rng for FixedRng {
        fn int(&self, min: u64, _max: u64) -> u64 {
            min
        }
        fn bytes(&self, size: usize) -> Vec<u8> {
            vec![self.0; size]
        }
        fn uuid(&self) -> String {
            String::new()
        }
    }

    #[test]
    fn pkce_verifier_is_url_safe_and_the_challenge_is_its_sha256() {
        let pair = pkce_pair(&FixedRng(0xFF));
        let verifier = pair["codeVerifier"].as_str().expect("verifier");
        // 48 字节 → 64 个字符、无填充（48 能被 3 整除，所以没有 `=`）。
        assert_eq!(verifier.len(), 64);
        assert!(!verifier.contains('='), "PKCE 不许带填充：{verifier}");
        assert!(verifier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        // 0xFF 落在 URL_SAFE 字母表的尾部：标准表这里是 `/`。
        assert!(verifier.starts_with("____"), "{verifier}");
        let expected = base64_url(Sha256::digest(verifier.as_bytes()).as_slice());
        assert_eq!(pair["codeChallenge"], json!(expected));
    }

    #[test]
    fn oauth_state_is_32_lowercase_hex_characters() {
        let state = oauth_state(&FixedRng(0x0A));
        assert_eq!(state, "0a".repeat(16));
    }

    #[test]
    fn rate_limited_detects_flag_or_status() {
        assert!(is_rate_limited(&json!({ "rateLimited": true })));
        assert!(is_rate_limited(&json!({ "statusCode": 429 })));
        assert!(!is_rate_limited(&json!({ "statusCode": 403 })));
        assert!(!is_rate_limited(&Value::Null));
    }
}
