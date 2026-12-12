//! Spotify Web API 的宿主半边：令牌（必要时用 refresh token 换新）与 HTTP。
//!
//! 核心层（`mineradio_core::spotify_extra`）只编排路径、参数与映射；令牌怎么来、
//! 401 怎么重试、限流怎么退避都是宿主的事，这里对应 JS 的
//! `getSpotifyUserAccessToken` + `refreshSpotifyAccessToken` + `spotifyApiRequest`。
//!
//! 与 JS 的差异：JS 在 428/429 上有全局冷却与自动退避；这一版只在 401 时强制刷新一次
//! 令牌后重试，429 直接按错误上抛（路由层的错误体仍与 JS 同形）。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};

use mineradio_core::spotify_auth;
use mineradio_core::spotify_extra::{SpotifyApiError, SpotifyGet, SpotifyWebIo, SpotifyWrite};
use mineradio_http::{HttpClient, Request as HttpRequest};

use crate::spotify_store;

const WEB_API_BASE: &str = "https://api.spotify.com";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
const WEB_UA: &str = "Mineradio/2.1.0 (Spotify Web API bridge)";

/// 令牌在过期前 30 秒就主动换新，避免边界上刚好失效。
const TOKEN_SKEW_MS: f64 = 30_000.0;

/// JS 的 `spotifyRateLimitState`：429 冷却是应用级的，进程内一份。
static RATE_LIMIT: OnceLock<Mutex<spotify_auth::RateLimitState>> = OnceLock::new();

fn rate_limit_state() -> &'static Mutex<spotify_auth::RateLimitState> {
    RATE_LIMIT.get_or_init(|| Mutex::new(spotify_auth::RateLimitState::new()))
}

/// `spotifyRateLimitSnapshot(now)`：诊断路由用它决定要不要发上游请求。
pub fn rate_limit_snapshot(now: f64) -> Value {
    rate_limit_state()
        .lock()
        .expect("限流锁被毒化")
        .snapshot(now)
}

/// `noteSpotifyRateLimit(err)`：只有 429 才开冷却，并打一行日志。
///
/// pathfinder 通道也共用这份应用级冷却，所以对 crate 内可见。
pub(crate) fn note_rate_limit(error: &SpotifyApiError) {
    if error.status_code != Some(429) {
        return;
    }
    let now = spotify_store::now_ms();
    let mut state = rate_limit_state().lock().expect("限流锁被毒化");
    let (_, line) = state.note_rate_limit(&error.to_js_error(), now);
    if let Some(line) = line {
        eprintln!("{line}");
    }
}

/// 宿主实现：一个请求生命周期内持有一个令牌与一个客户端。
pub struct SpotifyWebApi {
    client: Option<Arc<HttpClient>>,
    token: Mutex<Option<String>>,
    env: Value,
    root: PathBuf,
}

impl SpotifyWebApi {
    pub fn new(client: Option<Arc<HttpClient>>, root: PathBuf) -> Self {
        Self {
            client,
            token: Mutex::new(None),
            env: spotify_store::env_snapshot(),
            root,
        }
    }

    fn client(&self) -> Result<&HttpClient, SpotifyApiError> {
        self.client
            .as_deref()
            .ok_or_else(|| SpotifyApiError::new("TLS backend unavailable"))
    }

    /// 取一个可用令牌：进程内缓存 → 令牌文件 → refresh token 换新。
    ///
    /// pathfinder 通道的 `getAccessToken` 也走这里，所以对 crate 内可见。
    pub(crate) async fn access_token(&self, force: bool) -> Result<String, SpotifyApiError> {
        if !force {
            if let Some(token) = self.token.lock().expect("令牌锁被毒化").clone() {
                return Ok(token);
            }
        }
        let token = spotify_store::read_stored_token(&self.env, &self.root);
        let access = token_text(&token, "accessToken");
        let expires = token["expiresAt"].as_f64().unwrap_or(0.0);
        if !force && !access.is_empty() && spotify_store::now_ms() < expires - TOKEN_SKEW_MS {
            *self.token.lock().expect("令牌锁被毒化") = Some(access.clone());
            return Ok(access);
        }
        let refresh = token_text(&token, "refreshToken");
        if refresh.is_empty() {
            return Err(SpotifyApiError {
                status_code: Some(401),
                message: "SPOTIFY_AUTH_REQUIRED".to_string(),
                body: None,
                code: Some("SPOTIFY_AUTH_REQUIRED".to_string()),
                retry_after_ms: None,
            });
        }
        let config = spotify_store::get_config(&self.env, &self.root);
        let body = spotify_auth::token_body(
            &config,
            &json!({ "grant_type": "refresh_token", "refresh_token": refresh }),
        )
        .map_err(|error| SpotifyApiError {
            status_code: Some(400),
            message: "SPOTIFY_CLIENT_ID_REQUIRED".to_string(),
            body: Some(error.to_string()),
            code: Some("SPOTIFY_CLIENT_ID_REQUIRED".to_string()),
            retry_after_ms: None,
        })?;
        let request = HttpRequest::get()
            .method("POST".to_string())
            .timeout(std::time::Duration::from_millis(12000))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .header("User-Agent", WEB_UA)
            .body(body);
        let text = self
            .client()?
            .request_text(TOKEN_URL, &request)
            .await
            .map_err(|error| SpotifyApiError {
                status_code: error.status_code(),
                message: error.message(),
                body: error.body().map(str::to_string),
                code: None,
                retry_after_ms: None,
            })?;
        let parsed: Value = serde_json::from_str(&text).map_err(|error| SpotifyApiError {
            status_code: None,
            message: error.to_string(),
            body: Some(text.clone()),
            code: None,
            retry_after_ms: None,
        })?;
        let access = parsed["access_token"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if access.is_empty() {
            return Err(SpotifyApiError {
                status_code: Some(400),
                message: "SPOTIFY_TOKEN_REFRESH_FAILED".to_string(),
                body: Some(text),
                code: Some("SPOTIFY_TOKEN_REFRESH_FAILED".to_string()),
                retry_after_ms: None,
            });
        }
        match spotify_store::save_oauth_token(&self.env, &self.root, &parsed) {
            Ok(_) => {}
            Err(error) => {
                eprintln!("[SpotifyTokenRefresh] 写入令牌失败：{error}");
            }
        }
        *self.token.lock().expect("令牌锁被毒化") = Some(access.clone());
        Ok(access)
    }

    async fn request(
        &self,
        path: &str,
        params: &[(String, String)],
        method: &str,
        body: Option<String>,
        timeout_ms: u64,
    ) -> Result<Value, SpotifyApiError> {
        let url = build_url(path, params);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let token = self.access_token(attempt > 1).await?;
            let mut builder = HttpRequest::get()
                .method(method.to_string())
                .timeout(std::time::Duration::from_millis(timeout_ms.max(1)))
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
                .header("User-Agent", WEB_UA);
            if let Some(body) = &body {
                builder = builder
                    .header("Content-Type", "application/json")
                    .body(body.clone());
            }
            match self.client()?.request_text(&url, &builder).await {
                Ok(text) => {
                    if text.is_empty() {
                        return Ok(Value::Null);
                    }
                    return serde_json::from_str(&text).map_err(|_| SpotifyApiError {
                        status_code: None,
                        message: "Invalid JSON".to_string(),
                        body: Some(text.clone()),
                        code: None,
                        retry_after_ms: None,
                    });
                }
                Err(error) => {
                    let status = error.status_code();
                    let body_text = error.body().map(str::to_string);
                    if status == Some(401) && attempt == 1 {
                        continue;
                    }
                    let message = body_text
                        .as_deref()
                        .and_then(|text| serde_json::from_str::<Value>(text).ok())
                        .and_then(|value| value["error"]["message"].as_str().map(str::to_string))
                        .or_else(|| status.map(|status| format!("HTTP {status}")))
                        .unwrap_or_else(|| error.message());
                    let error = SpotifyApiError {
                        status_code: status,
                        message,
                        body: body_text,
                        code: None,
                        retry_after_ms: None,
                    };
                    note_rate_limit(&error);
                    return Err(error);
                }
            }
        }
    }
}

/// `URLSearchParams` 的键序与编码（空格编成 `+`）。
fn build_url(path: &str, params: &[(String, String)]) -> String {
    let mut query = String::new();
    for (name, value) in params {
        if !query.is_empty() {
            query.push('&');
        }
        query.push_str(&urlencode(name));
        query.push('=');
        query.push_str(&urlencode(value));
    }

    if query.is_empty() {
        format!("{WEB_API_BASE}{path}")
    } else {
        format!("{WEB_API_BASE}{path}?{query}")
    }
}

impl SpotifyWebIo for SpotifyWebApi {
    async fn get(&self, request: &SpotifyGet) -> Result<Value, SpotifyApiError> {
        self.request(
            &request.path,
            &request.params,
            "GET",
            None,
            request.timeout_ms,
        )
        .await
    }

    async fn send(&self, request: &SpotifyWrite) -> Result<Value, SpotifyApiError> {
        let body = request.body.as_ref().map(|value| value.to_string());
        self.request(
            &request.path,
            &request.params,
            &request.method,
            body,
            request.timeout_ms,
        )
        .await
    }
}

fn urlencode(value: &str) -> String {
    // URLSearchParams：空格编成 ，其余按 application/x-www-form-urlencoded。
    let mut out = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(*byte as char);
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{:02X}", other)),
        }
    }
    out
}

fn token_text(token: &Value, key: &str) -> String {
    token
        .get(key)
        .and_then(Value::as_str)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}
