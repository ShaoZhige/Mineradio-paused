//! `server/kugou-api.js` 的**响应映射与请求参数构造**层。
//!
//! 这是 `kugou-api` 第三刀。前两刀分别是「谁在请求」（[`crate::kugou_credentials`]）
//! 与「这个人有什么权益」（[`crate::kugou_membership`]）；这一刀搬的是**纯形状转换**：
//! 上游 JSON 怎么变成应用内的 song / playlist / profile，以及请求参数怎么拼。
//!
//! 真正的网络调用（`kugouSearch` / `handleKugou*` / `*GatewayRequest`）留在宿主 ——
//! 那几层是 `await` + TTL 缓存的编排，没有不值得为它引一层 HTTP trait 的部分。
//!
//! # 只有读源码才看得见的边角
//!
//! 1. **`artistId: artists[0] && artists[0].id` 会被整个丢掉**：`artists` 为空时
//!    表达式是 `undefined`，`JSON.stringify` 不写这个键。同理 `mapKugouArtists`
//!    生成的 `{ id: s.id || s.SingerId }` 在两者都不存在时也缺 `id` 键。
//! 2. **`kugouRank` 的 `null` 是显式写出来的**：三级判断落空时返回 `null`（不是
//!    `undefined`），所以这个键**在**结果里、值是 `null`。
//! 3. **`albumAudioId` 可能是数字**：`EMixSongID || AlbumAudioID || album_audio_id`
//!    不转字符串。搜索接口直接读到数字型 `album_audio_id` 就原样带出去（`123` 而不是
//!    `"123"`）；歌单曲目那条路径因为先 `String(mixsongid)` 过一遍，反而是字符串。
//! 4. **`mapKugouPlaylistTrack` 的 `fileId` 是后加的键**：它不在 `mapKugouSearchItem`
//!    的字面量里，所以排在整个对象的**最后**；另外三个补丁赋值改的是已有键，位置不变。
//! 5. **`decodeKugouLyricContent` 有"看起来不像歌词就退回原文"的守卫**：解出来的文本
//!    必须含 `[` 或汉字才算解码成功，否则返回**原串**。所以 `Buffer.from(x,'base64')`
//!    解出一段合法但无意义的 ASCII 时，输出仍是那段 base64。
//! 6. **`buildKugouGatewayParams` 的 `userid` 是字符串**：`auth.userid || 0`，非空时
//!    原样带字符串，空时才变数字 `0`。H5 那支不同 —— 它是 `Number(auth.userid)`。
//! 7. **`pickKugouFavoritePlaylist` 的四级优先序**：`type === 0` 那级只看
//!    `isKugouPrimaryFavoritePlaylistName`（"liked music"/"my favorite"），
//!    不看宽松的 `isKugouFavoritePlaylistName`。
//! 8. **`extractKugouGatewayPlaylistLists` 的 `data.info` 优先**：`info` 是数组就
//!    直接返回（**空数组也返回**），不落到后面的 concat。

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::js::{js_number, js_round, js_string, js_trim, js_truthy, num};
use crate::kugou_credentials::{
    cover_url, create_mid, parse_list_id, resolve_album_audio_id, strip_file_name, strip_html,
    KugouAuth,
};
use crate::kugou_membership::{number_field_state, vip_cache_key, WEB_ROLE_KEYS};

/// `KUGOU_H5_SRC_APPID`。
pub const H5_SRC_APPID: &str = "2919";
/// `KUGOU_H5_CLIENTVER`（**字符串**，不是数字）。
pub const H5_CLIENTVER: &str = "20000";
/// `KUGOU_APPID`。
pub const APPID: f64 = 1005.0;
/// `KUGOU_WEB_APPID`。
pub const WEB_APPID: f64 = 1014.0;
/// `KUGOU_CLIENTVER`。
pub const CLIENTVER: f64 = 20489.0;

/// `KUGOU_QUALITY_CHAIN`：从高到低的音质降级链。`field` 是取 hash 的键名。
pub const QUALITY_CHAIN: &[(&str, &str, &str)] = &[
    ("jymaster", "Hi-Res", "ResFileHash"),
    ("hires", "Hi-Res", "ResFileHash"),
    ("lossless", "无损", "SQFileHash"),
    ("exhigh", "极高", "HQFileHash"),
    ("standard", "标准", "FileHash"),
];

// ---------------------------------------------------------------- 小工具

fn as_object(value: &Value) -> Option<&Map<String, Value>> {
    match value {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// JS 的 `a || b || c`：返回第一个真值，全假时返回 `None`。
fn first_truthy<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|value| js_truthy(value))
}

/// JS 的 `a || b || c`，全假时给空串（对应源码里到处出现的 `|| ''`）。
fn first_truthy_string(values: &[Option<&Value>]) -> String {
    match first_truthy(values) {
        Some(value) => js_string(value),
        None => String::new(),
    }
}

/// JS 的 `x != null`：只排除 `null`（serde 里没有 `undefined`，缺键同样是 `None`）。
fn defined(value: Option<&Value>) -> Option<&Value> {
    value.filter(|item| !item.is_null())
}

fn string_field(src: &Map<String, Value>, key: &str) -> String {
    match src.get(key) {
        Some(value) => js_string(value),
        None => String::new(),
    }
}

fn truthy_string_field(src: &Map<String, Value>, key: &str) -> String {
    match src.get(key) {
        Some(value) if js_truthy(value) => js_string(value),
        _ => String::new(),
    }
}

// ---------------------------------------------------------------- 请求参数

/// `buildKugouH5Params`：H5 通道（`wwwapi.kugou.com` / `gateway` 的 web 契约）。
///
/// `uuid` 与 `clienttime` 都是毫秒时间戳；`userid` 走 `Number()`，空才 `0`。
/// `extra` 按 `Object.assign` 语义覆盖 —— 已有键**位置不变**，新键追加。
pub fn build_h5_params(auth: Option<&KugouAuth>, extra: &Value, now_ms: f64, random: f64) -> Value {
    let mut out = Map::new();
    out.insert("srcappid".into(), Value::String(H5_SRC_APPID.into()));
    out.insert("clientver".into(), Value::String(H5_CLIENTVER.into()));
    out.insert("clienttime".into(), num(now_ms));
    let mid = auth.map(|item| item.mid.as_str()).unwrap_or("");
    out.insert(
        "mid".into(),
        Value::String(if mid.is_empty() {
            create_mid(&Value::String("gateway".into()), now_ms, random)
        } else {
            mid.to_string()
        }),
    );
    out.insert("uuid".into(), num(now_ms));
    let dfid = auth.map(|item| item.dfid.as_str()).unwrap_or("");
    out.insert(
        "dfid".into(),
        Value::String(if dfid.is_empty() {
            "-".to_string()
        } else {
            dfid.to_string()
        }),
    );
    out.insert("appid".into(), num(WEB_APPID));
    out.insert(
        "token".into(),
        Value::String(auth.map(|item| item.token.clone()).unwrap_or_default()),
    );
    // `auth.userid ? Number(auth.userid) : 0` —— 注意是 `Number()`，可能是 `NaN`（→ `null`）。
    let userid = auth.map(|item| item.userid.as_str()).unwrap_or("");
    out.insert(
        "userid".into(),
        if userid.is_empty() {
            num(0.0)
        } else {
            num(js_number(&Value::String(userid.to_string())))
        },
    );
    assign_into(&mut out, extra);
    Value::Object(out)
}

/// `buildKugouGatewayParams`：安卓网关契约（`gateway.kugou.com`）。
///
/// `clienttime` 是**秒**；`userid` 非空时保留字符串（`auth.userid || 0`），
/// 与 H5 那支的 `Number()` 不是一回事。
pub fn build_gateway_params(
    auth: Option<&KugouAuth>,
    extra: &Value,
    now_ms: f64,
    random: f64,
) -> Value {
    let clienttime = (now_ms / 1000.0).floor();
    let mut out = Map::new();
    let dfid = auth.map(|item| item.dfid.as_str()).unwrap_or("");
    out.insert(
        "dfid".into(),
        Value::String(if dfid.is_empty() {
            "-".to_string()
        } else {
            dfid.to_string()
        }),
    );
    let mid = auth.map(|item| item.mid.as_str()).unwrap_or("");
    out.insert(
        "mid".into(),
        Value::String(if mid.is_empty() {
            create_mid(&Value::String("gateway".into()), now_ms, random)
        } else {
            mid.to_string()
        }),
    );
    out.insert("uuid".into(), Value::String("-".into()));
    out.insert("appid".into(), num(APPID));
    out.insert("clientver".into(), num(CLIENTVER));
    out.insert("clienttime".into(), num(clienttime));
    out.insert(
        "token".into(),
        Value::String(auth.map(|item| item.token.clone()).unwrap_or_default()),
    );
    let userid = auth.map(|item| item.userid.as_str()).unwrap_or("");
    out.insert(
        "userid".into(),
        if userid.is_empty() {
            num(0.0)
        } else {
            Value::String(userid.to_string())
        },
    );
    assign_into(&mut out, extra);
    Value::Object(out)
}

/// `Object.assign(target, extra)` 的映射层语义：键序按 `extra` 的插入序。
///
/// 对象之外还有两个**真的会发生**的形态：数组（拷 `"0"`、`"1"` 这些下标键）和字符串
/// （按 UTF-16 码元逐个铺成下标键）。数字 / 布尔 / `null` 拷不到任何东西。
/// 孤立代理项没法写进 `serde_json`，那种码元直接跳过（只影响传字符串的退化路径）。
fn assign_into(target: &mut Map<String, Value>, extra: &Value) {
    match extra {
        Value::Object(entries) => {
            for (key, value) in entries {
                // IndexMap 的 `insert` 对已有键只换值、不动位置 —— 正是 `Object.assign`。
                target.insert(key.clone(), value.clone());
            }
        }
        Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                target.insert(index.to_string(), value.clone());
            }
        }
        Value::String(text) => {
            for (index, unit) in text.encode_utf16().enumerate() {
                if let Some(ch) = char::from_u32(u32::from(unit)) {
                    target.insert(index.to_string(), Value::String(ch.to_string()));
                }
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- 搜索条目

/// `mapKugouArtists`：`Singers` 优先，否则按 `SingerName` 里的分隔符拆。
pub fn map_artists(item: &Value) -> Vec<Value> {
    let empty = Map::new();
    let src = as_object(item).unwrap_or(&empty);

    let singers: &[Value] = match src.get("Singers") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    if !singers.is_empty() {
        let mut out = Vec::new();
        for singer in singers {
            let empty_singer = Map::new();
            // JS 对 `null` 元素会抛 TypeError；这里按空对象处理（宿主不会送进来）。
            let singer = as_object(singer).unwrap_or(&empty_singer);
            let name = strip_html(
                first_truthy(&[singer.get("name"), singer.get("SingerName")])
                    .unwrap_or(&Value::Null),
            );
            if name.is_empty() {
                continue;
            }
            let mut entry = Map::new();
            // `s.id || s.SingerId`：前者真才用前者，否则一律用后者（可能是 undefined）。
            let id = match singer.get("id") {
                Some(value) if js_truthy(value) => Some(value),
                _ => singer.get("SingerId"),
            };
            if let Some(value) = id {
                entry.insert("id".into(), value.clone());
            }
            entry.insert("name".into(), Value::String(name));
            out.push(Value::Object(entry));
        }
        return out;
    }

    // 兜底：`String(item.SingerName || '').split(/、|\/|,| feat\.? /i)`
    let raw = truthy_string_field(src, "SingerName");
    let names: Vec<String> = split_singer_names(&raw)
        .into_iter()
        .map(|part| strip_html(&Value::String(part)))
        .filter(|name| !name.is_empty())
        .collect();
    let ids: &[Value] = match src.get("SingerId") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    names
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            let mut entry = Map::new();
            entry.insert(
                "id".into(),
                match ids.get(index) {
                    Some(value) if js_truthy(value) => value.clone(),
                    _ => Value::String(String::new()),
                },
            );
            entry.insert("name".into(), Value::String(name));
            Value::Object(entry)
        })
        .collect()
}

fn split_singer_names(raw: &str) -> Vec<String> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| Regex::new(r"(?i)、|/|,| feat\.? ").unwrap());
    pattern.split(raw).map(str::to_string).collect()
}

/// `mapKugouSearchItem`：搜索/歌单曲目共用的条目形状。
///
/// 键序就是 JS 字面量的顺序 —— fixture 比对时 `preserve_order` 会把它当契约。
pub fn map_search_item(item: &Value) -> Value {
    let empty = Map::new();
    let src = as_object(item).unwrap_or(&empty);

    let artists = map_artists(item);
    let hash = truthy_string_field(src, "FileHash");
    let album_id = match defined(src.get("AlbumID")) {
        Some(value) => js_string(value),
        None => String::new(),
    };
    // `MixSongID != null ? String(...) : (mixsongid != null ? String(...) : '')`
    let mix_song_id = match defined(src.get("MixSongID")) {
        Some(value) => js_string(value),
        None => match defined(src.get("mixsongid")) {
            Some(value) => js_string(value),
            None => String::new(),
        },
    };
    // `EMixSongID || AlbumAudioID || album_audio_id || ''`
    let album_audio_raw = first_truthy(&[
        src.get("EMixSongID"),
        src.get("AlbumAudioID"),
        src.get("album_audio_id"),
    ])
    .cloned()
    .unwrap_or_else(|| Value::String(String::new()));
    // `(/^\d+$/.test(mixSongId) ? mixSongId : '') || albumAudioIdRaw || mixSongId`
    let digits_only = mix_song_id.chars().all(|ch| ch.is_ascii_digit()) && !mix_song_id.is_empty();
    let album_audio_id = {
        let mut chosen = None;
        if digits_only {
            chosen = Some(Value::String(mix_song_id.clone()));
        }
        if chosen.is_none() && js_truthy(&album_audio_raw) {
            chosen = Some(album_audio_raw);
        }
        chosen.unwrap_or_else(|| Value::String(mix_song_id.clone()))
    };

    let name = strip_html(
        first_truthy(&[
            src.get("SongName"),
            src.get("FileName"),
            src.get("OriSongName"),
        ])
        .unwrap_or(&Value::Null),
    );
    let artist_names: Vec<String> = artists
        .iter()
        .map(|entry| string_field(as_object(entry).unwrap_or(&empty), "name"))
        .collect();
    let artist = if artist_names.is_empty() {
        strip_html(src.get("SingerName").unwrap_or(&Value::Null))
    } else {
        artist_names.join(" / ")
    };

    let privilege = {
        let raw = js_number(src.get("Privilege").unwrap_or(&Value::Null));
        if raw == 0.0 || raw.is_nan() {
            0.0
        } else {
            raw
        }
    };

    let cover_raw = first_truthy(&[
        src.get("Image"),
        src.get("AlbumImage"),
        src.get("cover"),
        src.get("img"),
        src.get("album_cover"),
        src.get("album_img"),
        src.get("pic"),
        src.get("albuminfo").and_then(|info| info.get("img")),
        src.get("albuminfo").and_then(|info| info.get("cover")),
        src.get("albuminfo")
            .and_then(|info| info.get("sizable_cover")),
        src.get("trans_param")
            .and_then(|param| param.get("union_cover")),
    ])
    .unwrap_or(&Value::Null);

    let duration = {
        let raw = js_number(src.get("Duration").unwrap_or(&Value::Null));
        let seconds = if raw == 0.0 || raw.is_nan() { 0.0 } else { raw };
        seconds * 1000.0
    };
    let popularity = {
        let raw = js_number(
            first_truthy(&[
                src.get("Heat"),
                src.get("heat"),
                src.get("Hot"),
                src.get("hot"),
                src.get("Score"),
                src.get("score"),
            ])
            .unwrap_or(&Value::Null),
        );
        if raw == 0.0 || raw.is_nan() {
            0.0
        } else {
            raw
        }
    };
    // 三级判断：`rank` 空 → 看 `Rank`；`Rank` 也空 → **显式 null**。
    let kugou_rank = {
        let lower_empty = match src.get("rank") {
            None | Some(Value::Null) => true,
            Some(Value::String(text)) => text.is_empty(),
            _ => false,
        };
        if lower_empty {
            match src.get("Rank") {
                None | Some(Value::Null) => Value::Null,
                Some(Value::String(text)) if text.is_empty() => Value::Null,
                Some(value) => num(js_number(value)),
            }
        } else {
            num(js_number(src.get("rank").unwrap_or(&Value::Null)))
        }
    };

    let mut out = Map::new();
    out.insert("provider".into(), Value::String("kugou".into()));
    out.insert("source".into(), Value::String("kugou".into()));
    out.insert("type".into(), Value::String("kugou".into()));
    // `hash || mixSongId || albumAudioId`
    let id_value = if !hash.is_empty() {
        Value::String(hash.clone())
    } else if !mix_song_id.is_empty() {
        Value::String(mix_song_id.clone())
    } else {
        album_audio_id.clone()
    };
    out.insert("id".into(), id_value);
    out.insert("hash".into(), Value::String(hash.clone()));
    out.insert("fileHash".into(), Value::String(hash.clone()));
    out.insert("albumId".into(), Value::String(album_id.clone()));
    out.insert("album_id".into(), Value::String(album_id));
    out.insert("mixSongId".into(), Value::String(mix_song_id));
    out.insert("albumAudioId".into(), album_audio_id.clone());
    out.insert("album_audio_id".into(), album_audio_id);
    out.insert(
        "audioId".into(),
        Value::String(first_truthy_string(&[src.get("Audioid"), src.get("Scid")])),
    );
    out.insert("name".into(), Value::String(name));
    out.insert("artist".into(), Value::String(artist));
    out.insert("artists".into(), Value::Array(artists.clone()));
    // `artists[0] && artists[0].id` —— 空数组时整个键不存在。
    if let Some(first) = artists.first().and_then(as_object) {
        if let Some(id) = first.get("id") {
            out.insert("artistId".into(), id.clone());
        }
    }
    out.insert(
        "album".into(),
        Value::String(strip_html(src.get("AlbumName").unwrap_or(&Value::Null))),
    );
    out.insert(
        "cover".into(),
        Value::String(cover_url(cover_raw, Some(&num(240.0)))),
    );
    out.insert("duration".into(), num(duration));
    out.insert("popularity".into(), num(popularity));
    out.insert("kugouRank".into(), kugou_rank);
    out.insert("fee".into(), num(if privilege >= 10.0 { 1.0 } else { 0.0 }));
    out.insert("privilege".into(), num(privilege));
    out.insert("playable".into(), Value::Bool(privilege <= 8.0));
    out.insert(
        "hqHash".into(),
        Value::String(truthy_string_field(src, "HQFileHash")),
    );
    out.insert(
        "sqHash".into(),
        Value::String(truthy_string_field(src, "SQFileHash")),
    );
    out.insert(
        "resHash".into(),
        Value::String(truthy_string_field(src, "ResFileHash")),
    );
    Value::Object(out)
}

/// `mapKugouPlaylistTrack`：先把歌单曲目的字段摊平，再交给 [`map_search_item`]。
///
/// 四个补丁赋值里只有 `fileId` 是新键（排在最后），其余三个改的是已有键。
pub fn map_playlist_track(item: &Value) -> Value {
    let empty = Map::new();
    let src = as_object(item).unwrap_or(&empty);

    let singers: &[Value] = match src.get("singerinfo") {
        Some(Value::Array(items)) => items,
        _ => match src.get("Singers") {
            Some(Value::Array(items)) => items,
            _ => &[],
        },
    };
    let artist_label = singers
        .iter()
        .filter_map(|singer| {
            let singer = as_object(singer)?;
            first_truthy(&[singer.get("name"), singer.get("SingerName")])
                .map(js_string)
                .filter(|name| !name.is_empty())
        })
        .collect::<Vec<_>>()
        .join(" / ");

    let mix_song_id = match defined(src.get("mixsongid")) {
        Some(value) => js_string(value),
        None => match defined(src.get("MixSongID")) {
            Some(value) => js_string(value),
            None => match defined(src.get("album_audio_id")) {
                Some(value) => js_string(value),
                None => String::new(),
            },
        },
    };
    let mix_digits = mix_song_id.chars().all(|ch| ch.is_ascii_digit()) && !mix_song_id.is_empty();

    let mut merged = src.clone();
    merged.insert(
        "FileHash".into(),
        first_truthy(&[src.get("hash"), src.get("FileHash")])
            .cloned()
            .unwrap_or(Value::Null),
    );
    merged.insert(
        "SongName".into(),
        Value::String(strip_file_name(
            first_truthy(&[src.get("name"), src.get("SongName"), src.get("filename")])
                .unwrap_or(&Value::Null),
            &Value::String(artist_label.clone()),
        )),
    );
    merged.insert(
        "SingerName".into(),
        match src.get("SingerName") {
            Some(value) if js_truthy(value) => value.clone(),
            _ => Value::String(artist_label.clone()),
        },
    );
    merged.insert("Singers".into(), Value::Array(singers.to_vec()));
    merged.insert(
        "AlbumID".into(),
        first_truthy(&[
            src.get("albuminfo").and_then(|info| info.get("id")),
            src.get("album_id"),
            src.get("AlbumID"),
        ])
        .cloned()
        .unwrap_or(Value::Null),
    );
    merged.insert("MixSongID".into(), Value::String(mix_song_id.clone()));
    // `(/^\d+$/.test(mixSongId) ? mixSongId : '') || album_audio_id || EMixSongID`
    merged.insert("EMixSongID".into(), {
        let leading = if mix_digits {
            Value::String(mix_song_id.clone())
        } else {
            Value::String(String::new())
        };
        first_truthy(&[
            Some(&leading),
            src.get("album_audio_id"),
            src.get("EMixSongID"),
        ])
        .cloned()
        .unwrap_or(Value::Null)
    });
    merged.insert(
        "AlbumName".into(),
        first_truthy(&[
            src.get("albuminfo").and_then(|info| info.get("name")),
            src.get("album_name"),
            src.get("AlbumName"),
        ])
        .cloned()
        .unwrap_or(Value::Null),
    );
    merged.insert(
        "Image".into(),
        first_truthy(&[
            src.get("cover"),
            src.get("img"),
            src.get("Image"),
            src.get("trans_param")
                .and_then(|param| param.get("union_cover")),
        ])
        .cloned()
        .unwrap_or(Value::Null),
    );
    // `item.duration || (item.timelen ? Math.round(Number(timelen)/1000) : 0) || item.Duration`
    merged.insert("Duration".into(), {
        let duration = first_truthy(&[src.get("duration")]).cloned();
        let from_timelen = if js_truthy(src.get("timelen").unwrap_or(&Value::Null)) {
            num(js_round(
                js_number(src.get("timelen").unwrap_or(&Value::Null)) / 1000.0,
            ))
        } else {
            num(0.0)
        };
        first_truthy(&[duration.as_ref(), Some(&from_timelen)])
            .cloned()
            .or_else(|| src.get("Duration").cloned())
            .unwrap_or(Value::Null)
    });
    // `media_privilege != null ? media_privilege : (privilege != null ? privilege : Privilege)`
    merged.insert(
        "Privilege".into(),
        defined(src.get("media_privilege"))
            .or_else(|| defined(src.get("privilege")))
            .or_else(|| src.get("Privilege"))
            .cloned()
            .unwrap_or(Value::Null),
    );

    let mut mapped = map_search_item(&Value::Object(merged));
    let map = match &mut mapped {
        Value::Object(map) => map,
        _ => return mapped,
    };
    // 补丁一：`if (!mapped.hash && item.hash) mapped.hash = item.hash;`
    let hash_empty = match map.get("hash") {
        Some(value) => !js_truthy(value),
        None => true,
    };
    if hash_empty {
        if let Some(hash) = src.get("hash").filter(|value| js_truthy(value)) {
            map.insert("hash".into(), hash.clone());
        }
    }
    // 补丁二/三：空才补，且补进去的是 `String(...)`。
    for (field, from, mapped_key) in [
        ("albumAudioId", "album_audio_id", "albumAudioId"),
        ("albumId", "album_id", "albumId"),
    ] {
        let _ = field;
        let current_empty = match map.get(mapped_key) {
            Some(value) => !js_truthy(value),
            None => true,
        };
        if current_empty {
            if let Some(value) = src.get(from).filter(|item| js_truthy(item)) {
                map.insert(mapped_key.into(), Value::String(js_string(value)));
            }
        }
    }
    // 补丁四：`fileId` 是新键 → 追加在最后。
    if let Some(value) = defined(src.get("fileid")).or_else(|| defined(src.get("file_id"))) {
        map.insert("fileId".into(), Value::String(js_string(value)));
    }
    mapped
}

// ---------------------------------------------------------------- 歌单列表

/// `extractKugouGatewayPlaylistLists`：`/v7/get_all_list` 的四种返回形状。
pub fn extract_gateway_playlist_lists(data: &Value) -> Value {
    let inner = match as_object(data).and_then(|map| map.get("data")) {
        Some(value) if js_truthy(value) => value.clone(),
        _ => data.clone(),
    };
    let source = if js_truthy(&inner) {
        inner
    } else {
        Value::Object(Map::new())
    };
    if let Some(items) = source.get("info").and_then(Value::as_array) {
        return Value::Array(items.clone());
    }
    let info = match source.get("info") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => source.clone(),
    };
    let mut out: Vec<Value> = Vec::new();
    for key in ["collect", "love", "self", "list"] {
        if let Some(items) = info.get(key).and_then(Value::as_array) {
            out.extend(items.iter().cloned());
        }
    }
    if let Some(items) = source.get("list").and_then(Value::as_array) {
        out.extend(items.iter().cloned());
    }
    Value::Array(out)
}

fn trimmed_text(value: &Value) -> String {
    js_trim(&js_string(value)).to_string()
}

fn regex_matches(value: &Value, pattern: &'static OnceLock<Regex>, source: &str) -> bool {
    let text = trimmed_text(value);
    pattern
        .get_or_init(|| Regex::new(source).unwrap())
        .is_match(&text)
}

/// `isKugouFavoritePlaylistName`：宽松匹配（`favorite` / `liked` 都算）。
pub fn is_favorite_playlist_name(name: &Value) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    regex_matches(name, &PATTERN, r"(?i)我喜欢|我的收藏|favorite|liked")
}

/// `isKugouPrimaryFavoritePlaylistName`：严格匹配（只认"我喜欢"与英文主歌单名）。
pub fn is_primary_favorite_playlist_name(name: &Value) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    regex_matches(name, &PATTERN, r"(?i)我喜欢|liked music|my favorites?")
}

/// `kugouPlaylistDisplayName`。
pub fn playlist_display_name(item: &Value) -> String {
    let empty = Map::new();
    let src = as_object(item).unwrap_or(&empty);
    js_trim(&first_truthy_string(&[
        src.get("name"),
        src.get("listname"),
        src.get("specialname"),
    ]))
    .to_string()
}

/// `pickKugouFavoritePlaylist`：四级优先序，全不中给 `null`。
pub fn pick_favorite_playlist(lists: &Value) -> Value {
    let items: &[Value] = lists.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let display = |item: &Value| Value::String(playlist_display_name(item));

    let primary = items
        .iter()
        .find(|item| is_primary_favorite_playlist_name(&display(item)));
    if let Some(item) = primary {
        return item.clone();
    }
    // 第二级只看 `type === 0`，且仍用严格名。
    let typed = items.iter().find(|item| {
        let kind = js_number(item.get("type").unwrap_or(&Value::Null));
        kind == 0.0 && is_primary_favorite_playlist_name(&display(item))
    });
    if let Some(item) = typed {
        return item.clone();
    }
    let loose = items
        .iter()
        .find(|item| is_favorite_playlist_name(&display(item)));
    if let Some(item) = loose {
        return item.clone();
    }
    let defaulted = items.iter().find(|item| {
        js_number(item.get("is_default").unwrap_or(&Value::Null)) == 1.0
            || js_number(item.get("default").unwrap_or(&Value::Null)) == 1.0
    });
    match defaulted {
        Some(item) => item.clone(),
        None => Value::Null,
    }
}

/// `resolveKugouFavoriteListIdFromItem`。
pub fn favorite_list_id_from_item(item: &Value) -> String {
    if !js_truthy(item) {
        return String::new();
    }
    let empty = Map::new();
    let src = as_object(item).unwrap_or(&empty);
    let id = first_truthy_string(&[
        src.get("list_create_listid"),
        src.get("listid"),
        src.get("list_id"),
    ]);
    let id = if id.is_empty() {
        let parsed = parse_list_id(src.get("global_collection_id").unwrap_or(&Value::Null));
        if parsed.is_empty() {
            string_field(src, "id")
        } else {
            parsed
        }
    } else {
        id
    };
    js_trim(&id).to_string()
}

/// `mapKugouPlaylistItem`：歌单目录条目。
pub fn map_playlist_item(item: &Value) -> Value {
    let empty = Map::new();
    let src = as_object(item).unwrap_or(&empty);

    let id = first_truthy(&[
        src.get("global_collection_id"),
        src.get("specialid"),
        src.get("listid"),
        src.get("list_id"),
        src.get("id"),
    ])
    .cloned()
    .unwrap_or_else(|| Value::String(String::new()));
    let list_id = {
        let direct = first_truthy_string(&[src.get("list_create_listid"), src.get("listid")]);
        if !direct.is_empty() {
            direct
        } else {
            let parsed = parse_list_id(&id);
            if parsed.is_empty() {
                String::new()
            } else {
                parsed
            }
        }
    };
    let mut out = Map::new();
    out.insert("provider".into(), Value::String("kugou".into()));
    out.insert("source".into(), Value::String("kugou".into()));
    // `String(id || listId)`
    out.insert(
        "id".into(),
        Value::String(if js_truthy(&id) {
            js_string(&id)
        } else {
            list_id.clone()
        }),
    );
    out.insert("listId".into(), Value::String(list_id));
    out.insert(
        "name".into(),
        Value::String({
            let name = first_truthy_string(&[
                src.get("name"),
                src.get("listname"),
                src.get("specialname"),
                src.get("title"),
            ]);
            if name.is_empty() {
                "酷狗歌单".to_string()
            } else {
                strip_html(&Value::String(name))
            }
        }),
    );
    out.insert(
        "cover".into(),
        Value::String(cover_url(
            first_truthy(&[
                src.get("pic"),
                src.get("img"),
                src.get("imgurl"),
                src.get("sizable_cover"),
                src.get("create_user_pic"),
            ])
            .unwrap_or(&Value::Null),
            Some(&num(240.0)),
        )),
    );
    out.insert(
        "trackCount".into(),
        num({
            let raw = js_number(
                first_truthy(&[
                    src.get("count"),
                    src.get("m_count"),
                    src.get("song_count"),
                    src.get("total"),
                    src.get("list_count"),
                ])
                .unwrap_or(&Value::Null),
            );
            if raw == 0.0 || raw.is_nan() {
                0.0
            } else {
                raw
            }
        }),
    );
    out.insert(
        "creator".into(),
        Value::String(strip_html(
            first_truthy(&[
                src.get("nickname"),
                src.get("username"),
                src.get("user_name"),
                src.get("list_create_username"),
            ])
            .unwrap_or(&Value::Null),
        )),
    );
    Value::Object(out)
}

// ---------------------------------------------------------------- 个人资料

/// `kugouProfileCacheKey`：`'profile|' + kugouVipCacheKey(auth)`。
pub fn profile_cache_key(auth: &KugouAuth) -> String {
    format!("profile|{}", vip_cache_key(auth))
}

/// `pickKugouProfileFromLists`：优选取 `userid` 对得上的那条，否则第一条。
pub fn pick_profile_from_lists(lists: &Value, auth: &KugouAuth) -> Value {
    let items: &[Value] = lists.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut selected: Option<&Value> = None;
    for item in items {
        let Some(map) = as_object(item) else { continue };
        let item_userid = digits_only_text(first_truthy(&[
            map.get("list_create_userid"),
            map.get("userid"),
            map.get("user_id"),
            map.get("owner_id"),
        ]));
        if !auth.userid.is_empty() && !item_userid.is_empty() && item_userid == auth.userid {
            selected = Some(item);
            break;
        }
        if selected.is_none() {
            selected = Some(item);
        }
    }
    let Some(selected) = selected else {
        return Value::Object(Map::new());
    };
    let empty = Map::new();
    let src = as_object(selected).unwrap_or(&empty);
    let mut out = Map::new();
    out.insert(
        "nickname".into(),
        Value::String(strip_html(
            first_truthy(&[
                src.get("nickname"),
                src.get("username"),
                src.get("user_name"),
                src.get("list_create_username"),
                src.get("owner_name"),
            ])
            .unwrap_or(&Value::Null),
        )),
    );
    out.insert(
        "avatar".into(),
        Value::String(cover_url(
            first_truthy(&[
                src.get("create_user_pic"),
                src.get("user_pic"),
                src.get("avatar"),
                src.get("pic"),
                src.get("img"),
                src.get("imgurl"),
            ])
            .unwrap_or(&Value::Null),
            Some(&num(120.0)),
        )),
    );
    Value::Object(out)
}

/// `String(v).replace(/\D/g, '')`：只留 ASCII 数字。
fn digits_only_text(value: Option<&Value>) -> String {
    match value {
        Some(item) => js_string(item)
            .chars()
            .filter(|ch| ch.is_ascii_digit())
            .collect(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------- 播放

/// `hashCandidatesFromSong`：按音质链降级，重复 hash 只留第一次。
pub fn hash_candidates_from_song(song: &Value, requested_quality: &Value) -> Vec<Value> {
    use crate::kugou_membership::normalize_quality_preference;

    let empty = Map::new();
    let src = as_object(song).unwrap_or(&empty);
    let requested = normalize_quality_preference(requested_quality);
    let start = QUALITY_CHAIN
        .iter()
        .position(|(key, _, _)| *key == requested)
        .unwrap_or(0);

    let mut out: Vec<Value> = Vec::new();
    let mut seen: Vec<Value> = Vec::new();
    for (key, label, field) in &QUALITY_CHAIN[start..] {
        let hash = match src.get(*field) {
            Some(value) if js_truthy(value) => value.clone(),
            _ => {
                if *field == "FileHash" {
                    src.get("hash").cloned().unwrap_or(Value::Null)
                } else {
                    Value::Null
                }
            }
        };
        if !js_truthy(&hash) || seen.contains(&hash) {
            continue;
        }
        seen.push(hash.clone());
        let mut entry = Map::new();
        entry.insert("hash".into(), hash);
        entry.insert("level".into(), Value::String((*key).into()));
        entry.insert("label".into(), Value::String((*label).into()));
        out.push(Value::Object(entry));
    }
    if let Some(hash) = src.get("hash").filter(|value| js_truthy(value)) {
        if !seen.contains(hash) {
            let mut entry = Map::new();
            entry.insert("hash".into(), hash.clone());
            entry.insert("level".into(), Value::String("standard".into()));
            entry.insert("label".into(), Value::String("标准".into()));
            out.push(Value::Object(entry));
        }
    }
    out
}

/// `kugouAudioReferer`：只有 `kugou.com` 的音频才带 Referer（子串匹配，不是后缀）。
pub fn audio_referer(audio_url: &Value) -> String {
    let raw = js_string(audio_url);
    let Ok(parsed) = url::Url::parse(&raw) else {
        return String::new();
    };
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    if host.contains("kugou.com") {
        "https://www.kugou.com/".to_string()
    } else {
        String::new()
    }
}

/// `buildKugouSongResource`：收藏/加歌接口要的 `resource` 形状。
pub fn build_song_resource(song: &Value) -> Value {
    let empty = Map::new();
    let src = as_object(song).unwrap_or(&empty);

    let hash = js_trim(&first_truthy_string(&[
        src.get("hash"),
        src.get("fileHash"),
        src.get("id"),
    ]))
    .to_lowercase();
    let name = js_trim(&first_truthy_string(&[src.get("name"), src.get("title")])).to_string();
    let album_id = {
        let raw = js_number(
            first_truthy(&[src.get("albumId"), src.get("album_id")]).unwrap_or(&Value::Null),
        );
        if raw == 0.0 || raw.is_nan() {
            0.0
        } else {
            raw
        }
    };
    let mix_song_id = resolve_album_audio_id(song);
    let mix_song_id = if mix_song_id == 0.0 || mix_song_id.is_nan() {
        0.0
    } else {
        mix_song_id
    };
    let duration_ms = {
        let raw = js_number(src.get("duration").unwrap_or(&Value::Null));
        if raw == 0.0 || raw.is_nan() {
            0.0
        } else {
            raw
        }
    };
    let timelen = if duration_ms > 1000.0 {
        js_round(duration_ms)
    } else {
        js_round(duration_ms * 1000.0)
    };

    let mut out = Map::new();
    out.insert("number".into(), num(1.0));
    out.insert("name".into(), Value::String(name));
    out.insert("hash".into(), Value::String(hash));
    out.insert("size".into(), num(0.0));
    out.insert("sort".into(), num(0.0));
    out.insert("timelen".into(), num(timelen));
    out.insert("bitrate".into(), num(0.0));
    out.insert("album_id".into(), num(album_id));
    out.insert("mixsongid".into(), num(mix_song_id));
    Value::Object(out)
}

// ---------------------------------------------------------------- 歌词

/// `decodeKugouLyricContent`：base64 → utf8，**解出来不像歌词就退回原文**。
///
/// 守卫是 `decoded.includes('[') || /[\u4e00-\u9fa5]/.test(decoded)` —— LRC 一定带
/// `[00:00.00]`，纯文本歌词一定带汉字；两者都没有就说明那不是编码过的歌词。
pub fn decode_lyric_content(content: &Value) -> String {
    let raw = match content {
        value if js_truthy(value) => js_string(value),
        _ => String::new(),
    };
    let raw = js_trim(&raw).to_string();
    if raw.is_empty() {
        return String::new();
    }
    let bytes = decode_base64_lenient(&raw);
    if !bytes.is_empty() {
        let decoded = String::from_utf8_lossy(&bytes).into_owned();
        let decoded = decoded.strip_prefix('\u{FEFF}').unwrap_or(&decoded);
        if !decoded.is_empty() && (decoded.contains('[') || decoded.chars().any(is_cjk_unified)) {
            return decoded.to_string();
        }
    }
    raw
}

/// `[\u4e00-\u9fa5]`：基本区汉字（不含扩展 A 的 `\u3400`）。
fn is_cjk_unified(ch: char) -> bool {
    ('\u{4e00}'..='\u{9fa5}').contains(&ch)
}

/// Node 的 `Buffer.from(text, 'base64')`：跳过非字母表字符、遇 `=` 收尾，**从不报错**。
fn decode_base64_lenient(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for ch in text.chars() {
        let value = match ch {
            'A'..='Z' => ch as u32 - 'A' as u32,
            'a'..='z' => ch as u32 - 'a' as u32 + 26,
            '0'..='9' => ch as u32 - '0' as u32 + 52,
            '+' => 62,
            '/' => 63,
            '=' => break,
            _ => continue,
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xFF) as u8);
        }
    }
    out
}

// ---------------------------------------------------------------- 会员 payload

/// `kugouUnknownWebMembershipPayload`：web-roleinfo 这条通道"问不出来"时的占位。
pub fn unknown_web_membership_payload() -> Value {
    let mut out = Map::new();
    out.insert("__kugouMembershipUnknown".into(), Value::Bool(true));
    out.insert(
        "__kugouMembershipOrigin".into(),
        Value::String("kugou-web-roleinfo".into()),
    );
    Value::Object(out)
}

/// `normalizeKugouWebRoleInfoPayload`：把 `vip.kugou.com/recharge/roleinfo` 的返回
/// 收成 `{ data, __kugouMembershipOrigin }`，收不出来就给 [`unknown_web_membership_payload`]。
pub fn normalize_web_role_info_payload(payload: &Value, auth: Option<&KugouAuth>) -> Value {
    let Some(map) = as_object(payload) else {
        return unknown_web_membership_payload();
    };
    let data = first_truthy(&[map.get("data"), map.get("result")])
        .cloned()
        .unwrap_or_else(|| payload.clone());

    // `[payload, data].filter(v => v && typeof v === 'object')` —— 数组也算对象。
    let error_objects: Vec<&Value> = [payload, &data]
        .into_iter()
        .filter(|value| js_truthy(value) && matches!(value, Value::Object(_) | Value::Array(_)))
        .collect();

    let code_keys = ["errno", "error_code", "errorCode", "errcode", "err_code"];
    let has_error_code = error_objects.iter().any(|value| {
        code_keys.iter().any(|key| {
            let raw = js_number(value.get(*key).unwrap_or(&Value::Null));
            raw.is_finite() && raw > 0.0
        })
    });

    let explicitly_failed = error_objects.iter().any(|value| {
        if matches!(value.get("success"), Some(Value::Bool(false))) {
            return true;
        }
        if let Some(map) = as_object(value) {
            // `hasOwnProperty('status')` —— 缺键与 `status: null` 不算失败。
            if map.contains_key("status")
                && js_number(map.get("status").unwrap_or(&Value::Null)) == 0.0
            {
                return true;
            }
        }
        let status_text = match value.get("status") {
            None | Some(Value::Null) => String::new(),
            Some(item) => js_string(item),
        };
        if is_failure_word(js_trim(&status_text)) {
            return true;
        }
        matches!(value.get("error"), Some(Value::String(text)) if !js_trim(text).is_empty())
    });

    if has_error_code || explicitly_failed {
        return unknown_web_membership_payload();
    }

    let expected_user_id = auth
        .map(|item| item.userid.clone())
        .unwrap_or_default()
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect::<String>();
    let objects = crate::kugou_membership::collect_vip_objects(payload, &expected_user_id, "");

    let by_role = objects
        .iter()
        .find(|value| number_field_state(std::slice::from_ref(value), WEB_ROLE_KEYS).present);
    let record = by_role.or_else(|| {
        objects
            .iter()
            .find(|value| crate::kugou_credentials::object_has_membership_signal(value, true))
    });
    let Some(record) = record else {
        return unknown_web_membership_payload();
    };

    let mut copy = Map::new();
    if let Some(entries) = as_object(record) {
        for (key, value) in entries {
            copy.insert(key.clone(), value.clone());
        }
    }
    let mut out = Map::new();
    out.insert("data".into(), Value::Object(copy));
    out.insert(
        "__kugouMembershipOrigin".into(),
        Value::String("kugou-web-roleinfo".into()),
    );
    Value::Object(out)
}

/// `/^(-1|false|fail|failed|error)$/i`
fn is_failure_word(text: &str) -> bool {
    let lowered = text.to_lowercase();
    matches!(
        lowered.as_str(),
        "-1" | "false" | "fail" | "failed" | "error"
    )
}

// ---------------------------------------------------------------- 猜你喜欢

/// `extractKugouGuessSongList`：七个候选位置，取第一个**非空**数组。
pub fn extract_guess_song_list(json: &Value) -> Value {
    let data = json.get("data");
    let candidates: [Option<&Value>; 7] = [
        data.and_then(|item| item.get("info")),
        data.and_then(|item| item.get("song_list")),
        data.and_then(|item| item.get("songs")),
        data.and_then(|item| item.get("list")),
        data.and_then(|item| item.get("songlist")),
        json.get("info"),
        json.get("list"),
    ];
    for candidate in candidates.into_iter().flatten() {
        if let Some(items) = candidate.as_array() {
            if !items.is_empty() {
                return candidate.clone();
            }
        }
    }
    Value::Array(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn auth_with(userid: &str, mid: &str) -> KugouAuth {
        KugouAuth {
            userid: userid.into(),
            token: String::new(),
            mid: mid.into(),
            dfid: String::new(),
            nickname: String::new(),
            avatar: String::new(),
            vip_type: 0.0,
            svip_type: 0.0,
            vip_level: "none".into(),
            is_vip: false,
            is_svip: false,
            membership_known: false,
            logged_in: false,
            playback_ready: false,
        }
    }

    #[test]
    fn search_item_drops_artist_id_when_there_are_no_artists() {
        let item = json!({ "FileHash": "ABC", "SongName": "歌名" });
        let mapped = map_search_item(&item);
        let map = mapped.as_object().unwrap();
        assert!(!map.contains_key("artistId"));
        assert_eq!(mapped["artist"], json!(""));
        // `rank` / `Rank` 都缺 → 显式 null（键在）。
        assert!(map.contains_key("kugouRank"));
        assert_eq!(mapped["kugouRank"], Value::Null);
    }

    #[test]
    fn search_item_keeps_a_top_level_artist_id() {
        let item = json!({ "Singers": [{ "SingerId": 7, "SingerName": "甲" }] });
        let mapped = map_search_item(&item);
        // `id` 缺、`SingerId` 在 → 用后者；`artistId` 跟着取到 7。
        assert_eq!(mapped["artists"][0]["id"], json!(7));
        assert_eq!(mapped["artistId"], json!(7));
    }

    #[test]
    fn playlist_track_appends_file_id_and_stringifies_album_audio_id() {
        let item = json!({
            "hash": "H1",
            "name": "曲名",
            "album_audio_id": 4242,
            "fileid": 99,
        });
        let mapped = map_playlist_track(&item);
        let map = mapped.as_object().unwrap();
        // `fileId` 是新键 → 排在最后。
        assert_eq!(map.keys().next_back().map(String::as_str), Some("fileId"));
        assert_eq!(mapped["fileId"], json!("99"));
        // 这条路径上 `mixSongId` 先被 `String()` 过，所以 `albumAudioId` 是字符串。
        assert_eq!(mapped["albumAudioId"], json!("4242"));
    }

    #[test]
    fn search_item_keeps_a_numeric_album_audio_id() {
        // 搜索接口没有 `MixSongID`，`album_audio_id` 是数字 → 原样带出数字。
        let item = json!({ "FileHash": "H1", "album_audio_id": 4242 });
        let mapped = map_search_item(&item);
        assert_eq!(mapped["albumAudioId"], json!(4242));
        assert_eq!(mapped["album_audio_id"], json!(4242));
    }

    #[test]
    fn lyric_decoder_falls_back_when_base64_has_no_lrc_marker() {
        // "aGVsbG8=" 是 "hello"：没有 `[` 也没有汉字 → 返回**原始 base64**。
        assert_eq!(decode_lyric_content(&json!("aGVsbG8=")), "aGVsbG8=");
        // "[00:01]你好" 的 base64 解出来带 `[` → 用解码结果。
        let encoded = "WzAwOjAxXeS9oOWlvQ==";
        assert_eq!(decode_lyric_content(&json!(encoded)), "[00:01]你好");
        // 原文本身就是 LRC → 解出来是乱码，落回原文。
        assert_eq!(decode_lyric_content(&json!("[00:01]你好")), "[00:01]你好");
    }

    #[test]
    fn hash_candidates_dedupe_and_tail_with_standard() {
        let song = json!({ "SQFileHash": "SQ", "HQFileHash": "SQ", "hash": "STD" });
        let list = hash_candidates_from_song(&song, &json!("lossless"));
        let levels: Vec<&str> = list
            .iter()
            .map(|item| item["level"].as_str().unwrap())
            .collect();
        assert_eq!(levels, vec!["lossless", "standard"]);
    }

    #[test]
    fn favorite_playlist_priority_is_four_level() {
        let lists = json!([
            { "name": "普通歌单", "type": 1 },
            { "name": "我的收藏夹", "type": 1 },
            { "name": "我喜欢", "type": 3 },
        ]);
        // 第二级要求 `type === 0`，这里 type 是 3，所以落到第三级的宽松匹配。
        let picked = pick_favorite_playlist(&lists);
        assert_eq!(picked["name"], json!("我喜欢"));
    }

    #[test]
    fn gateway_params_keep_userid_as_string() {
        let auth = auth_with("123", "MID");
        let params = build_gateway_params(Some(&auth), &json!({}), 1_780_000_000_500.0, 0.5);
        assert_eq!(params["userid"], json!("123"));
        assert_eq!(params["clienttime"], json!(1780000000));
        // H5 那支是 `Number()`，同一个 auth 出来是数字。
        let h5 = build_h5_params(Some(&auth), &json!({}), 1_780_000_000_500.0, 0.5);
        assert_eq!(h5["userid"], json!(123));
    }

    #[test]
    fn audio_referer_matches_kugou_as_a_substring() {
        assert_eq!(
            audio_referer(&json!("http://xkugou.com/a.mp3")),
            "https://www.kugou.com/"
        );
        assert_eq!(audio_referer(&json!("http://example.com/a.mp3")), "");
        assert_eq!(audio_referer(&json!("not a url")), "");
    }

    #[test]
    fn playlist_lists_return_empty_info_array_without_falling_through() {
        let data = json!({ "info": [], "list": [{ "name": "should not appear" }] });
        assert_eq!(extract_gateway_playlist_lists(&data), json!([]));
        // `info` 不是数组时才 concat。
        let other = json!({ "info": { "collect": [{ "a": 1 }], "love": [{ "b": 2 }] } });
        assert_eq!(
            extract_gateway_playlist_lists(&other)
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}
