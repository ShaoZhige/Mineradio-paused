//! 各域 handler 共用的小工具：查询参数、时间、cookie 文件定位、JSON 头与 HTTP client。

use crate::AppState;
use axum::http::header;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Response;
use mineradio_http::HttpClient;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;
use url::form_urlencoded;

pub(super) fn query_str<'a>(query: &'a Map<String, Value>, key: &str) -> &'a str {
    query.get(key).and_then(Value::as_str).unwrap_or("")
}

/// 用户数据文件的实际路径。
///
/// 宿主指定的 data root（`MINERADIO_DATA_DIR`，= 安装目录下的 `data/`）优先；
/// 没设置时退回历史布局 `<项目根>/<文件名>`（`public_dir` 的父目录），
/// 这样裸跑服务与回放测试的路径语义完全不变。
pub(super) fn user_data_file(state: &AppState, name: &str) -> std::path::PathBuf {
    if let Some(root) = crate::configured_data_root() {
        return root.join(name);
    }
    state
        .public_dir
        .parent()
        .map(|root| root.join(name))
        .unwrap_or_else(|| std::path::PathBuf::from(name))
}

/// 带环境变量覆盖的数据文件路径：`env_key` 非空时优先，否则退回 [`user_data_file`]。
///
/// QQ / 酷狗 / 汽水 cookie 与汽水令牌都走这个形状（`QQ_COOKIE_FILE` 等），
/// 与 JS 的 `get*CookieFile()` 一致。
pub(super) fn data_file_with_env(
    state: &AppState,
    env_key: &str,
    file_name: &str,
) -> std::path::PathBuf {
    if let Ok(custom) = std::env::var(env_key) {
        if !custom.is_empty() {
            return std::path::PathBuf::from(custom);
        }
    }
    user_data_file(state, file_name)
}

/// 读一个文本凭据文件并去掉首尾空白；缺文件 / 读失败 / 空文件都返回空串。
pub(super) fn read_trimmed_file(path: &std::path::Path) -> String {
    std::fs::read_to_string(path)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// 写文本凭据文件：先建父目录；失败吞掉（JS 的 `save*Cookie` 也吞异常）。
pub(super) fn write_text_file(path: &std::path::Path, text: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, text);
}

/// `query.mid || query.id` 这类「取第一个非空」的语义。
pub(super) fn first_query<'a>(query: &'a Map<String, Value>, keys: &[&str]) -> &'a str {
    keys.iter()
        .map(|key| query_str(query, key))
        .find(|value| !value.is_empty())
        .unwrap_or("")
}

/// `Math.max(min, Math.min(max, parseInt(v || default, 10) || default))`。
pub(super) fn clamped_query_int(
    query: &Map<String, Value>,
    key: &str,
    min: i64,
    max: i64,
    fallback: i64,
) -> i64 {
    let raw = query_str(query, key).trim();
    let parsed = if raw.is_empty() {
        fallback
    } else {
        raw.parse::<i64>().unwrap_or(0)
    };
    let value = if parsed == 0 { fallback } else { parsed };
    value.clamp(min, max)
}

/// `app_version_body` 会读到的环境变量。
///
/// 只收这些键：整个 `std::env::vars()` 不适合塞进 JSON（含无关变量，也可能带上敏感值）。
pub(super) const APP_INFO_ENV_KEYS: [&str; 10] = [
    "MINERADIO_VERSION",
    "MINERADIO_UPDATE_REPOSITORY",
    "GITHUB_REPOSITORY",
    "MINERADIO_UPDATE_OWNER",
    "MINERADIO_UPDATE_REPO",
    "MINERADIO_UPDATE_MANIFEST",
    "MINERADIO_UPDATE_MANIFEST_URL",
    "MINERADIO_UPDATE_MANIFEST_FILE",
    "MINERADIO_UPDATE_MIRRORS",
    "MINERADIO_UPDATE_MIRROR",
];

/// 环境变量快照。缺失的键**不插**（JS 里是 `undefined`，与空串的语义不同）。
pub(super) fn env_snapshot() -> Value {
    let mut map = Map::new();
    for key in APP_INFO_ENV_KEYS {
        if let Ok(value) = std::env::var(key) {
            map.insert(key.to_string(), Value::String(value));
        }
    }
    Value::Object(map)
}

/// 填随机字节。没有 `rand` 依赖，用系统时间 + 进程 id 铺开再打散 ——
/// **这不是密码学随机**，但 `requestId` / `ntes_nuid` 只用来去重与防重放，
/// 且同一次请求里各字段互相独立即可。
pub(super) fn fill_random(out: &mut [u8]) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0)
        .hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    let mut state = hasher.finish();
    for slot in out.iter_mut() {
        // xorshift64*：够用且无依赖。
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *slot = (state & 0xFF) as u8;
    }
}

/// JS 的 `result || fallback`：`null` / `false` / `0` / `""` / `undefined` 都算假。
pub(super) fn js_falsy_result(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => true,
        serde_json::Value::Bool(flag) => !flag,
        serde_json::Value::Number(number) => number.as_f64() == Some(0.0),
        serde_json::Value::String(text) => text.is_empty(),
        _ => false,
    }
}

pub(super) fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or(0.0)
}

/// 上游状态码 → axum 的 [`StatusCode`]。非法值一律按 502（上游坏了）。
pub(super) fn status_of(status: u16) -> StatusCode {
    StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY)
}

/// 空体 + `Cache-Control: no-store`：音频代理失败时的固定形状。
pub(super) fn empty_with_no_store(status: StatusCode) -> Response {
    let mut res = (status, "").into_response();
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// query 里的数字：`Math.max(0, Number(get(key) || 0) || 0)`。
///
/// `Number(null)` 是 0、`Number('')` 也是 0、`Number('abc')` 是 NaN —— JS 用内层 `|| 0`
/// 把 NaN 吃掉，这里用 `f64::max`（它会把 NaN 换成另一个操作数）表达同一件事。
pub(super) fn query_number(query: &Map<String, Value>, key: &str) -> f64 {
    let value = query.get(key).unwrap_or(&Value::Null);
    mineradio_core::js::js_number(value).max(0.0)
}

/// 建一个带默认超时的 HTTP 客户端。服务启动时建一次，所有 handler 共用
/// （`HttpClient` 内部按 (超时, TLS 配置) 缓存 `reqwest::Client`，复用才有意义）。
///
/// TLS 栈由 `MINERADIO_TLS_BACKEND` 等环境变量决定（见 `mineradio_http::tls`）。
/// 配置非法时**打一行红字再回退系统栈**：这里返回 `Option`，没有把错误抛给启动流程的
/// 通道，而让整个服务起不来比"用默认栈继续"更糟。要拿到硬错误请用探针
/// （`examples/tls_probe`，它走 `TlsConfig::from_env` 并直接退出）。
pub(crate) fn new_http_client() -> Option<HttpClient> {
    match HttpClient::from_env() {
        Ok(client) => Some(client),
        Err(err) => {
            eprintln!("[http] TLS 配置非法，回退系统栈：{}", err.message());
            HttpClient::new().ok()
        }
    }
}

/// `readRequestBody` 的解析部分：先按 JSON 解，失败再按 `x-www-form-urlencoded` 解。
/// 两条兜底都是 JS 的原样行为（`JSON.parse` 抛了就 `new URLSearchParams(raw)`），
/// 少了它，前端用表单形式提交的 cookie 会直接 400。
pub(super) fn parse_json_or_form(bytes: &[u8]) -> Value {
    let text = String::from_utf8_lossy(bytes).into_owned();
    if text.is_empty() {
        return json!({});
    }
    if let Ok(value) = serde_json::from_str::<Value>(&text) {
        return value;
    }
    let mut out = Map::new();
    for (key, value) in form_urlencoded::parse(text.as_bytes()) {
        out.insert(key.into_owned(), Value::String(value.into_owned()));
    }
    Value::Object(out)
}
