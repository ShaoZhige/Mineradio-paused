//! `server.js` 的 **`/api` 路由表** 与 **登录彩蛋门**。
//!
//! `server.js` 的分发是一条约 2,400 行的 `if (pn === '…')` 链。它没有注册表，
//! 「一共有哪些路由」「哪几条校验 HTTP 方法」「方法不符时回什么」这三件事只能靠数代码，
//! 改一行就可能悄悄多或少一条 —— 而前端是拿路径硬拼 `fetch()` 的，少一条就是一片功能静默失效。
//!
//! 所以这张表**从源码录出来**（`scripts/record-api-routes.js`），Rust 侧逐条对齐，
//! `tests/api_routes_recorded.rs` 负责比对。源改了、表没跟上，回放立刻红。
//!
//! ## 三个按直觉会写错的地方
//!
//! 1. **只有 14 条路由校验方法，且全是 `POST`**。其余 113 条 GET / POST 通吃 ——
//!    不能"顺手"给它们加 `get()` / `post()` 分开注册，那会改变行为（前端有拿 POST 打
//!    `/api/search` 的地方）。
//! 2. **方法不符时的应答体各不相同**：`{ok,error}` / `{accepted,error}` /
//!    `{provider,success,error}` / `{provider,ok,reason}` / `{active,handled,error}` 五种。
//!    统一成一种会把前端的错误分支打歪，所以逐条存原文。
//! 3. **`/` 与 `/favicon.ico` 也在表里**，因为它们在 `if` 链里也有显式分支；
//!    实际由静态兜底处理，这里保留只为让表与源码分支一一对应。
//!
//! ## 彩蛋门的四与判定
//!
//! `loginEasterEggGateUnlocked()` 要求 `gateVersion` / `cookieResetVersion` 都等于当前
//! 版本号、`resetComplete === true`、`unlocked === true`，全用**严格相等**：
//! `resetComplete: 'true'`（字符串）不放行。门文件路径为空时**恒放行**；
//! 文件读不出来或 JSON 非法时**恒拒绝** —— 这两个兜底方向相反，容易写反。

use serde_json::Value;

/// 一条路由的契约。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiRoute {
    /// 完整路径（含 `/api` 前缀）。
    pub path: &'static str,
    /// 必须匹配的 HTTP 方法；`None` 表示 GET / POST / 其它通吃。
    pub guard: Option<&'static str>,
    /// 方法不符时回给前端的 JSON 原文（键序即源码字面量顺序）；无守卫时是空串。
    pub guard_body: &'static str,
}

impl ApiRoute {
    /// 方法不符的应答体解析成 [`Value`]。
    pub fn guard_payload(&self) -> Option<Value> {
        if self.guard_body.is_empty() {
            return None;
        }
        serde_json::from_str(self.guard_body).ok()
    }

    /// 给定方法与自身守卫是否冲突。
    pub fn rejects_method(&self, method: &str) -> bool {
        match self.guard {
            Some(expected) => !method.eq_ignore_ascii_case(expected),
            None => false,
        }
    }
}

/// 登录彩蛋未解锁时一律 423 的路由（`LOGIN_EASTER_EGG_PROTECTED_ROUTES`）。
pub const LOGIN_EASTER_EGG_PROTECTED_ROUTES: [&str; 8] = [
    "/api/login/cookie",
    "/api/login/qr/key",
    "/api/login/qr/create",
    "/api/login/qr/check",
    "/api/qq/login/cookie",
    "/api/kugou/login/cookie",
    "/api/qishui/login/qrcode",
    "/api/qishui/login/check",
];

/// `LOGIN_EASTER_EGG_GATE_VERSION` 的默认值（可被同名环境变量覆盖）。
pub const LOGIN_EASTER_EGG_GATE_VERSION: &str = "world-peace-v1";

/// 指向门文件的环境变量名。**未设置时门恒放行**。
pub const LOGIN_EASTER_EGG_GATE_ENV: &str = "MINERADIO_LOGIN_EASTER_EGG_GATE_FILE";

/// 127 条路由，按路径字节序排好（[`find_api_route`] 用二分）。
///
/// 125 条 `/api/*` + `/` + `/favicon.ico`。
///
/// `rustfmt::skip` 是刻意的：这条表是**数据**，一条一行才好和 fixture 逐行对照；
/// 让 fmt 展开成每行五行的块，diff 就没法看了。
#[rustfmt::skip]
pub const API_ROUTES: &[ApiRoute] = &[
    ApiRoute { path: "/", guard: None, guard_body: "" },
    ApiRoute { path: "/api/album/detail", guard: None, guard_body: "" },
    ApiRoute { path: "/api/album/subscribe", guard: None, guard_body: "" },
    ApiRoute { path: "/api/album/subscribe/check", guard: None, guard_body: "" },
    ApiRoute { path: "/api/app/version", guard: None, guard_body: "" },
    ApiRoute { path: "/api/apple-music/lyric", guard: None, guard_body: "" },
    ApiRoute { path: "/api/apple-music/playlist/counts", guard: None, guard_body: "" },
    ApiRoute { path: "/api/apple-music/playlist/tracks", guard: None, guard_body: "" },
    ApiRoute { path: "/api/apple-music/playlists", guard: None, guard_body: "" },
    ApiRoute { path: "/api/apple-music/request", guard: Some("POST"), guard_body: r#"{"provider":"appleMusic","ok":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/apple-music/search", guard: None, guard_body: "" },
    ApiRoute { path: "/api/artist/detail", guard: None, guard_body: "" },
    ApiRoute { path: "/api/audio", guard: None, guard_body: "" },
    ApiRoute { path: "/api/beatmap/cache", guard: None, guard_body: "" },
    ApiRoute { path: "/api/beatmap/cache/status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/cover", guard: None, guard_body: "" },
    ApiRoute { path: "/api/cuefield/feedback", guard: None, guard_body: "" },
    ApiRoute { path: "/api/cuefield/transition", guard: Some("POST"), guard_body: r#"{"ok":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/custom-source/resolve", guard: Some("POST"), guard_body: r#"{"active":false,"handled":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/discover/home", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/login/cookie", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/login/status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/logout", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/lyric", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/playlist/add-song", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/playlist/tracks", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/recommendations", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/search", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/song/like", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/song/like/check", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/song/url", guard: None, guard_body: "" },
    ApiRoute { path: "/api/kugou/user/playlists", guard: None, guard_body: "" },
    ApiRoute { path: "/api/listen/report", guard: Some("POST"), guard_body: r#"{"accepted":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/listen/total", guard: None, guard_body: "" },
    ApiRoute { path: "/api/login/cookie", guard: None, guard_body: "" },
    ApiRoute { path: "/api/login/qr/check", guard: None, guard_body: "" },
    ApiRoute { path: "/api/login/qr/create", guard: None, guard_body: "" },
    ApiRoute { path: "/api/login/qr/key", guard: None, guard_body: "" },
    ApiRoute { path: "/api/login/status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/logout", guard: None, guard_body: "" },
    ApiRoute { path: "/api/lyric", guard: None, guard_body: "" },
    ApiRoute { path: "/api/platform/capabilities", guard: None, guard_body: "" },
    ApiRoute { path: "/api/playlist/add-song", guard: None, guard_body: "" },
    ApiRoute { path: "/api/playlist/create", guard: None, guard_body: "" },
    ApiRoute { path: "/api/playlist/subscribe", guard: None, guard_body: "" },
    ApiRoute { path: "/api/playlist/tracks", guard: None, guard_body: "" },
    ApiRoute { path: "/api/podcast/detail", guard: None, guard_body: "" },
    ApiRoute { path: "/api/podcast/dj-beatmap", guard: None, guard_body: "" },
    ApiRoute { path: "/api/podcast/hot", guard: None, guard_body: "" },
    ApiRoute { path: "/api/podcast/my", guard: None, guard_body: "" },
    ApiRoute { path: "/api/podcast/my/items", guard: None, guard_body: "" },
    ApiRoute { path: "/api/podcast/programs", guard: None, guard_body: "" },
    ApiRoute { path: "/api/podcast/search", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/album/collect", guard: Some("POST"), guard_body: r#"{"provider":"qishui","success":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/qishui/feed", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/login/check", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/login/qrcode", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/login/status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/logout", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/lyric", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/playlist/add-song", guard: Some("POST"), guard_body: r#"{"provider":"qishui","success":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/qishui/playlist/collect", guard: Some("POST"), guard_body: r#"{"provider":"qishui","success":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/qishui/playlist/tracks", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/search", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/signature/authorize", guard: Some("POST"), guard_body: r#"{"provider":"qishui","ok":false,"reason":"method_not_allowed"}"# },
    ApiRoute { path: "/api/qishui/signature/revoke", guard: Some("POST"), guard_body: r#"{"provider":"qishui","ok":false,"reason":"method_not_allowed"}"# },
    ApiRoute { path: "/api/qishui/signature/status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/song/comments", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/song/like", guard: Some("POST"), guard_body: r#"{"provider":"qishui","success":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/qishui/song/like/check", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/song/url", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qishui/user/playlists", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/album/detail", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/artist/detail", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/login/cookie", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/login/status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/logout", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/lyric", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/playlist/tracks", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/search", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/song/comments", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/song/url", guard: None, guard_body: "" },
    ApiRoute { path: "/api/qq/user/playlists", guard: None, guard_body: "" },
    ApiRoute { path: "/api/search", guard: None, guard_body: "" },
    ApiRoute { path: "/api/song/comments", guard: None, guard_body: "" },
    ApiRoute { path: "/api/song/comments/like", guard: None, guard_body: "" },
    ApiRoute { path: "/api/song/like", guard: None, guard_body: "" },
    ApiRoute { path: "/api/song/like/check", guard: None, guard_body: "" },
    ApiRoute { path: "/api/song/url", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/album/detail", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/album/like", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/album/like/check", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/client/cdp-status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/client/command", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/client/launch", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/client/media-key", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/client/minimize", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/client/play-track", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/client/player", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/client/probe", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/client/state", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/client/uia", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/config", guard: Some("POST"), guard_body: r#"{"provider":"spotify","ok":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/spotify/logout", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/lyric", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/playlist/add-song", guard: Some("POST"), guard_body: r#"{"provider":"spotify","success":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/spotify/playlist/collect", guard: Some("POST"), guard_body: r#"{"provider":"spotify","success":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/spotify/playlist/create", guard: Some("POST"), guard_body: r#"{"provider":"spotify","success":false,"error":"METHOD_NOT_ALLOWED"}"# },
    ApiRoute { path: "/api/spotify/playlist/tracks", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/recommendations", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/search", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/setup/diagnostics", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/song/like", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/song/like/check", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/song/url", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/spotify/user/playlists", guard: None, guard_body: "" },
    ApiRoute { path: "/api/update/download", guard: None, guard_body: "" },
    ApiRoute { path: "/api/update/download/status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/update/latest", guard: None, guard_body: "" },
    ApiRoute { path: "/api/update/patch", guard: None, guard_body: "" },
    ApiRoute { path: "/api/update/patch/status", guard: None, guard_body: "" },
    ApiRoute { path: "/api/user/playlists", guard: None, guard_body: "" },
    ApiRoute { path: "/api/weather/ip-location", guard: None, guard_body: "" },
    ApiRoute { path: "/api/weather/radio", guard: None, guard_body: "" },
    ApiRoute { path: "/favicon.ico", guard: None, guard_body: "" },
];

/// 按路径查表（表已按字节序排好）。
pub fn find_api_route(path: &str) -> Option<&'static ApiRoute> {
    API_ROUTES
        .binary_search_by(|route| route.path.cmp(path))
        .ok()
        .map(|index| &API_ROUTES[index])
}

/// 这条路由是否受登录彩蛋门保护。
pub fn is_login_easter_egg_protected(path: &str) -> bool {
    LOGIN_EASTER_EGG_PROTECTED_ROUTES.contains(&path)
}

/// `loginEasterEggGateUnlocked()`。
///
/// - `gate_file` 是门文件路径（空串 = 未配置 → **恒放行**）
/// - `file_text` 是读到的内容；`None` 表示读失败 → **恒拒绝**
/// - `expected_version` 是当前版本号（`MINERADIO_LOGIN_EASTER_EGG_GATE_VERSION`，默认
///   [`LOGIN_EASTER_EGG_GATE_VERSION`]）
pub fn login_easter_egg_gate_unlocked(
    gate_file: &str,
    file_text: Option<&str>,
    expected_version: &str,
) -> bool {
    if gate_file.is_empty() {
        return true;
    }
    let Some(raw) = file_text else {
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    // `JSON.parse(text) || {}`：`null` / `false` / `0` / `""` 都退化成空对象，
    // 于是四个条件全部落空（`undefined === 'x'` 恒假）。
    let state = if crate::js::js_truthy(&parsed) {
        parsed
    } else {
        Value::Object(serde_json::Map::new())
    };
    let field = |key: &str| state.get(key).cloned().unwrap_or(Value::Null);
    // 严格相等：`resetComplete: 'true'`（字符串）不算。
    field("gateVersion") == Value::String(expected_version.to_string())
        && field("cookieResetVersion") == Value::String(expected_version.to_string())
        && field("resetComplete") == Value::Bool(true)
        && field("unlocked") == Value::Bool(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_unique() {
        for pair in API_ROUTES.windows(2) {
            assert!(pair[0].path < pair[1].path, "表未排序：{}", pair[1].path);
        }
        assert_eq!(API_ROUTES.len(), 127);
    }

    #[test]
    fn exactly_fourteen_routes_guard_post() {
        let guarded: Vec<&str> = API_ROUTES
            .iter()
            .filter(|route| route.guard.is_some())
            .map(|route| route.path)
            .collect();
        assert_eq!(guarded.len(), 14);
        for route in API_ROUTES.iter().filter(|r| r.guard.is_some()) {
            assert_eq!(route.guard, Some("POST"));
            assert!(route.guard_payload().is_some(), "405 体应能解析");
        }
    }

    #[test]
    fn lookup_finds_every_entry() {
        for route in API_ROUTES {
            let hit = find_api_route(route.path).expect("表里有的必须能查到");
            assert_eq!(hit.path, route.path);
        }
        assert!(find_api_route("/api/nope").is_none());
        // 前缀相同但更长的路径不能命中短的那条
        assert!(find_api_route("/api/search/x").is_none());
    }

    #[test]
    fn guard_only_rejects_mismatched_methods() {
        let search = find_api_route("/api/search").unwrap();
        assert!(!search.rejects_method("GET"));
        assert!(!search.rejects_method("POST"));
        let report = find_api_route("/api/listen/report").unwrap();
        assert!(!report.rejects_method("POST"));
        assert!(!report.rejects_method("post"));
        assert!(report.rejects_method("GET"));
        assert!(report.rejects_method("PUT"));
    }

    #[test]
    fn gate_follows_the_four_conditions() {
        let version = LOGIN_EASTER_EGG_GATE_VERSION;
        let good = format!(
            r#"{{"gateVersion":"{version}","cookieResetVersion":"{version}","resetComplete":true,"unlocked":true}}"#
        );
        assert!(login_easter_egg_gate_unlocked(
            "/g.json",
            Some(&good),
            version
        ));
        // 未配置门文件 → 恒放行，连内容都不看
        assert!(login_easter_egg_gate_unlocked("", None, version));
        assert!(login_easter_egg_gate_unlocked("", Some("{bad"), version));
        // 读失败 → 恒拒绝
        assert!(!login_easter_egg_gate_unlocked("/g.json", None, version));
        // 非法 JSON → 拒绝
        assert!(!login_easter_egg_gate_unlocked(
            "/g.json",
            Some(""),
            version
        ));
        assert!(!login_easter_egg_gate_unlocked(
            "/g.json",
            Some("{"),
            version
        ));
        // 版本不符
        assert!(!login_easter_egg_gate_unlocked(
            "/g.json",
            Some(
                r#"{"gateVersion":"old","cookieResetVersion":"world-peace-v1","resetComplete":true,"unlocked":true}"#
            ),
            version
        ));
        // 严格相等：字符串 'true' 不算
        assert!(!login_easter_egg_gate_unlocked(
            "/g.json",
            Some(
                r#"{"gateVersion":"world-peace-v1","cookieResetVersion":"world-peace-v1","resetComplete":"true","unlocked":true}"#
            ),
            version
        ));
        // 非对象（`JSON.parse` 出来的 null / 42）→ 空对象 → 拒绝
        assert!(!login_easter_egg_gate_unlocked(
            "/g.json",
            Some("null"),
            version
        ));
        assert!(!login_easter_egg_gate_unlocked(
            "/g.json",
            Some("42"),
            version
        ));
    }

    #[test]
    fn protected_routes_are_all_in_the_table() {
        for path in LOGIN_EASTER_EGG_PROTECTED_ROUTES {
            assert!(find_api_route(path).is_some(), "{path} 不在路由表里");
            assert!(is_login_easter_egg_protected(path));
        }
        assert!(!is_login_easter_egg_protected("/api/search"));
    }
}
