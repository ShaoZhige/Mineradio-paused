//! Mineradio 的本地 HTTP 服务。
//!
//! 三件事：
//!
//! 1. 静态托管 `public/`（前端逐字节不动，这里只是"换台服务器发同样的字节"）
//! 2. `/api/*` 按 [`mineradio_core::api_routes`] 的路由表判定：方法守卫、彩蛋门、
//!    以及"已登记但没搬"的 501 桩
//! 3. `/internal/*` 用一次性 token 保护，作为主进程与服务的私聊通道
//!
//! 这个 crate **不依赖 tauri**：`cargo run -p mineradio-server` 就能起来，配合 curl 验证渲染前的
//! 静态链路；同样的 `start()` 被 `src-tauri` 直接调用。
//!
//! 静态部分没有用 `tower-http` 的 `ServeDir`：它的 ETag 格式（`"<mtime>.<nanos>-<size>"`）和
//! 后缀取法（`mime_guess`，`.js` 给 `text/javascript`）都与 Electron 版不同。P2 的目标是行为
//! 一致，所以这里直接调 `mineradio_core::static_assets`，与 `server/static-assets.js` 对齐。

mod api;
mod custom_source;
mod handlers;
mod qishui_host;
mod spotify_partner_mod;
pub mod spotify_store;
mod spotify_web;

pub use custom_source::{
    set_custom_source_resolver, CustomSourceRequest, CustomSourceResolver, ResolveFuture,
};

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::Context;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use mineradio_core::qishui_qr_login::QrLoginError;
use mineradio_core::static_assets;
use mineradio_log::{Fields, Level, Logger};

/// 登录彩蛋门的启动时配置。
///
/// 与 `server.js` 一样在**启动时**定下来（那边是模块级 `const`）；`file` 为 `None`
/// 表示未配置 → 门恒放行（浏览器里跑服务时的正常状态）。
#[derive(Clone, Debug, Default)]
struct GateConfig {
    file: Option<PathBuf>,
    version: String,
}

impl GateConfig {
    fn from_env() -> Self {
        Self {
            file: api::gate_file_from_env(|key| std::env::var(key).ok()),
            version: api::gate_version_from_env(|key| std::env::var(key).ok()),
        }
    }

    fn unlocked(&self) -> bool {
        api::gate_unlocked(self.file.as_deref(), &self.version)
    }
}

/// 主进程 ↔ 服务的共享状态。端口和 token 在绑定后才知道，所以整体走 State 注入。
#[derive(Clone)]
struct AppState {
    port: u16,
    /// `/internal/*` 的准入 token：一次性生成、随进程消失，渲染进程拿不到（不在 shim 里暴露）
    token: String,
    /// `public/` 的绝对路径
    public_dir: PathBuf,
    /// `/favicon.ico` 的实际文件。Electron 版把它指到 `build/icon.ico`（`public/` 里没有这个文件），
    /// 不照抄的话窗口控制台会多一条 404。
    favicon: Option<PathBuf>,
    /// 登录彩蛋门配置
    gate: GateConfig,
    /// `/api/app/version` 用的 `package.json`。启动时读一次（与 JS 的模块级
    /// `const APP_PACKAGE = readPackageInfo()` 一致）；读不到就是空对象，走兜底值。
    app_package: Arc<serde_json::Value>,
    /// beatmap 缓存目录。`None` = 按 `MINERADIO_BEAT_CACHE_DIR` / 项目根推导
    /// （生产走这条）；`Some` 只出现在测试里，用来避开进程级环境变量。
    beat_cache_dir: Option<PathBuf>,
    /// cuefield 反馈文件。`None` = 按 `CUEFIELD_FEEDBACK_FILE` / 项目根推导
    /// （生产走这条）；`Some` 只出现在测试里 —— 否则会落到 `public_dir` 的**父目录**，
    /// 测试的临时目录之上，写到不该写的地方。
    cuefield_feedback_file: Option<PathBuf>,
    /// 出网客户端。`None` = TLS 后端初始化失败（正常不会出现），此时流类路由回 502。
    http: Option<Arc<mineradio_http::HttpClient>>,
    /// `/api/lyric` 的短时缓存（10 分钟 / 200 条）。与 JS 的模块级
    /// `lyricResponseCache` 一致 —— 进程内共享，跨请求命中。
    lyric_cache: Arc<mineradio_core::netease_lyric::LyricCache>,
    /// `/api/playlist/tracks` 的曲目索引缓存（10 分钟 / 8 条）。与 JS 的模块级
    /// `neteasePlaylistTrackIndexCache` 一致。
    track_index_cache: Arc<mineradio_core::netease_playlist_tracks::TrackIndexCache>,
    /// `/api/kugou/search` 的结果缓存（2 分钟 / 120 条）。与 JS 的模块级
    /// `kugouSearchCache` 一致：键里带身份（`vip|<sha256>:关键词:limit:offset`），
    /// 换账号就换命名空间。**必须放这层**：handler 里 new 一个等于每次请求都是新缓存。
    kugou_search_cache: Arc<mineradio_core::kugou_search::KugouSearchCache>,
    /// 日志出口；`None` = 这条链路没接日志（测试、裸跑服务）。
    logger: Option<Arc<Logger>>,
    /// `/api/listen/report` 的提交去重账本（`data/listen-sync-journal.json`）。
    ///
    /// 与 JS 的模块级 `listenSyncJournal` 一样进程内共享、启动时读一次；每次
    /// `rememberListenSyncSubmission` 落盘 600 条。放状态层而不是 handler 里：
    /// handler 现 new 一个等于每次请求都丢历史，重复提交就判不出来了。
    listen_journal: Arc<std::sync::Mutex<mineradio_core::listen_report::ListenJournal>>,
    /// QQ「我的喜欢」的封面缓存（userId → 封面 URL）。
    ///
    /// 与 JS 的模块级 `qqLikedPlaylistCoverByUser` 一致：翻页/刷新时用第一页记住的
    /// 封面当稳定封面，避免卡片封面在翻页时闪成默认图。放状态层的原因是 handler
    /// 里 new 一个等于每次请求都是空缓存。
    qq_liked_cover_cache: Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    /// `/api/kugou/song/url` 的进程级缓存（URL 15 分钟 + 会员探测 TTL）。
    ///
    /// 与 JS 的模块级 `kugouPlaybackUrlCache` / `kugouPlaybackVipCache` 一致：
    /// 跨请求命中才有意义（前端同一首歌反复点、翻页）。放 handler 里等于没有缓存。
    kugou_playback: Arc<mineradio_core::kugou_playback::KugouPlaybackState>,
    qishui_library: Arc<mineradio_core::qishui_library::QishuiLibraryCache>,
    /// 汽水剩余路由的进程级缓存（搜索 120s / 推荐流 90s / 歌词不失效）。
    qishui_extra: Arc<mineradio_core::qishui_extra::QishuiExtraCache>,
    /// `/api/audio` 的汽水解密缓存（96 MB / 按 at 淘汰）。与 JS 的模块级
    /// `qishuiAudioDecryptCache` 一致：跨请求命中才有意义，放 handler 里等于没有。
    qishui_audio_cache: Arc<std::sync::Mutex<mineradio_core::audio_proxy::QishuiAudioDecryptCache>>,
    /// 汽水扫码登录的后端。空槽 = 裸跑服务（没有窗口），两条扫码路由回 501。
    ///
    /// 为什么走 trait 而不是直接依赖宿主：`/api/qishui/login/qrcode` 要在一个**真实的
    /// Chromium 页面**里算 `a_bogus` 签名，这是 Tauri 侧才有的能力；服务 crate 刻意
    /// 不依赖 tauri（见 mineradio-core 的 Cargo.toml 头注释）。
    ///
    /// 为什么是 `OnceLock` 而不是 `Option`：后端要 `AppHandle`，而 `AppHandle` 只有
    /// `tauri::Builder::setup` 里才有 —— 那时服务**已经**在跑了（窗口 URL 要端口）。
    /// 于是服务先带着一个空槽启动，`setup` 里再把后端填进去。两条扫码路由都是窗口
    /// 侧发起的，填槽必然早于第一次请求。
    qishui_qr: Arc<OnceLock<Arc<dyn QishuiQrBackend>>>,
    /// Apple Music 的歌词缓存（30 分钟 / 200 条）。与 JS 的模块级
    /// `appleMusicLyricCache` 一致：**不绑 requester**，换一次 API 实例仍然命中。
    apple_music_lyrics: Arc<std::sync::Mutex<mineradio_core::apple_music_api::LyricCache>>,
    /// Apple Music 的 companion 宿主客户端（WebView2 独立进程）。
    ///
    /// 这里放的是**客户端**，不是宿主本身：进程要等第一次请求才 spawn（`Companion`
    /// 的懒启动），没登录过 Apple Music 的用户永远不付这份开销。exe 不在盘上时
    /// [`mineradio_core::apple_music_host::Companion::available`] 为 `false`，六条路由
    /// 回 `APPLE_MUSIC_RUNTIME_UNAVAILABLE` —— 与 Electron 版「宿主没编出来」一致。
    apple_music_companion: Arc<mineradio_core::apple_music_host::Companion>,
    /// Spotify 官方客户机的 CDP 会话（`/api/spotify/client/*` 十条路由）。
    ///
    /// 与 JS 的模块级 `spotifyCdp = createSpotifyCdp(...)` 一致：进程内共享，端口、
    /// 状态缓存、播放去重都在这里。**必须放状态层**，handler 里 new 一个等于每次请求
    /// 都换端口、丢缓存。外层用 `std::sync::Mutex`：会话内部是 `Cell`/`RefCell`
    /// （单线程语义，和 JS 一致）→ `!Sync`，handler 不直接持有它跨 await，而是把一次
    /// 操作整体交给 `handlers::spotify_cdp_call` 里 `spawn_blocking` 的独立 runtime。
    spotify_cdp: Arc<std::sync::Mutex<SpotifyCdp>>,
}

/// `/api/spotify/client/*` 用的 CDP 会话类型别名：真实 WebSocket 传输 + 系统宿主。
type SpotifyCdp = mineradio_core::spotify_cdp_session::SpotifyCdp<
    mineradio_core::spotify_ws::SystemCdpHost,
    mineradio_core::spotify_ws::WsCdpTransport,
>;

impl AppState {
    /// 写日志的便捷入口：没有 logger 时是纯空转，调用点不用套 `if let`。
    fn log(&self, level: Level, event: &str, fields: Fields) {
        if let Some(logger) = &self.logger {
            logger.log(level, event, fields);
        }
    }
}

/// 服务句柄：调用方拿它拼 URL、并在退出时优雅关停。
pub struct ServerHandle {
    pub addr: SocketAddr,
    pub token: String,
    shutdown: Option<oneshot::Sender<()>>,
    join: tokio::task::JoinHandle<()>,
    logger: Option<Arc<Logger>>,
}

impl ServerHandle {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    /// 关停并等任务退出。重复调用是安全的（第二次直接返回）。
    pub async fn shutdown(mut self) {
        if let Some(logger) = &self.logger {
            logger.info("server-stop", Fields::new());
        }
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        let _ = self.join.await;
    }
}

/// 汽水扫码登录的宿主能力。
///
/// 四个方法对应 `qishui_qr_login.js` 里 `createQishuiQrLoginBridge` 的四个出口：
/// `createQrCode` / `checkQrConnect` / `getStatus` / `clear`。**只有这四个** ——
/// 路由层要的另外两样（当前 cookie、是否已登录）从 `status()` 里取。
///
/// 为什么不是 `async fn in trait`：要能 `Arc<dyn ...>` 放进 [`AppState`]，
/// 而带 `async fn` 的 trait 不是 dyn-compatible。
pub trait QishuiQrBackend: Send + Sync {
    fn create_qr_code(&self) -> QrFuture<'_, Result<Value, QrLoginError>>;
    fn check_qr_connect<'a>(&'a self, token: &'a str) -> QrFuture<'a, Result<Value, QrLoginError>>;
    fn clear(&self) -> QrFuture<'_, Result<Value, QrLoginError>>;
    /// `getStatus()`：`{ loggedIn, cookieReady, qrPending, qrConfirmed, ... }`。
    fn status(&self) -> Value;
    /// `getCookie()`：会话卡里存的那份 Cookie 头。
    fn cookie(&self) -> String;
}

/// [`QishuiQrBackend`] 的返回类型别名。
pub type QrFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// 宿主（Tauri 侧）通过 `MINERADIO_DATA_DIR` 指定的用户数据根 —— 安装目录下的 `data/`。
///
/// 返回 `None` 表示没设置：裸跑服务/测试沿用历史布局（cookie 与 Spotify 凭据在
/// `<项目根>`、Apple Music profile 在 `%APPDATA%\Mineradio`），保证 `cargo test`
/// 与 JS 版回放都不受影响。桌面壳在启动服务**之前**一定设好这个变量，所以生产路径
/// 永远不会落到 C 盘。
pub(crate) fn configured_data_root() -> Option<PathBuf> {
    let value = std::env::var_os("MINERADIO_DATA_DIR")?;
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() {
        None
    } else {
        Some(path)
    }
}

/// 绑定 `127.0.0.1:0`（系统分配端口）并开始服务。
///
/// 只绑回环地址是刻意的：Electron 时代的服务也是本地私有的，Tauri 侧不能因为"反正本机"
/// 就监听到 0.0.0.0 —— 那会把整个曲库接口暴露到局域网。
pub async fn start(public_dir: PathBuf) -> anyhow::Result<ServerHandle> {
    start_inner(
        0,
        public_dir,
        None,
        GateConfig::from_env(),
        None,
        None,
        None,
        qishui_qr_slot(),
    )
    .await
}

/// 同上，但接一条 logger：`app` 作用域的 `<userdata>/app.log`。
pub async fn start_with_logger(
    public_dir: PathBuf,
    logger: Option<Arc<Logger>>,
) -> anyhow::Result<ServerHandle> {
    start_inner(
        0,
        public_dir,
        logger,
        GateConfig::from_env(),
        None,
        None,
        None,
        qishui_qr_slot(),
    )
    .await
}

/// 同上，但可以指定端口（`0` = 系统分配）。指定端口只用于调试。
pub async fn start_with_port(port: u16, public_dir: PathBuf) -> anyhow::Result<ServerHandle> {
    start_inner(
        port,
        public_dir,
        None,
        GateConfig::from_env(),
        None,
        None,
        None,
        qishui_qr_slot(),
    )
    .await
}

/// **仅供测试**：显式指定彩蛋门文件，绕开进程级环境变量。
///
/// 并行测试里改 `std::env` 会互相踩，所以门配置走参数而不是环境变量。
#[doc(hidden)]
pub async fn start_with_gate(
    public_dir: PathBuf,
    gate_file: Option<PathBuf>,
    gate_version: &str,
) -> anyhow::Result<ServerHandle> {
    start_inner(
        0,
        public_dir,
        None,
        GateConfig {
            file: gate_file,
            version: gate_version.to_string(),
        },
        None,
        None,
        None,
        qishui_qr_slot(),
    )
    .await
}

/// **仅供测试**：把 beatmap 缓存目录钉死，绕开 `MINERADIO_BEAT_CACHE_DIR`
/// （同上，并行测试不改进程级环境变量）。
#[doc(hidden)]
pub async fn start_with_beat_cache(
    public_dir: PathBuf,
    cache_dir: PathBuf,
) -> anyhow::Result<ServerHandle> {
    start_inner(
        0,
        public_dir,
        None,
        GateConfig::from_env(),
        Some(cache_dir),
        None,
        None,
        qishui_qr_slot(),
    )
    .await
}

/// **仅供测试**：把 cuefield 反馈文件钉死。
///
/// 不钉的话文件会落到 `public_dir` 的**父目录**下的 `data/` —— 测试的临时目录之上，
/// 写到不该写的地方。
#[doc(hidden)]
pub async fn start_with_cuefield_feedback(
    public_dir: PathBuf,
    feedback_file: PathBuf,
) -> anyhow::Result<ServerHandle> {
    start_inner(
        0,
        public_dir,
        None,
        GateConfig::from_env(),
        None,
        Some(feedback_file),
        None,
        qishui_qr_slot(),
    )
    .await
}

/// **仅供测试**：把监听上报账本钉死。
///
/// 不钉的话会落到 `public_dir` 的**父目录**下的 `data/` —— 测试的临时目录之上，
/// 写到不该写的地方（与 cuefield 的坑一样）。
#[doc(hidden)]
pub async fn start_with_listen_sync(
    public_dir: PathBuf,
    journal_file: PathBuf,
) -> anyhow::Result<ServerHandle> {
    start_inner(
        0,
        public_dir,
        None,
        GateConfig::from_env(),
        None,
        None,
        Some(journal_file),
        qishui_qr_slot(),
    )
    .await
}

/// 同上，但把汽水扫码登录的宿主交进来。
///
/// 交进来的实现持有一个隐藏的 WebView2 窗口（见 `src-tauri` 的 `qishui_auth_host`），
/// 所以只有桌面壳能调这个入口；裸跑服务、测试一律走 [`start`] 系列，两条扫码路由回 501。
pub async fn start_with_qishui_qr(
    public_dir: PathBuf,
    logger: Option<Arc<Logger>>,
    slot: Arc<OnceLock<Arc<dyn QishuiQrBackend>>>,
) -> anyhow::Result<ServerHandle> {
    start_inner(
        0,
        public_dir,
        logger,
        GateConfig::from_env(),
        None,
        None,
        None,
        slot,
    )
    .await
}

/// 一个空的后端槽。桌面壳先拿它起服务，再在 `setup` 里 `set` 进真正的实现。
pub fn qishui_qr_slot() -> Arc<OnceLock<Arc<dyn QishuiQrBackend>>> {
    Arc::new(OnceLock::new())
}

/// 测试入口每次只换一个依赖，参数就一路加下来；拆成 builder 反而更要维护。
#[allow(clippy::too_many_arguments)]
async fn start_inner(
    port: u16,
    public_dir: PathBuf,
    logger: Option<Arc<Logger>>,
    gate: GateConfig,
    beat_cache_dir: Option<PathBuf>,
    cuefield_feedback_file: Option<PathBuf>,
    listen_sync_file: Option<PathBuf>,
    qishui_qr: Arc<OnceLock<Arc<dyn QishuiQrBackend>>>,
) -> anyhow::Result<ServerHandle> {
    if !public_dir.is_dir() {
        anyhow::bail!("静态目录不存在：{}", public_dir.display());
    }

    let favicon = default_favicon(&public_dir);
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::from([127, 0, 0, 1]), port))
        .await
        .with_context(|| format!("绑定 127.0.0.1:{port} 失败"))?;
    let addr = listener.local_addr().context("读取本地端口失败")?;

    // `public/` 的上一级就是仓库根，`package.json` 在那里。
    let app_package = Arc::new(read_package_json(&public_dir));
    // 宿主的 exe 在 `<仓库根>/build/apple-music-native/windows/` 下（开发树）或
    // `<exe 同级>/resources/apple-music/windows/`（打包后）；profile 在宿主指定的
    // data root 下（`<data>/apple-music-companion`）；裸跑/测试没设 data root 时
    // 退回 `%APPDATA%\Mineradio\apple-music-companion`，与 Electron 版同一个目录。
    // `public_dir` 在这里还没被 move 走，所以先算好。
    let apple_music_paths = {
        let root = public_dir
            .parent()
            .unwrap_or(public_dir.as_path())
            .to_path_buf();
        let user_data = configured_data_root().unwrap_or_else(|| {
            std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .map(|base| base.join("Mineradio"))
                .unwrap_or_else(|| root.join("userdata"))
        });
        mineradio_core::apple_music_host::HostPaths::resolve(&root, &user_data)
    };
    let listen_journal = Arc::new(std::sync::Mutex::new(
        mineradio_core::listen_report::ListenJournal::open(resolve_listen_sync_file(
            &public_dir,
            listen_sync_file,
        )),
    ));
    let state = AppState {
        port: addr.port(),
        token: random_token(),
        public_dir,
        favicon,
        gate,
        app_package,
        beat_cache_dir,
        cuefield_feedback_file,
        http: handlers::new_http_client().map(Arc::new),
        lyric_cache: Arc::new(mineradio_core::netease_lyric::LyricCache::new()),
        track_index_cache: Arc::new(
            mineradio_core::netease_playlist_tracks::TrackIndexCache::new(),
        ),
        kugou_search_cache: Arc::new(mineradio_core::kugou_search::KugouSearchCache::new()),
        listen_journal,
        qq_liked_cover_cache: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        kugou_playback: Arc::new(mineradio_core::kugou_playback::KugouPlaybackState::new()),
        qishui_library: Arc::new(mineradio_core::qishui_library::QishuiLibraryCache::new()),
        qishui_extra: Arc::new(mineradio_core::qishui_extra::QishuiExtraCache::new()),
        qishui_audio_cache: Arc::new(std::sync::Mutex::new(
            mineradio_core::audio_proxy::QishuiAudioDecryptCache::new(),
        )),
        logger: logger.clone(),
        qishui_qr,
        apple_music_lyrics: Arc::new(std::sync::Mutex::new(
            mineradio_core::apple_music_api::LyricCache::default(),
        )),
        apple_music_companion: Arc::new(mineradio_core::apple_music_host::Companion::new(
            apple_music_paths,
        )),
        // 初始端口走默认 9222；JS 的 `createSpotifyCdp` 还会读 `MINERADIO_SPOTIFY_CDP_PORT`
        // 环境变量，那一小段没接（见 `docs/REWRITE-PLAN.md` 附录 N 的施工记录）。
        spotify_cdp: Arc::new(std::sync::Mutex::new(SpotifyCdp::new(
            mineradio_core::spotify_ws::SystemCdpHost::new(),
            mineradio_core::spotify_ws::WsCdpTransport::new(),
            None,
        ))),
    };
    let token = state.token.clone();

    let app = Router::new()
        .route("/api", any(api_dispatch))
        .route("/api/{*rest}", any(api_dispatch))
        .route("/internal/ping", any(internal_ping))
        .fallback(static_handler)
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(state, guard));

    let (tx, rx) = oneshot::channel::<()>();
    let join = tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(async {
            let _ = rx.await;
        });
        if let Err(err) = server.await {
            eprintln!("[mineradio-server] 服务异常退出：{err}");
        }
    });

    if let Some(logger) = &logger {
        // 只记端口：目录是绝对路径，落盘会被脱敏成 `…\public`，写了也没信息量。
        logger.info("server-start", Fields::new().num("port", addr.port()));
    }

    Ok(ServerHandle {
        addr,
        token,
        shutdown: Some(tx),
        join,
        logger,
    })
}

/// favicon 的位置：与 Electron 版一致取 `<repo>/build/icon.ico`（`public/` 的兄弟目录）。
fn default_favicon(public_dir: &Path) -> Option<PathBuf> {
    let candidate = public_dir.parent()?.join("build").join("icon.ico");
    candidate.is_file().then_some(candidate)
}

/// 读 `public/` 上一级的 `package.json`。
///
/// 与 `server.js` 的 `readPackageInfo()` 同语义：**任何失败都返回 `{}`**，
/// 由 `app_info::app_version_body` 走兜底值 —— 不要在这里报错，
/// 裸跑服务（没有仓库根）本来就该给出 `2.2.0`。
fn read_package_json(public_dir: &Path) -> serde_json::Value {
    public_dir
        .parent()
        .map(|root| root.join("package.json"))
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()))
}

/// 监听上报账本的落点。
///
/// 依次是：测试注入的文件 → `MINERADIO_LISTEN_SYNC_FILE` → `<项目根>/data/listen-sync-journal.json`。
/// 与 `server.js` 的 `LISTEN_SYNC_JOURNAL_FILE` 同一套优先级，否则两版会各写一份账本，
/// 同一首歌能重复上报两次。
fn resolve_listen_sync_file(public_dir: &Path, override_file: Option<PathBuf>) -> PathBuf {
    if let Some(file) = override_file {
        return file;
    }
    if let Ok(custom) = std::env::var("MINERADIO_LISTEN_SYNC_FILE") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    public_dir
        .parent()
        .map(|root| root.join("data").join("listen-sync-journal.json"))
        .unwrap_or_else(|| PathBuf::from("data").join("listen-sync-journal.json"))
}

fn random_token() -> String {
    // 不引 rand：用系统时间 + 进程号 + 计数器拼一个够用的 16 位十六进制串。
    // 这个 token 只防"同机其它网页猜端口去调 /internal"，不承担密码学职责。
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    let mixed = nanos ^ (pid << 32) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!("{mixed:016x}{:08x}", (nanos >> 32) as u32)
}

/// `/api/*` 的分发。
///
/// 判定逻辑全在 [`api::resolve_api`]（纯函数，有单测），这里只负责把结论转成响应并记日志。
/// 顺序照抄 `server.js`：彩蛋门 → 方式守卫 → handler。
async fn api_dispatch(State(state): State<AppState>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().as_str().to_string();
    let response = match api::resolve_api(&path, &method, state.gate.unlocked()) {
        // 表里没有：与 JS 一样掉到静态分支，最终是 404 `Not Found`
        api::ApiOutcome::Unknown => not_found(),
        api::ApiOutcome::EasterEggLocked => {
            state.log(
                Level::Debug,
                "api-easter-egg-locked",
                Fields::new().str("path", &path).str("method", &method),
            );
            api::easter_egg_locked()
        }
        api::ApiOutcome::MethodNotAllowed(body) => {
            state.log(
                Level::Debug,
                "api-method-not-allowed",
                Fields::new().str("path", &path).str("method", &method),
            );
            api::send_json(body, StatusCode::METHOD_NOT_ALLOWED)
        }
        api::ApiOutcome::NotImplemented => {
            // 先让已搬移的 handler 认领；不认领才回 501。
            if let Some(response) = handlers::dispatch(&state, req).await {
                return response;
            }
            state.log(
                Level::Debug,
                "api-not-implemented",
                Fields::new().str("path", &path).str("method", &method),
            );
            api::not_implemented(&path, &method)
        }
    };
    response
}

async fn internal_ping(State(state): State<AppState>) -> Response {
    Json(json!({ "ok": true, "port": state.port })).into_response()
}

/// 静态资源：条件请求 + ETag + 304。
///
/// 语义逐条对齐 `server/static-assets.js`：弱 ETag（size + 毫秒 mtime）、
/// `Cache-Control: no-cache`（"用之前必须验证"，不是"不要缓存"）、未命中时 404 + `Not Found`。
async fn static_handler(State(state): State<AppState>, req: Request) -> Response {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return (StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed").into_response();
    }

    let url_path = req.uri().path();
    let target = if url_path == "/favicon.ico" {
        match &state.favicon {
            Some(path) => path.clone(),
            None => return not_found(),
        }
    } else {
        // `resolve` 只做路径拼接与穿越拦截，是否真实存在由下面的 stat 判定。
        let Some(path) = static_assets::resolve(&state.public_dir, url_path) else {
            return not_found();
        };
        path
    };

    serve_file(&target, req.method() == Method::HEAD, req.headers()).await
}

fn not_found() -> Response {
    let mut res = (StatusCode::NOT_FOUND, "Not Found").into_response();
    // 与 JS 一致：404 也带 no-cache，免得代理把"暂时没有"缓存成"永远没有"。
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

async fn serve_file(
    file_path: &Path,
    head_only: bool,
    headers: &axum::http::HeaderMap,
) -> Response {
    // 用 std::fs 而不是 tokio::fs：这里读的是本机小文件（最大 ~19 MB 的字体/词表），
    // 丢进 spawn_blocking 反而多一次调度；真要放大会换成 tokio::fs。
    let stat = tokio::task::spawn_blocking({
        let path = file_path.to_path_buf();
        move || std::fs::metadata(&path)
    })
    .await
    .ok()
    .and_then(Result::ok);

    let Some(stat) = stat.filter(|s| s.is_file()) else {
        return not_found();
    };

    // 用整数算毫秒，不走浮点：`as_secs_f64() * 1000.0` 在"刚好是整毫秒"的时刻可能算成
    // x-ε，floor 之后差 1，就会凭空换掉 ETag（表现是有一次多余的 200，之后自愈）。
    // `subsec_millis()` 本身就是截断，与 JS 的 Math.floor 同义。
    let mtime_ms = stat
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs() * 1000 + u64::from(d.subsec_millis())) as f64)
        .unwrap_or(0.0);
    let etag = static_assets::etag_for(stat.len(), mtime_ms);

    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok());
    if static_assets::etag_matches(if_none_match, &etag) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        let h = res.headers_mut();
        h.insert(header::ETAG, HeaderValue::from_str(&etag).unwrap());
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        return res;
    }

    let body = if head_only {
        Vec::new()
    } else {
        match tokio::task::spawn_blocking({
            let path = file_path.to_path_buf();
            move || std::fs::read(&path)
        })
        .await
        {
            Ok(Ok(data)) => data,
            _ => return not_found(),
        }
    };

    let mut res = body.into_response();
    *res.status_mut() = StatusCode::OK;
    let h = res.headers_mut();
    // 必须按**解析后的文件名**取类型，不能按 URL：`/` 对应的实体是 `index.html`，
    // 按 URL 取会得到 "text/plain"（原实现同样是 `path.extname(filePath)`）。
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(static_assets::mime_for_path(&file_path.to_string_lossy())),
    );
    // HEAD 的 Content-Length 必须报实体长度，不能是 0。
    h.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&stat.len().to_string()).unwrap(),
    );
    h.insert(header::ETAG, HeaderValue::from_str(&etag).unwrap());
    if let Ok(system_time) = stat.modified() {
        if let Ok(value) = HeaderValue::from_str(&httpdate(system_time)) {
            h.insert(header::LAST_MODIFIED, value);
        }
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

/// `Date.prototype.toUTCString()` 的等价格式（IMF-fixdate）。
///
/// 自己拼而不额外引 `httpdate` 依赖：这里只有一处用法，格式固定。
fn httpdate(t: std::time::SystemTime) -> String {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);

    // 民用历反算（Howard Hinnant 的 civil_from_days）
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };

    const WD: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MO: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        WD[days.rem_euclid(7) as usize],
        d,
        MO[(mo - 1) as usize],
        y,
        h,
        m,
        s
    )
}

/// 前置守卫：Host 必须是本机回环，跨站请求一律拒，`/internal/*` 还要 token。
///
/// 这三条在 Electron 版里靠"只有自家窗口会访问"隐式成立；换成 WebView2 + 本地 HTTP 后
/// 任何本机网页都能敲这个端口，所以必须显式挡住。
async fn guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let port = state.port;
    // 记路径不记整条 URL：query 里可能带 token，而脱敏只拦得住"看得出来的"。
    let path = req.uri().path().to_string();

    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|host| {
            let host = host.to_ascii_lowercase();
            host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
        })
        .unwrap_or(false);
    if !host_ok {
        state.log(
            Level::Warn,
            "guard-rejected",
            Fields::new().str("reason", "bad-host").str("path", &path),
        );
        return (StatusCode::FORBIDDEN, "bad host").into_response();
    }

    if let Some(site) = req
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
    {
        if site.eq_ignore_ascii_case("cross-site") {
            state.log(
                Level::Warn,
                "guard-rejected",
                Fields::new().str("reason", "cross-site").str("path", &path),
            );
            return (StatusCode::FORBIDDEN, "cross-site blocked").into_response();
        }
    }

    if req.uri().path().starts_with("/internal/") {
        let token_ok = req
            .headers()
            .get("x-mineradio-token")
            .and_then(|v| v.to_str().ok())
            .map(|got| constant_time_eq(got.as_bytes(), state.token.as_bytes()))
            .unwrap_or(false);
        if !token_ok {
            state.log(
                Level::Warn,
                "guard-rejected",
                Fields::new().str("reason", "bad-token").str("path", &path),
            );
            return (StatusCode::FORBIDDEN, "bad token").into_response();
        }
    }

    next.run(req).await
}

/// 定时比较，避免 token 被逐字节试探出前缀。
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 给调用方的默认静态目录：仓库里的 `public/`。
pub fn default_public_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("public")
}

#[cfg(test)]
mod tests {
    use super::*;
    use mineradio_log::Scope;
    use std::io::Write as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 自带一个极小的 HTTP/1.1 客户端：只为验证"服务真的按预期回话"，
    /// 不引 reqwest —— 那会给这个本应很轻的 crate 拖进一整套 TLS 依赖。
    /// 返回 (状态码, 头, 体)；头按小写 key 存。
    async fn request(
        port: u16,
        host: &str,
        path: &str,
        extra: &[(&str, &str)],
    ) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let method = if extra.iter().any(|(k, _)| *k == ":head") {
            "HEAD"
        } else {
            "GET"
        };
        request_method(port, host, method, path, extra).await
    }

    /// 同上，但显式指定方法（`/api` 的方式守卫要发 POST / PUT 之外的东西才测得到）。
    /// 把一段完整的请求头（已含空行）与可选 body 发出去，读回整个响应。
    async fn raw_exchange(
        port: u16,
        head: &str,
        body: &[u8],
    ) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        stream.write_all(head.as_bytes()).await.unwrap();
        if !body.is_empty() {
            stream.write_all(body).await.unwrap();
        }

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("响应里没有空行");
        let head_text = String::from_utf8_lossy(&raw[..split]).to_string();
        let body = raw[split + 4..].to_vec();
        let mut lines = head_text.lines();
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        let headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        (status, headers, body)
    }

    async fn request_method(
        port: u16,
        host: &str,
        method: &str,
        path: &str,
        extra: &[(&str, &str)],
    ) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
        for (k, v) in extra {
            if *k == ":head" {
                continue;
            }
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        raw_exchange(port, &head, &[]).await
    }

    /// 带 body 的请求（目前只有 `/api/beatmap/cache` 的 POST 用得上）。
    async fn request_body(
        port: u16,
        host: &str,
        method: &str,
        path: &str,
        body: &str,
    ) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        raw_exchange(port, &head, body.as_bytes()).await
    }

    fn header_of(headers: &[(String, String)], name: &str) -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }

    /// 每个用例独占一个临时目录，避免并行跑测试时互相踩。
    fn fixture_dir() -> PathBuf {
        fixture_dir_in(std::env::temp_dir())
    }

    /// 同 [`fixture_dir`]，但尽量避开系统盘。
    ///
    /// beatmap 缓存有「不落 C 盘」策略（`BEAT_CACHE_ON_C_DRIVE_DISABLED`），
    /// 而 CI runner 的 `TEMP` 就在 C:。优先 `MINERADIO_TEST_TMP`，其次 `D:\`，最后回退。
    fn fixture_dir_on_non_system_drive() -> PathBuf {
        let temp = std::env::temp_dir();
        let on_system_drive = temp
            .to_string_lossy()
            .to_ascii_lowercase()
            .starts_with("c:");
        let base = match std::env::var("MINERADIO_TEST_TMP") {
            Ok(raw) if !raw.trim().is_empty() => PathBuf::from(raw),
            _ if on_system_drive && Path::new("D:\\").exists() => {
                PathBuf::from("D:\\mineradio-test-tmp")
            }
            _ => temp,
        };
        fixture_dir_in(base)
    }

    fn fixture_dir_in(base: PathBuf) -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let dir = base.join(format!(
            "mineradio-server-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(dir.join("js")).unwrap();
        let mut f = std::fs::File::create(dir.join("index.html")).unwrap();
        f.write_all(b"<html>MINERADIO-FIXTURE</html>").unwrap();
        let mut f = std::fs::File::create(dir.join("js").join("main.js")).unwrap();
        f.write_all(b"console.log(1);").unwrap();
        dir
    }

    #[tokio::test]
    async fn logs_lifecycle_and_guard_rejections_into_app_scope() {
        let dir = fixture_dir();
        let log_dir = dir.join("logs");
        let logger = Arc::new(Logger::for_scope(Scope::App, &log_dir));
        let handle = start_with_logger(dir.clone(), Some(logger.clone()))
            .await
            .unwrap();
        let port = handle.addr.port();

        // 一次合法的 + 一次被 Host 守卫拒绝的
        let (status, _, _) = request(port, &format!("127.0.0.1:{port}"), "/", &[]).await;
        assert_eq!(status, 200);
        let (status, _, _) = request(port, "evil.example:1234", "/", &[]).await;
        assert_eq!(status, 403);

        handle.shutdown().await;

        let text = std::fs::read_to_string(log_dir.join("app.log")).unwrap();
        assert!(text.contains("\"event\":\"server-start\""), "{text}");
        assert!(text.contains("\"event\":\"guard-rejected\""), "{text}");
        assert!(text.contains("\"reason\":\"bad-host\""), "{text}");
        assert!(text.contains("\"event\":\"server-stop\""), "{text}");
        // 静态请求不该产生日志（首屏几十条，提成 info 会把文件刷满）
        assert!(!text.contains("static"), "{text}");
        assert_eq!(text.lines().count(), 3, "只应有三条：{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn constant_time_eq_matches_normal_equality() {
        assert!(constant_time_eq(b"abc123", b"abc123"));
        assert!(!constant_time_eq(b"abc123", b"abc124"));
        assert!(!constant_time_eq(b"abc", b"abc123"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn httpdate_renders_imf_fixdate() {
        // 1700000000 = 2023-11-14T22:13:20Z
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        assert_eq!(httpdate(t), "Tue, 14 Nov 2023 22:13:20 GMT");
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(0);
        assert_eq!(httpdate(t), "Thu, 01 Jan 1970 00:00:00 GMT");
    }

    #[tokio::test]
    async fn serves_index_and_stubs_api() {
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();

        let (status, _, body) = request(port, &format!("127.0.0.1:{port}"), "/", &[]).await;
        assert_eq!(status, 200, "首页应 200");
        assert!(
            String::from_utf8_lossy(&body).contains("MINERADIO-FIXTURE"),
            "首页内容不对"
        );

        // /api/cuefield/transition 现在是真的编排；空体缺 fromKey/toKey → 400。
        let host = format!("127.0.0.1:{port}");
        let (status, _, body) =
            request_body(port, &host, "POST", "/api/cuefield/transition", "").await;
        assert_eq!(status, 400, "缺缓存键应 400");
        assert!(
            String::from_utf8_lossy(&body).contains("CUEFIELD_CACHE_KEYS_REQUIRED"),
            "错误码不对：{}",
            String::from_utf8_lossy(&body)
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/cuefield/transition`：缓存缺失、键缺失、方法守卫。
    ///
    /// 缓存目录钉在空临时目录，所以两个 key 齐全时必然是 miss：编排层抛
    /// `BEATMAP_CACHE_MISS:<key>`，路由按 JS 的 `err.code` 只回 `BEATMAP_CACHE_MISS`。
    #[tokio::test]
    async fn cuefield_transition_route_reports_cache_misses() {
        let dir = fixture_dir();
        let handle = start_with_beat_cache(dir.clone(), dir.join("beatmaps"))
            .await
            .unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 缺 fromKey/toKey：编排层先拒（与 JS 的 CUEFIELD_CACHE_KEYS_REQUIRED 一致）。
        let (status, _, body) =
            request_body(port, &host, "POST", "/api/cuefield/transition", "").await;
        assert_eq!(status, 400, "缺键应 400");
        assert!(
            String::from_utf8_lossy(&body).contains("CUEFIELD_CACHE_KEYS_REQUIRED"),
            "错误码不对：{}",
            String::from_utf8_lossy(&body)
        );

        // 2) 键齐全但缓存空：BEATMAP_CACHE_MISS（key 只留在 message 里，不进应答）。
        let payload = r#"{"fromKey":"from-a","toKey":"to-b","exitBias":"early","maxEntryTime":999,"recentRecipes":[1,2,3]}"#;
        let (status, _, body) =
            request_body(port, &host, "POST", "/api/cuefield/transition", payload).await;
        assert_eq!(status, 400, "缓存缺失应 400");
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("\"ok\":false"), "{text}");
        assert!(text.contains("BEATMAP_CACHE_MISS"), "{text}");
        assert!(!text.contains("from-a"), "缓存 key 不应回给前端：{text}");

        // 3) GET 先被方法守卫拦下（405 body 由路由表提供）。
        let (status, _, body) =
            request_method(port, &host, "GET", "/api/cuefield/transition", &[]).await;
        assert_eq!(status, 405, "GET 应 405");
        assert!(String::from_utf8_lossy(&body).contains("METHOD_NOT_ALLOWED"));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn static_sends_js_mime_and_weak_etag_then_304() {
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, headers, body) = request(port, &host, "/js/main.js", &[]).await;
        assert_eq!(status, 200);
        assert_eq!(
            header_of(&headers, "content-type").as_deref(),
            Some("application/javascript"),
            "`.js` 必须是 application/javascript（与 Electron 版一致）"
        );
        assert_eq!(
            header_of(&headers, "cache-control").as_deref(),
            Some("no-cache")
        );
        let etag = header_of(&headers, "etag").expect("应带 ETag");
        assert!(etag.starts_with("W/\""), "ETag 应为弱标记：{etag}");
        assert_eq!(
            header_of(&headers, "content-length").as_deref(),
            Some(body.len().to_string().as_str())
        );
        assert!(
            header_of(&headers, "last-modified").is_some(),
            "应带 Last-Modified"
        );

        // 拿回同一个 ETag 再请求 → 304 且无体
        let (status, headers, body) =
            request(port, &host, "/js/main.js", &[("if-none-match", &etag)]).await;
        assert_eq!(status, 304, "ETag 命中应 304");
        assert_eq!(header_of(&headers, "etag").as_deref(), Some(etag.as_str()));
        assert!(body.is_empty(), "304 不能带实体");

        // 列表形式的 If-None-Match 也要命中
        let list = format!("W/\"deadbeef-1\", {etag}");
        let (status, _, _) = request(port, &host, "/js/main.js", &[("if-none-match", &list)]).await;
        assert_eq!(status, 304, "逗号列表里的 ETag 也要命中");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn head_has_length_but_no_body() {
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();

        let (status, headers, body) = request(
            port,
            &format!("127.0.0.1:{port}"),
            "/index.html",
            &[(":head", "")],
        )
        .await;
        assert_eq!(status, 200);
        assert!(body.is_empty(), "HEAD 不应带实体");
        assert_eq!(
            header_of(&headers, "content-length").as_deref(),
            Some("<html>MINERADIO-FIXTURE</html>".len().to_string().as_str()),
            "HEAD 的 Content-Length 必须是实体长度"
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rejects_bad_host_and_guards_internal_token() {
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let good_host = format!("127.0.0.1:{port}");

        let (status, _, _) = request(port, &good_host, "/", &[]).await;
        assert_eq!(status, 200);

        // 换 Host：本机网页想借 DNS rebinding 打进来时挡在门口
        let (status, _, _) = request(port, "evil.example:1234", "/", &[]).await;
        assert_eq!(status, 403, "Host 不符应 403");

        // 跨站请求
        let (status, _, _) = request(
            port,
            &good_host,
            "/api/search",
            &[("sec-fetch-site", "cross-site")],
        )
        .await;
        assert_eq!(status, 403, "跨站请求应 403");

        // /internal 必须带 token
        let (status, _, _) = request(port, &good_host, "/internal/ping", &[]).await;
        assert_eq!(status, 403, "无 token 应 403");
        let (status, _, body) = request(
            port,
            &good_host,
            "/internal/ping",
            &[("x-mineradio-token", &handle.token)],
        )
        .await;
        assert_eq!(status, 200, "带 token 应 200");
        assert!(String::from_utf8_lossy(&body).contains("\"ok\":true"));
        let (status, _, _) = request(
            port,
            &good_host,
            "/internal/ping",
            &[("x-mineradio-token", "wrong")],
        )
        .await;
        assert_eq!(status, 403, "错 token 应 403");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn api_method_guard_returns_the_route_specific_405() {
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 125 条里只有 14 条校验方法，且全是 POST。这条的应答体是 `{accepted, error}`。
        let (status, headers, body) =
            request_method(port, &host, "GET", "/api/listen/report", &[]).await;
        assert_eq!(status, 405, "GET 打只收 POST 的路由应 405");
        assert_eq!(
            String::from_utf8_lossy(&body),
            r#"{"accepted":false,"error":"METHOD_NOT_ALLOWED"}"#
        );
        // sendJSON 的五个头一个都不能少（前端靠 content-type 走 res.json()）
        assert_eq!(
            header_of(&headers, "content-type").as_deref(),
            Some("application/json; charset=utf-8")
        );
        assert_eq!(
            header_of(&headers, "access-control-allow-origin").as_deref(),
            Some("*")
        );
        assert_eq!(
            header_of(&headers, "cache-control").as_deref(),
            Some("no-store, no-cache, must-revalidate, proxy-revalidate")
        );

        // 同一类分支的另一种形状：qishui 用 reason 而不是 error
        let (status, _, body) =
            request_method(port, &host, "PUT", "/api/qishui/signature/revoke", &[]).await;
        assert_eq!(status, 405);
        assert_eq!(
            String::from_utf8_lossy(&body),
            r#"{"provider":"qishui","ok":false,"reason":"method_not_allowed"}"#
        );

        // 方法对了就往下走到 handler：空体是「不满足上报条件」，200 + accepted:false
        // （与 JS 的 `validateListenReport({})` 一致），不再是 501 桩。
        let (status, _, body) =
            request_method(port, &host, "POST", "/api/listen/report", &[]).await;
        assert_eq!(status, 200);
        assert!(
            String::from_utf8_lossy(&body).contains("\"reason\":\"LISTEN_REPORT_NOT_ELIGIBLE\"")
        );

        // 没有守卫的路由 GET / POST 通吃，都往下走：酷狗歌词缺 hash → 400（不再是 501 桩）
        let (status, _, body) = request_method(port, &host, "POST", "/api/kugou/lyric", &[]).await;
        assert_eq!(status, 400, "没有方法守卫的路由 POST 也该往下走");
        assert!(
            String::from_utf8_lossy(&body).contains("Missing Kugou hash"),
            "{}",
            String::from_utf8_lossy(&body)
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unknown_api_path_is_a_static_404() {
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // JS 里未登记的 /api 路径会掉到静态分支，最终是纯文本 404 —— 不是 JSON 501。
        let (status, headers, body) = request(port, &host, "/api/does-not-exist", &[]).await;
        assert_eq!(status, 404);
        assert_eq!(String::from_utf8_lossy(&body), "Not Found");
        assert_eq!(
            header_of(&headers, "cache-control").as_deref(),
            Some("no-cache")
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn login_easter_egg_gate_locks_the_login_routes() {
        let dir = fixture_dir();
        let version = mineradio_core::api_routes::LOGIN_EASTER_EGG_GATE_VERSION;
        let gate_file = dir.join("gate.json");

        // 1) 门文件里四个条件全对 → 放行，登录路由走到真 handler
        std::fs::write(
            &gate_file,
            format!(
                r#"{{"gateVersion":"{version}","cookieResetVersion":"{version}","resetComplete":true,"unlocked":true}}"#
            ),
        )
        .unwrap();
        let handle = start_with_gate(dir.clone(), Some(gate_file.clone()), version)
            .await
            .unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");
        // 用 QQ 那条：它已经接了真 handler，空请求体应当落到 `INVALID_QQ_COOKIE` 的 400。
        let (status, _, body) = request(port, &host, "/api/qq/login/cookie", &[]).await;
        assert_eq!(status, 400, "解锁后应走到 handler");
        assert!(
            String::from_utf8_lossy(&body).contains("\"error\":\"INVALID_QQ_COOKIE\""),
            "{}",
            String::from_utf8_lossy(&body)
        );

        // 2) `unlocked` 变 false → 423
        std::fs::write(
            &gate_file,
            format!(
                r#"{{"gateVersion":"{version}","cookieResetVersion":"{version}","resetComplete":true,"unlocked":false}}"#
            ),
        )
        .unwrap();
        let (status, headers, body) = request(port, &host, "/api/qq/login/cookie", &[]).await;
        assert_eq!(status, 423, "未解锁应 423");
        let body = String::from_utf8_lossy(&body);
        assert!(
            body.contains("\"error\":\"LOGIN_EASTER_EGG_LOCKED\""),
            "{body}"
        );
        assert!(body.contains("\"unlocked\":false"), "{body}");
        assert_eq!(
            header_of(&headers, "content-type").as_deref(),
            Some("application/json; charset=utf-8")
        );

        // 3) 不受保护的路由不看门（POST 才过方法守卫，GET 是 405）
        let (status, _, _) =
            request_method(port, &host, "POST", "/api/cuefield/transition", &[]).await;
        assert_eq!(
            status, 400,
            "门只管 8 条登录路由（这条走到真 handler，缺键 400）"
        );

        handle.shutdown().await;

        // 4) 门文件读不出来 → 恒拒绝（JS 的 `catch => false`）
        let handle = start_with_gate(dir.clone(), Some(dir.join("missing.json")), version)
            .await
            .unwrap();
        let port = handle.addr.port();
        let (status, _, _) = request(
            port,
            &format!("127.0.0.1:{port}"),
            "/api/qq/login/cookie",
            &[],
        )
        .await;
        assert_eq!(status, 423, "门文件缺失应拒绝");
        handle.shutdown().await;

        // 5) 未配置门文件 → 恒放行（浏览器里直跑服务时的正常状态）
        let handle = start_with_gate(dir.clone(), None, version).await.unwrap();
        let port = handle.addr.port();
        let (status, _, _) = request(
            port,
            &format!("127.0.0.1:{port}"),
            "/api/qq/login/cookie",
            &[],
        )
        .await;
        assert_eq!(status, 400, "未配置门应放行（空体 → INVALID_QQ_COOKIE）");
        handle.shutdown().await;

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/qq/login/cookie`：两种 400 形状 + `status` 在没 cookie 时**一次都不出网**。
    ///
    /// 成功路径（落盘 + 资料 + VIP）由 `mineradio-core` 的 29 条回放钉着，
    /// 这里只验接线：路由认得请求体、判定分支对、`status` 读的是 `.qq-cookie`。
    #[tokio::test]
    async fn qq_login_routes_wire_the_cookie_file() {
        let (root, dir) = isolated_public_dir("mineradio-qq-login-route");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 只有 uin：缺播放票据，`partial: false`
        let payload = br#"{"cookie":"uin=123456789"}"#;
        let head = format!(
            "POST /api/qq/login/cookie HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let (status, _, body) = raw_exchange(port, &head, payload).await;
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body)["error"],
            serde_json::json!("INVALID_QQ_COOKIE")
        );
        assert!(!root.join(".qq-cookie").exists(), "校验失败不该落盘");

        // 2) uin + p_skey：账号同步完成但播放票据没生成，`partial: true`
        let payload = br#"{"cookie":"p_uin=123456789; p_skey=P"}"#;
        let head = format!(
            "POST /api/qq/login/cookie HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let (status, _, body) = raw_exchange(port, &head, payload).await;
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(
            value["error"],
            serde_json::json!("QQ_PLAYBACK_AUTH_INCOMPLETE")
        );
        assert_eq!(value["partial"], serde_json::json!(true));

        // 3) 没有 `.qq-cookie` 时 status 必须立刻回 `hasCookie: false`（不出网、不超时）
        let (status, _, body) = request(port, &host, "/api/qq/login/status", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["hasCookie"], serde_json::json!(false));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/qq/logout`：清空 `.qq-cookie`（JS 的 `saveQQCookie('')`）。
    #[tokio::test]
    async fn qq_logout_clears_the_cookie_file() {
        let (root, dir) = isolated_public_dir("mineradio-qq-logout");
        std::fs::write(root.join(".qq-cookie"), "uin=123; qm_keyst=K").unwrap();
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/qq/logout", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(true));
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(
            std::fs::read_to_string(root.join(".qq-cookie")).unwrap(),
            ""
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// QQ 曲库四条路由：没有 cookie 时的三个早退分支 + 缺 mid 的 400。
    ///
    /// 成功路径（三路并发、分页、喜欢卡、歌手/专辑映射）由 `mineradio-core` 的
    /// 22 条回放钉着；这里只验接线：登录态读取、id 别名、参数夹取、错误体形状。
    #[tokio::test]
    async fn qq_catalog_routes_early_return_without_cookie() {
        let (root, dir) = isolated_public_dir("mineradio-qq-catalog-route");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 没登录：自建/收藏/喜欢三路都不发出，直接空列表
        let (status, _, body) = request(port, &host, "/api/qq/user/playlists", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["provider"], serde_json::json!("qq"));
        assert_eq!(value["playlists"], serde_json::json!([]));

        // 2) 没登录：歌单曲目也直接空列表（`id` 别名 `disstid` 同一条）
        for path in [
            "/api/qq/playlist/tracks?id=111",
            "/api/qq/playlist/tracks?disstid=111",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            assert_eq!(status, 200, "{path} {}", String::from_utf8_lossy(&body));
            let value = parse_body(&body);
            assert_eq!(value["loggedIn"], serde_json::json!(false));
            assert_eq!(value["tracks"], serde_json::json!([]));
        }

        // 3) 缺 mid：400 + 该路由自己的错误体（album 的两个别名都空才算缺）
        let (status, _, body) = request(port, &host, "/api/qq/artist/detail", &[]).await;
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["error"], serde_json::json!("MISSING_SINGER_MID"));
        assert_eq!(value["artist"], serde_json::Value::Null);
        assert_eq!(value["songs"], serde_json::json!([]));

        let (status, _, body) = request(port, &host, "/api/qq/album/detail", &[]).await;
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["error"], serde_json::json!("MISSING_ALBUM_MID"));
        assert_eq!(value["album"], serde_json::Value::Null);

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/qq/song/url`、`/api/qq/lyric`、`/api/qq/song/comments`：接线 + 参数缺失分支。
    ///
    /// 成功路径（vkey、探测、musicu/老接口歌词、评论分页）由 `mineradio-core` 的
    /// 12 条回放钉着；这里只验路由认得这三个 URL、缺参时**不发出请求**就回自己的错误体。
    #[tokio::test]
    async fn qq_playback_routes_early_return_without_params() {
        let (root, dir) = isolated_public_dir("mineradio-qq-playback-route");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 缺 mid/id：JS 的 `handleQQSongUrl` 直接回 `MISSING_MID`（200，不是 400）
        let (status, _, body) = request(port, &host, "/api/qq/song/url", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("qq"));
        assert_eq!(value["url"], serde_json::json!(""));
        assert_eq!(value["error"], serde_json::json!("MISSING_MID"));

        // 2) mid 与 id 都空：路由层 400
        let (status, _, body) = request(port, &host, "/api/qq/lyric", &[]).await;
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(
            value["error"],
            serde_json::json!("Missing QQ song mid or id")
        );
        assert_eq!(value["lyric"], serde_json::json!(""));

        // 3) 评论缺 id/mid：JS 回 `Missing QQ song id` + 空列表（200）
        let (status, _, body) = request(port, &host, "/api/qq/song/comments", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["error"], serde_json::json!("Missing QQ song id"));
        assert_eq!(value["comments"], serde_json::json!([]));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/kugou/login/*`：接线 + 两种放行语义。
    ///
    /// 成功路径（六条探头、web roleinfo、歌单补昵称）由 `mineradio-core` 的 11 条
    /// 回放钉着；这里只验路由认得请求体、400 的判定分支对、`status` 读的是
    /// `.kugou-cookie`。
    #[tokio::test]
    async fn kugou_login_routes_wire_the_cookie_file() {
        let (root, dir) = isolated_public_dir("mineradio-kugou-login-route");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 既没登录也没 kg_mid → 400，且不该落盘
        let payload = br#"{"cookie":"theme=dark"}"#;
        let head = format!(
            "POST /api/kugou/login/cookie HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let (status, _, body) = raw_exchange(port, &head, payload).await;
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body)["error"],
            serde_json::json!("INVALID_KUGOU_COOKIE")
        );
        assert!(!root.join(".kugou-cookie").exists(), "校验失败不该落盘");

        // 2) 只有 kg_mid 也算放行（游客态设备 id），落盘且 `partial: false`
        let payload = br#"{"cookie":"kg_mid=abcdef0123456789abcdef0123456789"}"#;
        let head = format!(
            "POST /api/kugou/login/cookie HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let (status, _, body) = raw_exchange(port, &head, payload).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["saved"], serde_json::json!(true));
        assert_eq!(value["partial"], serde_json::json!(false));
        assert_eq!(
            std::fs::read_to_string(root.join(".kugou-cookie")).unwrap(),
            "kg_mid=abcdef0123456789abcdef0123456789"
        );

        // 3) status 读的是刚落的盘（不出网：没登录就不会打任何上游）
        let (status, _, body) = request(port, &host, "/api/kugou/login/status", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["hasCookie"], serde_json::json!(true));
        assert_eq!(value["loggedIn"], serde_json::json!(false));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/kugou/logout`、`/api/kugou/user/playlists`、`/api/kugou/playlist/tracks`：接线 + 无 cookie 早退。
    ///
    /// 登录成功的完整路径由 `kugou-library` 的 12 条回放钉着；这里只验路由认得参数、
    /// `logout` 真的把 `.kugou-cookie` 清空、无登录时两读都直接回 `KUGOU_AUTH_REQUIRED`。
    #[tokio::test]
    async fn kugou_library_routes_early_return_without_cookie() {
        let (root, dir) = isolated_public_dir("mineradio-kugou-library-route");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 未登录：我的歌单直接回 `KUGOU_AUTH_REQUIRED`，不发任何网关请求
        let (status, _, body) = request(port, &host, "/api/kugou/user/playlists", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("kugou"));
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("KUGOU_AUTH_REQUIRED"));
        assert_eq!(value["playlists"], serde_json::json!([]));

        // 2) 未登录：歌单曲目同一条早退（别名 `global_collection_id` 也认）
        for path in [
            "/api/kugou/playlist/tracks?id=collection_1_2_1000_4",
            "/api/kugou/playlist/tracks?global_collection_id=1000",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            assert_eq!(status, 200, "{path} {}", String::from_utf8_lossy(&body));
            let value = parse_body(&body);
            assert_eq!(value["provider"], serde_json::json!("kugou"));
            assert_eq!(value["error"], serde_json::json!("KUGOU_AUTH_REQUIRED"));
            assert_eq!(value["tracks"], serde_json::json!([]));
        }

        // 3) logout：写空 cookie 文件（JS `saveKugouCookie('')`）并回 ok
        std::fs::write(root.join(".kugou-cookie"), "userid=1; token=t").unwrap();
        let (status, _, body) = request(port, &host, "/api/kugou/logout", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("kugou"));
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["ok"], serde_json::json!(true));
        assert!(std::fs::read_to_string(root.join(".kugou-cookie"))
            .unwrap()
            .trim()
            .is_empty());

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/kugou/{recommendations,song/like/check,song/like,playlist/add-song}`：
    /// 未登录时这四条都**不出网**：两条查询回 200 + `KUGOU_AUTH_REQUIRED`，
    /// 两条写操作在 JS 里是 **401**。
    #[tokio::test]
    async fn kugou_social_routes_early_return_without_cookie() {
        let (root, dir) = isolated_public_dir("mineradio-kugou-social");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 猜你喜欢：未登录 200，`KUGOU_AUTH_REQUIRED`，`songs` 是空数组。
        let (status, _, body) = request(port, &host, "/api/kugou/recommendations", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("kugou"));
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("KUGOU_AUTH_REQUIRED"));
        assert_eq!(value["songs"], serde_json::json!([]));

        // 2) 喜欢状态：同上，`liked` 是空对象。
        let (status, _, body) = request(
            port,
            &host,
            "/api/kugou/song/like/check?hashes=aaa,bbb",
            &[],
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("kugou"));
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("KUGOU_AUTH_REQUIRED"));
        assert_eq!(value["liked"], serde_json::json!({}));

        // 3) 喜欢 / 加歌：写操作，未登录是 **401**（不是 200）。
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/kugou/song/like",
            r#"{"song":{"hash":"aaa","name":"A"},"like":true}"#,
        )
        .await;
        assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("kugou"));
        assert_eq!(value["success"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("KUGOU_AUTH_REQUIRED"));

        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/kugou/playlist/add-song",
            r#"{"pid":"123","song":{"hash":"aaa","name":"A"}}"#,
        )
        .await;
        assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("kugou"));
        assert_eq!(value["error"], serde_json::json!("KUGOU_AUTH_REQUIRED"));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/kugou/lyric`：缺 hash 的 400 判定（成功路径由 8 条回放钉着）。
    #[tokio::test]
    async fn kugou_song_url_route_returns_payload_for_guest() {
        let (root, dir) = isolated_public_dir("mineradio-kugou-song-url-route");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 没 hash：JS 的路由把它当普通 payload 回 200（不是 4xx/5xx）。
        let (status, _, body) = request(port, &host, "/api/kugou/song/url", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("kugou"));
        assert_eq!(value["url"], serde_json::json!(""));
        assert_eq!(value["playable"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("MISSING_HASH"));

        // 酷狗一族在 JS 里没有方式守卫（守卫表 `guard: None`），POST 也直接进 handler。
        let (status, _, body) =
            request_method(port, &host, "POST", "/api/kugou/song/url", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body)["error"],
            serde_json::json!("MISSING_HASH")
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn qishui_library_routes_return_logged_out_payloads() {
        let (root, dir) = isolated_public_dir("mineradio-qishui-library-routes");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 没 cookie：不碰上游，直接回本地空壳（JS 的 early return 分支）。
        let (status, _, body) = request(port, &host, "/api/qishui/user/playlists", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("qishui"));
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert!(value["playlists"]
            .as_array()
            .is_some_and(|items| items.is_empty()));

        let (status, _, body) = request(
            port,
            &host,
            "/api/qishui/playlist/tracks?id=qishui-liked",
            &[],
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("qishui"));
        assert!(value["tracks"]
            .as_array()
            .is_some_and(|items| items.is_empty()));

        // 无 id：路由层回落到 `qishui-feed`。
        let (status, _, body) = request(port, &host, "/api/qishui/playlist/tracks", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        assert_eq!(parse_body(&body)["provider"], serde_json::json!("qishui"));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn qishui_extra_routes_return_local_payloads_without_cookie() {
        let (root, dir) = isolated_public_dir("mineradio-qishui-extra-routes");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 空关键词：JS 在发上游之前就返回（`if (!String(keywords || '').trim())`）。
        let (status, _, body) = request(port, &host, "/api/qishui/search", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("qishui"));
        assert!(value["songs"]
            .as_array()
            .is_some_and(|items| items.is_empty()));

        // 缺 id 的播放/歌词都由核心本地拒绝，不碰上游。
        let (status, _, body) = request(port, &host, "/api/qishui/song/url", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["playable"], serde_json::json!(false));
        assert_eq!(value["reason"], serde_json::json!("missing_id"));

        let (status, _, body) = request(port, &host, "/api/qishui/lyric", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["source"], serde_json::json!("none"));
        assert_eq!(value["error"], serde_json::json!("Missing Qishui id"));

        // 没 cookie 读评论：`handleQishuiComments` 直接回 COOKIE_REQUIRED。
        let (status, _, body) = request(
            port,
            &host,
            "/api/qishui/song/comments?trackId=track-1",
            &[],
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("QISHUI_COOKIE_REQUIRED"));

        // 写操作由路由表 guard 拦住：GET 回 405，方法检查不花钱。
        let (status, _, _) = request(port, &host, "/api/qishui/song/like", &[]).await;
        assert_eq!(status, 405);

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn kugou_lyric_route_rejects_missing_hash() {
        let (root, dir) = isolated_public_dir("mineradio-kugou-lyric-route");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        for path in [
            "/api/kugou/lyric",
            "/api/kugou/lyric?hash=",
            "/api/kugou/lyric?id=",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            assert_eq!(status, 400, "{path} {}", String::from_utf8_lossy(&body));
            let value = parse_body(&body);
            assert_eq!(value["provider"], serde_json::json!("kugou"));
            assert_eq!(value["error"], serde_json::json!("Missing Kugou hash"));
            assert_eq!(value["lyric"], serde_json::json!(""));
        }

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/qishui/*` 的四条：状态、登录状态、登出、签名桥状态。
    ///
    /// 这些都不出网（`signatureBridge` 是纯本机探测），所以能整条在测试里跑完。
    /// 汽水的**扫码登录**（`/api/qishui/login/qrcode` / `check`）要 WebView2 宿主，
    /// 不在这一层，仍是 501 桩。
    #[tokio::test]
    async fn qishui_status_and_logout_read_the_cookie_file() {
        let (root, dir) = isolated_public_dir("mineradio-qishui-status");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 没有 cookie：未登录，但公开搜索默认开着（`QISHUI_PUBLIC_ENABLED` 未设）
        let (status, _, body) = request(port, &host, "/api/qishui/status", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("qishui"));
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["webSession"], serde_json::json!(false));
        assert_eq!(value["cookieReady"], serde_json::json!(false));

        // 2) 塞一份 passport cookie：两条 status 路由看到的是同一个文件
        std::fs::write(root.join(".qishui-cookie"), "sessionid=abc; uid_tt=u123456").unwrap();
        let (status, _, body) = request(port, &host, "/api/qishui/login/status", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(true));
        assert_eq!(value["playbackMode"], serde_json::json!("direct-url"));
        let user_id = value["userId"].as_str().unwrap_or_default();
        assert!(
            user_id.starts_with("web:"),
            "userId 应该是哈希后的：{user_id}"
        );
        assert!(!user_id.contains("u123456"), "原始 uid 不该出现在应答里");

        // 3) 签名桥状态：纯本机探测，形状是 `{ provider, bridge }`
        let (status, _, body) = request(port, &host, "/api/qishui/signature/status", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("qishui"));
        assert!(value["bridge"].is_object(), "bridge 应该是对象：{value}");

        // 4) 登出：清空 cookie 文件、删掉令牌文件（若在），回空状态 + ok
        std::fs::write(root.join(".qishui-token"), "legacy-token-1234567890").unwrap();
        let (status, _, body) = request(port, &host, "/api/qishui/logout", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(true));
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(
            std::fs::read_to_string(root.join(".qishui-cookie")).unwrap(),
            ""
        );
        assert!(!root.join(".qishui-token").exists(), "登出应删掉令牌文件");

        // 5) 登出后再问状态：仍然是未登录（幂等）
        let (status, _, body) = request(port, &host, "/api/qishui/status", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        assert_eq!(parse_body(&body)["loggedIn"], serde_json::json!(false));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Spotify 的配置 / 状态 / 登出共用**项目根**上的两份文件。
    ///
    /// 这条测试钉住三件事：默认用的是内置客户端（不需要任何文件）、保存后配置文件
    /// 立刻被 status 读到、登出只删令牌不删配置。
    #[tokio::test]
    async fn spotify_config_status_and_logout_share_the_credential_file() {
        let (root, dir) = isolated_public_dir("mineradio-spotify");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 初始状态：内置客户端就配好了，只是没登录。
        let (status, _, body) = request(port, &host, "/api/spotify/status", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("spotify"));
        assert_eq!(value["configured"], serde_json::json!(true));
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["configSource"], serde_json::json!("bundled"));
        assert_eq!(
            value["clientId"],
            serde_json::json!(mineradio_core::spotify_auth::DEFAULT_CLIENT_ID)
        );
        assert_eq!(value["clientSecret"], serde_json::json!(""));
        assert_eq!(value["profileReady"], serde_json::json!(false));
        assert_eq!(value["channel"], serde_json::json!("web-api"));

        // 2) 保存一份"自己的应用"配置（Client ID + 它自己的回调）。
        let payload =
            br#"{"clientId":"0123456789abcdef","redirectUri":"http://127.0.0.1:43879/callback"}"#;
        let head = format!(
            "POST /api/spotify/config HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let (status, _, body) = raw_exchange(port, &head, payload).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(true));
        assert_eq!(value["saved"], serde_json::json!(true));
        assert_eq!(value["clientId"], serde_json::json!("0123456789abcdef"));
        assert_eq!(value["oauthConfigured"], serde_json::json!(true));

        // 3) status 立刻能看到那份配置，且回退规则没有误伤。
        let (status, _, body) = request(port, &host, "/api/spotify/status", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["clientId"], serde_json::json!("0123456789abcdef"));
        assert_eq!(value["configSource"], serde_json::json!("file"));
        assert_eq!(value["ignoredCustomClient"], serde_json::json!(false));

        // 4) 塞一份令牌：登录态由**本地令牌**决定，零网络。
        std::fs::write(
            root.join(".spotify-token.json"),
            br#"{"accessToken":"a1","refreshToken":"r1","expiresAt":99999999999999,"scope":"user-read-private user-library-modify playlist-modify-private playlist-modify-public","authorizedAt":1770000000000}"#,
        )
        .unwrap();
        let (status, _, body) = request(port, &host, "/api/spotify/status", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(true));
        assert_eq!(value["tokenConfigured"], serde_json::json!(true));
        assert_eq!(value["tokenReady"], serde_json::json!(true));
        assert_eq!(value["accountWriteReady"], serde_json::json!(true));
        assert_eq!(
            value["capabilities"]["likedTracks"],
            serde_json::json!(true)
        );
        assert_eq!(value["capabilities"]["likeWrite"], serde_json::json!(true));

        // 5) 登出：令牌文件没了，配置文件还在（Client ID 是设置，不是凭据）。
        let (status, _, body) = request(port, &host, "/api/spotify/logout", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        assert_eq!(parse_body(&body)["loggedIn"], serde_json::json!(false));
        assert!(!root.join(".spotify-token.json").exists(), "登出应删令牌");
        assert!(
            root.join(".spotify-credentials.json").exists(),
            "登出不该动配置"
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/spotify/setup/diagnostics`：没有令牌时只做本地三项 + 四个等待项，一次上游都不打。
    #[tokio::test]
    async fn custom_source_route_forwards_to_the_injected_resolver() {
        struct Echo;

        impl crate::CustomSourceResolver for Echo {
            fn resolve<'a>(
                &'a self,
                request: crate::CustomSourceRequest<'a>,
            ) -> crate::ResolveFuture<'a> {
                Box::pin(async move {
                    Ok(json!({
                        "active": true,
                        "handled": true,
                        "url": format!("x://{}", request.quality),
                        "title": request.song.get("title").cloned().unwrap_or_default(),
                    }))
                })
            }
        }

        struct Broken;

        impl crate::CustomSourceResolver for Broken {
            fn resolve<'a>(
                &'a self,
                _request: crate::CustomSourceRequest<'a>,
            ) -> crate::ResolveFuture<'a> {
                Box::pin(async move { Err("SOURCE_EXPLODED".to_string()) })
            }
        }

        let (root, dir) = isolated_public_dir("mineradio-custom-source-route");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // GET 由 api_routes 的 POST 守卫拦成 405。
        let (status, _, body) = request(port, &host, "/api/custom-source/resolve", &[]).await;
        assert_eq!(status, 405, "{}", String::from_utf8_lossy(&body));
        assert_eq!(parse_body(&body)["error"], json!("METHOD_NOT_ALLOWED"));

        // 没有解析器：与浏览器里的 JS 一致，回 {active:false,handled:false}。
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/custom-source/resolve",
            r#"{"song":{"title":"t"},"quality":"lossless"}"#,
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body),
            json!({ "active": false, "handled": false })
        );

        // 注入解析器后透传 song/quality 与返回值。
        set_custom_source_resolver(Some(std::sync::Arc::new(Echo)));
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/custom-source/resolve",
            r#"{"song":{"title":"夜曲"},"quality":"hires"}"#,
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["url"], json!("x://hires"));
        assert_eq!(value["title"], json!("夜曲"));

        // 解析器抛错 → 502，体是 {active:true,handled:true,url:"",error}。
        set_custom_source_resolver(Some(std::sync::Arc::new(Broken)));
        let (status, _, body) =
            request_body(port, &host, "POST", "/api/custom-source/resolve", "{}").await;
        assert_eq!(status, 502, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body),
            json!({ "active": true, "handled": true, "url": "", "error": "SOURCE_EXPLODED" })
        );

        set_custom_source_resolver(None);
        let _ = root;
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn spotify_setup_diagnostics_reports_local_checks_without_token() {
        let (root, dir) = isolated_public_dir("mineradio-spotify-diagnostics");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/spotify/setup/diagnostics", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("spotify"));
        assert_eq!(value["ok"], serde_json::json!(false));
        assert_eq!(value["ready"], serde_json::json!(false));
        assert_eq!(value["channel"], serde_json::json!("web-api"));
        assert_eq!(value["rateLimited"], serde_json::json!(false));
        let checks = value["checks"].as_array().expect("checks 应为数组");
        assert_eq!(checks.len(), 7);
        let ids: Vec<&str> = checks
            .iter()
            .map(|check| check["id"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(
            ids,
            vec![
                "client",
                "redirect",
                "token",
                "profile",
                "scopes",
                "library",
                "playlists"
            ]
        );
        assert_eq!(checks[3]["ok"], serde_json::json!(false));

        // 没有方法守卫：POST 也是 200（与 JS 一致）。
        let (status, _, _) =
            request_method(port, &host, "POST", "/api/spotify/setup/diagnostics", &[]).await;
        assert_eq!(status, 200);

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Spotify：没有令牌时 14 条 Web API 路由全部走本地降级，不碰网络。
    ///
    /// 断言的是 **降级形状**，不是"能搜到歌" —— 令牌由用户在外面授权，
    /// 这里只证明"没授权时前端拿到的是可渲染的空列表 + 明确的错误码"。
    #[tokio::test]
    async fn spotify_web_routes_degrade_without_a_token() {
        let (root, dir) = isolated_public_dir("mineradio-spotify-web");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 搜歌：没授权 → 本地报 SPOTIFY_AUTH_REQUIRED，不建 TCP 连接。
        let (status, _, body) =
            request(port, &host, "/api/spotify/search?keywords=x&limit=10", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("spotify"));
        assert_eq!(value["songs"], serde_json::json!([]));
        assert_eq!(value["error"], serde_json::json!("SPOTIFY_AUTH_REQUIRED"));
        assert_eq!(value["reason"], serde_json::json!("missing_spotify_auth"));

        // 常听歌曲：未登录 → unavailable，同样为空列表。
        let (status, _, body) =
            request(port, &host, "/api/spotify/recommendations?limit=10", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["mode"], serde_json::json!("unavailable"));
        assert_eq!(value["songs"], serde_json::json!([]));
        assert_eq!(value["error"], serde_json::json!("SPOTIFY_AUTH_REQUIRED"));

        // 我的歌单：未登录 → loggedIn:false + 空列表。
        let (status, _, body) =
            request(port, &host, "/api/spotify/user/playlists?limit=300", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("spotify"));
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["playlists"], serde_json::json!([]));

        // 歌单曲目：未登录 → 空 tracks，歌单壳还在。
        let (status, _, body) = request(
            port,
            &host,
            "/api/spotify/playlist/tracks?playlistId=abc&limit=48",
            &[],
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["tracks"], serde_json::json!([]));
        assert_eq!(value["playlist"]["id"], serde_json::json!("abc"));

        // 专辑详情：没令牌时请求被本地拦下，返回 album:null + 空 songs。
        let (status, _, body) = request(
            port,
            &host,
            "/api/spotify/album/detail?albumId=abc&limit=80",
            &[],
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("spotify"));
        assert_eq!(value["album"], serde_json::Value::Null);
        assert_eq!(value["songs"], serde_json::json!([]));

        // 播放直链：Spotify 固定 metadata-only（不换源）。
        let (status, _, body) = request(port, &host, "/api/spotify/song/url?id=abc", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["playable"], serde_json::json!(false));
        assert_eq!(value["url"], serde_json::json!(""));
        assert_eq!(
            value["restriction"]["reason"],
            serde_json::json!("spotify_metadata_only")
        );

        // 歌词：没接 spclient，固定空歌词。
        let (status, _, body) = request(port, &host, "/api/spotify/lyric?id=abc", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["lyric"], serde_json::json!(""));
        assert_eq!(value["source"], serde_json::json!("none"));

        // 收藏检查：没有 id 时不发请求，空结果。
        let (status, _, body) = request(port, &host, "/api/spotify/song/like/check", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ids"], serde_json::json!([]));
        assert_eq!(value["liked"], serde_json::json!({}));

        // 写操作：没授权时缺 scope 是 403，不是 501 也不是 500。
        let (status, _, body) = request(port, &host, "/api/spotify/song/like?id=abc", &[]).await;
        assert_eq!(status, 403, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["success"], serde_json::json!(false));
        assert_eq!(
            value["error"],
            serde_json::json!("SPOTIFY_WRITE_SCOPE_REQUIRED")
        );

        // 带守卫的写路由：方法不对直接 405，体是路由级契约。
        let (status, _, body) =
            request_method(port, &host, "PUT", "/api/spotify/playlist/add-song", &[]).await;
        assert_eq!(status, 405, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("spotify"));
        assert_eq!(value["success"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("METHOD_NOT_ALLOWED"));

        let (status, _, body) =
            request_method(port, &host, "GET", "/api/spotify/playlist/create", &[]).await;
        assert_eq!(status, 405, "{}", String::from_utf8_lossy(&body));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Spotify 客户机：没有桌面客户端时 10 条 CDP 路由全部 200 + 可渲染降级体。
    ///
    /// 十条的形状分三类：`cdp-status` 报的是**会话对象**本身（`ok:true` + `port`，
    /// 与 JS 一致，不代表客户端活着）；`state` / `command` / `play-track` 走状态机，
    /// 读不到客户端时 `ok:false` + 明确 error；其余六条是 Electron 的窗口 / UIA 层，
    /// 按 JS catch 分支返回 `{ok:false,error:"CDP_UNAVAILABLE"}`。
    /// **共同点**：没有一条是 501（"这个版本还没搬"）或 500。
    ///
    /// 前提是本机没有开着调试端口的 Spotify 客户端（CI / 闸门机器就是这样）。
    #[tokio::test]
    async fn spotify_client_routes_degrade_without_a_client() {
        let (root, dir) = isolated_public_dir("mineradio-spotify-client");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) cdp-status：会话状态，永远 200 + ok:true。
        let (status, _, body) = request(port, &host, "/api/spotify/client/cdp-status", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(true));
        assert!(value["port"].as_u64().unwrap_or(0) > 0, "{value}");
        assert_eq!(value["available"], serde_json::json!(false), "{value}");

        // 2) state：状态机读不到客户端 → ok:false + available:false + error。
        let (status, _, body) =
            request(port, &host, "/api/spotify/client/state?force=1", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(false), "{value}");
        assert_eq!(value["available"], serde_json::json!(false), "{value}");
        assert!(
            !value["error"].as_str().unwrap_or("").is_empty(),
            "降级体必须带明确 error：{value}"
        );
        assert_eq!(value["state"], serde_json::Value::Null, "{value}");

        // 3) command：白名单外的命令 200 + JS 原文 unsupported command。
        let (status, _, body) = request(
            port,
            &host,
            "/api/spotify/client/command?name=Rickroll",
            &[],
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("unsupported command"));

        // 4) command：白名单内过状态机，没客户端时 ok:false + error + name 回显。
        let (status, _, body) =
            request(port, &host, "/api/spotify/client/command?name=Play", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(false), "{value}");
        assert_eq!(value["name"], serde_json::json!("Play"));
        assert!(
            !value["error"].as_str().unwrap_or("").is_empty(),
            "降级体必须带明确 error：{value}"
        );

        // 5) play-track：title 与 uri 都空 → 唯一一条 400（JS 原文）。
        let (status, _, body) = request(port, &host, "/api/spotify/client/play-track", &[]).await;
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("SPOTIFY_CDP_NO_TITLE"));

        // 6) 六条窗口 / 系统类路由：200 + ok:false + CDP_UNAVAILABLE（不 501）。
        for path in [
            "/api/spotify/client/probe",
            "/api/spotify/client/launch",
            "/api/spotify/client/player",
            "/api/spotify/client/uia?limit=300&raw=1",
            "/api/spotify/client/media-key?key=playpause",
            "/api/spotify/client/minimize",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            assert_eq!(status, 200, "{path}：{}", String::from_utf8_lossy(&body));
            let value = parse_body(&body);
            assert_eq!(value["ok"], serde_json::json!(false), "{path}：{value}");
            assert_eq!(
                value["error"],
                serde_json::json!("CDP_UNAVAILABLE"),
                "{path}：{value}"
            );
        }

        // 7) play-track：带 uri 过状态机。没客户端时页面等不到就绪（约 12 秒），
        //    返回 200 + ok:false + SPOTIFY_CDP_PAGE_NOT_READY —— 与 JS 同一形状。
        let (status, _, body) = request(
            port,
            &host,
            "/api/spotify/client/play-track?title=x&artist=y&uri=spotify:track:abc",
            &[],
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(false), "{value}");
        assert_eq!(
            value["error"],
            serde_json::json!("SPOTIFY_CDP_PAGE_NOT_READY")
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Apple Music：没有宿主时六条路由都如实报 runtime-unavailable。
    ///
    /// 这条测试的价值在于**区分两件事**：501 是"这个版本还没搬"，
    /// `APPLE_MUSIC_RUNTIME_UNAVAILABLE` 是"本机没有宿主"。前端对前者会隐藏入口，
    /// 对后者会显示可重试的提示 —— 混淆了就永远修不好。
    #[tokio::test]
    async fn apple_music_routes_report_runtime_unavailable_without_a_host() {
        let (root, dir) = isolated_public_dir("mineradio-apple-music");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) =
            request(port, &host, "/api/apple-music/search?keywords=x", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("applemusic"));
        assert_eq!(value["configured"], serde_json::json!(false));
        assert_eq!(
            value["error"],
            serde_json::json!("APPLE_MUSIC_RUNTIME_UNAVAILABLE")
        );
        assert_eq!(value["songs"], serde_json::json!([]));

        let (status, _, body) = request(port, &host, "/api/apple-music/playlists", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["playlists"], serde_json::json!([]));
        assert_eq!(
            value["error"],
            serde_json::json!("APPLE_MUSIC_RUNTIME_UNAVAILABLE")
        );

        let (status, _, body) =
            request(port, &host, "/api/apple-music/playlist/counts?ids=1,2", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["counts"], serde_json::json!({}));

        let (status, _, body) =
            request(port, &host, "/api/apple-music/playlist/tracks?id=1", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        // 正常分支的字段是 `tracks`（`songs` 只出现在路由层的 catch 里）。
        assert_eq!(value["tracks"], serde_json::json!([]));
        assert_eq!(
            value["error"],
            serde_json::json!("APPLE_MUSIC_RUNTIME_UNAVAILABLE")
        );

        // 歌词：id 不是纯数字时先被本地拒掉（不打宿主），这条与宿主在不在无关。
        let (status, _, body) = request(port, &host, "/api/apple-music/lyric?id=i.abc", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["error"], serde_json::json!("invalid-song-id"));

        let (status, _, body) =
            request(port, &host, "/api/apple-music/lyric?id=1588262504", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["configured"], serde_json::json!(false));
        assert_eq!(
            value["error"],
            serde_json::json!("APPLE_MUSIC_RUNTIME_UNAVAILABLE")
        );

        // 通用转发：GET 是 405；POST 走 Companion，没有宿主时回 200 + 同形降级值。
        let (status, _, _) = request(port, &host, "/api/apple-music/request", &[]).await;
        assert_eq!(status, 405);
        let payload = br#"{"operation":"accountStatus","params":{}}"#;
        let head = format!(
            "POST /api/apple-music/request HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let (status, _, body) = raw_exchange(port, &head, payload).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("runtime-unavailable"));

        // 未知操作走的是新的校验分支（`invalid-request`），不是伴侣降级值。
        let payload = br#"{"operation":"nope","params":{}}"#;
        let head = format!(
            "POST /api/apple-music/request HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let (status, _, body) = raw_exchange(port, &head, payload).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(false));
        assert_eq!(value["error"], serde_json::json!("invalid-request"));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/discover/home`：没有 `.cookie` 时是 starter 形状，且**一次都不出网**。
    ///
    /// 这条只测接线与早退：`loggedIn: false` + `mode: starter` + 空列表。
    /// 「三路并发 + 映射」的语义在 `discover_home` 的 32 条回放里。
    #[tokio::test]
    async fn discover_home_without_a_cookie_is_the_starter_shape() {
        let (root, dir) = isolated_public_dir("mineradio-discover");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/discover/home", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["user"], serde_json::Value::Null);
        assert_eq!(value["dailySongs"], serde_json::json!([]));
        assert_eq!(value["dailySongTotal"], serde_json::json!(0));
        assert_eq!(value["dailySongsComplete"], serde_json::json!(true));
        assert_eq!(value["playlists"], serde_json::json!([]));
        assert_eq!(value["podcasts"], serde_json::json!([]));
        assert_eq!(value["mode"], serde_json::json!("starter"));
        assert!(
            value["updatedAt"].as_i64().unwrap_or(0) > 1_600_000_000_000,
            "updatedAt 应当是毫秒时间戳"
        );
        // 键序也是契约（`mode` 在 `updatedAt` 之前）。
        let keys: Vec<&str> = value
            .as_object()
            .expect("对象")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "loggedIn",
                "user",
                "dailySongs",
                "dailySongTotal",
                "dailySongsComplete",
                "playlists",
                "podcasts",
                "mode",
                "updatedAt",
            ]
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/qq/search`：空关键词是 200 + 空列表，且**一次都不出网**。
    ///
    /// 「三段上游 + 签名 + 映射」的语义在 `qq_search` 的 20 条回放里；这里只测接线、
    /// 参数 clamp 与应答外壳。
    #[tokio::test]
    async fn qq_search_with_empty_keywords_is_an_empty_list() {
        let (root, dir) = isolated_public_dir("mineradio-qq-search");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // `keywords` 全是空格 → `String(keywords).trim()` 之后为空 → 早退。
        let (status, _, body) = request(port, &host, "/api/qq/search?keywords=%20%20", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("qq"));
        assert_eq!(value["songs"], serde_json::json!([]));
        assert_eq!(value["offset"], serde_json::json!(0));
        assert_eq!(value["limit"], serde_json::json!(12));
        assert_eq!(value["nextOffset"], serde_json::json!(0));
        assert_eq!(value["hasMore"], serde_json::json!(false));

        // 路由层的 clamp 下限是 4（`Math.max(4, …)`），不是 core 里的 1。
        let (status, _, body) = request(port, &host, "/api/qq/search?limit=1&offset=-5", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["limit"], serde_json::json!(4));
        assert_eq!(value["offset"], serde_json::json!(0));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 「一趟上游 + 分页对齐 + 身份缓存」的语义在 `kugou_search` 的 18 条回放里；
    /// 这里只测接线、参数 clamp 与应答外壳。
    ///
    /// 这两条断言都**不出网**：空关键词在 core 里早退，第二次也是（cookie 为空、
    /// 关键词缺失）。真上游的验证在 `desktop:smoke`。
    #[tokio::test]
    async fn kugou_search_with_empty_keywords_is_an_empty_list() {
        let (root, dir) = isolated_public_dir("mineradio-kugou-search");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) =
            request(port, &host, "/api/kugou/search?keywords=%20%20", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["provider"], serde_json::json!("kugou"));
        assert_eq!(value["songs"], serde_json::json!([]));
        assert_eq!(value["offset"], serde_json::json!(0));
        assert_eq!(value["limit"], serde_json::json!(12));
        assert_eq!(value["nextOffset"], serde_json::json!(0));
        assert_eq!(value["hasMore"], serde_json::json!(false));

        // 路由层的 clamp 是 4..20（`Math.max(4, Math.min(20, …))`），默认 12。
        let (status, _, body) =
            request(port, &host, "/api/kugou/search?limit=1&offset=-5", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["limit"], serde_json::json!(4));
        assert_eq!(value["offset"], serde_json::json!(0));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/song/like` 与 `/api/song/like/check`：没有 `.cookie` 时**先 401、零出网**。
    ///
    /// 两条路由的第一句都是 `requireLogin(res)`，而 `getLoginInfo()` 在没有 cookie 时
    /// 早退成未登录。所以这里的断言只看「有没有在探测登录态之前就把请求放过去」——
    /// 参数校验（400 `Missing song id`）必须排在登录之后，顺序反了会泄露「这条路由存在」。
    #[tokio::test]
    async fn song_like_routes_require_login_first() {
        let (root, dir) = isolated_public_dir("mineradio-song-like");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 连 id 都不给：仍然是 401，不是 400 —— 登录判定在前。
        let (status, _, body) = request(port, &host, "/api/song/like", &[]).await;
        assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["error"], serde_json::json!("LOGIN_REQUIRED"));
        assert_eq!(value["loggedIn"], serde_json::json!(false));

        let (status, _, body) = request(port, &host, "/api/song/like/check?ids=1,2", &[]).await;
        assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["error"], serde_json::json!("LOGIN_REQUIRED"));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/playlist/create` 与 `/api/playlist/add-song`：没有 `.cookie` 时**先 401、零出网**。
    ///
    /// 这两条与红心同一套守卫（`requireLogin`），与 `/api/user/playlists` 的
    /// 「200 + 空列表」相反。GET 也测一遍：参数校验（400 `Missing playlist id or song id`）
    /// 必须排在登录之后。
    #[tokio::test]
    async fn playlist_edit_routes_require_login_first() {
        let (root, dir) = isolated_public_dir("mineradio-playlist-edit");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 连 name / pid 都不给：仍然是 401，不是 400。
        let (status, _, body) = request(port, &host, "/api/playlist/create", &[]).await;
        assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["error"], serde_json::json!("LOGIN_REQUIRED"));
        assert_eq!(value["loggedIn"], serde_json::json!(false));

        let (status, _, body) =
            request(port, &host, "/api/playlist/add-song?pid=12&id=34", &[]).await;
        assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body)["error"],
            serde_json::json!("LOGIN_REQUIRED")
        );

        // POST 带体也一样：登录判定在解析体之前。
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/playlist/add-song",
            r#"{"pid":12,"id":34}"#,
        )
        .await;
        assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body)["error"],
            serde_json::json!("LOGIN_REQUIRED")
        );
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/playlist/create",
            r#"{"name":"x"}"#,
        )
        .await;
        assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body)["error"],
            serde_json::json!("LOGIN_REQUIRED")
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/song/comments`：GET 不需登录、POST 先 401。
    ///
    /// 这条路由两种方法的登录策略是**分开的**：JS 里 GET 分支根本不调 `requireLogin`，
    /// 只有 POST 才调。所以 GET 缺 id 必须是 400（不是 401），而 POST 连 id 都不给也
    /// 仍是 401 —— 两种顺序反了都是 bug。
    #[tokio::test]
    async fn song_comments_get_is_open_but_post_requires_login() {
        let (root, dir) = isolated_public_dir("mineradio-song-comments");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // GET 缺 id：400 + 空列表，**零出网**。
        let (status, _, body) = request(port, &host, "/api/song/comments", &[]).await;
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["error"], serde_json::json!("Missing song id"));
        assert_eq!(value["comments"], serde_json::json!([]));

        // GET 给了 id 就要真出网（沙箱/CI 不可靠），这一段只由 core 的回放覆盖，
        // 这里不测 —— 否则要么等满 10s 超时，要么在能出网的环境里断言失败。

        // POST 没登录：401，且**在参数校验之前**。
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/song/comments",
            r#"{"id":"1","content":"hi"}"#,
        )
        .await;
        assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body)["error"],
            serde_json::json!("LOGIN_REQUIRED")
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 播客三条：未登录**不是 401**。
    ///
    /// `my` 回三条空集合的 meta、`my/items` 回 `{loggedIn:false, items:[]}`，
    /// 与 `/api/user/playlists` 一起构成「200 + 空」那一族。`search` 的守卫更松：
    /// 空关键词连 http client 都不用，直接 200 空表。
    #[tokio::test]
    async fn podcast_routes_are_not_login_gated() {
        let (root, dir) = isolated_public_dir("mineradio-podcast");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/podcast/my", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        let collections = value["collections"].as_array().expect("collections 是数组");
        assert_eq!(collections.len(), 3);
        assert_eq!(collections[0]["key"], serde_json::json!("collect"));
        assert_eq!(collections[0]["count"], serde_json::json!(0));
        assert_eq!(collections[2]["key"], serde_json::json!("liked"));
        assert_eq!(collections[2]["itemType"], serde_json::json!("voice"));

        let (status, _, body) = request(port, &host, "/api/podcast/my/items", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        assert_eq!(value["items"], serde_json::json!([]));

        // 空关键词：零出网，200 空表（不是 500，也不是 401）。
        for path in [
            "/api/podcast/search",
            "/api/podcast/search?keywords=",
            "/api/podcast/search?keywords=%20",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            assert_eq!(status, 200, "{path}：{}", String::from_utf8_lossy(&body));
            assert_eq!(
                parse_body(&body)["podcasts"],
                serde_json::json!([]),
                "{path}"
            );
        }

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/weather/radio` 的 params 拼装：`null` 与 `''` 必须分开。
    ///
    /// 这条不起服务 —— 起了就会真出网到 open-meteo（CI 里不通，只会等满 10s 超时）。
    /// 拼装本身是纯函数，直接调；真实编排由 `weather_open_meteo_recorded` 的 15 条回放钉着。
    #[test]
    fn weather_radio_params_keep_null_and_empty_string_apart() {
        let build = |value: serde_json::Value| {
            handlers::weather_radio_params(value.as_object().expect("query 是对象"))
        };

        // 什么都不给：city / timezone 是空串，lat / lon 是 null（不是 ''）。
        assert_eq!(
            build(serde_json::json!({})),
            serde_json::json!({ "city": "", "lat": null, "lon": null, "timezone": "" })
        );

        // `city=''` 是假值 → 落到 `q`。
        assert_eq!(
            build(serde_json::json!({ "city": "", "q": "杭州" }))["city"],
            serde_json::json!("杭州")
        );
        // 给了 city 就优先用它，`q` 不参与。
        assert_eq!(
            build(serde_json::json!({ "city": "上海", "q": "杭州" }))["city"],
            serde_json::json!("上海")
        );

        // 🔴 显式空串的 lat / lon 要**原样保留**（'' 不是 null）：两者都让 clampNumber
        // 返回 NaN，但 JSON 形状不同。
        assert_eq!(
            build(serde_json::json!({ "lat": "", "lon": "" })),
            serde_json::json!({ "city": "", "lat": "", "lon": "", "timezone": "" })
        );

        // 有坐标就照抄字符串，不做数值化（`String(...)` 是后面拼 URL 时才发生的）。
        let params = build(
            serde_json::json!({ "lat": "31.2", "lon": "121.4", "timezone": "Asia/Shanghai" }),
        );
        assert_eq!(params["lat"], serde_json::json!("31.2"));
        assert_eq!(params["timezone"], serde_json::json!("Asia/Shanghai"));
    }

    /// `/api/podcast/dj-beatmap`：url 先校验，再出网。
    ///
    /// 两级证据：非法 url 是 400 且**一次 HTTP 都不发**（JS 在 `try` 里先判
    /// `/^https?:\/\//i`）；合法但连不上的上游回 500 `{ok:false, error}`。
    /// 用 `127.0.0.1:1` 而不是外网地址 —— 端口无监听，连接立刻被拒，不会拖慢闸门。
    #[tokio::test]
    async fn dj_beatmap_validates_url_before_touching_the_network() {
        let (root, dir) = isolated_public_dir("mineradio-dj-beatmap");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let invalid_url = serde_json::json!("Invalid audio url");
        for path in [
            "/api/podcast/dj-beatmap",
            "/api/podcast/dj-beatmap?url=",
            "/api/podcast/dj-beatmap?url=ftp%3A%2F%2Fexample.com%2Fa.mp3",
            "/api/podcast/dj-beatmap?url=%2Frelative%2Fa.mp3",
            // 大小写也算：`HTTP://` 在 JS 那边是合法的，但这条测的是「不以 http 开头」
            "/api/podcast/dj-beatmap?url=httpx%3A%2F%2Fexample.com%2Fa.mp3",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            assert_eq!(status, 400, "{path}：{}", String::from_utf8_lossy(&body));
            let value = parse_body(&body);
            assert_eq!(value["error"], invalid_url, "{path}");
            assert!(value.get("ok").is_none(), "{path}：400 不带 ok 键");
        }

        // 合法 url、但上游连不上：整段路径与 intro 路径都要回 500 `{ok:false}`。
        for path in [
            "/api/podcast/dj-beatmap?url=http%3A%2F%2F127.0.0.1%3A1%2Fa.mp3",
            "/api/podcast/dj-beatmap?url=http%3A%2F%2F127.0.0.1%3A1%2Fa.mp3&intro=120",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            assert_eq!(status, 500, "{path}：{}", String::from_utf8_lossy(&body));
            let value = parse_body(&body);
            assert_eq!(value["ok"], serde_json::json!(false), "{path}");
            assert!(
                value["error"]
                    .as_str()
                    .map(|text| !text.is_empty())
                    .unwrap_or(false),
                "{path}：{}",
                String::from_utf8_lossy(&body)
            );
        }

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 订阅 / 评论点赞四条：没有 `.cookie` 时**先 401、零出网**。
    ///
    /// 与红心、建歌单同一套守卫（`requireLogin`）。特别测两个容易改坏的先后顺序：
    /// 缺 `ids` / 缺 `commentId` 时仍然是 401（不是 400），以及 `album/subscribe/check`
    /// 的「空 ids → 200 空表」只有**登录之后**才走得到。
    #[tokio::test]
    async fn subscribe_routes_require_login_first() {
        let (root, dir) = isolated_public_dir("mineradio-subscribe");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let login_required = serde_json::json!("LOGIN_REQUIRED");
        for path in [
            // 参数合法 / 缺参数 / query 里带 `?cid=`（那不是 commentId）
            "/api/album/subscribe?id=1",
            "/api/album/subscribe",
            "/api/album/subscribe/check?ids=1,2",
            "/api/album/subscribe/check",
            "/api/playlist/subscribe?id=2",
            "/api/playlist/subscribe",
            "/api/song/comments/like?id=22&commentId=33",
            "/api/song/comments/like?id=22&cid=33",
            "/api/song/comments/like",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            assert_eq!(status, 401, "{path}：{}", String::from_utf8_lossy(&body));
            let value = parse_body(&body);
            assert_eq!(value["error"], login_required, "{path}");
            assert_eq!(value["loggedIn"], serde_json::json!(false), "{path}");
        }

        // POST 带体也一样：登录判定在解析体之前。
        for (path, body_text) in [
            ("/api/album/subscribe", r#"{"id":1}"#),
            ("/api/playlist/subscribe", r#"{"id":2}"#),
            ("/api/song/comments/like", r#"{"id":22,"commentId":33}"#),
        ] {
            let (status, _, body) = request_body(port, &host, "POST", path, body_text).await;
            assert_eq!(status, 401, "{path}：{}", String::from_utf8_lossy(&body));
            assert_eq!(parse_body(&body)["error"], login_required, "{path}");
        }

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/user/playlists` 未登录时**不是 401**：回 200 + 空列表。
    ///
    /// 这条与红心那两条的守卫**故意不同**（JS 源码就是这样），放到一起看才不会被
    /// 「顺手统一成 requireLogin」改坏。带 `?paged=` 的几种形态也一并确认：
    /// 参数不该影响未登录那条分支。
    #[tokio::test]
    async fn user_playlists_without_cookie_is_empty_not_401() {
        let (root, dir) = isolated_public_dir("mineradio-user-playlists");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        for path in [
            "/api/user/playlists",
            "/api/user/playlists?limit=10&offset=20",
            "/api/user/playlists?paged=",
            "/api/user/playlists?limit=abc&offset=-5",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body));
            let value = parse_body(&body);
            assert_eq!(value["loggedIn"], serde_json::json!(false), "{path}");
            assert_eq!(
                value["playlists"],
                serde_json::json!([]),
                "{path}：未登录要给空数组，不是缺字段"
            );
        }

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    ///
    /// `/api/audio` 与 `/api/cover` 是**代理**，光测 Rust 侧算出来的头不够 ——
    /// 真正要证明的是"上游收到的头对不对、上游的状态与体有没有原样转出去"。
    /// 所以这里真的起一个 socket，把收到的请求头记下来。
    async fn spawn_upstream(
        status: u16,
        headers: &'static [(&'static str, &'static str)],
        body: &'static [u8],
    ) -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let sink = sink.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let read = stream.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..read]).to_string();
                    sink.lock().unwrap().push(head);
                    let mut response = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                        body.len()
                    );
                    for (name, value) in headers {
                        response.push_str(&format!("{name}: {value}\r\n"));
                    }
                    response.push_str("\r\n");
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.write_all(body).await;
                });
            }
        });
        (port, seen)
    }

    #[tokio::test]
    async fn cover_proxy_forwards_upstream_status_type_and_body() {
        // 不要在 headers 里再手写 Content-Length —— 助手已经按 body 长度写了一条，
        // 两条冲突会让 reqwest 直接把这次响应判成坏消息。
        let (upstream_port, seen) =
            spawn_upstream(200, &[("Content-Type", "image/png")], b"PNGDATA").await;
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");
        let target = format!("http%3A%2F%2F127.0.0.1%3A{upstream_port}%2Fa.png");

        let (status, headers, body) =
            request(port, &host, &format!("/api/cover?url={target}"), &[]).await;
        assert_eq!(status, 200);
        assert_eq!(
            header_of(&headers, "content-type").as_deref(),
            Some("image/png")
        );
        // 封面能被 CDN 长缓存；CORS 必须给（canvas 提像素要它）
        assert_eq!(
            header_of(&headers, "cache-control").as_deref(),
            Some("public, max-age=86400")
        );
        assert_eq!(
            header_of(&headers, "access-control-allow-origin").as_deref(),
            Some("*")
        );
        assert_eq!(
            header_of(&headers, "cross-origin-resource-policy").as_deref(),
            Some("cross-origin")
        );
        assert_eq!(String::from_utf8_lossy(&body), "PNGDATA");

        // 上游收到的头：Referer 必须指向网易云（封面来源固定是它）
        let head = seen.lock().unwrap().last().cloned().unwrap_or_default();
        assert!(
            head.to_ascii_lowercase()
                .contains("referer: https://music.163.com/"),
            "上游没收到正确 Referer：{head}"
        );

        // 非 http(s) 的 url 直接 400，且**不会**发出网请求
        let before = seen.lock().unwrap().len();
        let (status, headers, body) =
            request(port, &host, "/api/cover?url=ftp%3A%2F%2Fx%2Fa.jpg", &[]).await;
        assert_eq!(status, 400);
        assert_eq!(String::from_utf8_lossy(&body), "Invalid cover url");
        assert_eq!(
            header_of(&headers, "access-control-allow-origin").as_deref(),
            Some("*")
        );
        assert_eq!(seen.lock().unwrap().len(), before, "非法 url 不该出网");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn audio_proxy_forwards_range_and_keeps_upstream_status() {
        let (upstream_port, seen) = spawn_upstream(
            206,
            &[
                ("Content-Type", "application/octet-stream"),
                ("Content-Range", "bytes 0-3/100"),
            ],
            b"RIFF",
        )
        .await;
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");
        // 后缀决定 Content-Type：上游给的是 octet-stream，也必须改写成 audio/mpeg
        let target = format!("http%3A%2F%2F127.0.0.1%3A{upstream_port}%2Fa.mp3");

        let (status, headers, body) = request(
            port,
            &host,
            &format!("/api/audio?url={target}"),
            &[("range", "bytes=0-")],
        )
        .await;
        assert_eq!(status, 206, "上游 206 要原样转出去");
        assert_eq!(
            header_of(&headers, "content-type").as_deref(),
            Some("audio/mpeg")
        );
        assert_eq!(
            header_of(&headers, "accept-ranges").as_deref(),
            Some("bytes")
        );
        assert_eq!(
            header_of(&headers, "content-range").as_deref(),
            Some("bytes 0-3/100")
        );
        assert_eq!(
            header_of(&headers, "cache-control").as_deref(),
            Some("no-store")
        );
        assert_eq!(String::from_utf8_lossy(&body), "RIFF");

        // Range 必须真的转发给上游（否则每次都整段回源）
        let head = seen.lock().unwrap().last().cloned().unwrap_or_default();
        assert!(
            head.to_ascii_lowercase().contains("range: bytes=0-"),
            "上游没收到 Range：{head}"
        );

        // 缺 url → 400 纯文本
        let (status, _, body) = request(port, &host, "/api/audio", &[]).await;
        assert_eq!(status, 400);
        assert_eq!(String::from_utf8_lossy(&body), "Missing url");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn locally_implemented_routes_answer_without_network() {
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 更新下载一族：恒定 410，连 GET 都回（源码没有方法守卫）
        for path in [
            "/api/update/download",
            "/api/update/download/status",
            "/api/update/patch",
            "/api/update/patch/status",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            assert_eq!(status, 410, "{path} 应 410");
            let body = String::from_utf8_lossy(&body);
            assert!(body.contains("\"UPDATE_EXTERNAL_ONLY\""), "{path}：{body}");
        }

        // listen/total 只有网易云有数据；其余平台直接说"不支持"
        let (status, _, body) = request(port, &host, "/api/listen/total?provider=qq", &[]).await;
        assert_eq!(status, 200);
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("\"provider\":\"qq\""), "{body}");
        assert!(body.contains("\"supported\":false"), "{body}");
        assert!(
            body.contains("\"accountDurationSync\":\"unsupported\""),
            "{body}"
        );

        // 缺 provider → 缺省 netease → 要登录态，还没搬 → 501
        let (status, _, _) = request(port, &host, "/api/listen/total", &[]).await;
        assert_eq!(status, 501);
        let (status, _, _) = request(port, &host, "/api/listen/total?provider=netease", &[]).await;
        assert_eq!(status, 501);

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/app/version` 在**没有仓库根**时也要给出一条完整应答（走兜底值）。
    ///
    /// 测试的静态目录在系统临时目录下，上一级没有 `package.json` —— 正好覆盖
    /// `readPackageInfo()` 读失败时返回 `{}` 的那条分支。
    #[tokio::test]
    async fn app_version_reports_package_info_with_fallbacks() {
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, headers, body) = request(port, &host, "/api/app/version", &[]).await;
        assert_eq!(status, 200);
        let content_type = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        assert!(
            content_type.starts_with("application/json"),
            "{content_type}"
        );

        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("\"name\":\"mineradio\""), "{body}");
        assert!(body.contains("\"productName\":\"Mineradio\""), "{body}");
        assert!(body.contains("\"version\":\"2.2.0\""), "{body}");
        assert!(body.contains("\"manifestOverride\":false"), "{body}");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/beatmap/cache` 的完整往返：未命中 → 写入 → 命中 → 非法 payload → 405。
    ///
    /// 缓存目录钉在临时目录里，所以 `beatCacheRootInfo` 的盘符判定走的是"允许"分支。
    #[tokio::test]
    async fn beatmap_cache_round_trip_and_method_guard() {
        let dir = fixture_dir_on_non_system_drive();
        let cache = dir.join("beatmaps");
        let handle = start_with_beat_cache(dir.clone(), cache.clone())
            .await
            .unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");
        let key = "netease:1234567";
        let encoded = "netease%3A1234567";

        // 1) 未命中
        let (status, _, body) = request(
            port,
            &host,
            &format!("/api/beatmap/cache?key={encoded}"),
            &[],
        )
        .await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("\"hit\":false"), "{text}");
        assert!(text.contains(&format!("\"key\":\"{key}\"")), "{text}");

        // 2) 写入
        let payload = r#"{"key":"netease:1234567","map":{"bpm":128,"beats":[1,2,3]},"provider":"netease","title":"测试曲","artist":"测试人","mode":"mr"}"#;
        let (status, _, body) =
            request_body(port, &host, "POST", "/api/beatmap/cache", payload).await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("\"ok\":true"), "{text}");
        assert!(text.contains(&format!("\"key\":\"{key}\"")), "{text}");
        assert!(text.contains("\"savedAt\":"), "{text}");
        let written = std::fs::read_dir(&cache)
            .expect("缓存目录已建")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".json"))
            .count();
        assert_eq!(written, 1, "应当只落一个缓存文件");

        // 3) 命中：map / meta / savedAt 原样返回
        let (status, _, body) = request(
            port,
            &host,
            &format!("/api/beatmap/cache?key={encoded}"),
            &[],
        )
        .await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("\"hit\":true"), "{text}");
        assert!(text.contains("\"bpm\":128"), "{text}");
        assert!(text.contains("\"title\":\"测试曲\""), "{text}");
        assert!(text.contains("\"mode\":\"mr\""), "{text}");

        // 4) 非法 payload：缺 map → INVALID_BEATMAP_CACHE_PAYLOAD
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/beatmap/cache",
            r#"{"key":"netease:1"}"#,
        )
        .await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("INVALID_BEATMAP_CACHE_PAYLOAD"), "{text}");

        // 5) 方法守卫
        let (status, _, body) = request_method(port, &host, "PUT", "/api/beatmap/cache", &[]).await;
        assert_eq!(status, 405);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("METHOD_NOT_ALLOWED"), "{text}");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/beatmap/cache/status`：五种方法都回 200（JS 无方式守卫），应答体是那五个键。
    ///
    /// 缓存目录钉在临时目录里，盘符判定走"允许"分支 —— 真正的 C 盘 / 盘不在两种
    /// 组合由 `mineradio-core` 的 20 条回放钉着，这里只验"handler 认领了这条路由"。
    #[tokio::test]
    async fn beatmap_cache_status_answers_every_method() {
        let dir = fixture_dir();
        let cache = dir.join("beatmaps");
        let handle = start_with_beat_cache(dir.clone(), cache.clone())
            .await
            .unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        for method in ["GET", "POST", "PUT", "DELETE", "HEAD"] {
            let (status, _, body) =
                request_method(port, &host, method, "/api/beatmap/cache/status", &[]).await;
            assert_eq!(status, 200, "{method} 应当 200（无方式守卫）");
            if method == "HEAD" {
                continue; // HEAD 无响应体
            }
            let text = String::from_utf8_lossy(&body).to_string();
            // 五个键都在，且不是 501 桩。
            for key in ["enabled", "dir", "drive", "reason", "mode"] {
                assert!(
                    text.contains(&format!("\"{key}\":")),
                    "{method} 缺 {key}：{text}"
                );
            }
            assert!(
                !text.contains("NOT_IMPLEMENTED"),
                "{method} 落到了 501 桩：{text}"
            );
        }

        // 键序与 JS 一致（serde_json 开了 preserve_order）。
        let (_, _, body) = request(port, &host, "/api/beatmap/cache/status", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        let order: Vec<usize> = ["enabled", "dir", "drive", "reason", "mode"]
            .iter()
            .map(|key| text.find(&format!("\"{key}\":")).expect("键存在"))
            .collect();
        assert!(
            order.windows(2).all(|pair| pair[0] < pair[1]),
            "键序应为 enabled/dir/drive/reason/mode：{text}"
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/cuefield/feedback` 的完整往返：空统计 → 追加 → 统计变非空 → 非法 rating → 405。
    ///
    /// 反馈文件落在 `<public_dir 的父目录>/data/cuefield-feedback.jsonl`，
    /// `/api/search`：**handler 认领了这条路由**，且失败形态是 `{error, songs: []}`。
    ///
    /// 真的出网会打 `music.163.com` —— 沙箱里不通，CI 里也不该依赖外网。所以这里
    /// 只验「不再落 501 桩」与「失败时给的是 500 + 空列表」：无论 TLS 后端可用与否，
    /// 这两条都成立（连不上 → `Err` → 500）。
    ///
    /// 编排本身由 `mineradio-core` 的 30 条回放钉着。
    #[tokio::test]
    async fn search_route_is_claimed_and_fails_softly() {
        let dir = fixture_dir();
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/search?keywords=x", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            !text.contains("\"reason\":\"NOT_IMPLEMENTED\""),
            "落到了 501 桩：{text}"
        );
        // 出不去就 500 + 空列表；万一真连上了 200 —— 两种都不该是 501。
        assert!(
            status == 500 || status == 200,
            "应当是 500（连不上）或 200（意外连通），实际 {status}：{text}"
        );
        let value: serde_json::Value = serde_json::from_str(&text).expect("应答是 JSON");
        assert!(value["songs"].is_array(), "songs 应当是数组：{text}");
        if status == 500 {
            assert!(value["error"].is_string(), "500 时该带 error：{text}");
            assert_eq!(
                value["songs"].as_array().map(Vec::len),
                Some(0),
                "500 时 songs 应当为空"
            );
        }

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/lyric`：缺 id 回 400；带 id 时不再落 501 桩。
    ///
    /// 真出网会打 `music.163.com`，沙箱里不通 —— 所以只验「认领了路由」与「缺参 400」。
    /// 编排与缓存由 `mineradio-core` 的 13 条回放 + 9 条缓存单测钉着。
    #[tokio::test]
    async fn lyric_route_requires_id_and_is_claimed() {
        let dir = fixture_dir();
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 缺 id → 400 + `Missing song id`
        let (status, _, body) = request(port, &host, "/api/lyric", &[]).await;
        assert_eq!(status, 400);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("Missing song id"), "{text}");
        assert!(text.contains("\"lyric\":\"\""), "该带空 lyric 字段：{text}");

        // 2) 空 id 也算缺
        let (status, _, body) = request(port, &host, "/api/lyric?id=", &[]).await;
        assert_eq!(status, 400);
        assert!(String::from_utf8_lossy(&body).contains("Missing song id"));

        // 3) 带 id → 不再是 501 桩
        let (status, _, body) = request(port, &host, "/api/lyric?id=123", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            !text.contains("\"reason\":\"NOT_IMPLEMENTED\""),
            "落到了 501 桩：{text}"
        );
        // 出不去给 500 + 空 lyric；万一连通了 200。两种都不该是 501。
        assert!(status == 500 || status == 200, "实际 {status}：{text}");
        let value: serde_json::Value = serde_json::from_str(&text).expect("应答是 JSON");
        assert!(value.get("lyric").is_some(), "该带 lyric 字段：{text}");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/album/detail`：缺 id 回 400；带 id 时不再落 501 桩。
    #[tokio::test]
    async fn album_detail_route_requires_id_and_is_claimed() {
        let dir = fixture_dir();
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 缺 id → 400 + `Missing album id`
        let (status, _, body) = request(port, &host, "/api/album/detail", &[]).await;
        assert_eq!(status, 400);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("Missing album id"), "{text}");
        assert!(text.contains("\"album\":null"), "该带 album:null：{text}");

        // 2) `albumId` 也算（JS 的第二个回退）
        let (status, _, body) = request(port, &host, "/api/album/detail?albumId=1", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            !text.contains("\"reason\":\"NOT_IMPLEMENTED\""),
            "落到了 501 桩：{text}"
        );
        assert!(status == 200 || status == 500, "实际 {status}：{text}");

        // 3) 带 id → 不再是 501 桩
        let (status, _, body) = request(port, &host, "/api/album/detail?id=32311", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            !text.contains("\"reason\":\"NOT_IMPLEMENTED\""),
            "落到了 501 桩：{text}"
        );
        assert!(status == 200 || status == 500, "实际 {status}：{text}");
        let value: serde_json::Value = serde_json::from_str(&text).expect("应答是 JSON");
        assert!(value.get("songs").is_some(), "该带 songs：{text}");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/podcast/hot`：认领了路由，失败形态是 `{error, podcasts: []}`。
    ///
    /// 真出网会打 `music.163.com`，沙箱里不通 —— 只验「不再落 501 桩」。
    #[tokio::test]
    async fn podcast_hot_route_is_claimed_and_fails_softly() {
        let dir = fixture_dir();
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/podcast/hot", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            !text.contains("\"reason\":\"NOT_IMPLEMENTED\""),
            "落到了 501 桩：{text}"
        );
        assert!(status == 200 || status == 500, "实际 {status}：{text}");
        let value: serde_json::Value = serde_json::from_str(&text).expect("应答是 JSON");
        assert!(value.get("podcasts").is_some(), "该带 podcasts：{text}");
        if status == 500 {
            assert_eq!(
                value["podcasts"].as_array().map(Vec::len),
                Some(0),
                "500 时 podcasts 应当为空"
            );
        }

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/artist/detail`：缺 id 回 400；带 id 时不再落 501 桩。
    #[tokio::test]
    async fn artist_detail_route_requires_id_and_is_claimed() {
        let dir = fixture_dir();
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/artist/detail", &[]).await;
        assert_eq!(status, 400);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("Missing artist id"), "{text}");

        let (status, _, body) = request(port, &host, "/api/artist/detail?id=6452", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            !text.contains("\"reason\":\"NOT_IMPLEMENTED\""),
            "落到了 501 桩：{text}"
        );
        assert!(status == 200 || status == 500, "实际 {status}：{text}");
        let value: serde_json::Value = serde_json::from_str(&text).expect("应答是 JSON");
        assert!(value.get("songs").is_some(), "该带 songs：{text}");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/playlist/tracks`：缺 id 回 400；带 id 时不再落 501 桩。
    #[tokio::test]
    async fn playlist_tracks_route_requires_id_and_is_claimed() {
        let dir = fixture_dir();
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/playlist/tracks", &[]).await;
        assert_eq!(status, 400);
        assert!(String::from_utf8_lossy(&body).contains("Missing playlist id"));

        // 分页路径
        let (status, _, body) =
            request(port, &host, "/api/playlist/tracks?id=1&limit=2", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            !text.contains("\"reason\":\"NOT_IMPLEMENTED\""),
            "落到了 501 桩：{text}"
        );
        assert!(status == 200 || status == 500, "实际 {status}：{text}");

        // 全量路径（不传 limit/offset）
        let (status, _, body) = request(port, &host, "/api/playlist/tracks?id=1", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            !text.contains("\"reason\":\"NOT_IMPLEMENTED\""),
            "落到了 501 桩：{text}"
        );
        assert!(status == 200 || status == 500, "实际 {status}：{text}");
        let value: serde_json::Value = serde_json::from_str(&text).expect("应答是 JSON");
        assert!(value.get("tracks").is_some(), "该带 tracks：{text}");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/song/url`：认领了路由，带 id 时不再落 501 桩。
    #[tokio::test]
    async fn song_url_route_is_claimed() {
        let dir = fixture_dir();
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/song/url?id=1&quality=hires", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            !text.contains("\"reason\":\"NOT_IMPLEMENTED\""),
            "落到了 501 桩：{text}"
        );
        assert!(status == 200 || status == 500, "实际 {status}：{text}");
        let value: serde_json::Value = serde_json::from_str(&text).expect("应答是 JSON");
        // 登录态字段总是叠上去的。
        assert!(value.get("loggedIn").is_some(), "该带 loggedIn：{text}");
        assert!(value.get("vipLabel").is_some(), "该带 vipLabel：{text}");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/api/login/status`：没有 `.cookie` 时**一次出网都不发**，直接给未登录体。
    ///
    /// 这里不复用 [`fixture_dir`]：它的父目录是系统临时目录，`cookie_path` 会指到
    /// `%TEMP%\.cookie` —— 机器上万一有那个文件，这条测试就会飘。所以自己起一层
    /// `<tmp>/mineradio-login-<pid>-<n>/public`，父目录里确定没有 `.cookie`。
    #[tokio::test]
    async fn login_status_route_is_logged_out_without_cookie() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "mineradio-login-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let dir = root.join("public");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), b"<html>LOGIN-FIXTURE</html>").unwrap();

        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/login/status", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            !text.contains("\"reason\":\"NOT_IMPLEMENTED\""),
            "落到了 501 桩：{text}"
        );
        assert_eq!(status, 200, "实际 {status}：{text}");
        let value: serde_json::Value = serde_json::from_str(&text).expect("应答是 JSON");
        assert_eq!(value["loggedIn"], serde_json::json!(false));
        // 没有 cookie 时**不带** `hasCookie`（`getLoginInfo` 早退体里没有这个键）。
        assert!(value.get("hasCookie").is_none(), "不该带 hasCookie：{text}");
        assert_eq!(value["vipType"], serde_json::json!(0));
        assert_eq!(value["vipLevel"], serde_json::json!("none"));
        assert_eq!(value["vipLabel"], serde_json::json!("无VIP"));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 起一个只有 `public/` 的空站点，父目录里确定没有 `.cookie`。
    ///
    /// 与上面那条测试同理：`fixture_dir()` 的父目录是 `%TEMP%`，机器上万一有
    /// `%TEMP%\.cookie`，`cookie_path` 就会读到它，登录相关的测试会飘。
    fn isolated_public_dir(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let dir = root.join("public");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), b"<html>LOGIN-FIXTURE</html>").unwrap();
        (root, dir)
    }

    fn parse_body(body: &[u8]) -> serde_json::Value {
        serde_json::from_slice(body).expect("应答是 JSON")
    }

    /// `/api/login/qr/create`：纯本地算，`key` 原样进 URL。
    ///
    /// 🔴 缺 `key` 与 `?key=` 是两回事：前者 `searchParams.get` 返回 `null`，
    /// 模板串拼成 `codekey=null`；后者是空串。两者都不能报错。
    #[tokio::test]
    async fn qr_create_route_builds_data_url_locally() {
        let (root, dir) = isolated_public_dir("mineradio-qr-create");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/login/qr/create?key=abc", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(
            value["url"],
            serde_json::json!("https://music.163.com/login?codekey=abc")
        );
        // JS 出 PNG、这边出 SVG（见 netease_login_qr.rs 头注释），只钉形态。
        assert!(
            value["img"]
                .as_str()
                .unwrap_or("")
                .starts_with("data:image/svg+xml;base64,"),
            "img 不是 data URL：{value}"
        );

        let (status, _, body) = request(port, &host, "/api/login/qr/create", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body)["url"],
            serde_json::json!("https://music.163.com/login?codekey=null")
        );

        let (status, _, body) = request(port, &host, "/api/login/qr/create?key=", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            parse_body(&body)["url"],
            serde_json::json!("https://music.163.com/login?codekey=")
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/login/cookie`：缺 `MUSIC_U` 直接 400，且**一次出网都不发**。
    ///
    /// 顺带验两条解析兜底：JSON body 与表单 body 都要能走到校验（而不是 500）。
    #[tokio::test]
    async fn login_cookie_route_rejects_cookie_without_music_u() {
        let (root, dir) = isolated_public_dir("mineradio-login-cookie");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        for body in [r#"{"cookie":"__csrf=x"}"#, "csrf=x"] {
            let (status, _, raw) =
                request_body(port, &host, "POST", "/api/login/cookie", body).await;
            let text = String::from_utf8_lossy(&raw).to_string();
            assert_eq!(status, 400, "body={body} 实际 {status}：{text}");
            let value = parse_body(&raw);
            assert_eq!(value["loggedIn"], serde_json::json!(false));
            assert_eq!(value["error"], serde_json::json!("INVALID_NETEASE_COOKIE"));
            assert_eq!(
                value["message"],
                serde_json::json!("网易云 cookie 缺少 MUSIC_U")
            );
        }

        // 校验失败不该落盘。
        assert!(
            !root.join(".cookie").exists(),
            "400 也写了 .cookie：{}",
            root.display()
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/platform/capabilities`：六家平台齐全，汽水四位随 `.qishui-cookie` 变化。
    ///
    /// 这张表决定前端「收藏 / 点赞 / 评论」按钮是否可见，所以两层都验：
    /// 1. 没有汽水凭据时六家都在、汽水四位是 `false`（表本身不能因为缺凭据而变形）；
    /// 2. 写入一份含 `sessionid=` 的汽水 cookie 后，四位变 `true` —— 顺带钉住
    ///    「api 层判定不要求 `=` 后有值」这件事（扫码层那条是相反的，见 core 单测）。
    #[tokio::test]
    async fn platform_capabilities_reads_qishui_cookie() {
        let (root, dir) = isolated_public_dir("mineradio-platform-capabilities");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/platform/capabilities", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        let platforms: Vec<&str> = value
            .as_object()
            .expect("应答是对象")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            platforms,
            ["netease", "qq", "kugou", "qishui", "spotify", "applemusic"]
        );
        assert_eq!(value["qishui"]["likeWrite"], serde_json::json!(false));

        // 键在、值为空 —— api 层算已登录。
        std::fs::write(root.join(".qishui-cookie"), "sessionid=\n").unwrap();
        let (status, _, body) = request(port, &host, "/api/platform/capabilities", &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        for field in ["likeWrite", "albumCollect", "commentsRead", "commentsWrite"] {
            assert_eq!(
                value["qishui"][field],
                serde_json::json!(true),
                "{field} 应当随汽水 cookie 变 true"
            );
        }
        // 别家不受影响。
        assert_eq!(value["netease"]["likeWrite"], serde_json::json!(true));
        assert_eq!(value["qq"]["likeWrite"], serde_json::json!(false));

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/weather/ip-location`：这条**真的要出网**（ipwho.is），所以只验「接了、不是 501」。
    ///
    /// 沙箱里出网不一定通，因此成功与失败两种形状都接受 ——
    /// 关键是它**不能落到 501 桩**，且失败形状必须是 `{ok:false, error:<字符串>, location:null}`。
    /// 「什么算失败」的那一层（`success` 显式 false / `Number(null)=0` / 缺键是 NaN）
    /// 由 `mineradio-core` 的 18 条回放钉着，不在这里重复。
    #[tokio::test]
    async fn weather_ip_location_route_is_not_a_stub() {
        let (root, dir) = isolated_public_dir("mineradio-weather-ip");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/weather/ip-location", &[]).await;
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(!text.contains("NOT_IMPLEMENTED"), "落到了 501 桩：{text}");
        assert!(
            status == 200 || status == 500,
            "状态码意外：{status} {text}"
        );

        let value = parse_body(&body);
        assert_eq!(value["ok"], serde_json::json!(status == 200));
        if status == 500 {
            assert!(
                value["error"].is_string(),
                "失败时 error 必须是字符串：{text}"
            );
            assert_eq!(value["location"], serde_json::Value::Null);
        } else {
            // 成功时八个字段都在，且 provider 恒定。
            for key in [
                "provider",
                "city",
                "region",
                "country",
                "latitude",
                "longitude",
                "timezone",
                "ip",
            ] {
                assert!(
                    !value["location"][key].is_null() || key == "ip",
                    "{key} 缺失：{text}"
                );
            }
            assert_eq!(value["location"]["provider"], serde_json::json!("ipwho.is"));
        }

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `/api/podcast/{detail,programs}`：缺 rid 的 400 **一次出网都不发**。
    ///
    /// 两条的错误形状不同（detail 只给 `error`；programs 还带 `programs: []`），
    /// 而 `?id=` 空串要继续看 `rid` —— 这条用「空 id + 有 rid」验「不是 400」，
    /// 剩下的交给真上游（沙箱里出不通也只会得到一个 500，不会落到 501 桩）。
    #[tokio::test]
    async fn podcast_detail_and_programs_reject_missing_rid() {
        let (root, dir) = isolated_public_dir("mineradio-podcast-detail");
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 缺 rid → 400，形状各不相同。
        let (status, _, body) = request(port, &host, "/api/podcast/detail", &[]).await;
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["error"], serde_json::json!("Missing podcast id"));
        assert!(
            value.get("podcast").is_none(),
            "400 不该带 podcast 键：{value}"
        );

        let (status, _, body) = request(port, &host, "/api/podcast/programs", &[]).await;
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
        let value = parse_body(&body);
        assert_eq!(value["error"], serde_json::json!("Missing podcast id"));
        assert_eq!(value["programs"], serde_json::json!([]));

        // `?id=` 空串 + `?rid=` → 走 rid，不是 400（出网与否都可能，但绝不是 501）。
        for path in [
            "/api/podcast/detail?rid=3001",
            "/api/podcast/programs?id=&rid=3001",
        ] {
            let (status, _, body) = request(port, &host, path, &[]).await;
            let text = String::from_utf8_lossy(&body).to_string();
            assert!(
                !text.contains("NOT_IMPLEMENTED"),
                "{path} 落到了 501 桩：{text}"
            );
            assert_ne!(status, 400, "{path} 不该被判成缺 id：{text}");
        }

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 会左右「更新配置」的环境变量：CI 上 `GITHUB_REPOSITORY` 必然存在，
    /// 会让 handler 认为已配置仓库。这里在用例期间清空、结束还原。
    struct UpdateEnvGuard {
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl UpdateEnvGuard {
        fn clear() -> Self {
            const KEYS: [&str; 10] = [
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
            let saved = KEYS
                .iter()
                .map(|key| (*key, std::env::var_os(key)))
                .collect();
            for key in KEYS {
                std::env::remove_var(key);
            }
            Self { saved }
        }
    }

    impl Drop for UpdateEnvGuard {
        fn drop(&mut self) {
            for (key, value) in &self.saved {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    /// `/api/update/latest`：没配仓库时**一次出网都不发**，直接给本地兜底。
    ///
    /// `fixture_dir()` 里没有 `package.json`，所以 `readUpdateConfig({})` 得到
    /// `configured: false` —— 这条正好验「不出网」的早退分支，也就不会在 CI 里真的
    /// 去打 GitHub（沙箱里 api.github.com 出网是不通的，真打会让测试变脆）。
    ///
    /// 三条线路的降级链本身由 `mineradio-core` 的 32 条编排级回放钉着，这里只验
    /// 「handler 认领了这条路由、应答形态对、且没落到 501 桩」。
    #[tokio::test]
    async fn update_latest_without_config_never_touches_the_network() {
        let _env = UpdateEnvGuard::clear();
        let dir = fixture_dir();
        let handle = start(dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/api/update/latest", &[]).await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(!text.contains("NOT_IMPLEMENTED"), "落到了 501 桩：{text}");

        let value: serde_json::Value = serde_json::from_str(&text).expect("应答是 JSON");
        // 没配仓库 → configured=false、不提示更新、版本号回落到当前版本。
        assert_eq!(value["configured"], serde_json::json!(false));
        assert_eq!(value["updateAvailable"], serde_json::json!(false));
        assert_eq!(value["preview"], serde_json::json!(false));
        // 版本号取 `package.json` 或 DEFAULT_VERSION。
        assert!(
            value["currentVersion"].is_string(),
            "currentVersion 应当是字符串：{text}"
        );
        assert_eq!(value["latestVersion"], value["currentVersion"]);
        // 键序与 JS 一致。
        let order: Vec<usize> = [
            "configured",
            "preview",
            "updateAvailable",
            "currentVersion",
            "latestVersion",
            "release",
        ]
        .iter()
        .map(|key| text.find(&format!("\"{key}\":")).expect("键存在"))
        .collect();
        assert!(
            order.windows(2).all(|pair| pair[0] < pair[1]),
            "键序应为 configured/preview/updateAvailable/currentVersion/latestVersion/release：{text}"
        );

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `fixture_dir()` 是临时目录，所以天然隔离、不会碰仓库里的 `data/`。
    #[tokio::test]
    async fn cuefield_feedback_round_trip_and_method_guard() {
        let dir = fixture_dir();
        let file = dir.join("data").join("cuefield-feedback.jsonl");
        let handle = start_with_cuefield_feedback(dir.clone(), file.clone())
            .await
            .unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 文件不存在 → 空统计（JS 的 `fs.existsSync ? read : ''`）
        let (status, _, body) = request(port, &host, "/api/cuefield/feedback", &[]).await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("\"ok\":true"), "{text}");
        assert!(text.contains("\"total\":0"), "{text}");
        assert!(text.contains("\"passRate\":0"), "{text}");

        // 2) 追加一条 rating=2（failed）
        let payload = r#"{"rating":2,"note":"太赶","pair":{"fromTitle":"晴天","toTitle":"稻香"},"transition":{"transitionRecipe":"crossfade","tier":"gold","risks":["tempo"]}}"#;
        let (status, _, body) =
            request_body(port, &host, "POST", "/api/cuefield/feedback", payload).await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("\"ok\":true"), "{text}");
        assert!(
            text.contains("\"schema\":\"cuefield-feedback-v2\""),
            "{text}"
        );
        assert!(text.contains("\"rating\":2"), "{text}");
        // createdAt 是 ISO 串。
        assert!(text.contains("\"createdAt\":\"20"), "{text}");

        // 3) 再追加一条 rating=1（passed），然后读统计
        let payload = r#"{"rating":1,"pair":{"fromTitle":"北京","toTitle":"上海"},"transition":{"transitionRecipe":"hard-cut","tier":"silver"}}"#;
        let (status, _, _) =
            request_body(port, &host, "POST", "/api/cuefield/feedback", payload).await;
        assert_eq!(status, 200);

        let (status, _, body) = request(port, &host, "/api/cuefield/feedback", &[]).await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("\"total\":2"), "{text}");
        assert!(text.contains("\"passRate\":0.5"), "{text}");
        // 桶键：中文歌名的 byPair（collation 由 core 的 274 条回放钉着）。
        assert!(text.contains("晴天 -> 稻香"), "{text}");
        assert!(text.contains("北京 -> 上海"), "{text}");
        // failedSamples 只收 rating != 1。
        assert!(text.contains("\"note\":\"太赶\""), "{text}");

        // 4) 非法 rating → 400 + RATING_MUST_BE_1_2_OR_3
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/cuefield/feedback",
            r#"{"rating":9}"#,
        )
        .await;
        assert_eq!(status, 400);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("RATING_MUST_BE_1_2_OR_3"), "{text}");

        // 5) pair 显式 null → 400 + 稳定码（JS 抛 V8 TypeError，文本随版本变）
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/cuefield/feedback",
            r#"{"rating":1,"pair":null}"#,
        )
        .await;
        assert_eq!(status, 400);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("CUEFIELD_NULL_ARGUMENT"), "{text}");

        // 6) 坏 JSON 请求体 → 400
        let (status, _, body) =
            request_body(port, &host, "POST", "/api/cuefield/feedback", "{not json").await;
        assert_eq!(status, 400);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("CUEFIELD_FEEDBACK_SAVE_FAILED"), "{text}");

        // 7) 非法 rating 不该落盘：文件仍然只有 2 行。
        let written = std::fs::read_to_string(&file).expect("反馈文件已建");
        assert_eq!(written.lines().count(), 2, "只应有两条成功记录：{written}");

        // 8) PUT / DELETE → 405
        for method in ["PUT", "DELETE"] {
            let (status, _, body) =
                request_method(port, &host, method, "/api/cuefield/feedback", &[]).await;
            assert_eq!(status, 405, "{method} 应当 405");
            let text = String::from_utf8_lossy(&body).to_string();
            assert!(text.contains("METHOD_NOT_ALLOWED"), "{text}");
            assert!(
                !text.contains("NOT_IMPLEMENTED"),
                "{method} 落到了 501 桩：{text}"
            );
        }

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn missing_static_file_is_404_and_traversal_is_refused() {
        let dir = fixture_dir();
        let handle = start_with_port(0, dir.clone()).await.unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        let (status, _, body) = request(port, &host, "/nope.js", &[]).await;
        assert_eq!(status, 404, "不存在的静态文件必须 404");
        assert_eq!(String::from_utf8_lossy(&body), "Not Found");

        // `public/` 的兄弟目录里放一个"机密"文件，确认 `..` 拿不到它
        let secret = dir
            .parent()
            .unwrap()
            .join(format!("mineradio-secret-{}.txt", std::process::id()));
        std::fs::write(&secret, b"TOP-SECRET").unwrap();
        let name = secret.file_name().unwrap().to_str().unwrap().to_string();
        let (status, _, body) = request(port, &host, &format!("/../{name}"), &[]).await;
        assert_eq!(status, 404, "路径穿越必须 404");
        assert!(!String::from_utf8_lossy(&body).contains("TOP-SECRET"));
        let _ = std::fs::remove_file(&secret);

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn listen_report_route_reports_rejections_like_js() {
        let dir = fixture_dir();
        let journal = dir.join("listen-sync-journal.json");
        let handle = start_with_listen_sync(dir.clone(), journal.clone())
            .await
            .unwrap();
        let port = handle.addr.port();
        let host = format!("127.0.0.1:{port}");

        // 1) 形状合法但没登录：JS 回 200 + accepted:true + *_LOGIN_REQUIRED（不是 401）
        let (status, headers, body) = request_body(
            port,
            &host,
            "POST",
            "/api/listen/report",
            r#"{"provider":"netease","song":{"id":123,"type":"song","source":"netease"},"sessionId":"session-aaaa","listenMs":150000,"durationMs":180000}"#,
        )
        .await;
        assert_eq!(status, 200, "未登录是软失败");
        assert_eq!(
            header_of(&headers, "content-type").as_deref(),
            Some("application/json; charset=utf-8")
        );
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains(r#""accepted":true"#), "{text}");
        assert!(
            text.contains(r#""reason":"NETEASE_LOGIN_REQUIRED""#),
            "{text}"
        );
        assert!(text.contains(r#""platformSubmitted":false"#), "{text}");

        // 2) 汽水同理：没 cookie 直接判登录
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/listen/report",
            r#"{"provider":"qishui","song":{"id":"7123","type":"song","source":"qishui"},"sessionId":"session-bbbb","listenMs":150000,"durationMs":180000}"#,
        )
        .await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            text.contains(r#""reason":"QISHUI_LOGIN_REQUIRED""#),
            "{text}"
        );

        // 3) 别的平台：JS 也回 200，只是没得写
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/listen/report",
            r#"{"provider":"spotify","song":{"id":"x","type":"song","source":"spotify"},"sessionId":"session-cccc","listenMs":150000,"durationMs":180000}"#,
        )
        .await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            text.contains(r#""reason":"PLATFORM_DURATION_WRITE_UNAVAILABLE""#),
            "{text}"
        );

        // 4) 不满足门槛：200 + accepted:false + requiredMs
        let (status, _, body) = request_body(
            port,
            &host,
            "POST",
            "/api/listen/report",
            r#"{"provider":"netease","song":{"id":123,"type":"song"},"sessionId":"session-dddd","listenMs":1000,"durationMs":180000}"#,
        )
        .await;
        assert_eq!(status, 200);
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains(r#""accepted":false"#), "{text}");
        assert!(text.contains("LISTEN_REPORT_NOT_ELIGIBLE"), "{text}");
        assert!(text.contains(r#""requiredMs":30000"#), "{text}");

        // 5) 空体 / 非对象体都归一成 {}，走同一分支，不 500
        for payload in ["", "[]", "not-json"] {
            let (status, _, body) =
                request_body(port, &host, "POST", "/api/listen/report", payload).await;
            assert_eq!(status, 200, "{payload}");
            let text = String::from_utf8_lossy(&body).to_string();
            assert!(text.contains("LISTEN_REPORT_NOT_ELIGIBLE"), "{text}");
        }

        // 6) 全是软失败：账本一条都没写
        assert!(!journal.exists(), "没有成功提交就不该落盘");

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
