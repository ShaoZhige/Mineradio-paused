//! `server/kugou-api.js` 的**会员判定 / 权益折算 / 音质降级**层。
//!
//! 这是 `kugou-api` 第二刀。第一刀（[`crate::kugou_credentials`]）搬的是"谁在请求"，
//! 这一刀搬"这个人有什么权益"：从 payload 里扫出会员记录、聚合成一份会员状态、
//! 再把权益折算成"能播什么、能到哪个音质"。
//!
//! # 只有读源码才看得见的边角
//!
//! 1. **`kugouTimeState` 一次调用只取一次 `Date.now()`**。它先在函数开头算好
//!    `nowSec` / `nowMs`，之后每个字段都用同一对值。所以 Rust 侧只需要一个
//!    `now_ms` 参数，不是"每个字段读一次钟"。
//! 2. **`kugouNumberFieldState` 把数组也当对象**（`typeof [] === 'object'`）。
//!    这里没有先 `Array.isArray` 排除，与 `kugouObjectUserId` 的写法**不同** ——
//!    后者明确排除数组。两处都照抄，别统一。
//! 3. **`collectKugouVipObjects` 的 `mapUserId` 来自键名**：只有当键是
//!    `/^\d{4,}$/`（4 位以上纯数字，QQ 号那种）时才当作用户 id 边界；
//!    不匹配就继承父级的 id。
//! 4. **`kugouMembershipRecordState` 的 webRole 分支是"全有或全无"**：
//!    `webRoleState.present` 为真时，`vipType` 直接取 `webRole` 本身（不是 1），
//!    并且 `expiresAt` 只取 `vipExpiry`（SVIP 到期时间在这一支里**不参与**）。
//! 5. **`normalizeKugouVipPayloadV2` 里 `apiStates` 会被 webRole 状态替换**：
//!    只要 `isWebRolePayload` 且存在 `webRoleKnown` 的记录，`apiStates` 就整个换成
//!    那几条 —— 不是"合并"，原来的 vip-api 记录会被丢掉。
//! 6. **`kugouEffectiveQuality` 不看 `canPlayMusicPackageTracks`**：只有
//!    music-package 的用户拿到的仍是 `standard`。这是源码行为，别"修好"。
//! 7. **`expiresAt` 取的是 `Math.min(...activeExpiries)`**：多条会员记录取**最早**
//!    到期的那条（保守），不是最晚。音乐包同理。
//! 8. **`stabilizeKugouVipProbe` 的 24 条上限按 `at` 升序淘汰**，稳定排序下
//!    同 `at` 先插的先进先出。Map 的 `set` 对已存在的键**不改位置**，Rust 的
//!    [`InMemoryVipHistory`] 照这个语义实现。
//! 9. **无时区的日期串按 UTC 解释**：JS 的 `Date.parse('2026-01-02T03:04')` 按本地
//!    时区，录制时把 `TZ` 钉成 `UTC`，与 [`crate::qq_vip::js_date_parse`] 一致。
//!    真实接口的到期字段都是数字秒，这条只影响手写 payload。

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::js::{js_number, js_object_keys, js_string, js_trim, js_truthy, num};
use crate::kugou_credentials::{
    extract_auth, first_positive_number, object_has_membership_signal, object_user_id,
    truthy_param, KugouAuth,
};

/// `KUGOU_VIP_STALE_POSITIVE_GRACE_MS`：已验证会员的宽限期，10 分钟。
pub const VIP_STALE_POSITIVE_GRACE_MS: f64 = 600_000.0;

/// `kugouVerifiedVipHistory` 的容量上限。
pub const VIP_HISTORY_LIMIT: usize = 24;

/// `collectKugouVipObjects` 的深度上限。
pub const MAX_VIP_WALK_DEPTH: usize = 6;

const VIP_TYPE_KEYS: &[&str] = &[
    "vipType",
    "vip_type",
    "VIPType",
    "isVIP",
    "isVip",
    "is_vip",
    "vip_level",
    "vipLevel",
    "music_vip_level",
    "musicVipLevel",
    "m_type",
    "p_type",
    "vip_y_type",
    "union_vip_type",
    "user_vip_type",
    "vip_status",
    "member_type",
    "member_level",
    "vip",
];

const SVIP_TYPE_KEYS: &[&str] = &[
    "svipType",
    "svip_type",
    "SVIPType",
    "isSVIP",
    "isSvip",
    "is_svip",
    "superVip",
    "super_vip",
    "superVipLevel",
    "super_vip_level",
    "super_vip_type",
    "luxury_vip_type",
    "vip_luxury_type",
    "svip_level",
    "svip_status",
    "svip",
];

const VIP_EXPIRY_KEYS: &[&str] = &[
    "vip_end_time",
    "vipEndTime",
    "vip_expire_time",
    "vipExpireTime",
    "vip_expire",
    "vipExpire",
    "music_vip_end_time",
    "musicVipEndTime",
    "raw_vip_end_time",
    "rawVipEndTime",
    "rawvipendtime",
];

const SVIP_EXPIRY_KEYS: &[&str] = &[
    "svip_end_time",
    "svipEndTime",
    "svip_expire_time",
    "svipExpireTime",
    "super_vip_end_time",
    "superVipEndTime",
    "luxury_vip_end_time",
    "luxuryVipEndTime",
];

const MUSIC_PACKAGE_EXPIRY_KEYS: &[&str] = &[
    "music_end_time",
    "musicEndTime",
    "music_expire_time",
    "musicExpireTime",
    "raw_music_end_time",
    "rawMusicEndTime",
    "rawmusicendtime",
];

pub(crate) const WEB_ROLE_KEYS: &[&str] = &[
    "role",
    "user_type",
    "userType",
    "usertype",
    "user_y_type",
    "userYType",
    "userytype",
    "y_type",
    "yType",
    "ytype",
];

const WEB_VIP_ROLES: &[f64] = &[1.0, 2.0];
const WEB_SVIP_ROLES: &[f64] = &[6.0, 11.0, 13.0];
const WEB_MUSIC_PACKAGE_ROLES: &[f64] = &[31.0, 33.0];

// ---------- 时间状态 ----------

/// `kugouMembershipTime`：数字优先，其次严格形状的日期串。
///
/// 正则 `^\d{4}-\d{2}-\d{2}(?:[ T]\d{2}:\d{2}(?::\d{2})?)?$` 是**全锚定**的，
/// 所以 `2026-1-2` 与 `2026-01-02T03` 都不算。
pub fn membership_time(value: &Value) -> f64 {
    let numeric = js_number(value);
    if numeric.is_finite() && numeric > 0.0 {
        return numeric;
    }
    let text = if js_truthy(value) {
        js_string(value)
    } else {
        String::new()
    };
    let text = js_trim(&text);
    if !matches_membership_date(text) {
        return 0.0;
    }
    // `text.replace(' ', 'T')` 只换第一个空格。
    let normalized = text.replacen(' ', "T", 1);
    let parsed = crate::qq_vip::js_date_parse(&normalized);
    if parsed.is_finite() && parsed > 0.0 {
        parsed
    } else {
        0.0
    }
}

fn matches_membership_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    if !take_exact_digits(bytes, &mut index, 4) {
        return false;
    }
    if !take_literal(bytes, &mut index, b'-') {
        return false;
    }
    if !take_exact_digits(bytes, &mut index, 2) {
        return false;
    }
    if !take_literal(bytes, &mut index, b'-') {
        return false;
    }
    if !take_exact_digits(bytes, &mut index, 2) {
        return false;
    }
    if index == bytes.len() {
        return true;
    }
    if bytes[index] != b' ' && bytes[index] != b'T' {
        return false;
    }
    index += 1;
    if !take_exact_digits(bytes, &mut index, 2) {
        return false;
    }
    if !take_literal(bytes, &mut index, b':') {
        return false;
    }
    if !take_exact_digits(bytes, &mut index, 2) {
        return false;
    }
    if index == bytes.len() {
        return true;
    }
    if !take_literal(bytes, &mut index, b':') {
        return false;
    }
    if !take_exact_digits(bytes, &mut index, 2) {
        return false;
    }
    index == bytes.len()
}

fn take_exact_digits(bytes: &[u8], index: &mut usize, count: usize) -> bool {
    if *index + count > bytes.len() {
        return false;
    }
    for offset in 0..count {
        if !bytes[*index + offset].is_ascii_digit() {
            return false;
        }
    }
    *index += count;
    true
}

fn take_literal(bytes: &[u8], index: &mut usize, literal: u8) -> bool {
    if *index < bytes.len() && bytes[*index] == literal {
        *index += 1;
        true
    } else {
        false
    }
}

/// `kugouTimeState` 的结果。`invalid` 只用于内部记账（聚合时用不到），
/// 之所以留着是因为它是源码返回对象的一部分。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TimeState {
    pub present: bool,
    pub valid: bool,
    pub invalid: bool,
    pub future: bool,
    pub expires_at: f64,
}

impl TimeState {
    /// 键序与 JS 的返回对象一致（回放按 `js_stringify` 比字节）。
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("present".into(), Value::Bool(self.present));
        out.insert("valid".into(), Value::Bool(self.valid));
        out.insert("invalid".into(), Value::Bool(self.invalid));
        out.insert("future".into(), Value::Bool(self.future));
        out.insert("expiresAt".into(), num(self.expires_at));
        Value::Object(out)
    }
}

/// `kugouTimeState(objects, keys)`。
pub fn time_state(objects: &[Value], keys: &[&str], now_ms: f64) -> TimeState {
    let now_sec = (now_ms / 1000.0).floor();
    let mut state = TimeState::default();
    for object in objects {
        if !object.is_object() {
            continue;
        }
        for key in keys {
            let Some(raw) = object.get(*key) else {
                continue;
            };
            if raw.is_null() {
                continue;
            }
            if js_trim(&js_string(raw)).is_empty() {
                continue;
            }
            if js_number(raw) == 0.0 {
                continue;
            }
            state.present = true;
            let value = membership_time(raw);
            if !value.is_finite() || value <= 0.0 {
                state.invalid = true;
                continue;
            }
            if value > 100_000_000_000.0 {
                state.valid = true;
                if value > now_ms {
                    state.future = true;
                    state.expires_at = state.expires_at.max(value);
                }
            } else if value > 1_000_000_000.0 {
                state.valid = true;
                if value > now_sec {
                    state.future = true;
                    state.expires_at = state.expires_at.max(value * 1000.0);
                }
            } else {
                state.invalid = true;
            }
        }
    }
    state
}

/// `kugouNumberFieldState` 的结果。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct NumberFieldState {
    pub present: bool,
    pub valid: bool,
    pub value: f64,
}

impl NumberFieldState {
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("present".into(), Value::Bool(self.present));
        out.insert("valid".into(), Value::Bool(self.valid));
        out.insert("value".into(), num(self.value));
        Value::Object(out)
    }
}

/// 取属性：对象走 `get`，数组还要支持 `"0"` 这类下标键（JS 里 `arr['0']` 是有效的）。
fn field_of(object: &Value, key: &str) -> Option<Value> {
    if let Some(value) = object.get(key) {
        return Some(value.clone());
    }
    let index = key.parse::<usize>().ok()?;
    object.get(index).cloned()
}

/// `kugouNumberFieldState(objects, keys)`。
///
/// 注意：JS 里 `typeof [] === 'object'`，这里**不排除数组**（与
/// [`crate::kugou_credentials::object_user_id`] 相反）。
pub fn number_field_state(objects: &[Value], keys: &[&str]) -> NumberFieldState {
    for object in objects {
        if !js_truthy(object) || !(object.is_object() || object.is_array()) {
            continue;
        }
        for key in keys {
            let Some(raw) = field_of(object, key) else {
                continue;
            };
            if raw.is_null() {
                continue;
            }
            if js_trim(&js_string(&raw)).is_empty() {
                continue;
            }
            let value = js_number(&raw);
            let usable = value.is_finite() && value >= 0.0;
            return NumberFieldState {
                present: true,
                valid: usable,
                value: if usable { value } else { 0.0 },
            };
        }
    }
    NumberFieldState::default()
}

// ---------- 单条记录的状态 ----------

/// `kugouMembershipRecordState` 的内部形态。
#[derive(Debug, Clone, PartialEq)]
pub struct RecordState {
    pub known: bool,
    pub is_vip: bool,
    pub is_svip: bool,
    pub vip_type: f64,
    pub svip_type: f64,
    pub web_role: f64,
    pub web_role_known: bool,
    pub has_music_package: bool,
    pub music_package_type: f64,
    pub music_package_expires_at: f64,
    pub membership_tier: &'static str,
    pub expires_at: f64,
}

impl RecordState {
    /// 键序与 JS 字面量一致。
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("known".into(), Value::Bool(self.known));
        out.insert("isVip".into(), Value::Bool(self.is_vip));
        out.insert("isSvip".into(), Value::Bool(self.is_svip));
        out.insert("vipType".into(), num(self.vip_type));
        out.insert("svipType".into(), num(self.svip_type));
        out.insert("webRole".into(), num(self.web_role));
        out.insert("webRoleKnown".into(), Value::Bool(self.web_role_known));
        out.insert(
            "hasMusicPackage".into(),
            Value::Bool(self.has_music_package),
        );
        out.insert("musicPackageType".into(), num(self.music_package_type));
        out.insert(
            "musicPackageExpiresAt".into(),
            num(self.music_package_expires_at),
        );
        out.insert(
            "membershipTier".into(),
            Value::String(self.membership_tier.into()),
        );
        out.insert("expiresAt".into(), num(self.expires_at));
        Value::Object(out)
    }
}

/// `kugouMembershipRecordState(value, { allowWebRole })`。
pub fn membership_record_state(value: &Value, allow_web_role: bool, now_ms: f64) -> RecordState {
    let known = object_has_membership_signal(value, allow_web_role);
    let vip_type = first_positive_number(std::slice::from_ref(value), VIP_TYPE_KEYS);
    let svip_type = first_positive_number(std::slice::from_ref(value), SVIP_TYPE_KEYS);
    let vip_expiry = time_state(std::slice::from_ref(value), VIP_EXPIRY_KEYS, now_ms);
    let svip_expiry = time_state(std::slice::from_ref(value), SVIP_EXPIRY_KEYS, now_ms);
    let music_package_expiry = time_state(
        std::slice::from_ref(value),
        MUSIC_PACKAGE_EXPIRY_KEYS,
        now_ms,
    );
    let web_role_state = if allow_web_role {
        number_field_state(std::slice::from_ref(value), WEB_ROLE_KEYS)
    } else {
        NumberFieldState::default()
    };

    if web_role_state.present {
        let web_role = web_role_state.value;
        let role_is_vip = web_role_state.valid && WEB_VIP_ROLES.contains(&web_role);
        let role_is_svip = web_role_state.valid && WEB_SVIP_ROLES.contains(&web_role);
        let role_has_music_package =
            web_role_state.valid && WEB_MUSIC_PACKAGE_ROLES.contains(&web_role);
        let role_expiry_current = !vip_expiry.present || (vip_expiry.valid && vip_expiry.future);
        let music_package_expiry_current = !music_package_expiry.present
            || (music_package_expiry.valid && music_package_expiry.future);
        let is_svip = role_is_svip && role_expiry_current;
        let is_vip = (role_is_vip || role_is_svip) && role_expiry_current;
        let has_music_package = role_has_music_package && music_package_expiry_current;
        return RecordState {
            known: true,
            is_vip,
            is_svip,
            vip_type: if is_vip { web_role } else { 0.0 },
            svip_type: if is_svip { web_role } else { 0.0 },
            web_role,
            web_role_known: true,
            has_music_package,
            music_package_type: if has_music_package { web_role } else { 0.0 },
            music_package_expires_at: if has_music_package {
                music_package_expiry.expires_at
            } else {
                0.0
            },
            membership_tier: tier_name(is_svip, is_vip, has_music_package),
            expires_at: if is_vip { vip_expiry.expires_at } else { 0.0 },
        };
    }

    // `value && value.isSvip === true && !svipExpiry.present`
    let flag_svip = !svip_expiry.present && value.get("isSvip") == Some(&Value::Bool(true));
    let flag_vip = !vip_expiry.present && value.get("isVip") == Some(&Value::Bool(true));
    let is_svip = svip_expiry.future || (svip_type > 0.0 && !svip_expiry.present) || flag_svip;
    let is_vip =
        is_svip || vip_expiry.future || (vip_type > 0.0 && !vip_expiry.present) || flag_vip;
    RecordState {
        known,
        is_vip,
        is_svip,
        vip_type,
        svip_type,
        web_role: 0.0,
        web_role_known: false,
        has_music_package: false,
        music_package_type: 0.0,
        music_package_expires_at: 0.0,
        membership_tier: tier_name(is_svip, is_vip, false),
        expires_at: (if is_vip { vip_expiry.expires_at } else { 0.0 }).max(if is_svip {
            svip_expiry.expires_at
        } else {
            0.0
        }),
    }
}

fn tier_name(is_svip: bool, is_vip: bool, has_music_package: bool) -> &'static str {
    if is_svip {
        "svip"
    } else if is_vip {
        "vip"
    } else if has_music_package {
        "music-package"
    } else {
        "none"
    }
}

// ---------- payload 遍历 ----------

/// `collectKugouVipObjects`：先父后子、深度优先。
///
/// 数组本身不进结果（只递归元素），对象才 `push`。
pub fn collect_vip_objects(
    value: &Value,
    expected_user_id: &str,
    inherited_user_id: &str,
) -> Vec<Value> {
    let mut out = Vec::new();
    walk_vip_objects(value, &mut out, 0, expected_user_id, inherited_user_id);
    out
}

fn walk_vip_objects(
    value: &Value,
    out: &mut Vec<Value>,
    depth: usize,
    expected_user_id: &str,
    inherited_user_id: &str,
) {
    if depth > MAX_VIP_WALK_DEPTH || value.is_null() {
        return;
    }
    if let Value::Array(items) = value {
        for item in items {
            walk_vip_objects(item, out, depth + 1, expected_user_id, inherited_user_id);
        }
        return;
    }
    if !value.is_object() {
        return;
    }
    let object_user_id = object_user_id(value);
    let scoped_user_id = if !object_user_id.is_empty() {
        object_user_id
    } else {
        inherited_user_id.to_string()
    };
    if !expected_user_id.is_empty()
        && !scoped_user_id.is_empty()
        && scoped_user_id != expected_user_id
    {
        return;
    }
    out.push(value.clone());
    for key in js_object_keys(value) {
        let Some(child) = value.get(&key) else {
            continue;
        };
        if !(child.is_object() || child.is_array()) {
            continue;
        }
        // 键名是 4 位以上纯数字时才当用户 id；否则继承父级。
        let map_user_id = if is_numeric_user_key(&key) {
            key.clone()
        } else {
            String::new()
        };
        if !expected_user_id.is_empty()
            && !map_user_id.is_empty()
            && map_user_id != expected_user_id
        {
            continue;
        }
        let next_inherited = if !map_user_id.is_empty() {
            map_user_id
        } else {
            scoped_user_id.clone()
        };
        walk_vip_objects(child, out, depth + 1, expected_user_id, &next_inherited);
    }
}

fn is_numeric_user_key(key: &str) -> bool {
    key.len() >= 4 && key.bytes().all(|byte| byte.is_ascii_digit())
}

// ---------- 聚合 ----------

/// `normalizeKugouVipPayloadV2(payload, fallback)`。
pub fn normalize_vip_payload_v2(payload: &Value, fallback: &Value, now_ms: f64) -> Value {
    let data = pick_membership_data(payload);
    let membership_stale = payload
        .get("__kugouMembershipStale")
        .map(js_truthy)
        .unwrap_or(false);
    let membership_origin: String = payload
        .get("__kugouMembershipOrigin")
        .filter(|value| js_truthy(value))
        .map(js_string)
        .unwrap_or_default();
    let is_web_role_payload = membership_origin == "kugou-web-roleinfo";
    let expected_user_id = first_truthy_text(fallback, &["userid", "userId"]);
    let expected_user_id = expected_user_id
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect::<String>();

    let payload_objects = collect_vip_objects(&data, &expected_user_id, "");
    let mut api_states: Vec<RecordState> = payload_objects
        .iter()
        .map(|value| membership_record_state(value, is_web_role_payload, now_ms))
        .filter(|state| state.known)
        .collect();
    if is_web_role_payload {
        let authoritative: Vec<RecordState> = api_states
            .iter()
            .filter(|state| state.web_role_known)
            .cloned()
            .collect();
        if !authoritative.is_empty() {
            api_states = authoritative;
        }
    }
    let api_membership_known = !api_states.is_empty();
    let fallback_membership_known = fallback.get("membershipKnown") == Some(&Value::Bool(true));
    let fallback_state = if fallback_membership_known {
        Some(membership_record_state(fallback, false, now_ms))
    } else {
        None
    };
    let states = if api_membership_known {
        api_states
    } else {
        Vec::new()
    };

    let active_states: Vec<&RecordState> = states.iter().filter(|state| state.is_vip).collect();
    let is_svip = active_states.iter().any(|state| state.is_svip);
    let is_vip = is_svip || !active_states.is_empty();
    let vip_type = active_states
        .iter()
        .fold(0.0f64, |max, state| max.max(state.vip_type));
    let svip_type = active_states
        .iter()
        .fold(0.0f64, |max, state| max.max(state.svip_type));
    let music_package_type = states
        .iter()
        .fold(0.0f64, |max, state| max.max(state.music_package_type));
    let has_music_package = music_package_type > 0.0;
    let music_package_expiries: Vec<f64> = states
        .iter()
        .map(|state| number_or_zero(state.music_package_expires_at))
        .filter(|value| *value != 0.0)
        .collect();
    let web_role = states
        .iter()
        .fold(0.0f64, |max, state| max.max(state.web_role));
    let active_expiries: Vec<f64> = active_states
        .iter()
        .map(|state| number_or_zero(state.expires_at))
        .filter(|value| *value != 0.0)
        .collect();
    let vip_level = tier_name(is_svip, is_vip, false);
    let fresh_source = if is_web_role_payload {
        "kugou-web-roleinfo"
    } else {
        "kugou-vip-api"
    };
    let stale_source = if is_web_role_payload {
        "kugou-web-roleinfo-stale"
    } else {
        "kugou-vip-api-stale"
    };

    let mut out = Map::new();
    out.insert(
        "vipType".into(),
        num(if is_svip {
            vip_type.max(svip_type)
        } else {
            vip_type
        }),
    );
    out.insert("svipType".into(), num(svip_type));
    out.insert("vipLevel".into(), Value::String(vip_level.into()));
    out.insert("isVip".into(), Value::Bool(is_vip));
    out.insert("isSvip".into(), Value::Bool(is_svip));
    out.insert("webRole".into(), num(web_role));
    out.insert("hasMusicPackage".into(), Value::Bool(has_music_package));
    out.insert("musicPackageType".into(), num(music_package_type));
    out.insert(
        "musicPackageExpiresAt".into(),
        num(min_or_zero(&music_package_expiries)),
    );
    out.insert(
        "membershipTier".into(),
        Value::String(tier_name(is_svip, is_vip, has_music_package).into()),
    );
    out.insert("membershipKnown".into(), Value::Bool(api_membership_known));
    out.insert(
        "membershipVerified".into(),
        Value::Bool(api_membership_known && !membership_stale),
    );
    out.insert("membershipStale".into(), Value::Bool(membership_stale));
    out.insert(
        "vipSyncState".into(),
        Value::String(
            if membership_stale {
                "stale_positive"
            } else if api_membership_known {
                "checked"
            } else {
                "unknown"
            }
            .into(),
        ),
    );
    out.insert(
        "membershipSource".into(),
        Value::String(
            if api_membership_known {
                if membership_stale {
                    stale_source
                } else {
                    fresh_source
                }
            } else if fallback_membership_known {
                "kugou-cookie-hint"
            } else {
                "none"
            }
            .into(),
        ),
    );
    out.insert("expiresAt".into(), num(min_or_zero(&active_expiries)));
    out.insert(
        "membershipHintLevel".into(),
        Value::String(
            match &fallback_state {
                Some(state) if state.is_svip => "svip",
                Some(state) if state.is_vip => "vip",
                _ if fallback_membership_known => "none",
                _ => "unknown",
            }
            .into(),
        ),
    );
    Value::Object(out)
}

fn pick_membership_data(payload: &Value) -> Value {
    if !js_truthy(payload) {
        return json!({});
    }
    for key in ["data", "result", "vip"] {
        if let Some(value) = payload.get(key) {
            if js_truthy(value) {
                return value.clone();
            }
        }
    }
    payload.clone()
}

fn first_truthy_text(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(field) = value.get(*key) {
            if js_truthy(field) {
                return js_string(field);
            }
        }
    }
    String::new()
}

fn number_or_zero(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// `Math.min(...values)`；空数组兜底成 `0`（JS 那边调用点都有长度判断）。
fn min_or_zero(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().copied().fold(f64::INFINITY, f64::min)
    }
}

// ---------- 权益与音质 ----------

/// `kugouMembershipRights(status)`。
pub fn membership_rights(status: &Value, now_ms: f64) -> Value {
    let flag = |key: &str| status.get(key) == Some(&Value::Bool(true));
    let text = |key: &str| status.get(key).map(js_string).unwrap_or_default();
    let vip_level = text("vipLevel");

    let is_svip = flag("isSvip") || vip_level == "svip";
    let is_vip = is_svip || flag("isVip") || vip_level == "vip";
    let has_music_package =
        flag("hasMusicPackage") || js_number(&status_value(status, "musicPackageType")) > 0.0;
    let membership_known = flag("membershipKnown");
    let verified = flag("membershipVerified");
    let membership_source = text("membershipSource");
    let stale = flag("membershipStale")
        || text("vipSyncState") == "stale_positive"
        || membership_source.ends_with("-stale");
    let expires_at = number_or_zero(js_number(&status_value(status, "expiresAt")));
    let music_package_expires_at =
        number_or_zero(js_number(&status_value(status, "musicPackageExpiresAt")));
    let playback_ready = flag("playbackReady") || flag("playbackKeyReady");

    // 新鲜的、账号维度的官方响应本身就是权威的 —— 某个端点漏了到期字段不该立刻降级。
    let entitlement_current =
        verified && !stale && playback_ready && (expires_at <= 0.0 || expires_at > now_ms);
    let entitled_svip = entitlement_current && is_svip;
    let entitled_vip = entitlement_current && is_vip;
    let entitled_music_package = verified
        && !stale
        && playback_ready
        && has_music_package
        && (music_package_expires_at <= 0.0 || music_package_expires_at > now_ms);

    let mut out = Map::new();
    out.insert(
        "level".into(),
        Value::String(
            if is_svip {
                "svip"
            } else if is_vip {
                "vip"
            } else {
                "none"
            }
            .into(),
        ),
    );
    out.insert(
        "membershipTier".into(),
        Value::String(tier_name(is_svip, is_vip, has_music_package).into()),
    );
    out.insert("hasMusicPackage".into(), Value::Bool(has_music_package));
    out.insert("membershipKnown".into(), Value::Bool(membership_known));
    out.insert("verified".into(), Value::Bool(verified));
    out.insert("stale".into(), Value::Bool(stale));
    out.insert("expiresAt".into(), num(expires_at));
    out.insert(
        "musicPackageExpiresAt".into(),
        num(music_package_expires_at),
    );
    out.insert(
        "syncState".into(),
        Value::String(
            status
                .get("vipSyncState")
                .filter(|value| js_truthy(value))
                .map(js_string)
                .unwrap_or_else(|| {
                    if membership_known {
                        "checked"
                    } else {
                        "unknown"
                    }
                    .into()
                }),
        ),
    );
    out.insert("canPlayVipTracks".into(), Value::Bool(entitled_vip));
    out.insert("canPlaySvipTracks".into(), Value::Bool(entitled_svip));
    out.insert(
        "canPlayMusicPackageTracks".into(),
        Value::Bool(entitled_music_package),
    );
    out.insert(
        "maxQuality".into(),
        Value::String(
            if entitled_svip {
                "hires"
            } else if entitled_vip {
                "lossless"
            } else {
                "standard"
            }
            .into(),
        ),
    );
    Value::Object(out)
}

fn status_value(status: &Value, key: &str) -> Value {
    status.get(key).cloned().unwrap_or(Value::Null)
}

/// `kugouEffectiveQuality(requestedQuality, membership)`。
pub fn effective_quality(requested: &Value, membership: &Value, now_ms: f64) -> String {
    let requested = normalize_quality_preference(requested);
    let rights = membership_rights(membership, now_ms);
    if rights.get("canPlaySvipTracks") == Some(&Value::Bool(true)) {
        return requested;
    }
    if rights.get("canPlayVipTracks") != Some(&Value::Bool(true)) {
        return "standard".to_string();
    }
    if requested == "jymaster" || requested == "hires" {
        "lossless".to_string()
    } else {
        requested
    }
}

/// `normalizeQualityPreference(q)`。
pub fn normalize_quality_preference(value: &Value) -> String {
    // `String(q || 'standard')`：假值（含 `0`、空串）一律兜底成 `standard`。
    let text = if js_truthy(value) {
        js_string(value).to_lowercase()
    } else {
        "standard".to_string()
    };
    if matches!(
        text.as_str(),
        "jymaster" | "hires" | "lossless" | "exhigh" | "standard"
    ) {
        text
    } else {
        "standard".to_string()
    }
}

/// `kugouQualityParam(requestedQuality)`：返回字符串或数字，保持 JS 的原始类型。
pub fn quality_param(requested: &Value) -> Value {
    match normalize_quality_preference(requested).as_str() {
        "jymaster" => Value::String("viper_tape".into()),
        "hires" => Value::String("hires".into()),
        "lossless" => Value::String("flac".into()),
        "exhigh" => num(320.0),
        _ => num(128.0),
    }
}

/// `kugouQualityFromParam(param, fallbackLevel)`。
pub fn quality_from_param(param: &Value, fallback: &Value) -> String {
    let text = match param {
        Value::Null => String::new(),
        other => js_string(other).to_lowercase(),
    };
    if text == "viper_tape" || text == "jymaster" {
        return "jymaster".into();
    }
    if text == "hires" || text == "hi_res" {
        return "hires".into();
    }
    if text == "flac" || text == "lossless" || text == "sq" {
        return "lossless".into();
    }
    let numeric = js_number(param);
    if numeric >= 320.0 || text == "320" || text == "exhigh" || text == "hq" {
        return "exhigh".into();
    }
    if numeric >= 192.0 {
        return "exhigh".into();
    }
    normalize_quality_preference(fallback)
}

/// `kugouPlaybackParamsRequireVip(params)`。
pub fn playback_params_require_vip(params: &Value) -> bool {
    let pick = |keys: &[&str]| first_truthy_value(params, keys);
    let privilege = number_or_zero(js_number(&pick(&[
        "privilege",
        "Privilege",
        "mediaPrivilege",
        "media_privilege",
    ])));
    let fee = number_or_zero(js_number(&pick(&["fee", "Fee"])));
    truthy_param(&pick(&["vipRequired"]))
        || truthy_param(&pick(&["needVip"]))
        || truthy_param(&pick(&["onlyVipPlayable"]))
        || fee > 0.0
        || privilege >= 9.0
}

fn first_truthy_value(value: &Value, keys: &[&str]) -> Value {
    for key in keys {
        if let Some(field) = value.get(*key) {
            if js_truthy(field) {
                return field.clone();
            }
        }
    }
    Value::Null
}

// ---------- 缓存键 ----------

/// `kugouPlaybackCacheScope(auth, membership)`。
pub fn playback_cache_scope(auth: &KugouAuth, membership: &Value, now_ms: f64) -> String {
    let rights = membership_rights(membership, now_ms);
    let read = |key: &str| rights.get(key) == Some(&Value::Bool(true));
    let tier = if read("canPlaySvipTracks") {
        "svip"
    } else if read("canPlayVipTracks") {
        "vip"
    } else if read("canPlayMusicPackageTracks") {
        "music-package"
    } else {
        "none"
    };
    let identity = [
        if auth.userid.is_empty() {
            "guest".to_string()
        } else {
            auth.userid.clone()
        },
        auth.token.clone(),
        auth.mid.clone(),
        tier.to_string(),
    ]
    .join("|");
    sha256_hex(&identity)[..20].to_string()
}

/// `kugouVipCacheKey(auth)`。
pub fn vip_cache_key(auth: &KugouAuth) -> String {
    let identity = [
        if auth.userid.is_empty() {
            "0".to_string()
        } else {
            auth.userid.clone()
        },
        auth.token.clone(),
        auth.mid.clone(),
        auth.dfid.clone(),
    ]
    .join("\n");
    format!("vip|{}", sha256_hex(&identity))
}

fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

// ---------- 已验证会员的历史（抗抖动） ----------

/// 一条"已验证会员"的历史记录。
#[derive(Debug, Clone, PartialEq)]
pub struct VipHistoryEntry {
    pub payload: Value,
    pub stale_until: f64,
    pub at: f64,
}

/// `kugouVerifiedVipHistory` 的存储抽象。
///
/// `set` 对已存在的键**只换值、不换位置** —— 这是 `Map` 的语义，淘汰顺序依赖它。
pub trait VipHistoryStore {
    fn get(&self, key: &str) -> Option<VipHistoryEntry>;
    fn set(&mut self, key: &str, entry: VipHistoryEntry);
    fn delete(&mut self, key: &str);
    fn clear(&mut self);
    fn len(&self) -> usize;
    fn entries(&self) -> Vec<(String, VipHistoryEntry)>;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 默认实现：保插入序的 `Vec`（上限 24，够小，不值得上 `IndexMap`）。
#[derive(Debug, Default)]
pub struct InMemoryVipHistory {
    items: Vec<(String, VipHistoryEntry)>,
}

impl VipHistoryStore for InMemoryVipHistory {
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

/// `stabilizeKugouVipProbe(cacheKey, payload, auth, now)`。
///
/// `now` 为 `None` 时等价于 JS 的 `Number(now) || Date.now()` —— 即"没给就用当前时刻"，
/// 但 Rust 不自己读钟，由调用方决定。
pub fn stabilize_vip_probe<S: VipHistoryStore>(
    store: &mut S,
    cache_key: &str,
    payload: &Value,
    auth: Option<&KugouAuth>,
    now_ms: f64,
) -> Value {
    let fallback = match auth {
        Some(auth) => json!({ "userid": auth.userid }),
        None => json!({ "userid": Value::Null }),
    };
    let parsed = normalize_vip_payload_v2(payload, &fallback, now_ms);
    let verified = parsed.get("membershipVerified") == Some(&Value::Bool(true));
    let known = parsed.get("membershipKnown") == Some(&Value::Bool(true));

    if verified && known {
        let is_vip = parsed.get("isVip") == Some(&Value::Bool(true));
        if !is_vip {
            store.delete(cache_key);
            return payload.clone();
        }
        let entitlement_expiry = number_or_zero(js_number(&status_value(&parsed, "expiresAt")));
        if entitlement_expiry <= now_ms {
            store.delete(cache_key);
            return payload.clone();
        }
        let stale_until = (now_ms + VIP_STALE_POSITIVE_GRACE_MS).min(entitlement_expiry);
        store.set(
            cache_key,
            VipHistoryEntry {
                payload: payload.clone(),
                stale_until,
                at: now_ms,
            },
        );
        while store.len() > VIP_HISTORY_LIMIT {
            let mut ranked = store.entries();
            // 稳定排序：`at` 相同则先插入的先淘汰。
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
            store.delete(&oldest);
        }
        return payload.clone();
    }

    let previous = store.get(cache_key);
    let unknown_flag = payload
        .get("__kugouMembershipUnknown")
        .map(js_truthy)
        .unwrap_or(false);
    if let Some(previous) = &previous {
        if unknown_flag && now_ms < previous.stale_until {
            let mut out = match &previous.payload {
                Value::Object(map) => map.clone(),
                other => {
                    let mut map = Map::new();
                    map.insert("__value".into(), other.clone());
                    map
                }
            };
            out.insert("__kugouMembershipStale".into(), Value::Bool(true));
            out.insert(
                "__kugouMembershipStaleUntil".into(),
                num(previous.stale_until),
            );
            return Value::Object(out);
        }
    }
    if let Some(previous) = &previous {
        if now_ms >= previous.stale_until {
            store.delete(cache_key);
        }
    }
    payload.clone()
}

// ---------- 播放状态附加 ----------

/// `attachKugouPlaybackStatus(payload, cookie, auth, membership)`。
///
/// `auth` 为 `None` 时从 `cookie` 现解一份；`membership` 为 `None` 时用
/// `normalizeKugouVipPayloadV2(null, auth)` 兜底。
pub fn attach_playback_status(
    payload: &Value,
    cookie: &Value,
    auth: Option<&KugouAuth>,
    membership: Option<&Value>,
    now_ms: f64,
) -> Value {
    let owned_auth;
    let auth = match auth {
        Some(auth) => auth,
        None => {
            owned_auth = extract_auth(cookie);
            &owned_auth
        }
    };
    let owned_membership;
    let vip = match membership {
        Some(membership) => membership,
        None => {
            owned_membership =
                normalize_vip_payload_v2(&Value::Null, &json!({ "userid": auth.userid }), now_ms);
            &owned_membership
        }
    };

    let mut out = match payload {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    let field = |key: &str| vip.get(key).cloned().unwrap_or(Value::Null);
    let flag = |key: &str| vip.get(key).map(js_truthy).unwrap_or(false);

    out.insert("loggedIn".into(), Value::Bool(auth.logged_in));
    out.insert("playbackReady".into(), Value::Bool(auth.playback_ready));
    out.insert("playbackKeyReady".into(), Value::Bool(auth.playback_ready));
    // 这五个是**原样透传**：JS 的 `Object.assign` 会把 `undefined` 也写进去，
    // 随后 `JSON.stringify` 丢掉整个键。所以这里"没有就不插"，不能插 `null`。
    for key in ["vipType", "svipType", "vipLevel", "isVip", "isSvip"] {
        if let Some(value) = vip.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }
    out.insert(
        "hasMusicPackage".into(),
        Value::Bool(flag("hasMusicPackage")),
    );
    out.insert(
        "musicPackageType".into(),
        num(number_or_zero(js_number(&field("musicPackageType")))),
    );
    out.insert(
        "musicPackageExpiresAt".into(),
        num(number_or_zero(js_number(&field("musicPackageExpiresAt")))),
    );
    out.insert(
        "membershipTier".into(),
        Value::String(if js_truthy(&field("membershipTier")) {
            js_string(&field("membershipTier"))
        } else if js_truthy(&field("vipLevel")) {
            js_string(&field("vipLevel"))
        } else {
            "none".into()
        }),
    );
    out.insert(
        "vipLabel".into(),
        Value::String(
            if flag("isSvip") {
                "SVIP"
            } else if flag("isVip") {
                "VIP"
            } else {
                "No VIP"
            }
            .into(),
        ),
    );
    out.insert(
        "membershipKnown".into(),
        Value::Bool(flag("membershipKnown")),
    );
    out.insert(
        "membershipVerified".into(),
        Value::Bool(flag("membershipVerified")),
    );
    out.insert(
        "membershipStale".into(),
        Value::Bool(flag("membershipStale")),
    );
    out.insert(
        "vipSyncState".into(),
        Value::String(if js_truthy(&field("vipSyncState")) {
            js_string(&field("vipSyncState"))
        } else if flag("membershipKnown") {
            "checked".into()
        } else {
            "unknown".into()
        }),
    );
    out.insert(
        "membershipSource".into(),
        Value::String(if js_truthy(&field("membershipSource")) {
            js_string(&field("membershipSource"))
        } else {
            "none".into()
        }),
    );

    let mut rights_input = match vip {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    rights_input.insert("playbackReady".into(), Value::Bool(auth.playback_ready));
    out.insert(
        "membershipRights".into(),
        membership_rights(&Value::Object(rights_input), now_ms),
    );
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership_date_shape_is_fully_anchored() {
        assert!(matches_membership_date("2026-01-02"));
        assert!(matches_membership_date("2026-01-02 03:04"));
        assert!(matches_membership_date("2026-01-02T03:04:05"));
        // 月份/日/时/分都必须两位。
        assert!(!matches_membership_date("2026-1-02"));
        assert!(!matches_membership_date("2026-01-2"));
        assert!(!matches_membership_date("2026-01-02 3:04"));
        // 多出来的尾巴不算。
        assert!(!matches_membership_date("2026-01-02 03:04:05.123"));
        assert!(!matches_membership_date("2026-01-02x"));
        assert!(!matches_membership_date(""));
    }

    #[test]
    fn membership_time_prefers_the_numeric_branch() {
        // 毫秒数直接返回，不走日期解析。
        assert_eq!(
            membership_time(&serde_json::json!(1_780_000_000_000.0)),
            1_780_000_000_000.0
        );
        // 秒数同理（不会乘 1000，这一步在 `time_state` 里）。
        assert_eq!(
            membership_time(&serde_json::json!(1_800_000_000.0)),
            1_800_000_000.0
        );
        // 0 / 负数落空。
        assert_eq!(membership_time(&serde_json::json!(0)), 0.0);
        assert_eq!(membership_time(&serde_json::json!(-1)), 0.0);
    }

    #[test]
    fn numeric_user_key_needs_four_digits() {
        assert!(is_numeric_user_key("1234"));
        assert!(is_numeric_user_key("123456789"));
        assert!(!is_numeric_user_key("123"));
        assert!(!is_numeric_user_key("123a"));
        assert!(!is_numeric_user_key(""));
    }

    #[test]
    fn min_or_zero_handles_the_empty_slice() {
        assert_eq!(min_or_zero(&[]), 0.0);
        assert_eq!(min_or_zero(&[5.0, 3.0, 9.0]), 3.0);
    }

    #[test]
    fn web_role_branch_ignores_svip_expiry() {
        // webRole 分支里 `expiresAt` 只取 vipExpiry，svipExpiry 完全不参与。
        let now = 1_780_000_000_000.0;
        let state = membership_record_state(
            &serde_json::json!({ "role": 6, "svip_expire": now + 86_400_000.0 }),
            true,
            now,
        );
        assert!(state.is_svip);
        assert_eq!(state.expires_at, 0.0, "webRole 分支不该读 svip_expire");
    }

    #[test]
    fn music_package_only_record_is_not_a_vip() {
        let now = 1_780_000_000_000.0;
        let state = membership_record_state(&serde_json::json!({ "role": 31 }), true, now);
        assert!(!state.is_vip);
        assert!(!state.is_svip);
        assert!(state.has_music_package);
        assert_eq!(state.membership_tier, "music-package");
    }

    #[test]
    fn history_clear_empties_the_store() {
        let mut store = InMemoryVipHistory::default();
        store.set(
            "a",
            VipHistoryEntry {
                payload: Value::Null,
                stale_until: 1.0,
                at: 1.0,
            },
        );
        assert!(!store.is_empty());
        store.clear();
        assert!(store.is_empty());
    }
}
