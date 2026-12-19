//! `/api` 路由表：**路径 → 读体策略 → handler** 的单一声明源。
//!
//! `dispatch` 只做三件事：解析 URL 输入、按本表的 `BodyRead` 读请求体、调用 [`call_handler`]。
//! 这里不再维护第二份"读体白名单"或 501 兜底分支；路径集合与
//! `mineradio_core::api_routes::API_ROUTES` 的 `/api/*` 部分逐条对应（`/` 与 `/favicon.ico`
//! 由静态资源兜底处理），由单测 `routes_match_core_api_table_exactly` 钉住。
//!
//! 新增/删除一条 `/api` 路由时：先改 core 的 `API_ROUTES`（方法守卫、彩蛋门），再改这里的
//! handler 与读体策略。

use super::*;

/// 一条 `/api` 路由要读请求体的时机。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyRead {
    /// 从不读体（绝大多数 GET/无体 POST）。
    Never,
    /// 仅 `POST` 读体；其余方法只用 query（对应 JS 的
    /// `req.method === 'POST' ? await readRequestBody(req) : {}`）。
    OnPost,
    /// 任何方法都读体（登录 cookie 三条与 `apple-music/request` 的既有语义）。
    Always,
}

/// 路由表的一行。
#[derive(Debug, Clone, Copy)]
pub(crate) struct RouteDef {
    pub path: &'static str,
    pub body: BodyRead,
}

impl RouteDef {
    pub(crate) fn reads_body(&self, method: &Method) -> bool {
        match self.body {
            BodyRead::Never => false,
            BodyRead::Always => true,
            BodyRead::OnPost => *method == Method::POST,
        }
    }
}

/// 一次 `/api` 请求里 handler 可能用到的、已解析好的输入。
pub(crate) struct RouteCtx<'a> {
    pub path: &'a str,
    pub query: &'a Map<String, Value>,
    pub method: &'a Method,
    pub range: &'a str,
    pub body: Option<&'a [u8]>,
}

macro_rules! api_routes {
    (
        |$state:ident, $query:ident, $method:ident, $body_ident:ident, $range_ident:ident|
        $( $path:literal => $body_policy:ident => $call:expr ),+ $(,)?
    ) => {
        /// 全部 `/api` 路由，按 `path` 的字节序排列（[`find_route`] 二分查找的前提）。
        pub(crate) const ROUTES: &[RouteDef] = &[
            $( RouteDef { path: $path, body: BodyRead::$body_policy } ),+
        ];

        /// 路径 → 路由定义。未命中返回 `None`（正常不会发生：见模块注释）。
        pub(crate) fn find_route(path: &str) -> Option<&'static RouteDef> {
            ROUTES
                .binary_search_by(|route| route.path.cmp(path))
                .ok()
                .map(|index| &ROUTES[index])
        }

        /// 按已解析的请求上下文调用对应 handler。
        ///
        /// 表里没命中时回 501：这是防御性兜底 —— 单测保证 server 表与 core 表一致，
        /// 只有"core 加了路由而 server 忘了加 handler"才会走到这里。
        pub(super) async fn call_handler(state: &AppState, ctx: &RouteCtx<'_>) -> Response {
            // 绑定名由调用处传入（macro hygiene）：call-site 的 `$call` 才能看见它们。
            let $state = state;
            let $query = ctx.query;
            let $method = ctx.method;
            let $body_ident = ctx.body;
            let $range_ident = ctx.range;
            match ctx.path {
                $( $path => $call, )+
                other => crate::api::not_implemented(other, $method.as_str()),
            }
        }
    };
}

api_routes! {
    |state, query, method, body, range|
        "/api/album/detail"                => Never  => netease_album_detail(state, query).await,
        "/api/album/subscribe"             => OnPost => netease_album_subscribe(state, query, body).await,
        "/api/album/subscribe/check"       => Never  => netease_album_subscribe_check(state, query).await,
        "/api/app/version"                 => Never  => app_version(state),
        "/api/apple-music/lyric"           => Never  => apple_music_lyric(state, query).await,
        "/api/apple-music/playlist/counts" => Never  => apple_music_playlist_counts(state, query).await,
        "/api/apple-music/playlist/tracks" => Never  => apple_music_playlist_tracks(state, query).await,
        "/api/apple-music/playlists"       => Never  => apple_music_playlists(state, query).await,
        "/api/apple-music/request"         => Always => apple_music_request(state, method, body).await,
        "/api/apple-music/search"          => Never  => apple_music_search(state, query).await,
        "/api/artist/detail"               => Never  => netease_artist_detail(state, query).await,
        "/api/audio"                       => Never  => audio_proxy(state, query, range).await,
        "/api/beatmap/cache"               => OnPost => beatmap_cache(state, method, query, body).await,
        "/api/beatmap/cache/status"        => Never  => beatmap_cache_status(state).await,
        "/api/cover"                       => Never  => cover_proxy(state, query).await,
        "/api/cuefield/feedback"           => OnPost => cuefield_feedback(state, method, body).await,
        "/api/cuefield/transition"         => OnPost => cuefield_transition(state, body).await,
        "/api/custom-source/resolve"       => OnPost => custom_source_resolve(body).await,
        "/api/discover/home"               => Never  => discover_home_route(state).await,
        "/api/kugou/login/cookie"          => Always => kugou_login_cookie(state, body).await,
        "/api/kugou/login/status"          => Never  => kugou_login_status(state).await,
        "/api/kugou/logout"                => Never  => kugou_logout(state).await,
        "/api/kugou/lyric"                 => Never  => kugou_lyric(state, query).await,
        "/api/kugou/playlist/add-song"     => OnPost => kugou_playlist_add_song(state, query, body).await,
        "/api/kugou/playlist/tracks"       => Never  => kugou_playlist_tracks(state, query).await,
        "/api/kugou/recommendations"       => Never  => kugou_recommendations(state, query).await,
        "/api/kugou/search"                => Never  => kugou_search(state, query).await,
        "/api/kugou/song/like"             => OnPost => kugou_song_like(state, query, body).await,
        "/api/kugou/song/like/check"       => Never  => kugou_song_like_check(state, query).await,
        "/api/kugou/song/url"              => Never  => kugou_song_url(state, query).await,
        "/api/kugou/user/playlists"        => Never  => kugou_user_playlists(state).await,
        "/api/listen/report"               => OnPost => listen_report(state, body).await,
        "/api/listen/total"                => Never  => listen_total(query, method),
        "/api/login/cookie"                => Always => netease_login_cookie(state, body).await,
        "/api/login/qr/check"              => Never  => netease_qr_check(state, query).await,
        "/api/login/qr/create"             => Never  => netease_qr_create(query),
        "/api/login/qr/key"                => Never  => netease_qr_key(state).await,
        "/api/login/status"                => Never  => netease_login_status(state).await,
        "/api/logout"                      => Never  => netease_logout(state).await,
        "/api/lyric"                       => Never  => netease_lyric(state, query).await,
        "/api/platform/capabilities"       => Never  => platform_capabilities(state),
        "/api/playlist/add-song"           => OnPost => netease_playlist_add_song(state, query, body).await,
        "/api/playlist/create"             => OnPost => netease_playlist_create(state, query, body).await,
        "/api/playlist/subscribe"          => OnPost => netease_playlist_subscribe(state, query, body).await,
        "/api/playlist/tracks"             => Never  => netease_playlist_tracks(state, query).await,
        "/api/podcast/detail"              => Never  => netease_podcast_detail(state, query).await,
        "/api/podcast/dj-beatmap"          => Never  => podcast_dj_beatmap(state, query).await,
        "/api/podcast/hot"                 => Never  => podcast_hot(state, query).await,
        "/api/podcast/my"                  => Never  => netease_podcast_my(state).await,
        "/api/podcast/my/items"            => Never  => netease_podcast_my_items(state, query).await,
        "/api/podcast/programs"            => Never  => netease_podcast_programs(state, query).await,
        "/api/podcast/search"              => Never  => netease_podcast_search(state, query).await,
        "/api/qishui/album/collect"        => OnPost => qishui_album_collect(state, query, body).await,
        "/api/qishui/feed"                 => Never  => qishui_feed(state, query).await,
        // 原 `state.qishui_qr.get().is_some()` 的前置条件由 handler 内部处理（缺少宿主时回 501）。
        "/api/qishui/login/check"          => Never  => qishui_qr_check(state, query).await,
        // 原 `state.qishui_qr.get().is_some()` 的前置条件由 handler 内部处理（缺少宿主时回 501）。
        "/api/qishui/login/qrcode"         => Never  => qishui_qr_code(state).await,
        "/api/qishui/login/status"         => Never  => qishui_status_route(state).await,
        "/api/qishui/logout"               => Never  => qishui_logout(state).await,
        "/api/qishui/lyric"                => Never  => qishui_lyric(state, query).await,
        "/api/qishui/playlist/add-song"    => OnPost => qishui_playlist_add_song(state, query, body).await,
        "/api/qishui/playlist/collect"     => OnPost => qishui_playlist_collect(state, query, body).await,
        "/api/qishui/playlist/tracks"      => Never  => qishui_playlist_tracks(state, query).await,
        "/api/qishui/search"               => Never  => qishui_search(state, query).await,
        "/api/qishui/signature/authorize"  => Never  => qishui_signature_authorize(state).await,
        "/api/qishui/signature/revoke"     => Never  => qishui_signature_revoke(state).await,
        "/api/qishui/signature/status"     => Never  => qishui_signature_status(state).await,
        "/api/qishui/song/comments"        => OnPost => qishui_comments(state, method, query, body).await,
        "/api/qishui/song/like"            => OnPost => qishui_like(state, query, body).await,
        "/api/qishui/song/like/check"      => Never  => qishui_like_check(state, query).await,
        "/api/qishui/song/url"             => Never  => qishui_song_url(state, query).await,
        "/api/qishui/status"               => Never  => qishui_status_route(state).await,
        "/api/qishui/user/playlists"       => Never  => qishui_user_playlists(state).await,
        "/api/qq/album/detail"             => Never  => qq_album_detail(state, query).await,
        "/api/qq/artist/detail"            => Never  => qq_artist_detail(state, query).await,
        "/api/qq/login/cookie"             => Always => qq_login_cookie(state, body).await,
        "/api/qq/login/status"             => Never  => qq_login_status(state, query).await,
        "/api/qq/logout"                   => Never  => qq_logout(state),
        "/api/qq/lyric"                    => Never  => qq_lyric(state, query).await,
        "/api/qq/playlist/tracks"          => Never  => qq_playlist_tracks(state, query).await,
        "/api/qq/search"                   => Never  => qq_search(state, query).await,
        "/api/qq/song/comments"            => Never  => qq_song_comments(state, query).await,
        "/api/qq/song/url"                 => Never  => qq_song_url(state, query).await,
        "/api/qq/user/playlists"           => Never  => qq_user_playlists(state).await,
        "/api/search"                      => Never  => netease_search(state, query).await,
        "/api/song/comments"               => OnPost => netease_song_comments(state, query, method, body).await,
        "/api/song/comments/like"          => OnPost => netease_song_comment_like(state, query, body).await,
        "/api/song/like"                   => OnPost => netease_song_like(state, query, body).await,
        "/api/song/like/check"             => Never  => netease_song_like_check(state, query).await,
        "/api/song/url"                    => Never  => netease_song_url(state, query).await,
        "/api/spotify/album/detail"        => Never  => spotify_album_detail(state, query).await,
        "/api/spotify/album/like"          => OnPost => spotify_album_like(state, method, query, body).await,
        "/api/spotify/album/like/check"    => Never  => spotify_like_check(state, query, "album").await,
        "/api/spotify/client/cdp-status"   => Never  => spotify_client_cdp_status(state).await,
        "/api/spotify/client/command"      => Never  => spotify_client_command(state, query).await,
        "/api/spotify/client/launch"       => Never  => spotify_client_degraded(),
        "/api/spotify/client/media-key"    => Never  => spotify_client_degraded(),
        "/api/spotify/client/minimize"     => Never  => spotify_client_degraded(),
        "/api/spotify/client/play-track"   => Never  => spotify_client_play_track(state, query).await,
        "/api/spotify/client/player"       => Never  => spotify_client_degraded(),
        "/api/spotify/client/probe"        => Never  => spotify_client_degraded(),
        "/api/spotify/client/state"        => Never  => spotify_client_state(state, query).await,
        "/api/spotify/client/uia"          => Never  => spotify_client_degraded(),
        "/api/spotify/config"              => OnPost => spotify_config_route(state, method, body),
        "/api/spotify/logout"              => Never  => spotify_logout(state),
        "/api/spotify/lyric"               => Never  => spotify_lyric_route(state, query).await,
        "/api/spotify/playlist/add-song"   => OnPost => spotify_playlist_add_song(state, body).await,
        "/api/spotify/playlist/collect"    => OnPost => spotify_playlist_collect(state, body).await,
        "/api/spotify/playlist/create"     => OnPost => spotify_playlist_create(state, body).await,
        "/api/spotify/playlist/tracks"     => Never  => spotify_playlist_tracks(state, query).await,
        "/api/spotify/recommendations"     => Never  => spotify_recommendations(state, query).await,
        "/api/spotify/search"              => Never  => spotify_search(state, query).await,
        "/api/spotify/setup/diagnostics"   => Never  => spotify_setup_diagnostics(state).await,
        "/api/spotify/song/like"           => OnPost => spotify_song_like(state, method, query, body).await,
        "/api/spotify/song/like/check"     => Never  => spotify_like_check(state, query, "track").await,
        "/api/spotify/song/url"            => Never  => spotify_song_url_route(query),
        "/api/spotify/status"              => Never  => spotify_status_route(state),
        "/api/spotify/user/playlists"      => Never  => spotify_user_playlists(state, query).await,
        "/api/update/download"             => Never  => update_external_only(),
        "/api/update/download/status"      => Never  => update_external_only(),
        "/api/update/latest"               => Never  => update_latest(state).await,
        "/api/update/patch"                => Never  => update_external_only(),
        "/api/update/patch/status"         => Never  => update_external_only(),
        "/api/user/playlists"              => Never  => netease_user_playlists(state, query).await,
        "/api/weather/ip-location"         => Never  => weather_ip_location_route(state).await,
        "/api/weather/radio"               => Never  => weather_radio(state, query).await,
}

#[cfg(test)]
mod tests {
    use super::*;
    use mineradio_core::api_routes::API_ROUTES;

    #[test]
    fn routes_are_sorted_and_unique() {
        for pair in ROUTES.windows(2) {
            assert!(
                pair[0].path < pair[1].path,
                "ROUTES 未按路径排序或有重复：{} 之后是 {}",
                pair[0].path,
                pair[1].path
            );
        }
        for route in ROUTES {
            assert_eq!(
                find_route(route.path).map(|found| found.path),
                Some(route.path),
                "二分查不到自己：{}",
                route.path
            );
        }
        assert!(find_route("/api/does-not-exist").is_none());
        assert!(find_route("/").is_none());
        assert!(find_route("/favicon.ico").is_none());
    }

    #[test]
    fn routes_match_core_api_table_exactly() {
        let mut server: Vec<&str> = ROUTES.iter().map(|route| route.path).collect();
        server.sort_unstable();
        let mut core: Vec<&str> = API_ROUTES
            .iter()
            .map(|route| route.path)
            .filter(|path| *path != "/" && *path != "/favicon.ico")
            .collect();
        core.sort_unstable();
        assert_eq!(
            server, core,
            "handlers::routes::ROUTES 与 mineradio_core::api_routes::API_ROUTES 不同步：\
             新增/删除 core 路由时必须同步这张表（handler + 读体策略）"
        );
    }

    #[test]
    fn body_read_policy_is_declared_for_known_routes() {
        let policy = |path: &str| {
            find_route(path)
                .unwrap_or_else(|| panic!("缺路由 {path}"))
                .body
        };
        // 读体的代表：POST JSON 路由与 3 条登录 cookie。
        assert_eq!(policy("/api/beatmap/cache"), BodyRead::OnPost);
        assert_eq!(policy("/api/cuefield/feedback"), BodyRead::OnPost);
        assert_eq!(policy("/api/cuefield/transition"), BodyRead::OnPost);
        assert_eq!(policy("/api/song/comments"), BodyRead::OnPost);
        assert_eq!(policy("/api/login/cookie"), BodyRead::Always);
        assert_eq!(policy("/api/qq/login/cookie"), BodyRead::Always);
        assert_eq!(policy("/api/kugou/login/cookie"), BodyRead::Always);
        assert_eq!(policy("/api/apple-music/request"), BodyRead::Always);
        // 不读体：GET 查询与音频/封面代理。
        assert_eq!(policy("/api/search"), BodyRead::Never);
        assert_eq!(policy("/api/audio"), BodyRead::Never);
        assert_eq!(policy("/api/cover"), BodyRead::Never);
    }

    #[test]
    fn on_post_routes_read_body_only_for_post() {
        let get = Method::GET;
        let post = Method::POST;
        for route in ROUTES {
            if route.body == BodyRead::OnPost {
                assert!(!route.reads_body(&get), "{} 不应在 GET 读体", route.path);
                assert!(route.reads_body(&post), "{} 应在 POST 读体", route.path);
            }
            if route.body == BodyRead::Never {
                assert!(
                    !route.reads_body(&post),
                    "{} 标了 Never 不应读体",
                    route.path
                );
            }
        }
    }
}
