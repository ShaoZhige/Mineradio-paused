//! 官方登录窗口的 cookie 归并逻辑。
//!
//! 照抄 `desktop/login-windows.js` 里的纯函数：同一个 cookie 名可能同时存在于多个域
//! （`.qq.com`、`y.qq.com`、`qqmusic.qq.com`），拿去请求上游时只能留一条，所以要先按
//! 域打分、再按过期时间、最后按域/路径/值做确定性 tie-break。
//!
//! 这里只放**不依赖窗口**的部分。起窗口、读 cookie 存储、轮询、关窗都在
//! `src-tauri/src/login_window.rs`；这样纯逻辑能在没有 WebView2 的环境里测。

use std::collections::BTreeMap;

/// 拿去发上游时排在前面的 cookie 名。与 `desktop/main.js` 的常量逐字一致。
pub const NETEASE_LOGIN_COOKIE_PRIORITY: &[&str] = &[
    "MUSIC_U",
    "__csrf",
    "NMTID",
    "MUSIC_A",
    "__remember_me",
    "_ntes_nuid",
    "_ntes_nnid",
    "WEVNSM",
    "WNMCID",
    "JSESSIONID-WYYY",
];

pub const QQ_LOGIN_COOKIE_PRIORITY: &[&str] = &[
    "uin",
    "qqmusic_uin",
    "wxuin",
    "login_type",
    "qm_keyst",
    "qqmusic_key",
    "p_skey",
    "skey",
    "psrf_qqopenid",
    "psrf_qqunionid",
    "psrf_qqaccess_token",
    "psrf_qqrefresh_token",
    "wxopenid",
    "wxunionid",
    "wxrefresh_token",
    "wxskey",
    "p_uin",
    "ptcz",
    "RK",
];

pub const KUGOU_LOGIN_COOKIE_PRIORITY: &[&str] = &[
    "KuGoo", "token", "userid", "KugooID", "kugouID", "UserId", "kg_mid", "kg_dfid", "Kugou",
    "NickName",
];

/// 三个走官方登录窗口的平台。汽水 / Spotify / Apple Music 不走这条路。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginProvider {
    Netease,
    QQ,
    Kugou,
}

impl LoginProvider {
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "netease" => Some(Self::Netease),
            "qq" => Some(Self::QQ),
            "kugou" => Some(Self::Kugou),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Netease => "netease",
            Self::QQ => "qq",
            Self::Kugou => "kugou",
        }
    }

    /// 窗口打开的那一页（与 `desktop/main.js` 的 `*_LOGIN_URL` 一致）。
    pub fn login_url(self) -> &'static str {
        match self {
            Self::Netease => "https://music.163.com/#/login",
            Self::QQ => "https://y.qq.com/n/ryqq/profile",
            Self::Kugou => "https://www.kugou.com/",
        }
    }

    /// WebView2 的 user data 目录名。每个平台一个 —— cookie 空间必须隔离，
    /// 否则网易云的 `MUSIC_U` 和 QQ 的 `uin` 会挤在同一个 jar 里互相覆盖。
    pub fn data_dir_name(self) -> &'static str {
        match self {
            Self::Netease => "login-window-netease",
            Self::QQ => "login-window-qq",
            Self::Kugou => "login-window-kugou",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Netease => "网易云音乐登录",
            Self::QQ => "QQ 音乐登录",
            Self::Kugou => "酷狗音乐登录",
        }
    }

    pub fn priority(self) -> &'static [&'static str] {
        match self {
            Self::Netease => NETEASE_LOGIN_COOKIE_PRIORITY,
            Self::QQ => QQ_LOGIN_COOKIE_PRIORITY,
            Self::Kugou => KUGOU_LOGIN_COOKIE_PRIORITY,
        }
    }
}

/// 从 WebView2 读出来的单条 cookie。字段名对应 JS 的 `cookie.name` 等。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CookieRecord {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub host_only: bool,
    /// 过期时间（Unix 秒）。0 / 负数表示会话 cookie，不算过期。
    pub expires_at: f64,
}

/// `parseCookieHeader`：`a=1; b=2` → 表。`=` 在位置 0 或不存在时整条跳过。
pub fn parse_cookie_header(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for part in text.split(';') {
        let raw = part.trim();
        if raw.is_empty() {
            continue;
        }
        // JS 用 `indexOf('=')` 且 `idx <= 0` 跳过 —— 位置 0 意味着没有名字。
        let Some(idx) = raw.find('=') else {
            continue;
        };
        if idx == 0 {
            continue;
        }
        let name = raw[..idx].trim().to_string();
        let value = raw[idx + 1..].trim().to_string();
        out.insert(name, value);
    }
    out
}

/// `decodeURIComponent` 的宽容版本：非法转义原样保留（JS 侧 catch 之后也是原串）。
fn decode_uri_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = &raw[i + 1..i + 3];
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `parseKuGooCompound`：酷狗的 `KuGoo` cookie 是一条 `k=v&k=v` 的复合串。
pub fn parse_kugoo_compound(raw: &str) -> BTreeMap<String, String> {
    let decoded = decode_uri_component(raw.trim());
    let mut out = BTreeMap::new();
    for part in decoded.split('&') {
        let Some(idx) = part.find('=') else { continue };
        if idx == 0 {
            continue;
        }
        let key = part[..idx].trim();
        if key.is_empty() {
            continue;
        }
        out.insert(key.to_string(), part[idx + 1..].trim().to_string());
    }
    out
}

fn normalized_domain(domain: &str) -> String {
    domain.trim_start_matches('.').to_lowercase()
}

/// `isNeteaseCookieDomain` / `isQQCookieDomain` / `isKugouCookieDomain`。
pub fn cookie_domain_allowed(provider: LoginProvider, domain: &str) -> bool {
    let d = normalized_domain(domain);
    match provider {
        LoginProvider::Netease => {
            d == "163.com"
                || d.ends_with(".163.com")
                || d == "music.163.com"
                || d.ends_with(".music.163.com")
                || d == "netease.com"
                || d.ends_with(".netease.com")
        }
        LoginProvider::QQ => {
            d == "qq.com" || d.ends_with(".qq.com") || d.ends_with("qqmusic.qq.com")
        }
        LoginProvider::Kugou => d == "kugou.com" || d.ends_with(".kugou.com"),
    }
}

fn cookie_is_expired(cookie: &CookieRecord, now_seconds: f64) -> bool {
    cookie.expires_at.is_finite() && cookie.expires_at > 0.0 && cookie.expires_at <= now_seconds
}

/// `qqLoginCookieCandidateScore`：同一个名字在多个域里出现时，谁的票数高留谁。
fn qq_cookie_score(cookie: &CookieRecord, now_seconds: f64) -> f64 {
    let domain = normalized_domain(&cookie.domain);
    let path = if cookie.path.is_empty() {
        "/"
    } else {
        cookie.path.as_str()
    };
    let mut score: f64 = 0.0;
    if domain == "y.qq.com" || domain.ends_with(".y.qq.com") {
        score += 400.0;
    } else if domain == "qqmusic.qq.com" || domain.ends_with(".qqmusic.qq.com") {
        score += 360.0;
    } else if domain == "qq.com" {
        score += 240.0;
    } else if domain.ends_with(".qq.com") {
        score += 160.0;
    }
    if path == "/" {
        score += 40.0;
    }
    if cookie.secure {
        score += 10.0;
    }
    if cookie.host_only {
        score += 5.0;
    }
    if cookie.expires_at.is_finite() && cookie.expires_at > now_seconds {
        // `Math.min(20, Math.floor((expires - now) / 86400))`
        score += ((cookie.expires_at - now_seconds) / 86_400.0)
            .floor()
            .min(20.0);
    }
    score
}

/// `buildCookieHeaderFor`：域过滤 → 过期剔除 → 同名取高分 → 优先级排序 → `a=1; b=2`。
///
/// `now_seconds` 显式传入，测试才能构造"已过期"的 cookie。
pub fn build_cookie_header(
    provider: LoginProvider,
    cookies: &[CookieRecord],
    now_seconds: f64,
) -> String {
    struct Picked {
        value: String,
        score: f64,
        expires_at: f64,
        tie_key: String,
    }

    let mut picked: BTreeMap<String, Picked> = BTreeMap::new();
    for cookie in cookies {
        if cookie.name.is_empty() || !cookie_domain_allowed(provider, &cookie.domain) {
            continue;
        }
        if cookie_is_expired(cookie, now_seconds) {
            continue;
        }
        let score = if provider == LoginProvider::QQ {
            qq_cookie_score(cookie, now_seconds)
        } else {
            0.0
        };
        let expires_at = if cookie.expires_at.is_finite() {
            cookie.expires_at
        } else {
            0.0
        };
        let tie_key = format!("{}\n{}\n{}", cookie.domain, cookie.path, cookie.value);

        let replace = match picked.get(&cookie.name) {
            None => true,
            Some(prev) => {
                score > prev.score
                    || (score == prev.score && expires_at > prev.expires_at)
                    || (score == prev.score
                        && expires_at == prev.expires_at
                        && tie_key > prev.tie_key)
            }
        };
        if replace {
            picked.insert(
                cookie.name.clone(),
                Picked {
                    value: cookie.value.clone(),
                    score,
                    expires_at,
                    tie_key,
                },
            );
        }
    }

    let mut ordered: Vec<(String, String)> = Vec::new();
    for name in provider.priority() {
        if let Some(picked) = picked.remove(*name) {
            ordered.push(((*name).to_string(), picked.value));
        }
    }
    for (name, picked) in picked {
        ordered.push((name, picked.value));
    }

    ordered
        .into_iter()
        .filter(|(name, value)| !name.is_empty() && !value.is_empty())
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// QQ 的 `uin`：微信登录走 `wxuin`，QQ 登录走 `uin`。
fn qq_cookie_uin(obj: &BTreeMap<String, String>) -> String {
    let login_type_is_wechat = obj
        .get("login_type")
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .map(|value| value == 2.0)
        .unwrap_or(false);
    let is_wechat = obj.contains_key("wxopenid") || login_type_is_wechat;
    let candidates: &[&str] = if is_wechat {
        &["wxuin", "uin", "p_uin"]
    } else {
        &["uin", "qqmusic_uin", "wxuin", "p_uin"]
    };
    for key in candidates {
        if let Some(value) = obj.get(*key) {
            let digits: String = value.chars().filter(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                return digits;
            }
        }
    }
    String::new()
}

fn qq_cookie_music_key(obj: &BTreeMap<String, String>) -> String {
    const KEYS: &[&str] = &[
        "qm_keyst",
        "qqmusic_key",
        "music_key",
        "p_skey",
        "skey",
        "psrf_qqaccess_token",
        "psrf_qqrefresh_token",
        "wxrefresh_token",
        "wxskey",
    ];
    for key in KEYS {
        if let Some(value) = obj.get(*key) {
            if !value.is_empty() {
                return value.clone();
            }
        }
    }
    String::new()
}

fn qq_cookie_playback_key(obj: &BTreeMap<String, String>) -> String {
    const KEYS: &[&str] = &["qm_keyst", "qqmusic_key", "music_key", "wxskey"];
    for key in KEYS {
        if let Some(value) = obj.get(*key) {
            if !value.is_empty() {
                return value.clone();
            }
        }
    }
    String::new()
}

/// `extractKugouAuth` 里与"能不能登录"有关的那几项。
struct KugouAuth {
    userid: String,
    token: String,
    has_kugoo: bool,
}

fn extract_kugou_auth(cookie_text: &str) -> KugouAuth {
    let obj = parse_cookie_header(cookie_text);
    let raw_kugoo = obj
        .get("KuGoo")
        .or_else(|| obj.get("kugou"))
        .or_else(|| obj.get("Kugou"))
        .cloned()
        .unwrap_or_default();
    let kugoo = parse_kugoo_compound(&raw_kugoo);

    let pick_digits = |keys: &[&str]| -> String {
        for key in keys {
            if let Some(value) = obj.get(*key).or_else(|| kugoo.get(*key)) {
                let digits: String = value.chars().filter(|c| c.is_ascii_digit()).collect();
                if !digits.is_empty() {
                    return digits;
                }
            }
        }
        String::new()
    };
    let userid = pick_digits(&["userid", "UserId", "KugooID", "kugouID", "uid"]);

    let pick_text = |keys: &[&str]| -> String {
        for key in keys {
            if let Some(value) = obj.get(*key).or_else(|| kugoo.get(*key)) {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
        String::new()
    };
    let token = pick_text(&["token", "Token", "t", "T"]);

    KugouAuth {
        userid,
        token,
        has_kugoo: !raw_kugoo.trim().is_empty(),
    }
}

/// 窗口能不能关掉、把 cookie 交回去。
pub fn has_login_cookie(provider: LoginProvider, cookie_text: &str) -> bool {
    let obj = parse_cookie_header(cookie_text);
    match provider {
        LoginProvider::Netease => obj.get("MUSIC_U").map(|v| !v.is_empty()).unwrap_or(false),
        LoginProvider::QQ => {
            !qq_cookie_uin(&obj).is_empty() && !qq_cookie_music_key(&obj).is_empty()
        }
        LoginProvider::Kugou => {
            let auth = extract_kugou_auth(cookie_text);
            (!auth.userid.is_empty() && auth.userid != "0") || auth.has_kugoo
        }
    }
}

/// 能不能真正放歌（QQ 与酷狗区分得更细，网易云有 `MUSIC_U` 就够）。
pub fn has_playback_cookie(provider: LoginProvider, cookie_text: &str) -> bool {
    let obj = parse_cookie_header(cookie_text);
    match provider {
        LoginProvider::Netease => has_login_cookie(provider, cookie_text),
        LoginProvider::QQ => {
            !qq_cookie_uin(&obj).is_empty() && !qq_cookie_playback_key(&obj).is_empty()
        }
        LoginProvider::Kugou => {
            let auth = extract_kugou_auth(cookie_text);
            !auth.userid.is_empty() && auth.userid != "0" && !auth.token.is_empty()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, value: &str, domain: &str) -> CookieRecord {
        CookieRecord {
            name: name.to_string(),
            value: value.to_string(),
            domain: domain.to_string(),
            path: "/".to_string(),
            secure: true,
            host_only: false,
            expires_at: 0.0,
        }
    }

    #[test]
    fn parse_skips_malformed_pairs() {
        let obj = parse_cookie_header("a=1; =broken; noeq; b = 2 ;c=");
        assert_eq!(obj.get("a").map(String::as_str), Some("1"));
        assert_eq!(obj.get("b").map(String::as_str), Some("2"));
        assert_eq!(obj.get("c").map(String::as_str), Some(""));
        assert!(!obj.contains_key(""));
        assert!(!obj.contains_key("noeq"));
    }

    #[test]
    fn netease_login_needs_music_u() {
        assert!(has_login_cookie(LoginProvider::Netease, "MUSIC_U=abc123"));
        assert!(!has_login_cookie(LoginProvider::Netease, "MUSIC_U="));
        assert!(!has_login_cookie(LoginProvider::Netease, "__csrf=xx"));
    }

    #[test]
    fn qq_login_needs_uin_and_playback_key() {
        assert!(has_login_cookie(
            LoginProvider::QQ,
            "uin=12345; qm_keyst=abc"
        ));
        assert!(has_playback_cookie(
            LoginProvider::QQ,
            "uin=12345; qm_keyst=abc"
        ));
        // 只有 p_skey 能"登录"，但不一定能放歌 —— 这是 JS 侧区分 login / playback 的原因。
        assert!(has_login_cookie(LoginProvider::QQ, "uin=12345; p_skey=abc"));
        assert!(!has_playback_cookie(
            LoginProvider::QQ,
            "uin=12345; p_skey=abc"
        ));
        assert!(!has_login_cookie(LoginProvider::QQ, "qm_keyst=abc"));
        assert!(!has_login_cookie(LoginProvider::QQ, "uin=12345"));
    }

    #[test]
    fn qq_wechat_login_reads_wxuin() {
        assert!(has_login_cookie(
            LoginProvider::QQ,
            "wxopenid=o1; wxuin=999; qm_keyst=k"
        ));
        // login_type=2 也走微信分支。
        assert!(has_login_cookie(
            LoginProvider::QQ,
            "login_type=2; wxuin=999; qm_keyst=k"
        ));
    }

    #[test]
    fn kugou_login_and_playback_differ_by_token() {
        let compound = "KuGoo=KugooID%3D777%26NickName%3D%E5%B0%8F%E6%98%8E";
        let with = format!("{compound}; token=t0k3n");
        assert!(has_login_cookie(LoginProvider::Kugou, compound));
        assert!(!has_playback_cookie(LoginProvider::Kugou, compound));
        assert!(has_playback_cookie(LoginProvider::Kugou, &with));
        assert!(!has_login_cookie(LoginProvider::Kugou, "kg_mid=abc"));
    }

    #[test]
    fn header_filters_by_domain_and_orders_by_priority() {
        let cookies = vec![
            record("zzz", "last", ".163.com"),
            record("MUSIC_U", "u-value", "music.163.com"),
            record("__csrf", "csrf-value", ".163.com"),
            record("alien", "nope", ".example.com"),
        ];
        let header = build_cookie_header(LoginProvider::Netease, &cookies, 1_700_000_000.0);
        assert_eq!(header, "MUSIC_U=u-value; __csrf=csrf-value; zzz=last");
    }

    #[test]
    fn expired_cookies_are_dropped() {
        let mut old = record("MUSIC_U", "stale", "music.163.com");
        old.expires_at = 1_600_000_000.0;
        let fresh = record("__csrf", "fresh", ".163.com");
        let header = build_cookie_header(LoginProvider::Netease, &[old, fresh], 1_700_000_000.0);
        assert_eq!(header, "__csrf=fresh");
    }

    #[test]
    fn qq_prefers_y_qq_domain_for_same_name() {
        let cookies = vec![
            record("uin", "from-qq", "qq.com"),
            record("uin", "from-yqq", "y.qq.com"),
            record("qm_keyst", "key", "y.qq.com"),
        ];
        let header = build_cookie_header(LoginProvider::QQ, &cookies, 1_700_000_000.0);
        assert!(header.starts_with("uin=from-yqq"), "header = {header}");
    }

    #[test]
    fn empty_values_never_reach_the_header() {
        let cookies = vec![record("MUSIC_U", "", "music.163.com")];
        assert_eq!(
            build_cookie_header(LoginProvider::Netease, &cookies, 0.0),
            ""
        );
    }
}
