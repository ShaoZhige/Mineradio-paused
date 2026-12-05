//! `/api/login/status` 与后续 `/api/discover/home` 的**登录态**部分（网易云）。
//!
//! 这一层是整组网易云「需要账号」路由的地基：`handleDiscoverHome` 第一句就是
//! `await getLoginInfo()`，`/api/login/qr/check` 确认扫码后也要拿它补资料。
//!
//! ## 三件事搬在这里
//!
//! 1. **资料归一化**：`normalizeLoginInfo` + `normalizeNeteaseVip`。VIP 判定看着啰嗦，
//!    但每一条回退都有来历（`firstPopulatedObject` 挡空 `vipInfo` 壳子、
//!    `activeNeteaseVipPackage` 用过期时间否掉历史套餐），照抄。
//! 2. **两条上游的身份探测**：`login_status`（`/api/w/nuser/account/get`，weapi）优先，
//!    失败再 `user_account`（`/api/nuser/account/get`）。前者对扫码后的资料刷新更及时。
//! 3. **VIP 补全**：`vip_info_v2` → `vip_info`，5 分钟按 userId 缓存。
//!
//! ## 与 JS 的已知偏差
//!
//! - **超时不在这里表达**。JS 用 `promiseWithTimeout(..., 2400)` 包住两趟探测、
//!   用 1800 包住 VIP 补全；Rust 侧把超时下放到 HTTP 客户端（每趟请求各自的超时），
//!   编排层只看 `Result`。对单请求的探测而言两者等价；VIP 那趟「v2 失败再 v1」
//!   在 JS 里共享同一个 1800 ms 预算，这里各给一份 —— 极端慢网下总耗时可能翻倍，
//!   但结果（拿到就用、拿不到就不补）不变。
//! - **in-flight 合流不搬**：JS 的 `neteaseLoginInfoCache.promise` 让同一 cookie 的
//!   并发查询共用一趟上游。这里只做「30 秒结果缓存」，并发窗口内会各发一趟。
//!   与 [`crate::netease_lyric`] 的取舍一致（单线程 axum handler 下窗口极窄）。
//! - **`admin` 风格的 `Date.now()` 冻结**：JS 在 `activeNeteaseVipPackage` 里现取
//!   `Date.now()`，Rust 侧把它提成参数 `now_ms`（回放要冻结时钟）。

use std::sync::Mutex;

use serde_json::{json, Map, Value};

use crate::js::{first_populated_object, js_number, js_string, js_truthy};
use crate::server_common::{normalize_api_code, normalize_api_message};

/// `NETEASE_LOGIN_INFO_CACHE_TTL_MS`（30 秒）。
pub const LOGIN_INFO_CACHE_TTL_MS: f64 = 30.0 * 1000.0;
/// `fetchNeteaseVipInfo` 里的 5 分钟缓存。
pub const VIP_INFO_CACHE_TTL_MS: f64 = 5.0 * 60.0 * 1000.0;

/// `login_status` 走的 URI（weapi）。
pub const LOGIN_STATUS_URI: &str = "/api/w/nuser/account/get";
/// `user_account` 走的 URI。
pub const USER_ACCOUNT_URI: &str = "/api/nuser/account/get";
/// `vip_info_v2` 走的 URI。
pub const VIP_INFO_V2_URI: &str = "/api/music-vip-membership/client/vip/info";
/// `vip_info` 走的 URI。
pub const VIP_INFO_URI: &str = "/api/music-vip-membership/front/vip/info";

/// `firstPositiveNumberFrom(objects, keys)`：按对象序 × 键序找第一个 `Number(x) > 0`。
///
/// `undefined`（键缺失）在 JS 里是 `NaN`，同样不 > 0 —— 与直接跳过等价。
fn first_positive_number_from(objects: &[&Value], keys: &[&str]) -> f64 {
    for obj in objects {
        let Some(map) = obj.as_object() else {
            continue;
        };
        for key in keys {
            let Some(value) = map.get(*key) else {
                continue;
            };
            let number = js_number(value);
            if number.is_finite() && number > 0.0 {
                return number;
            }
        }
    }
    0.0
}

/// `collectStringValues(value, out, depth)`：只收**非空字符串**，深度 > 4 停。
fn collect_string_values(value: &Value, out: &mut Vec<String>, depth: usize) {
    if depth > 4 {
        return;
    }
    match value {
        Value::Null => {}
        Value::String(text) => {
            if !text.is_empty() {
                out.push(text.clone());
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_string_values(item, out, depth + 1);
            }
        }
        Value::Object(map) => {
            for (_key, child) in map {
                collect_string_values(child, out, depth + 1);
            }
        }
        // 数字 / 布尔：`typeof !== 'string'` 且不是容器，JS 里两个分支都不进。
        _ => {}
    }
}

/// `collectVipStringValues(value, out, depth)`：只往**键名像 VIP 的子树**里挖。
///
/// 与上一个函数的差别是：这里连**字符串本身都不收**（`typeof !== 'object'` 直接 return），
/// 只有键名命中 `/vip|svip|member|associator|privilege|right|level|package|label|title|type/i`
/// 时才用 `collectStringValues` 往下收。
fn collect_vip_string_values(value: &Value, out: &mut Vec<String>, depth: usize) {
    if depth > 4 {
        return;
    }
    match value {
        Value::Null => {}
        Value::Array(items) => {
            for item in items {
                collect_vip_string_values(item, out, depth + 1);
            }
        }
        Value::Object(map) => {
            for (key, child) in map {
                let lowered = key.to_lowercase();
                let looks_vip = ["vip", "svip", "member", "associator", "privilege", "right"]
                    .iter()
                    .any(|token| lowered.contains(token))
                    || ["level", "package", "label", "title", "type"]
                        .iter()
                        .any(|token| lowered.contains(token));
                if looks_vip {
                    collect_string_values(child, out, depth + 1);
                } else if child.is_object() {
                    collect_vip_string_values(child, out, depth + 1);
                }
            }
        }
        // 标量（含字符串）：`typeof value !== 'object'` 在 JS 里是直接 return。
        _ => {}
    }
}

/// `activeNeteaseVipPackage(pkg)`：没过期、且带一个正的等级字段才算生效。
pub fn active_netease_vip_package(pkg: &Value, now_ms: f64) -> bool {
    if !pkg.is_object() {
        return false;
    }
    let Some(map) = pkg.as_object() else {
        return false;
    };
    let pick = |keys: [&str; 4]| -> f64 {
        for key in keys {
            if let Some(value) = map.get(key) {
                let number = js_number(value);
                if number.is_finite() && number != 0.0 {
                    return number;
                }
            }
        }
        0.0
    };
    let expire = pick(["expireTime", "expire_time", "expire", "endTime"]);
    if expire != 0.0 && expire < now_ms {
        return false;
    }
    first_positive_number_from(
        &[pkg],
        &[
            "vipLevel",
            "vip_level",
            "level",
            "vipType",
            "vip_type",
            "vipCode",
            "vip_code",
            "status",
        ],
    ) > 0.0
}

/// `normalizeNeteaseVip(profile, account, extra)` → `{ vipType, vipLevel, isVip, isSvip, vipLabel }`。
///
/// 输出键序是契约（`sendJSON` 的对象序会被前端原样看到）。
pub fn normalize_netease_vip(
    profile: &Value,
    account: &Value,
    extra: &Value,
    now_ms: f64,
) -> Value {
    let empty = Value::Object(Map::new());
    let profile = if profile.is_object() { profile } else { &empty };
    let account = if account.is_object() { account } else { &empty };
    let extra = if extra.is_object() { extra } else { &empty };

    let candidates = [
        profile.get("vipInfo"),
        profile.get("vipinfo"),
        account.get("vipInfo"),
        account.get("vipinfo"),
        extra.get("vipInfo"),
        extra.get("vipinfo"),
    ];
    let mut vip_info_candidates: Vec<Value> = Vec::new();
    for candidate in candidates.into_iter().flatten() {
        vip_info_candidates.push(candidate.clone());
    }
    let vip_info = first_populated_object(&Value::Array(vip_info_candidates));

    // `const vipExtra = extra.vipExtra || extra.vip_info || extra.vipInfoV2 || {}`
    let vip_extra = ["vipExtra", "vip_info", "vipInfoV2"]
        .iter()
        .filter_map(|key| extra.get(*key))
        .find(|value| js_truthy(value))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    // `const vipData = vipExtra.data || vipExtra`
    let vip_data = vip_extra
        .get("data")
        .filter(|value| js_truthy(value))
        .cloned()
        .unwrap_or_else(|| vip_extra.clone());

    let objects = [account, profile, &vip_info, extra, &vip_data];

    // 只从 profile/account 的标准 vipType 字段取，避免误读其他 numeric level。
    let vip_type = first_positive_number_from(&objects, &["vipType", "vip_type", "viptype"]);

    // `collectVipStringValues({account, profile, vipInfo, extra, vipData}, [], 0).join(' ').toLowerCase()`
    let rooted = json!({
        "account": account,
        "profile": profile,
        "vipInfo": vip_info,
        "extra": extra,
        "vipData": vip_data,
    });
    let mut strings: Vec<String> = Vec::new();
    collect_vip_string_values(&rooted, &mut strings, 0);
    let text = strings.join(" ").to_lowercase();

    let pick = |sources: &[(&Value, [&str; 2])]| -> Value {
        for (source, keys) in sources {
            for key in keys {
                if let Some(value) = source.get(*key) {
                    if js_truthy(value) {
                        return value.clone();
                    }
                }
            }
        }
        Value::Null
    };

    let redplus = pick(&[
        (&vip_data, ["redplus", "redPlus"]),
        (&vip_info, ["redplus", "redPlus"]),
        (extra, ["redplus", "redPlus"]),
    ]);
    let associator = pick(&[
        (&vip_data, ["associator", "associator"]),
        (&vip_info, ["associator", "associator"]),
        (extra, ["associator", "associator"]),
    ]);
    let music_package = pick(&[
        (&vip_data, ["musicPackage", "music_package"]),
        (&vip_info, ["musicPackage", "music_package"]),
        (extra, ["musicPackage", "music_package"]),
    ]);

    let svip_type = first_positive_number_from(
        &objects,
        &[
            "svipType",
            "svip_type",
            "superVipLevel",
            "super_vip_level",
            "superVipType",
            "super_vip_type",
        ],
    );

    // `objects.some(obj => obj && (… === true || Number(…) > 0))`
    let flag_from = |keys: &[&str]| -> bool {
        for obj in &objects {
            let Some(map) = obj.as_object() else {
                continue;
            };
            for key in keys {
                if let Some(value) = map.get(*key) {
                    if value.as_bool() == Some(true) {
                        return true;
                    }
                }
            }
            // `Number(obj.a || obj.b || … || 0)`：`||` 链取第一个真值。
            let chained = keys
                .iter()
                .filter_map(|key| map.get(*key))
                .find(|value| js_truthy(value));
            let number = match chained {
                Some(value) => js_number(value),
                None => 0.0,
            };
            if number.is_finite() && number > 0.0 {
                return true;
            }
        }
        false
    };

    let svip_flag = flag_from(&[
        "isSvip",
        "is_svip",
        "svip",
        "svipType",
        "svip_type",
        "superVipLevel",
        "super_vip_level",
    ]) || regex_svip(&text);
    let vip_flag = flag_from(&["isVip", "is_vip", "vip", "vipFlag", "vipflag"]) || regex_vip(&text);

    let svip_resolved =
        svip_flag || svip_type > 0.0 || active_netease_vip_package(&redplus, now_ms);
    let vip_resolved = vip_flag
        || active_netease_vip_package(&associator, now_ms)
        || active_netease_vip_package(&music_package, now_ms);

    let is_svip = svip_resolved;
    let is_vip = is_svip || vip_resolved || vip_type > 0.0;
    let vip_level = if is_svip {
        "svip"
    } else if is_vip {
        "vip"
    } else {
        "none"
    };

    let mut out = Map::new();
    out.insert("vipType".to_string(), number_value(vip_type));
    out.insert("vipLevel".to_string(), Value::from(vip_level));
    out.insert("isVip".to_string(), Value::Bool(is_vip));
    out.insert("isSvip".to_string(), Value::Bool(is_svip));
    out.insert(
        "vipLabel".to_string(),
        Value::from(match vip_level {
            "svip" => "SVIP",
            "vip" => "VIP",
            _ => "无VIP",
        }),
    );
    Value::Object(out)
}

/// `/svip|supervip|super_vip|黑胶svip|超级会员/` 的小写匹配。
fn regex_svip(text: &str) -> bool {
    text.contains("svip")
        || text.contains("supervip")
        || text.contains("super_vip")
        || text.contains("黑胶svip")
        || text.contains("超级会员")
}

/// `/vip|黑胶|会员/` 的小写匹配。
fn regex_vip(text: &str) -> bool {
    text.contains("vip") || text.contains("黑胶") || text.contains("会员")
}

/// `Number` 形状的 JSON 值：整数写成整数（`vipType` 常是 `0`，写成 `0.0` 前端会看到 `0.0`）。
fn number_value(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15 {
        Value::from(value as i64)
    } else if value.is_finite() {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    }
}

/// `normalizeLoginInfo(profile, account, extra)`。
///
/// 拿不到 `userId` 就只回 `{ loggedIn: false }`（**没有** VIP 字段 —— JS 就是这样）。
pub fn normalize_login_info(profile: &Value, account: &Value, extra: &Value, now_ms: f64) -> Value {
    let empty = Value::Object(Map::new());
    let profile = if profile.is_object() { profile } else { &empty };
    let account = if account.is_object() { account } else { &empty };

    let pick = |source: &Value, keys: &[&str]| -> Value {
        for key in keys {
            if let Some(value) = source.get(*key) {
                if js_truthy(value) {
                    return value.clone();
                }
            }
        }
        Value::Null
    };

    let user_id = {
        let from_profile = pick(profile, &["userId", "user_id", "id"]);
        if js_truthy(&from_profile) {
            from_profile
        } else {
            let from_account = pick(account, &["userId", "id"]);
            if js_truthy(&from_account) {
                from_account
            } else {
                // `|| ''` 的兜底。
                //
                // 🔴 `userId: 0` 走不到这里被当成 0 —— `||` 链把 `0` 当假值跳过，最后落成 `''`。
                // 所以 JS 那句 `userId === 0` 在整个链上**不可达**（fixture `info: userId=0 …` 钉的就是这个结果：
                // `{loggedIn:false}`）。下面的 `||` 只是照抄，不要以为「0 也算登录」。
                Value::from("")
            }
        }
    };
    // `if (!(userId || userId === 0)) return { loggedIn: false };` —— 后半个条件是死分支，保留只为对齐原文。
    let usable = js_truthy(&user_id) || user_id.as_f64() == Some(0.0);
    if !usable {
        return json!({ "loggedIn": false });
    }

    let vip = normalize_netease_vip(profile, account, extra, now_ms);
    let mut out = Map::new();
    out.insert("loggedIn".to_string(), Value::Bool(true));
    out.insert("userId".to_string(), user_id);
    out.insert("nickname".to_string(), {
        let candidate = pick(profile, &["nickname", "userName"]);
        if js_truthy(&candidate) {
            candidate
        } else {
            Value::from("网易云用户")
        }
    });
    out.insert("avatar".to_string(), {
        let candidate = pick(profile, &["avatarUrl", "avatar"]);
        if js_truthy(&candidate) {
            candidate
        } else {
            Value::from("")
        }
    });
    if let Value::Object(vip_map) = vip {
        for (key, value) in vip_map {
            out.insert(key, value);
        }
    }
    Value::Object(out)
}

/// `isNeteaseAuthInvalidPayload(payload)`：301/401，或「消息像未登录」且 code ≥ 300。
pub fn is_netease_auth_invalid_payload(payload: &Value) -> bool {
    let code = normalize_api_code(payload);
    if code == 301.0 || code == 401.0 {
        return true;
    }
    let message = js_string(&normalize_api_message(payload)).to_lowercase();
    let looks_like_login = message.contains("未登录")
        || message.contains("需要登录")
        || message.contains("请先登录")
        || message.contains("login");
    looks_like_login && code >= 300.0
}

/// `readCookieFromResponse(resp)`：四个候选里取第一个归一化后非空的。
pub fn read_cookie_from_response(cookie: &Value, body: &Value) -> String {
    use mineradio_http::cookies::normalize_cookie_header;

    let data = body.get("data").cloned().unwrap_or(Value::Null);
    let candidates = [
        cookie.clone(),
        body.get("cookie").cloned().unwrap_or(Value::Null),
        data.get("cookie").cloned().unwrap_or(Value::Null),
        data.get("cookies").cloned().unwrap_or(Value::Null),
    ];
    for candidate in candidates {
        let input = cookie_input_of(&candidate);
        let normalized = normalize_cookie_header(&input);
        if !normalized.is_empty() {
            return normalized;
        }
    }
    String::new()
}

/// `serde_json::Value` → [`CookieInput`]（`undefined` 没有对应物，`null` 走 [`CookieInput::Null`]）。
///
/// `/api/login/cookie` 也要用它（请求体里的 `cookie` 可能是字符串、数组或对象）。
pub(crate) fn cookie_input_of(value: &Value) -> mineradio_http::cookies::CookieInput {
    use mineradio_http::cookies::CookieInput;
    match value {
        Value::Null => CookieInput::Null,
        Value::Bool(flag) => CookieInput::Bool(*flag),
        Value::Number(number) => CookieInput::Number(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => CookieInput::Text(text.clone()),
        Value::Array(items) => CookieInput::Array(items.iter().map(cookie_input_of).collect()),
        Value::Object(map) => CookieInput::Object(
            map.iter()
                .map(|(key, child)| (key.clone(), cookie_input_of(child)))
                .collect(),
        ),
    }
}

/// `login_status` 模块层的包装（`NeteaseCloudMusicApi/module/login_status.js`）。
///
/// 那个模块在 `body.code === 200` 时把**整份 body 塞进 `data`**，非 200 原样返回：
///
/// ```js
/// if (result.body.code === 200) result = { status: 200, body: { data: { ...result.body } }, cookie: result.cookie }
/// ```
///
/// 🔴 **回放 fixture 是在这层之后截的**（桩直接给 `result.body`），所以这条包装
/// 只影响真出网那条路 —— fixture 全绿**不代表**这里对。
/// `code` 用严格数字比较（JS 是 `=== 200`，`"200"` 字符串不触发包装）。
pub fn wrap_login_status_body(body: Value) -> Value {
    if body.get("code").and_then(Value::as_f64) == Some(200.0) {
        json!({ "data": body })
    } else {
        body
    }
}

/// 一次上游应答。`cookie` 是模块层 `result.cookie` 的原值（可能是数组）。
#[derive(Debug, Clone, Default)]
pub struct LoginResponse {
    pub body: Value,
    pub cookie: Value,
}

/// 出网原语。与 [`crate::netease_search::SearchIo`] 同一套路子。
#[allow(async_fn_in_trait)]
pub trait LoginIo {
    /// `login_status({ cookie, timestamp })`。
    async fn login_status(&self, cookie: &str, now_ms: f64) -> Result<LoginResponse, String>;
    /// `user_account({ cookie, timestamp })`。
    async fn user_account(&self, cookie: &str, now_ms: f64) -> Result<LoginResponse, String>;
    /// `vip_info_v2({ uid, cookie, timestamp })`。
    async fn vip_info_v2(
        &self,
        uid: &str,
        cookie: &str,
        now_ms: f64,
    ) -> Result<LoginResponse, String>;
    /// `vip_info({ uid, cookie, timestamp })` —— v2 失败时的降级。
    async fn vip_info(&self, uid: &str, cookie: &str, now_ms: f64)
        -> Result<LoginResponse, String>;
}

/// 一次登录态探测的结果。
#[derive(Debug, Clone)]
pub struct LoginOutcome {
    /// 对外应答体（`sendJSON(res, info)`）。
    pub info: Value,
    /// JS 里 `saveCookie('')` 的那一次副作用（凭据已失效）。
    pub clear_cookie: bool,
}

/// 登录探测**收尾**时的未登录应答体（`fetchNeteaseLoginInfo` 第 4514 / 4517 行）。
///
/// JS 是 `{ loggedIn: false, hasCookie: !!userCookie, vipType: … }` —— 🔴 **`hasCookie`
/// 键恒在**，值可能是 `false`。漏了 `false` 那条会少一个字段：`saveCookie('')` 刚把
/// `userCookie` 清空时 `!!''` 就是 `false`，前端据此区分「有 cookie 但已失效」与
/// 「压根没存过 cookie」。
pub fn logged_out_info(has_cookie: bool) -> Value {
    let mut out = Map::new();
    out.insert("loggedIn".to_string(), Value::Bool(false));
    out.insert("hasCookie".to_string(), Value::Bool(has_cookie));
    for (key, value) in vip_placeholder_fields() {
        out.insert(key, value);
    }
    Value::Object(out)
}

/// 完全没有 cookie 时的未登录应答体（`fetchNeteaseLoginInfo` 第一句早退）。
///
/// 🔴 这一条**没有 `hasCookie` 键** —— 与 [`logged_out_info`] 的差别就在这里，
/// 两者不能合并（合并后 `/api/login/status` 的首个分支会多出一个字段）。
pub fn logged_out_info_without_cookie() -> Value {
    let mut out = Map::new();
    out.insert("loggedIn".to_string(), Value::Bool(false));
    for (key, value) in vip_placeholder_fields() {
        out.insert(key, value);
    }
    Value::Object(out)
}

/// 未登录应答里那五个 VIP 占位字段（键序固定）。
fn vip_placeholder_fields() -> Vec<(String, Value)> {
    vec![
        ("vipType".to_string(), Value::from(0)),
        ("vipLevel".to_string(), Value::from("none")),
        ("isVip".to_string(), Value::Bool(false)),
        ("isSvip".to_string(), Value::Bool(false)),
        ("vipLabel".to_string(), Value::from("无VIP")),
    ]
}

/// `enrichNeteaseLoginInfo(info, profile, account, extra)`。
///
/// VIP 补全失败就原样返回 `info` —— 补资料是**锦上添花**，不能让它把已确认的登录态拖垮。
pub async fn enrich_login_info<I: LoginIo>(
    io: &I,
    info: &Value,
    profile: &Value,
    account: &Value,
    extra: &Value,
    cookie: &str,
    now_ms: f64,
) -> Value {
    if !js_truthy(info.get("loggedIn").unwrap_or(&Value::Bool(false))) {
        return info.clone();
    }
    let user_id = info.get("userId").cloned().unwrap_or(Value::Null);
    if !js_truthy(&user_id) {
        return info.clone();
    }
    let uid = js_string(&user_id);
    let vip_extra = fetch_vip_info(io, &uid, cookie, now_ms).await;
    let Some(vip_extra) = vip_extra else {
        return info.clone();
    };
    // `{ ...(extra || {}), vipExtra }`
    let mut spread = Map::new();
    if let Value::Object(map) = extra {
        for (key, value) in map {
            spread.insert(key.clone(), value.clone());
        }
    }
    spread.insert("vipExtra".to_string(), vip_extra);
    let vip = normalize_netease_vip(profile, account, &Value::Object(spread), now_ms);
    let mut out = match info {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    if let Value::Object(vip_map) = vip {
        for (key, value) in vip_map {
            out.insert(key, value);
        }
    }
    Value::Object(out)
}

/// `fetchNeteaseVipInfo(userId)`：v2 优先、v1 兜底；两边都失败给 `None`。
///
/// 缓存（5 分钟 / 按 userId）在 [`LoginInfoCache`] 之外：JS 是模块级 `Map`。
/// 这里不带缓存 —— 一次登录态探测最多补一趟 VIP，而 30 秒的整体缓存已经把频率压住了。
pub async fn fetch_vip_info<I: LoginIo>(
    io: &I,
    uid: &str,
    cookie: &str,
    now_ms: f64,
) -> Option<Value> {
    if uid.trim().is_empty() || cookie.is_empty() {
        return None;
    }
    if let Ok(response) = io.vip_info_v2(uid, cookie, now_ms).await {
        // `body = r && r.body ? r.body : r`
        return Some(if js_truthy(&response.body) {
            response.body
        } else {
            // `r.body ? r.body : r` —— body 为假值时整份应答就是结果（模块层恒带 status:200）。
            json!({ "status": 200, "body": response.body, "cookie": response.cookie })
        });
    }
    if let Ok(response) = io.vip_info(uid, cookie, now_ms).await {
        return Some(if js_truthy(&response.body) {
            response.body
        } else {
            json!({ "status": 200, "body": response.body, "cookie": response.cookie })
        });
    }
    None
}

/// `fetchNeteaseLoginInfo()`：`login_status` 优先，失败降级 `user_account`。
pub async fn fetch_login_info<I: LoginIo>(io: &I, cookie: &str, now_ms: f64) -> LoginOutcome {
    if cookie.is_empty() {
        return LoginOutcome {
            info: logged_out_info_without_cookie(),
            clear_cookie: false,
        };
    }

    // 1) login_status：对二维码 cookie 的资料刷新更及时。
    if let Ok(response) = io.login_status(cookie, now_ms).await {
        let body = if js_truthy(&response.body) {
            response.body
        } else {
            Value::Object(Map::new())
        };
        // `const data = body.data || body`
        let data = body
            .get("data")
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| body.clone());
        // `const profile = data.profile || body.profile`
        let profile = data
            .get("profile")
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| body.get("profile").cloned().unwrap_or(Value::Null));
        let account = data
            .get("account")
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| body.get("account").cloned().unwrap_or(Value::Null));
        let info = normalize_login_info(&profile, &account, &data, now_ms);
        if js_truthy(info.get("loggedIn").unwrap_or(&Value::Bool(false))) {
            let enriched =
                enrich_login_info(io, &info, &profile, &account, &data, cookie, now_ms).await;
            return LoginOutcome {
                info: enriched,
                clear_cookie: false,
            };
        }
    }

    // 2) user_account：带上 `isNeteaseAuthInvalidPayload` 的清 cookie 判定。
    match io.user_account(cookie, now_ms).await {
        Ok(response) => {
            let body = if js_truthy(&response.body) {
                response.body.clone()
            } else {
                Value::Object(Map::new())
            };
            let profile = body.get("profile").cloned().unwrap_or(Value::Null);
            let account = body.get("account").cloned().unwrap_or(Value::Null);
            let info = normalize_login_info(&profile, &account, &body, now_ms);
            if js_truthy(info.get("loggedIn").unwrap_or(&Value::Bool(false))) {
                let enriched =
                    enrich_login_info(io, &info, &profile, &account, &body, cookie, now_ms).await;
                return LoginOutcome {
                    info: enriched,
                    clear_cookie: false,
                };
            }
            // `if (isNeteaseAuthInvalidPayload(acc)) saveCookie('')` —— 那份副作用会把
            // `userCookie` 清成空串，紧接着构造的 `hasCookie: !!userCookie` 就是 `false`。
            // 所以这里的 `hasCookie` 必须跟着失效判定走，不能恒为 true。
            let invalid = is_netease_auth_invalid_payload(&json!({
                "body": response.body,
                "cookie": response.cookie,
            }));
            LoginOutcome {
                info: logged_out_info(!invalid),
                clear_cookie: invalid,
            }
        }
        Err(_) => LoginOutcome {
            info: logged_out_info(true),
            clear_cookie: false,
        },
    }
}

/// `getLoginInfo()`：没有 cookie 早退 → 30 秒缓存 → [`fetch_login_info`]，失效时清缓存。
///
/// 三个调用方（`/api/login/status`、`/api/login/cookie`、`/api/login/qr/check`）本来
/// 各自抄一遍「查缓存 / 走上游 / 落缓存」，抄第三遍时就会走偏 —— 收在这里一份。
pub async fn resolve_login_info<I: LoginIo>(
    io: &I,
    cache: &LoginInfoCache,
    cookie: &str,
    now_ms: f64,
) -> LoginOutcome {
    if cookie.is_empty() {
        return LoginOutcome {
            info: logged_out_info_without_cookie(),
            clear_cookie: false,
        };
    }
    if let Some(hit) = cache.read(cookie, now_ms) {
        return LoginOutcome {
            info: hit,
            clear_cookie: false,
        };
    }
    let outcome = fetch_login_info(io, cookie, now_ms).await;
    // JS 的 `saveCookie` 会先清缓存；而写缓存还要求 `userCookie === cookieKey`，
    // 失效分支里 `userCookie` 已经被清空了，所以此时**不写**。
    if outcome.clear_cookie {
        cache.clear();
    } else {
        cache.write(cookie, &outcome.info, now_ms);
    }
    outcome
}

/// `neteaseLoginInfoCache` 的结果缓存：30 秒 / 按 cookie。
///
/// 🔴 与 JS 一致的一点：缓存**按 cookie 串**命中，cookie 变了立刻失效。
#[derive(Debug, Default)]
pub struct LoginInfoCache {
    entry: Mutex<Option<(String, f64, Value)>>,
}

impl LoginInfoCache {
    pub fn new() -> Self {
        Self {
            entry: Mutex::new(None),
        }
    }

    /// 命中返回 `Some`（`now_ms - at < TTL`，边界上仍有效）。
    pub fn read(&self, cookie: &str, now_ms: f64) -> Option<Value> {
        let guard = self.entry.lock().ok()?;
        let (cached_cookie, at, value) = guard.as_ref()?;
        if cached_cookie != cookie {
            return None;
        }
        if now_ms - *at < LOGIN_INFO_CACHE_TTL_MS {
            return Some(value.clone());
        }
        None
    }

    pub fn write(&self, cookie: &str, value: &Value, now_ms: f64) {
        if let Ok(mut guard) = self.entry.lock() {
            *guard = Some((cookie.to_string(), now_ms, value.clone()));
        }
    }

    /// `clearNeteaseLoginInfoCache()`。
    pub fn clear(&self) {
        if let Ok(mut guard) = self.entry.lock() {
            *guard = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_800_000_000_000.0;

    #[test]
    fn vip_type_zero_is_written_as_integer() {
        let vip = normalize_netease_vip(&json!({}), &json!({}), &json!({}), NOW);
        assert_eq!(vip["vipType"], json!(0));
        let keys: Vec<&str> = vip
            .as_object()
            .expect("对象")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["vipType", "vipLevel", "isVip", "isSvip", "vipLabel"]);
    }

    #[test]
    fn empty_vip_info_shell_does_not_shadow_the_real_one() {
        // profile.vipInfo 是空壳，account.vipInfo 才是真货。
        let vip = normalize_netease_vip(
            &json!({ "vipInfo": {} }),
            &json!({ "vipInfo": { "vipType": 11 } }),
            &json!({}),
            NOW,
        );
        assert_eq!(vip["vipLevel"], "vip");
    }

    #[test]
    fn svip_flag_wins_over_vip() {
        let vip = normalize_netease_vip(
            &json!({ "isSvip": true }),
            &json!({ "vipType": 11 }),
            &json!({}),
            NOW,
        );
        assert_eq!(vip["vipLevel"], "svip");
        assert_eq!(vip["vipLabel"], "SVIP");
    }

    #[test]
    fn expired_package_is_not_active() {
        assert!(!active_netease_vip_package(
            &json!({ "expireTime": 1000, "vipLevel": 1 }),
            NOW
        ));
        assert!(active_netease_vip_package(
            &json!({ "expireTime": 0, "vipLevel": 1 }),
            NOW
        ));
    }

    #[test]
    fn login_info_without_user_id_is_not_logged_in() {
        let info = normalize_login_info(&json!({}), &json!({}), &json!({}), NOW);
        assert_eq!(info, json!({ "loggedIn": false }));
    }

    #[test]
    fn login_info_keeps_the_js_key_order() {
        let info = normalize_login_info(
            &json!({ "userId": 42, "nickname": "n", "avatarUrl": "a" }),
            &json!({}),
            &json!({}),
            NOW,
        );
        let keys: Vec<&str> = info
            .as_object()
            .expect("对象")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "loggedIn", "userId", "nickname", "avatar", "vipType", "vipLevel", "isVip",
                "isSvip", "vipLabel"
            ]
        );
    }

    #[test]
    fn auth_invalid_payload_catches_301() {
        assert!(is_netease_auth_invalid_payload(&json!({ "code": 301 })));
        assert!(is_netease_auth_invalid_payload(&json!({ "code": 401 })));
        assert!(!is_netease_auth_invalid_payload(&json!({ "code": 200 })));
        assert!(is_netease_auth_invalid_payload(
            &json!({ "code": 502, "message": "未登录" })
        ));
    }

    #[test]
    fn cookie_from_response_prefers_the_module_level_field() {
        assert_eq!(
            read_cookie_from_response(
                &json!(["MUSIC_U=abc"]),
                &json!({ "cookie": "MUSIC_U=body" })
            ),
            "MUSIC_U=abc"
        );
        assert_eq!(
            read_cookie_from_response(
                &json!(null),
                &json!({ "data": { "cookies": ["a=1", "b=2"] } })
            ),
            "a=1; b=2"
        );
        assert_eq!(read_cookie_from_response(&json!(null), &json!({})), "");
    }

    #[test]
    fn login_status_body_is_wrapped_only_on_code_200() {
        // `code: 200` → 整份 body 进 `data`（`data.profile` 才读得到）。
        assert_eq!(
            wrap_login_status_body(json!({ "code": 200, "profile": { "userId": 1 } })),
            json!({ "data": { "code": 200, "profile": { "userId": 1 } } })
        );
        // 非 200 原样（`code: 301` 的失效应答不能被包一层，否则 `isNeteaseAuthInvalidPayload` 读不到）。
        assert_eq!(
            wrap_login_status_body(json!({ "code": 301, "message": "未登录" })),
            json!({ "code": 301, "message": "未登录" })
        );
        // 字符串 "200" 不触发（JS 是 `=== 200`）。
        assert_eq!(
            wrap_login_status_body(json!({ "code": "200" })),
            json!({ "code": "200" })
        );
        // 没有 code 也不触发。
        assert_eq!(wrap_login_status_body(json!({})), json!({}));
    }

    #[test]
    fn cache_ttl_boundary_is_exclusive() {
        let cache = LoginInfoCache::new();
        cache.write("c=1", &json!({ "loggedIn": true }), NOW);
        assert!(cache
            .read("c=1", NOW + LOGIN_INFO_CACHE_TTL_MS - 1.0)
            .is_some());
        assert!(cache.read("c=1", NOW + LOGIN_INFO_CACHE_TTL_MS).is_none());
        assert!(cache.read("c=2", NOW).is_none(), "cookie 变了立即失效");
    }
}
