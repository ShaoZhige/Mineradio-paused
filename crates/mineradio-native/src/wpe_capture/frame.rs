//! 帧快照、共享帧槽、运行统计与 MJPEG 帧片段拼接。

use std::fmt;
use std::net::{Shutdown, TcpStream};
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::http::STREAM_BOUNDARY;

/// 一帧 JPEG 字节的所有权包装：`Arc<Vec<u8>>`，由 `Vec<u8>` 零拷贝构造。
///
/// 旧实现用 `Arc<[u8]>`，`Arc::from(Vec<u8>)` 会把整段 JPEG 再复制一遍才交给共享帧槽；
/// 改成 `Arc<Vec<u8>>` 只移动 24 字节的 Vec 头。实现 `Deref<Target = [u8]>` 与 `AsRef<[u8]>`，
/// 现有 `frame.jpeg.len() / jpeg_dimensions(&frame.jpeg) / std::fs::write(..., &frame.jpeg)`
/// 等按字节切片使用的代码无需改动。
#[derive(Clone)]
pub struct JpegBytes(Arc<Vec<u8>>);

impl JpegBytes {
    /// 零拷贝接管一段 JPEG 缓冲（等价于旧 `Arc::from(jpeg)`，但不复制字节）。
    pub(super) fn from_vec(jpeg: Vec<u8>) -> Self {
        Self(Arc::new(jpeg))
    }

    /// JPEG 字节切片。
    pub fn as_slice(&self) -> &[u8] {
        self.0.as_slice()
    }
}

impl Deref for JpegBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

impl AsRef<[u8]> for JpegBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// 一帧不可变快照：JPEG 字节用 [`JpegBytes`] 共享，`clone()` 很便宜（只加引用计数）。
#[derive(Clone)]
pub struct Frame {
    /// 递增序号，从 1 开始；`latest` 被覆盖时序号仍然单调增加，调用方可用它判断「有没有新帧」。
    pub seq: u64,
    /// 抓帧时源窗口客户区宽度（像素）。
    pub width: u32,
    /// 抓帧时源窗口客户区高度（像素）。
    pub height: u32,
    /// 完整 JPEG（SOI `FF D8` 开头、EOI `FF D9` 结尾）。
    pub jpeg: JpegBytes,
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

/// 把一帧的 multipart 头写入 `out`（`--frame\r\nContent-Type: image/jpeg\r\nContent-Length: N\r\n\r\n`）。
///
/// [`frame_part`] 与 MJPEG 零拷贝发送路径共用这一份拼接逻辑，保证线上字节完全一致。
pub(super) fn push_frame_header(out: &mut Vec<u8>, jpeg_len: usize) {
    out.extend_from_slice(b"--");
    out.extend_from_slice(STREAM_BOUNDARY.as_bytes());
    out.extend_from_slice(b"\r\nContent-Type: image/jpeg\r\nContent-Length: ");
    out.extend_from_slice(jpeg_len.to_string().as_bytes());
    out.extend_from_slice(b"\r\n\r\n");
}

/// 拼一帧的 multipart 片段（与 Electron worker 的 `--frame\r\ncontent-type: image/jpeg\r\ncontent-length: N\r\n\r\n<bytes>\r\n` 一致）。
pub fn frame_part(jpeg: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(jpeg.len() + 96);
    push_frame_header(&mut out, jpeg.len());
    out.extend_from_slice(jpeg);
    out.extend_from_slice(b"\r\n");
    out
}

/// 抓帧线程与编码线程之间传递的原始 RGB 帧（只保留最新一帧，不排队）。
///
/// 抓帧线程把 RGB 缓冲的**所有权**放进这个槽位（`publish_raw`）；编码线程用 [`Shared::take_raw_after`]
/// 取走并编码，编码完把缓冲还给 [`Shared::recycle_rgb`] 复用，避免每帧分配/释放 3MB 级缓冲。
pub(super) struct RawFrame {
    pub(super) seq: u64,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) rgb: Vec<u8>,
    pub(super) grab_us: u32,
    pub(super) captured_at: Instant,
}

// ---------------------------------------------------------------------------
// 共享状态（抓帧线程 + 编码线程 + HTTP 线程 + 调用方之间）
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub(super) struct StatsAtomics {
    pub(super) frames_published: AtomicU64,
    pub(super) frames_skipped: AtomicU64,
    pub(super) client_connections: AtomicU64,
    pub(super) frames_sent: AtomicU64,
    pub(super) last_width: AtomicU64,
    pub(super) last_height: AtomicU64,
    pub(super) last_jpeg_bytes: AtomicU64,
    pub(super) last_grab_us: AtomicU64,
    pub(super) last_encode_us: AtomicU64,
}

pub(super) struct Shared {
    stop: AtomicBool,
    /// 最新一帧（只保留一帧；新帧直接覆盖旧帧，不排队）。
    latest: Mutex<Option<Frame>>,
    /// 新帧发布 / 请求停止时 notify_all；HTTP 等新帧、抓帧线程节流、stop 唤醒共用。
    cv: Condvar,
    /// 下一帧序号（从 1 开始，只增不减）。
    next_seq: AtomicU64,
    /// 最新一帧原始 RGB（抓帧线程 → 编码线程；编码线程取走后槽位为空）。
    raw: Mutex<Option<RawFrame>>,
    /// 新原始帧到达 / 请求停止时 notify_all；编码线程等原始帧用。
    raw_cv: Condvar,
    /// 原始帧序号（从 1 开始，只增不减）。
    raw_next_seq: AtomicU64,
    /// 编码线程用完归还的 RGB 缓冲池（抓帧线程复用，减少每帧 3MB 分配）。
    rgb_pool: Mutex<Vec<Vec<u8>>>,
    pub(super) stats: StatsAtomics,
    /// 最近一次抓帧失败的原因（成功发布新帧时清空），诊断用。
    last_error: Mutex<Option<String>>,
    /// 在连的客户端 socket（stop 时逐个 shutdown，保证读写立刻返回、线程能快速 join）。
    connections: Mutex<Vec<(u64, Arc<TcpStream>)>>,
    next_connection_id: AtomicU64,
}

impl Shared {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            stop: AtomicBool::new(false),
            latest: Mutex::new(None),
            cv: Condvar::new(),
            next_seq: AtomicU64::new(0),
            raw: Mutex::new(None),
            raw_cv: Condvar::new(),
            raw_next_seq: AtomicU64::new(0),
            rgb_pool: Mutex::new(Vec::new()),
            stats: StatsAtomics::default(),
            last_error: Mutex::new(None),
            connections: Mutex::new(Vec::new()),
            next_connection_id: AtomicU64::new(0),
        })
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// 请求停止：置标志 → 唤醒所有等待者 → shutdown 所有在连 socket。
    ///
    /// 幂等；可被 `stop()` / Drop / 单测直接调用。shutdown 之后：
    /// 阻塞在 `read`（等请求头）或 `write`（推帧）里的 worker 都会立刻返回并退出；
    /// accept 循环在下一次 5ms 轮询看到标志后退出并 join 所有 worker。
    pub(super) fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.cv.notify_all();
        self.raw_cv.notify_all();
        let conns = self
            .connections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (_, stream) in conns.iter() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    /// 发布一帧：序号 +1 → 覆盖 latest → 更新统计 → 清空 last_error → 唤醒 HTTP 等帧者。
    pub(super) fn publish(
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
            jpeg: JpegBytes::from_vec(jpeg),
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

    /// 发布一帧抓好的原始 RGB：序号 +1 → 覆盖 raw 槽位（旧帧缓冲回收进池）→ 唤醒编码线程。
    ///
    /// 只保留最新一帧：编码落后时旧帧直接被覆盖丢弃（`frames_skipped` 不记，属于正常追帧）。
    pub(super) fn publish_raw(
        &self,
        width: u32,
        height: u32,
        rgb: Vec<u8>,
        grab_us: u32,
        captured_at: Instant,
    ) -> u64 {
        let seq = self.raw_next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let previous = {
            let mut guard = self
                .raw
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.replace(RawFrame {
                seq,
                width,
                height,
                rgb,
                grab_us,
                captured_at,
            })
        };
        if let Some(previous) = previous {
            self.recycle_rgb(previous.rgb);
        }
        self.raw_cv.notify_one();
        seq
    }

    /// 等一帧序号大于 `after_seq` 的原始帧并**取走**（槽位清空）；超时或已停止返回 `None`。
    pub(super) fn take_raw_after(&self, after_seq: u64, timeout: Duration) -> Option<RawFrame> {
        let deadline = Instant::now() + timeout;
        let mut guard = self
            .raw
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if guard.as_ref().is_some_and(|raw| raw.seq > after_seq) {
                return guard.take();
            }
            if self.is_stopped() {
                return None;
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, _) = self
                .raw_cv
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next;
        }
    }

    /// 取一个可复用的 RGB 缓冲（池空时返回空 `Vec`，后续 `resize` 会分配）。
    pub(super) fn take_rgb_buffer(&self) -> Vec<u8> {
        self.rgb_pool
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop()
            .unwrap_or_default()
    }

    /// 归还一个 RGB 缓冲供后续抓帧复用（池上限 8 个，多出的直接丢弃）。
    pub(super) fn recycle_rgb(&self, buffer: Vec<u8>) {
        let mut pool = self
            .rgb_pool
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if pool.len() < 8 {
            pool.push(buffer);
        }
    }

    /// 记录一次跳过的抓帧轮次（不覆盖已有 latest，也不影响 HTTP 客户端）。
    pub(super) fn record_skip(&self, reason: &str) {
        self.stats.frames_skipped.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut slot) = self.last_error.lock() {
            *slot = Some(reason.to_string());
        }
    }

    pub(super) fn latest_frame(&self) -> Option<Frame> {
        lock_latest(self).clone()
    }

    /// 等一帧比 `after_seq` 新的帧：有新帧立刻返回；`timeout` 到期或会话停止返回 `None`。
    pub(super) fn wait_for_frame_after(&self, after_seq: u64, timeout: Duration) -> Option<Frame> {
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

    pub(super) fn track_connection(&self, stream: Arc<TcpStream>) -> u64 {
        let id = self.next_connection_id.fetch_add(1, Ordering::Relaxed) + 1;
        let mut conns = self
            .connections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        conns.push((id, stream));
        id
    }

    pub(super) fn untrack_connection(&self, id: u64) {
        let mut conns = self
            .connections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        conns.retain(|(cid, _)| *cid != id);
    }

    pub(super) fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|slot| slot.clone())
    }

    pub(super) fn stats_snapshot(&self) -> CaptureStats {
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

pub(super) fn elapsed_us(started: Instant) -> u32 {
    trunc_u32(started.elapsed().as_micros() as u64)
}

/// 睡到 `deadline`，期间被「新帧发布 / 请求停止」唤醒也不会早退；返回 `true` 表示已收到停止请求。
///
/// 复用共享的 `latest` 锁 + `cv`：`wait_timeout` 会释放锁，不会挡住 `publish()` 或等帧的 HTTP 线程。
pub(super) fn sleep_until(shared: &Shared, deadline: Instant) -> bool {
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
