//! 跨平台杂项：天气/电台、更新、应用版本、平台能力、自定义音源、听歌上报与听歌统计。

use super::common::*;
use super::netease::{
    login_info_for, netease_seeds, read_cookie, ReqwestNeteaseIo, SEARCH_TIMEOUT_MS,
};
use super::qishui::qishui_cookie_path;
use crate::api::send_json;
use crate::AppState;
use axum::http::Method;
use axum::http::StatusCode;
use axum::response::Response;
use mineradio_core::app_info::app_version_body;
use mineradio_core::listen_report::handle_platform_listen_report;
use mineradio_core::listen_report::normalize_listen_report_provider;
use mineradio_core::listen_report::QishuiReportRequest;
use mineradio_core::listen_report::QishuiRequestError;
use mineradio_core::listen_report::RouteError;
use mineradio_core::netease_request::BuiltRequest;
use mineradio_core::netease_request::NeteaseConfig;
use mineradio_core::netease_request::RequestSeeds;
use mineradio_core::platform_capabilities::api_has_login_cookie;
use mineradio_core::platform_capabilities::platform_capabilities_body;
use mineradio_core::update_fetch::UpdateIo;
use mineradio_core::update_fetch::UpdateResponse;
use mineradio_core::weather_ip_location::fetch_ip_weather_location;
use mineradio_core::weather_ip_location::IpLocationIo;
use mineradio_core::weather_ip_location::WEATHER_IP_LOCATION_TIMEOUT_MS;
use mineradio_http::ua::DESKTOP_CHROME_UA;
use mineradio_http::HttpClient;
use mineradio_http::Request as HttpRequest;
use mineradio_log::Fields;
use mineradio_log::Level;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;

/// `/api/platform/capabilities`：六家平台的能力位表。
///
/// 表在 [`mineradio_core::platform_capabilities`]（10 条回放钉着），这里只补当前汽水登录态。
pub(super) fn platform_capabilities(state: &AppState) -> Response {
    let qishui_cookie = std::fs::read_to_string(qishui_cookie_path(state))
        .map(|text| text.trim().to_string())
        .unwrap_or_default();
    send_json(
        platform_capabilities_body(api_has_login_cookie(&qishui_cookie)),
        StatusCode::OK,
    )
}

/// [`IpLocationIo`] 的 reqwest 实现。
pub(super) struct ReqwestIpLocationIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl IpLocationIo for ReqwestIpLocationIo<'_> {
    async fn get_json(&self, url: &str) -> Result<Value, String> {
        let request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(
                WEATHER_IP_LOCATION_TIMEOUT_MS,
            ))
            .header("user-agent", DESKTOP_CHROME_UA);
        // `requestText` 对 >= 400 抛 `HTTP <code>`，对坏 JSON 抛 `Invalid JSON from <url>` ——
        // 两种错误文本都原样透出去，前端拿到的 `error` 与 JS 版一致。
        let text = self
            .client
            .request_text(url, &request)
            .await
            .map_err(|error| match error.status_code() {
                Some(status) => format!("HTTP {status}"),
                None => error.message(),
            })?;
        serde_json::from_str::<Value>(&text).map_err(|_| format!("Invalid JSON from {url}"))
    }
}

/// `/api/weather/ip-location`：按 IP 猜城市。
///
/// 失败是 500 + `{ ok: false, error, location: null }`（前端据此退回手动选城市）。
pub(super) async fn weather_ip_location_route(state: &AppState) -> Response {
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "ok": false, "error": "TLS_BACKEND_UNAVAILABLE", "location": null }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    match fetch_ip_weather_location(&ReqwestIpLocationIo { client }).await {
        Ok(location) => send_json(json!({ "ok": true, "location": location }), StatusCode::OK),
        Err(error) => send_json(
            json!({ "ok": false, "error": error, "location": null }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// 更新下载一族：Electron 时代就停用了，恒定 410。
pub(super) fn update_external_only() -> Response {
    send_json(
        json!({
            "ok": false,
            "externalOnly": true,
            "error": "UPDATE_EXTERNAL_ONLY",
            "message": "Mineradio 已停用客户端本地下载与快速补丁，请使用外部下载页面。",
        }),
        StatusCode::GONE,
    )
}

/// `/api/app/version`：包信息 + 更新配置折叠成一条应答。
///
/// 折叠逻辑在 [`mineradio_core::app_info::app_version_body`]（18 条回放钉着），
/// 这里只补两样宿主数据：启动时读好的 `package.json` 与当前环境变量快照。
pub(super) fn app_version(state: &AppState) -> Response {
    send_json(
        app_version_body(&state.app_package, &env_snapshot()),
        StatusCode::OK,
    )
}

/// `/api/weather/radio`：open-meteo（geocode + forecast）+ 网易云搜索编排。
///
/// 编排全在 [`mineradio_core::weather_open_meteo::build_weather_radio`]，这里只做三件事：
/// 拼 `params`（路由 query → JS 那个对象）、接两个出网实现、按 `ok` 折状态码。
///
/// ## `params` 必须逐字照抄路由那一行
///
/// ```js
/// { city: get('city') || get('q') || '', lat: get('lat'), lon: get('lon'),
///   timezone: get('timezone') || '' }
/// ```
///
/// 🔴 `lat` / `lon` 缺失时是 **`null`**（不是 `''`）—— `clampNumber(null)` 与
/// `clampNumber('')` 都是 `NaN`，但 `JSON.stringify` 之后一个是 `null` 一个是 `""`，
/// 回放能看出差别。另外 `city` / `timezone` 走 `||`，空串要继续往后落。
pub(super) async fn weather_radio(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::weather_open_meteo::{build_weather_radio, now_ms, system_local_hour};

    let Some(client) = state.http.as_deref() else {
        return send_json(
            mineradio_core::weather_open_meteo::weather_radio_failure("TLS backend unavailable"),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };

    let params = weather_radio_params(query);

    let meteo = ReqwestOpenMeteoIo { client };
    let search = ReqwestWeatherSearchIo {
        client,
        cookie: read_cookie(state),
    };
    let body = build_weather_radio(&meteo, &search, &params, system_local_hour(), now_ms()).await;
    let status = if body.get("ok").and_then(Value::as_bool) == Some(true) {
        StatusCode::OK
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    send_json(body, status)
}

/// 路由 query → `buildWeatherRadio` 的 `params`。
///
/// ```js
/// { city: get('city') || get('q') || '', lat: get('lat'), lon: get('lon'),
///   timezone: get('timezone') || '' }
/// ```
///
/// 🔴 `lat` / `lon` 缺失时是 **`null`**，不是 `''` —— `clampNumber` 对两者都返回 `NaN`，
/// 但 `JSON.stringify` 之后一个是 `null` 一个是 `""`，回放能看出差别。
pub(crate) fn weather_radio_params(query: &Map<String, Value>) -> Value {
    let truthy = |key: &str| -> Option<Value> {
        query
            .get(key)
            .filter(|value| mineradio_core::js::js_truthy(value))
            .cloned()
    };
    json!({
        "city": truthy("city")
            .or_else(|| truthy("q"))
            .unwrap_or_else(|| Value::from("")),
        "lat": query.get("lat").cloned().unwrap_or(Value::Null),
        "lon": query.get("lon").cloned().unwrap_or(Value::Null),
        "timezone": truthy("timezone").unwrap_or_else(|| Value::from("")),
    })
}

/// [`OpenMeteoIo`] 的 reqwest 实现：`requestJson(url, { headers: { 'User-Agent': UA } })`。
pub(super) struct ReqwestOpenMeteoIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl mineradio_core::weather_open_meteo::OpenMeteoIo for ReqwestOpenMeteoIo<'_> {
    fn get_json(
        &self,
        url: &str,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send {
        let request = mineradio_http::Request::get().header("User-Agent", DESKTOP_CHROME_UA);
        async move {
            match self.client.request_json(url, &request).await {
                Ok(value) => Ok(value),
                // `HTTP <code>` / `Invalid JSON from <url>` —— 与 JS `err.message` 逐字一致。
                Err(err) => Err(err.message()),
            }
        }
    }
}

/// [`WeatherSearchIo`] 的实现：把 `handleSearch(keywords, 6)` 折到网易云搜索编排上。
///
/// cookie 与 `/api/search` 同源（`<project_root>/.cookie`，只读），空串按「未登录」处理。
pub(super) struct ReqwestWeatherSearchIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
}

impl mineradio_core::weather_open_meteo::WeatherSearchIo for ReqwestWeatherSearchIo<'_> {
    fn search(
        &self,
        keywords: &str,
        limit: i64,
    ) -> impl std::future::Future<Output = Result<Vec<Value>, String>> + Send {
        use mineradio_core::netease_search::{search_with_status, SearchParams};

        let params = SearchParams {
            keywords: keywords.to_string(),
            limit,
            offset: 0,
            cookie: if self.cookie.is_empty() {
                Value::Null
            } else {
                Value::String(self.cookie.clone())
            },
            user_agent: DESKTOP_CHROME_UA.to_string(),
        };
        let io = ReqwestNeteaseIo {
            client: self.client,
        };
        async move {
            let (status, songs) = search_with_status(&io, &params).await?;
            if status == 200 {
                Ok(songs)
            } else {
                // JS 的 `cloudsearch` 这时候会 reject，`allSettled` 把它吞掉。
                Err(format!("NETEASE_SEARCH_{status}"))
            }
        }
    }
}

/// `/api/update/latest`：更新检查。三条线路的降级链全在
/// [`mineradio_core::update_fetch`] 里（32 条编排级回放钉着），这里只负责
/// 把 `package.json` + 环境变量快照交给它，再接上真实的 HTTP 客户端。
///
/// ## 与 JS 的一处已知偏差
///
/// `reason` 里可能嵌 JSON 解析器的错误文本 —— JS 是 V8 的
/// `Expected property name or '}' in JSON at position 1`，这里是 serde 的
/// `key must be a string at line 1 column 2`。引擎不同，无法逐字一致；这段文本
/// 只作诊断用（前端不解析它），行为（走 yml 降级）完全一致。
pub(super) async fn update_latest(state: &AppState) -> Response {
    use mineradio_core::update_check::read_update_config;
    use mineradio_core::update_fetch::{fetch_latest_update_info, UpdateEnv};

    // `UPDATE_FALLBACK_NOTES`（server.js 220 行）—— 编排在 notes 为空时用它兜底。
    const FALLBACK_NOTES: [&str; 2] = [
        "本次下载入口已更换，请使用公告中的新网盘链接，并更新旧收藏。",
        "修复音乐接口的登录、账号识别与播放稳定性问题。",
    ];

    let env = env_snapshot();
    let config = read_update_config(&state.app_package, &env);
    // `APP_VERSION = env.MINERADIO_VERSION || pkg.version || '2.2.0'` —— 与 `/api/app/version` 同一套折叠。
    let app_version = {
        let from_env = env
            .get("MINERADIO_VERSION")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        let from_pkg = state
            .app_package
            .get("version")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        from_env
            .or(from_pkg)
            .unwrap_or(mineradio_core::app_info::DEFAULT_VERSION)
            .to_string()
    };
    let fallback_notes = Value::Array(
        FALLBACK_NOTES
            .iter()
            .map(|note| Value::String((*note).to_string()))
            .collect(),
    );
    let update_env = UpdateEnv::from_config(&config, &app_version, fallback_notes);

    let Some(client) = state.http.as_deref() else {
        // 与 JS 的 catch 分支同构：TLS 后端初始化失败时给一个可读的 reason。
        return send_json(
            mineradio_core::update_check::local_update_fallback(
                &Value::String("TLS backend unavailable".to_string()),
                config
                    .get("configured")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                false,
                &app_version,
                &update_env.fallback_notes,
            ),
            StatusCode::OK,
        );
    };

    let io = ReqwestUpdateIo { client };
    let body = fetch_latest_update_info(&io, &update_env).await;
    send_json(body, StatusCode::OK)
}

/// [`UpdateIo`] 的 reqwest 实现：把 [`mineradio_http::HttpClient`] 适配成编排要的原语。
pub(super) struct ReqwestUpdateIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl UpdateIo for ReqwestUpdateIo<'_> {
    async fn fetch(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u64,
    ) -> UpdateResponse {
        let mut request = HttpRequest::get().timeout(std::time::Duration::from_millis(timeout_ms));
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        match self.client.request_text(url, &request).await {
            Ok(text) => UpdateResponse {
                status: 200,
                body: text,
                error: None,
            },
            Err(error) => {
                // 非 2xx 也要拿到状态码 —— `HttpError::status_code()` 给得出就照用，
                // 给不出说明是传输层失败（超时 / DNS），走 `error` 那条路。
                match error.status_code() {
                    Some(status) => UpdateResponse {
                        status,
                        body: error.body().unwrap_or_default().to_string(),
                        error: None,
                    },
                    None => UpdateResponse {
                        status: 0,
                        body: String::new(),
                        error: Some(error.message()),
                    },
                }
            }
        }
    }

    fn read_local_file(&self, path: &str) -> Result<String, String> {
        std::fs::read_to_string(path).map_err(|error| {
            // 与 Node 的 `fs.readFileSync` 失败消息对齐。
            if error.kind() == std::io::ErrorKind::NotFound {
                format!("ENOENT: no such file or directory, open '{path}'")
            } else {
                error.to_string()
            }
        })
    }
}

/// `/api/listen/total`：只有网易云有这条数据，其余平台直接说"不支持"。
///
/// 网易云那条要登录态与上游调用，还没搬 → 501（唯一真实未实现的兼容桩之一，
/// 另一处是无宿主的汽水扫码）。判定留在 handler 里，分发层不再有"认领失败 → 501"分支。
pub(super) fn listen_total(query: &Map<String, Value>, method: &Method) -> Response {
    let raw = query.get("provider").cloned().unwrap_or(Value::Null);
    // `url.searchParams.get('provider') || 'netease'`：缺参数时 `get` 给 null，走缺省值。
    let raw = if mineradio_core::js::js_truthy(&raw) {
        raw
    } else {
        Value::String("netease".to_string())
    };
    let provider = normalize_listen_report_provider(&raw);
    if provider == "netease" {
        return crate::api::not_implemented("/api/listen/total", method.as_str());
    }
    send_json(
        json!({
            "provider": provider,
            "supported": false,
            "accountDurationSync": "unsupported",
        }),
        StatusCode::OK,
    )
}

/// `/api/custom-source/resolve`：只做转发。
///
/// 解析器由桌面壳注入（[`crate::set_custom_source_resolver`]）；没注入时回
/// `{active:false,handled:false}`，与浏览器直接访问时的 JS 行为一致。
/// 体是 `{song, quality}`：`song` 不是对象按 `{}` 处理，`quality` 走
/// `String(quality || 'hires')`，错误消息转成 502 的 `{active:true,handled:true,url:"",error}`。
pub(super) async fn custom_source_resolve(body: Option<&[u8]>) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let song = payload
        .get("song")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let quality = crate::custom_source::quality_value(payload.get("quality"));
    let Some(resolver) = crate::custom_source::custom_source_resolver() else {
        return send_json(crate::custom_source::inactive(), StatusCode::OK);
    };
    let request = crate::custom_source::CustomSourceRequest {
        song: &song,
        quality: &quality,
    };
    match resolver.resolve(request).await {
        // JS 是 `result || {active:false,handled:false}`：假值走兜底。
        Ok(result) if !js_falsy_result(&result) => send_json(result, StatusCode::OK),
        Ok(_) => send_json(crate::custom_source::inactive(), StatusCode::OK),
        Err(message) => send_json(
            crate::custom_source::failure(&message),
            StatusCode::BAD_GATEWAY,
        ),
    }
}

/// [`ListenReportIo`] 的 reqwest 实现：登录态复用 `/api/login/status` 那条链路，
/// scrobble 走 `request.js` 的同一个 `BuiltRequest`，汽水走 PC 写接口。
pub(super) struct ReqwestListenReportIo<'a> {
    pub(super) state: &'a AppState,
    pub(super) client: Option<&'a HttpClient>,
}

impl mineradio_core::listen_report::ListenReportIo for ReqwestListenReportIo<'_> {
    fn seeds(&self) -> RequestSeeds {
        netease_seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn netease_login(&self, cookie: &str) -> Result<Value, String> {
        login_info_for(self.state, cookie).await
    }

    async fn netease(
        &self,
        built: &BuiltRequest,
    ) -> Result<mineradio_core::netease_playlist_edit::EditResponse, String> {
        use mineradio_core::netease_playlist_edit::EditResponse;

        let Some(client) = self.client else {
            return Err("TLS backend unavailable".to_string());
        };
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if built.crypto != "api" {
            request = request.method("POST").body(built.body.clone());
        }
        match client.request_json(&built.url, &request).await {
            Ok(body) => Ok(EditResponse { status: 200, body }),
            Err(error) => match error.status_code() {
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
                    Ok(EditResponse {
                        status: i64::from(status),
                        body,
                    })
                }
                None => Err(error.message()),
            },
        }
    }

    async fn qishui(&self, request: &QishuiReportRequest) -> Result<Value, QishuiRequestError> {
        use mineradio_http::HttpError;

        let Some(client) = self.client else {
            return Err(QishuiRequestError {
                message: "TLS backend unavailable".to_string(),
                code: None,
                status_code: None,
            });
        };
        let mut http = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(request.timeout_ms))
            .method("POST")
            .body(request.body.clone());
        for (name, value) in &request.headers {
            http = http.header(name.as_str(), value.as_str());
        }
        match client.request_json(&request.url, &http).await {
            Ok(body) => Ok(body),
            Err(error) => Err(match error {
                HttpError::Timeout => QishuiRequestError {
                    message: "汽水接口请求超时，请稍后重试。".to_string(),
                    code: Some("QISHUI_REQUEST_TIMEOUT".to_string()),
                    status_code: None,
                },
                HttpError::Status { status, .. } => QishuiRequestError {
                    message: format!("HTTP {status}"),
                    code: None,
                    status_code: Some(f64::from(status)),
                },
                other => QishuiRequestError {
                    message: other.message(),
                    code: None,
                    status_code: None,
                },
            }),
        }
    }
}

/// `/api/listen/report`：把一次「听满一首」交给提交层。
///
/// 编排全在 [`mineradio_core::listen_report::handle_platform_listen_report`]（回放测试
/// 钉着），这里只读两个 cookie 文件、接真实网络与进程内账本。
///
/// 路由语义照抄 `server.js`：成功 200；失败回 502（`statusCode === 401` 才回 401），
/// 体是 `{accepted, platformSubmitted, error, message}`。
pub(super) async fn listen_report(state: &AppState, body: Option<&[u8]>) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let netease_cookie = read_cookie(state);
    let qishui_cookie = std::fs::read_to_string(qishui_cookie_path(state))
        .map(|text| text.trim().to_string())
        .unwrap_or_default();
    let io = ReqwestListenReportIo {
        state,
        client: state.http.as_deref(),
    };
    match handle_platform_listen_report(
        &io,
        &state.listen_journal,
        &netease_cookie,
        &qishui_cookie,
        &payload,
        now_ms(),
    )
    .await
    {
        Ok(value) => send_json(value, StatusCode::OK),
        Err(RouteError {
            message,
            code,
            status_code,
        }) => {
            state.log(
                Level::Warn,
                "listen-report-failed",
                Fields::new()
                    .str("code", code.as_deref().unwrap_or(""))
                    .str("message", &message),
            );
            let status = if status_code == Some(401.0) {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::BAD_GATEWAY
            };
            let error_field = code.unwrap_or_else(|| message.clone());
            send_json(
                json!({
                    "accepted": false,
                    "platformSubmitted": false,
                    "error": error_field,
                    "message": message,
                }),
                status,
            )
        }
    }
}
