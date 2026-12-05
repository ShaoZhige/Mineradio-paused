//! `/api/login/cookie` 与 `/api/login/qr/{key,create,check}`：网易云扫码登录。
//!
//! 这一组是「先有 cookie 再谈其它」的入口：前端登录弹窗先拿 `key`，渲染二维码，
//! 之后每 2 秒轮询一次 `check`；803（授权成功）时把上游回的 `Set-Cookie` 落盘，
//! 再走一遍 `getLoginInfo()` 把昵称头像补上。
//!
//! ## 四条容易照抄错的地方
//!
//! 1. **`login_qr_check` 的 catch 块引用的是 `try` 里的 `let result`** —— 那是死代码，
//!    上游一失败实际抛的是 `ReferenceError: result is not defined`。所以路由回的是
//!    500 `{ error: 'result is not defined' }`，不是「空 body + 200」。
//! 2. `noCookie: true` 是个**没有任何代码读过**的参数（`createOption` 不看它），
//!    首轮与重试的唯一差别是 `timestamp`。
//! 3. 803 应答里的 `hasCookie` 取的是**这一趟响应里的** cookie，不是落盘后的
//!    `userCookie` —— `getLoginInfo()` 可能刚把凭据判失效清掉，这里仍然回 `true`。
//! 4. `Number(body.code || r.code)` 的 `r.code` 是 `undefined`，所以 `body.code` 缺
//!    或为假值时结果是 `NaN`，`JSON.stringify` 之后成 `null`（**键还在**）。
//!
//! ## 与 JS 的已知偏差
//!
//! 二维码用 `qrcode` crate 的 SVG 渲染器出图，data URL 是 `image/svg+xml`；
//! npm 的 `qrcode` 默认出 PNG。前端是 `img.src = q.img`，两者都认。填色 / 纠错级别
//! 也不保证逐像素相同 —— 二维码本来就是「扫得出来就行」，不做字节比对。

use serde_json::{json, Map, Value};

use crate::js::{js_number, js_string, js_truthy};
use crate::netease_login::{
    cookie_input_of, enrich_login_info, normalize_login_info, read_cookie_from_response,
    resolve_login_info, LoginInfoCache, LoginIo, LoginResponse,
};
use mineradio_http::cookies::{normalize_cookie_header, raw_cookie_fallback};

/// `login_qr_key` 的上游（`weapi`）。
pub const QR_KEY_URI: &str = "/api/login/qrcode/unikey";
/// `login_qr_check` 的上游（`weapi`）。
pub const QR_CHECK_URI: &str = "/api/login/qrcode/client/login";

/// `INVALID_NETEASE_COOKIE`：`/api/login/cookie` 校验失败时的错误码（回 400）。
pub const INVALID_COOKIE_ERROR: &str = "INVALID_NETEASE_COOKIE";

/// 二维码里编码的登录地址前缀。
pub const QR_LOGIN_URL_PREFIX: &str = "https://music.163.com/login?codekey=";

/// `parseCookieString(cookieText)`：`;` 分隔、`=` 只切第一个、键值各自 trim。
///
/// 重复键**保留首次出现的位置、覆盖值**（JS 是往普通对象上赋值）。
pub fn parse_cookie_string(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for part in text.split(';') {
        let raw = part.trim();
        if raw.is_empty() {
            continue;
        }
        let Some(idx) = raw.find('=') else { continue };
        // `if (idx <= 0) return` —— `=abc` 这种没有键的丢掉。
        if idx == 0 {
            continue;
        }
        let key = raw[..idx].trim();
        let value = raw[idx + 1..].trim();
        if key.is_empty() {
            continue;
        }
        match out.iter_mut().find(|(existing, _)| existing == key) {
            Some(slot) => slot.1 = value.to_string(),
            None => out.push((key.to_string(), value.to_string())),
        }
    }
    out
}

/// `!!obj.MUSIC_U` —— 键在且值非空才算（`MUSIC_U=` 会被判成缺）。
pub fn has_music_u(normalized_cookie: &str) -> bool {
    parse_cookie_string(normalized_cookie)
        .into_iter()
        .any(|(key, value)| key == "MUSIC_U" && !value.is_empty())
}

/// `body.cookie || body.data || body.text || ''`。
///
/// 三档都可能是任意形状（字符串 / 数组 / 对象），归一化交给 [`normalized_cookie`]。
pub fn cookie_body_raw(body: &Value) -> Value {
    for key in ["cookie", "data", "text"] {
        if let Some(value) = body.get(key) {
            if js_truthy(value) {
                return value.clone();
            }
        }
    }
    Value::from("")
}

/// `saveCookie(c)` 里那半句 `normalizeCookieHeader(c) || rawCookieFallback(c)`。
pub fn normalized_cookie(raw: &Value) -> String {
    let input = cookie_input_of(raw);
    let normalized = normalize_cookie_header(&input);
    if normalized.is_empty() {
        raw_cookie_fallback(&input)
    } else {
        normalized
    }
}

/// `https://music.163.com/login?codekey=${key}`。
///
/// 🔴 `key` 缺失时路由拿到的是 `null`（`searchParams.get` 的返回值），模板串会拼成
/// 字面量 `codekey=null` —— 所以这里也接受 `Value`，`null` 走 `String(null)`。
pub fn qr_login_url(key: &Value) -> String {
    format!("{QR_LOGIN_URL_PREFIX}{}", js_string(key))
}

/// `QRCode.toDataURL(url)` 的替身：SVG + base64。
///
/// 返回 `Result` 是因为内容超出二维码容量时编码会失败 —— 那条路上 JS 的
/// `toDataURL` 是 reject，路由回 500。
pub fn qr_data_url(text: &str) -> Result<String, String> {
    use base64::Engine;

    let code = qrcode::QrCode::new(text.as_bytes()).map_err(|error| error.to_string())?;
    let svg = code.render::<qrcode::render::svg::Color>().build();
    Ok(format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(svg.as_bytes())
    ))
}

/// 出网原语。与 [`LoginIo`] 分开：这两条只有扫码用，别让登录态探测被迫实现它们。
#[allow(async_fn_in_trait)]
pub trait QrLoginIo {
    /// `login_qr_key({ timestamp })` —— 模块层已经把上游 body 包成 `{ data, code: 200 }`。
    async fn qr_key(&self, now_ms: f64) -> Result<LoginResponse, String>;
    /// `login_qr_check({ key, noCookie: true, timestamp })`。
    ///
    /// `key` 用 `Value`：路由拿到的是字符串或 `null`，两者在 `data.key` 里的写法不同。
    async fn qr_check(&self, key: &Value, now_ms: f64) -> Result<LoginResponse, String>;
}

/// `/api/login/qr/key` 的应答体：`{ key }`，拿不到就 `{}`（`undefined` 会被 JSON 丢掉）。
pub async fn create_qr_key<I: QrLoginIo>(io: &I, now_ms: f64) -> Result<Value, String> {
    let response = io.qr_key(now_ms).await?;
    let mut out = Map::new();
    // `r.body && r.body.data && r.body.data.unikey`
    if let Some(key) = response
        .body
        .get("data")
        .and_then(|data| data.get("unikey"))
    {
        out.insert("key".to_string(), key.clone());
    }
    Ok(Value::Object(out))
}

/// `/api/login/qr/create` 的应答体：`{ img, url }`。
pub fn create_qr_payload(key: &Value) -> Result<Value, String> {
    let url = qr_login_url(key);
    let img = qr_data_url(&url)?;
    Ok(json!({ "img": img, "url": url }))
}

/// `/api/login/cookie` 的结果。`invalid` 为真时回 400，`payload` 就是错误体。
#[derive(Debug, Clone)]
pub struct CookieSubmit {
    pub payload: Value,
    pub invalid: bool,
    /// 要落盘的值（`saveCookie(normalized)`）。校验通过时恒为 `Some`。
    pub saved: Option<String>,
    /// `getLoginInfo()` 判出凭据失效 —— 落盘之后再写一次空串（JS 的 `saveCookie('')`）。
    pub cleared: bool,
}

/// `/api/login/cookie`：手填 cookie 直接登录。
///
/// 顺序很重要：先校验 `MUSIC_U` → 落盘（顺带清缓存）→ 再探测登录态。
/// 探测没成功但有 cookie 时给「待同步资料」的乐观应答（`pendingProfile`）。
pub async fn submit_cookie<I: LoginIo>(
    io: &I,
    cache: &LoginInfoCache,
    body: &Value,
    now_ms: f64,
) -> Result<CookieSubmit, String> {
    let raw = cookie_body_raw(body);
    let normalized = normalized_cookie(&raw);
    if !has_music_u(&normalized) {
        return Ok(CookieSubmit {
            payload: json!({
                "loggedIn": false,
                "error": INVALID_COOKIE_ERROR,
                "message": "网易云 cookie 缺少 MUSIC_U",
            }),
            invalid: true,
            saved: None,
            cleared: false,
        });
    }

    // `saveCookie(normalized)` 只做归一化，值不会变；缓存由它顺手清掉。
    let saved = normalized.clone();
    cache.clear();

    let outcome = resolve_login_info(io, cache, &saved, now_ms).await;
    let cleared = outcome.clear_cookie;
    let mut info = outcome.info;
    // `!!userCookie` —— 失效分支里它已经被清成空串了。
    let has_cookie = !cleared;
    if !js_truthy(info.get("loggedIn").unwrap_or(&Value::Bool(false))) && has_cookie {
        info = pending_profile(Value::from("网易云用户"), Value::from(""));
    }

    let mut out = match info {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    out.insert("saved".to_string(), Value::Bool(true));
    out.insert("hasCookie".to_string(), Value::Bool(has_cookie));
    Ok(CookieSubmit {
        payload: Value::Object(out),
        invalid: false,
        saved: Some(saved),
        cleared,
    })
}

/// `/api/login/qr/check` 的结果。
#[derive(Debug, Clone)]
pub struct QrCheckOutcome {
    pub payload: Value,
    /// `saveCookie(cookie)` 的值（803 且拿到 cookie 时才有）。
    pub saved: Option<String>,
    /// 探测阶段判出失效，落盘之后要再写一次空串。
    pub cleared: bool,
}

/// `/api/login/qr/check`：轮询扫码状态。
///
/// `current_cookie` 是**调用前**的 `userCookie`：803 但这一趟没带 cookie 时，
/// `getLoginInfo()` 用的还是旧值。
pub async fn check_qr_login<I: QrLoginIo + LoginIo>(
    io: &I,
    cache: &LoginInfoCache,
    key: &Value,
    current_cookie: &str,
    now_ms: f64,
) -> Result<QrCheckOutcome, String> {
    let mut response = io.qr_check(key, now_ms).await?;
    let mut body = response_body(&response);
    let mut code = body_code(&body);
    let mut message = body_message(&body);
    let mut cookie = read_cookie_from_response(&response.cookie, &response.body);

    // `if (code === 803 && !cookie)` —— 上游偶尔第一次不给 Set-Cookie，重试一次。
    if code == Some(803.0) && cookie.is_empty() {
        if let Ok(retry) = io.qr_check(key, now_ms).await {
            let retry_cookie = read_cookie_from_response(&retry.cookie, &retry.body);
            if !retry_cookie.is_empty() {
                response = retry;
                body = response_body(&response);
                // `Number(body.code || retry.code || code)` —— 新 body 没有 code 就退回旧值。
                code = body_code(&body).or(code);
                message = if js_truthy(&body_message(&body)) {
                    body_message(&body)
                } else {
                    message
                };
                cookie = retry_cookie;
            }
        }
    }

    if code != Some(803.0) {
        // `{ code, message, nickname: body.nickname, avatar: body.avatarUrl }`
        let mut out = Map::new();
        out.insert("code".to_string(), code_value(code));
        out.insert("message".to_string(), message);
        for (key, field) in [("nickname", "nickname"), ("avatar", "avatarUrl")] {
            if let Some(value) = body.get(field) {
                out.insert(key.to_string(), value.clone());
            }
        }
        return Ok(QrCheckOutcome {
            payload: Value::Object(out),
            saved: None,
            cleared: false,
        });
    }

    // ---- 803：授权成功 ----
    let saved = if cookie.is_empty() {
        None
    } else {
        Some(cookie.clone())
    };
    // `saveCookie(cookie)` 之后 `userCookie` 就是它；没保存则沿用旧值。
    let info_cookie = saved.clone().unwrap_or_else(|| current_cookie.to_string());

    let outcome = resolve_login_info(io, cache, &info_cookie, now_ms).await;
    let cleared = outcome.clear_cookie;
    let mut info = outcome.info;

    if !js_truthy(info.get("loggedIn").unwrap_or(&Value::Bool(false))) {
        let data = body.get("data");
        // `body.profile || (body.data && body.data.profile) || {}`
        let profile = first_truthy([
            body.get("profile"),
            data.and_then(|value| value.get("profile")),
        ])
        .unwrap_or_else(|| json!({}));
        // `body.account || (body.data && body.data.account)` —— 没有 `|| {}`，可能是 undefined。
        let account = first_truthy([
            body.get("account"),
            data.and_then(|value| value.get("account")),
        ])
        .unwrap_or(Value::Null);
        // `const extra = body.data || body`
        let extra = data
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| body.clone());

        let normalized = normalize_login_info(&profile, &account, &extra, now_ms);
        info = if js_truthy(normalized.get("loggedIn").unwrap_or(&Value::Bool(false))) {
            enrich_login_info(
                io,
                &normalized,
                &profile,
                &account,
                &extra,
                &info_cookie,
                now_ms,
            )
            .await
        } else {
            normalized
        };
    }

    // `if (!info.loggedIn && cookie)` —— 拿不到资料就先乐观登录，前端 1.2 秒后自己刷新。
    if !js_truthy(info.get("loggedIn").unwrap_or(&Value::Bool(false))) && !cookie.is_empty() {
        let nickname = first_truthy([
            body.get("nickname"),
            body.get("profile")
                .and_then(|profile| profile.get("nickname")),
        ])
        .unwrap_or_else(|| Value::from("网易云用户"));
        let avatar = first_truthy([
            body.get("avatarUrl"),
            body.get("profile")
                .and_then(|profile| profile.get("avatarUrl")),
        ])
        .unwrap_or_else(|| Value::from(""));
        info = pending_profile(nickname, avatar);
    }

    let mut out = Map::new();
    out.insert("code".to_string(), code_value(code));
    out.insert("message".to_string(), message);
    if let Value::Object(map) = info {
        for (key, value) in map {
            out.insert(key, value);
        }
    }
    // `hasCookie: !!cookie` —— 用这一趟响应里的 cookie，不是落盘后的 `userCookie`。
    out.insert("hasCookie".to_string(), Value::Bool(!cookie.is_empty()));
    Ok(QrCheckOutcome {
        payload: Value::Object(out),
        saved,
        cleared,
    })
}

/// `{ loggedIn: true, pendingProfile: true, nickname, avatar, vip… }`。
fn pending_profile(nickname: Value, avatar: Value) -> Value {
    let mut out = Map::new();
    out.insert("loggedIn".to_string(), Value::Bool(true));
    out.insert("pendingProfile".to_string(), Value::Bool(true));
    out.insert("nickname".to_string(), nickname);
    out.insert("avatar".to_string(), avatar);
    out.insert("vipType".to_string(), Value::from(0));
    out.insert("vipLevel".to_string(), Value::from("none"));
    out.insert("isVip".to_string(), Value::Bool(false));
    out.insert("isSvip".to_string(), Value::Bool(false));
    out.insert("vipLabel".to_string(), Value::from("无VIP"));
    Value::Object(out)
}

/// `r.body || {}`。
fn response_body(response: &LoginResponse) -> Value {
    if js_truthy(&response.body) {
        response.body.clone()
    } else {
        Value::Object(Map::new())
    }
}

/// `Number(body.code || r.code)`：假值或缺键都落成 `NaN`（→ 应答里是 `null`）。
fn body_code(body: &Value) -> Option<f64> {
    let raw = body.get("code").filter(|value| js_truthy(value))?;
    let number = js_number(raw);
    if number.is_nan() {
        None
    } else {
        Some(number)
    }
}

/// `body.message || ''`。
fn body_message(body: &Value) -> Value {
    body.get("message")
        .filter(|value| js_truthy(value))
        .cloned()
        .unwrap_or_else(|| Value::from(""))
}

/// `NaN` → `null`（`JSON.stringify` 的规则）；整数写成整数，免得 `803.0` 与 `803` 不等。
fn code_value(code: Option<f64>) -> Value {
    match code {
        Some(number)
            if number.is_finite()
                && number.fract() == 0.0
                && number.abs() < 9.007_199_254_740_992e15 =>
        {
            Value::from(number as i64)
        }
        Some(number) if number.is_finite() => Value::from(number),
        _ => Value::Null,
    }
}

/// `a || b || …`：第一个真值，都没有就 `None`。
fn first_truthy<'a>(candidates: impl IntoIterator<Item = Option<&'a Value>>) -> Option<Value> {
    candidates
        .into_iter()
        .flatten()
        .find(|value| js_truthy(value))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cookie_string_keeps_first_position_and_overwrites_value() {
        let parsed = parse_cookie_string("a=1; b=2; a=3");
        assert_eq!(
            parsed,
            vec![
                ("a".to_string(), "3".to_string()),
                ("b".to_string(), "2".to_string()),
            ]
        );
    }

    #[test]
    fn parse_cookie_string_skips_keyless_and_empty_parts() {
        // `=abc`（idx 0）、`;;`、`novalue`（无 `=`）全部丢掉。
        let parsed = parse_cookie_string("=abc; ; novalue;  MUSIC_U = x ");
        assert_eq!(parsed, vec![("MUSIC_U".to_string(), "x".to_string())]);
    }

    #[test]
    fn parse_cookie_string_splits_on_first_equals_only() {
        let parsed = parse_cookie_string("token=a=b=c");
        assert_eq!(parsed, vec![("token".to_string(), "a=b=c".to_string())]);
    }

    #[test]
    fn music_u_with_empty_value_counts_as_missing() {
        // `!!obj.MUSIC_U` —— `MUSIC_U=` 是空串 → falsy。
        assert!(!has_music_u("MUSIC_U="));
        assert!(!has_music_u("MUSIC_U= ; a=1"));
        assert!(has_music_u("MUSIC_U=abc"));
        assert!(has_music_u("a=1; MUSIC_U=abc"));
    }

    #[test]
    fn cookie_body_prefers_cookie_then_data_then_text() {
        assert_eq!(cookie_body_raw(&json!({ "cookie": "a=1" })), json!("a=1"));
        assert_eq!(
            cookie_body_raw(&json!({ "cookie": "", "data": "b=2" })),
            json!("b=2")
        );
        assert_eq!(
            cookie_body_raw(&json!({ "cookie": null, "data": null, "text": "c=3" })),
            json!("c=3")
        );
        // 全缺 → 空串（不是 null）。
        assert_eq!(cookie_body_raw(&json!({})), json!(""));
    }

    #[test]
    fn normalized_cookie_handles_arrays_and_objects() {
        assert_eq!(
            normalized_cookie(&json!(["MUSIC_U=abc; Path=/", "__csrf=x"])),
            "MUSIC_U=abc; __csrf=x"
        );
        // 归一化不出东西时退回原文（trim 后）。
        assert_eq!(normalized_cookie(&json!(" raw ")), "raw");
    }

    #[test]
    fn qr_url_uses_js_string_of_missing_key() {
        // 路由里 `searchParams.get('key')` 缺键时是 null，模板串会拼成 "null"。
        assert_eq!(
            qr_login_url(&Value::Null),
            "https://music.163.com/login?codekey=null"
        );
        assert_eq!(
            qr_login_url(&json!("abc")),
            "https://music.163.com/login?codekey=abc"
        );
    }

    #[test]
    fn qr_data_url_is_svg_payload() {
        use base64::Engine;

        let data_url = qr_data_url("https://music.163.com/login?codekey=abc").unwrap();
        let encoded = data_url
            .strip_prefix("data:image/svg+xml;base64,")
            .expect("前缀必须是 SVG");
        let svg = String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap(),
        )
        .unwrap();
        // qrcode 的 svg 渲染器开头是 `<?xml …?>` 声明，只断言是完整 SVG。
        assert!(svg.contains("<svg xmlns="), "没有 svg 根元素");
        assert!(svg.contains("</svg>"), "SVG 没有闭合");
        // 全空内容编不出二维码？能编，但换个不可能的内容（超长）要报错。
        assert!(qr_data_url(&"x".repeat(8000)).is_err());
    }

    #[test]
    fn code_is_null_when_missing_or_falsy() {
        assert_eq!(body_code(&json!({})), None);
        // `body.code || …` 里 0 是假值 → undefined → NaN。
        assert_eq!(body_code(&json!({ "code": 0 })), None);
        assert_eq!(body_code(&json!({ "code": "803" })), Some(803.0));
        assert_eq!(body_code(&json!({ "code": 803 })), Some(803.0));
        assert_eq!(code_value(None), Value::Null);
        // 整数写成整数，不能是 803.0。
        assert_eq!(code_value(Some(803.0)).to_string(), "803");
    }

    #[test]
    fn message_falls_back_to_empty_string() {
        assert_eq!(body_message(&json!({})), json!(""));
        assert_eq!(body_message(&json!({ "message": "" })), json!(""));
        assert_eq!(body_message(&json!({ "message": 0 })), json!(""));
        assert_eq!(body_message(&json!({ "message": "ok" })), json!("ok"));
    }
}
