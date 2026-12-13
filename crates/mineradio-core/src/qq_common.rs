//! `server/server.js` 的 **QQ 纯函数层**：cookie 解析与解码、播放限制、歌单/歌曲映射、
//! 搜索签名、会员状态合并、歌词解码、音源探测头。
//!
//! 网络编排（`qqMusicRequest` / `fetchQQVipStatus` / `handleQQ*`）留在宿主；
//! 这里只放「同样输入必然同样输出」的部分。
//!
//! ## 七个照 Rust 直觉写就必错的地方
//!
//! 1. **`decodeQQCookieValue` 是「多候选 + 打分」而不是一次解码**：它把原文、hex 解、
//!    `decodeURIComponent` 解、GB18030 解、UTF-8 解、`\uXXXX` 反转义、latin1 复原
//!    全部塞进候选表，再用一个惩罚分挑最低的那个。少了任何一支，某些用户的昵称就会变乱码。
//! 2. **`decodeURIComponent` 是严格的**：一个非法 `%` 序列会让**整个候选**被丢弃
//!    （try/catch 吞掉），而后面那段手写的百分号字节收集是宽松的。两者不能合并。
//! 3. **百分号字节收集按 UTF-16 码元迭代**：emoji 会被拆成两个孤立代理，各自
//!    `Buffer.from(text,'utf8')` 得到 U+FFFD 的 3 字节 —— 与按字符迭代结果不同。
//! 4. **打分里中文是减分项**（`-2/字`），长度最多算 80 个字**符**（UTF-16 码元）。
//! 5. **`sort` 是稳定排序**：分数相同的候选保持「先解出来的优先」，所以
//!    `a+b+c` 会赢过 `a b c`（两者分数一样）。
//! 6. **`text.length` 是 UTF-16 码元数**，不是字节也不是字符。
//! 7. **`Buffer.from(str,'latin1')` 按码元截断低 8 位**：对 BMP 外字符会把代理对
//!    拆成两个 byte，不是取码点低字节。
//!
//! 录制见 `scripts/record-qq-common.js`（264 条）。

use base64::Engine as _;
use regex::Regex;
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};

use crate::js::{
    first_populated_object, is_js_whitespace, js_len, js_number, js_object_keys, js_string,
    js_trim, js_truthy, num,
};
use crate::qq_vip::{
    normalize_qq_vip_payload, qq_vip_entitlement_rights, NormalizeOptions, QqVipStatus,
};
use crate::server_common::playback_restriction;

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// `String(x || '')`：假值一律空串。
fn text_or_empty(value: &Value) -> String {
    if js_truthy(value) {
        js_string(value)
    } else {
        String::new()
    }
}

fn text_field(source: &Value, key: &str) -> String {
    field(source, key).map(text_or_empty).unwrap_or_default()
}

/// `a || b || … || ''`：返回第一个真值的字符串化结果。
fn text_chain(source: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
        .map(js_string)
        .unwrap_or_default()
}

/// `a || b || … || ''`：返回第一个真值的**原值**。
fn value_chain(source: &Value, keys: &[&str]) -> Value {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()))
}

/// `a || b || … || fallback`。
fn value_chain_or(source: &Value, keys: &[&str], fallback: Value) -> Value {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
        .cloned()
        .unwrap_or(fallback)
}

// ------------------------------------------------ cookie 解析

/// `parseCookieString(cookieText)`：按 `;` 切段，每段取第一个 `=`。
pub fn parse_cookie_string(cookie_text: &Value) -> Value {
    let raw = text_or_empty(cookie_text);
    let mut out = Map::new();
    for part in raw.split(';') {
        let item = js_trim(part);
        if item.is_empty() {
            continue;
        }
        // `idx <= 0` 直接丢：开头就是 `=` 的段不算键值对。
        let Some(index) = item.find('=') else {
            continue;
        };
        if index == 0 {
            continue;
        }
        let key = js_trim(&item[..index]);
        let value = js_trim(&item[index + 1..]);
        if !key.is_empty() {
            out.insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    Value::Object(out)
}

/// `serializeCookieObject(obj)`：跳过 `null` 与空串，键序按 JS 的枚举顺序。
pub fn serialize_cookie_object(obj: &Value) -> String {
    let mut pieces = Vec::new();
    for key in js_object_keys(obj) {
        let Some(value) = field(obj, &key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let text = js_string(value);
        if text.is_empty() {
            continue;
        }
        pieces.push(format!("{key}={text}"));
    }
    pieces.join("; ")
}

/// `qqCookieObject()`：把模块级 cookie 串解析成对象。宿主传原始串即可。
pub fn qq_cookie_object(cookie_text: &Value) -> Value {
    parse_cookie_string(cookie_text)
}

/// `normalizeQQUin(raw)`：只留数字，去掉前导零；**全是零时保留原样**。
pub fn normalize_qq_uin(raw: &Value) -> String {
    let digits: String = text_or_empty(raw)
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect();
    let stripped = digits.trim_start_matches('0');
    if stripped.is_empty() {
        digits
    } else {
        stripped.to_string()
    }
}

fn cookie_object_or_empty(obj: &Value) -> &Value {
    if js_truthy(obj) {
        obj
    } else {
        &Value::Null
    }
}

/// `qqCookieUin(obj)`。宿主传**已解析**的 cookie 对象；传 `null` 等价于空 cookie。
pub fn qq_cookie_uin(obj: &Value) -> String {
    let obj = cookie_object_or_empty(obj);
    let is_wechat = field(obj, "wxopenid").map(js_truthy).unwrap_or(false)
        || js_number(field(obj, "login_type").unwrap_or(&Value::Null)) == 2.0;
    let raw = if is_wechat {
        value_chain(obj, &["wxuin", "uin", "p_uin"])
    } else {
        value_chain(obj, &["uin", "qqmusic_uin", "wxuin", "p_uin"])
    };
    normalize_qq_uin(&raw)
}

/// `qqCookieMusicKey(obj)`。
pub fn qq_cookie_music_key(obj: &Value) -> String {
    let obj = cookie_object_or_empty(obj);
    text_chain(
        obj,
        &[
            "qm_keyst",
            "qqmusic_key",
            "music_key",
            "p_skey",
            "skey",
            "psrf_qqaccess_token",
            "psrf_qqrefresh_token",
            "wxrefresh_token",
            "wxskey",
        ],
    )
}

/// `qqCookiePlaybackKey(obj)`：比 [`qq_cookie_music_key`] 少几个兜底键。
pub fn qq_cookie_playback_key(obj: &Value) -> String {
    let obj = cookie_object_or_empty(obj);
    text_chain(obj, &["qm_keyst", "qqmusic_key", "music_key", "wxskey"])
}

/// 按 UTF-16 码元走一遍 `Buffer.from(str, 'latin1')`：孤立代理给 U+FFFD 的三字节。
fn latin1_bytes(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for unit in text.encode_utf16() {
        out.push((unit & 0xff) as u8);
    }
    out
}

fn is_hex_pair(text: &str) -> bool {
    text.len() == 2 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// `decodeURIComponent`：严格模式，任何非法序列返回 `None`（对应 JS 的 throw）。
fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hex = &text[index + 1..index + 3];
            if !is_hex_pair(hex) {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
            continue;
        }
        let ch = text[index..].chars().next()?;
        let mut buffer = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
        index += ch.len_utf8();
    }
    String::from_utf8(out).ok()
}

/// 打分越高越差。分数相同时靠稳定排序保留先解出来的那个。
fn decode_score(text: &str) -> f64 {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return 1e9;
    }
    let mut score = 0.0;
    let chars: Vec<char> = trimmed.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\u{FFFD}' {
            score += 80.0;
        }
        if ch == '%' && index + 2 < chars.len() {
            let pair: String = chars[index + 1..index + 3].iter().collect();
            if is_hex_pair(&pair) {
                score += 10.0;
                index += 2;
            }
        }
        if ch == '\\' && index + 5 < chars.len() && chars[index + 1] == 'u' {
            let pair: String = chars[index + 2..index + 6].iter().collect();
            if is_hex_pair(&pair[..2]) && is_hex_pair(&pair[2..]) {
                score += 8.0;
            }
        }
        if ch == 'Ã' || ch == 'Â' {
            score += 34.0;
        }
        if ('\u{80}'..='\u{9f}').contains(&ch) {
            score += 42.0;
        }
        if ('\u{00}'..='\u{08}').contains(&ch)
            || ('\u{0e}'..='\u{1f}').contains(&ch)
            || ch == '\u{7f}'
        {
            score += 50.0;
        }
        if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            score -= 2.0;
        }
        index += 1;
    }
    score + (js_len(trimmed).min(80) as f64) * 0.02
}

/// `/[ÃÂ]|[\u00c0-\u00ff][\u0080-\u00bf]/`
fn looks_latin1_mangled(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    for (index, ch) in chars.iter().enumerate() {
        if *ch == 'Ã' || *ch == 'Â' {
            return true;
        }
        if ('\u{c0}'..='\u{ff}').contains(ch)
            && chars
                .get(index + 1)
                .map(|next| ('\u{80}'..='\u{bf}').contains(next))
                .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// `JSON.parse('"' + escaped + '"')`：先把 `\` 与 `"` 转义，再把 `\\u` 还原成 `\u`。
fn unescape_backslash_u(item: &str) -> Option<String> {
    let mut escaped = String::with_capacity(item.len() + 8);
    for ch in item.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            other => escaped.push(other),
        }
    }
    let restored = escaped.replace("\\\\u", "\\u");
    serde_json::from_str::<String>(&format!("\"{restored}\"")).ok()
}

fn push_trimmed(candidates: &mut Vec<String>, text: String) {
    candidates.push(js_trim(&text).to_string());
}

/// `decodeQQCookieValue(value)`：多候选 + 打分挑最优。
pub fn decode_qq_cookie_value(value: &Value) -> String {
    let raw = js_trim(&text_or_empty(value)).to_string();
    if raw.is_empty() {
        return String::new();
    }
    let mut candidates: Vec<String> = vec![raw.clone()];

    // hex 解：只认「两位一组、至少两组」，且解出来必须含非可打印 ASCII 才收。
    let looks_hex = raw.len() >= 4
        && raw.len().is_multiple_of(2)
        && raw.bytes().all(|byte| byte.is_ascii_hexdigit());
    if looks_hex {
        let bytes: Vec<u8> = (0..raw.len() / 2)
            .map(|index| u8::from_str_radix(&raw[index * 2..index * 2 + 2], 16).unwrap_or_default())
            .collect();
        let decoded = String::from_utf8_lossy(&bytes).to_string();
        let trimmed = js_trim(&decoded).to_string();
        if !trimmed.is_empty()
            && decoded
                .chars()
                .any(|ch| !('\u{20}'..='\u{7e}').contains(&ch))
        {
            candidates.push(trimmed);
        }
    }

    let plus_safe = raw.replace('+', "%20");
    if let Some(decoded) = decode_uri_component(&plus_safe) {
        push_trimmed(&mut candidates, decoded);
    }

    // 宽松的百分号字节收集（与上面严格解码互不复用）。
    let mut percent_bytes: Vec<u8> = Vec::new();
    let mut has_percent_bytes = false;
    let units: Vec<u16> = plus_safe.encode_utf16().collect();
    let mut index = 0;
    while index < units.len() {
        let ch = units[index];
        if ch == u16::from(b'%') && index + 2 < units.len() {
            let pair: String = [units[index + 1], units[index + 2]]
                .iter()
                .map(|unit| char::from_u32(u32::from(*unit)).unwrap_or('\u{FFFD}'))
                .collect();
            if is_hex_pair(&pair) {
                percent_bytes.push(u8::from_str_radix(&pair, 16).unwrap_or_default());
                has_percent_bytes = true;
                index += 3;
                continue;
            }
        }
        let text = if ch == u16::from(b'+') { " " } else { "" };
        if text.is_empty() {
            match char::from_u32(u32::from(ch)) {
                Some(decoded) => {
                    let mut buffer = [0u8; 4];
                    percent_bytes.extend_from_slice(decoded.encode_utf8(&mut buffer).as_bytes());
                }
                None => percent_bytes.extend_from_slice("\u{FFFD}".as_bytes()),
            }
        } else {
            percent_bytes.push(b' ');
        }
        index += 1;
    }
    if has_percent_bytes && !percent_bytes.is_empty() {
        let (gbk, _, _) = encoding_rs::GB18030.decode(&percent_bytes);
        push_trimmed(&mut candidates, gbk.into_owned());
        push_trimmed(
            &mut candidates,
            String::from_utf8_lossy(&percent_bytes).to_string(),
        );
    }

    // 对已有候选再派生两条：`\uXXXX` 反转义、latin1 复原。快照遍历，push 不影响本轮。
    let snapshot = candidates.clone();
    for item in snapshot {
        if item.is_empty() {
            continue;
        }
        if item.contains("\\u") {
            if let Some(decoded) = unescape_backslash_u(&item) {
                push_trimmed(&mut candidates, decoded);
            }
        }
        if looks_latin1_mangled(&item) {
            let bytes = latin1_bytes(&item);
            push_trimmed(&mut candidates, String::from_utf8_lossy(&bytes).to_string());
        }
    }

    let filtered: Vec<String> = candidates
        .into_iter()
        .filter(|item| !item.is_empty())
        .collect();
    if filtered.is_empty() {
        return String::new();
    }
    let mut best = 0usize;
    let mut best_score = decode_score(&filtered[0]);
    for (index, item) in filtered.iter().enumerate().skip(1) {
        let score = decode_score(item);
        // 稳定排序：严格更小才换人。
        if score < best_score {
            best_score = score;
            best = index;
        }
    }
    js_trim(&filtered[best]).to_string()
}

/// `qqCookieNickname(obj, uin)`。
pub fn qq_cookie_nickname(obj: &Value, uin: &Value) -> String {
    let obj = cookie_object_or_empty(obj);
    let explicit = if js_truthy(uin) {
        normalize_qq_uin(uin)
    } else {
        String::new()
    };
    let uin = if explicit.is_empty() {
        qq_cookie_uin(obj)
    } else {
        explicit
    };
    let padded = if uin.is_empty() {
        String::new()
    } else {
        format!("0{uin}")
    };
    let mut keys: Vec<String> = Vec::new();
    if !uin.is_empty() {
        keys.push(format!("ptnick_{uin}"));
    }
    if !padded.is_empty() {
        keys.push(format!("ptnick_{padded}"));
    }
    for key in ["ptnick", "nick", "nickname", "qq_nickname"] {
        keys.push(key.to_string());
    }
    for key in keys {
        if let Some(value) = field(obj, &key).filter(|item| js_truthy(item)) {
            let nick = decode_qq_cookie_value(value);
            if !nick.is_empty() {
                return nick;
            }
        }
    }
    for key in js_object_keys(obj) {
        if key.to_lowercase().starts_with("ptnick_") {
            if let Some(value) = field(obj, &key).filter(|item| js_truthy(item)) {
                return decode_qq_cookie_value(value);
            }
        }
    }
    String::new()
}

/// `qqCookieAvatar(obj, uin)`：优先 cookie 里的头像，否则按 uin 造 qlogo 地址。
pub fn qq_cookie_avatar(obj: &Value, uin: &Value) -> String {
    let obj = cookie_object_or_empty(obj);
    let direct = value_chain(obj, &["qqmusic_avatar", "avatar", "avatarUrl", "headpic"]);
    if js_truthy(&direct) {
        return decode_qq_cookie_value(&direct);
    }
    let explicit = if js_truthy(uin) {
        normalize_qq_uin(uin)
    } else {
        String::new()
    };
    let uin = if explicit.is_empty() {
        qq_cookie_uin(obj)
    } else {
        explicit
    };
    if uin.is_empty() {
        return String::new();
    }
    format!(
        "https://q1.qlogo.cn/g?b=qq&nk={}&s=100",
        crate::js::encode_uri_component(&uin)
    )
}

/// `normalizeQQCookieInput(cookieText)`：把微信/cookie 里的 uin 统一到 `uin` 键。
pub fn normalize_qq_cookie_input(cookie_text: &Value) -> String {
    let parsed = parse_cookie_string(cookie_text);
    let mut obj = match parsed {
        Value::Object(map) => map,
        other => {
            return serialize_cookie_object(&other);
        }
    };
    let is_wechat = field(&Value::Object(obj.clone()), "wxopenid")
        .map(js_truthy)
        .unwrap_or(false)
        || js_number(field(&Value::Object(obj.clone()), "login_type").unwrap_or(&Value::Null))
            == 2.0;
    if is_wechat {
        if let Some(wxuin) = obj.get("wxuin").cloned().filter(js_truthy) {
            obj.insert("uin".to_string(), wxuin);
        }
    }
    let has_uin = obj.get("uin").map(js_truthy).unwrap_or(false);
    if !has_uin {
        let candidate = obj
            .get("qqmusic_uin")
            .cloned()
            .filter(js_truthy)
            .or_else(|| obj.get("p_uin").cloned().filter(js_truthy));
        if let Some(value) = candidate {
            obj.insert("uin".to_string(), value);
        }
    }
    if let Some(uin) = obj.get("uin").cloned().filter(js_truthy) {
        obj.insert("uin".to_string(), Value::String(normalize_qq_uin(&uin)));
    }
    serialize_cookie_object(&Value::Object(obj))
}

// ------------------------------------------------ 播放限制

/// `classifyQQPlaybackRestriction(info, session)`。
pub fn classify_qq_restriction(info: &Value, session: &Value) -> Value {
    let has_session = if session.is_object() {
        field(session, "hasSession").map(js_truthy).unwrap_or(false)
    } else {
        js_truthy(session)
    };
    let has_playback_key = if session.is_object() {
        field(session, "hasPlaybackKey")
            .map(js_truthy)
            .unwrap_or(false)
    } else {
        has_session
    };
    let raw_message = {
        let picked = field(info, "msg")
            .filter(|item| js_truthy(item))
            .or_else(|| field(info, "tips").filter(|item| js_truthy(item)))
            .or_else(|| field(info, "errmsg").filter(|item| js_truthy(item)))
            .or_else(|| field(info, "message").filter(|item| js_truthy(item)));
        js_trim(&picked.map(js_string).unwrap_or_default()).to_string()
    };
    let code = {
        let raw = field(info, "result")
            .filter(|item| js_truthy(item))
            .or_else(|| field(info, "code").filter(|item| js_truthy(item)))
            .or_else(|| field(info, "errtype").filter(|item| js_truthy(item)));
        let value = raw.map(js_number).unwrap_or(0.0);
        if value.is_finite() {
            value
        } else {
            0.0
        }
    };
    let lower = raw_message.to_lowercase();

    let extra = |missing: bool| {
        let mut map = Map::new();
        map.insert("code".to_string(), num(code));
        map.insert("rawMessage".to_string(), Value::String(raw_message.clone()));
        if missing {
            map.insert("missingPlaybackKey".to_string(), Value::Bool(true));
        }
        Value::Object(map)
    };

    if !has_session {
        return playback_restriction(
            "qq",
            "login_required",
            "QQ 音乐需要登录或授权后才能获取播放地址",
            "login",
            &extra(false),
        );
    }
    if !has_playback_key && code == 104003.0 {
        return playback_restriction(
            "qq",
            "login_required",
            "QQ 音乐当前只拿到了网页登录状态，还缺少播放授权，请重新打开官方 QQ 音乐登录窗口完成授权",
            "login",
            &extra(true),
        );
    }
    if code == 104003.0 {
        return playback_restriction(
            "qq",
            "copyright_unavailable",
            "QQ 音乐没有给当前版本返回播放地址，通常是版权、会员或官方版本限制，可以换一个搜索结果或切到网易云源",
            "switch_source",
            &extra(false),
        );
    }
    // `/vip|会员|付费|购买|数字专辑|专辑|pay/.test(lower + rawMsg)` —— 拼的是小写 + 原文。
    let haystack = format!("{lower}{raw_message}");
    if haystack.contains("vip")
        || haystack.contains("会员")
        || haystack.contains("付费")
        || haystack.contains("购买")
        || haystack.contains("数字专辑")
        || haystack.contains("专辑")
        || haystack.contains("pay")
    {
        return playback_restriction(
            "qq",
            "paid_required",
            "QQ 音乐歌曲需要会员、购买或数字专辑权限",
            "upgrade",
            &extra(false),
        );
    }
    if code != 0.0 {
        let message = if raw_message.is_empty() {
            "QQ 音乐版权暂不可播或仅官方客户端可播"
        } else {
            raw_message.as_str()
        };
        return playback_restriction(
            "qq",
            "copyright_unavailable",
            message,
            "switch_source",
            &extra(false),
        );
    }
    playback_restriction(
        "qq",
        "url_unavailable",
        "QQ 音乐没有返回播放地址，可能受版权、会员或官方客户端限制",
        "switch_source",
        &extra(false),
    )
}

/// `truthyQQPlaybackHint(value)`。
pub fn truthy_qq_playback_hint(value: &Value) -> bool {
    let text = if value.is_null() {
        String::new()
    } else {
        js_string(value)
    };
    let text = js_trim(&text).to_lowercase();
    matches!(value, Value::Bool(true))
        || text == "1"
        || text == "true"
        || text == "yes"
        || text == "vip"
}

/// `qqPlaybackMemberHints(hints)`。
pub fn qq_playback_member_hints(hints: &Value) -> bool {
    let source = if js_truthy(hints) {
        hints
    } else {
        &Value::Null
    };
    let fee = {
        let raw = field(source, "fee")
            .filter(|item| js_truthy(item))
            .or_else(|| field(source, "Fee").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| num(0.0));
        let parsed = js_number(&raw);
        if parsed.is_finite() {
            parsed
        } else {
            0.0
        }
    };
    let privilege = {
        let raw = [
            "privilege",
            "Privilege",
            "mediaPrivilege",
            "media_privilege",
        ]
        .iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
        .cloned()
        .unwrap_or_else(|| num(0.0));
        let parsed = js_number(&raw);
        if parsed.is_finite() {
            parsed
        } else {
            0.0
        }
    };
    [
        "vipRequired",
        "needVip",
        "onlyVipPlayable",
        "only_vip_playable",
    ]
    .iter()
    .any(|key| {
        field(source, key)
            .map(truthy_qq_playback_hint)
            .unwrap_or(false)
    }) || fee > 0.0
        || privilege >= 9.0
}

/// `audioProbeMagic(buffer)`：按文件头判容器，判不出返回空串。
pub fn audio_probe_magic(bytes: &[u8]) -> &'static str {
    if bytes.is_empty() {
        return "";
    }
    if bytes.len() >= 3 && &bytes[0..3] == b"ID3" {
        return "mp3-id3";
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"fLaC" {
        return "flac";
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"OggS" {
        return "ogg";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return "wave";
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return "mp4";
    }
    let scan = (bytes.len() - 1).min(2048);
    for index in 0..scan {
        if bytes[index] == 0xff && (bytes[index + 1] & 0xe0) == 0xe0 {
            return "mpeg-frame";
        }
    }
    ""
}

// ------------------------------------------------ 歌单判定

pub const QQ_LIKED_PLAYLIST_ID: &str = "liked";
pub const QQ_LIKED_DIRID: f64 = 201.0;
pub const QQ_LIKED_PLAYLIST_NAME: &str = "QQ 音乐·我的喜欢";
pub const QQ_LIKED_PLAYLIST_COVER: &str = "https://y.gtimg.cn/mediastyle/global/img/cover_like.png";
pub const QQ_LIKED_AUTH_MESSAGE: &str =
    "QQ 音乐“我的喜欢”需要完整 QQ 音乐授权。请重新打开官方 QQ 音乐登录窗口，等待进入播放器页后再关闭。";

/// `isQQLikedPlaylistId(id)`。
pub fn is_qq_liked_playlist_id(id: &Value) -> bool {
    let value = js_trim(&text_or_empty(id)).to_lowercase();
    value == QQ_LIKED_PLAYLIST_ID
        || value == "qq-liked"
        || value == (QQ_LIKED_DIRID as i64).to_string()
}

/// `isQQFavoritePlaylist(pl)`：先看 id/dirid，再看去符号后的名字白名单。
pub fn is_qq_favorite_playlist(pl: &Value) -> bool {
    let id_liked = field(pl, "id")
        .map(is_qq_liked_playlist_id)
        .unwrap_or(false);
    let dirid_liked = js_number(field(pl, "dirid").unwrap_or(&Value::Null)) == QQ_LIKED_DIRID;
    if id_liked || dirid_liked {
        return true;
    }
    let name = {
        let raw = field(pl, "name")
            .filter(|item| js_truthy(item))
            .or_else(|| field(pl, "diss_name").filter(|item| js_truthy(item)));
        js_trim(&raw.map(js_string).unwrap_or_default()).to_string()
    };
    let normalized: String = name
        .chars()
        .filter(|ch| !matches!(ch, '·' | '•' | '・' | '_' | '-' | ' ') && !is_js_whitespace(*ch))
        .collect::<String>()
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "我喜欢"
            | "我的喜欢"
            | "喜欢的音乐"
            | "qq音乐我喜欢"
            | "qq音乐我的喜欢"
            | "qq音乐喜欢的音乐"
    )
}

/// `isQzoneBackgroundPlaylist(pl)`。
pub fn is_qzone_background_playlist(pl: &Value) -> bool {
    let name = field(pl, "name").map(text_or_empty).unwrap_or_default();
    let creator = field(pl, "creator").map(text_or_empty).unwrap_or_default();
    let haystack = format!("{name} {creator}").to_lowercase();
    haystack.contains("qzone") || haystack.contains("空间") || haystack.contains("背景音乐")
}

// ------------------------------------------------ 歌单 / 歌曲映射

/// `mapQQPlaylist(pl, kind)`。
pub fn map_qq_playlist(pl: &Value, kind: &str) -> Value {
    let source = if js_truthy(pl) { pl } else { &Value::Null };
    let dirid = value_chain(source, &["dirid", "dir_id"]);
    let liked = js_number(&dirid) == QQ_LIKED_DIRID || is_qq_favorite_playlist(source);
    let id = if liked {
        Value::from(QQ_LIKED_PLAYLIST_ID)
    } else {
        value_chain(source, &["dissid", "tid", "dirid", "id", "diss_id"])
    };
    let raw_name = value_chain(source, &["diss_name", "dissname", "name", "title"]);

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::from("qq"));
    out.insert("source".to_string(), Value::from("qq"));
    out.insert(
        "id".to_string(),
        Value::String(if js_truthy(&id) {
            js_string(&id)
        } else {
            String::new()
        }),
    );
    out.insert(
        "dirid".to_string(),
        Value::String(if js_truthy(&dirid) {
            js_string(&dirid)
        } else {
            String::new()
        }),
    );
    out.insert("virtual".to_string(), Value::Bool(liked));
    out.insert(
        "name".to_string(),
        if liked {
            Value::from(QQ_LIKED_PLAYLIST_NAME)
        } else {
            let decoded = decode_qq_cookie_value(&raw_name);
            if decoded.is_empty() {
                raw_name.clone()
            } else {
                Value::String(decoded)
            }
        },
    );
    out.insert(
        "cover".to_string(),
        if liked {
            Value::from(QQ_LIKED_PLAYLIST_COVER)
        } else {
            value_chain(source, &["diss_cover", "logo", "picurl", "cover"])
        },
    );
    out.insert(
        "trackCount".to_string(),
        value_chain_or(
            source,
            &["song_cnt", "songnum", "total_song_num", "song_count"],
            num(0.0),
        ),
    );
    out.insert(
        "playCount".to_string(),
        value_chain_or(
            source,
            &["listen_num", "listennum", "visitnum", "play_count"],
            num(0.0),
        ),
    );
    out.insert(
        "creator".to_string(),
        value_chain_or(
            source,
            &["hostname", "nick", "creator"],
            Value::from("QQ 音乐"),
        ),
    );
    out.insert("subscribed".to_string(), Value::Bool(kind == "collect"));
    out.insert(
        "specialType".to_string(),
        if liked { num(5.0) } else { num(0.0) },
    );
    out.insert("requiresPlaybackKey".to_string(), Value::Bool(false));
    Value::Object(out)
}

/// `qqAlbumCover(albumMid, size)`。
pub fn qq_album_cover(album_mid: &Value, size: &Value) -> String {
    let mid = text_or_empty(album_mid);
    if mid.is_empty() {
        return String::new();
    }
    let parsed = js_number(size);
    let px = if parsed.is_finite() && parsed != 0.0 {
        parsed
    } else {
        300.0
    };
    let px = num(px);
    format!(
        "https://y.qq.com/music/photo_new/T002R{}x{}M000{mid}.jpg?max_age=2592000",
        js_string(&px),
        js_string(&px)
    )
}

/// `qqSingerAvatar(singerMid, size)`。
pub fn qq_singer_avatar(singer_mid: &Value, size: &Value) -> String {
    let mid = text_or_empty(singer_mid);
    if mid.is_empty() {
        return String::new();
    }
    let parsed = js_number(size);
    let px = if parsed.is_finite() && parsed != 0.0 {
        parsed
    } else {
        300.0
    };
    let px = num(px);
    format!(
        "https://y.qq.com/music/photo_new/T001R{}x{}M000{mid}.jpg?max_age=2592000",
        js_string(&px),
        js_string(&px)
    )
}

/// `mapQQArtists(raw)`：name 为假值的条目丢掉；`id` / `mid` 缺失时不写键。
pub fn map_qq_artists(raw: &Value) -> Vec<Value> {
    let list = raw.as_array().cloned().unwrap_or_default();
    let mut out = Vec::with_capacity(list.len());
    for artist in list {
        let name = field(&artist, "name")
            .filter(|item| js_truthy(item))
            .or_else(|| field(&artist, "title").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new()));
        if !js_truthy(&name) {
            continue;
        }
        let mut entry = Map::new();
        if let Some(id) = field(&artist, "id") {
            entry.insert("id".to_string(), id.clone());
        }
        if let Some(mid) = field(&artist, "mid") {
            entry.insert("mid".to_string(), mid.clone());
        }
        entry.insert("name".to_string(), name);
        out.push(Value::Object(entry));
    }
    out
}

/// `mapQQSmartSong(item)`：搜索联想里的极简歌曲。
pub fn map_qq_smart_song(item: &Value) -> Value {
    let source = if js_truthy(item) { item } else { &Value::Null };
    let mid = value_chain(source, &["mid", "songmid", "id"]);
    let singer = text_field(source, "singer");
    let mut out = Map::new();
    out.insert("provider".to_string(), Value::from("qq"));
    out.insert("source".to_string(), Value::from("qq"));
    out.insert("type".to_string(), Value::from("qq"));
    out.insert("id".to_string(), mid.clone());
    out.insert("qqId".to_string(), value_chain(source, &["id", "docid"]));
    out.insert("mid".to_string(), mid.clone());
    out.insert("songmid".to_string(), mid);
    out.insert("name".to_string(), value_chain(source, &["name", "title"]));
    out.insert("artist".to_string(), Value::String(singer.clone()));
    out.insert(
        "artists".to_string(),
        if singer.is_empty() {
            Value::Array(Vec::new())
        } else {
            let mut artist = Map::new();
            artist.insert("name".to_string(), Value::String(singer));
            Value::Array(vec![Value::Object(artist)])
        },
    );
    out.insert("album".to_string(), Value::from(""));
    out.insert("cover".to_string(), Value::from(""));
    out.insert("duration".to_string(), num(0.0));
    out.insert("fee".to_string(), num(0.0));
    out.insert("playable".to_string(), Value::Bool(false));
    Value::Object(out)
}

fn qq_fee(track: &Value) -> Value {
    let paid = field(track, "pay")
        .and_then(|pay| field(pay, "pay_play"))
        .map(js_number)
        .unwrap_or(0.0);
    num(if paid.is_finite() && paid != 0.0 {
        1.0
    } else {
        0.0
    })
}

/// `mapQQTrack(track, fallback)`。
pub fn map_qq_track(track: &Value, fallback: &Value) -> Value {
    let track = if js_truthy(track) {
        track
    } else {
        &Value::Null
    };
    let fallback = if js_truthy(fallback) {
        fallback
    } else {
        &Value::Null
    };
    let album = field(track, "album")
        .filter(|item| js_truthy(item))
        .unwrap_or(&Value::Null);
    let artists = map_qq_artists(field(track, "singer").unwrap_or(&Value::Null));
    let mid = {
        let raw = field(track, "mid")
            .filter(|item| js_truthy(item))
            .or_else(|| field(fallback, "mid").filter(|item| js_truthy(item)))
            .or_else(|| field(fallback, "songmid").filter(|item| js_truthy(item)));
        raw.cloned().unwrap_or_else(|| Value::String(String::new()))
    };
    let album_mid = {
        let raw = field(album, "mid")
            .filter(|item| js_truthy(item))
            .or_else(|| field(album, "pmid").filter(|item| js_truthy(item)));
        raw.cloned().unwrap_or_else(|| Value::String(String::new()))
    };
    let media_mid = field(track, "file")
        .filter(|item| js_truthy(item))
        .and_then(|file| field(file, "media_mid").cloned());

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::from("qq"));
    out.insert("source".to_string(), Value::from("qq"));
    out.insert("type".to_string(), Value::from("qq"));
    out.insert("id".to_string(), mid.clone());
    out.insert("qqId".to_string(), {
        let raw = field(track, "id")
            .filter(|item| js_truthy(item))
            .or_else(|| field(fallback, "qqId").filter(|item| js_truthy(item)))
            .or_else(|| field(fallback, "id").filter(|item| js_truthy(item)));
        raw.cloned().unwrap_or_else(|| Value::String(String::new()))
    });
    out.insert("mid".to_string(), mid.clone());
    out.insert("songmid".to_string(), mid);
    if let Some(value) = media_mid {
        out.insert("mediaMid".to_string(), value);
    }
    out.insert(
        "name".to_string(),
        value_chain(track, &["name", "title"]).if_empty_then(|| value_chain(fallback, &["name"])),
    );
    let artist_joined = artists
        .iter()
        .map(|item| js_string(field(item, "name").unwrap_or(&Value::Null)))
        .collect::<Vec<_>>()
        .join(" / ");
    out.insert(
        "artist".to_string(),
        if artist_joined.is_empty() {
            value_chain(fallback, &["artist"])
        } else {
            Value::String(artist_joined)
        },
    );
    out.insert(
        "artists".to_string(),
        if artists.is_empty() {
            field(fallback, "artists")
                .filter(|item| js_truthy(item))
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new()))
        } else {
            Value::Array(artists.clone())
        },
    );
    if let Some(first) = artists.first() {
        let picked = field(first, "id")
            .filter(|item| js_truthy(item))
            .or_else(|| field(first, "mid"))
            .cloned();
        if let Some(value) = picked {
            out.insert("artistId".to_string(), value);
        }
        if let Some(mid_value) = field(first, "mid") {
            out.insert("artistMid".to_string(), mid_value.clone());
        }
    }
    out.insert("album".to_string(), {
        let raw = value_chain(album, &["name", "title"]);
        if js_truthy(&raw) {
            raw
        } else {
            value_chain(fallback, &["album"])
        }
    });
    out.insert("albumMid".to_string(), album_mid.clone());
    let cover = qq_album_cover(&album_mid, &num(300.0));
    out.insert(
        "cover".to_string(),
        if cover.is_empty() {
            value_chain(fallback, &["cover"])
        } else {
            Value::String(cover)
        },
    );
    let interval = js_number(field(track, "interval").unwrap_or(&Value::Null));
    out.insert(
        "duration".to_string(),
        num(if interval.is_finite() { interval } else { 0.0 } * 1000.0),
    );
    out.insert("fee".to_string(), qq_fee(track));
    out.insert("playable".to_string(), Value::Bool(false));
    Value::Object(out)
}

/// 小工具：值为空时换一个。
trait IfEmptyThen {
    fn if_empty_then(self, other: impl FnOnce() -> Value) -> Value;
}

impl IfEmptyThen for Value {
    fn if_empty_then(self, other: impl FnOnce() -> Value) -> Value {
        if js_truthy(&self) {
            self
        } else {
            other()
        }
    }
}

/// `mapQQPlaylistTrack(raw)`。
pub fn map_qq_playlist_track(raw: &Value) -> Value {
    let source = if js_truthy(raw) { raw } else { &Value::Null };
    let direct = field(source, "songid").map(js_truthy).unwrap_or(false)
        || field(source, "songmid").map(js_truthy).unwrap_or(false)
        || field(source, "mid").map(js_truthy).unwrap_or(false)
        || field(source, "name").map(js_truthy).unwrap_or(false);
    let track = if direct {
        source.clone()
    } else {
        field(source, "track_info")
            .filter(|item| js_truthy(item))
            .or_else(|| field(source, "songInfo").filter(|item| js_truthy(item)))
            .or_else(|| field(source, "songinfo").filter(|item| js_truthy(item)))
            .or_else(|| field(source, "song").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()))
    };
    let album = field(&track, "album")
        .filter(|item| js_truthy(item))
        .unwrap_or(&Value::Null);
    let artists = map_qq_artists(field(&track, "singer").unwrap_or(&Value::Null));
    let mid = text_chain(&track, &["mid", "songmid"])
        .if_empty(|| text_chain(source, &["mid", "songmid"]));
    let album_mid = text_chain(album, &["mid"])
        .if_empty(|| text_chain(&track, &["albummid"]))
        .if_empty(|| text_chain(source, &["albummid"]));
    let id = if mid.is_empty() {
        let raw_id = value_chain(&track, &["id", "songid"]);
        if js_truthy(&raw_id) {
            js_string(&raw_id)
        } else {
            let source_id = value_chain(source, &["id", "songid"]);
            if js_truthy(&source_id) {
                js_string(&source_id)
            } else {
                String::new()
            }
        }
    } else {
        mid.clone()
    };

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::from("qq"));
    out.insert("source".to_string(), Value::from("qq"));
    out.insert("type".to_string(), Value::from("qq"));
    out.insert("id".to_string(), Value::String(id));
    out.insert(
        "qqId".to_string(),
        value_chain(&track, &["id", "songid"])
            .if_empty_then(|| value_chain(source, &["id", "songid"])),
    );
    out.insert("mid".to_string(), Value::String(mid.clone()));
    out.insert("songmid".to_string(), Value::String(mid));
    out.insert(
        "mediaMid".to_string(),
        field(&track, "file")
            .filter(|item| js_truthy(item))
            .and_then(|file| field(file, "media_mid"))
            .cloned()
            .or_else(|| field(&track, "strMediaMid").cloned().filter(js_truthy))
            .or_else(|| field(&track, "media_mid").cloned().filter(js_truthy))
            .or_else(|| field(source, "strMediaMid").cloned().filter(js_truthy))
            .unwrap_or_else(|| Value::String(String::new())),
    );
    out.insert(
        "name".to_string(),
        value_chain(&track, &["name", "songname"])
            .if_empty_then(|| value_chain(source, &["songname"])),
    );
    let artist_joined = artists
        .iter()
        .map(|item| js_string(field(item, "name").unwrap_or(&Value::Null)))
        .collect::<Vec<_>>()
        .join(" / ");
    out.insert(
        "artist".to_string(),
        if artist_joined.is_empty() {
            let fallback = value_chain(&track, &["singername"]);
            if js_truthy(&fallback) {
                fallback
            } else {
                value_chain(source, &["singername"])
            }
        } else {
            Value::String(artist_joined)
        },
    );
    out.insert("artists".to_string(), Value::Array(artists.clone()));
    if let Some(first) = artists.first() {
        let picked = field(first, "id")
            .filter(|item| js_truthy(item))
            .or_else(|| field(first, "mid"))
            .cloned();
        if let Some(value) = picked {
            out.insert("artistId".to_string(), value);
        }
        if let Some(mid_value) = field(first, "mid") {
            out.insert("artistMid".to_string(), mid_value.clone());
        }
    }
    out.insert("album".to_string(), {
        let raw = value_chain(album, &["name", "title"]);
        if js_truthy(&raw) {
            raw
        } else {
            let track_name = value_chain(&track, &["albumname"]);
            if js_truthy(&track_name) {
                track_name
            } else {
                value_chain(source, &["albumname"])
            }
        }
    });
    out.insert("albumMid".to_string(), Value::String(album_mid.clone()));
    out.insert(
        "cover".to_string(),
        Value::String(qq_album_cover(&Value::String(album_mid), &num(300.0))),
    );
    let interval = js_number(
        field(&track, "interval")
            .filter(|item| js_truthy(item))
            .or_else(|| field(source, "interval"))
            .unwrap_or(&Value::Null),
    );
    out.insert(
        "duration".to_string(),
        num(if interval.is_finite() { interval } else { 0.0 } * 1000.0),
    );
    out.insert("fee".to_string(), qq_fee(&track));
    out.insert("playable".to_string(), Value::Bool(false));
    Value::Object(out)
}

trait IfEmptyStr {
    fn if_empty(self, other: impl FnOnce() -> String) -> String;
}

impl IfEmptyStr for String {
    fn if_empty(self, other: impl FnOnce() -> String) -> String {
        if self.is_empty() {
            other()
        } else {
            self
        }
    }
}

/// `mapQQComment(raw)`。
pub fn map_qq_comment(raw: &Value) -> Value {
    let source = if js_truthy(raw) { raw } else { &Value::Null };
    let user = field(source, "user")
        .filter(|item| js_truthy(item))
        .or_else(|| field(source, "uin").filter(|item| js_truthy(item)))
        .unwrap_or(&Value::Null);
    let nickname = {
        let picked = field(source, "nick")
            .filter(|item| js_truthy(item))
            .or_else(|| field(source, "nickname").filter(|item| js_truthy(item)))
            .or_else(|| field(source, "encrypt_uin").filter(|item| js_truthy(item)))
            .or_else(|| field(user, "nick").filter(|item| js_truthy(item)))
            .or_else(|| field(user, "nickname").filter(|item| js_truthy(item)))
            .or_else(|| field(user, "name").filter(|item| js_truthy(item)));
        picked
            .cloned()
            .unwrap_or_else(|| Value::from("QQ 音乐用户"))
    };
    let avatar = value_chain(source, &["avatarurl", "avatar"])
        .into_iter_string()
        .or_else(|| {
            let picked = value_chain(user, &["avatarurl", "avatar"]);
            if js_truthy(&picked) {
                Some(js_string(&picked))
            } else {
                None
            }
        })
        .unwrap_or_default();
    let time_raw = {
        let picked = field(source, "time")
            .filter(|item| js_truthy(item))
            .or_else(|| field(source, "commenttime").filter(|item| js_truthy(item)))
            .or_else(|| field(source, "createTime").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| num(0.0));
        let parsed = js_number(&picked);
        if parsed.is_finite() {
            parsed
        } else {
            0.0
        }
    };
    let time = if time_raw != 0.0 && time_raw < 10_000_000_000.0 {
        time_raw * 1000.0
    } else {
        time_raw
    };

    let mut user_out = Map::new();
    user_out.insert(
        "id".to_string(),
        value_chain(source, &["encrypt_uin", "uin"]).if_empty_then(|| value_chain(user, &["uin"])),
    );
    user_out.insert("nickname".to_string(), nickname);
    user_out.insert("avatar".to_string(), Value::String(avatar));

    let mut out = Map::new();
    out.insert(
        "id".to_string(),
        value_chain(source, &["commentid", "commentId", "id"]),
    );
    out.insert(
        "content".to_string(),
        value_chain(source, &["rootcommentcontent", "content", "comment"]),
    );
    out.insert("likedCount".to_string(), {
        let raw = value_chain(source, &["praisenum", "praise_num", "likedCount"]);
        let parsed = js_number(&raw);
        num(if parsed.is_finite() { parsed } else { 0.0 })
    });
    out.insert("time".to_string(), num(time));
    out.insert("user".to_string(), Value::Object(user_out));
    Value::Object(out)
}

trait IntoIterString {
    fn into_iter_string(self) -> Option<String>;
}

impl IntoIterString for Value {
    fn into_iter_string(self) -> Option<String> {
        if js_truthy(&self) {
            Some(js_string(&self))
        } else {
            None
        }
    }
}

/// `normalizeQQProfile(body, cookieObj)`。`has_cookie` 对应模块级 `!!qqCookie`。
pub fn normalize_qq_profile(body: &Value, cookie: &Value, has_cookie: bool, now_ms: i64) -> Value {
    let cookie = cookie_object_or_empty(cookie);
    let uin = qq_cookie_uin(cookie);
    let data = field(body, "data")
        .filter(|item| js_truthy(item))
        .or_else(|| field(body, "profile").filter(|item| js_truthy(item)))
        .or_else(|| field(body, "creator").filter(|item| js_truthy(item)))
        .or_else(|| field(body, "result").filter(|item| js_truthy(item)))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let creator = field(&data, "creator")
        .filter(|item| js_truthy(item))
        .or_else(|| field(&data, "user").filter(|item| js_truthy(item)))
        .or_else(|| field(&data, "profile").filter(|item| js_truthy(item)))
        .cloned()
        .unwrap_or_else(|| data.clone());
    let vip_info = first_populated_object(&Value::Array(vec![
        field(&data, "vipInfo").cloned().unwrap_or(Value::Null),
        field(&data, "vipinfo").cloned().unwrap_or(Value::Null),
        field(&data, "vip").cloned().unwrap_or(Value::Null),
        field(&creator, "vipInfo").cloned().unwrap_or(Value::Null),
        field(&creator, "vipinfo").cloned().unwrap_or(Value::Null),
    ]));

    let profile_nick = {
        let picked = field(&creator, "nick")
            .filter(|item| js_truthy(item))
            .or_else(|| field(&creator, "nickname").filter(|item| js_truthy(item)))
            .or_else(|| field(&creator, "name").filter(|item| js_truthy(item)))
            .or_else(|| field(&creator, "hostname").filter(|item| js_truthy(item)))
            .or_else(|| field(&creator, "title").filter(|item| js_truthy(item)));
        match picked {
            Some(value) => decode_qq_cookie_value(value),
            None => String::new(),
        }
    };
    let profile_avatar = value_chain(&creator, &["headpic", "avatar", "avatarUrl", "logo"]);
    let cookie_nick = qq_cookie_nickname(cookie, &Value::String(uin.clone()));
    let nick = if !profile_nick.is_empty() {
        profile_nick.clone()
    } else {
        cookie_nick.clone()
    };
    let avatar = if js_truthy(&profile_avatar) {
        js_string(&profile_avatar)
    } else {
        qq_cookie_avatar(cookie, &Value::String(uin.clone()))
    };

    let mut payload = Map::new();
    payload.insert("data".to_string(), data.clone());
    payload.insert("creator".to_string(), creator.clone());
    payload.insert("vipInfo".to_string(), vip_info);
    let vip = normalize_qq_vip_payload(
        &Value::Object(payload),
        Some(&Value::Object(Map::new())),
        &NormalizeOptions {
            now_ms,
            expected_uin: String::new(),
        },
    );

    let logged_in = !uin.is_empty() && !qq_cookie_music_key(cookie).is_empty();
    let playback_key_ready = !qq_cookie_playback_key(cookie).is_empty();
    let profile_source = if !profile_nick.is_empty() || js_truthy(&profile_avatar) {
        "qq-profile"
    } else if !cookie_nick.is_empty() || !avatar.is_empty() {
        "cookie"
    } else {
        "fallback"
    };

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::from("qq"));
    out.insert("loggedIn".to_string(), Value::Bool(logged_in));
    out.insert("preview".to_string(), Value::Bool(false));
    out.insert("userId".to_string(), Value::String(uin.clone()));
    out.insert(
        "nickname".to_string(),
        Value::String(if !nick.is_empty() {
            nick
        } else if !uin.is_empty() {
            format!("QQ {uin}")
        } else {
            "QQ 音乐".to_string()
        }),
    );
    out.insert("avatar".to_string(), Value::String(avatar));
    out.insert(
        "vipType".to_string(),
        vip.get("vipType").cloned().unwrap_or_else(|| num(0.0)),
    );
    out.insert(
        "svipType".to_string(),
        vip.get("svipType").cloned().unwrap_or_else(|| num(0.0)),
    );
    out.insert(
        "vipLevel".to_string(),
        vip.get("vipLevel")
            .cloned()
            .unwrap_or_else(|| Value::from("none")),
    );
    out.insert("isVip".to_string(), Value::Bool(vip.is_vip()));
    out.insert("isSvip".to_string(), Value::Bool(vip.is_svip()));
    out.insert(
        "vipLabel".to_string(),
        vip.get("vipLabel")
            .cloned()
            .unwrap_or_else(|| Value::from("无VIP")),
    );
    out.insert(
        "membershipKnown".to_string(),
        Value::Bool(vip.membership_known()),
    );
    out.insert("expiresAt".to_string(), {
        let raw = vip.get("expiresAt").cloned().unwrap_or_else(|| num(0.0));
        let parsed = js_number(&raw);
        num(if parsed.is_finite() { parsed } else { 0.0 })
    });
    out.insert("hasCookie".to_string(), Value::Bool(has_cookie));
    out.insert(
        "playbackKeyReady".to_string(),
        Value::Bool(playback_key_ready),
    );
    out.insert("profileSource".to_string(), Value::from(profile_source));
    out.insert(
        "vipSource".to_string(),
        Value::from(if vip.resolved() {
            "qq-profile-vip"
        } else {
            "profile"
        }),
    );
    Value::Object(out)
}

// ------------------------------------------------ 搜索签名

/// `normalizeQQSongId(id)`：只留数字；空就是 0。
pub fn normalize_qq_song_id(id: &Value) -> f64 {
    let digits: String = text_or_empty(id)
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        0.0
    } else {
        digits.parse::<f64>().unwrap_or(0.0)
    }
}

/// `qqSearchSign(text)`：sha1 后按固定下标取字，再异或一个 20 字节常量做 base64。
pub fn qq_search_sign(text: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let hash: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();

    // 越界下标给 `undefined`，`[..].join('')` 会把它变成**空串**（不是 `'0'`）——
    // part1 里第 40 位正好越界（hash 只有 40 个字符），所以它只有 7 个字符。
    let pick = |indexes: [usize; 8]| -> String {
        indexes
            .iter()
            .filter_map(|index| hash.as_bytes().get(*index).map(|byte| *byte as char))
            .collect()
    };
    let part1 = pick([23, 14, 6, 36, 16, 40, 7, 19]);
    let part2 = pick([16, 1, 32, 12, 19, 27, 8, 5]);

    const SCRAMBLE: [u8; 20] = [
        89, 39, 179, 150, 218, 82, 58, 252, 177, 52, 186, 123, 120, 64, 242, 133, 143, 161, 121,
        179,
    ];
    let bytes: Vec<u8> = SCRAMBLE
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let pair = &hash[index * 2..index * 2 + 2];
            value ^ u8::from_str_radix(pair, 16).unwrap_or_default()
        })
        .collect();
    let middle = base64::engine::general_purpose::STANDARD
        .encode(&bytes)
        .chars()
        .filter(|ch| !matches!(ch, '\\' | '/' | '+' | '='))
        .collect::<String>();
    format!("zzc{part1}{middle}{part2}").to_lowercase()
}

// ------------------------------------------------ 会员状态合并

/// `withQQVipSyncState(info, probeAvailable)`：算出陈旧/未知标记，再挂权益。
pub fn with_qq_vip_sync_state(info: &Value, probe_available: bool) -> Value {
    let source = if js_truthy(info) { info } else { &Value::Null };
    let truthy = |key: &str| field(source, key).map(js_truthy).unwrap_or(false);
    let logged_in = truthy("loggedIn");
    let auth_incomplete = logged_in && !truthy("playbackKeyReady");
    let membership_unknown = logged_in && !truthy("membershipKnown");
    let stale_positive = logged_in && truthy("membershipStale") && truthy("isVip");
    let membership_stale = logged_in
        && (auth_incomplete
            || membership_unknown
            || stale_positive
            || (truthy("profileUnavailable") && !probe_available));

    let sync_state = if auth_incomplete {
        "authorization_incomplete"
    } else if stale_positive {
        "stale_positive"
    } else if membership_unknown {
        "unknown"
    } else if probe_available {
        "checked"
    } else if membership_stale {
        "stale"
    } else {
        "profile"
    };

    let mut normalized = match source {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    normalized.insert("membershipStale".to_string(), Value::Bool(membership_stale));
    normalized.insert(
        "authorizationIncomplete".to_string(),
        Value::Bool(auth_incomplete),
    );
    normalized.insert("vipSyncState".to_string(), Value::from(sync_state));
    let normalized_value = Value::Object(normalized);

    let rights = qq_vip_entitlement_rights(Some(&QqVipStatus::from_value(&normalized_value)));
    let mut out = match normalized_value {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    out.insert("membershipRights".to_string(), rights);
    Value::Object(out)
}

/// `mergeQQVipStatus(info, vip, source)`：探针结论与资料结论的合流规则。
///
/// `now_ms` 顶替 `Date.now()`（录制时固定成常数），宿主传真实时钟。
pub fn merge_qq_vip_status(info: &Value, vip: &Value, source: &str, now_ms: f64) -> Value {
    let info = if js_truthy(info) { info } else { &Value::Null };
    let truthy = |key: &str| field(info, key).map(js_truthy).unwrap_or(false);
    let profile_positive = truthy("isVip")
        || truthy("isSvip")
        || field(info, "vipLevel")
            .and_then(|item| item.as_str())
            .map(|level| level == "vip" || level == "svip")
            .unwrap_or(false)
        || js_number(field(info, "vipType").unwrap_or(&Value::Null)) > 0.0
        || js_number(field(info, "svipType").unwrap_or(&Value::Null)) > 0.0;
    let probe_known = js_truthy(vip)
        && field(vip, "resolved").map(js_truthy).unwrap_or(false)
        && field(vip, "membershipKnown")
            .map(|item| !matches!(item, Value::Bool(false)))
            .unwrap_or(true);
    let info_source = || {
        field(info, "vipSource")
            .filter(|item| js_truthy(item))
            .cloned()
            .unwrap_or_else(|| Value::from("profile"))
    };

    if !probe_known {
        let mut map = object_of(info);
        map.insert("vipCheckedAt".to_string(), num(now_ms));
        map.insert("vipProbeAvailable".to_string(), Value::Bool(false));
        map.insert("vipSource".to_string(), info_source());
        return with_qq_vip_sync_state(&Value::Object(map), false);
    }

    let vip_truthy = |key: &str| field(vip, key).map(js_truthy).unwrap_or(false);
    // 资料说「是会员」但探针说「不是」，且探针不是权威否定 → 记为证据冲突，保留正向。
    if profile_positive && !vip_truthy("isVip") && !vip_truthy("authoritativeNegative") {
        let mut map = object_of(info);
        map.insert("membershipKnown".to_string(), Value::Bool(true));
        map.insert("vipCheckedAt".to_string(), num(now_ms));
        map.insert("vipProbeAvailable".to_string(), Value::Bool(true));
        map.insert("vipEvidenceConflict".to_string(), Value::Bool(true));
        map.insert(
            "vipSource".to_string(),
            field(info, "vipSource")
                .filter(|item| js_truthy(item))
                .cloned()
                .unwrap_or_else(|| Value::from("qq-profile-vip")),
        );
        return with_qq_vip_sync_state(&Value::Object(map), true);
    }

    if truthy("loggedIn") && !truthy("playbackKeyReady") && !vip_truthy("isVip") {
        let mut map = object_of(info);
        map.insert("vipCheckedAt".to_string(), num(now_ms));
        map.insert("vipProbeAvailable".to_string(), Value::Bool(false));
        map.insert(
            "vipSource".to_string(),
            if source.is_empty() {
                field(vip, "vipSource")
                    .filter(|item| js_truthy(item))
                    .cloned()
                    .or_else(|| {
                        field(info, "vipSource")
                            .filter(|item| js_truthy(item))
                            .cloned()
                    })
                    .unwrap_or_else(|| Value::from("qq-vip-probe-untrusted"))
            } else {
                Value::from(source)
            },
        );
        return with_qq_vip_sync_state(&Value::Object(map), false);
    }

    let pick = |key: &str, default: &str| -> Value {
        field(vip, key)
            .filter(|item| js_truthy(item))
            .cloned()
            .unwrap_or_else(|| Value::from(default))
    };
    let pick_num = |key: &str| -> Value {
        let raw = field(vip, key).cloned().unwrap_or_else(|| num(0.0));
        let parsed = js_number(&raw);
        num(if parsed.is_finite() { parsed } else { 0.0 })
    };
    let mut map = object_of(info);
    map.insert("vipType".to_string(), pick_num("vipType"));
    map.insert("svipType".to_string(), pick_num("svipType"));
    map.insert("vipLevel".to_string(), pick("vipLevel", "none"));
    map.insert("isVip".to_string(), Value::Bool(vip_truthy("isVip")));
    map.insert("isSvip".to_string(), Value::Bool(vip_truthy("isSvip")));
    map.insert("vipLabel".to_string(), {
        let picked = field(vip, "vipLabel")
            .filter(|item| js_truthy(item))
            .cloned();
        picked.unwrap_or_else(|| Value::from(if vip_truthy("isVip") { "VIP" } else { "无VIP" }))
    });
    map.insert("membershipKnown".to_string(), Value::Bool(true));
    map.insert(
        "membershipStale".to_string(),
        Value::Bool(vip_truthy("membershipStale")),
    );
    map.insert(
        "vipEvidenceConflict".to_string(),
        Value::Bool(vip_truthy("vipEvidenceConflict")),
    );
    map.insert(
        "probeDecision".to_string(),
        field(vip, "probeDecision")
            .filter(|item| js_truthy(item))
            .cloned()
            .unwrap_or_else(|| Value::from("")),
    );
    map.insert(
        "authoritativeNegative".to_string(),
        Value::Bool(
            field(vip, "authoritativeNegative")
                .map(|item| matches!(item, Value::Bool(true)))
                .unwrap_or(false),
        ),
    );
    map.insert(
        "probeIncomplete".to_string(),
        Value::Bool(
            field(vip, "probeIncomplete")
                .map(|item| matches!(item, Value::Bool(true)))
                .unwrap_or(false),
        ),
    );
    for key in [
        "negativeProbeCount",
        "negativeQuorum",
        "staleUntil",
        "expiresAt",
    ] {
        map.insert(key.to_string(), pick_num(key));
    }
    map.insert("vipCheckedAt".to_string(), num(now_ms));
    map.insert("vipProbeAvailable".to_string(), Value::Bool(true));
    map.insert(
        "vipSource".to_string(),
        if source.is_empty() {
            field(vip, "vipSource")
                .filter(|item| js_truthy(item))
                .cloned()
                .or_else(|| {
                    field(info, "vipSource")
                        .filter(|item| js_truthy(item))
                        .cloned()
                })
                .unwrap_or_else(|| Value::from("qq-vip-probe"))
        } else {
            Value::from(source)
        },
    );
    with_qq_vip_sync_state(&Value::Object(map), true)
}

fn object_of(value: &Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    }
}

// ------------------------------------------------ 歌词解码

fn entity_patterns() -> &'static (Regex, Regex) {
    static PATTERNS: std::sync::OnceLock<(Regex, Regex)> = std::sync::OnceLock::new();
    PATTERNS.get_or_init(|| {
        (
            // `&#x([0-9a-f]+);` 不分大小写。
            Regex::new(r"(?i)&#x([0-9a-f]+);").expect("十六进制实体正则合法"),
            Regex::new(r"&#(\d+);").expect("十进制实体正则合法"),
        )
    })
}

/// `String.fromCharCode(code)`：按 UTF-16 码元，越界给 U+FFFD（见已知偏差）。
fn from_char_code(code: u32) -> Option<char> {
    let unit = code & 0xffff;
    char::from_u32(unit)
}

/// `decodeHtmlEntities(text)`：注意实体替换顺序与 `decode_ttml_entities` 不同。
pub fn decode_html_entities(text: &Value) -> String {
    let raw = text_or_empty(text);
    let (hex_re, dec_re) = entity_patterns();
    let after_hex = hex_re
        .replace_all(&raw, |caps: &regex::Captures| {
            let original = caps.get(0).map(|m| m.as_str()).unwrap_or_default();
            match u32::from_str_radix(&caps[1], 16) {
                Ok(code) => from_char_code(code)
                    .map(String::from)
                    .unwrap_or_else(|| original.to_string()),
                Err(_) => original.to_string(),
            }
        })
        .into_owned();
    let after_dec = dec_re
        .replace_all(&after_hex, |caps: &regex::Captures| {
            let original = caps.get(0).map(|m| m.as_str()).unwrap_or_default();
            match caps[1].parse::<u32>() {
                Ok(code) => from_char_code(code)
                    .map(String::from)
                    .unwrap_or_else(|| original.to_string()),
                Err(_) => original.to_string(),
            }
        })
        .into_owned();
    after_dec
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&nbsp;", " ")
}

/// `/\s+/g` 全部删掉（JS 空白集）。
fn strip_js_whitespace(text: &str) -> String {
    text.chars().filter(|ch| !is_js_whitespace(*ch)).collect()
}

/// `decodeQQLyricText(text)`：先解实体、可能是 base64 就解一次，最后统一 `\r\n`。
pub fn decode_qq_lyric_text(text: &Value) -> String {
    let mut raw = js_trim(&decode_html_entities(&Value::String(text_or_empty(text)))).to_string();
    if raw.is_empty() {
        return String::new();
    }
    let compact = strip_js_whitespace(&raw);
    let looks_base64 = js_len(&compact) >= 8 && js_len(&compact).is_multiple_of(4) && {
        let body = compact.trim_end_matches('=');
        let padding = compact.len() - body.len();
        padding <= 2
            && !body.is_empty()
            && body
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
    };
    let starts_with_bracket = js_trim(&raw).starts_with('[');
    if looks_base64 && !starts_with_bracket {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(compact.as_bytes())
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).to_string())
            .map(|text| text.trim_start_matches('\u{feff}').to_string());
        if let Some(decoded) = decoded {
            if !decoded.is_empty()
                && (decoded.contains('[')
                    || decoded
                        .chars()
                        .any(|ch| ('\u{4e00}'..='\u{9fa5}').contains(&ch)))
            {
                raw = decoded;
            }
        }
    }
    js_trim(&decode_html_entities(&Value::String(raw)).replace("\r\n", "\n")).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uin_keeps_all_zeroes() {
        assert_eq!(normalize_qq_uin(&json!("00123")), "123");
        // `digits.replace(/^0+/,'') || digits` —— 去掉前导零后为空就退回原串。
        assert_eq!(normalize_qq_uin(&json!("000")), "000");
        assert_eq!(normalize_qq_uin(&json!("abc")), "");
    }

    #[test]
    fn map_qq_playlist_reads_collected_column_names() {
        // 收藏歌单接口（fcg_get_profile_order_asset）返回的是 `dissname`/`listennum`
        // 这种「无下划线」列名；自建歌单接口才是 `diss_name`/`listen_num`。
        // 两个都要认，否则收藏歌单会因名称为空被去重循环丢掉（issue #9）。
        let collected = map_qq_playlist(
            &json!({
                "dissid": 8403846333u64,
                "dissname": "遗憾的是，喜欢永远比不上合适",
                "songnum": 117,
                "listennum": 17820800u64,
                "logo": "http://qpic.y.qq.com/music_cover/x/300",
                "nickname": "志焄在吃香蕉",
            }),
            "collect",
        );
        assert_eq!(collected["name"], json!("遗憾的是，喜欢永远比不上合适"));
        assert_eq!(collected["trackCount"], json!(117));
        assert_eq!(collected["playCount"], json!(17820800u64));
        assert_eq!(collected["id"], json!("8403846333"));
    }

    #[test]
    fn map_qq_playlist_keeps_snake_case_columns() {
        let created = map_qq_playlist(
            &json!({
                "dissid": 8533836024u64,
                "diss_name": "新建歌单1",
                "song_cnt": 0,
                "listen_num": 0,
                "hostname": "勺子",
            }),
            "created",
        );
        assert_eq!(created["name"], json!("新建歌单1"));
        assert_eq!(created["creator"], json!("勺子"));
    }

    #[test]
    fn cookie_parse_drops_leading_equals_segment() {
        assert_eq!(parse_cookie_string(&json!("=x; a=1")), json!({ "a": "1" }));
        // 值里的分号会把后段整体截断（`a=1;2;b=3` 里 `2` 没有等号）。
        assert_eq!(
            parse_cookie_string(&json!("a=1;2;b=3")),
            json!({ "a": "1", "b": "3" })
        );
    }

    #[test]
    fn cookie_serialize_keeps_numeric_zero_and_drops_empty() {
        assert_eq!(
            serialize_cookie_object(&json!({ "a": 0, "b": "", "c": null, "d": "x" })),
            "a=0; d=x"
        );
    }

    #[test]
    fn cookie_value_decodes_gbk_percent() {
        // `%D6%DC` 是 GBK 的「周」；UTF-8 解出来是乱码，打分挑 GBK 那支。
        assert_eq!(decode_qq_cookie_value(&json!("%D6%DC")), "周");
        assert_eq!(decode_qq_cookie_value(&json!("%E5%91%A8")), "周");
    }

    #[test]
    fn cookie_value_drops_the_whole_strict_candidate_on_bad_percent() {
        // `decodeURIComponent('%ZZ')` 抛错 → 该候选不进表，只剩原文。
        assert_eq!(decode_qq_cookie_value(&json!("%ZZ")), "%ZZ");
    }

    #[test]
    fn cookie_value_unescapes_backslash_u() {
        assert_eq!(decode_qq_cookie_value(&json!("x\\u4e2dy")), "x中y");
    }

    #[test]
    fn audio_magic_recognises_containers() {
        assert_eq!(audio_probe_magic(b"ID3\x03\x00"), "mp3-id3");
        assert_eq!(audio_probe_magic(b"fLaC\x00"), "flac");
        assert_eq!(audio_probe_magic(b"OggS\x00"), "ogg");
        assert_eq!(audio_probe_magic(b"RIFF\x00\x00\x00\x00WAVE"), "wave");
        // 前 12 字节不足时 ftyp 不算：`buffer.length >= 12` 是硬条件。
        assert_eq!(audio_probe_magic(b"\x00\x00\x00\x18ftyp"), "");
        assert_eq!(audio_probe_magic(b"\x00\x00\x00\x18ftypmp42"), "mp4");
        assert_eq!(audio_probe_magic(b"\xff\xfb\x90\x64"), "mpeg-frame");
        assert_eq!(audio_probe_magic(b""), "");
    }

    #[test]
    fn search_sign_part1_is_seven_chars_because_index_40_is_undefined() {
        let signed = qq_search_sign("周杰伦");
        assert_eq!(signed, "zzc49f0875iejcysg4vwa3gb3rwwb4zvqfdu80185cf1");
        // `zzc` + 7（part1 少一位）+ 26（20 字节 base64 去掉填充）+ 8（part2）。
        assert_eq!(signed.len(), 3 + 7 + 26 + 8);
    }

    #[test]
    fn favorite_playlist_strips_symbols_before_matching() {
        assert!(is_qq_favorite_playlist(&json!({ "name": "我·喜欢" })));
        assert!(is_qq_favorite_playlist(&json!({ "dirid": 201 })));
        assert!(!is_qq_favorite_playlist(&json!({ "name": "每日推荐" })));
    }

    #[test]
    fn html_entities_decode_amp_before_nbsp() {
        // 顺序 = JS：`&amp;` 在 `&nbsp;` **之前**，所以 `&amp;nbsp;` 先变成 `&nbsp;` 再变成空格。
        assert_eq!(decode_html_entities(&json!("&amp;nbsp;")), " ");
        assert_eq!(decode_html_entities(&json!("&#x4e2d;&#25991;")), "中文");
        assert_eq!(decode_html_entities(&json!("&lt;a&gt;")), "<a>");
    }

    #[test]
    fn qq_lyric_decodes_base64_only_when_it_looks_like_lrc() {
        let encoded = base64::engine::general_purpose::STANDARD.encode("[00:01]line");
        assert_eq!(decode_qq_lyric_text(&json!(encoded)), "[00:01]line");
        // 纯字母的短串是合法 base64，但解出来既没有 `[` 也没有汉字 → 保留原文。
        assert_eq!(decode_qq_lyric_text(&json!("abcd")), "abcd");
        assert_eq!(decode_qq_lyric_text(&json!("a\r\nb")), "a\nb");
    }

    #[test]
    fn vip_sync_state_marks_authorization_incomplete() {
        let state = with_qq_vip_sync_state(
            &json!({ "loggedIn": true, "playbackKeyReady": false, "membershipKnown": true }),
            true,
        );
        assert_eq!(state["vipSyncState"], "authorization_incomplete");
        assert_eq!(state["authorizationIncomplete"], true);
        assert_eq!(state["membershipStale"], true);
    }

    #[test]
    fn vip_merge_keeps_profile_positive_but_flags_conflict() {
        let merged = merge_qq_vip_status(
            &json!({ "loggedIn": true, "playbackKeyReady": true, "isVip": true }),
            &json!({ "resolved": true, "isVip": false }),
            "probe",
            1_700_000_000_000.0,
        );
        assert_eq!(merged["vipEvidenceConflict"], true);
        // 证据冲突时保留资料正向（不能被一个不完整的否定探针打掉）。
        assert_eq!(merged["isVip"], true);
    }

    #[test]
    fn vip_merge_accepts_authoritative_negative() {
        let merged = merge_qq_vip_status(
            &json!({ "loggedIn": true, "playbackKeyReady": true, "isVip": true }),
            &json!({ "resolved": true, "isVip": false, "authoritativeNegative": true }),
            "probe",
            1_700_000_000_000.0,
        );
        assert_eq!(merged["isVip"], false);
        assert_eq!(merged["vipLevel"], "none");
    }

    #[test]
    fn playback_hint_only_accepts_a_short_whitelist() {
        assert!(truthy_qq_playback_hint(&json!(true)));
        assert!(truthy_qq_playback_hint(&json!("VIP")));
        assert!(!truthy_qq_playback_hint(&json!("no")));
        // 数字 1 也命中：`String(1) === '1'`。
        assert!(truthy_qq_playback_hint(&json!(1)));
        assert!(!truthy_qq_playback_hint(&json!(2)));
    }

    #[test]
    fn member_hints_need_fee_or_high_privilege() {
        assert!(qq_playback_member_hints(&json!({ "fee": 1 })));
        assert!(qq_playback_member_hints(&json!({ "privilege": 9 })));
        // privilege 8 不够（阈值是 >= 9）。
        assert!(!qq_playback_member_hints(&json!({ "privilege": 8 })));
        assert!(!qq_playback_member_hints(&json!({ "vipRequired": "no" })));
    }

    #[test]
    fn smart_song_wraps_a_single_artist_name() {
        let mapped = map_qq_smart_song(&json!({ "mid": "m1", "id": 7, "singer": "周杰伦" }));
        assert_eq!(mapped["artists"][0]["name"], "周杰伦");
        assert_eq!(mapped["qqId"], 7);
    }
}
