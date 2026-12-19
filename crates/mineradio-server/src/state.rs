//! 进程内共享状态：[`AppState`]、CDP 会话别名与汽水扫码宿主后端 trait。
//!
//! 状态整体经 `axum::extract::State` 注入；字段 `pub(crate)` 供 `http`/`assets`/`handlers`
//! 直接读取。缓存类字段放在这一层是因为"handler 里现 new 一个等于没有缓存"（跨请求共享）。

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use mineradio_core::qishui_qr_login::QrLoginError;
use mineradio_log::{Fields, Level, Logger};
use serde_json::Value;

use super::config::GateConfig;

/// 主进程 ↔ 服务的共享状态。端口和 token 在绑定后才知道，所以整体走 State 注入。
#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) port: u16,
    /// `/internal/*` 的准入 token：一次性生成、随进程消失，渲染进程拿不到（不在 shim 里暴露）
    pub(crate) token: String,
    /// `public/` 的绝对路径
    pub(crate) public_dir: PathBuf,
    /// `/favicon.ico` 的实际文件。Electron 版把它指到 `build/icon.ico`（`public/` 里没有这个文件），
    /// 不照抄的话窗口控制台会多一条 404。
    pub(crate) favicon: Option<PathBuf>,
    /// 登录彩蛋门配置
    pub(crate) gate: GateConfig,
    /// `/api/app/version` 用的 `package.json`。启动时读一次（与 JS 的模块级
    /// `const APP_PACKAGE = readPackageInfo()` 一致）；读不到就是空对象，走兜底值。
    pub(crate) app_package: Arc<serde_json::Value>,
    /// beatmap 缓存目录。`None` = 按 `MINERADIO_BEAT_CACHE_DIR` / 项目根推导
    /// （生产走这条）；`Some` 只出现在测试里，用来避开进程级环境变量。
    pub(crate) beat_cache_dir: Option<PathBuf>,
    /// cuefield 反馈文件。`None` = 按 `CUEFIELD_FEEDBACK_FILE` / 项目根推导
    /// （生产走这条）；`Some` 只出现在测试里 —— 否则会落到 `public_dir` 的**父目录**，
    /// 测试的临时目录之上，写到不该写的地方。
    pub(crate) cuefield_feedback_file: Option<PathBuf>,
    /// 出网客户端。`None` = TLS 后端初始化失败（正常不会出现），此时流类路由回 502。
    pub(crate) http: Option<Arc<mineradio_http::HttpClient>>,
    /// `/api/lyric` 的短时缓存（10 分钟 / 200 条）。与 JS 的模块级
    /// `lyricResponseCache` 一致 —— 进程内共享，跨请求命中。
    pub(crate) lyric_cache: Arc<mineradio_core::netease_lyric::LyricCache>,
    /// `/api/playlist/tracks` 的曲目索引缓存（10 分钟 / 8 条）。与 JS 的模块级
    /// `neteasePlaylistTrackIndexCache` 一致。
    pub(crate) track_index_cache: Arc<mineradio_core::netease_playlist_tracks::TrackIndexCache>,
    /// `/api/kugou/search` 的结果缓存（2 分钟 / 120 条）。与 JS 的模块级
    /// `kugouSearchCache` 一致：键里带身份（`vip|<sha256>:关键词:limit:offset`），
    /// 换账号就换命名空间。**必须放这层**：handler 里 new 一个等于每次请求都是新缓存。
    pub(crate) kugou_search_cache: Arc<mineradio_core::kugou_search::KugouSearchCache>,
    /// 日志出口；`None` = 这条链路没接日志（测试、裸跑服务）。
    pub(crate) logger: Option<Arc<Logger>>,
    /// `/api/listen/report` 的提交去重账本（`data/listen-sync-journal.json`）。
    ///
    /// 与 JS 的模块级 `listenSyncJournal` 一样进程内共享、启动时读一次；每次
    /// `rememberListenSyncSubmission` 落盘 600 条。放状态层而不是 handler 里：
    /// handler 现 new 一个等于每次请求都丢历史，重复提交就判不出来了。
    pub(crate) listen_journal: Arc<std::sync::Mutex<mineradio_core::listen_report::ListenJournal>>,
    /// QQ「我的喜欢」的封面缓存（userId → 封面 URL）。
    ///
    /// 与 JS 的模块级 `qqLikedPlaylistCoverByUser` 一致：翻页/刷新时用第一页记住的
    /// 封面当稳定封面，避免卡片封面在翻页时闪成默认图。放状态层的原因是 handler
    /// 里 new 一个等于每次请求都是空缓存。
    pub(crate) qq_liked_cover_cache:
        Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    /// `/api/kugou/song/url` 的进程级缓存（URL 15 分钟 + 会员探测 TTL）。
    ///
    /// 与 JS 的模块级 `kugouPlaybackUrlCache` / `kugouPlaybackVipCache` 一致：
    /// 跨请求命中才有意义（前端同一首歌反复点、翻页）。放 handler 里等于没有缓存。
    pub(crate) kugou_playback: Arc<mineradio_core::kugou_playback::KugouPlaybackState>,
    pub(crate) qishui_library: Arc<mineradio_core::qishui_library::QishuiLibraryCache>,
    /// 汽水剩余路由的进程级缓存（搜索 120s / 推荐流 90s / 歌词不失效）。
    pub(crate) qishui_extra: Arc<mineradio_core::qishui_extra::QishuiExtraCache>,
    /// `/api/audio` 的汽水解密缓存（96 MB / 按 at 淘汰）。与 JS 的模块级
    /// `qishuiAudioDecryptCache` 一致：跨请求命中才有意义，放 handler 里等于没有。
    pub(crate) qishui_audio_cache:
        Arc<std::sync::Mutex<mineradio_core::audio_proxy::QishuiAudioDecryptCache>>,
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
    pub(crate) qishui_qr: Arc<OnceLock<Arc<dyn QishuiQrBackend>>>,
    /// Apple Music 的歌词缓存（30 分钟 / 200 条）。与 JS 的模块级
    /// `appleMusicLyricCache` 一致：**不绑 requester**，换一次 API 实例仍然命中。
    pub(crate) apple_music_lyrics:
        Arc<std::sync::Mutex<mineradio_core::apple_music_api::LyricCache>>,
    /// Apple Music 的 companion 宿主客户端（WebView2 独立进程）。
    ///
    /// 这里放的是**客户端**，不是宿主本身：进程要等第一次请求才 spawn（`Companion`
    /// 的懒启动），没登录过 Apple Music 的用户永远不付这份开销。exe 不在盘上时
    /// [`mineradio_core::apple_music_host::Companion::available`] 为 `false`，六条路由
    /// 回 `APPLE_MUSIC_RUNTIME_UNAVAILABLE` —— 与 Electron 版「宿主没编出来」一致。
    pub(crate) apple_music_companion: Arc<mineradio_core::apple_music_host::Companion>,
    /// Spotify 官方客户机的 CDP 会话（`/api/spotify/client/*` 十条路由）。
    ///
    /// 与 JS 的模块级 `spotifyCdp = createSpotifyCdp(...)` 一致：进程内共享，端口、
    /// 状态缓存、播放去重都在这里。**必须放状态层**，handler 里 new 一个等于每次请求
    /// 都换端口、丢缓存。外层用 `std::sync::Mutex`：会话内部是 `Cell`/`RefCell`
    /// （单线程语义，和 JS 一致）→ `!Sync`，handler 不直接持有它跨 await，而是把一次
    /// 操作整体交给 `handlers::spotify_cdp_call` 里 `spawn_blocking` 的独立 runtime。
    pub(crate) spotify_cdp: Arc<std::sync::Mutex<SpotifyCdp>>,
}

/// `/api/spotify/client/*` 用的 CDP 会话类型别名：真实 WebSocket 传输 + 系统宿主。
pub(crate) type SpotifyCdp = mineradio_core::spotify_cdp_session::SpotifyCdp<
    mineradio_core::spotify_ws::SystemCdpHost,
    mineradio_core::spotify_ws::WsCdpTransport,
>;

impl AppState {
    /// 写日志的便捷入口：没有 logger 时是纯空转，调用点不用套 `if let`。
    pub(crate) fn log(&self, level: Level, event: &str, fields: Fields) {
        if let Some(logger) = &self.logger {
            logger.log(level, event, fields);
        }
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

/// 一个空的后端槽。桌面壳先拿它起服务，再在 `setup` 里 `set` 进真正的实现。
pub fn qishui_qr_slot() -> Arc<OnceLock<Arc<dyn QishuiQrBackend>>> {
    Arc::new(OnceLock::new())
}
