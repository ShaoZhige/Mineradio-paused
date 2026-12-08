//! `/api/qq/search`（QQ 音乐搜索）的编排。
//!
//! 三段上游，各走各的通道：
//!
//! | 步骤 | 通道 | 说明 |
//! |---|---|---|
//! | `qqFullSongSearch` | `POST u.y.qq.com/cgi-bin/musics.fcg?sign=…` | 手机端搜索接口，body 全量 JSON，签名见 [`crate::qq_common::qq_search_sign`] |
//! | `qqSmartboxSearch` | `GET c.y.qq.com/…/smartbox_new.fcg` | 只在「全量搜索空结果**且** `offset === 0`」时兜底 |
//! | `qqSongDetail` | `POST u.y.qq.com/cgi-bin/musicu.fcg` | 每首一次，**并发**（`Promise.all`），失败保底原 item |
//!
//! ## 四个容易写错的地方
//!
//! 1. **三次 clamp 不一样**：路由层 `Math.max(4, Math.min(30, …))`、`handleQQSearch`
//!    与 `qqFullSongSearch` 各再 `Math.max(1, Math.min(30, …))`。这一层只照抄后两层。
//! 2. **只有 `qqFullSongSearch` 的失败被吞**（`catch` → `base = []`）。`qqSmartboxSearch`
//!    抛错**会直达路由**（500），`qqSongDetail` 的失败才逐个吞。
//! 3. **smartbox 的兜底条件带 `offset === 0`** —— 翻页后空结果不再兜底，否则第 2 页
//!    永远回第 1 页的内容。
//! 4. **`requestJson` 不剥 JSONP，`parseJSONText` 剥**：全量搜索走 `requestJson`
//!    （严格 `JSON.parse`），smartbox 与 detail 走 `qqMusicRequest` → `parseJSONText`。
//!    上游回 `callback({...})` 时，前者抛「Invalid JSON」→ 被吞成空结果，后者正常解析。
//!
//! 全程**匿名**：三段都不带 cookie（`handleQQSearch` 没有 cookie 入参）。
//!
//! 录制见 `scripts/record-qq-search.js`，回放见 `tests/qq_search_recorded.rs`。

use std::collections::HashSet;

use futures_util::future::join_all;
use serde_json::{json, Value};
use url::form_urlencoded;

use crate::js::{js_number, js_string, js_truthy};
use crate::qq_common::{map_qq_smart_song, map_qq_track, qq_search_sign};
use crate::qq_login::parse_json_text;

/// smartbox 兜底搜索的地址。
pub const QQ_SMARTBOX_URL: &str = "https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg";
/// 歌曲详情（`qqMusicRequest`）的地址。
pub const QQ_MUSICU_URL: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";
/// 手机端全量搜索的地址（要拼 `?sign=`）。
pub const QQ_SEARCH_URL: &str = "https://u.y.qq.com/cgi-bin/musics.fcg";
/// `QQ_HEADERS.Referer`。
pub const QQ_REFERER: &str = "https://y.qq.com/";
/// 全量搜索自己的 UA（与 `QQ_HEADERS` 的桌面 UA 不同）。
pub const QQ_SEARCH_UA: &str = "QQMusic 14090508(android 12)";

/// 全量搜索 `comm` 里的固定字段（顺序即 `JSON.stringify` 的键序，签名吃这个）。
const CONTENTS_COMM: [(&str, &str); 17] = [
    ("cv", "14090508"),
    ("v", "14090508"),
    ("tmeAppID", "qqmusic"),
    ("phonetype", "EBG-AN10"),
    ("os_ver", "12"),
    ("OpenUDID", "0"),
    ("QIMEI36", "0"),
    ("udid", "0"),
    ("chid", "0"),
    ("aid", "0"),
    ("oaid", "0"),
    ("taid", "0"),
    ("tid", "0"),
    ("wid", "0"),
    ("uid", "0"),
    ("sid", "0"),
    ("modeSwitch", "6"),
];

/// 出网原语：**只发请求、只回文本**，解析留给编排层。
///
/// 这样拆是刻意的：三段上游的解析规则不一样 —— 全量搜索走 `requestJson`
/// （严格 `JSON.parse`，上游回 JSONP 就抛），smartbox 与 detail 走 `qqMusicRequest`
/// → `parseJSONText`（剥 `callback(...)`）。解析留在编排层，这条不对称才看得见。
///
/// `Err` 对应 JS 的 reject：JS 的 `requestText` 在 `statusCode >= 400` 时抛
/// `HTTP <status>`，所以实现也应当把非 2xx 变成 `Err("HTTP 502")` 这类文本。
///
/// 三段上游**都不带 cookie**，所以 trait 里没有 cookie 参数 —— 与 JS 的
/// `handleQQSearch(keywords, limit, offset)` 一致（它连 cookie 都不收）。
#[allow(async_fn_in_trait)]
pub trait QqSearchIo {
    /// `requestText(url, { headers })`：GET 文本。
    async fn get_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
    ) -> Result<String, String>;

    /// `requestText(url, { method: 'POST', headers }, body)`：POST 一段文本，回原文。
    async fn post_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
        body: &str,
    ) -> Result<String, String>;
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// `a.b || a.c || …`：第一个真值。
fn chain<'a>(source: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
}

/// `Math.max(min, Math.min(max, Number(value) || fallback))`。
///
/// `Number('')` 是 `0`、`Number('abc')` 是 `NaN` —— 两者都落 `fallback`，
/// 这也是 JS 那串 `|| 12` 的实际效果。
fn clamp(value: &Value, min: i64, max: i64, fallback: i64) -> i64 {
    let number = js_number(value);
    let number = if number.is_finite() && number != 0.0 {
        number
    } else {
        fallback as f64
    };
    (number.max(min as f64).min(max as f64)) as i64
}

/// 全量搜索的请求体（键序即签名输入，**不要**重排）。
pub fn search_payload(keywords: &str, limit: i64, offset: i64, search_id: &str) -> Value {
    let page_number = offset / limit + 1;
    let mut comm = serde_json::Map::new();
    comm.insert("ct".to_string(), Value::from("11"));
    for (key, value) in CONTENTS_COMM {
        comm.insert(key.to_string(), Value::from(value));
    }
    comm.insert("teenMode".to_string(), Value::from("0"));
    comm.insert("ui_mode".to_string(), Value::from("2"));
    comm.insert("nettype".to_string(), Value::from("1020"));

    let param = json!({
        "search_type": 0,
        "searchid": search_id,
        "query": keywords,
        "page_num": page_number,
        "num_per_page": limit,
        "highlight": 0,
        "nqc_flag": 0,
        "multi_zhida": 0,
        "cat": 2,
        "grp": 1,
        "sin": offset,
        "sem": 0,
    });

    json!({
        "comm": Value::Object(comm),
        "req": {
            "module": "music.search.SearchCgiService",
            "method": "DoSearchForQQMusicMobile",
            "param": param,
        },
    })
}

/// `qqFullSongSearch(keywords, limit, offset)`。
///
/// 抛错由 [`handle_qq_search`] 吞掉（JS 里是 `try/catch` + `console.warn`）。
pub async fn qq_full_song_search<I: QqSearchIo>(
    io: &I,
    keywords: &str,
    limit: i64,
    offset: i64,
    search_id: &str,
) -> Result<Vec<Value>, String> {
    let limit = clamp(&Value::from(limit), 1, 30, 12);
    let offset = clamp(&Value::from(offset), 0, i64::MAX, 0);
    let payload = search_payload(keywords, limit, offset, search_id);
    let body_text = serde_json::to_string(&payload).unwrap_or_else(|_| "null".to_string());
    let url = format!("{QQ_SEARCH_URL}?sign={}", qq_search_sign(&body_text));
    let headers = vec![
        ("User-Agent", QQ_SEARCH_UA.to_string()),
        ("Content-Type", "application/json".to_string()),
        (
            "Content-Length",
            // `Buffer.byteLength(bodyText)` —— 字节数，不是字符数。
            format!("{}", body_text.len()),
        ),
    ];
    let text = io.post_text(&url, &headers, &body_text).await?;
    // `requestJson` 的 `JSON.parse(text)`：**不**剥 JSONP，失败抛
    // `Invalid JSON from <带 sign 的完整 URL>`（这条会被上层吞成空结果）。
    let json: Value =
        serde_json::from_str(&text).map_err(|_| format!("Invalid JSON from {url}"))?;

    let data = field(&json, "req").and_then(|req| field(req, "data"));
    let Some(data) = data else {
        return Ok(Vec::new());
    };
    // `data && (data.body || data)`
    let body = chain(data, &["body"]).unwrap_or(data);
    // `body.item_song || body.song && body.song.list || body.list`
    let items = chain(body, &["item_song"])
        .or_else(|| {
            field(body, "song")
                .and_then(|song| field(song, "list"))
                .filter(|list| js_truthy(list))
        })
        .or_else(|| chain(body, &["list"]));
    let Some(items) = items.and_then(|items| items.as_array()) else {
        return Ok(Vec::new());
    };

    let songs: Vec<Value> = items
        .iter()
        .map(|item| {
            // `item.track_info || item.songInfo || item.songinfo || item.song || item`
            let track =
                chain(item, &["track_info", "songInfo", "songinfo", "song"]).unwrap_or(item);
            map_qq_track(track, &json!({}))
        })
        // `song && song.name && (song.mid || song.id)`
        .filter(|song| js_truthy(field(song, "name").unwrap_or(&Value::Null)))
        .filter(|song| chain(song, &["mid", "id"]).is_some_and(js_truthy))
        .collect();
    Ok(songs)
}

/// smartbox 的 URL（`new URL(…)+12 个 searchParams.set` 的 `toString()`）。
///
/// 参数**顺序即 URL**，回放逐字比对；编码用 `application/x-www-form-urlencoded`
/// 序列化（空格 → `+`，非 ASCII → UTF-8 百分号），与 `URLSearchParams` 一致。
pub fn smartbox_url(keywords: &str) -> String {
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("format", "json");
    serializer.append_pair("key", keywords);
    serializer.append_pair("g_tk", "5381");
    serializer.append_pair("loginUin", "0");
    serializer.append_pair("hostUin", "0");
    serializer.append_pair("inCharset", "utf8");
    serializer.append_pair("outCharset", "utf-8");
    serializer.append_pair("notice", "0");
    serializer.append_pair("platform", "yqq.json");
    serializer.append_pair("needNewCode", "0");
    format!("{QQ_SMARTBOX_URL}?{}", serializer.finish())
}

/// `qqSmartboxSearch(keywords, limit)`。
pub async fn qq_smartbox_search<I: QqSearchIo>(
    io: &I,
    keywords: &str,
    limit: i64,
) -> Result<Vec<Value>, String> {
    let headers = vec![
        ("Referer", QQ_REFERER.to_string()),
        (
            "User-Agent",
            mineradio_http::ua::DESKTOP_CHROME_UA.to_string(),
        ),
    ];
    let text = io.get_text(&smartbox_url(keywords), &headers).await?;
    let json = parse_json_text(&text)?;
    let items = field(&json, "data")
        .and_then(|data| field(data, "song"))
        .and_then(|song| field(song, "itemlist"))
        .and_then(|list| list.as_array())
        .cloned()
        .unwrap_or_default();
    // `Math.max(1, Math.min(limit || 6, 10))` —— 注意 `|| 6`，0 也落 6。
    let take = clamp(&Value::from(limit), 1, 10, 6) as usize;
    Ok(items.iter().take(take).map(map_qq_smart_song).collect())
}

/// `qqSongDetail(mid, fallback)`：取不到就原样回 fallback（不抛）。
pub async fn qq_song_detail<I: QqSearchIo>(
    io: &I,
    mid: &str,
    fallback: Value,
) -> Result<Value, String> {
    if mid.is_empty() {
        return Ok(fallback);
    }
    let payload = json!({
        "comm": { "ct": 24, "cv": 0 },
        "songinfo": {
            "module": "music.pf_song_detail_svr",
            "method": "get_song_detail_yqq",
            "param": { "song_mid": mid },
        },
    });
    let body_text = serde_json::to_string(&payload).unwrap_or_else(|_| "null".to_string());
    let headers = vec![
        ("Referer", QQ_REFERER.to_string()),
        (
            "User-Agent",
            mineradio_http::ua::DESKTOP_CHROME_UA.to_string(),
        ),
        ("Content-Type", "application/json;charset=UTF-8".to_string()),
        ("Content-Length", format!("{}", body_text.len())),
    ];
    let text = io.post_text(QQ_MUSICU_URL, &headers, &body_text).await?;
    // `qqMusicRequest` → `parseJSONText`：这里**剥** JSONP（与全量搜索相反）。
    let json = parse_json_text(&text)?;
    let track = field(&json, "songinfo")
        .and_then(|songinfo| field(songinfo, "data"))
        .and_then(|data| field(data, "track_info"));
    Ok(match track {
        Some(track) => map_qq_track(track, &fallback),
        // `mapQQTrack(undefined, fallback)` —— JS 里 `track = track || {}`，
        // 于是 fallback 全部顶上（mid / name / artist 都从它来）。
        None => map_qq_track(&json!({}), &fallback),
    })
}

/// 去重键：`song.mid || song.id || (song.name + '|' + song.artist)`。
///
/// 三者都假 → `null` → 丢弃（[`handle_qq_search`] 里 `!key` 那一句）。
fn dedupe_key(song: &Value) -> Option<String> {
    if let Some(mid) = chain(song, &["mid", "id"]) {
        return Some(js_string(mid));
    }
    let name = field(song, "name").map(js_string).unwrap_or_default();
    let artist = field(song, "artist").map(js_string).unwrap_or_default();
    // JS 是 `'' + '|' + ''` = `'|'`，truthy —— 所以这里不能因为 name 空就返回 None。
    Some(format!("{name}|{artist}"))
}

/// `handleQQSearch(keywords, limit, offset)`。
///
/// `search_id` 对应 JS 里的 `String(Date.now()) + String(Math.random()).slice(2, 8)`；
/// 录制与回放都要钉死，否则签名每次都变（fixture 也会漂）。
pub async fn handle_qq_search<I: QqSearchIo>(
    io: &I,
    keywords: &str,
    limit: i64,
    offset: i64,
    search_id: &str,
) -> Result<Vec<Value>, String> {
    let keywords = keywords.trim();
    if keywords.is_empty() {
        return Ok(Vec::new());
    }
    let limit = clamp(&Value::from(limit), 1, 30, 12);
    let offset = clamp(&Value::from(offset), 0, i64::MAX, 0);

    // `try { base = await qqFullSongSearch(...) } catch { base = [] }` —— 只有这一条被吞。
    let mut base = qq_full_song_search(io, keywords, limit, offset, search_id)
        .await
        .unwrap_or_default();
    if base.is_empty() && offset == 0 {
        // 🔴 这条**不**吞错：JS 里它就在 try 之外，抛错直达路由。
        base = qq_smartbox_search(io, keywords, limit).await?;
    }

    // `await Promise.all(base.map(...))`：并发，逐个失败保底 item。
    let detailed = join_all(base.into_iter().map(|item| {
        let mid = field(&item, "mid").map(js_string).unwrap_or_default();
        async move {
            match qq_song_detail(io, &mid, item.clone()).await {
                Ok(song) => song,
                Err(_) => item,
            }
        }
    }))
    .await;

    let mut seen = HashSet::new();
    Ok(detailed
        .into_iter()
        .filter(|song| {
            let Some(key) = dedupe_key(song) else {
                return false;
            };
            if !seen.insert(key) {
                return false;
            }
            // `return !!song.name;`
            js_truthy(field(song, "name").unwrap_or(&Value::Null))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_payload_keeps_the_signed_key_order() {
        let payload = search_payload("周杰伦", 12, 24, "1700000000000123456");
        let text = serde_json::to_string(&payload).unwrap();
        assert!(text.starts_with(r#"{"comm":{"ct":"11","cv":"14090508","v":"14090508""#));
        // 顺序敏感：`searchid` 在 `query` 之前、`page_num` 在 `num_per_page` 之前。
        assert!(text.contains(
            r#""searchid":"1700000000000123456","query":"周杰伦","page_num":3,"num_per_page":12"#
        ));
        assert!(text.ends_with(r#""sin":24,"sem":0}}}"#));
    }

    #[test]
    fn page_number_is_floor_div_plus_one() {
        let payload = search_payload("a", 10, 25, "id");
        assert_eq!(payload["req"]["param"]["page_num"], serde_json::json!(3));
        let payload = search_payload("a", 10, 0, "id");
        assert_eq!(payload["req"]["param"]["page_num"], serde_json::json!(1));
    }

    #[test]
    fn smartbox_url_encodes_like_url_search_params() {
        let url = smartbox_url("周杰伦 七里香");
        assert!(url
            .starts_with("https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg?format=json&key="));
        // 空格是 `+`（form-urlencoded），中文是 UTF-8 百分号。
        assert!(url.contains("key=%E5%91%A8%E6%9D%B0%E4%BC%A6+%E4%B8%83%E9%87%8C%E9%A6%99&"));
        assert!(url.ends_with("&platform=yqq.json&needNewCode=0"));
    }

    #[test]
    fn clamp_mirrors_the_js_or_fallback() {
        // 0 与 NaN 都落 fallback（`Number(x) || 12`）。
        assert_eq!(clamp(&json!(0), 1, 30, 12), 12);
        assert_eq!(clamp(&json!("abc"), 1, 30, 12), 12);
        assert_eq!(clamp(&json!(99), 1, 30, 12), 30);
        assert_eq!(clamp(&json!(-3), 1, 30, 12), 1);
        // smartbox 的 fallback 是 6，且上限 10。
        assert_eq!(clamp(&json!(0), 1, 10, 6), 6);
        assert_eq!(clamp(&json!(12), 1, 10, 6), 10);
    }

    #[test]
    fn dedupe_key_falls_back_to_name_and_artist() {
        let song = json!({ "mid": "", "id": "", "name": "歌", "artist": "人" });
        assert_eq!(dedupe_key(&song), Some("歌|人".to_string()));
        let song = json!({ "mid": "003", "id": "003", "name": "歌", "artist": "人" });
        assert_eq!(dedupe_key(&song), Some("003".to_string()));
    }
}
