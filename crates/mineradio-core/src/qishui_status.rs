//! 汽水的**本地状态层**：`server/qishui-api.js` 的 `getQishuiStatus`。
//!
//! 这一层不出网。它只回答"这台机器上算不算登录了"：cookie 里有没有 passport 会话、
//! 旧版开放平台的 access-token 在不在、OAuth 有没有配好、本机官方客户端的签名桥是什么状态。
//!
//! # 与 JS 的分工（重要）
//!
//! JS 的 `/api/qishui/status` 是 [`get_status`] **加一层可选增强**：`handleQishuiStatus`
//! 在 `webSession` 为真时去打一组 `/luna/pc/*` 拿真实昵称与会员状态，失败则整单降级成
//! `qishuiSessionFailure`（那个分支会**把 `loggedIn` 强行改成 `false`**）。
//!
//! Rust 第一版**没有**这层增强，所以路由在"已登录"时直接回 [`get_status`] 的原始结果。
//! 这与 JS 刻意不同，取舍写在 `crates/mineradio-server/src/handlers.rs` 的
//! `qishui_status` 注释里：宁可少几个 profile 字段，也不能因为"还没实现验证"就报未登录。
//! 浏览 / 搜索 / 歌单 / 歌词走的都只是 web 通道（带 cookie），不需要那层验证。
//!
//! # 两处判定不许合并
//!
//! `qishuiCookieHasLogin`（这一层用的）是**只看键名在不在**的正则：
//! `(?:^|;\s*)(?:sessionid|…)=` —— `sessionid=` 这种空值**算登录**。
//! `qishui_qr_login::has_login_cookie` 那份要求值非空 —— `sessionid=` **算未登录**。
//! 两个都照抄才有意义，统一成一个会改掉其中一侧的既有行为（见 `platform_capabilities`
//! 模块头与 `qishui_qr_login` 的注释）。

use regex::Regex;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

use crate::js::js_string;
use crate::qishui_auth::parse_cookie_string;

/// 旧版开放平台的授权范围。与 JS 的 `QISHUI_SCOPE` 一致。
pub const SCOPE: &str = "luna.openapi.platform.play_core";

/// 本机官方客户端签名桥的状态。字段逐个对应 `getQishuiClientBridgeStatus()`。
///
/// 它是**宿主注入**而不是在这里算的：读客户端安装目录、校验原生模块都要碰文件系统，
/// 属于宿主层；这一层只负责把它原样放进应答。
pub type SignatureBridge = Value;

/// [`get_status`] 需要的全部外部状态。字段来源见每一项的注释。
#[derive(Debug, Clone, Default)]
pub struct StatusDeps {
    /// `qishuiAccessTokenInfo().token` —— 已归一化（去 `Bearer `、挑出 `access-token: x`）。
    pub token: String,
    /// `qishuiAccessTokenInfo().file` —— token 文件绝对路径（`QISHUI_TOKEN_FILE` 可覆盖）。
    pub token_file: String,
    /// `qishuiAccessTokenInfo().source` —— `env:KEY` 或 `file` 或空。
    pub token_source: String,
    /// `getQishuiOAuthConfig().configured`。
    pub oauth_configured: bool,
    /// `getQishuiOAuthConfig().missing`。
    pub oauth_missing: Vec<String>,
    /// `getQishuiOAuthConfig().scope`（缺省就是 [`SCOPE`]）。
    pub oauth_scope: String,
    /// `getQishuiOAuthConfig().configSource` —— `file` / `env` / 空。
    pub oauth_config_source: String,
    /// `getQishuiClientBridgeStatus()`。
    pub signature_bridge: SignatureBridge,
    /// `QISHUI_PUBLIC_ENABLED`（`!== '0'` 即真）。只影响 `capabilities.search` 与文案。
    pub public_enabled: bool,
}

/// `normalizeQishuiToken(value)`：去 `Bearer ` 前缀，再从 `access-token: xxx` 里挑出值。
///
/// 顺序不能反：JS 先剥 `Bearer ` 再找 `access-token`。用户从抓包里粘 `access-token: xyz`
/// 时第一步不动它，第二步才把它变成 `xyz`。
pub fn normalize_token(value: &str) -> String {
    static HEADER: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let header = HEADER.get_or_init(|| {
        Regex::new(r"(?i)(?:access-token|access_token)\s*[:=]\s*([^;\s]+)")
            .expect("access-token 的正则写错了")
    });
    static BEARER: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let bearer = BEARER.get_or_init(|| Regex::new(r"(?i)^bearer\s+").expect("Bearer 的正则写错了"));

    let trimmed = value.trim();
    let stripped = bearer.replace(trimmed, "").trim().to_string();
    match header.captures(&stripped) {
        Some(captures) => captures
            .get(1)
            .map(|item| item.as_str().trim().to_string())
            .unwrap_or_default(),
        None => stripped,
    }
}

/// `getQishuiOAuthConfig()` 的归一化部分：宿主把四个值（环境变量 / 配置文件）给它，
/// 它回答"配没配齐、缺哪几个"。
///
/// `missing` 里的字符串是**逐字的**（含 `QISHUI_OAUTH_REDIRECT_URI(https)` 这个怪名字），
/// 因为前端会把它当诊断显示出来。
pub struct OAuthInput {
    pub client_key: String,
    pub client_secret: String,
    pub redirect_uri: String,
    /// 已经回落过 `SCOPE` 的值。
    pub scope: String,
    /// `file` / `env` / 空。
    pub config_source: String,
}

/// `(configured, missing, scope, config_source)`。
pub fn oauth_config(input: &OAuthInput) -> (bool, Vec<String>, String, String) {
    let mut missing = Vec::new();
    if input.client_key.is_empty() {
        missing.push("QISHUI_OAUTH_CLIENT_KEY".to_string());
    }
    if input.client_secret.is_empty() {
        missing.push("QISHUI_OAUTH_CLIENT_SECRET".to_string());
    }
    if input.redirect_uri.is_empty() {
        missing.push("QISHUI_OAUTH_REDIRECT_URI".to_string());
    } else if !input.redirect_uri.to_lowercase().starts_with("https://") {
        missing.push("QISHUI_OAUTH_REDIRECT_URI(https)".to_string());
    }
    let scope = if input.scope.is_empty() {
        SCOPE.to_string()
    } else {
        input.scope.clone()
    };
    (
        missing.is_empty(),
        missing,
        scope,
        input.config_source.clone(),
    )
}

/// `qishuiCookieHasLogin(cookieText)`。
///
/// **只看键名在不在**，不看值。这条与 `qishui_qr_login::has_login_cookie` 不一样，
/// 理由见模块头。
pub fn cookie_has_login(cookie: &str) -> bool {
    static PATTERN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(r"(?i)(?:^|;\s*)(?:sessionid|sessionid_ss|sid_guard|sid_tt|uid_tt|uid_tt_ss)=")
            .expect("登录 cookie 的正则写错了")
    });
    pattern.is_match(cookie)
}

/// `qishuiCookieUserId(cookieText)` 的输入已经是归一化后的 cookie 头。
///
/// 顺序是 `uid_tt → uid_tt_ss → sessionid → sessionid_ss → sid_guard`，取到第一个
/// 非空值就停；结果再哈希成 `web:<sha1 前 12 位>`，所以原始 uid 不会出现在应答里。
pub fn cookie_user_id(cookie: &str) -> String {
    let values = parse_cookie_string(cookie);
    let raw = [
        "uid_tt",
        "uid_tt_ss",
        "sessionid",
        "sessionid_ss",
        "sid_guard",
    ]
    .iter()
    .map(|key| {
        values
            .get(*key)
            .map(js_string)
            .unwrap_or_default()
            .trim()
            .to_string()
    })
    .find(|value| !value.is_empty())
    .unwrap_or_default();
    if raw.is_empty() {
        return String::new();
    }
    let digest = Sha1::digest(raw.as_bytes());
    format!("web:{}", hex_prefix(&digest, 12))
}

fn hex_prefix(bytes: &[u8], take: usize) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out.truncate(take);
    out
}

/// `getQishuiStatus(cookieText)`。
///
/// `cookie` 必须是**归一化后**的 cookie 头（`normalize_cookie_header` 的输出）——
/// JS 里 `normalizeQishuiCookieInput` 就是同一件事，宿主负责先做掉。
pub fn get_status(cookie: &str, deps: &StatusDeps) -> Value {
    let token_configured = !deps.token.is_empty();
    let web_session = cookie_has_login(cookie);
    let configured = token_configured || web_session;
    let oauth_scope = if deps.oauth_scope.is_empty() {
        SCOPE.to_string()
    } else {
        deps.oauth_scope.clone()
    };

    json!({
        "provider": "qishui",
        "label": "汽水音乐",
        "short": "QS",
        "configured": configured,
        "tokenConfigured": token_configured,
        "webSession": web_session,
        "cookieReady": web_session,
        // Only an authenticated Passport Web session is an account login.
        // A legacy OpenAPI token may still power catalogue/recommendation calls,
        // but must never bypass the official QR login or impersonate a user.
        "loggedIn": web_session,
        "playbackMode": if web_session { "direct-url" } else { "recommend-match" },
        "scope": SCOPE,
        "userId": if web_session { cookie_user_id(cookie) } else { String::new() },
        "nickname": if web_session { "汽水音乐账号" } else { "" },
        "vipType": 0,
        "vipLevel": "none",
        "isVip": false,
        "isSvip": false,
        "vipLabel": "无VIP",
        "membershipKnown": false,
        "tokenFile": deps.token_file,
        "tokenSource": deps.token_source,
        // 本机官方客户端的签名桥接状态：决定 VIP 曲目能否完整播放，以及是否需要提示安装客户端。
        "signatureBridge": deps.signature_bridge,
        "oauthConfigured": deps.oauth_configured,
        "oauthMissing": deps.oauth_missing,
        "oauthScope": oauth_scope,
        "oauthConfigSource": deps.oauth_config_source,
        // Legacy quick-check guard: search: configured || QISHUI_PUBLIC_ENABLED.
        "capabilities": {
            "search": token_configured || web_session || deps.public_enabled,
            "relatedMedia": token_configured,
            "feedSongTab": token_configured || web_session,
            "lyric": true,
            "playableUrl": web_session,
            "login": true,
            "webOAuth": deps.oauth_configured,
            "userPlaylists": configured,
            "playlistTracks": configured,
            "webSession": web_session,
        },
        "message": if web_session {
            "汽水音乐官方扫码登录已连接，可同步歌单与我的喜欢，并按账号权益播放。"
        } else if token_configured {
            "已有旧版开放平台目录授权；账号功能仍需完成官方扫码登录。"
        } else if deps.public_enabled {
            "请用汽水音乐 App 扫描 Mineradio 中的汽水官方二维码；未登录时仅保留公开搜索匹配。"
        } else {
            "请用汽水音乐 App 扫描 Mineradio 中的汽水官方二维码完成登录。"
        },
    })
}

/// `/api/qishui/logout` 的应答。
///
/// JS 是 `{ ...clearQishuiAccessToken(), webSession:false, cookieReady:false,
/// configured: getQishuiStatus('').configured, loggedIn: getQishuiStatus('').loggedIn }`，
/// 而 `clearQishuiAccessToken()` 自己返回 `{ ...getQishuiStatus(), ok:true }`（调用时
/// token 文件已删、也没传 cookie）。所以等价于"全空状态 + `ok: true`"再覆盖四个字段 ——
/// 那四个字段在空状态下本来就是这些值，覆盖是恒等操作，但照写以便对读 JS 的人有交代。
///
/// `deps` 必须是**删完 token 之后**的那份。
pub fn logout_body(deps: &StatusDeps) -> Value {
    let mut value = get_status("", deps);
    if let Value::Object(map) = &mut value {
        map.insert("ok".to_string(), Value::Bool(true));
        map.insert("webSession".to_string(), Value::Bool(false));
        map.insert("cookieReady".to_string(), Value::Bool(false));
        // `getQishuiStatus('')`：token 已删 → configured 只能是 false。
        map.insert("configured".to_string(), Value::Bool(false));
        map.insert("loggedIn".to_string(), Value::Bool(false));
    }
    value
}

/// 把归一化后的 cookie 收进应答时要用的口径：`webSession` 真才算登录。
///
/// 路由层只用它做分支，逻辑仍是 [`cookie_has_login`]。
pub fn has_web_session(cookie: &str) -> bool {
    cookie_has_login(cookie)
}

// ---------- 单测 ----------
//
// 行为级证明在 `tests/qishui_status_recorded.rs`（对着 JS 实录逐字段比）。

#[cfg(test)]
mod tests {
    use super::*;

    fn deps() -> StatusDeps {
        StatusDeps {
            token: String::new(),
            token_file: String::from("/tmp/.qishui-token"),
            token_source: String::new(),
            oauth_configured: false,
            oauth_missing: vec![
                "QISHUI_OAUTH_CLIENT_KEY".into(),
                "QISHUI_OAUTH_CLIENT_SECRET".into(),
                "QISHUI_OAUTH_REDIRECT_URI".into(),
            ],
            oauth_scope: String::new(),
            oauth_config_source: String::new(),
            signature_bridge: json!({ "enabled": false, "supported": false }),
            public_enabled: true,
        }
    }

    #[test]
    fn empty_cookie_is_not_a_session() {
        let status = get_status("", &deps());
        assert_eq!(status["webSession"], Value::Bool(false));
        assert_eq!(status["loggedIn"], Value::Bool(false));
        assert_eq!(
            status["playbackMode"],
            Value::String("recommend-match".into())
        );
        assert_eq!(status["userId"], Value::String(String::new()));
        // 没登录、没 token，但公开搜索默认开着。
        assert_eq!(status["capabilities"]["search"], Value::Bool(true));
        assert_eq!(status["capabilities"]["playableUrl"], Value::Bool(false));
    }

    #[test]
    fn empty_sessionid_counts_as_logged_in_here() {
        // api 层（这个函数）算登录；qr 层的要求值非空，所以那边算未登录。
        assert!(cookie_has_login("sessionid="));
        assert!(!crate::qishui_qr_login::has_login_cookie("sessionid="));
    }

    #[test]
    fn user_id_is_hashed_not_raw() {
        let cookie = "uid_tt=abcdefg; sessionid=xyz";
        let status = get_status(cookie, &deps());
        let user_id = js_string(&status["userId"]);
        assert!(user_id.starts_with("web:"));
        assert_eq!(user_id.len(), 4 + 12);
        assert!(!user_id.contains("abcdefg"));
        // 同一个 uid_tt 稳定出同一个值。
        assert_eq!(user_id, cookie_user_id(cookie));
    }

    #[test]
    fn user_id_falls_back_through_the_priority_list() {
        // uid_tt 空 → 试 uid_tt_ss → sessionid。
        let cookie = "uid_tt=; uid_tt_ss=; sessionid=abc";
        assert_eq!(cookie_user_id(cookie), cookie_user_id("sessionid=abc"));
    }

    #[test]
    fn token_only_keeps_the_catalogue_but_not_the_login() {
        let mut deps = deps();
        deps.token = "legacy-token-1234567890".into();
        deps.token_source = "file".into();
        let status = get_status("", &deps);
        assert_eq!(status["tokenConfigured"], Value::Bool(true));
        assert_eq!(status["configured"], Value::Bool(true));
        assert_eq!(status["loggedIn"], Value::Bool(false));
        assert_eq!(
            status["playbackMode"],
            Value::String("recommend-match".into())
        );
        assert_eq!(status["capabilities"]["relatedMedia"], Value::Bool(true));
        assert_eq!(status["capabilities"]["userPlaylists"], Value::Bool(true));
        assert_eq!(status["capabilities"]["playableUrl"], Value::Bool(false));
        assert_eq!(
            status["message"],
            Value::String("已有旧版开放平台目录授权；账号功能仍需完成官方扫码登录。".into())
        );
    }

    #[test]
    fn public_flag_off_removes_the_search_escape_hatch() {
        let mut deps = deps();
        deps.public_enabled = false;
        let status = get_status("", &deps);
        assert_eq!(status["capabilities"]["search"], Value::Bool(false));
        assert_eq!(
            status["message"],
            Value::String("请用汽水音乐 App 扫描 Mineradio 中的汽水官方二维码完成登录。".into())
        );
    }

    #[test]
    fn logout_body_is_the_empty_state_plus_ok() {
        let body = logout_body(&deps());
        assert_eq!(body["ok"], Value::Bool(true));
        assert_eq!(body["webSession"], Value::Bool(false));
        assert_eq!(body["cookieReady"], Value::Bool(false));
        assert_eq!(body["configured"], Value::Bool(false));
        assert_eq!(body["loggedIn"], Value::Bool(false));
        assert_eq!(body["tokenConfigured"], Value::Bool(false));
    }

    #[test]
    fn oauth_scope_defaults_to_the_constant() {
        let status = get_status("", &deps());
        assert_eq!(status["oauthScope"], Value::String(SCOPE.into()));
    }

    #[test]
    fn signature_bridge_is_passed_through_untouched() {
        let mut deps = deps();
        deps.signature_bridge =
            json!({ "enabled": true, "ready": false, "reason": "native_unavailable" });
        let status = get_status("", &deps);
        assert_eq!(
            status["signatureBridge"]["reason"],
            Value::String("native_unavailable".into())
        );
    }

    #[test]
    fn normalize_token_handles_the_three_paste_shapes() {
        assert_eq!(normalize_token("  Bearer abc123  "), "abc123");
        assert_eq!(normalize_token("access-token: xyz"), "xyz");
        assert_eq!(normalize_token("access_token=xyz"), "xyz");
        assert_eq!(normalize_token("plain-token"), "plain-token");
        assert_eq!(normalize_token(""), "");
    }

    #[test]
    fn oauth_missing_lists_three_keys_in_order() {
        let (configured, missing, scope, source) = oauth_config(&OAuthInput {
            client_key: String::new(),
            client_secret: String::new(),
            redirect_uri: String::new(),
            scope: String::new(),
            config_source: String::new(),
        });
        assert!(!configured);
        assert_eq!(
            missing,
            vec![
                "QISHUI_OAUTH_CLIENT_KEY",
                "QISHUI_OAUTH_CLIENT_SECRET",
                "QISHUI_OAUTH_REDIRECT_URI"
            ]
        );
        assert_eq!(scope, SCOPE);
        assert!(source.is_empty());
    }

    #[test]
    fn oauth_rejects_a_non_https_redirect() {
        let (configured, missing, _, _) = oauth_config(&OAuthInput {
            client_key: "k".into(),
            client_secret: "s".into(),
            redirect_uri: "http://example.test/cb".into(),
            scope: "custom.scope".into(),
            config_source: "env".into(),
        });
        assert!(!configured);
        assert_eq!(missing, vec!["QISHUI_OAUTH_REDIRECT_URI(https)"]);
    }

    #[test]
    fn oauth_keeps_a_custom_scope() {
        let (configured, missing, scope, source) = oauth_config(&OAuthInput {
            client_key: "k".into(),
            client_secret: "s".into(),
            redirect_uri: "https://example.test/cb".into(),
            scope: "custom.scope".into(),
            config_source: "file".into(),
        });
        assert!(configured);
        assert!(missing.is_empty());
        assert_eq!(scope, "custom.scope");
        assert_eq!(source, "file");
    }
}
