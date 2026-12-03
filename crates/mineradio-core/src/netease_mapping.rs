//! `server/server.js` 的**网易云映射与同源匹配**层：歌曲 / 歌单 / 艺人映射、
//! 同一录音版本的候选打分、去重合并、歌词组装。
//!
//! 这一层全是纯函数，不碰网络也不碰凭据 —— 网络编排（`findNeteaseSameTrackCandidates`、
//! `loadNeteaseLyricBundle`）留给 axum 分发那一刀。
//!
//! ## 八个按 Rust 直觉必然写错的地方
//!
//! 1. **`a.name || ''` 不做字符串化**：`mapArtists` 里 name 可能是**对象**，原样传给
//!    前端；写成 `js_string` 会把它变成 `"[object Object]"`。
//! 2. **`song.id && song.name` 会用 `0` 把歌滤掉**（`mapDailyRecommendationSongs`）——
//!    这是真值判断不是 `!= null` 判断。
//! 3. **`Number(undefined)` 是 `NaN`，但 `Number(null)` 是 `0`**。`classifyNetease…
//!    里的 `code` / `fee` 在「字段缺失」与「字段为 null」上**结果不同**（前者最终
//!    序列化成 `null`，后者是 `0`），所以缺键必须走 `NaN` 而不是 `0`。
//! 4. **JS 的 `\b` 是 ASCII 词边界**，而 `regex` crate 的 `\b` 是 Unicode 的：
//!    `\blive\b` 在 `"live现场"` 上前者为真、后者为假（中文在 Unicode 里是 word char）。
//!    `(?-u:\b)` **不管用**（实测恒假），只能显式展开成
//!    `(?:^|[^0-9A-Za-z_])(?:…)(?:[^0-9A-Za-z_]|$)`。
//! 5. **`Array.prototype.sort()` 按 UTF-16 码元比较**：Rust 的 `String: Ord` 是 UTF-8
//!    字节序，BMP 内两者一致，补充平面（emoji）会不同。艺人集合比较用 [`js_cmp`]。
//! 6. **`String.prototype.normalize('NFKC')` 会在 `toLowerCase` 之前**：顺序反过来
//!    `㍿` 之类连字就折叠不了。
//! 7. **`\s` 的字符集两边不同**：JS 含 `U+FEFF` 不含 `U+0085`，正好和 Rust 相反。
//!    分隔符清理用的是[`is_js_whitespace`]（手写扫描），不是正则的 `\s`。
//! 8. **`Object.assign({}, fallback, primary)`** 对字符串会铺成下标键 —— 歌词合并
//!    的退化路径也要对上，所以走 [`js_assign_into`]。
//!
//! 录制见 `scripts/record-netease-mapping.js`（265 条），回放见
//! `tests/netease_mapping_recorded.rs`。

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::js::{
    is_js_whitespace, js_assign_into, js_number, js_round, js_string, js_trim, js_truthy, num,
};
use crate::server_common::playback_restriction;

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// `x || ''`：返回原值（可能是对象），不是字符串。
fn or_empty(value: Option<&Value>) -> Value {
    value
        .filter(|item| js_truthy(item))
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()))
}

/// `String(x || '').trim()`。
fn trimmed(value: Option<&Value>) -> String {
    match value.filter(|item| js_truthy(item)) {
        Some(item) => js_trim(&js_string(item)).to_string(),
        None => String::new(),
    }
}

/// `Number(x) || 0` —— `NaN` 与 `0` 都归 0。
fn number_or_zero(value: &Value) -> f64 {
    let parsed = js_number(value);
    if parsed.is_finite() {
        parsed
    } else {
        0.0
    }
}

/// `Number(a || b || … || 0) || 0`。
fn number_chain(source: &Value, keys: &[&str]) -> f64 {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
        .map(number_or_zero)
        .unwrap_or(0.0)
}

/// 把可能是 `NaN` 的数字放回 JSON（`JSON.stringify(NaN)` 是 `null`）。
fn json_number(value: f64) -> Value {
    if value.is_finite() {
        num(value)
    } else {
        Value::Null
    }
}

/// `a || b || … || 0`。
fn chain_or_zero(source: &Value, keys: &[&str]) -> Value {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
        .cloned()
        .unwrap_or_else(|| num(0.0))
}

// ------------------------------------------------ 播放限制分类

/// `lastData && lastData.fee` → `Number(...)`：**字段缺失是 `NaN`，`lastData` 为 null 是 0**。
fn nullable_field_number(source: &Value, key: &str) -> f64 {
    if !js_truthy(source) {
        // `null && null.fee` 是 `null`，`Number(null)` 是 0；`0` / `''` / `false` 同理。
        return js_number(source);
    }
    match field(source, key) {
        Some(item) => js_number(item),
        None => f64::NAN,
    }
}

/// `classifyNeteasePlaybackRestriction(lastData, loginInfo)`。
pub fn classify_netease_restriction(last_data: &Value, login_info: &Value) -> Value {
    let logged_in = field(login_info, "loggedIn")
        .map(js_truthy)
        .unwrap_or(false);
    let vip_ready = field(login_info, "isVip").map(js_truthy).unwrap_or(false)
        || field(login_info, "isSvip").map(js_truthy).unwrap_or(false)
        || field(login_info, "vipLevel")
            .and_then(|item| item.as_str())
            .map(|level| level == "vip" || level == "svip")
            .unwrap_or(false)
        || nullable_field_number(login_info, "vipType") > 0.0;
    let fee = nullable_field_number(last_data, "fee");
    let code = nullable_field_number(last_data, "code");
    let free_trial = field(last_data, "freeTrialInfo")
        .map(js_truthy)
        .unwrap_or(false);

    let extra = {
        let mut map = Map::new();
        map.insert("code".to_string(), json_number(code));
        map.insert("fee".to_string(), json_number(fee));
        Value::Object(map)
    };

    if !logged_in {
        return playback_restriction(
            "netease",
            "login_required",
            "网易云需要登录后尝试获取完整播放地址",
            "login",
            &extra,
        );
    }
    if free_trial {
        return playback_restriction(
            "netease",
            "trial_only",
            "网易云仅返回试听片段，完整播放需要会员或购买",
            "upgrade",
            &extra,
        );
    }
    if fee == 1.0 {
        if vip_ready {
            return playback_restriction(
                "netease",
                "copyright_unavailable",
                "当前会员状态下仍未取得可播放地址，已尝试在网易云内匹配同一录音版本",
                "switch_source",
                &extra,
            );
        }
        return playback_restriction(
            "netease",
            "vip_required",
            "网易云歌曲需要 VIP 权限，当前无法获取完整播放地址",
            "upgrade",
            &extra,
        );
    }
    if fee == 4.0 {
        return playback_restriction(
            "netease",
            "paid_required",
            "网易云歌曲需要单曲、专辑购买或更高权限",
            "purchase",
            &extra,
        );
    }
    if fee == 8.0 {
        return playback_restriction(
            "netease",
            "copyright_unavailable",
            "当前网易云版本没有返回完整音源，已尝试匹配站内同一录音版本",
            "switch_source",
            &extra,
        );
    }
    if code == 404.0 || code == 403.0 {
        return playback_restriction(
            "netease",
            "copyright_unavailable",
            "网易云版权暂不可播，换源或稍后重试会更稳",
            "switch_source",
            &extra,
        );
    }
    playback_restriction(
        "netease",
        "url_unavailable",
        "网易云没有返回可播放地址，可能是版权、会员或地区限制",
        if logged_in { "switch_source" } else { "login" },
        &extra,
    )
}

// ------------------------------------------------ 歌曲 / 歌单 / 艺人映射

/// `mapArtists(raw)`：name 为假值的条目被丢弃；`id` 缺失时**不写这个键**。
pub fn map_artists(raw: &Value) -> Vec<Value> {
    let list = raw.as_array().cloned().unwrap_or_default();
    let mut out = Vec::with_capacity(list.len());
    for artist in list {
        let name = or_empty(field(&artist, "name"));
        if !js_truthy(&name) {
            continue;
        }
        let mut entry = Map::new();
        if let Some(id) = field(&artist, "id") {
            entry.insert("id".to_string(), id.clone());
        }
        entry.insert("name".to_string(), name);
        out.push(Value::Object(entry));
    }
    out
}

/// `mapSongRecord(s)`：对外契约里 `id` / `name` / `artistId` / `fee` 都可能整键缺席。
pub fn map_song_record(song: &Value) -> Value {
    let source = if js_truthy(song) { song } else { &Value::Null };
    let raw_artists = field(source, "ar")
        .filter(|item| js_truthy(item))
        .or_else(|| field(source, "artists").filter(|item| js_truthy(item)));
    let artists = raw_artists.map(map_artists).unwrap_or_default();
    let album = field(source, "al")
        .filter(|item| js_truthy(item))
        .or_else(|| field(source, "album").filter(|item| js_truthy(item)))
        .unwrap_or(&Value::Null);

    let artist = artists
        .iter()
        .map(|item| js_string(field(item, "name").unwrap_or(&Value::Null)))
        .collect::<Vec<_>>()
        .join(" / ");

    let popularity = {
        let raw = chain_or_zero(source, &["pop", "popularity", "score", "hotScore"]);
        let parsed = js_number(&raw);
        if parsed.is_finite() && parsed != 0.0 {
            parsed
        } else {
            0.0
        }
    };

    let search_rank = match field(source, "rank") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(text)) if text.is_empty() => Value::Null,
        Some(item) => json_number(js_number(item)),
    };

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::from("netease"));
    out.insert("source".to_string(), Value::from("netease"));
    out.insert("type".to_string(), Value::from("song"));
    if let Some(id) = field(source, "id") {
        out.insert("id".to_string(), id.clone());
    }
    if let Some(name) = field(source, "name") {
        out.insert("name".to_string(), name.clone());
    }
    out.insert("artist".to_string(), Value::String(artist));
    out.insert("artists".to_string(), Value::Array(artists.clone()));
    if let Some(first) = artists.first() {
        if let Some(id) = field(first, "id") {
            out.insert("artistId".to_string(), id.clone());
        }
    }
    out.insert("album".to_string(), or_empty(field(album, "name")));
    out.insert("albumId".to_string(), or_empty(field(album, "id")));
    out.insert(
        "cover".to_string(),
        field(album, "picUrl")
            .filter(|item| js_truthy(item))
            .or_else(|| field(album, "coverUrl").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    );
    out.insert(
        "duration".to_string(),
        chain_or_zero(source, &["dt", "duration"]),
    );
    out.insert("popularity".to_string(), num(popularity));
    out.insert("searchRank".to_string(), search_rank);
    if let Some(fee) = field(source, "fee") {
        out.insert("fee".to_string(), fee.clone());
    }
    Value::Object(out)
}

/// `mapDiscoverPlaylist(pl, tag)`。
pub fn map_discover_playlist(pl: &Value, tag: &Value) -> Value {
    let source = if js_truthy(pl) { pl } else { &Value::Null };
    let creator = field(source, "creator")
        .filter(|item| js_truthy(item))
        .or_else(|| field(source, "user").filter(|item| js_truthy(item)))
        .unwrap_or(&Value::Null);

    // `(pl.uiElement && pl.uiElement.image && pl.uiElement.image.imageUrl)`
    let ui_cover = field(source, "uiElement")
        .filter(|item| js_truthy(item))
        .and_then(|item| field(item, "image").filter(|image| js_truthy(image)))
        .and_then(|image| field(image, "imageUrl").filter(|url| js_truthy(url)));

    let cover = field(source, "picUrl")
        .filter(|item| js_truthy(item))
        .or_else(|| field(source, "coverImgUrl").filter(|item| js_truthy(item)))
        .or_else(|| field(source, "coverUrl").filter(|item| js_truthy(item)))
        .or(ui_cover)
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()));

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::from("netease"));
    out.insert("source".to_string(), Value::from("netease"));
    out.insert("type".to_string(), Value::from("playlist"));
    if let Some(id) = field(source, "id")
        .filter(|item| js_truthy(item))
        .or_else(|| field(source, "resourceId").filter(|item| js_truthy(item)))
        .or_else(|| field(source, "creativeId").filter(|item| js_truthy(item)))
    {
        out.insert("id".to_string(), id.clone());
    }
    out.insert(
        "name".to_string(),
        field(source, "name")
            .filter(|item| js_truthy(item))
            .or_else(|| field(source, "title").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    );
    out.insert("cover".to_string(), cover);
    out.insert(
        "trackCount".to_string(),
        chain_or_zero(source, &["trackCount", "songCount", "programCount"]),
    );
    out.insert(
        "playCount".to_string(),
        chain_or_zero(source, &["playCount", "playcount"]),
    );
    out.insert(
        "creator".to_string(),
        field(creator, "nickname")
            .filter(|item| js_truthy(item))
            .or_else(|| field(creator, "name").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    );
    out.insert(
        "tag".to_string(),
        if js_truthy(tag) {
            tag.clone()
        } else {
            field(source, "alg")
                .filter(|item| js_truthy(item))
                .cloned()
                .unwrap_or_else(|| Value::String(String::new()))
        },
    );
    Value::Object(out)
}

/// `mapDailyRecommendationSongs(raw)`：**`id` 为 `0` 的歌会被滤掉**（真值判断）。
pub fn map_daily_recommendation_songs(raw: &Value) -> Vec<Value> {
    let list = raw.as_array().cloned().unwrap_or_default();
    list.iter()
        .map(map_song_record)
        .filter(|song| {
            field(song, "id").map(js_truthy).unwrap_or(false)
                && field(song, "name").map(js_truthy).unwrap_or(false)
        })
        .collect()
}

/// `mapNeteasePlaylistMeta(pl, fallbackId)`。
pub fn map_netease_playlist_meta(pl: &Value, fallback_id: &Value) -> Value {
    let source = if js_truthy(pl) { pl } else { &Value::Null };
    let mut out = Map::new();
    out.insert(
        "id".to_string(),
        field(source, "id")
            .filter(|item| js_truthy(item))
            .cloned()
            .unwrap_or_else(|| fallback_id.clone()),
    );
    out.insert("name".to_string(), or_empty(field(source, "name")));
    out.insert(
        "cover".to_string(),
        field(source, "coverImgUrl")
            .filter(|item| js_truthy(item))
            .or_else(|| field(source, "cover").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    );
    out.insert(
        "trackCount".to_string(),
        chain_or_zero(source, &["trackCount", "track_count"]),
    );
    out.insert(
        "playCount".to_string(),
        chain_or_zero(source, &["playCount", "play_count"]),
    );
    out.insert(
        "creator".to_string(),
        field(source, "creator")
            .and_then(|item| field(item, "nickname"))
            .filter(|item| js_truthy(item))
            .or_else(|| field(source, "creatorNickname").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    );
    out.insert(
        "subscribed".to_string(),
        Value::Bool(field(source, "subscribed").map(js_truthy).unwrap_or(false)),
    );
    out.insert(
        "specialType".to_string(),
        chain_or_zero(source, &["specialType"]),
    );
    Value::Object(out)
}

// ------------------------------------------------ 匹配文本

fn bracket_pattern() -> &'static Regex {
    // JS: `/[（(【\[].*?[）)】\]]/g` —— `.` 不跨行，`.*?` 懒惰。
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"[（(【\[](.*?)[）)】\]]").expect("括号正则合法"))
}

fn is_source_match_separator(ch: char) -> bool {
    if is_js_whitespace(ch) {
        return true;
    }
    matches!(
        ch,
        '·' | '・'
            | '-'
            | '—'
            | '_'
            | '.'
            | ','
            | '，'
            | '。'
            | ':'
            | '：'
            | '\''
            | '"'
            | '“'
            | '”'
            | '‘'
            | '’'
            | '/'
            | '\\'
            | '|'
            | '!'
            | '?'
            | '！'
            | '？'
    )
}

/// `neteaseSourceMatchText(value)`：NFKC → 小写 → 删括号段 → 删分隔符与空白。
pub fn source_match_text(value: &Value) -> String {
    let text = if js_truthy(value) {
        js_string(value)
    } else {
        String::new()
    };
    let folded: String = text.nfkc().collect::<String>().to_lowercase();
    let without_brackets = bracket_pattern().replace_all(&folded, "").into_owned();
    without_brackets
        .chars()
        .filter(|ch| !is_source_match_separator(*ch))
        .collect()
}

/// `neteaseSourceMatchDurationMs(value)`：小于 10000 的正数按秒处理，负数归 0。
pub fn source_match_duration_ms(value: &Value) -> f64 {
    let mut duration = js_number(value);
    if !duration.is_finite() {
        duration = 0.0;
    }
    if duration > 0.0 && duration < 10_000.0 {
        duration *= 1000.0;
    }
    duration.max(0.0)
}

/// 一个被归一化过的艺人（`id` / `name` 都是字符串，可能为空）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceArtist {
    pub id: String,
    pub name: String,
}

impl SourceArtist {
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".to_string(), Value::String(self.id.clone()));
        map.insert("name".to_string(), Value::String(self.name.clone()));
        Value::Object(map)
    }
}

/// `neteaseSourceMatchArtists(song)`。
pub fn source_match_artists(song: &Value) -> Vec<SourceArtist> {
    let list = field(song, "ar")
        .filter(|item| js_truthy(item))
        .or_else(|| field(song, "artists").filter(|item| js_truthy(item)));
    let items = list
        .and_then(|item| item.as_array())
        .cloned()
        .unwrap_or_default();
    items
        .iter()
        .map(|artist| SourceArtist {
            id: field(artist, "id")
                .filter(|item| js_truthy(item))
                .map(js_string)
                .unwrap_or_default(),
            name: source_match_text(field(artist, "name").unwrap_or(&Value::Null)),
        })
        .filter(|artist| !artist.id.is_empty() || !artist.name.is_empty())
        .collect()
}

/// `\b` 在 JS 里是 ASCII 词边界。`regex` crate 没有等价的断言（`(?-u:\b)` 实测恒假），
/// 只能显式展开：`(?:^|[^0-9A-Za-z_])(?:token)(?:[^0-9A-Za-z_]|$)`。
fn word(token: &str) -> String {
    format!(r"(?:^|[^0-9A-Za-z_])(?:{token})(?:[^0-9A-Za-z_]|$)")
}

fn version_rules() -> &'static [(&'static str, Regex)] {
    static RULES: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    RULES.get_or_init(|| {
        let raw: [(&'static str, String); 14] = [
            ("live", format!("{}|现场|演唱会", word("live"))),
            ("cover", format!("{}|翻唱", word("cover"))),
            (
                "remix",
                format!(
                    "{}|{}|mix版",
                    word("remix"),
                    word(r"(?:pop |radio |club |digital dog )?mix")
                ),
            ),
            ("remaster", format!("{}|重制", word(r"remaster(?:ed)?"))),
            (
                "rerecord",
                format!(r"{}|重录", word(r"re[ -]?record(?:ed|ing)?")),
            ),
            (
                "named-version",
                format!(
                    r"taylor['’]?s version|{}|{}|版本",
                    word("version"),
                    word(r"ver\.?")
                ),
            ),
            (
                "edit",
                format!("{}|{}|剪辑版", word("radio edit"), word("edit")),
            ),
            (
                "alternate-cut",
                format!(
                    "{}|{}|{}|{}",
                    word("stripped"),
                    word("mono"),
                    word("stereo"),
                    word("commentary")
                ),
            ),
            (
                "instrumental",
                format!("{}|伴奏|{}", word("instrumental"), word("karaoke")),
            ),
            ("acoustic", format!("{}|不插电", word("acoustic"))),
            (
                "speed",
                format!(
                    "{}|{}|{}|加速|慢速|变速",
                    word("nightcore"),
                    word("sped up"),
                    word(r"slowed(?: and reverb)?")
                ),
            ),
            ("dj", format!("{}|dj版", word("dj"))),
            ("demo", format!("{}|试听版", word("demo"))),
            // 占位，数组长度 14 但实际只有 13 条规则；留一条永远不命中的给未来扩展。
            ("__unused", String::from(r"(?!)")),
        ];
        raw.iter()
            .filter(|(name, _)| *name != "__unused")
            .map(|(name, pattern)| {
                (
                    *name,
                    Regex::new(pattern)
                        .unwrap_or_else(|error| panic!("版本规则 {name} 正则不合法：{error}")),
                )
            })
            .collect()
    })
}

/// `neteaseSourceMatchVersionTokens(song)`：按**规则表顺序**返回命中的标记。
pub fn source_match_version_tokens(song: &Value) -> Vec<&'static str> {
    let aliases = field(song, "alia")
        .filter(|item| js_truthy(item))
        .or_else(|| field(song, "alias").filter(|item| js_truthy(item)));
    let alias_text = match aliases {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    js_string(item)
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
        Some(item) => js_string(item),
        None => String::new(),
    };
    let name = field(song, "name").map(js_string).unwrap_or_default();
    let text = format!("{name} {alias_text}").to_lowercase();
    version_rules()
        .iter()
        .filter(|(_, pattern)| pattern.is_match(&text))
        .map(|(name, _)| *name)
        .collect()
}

// ------------------------------------------------ 媒体档位与指纹

/// 一条音质档位的可比指纹。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaProfile {
    pub br: f64,
    pub size: f64,
    pub duration: f64,
    pub sr: f64,
}

const MEDIA_KEYS: [&str; 10] = [
    "h", "m", "l", "sq", "hr", "hMusic", "mMusic", "lMusic", "sqMusic", "hrMusic",
];

/// `neteaseSourceMatchMediaProfiles(song)`。
pub fn source_match_media_profiles(song: &Value) -> Vec<MediaProfile> {
    let mut out = Vec::new();
    for key in MEDIA_KEYS {
        let Some(item) = field(song, key).filter(|value| js_truthy(value)) else {
            continue;
        };
        let profile = MediaProfile {
            br: number_chain(item, &["br", "bitrate"]),
            size: number_chain(item, &["size"]),
            duration: number_chain(item, &["playTime", "playtime", "duration"]),
            sr: number_chain(item, &["sr", "sampleRate"]),
        };
        if profile.br != 0.0 || profile.size != 0.0 {
            out.push(profile);
        }
    }
    out
}

/// `neteaseSourceMatchFingerprintCount(source, candidate)`。
pub fn source_match_fingerprint_count(source: &Value, candidate: &Value) -> usize {
    let source_profiles = source_match_media_profiles(source);
    let candidate_profiles = source_match_media_profiles(candidate);
    let mut matches = 0;
    for left in &source_profiles {
        let hit = candidate_profiles.iter().any(|right| {
            left.br != 0.0
                && left.br == right.br
                && left.size != 0.0
                && left.size == right.size
                && (left.duration == 0.0
                    || right.duration == 0.0
                    || (left.duration - right.duration).abs() <= 10.0)
                && (left.sr == 0.0 || right.sr == 0.0 || left.sr == right.sr)
        });
        if hit {
            matches += 1;
        }
    }
    matches
}

/// `Array.prototype.sort()` 的比较规则：按 UTF-16 码元逐位比较。
fn js_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn sorted_unique(values: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out: Vec<String> = values
        .filter(|value| !value.is_empty() && seen.insert(value.clone()))
        .collect();
    out.sort_by(|left, right| js_cmp(left, right));
    out
}

/// `neteaseSourceMatchArtistSetEqual(sourceArtists, candidateArtists)`。
///
/// 两边都有 id 就比 id 集合，否则退到名字集合。
pub fn source_match_artist_set_equal(source: &[SourceArtist], candidate: &[SourceArtist]) -> bool {
    let source_ids = sorted_unique(source.iter().map(|artist| artist.id.clone()));
    let candidate_ids = sorted_unique(candidate.iter().map(|artist| artist.id.clone()));
    if !source_ids.is_empty() && !candidate_ids.is_empty() {
        return source_ids == candidate_ids;
    }
    let source_names = sorted_unique(source.iter().map(|artist| artist.name.clone()));
    let candidate_names = sorted_unique(candidate.iter().map(|artist| artist.name.clone()));
    !source_names.is_empty() && source_names == candidate_names
}

/// `neteaseSourceMatchCandidateScore(source, candidate)`：`-1` 表示「不是同一录音版本」。
pub fn source_match_candidate_score(source: &Value, candidate: &Value) -> f64 {
    if !js_truthy(source) || !js_truthy(candidate) {
        return -1.0;
    }
    let source_id = trimmed(field(source, "id"));
    let candidate_id = trimmed(field(candidate, "id"));
    if source_id == candidate_id {
        return -1.0;
    }
    if source_match_text(field(source, "name").unwrap_or(&Value::Null))
        != source_match_text(field(candidate, "name").unwrap_or(&Value::Null))
    {
        return -1.0;
    }
    let source_versions = source_match_version_tokens(source).join("|");
    let candidate_versions = source_match_version_tokens(candidate).join("|");
    if source_versions != candidate_versions {
        return -1.0;
    }

    let source_artists = source_match_artists(source);
    let candidate_artists = source_match_artists(candidate);
    let source_artist_ids: Vec<&str> = source_artists
        .iter()
        .map(|artist| artist.id.as_str())
        .filter(|id| !id.is_empty())
        .collect();
    let candidate_artist_ids: Vec<&str> = candidate_artists
        .iter()
        .map(|artist| artist.id.as_str())
        .filter(|id| !id.is_empty())
        .collect();
    let artist_id_match = !source_artist_ids.is_empty()
        && !candidate_artist_ids.is_empty()
        && source_artist_ids
            .iter()
            .any(|id| candidate_artist_ids.contains(id));
    let artist_name_match = source_artists.iter().any(|left| {
        candidate_artists
            .iter()
            .any(|right| !left.name.is_empty() && !right.name.is_empty() && left.name == right.name)
    });
    let artist_set_match = source_match_artist_set_equal(&source_artists, &candidate_artists);
    if !artist_id_match && !artist_name_match {
        return -1.0;
    }

    let source_duration = source_match_duration_ms(&chain_or_zero(source, &["dt", "duration"]));
    let candidate_duration =
        source_match_duration_ms(&chain_or_zero(candidate, &["dt", "duration"]));
    let duration_diff = if source_duration != 0.0 && candidate_duration != 0.0 {
        (source_duration - candidate_duration).abs()
    } else {
        0.0
    };
    let duration_limit = if source_duration != 0.0 {
        1800.0f64.max(source_duration * 0.012)
    } else {
        0.0
    };
    if duration_limit != 0.0 && duration_diff > duration_limit {
        return -1.0;
    }

    let fingerprint_matches = source_match_fingerprint_count(source, candidate);
    let official = field(candidate, "__officialSourceMatch")
        .map(js_truthy)
        .unwrap_or(false);
    if fingerprint_matches == 0
        && (!artist_set_match
            || source_duration == 0.0
            || candidate_duration == 0.0
            || duration_diff > if official { 1800.0 } else { 600.0 })
    {
        return -1.0;
    }

    let privilege = field(candidate, "__privilege")
        .filter(|item| js_truthy(item))
        .or_else(|| field(candidate, "privilege").filter(|item| js_truthy(item)));

    let mut score = fingerprint_matches as f64 * 120.0;
    if artist_id_match {
        score += 70.0;
    } else if artist_name_match {
        score += 42.0;
    }
    if artist_set_match {
        score += 18.0;
    }
    if official {
        score += 240.0;
    }
    if source_duration != 0.0 && candidate_duration != 0.0 {
        score += (45.0 - duration_diff / 100.0).max(0.0);
    }
    let privilege_level = privilege
        .map(|item| trimmed(field(item, "plLevel")).to_lowercase())
        .unwrap_or_default();
    if privilege.map(|item| number_chain(item, &["pl"])) > Some(0.0) && privilege_level != "none" {
        score += 22.0;
    }
    let popularity = match chain_or_zero(candidate, &["pop", "popularity", "score"]) {
        Value::Null => 0.0,
        other => {
            let parsed = js_number(&other);
            if parsed.is_finite() {
                parsed
            } else {
                0.0
            }
        }
    } / 5.0;
    score += popularity.min(20.0);
    score
}

/// `neteaseSourceMatchCacheKey(id, hints)`。
pub fn source_match_cache_key(id: &Value, hints: &Value) -> String {
    let hints = if js_truthy(hints) {
        hints
    } else {
        &Value::Null
    };
    let id_text = if js_truthy(id) {
        js_string(id)
    } else {
        String::new()
    };
    let name = source_match_text(
        field(hints, "name")
            .filter(|item| js_truthy(item))
            .or_else(|| field(hints, "title").filter(|item| js_truthy(item)))
            .unwrap_or(&Value::Null),
    );
    let artist = source_match_text(field(hints, "artist").unwrap_or(&Value::Null));
    let seconds = js_round(
        source_match_duration_ms(field(hints, "duration").unwrap_or(&Value::Null)) / 1000.0,
    );
    format!("{id_text}|{name}|{artist}|{}", js_string(&num(seconds)))
}

/// `neteaseSourceMatchHintArtists(hints)`：`artistNames` 用 `\u001f` 分隔。
pub fn source_match_hint_artists(hints: &Value) -> Vec<SourceArtist> {
    let hints = if js_truthy(hints) {
        hints
    } else {
        &Value::Null
    };
    let ids: Vec<String> = js_string(
        &field(hints, "artistIds")
            .filter(|item| js_truthy(item))
            .or_else(|| field(hints, "artistId").filter(|item| js_truthy(item)))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    )
    .split(',')
    .map(|part| js_trim(part).to_string())
    .filter(|part| !part.is_empty())
    .collect();

    let mut names: Vec<String> = js_string(
        &field(hints, "artistNames")
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    )
    .split('\u{1f}')
    .map(|part| js_trim(part).to_string())
    .filter(|part| !part.is_empty())
    .collect();
    let hint_artist = || trimmed(field(hints, "artist"));
    if names.is_empty() {
        let solo = hint_artist();
        if !solo.is_empty() {
            names = vec![solo];
        }
    }

    let count = ids.len().max(names.len());
    let mut out = Vec::new();
    for index in 0..count {
        let id = ids.get(index).cloned().unwrap_or_default();
        let name = names.get(index).cloned().unwrap_or_else(|| {
            if count == 1 {
                hint_artist()
            } else {
                String::new()
            }
        });
        if !id.is_empty() || !name.is_empty() {
            out.push(SourceArtist { id, name });
        }
    }
    out
}

/// `mergeNeteaseSourceMatchSong(detailSong, searchSong, hints)`：detail 覆盖 search。
pub fn merge_source_match_song(detail: &Value, search: &Value, hints: &Value) -> Value {
    let detail = if js_truthy(detail) {
        detail
    } else {
        &Value::Null
    };
    let search = if js_truthy(search) {
        search
    } else {
        &Value::Null
    };
    let hints = if js_truthy(hints) {
        hints
    } else {
        &Value::Null
    };

    let mut merged = Map::new();
    js_assign_into(&mut merged, search);
    js_assign_into(&mut merged, detail);

    let usable_artists = |song: &Value| -> Vec<Value> {
        let raw = field(song, "ar")
            .filter(|item| js_truthy(item))
            .or_else(|| field(song, "artists").filter(|item| js_truthy(item)));
        raw.and_then(|item| item.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter(|artist| {
                        js_truthy(artist)
                            && (field(artist, "id").map(js_truthy).unwrap_or(false)
                                || !trimmed(field(artist, "name")).is_empty())
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };

    let detail_artists = usable_artists(detail);
    let search_artists = usable_artists(search);
    let hint_artists = source_match_hint_artists(hints);
    let artists = if !detail_artists.is_empty() {
        detail_artists
    } else if !search_artists.is_empty() {
        search_artists
    } else {
        hint_artists.iter().map(SourceArtist::to_value).collect()
    };

    let mut album = Map::new();
    if let Some(item) = field(search, "al")
        .filter(|value| js_truthy(value))
        .or_else(|| field(search, "album").filter(|value| js_truthy(value)))
    {
        js_assign_into(&mut album, item);
    }
    if let Some(item) = field(detail, "al")
        .filter(|value| js_truthy(value))
        .or_else(|| field(detail, "album").filter(|value| js_truthy(value)))
    {
        js_assign_into(&mut album, item);
    }
    let detail_album = field(detail, "al")
        .filter(|value| js_truthy(value))
        .or_else(|| field(detail, "album").filter(|value| js_truthy(value)))
        .unwrap_or(&Value::Null);
    let search_album = field(search, "al")
        .filter(|value| js_truthy(value))
        .or_else(|| field(search, "album").filter(|value| js_truthy(value)))
        .unwrap_or(&Value::Null);
    let album_name = {
        let from_detail = trimmed(field(detail_album, "name"));
        if !from_detail.is_empty() {
            Value::String(from_detail)
        } else {
            let from_search = trimmed(field(search_album, "name"));
            if !from_search.is_empty() {
                Value::String(from_search)
            } else {
                // `hints && hints.album || ''` —— 原值，不做字符串化。
                or_empty(field(hints, "album"))
            }
        }
    };
    album.insert("name".to_string(), album_name);

    let id = field(detail, "id")
        .filter(|value| js_truthy(value))
        .or_else(|| field(search, "id").filter(|value| js_truthy(value)))
        .or_else(|| field(hints, "id").filter(|value| js_truthy(value)))
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()));
    let name = {
        let from_detail = trimmed(field(detail, "name"));
        if !from_detail.is_empty() {
            Value::String(from_detail)
        } else {
            let from_search = trimmed(field(search, "name"));
            if !from_search.is_empty() {
                Value::String(from_search)
            } else {
                field(hints, "name")
                    .filter(|value| js_truthy(value))
                    .or_else(|| field(hints, "title").filter(|value| js_truthy(value)))
                    .cloned()
                    .unwrap_or_else(|| Value::String(String::new()))
            }
        }
    };
    let duration = field(detail, "dt")
        .filter(|value| js_truthy(value))
        .or_else(|| field(detail, "duration").filter(|value| js_truthy(value)))
        .or_else(|| field(search, "dt").filter(|value| js_truthy(value)))
        .or_else(|| field(search, "duration").filter(|value| js_truthy(value)))
        .cloned()
        .unwrap_or_else(|| {
            num(source_match_duration_ms(
                field(hints, "duration").unwrap_or(&Value::Null),
            ))
        });

    merged.insert("id".to_string(), id);
    merged.insert("name".to_string(), name);
    merged.insert("ar".to_string(), Value::Array(artists.clone()));
    merged.insert("artists".to_string(), Value::Array(artists));
    merged.insert("al".to_string(), Value::Object(album.clone()));
    merged.insert("album".to_string(), Value::Object(album));
    merged.insert("dt".to_string(), duration);

    for key in MEDIA_KEYS {
        let missing = merged
            .get(key)
            .map(|value| !js_truthy(value))
            .unwrap_or(true);
        if missing {
            if let Some(item) = field(search, key).filter(|value| js_truthy(value)) {
                merged.insert(key.to_string(), item.clone());
            }
        }
    }
    Value::Object(merged)
}

// ------------------------------------------------ 去重合并

/// `uniqueSongsByKey(songs)`：`id` 为假值时用 `name|artist` 当键。
pub fn unique_songs_by_key(songs: &Value) -> Vec<Value> {
    let list = songs.as_array().cloned().unwrap_or_default();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for song in list {
        let key = if js_truthy(&song) {
            match field(&song, "id").filter(|item| js_truthy(item)) {
                Some(id) => js_trim(&js_string(id)).to_string(),
                None => {
                    let name = field(&song, "name")
                        .map(js_string)
                        .unwrap_or_else(|| "undefined".to_string());
                    let artist = field(&song, "artist")
                        .map(js_string)
                        .unwrap_or_else(|| "undefined".to_string());
                    js_trim(&format!("{name}|{artist}")).to_string()
                }
            }
        } else {
            String::new()
        };
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        out.push(song);
    }
    out
}

/// `mergeUniqueNeteasePlaylists(target, incoming, seen)`：就地追加，返回新增条数。
pub fn merge_unique_playlists(
    target: &mut Vec<Value>,
    incoming: &Value,
    seen: &mut HashSet<String>,
) -> usize {
    let list = incoming.as_array().cloned().unwrap_or_default();
    let mut added = 0;
    for playlist in list {
        let id = js_trim(&js_string(
            &field(&playlist, "id")
                .filter(|item| js_truthy(item))
                .cloned()
                .unwrap_or_else(|| Value::String(String::new())),
        ))
        .to_string();
        if id.is_empty() || !seen.insert(id) {
            continue;
        }
        target.push(playlist);
        added += 1;
    }
    added
}

/// `neteaseRawTrackKey(track, fallback)`。
pub fn raw_track_key(track: &Value, fallback: &str) -> String {
    let source = if js_truthy(track) {
        track
    } else {
        &Value::Null
    };
    let privilege = field(source, "privilege").filter(|item| js_truthy(item));
    let album = field(source, "al")
        .filter(|item| js_truthy(item))
        .or_else(|| field(source, "album").filter(|item| js_truthy(item)));

    for key in ["id", "songId", "resourceId"] {
        if let Some(value) = field(source, key).filter(|item| js_truthy(item)) {
            return js_string(value);
        }
    }
    if let Some(value) = privilege
        .and_then(|item| field(item, "id"))
        .filter(|item| js_truthy(item))
    {
        return js_string(value);
    }
    let name = field(source, "name")
        .filter(|item| js_truthy(item))
        .map(js_string)
        .unwrap_or_default();
    let album_key = album
        .and_then(|item| {
            field(item, "id")
                .filter(|value| js_truthy(value))
                .or_else(|| field(item, "name").filter(|value| js_truthy(value)))
        })
        .map(js_string)
        .unwrap_or_default();
    format!("{name}|{album_key}|{fallback}")
}

/// `mergeUniqueNeteaseTracks(target, incoming, seen)`：返回新增条数。
pub fn merge_unique_tracks(
    target: &mut Vec<Value>,
    incoming: &Value,
    seen: &mut HashSet<String>,
) -> usize {
    let list = incoming.as_array().cloned().unwrap_or_default();
    let mut added = 0;
    for (index, track) in list.into_iter().enumerate() {
        let key = raw_track_key(&track, &format!("{}:{index}", target.len()));
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        target.push(track);
        added += 1;
    }
    added
}

// ------------------------------------------------ 歌词组装

/// `lyricNodeText(body, key)`：只有 `typeof node.lyric === 'string'` 才算文本。
pub fn lyric_node_text(body: &Value, key: &str) -> String {
    match field(body, key).and_then(|node| field(node, "lyric")) {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn map_node_text(map: &Map<String, Value>, key: &str) -> String {
    match map
        .get(key)
        .and_then(|node| node.as_object())
        .and_then(|node| node.get("lyric"))
    {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

/// `lyricBodyHasPrimary(body)`。
pub fn lyric_body_has_primary(body: &Value) -> bool {
    !lyric_node_text(body, "lrc").is_empty() || !lyric_node_text(body, "yrc").is_empty()
}

/// `lyricBodyHasTranslation(body)`。
pub fn lyric_body_has_translation(body: &Value) -> bool {
    !lyric_node_text(body, "tlyric").is_empty() || !lyric_node_text(body, "ytlrc").is_empty()
}

/// `writeLyricResponseCache` 的落盘条件：空结果不缓存（多半是上游一时抽风）。
pub fn should_cache_lyric_body(body: &Value) -> bool {
    js_truthy(body) && (lyric_body_has_primary(body) || lyric_body_has_translation(body))
}

/// `mergeLyricBodies(primary, fallback)`：primary 优先，逐键用 fallback 的整个节点补空。
pub fn merge_lyric_bodies(primary: &Value, fallback: &Value) -> Value {
    const KEYS: [&str; 7] = [
        "lrc", "tlyric", "yrc", "ytlrc", "romalrc", "yromalrc", "klyric",
    ];
    let mut merged = Map::new();
    if js_truthy(fallback) {
        js_assign_into(&mut merged, fallback);
    }
    if js_truthy(primary) {
        js_assign_into(&mut merged, primary);
    }
    for key in KEYS {
        if !map_node_text(&merged, key).is_empty() {
            continue;
        }
        if let Some(node) = fallback
            .as_object()
            .and_then(|map| map.get(key))
            .filter(|value| js_truthy(value))
        {
            merged.insert(key.to_string(), node.clone());
        }
    }
    Value::Object(merged)
}

/// `lyricPayloadFromBody(body, source)`：字段值保留原类型（源码不过 `String()`）。
pub fn lyric_payload_from_body(body: &Value, source: &str) -> Value {
    fn raw_lyric(body: &Value, key: &str) -> Value {
        field(body, key)
            .and_then(|node| field(node, "lyric"))
            .filter(|value| js_truthy(value))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new()))
    }
    let mut out = Map::new();
    for (target, key) in [
        ("lyric", "lrc"),
        ("tlyric", "tlyric"),
        ("yrc", "yrc"),
        ("ytlrc", "ytlrc"),
        ("romalrc", "romalrc"),
        ("yromalrc", "yromalrc"),
    ] {
        out.insert(target.to_string(), raw_lyric(body, key));
    }
    out.insert("source".to_string(), Value::from(source));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bracket_segments_are_removed_lazily() {
        // 懒惰匹配：第一个闭括号就收，所以 `A(1)B(2)C` 两段都删。
        assert_eq!(source_match_text(&json!("A(1)B(2)C")), "abc");
        // 未闭合括号不删（`.*?[...]` 匹配不到）。
        assert_eq!(source_match_text(&json!("abc(def")), "abc(def");
    }

    #[test]
    fn js_whitespace_set_differs_from_rust() {
        // U+FEFF 是 JS 空白，U+0085 不是 —— 正好和 Rust 的 `char::is_whitespace` 相反。
        assert_eq!(source_match_text(&json!("a\u{feff}b")), "ab");
        assert_eq!(source_match_text(&json!("a\u{85}b")), "a\u{85}b");
    }

    #[test]
    fn version_tokens_use_ascii_word_boundaries() {
        assert_eq!(
            source_match_version_tokens(&json!({ "name": "live现场" })),
            vec!["live"]
        );
        // `alive` / `livehouse` 里的 live 不是独立单词。
        assert!(source_match_version_tokens(&json!({ "name": "alive" })).is_empty());
        assert!(source_match_version_tokens(&json!({ "name": "livehouse" })).is_empty());
        // `\bver\.?\b` 的退化分支：带点结尾也命中。
        assert_eq!(
            source_match_version_tokens(&json!({ "name": "Song ver." })),
            vec!["named-version"]
        );
    }

    #[test]
    fn version_tokens_keep_rule_table_order() {
        let tokens = source_match_version_tokens(&json!({ "name": "Live / Remastered" }));
        assert_eq!(tokens, vec!["live", "remaster"]);
    }

    #[test]
    fn duration_treats_small_values_as_seconds() {
        assert_eq!(source_match_duration_ms(&json!(299)), 299_000.0);
        assert_eq!(source_match_duration_ms(&json!(299_000)), 299_000.0);
        // 正好 10000 不乘。
        assert_eq!(source_match_duration_ms(&json!(10_000)), 10_000.0);
        assert_eq!(source_match_duration_ms(&json!(-5)), 0.0);
        assert_eq!(source_match_duration_ms(&json!("abc")), 0.0);
    }

    #[test]
    fn artist_set_prefers_ids_then_names() {
        let a = vec![
            SourceArtist {
                id: "1".into(),
                name: "a".into(),
            },
            SourceArtist {
                id: "2".into(),
                name: "b".into(),
            },
        ];
        let b = vec![
            SourceArtist {
                id: "2".into(),
                name: "b".into(),
            },
            SourceArtist {
                id: "1".into(),
                name: "a".into(),
            },
        ];
        assert!(source_match_artist_set_equal(&a, &b));
        // id 不同但名字相同 → 退到名字比较（两边都没有可用 id）。
        let no_id_a = vec![SourceArtist {
            id: String::new(),
            name: "a".into(),
        }];
        let no_id_b = vec![SourceArtist {
            id: String::new(),
            name: "a".into(),
        }];
        assert!(source_match_artist_set_equal(&no_id_a, &no_id_b));
        assert!(!source_match_artist_set_equal(&a, &no_id_a));
    }

    #[test]
    fn score_rejects_same_song_and_version_drift() {
        assert_eq!(
            source_match_candidate_score(
                &json!({ "id": 1, "name": "A" }),
                &json!({ "id": 1, "name": "A" })
            ),
            -1.0
        );
        assert_eq!(
            source_match_candidate_score(
                &json!({ "id": 1, "name": "A (Live)" }),
                &json!({ "id": 2, "name": "A" })
            ),
            -1.0
        );
    }

    #[test]
    fn score_requires_an_artist_hit() {
        assert_eq!(
            source_match_candidate_score(
                &json!({ "id": 1, "name": "A", "ar": [{ "id": 1, "name": "x" }], "dt": 200000 }),
                &json!({ "id": 2, "name": "A", "ar": [{ "id": 2, "name": "y" }], "dt": 200000 })
            ),
            -1.0
        );
    }

    #[test]
    fn official_recommendation_widens_the_duration_gate() {
        // 差 1500ms：普通候选要 ≤600，官方推荐放宽到 ≤1800。
        let base = json!({ "id": 1, "name": "A", "ar": [{ "id": 7, "name": "x" }], "dt": 200000 });
        let plain = json!({ "id": 2, "name": "A", "ar": [{ "id": 7, "name": "x" }], "dt": 201500 });
        let official = json!({ "id": 3, "name": "A", "ar": [{ "id": 7, "name": "x" }], "dt": 201500, "__officialSourceMatch": true });
        assert_eq!(source_match_candidate_score(&base, &plain), -1.0);
        assert!(source_match_candidate_score(&base, &official) > 0.0);
    }

    #[test]
    fn map_song_record_drops_absent_keys() {
        let mapped = map_song_record(&json!({ "name": "NoId" }));
        assert!(mapped.get("id").is_none());
        assert!(mapped.get("fee").is_none());
        // 空艺人不写 artistId。
        assert!(mapped.get("artistId").is_none());
        assert_eq!(mapped["album"], "");
    }

    #[test]
    fn daily_songs_drop_zero_ids() {
        // `song.id && song.name` 会滤掉 id 为 0 的歌 —— 真值判断的副作用。
        let songs = map_daily_recommendation_songs(&json!([
            { "id": 0, "name": "zero" },
            { "id": 1, "name": "one" },
        ]));
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0]["id"], 1);
    }

    #[test]
    fn restriction_distinguishes_missing_fee_from_null_fee() {
        let missing = classify_netease_restriction(&json!({}), &json!({ "loggedIn": true }));
        assert_eq!(missing["fee"], Value::Null); // undefined → NaN → null
        let null_fee =
            classify_netease_restriction(&json!({ "fee": null }), &json!({ "loggedIn": true }));
        assert_eq!(null_fee["fee"], 0);
    }

    #[test]
    fn lyric_merge_fills_from_fallback_node_by_node() {
        let merged = merge_lyric_bodies(
            &json!({ "lrc": { "lyric": "L" } }),
            &json!({ "lrc": { "lyric": "OLD" }, "tlyric": { "lyric": "T" } }),
        );
        assert_eq!(merged["lrc"]["lyric"], "L");
        assert_eq!(merged["tlyric"]["lyric"], "T");
    }

    #[test]
    fn empty_lyric_bodies_are_not_cached() {
        assert!(!should_cache_lyric_body(&json!({})));
        assert!(!should_cache_lyric_body(&json!({ "lrc": { "lyric": "" } })));
        assert!(should_cache_lyric_body(&json!({ "lrc": { "lyric": "x" } })));
    }

    #[test]
    fn raw_track_key_falls_back_through_ids() {
        assert_eq!(
            raw_track_key(&json!({ "privilege": { "id": 5 } }), "fb"),
            "5"
        );
        assert_eq!(raw_track_key(&json!({}), "fb"), "||fb");
    }
}
