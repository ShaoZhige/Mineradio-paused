//! `server/qishui-api.js` 的**音质评分 / 流候选 / 会员等级 / 播放限制**层。
//!
//! `qishui-api` 第二刀。第一刀是 [`crate::qishui_profile`] 的资料与会员归一化，
//! 这一刀在它上面回答三个问题：这条流有多好（`qualityRank`）、它要不要会员
//! （`streamRequiredTier`）、手上这份会员够不够（`requiredTierAllowed`）。
//!
//! # 只有读源码才看得见的边角
//!
//! 1. **`qualityRank` 的分数不是序数**：`hires` 且无损 → 110，纯无损 → 100，
//!    只有标着 hires 但没有无损证据 → **90**，比无损低。所以"标了 Hi-Res 的 320k"
//!    会输给"标了无损的普通流"。
//! 2. **`playbackLevel` 的 88 分落到 `hires`**：`>= 80` 就算 hires，atmos/dolby 那档
//!    （88）因此也叫 hires。
//! 3. **时长差 1 秒以内不算差**：`betterStreamCandidate` 先比时长，但只有 `> bd + 1`
//!    才换人 —— 差一秒视为同一首的不同切片。
//! 4. **`trackPlaybackRestriction` 遇到账号容器键会整枝跳过**：`membership` /
//!    `account` / `me` 这些键名下的子树**根本不看**，连递归都不进去（`continue`
//!    在 `visit` 之前），这与会员扫描器"扫到就往下走"正好相反。
//! 5. **`fee === 1` 与 `privilege >= 9` 是两条独立规则**：都只认数字比较，
//!    不走 `explicitPositive` 的那套词表。
//! 6. **`maybeParseJson` 最多剥三层引号**，且每一层 `JSON.parse` 出来仍是字符串才继续；
//!    最后失败时返回的是**原始入参**，不是中间解析出来的文本。
//! 7. **`streamFromObject` 的 `requiredTier` 是算出来的**，不是抄上游字段：
//!    先取 `requiredTier` / `required_tier` / `membershipTier`，再按 quality / format /
//!    bitrate 往上提。
//! 8. **`bitrateFromUrl` 先认 `new URL()`，认不出才退回正则**：正则要求 `k`/`kbps`
//!    前后都是边界（`/` `_` `.` `-` 或首尾），所以 `320kbps.mp3` 能认，`3200k` 认成 3200。

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Map, Value};
use url::Url;

use crate::js::{js_number, js_object_keys, js_round, js_trim, js_truthy, num};
use crate::qishui_profile::{explicit_positive, normalize_text, normalized_field_key, pick_object};

// ---------- 小型取值助手 ----------

/// `pickArray(...)`：第一个数组；都没有给空数组。
pub fn pick_array(values: &[&Value]) -> Value {
    for value in values {
        if value.is_array() {
            return (*value).clone();
        }
    }
    Value::Array(Vec::new())
}

/// `qishuiObjectString(obj, keys)`：按顺序找第一个归一化后非空的字段。
pub fn object_string(obj: &Value, keys: &[&str]) -> String {
    // `typeof [] === 'object'`：数组也会进来，但命名属性都取不到，等价于空表。
    let empty = Map::new();
    let map = obj.as_object().unwrap_or(&empty);
    for key in keys {
        let Some(value) = map.get(*key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        if let Value::Array(items) = value {
            if let Some(text) = items
                .iter()
                .map(normalize_text)
                .find(|candidate| !candidate.is_empty())
            {
                return text;
            }
            continue;
        }
        if !matches!(value, Value::Object(_)) {
            let text = normalize_text(value);
            if !text.is_empty() {
                return text;
            }
        }
    }
    String::new()
}

/// `qishuiObjectNumber`：先取字符串再 `Number()`，非有限给 0。
pub fn object_number(obj: &Value, keys: &[&str]) -> f64 {
    let text = object_string(obj, keys);
    let number = js_number(&Value::String(text));
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// `Number(value) || 0`。
fn number_or_zero(value: &Value) -> f64 {
    let raw = js_number(value);
    if raw == 0.0 || raw.is_nan() {
        0.0
    } else {
        raw
    }
}

/// `qishuiNormalizeDurationSeconds`：超过 1000 当毫秒。
pub fn normalize_duration_seconds(value: &Value) -> f64 {
    let raw = number_or_zero(value);
    if raw == 0.0 {
        return 0.0;
    }
    if raw > 1000.0 {
        js_round(raw / 1000.0)
    } else {
        js_round(raw)
    }
}

/// `qishuiNormalizeBitrateKbps`：超过 1000 当 bps。
pub fn normalize_bitrate_kbps(value: &Value) -> f64 {
    let raw = number_or_zero(value);
    if raw == 0.0 {
        return 0.0;
    }
    if raw > 1000.0 {
        js_round(raw / 1000.0)
    } else {
        js_round(raw)
    }
}

/// `qishuiBitrateForUi`：kbps → bps。
pub fn bitrate_for_ui(value: &Value) -> f64 {
    let kbps = normalize_bitrate_kbps(value);
    if kbps > 0.0 {
        kbps * 1000.0
    } else {
        0.0
    }
}

// ---------- 音质 ----------

fn rank_contains(haystack: &str, pattern: &str) -> bool {
    haystack.contains(pattern)
}

/// `qishuiQualityRank`：把 quality / format / bitrate 折算成 0~110 的分数。
pub fn quality_rank(quality: &Value, format: &Value, bitrate: &Value) -> f64 {
    let q: String = normalize_text(quality)
        .to_lowercase()
        .chars()
        .filter(|ch| *ch != '-' && *ch != '_' && !crate::js::is_js_whitespace(*ch))
        .collect();
    let f = normalize_text(format).to_lowercase();
    let br = normalize_bitrate_kbps(bitrate);

    let lossless_format =
        rank_contains(&f, "flac") || rank_contains(&f, "alac") || rank_contains(&f, "wav");
    let lossless_label = rank_contains(&q, "lossless")
        || rank_contains(&q, "flac")
        || rank_contains(&q, "sq")
        || rank_contains(&q, "svip");
    let hires_label = rank_contains(&q, "hires") || rank_contains(&q, "master");

    if hires_label && (lossless_format || br >= 900.0) {
        return 110.0;
    }
    if lossless_label || lossless_format || br >= 900.0 {
        return 100.0;
    }
    if hires_label {
        return 90.0;
    }
    if rank_contains(&q, "atmos") || rank_contains(&q, "dolby") || rank_contains(&q, "spatial") {
        return 88.0;
    }
    if rank_contains(&q, "highest")
        || rank_contains(&q, "excellent")
        || rank_contains(&q, "superhigh")
        || rank_contains(&q, "hq")
    {
        return 80.0;
    }
    if rank_contains(&q, "higher")
        || rank_contains(&q, "high")
        || rank_contains(&q, "320")
        || br >= 320.0
    {
        return 70.0;
    }
    if rank_contains(&q, "standard")
        || rank_contains(&q, "medium")
        || rank_contains(&q, "normal")
        || rank_contains(&q, "128")
        || br >= 128.0
    {
        return 50.0;
    }
    if rank_contains(&q, "low") || rank_contains(&q, "preview") {
        return 10.0;
    }
    if br > 0.0 {
        20.0
    } else {
        0.0
    }
}

/// `qishuiPlaybackLevel`：分数折成四级 UI 标签。
pub fn playback_level(quality: &Value, format: &Value, bitrate: &Value) -> String {
    let rank = quality_rank(quality, format, bitrate);
    if rank >= 100.0 {
        "lossless".to_string()
    } else if rank >= 80.0 {
        "hires".to_string()
    } else if rank >= 65.0 {
        "exhigh".to_string()
    } else {
        "standard".to_string()
    }
}

// ---------- 候选比较 ----------

/// `qishuiBetterStreamCandidate(a, b)`：`a` 是否比 `b` 好（`b` 缺省视为"还没有"）。
pub fn better_stream_candidate(a: Option<&Value>, b: Option<&Value>) -> bool {
    let Some(b) = b else {
        return true;
    };
    let a = a.unwrap_or(&Value::Null);
    let ad = normalize_duration_seconds(field(a, "duration"));
    let bd = normalize_duration_seconds(field(b, "duration"));
    if ad > 0.0 || bd > 0.0 {
        if ad > bd + 1.0 {
            return true;
        }
        if bd > ad + 1.0 {
            return false;
        }
    }
    let ar = quality_rank(field(a, "quality"), field(a, "format"), field(a, "bitrate"));
    let br = quality_rank(field(b, "quality"), field(b, "format"), field(b, "bitrate"));
    if ar != br {
        return ar > br;
    }
    let ab = normalize_bitrate_kbps(field(a, "bitrate"));
    let bb = normalize_bitrate_kbps(field(b, "bitrate"));
    if ab != bb {
        return ab > bb;
    }
    // `(Number(a.size) || 0) > (Number(b.size) || 0)`
    number_or_zero(field(a, "size")) > number_or_zero(field(b, "size"))
}

/// 取字段；不存在给 `Null`（对应 JS 的 `undefined`，两者在算术里同义）。
fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

/// `qishuiBestStreamCandidate`：没有候选时返回 `null`。
pub fn best_stream_candidate(candidates: &Value) -> Value {
    let Some(items) = candidates.as_array() else {
        return Value::Null;
    };
    let mut best: Option<&Value> = None;
    for item in items {
        if !js_truthy(item) || !js_truthy(field(item, "url")) {
            continue;
        }
        if better_stream_candidate(Some(item), best) {
            best = Some(item);
        }
    }
    match best {
        Some(value) => value.clone(),
        None => Value::Null,
    }
}

// ---------- 播放限制 ----------

const TRACK_VIP_KEYS: &[&str] = &[
    "onlyvipplayable",
    "viprequired",
    "needvip",
    "isvip",
    "isviponly",
    "viponly",
    "onlyvip",
    "onlymemberplayable",
    "memberrequired",
    "needmember",
    "payplay",
];
const TRACK_SVIP_KEYS: &[&str] = &[
    "onlysvipplayable",
    "sviprequired",
    "needsvip",
    "issvip",
    "issviponly",
    "sviponly",
    "onlysvip",
    "onlysupervipplayable",
    "superviprequired",
    "needsupervip",
    "issuperviponly",
    "superviponly",
];
/// 这些键名下的子树**整枝不看** —— `continue` 在递归之前。
const TRACK_ACCOUNT_CONTAINER_KEYS: &[&str] = &[
    "membership",
    "membershipinfo",
    "usermembership",
    "accountmembership",
    "account",
    "userinfo",
    "userprofile",
    "me",
];

struct RestrictionScanner {
    vip_required: bool,
    svip_required: bool,
    hint_known: bool,
    evidence: Vec<String>,
    visited: usize,
}

impl RestrictionScanner {
    fn visit(&mut self, node: &Value, depth: usize, path: &[String]) {
        if !js_truthy(node) || depth > 7 || self.visited > 800 {
            return;
        }
        match node {
            Value::Array(items) => {
                self.visited += 1;
                for item in items.iter().take(160) {
                    let branch = path.to_vec();
                    self.visit(item, depth + 1, &branch);
                }
            }
            Value::Object(map) => {
                self.visited += 1;
                for key in js_object_keys(node).iter().take(180) {
                    let Some(item) = map.get(key) else {
                        continue;
                    };
                    let normalized = normalized_field_key(&Value::String(key.clone()));
                    let mut next_path = path.to_vec();
                    next_path.push(normalized.clone());
                    if TRACK_ACCOUNT_CONTAINER_KEYS.contains(&normalized.as_str()) {
                        continue;
                    }
                    if TRACK_SVIP_KEYS.contains(&normalized.as_str()) {
                        self.hint_known = true;
                        if explicit_positive(item) {
                            self.svip_required = true;
                            self.vip_required = true;
                            self.evidence.push(next_path.join("."));
                        }
                    } else if TRACK_VIP_KEYS.contains(&normalized.as_str()) {
                        self.hint_known = true;
                        if explicit_positive(item) {
                            self.vip_required = true;
                            self.evidence.push(next_path.join("."));
                        }
                    } else if normalized == "fee" {
                        self.hint_known = true;
                        if js_number(item) == 1.0 {
                            self.vip_required = true;
                            self.evidence.push(next_path.join("."));
                        }
                    } else if normalized == "privilege" {
                        self.hint_known = true;
                        if js_number(item) >= 9.0 {
                            self.vip_required = true;
                            self.evidence.push(next_path.join("."));
                        }
                    }
                    if matches!(item, Value::Object(_) | Value::Array(_)) {
                        self.visit(item, depth + 1, &next_path);
                    }
                }
            }
            _ => {}
        }
    }
}

/// `qishuiTrackPlaybackRestriction`：扫描曲目 JSON 判断是否需要会员。
pub fn track_playback_restriction(value: &Value) -> Value {
    let mut scanner = RestrictionScanner {
        vip_required: false,
        svip_required: false,
        hint_known: false,
        evidence: Vec::new(),
        visited: 0,
    };
    if matches!(value, Value::Object(_) | Value::Array(_)) {
        let path: Vec<String> = Vec::new();
        scanner.visit(value, 0, &path);
    }
    json!({
        "vipRequired": scanner.vip_required,
        "svipRequired": scanner.svip_required,
        "requiredTier": if scanner.svip_required {
            "svip"
        } else if scanner.vip_required {
            "vip"
        } else {
            "free"
        },
        "membershipHintKnown": scanner.hint_known,
        "evidence": scanner.evidence,
    })
}

/// `qishuiTrackRequiresVip`。
pub fn track_requires_vip(value: &Value) -> bool {
    track_playback_restriction(value)["vipRequired"]
        .as_bool()
        .unwrap_or(false)
}

// ---------- 等级 ----------

fn normalize_tier_text(value: &Value) -> String {
    normalize_text(value)
        .to_lowercase()
        .chars()
        .filter(|ch| *ch != '-' && *ch != '_' && !crate::js::is_js_whitespace(*ch))
        .collect()
}

/// `qishuiNormalizeRequiredTier`。
pub fn normalize_required_tier(value: &Value) -> String {
    let text = normalize_tier_text(value);
    if matches!(
        text.as_str(),
        "svip"
            | "supervip"
            | "hires"
            | "highres"
            | "highresolution"
            | "master"
            | "atmos"
            | "dolby"
            | "spatial"
    ) {
        return "svip".to_string();
    }
    if matches!(
        text.as_str(),
        "vip"
            | "member"
            | "premium"
            | "lossless"
            | "sq"
            | "flac"
            | "exhigh"
            | "high"
            | "higher"
            | "highest"
            | "hq"
            | "320"
    ) {
        return "vip".to_string();
    }
    "free".to_string()
}

fn tier_rank(tier: &str) -> u8 {
    match tier {
        "svip" => 2,
        "vip" => 1,
        _ => 0,
    }
}

/// `qishuiHigherRequiredTier`：两边都归一后取高的。
pub fn higher_required_tier(a: &Value, b: &Value) -> String {
    let a = normalize_required_tier(a);
    let b = normalize_required_tier(b);
    if tier_rank(&b) > tier_rank(&a) {
        b
    } else {
        a
    }
}

/// `qishuiStreamRequiredTier`：字段给的下限 + 按质量/格式/码率往上提。
pub fn stream_required_tier(stream: &Value) -> String {
    let empty = Map::new();
    let map = stream.as_object().unwrap_or(&empty);
    let declared = [
        "requiredTier",
        "required_tier",
        "membershipTier",
        "membership_tier",
    ]
    .iter()
    .filter_map(|key| map.get(*key))
    .find(|value| js_truthy(value))
    .cloned()
    .unwrap_or(Value::String(String::new()));
    let mut required = normalize_required_tier(&declared);

    let quality_value = ["quality", "definition"]
        .iter()
        .filter_map(|key| map.get(*key))
        .find(|value| js_truthy(value))
        .cloned()
        .unwrap_or(Value::String(String::new()));
    let quality = normalize_tier_text(&quality_value);
    let format = normalize_text(
        &["format"]
            .iter()
            .filter_map(|key| map.get(*key))
            .find(|value| js_truthy(value))
            .cloned()
            .unwrap_or(Value::String(String::new())),
    )
    .to_lowercase();
    let bitrate = normalize_bitrate_kbps(map.get("bitrate").unwrap_or(&Value::Null));

    let svip_signal = quality.contains("svip")
        || quality.contains("supervip")
        || quality.contains("hires")
        || quality.contains("highres")
        || quality.contains("highresolution")
        || quality.contains("master")
        || quality.contains("atmos")
        || quality.contains("dolby")
        || quality.contains("spatial");
    // 无损与"高码率/高质量标签"两支都是提 `vip`，合并没有语义差别。
    let vip_signal = quality.contains("lossless")
        || quality.contains("flac")
        || quality.contains("sq")
        || format.contains("flac")
        || format.contains("alac")
        || format.contains("wav")
        || bitrate >= 900.0
        || quality.contains("highest")
        || quality.contains("excellent")
        || quality.contains("superhigh")
        || quality.contains("higher")
        || quality.contains("high")
        || quality.contains("hq")
        || quality.contains("exhigh")
        || quality.contains("320")
        || bitrate > 192.0;
    if svip_signal {
        required = higher_required_tier(&Value::String(required), &Value::String("svip".into()));
    } else if vip_signal {
        required = higher_required_tier(&Value::String(required), &Value::String("vip".into()));
    }
    required
}

/// `qishuiMembershipTier`：`unknown` / `free` / `vip` / `svip`。
pub fn membership_tier(membership: &Value) -> String {
    if !membership["membershipKnown"].as_bool().unwrap_or(false) {
        return "unknown".to_string();
    }
    if js_truthy(field(membership, "isSvip")) {
        return "svip".to_string();
    }
    if js_truthy(field(membership, "isVip")) {
        return "vip".to_string();
    }
    "free".to_string()
}

/// `qishuiRequiredTierAllowed`：`free` 一律放行；其余看会员够不够。
pub fn required_tier_allowed(required_tier: &Value, membership: &Value) -> bool {
    let required = normalize_required_tier(required_tier);
    if required == "free" {
        return true;
    }
    let known = membership["membershipKnown"].as_bool().unwrap_or(false);
    if !known {
        return false;
    }
    if required == "svip" {
        return js_truthy(field(membership, "isSvip"));
    }
    js_truthy(field(membership, "isVip"))
}

/// `qishuiStreamAllowedForMembership`：没有 url 的流一律不可用。
pub fn stream_allowed_for_membership(stream: &Value, membership: &Value) -> bool {
    if !js_truthy(stream) || !js_truthy(field(stream, "url")) {
        return false;
    }
    required_tier_allowed(&Value::String(stream_required_tier(stream)), membership)
}

/// `qishuiBestStreamCandidateForMembership`：先按会员过滤再挑最好。
pub fn best_stream_candidate_for_membership(candidates: &Value, membership: &Value) -> Value {
    let filtered: Vec<Value> = candidates
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|item| stream_allowed_for_membership(item, membership))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    best_stream_candidate(&Value::Array(filtered))
}

// ---------- 地址与码率 ----------

/// `qishuiStreamUrlFrom`：主地址 → 备用字段 → 备用数组。
pub fn stream_url_from(value: &Value) -> String {
    let primary = object_string(
        value,
        &[
            "main_play_url",
            "MainPlayUrl",
            "main_url",
            "MainUrl",
            "url",
            "URL",
            "play_url",
            "PlayURL",
            "playable_url",
            "PlayableUrl",
            "playableUrl",
        ],
    );
    if !primary.is_empty() {
        return normalize_text(&Value::String(primary));
    }
    let backup = object_string(
        value,
        &[
            "backup_play_url",
            "BackupPlayUrl",
            "backup_url",
            "BackupUrl",
            "backup_url_1",
            "backup_url_2",
            "backup_url_3",
        ],
    );
    if !backup.is_empty() {
        return normalize_text(&Value::String(backup));
    }
    let list = ["backup_urls", "backupUrls", "url_list", "UrlList"]
        .iter()
        .filter_map(|key| value.get(*key))
        .find(|item| js_truthy(item))
        .cloned()
        .unwrap_or(Value::Null);
    crate::qishui_profile::first_url(&list)
}

fn url_bitrate_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[/_.-])([0-9]{2,4})(?:k|kbps)(?:[/_.-]|$)").expect("码率正则")
    })
}

/// `qishuiBitrateFromUrl`：先查查询串，再退回文件名里的 `320k` / `320kbps`。
pub fn bitrate_from_url(value: &Value) -> f64 {
    let text = normalize_text(value);
    if text.is_empty() {
        return 0.0;
    }
    if let Ok(parsed) = Url::parse(&text) {
        for key in ["br", "bitrate", "bit_rate", "real_bitrate"] {
            let found = parsed
                .query_pairs()
                .find(|(name, _)| name == key)
                .map(|(_, raw)| raw.to_string());
            if let Some(raw) = found {
                let number = number_or_zero(&Value::String(raw));
                if number > 0.0 {
                    return number;
                }
            }
        }
    }
    match url_bitrate_re().captures(&text) {
        Some(caps) => number_or_zero(&Value::String(caps[1].to_string())),
        None => 0.0,
    }
}

/// `qishuiBitrateFromSize`：`size * 8 / duration`，超出 32k~12M 视为无效。
pub fn bitrate_from_size(size: &Value, duration: &Value) -> f64 {
    let size = number_or_zero(size);
    let duration = normalize_duration_seconds(duration);
    if size <= 0.0 || duration <= 0.0 {
        return 0.0;
    }
    let bitrate = js_round((size * 8.0) / duration);
    if (32_000.0..=12_000_000.0).contains(&bitrate) {
        bitrate
    } else {
        0.0
    }
}

// ---------- 流对象 ----------

/// `qishuiVideoModelPlayAuth`：加密信息里的 `spade_a` / `play_auth`。
pub fn video_model_play_auth(value: &Value) -> String {
    let empty = Map::new();
    let map = value.as_object().unwrap_or(&empty);
    let child = pick_object(&[
        map.get("encrypt_info").unwrap_or(&Value::Null),
        map.get("EncryptInfo").unwrap_or(&Value::Null),
        map.get("encryptInfo").unwrap_or(&Value::Null),
    ]);
    object_string(
        &child,
        &["spade_a", "SpadeA", "spadeA", "play_auth", "PlayAuth"],
    )
}

/// `qishuiVideoModelQualityHint`：从 `gear_des_key` 里认出音质词。
pub fn video_model_quality_hint(key: &Value) -> String {
    let normalized = normalize_tier_text(key);
    if normalized.is_empty() {
        return String::new();
    }
    for token in [
        "hires", "lossless", "sq", "flac", "highest", "higher", "standard", "normal",
    ] {
        if normalized.contains(token) {
            return token.to_string();
        }
    }
    String::new()
}

/// `qishuiMaybeParseJson`：最多剥三层引号，失败时返回**原始入参**。
pub fn maybe_parse_json(value: &Value) -> Value {
    let Value::String(original) = value else {
        return value.clone();
    };
    let mut text = js_trim(original).to_string();
    if text.is_empty() {
        return value.clone();
    }
    for _ in 0..3 {
        if !text.starts_with('"') {
            break;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
            break;
        };
        let Value::String(inner) = parsed else {
            return parsed;
        };
        text = inner.trim().to_string();
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(parsed) => parsed,
        Err(_) => value.clone(),
    }
}

/// `qishuiStreamFromObject`：一个候选对象 → 规范化的流；没 url 给 `null`。
pub fn stream_from_object(value: &Value, inherited: &Value) -> Value {
    if !matches!(value, Value::Object(_) | Value::Array(_)) {
        return Value::Null;
    }
    let url = stream_url_from(value);
    if url.is_empty() {
        return Value::Null;
    }
    let empty = Map::new();
    let map = value.as_object().unwrap_or(&empty);
    let inherited_empty = Map::new();
    let parent = inherited.as_object().unwrap_or(&inherited_empty);

    let meta = pick_object(&[
        map.get("video_meta").unwrap_or(&Value::Null),
        map.get("VideoMeta").unwrap_or(&Value::Null),
        map.get("meta").unwrap_or(&Value::Null),
        map.get("Meta").unwrap_or(&Value::Null),
    ]);
    let size = {
        let own = object_number(
            value,
            &[
                "size",
                "Size",
                "file_size",
                "FileSize",
                "data_size",
                "DataSize",
            ],
        );
        if own != 0.0 {
            own
        } else {
            object_number(&meta, &["size", "Size", "file_size", "FileSize"])
        }
    };
    let duration = {
        let own = object_number(value, &["duration", "Duration"]);
        let raw = if own != 0.0 {
            own
        } else {
            number_or_zero(parent.get("duration").unwrap_or(&Value::Null))
        };
        normalize_duration_seconds(&num(raw))
    };
    let bitrate = {
        let own = object_number(
            value,
            &[
                "bitrate",
                "Bitrate",
                "real_bitrate",
                "RealBitrate",
                "br",
                "BR",
                "bit_rate",
                "BitRate",
            ],
        );
        if own != 0.0 {
            own
        } else {
            let from_meta = object_number(
                &meta,
                &[
                    "bitrate",
                    "Bitrate",
                    "real_bitrate",
                    "RealBitrate",
                    "bit_rate",
                    "BitRate",
                ],
            );
            if from_meta != 0.0 {
                from_meta
            } else {
                let from_url = bitrate_from_url(&Value::String(url.clone()));
                if from_url != 0.0 {
                    from_url
                } else {
                    bitrate_from_size(&num(size), &num(duration))
                }
            }
        }
    };
    let auth = {
        let own = object_string(value, &["play_auth", "PlayAuth", "spade_a", "SpadeA"]);
        if !own.is_empty() {
            own
        } else {
            let from_model = video_model_play_auth(value);
            if !from_model.is_empty() {
                from_model
            } else {
                parent
                    .get("auth")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            }
        }
    };
    let format = {
        let own = object_string(
            value,
            &[
                "format",
                "Format",
                "vtype",
                "VType",
                "file_format",
                "FileFormat",
            ],
        );
        if !own.is_empty() {
            own
        } else {
            object_string(
                &meta,
                &[
                    "format",
                    "Format",
                    "vtype",
                    "VType",
                    "codec_type",
                    "CodecType",
                ],
            )
        }
    };
    let quality = {
        let own = object_string(
            value,
            &[
                "quality",
                "Quality",
                "definition",
                "Definition",
                "quality_type",
                "QualityType",
            ],
        );
        if !own.is_empty() {
            own
        } else {
            let gear = object_string(value, &["gear_des_key", "GearDesKey"]);
            let hint_source = if !gear.is_empty() {
                gear
            } else {
                parent
                    .get("keyHint")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            video_model_quality_hint(&Value::String(hint_source))
        }
    };

    let mut stream = Map::new();
    stream.insert("url".into(), Value::String(url));
    stream.insert("auth".into(), Value::String(auth));
    stream.insert("size".into(), num(size));
    stream.insert("format".into(), Value::String(format));
    stream.insert("bitrate".into(), num(bitrate));
    stream.insert("quality".into(), Value::String(quality));
    stream.insert("duration".into(), num(duration));
    let tier = stream_required_tier(&Value::Object(stream.clone()));
    stream.insert("requiredTier".into(), Value::String(tier));
    Value::Object(stream)
}

/// `qishuiCollectVideoModelStreams`：深度遍历，把所有像流的东西收进 `out`。
pub fn collect_video_model_streams(
    value: &Value,
    key_hint: &str,
    inherited: &Value,
    out: &mut Vec<Value>,
) {
    let value = maybe_parse_json(value);
    if !js_truthy(&value) {
        return;
    }
    match &value {
        Value::Array(items) => {
            for item in items {
                collect_video_model_streams(item, key_hint, inherited, out);
            }
        }
        Value::Object(_) => {
            let inherited_empty = Map::new();
            let parent = inherited.as_object().unwrap_or(&inherited_empty);
            let auth = {
                let own = video_model_play_auth(&value);
                if !own.is_empty() {
                    own
                } else {
                    parent
                        .get("auth")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                }
            };
            let own_duration = object_number(&value, &["video_duration", "duration", "Duration"]);
            let duration = if own_duration != 0.0 {
                normalize_duration_seconds(&num(own_duration))
            } else {
                number_or_zero(parent.get("duration").unwrap_or(&Value::Null))
            };
            let inherited_for_entry = json!({
                "auth": auth,
                "duration": duration,
                "keyHint": key_hint,
            });
            let entry = stream_from_object(&value, &inherited_for_entry);
            if !entry.is_null() {
                out.push(entry);
            }
            let child_inherited = json!({ "auth": auth, "duration": duration });
            for key in js_object_keys(&value) {
                collect_video_model_streams(&value[&key], &key, &child_inherited, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hires_without_lossless_scores_lower_than_lossless() {
        assert_eq!(
            quality_rank(&json!("hires"), &json!("mp3"), &json!(320)),
            90.0
        );
        assert_eq!(
            quality_rank(&json!("lossless"), &json!("flac"), &json!(1000)),
            100.0
        );
        assert_eq!(
            quality_rank(&json!("hires"), &json!("flac"), &json!(0)),
            110.0
        );
    }

    #[test]
    fn bitrate_thresholds_score_as_expected() {
        assert_eq!(quality_rank(&json!(""), &json!(""), &json!(128)), 50.0);
        assert_eq!(quality_rank(&json!(""), &json!(""), &json!(320)), 70.0);
        assert_eq!(quality_rank(&json!(""), &json!(""), &json!(900)), 100.0);
        assert_eq!(quality_rank(&json!(""), &json!(""), &json!(0)), 0.0);
    }

    #[test]
    fn duration_within_one_second_is_tie() {
        let a = json!({ "duration": 200, "quality": "standard" });
        let b = json!({ "duration": 201, "quality": "standard" });
        assert!(!better_stream_candidate(Some(&a), Some(&b)));
        assert!(!better_stream_candidate(Some(&b), Some(&a)));
    }

    #[test]
    fn account_container_subtree_is_skipped() {
        let value = json!({
            "membership": { "is_vip": true },
            "fee": 1,
        });
        let out = track_playback_restriction(&value);
        assert_eq!(out["vipRequired"], json!(true));
        assert_eq!(out["evidence"], json!(["fee"]));
    }

    #[test]
    fn fee_only_counts_when_it_is_exactly_one() {
        assert!(track_requires_vip(&json!({ "fee": 1 })));
        assert!(!track_requires_vip(&json!({ "fee": 2 })));
        assert!(track_requires_vip(&json!({ "privilege": 9 })));
        assert!(!track_requires_vip(&json!({ "privilege": 8 })));
    }

    #[test]
    fn stream_tier_is_promoted_by_quality() {
        assert_eq!(stream_required_tier(&json!({ "quality": "hires" })), "svip");
        assert_eq!(stream_required_tier(&json!({ "quality": "flac" })), "vip");
        assert_eq!(stream_required_tier(&json!({ "quality": "320k" })), "vip");
        assert_eq!(
            stream_required_tier(&json!({ "quality": "standard" })),
            "free"
        );
    }

    #[test]
    fn unknown_membership_blocks_paid_streams() {
        let membership = json!({ "membershipKnown": false });
        assert!(!required_tier_allowed(&json!("vip"), &membership));
        assert!(required_tier_allowed(&json!("free"), &membership));
    }

    #[test]
    fn membership_tier_prefers_svip() {
        assert_eq!(
            membership_tier(&json!({ "membershipKnown": true, "isVip": true, "isSvip": true })),
            "svip"
        );
        assert_eq!(
            membership_tier(&json!({ "membershipKnown": true, "isVip": true })),
            "vip"
        );
        assert_eq!(membership_tier(&json!({})), "unknown");
    }

    #[test]
    fn bitrate_from_url_prefers_query_string() {
        assert_eq!(
            bitrate_from_url(&json!("https://cdn/a.mp3?br=999&bitrate=320")),
            999.0
        );
        assert_eq!(bitrate_from_url(&json!("https://cdn/a-320kbps.mp3")), 320.0);
        assert_eq!(bitrate_from_url(&json!("https://cdn/a-128k.mp3")), 128.0);
        assert_eq!(bitrate_from_url(&json!("https://cdn/a.mp3")), 0.0);
    }

    #[test]
    fn maybe_parse_json_unwraps_at_most_three_quotes() {
        assert_eq!(maybe_parse_json(&json!("{\"a\":1}"))["a"], json!(1));
        assert_eq!(maybe_parse_json(&json!("\"{\\\"a\\\":1}\""))["a"], json!(1));
        assert_eq!(maybe_parse_json(&json!("not json")), json!("not json"));
        assert_eq!(maybe_parse_json(&json!(7)), json!(7));
    }
}
