//! `/api/platform/capabilities`：各平台能力位表。
//!
//! 前端拿这张表决定「收藏 / 点赞 / 评论」这类按钮是否可见，所以**字段集与字段顺序
//! 必须逐字一致**：少一个字段等于让某个平台的功能凭空消失，多一个字段则会让前端
//! 读到 `undefined`。
//!
//! 表的形状来自 `server.js:4913`，10 条回放钉着（`platform-capabilities-cases.jsonl`）。
//! 唯一动态项是汽水的四个布尔 —— 它们都取同一个 `qishuiCookieHasLogin(qishuiCookie)`。
//!
//! 这里刻意把六家各写一遍，不做「四家同形状 → 循环生成」的抽象：
//! 抽象一旦写错（字段顺序、谁多一个 `recentPlayReport`），回放只会告诉你
//! 「整块不一致」，显式表则一眼能看出改坏的是哪家。

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};

/// `qishui-api.js` 的 `qishuiCookieHasLogin`：`/(?:^|;\s*)(字段表)=/i`。
///
/// 🔴 **与 [`crate::qishui_qr_login::has_login_cookie`] 不是同一个判定，不能合并。**
/// 那一条照抄的是 `qishui-qr-login.js` 的 `hasLoginCookie`，带 `[^;\s]+`
/// （要求 `=` 后有值）；本函数照抄 api 层那个，到 `=` 为止。
/// 于是 `sessionid=`（空值）：api 层判已登录、扫码层判未登录。
/// 两处 JS 源码本来就不一致，Rust 侧只能各自照抄 —— 统一任何一边都是引入回归。
pub fn api_has_login_cookie(cookie: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(r"(?i)(?:^|;\s*)(?:sessionid|sessionid_ss|sid_guard|sid_tt|uid_tt|uid_tt_ss)=")
            .expect("登录 cookie 的正则写错了")
    });
    pattern.is_match(cookie)
}

/// 能力表。`qishui_logged_in` = `qishuiCookieHasLogin(qishuiCookie)`。
///
/// 汽水有五个字段取这同一个判定（`commentsRead` 与 `commentsWrite` 是同源的两处），
/// 与 JS 里连着调五次同一个纯函数等价。
pub fn platform_capabilities_body(qishui_logged_in: bool) -> Value {
    json!({
        "netease": {
            "playlists": true,
            "likeRead": true,
            "likeWrite": true,
            "albumRead": true,
            "albumCollect": true,
            "commentsRead": true,
            "commentsWrite": true,
            "listenReport": "experimental-unverified",
        },
        "qq": {
            "playlists": true,
            "likeRead": true,
            "likeWrite": false,
            "albumRead": true,
            "albumCollect": false,
            "commentsRead": true,
            "commentsWrite": false,
            "listenReport": false,
        },
        "kugou": {
            "playlists": true,
            "likeRead": true,
            "likeWrite": true,
            "albumRead": false,
            "albumCollect": false,
            "commentsRead": false,
            "commentsWrite": false,
            "listenReport": false,
        },
        "qishui": {
            "playlists": true,
            "likeRead": true,
            "likeWrite": qishui_logged_in,
            "albumRead": false,
            "albumCollect": qishui_logged_in,
            "commentsRead": qishui_logged_in,
            "commentsWrite": qishui_logged_in,
            "recentPlayReport": qishui_logged_in,
            "listenReport": false,
        },
        // Spotify 与 Apple Music 整块是 2026-11-22 才补进来的：两家都不提供
        // 「点赞写入 / 专辑收藏 / 评论」，歌单与点赞读取是有的，播放走外部客户端。
        "spotify": {
            "playlists": true,
            "likeRead": true,
            "likeWrite": false,
            "albumRead": true,
            "albumCollect": false,
            "commentsRead": false,
            "commentsWrite": false,
            "listenReport": false,
            "externalPlayback": true,
        },
        "applemusic": {
            "playlists": true,
            "likeRead": true,
            "likeWrite": true,
            "albumRead": true,
            "albumCollect": false,
            "commentsRead": false,
            "commentsWrite": false,
            "listenReport": false,
            "externalPlayback": true,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(value: &Value) -> Vec<&str> {
        value
            .as_object()
            .expect("每家都必须是对象")
            .keys()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn platform_set_and_field_order_are_frozen() {
        let body = platform_capabilities_body(false);
        // 平台集合与顺序（前端按插入顺序渲染的话，顺序也是契约的一部分）。
        let platforms: Vec<&str> = body
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            platforms,
            ["netease", "qq", "kugou", "qishui", "spotify", "applemusic"]
        );
        // 字段集与顺序：故意写成字面量，任何增删都会在这里和回放里同时变红。
        assert_eq!(
            keys(&body["netease"]),
            [
                "playlists",
                "likeRead",
                "likeWrite",
                "albumRead",
                "albumCollect",
                "commentsRead",
                "commentsWrite",
                "listenReport"
            ]
        );
        assert_eq!(
            keys(&body["qishui"]),
            [
                "playlists",
                "likeRead",
                "likeWrite",
                "albumRead",
                "albumCollect",
                "commentsRead",
                "commentsWrite",
                "recentPlayReport",
                "listenReport"
            ]
        );
        assert_eq!(
            keys(&body["spotify"]),
            [
                "playlists",
                "likeRead",
                "likeWrite",
                "albumRead",
                "albumCollect",
                "commentsRead",
                "commentsWrite",
                "listenReport",
                "externalPlayback"
            ]
        );
    }

    #[test]
    fn qishui_gate_flips_exactly_four_fields() {
        // 只有这四位随登录态变；其余字段连类型都不该动。
        let out = platform_capabilities_body(false);
        let logged = platform_capabilities_body(true);
        for field in ["likeWrite", "albumCollect", "commentsRead", "commentsWrite"] {
            assert_eq!(
                out["qishui"][field],
                json!(false),
                "{field} 未登录应为 false"
            );
            assert_eq!(
                logged["qishui"][field],
                json!(true),
                "{field} 已登录应为 true"
            );
        }
        assert_eq!(out["qishui"]["recentPlayReport"], json!(false));
        assert_eq!(logged["qishui"]["recentPlayReport"], json!(true));
        // 非汽水四家完全不受影响。
        for platform in ["netease", "qq", "kugou", "spotify", "applemusic"] {
            assert_eq!(
                out[platform], logged[platform],
                "{platform} 不该受汽水登录态影响"
            );
        }
    }

    #[test]
    fn netease_listen_report_is_a_string_not_a_bool() {
        // 这一处特别容易「顺手归一成 bool」：前端是靠这个字符串判断实验性的。
        assert_eq!(
            platform_capabilities_body(false)["netease"]["listenReport"],
            json!("experimental-unverified")
        );
    }

    /// 🔴 这两条判定在「值为空」时结论**相反**，是 JS 自己的不一致，不是笔误。
    /// 谁要是「顺手统一一下」，这里先红。
    #[test]
    fn api_layer_and_qr_layer_disagree_on_empty_value() {
        use crate::qishui_qr_login::has_login_cookie as qr_layer;

        // 两边都认的常态。
        assert!(api_has_login_cookie("sessionid=abc"));
        assert!(qr_layer("sessionid=abc"));
        assert!(!api_has_login_cookie(""));
        assert!(!qr_layer(""));

        // 唯一分歧点：键在但值是空的。
        assert!(api_has_login_cookie("sessionid="), "api 层到 `=` 就结束");
        assert!(!qr_layer("sessionid="), "扫码层要求 `=` 后有值");

        // 带分号、带空格的分歧也一样。
        assert!(api_has_login_cookie("a=1; uid_tt="));
        assert!(!qr_layer("a=1; uid_tt="));

        // 字段表本身两边一致：少认一个键同样是错。
        for key in [
            "sessionid",
            "sessionid_ss",
            "sid_guard",
            "sid_tt",
            "uid_tt",
            "uid_tt_ss",
        ] {
            let cookie = format!("{key}=v");
            assert!(api_has_login_cookie(&cookie), "{key} 该被认");
            assert!(qr_layer(&cookie), "{key} 该被认");
        }
        // 位置约束也一致：键必须在串首或 `;` 之后。
        assert!(!api_has_login_cookie("x=sessionid=abc"));
        assert!(!api_has_login_cookie("my_sessionid=abc"));
    }
}
