//! `/api/kugou/login/cookie` 与 `/api/kugou/login/status`：酷狗 cookie 的落盘前
//! 校验与资料编排（`server/kugou-api.js` 的 `getKugouLoginInfo`）。
//!
//! 三段上游：
//!
//! 1. `POST /v7/get_all_list`（H5 网关，`x-router: cloudlist.service.kugou.com`）——
//!    昵称 / 头像：只从「我的歌单」里的建单人字段里抠（酷狗没有独立的资料接口）；
//! 2. `GET https://vip.kugou.com/recharge/roleinfo` —— 网页会员页的 roleinfo，
//!    2.5s 超时，问不出来就返回"未知"占位而不是失败；
//! 3. 六条 VIP 网关探头 —— 只在 roleinfo 问不出来、且 cookie 能放歌时才打：
//!    第一条 `Promise.race` 1.5s 抢跑，其余五条并发，5s 内没结论就当作未知。
//!
//! 容易抄错的地方（都在录制里被抓过）：
//!
//! 1. **`Promise.all` 的两支各自吞错**：资料失败退 `{}`，VIP 失败退 `null`；
//!    「没资料」不是错误 —— 昵称会退到 `auth.nickname`、再退到 `酷狗 <userid>`。
//! 2. **`nickname` / `avatar` 已经有时就不打歌单那趟**（`(!auth.nickname || !auth.avatar)`）。
//! 3. **roleinfo 的"未知"是占位对象，不是 null**：它带
//!    `__kugouMembershipUnknown / __kugouMembershipOrigin`，后面整条链路靠这两个键
//!    判定「这次没问出来」（见 `normalize_vip_payload_v2`）。
//! 4. **`userids` 用字符串**（`auth.userid`），而 `buildKugouH5Params` 的 `userid`
//!    走 `Number()` —— 同一个身份在两个通道里类型不同。
//! 5. **`/mobile/vipinfo` 的参数是 `plat=0`**，不是 `busi_type=concept`，别按前面五条套。
//! 6. **`stabilizeKugouVipProbe` 需要跨请求的历史**：同一身份刚验证过会员、下一次上游
//!    说"不知道"时，要把上一次的 payload 拿出来当 `stale_positive`。历史按进程共享，
//!    与 JS 的模块级 `kugouVerifiedVipHistory` 对齐（见 [`shared_history`]）。
//!
//! 刻意没搬：`kugouVipCache` / `kugouProfileCache` 两层 TTL 缓存（2 分钟 / 5 分钟）。
//! 它们只决定"打几趟"，不改变任何字段；回放里每条用例都是全新的模块实例，缓存不参与。

use std::sync::OnceLock;

use serde_json::{json, Map, Value};
use url::Url;

use crate::js::{js_number, js_string, js_truthy, num};
use crate::kugou_credentials::{
    build_request_cookie, extract_auth, parse_cookie_string, signature_android_params,
    signature_h5_params, KugouAuth,
};
use crate::kugou_mapping::{
    build_gateway_params, build_h5_params, extract_gateway_playlist_lists,
    normalize_web_role_info_payload, pick_profile_from_lists, unknown_web_membership_payload,
};
use crate::kugou_membership::{
    membership_rights, normalize_vip_payload_v2, stabilize_vip_probe, vip_cache_key,
    InMemoryVipHistory, VipHistoryEntry, VipHistoryStore, VIP_HISTORY_LIMIT,
};

/// 安卓网关（VIP 探头 + 大部分业务接口）。
pub const KUGOU_GATEWAY: &str = "https://gateway.kugou.com";
/// 网页会员页的 roleinfo。
pub const KUGOU_VIP_ROLEINFO_URL: &str = "https://vip.kugou.com/recharge/roleinfo";
/// 安卓网关的 UA（抓包值，改不得）。
pub const KUGOU_GATEWAY_UA: &str = "Android15-1070-11083-46-0-DiscoveryDRADProtocol-wifi";
/// H5 / 网页的 UA。
pub const KUGOU_H5_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                              (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
/// `KUGOU_HEADERS.Referer`。
pub const KUGOU_REFERER: &str = "https://www.kugou.com/";
/// VIP 探头 / roleinfo 的 Referer。
pub const KUGOU_VIP_REFERER: &str = "https://vip.kugou.com/";
/// 歌单那趟的超时（JS：`timeoutMs: 2500`）。
pub const KUGOU_PROFILE_TIMEOUT_MS: u64 = 2_500;
/// roleinfo 的超时（JS 也是 2500，但走 `Promise.race`）。
pub const KUGOU_ROLEINFO_TIMEOUT_MS: u64 = 2_500;

// ---------------------------------------------------------------- 出网原语

/// 一条已经拼好的请求：URL（含查询串）在前，其余照 JS 的 `requestJson(url, opts, body)`。
///
/// 做成「描述」而不是几个参数，是为了让回放能逐字段比 —— URL 里的参数**顺序**、
/// `signature` 的值、`Cookie` 头都是契约。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KugouRequest {
    pub url: String,
    pub method: String,
    /// 按 JS 里 `Object.assign` 的插入序（`Referer` → `User-Agent` → `Cookie` → …）。
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub timeout_ms: Option<u64>,
}

impl KugouRequest {
    /// 取头（键名不区分大小写，与 HTTP 语义一致）。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// 酷狗登录用到的唯一出网入口。
#[allow(async_fn_in_trait)]
pub trait KugouLoginIo {
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, String>;
}

/// 进程级「已验证会员」历史，等价于 JS 的模块级 `kugouVerifiedVipHistory`。
///
/// 只有 `stabilize_vip_probe` 会写它；跨请求共享才有意义（"上一次说他是会员"）。
///
/// 共享入口 [`login_info_shared`] / [`fetch_vip_info_shared`] 只在这个锁里做
/// 「读快照 / 提交差异」的短暂临界区，网络与探测都在锁外跑；仍保留
/// `tokio::sync::Mutex` 是为了兼容旧的调用形态（直接 `lock().await` 后把 guard
/// 交给 [`login_info`] / [`fetch_vip_info`]）。
pub fn shared_history() -> &'static tokio::sync::Mutex<InMemoryVipHistory> {
    static HISTORY: OnceLock<tokio::sync::Mutex<InMemoryVipHistory>> = OnceLock::new();
    HISTORY.get_or_init(|| tokio::sync::Mutex::new(InMemoryVipHistory::default()))
}

/// 一次探测用的历史工作副本：锁外照常走 `stabilize_vip_probe`，最后只回写差异。
///
/// 字段与 [`InMemoryVipHistory`] 同构（保插入序的 `Vec`），语义直接对照
/// `kugou_membership` 里的默认实现。
#[derive(Debug)]
struct SnapshottedHistory {
    items: Vec<(String, VipHistoryEntry)>,
}

impl VipHistoryStore for SnapshottedHistory {
    fn get(&self, key: &str) -> Option<VipHistoryEntry> {
        self.items
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, entry)| entry.clone())
    }

    fn set(&mut self, key: &str, entry: VipHistoryEntry) {
        if let Some(slot) = self.items.iter_mut().find(|(existing, _)| existing == key) {
            slot.1 = entry;
            return;
        }
        self.items.push((key.to_string(), entry));
    }

    fn delete(&mut self, key: &str) {
        self.items.retain(|(existing, _)| existing != key);
    }

    fn clear(&mut self) {
        self.items.clear();
    }

    fn len(&self) -> usize {
        self.items.len()
    }

    fn entries(&self) -> Vec<(String, VipHistoryEntry)> {
        self.items.clone()
    }
}

/// 在全局历史锁里取一份快照（只做内存拷贝，立即释放锁）。
async fn snapshot_history() -> Vec<(String, VipHistoryEntry)> {
    shared_history().lock().await.entries()
}

/// 把锁外探测产生的工作副本按差异回写到全局历史。
///
/// - 只回写被删 / 被改 / 新增的键，不覆盖并发请求对**其他身份**的改动；
/// - 更新已有键保持其原插入位置，新键按发生顺序追加（对齐 `Map.set` 语义）；
/// - 最后按 `stabilize_vip_probe` 的同一规则（`at` 最老优先、相等时先插入优先）
///   把全局历史上限压回 `VIP_HISTORY_LIMIT`。
async fn commit_history(
    before: &[(String, VipHistoryEntry)],
    after: Vec<(String, VipHistoryEntry)>,
) {
    let mut guard = shared_history().lock().await;
    for (key, _) in before {
        if !after.iter().any(|(existing, _)| existing == key) {
            guard.delete(key);
        }
    }
    for (key, entry) in after {
        let unchanged = before
            .iter()
            .any(|(existing, previous)| existing == &key && previous == &entry);
        if !unchanged {
            guard.set(&key, entry);
        }
    }
    while guard.len() > VIP_HISTORY_LIMIT {
        let mut ranked = guard.entries();
        ranked.sort_by(|left, right| {
            left.1
                .at
                .partial_cmp(&right.1.at)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let Some((oldest, _)) = ranked.first() else {
            break;
        };
        let oldest = oldest.clone();
        guard.delete(&oldest);
    }
}

// ---------------------------------------------------------------- 请求拼装

/// `new URL(path, base)`：Rust 的 `join` 对绝对路径的行为与 WHATWG 一致。
fn endpoint(base: &str, path: &str) -> String {
    let base = if base.ends_with('/') {
        base.to_string()
    } else {
        format!("{base}/")
    };
    match Url::parse(&base).and_then(|url| url.join(path)) {
        Ok(url) => url.to_string(),
        Err(_) => format!("{base}{path}"),
    }
}

/// `Object.keys(params).forEach(key => u.searchParams.set(key, String(params[key])))`。
fn with_params(url: &str, params: &Value) -> String {
    let Ok(mut parsed) = Url::parse(url) else {
        return url.to_string();
    };
    if let Value::Object(map) = params {
        {
            let mut pairs = parsed.query_pairs_mut();
            for (key, value) in map {
                pairs.append_pair(key, &js_string(value));
            }
        }
    }
    parsed.to_string()
}

fn base_headers(cookie: &str, user_agent: &str) -> Vec<(String, String)> {
    vec![
        ("Referer".to_string(), KUGOU_REFERER.to_string()),
        ("User-Agent".to_string(), user_agent.to_string()),
        (
            "Cookie".to_string(),
            build_request_cookie(&Value::String(cookie.to_string())),
        ),
    ]
}

/// `kugouH5GatewayRequest(path, opts)` 那组选项。
///
/// 单独拎出来只是为了让 [`h5_request`] 的参数别超过 clippy 的七个（`opts` 本就是
/// JS 里的一个对象，这样反而更贴原文）。
pub struct H5Options<'a> {
    pub path: &'a str,
    pub router: Option<&'a str>,
    pub params: Value,
    pub body: Option<Value>,
    pub timeout_ms: Option<u64>,
}

/// `kugouH5GatewayRequest(path, opts)`。
///
/// `playback_ready` 是硬闸：不能放歌的 cookie 连请求都不发（JS 直接 throw）。
/// `body` 为 `Some` 时方法默认 `POST`、带 `Content-Type: application/json`。
pub fn h5_request(
    auth: &KugouAuth,
    cookie: &str,
    now_ms: f64,
    options: &H5Options<'_>,
) -> Result<KugouRequest, String> {
    if !auth.playback_ready {
        return Err("KUGOU_AUTH_REQUIRED".to_string());
    }
    let body_text = options
        .body
        .as_ref()
        .map(|value| serde_json::to_string(value).unwrap_or_else(|_| "null".to_string()));
    let mut params = build_h5_params(Some(auth), &options.params, now_ms, 0.0);
    // `params.signature = signatureH5Params(params, bodyObj)` —— 签名是最后一个查询参数。
    let signature = signature_h5_params(&params, options.body.as_ref());
    if let Value::Object(map) = &mut params {
        map.insert("signature".to_string(), Value::String(signature));
    }
    let url = with_params(&endpoint(KUGOU_GATEWAY, options.path), &params);

    let mut headers = base_headers(cookie, KUGOU_H5_UA);
    if let Some(router) = options.router {
        headers.push(("x-router".to_string(), router.to_string()));
    }
    if body_text.is_some() {
        headers.push(("Content-Type".to_string(), "application/json".to_string()));
    }
    Ok(KugouRequest {
        url,
        method: if body_text.is_some() { "POST" } else { "GET" }.to_string(),
        headers,
        body: body_text,
        timeout_ms: options.timeout_ms,
    })
}

/// `kugouGatewayRequest(path, opts)`：安卓契约（`signatureAndroidParams` 与网关头）。
pub fn gateway_request(
    auth: &KugouAuth,
    cookie: &str,
    path: &str,
    base_url: Option<&str>,
    extra_params: &Value,
    now_ms: f64,
) -> Result<KugouRequest, String> {
    if !auth.playback_ready {
        return Err("KUGOU_AUTH_REQUIRED".to_string());
    }
    let mut params = build_gateway_params(Some(auth), extra_params, now_ms, 0.0);
    // JS：`signatureAndroidParams(params, body)`，这里没有请求体 → `data || ''`。
    let signature = signature_android_params(&params, None);
    if let Value::Object(map) = &mut params {
        map.insert("signature".to_string(), Value::String(signature));
    }
    let base = base_url.unwrap_or(KUGOU_GATEWAY);
    let url = with_params(&endpoint(base, path), &params);
    let clienttime = params.get("clienttime").map(js_string).unwrap_or_default();

    let headers = vec![
        ("Referer".to_string(), KUGOU_VIP_REFERER.to_string()),
        ("User-Agent".to_string(), KUGOU_GATEWAY_UA.to_string()),
        (
            "dfid".to_string(),
            if auth.dfid.is_empty() {
                "-".to_string()
            } else {
                auth.dfid.clone()
            },
        ),
        ("mid".to_string(), auth.mid.clone()),
        ("clienttime".to_string(), clienttime),
        ("kg-rc".to_string(), "1".to_string()),
        ("kg-thash".to_string(), "5d816a0".to_string()),
        ("kg-rec".to_string(), "1".to_string()),
        (
            "kg-rf".to_string(),
            "B9EDA08A64250DEFFBCADDEE00F8F25F".to_string(),
        ),
        (
            "Cookie".to_string(),
            build_request_cookie(&Value::String(cookie.to_string())),
        ),
    ];
    Ok(KugouRequest {
        url,
        method: "GET".to_string(),
        headers,
        body: None,
        timeout_ms: None,
    })
}

/// `fetchKugouWebVipInfo` 打的那一趟：`roleinfo?n=<毫秒>`。
pub fn web_roleinfo_request(cookie: &str, now_ms: f64) -> KugouRequest {
    let url = format!("{KUGOU_VIP_ROLEINFO_URL}?n={}", js_string(&num(now_ms)));
    KugouRequest {
        url,
        method: "GET".to_string(),
        headers: vec![
            (
                "Accept".to_string(),
                "application/json, text/javascript, */*; q=0.01".to_string(),
            ),
            ("Referer".to_string(), KUGOU_VIP_REFERER.to_string()),
            ("User-Agent".to_string(), KUGOU_H5_UA.to_string()),
            ("X-Requested-With".to_string(), "XMLHttpRequest".to_string()),
            (
                "Cookie".to_string(),
                build_request_cookie(&Value::String(cookie.to_string())),
            ),
        ],
        body: None,
        timeout_ms: Some(KUGOU_ROLEINFO_TIMEOUT_MS),
    }
}

// ---------------------------------------------------------------- 六条 VIP 探头

/// 一条 VIP 探头的形状。
///
/// 参数分两类：前五条是 `busi_type=concept`（其中两条还带 `userids`），
/// `/mobile/vipinfo` 是 `plat=0`；最后一条和第一条同路径但换域名。
pub struct VipAttempt {
    pub path: &'static str,
    pub base_url: Option<&'static str>,
    pub userids: bool,
    pub plat: Option<f64>,
}

/// 顺序即契约（第一条是抢跑的那条）。
pub const VIP_ATTEMPTS: [VipAttempt; 6] = [
    VipAttempt {
        path: "/v1/get_union_vip",
        base_url: None,
        userids: false,
        plat: None,
    },
    VipAttempt {
        path: "/v1/vipuser_sub",
        base_url: None,
        userids: false,
        plat: None,
    },
    VipAttempt {
        path: "/kugouvip/v2/batch_union_vipinfo",
        base_url: None,
        userids: true,
        plat: None,
    },
    VipAttempt {
        path: "/kugouvip/v1/batch_union_vipinfo",
        base_url: None,
        userids: true,
        plat: None,
    },
    VipAttempt {
        path: "/mobile/vipinfo",
        base_url: None,
        userids: false,
        plat: Some(0.0),
    },
    VipAttempt {
        path: "/v1/get_union_vip",
        base_url: Some("https://kugouvip.kugou.com"),
        userids: false,
        plat: None,
    },
];

fn vip_attempt_params(attempt: &VipAttempt, auth: &KugouAuth) -> Value {
    let mut params = Map::new();
    if let Some(plat) = attempt.plat {
        params.insert("plat".to_string(), num(plat));
    } else {
        params.insert("busi_type".to_string(), Value::String("concept".into()));
        if attempt.userids {
            params.insert("userids".to_string(), Value::String(auth.userid.clone()));
        }
    }
    Value::Object(params)
}

/// 第 `index` 条探头拼成的请求。`playback_ready` 不满足时返回 `Err`。
pub fn vip_attempt_request(
    index: usize,
    auth: &KugouAuth,
    cookie: &str,
    now_ms: f64,
) -> Result<KugouRequest, String> {
    let attempt = &VIP_ATTEMPTS[index];
    let params = vip_attempt_params(attempt, auth);
    gateway_request(
        auth,
        cookie,
        attempt.path,
        attempt.base_url,
        &params,
        now_ms,
    )
}

// ---------------------------------------------------------------- 三段上游

/// `fetchKugouProfileFromPlaylists`：从「我的歌单」里抠昵称头像。
///
/// 不能放歌的 cookie 直接回 `{}`（连请求都不发）。
pub async fn fetch_profile<I: KugouLoginIo>(
    io: &I,
    cookie: &str,
    auth: &KugouAuth,
    now_ms: f64,
) -> Result<Value, String> {
    if !auth.playback_ready {
        return Ok(Value::Object(Map::new()));
    }
    let body = json!({
        "userid": if auth.userid.is_empty() { num(0.0) } else { num(js_number(&Value::String(auth.userid.clone()))) },
        "token": auth.token,
        "total_ver": num(979.0),
        "type": num(2.0),
        "page": num(1.0),
        "pagesize": num(20.0),
    });
    let request = h5_request(
        auth,
        cookie,
        now_ms,
        &H5Options {
            path: "/v7/get_all_list",
            router: Some("cloudlist.service.kugou.com"),
            params: json!({ "plat": num(1.0) }),
            body: Some(body),
            timeout_ms: Some(KUGOU_PROFILE_TIMEOUT_MS),
        },
    )?;
    let payload = io.request_json(&request).await?;
    let data = payload.get("data").cloned().unwrap_or(json!({}));
    let lists = extract_gateway_playlist_lists(&data);
    Ok(pick_profile_from_lists(&lists, auth))
}

/// `fetchKugouWebVipInfo`：问 roleinfo，问不出来就回"未知"占位（**不报错**）。
pub async fn fetch_web_vip_info<I: KugouLoginIo>(
    io: &I,
    cookie: &str,
    auth: &KugouAuth,
    now_ms: f64,
) -> Value {
    if !auth.logged_in || cookie.is_empty() {
        return unknown_web_membership_payload();
    }
    let request = web_roleinfo_request(cookie, now_ms);
    // JS：`requestJson(...).catch(() => null)`，然后 `normalize` 把 null 变成未知占位。
    let payload = io.request_json(&request).await.unwrap_or(Value::Null);
    normalize_web_role_info_payload(&payload, Some(auth))
}

/// `fetchKugouVipInfo`：网页 roleinfo 优先，问不出来才打六条网关探头。
///
/// 返回 `Null` 的两种情形与 JS 一致：没登录、或调用方 `.catch(() => null)`。
pub async fn fetch_vip_info<I: KugouLoginIo>(
    io: &I,
    cookie: &str,
    auth: &KugouAuth,
    now_ms: f64,
    history: &mut impl VipHistoryStore,
) -> Value {
    if !auth.logged_in {
        return Value::Null;
    }
    let cache_key = vip_cache_key(auth);
    let fallback = json!({ "userid": auth.userid });
    let web_role_info = fetch_web_vip_info(io, cookie, auth, now_ms).await;
    let web_membership = normalize_vip_payload_v2(&web_role_info, &fallback, now_ms);
    let web_known = web_membership.get("membershipKnown") == Some(&Value::Bool(true));
    if web_known {
        return stabilize_vip_probe(history, &cache_key, &web_role_info, Some(auth), now_ms);
    }
    if !auth.playback_ready {
        return stabilize_vip_probe(history, &cache_key, &web_role_info, Some(auth), now_ms);
    }

    // 第一条抢跑；不是会员就并发问其余五条，按顺序取第一个会员。
    let primary = match vip_attempt_request(0, auth, cookie, now_ms) {
        Ok(request) => io.request_json(&request).await.ok(),
        Err(_) => None,
    };
    let primary_value = primary.clone().unwrap_or(Value::Null);
    let primary_membership = normalize_vip_payload_v2(&primary_value, &fallback, now_ms);
    if primary_membership.get("isVip") == Some(&Value::Bool(true)) {
        return stabilize_vip_probe(history, &cache_key, &primary_value, Some(auth), now_ms);
    }

    let mut requests = Vec::new();
    for index in 1..VIP_ATTEMPTS.len() {
        if let Ok(request) = vip_attempt_request(index, auth, cookie, now_ms) {
            requests.push(request);
        }
    }
    let results =
        futures_util::future::join_all(requests.iter().map(|request| io.request_json(request)))
            .await;

    let primary_known = primary_membership.get("membershipKnown") == Some(&Value::Bool(true));
    let mut known_non_member: Option<Value> = if primary_known {
        Some(primary_value.clone())
    } else {
        None
    };
    let mut all_completed_known_ordinary = primary_known;
    let mut chosen: Option<Value> = None;
    for result in results {
        match result {
            Ok(data) => {
                let parsed = normalize_vip_payload_v2(&data, &fallback, now_ms);
                if parsed.get("membershipKnown") == Some(&Value::Bool(true)) {
                    if parsed.get("isVip") == Some(&Value::Bool(true)) {
                        chosen = Some(data);
                        break;
                    }
                    if known_non_member.is_none() {
                        known_non_member = Some(data);
                    }
                } else {
                    all_completed_known_ordinary = false;
                }
            }
            Err(_) => all_completed_known_ordinary = false,
        }
    }

    // JS：`finish(value || { __kugouMembershipUnknown: true })`。
    let resolved = match chosen {
        Some(value) => value,
        None if all_completed_known_ordinary => known_non_member.unwrap_or(Value::Null),
        None => Value::Null,
    };
    let resolved = if js_truthy(&resolved) {
        resolved
    } else {
        json!({ "__kugouMembershipUnknown": true })
    };
    stabilize_vip_probe(history, &cache_key, &resolved, Some(auth), now_ms)
}

/// [`fetch_vip_info`] 的进程共享历史入口：锁外探测，结束后只回写历史差异。
///
/// 旧调用方可以继续持 `shared_history().lock().await` 把 guard 传进来；新调用方
/// 用这个入口可避免整个网络探测（最多 6 条网关探头，各 2.5s 超时）串行在全局锁上。
pub async fn fetch_vip_info_shared<I: KugouLoginIo>(
    io: &I,
    cookie: &str,
    auth: &KugouAuth,
    now_ms: f64,
) -> Value {
    let before = snapshot_history().await;
    let mut history = SnapshottedHistory {
        items: before.clone(),
    };
    let value = fetch_vip_info(io, cookie, auth, now_ms, &mut history).await;
    commit_history(&before, history.items).await;
    value
}

// ---------------------------------------------------------------- 合流

/// `Number(x) || 0`：`NaN`、`0`、非数字统统变 `0`。
fn number_or_zero(value: Option<&Value>) -> Value {
    match value {
        Some(item) => {
            let parsed = js_number(item);
            if parsed.is_finite() && parsed != 0.0 {
                num(parsed)
            } else {
                num(0.0)
            }
        }
        None => num(0.0),
    }
}

fn truthy_field(value: &Value, key: &str) -> bool {
    value.get(key).map(js_truthy).unwrap_or(false)
}

fn text_field(value: &Value, key: &str) -> String {
    value.get(key).map(js_string).unwrap_or_default()
}

/// `getKugouLoginInfo(cookie)`：把三段上游合流成路由要的那个对象。
///
/// 字段顺序与 JS 字面量一致 —— 回放按序列化文本逐字节比，所以顺序也是契约。
pub async fn login_info<I: KugouLoginIo>(
    io: &I,
    cookie: &str,
    now_ms: f64,
    history: &mut impl VipHistoryStore,
) -> Value {
    let auth = extract_auth(&Value::String(cookie.to_string()));
    // 昵称头像都在 cookie 里就别打歌单那趟。
    let needs_profile = auth.nickname.is_empty() || auth.avatar.is_empty();

    let profile_future = async {
        if !needs_profile {
            return Ok(Value::Object(Map::new()));
        }
        fetch_profile(io, cookie, &auth, now_ms).await
    };
    let vip_future = fetch_vip_info(io, cookie, &auth, now_ms, history);
    let (profile, vip_probe) = futures_util::future::join(profile_future, vip_future).await;
    // `.catch(() => ({}))`
    let profile = match profile {
        Ok(value) => value,
        Err(_) => Value::Object(Map::new()),
    };

    let vip = normalize_vip_payload_v2(&vip_probe, &auth.to_value(), now_ms);

    let profile_nickname = profile.get("nickname").cloned().unwrap_or(Value::Null);
    let nickname = if !auth.nickname.is_empty() {
        auth.nickname.clone()
    } else if js_truthy(&profile_nickname) {
        js_string(&profile_nickname)
    } else if auth.logged_in {
        format!(
            "酷狗 {}",
            if auth.userid.is_empty() {
                "用户"
            } else {
                auth.userid.as_str()
            }
        )
    } else {
        "酷狗音乐".to_string()
    };

    let profile_avatar = profile.get("avatar").cloned().unwrap_or(Value::Null);
    let avatar = if !auth.avatar.is_empty() {
        auth.avatar.clone()
    } else if js_truthy(&profile_avatar) {
        js_string(&profile_avatar)
    } else {
        String::new()
    };

    // `kugouMembershipRights(Object.assign({}, vip, { playbackReady: auth.playbackReady }))`
    let mut rights_input = vip.clone();
    if let Value::Object(map) = &mut rights_input {
        map.insert(
            "playbackReady".to_string(),
            Value::Bool(auth.playback_ready),
        );
    }
    let rights = membership_rights(&rights_input, now_ms);

    let vip_level = text_field(&vip, "vipLevel");
    let membership_known = truthy_field(&vip, "membershipKnown");
    let membership_tier = {
        let tier = text_field(&vip, "membershipTier");
        if tier.is_empty() {
            if vip_level.is_empty() {
                "none".to_string()
            } else {
                vip_level.clone()
            }
        } else {
            tier
        }
    };
    let vip_sync_state = {
        let state = text_field(&vip, "vipSyncState");
        if state.is_empty() {
            if membership_known {
                "checked".to_string()
            } else {
                "unknown".to_string()
            }
        } else {
            state
        }
    };
    let membership_source = {
        let source = text_field(&vip, "membershipSource");
        if source.is_empty() {
            "none".to_string()
        } else {
            source
        }
    };

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::String("kugou".into()));
    out.insert("loggedIn".to_string(), Value::Bool(auth.logged_in));
    out.insert(
        "playbackReady".to_string(),
        Value::Bool(auth.playback_ready),
    );
    out.insert(
        "playbackKeyReady".to_string(),
        Value::Bool(auth.playback_ready),
    );
    out.insert("userId".to_string(), Value::String(auth.userid.clone()));
    out.insert("nickname".to_string(), Value::String(nickname));
    out.insert("avatar".to_string(), Value::String(avatar));
    out.insert("vipType".to_string(), number_or_zero(vip.get("vipType")));
    out.insert("svipType".to_string(), number_or_zero(vip.get("svipType")));
    out.insert("vipLevel".to_string(), Value::String(vip_level));
    out.insert(
        "isVip".to_string(),
        Value::Bool(truthy_field(&vip, "isVip")),
    );
    out.insert(
        "isSvip".to_string(),
        Value::Bool(truthy_field(&vip, "isSvip")),
    );
    out.insert(
        "hasMusicPackage".to_string(),
        Value::Bool(truthy_field(&vip, "hasMusicPackage")),
    );
    out.insert(
        "musicPackageType".to_string(),
        number_or_zero(vip.get("musicPackageType")),
    );
    out.insert(
        "musicPackageExpiresAt".to_string(),
        number_or_zero(vip.get("musicPackageExpiresAt")),
    );
    out.insert("membershipTier".to_string(), Value::String(membership_tier));
    out.insert(
        "vipLabel".to_string(),
        Value::String(
            match text_field(&vip, "vipLevel").as_str() {
                "svip" => "SVIP",
                "vip" => "VIP",
                _ => "无VIP",
            }
            .to_string(),
        ),
    );
    out.insert("membershipKnown".to_string(), Value::Bool(membership_known));
    out.insert(
        "membershipVerified".to_string(),
        Value::Bool(truthy_field(&vip, "membershipVerified")),
    );
    out.insert(
        "membershipStale".to_string(),
        Value::Bool(truthy_field(&vip, "membershipStale")),
    );
    out.insert("vipSyncState".to_string(), Value::String(vip_sync_state));
    out.insert(
        "membershipSource".to_string(),
        Value::String(membership_source),
    );
    out.insert("membershipRights".to_string(), rights);
    out.insert(
        "expiresAt".to_string(),
        number_or_zero(vip.get("expiresAt")),
    );
    out.insert("hasCookie".to_string(), Value::Bool(!cookie.is_empty()));
    out.insert("hasToken".to_string(), Value::Bool(!auth.token.is_empty()));
    Value::Object(out)
}

/// [`login_info`] 的进程共享历史入口：锁外探测，结束后只回写历史差异。
pub async fn login_info_shared<I: KugouLoginIo>(io: &I, cookie: &str, now_ms: f64) -> Value {
    let before = snapshot_history().await;
    let mut history = SnapshottedHistory {
        items: before.clone(),
    };
    let value = login_info(io, cookie, now_ms, &mut history).await;
    commit_history(&before, history.items).await;
    value
}

// ---------------------------------------------------------------- 路由前置校验

/// `POST /api/kugou/login/cookie` 归一化 + 校验的结论。
#[derive(Debug, Clone, PartialEq)]
pub struct KugouCookieCheck {
    pub normalized: String,
    pub logged_in: bool,
    pub playback_ready: bool,
    /// `parseCookieString(normalized).kg_mid` 是否有值 —— 唯一一个"能过闸但不算登录"的例外。
    pub has_mid: bool,
}

impl KugouCookieCheck {
    /// 路由的放行条件：`auth.loggedIn || parseCookieString(normalized).kg_mid`。
    pub fn accepted(&self) -> bool {
        self.logged_in || self.has_mid
    }
}

/// `const raw = body.cookie || body.data || body.text || ''` → 归一化 → 认人。
pub fn check_cookie(body: &Value) -> KugouCookieCheck {
    let raw = ["cookie", "data", "text"]
        .iter()
        .find_map(|key| body.get(*key).filter(|value| js_truthy(value)))
        .map(js_string)
        .unwrap_or_default();
    let normalized = crate::kugou_credentials::normalize_cookie_input(&Value::String(raw));
    let auth = extract_auth(&Value::String(normalized.clone()));
    let parsed = parse_cookie_string(&Value::String(normalized.clone()));
    let has_mid = parsed
        .get("kg_mid")
        .filter(|value| js_truthy(value))
        .is_some();
    KugouCookieCheck {
        normalized,
        logged_in: auth.logged_in,
        playback_ready: auth.playback_ready,
        has_mid,
    }
}

/// 400 的应答体（字段顺序与 JS 字面量一致）。
pub fn rejection_body() -> Value {
    json!({
        "provider": "kugou",
        "loggedIn": false,
        "error": "INVALID_KUGOU_COOKIE",
        "message": "酷狗 cookie 无效或缺少登录标识",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_767_225_600_000.0;
    const COOKIE: &str =
        "kg_mid=abcdef0123456789abcdef0123456789; kg_dfid=dfid123; userid=1234567; \
                          token=tok123; KuGoo=KugooID=1234567&NickName=%E6%B5%8B%E8%AF%95&t=tok123";

    fn auth() -> KugouAuth {
        extract_auth(&Value::String(COOKIE.to_string()))
    }

    #[test]
    fn h5_request_carries_the_contract_fields() {
        let auth = auth();
        assert!(auth.playback_ready, "样例 cookie 必须能放歌");
        let body = json!({ "userid": num(1_234_567.0), "token": "tok123" });
        let request = h5_request(
            &auth,
            COOKIE,
            NOW,
            &H5Options {
                path: "/v7/get_all_list",
                router: Some("cloudlist.service.kugou.com"),
                params: json!({ "plat": num(1.0) }),
                body: Some(body),
                timeout_ms: Some(KUGOU_PROFILE_TIMEOUT_MS),
            },
        )
        .expect("能放歌就该拼得出来");

        assert!(request.url.starts_with(
            "https://gateway.kugou.com/v7/get_all_list?srcappid=2919&clientver=20000&clienttime=1767225600000"
        ));
        assert!(
            request.url.contains("&plat=1&signature="),
            "extra 参数在签名之前"
        );
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.header("x-router"),
            Some("cloudlist.service.kugou.com")
        );
        assert_eq!(request.header("Content-Type"), Some("application/json"));
        assert!(request
            .header("Cookie")
            .expect("有 Cookie")
            .contains("kg_mid=abcdef0123456789abcdef0123456789"));
    }

    #[test]
    fn profile_request_is_refused_without_playback() {
        // 只有 kg_mid、没有 userid/token：能过闸但放不了歌。
        let cookie = "kg_mid=abcdef0123456789abcdef0123456789";
        let auth = extract_auth(&Value::String(cookie.to_string()));
        let error = h5_request(
            &auth,
            cookie,
            NOW,
            &H5Options {
                path: "/v7/get_all_list",
                router: None,
                params: json!({}),
                body: None,
                timeout_ms: None,
            },
        )
        .unwrap_err();
        assert_eq!(error, "KUGOU_AUTH_REQUIRED");
    }

    #[test]
    fn vip_attempts_keep_their_own_params() {
        let auth = auth();
        // 第 0 条：busi_type=concept，没有 userids。
        let first = vip_attempt_request(0, &auth, COOKIE, NOW).unwrap();
        assert!(first
            .url
            .starts_with("https://gateway.kugou.com/v1/get_union_vip?dfid=dfid123&mid=abcdef"));
        assert!(first.url.contains("&busi_type=concept&signature="));
        assert!(!first.url.contains("userids"));

        // 第 2 条：带 userids（字符串）。
        let third = vip_attempt_request(2, &auth, COOKIE, NOW).unwrap();
        assert!(third
            .url
            .contains("&busi_type=concept&userids=1234567&signature="));

        // 第 4 条：plat=0，不是 busi_type。
        let fifth = vip_attempt_request(4, &auth, COOKIE, NOW).unwrap();
        assert!(fifth.url.contains("&plat=0&signature="));
        assert!(!fifth.url.contains("busi_type"));

        // 第 5 条：换域名。
        let sixth = vip_attempt_request(5, &auth, COOKIE, NOW).unwrap();
        assert!(sixth
            .url
            .starts_with("https://kugouvip.kugou.com/v1/get_union_vip?"));
    }

    #[test]
    fn roleinfo_url_pins_the_millisecond() {
        let request = web_roleinfo_request(COOKIE, NOW);
        assert_eq!(
            request.url,
            "https://vip.kugou.com/recharge/roleinfo?n=1767225600000"
        );
        assert_eq!(request.header("X-Requested-With"), Some("XMLHttpRequest"));
    }

    #[test]
    fn check_cookie_accepts_mid_only_and_reports_partial() {
        let check = check_cookie(&json!({ "cookie": "kg_mid=abcdef0123456789abcdef0123456789" }));
        assert!(check.accepted(), "只有 kg_mid 也放行");
        assert!(!check.logged_in);
        assert!(!check.playback_ready);
        assert!(check.has_mid);

        let check = check_cookie(&json!({ "cookie": "theme=dark" }));
        assert!(!check.accepted(), "既没登录也没 mid → 400");

        let check = check_cookie(&json!({ "cookie": COOKIE }));
        assert!(check.playback_ready);
        assert!(check.logged_in);
    }

    #[test]
    fn rejection_body_matches_the_route() {
        assert_eq!(
            serde_json::to_string(&rejection_body()).unwrap(),
            r#"{"provider":"kugou","loggedIn":false,"error":"INVALID_KUGOU_COOKIE","message":"酷狗 cookie 无效或缺少登录标识"}"#
        );
    }

    fn history_entry(at: f64) -> VipHistoryEntry {
        VipHistoryEntry {
            payload: json!({ "at": at }),
            stale_until: at + 600_000.0,
            at,
        }
    }

    /// 这两条测试会读写进程级 `shared_history`，串行跑以免互相清场。
    static HISTORY_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn shared_history_commit_writes_only_the_diff() {
        let _serial = HISTORY_TEST_LOCK.lock().await;
        {
            let mut guard = shared_history().lock().await;
            guard.clear();
            guard.set("keep", history_entry(1.0));
            guard.set("update", history_entry(2.0));
            guard.set("remove", history_entry(3.0));
        }
        let before = snapshot_history().await;
        assert_eq!(before.len(), 3);
        let mut local = SnapshottedHistory {
            items: before.clone(),
        };
        local.delete("remove");
        local.set("update", history_entry(20.0));
        local.set("new", history_entry(30.0));
        commit_history(&before, local.items).await;

        let after = snapshot_history().await;
        let keys: Vec<&str> = after.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(
            keys,
            ["keep", "update", "new"],
            "更新保持原位置、新键追加、删除生效"
        );
        let at = |key: &str| {
            after
                .iter()
                .find(|(existing, _)| existing == key)
                .unwrap()
                .1
                .at
        };
        assert_eq!(at("keep"), 1.0);
        assert_eq!(at("update"), 20.0);
        assert_eq!(at("new"), 30.0);

        // 清场，避免污染同进程的其他测试。
        shared_history().lock().await.clear();
    }

    #[tokio::test]
    async fn shared_history_commit_trims_the_global_store_to_the_limit() {
        let _serial = HISTORY_TEST_LOCK.lock().await;
        {
            let mut guard = shared_history().lock().await;
            guard.clear();
            for index in 0..VIP_HISTORY_LIMIT {
                guard.set(&format!("k{index}"), history_entry(index as f64 + 1.0));
            }
        }
        let before = snapshot_history().await;
        assert_eq!(before.len(), VIP_HISTORY_LIMIT);
        let mut local = SnapshottedHistory {
            items: before.clone(),
        };
        local.set("k-new", history_entry(100.0));
        commit_history(&before, local.items).await;

        let after = snapshot_history().await;
        assert_eq!(after.len(), VIP_HISTORY_LIMIT, "提交后仍受全局上限约束");
        assert!(!after.iter().any(|(key, _)| key == "k0"), "at 最老的被淘汰");
        assert!(after.iter().any(|(key, _)| key == "k-new"));
        assert!(after.iter().any(|(key, _)| key == "k1"));

        shared_history().lock().await.clear();
    }
}
