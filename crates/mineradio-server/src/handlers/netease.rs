//! 网易云音乐：搜索/歌词/专辑/歌手/歌单/播客/评论/红心，以及 cookie、登录与二维码登录。

use super::common::*;
use crate::api::send_json;
use crate::AppState;
use axum::http::Method;
use axum::http::StatusCode;
use axum::response::Response;
use mineradio_core::netease_album::AlbumIo;
use mineradio_core::netease_album::AlbumResponse;
use mineradio_core::netease_artist::ArtistIo;
use mineradio_core::netease_artist::ArtistResponse;
use mineradio_core::netease_like::LikeResponse;
use mineradio_core::netease_login::fetch_login_info;
use mineradio_core::netease_login::logged_out_info_without_cookie;
use mineradio_core::netease_login::wrap_login_status_body;
use mineradio_core::netease_login::LoginInfoCache;
use mineradio_core::netease_login::LoginIo;
use mineradio_core::netease_login::LoginResponse;
use mineradio_core::netease_login::LOGIN_STATUS_URI;
use mineradio_core::netease_login::USER_ACCOUNT_URI;
use mineradio_core::netease_login::VIP_INFO_URI;
use mineradio_core::netease_login::VIP_INFO_V2_URI;
use mineradio_core::netease_login_qr::check_qr_login;
use mineradio_core::netease_login_qr::create_qr_key;
use mineradio_core::netease_login_qr::create_qr_payload;
use mineradio_core::netease_login_qr::submit_cookie;
use mineradio_core::netease_login_qr::QrLoginIo;
use mineradio_core::netease_login_qr::QR_CHECK_URI;
use mineradio_core::netease_login_qr::QR_KEY_URI;
use mineradio_core::netease_logout::build_logout_request;
use mineradio_core::netease_logout::logout_payload;
use mineradio_core::netease_logout::perform_logout;
use mineradio_core::netease_logout::LogoutIo;
use mineradio_core::netease_lyric::LyricIo;
use mineradio_core::netease_lyric::LyricResponse;
use mineradio_core::netease_playlist_tracks::PlaylistIo;
use mineradio_core::netease_playlist_tracks::PlaylistResponse;
use mineradio_core::netease_request::BuiltRequest;
use mineradio_core::netease_request::NeteaseConfig;
use mineradio_core::netease_request::RequestSeeds;
use mineradio_core::netease_search::NeteaseResponse;
use mineradio_core::netease_search::SearchIo;
use mineradio_core::netease_song_url::SongUrlIo;
use mineradio_core::netease_song_url::UrlResponse;
use mineradio_core::podcast_detail::build_podcast_detail_body;
use mineradio_core::podcast_detail::build_podcast_programs_body;
use mineradio_core::podcast_detail::clamp_program_limit;
use mineradio_core::podcast_detail::clamp_program_offset;
use mineradio_core::podcast_detail::podcast_radio_id;
use mineradio_core::podcast_detail::PodcastDetailIo;
use mineradio_core::podcast_detail::DJ_DETAIL_URI;
use mineradio_core::podcast_detail::DJ_PROGRAM_URI;
use mineradio_core::podcast_hot::PodcastIo;
use mineradio_core::podcast_hot::PodcastResponse;
use mineradio_http::ua::DESKTOP_CHROME_UA;
use mineradio_http::HttpClient;
use mineradio_http::Request as HttpRequest;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;

/// `/api/song/url`（网易云）：取播放地址。
///
/// 编排在 [`mineradio_core::netease_song_url`]（11 条回放钉着）。这是播放链路最长的一条：
/// 音质循环 → 探针验字节 → 失败走同曲匹配。
///
/// ## 登录态从 cookie 文件推
///
/// JS 的 `getPlaybackLoginInfo()` 会去查网易云账号详情（要出网）。这里只按
/// 「有没有 cookie」给一个最小登录态 —— `loggedIn` 决定限制分类走
/// `login_required` 还是 `vip_required`，是这一层唯一用到的字段。
pub(super) async fn netease_song_url(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::netease_song_url::{handle_song_url, SongUrlParams};

    let cookie_text = read_cookie(state);
    let login_info = if cookie_text.is_empty() {
        json!({ "loggedIn": false })
    } else {
        json!({ "loggedIn": true, "vipLevel": "none", "vipType": 0 })
    };
    let params = SongUrlParams::from_query(query, login_info);

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestSongUrlIo {
        client,
        cookie: cookie_text,
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or(0.0);
    let body = handle_song_url(&io, &params, now, &Value::Null).await;
    // JS 在成功应答上再叠一层登录态字段。
    let mut out = if let Value::Object(map) = body {
        map
    } else {
        serde_json::Map::new()
    };
    let info = &params.login_info;
    out.insert(
        "loggedIn".to_string(),
        info.get("loggedIn").cloned().unwrap_or(Value::Bool(false)),
    );
    out.insert(
        "vipType".to_string(),
        info.get("vipType").cloned().unwrap_or(Value::from(0)),
    );
    out.insert(
        "vipLevel".to_string(),
        info.get("vipLevel")
            .cloned()
            .unwrap_or_else(|| Value::String("none".into())),
    );
    out.insert("isVip".to_string(), Value::Bool(false));
    out.insert("isSvip".to_string(), Value::Bool(false));
    out.insert("vipLabel".to_string(), Value::String("无VIP".into()));
    send_json(Value::Object(out), StatusCode::OK)
}

/// [`SongUrlIo`] 的 reqwest 实现。
pub(super) struct ReqwestSongUrlIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
}

impl ReqwestSongUrlIo<'_> {
    async fn send(&self, uri: &str, data: Value) -> Result<UrlResponse, String> {
        use mineradio_core::netease_request::{build_request, NeteaseConfig, RequestOptions};

        let seeds = netease_seeds();
        let options = RequestOptions {
            crypto: "weapi".to_string(),
            cookie: if self.cookie.is_empty() {
                Value::Null
            } else {
                Value::String(self.cookie.clone())
            },
            ua: DESKTOP_CHROME_UA.to_string(),
            real_ip: String::new(),
            e_r: None,
            domain: String::new(),
            check_token: false,
            headers: Vec::new(),
        };
        let built = build_request(uri, &data, &options, &seeds, &NeteaseConfig::default());
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if built.crypto != "api" {
            request = request.method("POST").body(built.body.clone());
        }
        match self.client.request_text(&built.url, &request).await {
            Ok(text) => {
                let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                Ok(UrlResponse { body, error: None })
            }
            Err(error) => match error.status_code() {
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                    let _ = status;
                    Ok(UrlResponse { body, error: None })
                }
                None => Err(error.message()),
            },
        }
    }
}

impl SongUrlIo for ReqwestSongUrlIo<'_> {
    async fn song_url_v1(
        &self,
        id: &str,
        level: &str,
        _cookie: &Value,
    ) -> Result<UrlResponse, String> {
        // `song_url_v1` 的 data：`{ ids: '[id]', level, encodeType: 'flac' }`
        self.send(
            mineradio_core::netease_song_url::SONG_URL_V1_URI,
            json!({ "ids": format!("[{id}]"), "level": level, "encodeType": "flac" }),
        )
        .await
    }

    async fn song_url(&self, id: &str, br: i64, _cookie: &Value) -> Result<UrlResponse, String> {
        // `song_url` 的 data：`{ ids: '[id]', br }`
        self.send(
            mineradio_core::netease_song_url::SONG_URL_URI,
            json!({ "ids": format!("[{id}]"), "br": br }),
        )
        .await
    }

    async fn probe_audio(
        &self,
        url: &str,
        budget_ms: f64,
    ) -> mineradio_core::netease_playback::ProbeResult {
        use mineradio_core::netease_playback::{ProbeResult, AUDIO_URL_PROBE_BYTES};

        let mut request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(budget_ms.max(800.0) as u64));
        request = request.header("Range", format!("bytes=0-{}", AUDIO_URL_PROBE_BYTES - 1));
        match self.client.request_bytes(url, &request).await {
            Ok(response) => {
                let content_type = response
                    .header("content-type")
                    .unwrap_or_default()
                    .to_string();
                ProbeResult::from_sample(response.status, &response.body, &content_type)
            }
            Err(error) => {
                // `err.name === 'AbortError' ? 'timeout' : 'network'` —— 用消息里有没有
                // `timed out` / `timeout` 来区分（reqwest 的超时消息带这个词）。
                let message = error.message().to_lowercase();
                let reason = if message.contains("timed out") || message.contains("timeout") {
                    "timeout"
                } else {
                    "network"
                };
                ProbeResult::network_failure(reason)
            }
        }
    }

    async fn cloudsearch(&self, keywords: &str, _cookie: &Value) -> Result<UrlResponse, String> {
        self.send(
            mineradio_core::netease_song_url::CLOUDSEARCH_URI,
            json!({ "s": keywords, "type": 1, "limit": 16, "offset": 0, "total": true }),
        )
        .await
    }

    async fn song_detail(&self, ids: &str, _cookie: &Value) -> Result<UrlResponse, String> {
        let packed: Vec<String> = ids
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(|item| format!(r#"{{"id":{item}}}"#))
            .collect();
        self.send(
            mineradio_core::netease_song_url::SONG_DETAIL_URI,
            json!({ "c": format!("[{}]", packed.join(",")) }),
        )
        .await
    }
}

/// `/api/playlist/tracks`（网易云）：歌单曲目。
///
/// 编排在 [`mineradio_core::netease_playlist_tracks`]（16 条回放钉着）。两条路径：
/// 有 `limit`/`offset` 走分页，否则全量同步。
pub(super) async fn netease_playlist_tracks(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    use mineradio_core::netease_playlist_tracks::playlist_tracks as run_tracks;

    // `const id = url.searchParams.get('id'); if (!id) 400`
    let Some(id) = query
        .get("id")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    else {
        return send_json(
            json!({ "error": "Missing playlist id", "tracks": [] }),
            StatusCode::BAD_REQUEST,
        );
    };

    // `const pageLimit = parseInt(url.searchParams.get('limit') || '0', 10) || 0`
    // `const pageOffset = parseInt(url.searchParams.get('offset') || '0', 10) || 0`
    //
    // 🔴 路由层这两个是**裸 parseInt**（不夹逼）—— 夹逼在 `fetchNeteasePlaylistTracksPage`
    // 的第一行。所以 0 表示「走全量」，负数/超限留给下层处理。
    let page_limit = bare_parse_int(query.get("limit").and_then(Value::as_str).unwrap_or("0"));
    let page_offset = bare_parse_int(query.get("offset").and_then(Value::as_str).unwrap_or("0"));

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "tracks": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestPlaylistIo {
        client,
        cookie: read_cookie(state),
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or(0.0);
    match run_tracks(
        &io,
        &state.track_index_cache,
        id,
        page_limit,
        page_offset,
        &Value::Null,
        now_ms,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "error": error, "tracks": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `parseInt(text || '0', 10) || 0` —— 路由层用的**裸**版本（不夹逼）。
pub(super) fn bare_parse_int(raw: &str) -> i64 {
    let value = mineradio_core::netease_search::node_parse_int_public(raw);
    if value.is_nan() || value == 0.0 {
        0
    } else {
        value as i64
    }
}

/// [`PlaylistIo`] 的 reqwest 实现。三条上游都是 `weapi`。
pub(super) struct ReqwestPlaylistIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
}

impl ReqwestPlaylistIo<'_> {
    async fn send(&self, uri: &str, data: Value) -> Result<PlaylistResponse, String> {
        use mineradio_core::netease_request::{build_request, NeteaseConfig, RequestOptions};

        let seeds = netease_seeds();
        let options = RequestOptions {
            crypto: "weapi".to_string(),
            cookie: if self.cookie.is_empty() {
                Value::Null
            } else {
                Value::String(self.cookie.clone())
            },
            ua: DESKTOP_CHROME_UA.to_string(),
            real_ip: String::new(),
            e_r: None,
            domain: String::new(),
            check_token: false,
            headers: Vec::new(),
        };
        let built = build_request(uri, &data, &options, &seeds, &NeteaseConfig::default());
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if built.crypto != "api" {
            request = request.method("POST").body(built.body.clone());
        }
        match self.client.request_text(&built.url, &request).await {
            Ok(text) => {
                let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                Ok(PlaylistResponse { body, error: None })
            }
            Err(error) => match error.status_code() {
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                    let _ = status;
                    Ok(PlaylistResponse { body, error: None })
                }
                None => Err(error.message()),
            },
        }
    }
}

impl PlaylistIo for ReqwestPlaylistIo<'_> {
    async fn playlist_detail(&self, id: &str, _cookie: &Value) -> Result<PlaylistResponse, String> {
        // `playlist_detail` 的 data：`{ id, n: 100000, s: 8 }`
        self.send(
            mineradio_core::netease_playlist_tracks::PLAYLIST_DETAIL_URI,
            json!({ "id": id, "n": 100000, "s": 8 }),
        )
        .await
    }

    async fn song_detail(&self, ids: &str, _cookie: &Value) -> Result<PlaylistResponse, String> {
        // `song_detail` 的 data：`{ c: '[{"id":1},{"id":2}]' }`
        let packed: Vec<String> = ids
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(|item| format!(r#"{{"id":{item}}}"#))
            .collect();
        self.send(
            mineradio_core::netease_playlist_tracks::SONG_DETAIL_URI,
            json!({ "c": format!("[{}]", packed.join(",")) }),
        )
        .await
    }

    async fn playlist_track_all(
        &self,
        id: &str,
        limit: i64,
        offset: i64,
        _cookie: &Value,
    ) -> Result<PlaylistResponse, String> {
        // `playlist_track_all` 是**复合**的（detail → song_detail），这里直接用它的
        // 上游 `/api/v6/playlist/detail` 拿全量后本地切页 —— 与 SDK 的最终效果一致，
        // 且不必在 Rust 侧再实现一遍 SDK 的内部流程。
        let _ = (limit, offset);
        self.send(
            mineradio_core::netease_playlist_tracks::PLAYLIST_TRACK_ALL_URI,
            json!({ "id": id, "n": 100000, "s": 8 }),
        )
        .await
    }
}

/// `/api/artist/detail`（网易云）：歌手详情。
///
/// 编排在 [`mineradio_core::netease_artist`]（21 条回放钉着），三条上游各有独立失败语义。
pub(super) async fn netease_artist_detail(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    use mineradio_core::netease_artist::{artist_detail, clamp_artist_limit};

    let id = query
        .get("id")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or_default()
        .to_string();
    // `if (!id) { sendJSON(res, { error: 'Missing artist id', songs: [] }, 400) }`
    if id.is_empty() {
        return send_json(
            json!({ "error": "Missing artist id", "songs": [] }),
            StatusCode::BAD_REQUEST,
        );
    }
    let limit = clamp_artist_limit(query.get("limit").and_then(Value::as_str).unwrap_or("30"));

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestArtistIo {
        client,
        cookie: read_cookie(state),
    };
    match artist_detail(&io, &id, limit, &Value::Null).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "error": error, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// [`ArtistIo`] 的 reqwest 实现。三条上游的 URI 与 data 各不同。
pub(super) struct ReqwestArtistIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
}

impl ReqwestArtistIo<'_> {
    async fn send(&self, uri: &str, data: Value, crypto: &str) -> Result<ArtistResponse, String> {
        use mineradio_core::netease_request::{build_request, NeteaseConfig, RequestOptions};

        let seeds = netease_seeds();
        let options = RequestOptions {
            // `artist_detail` / `artist_songs` 用默认 crypto（`api`），
            // `artist_top_song` 显式 `weapi`（见 NeteaseCloudMusicApi 的三个模块）。
            crypto: crypto.to_string(),
            cookie: if self.cookie.is_empty() {
                Value::Null
            } else {
                Value::String(self.cookie.clone())
            },
            ua: DESKTOP_CHROME_UA.to_string(),
            real_ip: String::new(),
            e_r: None,
            domain: String::new(),
            check_token: false,
            headers: Vec::new(),
        };
        let built = build_request(uri, &data, &options, &seeds, &NeteaseConfig::default());
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if built.crypto != "api" {
            request = request.method("POST").body(built.body.clone());
        }
        match self.client.request_text(&built.url, &request).await {
            Ok(text) => {
                let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                Ok(ArtistResponse { body, error: None })
            }
            Err(error) => match error.status_code() {
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                    let _ = status;
                    Ok(ArtistResponse { body, error: None })
                }
                None => Err(error.message()),
            },
        }
    }
}

impl ArtistIo for ReqwestArtistIo<'_> {
    async fn artist_detail(&self, id: &str, _cookie: &Value) -> Result<ArtistResponse, String> {
        self.send(
            mineradio_core::netease_artist::ARTIST_DETAIL_URI,
            json!({ "id": id }),
            "",
        )
        .await
    }

    async fn artist_songs(
        &self,
        id: &str,
        limit: i64,
        _cookie: &Value,
    ) -> Result<ArtistResponse, String> {
        // `artist_songs` 的 data（见 NeteaseCloudMusicApi/module/artist_songs.js）。
        self.send(
            mineradio_core::netease_artist::ARTIST_SONGS_URI,
            json!({
                "id": id,
                "private_cloud": "true",
                "work_type": 1,
                "order": "hot",
                "offset": 0,
                "limit": limit,
            }),
            "",
        )
        .await
    }

    async fn artist_top_song(&self, id: &str, _cookie: &Value) -> Result<ArtistResponse, String> {
        self.send(
            mineradio_core::netease_artist::ARTIST_TOP_SONG_URI,
            json!({ "id": id }),
            "weapi",
        )
        .await
    }
}

/// `/api/podcast/hot`（网易云）：热门电台。
///
/// 编排在 [`mineradio_core::podcast_hot`]（25 条回放钉着），这里只做 cookie、
/// 真实 HTTP 客户端。
pub(super) async fn podcast_hot(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::podcast_hot::{
        clamp_podcast_limit, clamp_podcast_offset, podcast_hot as run_hot,
    };

    let limit = clamp_podcast_limit(query.get("limit").and_then(Value::as_str).unwrap_or("18"));
    let offset = clamp_podcast_offset(query.get("offset").and_then(Value::as_str).unwrap_or("0"));

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "podcasts": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestPodcastIo {
        client,
        cookie: read_cookie(state),
    };
    let body = run_hot(&io, limit, offset, &Value::Null).await;
    let status = if body.get("podcasts").is_some() && body.get("more").is_some() {
        StatusCode::OK
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    send_json(body, status)
}

/// [`PodcastIo`] 的 reqwest 实现。`dj_hot` 走 `weapi`。
pub(super) struct ReqwestPodcastIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
}

impl PodcastIo for ReqwestPodcastIo<'_> {
    async fn dj_hot(
        &self,
        limit: i64,
        offset: i64,
        _cookie: &Value,
    ) -> Result<PodcastResponse, String> {
        // `dj_hot` 的 data：`{ limit: query.limit || 30, offset: query.offset || 0 }`。
        // 这里已经夹逼过，两个值都非零/非空，直接传。
        let cookie = if self.cookie.is_empty() {
            Value::Null
        } else {
            Value::String(self.cookie.clone())
        };
        send_weapi(
            self.client,
            mineradio_core::podcast_hot::DJ_HOT_URI,
            &json!({ "limit": limit, "offset": offset }),
            &cookie,
        )
        .await
    }
}

/// 一趟 weapi POST，把应答解成 [`PodcastResponse`]。
///
/// `dj_hot` / `dj_detail` / `dj_program` 三条上游的形状完全一致（weapi + JSON body），
/// 差别只在 URI 与 data。抽出来少一份「状态码怎么处理」的分支。
///
/// 非 2xx 也当成功把 body 交回去（JS 的 `request` 不抛 4xx，由上层看 `body.code`）；
/// 只有传输层失败（超时 / DNS）才算错。
pub(super) async fn send_weapi(
    client: &HttpClient,
    uri: &str,
    data: &Value,
    cookie: &Value,
) -> Result<PodcastResponse, String> {
    use mineradio_core::netease_request::{build_request, NeteaseConfig, RequestOptions};

    let seeds = netease_seeds();
    let options = RequestOptions {
        crypto: "weapi".to_string(),
        cookie: cookie.clone(),
        ua: DESKTOP_CHROME_UA.to_string(),
        real_ip: String::new(),
        e_r: None,
        domain: String::new(),
        check_token: false,
        headers: Vec::new(),
    };
    let built = build_request(uri, data, &options, &seeds, &NeteaseConfig::default());
    let mut request =
        HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
    for (name, value) in &built.headers {
        request = request.header(name.as_str(), value.as_str());
    }
    if built.crypto != "api" {
        request = request.method("POST").body(built.body.clone());
    }
    match client.request_text(&built.url, &request).await {
        Ok(text) => {
            let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
            Ok(PodcastResponse { body, error: None })
        }
        Err(error) => match error.status_code() {
            Some(_) => {
                let text = error.body().unwrap_or_default().to_string();
                let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                Ok(PodcastResponse { body, error: None })
            }
            None => Err(error.message()),
        },
    }
}

/// [`PodcastDetailIo`] 的 reqwest 实现。
pub(super) struct ReqwestPodcastDetailIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
}

impl ReqwestPodcastDetailIo<'_> {
    fn cookie_value(&self) -> Value {
        if self.cookie.is_empty() {
            Value::Null
        } else {
            Value::String(self.cookie.clone())
        }
    }
}

impl PodcastDetailIo for ReqwestPodcastDetailIo<'_> {
    async fn dj_detail(&self, rid: &Value, _cookie: &Value) -> Result<PodcastResponse, String> {
        send_weapi(
            self.client,
            DJ_DETAIL_URI,
            &json!({ "id": rid }),
            &self.cookie_value(),
        )
        .await
    }

    async fn dj_program(
        &self,
        rid: &Value,
        limit: i64,
        offset: i64,
        asc: bool,
        _cookie: &Value,
    ) -> Result<PodcastResponse, String> {
        send_weapi(
            self.client,
            DJ_PROGRAM_URI,
            &json!({ "radioId": rid, "limit": limit, "offset": offset, "asc": asc }),
            &self.cookie_value(),
        )
        .await
    }
}

/// `/api/podcast/detail`（网易云电台详情）。
pub(super) async fn netease_podcast_detail(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    let Some(rid) = podcast_radio_id(query) else {
        return send_json(
            json!({ "error": "Missing podcast id" }),
            StatusCode::BAD_REQUEST,
        );
    };
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestPodcastDetailIo {
        client,
        cookie: read_cookie(state),
    };
    match io.dj_detail(&Value::String(rid), &Value::Null).await {
        Ok(response) => send_json(build_podcast_detail_body(&response), StatusCode::OK),
        Err(error) => send_json(json!({ "error": error }), StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// `/api/podcast/programs`（网易云电台节目列表）。
pub(super) async fn netease_podcast_programs(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    let Some(rid) = podcast_radio_id(query) else {
        return send_json(
            json!({ "error": "Missing podcast id", "programs": [] }),
            StatusCode::BAD_REQUEST,
        );
    };
    let limit = clamp_program_limit(query.get("limit").and_then(Value::as_str).unwrap_or("30"));
    let offset = clamp_program_offset(query.get("offset").and_then(Value::as_str).unwrap_or("0"));

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "programs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestPodcastDetailIo {
        client,
        cookie: read_cookie(state),
    };
    // `asc` 在路由体里是字面量 `false`。
    match io
        .dj_program(
            &Value::String(rid.clone()),
            limit,
            offset,
            false,
            &Value::Null,
        )
        .await
    {
        Ok(response) => send_json(build_podcast_programs_body(&response, &rid), StatusCode::OK),
        Err(error) => send_json(
            json!({ "error": error, "programs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/discover/home`（网易云）：首页推荐。
///
/// 编排在 [`mineradio_core::discover_home`]（32 条回放钉着），这里只做 cookie、
/// 登录态、真实 HTTP 客户端与状态码。
///
/// ## 两条早退
///
/// 1. `.cookie` 为空 → 直接 starter，**一次都不出网**（JS 的 `getLoginInfo` 早退）。
/// 2. cookie 在但登录态探测说未登录 → 同样 starter，三条上游也不问。
pub(super) async fn discover_home_route(state: &AppState) -> Response {
    use mineradio_core::discover_home::{discover_home, discover_user, starter_discover_body};

    let cookie = read_cookie(state);
    let now = now_ms() as i64;
    if cookie.is_empty() {
        return send_json(starter_discover_body(now), StatusCode::OK);
    }
    let info = match login_info_for(state, &cookie).await {
        Ok(info) => info,
        Err(error) => {
            return send_json(
                json!({
                    "error": error,
                    "loggedIn": false,
                    "dailySongs": [],
                    "playlists": [],
                    "podcasts": [],
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    };
    if info.get("loggedIn") != Some(&Value::Bool(true)) {
        return send_json(starter_discover_body(now), StatusCode::OK);
    }
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({
                "error": "TLS backend unavailable",
                "loggedIn": false,
                "dailySongs": [],
                "playlists": [],
                "podcasts": [],
            }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestDiscoverIo {
        client,
        cookie: Value::String(cookie.clone()),
    };
    match discover_home(&io, true, &discover_user(&info), now).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({
                "error": error,
                "loggedIn": false,
                "dailySongs": [],
                "playlists": [],
                "podcasts": [],
            }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// [`DiscoverIo`] 的 reqwest 实现。三条上游都是 **weapi**（`createOption(query, 'weapi')`）。
pub(super) struct ReqwestDiscoverIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: Value,
}

impl ReqwestDiscoverIo<'_> {
    /// 发一条 weapi 并交出解析后的 `body`。
    ///
    /// `Err` 只在**传输层**失败时出现 —— JS 的 `NeteaseCloudMusicApi` 对非 2xx
    /// 也返回 `{ status, body }` 不抛，而 `handleDiscoverHome` 不看 `status`。
    async fn call(&self, uri: &str, data: &Value) -> Result<Value, String> {
        use mineradio_core::netease_request::{build_request, RequestOptions};
        let options = RequestOptions {
            crypto: "weapi".to_string(),
            cookie: self.cookie.clone(),
            ua: DESKTOP_CHROME_UA.to_string(),
            real_ip: String::new(),
            e_r: None,
            domain: String::new(),
            check_token: false,
            headers: Vec::new(),
        };
        let seeds = netease_seeds();
        let config = NeteaseConfig::default();
        let built = build_request(uri, data, &options, &seeds, &config);
        let io = ReqwestNeteaseIo {
            client: self.client,
        };
        let response = SearchIo::send(&io, &built).await;
        if let Some(error) = response.error {
            return Err(error);
        }
        Ok(response.body)
    }
}

impl mineradio_core::discover_home::DiscoverIo for ReqwestDiscoverIo<'_> {
    async fn personalized(&self, limit: i64) -> Result<Value, String> {
        // `{ limit: query.limit || 30, total: true, n: 1000 }`（路由传 8）
        self.call(
            mineradio_core::discover_home::PERSONALIZED_URI,
            &json!({ "limit": limit, "total": true, "n": 1000 }),
        )
        .await
    }

    async fn recommend_resource(&self) -> Result<Value, String> {
        self.call(
            mineradio_core::discover_home::RECOMMEND_RESOURCE_URI,
            &json!({}),
        )
        .await
    }

    async fn recommend_songs(&self) -> Result<Value, String> {
        self.call(
            mineradio_core::discover_home::RECOMMEND_SONGS_URI,
            &json!({}),
        )
        .await
    }
}

/// `/api/album/detail`（网易云）：专辑详情。
///
/// 编排在 [`mineradio_core::netease_album`]（26 条回放钉着），这里只做 cookie、
/// 真实 HTTP 客户端、状态码。
pub(super) async fn netease_album_detail(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::netease_album::{album_detail, clamp_album_limit};

    // `const id = url.searchParams.get('id') || url.searchParams.get('albumId') || ''`
    let id = query
        .get("id")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .or_else(|| {
            query
                .get("albumId")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        })
        .unwrap_or_default()
        .to_string();
    if id.trim().is_empty() {
        return send_json(
            json!({
                "provider": "netease",
                "error": "Missing album id",
                "album": null,
                "songs": []
            }),
            StatusCode::BAD_REQUEST,
        );
    }
    let limit = clamp_album_limit(query.get("limit").and_then(Value::as_str).unwrap_or("80"));

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({
                "provider": "netease",
                "error": "TLS backend unavailable",
                "album": null,
                "songs": []
            }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestAlbumIo {
        client,
        cookie: read_cookie(state),
    };
    let body = album_detail(&io, &id, limit, &Value::Null).await;
    // `error` 存在 → 500（JS 的 catch 分支）；其余 200。
    let status = if body.get("error").is_some() {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::OK
    };
    send_json(body, status)
}

/// [`AlbumIo`] 的 reqwest 实现。`album` 走 `weapi`（`/api/v1/album/{id}`）。
pub(super) struct ReqwestAlbumIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
}

impl AlbumIo for ReqwestAlbumIo<'_> {
    async fn album(&self, id: &str, _cookie: &Value) -> Result<AlbumResponse, String> {
        use mineradio_core::netease_request::{build_request, NeteaseConfig, RequestOptions};

        let seeds = netease_seeds();
        let options = RequestOptions {
            crypto: "weapi".to_string(),
            cookie: if self.cookie.is_empty() {
                Value::Null
            } else {
                Value::String(self.cookie.clone())
            },
            ua: DESKTOP_CHROME_UA.to_string(),
            real_ip: String::new(),
            e_r: None,
            domain: String::new(),
            check_token: false,
            headers: Vec::new(),
        };
        let uri = format!("{}{}", mineradio_core::netease_album::ALBUM_URI_PREFIX, id);
        let built = build_request(
            &uri,
            &json!({}),
            &options,
            &seeds,
            &NeteaseConfig::default(),
        );
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if built.crypto != "api" {
            request = request.method("POST").body(built.body.clone());
        }
        match self.client.request_text(&built.url, &request).await {
            Ok(text) => {
                let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                Ok(AlbumResponse { body, error: None })
            }
            Err(error) => match error.status_code() {
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                    let _ = status;
                    Ok(AlbumResponse { body, error: None })
                }
                None => Err(error.message()),
            },
        }
    }
}

/// `/api/lyric`（网易云）：歌词。缓存 + 两趟并发 + 合并。
///
/// 编排与纯函数在 [`mineradio_core::netease_lyric`]（13 条回放 + 9 条缓存单测钉着），
/// 这里只负责 cookie、共享缓存、真实 HTTP 客户端。
///
/// ## 缓存放在 `AppState` 里
///
/// JS 的 `lyricResponseCache` 是**模块级** `Map`，跨请求共享。Rust 侧必须放 `AppState`
/// （handler 里 new 一个的话每次请求都是新缓存，等于没缓存）。
pub(super) async fn netease_lyric(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::netease_lyric::load_lyric_bundle;

    // `const id = url.searchParams.get('id'); if (!id) 400`
    let Some(id) = query
        .get("id")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    else {
        return send_json(
            json!({ "error": "Missing song id", "lyric": "" }),
            StatusCode::BAD_REQUEST,
        );
    };

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or(0.0);

    // 1) 缓存命中直接回（不碰上游、不碰 TLS 后端）。
    if let Some(payload) = state.lyric_cache.read(id, now_ms) {
        return send_json(payload, StatusCode::OK);
    }

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "lyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };

    // cookie 只读不写。
    let cookie = read_cookie(state);
    let io = ReqwestLyricIo { client, cookie };
    let bundle = load_lyric_bundle(&io, id, &Value::Null, now_ms).await;
    // `writeLyricResponseCache(id, payload, body)` —— 空结果由 `write` 自己跳过。
    state
        .lyric_cache
        .write(id, bundle.payload.clone(), &bundle.body, now_ms);
    send_json(bundle.payload, StatusCode::OK)
}

/// `.cookie` 的路径：宿主指定的 data root 下；没设置时退回 `<项目根>/.cookie`。
pub(super) fn cookie_path(state: &AppState) -> std::path::PathBuf {
    user_data_file(state, ".cookie")
}

/// 读 `.cookie`（只读）。缺文件 / 空文件都返回空串。
pub(super) fn read_cookie(state: &AppState) -> String {
    read_trimmed_file(&cookie_path(state))
}

/// `saveCookie(c)` 的落盘一半：写 `<project_root>/.cookie`。
///
/// JS 的 `saveConfiguredCookieStore` 走凭据库（加密）；这边的 `.cookie` 是 Tauri 侧
/// 还没接凭据库之前的明文落点，与 [`read_cookie`] 成对。空串 = 清掉凭据。
pub(super) fn write_cookie(state: &AppState, text: &str) {
    // 写失败不该把登录态查询拖垮（JS 的 saveCookie 也吞异常）。
    write_text_file(&cookie_path(state), text);
}

/// [`LyricIo`] 的 reqwest 实现。
pub(super) struct ReqwestLyricIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
}

impl ReqwestLyricIo<'_> {
    /// 发一条歌词请求。
    ///
    /// `lyric_new` 的数据：`{ id, cp: false, tv: 0, lv: 0, rv: 0, kv: 0, yv: 0, ytv: 0, yrv: 0 }`
    /// `lyric` 的数据：`{ id, tv: -1, lv: -1, rv: -1, kv: -1, _nmclfl: 1 }`
    async fn send(
        &self,
        uri: &str,
        data: Value,
    ) -> Result<mineradio_core::netease_lyric::LyricResponse, String> {
        use mineradio_core::netease_request::{build_request, NeteaseConfig, RequestOptions};

        let seeds = netease_seeds();
        let options = RequestOptions {
            crypto: String::new(),
            cookie: if self.cookie.is_empty() {
                Value::Null
            } else {
                Value::String(self.cookie.clone())
            },
            ua: DESKTOP_CHROME_UA.to_string(),
            real_ip: String::new(),
            e_r: None,
            domain: String::new(),
            check_token: false,
            headers: Vec::new(),
        };
        let built = build_request(uri, &data, &options, &seeds, &NeteaseConfig::default());
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if built.crypto != "api" {
            request = request.method("POST").body(built.body.clone());
        }
        match self.client.request_text(&built.url, &request).await {
            Ok(text) => {
                let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                Ok(mineradio_core::netease_lyric::LyricResponse { body, error: None })
            }
            Err(error) => match error.status_code() {
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                    let _ = status;
                    Ok(mineradio_core::netease_lyric::LyricResponse { body, error: None })
                }
                None => Err(error.message()),
            },
        }
    }
}

impl LyricIo for ReqwestLyricIo<'_> {
    async fn lyric_new(
        &self,
        id: &str,
        _cookie: &Value,
        _now_ms: f64,
    ) -> Result<LyricResponse, String> {
        // `lyric_new` 的 data（见 NeteaseCloudMusicApi/module/lyric_new.js）。
        let data = json!({
            "id": id,
            "cp": false,
            "tv": 0,
            "lv": 0,
            "rv": 0,
            "kv": 0,
            "yv": 0,
            "ytv": 0,
            "yrv": 0,
        });
        self.send(mineradio_core::netease_lyric::LYRIC_NEW_URI, data)
            .await
    }

    async fn lyric(
        &self,
        id: &str,
        _cookie: &Value,
        _now_ms: f64,
    ) -> Result<LyricResponse, String> {
        // `lyric` 的 data（见 NeteaseCloudMusicApi/module/lyric.js）。
        let data = json!({
            "id": id,
            "tv": -1,
            "lv": -1,
            "rv": -1,
            "kv": -1,
            "_nmclfl": 1,
        });
        self.send(mineradio_core::netease_lyric::LYRIC_LEGACY_URI, data)
            .await
    }
}

/// 生产用的请求种子（与 `ReqwestNeteaseIo::seeds` 同源，这里单独一份免得跨类型借用）。
pub(super) fn netease_seeds() -> mineradio_core::netease_request::RequestSeeds {
    use mineradio_core::netease_request::RequestSeeds;
    let mut bytes = [0u8; 32];
    fill_random(&mut bytes);
    let mut nuid = [0u8; 32];
    fill_random(&mut nuid);
    let mut nmtid = [0u8; 16];
    fill_random(&mut nmtid);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or(0.0);
    RequestSeeds {
        now_ms,
        anonymous_token: String::new(),
        device_id: None,
        wnmcid: format!("{}.{}.01.0", random_lowercase(6, &bytes), now_ms as i64),
        ntes_nuid_hex: RequestSeeds::hex_of(&nuid),
        nmtid_hex: RequestSeeds::hex_of(&nmtid),
        request_id_random: (bytes[0] as f64) / 255.0,
        weapi_secret_key: random_secret_key(&bytes),
    }
}

/// `/api/search`（网易云）：搜索单曲。
///
/// 编排全在 [`mineradio_core::netease_search`] 里（30 条编排级回放钉着），这里只负责
/// 读 cookie 文件、接上真实 HTTP 客户端、把 `Err` 折成 500。
///
/// ## cookie 是可选的
///
/// `.cookie` 不存在或为空都能搜（只是拿不到个人化结果）。**只读不写** ——
/// 与登录路由不同，这里不会碰凭据红线。
pub(super) async fn netease_search(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::netease_search::{search_with_status, SearchParams};

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };

    let mut params = SearchParams::from_query(query, DESKTOP_CHROME_UA.to_string());
    // `handleSearch` 的 cookie 来自 `userCookie`：读 `.cookie`（只读）。
    let cookie_file = cookie_path(state);
    if let Ok(text) = std::fs::read_to_string(&cookie_file) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            params.cookie = Value::String(trimmed.to_string());
        }
    }

    let io = ReqwestNeteaseIo { client };
    match search_with_status(&io, &params).await {
        Ok((status, songs)) => {
            let songs = Value::Array(songs);
            if status == 200 {
                send_json(
                    json!({
                        "songs": songs,
                        "offset": params.offset,
                        "limit": params.limit,
                        "nextOffset": params.offset + songs.as_array().map(Vec::len).unwrap_or(0) as i64,
                        "hasMore": songs.as_array().map(Vec::len).unwrap_or(0) as i64 >= params.limit,
                    }),
                    StatusCode::OK,
                )
            } else {
                // 非 200 但没抛：JS 的 `cloudsearch` 会 reject，路由 catch 成 500。
                send_json(
                    json!({ "error": format!("NETEASE_SEARCH_{status}"), "songs": [] }),
                    StatusCode::INTERNAL_SERVER_ERROR,
                )
            }
        }
        Err(error) => send_json(
            json!({ "error": error, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// [`SearchIo`] 的 reqwest 实现：把 `BuiltRequest` 发出去并归一化。
///
/// 归一化复刻 `NeteaseCloudMusicApi/util/request.js`：`
/// `answer.status = Number(answer.body.code || res.status)`，
/// `SPECIAL_STATUS_CODES` 里的码置 200，最后夹到 `(100, 600)` 之外给 400 ——
/// 这一段在 `netease_search::normalize_cloudsearch_response` 里已经做过一遍，
/// 所以这里只把**原始** HTTP 结果交出去。
pub(super) struct ReqwestNeteaseIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl SearchIo for ReqwestNeteaseIo<'_> {
    async fn send(&self, built: &BuiltRequest) -> NeteaseResponse {
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let response = if built.crypto == "api" {
            // `api` 走 query string（`built.url` 已带好），不发 body。
            self.client.request_text(&built.url, &request).await
        } else {
            request = request.method("POST").body(built.body.clone());
            self.client.request_text(&built.url, &request).await
        };
        match response {
            Ok(text) => {
                // 响应体可能是 JSON，也可能不是 —— `parse` 失败时 JS 会把原文当 body。
                let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                NeteaseResponse {
                    status: 200,
                    body,
                    error: None,
                }
            }
            Err(error) => match error.status_code() {
                // 非 2xx 也要把状态码与 body 交出去（`answer.status = res.status`）。
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
                    NeteaseResponse {
                        status: status as i64,
                        body,
                        error: None,
                    }
                }
                // 传输层失败：`answer.status = 502; answer.body = { code: 502, msg }`。
                None => NeteaseResponse {
                    status: 502,
                    body: Value::Null,
                    error: Some(error.message()),
                },
            },
        }
    }

    fn seeds(&self) -> RequestSeeds {
        // 生产用系统随机 —— 与 SDK 的 `CryptoJS.lib.WordArray.random` 同语义。
        let mut bytes = [0u8; 32];
        fill_random(&mut bytes);
        let mut nuid = [0u8; 32];
        fill_random(&mut nuid);
        let mut nmtid = [0u8; 16];
        fill_random(&mut nmtid);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as f64)
            .unwrap_or(0.0);
        RequestSeeds {
            now_ms,
            anonymous_token: String::new(),
            device_id: None,
            // `<6 个小写字母>.<now>.01.0`
            wnmcid: format!("{}.{}.01.0", random_lowercase(6, &bytes), now_ms as i64),
            ntes_nuid_hex: RequestSeeds::hex_of(&nuid),
            nmtid_hex: RequestSeeds::hex_of(&nmtid),
            request_id_random: (bytes[0] as f64) / 255.0,
            weapi_secret_key: random_secret_key(&bytes),
        }
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }
}

/// 搜索那条的超时。
pub(super) const SEARCH_TIMEOUT_MS: u64 = 12_000;

/// `<n 个小写字母>`（`CryptoJS` 那套的等价物，只要求形态对）。
pub(super) fn random_lowercase(count: usize, bytes: &[u8]) -> String {
    (0..count)
        .map(|index| {
            let byte = bytes[index % bytes.len().max(1)];
            (b'a' + (byte % 26)) as char
        })
        .collect()
}

/// 16 字符大写字母表（见 `netease_crypto` 的说明：大写排在小写之后）。
pub(super) fn random_secret_key(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    (0..16)
        .map(|index| {
            let byte = bytes[index % bytes.len().max(1)];
            ALPHABET[(byte as usize) % ALPHABET.len()] as char
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 红心：`/api/song/like` 与 `/api/song/like/check`
// ---------------------------------------------------------------------------

/// `requireLogin(res)`：未登录直接 401 `{ error: 'LOGIN_REQUIRED', loggedIn: false }`。
///
/// `login_info_for` 的 `Err` 只表示 TLS 后端不可用（JS 那边 `getLoginInfo` 抛错 →
/// 落到路由的 `catch`，同样是 500），所以两种失败分别对应两种状态码。
/// `Result` 的 `Err` 是**已构造好的**应答，所以装箱：`Response` 很大，
/// clippy 的 `result_large_err` 不允许它裸着进 `Err`。
pub(super) async fn require_netease_login(
    state: &AppState,
) -> Result<(String, Value), Box<Response>> {
    let cookie = read_cookie(state);
    let info = match login_info_for(state, &cookie).await {
        Ok(info) => info,
        Err(error) => {
            return Err(Box::new(send_json(
                json!({ "error": error }),
                StatusCode::INTERNAL_SERVER_ERROR,
            )))
        }
    };
    let logged_in = info
        .get("loggedIn")
        .map(mineradio_core::js::js_truthy)
        .unwrap_or(false);
    let user_id = info.get("userId").cloned().unwrap_or(Value::Null);
    // `if (!info.loggedIn || !info.userId)` —— `userId` 是 0 或空串也算没登录。
    if !logged_in || !mineradio_core::js::js_truthy(&user_id) {
        return Err(Box::new(send_json(
            json!({ "error": "LOGIN_REQUIRED", "loggedIn": false }),
            StatusCode::UNAUTHORIZED,
        )));
    }
    Ok((cookie, info))
}

/// [`mineradio_core::netease_like::LikeIo`] 的 reqwest 实现。
pub(super) struct ReqwestLikeIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) uid: Value,
}

impl mineradio_core::netease_like::LikeIo for ReqwestLikeIo<'_> {
    fn seeds(&self) -> RequestSeeds {
        netease_seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    fn likelist_uid(&self) -> Option<Value> {
        if mineradio_core::js::js_truthy(&self.uid) {
            Some(self.uid.clone())
        } else {
            None
        }
    }

    async fn send(&self, built: &BuiltRequest) -> Result<LikeResponse, String> {
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if built.crypto != "api" {
            request = request.method("POST").body(built.body.clone());
        }
        match self.client.request_json(&built.url, &request).await {
            // `requestJson` 严格 `JSON.parse`：非 JSON 一律回落成空对象（上游的
            // 200 空体在网易云这边很常见，`body.code` 于是不存在 → code 走 200）。
            Ok(body) => Ok(LikeResponse { status: 200, body }),
            Err(error) => match error.status_code() {
                // 有状态码 = 上游答了（4xx / 5xx 也照样算「答了」），体原样交给编排层。
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
                    Ok(LikeResponse {
                        status: i64::from(status),
                        body,
                    })
                }
                // 没有状态码 = 根本没连上（JS 那边 `fetch` 是 reject）。
                None => Err(error.message()),
            },
        }
    }
}

/// `/api/song/like`：`like_song({ id, like, cookie })`。
///
/// JS 允许 GET（`body` 退化成空对象，参数全从 query 取），只管 `POST` 时读体。
pub(super) async fn netease_song_like(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::netease_like::{like_flag, like_song};

    let (cookie, info) = match require_netease_login(state).await {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let payload = body
        .and_then(|raw| serde_json::from_slice::<Value>(raw).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));

    // `const id = body.id || url.searchParams.get('id');`
    let id = payload
        .get("id")
        .filter(|value| mineradio_core::js::js_truthy(value))
        .cloned()
        .or_else(|| query.get("id").cloned())
        .unwrap_or(Value::Null);
    if !mineradio_core::js::js_truthy(&id) {
        return send_json(
            json!({ "error": "Missing song id" }),
            StatusCode::BAD_REQUEST,
        );
    }
    let next_like = like_flag(
        payload.get("like"),
        query.get("like").and_then(Value::as_str),
    );

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestLikeIo {
        client,
        uid: info.get("userId").cloned().unwrap_or(Value::Null),
    };
    match like_song(&io, &id, next_like, &cookie).await {
        Ok(payload) => send_json(payload, StatusCode::OK),
        Err(error) => send_json(json!({ "error": error }), StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// `/api/song/like/check`：先逐 id 问，问不出来退到 `likelist` 拉全表。
pub(super) async fn netease_song_like_check(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    use mineradio_core::netease_like::check_likes;

    let (cookie, info) = match require_netease_login(state).await {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    // `String(url.searchParams.get('ids') || url.searchParams.get('id') || '')`
    //
    // ⚠️ `get()` 返回空串时 `||` 也会落到下一个键，所以「`ids=` 空值」要当成没给。
    let raw = query
        .get("ids")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .or_else(|| query.get("id").and_then(Value::as_str))
        .unwrap_or("");

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestLikeIo {
        client,
        uid: info.get("userId").cloned().unwrap_or(Value::Null),
    };
    match check_likes(&io, Some(raw), &cookie).await {
        Ok(payload) => {
            // `ids` 为空时 core 回 `Missing song id` 那个体，JS 给的是 400。
            let missing = payload
                .get("error")
                .and_then(Value::as_str)
                .is_some_and(|text| text == "Missing song id");
            let status = if missing {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::OK
            };
            send_json(payload, status)
        }
        Err(error) => send_json(json!({ "error": error }), StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// [`mineradio_core::netease_user_playlists::UserPlaylistsIo`] 的 reqwest 实现。
pub(super) struct ReqwestUserPlaylistsIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl mineradio_core::netease_user_playlists::UserPlaylistsIo for ReqwestUserPlaylistsIo<'_> {
    fn seeds(&self) -> RequestSeeds {
        netease_seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn send(
        &self,
        built: &BuiltRequest,
    ) -> Result<mineradio_core::netease_user_playlists::PlaylistResponse, String> {
        use mineradio_core::netease_user_playlists::PlaylistResponse;

        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if built.crypto != "api" {
            request = request.method("POST").body(built.body.clone());
        }
        match self.client.request_json(&built.url, &request).await {
            Ok(body) => Ok(PlaylistResponse { status: 200, body }),
            Err(error) => match error.status_code() {
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
                    Ok(PlaylistResponse {
                        status: i64::from(status),
                        body,
                    })
                }
                None => Err(error.message()),
            },
        }
    }
}

/// `/api/user/playlists`：网易云「我的歌单」。
///
/// ⚠️ 未登录**不是** 401：这条回 200 + `{ loggedIn: false, playlists: [] }`
/// （红心那两条才是 401）。所以这里不用 `require_netease_login`。
pub(super) async fn netease_user_playlists(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    use mineradio_core::netease_user_playlists::{
        handle_user_playlists, PlaylistsLogin, PlaylistsQuery,
    };

    let cookie = read_cookie(state);
    let info = match login_info_for(state, &cookie).await {
        Ok(info) => info,
        // JS：`getLoginInfo()` 抛错 → 外层 `catch` → 500 `{ error, loggedIn: false, playlists: [] }`
        Err(error) => {
            return send_json(
                json!({ "error": error, "loggedIn": false, "playlists": [] }),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    };
    let login = PlaylistsLogin {
        logged_in: info
            .get("loggedIn")
            .map(mineradio_core::js::js_truthy)
            .unwrap_or(false),
        user_id: info.get("userId").cloned().unwrap_or(Value::Null),
    };

    // `url.searchParams.get('limit')` / `get('offset')`：缺键是 `null`。
    let limit = query.get("limit").and_then(Value::as_str);
    let offset = query.get("offset").and_then(Value::as_str);
    // `url.searchParams.has('paged')`：**有键就算**，`?paged=` 空值也算分页。
    let paged = query.contains_key("paged");

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "loggedIn": false, "playlists": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestUserPlaylistsIo { client };
    let query = PlaylistsQuery {
        limit,
        offset,
        paged,
    };
    match handle_user_playlists(&io, &login, query, &cookie).await {
        Ok(payload) => send_json(payload, StatusCode::OK),
        Err(error) => send_json(
            json!({ "error": error, "loggedIn": false, "playlists": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// [`mineradio_core::netease_playlist_edit::PlaylistEditIo`] 的 reqwest 实现。
pub(super) struct ReqwestPlaylistEditIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl mineradio_core::netease_playlist_edit::PlaylistEditIo for ReqwestPlaylistEditIo<'_> {
    fn seeds(&self) -> RequestSeeds {
        netease_seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn send(
        &self,
        built: &BuiltRequest,
    ) -> Result<mineradio_core::netease_playlist_edit::EditResponse, String> {
        use mineradio_core::netease_playlist_edit::EditResponse;

        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if built.crypto != "api" {
            request = request.method("POST").body(built.body.clone());
        }
        match self.client.request_json(&built.url, &request).await {
            Ok(body) => Ok(EditResponse { status: 200, body }),
            Err(error) => match error.status_code() {
                // 有状态码 = 上游答了（4xx / 5xx 也照样算「答了」），体原样交给编排层。
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
                    Ok(EditResponse {
                        status: i64::from(status),
                        body,
                    })
                }
                // 没有状态码 = 根本没连上（JS 那边 `request.js` 会包成 502 再 reject）。
                None => Err(error.message()),
            },
        }
    }
}

/// `/api/playlist/create`：建歌单。
///
/// ⚠️ 与 `/api/user/playlists` 不同，这条**未登录是 401**（`requireLogin`）。
pub(super) async fn netease_playlist_create(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::netease_playlist_edit::{handle_playlist_create, CreateRequest, EditLogin};

    let (cookie, info) = match require_netease_login(state).await {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    // `req.method === 'POST' ? await readRequestBody(req) : {}` —— 这里由 dispatch 保证
    // 只有 POST 才会带体过来（GET 时 `body` 是 `None`）。
    let payload = mineradio_core::request_body::parse_request_body(body);
    let login = EditLogin {
        logged_in: true,
        user_id: info.get("userId").cloned().unwrap_or(Value::Null),
    };
    let io = ReqwestPlaylistEditIo { client };
    let (payload, status) = handle_playlist_create(
        &io,
        &login,
        CreateRequest {
            body: &payload,
            query_name: query.get("name").and_then(Value::as_str),
            query_privacy: query.get("privacy").and_then(Value::as_str),
            cookie: &cookie,
        },
    )
    .await;
    send_json(payload, status_of(status))
}

/// `/api/playlist/add-song`：把单曲收藏进歌单。
///
/// 成功后要作废 `/api/playlist/tracks` 的曲目索引缓存 —— JS 路由的最后一步
/// `invalidateNeteasePlaylistTrackIndex(pid)`（`String(pid || '')` 作键）。
pub(super) async fn netease_playlist_add_song(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::netease_playlist_edit::{handle_add_song, AddSongRequest, EditLogin};

    let (cookie, info) = match require_netease_login(state).await {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let payload = mineradio_core::request_body::parse_request_body(body);
    let login = EditLogin {
        logged_in: true,
        user_id: info.get("userId").cloned().unwrap_or(Value::Null),
    };
    let io = ReqwestPlaylistEditIo { client };
    let (payload, status) = handle_add_song(
        &io,
        &login,
        AddSongRequest {
            body: &payload,
            query_pid: query.get("pid").and_then(Value::as_str),
            query_id: query.get("id").and_then(Value::as_str),
            query_ids: query.get("ids").and_then(Value::as_str),
            cookie: &cookie,
        },
    )
    .await;
    if payload.get("success") == Some(&Value::Bool(true)) {
        let key = payload
            .get("pid")
            .map(mineradio_core::js::js_string)
            .unwrap_or_default();
        if !key.is_empty() {
            state.track_index_cache.invalidate(&key);
        }
    }
    send_json(payload, status_of(status))
}

/// [`mineradio_core::netease_subscribe::SubscribeIo`] 的实现。
///
/// 出网那一套与 [`ReqwestPlaylistEditIo`] 完全一样（同一个 `HttpClient`、同一份
/// 状态码折叠），所以这里直接转调，不再抄一份。
impl mineradio_core::netease_subscribe::SubscribeIo for ReqwestPlaylistEditIo<'_> {
    fn seeds(&self) -> RequestSeeds {
        netease_seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn send(
        &self,
        built: &BuiltRequest,
    ) -> Result<mineradio_core::netease_playlist_edit::EditResponse, String> {
        <Self as mineradio_core::netease_playlist_edit::PlaylistEditIo>::send(self, built).await
    }
}

/// [`mineradio_core::netease_song_comments::CommentIo`] 的实现 —— 同样转调
/// [`ReqwestPlaylistEditIo`]（评论与订阅走的是同一套 weapi 出网）。
impl mineradio_core::netease_song_comments::CommentIo for ReqwestPlaylistEditIo<'_> {
    fn seeds(&self) -> RequestSeeds {
        netease_seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn send(
        &self,
        built: &BuiltRequest,
    ) -> Result<mineradio_core::netease_playlist_edit::EditResponse, String> {
        <Self as mineradio_core::netease_playlist_edit::PlaylistEditIo>::send(self, built).await
    }
}

/// [`mineradio_core::netease_podcast_my::PodcastIo`] 的实现 —— 与订阅那四条共用
/// 同一套出网（转调 [`ReqwestPlaylistEditIo`]）。
impl mineradio_core::netease_podcast_my::PodcastIo for ReqwestPlaylistEditIo<'_> {
    fn seeds(&self) -> RequestSeeds {
        netease_seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn send(
        &self,
        built: &BuiltRequest,
    ) -> Result<mineradio_core::netease_playlist_edit::EditResponse, String> {
        <Self as mineradio_core::netease_playlist_edit::PlaylistEditIo>::send(self, built).await
    }
}

/// `/api/podcast/search`：按关键词搜播客电台。
///
/// 不需要登录（未登录也照搜，只是 cookie 为空）。
pub(super) async fn netease_podcast_search(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    use mineradio_core::netease_podcast_my::{handle_podcast_search, PodcastSearchRequest};

    // `const kw = String(...).trim(); if (!kw) { sendJSON(res, { podcasts: [] }); return; }`
    // —— 空关键词**零出网**，所以这条判在拿 client 之前。
    let keywords = query.get("keywords").and_then(Value::as_str).unwrap_or("");
    if keywords.trim().is_empty() {
        return send_json(json!({ "podcasts": [] }), StatusCode::OK);
    }

    let cookie = read_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "podcasts": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestPlaylistEditIo { client };
    let (payload, status) = handle_podcast_search(
        &io,
        &PodcastSearchRequest {
            keywords,
            query_limit: query.get("limit").and_then(Value::as_str),
            cookie: &cookie,
        },
    )
    .await;
    send_json(payload, status_of(status))
}

/// `/api/podcast/my`：三条集合的 meta。
///
/// ⚠️ 与红心 / 订阅那些守卫**不同**：未登录是 **200 + 三条空集合**（`getLoginInfo`
/// 而不是 `requireLogin`）。
pub(super) async fn netease_podcast_my(state: &AppState) -> Response {
    use mineradio_core::netease_podcast_my::{handle_podcast_my, PodcastMyRequest};

    let cookie = read_cookie(state);
    let info = match login_info_for(state, &cookie).await {
        Ok(info) => info,
        Err(error) => {
            return send_json(
                json!({ "error": error, "collections": [] }),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    };
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "collections": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestPlaylistEditIo { client };
    let (payload, status) = handle_podcast_my(
        &io,
        &PodcastMyRequest {
            logged_in: info
                .get("loggedIn")
                .map(mineradio_core::js::js_truthy)
                .unwrap_or(false),
            user_id: info.get("userId").cloned().unwrap_or(Value::Null),
            cookie: &cookie,
        },
    )
    .await;
    send_json(payload, status_of(status))
}

/// `/api/podcast/my/items`：单条集合的完整列表。
///
/// 未登录同样是 **200 + `{loggedIn:false, items:[]}`**；但**登录之后**上游挂掉是
/// 500（这条没有 `my` 那层 try/catch）。
pub(super) async fn netease_podcast_my_items(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    use mineradio_core::netease_podcast_my::{handle_podcast_my_items, PodcastMyItemsRequest};

    let cookie = read_cookie(state);
    let info = match login_info_for(state, &cookie).await {
        Ok(info) => info,
        Err(error) => {
            return send_json(
                json!({ "error": error, "items": [] }),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    };
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "items": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestPlaylistEditIo { client };
    let (payload, status) = handle_podcast_my_items(
        &io,
        &PodcastMyItemsRequest {
            logged_in: info
                .get("loggedIn")
                .map(mineradio_core::js::js_truthy)
                .unwrap_or(false),
            user_id: info.get("userId").cloned().unwrap_or(Value::Null),
            query_key: query.get("key").and_then(Value::as_str),
            query_limit: query.get("limit").and_then(Value::as_str),
            query_offset: query.get("offset").and_then(Value::as_str),
            cookie: &cookie,
        },
    )
    .await;
    send_json(payload, status_of(status))
}

/// `/api/album/subscribe`：收藏 / 取消收藏专辑。
pub(super) async fn netease_album_subscribe(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::netease_subscribe::{handle_album_subscribe, SubscribeRequest};

    let (cookie, _info) = match require_netease_login(state).await {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let payload = mineradio_core::request_body::parse_request_body(body);
    let io = ReqwestPlaylistEditIo { client };
    let (payload, status) = handle_album_subscribe(
        &io,
        &SubscribeRequest {
            body: &payload,
            primary_key: "id",
            secondary_key: "albumId",
            query_id: query.get("id").and_then(Value::as_str),
            query_subscribed: query.get("subscribed").and_then(Value::as_str),
            cookie: &cookie,
        },
    )
    .await;
    send_json(payload, status_of(status))
}

/// `/api/album/subscribe/check`：在「已收藏专辑」里翻页找命中的 id。
///
/// 不读体（JS 那边也没有读过 —— 参数只从 query 来）。
pub(super) async fn netease_album_subscribe_check(
    state: &AppState,
    query: &Map<String, Value>,
) -> Response {
    use mineradio_core::netease_subscribe::{handle_album_subscribe_check, SubscribeCheckRequest};

    let (cookie, _info) = match require_netease_login(state).await {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestPlaylistEditIo { client };
    let (payload, status) = handle_album_subscribe_check(
        &io,
        &SubscribeCheckRequest {
            query_ids: query.get("ids").and_then(Value::as_str),
            query_id: query.get("id").and_then(Value::as_str),
            cookie: &cookie,
        },
    )
    .await;
    send_json(payload, status_of(status))
}

/// `/api/playlist/subscribe`：收藏 / 取消收藏歌单。
pub(super) async fn netease_playlist_subscribe(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::netease_subscribe::{handle_playlist_subscribe, SubscribeRequest};

    let (cookie, _info) = match require_netease_login(state).await {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let payload = mineradio_core::request_body::parse_request_body(body);
    let io = ReqwestPlaylistEditIo { client };
    let (payload, status) = handle_playlist_subscribe(
        &io,
        &SubscribeRequest {
            body: &payload,
            primary_key: "id",
            secondary_key: "playlistId",
            query_id: query.get("id").and_then(Value::as_str),
            query_subscribed: query.get("subscribed").and_then(Value::as_str),
            cookie: &cookie,
        },
    )
    .await;
    send_json(payload, status_of(status))
}

/// `/api/song/comments/like`：给某条歌曲评论点赞 / 取消点赞。
pub(super) async fn netease_song_comment_like(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::netease_subscribe::{handle_song_comment_like, CommentLikeRequest};

    let (cookie, _info) = match require_netease_login(state).await {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let payload = mineradio_core::request_body::parse_request_body(body);
    let io = ReqwestPlaylistEditIo { client };
    let (payload, status) = handle_song_comment_like(
        &io,
        &CommentLikeRequest {
            body: &payload,
            query_id: query.get("id").and_then(Value::as_str),
            // ⚠️ query 只认 `commentId`，`?cid=` 取不到（JS 源码就是这样）。
            query_comment_id: query.get("commentId").and_then(Value::as_str),
            query_liked: query.get("liked").and_then(Value::as_str),
            cookie: &cookie,
        },
    )
    .await;
    send_json(payload, status_of(status))
}

/// `/api/song/comments`：网易云歌曲评论的读（GET，不需要登录）与写（POST，要登录）。
///
/// GET 的 cookie 直接读 `.cookie` 文件 —— **不走** [`require_netease_login`]，因为那条会
/// 为了判登录再出一次网（`/api/login/status` 的 `user/account`），而 JS 的 GET 分支
/// 根本没过 `requireLogin`。
pub(super) async fn netease_song_comments(
    state: &AppState,
    query: &Map<String, Value>,
    method: &Method,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::netease_song_comments::{handle_song_comments, SongCommentRequest};

    let post = *method == Method::POST;
    let cookie = if post {
        match require_netease_login(state).await {
            Ok((cookie, _info)) => cookie,
            Err(response) => return *response,
        }
    } else {
        read_cookie(state)
    };
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable", "comments": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    // `req.method === 'POST' ? await readRequestBody(req) : {}`
    let payload = if post {
        mineradio_core::request_body::parse_request_body(body)
    } else {
        Value::Object(Map::new())
    };
    let io = ReqwestPlaylistEditIo { client };
    let (payload, status) = handle_song_comments(
        &io,
        &SongCommentRequest {
            post,
            body: &payload,
            query,
            cookie: &cookie,
        },
    )
    .await;
    send_json(payload, status_of(status))
}

// ---------------------------------------------------------------------------
// 登录态（`/api/login/status`）
// ---------------------------------------------------------------------------

/// `login_status` / `user_account` 各自的超时（JS：`promiseWithTimeout(…, 2400)`）。
pub(super) const LOGIN_PROBE_TIMEOUT_MS: u64 = 2_400;

/// VIP 补全的超时（JS：`promiseWithTimeout(…, 1800)`）。
pub(super) const LOGIN_VIP_TIMEOUT_MS: u64 = 1_800;

/// `neteaseLoginInfoCache`：进程级、按 cookie 的 30 秒结果缓存。
///
/// JS 里是模块级 `let`，进程重启才清空 —— 用 `OnceLock` 对齐，而不是挂进 [`AppState`]
/// （后者每个测试实例各一份，语义就不一样了）。
pub(super) fn login_cache() -> &'static LoginInfoCache {
    static CACHE: std::sync::OnceLock<LoginInfoCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(LoginInfoCache::new)
}

/// `/api/login/status`：`getLoginInfo()`。
///
/// 没有 cookie 就**不问上游**，直接给未登录体（`getLoginInfo` 第一句就是早退）。
/// 有 cookie 时先查 30 秒缓存，再走 [`fetch_login_info`] 的编排；凭据失效
/// （`isNeteaseAuthInvalidPayload`）要落一次 `saveCookie('')` 的副作用，并且
/// **不写缓存**（JS 里 `saveCookie` 顺手清了缓存，而缓存写入还要求
/// `userCookie === cookieKey`，此时已经不等了）。
pub(super) async fn netease_login_status(state: &AppState) -> Response {
    let cookie = read_cookie(state);
    if cookie.is_empty() {
        return send_json(logged_out_info_without_cookie(), StatusCode::OK);
    }
    match login_info_for(state, &cookie).await {
        Ok(info) => send_json(info, StatusCode::OK),
        Err(error) => send_json(json!({ "error": error }), StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// `getLoginInfo()`：带 30 秒缓存与「凭据失效落一次清 cookie」的副作用。
///
/// 三条路由共用（`/api/login/status`、`/api/discover/home`、以及以后要读登录态的）。
///
/// `Err` 只表示 TLS 后端不可用（JS 那边是 `fetch` 抛错 → 路由 500）；登录态探测本身
/// **不抛**：上游挂了会走兜底 `{ loggedIn: false, … }`。
pub(super) async fn login_info_for(state: &AppState, cookie: &str) -> Result<Value, String> {
    if cookie.is_empty() {
        return Ok(logged_out_info_without_cookie());
    }
    let cache = login_cache();
    let now = now_ms();
    if let Some(hit) = cache.read(cookie, now) {
        return Ok(hit);
    }
    let Some(client) = state.http.as_deref() else {
        return Err("TLS backend unavailable".to_string());
    };
    let io = ReqwestLoginIo {
        client,
        cookie: cookie.to_string(),
    };
    let outcome = fetch_login_info(&io, cookie, now).await;
    if outcome.clear_cookie {
        write_cookie(state, "");
        cache.clear();
    } else {
        cache.write(cookie, &outcome.info, now);
    }
    Ok(outcome.info)
}

/// [`LoginIo`] 的 reqwest 实现。
///
/// 四条上游都是 `weapi`，且都要带 cookie（`createOption(query, 'weapi')`）。
///
/// ⚠️ `LoginResponse.cookie` 恒为 `null`：[`HttpClient`] 的 `request_text` 只回正文，
/// 拿不到 `Set-Cookie`。`/api/login/status` 这条用不到它（只有扫码那条要靠它存凭据），
/// 等搬 `/api/login/qr/check` 时再给客户端补一个带头版本。
pub(super) struct ReqwestLoginIo<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) cookie: String,
}

impl ReqwestLoginIo<'_> {
    /// 这次请求要带的 cookie：**参数优先**（JS 的 `query.cookie` 覆盖全局 `userCookie`），
    /// 参数为空才退回结构体里那份。
    ///
    /// `/api/login/cookie` 与 `/api/login/qr/check` 都是「先把新 cookie 存进 `userCookie`，
    /// 再用它探测」—— core 把新值当参数传下来，所以这里必须听参数的。
    fn cookie_for(&self, cookie: &str) -> String {
        if cookie.is_empty() {
            self.cookie.clone()
        } else {
            cookie.to_string()
        }
    }

    async fn send(
        &self,
        uri: &str,
        data: Value,
        timeout_ms: u64,
        cookie: &str,
    ) -> Result<LoginResponse, String> {
        use mineradio_core::netease_request::{build_request, NeteaseConfig, RequestOptions};

        let seeds = netease_seeds();
        let effective = self.cookie_for(cookie);
        let options = RequestOptions {
            crypto: "weapi".to_string(),
            cookie: if effective.is_empty() {
                Value::Null
            } else {
                Value::String(effective)
            },
            ua: DESKTOP_CHROME_UA.to_string(),
            real_ip: String::new(),
            e_r: None,
            domain: String::new(),
            check_token: false,
            headers: Vec::new(),
        };
        let built = build_request(uri, &data, &options, &seeds, &NeteaseConfig::default());
        let mut request = HttpRequest::get().timeout(std::time::Duration::from_millis(timeout_ms));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        request = request.method("POST").body(built.body.clone());
        match self.client.request_text(&built.url, &request).await {
            Ok(text) => Ok(LoginResponse {
                body: serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)),
                cookie: Value::Null,
            }),
            // 非 2xx 也要把 body 交出去：网易云的「未登录」常常是 4xx + JSON 正文，
            // 靠 `isNeteaseAuthInvalidPayload` 判定，抛错就丢了这条信息。
            Err(error) => match error.status_code() {
                Some(_) => {
                    let text = error.body().unwrap_or_default().to_string();
                    Ok(LoginResponse {
                        body: serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)),
                        cookie: Value::Null,
                    })
                }
                None => Err(error.message()),
            },
        }
    }
}

impl LoginIo for ReqwestLoginIo<'_> {
    async fn login_status(&self, cookie: &str, _now_ms: f64) -> Result<LoginResponse, String> {
        // 模块层在 `code === 200` 时把整份 body 塞进 `data`，这里照抄。
        let response = self
            .send(LOGIN_STATUS_URI, json!({}), LOGIN_PROBE_TIMEOUT_MS, cookie)
            .await?;
        Ok(LoginResponse {
            body: wrap_login_status_body(response.body),
            cookie: response.cookie,
        })
    }

    async fn user_account(&self, cookie: &str, _now_ms: f64) -> Result<LoginResponse, String> {
        self.send(USER_ACCOUNT_URI, json!({}), LOGIN_PROBE_TIMEOUT_MS, cookie)
            .await
    }

    async fn vip_info_v2(
        &self,
        uid: &str,
        cookie: &str,
        _now_ms: f64,
    ) -> Result<LoginResponse, String> {
        self.send(
            VIP_INFO_V2_URI,
            json!({ "userId": uid }),
            LOGIN_VIP_TIMEOUT_MS,
            cookie,
        )
        .await
    }

    async fn vip_info(
        &self,
        uid: &str,
        cookie: &str,
        _now_ms: f64,
    ) -> Result<LoginResponse, String> {
        self.send(
            VIP_INFO_URI,
            json!({ "userId": uid }),
            LOGIN_VIP_TIMEOUT_MS,
            cookie,
        )
        .await
    }
}

/// `/api/login/cookie`：手填 cookie 直接登录。
///
/// 顺序照 JS：校验 `MUSIC_U` → 落盘（顺带清缓存）→ 再探测登录态。
/// 探测没成功但有 cookie 时给「待同步资料」的乐观应答（`pendingProfile`）。
pub(super) async fn netease_login_cookie(state: &AppState, body: Option<&[u8]>) -> Response {
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "loggedIn": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let body = body.map(parse_json_or_form).unwrap_or_else(|| json!({}));
    // 结构体里的 cookie 留空：每个探测请求都由 core 把「刚存进去的值」当参数传下来。
    let io = ReqwestLoginIo {
        client,
        cookie: String::new(),
    };
    match submit_cookie(&io, login_cache(), &body, now_ms()).await {
        Ok(outcome) => {
            if let Some(saved) = &outcome.saved {
                write_cookie(state, saved);
            }
            // `saveCookie('')` 的那一次（探测判出失效）排在上面那次之后。
            if outcome.cleared {
                write_cookie(state, "");
            }
            let status = if outcome.invalid {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::OK
            };
            send_json(outcome.payload, status)
        }
        Err(message) => send_json(
            json!({ "loggedIn": false, "error": message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/login/qr/key`：拿一个扫码用的 `unikey`。
pub(super) async fn netease_qr_key(state: &AppState) -> Response {
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQrLoginIo { client };
    match create_qr_key(&io, now_ms()).await {
        Ok(payload) => send_json(payload, StatusCode::OK),
        Err(message) => send_json(
            json!({ "error": message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/login/qr/create`：把 `key` 编成二维码（本地算，不出网）。
///
/// 缺 `key` 时路由拿到的是 `null`，`codekey=null` 原样进 URL —— JS 的模板串就是这样。
pub(super) fn netease_qr_create(query: &Map<String, Value>) -> Response {
    let key = query.get("key").cloned().unwrap_or(Value::Null);
    match create_qr_payload(&key) {
        Ok(payload) => send_json(payload, StatusCode::OK),
        Err(message) => send_json(
            json!({ "error": message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/login/qr/check`：轮询扫码状态；803 时把 `Set-Cookie` 落盘并补资料。
pub(super) async fn netease_qr_check(state: &AppState, query: &Map<String, Value>) -> Response {
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let key = query.get("key").cloned().unwrap_or(Value::Null);
    // 803 但这一趟没带 cookie 时，探测用的还是**旧**的 userCookie。
    let current_cookie = read_cookie(state);
    let io = ReqwestQrLoginIo { client };
    match check_qr_login(&io, login_cache(), &key, &current_cookie, now_ms()).await {
        Ok(outcome) => {
            if let Some(saved) = &outcome.saved {
                write_cookie(state, saved);
            }
            if outcome.cleared {
                write_cookie(state, "");
            }
            send_json(outcome.payload, StatusCode::OK)
        }
        Err(message) => send_json(
            json!({ "error": message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/logout` 的超时。JS 这条没包 `promiseWithTimeout`（axios 默认不超时），
/// 给一个与扫码同档的上限，免得上游抽风时把请求挂住 —— 应答反正不受影响。
pub(super) const LOGOUT_TIMEOUT_MS: u64 = 10_000;

/// [`LogoutIo`] 的 reqwest 实现。
///
/// 🔴 与 [`ReqwestLoginIo`] 的关键差别：`crypto` 是**空串**。
/// `module/logout.js` 是 `createOption(query)` —— 没传 `'weapi'` 实参，于是
/// `request.js` 按 `APP_CONF.encrypt = true` 落成 **eapi**（`/eapi/logout`）。
/// 照抄成 `weapi` 会打到 `/weapi/logout`，上游直接 404。
///
/// 应答体没人看（路由只 `await`），所以连 `Set-Cookie` 都不用取。
pub(super) struct ReqwestLogoutIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl LogoutIo for ReqwestLogoutIo<'_> {
    async fn logout(&self, cookie: &Value) -> Result<LoginResponse, String> {
        let built = build_logout_request(
            cookie,
            DESKTOP_CHROME_UA,
            &netease_seeds(),
            &NeteaseConfig::default(),
        );
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(LOGOUT_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        request = request.method("POST").body(built.body.clone());
        match self.client.request_text(&built.url, &request).await {
            Ok(text) => Ok(LoginResponse {
                body: serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)),
                cookie: Value::Null,
            }),
            // 非 2xx 也算「通知到了」：路由不看应答，`perform_logout` 连 `Err` 都吞。
            Err(error) => match error.status_code() {
                Some(_) => Ok(LoginResponse {
                    body: Value::Null,
                    cookie: Value::Null,
                }),
                None => Err(error.message()),
            },
        }
    }
}

/// `/api/logout`：尽力通知上游 → 清本地凭据 → 恒回 `{ ok: true }`。
///
/// 顺序不能反：上游那趟要还带着旧 cookie（`saveCookie('')` 在请求之后）。
/// `saveCookie` 顺手清的登录态缓存，对应 [`login_cache`] 的 `clear()`。
pub(super) async fn netease_logout(state: &AppState) -> Response {
    let cookie = read_cookie(state);
    let payload = match state.http.as_deref() {
        Some(client) => perform_logout(&ReqwestLogoutIo { client }, &cookie).await,
        // TLS 后端没起来时跳过上游那趟：登出本来就是本地行为，
        // 没有理由因为「通知发不出去」把用户留在登录态。
        None => logout_payload(),
    };
    write_cookie(state, "");
    login_cache().clear();
    send_json(payload, StatusCode::OK)
}

/// 扫码两条上游的超时（`HttpClient` 的默认档：JS 这边没包 `promiseWithTimeout`）。
pub(super) const QR_TIMEOUT_MS: u64 = 10_000;

/// [`QrLoginIo`] 的 reqwest 实现。
///
/// 🔴 与 [`ReqwestLoginIo`] 的关键差别：这里**必须**用 `request_bytes`，因为 803 的凭据
/// 就在 `Set-Cookie` 里；`request_text` 只回正文，拿不到等于白扫。
///
/// 两次调用都不带 `userCookie`：`login_qr_key({timestamp})` 和
/// `login_qr_check({key, noCookie: true, timestamp})` 都没把 `cookie` 传进 `createOption`，
/// 请求里那套 cookie 是模块的设备参数（`os` / `appver` / `WNMCID`…）。
/// 顺带一提，`noCookie` 这个参数在包里**没有任何读取点**，写不写都一样。
pub(super) struct ReqwestQrLoginIo<'a> {
    pub(super) client: &'a HttpClient,
}

impl ReqwestQrLoginIo<'_> {
    /// 发一条扫码请求，连 `Set-Cookie` 一起带回来：`(body, cookie 数组)`。
    async fn send(&self, uri: &str, data: Value) -> Result<(Value, Value), String> {
        use mineradio_core::netease_request::{build_request, NeteaseConfig, RequestOptions};

        let seeds = netease_seeds();
        let options = RequestOptions {
            crypto: "weapi".to_string(),
            // 不带用户 cookie —— JS 这两次都没传。
            cookie: Value::Null,
            ua: DESKTOP_CHROME_UA.to_string(),
            real_ip: String::new(),
            e_r: None,
            domain: String::new(),
            check_token: false,
            headers: Vec::new(),
        };
        let built = build_request(uri, &data, &options, &seeds, &NeteaseConfig::default());
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(QR_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        request = request.method("POST").body(built.body.clone());

        let raw = self
            .client
            .request_bytes(&built.url, &request)
            .await
            .map_err(|error| error.message())?;
        let text = String::from_utf8_lossy(&raw.body).into_owned();
        let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
        let cookie = raw
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, value)| Value::from(value.clone()))
            .collect::<Vec<_>>();
        Ok((body, Value::Array(cookie)))
    }
}

/// `check_qr_login` 既要扫码两条上游、也要身份探测那一组，所以两个 trait 都得实现。
///
/// 探测部分直接借用 [`ReqwestLoginIo`] —— 只是把同一个 client 包一层，
/// cookie 全部由参数传进来（扫码这条路上没有「全局 userCookie」的位置）。
impl LoginIo for ReqwestQrLoginIo<'_> {
    async fn login_status(&self, cookie: &str, now_ms: f64) -> Result<LoginResponse, String> {
        ReqwestLoginIo {
            client: self.client,
            cookie: String::new(),
        }
        .login_status(cookie, now_ms)
        .await
    }

    async fn user_account(&self, cookie: &str, now_ms: f64) -> Result<LoginResponse, String> {
        ReqwestLoginIo {
            client: self.client,
            cookie: String::new(),
        }
        .user_account(cookie, now_ms)
        .await
    }

    async fn vip_info_v2(
        &self,
        uid: &str,
        cookie: &str,
        now_ms: f64,
    ) -> Result<LoginResponse, String> {
        ReqwestLoginIo {
            client: self.client,
            cookie: String::new(),
        }
        .vip_info_v2(uid, cookie, now_ms)
        .await
    }

    async fn vip_info(
        &self,
        uid: &str,
        cookie: &str,
        now_ms: f64,
    ) -> Result<LoginResponse, String> {
        ReqwestLoginIo {
            client: self.client,
            cookie: String::new(),
        }
        .vip_info(uid, cookie, now_ms)
        .await
    }
}

impl QrLoginIo for ReqwestQrLoginIo<'_> {
    async fn qr_key(&self, _now_ms: f64) -> Result<LoginResponse, String> {
        let (body, cookie) = self.send(QR_KEY_URI, json!({ "type": 3 })).await?;
        // 模块层：`body: { data: result.body, code: 200 }`。
        Ok(LoginResponse {
            body: json!({ "data": body, "code": 200 }),
            cookie,
        })
    }

    async fn qr_check(&self, key: &Value, _now_ms: f64) -> Result<LoginResponse, String> {
        // `{ key, type: 3 }` —— key 可能是 `null`（路由没带参数时）。
        let data = json!({ "key": key, "type": 3 });
        match self.send(QR_CHECK_URI, data).await {
            Ok((body, cookie)) => {
                // 模块层：`body: { ...result.body, cookie: result.cookie.join(';') }`。
                let mut map = match body {
                    Value::Object(map) => map,
                    _ => Map::new(),
                };
                map.insert("cookie".to_string(), Value::from(cookie_string(&cookie)));
                Ok(LoginResponse {
                    body: Value::Object(map),
                    cookie,
                })
            }
            // 🔴 `module/login_qr_check.js` 的 catch 引用的是 try 里的 `let result` ——
            // 上游一失败抛的其实是 `ReferenceError: result is not defined`，路由的
            // catch 把它原样塞进 `{ error: err.message }`。照抄，别「修」成空 body。
            Err(_) => Err("result is not defined".to_string()),
        }
    }
}

/// `result.cookie.join(';')`（模块层塞进 body 的那份）。
pub(super) fn cookie_string(cookie: &Value) -> String {
    cookie
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_str().unwrap_or("").to_string())
                .collect::<Vec<_>>()
                .join(";")
        })
        .unwrap_or_default()
}
