//! `/api/song/like` 与 `/api/song/like/check`（网易云红心）。
//!
//! 两条路由共用一套上游：
//!
//! | 上游 | URI | 加密 | 谁在用 |
//! |---|---|---|---|
//! | `like` | `/api/radio/like` | **weapi** | `/api/song/like` |
//! | `song_like_check` | `/api/song/like/check` | **eapi** | `/api/song/like/check` 首选 |
//! | `likelist` | `/api/song/like/get` | **eapi** | `/api/song/like/check` 兜底 |
//!
//! ## 三个容易搬错的点
//!
//! 1. **加密方式不是统一的**。`module/like.js` 写的是 `createOption(query, 'weapi')`，
//!    而 `song_like_check.js` / `likelist.js` 只写 `createOption(query)` ——
//!    `APP_CONF.encrypt` 是 `true`，所以后两条**落在 eapi**。跟 `/api/logout` 同一个坑。
//! 2. **`check` 有「逐 id 问」和「拉全表」两条路**。先 `song_like_check` 直接问；
//!    只要它一个都没答上来（抛错、空数组、空对象），就退化成 `likelist` 拉全量再求交集。
//!    抛错**不算失败**，只 `console.warn` —— 所以这里用 `let _ =`。
//! 3. **`song_like_check` 的 `trackIds` 是 JSON 字符串**，而且入参先过
//!    `ids.map(Number).filter(Boolean)`：`0` 与 `NaN` 会被丢掉，原样字符串只用于回包。
//!
//! `like` 的 `like` 字段是**布尔**：JS 先 `String(...) !== 'false'` 得到布尔，模块再
//! `query.like == 'false' ? false : true` 转一次。两条路都只认字面量 `"false"`。

use serde_json::{json, Map, Value};

use crate::js::{js_number, js_string, js_stringify, js_truthy, json_number};
use crate::netease_request::{
    build_request, BuiltRequest, NeteaseConfig, RequestOptions, RequestSeeds,
};

/// `like.js` 打的 URI。
pub const LIKE_URI: &str = "/api/radio/like";
/// `song_like_check.js` 打的 URI。
pub const LIKE_CHECK_URI: &str = "/api/song/like/check";
/// `likelist.js` 打的 URI。
pub const LIKELIST_URI: &str = "/api/song/like/get";

/// 一次上游应答：`{status, body}`（JS 的 `r.status` / `r.body`）。
#[derive(Debug, Clone, Default)]
pub struct LikeResponse {
    pub status: i64,
    pub body: Value,
}

/// 出网原语。
///
/// `seeds` / `config` 由调用方给：服务端每次现算（`netease_seeds()`），录制侧钉死。
#[allow(async_fn_in_trait)]
pub trait LikeIo {
    fn seeds(&self) -> RequestSeeds;
    fn config(&self) -> NeteaseConfig;
    /// `info.userId`：兜底的 `likelist` 要用它。没有登录态时给 `None`。
    fn likelist_uid(&self) -> Option<Value>;
    /// `Err` = 这趟没发出去 / 网络层失败（JS 那边是 promise reject）。
    ///
    /// 调用方对它的处理**不一致**，这正是 `check` 与 `like` 的分界：
    /// `check` 的首选会吞掉（`try { … } catch { warn }`），兜底会抛到路由 500。
    async fn send(&self, built: &BuiltRequest) -> Result<LikeResponse, String>;
}

/// 空 cookie 在 JS 里是 falsy —— `request.js` 的 `options.cookie || {}` 把它当「没有
/// 用户 cookie」。用 `null` 表达同一件事（与 `ReqwestLoginIo` 的取舍一致）。
fn cookie_value(cookie: &str) -> Value {
    if cookie.is_empty() {
        Value::Null
    } else {
        Value::String(cookie.to_string())
    }
}

fn options(crypto: &str, cookie: &str, ua: &str) -> RequestOptions {
    RequestOptions {
        crypto: crypto.to_string(),
        cookie: cookie_value(cookie),
        ua: ua.to_string(),
        real_ip: String::new(),
        e_r: None,
        domain: String::new(),
        check_token: false,
        headers: Vec::new(),
    }
}

/// `like({ id, like, cookie })` → `POST /weapi/radio/like`。
///
/// data 是 `{ alg: 'itembased', trackId: id, like, time: '3' }` —— `time` 是**字符串**，
/// 写成数字会让上游的签名对不上。
pub fn build_like_request(
    id: &Value,
    like: bool,
    cookie: &str,
    ua: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = json!({
        "alg": "itembased",
        "trackId": id.clone(),
        "like": like,
        "time": "3",
    });
    build_request(
        LIKE_URI,
        &data,
        &options("weapi", cookie, ua),
        seeds,
        config,
    )
}

/// `song_like_check({ ids, cookie })` → `POST /eapi/song/like/check`。
pub fn build_like_check_request(
    ids_json: &str,
    cookie: &str,
    ua: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = json!({ "trackIds": ids_json });
    build_request(
        LIKE_CHECK_URI,
        &data,
        &options("", cookie, ua),
        seeds,
        config,
    )
}

/// `likelist({ uid, cookie })` → `POST /eapi/song/like/get`。
pub fn build_likelist_request(
    uid: &Value,
    cookie: &str,
    ua: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = json!({ "uid": uid.clone() });
    build_request(LIKELIST_URI, &data, &options("", cookie, ua), seeds, config)
}

/// `String(url.searchParams.get('ids') || url.searchParams.get('id') || '')`
/// 再 `.split(',').map(trim).filter(Boolean)`。
pub fn parse_ids(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .map(str::to_string)
        .collect()
}

/// `ids.map(Number).filter(Boolean)` 再 `JSON.stringify(...)`。
///
/// `0` / `NaN` 被 `filter(Boolean)` 丢掉；`Infinity` 在 JS 里是 truthy，但
/// `JSON.stringify(Infinity)` 是 `"null"`，所以这里落成 `Value::Null` 而不是报错。
pub fn ids_payload_json(ids: &[String]) -> String {
    let numbers: Vec<Value> = ids
        .iter()
        .map(|id| js_number(&Value::String(id.clone())))
        .filter(|number| *number != 0.0 && !number.is_nan())
        .map(|number| {
            if number.is_finite() {
                json_number(number)
            } else {
                Value::Null
            }
        })
        .collect();
    js_stringify(&Value::Array(numbers))
}

/// `String(body.like != null ? body.like : (url.searchParams.get('like') || 'true')) !== 'false'`。
///
/// ⚠️ 只认字面量 `"false"`：`false`（布尔）经 `String()` 也是 `"false"`，所以**布尔 false
/// 与字符串 "false" 等价**；而 `0` / `"0"` / `"False"` 都算「要红心」。
pub fn like_flag(body_like: Option<&Value>, query_like: Option<&str>) -> bool {
    let picked = match body_like {
        // `body.like != null`
        Some(value) if !value.is_null() => js_string(value),
        _ => {
            let raw = query_like.unwrap_or("");
            if raw.is_empty() {
                "true".to_string()
            } else {
                raw.to_string()
            }
        }
    };
    picked != "false"
}

/// `check` 的 400 体：`{ error: 'Missing song id', liked: {}, ids: [] }`。
pub fn missing_ids_body() -> Value {
    json!({ "error": "Missing song id", "liked": {}, "ids": [] })
}

/// `song_like_check` 的应答折成「已红心的 id 列表」。
///
/// ```js
/// const data = (checked.body && (checked.body.data || checked.body.ids)) || checked.body || {};
/// if (Array.isArray(data)) likedIds = data.map(String);
/// else if (data && typeof data === 'object') { … }
/// ```
///
/// 返回空 = 没问出结果，调用方要退到 `likelist`。
fn liked_ids_from_check(body: &Value, ids: &[String]) -> Vec<String> {
    // `checked.body && (checked.body.data || checked.body.ids)` —— body 为 falsy 时整段跳过。
    let data = if js_truthy(body) {
        let inner = body.get("data").cloned().unwrap_or(Value::Null);
        if js_truthy(&inner) {
            inner
        } else {
            let ids_field = body.get("ids").cloned().unwrap_or(Value::Null);
            if js_truthy(&ids_field) {
                ids_field
            } else {
                body.clone()
            }
        }
    } else {
        // `|| checked.body || {}`
        Value::Object(Map::new())
    };

    if let Some(list) = data.as_array() {
        return list.iter().map(js_string).collect();
    }
    if data.is_object() {
        // `ids.forEach(id => { if (data[id] || …) likedIds.push(String(id)) })`
        //
        // JS 的对象键都是字符串，所以 `data[id]` / `data[String(id)]` / `data[Number(id)]`
        // 三次查的是同一个键 —— 这里只查一次。值走 `js_truthy`（`false` 不算）。
        return ids
            .iter()
            .filter(|id| data.get(id.as_str()).map(js_truthy).unwrap_or(false))
            .cloned()
            .collect();
    }
    Vec::new()
}

/// `/api/song/like`：`like_song` 一趟 + 回包。
///
/// 回包里的 `code` 是 `(body.code) || r.code || 200`；`body` 是 `r.body || r`。
/// 上游抛错由调用方表达（JS 是外层 `catch` → 500），所以这里只处理成功路径。
pub async fn like_song<I: LikeIo>(
    io: &I,
    id: &Value,
    like: bool,
    cookie: &str,
) -> Result<Value, String> {
    let ua = crate::netease_request::UA_WEAPI_PC;
    let built = build_like_request(id, like, cookie, ua, &io.seeds(), &io.config());
    let response = io.send(&built).await?;

    // `const code = (r.body && r.body.code) || r.code || 200;`
    let body_code = response.body.get("code").cloned().unwrap_or(Value::Null);
    let code = if js_truthy(&body_code) {
        body_code
    } else if response.status != 0 {
        // `r.code` 在 API 包里是 `undefined`，正常情况走不到；留个出口便于诊断。
        Value::from(response.status)
    } else {
        Value::from(200)
    };
    // `body: r.body || r`
    let body = if js_truthy(&response.body) {
        response.body.clone()
    } else {
        json!({ "status": response.status })
    };

    Ok(json!({
        "loggedIn": true,
        "id": id.clone(),
        "liked": like,
        "code": code,
        "body": body,
    }))
}

/// `/api/song/like/check`：先逐 id 问，问不出来就拉全表。
///
/// `ids` 为空时返回 [`missing_ids_body`]，由 handler 决定 400（JS 的
/// `sendJSON(res, {…}, 400)`）。
///
/// `Err` = `likelist` 兜底也失败了（JS 里是外层 `catch` → 500 `{ error }`）。
pub async fn check_likes<I: LikeIo>(
    io: &I,
    raw_ids: Option<&str>,
    cookie: &str,
) -> Result<Value, String> {
    let ids = parse_ids(raw_ids);
    if ids.is_empty() {
        return Ok(missing_ids_body());
    }
    let ua = crate::netease_request::UA_WEAPI_PC;

    // 首选：直接把 id 列表喂给上游。
    let check_built = build_like_check_request(
        &ids_payload_json(&ids),
        cookie,
        ua,
        &io.seeds(),
        &io.config(),
    );
    // `try { … } catch (e) { console.warn }` —— 首选失败只当「没问出来」。
    let checked = io.send(&check_built).await.unwrap_or_default();
    let mut liked_ids = liked_ids_from_check(&checked.body, &ids);

    // 兜底：拉全表求交集。`uid` 由调用方给（`info.userId`）。
    if liked_ids.is_empty() {
        let uid = io
            .likelist_uid()
            .ok_or_else(|| "LOGIN_REQUIRED".to_string())?;
        let list_built = build_likelist_request(&uid, cookie, ua, &io.seeds(), &io.config());
        // 兜底这一趟**不吞**：JS 里它在外层 try 里，抛了就 500。
        let listed = io.send(&list_built).await?;
        liked_ids = listed
            .body
            .get("ids")
            .and_then(Value::as_array)
            .map(|list| list.iter().map(js_string).collect())
            .unwrap_or_default();
    }

    let mut liked = Map::new();
    for id in &ids {
        liked.insert(
            id.clone(),
            Value::Bool(liked_ids.iter().any(|hit| hit == id)),
        );
    }
    Ok(json!({
        "loggedIn": true,
        "ids": ids,
        "liked": Value::Object(liked),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netease_request::RequestSeeds;

    fn seeds() -> RequestSeeds {
        RequestSeeds {
            now_ms: 1_700_000_000_000.0,
            anonymous_token: "anon".to_string(),
            device_id: Some("dev".to_string()),
            wnmcid: "wnm".to_string(),
            ntes_nuid_hex: "ab".repeat(16),
            nmtid_hex: "cd".repeat(16),
            request_id_random: 0.25,
            weapi_secret_key: "secret".to_string(),
        }
    }

    #[test]
    fn like_request_is_weapi_with_string_time() {
        let built = build_like_request(
            &json!("123"),
            true,
            "MUSIC_U=abc",
            "ua",
            &seeds(),
            &NeteaseConfig::default(),
        );
        assert_eq!(built.crypto, "weapi");
        assert!(built.url.ends_with("/weapi/radio/like"), "{}", built.url);
        assert_eq!(built.payload["time"], json!("3"));
        assert_eq!(built.payload["alg"], json!("itembased"));
        assert_eq!(built.payload["trackId"], json!("123"));
        assert_eq!(built.payload["like"], json!(true));
    }

    #[test]
    fn like_check_request_falls_to_eapi() {
        let built = build_like_check_request(
            "[1,2]",
            "MUSIC_U=abc",
            "ua",
            &seeds(),
            &NeteaseConfig::default(),
        );
        // `createOption(query)` 没有 crypto 实参 → 按 `encrypt` 落成 eapi。
        assert_eq!(built.crypto, "eapi");
        assert!(
            built.url.ends_with("/eapi/song/like/check"),
            "{}",
            built.url
        );
    }

    #[test]
    fn likelist_request_falls_to_eapi() {
        let built =
            build_likelist_request(&json!("42"), "", "ua", &seeds(), &NeteaseConfig::default());
        assert_eq!(built.crypto, "eapi");
        assert!(built.url.ends_with("/eapi/song/like/get"), "{}", built.url);
    }

    #[test]
    fn ids_are_split_trimmed_and_dropped_when_falsy() {
        assert_eq!(parse_ids(Some(" 1, ,2 ,")), vec!["1", "2"]);
        assert!(parse_ids(None).is_empty());
        // `0` 与 `NaN` 被 `filter(Boolean)` 丢掉，`Infinity` 保留成 null。
        assert_eq!(
            ids_payload_json(&["1".into(), "0".into(), "x".into()]),
            "[1]"
        );
        assert_eq!(ids_payload_json(&["Infinity".into()]), "[null]");
    }

    #[test]
    fn like_flag_only_honours_literal_false() {
        assert!(like_flag(None, None));
        assert!(!like_flag(None, Some("false")));
        assert!(like_flag(None, Some("0")));
        assert!(!like_flag(Some(&json!(false)), None));
        assert!(like_flag(Some(&json!("true")), Some("false")));
        assert!(!like_flag(Some(&json!("false")), Some("true")));
        // 显式 null 走 `url.searchParams` 分支（`body.like != null` 为假）。
        assert!(like_flag(Some(&Value::Null), None));
    }

    #[test]
    fn check_body_array_and_object_shapes() {
        let ids: Vec<String> = vec!["1".into(), "2".into(), "3".into()];
        // 数组形态：原样取字符串。
        let body = json!({ "data": [1, 3] });
        assert_eq!(liked_ids_from_check(&body, &ids), vec!["1", "3"]);
        // 对象形态：只认 truthy 的键。
        let body = json!({ "data": { "1": true, "2": false, "3": 1 } });
        assert_eq!(liked_ids_from_check(&body, &ids), vec!["1", "3"]);
        // `body.ids` 作二级回退。
        let body = json!({ "ids": [2] });
        assert_eq!(liked_ids_from_check(&body, &ids), vec!["2"]);
        // 什么都不像 → 空（调用方退到 likelist）。
        assert!(liked_ids_from_check(&json!({}), &ids).is_empty());
        assert!(liked_ids_from_check(&Value::Null, &ids).is_empty());
    }

    struct FakeIo {
        responses: Vec<LikeResponse>,
        uid: Option<Value>,
        seen: std::cell::RefCell<Vec<String>>,
    }

    impl LikeIo for FakeIo {
        fn seeds(&self) -> RequestSeeds {
            seeds()
        }
        fn config(&self) -> NeteaseConfig {
            NeteaseConfig::default()
        }
        fn likelist_uid(&self) -> Option<Value> {
            self.uid.clone()
        }
        async fn send(&self, built: &BuiltRequest) -> Result<LikeResponse, String> {
            self.seen.borrow_mut().push(built.url.clone());
            // 按顺序取；取完了就回空。
            let index = self.seen.borrow().len() - 1;
            Ok(self.responses.get(index).cloned().unwrap_or_default())
        }
    }

    #[tokio::test]
    async fn check_falls_back_to_likelist_when_direct_check_answers_nothing() {
        let io = FakeIo {
            responses: vec![
                // 直接问：什么都没答
                LikeResponse {
                    status: 200,
                    body: json!({ "data": [] }),
                },
                // 兜底全表
                LikeResponse {
                    status: 200,
                    body: json!({ "ids": [2] }),
                },
            ],
            uid: Some(json!("42")),
            seen: std::cell::RefCell::new(Vec::new()),
        };
        let payload = check_likes(&io, Some("1,2"), "").await.expect("不该失败");
        assert_eq!(payload["ids"], json!(["1", "2"]));
        assert_eq!(payload["liked"], json!({ "1": false, "2": true }));
        assert_eq!(io.seen.borrow().len(), 2);
        assert!(io.seen.borrow()[1].contains("/eapi/song/like/get"));
    }

    #[tokio::test]
    async fn check_without_ids_is_the_400_body() {
        let io = FakeIo {
            responses: Vec::new(),
            uid: None,
            seen: std::cell::RefCell::new(Vec::new()),
        };
        let payload = check_likes(&io, None, "").await.expect("不该失败");
        assert_eq!(payload, missing_ids_body());
        // 一次都不出网。
        assert!(io.seen.borrow().is_empty());
    }

    #[tokio::test]
    async fn like_song_echoes_code_and_body() {
        let io = FakeIo {
            responses: vec![LikeResponse {
                status: 200,
                body: json!({ "code": 200, "playlistId": 1 }),
            }],
            uid: None,
            seen: std::cell::RefCell::new(Vec::new()),
        };
        let payload = like_song(&io, &json!("9"), true, "MUSIC_U=abc")
            .await
            .expect("不该失败");
        assert_eq!(payload["loggedIn"], json!(true));
        assert_eq!(payload["liked"], json!(true));
        assert_eq!(payload["code"], json!(200));
        assert_eq!(payload["body"]["playlistId"], json!(1));
    }
}
