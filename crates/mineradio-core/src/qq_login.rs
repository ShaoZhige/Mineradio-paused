//! `/api/qq/login/cookie`：QQ 音乐 cookie 落盘前的归一化、校验与资料编排。
//!
//! 上游两步（`server.js` 的 `getQQLoginInfo`）：
//!
//! 1. `GET c.y.qq.com/rsc/fcgi-bin/fcg_get_profile_homepage.fcg` —— 昵称 / 头像 / 资料里的会员位；
//! 2. 三条 `musicu.fcg` 探头 —— 会员状态（`userInfo.VipQueryServer` 的 v2-list / v1-list / v2-single）。
//!
//! 两步**并发**：VIP 那条先失败也不影响资料（JS 里 `vipProbePromise.catch(() => null)`）。
//!
//! 容易抄错的地方：
//!
//! 1. **profile 请求的 13 个查询参数有顺序**（`searchParams.set` 的次序就是序列化次序），
//!    `platform=yqq.json` 里的 `.` 与 `-` 不编码。
//! 2. **`body.code === 1000 || body.result === 301` 是严格相等**，不是 `Number(code) === 1000`：
//!    上游把 code 写成字符串 `"1000"` 时 JS 判 false，这里也必须 false。
//! 3. **cookie 里缺 `qm_keyst` 但缺不了 `uin`** 时仍算「已同步账号」：
//!    路由回 400 + `QQ_PLAYBACK_AUTH_INCOMPLETE` + `partial: true`，前端据此提示"重新授权"。
//! 4. **校验用的对象是刚归一化的串，不是全局 `qqCookie`**：`parseCookieString(normalized)`。
//! 5. VIP 探头只有**三条全部失败**时才算没探测（`resolved: false` → 传 `null` 进合并）。
//!
//! 回放：`scripts/record-qq-login-cookie.js` → `qq-login-cookie-cases.jsonl`。

use serde_json::{json, Map, Value};

use crate::js::{js_string, js_truthy};
use crate::qq_common::{
    merge_qq_vip_status, normalize_qq_cookie_input, normalize_qq_profile, parse_cookie_string,
    qq_cookie_music_key, qq_cookie_playback_key, qq_cookie_uin,
};
use crate::qq_vip::{resolve_qq_vip_from_probes, QqVipStatus};

/// `getQQLoginInfo` 打的资料上游。
pub const QQ_PROFILE_URI: &str = "https://c.y.qq.com/rsc/fcgi-bin/fcg_get_profile_homepage.fcg";
/// 三条 VIP 探头打的上游（`qqMusicRequest`）。
pub const QQ_MUSICU_URI: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";

/// 出网原语：资料一趟、musicu 一趟。
///
/// `request_musicu` 的入参是 probe 里的 `body` 对象（不含 `source` / `responseKey` / `uin`）。
#[allow(async_fn_in_trait)]
pub trait QqLoginIo {
    async fn request_profile(&self, url: &str) -> Result<Value, String>;
    async fn request_musicu(&self, payload: &Value) -> Result<Value, String>;
}

/// `new URL(QQ_PROFILE_URI)` + 13 个 `searchParams.set`。
///
/// 参数顺序是 URL 的一部分（回放逐字节比），别按字母序重排。
pub fn profile_url(uin: &str) -> String {
    format!(
        "{QQ_PROFILE_URI}?cid=205360838&userid={uin}&reqfrom=1&g_tk=5381&loginUin={uin}\
         &hostUin=0&format=json&inCharset=utf8&outCharset=utf-8&notice=0\
         &platform=yqq.json&needNewCode=0"
    )
}

/// `parseJSONText(text)`：剥掉 `callback(...)` 包裹再当 JSON 解。
///
/// 上游偶尔回 JSONP（`callback({...});`）。JS 的正则是
/// `/^callback\(([\s\S]*)\);?$/` —— 贪婪，所以只认「整串被包住」这一种。
pub fn parse_json_text(text: &str) -> Result<Value, String> {
    let raw = text.trim();
    let inner = match raw.strip_prefix("callback(") {
        Some(rest) => rest
            .strip_suffix(");")
            .or_else(|| rest.strip_suffix(')'))
            .unwrap_or(raw),
        None => raw,
    };
    serde_json::from_str(inner).map_err(|error| error.to_string())
}

/// `body.code === 1000 || body.result === 301`（严格相等）。
fn is_strictly_1000(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Number(number)) if number.as_f64() == Some(1000.0))
}

fn is_strictly_301(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Number(number)) if number.as_f64() == Some(301.0))
}

/// 资料回来后是否该退回 cookie 兜底（`profileUnavailable: true`）。
pub fn profile_unavailable(body: &Value) -> bool {
    match body {
        Value::Object(map) => {
            is_strictly_1000(map.get("code")) || is_strictly_301(map.get("result"))
        }
        _ => false,
    }
}

/// `fetchQQVipStatus` 里的三条探头。
///
/// `comm` 对象在三支里各是一份（JS 里是同一个引用，JSON 序列化后等价）。
pub fn vip_probes(uin: &str, music_key: &str) -> Vec<Value> {
    let comm = json!({
        "uin": uin,
        "format": "json",
        "ct": 24,
        "cv": 0,
        "authst": music_key,
    });
    vec![
        json!({
            "source": "qq-vip-query-v2-list",
            "responseKey": "req_1",
            "uin": uin,
            "body": {
                "comm": comm.clone(),
                "req_1": {
                    "module": "userInfo.VipQueryServer",
                    "method": "SRFVipQuery_V2",
                    "param": { "uin_list": [uin] },
                },
            },
        }),
        json!({
            "source": "qq-vip-query-v1-list",
            "responseKey": "req_1",
            "uin": uin,
            "body": {
                "comm": comm.clone(),
                "req_1": {
                    "module": "userInfo.VipQueryServer",
                    "method": "SRFVipQuery",
                    "param": { "uin_list": [uin] },
                },
            },
        }),
        json!({
            "source": "qq-vip-query-v2-single",
            "responseKey": "vip",
            "uin": uin,
            "body": {
                "comm": comm,
                "vip": {
                    "module": "userInfo.VipQueryServer",
                    "method": "SRFVipQuery_V2",
                    "param": { "uin": uin, "uin_list": [uin] },
                },
            },
        }),
    ]
}

/// 路由第一步：把请求体里的 cookie 归一化并判定。
pub struct CookieCheck {
    /// `normalizeQQCookieInput(raw)` 的结果（落盘写这份）。
    pub normalized: String,
    /// `!!(uin && playbackKey)` —— 能不能放歌。
    pub playback_ready: bool,
    /// `!!(uin && musicKey)` —— 账号验证完成但播放票据没生成。
    pub has_web_session: bool,
}

/// `const raw = body.cookie || body.data || body.text || ''` 之后再归一化。
///
/// `body.data` 若是对象，`String(obj)` 得 `[object Object]`，跟着解析不出键 ——
/// 与 JS 一样判无效，不做「聪明」处理。
pub fn check_cookie(body: &Value) -> CookieCheck {
    let pick = |key: &str| body.get(key).cloned().unwrap_or(Value::Null);
    let raw = [pick("cookie"), pick("data"), pick("text")]
        .into_iter()
        .find(js_truthy)
        .unwrap_or(Value::String(String::new()));
    let normalized = normalize_qq_cookie_input(&raw);
    let object = parse_cookie_string(&Value::String(normalized.clone()));
    let uin = qq_cookie_uin(&object);
    let playback_key = qq_cookie_playback_key(&object);
    let music_key = qq_cookie_music_key(&object);
    let playback_ready = !uin.trim().is_empty() && !playback_key.trim().is_empty();
    let has_web_session = !uin.trim().is_empty() && !music_key.trim().is_empty();
    CookieCheck {
        normalized,
        playback_ready,
        has_web_session,
    }
}

/// 拒绝应答：400 + 与 JS 逐字段一致的错误体。
pub fn rejection_body(check: &CookieCheck) -> Value {
    let (error, message) = if check.has_web_session {
        (
            "QQ_PLAYBACK_AUTH_INCOMPLETE",
            "QQ 账号验证已完成，但 QQ 音乐播放授权尚未生成，请重新打开官方登录窗口完成授权",
        )
    } else {
        (
            "INVALID_QQ_COOKIE",
            "QQ cookie 缺少 uin 或有效 QQ 音乐播放票据",
        )
    };
    json!({
        "provider": "qq",
        "loggedIn": false,
        "partial": check.has_web_session,
        "error": error,
        "message": message,
    })
}

/// 一趟 VIP 探测。全失败 → `Value::Null`（JS 的 `fetchQQVipStatus` 返回 null）。
///
/// 刻意没接 JS 的两层缓存（`qqVipInfoCache` 的 2 分钟 TTL 与
/// `preserveQQVipStalePositive` 的陈旧正例宽限）：缓存只影响「打几趟」，
/// 不影响任何字段 —— 第一版先不搬，记在 `docs/STATUS.md`。
async fn fetch_vip_probe<I: QqLoginIo>(io: &I, uin: &str, music_key: &str, now_ms: i64) -> Value {
    let probes = vip_probes(uin, music_key);
    let request_probe = |probe: &Value| {
        let payload = probe.get("body").cloned().unwrap_or(Value::Null);
        async move { io.request_musicu(&payload).await }
    };
    let status: QqVipStatus =
        resolve_qq_vip_from_probes(&probes, Some(&request_probe), now_ms).await;
    if status.resolved() {
        status.to_value()
    } else {
        Value::Null
    }
}

/// `getQQLoginInfo({ forceVip, forceCookie })` 的编排。
///
/// 返回的就是路由要的应答体（成功分支），调用方再补 `saved: true`。
pub async fn login_info<I: QqLoginIo>(io: &I, cookie_text: &str, now_ms: i64) -> Value {
    let cookie_object = parse_cookie_string(&Value::String(cookie_text.to_string()));
    let uin = qq_cookie_uin(&cookie_object);
    let music_key = qq_cookie_music_key(&cookie_object);
    // 没有 uin / musicKey 时**一次都不出网**（JS 的早退在同位置）。
    if uin.trim().is_empty() || music_key.trim().is_empty() {
        return unauthenticated(cookie_text);
    }

    // 资料与 VIP 并发；VIP 失败不拖累资料。
    //
    // 用 `futures_util::future::join` 而不是 `tokio::join!`：core 的 tokio 只开了
    // `sync` feature（宏在 dev-dependencies 里，库代码用不了）。
    let (profile, vip) = futures_util::future::join(
        io.request_profile(&profile_url(&uin)),
        fetch_vip_probe(io, &uin, &music_key, now_ms),
    )
    .await;
    compose(profile, &vip, &cookie_object, cookie_text, now_ms)
}

fn unauthenticated(cookie_text: &str) -> Value {
    json!({
        "provider": "qq",
        "loggedIn": false,
        "hasCookie": !cookie_text.is_empty(),
    })
}

/// 「资料已拿到 / VIP 已拿到」之后的同步编排。
///
/// 单独抽出来是为了让回放能绕过网络：录制 fixture 把 `requestText` 与
/// `fetchQQVipStatus` 都换成了桩，于是这里只需要 `Result<profile>` 与 `vip` 两个值。
pub fn compose(
    profile: Result<Value, String>,
    vip: &Value,
    cookie_object: &Value,
    cookie_text: &str,
    now_ms: i64,
) -> Value {
    let uin = qq_cookie_uin(cookie_object);
    let music_key = qq_cookie_music_key(cookie_object);
    if uin.trim().is_empty() || music_key.trim().is_empty() {
        return unauthenticated(cookie_text);
    }
    let has_cookie = !cookie_text.is_empty();
    let fallback = normalize_qq_profile(&Value::Null, cookie_object, has_cookie, now_ms);

    let source = if js_truthy(vip) {
        vip.get("vipSource")
            .filter(|item| js_truthy(item))
            .map(js_string)
            .unwrap_or_default()
    } else {
        String::new()
    };

    match profile {
        Ok(body) if profile_unavailable(&body) => {
            let mut info = as_object(&fallback);
            info.insert("profileUnavailable".to_string(), Value::Bool(true));
            merge_qq_vip_status(&Value::Object(info), vip, &source, now_ms as f64)
        }
        Ok(body) => {
            let info = normalize_qq_profile(&body, cookie_object, has_cookie, now_ms);
            merge_qq_vip_status(&info, vip, &source, now_ms as f64)
        }
        Err(_) => {
            // JS：`catch` 里 warn 一句，然后仍然用 cookie 兜底 + 已经拿到的 VIP。
            let mut info = as_object(&fallback);
            info.insert("profileUnavailable".to_string(), Value::Bool(true));
            merge_qq_vip_status(&Value::Object(info), vip, &source, now_ms as f64)
        }
    }
}

/// `{ ...fallback, profileUnavailable: true }` —— JS 是对象展开，非对象会被摊成空对象。
fn as_object(value: &Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    }
}
