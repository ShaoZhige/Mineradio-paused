//! `NeteaseCloudMusicApi/util/request.js` 的**请求构造**部分（不含任何 I/O）。
//!
//! 原文件 366 行里，真正决定「发出去什么」的是 `createRequest` 前半段：把 `uri` / `data` /
//! `options` 折叠成一个 `{ url, headers, body }`。后半段是 axios、代理、重试、响应解密 ——
//! 那些留在宿主（`mineradio-http` / `reqwest`）。
//!
//! # 为什么随机量要当参数传进来
//!
//! 这条链路里有四处不可复现的随机/时钟：
//!
//! | 位置 | 用途 |
//! |---|---|
//! | `CryptoJS.lib.WordArray.random(32)` | `_ntes_nuid`（64 位 hex） |
//! | `CryptoJS.lib.WordArray.random(16)` | `NMTID`（32 位 hex，`uri` 不含 `login` 时） |
//! | `Math.random()` | `requestId` 的末四位 |
//! | `Math.random()` | weapi 的 16 字符 secretKey |
//!
//! 外加 `Date.now()` 与两个模块级常量（`WNMCID`、匿名 token）。它们全部收进
//! [`RequestSeeds`]，函数因此是确定的，回放才能逐字节比对。
//!
//! # 三个容易照抄错的地方
//!
//! 1. `_ntes_nnid` 缺省值里的 `_ntes_nuid` 用的是**本次新生成**的那个，不是 cookie 里已有的。
//!    cookie 里同时缺这两个字段时，两处会写进同一个值；只缺 `_ntes_nnid` 时两处会**不一致**
//!    —— JS 就是这样，别「顺手修正」。
//! 2. `deviceId` 在 `global.deviceId` 未设置时是 `undefined`：进 `data.header`（JSON）会被
//!    丢掉，但进 Cookie 头会写成字面量 `deviceId=undefined`。两者必须分开处理。
//! 3. `cookie.os` 的查表键是 `pc` / `linux` / `android` / `iphone`，而写回 cookie 的值是
//!    `pc` / `linux` / `android` / `iPhone OS`。所以带着 `os=iPhone OS` 的 cookie 再进来时
//!    查不到表，会回落到 `pc` —— 这是 JS 的既有行为。

use serde_json::{json, Map, Value};

use crate::js::{encode_uri_component, form_encode, js_assign_into, js_string, js_truthy};
use crate::netease_crypto::{eapi, linuxapi, weapi};

/// `APP_CONF.domain`
pub const DEFAULT_DOMAIN: &str = "https://music.163.com";
/// `APP_CONF.apiDomain`
pub const DEFAULT_API_DOMAIN: &str = "https://interface.music.163.com";
/// `APP_CONF.encrypt`：为真时 `crypto: ''` 解析成 `eapi`，否则 `api`。
pub const DEFAULT_ENCRYPT: bool = true;
/// `APP_CONF.encryptResponse`：Mineradio 侧为 `false`，所以 `e_r` 恒假。
pub const DEFAULT_ENCRYPT_RESPONSE: bool = false;
/// `APP_CONF.checkToken`：只有 `options.checkToken` 为真才进 `X-antiCheatToken`。
pub const CHECK_TOKEN: &str = "9ca17ae2e6ffcda170e2e6ee8af14fbabdb988f225b3868eb2c15a879b9a83d274a790ac8ff54a97b889d5d42af0feaec3b92af58cff99c470a7eafd88f75e839a9ea7c14e909da883e83fb692a3abdb6b92adee9e";

/// `osMap` 的一项。
pub struct OsProfile {
    pub os: &'static str,
    pub appver: &'static str,
    pub osver: &'static str,
    pub channel: &'static str,
}

pub const OS_PC: OsProfile = OsProfile {
    os: "pc",
    appver: "3.1.17.204416",
    osver: "Microsoft-Windows-10-Professional-build-19045-64bit",
    channel: "netease",
};
pub const OS_LINUX: OsProfile = OsProfile {
    os: "linux",
    appver: "1.2.1.0428",
    osver: "Deepin 20.9",
    channel: "netease",
};
pub const OS_ANDROID: OsProfile = OsProfile {
    os: "android",
    appver: "8.20.20.231215173437",
    osver: "14",
    channel: "xiaomi",
};
pub const OS_IPHONE: OsProfile = OsProfile {
    os: "iPhone OS",
    appver: "9.0.90",
    osver: "16.2",
    channel: "distribution",
};

pub const UA_WEAPI_PC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36 Edg/124.0.0.0";
pub const UA_LINUXAPI: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/60.0.3112.90 Safari/537.36";
pub const UA_API_PC: &str = "Mozilla/5.0 (Windows NT 10.0; WOW64) AppleWebKit/537.36 (KHTML, like Gecko) Safari/537.36 Chrome/91.0.4472.164 NeteaseMusicDesktop/3.0.18.203152";
pub const UA_API_ANDROID: &str = "NeteaseMusic/9.1.65.240927161425(9001065);Dalvik/2.1.0 (Linux; U; Android 14; 23013RK75C Build/UKQ1.230804.001)";
pub const UA_API_IPHONE: &str = "NeteaseMusic 9.0.90/5038 (iPhone; iOS 16.2; zh_CN)";

/// 构造请求时需要的全部「外部世界」输入。
#[derive(Debug, Clone)]
pub struct RequestSeeds {
    /// `Date.now()`。
    pub now_ms: f64,
    /// `os.tmpdir()/anonymous_token` 的内容（SDK 启动时会建成空文件）。
    pub anonymous_token: String,
    /// `global.deviceId`。Mineradio 从未设置过，所以通常是 `None`（即 `undefined`）。
    pub device_id: Option<String>,
    /// 模块加载时算一次的 `WNMCID`：`<6 个随机小写字母>.<now>.01.0`。
    pub wnmcid: String,
    /// `CryptoJS.lib.WordArray.random(32).toString()`：32 字节 → 64 位 hex。
    pub ntes_nuid_hex: String,
    /// `CryptoJS.lib.WordArray.random(16).toString()`：16 字节 → 32 位 hex。
    pub nmtid_hex: String,
    /// `generateRequestId` 用的那一次 `Math.random()`。
    pub request_id_random: f64,
    /// weapi 的 16 字符 secretKey（见 `netease_crypto::secret_key_from_randoms`）。
    pub weapi_secret_key: String,
}

impl RequestSeeds {
    /// 用一串字节铺成 hex。宿主拿系统随机字节调用它即可。
    pub fn hex_of(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }
}

/// `createOption(query)` 的结果。`proxy` 与 `headers` 在 SDK 的 `createOption` 里没有，
/// 但 `createRequest` 认得 `options.headers`，这里保留以便宿主注入。
#[derive(Debug, Clone, Default)]
pub struct RequestOptions {
    pub crypto: String,
    pub cookie: Value,
    pub ua: String,
    pub real_ip: String,
    pub e_r: Option<Value>,
    pub domain: String,
    pub check_token: bool,
    pub headers: Vec<(String, String)>,
}

impl RequestOptions {
    /// `createOption(query)`：`crypto: query.crypto || crypto || ''` 等一系列 `||` 兜底。
    pub fn from_query(query: &Value, fallback_crypto: &str) -> Self {
        let pick = |key: &str| query.get(key).cloned().unwrap_or(Value::Null);
        let crypto = pick("crypto");
        let crypto = if js_truthy(&crypto) {
            js_string(&crypto)
        } else if fallback_crypto.is_empty() {
            String::new()
        } else {
            fallback_crypto.to_string()
        };
        // `query.e_r || undefined`：falsy 一律当没给。
        let e_r = pick("e_r");
        let e_r = if js_truthy(&e_r) { Some(e_r) } else { None };
        RequestOptions {
            crypto,
            cookie: pick("cookie"),
            ua: text_or_empty(&pick("ua")),
            real_ip: text_or_empty(&pick("realIP")),
            e_r,
            domain: text_or_empty(&pick("domain")),
            check_token: js_truthy(&pick("checkToken")),
            headers: Vec::new(),
        }
    }
}

/// `APP_CONF` 里影响请求构造的字段。测试要换域名时改这里，不必碰线上常量。
#[derive(Debug, Clone)]
pub struct NeteaseConfig {
    pub domain: String,
    pub api_domain: String,
    pub encrypt: bool,
    pub encrypt_response: bool,
    pub check_token: String,
}

impl Default for NeteaseConfig {
    fn default() -> Self {
        NeteaseConfig {
            domain: DEFAULT_DOMAIN.to_string(),
            api_domain: DEFAULT_API_DOMAIN.to_string(),
            encrypt: DEFAULT_ENCRYPT,
            encrypt_response: DEFAULT_ENCRYPT_RESPONSE,
            check_token: CHECK_TOKEN.to_string(),
        }
    }
}

/// cookie 的一个键值对。`value` 为 `None` 表示 JS 里的 `undefined`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieEntry {
    pub key: String,
    pub value: Option<String>,
}

/// `processCookieObject` 的产物。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessedCookie {
    pub entries: Vec<CookieEntry>,
}

impl ProcessedCookie {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.key == key)
            .and_then(|entry| entry.value.as_deref())
    }

    /// `createHeaderCookie` / `cookieObjToString`：`encodeURIComponent(k)=encodeURIComponent(v)`。
    ///
    /// `undefined` 会被编码成字面量 `undefined`（`encodeURIComponent(undefined)`）。
    pub fn to_header_string(&self) -> String {
        self.entries
            .iter()
            .map(|entry| {
                format!(
                    "{}={}",
                    encode_uri_component(&entry.key),
                    encode_uri_component(entry.value.as_deref().unwrap_or("undefined"))
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// 构造好的请求。宿主据此发 HTTP，**不需要**再做任何拼接。
#[derive(Debug, Clone)]
pub struct BuiltRequest {
    /// 实际生效的加密方式：`weapi` / `linuxapi` / `eapi` / `api`。
    pub crypto: String,
    pub url: String,
    /// 按 JS 的插入顺序排好的 header。
    pub headers: Vec<(String, String)>,
    /// `new URLSearchParams(encryptData).toString()`。
    pub body: String,
    /// `(crypto === 'eapi' || crypto === 'weapi') && data.e_r`：为真时响应体是密文。
    pub use_e_r: bool,
    /// 加了 `e_r`（以及 eapi 的 `header`）之后的 data，宿主发出去的就是它的 JSON。
    pub payload: Value,
    /// 处理过的 cookie，宿主可回写（`__remember_me` / `_ntes_nuid` 等是这里补的）。
    pub cookie: ProcessedCookie,
}

/// `createRequest(uri, data, options)` 的构造段。
///
/// 未知的 `crypto` 在 JS 里只 `console.log('[ERR]')` 然后带着空 URL 继续发请求；这里
/// 同样返回 `url` 为空串的结构，让宿主自己决定要不要拦。
pub fn build_request(
    uri: &str,
    data: &Value,
    options: &RequestOptions,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let mut headers = options.headers.clone();
    if !options.real_ip.is_empty() {
        headers.push(("X-Real-IP".to_string(), options.real_ip.clone()));
        headers.push(("X-Forwarded-For".to_string(), options.real_ip.clone()));
    }

    // `let cookie = options.cookie || {}`：null / 空串都落到空对象。
    let cookie_value = if js_truthy(&options.cookie) {
        options.cookie.clone()
    } else {
        json!({})
    };
    let cookie_object = match &cookie_value {
        Value::String(text) => cookie_to_json(text),
        other => other.clone(),
    };
    let processed = process_cookie_object(&cookie_object, uri, seeds);
    // `typeof cookie === 'object'` 恒真（字符串已经转过，数组也满足），所以 Cookie 头总有。
    headers.push(("Cookie".to_string(), processed.to_header_string()));

    let csrf_token = processed.get("__csrf").unwrap_or("").to_string();

    let mut crypto = options.crypto.clone();
    if crypto.is_empty() {
        crypto = if config.encrypt {
            "eapi".to_string()
        } else {
            "api".to_string()
        };
    }

    // `data.e_r = toBoolean(options.e_r ?? data.e_r ?? ENCRYPT_RESPONSE)`
    let mut payload = data.clone();
    // `toBoolean` 有一个不返回布尔的出口：入参是空串时它原样返回 `''`。所以 `data.e_r`
    // 可能是字符串 `""`（而不是 `false`），JSON 里就写成 `"e_r":""`。别「顺手修正」。
    let e_r = match (&options.e_r, data.get("e_r")) {
        (Some(value), _) => coerce_e_r(value),
        (None, Some(value)) => coerce_e_r(value),
        (None, None) => Value::Bool(config.encrypt_response),
    };
    let e_r_truthy = js_truthy(&e_r);
    if let Value::Object(map) = &mut payload {
        map.insert("e_r".to_string(), e_r);
    }

    let domain = if options.domain.is_empty() {
        config.domain.clone()
    } else {
        options.domain.clone()
    };
    let api_domain = if options.domain.is_empty() {
        config.api_domain.clone()
    } else {
        options.domain.clone()
    };

    let mut url = String::new();
    let mut encrypt_data = Value::Null;
    match crypto.as_str() {
        "weapi" => {
            headers.push(("Referer".to_string(), domain.clone()));
            headers.push(("User-Agent".to_string(), pick_ua(&options.ua, UA_WEAPI_PC)));
            if let Value::Object(map) = &mut payload {
                map.insert("csrf_token".to_string(), Value::String(csrf_token));
            }
            encrypt_data = weapi(&payload, &seeds.weapi_secret_key);
            url = format!("{domain}/weapi/{}", after_api_prefix(uri));
        }
        "linuxapi" => {
            headers.push(("User-Agent".to_string(), pick_ua(&options.ua, UA_LINUXAPI)));
            let wrapped = json!({
                "method": "POST",
                "url": format!("{domain}{uri}"),
                "params": payload,
            });
            encrypt_data = linuxapi(&wrapped);
            url = format!("{domain}/api/linux/forward");
        }
        "eapi" | "api" => {
            let header = build_eapi_header(&processed, &csrf_token, seeds, options, config);
            let header_json = header_to_json(&header);
            // 覆盖前面那个 cookieObjToString 的结果。
            headers.retain(|(key, _)| key != "Cookie");
            headers.push(("Cookie".to_string(), pairs_to_header_string(&header)));
            headers.push((
                "User-Agent".to_string(),
                pick_ua(&options.ua, UA_API_IPHONE),
            ));
            if crypto == "eapi" {
                if let Value::Object(map) = &mut payload {
                    map.insert("header".to_string(), header_json);
                }
                encrypt_data = eapi(uri, &payload);
                url = format!("{api_domain}/eapi/{}", after_api_prefix(uri));
            } else {
                url = format!("{api_domain}{uri}");
                encrypt_data = payload.clone();
            }
        }
        _ => {}
    }

    let use_e_r = (crypto == "eapi" || crypto == "weapi") && e_r_truthy;

    // 未识别的 crypto 在 JS 里 encryptData 仍是空串，`new URLSearchParams('')` 给空体。
    let body = search_params(&encrypt_data);
    BuiltRequest {
        crypto,
        url,
        headers,
        body,
        use_e_r,
        payload,
        cookie: processed,
    }
}

// ---------- 内部实现 ----------

fn text_or_empty(value: &Value) -> String {
    if value.is_null() {
        String::new()
    } else {
        js_string(value)
    }
}

fn pick_ua(override_value: &str, fallback: &'static str) -> String {
    if override_value.is_empty() {
        fallback.to_string()
    } else {
        override_value.to_string()
    }
}

/// `chooseUserAgent(crypto, uaType)`。只在需要 pc/android 变体时用得上，Mineradio 全走 pc/iphone。
pub fn choose_user_agent(crypto: &str, ua_type: &str) -> &'static str {
    match (crypto, ua_type) {
        ("weapi", "pc") => UA_WEAPI_PC,
        ("linuxapi", "linux") => UA_LINUXAPI,
        ("api", "pc") => UA_API_PC,
        ("api", "android") => UA_API_ANDROID,
        ("api", "iphone") => UA_API_IPHONE,
        _ => "",
    }
}

/// `uri.substr(5)`：`/api/cloudsearch/pc` → `cloudsearch/pc`。
fn after_api_prefix(uri: &str) -> String {
    uri.chars().skip(5).collect()
}

/// `toBoolean(val)`。
///
/// 注意 `''` 走的是 `return val`（空串，假值），不是 `false`；`val == '1'` 是宽松比较，
/// 所以数字 `1` 也算真。
pub fn to_boolean(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() == Some(1.0),
        Value::String(text) => text == "true" || text == "1",
        _ => false,
    }
}

/// `toBoolean` 的返回值原样保留类型：空串还是空串，其余折成布尔。
fn coerce_e_r(value: &Value) -> Value {
    match value {
        Value::Bool(flag) => Value::Bool(*flag),
        Value::String(text) if text.is_empty() => Value::String(String::new()),
        other => Value::Bool(to_boolean(other)),
    }
}

/// `cookieToJson`：只保留 `split('=')` 后**恰好两段**的项 —— 值里带 `=` 的 cookie 会被丢掉。
pub fn cookie_to_json(text: &str) -> Value {
    let mut map = Map::new();
    if text.is_empty() {
        return Value::Object(map);
    }
    for item in text.split(';') {
        let parts: Vec<&str> = item.split('=').collect();
        if parts.len() == 2 {
            map.insert(
                parts[0].trim().to_string(),
                Value::String(parts[1].trim().to_string()),
            );
        }
    }
    Value::Object(map)
}

/// `processCookieObject(cookie, uri)`。
pub fn process_cookie_object(cookie: &Value, uri: &str, seeds: &RequestSeeds) -> ProcessedCookie {
    let mut map = Map::new();
    js_assign_into(&mut map, cookie);

    // 先算出两份「新生成」的值：`_ntes_nnid` 的缺省值用的是**新生成的** nuid。
    let generated_nuid = seeds.ntes_nuid_hex.clone();
    let picked_nuid = string_field(&map, "_ntes_nuid").unwrap_or_else(|| generated_nuid.clone());

    map.insert(
        "__remember_me".to_string(),
        Value::String("true".to_string()),
    );
    map.insert("ntes_kaola_ad".to_string(), Value::String("1".to_string()));
    map.insert("_ntes_nuid".to_string(), Value::String(picked_nuid));
    let nnid = string_field(&map, "_ntes_nnid")
        .unwrap_or_else(|| format!("{generated_nuid},{}", js_number_string(seeds.now_ms)));
    map.insert("_ntes_nnid".to_string(), Value::String(nnid));
    let wnmcid = string_field(&map, "WNMCID").unwrap_or_else(|| seeds.wnmcid.clone());
    map.insert("WNMCID".to_string(), Value::String(wnmcid));
    let wevnsm = string_field(&map, "WEVNSM").unwrap_or_else(|| "1.0.0".to_string());
    map.insert("WEVNSM".to_string(), Value::String(wevnsm));

    let os_key = string_field(&map, "os");
    let profile = os_profile(os_key.as_deref());
    // 顺序照抄对象字面量：osver → deviceId → os → channel → appver。Cookie 头是
    // 按插入序拼的，挪一个位置整串就变。
    let osver = string_field(&map, "osver").unwrap_or_else(|| profile.osver.to_string());
    map.insert("osver".to_string(), Value::String(osver));

    // `deviceId: cookie.deviceId || global.deviceId` —— 后者是 undefined。
    let device = string_field(&map, "deviceId").or_else(|| seeds.device_id.clone());
    match device {
        Some(value) => {
            map.insert("deviceId".to_string(), Value::String(value));
        }
        None => {
            map.insert("deviceId".to_string(), Value::Null);
        }
    }

    for (key, fallback) in [
        ("os", profile.os),
        ("channel", profile.channel),
        ("appver", profile.appver),
    ] {
        let value = string_field(&map, key).unwrap_or_else(|| fallback.to_string());
        map.insert(key.to_string(), Value::String(value));
    }

    // `uri.indexOf('login') === -1`
    if !uri.contains("login") {
        map.insert("NMTID".to_string(), Value::String(seeds.nmtid_hex.clone()));
    }

    if string_field(&map, "MUSIC_U").is_none() {
        let music_a =
            string_field(&map, "MUSIC_A").unwrap_or_else(|| seeds.anonymous_token.clone());
        map.insert("MUSIC_A".to_string(), Value::String(music_a));
    }

    let entries = map
        .into_iter()
        .map(|(key, value)| CookieEntry {
            key,
            // 只有 deviceId 会是 null（其余都由上面兜成字符串）。
            value: if value.is_null() {
                None
            } else {
                Some(js_string(&value))
            },
        })
        .collect();
    ProcessedCookie { entries }
}

fn string_field(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key).filter(|value| js_truthy(value)).map(js_string)
}

/// `osMap[cookie.os] || osMap['pc']`：只认四个键，`iPhone OS` 这种**查不到**。
fn os_profile(name: Option<&str>) -> &'static OsProfile {
    match name {
        Some("linux") => &OS_LINUX,
        Some("android") => &OS_ANDROID,
        Some("iphone") => &OS_IPHONE,
        _ => &OS_PC,
    }
}

/// `generateRequestId()`：`${now}_${floor(random*1000).padStart(4,'0')}`。
pub fn generate_request_id(seeds: &RequestSeeds) -> String {
    let tail = (seeds.request_id_random * 1000.0).floor() as i64;
    format!("{}_{:04}", js_number_string(seeds.now_ms), tail)
}

/// eapi / api 分支的 header。`Vec<(String, Option<String>)>`：`None` 就是 `undefined`。
fn build_eapi_header(
    cookie: &ProcessedCookie,
    csrf_token: &str,
    seeds: &RequestSeeds,
    options: &RequestOptions,
    config: &NeteaseConfig,
) -> Vec<(String, Option<String>)> {
    let now_ms = js_number_string(seeds.now_ms);
    let buildver = now_ms.chars().take(10).collect::<String>();
    let mut header: Vec<(String, Option<String>)> = vec![
        ("osver".to_string(), cookie.get("osver").map(str::to_string)),
        (
            "deviceId".to_string(),
            cookie.get("deviceId").map(str::to_string),
        ),
        ("os".to_string(), cookie.get("os").map(str::to_string)),
        (
            "appver".to_string(),
            cookie.get("appver").map(str::to_string),
        ),
        (
            "versioncode".to_string(),
            Some(cookie.get("versioncode").unwrap_or("140").to_string()),
        ),
        (
            "mobilename".to_string(),
            Some(cookie.get("mobilename").unwrap_or("").to_string()),
        ),
        (
            "buildver".to_string(),
            Some(cookie.get("buildver").unwrap_or(&buildver).to_string()),
        ),
        (
            "resolution".to_string(),
            Some(cookie.get("resolution").unwrap_or("1920x1080").to_string()),
        ),
        ("__csrf".to_string(), Some(csrf_token.to_string())),
        (
            "channel".to_string(),
            cookie.get("channel").map(str::to_string),
        ),
        ("requestId".to_string(), Some(generate_request_id(seeds))),
    ];
    if options.check_token {
        header.push((
            "X-antiCheatToken".to_string(),
            Some(config.check_token.clone()),
        ));
    }
    // `if (cookie.MUSIC_U)` 是真值判断：空串（未登录时 MUSIC_A 就是空串）**不会**进 header，
    // 但它仍在 Cookie 头里（那一段用的是完整的 processed cookie）。
    if let Some(value) = present(cookie.get("MUSIC_U")) {
        header.push(("MUSIC_U".to_string(), Some(value.to_string())));
    }
    if let Some(value) = present(cookie.get("MUSIC_A")) {
        header.push(("MUSIC_A".to_string(), Some(value.to_string())));
    }
    header
}

/// `data.header` 用的 JSON：`undefined` 的键会被 `JSON.stringify` 丢掉。
/// JS 的 `if (value)`：空串当没给。
fn present(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

fn header_to_json(header: &[(String, Option<String>)]) -> Value {
    let mut map = Map::new();
    for (key, value) in header {
        if let Some(value) = value {
            map.insert(key.clone(), Value::String(value.clone()));
        }
    }
    Value::Object(map)
}

fn pairs_to_header_string(pairs: &[(String, Option<String>)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                encode_uri_component(key),
                encode_uri_component(value.as_deref().unwrap_or("undefined"))
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// `new URLSearchParams(object).toString()`。
fn search_params(data: &Value) -> String {
    match data {
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| format!("{}={}", form_encode(key), form_encode(&js_string(value))))
            .collect::<Vec<_>>()
            .join("&"),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                let pair = item.as_array()?;
                if pair.len() != 2 {
                    return None;
                }
                Some(format!(
                    "{}={}",
                    form_encode(&js_string(&pair[0])),
                    form_encode(&js_string(&pair[1]))
                ))
            })
            .collect::<Vec<_>>()
            .join("&"),
        _ => String::new(),
    }
}

/// `${number}`：走 JS 的数字转字符串（`1700000000000` 不带小数点）。
fn js_number_string(number: f64) -> String {
    crate::js::js_number_to_string(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seeds() -> RequestSeeds {
        RequestSeeds {
            now_ms: 1_700_000_000_000.0,
            anonymous_token: String::new(),
            device_id: None,
            wnmcid: "abcdef.1700000000000.01.0".to_string(),
            ntes_nuid_hex: "aa".repeat(32),
            nmtid_hex: "bb".repeat(16),
            request_id_random: 0.5,
            weapi_secret_key: "abcdefghijklmnop".to_string(),
        }
    }

    #[test]
    fn to_boolean_follows_the_loose_comparison() {
        assert!(to_boolean(&json!(true)));
        assert!(!to_boolean(&json!(false)));
        assert!(to_boolean(&json!("true")));
        assert!(to_boolean(&json!("1")));
        assert!(to_boolean(&json!(1)));
        assert!(!to_boolean(&json!(0)));
        assert!(!to_boolean(&json!("0")));
        assert!(!to_boolean(&json!("")));
        assert!(!to_boolean(&Value::Null));
        // `'1 '` 尾随空格在 `== '1'` 里是 false。
        assert!(!to_boolean(&json!("1 ")));
    }

    #[test]
    fn cookie_to_json_drops_values_containing_equals() {
        let parsed = cookie_to_json("MUSIC_U=abc; __csrf=xyz; broken=a=b; empty=");
        assert_eq!(parsed["MUSIC_U"], "abc");
        assert_eq!(parsed["__csrf"], "xyz");
        assert!(parsed.get("broken").is_none());
        // 空值保留（`arr.length === 2`），只是后面 `||` 兜底时会被当成没给。
        assert_eq!(parsed["empty"], "");
        assert_eq!(cookie_to_json(""), json!({}));
    }

    #[test]
    fn request_id_pads_to_four_digits() {
        let mut seeds = seeds();
        seeds.request_id_random = 0.007;
        assert_eq!(generate_request_id(&seeds), "1700000000000_0007");
        seeds.request_id_random = 0.999;
        assert_eq!(generate_request_id(&seeds), "1700000000000_0999");
    }

    #[test]
    fn os_profile_only_knows_four_keys() {
        assert_eq!(os_profile(Some("linux")).os, "linux");
        assert_eq!(os_profile(Some("iphone")).os, "iPhone OS");
        // `iPhone OS` 是写回 cookie 的值，不是查表的键 —— 查不到就回落 pc。
        assert_eq!(os_profile(Some("iPhone OS")).os, "pc");
        assert_eq!(os_profile(None).os, "pc");
    }

    #[test]
    fn processed_cookie_keeps_undefined_as_a_placeholder() {
        let cookie = json!({ "MUSIC_U": "token" });
        let processed = process_cookie_object(&cookie, "/api/song/detail", &seeds());
        assert_eq!(processed.get("deviceId"), None);
        assert!(processed.to_header_string().contains("deviceId=undefined"));
        // uri 不含 login → NMTID 出现。
        assert_eq!(
            processed.get("NMTID"),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        // MUSIC_U 存在时不会补 MUSIC_A。
        assert_eq!(processed.get("MUSIC_A"), None);
    }

    #[test]
    fn nnid_uses_the_freshly_generated_nuid() {
        // cookie 里有 nuid 但没有 nnid：JS 会用**新生成**的 nuid 拼 nnid，两处不一致。
        let cookie = json!({ "_ntes_nuid": "existing" });
        let processed = process_cookie_object(&cookie, "/api/song/detail", &seeds());
        assert_eq!(processed.get("_ntes_nuid"), Some("existing"));
        assert_eq!(
            processed.get("_ntes_nnid"),
            Some(format!("{},1700000000000", "aa".repeat(32)).as_str())
        );
    }

    #[test]
    fn anonymous_token_fills_music_a_when_signed_out() {
        let mut seeds = seeds();
        seeds.anonymous_token = "anon".to_string();
        let processed = process_cookie_object(&json!({}), "/api/song/detail", &seeds);
        assert_eq!(processed.get("MUSIC_A"), Some("anon"));
    }

    #[test]
    fn eapi_headers_have_a_stable_order() {
        let options = RequestOptions {
            cookie: json!({ "MUSIC_U": "token", "__csrf": "csrf" }),
            ..Default::default()
        };
        let built = build_request(
            "/api/cloudsearch/pc",
            &json!({ "s": "abc" }),
            &options,
            &seeds(),
            &NeteaseConfig::default(),
        );
        assert_eq!(built.crypto, "eapi");
        assert_eq!(
            built.url,
            "https://interface.music.163.com/eapi/cloudsearch/pc"
        );
        let names: Vec<&str> = built.headers.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(names, vec!["Cookie", "User-Agent"]);
        assert!(built.payload["header"]["requestId"]
            .as_str()
            .unwrap()
            .ends_with("_0500"));
        assert!(built.payload["header"].get("deviceId").is_none());
        assert!(built.body.starts_with("params="));
    }

    #[test]
    fn weapi_prefixes_the_path_and_sets_referer() {
        let options = RequestOptions {
            crypto: "weapi".to_string(),
            cookie: json!({ "__csrf": "csrf" }),
            ..Default::default()
        };
        let built = build_request(
            "/api/cloudsearch/pc",
            &json!({ "s": "abc" }),
            &options,
            &seeds(),
            &NeteaseConfig::default(),
        );
        assert_eq!(built.url, "https://music.163.com/weapi/cloudsearch/pc");
        assert_eq!(built.payload["csrf_token"], "csrf");
        let referer = built
            .headers
            .iter()
            .find(|(key, _)| key == "Referer")
            .unwrap();
        assert_eq!(referer.1, "https://music.163.com");
        assert!(built.body.contains("&encSecKey="));
    }

    #[test]
    fn api_mode_sends_plain_json_as_form_body() {
        let options = RequestOptions {
            crypto: "api".to_string(),
            cookie: json!({}),
            ..Default::default()
        };
        let built = build_request(
            "/api/song/detail",
            &json!({ "ids": "[1,2]" }),
            &options,
            &seeds(),
            &NeteaseConfig::default(),
        );
        assert_eq!(built.url, "https://interface.music.163.com/api/song/detail");
        assert_eq!(built.body, "ids=%5B1%2C2%5D&e_r=false");
    }

    #[test]
    fn custom_domain_overrides_both_bases() {
        let options = RequestOptions {
            crypto: "eapi".to_string(),
            domain: "http://127.0.0.1:9999".to_string(),
            ..Default::default()
        };
        let built = build_request(
            "/api/cloudsearch/pc",
            &json!({}),
            &options,
            &seeds(),
            &NeteaseConfig::default(),
        );
        assert_eq!(built.url, "http://127.0.0.1:9999/eapi/cloudsearch/pc");
    }
}
