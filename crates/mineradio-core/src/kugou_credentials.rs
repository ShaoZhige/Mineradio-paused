//! `server/kugou-api.js` 的凭据、签名与响应解析层。
//!
//! 这个单元在计划里标的是 **caution（签名/加密密集）**，2,276 行。实际拆下来，
//! 真正不能搬的只有两样：`http`/`https` 的请求（留在宿主）与模块级的 TTL 缓存
//! （有状态，跟宿主生命周期绑定）。其余的大头是纯函数，这一刀先把**跟"谁在请求"
//! 有关的那一半**搬过来：
//!
//! * cookie 的解析与规范化（`parseCookieString` / `normalizeKugouCookieInput` / `KuGoo` 复合串）
//! * 从 cookie 里认人（`extractKugouAuth` 与它依赖的会员信号扫描）
//! * 请求签名（Android 版与 H5 版两套 md5 契约、`signKey`、`kg_mid`、`kgcloud`）
//! * 上游返回的清洗（HTML 实体、`%uXXXX`、文件名、播放地址、受限分类、封面尺寸）
//!
//! **所有函数都不碰网络、不读时钟以外的外部状态**：需要"现在"的地方一律把时间当参数
//! 传进来，需要随机数的地方把随机数传进来。这样回放测试才能逐字节比对。

use md5::{Digest, Md5};
use serde_json::{Map, Value};

use crate::js::{
    is_js_whitespace, js_number, js_number_to_string, js_object_keys, js_string, js_stringify,
    js_trim, js_truthy,
};

// ---------------------------------------------------------------- 常量

/// 安卓端的签名盐。`signatureAndroidParams` 前后各拼一次。
pub const ANDROID_SALT: &str = "OIlwieks28dk2k092lksi2UIkp";
/// H5 端的签名盐。
pub const H5_SALT: &str = "NVPh5oo715z5DIWAeQlhMDsWXXQV4hwt";
/// `signKey` 里夹在 hash 与 appid 之间的那个盐。
pub const SIGN_KEY_SALT: &str = "57ae12eb6890223e355ccfcb74edf70d";

pub const APPID: u64 = 1005;
pub const WEB_APPID: u64 = 1014;
pub const CLIENTVER: u64 = 20489;
pub const H5_SRC_APPID: &str = "2919";
pub const H5_CLIENTVER: &str = "20000";

/// `normalizeKugouMembershipKey` 之后能被认成「会员信号」的键。
///
/// 三张表分开写不是为了复用，而是为了让 [`object_has_membership_signal`] 的
/// `allow_web` 分支保持和 JS 一样只多认第三组。
const VIP_SIGNAL_KEYS: &[&str] = &[
    "vip",
    "viptype",
    "isvip",
    "viplevel",
    "vipstatus",
    "membertype",
    "memberlevel",
    "musicviplevel",
    "mtype",
    "ptype",
    "vipytype",
    "unionviptype",
    "userviptype",
];

const SVIP_SIGNAL_KEYS: &[&str] = &[
    "svip",
    "sviptype",
    "issvip",
    "sviplevel",
    "svipstatus",
    "supervip",
    "superviplevel",
    "superviptype",
    "luxuryviptype",
    "vipluxurytype",
];

const VIP_EXPIRY_KEYS: &[&str] = &[
    "vipendtime",
    "vipexpiretime",
    "vipexpire",
    "musicvipendtime",
    "rawvipendtime",
    "musicendtime",
    "rawmusicendtime",
];

const WEB_MEMBERSHIP_SIGNAL_KEYS: &[&str] =
    &["role", "producttype", "usertype", "userytype", "ytype"];

// ---------------------------------------------------------------- md5 小工具

fn md5_hex(text: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

// ---------------------------------------------------------------- cookie 解析

/// `normalizeKugouCookieInput`。
///
/// 三种形状：字符串直接 trim；数组先滤掉假值再 `join('; ')`；对象按
/// [`js_object_keys`] 的顺序拼 `k=v`（整数键排最前，与插入序无关）。
/// 其它一律空串 —— 包括 `null` 与 `undefined`。
pub fn normalize_cookie_input(input: &Value) -> String {
    match input {
        Value::String(text) => js_trim(text).to_string(),
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter(|item| js_truthy(item))
                .map(js_string)
                .collect();
            js_trim(&parts.join("; ")).to_string()
        }
        Value::Object(_) => {
            let parts: Vec<String> = js_object_keys(input)
                .into_iter()
                .map(|key| {
                    let item = input.get(&key).cloned().unwrap_or(Value::Null);
                    format!("{key}={}", js_string(&item))
                })
                .collect();
            parts.join("; ")
        }
        _ => String::new(),
    }
}

/// 把 `a=1; b=2` 拆成对象。`idx <= 0` 的片段（没有 `=`，或 `=` 在开头）直接丢掉。
///
/// 重复键**保留第一次出现的位置**、取最后一次的值 —— 和 JS 给已有键重新赋值一样。
fn split_pairs(text: &str, separator: char) -> Value {
    let mut out = Map::new();
    for part in text.split(separator) {
        let Some(index) = part.find('=') else {
            continue;
        };
        if index == 0 {
            continue;
        }
        let key = js_trim(&part[..index]).to_string();
        let value = js_trim(&part[index + 1..]).to_string();
        if key.is_empty() {
            continue;
        }
        out.insert(key, Value::String(value));
    }
    Value::Object(out)
}

/// `parseCookieString`：**不做**输入规范化，直接 `String(cookie || '')` 再拆。
///
/// 🔴 这点容易看走眼：给一个对象进来，`String({a:1})` 是 `"[object Object]"`，
/// 拆不出任何键值，结果就是空对象。要"先规范化再拆"的那个是 [`cookie_object`]。
pub fn parse_cookie_string(cookie: &Value) -> Value {
    let text = if js_truthy(cookie) {
        js_string(cookie)
    } else {
        String::new()
    };
    split_pairs(&text, ';')
}

/// `kugouCookieObject`：规范化之后才拆。字符串 / 数组 / 对象三种输入都收。
pub fn cookie_object(cookie: &Value) -> Value {
    parse_cookie_string(&Value::String(normalize_cookie_input(cookie)))
}

/// JS 的 `decodeURIComponent`：解不出来就返回 `None`（对应那边抛 `URIError`）。
///
/// 合法 UTF-8 才认。`%zz`、`%E0%A4` 这种半截序列一律 `None`，调用方按"保留原文"处理。
pub fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hi = bytes.get(index + 1).and_then(|byte| hex_value(*byte))?;
            let lo = bytes.get(index + 2).and_then(|byte| hex_value(*byte))?;
            out.push(hi * 16 + lo);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `parseKuGooCompound`：`KuGoo=xxx%3Dyyy&zzz` 这种复合串。
///
/// 先整体 `decodeURIComponent`（失败就保留原串），再按 `&` 拆成键值。
pub fn parse_kugoo_compound(raw: &Value) -> Value {
    if !js_truthy(raw) {
        return Value::Object(Map::new());
    }
    let text = js_trim(&js_string(raw)).to_string();
    if text.is_empty() {
        return Value::Object(Map::new());
    }
    let decoded = decode_uri_component(&text).unwrap_or(text);
    split_pairs(&decoded, '&')
}

// ---------------------------------------------------------------- 会员信号扫描

/// `normalizeKugouMembershipKey`：小写 + 只留 `[a-z0-9]`。
///
/// 所以 `is_vip` / `isVip` / `IsVIP` 都归一到 `isvip`，`vip-type` 归一到 `viptype`。
pub fn normalize_membership_key(value: &Value) -> String {
    if !js_truthy(value) {
        return String::new();
    }
    js_string(value)
        .to_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        .collect()
}

/// `kugouObjectHasMembershipSignal`：这个对象里有没有「会员相关」的字段。
///
/// 只扫**一层**，而且跳过值本身是对象的字段（那些是嵌套实体，交给 `collect` 递归）。
///
/// 🔴 JS 那边是 `[obj, kugoo].some(kugouObjectHasMembershipSignal)` —— `some` 会把
/// **下标**当第二个实参传进来，所以 `allowWebSignals` 实际拿到的是 `0` / `1`，
/// 永远不 `=== true`。也就是说这次调用里 web 信号（`role` / `producttype`…）**不参与**。
/// 这里用显式 `false` 复现，并把差异留给调用方决定。
pub fn object_has_membership_signal(value: &Value, allow_web: bool) -> bool {
    let Value::Object(map) = value else {
        return false;
    };
    map.iter().any(|(key, item)| {
        if item.is_object() || item.is_array() {
            return false;
        }
        let normalized = normalize_membership_key(&Value::String(key.clone()));
        VIP_SIGNAL_KEYS.contains(&normalized.as_str())
            || SVIP_SIGNAL_KEYS.contains(&normalized.as_str())
            || VIP_EXPIRY_KEYS.contains(&normalized.as_str())
            || (allow_web && WEB_MEMBERSHIP_SIGNAL_KEYS.contains(&normalized.as_str()))
    })
}

/// `kugouObjectUserId`：从对象里认 uid，只留数字。不是对象就给空串。
pub fn object_user_id(value: &Value) -> String {
    let Value::Object(_) = value else {
        return String::new();
    };
    let raw = ["userid", "user_id", "userId", "uid", "KugooID"]
        .iter()
        .find_map(|key| {
            let item = value.get(*key)?;
            if js_truthy(item) {
                Some(item.clone())
            } else {
                None
            }
        })
        .unwrap_or(Value::String(String::new()));
    js_string(&raw)
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect()
}

/// `firstPositiveKugouNumber`：按对象顺序、键顺序找第一个"正数"。
///
/// 「正」的定义比看上去宽：`Number(raw)` 有限且大于 0 就算；否则再看
/// `true` / `"true"` / `"yes"` / `"active"` … 这类词，命中给 `1`。
/// 注意 `Number(true) === 1` 会在第一步就返回，所以第二步只对**字符串**有意义。
pub fn first_positive_number(objects: &[Value], keys: &[&str]) -> f64 {
    for object in objects {
        // JS 里 `typeof [] === 'object'`，所以数组也要过一遍（键查不到就是 undefined）。
        if !object.is_object() && !object.is_array() {
            continue;
        }
        for key in keys {
            let Some(raw) = object.get(*key) else {
                continue;
            };
            let value = js_number(raw);
            if value.is_finite() && value > 0.0 {
                return value;
            }
            let text = if js_truthy(raw) {
                js_string(raw)
            } else {
                String::new()
            };
            if matches!(raw, Value::Bool(true))
                || matches!(
                    text.trim().to_lowercase().as_str(),
                    "true"
                        | "yes"
                        | "active"
                        | "valid"
                        | "enabled"
                        | "vip"
                        | "svip"
                        | "premium"
                        | "member"
                )
            {
                return 1.0;
            }
        }
    }
    0.0
}

// ---------------------------------------------------------------- 认人

/// `extractKugouAuth` 的结果。字段顺序与 JS 字面量一致，回放时按
/// [`js_stringify`] 比字节，所以顺序也算契约。
#[derive(Debug, Clone, PartialEq)]
pub struct KugouAuth {
    pub userid: String,
    pub token: String,
    pub mid: String,
    pub dfid: String,
    pub nickname: String,
    pub avatar: String,
    pub vip_type: f64,
    pub svip_type: f64,
    pub vip_level: String,
    pub is_vip: bool,
    pub is_svip: bool,
    pub membership_known: bool,
    pub logged_in: bool,
    pub playback_ready: bool,
}

impl KugouAuth {
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("userid".into(), Value::String(self.userid.clone()));
        out.insert("token".into(), Value::String(self.token.clone()));
        out.insert("mid".into(), Value::String(self.mid.clone()));
        out.insert("dfid".into(), Value::String(self.dfid.clone()));
        out.insert("nickname".into(), Value::String(self.nickname.clone()));
        out.insert("avatar".into(), Value::String(self.avatar.clone()));
        out.insert("vipType".into(), crate::js::num(self.vip_type));
        out.insert("svipType".into(), crate::js::num(self.svip_type));
        out.insert("vipLevel".into(), Value::String(self.vip_level.clone()));
        out.insert("isVip".into(), Value::Bool(self.is_vip));
        out.insert("isSvip".into(), Value::Bool(self.is_svip));
        out.insert("membershipKnown".into(), Value::Bool(self.membership_known));
        out.insert("loggedIn".into(), Value::Bool(self.logged_in));
        out.insert("playbackReady".into(), Value::Bool(self.playback_ready));
        Value::Object(out)
    }
}

/// 取第一个"有值"的键（JS 的 `a || b || c`）。
fn first_truthy<'a>(object: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| {
        let item = object.get(*key)?;
        if js_truthy(item) {
            Some(item)
        } else {
            None
        }
    })
}

fn as_text(value: Option<&Value>) -> String {
    match value {
        Some(item) => js_string(item),
        None => String::new(),
    }
}

/// `extractKugouAuth`：cookie → 身份。
///
/// `mid` 缺省时是 `md5('mineradio-kugou:' + (userid || token || KuGoo || 'guest'))` ——
/// 这是个**稳定**的兜底：同一个登录态每次算出来的都一样，缓存目录才不会漂。
pub fn extract_auth(cookie: &Value) -> KugouAuth {
    let object = cookie_object(cookie);
    let compound_raw = first_truthy(&object, &["KuGoo", "kugou", "Kugou"])
        .cloned()
        .unwrap_or(Value::String(String::new()));
    let kugoo = parse_kugoo_compound(&compound_raw);

    let userid_raw = first_truthy(&object, &["userid", "UserId", "KugooID", "kugouID"])
        .or_else(|| first_truthy(&kugoo, &["KugooID", "kugouID", "userid", "uid"]));
    let userid: String = as_text(userid_raw)
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect();

    let token_raw = first_truthy(&object, &["token", "Token", "t", "T"])
        .or_else(|| first_truthy(&kugoo, &["t", "token"]));
    let token = as_text(token_raw);
    let token = js_trim(&token).to_string();

    // `String(userid || token || obj.KuGoo || obj.kugou || 'guest')`
    let seed = if !userid.is_empty() {
        userid.clone()
    } else if !token.is_empty() {
        token.clone()
    } else if let Some(item) = first_truthy(&object, &["KuGoo", "kugou"]) {
        js_string(item)
    } else {
        "guest".to_string()
    };
    let fallback_mid = md5_hex(&format!("mineradio-kugou:{seed}"));

    let mid = match first_truthy(&object, &["kg_mid", "KG_MID", "KUGOU_API_MID", "mid"]) {
        Some(item) => js_trim(&js_string(item)).to_string(),
        None => fallback_mid,
    };
    let dfid = match first_truthy(&object, &["kg_dfid", "KG_DFID", "dfid", "DFID"]) {
        Some(item) => js_trim(&js_string(item)).to_string(),
        None => "-".to_string(),
    };

    let nickname_raw = first_truthy(&kugoo, &["NickName", "nickname"])
        .or_else(|| first_truthy(&object, &["NickName", "nickname", "UserName", "username"]))
        .cloned()
        .unwrap_or(Value::String(String::new()));
    let nickname = decode_display_text(&nickname_raw);

    let avatar = match first_truthy(&kugoo, &["Pic", "pic"])
        .or_else(|| first_truthy(&object, &["Pic", "avatar"]))
    {
        Some(item) => js_trim(&js_string(item)).to_string(),
        None => String::new(),
    };

    let vip_type = first_positive_number(
        &[kugoo.clone(), object.clone()],
        &[
            "isVIP",
            "isVip",
            "is_vip",
            "vip_type",
            "VIPType",
            "vipLevel",
            "vip_level",
            "vip_status",
            "member_type",
            "member_level",
            "vip",
        ],
    );
    let svip_type = first_positive_number(
        &[kugoo.clone(), object.clone()],
        &[
            "isSVIP",
            "isSvip",
            "is_svip",
            "svip_type",
            "SVIPType",
            "superVip",
            "super_vip",
            "svip_level",
            "svip_status",
            "svip",
        ],
    );

    // 🔴 这里的 `false` 是刻意的：JS 用 `.some(fn)` 传进来的是下标，不是 `true`。
    let membership_known =
        object_has_membership_signal(&object, false) || object_has_membership_signal(&kugoo, false);
    let is_svip = svip_type > 0.0;
    let is_vip = is_svip || vip_type > 0.0;
    let vip_level = if is_svip {
        "svip".to_string()
    } else if is_vip {
        "vip".to_string()
    } else {
        "none".to_string()
    };
    let has_compound = first_truthy(&object, &["KuGoo", "kugou", "Kugou"]).is_some();
    let logged_in = (!userid.is_empty() && userid != "0") || has_compound;
    let playback_ready = !userid.is_empty() && userid != "0" && !token.is_empty();

    KugouAuth {
        userid,
        token,
        mid,
        dfid,
        nickname,
        avatar,
        vip_type,
        svip_type,
        vip_level,
        is_vip,
        is_svip,
        membership_known,
        logged_in,
        playback_ready,
    }
}

/// `kugouCookieUserId` / `kugouCookieHasLogin` / `kugouCookieHasPlayback` 的入口。
///
/// 三个 JS 函数都写成 `typeof input === 'string' ? input : kugouCookieObject(input)`，
/// 而 [`extract_auth`] 内部本来就先过 `kugouCookieObject`，所以这里不必分支。
pub fn auth_from_any(input: &Value) -> KugouAuth {
    extract_auth(input)
}

// ---------------------------------------------------------------- 请求签名

/// `createKugouMid`：`md5(String(seed || Date.now()) + Math.random())`。
///
/// 随机数由调用方给 —— 这一层不许自己取随机源，否则回放对不上。
pub fn create_mid(seed: &Value, now_ms: f64, random: f64) -> String {
    let head = if js_truthy(seed) {
        js_string(seed)
    } else {
        js_number_to_string(now_ms)
    };
    md5_hex(&format!("{head}{}", js_number_to_string(random)))
}

/// `kugouCloudKey`：`md5(hash + 'kgcloud')`。
pub fn cloud_key(hash: &Value) -> String {
    let text = if js_truthy(hash) {
        js_string(hash)
    } else {
        String::new()
    };
    md5_hex(&format!("{text}kgcloud"))
}

/// `signKey`：`md5(hash + SALT + (appid || 1005) + mid + (userid || 0))`。
///
/// `appid` / `userid` 走的是 `||`：`0`、`""`、`null` 都换成默认值。
pub fn sign_key(hash: &Value, mid: &Value, userid: &Value, appid: Option<&Value>) -> String {
    let hash_text = if js_truthy(hash) {
        js_string(hash)
    } else {
        String::new()
    };
    let appid_text = match appid {
        Some(item) if js_truthy(item) => js_string(item),
        _ => APPID.to_string(),
    };
    let userid_text = if js_truthy(userid) {
        js_string(userid)
    } else {
        "0".to_string()
    };
    md5_hex(&format!(
        "{hash_text}{SIGN_KEY_SALT}{appid_text}{}{userid_text}",
        js_string(mid)
    ))
}

/// 安卓客户端的签名：键**排序**后拼 `k=v`，对象值走 `JSON.stringify`，前后各夹一次盐。
///
/// `data` 是请求体原文（没有就是空串）。
pub fn signature_android_params(params: &Value, data: Option<&Value>) -> String {
    let mut keys: Vec<String> = match params {
        Value::Object(map) => map.keys().cloned().collect(),
        _ => Vec::new(),
    };
    keys.sort();
    let mut joined = String::new();
    for key in keys {
        let item = params.get(&key).cloned().unwrap_or(Value::Null);
        // `typeof x === 'object'` 对 `null` 也成立 → `JSON.stringify(null)` = `"null"`。
        let text = if item.is_object() || item.is_array() || item.is_null() {
            js_stringify(&item)
        } else {
            js_string(&item)
        };
        joined.push_str(&format!("{key}={text}"));
    }
    let body = match data {
        Some(item) if js_truthy(item) => js_string(item),
        _ => String::new(),
    };
    md5_hex(&format!("{ANDROID_SALT}{joined}{body}{ANDROID_SALT}"))
}

/// H5 端的签名：键排序后拼 `k=v`（值一律 `ToString`，对象会变成 `[object Object]`），
/// 有请求体时把 `JSON.stringify(body)` 追加到末尾，再前后夹盐。
pub fn signature_h5_params(params: &Value, body: Option<&Value>) -> String {
    let mut keys: Vec<String> = match params {
        Value::Object(map) => map.keys().cloned().collect(),
        _ => Vec::new(),
    };
    keys.sort();
    let mut parts: Vec<String> = Vec::new();
    for key in keys {
        let item = params.get(&key).cloned().unwrap_or(Value::Null);
        parts.push(format!("{key}={}", js_string(&item)));
    }
    if let Some(item) = body {
        if item.is_object() || item.is_array() {
            parts.push(js_stringify(item));
        }
    }
    md5_hex(&format!("{H5_SALT}{}{H5_SALT}", parts.join("")))
}

/// `kugouSignParamsKey`：猜你喜欢那个接口的 `key` 参数。
pub fn sign_params_key(clienttime: &Value) -> String {
    md5_hex(&format!(
        "{APPID}{CLIENTVER}{}{ANDROID_SALT}",
        js_string(clienttime)
    ))
}

/// `buildKugouRequestCookie`：把用户给的 cookie 归一化成一条 `k=v; k=v`。
///
/// 缺 `kg_mid` / `kg_dfid` 时补上（`mid` 取 auth 里那个稳定兜底值），已有的不覆盖。
/// 输出的键序是**首次出现的位置**，重复键取最后一次的值。
pub fn build_request_cookie(cookie: &Value) -> String {
    let object = cookie_object(cookie);
    let mid = match first_truthy(&object, &["kg_mid", "KG_MID"]) {
        Some(item) => js_string(item),
        None => extract_auth(cookie).mid,
    };
    let dfid = match first_truthy(&object, &["kg_dfid", "KG_DFID"]) {
        Some(item) => js_string(item),
        None => "-".to_string(),
    };
    let mut parts: Vec<String> = Vec::new();
    if js_truthy(cookie) {
        parts.push(js_trim(&js_string(cookie)).to_string());
    }
    if !object.get("kg_mid").map(js_truthy).unwrap_or(false)
        && !object.get("KG_MID").map(js_truthy).unwrap_or(false)
    {
        parts.push(format!("kg_mid={mid}"));
    }
    if !object.get("kg_dfid").map(js_truthy).unwrap_or(false)
        && !object.get("KG_DFID").map(js_truthy).unwrap_or(false)
    {
        parts.push(format!("kg_dfid={dfid}"));
    }
    let merged = split_pairs(&parts.join("; "), ';');
    let mut out: Vec<String> = Vec::new();
    for key in js_object_keys(&merged) {
        let item = merged.get(&key).cloned().unwrap_or(Value::Null);
        out.push(format!("{key}={}", js_string(&item)));
    }
    out.join("; ")
}

// ---------------------------------------------------------------- 文本清洗

/// `decodeKugouDisplayText`：`%uXXXX` 先解，剩下的百分号编码在**不含汉字**时才解。
///
/// 第二条判断很关键：已经是正常中文的串里出现的 `%xx`（比如歌名里的 `%`）不能动，
/// 否则 `decodeURIComponent` 会把合法字符也吃掉。
pub fn decode_display_text(text: &Value) -> String {
    let mut raw = if js_truthy(text) {
        js_string(text)
    } else {
        String::new()
    };
    raw = js_trim(&raw).to_string();
    if raw.is_empty() {
        return String::new();
    }
    if has_percent_u(&raw) {
        raw = expand_percent_u(&raw);
    }
    if has_percent_byte(&raw) && !raw.chars().any(is_cjk) {
        let plus_replaced = raw.replace('+', " ");
        if let Some(decoded) = decode_uri_component(&plus_replaced) {
            raw = decoded;
        }
    }
    js_trim(&raw).to_string()
}

fn is_cjk(ch: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&ch)
}

fn has_percent_u(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.windows(2).enumerate().any(|(index, pair)| {
        pair == b"%u"
            && bytes
                .get(index + 2..index + 6)
                .map(|tail| tail.iter().all(|byte| byte.is_ascii_hexdigit()))
                .unwrap_or(false)
    })
}

fn has_percent_byte(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.windows(3).any(|window| {
        window[0] == b'%' && window[1].is_ascii_hexdigit() && window[2].is_ascii_hexdigit()
    })
}

/// `%uXXXX` → 字符。
///
/// 🔴 **代理项保持原文**：JS 的 `String.fromCharCode(0xD800)` 会产出一个孤立代理项，
/// Rust 的 `String` 装不下。kugou 的返回里只要 `%u` 就是 BMP 汉字，够用；真遇到
/// 代理项时宁可留着字面量，也不做会改变长度的"修复"（有单测钉住这条）。
fn expand_percent_u(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && bytes.get(index + 1) == Some(&b'u')
            && bytes
                .get(index + 2..index + 6)
                .map(|tail| tail.iter().all(|byte| byte.is_ascii_hexdigit()))
                .unwrap_or(false)
        {
            let hex = &text[index + 2..index + 6];
            let code = u32::from_str_radix(hex, 16).unwrap_or(0);
            // 代理项走 else 分支：原样保留 `%uXXXX`。
            if let Some(ch) = char::from_u32(code) {
                out.push(ch);
                index += 6;
                continue;
            }
        }
        let ch = text[index..].chars().next().unwrap_or('\u{fffd}');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// `stripKugouHtml`：剥标签 → trim → 解显示编码。
pub fn strip_html(text: &Value) -> String {
    let raw = if js_truthy(text) {
        js_string(text)
    } else {
        String::new()
    };
    let without_tags = strip_tags(&raw);
    decode_display_text(&Value::String(js_trim(&without_tags).to_string()))
}

/// `/<[^>]+>/g`：从左到右吃掉 `<…>`。`<` 后面紧跟 `>` 的（`<>`）不算标签。
fn strip_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('>') {
            Some(end) if end > 0 => rest = &after[end + 1..],
            _ => {
                // 没有闭合的 `>`，或者立刻是 `>`：这个 `<` 是普通字符。
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `stripKugouFileName`：剥掉扩展名，再把开头的「歌手名」前缀去掉。
///
/// 只在文件名**以歌手名开头**时才切，且切完要再 trim 掉 `-`、`–`、`—` 和空白。
pub fn strip_file_name(raw: &Value, fallback_artist: &Value) -> String {
    let mut name = strip_html(raw);
    name = strip_audio_extension(&name);
    name = js_trim(&name).to_string();
    let artist = strip_html(fallback_artist);
    if !artist.is_empty() {
        if let Some(tail) = name.strip_prefix(artist.as_str()) {
            name = js_trim(tail.trim_start_matches(is_name_separator)).to_string();
        }
    }
    if name.is_empty() {
        strip_html(raw)
    } else {
        name
    }
}

fn is_name_separator(ch: char) -> bool {
    is_js_whitespace(ch) || matches!(ch, '-' | '\u{2013}' | '\u{2014}')
}

fn strip_audio_extension(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for extension in [".mp3", ".flac", ".m4a", ".wav", ".ape", ".ogg"] {
        if lower.ends_with(extension) {
            return name[..name.len() - extension.len()].to_string();
        }
    }
    name.to_string()
}

/// `kugouCoverUrl`：把 `{size}` 换成像素，缺省 240。
pub fn cover_url(raw: &Value, size: Option<&Value>) -> String {
    // `String(raw || '').trim()`：假值（`null` / `0` / `""`）一律当空串，
    // 不能写成 `String(null)` —— 那会得到 `"null"`。
    let url = if js_truthy(raw) {
        js_trim(&js_string(raw)).to_string()
    } else {
        String::new()
    };
    if url.is_empty() {
        return String::new();
    }
    let px = match size {
        Some(item) if js_truthy(item) => js_string(item),
        _ => "240".to_string(),
    };
    url.replace("{size}", &px)
}

/// `resolveKugouAlbumAudioId`：四个候选键里第一个纯数字的，转成数字；都没有给 0。
pub fn resolve_album_audio_id(params: &Value) -> f64 {
    if !params.is_object() {
        return 0.0;
    }
    for key in ["mixSongId", "mixsongid", "albumAudioId", "album_audio_id"] {
        let Some(item) = params.get(key) else {
            continue;
        };
        let text = if js_truthy(item) {
            js_trim(&js_string(item)).to_string()
        } else {
            String::new()
        };
        if !text.is_empty() && text.chars().all(|ch| ch.is_ascii_digit()) {
            return js_number(&Value::String(text));
        }
    }
    0.0
}

/// `pickKugouPlayUrl`：按固定顺序找第一个像 URL 的字符串，`\/` 先还原成 `/`。
///
/// 数组会递归取「第一个能用的」。`data` 里的字段兜底，顺序与顶层一致。
pub fn pick_play_url(json: &Value) -> String {
    if !js_truthy(json) {
        return String::new();
    }
    let data = match json.get("data") {
        Some(item) if js_truthy(item) => item.clone(),
        _ => Value::Object(Map::new()),
    };
    let fields = [
        "url",
        "play_url",
        "backupUrl",
        "backup_url",
        "play_backup_url",
    ];
    for holder in [json, &data] {
        for field in fields {
            let picked = pick_url_value(holder.get(field).unwrap_or(&Value::Null));
            if !picked.is_empty() {
                return picked;
            }
        }
    }
    String::new()
}

fn pick_url_value(value: &Value) -> String {
    if let Value::Array(items) = value {
        for item in items {
            let picked = pick_url_value(item);
            if !picked.is_empty() {
                return picked;
            }
        }
        return String::new();
    }
    let Some(text) = value.as_str() else {
        return String::new();
    };
    let candidate = js_trim(&text.replace("\\/", "/")).to_string();
    if looks_like_url(&candidate) {
        candidate
    } else {
        String::new()
    }
}

fn looks_like_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("http://") {
        rest
    } else if let Some(rest) = lower.strip_prefix("https://") {
        rest
    } else {
        return false;
    };
    !rest.is_empty()
        && !rest
            .chars()
            .any(|ch| is_js_whitespace(ch) || ch == ',' || ch == '\u{0b}')
}

/// `truthyParam`：`"1"` / `"true"` / `"yes"` / `"vip"` / `"svip"`（大小写、空白不敏感）。
pub fn truthy_param(value: &Value) -> bool {
    let text = match value {
        Value::Null => String::new(),
        other => js_string(other),
    };
    matches!(
        js_trim(&text).to_lowercase().as_str(),
        "1" | "true" | "yes" | "vip" | "svip"
    )
}

/// `kugouPlaybackTrial`：顶层或 `data` 里有任何一个「试听」标志。
pub fn playback_trial(json: &Value) -> bool {
    let data = match json.get("data") {
        Some(item @ Value::Object(_)) => item.clone(),
        _ => json.clone(),
    };
    let holders = [json.clone(), data];
    const KEYS: &[&str] = &["is_free_part", "isFreePart", "trial", "is_trial", "isTrial"];
    holders.iter().any(|holder| {
        KEYS.iter()
            .any(|key| truthy_param(holder.get(*key).unwrap_or(&Value::Null)))
    })
}

/// `kugouPlaybackRestriction`：把上游的拒绝理由翻成前端能用的分类。
///
/// 顺序是有意的：先是两个错误码，再是「登录类」文案，最后才是「付费类」。
/// 付费类还看 `auth.playbackReady` —— 没登录态时说「需要会员」会误导用户。
pub fn playback_restriction(json: &Value, auth: Option<&Value>) -> Value {
    let data = match json.get("data") {
        Some(item @ Value::Object(_)) => item.clone(),
        _ => Value::Object(Map::new()),
    };
    let code = ["err_code", "error_code", "errcode", "errno"]
        .iter()
        .find_map(|key| {
            let item = json.get(*key)?;
            if js_truthy(item) {
                Some(item.clone())
            } else {
                None
            }
        })
        .map(|item| js_number(&item))
        .unwrap_or(0.0);
    let raw_message = first_truthy(json, &["error", "errmsg", "msg", "message", "show_tips"])
        .or_else(|| first_truthy(&data, &["msg", "show_tips"]))
        .map(js_string)
        .unwrap_or_default();

    let mut category = "url_unavailable";
    let mut message = "酷狗暂未返回播放地址，请稍后重试";
    if code == 30020.0 {
        category = "verification_required";
        message = "酷狗需要官方安全验证，请打开酷狗官方登录窗口完成验证";
    } else if code == 30022.0 {
        category = "client_only";
        message = "该酷狗歌曲仅支持官方客户端播放";
    } else if contains_login_hint(&raw_message) {
        category = "login_required";
        message = "酷狗播放登录态需要重新验证，请重新打开官方登录窗口";
    } else if contains_vip_hint(&raw_message) {
        let playback_ready = auth
            .and_then(|item| item.get("playbackReady"))
            .map(js_truthy)
            .unwrap_or(false);
        category = if playback_ready {
            "vip_required"
        } else {
            "login_required"
        };
        message = "该酷狗歌曲需要有效会员或已购买权限";
    }

    let mut out = Map::new();
    out.insert("restricted".into(), Value::Bool(true));
    out.insert("category".into(), Value::String(category.into()));
    out.insert("message".into(), Value::String(message.into()));
    if code != 0.0 {
        out.insert("upstreamCode".into(), crate::js::num(code));
    }
    Value::Object(out)
}

fn contains_login_hint(text: &str) -> bool {
    const HINTS: &[&str] = &["登录", "token", "login", "会话", "凭证"];
    let lower = text.to_lowercase();
    HINTS
        .iter()
        .any(|hint| lower.contains(&hint.to_lowercase()))
}

fn contains_vip_hint(text: &str) -> bool {
    const HINTS: &[&str] = &["付费", "会员", "vip", "购买"];
    let lower = text.to_lowercase();
    HINTS
        .iter()
        .any(|hint| lower.contains(&hint.to_lowercase()))
}

/// `parseKugouListId`：`collection_1_2_345_6` → `345`；纯数字原样返回。
pub fn parse_list_id(playlist_id: &Value) -> String {
    let id = if js_truthy(playlist_id) {
        js_trim(&js_string(playlist_id)).to_string()
    } else {
        String::new()
    };
    if id.is_empty() {
        return String::new();
    }
    if id.chars().all(|ch| ch.is_ascii_digit()) {
        return id;
    }
    if id.starts_with("collection_") {
        // `parts.length >= 5 && parts[3]`：按 `_` 拆出来第 4 段非空就用它。
        let parts: Vec<&str> = id.split('_').collect();
        if parts.len() >= 5 && !parts[3].is_empty() {
            return parts[3].to_string();
        }
    }
    // 兜底正则：`collection_\d+_\d+_(\d+)_\d+`（不锚定开头以外的位置）。
    if let Some(captured) = match_collection_id(&id) {
        return captured;
    }
    id
}

/// `collection_\d+_\d+_(\d+)_\d+` 的匹配。手写而不用正则：这一段只需要数字段，
/// 手写版本不需要引入 regex，也避开了「`\d` 只认 ASCII」的方言问题。
fn match_collection_id(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index + "collection_".len() <= bytes.len() {
        if text[index..].starts_with("collection_") {
            if let Some(captured) = match_collection_at(text, index) {
                return Some(captured);
            }
        }
        index += 1;
    }
    None
}

fn match_collection_at(text: &str, start: usize) -> Option<String> {
    let mut rest = text.get(start + "collection_".len()..)?;
    let mut groups: Vec<&str> = Vec::new();
    for slot in 0..3 {
        let digits = take_digits(&mut rest);
        if digits.is_empty() {
            return None;
        }
        groups.push(digits);
        if slot < 2 {
            rest = rest.strip_prefix('_')?;
        }
    }
    // 第 4 段必须被 `_` 跟一段数字收尾。
    let mut tail = rest.strip_prefix('_')?;
    if take_digits(&mut tail).is_empty() {
        return None;
    }
    Some(groups[2].to_string())
}

fn take_digits<'a>(text: &mut &'a str) -> &'a str {
    let end = text
        .bytes()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(text.len());
    let (head, tail) = text.split_at(end);
    *text = tail;
    head
}

/// 仅供测试与文档引用：`%uXXXX` 里的代理项行为。
#[doc(hidden)]
pub fn expand_percent_u_for_docs(text: &str) -> String {
    expand_percent_u(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decode_uri_component_rejects_malformed_sequences() {
        assert_eq!(decode_uri_component("%E4%B8%AD").as_deref(), Some("中"));
        assert_eq!(decode_uri_component("a+b%20c").as_deref(), Some("a+b c"));
        // 半截 UTF-8、非十六进制、结尾的裸 `%` 都算解不开 —— 对应 JS 抛 URIError。
        assert!(decode_uri_component("%E4%B8").is_none());
        assert!(decode_uri_component("%zz").is_none());
        assert!(decode_uri_component("abc%").is_none());
    }

    #[test]
    fn strip_tags_matches_the_js_character_class() {
        // `<>` 里没有"一个以上非 `>` 字符"，所以不算标签。
        assert_eq!(strip_tags("a<>b"), "a<>b");
        assert_eq!(strip_tags("<b>x</b>"), "x");
        assert_eq!(strip_tags("a<b"), "a<b");
        assert_eq!(strip_tags("<a><b>"), "");
        // `>` 出现在前面时只是普通字符，后面的 `<x>` 照常剥。
        assert_eq!(strip_tags("1>2 <x>3"), "1>2 3");
    }

    #[test]
    fn audio_extension_is_case_insensitive_and_anchored() {
        assert_eq!(strip_audio_extension("a.Mp3"), "a");
        assert_eq!(strip_audio_extension("a.flac"), "a");
        // 不是结尾就不动。
        assert_eq!(strip_audio_extension("a.mp3.bak"), "a.mp3.bak");
        assert_eq!(strip_audio_extension("a.wma"), "a.wma");
    }

    #[test]
    fn percent_u_detection_needs_four_hex_digits() {
        assert!(has_percent_u("%u4E2D"));
        assert!(!has_percent_u("%u4E2"));
        assert!(!has_percent_u("%u4E2Z"));
        assert!(!has_percent_u("%U4E2D"));
    }

    #[test]
    fn collection_id_regex_is_not_anchored() {
        // 严格按 `match(/collection_\d+_\d+_(\d+)_\d+/)`：前面可以有任意前缀。
        assert_eq!(
            match_collection_id("xxcollection_1_2_3_4").as_deref(),
            Some("3")
        );
        assert_eq!(
            match_collection_id("collection_1_2_3_4_5").as_deref(),
            Some("3")
        );
        assert_eq!(match_collection_id("collection_1_2_3"), None);
        assert_eq!(match_collection_id("collection_a_2_3_4"), None);
    }

    #[test]
    fn list_id_prefers_the_underscore_split_over_the_regex() {
        assert_eq!(parse_list_id(&json!("collection_1_2_345_6")), "345");
        // 段数不够时落到正则；正则也不中就给原串。
        assert_eq!(
            parse_list_id(&json!("collection_1_2_3")),
            "collection_1_2_3"
        );
        assert_eq!(parse_list_id(&json!(" 42 ")), "42");
        assert_eq!(parse_list_id(&json!("")), "");
    }

    #[test]
    fn cookie_object_normalizes_but_parse_cookie_string_does_not() {
        // `String({a:1})` 是 `[object Object]`，拆不出键值。
        assert_eq!(js_stringify(&parse_cookie_string(&json!({ "a": 1 }))), "{}");
        assert_eq!(
            js_stringify(&cookie_object(&json!({ "a": 1, "b": 2 }))),
            "{\"a\":\"1\",\"b\":\"2\"}"
        );
    }

    #[test]
    fn restriction_prefers_codes_over_text() {
        // 有错误码时文案不再看 `msg`，哪怕 msg 里写着"登录"。
        let out = playback_restriction(&json!({ "err_code": 30022, "msg": "请登录" }), None);
        assert_eq!(out["category"], "client_only");
        assert_eq!(out["upstreamCode"], 30022);
        // 没有错误码时不写 `upstreamCode` 这个键（JS 那边是 `code || undefined`）。
        let out = playback_restriction(&json!({}), None);
        assert!(out.get("upstreamCode").is_none());
    }
}
