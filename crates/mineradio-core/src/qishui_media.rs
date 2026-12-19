//! `server/qishui-api.js` 的**媒体条目 / 歌单 / 评论 / 歌词抽取**层。
//!
//! 资料与会员归一见 [`crate::qishui_profile`]，音质评分与流候选见
//! [`crate::qishui_stream`]。这里把上游 JSON 变成应用内的 song / playlist /
//! comment / lyric，并负责公开搜索的本地排序与 SEO 回退结果。
//!
//! # 只有读源码才看得见的边角
//!
//! 1. **`qishuiLyricPayload` 返回的是"没转换过"的歌词**：它自己那份 `lyric` 是
//!    `normalizeLyricBody` 的结果，`cacheQishuiLyric` 内部把参数**重新赋值**成
//!    `qishuiConvertLyric` 的输出再落缓存。同名变量遮蔽，一个进缓存一个进返回值。
//! 2. **`mapQishuiMedia` 的 `fee` 走真值判断**，不是 `explicitPositive`：上游给字符串
//!    `"0"` 也算收费（字符串非空即真）。
//! 3. **`extractQishuiMediaList` 的候选替换是严格大于**：只有"像曲目的元素更多"的那一组
//!    才会顶掉前一组，相等时保留先找到的那组。
//! 4. **`extractQishuiPlaylistCards` 把 `node` 自己也当候选**：一个节点会被检查两遍
//!    （一次作为 `playlist`/`collection` 字段，一次作为自身），靠 `id|name` 去重。
//! 5. **`mapQishuiPublicItem` 的时长阈值是 `> 10000`**（不是 `>=`），且 `Number('abc')`
//!    是 NaN → `|| 0`。
//! 6. **搜索比较器是 NFKC + 小写 + 去掉所有空白/标点/符号**：`\p{P}` 与 `\p{S}` 都要去，
//!    `name.length >= 2` 用的是 UTF-16 码元数（`js_len`）。
//! 7. **`qishuiLyricTextFromNode` 把 http(s) 链接当成"没有歌词"**：上游会把歌词字段塞成
//!    一个下载地址，这种要当空处理，否则 OSS 地址会变成歌词正文。
//! 8. **`extractQishuiLyrics` 判翻译看的是"路径任意一段"**：`/translat|tlyric|lang_translation|
//!    translated/` 只要命中路径里任意一层就算翻译歌词，不是只看当前键名。
//! 9. **`qishuiUrlWithAuth` 幂等**：URL 里已经有 `#auth=` 就不再追加。
//! 10. **`qishuiVirtualPlaylist` 的封面会回落到"第一首有封面的歌"**，而 `extra.cover`
//!     为空串时同样回落（`||`）。
//!
//! # 与 JS 的两处刻意偏差
//!
//! - `extractQishuiLyrics` 的 `seen` 是 `Set<对象引用>`。JSON 树里同一节点不可能被访问两次
//!   （`maybeParseJson` 每次都造新对象，引用永不相等），所以按"每访问一个对象计一次"
//!   实现，节点上限 600 的行为一致。
//! - 歌词缓存由调用方注入 [`LyricCacheSink`]：JS 的 `qishuiLyricCache` 带 TTL 与容量上限，
//!   属于宿主状态，这里只产出可落盘的那份 payload（含 `cachedAt`）。

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::js::field;
use crate::js::{is_js_whitespace, js_len, js_number, js_object_keys, js_string, js_truthy, num};
use crate::qishui_profile::{
    convert_lyric, first_image_url, first_url, normalize_lyric_body, normalize_text, pick_object,
};
use crate::qishui_stream::{
    bitrate_for_ui, collect_video_model_streams, maybe_parse_json, normalize_duration_seconds,
    object_string, pick_array, playback_level, stream_from_object,
};

// ---------- 小型助手 ----------

/// 输出对象里保持 JS 字面量的键序。
type Obj = Map<String, Value>;

/// `a || b || c`：第一个真值。
fn first_truthy<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .cloned()
        .find(|value| js_truthy(value))
}

/// `pickObject(...)`，但允许缺字段（`None` 表示 `undefined`）。
fn pick_objects(values: &[Option<&Value>]) -> Value {
    let present: Vec<&Value> = values.iter().flatten().cloned().collect();
    pick_object(&present)
}

/// `pickObject(...)` 且告诉调用方"到底有没有命中字段"（用于 `entity !== value` 判定）。
fn first_object<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .cloned()
        .find(|value| matches!(value, Value::Object(_)))
}

/// `Number(x || ...) || 0`：整条链都假 → `Number(0)` → 0。
fn truthy_number(values: &[Option<&Value>]) -> f64 {
    match first_truthy(values) {
        Some(value) => {
            let number = js_number(value);
            if number.is_nan() {
                0.0
            } else {
                number
            }
        }
        None => 0.0,
    }
}

/// `String(x || '')`：注意这里**不**做 `normalizeText` 的空白压缩。
fn truthy_js_string(values: &[Option<&Value>]) -> String {
    match first_truthy(values) {
        Some(value) => js_string(value),
        None => String::new(),
    }
}

/// `normalizeText(a || b || …)`。
fn truthy_text(values: &[Option<&Value>]) -> String {
    match first_truthy(values) {
        Some(value) => normalize_text(value),
        None => String::new(),
    }
}

fn string_value(text: &str) -> Value {
    Value::String(text.to_string())
}

// ---------- 播放限制与会员占位 ----------

/// `qishuiRestriction(category, message, action, extra)`。
pub fn restriction(category: &str, message: &str, action: &str, extra: Option<&Value>) -> Value {
    let mut out = Obj::new();
    out.insert("provider".into(), string_value("qishui"));
    out.insert("category".into(), string_value(category));
    out.insert("action".into(), string_value(action));
    out.insert("message".into(), string_value(message));
    if let Some(Value::Object(map)) = extra {
        for (key, value) in map {
            out.insert(key.clone(), value.clone());
        }
    }
    Value::Object(out)
}

/// `qishuiUnknownMembership(error)`：会员状态未知时的占位对象。
pub fn unknown_membership(error: &Value) -> Value {
    let text = normalize_text(error);
    let error = if text.is_empty() {
        "QISHUI_MEMBERSHIP_UNKNOWN".to_string()
    } else {
        text
    };
    let mut out = Obj::new();
    out.insert("membershipKnown".into(), Value::Bool(false));
    out.insert("membershipStatus".into(), string_value("unknown"));
    out.insert("reason".into(), string_value("membership_unknown"));
    out.insert("vipType".into(), num(0.0));
    out.insert("vipLevel".into(), string_value("unknown"));
    out.insert("isVip".into(), Value::Bool(false));
    out.insert("isSvip".into(), Value::Bool(false));
    out.insert("vipLabel".into(), string_value("未知会员状态"));
    out.insert("expiresAt".into(), num(0.0));
    out.insert("sessionValidated".into(), Value::Bool(false));
    out.insert("error".into(), Value::String(error));
    Value::Object(out)
}

// ---------- 列表抽取 ----------

fn is_media_like(item: &Value) -> bool {
    if !matches!(item, Value::Object(_) | Value::Array(_)) {
        return false;
    }
    [
        "media",
        "track_entity",
        "entity",
        "base_info",
        "id",
        "media_id",
    ]
    .iter()
    .any(|key| field(item, key).is_some_and(js_truthy))
}

/// `extractQishuiMediaList(payload)`：先找已知的媒体数组，找不到就深度扫描。
pub fn extract_media_list(payload: &Value) -> Value {
    extract_media_list_ref(payload).into_owned()
}

/// 已知媒体数组的候选键（顺序即 `pickArray(...)` 的实参顺序）。
const MEDIA_LIST_KEYS: [&str; 13] = [
    "media_resources",
    "media_list",
    "related_media",
    "medias",
    "media",
    "tracks",
    "track_list",
    "songs",
    "items",
    "list",
    "result",
    "song_list",
    "recommend_media_list",
];

/// 同 [`extract_media_list`]，但命中已知数组时直接借用 `payload` 里的数组，
/// 调用方可以只克隆自己真正需要的条目；需要深度扫描时才构造新数组。
pub(crate) fn extract_media_list_ref(payload: &Value) -> Cow<'_, Value> {
    // 等价于 `firstTruthy([payload?.data, payload])`：payload 自身总是候选之一，
    // 因此结果一定借用自 `payload`（不引入局部 fallback 值）。
    let data = field(payload, "data")
        .filter(|value| js_truthy(value))
        .unwrap_or(payload);
    for key in MEDIA_LIST_KEYS {
        if let Some(value) = field(data, key) {
            if value.is_array() {
                if value.as_array().is_some_and(|items| !items.is_empty()) {
                    return Cow::Borrowed(value);
                }
                // pickArray 只看第一个数组（哪怕是空数组）；空数组时原逻辑会走深度扫描。
                break;
            }
        }
    }
    let mut candidates: Vec<Value> = Vec::new();
    walk_media(data, 0, &mut candidates);
    Cow::Owned(Value::Array(candidates))
}

fn walk_media(node: &Value, depth: usize, candidates: &mut Vec<Value>) {
    if depth > 4 {
        return;
    }
    match node {
        Value::Array(items) => {
            let media_like: Vec<Value> = items
                .iter()
                .filter(|item| is_media_like(item))
                .cloned()
                .collect();
            // 严格大于：相等时保留先找到的那一组。
            if media_like.len() > candidates.len() {
                *candidates = media_like;
            }
            for item in items {
                walk_media(item, depth + 1, candidates);
            }
        }
        Value::Object(map) => {
            for key in map.keys().take(80) {
                walk_media(&map[key], depth + 1, candidates);
            }
        }
        _ => {}
    }
}

// ---------- 歌手 ----------

fn split_artist_names(text: &str) -> Vec<String> {
    static SPLIT_RE: OnceLock<Regex> = OnceLock::new();
    let re = SPLIT_RE.get_or_init(|| Regex::new(r"\s*/\s*|\s*,\s*|\s*&\s*").unwrap());
    re.split(text).map(|part| part.to_string()).collect()
}

/// `qishuiArtists(related, base, display, track, media)`。
pub fn artists(
    related: &Value,
    base: &Value,
    display: &Value,
    track: &Value,
    media: &Value,
) -> Value {
    let links = pick_array(&[
        &field(related, "artist_links")
            .cloned()
            .unwrap_or(Value::Null),
        &field(related, "artists").cloned().unwrap_or(Value::Null),
        &field(base, "artist_links").cloned().unwrap_or(Value::Null),
        &field(base, "artists").cloned().unwrap_or(Value::Null),
        &field(display, "artist_links")
            .cloned()
            .unwrap_or(Value::Null),
        &field(display, "artists").cloned().unwrap_or(Value::Null),
        &field(track, "artists").cloned().unwrap_or(Value::Null),
        &field(media, "artists").cloned().unwrap_or(Value::Null),
    ]);
    let mut out: Vec<Value> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for item in links
        .as_array()
        .map(|items| items.as_slice())
        .unwrap_or(&[])
    {
        let name = truthy_text(&[
            field(item, "name"),
            field(item, "display_name"),
            field(item, "simple_display_name"),
            field(item, "title"),
            field(item, "artist_name"),
        ]);
        if name.is_empty() || names.iter().any(|seen| seen == &name) {
            continue;
        }
        let id = truthy_js_string(&[
            field(item, "id"),
            field(item, "artist_id"),
            field(item, "open_id"),
        ]);
        names.push(name.clone());
        let mut entry = Obj::new();
        entry.insert("id".into(), Value::String(id.clone()));
        entry.insert("name".into(), Value::String(name));
        entry.insert("mid".into(), Value::String(id));
        out.push(Value::Object(entry));
    }
    let fallback = truthy_text(&[
        field(base, "artist_name"),
        field(display, "artist_name"),
        field(related, "artist_name"),
        field(track, "artist_name"),
        field(media, "artist_name"),
    ]);
    if !fallback.is_empty() && out.is_empty() {
        for name in split_artist_names(&fallback) {
            let name = normalize_text(&Value::String(name));
            if name.is_empty() {
                continue;
            }
            let mut entry = Obj::new();
            entry.insert("id".into(), string_value(""));
            entry.insert("name".into(), Value::String(name));
            entry.insert("mid".into(), string_value(""));
            out.push(Value::Object(entry));
        }
    }
    Value::Array(out)
}

// ---------- 歌词 ----------

/// `qishuiLyricCache` 的替身：宿主决定 TTL / 容量，这里只把 payload 交出去。
pub trait LyricCacheSink {
    fn put(&mut self, id: &str, payload: Value);
}

/// 不落缓存的替身（纯函数场景与单测）。
pub struct DiscardLyrics;

impl LyricCacheSink for DiscardLyrics {
    fn put(&mut self, _id: &str, _payload: Value) {}
}

/// `cacheQishuiLyric(id, lyric, tlyric, source)`：返回落缓存的那份 payload。
///
/// 注意入参是**未转换**的歌词，这里做 `qishuiConvertLyric` 之后才落盘；
/// 调用方（[`lyric_payload`]）返回给上层的仍是未转换的那份。
pub fn cache_lyric(
    id: &Value,
    lyric: &Value,
    tlyric: &Value,
    source: &str,
    now_ms: f64,
) -> Option<Value> {
    let id = normalize_text(id);
    let primary = convert_lyric(lyric);
    let translated = convert_lyric(tlyric);
    let lyric = primary.get("lyric").cloned().unwrap_or(Value::Null);
    let tlyric = translated.get("lyric").cloned().unwrap_or(Value::Null);
    let lyric_text = js_string(&lyric);
    let tlyric_text = js_string(&tlyric);
    if id.is_empty() || (lyric_text.is_empty() && tlyric_text.is_empty()) {
        return None;
    }
    let mut out = Obj::new();
    out.insert("provider".into(), string_value("qishui"));
    out.insert("lyric".into(), lyric);
    out.insert("tlyric".into(), tlyric);
    out.insert(
        "yrc".into(),
        primary
            .get("yrc")
            .cloned()
            .unwrap_or_else(|| string_value("")),
    );
    out.insert(
        "ytlrc".into(),
        translated
            .get("yrc")
            .cloned()
            .unwrap_or_else(|| string_value("")),
    );
    out.insert(
        "source".into(),
        string_value(if source.is_empty() {
            "qishui-cache"
        } else {
            source
        }),
    );
    out.insert("cachedAt".into(), num(now_ms));
    Some(Value::Object(out))
}

/// `qishuiLyricPayload(display, track, base, id)`：返回 `{ lyric, tlyric }`（**未转换**）。
pub fn lyric_payload(
    display: &Value,
    track: &Value,
    base: &Value,
    id: &str,
    sink: &mut dyn LyricCacheSink,
    now_ms: f64,
) -> Value {
    let lyric_info = pick_objects(&[
        field(display, "lyric_info"),
        field(track, "lyric_info"),
        field(base, "lyric_info"),
    ]);
    let lyric_entity = pick_objects(&[
        field(&lyric_info, "lyric_entity"),
        field(&lyric_info, "lyric"),
        field(&lyric_info, "original_lyric"),
    ]);
    let lyric = normalize_lyric_body(
        first_truthy(&[
            field(&lyric_entity, "content"),
            field(&lyric_info, "content"),
            field(&lyric_info, "lyric"),
            field(&lyric_info, "lyric_text"),
        ])
        .unwrap_or(&Value::Null),
    );
    let translations = pick_array(&[
        &field(&lyric_info, "lang_translations")
            .cloned()
            .unwrap_or(Value::Null),
        &field(&lyric_info, "translations")
            .cloned()
            .unwrap_or(Value::Null),
        &field(&lyric_info, "translation")
            .cloned()
            .unwrap_or(Value::Null),
    ]);
    let mut tlyric = String::new();
    for item in translations
        .as_array()
        .map(|items| items.as_slice())
        .unwrap_or(&[])
    {
        let entity = pick_objects(&[field(item, "lyric_entity"), Some(item)]);
        let text = normalize_lyric_body(
            first_truthy(&[
                field(&entity, "content"),
                field(item, "content"),
                field(item, "lyric"),
                field(item, "lyric_text"),
            ])
            .unwrap_or(&Value::Null),
        );
        if !text.is_empty() {
            tlyric = text;
            break;
        }
    }
    if let Some(payload) = cache_lyric(
        &Value::String(id.to_string()),
        &Value::String(lyric.clone()),
        &Value::String(tlyric.clone()),
        "qishui-openapi-cache",
        now_ms,
    ) {
        sink.put(id, payload);
    }
    let mut out = Obj::new();
    out.insert("lyric".into(), Value::String(lyric));
    out.insert("tlyric".into(), Value::String(tlyric));
    Value::Object(out)
}

/// `qishuiLyricTextFromNode(value)`：递归找一段歌词正文；URL 与解析失败都当空。
pub fn lyric_text_from_node(value: &Value) -> String {
    let value = maybe_parse_json(value);
    if let Value::String(text) = &value {
        let text = normalize_lyric_body(&Value::String(text.clone()));
        return if text.starts_with("http://") || text.starts_with("https://") {
            String::new()
        } else {
            text
        };
    }
    if !matches!(value, Value::Object(_) | Value::Array(_)) {
        return String::new();
    }
    let from_field = first_object(&[
        field(&value, "lyric_entity"),
        field(&value, "lyricEntity"),
        field(&value, "original_lyric"),
        field(&value, "originalLyric"),
    ]);
    let entity = match from_field {
        Some(entity) => entity.clone(),
        None => value.clone(),
    };
    for key in [
        "content",
        "lyric_text",
        "lyricText",
        "text",
        "original_content",
        "originalContent",
    ] {
        let text = lyric_text_from_node(field(&entity, key).unwrap_or(&Value::Null));
        if !text.is_empty() {
            return text;
        }
    }
    // `entity !== value`：命中了四个字段之一才继续往下钻。
    if from_field.is_some() {
        return lyric_text_from_node(&entity);
    }
    String::new()
}

fn path_is_translation(path: &str) -> bool {
    static TRANSLATION_RE: OnceLock<Regex> = OnceLock::new();
    TRANSLATION_RE
        .get_or_init(|| Regex::new(r"(?i)translat|tlyric|lang_translation|translated").unwrap())
        .is_match(path)
}

fn key_is_lyric(key: &str) -> bool {
    static LYRIC_KEY_RE: OnceLock<Regex> = OnceLock::new();
    LYRIC_KEY_RE
        .get_or_init(|| Regex::new(r"(?i)lyric|lyrics|tlyric|translation").unwrap())
        .is_match(key)
}

fn key_skips_subtree(key: &str) -> bool {
    static SKIP_RE: OnceLock<Regex> = OnceLock::new();
    SKIP_RE
        .get_or_init(|| {
            Regex::new(r"(?i)^(album_tracks|artist_tracks|chart_tracks|comments|prompts|recommend_media_list)$")
                .unwrap()
        })
        .is_match(key)
}

struct LyricScan {
    lyric: String,
    tlyric: String,
    visited: usize,
}

impl LyricScan {
    fn done(&self) -> bool {
        !self.lyric.is_empty() && !self.tlyric.is_empty()
    }

    fn visit(&mut self, node: &Value, path: &str, depth: usize) {
        if depth > 7 || self.visited >= 600 || self.done() {
            return;
        }
        let node = maybe_parse_json(node);
        if !matches!(node, Value::Object(_) | Value::Array(_)) {
            return;
        }
        // JS 用对象引用去重；JSON 树里没有共享引用的可能，逐对象计数即可。
        self.visited += 1;
        let keys = js_object_keys(&node);
        for key in keys.iter().take(120) {
            let child = field(&node, key).unwrap_or(&Value::Null);
            let child_path = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            if key_is_lyric(key) {
                let text = lyric_text_from_node(child);
                if !text.is_empty() {
                    if path_is_translation(&child_path) {
                        if self.tlyric.is_empty() {
                            self.tlyric = text;
                        }
                    } else if self.lyric.is_empty() {
                        self.lyric = text;
                    }
                }
            }
            if key_skips_subtree(key) {
                continue;
            }
            self.visit(child, &child_path, depth + 1);
        }
    }
}

/// `extractQishuiLyrics(payload)`：在整棵树里找原文与翻译歌词。
pub fn extract_lyrics(payload: &Value) -> Value {
    let mut scan = LyricScan {
        lyric: String::new(),
        tlyric: String::new(),
        visited: 0,
    };
    scan.visit(payload, "", 0);
    let mut out = Obj::new();
    out.insert("lyric".into(), Value::String(scan.lyric));
    out.insert("tlyric".into(), Value::String(scan.tlyric));
    Value::Object(out)
}

// ---------- 媒体条目映射 ----------

/// `mapQishuiMedia(raw, index, query, opts)`。
///
/// `direct_playable` 对应 `opts.directPlayable`；`sink` / `now_ms` 供歌词缓存与 `cachedAt`。
pub fn map_media(
    raw: &Value,
    index: usize,
    query: &str,
    direct_playable: bool,
    sink: &mut dyn LyricCacheSink,
    now_ms: f64,
) -> Option<Value> {
    let empty = Value::Object(Obj::new());
    let raw = if js_truthy(raw) { raw } else { &empty };
    let entity = pick_objects(&[field(raw, "entity"), field(raw, "data"), Some(raw)]);
    let media = pick_objects(&[field(&entity, "media"), field(raw, "media"), Some(&entity)]);
    let wrapper = pick_objects(&[
        field(&entity, "track_wrapper"),
        field(&media, "track_wrapper"),
        field(raw, "track_wrapper"),
    ]);
    let track = pick_objects(&[
        field(&wrapper, "track"),
        field(&media, "track_entity"),
        field(raw, "track_entity"),
        field(&media, "track"),
        field(raw, "track"),
        Some(&media),
    ]);
    let base = pick_objects(&[
        field(&track, "base_info"),
        field(&media, "base_info"),
        field(raw, "base_info"),
        Some(&track),
    ]);
    let display = pick_objects(&[
        field(&track, "display_info"),
        field(&media, "display_info"),
        field(raw, "display_info"),
    ]);
    let related = pick_objects(&[
        field(&track, "related_info"),
        field(&media, "related_info"),
        field(raw, "related_info"),
    ]);
    let fallback_id = format!("qishui-{index}-{query}");
    let id = truthy_text(&[
        field(&base, "id"),
        field(&track, "id"),
        field(&media, "id"),
        field(raw, "id"),
        field(raw, "media_id"),
        field(raw, "item_id"),
        field(raw, "song_id"),
        field(raw, "vid"),
    ]);
    let id = if id.is_empty() { fallback_id } else { id };
    let name = truthy_text(&[
        field(&base, "name"),
        field(&base, "title"),
        field(&track, "name"),
        field(&track, "title"),
        field(&media, "name"),
        field(raw, "name"),
        field(raw, "title"),
    ]);
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let artists = artists(&related, &base, &display, &track, &media);
    let joined: Vec<String> = artists
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|artist| normalize_text(field(artist, "name").unwrap_or(&Value::Null)))
                .collect()
        })
        .unwrap_or_default();
    let artist = {
        let text = joined
            .iter()
            .filter(|part| !part.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" / ");
        if text.is_empty() {
            truthy_text(&[field(&base, "author"), field(raw, "author")])
        } else {
            text
        }
    };
    let album_link = pick_objects(&[
        field(&related, "album_link"),
        field(&related, "album"),
        field(&base, "album"),
        field(&display, "album"),
        field(&track, "album"),
        field(&media, "album"),
    ]);
    let album = truthy_text(&[
        field(&album_link, "name"),
        field(&album_link, "title"),
        field(&base, "album_name"),
        field(&display, "album_name"),
    ]);
    let cover = first_image_url(
        "~c5_375x375.jpg",
        &[
            field(&display, "cover_url").unwrap_or(&Value::Null),
            field(&display, "url_cover").unwrap_or(&Value::Null),
            field(&base, "cover_url").unwrap_or(&Value::Null),
            field(&base, "url_cover").unwrap_or(&Value::Null),
            field(&album_link, "cover_url").unwrap_or(&Value::Null),
            field(&album_link, "url_cover").unwrap_or(&Value::Null),
            field(&track, "url_cover").unwrap_or(&Value::Null),
            field(&track, "cover_url").unwrap_or(&Value::Null),
            field(&media, "cover_url").unwrap_or(&Value::Null),
            field(&media, "url_cover").unwrap_or(&Value::Null),
            field(raw, "cover_url").unwrap_or(&Value::Null),
            field(raw, "cover").unwrap_or(&Value::Null),
            field(raw, "url_cover").unwrap_or(&Value::Null),
        ],
    );
    let duration_ms = truthy_number(&[
        field(&base, "duration_ms"),
        field(&base, "duration"),
        field(&track, "duration_ms"),
        field(&track, "duration"),
        field(&media, "duration_ms"),
        field(&media, "duration"),
        field(raw, "duration"),
    ]);
    let lyric_data = lyric_payload(&display, &track, &base, &id, sink, now_ms);
    let popularity = truthy_number(&[
        field(raw, "popularity"),
        field(raw, "hot"),
        field(raw, "heat"),
        field(raw, "play_count"),
        field(raw, "playCount"),
        field(&related, "play_count"),
        field(&related, "playCount"),
    ]);
    // `track.label_info && track.label_info.only_vip_playable ? 1 : 0` —— 真值判断，
    // 字符串 "0" 也算收费。
    let fee = field(&track, "label_info")
        .and_then(|label| field(label, "only_vip_playable"))
        .is_some_and(js_truthy);

    let mut out = Obj::new();
    out.insert("provider".into(), string_value("qishui"));
    out.insert("source".into(), string_value("qishui"));
    out.insert("type".into(), string_value("qishui"));
    out.insert("id".into(), Value::String(id.clone()));
    out.insert("providerSongId".into(), Value::String(id));
    out.insert("name".into(), Value::String(name));
    out.insert("artist".into(), Value::String(artist));
    out.insert("artists".into(), artists);
    out.insert("album".into(), Value::String(album));
    out.insert("cover".into(), Value::String(cover));
    out.insert(
        "duration".into(),
        num(normalize_duration_seconds(&num(duration_ms))),
    );
    out.insert("popularity".into(), num(popularity));
    out.insert("fee".into(), num(if fee { 1.0 } else { 0.0 }));
    out.insert("playable".into(), Value::Bool(direct_playable));
    out.insert(
        "playbackMode".into(),
        string_value(if direct_playable {
            "direct-url"
        } else {
            "recommend-match"
        }),
    );
    out.insert(
        "recommendationSource".into(),
        string_value(if direct_playable {
            "qishui-pc-session"
        } else {
            "qishui-openapi"
        }),
    );
    out.insert("qishuiRank".into(), num(index as f64));
    out.insert("qishuiQuery".into(), string_value(query));
    out.insert(
        "lyric".into(),
        lyric_data
            .get("lyric")
            .cloned()
            .unwrap_or_else(|| string_value("")),
    );
    out.insert(
        "tlyric".into(),
        lyric_data
            .get("tlyric")
            .cloned()
            .unwrap_or_else(|| string_value("")),
    );
    out.insert(
        "restriction".into(),
        restriction(
            "provider_limited",
            "汽水音乐当前作为推荐/匹配源接入，播放时会自动寻找其它可播版本。",
            "switch_source",
            None,
        ),
    );
    Some(Value::Object(out))
}

/// `dedupeQishuiSongs(songs)`：按 `providerSongId || id` 去重，保留首次出现。
pub fn dedupe_songs(songs: &Value) -> Value {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<Value> = Vec::new();
    for song in songs
        .as_array()
        .map(|items| items.as_slice())
        .unwrap_or(&[])
    {
        let id = field(song, "id").unwrap_or(&Value::Null);
        if !js_truthy(song) || !js_truthy(id) {
            continue;
        }
        let key = truthy_js_string(&[field(song, "providerSongId"), field(song, "id")]);
        if !seen.insert(key) {
            continue;
        }
        out.push(song.clone());
    }
    Value::Array(out)
}

/// `mapQishuiMediaList(rawItems, query, opts)`。
pub fn map_media_list(
    raw_items: &Value,
    query: &str,
    direct_playable: bool,
    sink: &mut dyn LyricCacheSink,
    now_ms: f64,
) -> Value {
    map_media_list_slice(
        raw_items.as_array().map(Vec::as_slice).unwrap_or(&[]),
        query,
        direct_playable,
        sink,
        now_ms,
    )
}

/// 同 [`map_media_list`]，但直接借用切片（调用方不必为了映射再克隆整个数组）。
pub fn map_media_list_slice(
    raw_items: &[Value],
    query: &str,
    direct_playable: bool,
    sink: &mut dyn LyricCacheSink,
    now_ms: f64,
) -> Value {
    let mapped: Vec<Value> = raw_items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| map_media(item, index, query, direct_playable, sink, now_ms))
        .collect();
    dedupe_songs(&Value::Array(mapped))
}

// ---------- 歌单 ----------

fn like_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)喜欢|收藏|favorite|liked").unwrap())
}

/// `qishuiPlaylistLikeName(name)`。
pub fn playlist_like_name(name: &Value) -> bool {
    let text = js_string(name);
    like_name_re().is_match(&text) || text.contains('\u{559c}') || text.contains('\u{6536}')
}

/// `qishuiPlaylistPrimaryLikeName(name)`：只认 `favorite|liked` 与「喜欢」，不含「收藏」。
pub fn playlist_primary_like_name(name: &Value) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let text = js_string(name);
    RE.get_or_init(|| Regex::new(r"(?i)favorite|liked").unwrap())
        .is_match(&text)
        || text.contains("喜欢")
}

/// `qishuiPlaylistIdFromItem(item)`。
pub fn playlist_id_from_item(item: &Value) -> String {
    truthy_text(&[
        field(item, "playlist_id"),
        field(item, "playlistId"),
        field(item, "collection_id"),
        field(item, "collectionId"),
        field(item, "id"),
        field(item, "item_id"),
        field(item, "resource_id"),
        field(item, "object_id"),
        field(item, "server_id"),
    ])
}

/// `qishuiPlaylistNameFromItem(item)`。
pub fn playlist_name_from_item(item: &Value) -> String {
    truthy_text(&[
        field(item, "title"),
        field(item, "public_title"),
        field(item, "publicTitle"),
        field(item, "name"),
        field(item, "display_title"),
        field(item, "display_name"),
        field(item, "playlist_name"),
        field(item, "collection_name"),
    ])
}

/// `qishuiPlaylistCoverFromItem(item)`。
pub fn playlist_cover_from_item(item: &Value) -> String {
    first_image_url(
        "~c5_300x300.jpg",
        &[
            field(item, "cover_url").unwrap_or(&Value::Null),
            field(item, "cover").unwrap_or(&Value::Null),
            field(item, "cover_uri").unwrap_or(&Value::Null),
            field(item, "image").unwrap_or(&Value::Null),
            field(item, "image_url").unwrap_or(&Value::Null),
            field(item, "url_cover").unwrap_or(&Value::Null),
            field(item, "icon").unwrap_or(&Value::Null),
            field(item, "avatar").unwrap_or(&Value::Null),
        ],
    )
}

/// `qishuiPlaylistTrackCountFromItem(item)`。
pub fn playlist_track_count_from_item(item: &Value) -> f64 {
    truthy_number(&[
        field(item, "count_tracks"),
        field(item, "track_count"),
        field(item, "media_count"),
        field(item, "count"),
        field(item, "total"),
        field(item, "song_count"),
    ])
}

fn playlist_type_hint(text: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)playlist|collection|fav|songlist|歌单").unwrap())
        .is_match(text)
}

/// `extractQishuiPlaylistCards(payload)`：深度扫描歌单卡片。
pub fn extract_playlist_cards(payload: &Value) -> Value {
    let empty = Value::Null;
    let data = first_truthy(&[field(payload, "data"), Some(payload)]).unwrap_or(&empty);
    let mut out: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    visit_playlist_node(data, 0, &mut out, &mut seen);
    Value::Array(out)
}

fn visit_playlist_node(
    node: &Value,
    depth: usize,
    out: &mut Vec<Value>,
    seen: &mut HashSet<String>,
) {
    if depth > 6 {
        return;
    }
    if let Value::Array(items) = node {
        for item in items {
            visit_playlist_node(item, depth + 1, out, seen);
        }
        return;
    }
    if !matches!(node, Value::Object(_)) {
        return;
    }
    // `node` 自己也是候选：同一节点会被检查两遍，靠 id|name 去重。
    let candidates = [
        field(node, "playlist"),
        field(node, "playlist_info"),
        field(node, "collection"),
        field(node, "collect_playlist"),
        field(node, "fav_playlist"),
        field(node, "resource"),
        Some(node),
    ];
    for candidate in candidates {
        let Some(item) = candidate else { continue };
        if !matches!(item, Value::Object(_)) {
            continue;
        }
        let id = playlist_id_from_item(item);
        let name = playlist_name_from_item(item);
        let count = playlist_track_count_from_item(item);
        let type_text = truthy_text(&[
            field(item, "type"),
            field(item, "card_type"),
            field(item, "resource_type"),
            field(node, "type"),
        ]);
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let like = playlist_like_name(&Value::String(name.clone()));
        if count == 0.0 && !like && !playlist_type_hint(&format!("{type_text} {name}")) {
            continue;
        }
        let key = format!("{id}|{name}");
        if !seen.insert(key) {
            continue;
        }
        let owner = field(item, "owner");
        let owner_name = owner
            .and_then(|owner| {
                first_truthy(&[field(owner, "nickname"), field(owner, "public_name")])
            })
            .cloned();
        let mut creator_values: Vec<Option<&Value>> = vec![
            field(item, "creator_name"),
            field(item, "author_name"),
            field(item, "owner_name"),
        ];
        if let Some(owner_name) = owner_name.as_ref() {
            creator_values.push(Some(owner_name));
        }
        let creator = {
            let text = truthy_text(&creator_values);
            if text.is_empty() {
                "汽水音乐".to_string()
            } else {
                text
            }
        };
        let mut card = Obj::new();
        card.insert("provider".into(), string_value("qishui"));
        card.insert("source".into(), string_value("qishui"));
        card.insert("type".into(), string_value("playlist"));
        card.insert("id".into(), Value::String(id));
        card.insert("name".into(), Value::String(name));
        card.insert(
            "cover".into(),
            Value::String(playlist_cover_from_item(item)),
        );
        card.insert("trackCount".into(), num(count));
        card.insert(
            "playCount".into(),
            num(truthy_number(&[
                field(item, "play_count"),
                field(item, "playCount"),
            ])),
        );
        card.insert("creator".into(), Value::String(creator));
        card.insert("subscribed".into(), Value::Bool(true));
        card.insert("virtual".into(), Value::Bool(false));
        card.insert("webSession".into(), Value::Bool(true));
        card.insert("isLiked".into(), Value::Bool(like));
        card.insert("playbackMode".into(), string_value("recommend-match"));
        out.push(Value::Object(card));
    }
    for key in js_object_keys(node).iter().take(80) {
        visit_playlist_node(
            field(node, key).unwrap_or(&Value::Null),
            depth + 1,
            out,
            seen,
        );
    }
}

/// `buildQishuiVirtualPlaylist(id, name, songs, extra)`。
pub fn build_virtual_playlist(id: &str, name: &str, songs: &Value, extra: &Value) -> Value {
    build_virtual_playlist_slice(
        id,
        name,
        songs.as_array().map(Vec::as_slice).unwrap_or(&[]),
        extra,
    )
}

/// 同 [`build_virtual_playlist`]，但直接借用歌曲切片（只需读封面与数量）。
pub fn build_virtual_playlist_slice(id: &str, name: &str, songs: &[Value], extra: &Value) -> Value {
    let first_cover = songs
        .iter()
        .map(|song| field(song, "cover").unwrap_or(&Value::Null))
        .find(|cover| js_truthy(cover))
        .map(js_string);
    let cover = match first_truthy(&[field(extra, "cover")]) {
        Some(cover) => js_string(cover),
        None => first_cover.unwrap_or_default(),
    };
    let mut out = Obj::new();
    out.insert("provider".into(), string_value("qishui"));
    out.insert("source".into(), string_value("qishui"));
    out.insert("type".into(), string_value("playlist"));
    out.insert("id".into(), string_value(id));
    out.insert("name".into(), string_value(name));
    out.insert("cover".into(), Value::String(cover));
    out.insert(
        "trackCount".into(),
        num(truthy_number(&[
            field(extra, "trackCount"),
            Some(&num(songs.len() as f64)),
        ])),
    );
    out.insert(
        "playCount".into(),
        num(truthy_number(&[field(extra, "playCount")])),
    );
    out.insert(
        "creator".into(),
        Value::String(
            field(extra, "creator")
                .filter(|value| js_truthy(value))
                .map(js_string)
                .unwrap_or_else(|| "汽水音乐".to_string()),
        ),
    );
    out.insert(
        "subscribed".into(),
        Value::Bool(field(extra, "subscribed").is_some_and(js_truthy)),
    );
    out.insert(
        "shelfPane".into(),
        Value::String(
            field(extra, "shelfPane")
                .filter(|value| js_truthy(value))
                .map(js_string)
                .unwrap_or_default(),
        ),
    );
    out.insert(
        "owned".into(),
        Value::Bool(field(extra, "owned").is_some_and(js_truthy)),
    );
    out.insert("virtual".into(), Value::Bool(true));
    out.insert(
        "webSession".into(),
        Value::Bool(field(extra, "webSession").is_some_and(js_truthy)),
    );
    out.insert("playbackMode".into(), string_value("recommend-match"));
    Value::Object(out)
}

/// `buildQishuiFeedPlaylist(songs)`：虚拟「汽水推荐」歌单。
pub fn build_feed_playlist(songs: &Value) -> Value {
    let songs = songs.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let first_cover = songs
        .iter()
        .map(|song| field(song, "cover").unwrap_or(&Value::Null))
        .find(|cover| js_truthy(cover))
        .map(js_string)
        .unwrap_or_default();
    let mut out = Obj::new();
    out.insert("provider".into(), string_value("qishui"));
    out.insert("source".into(), string_value("qishui"));
    out.insert("type".into(), string_value("playlist"));
    out.insert("id".into(), string_value(QISHUI_FEED_PLAYLIST_ID));
    out.insert("name".into(), string_value("汽水推荐"));
    out.insert("cover".into(), Value::String(first_cover));
    out.insert("trackCount".into(), num(songs.len() as f64));
    out.insert("playCount".into(), num(0.0));
    out.insert("creator".into(), string_value("汽水音乐"));
    out.insert("subscribed".into(), Value::Bool(false));
    out.insert("virtual".into(), Value::Bool(true));
    out.insert("playbackMode".into(), string_value("recommend-match"));
    Value::Object(out)
}

pub const QISHUI_FEED_PLAYLIST_ID: &str = "qishui-feed";
pub const QISHUI_LIKED_PLAYLIST_ID: &str = "qishui-liked";
pub const QISHUI_RECENT_PLAYLIST_ID: &str = "qishui-recent";

// ---------- 公开目录与搜索 ----------

/// `mapQishuiPublicItem(raw, index, query)`：公开目录（免签名）搜索结果的映射。
pub fn map_public_item(
    raw: &Value,
    index: usize,
    query: &str,
    sink: &mut dyn LyricCacheSink,
    now_ms: f64,
) -> Option<Value> {
    let raw = if js_truthy(raw) { raw } else { &Value::Null };
    let author = pick_objects(&[
        field(raw, "author_info"),
        field(raw, "author"),
        field(raw, "artist"),
    ]);
    let album = pick_objects(&[field(raw, "album_info"), field(raw, "album")]);
    let id = truthy_text(&[
        field(raw, "item_id"),
        field(raw, "id"),
        field(raw, "song_id"),
        field(raw, "music_id"),
    ]);
    let id = if id.is_empty() {
        format!("qishui-public-{index}-{query}")
    } else {
        id
    };
    let name = truthy_text(&[
        field(raw, "title"),
        field(raw, "name"),
        field(raw, "song_name"),
    ]);
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let artist_name = truthy_text(&[
        field(&author, "name"),
        field(raw, "author_name"),
        field(raw, "artist_name"),
        field(raw, "singer"),
    ]);
    let lyric_info = pick_objects(&[field(raw, "lyric_info"), field(raw, "lyric")]);
    let lyric = normalize_lyric_body(
        first_truthy(&[
            field(&lyric_info, "lyric_text"),
            field(&lyric_info, "content"),
            field(&lyric_info, "lyric"),
            field(raw, "lyric_text"),
        ])
        .unwrap_or(&Value::Null),
    );
    if let Some(payload) = cache_lyric(
        &Value::String(id.clone()),
        &Value::String(lyric.clone()),
        &Value::String(String::new()),
        "qishui-public-search-cache",
        now_ms,
    ) {
        sink.put(&id, payload);
    }
    let artists = if artist_name.is_empty() {
        Value::Array(Vec::new())
    } else {
        let author_id = truthy_text(&[field(&author, "id"), field(&author, "author_id")]);
        let mut entry = Obj::new();
        entry.insert("id".into(), Value::String(author_id.clone()));
        entry.insert("name".into(), Value::String(artist_name.clone()));
        entry.insert("mid".into(), Value::String(author_id));
        Value::Array(vec![Value::Object(entry)])
    };
    let cover = first_url(
        first_truthy(&[
            field(raw, "cover_url"),
            field(raw, "cover"),
            field(raw, "artwork"),
            field(&album, "cover_url"),
        ])
        .unwrap_or(&Value::Null),
    );
    let duration_raw = truthy_number(&[field(raw, "duration"), field(raw, "duration_ms")]);
    let duration = if duration_raw > 10_000.0 {
        crate::js::js_round(duration_raw / 1000.0)
    } else {
        duration_raw
    };
    let fee = field(raw, "qishui_label_info")
        .and_then(|label| field(label, "only_vip_playable"))
        .is_some_and(js_truthy);

    let mut out = Obj::new();
    out.insert("provider".into(), string_value("qishui"));
    out.insert("source".into(), string_value("qishui"));
    out.insert("type".into(), string_value("qishui"));
    out.insert("id".into(), Value::String(id.clone()));
    out.insert("providerSongId".into(), Value::String(id));
    out.insert("name".into(), Value::String(name));
    out.insert("artist".into(), Value::String(artist_name));
    out.insert("artists".into(), artists);
    out.insert(
        "album".into(),
        Value::String(truthy_text(&[
            field(&album, "name"),
            field(raw, "album_name"),
        ])),
    );
    out.insert("cover".into(), Value::String(cover));
    out.insert("duration".into(), num(duration));
    out.insert("fee".into(), num(if fee { 1.0 } else { 0.0 }));
    out.insert("playable".into(), Value::Bool(false));
    out.insert("playbackMode".into(), string_value("recommend-match"));
    out.insert(
        "recommendationSource".into(),
        string_value("qishui-public-catalog"),
    );
    out.insert("qishuiRank".into(), num(index as f64));
    out.insert("qishuiQuery".into(), string_value(query));
    out.insert("lyric".into(), Value::String(lyric));
    out.insert("tlyric".into(), string_value(""));
    out.insert(
        "restriction".into(),
        restriction(
            "provider_limited",
            "汽水音乐当前作为搜索/匹配源接入，播放时会自动寻找其它可播版本。",
            "switch_source",
            None,
        ),
    );
    Some(Value::Object(out))
}

fn punc_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\s\p{P}\p{S}]+").unwrap())
}

/// `qishuiSearchComparable(value)`：NFKC → 小写 → 去掉空白/标点/符号。
pub fn search_comparable(value: &Value) -> String {
    let text = normalize_text(value);
    let folded: String = text.nfkc().collect();
    let lowered = folded.to_lowercase();
    punc_re().replace_all(&lowered, "").into_owned()
}

/// `qishuiPublicSearchScore(song, keywords)`。
pub fn public_search_score(song: &Value, keywords: &Value) -> f64 {
    score_with_search_keywords(song, &prepare_search_keywords(keywords))
}

/// 一次请求内复用的关键词归一化结果：主查询串 + 归一化后长度 ≥2 的分词。
struct SearchKeywords {
    query: String,
    tokens: Vec<String>,
}

/// 把 `keywords` 归一化一次（NFKC/小写/去标点）并切出 token；所有候选曲目复用。
fn prepare_search_keywords(keywords: &Value) -> SearchKeywords {
    let query = search_comparable(keywords);
    let raw = normalize_text(keywords);
    let tokens = raw
        .split(is_js_whitespace)
        .filter(|token| !token.is_empty())
        .map(|token| search_comparable(&Value::String(token.to_string())))
        .filter(|token| js_len(token) >= 2)
        .collect();
    SearchKeywords { query, tokens }
}

fn score_with_search_keywords(song: &Value, keywords: &SearchKeywords) -> f64 {
    let query = keywords.query.as_str();
    if query.is_empty() {
        return 0.0;
    }
    let name = search_comparable(field(song, "name").unwrap_or(&Value::Null));
    let artist = search_comparable(field(song, "artist").unwrap_or(&Value::Null));
    let album = search_comparable(field(song, "album").unwrap_or(&Value::Null));
    let mut score = 0.0;
    if name == query {
        score += 180.0;
    } else if name.contains(query) {
        score += 120.0;
    } else if !name.is_empty() && query.contains(&name) && js_len(&name) >= 2 {
        score += 70.0;
    }
    if artist == query {
        score += 150.0;
    } else if artist.contains(query) {
        score += 105.0;
    }
    if album == query {
        score += 80.0;
    } else if album.contains(query) {
        score += 45.0;
    }
    for token in &keywords.tokens {
        if name.contains(token) {
            score += 28.0;
        }
        if artist.contains(token) {
            score += 22.0;
        }
        if album.contains(token) {
            score += 10.0;
        }
    }
    score
}

/// `rankQishuiPublicSongs(songs, keywords, limit)`：同分按原序，`limit` 至少 1。
pub fn rank_public_songs(songs: &Value, keywords: &Value, limit: &Value) -> Value {
    let items: &[Value] = songs.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let prepared = prepare_search_keywords(keywords);
    let scored: Vec<(usize, f64)> = items
        .iter()
        .enumerate()
        .map(|(index, song)| (index, score_with_search_keywords(song, &prepared)))
        .collect();
    let matched: Vec<(usize, f64)> = scored
        .iter()
        .filter(|(_, score)| *score > 0.0)
        .copied()
        .collect();
    let mut source = if matched.is_empty() { scored } else { matched };
    source.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });
    let limit_number = js_number(limit);
    let limit_number = if limit_number.is_nan() || limit_number == 0.0 {
        8.0
    } else {
        limit_number
    };
    let take = if limit_number < 1.0 {
        1
    } else {
        limit_number as i64 as usize
    };
    Value::Array(
        source
            .into_iter()
            .take(take)
            .map(|(index, _)| items[index].clone())
            .collect(),
    )
}

/// `extractQishuiPcSearchItems(payload)`：PC 搜索按 `result_groups` 分组。
pub fn extract_pc_search_items(payload: &Value) -> Value {
    let empty = Value::Null;
    let data = first_truthy(&[field(payload, "data"), Some(payload)]).unwrap_or(&empty);
    let search_result = field(data, "search_result");
    let groups = pick_array(&[
        &field(data, "result_groups").cloned().unwrap_or(Value::Null),
        &field(data, "resultGroups").cloned().unwrap_or(Value::Null),
        &search_result
            .and_then(|node| field(node, "result_groups"))
            .cloned()
            .unwrap_or(Value::Null),
        &field(payload, "result_groups")
            .cloned()
            .unwrap_or(Value::Null),
    ]);
    let mut items: Vec<Value> = Vec::new();
    for group in groups
        .as_array()
        .map(|items| items.as_slice())
        .unwrap_or(&[])
    {
        let group_data = first_truthy(&[
            field(group, "data"),
            field(group, "items"),
            field(group, "list"),
            field(group, "result"),
        ])
        .cloned()
        .unwrap_or(Value::Null);
        if let Value::Array(list) = &group_data {
            items.extend(list.iter().cloned());
        } else {
            if let Value::Array(list) = extract_media_list(&group_data) {
                items.extend(list);
            }
        }
    }
    if items.is_empty() {
        return extract_media_list(data);
    }
    Value::Array(items)
}

// ---------- 评论 ----------

/// `extractQishuiCommentList(payload)`。
pub fn extract_comment_list(payload: &Value) -> Value {
    let empty = Value::Null;
    let data = first_truthy(&[field(payload, "data"), Some(payload)]).unwrap_or(&empty);
    pick_array(&[
        &field(data, "comments").cloned().unwrap_or(Value::Null),
        &field(data, "comment_list").cloned().unwrap_or(Value::Null),
        &field(data, "commentList").cloned().unwrap_or(Value::Null),
        &field(data, "items").cloned().unwrap_or(Value::Null),
        &field(data, "list").cloned().unwrap_or(Value::Null),
        &field(payload, "comments").cloned().unwrap_or(Value::Null),
    ])
}

/// `mapQishuiComment(raw)`。
pub fn map_comment(raw: &Value) -> Value {
    let raw = if js_truthy(raw) { raw } else { &Value::Null };
    let comment = pick_objects(&[
        field(raw, "comment"),
        field(raw, "comment_info"),
        field(raw, "commentInfo"),
        Some(raw),
    ]);
    let user = pick_objects(&[
        field(&comment, "user"),
        field(&comment, "user_info"),
        field(&comment, "userInfo"),
        field(&comment, "author"),
        field(raw, "user"),
        field(raw, "user_info"),
        field(raw, "author"),
    ]);
    let time_raw = truthy_number(&[
        field(&comment, "create_time"),
        field(&comment, "createTime"),
        field(&comment, "created_at"),
        field(&comment, "createdAt"),
        field(&comment, "time"),
        field(raw, "create_time"),
        field(raw, "time"),
    ]);
    let time = if time_raw != 0.0 && time_raw < 10_000_000_000.0 {
        time_raw * 1000.0
    } else {
        time_raw
    };
    let mut user_out = Obj::new();
    user_out.insert(
        "id".into(),
        Value::String(truthy_text(&[
            field(&user, "id"),
            field(&user, "user_id"),
            field(&user, "userId"),
            field(&user, "uid"),
        ])),
    );
    user_out.insert(
        "nickname".into(),
        Value::String(truthy_text(&[
            field(&user, "nickname"),
            field(&user, "nick_name"),
            field(&user, "nickName"),
            field(&user, "name"),
        ])),
    );
    user_out.insert(
        "avatar".into(),
        Value::String(first_image_url(
            "~c5_100x100.jpg",
            &[
                field(&user, "avatar_url").unwrap_or(&Value::Null),
                field(&user, "avatarUrl").unwrap_or(&Value::Null),
                field(&user, "avatar").unwrap_or(&Value::Null),
                field(&user, "medium_avatar_url").unwrap_or(&Value::Null),
                field(&user, "larger_avatar_url").unwrap_or(&Value::Null),
            ],
        )),
    );
    let mut out = Obj::new();
    out.insert(
        "id".into(),
        Value::String(truthy_text(&[
            field(&comment, "id"),
            field(&comment, "comment_id"),
            field(&comment, "commentId"),
            field(raw, "id"),
        ])),
    );
    out.insert(
        "content".into(),
        Value::String(normalize_lyric_body(
            first_truthy(&[
                field(&comment, "text"),
                field(&comment, "content"),
                field(&comment, "comment_text"),
                field(&comment, "commentText"),
            ])
            .unwrap_or(&Value::Null),
        )),
    );
    out.insert(
        "likedCount".into(),
        num(truthy_number(&[
            field(&comment, "like_count"),
            field(&comment, "likeCount"),
            field(&comment, "digg_count"),
            field(&comment, "diggCount"),
            field(&comment, "liked_count"),
        ])),
    );
    out.insert("time".into(), num(time));
    out.insert("user".into(), Value::Object(user_out));
    Value::Object(out)
}

// ---------- 收藏 / 写入开关 ----------

/// `qishuiCollectionIds(value)`：数组或逗号串 → 去重后的 id 列表。
pub fn collection_ids(value: &Value) -> Value {
    let values: Vec<Value> = match value {
        Value::Array(items) => items.clone(),
        other => {
            let text = if other.is_null() {
                String::new()
            } else {
                js_string(other)
            };
            text.split(',')
                .map(|part| Value::String(part.to_string()))
                .collect()
        }
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut ids: Vec<Value> = Vec::new();
    for item in values {
        let id = if matches!(item, Value::Object(_)) {
            truthy_text(&[
                field(&item, "id"),
                field(&item, "trackId"),
                field(&item, "track_id"),
                field(&item, "providerSongId"),
            ])
        } else {
            normalize_text(&item)
        };
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        ids.push(Value::String(id));
    }
    Value::Array(ids)
}

/// `qishuiWriteEnabled(value)`：`false` / `0` / `"false"` / `"0"` / `"off"` / `"no"` 都算关。
pub fn write_enabled(value: &Value) -> bool {
    if matches!(value, Value::Bool(false)) {
        return false;
    }
    if let Value::Number(number) = value {
        if number.as_f64() == Some(0.0) {
            return false;
        }
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let text = normalize_text(value);
    !RE.get_or_init(|| Regex::new(r"(?i)^(?:false|0|off|no)$").unwrap())
        .is_match(&text)
}

// ---------- track_v2 / SEO 解析 ----------

/// `qishuiPrimaryTrackFromV2(payload)`：兼容 `data.track`、`seo_track.track` 等多种挂法。
pub fn primary_track_from_v2(payload: &Value) -> Value {
    let empty = Value::Null;
    let data = first_truthy(&[field(payload, "data"), Some(payload)]).unwrap_or(&empty);
    let seo_track = pick_objects(&[field(data, "seo_track"), field(payload, "seo_track")]);
    pick_objects(&[
        field(data, "track"),
        field(data, "track_info"),
        field(data, "trackInfo"),
        field(&seo_track, "track"),
        field(&seo_track, "track_info"),
        field(&seo_track, "trackInfo"),
        field(payload, "track"),
        field(payload, "track_info"),
        field(payload, "trackInfo"),
    ])
}

/// `qishuiTrackPlayerFromV2(payload, track)`。
pub fn track_player_from_v2(payload: &Value, track: &Value) -> Value {
    let empty = Value::Null;
    let data = first_truthy(&[field(payload, "data"), Some(payload)]).unwrap_or(&empty);
    pick_objects(&[
        field(data, "track_player"),
        field(data, "trackPlayer"),
        field(payload, "track_player"),
        field(payload, "trackPlayer"),
        field(track, "track_player"),
        field(track, "trackPlayer"),
    ])
}

/// `collectQishuiTrackV2Streams(payload)`：`{ track, player, streams, fallbackStreams }`。
pub fn collect_track_v2_streams(payload: &Value) -> Value {
    let track = primary_track_from_v2(payload);
    let player = track_player_from_v2(payload, &track);
    let audio_info = pick_objects(&[
        field(&track, "audio_info"),
        field(&track, "audioInfo"),
        field(payload, "audio_info"),
        field(payload, "audioInfo"),
    ]);
    let play_info_list = pick_array(&[
        &field(&audio_info, "play_info_list")
            .cloned()
            .unwrap_or(Value::Null),
        &field(&audio_info, "PlayInfoList")
            .cloned()
            .unwrap_or(Value::Null),
        &field(&audio_info, "playInfoList")
            .cloned()
            .unwrap_or(Value::Null),
    ]);
    let mut streams: Vec<Value> = play_info_list
        .as_array()
        .map(|items| items.as_slice())
        .unwrap_or(&[])
        .iter()
        .map(|item| stream_from_object(item, &Value::Object(Obj::new())))
        .filter(|stream| !stream.is_null())
        .collect();
    let video_model = first_truthy(&[
        field(&player, "video_model"),
        field(&player, "VideoModel"),
        field(&player, "videoModel"),
        field(&track, "video_model"),
        field(&track, "VideoModel"),
    ])
    .cloned()
    .unwrap_or_else(|| string_value(""));
    collect_video_model_streams(&video_model, "", &Value::Object(Obj::new()), &mut streams);
    let bit_rates = pick_array(&[
        &field(&track, "bit_rates").cloned().unwrap_or(Value::Null),
        &field(&track, "bitRates").cloned().unwrap_or(Value::Null),
        &field(&audio_info, "bit_rates")
            .cloned()
            .unwrap_or(Value::Null),
        &field(&audio_info, "bitRates")
            .cloned()
            .unwrap_or(Value::Null),
        &field(payload, "bit_rates").cloned().unwrap_or(Value::Null),
        &field(payload, "bitRates").cloned().unwrap_or(Value::Null),
    ]);
    let fallback_streams: Vec<Value> = bit_rates
        .as_array()
        .map(|items| items.as_slice())
        .unwrap_or(&[])
        .iter()
        .map(|item| stream_from_object(item, &Value::Object(Obj::new())))
        .filter(|stream| !stream.is_null())
        .collect();
    let mut out = Obj::new();
    out.insert("track".into(), track);
    out.insert("player".into(), player);
    out.insert("streams".into(), Value::Array(streams));
    out.insert("fallbackStreams".into(), Value::Array(fallback_streams));
    Value::Object(out)
}

/// `qishuiSeoVipOnlySignal(payload)`：SEO payload 的会员判定**必须收窄**。
///
/// 不能复用 `trackPlaybackRestriction`：`label_info.quality_map.<音质>.play_detail.need_vip`
/// 表达的是"某一档音质要不要会员"，免费曲同样会命中，按 key 名递归会把整曲误判成付费。
pub fn seo_vip_only_signal(payload: &Value) -> Value {
    let track = primary_track_from_v2(payload);
    let label = pick_objects(&[field(&track, "label_info"), field(&track, "labelInfo")]);
    let only_vip_playable = [
        field(&label, "only_vip_playable"),
        field(&label, "onlyVipPlayable"),
        field(&track, "only_vip_playable"),
        field(&track, "onlyVipPlayable"),
    ]
    .iter()
    .flatten()
    .cloned()
    .any(crate::qishui_profile::explicit_positive);
    // `limited_free_info` 常常是空字段（queue_types=[]、expire_time=0、sign=''），
    // **存在与否**才是判据，免费曲则为 null。
    let limited_free = pick_objects(&[
        field(&track, "limited_free_info"),
        field(&track, "limitedFreeInfo"),
    ]);
    let limited_free_active = limited_free.as_object().is_some_and(|map| !map.is_empty());
    let mut out = Obj::new();
    out.insert(
        "vipOnly".into(),
        Value::Bool(only_vip_playable || limited_free_active),
    );
    out.insert("onlyVipPlayable".into(), Value::Bool(only_vip_playable));
    out.insert("limitedFreeActive".into(), Value::Bool(limited_free_active));
    Value::Object(out)
}

// ---------- 播放结果 ----------

/// `qishuiUrlWithAuth(url, auth)`：已有 `#auth=` 就不再追加。
pub fn url_with_auth(url: &Value, auth: &Value) -> String {
    let url = normalize_text(url);
    let auth = normalize_text(auth);
    if url.is_empty() || auth.is_empty() || url.contains("#auth=") {
        return url;
    }
    format!("{url}#auth={}", encode_uri_component(&auth))
}

/// `encodeURIComponent` 的非保留字符集：`A-Z a-z 0-9 - _ . ! ~ * ' ( )`。
fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        let ch = *byte as char;
        let unreserved = ch.is_ascii_alphanumeric()
            || matches!(ch, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')');
        if unreserved {
            out.push(ch);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

/// `qishuiVipClientHint(bridgeStatus)`：按"没装 / 没授权 / 权益受限"分三种提示。
pub fn vip_client_hint(status: &Value) -> Value {
    let installed = field(status, "installed").is_some_and(js_truthy);
    let signing = field(status, "signing").is_some_and(js_truthy);
    let authorized = field(status, "authorized").is_some_and(js_truthy);
    let (client_installed, can_authorize, reason, message) = if !installed {
        (
            false,
            false,
            "client_missing",
            "该曲目在汽水音乐需要 VIP，本机未检测到官方汽水音乐客户端，当前只能播放试听片段。安装官方客户端后可在本机完整播放。",
        )
    } else if !signing {
        (
            true,
            true,
            if authorized {
                "signature_unavailable"
            } else {
                "client_not_authorized"
            },
            if authorized {
                "该曲目在汽水音乐需要 VIP，本机官方客户端的签名模块暂时不可用，当前只能播放试听片段。"
            } else {
                "该曲目在汽水音乐需要 VIP。已检测到本机官方客户端，打开它完成授权后即可完整播放，当前先播放试听片段。"
            },
        )
    } else {
        (
            true,
            false,
            "entitlement_limited",
            "该曲目在汽水音乐需要 VIP。本机签名已可用，但仍只返回试听片段，通常是账号权益或单曲限制。",
        )
    };
    let mut out = Obj::new();
    out.insert("required".into(), Value::Bool(true));
    out.insert("clientInstalled".into(), Value::Bool(client_installed));
    out.insert("authorized".into(), Value::Bool(authorized));
    out.insert("canAuthorize".into(), Value::Bool(can_authorize));
    out.insert("reason".into(), string_value(reason));
    out.insert("message".into(), string_value(message));
    Value::Object(out)
}

/// `qishuiSeoPlaybackResult(seo, extra)`：SEO 回退到的直连结果。
///
/// 服务端已经完成权益裁剪，这里只判断"片段是否明显短于整曲"。
pub fn seo_playback_result(seo: &Value, extra: &Value) -> Value {
    let stream = field(seo, "best").cloned().unwrap_or(Value::Null);
    let full_duration =
        normalize_duration_seconds(field(seo, "fullDuration").unwrap_or(&Value::Null));
    let stream_duration =
        normalize_duration_seconds(field(&stream, "duration").unwrap_or(&Value::Null));
    let duration = if stream_duration == 0.0 {
        full_duration
    } else {
        stream_duration
    };
    let trial = duration > 0.0 && full_duration > 0.0 && duration + 5.0 < full_duration;
    let membership = match first_truthy(&[field(extra, "membership")]) {
        Some(membership) => membership.clone(),
        None => unknown_membership(&Value::Null),
    };
    let signal = field(seo, "vipOnlySignal").cloned().unwrap_or(Value::Null);
    let vip_only = trial || field(&signal, "vipOnly").is_some_and(js_truthy);
    let quality = field(&stream, "quality").cloned().unwrap_or(Value::Null);
    let format = field(&stream, "format").cloned().unwrap_or(Value::Null);
    let bitrate = field(&stream, "bitrate").cloned().unwrap_or(Value::Null);
    let level = playback_level(&quality, &format, &bitrate);
    let membership_known = field(&membership, "membershipKnown").is_some_and(js_truthy);
    let quality_text = {
        let text =
            normalize_text(first_truthy(&[Some(&quality), Some(&format)]).unwrap_or(&Value::Null));
        if text.is_empty() {
            level.clone()
        } else {
            text
        }
    };

    let mut out = Obj::new();
    out.insert("provider".into(), string_value("qishui"));
    out.insert("playbackMode".into(), string_value("direct-url"));
    out.insert(
        "url".into(),
        Value::String(url_with_auth(
            field(&stream, "url").unwrap_or(&Value::Null),
            field(&stream, "auth").unwrap_or(&Value::Null),
        )),
    );
    out.insert("playable".into(), Value::Bool(true));
    out.insert("trial".into(), Value::Bool(trial));
    out.insert(
        "loggedIn".into(),
        Value::Bool(field(extra, "loggedIn").is_some_and(js_truthy)),
    );
    out.insert("playbackKeyReady".into(), Value::Bool(true));
    out.insert("membershipKnown".into(), Value::Bool(membership_known));
    out.insert(
        "vipType".into(),
        num(truthy_number(&[field(&membership, "vipType")])),
    );
    out.insert(
        "vipLevel".into(),
        Value::String(if membership_known {
            let text = normalize_text(field(&membership, "vipLevel").unwrap_or(&Value::Null));
            if text.is_empty() {
                "none".to_string()
            } else {
                text
            }
        } else {
            "unknown".to_string()
        }),
    );
    out.insert(
        "isVip".into(),
        Value::Bool(field(&membership, "isVip").is_some_and(js_truthy)),
    );
    out.insert(
        "isSvip".into(),
        Value::Bool(field(&membership, "isSvip").is_some_and(js_truthy)),
    );
    out.insert(
        "vipLabel".into(),
        Value::String(if membership_known {
            let label = field(&membership, "vipLabel");
            match label {
                Some(label) if js_truthy(label) => js_string(label),
                _ => "无VIP".to_string(),
            }
        } else {
            "未知会员状态".to_string()
        }),
    );
    out.insert("level".into(), Value::String(level));
    out.insert("quality".into(), Value::String(quality_text));
    out.insert(
        "requiredTier".into(),
        string_value(if vip_only { "vip" } else { "free" }),
    );
    out.insert("vipRequired".into(), Value::Bool(vip_only));
    out.insert("br".into(), num(bitrate_for_ui(&bitrate)));
    out.insert("size".into(), num(truthy_number(&[field(&stream, "size")])));
    out.insert("duration".into(), num(duration));
    out.insert(
        "requestedQuality".into(),
        field(extra, "requestedQuality")
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| string_value("")),
    );
    out.insert("source".into(), string_value("qishui-beta-seo-track"));
    out.insert(
        "encrypted".into(),
        Value::Bool(field(&stream, "auth").is_some_and(js_truthy)),
    );
    out.insert(
        "vipClientHint".into(),
        if vip_only && trial {
            vip_client_hint(field(extra, "bridgeStatus").unwrap_or(&Value::Null))
        } else {
            Value::Null
        },
    );
    Value::Object(out)
}

// ---------- 提示：SEO 里那条"完整时长"字段 ----------

/// `qishuiObjectNumber(track, ['duration_ms','durationMs','duration'])` 的便捷封装。
pub fn track_full_duration(track: &Value) -> f64 {
    let text = object_string(track, &["duration_ms", "durationMs", "duration"]);
    let number = js_number(&Value::String(text));
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 记录每一条落缓存的 payload，用于验证"返回值与缓存不是同一份"。
    #[derive(Default)]
    struct Recorder {
        entries: Vec<(String, Value)>,
    }

    impl LyricCacheSink for Recorder {
        fn put(&mut self, id: &str, payload: Value) {
            self.entries.push((id.to_string(), payload));
        }
    }

    const NOW: f64 = 1_780_315_200_000.0;

    #[test]
    fn lyric_payload_returns_raw_but_caches_converted() {
        // 这条是整刀最容易写错的地方：同名变量遮蔽，返回原文、缓存转换后的 LRC。
        let display = json!({
            "lyric_info": { "content": "[0,1000]<0,500,0>Hi<500,500,0> there" }
        });
        let mut sink = Recorder::default();
        let payload = lyric_payload(&display, &json!({}), &json!({}), "s1", &mut sink, NOW);
        assert_eq!(
            payload["lyric"],
            json!("[0,1000]<0,500,0>Hi<500,500,0> there")
        );
        assert_eq!(sink.entries.len(), 1);
        let cached = &sink.entries[0].1;
        assert_eq!(cached["lyric"], json!("[00:00.00]Hi there"));
        assert_eq!(cached["yrc"], json!("[0,1000](0,500,0)Hi(500,500,0) there"));
        assert_eq!(cached["cachedAt"], json!(1_780_315_200_000i64));
    }

    #[test]
    fn media_list_keeps_the_first_group_when_sizes_tie() {
        let payload = json!({ "data": { "first": [{ "id": 1 }], "second": [{ "id": 2 }] } });
        assert_eq!(extract_media_list(&payload), json!([{ "id": 1 }]));
        // 元素更多的那组才顶掉前一组。
        let payload = json!({
            "data": { "first": [{ "id": 1 }], "second": [{ "id": 2 }, { "id": 3 }] }
        });
        assert_eq!(
            extract_media_list(&payload),
            json!([{ "id": 2 }, { "id": 3 }])
        );
    }

    #[test]
    fn media_fee_uses_truthiness_not_the_word_list() {
        let mut sink = DiscardLyrics;
        let song = map_media(
            &json!({ "id": "a", "name": "收费", "track": { "label_info": { "only_vip_playable": "0" } } }),
            0,
            "q",
            false,
            &mut sink,
            NOW,
        )
        .unwrap();
        // 字符串 "0" 是真值 —— 与 `explicitPositive` 的词表无关。
        assert_eq!(song["fee"], json!(1));
    }

    #[test]
    fn media_without_name_is_dropped() {
        let mut sink = DiscardLyrics;
        assert!(map_media(&json!({ "id": "only-id" }), 0, "q", false, &mut sink, NOW).is_none());
    }

    #[test]
    fn search_comparable_folds_fullwidth_and_strips_punctuation() {
        assert_eq!(search_comparable(&json!("Ｔｅｓｔ，")), "test");
        assert_eq!(search_comparable(&json!("  A  B  ")), "ab");
        assert_eq!(search_comparable(&json!("")), "");
        // NFKC 之后才是小写化，连字与兼容字符都会变。
        assert_eq!(search_comparable(&json!("ﬁle")), "file");
    }

    #[test]
    fn rank_keeps_original_order_on_ties_and_never_returns_nothing() {
        let songs = json!([
            { "name": "夜曲", "artist": "甲" },
            { "name": "夜曲", "artist": "乙" },
            { "name": "无关" }
        ]);
        let ranked = rank_public_songs(&songs, &json!("夜曲"), &json!(0));
        // 同分按原序；`limit` 0 回落到默认 8。
        assert_eq!(ranked.as_array().unwrap().len(), 2);
        assert_eq!(ranked[0]["artist"], json!("甲"));
        assert_eq!(ranked[1]["artist"], json!("乙"));
        // 一条都不命中时原序返回前 limit 条。
        let ranked = rank_public_songs(&songs, &json!("zzz"), &json!(2));
        assert_eq!(ranked[0]["artist"], json!("甲"));
        assert_eq!(ranked.as_array().unwrap().len(), 2);
    }

    #[test]
    fn comment_time_converts_seconds_at_the_ten_billion_boundary() {
        let seconds = map_comment(&json!({ "id": "c", "text": "词", "time": 9_999_999_999i64 }));
        assert_eq!(seconds["time"], json!(9_999_999_999_000i64));
        let millis = map_comment(&json!({ "id": "c", "text": "词", "time": 10_000_000_000i64 }));
        assert_eq!(millis["time"], json!(10_000_000_000i64));
    }

    #[test]
    fn extract_lyrics_reads_translation_from_any_path_segment() {
        let payload = json!({
            "data": {
                "comments": { "lyric": "不该取到" },
                "track": { "translated_lyric": { "content": "译词" } },
                "lyric_info": { "content": "原词" }
            }
        });
        let found = extract_lyrics(&payload);
        assert_eq!(found["lyric"], json!("原词"));
        assert_eq!(found["tlyric"], json!("译词"));
    }

    #[test]
    fn url_with_auth_is_idempotent_and_percent_encodes() {
        assert_eq!(
            url_with_auth(&json!("https://x/a.mp3"), &json!("a b+c/d")),
            "https://x/a.mp3#auth=a%20b%2Bc%2Fd"
        );
        // 已经有 #auth= 就不再追加。
        assert_eq!(
            url_with_auth(&json!("https://x/a.mp3#auth=old"), &json!("new")),
            "https://x/a.mp3#auth=old"
        );
        assert_eq!(
            url_with_auth(&json!("https://x/a.mp3"), &json!("")),
            "https://x/a.mp3"
        );
    }

    #[test]
    fn seo_result_treats_five_second_shortfall_as_full_track() {
        let seo = json!({
            "best": { "url": "https://x/a.mp3", "duration": 195 },
            "fullDuration": 200,
            "vipOnlySignal": { "vipOnly": true }
        });
        let result = seo_playback_result(&seo, &json!({}));
        assert_eq!(result["trial"], json!(false));
        assert_eq!(result["requiredTier"], json!("vip"));

        let seo = json!({
            "best": { "url": "https://x/a.mp3", "duration": 194 },
            "fullDuration": 200,
            "vipOnlySignal": { "vipOnly": true }
        });
        let result = seo_playback_result(&seo, &json!({}));
        assert_eq!(result["trial"], json!(true));
        // trial + vipOnly 才挂客户端提示；没给 bridgeStatus 时按"没装"算。
        assert_eq!(result["vipClientHint"]["reason"], json!("client_missing"));
    }

    #[test]
    fn virtual_playlist_falls_back_to_first_song_cover() {
        let playlist = build_virtual_playlist(
            "vp",
            "名字",
            &json!([{ "cover": "" }, { "cover": "https://a/2.jpg" }]),
            &json!({}),
        );
        assert_eq!(playlist["cover"], json!("https://a/2.jpg"));
        assert_eq!(playlist["trackCount"], json!(2));
        // `virtual` 恒真，`webSession` / `owned` 只有 extra 里给了才真。
        assert_eq!(playlist["virtual"], json!(true));
        assert_eq!(playlist["webSession"], json!(false));
        assert_eq!(playlist["playbackMode"], json!("recommend-match"));
    }

    #[test]
    fn playlist_cards_dedupe_node_against_itself() {
        let payload = json!({
            "data": {
                "a": { "playlist": { "id": "p", "name": "重名", "count": 3 }, "id": "p", "name": "重名", "count": 3 }
            }
        });
        let cards = extract_playlist_cards(&payload);
        assert_eq!(cards.as_array().unwrap().len(), 1);
        assert_eq!(cards[0]["isLiked"], json!(false));
    }

    #[test]
    fn collection_ids_accept_objects_and_comma_strings() {
        assert_eq!(
            collection_ids(&json!([{ "trackId": "a" }, { "id": "b" }])),
            json!(["a", "b"])
        );
        assert_eq!(
            collection_ids(&json!(" a, b ,a,,c ")),
            json!(["a", "b", "c"])
        );
        assert_eq!(collection_ids(&json!(null)), json!([]));
    }
}
