//! Wallpaper Engine「燃烧殆尽」过渡：方案 A —— 独立覆盖层窗口 `wpe-burn`。
//!
//! 流程（由前端 `window.MineradioWpeBurn` 驱动）：
//! 1. `wpe_burn_prepare`：截取主窗当前屏幕区域（含 WPE 层；两种渲染模式都是同一块屏幕像素，
//!    不依赖 DWM thumbnail 或捕获 surface 的内部实现），把快照写入内存 payload，创建/复用
//!    覆盖窗口并把它精确盖在主窗 rect 上，然后才返回。页面就绪后自己拉取快照并画出来。
//! 2. `wpe_burn_reveal`：此时主窗下面已经切到新场景（或正在加载），通知覆盖页开始
//!    「不规则孔洞扩散 + 余烬」动画，露出下面的新画面。
//! 3. 页面动画播完调用 `wpe_burn_overlay_finished` → 关闭窗口并清空状态；另有看门狗线程
//!    兜底（加载超时 / 长时间停留 / 揭晓超时 / 主窗关闭、隐藏、最小化）。
//!
//! 所有状态都放在进程内的 `STATE` 里，覆盖页通过命令拉取快照，避免把 4MB 级 dataURL 塞进
//! 窗口 URL 或 initialization script（都在主线程/URL 长度限制附近）。

use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::ipc::Response;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateRoundRectRgn, DeleteDC, DeleteObject,
    GetDC, GetDIBits, GetMonitorInfoW, MonitorFromWindow, ReleaseDC, SelectObject, SetWindowRgn,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetSystemMetrics, GetWindow, GetWindowRect, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, SetWindowPos, GW_HWNDPREV, HWND_TOPMOST,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_NOZORDER,
};

use mineradio_log::Fields;

pub const OVERLAY_LABEL: &str = "wpe-burn";
const OVERLAY_PAGE: &str = "/wpe-burn.html";

const DEFAULT_DURATION_MS: u64 = 2200;
const MIN_DURATION_MS: u64 = 400;
const MAX_DURATION_MS: u64 = 8000;

/// 覆盖窗口创建到页面画出快照的最长等待；超时强制关闭，页面还没 ready 就等下一轮。
const LOADING_TIMEOUT: Duration = Duration::from_millis(5000);
/// 已遮住旧画面但调用方一直没来 reveal / cancel 的兜底（不打断正常的「等新场景 ready」）。
const COVERED_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// reveal 之后，页面动画时长之外额外给的宽限；超过则强制关窗。
const REVEAL_GRACE: Duration = Duration::from_millis(2000);
/// 看门狗轮询间隔：同时负责跟随主窗 rect 变化。
const FOLLOW_INTERVAL: Duration = Duration::from_millis(24);

const SNAPSHOT_MAGIC: &[u8; 4] = b"MBRN";
const SNAPSHOT_VERSION: u32 = 1;
/// magic(4) + version(4) + width(4) + height(4) + durationMs(4) + generation(4)
const SNAPSHOT_HEADER_BYTES: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Idle,
    /// 窗口已建好/正在重载，等页面拉快照并报告 ready。
    Loading,
    /// 页面已经画出旧画面，遮住主窗，等调用方 reveal。
    Covered,
    /// 已通知页面播放揭晓动画，等页面 finished。
    Revealing,
}

impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Loading => "loading",
            Phase::Covered => "covered",
            Phase::Revealing => "revealing",
        }
    }
}

struct BurnState {
    generation: u64,
    phase: Phase,
    payload: Vec<u8>,
    width: u32,
    height: u32,
    duration_ms: u64,
    began_at: Option<Instant>,
    reveal_started_at: Option<Instant>,
    reveal_pending: bool,
    overlay_hwnd: isize,
    rect: RECT,
    region_key: Option<(u32, i32, i32)>,
}

impl BurnState {
    const fn new() -> Self {
        Self {
            generation: 0,
            phase: Phase::Idle,
            payload: Vec::new(),
            width: 0,
            height: 0,
            duration_ms: DEFAULT_DURATION_MS,
            began_at: None,
            reveal_started_at: None,
            reveal_pending: false,
            overlay_hwnd: 0,
            rect: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            region_key: None,
        }
    }
}

static STATE: OnceLock<Mutex<BurnState>> = OnceLock::new();

fn lock_state() -> MutexGuard<'static, BurnState> {
    STATE
        .get_or_init(|| Mutex::new(BurnState::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn log_event(event: &str, fields: Fields) {
    crate::log_app(event, fields);
}

fn reset_locked(state: &mut BurnState) {
    state.generation = state.generation.wrapping_add(1);
    state.phase = Phase::Idle;
    state.payload = Vec::new();
    state.width = 0;
    state.height = 0;
    state.duration_ms = DEFAULT_DURATION_MS;
    state.began_at = None;
    state.reveal_started_at = None;
    state.reveal_pending = false;
    state.overlay_hwnd = 0;
    state.rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    state.region_key = None;
}

fn normalize_duration(value: Option<u64>) -> u64 {
    value
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_DURATION_MS)
        .clamp(MIN_DURATION_MS, MAX_DURATION_MS)
}

fn raw_hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

fn build_payload(
    generation: u64,
    width: u32,
    height: u32,
    duration_ms: u64,
    pixels_rgba: &[u8],
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(SNAPSHOT_HEADER_BYTES + pixels_rgba.len());
    payload.extend_from_slice(SNAPSHOT_MAGIC);
    payload.extend_from_slice(&SNAPSHOT_VERSION.to_le_bytes());
    payload.extend_from_slice(&width.to_le_bytes());
    payload.extend_from_slice(&height.to_le_bytes());
    payload.extend_from_slice(&(duration_ms.min(u64::from(u32::MAX)) as u32).to_le_bytes());
    payload.extend_from_slice(&(generation as u32).to_le_bytes());
    payload.extend_from_slice(pixels_rgba);
    payload
}

// ---------------------------------------------------------------------------
// 屏幕区域捕获
// ---------------------------------------------------------------------------

/// 优先走 DWM 合成后的屏幕像素：主窗、WPE 的 DWM thumbnail 覆盖层、透明页面上的 UI 都
/// 已经合成在同一块屏幕区域里，一次 BitBlt 就能拿到完整旧画面（两种渲染模式通用）。
/// 若采用 PrintWindow 主窗，会把原本透明的区域画成黑/白，WPE 的 DWM thumbnail 也截不到；
/// 直接截 WPE surface 又拿不到主窗 UI。所以这里用屏幕区域捕获，并用前置检查避免截到
/// 被其他窗口遮挡的画面或后台过期的画面；不满足条件时直接让调用方退回普通切换。
fn capture_screen_rgba(rect: &RECT) -> Result<Vec<u8>, String> {
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return Err("WPE_BURN_CAPTURE_EMPTY_RECT".to_string());
    }
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("WPE_BURN_CAPTURE_SCREEN_DC".to_string());
        }
        let memory_dc = CreateCompatibleDC(Some(screen_dc));
        if memory_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err("WPE_BURN_CAPTURE_MEM_DC".to_string());
        }
        let bitmap = CreateCompatibleBitmap(screen_dc, width, height);
        if bitmap.is_invalid() {
            let _ = DeleteDC(memory_dc);
            ReleaseDC(None, screen_dc);
            return Err("WPE_BURN_CAPTURE_BITMAP".to_string());
        }
        let previous = SelectObject(memory_dc, HGDIOBJ(bitmap.0));
        let blt_ok = BitBlt(
            memory_dc,
            0,
            0,
            width,
            height,
            Some(screen_dc),
            rect.left,
            rect.top,
            SRCCOPY | CAPTUREBLT,
        )
        .is_ok();
        // MSDN：调用 GetDIBits 前 bitmap 不能还选在 DC 里。
        let _ = SelectObject(memory_dc, previous);

        let mut result: Result<Vec<u8>, String> = Err("WPE_BURN_CAPTURE_BITBLT_FAILED".to_string());
        if blt_ok {
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = vec![0u8; width as usize * height as usize * 4];
            let lines = GetDIBits(
                memory_dc,
                bitmap,
                0,
                height as u32,
                Some(pixels.as_mut_ptr().cast::<c_void>()),
                &mut info,
                DIB_RGB_COLORS,
            );
            if lines == height {
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                    pixel[3] = 255;
                }
                result = Ok(pixels);
            } else {
                result = Err(format!("WPE_BURN_CAPTURE_GETDIBITS_FAILED: lines={lines}"));
            }
        }
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(memory_dc);
        ReleaseDC(None, screen_dc);
        result
    }
}

const SYSTEM_CLASSES: [&str; 15] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "ForegroundStaging",
    "MultitaskingViewFrame",
    "TaskListThumbnailWnd",
    "Shell_InputSwitchTopLevelWindow",
    "IME",
    "MSCTFIME UI",
    "SysShadow",
    "tooltips_class32",
    "XamlExplorerHostIslandWindow",
    "Windows.UI.Core.CoreWindow",
    "EdgeUiInputTopWndClass",
];

fn window_class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 128];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    ok.is_ok() && cloaked != 0
}

/// 屏幕捕获的前置检查：主窗可见、未最小化、在前台、rect 在虚拟屏幕内、且上方没有别的
/// 可见窗口遮挡。只把「自己的覆盖窗口 / 桌面歌词 / 音乐组件」和系统外壳窗口视为可忽略。
fn capture_precheck(app: &AppHandle, main_hwnd: HWND, rect: &RECT) -> Result<(), String> {
    unsafe {
        if !IsWindowVisible(main_hwnd).as_bool() {
            return Err("main-hidden".to_string());
        }
        if IsIconic(main_hwnd).as_bool() {
            return Err("main-minimized".to_string());
        }
        let foreground = GetForegroundWindow();
        if foreground != main_hwnd {
            return Err("main-not-foreground".to_string());
        }
        let virtual_left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let virtual_top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let virtual_right = virtual_left.saturating_add(GetSystemMetrics(SM_CXVIRTUALSCREEN));
        let virtual_bottom = virtual_top.saturating_add(GetSystemMetrics(SM_CYVIRTUALSCREEN));
        if rect.left < virtual_left
            || rect.top < virtual_top
            || rect.right > virtual_right
            || rect.bottom > virtual_bottom
        {
            return Err("main-offscreen".to_string());
        }

        let mut ignored: Vec<isize> = Vec::new();
        for label in [OVERLAY_LABEL, "desktop-lyrics", "music-widget"] {
            if let Some(window) = app.get_webview_window(label) {
                if let Ok(handle) = window.hwnd() {
                    ignored.push(handle.0 as isize);
                }
            }
        }
        let mut current = main_hwnd;
        loop {
            match GetWindow(current, GW_HWNDPREV) {
                Ok(above) if !above.0.is_null() => current = above,
                _ => break,
            }
            let raw = current.0 as isize;
            if raw == main_hwnd.0 as isize || ignored.contains(&raw) {
                continue;
            }
            if !IsWindowVisible(current).as_bool() || is_cloaked(current) {
                continue;
            }
            let class = window_class_name(current);
            if SYSTEM_CLASSES.contains(&class.as_str()) {
                continue;
            }
            let mut other = RECT::default();
            if GetWindowRect(current, &mut other).is_err() {
                continue;
            }
            let intersects = other.left < rect.right
                && other.right > rect.left
                && other.top < rect.bottom
                && other.bottom > rect.top;
            if intersects {
                return Err("main-occluded".to_string());
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 覆盖窗口几何 / 圆角区域
// ---------------------------------------------------------------------------

/// 与 `p3::wpe::embed::host_corner_radius` 同一口径：主窗未最大化、非全屏铺满显示器时
/// 才带圆角，避免覆盖层把新画面的圆角补成直角（或反之）。
fn overlay_corner_radius(main_hwnd: HWND, rect: &RECT) -> u32 {
    let dip = crate::p3::window::current_corner_radius();
    if dip == 0 {
        return 0;
    }
    unsafe {
        if IsZoomed(main_hwnd).as_bool() {
            return 0;
        }
        let monitor = MonitorFromWindow(main_hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.is_invalid() {
            return 0;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return 0;
        }
        let monitor_rect = info.rcMonitor;
        if rect.left <= monitor_rect.left
            && rect.top <= monitor_rect.top
            && rect.right >= monitor_rect.right
            && rect.bottom >= monitor_rect.bottom
        {
            return 0;
        }
        let dpi = GetDpiForWindow(main_hwnd);
        let scale = if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 };
        (f64::from(dip) * scale).round().clamp(0.0, 512.0) as u32
    }
}

fn apply_round_region(hwnd: HWND, width: i32, height: i32, radius: u32) {
    unsafe {
        if radius == 0 {
            let _ = SetWindowRgn(hwnd, None, true);
            return;
        }
        let max_diameter = width.max(1).min(height.max(1));
        let diameter = (radius.min(512) as i32)
            .saturating_mul(2)
            .min(max_diameter)
            .max(0);
        let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter);
        if region.0.is_null() {
            return;
        }
        if SetWindowRgn(hwnd, Some(region), true) == 0 {
            // 设置失败时 region 归我们所有，必须删除。
            let _ = DeleteObject(HGDIOBJ(region.0));
        }
    }
}

/// 把覆盖窗口放到主窗 rect 上；`topmost` 时提升到置顶带最上层，跟随过程中只移动不改 z-order。
/// 只有 (radius, width, height) 变化才重设窗口区域，避免每帧 SetWindowRgn 造成闪烁。
fn apply_geometry(
    hwnd: HWND,
    main_hwnd: HWND,
    rect: &RECT,
    topmost: bool,
    previous_key: Option<(u32, i32, i32)>,
) -> Option<(u32, i32, i32)> {
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if hwnd.0.is_null() || width <= 0 || height <= 0 {
        return None;
    }
    unsafe {
        if topmost {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        } else {
            let _ = SetWindowPos(
                hwnd,
                None,
                rect.left,
                rect.top,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOZORDER,
            );
        }
    }
    let radius = overlay_corner_radius(main_hwnd, rect);
    let key = (radius, width, height);
    if previous_key != Some(key) {
        apply_round_region(hwnd, width, height, radius);
    }
    Some(key)
}

// ---------------------------------------------------------------------------
// 生命周期
// ---------------------------------------------------------------------------

fn close_transition(app: &AppHandle, generation: u64, reason: &str) {
    let (was_phase, elapsed_ms) = {
        let mut state = lock_state();
        if state.generation != generation || state.phase == Phase::Idle {
            return;
        }
        let was_phase = state.phase;
        let elapsed_ms = state
            .began_at
            .map(|at| at.elapsed().as_millis() as i64)
            .unwrap_or(0);
        reset_locked(&mut state);
        (was_phase, elapsed_ms)
    };
    if let Some(window) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = window.destroy();
    }
    log_event(
        "wpe-burn-close",
        Fields::new()
            .str("reason", reason)
            .str("phase", was_phase.as_str())
            .num("elapsedMs", elapsed_ms),
    );
}

fn cancel_transition(app: &AppHandle, reason: &str) {
    let was = {
        let mut state = lock_state();
        if state.phase == Phase::Idle {
            None
        } else {
            let was = state.phase;
            reset_locked(&mut state);
            Some(was)
        }
    };
    if let Some(window) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = window.destroy();
    }
    if let Some(was) = was {
        log_event(
            "wpe-burn-close",
            Fields::new()
                .str("reason", reason)
                .str("phase", was.as_str()),
        );
    }
}

/// 主窗关闭时由 main.rs 的窗口事件调用：立刻撤销覆盖窗口并清空状态。
pub fn on_main_window_destroyed(app: &AppHandle) {
    cancel_transition(app, "main-destroyed");
}

/// 覆盖窗口被外部销毁（页面 finished 后的 destroy、或 WebView 崩溃等）时兜底复位。
fn on_overlay_window_destroyed() {
    let was = {
        let mut state = lock_state();
        if state.phase == Phase::Idle {
            None
        } else {
            let was = state.phase;
            reset_locked(&mut state);
            Some(was)
        }
    };
    if let Some(was) = was {
        log_event(
            "wpe-burn-close",
            Fields::new()
                .str("reason", "window-destroyed")
                .str("phase", was.as_str()),
        );
    }
}

fn spawn_watchdog(app: &AppHandle, generation: u64) {
    let app_handle = app.clone();
    let _ = std::thread::Builder::new()
        .name(format!("wpe-burn-{generation}"))
        .spawn(move || watch_loop(app_handle, generation));
}

/// 看门狗：跟随主窗 rect（移动/缩放/全屏/跨显示器），处理超时、主窗消失等情况。
fn watch_loop(app: AppHandle, generation: u64) {
    loop {
        std::thread::sleep(FOLLOW_INTERVAL);
        let (phase, overlay_raw, rect, began_at, reveal_started_at, duration_ms, region_key) = {
            let state = lock_state();
            if state.generation != generation || state.phase == Phase::Idle {
                return;
            }
            (
                state.phase,
                state.overlay_hwnd,
                state.rect,
                state.began_at,
                state.reveal_started_at,
                state.duration_ms,
                state.region_key,
            )
        };
        let now = Instant::now();
        match phase {
            Phase::Loading => {
                if began_at
                    .map(|at| now.saturating_duration_since(at) >= LOADING_TIMEOUT)
                    .unwrap_or(true)
                {
                    close_transition(&app, generation, "load-timeout");
                    return;
                }
            }
            Phase::Covered => {
                if began_at
                    .map(|at| now.saturating_duration_since(at) >= COVERED_IDLE_TIMEOUT)
                    .unwrap_or(true)
                {
                    close_transition(&app, generation, "idle-timeout");
                    return;
                }
            }
            Phase::Revealing => {
                let grace = Duration::from_millis(duration_ms) + REVEAL_GRACE;
                let started = reveal_started_at.or(began_at);
                if started
                    .map(|at| now.saturating_duration_since(at) >= grace)
                    .unwrap_or(true)
                {
                    close_transition(&app, generation, "reveal-timeout");
                    return;
                }
            }
            Phase::Idle => return,
        }

        let Some(main_raw) = crate::p3::window::main_hwnd() else {
            close_transition(&app, generation, "main-gone");
            return;
        };
        let main_hwnd = raw_hwnd(main_raw);
        let mut new_rect = RECT::default();
        unsafe {
            if !IsWindow(Some(main_hwnd)).as_bool() {
                close_transition(&app, generation, "main-gone");
                return;
            }
            if !IsWindowVisible(main_hwnd).as_bool() {
                close_transition(&app, generation, "main-hidden");
                return;
            }
            if IsIconic(main_hwnd).as_bool() {
                close_transition(&app, generation, "main-minimized");
                return;
            }
            if GetWindowRect(main_hwnd, &mut new_rect).is_err()
                || new_rect.right - new_rect.left <= 0
                || new_rect.bottom - new_rect.top <= 0
            {
                close_transition(&app, generation, "main-rect-unavailable");
                return;
            }
        }
        let moved = new_rect.left != rect.left
            || new_rect.top != rect.top
            || new_rect.right != rect.right
            || new_rect.bottom != rect.bottom;
        if moved || region_key.is_none() {
            let overlay_hwnd = raw_hwnd(overlay_raw);
            let key = apply_geometry(overlay_hwnd, main_hwnd, &new_rect, false, region_key);
            let mut state = lock_state();
            if state.generation == generation && state.phase != Phase::Idle {
                state.rect = new_rect;
                state.region_key = key;
            }
        }
    }
}

fn start_page_animation(app: &AppHandle) -> bool {
    match app.get_webview_window(OVERLAY_LABEL) {
        Some(window) => window
            .eval("window.__mineradioWpeBurnStart && window.__mineradioWpeBurnStart();")
            .is_ok(),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Tauri 命令
// ---------------------------------------------------------------------------

/// 创建覆盖窗口。必须在主线程调用：`WebviewWindowBuilder::build` 在 Windows 上要等主线程
/// 消息泵，同步命令本身就跑在主线程里，直接调会永久卡死（见 `login_window.rs` 同款注释）。
fn build_overlay_window_on_main(
    app: &AppHandle,
    overlay_url: tauri::Url,
    logical_x: f64,
    logical_y: f64,
    logical_width: f64,
    logical_height: f64,
) -> Result<WebviewWindow, String> {
    let overlay_port = overlay_url.port().unwrap_or(80);
    let mut builder =
        WebviewWindowBuilder::new(app, OVERLAY_LABEL, WebviewUrl::External(overlay_url))
            .title("Mineradio Burn Transition")
            .inner_size(logical_width, logical_height)
            .position(logical_x, logical_y)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .resizable(false)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .focused(false)
            .visible(false)
            // 导航白名单：覆盖层只能停在本地服务的 wpe-burn.html。
            .on_navigation(crate::nav_guard::allow_local_page(
                overlay_port,
                "/wpe-burn.html",
            ));
    // 复用主窗的 WebView2 环境：同一 user data folder 不能配两套 browser args。
    if let Some(environment) = app.try_state::<crate::WebviewEnv>() {
        if let Some(args) = environment.args.as_deref() {
            builder = builder.additional_browser_args(args);
        }
        if let Some(directory) = environment.data_dir.as_ref() {
            builder = builder.data_directory(directory.clone());
        }
    }
    builder
        .build()
        .map_err(|error| format!("WPE_BURN_OVERLAY_WINDOW_FAILED: {error}"))
}

#[tauri::command]
pub async fn wpe_burn_prepare(app: AppHandle, duration_ms: Option<u64>) -> Result<Value, String> {
    let duration = normalize_duration(duration_ms);
    let started = Instant::now();
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "WPE_BURN_MAIN_WINDOW_MISSING".to_string())?;
    let main_raw =
        crate::p3::window::main_hwnd().ok_or_else(|| "WPE_BURN_MAIN_HWND_MISSING".to_string())?;
    let main_hwnd = raw_hwnd(main_raw);
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(main_hwnd, &mut rect) }.is_err() {
        return Err("WPE_BURN_MAIN_RECT_UNAVAILABLE".to_string());
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width < 32 || height < 32 {
        return Err("WPE_BURN_MAIN_TOO_SMALL".to_string());
    }
    if let Err(reason) = capture_precheck(&app, main_hwnd, &rect) {
        log_event(
            "wpe-burn-skip",
            Fields::new()
                .str("reason", "precheck")
                .str("detail", &reason)
                .num("width", i64::from(width))
                .num("height", i64::from(height)),
        );
        return Err(format!("WPE_BURN_UNAVAILABLE: {reason}"));
    }
    let pixels = match capture_screen_rgba(&rect) {
        Ok(pixels) => pixels,
        Err(error) => {
            log_event(
                "wpe-burn-skip",
                Fields::new()
                    .str("reason", "capture-failed")
                    .str("detail", &error),
            );
            return Err(error);
        }
    };
    let capture_ms = started.elapsed().as_millis() as i64;

    // 复用上一轮还没销毁完的覆盖窗口：只重载页面，让它重新拉取新快照（避开 WebView2 重建开销）。
    if let Some(window) = app.get_webview_window(OVERLAY_LABEL) {
        let previous_hwnd = {
            let state = lock_state();
            state.overlay_hwnd
        };
        let fallback_hwnd = window.hwnd().map(|handle| handle.0 as isize).unwrap_or(0);
        let overlay_raw = if previous_hwnd != 0 {
            previous_hwnd
        } else {
            fallback_hwnd
        };
        let generation = {
            let mut state = lock_state();
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            state.phase = Phase::Loading;
            state.width = width as u32;
            state.height = height as u32;
            state.duration_ms = duration;
            state.began_at = Some(Instant::now());
            state.reveal_started_at = None;
            state.reveal_pending = false;
            state.overlay_hwnd = overlay_raw;
            state.rect = rect;
            state.region_key = None;
            state.payload =
                build_payload(generation, width as u32, height as u32, duration, &pixels);
            generation
        };
        let key = apply_geometry(raw_hwnd(overlay_raw), main_hwnd, &rect, true, None);
        {
            let mut state = lock_state();
            if state.generation == generation {
                state.region_key = key;
            }
        }
        if let Err(error) = window.eval("window.location.reload()") {
            close_transition(&app, generation, "reload-failed");
            return Err(format!("WPE_BURN_RELOAD_FAILED: {error}"));
        }
        spawn_watchdog(&app, generation);
        log_event(
            "wpe-burn-prepare",
            Fields::new()
                .bool("reused", true)
                .num("width", i64::from(width))
                .num("height", i64::from(height))
                .num("durationMs", duration as i64)
                .num("captureMs", capture_ms),
        );
        return Ok(json!({
            "ok": true,
            "reused": true,
            "width": width,
            "height": height,
            "durationMs": duration,
            "captureMs": capture_ms,
        }));
    }

    let main_url = main
        .url()
        .map_err(|error| format!("WPE_BURN_MAIN_URL_UNAVAILABLE: {error}"))?;
    let mut overlay_url = main_url;
    overlay_url.set_path(OVERLAY_PAGE);
    overlay_url.set_query(None);
    overlay_url.set_fragment(None);
    let scale = main.scale_factor().unwrap_or(1.0).max(0.1);
    let logical_width = (f64::from(width) / scale).max(1.0);
    let logical_height = (f64::from(height) / scale).max(1.0);
    let logical_x = f64::from(rect.left) / scale;
    let logical_y = f64::from(rect.top) / scale;

    // `HWND`（`*mut c_void`）不是 `Send`；async 命令的 future 必须 `Send`，所以跨越 await 时
    // 只带 `isize` 地址，await 回来再还原句柄。
    let main_hwnd_addr = main_hwnd.0 as isize;
    let (build_tx, build_rx) = tokio::sync::oneshot::channel();
    let app_for_build = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        let result = build_overlay_window_on_main(
            &app_for_build,
            overlay_url,
            logical_x,
            logical_y,
            logical_width,
            logical_height,
        );
        let _ = build_tx.send(result);
    }) {
        log_event(
            "wpe-burn-skip",
            Fields::new()
                .str("reason", "window-build-failed")
                .str("detail", format!("MAIN_THREAD_DISPATCH_FAILED: {error}")),
        );
        return Err(format!("WPE_BURN_OVERLAY_WINDOW_FAILED: {error}"));
    }
    let window = match build_rx.await {
        Ok(Ok(window)) => window,
        Ok(Err(error)) => {
            log_event(
                "wpe-burn-skip",
                Fields::new()
                    .str("reason", "window-build-failed")
                    .str("detail", &error),
            );
            return Err(error);
        }
        Err(_) => {
            let error = "WPE_BURN_OVERLAY_WINDOW_FAILED: MAIN_THREAD_TASK_DROPPED".to_string();
            log_event(
                "wpe-burn-skip",
                Fields::new()
                    .str("reason", "window-build-failed")
                    .str("detail", &error),
            );
            return Err(error);
        }
    };
    let main_hwnd = HWND(main_hwnd_addr as *mut c_void);
    let overlay_raw = window.hwnd().map(|handle| handle.0 as isize).unwrap_or(0);
    let _ = window.set_focusable(false);
    let _ = window.set_ignore_cursor_events(true);
    window.on_window_event(|event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            on_overlay_window_destroyed();
        }
    });
    let generation = {
        let mut state = lock_state();
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        state.phase = Phase::Loading;
        state.width = width as u32;
        state.height = height as u32;
        state.duration_ms = duration;
        state.began_at = Some(Instant::now());
        state.reveal_started_at = None;
        state.reveal_pending = false;
        state.overlay_hwnd = overlay_raw;
        state.rect = rect;
        state.region_key = None;
        state.payload = build_payload(generation, width as u32, height as u32, duration, &pixels);
        generation
    };
    if overlay_raw != 0 {
        let key = apply_geometry(raw_hwnd(overlay_raw), main_hwnd, &rect, true, None);
        let mut state = lock_state();
        if state.generation == generation {
            state.region_key = key;
        }
    }
    let _ = window.show();
    spawn_watchdog(&app, generation);
    log_event(
        "wpe-burn-prepare",
        Fields::new()
            .bool("reused", false)
            .num("width", i64::from(width))
            .num("height", i64::from(height))
            .num("durationMs", duration as i64)
            .num("captureMs", capture_ms),
    );
    Ok(json!({
        "ok": true,
        "reused": false,
        "width": width,
        "height": height,
        "durationMs": duration,
        "captureMs": capture_ms,
    }))
}

#[tauri::command]
pub fn wpe_burn_reveal(app: AppHandle) -> Value {
    let generation = {
        let mut state = lock_state();
        match state.phase {
            Phase::Idle => {
                return json!({ "ok": true, "active": false, "phase": "idle" });
            }
            Phase::Loading => {
                // 页面还没画出快照：先记下，等它 ready 时立即开始揭晓，不能丢掉这次 reveal。
                state.reveal_pending = true;
                return json!({
                    "ok": true,
                    "active": true,
                    "phase": state.phase.as_str(),
                    "pending": true,
                });
            }
            Phase::Covered => {
                state.phase = Phase::Revealing;
                state.reveal_started_at = Some(Instant::now());
                state.reveal_pending = false;
                state.generation
            }
            Phase::Revealing => {
                return json!({
                    "ok": true,
                    "active": true,
                    "phase": state.phase.as_str(),
                    "pending": false,
                });
            }
        }
    };
    if !start_page_animation(&app) {
        close_transition(&app, generation, "reveal-dispatch-failed");
        return json!({ "ok": false, "active": false, "phase": "idle" });
    }
    json!({ "ok": true, "active": true, "phase": "revealing", "pending": false })
}

#[tauri::command]
pub fn wpe_burn_cancel(app: AppHandle) -> Value {
    cancel_transition(&app, "cancelled");
    json!({ "ok": true, "active": false, "phase": "idle" })
}

#[tauri::command]
pub fn wpe_burn_status() -> Value {
    let state = lock_state();
    json!({
        "active": state.phase != Phase::Idle,
        "phase": state.phase.as_str(),
        "durationMs": state.duration_ms,
        "width": state.width,
        "height": state.height,
        "revealPending": state.reveal_pending,
    })
}

/// 覆盖页拉取旧画面快照：原始二进制（24 字节头 + RGBA 像素），走 Tauri 原始 IPC 响应。
#[tauri::command]
pub fn wpe_burn_snapshot(window: tauri::WebviewWindow) -> Result<Response, String> {
    if window.label() != OVERLAY_LABEL {
        return Err("WPE_BURN_SNAPSHOT_FORBIDDEN".to_string());
    }
    let payload = {
        let state = lock_state();
        if state.phase == Phase::Idle || state.payload.is_empty() {
            return Err("WPE_BURN_SNAPSHOT_UNAVAILABLE".to_string());
        }
        state.payload.clone()
    };
    Ok(Response::new(payload))
}

/// 覆盖页把旧画面画到 canvas 之后报告；若期间调用方已经 reveal，则立刻开始揭晓动画。
#[tauri::command]
pub fn wpe_burn_overlay_ready(
    app: AppHandle,
    window: tauri::WebviewWindow,
    generation: u32,
) -> Result<Value, String> {
    if window.label() != OVERLAY_LABEL {
        return Err("WPE_BURN_OVERLAY_FORBIDDEN".to_string());
    }
    let action = {
        let mut state = lock_state();
        if state.phase == Phase::Idle || (state.generation as u32) != generation {
            return Ok(json!({ "ok": true, "accepted": false }));
        }
        if state.phase == Phase::Loading {
            if state.reveal_pending {
                state.phase = Phase::Revealing;
                state.reveal_started_at = Some(Instant::now());
                state.reveal_pending = false;
                Some((state.generation, true))
            } else {
                state.phase = Phase::Covered;
                Some((state.generation, false))
            }
        } else {
            None
        }
    };
    match action {
        Some((generation, true)) => {
            if !start_page_animation(&app) {
                close_transition(&app, generation, "reveal-dispatch-failed");
                return Ok(json!({ "ok": false, "accepted": false }));
            }
            Ok(json!({ "ok": true, "accepted": true, "start": true }))
        }
        Some((_, false)) => Ok(json!({ "ok": true, "accepted": true, "start": false })),
        None => Ok(json!({ "ok": true, "accepted": true, "start": false })),
    }
}

/// 覆盖页动画播完（或页面出错）后调用：关闭窗口并清空状态。
#[tauri::command]
pub fn wpe_burn_overlay_finished(
    app: AppHandle,
    window: tauri::WebviewWindow,
    generation: u32,
) -> Value {
    if window.label() != OVERLAY_LABEL {
        return json!({ "ok": false });
    }
    let matched = {
        let state = lock_state();
        if state.phase != Phase::Idle && (state.generation as u32) == generation {
            Some(state.generation)
        } else {
            None
        }
    };
    if let Some(full_generation) = matched {
        close_transition(&app, full_generation, "finished");
        json!({ "ok": true, "active": false })
    } else {
        json!({ "ok": true, "active": true, "ignored": true })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_defaults_and_clamps() {
        assert_eq!(normalize_duration(None), DEFAULT_DURATION_MS);
        assert_eq!(normalize_duration(Some(0)), DEFAULT_DURATION_MS);
        assert_eq!(normalize_duration(Some(1)), MIN_DURATION_MS);
        assert_eq!(normalize_duration(Some(700)), 700);
        assert_eq!(
            normalize_duration(Some(MAX_DURATION_MS + 1)),
            MAX_DURATION_MS
        );
    }

    #[test]
    fn payload_header_layout_matches_page_parser() {
        // 与 public/wpe-burn.html 的 parseHeader 保持一致：24 字节小端头 + RGBA 像素。
        let pixels = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let payload = build_payload(0x0102_0304_0506_0708, 640, 360, 900, &pixels);
        assert_eq!(SNAPSHOT_HEADER_BYTES, 24);
        assert_eq!(payload.len(), 24 + pixels.len());
        assert_eq!(&payload[0..4], b"MBRN");
        assert_eq!(u32::from_le_bytes(payload[4..8].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(payload[8..12].try_into().unwrap()), 640);
        assert_eq!(u32::from_le_bytes(payload[12..16].try_into().unwrap()), 360);
        assert_eq!(u32::from_le_bytes(payload[16..20].try_into().unwrap()), 900);
        // 页面只比对 generation 的低 32 位。
        assert_eq!(
            u32::from_le_bytes(payload[20..24].try_into().unwrap()),
            0x0506_0708
        );
        assert_eq!(&payload[24..], &pixels);
    }

    #[test]
    fn phases_serialize_to_helper_contract() {
        assert_eq!(Phase::Idle.as_str(), "idle");
        assert_eq!(Phase::Loading.as_str(), "loading");
        assert_eq!(Phase::Covered.as_str(), "covered");
        assert_eq!(Phase::Revealing.as_str(), "revealing");
    }
}
