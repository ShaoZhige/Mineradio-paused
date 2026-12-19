//! `.spotify-credentials.json` / `.spotify-token.json` 的落盘层。
//!
//! 与 `mineradio_core::spotify_auth` 的分工：那边是**纯**的（env + 已读出的文件对象
//! → OAuth 参数、授权 URL、令牌请求体、429 状态机），这边负责**碰磁盘**的那一圈 ——
//! 路径解析、读文件、写文件、删文件。同 `qishui_host` / `handlers` 里 cookie 文件的处理
//! 标准一致：core 不碰 IO，宿主不碰语义。
//!
//! 三件必须照 JS 原样做的事：
//!
//! 1. 🔴 **`MR1` 信封读不出来就当空，但绝不覆盖**。加密本体是 Electron `safeStorage`
//!    （app 绑定），Rust 侧没有对应物。所以读到信封时：读取方看到"未配置 / 没令牌"，
//!    写入方**先备份**原文件再写明文 —— 用户还可能开着旧版，直接覆盖等于把它的授权
//!    悄悄抹掉且无法回滚。
//! 2. **配置文件有候选序列**：env 指定 → `<项目根>/.spotify-credentials.json` →
//!    `<项目根>/spotify-credentials.json`。前面那个存在但**全空**时继续往后找，
//!    与 `readSpotifyFileConfig` 的 `if (config.clientId || …) return` 一致。
//! 3. **写盘是"临时文件 + rename"**：`writeJsonFile` 就是这么做的，避免掉电写出半个 JSON。
//!    权限用 0600（Unix）/ 默认 ACL（Windows），与凭据文件的既有待遇一致。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use mineradio_core::credential_store::is_credential_envelope;
use mineradio_core::spotify_auth::{first_env, oauth_config, DEFAULT_MARKET, DEFAULT_SCOPES};
use mineradio_core::spotify_mapping::{
    client_id_looks_valid, inspect_redirect_uri, normalize_scopes, normalize_text,
};

/// `<项目根>/.spotify-credentials.json`。
pub const CONFIG_FILE_NAME: &str = ".spotify-credentials.json";
/// `<项目根>/.spotify-token.json`。
pub const TOKEN_FILE_NAME: &str = ".spotify-token.json";
/// 过渡期兼容：仓库根还有过一份无点前缀的。
pub const LEGACY_CONFIG_FILE_NAME: &str = "spotify-credentials.json";

/// Spotify 用到的环境变量键。
///
/// `mineradio_core::spotify_auth::first_env` 按 JS 的 `process.env[key]` 取值，所以这里
/// 只把候选键搬进一个对象 —— 不把整份环境塞过去，是因为 `*_FILE` 这类键也会被
/// 路径解析读到，漏一个就变成"文件位置对了但读不到"。
pub const ENV_KEYS: &[&str] = &[
    "SPOTIFY_CLIENT_ID",
    "MINERADIO_SPOTIFY_CLIENT_ID",
    "SPOTIFY_CLIENT_SECRET",
    "MINERADIO_SPOTIFY_CLIENT_SECRET",
    "SPOTIFY_REDIRECT_URI",
    "MINERADIO_SPOTIFY_REDIRECT_URI",
    "SPOTIFY_SCOPES",
    "SPOTIFY_SCOPE",
    "MINERADIO_SPOTIFY_SCOPES",
    "SPOTIFY_MARKET",
    "MINERADIO_SPOTIFY_MARKET",
    "SPOTIFY_CONFIG_FILE",
    "MINERADIO_SPOTIFY_CONFIG_FILE",
    "SPOTIFY_TOKEN_FILE",
    "MINERADIO_SPOTIFY_TOKEN_FILE",
    "SPOTIFY_ACCOUNTS_BASE",
    "SPOTIFY_API_BASE",
];

/// 把上面那些键的当前值拍成 `Value`。
///
/// 每次调用都重新读环境：`cargo test` 里会有用例改写 `std::env`，缓存住会让
/// 用例之间互相污染。
pub fn env_snapshot() -> Value {
    let mut map = serde_json::Map::new();
    for key in ENV_KEYS {
        if let Ok(value) = std::env::var(key) {
            map.insert((*key).to_string(), Value::String(value));
        }
    }
    Value::Object(map)
}

/// `Date.now()`。
pub fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

/// `normalizeText(process.env[key])` 串起来的第一个非空值。
fn env_path(env: &Value, keys: &[&str]) -> String {
    first_env(env, keys)
}

/// `SPOTIFY_CONFIG_FILE || MINERADIO_SPOTIFY_CONFIG_FILE || <root>/.spotify-credentials.json`。
///
/// 注意 `getSpotifyConfigFile()`（**写入**用的那个）**只看 env**，缺省才是默认文件 ——
/// 它不会走候选序列。候选序列只属于读取。
pub fn config_path(env: &Value, root: &Path) -> PathBuf {
    let custom = env_path(
        env,
        &["SPOTIFY_CONFIG_FILE", "MINERADIO_SPOTIFY_CONFIG_FILE"],
    );
    if custom.is_empty() {
        root.join(CONFIG_FILE_NAME)
    } else {
        PathBuf::from(custom)
    }
}

/// `SPOTIFY_TOKEN_FILE || MINERADIO_SPOTIFY_TOKEN_FILE || <root>/.spotify-token.json`。
pub fn token_path(env: &Value, root: &Path) -> PathBuf {
    let custom = env_path(env, &["SPOTIFY_TOKEN_FILE", "MINERADIO_SPOTIFY_TOKEN_FILE"]);
    if custom.is_empty() {
        root.join(TOKEN_FILE_NAME)
    } else {
        PathBuf::from(custom)
    }
}

/// `spotifyConfigFileCandidates()`：env → 默认 → 无点前缀的旧位置，去重保序。
pub fn config_candidates(env: &Value, root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |value: String| {
        let text = normalize_text(&Value::String(value));
        if text.is_empty() {
            return;
        }
        let path = PathBuf::from(text);
        if !out.contains(&path) {
            out.push(path);
        }
    };
    add(env_path(
        env,
        &["SPOTIFY_CONFIG_FILE", "MINERADIO_SPOTIFY_CONFIG_FILE"],
    ));
    add(root.join(CONFIG_FILE_NAME).to_string_lossy().to_string());
    add(root
        .join(LEGACY_CONFIG_FILE_NAME)
        .to_string_lossy()
        .to_string());
    out
}

/// 凭据文件读缓存（P3 性能项）。
///
/// 一次 Spotify Web API 请求里，`spotify_status_value` → `get_config`（配置候选 3 条 + 令牌）
/// → `read_stored_token` → `spotify_web_context` 的 scope 读取 → `SpotifyWebApi::access_token`
/// 会把同一份 `.spotify-token.json` 读并解析 4 次、`.spotify-credentials.json` 读 1 次
/// （候选路径每个还各试一次）。这里按 `(mtime, size)` 签名缓存**已解析**的结果：
/// 签名不变直接复用；文件被外部改写、删除或新建时签名变化会自动重读。
///
/// 进程内写路径（[`write_json_file`] / [`clear_token`]）另做显式失效，覆盖"同一时钟粒度内
/// 同长度覆盖"的极端情况。对外语义不变：损坏 / `MR1` 信封仍然得到 `None`。
const CREDENTIAL_CACHE_CAP: usize = 64;

struct CredentialCacheEntry {
    sig: Option<(Option<SystemTime>, u64)>,
    value: Option<Value>,
}

static CREDENTIAL_CACHE: Mutex<Option<HashMap<PathBuf, CredentialCacheEntry>>> = Mutex::new(None);

fn credential_signature(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    std::fs::metadata(path)
        .ok()
        .map(|meta| (meta.modified().ok(), meta.len()))
}

fn invalidate_credential_cache(path: &Path) {
    let mut cache = CREDENTIAL_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entries) = cache.as_mut() {
        entries.remove(path);
    }
}

fn read_json_credential_uncached(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return None;
    }
    // 先按 JSON 试一次：明文是常态（没装 safeStorage 时 JS 也写明文）。
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        return Some(value);
    }
    // 解析不出来，而且是信封 → 认得出是"加密的"，但对这一版没有可读内容。
    if is_credential_envelope(&Value::String(text.to_string())) {
        return None;
    }
    None
}

/// 读一个 JSON 凭据文件。
///
/// `Ok(None)` 表示"文件不在，或是一份读不出来的 `MR1` 信封"。**不把信封当错误**：
/// 调用方看到的语义就是"这里没有可用配置"，与文件不存在完全一样。
///
/// 走 `(mtime, size)` 签名缓存（见 [`CREDENTIAL_CACHE`]）：文件未变时只花一次 `metadata`
/// 加一次 `Value` clone，不再重复 open/read/parse；文件一变签名即失配并重读。
pub fn read_json_credential(path: &Path) -> Option<Value> {
    let sig = credential_signature(path);
    {
        let cache = CREDENTIAL_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = cache.as_ref().and_then(|entries| entries.get(path)) {
            if entry.sig == sig {
                return entry.value.clone();
            }
        }
    }
    let value = read_json_credential_uncached(path);
    let mut cache = CREDENTIAL_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let entries = cache.get_or_insert_with(HashMap::new);
    if entries.len() >= CREDENTIAL_CACHE_CAP {
        entries.clear();
    }
    entries.insert(
        path.to_path_buf(),
        CredentialCacheEntry {
            sig,
            value: value.clone(),
        },
    );
    value
}

/// `readSpotifyFileConfig()`：逐个候选读，第一个"有内容"的胜出。
///
/// `file` 字段带上真正读到的那个路径（空字符串表示一个都没读到），`source` 随之
/// 是 `"file"` 或 `""` —— 与 JS 的 `normalizeSpotifyFileConfig(raw, file)` 一致。
pub fn read_file_config(env: &Value, root: &Path) -> Value {
    for path in config_candidates(env, root) {
        let Some(parsed) = read_json_credential(&path) else {
            continue;
        };
        let file = path.to_string_lossy().to_string();
        let config = mineradio_core::spotify_mapping::normalize_file_config(&parsed, &file);
        let has_content = ["clientId", "clientSecret", "redirectUri"]
            .iter()
            .any(|key| {
                config
                    .get(*key)
                    .and_then(Value::as_str)
                    .map(|text| !text.is_empty())
                    .unwrap_or(false)
            })
            || config
                .get("scopes")
                .and_then(Value::as_array)
                .map(|items| !items.is_empty())
                .unwrap_or(false)
            || config
                .get("market")
                .and_then(Value::as_str)
                .map(|text| !text.is_empty())
                .unwrap_or(false);
        if has_content {
            return config;
        }
    }
    mineradio_core::spotify_mapping::normalize_file_config(&Value::Null, "")
}

/// 写 JSON 文件：先建目录，再临时文件 + rename。
///
/// 🔴 目标已存在且是 `MR1` 信封时，先拷一份 `<名>.mr1-backup-<毫秒>`。这是唯一一处
/// "破坏性"的写，代价只有一次拷贝；不备份的话，旧版再次启动会解不出自己的令牌。
pub fn write_json_file(path: &Path, payload: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    backup_envelope_once(path);
    let text = serde_json::to_string_pretty(payload).unwrap_or_else(|_| "{}".to_string());
    let tmp = PathBuf::from(format!(
        "{}.tmp-{}",
        path.to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&tmp, text.as_bytes())?;
    let _ = restrict_permissions(&tmp);
    std::fs::rename(&tmp, path)?;
    // 同长度覆盖在同一时钟粒度内可能得到相同的 (mtime, size)；写成功后显式失效，
    // 下一次读取一定重新解析（而不是等到 mtime 跳到下一个刻度）。
    invalidate_credential_cache(path);
    Ok(())
}

/// 原文件是 `MR1` 信封就留一份副本。
fn backup_envelope_once(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    if !is_credential_envelope(&Value::String(text.trim().to_string())) {
        return;
    }
    let stamp = now_ms() as u64;
    let backup = PathBuf::from(format!("{}.mr1-backup-{}", path.to_string_lossy(), stamp));
    if backup.exists() {
        return;
    }
    let _ = std::fs::copy(path, &backup);
    let _ = restrict_permissions(&backup);
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> std::io::Result<()> {
    // Windows 的 ACL 由用户目录继承而来；`server.js` 那边也没有额外的加固。
    Ok(())
}

/// `saveSpotifyConfig(input)`。
///
/// 校验顺序与 JS 一致：**先 Client ID，再回调地址**。错误形状是
/// `{ code, missing }`（`missing` 一律数组，宿主不用判 null）。
pub fn save_config(env: &Value, root: &Path, input: &Value) -> Result<Value, Value> {
    let pick = |keys: &[&str]| -> String {
        for key in keys {
            if let Some(value) = input.get(*key) {
                let text = normalize_text(value);
                if !text.is_empty() {
                    return text;
                }
            }
        }
        String::new()
    };
    let client_id = {
        let explicit = pick(&["clientId", "client_id", "id"]);
        if explicit.is_empty() {
            mineradio_core::spotify_auth::DEFAULT_CLIENT_ID.to_string()
        } else {
            explicit
        }
    };
    let redirect_uri = {
        let explicit = pick(&["redirectUri", "redirect_uri", "callbackUrl", "callback_url"]);
        if explicit.is_empty() {
            mineradio_core::spotify_auth::DEFAULT_REDIRECT_URI.to_string()
        } else {
            explicit
        }
    };
    let scopes = {
        let explicit = match input.get("scopes").or_else(|| input.get("scope")) {
            Some(value) => normalize_scopes(value),
            None => Vec::new(),
        };
        if explicit.is_empty() {
            DEFAULT_SCOPES.iter().map(|s| s.to_string()).collect()
        } else {
            explicit
        }
    };
    let market = {
        let explicit = pick(&["market", "country"]).to_uppercase();
        if explicit.is_empty() {
            let configured =
                normalize_text(&Value::String(DEFAULT_MARKET.to_string())).to_uppercase();
            if configured.is_empty() {
                "US".to_string()
            } else {
                configured
            }
        } else {
            explicit
        }
    };

    if !client_id_looks_valid(&Value::String(client_id.clone())) {
        return Err(json!({
            "code": "SPOTIFY_CLIENT_ID_INVALID",
            "message": "SPOTIFY_CLIENT_ID_INVALID",
            "missing": [],
        }));
    }
    let redirect_check = inspect_redirect_uri(
        &Value::String(redirect_uri.clone()),
        mineradio_core::spotify_auth::DEFAULT_REDIRECT_URI,
    );
    if redirect_check.get("ok") != Some(&Value::Bool(true)) {
        return Err(json!({
            "code": "SPOTIFY_REDIRECT_URI_INVALID",
            "message": "SPOTIFY_REDIRECT_URI_INVALID",
            "redirectUri": redirect_uri,
            "missing": [],
        }));
    }

    let file = config_path(env, root);
    let payload = json!({
        "spotify": {
            "clientId": client_id,
            "redirectUri": redirect_uri,
            "scopes": scopes,
            "market": market,
        }
    });
    write_json_file(&file, &payload).map_err(|error| {
        json!({
            "code": "SPOTIFY_CONFIG_WRITE_FAILED",
            "message": error.to_string(),
            "missing": [],
        })
    })?;

    Ok(json!({
        "provider": "spotify",
        "ok": true,
        "saved": true,
        "credentialsFile": file.to_string_lossy(),
        "credentialsFileExists": file.exists(),
        "clientId": client_id,
        "redirectUri": redirect_uri,
        "scope": scopes.join(" "),
        "market": market,
    }))
}

/// `readStoredSpotifyToken()`。
///
/// 文件不在、或读不出信封时返回**同形状的零值**（`file` 仍然是路径，好让界面能显示
/// "令牌文件在哪"）。`invalid: true` 只在"文件在但内容坏了"时出现。
pub fn read_stored_token(env: &Value, root: &Path) -> Value {
    let file = token_path(env, root);
    let file_text = file.to_string_lossy().to_string();
    let empty = |invalid: bool| {
        let mut body = json!({
            "file": file_text,
            "accessToken": "",
            "refreshToken": "",
            "tokenType": "",
            "scope": "",
            "expiresAt": 0,
            "createdAt": 0,
            "authorizedAt": 0,
        });
        if invalid {
            body["invalid"] = Value::Bool(true);
        }
        body
    };
    if !file.exists() {
        return empty(false);
    }
    let Some(raw) = read_json_credential(&file) else {
        // 信封（或纯坏文件）：对调用方等于"没令牌"。
        return empty(true);
    };
    let text = |keys: &[&str]| -> String {
        for key in keys {
            if let Some(value) = raw.get(*key) {
                let normalized = normalize_text(value);
                if !normalized.is_empty() {
                    return normalized;
                }
            }
        }
        String::new()
    };
    let number = |keys: &[&str]| -> f64 {
        for key in keys {
            if let Some(value) = raw.get(*key) {
                let parsed = mineradio_core::js::js_number(value);
                if parsed != 0.0 && !parsed.is_nan() {
                    return parsed;
                }
            }
        }
        0.0
    };
    let token_type = {
        let explicit = text(&["tokenType", "token_type"]);
        if explicit.is_empty() {
            "Bearer".to_string()
        } else {
            explicit
        }
    };
    let scope = {
        let explicit = text(&["scope"]);
        if !explicit.is_empty() {
            explicit
        } else {
            match raw.get("scopes") {
                Some(Value::Array(items)) => items
                    .iter()
                    .map(mineradio_core::js::js_string)
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => String::new(),
            }
        }
    };
    json!({
        "file": file_text,
        "accessToken": text(&["accessToken", "access_token"]),
        "refreshToken": text(&["refreshToken", "refresh_token"]),
        "tokenType": token_type,
        "scope": scope,
        "expiresAt": number(&["expiresAt", "expires_at"]),
        "createdAt": number(&["createdAt", "created_at"]),
        "authorizedAt": number(&["authorizedAt", "authorized_at"]),
    })
}

/// `String(v)` 之后取第一个非空的键值。
fn payload_text(payload: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(value) = payload.get(*key) {
            let text = normalize_text(value);
            if !text.is_empty() {
                return text;
            }
        }
    }
    String::new()
}

/// `saveSpotifyOAuthToken(payload)`。
///
/// `refreshToken` 缺省时**沿用旧令牌**（Spotify 的刷新应答通常不带新的 refresh token，
/// 覆盖成空会让下一次刷新直接失效）。`authorizedAt` 只在 `newAuthorization` 时刷成现在。
pub fn save_oauth_token(env: &Value, root: &Path, payload: &Value) -> Result<Value, Value> {
    let previous = read_stored_token(env, root);
    let previous_text = |key: &str| -> String {
        previous
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let expires_in = {
        let raw = match payload
            .get("expires_in")
            .or_else(|| payload.get("expiresIn"))
        {
            Some(value) => mineradio_core::js::js_number(value),
            None => 0.0,
        };
        let base = if raw.is_finite() && raw != 0.0 {
            raw
        } else {
            3600.0
        };
        base.max(60.0)
    };
    let now = now_ms();
    let access_token = payload_text(payload, &["access_token", "accessToken"]);
    let refresh_token = {
        let explicit = payload_text(payload, &["refresh_token", "refreshToken"]);
        if explicit.is_empty() {
            previous_text("refreshToken")
        } else {
            explicit
        }
    };
    if access_token.is_empty() && refresh_token.is_empty() {
        return Err(json!({
            "code": "SPOTIFY_TOKEN_MISSING",
            "message": "SPOTIFY_TOKEN_MISSING",
            "missing": [],
        }));
    }
    let token_type = {
        let explicit = payload_text(payload, &["token_type", "tokenType"]);
        if explicit.is_empty() {
            "Bearer".to_string()
        } else {
            explicit
        }
    };
    let scope = {
        let explicit = payload_text(payload, &["scope"]);
        if !explicit.is_empty() {
            explicit
        } else {
            let carried = previous_text("scope");
            if carried.is_empty() {
                DEFAULT_SCOPES.join(" ")
            } else {
                carried
            }
        }
    };
    let expires_at = {
        let explicit = match payload
            .get("expiresAt")
            .or_else(|| payload.get("expires_at"))
        {
            Some(value) => mineradio_core::js::js_number(value),
            None => 0.0,
        };
        if explicit != 0.0 && explicit.is_finite() {
            explicit
        } else {
            now + expires_in * 1000.0
        }
    };
    let new_authorization = payload
        .get("newAuthorization")
        .or_else(|| payload.get("new_authorization"))
        .map(mineradio_core::js::js_truthy)
        .unwrap_or(false);
    let authorized_at = if new_authorization {
        now
    } else {
        let explicit = match payload
            .get("authorizedAt")
            .or_else(|| payload.get("authorized_at"))
        {
            Some(value) => mineradio_core::js::js_number(value),
            None => 0.0,
        };
        let carried = previous
            .get("authorizedAt")
            .map(mineradio_core::js::js_number)
            .unwrap_or(0.0);
        let chosen = if explicit != 0.0 && explicit.is_finite() {
            explicit
        } else {
            carried
        };
        if chosen != 0.0 && chosen.is_finite() {
            chosen
        } else {
            now
        }
    };

    let file = token_path(env, root);
    let payload = json!({
        "accessToken": access_token,
        "refreshToken": refresh_token,
        "tokenType": token_type,
        "scope": scope,
        "expiresAt": expires_at,
        "createdAt": now,
        "authorizedAt": authorized_at,
    });
    write_json_file(&file, &payload).map_err(|error| {
        json!({
            "code": "SPOTIFY_TOKEN_WRITE_FAILED",
            "message": error.to_string(),
            "missing": [],
        })
    })?;

    Ok(json!({
        "provider": "spotify",
        "loggedIn": !access_token.is_empty(),
        "tokenConfigured": !(access_token.is_empty() && refresh_token.is_empty()),
        "expiresAt": expires_at,
        "scope": scope,
    }))
}

/// `clearSpotifyToken()`：删文件，别的状态（profile 缓存、限流）由调用方负责。
pub fn clear_token(env: &Value, root: &Path) -> Value {
    let file = token_path(env, root);
    if file.exists() {
        let _ = std::fs::remove_file(&file);
    }
    invalidate_credential_cache(&file);
    json!({ "ok": true, "provider": "spotify", "loggedIn": false })
}

/// `getSpotifyConfig()` —— **纯本地**的那一层，不含 `/v1/me`。
///
/// `loggedIn` 恒为 `false`：这一层在 JS 里也是这么写的，登录态由
/// [`crate::handlers`] 的 status 根据令牌补上。
pub fn get_config(env: &Value, root: &Path) -> Value {
    let file_config = read_file_config(env, root);
    let oauth = oauth_config(env, &file_config);
    let token = read_stored_token(env, root);

    let token_text = |key: &str| -> String {
        token
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let token_number = |key: &str| -> f64 {
        token
            .get(key)
            .map(mineradio_core::js::js_number)
            .unwrap_or(0.0)
    };
    let credentials_file = oauth
        .get("credentialsFile")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let token_file = token_text("file");
    let credentials_file_exists =
        !credentials_file.is_empty() && Path::new(&credentials_file).exists();
    let token_file_exists = !token_file.is_empty() && Path::new(&token_file).exists();

    let client_id = oauth
        .get("clientId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let client_secret = oauth
        .get("clientSecret")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let client_credentials_configured = !client_id.is_empty() && !client_secret.is_empty();
    let oauth_configured = oauth.get("configured") == Some(&Value::Bool(true));
    let access_token = token_text("accessToken");
    let refresh_token = token_text("refreshToken");
    let token_configured = !(access_token.is_empty() && refresh_token.is_empty());
    let token_ready = !access_token.is_empty() && now_ms() < token_number("expiresAt") - 30_000.0;
    let ignored_custom = oauth
        .get("ignoredCustomClient")
        .map(mineradio_core::js::js_truthy)
        .unwrap_or(false);

    let message = if ignored_custom {
        "检测到旧的自定义 Client ID 与内置回调不匹配，已临时使用内置客户端；可直接打开官方授权。"
            .to_string()
    } else if client_credentials_configured || token_configured {
        "Spotify Web API 已接入；播放仍会按匹配源自动换源。".to_string()
    } else {
        "Spotify 已内置桌面客户端，可直接打开官方授权；桌面端使用 PKCE，不保存 Client Secret。"
            .to_string()
    };

    let mut missing: Vec<String> = Vec::new();
    if client_id.is_empty() {
        missing.push("SPOTIFY_CLIENT_ID".to_string());
    }
    let mut client_credentials_missing: Vec<String> = Vec::new();
    if client_id.is_empty() {
        client_credentials_missing.push("SPOTIFY_CLIENT_ID".to_string());
    }
    if client_secret.is_empty() {
        client_credentials_missing.push("SPOTIFY_CLIENT_SECRET".to_string());
    }

    json!({
        "provider": "spotify",
        "configured": client_credentials_configured || oauth_configured || token_configured,
        "loggedIn": false,
        "clientId": client_id,
        "clientSecret": client_secret,
        "redirectUri": oauth.get("redirectUri").cloned().unwrap_or_else(|| json!("")),
        "clientIdValid": oauth.get("clientIdValid").cloned().unwrap_or_else(|| json!(false)),
        "redirectValid": oauth.get("redirectValid").cloned().unwrap_or_else(|| json!(false)),
        "scopes": oauth.get("scopes").cloned().unwrap_or_else(|| json!([])),
        "scope": oauth.get("scope").cloned().unwrap_or_else(|| json!("")),
        "market": oauth.get("market").cloned().unwrap_or_else(|| json!("")),
        "clientCredentialsConfigured": client_credentials_configured,
        "clientCredentialsMissing": client_credentials_missing,
        "oauthConfigured": oauth_configured,
        "oauthMissing": oauth.get("missing").cloned().unwrap_or_else(|| json!([])),
        "tokenConfigured": token_configured,
        "tokenFileExists": token_file_exists,
        "tokenReady": token_ready,
        "authorizedAt": token_number("authorizedAt"),
        "tokenFile": token_file,
        "credentialsFile": credentials_file,
        "credentialsFileExists": credentials_file_exists,
        "localConfigMissing": false,
        "configSource": oauth.get("configSource").cloned().unwrap_or_else(|| json!("bundled")),
        "ignoredCustomClient": ignored_custom,
        "missing": missing,
        "playbackMode": "recommend-match",
        "capabilities": {
            "search": client_credentials_configured || token_configured,
            "metadata": client_credentials_configured || token_configured,
            "lyric": false,
            "playableUrl": false,
            "userPlaylists": token_configured,
            "likedTracks": token_configured,
        },
        "message": message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mineradio-spotify-{}-{}-{}",
            name,
            std::process::id(),
            now_ms() as u64
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    #[test]
    fn default_config_needs_no_file_and_is_configured_by_the_bundled_client() {
        let root = temp_root("default");
        let config = get_config(&json!({}), &root);
        assert_eq!(config["configured"], json!(true));
        assert_eq!(config["loggedIn"], json!(false));
        assert_eq!(
            config["clientId"],
            json!(mineradio_core::spotify_auth::DEFAULT_CLIENT_ID)
        );
        assert_eq!(config["configSource"], json!("bundled"));
        assert_eq!(config["tokenConfigured"], json!(false));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saving_a_malformed_client_id_is_rejected_before_anything_is_written() {
        let root = temp_root("badid");
        let error = save_config(&json!({}), &root, &json!({ "clientId": "短" })).unwrap_err();
        assert_eq!(error["code"], json!("SPOTIFY_CLIENT_ID_INVALID"));
        assert!(!config_path(&json!({}), &root).exists(), "校验失败不能落盘");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saving_a_loopback_redirect_without_a_port_is_rejected() {
        let root = temp_root("badredirect");
        let error = save_config(
            &json!({}),
            &root,
            &json!({ "redirectUri": "http://127.0.0.1/login" }),
        )
        .unwrap_err();
        assert_eq!(error["code"], json!("SPOTIFY_REDIRECT_URI_INVALID"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_custom_client_with_the_bundled_redirect_falls_back_to_the_bundled_client() {
        // 这是 JS 里 `staleCustomClient` 的那条岔路：自定义 Client ID 配内置回调，
        // Spotify 会回 `redirect_uri: Not matching configuration`，所以读配置时回退。
        let root = temp_root("stale");
        save_config(
            &json!({}),
            &root,
            &json!({
                "clientId": "0123456789abcdef",
                "redirectUri": "http://127.0.0.1:5588/login",
                "scopes": ["user-read-private"]
            }),
        )
        .expect("合法配置应当保存");
        let config = get_config(&json!({}), &root);
        assert_eq!(config["configSource"], json!("bundled-fallback"));
        assert_eq!(config["ignoredCustomClient"], json!(true));
        assert_eq!(
            config["clientId"],
            json!(mineradio_core::spotify_auth::DEFAULT_CLIENT_ID)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_custom_client_with_its_own_redirect_is_honored() {
        // 用户自己的应用登记了 43879/callback：这组合是合法的，必须原样生效。
        let root = temp_root("custom");
        save_config(
            &json!({}),
            &root,
            &json!({
                "clientId": "0123456789abcdef",
                "redirectUri": "http://127.0.0.1:43879/callback"
            }),
        )
        .expect("合法配置应当保存");
        let config = get_config(&json!({}), &root);
        assert_eq!(config["clientId"], json!("0123456789abcdef"));
        assert_eq!(
            config["redirectUri"],
            json!("http://127.0.0.1:43879/callback")
        );
        assert_eq!(config["configSource"], json!("file"));
        assert_eq!(config["ignoredCustomClient"], json!(false));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saving_a_token_keeps_the_previous_refresh_token_when_the_answer_lacks_one() {
        let root = temp_root("refresh");
        save_oauth_token(
            &json!({}),
            &root,
            &json!({
                "access_token": "first",
                "refresh_token": "keep-me",
                "expires_in": 3600
            }),
        )
        .expect("第一次应当写成功");
        save_oauth_token(
            &json!({}),
            &root,
            &json!({
                "access_token": "second",
                "expires_in": 3600
            }),
        )
        .expect("刷新应当写成功");
        let token = read_stored_token(&json!({}), &root);
        assert_eq!(token["accessToken"], json!("second"));
        assert_eq!(token["refreshToken"], json!("keep-me"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_token_file_with_neither_access_nor_refresh_is_rejected() {
        let root = temp_root("notoken");
        let error = save_oauth_token(&json!({}), &root, &json!({})).unwrap_err();
        assert_eq!(error["code"], json!("SPOTIFY_TOKEN_MISSING"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clearing_the_token_removes_the_file_and_leaves_the_config_alone() {
        let root = temp_root("clear");
        save_config(&json!({}), &root, &json!({})).expect("默认配置应当保存");
        save_oauth_token(&json!({}), &root, &json!({ "access_token": "x" })).expect("写令牌");
        let cleared = clear_token(&json!({}), &root);
        assert_eq!(cleared["loggedIn"], json!(false));
        assert!(!token_path(&json!({}), &root).exists());
        assert!(config_path(&json!({}), &root).exists(), "登出不能动配置");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_mr1_envelope_reads_as_absent_but_is_backed_up_before_being_overwritten() {
        let root = temp_root("envelope");
        let file = token_path(&json!({}), &root);
        std::fs::write(&file, format!("MR1{}", "A".repeat(80))).expect("写信封");
        let token = read_stored_token(&json!({}), &root);
        assert_eq!(token["accessToken"], json!(""));
        assert_eq!(token["invalid"], json!(true), "读不出内容要标出来");
        save_oauth_token(&json!({}), &root, &json!({ "access_token": "fresh" })).expect("写令牌");
        let backups: Vec<_> = std::fs::read_dir(&root)
            .expect("列目录")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".mr1-backup-"))
            .collect();
        assert_eq!(backups.len(), 1, "覆盖信封前必须留一份副本");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn credential_cache_follows_rewrites_and_clear_token() {
        let root = temp_root("cred-cache");
        let env = json!({});
        let token_file = token_path(&env, &root);
        std::fs::write(&token_file, "{\"accessToken\":\"token-one\"}").expect("写令牌");
        assert_eq!(
            read_stored_token(&env, &root)["accessToken"],
            json!("token-one")
        );
        // 第二次读命中缓存，值不变。
        assert_eq!(
            read_stored_token(&env, &root)["accessToken"],
            json!("token-one")
        );

        // 进程内同长度覆盖：write_json_file 成功后显式失效缓存。
        write_json_file(&token_file, &json!({ "accessToken": "token-two" })).expect("覆盖令牌");
        assert_eq!(
            read_stored_token(&env, &root)["accessToken"],
            json!("token-two")
        );

        // 外部改写（size 变化）：签名失配，自动重读。
        std::fs::write(&token_file, "{\"accessToken\":\"token-external-longer\"}")
            .expect("外部改写");
        assert_eq!(
            read_stored_token(&env, &root)["accessToken"],
            json!("token-external-longer")
        );

        // 删除后不能读回缓存里的旧令牌。
        clear_token(&env, &root);
        assert_eq!(read_stored_token(&env, &root)["accessToken"], json!(""));
        assert_eq!(read_stored_token(&env, &root)["invalid"], Value::Null);
        let _ = std::fs::remove_dir_all(&root);
    }
}
