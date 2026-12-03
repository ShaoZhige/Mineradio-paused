//! `server/qishui-api.js` 的**文本 / 歌词 / 图片 / 资料 / 会员归一化**层。
//!
//! `qishui-api` 拆三刀搬，这是第一刀。挑这一段的理由：它全是纯函数，输入是上游
//! 返回的 JSON、输出是应用内的 profile 与 membership，中间不碰网络也不碰文件；
//! 真正的 `handleQishui*` 编排（`await requestJson` + TTL 缓存 + 凭据读写）留宿主。
//!
//! # 只有读源码才看得见的边角
//!
//! 1. **`normalizeText` 先把空白压成单个空格再 trim**，所以 `"a\n\n b"` 是 `"a b"`，
//!    而 `normalizeLyricBody` 只把 `\r\n` / `\r` 换成 `\n`、**不压空格**。两个函数
//!    名字很像，行为不同。
//! 2. **`qishuiConvertLyric` 的"没转换成功就原样返回"**：输入不含任何
//!    `[数字,数字]` 行时，`lyric` 返回的是**规范化后的原文**（不是空串），`yrc` 是空串。
//! 3. **逐字时间戳的 `<` 与 `(` 语义不同**：`<` 开头一律 `lineStart + rawStart`；
//!    `(` 开头时若 `rawStart >= max(0, lineStart-500)` 就用**绝对值**，否则才相加。
//! 4. **`firstUrl` 用真值判断选字段**：`value.url_list || value.urls || …` 里
//!    空数组 `[]` 是真值，会直接进递归然后拿到空串，**不会**落到后面的 `url` 字段。
//! 5. **`qishuiImageUrl` 的 `suffix` 只在 URL 不含 `~` 时追加**：已经带七牛缩略参数
//!    的地址原样返回。
//! 6. **`Date.now()` 全部走 `now_ms` 参数**：会员判定的"过期了没有"是这个模块唯一的
//!    外部输入；`kugou_membership` 定下的规矩，这里照办。
//! 7. **`getJsonEntries().slice(0, 160)` 与 `visited > 600` 是硬上限**：会员探测对
//!    任意深度 6 层、最多 600 个节点、每层最多 160 个键做扫描，超出的键**不参与判定**。
//! 8. **未知层级的状态键不参与**：`qishuiMembershipObjectState(obj, 'vip')` 只看
//!    VIP 专属过期字段，SVIP 的过期字段在这一级被忽略（反之亦然）——这是为了让
//!    "SVIP 已过期但 VIP 有效"的对象不会被误判成无会员。
//! 9. **`membership` / `membership_info` 是"不可信"块**：`qishuiPlaybackMembershipFromPayload`
//!    只认 `user_membership` / `account_membership` 这类账号级字段；泛化的
//!    `membership` 在 `track_v2` 里可能描述的是**曲目自己的限制**，读了但不用。
//! 10. **`Date.parse` 只用子集**：V8 对 `"0"` / `"-5"` 这类纯数字串会走 legacy 解析（给出 2000/2001 年），这段规则没有复刻 —— 两边都落在"早已过期"，业务结果一致。

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::js::{
    is_js_whitespace, js_len, js_number, js_number_to_string, js_object_keys, js_string, js_trim,
    js_truthy, num,
};
use crate::qq_vip::js_date_parse;

// ---------- 文本 ----------

/// `String(value == null ? '' : value)` 之后 `\s+` → `' '`，再 `trim()`。
///
/// `\s` 与 [`is_js_whitespace`] 是同一个集合（含 `U+FEFF`、不含 `U+0085`），
/// 所以这里不引正则，手写扫描就够。
pub fn normalize_text(value: &Value) -> String {
    if value.is_null() {
        return String::new();
    }
    let raw = js_string(value);
    js_trim(&collapse_whitespace(&raw)).to_string()
}

/// 把连续的 JS 空白压成一个空格（`\s+` → `' '`）。
fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for ch in text.chars() {
        if is_js_whitespace(ch) {
            in_run = true;
        } else {
            if in_run {
                out.push(' ');
                in_run = false;
            }
            out.push(ch);
        }
    }
    if in_run {
        out.push(' ');
    }
    out
}

/// `normalizeLyricBody`：只统一换行，**不压空格**，末尾 `trim()`。
pub fn normalize_lyric_body(value: &Value) -> String {
    if value.is_null() {
        return String::new();
    }
    let raw = js_string(value).replace("\r\n", "\n").replace('\r', "\n");
    js_trim(&raw).to_string()
}

// ---------- 歌词 ----------

fn line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[([0-9]+),([0-9]+)\](.*)$").expect("行时间戳正则"))
}

fn word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"([<(])([0-9]+),([0-9]+),([0-9]+)[>)]([^<(]*)").expect("逐字时间戳正则")
    })
}

fn strip_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[<(][0-9]+,[0-9]+,[0-9]+[>)]").expect("逐字标记剥离正则"))
}

/// `Math.max(0, Number(ms) || 0)`。
fn millis_of(ms: &Value) -> f64 {
    let raw = js_number(ms);
    let raw = if raw == 0.0 || raw.is_nan() { 0.0 } else { raw };
    if raw > 0.0 {
        raw
    } else {
        0.0
    }
}

/// `String(x).padStart(2, '0')`。
fn pad2(value: f64) -> String {
    let text = js_number_to_string(value);
    if js_len(&text) >= 2 {
        text
    } else {
        format!("0{text}")
    }
}

/// `qishuiLyricTimestamp`：`[mm:ss.cc]`。
pub fn lyric_timestamp(ms: &Value) -> String {
    let ms = millis_of(ms);
    let minutes = (ms / 60_000.0).floor();
    let seconds = ((ms % 60_000.0) / 1000.0).floor();
    let centiseconds = ((ms % 1000.0) / 10.0).floor();
    format!(
        "[{}:{}.{}]",
        pad2(minutes),
        pad2(seconds),
        pad2(centiseconds)
    )
}

/// `qishuiConvertLyric`：把逐字（YRC）歌词转成 LRC + YRC 两份。
///
/// 返回 `{ lyric, yrc }`。**一行都没转成功**时返回 `{ lyric: 规范化原文, yrc: '' }`。
pub fn convert_lyric(value: &Value) -> Value {
    let input = normalize_lyric_body(value);
    let mut lrc_lines: Vec<String> = Vec::new();
    let mut yrc_lines: Vec<String> = Vec::new();
    let mut converted = false;

    for raw_line in input.split('\n') {
        let line = js_trim(raw_line).to_string();
        let Some(caps) = line_re().captures(&line) else {
            continue;
        };
        let line_start = number_of_digits(&caps[1]);
        let line_duration = number_of_digits(&caps[2]);
        let body = caps.get(3).map(|m| m.as_str()).unwrap_or("");

        let mut text = String::new();
        let mut yrc_body = String::new();
        for word in word_re().captures_iter(body) {
            let opened_by_angle = &word[1] == "<";
            let raw_start = number_of_digits(&word[2]);
            let word_duration = number_of_digits(&word[3]);
            let word_index = number_of_digits(&word[4]);
            let word_text = &word[5];
            if word_text.is_empty() {
                continue;
            }
            let absolute_start = if opened_by_angle {
                line_start + raw_start
            } else if raw_start >= (line_start - 500.0).max(0.0) {
                raw_start
            } else {
                line_start + raw_start
            };
            text.push_str(word_text);
            yrc_body.push('(');
            yrc_body.push_str(&js_number_to_string(absolute_start));
            yrc_body.push(',');
            yrc_body.push_str(&js_number_to_string(word_duration));
            yrc_body.push(',');
            yrc_body.push_str(&js_number_to_string(word_index));
            yrc_body.push(')');
            yrc_body.push_str(word_text);
        }

        let mut text = if text.is_empty() {
            strip_word_re().replace_all(body, "").to_string()
        } else {
            text
        };
        text = js_trim(&collapse_whitespace(&text)).to_string();
        if text.is_empty() {
            continue;
        }
        converted = true;
        lrc_lines.push(format!("{}{}", lyric_timestamp(&num(line_start)), text));
        let tail = if yrc_body.is_empty() {
            text.clone()
        } else {
            yrc_body
        };
        yrc_lines.push(format!(
            "[{},{}]{}",
            js_number_to_string(line_start),
            js_number_to_string(line_duration),
            tail
        ));
    }

    if !converted {
        return json!({ "lyric": input, "yrc": "" });
    }
    json!({ "lyric": lrc_lines.join("\n"), "yrc": yrc_lines.join("\n") })
}

/// 纯数字串 → 数字。`Number('123')` 的等价物（这些串只可能是 `[0-9]+`）。
fn number_of_digits(text: &str) -> f64 {
    text.parse::<f64>().unwrap_or(0.0)
}

// ---------- URL / 图片 ----------

fn is_http_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// `firstUrl`：字符串直接用；数组找第一个非空；对象按字段优先级递归。
///
/// 注意 `value.url_list || value.urls || …` 是**真值**选择：空数组是真值，会先被
/// 选中再递归出空串，不会落到后面的字段。
pub fn first_url(value: &Value) -> String {
    if !js_truthy(value) {
        return String::new();
    }
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(first_url)
            .find(|candidate| !candidate.is_empty())
            .unwrap_or_default(),
        Value::Object(map) => {
            match first_truthy_ref(
                map,
                &[
                    "url_list",
                    "urls",
                    "url",
                    "uri",
                    "main_url",
                    "cover_url",
                    "download_url",
                ],
            ) {
                Some(picked) => first_url(picked),
                None => String::new(),
            }
        }
        _ => String::new(),
    }
}

/// `qishuiImageUrl`：取封面地址并按需追加七牛后缀。
pub fn image_url(value: &Value, suffix: &str) -> String {
    if !js_truthy(value) {
        return String::new();
    }
    match value {
        Value::String(_) => {
            let text = normalize_text(value);
            if !is_http_url(&text) {
                return String::new();
            }
            with_suffix(&text, suffix)
        }
        Value::Array(items) => items
            .iter()
            .map(|item| image_url(item, suffix))
            .find(|candidate| !candidate.is_empty())
            .unwrap_or_default(),
        Value::Object(map) => {
            let cover = normalize_text(&match first_truthy_ref(
                map,
                &[
                    "urls",
                    "url_list",
                    "urlList",
                    "url",
                    "main_url",
                    "cover_url",
                    "image_url",
                ],
            ) {
                Some(picked) => first_url_of(picked),
                None => Value::String(String::new()),
            });
            let uri = normalize_text(&match first_truthy_ref(
                map,
                &["uri", "url_key", "image_uri", "cover_uri"],
            ) {
                Some(picked) => picked.clone(),
                None => Value::String(String::new()),
            });
            let mut out = cover;
            if !out.is_empty() && !uri.is_empty() && !out.contains(&uri) {
                out.push_str(&uri);
            }
            if out.is_empty() && is_http_url(&uri) {
                out = uri;
            }
            if !is_http_url(&out) {
                return String::new();
            }
            with_suffix(&out, suffix)
        }
        _ => String::new(),
    }
}

/// `qishuiFirstImageUrl(suffix, ...values)`：第一个能出图的值。
pub fn first_image_url(suffix: &str, values: &[&Value]) -> String {
    for value in values {
        let url = image_url(value, suffix);
        if !url.is_empty() {
            return url;
        }
    }
    String::new()
}

/// `suffix && !text.includes('~') ? text + suffix : text`。
fn with_suffix(text: &str, suffix: &str) -> String {
    if !suffix.is_empty() && !text.contains('~') {
        format!("{text}{suffix}")
    } else {
        text.to_string()
    }
}

/// `firstUrl` 对单个值的行为（对象分支里先取字段再递归，这里只是包一层）。
fn first_url_of(value: &Value) -> Value {
    Value::String(first_url(value))
}

/// `pickObject(...)`：第一个**非数组**对象；都没有给空对象。
pub fn pick_object(values: &[&Value]) -> Value {
    for value in values {
        if matches!(value, Value::Object(_)) {
            return (*value).clone();
        }
    }
    Value::Object(Map::new())
}

// ---------- 资料 ----------

/// 按顺序取第一个真值字段。
fn first_truthy_ref<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .filter_map(|key| map.get(*key))
        .find(|value| js_truthy(value))
}

/// `normalizeText(obj.a || obj.b || … || '')` 的等价物。
fn first_truthy_text(map: &Map<String, Value>, keys: &[&str]) -> String {
    normalize_text(first_truthy_ref(map, keys).unwrap_or(&Value::Null))
}

/// `qishuiProfileFromUser`：`{ userId, nickname, avatar, douyinId, profileReady }`。
pub fn profile_from_user(user: &Value) -> Value {
    // `typeof [] === 'object'`，但数组上没有这些命名属性 —— 当作空对象。
    let empty = Map::new();
    let map = user.as_object().unwrap_or(&empty);

    let nickname = first_truthy_text(
        map,
        &[
            "nickname",
            "nick_name",
            "nickName",
            "display_name",
            "displayName",
            "name",
            "public_name",
            "publicName",
            "douyin_id",
        ],
    );
    let user_id = first_truthy_text(
        map,
        &[
            "id", "user_id", "userId", "uid", "sec_uid", "secUid", "open_id",
        ],
    );
    let avatar = first_image_url(
        "~c5_300x300.jpg",
        &[
            map.get("larger_avatar_url").unwrap_or(&Value::Null),
            map.get("medium_avatar_url").unwrap_or(&Value::Null),
            map.get("avatar_url").unwrap_or(&Value::Null),
            map.get("avatarUrl").unwrap_or(&Value::Null),
            map.get("avatar").unwrap_or(&Value::Null),
            map.get("user_avatar").unwrap_or(&Value::Null),
            map.get("pic").unwrap_or(&Value::Null),
            map.get("icon").unwrap_or(&Value::Null),
        ],
    );
    let douyin_id = first_truthy_text(map, &["douyin_id", "unique_id", "short_id"]);
    let profile_ready = !user_id.is_empty() || !nickname.is_empty() || !avatar.is_empty();

    let mut out = Map::new();
    out.insert("userId".into(), Value::String(user_id));
    out.insert("nickname".into(), Value::String(nickname));
    out.insert("avatar".into(), Value::String(avatar));
    out.insert("douyinId".into(), Value::String(douyin_id));
    out.insert("profileReady".into(), Value::Bool(profile_ready));
    Value::Object(out)
}

/// `qishuiProfileFromMeData`：`/me` 返回体 → profile（末尾并上会员字段）。
pub fn profile_from_me_data(me_data: &Value, now_ms: f64) -> Value {
    let data = match me_data {
        Value::Object(map) => match map.get("data") {
            Some(inner) if js_truthy(inner) => inner.clone(),
            _ => me_data.clone(),
        },
        _ if js_truthy(me_data) => me_data.clone(),
        _ => Value::Object(Map::new()),
    };
    let empty = Map::new();
    let data_map = data.as_object().unwrap_or(&empty);

    let user = pick_object(&[
        data_map.get("my_info").unwrap_or(&Value::Null),
        data_map.get("myInfo").unwrap_or(&Value::Null),
        data_map.get("user").unwrap_or(&Value::Null),
        data_map.get("user_info").unwrap_or(&Value::Null),
        data_map.get("userInfo").unwrap_or(&Value::Null),
        data_map.get("account").unwrap_or(&Value::Null),
        data_map.get("me").unwrap_or(&Value::Null),
        &data,
    ]);
    let mut profile = profile_from_user(&user);

    {
        let out = profile.as_object_mut().expect("profile 是对象");
        if out
            .get("userId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            out.insert(
                "userId".into(),
                Value::String(first_truthy_text(
                    data_map,
                    &["user_id", "userId", "uid", "id"],
                )),
            );
        }
        if out
            .get("nickname")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            out.insert(
                "nickname".into(),
                Value::String(first_truthy_text(
                    data_map,
                    &["nickname", "nick_name", "name", "douyin_id"],
                )),
            );
        }
        if out
            .get("avatar")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            out.insert(
                "avatar".into(),
                Value::String(first_image_url(
                    "~c5_300x300.jpg",
                    &[
                        data_map.get("larger_avatar_url").unwrap_or(&Value::Null),
                        data_map.get("medium_avatar_url").unwrap_or(&Value::Null),
                        data_map.get("avatar_url").unwrap_or(&Value::Null),
                        data_map.get("avatar").unwrap_or(&Value::Null),
                        data_map.get("pic").unwrap_or(&Value::Null),
                    ],
                )),
            );
        }
    }

    // `Object.assign(profile, membership)`：会员键都是新键 → 追加在末尾。
    let membership = membership_from_data(&data, now_ms);
    if let (Some(out), Some(extra)) = (profile.as_object_mut(), membership.as_object()) {
        for (key, value) in extra {
            out.insert(key.clone(), value.clone());
        }
    }
    {
        let out = profile.as_object_mut().expect("profile 是对象");
        let ready = ["userId", "nickname", "avatar"].iter().any(|key| {
            !out.get(*key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
        });
        // 已有键只换值，位置不动 —— 它原本就在最后一个。
        out.insert("profileReady".into(), Value::Bool(ready));
    }
    profile
}

// ---------- 会员：字段名归一与单值判断 ----------

/// 会员相关的键名集合（全部是 [`normalized_field_key`] 之后的形状）。
const VIP_NUMBER_KEYS: &[&str] = &[
    "viptype",
    "viplevel",
    "membertype",
    "memberlevel",
    "musicviptype",
    "musicviplevel",
];
const SVIP_NUMBER_KEYS: &[&str] = &["sviptype", "sviplevel", "superviptype", "superviplevel"];
const VIP_FLAG_KEYS: &[&str] = &[
    "isvip",
    "ismember",
    "hasvip",
    "hasmembership",
    "vipactive",
    "vipenabled",
];
const SVIP_FLAG_KEYS: &[&str] = &[
    "issvip",
    "issupervip",
    "hassvip",
    "hassupervip",
    "svipactive",
    "svipenabled",
];
const MEMBERSHIP_LABEL_KEYS: &[&str] = &[
    "viplevelname",
    "vipname",
    "memberlevelname",
    "membername",
    "membershiplevel",
    "membershiptype",
];
const VIP_CONTAINER_KEYS: &[&str] = &[
    "vipinfo",
    "vipdetail",
    "vipbenefit",
    "vippackage",
    "memberinfo",
    "memberdetail",
    "memberbenefit",
    "memberpackage",
    "membershipinfo",
    "membershipdetail",
];
const SVIP_CONTAINER_KEYS: &[&str] = &[
    "svipinfo",
    "svipdetail",
    "svipbenefit",
    "svippackage",
    "supervipinfo",
    "supervipdetail",
    "supervipbenefit",
    "supervippackage",
];
const MEMBERSHIP_STATUS_KEYS: &[&str] = &[
    "status",
    "state",
    "active",
    "valid",
    "enabled",
    "isactive",
    "isvalid",
    "isenabled",
];
const MEMBERSHIP_GENERIC_EXPIRY_KEYS: &[&str] = &[
    "expiretime",
    "expiresat",
    "expirationtime",
    "expiredat",
    "endtime",
    "validuntil",
];
const VIP_EXPIRY_KEYS: &[&str] = &[
    "vipexpiretime",
    "vipexpiresat",
    "vipexpiredat",
    "vipendtime",
    "memberexpiretime",
    "memberexpiresat",
    "memberexpiredat",
    "memberendtime",
];
const SVIP_EXPIRY_KEYS: &[&str] = &[
    "svipexpiretime",
    "svipexpiresat",
    "svipexpiredat",
    "svipendtime",
];

fn positive_words_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(true|yes|active|valid|enabled|opened|vip|svip|premium|member|会员|已开通|有效)$",
        )
        .expect("正向词正则")
    })
}

fn negative_words_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(false|no|inactive|invalid|disabled|closed|expired|none|free|normal|ordinary|非会员|普通用户|未开通|无vip|已过期|过期)$",
        )
        .expect("负向词正则")
    })
}

fn decimal_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9]+(?:\.[0-9]+)?$").expect("十进制数正则"))
}

fn svip_label_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(svip|supervip|超级会员|超级vip|豪华会员)$").expect("SVIP 词正则")
    })
}

fn vip_label_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(vip|premium|member|会员|普通会员)$").expect("VIP 词正则"))
}

fn none_label_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(none|free|normal|ordinary|novip|非会员|普通用户|未开通|无vip|已过期|过期)$")
            .expect("无会员词正则")
    })
}

/// `qishuiNormalizedFieldKey`：小写后只留 `a-z0-9` 与汉字。
fn normalize_key_text(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || ('\u{4e00}'..='\u{9fff}').contains(ch)
        })
        .collect()
}

/// `qishuiNormalizedFieldKey(value)`：`String(value || '')` 之后再归一。
pub fn normalized_field_key(value: &Value) -> String {
    let text = if js_truthy(value) {
        js_string(value)
    } else {
        String::new()
    };
    normalize_key_text(&text)
}

/// `qishuiExplicitPositive`：这个值是否**明确表示"是"**。
pub fn explicit_positive(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => return *flag,
        Value::Number(number) => {
            return number
                .as_f64()
                .map(|raw| raw.is_finite() && raw > 0.0)
                .unwrap_or(false)
        }
        _ => {}
    }
    let text = normalize_text(value).to_lowercase();
    if text.is_empty() {
        return false;
    }
    if decimal_re().is_match(&text) {
        // `Number('0012')` 是 12；`f64` 解析同样允许前导零。
        return text.parse::<f64>().map(|raw| raw > 0.0).unwrap_or(false);
    }
    positive_words_re().is_match(&text)
}

/// `qishuiExplicitNegative`：这个值是否**明确表示"否"**。
pub fn explicit_negative(value: &Value) -> bool {
    match value {
        Value::Bool(false) | Value::Null => return true,
        Value::Number(number) => {
            return number
                .as_f64()
                .map(|raw| raw.is_finite() && raw <= 0.0)
                .unwrap_or(false)
        }
        _ => {}
    }
    let text = normalize_text(value).to_lowercase();
    if text.is_empty() {
        return false;
    }
    if decimal_re().is_match(&text) {
        return text.parse::<f64>().map(|raw| raw <= 0.0).unwrap_or(false);
    }
    negative_words_re().is_match(&text)
}

/// `qishuiMembershipLevelValue`：把各种写法收敛成 `svip` / `vip` / `none` / `''`。
pub fn membership_level_value(value: &Value) -> String {
    let text = normalize_text(value).to_lowercase();
    let text: String = text
        .chars()
        .filter(|ch| !is_js_whitespace(*ch) && *ch != '_' && *ch != '-')
        .collect();
    if svip_label_re().is_match(&text) {
        return "svip".to_string();
    }
    if vip_label_re().is_match(&text) {
        return "vip".to_string();
    }
    if none_label_re().is_match(&text) {
        return "none".to_string();
    }
    String::new()
}

/// `qishuiMembershipExpiryMillis`：秒/毫秒自动识别，认不出的日期串退回 `Date.parse`。
pub fn membership_expiry_millis(value: &Value) -> f64 {
    if value.is_null() {
        return 0.0;
    }
    if matches!(value, Value::String(text) if text.is_empty()) {
        return 0.0;
    }
    let number = js_number(value);
    if number.is_finite() && number > 0.0 {
        return if number < 100_000_000_000.0 {
            number * 1000.0
        } else {
            number
        };
    }
    let parsed = js_date_parse(&js_string(value));
    if parsed.is_finite() && parsed > 0.0 {
        parsed
    } else {
        0.0
    }
}

// ---------- 会员：单对象状态 ----------

/// 单个对象对某个层级的判定结果。`active: None` 表示「有这个对象但看不出真假」。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectState {
    pub known: bool,
    pub active: Option<bool>,
    pub expires_at: f64,
}

fn object_state(value: &Value, level: &str, now_ms: f64) -> ObjectState {
    let Some(map) = value.as_object() else {
        // 数组与标量都落到这里 —— `Array.isArray` 那支返回的就是这个默认值。
        return ObjectState {
            known: false,
            active: None,
            expires_at: 0.0,
        };
    };
    let mut known = false;
    let mut status_positive = false;
    let mut status_negative = false;
    let mut generic_known = false;
    let mut generic_expired = false;
    let mut generic_future = 0.0f64;
    let mut level_known = false;
    let mut level_expired = false;
    let mut level_future = 0.0f64;

    for (key, item) in map {
        let normalized = normalize_key_text(key);
        let is_generic = MEMBERSHIP_GENERIC_EXPIRY_KEYS.contains(&normalized.as_str());
        let is_level = match level {
            "svip" => SVIP_EXPIRY_KEYS.contains(&normalized.as_str()),
            "vip" => VIP_EXPIRY_KEYS.contains(&normalized.as_str()),
            _ => {
                VIP_EXPIRY_KEYS.contains(&normalized.as_str())
                    || SVIP_EXPIRY_KEYS.contains(&normalized.as_str())
            }
        };
        if is_generic || is_level {
            let expires_at = membership_expiry_millis(item);
            let number = js_number(item);
            let is_known_expiry = expires_at > 0.0
                || (!matches!(item, Value::String(text) if text.is_empty())
                    && !item.is_null()
                    && number.is_finite()
                    && number <= 0.0);
            if !is_known_expiry {
                continue;
            }
            known = true;
            if is_level {
                level_known = true;
                if expires_at > now_ms {
                    level_future = level_future.max(expires_at);
                } else {
                    level_expired = true;
                }
            } else {
                generic_known = true;
                if expires_at > now_ms {
                    generic_future = generic_future.max(expires_at);
                } else {
                    generic_expired = true;
                }
            }
            continue;
        }
        if !MEMBERSHIP_STATUS_KEYS.contains(&normalized.as_str()) {
            continue;
        }
        if explicit_negative(item) {
            known = true;
            status_negative = true;
        } else if explicit_positive(item) {
            known = true;
            status_positive = true;
        }
    }

    let expiry_known = level_known || generic_known;
    let expiry_expired = if level_known {
        level_expired
    } else {
        generic_expired
    };
    let future_expiry = if level_known {
        level_future
    } else {
        generic_future
    };
    let active = if status_negative || expiry_expired {
        Some(false)
    } else if future_expiry > 0.0 || (!expiry_known && status_positive) {
        Some(true)
    } else if expiry_known {
        Some(false)
    } else {
        None
    };
    ObjectState {
        known,
        active,
        expires_at: if active == Some(true) {
            future_expiry
        } else {
            0.0
        },
    }
}

/// `qishuiMembershipObjectState(value, level)` —— 返回 `{ known, active, expiresAt }`。
pub fn membership_object_state(value: &Value, level: &str, now_ms: f64) -> Value {
    let state = object_state(value, level, now_ms);
    json!({
        "known": state.known,
        "active": match state.active {
            Some(flag) => Value::Bool(flag),
            None => Value::Null,
        },
        "expiresAt": num(state.expires_at),
    })
}

// ---------- 会员：整包扫描 ----------

/// 扫描任意 JSON 找会员证据时的累加器。
struct Scanner {
    known: bool,
    is_vip: bool,
    is_svip: bool,
    vip_type: f64,
    svip_type: f64,
    vip_expires: f64,
    svip_expires: f64,
    visited: usize,
    now_ms: f64,
}

impl Scanner {
    fn remember_expiry(&mut self, level: &str, expires_at: f64) {
        let expires_at = {
            let raw = expires_at;
            if raw == 0.0 || raw.is_nan() {
                0.0
            } else {
                raw
            }
        };
        if expires_at <= self.now_ms {
            return;
        }
        if level == "svip" {
            if self.svip_expires == 0.0 || expires_at < self.svip_expires {
                self.svip_expires = expires_at;
            }
            return;
        }
        if level == "vip" && (self.vip_expires == 0.0 || expires_at < self.vip_expires) {
            self.vip_expires = expires_at;
        }
    }

    /// `applyLevel(level, numericValue, active, expiresAt)`
    fn apply_level(&mut self, level: &str, numeric: f64, active: Option<bool>, expires_at: f64) {
        if active == Some(false) || level.is_empty() {
            return;
        }
        // `Number(numericValue) || 1`
        let numeric = if numeric == 0.0 || numeric.is_nan() {
            1.0
        } else {
            numeric
        };
        if level == "svip" {
            self.is_svip = true;
            self.is_vip = true;
            self.svip_type = self.svip_type.max(numeric);
            self.remember_expiry("svip", expires_at);
            return;
        }
        if level == "vip" {
            self.is_vip = true;
            self.vip_type = self.vip_type.max(numeric);
            self.remember_expiry("vip", expires_at);
        }
    }

    fn visit(&mut self, node: &Value, depth: usize) {
        if !js_truthy(node) || depth > 6 || self.visited > 600 {
            return;
        }
        match node {
            Value::Array(items) => {
                self.visited += 1;
                for item in items.iter().take(120) {
                    self.visit(item, depth + 1);
                }
            }
            Value::Object(map) => {
                self.visited += 1;
                let vip_state = object_state(node, "vip", self.now_ms);
                let svip_state = object_state(node, "svip", self.now_ms);
                let keys = js_object_keys(node);
                for key in keys.iter().take(160) {
                    let Some(item) = map.get(key) else {
                        continue;
                    };
                    let normalized = normalize_key_text(key);
                    if SVIP_NUMBER_KEYS.contains(&normalized.as_str()) {
                        self.known = true;
                        let number = js_number(item);
                        if number.is_finite() && number > 0.0 {
                            self.apply_level(
                                "svip",
                                number,
                                svip_state.active,
                                svip_state.expires_at,
                            );
                        }
                    } else if VIP_NUMBER_KEYS.contains(&normalized.as_str()) {
                        self.known = true;
                        let number = js_number(item);
                        if number.is_finite() && number > 0.0 {
                            self.apply_level("vip", number, vip_state.active, vip_state.expires_at);
                        }
                    } else if SVIP_FLAG_KEYS.contains(&normalized.as_str()) {
                        self.known = true;
                        if explicit_positive(item) {
                            self.apply_level("svip", 1.0, svip_state.active, svip_state.expires_at);
                        }
                    } else if VIP_FLAG_KEYS.contains(&normalized.as_str()) {
                        self.known = true;
                        if explicit_positive(item) {
                            self.apply_level("vip", 1.0, vip_state.active, vip_state.expires_at);
                        }
                    } else if MEMBERSHIP_LABEL_KEYS.contains(&normalized.as_str()) {
                        self.known = true;
                        let level = membership_level_value(item);
                        let state = if level == "svip" {
                            svip_state
                        } else {
                            vip_state
                        };
                        self.apply_level(&level, 1.0, state.active, state.expires_at);
                    } else if SVIP_CONTAINER_KEYS.contains(&normalized.as_str())
                        || VIP_CONTAINER_KEYS.contains(&normalized.as_str())
                    {
                        self.known = true;
                        let level = if SVIP_CONTAINER_KEYS.contains(&normalized.as_str()) {
                            "svip"
                        } else {
                            "vip"
                        };
                        let state = object_state(item, level, self.now_ms);
                        if state.active == Some(true) {
                            self.apply_level(level, 1.0, Some(true), state.expires_at);
                        }
                    }
                    if matches!(item, Value::Object(_) | Value::Array(_)) {
                        self.visit(item, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
}

/// `qishuiMembershipFromData`：递归扫描任意 JSON 里的会员证据。
pub fn membership_from_data(value: &Value, now_ms: f64) -> Value {
    let mut scanner = Scanner {
        known: false,
        is_vip: false,
        is_svip: false,
        vip_type: 0.0,
        svip_type: 0.0,
        vip_expires: 0.0,
        svip_expires: 0.0,
        visited: 0,
        now_ms,
    };
    if matches!(value, Value::Object(_) | Value::Array(_)) {
        scanner.visit(value, 0);
    }
    if scanner.is_svip {
        scanner.is_vip = true;
    }
    let vip_level = if scanner.is_svip {
        "svip"
    } else if scanner.is_vip {
        "vip"
    } else {
        "none"
    };
    let active_expiries: Vec<f64> = [scanner.vip_expires, scanner.svip_expires]
        .into_iter()
        .filter(|expires| *expires > now_ms)
        .collect();
    let vip_type = if scanner.is_svip {
        scanner.svip_type
    } else {
        scanner.vip_type
    };

    let mut out = Map::new();
    out.insert("membershipKnown".into(), Value::Bool(scanner.known));
    out.insert("vipType".into(), num(vip_type));
    out.insert("vipLevel".into(), Value::String(vip_level.into()));
    out.insert("isVip".into(), Value::Bool(scanner.is_vip));
    out.insert("isSvip".into(), Value::Bool(scanner.is_svip));
    out.insert(
        "vipLabel".into(),
        Value::String(
            match vip_level {
                "svip" => "SVIP",
                "vip" => "VIP",
                _ => "无VIP",
            }
            .into(),
        ),
    );
    // `Math.min(...[])` 是 `Infinity`，但 JS 那行先判了 `activeExpiries.length` ——
    // 空列表给 0。
    let expires_at = if active_expiries.is_empty() {
        0.0
    } else {
        active_expiries.into_iter().fold(f64::INFINITY, f64::min)
    };
    out.insert("expiresAt".into(), num(expires_at));
    Value::Object(out)
}

fn unknown_membership() -> Value {
    json!({
        "membershipKnown": false,
        "vipType": 0,
        "vipLevel": "none",
        "isVip": false,
        "isSvip": false,
        "vipLabel": "无VIP",
        "expiresAt": 0,
    })
}

fn is_object_like(value: &Value) -> bool {
    matches!(value, Value::Object(_) | Value::Array(_))
}

/// `qishuiPlaybackMembershipFromPayload`：只认账号级的会员字段。
pub fn playback_membership_from_payload(payload: &Value, now_ms: f64) -> Value {
    let data = match payload {
        Value::Object(map) => match map.get("data") {
            Some(inner) if js_truthy(inner) => inner.clone(),
            _ => payload.clone(),
        },
        _ if js_truthy(payload) => payload.clone(),
        _ => Value::Object(Map::new()),
    };
    let empty = Map::new();
    let data_map = data.as_object().unwrap_or(&empty);

    let mut trusted: Vec<Value> = Vec::new();
    for key in [
        "user_membership",
        "userMembership",
        "account_membership",
        "accountMembership",
    ] {
        if let Some(candidate) = data_map.get(key) {
            if is_object_like(candidate) {
                trusted.push(candidate.clone());
            }
        }
    }
    for outer in ["user", "account", "me"] {
        if let Some(inner) = data_map
            .get(outer)
            .and_then(Value::as_object)
            .and_then(|map| map.get("membership"))
        {
            if is_object_like(inner) {
                trusted.push(inner.clone());
            }
        }
    }

    if !trusted.is_empty() {
        let trusted_result =
            membership_from_data(&json!({ "membership_sources": trusted }), now_ms);
        if trusted_result["membershipKnown"].as_bool().unwrap_or(false) {
            return trusted_result;
        }
    }
    // `data.membership` / `membership_info` 会被读出来但**不参与判定**：`track_v2`
    // 里它们可能是曲目自己的限制。保持返回"未知"。
    unknown_membership()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_text_collapses_whitespace_and_trims() {
        assert_eq!(normalize_text(&json!(" a \n\n b \t")), "a b");
        assert_eq!(normalize_text(&json!("")), "");
        assert_eq!(normalize_text(&Value::Null), "");
        assert_eq!(normalize_text(&json!(12)), "12");
        assert_eq!(normalize_text(&json!({"a":1})), "[object Object]");
    }

    #[test]
    fn lyric_body_only_unifies_newlines() {
        assert_eq!(normalize_lyric_body(&json!("a\r\n\r\nb")), "a\n\nb");
        assert_eq!(normalize_lyric_body(&json!(" a\r b ")), "a\n b");
    }

    #[test]
    fn lyric_timestamp_pads_to_two_digits() {
        assert_eq!(lyric_timestamp(&json!(0)), "[00:00.00]");
        assert_eq!(lyric_timestamp(&json!(61_234)), "[01:01.23]");
        assert_eq!(lyric_timestamp(&json!(-5)), "[00:00.00]");
        assert_eq!(lyric_timestamp(&json!("abc")), "[00:00.00]");
    }

    #[test]
    fn convert_lyric_returns_input_when_nothing_matched() {
        let out = convert_lyric(&json!("普通歌词\n没有时间戳"));
        assert_eq!(out["lyric"], json!("普通歌词\n没有时间戳"));
        assert_eq!(out["yrc"], json!(""));
    }

    #[test]
    fn convert_lyric_maps_word_timestamps() {
        let out = convert_lyric(&json!("[1000,500]<0,100,0>你<100,100,0>好"));
        assert_eq!(out["lyric"], json!("[00:01.00]你好"));
        assert_eq!(out["yrc"], json!("[1000,500](1000,100,0)你(1100,100,0)好"));
    }

    #[test]
    fn image_url_appends_suffix_only_without_tilde() {
        assert_eq!(
            image_url(&json!("https://a/b.jpg"), "~c5_300x300.jpg"),
            "https://a/b.jpg~c5_300x300.jpg"
        );
        assert_eq!(
            image_url(&json!("https://a/b.jpg~tplv"), "~c5_300x300.jpg"),
            "https://a/b.jpg~tplv"
        );
        assert_eq!(image_url(&json!("/relative.jpg"), "x"), "");
    }

    #[test]
    fn membership_expiry_treats_small_numbers_as_seconds() {
        assert_eq!(
            membership_expiry_millis(&json!(1_780_000_000)),
            1_780_000_000_000.0
        );
        assert_eq!(
            membership_expiry_millis(&json!(1_780_000_000_000i64)),
            1_780_000_000_000.0
        );
        assert_eq!(membership_expiry_millis(&json!(0)), 0.0);
        assert_eq!(membership_expiry_millis(&Value::Null), 0.0);
    }

    #[test]
    fn explicit_flags_handle_numbers_and_words() {
        assert!(explicit_positive(&json!(2)));
        assert!(!explicit_positive(&json!(0)));
        assert!(explicit_positive(&json!("已开通")));
        assert!(explicit_positive(&json!("1.5")));
        assert!(!explicit_positive(&json!("0.0")));
        assert!(explicit_negative(&json!(0)));
        assert!(explicit_negative(&json!("未开通")));
        assert!(!explicit_negative(&json!(true)));
    }

    #[test]
    fn membership_object_state_prefers_level_specific_expiry() {
        let now = 1_780_000_000_000.0;
        // SVIP 过期、VIP 有效：查 vip 时不能被 SVIP 的过期字段带跑。
        let value = json!({
            "svip_expire_time": 1_700_000_000_000i64,
            "vip_expire_time": 1_800_000_000_000i64,
        });
        let state = membership_object_state(&value, "vip", now);
        assert_eq!(state["active"], json!(true));
        assert_eq!(state["expiresAt"], json!(1_800_000_000_000i64));
    }

    #[test]
    fn playback_membership_ignores_generic_block() {
        let now = 1_780_000_000_000.0;
        let payload = json!({ "data": { "membership": { "is_vip": true } } });
        let out = playback_membership_from_payload(&payload, now);
        assert_eq!(out["membershipKnown"], json!(false));
        assert_eq!(out["isVip"], json!(false));
    }
}
