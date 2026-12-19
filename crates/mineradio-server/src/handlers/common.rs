//! 各域 handler 共用的小工具：查询参数、时间、cookie 文件定位、JSON 头与 HTTP client。

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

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

/// 凭据文件的读缓存：路径 → `(mtime, len)` 签名 + 上次读到的文本。
///
/// cookie / 令牌文件在每个相关请求里都会被读一次（有时一个请求读两三个），
/// 文件通常只在登录/登出时变。这里把「读盘 + UTF-8 解码」换成「`metadata` 比对
/// 签名，命中就复用上次内容」；文件被外部改写（登录、测试里直接 `fs::write`）
/// 时 mtime/len 会变，下一次读即刷新，语义与逐请求重读一致。
///
/// 条目上限 64：路径来自固定的数据目录 + 少量环境变量覆盖，正常只有个位数；
/// 超过就整体清空，避免异常调用方把内存撑大。
const READ_CACHE_CAP: usize = 64;

type FileSig = Option<(Option<SystemTime>, u64)>;

struct ReadCacheEntry {
    sig: FileSig,
    text: Option<String>,
}

static READ_CACHE: Mutex<Option<HashMap<PathBuf, ReadCacheEntry>>> = Mutex::new(None);

fn file_sig(path: &Path) -> FileSig {
    std::fs::metadata(path)
        .ok()
        .map(|meta| (meta.modified().ok(), meta.len()))
}

/// 读文本文件（缓存）：不存在 / 读失败返回 `None`。
pub(super) fn read_raw_file_cached(path: &Path) -> Option<String> {
    let sig = file_sig(path);
    {
        let guard = READ_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = guard.as_ref().and_then(|cache| cache.get(path)) {
            if entry.sig == sig {
                return entry.text.clone();
            }
        }
    }
    // 先取签名再读内容：读的瞬间文件若又被改写，下一请求会看到新签名并重读。
    // 读盘期间不持全局锁（避免一个慢盘读挡住其它 cookie 读取）。
    let text = if sig.is_some() {
        std::fs::read_to_string(path).ok()
    } else {
        None
    };
    let mut guard = READ_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache = guard.get_or_insert_with(HashMap::new);
    if cache.len() >= READ_CACHE_CAP {
        cache.clear();
    }
    cache.insert(
        path.to_path_buf(),
        ReadCacheEntry {
            sig,
            text: text.clone(),
        },
    );
    text
}

fn invalidate_read_cache(path: &Path) {
    if let Ok(mut guard) = READ_CACHE.lock() {
        if let Some(cache) = guard.as_mut() {
            cache.remove(path);
        }
    }
}

/// 读一个文本凭据文件并去掉首尾空白；缺文件 / 读失败 / 空文件都返回空串。
pub(super) fn read_trimmed_file(path: &Path) -> String {
    read_raw_file_cached(path)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// 写文本凭据文件：先建父目录；失败吞掉（JS 的 `save*Cookie` 也吞异常）。
///
/// 写完立即让该路径的读缓存失效：同长度的快速覆写即使 mtime 撞了粒度，
/// 也不会让紧随其后的请求读到旧 cookie。
pub(super) fn write_text_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, text);
    invalidate_read_cache(path);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_trimmed_file_cache_tracks_rewrites_and_writes() {
        let dir = std::env::temp_dir().join(format!(
            "mineradio-cookie-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cookie.txt");
        // 文件不存在 → 空串（并记下 None 签名）；文件出现后必须重读。
        assert_eq!(read_trimmed_file(&path), "");
        std::fs::write(&path, "  MUSIC_U=first  ").unwrap();
        assert_eq!(read_trimmed_file(&path), "MUSIC_U=first");
        // 外部改写（长度变化 → 签名失配）自动重读。
        std::fs::write(&path, "MUSIC_U=external-rewrite-longer").unwrap();
        assert_eq!(read_trimmed_file(&path), "MUSIC_U=external-rewrite-longer");
        // 进程内同长度覆盖：write_text_file 成功即失效缓存，下一次读到新值。
        write_text_file(&path, "MUSIC_U=second");
        assert_eq!(read_trimmed_file(&path), "MUSIC_U=second");
        write_text_file(&path, "MUSIC_U=third!");
        assert_eq!(read_trimmed_file(&path), "MUSIC_U=third!");
        // 删除后不能读回缓存里的旧 cookie。
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read_trimmed_file(&path), "");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
