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

use core::ffi::c_void;
use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindow};

// ---------------------------------------------------------------------------
// 可调常量（与 Electron 版 wallpaper-engine-capture-worker.js 对齐）
// ---------------------------------------------------------------------------

/// 期望 fps 默认值（Electron worker 默认 40；15..=60 之外会被夹取）。
pub const DEFAULT_FPS: u32 = 40;
/// fps 下限（与 worker 的 `clamp(fps, 15, 60)` 一致）。
pub const MIN_FPS: u32 = 15;
/// fps 上限。
pub const MAX_FPS: u32 = 60;

/// JPEG quality 默认值（worker 默认 70；40..=95 之外会被夹取）。
pub const DEFAULT_QUALITY: u8 = 70;
/// JPEG quality 下限。
pub const MIN_QUALITY: u8 = 40;
/// JPEG quality 上限。
pub const MAX_QUALITY: u8 = 95;

/// `PrintWindow` flags 默认 3 = `PW_CLIENTONLY(1) | PW_RENDERFULLCONTENT(2)`（参考脚本默认值）。
pub const DEFAULT_PRINT_FLAGS: u32 = 3;

/// MJPEG 的 multipart boundary 名称（`--frame`）。
pub const STREAM_BOUNDARY: &str = "frame";

/// 单个 HTTP 连接最多允许 16 个并发（MJPEG 长连接占一个；多出来的直接回 503）。
pub const MAX_STREAM_CLIENTS: usize = 16;

/// 客户区任一边小于 8px 视为「还没有可抓的画面」，跳过该帧（参考脚本同样在 w<8||h<8 时停手）。
const MIN_FRAME_SIDE: i32 = 8;
/// 单边上限（8K 宽 7680 远小于此值；纯防御，避免异常窗口尺寸撑爆内存）。
const MAX_FRAME_SIDE: i32 = 16_384;
/// 单帧像素数上限（8K=7680x4320≈33.2M；40M 足够覆盖 8K 并挡住离谱尺寸）。
const MAX_FRAME_PIXELS: u64 = 40_000_000;

/// accept 轮询间隔（listener 非阻塞；停止标志在下一次轮询被看到）。
const ACCEPT_POLL: Duration = Duration::from_millis(5);
/// 读请求头时单次 `read` 的阻塞上限（超时后检查停止标志 / 总 deadline）。
const REQUEST_READ_SLICE: Duration = Duration::from_millis(200);
/// 读完整个请求头的总 deadline（客户端连上不发数据时，最多占住 worker 这么久；stop 会提前 shutdown 叫醒）。
const REQUEST_HEAD_DEADLINE: Duration = Duration::from_secs(3);
/// 请求头大小上限。
const MAX_REQUEST_HEAD: usize = 16 * 1024;
/// `write_all` 的写超时（客户端完全不读时最多阻塞这么久；stop 也会 shutdown 叫醒）。
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// MJPEG 循环里等待新帧的单次切片（仅防御用；发布/停止都会 notify 立刻唤醒）。
const STREAM_WAIT_SLICE: Duration = Duration::from_millis(100);
/// 客户端太多时回 503 的写超时。
const SERVICE_BUSY_WRITE_TIMEOUT: Duration = Duration::from_millis(200);
/// 已满员时，为「多出来的连接」等请求头的最长时间（等不到就照样回 503 关连接）。
const BUSY_REQUEST_WAIT: Duration = Duration::from_millis(250);
/// token 的十六进制长度（12 字节 = 96 bit 随机量）。
const TOKEN_LEN: usize = 24;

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

/// 一帧不可变快照：JPEG 字节用 `Arc<[u8]>` 共享，`clone()` 很便宜（只加引用计数）。
#[derive(Clone)]
pub struct Frame {
    /// 递增序号，从 1 开始；`latest` 被覆盖时序号仍然单调增加，调用方可用它判断「有没有新帧」。
    pub seq: u64,
    /// 抓帧时源窗口客户区宽度（像素）。
    pub width: u32,
    /// 抓帧时源窗口客户区高度（像素）。
    pub height: u32,
    /// 完整 JPEG（SOI `FF D8` 开头、EOI `FF D9` 结尾）。
    pub jpeg: Arc<[u8]>,
    /// 开始抓这一帧（调用 `PrintWindow` 前）的时刻。
    pub captured_at: Instant,
}

impl Frame {
    /// JPEG 字节切片（等价于 `&frame.jpeg[..]`）。
    pub fn jpeg(&self) -> &[u8] {
        &self.jpeg
    }
}

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 不把整段 JPEG 打出来，只报长度。
        f.debug_struct("Frame")
            .field("seq", &self.seq)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("jpeg_bytes", &self.jpeg.len())
            .field("captured_at", &self.captured_at)
            .finish()
    }
}

/// 会话运行统计快照（`CaptureSession::stats()`）。全部是单调递增计数或最近一帧的观测值，便于真机诊断。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptureStats {
    /// 成功抓取、编码并写入 latest 的帧数。
    pub frames_published: u64,
    /// 被跳过的抓帧轮次（窗口最小化/销毁、客户区过小/过大、PrintWindow+BitBlt 都失败、编码失败等）。
    pub frames_skipped: u64,
    /// 建立过的 HTTP 连接总数（含 404 / health / 被拒的 503）。
    pub client_connections: u64,
    /// 通过 MJPEG 成功写给客户端的帧数（多客户端累加，同一帧发给两路算 2）。
    pub frames_sent: u64,
    /// 最近一帧的宽（像素）。
    pub last_width: u32,
    /// 最近一帧的高（像素）。
    pub last_height: u32,
    /// 最近一帧 JPEG 的字节数。
    pub last_jpeg_bytes: u32,
    /// 最近一帧「抓帧 + 转 RGB」耗时（微秒）。
    pub last_grab_us: u32,
    /// 最近一帧 JPEG 编码耗时（微秒）。
    pub last_encode_us: u32,
}

/// `GET` 请求的路由结果（[`parse_stream_request`] 的返回值）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamRoute {
    /// `GET /stream/<token>`：合法 MJPEG 流请求。
    Stream,
    /// `GET /health`：探活，返回 200 `ok\n`。
    Health,
    /// 路径不存在，或 token 不匹配（统一 404，不泄露 token 是否正确）。
    NotFound,
    /// 路径合法但方法不是 GET（405，带 `Allow: GET`）。
    MethodNotAllowed,
    /// 请求行格式不合法（400）。
    BadRequest,
}

// ---------------------------------------------------------------------------
// 纯逻辑：归一化 / 像素 / JPEG / 路由 / 报文拼接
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

/// 校验客户区尺寸，返回 `(宽, 高)`；过小/过大/为零都返回中文原因（调用方只跳过该帧，不 panic）。
fn validate_frame_size(width: i32, height: i32) -> Result<(u32, u32), String> {
    if width < MIN_FRAME_SIDE || height < MIN_FRAME_SIDE {
        return Err(format!(
            "客户区过小（{width}x{height}，至少 {MIN_FRAME_SIDE}x{MIN_FRAME_SIDE}）"
        ));
    }
    if width > MAX_FRAME_SIDE || height > MAX_FRAME_SIDE {
        return Err(format!(
            "客户区过大（{width}x{height}，单边上限 {MAX_FRAME_SIDE}）"
        ));
    }
    let pixels = u64::from(width as u32) * u64::from(height as u32);
    if pixels > MAX_FRAME_PIXELS {
        return Err(format!(
            "客户区像素数 {pixels} 超过上限 {MAX_FRAME_PIXELS}（{width}x{height}）"
        ));
    }
    Ok((width as u32, height as u32))
}

/// 能凑齐的整像素数：`min(width*height, bgra.len()/4)`，输入不足时只转换前面的整像素，不 panic。
fn bgra_pixel_count(bgra_len: usize, width: u32, height: u32) -> usize {
    let want = (width as usize).saturating_mul(height as usize);
    want.min(bgra_len / 4)
}

/// BGRA → RGB 的带缓冲版本（抓帧线程复用 `rgb`，避免每帧分配 6MB）。
///
/// 输入布局为 32bpp 顶朝下的 `B,G,R,A` 四字节像素（GDI `GetDIBits` 的 BI_RGB 32bpp 输出），
/// 输出为紧凑的 `R,G,B` 三字节像素；alpha 直接丢弃（GDI 抓到的 alpha 通常是 0，不能当预乘用）。
fn bgra_to_rgb_into(bgra: &[u8], width: u32, height: u32, rgb: &mut Vec<u8>) {
    let pixels = bgra_pixel_count(bgra.len(), width, height);
    rgb.clear();
    rgb.resize(pixels * 3, 0);
    let src = &bgra[..pixels * 4];
    let (pixels_bgra, _) = src.as_chunks::<4>();
    let (pixels_rgb, _) = rgb.as_chunks_mut::<3>();
    for (px, out) in pixels_bgra.iter().zip(pixels_rgb.iter_mut()) {
        out[0] = px[2]; // R
        out[1] = px[1]; // G
        out[2] = px[0]; // B
    }
}

/// BGRA（4 字节/像素，B,G,R,A）→ RGB（3 字节/像素，R,G,B）的纯函数版本。
///
/// 输入不足 `width*height*4` 时只转换能凑齐的整像素（输出长度 = 实际转换像素数 × 3），不 panic。
pub fn bgra_to_rgb(bgra: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut rgb = Vec::new();
    bgra_to_rgb_into(bgra, width, height, &mut rgb);
    rgb
}

/// 用纯 Rust `jpeg-encoder` 把 RGB（3 字节/像素）编码成 JPEG。
///
/// - `quality` 为 0 或 >100 时夹到 1..=100（正常入口已夹到 40..=95）；
/// - `width/height` 为 0、超过 `u16` 上限、或 `rgb.len() < width*height*3` 时返回 `Err`（不 panic）；
/// - 编码成功时输出以 SOI `FF D8` 开头、EOI `FF D9` 结尾（单测校验）。
pub fn encode_jpeg(rgb: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>, String> {
    let w = u16::try_from(width).map_err(|_| format!("JPEG 宽度 {width} 超出 u16 上限"))?;
    let h = u16::try_from(height).map_err(|_| format!("JPEG 高度 {height} 超出 u16 上限"))?;
    if w == 0 || h == 0 {
        return Err(format!("JPEG 尺寸无效：{width}x{height}"));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(3))
        .ok_or_else(|| format!("JPEG 像素数溢出：{width}x{height}"))?;
    if rgb.len() < expected {
        return Err(format!(
            "RGB 数据不足：需要 {expected} 字节（{width}x{height}x3），实际 {} 字节",
            rgb.len()
        ));
    }
    let quality = quality.clamp(1, 100);
    let mut out = Vec::new();
    let mut encoder = Encoder::new(&mut out, quality);
    // 4:2:0 色度抽样：抓帧是 1280x800 的实时视频流，4:4:4 的纯 Rust 编码约 65ms/帧，
    // 4:2:0 能砍掉一半以上编码耗时，观感与 Electron worker 的 GDI+ JPEG(q70) 一致。
    encoder.set_sampling_factor(SamplingFactor::R_4_2_0);
    encoder
        .encode(&rgb[..expected], w, h, ColorType::Rgb)
        .map_err(|e| format!("jpeg-encoder 编码失败：{e}"))?;
    Ok(out)
}

/// 从 JPEG 字节里解析 SOF 段的 `(宽, 高)`；不是合法 JPEG 或找不到 SOF 时返回 `None`。
///
/// 只用于诊断/单测（验证编码结果尺寸、真机帧尺寸），不做完整解码。
pub fn jpeg_dimensions(jpeg: &[u8]) -> Option<(u32, u32)> {
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 1 < jpeg.len() {
        if jpeg[i] != 0xFF {
            return None;
        }
        let mut marker = jpeg[i + 1];
        i += 2;
        // 跳过 0xFF 填充字节（规范允许标记前有任意个 0xFF）。
        while marker == 0xFF {
            if i >= jpeg.len() {
                return None;
            }
            marker = jpeg[i];
            i += 1;
        }
        match marker {
            // 无长度字段的独立标记：SOI / TEM / RST0..7。
            0xD8 | 0x01 | 0xD0..=0xD7 => continue,
            // EOI 或 SOS 先到：扫描数据之前没找到 SOF。
            0xD9 | 0xDA => return None,
            _ => {}
        }
        if i + 2 > jpeg.len() {
            return None;
        }
        let len = usize::from(u16::from_be_bytes([jpeg[i], jpeg[i + 1]]));
        if len < 2 || i + len > jpeg.len() {
            return None;
        }
        // SOF0..SOF3 / SOF5..SOF7 / SOF9..SOF11 / SOF13..SOF15（排除 DHT C4、JPG C8、DAC CC）。
        let is_sof = matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if is_sof {
            if len < 7 {
                return None;
            }
            let height = u32::from(u16::from_be_bytes([jpeg[i + 3], jpeg[i + 4]]));
            let width = u32::from(u16::from_be_bytes([jpeg[i + 5], jpeg[i + 6]]));
            return Some((width, height));
        }
        // 其它带长度字段的段：跳过（DQT/DHT/APPn/COM/DRI...）。
        i += len;
    }
    None
}

/// 生成 24 位十六进制（96 bit）的随机 token。
///
/// 不引入 `rand`：用标准库 `RandomState`（每实例由操作系统随机种子初始化）对
/// 时间 / 进程号 / 栈地址 / 计数器做 SipHash，拼出 24 个十六进制字符。
fn generate_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::time::{SystemTime, UNIX_EPOCH};

    let mut token = String::with_capacity(TOKEN_LEN + 16);
    let mut counter = 0u64;
    while token.len() < TOKEN_LEN {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let marker = 0u8;
        let stack_addr = (&marker as *const u8) as usize as u64;
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(nanos as u64);
        hasher.write_u64((nanos >> 64) as u64);
        hasher.write_u64(stack_addr);
        hasher.write_u32(std::process::id());
        hasher.write_u64(counter);
        let digest = hasher.finish();
        token.push_str(&format!("{digest:016x}"));
        counter = counter.wrapping_add(1);
    }
    token.truncate(TOKEN_LEN);
    token
}

/// 解析 HTTP 请求行，按 token 路由。
///
/// 规则（与 Electron worker 对齐，略收紧为精确匹配）：
///
/// - `GET /stream/<token> HTTP/1.x` → [`StreamRoute::Stream`]；
/// - `GET /health HTTP/1.x` → [`StreamRoute::Health`]；
/// - 其余路径、以及 token 不完全相等（含前缀相同、带 query、多了 `/`）→ [`StreamRoute::NotFound`]（404）；
/// - 路径匹配但方法不是 `GET` → [`StreamRoute::MethodNotAllowed`]（405）；
/// - 请求行不是「方法 目标 版本」三段、或版本不以 `HTTP/` 开头 → [`StreamRoute::BadRequest`]（400）。
///
/// 纯函数：`request_line` 可带结尾 `\r\n`；不访问网络。
pub fn parse_stream_request(request_line: &str, token: &str) -> StreamRoute {
    let line = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return StreamRoute::BadRequest;
    };
    if !version.starts_with("HTTP/") {
        return StreamRoute::BadRequest;
    }
    let is_stream = !token.is_empty()
        && target
            .strip_prefix("/stream/")
            .is_some_and(|rest| rest == token);
    let is_health = target == "/health";
    if !is_stream && !is_health {
        return StreamRoute::NotFound;
    }
    if method != "GET" {
        return StreamRoute::MethodNotAllowed;
    }
    if is_health {
        StreamRoute::Health
    } else {
        StreamRoute::Stream
    }
}

/// MJPEG 响应的 `Content-Type` 值：`multipart/x-mixed-replace; boundary=frame`。
pub fn boundary_header() -> String {
    format!("multipart/x-mixed-replace; boundary={STREAM_BOUNDARY}")
}

/// MJPEG 流（`GET /stream/<token>`）的 200 响应头（含结尾空行）。
///
/// 含 `Cache-Control: no-store`、`Connection: close`、`Pragma: no-cache`；**不带** `Content-Length`
/// （流会一直写到客户端断开或 `stop()`）。
pub fn stream_response_head() -> String {
    format!(
    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nCache-Control: no-store\r\nPragma: no-cache\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n\r\n",
    boundary_header()
  )
}

/// 拼一帧的 multipart 片段（与 Electron worker 的 `--frame\r\ncontent-type: image/jpeg\r\ncontent-length: N\r\n\r\n<bytes>\r\n` 一致）。
pub fn frame_part(jpeg: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(jpeg.len() + 96);
    out.extend_from_slice(b"--");
    out.extend_from_slice(STREAM_BOUNDARY.as_bytes());
    out.extend_from_slice(b"\r\nContent-Type: image/jpeg\r\nContent-Length: ");
    out.extend_from_slice(jpeg.len().to_string().as_bytes());
    out.extend_from_slice(b"\r\n\r\n");
    out.extend_from_slice(jpeg);
    out.extend_from_slice(b"\r\n");
    out
}

/// 简单文本响应（health / 400 / 404 / 503），统一 `Connection: close` + `Cache-Control: no-store`。
fn text_response(status: &str, body: &str) -> String {
    format!(
    "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
    body.len()
  )
}

/// 405 响应（路径合法但方法不是 GET）。
fn method_not_allowed_response() -> String {
    let body = "method not allowed\n";
    format!(
    "HTTP/1.1 405 Method Not Allowed\r\nAllow: GET\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
    body.len()
  )
}

// ---------------------------------------------------------------------------
// 共享状态（抓帧线程 + HTTP 线程 + 调用方之间）
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct StatsAtomics {
    frames_published: AtomicU64,
    frames_skipped: AtomicU64,
    client_connections: AtomicU64,
    frames_sent: AtomicU64,
    last_width: AtomicU64,
    last_height: AtomicU64,
    last_jpeg_bytes: AtomicU64,
    last_grab_us: AtomicU64,
    last_encode_us: AtomicU64,
}

struct Shared {
    stop: AtomicBool,
    /// 最新一帧（只保留一帧；新帧直接覆盖旧帧，不排队）。
    latest: Mutex<Option<Frame>>,
    /// 新帧发布 / 请求停止时 notify_all；HTTP 等新帧、抓帧线程节流、stop 唤醒共用。
    cv: Condvar,
    /// 下一帧序号（从 1 开始，只增不减）。
    next_seq: AtomicU64,
    stats: StatsAtomics,
    /// 最近一次抓帧失败的原因（成功发布新帧时清空），诊断用。
    last_error: Mutex<Option<String>>,
    /// 在连的客户端 socket（stop 时逐个 shutdown，保证读写立刻返回、线程能快速 join）。
    connections: Mutex<Vec<(u64, Arc<TcpStream>)>>,
    next_connection_id: AtomicU64,
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            stop: AtomicBool::new(false),
            latest: Mutex::new(None),
            cv: Condvar::new(),
            next_seq: AtomicU64::new(0),
            stats: StatsAtomics::default(),
            last_error: Mutex::new(None),
            connections: Mutex::new(Vec::new()),
            next_connection_id: AtomicU64::new(0),
        })
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// 请求停止：置标志 → 唤醒所有等待者 → shutdown 所有在连 socket。
    ///
    /// 幂等；可被 `stop()` / Drop / 单测直接调用。shutdown 之后：
    /// 阻塞在 `read`（等请求头）或 `write`（推帧）里的 worker 都会立刻返回并退出；
    /// accept 循环在下一次 5ms 轮询看到标志后退出并 join 所有 worker。
    fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.cv.notify_all();
        let conns = self
            .connections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (_, stream) in conns.iter() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    /// 发布一帧：序号 +1 → 覆盖 latest → 更新统计 → 清空 last_error → 唤醒 HTTP 等帧者。
    fn publish(
        &self,
        width: u32,
        height: u32,
        jpeg: Vec<u8>,
        grab_us: u32,
        encode_us: u32,
        captured_at: Instant,
    ) -> u64 {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let jpeg_bytes = jpeg.len();
        let frame = Frame {
            seq,
            width,
            height,
            jpeg: Arc::from(jpeg),
            captured_at,
        };
        *lock_latest(self) = Some(frame);
        let stats = &self.stats;
        stats.frames_published.fetch_add(1, Ordering::Relaxed);
        stats.last_width.store(u64::from(width), Ordering::Relaxed);
        stats
            .last_height
            .store(u64::from(height), Ordering::Relaxed);
        stats
            .last_jpeg_bytes
            .store(jpeg_bytes as u64, Ordering::Relaxed);
        stats
            .last_grab_us
            .store(u64::from(grab_us), Ordering::Relaxed);
        stats
            .last_encode_us
            .store(u64::from(encode_us), Ordering::Relaxed);
        if let Ok(mut slot) = self.last_error.lock() {
            *slot = None;
        }
        self.cv.notify_all();
        seq
    }

    /// 记录一次跳过的抓帧轮次（不覆盖已有 latest，也不影响 HTTP 客户端）。
    fn record_skip(&self, reason: &str) {
        self.stats.frames_skipped.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut slot) = self.last_error.lock() {
            *slot = Some(reason.to_string());
        }
    }

    fn latest_frame(&self) -> Option<Frame> {
        lock_latest(self).clone()
    }

    /// 等一帧比 `after_seq` 新的帧：有新帧立刻返回；`timeout` 到期或会话停止返回 `None`。
    fn wait_for_frame_after(&self, after_seq: u64, timeout: Duration) -> Option<Frame> {
        let deadline = Instant::now() + timeout;
        let mut guard = lock_latest(self);
        loop {
            if let Some(frame) = guard.as_ref() {
                if frame.seq > after_seq {
                    return Some(frame.clone());
                }
            }
            if self.is_stopped() {
                return None;
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, _) = self
                .cv
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next;
        }
    }

    fn track_connection(&self, stream: Arc<TcpStream>) -> u64 {
        let id = self.next_connection_id.fetch_add(1, Ordering::Relaxed) + 1;
        let mut conns = self
            .connections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        conns.push((id, stream));
        id
    }

    fn untrack_connection(&self, id: u64) {
        let mut conns = self
            .connections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        conns.retain(|(cid, _)| *cid != id);
    }

    fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|slot| slot.clone())
    }

    fn stats_snapshot(&self) -> CaptureStats {
        let stats = &self.stats;
        CaptureStats {
            frames_published: stats.frames_published.load(Ordering::Relaxed),
            frames_skipped: stats.frames_skipped.load(Ordering::Relaxed),
            client_connections: stats.client_connections.load(Ordering::Relaxed),
            frames_sent: stats.frames_sent.load(Ordering::Relaxed),
            last_width: trunc_u32(stats.last_width.load(Ordering::Relaxed)),
            last_height: trunc_u32(stats.last_height.load(Ordering::Relaxed)),
            last_jpeg_bytes: trunc_u32(stats.last_jpeg_bytes.load(Ordering::Relaxed)),
            last_grab_us: trunc_u32(stats.last_grab_us.load(Ordering::Relaxed)),
            last_encode_us: trunc_u32(stats.last_encode_us.load(Ordering::Relaxed)),
        }
    }
}

fn lock_latest(shared: &Shared) -> MutexGuard<'_, Option<Frame>> {
    shared
        .latest
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn trunc_u32(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn elapsed_us(started: Instant) -> u32 {
    trunc_u32(started.elapsed().as_micros() as u64)
}

/// 睡到 `deadline`，期间被「新帧发布 / 请求停止」唤醒也不会早退；返回 `true` 表示已收到停止请求。
///
/// 复用共享的 `latest` 锁 + `cv`：`wait_timeout` 会释放锁，不会挡住 `publish()` 或等帧的 HTTP 线程。
fn sleep_until(shared: &Shared, deadline: Instant) -> bool {
    let mut guard = lock_latest(shared);
    loop {
        if shared.is_stopped() {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let (next, _) = shared
            .cv
            .wait_timeout(guard, deadline - now)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard = next;
    }
}

// ---------------------------------------------------------------------------
// GDI 抓帧（只在抓帧线程里创建/使用/销毁；HDC/HBITMAP 是裸指针包装，不跨线程移动）
// ---------------------------------------------------------------------------

/// 构造 top-down 32bpp 的 `BITMAPINFO` 头（负高度 = 顶朝下，`GetDIBits` 直接输出顶朝下像素）。
fn make_bitmap_info(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        ..Default::default()
    }
}

/// 一套可复用的 GDI 抓帧资源：内存 DC + 兼容位图 + BGRA/RGB 缓冲。
///
/// 必须在抓帧线程内创建与 Drop（`HDC`/`HBITMAP` 在 windows crate 里是裸指针包装，不是 `Send`）。
struct GdiGrabber {
    hwnd: HWND,
    mem_dc: HDC,
    bitmap: HBITMAP,
    /// 创建时被 `SelectObject` 换下来的原 stock 位图（Drop / GetDIBits 前要选回去）。
    old_bitmap: HGDIOBJ,
    /// 当前 `bitmap` 是否选在 `mem_dc` 里。
    selected: bool,
    /// 状态不可信（SelectObject/GetDIBits 失败）→ 调用方下一轮直接丢弃重建。
    broken: bool,
    width: i32,
    height: i32,
    print_flags: u32,
    bgra: Vec<u8>,
    rgb: Vec<u8>,
    bmi: BITMAPINFO,
}

impl GdiGrabber {
    /// 创建内存 DC + `width x height` 兼容位图并选入 DC。
    ///
    /// 注意坑：`CreateCompatibleBitmap` 必须拿「屏幕/窗口 DC」作参考 DC；如果拿刚创建、
    /// 还选着 1x1 单色 stock 位图的 mem_dc 作参考，会得到 1bpp 位图，后面 `GetDIBits` 的 32bpp 就废了。
    unsafe fn new(
        hwnd_raw: isize,
        width: i32,
        height: i32,
        print_flags: u32,
    ) -> Result<Self, String> {
        let (w, h) = validate_frame_size(width, height)?;
        let pixels = (w as usize) * (h as usize);
        let hwnd = HWND(hwnd_raw as *mut c_void);

        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("GetDC(None) 返回空句柄".to_string());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
            return Err("CreateCompatibleDC 失败".to_string());
        }
        let bitmap = CreateCompatibleBitmap(screen_dc, width, height);
        let _ = ReleaseDC(None, screen_dc);
        if bitmap.is_invalid() {
            let _ = DeleteDC(mem_dc);
            return Err(format!("CreateCompatibleBitmap({width}x{height}) 失败"));
        }
        let old_bitmap = SelectObject(mem_dc, HGDIOBJ(bitmap.0));
        if old_bitmap.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(mem_dc);
            return Err("SelectObject(位图) 失败".to_string());
        }

        Ok(Self {
            hwnd,
            mem_dc,
            bitmap,
            old_bitmap,
            selected: true,
            broken: false,
            width,
            height,
            print_flags,
            bgra: vec![0u8; pixels * 4],
            rgb: vec![0u8; pixels * 3],
            bmi: make_bitmap_info(width, height),
        })
    }

    /// 抓一帧：`PrintWindow`（失败时 `BitBlt` 从窗口 DC 兜底一次）→ `GetDIBits` → BGRA→RGB。
    ///
    /// 成功后 `self.rgb` 为最新 RGB（length = width*height*3）；失败返回原因，调用方跳过该帧。
    unsafe fn grab_rgb(&mut self) -> Result<(), String> {
        if self.broken {
            return Err("抓帧器已失效，等待重建".to_string());
        }
        if !self.selected {
            let previous = SelectObject(self.mem_dc, HGDIOBJ(self.bitmap.0));
            if previous.is_invalid() {
                self.broken = true;
                return Err("SelectObject(位图) 失败".to_string());
            }
            self.selected = true;
        }

        let mut drawn =
            PrintWindow(self.hwnd, self.mem_dc, PRINT_WINDOW_FLAGS(self.print_flags)).as_bool();
        if !drawn {
            // PrintWindow 返回 FALSE（部分 DWM 合成 / 受保护窗口）时，从窗口 DC 直接 BitBlt 兜底一次。
            let window_dc = GetDC(Some(self.hwnd));
            if !window_dc.is_invalid() {
                drawn = BitBlt(
                    self.mem_dc,
                    0,
                    0,
                    self.width,
                    self.height,
                    Some(window_dc),
                    0,
                    0,
                    SRCCOPY,
                )
                .is_ok();
                let _ = ReleaseDC(Some(self.hwnd), window_dc);
            }
        }
        if !drawn {
            return Err("PrintWindow 失败，BitBlt 兜底也失败".to_string());
        }

        if self.selected {
            // GetDIBits 要求位图没有被选进任何 DC：把原来的 stock 位图选回去。
            let previous = SelectObject(self.mem_dc, self.old_bitmap);
            if previous.is_invalid() {
                self.broken = true;
                return Err("恢复原 stock 位图失败（SelectObject）".to_string());
            }
            self.selected = false;
        }

        // 让 GDI 批处理落盘（BitBlt 可能是异步批处理），再读像素。
        let _ = windows::Win32::Graphics::Gdi::GdiFlush();
        self.bmi = make_bitmap_info(self.width, self.height);
        let lines = GetDIBits(
            self.mem_dc,
            self.bitmap,
            0,
            self.height as u32,
            Some(self.bgra.as_mut_ptr().cast::<c_void>()),
            &mut self.bmi,
            DIB_RGB_COLORS,
        );
        if lines != self.height {
            // 行数不对说明取像素失败/不完整：跳过本帧，下一轮重建 GDI 资源再试。
            self.broken = true;
            return Err(format!(
                "GetDIBits 返回 {lines} 行（期望 {} 行）",
                self.height
            ));
        }

        bgra_to_rgb_into(
            &self.bgra,
            self.width as u32,
            self.height as u32,
            &mut self.rgb,
        );
        Ok(())
    }
}

impl Drop for GdiGrabber {
    fn drop(&mut self) {
        unsafe {
            // 位图还选在 DC 里的话先换回原来的 stock 位图（否则 DeleteObject 会失败、DC 也删不掉）。
            if self.selected {
                let _ = SelectObject(self.mem_dc, self.old_bitmap);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

/// 启动阶段的窗口校验 + 首次 GDI 资源创建（在抓帧线程里、ready 握手之前调用）。
///
/// 返回 `Ok(None)` 表示窗口在但尺寸暂时不合规（太小/太大）：不算启动失败，抓帧线程每轮重试，
/// 等窗口尺寸合法后自动开始抓帧。返回 `Err` 表示窗口句柄无效/客户区为空/GDI 资源创建失败。
unsafe fn init_grabber(
    hwnd: HWND,
    hwnd_raw: isize,
    print_flags: u32,
) -> Result<Option<GdiGrabber>, String> {
    if !IsWindow(Some(hwnd)).as_bool() {
        return Err(format!(
            "wpe_capture: 源窗口句柄 0x{hwnd_raw:x} 无效或已销毁"
        ));
    }
    let mut rect = RECT::default();
    GetClientRect(hwnd, &mut rect)
        .map_err(|e| format!("wpe_capture: 读取源窗口客户区失败：{e}"))?;
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return Err(format!(
            "wpe_capture: 源窗口客户区为空（{width}x{height}，可能已最小化）"
        ));
    }
    if validate_frame_size(width, height).is_err() {
        // 太小/太大只是「还没到能抓的尺寸」，不当作启动失败。
        return Ok(None);
    }
    let grabber = GdiGrabber::new(hwnd_raw, width, height, print_flags)
        .map_err(|e| format!("wpe_capture: 初始化 GDI 抓帧资源失败：{e}"))?;
    Ok(Some(grabber))
}

/// 抓帧循环的一轮：窗口状态检查 → （必要时重建）抓帧器 → PrintWindow/GetDIBits → JPEG → 发布。
///
/// `Ok(())` 表示已发布一帧；`Err(reason)` 表示本轮跳过（保留最近一帧）。
fn capture_step(
    hwnd: HWND,
    hwnd_raw: isize,
    grabber: &mut Option<GdiGrabber>,
    quality: u8,
    print_flags: u32,
    shared: &Shared,
) -> Result<(), String> {
    // SAFETY: 只在抓帧线程调用；句柄来自 start 校验过的源窗口，所有 GDI 调用失败只返回 Err。
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return Err("源窗口已销毁或句柄失效".to_string());
        }
        if IsIconic(hwnd).as_bool() {
            return Err("源窗口已最小化，暂时跳过抓帧".to_string());
        }
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect).map_err(|e| format!("GetClientRect 失败：{e}"))?;
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let (frame_w, frame_h) = validate_frame_size(width, height)?;

        let need_new = match grabber.as_ref() {
            Some(g) => g.broken || g.width != width || g.height != height,
            None => true,
        };
        if need_new {
            // 先 Drop 旧资源（取消选入 + 删除位图/DC），再按新尺寸重建位图（窗口尺寸变化自动跟随）。
            *grabber = None;
            match GdiGrabber::new(hwnd_raw, width, height, print_flags) {
                Ok(g) => *grabber = Some(g),
                Err(e) => return Err(format!("创建 GDI 抓帧资源失败：{e}")),
            }
        }

        let started = Instant::now();
        let Some(g) = grabber.as_mut() else {
            return Err("抓帧器未就绪".to_string());
        };
        let grab_result = g.grab_rgb();
        if let Err(reason) = grab_result {
            let broken = g.broken;
            if broken {
                *grabber = None;
            }
            return Err(reason);
        }
        let grab_us = elapsed_us(started);

        let encode_started = Instant::now();
        let jpeg = encode_jpeg(&g.rgb, frame_w, frame_h, quality)
            .map_err(|e| format!("JPEG 编码失败：{e}"))?;
        let encode_us = elapsed_us(encode_started);

        shared.publish(frame_w, frame_h, jpeg, grab_us, encode_us, started);
        Ok(())
    }
}

/// 抓帧线程主体：初始化（ready 握手）→ 循环抓帧并按 fps 节流；任何单帧失败只记 skip，不退出、不 panic。
fn capture_loop(
    hwnd_raw: isize,
    fps: u32,
    quality: u8,
    print_flags: u32,
    shared: Arc<Shared>,
    ready: SyncSender<Result<(), String>>,
) {
    let hwnd = HWND(hwnd_raw as *mut c_void);
    let mut grabber: Option<GdiGrabber> = match unsafe { init_grabber(hwnd, hwnd_raw, print_flags) }
    {
        Ok(g) => g,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        // start() 已经放弃等待（理论上不会发生）：不留下孤儿线程。
        return;
    }

    let interval = Duration::from_secs_f64(1.0 / f64::from(fps.max(1)));
    let mut next_due = Instant::now();
    loop {
        if shared.is_stopped() {
            break;
        }
        if let Err(reason) =
            capture_step(hwnd, hwnd_raw, &mut grabber, quality, print_flags, &shared)
        {
            shared.record_skip(&reason);
        }
        // 固定节奏：next_due 累加 interval；编码耗时超过 interval 时不留补偿性连发（立即下一轮）。
        next_due += interval;
        let now = Instant::now();
        if next_due > now {
            if sleep_until(&shared, next_due) {
                break;
            }
        } else {
            next_due = now;
        }
    }
    drop(grabber);
}

// ---------------------------------------------------------------------------
// HTTP：非阻塞 accept + 每连接一个 worker + MJPEG 推送
// ---------------------------------------------------------------------------

/// 在连连接登记守卫：worker 退出（正常/提前 return/panic）时把 socket 从 `Shared::connections` 里摘掉。
struct ConnGuard<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for ConnGuard<'_> {
    fn drop(&mut self) {
        self.shared.untrack_connection(self.id);
    }
}

/// 请求头是否已经收全（`\r\n\r\n` 或宽容的 `\n\n` 结尾）。
fn head_complete(head: &[u8]) -> bool {
    head.windows(4).any(|w| w == b"\r\n\r\n") || head.windows(2).any(|w| w == b"\n\n")
}

/// 读完整请求头（直到空行或上限/超时/停止），返回原始字节；任何失败都只返回 `None`（连接直接关）。
///
/// 只读第一行也能路由，但把整个请求头读掉再响应，避免 close 时内核因「有未读数据」发 RST
/// 把 404/health 的响应冲掉。
fn read_request_head(mut stream: &TcpStream, shared: &Shared) -> Option<Vec<u8>> {
    let deadline = Instant::now() + REQUEST_HEAD_DEADLINE;
    let mut head = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    loop {
        if shared.is_stopped() {
            return None;
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => {
                head.extend_from_slice(&chunk[..n]);
                if head_complete(&head) {
                    return Some(head);
                }
                if head.len() > MAX_REQUEST_HEAD {
                    return None;
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            // 读超时（读切片）：回到循环顶部检查停止标志与总 deadline。
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return None,
        }
    }
}

/// `TcpStream` 的写全部封装（`&TcpStream` 也实现了 `Write`；写超时靠 stream 的 `set_write_timeout`）。
fn write_all(stream: &TcpStream, data: &[u8]) -> io::Result<()> {
    let mut writer = stream;
    writer.write_all(data)
}

/// 已满员时对「多出来的连接」的礼貌处理：短超时读完请求头 → 回 503 → 关连接。
///
/// 必须先把请求字节读掉再关：Windows 上关闭一个接收缓冲里还有未读数据的 socket 会发 RST，
/// 可能把刚写出的 503 响应冲掉（客户端只看到 `ConnectionReset` 而不是 503）。正常客户端在
/// accept 返回后毫秒内就发完请求头；这里最多占用 accept 循环 [`BUSY_REQUEST_WAIT`]。
fn reject_busy_connection(mut stream: &TcpStream, shared: &Shared) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(20)));
    let deadline = Instant::now() + BUSY_REQUEST_WAIT;
    let mut head = Vec::with_capacity(256);
    let mut chunk = [0u8; 512];
    while Instant::now() < deadline && head.len() < MAX_REQUEST_HEAD {
        if shared.is_stopped() {
            return;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                head.extend_from_slice(&chunk[..n]);
                if head_complete(&head) {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
    }
    let _ = stream.set_write_timeout(Some(SERVICE_BUSY_WRITE_TIMEOUT));
    let _ = write_all(
        stream,
        text_response("503 Service Unavailable", "service busy\n").as_bytes(),
    );
}

/// MJPEG 推流循环：按 fps 上限、只在有新帧时写；`write_all` 失败（客户端断开）即退出 worker。
fn stream_frames(stream: &TcpStream, shared: &Shared, fps: u32) {
    if shared.is_stopped() {
        return;
    }
    if write_all(stream, stream_response_head().as_bytes()).is_err() {
        return;
    }
    let interval = Duration::from_secs_f64(1.0 / f64::from(fps.max(1)));
    let mut last_seq: u64 = 0;
    let mut next_send = Instant::now();
    loop {
        if shared.is_stopped() {
            break;
        }
        // 有新帧才写；wait_for_frame_after 在发布/停止时立刻被 condvar 唤醒。
        let Some(mut frame) = shared.wait_for_frame_after(last_seq, STREAM_WAIT_SLICE) else {
            continue;
        };
        // fps 上限：距离上次发送不足一个间隔时，等到窗口结束；期间若又出了更新帧，优先发最新帧。
        if Instant::now() < next_send {
            if sleep_until(shared, next_send) {
                break;
            }
            if let Some(newer) = shared.latest_frame() {
                if newer.seq > frame.seq {
                    frame = newer;
                }
            }
        }
        if shared.is_stopped() {
            break;
        }
        let part = frame_part(&frame.jpeg);
        if write_all(stream, &part).is_err() {
            break; // 客户端断开/写超时：结束本连接 worker，等下一个连接。
        }
        shared.stats.frames_sent.fetch_add(1, Ordering::Relaxed);
        last_seq = frame.seq;
        next_send = Instant::now() + interval;
    }
}

/// 处理一个客户端连接：读请求头 → 路由 → 写普通响应或 MJPEG 流。
fn handle_client(stream: TcpStream, token: String, shared: Arc<Shared>, fps: u32) {
    shared
        .stats
        .client_connections
        .fetch_add(1, Ordering::Relaxed);
    let stream = Arc::new(stream);
    let conn_id = shared.track_connection(Arc::clone(&stream));
    let _conn_guard = ConnGuard {
        shared: &shared,
        id: conn_id,
    };

    let tcp: &TcpStream = stream.as_ref();
    // accepted socket 在 Windows 上可能继承 listener 的非阻塞模式：统一改回阻塞 + 超时。
    let _ = tcp.set_nonblocking(false);
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(REQUEST_READ_SLICE));
    let _ = tcp.set_write_timeout(Some(WRITE_TIMEOUT));

    let Some(head) = read_request_head(tcp, &shared) else {
        return;
    };
    let first_line = head.split(|byte| *byte == b'\n').next().unwrap_or(&[]);
    let first_line = String::from_utf8_lossy(first_line);
    let request_line = first_line.trim_end_matches('\r');

    match parse_stream_request(request_line, &token) {
        StreamRoute::Stream => stream_frames(tcp, &shared, fps),
        StreamRoute::Health => {
            let _ = write_all(tcp, text_response("200 OK", "ok\n").as_bytes());
        }
        StreamRoute::NotFound => {
            let _ = write_all(
                tcp,
                text_response("404 Not Found", "not found\n").as_bytes(),
            );
        }
        StreamRoute::MethodNotAllowed => {
            let _ = write_all(tcp, method_not_allowed_response().as_bytes());
        }
        StreamRoute::BadRequest => {
            let _ = write_all(
                tcp,
                text_response("400 Bad Request", "bad request\n").as_bytes(),
            );
        }
    }
}

/// HTTP 线程主体：非阻塞 accept 轮询 + 回收已结束的 worker；停止时 drop listener 并 join 全部 worker。
fn http_loop(listener: TcpListener, token: String, shared: Arc<Shared>, fps: u32) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while !shared.is_stopped() {
        // 回收已结束的 worker（404/health 写完就退、客户端断开后推流 worker 退出）。
        let mut i = 0;
        while i < workers.len() {
            if workers[i].is_finished() {
                let handle = workers.swap_remove(i);
                let _ = handle.join();
            } else {
                i += 1;
            }
        }

        match listener.accept() {
            Ok((stream, _peer)) => {
                if workers.len() >= MAX_STREAM_CLIENTS {
                    // 已有连接占满：读完请求头后回一个 503 就关，不无限开线程。
                    reject_busy_connection(&stream, &shared);
                    continue;
                }
                let client_shared = Arc::clone(&shared);
                let client_token = token.clone();
                let spawned = thread::Builder::new()
                    .name("wpe-capture-client".to_string())
                    .spawn(move || handle_client(stream, client_token, client_shared, fps));
                match spawned {
                    Ok(handle) => workers.push(handle),
                    Err(_) => {
                        // 线程创建失败（资源紧张）：丢弃该连接，下轮继续，不 panic。
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            // 其它 accept 错误（例如客户端在握手时 RST）：小睡一下继续，不忙等也不退出。
            Err(_) => thread::sleep(ACCEPT_POLL),
        }
    }

    // 停止：先关监听端口（新连接立刻失败），再 join 所有 worker（request_stop 已 shutdown 它们的 socket）。
    drop(listener);
    for handle in workers {
        let _ = handle.join();
    }
}

/// 设置 listener 非阻塞并起 `wpe-capture-http` 线程。
fn spawn_http_server(
    listener: TcpListener,
    token: String,
    shared: Arc<Shared>,
    fps: u32,
) -> Result<JoinHandle<()>, String> {
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("wpe_capture: 设置监听非阻塞失败：{e}"))?;
    thread::Builder::new()
        .name("wpe-capture-http".to_string())
        .spawn(move || http_loop(listener, token, shared, fps))
        .map_err(|e| format!("wpe_capture: 启动 HTTP 线程失败：{e}"))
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

// ---------------------------------------------------------------------------
// 单测：全部不依赖真实窗口（HTTP 用真实 loopback socket + 手工注入帧）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::net::SocketAddr;
    use windows::core::BOOL;
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GetClassNameW, GetWindowTextW, IsWindowVisible,
    };

    // ----- 测试用 HTTP 客户端 -----

    /// 极简 MJPEG 客户端：发 GET，解析响应头，按 `--frame` 片段逐帧读 JPEG。
    struct StreamClient {
        stream: TcpStream,
        buf: Vec<u8>,
    }

    impl StreamClient {
        fn connect_path(addr: SocketAddr, path: &str) -> Self {
            let mut stream = TcpStream::connect(addr).expect("连接测试 HTTP 服务失败");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("set read timeout");
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .expect("set write timeout");
            let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
            stream.write_all(request.as_bytes()).expect("写请求失败");
            Self {
                stream,
                buf: Vec::new(),
            }
        }

        fn connect(addr: SocketAddr, token: &str) -> Self {
            Self::connect_path(addr, &format!("/stream/{token}"))
        }

        /// 用 `CaptureSession::stream_url`（`http://127.0.0.1:<port>/stream/<token>`）连接。
        fn connect_stream_url(url: &str) -> Self {
            let rest = url
                .strip_prefix("http://")
                .expect("stream_url 应以 http:// 开头");
            let (authority, path) = rest
                .split_once('/')
                .expect("stream_url 应包含 /stream/<token>");
            let addr: SocketAddr = authority.parse().expect("stream_url 的主机部分应可解析");
            Self::connect_path(addr, &format!("/{path}"))
        }

        fn read_more(&mut self, deadline: Instant) -> bool {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let _ = self
                .stream
                .set_read_timeout(Some((deadline - now).max(Duration::from_millis(1))));
            let mut chunk = [0u8; 8192];
            match self.stream.read(&mut chunk) {
                Ok(0) => false,
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    true
                }
                Err(_) => false,
            }
        }

        /// 读响应头（到第一个空行，含空行）。超时/EOF 返回 `None`。
        fn read_head(&mut self, timeout: Duration) -> Option<String> {
            let deadline = Instant::now() + timeout;
            loop {
                if let Some(pos) = self.buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&self.buf[..pos + 4]).into_owned();
                    self.buf.drain(..pos + 4);
                    return Some(head);
                }
                if !self.read_more(deadline) {
                    return None;
                }
            }
        }

        /// 读下一个 `--frame` 片段（校验帧头里的 Content-Type/Content-Length/结尾 CRLF）并返回 JPEG 字节。
        fn read_frame(&mut self, timeout: Duration) -> Option<Vec<u8>> {
            let deadline = Instant::now() + timeout;
            let header_end = loop {
                if let Some(pos) = self.buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos;
                }
                if !self.read_more(deadline) {
                    return None;
                }
            };
            let header_text = std::str::from_utf8(&self.buf[..header_end])
                .ok()?
                .to_string();
            if !header_text.starts_with("--frame\r\n") {
                return None;
            }
            let mut content_length: Option<usize> = None;
            for line in header_text.split("\r\n").skip(1) {
                if let Some(value) = line.strip_prefix("Content-Type: ") {
                    if value != "image/jpeg" {
                        return None;
                    }
                }
                if let Some(value) = line.strip_prefix("Content-Length: ") {
                    content_length = Some(value.trim().parse().ok()?);
                }
            }
            let len = content_length?;
            let body_start = header_end + 4;
            let total = body_start + len + 2;
            while self.buf.len() < total {
                if !self.read_more(deadline) {
                    return None;
                }
            }
            if &self.buf[body_start + len..body_start + len + 2] != b"\r\n" {
                return None;
            }
            let jpeg = self.buf[body_start..body_start + len].to_vec();
            self.buf.drain(..total);
            Some(jpeg)
        }
    }

    /// 测试用 HTTP 服务：真实 `TcpListener` + 真实 `spawn_http_server`，但帧由测试手工 `publish`（不碰窗口）。
    struct TestServer {
        addr: SocketAddr,
        token: String,
        shared: Arc<Shared>,
        thread: Option<JoinHandle<()>>,
    }

    impl TestServer {
        /// `fps` 原样传给 HTTP 推流循环（不经过 normalize_fps；限速测试故意用 2fps 拉长间隔）。
        fn start(fps: u32) -> Self {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind test listener");
            let addr = listener.local_addr().expect("test listener addr");
            let token = "0123456789abcdef01234567".to_string();
            let shared = Shared::new();
            let thread = spawn_http_server(listener, token.clone(), Arc::clone(&shared), fps)
                .expect("spawn test http server");
            Self {
                addr,
                token,
                shared,
                thread: Some(thread),
            }
        }

        /// 发一条原始 HTTP 请求并读到 EOF（用于 health / 404 / 405 / 400）。
        fn request(&self, raw: &str) -> String {
            let mut stream = TcpStream::connect(self.addr).expect("连接测试服务失败");
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .expect("set read timeout");
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .expect("set write timeout");
            stream.write_all(raw.as_bytes()).expect("写测试请求失败");
            let mut out = Vec::new();
            stream.read_to_end(&mut out).expect("读测试响应失败");
            String::from_utf8_lossy(&out).into_owned()
        }

        fn stop(&mut self) {
            self.shared.request_stop();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// 轮询统计直到条件满足或超时（写成功到客户端读到字节之间有个小窗口：`frames_sent` 是
    /// `write_all` 返回后才自增的，客户端可能先读到数据；断言计数前先等它落账）。
    fn wait_stats(
        server: &TestServer,
        timeout: Duration,
        mut ready: impl FnMut(&CaptureStats) -> bool,
    ) -> CaptureStats {
        let deadline = Instant::now() + timeout;
        loop {
            let stats = server.shared.stats_snapshot();
            if ready(&stats) || Instant::now() >= deadline {
                return stats;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn split_http(response: &str) -> (&str, String, &str) {
        let (head, body) = response
            .split_once("\r\n\r\n")
            .unwrap_or_else(|| panic!("响应没有空行: {response:?}"));
        let mut lines = head.split("\r\n");
        let status = lines.next().unwrap_or("");
        let headers = lines.collect::<Vec<_>>().join("\n").to_ascii_lowercase();
        (status, headers, body)
    }

    fn jpeg_fixture(tag: u8, extra: usize) -> Vec<u8> {
        let mut jpeg = vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, tag,
        ];
        jpeg.extend(std::iter::repeat_n(tag, extra));
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        jpeg
    }

    // ----- 纯逻辑单测 -----

    #[test]
    fn normalize_fps_clamps_to_15_60() {
        assert_eq!(normalize_fps(0), 15);
        assert_eq!(normalize_fps(14), 15);
        assert_eq!(normalize_fps(15), 15);
        assert_eq!(normalize_fps(40), 40);
        assert_eq!(normalize_fps(60), 60);
        assert_eq!(normalize_fps(61), 60);
        assert_eq!(normalize_fps(1000), 60);
        assert_eq!(DEFAULT_FPS, 40);
    }

    #[test]
    fn normalize_quality_clamps_to_40_95() {
        assert_eq!(normalize_quality(0), 40);
        assert_eq!(normalize_quality(39), 40);
        assert_eq!(normalize_quality(40), 40);
        assert_eq!(normalize_quality(70), 70);
        assert_eq!(normalize_quality(95), 95);
        assert_eq!(normalize_quality(96), 95);
        assert_eq!(normalize_quality(255), 95);
        assert_eq!(DEFAULT_QUALITY, 70);
    }

    #[test]
    fn normalize_print_flags_clamps_to_1_3() {
        assert_eq!(normalize_print_flags(0), 1);
        assert_eq!(normalize_print_flags(1), 1);
        assert_eq!(normalize_print_flags(2), 2);
        assert_eq!(normalize_print_flags(3), 3);
        assert_eq!(normalize_print_flags(4), 3);
        assert_eq!(normalize_print_flags(u32::MAX), 3);
        assert_eq!(DEFAULT_PRINT_FLAGS, 3);
        assert_eq!(
            CaptureOptions::default(),
            CaptureOptions {
                fps: 40,
                quality: 70,
                print_flags: 3
            }
        );
    }

    #[test]
    fn validate_frame_size_guards_small_and_huge() {
        assert!(validate_frame_size(8, 8).is_ok());
        assert_eq!(validate_frame_size(1920, 1080).unwrap(), (1920, 1080));
        assert_eq!(validate_frame_size(7680, 4320).unwrap(), (7680, 4320));
        assert!(validate_frame_size(7, 100).is_err());
        assert!(validate_frame_size(100, 7).is_err());
        assert!(validate_frame_size(0, 0).is_err());
        assert!(validate_frame_size(-1, 100).is_err());
        assert!(validate_frame_size(16_385, 8).is_err());
        assert!(validate_frame_size(10_000, 10_000).is_err()); // 100M 像素 > 上限
    }

    #[test]
    fn bgra_to_rgb_swaps_channels_and_ignores_alpha() {
        // 两像素：(B=10,G=20,R=30,A=255) 和 (B=1,G=2,R=3,A=4) → RGB: (30,20,10), (3,2,1)
        let bgra = [10u8, 20, 30, 255, 1, 2, 3, 4];
        assert_eq!(bgra_to_rgb(&bgra, 2, 1), vec![30, 20, 10, 3, 2, 1]);
        // 2x2：四像素，验证行序保持（顶朝下输入 → 顶朝下输出）。
        let bgra = [0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0, 10, 20, 30, 40];
        assert_eq!(
            bgra_to_rgb(&bgra, 2, 2),
            vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 30, 20, 10]
        );
        assert!(bgra_to_rgb(&[], 0, 0).is_empty());
    }

    #[test]
    fn bgra_to_rgb_tolerates_short_input() {
        // 7 字节只能凑 1 个整像素 → 输出 3 字节，不 panic。
        let bgra = [1u8, 2, 3, 4, 5, 6, 7];
        assert_eq!(bgra_to_rgb(&bgra, 4, 4), vec![3, 2, 1]);
        // 声明 2x2 但只给了 2 个像素：只转 2 个。
        assert_eq!(bgra_to_rgb(&bgra[..4], 2, 2), vec![3, 2, 1]);
        // 多余的字节（不足一个像素）被忽略。
        let mut long = vec![9u8, 8, 7, 6];
        long.extend_from_slice(&[1, 2, 3]);
        assert_eq!(bgra_to_rgb(&long, 1, 1), vec![7, 8, 9]);
        // 复用缓冲：先大后小要正确缩小。
        let mut buf = Vec::new();
        bgra_to_rgb_into(&[1, 2, 3, 4, 5, 6, 7, 8], 2, 1, &mut buf);
        assert_eq!(buf.len(), 6);
        bgra_to_rgb_into(&[1, 2, 3, 4], 1, 1, &mut buf);
        assert_eq!(buf, vec![3, 2, 1]);
    }

    #[test]
    fn encode_jpeg_produces_valid_soi_eoi_and_dimensions() {
        // 64x48 的彩色渐变（含纯色/渐变/噪点，避免退化数据）。
        let (w, h) = (64u32, 48u32);
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                rgb.push((x * 4) as u8);
                rgb.push((y * 5) as u8);
                rgb.push(((x * 3 + y * 7) % 256) as u8);
            }
        }
        let jpeg = encode_jpeg(&rgb, w, h, 70).expect("encode_jpeg 应成功");
        assert!(jpeg.len() > 200, "JPEG 太小: {} 字节", jpeg.len());
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8], "缺少 SOI FFD8");
        assert_eq!(&jpeg[jpeg.len() - 2..], &[0xFF, 0xD9], "缺少 EOI FFD9");
        assert_eq!(
            jpeg_dimensions(&jpeg),
            Some((w, h)),
            "SOF 里的尺寸应为 {w}x{h}"
        );

        let jpeg_low = encode_jpeg(&rgb, w, h, 40).expect("q40");
        let jpeg_high = encode_jpeg(&rgb, w, h, 95).expect("q95");
        assert_eq!(jpeg_dimensions(&jpeg_low), Some((w, h)));
        assert_eq!(jpeg_dimensions(&jpeg_high), Some((w, h)));
        assert!(
            jpeg_low.len() <= jpeg.len(),
            "q40 应不大于 q70: {} vs {}",
            jpeg_low.len(),
            jpeg.len()
        );
        assert!(
            jpeg_high.len() >= jpeg.len(),
            "q95 应不小于 q70: {} vs {}",
            jpeg_high.len(),
            jpeg.len()
        );
        // 编码器应接受任意 1..=100 的 quality，且结果仍是合法 JPEG。
        for quality in [1u8, 100, 0, 255] {
            let out = encode_jpeg(&rgb, w, h, quality).expect("quality 应被夹到合法范围");
            assert_eq!(&out[..2], &[0xFF, 0xD8]);
            assert_eq!(&out[out.len() - 2..], &[0xFF, 0xD9]);
            assert_eq!(jpeg_dimensions(&out), Some((w, h)));
        }
        // 小尺寸/非 8 倍数尺寸也能编码。
        let odd = encode_jpeg(&vec![128u8; 13 * 7 * 3], 13, 7, 70).expect("13x7");
        assert_eq!(jpeg_dimensions(&odd), Some((13, 7)));
    }

    #[test]
    fn encode_jpeg_rejects_bad_arguments() {
        assert!(encode_jpeg(&[], 0, 0, 70).is_err());
        assert!(encode_jpeg(&[], 16, 0, 70).is_err());
        assert!(encode_jpeg(&[], 0, 16, 70).is_err());
        assert!(
            encode_jpeg(&[0u8; 16 * 8 * 3 - 1], 16, 8, 70).is_err(),
            "RGB 少一字节应报错而不是 panic"
        );
        assert!(
            encode_jpeg(&[0u8; 32], 70_000, 1, 70).is_err(),
            "宽度超出 u16 应报错"
        );
        assert!(
            encode_jpeg(&[0u8; 32], 1, 70_000, 70).is_err(),
            "高度超出 u16 应报错"
        );
        let err = encode_jpeg(&[0u8; 4], 16, 8, 70).unwrap_err();
        assert!(err.contains("RGB 数据不足"), "err={err}");
    }

    #[test]
    fn jpeg_dimensions_rejects_garbage() {
        assert_eq!(jpeg_dimensions(&[]), None);
        assert_eq!(jpeg_dimensions(&[0xFF, 0xD8]), None);
        assert_eq!(jpeg_dimensions(&[0x00, 0x00, 0xFF, 0xD9]), None); // 缺 SOI
        assert_eq!(jpeg_dimensions(&[0xFF, 0xD8, 0x00, 0x01, 0x02]), None); // 非标记
        assert_eq!(jpeg_dimensions(&[0xFF, 0xD8, 0xFF, 0xD9]), None); // 只有 SOI+EOI
        assert_eq!(
            jpeg_dimensions(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x00]),
            None
        ); // APP0 长度越界
        assert_eq!(jpeg_dimensions(&[0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x02]), None); // SOF 长度非法
                                                                                  // 手工拼一个最小 SOF0：SOI + SOF0(len=8, prec=8, h=2, w=3) + EOI
        let manual = [
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x08, 0x08, 0x00, 0x02, 0x00, 0x03, 0x01, 0x11, 0x00,
            0xFF, 0xD9,
        ];
        assert_eq!(jpeg_dimensions(&manual), Some((3, 2)));
    }

    #[test]
    fn generate_token_is_24_hex_chars_and_unique() {
        let token = generate_token();
        assert_eq!(token.len(), TOKEN_LEN);
        assert!(
            token.bytes().all(|b| b.is_ascii_hexdigit()),
            "token={token}"
        );
        let mut seen = HashSet::new();
        for _ in 0..200 {
            let t = generate_token();
            assert_eq!(t.len(), TOKEN_LEN);
            assert!(t.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(seen.insert(t), "200 次生成出现重复 token");
        }
    }

    #[test]
    fn parse_stream_request_routes() {
        let token = "abcdef0123456789abcdef01";
        let ok = format!("GET /stream/{token} HTTP/1.1");
        assert_eq!(parse_stream_request(&ok, token), StreamRoute::Stream);
        assert_eq!(
            parse_stream_request(&format!("GET /stream/{token} HTTP/1.0"), token),
            StreamRoute::Stream
        );
        assert_eq!(
            parse_stream_request(&format!("GET /stream/{token} HTTP/1.1\r\n"), token),
            StreamRoute::Stream
        );
        assert_eq!(
            parse_stream_request(&format!("  GET   /stream/{token}   HTTP/1.1  "), token),
            StreamRoute::Stream
        );
        assert_eq!(
            parse_stream_request("GET /health HTTP/1.1", token),
            StreamRoute::Health
        );
        assert_eq!(
            parse_stream_request("GET /health HTTP/1.0\r\n", token),
            StreamRoute::Health
        );

        // token/路径不符 → 一律 NotFound（含前缀相同、多斜杠、带 query、空 token、其它路径）。
        for bad in [
            format!("GET /stream/{token}x HTTP/1.1"),
            format!("GET /stream/x{token} HTTP/1.1"),
            format!("GET /stream/{token}/ HTTP/1.1"),
            format!("GET /stream/{token}/extra HTTP/1.1"),
            format!("GET /stream/{token}?x=1 HTTP/1.1"),
            "GET /stream/ HTTP/1.1".to_string(),
            "GET /stream HTTP/1.1".to_string(),
            "GET /health?x=1 HTTP/1.1".to_string(),
            "GET /health/ HTTP/1.1".to_string(),
            "GET / HTTP/1.1".to_string(),
            "GET /favicon.ico HTTP/1.1".to_string(),
            "GET /stream/ABCDEF0123456789ABCDEF01 HTTP/1.1".to_string(), // token 大小写敏感
        ] {
            assert_eq!(
                parse_stream_request(&bad, token),
                StreamRoute::NotFound,
                "bad={bad}"
            );
        }
        assert_eq!(
            parse_stream_request("GET /stream/ HTTP/1.1", ""),
            StreamRoute::NotFound
        );

        // 方法不是 GET（路径合法）→ 405。
        for bad in [
            format!("POST /stream/{token} HTTP/1.1"),
            format!("HEAD /stream/{token} HTTP/1.1"),
            format!("DELETE /stream/{token} HTTP/1.1"),
            "POST /health HTTP/1.1".to_string(),
            "HEAD /health HTTP/1.1".to_string(),
        ] {
            assert_eq!(
                parse_stream_request(&bad, token),
                StreamRoute::MethodNotAllowed,
                "bad={bad}"
            );
        }
        // 方法不是 GET 且路径也不存在 → 仍按路径优先 404。
        assert_eq!(
            parse_stream_request("POST /nope HTTP/1.1", token),
            StreamRoute::NotFound
        );

        // 请求行格式不合法 → 400。
        for bad in [
            "",
            "GARBAGE",
            "GET",
            "GET /health",
            "GET /health HTTP/1.1 extra",
            "GET /health FTP/1.1",
            "GET /stream/token",
            "GET  HTTP/1.1",
        ] {
            assert_eq!(
                parse_stream_request(bad, token),
                StreamRoute::BadRequest,
                "bad={bad:?}"
            );
        }
    }

    #[test]
    fn boundary_and_response_heads_are_well_formed() {
        assert_eq!(
            boundary_header(),
            "multipart/x-mixed-replace; boundary=frame"
        );
        assert_eq!(STREAM_BOUNDARY, "frame");
        let head = stream_response_head();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "head={head}");
        assert!(head.ends_with("\r\n\r\n"), "head={head}");
        for needle in [
            "Content-Type: multipart/x-mixed-replace; boundary=frame\r\n",
            "Cache-Control: no-store\r\n",
            "Connection: close\r\n",
            "Pragma: no-cache\r\n",
        ] {
            assert!(head.contains(needle), "缺少 {needle:?}: {head}");
        }
        assert!(
            !head.to_ascii_lowercase().contains("content-length"),
            "MJPEG 响应头不应带 Content-Length: {head}"
        );
        // 普通响应：health / 404 都带 no-store + close + 正确 Content-Length。
        let health = text_response("200 OK", "ok\n");
        assert!(health.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(health.contains("Content-Length: 3\r\n"));
        assert!(health.contains("Cache-Control: no-store\r\n"));
        assert!(health.contains("Connection: close\r\n"));
        assert!(health.ends_with("\r\n\r\nok\n"));
        let nf = text_response("404 Not Found", "not found\n");
        assert!(
            nf.contains("Content-Length: 10\r\n"),
            "not found\\n 应为 10 字节: {nf}"
        );
        assert!(nf.ends_with("\r\n\r\nnot found\n"));
        let mna = method_not_allowed_response();
        assert!(mna.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
        assert!(mna.contains("Allow: GET\r\n"));
        assert!(
            mna.contains("Content-Length: 19\r\n"),
            "method not allowed\\n 应为 19 字节: {mna}"
        );
    }

    #[test]
    fn frame_part_matches_mjpeg_wire_format() {
        let jpeg = [0xFFu8, 0xD8, 0x01, 0x02, 0x03, 0xFF, 0xD9];
        let part = frame_part(&jpeg);
        let expected = b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 7\r\n\r\n\xFF\xD8\x01\x02\x03\xFF\xD9\r\n";
        assert_eq!(part, expected);
        // Content-Length 是十进制字节数，且后面紧跟空行与原始 JPEG。
        let big = vec![0u8; 123_456];
        let part = frame_part(&big);
        assert!(part
            .starts_with(b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 123456\r\n\r\n"));
        assert_eq!(
            part.len(),
            123_456
                + "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 123456\r\n\r\n".len()
                + 2
        );
    }

    // ----- HTTP 行为单测（真实 loopback socket，不依赖窗口） -----

    #[test]
    fn http_routes_health_404_405_400_and_reuses_server() {
        let server = TestServer::start(40);
        let token = server.token.clone();

        // health：连续多个连接都能拿到 200（顺序服务、一次一个）。
        for _ in 0..2 {
            let resp = server.request("GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
            let (status, headers, body) = split_http(&resp);
            assert_eq!(status, "HTTP/1.1 200 OK", "resp={resp:?}");
            assert_eq!(body, "ok\n");
            assert!(
                headers.contains("content-type: text/plain; charset=utf-8"),
                "{headers}"
            );
            assert!(headers.contains("cache-control: no-store"), "{headers}");
            assert!(headers.contains("connection: close"), "{headers}");
            assert!(headers.contains("content-length: 3"), "{headers}");
        }

        // token 不符 → 404（不能误当成流）。
        let resp = server.request(&format!(
            "GET /stream/{token}x HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        ));
        let (status, headers, body) = split_http(&resp);
        assert_eq!(status, "HTTP/1.1 404 Not Found", "resp={resp:?}");
        assert_eq!(body, "not found\n");
        assert!(headers.contains("cache-control: no-store"), "{headers}");
        assert!(headers.contains("connection: close"), "{headers}");
        assert_eq!(headers, "content-type: text/plain; charset=utf-8\ncontent-length: 10\ncache-control: no-store\nconnection: close");

        // 路径不符 → 404。
        let resp = server.request("GET /nope HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert_eq!(split_http(&resp).0, "HTTP/1.1 404 Not Found");
        let resp = server.request("GET /stream/ HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert_eq!(split_http(&resp).0, "HTTP/1.1 404 Not Found");

        // 非 GET → 405 + Allow: GET。
        let resp = server.request(&format!(
            "POST /stream/{token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        ));
        let (status, headers, body) = split_http(&resp);
        assert_eq!(status, "HTTP/1.1 405 Method Not Allowed", "resp={resp:?}");
        assert!(headers.contains("allow: get"), "{headers}");
        assert_eq!(body, "method not allowed\n");
        let resp = server.request("POST /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert_eq!(split_http(&resp).0, "HTTP/1.1 405 Method Not Allowed");

        // 请求行不合法 → 400。
        let resp = server.request("GARBAGE\r\n\r\n");
        let (status, headers, body) = split_http(&resp);
        assert_eq!(status, "HTTP/1.1 400 Bad Request", "resp={resp:?}");
        assert_eq!(body, "bad request\n");
        assert!(headers.contains("connection: close"), "{headers}");
        let resp = server.request("GET /health\r\n\r\n");
        assert_eq!(split_http(&resp).0, "HTTP/1.1 400 Bad Request");

        // 服务仍在：再来一次 health 仍 200（404/400/405 不会把服务带崩）。
        let resp = server.request("GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert_eq!(split_http(&resp).0, "HTTP/1.1 200 OK");

        let stats = server.shared.stats_snapshot();
        assert!(
            stats.client_connections >= 10,
            "client_connections={}",
            stats.client_connections
        );
        assert_eq!(stats.frames_published, 0);
        assert!(server.shared.latest_frame().is_none());
    }

    #[test]
    fn http_stream_serves_latest_frame_and_overwrites_stale() {
        // 30fps（33ms 间隔）：既让「新帧立刻推送」在 2s 读超时内稳稳通过，也让 burst 窗口足够宽，
        // 能明确区分「只发最新帧」和「把 5 帧旧数据排队发出」。
        let server = TestServer::start(30);
        let frames: Vec<Vec<u8>> = (1..=20u8)
            .map(|tag| jpeg_fixture(tag, 8 + tag as usize))
            .collect();
        // 连接前先连续发布 20 帧：latest 只留最后一帧（覆盖不排队）。
        for frame in &frames {
            server
                .shared
                .publish(64, 48, frame.clone(), 100, 200, Instant::now());
        }
        assert_eq!(server.shared.latest_frame().expect("latest").seq, 20);
        assert_eq!(server.shared.stats_snapshot().frames_published, 20);

        let mut client = StreamClient::connect(server.addr, &server.token);
        let head = client
            .read_head(Duration::from_secs(2))
            .expect("MJPEG 响应头");
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "head={head}");
        assert!(head.ends_with("\r\n\r\n"), "head={head}");
        let lower = head.to_ascii_lowercase();
        assert!(
            lower.contains("content-type: multipart/x-mixed-replace; boundary=frame\r\n"),
            "head={head}"
        );
        assert!(lower.contains("cache-control: no-store\r\n"), "head={head}");
        assert!(lower.contains("connection: close\r\n"), "head={head}");
        assert!(
            !lower.contains("content-length"),
            "MJPEG 响应头不应带 Content-Length: {head}"
        );

        // 第一帧必须是第 20 帧：旧帧被覆盖，不排队。
        let first = client.read_frame(Duration::from_secs(2)).expect("第一帧");
        assert_eq!(first, frames[19], "连接后应直接拿到最新帧（第 20 帧）");
        assert_eq!(server.shared.latest_frame().expect("latest").seq, 20);

        // 发布第 21 帧 → 立刻推给已连接的客户端。
        let frame_21 = jpeg_fixture(21, 16);
        server
            .shared
            .publish(64, 48, frame_21.clone(), 100, 200, Instant::now());
        let second = client.read_frame(Duration::from_secs(2)).expect("第二帧");
        assert_eq!(second, frame_21, "新帧应立刻被推送");

        // 没有新帧时不应重复写（既不发旧帧也不再发同一帧）。
        assert!(
            client.read_frame(Duration::from_millis(150)).is_none(),
            "没有新帧却收到了额外数据"
        );

        // 再快速连发 5 帧（不读）：TCP 里可能已有 1 帧在途，但绝不会把 5 帧全排队。
        let sent_before_burst = server.shared.stats_snapshot().frames_sent;
        for tag in 22..=26u8 {
            server
                .shared
                .publish(64, 48, jpeg_fixture(tag, 16), 0, 0, Instant::now());
        }
        let latest = server.shared.latest_frame().expect("latest");
        assert_eq!(latest.seq, 26);
        let mut got = Vec::new();
        while let Some(frame) = client.read_frame(Duration::from_millis(250)) {
            got.push(frame);
            assert!(
                got.len() <= 2,
                "旧帧被排队发出了 {} 帧（应只保留最新）",
                got.len()
            );
        }
        assert!(!got.is_empty(), "发布新帧后应至少收到一帧");
        assert_eq!(
            got.last().expect("got"),
            &jpeg_fixture(26, 16),
            "最后收到的应是第 26 帧（最新帧）"
        );
        let sent_after_burst = server.shared.stats_snapshot().frames_sent;
        assert!(
            sent_after_burst > sent_before_burst,
            "burst 后应至少再发 1 帧（before={sent_before_burst}, after={sent_after_burst}）"
        );
    }

    #[test]
    fn http_stream_reconnect_and_concurrent_clients() {
        let server = TestServer::start(120);
        let frame_a = jpeg_fixture(1, 32);
        server
            .shared
            .publish(128, 72, frame_a.clone(), 0, 0, Instant::now());

        // 两路并发连接都能拿到当前最新帧。
        let mut client_a = StreamClient::connect(server.addr, &server.token);
        let head_a = client_a
            .read_head(Duration::from_secs(2))
            .expect("A 响应头");
        assert!(head_a.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(
            client_a
                .read_frame(Duration::from_secs(2))
                .expect("A 第一帧"),
            frame_a
        );

        let mut client_b = StreamClient::connect(server.addr, &server.token);
        let head_b = client_b
            .read_head(Duration::from_secs(2))
            .expect("B 响应头");
        assert!(head_b.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(
            client_b
                .read_frame(Duration::from_secs(2))
                .expect("B 第一帧"),
            frame_a
        );

        // 断开 A，发布新帧：B 仍在线并收到新帧。
        drop(client_a);
        let frame_b = jpeg_fixture(2, 40);
        server
            .shared
            .publish(128, 72, frame_b.clone(), 0, 0, Instant::now());
        assert_eq!(
            client_b
                .read_frame(Duration::from_secs(2))
                .expect("B 第二帧"),
            frame_b
        );

        // 重新连接 C：会话还在，C 也能拿到最新帧。
        let mut client_c = StreamClient::connect(server.addr, &server.token);
        let head_c = client_c
            .read_head(Duration::from_secs(2))
            .expect("C 响应头");
        assert!(head_c.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(
            client_c
                .read_frame(Duration::from_secs(2))
                .expect("C 第一帧"),
            frame_b
        );

        drop(client_b);
        drop(client_c);
        let stats = wait_stats(&server, Duration::from_secs(1), |s| s.frames_sent >= 4);
        assert_eq!(stats.frames_published, 2);
        assert!(
            stats.frames_sent >= 4,
            "frames_sent={} (A1+B1+B2+C1 至少 4)",
            stats.frames_sent
        );
        assert!(
            stats.client_connections >= 3,
            "client_connections={}",
            stats.client_connections
        );
    }

    #[test]
    fn http_stream_rate_limited_and_no_duplicate_frames() {
        // 直接用 2fps 起 HTTP 推流循环，把间隔拉长到 500ms，避免计时抖动造成假阴性；
        // 生产入口的 15..=60 夹取由 normalize_fps_clamps_to_15_60 覆盖。
        let server = TestServer::start(2);
        let frame_1 = jpeg_fixture(1, 16);
        server
            .shared
            .publish(64, 48, frame_1.clone(), 0, 0, Instant::now());

        let mut client = StreamClient::connect(server.addr, &server.token);
        let head = client.read_head(Duration::from_secs(2)).expect("响应头");
        assert!(head.starts_with("HTTP/1.1 200 OK"));
        let first = client.read_frame(Duration::from_secs(2)).expect("第一帧");
        assert_eq!(first, frame_1);
        let first_received_at = Instant::now();

        // 在限速窗口里连续发布 10 帧：服务端应只发最新一帧，并且要等到间隔窗口结束。
        for tag in 2..=11u8 {
            server
                .shared
                .publish(64, 48, jpeg_fixture(tag, 16), 0, 0, Instant::now());
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(server.shared.latest_frame().expect("latest").seq, 11);

        let second = client.read_frame(Duration::from_secs(2)).expect("第二帧");
        let gap = first_received_at.elapsed();
        assert!(
            gap >= Duration::from_millis(350),
            "fps 上限未生效：两帧只隔了 {gap:?}（2fps 应 ≥ 500ms）"
        );
        assert_eq!(
            second,
            jpeg_fixture(11, 16),
            "应直接发最新帧（seq=11），不能把 seq=2..10 排队发出"
        );

        // 之后没有新帧：不应再写任何东西（不重复、不发心跳）。
        assert!(
            client.read_frame(Duration::from_millis(200)).is_none(),
            "没有新帧却收到了额外数据"
        );

        // 再发布一帧：能继续正常推送。
        let frame_12 = jpeg_fixture(12, 16);
        server
            .shared
            .publish(64, 48, frame_12.clone(), 0, 0, Instant::now());
        assert_eq!(
            client.read_frame(Duration::from_secs(2)).expect("第三帧"),
            frame_12
        );
        let stats = wait_stats(&server, Duration::from_secs(1), |s| s.frames_sent >= 3);
        assert_eq!(stats.frames_sent, 3);
    }

    #[test]
    fn http_stop_is_prompt_and_closes_listener_and_streams() {
        let mut server = TestServer::start(40);
        let addr = server.addr;
        let frame_1 = jpeg_fixture(1, 64);
        server
            .shared
            .publish(64, 48, frame_1.clone(), 0, 0, Instant::now());

        let mut client = StreamClient::connect(addr, &server.token);
        let head = client.read_head(Duration::from_secs(2)).expect("响应头");
        assert!(head.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(
            client.read_frame(Duration::from_secs(2)).expect("第一帧"),
            frame_1
        );

        // 一条「连上但不发请求」的空闲连接：worker 会阻塞在读请求行上，stop 必须靠 shutdown 把它叫醒。
        let idle = TcpStream::connect(addr).expect("连接 idle");
        idle.set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set idle read timeout");
        thread::sleep(Duration::from_millis(40)); // 让 accept 把 idle 收进来、worker 进入等请求头
        assert!(!server.thread.as_ref().expect("http thread").is_finished());

        let stop_started = Instant::now();
        server.stop();
        let stop_elapsed = stop_started.elapsed();
        assert!(
            stop_elapsed < Duration::from_secs(1),
            "stop() 用了 {stop_elapsed:?}，应远小于 1 秒（含空闲连接）"
        );

        // 监听已关闭：新连接失败（端口不再接受连接）。
        let retry = TcpStream::connect_timeout(&addr, Duration::from_millis(500));
        assert!(retry.is_err(), "stop 后监听端口应已关闭");

        // 在连的流连接被服务端 shutdown：继续读应很快得到 EOF/错误，而不是等到 2 秒读超时。
        let mut buf = [0u8; 16];
        let read_started = Instant::now();
        let read_result = client.stream.read(&mut buf);
        assert!(
            matches!(read_result, Ok(0) | Err(_)),
            "unexpected read result: {read_result:?}"
        );
        assert!(
            read_started.elapsed() < Duration::from_millis(500),
            "流连接未及时关闭: {:?}",
            read_started.elapsed()
        );

        // 再 stop 一次：幂等，不 panic。
        server.stop();
        drop(idle);
    }

    #[test]
    fn http_service_busy_when_too_many_clients() {
        // 占满 MAX_STREAM_CLIENTS 条连接后，下一条应得到 503（服务本身不崩）。
        let mut server = TestServer::start(40);
        let mut clients: Vec<StreamClient> = Vec::new();
        for _ in 0..MAX_STREAM_CLIENTS {
            let mut c = StreamClient::connect(server.addr, &server.token);
            let head = c.read_head(Duration::from_secs(2)).expect("并发连接响应头");
            assert!(head.starts_with("HTTP/1.1 200 OK"), "head={head}");
            clients.push(c);
        }
        // 给 accept 循环一点时间把第 16 条 worker 都登记进 workers。
        thread::sleep(Duration::from_millis(80));
        let resp = server.request("GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let (status, _headers, body) = split_http(&resp);
        assert_eq!(status, "HTTP/1.1 503 Service Unavailable", "resp={resp:?}");
        assert_eq!(body, "service busy\n");
        server.stop();
        drop(clients);
    }

    #[test]
    fn capture_session_start_rejects_invalid_hwnd() {
        let err = CaptureSession::start(0, 40, 70).expect_err("空句柄应启动失败");
        assert!(err.contains("句柄"), "err={err}");
        // 明显不存在的窗口句柄：IsWindow 返回 FALSE，应 Err 而不是 panic 或起一个空转会话。
        let err = CaptureSession::start(0x0BAD_5EED, 40, 70).expect_err("无效句柄应启动失败");
        assert!(err.contains("无效") || err.contains("销毁"), "err={err}");
        // 无效句柄不应该漏掉端口/线程：再 start 一次正常路径（0 句柄）仍然干净失败。
        assert!(CaptureSession::start(0, 0, 0).is_err());
    }

    // ----- 真机手动测试（#[ignore]）：需要真实 Wallpaper Engine 场景窗口 -----

    struct TopWindow {
        hwnd: isize,
        title: String,
        class: String,
        width: i32,
        height: i32,
        visible: bool,
    }

    fn window_text(hwnd: HWND, class: bool) -> String {
        let mut buf = [0u16; 256];
        let len = unsafe {
            if class {
                GetClassNameW(hwnd, &mut buf)
            } else {
                GetWindowTextW(hwnd, &mut buf)
            }
        };
        if len <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..len as usize])
        }
    }

    unsafe extern "system" fn collect_top_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是 list_top_level_windows 里传入的 &mut Vec<TopWindow>。
        let out = unsafe { &mut *(lparam.0 as *mut Vec<TopWindow>) };
        let mut rect = RECT::default();
        let (width, height) = unsafe {
            if GetClientRect(hwnd, &mut rect).is_ok() {
                (rect.right - rect.left, rect.bottom - rect.top)
            } else {
                (0, 0)
            }
        };
        out.push(TopWindow {
            hwnd: hwnd.0 as isize,
            title: window_text(hwnd, false),
            class: window_text(hwnd, true),
            width,
            height,
            visible: unsafe { IsWindowVisible(hwnd).as_bool() },
        });
        BOOL(1)
    }

    fn list_top_level_windows() -> Vec<TopWindow> {
        let mut out: Vec<TopWindow> = Vec::new();
        unsafe {
            let _ = EnumWindows(
                Some(collect_top_window),
                LPARAM(&mut out as *mut Vec<TopWindow> as isize),
            );
        }
        out
    }

    fn parse_hwnd(raw: &str) -> Option<isize> {
        let text = raw.trim();
        let value = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            usize::from_str_radix(hex, 16).ok()?
        } else {
            text.parse::<usize>().ok()?
        };
        Some(value as isize)
    }

    /// 不设环境变量时，按标题/类名猜一个最像 WPE 壁纸渲染窗口的候选（取客户区面积最大者）。
    fn guess_wpe_window() -> Option<TopWindow> {
        let mut best: Option<TopWindow> = None;
        for window in list_top_level_windows() {
            if !window.visible || window.width < 64 || window.height < 64 {
                continue;
            }
            let title = window.title.to_ascii_lowercase();
            let class = window.class.to_ascii_lowercase();
            let looks_wpe = title.contains("wallpaper engine")
                || (title.contains("wallpaper")
                    && (class.contains("cef")
                        || class.contains("chrome")
                        || class.contains("webview")))
                || class.contains("wallpaper");
            if !looks_wpe {
                continue;
            }
            let area = i64::from(window.width) * i64::from(window.height);
            let better = best
                .as_ref()
                .is_none_or(|current| area > i64::from(current.width) * i64::from(current.height));
            if better {
                best = Some(window);
            }
        }
        best
    }

    fn http_get(addr: SocketAddr, path: &str) -> String {
        let mut stream = TcpStream::connect(addr).expect("连接会话端口失败");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("set read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .expect("set write timeout");
        let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        stream.write_all(request.as_bytes()).expect("写 GET 失败");
        let mut out = Vec::new();
        stream.read_to_end(&mut out).expect("读 GET 响应失败");
        String::from_utf8_lossy(&out).into_owned()
    }

    /// 真机辅助：列出可见窗口（含标题含 wallpaper 的窗口的子窗口），帮你挑 `MINERADIO_WPE_TEST_HWND`。
    ///
    /// 跑法：`cmd /c "ztest\cargo.bat test -p mineradio-native real_machine_list_capture_candidates -- --ignored --nocapture"`
    #[test]
    #[ignore = "真机手动测试：需要先启动 Wallpaper Engine；列出候选窗口供挑 MINERADIO_WPE_TEST_HWND"]
    fn real_machine_list_capture_candidates() {
        println!("== 可见顶层窗口（客户区 >= 64x64，标题非空或 CEF 类）==");
        let mut any = false;
        for window in list_top_level_windows() {
            if window.visible
                && window.width >= 64
                && window.height >= 64
                && (!window.title.is_empty() || window.class.to_ascii_lowercase().contains("cef"))
            {
                any = true;
                println!(
                    "hwnd=0x{:x} client={}x{} class={:?} title={:?}",
                    window.hwnd, window.width, window.height, window.class, window.title
                );
            }
        }
        // WPE 的场景渲染窗口常常是「Wallpaper Engine」主窗口的子窗口 / CEF 窗口，一并列出来。
        unsafe extern "system" fn collect_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: lparam 是 &mut Vec<(isize, String, String, i32, i32)>。
            let out = unsafe { &mut *(lparam.0 as *mut Vec<(isize, String, String, i32, i32)>) };
            let mut rect = RECT::default();
            let (width, height) = unsafe {
                if GetClientRect(hwnd, &mut rect).is_ok() {
                    (rect.right - rect.left, rect.bottom - rect.top)
                } else {
                    (0, 0)
                }
            };
            out.push((
                hwnd.0 as isize,
                window_text(hwnd, false),
                window_text(hwnd, true),
                width,
                height,
            ));
            BOOL(1)
        }
        for parent in list_top_level_windows() {
            if !parent.title.to_ascii_lowercase().contains("wallpaper") {
                continue;
            }
            println!(
                "== 父窗口 hwnd=0x{:x} title={:?} 的子窗口 ==",
                parent.hwnd, parent.title
            );
            let mut children: Vec<(isize, String, String, i32, i32)> = Vec::new();
            unsafe {
                let _ = EnumChildWindows(
                    Some(HWND(parent.hwnd as *mut c_void)),
                    Some(collect_child),
                    LPARAM(&mut children as *mut Vec<(isize, String, String, i32, i32)> as isize),
                );
            }
            for (hwnd, title, class, width, height) in children {
                if width >= 64 && height >= 64 {
                    println!("  child hwnd=0x{hwnd:x} client={width}x{height} class={class:?} title={title:?}");
                }
            }
            any = true;
        }
        if !any {
            println!("没有发现明显的 Wallpaper Engine / CEF 窗口（先启动 WPE 壁纸再跑）。");
        }
        println!("把目标 HWND（例如 0x123456）设到环境变量 MINERADIO_WPE_TEST_HWND 后重跑 real_machine_capture_and_mjpeg。");
        println!("也可直接重跑 real_machine_capture_and_mjpeg：不设环境变量时会按标题/类名自动猜 WPE 窗口。");
    }

    /// 真机手动测试：真实窗口抓帧 → JPEG → MJPEG HTTP 流，验证 SOI/EOI/尺寸、帧率、HTTP 流与 stop()。
    ///
    /// 跑法（先启动 Wallpaper Engine 并让壁纸处于播放状态）：
    /// ```text
    ///   set MINERADIO_WPE_TEST_HWND=0x...        （可选；不设则按标题/类名猜）
    ///   set MINERADIO_WPE_TEST_JPEG=C:\Temp\wpe-frame.jpg   （可选；把第一帧落盘人工确认）
    ///   cmd /c "ztest\cargo.bat test -p mineradio-native real_machine_capture -- --ignored --nocapture"
    /// ```
    #[test]
    #[ignore = "真机手动测试：需要真实 Wallpaper Engine 场景窗口（设 MINERADIO_WPE_TEST_HWND 或启动 WPE）"]
    fn real_machine_capture_and_mjpeg() {
        let hwnd = match std::env::var("MINERADIO_WPE_TEST_HWND") {
            Ok(raw) => parse_hwnd(&raw).unwrap_or_else(|| {
                panic!("MINERADIO_WPE_TEST_HWND={raw:?} 不是合法窗口句柄（用 0x... 或十进制）")
            }),
            Err(_) => match guess_wpe_window() {
                Some(window) => {
                    println!(
            "未设 MINERADIO_WPE_TEST_HWND，按标题/类名猜测源窗口: hwnd=0x{:x} title={:?} class={:?} client={}x{}",
            window.hwnd, window.title, window.class, window.width, window.height
          );
                    window.hwnd
                }
                None => {
                    println!("跳过：没有找到 Wallpaper Engine 窗口。请先启动 WPE 壁纸，或设 MINERADIO_WPE_TEST_HWND=0x...（可先跑 real_machine_list_capture_candidates 看候选）。");
                    return;
                }
            },
        };

        let mut session = CaptureSession::start(hwnd, 40, 70)
            .unwrap_or_else(|e| panic!("启动抓帧失败（hwnd=0x{hwnd:x}）: {e}"));
        println!("session: {session:?}");
        println!(
            "stream_url={} port={} token={}",
            session.stream_url, session.port, session.token
        );

        // 1) 第一帧：5 秒内应抓到，且是合法 JPEG、尺寸与 SOF 一致。
        let first = session
            .wait_for_frame(0, Duration::from_secs(5))
            .unwrap_or_else(|| {
                panic!(
                    "5 秒内没有抓到第一帧（窗口可能最小化/不可见/被挡住；last_error={:?}）",
                    session.last_error()
                )
            });
        let stats = session.stats();
        println!(
            "first frame: seq={} {}x{} jpeg={}B grab={}us encode={}us",
            first.seq,
            first.width,
            first.height,
            first.jpeg.len(),
            stats.last_grab_us,
            stats.last_encode_us
        );
        assert!(first.jpeg.starts_with(&[0xFF, 0xD8]), "JPEG 缺少 SOI FFD8");
        assert!(first.jpeg.ends_with(&[0xFF, 0xD9]), "JPEG 缺少 EOI FFD9");
        assert_eq!(
            jpeg_dimensions(&first.jpeg),
            Some((first.width, first.height)),
            "JPEG SOF 尺寸应与帧宽高一致"
        );
        assert!(first.width >= MIN_FRAME_SIDE as u32 && first.height >= MIN_FRAME_SIDE as u32);
        if let Ok(path) = std::env::var("MINERADIO_WPE_TEST_JPEG") {
            std::fs::write(&path, &first.jpeg).expect("写出首帧 JPEG 失败");
            println!("已保存首帧 JPEG: {path}");
        }

        // 2) 采样 2 秒统计实际抓帧速率（WPE 1080p 在 Electron 实测 ≈38fps；这里只打印 + 做宽松下限断言）。
        let sample_started = Instant::now();
        let mut last_seq = first.seq;
        let mut sampled = 0u32;
        while sample_started.elapsed() < Duration::from_secs(2) {
            match session.wait_for_frame(last_seq, Duration::from_millis(500)) {
                Some(frame) => {
                    last_seq = frame.seq;
                    sampled += 1;
                }
                None => {
                    if !session.is_running() {
                        break;
                    }
                }
            }
        }
        let sample_secs = sample_started.elapsed().as_secs_f64();
        let measured_fps = f64::from(sampled) / sample_secs;
        let stats = session.stats();
        println!(
            "2 秒采样: {sampled} 帧, ≈{measured_fps:.1} fps, stats={stats:?}, last_error={:?}",
            session.last_error()
        );
        assert!(
            stats.frames_published >= 2,
            "抓帧线程没有持续推进: stats={stats:?}"
        );
        assert!(sampled >= 1, "2 秒内没有等到第 2 帧");
        assert!(stats.last_jpeg_bytes > 0);

        // 3) 真实 TCP 拉 MJPEG：校验响应头与至少一帧合法 JPEG。
        let mut client = StreamClient::connect_stream_url(&session.stream_url);
        let head = client
            .read_head(Duration::from_secs(2))
            .expect("MJPEG 响应头");
        assert!(head.starts_with("HTTP/1.1 200 OK"), "head={head}");
        assert!(
            head.to_ascii_lowercase()
                .contains("content-type: multipart/x-mixed-replace; boundary=frame\r\n"),
            "head={head}"
        );
        let jpeg = client
            .read_frame(Duration::from_secs(3))
            .expect("3 秒内没从 MJPEG 流读到帧");
        assert!(
            jpeg.starts_with(&[0xFF, 0xD8]) && jpeg.ends_with(&[0xFF, 0xD9]),
            "MJPEG 帧不是合法 JPEG（SOI/EOI）"
        );
        let (jpeg_w, jpeg_h) = jpeg_dimensions(&jpeg).expect("解析 MJPEG 帧的 JPEG SOF 尺寸失败");
        assert_eq!(
            (jpeg_w, jpeg_h),
            (first.width, first.height),
            "MJPEG 帧尺寸应与抓帧尺寸一致"
        );
        println!("MJPEG 首帧: {}B, {jpeg_w}x{jpeg_h}", jpeg.len());

        // 4) /health 探活 + 错 token 404。
        let authority = session
            .stream_url
            .strip_prefix("http://")
            .expect("stream_url 应以 http:// 开头")
            .split('/')
            .next()
            .expect("authority");
        let addr: SocketAddr = authority.parse().expect("解析 stream_url 主机失败");
        let health = http_get(addr, "/health");
        assert!(
            health.starts_with("HTTP/1.1 200 OK"),
            "health resp={health:?}"
        );
        let not_found = http_get(addr, &format!("/stream/{}x", session.token));
        assert!(
            not_found.starts_with("HTTP/1.1 404 Not Found"),
            "404 resp={not_found:?}"
        );
        println!("/health=200, 错 token=404 OK");

        // 5) stop()：应快速返回（在连的 MJPEG 客户端与被 shutdown 的连接都要退出）。
        let stop_started = Instant::now();
        session.stop();
        let stop_elapsed = stop_started.elapsed();
        println!("stop() 用时 {stop_elapsed:?}");
        assert!(
            stop_elapsed < Duration::from_secs(1),
            "stop() 太慢: {stop_elapsed:?}"
        );
        assert!(!session.is_running());
        drop(client);
    }
}
