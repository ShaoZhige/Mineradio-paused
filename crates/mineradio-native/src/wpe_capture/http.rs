//! 回环 MJPEG / JPEG HTTP 服务：非阻塞 accept + 每连接一个 worker + 推流循环。
//!
//! 路由与报文拼接是纯函数（可单测）；socket 读写、连接登记与停止清理都在这里。

use std::io::{self, ErrorKind, IoSlice, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::frame::{push_frame_header, sleep_until, Shared};

// ---------------------------------------------------------------------------
// HTTP / 流常量（与 Electron 版 wallpaper-engine-capture-worker.js 对齐）
// ---------------------------------------------------------------------------

/// MJPEG 的 multipart boundary 名称（`--frame`）。
pub const STREAM_BOUNDARY: &str = "frame";

/// 单个 HTTP 连接最多允许 16 个并发（MJPEG 长连接占一个；多出来的直接回 503）。
pub const MAX_STREAM_CLIENTS: usize = 16;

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
pub(super) const TOKEN_LEN: usize = 24;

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

/// 生成 24 位十六进制（96 bit）的随机 token。
///
/// 不引入 `rand`：用标准库 `RandomState`（每实例由操作系统随机种子初始化）对
/// 时间 / 进程号 / 栈地址 / 计数器做 SipHash，拼出 24 个十六进制字符。
pub(super) fn generate_token() -> String {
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

/// 简单文本响应（health / 400 / 404 / 503），统一 `Connection: close` + `Cache-Control: no-store`。
pub(super) fn text_response(status: &str, body: &str) -> String {
    format!(
    "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
    body.len()
  )
}

/// 405 响应（路径合法但方法不是 GET）。
pub(super) fn method_not_allowed_response() -> String {
    let body = "method not allowed\n";
    format!(
    "HTTP/1.1 405 Method Not Allowed\r\nAllow: GET\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
    body.len()
  )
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
    // 复用同一段 multipart 头缓冲（~96 字节），每帧只做长度数字替换；JPEG 本体零拷贝发送。
    let mut header = Vec::with_capacity(128);
    loop {
        if shared.is_stopped() {
            break;
        }
        // 有新帧才写；wait_for_frame_after 在发布/停止时立刻被 condvar 唤醒。
        let Some(mut frame) = shared.wait_for_frame_after(last_seq, STREAM_WAIT_SLICE) else {
            continue;
        };
        // fps 上限：距离上次发送不足一个间隔时，等到窗口结束；期间若又出了更新帧，优先发最新帧。
        let scheduled = next_send;
        if Instant::now() < scheduled {
            if sleep_until(shared, scheduled) {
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
        header.clear();
        push_frame_header(&mut header, frame.jpeg.len());
        let send_started = Instant::now();
        if write_frame(stream, &header, &frame.jpeg).is_err() {
            break; // 客户端断开/写超时：结束本连接 worker，等下一个连接。
        }
        shared.stats.frames_sent.fetch_add(1, Ordering::Relaxed);
        last_seq = frame.seq;
        // 下一拍在「上次排定时刻」上累加，而不是本次实际发送时刻：Windows 条件变量
        // wait_timeout 的唤醒过冲（实测 ~6ms）与 socket 写入耗时若计入周期，都会把
        // 60fps 的推流压到 ~44fps（120 目标下则因 8.3ms 窗口更大而不明显）。落后超过
        // 一个周期（发布抖动/卡顿）时再对齐到当前时刻，避免连发追帧。
        next_send = scheduled + interval;
        if next_send <= send_started {
            next_send = send_started + interval;
        }
    }
}

/// 零拷贝写一帧 MJPEG：`header + jpeg + "\r\n"` 三段用 `write_vectored` 发出，不复制 JPEG。
///
/// 线上字节与 `frame_part(jpeg)` 完全一致（`--frame\r\n...\r\n\r\n<jpeg>\r\n`）。循环处理
/// partial write / `Interrupted`；Windows 上 `TcpStream::write_vectored` 走 `WSASend` 聚集写，
/// 即使系统只消费了第一段，下一轮也会从尚未写完的 IoSlice 继续。`write_all` 的 2s 写超时同样生效。
fn write_frame(stream: &TcpStream, header: &[u8], jpeg: &[u8]) -> io::Result<()> {
    const CRLF: &[u8] = b"\r\n";
    let mut writer = stream;
    let mut header_offset = 0usize;
    let mut jpeg_offset = 0usize;
    let mut crlf_offset = 0usize;
    loop {
        let slices = [
            IoSlice::new(&header[header_offset..]),
            IoSlice::new(&jpeg[jpeg_offset..]),
            IoSlice::new(&CRLF[crlf_offset..]),
        ];
        let Some(start) = slices.iter().position(|slice| !slice.is_empty()) else {
            return Ok(());
        };
        match writer.write_vectored(&slices[start..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    ErrorKind::WriteZero,
                    "failed to write whole frame",
                ));
            }
            Ok(written) => {
                // write_vectored 可能跨段只写了一部分：按 header → jpeg → CRLF 顺序扣减。
                let mut remaining = written;
                for (offset, len) in [
                    (&mut header_offset, header.len()),
                    (&mut jpeg_offset, jpeg.len()),
                    (&mut crlf_offset, CRLF.len()),
                ] {
                    if remaining == 0 {
                        break;
                    }
                    let available = len.saturating_sub(*offset);
                    let take = remaining.min(available);
                    *offset += take;
                    remaining -= take;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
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
pub(super) fn spawn_http_server(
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
