//! `server/server.js` 的**播客映射**层：电台、节目、声音条目的字段归一。
//!
//! 这一层只有映射，不碰网络 —— `fetchMyPodcastItems` 那套「按 key 分发到
//! `dj_sublist` / `user_audio` / `dj_paygift` / `sati_resource_sub_list`」的编排
//! 留给 axum 分发那一刀。
//!
//! ## 五个按 Rust 直觉会写错的地方
//!
//! 1. **`id` / `fee` / `artistId` / `programId` / `radioId` 可能整键缺席**。
//!    JS 里值是 `undefined` 时 `JSON.stringify` **直接丢掉这个键**，所以不能写成
//!    `Value::Null` —— 前端拿到的是「没有 id」而不是「id 为 null」。
//! 2. **`name` / `album` / `programCount` 这类字段不做数值转换**。JS 的 `||` 只是
//!    真值选择，`programCount: '88'` 会原样透传成字符串。用 [`js_number`] 会把它
//!    变成 `88`，`Object.is` 不一致。
//! 3. **`artist: mappedRadio.name || …` 里的 `name` 可能是对象**，原样透传；
//!    这里做了 `js_string` 只是为了让输出稳定成前端可读的文本，函数头注释不承诺
//!    逐字节等价（见「刻意偏离」）。
//! 4. **`artists.map(a => a.name).join(' / ')` 里 `undefined` 变空串**，不是
//!    `"undefined"` —— `Array#join` 对 `null`/`undefined` 元素有特例。
//! 5. **`radio.id` 缺席时 `mapPodcastCollectionRadio` 的 `radioId` 整键消失**，
//!    不是 `radioId: undefined`。
//!
//! 录制见 `scripts/record-podcast-weather.js`（95 条），回放见
//! `tests/podcast_mapping_recorded.rs`。

use serde_json::{Map, Value};

use crate::js::{js_len, js_string, js_truthy, num};
use crate::netease_mapping::map_artists;

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// `a.b || a.c || …`：返回原值（可能是对象），没有就 `None`。
fn chain(source: &Value, keys: &[&str]) -> Option<Value> {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
        .cloned()
}

/// `a.b || a.c || … || ''`。
fn chain_or_empty(source: &Value, keys: &[&str]) -> Value {
    chain(source, keys).unwrap_or_else(|| Value::String(String::new()))
}

/// `a.b || a.c || … || {}`：空对象在 JS 里是真值，所以只看真值不看是否为空。
fn chain_or_object(source: &Value, keys: &[&str]) -> Value {
    chain(source, keys).unwrap_or_else(|| Value::Object(Map::new()))
}

/// `a.b || a.c || … || 0`。
fn chain_or_zero(source: &Value, keys: &[&str]) -> Value {
    chain(source, keys).unwrap_or_else(|| Value::from(0))
}

/// `Array#join` 里元素名：`undefined` / `null` 变空串，其它走 `String(v)`。
fn artist_name(item: &Value) -> String {
    match field(item, "name") {
        None | Some(Value::Null) => String::new(),
        Some(other) => js_string(other),
    }
}

/// `mapPodcastRadio(r)`。
pub fn map_podcast_radio(r: &Value) -> Value {
    let source: &Value = if js_truthy(r) { r } else { &Value::Null };
    let dj = chain_or_object(source, &["dj", "djSimple", "djUser", "creator"]);
    let id = chain(source, &["id", "rid", "radioId"]);

    let mut out = Map::new();
    if let Some(id) = id {
        out.insert("id".to_string(), id.clone());
        out.insert("rid".to_string(), id);
    }
    out.insert(
        "name".to_string(),
        chain_or_empty(source, &["name", "radioName"]),
    );
    out.insert(
        "cover".to_string(),
        chain_or_empty(
            source,
            &["picUrl", "picURL", "coverUrl", "coverImgUrl", "avatarUrl"],
        ),
    );
    out.insert(
        "desc".to_string(),
        chain_or_empty(source, &["desc", "description", "rcmdText"]),
    );
    // `dj.nickname || r.djName || r.nickname || ''`
    let dj_name = chain(&dj, &["nickname"])
        .or_else(|| chain(source, &["djName", "nickname"]))
        .unwrap_or_else(|| Value::String(String::new()));
    out.insert("djName".to_string(), dj_name);
    out.insert(
        "category".to_string(),
        chain_or_empty(source, &["category", "categoryName"]),
    );
    out.insert(
        "programCount".to_string(),
        chain_or_zero(source, &["programCount", "programNum", "programCnt"]),
    );
    out.insert(
        "subCount".to_string(),
        chain_or_zero(source, &["subCount", "subedCount", "subscriberCount"]),
    );
    Value::Object(out)
}

/// `mapPodcastProgram(p, fallbackRadio)`。
pub fn map_podcast_program(p: &Value, fallback_radio: &Value) -> Value {
    let source: &Value = if js_truthy(p) { p } else { &Value::Null };
    let main_song = chain_or_object(source, &["mainSong", "song", "mainTrack"]);
    let radio = chain(source, &["radio"]).unwrap_or_else(|| {
        if js_truthy(fallback_radio) {
            fallback_radio.clone()
        } else {
            Value::Object(Map::new())
        }
    });
    let mapped_radio = map_podcast_radio(&radio);
    let raw_artists = chain(&main_song, &["ar", "artists"]).unwrap_or(Value::Null);
    let artists = map_artists(&raw_artists);
    let album = chain_or_object(&main_song, &["al", "album"]);
    let dj = chain(source, &["dj"]).unwrap_or_else(|| chain_or_object(&radio, &["dj"]));

    let join_names = artists
        .iter()
        .map(artist_name)
        .collect::<Vec<_>>()
        .join(" / ");
    let artist = chain(&mapped_radio, &["name"])
        .or_else(|| chain(&dj, &["nickname"]))
        .or_else(|| {
            if join_names.is_empty() {
                None
            } else {
                Some(Value::String(join_names))
            }
        })
        .or_else(|| chain(&mapped_radio, &["djName"]))
        .unwrap_or_else(|| Value::String(String::new()));
    let artist = Value::String(js_string(&artist));

    let mut out = Map::new();
    out.insert("type".to_string(), Value::from("podcast"));
    out.insert("source".to_string(), Value::from("podcast"));
    // `mainSong.id || p.mainSongId || p.songId`
    if let Some(id) =
        chain(&main_song, &["id"]).or_else(|| chain(source, &["mainSongId", "songId"]))
    {
        out.insert("id".to_string(), id);
    }
    // `p.id || p.programId`
    if let Some(id) = chain(source, &["id", "programId"]) {
        out.insert("programId".to_string(), id);
    }
    if let Some(id) = chain(&mapped_radio, &["id"]) {
        out.insert("radioId".to_string(), id);
    }
    let name = chain(source, &["name"])
        .or_else(|| chain(&main_song, &["name"]))
        .unwrap_or_else(|| Value::String(String::new()));
    out.insert("name".to_string(), name);
    out.insert("artist".to_string(), artist);
    out.insert("artists".to_string(), Value::Array(artists.clone()));
    if let Some(first) = artists.first() {
        if let Some(id) = field(first, "id") {
            out.insert("artistId".to_string(), id.clone());
        }
    }
    let album_name = chain(&mapped_radio, &["name"])
        .or_else(|| chain(&album, &["name"]))
        .unwrap_or_else(|| Value::String("Podcast".to_string()));
    out.insert("album".to_string(), album_name);
    let cover = chain(source, &["coverUrl", "cover", "blurCoverUrl"])
        .or_else(|| chain(&mapped_radio, &["cover"]))
        .or_else(|| chain(&album, &["picUrl"]))
        .unwrap_or_else(|| Value::String(String::new()));
    out.insert("cover".to_string(), cover);
    let duration = chain(source, &["duration"])
        .or_else(|| chain(&main_song, &["dt", "duration"]))
        .unwrap_or_else(|| Value::from(0));
    out.insert("duration".to_string(), duration);
    if let Some(fee) = field(&main_song, "fee") {
        out.insert("fee".to_string(), fee.clone());
    }
    let dj_name = chain(&mapped_radio, &["djName"])
        .or_else(|| chain(&dj, &["nickname"]))
        .unwrap_or_else(|| Value::String(String::new()));
    out.insert("djName".to_string(), dj_name);
    out.insert(
        "radioName".to_string(),
        chain_or_empty(&mapped_radio, &["name"]),
    );
    out.insert(
        "desc".to_string(),
        chain_or_empty(source, &["description", "desc"]),
    );
    out.insert(
        "createTime".to_string(),
        chain_or_zero(source, &["createTime"]),
    );
    out.insert(
        "serialNum".to_string(),
        chain_or_zero(source, &["serialNum", "serial"]),
    );
    Value::Object(out)
}

/// `firstArrayFrom(obj, keys)`：按顺序找第一个数组，也认 `{list}` / `{data}` / `{resources}`。
pub fn first_array_from(obj: &Value, keys: &Value) -> Value {
    let source: &Value = if js_truthy(obj) { obj } else { &Value::Null };
    let names = keys.as_array().cloned().unwrap_or_default();
    for key in names {
        let key = js_string(&key);
        let Some(value) = field(source, &key) else {
            continue;
        };
        if value.is_array() {
            return value.clone();
        }
        if js_truthy(value) {
            for nested in ["list", "data", "resources"] {
                if let Some(items) = field(value, nested) {
                    if items.is_array() {
                        return items.clone();
                    }
                }
            }
        }
    }
    Value::Array(Vec::new())
}

/// `mapPodcastVoice(v)`。
pub fn map_podcast_voice(v: &Value) -> Value {
    let source: &Value = if js_truthy(v) { v } else { &Value::Null };
    let raw = chain(source, &["resource", "voice", "data", "program"]).unwrap_or_else(|| {
        if js_truthy(source) {
            source.clone()
        } else {
            Value::Object(Map::new())
        }
    });
    let main_song = chain_or_object(&raw, &["mainSong", "song", "track"]);
    let radio = chain_or_object(&raw, &["radio", "djRadio", "voiceList", "podcast"]);

    let mut out = Map::new();
    out.insert("type".to_string(), Value::from("podcast"));
    out.insert("source".to_string(), Value::from("podcast"));
    out.insert("sourceType".to_string(), Value::from("podcast-voice"));
    // `raw.trackId || raw.songId || raw.mainSongId || mainSong.id || raw.id`
    if let Some(id) = chain(&raw, &["trackId", "songId", "mainSongId"])
        .or_else(|| chain(&main_song, &["id"]))
        .or_else(|| chain(&raw, &["id"]))
    {
        out.insert("id".to_string(), id);
    }
    if let Some(id) = chain(&raw, &["programId", "voiceId"]).or_else(|| chain(&raw, &["id"])) {
        out.insert("programId".to_string(), id);
    }
    if let Some(id) = chain(&radio, &["id", "radioId", "voiceListId"])
        .or_else(|| chain(&raw, &["radioId", "voiceListId"]))
    {
        out.insert("radioId".to_string(), id);
    }
    let name = chain(&raw, &["name", "songName", "title"])
        .or_else(|| chain(&main_song, &["name"]))
        .unwrap_or_else(|| Value::String(String::new()));
    out.insert("name".to_string(), name);
    let artist = chain(&radio, &["name", "radioName", "voiceListName"])
        .or_else(|| chain(&raw, &["podcastName", "djName"]))
        .map(|item| js_string(&item))
        .unwrap_or_else(|| "Voice".to_string());
    out.insert("artist".to_string(), Value::String(artist));
    let album = chain(&radio, &["name", "radioName"])
        .or_else(|| chain(&raw, &["podcastName"]))
        .map(|item| js_string(&item))
        .unwrap_or_else(|| "Podcast".to_string());
    out.insert("album".to_string(), Value::String(album));
    let cover = chain(&raw, &["coverUrl", "cover", "picUrl", "coverImgUrl"])
        .or_else(|| chain(&radio, &["picUrl", "coverUrl"]))
        .map(|item| js_string(&item))
        .unwrap_or_default();
    out.insert("cover".to_string(), Value::String(cover));
    let duration = chain(&raw, &["duration", "durationMs"])
        .or_else(|| chain(&main_song, &["dt", "duration"]))
        .unwrap_or_else(|| Value::from(0));
    out.insert("duration".to_string(), duration);
    let dj_name = field(&raw, "djName")
        .filter(|item| js_truthy(item))
        .cloned()
        .or_else(|| {
            field(&radio, "dj")
                .and_then(|dj| field(dj, "nickname"))
                .filter(|item| js_truthy(item))
                .cloned()
        })
        .map(|item| js_string(&item))
        .unwrap_or_default();
    out.insert("djName".to_string(), Value::String(dj_name));
    let radio_name = chain(&radio, &["name", "radioName"])
        .or_else(|| chain(&raw, &["podcastName"]))
        .map(|item| js_string(&item))
        .unwrap_or_default();
    out.insert("radioName".to_string(), Value::String(radio_name));
    let desc = chain(&raw, &["desc", "description"])
        .map(|item| js_string(&item))
        .unwrap_or_default();
    out.insert("desc".to_string(), Value::String(desc));
    Value::Object(out)
}

/// `mapPodcastCollectionRadio(r, key)`：电台映射 + 歌单化的展示字段。
pub fn map_podcast_collection_radio(r: &Value, key: &Value) -> Value {
    let radio = map_podcast_radio(r);
    let mut out = match radio {
        Value::Object(map) => map,
        other => {
            let mut map = Map::new();
            map.insert("value".to_string(), other);
            map
        }
    };
    out.insert("type".to_string(), Value::from("podcast-radio"));
    out.insert("sourceType".to_string(), Value::from("podcast-radio"));
    // `key || ''`
    let collection_key = if js_truthy(key) {
        key.clone()
    } else {
        Value::String(String::new())
    };
    out.insert("collectionKey".to_string(), collection_key);
    if let Some(id) = out.get("id").cloned() {
        out.insert("radioId".to_string(), id);
    }
    if let Some(name) = out.get("name").cloned() {
        out.insert("name".to_string(), name);
    }
    let artist = out
        .get("djName")
        .filter(|item| js_truthy(item))
        .or_else(|| out.get("category").filter(|item| js_truthy(item)))
        .cloned()
        .unwrap_or_else(|| Value::String("Podcast".to_string()));
    out.insert("artist".to_string(), artist);
    let album = out
        .get("category")
        .filter(|item| js_truthy(item))
        .cloned()
        .unwrap_or_else(|| Value::String("Podcast".to_string()));
    out.insert("album".to_string(), album);
    Value::Object(out)
}

/// `podcastCollectionMeta(key, items)`：标题 / 副标题 / 条目类型 + 首项封面。
pub fn podcast_collection_meta(key: &Value, items: &Value) -> Value {
    let key_text = js_string(key);
    let mut out = Map::new();
    let preset = match key_text.as_str() {
        "collect" => Some(("收藏播客", "你收藏的播客", "radio", "collect")),
        "created" => Some(("创建播客", "你创建的播客", "radio", "created")),
        "liked" => Some(("喜欢的声音", "收藏或最近喜欢的声音", "voice", "liked")),
        _ => None,
    };
    match preset {
        Some((title, sub, item_type, preset_key)) => {
            out.insert("key".to_string(), Value::from(preset_key));
            out.insert("title".to_string(), Value::from(title));
            out.insert("sub".to_string(), Value::from(sub));
            out.insert("itemType".to_string(), Value::from(item_type));
        }
        None => {
            out.insert("key".to_string(), key.clone());
            out.insert("title".to_string(), key.clone());
            out.insert("sub".to_string(), Value::String(String::new()));
            out.insert("itemType".to_string(), Value::from("radio"));
        }
    }
    // `(items || []).length`：数组给元素数、字符串给 UTF-16 长度、其余（对象/数字）是
    // `undefined` —— 那时 `count` 整键消失。`(items || [])[0] || {}` 同理，字符串取首字符。
    let (count, first) = if js_truthy(items) {
        match items {
            Value::Array(list) => (
                Some(list.len() as f64),
                list.first()
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new())),
            ),
            Value::String(text) => (
                Some(js_len(text) as f64),
                text.chars()
                    .next()
                    .map(|ch| Value::String(ch.to_string()))
                    .unwrap_or_else(|| Value::Object(Map::new())),
            ),
            _ => (None, Value::Object(Map::new())),
        }
    } else {
        (Some(0.0), Value::Object(Map::new()))
    };
    if let Some(count) = count {
        out.insert("count".to_string(), num(count));
    }
    let cover = chain(&first, &["cover", "picUrl", "coverUrl"])
        .map(|item| js_string(&item))
        .unwrap_or_default();
    out.insert("cover".to_string(), Value::String(cover));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn radio_omits_absent_id() {
        let mapped = map_podcast_radio(&json!({ "name": "x" }));
        assert!(mapped.get("id").is_none());
        assert!(mapped.get("rid").is_none());
        assert_eq!(mapped["name"], json!("x"));
    }

    #[test]
    fn radio_prefers_id_over_rid() {
        let mapped = map_podcast_radio(&json!({ "id": 1, "rid": 2, "radioId": 3 }));
        assert_eq!(mapped["id"], json!(1));
        assert_eq!(mapped["rid"], json!(1));
    }

    #[test]
    fn radio_keeps_string_counts_as_is() {
        let mapped = map_podcast_radio(&json!({ "id": 1, "programCount": "88" }));
        assert_eq!(mapped["programCount"], json!("88"));
    }

    #[test]
    fn program_artist_falls_back_to_joined_artists() {
        let mapped = map_podcast_program(
            &json!({ "id": 1, "mainSong": { "ar": [{ "id": 11, "name": "甲" }, { "id": 12, "name": "乙" }] } }),
            &json!(null),
        );
        assert_eq!(mapped["artist"], json!("甲 / 乙"));
        assert_eq!(mapped["artistId"], json!(11));
        assert_eq!(mapped["album"], json!("Podcast"));
    }

    #[test]
    fn program_omits_missing_fee() {
        let mapped = map_podcast_program(&json!({ "id": 1 }), &json!(null));
        assert!(mapped.get("fee").is_none());
        assert!(mapped.get("id").is_none());
        assert_eq!(mapped["programId"], json!(1));
    }

    #[test]
    fn voice_artist_defaults_to_voice() {
        let mapped = map_podcast_voice(&json!({ "id": 1 }));
        assert_eq!(mapped["artist"], json!("Voice"));
        assert_eq!(mapped["album"], json!("Podcast"));
    }

    #[test]
    fn collection_radio_adds_playlist_fields() {
        let mapped =
            map_podcast_collection_radio(&json!({ "id": 7, "name": "台" }), &json!("collect"));
        assert_eq!(mapped["type"], json!("podcast-radio"));
        assert_eq!(mapped["collectionKey"], json!("collect"));
        assert_eq!(mapped["radioId"], json!(7));
        assert_eq!(mapped["artist"], json!("Podcast"));
    }

    #[test]
    fn meta_unknown_key_uses_key_as_title() {
        let meta = podcast_collection_meta(&json!("weird"), &json!([]));
        assert_eq!(meta["key"], json!("weird"));
        assert_eq!(meta["title"], json!("weird"));
        assert_eq!(meta["itemType"], json!("radio"));
        assert_eq!(meta["count"], json!(0));
    }

    #[test]
    fn meta_string_items_use_utf16_length() {
        let meta = podcast_collection_meta(&json!("collect"), &json!("xy"));
        assert_eq!(meta["count"], json!(2));
    }
}
