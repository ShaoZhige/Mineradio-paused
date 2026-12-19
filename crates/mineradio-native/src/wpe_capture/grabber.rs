//! GDI / PrintWindow 抓帧：窗口客户区 → 内存 DC 位图 → GetDIBits → BGRA→RGB。

use core::ffi::c_void;
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindow};

use super::frame::{elapsed_us, sleep_until, Shared};

// ---------------------------------------------------------------------------
// 帧尺寸防御上限与客户区校验
// ---------------------------------------------------------------------------

/// 客户区任一边小于 8px 视为「还没有可抓的画面」，跳过该帧（参考脚本同样在 w<8||h<8 时停手）。
pub(super) const MIN_FRAME_SIDE: i32 = 8;
/// 单边上限（8K 宽 7680 远小于此值；纯防御，避免异常窗口尺寸撑爆内存）。
const MAX_FRAME_SIDE: i32 = 16_384;
/// 单帧像素数上限（8K=7680x4320≈33.2M；40M 足够覆盖 8K 并挡住离谱尺寸）。
const MAX_FRAME_PIXELS: u64 = 40_000_000;

/// 校验客户区尺寸，返回 `(宽, 高)`；过小/过大/为零都返回中文原因（调用方只跳过该帧，不 panic）。
pub(super) fn validate_frame_size(width: i32, height: i32) -> Result<(u32, u32), String> {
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

// ---------------------------------------------------------------------------
// BGRA → RGB 像素转换
// ---------------------------------------------------------------------------

/// 能凑齐的整像素数：`min(width*height, bgra.len()/4)`，输入不足时只转换前面的整像素，不 panic。
fn bgra_pixel_count(bgra_len: usize, width: u32, height: u32) -> usize {
    let want = (width as usize).saturating_mul(height as usize);
    want.min(bgra_len / 4)
}

/// BGRA → RGB 的带缓冲版本（抓帧线程复用 `rgb`，避免每帧分配 6MB）。
///
/// 输入布局为 32bpp 顶朝下的 `B,G,R,A` 四字节像素（GDI `GetDIBits` 的 BI_RGB 32bpp 输出），
/// 输出为紧凑的 `R,G,B` 三字节像素；alpha 直接丢弃（GDI 抓到的 alpha 通常是 0，不能当预乘用）。
pub(super) fn bgra_to_rgb_into(bgra: &[u8], width: u32, height: u32, rgb: &mut Vec<u8>) {
    let pixels = bgra_pixel_count(bgra.len(), width, height);
    let want = pixels * 3;
    // 只调整长度、不 memset 整段：随后循环会逐像素覆写全部 `pixels * 3` 字节。
    // 旧写法每帧 `clear(); resize(.., 0)` 会把 1280x800 的 3MB RGB 缓冲先清零一遍。
    if rgb.len() < want {
        rgb.resize(want, 0);
    } else {
        rgb.truncate(want);
    }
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
            bmi: make_bitmap_info(width, height),
        })
    }

    /// 抓一帧：`PrintWindow`（失败时 `BitBlt` 从窗口 DC 兜底一次）→ `GetDIBits` → BGRA→RGB 写进 `rgb`。
    ///
    /// 成功后 `rgb` 为最新 RGB（length = width*height*3）；失败返回原因，调用方跳过该帧。
    unsafe fn grab_rgb_into(&mut self, rgb: &mut Vec<u8>) -> Result<(), String> {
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

        bgra_to_rgb_into(&self.bgra, self.width as u32, self.height as u32, rgb);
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

/// 抓帧循环的一轮：窗口状态检查 → （必要时重建）抓帧器 → PrintWindow/GetDIBits → BGRA→RGB → 发布原始帧。
///
/// `Ok(())` 表示已把一帧原始 RGB 放进共享 raw 槽位（JPEG 编码由独立编码线程异步完成）；
/// `Err(reason)` 表示本轮跳过（保留最近一帧，缓冲留在 `rgb` 里下轮复用）。
fn grab_and_publish_raw(
    hwnd: HWND,
    hwnd_raw: isize,
    grabber: &mut Option<GdiGrabber>,
    print_flags: u32,
    shared: &Shared,
    rgb: &mut Vec<u8>,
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
        if let Err(reason) = g.grab_rgb_into(rgb) {
            let broken = g.broken;
            if broken {
                *grabber = None;
            }
            return Err(reason);
        }
        let grab_us = elapsed_us(started);
        // 把 RGB 缓冲所有权交给编码线程（编码完归还缓冲池，避免每帧 3MB 级分配/释放）。
        let owned = std::mem::take(rgb);
        shared.publish_raw(frame_w, frame_h, owned, grab_us, started);
        Ok(())
    }
}

/// 抓帧工作线程主体：初始化（ready 握手）→ 按目标帧率错峰节流抓帧 → 把原始帧交给编码线程。
///
/// 单线程 PrintWindow 1080p 约 26ms/帧；并行 `worker_count` 个线程可把聚合抓帧率抬到 ~45fps+。
/// 聚合目标帧率为 `fps`：单线程节拍 = `worker_count / fps`，相位按 `index / fps` 错开，
/// 因此 `worker_count` 个线程合计不超过 `fps`。任何单帧失败只记 skip，不退出、不 panic。
pub(super) fn capture_loop(
    hwnd_raw: isize,
    fps: u32,
    print_flags: u32,
    worker_index: u32,
    worker_count: u32,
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

    let count = worker_count.max(1);
    let index = worker_index.min(count - 1);
    let fps = fps.max(1);
    let interval = Duration::from_secs_f64(f64::from(count) / f64::from(fps));
    let phase = Duration::from_secs_f64(f64::from(index) / f64::from(fps));
    let mut next_due = Instant::now() + phase;
    let mut rgb = shared.take_rgb_buffer();
    loop {
        if shared.is_stopped() {
            break;
        }
        if let Err(reason) =
            grab_and_publish_raw(hwnd, hwnd_raw, &mut grabber, print_flags, &shared, &mut rgb)
        {
            shared.record_skip(&reason);
        }
        if rgb.is_empty() {
            rgb = shared.take_rgb_buffer();
        }
        // 固定节奏：next_due 累加 interval；单帧耗时超过 interval 时不留补偿性连发（立即下一轮）。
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
