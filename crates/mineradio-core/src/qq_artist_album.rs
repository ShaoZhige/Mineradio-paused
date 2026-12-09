//! `/api/qq/album/detail` 与 `/api/qq/artist/detail` 的编排。
//!
//! 两个都是国内站旧接口，和搜索一样**匿名**，但不走签名：
//!
//! | 路由 | 通道 | 说明 |
//! |---|---|---|
//! | 专辑详情 | `GET c.y.qq.com/v8/fcg-bin/fcg_v8_album_info_cp.fcg` | 旧 `fcg` 接口，会回 JSONP |
//! | 歌手详情 | `POST u.y.qq.com/cgi-bin/musicu.fcg` | `music.web_singer_info_svr.get_singer_detail_info` |
//!
//! ## 容易写错的点
//!
//! 1. **两次 clamp 不同**：路由层先 `Math.max(10, Math.min(80/120, …))`，本层再夹一次
//!    （专辑 10…120、歌手 10…80）。少一次就会出现「核心层单测过、路由层差一档」。
//! 2. **专辑歌曲的封面/专辑 mid 是补出来的**：`mapQQPlaylistTrack` 之后，缺 `cover`
//!    补 `qqAlbumCover(albumMid)`、缺 `albumMid` 补传入的 `albumMid`。
//! 3. **歌手的错误在 `singer.code`** 上，不在顶层 `code`；错误文案优先级是
//!    `message → msg → code → 'QQ_ARTIST_DETAIL_FAILED'`。
//! 4. **歌手歌曲三种形状**：`track_info` / `songInfo` / `songinfo` / `song`，逐层兜底。
//!    空对象映射出来的歌曲没有 `name`，会被过滤。
//!
//! 录制见 `scripts/record-qq-playlist.js`（与歌单共用一份），回放见
//! `tests/qq_artist_album_recorded.rs`。

use serde_json::{json, Value};

use crate::js::{js_number, js_string, js_truthy};
use crate::qq_common::{map_qq_playlist_track, map_qq_track, qq_album_cover, qq_singer_avatar};

/// 专辑详情的地址（旧 `fcg_v8`）。
pub const QQ_ALBUM_DETAIL_URL: &str = "https://c.y.qq.com/v8/fcg-bin/fcg_v8_album_info_cp.fcg";

/// 出网原语：老 fcg 接口走 `get_json`，歌手详情走 `musicu`。
#[allow(async_fn_in_trait)]
pub trait QqArtistAlbumIo {
    /// `qqGetJSON(url, params, { headers: { Referer } })`。
    async fn get_json(
        &self,
        url: &str,
        params: &[(&str, String)],
        referer: &str,
    ) -> Result<Value, String>;

    /// `qqMusicRequest(payload, { cookie: true })`。
    async fn musicu(&self, payload: &Value, cookie: bool) -> Result<Value, String>;
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// `a.b || a.c || …`：第一个真值。
fn chain<'a>(source: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
}

fn array(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// `parseInt(v, 10) || fallback`，再 `Math.max(min, Math.min(max, …))`。
fn clamp_int(value: &Value, min: i64, max: i64, fallback: i64) -> i64 {
    let raw = match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN).trunc(),
        Value::String(text) => {
            let trimmed = text.trim_start();
            let mut chars = trimmed.chars().peekable();
            let mut sign = 1.0;
            if let Some(&first) = chars.peek() {
                if first == '+' || first == '-' {
                    if first == '-' {
                        sign = -1.0;
                    }
                    chars.next();
                }
            }
            let mut digits = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_ascii_digit() {
                    digits.push(ch);
                    chars.next();
                } else {
                    break;
                }
            }
            if digits.is_empty() {
                f64::NAN
            } else {
                sign * digits.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    };
    let number = if raw.is_finite() && raw != 0.0 {
        raw
    } else {
        fallback as f64
    };
    (number.max(min as f64).min(max as f64)) as i64
}

fn number_or_zero(value: Option<&Value>) -> f64 {
    value.map(js_number).filter(|n| *n != 0.0).unwrap_or(0.0)
}

/// JS 的 `x || ''`：真值原样保留（数字 / 字符串），假值换成空串。
fn value_or_empty_string(value: Option<&Value>) -> Value {
    match value {
        Some(item) if js_truthy(item) => item.clone(),
        _ => Value::String(String::new()),
    }
}

fn song_name_ok(song: &Value) -> bool {
    let name = field(song, "name").map(js_truthy).unwrap_or(false);
    let id_ok = chain(song, &["mid", "id"]).is_some();
    name && id_ok
}

/// `handleQQAlbumDetail(mid, limit)`。
///
/// 缺 `mid` 时返回 `error: 'MISSING_ALBUM_MID'` 的 200 体（路由层自己会先回 400）。
pub async fn handle_qq_album_detail<I: QqArtistAlbumIo>(
    io: &I,
    mid: &str,
    limit: &Value,
) -> Result<Value, String> {
    let album_mid = mid.trim();
    let num = clamp_int(limit, 10, 120, 80);
    if album_mid.is_empty() {
        return Ok(json!({
            "provider": "qq",
            "error": "MISSING_ALBUM_MID",
            "album": null,
            "songs": [],
        }));
    }
    let params: Vec<(&str, String)> = vec![
        ("albummid", album_mid.to_string()),
        ("g_tk", "5381".to_string()),
        ("loginUin", "0".to_string()),
        ("hostUin", "0".to_string()),
        ("format", "json".to_string()),
        ("inCharset", "utf8".to_string()),
        ("outCharset", "utf-8".to_string()),
        ("notice", "0".to_string()),
        ("platform", "yqq.json".to_string()),
        ("needNewCode", "0".to_string()),
    ];
    let referer = format!(
        "https://y.qq.com/n/ryqq/albumDetail/{}",
        crate::js::encode_uri_component(album_mid)
    );
    let body = io.get_json(QQ_ALBUM_DETAIL_URL, &params, &referer).await?;
    let data = field(&body, "data").cloned().unwrap_or_else(|| json!({}));
    let raw_songs: Vec<Value> = {
        let list = array(field(&data, "list"));
        if !list.is_empty() || field(&data, "list").is_some() {
            list.to_vec()
        } else {
            array(field(&data, "songlist")).to_vec()
        }
    };
    let fallback_album_name = chain(&data, &["name", "title", "albumname"])
        .map(js_string)
        .unwrap_or_default();
    let songs: Vec<Value> = raw_songs
        .iter()
        .take(num as usize)
        .map(|raw| {
            // `Object.assign({}, raw, { albummid: raw.albummid || albumMid, albumname: raw.albumname || … })`
            let album_mid_value = chain(raw, &["albummid"])
                .map(js_string)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| album_mid.to_string());
            let album_name = chain(raw, &["albumname"])
                .map(js_string)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| fallback_album_name.clone());
            let mut merged = raw.clone();
            if let Value::Object(ref mut map) = merged {
                map.insert("albummid".to_string(), Value::String(album_mid_value));
                map.insert("albumname".to_string(), Value::String(album_name));
            }
            let mut song = map_qq_playlist_track(&merged);
            if let Value::Object(ref mut map) = song {
                let cover_empty = map
                    .get("cover")
                    .map(|cover| js_string(cover).is_empty())
                    .unwrap_or(true);
                if cover_empty {
                    map.insert(
                        "cover".to_string(),
                        Value::String(qq_album_cover(
                            &Value::String(album_mid.to_string()),
                            &json!(300),
                        )),
                    );
                }
                let album_mid_empty = map
                    .get("albumMid")
                    .map(|mid| js_string(mid).is_empty())
                    .unwrap_or(true);
                if album_mid_empty {
                    map.insert("albumMid".to_string(), Value::String(album_mid.to_string()));
                }
            }
            song
        })
        .filter(song_name_ok)
        .collect();
    let singer_name = chain(&data, &["singername", "singerName", "singer_name"])
        .map(js_string)
        .or_else(|| {
            songs
                .first()
                .and_then(|song| field(song, "artist"))
                .map(js_string)
        })
        .unwrap_or_default();
    let track_count = {
        let hint = number_or_zero(chain(&data, &["total_song_num", "total", "songnum"]));
        if hint != 0.0 {
            hint
        } else if !raw_songs.is_empty() {
            raw_songs.len() as f64
        } else {
            songs.len() as f64
        }
    };
    let album = json!({
        "provider": "qq",
        "mid": album_mid,
        "albumMid": album_mid,
        "id": value_or_empty_string(chain(&data, &["id", "albumid"])),
        "name": chain(&data, &["name", "title", "albumname"]).map(js_string).unwrap_or_default(),
        "artist": singer_name,
        "cover": qq_album_cover(&Value::String(album_mid.to_string()), &json!(300)),
        "releaseDate": chain(&data, &["aDate", "publictime", "pub_time"]).map(js_string).unwrap_or_default(),
        "trackCount": crate::js::json_number(track_count),
    });
    Ok(json!({
        "provider": "qq",
        "album": album,
        "songs": songs,
        "total": crate::js::json_number(track_count),
    }))
}

/// `handleQQArtistDetail(mid, limit)`。
pub async fn handle_qq_artist_detail<I: QqArtistAlbumIo>(
    io: &I,
    mid: &str,
    limit: &Value,
) -> Result<Value, String> {
    let singer_mid = mid.trim();
    let num = clamp_int(limit, 10, 80, 36);
    if singer_mid.is_empty() {
        return Ok(json!({
            "provider": "qq",
            "error": "MISSING_SINGER_MID",
            "artist": null,
            "songs": [],
        }));
    }
    let payload = json!({
        "comm": { "ct": 24, "cv": 0 },
        "singer": {
            "module": "music.web_singer_info_svr",
            "method": "get_singer_detail_info",
            "param": { "sort": 5, "singermid": singer_mid, "sin": 0, "num": num },
        },
    });
    let body = io.musicu(&payload, true).await?;
    let block = field(&body, "singer");
    let block_code = block
        .and_then(|block| field(block, "code"))
        .map(js_number)
        .unwrap_or(0.0);
    if block.is_none() || block_code != 0.0 {
        let error = block
            .and_then(|block| chain(block, &["message", "msg", "code"]))
            .map(js_string)
            .unwrap_or_else(|| "QQ_ARTIST_DETAIL_FAILED".to_string());
        return Ok(json!({
            "provider": "qq",
            "error": error,
            "artist": null,
            "songs": [],
        }));
    }
    let data = block
        .and_then(|block| field(block, "data"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let info = chain(&data, &["singer_info", "singerInfo"])
        .cloned()
        .unwrap_or_else(|| json!({}));
    let raw_songs = array(field(&data, "songlist"));
    let songs: Vec<Value> = raw_songs
        .iter()
        .map(|raw| {
            let track = chain(raw, &["track_info", "songInfo", "songinfo", "song"])
                .cloned()
                .unwrap_or_else(|| raw.clone());
            let track = if field(&track, "name").is_some() || field(&track, "mid").is_some() {
                track
            } else {
                raw.clone()
            };
            map_qq_track(&track, &json!({}))
        })
        .filter(song_name_ok)
        .collect();
    let matched_song_artist = songs
        .first()
        .and_then(|song| field(song, "artists"))
        .and_then(Value::as_array)
        .and_then(|artists| {
            artists.iter().find(|artist| {
                field(artist, "mid")
                    .map(|mid| js_string(mid) == singer_mid)
                    .unwrap_or(false)
            })
        })
        .and_then(|artist| field(artist, "name"))
        .map(js_string);
    let artist_mid = chain(&info, &["mid"])
        .map(js_string)
        .unwrap_or_else(|| singer_mid.to_string());
    let artist_name = chain(&info, &["name", "title"])
        .map(js_string)
        .or(matched_song_artist)
        .unwrap_or_default();
    let total_song = {
        let hint = number_or_zero(chain(&data, &["total_song", "song_count"]));
        if hint != 0.0 {
            hint
        } else {
            songs.len() as f64
        }
    };
    let avatar = chain(&info, &["pic", "avatar"])
        .map(js_string)
        .unwrap_or_else(|| qq_singer_avatar(&Value::String(artist_mid.clone()), &json!(300)));
    let artist = json!({
        "provider": "qq",
        "id": value_or_empty_string(field(&info, "id")),
        "mid": artist_mid,
        "name": artist_name,
        "avatar": avatar,
        "fans": crate::js::json_number(number_or_zero(field(&info, "fans"))),
        "musicSize": crate::js::json_number(total_song),
        "albumSize": crate::js::json_number(number_or_zero(field(&data, "total_album"))),
        "mvSize": crate::js::json_number(number_or_zero(field(&data, "total_mv"))),
    });
    Ok(json!({
        "provider": "qq",
        "artist": artist,
        "total": crate::js::json_number(total_song),
        "songs": songs,
    }))
}
