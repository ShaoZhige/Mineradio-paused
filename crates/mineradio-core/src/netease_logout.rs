//! `/api/logout`（网易云）—— 登出。
//!
//! 路由只有三句（`server.js:6767`）：
//!
//! ```js
//! try { await logout({ cookie: userCookie }); } catch (e) {}
//! saveCookie('');
//! sendJSON(res, { ok: true });
//! ```
//!
//! 所以这一层只负责「**尽力**通知上游」这一件事，而且：
//!
//! 1. **上游失败一律吞掉** —— `catch (e) {}` 是空的，登出是本地行为，网易云那边
//!    坏掉了不该让用户登不出去。
//! 2. **没有 cookie 也要发这一趟** —— 原文不判 `userCookie`，空串照样进 `createOption`，
//!    只是 `request.js` 的 `options.cookie || {}` 把空串当成「没有用户 cookie」。
//! 3. **`saveCookie('')` 在请求之后** —— 要通知上游，得先还带着旧 cookie。清 cookie
//!    是 handler 的活（见 `mineradio-server` 的 `netease_logout`），这里不碰存储。
//!
//! ## 容易看错的一处
//!
//! `module/logout.js` 是 `createOption(query)` —— **没传 crypto 实参**（`login_status` /
//! `user_account` / `vip_info*` 都传了 `'weapi'`）。`request.js` 里 crypto 为空时按
//! `APP_CONF.encrypt` 落成 **eapi**（`util/config.json` 里是 `true`），所以这条走
//! `https://interface.music.163.com/eapi/logout`。请求构造见
//! `tests/fixtures/netease-request-cases.jsonl` 的 `eapi/logout（空 data + cookie 字符串）`。

use serde_json::{json, Value};

use crate::netease_login::LoginResponse;
use crate::netease_request::{
    build_request, BuiltRequest, NeteaseConfig, RequestOptions, RequestSeeds,
};

/// `module/logout.js` 打的 URI（eapi）。
pub const LOGOUT_URI: &str = "/api/logout";

/// 登出的应答：`sendJSON(res, { ok: true })`，**恒 200、恒这个体**。
pub fn logout_payload() -> Value {
    json!({ "ok": true })
}

/// `logout({ cookie: userCookie })` 里那个 cookie 值。
///
/// 空串在 JS 里是 falsy —— `request.js` 的 `options.cookie || {}` 会把它当「没有用户
/// cookie」，只剩模块自己那套设备参数。这里用 `null` 表达同一件事（与
/// `ReqwestLoginIo` 的取舍一致）。
pub fn logout_cookie(cookie: &str) -> Value {
    if cookie.is_empty() {
        Value::Null
    } else {
        Value::String(cookie.to_string())
    }
}

/// 构造这一趟 `POST /eapi/logout`。
///
/// 🔴 `crypto` 传**空串**是故意的：`module/logout.js` 是 `createOption(query)`
/// （没给 `'weapi'` 实参），`build_request` 于是按 `NeteaseConfig.encrypt`
/// 落成 **eapi**。写成 `weapi` 会打到 `/weapi/logout` —— 而这条路由
/// `catch (e) {}` 吞掉一切上游错误，结果就是「登出永远静默不通知」，很难发现。
/// 所以这一处选择必须可断言，见 `tests/netease_request_recorded.rs::logout_request_goes_through_eapi`。
///
/// `ua` 由调用方给（服务端统一用桌面 Chrome UA；录制侧传空串以复现 SDK 默认）。
pub fn build_logout_request(
    cookie: &Value,
    ua: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let options = RequestOptions {
        // 空串 = 让 `build_request` 自己按 `config.encrypt` 落成 eapi（见上）。
        crypto: String::new(),
        cookie: cookie.clone(),
        ua: ua.to_string(),
        real_ip: String::new(),
        e_r: None,
        domain: String::new(),
        check_token: false,
        headers: Vec::new(),
    };
    build_request(LOGOUT_URI, &json!({}), &options, seeds, config)
}

/// 出网原语。与 [`crate::netease_login::LoginIo`] 同一套路子。
#[allow(async_fn_in_trait)]
pub trait LogoutIo {
    /// `logout({ cookie })`：`request('/api/logout', {}, createOption(query))`。
    ///
    /// 应答体没人看（路由只 `await` 它），返回 `Result` 只为让「上游抛错」能被表达出来。
    async fn logout(&self, cookie: &Value) -> Result<LoginResponse, String>;
}

/// `try { await logout({ cookie: userCookie }); } catch (e) {}` + `{ ok: true }`。
///
/// 返回的就是路由要发的那份 payload —— 上游成败都不改它。
pub async fn perform_logout<I: LogoutIo>(io: &I, cookie: &str) -> Value {
    let _ = io.logout(&logout_cookie(cookie)).await;
    logout_payload()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_value_is_null_when_empty() {
        assert_eq!(logout_cookie(""), Value::Null);
        assert_eq!(
            logout_cookie("MUSIC_U=abc"),
            Value::String("MUSIC_U=abc".to_string())
        );
    }

    #[test]
    fn payload_is_ok_true() {
        assert_eq!(logout_payload(), json!({ "ok": true }));
    }
}
