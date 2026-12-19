//! `/api` 的分发判定。
//!
//! 这一层只做**判定**，不碰 handler：给定「路径 + 方法 + 彩蛋门是否解锁」，
//! 返回一个 [`ApiOutcome`]，由 `lib.rs` 转成 HTTP 响应（放行时交给
//! `handlers::dispatch`）。这样判定本身可以纯函数测试，不用起服务。
//!
//! 判定顺序照抄 `server.js`（顺序在彩蛋门与方式守卫之间有可观测差别，虽然当前
//! 两个集合没有交集 —— 将来加了交集就会踩到，所以别调换）：
//!
//! 1. 路径不在表里 → 掉到静态分支（JS 也是这样，最终是 404 `Not Found`）
//! 2. 受彩蛋门保护且门未解锁 → 423
//! 3. 方法守卫不符 → 405 + 该路由自己的应答体
//! 4. 否则 → 放行，由 `handlers::dispatch` 按 `handlers::routes::ROUTES` 调 handler
//!    （路由表与 `API_ROUTES` 的一致性由 `handlers::routes` 的单测钉住）。
//!
//! 501 只保留在两处**真实**未实现的地方：网易云 `/api/listen/total`（等登录态/上游
//! 调用搬完）与没有 QR 宿主时的汽水扫码两条；由 handler 自己回，不再作为分发兜底。
//!
//! `/` 与 `/favicon.ico` 也在表里，但它们由静态兜底处理；这个模块只接 `/api` 前缀。

use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use mineradio_core::api_routes::{
    find_api_route, is_login_easter_egg_protected, login_easter_egg_gate_unlocked,
    LOGIN_EASTER_EGG_GATE_ENV, LOGIN_EASTER_EGG_GATE_VERSION,
};
use mineradio_core::server_common::JSON_HEADERS;

/// 分发判定的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApiOutcome {
    /// 表里没有这条路径：交给静态兜底（与 JS 掉到静态分支等价）。
    Unknown,
    /// 方法守卫不符，附带该路由自己的 405 应答体。
    MethodNotAllowed(Value),
    /// 登录彩蛋未解锁。
    EasterEggLocked,
    /// 判定通过：交给 `handlers::dispatch` 调用路由表里的 handler。
    Allow,
}

/// 纯判定：路径 + 方法 + 门状态 → 该走哪条分支。
pub(crate) fn resolve_api(path: &str, method: &str, gate_unlocked: bool) -> ApiOutcome {
    let Some(route) = find_api_route(path) else {
        return ApiOutcome::Unknown;
    };
    if is_login_easter_egg_protected(path) && !gate_unlocked {
        return ApiOutcome::EasterEggLocked;
    }
    if route.rejects_method(method) {
        let body = route.guard_payload().unwrap_or_else(|| json!({}));
        return ApiOutcome::MethodNotAllowed(body);
    }
    ApiOutcome::Allow
}

/// 门文件路径（环境变量为空 = 未配置 = 恒放行）。
///
/// 与 JS 一样在**启动时**读一次就定下来（`server.js` 里是模块级 `const`），
/// 不是每个请求现读 —— 否则热改环境变量会让行为在运行中漂移。
pub(crate) fn gate_file_from_env(
    env: impl Fn(&str) -> Option<String>,
) -> Option<std::path::PathBuf> {
    env(LOGIN_EASTER_EGG_GATE_ENV)
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
}

/// 门版本号（环境变量优先，缺省用常量）。
pub(crate) fn gate_version_from_env(env: impl Fn(&str) -> Option<String>) -> String {
    env(LOGIN_EASTER_EGG_GATE_VERSION_ENV_NAME)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| LOGIN_EASTER_EGG_GATE_VERSION.to_string())
}

/// 版本号用的环境变量名。`api_routes` 里只有门**文件**的环境变量名，版本号这个
/// 之前没人用，单独放这里。
const LOGIN_EASTER_EGG_GATE_VERSION_ENV_NAME: &str = "MINERADIO_LOGIN_EASTER_EGG_GATE_VERSION";

/// 按启动时定下的门配置判定当前是否放行。
///
/// 文件读失败按「拒绝」处理（与 JS 的 `catch => false` 一致）；文件为 `None`
/// （未配置）时恒放行，且**不读盘**。
///
/// 配置了门文件时，每个 `/api` 请求原本都要 `read_to_string` + 解析一遍 JSON。
/// 这里按「路径 + 版本 + mtime + 文件大小」做签名缓存：文件未变直接复用上次的
/// 判定结果（只多一次 `metadata`），文件一变（或消失/出现）签名不同即重读重算，
/// 行为与逐请求重读一致。门锁状态是外部进程写的，不能只靠进程内失效。
pub(crate) fn gate_unlocked(file: Option<&std::path::Path>, version: &str) -> bool {
    let Some(path) = file else {
        return login_easter_egg_gate_unlocked("", None, version);
    };
    // 读失败（不存在/无权限）记为 `None` 签名；文件出现或恢复后签名会变。
    let sig = std::fs::metadata(path)
        .ok()
        .map(|meta| (meta.modified().ok(), meta.len()));
    let cache = GATE_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(cached) = cache.as_ref() {
        if cached.path == path && cached.version == version && cached.sig == sig {
            return cached.unlocked;
        }
    }
    // 读盘 + 解析期间不持锁：只让同路径/同版本/同签名的命中走快路径。
    drop(cache);
    let text = if sig.is_some() {
        std::fs::read_to_string(path).ok()
    } else {
        None
    };
    let unlocked =
        login_easter_egg_gate_unlocked(&path.to_string_lossy(), text.as_deref(), version);
    let mut cache = GATE_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *cache = Some(GateCache {
        path: path.to_path_buf(),
        version: version.to_string(),
        sig,
        unlocked,
    });
    unlocked
}

/// [`gate_unlocked`] 的缓存项：门文件路径、门版本、文件签名与上次判定。
struct GateCache {
    path: std::path::PathBuf,
    version: String,
    /// `(mtime, len)`；`None` 表示 `metadata` 失败（文件不存在/无权限）。
    sig: Option<(Option<std::time::SystemTime>, u64)>,
    unlocked: bool,
}

static GATE_CACHE: std::sync::Mutex<Option<GateCache>> = std::sync::Mutex::new(None);

/// [`JSON_HEADERS`] 的键全小写版本 —— `HeaderName` 只接受小写字面量，而 `JSON_HEADERS`
/// 里的键是给人看的（`Content-Type`）。两边的对应关系由单测钉住。
const JSON_HEADER_NAMES: [&str; 5] = [
    "content-type",
    "access-control-allow-origin",
    "cache-control",
    "pragma",
    "expires",
];

/// `sendJSON(res, data, status)` 的等价物：五个头一字不差，体是紧凑 JSON。
pub(crate) fn send_json(body: Value, status: StatusCode) -> Response {
    // `JSON.stringify` 不换行；`serde_json::to_string` 同样紧凑。
    let text = serde_json::to_string(&body).unwrap_or_else(|_| "null".to_string());
    let mut res = (status, text).into_response();
    let headers = res.headers_mut();
    for (name, (_, value)) in JSON_HEADER_NAMES.iter().zip(JSON_HEADERS) {
        headers.insert(*name, HeaderValue::from_static(value));
    }
    res
}

/// 彩蛋门未解锁时的应答（423）。
pub(crate) fn easter_egg_locked() -> Response {
    send_json(
        json!({
            "ok": false,
            "unlocked": false,
            "error": "LOGIN_EASTER_EGG_LOCKED",
            "message": "请先完成登录彩蛋解锁。",
        }),
        StatusCode::LOCKED,
    )
}

/// 尚未实现的应答（501）。
///
/// 只给两处真实兼容桩用：网易云 `listen/total` 与无宿主时的汽水扫码；另外
/// `handlers::dispatch` 在路由表失配时用它做防御性兜底（单测保证不会发生）。
pub(crate) fn not_implemented(path: &str, method: &str) -> Response {
    send_json(
        json!({
            "ok": false,
            "reason": "NOT_IMPLEMENTED",
            "path": path,
            "method": method,
            "detail": "该路由尚未实现",
        }),
        StatusCode::NOT_IMPLEMENTED,
    )
}

#[cfg(test)]
mod tests {
    use axum::http::header;

    use super::*;

    #[test]
    fn unknown_path_falls_through() {
        assert_eq!(
            resolve_api("/api/does-not-exist", "GET", true),
            ApiOutcome::Unknown
        );
        // 前缀对但更长，也不能命中 `/api/search`
        assert_eq!(
            resolve_api("/api/search/x", "GET", true),
            ApiOutcome::Unknown
        );
    }

    #[test]
    fn guarded_route_keeps_its_own_405_body() {
        let outcome = resolve_api("/api/listen/report", "GET", true);
        let ApiOutcome::MethodNotAllowed(body) = outcome else {
            panic!("应为 405：{outcome:?}");
        };
        assert_eq!(body["accepted"], json!(false));
        assert_eq!(body["error"], json!("METHOD_NOT_ALLOWED"));

        // 形状不同的另一条：qishui 用 reason 而不是 error
        let ApiOutcome::MethodNotAllowed(body) =
            resolve_api("/api/qishui/signature/authorize", "GET", true)
        else {
            panic!("应为 405");
        };
        assert_eq!(body["provider"], json!("qishui"));
        assert_eq!(body["reason"], json!("method_not_allowed"));
        assert!(body.get("error").is_none());
    }

    #[test]
    fn guard_accepts_the_matching_method() {
        assert_eq!(
            resolve_api("/api/listen/report", "POST", true),
            ApiOutcome::Allow
        );
        // 大小写不敏感 —— Node 的 `req.method` 恒大写，但如果哪天变了别在这里炸
        assert_eq!(
            resolve_api("/api/listen/report", "post", true),
            ApiOutcome::Allow
        );
    }

    #[test]
    fn easter_egg_gate_wins_over_the_guard() {
        // 门锁着时，受保护路由一律 423 —— 优先级高于方式守卫（虽然当前没有交集）
        assert_eq!(
            resolve_api("/api/login/cookie", "GET", false),
            ApiOutcome::EasterEggLocked
        );
        assert_eq!(
            resolve_api("/api/login/cookie", "GET", true),
            ApiOutcome::Allow
        );
        // 不受保护的路由不看门
        assert_eq!(resolve_api("/api/search", "GET", false), ApiOutcome::Allow);
    }

    #[test]
    fn gate_env_defaults_to_the_bundled_version() {
        assert!(gate_file_from_env(|_| None).is_none());
        assert!(gate_file_from_env(|_| Some(String::new())).is_none());
        assert_eq!(
            gate_file_from_env(
                |key| (key == LOGIN_EASTER_EGG_GATE_ENV).then(|| "/g.json".to_string())
            ),
            Some(std::path::PathBuf::from("/g.json"))
        );
        assert_eq!(
            gate_version_from_env(|_| None),
            LOGIN_EASTER_EGG_GATE_VERSION
        );
        assert_eq!(
            gate_version_from_env(
                |key| (key == LOGIN_EASTER_EGG_GATE_VERSION_ENV_NAME).then(|| "v9".to_string())
            ),
            "v9"
        );
        // 空串要走暗许值，不是空版本号
        assert_eq!(
            gate_version_from_env(
                |key| (key == LOGIN_EASTER_EGG_GATE_VERSION_ENV_NAME).then(String::new)
            ),
            LOGIN_EASTER_EGG_GATE_VERSION
        );
    }

    #[test]
    fn header_name_list_tracks_json_headers() {
        for (lower, (pretty, _)) in JSON_HEADER_NAMES.iter().zip(JSON_HEADERS) {
            assert_eq!(
                *lower,
                pretty.to_ascii_lowercase(),
                "头名列表与 JSON_HEADERS 错位"
            );
        }
    }

    #[test]
    fn send_json_writes_the_five_headers() {
        let res = send_json(json!({"a":1}), StatusCode::OK);
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json; charset=utf-8"
        );
        assert_eq!(
            res.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "*"
        );
        assert_eq!(
            res.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store, no-cache, must-revalidate, proxy-revalidate"
        );
        assert_eq!(res.headers().get(header::PRAGMA).unwrap(), "no-cache");
        assert_eq!(res.headers().get(header::EXPIRES).unwrap(), "0");
    }

    #[test]
    fn gate_unlocked_refreshes_when_file_signature_changes() {
        let dir = std::env::temp_dir().join(format!(
            "mineradio-gate-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gate.json");
        let version = LOGIN_EASTER_EGG_GATE_VERSION;
        let unlocked_body = format!(
            r#"{{"gateVersion":"{version}","cookieResetVersion":"{version}","resetComplete":true,"unlocked":true}}"#
        );
        let locked_body = format!(
            r#"{{"gateVersion":"{version}","cookieResetVersion":"{version}","resetComplete":true,"unlocked":false}}"#
        );

        // 文件不存在 → 拒绝（与逐请求重读的语义一致）。
        assert!(!gate_unlocked(Some(&path), version));
        // 写入未解锁内容（长度与解锁内容只差 1 字节）→ 仍拒绝。
        std::fs::write(&path, &locked_body).unwrap();
        assert!(!gate_unlocked(Some(&path), version));
        // 原地改成解锁内容 → 签名变化，必须刷新为放行。
        std::fs::write(&path, &unlocked_body).unwrap();
        assert!(gate_unlocked(Some(&path), version));
        // 同样的内容、同样的签名 → 命中缓存仍然是放行。
        assert!(gate_unlocked(Some(&path), version));
        // 改回解锁态但版本不符 → 版本参与缓存键，必须重新判定为拒绝。
        std::fs::write(&path, &unlocked_body).unwrap();
        assert!(!gate_unlocked(Some(&path), "other-version"));
        assert!(gate_unlocked(Some(&path), version));
        // 删掉门文件 → metadata 失败，签名变化，回到拒绝。
        std::fs::remove_file(&path).unwrap();
        assert!(!gate_unlocked(Some(&path), version));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
