//! wpe_capture 单测：全部不依赖真实窗口（HTTP 用真实 loopback socket + 手工注入帧）。

use core::ffi::c_void;
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetClientRect, GetWindowTextW, IsWindowVisible,
};

use super::frame::Shared;
use super::grabber::{bgra_to_rgb_into, validate_frame_size, MIN_FRAME_SIDE};
use super::http::{
    generate_token, method_not_allowed_response, spawn_http_server, text_response, TOKEN_LEN,
};
use super::*;
use super::{
    normalize_fps, normalize_print_flags, normalize_quality, resolve_grab_workers, MAX_GRAB_WORKERS,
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
fn normalize_fps_clamps_to_15_240() {
    assert_eq!(normalize_fps(0), 15);
    assert_eq!(normalize_fps(14), 15);
    assert_eq!(normalize_fps(15), 15);
    assert_eq!(normalize_fps(40), 40);
    assert_eq!(normalize_fps(60), 60);
    assert_eq!(normalize_fps(61), 61);
    assert_eq!(normalize_fps(120), 120);
    assert_eq!(normalize_fps(240), 240);
    assert_eq!(normalize_fps(241), 240);
    assert_eq!(normalize_fps(1000), 240);
    assert_eq!(DEFAULT_FPS, 60);
}

#[test]
fn grab_workers_auto_by_fps_and_override_clamped() {
    // 0 = 自动：低帧率单线程足够，高帧率按抓帧成本开 2~3 个并行抓帧线程。
    assert_eq!(resolve_grab_workers(0, 15), 1);
    assert_eq!(resolve_grab_workers(0, 30), 1);
    assert_eq!(resolve_grab_workers(0, 31), 3);
    assert_eq!(resolve_grab_workers(0, 60), 3);
    assert_eq!(resolve_grab_workers(0, 61), 4);
    assert_eq!(resolve_grab_workers(0, 240), 4);
    // 显式指定：夹到 1..=MAX_GRAB_WORKERS。
    assert_eq!(resolve_grab_workers(1, 240), 1);
    assert_eq!(resolve_grab_workers(2, 60), 2);
    assert_eq!(resolve_grab_workers(4, 60), 4);
    assert_eq!(resolve_grab_workers(9, 60), MAX_GRAB_WORKERS);
    assert_eq!(MAX_GRAB_WORKERS, 4);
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
            fps: 60,
            quality: 70,
            print_flags: 3,
            grab_workers: 0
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
        0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x08, 0x08, 0x00, 0x02, 0x00, 0x03, 0x01, 0x11, 0x00, 0xFF,
        0xD9,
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
    assert!(
        part.starts_with(b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 123456\r\n\r\n")
    );
    assert_eq!(
        part.len(),
        123_456 + "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 123456\r\n\r\n".len() + 2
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
    // 生产入口的 15..=240 夹取由 normalize_fps_clamps_to_15_240 覆盖。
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
    println!(
        "也可直接重跑 real_machine_capture_and_mjpeg：不设环境变量时会按标题/类名自动猜 WPE 窗口。"
    );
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
