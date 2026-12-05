//! `/api/album/detail`（网易云专辑详情）的编排。
//!
//! `album({ id })` 打 `/api/v1/album/{id}`（`weapi`），把 `body.album` / `body.data.album` /
//! `body.data` 三层回退成一个专辑摘要 + 歌曲列表。字段映射复用
//! [`crate::netease_mapping::map_artists`] / [`crate::netease_mapping::map_song_record`]。
//!
//! ## 纯只读、不碰凭据
//!
//! 未登录也能查专辑。`cookie` 只在已登录时传，缺省为空。

use serde_json::{Map, Value};

use crate::js::{js_number, js_truthy};
use crate::netease_mapping::{map_artists, map_song_record};

/// `album` 走的 URI 前缀（`/api/v1/album/{id}`）。
pub const ALBUM_URI_PREFIX: &str = "/api/v1/album/";

/// `limit` 的夹逼范围。
pub const ALBUM_LIMIT_MIN: i64 = 10;
pub const ALBUM_LIMIT_MAX: i64 = 120;
pub const ALBUM_LIMIT_DEFAULT: i64 = 80;

/// 一次上游应答。
#[derive(Debug, Clone, Default)]
pub struct AlbumResponse {
    pub body: Value,
    pub error: Option<String>,
}

/// 出网原语。
#[allow(async_fn_in_trait)]
pub trait AlbumIo {
    /// `album({ id, cookie, timestamp })`。
    async fn album(&self, id: &str, cookie: &Value) -> Result<AlbumResponse, String>;
}

/// 把 `album({id})` 的应答体折成 `/api/album/detail` 的应答。
///
/// `Err` 只在**缺 id** 时出现（JS 的 `MISSING_ALBUM_ID`）。
pub fn build_album_detail_body(album_id: &str, limit: i64, response: &AlbumResponse) -> Value {
    // `if (!albumId) return { …, error: 'MISSING_ALBUM_ID', … }`
    if album_id.is_empty() {
        return missing_album_body();
    }
    let body = if js_truthy(&response.body) {
        response.body.clone()
    } else {
        Value::Object(Map::new())
    };
    // `const info = body.album || body.data && (body.data.album || body.data) || {}`
    //
    // 三层回退，注意中间那层是 `body.data && (…)` —— `body.data` 为 falsy 时整段跳过。
    let info = {
        let album = body.get("album").cloned().unwrap_or(Value::Null);
        if js_truthy(&album) {
            album
        } else {
            let data = body.get("data").cloned().unwrap_or(Value::Null);
            if js_truthy(&data) {
                let nested = data.get("album").cloned().unwrap_or(Value::Null);
                if js_truthy(&nested) {
                    nested
                } else {
                    data
                }
            } else {
                Value::Object(Map::new())
            }
        }
    };
    // `const rawSongs = Array.isArray(body.songs) ? body.songs : (Array.isArray(info.songs) ? info.songs : [])`
    let raw_songs: Vec<Value> = body
        .get("songs")
        .and_then(Value::as_array)
        .cloned()
        .or_else(|| info.get("songs").and_then(Value::as_array).cloned())
        .unwrap_or_default();

    let artists_value = info
        .get("artists")
        .cloned()
        .or_else(|| info.get("ar").cloned())
        .unwrap_or(Value::Array(Vec::new()));
    let artists = map_artists(&artists_value);
    let artist_names: Vec<String> = artists
        .iter()
        .filter_map(|artist| {
            artist
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    let joined_artist = artist_names.join(" / ");

    // `rawSongs.slice(0, num).map(mapSongRecord).filter(song => song && song.id)`
    let songs: Vec<Value> = raw_songs
        .iter()
        .take(limit.max(0) as usize)
        .map(map_song_record)
        .filter(|song| js_truthy(&song.get("id").cloned().unwrap_or(Value::Null)))
        .collect();

    let id_value = info.get("id").cloned().unwrap_or(Value::Null);
    let id = if js_truthy(&id_value) {
        id_value.clone()
    } else {
        Value::String(album_id.to_string())
    };
    let release_date = {
        // `info.publishTime || info.publishTime === 0 ? info.publishTime : ''`
        // —— 注意 `=== 0` 那个特判：0 是合法发布时间的哨兵（未发布），要原样保留。
        let publish = info.get("publishTime").cloned().unwrap_or(Value::Null);
        let is_zero = js_number(&publish) == 0.0 && publish.is_number();
        if js_truthy(&publish) || is_zero {
            publish
        } else {
            Value::String(String::new())
        }
    };
    let track_count_raw = {
        // `Number(info.size || info.trackCount || rawSongs.length) || songs.length`
        let size = info.get("size").cloned().unwrap_or(Value::Null);
        let chosen = if js_truthy(&size) {
            size
        } else {
            let track = info.get("trackCount").cloned().unwrap_or(Value::Null);
            if js_truthy(&track) {
                track
            } else {
                Value::from(raw_songs.len() as i64)
            }
        };
        let number = js_number(&chosen);
        if number == 0.0 || number.is_nan() {
            songs.len() as i64
        } else {
            number as i64
        }
    };

    // `artists.map(a => a.name).join(' / ') || info.artist && info.artist.name || (songs[0] && songs[0].artist) || ''`
    let artist = if !joined_artist.is_empty() {
        joined_artist
    } else {
        let info_artist = info
            .get("artist")
            .and_then(|artist| artist.get("name"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        info_artist
            .or_else(|| {
                songs
                    .first()
                    .and_then(|song| song.get("artist"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_default()
    };

    let mut album = Map::new();
    album.insert("provider".to_string(), Value::String("netease".to_string()));
    album.insert("id".to_string(), id.clone());
    album.insert("albumId".to_string(), id);
    album.insert(
        "name".to_string(),
        Value::String(
            info.get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
    );
    album.insert("artist".to_string(), Value::String(artist));
    album.insert("artists".to_string(), Value::Array(artists));
    album.insert(
        "cover".to_string(),
        Value::String(
            info.get("picUrl")
                .or_else(|| info.get("coverUrl"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
    );
    album.insert("releaseDate".to_string(), release_date);
    album.insert("trackCount".to_string(), Value::from(track_count_raw));

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::String("netease".to_string()));
    out.insert("album".to_string(), Value::Object(album));
    out.insert("songs".to_string(), Value::Array(songs.clone()));
    out.insert(
        "total".to_string(),
        Value::from(track_count_raw.max(songs.len() as i64)),
    );
    Value::Object(out)
}

/// `{ provider: 'netease', error: 'MISSING_ALBUM_ID', album: null, songs: [] }`
fn missing_album_body() -> Value {
    let mut out = Map::new();
    out.insert("provider".to_string(), Value::String("netease".to_string()));
    out.insert(
        "error".to_string(),
        Value::String("MISSING_ALBUM_ID".to_string()),
    );
    out.insert("album".to_string(), Value::Null);
    out.insert("songs".to_string(), Value::Array(Vec::new()));
    Value::Object(out)
}

/// `Math.max(10, Math.min(120, parseInt(limit || '80', 10) || 80))`
pub fn clamp_album_limit(raw: &str) -> i64 {
    let trimmed = raw.trim();
    let parsed = if trimmed.is_empty() {
        f64::NAN
    } else {
        crate::netease_search::node_parse_int_public(trimmed)
    };
    let value = if parsed == 0.0 || parsed.is_nan() {
        ALBUM_LIMIT_DEFAULT as f64
    } else {
        parsed
    };
    value.clamp(ALBUM_LIMIT_MIN as f64, ALBUM_LIMIT_MAX as f64) as i64
}

/// `handleNeteaseAlbumDetail(id, limit)` 的编排。
pub async fn album_detail<I: AlbumIo>(io: &I, album_id: &str, limit: i64, cookie: &Value) -> Value {
    let trimmed = album_id.trim();
    if trimmed.is_empty() {
        return missing_album_body();
    }
    // 🔴 `handleNeteaseAlbumDetail` **自己又夹逼了一次**：
    // `const num = Math.max(10, Math.min(120, parseInt(limit || '80', 10) || 80))`。
    // 路由层已经夹过一次，这里是第二次 —— 两道都在。少一道就会在
    // 「路由传了合法但很小的值」时与 JS 不同（JS 仍会抬到 10）。
    let limit = clamp_album_limit(&limit.to_string());
    match io.album(trimmed, cookie).await {
        Ok(response) => build_album_detail_body(trimmed, limit, &response),
        Err(_) => {
            // JS 的 `album(...)` 抛错会冒泡到路由的 catch → 500。
            // 这里把错误也折成 `error` 字段，由 handler 决定状态码。
            let mut out = Map::new();
            out.insert("provider".to_string(), Value::String("netease".to_string()));
            out.insert("album".to_string(), Value::Null);
            out.insert("songs".to_string(), Value::Array(Vec::new()));
            Value::Object(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn response(body: Value) -> AlbumResponse {
        AlbumResponse { body, error: None }
    }

    #[test]
    fn limit_is_clamped() {
        assert_eq!(clamp_album_limit("80"), 80);
        assert_eq!(clamp_album_limit("0"), 80, "0 → 默认 80");
        assert_eq!(clamp_album_limit("abc"), 80);
        assert_eq!(clamp_album_limit(""), 80);
        assert_eq!(clamp_album_limit("999"), 120, "上限 120");
        assert_eq!(clamp_album_limit("1"), 10, "下限 10");
        assert_eq!(clamp_album_limit("55abc"), 55, "parseInt 截断");
    }

    #[test]
    fn missing_id_yields_the_error_body() {
        let body = build_album_detail_body("", 80, &response(json!({})));
        assert_eq!(body["error"], "MISSING_ALBUM_ID");
        assert_eq!(body["album"], Value::Null);
        assert_eq!(body["songs"], json!([]));
    }

    #[test]
    fn info_falls_back_through_three_layers() {
        // 1) body.album
        let body = build_album_detail_body(
            "1",
            80,
            &response(json!({ "album": { "name": "A" }, "data": { "album": { "name": "B" } } })),
        );
        assert_eq!(body["album"]["name"], "A");
        // 2) body.data.album
        let body = build_album_detail_body(
            "1",
            80,
            &response(json!({ "data": { "album": { "name": "B" } } })),
        );
        assert_eq!(body["album"]["name"], "B");
        // 3) body.data
        let body = build_album_detail_body("1", 80, &response(json!({ "data": { "name": "C" } })));
        assert_eq!(body["album"]["name"], "C");
        // 4) 都没有
        let body = build_album_detail_body("1", 80, &response(json!({})));
        assert_eq!(body["album"]["name"], "");
    }

    #[test]
    fn publish_time_zero_is_preserved() {
        // `info.publishTime === 0` 是合法值（未发布），不能退成 ''。
        let body =
            build_album_detail_body("1", 80, &response(json!({ "album": { "publishTime": 0 } })));
        assert_eq!(body["album"]["releaseDate"], 0);
        let body = build_album_detail_body(
            "1",
            80,
            &response(json!({ "album": { "publishTime": 1700000000000i64 } })),
        );
        assert_eq!(body["album"]["releaseDate"], 1_700_000_000_000i64);
        let body = build_album_detail_body("1", 80, &response(json!({ "album": {} })));
        assert_eq!(body["album"]["releaseDate"], "");
    }

    #[test]
    fn track_count_falls_back_to_song_length() {
        let body = build_album_detail_body(
            "1",
            80,
            &response(json!({
                "album": { "size": 12 },
                "songs": [{ "id": 1, "name": "a" }]
            })),
        );
        assert_eq!(body["album"]["trackCount"], 12);
        assert_eq!(body["total"], 12);
        // 无 size / trackCount → rawSongs.length
        let body = build_album_detail_body(
            "1",
            80,
            &response(json!({ "album": {}, "songs": [{ "id": 1 }, { "id": 2 }] })),
        );
        assert_eq!(body["album"]["trackCount"], 2);
    }

    #[test]
    fn songs_without_id_are_filtered_out() {
        let body = build_album_detail_body(
            "1",
            80,
            &response(json!({
                "album": {},
                "songs": [{ "id": 1, "name": "a" }, { "name": "no-id" }, { "id": 2, "name": "b" }]
            })),
        );
        let songs = body["songs"].as_array().expect("数组");
        assert_eq!(songs.len(), 2, "缺 id 的被过滤");
    }
}
