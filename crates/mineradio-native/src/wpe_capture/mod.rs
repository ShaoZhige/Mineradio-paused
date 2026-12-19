//! wpe_capture：用 GDI `PrintWindow` 抓 Wallpaper Engine 场景窗口 → JPEG → 本机 MJPEG HTTP 流。
//!
//! 这是 Electron 分支 `wallpaper-engine-capture-worker.js` + `capture-loop.ps1` 的 Rust 等价物，
//! 给 Tauri 壳层补上「真实壁纸画面」通道：Chromium 的 `getDisplayMedia` 抓不到 WPE
//! （实测报 `Could not start video source`），但 GDI `PrintWindow` 能抓到真实壁纸画面
//! （Electron 实测 1080p ≈ 38fps、≈ 83KB/帧）。
//!
//! 数据流：
//!
//! ```text
//!   WPE HWND ──PrintWindow(PW_CLIENTONLY|PW_RENDERFULLCONTENT，失败时 BitBlt 兜底)──▶ 内存 DC 位图
//!          ──GetDIBits(32bpp 顶朝下)──▶ BGRA 缓冲 ──bgra_to_rgb──▶ RGB
//!          ──jpeg-encoder──▶ JPEG ──覆盖写入 latest──▶ HTTP 线程 ──▶ multipart/x-mixed-replace
//! ```
//!
//! 关键约定（与 Electron 版一致）：
//!
//! - `fps` 默认 [`DEFAULT_FPS`]（40），夹在 15..=60；`quality` 默认 [`DEFAULT_QUALITY`]（70），夹在 40..=95；
//! - 抓帧线程只保留「最新一帧」（递增序号），消费慢时直接覆盖旧帧，不排队；
//! - 只监听 `127.0.0.1:<随机端口>`，路径 `GET /stream/<token>`，token 不符/路径不符一律 404；
//!   响应 `multipart/x-mixed-replace; boundary=frame`，每帧：
//!   `--frame\r\nContent-Type: image/jpeg\r\nContent-Length: N\r\n\r\n<JPEG>\r\n`；
//! - 另提供 `GET /health` → 200 `ok`，给壳层做探活；
//! - [`CaptureSession::stop`]（或 Drop）置停止标志、关闭监听端口与在连 socket、join 所有线程；
//!   accept 用非阻塞 + 5ms 小睡轮询，不会永久阻塞；
//! - 窗口无效/最小化/销毁/尺寸变化都不 panic：失败只跳过该帧并保留最近一帧，尺寸变化自动重建位图。
//!
//! 线程模型（一条 session = 三类线程，全部在 `stop()` 时 join）：
//!
//! - `wpe-capture-gdi`：`GetClientRect` → `PrintWindow` → `GetDIBits` → BGRA→RGB → JPEG → 发布最新帧；
//! - `wpe-capture-http`：非阻塞 accept 循环，把每个连接交给 `wpe-capture-client` 线程（最多 [`MAX_STREAM_CLIENTS`] 个）；
//! - `wpe-capture-client`：读请求头 → 路由 → 写普通响应，或循环写 MJPEG 帧（有新帧才写、按 fps 上限）。
//!
//! 只依赖 `std::net` 与纯 Rust 的 `jpeg-encoder`，不引入 tokio/axum 之类的大依赖。
//!
//! # 用法
//!
//! ```no_run
//! # fn demo(hwnd: isize) -> Result<(), String> {
//! let mut session = mineradio_native::wpe_capture::CaptureSession::start(hwnd, 40, 70)?;
//! let url = session.stream_url.clone(); // http://127.0.0.1:<port>/stream/<token>
//! // 壳层把 url 交给前端（<img src> / fetch 读 MJPEG），或自己轮询 session.latest_frame()。
//! // 不再需要时：
//! session.stop();
//! # Ok::<(), String>(())
//! # }
//! ```
//!
//! # 真机手动自测（默认不跑，需 `--ignored`）
//!
//! ```text
//!   cmd /c "ztest\cargo.bat test -p mineradio-native real_machine_list_capture_candidates -- --ignored --nocapture"
//!   set MINERADIO_WPE_TEST_HWND=0x...   （从上面的列表里挑 WPE 场景窗口；也可只启动 WPE 让它按标题猜）
//!   cmd /c "ztest\cargo.bat test -p mineradio-native real_machine_capture -- --ignored --nocapture"
//! ```
//!
//! 可选 `MINERADIO_WPE_TEST_JPEG=C:\Temp\wpe-frame.jpg` 把第一帧落盘，人工确认画面确实抓到了壁纸。

mod frame;
mod grabber;
mod http;
mod jpeg;

use core::ffi::c_void;
use std::fmt;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsWindow};

use frame::Shared;
use grabber::capture_loop;
use http::{generate_token, spawn_http_server};

pub use frame::{frame_part, CaptureStats, Frame, JpegBytes};
pub use grabber::bgra_to_rgb;
pub use http::{
    boundary_header, parse_stream_request, stream_response_head, StreamRoute, MAX_STREAM_CLIENTS,
    STREAM_BOUNDARY,
};
pub use jpeg::{encode_jpeg, jpeg_dimensions, DEFAULT_QUALITY, MAX_QUALITY, MIN_QUALITY};

// ---------------------------------------------------------------------------
// 可调常量（与 Electron 版 wallpaper-engine-capture-worker.js 对齐）
// ---------------------------------------------------------------------------

/// 期望 fps 默认值（Electron worker 默认 40；15..=60 之外会被夹取）。
pub const DEFAULT_FPS: u32 = 40;
/// fps 下限（与 worker 的 `clamp(fps, 15, 60)` 一致）。
pub const MIN_FPS: u32 = 15;
/// fps 上限。
pub const MAX_FPS: u32 = 60;

/// `PrintWindow` flags 默认 3 = `PW_CLIENTONLY(1) | PW_RENDERFULLCONTENT(2)`（参考脚本默认值）。
pub const DEFAULT_PRINT_FLAGS: u32 = 3;

// ---------------------------------------------------------------------------
// 公共数据类型
// ---------------------------------------------------------------------------

/// 启动抓帧会话的参数（[`CaptureSession::start_with_options`] 用；[`CaptureSession::start`] 用默认 flags）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureOptions {
    /// 期望抓帧/推送上限 fps；超出 15..=60 会被夹取。默认 40。
    pub fps: u32,
    /// JPEG quality；超出 40..=95 会被夹取。默认 70。
    pub quality: u8,
    /// `PrintWindow` flags；默认 [`DEFAULT_PRINT_FLAGS`]（3 = CLIENTONLY|RENDERFULLCONTENT），夹在 1..=3。
    /// 个别环境可试 1（只 CLIENTONLY）或 2（只 RENDERFULLCONTENT）排查兼容性，通常不需要改。
    pub print_flags: u32,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            fps: DEFAULT_FPS,
            quality: DEFAULT_QUALITY,
            print_flags: DEFAULT_PRINT_FLAGS,
        }
    }
}

// ---------------------------------------------------------------------------
// 选项归一化（fps / quality / PrintWindow flags）
// ---------------------------------------------------------------------------

/// 把期望 fps 夹到 15..=60。
fn normalize_fps(fps: u32) -> u32 {
    fps.clamp(MIN_FPS, MAX_FPS)
}

/// 把 JPEG quality 夹到 40..=95。
fn normalize_quality(quality: u8) -> u8 {
    quality.clamp(MIN_QUALITY, MAX_QUALITY)
}

/// 把 `PrintWindow` flags 夹到 1..=3（允许位组合：1=CLIENTONLY，2=RENDERFULLCONTENT）。
fn normalize_print_flags(flags: u32) -> u32 {
    flags.clamp(1, DEFAULT_PRINT_FLAGS)
}

// ---------------------------------------------------------------------------
// CaptureSession：公开入口
// ---------------------------------------------------------------------------

/// 一次抓帧 + MJPEG 服务会话。
///
/// - 创建：[`CaptureSession::start`]（或 [`CaptureSession::start_with_options`]）——绑定 127.0.0.1 随机端口、
///   起抓帧与 HTTP 线程，返回后 [`CaptureSession::stream_url`] 即可用；
/// - 停止：[`CaptureSession::stop`] 或 Drop —— 幂等，置停止标志、关闭监听与在连 socket、join 全部线程。
///
/// 线程安全：`CaptureSession` 自身只应由持有它的线程调用 `stop()`/Drop；里面的 `Frame` 快照与
/// `stats()` 可跨线程使用（`Frame: Send + Sync`，共享状态都是 `Arc<Shared>`）。
pub struct CaptureSession {
    /// 完整的本机 MJPEG 地址：`http://127.0.0.1:<port>/stream/<token>`。
    pub stream_url: String,
    /// 实际监听的端口（127.0.0.1 上随机分配）。
    pub port: u16,
    /// 24 位十六进制访问 token（路径里必须带对，否则 404）。
    pub token: String,
    /// 源窗口句柄。
    pub hwnd: isize,
    /// 实际生效的 fps（已夹到 15..=60）。
    pub fps: u32,
    /// 实际生效的 JPEG quality（已夹到 40..=95）。
    pub quality: u8,
    /// 实际生效的 `PrintWindow` flags（已夹到 1..=3）。
    pub print_flags: u32,
    shared: Arc<Shared>,
    capture_thread: Option<JoinHandle<()>>,
    http_thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for CaptureSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptureSession")
            .field("stream_url", &self.stream_url)
            .field("port", &self.port)
            .field("hwnd", &self.hwnd)
            .field("fps", &self.fps)
            .field("quality", &self.quality)
            .field("print_flags", &self.print_flags)
            .field("running", &self.is_running())
            .finish()
    }
}

impl CaptureSession {
    /// 启动抓帧会话（默认 `PrintWindow` flags = 3）：`fps` 夹到 15..=60（默认 40），`quality` 夹到 40..=95（默认 70）。
    ///
    /// 返回 `Err` 的常见原因：`hwnd == 0`、窗口不存在/已销毁、客户区为空（最小化）、GDI 资源创建失败、
    /// 端口绑定或线程创建失败。窗口尺寸暂时过小/过大不算启动失败（抓帧线程会自动等尺寸合法后开始）。
    pub fn start(hwnd: isize, fps: u32, quality: u8) -> Result<Self, String> {
        Self::start_with_options(
            hwnd,
            CaptureOptions {
                fps,
                quality,
                ..CaptureOptions::default()
            },
        )
    }

    /// 同 [`CaptureSession::start`]，但可指定 [`CaptureOptions`]（包括 `print_flags` 排查兼容性）。
    pub fn start_with_options(hwnd: isize, options: CaptureOptions) -> Result<Self, String> {
        if hwnd == 0 {
            return Err("wpe_capture: 源窗口句柄为空".to_string());
        }
        let fps = normalize_fps(options.fps);
        let quality = normalize_quality(options.quality);
        let print_flags = normalize_print_flags(options.print_flags);

        // 启动前先在调用方线程做一次窗口校验：无效句柄/最小化立刻 Err，不让线程默默空转。
        {
            let window = HWND(hwnd as *mut c_void);
            // SAFETY: 只读窗口状态；IsWindow 对任意句柄值都安全返回 BOOL。
            unsafe {
                if !IsWindow(Some(window)).as_bool() {
                    return Err(format!("wpe_capture: 源窗口句柄 0x{hwnd:x} 无效或已销毁"));
                }
                let mut rect = RECT::default();
                GetClientRect(window, &mut rect)
                    .map_err(|e| format!("wpe_capture: 读取源窗口客户区失败：{e}"))?;
                let width = rect.right - rect.left;
                let height = rect.bottom - rect.top;
                if width <= 0 || height <= 0 {
                    return Err(format!(
                        "wpe_capture: 源窗口客户区为空（{width}x{height}，可能已最小化）"
                    ));
                }
            }
        }

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|e| format!("wpe_capture: 绑定 127.0.0.1 随机端口失败：{e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("wpe_capture: 读取监听端口失败：{e}"))?
            .port();
        let token = generate_token();
        let stream_url = format!("http://127.0.0.1:{port}/stream/{token}");
        let shared = Shared::new();

        // 抓帧线程：ready 通道做启动握手（首次 GDI 资源创建失败/窗口消失能立刻把 Err 传回 start）。
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(0);
        let capture_shared = Arc::clone(&shared);
        let capture_thread = thread::Builder::new()
            .name("wpe-capture-gdi".to_string())
            .spawn(move || capture_loop(hwnd, fps, quality, print_flags, capture_shared, ready_tx))
            .map_err(|e| format!("wpe_capture: 启动抓帧线程失败：{e}"))?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            Ok(Err(reason)) => {
                shared.request_stop();
                let _ = capture_thread.join();
                return Err(reason);
            }
            Err(e) => {
                shared.request_stop();
                let _ = capture_thread.join();
                return Err(format!("wpe_capture: 抓帧线程启动未就绪：{e}"));
            }
        }

        // HTTP 线程。
        let http_shared = Arc::clone(&shared);
        let http_thread = match spawn_http_server(listener, token.clone(), http_shared, fps) {
            Ok(handle) => handle,
            Err(reason) => {
                shared.request_stop();
                let _ = capture_thread.join();
                return Err(reason);
            }
        };

        Ok(Self {
            stream_url,
            port,
            token,
            hwnd,
            fps,
            quality,
            print_flags,
            shared,
            capture_thread: Some(capture_thread),
            http_thread: Some(http_thread),
        })
    }

    /// 停止会话：幂等。置停止标志 → 关闭监听端口与所有在连 socket → join 抓帧/HTTP/连接线程。
    ///
    /// 返回后不会再抓到新帧、端口已关闭；`latest_frame()` 仍可读到最后一帧快照。
    pub fn stop(&mut self) {
        self.shared.request_stop();
        if let Some(handle) = self.capture_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.http_thread.take() {
            let _ = handle.join();
        }
    }

    /// 是否仍在运行（还没调用 `stop()`；抓帧线程正常在跑）。
    pub fn is_running(&self) -> bool {
        !self.shared.is_stopped()
    }

    /// 取最近一帧快照（没有则 `None`）；不排队、不阻塞。
    pub fn latest_frame(&self) -> Option<Frame> {
        self.shared.latest_frame()
    }

    /// 等一帧序号大于 `after_seq` 的新帧；超时或已停止返回 `None`。
    ///
    /// 例：`let mut last = 0; loop { if let Some(f) = session.wait_for_frame(last, Duration::from_secs(1)) { last = f.seq; ... } }`
    pub fn wait_for_frame(&self, after_seq: u64, timeout: Duration) -> Option<Frame> {
        self.shared.wait_for_frame_after(after_seq, timeout)
    }

    /// 运行统计快照（见 [`CaptureStats`]）。
    pub fn stats(&self) -> CaptureStats {
        self.shared.stats_snapshot()
    }

    /// 最近一次抓帧失败的原因（成功发布新帧后清空）；正常运行时为 `None`。
    pub fn last_error(&self) -> Option<String> {
        self.shared.last_error()
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests;
