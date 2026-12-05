//! `/api/artist/detail`（网易云歌手详情）的编排。
//!
//! 三条上游，各自失败都**不致命**（JS 是三个独立 `try/catch` + `console.warn`）：
//!
//! ```text
//! artist_detail   (/api/artist/head/info/get)   → detailBody
//! artist_songs    (/api/v1/artist/songs, hot)   → rawSongs
//!   └─ rawSongs 为空 → artist_top_song (/api/artist/top/song) → rawSongs
//! ```
//!
//! 注意第三条是**条件触发**的：只有前一条给不出歌才走，且**它自己失败会让整个路由抛**
//! （JS 里那个 `await artist_top_song(...)` 在外层 try 里，没被内层 catch 包住）。
//!
//! ## 三层 `artist` 回退
//!
//! `detailBody.artist || (detailBody.data && (detailBody.data.artist || detailBody.data)) || {}`
//! —— 与 `netease_album` 的 `info` 回退同构。

use serde_json::{Map, Value};

use crate::js::js_truthy;
use crate::netease_mapping::map_song_record;

pub const ARTIST_DETAIL_URI: &str = "/api/artist/head/info/get";
pub const ARTIST_SONGS_URI: &str = "/api/v1/artist/songs";
pub const ARTIST_TOP_SONG_URI: &str = "/api/artist/top/song";

pub const ARTIST_LIMIT_MIN: i64 = 10;
pub const ARTIST_LIMIT_MAX: i64 = 80;
pub const ARTIST_LIMIT_DEFAULT: i64 = 30;

/// 一次上游应答。
#[derive(Debug, Clone, Default)]
pub struct ArtistResponse {
    pub body: Value,
    pub error: Option<String>,
}

/// 出网原语。三条各有独立方法 —— 编排要能区分「哪条失败了」。
#[allow(async_fn_in_trait)]
pub trait ArtistIo {
    /// `artist_detail({ id })`。
    async fn artist_detail(&self, id: &str, cookie: &Value) -> Result<ArtistResponse, String>;
    /// `artist_songs({ id, order: 'hot', limit, offset: 0 })`。
    async fn artist_songs(
        &self,
        id: &str,
        limit: i64,
        cookie: &Value,
    ) -> Result<ArtistResponse, String>;
    /// `artist_top_song({ id })`。
    async fn artist_top_song(&self, id: &str, cookie: &Value) -> Result<ArtistResponse, String>;
}

/// `Math.max(10, Math.min(80, parseInt(limit || '30', 10) || 30))`
pub fn clamp_artist_limit(raw: &str) -> i64 {
    let trimmed = raw.trim();
    let parsed = if trimmed.is_empty() {
        f64::NAN
    } else {
        crate::netease_search::node_parse_int_public(trimmed)
    };
    let value = if parsed == 0.0 || parsed.is_nan() {
        ARTIST_LIMIT_DEFAULT as f64
    } else {
        parsed
    };
    value.clamp(ARTIST_LIMIT_MIN as f64, ARTIST_LIMIT_MAX as f64) as i64
}

/// `detailBody` → `artist` 的三层回退。
fn artist_object(detail_body: &Value) -> Value {
    let artist = detail_body.get("artist").cloned().unwrap_or(Value::Null);
    if js_truthy(&artist) {
        return artist;
    }
    let data = detail_body.get("data").cloned().unwrap_or(Value::Null);
    if js_truthy(&data) {
        let nested = data.get("artist").cloned().unwrap_or(Value::Null);
        if js_truthy(&nested) {
            return nested;
        }
        return data;
    }
    Value::Object(Map::new())
}

/// `artist_songs` 的应答 → `rawSongs`：`b.songs || (b.data && b.data.songs) || []`
fn raw_songs_from(response: &ArtistResponse) -> Vec<Value> {
    let body = &response.body;
    if let Some(songs) = body.get("songs").and_then(Value::as_array) {
        return songs.clone();
    }
    body.get("data")
        .and_then(|data| data.get("songs"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// 用 `detailBody` + `rawSongs` 组装最终应答（纯函数，便于单测）。
pub fn build_artist_detail_body(
    id: &str,
    limit: i64,
    detail_body: &Value,
    raw_songs: &[Value],
) -> Value {
    let artist = artist_object(detail_body);
    // `rawSongs.map(mapSongRecord).filter(s => s.id).slice(0, limit)`
    //
    // 🔴 顺序是 **map → filter → slice**（不是先 slice 再 map）。先 slice 会在
    // 「前几条缺 id」时少给一首 —— JS 是先滤掉再截。
    let songs: Vec<Value> = raw_songs
        .iter()
        .map(map_song_record)
        .filter(|song| js_truthy(&song.get("id").cloned().unwrap_or(Value::Null)))
        .take(limit.max(0) as usize)
        .collect();

    let id_value = artist.get("id").cloned().unwrap_or(Value::Null);
    let artist_id = if js_truthy(&id_value) {
        id_value
    } else {
        Value::String(id.to_string())
    };
    let pick_text = |keys: &[&str]| -> String {
        for key in keys {
            if let Some(text) = artist.get(*key).and_then(Value::as_str) {
                if !text.is_empty() {
                    return text.to_string();
                }
            }
        }
        String::new()
    };

    let mut artist_out = Map::new();
    artist_out.insert("id".to_string(), artist_id);
    artist_out.insert(
        "name".to_string(),
        Value::String(pick_text(&["name", "artistName"])),
    );
    artist_out.insert(
        "avatar".to_string(),
        Value::String(pick_text(&["avatar", "cover", "picUrl", "img1v1Url"])),
    );
    artist_out.insert(
        "brief".to_string(),
        Value::String(pick_text(&["briefDesc", "description", "desc"])),
    );
    // `artist.musicSize || artist.songSize || 0` —— 注意这里**不做 Number 转换**，
    // JS 直接透传原值（可能是数字 0，也可能是上游给的字符串）。
    let music_size = {
        let first = artist.get("musicSize").cloned().unwrap_or(Value::Null);
        if js_truthy(&first) {
            first
        } else {
            let second = artist.get("songSize").cloned().unwrap_or(Value::Null);
            if js_truthy(&second) {
                second
            } else {
                Value::from(0)
            }
        }
    };
    let album_size = {
        let first = artist.get("albumSize").cloned().unwrap_or(Value::Null);
        if js_truthy(&first) {
            first
        } else {
            Value::from(0)
        }
    };
    artist_out.insert("musicSize".to_string(), music_size);
    artist_out.insert("albumSize".to_string(), album_size);

    let mut out = Map::new();
    out.insert("id".to_string(), Value::String(id.to_string()));
    out.insert("artist".to_string(), Value::Object(artist_out));
    out.insert("songs".to_string(), Value::Array(songs));
    out.insert("body".to_string(), detail_body.clone());
    Value::Object(out)
}

/// `/api/artist/detail` 的编排。
///
/// 返回 `Ok(body)` 或 `Err(message)`（后者对应 JS 的外层 catch → 500）。
pub async fn artist_detail<I: ArtistIo>(
    io: &I,
    id: &str,
    limit: i64,
    cookie: &Value,
) -> Result<Value, String> {
    // `if (!id) { … 400 … }` —— 由 handler 负责，这里假设 id 非空。
    let detail_body = match io.artist_detail(id, cookie).await {
        Ok(response) => {
            if js_truthy(&response.body) {
                response.body
            } else {
                Value::Object(Map::new())
            }
        }
        // `catch (e) { console.warn(...) }` —— 失败不致命，detailBody 保持 `{}`。
        Err(_) => Value::Object(Map::new()),
    };

    let mut raw_songs = match io.artist_songs(id, limit, cookie).await {
        Ok(response) => raw_songs_from(&response),
        // 同上：失败不致命。
        Err(_) => Vec::new(),
    };

    if raw_songs.is_empty() {
        // 🔴 这条**没有内层 catch**：它失败会让整个路由抛（JS 的外层 try 接）。
        let response = io.artist_top_song(id, cookie).await?;
        raw_songs = response
            .body
            .get("songs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
    }

    Ok(build_artist_detail_body(
        id,
        limit,
        &detail_body,
        &raw_songs,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn limit_is_clamped() {
        assert_eq!(clamp_artist_limit("30"), 30);
        assert_eq!(clamp_artist_limit("0"), 30, "0 → 默认");
        assert_eq!(clamp_artist_limit("abc"), 30);
        assert_eq!(clamp_artist_limit("999"), 80, "上限 80");
        assert_eq!(clamp_artist_limit("1"), 10, "下限 10");
        assert_eq!(clamp_artist_limit(""), 30);
        assert_eq!(clamp_artist_limit("45abc"), 45, "parseInt 截断");
    }

    #[test]
    fn artist_falls_back_through_three_layers() {
        // 1) detailBody.artist
        let body = build_artist_detail_body(
            "1",
            30,
            &json!({ "artist": { "name": "A" }, "data": { "artist": { "name": "B" } } }),
            &[],
        );
        assert_eq!(body["artist"]["name"], "A");
        // 2) detailBody.data.artist
        let body = build_artist_detail_body(
            "1",
            30,
            &json!({ "data": { "artist": { "name": "B" } } }),
            &[],
        );
        assert_eq!(body["artist"]["name"], "B");
        // 3) detailBody.data
        let body = build_artist_detail_body("1", 30, &json!({ "data": { "name": "C" } }), &[]);
        assert_eq!(body["artist"]["name"], "C");
        // 4) 都没有
        let body = build_artist_detail_body("1", 30, &json!({}), &[]);
        assert_eq!(body["artist"]["name"], "");
        assert_eq!(body["artist"]["id"], "1", "缺 id 时回落到路由的 id");
    }

    #[test]
    fn avatar_and_brief_fall_back_in_order() {
        let body = build_artist_detail_body(
            "1",
            30,
            &json!({ "artist": { "img1v1Url": "u", "desc": "d" } }),
            &[],
        );
        assert_eq!(body["artist"]["avatar"], "u");
        assert_eq!(body["artist"]["brief"], "d");
    }

    /// 🔴 **map → filter → slice** 的顺序：前几条缺 id 时要能补足 `limit` 条。
    #[test]
    fn filter_runs_before_slice() {
        let raw = json!([
            { "name": "no-id-1" },
            { "name": "no-id-2" },
            { "id": 1, "name": "a" },
            { "id": 2, "name": "b" },
        ]);
        let body = build_artist_detail_body("9", 2, &json!({}), raw.as_array().expect("数组"));
        let songs = body["songs"].as_array().expect("数组");
        assert_eq!(songs.len(), 2, "应当补足 2 条（先滤后截）");
        assert_eq!(songs[0]["id"], 1);
        assert_eq!(songs[1]["id"], 2);
    }

    #[test]
    fn music_size_and_album_size_pass_through() {
        let body = build_artist_detail_body(
            "1",
            30,
            &json!({ "artist": { "musicSize": 12, "albumSize": 3 } }),
            &[],
        );
        assert_eq!(body["artist"]["musicSize"], 12);
        assert_eq!(body["artist"]["albumSize"], 3);
        // 缺失 → 0
        let body = build_artist_detail_body("1", 30, &json!({ "artist": {} }), &[]);
        assert_eq!(body["artist"]["musicSize"], 0);
        assert_eq!(body["artist"]["albumSize"], 0);
        // songSize 是第二回退
        let body = build_artist_detail_body("1", 30, &json!({ "artist": { "songSize": 7 } }), &[]);
        assert_eq!(body["artist"]["musicSize"], 7);
    }

    #[test]
    fn raw_songs_reads_songs_then_data_songs() {
        let direct = ArtistResponse {
            body: json!({ "songs": [{ "id": 1 }] }),
            error: None,
        };
        assert_eq!(raw_songs_from(&direct).len(), 1);
        let nested = ArtistResponse {
            body: json!({ "data": { "songs": [{ "id": 1 }, { "id": 2 }] } }),
            error: None,
        };
        assert_eq!(raw_songs_from(&nested).len(), 2);
        let empty = ArtistResponse {
            body: json!({}),
            error: None,
        };
        assert!(raw_songs_from(&empty).is_empty());
    }
}
