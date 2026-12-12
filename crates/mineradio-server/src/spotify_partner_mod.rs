//! Spotify partner（pathfinder）通道的宿主半边。
//!
//! 核心层（`mineradio_core::spotify_partner`）只放查询、映射与错误语义；这里提供
//! 它需要的 [`Transport`]（用 [`HttpClient`] 发 pathfinder / spclient 请求）与
//! [`Auth`]（用 `spotify_store` 里的用户令牌，401 时强制刷新一次）。对应 JS 的
//! `createSpotifyPartner({requestJson,getAccessToken})`。
//!
//! 通道的可用性对应 JS 的 `spotifyPartnerState`：`MINERADIO_SPOTIFY_CHANNEL=web-api`
//! 可以整条关掉；pathfinder 的持久化查询被上游退役（HTTP 400/404）后停用 5 分钟，
//! 期间所有路由直接走 Web API 回退。
//!
//! 与 JS 的差异：
//! - JS 只看 `SPOTIFY_PARTNER_RETIRED` 这个错误码来停用通道；这里是在传输层看到
//!   400/404 时停用（核心层会把这两种状态映射成同一个 RETIRED）。上游用 HTTP 200
//!   返回 `PersistedQueryNotFound` 的形态传输层看不到，不会触发停用。
//! - 没有独立的通道日志文件；`lastError` 记在进程内供 `/api/spotify/status` 显示。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;

use mineradio_core::spotify_extra::SpotifyApiError;
use mineradio_core::spotify_partner::{
    Auth, Partner, PartnerError, Transport, TransportError, TransportRequest,
};
use mineradio_http::{HttpClient, Request as HttpRequest};

use crate::spotify_store;
use crate::spotify_web::SpotifyWebApi;

/// 对应 JS 的 `SPOTIFY_PARTNER_RETRY_MS`：通道停用后 5 分钟再试。
const PARTNER_RETRY_MS: f64 = 5.0 * 60.0 * 1000.0;

/// JS 的 `spotifyPartnerState`（进程内一份）。
#[derive(Default)]
struct PartnerState {
    /// pathfinder 被上游退役后，到这个时间点之前都不再尝试。
    disabled_until: f64,
    /// 最近一次失败的 `where: message`，诊断接口显示用。
    last_error: String,
}

static PARTNER_STATE: OnceLock<Mutex<PartnerState>> = OnceLock::new();

fn partner_state() -> &'static Mutex<PartnerState> {
    PARTNER_STATE.get_or_init(|| Mutex::new(PartnerState::default()))
}

/// `SPOTIFY_PARTNER_ENABLED`：只有显式 `MINERADIO_SPOTIFY_CHANNEL=web-api` 才关。
fn channel_enabled() -> bool {
    !std::env::var("MINERADIO_SPOTIFY_CHANNEL")
        .map(|value| value.trim().eq_ignore_ascii_case("web-api"))
        .unwrap_or(false)
}

/// `spotifyPartnerUsable()`：环境开关 + 不在停用窗口内。
fn usable() -> bool {
    let state = partner_state().lock().expect("通道锁被毒化");
    channel_enabled() && spotify_store::now_ms() >= state.disabled_until
}

/// 构造一条可用于本次请求的 pathfinder 通道。
///
/// `has_token` 为假（用户没授权、拿不到令牌）时视为不可用，调用方应直接走 Web API。
/// 对应 JS 的 `spotifyPartnerUsable()` 检查；这里额外要求令牌存在，避免每次请求都
/// 先在 partner 层撞一次 `SPOTIFY_AUTH_REQUIRED` 再回退。
pub fn partner_handle(
    client: Option<Arc<HttpClient>>,
    root: PathBuf,
    has_token: bool,
) -> Option<PartnerHandle> {
    if !has_token || !usable() {
        return None;
    }
    Some(Partner::new(
        PartnerTransport {
            client: client.clone(),
        },
        PartnerAuth {
            web: SpotifyWebApi::new(client, root),
        },
    ))
}

/// 通道状态的两项对外字段：`(channel, partnerError)`。
///
/// 没有用户令牌时报 `web-api`，和 JS 的 `spotifyPartnerInfo()` 不同（JS 只看环境变量、
/// 不管有没有令牌），但这样 `/api/spotify/status` 展示的才是「此刻真能用的通道」。
pub fn status_fields(has_token: bool) -> (String, String) {
    // 注意：这里直接读快照，不能再调 `usable()`（std 的 Mutex 不可重入，会自锁）。
    let state = partner_state().lock().expect("通道锁被毒化");
    let usable = has_token && channel_enabled() && spotify_store::now_ms() >= state.disabled_until;
    let channel = if usable { "pathfinder" } else { "web-api" };
    (channel.to_string(), state.last_error.clone())
}

/// 记录一次传输层失败：更新 `lastError`；400/404 视为持久化查询已退役并停用通道。
fn record_transport_failure(label: &str, error: &TransportError) {
    if error.status_code == Some(429) {
        crate::spotify_web::note_rate_limit(&SpotifyApiError {
            status_code: Some(429),
            message: error.message.clone(),
            body: error.body.clone(),
            code: None,
            retry_after_ms: None,
        });
    }
    let mut state = partner_state().lock().expect("通道锁被毒化");
    state.last_error = format!("{label}: {}", error.message);
    if matches!(error.status_code, Some(400 | 404)) {
        state.disabled_until = spotify_store::now_ms() + PARTNER_RETRY_MS;
    }
}

/// 请求的短标签：优先 `operationName`，没有就用 URL（对应 JS 记日志时的 `where`）。
fn query_label(request: &TransportRequest) -> String {
    if let Some(body) = request.body.as_deref() {
        if let Ok(value) = serde_json::from_str::<Value>(body) {
            if let Some(name) = value.get("operationName").and_then(Value::as_str) {
                if !name.trim().is_empty() {
                    return name.to_string();
                }
            }
        }
    }
    request.url.clone()
}

/// `createSpotifyPartner({requestJson})` 的传输实现：把核心层的请求原样发到上游。
pub struct PartnerTransport {
    client: Option<Arc<HttpClient>>,
}

impl Transport for PartnerTransport {
    async fn send(&self, request: TransportRequest) -> Result<Value, TransportError> {
        let label = query_label(&request);
        let Some(client) = self.client.as_deref() else {
            let error = TransportError::network("SPOTIFY_TLS_UNAVAILABLE");
            record_transport_failure(&label, &error);
            return Err(error);
        };
        let mut http = HttpRequest::get()
            .method(request.method.clone())
            .timeout(Duration::from_millis(request.timeout_ms.max(1)));
        for (name, value) in &request.headers {
            http = http.header(name.clone(), value.clone());
        }
        if let Some(body) = request.body.clone() {
            http = http.body(body);
        }
        let text = match client.request_text(&request.url, &http).await {
            Ok(text) => text,
            Err(error) => {
                let transport = TransportError {
                    status_code: error.status_code(),
                    body: error.body().map(str::to_string),
                    message: error.message(),
                };
                record_transport_failure(&label, &transport);
                return Err(transport);
            }
        };
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        match serde_json::from_str::<Value>(&text) {
            Ok(value) => Ok(value),
            Err(error) => {
                let transport = TransportError {
                    status_code: None,
                    body: Some(text),
                    message: format!("SPOTIFY_JSON_INVALID: {error}"),
                };
                record_transport_failure(&label, &transport);
                Err(transport)
            }
        }
    }
}

/// `getAccessToken` 的 Auth 实现：复用 Web API 那边的令牌缓存/刷新逻辑。
pub struct PartnerAuth {
    web: SpotifyWebApi,
}

impl Auth for PartnerAuth {
    async fn access_token(&self, force: bool) -> Result<String, PartnerError> {
        self.web
            .access_token(force)
            .await
            .map_err(|error| PartnerError {
                code: error.code.unwrap_or_default(),
                message: error.message,
                detail: None,
                partner_query: None,
                status_code: error.status_code,
                body: error.body,
            })
    }
}

/// 一次请求里用的具体通道类型；`handlers` 只依赖这个别名。
pub type PartnerHandle = Partner<PartnerTransport, PartnerAuth>;

#[cfg(test)]
mod tests {
    use super::*;

    fn request(body: Option<&str>) -> TransportRequest {
        TransportRequest {
            url: "https://api-partner.spotify.com/pathfinder/v2/query".to_string(),
            method: "POST".to_string(),
            headers: Vec::new(),
            body: body.map(str::to_string),
            timeout_ms: 1_000,
        }
    }

    #[test]
    fn query_label_prefers_operation_name() {
        let label = query_label(&request(Some(
            r#"{"operationName":"searchTracks","variables":{"searchTerm":"x"}}"#,
        )));
        assert_eq!(label, "searchTracks");
    }

    #[test]
    fn query_label_falls_back_to_url() {
        let label = query_label(&request(Some("not json")));
        assert_eq!(label, "https://api-partner.spotify.com/pathfinder/v2/query");
    }

    #[test]
    fn status_without_token_reports_web_api() {
        let (channel, _) = status_fields(false);
        assert_eq!(channel, "web-api");
    }
}
