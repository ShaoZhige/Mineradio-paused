//! Mineradio 的本地 HTTP 服务。
//!
//! 三件事：
//!
//! 1. 静态托管 `public/`（前端逐字节不动，这里只是"换台服务器发同样的字节"）→ [`assets`]
//! 2. `/api/*` 按 [`mineradio_core::api_routes`] 的路由表判定（方法守卫、彩蛋门），
//!    再交给 `handlers::routes::ROUTES` 里声明的 handler → [`http`] + [`handlers`]
//! 3. `/internal/*` 用一次性 token 保护，作为主进程与服务的私聊通道 → [`http`]
//!
//! 模块分工：
//! - `lib.rs`（本文件）：进程生命周期与公开入口（`start*`、`ServerHandle`、宿主 trait 重导出）
//! - `config.rs`：启动期配置/路径解析（彩蛋门、数据根、favicon、`package.json`、账本落点）
//! - `state.rs`：`AppState` 与共享状态类型、汽水扫码宿主 trait
//! - `http.rs`：`/api/*` 判定→分发、`/internal/ping`、前置 `guard`
//! - `assets.rs`：静态资源条件请求（ETag/304）、`/favicon.ico`、404
//! - `handlers/`：`/api` 路由表与各域 handler（见 `handlers/mod.rs` / `handlers/routes.rs`）
//! - `tests.rs`：真实起服务的集成测试（原 `lib.rs` 内联测试原样搬出）
//!
//! 这个 crate **不依赖 tauri**：`cargo run -p mineradio-server` 就能起来，配合 curl 验证渲染前的
//! 静态链路；同样的 `start()` 被 `src-tauri` 直接调用。
//!
//! 静态部分没有用 `tower-http` 的 `ServeDir`：它的 ETag 格式（`"<mtime>.<nanos>-<size>"`）和
//! 后缀取法（`mime_guess`，`.js` 给 `text/javascript`）都与 Electron 版不同。P2 的目标是行为
//! 一致，所以这里直接调 `mineradio_core::static_assets`，与 `server/static-assets.js` 对齐。

mod api;
mod assets;
mod config;
mod custom_source;
mod handlers;
mod http;
mod qishui_host;
mod spotify_partner_mod;
pub mod spotify_store;
mod spotify_web;
mod state;

#[cfg(test)]
mod tests;

pub use assets::default_public_dir;
pub use custom_source::{
    set_custom_source_resolver, CustomSourceRequest, CustomSourceResolver, ResolveFuture,
};
pub use state::{qishui_qr_slot, QishuiQrBackend, QrFuture};

pub(crate) use config::configured_data_root;
pub(crate) use state::SpotifyCdp;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use anyhow::Context;
use axum::middleware;
use axum::routing::any;
use axum::Router;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use mineradio_log::{Fields, Logger};

use config::{default_favicon, read_package_json, resolve_listen_sync_file, GateConfig};
use state::AppState;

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
        // 初始端口走默认 9222（`MINERADIO_SPOTIFY_CDP_PORT` 环境变量未接）。
        spotify_cdp: Arc::new(std::sync::Mutex::new(SpotifyCdp::new(
            mineradio_core::spotify_ws::SystemCdpHost::new(),
            mineradio_core::spotify_ws::WsCdpTransport::new(),
            None,
        ))),
    };
    let token = state.token.clone();

    let app = Router::new()
        .route("/api", any(http::api_dispatch))
        .route("/api/{*rest}", any(http::api_dispatch))
        .route("/internal/ping", any(http::internal_ping))
        .fallback(assets::static_handler)
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(state, http::guard));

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
