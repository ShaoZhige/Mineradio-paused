//! 已搬移的 `/api` handler。
//!
//! 这一层只放**不需要登录态、不需要平台账号**的那些路由 —— 它们的判定全在
//! [`mineradio_core`] 里录过回放，这里只负责把字节搬来搬去。
//!
//! 每条都被 [`api::resolve_api`] 认定成"已登记"，然后在这里被认领；
//! 返回 `None` 表示"这条还没搬"，由调用方回 501。
//!
//! ## 两条流路由的取舍
//!
//! `/api/audio` 与 `/api/cover` 都是**整段缓冲**再一次性写出去，而 JS 版是一边收一边吐。
//! 差别在首字节延迟与峰值内存（一首 40 MB 的 FLAC 会整份进内存）。换成流式要给
//! [`mineradio_http::HttpClient`] 加一个 `bytes_stream`，并把 Node 那套
//! "socket 空闲 9 秒 / 12 秒"的超时语义重新表达一遍 —— 那是独立的一刀，
//! 现在先保证**字节与头完全正确**，性能留到 P4 的音频链路专项里做。

use std::future::Future;

use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Map, Value};
use url::form_urlencoded;

use crate::SpotifyCdp;
use mineradio_core::app_info::app_version_body;
use mineradio_core::audio_proxy::{
    audio_proxy_headers, audio_range_plan, audio_upstream_headers, cover_response_headers,
    decrypted_audio_content_type, is_valid_cover_url, qishui_audio_cache_key,
    split_qishui_auth_url, CachedDecryptedAudio, INVALID_COVER_URL_BODY, MISSING_AUDIO_URL_BODY,
};
use mineradio_core::beatmap_cache::{
    beat_cache_root_info, beat_cache_status_body, beat_map_cache_file_name,
    compact_beat_map_cache_payload, node_path_root, resolve_beat_cache_dir,
};
use mineradio_core::kugou_login::{self, KugouLoginIo, KugouRequest};
use mineradio_core::listen_report::normalize_listen_report_provider;
use mineradio_core::listen_report::{
    handle_platform_listen_report, QishuiReportRequest, QishuiRequestError, RouteError,
};
use mineradio_core::netease_album::{AlbumIo, AlbumResponse};
use mineradio_core::netease_artist::{ArtistIo, ArtistResponse};
use mineradio_core::netease_like::LikeResponse;
use mineradio_core::netease_login::{
    fetch_login_info, logged_out_info_without_cookie, wrap_login_status_body, LoginInfoCache,
    LoginIo, LoginResponse, LOGIN_STATUS_URI, USER_ACCOUNT_URI, VIP_INFO_URI, VIP_INFO_V2_URI,
};
use mineradio_core::netease_login_qr::{
    check_qr_login, create_qr_key, create_qr_payload, submit_cookie, QrLoginIo, QR_CHECK_URI,
    QR_KEY_URI,
};
use mineradio_core::netease_logout::{
    build_logout_request, logout_payload, perform_logout, LogoutIo,
};
use mineradio_core::netease_lyric::{LyricIo, LyricResponse};
use mineradio_core::netease_playlist_tracks::{PlaylistIo, PlaylistResponse};
use mineradio_core::netease_request::BuiltRequest;
use mineradio_core::netease_request::{NeteaseConfig, RequestSeeds};
use mineradio_core::netease_search::{NeteaseResponse, SearchIo};
use mineradio_core::netease_song_url::{SongUrlIo, UrlResponse};
use mineradio_core::platform_capabilities::{api_has_login_cookie, platform_capabilities_body};
use mineradio_core::podcast_detail::{
    build_podcast_detail_body, build_podcast_programs_body, clamp_program_limit,
    clamp_program_offset, podcast_radio_id, PodcastDetailIo, DJ_DETAIL_URI, DJ_PROGRAM_URI,
};
use mineradio_core::podcast_hot::{PodcastIo, PodcastResponse};
use mineradio_core::qishui_extra;
use mineradio_core::qishui_library::{self, QishuiLibraryIo};
use mineradio_core::qishui_status::{self, OAuthInput, StatusDeps};
use mineradio_core::qq_artist_album::{
    handle_qq_album_detail, handle_qq_artist_detail, QqArtistAlbumIo,
};
use mineradio_core::qq_login::{self, parse_json_text, QqLoginIo};
use mineradio_core::qq_playback::{self, QqHttpCall, QqPlaybackIo};
use mineradio_core::qq_playlist::{
    self, handle_qq_playlist_tracks, handle_qq_user_playlists, QqPlaylistIo,
};
use mineradio_core::update_fetch::{UpdateIo, UpdateResponse};
use mineradio_core::weather_ip_location::{
    fetch_ip_weather_location, IpLocationIo, WEATHER_IP_LOCATION_TIMEOUT_MS,
};
use mineradio_http::ua::DESKTOP_CHROME_UA;
use mineradio_http::{HttpClient, Request as HttpRequest};
use mineradio_log::{Fields, Level};

use crate::api::send_json;
use crate::AppState;

/// 音频转发给上游的超时（`fetchWithTimeout(audioUrl, …, 9000)`）。
const AUDIO_UPSTREAM_TIMEOUT_MS: u64 = 9_000;

/// `/api/beatmap/cache` POST 的请求体上限。JS 侧的 `readRequestBody` 也是按流累积，
/// 没有显式上限；这里给一个宽松值，只防"把整个内存吃光"。
const BEATMAP_CACHE_BODY_LIMIT: usize = 8 * 1024 * 1024;
/// `/api/podcast/dj-beatmap` 的单次分析预算。
///
/// JS 侧这里没有显式超时（`fetch` 默认无限等），但一条 2 小时的播客要取 100 MB 再整段
/// 解码，几分钟是常态。给 5 分钟：短到能拦住挂死的上游，长到不会误杀真实分析。
const DJ_BEATMAP_TIMEOUT_MS: u64 = 300_000;

/// `dj_pipeline::AudioIo` 的 reqwest 实现。
///
/// 与 JS 的差别只有一处：JS 用 `resp.body.getReader()` 流式喂解码器，这里
/// [`HttpClient::request_bytes`] 会把整份音频一次性读进内存，再按 64 KiB 切成「块」交给
/// 编排层（`decode.chunks` 这个调试字段因此与 Node 的流块数同量级）。
/// 一首 2 小时 128 kbps 的播客约 115 MB —— 与 `/api/audio` 那条整段缓冲同一笔账，
/// 流式改造留到 P4 的音频链路专项。
struct ReqwestAudioIo<'a> {
    client: &'a HttpClient,
}

impl ReqwestAudioIo<'_> {
    fn request(&self, user_agent: Option<&str>, range: Option<&str>) -> HttpRequest {
        let mut request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(DJ_BEATMAP_TIMEOUT_MS))
            .header(
                "User-Agent",
                user_agent.unwrap_or(mineradio_core::dj_pipeline::DEFAULT_UA),
            )
            // JS 两条取流分支都恒带这个 Referer，缺了网易云的 CDN 会回 403。
            .header("Referer", "https://music.163.com/");
        if let Some(value) = range {
            request = request.header("Range", value);
        }
        request
    }
}

impl mineradio_core::dj_pipeline::AudioIo for ReqwestAudioIo<'_> {
    async fn head_content_length(&self, url: &str, user_agent: Option<&str>) -> Option<f64> {
        // HEAD 失败 / 没这个头 / 不是数字，全都退成 `None` —— 编排层静默回落到整段分析。
        let request = self.request(user_agent, None).method("HEAD");
        let raw = self.client.request_bytes(url, &request).await.ok()?;
        raw.header("content-length")
            .and_then(|value| value.trim().parse::<f64>().ok())
            .filter(|value| value.is_finite() && *value > 0.0)
    }

    async fn fetch(
        &self,
        url: &str,
        user_agent: Option<&str>,
        range: Option<&str>,
    ) -> Result<mineradio_core::dj_pipeline::FetchedAudio, String> {
        let request = self.request(user_agent, range);
        let raw = self
            .client
            .request_bytes(url, &request)
            .await
            .map_err(|error| error.message())?;
        let body = raw.body;
        let chunks = body
            .chunks(64 * 1024)
            .map(|chunk| chunk.to_vec())
            .collect::<Vec<_>>();
        Ok(mineradio_core::dj_pipeline::FetchedAudio {
            status: raw.status,
            // JS 判的是 `resp.body` 存不存在：只有 204 / 205 这类「规范上不许带体」的
            // 响应才没有流。200 + 0 字节仍然算有体（走完 while 循环就结束）。
            has_body: !matches!(raw.status, 204 | 205),
            chunks,
        })
    }
}

/// 认领一条路由。`None` = 没搬，调用方回 501。
pub(crate) async fn dispatch(state: &AppState, req: axum::extract::Request) -> Option<Response> {
    let path = req.uri().path().to_string();
    let query = parse_query(req.uri().query());
    let method = req.method().clone();
    // 🔴 `&Request` 不能带过 `await`：`axum::body::Body` 是 `Send` 但不是 `Sync`，
    // 于是 `&Request<Body>` 不是 `Send`，整个 handler 的 future 就不是 `Send`。
    // 所以 Range 要在 await 之前取成 owned 的 `String`。
    let range = req
        .headers()
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    // 需要请求体的两条：beatmap 缓存的 POST 与 cuefield 反馈的 POST。
    let body = if (path == "/api/beatmap/cache" && method == Method::POST)
        || (path == "/api/cuefield/feedback" && method == Method::POST)
        // `/api/login/cookie` 是 POST JSON（没有方法校验，与 JS 的路由一致）。
        || path == "/api/login/cookie"
        || path == "/api/qq/login/cookie"
        || path == "/api/kugou/login/cookie"
        // `/api/spotify/config` 是 POST JSON，缺体时按空对象处理（校验自然走到
        // "Client ID 不合法"，与 JS 的 `input = {}` 一致）。
        || (path == "/api/spotify/config" && method == Method::POST)
        // `/api/apple-music/request` 是 POST JSON（`{operation, params}`）。
        || path == "/api/apple-music/request"
        // `/api/song/like` 只在 POST 时读体（GET 全靠 query，与 JS 的
        // `req.method === 'POST' ? await readRequestBody(req) : {}` 一致）。
        || (path == "/api/song/like" && method == Method::POST)
        // 建歌单 / 收藏单曲同理：只有 POST 才读体。
        || ((path == "/api/playlist/create" || path == "/api/playlist/add-song")
            && method == Method::POST)
        // 订阅 / 评论点赞：同样只有 POST 才读体（`album/subscribe/check` 是纯 GET，
        // 不进白名单）。
        || (path == "/api/listen/report" && method == Method::POST)
        || ((path == "/api/album/subscribe"
            || path == "/api/playlist/subscribe"
            || path == "/api/song/comments/like"
            || path == "/api/song/comments")
            && method == Method::POST)
        // 自定义音源解析是 POST JSON（缺体按空对象，与 JS 的 readRequestBody 一致）。
        || (path == "/api/custom-source/resolve" && method == Method::POST)
        // 切歌过渡也是 POST JSON（GET 会在方法守卫处先拿 405）。
        || (path == "/api/cuefield/transition" && method == Method::POST)
        // 汽水剩余路由里只有这 5 条 POST 要读体（signature 两条无体）。
        || ((path == "/api/qishui/song/comments"
            || path == "/api/qishui/song/like"
            || path == "/api/qishui/playlist/collect"
            || path == "/api/qishui/playlist/add-song"
            || path == "/api/qishui/album/collect")
            && method == Method::POST)
        // 酷狗喜欢 / 加歌只读 POST 体（GET 走 query）。
        || ((path == "/api/kugou/song/like" || path == "/api/kugou/playlist/add-song")
            && method == Method::POST)
        // Spotify 写操作只在 POST 时读体。
        || ((path == "/api/spotify/song/like"
            || path == "/api/spotify/album/like"
            || path == "/api/spotify/playlist/add-song"
            || path == "/api/spotify/playlist/create"
            || path == "/api/spotify/playlist/collect")
            && method == Method::POST)
    {
        match axum::body::to_bytes(req.into_body(), BEATMAP_CACHE_BODY_LIMIT).await {
            Ok(bytes) => Some(bytes),
            Err(_) => {
                // `req.on('error')` 在 JS 里也是 `resolve({})` —— 校验自然走到 400。
                if path == "/api/login/cookie" {
                    return Some(netease_login_cookie(state, None).await);
                }
                if path == "/api/qq/login/cookie" {
                    return Some(qq_login_cookie(state, None).await);
                }
                if path == "/api/kugou/login/cookie" {
                    return Some(kugou_login_cookie(state, None).await);
                }
                // `/api/song/like`：体读不出来就当没给体（`readRequestBody` 在 JS 里也是
                // 出错即 resolve 空对象），参数自然退到 query。
                if path == "/api/song/like" {
                    return Some(netease_song_like(state, &query, None).await);
                }
                if path == "/api/playlist/create" {
                    return Some(netease_playlist_create(state, &query, None).await);
                }
                if path == "/api/playlist/add-song" {
                    return Some(netease_playlist_add_song(state, &query, None).await);
                }
                if path == "/api/kugou/song/like" {
                    return Some(kugou_song_like(state, &query, None).await);
                }
                if path == "/api/kugou/playlist/add-song" {
                    return Some(kugou_playlist_add_song(state, &query, None).await);
                }
                // 体读不出来就当没给体（`readRequestBody` 出错即 resolve 空对象）。
                if path == "/api/album/subscribe" {
                    return Some(netease_album_subscribe(state, &query, None).await);
                }
                if path == "/api/playlist/subscribe" {
                    return Some(netease_playlist_subscribe(state, &query, None).await);
                }
                if path == "/api/song/comments/like" {
                    return Some(netease_song_comment_like(state, &query, None).await);
                }
                // 体读不出来 = 没给体 → 缺 id/content 自然走到 400。
                if path == "/api/song/comments" {
                    return Some(netease_song_comments(state, &query, &Method::POST, None).await);
                }
                if path == "/api/listen/report" {
                    // `readRequestBody` 出错即 resolve 空对象：校验走到 400，而不是 502。
                    return Some(listen_report(state, None).await);
                }
                // 两条路由的失败应答不同：beatmap 回 200 + 错误码，cuefield 回 400。
                return Some(if path == "/api/cuefield/feedback" {
                    send_json(
                        json!({ "ok": false, "error": "CUEFIELD_FEEDBACK_SAVE_FAILED" }),
                        StatusCode::BAD_REQUEST,
                    )
                } else {
                    send_json(
                        json!({ "ok": false, "error": "INVALID_BEATMAP_CACHE_PAYLOAD" }),
                        StatusCode::OK,
                    )
                });
            }
        }
    } else {
        drop(req);
        None
    };
    match path.as_str() {
        "/api/cover" => Some(cover_proxy(state, &query).await),
        "/api/audio" => Some(audio_proxy(state, &query, &range).await),
        "/api/app/version" => Some(app_version(state)),
        "/api/beatmap/cache" => Some(beatmap_cache(state, &method, &query, body.as_deref())),
        "/api/beatmap/cache/status" => Some(beatmap_cache_status(state)),
        "/api/update/latest" => Some(update_latest(state).await),
        "/api/search" => Some(netease_search(state, &query).await),
        "/api/qq/search" => Some(qq_search(state, &query).await),
        "/api/kugou/search" => Some(kugou_search(state, &query).await),
        "/api/discover/home" => Some(discover_home_route(state).await),
        "/api/weather/radio" => Some(weather_radio(state, &query).await),
        "/api/lyric" => Some(netease_lyric(state, &query).await),
        "/api/album/detail" => Some(netease_album_detail(state, &query).await),
        "/api/podcast/hot" => Some(podcast_hot(state, &query).await),
        "/api/podcast/detail" => Some(netease_podcast_detail(state, &query).await),
        "/api/podcast/programs" => Some(netease_podcast_programs(state, &query).await),
        "/api/podcast/search" => Some(netease_podcast_search(state, &query).await),
        "/api/podcast/my" => Some(netease_podcast_my(state).await),
        "/api/podcast/my/items" => Some(netease_podcast_my_items(state, &query).await),
        "/api/podcast/dj-beatmap" => Some(podcast_dj_beatmap(state, &query).await),
        "/api/artist/detail" => Some(netease_artist_detail(state, &query).await),
        "/api/playlist/tracks" => Some(netease_playlist_tracks(state, &query).await),
        "/api/song/url" => Some(netease_song_url(state, &query).await),
        "/api/song/like" => Some(netease_song_like(state, &query, body.as_deref()).await),
        "/api/listen/report" => Some(listen_report(state, body.as_deref()).await),
        "/api/song/like/check" => Some(netease_song_like_check(state, &query).await),
        "/api/user/playlists" => Some(netease_user_playlists(state, &query).await),
        "/api/album/subscribe" => {
            Some(netease_album_subscribe(state, &query, body.as_deref()).await)
        }
        "/api/album/subscribe/check" => Some(netease_album_subscribe_check(state, &query).await),
        "/api/playlist/subscribe" => {
            Some(netease_playlist_subscribe(state, &query, body.as_deref()).await)
        }
        "/api/song/comments/like" => {
            Some(netease_song_comment_like(state, &query, body.as_deref()).await)
        }
        "/api/song/comments" => {
            Some(netease_song_comments(state, &query, &method, body.as_deref()).await)
        }
        "/api/playlist/create" => {
            Some(netease_playlist_create(state, &query, body.as_deref()).await)
        }
        "/api/playlist/add-song" => {
            Some(netease_playlist_add_song(state, &query, body.as_deref()).await)
        }
        "/api/login/status" => Some(netease_login_status(state).await),
        "/api/login/cookie" => Some(netease_login_cookie(state, body.as_deref()).await),
        "/api/qq/login/cookie" => Some(qq_login_cookie(state, body.as_deref()).await),
        "/api/qq/login/status" => Some(qq_login_status(state, &query).await),
        "/api/qq/logout" => Some(qq_logout(state)),
        "/api/qq/user/playlists" => Some(qq_user_playlists(state).await),
        "/api/qq/playlist/tracks" => Some(qq_playlist_tracks(state, &query).await),
        "/api/qq/artist/detail" => Some(qq_artist_detail(state, &query).await),
        "/api/qq/album/detail" => Some(qq_album_detail(state, &query).await),
        "/api/qq/song/url" => Some(qq_song_url(state, &query).await),
        "/api/qq/lyric" => Some(qq_lyric(state, &query).await),
        "/api/qq/song/comments" => Some(qq_song_comments(state, &query).await),
        "/api/kugou/login/cookie" => Some(kugou_login_cookie(state, body.as_deref()).await),
        "/api/kugou/login/status" => Some(kugou_login_status(state).await),
        "/api/kugou/logout" => Some(kugou_logout(state).await),
        "/api/kugou/user/playlists" => Some(kugou_user_playlists(state).await),
        "/api/kugou/playlist/tracks" => Some(kugou_playlist_tracks(state, &query).await),
        "/api/kugou/lyric" => Some(kugou_lyric(state, &query).await),
        "/api/kugou/song/url" => Some(kugou_song_url(state, &query).await),
        "/api/kugou/recommendations" => Some(kugou_recommendations(state, &query).await),
        "/api/kugou/song/like/check" => Some(kugou_song_like_check(state, &query).await),
        "/api/kugou/song/like" => Some(kugou_song_like(state, &query, body.as_deref()).await),
        "/api/kugou/playlist/add-song" => {
            Some(kugou_playlist_add_song(state, &query, body.as_deref()).await)
        }
        // 这两条要真窗口：没有后端（裸跑服务）就走下面的 501 兜底。
        "/api/qishui/login/qrcode" if state.qishui_qr.get().is_some() => {
            Some(qishui_qr_code(state).await)
        }
        "/api/qishui/login/check" if state.qishui_qr.get().is_some() => {
            Some(qishui_qr_check(state, &query).await)
        }
        "/api/qishui/status" => Some(qishui_status_route(state).await),
        "/api/qishui/login/status" => Some(qishui_status_route(state).await),
        "/api/qishui/logout" => Some(qishui_logout(state).await),
        "/api/qishui/user/playlists" => Some(qishui_user_playlists(state).await),
        "/api/qishui/playlist/tracks" => Some(qishui_playlist_tracks(state, &query).await),
        "/api/qishui/search" => Some(qishui_search(state, &query).await),
        "/api/qishui/feed" => Some(qishui_feed(state, &query).await),
        "/api/qishui/song/comments" => {
            Some(qishui_comments(state, &method, &query, body.as_deref()).await)
        }
        "/api/qishui/lyric" => Some(qishui_lyric(state, &query).await),
        "/api/qishui/song/url" => Some(qishui_song_url(state, &query).await),
        "/api/qishui/song/like/check" => Some(qishui_like_check(state, &query).await),
        "/api/qishui/song/like" => Some(qishui_like(state, &query, body.as_deref()).await),
        "/api/qishui/playlist/collect" => {
            Some(qishui_playlist_collect(state, &query, body.as_deref()).await)
        }
        "/api/qishui/playlist/add-song" => {
            Some(qishui_playlist_add_song(state, &query, body.as_deref()).await)
        }
        "/api/qishui/album/collect" => {
            Some(qishui_album_collect(state, &query, body.as_deref()).await)
        }
        "/api/qishui/signature/authorize" => Some(qishui_signature_authorize(state).await),
        "/api/qishui/signature/revoke" => Some(qishui_signature_revoke(state).await),
        "/api/qishui/signature/status" => Some(qishui_signature_status(state).await),
        "/api/spotify/status" => Some(spotify_status_route(state)),
        "/api/spotify/setup/diagnostics" => Some(spotify_setup_diagnostics(state).await),
        "/api/spotify/config" => Some(spotify_config_route(state, &method, body.as_deref())),
        "/api/spotify/logout" => Some(spotify_logout(state)),
        "/api/spotify/search" => Some(spotify_search(state, &query).await),
        "/api/spotify/recommendations" => Some(spotify_recommendations(state, &query).await),
        "/api/spotify/user/playlists" => Some(spotify_user_playlists(state, &query).await),
        "/api/spotify/playlist/tracks" => Some(spotify_playlist_tracks(state, &query).await),
        "/api/spotify/playlist/add-song" => {
            Some(spotify_playlist_add_song(state, body.as_deref()).await)
        }
        "/api/spotify/playlist/create" => {
            Some(spotify_playlist_create(state, body.as_deref()).await)
        }
        "/api/spotify/playlist/collect" => {
            Some(spotify_playlist_collect(state, body.as_deref()).await)
        }
        "/api/spotify/album/detail" => Some(spotify_album_detail(state, &query).await),
        "/api/spotify/album/like" => {
            Some(spotify_album_like(state, &method, &query, body.as_deref()).await)
        }
        "/api/spotify/album/like/check" => Some(spotify_like_check(state, &query, "album").await),
        "/api/spotify/song/like" => {
            Some(spotify_song_like(state, &method, &query, body.as_deref()).await)
        }
        "/api/spotify/song/like/check" => Some(spotify_like_check(state, &query, "track").await),
        "/api/spotify/song/url" => Some(spotify_song_url_route(&query)),
        "/api/spotify/lyric" => Some(spotify_lyric_route(state, &query).await),
        "/api/spotify/client/cdp-status" => Some(spotify_client_cdp_status(state).await),
        "/api/spotify/client/state" => Some(spotify_client_state(state, &query).await),
        "/api/spotify/client/command" => Some(spotify_client_command(state, &query).await),
        "/api/spotify/client/play-track" => Some(spotify_client_play_track(state, &query).await),
        "/api/spotify/client/probe" => Some(spotify_client_degraded()),
        "/api/spotify/client/launch" => Some(spotify_client_degraded()),
        "/api/spotify/client/player" => Some(spotify_client_degraded()),
        "/api/spotify/client/uia" => Some(spotify_client_degraded()),
        "/api/spotify/client/media-key" => Some(spotify_client_degraded()),
        "/api/spotify/client/minimize" => Some(spotify_client_degraded()),
        "/api/apple-music/request" => {
            Some(apple_music_request(state, &method, body.as_deref()).await)
        }
        "/api/apple-music/search" => Some(apple_music_search(state, &query).await),
        "/api/apple-music/playlists" => Some(apple_music_playlists(state, &query).await),
        "/api/apple-music/playlist/counts" => {
            Some(apple_music_playlist_counts(state, &query).await)
        }
        "/api/apple-music/playlist/tracks" => {
            Some(apple_music_playlist_tracks(state, &query).await)
        }
        "/api/apple-music/lyric" => Some(apple_music_lyric(state, &query).await),
        "/api/login/qr/key" => Some(netease_qr_key(state).await),
        "/api/login/qr/create" => Some(netease_qr_create(&query)),
        "/api/login/qr/check" => Some(netease_qr_check(state, &query).await),
        "/api/logout" => Some(netease_logout(state).await),
        "/api/cuefield/feedback" => Some(cuefield_feedback(state, &method, body.as_deref())),
        "/api/custom-source/resolve" => Some(custom_source_resolve(body.as_deref()).await),
        "/api/cuefield/transition" => Some(cuefield_transition(state, body.as_deref())),
        "/api/update/download"
        | "/api/update/download/status"
        | "/api/update/patch"
        | "/api/update/patch/status" => Some(update_external_only()),
        "/api/platform/capabilities" => Some(platform_capabilities(state)),
        "/api/weather/ip-location" => Some(weather_ip_location_route(state).await),
        "/api/listen/total" => listen_total(&query),
        _ => None,
    }
}

/// `URLSearchParams`：重复键后者覆盖前者，`+` 解成空格（`form_urlencoded` 同语义）。
fn parse_query(raw: Option<&str>) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(text) = raw {
        for (key, value) in form_urlencoded::parse(text.as_bytes()) {
            out.insert(key.into_owned(), Value::String(value.into_owned()));
        }
    }
    out
}

fn query_str<'a>(query: &'a Map<String, Value>, key: &str) -> &'a str {
    query.get(key).and_then(Value::as_str).unwrap_or("")
}

/// 汽水 cookie 的临时落点（与 `.cookie` 同构）。
///
/// 🔴 文件名不是随手起的：JS 侧的 `DEFAULT_QISHUI_COOKIE_FILE` 就是 `<项目根>/.qishui-cookie`，
/// 且支持 `QISHUI_COOKIE_FILE` 环境变量覆盖（`getQishuiCookieFile()`）——
/// 这里两样都照抄，否则两版会读到不同的文件。
/// 用户数据文件的实际路径。
///
/// 宿主指定的 data root（`MINERADIO_DATA_DIR`，= 安装目录下的 `data/`）优先；
/// 没设置时退回历史布局 `<项目根>/<文件名>`（`public_dir` 的父目录），
/// 这样裸跑服务与回放测试的路径语义完全不变。
fn user_data_file(state: &AppState, name: &str) -> std::path::PathBuf {
    if let Some(root) = crate::configured_data_root() {
        return root.join(name);
    }
    state
        .public_dir
        .parent()
        .map(|root| root.join(name))
        .unwrap_or_else(|| std::path::PathBuf::from(name))
}

fn qishui_cookie_path(state: &AppState) -> std::path::PathBuf {
    if let Ok(custom) = std::env::var("QISHUI_COOKIE_FILE") {
        if !custom.is_empty() {
            return std::path::PathBuf::from(custom);
        }
    }
    user_data_file(state, ".qishui-cookie")
}

/// `/api/platform/capabilities`：六家平台的能力位表。
///
/// 表在 [`mineradio_core::platform_capabilities`]（10 条回放钉着），这里只补当前汽水登录态。
fn platform_capabilities(state: &AppState) -> Response {
    let qishui_cookie = std::fs::read_to_string(qishui_cookie_path(state))
        .map(|text| text.trim().to_string())
        .unwrap_or_default();
    send_json(
        platform_capabilities_body(api_has_login_cookie(&qishui_cookie)),
        StatusCode::OK,
    )
}

/// [`IpLocationIo`] 的 reqwest 实现。
struct ReqwestIpLocationIo<'a> {
    client: &'a HttpClient,
}

impl IpLocationIo for ReqwestIpLocationIo<'_> {
    async fn get_json(&self, url: &str) -> Result<Value, String> {
        let request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(
                WEATHER_IP_LOCATION_TIMEOUT_MS,
            ))
            .header("user-agent", DESKTOP_CHROME_UA);
        // `requestText` 对 >= 400 抛 `HTTP <code>`，对坏 JSON 抛 `Invalid JSON from <url>` ——
        // 两种错误文本都原样透出去，前端拿到的 `error` 与 JS 版一致。
        let text = self
            .client
            .request_text(url, &request)
            .await
            .map_err(|error| match error.status_code() {
                Some(status) => format!("HTTP {status}"),
                None => error.message(),
            })?;
        serde_json::from_str::<Value>(&text).map_err(|_| format!("Invalid JSON from {url}"))
    }
}

/// `/api/weather/ip-location`：按 IP 猜城市。
///
/// 失败是 500 + `{ ok: false, error, location: null }`（前端据此退回手动选城市）。
async fn weather_ip_location_route(state: &AppState) -> Response {
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "ok": false, "error": "TLS_BACKEND_UNAVAILABLE", "location": null }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    match fetch_ip_weather_location(&ReqwestIpLocationIo { client }).await {
        Ok(location) => send_json(json!({ "ok": true, "location": location }), StatusCode::OK),
        Err(error) => send_json(
            json!({ "ok": false, "error": error, "location": null }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

// ---------------------------------------------------------------- QQ 登录

/// `.qq-cookie` 的路径。`QQ_COOKIE_FILE` 可覆盖，与 JS 的 `getQQCookieFile()` 一致。
fn qq_cookie_path(state: &AppState) -> std::path::PathBuf {
    if let Ok(custom) = std::env::var("QQ_COOKIE_FILE") {
        if !custom.is_empty() {
            return std::path::PathBuf::from(custom);
        }
    }
    user_data_file(state, ".qq-cookie")
}

fn read_qq_cookie(state: &AppState) -> String {
    std::fs::read_to_string(qq_cookie_path(state))
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

fn write_qq_cookie(state: &AppState, text: &str) {
    let path = qq_cookie_path(state);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 写失败不该把登录拖垮（JS 的 `saveConfiguredCookieFile` 也吞异常）。
    let _ = std::fs::write(&path, text);
}

/// [`QqLoginIo`] 的 reqwest 实现。
struct ReqwestQqIo<'a> {
    client: &'a HttpClient,
    cookie: String,
    force_vip: bool,
}

impl ReqwestQqIo<'_> {
    /// 发一趟并解 JSON。非 2xx 也把 body 交回去 —— JS 的 `requestText` 不看状态码，
    /// 由上层看 `body.code`。
    async fn send(&self, url: &str, request: HttpRequest) -> Result<Value, String> {
        let text = match self.client.request_text(url, &request).await {
            Ok(text) => text,
            Err(error) => match error.status_code() {
                Some(_) => error.body().unwrap_or_default().to_string(),
                None => return Err(error.message()),
            },
        };
        parse_json_text(&text)
    }
}

impl QqLoginIo for ReqwestQqIo<'_> {
    async fn request_profile(&self, url: &str) -> Result<Value, String> {
        // `forceVip` 时超时收紧到 6.5s（JS 的 `timeoutMs: options.forceVip ? 6500 : 10000`）。
        let timeout = if self.force_vip { 6_500 } else { 10_000 };
        let mut request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(timeout))
            .header("referer", "https://y.qq.com/")
            .header("user-agent", DESKTOP_CHROME_UA);
        if !self.cookie.is_empty() {
            request = request.header("cookie", self.cookie.as_str());
        }
        self.send(url, request).await
    }

    async fn request_musicu(&self, payload: &Value) -> Result<Value, String> {
        let body = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
        let mut request = HttpRequest::get()
            .method("POST")
            .timeout(std::time::Duration::from_millis(4_200))
            .header("referer", "https://y.qq.com/")
            .header("user-agent", DESKTOP_CHROME_UA)
            .header("content-type", "application/json;charset=UTF-8")
            .body(body);
        if !self.cookie.is_empty() {
            request = request.header("cookie", self.cookie.as_str());
        }
        self.send(qq_login::QQ_MUSICU_URI, request).await
    }
}

/// QQ 曲库 IO：歌单、收藏、歌手、专辑四条路由共用。
///
/// 登录资料也走这一份（`QqLoginIo`）：`handleQQUserPlaylists` 的第一步就是
/// `getQQLoginInfo()`，与 `/api/qq/login/status` 同一套「没 uin / musicKey 就一次都不出网」。
struct ReqwestQqCatalogIo<'a> {
    client: &'a HttpClient,
    cookie: String,
    /// 进程级「我的喜欢」封面缓存（对应 JS 的模块级 `qqLikedPlaylistCoverByUser`）。
    covers: &'a std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl ReqwestQqCatalogIo<'_> {
    async fn send(&self, url: &str, request: HttpRequest) -> Result<Value, String> {
        let text = match self.client.request_text(url, &request).await {
            Ok(text) => text,
            Err(error) => match error.status_code() {
                Some(_) => error.body().unwrap_or_default().to_string(),
                None => return Err(error.message()),
            },
        };
        parse_json_text(&text)
    }

    /// 带 referer / UA / cookie 的 GET 底子。
    fn get(&self, referer: &str, timeout_ms: u64) -> HttpRequest {
        let mut request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(timeout_ms))
            .header("referer", referer)
            .header("user-agent", DESKTOP_CHROME_UA);
        if !self.cookie.is_empty() {
            request = request.header("cookie", self.cookie.as_str());
        }
        request
    }

    async fn get_json_core(
        &self,
        url: &str,
        params: &[(&str, String)],
        referer: &str,
    ) -> Result<Value, String> {
        let full = qq_playlist::with_query(url, params);
        self.send(&full, self.get(referer, 10_000)).await
    }

    async fn musicu_core(&self, payload: &Value) -> Result<Value, String> {
        let body = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
        let request = self
            .get("https://y.qq.com/", 10_000)
            .method("POST")
            .header("content-type", "application/json;charset=UTF-8")
            .body(body);
        self.send("https://u.y.qq.com/cgi-bin/musicu.fcg", request)
            .await
    }
}

impl QqLoginIo for ReqwestQqCatalogIo<'_> {
    async fn request_profile(&self, url: &str) -> Result<Value, String> {
        self.send(url, self.get("https://y.qq.com/", 10_000)).await
    }

    async fn request_musicu(&self, payload: &Value) -> Result<Value, String> {
        // `getQQLoginInfo` 的 musicu 探头超时 10s（不是 4.2s —— 那是登录页的 probe）。
        let body = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
        let request = self
            .get("https://y.qq.com/", 10_000)
            .method("POST")
            .header("content-type", "application/json;charset=UTF-8")
            .body(body);
        self.send(qq_login::QQ_MUSICU_URI, request).await
    }
}

impl QqPlaylistIo for ReqwestQqCatalogIo<'_> {
    async fn get_json(
        &self,
        url: &str,
        params: &[(&str, String)],
        referer: &str,
    ) -> Result<Value, String> {
        self.get_json_core(url, params, referer).await
    }

    async fn musicu(&self, payload: &Value, _cookie: bool) -> Result<Value, String> {
        self.musicu_core(payload).await
    }

    async fn login_info(&self) -> Value {
        qq_login::login_info(self, &self.cookie, now_millis() as i64).await
    }

    fn cached_liked_cover(&self, user_key: &str) -> String {
        self.covers
            .lock()
            .ok()
            .and_then(|map| map.get(user_key).cloned())
            .unwrap_or_default()
    }

    fn remember_liked_cover(&self, user_key: &str, cover: &str) {
        if let Ok(mut map) = self.covers.lock() {
            if cover.is_empty() {
                map.remove(user_key);
            } else {
                map.insert(user_key.to_string(), cover.to_string());
            }
        }
    }
}

impl QqArtistAlbumIo for ReqwestQqCatalogIo<'_> {
    async fn get_json(
        &self,
        url: &str,
        params: &[(&str, String)],
        referer: &str,
    ) -> Result<Value, String> {
        self.get_json_core(url, params, referer).await
    }

    async fn musicu(&self, payload: &Value, _cookie: bool) -> Result<Value, String> {
        self.musicu_core(payload).await
    }
}

/// `/api/qq/login/cookie`：归一化 → 校验 → 落盘 → 取资料。
async fn qq_login_cookie(state: &AppState, body: Option<&[u8]>) -> Response {
    let body = body.map(parse_json_or_form).unwrap_or_else(|| json!({}));
    let check = qq_login::check_cookie(&body);
    if !check.playback_ready {
        return send_json(qq_login::rejection_body(&check), StatusCode::BAD_REQUEST);
    }
    write_qq_cookie(state, &check.normalized);

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "loggedIn": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqIo {
        client,
        cookie: check.normalized.clone(),
        force_vip: true,
    };
    let mut info = qq_login::login_info(&io, &check.normalized, now_millis() as i64).await;
    // `{ ...info, saved: true }`
    if let Value::Object(map) = &mut info {
        map.insert("saved".to_string(), Value::Bool(true));
    }
    send_json(info, StatusCode::OK)
}

/// `/api/qq/login/status`：读已落盘的 cookie 再走同一套编排。
///
/// `forceVip` / `force` 只影响两件事：资料超时收紧（6.5s）与「无条件重探」。
/// 这边没有 JS 的两层缓存，所以「重探」本来就是默认行为。
async fn qq_login_status(state: &AppState, query: &Map<String, Value>) -> Response {
    let raw = query
        .get("forceVip")
        .filter(|value| mineradio_core::js::js_truthy(value))
        .or_else(|| {
            query
                .get("force")
                .filter(|value| mineradio_core::js::js_truthy(value))
        })
        .map(mineradio_core::js::js_string)
        .unwrap_or_default();
    let force_vip = matches!(raw.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
    let cookie = read_qq_cookie(state);

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "loggedIn": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqIo {
        client,
        cookie: cookie.clone(),
        force_vip,
    };
    let info = qq_login::login_info(&io, &cookie, now_millis() as i64).await;
    send_json(info, StatusCode::OK)
}

/// `/api/qq/logout`：清 `.qq-cookie` 与喜欢卡封面缓存，恒回成功。
///
/// JS 的 `saveQQCookie('')` 会同时清 `qqVipInfoCache` 与喜欢卡封面缓存；
/// 前者在 Rust 侧没有进程级缓存（每次请求现探），所以这里只清后者。
fn qq_logout(state: &AppState) -> Response {
    write_qq_cookie(state, "");
    if let Ok(mut covers) = state.qq_liked_cover_cache.lock() {
        covers.clear();
    }
    send_json(
        json!({ "provider": "qq", "ok": true, "loggedIn": false }),
        StatusCode::OK,
    )
}

/// `/api/qq/user/playlists`：自建 / 收藏 / 喜欢三路并发（`Promise.allSettled` 语义）。
///
/// 前两路失败各自吞成空列表，第三路失败降级成带 warning 的喜欢卡片 —— 都**不**让整个
/// 路由 500。只有「连登录信息都拿不到」这种 infra 问题才走 500。
async fn qq_user_playlists(state: &AppState) -> Response {
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "loggedIn": false, "error": "TLS backend unavailable", "playlists": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqCatalogIo {
        client,
        cookie,
        covers: &state.qq_liked_cover_cache,
    };
    send_json(handle_qq_user_playlists(&io).await, StatusCode::OK)
}

/// `/api/qq/playlist/tracks`：普通歌单走 fcg 接口，`liked`/`201` 走 musicu 的 `CgiGetDiss`。
async fn qq_playlist_tracks(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = {
        let id = query_str(query, "id");
        if id.is_empty() {
            query_str(query, "disstid")
        } else {
            id
        }
    };
    // JS 收到的是原始字符串（甚至 `undefined`），parseInt 在 core 里做。
    let limit = Value::String(query_str(query, "limit").to_string());
    let offset = Value::String(query_str(query, "offset").to_string());
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "tracks": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqCatalogIo {
        client,
        cookie,
        covers: &state.qq_liked_cover_cache,
    };
    match handle_qq_playlist_tracks(&io, id, &limit, &offset).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "tracks": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qq/artist/detail`：歌手详情 + 前 N 首歌。
async fn qq_artist_detail(state: &AppState, query: &Map<String, Value>) -> Response {
    let mid = {
        let mid = query_str(query, "mid");
        if mid.is_empty() {
            query_str(query, "singermid")
        } else {
            mid
        }
    };
    // 路由层先夹：`Math.max(10, Math.min(80, parseInt(limit || '36', 10) || 36))`。
    let limit = Value::from(qq_playlist::clamp_int(
        &Value::String(query_str(query, "limit").to_string()),
        10,
        80,
        36,
    ));
    if mid.is_empty() {
        return send_json(
            json!({ "provider": "qq", "error": "MISSING_SINGER_MID", "artist": null, "songs": [] }),
            StatusCode::BAD_REQUEST,
        );
    }
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "artist": null, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqCatalogIo {
        client,
        cookie,
        covers: &state.qq_liked_cover_cache,
    };
    match handle_qq_artist_detail(&io, mid, &limit).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "artist": null, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qq/album/detail`：专辑详情 + 前 N 首歌。
async fn qq_album_detail(state: &AppState, query: &Map<String, Value>) -> Response {
    let mid = {
        let mid = query_str(query, "mid");
        if !mid.is_empty() {
            mid
        } else {
            let album_mid = query_str(query, "albummid");
            if album_mid.is_empty() {
                query_str(query, "albumMid")
            } else {
                album_mid
            }
        }
    };
    // 路由层先夹：`Math.max(10, Math.min(120, parseInt(limit || '80', 10) || 80))`。
    let limit = Value::from(qq_playlist::clamp_int(
        &Value::String(query_str(query, "limit").to_string()),
        10,
        120,
        80,
    ));
    if mid.is_empty() {
        return send_json(
            json!({ "provider": "qq", "error": "MISSING_ALBUM_MID", "album": null, "songs": [] }),
            StatusCode::BAD_REQUEST,
        );
    }
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "album": null, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqCatalogIo {
        client,
        cookie,
        covers: &state.qq_liked_cover_cache,
    };
    match handle_qq_album_detail(&io, mid, &limit).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "album": null, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// QQ 播放三路由（song/url、lyric、song/comments）的 IO：请求、探测、时钟、随机数。
struct ReqwestQqPlaybackIo<'a> {
    client: &'a HttpClient,
    cookie: String,
}

impl ReqwestQqPlaybackIo<'_> {
    async fn send(&self, call: &QqHttpCall) -> Result<String, String> {
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(call.timeout_ms));
        for (name, value) in &call.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if call.body.is_some() || call.method != "GET" {
            request = request.method(call.method);
        }
        if let Some(body) = &call.body {
            request = request.body(body.clone());
        }
        match self.client.request_text(&call.url, &request).await {
            Ok(text) => Ok(text),
            // JS `requestText`：非 2xx 抛 `HTTP <status>`，调用方按这个字符串兜底。
            Err(error) => match error.status_code() {
                Some(status) => Err(format!("HTTP {}", status as i64)),
                None => Err(error.message()),
            },
        }
    }
}

impl QqPlaybackIo for ReqwestQqPlaybackIo<'_> {
    async fn http(&self, call: &QqHttpCall) -> Result<String, String> {
        self.send(call).await
    }

    async fn probe_audio(&self, url: &str, timeout_ms: i64) -> Value {
        let timeout_ms = timeout_ms.max(800) as u64;
        let request = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(timeout_ms))
            .header(
                "range",
                format!("bytes=0-{}", qq_playback::AUDIO_URL_PROBE_BYTES - 1),
            )
            .header("accept", "*/*")
            .header("referer", "https://y.qq.com/")
            .header("user-agent", DESKTOP_CHROME_UA);
        match self
            .client
            .request_prefix(url, &request, qq_playback::AUDIO_URL_PROBE_BYTES)
            .await
        {
            Ok(raw) => qq_playback::evaluate_audio_probe(
                raw.status as i64,
                raw.header("content-type").unwrap_or_default(),
                &raw.body,
            ),
            // `probePlaybackAudioUrl` 把超时和其它网络错误都折成 `{ok:false, reason}`。
            Err(mineradio_http::HttpError::Timeout) => {
                json!({ "ok": false, "status": 0, "reason": "timeout" })
            }
            Err(_) => json!({ "ok": false, "status": 0, "reason": "network" }),
        }
    }

    fn cookie(&self) -> &str {
        &self.cookie
    }

    fn now_ms(&self) -> i64 {
        now_millis() as i64
    }

    fn random(&self) -> f64 {
        let mut bytes = [0u8; 8];
        fill_random(&mut bytes);
        let raw = u64::from_le_bytes(bytes);
        // 取高 53 位 → [0,1) 的 double，同 `Math.random`。
        (raw >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// `/api/qq/song/url`：vkey → 候选直链 → 逐个探测，返回第一个可播的。
async fn qq_song_url(state: &AppState, query: &Map<String, Value>) -> Response {
    let mid = first_query(query, &["mid", "id"]);
    let media_mid = first_query(query, &["mediaMid", "media_mid"]);
    let quality = query_str(query, "quality");
    // JS 的 `playbackHints` 只取 query 里的这五个键，`||` 语义 → 取第一个非空。
    let hints = json!({
        "vipRequired": first_query(query, &["vipRequired"]),
        "needVip": first_query(query, &["needVip", "need_vip"]),
        "onlyVipPlayable": first_query(query, &["onlyVipPlayable", "only_vip_playable"]),
        "privilege": first_query(query, &["privilege", "mediaPrivilege", "media_privilege"]),
        "fee": first_query(query, &["fee"]),
    });
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "url": "", "playable": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqPlaybackIo { client, cookie };
    match qq_playback::handle_qq_song_url(&io, mid, media_mid, quality, &hints).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "url": "", "playable": false, "error": error }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qq/lyric`：musicu 优先，空则回落老 fcg 接口。
async fn qq_lyric(state: &AppState, query: &Map<String, Value>) -> Response {
    let mid = first_query(query, &["mid", "songmid"]);
    let id = first_query(query, &["id", "qqId"]);
    if mid.is_empty() && id.is_empty() {
        return send_json(
            json!({ "provider": "qq", "error": "Missing QQ song mid or id", "lyric": "" }),
            StatusCode::BAD_REQUEST,
        );
    }
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "lyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqPlaybackIo { client, cookie };
    match qq_playback::handle_qq_lyric(&io, mid, &Value::String(id.to_string())).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "lyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qq/song/comments`：`limit` 夹到 [6,50]（缺省 20），`offset` 下限 0。
async fn qq_song_comments(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = first_query(query, &["id", "qqId"]);
    let mid = first_query(query, &["mid", "songmid"]);
    let limit = qq_playlist::clamp_int(
        &Value::String(query_str(query, "limit").to_string()),
        6,
        50,
        20,
    );
    let offset = qq_playlist::clamp_int(
        &Value::String(query_str(query, "offset").to_string()),
        0,
        9_007_199_254_740_991,
        0,
    );
    let cookie = read_qq_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "comments": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQqPlaybackIo { client, cookie };
    match qq_playback::handle_qq_song_comments(&io, id, mid, limit, offset).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "comments": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `query.mid || query.id` 这类「取第一个非空」的语义。
fn first_query<'a>(query: &'a Map<String, Value>, keys: &[&str]) -> &'a str {
    keys.iter()
        .map(|key| query_str(query, key))
        .find(|value| !value.is_empty())
        .unwrap_or("")
}

fn kugou_cookie_path(state: &AppState) -> std::path::PathBuf {
    if let Ok(custom) = std::env::var("KUGOU_COOKIE_FILE") {
        if !custom.is_empty() {
            return std::path::PathBuf::from(custom);
        }
    }
    user_data_file(state, ".kugou-cookie")
}

fn read_kugou_cookie(state: &AppState) -> String {
    std::fs::read_to_string(kugou_cookie_path(state))
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

fn write_kugou_cookie(state: &AppState, text: &str) {
    let path = kugou_cookie_path(state);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 写失败不该把登录拖垮（JS 的 `saveKugouCookie` 里也是吞异常）。
    let _ = std::fs::write(&path, text);
}

/// [`KugouLoginIo`] 的 reqwest 实现。
///
/// 酷狗这边失败语义与 QQ 不同：JS 的 `requestText` 在 **HTTP >= 400** 时直接 throw，
/// 不看 body —— 所以这里也回 `Err`，交给上层各自 catch。
struct ReqwestKugouIo<'a> {
    client: &'a HttpClient,
}

impl KugouLoginIo for ReqwestKugouIo<'_> {
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, String> {
        // JS：`Math.max(250, Number(opts.timeoutMs) || 12000)`。
        let timeout =
            std::time::Duration::from_millis(request.timeout_ms.unwrap_or(12_000).max(250));
        let mut http = HttpRequest::get()
            .method(request.method.clone())
            .timeout(timeout);
        for (name, value) in &request.headers {
            http = http.header(name.clone(), value.clone());
        }
        if let Some(body) = &request.body {
            http = http.body(body.clone());
        }
        // `client.request_json` = `requestText` + `JSON.parse`，与 JS 的 `requestJson` 同形。
        self.client
            .request_json(&request.url, &http)
            .await
            .map_err(|error| match error.status_code() {
                Some(code) => format!("HTTP {code}"),
                None => error.message(),
            })
    }
}

/// `/api/kugou/login/cookie`：归一化 → 校验 → 落盘 → 取资料。
///
/// 放行条件是 `auth.loggedIn || parseCookieString(normalized).kg_mid` ——
/// **只有 `kg_mid` 也能存**（那是游客态的设备 id），此时 `partial` 为 `false`。
async fn kugou_login_cookie(state: &AppState, body: Option<&[u8]>) -> Response {
    let body = body.map(parse_json_or_form).unwrap_or_else(|| json!({}));
    let check = kugou_login::check_cookie(&body);
    if !check.accepted() {
        return send_json(kugou_login::rejection_body(), StatusCode::BAD_REQUEST);
    }
    write_kugou_cookie(state, &check.normalized);

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "loggedIn": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouIo { client };
    // 会员历史要跨请求共享，所以整段编排持着锁跑（JS 是单线程，语义一致）。
    let mut history = kugou_login::shared_history().lock().await;
    let mut info =
        kugou_login::login_info(&io, &check.normalized, now_millis(), &mut *history).await;
    drop(history);
    // `{ ...info, saved: true, partial: auth.loggedIn && !auth.playbackReady }`
    if let Value::Object(map) = &mut info {
        map.insert("saved".to_string(), Value::Bool(true));
        map.insert(
            "partial".to_string(),
            Value::Bool(check.logged_in && !check.playback_ready),
        );
    }
    send_json(info, StatusCode::OK)
}

/// `/api/kugou/login/status`：读已落盘的 cookie 再走同一套编排。
async fn kugou_login_status(state: &AppState) -> Response {
    let cookie = read_kugou_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "loggedIn": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouIo { client };
    let mut history = kugou_login::shared_history().lock().await;
    let info = kugou_login::login_info(&io, &cookie, now_millis(), &mut *history).await;
    drop(history);
    send_json(info, StatusCode::OK)
}

/// [`mineradio_core::kugou_library::KugouLibraryIo`] 的 reqwest 实现。
///
/// 与 JS 的 `requestJson` 同形：HTTP >= 400 时 `requestText` 先 throw、body 不解析，
/// 所以这里直接 `Err`（错误文案 `HTTP <status>` 或底层 message）。
struct ReqwestKugouLibraryIo<'a> {
    client: &'a HttpClient,
}

impl mineradio_core::kugou_library::KugouLibraryIo for ReqwestKugouLibraryIo<'_> {
    async fn request_json(
        &self,
        request: &KugouRequest,
    ) -> Result<Value, mineradio_core::kugou_library::KugouIoError> {
        let timeout =
            std::time::Duration::from_millis(request.timeout_ms.unwrap_or(12_000).max(250));
        let mut http = HttpRequest::get()
            .method(request.method.clone())
            .timeout(timeout);
        for (name, value) in &request.headers {
            http = http.header(name.clone(), value.clone());
        }
        if let Some(body) = &request.body {
            http = http.body(body.clone());
        }
        self.client
            .request_json(&request.url, &http)
            .await
            .map_err(|error| match error.status_code() {
                Some(code) => {
                    mineradio_core::kugou_library::KugouIoError::new(format!("HTTP {code}"))
                }
                None => mineradio_core::kugou_library::KugouIoError::new(error.message()),
            })
    }
}

/// `/api/kugou/logout`：清 cookie 文件（JS 的 `saveKugouCookie('')`），回 `{ok:true}`。
async fn kugou_logout(state: &AppState) -> Response {
    write_kugou_cookie(state, "");
    send_json(
        json!({ "provider": "kugou", "loggedIn": false, "ok": true }),
        StatusCode::OK,
    )
}

/// `/api/kugou/user/playlists`：自建 + 收藏歌单。
async fn kugou_user_playlists(state: &AppState) -> Response {
    use mineradio_core::kugou_library::handle_user_playlists;

    let cookie = read_kugou_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "loggedIn": false, "error": "TLS backend unavailable", "playlists": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouLibraryIo { client };
    let body = handle_user_playlists(&io, &cookie, now_millis()).await;
    send_json(body, StatusCode::OK)
}

/// `/api/kugou/playlist/tracks`：歌单曲目（含 `limit`/`offset` 分页探测）。
async fn kugou_playlist_tracks(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::kugou_library::handle_playlist_tracks;

    // `const id = url.searchParams.get('id') || url.searchParams.get('global_collection_id') || '';`
    let id = if !query_str(query, "id").is_empty() {
        query_str(query, "id")
    } else {
        query_str(query, "global_collection_id")
    };
    // `paged = url.searchParams.has('limit') || url.searchParams.has('offset')`
    let paged = query.contains_key("limit") || query.contains_key("offset");
    let limit = clamped_query_int(query, "limit", 10, 50, 50);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);

    let cookie = read_kugou_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "tracks": [], "total": 0, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouLibraryIo { client };
    let body = handle_playlist_tracks(
        &io,
        &Value::String(id.to_string()),
        &cookie,
        paged,
        limit as f64,
        offset as f64,
        now_millis(),
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// [`mineradio_core::kugou_social::KugouSocialIo`] 与 [`KugouLibraryIo`] 的 reqwest 实现。
///
/// K3 的四条路由既走安卓网关（`request_json`），又要借歌单翻页去「我喜欢」里找 fileid，
/// 所以同一个 io 同时实现两个 trait。
struct ReqwestKugouSocialIo<'a> {
    client: &'a HttpClient,
}

impl ReqwestKugouSocialIo<'_> {
    async fn request_json_value(&self, request: &KugouRequest) -> Result<Value, String> {
        let timeout =
            std::time::Duration::from_millis(request.timeout_ms.unwrap_or(12_000).max(250));
        let mut http = HttpRequest::get()
            .method(request.method.clone())
            .timeout(timeout);
        for (name, value) in &request.headers {
            http = http.header(name.clone(), value.clone());
        }
        if let Some(body) = &request.body {
            http = http.body(body.clone());
        }
        self.client
            .request_json(&request.url, &http)
            .await
            .map_err(|error| match error.status_code() {
                Some(code) => format!("HTTP {code}"),
                None => error.message(),
            })
    }
}

impl mineradio_core::kugou_library::KugouLibraryIo for ReqwestKugouSocialIo<'_> {
    async fn request_json(
        &self,
        request: &KugouRequest,
    ) -> Result<Value, mineradio_core::kugou_library::KugouIoError> {
        self.request_json_value(request)
            .await
            .map_err(mineradio_core::kugou_library::KugouIoError::new)
    }
}

impl mineradio_core::kugou_social::KugouSocialIo for ReqwestKugouSocialIo<'_> {
    async fn request_json(&self, request: &KugouRequest) -> Result<Value, String> {
        self.request_json_value(request).await
    }

    async fn tracks_page(&self, list_id: &str, cookie: &str, offset: f64, now_ms: f64) -> Value {
        mineradio_core::kugou_social::tracks_page_via_library(self, list_id, cookie, offset, now_ms)
            .await
    }
}

/// `/api/kugou/recommendations`：猜你喜欢（登录门槛按 JS 回 200 + `KUGOU_AUTH_REQUIRED`）。
async fn kugou_recommendations(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::kugou_social::handle_guess_like;

    // `limit = Math.max(4, Math.min(20, parseInt(limit || '12', 10) || 12))`
    let limit = clamped_query_int(query, "limit", 4, 20, 12);
    let cookie = read_kugou_cookie(state);
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "error": "TLS backend unavailable", "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouSocialIo { client };
    let body = handle_guess_like(&io, &cookie, limit as f64, now_millis()).await;
    send_json(body, StatusCode::OK)
}

/// `/api/kugou/song/like/check`：批量查「喜欢」状态。
async fn kugou_song_like_check(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::kugou_social::handle_like_check;

    // `hashes = url.searchParams.get('hashes') || url.searchParams.get('hash') || ''`
    let raw = if !query_str(query, "hashes").is_empty() {
        query_str(query, "hashes")
    } else {
        query_str(query, "hash")
    };
    let cookie = read_kugou_cookie(state);
    // JS 先判 `kugouCookieHasPlayback`：未登录根本不打上游，直接回 200。
    let auth = mineradio_core::kugou_credentials::extract_auth(&json!(cookie));
    if !auth.playback_ready {
        return send_json(
            json!({ "provider": "kugou", "loggedIn": false, "liked": {}, "error": "KUGOU_AUTH_REQUIRED" }),
            StatusCode::OK,
        );
    }
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "liked": {}, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouSocialIo { client };
    let body = handle_like_check(&io, &cookie, raw, now_millis()).await;
    send_json(body, StatusCode::OK)
}

/// `/api/kugou/song/like`：喜欢 / 取消喜欢（未登录时 JS 回 **401**）。
async fn kugou_song_like(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::kugou_social::handle_like_toggle;

    let cookie = read_kugou_cookie(state);
    let auth = mineradio_core::kugou_credentials::extract_auth(&json!(cookie));
    if !auth.playback_ready {
        return send_json(
            json!({ "provider": "kugou", "success": false, "error": "KUGOU_AUTH_REQUIRED" }),
            StatusCode::UNAUTHORIZED,
        );
    }
    let parsed: Value = body
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .unwrap_or_else(|| json!({}));
    let song = parsed.get("song").cloned().unwrap_or_else(|| json!({}));
    // `String(body.like != null ? body.like : (url.searchParams.get('like') || 'true')) !== 'false'`
    let like_value = parsed.get("like").cloned().unwrap_or(Value::Null);
    let like_text = if like_value.is_null() {
        let from_query = query_str(query, "like");
        if from_query.is_empty() {
            "true".to_string()
        } else {
            from_query.to_string()
        }
    } else {
        match &like_value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        }
    };
    let like = like_text != "false";
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "success": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouSocialIo { client };
    match handle_like_toggle(&io, &cookie, &song, like, now_millis()).await {
        Ok(payload) => send_json(payload, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "kugou", "success": false, "error": error }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/kugou/playlist/add-song`：把一首歌加进指定歌单（同样有 401 门槛）。
async fn kugou_playlist_add_song(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    use mineradio_core::kugou_social::handle_add_song;

    let cookie = read_kugou_cookie(state);
    let auth = mineradio_core::kugou_credentials::extract_auth(&json!(cookie));
    if !auth.playback_ready {
        return send_json(
            json!({ "provider": "kugou", "success": false, "error": "KUGOU_AUTH_REQUIRED" }),
            StatusCode::UNAUTHORIZED,
        );
    }
    let parsed: Value = body
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .unwrap_or_else(|| json!({}));
    // `const pid = body.pid || url.searchParams.get('pid') || ''`
    let pid = parsed
        .get("pid")
        .map(|value| match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| query_str(query, "pid").to_string());
    if pid.is_empty() {
        return send_json(
            json!({ "provider": "kugou", "success": false, "error": "Missing playlist id" }),
            StatusCode::BAD_REQUEST,
        );
    }
    // `const song = body.song || body;`
    let song = parsed
        .get("song")
        .cloned()
        .unwrap_or_else(|| parsed.clone());
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "success": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouSocialIo { client };
    match handle_add_song(&io, &cookie, &pid, &song, now_millis()).await {
        Ok(payload) => send_json(payload, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "kugou", "success": false, "error": error }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// [`mineradio_core::kugou_lyric::KugouLyricIo`] 的 reqwest 实现。
struct ReqwestKugouLyricIo<'a> {
    client: &'a HttpClient,
}

impl mineradio_core::kugou_lyric::KugouLyricIo for ReqwestKugouLyricIo<'_> {
    async fn request_json(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
        timeout_ms: f64,
    ) -> Result<Value, String> {
        let timeout = std::time::Duration::from_millis((timeout_ms.max(250.0)) as u64);
        let mut request = HttpRequest::get().timeout(timeout);
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        match self.client.request_json(url, &request).await {
            Ok(payload) => Ok(payload),
            Err(error) => match error.status_code() {
                Some(code) => Err(format!("HTTP {code}")),
                None => Err(error.message()),
            },
        }
    }
}

/// `/api/kugou/lyric`：krcs 搜索 → 下载 → 尽力 base64。
async fn kugou_lyric(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::kugou_lyric::handle_kugou_lyric;

    // `const hash = url.searchParams.get('hash') || url.searchParams.get('id') || '';`
    let hash = if !query_str(query, "hash").is_empty() {
        query_str(query, "hash")
    } else {
        query_str(query, "id")
    };
    let album_audio_id = if !query_str(query, "albumAudioId").is_empty() {
        query_str(query, "albumAudioId")
    } else {
        query_str(query, "album_audio_id")
    };
    // `const duration = url.searchParams.get('duration') || '';`
    let duration = Value::String(query_str(query, "duration").to_string());
    if hash.is_empty() {
        return send_json(
            json!({ "provider": "kugou", "error": "Missing Kugou hash", "lyric": "" }),
            StatusCode::BAD_REQUEST,
        );
    }

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "error": "TLS backend unavailable", "lyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestKugouLyricIo { client };
    match handle_kugou_lyric(&io, hash, album_audio_id, &duration).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "kugou", "error": error, "lyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/kugou/song/url`：播放地址编排。
///
/// 参数映射照 JS 路由块：每个 query 键先取 camelCase 再取 snake_case 兜底；核心只认
/// JS 的对象键名（`vipRequired` / `needVip` / `onlyVipPlayable` / `privilege`），
/// 所以兜底在 server 层做完。错误也写在 payload 里（200）——与 JS 一致。
async fn kugou_song_url(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::kugou_playback::handle_kugou_song_url;

    let pick = |first: &str, second: &str| -> Value {
        let value = query_str(query, first);
        Value::String(if value.is_empty() {
            query_str(query, second).to_string()
        } else {
            value.to_string()
        })
    };
    let pick3 = |first: &str, second: &str, third: &str| -> Value {
        for key in [first, second, third] {
            let value = query_str(query, key);
            if !value.is_empty() {
                return Value::String(value.to_string());
            }
        }
        Value::String(String::new())
    };

    let mut params = Map::new();
    params.insert("hash".into(), pick("hash", "id"));
    params.insert("albumId".into(), pick("albumId", "album_id"));
    params.insert("hqHash".into(), pick("hqHash", "hq_hash"));
    params.insert("sqHash".into(), pick("sqHash", "sq_hash"));
    params.insert("resHash".into(), pick("resHash", "res_hash"));
    params.insert(
        "quality".into(),
        Value::String(query_str(query, "quality").to_string()),
    );
    params.insert(
        "vipRequired".into(),
        Value::String(query_str(query, "vipRequired").to_string()),
    );
    params.insert("needVip".into(), pick("needVip", "need_vip"));
    params.insert(
        "onlyVipPlayable".into(),
        pick("onlyVipPlayable", "only_vip_playable"),
    );
    params.insert(
        "privilege".into(),
        pick3("privilege", "mediaPrivilege", "media_privilege"),
    );
    params.insert(
        "fee".into(),
        Value::String(query_str(query, "fee").to_string()),
    );
    // 两个 id 各有自己的兜底链（JS 里是两次独立的三元），不能互相借用。
    let mut album_audio_id = query_str(query, "albumAudioId");
    if album_audio_id.is_empty() {
        album_audio_id = query_str(query, "album_audio_id");
    }
    if album_audio_id.is_empty() {
        album_audio_id = query_str(query, "mixSongId");
    }
    let mut mix_song_id = query_str(query, "mixSongId");
    if mix_song_id.is_empty() {
        mix_song_id = query_str(query, "albumAudioId");
    }
    if mix_song_id.is_empty() {
        mix_song_id = query_str(query, "album_audio_id");
    }
    params.insert(
        "albumAudioId".into(),
        Value::String(album_audio_id.to_string()),
    );
    params.insert("mixSongId".into(), Value::String(mix_song_id.to_string()));

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "url": "", "playable": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let cookie = read_kugou_cookie(state);
    let io = ReqwestKugouIo { client };
    let body = handle_kugou_song_url(
        &io,
        &Value::Object(params),
        &cookie,
        now_ms(),
        &state.kugou_playback,
    )
    .await;
    send_json(body, StatusCode::OK)
}

fn qishui_token_path(state: &AppState) -> std::path::PathBuf {
    if let Ok(custom) = std::env::var("QISHUI_TOKEN_FILE") {
        if !custom.is_empty() {
            return std::path::PathBuf::from(custom);
        }
    }
    user_data_file(state, ".qishui-token")
}

fn read_qishui_cookie(state: &AppState) -> String {
    std::fs::read_to_string(qishui_cookie_path(state))
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

fn write_qishui_cookie(state: &AppState, text: &str) {
    let path = qishui_cookie_path(state);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, text);
}

/// `qishuiAccessTokenInfo()` 的宿主半边：先看三个环境变量，再看令牌文件。
///
/// 🔴 **加密信封解不开**。JS 用 `safeStorage` 派生主密钥解 `.qishui-token` 的 `MR1` 信封；
/// Rust 壳目前没有那条主密钥链路（P4 的凭据层才管这个），所以读到信封时按"没有令牌"处理，
/// 而不是把密文当令牌发出去。明文令牌（环境变量 / 手写的文件）照常工作。
fn read_qishui_token(state: &AppState) -> (String, String) {
    for key in [
        "QISHUI_ACCESS_TOKEN",
        "DOUYIN_ACCESS_TOKEN",
        "DOUYIN_OPEN_ACCESS_TOKEN",
    ] {
        if let Ok(raw) = std::env::var(key) {
            let token = qishui_status::normalize_token(&raw);
            if !token.is_empty() {
                return (token, format!("env:{key}"));
            }
        }
    }
    let file = qishui_token_path(state);
    let Ok(raw) = std::fs::read_to_string(&file) else {
        return (String::new(), String::new());
    };
    let trimmed = raw.trim();
    if mineradio_core::credential_store::is_credential_envelope(&serde_json::Value::String(
        trimmed.to_string(),
    )) {
        return (String::new(), String::new());
    }
    let token = qishui_status::normalize_token(trimmed);
    if token.is_empty() {
        (String::new(), String::new())
    } else {
        (token, "file".to_string())
    }
}

/// 组装 [`StatusDeps`]：宿主只管把环境变量与令牌文件翻译成结构化状态。
///
/// OAuth 的**配置文件**（`.qishui-oauth.json`）这一版没读：DEV 环境基本都走环境变量，
/// 而文件配置的解密同样卡在主密钥上。缺的三项会原样出现在 `oauthMissing` 里。
fn qishui_deps(state: &AppState) -> StatusDeps {
    let (token, token_source) = read_qishui_token(state);

    let first_env = |keys: &[&str]| -> String {
        keys.iter()
            .filter_map(|key| std::env::var(key).ok())
            .map(|value| value.trim().to_string())
            .find(|value| !value.is_empty())
            .unwrap_or_default()
    };
    let client_key = first_env(&[
        "QISHUI_OAUTH_CLIENT_KEY",
        "QISHUI_CLIENT_KEY",
        "DOUYIN_CLIENT_KEY",
    ]);
    let client_secret = first_env(&[
        "QISHUI_OAUTH_CLIENT_SECRET",
        "QISHUI_CLIENT_SECRET",
        "DOUYIN_CLIENT_SECRET",
    ]);
    let redirect_uri = first_env(&[
        "QISHUI_OAUTH_REDIRECT_URI",
        "QISHUI_REDIRECT_URI",
        "DOUYIN_REDIRECT_URI",
    ]);
    let scope = first_env(&["QISHUI_OAUTH_SCOPE", "DOUYIN_OAUTH_SCOPE"]);
    let config_source = if client_key.is_empty()
        && client_secret.is_empty()
        && redirect_uri.is_empty()
        && scope.is_empty()
    {
        String::new()
    } else {
        "env".to_string()
    };

    let (oauth_configured, oauth_missing, oauth_scope, oauth_config_source) =
        qishui_status::oauth_config(&OAuthInput {
            client_key,
            client_secret,
            redirect_uri,
            scope,
            config_source,
        });

    StatusDeps {
        token,
        token_file: qishui_token_path(state).display().to_string(),
        token_source,
        oauth_configured,
        oauth_missing,
        oauth_scope,
        oauth_config_source,
        signature_bridge: crate::qishui_host::FsBridgeHost::new().probe_status(),
        public_enabled: std::env::var("QISHUI_PUBLIC_ENABLED")
            .map(|value| value != "0")
            .unwrap_or(true),
    }
}

/// `/api/qishui/status` 与 `/api/qishui/login/status`。
///
/// 已登录（`webSession`）时补一层和 JS `handleQishuiStatus` 相同的“网络增强”：
/// 拉一次 web library 的 `/luna/pc/me`，把昵称 / 头像 / 会员字段并进状态
/// （[`mineradio_core::qishui_library::enrich_status`]）。**与 JS 的刻意偏差**：JS 在
/// 增强失败时走 `qishuiSessionFailure`，会把 `loggedIn` 强行改成 `false`；这里失败就
/// 原样返回本地状态 —— 宁可少几个 profile 字段，也不把已登录误报成未登录。
///
/// 浏览、搜索、歌单、歌词走的都只是 web 通道（带 cookie），不依赖这层增强，
/// 所以增强失败不影响可用性。library 结果按 cookie 指纹缓存 90s，轮询不会打爆上游。
async fn qishui_status_route(state: &AppState) -> Response {
    let cookie = read_qishui_cookie(state);
    let body = qishui_status_enhanced(state, &cookie).await;
    crate::handlers::send_json(body, StatusCode::OK)
}

/// 本地状态 + web library 的 profile 增强（失败时退回本地状态）。
async fn qishui_status_enhanced(state: &AppState, cookie: &str) -> Value {
    let base = qishui_status_value(state, cookie);
    let io = ReqwestQishuiLibraryIo {
        client: state.http.as_deref(),
    };
    qishui_library::enrich_status(&io, cookie, base, &state.qishui_library, now_millis()).await
}

/// 状态体本身。`/check` 确认登录后要把这份状态摊进应答里，所以抽出来共用 ——
/// `get_status` 是纯本地计算（不打上游），两次调用代价可以忽略。
fn qishui_status_value(state: &AppState, cookie: &str) -> Value {
    let normalized = mineradio_http::cookies::normalize_cookie_header(
        &mineradio_http::cookies::CookieInput::text(cookie.to_string()),
    );
    let deps = qishui_deps(state);
    qishui_status::get_status(&normalized, &deps)
}

/// `String(data[key] || '')`。
fn qishui_text(data: &Value, key: &str) -> String {
    match data.get(key) {
        Some(value) if mineradio_core::js::js_truthy(value) => mineradio_core::js::js_string(value),
        _ => String::new(),
    }
}

/// `Number(data[key] || 0)`。
fn qishui_number(data: &Value, key: &str) -> f64 {
    match data.get(key) {
        Some(value) if mineradio_core::js::js_truthy(value) => mineradio_core::js::js_number(value),
        _ => 0.0,
    }
}

/// 同上，但按 JS 的字面量落成 JSON 值。
///
/// 🔴 `f64` 直接进 `json!` 会输出 `2.0`，而 JS 的 `Number(2)` 输出 `2`。
/// JSON 层面两者等价（前端 `JSON.parse` 都得到同一个数），但契约文档与回放比对是按
/// **字节**看的，`2.0` 会在 diff 里刺眼地跳出来。整数值落成整数。
fn qishui_number_json(data: &Value, key: &str) -> Value {
    let value = qishui_number(data, key);
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// `/api/qishui/logout`：删令牌文件 + 清空 cookie，然后回空状态。
///
/// 顺序照 JS：`await qishuiQrLogin.clear()` → `saveQishuiCookie('')` → `clearQishuiAccessToken()`。
/// `qishuiQrLogin.clear()` 只是把扫码会话卡的代次推进一格（本地文件），
/// 在 Rust 侧属于扫码路由的地盘（`qishui_qr_login`），这一版还没有它的实例，跳过即可 ——
/// 效果是"上一次扫码的确认结果不会被复用"，而登出后本来就要重新扫。
async fn qishui_logout(state: &AppState) -> Response {
    // 顺序与 `server.js` 一致：先让会话卡 `clear()`（它会顺手清扫码分区、把 cookie 与
    // msToken 从配置文件里抹掉、代次 +1 让在飞的轮询立刻作废），再删令牌、再清 cookie。
    //
    // 槽是空的（裸跑服务、测试）就跳过这一步 —— 没有扫码窗口，也就没有分区可清。
    // 填了槽但 `clear()` 报错时照 JS 回 500：分区没清干净而谎报成功，用户会以为
    // 已经登出，下次扫码却还挂在旧账号上。
    if let Some(backend) = state.qishui_qr.get() {
        if let Err(error) = backend.clear().await {
            return send_json(
                json!({
                    "provider": "qishui",
                    "ok": false,
                    "error": if error.message.is_empty() {
                        "QISHUI_LOGOUT_FAILED".to_string()
                    } else {
                        error.message.clone()
                    },
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    }
    let token_path = qishui_token_path(state);
    let _ = std::fs::remove_file(&token_path);
    write_qishui_cookie(state, "");
    let body = qishui_status::logout_body(&qishui_deps(state));
    crate::handlers::send_json(body, StatusCode::OK)
}

/// `/api/qishui/signature/status`：`{ provider, bridge }`，纯本机探测、不出网。
async fn qishui_signature_status(_state: &AppState) -> Response {
    let bridge = crate::qishui_host::FsBridgeHost::new().probe_status();
    crate::handlers::send_json(
        serde_json::json!({ "provider": "qishui", "bridge": bridge }),
        StatusCode::OK,
    )
}

/// `handleQishuiUserPlaylists` / `handleQishuiPlaylistTracks` 的宿主半边。
///
/// 请求构造（URL、header 顺序、cookie 归一）在 core 里，这里只负责发出去并翻译错误：
/// JS 的 `requestText` 把非 2xx 折成 `HTTP <status>`，`requestJson` 再把 JSON 解析失败
/// 折成错误 —— 上层要按这个字符串决定是会话失效（401）还是普通失败。
struct ReqwestQishuiLibraryIo<'a> {
    client: Option<&'a HttpClient>,
}

impl QishuiLibraryIo for ReqwestQishuiLibraryIo<'_> {
    async fn request_json(
        &self,
        request: &qishui_library::QishuiRequest,
    ) -> Result<Value, qishui_library::QishuiIoError> {
        let Some(client) = self.client else {
            return Err(qishui_library::QishuiIoError {
                message: "TLS backend unavailable".to_string(),
                status: None,
                code: None,
            });
        };
        let mut builder = HttpRequest::get().timeout(std::time::Duration::from_millis(
            request.timeout_ms.max(1.0) as u64,
        ));
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        if request.method != "GET" || request.body.is_some() {
            builder = builder.method(request.method.clone());
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }
        match client.request_text(&request.url, &builder).await {
            Ok(text) => {
                serde_json::from_str(&text).map_err(|error| qishui_library::QishuiIoError {
                    message: error.to_string(),
                    status: None,
                    code: None,
                })
            }
            Err(error) => Err(qishui_library::QishuiIoError {
                message: match error.status_code() {
                    Some(status) => format!("HTTP {}", status as i64),
                    None => error.message(),
                },
                status: error.status_code().map(f64::from),
                code: None,
            }),
        }
    }
}

/// `/api/qishui/user/playlists`：`handleQishuiUserPlaylists(qishuiCookie)`。
///
/// JS 的 catch 用 `getQishuiStatus(qishuiCookie).configured` 填 `loggedIn`/`configured`，
/// 两个字段同源；这里照抄。
async fn qishui_user_playlists(state: &AppState) -> Response {
    let cookie = read_qishui_cookie(state);
    let status = qishui_status_value(state, &cookie);
    let io = ReqwestQishuiLibraryIo {
        client: state.http.as_deref(),
    };
    let body = qishui_library::handle_user_playlists(
        &io,
        &cookie,
        &status,
        &state.qishui_library,
        now_millis(),
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/qishui/playlist/tracks`：`handleQishuiPlaylistTracks(id, opts, qishuiCookie)`。
///
/// 路由层的 `opts` 规则：只有 `limit || offset` 非零才传对象，否则传 `{}`；
/// `limit` 缺省回落 50。查询串按 JS 的 `parseInt(...) || 0` 解析。
async fn qishui_playlist_tracks(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = {
        let raw = query_str(query, "id");
        if raw.is_empty() {
            "qishui-feed".to_string()
        } else {
            raw.to_string()
        }
    };
    let limit = clamped_query_int(query, "limit", 0, 50, 0);
    let offset = clamped_query_int(query, "offset", 0, 500, 0);
    let opts = if limit != 0 || offset != 0 {
        json!({ "limit": if limit != 0 { limit } else { 50 }, "offset": offset })
    } else {
        json!({})
    };
    let cookie = read_qishui_cookie(state);
    let status = qishui_status_value(state, &cookie);
    let configured = status
        .get("configured")
        .cloned()
        .unwrap_or(Value::Bool(false));
    let io = ReqwestQishuiLibraryIo {
        client: state.http.as_deref(),
    };
    match qishui_library::handle_playlist_tracks(
        &io,
        &json!(id),
        &opts,
        &cookie,
        &status,
        &state.qishui_library,
        now_millis(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "configured": configured, "error": error.message, "tracks": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// 凭据文件的目录：宿主指定的 data root 优先；没设置时退回**项目根**
/// （`public/` 的上一级，与 JS 的 `path.join(__dirname, '..')` 同一个位置）。
fn spotify_root(state: &AppState) -> std::path::PathBuf {
    if let Some(root) = crate::configured_data_root() {
        return root;
    }
    state
        .public_dir
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| state.public_dir.clone())
}

// ---------------------------------------------------------------- 汽水剩余路由

/// 搜索/推荐流的主机半边：cookie、状态与缓存都从 `AppState` 取。
fn qishui_extra_io<'a>(state: &'a AppState) -> ReqwestQishuiLibraryIo<'a> {
    ReqwestQishuiLibraryIo {
        client: state.http.as_deref(),
    }
}

/// `/api/qishui/search`：`handleQishuiSearch(kw, limit, qishuiCookie, offset)`。
///
/// 路由层 clamp 照 JS：`limit ∈ [4,20]` 缺省 12、`offset ≥ 0` 缺省 0。
async fn qishui_search(state: &AppState, query: &Map<String, Value>) -> Response {
    let keywords = query_str(query, "keywords").to_string();
    let limit = clamped_query_int(query, "limit", 4, 20, 12);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let cookie = read_qishui_cookie(state);
    let status = qishui_status_value(state, &cookie);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_search(
        &io,
        &cookie,
        &status,
        &json!(keywords),
        &json!(limit),
        &json!(offset),
        &state.qishui_extra,
        now_millis(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({
                "provider": "qishui",
                "configured": status.get("configured").cloned().unwrap_or(Value::Bool(false)),
                "error": error.message,
                "songs": [],
            }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/feed`：`handleQishuiFeed(limit, qishuiCookie)`，路由层 clamp `[4,12]` 缺省 8。
async fn qishui_feed(state: &AppState, query: &Map<String, Value>) -> Response {
    let limit = clamped_query_int(query, "limit", 4, 12, 8);
    let cookie = read_qishui_cookie(state);
    let status = qishui_status_value(state, &cookie);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_feed(
        &io,
        &cookie,
        &json!(limit),
        &state.qishui_library,
        &state.qishui_extra,
        now_millis(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({
                "provider": "qishui",
                "configured": status.get("configured").cloned().unwrap_or(Value::Bool(false)),
                "error": error.message,
                "songs": [],
            }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/song/comments`：GET 读评论、POST 发评论（`handleQishuiCreateComment`）。
async fn qishui_comments(
    state: &AppState,
    method: &Method,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let id = {
        let given = query_str(query, "id");
        if given.is_empty() {
            query_str(query, "trackId").to_string()
        } else {
            given.to_string()
        }
    };
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    if *method == Method::POST {
        let payload = mineradio_core::request_body::parse_request_body(body);
        let track_id = if id.is_empty() {
            payload
                .get("id")
                .or_else(|| payload.get("trackId"))
                .map(mineradio_core::js::js_string)
                .unwrap_or_default()
        } else {
            id
        };
        let content = payload
            .get("content")
            .or_else(|| payload.get("text"))
            .map(mineradio_core::js::js_string)
            .unwrap_or_default();
        return match qishui_extra::handle_create_comment(
            &io,
            &cookie,
            &track_id,
            &json!(content),
            now_millis(),
        )
        .await
        {
            Ok(body) => send_json(body, StatusCode::OK),
            Err(error) => send_json(
                json!({ "provider": "qishui", "comments": [], "error": error.message }),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        };
    }
    let limit = clamped_query_int(query, "limit", 1, 50, 18);
    let cursor = query_str(query, "cursor").to_string();
    match qishui_extra::handle_comments(
        &io,
        &cookie,
        &id,
        &json!(limit),
        &json!(cursor),
        now_millis(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "comments": [], "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/lyric`：`handleQishuiLyric(id, qishuiCookie)`。
async fn qishui_lyric(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = {
        let given = query_str(query, "id");
        if given.is_empty() {
            query_str(query, "trackId").to_string()
        } else {
            given.to_string()
        }
    };
    let io = qishui_extra_io(state);
    match qishui_extra::handle_lyric(&io, &id, &state.qishui_extra, now_millis()).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "error": error.message, "lyric": "", "tlyric": "" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/song/url`：`handleQishuiSongUrl({id, quality, ...}, qishuiCookie)`。
///
/// 播放提示字段（`vipRequired` / `privilege` / `fee`）JS 会传进 opts，但 Rust 的
/// SEO-only 通路不消费它们（会员判断在 `seo_playback_result` 里按流自带 tier 做）。
async fn qishui_song_url(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = {
        let given = query_str(query, "id");
        if given.is_empty() {
            query_str(query, "trackId").to_string()
        } else {
            given.to_string()
        }
    };
    let quality = query_str(query, "quality").to_string();
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_song_url(
        &io,
        &cookie,
        &json!({ "id": id, "quality": quality }),
        now_millis(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "url": "", "playable": false, "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/song/like/check`：`handleQishuiCheckTracksLiked(ids, qishuiCookie)`。
///
/// 路由层把 `ids`/`id` 按逗号切开、trim、去空，与 JS 一致。
async fn qishui_like_check(state: &AppState, query: &Map<String, Value>) -> Response {
    let raw = {
        let given = query_str(query, "ids");
        if given.is_empty() {
            query_str(query, "id").to_string()
        } else {
            given.to_string()
        }
    };
    let ids: Vec<Value> = raw
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| json!(value))
        .collect();
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_check_tracks_liked(
        &io,
        &cookie,
        &Value::Array(ids),
        &state.qishui_library,
        now_millis(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "liked": {}, "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// JS 的路由 catch 按文案判断 401：`/COOKIE_REQUIRED|login/i`。
fn qishui_auth_error(error: &qishui_library::QishuiIoError) -> bool {
    let haystack = format!(
        "{} {} {}",
        error.message,
        error.code.as_deref().unwrap_or_default(),
        error.status.map(|value| value as i64).unwrap_or_default()
    );
    haystack.contains("COOKIE_REQUIRED") || haystack.to_ascii_lowercase().contains("login")
}

/// `/api/qishui/song/like`：`handleQishuiSetTrackLiked(id, liked, qishuiCookie)`。
async fn qishui_like(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let song = payload.get("song").unwrap_or(&payload);
    let id = song
        .get("providerSongId")
        .or_else(|| song.get("trackId"))
        .or_else(|| song.get("id"))
        .or_else(|| query.get("id"))
        .or_else(|| query.get("trackId"))
        .map(mineradio_core::js::js_string)
        .unwrap_or_default();
    let liked = payload
        .get("like")
        .map(|value| mineradio_core::js::js_string(value) != "false")
        .unwrap_or(true);
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_set_track_liked(&io, &cookie, &id, &json!(liked), now_millis()).await
    {
        Ok(mut body) => {
            if let Some(map) = body.as_object_mut() {
                map.insert("success".into(), Value::Bool(true));
            }
            send_json(body, StatusCode::OK)
        }
        Err(error) => {
            let status = if qishui_auth_error(&error) {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            send_json(
                json!({ "provider": "qishui", "success": false, "error": error.message }),
                status,
            )
        }
    }
}

/// `/api/qishui/playlist/collect`：`handleQishuiSetPlaylistCollected(id, collected, cookie)`。
async fn qishui_playlist_collect(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let id = payload
        .get("id")
        .or_else(|| payload.get("playlistId"))
        .or_else(|| query.get("id"))
        .map(mineradio_core::js::js_string)
        .unwrap_or_default();
    let collected = payload
        .get("collected")
        .map(|value| mineradio_core::js::js_string(value) != "false")
        .unwrap_or(true);
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_set_playlist_collected(
        &io,
        &cookie,
        &id,
        &json!(collected),
        now_millis(),
    )
    .await
    {
        Ok(mut body) => {
            if let Some(map) = body.as_object_mut() {
                map.insert("success".into(), Value::Bool(true));
            }
            send_json(body, StatusCode::OK)
        }
        Err(error) => send_json(
            json!({ "provider": "qishui", "success": false, "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/playlist/add-song`：`handleQishuiPlaylistAddSong(pid, song, cookie)`。
async fn qishui_playlist_add_song(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let pid = payload
        .get("pid")
        .or_else(|| payload.get("playlistId"))
        .or_else(|| query.get("pid"))
        .map(mineradio_core::js::js_string)
        .unwrap_or_default();
    let track = payload
        .get("song")
        .cloned()
        .unwrap_or_else(|| payload.clone());
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_playlist_add_song(&io, &cookie, &pid, &track, now_millis()).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "provider": "qishui", "success": false, "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `/api/qishui/album/collect`：`handleQishuiSetAlbumCollected(id, collected, cookie)`。
async fn qishui_album_collect(
    state: &AppState,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let id = payload
        .get("id")
        .or_else(|| payload.get("albumId"))
        .or_else(|| query.get("id"))
        .map(mineradio_core::js::js_string)
        .unwrap_or_default();
    let collected = payload
        .get("collected")
        .map(|value| mineradio_core::js::js_string(value) != "false")
        .unwrap_or(true);
    let cookie = read_qishui_cookie(state);
    let io = qishui_extra_io(state);
    match qishui_extra::handle_set_album_collected(
        &io,
        &cookie,
        &id,
        &json!(collected),
        now_millis(),
    )
    .await
    {
        Ok(mut body) => {
            if let Some(map) = body.as_object_mut() {
                map.insert("success".into(), Value::Bool(true));
            }
            send_json(body, StatusCode::OK)
        }
        Err(error) => send_json(
            json!({ "provider": "qishui", "success": false, "error": error.message }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// 签名桥的共享实例。授权/撤销都写在本地文件里，`device_id` 也在文件里，
/// 所以一次请求一个实例就够（`QishuiClientBridge` 内部是 `RefCell`，不是 `Sync`）。
fn qishui_signature_bridge(
) -> mineradio_core::qishui_client_state::QishuiClientBridge<crate::qishui_host::FsBridgeHost> {
    mineradio_core::qishui_client_state::QishuiClientBridge::new(
        crate::qishui_host::FsBridgeHost::new(),
    )
}

/// `/api/qishui/signature/authorize`：打开客户端并记录设备身份。
async fn qishui_signature_authorize(_state: &AppState) -> Response {
    let bridge = qishui_signature_bridge();
    let result = bridge.authorize(None);
    let mut body = result;
    if let Some(map) = body.as_object_mut() {
        map.insert("provider".into(), json!("qishui"));
        map.insert("bridge".into(), bridge.status());
    }
    send_json(body, StatusCode::OK)
}

/// `/api/qishui/signature/revoke`：只删本地授权记录。
async fn qishui_signature_revoke(_state: &AppState) -> Response {
    let bridge = qishui_signature_bridge();
    let ok = bridge.revoke();
    send_json(
        json!({ "provider": "qishui", "ok": ok, "bridge": bridge.status() }),
        StatusCode::OK,
    )
}

/// `handleSpotifyStatus()` 的本地部分。
///
/// 账号资料（`/v1/me`）这一刀**不接**：那要打上游、要 429 冷却、要后台刷新，
/// 是独立的一层。这里如实交出 `nickname: "Spotify"` + `membershipKnown: false`，
/// 登录态则完全由本地令牌决定 —— JS 版也是这个优先级（令牌在就是已登录，
/// 绝不拿 `/v1/me` 当状态探测，那是每 45 秒烧一次共享配额）。
fn spotify_status_value(state: &AppState) -> Value {
    let root = spotify_root(state);
    let env = crate::spotify_store::env_snapshot();
    let config = crate::spotify_store::get_config(&env, &root);
    let token = crate::spotify_store::read_stored_token(&env, &root);

    let token_text = |key: &str| -> String {
        token
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let token_number = |key: &str| -> f64 {
        token
            .get(key)
            .map(mineradio_core::js::js_number)
            .unwrap_or(0.0)
    };
    let access_token = token_text("accessToken");
    let refresh_token = token_text("refreshToken");
    let has_token = !(access_token.is_empty() && refresh_token.is_empty());
    let logged_in = has_token;

    let scopes =
        mineradio_core::spotify_mapping::normalize_scopes(&Value::String(token_text("scope")));
    let missing_write_scopes: Vec<Value> = [
        "user-library-modify",
        "playlist-modify-private",
        "playlist-modify-public",
    ]
    .iter()
    .filter(|scope| !scopes.iter().any(|item| item == *scope))
    .map(|scope| json!(scope))
    .collect();

    let mut map = match config {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    mineradio_core::js::js_assign_into(
        &mut map,
        &mineradio_core::spotify_mapping::normalize_profile(&Value::Null),
    );

    let client_credentials = map
        .get("clientCredentialsConfigured")
        .map(mineradio_core::js::js_truthy)
        .unwrap_or(false);
    let like_write = logged_in && scopes.iter().any(|scope| scope == "user-library-modify");
    let playlist_write = logged_in
        && scopes
            .iter()
            .any(|scope| scope == "playlist-modify-private" || scope == "playlist-modify-public");
    let account_write_ready = logged_in && missing_write_scopes.is_empty();

    // `capabilities` 是 `Object.assign({}, config.capabilities, {...})`：在原有键上覆盖，
    // 不能整块替换（外层还留着 `lyric` / `playableUrl` 与将来的键）。
    let mut capabilities = match map.get("capabilities") {
        Some(Value::Object(items)) => items.clone(),
        _ => Map::new(),
    };
    capabilities.insert("search".to_string(), json!(client_credentials || logged_in));
    capabilities.insert(
        "metadata".to_string(),
        json!(client_credentials || logged_in),
    );
    capabilities.insert("userPlaylists".to_string(), json!(logged_in));
    capabilities.insert("likedTracks".to_string(), json!(logged_in));
    capabilities.insert("likeWrite".to_string(), json!(like_write));
    capabilities.insert("playlistWrite".to_string(), json!(playlist_write));

    let base_message = map
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let message = if logged_in {
        if missing_write_scopes.is_empty() {
            "Spotify 登录态已保存，可同步会员状态、喜欢和歌单；播放仍会自动换源。".to_string()
        } else {
            "Spotify 已连接；重新授权一次后可写入喜欢和歌单。播放仍会自动换源。".to_string()
        }
    } else {
        base_message
    };

    map.insert("clientSecret".to_string(), json!(""));
    map.insert("loggedIn".to_string(), json!(logged_in));
    map.insert(
        "configured".to_string(),
        json!(
            map.get("configured")
                .map(mineradio_core::js::js_truthy)
                .unwrap_or(false)
                || logged_in
        ),
    );
    map.insert("profileReady".to_string(), json!(logged_in));
    map.insert("tokenConfigured".to_string(), json!(has_token));
    map.insert(
        "tokenReady".to_string(),
        json!(
            !access_token.is_empty()
                && crate::spotify_store::now_ms() < token_number("expiresAt") - 30_000.0
        ),
    );
    map.insert(
        "authorizedAt".to_string(),
        json!(token_number("authorizedAt")),
    );
    map.insert("stale".to_string(), json!(!logged_in && has_token));
    map.insert("reauthRequired".to_string(), json!(false));
    map.insert("rateLimited".to_string(), json!(false));
    map.insert("retryAfterSeconds".to_string(), json!(0));
    map.insert("error".to_string(), json!(""));
    map.insert("errorMessage".to_string(), json!(""));
    map.insert("capabilities".to_string(), Value::Object(capabilities));
    map.insert(
        "missingWriteScopes".to_string(),
        Value::Array(missing_write_scopes),
    );
    map.insert("accountWriteReady".to_string(), json!(account_write_ready));
    // pathfinder 通道的真实状态：没令牌/被环境变量关掉/刚被上游退役时如实报 web-api。
    let (channel, partner_error) = crate::spotify_partner_mod::status_fields(has_token);
    map.insert("channel".to_string(), json!(channel));
    map.insert("partnerError".to_string(), json!(partner_error));
    map.insert("message".to_string(), json!(message));

    Value::Object(map)
}

fn spotify_status_route(state: &AppState) -> Response {
    crate::handlers::send_json(spotify_status_value(state), StatusCode::OK)
}

/// `/api/spotify/setup/diagnostics`：Spotify 设置自检（`handleSpotifySetupDiagnostics`）。
///
/// 路由没有方法守卫（与 JS 一致）；核心在冷却期内一次上游都不打，这里只把进程级
/// 429 快照传进去，冷却是 `spotify_web::request` 在收到 429 时开的。
async fn spotify_setup_diagnostics(state: &AppState) -> Response {
    let ctx = spotify_web_context(state);
    let snapshot = crate::spotify_web::rate_limit_snapshot(crate::spotify_store::now_ms());
    let gate = mineradio_core::spotify_diagnostics::DiagnosticsGate::new(
        mineradio_core::js::js_truthy(&snapshot["rateLimited"]),
        mineradio_core::js::js_number(&snapshot["retryAfterSeconds"]),
    );
    let io = spotify_web_io(state);
    let body =
        mineradio_core::spotify_diagnostics::handle_setup_diagnostics(&io, &ctx, &gate).await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/config`：保存 Client ID / 回调地址。
///
/// 与 JS 一致：**先保存再重新算一遍状态**，应答是"状态 + 保存回执"的合并体。
/// 校验失败的状态码按 `SPOTIFY_(CLIENT_ID|REDIRECT_URI)_` 前缀分成 400 / 500。
fn spotify_config_route(state: &AppState, method: &Method, body: Option<&[u8]>) -> Response {
    if *method != Method::POST {
        return send_json(
            json!({ "provider": "spotify", "ok": false, "error": "METHOD_NOT_ALLOWED" }),
            StatusCode::METHOD_NOT_ALLOWED,
        );
    }
    let input = match body {
        Some(bytes) if !bytes.is_empty() => {
            serde_json::from_slice::<Value>(bytes).unwrap_or_else(|_| json!({}))
        }
        _ => json!({}),
    };
    let root = spotify_root(state);
    let env = crate::spotify_store::env_snapshot();
    match crate::spotify_store::save_config(&env, &root, &input) {
        Ok(saved) => {
            let mut body = spotify_status_value(state);
            if let Value::Object(map) = &mut body {
                mineradio_core::js::js_assign_into(map, &saved);
            }
            let logged_in = body
                .get("loggedIn")
                .map(mineradio_core::js::js_truthy)
                .unwrap_or(false);
            let message = if logged_in {
                body.get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            } else {
                "Spotify Client ID 已保存，可打开官方 OAuth 授权。".to_string()
            };
            body["ok"] = json!(true);
            body["configured"] = json!(true);
            body["oauthConfigured"] = json!(true);
            body["message"] = json!(message);
            crate::handlers::send_json(body, StatusCode::OK)
        }
        Err(error) => {
            let code = error
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("SPOTIFY_CONFIG_SAVE_FAILED")
                .to_string();
            let status = if code.starts_with("SPOTIFY_CLIENT_ID_")
                || code.starts_with("SPOTIFY_REDIRECT_URI_")
            {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            let message = match code.as_str() {
                "SPOTIFY_CLIENT_ID_REQUIRED" | "SPOTIFY_CLIENT_ID_INVALID" => {
                    "Client ID 格式不正确，请只复制 Spotify Dashboard 中的 Client ID。".to_string()
                }
                "SPOTIFY_REDIRECT_URI_INVALID" | "SPOTIFY_REDIRECT_URI_MISSING" => {
                    "回调地址无效，请使用 Mineradio 显示的 127.0.0.1 回调地址。".to_string()
                }
                _ => error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Spotify 配置保存失败。")
                    .to_string(),
            };
            let config = crate::spotify_store::get_config(&env, &root);
            send_json(
                json!({
                    "provider": "spotify",
                    "ok": false,
                    "configured": config
                        .get("configured")
                        .map(mineradio_core::js::js_truthy)
                        .unwrap_or(false),
                    "loggedIn": false,
                    "error": code,
                    "message": message,
                    "missing": error.get("missing").cloned().unwrap_or_else(|| json!([])),
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/logout`：删令牌文件。
///
/// 只清令牌，**不动配置**（Client ID 是用户的设置，不是凭据）。扫码 / 授权窗口的
/// 分区由 Tauri 侧的登录模块自己清，与 JS 的 `clearSpotifyMusicLoginSession` 分工一致。
fn spotify_logout(state: &AppState) -> Response {
    let root = spotify_root(state);
    let env = crate::spotify_store::env_snapshot();
    crate::handlers::send_json(
        crate::spotify_store::clear_token(&env, &root),
        StatusCode::OK,
    )
}

/// `/api/qishui/login/qrcode`：起窗口、算签名、出码。
///
/// 应答体逐字段照 `server.js` 的同一分支。`qrcode` 是 SVG 的 data URL（JS 那边是 PNG，
/// 前端是 `<img src>`，两种都认）。
async fn qishui_qr_code(state: &AppState) -> Response {
    let Some(backend) = state.qishui_qr.get() else {
        return crate::api::not_implemented("/api/qishui/login/qrcode", "GET");
    };
    match backend.create_qr_code().await {
        Ok(result) => {
            let data = result.get("data").cloned().unwrap_or_else(|| json!({}));
            send_json(
                json!({
                    "provider": "qishui",
                    "token": qishui_text(&data, "token"),
                    "qrcode": qishui_text(&data, "qrcode"),
                    "qrcodeIndexUrl": qishui_text(&data, "qrcode_index_url"),
                    "expireTime": qishui_number_json(&data, "expire_time"),
                    "message": "请用汽水音乐 App 扫码并确认登录",
                }),
                StatusCode::OK,
            )
        }
        Err(error) => {
            let code = if error.code.is_empty() {
                "QISHUI_QR_CREATE_FAILED".to_string()
            } else {
                error.code.clone()
            };
            send_json(
                json!({
                    "provider": "qishui",
                    "token": "",
                    "qrcode": "",
                    "error": code,
                    "message": if error.message.is_empty() {
                        "汽水音乐二维码生成失败".to_string()
                    } else {
                        error.message.clone()
                    },
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    }
}

/// `/api/qishui/login/check`：轮询扫码状态，确认后把会话 cookie 落盘。
///
/// 三种结局各走一条分支，与 JS 一一对应：
///
/// * **确认**（`confirmed && error_code === 0 && 会话卡说已登录`）→ 进一步看本地状态：
///   `reauth_required` / `verifying` / 成功落盘。
/// * **还没确认** → 把上游的 `status` 归一化成 `waiting` / `scanned` / `expired` /
///   `rate_limited` / `verifying`。
/// * **二次验证被取消** → 409 + `mfa_cancelled`（前端据此提示"验证未完成"，不是"失败"）。
async fn qishui_qr_check(state: &AppState, query: &Map<String, Value>) -> Response {
    let Some(backend) = state.qishui_qr.get() else {
        return crate::api::not_implemented("/api/qishui/login/check", "GET");
    };
    let token = query_str(query, "token").trim().to_string();
    if token.is_empty() {
        return send_json(
            json!({
                "provider": "qishui",
                "loggedIn": false,
                "status": "missing_token",
                "error": "QISHUI_QR_TOKEN_REQUIRED",
                "message": "二维码登录 token 缺失",
            }),
            StatusCode::BAD_REQUEST,
        );
    }

    let result = match backend.check_qr_connect(&token).await {
        Ok(result) => result,
        Err(error) => {
            let cancelled = error.code == mineradio_core::qishui_auth::ERR_MFA_CANCELLED;
            let code = if error.code.is_empty() {
                "QISHUI_QR_CHECK_FAILED".to_string()
            } else {
                error.code.clone()
            };
            return send_json(
                json!({
                    "provider": "qishui",
                    "loggedIn": false,
                    "status": if cancelled { "mfa_cancelled" } else { "error" },
                    "error": code,
                    "message": if error.message.is_empty() {
                        "汽水音乐登录状态检查失败".to_string()
                    } else {
                        error.message.clone()
                    },
                }),
                if cancelled {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                },
            );
        }
    };

    let data = result.get("data").cloned().unwrap_or_else(|| json!({}));
    let error_code = qishui_number(&data, "error_code");
    let confirmed = data.get("confirmed") == Some(&Value::Bool(true));
    let card = backend.status();
    let card_logged_in = card.get("loggedIn") == Some(&Value::Bool(true));

    if confirmed && error_code == 0.0 && card_logged_in {
        let cookie = backend.cookie();
        if !mineradio_core::qishui_qr_login::has_login_cookie(&cookie) {
            return send_json(
                json!({
                    "provider": "qishui",
                    "loggedIn": false,
                    "status": "error",
                    "error": "QISHUI_QR_CHECK_FAILED",
                    "message": "QISHUI_QR_SESSION_COOKIE_MISSING",
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
        let status = qishui_status_enhanced(state, &cookie).await;
        let reauth = status.get("reauthRequired") == Some(&Value::Bool(true));
        let logged_in = status.get("loggedIn") == Some(&Value::Bool(true));
        if reauth {
            let mut body = status;
            body["ok"] = Value::Bool(false);
            body["status"] = json!("reauth_required");
            return send_json(body, StatusCode::OK);
        }
        if !logged_in {
            let mut body = status;
            body["ok"] = Value::Bool(false);
            body["status"] = json!("verifying");
            return send_json(body, StatusCode::OK);
        }
        write_qishui_cookie(state, &cookie);
        let mut body = status;
        body["provider"] = json!("qishui");
        body["ok"] = Value::Bool(true);
        body["loggedIn"] = Value::Bool(true);
        body["webSession"] = Value::Bool(true);
        body["cookieReady"] = Value::Bool(true);
        body["status"] = json!("confirmed");
        body["errorCode"] = json!(0);
        body["error_code"] = json!(0);
        body["message"] = json!("登录成功");
        return send_json(body, StatusCode::OK);
    }

    // `String(data.status || '').trim()` 之后按 error_code 与字面量归一化。
    let raw = qishui_text(&data, "status").trim().to_string();
    let status_text = if error_code == 2.0 {
        "expired"
    } else if error_code == 7.0 {
        "rate_limited"
    } else if raw == "2" || raw == "scanned" {
        "scanned"
    } else if raw == "3" || raw == "confirmed" {
        // 上游确认了，但会话 cookie 还没落到本地。老实说"正在验证"，
        // 否则前端会一直停在"等待扫码确认"，看着像码没扫上。
        "verifying"
    } else if raw.is_empty() || raw == "1" || raw == "new" {
        "waiting"
    } else {
        // 认不出的状态原样透出（JS 里 `status` 就是那个字符串）。
        raw.as_str()
    };
    let message = {
        let from_result = result
            .get("message")
            .map(mineradio_core::js::js_string)
            .unwrap_or_default();
        if from_result.is_empty() {
            qishui_text(&data, "description")
        } else {
            from_result
        }
    };
    send_json(
        json!({
            "provider": "qishui",
            "loggedIn": false,
            "status": status_text,
            "errorCode": qishui_number_json(&data, "error_code"),
            "error_code": qishui_number_json(&data, "error_code"),
            "retryAfterMs": if error_code == 7.0 { 60000 } else { 0 },
            "message": message,
        }),
        StatusCode::OK,
    )
}

// ── Apple Music ─────────────────────────────────────────────────────────────

/// Apple Music 的六条路由。
///
/// requester 是 [`mineradio_core::apple_music_host::Companion`]：宿主是**独立原生进程**
/// （随安装包放在 `resources/apple-music/windows/`），走 stdin/stdout 的逐行 JSON。
/// 业务操作在父进程里被翻成**页内脚本** —— `companionRequests.cjs` 的
/// `requestExpression` 把 `readFromPage` 等六个函数 `toString()` 嵌进表达式，那六个函数
/// 的源码由 `scripts/gen-apple-music-expressions.js` 生成成 Rust 常量
/// （`apple_music_page.rs`），所以页面里跑的就是 JS 写的同一份逻辑。
///
/// exe 不在盘上时 `Companion::available()` 是 `false`，六条路由如实回
/// `APPLE_MUSIC_RUNTIME_UNAVAILABLE` / `configured: false` —— 与 Electron 版「宿主没编出来」
/// 时的应答**完全一致**，前端据此把 AM 面板标成 runtime-unavailable 并禁用按钮。
/// 这比 501 强：501 会被读成「这个版本还没搬」，而真话是「本机没有宿主」。
///
/// 这一层只接五个**读**操作（search / playlists / playlistTracks / playlistTrackCount /
/// lyrics）。播放、账号、电台、登录窗口都在渲染层的 `appleMusicRequest` 桥里，不在服务端。
fn apple_music_api(
    state: &AppState,
) -> mineradio_core::apple_music_api::AppleMusicApi<
    mineradio_core::apple_music_host::Companion,
    mineradio_core::apple_music_api::SystemClock,
> {
    mineradio_core::apple_music_api::AppleMusicApi::new(
        mineradio_core::apple_music_host::Companion::clone(&state.apple_music_companion),
        mineradio_core::apple_music_api::SystemClock,
    )
    .with_lyric_cache(std::sync::Arc::clone(&state.apple_music_lyrics))
    // Tauri 链路比 Electron 多一次 WebView2 evaluate 往返：JS 原版的 700 ms 单次预算实测
    // 每次都超时（710/758/766 ms），「N 首」于是永远是 0。放宽到 1500 ms 单次 / 3500 ms 总预算。
    // The Tauri path adds a WebView2 evaluate round-trip; the JS 700 ms attempt budget timed
    // out on every measured call, so widen it here (not in the recorded-parity defaults).
    .with_count_budgets(3500, 1500)
}

/// `Math.max(min, Math.min(max, parseInt(v || default, 10) || default))`。
fn clamped_query_int(
    query: &Map<String, Value>,
    key: &str,
    min: i64,
    max: i64,
    fallback: i64,
) -> i64 {
    let raw = query_str(query, key).trim();
    let parsed = if raw.is_empty() {
        fallback
    } else {
        raw.parse::<i64>().unwrap_or(0)
    };
    let value = if parsed == 0 { fallback } else { parsed };
    value.clamp(min, max)
}

/// `/api/apple-music/request`：渲染层 `appleMusicRequest` 的通用入口。
///
/// 请求体 `{ operation, params }`，返回宿主/页面给的那个对象（`{ok,data|error}`），
/// 与 Electron 主进程 `requestAppleMusic()` 的返回**逐字段一致**：前端按
/// `result.ok` / `result.error` 分支，不包一层。
async fn apple_music_request(state: &AppState, method: &Method, body: Option<&[u8]>) -> Response {
    if *method != Method::POST {
        return send_json(
            json!({ "provider": "appleMusic", "ok": false, "error": "METHOD_NOT_ALLOWED" }),
            StatusCode::METHOD_NOT_ALLOWED,
        );
    }
    let request: Value = match body.and_then(|bytes| serde_json::from_slice(bytes).ok()) {
        Some(value) => value,
        None => {
            return send_json(
                json!({ "ok": false, "error": "invalid-request" }),
                StatusCode::OK,
            );
        }
    };
    let Some(operation) = request.get("operation").and_then(Value::as_str) else {
        return send_json(
            json!({ "ok": false, "error": "invalid-request" }),
            StatusCode::OK,
        );
    };
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = state
        .apple_music_companion
        .request_op(operation, &params)
        .await;
    send_json(result, StatusCode::OK)
}

async fn apple_music_search(state: &AppState, query: &Map<String, Value>) -> Response {
    let keywords = {
        let given = query_str(query, "keywords");
        if given.is_empty() {
            query_str(query, "q")
        } else {
            given
        }
    };
    let limit = clamped_query_int(query, "limit", 1, 20, 10);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let api = apple_music_api(state);
    match api
        .search(&json!(keywords), &json!(limit), &json!(offset))
        .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(_) => send_json(
            json!({
                "provider": "applemusic",
                "configured": false,
                "error": "request-failed",
                "songs": [],
            }),
            StatusCode::BAD_GATEWAY,
        ),
    }
}

async fn apple_music_playlists(state: &AppState, query: &Map<String, Value>) -> Response {
    let limit = clamped_query_int(query, "limit", 1, 100, 25);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let api = apple_music_api(state);
    match api.playlists(&json!(limit), &json!(offset)).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(_) => send_json(
            json!({
                "provider": "applemusic",
                "configured": false,
                "error": "request-failed",
                "playlists": [],
            }),
            StatusCode::BAD_GATEWAY,
        ),
    }
}

async fn apple_music_playlist_counts(state: &AppState, query: &Map<String, Value>) -> Response {
    // `String(ids || '').split(',').filter(Boolean)`
    let raw = query_str(query, "ids");
    let ids: Vec<Value> = raw
        .split(',')
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .map(|item| json!(item))
        .collect();
    let api = apple_music_api(state);
    send_json(
        api.playlist_counts(&Value::Array(ids)).await,
        StatusCode::OK,
    )
}

async fn apple_music_playlist_tracks(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = query_str(query, "id");
    let limit = clamped_query_int(query, "limit", 1, 100, 25);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let api = apple_music_api(state);
    match api
        .playlist_tracks(&json!(id), &json!(limit), &json!(offset))
        .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(_) => send_json(
            json!({
                "provider": "applemusic",
                "configured": false,
                "error": "request-failed",
                "songs": [],
            }),
            StatusCode::BAD_GATEWAY,
        ),
    }
}

async fn apple_music_lyric(state: &AppState, query: &Map<String, Value>) -> Response {
    // `id || catalogId`
    let id = {
        let given = query_str(query, "id");
        if given.is_empty() {
            query_str(query, "catalogId")
        } else {
            given
        }
    };
    let api = apple_music_api(state);
    send_json(api.lyric(&json!(id)).await, StatusCode::OK)
}

/// 更新下载一族：Electron 时代就停用了，恒定 410。
fn update_external_only() -> Response {
    send_json(
        json!({
            "ok": false,
            "externalOnly": true,
            "error": "UPDATE_EXTERNAL_ONLY",
            "message": "Mineradio 已停用客户端本地下载与快速补丁，请使用外部下载页面。",
        }),
        StatusCode::GONE,
    )
}

/// `/api/app/version`：包信息 + 更新配置折叠成一条应答。
///
/// 折叠逻辑在 [`mineradio_core::app_info::app_version_body`]（18 条回放钉着），
/// 这里只补两样宿主数据：启动时读好的 `package.json` 与当前环境变量快照。
fn app_version(state: &AppState) -> Response {
    send_json(
        app_version_body(&state.app_package, &env_snapshot()),
        StatusCode::OK,
    )
}

/// `app_version_body` 会读到的环境变量。
///
/// 只收这些键：整个 `std::env::vars()` 不适合塞进 JSON（含无关变量，也可能带上敏感值）。
const APP_INFO_ENV_KEYS: [&str; 10] = [
    "MINERADIO_VERSION",
    "MINERADIO_UPDATE_REPOSITORY",
    "GITHUB_REPOSITORY",
    "MINERADIO_UPDATE_OWNER",
    "MINERADIO_UPDATE_REPO",
    "MINERADIO_UPDATE_MANIFEST",
    "MINERADIO_UPDATE_MANIFEST_URL",
    "MINERADIO_UPDATE_MANIFEST_FILE",
    "MINERADIO_UPDATE_MIRRORS",
    "MINERADIO_UPDATE_MIRROR",
];

/// 环境变量快照。缺失的键**不插**（JS 里是 `undefined`，与空串的语义不同）。
fn env_snapshot() -> Value {
    let mut map = Map::new();
    for key in APP_INFO_ENV_KEYS {
        if let Ok(value) = std::env::var(key) {
            map.insert(key.to_string(), Value::String(value));
        }
    }
    Value::Object(map)
}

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
async fn netease_song_url(state: &AppState, query: &Map<String, Value>) -> Response {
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
struct ReqwestSongUrlIo<'a> {
    client: &'a HttpClient,
    cookie: String,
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
async fn netease_playlist_tracks(state: &AppState, query: &Map<String, Value>) -> Response {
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
fn bare_parse_int(raw: &str) -> i64 {
    let value = mineradio_core::netease_search::node_parse_int_public(raw);
    if value.is_nan() || value == 0.0 {
        0
    } else {
        value as i64
    }
}

/// [`PlaylistIo`] 的 reqwest 实现。三条上游都是 `weapi`。
struct ReqwestPlaylistIo<'a> {
    client: &'a HttpClient,
    cookie: String,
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
async fn netease_artist_detail(state: &AppState, query: &Map<String, Value>) -> Response {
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
struct ReqwestArtistIo<'a> {
    client: &'a HttpClient,
    cookie: String,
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
async fn podcast_hot(state: &AppState, query: &Map<String, Value>) -> Response {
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
struct ReqwestPodcastIo<'a> {
    client: &'a HttpClient,
    cookie: String,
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
async fn send_weapi(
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
struct ReqwestPodcastDetailIo<'a> {
    client: &'a HttpClient,
    cookie: String,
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
async fn netease_podcast_detail(state: &AppState, query: &Map<String, Value>) -> Response {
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
async fn netease_podcast_programs(state: &AppState, query: &Map<String, Value>) -> Response {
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
async fn discover_home_route(state: &AppState) -> Response {
    use mineradio_core::discover_home::{discover_home, discover_user, starter_discover_body};

    let cookie = read_cookie(state);
    let now = now_millis() as i64;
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
struct ReqwestDiscoverIo<'a> {
    client: &'a HttpClient,
    cookie: Value,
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

/// `/api/qq/search`：QQ 音乐搜索。
///
/// 编排在 [`mineradio_core::qq_search`]（20 条回放钉着 **请求序列**与**签名 URL**），
/// 这里只做参数 clamp、真实 HTTP 与状态码。
///
/// 三段上游**全程匿名** —— `handleQQSearch(keywords, limit, offset)` 连 cookie 都不收，
/// 所以这里**不读** `.qq-cookie`（登录态只影响播放票据，不影响搜索）。
async fn qq_search(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::qq_search::handle_qq_search;

    // 路由层的下限是 4（`Math.max(4, Math.min(30, …))`），比 core 里的 `Math.max(1, …)` 宽一档。
    let limit = clamped_query_int(query, "limit", 4, 30, 12);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let keywords = query_str(query, "keywords");

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "qq", "error": "TLS backend unavailable", "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };

    // `String(Date.now()) + String(Math.random()).slice(2, 8)` —— 它是签名输入的一部分。
    let search_id = format!("{}{}", now_millis() as i64, random_six_digits());
    let io = ReqwestQqSearchIo { client };
    match handle_qq_search(&io, keywords, limit, offset, &search_id).await {
        Ok(songs) => {
            let count = songs.len() as i64;
            send_json(
                json!({
                    "provider": "qq",
                    "songs": songs,
                    "offset": offset,
                    "limit": limit,
                    "nextOffset": offset + count,
                    "hasMore": count >= limit,
                }),
                StatusCode::OK,
            )
        }
        // 只有 `qqSmartboxSearch` 的错会走到这里（全量搜索与 detail 的错都在编排层吞了）。
        Err(error) => send_json(
            json!({ "provider": "qq", "error": error, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `String(Math.random()).slice(2, 8)`：6 位数字（可能带前导零）。
///
/// 不引 `rand`：`Math.random` 本来也不是密码学随机，只要「每请求不同」即可。
/// 与 [`random_token`] 同一套混合手法，只保留低 6 位。
fn random_six_digits() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mixed = nanos ^ (seq + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!("{:06}", mixed % 1_000_000)
}

/// [`QqSearchIo`] 的 reqwest 实现：**只发请求、只回文本**。
///
/// 解析（严格 `JSON.parse` 还是剥 JSONP）留给 `qq_search` 的编排层 —— 那才是
/// 与 JS 的 `requestJson` / `qqMusicRequest` 一一对应的地方。
struct ReqwestQqSearchIo<'a> {
    client: &'a HttpClient,
}

impl ReqwestQqSearchIo<'_> {
    /// `requestText`：非 2xx 时 reject `HTTP <status>`（JS 就是这条文本）。
    async fn send(&self, request: HttpRequest, url: &str) -> Result<String, String> {
        match self.client.request_text(url, &request).await {
            Ok(text) => Ok(text),
            Err(error) => match error.status_code() {
                Some(status) => Err(format!("HTTP {status}")),
                None => Err(error.message()),
            },
        }
    }
}

impl mineradio_core::qq_search::QqSearchIo for ReqwestQqSearchIo<'_> {
    async fn get_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
    ) -> Result<String, String> {
        // `requestText` 的默认超时是 `opts.timeoutMs || 10000`。
        let mut request = HttpRequest::get().timeout(std::time::Duration::from_millis(10_000));
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        self.send(request, url).await
    }

    async fn post_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
        body: &str,
    ) -> Result<String, String> {
        let mut request = HttpRequest::get()
            .method("POST")
            .timeout(std::time::Duration::from_millis(10_000))
            .body(body.to_string());
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        self.send(request, url).await
    }
}

/// `/api/kugou/search`：酷狗搜索。
///
/// 编排在 [`mineradio_core::kugou_search`]（18 条回放钉着 **请求序列**、映射与分页），
/// 这里只做参数 clamp、真实 HTTP、共享缓存与状态码。
///
/// 与 QQ 那条不同：**要读 `.kugou-cookie`**。搜索本身不校验登录，但请求串里的
/// `userid` / `token` / `mid`（以及 `Cookie:` 头）都来自它 —— 登录态影响的是
/// 上游给的 `Privilege`（进而 `playable`），所以同一句关键词换个账号结果不同。
async fn kugou_search(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::kugou_search::handle_kugou_search;

    // 路由层的 clamp：`Math.max(4, Math.min(20, …))` / `Math.max(0, …)`（比 core 宽一档）。
    let limit = clamped_query_int(query, "limit", 4, 20, 12);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let keywords = query_str(query, "keywords");

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "provider": "kugou", "error": "TLS backend unavailable", "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };

    let io = ReqwestKugouSearchIo { client };
    let cookie = Value::String(read_kugou_cookie(state));
    let outcome = handle_kugou_search(
        &io,
        &Value::String(keywords.to_string()),
        &json!(limit),
        &cookie,
        &json!(offset),
        &state.kugou_search_cache,
        now_millis(),
    )
    .await;
    match outcome {
        Ok(songs) => {
            let count = songs.len() as i64;
            send_json(
                json!({
                    "provider": "kugou",
                    "songs": songs,
                    "offset": offset,
                    "limit": limit,
                    "nextOffset": offset + count,
                    "hasMore": count >= limit,
                }),
                StatusCode::OK,
            )
        }
        // 上游 `status !== 1` / 形状不对 / HTTP 错误都走这里（JS 的 catch 只有这一层）。
        Err(error) => send_json(
            json!({ "provider": "kugou", "error": error, "songs": [] }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// [`KugouSearchIo`] 的 reqwest 实现：**只发请求、只回文本**。
///
/// 解析（严格 `JSON.parse` 与那句 `Invalid JSON from <url>`）留给编排层 ——
/// 与 QQ 那一刀同一个约定，这里只把 HTTP 状态码翻成 `HTTP <status>`。
struct ReqwestKugouSearchIo<'a> {
    client: &'a HttpClient,
}

impl mineradio_core::kugou_search::KugouSearchIo for ReqwestKugouSearchIo<'_> {
    async fn get_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
    ) -> Result<String, String> {
        // 酷狗自己的 `requestText` 默认超时是 `opts.timeoutMs || 12000`（不是 qq 那边的 10000）。
        let mut request = HttpRequest::get().timeout(std::time::Duration::from_millis(12_000));
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        match self.client.request_text(url, &request).await {
            Ok(text) => Ok(text),
            Err(error) => match error.status_code() {
                Some(status) => Err(format!("HTTP {status}")),
                None => Err(error.message()),
            },
        }
    }
}

/// `/api/album/detail`（网易云）：专辑详情。
///
/// 编排在 [`mineradio_core::netease_album`]（26 条回放钉着），这里只做 cookie、
/// 真实 HTTP 客户端、状态码。
async fn netease_album_detail(state: &AppState, query: &Map<String, Value>) -> Response {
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
struct ReqwestAlbumIo<'a> {
    client: &'a HttpClient,
    cookie: String,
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
async fn netease_lyric(state: &AppState, query: &Map<String, Value>) -> Response {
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
fn cookie_path(state: &AppState) -> std::path::PathBuf {
    user_data_file(state, ".cookie")
}

/// 读 `.cookie`（只读）。缺文件 / 空文件都返回空串。
fn read_cookie(state: &AppState) -> String {
    std::fs::read_to_string(cookie_path(state))
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// `saveCookie(c)` 的落盘一半：写 `<project_root>/.cookie`。
///
/// JS 的 `saveConfiguredCookieStore` 走凭据库（加密）；这边的 `.cookie` 是 Tauri 侧
/// 还没接凭据库之前的明文落点，与 [`read_cookie`] 成对。空串 = 清掉凭据。
fn write_cookie(state: &AppState, text: &str) {
    let path = cookie_path(state);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 写失败不该把登录态查询拖垮（JS 的 saveCookie 也吞异常）。
    let _ = std::fs::write(&path, text);
}

/// [`LyricIo`] 的 reqwest 实现。
struct ReqwestLyricIo<'a> {
    client: &'a HttpClient,
    cookie: String,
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
fn netease_seeds() -> mineradio_core::netease_request::RequestSeeds {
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
async fn netease_search(state: &AppState, query: &Map<String, Value>) -> Response {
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

/// `/api/weather/radio`：open-meteo（geocode + forecast）+ 网易云搜索编排。
///
/// 编排全在 [`mineradio_core::weather_open_meteo::build_weather_radio`]，这里只做三件事：
/// 拼 `params`（路由 query → JS 那个对象）、接两个出网实现、按 `ok` 折状态码。
///
/// ## `params` 必须逐字照抄路由那一行
///
/// ```js
/// { city: get('city') || get('q') || '', lat: get('lat'), lon: get('lon'),
///   timezone: get('timezone') || '' }
/// ```
///
/// 🔴 `lat` / `lon` 缺失时是 **`null`**（不是 `''`）—— `clampNumber(null)` 与
/// `clampNumber('')` 都是 `NaN`，但 `JSON.stringify` 之后一个是 `null` 一个是 `""`，
/// 回放能看出差别。另外 `city` / `timezone` 走 `||`，空串要继续往后落。
async fn weather_radio(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::weather_open_meteo::{build_weather_radio, now_ms, system_local_hour};

    let Some(client) = state.http.as_deref() else {
        return send_json(
            mineradio_core::weather_open_meteo::weather_radio_failure("TLS backend unavailable"),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };

    let params = weather_radio_params(query);

    let meteo = ReqwestOpenMeteoIo { client };
    let search = ReqwestWeatherSearchIo {
        client,
        cookie: read_cookie(state),
    };
    let body = build_weather_radio(&meteo, &search, &params, system_local_hour(), now_ms()).await;
    let status = if body.get("ok").and_then(Value::as_bool) == Some(true) {
        StatusCode::OK
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    send_json(body, status)
}

/// 路由 query → `buildWeatherRadio` 的 `params`。
///
/// ```js
/// { city: get('city') || get('q') || '', lat: get('lat'), lon: get('lon'),
///   timezone: get('timezone') || '' }
/// ```
///
/// 🔴 `lat` / `lon` 缺失时是 **`null`**，不是 `''` —— `clampNumber` 对两者都返回 `NaN`，
/// 但 `JSON.stringify` 之后一个是 `null` 一个是 `""`，回放能看出差别。
pub(crate) fn weather_radio_params(query: &Map<String, Value>) -> Value {
    let truthy = |key: &str| -> Option<Value> {
        query
            .get(key)
            .filter(|value| mineradio_core::js::js_truthy(value))
            .cloned()
    };
    json!({
        "city": truthy("city")
            .or_else(|| truthy("q"))
            .unwrap_or_else(|| Value::from("")),
        "lat": query.get("lat").cloned().unwrap_or(Value::Null),
        "lon": query.get("lon").cloned().unwrap_or(Value::Null),
        "timezone": truthy("timezone").unwrap_or_else(|| Value::from("")),
    })
}

/// [`OpenMeteoIo`] 的 reqwest 实现：`requestJson(url, { headers: { 'User-Agent': UA } })`。
struct ReqwestOpenMeteoIo<'a> {
    client: &'a HttpClient,
}

impl mineradio_core::weather_open_meteo::OpenMeteoIo for ReqwestOpenMeteoIo<'_> {
    fn get_json(
        &self,
        url: &str,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send {
        let request = mineradio_http::Request::get().header("User-Agent", DESKTOP_CHROME_UA);
        async move {
            match self.client.request_json(url, &request).await {
                Ok(value) => Ok(value),
                // `HTTP <code>` / `Invalid JSON from <url>` —— 与 JS `err.message` 逐字一致。
                Err(err) => Err(err.message()),
            }
        }
    }
}

/// [`WeatherSearchIo`] 的实现：把 `handleSearch(keywords, 6)` 折到网易云搜索编排上。
///
/// cookie 与 `/api/search` 同源（`<project_root>/.cookie`，只读），空串按「未登录」处理。
struct ReqwestWeatherSearchIo<'a> {
    client: &'a HttpClient,
    cookie: String,
}

impl mineradio_core::weather_open_meteo::WeatherSearchIo for ReqwestWeatherSearchIo<'_> {
    fn search(
        &self,
        keywords: &str,
        limit: i64,
    ) -> impl std::future::Future<Output = Result<Vec<Value>, String>> + Send {
        use mineradio_core::netease_search::{search_with_status, SearchParams};

        let params = SearchParams {
            keywords: keywords.to_string(),
            limit,
            offset: 0,
            cookie: if self.cookie.is_empty() {
                Value::Null
            } else {
                Value::String(self.cookie.clone())
            },
            user_agent: DESKTOP_CHROME_UA.to_string(),
        };
        let io = ReqwestNeteaseIo {
            client: self.client,
        };
        async move {
            let (status, songs) = search_with_status(&io, &params).await?;
            if status == 200 {
                Ok(songs)
            } else {
                // JS 的 `cloudsearch` 这时候会 reject，`allSettled` 把它吞掉。
                Err(format!("NETEASE_SEARCH_{status}"))
            }
        }
    }
}

/// [`SearchIo`] 的 reqwest 实现：把 `BuiltRequest` 发出去并归一化。
///
/// 归一化复刻 `NeteaseCloudMusicApi/util/request.js`：`
/// `answer.status = Number(answer.body.code || res.status)`，
/// `SPECIAL_STATUS_CODES` 里的码置 200，最后夹到 `(100, 600)` 之外给 400 ——
/// 这一段在 `netease_search::normalize_cloudsearch_response` 里已经做过一遍，
/// 所以这里只把**原始** HTTP 结果交出去。
struct ReqwestNeteaseIo<'a> {
    client: &'a HttpClient,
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
const SEARCH_TIMEOUT_MS: u64 = 12_000;

/// 填随机字节。没有 `rand` 依赖，用系统时间 + 进程 id 铺开再打散 ——
/// **这不是密码学随机**，但 `requestId` / `ntes_nuid` 只用来去重与防重放，
/// 且同一次请求里各字段互相独立即可。
fn fill_random(out: &mut [u8]) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0)
        .hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    let mut state = hasher.finish();
    for slot in out.iter_mut() {
        // xorshift64*：够用且无依赖。
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *slot = (state & 0xFF) as u8;
    }
}

/// `<n 个小写字母>`（`CryptoJS` 那套的等价物，只要求形态对）。
fn random_lowercase(count: usize, bytes: &[u8]) -> String {
    (0..count)
        .map(|index| {
            let byte = bytes[index % bytes.len().max(1)];
            (b'a' + (byte % 26)) as char
        })
        .collect()
}

/// 16 字符大写字母表（见 `netease_crypto` 的说明：大写排在小写之后）。
fn random_secret_key(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    (0..16)
        .map(|index| {
            let byte = bytes[index % bytes.len().max(1)];
            ALPHABET[(byte as usize) % ALPHABET.len()] as char
        })
        .collect()
}

/// `/api/update/latest`：更新检查。三条线路的降级链全在
/// [`mineradio_core::update_fetch`] 里（32 条编排级回放钉着），这里只负责
/// 把 `package.json` + 环境变量快照交给它，再接上真实的 HTTP 客户端。
///
/// ## 与 JS 的一处已知偏差
///
/// `reason` 里可能嵌 JSON 解析器的错误文本 —— JS 是 V8 的
/// `Expected property name or '}' in JSON at position 1`，这里是 serde 的
/// `key must be a string at line 1 column 2`。引擎不同，无法逐字一致；这段文本
/// 只作诊断用（前端不解析它），行为（走 yml 降级）完全一致。
async fn update_latest(state: &AppState) -> Response {
    use mineradio_core::update_check::read_update_config;
    use mineradio_core::update_fetch::{fetch_latest_update_info, UpdateEnv};

    // `UPDATE_FALLBACK_NOTES`（server.js 220 行）—— 编排在 notes 为空时用它兜底。
    const FALLBACK_NOTES: [&str; 2] = [
        "本次下载入口已更换，请使用公告中的新网盘链接，并更新旧收藏。",
        "修复音乐接口的登录、账号识别与播放稳定性问题。",
    ];

    let env = env_snapshot();
    let config = read_update_config(&state.app_package, &env);
    // `APP_VERSION = env.MINERADIO_VERSION || pkg.version || '2.2.0'` —— 与 `/api/app/version` 同一套折叠。
    let app_version = {
        let from_env = env
            .get("MINERADIO_VERSION")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        let from_pkg = state
            .app_package
            .get("version")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        from_env
            .or(from_pkg)
            .unwrap_or(mineradio_core::app_info::DEFAULT_VERSION)
            .to_string()
    };
    let fallback_notes = Value::Array(
        FALLBACK_NOTES
            .iter()
            .map(|note| Value::String((*note).to_string()))
            .collect(),
    );
    let update_env = UpdateEnv::from_config(&config, &app_version, fallback_notes);

    let Some(client) = state.http.as_deref() else {
        // 与 JS 的 catch 分支同构：TLS 后端初始化失败时给一个可读的 reason。
        return send_json(
            mineradio_core::update_check::local_update_fallback(
                &Value::String("TLS backend unavailable".to_string()),
                config
                    .get("configured")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                false,
                &app_version,
                &update_env.fallback_notes,
            ),
            StatusCode::OK,
        );
    };

    let io = ReqwestUpdateIo { client };
    let body = fetch_latest_update_info(&io, &update_env).await;
    send_json(body, StatusCode::OK)
}

/// [`UpdateIo`] 的 reqwest 实现：把 [`mineradio_http::HttpClient`] 适配成编排要的原语。
struct ReqwestUpdateIo<'a> {
    client: &'a HttpClient,
}

impl UpdateIo for ReqwestUpdateIo<'_> {
    async fn fetch(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u64,
    ) -> UpdateResponse {
        let mut request = HttpRequest::get().timeout(std::time::Duration::from_millis(timeout_ms));
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        match self.client.request_text(url, &request).await {
            Ok(text) => UpdateResponse {
                status: 200,
                body: text,
                error: None,
            },
            Err(error) => {
                // 非 2xx 也要拿到状态码 —— `HttpError::status_code()` 给得出就照用，
                // 给不出说明是传输层失败（超时 / DNS），走 `error` 那条路。
                match error.status_code() {
                    Some(status) => UpdateResponse {
                        status,
                        body: error.body().unwrap_or_default().to_string(),
                        error: None,
                    },
                    None => UpdateResponse {
                        status: 0,
                        body: String::new(),
                        error: Some(error.message()),
                    },
                }
            }
        }
    }

    fn read_local_file(&self, path: &str) -> Result<String, String> {
        std::fs::read_to_string(path).map_err(|error| {
            // 与 Node 的 `fs.readFileSync` 失败消息对齐。
            if error.kind() == std::io::ErrorKind::NotFound {
                format!("ENOENT: no such file or directory, open '{path}'")
            } else {
                error.to_string()
            }
        })
    }
}

/// `/api/listen/total`：只有网易云有这条数据，其余平台直接说"不支持"。
///
/// 网易云那条要登录态与上游调用，还没搬 → `None`（回 501）。
fn listen_total(query: &Map<String, Value>) -> Option<Response> {
    let raw = query.get("provider").cloned().unwrap_or(Value::Null);
    // `url.searchParams.get('provider') || 'netease'`：缺参数时 `get` 给 null，走缺省值。
    let raw = if mineradio_core::js::js_truthy(&raw) {
        raw
    } else {
        Value::String("netease".to_string())
    };
    let provider = normalize_listen_report_provider(&raw);
    if provider == "netease" {
        return None;
    }
    Some(send_json(
        json!({
            "provider": provider,
            "supported": false,
            "accountDurationSync": "unsupported",
        }),
        StatusCode::OK,
    ))
}

/// `CUEFIELD_FEEDBACK_FILE` 的推导：`process.env.CUEFIELD_FEEDBACK_FILE` 优先，
/// 否则 `<project_root>/data/cuefield-feedback.jsonl`。
///
/// 与 [`beat_cache_dir`] 同一套：`project_root` 取 `public/` 的父目录，测试里可用
/// `AppState::beat_cache_dir` 之外的路子覆盖（这条没有覆盖点，测试直接传临时路径）。
fn cuefield_feedback_file(state: &AppState) -> std::path::PathBuf {
    if let Some(file) = &state.cuefield_feedback_file {
        return file.clone();
    }
    if let Ok(configured) = std::env::var("CUEFIELD_FEEDBACK_FILE") {
        if !configured.is_empty() {
            return std::path::PathBuf::from(configured);
        }
    }
    match crate::configured_data_root() {
        Some(root) => root.join("cuefield-feedback.jsonl"),
        None => {
            let project_root = state
                .public_dir
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default();
            project_root.join("data").join("cuefield-feedback.jsonl")
        }
    }
}

/// `/api/custom-source/resolve`：只做转发。
///
/// 解析器由桌面壳注入（[`crate::set_custom_source_resolver`]）；没注入时回
/// `{active:false,handled:false}`，与浏览器直接访问时的 JS 行为一致。
/// 体是 `{song, quality}`：`song` 不是对象按 `{}` 处理，`quality` 走
/// `String(quality || 'hires')`，错误消息转成 502 的 `{active:true,handled:true,url:"",error}`。
async fn custom_source_resolve(body: Option<&[u8]>) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let song = payload
        .get("song")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let quality = crate::custom_source::quality_value(payload.get("quality"));
    let Some(resolver) = crate::custom_source::custom_source_resolver() else {
        return send_json(crate::custom_source::inactive(), StatusCode::OK);
    };
    let request = crate::custom_source::CustomSourceRequest {
        song: &song,
        quality: &quality,
    };
    match resolver.resolve(request).await {
        // JS 是 `result || {active:false,handled:false}`：假值走兜底。
        Ok(result) if !js_falsy_result(&result) => send_json(result, StatusCode::OK),
        Ok(_) => send_json(crate::custom_source::inactive(), StatusCode::OK),
        Err(message) => send_json(
            crate::custom_source::failure(&message),
            StatusCode::BAD_GATEWAY,
        ),
    }
}

/// JS 的 `result || fallback`：`null` / `false` / `0` / `""` / `undefined` 都算假。
fn js_falsy_result(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => true,
        serde_json::Value::Bool(flag) => !flag,
        serde_json::Value::Number(number) => number.as_f64() == Some(0.0),
        serde_json::Value::String(text) => text.is_empty(),
        _ => false,
    }
}

/// `/api/cuefield/feedback`：切歌过渡的本地反馈。GET 读统计、POST 追加，其余 405。
///
/// 判定全在 [`mineradio_core::cuefield_feedback`] 里（274 条回放钉着），这里只做文件 IO。
/// 反馈只落在本机，不出网、不碰凭据。
///
/// ## 与 JS 的一处已知偏差
///
/// `pair` / `transition` 收到显式 `null` 时 JS 抛 V8 的 `TypeError`（文本随版本变），
/// 这里回稳定的 `CUEFIELD_NULL_ARGUMENT`。行为（拒绝 null）一致，只有消息文本不同。
fn cuefield_feedback(state: &AppState, method: &Method, body: Option<&[u8]>) -> Response {
    let file = cuefield_feedback_file(state);
    match *method {
        Method::GET => match mineradio_core::cuefield_feedback::read_feedback_stats(&file) {
            Ok(stats) => send_json(json!({ "ok": true, "stats": stats }), StatusCode::OK),
            Err(error) => send_json(
                json!({
                    "ok": false,
                    // JS 是 `err.message || 'CUEFIELD_FEEDBACK_READ_FAILED'`。
                    "error": if error.is_empty() { "CUEFIELD_FEEDBACK_READ_FAILED" } else { &error },
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        },
        Method::POST => {
            // JS 的 `readRequestBody` 失败会走 catch；这里解析失败同样回 400。
            let Some(bytes) = body else {
                return send_json(
                    json!({ "ok": false, "error": "CUEFIELD_FEEDBACK_SAVE_FAILED" }),
                    StatusCode::BAD_REQUEST,
                );
            };
            let input: Value = match serde_json::from_slice(bytes) {
                Ok(value) => value,
                Err(_) => {
                    return send_json(
                        json!({ "ok": false, "error": "CUEFIELD_FEEDBACK_SAVE_FAILED" }),
                        StatusCode::BAD_REQUEST,
                    )
                }
            };
            // `now = new Date()` —— 毫秒时间戳由宿主给。
            let now_millis = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_millis() as i64)
                .unwrap_or(0);
            match mineradio_core::cuefield_feedback::append_feedback_to_file(
                &file, &input, now_millis,
            ) {
                Ok(record) => send_json(json!({ "ok": true, "record": record }), StatusCode::OK),
                // JS 是 `err.code || err.message || 'CUEFIELD_FEEDBACK_SAVE_FAILED'`；
                // 我们的 `Err` 就是 message（rating 非法 / null 参数）。
                Err(error) => send_json(
                    json!({ "ok": false, "error": error }),
                    StatusCode::BAD_REQUEST,
                ),
            }
        }
        _ => send_json(
            json!({ "ok": false, "error": "METHOD_NOT_ALLOWED" }),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    }
}

/// `readBeatMapCache(key)` 的宿主实现：读 beat 缓存目录里的 `<label>-<hash>.json`。
///
/// JS 在 `JSON.parse` 失败时抛错（路由 400）；这里把坏文件当 miss。差异只在"缓存文件
/// 损坏"这一种情况：JS 回 `CUEFIELD_TRANSITION_FAILED`（V8 的 SyntaxError 文本），
/// 我们回 `BEATMAP_CACHE_MISS:<key>`。
struct FileBeatMapCache {
    dir: String,
}

impl mineradio_core::cuefield::mineradio_bridge::BeatMapCache for FileBeatMapCache {
    fn read(&self, key: &str) -> Option<Value> {
        let file_name = beat_map_cache_file_name(&Value::String(key.to_string()))?;
        let text = std::fs::read_to_string(std::path::Path::new(&self.dir).join(file_name)).ok()?;
        let raw: Value = serde_json::from_str(&text).ok()?;
        // `return raw && raw.map ? raw : null;`
        raw.get("map").is_some().then_some(raw)
    }
}

/// `/api/cuefield/transition`：`server.js` 的过渡编排入口（只 POST）。
///
/// 参数 clamp 在路由层（与 JS 逐字对齐）：`exitBias` 假值→`late`、
/// `maxEntryTime` 按 `Number(x) || 32` 再夹到 [8,32]、`recentRecipes` 只留最后两条、
/// 两个开关要求严格 `=== true`。缓存经 [`FileBeatMapCache`] 注入，编排本身不碰磁盘。
fn cuefield_transition(state: &AppState, body: Option<&[u8]>) -> Response {
    use mineradio_core::cuefield::mineradio_bridge::plan_cuefield_transition_from_cache;
    use mineradio_core::js::{js_number, js_string, js_truthy};

    let body: Value = body
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .unwrap_or_else(|| json!({}));
    let mut args = Map::new();
    // JS 的 `body.fromKey` 等在 JSON 里可能是显式 null；原样带过去，缺失就不放键。
    for key in [
        "fromKey",
        "toKey",
        "fromLrc",
        "toLrc",
        "minimumListenUntil",
        "boundaryEvidence",
        "tailEvidence",
    ] {
        if let Some(value) = body.get(key) {
            args.insert(key.to_string(), value.clone());
        }
    }
    // `body.exitBias || 'late'`
    let exit_bias = match body.get("exitBias") {
        Some(value) if js_truthy(value) => js_string(value),
        _ => "late".to_string(),
    };
    args.insert("exitBias".to_string(), Value::String(exit_bias));
    // `Math.max(8, Math.min(32, Number(body.maxEntryTime) || 32))`
    let max_entry_time = match body.get("maxEntryTime") {
        Some(value) => {
            let number = js_number(value);
            if number.is_finite() && number != 0.0 {
                number
            } else {
                32.0
            }
        }
        None => 32.0,
    };
    args.insert(
        "maxEntryTime".to_string(),
        json!(max_entry_time.clamp(8.0, 32.0)),
    );
    // `Array.isArray(...) ? body.recentRecipes.slice(-2) : []`
    let recipes = body
        .get("recentRecipes")
        .and_then(Value::as_array)
        .map(|items| items[items.len().saturating_sub(2)..].to_vec())
        .unwrap_or_default();
    args.insert("recentRecipes".to_string(), Value::Array(recipes));
    for key in ["forceRegenerate", "enableLiveEndCrossfadeFallback"] {
        args.insert(
            key.to_string(),
            Value::Bool(body.get(key).and_then(Value::as_bool) == Some(true)),
        );
    }

    let platform = path_platform();
    let cache = FileBeatMapCache {
        dir: beat_cache_dir(state, platform),
    };
    match plan_cuefield_transition_from_cache(&cache, &Value::Object(args)) {
        Ok(plan) => send_json(plan, StatusCode::OK),
        // JS 是 `err.code || err.message || 'CUEFIELD_TRANSITION_FAILED'`。
        // 我们的 `Err` 是 message；`BEATMAP_CACHE_MISS:<key>` 的 code 取前缀。
        Err(error) => {
            let code = if error.starts_with("BEATMAP_CACHE_MISS") {
                "BEATMAP_CACHE_MISS".to_string()
            } else {
                error
            };
            send_json(
                json!({ "ok": false, "error": code }),
                StatusCode::BAD_REQUEST,
            )
        }
    }
}

/// `/api/beatmap/cache`：本地分析结果缓存。GET 取、POST 存，其余方法 405。
///
/// 判定全在 [`mineradio_core::beatmap_cache`] 里（`path.parse` / `path.resolve` /
/// `beatCacheRootInfo` 共 59 条双平台回放），这里只做目录 IO。
///
/// ## 与 JS 的一处已知偏差
///
/// 缓存文件不是合法 JSON 时，JS 把 `JSON.parse` 的 `SyntaxError.message` 原样塞进
/// `reason`（文本随 V8 版本变），这里统一给 `BEAT_CACHE_READ_FAILED`。前端只把它当诊断
/// 字符串用，不影响命中判定。
fn beatmap_cache(
    state: &AppState,
    method: &Method,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let platform = path_platform();
    let dir = beat_cache_dir(state, platform);
    let root = node_path_root(&dir, platform);
    let info = beat_cache_root_info(&dir, platform, std::path::Path::new(&root).exists());
    let dir_text = info
        .get("dir")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    match *method {
        Method::GET => {
            let key = query_str(query, "key").to_string();
            // `safeBeatMapCacheFile` 先判 key：非法就直接当"没命中"，连目录都不碰。
            let Some(file_name) = beat_map_cache_file_name(&Value::String(key.clone())) else {
                return send_json(
                    json!({ "ok": true, "hit": false, "key": key }),
                    StatusCode::OK,
                );
            };
            if let Err(reason) = ensure_beat_cache_dir(&info) {
                return beat_cache_failed(&key, reason, &dir_text, true);
            }
            let file = std::path::Path::new(&dir_text).join(&file_name);
            if !file.exists() {
                return send_json(
                    json!({ "ok": true, "hit": false, "key": key }),
                    StatusCode::OK,
                );
            }
            let entry = std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let Some(entry) = entry else {
                return beat_cache_failed(&key, "BEAT_CACHE_READ_FAILED", &dir_text, true);
            };
            // `raw && raw.map ? raw : null`
            let map = entry.get("map").cloned().unwrap_or(Value::Null);
            if !mineradio_core::js::js_truthy(&map) {
                return send_json(
                    json!({ "ok": true, "hit": false, "key": key }),
                    StatusCode::OK,
                );
            }
            // `entry.key || key`、`entry.meta || {}`、`entry.savedAt || 0`
            let entry_key = entry.get("key").cloned().unwrap_or(Value::Null);
            let out_key = if mineradio_core::js::js_truthy(&entry_key) {
                entry_key
            } else {
                Value::String(key)
            };
            let meta = entry
                .get("meta")
                .cloned()
                .filter(mineradio_core::js::js_truthy)
                .unwrap_or_else(|| json!({}));
            let saved_at = entry
                .get("savedAt")
                .cloned()
                .filter(mineradio_core::js::js_truthy)
                .unwrap_or_else(|| json!(0));
            send_json(
                json!({
                    "ok": true,
                    "hit": true,
                    "key": out_key,
                    "map": map,
                    "meta": meta,
                    "savedAt": saved_at,
                }),
                StatusCode::OK,
            )
        }
        Method::POST => {
            let parsed = body.and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
            let Some(body_value) = parsed else {
                return beat_cache_failed("", "BEAT_CACHE_WRITE_FAILED", &dir_text, false);
            };
            let payload = compact_beat_map_cache_payload(&body_value, now_ms());
            if payload.is_null() {
                return send_json(
                    json!({ "ok": false, "error": "INVALID_BEATMAP_CACHE_PAYLOAD" }),
                    StatusCode::OK,
                );
            }
            let key_value = payload.get("key").cloned().unwrap_or(Value::Null);
            let Some(file_name) = beat_map_cache_file_name(&key_value) else {
                return send_json(
                    json!({ "ok": false, "error": "INVALID_BEATMAP_CACHE_KEY" }),
                    StatusCode::OK,
                );
            };
            if let Err(reason) = ensure_beat_cache_dir(&info) {
                return beat_cache_failed("", reason, &dir_text, false);
            }
            let directory = std::path::Path::new(&dir_text);
            let file = directory.join(&file_name);
            // JS 是 `writeFileSync(tmp)` + `renameSync(tmp, file)`：先写全再原子替换，
            // 半截文件不会出现在命中路径上。
            let tmp = directory.join(format!("{file_name}.tmp"));
            let text = serde_json::to_string(&payload).unwrap_or_default();
            if std::fs::write(&tmp, text).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return beat_cache_failed("", "BEAT_CACHE_WRITE_FAILED", &dir_text, false);
            }
            if std::fs::rename(&tmp, &file).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return beat_cache_failed("", "BEAT_CACHE_WRITE_FAILED", &dir_text, false);
            }
            send_json(
                json!({
                    "ok": true,
                    "key": payload.get("key").cloned().unwrap_or(Value::Null),
                    "savedAt": payload.get("savedAt").cloned().unwrap_or(Value::Null),
                    "dir": dir_text,
                }),
                StatusCode::OK,
            )
        }
        _ => send_json(
            json!({ "ok": false, "error": "METHOD_NOT_ALLOWED" }),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    }
}

/// `/api/beatmap/cache/status`：缓存是否启用 + 落在哪个盘。
///
/// 映射在 [`mineradio_core::beatmap_cache::beat_cache_status_body`]（20 条回放钉着），
/// 这里只补宿主 IO：目录推导与"根目录是否真的存在"。
///
/// 与 JS 一致：**没有方法守卫** —— 任何方法都回 200（路由表里 `guard: None`）。
/// 与上面的 `beatmap_cache` 一样各自算一次 `beat_cache_dir` + `beat_cache_root_info`：
/// 抽公共 helper 只省两行，多一层间接反而不值。
fn beatmap_cache_status(state: &AppState) -> Response {
    let platform = path_platform();
    let dir = beat_cache_dir(state, platform);
    let root = node_path_root(&dir, platform);
    let info = beat_cache_root_info(&dir, platform, std::path::Path::new(&root).exists());
    send_json(beat_cache_status_body(&info), StatusCode::OK)
}

/// 缓存不可用时的应答。GET 多带 `hit`/`key`，POST 不带 —— 与 JS 两个 catch 分支逐字对齐。
fn beat_cache_failed(key: &str, reason: &str, dir: &str, with_hit: bool) -> Response {
    let mut body = Map::new();
    body.insert("ok".to_string(), Value::Bool(false));
    if with_hit {
        body.insert("hit".to_string(), Value::Bool(false));
    }
    body.insert("enabled".to_string(), Value::Bool(false));
    body.insert("mode".to_string(), Value::String("memory-only".to_string()));
    if with_hit {
        body.insert("key".to_string(), Value::String(key.to_string()));
    }
    body.insert("reason".to_string(), Value::String(reason.to_string()));
    body.insert("dir".to_string(), Value::String(dir.to_string()));
    send_json(Value::Object(body), StatusCode::OK)
}

/// `ensureBeatMapCacheDir()`：先判盘符，再判根可用，最后建目录。
///
/// 返回 `Err` 时给的是 JS 侧的 `err.code`（前端拿它区分"在 C 盘"与"盘不在"）。
fn ensure_beat_cache_dir(info: &Value) -> Result<(), &'static str> {
    let allowed = info
        .get("allowed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let available = info
        .get("available")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !allowed {
        return Err("BEAT_CACHE_ON_C_DRIVE_DISABLED");
    }
    if !available {
        return Err("BEAT_CACHE_DRIVE_UNAVAILABLE");
    }
    let dir = info.get("dir").and_then(Value::as_str).unwrap_or("");
    std::fs::create_dir_all(dir).map_err(|_| "BEAT_CACHE_DIR_CREATE_FAILED")?;
    Ok(())
}

/// 缓存目录：测试注入 > `MINERADIO_BEAT_CACHE_DIR` > `<data>/cache/beatmaps` >
/// `<项目根>/userdata/cache/beatmaps`（裸跑/测试的历史布局）。
///
/// 宿主没设 data root 时行为与老版本逐字节一致。注意"C 盘不缓存"的判定不在这里：
/// data root 装在 C: 时默认目录也在 C:，前端仍会按 `BEAT_CACHE_ON_C_DRIVE_DISABLED`
/// 拒绝使用（与 Electron 版装 C: 时一致），用户可另选 D-Z 盘目录。
fn beat_cache_dir(state: &AppState, platform: &str) -> String {
    let cwd = std::env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(dir) = &state.beat_cache_dir {
        return resolve_beat_cache_dir(Some(&dir.to_string_lossy()), "", &cwd, platform);
    }
    if let Ok(configured) = std::env::var("MINERADIO_BEAT_CACHE_DIR") {
        if !configured.trim().is_empty() {
            return resolve_beat_cache_dir(Some(&configured), "", &cwd, platform);
        }
    }
    if let Some(root) = crate::configured_data_root() {
        let dir = root.join("cache").join("beatmaps");
        return resolve_beat_cache_dir(Some(&dir.to_string_lossy()), "", &cwd, platform);
    }
    let project_root = state
        .public_dir
        .parent()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    resolve_beat_cache_dir(None, &project_root, &cwd, platform)
}

/// Node 的 `path` 语义按运行平台选；fixture 里 platform 是显式字段，这里才需要判断。
fn path_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else {
        "posix"
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or(0.0)
}

/// `/api/cover`：带 CORS 头的封面代理（`canvas` 提像素要跨域许可）。
async fn cover_proxy(state: &AppState, query: &Map<String, Value>) -> Response {
    let cover_url = query_str(query, "url");
    if !is_valid_cover_url(cover_url) {
        let mut res = (StatusCode::BAD_REQUEST, INVALID_COVER_URL_BODY).into_response();
        res.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        return res;
    }

    let request = HttpRequest::get()
        .header("User-Agent", DESKTOP_CHROME_UA)
        .header("Referer", "https://music.163.com/");
    let Some(client) = state.http.as_deref() else {
        return (StatusCode::BAD_GATEWAY, "").into_response();
    };
    let upstream = match client.request_stream(cover_url, &request).await {
        Ok(raw) => raw,
        Err(err) => {
            state.log(
                Level::Warn,
                "cover-proxy-failed",
                Fields::new().str("error", err.message()),
            );
            return (StatusCode::INTERNAL_SERVER_ERROR, "").into_response();
        }
    };

    // 先把头和状态取出来，再交出去 body —— `upstream` 拆开用，stream 是 move 的。
    let outgoing = cover_response_headers(
        upstream.header("content-type").unwrap_or(""),
        upstream.header("content-length"),
    );
    let status = status_of(upstream.status);
    let mut res = Response::new(axum::body::Body::from_stream(upstream.stream));
    *res.status_mut() = status;
    let headers = res.headers_mut();
    for (name, value) in outgoing {
        if let (Ok(name), Ok(value)) = (
            axum::http::HeaderName::try_from(name.as_str()),
            HeaderValue::try_from(value.as_str().unwrap_or_default()),
        ) {
            headers.insert(name, value);
        }
    }
    res
}

/// `/api/audio`：支持 Range 的音频代理。
///
/// 汽水的加密音频（URL 带 `#auth=`）走本地解密：按 `(cleanUrl, auth)` 查 96 MB 缓存，
/// 未命中就取密文、`qishui_decrypt::decrypt` 后按 buffer 出（Range 在 buffer 上切）。
/// 解密链路任何一步失败都回 502/504 —— 与 JS 的路由 catch 一致，不退回普通转发。
async fn audio_proxy(state: &AppState, query: &Map<String, Value>, range: &str) -> Response {
    let audio_url = query_str(query, "url");
    if audio_url.is_empty() {
        return (StatusCode::BAD_REQUEST, MISSING_AUDIO_URL_BODY).into_response();
    }
    let Some(client) = state.http.as_deref() else {
        return empty_with_no_store(StatusCode::BAD_GATEWAY);
    };

    if let Some((clean_url, auth)) = split_qishui_auth_url(audio_url) {
        if !auth.is_empty() {
            match decrypted_audio_payload(state, client, &clean_url, &auth).await {
                Ok(payload) => return send_audio_buffer(payload, range),
                Err(status) => return empty_with_no_store(status),
            }
        }
    }

    let mut request =
        HttpRequest::get().timeout(std::time::Duration::from_millis(AUDIO_UPSTREAM_TIMEOUT_MS));
    if let Some(headers) = audio_proxy_headers(audio_url, range, DESKTOP_CHROME_UA).as_object() {
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str().unwrap_or_default());
        }
    }

    let upstream = match client.request_stream(audio_url, &request).await {
        Ok(raw) => raw,
        Err(err) => {
            state.log(
                Level::Warn,
                "audio-proxy-failed",
                Fields::new().str("error", err.message()),
            );
            // JS：`AbortError` → 504，其余 → 502；两者都带 `Cache-Control: no-store`。
            let status = match err {
                mineradio_http::HttpError::Timeout => StatusCode::GATEWAY_TIMEOUT,
                _ => StatusCode::BAD_GATEWAY,
            };
            return empty_with_no_store(status);
        }
    };

    let outgoing = audio_upstream_headers(
        audio_url,
        upstream.header("content-type"),
        upstream.header("content-length"),
        upstream.header("content-range"),
    );
    let status = status_of(upstream.status);
    let mut res = Response::new(axum::body::Body::from_stream(upstream.stream));
    *res.status_mut() = status;
    let headers = res.headers_mut();
    for (name, value) in outgoing {
        if let (Ok(name), Ok(value)) = (
            axum::http::HeaderName::try_from(name.as_str()),
            HeaderValue::try_from(value.as_str().unwrap_or_default()),
        ) {
            headers.insert(name, value);
        }
    }
    res
}

/// 汽水解密音频：先查缓存，未命中取密文 + 解密 + 写回缓存。失败映射成 502/504。
async fn decrypted_audio_payload(
    state: &AppState,
    client: &mineradio_http::HttpClient,
    clean_url: &str,
    auth: &str,
) -> Result<CachedDecryptedAudio, StatusCode> {
    let key = qishui_audio_cache_key(clean_url, auth);
    if let Some(hit) = state
        .qishui_audio_cache
        .lock()
        .ok()
        .and_then(|mut cache| cache.get(&key, now_ms() as u64))
    {
        return Ok(hit);
    }

    let mut request =
        HttpRequest::get().timeout(std::time::Duration::from_millis(AUDIO_UPSTREAM_TIMEOUT_MS));
    if let Some(headers) = audio_proxy_headers(clean_url, "", DESKTOP_CHROME_UA).as_object() {
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str().unwrap_or_default());
        }
    }
    let upstream = client
        .request_bytes(clean_url, &request)
        .await
        .map_err(|err| {
            state.log(
                Level::Warn,
                "qishui-decrypt-fetch-failed",
                Fields::new().str("error", err.message()),
            );
            match err {
                mineradio_http::HttpError::Timeout => StatusCode::GATEWAY_TIMEOUT,
                _ => StatusCode::BAD_GATEWAY,
            }
        })?;
    // JS：`if (!up.ok) throw` —— 非 2xx 直接落路由 catch → 502。
    if !(200..300).contains(&upstream.status) {
        state.log(
            Level::Warn,
            "qishui-decrypt-fetch-failed",
            Fields::new().num("status", upstream.status as i64),
        );
        return Err(StatusCode::BAD_GATEWAY);
    }

    let decrypted = mineradio_core::qishui_decrypt::decrypt(
        &upstream.body,
        auth,
        mineradio_core::qishui_decrypt::TrackMedia::default(),
    )
    .map_err(|err| {
        state.log(
            Level::Warn,
            "qishui-decrypt-failed",
            Fields::new().str("error", err.message()),
        );
        StatusCode::BAD_GATEWAY
    })?;
    let payload = CachedDecryptedAudio {
        buffer: std::sync::Arc::new(decrypted.buffer),
        content_type: decrypted_audio_content_type(decrypted.extension).to_string(),
    };
    if let Ok(mut cache) = state.qishui_audio_cache.lock() {
        cache.insert(key, payload.clone(), now_ms() as u64);
    }
    Ok(payload)
}

/// `sendAudioBuffer`：按 [`audio_range_plan`] 切 buffer 并铺响应头（416 只有 Content-Range）。
fn send_audio_buffer(payload: CachedDecryptedAudio, range: &str) -> Response {
    let total = payload.buffer.len();
    let plan = audio_range_plan(total, range, &payload.content_type);
    let status = StatusCode::from_u16(plan["status"].as_u64().unwrap_or(200) as u16)
        .unwrap_or(StatusCode::OK);
    let body = match (
        status.as_u16(),
        plan["start"].as_u64(),
        plan["end"].as_u64(),
    ) {
        (206, Some(start), Some(end)) if (end as usize) < total => {
            payload.buffer[start as usize..=end as usize].to_vec()
        }
        (200, _, _) => payload.buffer.as_ref().clone(),
        _ => Vec::new(),
    };
    let mut res = (status, body).into_response();
    if let Some(headers) = plan["headers"].as_object() {
        for (name, value) in headers {
            if let (Ok(name), Ok(value)) = (
                axum::http::HeaderName::try_from(name.as_str()),
                HeaderValue::try_from(value.as_str().unwrap_or_default()),
            ) {
                res.headers_mut().insert(name, value);
            }
        }
    }
    res
}

/// 上游状态码 → axum 的 [`StatusCode`]。非法值一律按 502（上游坏了）。
fn status_of(status: u16) -> StatusCode {
    StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY)
}

/// 空体 + `Cache-Control: no-store`：音频代理失败时的固定形状。
fn empty_with_no_store(status: StatusCode) -> Response {
    let mut res = (status, "").into_response();
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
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
async fn require_netease_login(state: &AppState) -> Result<(String, Value), Box<Response>> {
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
struct ReqwestLikeIo<'a> {
    client: &'a HttpClient,
    uid: Value,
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

/// [`ListenReportIo`] 的 reqwest 实现：登录态复用 `/api/login/status` 那条链路，
/// scrobble 走 `request.js` 的同一个 `BuiltRequest`，汽水走 PC 写接口。
struct ReqwestListenReportIo<'a> {
    state: &'a AppState,
    client: Option<&'a HttpClient>,
}

impl mineradio_core::listen_report::ListenReportIo for ReqwestListenReportIo<'_> {
    fn seeds(&self) -> RequestSeeds {
        netease_seeds()
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn netease_login(&self, cookie: &str) -> Result<Value, String> {
        login_info_for(self.state, cookie).await
    }

    async fn netease(
        &self,
        built: &BuiltRequest,
    ) -> Result<mineradio_core::netease_playlist_edit::EditResponse, String> {
        use mineradio_core::netease_playlist_edit::EditResponse;

        let Some(client) = self.client else {
            return Err("TLS backend unavailable".to_string());
        };
        let mut request =
            HttpRequest::get().timeout(std::time::Duration::from_millis(SEARCH_TIMEOUT_MS));
        for (name, value) in &built.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if built.crypto != "api" {
            request = request.method("POST").body(built.body.clone());
        }
        match client.request_json(&built.url, &request).await {
            Ok(body) => Ok(EditResponse { status: 200, body }),
            Err(error) => match error.status_code() {
                Some(status) => {
                    let text = error.body().unwrap_or_default().to_string();
                    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
                    Ok(EditResponse {
                        status: i64::from(status),
                        body,
                    })
                }
                None => Err(error.message()),
            },
        }
    }

    async fn qishui(&self, request: &QishuiReportRequest) -> Result<Value, QishuiRequestError> {
        use mineradio_http::HttpError;

        let Some(client) = self.client else {
            return Err(QishuiRequestError {
                message: "TLS backend unavailable".to_string(),
                code: None,
                status_code: None,
            });
        };
        let mut http = HttpRequest::get()
            .timeout(std::time::Duration::from_millis(request.timeout_ms))
            .method("POST")
            .body(request.body.clone());
        for (name, value) in &request.headers {
            http = http.header(name.as_str(), value.as_str());
        }
        match client.request_json(&request.url, &http).await {
            Ok(body) => Ok(body),
            Err(error) => Err(match error {
                HttpError::Timeout => QishuiRequestError {
                    message: "汽水接口请求超时，请稍后重试。".to_string(),
                    code: Some("QISHUI_REQUEST_TIMEOUT".to_string()),
                    status_code: None,
                },
                HttpError::Status { status, .. } => QishuiRequestError {
                    message: format!("HTTP {status}"),
                    code: None,
                    status_code: Some(f64::from(status)),
                },
                other => QishuiRequestError {
                    message: other.message(),
                    code: None,
                    status_code: None,
                },
            }),
        }
    }
}

/// `/api/listen/report`：把一次「听满一首」交给提交层。
///
/// 编排全在 [`mineradio_core::listen_report::handle_platform_listen_report`]（回放测试
/// 钉着），这里只读两个 cookie 文件、接真实网络与进程内账本。
///
/// 路由语义照抄 `server.js`：成功 200；失败回 502（`statusCode === 401` 才回 401），
/// 体是 `{accepted, platformSubmitted, error, message}`。
async fn listen_report(state: &AppState, body: Option<&[u8]>) -> Response {
    let payload = mineradio_core::request_body::parse_request_body(body);
    let netease_cookie = read_cookie(state);
    let qishui_cookie = std::fs::read_to_string(qishui_cookie_path(state))
        .map(|text| text.trim().to_string())
        .unwrap_or_default();
    let io = ReqwestListenReportIo {
        state,
        client: state.http.as_deref(),
    };
    match handle_platform_listen_report(
        &io,
        &state.listen_journal,
        &netease_cookie,
        &qishui_cookie,
        &payload,
        now_millis(),
    )
    .await
    {
        Ok(value) => send_json(value, StatusCode::OK),
        Err(RouteError {
            message,
            code,
            status_code,
        }) => {
            state.log(
                Level::Warn,
                "listen-report-failed",
                Fields::new()
                    .str("code", code.as_deref().unwrap_or(""))
                    .str("message", &message),
            );
            let status = if status_code == Some(401.0) {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::BAD_GATEWAY
            };
            let error_field = code.unwrap_or_else(|| message.clone());
            send_json(
                json!({
                    "accepted": false,
                    "platformSubmitted": false,
                    "error": error_field,
                    "message": message,
                }),
                status,
            )
        }
    }
}

/// `/api/song/like`：`like_song({ id, like, cookie })`。
///
/// JS 允许 GET（`body` 退化成空对象，参数全从 query 取），只管 `POST` 时读体。
async fn netease_song_like(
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
async fn netease_song_like_check(state: &AppState, query: &Map<String, Value>) -> Response {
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
struct ReqwestUserPlaylistsIo<'a> {
    client: &'a HttpClient,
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
async fn netease_user_playlists(state: &AppState, query: &Map<String, Value>) -> Response {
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
struct ReqwestPlaylistEditIo<'a> {
    client: &'a HttpClient,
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
async fn netease_playlist_create(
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
async fn netease_playlist_add_song(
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
async fn netease_podcast_search(state: &AppState, query: &Map<String, Value>) -> Response {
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
async fn netease_podcast_my(state: &AppState) -> Response {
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
async fn netease_podcast_my_items(state: &AppState, query: &Map<String, Value>) -> Response {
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
async fn netease_album_subscribe(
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
async fn netease_album_subscribe_check(state: &AppState, query: &Map<String, Value>) -> Response {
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
async fn netease_playlist_subscribe(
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
async fn netease_song_comment_like(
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
async fn netease_song_comments(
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

/// query 里的数字：`Math.max(0, Number(get(key) || 0) || 0)`。
///
/// `Number(null)` 是 0、`Number('')` 也是 0、`Number('abc')` 是 NaN —— JS 用内层 `|| 0`
/// 把 NaN 吃掉，这里用 `f64::max`（它会把 NaN 换成另一个操作数）表达同一件事。
fn query_number(query: &Map<String, Value>, key: &str) -> f64 {
    let value = query.get(key).unwrap_or(&Value::Null);
    mineradio_core::js::js_number(value).max(0.0)
}

/// `/api/podcast/dj-beatmap`：给一段播客音频算服务器端 beatmap。
///
/// 参数全从 query 来（`url` / `duration` / `intro`），**不需要登录**。`intro > 0` 走
/// 「只解前 90~240 秒」的 partial 路径，否则走三档分流的整段路径。
async fn podcast_dj_beatmap(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::dj_decoder::SymphoniaDecoders;
    use mineradio_core::dj_pipeline::{analyze_intro, analyze_stream, DjOptions, DEFAULT_UA};

    let audio_url = query.get("url").and_then(Value::as_str).unwrap_or("");
    let lower = audio_url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return send_json(
            json!({ "error": "Invalid audio url" }),
            StatusCode::BAD_REQUEST,
        );
    }

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "ok": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };

    let duration = query_number(query, "duration");
    let intro = query_number(query, "intro");
    let opts = DjOptions {
        duration_sec: Some(duration),
        intro_sec: Some(intro),
        // JS 传的是 `server.js` 的 `UA`（与 `DEFAULT_UA` 逐字相同）。
        user_agent: Some(DEFAULT_UA.to_string()),
        prefer_quality_full_stream: false,
    };

    let analyzed_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0);

    let io = ReqwestAudioIo { client };
    let decoders = SymphoniaDecoders;
    let result = if intro > 0.0 {
        analyze_intro(&io, &decoders, audio_url, &opts, analyzed_at).await
    } else {
        // JS 是 `console.warn`：「整段高质量」失败回落抽样的那一条。
        let mut warn = |message: &str| eprintln!("{message}");
        analyze_stream(&io, &decoders, audio_url, &opts, analyzed_at, &mut warn).await
    };

    match result {
        Ok(map) => send_json(json!({ "ok": true, "map": map.to_json() }), StatusCode::OK),
        Err(error) => send_json(
            json!({ "ok": false, "error": error }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// 建一个带默认超时的 HTTP 客户端。服务启动时建一次，所有 handler 共用
/// （`HttpClient` 内部按 (超时, TLS 配置) 缓存 `reqwest::Client`，复用才有意义）。
///
/// TLS 栈由 `MINERADIO_TLS_BACKEND` 等环境变量决定（见 `mineradio_http::tls`）。
/// 配置非法时**打一行红字再回退系统栈**：这里返回 `Option`，没有把错误抛给启动流程的
/// 通道，而让整个服务起不来比"用默认栈继续"更糟。要拿到硬错误请用探针
/// （`examples/tls_probe`，它走 `TlsConfig::from_env` 并直接退出）。
pub(crate) fn new_http_client() -> Option<HttpClient> {
    match HttpClient::from_env() {
        Ok(client) => Some(client),
        Err(err) => {
            eprintln!("[http] TLS 配置非法，回退系统栈：{}", err.message());
            HttpClient::new().ok()
        }
    }
}

// ---------------------------------------------------------------------------
// 登录态（`/api/login/status`）
// ---------------------------------------------------------------------------

/// `login_status` / `user_account` 各自的超时（JS：`promiseWithTimeout(…, 2400)`）。
const LOGIN_PROBE_TIMEOUT_MS: u64 = 2_400;
/// VIP 补全的超时（JS：`promiseWithTimeout(…, 1800)`）。
const LOGIN_VIP_TIMEOUT_MS: u64 = 1_800;

/// `neteaseLoginInfoCache`：进程级、按 cookie 的 30 秒结果缓存。
///
/// JS 里是模块级 `let`，进程重启才清空 —— 用 `OnceLock` 对齐，而不是挂进 [`AppState`]
/// （后者每个测试实例各一份，语义就不一样了）。
fn login_cache() -> &'static LoginInfoCache {
    static CACHE: std::sync::OnceLock<LoginInfoCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(LoginInfoCache::new)
}

fn now_millis() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or(0.0)
}

/// `/api/login/status`：`getLoginInfo()`。
///
/// 没有 cookie 就**不问上游**，直接给未登录体（`getLoginInfo` 第一句就是早退）。
/// 有 cookie 时先查 30 秒缓存，再走 [`fetch_login_info`] 的编排；凭据失效
/// （`isNeteaseAuthInvalidPayload`）要落一次 `saveCookie('')` 的副作用，并且
/// **不写缓存**（JS 里 `saveCookie` 顺手清了缓存，而缓存写入还要求
/// `userCookie === cookieKey`，此时已经不等了）。
async fn netease_login_status(state: &AppState) -> Response {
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
async fn login_info_for(state: &AppState, cookie: &str) -> Result<Value, String> {
    if cookie.is_empty() {
        return Ok(logged_out_info_without_cookie());
    }
    let cache = login_cache();
    let now = now_millis();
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
struct ReqwestLoginIo<'a> {
    client: &'a HttpClient,
    cookie: String,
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
async fn netease_login_cookie(state: &AppState, body: Option<&[u8]>) -> Response {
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
    match submit_cookie(&io, login_cache(), &body, now_millis()).await {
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
async fn netease_qr_key(state: &AppState) -> Response {
    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let io = ReqwestQrLoginIo { client };
    match create_qr_key(&io, now_millis()).await {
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
fn netease_qr_create(query: &Map<String, Value>) -> Response {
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
async fn netease_qr_check(state: &AppState, query: &Map<String, Value>) -> Response {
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
    match check_qr_login(&io, login_cache(), &key, &current_cookie, now_millis()).await {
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
const LOGOUT_TIMEOUT_MS: u64 = 10_000;

/// [`LogoutIo`] 的 reqwest 实现。
///
/// 🔴 与 [`ReqwestLoginIo`] 的关键差别：`crypto` 是**空串**。
/// `module/logout.js` 是 `createOption(query)` —— 没传 `'weapi'` 实参，于是
/// `request.js` 按 `APP_CONF.encrypt = true` 落成 **eapi**（`/eapi/logout`）。
/// 照抄成 `weapi` 会打到 `/weapi/logout`，上游直接 404。
///
/// 应答体没人看（路由只 `await`），所以连 `Set-Cookie` 都不用取。
struct ReqwestLogoutIo<'a> {
    client: &'a HttpClient,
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
async fn netease_logout(state: &AppState) -> Response {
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

/// `readRequestBody` 的解析部分：先按 JSON 解，失败再按 `x-www-form-urlencoded` 解。
/// 两条兜底都是 JS 的原样行为（`JSON.parse` 抛了就 `new URLSearchParams(raw)`），
/// 少了它，前端用表单形式提交的 cookie 会直接 400。
fn parse_json_or_form(bytes: &[u8]) -> Value {
    let text = String::from_utf8_lossy(bytes).into_owned();
    if text.is_empty() {
        return json!({});
    }
    if let Ok(value) = serde_json::from_str::<Value>(&text) {
        return value;
    }
    let mut out = Map::new();
    for (key, value) in form_urlencoded::parse(text.as_bytes()) {
        out.insert(key.into_owned(), Value::String(value.into_owned()));
    }
    Value::Object(out)
}

/// 扫码两条上游的超时（`HttpClient` 的默认档：JS 这边没包 `promiseWithTimeout`）。
const QR_TIMEOUT_MS: u64 = 10_000;

/// [`QrLoginIo`] 的 reqwest 实现。
///
/// 🔴 与 [`ReqwestLoginIo`] 的关键差别：这里**必须**用 `request_bytes`，因为 803 的凭据
/// 就在 `Set-Cookie` 里；`request_text` 只回正文，拿不到等于白扫。
///
/// 两次调用都不带 `userCookie`：`login_qr_key({timestamp})` 和
/// `login_qr_check({key, noCookie: true, timestamp})` 都没把 `cookie` 传进 `createOption`，
/// 请求里那套 cookie 是模块的设备参数（`os` / `appver` / `WNMCID`…）。
/// 顺带一提，`noCookie` 这个参数在包里**没有任何读取点**，写不写都一样。
struct ReqwestQrLoginIo<'a> {
    client: &'a HttpClient,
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
fn cookie_string(cookie: &Value) -> String {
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

// ---------------------------------------------------------------- Spotify Web API 路由

/// 组装核心层需要的上下文：状态（含能力位）、资料、令牌 scope 与时钟。
///
/// JS 的 `getSpotifyProfile()` 返回完整资料对象；这里从状态里拼一个等价子集，
/// 映射用到的是 `display_name`（歌单创建人）。
fn spotify_web_context(state: &AppState) -> mineradio_core::spotify_extra::SpotifyContext {
    let status = spotify_status_value(state);
    // JS 的 requireSpotifyScopes 读的是**已存令牌里的 scope**，不是 status.scopes
    // （status 在没登录时用 DEFAULT_SPOTIFY_SCOPES 兜底，直接拿来判权限会误放行）。
    let root = spotify_root(state);
    let env = crate::spotify_store::env_snapshot();
    let token = crate::spotify_store::read_stored_token(&env, &root);
    let scopes: Vec<String> = mineradio_core::spotify_mapping::normalize_scopes(
        token.get("scope").unwrap_or(&Value::Null),
    );
    let avatar = status["avatar"].as_str().unwrap_or("");
    let images = if avatar.is_empty() {
        json!([])
    } else {
        json!([{ "url": avatar }])
    };
    let profile = json!({
        "id": status["userId"].clone(),
        "display_name": status["nickname"].clone(),
        "country": status["country"].clone(),
        "product": status["product"].clone(),
        "images": images,
    });
    mineradio_core::spotify_extra::SpotifyContext {
        status,
        profile,
        scopes,
        now_ms: crate::spotify_store::now_ms(),
    }
}

fn spotify_web_io(state: &AppState) -> crate::spotify_web::SpotifyWebApi {
    crate::spotify_web::SpotifyWebApi::new(state.http.clone(), spotify_root(state))
}

/// 本次请求可用的 pathfinder 通道；`None` 表示直接走 Web API。
///
/// 对应 JS 的 `spotifyPartnerUsable()`：没授权、被 `MINERADIO_SPOTIFY_CHANNEL=web-api`
/// 关掉、或 pathfinder 刚被上游退役（5 分钟窗口内）都返回 `None`。
fn spotify_partner(
    state: &AppState,
    ctx: &mineradio_core::spotify_extra::SpotifyContext,
) -> Option<crate::spotify_partner_mod::PartnerHandle> {
    let has_token = mineradio_core::js::js_truthy(&ctx.status["tokenConfigured"]);
    crate::spotify_partner_mod::partner_handle(state.http.clone(), spotify_root(state), has_token)
}

/// `String(url.searchParams.get('ids') || url.searchParams.get('id') || '').split(',')`。
fn spotify_id_list(query: &Map<String, Value>, key: &str) -> Value {
    let raw = {
        let primary = query_str(query, key);
        if primary.is_empty() {
            query_str(query, "id")
        } else {
            primary
        }
    };
    Value::Array(
        raw.split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(|item| json!(item))
            .collect(),
    )
}

/// JS 的 `String(value) !== 'false'`：`undefined`/`null` 落回默认 true。
fn spotify_like_flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::String(text)) => text != "false",
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.to_string() != "false",
        Some(Value::Null) | None => true,
        Some(other) => match other.as_str() {
            Some(value_str) => value_str != "false",
            None => mineradio_core::js::js_truthy(other),
        },
    }
}

fn spotify_payload(body: Option<&[u8]>) -> Value {
    mineradio_core::request_body::parse_request_body(body)
}

fn spotify_body_text(payload: &Value, key: &str) -> String {
    match payload.get(key) {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// `/api/spotify/search`：路由层 clamp `limit ∈ [4,20]` 缺省 10。
async fn spotify_search(state: &AppState, query: &Map<String, Value>) -> Response {
    let keywords = query_str(query, "keywords").to_string();
    let limit = clamped_query_int(query, "limit", 4, 20, 10);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    let body = mineradio_core::spotify_extra::handle_search_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        &keywords,
        limit as f64,
        offset as f64,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/recommendations`：路由层 clamp `limit ∈ [4,10]` 缺省 10。
async fn spotify_recommendations(state: &AppState, query: &Map<String, Value>) -> Response {
    let limit = clamped_query_int(query, "limit", 4, 10, 10);
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    let body = mineradio_core::spotify_extra::handle_recommendations_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        limit as f64,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/user/playlists`：`handleSpotifyUserPlaylists({ limit, offset })`。
async fn spotify_user_playlists(state: &AppState, query: &Map<String, Value>) -> Response {
    let limit = clamped_query_int(query, "limit", 1, 500, 300);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    let body = mineradio_core::spotify_extra::handle_user_playlists_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        limit as f64,
        offset as f64,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/playlist/tracks`：`id || playlistId`，`limit ∈ [1,100]` 缺省 48。
async fn spotify_playlist_tracks(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = {
        let primary = query_str(query, "id");
        if primary.is_empty() {
            query_str(query, "playlistId")
        } else {
            primary
        }
    }
    .to_string();
    let limit = clamped_query_int(query, "limit", 1, 100, 48);
    let offset = clamped_query_int(query, "offset", 0, i64::MAX, 0);
    let market = query_str(query, "market").to_string();
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    let body = mineradio_core::spotify_extra::handle_playlist_tracks_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        &id,
        limit as f64,
        offset as f64,
        &market,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/album/detail`：`id || albumId`，`limit ∈ [1,100]` 缺省 80。
async fn spotify_album_detail(state: &AppState, query: &Map<String, Value>) -> Response {
    let id = {
        let primary = query_str(query, "id");
        if primary.is_empty() {
            query_str(query, "albumId")
        } else {
            primary
        }
    }
    .to_string();
    let limit = clamped_query_int(query, "limit", 1, 100, 80);
    let market = query_str(query, "market").to_string();
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    let body = mineradio_core::spotify_extra::handle_album_detail_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        &id,
        limit as f64,
        &market,
    )
    .await;
    send_json(body, StatusCode::OK)
}

/// `/api/spotify/song/like/check` 与 `/api/spotify/album/like/check` 的共用实现。
async fn spotify_like_check(state: &AppState, query: &Map<String, Value>, kind: &str) -> Response {
    let ids = spotify_id_list(query, "ids");
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    match mineradio_core::spotify_extra::handle_library_check_with_partner(
        &io,
        partner.as_ref(),
        kind,
        &ids,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => {
            let status = error
                .status_code
                .map(|code| StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "liked": {},
                    "error": error.code.clone().unwrap_or_else(|| error.message.clone()),
                    "message": error.message,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/song/like`：`body.song` 或 `{ id, spotifyId, spotifyUri }` 三元组。
async fn spotify_song_like(
    state: &AppState,
    method: &Method,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = if *method == Method::POST {
        spotify_payload(body)
    } else {
        json!({})
    };
    let body_id = spotify_body_text(&payload, "id");
    let body_spotify_id = spotify_body_text(&payload, "spotifyId");
    let body_uri = {
        let uri = spotify_body_text(&payload, "spotifyUri");
        if uri.is_empty() {
            spotify_body_text(&payload, "uri")
        } else {
            uri
        }
    };
    let song = match payload.get("song") {
        Some(value) if value.is_object() => value.clone(),
        _ => json!({
            "id": if body_id.is_empty() { query_str(query, "id") } else { body_id.as_str() },
            "spotifyId": if body_spotify_id.is_empty() { query_str(query, "spotifyId") } else { body_spotify_id.as_str() },
            "spotifyUri": if body_uri.is_empty() { query_str(query, "uri") } else { body_uri.as_str() },
        }),
    };

    let liked = {
        let raw = match payload.get("like") {
            Some(Value::Null) | None => Some(json!(query_str(query, "like"))),
            other => other.cloned(),
        };
        spotify_like_flag(raw.as_ref())
    };
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    match mineradio_core::spotify_extra::handle_library_set_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        "track",
        &song,
        liked,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => {
            let message = if error.code == "SPOTIFY_WRITE_SCOPE_REQUIRED" {
                "请在账号面板重新连接 Spotify，授予资料库写入权限。".to_string()
            } else {
                error.message.clone()
            };
            let status = StatusCode::from_u16(error.status_code)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "success": false,
                    "error": error.code,
                    "message": message,
                    "missingScopes": error.missing_scopes,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/album/like`：`body.album` 或 `{ id, albumId, spotifyUri }` 三元组。
async fn spotify_album_like(
    state: &AppState,
    method: &Method,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let payload = if *method == Method::POST {
        spotify_payload(body)
    } else {
        json!({})
    };
    let body_album_id = spotify_body_text(&payload, "albumId");
    let body_id = if body_album_id.is_empty() {
        spotify_body_text(&payload, "id")
    } else {
        body_album_id.clone()
    };
    let body_uri = {
        let uri = spotify_body_text(&payload, "spotifyUri");
        if uri.is_empty() {
            spotify_body_text(&payload, "uri")
        } else {
            uri
        }
    };
    let album = match payload.get("album") {
        Some(value) if value.is_object() => value.clone(),
        _ => json!({
            "id": if body_id.is_empty() { query_str(query, "id") } else { body_id.as_str() },
            "albumId": body_album_id,
            "spotifyUri": body_uri,
        }),
    };

    let liked = {
        let raw = match payload.get("like") {
            Some(Value::Null) | None => Some(json!(query_str(query, "like"))),
            other => other.cloned(),
        };
        spotify_like_flag(raw.as_ref())
    };
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    match mineradio_core::spotify_extra::handle_library_set_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        "album",
        &album,
        liked,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => {
            let message = error.message.clone();
            let status = StatusCode::from_u16(error.status_code)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "success": false,
                    "error": error.code,
                    "message": message,
                    "missingScopes": error.missing_scopes,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/playlist/add-song`：POST，`body.pid || body.playlistId`。
async fn spotify_playlist_add_song(state: &AppState, body: Option<&[u8]>) -> Response {
    let payload = spotify_payload(body);
    let pid = {
        let primary = spotify_body_text(&payload, "pid");
        if primary.is_empty() {
            spotify_body_text(&payload, "playlistId")
        } else {
            primary
        }
    };
    let song = match payload.get("song") {
        Some(value) if value.is_object() => value.clone(),
        _ => payload.clone(),
    };
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    match mineradio_core::spotify_extra::handle_playlist_add_song_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        &pid,
        &song,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => {
            let message = if error.code == "SPOTIFY_WRITE_SCOPE_REQUIRED" {
                "请重新连接 Spotify，授予歌单写入权限。".to_string()
            } else {
                error.message.clone()
            };
            let status = StatusCode::from_u16(error.status_code)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "success": false,
                    "error": error.code,
                    "message": message,
                    "missingScopes": error.missing_scopes,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/playlist/create`：POST，`body.name / body.public / body.description`。
async fn spotify_playlist_create(state: &AppState, body: Option<&[u8]>) -> Response {
    let payload = spotify_payload(body);
    let name = spotify_body_text(&payload, "name");
    let is_public = payload
        .get("public")
        .map(Value::is_boolean)
        .unwrap_or(false)
        && payload["public"].as_bool().unwrap_or(false);
    let description = spotify_body_text(&payload, "description");
    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    match mineradio_core::spotify_extra::handle_playlist_create_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        &name,
        is_public,
        &description,
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => {
            let status = StatusCode::from_u16(error.status_code)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "success": false,
                    "error": error.code,
                    "message": error.message,
                    "missingScopes": error.missing_scopes,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/playlist/collect`：POST，把歌单加入/移出资料库。
async fn spotify_playlist_collect(state: &AppState, body: Option<&[u8]>) -> Response {
    let payload = spotify_payload(body);
    let collected = spotify_like_flag(payload.get("collected"));
    let playlist_id = {
        let primary = spotify_body_text(&payload, "id");
        if primary.is_empty() {
            spotify_body_text(&payload, "playlistId")
        } else {
            primary
        }
    };
    let playlist_uri = {
        let uri = spotify_body_text(&payload, "spotifyUri");
        if uri.is_empty() {
            spotify_body_text(&payload, "uri")
        } else {
            uri
        }
    };
    let playlist = json!({ "id": playlist_id, "spotifyUri": playlist_uri });

    let ctx = spotify_web_context(state);
    let io = spotify_web_io(state);
    let partner = spotify_partner(state, &ctx);
    match mineradio_core::spotify_extra::handle_library_set_with_partner(
        &io,
        partner.as_ref(),
        &ctx,
        "playlist",
        &playlist,
        collected,
    )
    .await
    {
        Ok(result) => {
            let mut merged = match result.clone() {
                Value::Object(map) => map,
                _ => Map::new(),
            };
            merged.insert("collected".to_string(), json!(collected));
            merged.insert("success".to_string(), json!(true));
            send_json(Value::Object(merged), StatusCode::OK)
        }
        Err(error) => {
            let status = StatusCode::from_u16(error.status_code)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            send_json(
                json!({
                    "provider": "spotify",
                    "success": false,
                    "error": error.code,
                    "message": error.message,
                    "missingScopes": error.missing_scopes,
                }),
                status,
            )
        }
    }
}

/// `/api/spotify/song/url`：Spotify 不提供播放直链（固定 metadata-only）。
fn spotify_song_url_route(query: &Map<String, Value>) -> Response {
    let track = json!({
        "id": query_str(query, "id"),
        "providerSongId": query_str(query, "providerSongId"),
        "spotifyId": query_str(query, "spotifyId"),
        "uri": query_str(query, "uri"),
    });
    send_json(
        mineradio_core::spotify_extra::handle_song_url(&track),
        StatusCode::OK,
    )
}

/// `/api/spotify/lyric`：先走 pathfinder 的 `Lyrics` 查询，失败回退固定空歌词。
async fn spotify_lyric_route(state: &AppState, query: &Map<String, Value>) -> Response {
    let ctx = spotify_web_context(state);
    let partner = spotify_partner(state, &ctx);
    match mineradio_core::spotify_extra::handle_lyric_with_partner(
        query_str(query, "id"),
        partner.as_ref(),
    )
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({
                "provider": "spotify",
                "error": error.message,
                "lyric": "",
                "tlyric": "",
                "yrc": "",
                "ytlrc": "",
            }),
            StatusCode::from_u16(error.status_code.unwrap_or(500))
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        ),
    }
}

// ── Spotify 官方客户机（第七刀）：CDP 通道十条路由 ──────────────────────────────
//
// 这十条在 JS 里分两类实现：`cdp-status`/`state`/`command`/`play-track` 走
// `server/spotify-cdp.js`（CDP 会话 + 表达式层，已整块搬进
// `mineradio_core::spotify_cdp_session` / `spotify_cdp_bridge`）；其余六条走
// `desktop/spotify-client-probe.js` —— 那里是 `spawn powershell` 调 Win32
// SMTC/UIA 与 Electron 窗口操作，Rust 侧没有对应能力（服务 crate 刻意不依赖 tauri）。
//
// 降级口径与 JS 的 catch 分支逐字同形：`{ok:false,error}` + HTTP 200。窗口/系统类
// 操作报 `CDP_UNAVAILABLE`，不 501（会被读成"这个版本还没搬"）、不 500、更不伪造
// "已经控住客户端"。能拿到真状态的两条（cdp-status / state）如实回状态机的输出。

/// 系统媒体/窗口类客户机路由的降级体。
///
/// 对应 JS 十段里六段（`probe` / `launch` / `player` / `uia` / `media-key` /
/// `minimize`）的失败分支形状：HTTP 200 + `{ok:false,error}`。前端据此把按钮标成
/// 不可用，而不是把整条链路读成"未实现"。
fn spotify_client_degraded() -> Response {
    send_json(
        json!({ "ok": false, "error": "CDP_UNAVAILABLE" }),
        StatusCode::OK,
    )
}

/// 一次 CDP 状态机操作在独立线程 runtime 里执行时的 boxed future 别名。
///
/// `SpotifyCdp` 内部是 `Cell`/`RefCell`（与 JS 的单线程语义一致）→ 它不是 `Sync`，
/// 任何 `&self` 的 async 方法返回的 future 都**不是 `Send`**；而 axum handler 的
/// future 必须是 `Send`。这个别名把「借用 + 生命周期」写死，闭包参数类型才能被推断。
type SpotifyCdpFuture<'a, R> = std::pin::Pin<Box<dyn Future<Output = R> + 'a>>;

/// 把一次 CDP 会话操作搬到 `spawn_blocking` 里跑。
///
/// 线程里新建一个 current-thread runtime 再 `block_on`：`CdpSession` 的单线程语义
/// 保持原样（`Cell`/`RefCell` 不跨线程），而外层 axum 只看到一个 `Send` 的
/// `spawn_blocking` future。锁用 `std::sync::Mutex`，只在阻塞线程里短暂持有。
///
/// 一次请求一个 runtime（不是常驻线程）：避免 `spawn_blocking` 里跑永不结束的
/// future，外层 runtime 关闭时不会被卡住。
async fn spotify_cdp_call<F, R>(state: &AppState, f: F) -> Result<R, String>
where
    F: for<'a> FnOnce(&'a SpotifyCdp) -> SpotifyCdpFuture<'a, R> + Send + 'static,
    R: Send + 'static,
{
    let cdp = state.spotify_cdp.clone();
    match tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let guard = cdp
            .lock()
            .map_err(|_| "SPOTIFY_CDP_LOCK_POISONED".to_string())?;
        Ok::<R, String>(runtime.block_on(f(&guard)))
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(error.to_string()),
    }
}

/// `/api/spotify/client/cdp-status`：CDP 通道自身的状态，不连客户端、不联网。
///
/// 与 JS 一致，没客户端时也是 `ok:true` —— 这一条报的是会话对象的状态（`port`、
/// `available`、`lastError`、缓存的 `state`），不是"客户端活着"。方法是同步的，
/// 没有 `.await`，所以这里短暂持锁即可（不会跨 await）。
async fn spotify_client_cdp_status(state: &AppState) -> Response {
    match state.spotify_cdp.lock() {
        Ok(cdp) => send_json(cdp.status(), StatusCode::OK),
        Err(_) => send_json(
            json!({ "ok": false, "error": "SPOTIFY_CDP_LOCK_POISONED" }),
            StatusCode::OK,
        ),
    }
}

/// `/api/spotify/client/state`：读客户端播放态。
///
/// 没客户端时是 `{ok:false,available:false,error,state:null}`（`error` 来自最后一次
/// 探测，形如 `SPOTIFY_CDP_HTTP_FAILED: ...`），HTTP 200 —— 与 JS 的 catch 分支同形。
/// `force=1` 跳过 700ms 缓存，与 JS 的 `get('force') === '1'` 一致。
async fn spotify_client_state(state: &AppState, query: &Map<String, Value>) -> Response {
    let force = query_str(query, "force") == "1";
    match spotify_cdp_call(state, move |cdp| Box::pin(cdp.read_state(force))).await {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(
            json!({ "ok": false, "available": false, "error": error }),
            StatusCode::OK,
        ),
    }
}

/// `/api/spotify/client/command`：播放控制。
///
/// 参数全在 query（`name` 必填；`position` / `level` 只在出现时才进 payload），
/// 与 JS 的 `url.searchParams` 读法逐字段对齐。白名单外的命令仍是 200 +
/// `{ok:false,error:"unsupported command"}`（JS 原文）。**不读请求体**：JS 这一段
/// 全部用 `searchParams`，与其它 POST 路由不同。
async fn spotify_client_command(state: &AppState, query: &Map<String, Value>) -> Response {
    const ALLOWED: [&str; 7] = [
        "Play",
        "Pause",
        "TogglePlay",
        "NextSong",
        "PreviousSong",
        "Seek",
        "SetVolume",
    ];
    let name = query_str(query, "name").to_string();
    if !ALLOWED.contains(&name.as_str()) {
        return send_json(
            json!({ "ok": false, "error": "unsupported command" }),
            StatusCode::OK,
        );
    }
    // JS 只在 `searchParams.has(key)` 为真时放这个键，值走 `Number(...) || 0`。
    let mut payload = Map::new();
    for key in ["position", "level"] {
        if query.contains_key(key) {
            payload.insert(key.to_string(), spotify_query_number(query, key));
        }
    }
    let payload = Value::Object(payload);
    match spotify_cdp_call(state, move |cdp| {
        Box::pin(async move { cdp.command(&name, Some(&payload)).await })
    })
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(json!({ "ok": false, "error": error }), StatusCode::OK),
    }
}

/// `/api/spotify/client/play-track`：搜索 + 点结果行点播。
///
/// `title` 与 `uri` 都为空时 400 + `SPOTIFY_CDP_NO_TITLE` —— 这是十条里唯一一条
/// 非 200 的应答（JS 原文）。其余情况交给状态机；没客户端时约 12 秒后
/// `{ok:false,error:"SPOTIFY_CDP_PAGE_NOT_READY"}`（状态机的页面就绪等待）。
async fn spotify_client_play_track(state: &AppState, query: &Map<String, Value>) -> Response {
    let title = query_str(query, "title").trim();
    let uri = query_str(query, "uri").trim();
    if title.is_empty() && uri.is_empty() {
        return send_json(
            json!({ "ok": false, "error": "SPOTIFY_CDP_NO_TITLE" }),
            StatusCode::BAD_REQUEST,
        );
    }
    let payload = json!({
        "title": title,
        "artist": query_str(query, "artist").trim(),
        "uri": uri,
        // fast=1：桥接受点播就返回，不在服务端等 7 秒确认（JS 原文）。
        "fast": query_str(query, "fast") == "1",
    });
    match spotify_cdp_call(state, move |cdp| {
        Box::pin(async move { cdp.play_track(Some(&payload)).await })
    })
    .await
    {
        Ok(body) => send_json(body, StatusCode::OK),
        Err(error) => send_json(json!({ "ok": false, "error": error }), StatusCode::OK),
    }
}

/// `Number(query[key]) || 0`：JS 的 `|| 0` 同时吃掉 NaN 与 0。
///
/// 整数保持整数形态，免得 `JSON.stringify` 把 `12` 写成 `12.0`（CDP 表达式里
/// 是 `JSON.stringify` 后的字符串，数字形态会原样进页面的 JS）。
fn spotify_query_number(query: &Map<String, Value>, key: &str) -> Value {
    let parsed = query
        .get(key)
        .map(mineradio_core::js::js_number)
        .unwrap_or(0.0);
    let value = if parsed.is_finite() { parsed } else { 0.0 };
    if value == 0.0 {
        json!(0)
    } else if value.fract() == 0.0 && value.abs() <= i64::MAX as f64 {
        json!(value as i64)
    } else {
        json!(value)
    }
}
