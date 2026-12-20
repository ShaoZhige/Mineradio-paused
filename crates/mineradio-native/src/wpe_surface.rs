//! Wallpaper Engine 的 DWM 缩略图合成层（Electron 版 `native-dwm-thumbnail-surface` 的
//! Rust 移植，v1：窗口模式，不含桌面图标层 / 玻璃表面）。
//!
//! ## 机制（照抄 C# helper，不是另起设计）
//!
//! Electron 版的 `desktop/wallpaper-engine-runtime.js` 里内嵌了完整的 C# helper
//! `native-dwm-thumbnail-surface`。它的做法（行号对应该文件）：
//!
//! 1. 建一个**顶层** Form：`FormBorderStyle.None`、`ShowInTaskbar=false`
//!    （→ `WS_EX_TOOLWINDOW`）、`StartPosition.Manual`、初始 `Hide()`（~1917-2087）；
//!    `OnShown` 把 `TransparencyKey` 设成魔数绿 `Color.FromArgb(255,0,1,0)`
//!    （WinForms 会落到 `WS_EX_LAYERED` + `LWA_COLORKEY`），WndProc 的
//!    `WM_NCHITTEST` 返回 `HTTRANSPARENT` 做鼠标穿透。
//! 2. `ActivateThumbnail` 调 `DwmRegisterThumbnail(Handle, sourceWindow, out thumbnail)`，
//!    失败抛 `DwmRegisterThumbnail failed: 0x%08X`（~2195）。
//! 3. `FollowHost` 每帧 `GetWindowRect(hostWindow)` 拿宿主矩形，再
//!    `SetWindowPos(Handle, surfaceInsertAfter, hostRect.Left, hostRect.Top, width, height,
//!    SWP_NOACTIVATE|SWP_NOZORDER|(sizeChanged?0:SWP_NOSIZE))`（~2327），并用
//!    `DwmUpdateThumbnailProperties`（`DWM_TNP_RECTDESTINATION|OPACITY|VISIBLE|
//!    SOURCECLIENTAREAONLY`，~2354）把源窗口的实时画面铺到 surface；
//!    同时 `SetWindowPos(sourceWindow, Handle, ...)`（~2259-2277）把 WE 源窗口压到
//!    surface 底下。
//! 4. **层级结论**：surface 既不是 topmost 也不是 bottom，也没有 `SetParent`。它把
//!    `surfaceInsertAfter` 选成桌面图标宿主（`Progman`/含 `SHELLDLL_DefView` 的 `WorkerW`）；
//!    窗口模式下若宿主本身就是桌面层的子窗口，就插在宿主后面（`SetWindowPos` 的
//!    `hWndInsertAfter` 语义 = 放到该窗口**后面**）。最终自底向上是：
//!    WE 源窗口 → surface（缩略图/绿键透明）→ 宿主窗口。
//! 5. 宿主页面在壁纸区域是透明的（`body.wallpaper-engine-dwm-active` 把 `#wallpaper-engine-layer`
//!    和 `#custom-bg` 全部隐藏，Transparent WebView2 不画底），所以宿主窗口透明的像素会
//!    露出它下面的 surface，UI 仍然画在宿主窗口上。这也是为什么**不能** `SetParent`：
//!    一旦 WE 窗口成为宿主子窗口，WebView2 的合成层会盖住它，DWM 缩略图也就没有意义了
//!    （Tauri 版旧的 `embed_scene_window` 就是这个问题）。
//!
//! ## v1 的取舍
//!
//! * 只做窗口模式（Electron 里 `dwmDesktopIconLayering` 为 false 的那条路径）。
//! * 圆角不做：C# 用 `SetWindowRgn` + `CreateRoundRectRgn` 把 surface 裁成和宿主一样的圆角。
//!   v1 先用矩形，角落几像素会露出方角（记录在报告里）。
//! * 鼠标穿透靠 `WS_EX_TRANSPARENT` + `WM_NCHITTEST=HTTRANSPARENT`；指针转发到 WE
//!   （Electron 的 `I|x|y|scale` / `R|` 输入线程命令）没有移植。
//!
//! 所有失败都返回 `Result<_, String>` / `bool`，不 panic：合成层只允许「降级成封面图」，
//! 不能把宿主带崩。

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    GetLastError, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::DwmIsCompositionEnabled;
use windows::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, CreateSolidBrush, DeleteObject, SetWindowRgn, HBRUSH, HGDIOBJ,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow, IsWindowVisible, PeekMessageW,
    PostQuitMessage, RegisterClassW, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TranslateMessage, GWL_EXSTYLE, HCURSOR, HICON, HTTRANSPARENT, HWND_BOTTOM,
    LWA_COLORKEY, MSG, PM_REMOVE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WM_DESTROY,
    WM_NCHITTEST, WNDCLASSW, WNDCLASS_STYLES, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::dwm::Thumbnail;

// ---------------------------------------------------------------------------
// 常量（与 C# helper 对齐，行号见模块注释）
// ---------------------------------------------------------------------------

/// 窗口类名。一个进程只注册一次。
pub const SURFACE_CLASS_NAME: &str = "MineradioWpeDwmSurface";

/// 色键颜色：`Color.FromArgb(255,0,1,0)` = RGB(0,1,0)。`COLORREF` 是 `0x00bbggrr`，
/// 所以 r=0、g=1、b=0 → `0x0000_0100`。选绿色而不是黑色，是为了不和壁纸里的黑场撞键。
pub const KEY_COLOR: u32 = 0x0000_0100;

/// surface 的扩展样式：分层（色键透明）+ 工具窗（不进任务栏/Alt-Tab）+ 不激活 + 鼠标穿透。
pub fn surface_ex_style() -> u32 {
    WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0
}

/// surface 的普通样式：顶层弹出窗、无边框。`WS_VISIBLE` 由 `ShowWindow` 打开。
pub fn surface_window_style() -> u32 {
    WS_POPUP.0
}

/// WE 源窗口（`Mineradio Wallpaper <sessionId>`，wallpaper64.exe 的顶层弹出窗）的扩展样式：
/// 引擎默认不给它 `WS_EX_TOOLWINDOW`，于是「启用壁纸后任务栏多出一个壁纸窗口图标」。
/// 补 `WS_EX_TOOLWINDOW`、去掉 `WS_EX_APPWINDOW`（若以后引擎加上），只保留 Mineradio 自己的图标；
/// 窗口仍是可见的顶层弹出窗，DWM 缩略图与 PrintWindow 捕获照常工作。
pub fn scene_source_ex_style(ex_style: isize) -> isize {
    let ex = ex_style as u32;
    ((ex & !WS_EX_APPWINDOW.0) | WS_EX_TOOLWINDOW.0) as isize
}

/// 把 WE 源窗口从任务栏/Alt-Tab 摘掉（跨进程改 exstyle 是 Win32 允许的；只改样式，不动
/// 位置/尺寸/z-order/可见性）。失败只返回 false，调用方不中断合成。
pub fn hide_source_window_from_taskbar(source: isize) -> bool {
    if source == 0 {
        return false;
    }
    let hwnd = HWND(source as *mut core::ffi::c_void);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = scene_source_ex_style(current);
        if next == current {
            return true;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        GetWindowLongPtrW(hwnd, GWL_EXSTYLE) == next
    }
}

/// 跟随主窗口的轮询：静止 60ms，检测到尺寸/位置变化后 16ms 追帧（C# 的
/// `FOLLOW_IDLE_INTERVAL_MS=100` / `ACTIVE_INTERVAL_MS=16` 取更保守的 60/16）。
pub const FOLLOW_IDLE_INTERVAL: Duration = Duration::from_millis(60);
pub const FOLLOW_ACTIVE_INTERVAL: Duration = Duration::from_millis(16);

/// 每隔多少 tick 重新压一次 z-order（C# `ZORDER_REASSERT_TICKS=3`，这里放宽到 8≈0.5s，
/// 避免每帧都动 WE 窗口的窗口位置）。
pub const ZORDER_REASSERT_TICKS: u64 = 8;

/// 圆角半径上限（与 Electron C# helper 的 `Math.Clamp(0, 512)` 对齐，单位是物理像素）。
pub const MAX_CORNER_RADIUS: u32 = 512;

/// `CreateRoundRectRgn` 的椭圆直径：`radius * 2`，再被窗口短边夹住。
/// 单独抽出来是为了能单测（Region API 需要真实窗口）。
pub fn corner_diameter(radius: u32, width: i32, height: i32) -> i32 {
    (radius.min(MAX_CORNER_RADIUS) as i32)
        .saturating_mul(2)
        .min(width.max(1))
        .min(height.max(1))
        .max(0)
}

/// surface 跟随宿主：`hWndInsertAfter = host` → 放到宿主**后面**（不能带 `SWP_NOZORDER`）。
pub fn surface_move_flags() -> u32 {
    (SWP_NOACTIVATE | SWP_NOSENDCHANGING).0
}

/// 只重排 z-order（宿主没动时）：放回宿主后面。
pub fn surface_zorder_flags() -> u32 {
    (SWP_NOACTIVATE | SWP_NOSENDCHANGING | SWP_NOMOVE | SWP_NOSIZE).0
}

/// 把 WE 源窗口压到 surface 后面。
pub fn source_move_flags() -> u32 {
    (SWP_NOACTIVATE | SWP_NOSENDCHANGING | SWP_NOOWNERZORDER).0
}

/// 停泊 WE 源窗口的 `SetWindowPos` 标志：只改位置（尺寸不动），不改 z-order。
pub fn park_move_flags() -> u32 {
    (SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOSENDCHANGING | SWP_NOOWNERZORDER).0
}

/// 停泊并同步尺寸（捕获渲染）：窗口仍留在屏幕外，但按宿主尺寸重排，让 WE 在离屏窗口里
/// 按新尺寸重渲染；抓帧拿到的就是原生分辨率，而不是启动时那一帧被放大。
pub fn park_sized_move_flags() -> u32 {
    (SWP_NOACTIVATE | SWP_NOSENDCHANGING | SWP_NOOWNERZORDER).0
}

/// 停泊位置：虚拟桌面右下角再往外 1px（对齐 Electron `parkWindow` 的
/// `virtualRight - 1 / virtualBottom - 1`），窗口本体落在屏幕外，只留最后一列像素。
pub fn parked_position(
    virtual_left: i32,
    virtual_top: i32,
    virtual_width: i32,
    virtual_height: i32,
) -> (i32, i32) {
    (
        virtual_left
            .saturating_add(virtual_width.max(1))
            .saturating_sub(1),
        virtual_top
            .saturating_add(virtual_height.max(1))
            .saturating_sub(1),
    )
}

/// 是否默认停泊源窗口。`MINERADIO_WPE_PARK_SOURCE=0|false|off` 可关闭（调试对比用），
/// 其它值/未设置时默认开启。
pub fn park_source_default() -> bool {
    match std::env::var("MINERADIO_WPE_PARK_SOURCE") {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}

/// 把 WE 源窗口挪到虚拟桌面右下角外 1px。失败返回 false（调用方只记日志，不中断合成）。
pub fn park_source_window(source: isize) -> bool {
    if source == 0 {
        return false;
    }
    let (x, y) = unsafe {
        parked_position(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    unsafe {
        SetWindowPos(
            HWND(source as *mut core::ffi::c_void),
            Some(HWND_BOTTOM),
            x,
            y,
            0,
            0,
            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(park_move_flags()),
        )
        .is_ok()
    }
}

/// 停泊源窗口并同步成给定尺寸（捕获渲染跟随宿主尺寸用）。
pub fn park_source_window_sized(source: isize, width: i32, height: i32) -> bool {
    if source == 0 {
        return false;
    }
    let (x, y) = unsafe {
        parked_position(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    unsafe {
        SetWindowPos(
            HWND(source as *mut core::ffi::c_void),
            Some(HWND_BOTTOM),
            x,
            y,
            width.max(1),
            height.max(1),
            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(park_sized_move_flags()),
        )
        .is_ok()
    }
}

// ---------------------------------------------------------------------------
// 纯逻辑：矩形 / 视觉参数 / 缩略图目标矩形（可单测，不碰 Win32）
// ---------------------------------------------------------------------------

/// 物理像素矩形。Win32 的 `GetWindowRect` 在 Per-Monitor DPI 感知进程里就是物理像素，
/// 所以这里不做 DIP 换算 —— 与 Electron 版 `getContentBounds()` + `GetWindowRect` 一致。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn from_size(left: i32, top: i32, width: i32, height: i32) -> Self {
        Rect {
            left,
            top,
            right: left + width.max(1),
            bottom: top + height.max(1),
        }
    }

    /// `GetWindowRect` 的 `RECT` → 本类型（`right/bottom` 是闭区间外的坐标，宽度是差值）。
    pub fn from_win32(rect: RECT) -> Self {
        Rect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        }
    }

    pub fn width(&self) -> i32 {
        (self.right - self.left).max(1)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(1)
    }
}

/// 壁纸视觉参数（渲染端 `updateWallpaperEngineVisualSettings` 的四个数字）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Visual {
    pub opacity: f64,
    pub position_x: f64,
    pub position_y: f64,
    pub scale: f64,
}

impl Default for Visual {
    fn default() -> Self {
        Visual {
            opacity: 1.0,
            position_x: 0.0,
            position_y: 0.0,
            scale: 1.0,
        }
    }
}

impl Visual {
    /// 与 `p3/wpe.rs::clamp_visual` 同口径：不透明度 0.15-1、位置 -0.5-0.5、缩放 1.0-1.6；
    /// 非有限值退回默认（Win32 数字不能是 NaN）。
    pub fn clamped(self) -> Self {
        Visual {
            opacity: sanitize(self.opacity, 0.15, 1.0, 1.0),
            position_x: sanitize(self.position_x, -0.5, 0.5, 0.0),
            position_y: sanitize(self.position_y, -0.5, 0.5, 0.0),
            scale: sanitize(self.scale, 1.0, 1.6, 1.0),
        }
    }

    /// `DWM_THUMBNAIL_PROPERTIES.opacity`：`clamp(round(opacity*255), 38, 255)`（C# 同款下限）。
    pub fn opacity_u8(self) -> u8 {
        let opacity = self.clamped().opacity * 255.0;
        opacity.round().clamp(38.0, 255.0) as u8
    }

    /// 缩略图的 `rcDestination`（surface 的客户区坐标，可能超出窗口 → 由窗口裁剪，
    /// 这正是「放大后可以平移」的效果）。公式照抄 C# `FollowHost`。
    pub fn destination(self, width: i32, height: i32) -> (i32, i32, i32, i32) {
        let visual = self.clamped();
        let width = width.max(1);
        let height = height.max(1);
        // 平移量越大，先多放一圈 overscan，避免平移到边缘时露底。
        let overscan = 1.0 + visual.position_x.abs().max(visual.position_y.abs()) * 0.18;
        let scale = visual.scale.max(overscan);
        let dest_width = ((width as f64) * scale).round().max(width as f64) as i32;
        let dest_height = ((height as f64) * scale).round().max(height as f64) as i32;
        let travel_x = (dest_width - width) as f64 / 2.0;
        let travel_y = (dest_height - height) as f64 / 2.0;
        let left = -travel_x + (travel_x * visual.position_x).round();
        let top = -travel_y + (travel_y * visual.position_y).round();
        (
            left as i32,
            top as i32,
            left as i32 + dest_width,
            top as i32 + dest_height,
        )
    }
}

fn sanitize(value: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if !value.is_finite() {
        return fallback;
    }
    value.clamp(min, max)
}

/// 读一个窗口的物理矩形。窗口不存在 / 被销毁时返回 `None`。
pub fn window_rect(raw: isize) -> Option<Rect> {
    if raw == 0 {
        return None;
    }
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(HWND(raw as *mut core::ffi::c_void), &mut rect)
            .ok()
            .map(|_| Rect::from_win32(rect))
    }
}

/// DWM 合成是否可用。Windows 8 起 DWM 常开，正常机器恒 true；远程桌面/会话 0 等场景
/// 可能 false，此时渲染端应回退封面图（`capture_host_ready()` 的真实探测）。
pub fn composition_available() -> bool {
    unsafe {
        DwmIsCompositionEnabled()
            .map(|enabled| enabled.as_bool())
            .unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// 线程间共享状态
// ---------------------------------------------------------------------------

/// 合成层当前状态的快照，给 `p3/wpe.rs` 填 `session_json` / 日志用。
#[derive(Clone, Debug, Default)]
pub struct SurfaceInfo {
    pub hwnd: isize,
    pub host_hwnd: isize,
    pub source_hwnd: isize,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub destination: (i32, i32, i32, i32),
    pub opacity: u8,
    pub follow_ticks: u64,
    pub visible: bool,
    pub ready: bool,
    /// `DwmRegisterThumbnail` 的结果，成功时是 `S_OK thumbnail=0x...`。
    pub register_result: String,
    pub last_error: String,
    /// 当前应用的圆角半径（物理像素，0 = 直角）。
    pub corner_radius: u32,
    /// 合成线程是否正在停泊源窗口（把 WE 窗口挪到屏幕外，避免与缩略图重复绘制）。
    pub source_parked: bool,
}

struct Inner {
    hwnd: AtomicIsize,
    ready: AtomicBool,
    stopped: AtomicBool,
    stop: AtomicBool,
    visible: AtomicBool,
    corner_radius: AtomicU32,
    park_source: AtomicBool,
    visual: Mutex<Visual>,
    info: Mutex<SurfaceInfo>,
}

impl Inner {
    fn set_ready(&self, hwnd: isize, host: isize, source: isize, register_result: String) {
        self.hwnd.store(hwnd, Ordering::SeqCst);
        self.ready.store(true, Ordering::SeqCst);
        if let Ok(mut info) = self.info.lock() {
            info.hwnd = hwnd;
            info.host_hwnd = host;
            info.source_hwnd = source;
            info.ready = true;
            info.register_result = register_result;
        }
    }

    fn set_frame(
        &self,
        rect: Rect,
        destination: (i32, i32, i32, i32),
        opacity: u8,
        visible: bool,
        ticks: u64,
    ) {
        if let Ok(mut info) = self.info.lock() {
            info.left = rect.left;
            info.top = rect.top;
            info.width = rect.width();
            info.height = rect.height();
            info.destination = destination;
            info.opacity = opacity;
            info.follow_ticks = ticks;
            info.visible = visible;
        }
    }

    fn mark_stopped(&self) {
        self.ready.store(false, Ordering::SeqCst);
        self.stopped.store(true, Ordering::SeqCst);
        self.hwnd.store(0, Ordering::SeqCst);
    }

    fn mark_failed(&self, error: &str) {
        if let Ok(mut info) = self.info.lock() {
            info.last_error = error.to_string();
        }
        self.ready.store(false, Ordering::SeqCst);
    }

    fn set_corner_applied(&self, radius: u32) {
        if let Ok(mut info) = self.info.lock() {
            info.corner_radius = radius;
        }
    }

    fn set_source_parked(&self, parked: bool) {
        if let Ok(mut info) = self.info.lock() {
            info.source_parked = parked;
        }
    }

    fn visual(&self) -> Visual {
        self.visual.lock().map(|visual| *visual).unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// 公开句柄
// ---------------------------------------------------------------------------

/// 一个已注册缩略图的 DWM 合成层窗口。`Drop` 会 `DwmUnregisterThumbnail` +
/// `DestroyWindow` 并 join 合成线程，所以 `p3/wpe.rs` 只要丢掉 `Arc<WpeSurface>`
/// （或显式 `destroy()`）就能保证清理干净。
pub struct WpeSurface {
    inner: Arc<Inner>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl WpeSurface {
    /// 创建合成层：`host` 是 Tauri 主窗口（用它的 `GetWindowRect` 定位并插在它后面），
    /// `source` 是 Wallpaper Engine 的顶层场景窗口（DWM 缩略图源）。
    pub fn create(host: isize, source: isize) -> Result<Self, String> {
        if !composition_available() {
            return Err("WALLPAPER_ENGINE_DWM_COMPOSITION_DISABLED".to_string());
        }
        if host == 0 || source == 0 {
            return Err("WALLPAPER_ENGINE_DWM_SURFACE_HANDLE_INVALID".to_string());
        }
        unsafe {
            if !IsWindow(Some(raw_hwnd(host))).as_bool() {
                return Err("WALLPAPER_ENGINE_HOST_WINDOW_GONE".to_string());
            }
            if !IsWindow(Some(raw_hwnd(source))).as_bool() {
                return Err("WALLPAPER_ENGINE_WINDOW_GONE".to_string());
            }
        }
        let inner = Arc::new(Inner {
            hwnd: AtomicIsize::new(0),
            ready: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            visible: AtomicBool::new(true),
            corner_radius: AtomicU32::new(0),
            park_source: AtomicBool::new(park_source_default()),
            visual: Mutex::new(Visual::default()),
            info: Mutex::new(SurfaceInfo {
                host_hwnd: host,
                source_hwnd: source,
                ..SurfaceInfo::default()
            }),
        });
        let (sender, receiver) = mpsc::channel::<Result<(isize, u32), String>>();
        let thread_inner = Arc::clone(&inner);
        let handle = thread::Builder::new()
            .name("mineradio-wpe-surface".to_string())
            .spawn(move || surface_thread(thread_inner, host, source, sender))
            .map_err(|error| format!("WALLPAPER_ENGINE_DWM_SURFACE_THREAD_FAILED: {error}"))?;
        match receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(_started)) => Ok(WpeSurface {
                inner,
                thread: Mutex::new(Some(handle)),
            }),
            Ok(Err(error)) => {
                inner.mark_failed(&error);
                let _ = handle.join();
                Err(error)
            }
            Err(_) => {
                inner.stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err("WALLPAPER_ENGINE_DWM_SURFACE_TIMEOUT".to_string())
            }
        }
    }

    /// surface 窗口句柄；0 表示还没创建/已销毁。
    pub fn hwnd(&self) -> isize {
        self.inner.hwnd.load(Ordering::SeqCst)
    }

    /// 合成层是否可用（窗口已创建、线程在跑、没被销毁）。
    pub fn is_ready(&self) -> bool {
        self.inner.ready.load(Ordering::SeqCst) && !self.inner.stopped.load(Ordering::SeqCst)
    }

    /// 状态快照（给 Session / 命令返回 / 日志）。
    pub fn info(&self) -> SurfaceInfo {
        self.inner
            .info
            .lock()
            .map(|info| info.clone())
            .unwrap_or_default()
    }

    /// 请求显示/隐藏。真正的 `ShowWindow` 由跟随线程在下一 tick 应用（≤60ms）。
    pub fn set_visible(&self, visible: bool) {
        self.inner.visible.store(visible, Ordering::SeqCst);
    }

    pub fn is_visible(&self) -> bool {
        self.inner.visible.load(Ordering::SeqCst)
    }

    /// 设置圆角半径（物理像素，0 = 直角）。跟随线程在下一 tick 用
    /// `CreateRoundRectRgn` + `SetWindowRgn` 把 surface 窗口裁成圆角。
    pub fn set_corner_radius(&self, radius: u32) {
        self.inner
            .corner_radius
            .store(radius.min(MAX_CORNER_RADIUS), Ordering::SeqCst);
    }

    /// 当前请求的圆角半径（不是「已应用」，已应用的值看 `info().corner_radius`）。
    pub fn corner_radius(&self) -> u32 {
        self.inner.corner_radius.load(Ordering::SeqCst)
    }

    /// 切换源窗口跟随方式：
    /// - `false`（DWM 缩略图模式）：源窗口跟着宿主矩形/尺寸走，缩略图 1:1；
    /// - `true`（捕获渲染模式）：源窗口留在屏幕外，按宿主尺寸离屏重排。
    pub fn set_park_source(&self, park: bool) {
        self.inner.park_source.store(park, Ordering::SeqCst);
    }

    /// 更新不透明度/缩放/平移。跟随线程会在下一 tick 调 `DwmUpdateThumbnailProperties`。
    pub fn update_visual(&self, visual: Visual) {
        if let Ok(mut current) = self.inner.visual.lock() {
            *current = visual.clamped();
        }
    }

    /// 停线程 + 注销缩略图 + `DestroyWindow`。幂等；`Drop` 也会调用。
    pub fn destroy(&self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        self.inner.visible.store(false, Ordering::SeqCst);
        let handle = self
            .thread
            .lock()
            .map(|mut slot| slot.take())
            .unwrap_or(None);
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        self.inner.mark_stopped();
    }
}

impl Drop for WpeSurface {
    fn drop(&mut self) {
        self.destroy();
    }
}

// ---------------------------------------------------------------------------
// 合成线程
// ---------------------------------------------------------------------------

fn raw_hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lpmodulename: *const u16) -> isize;
}

fn module_handle() -> Result<HINSTANCE, String> {
    let handle = unsafe { GetModuleHandleW(std::ptr::null()) };
    if handle == 0 {
        let code = unsafe { GetLastError() }.0;
        return Err(format!(
            "WALLPAPER_ENGINE_DWM_SURFACE_MODULE_FAILED: GetModuleHandleW 0x{code:04X}"
        ));
    }
    Ok(HINSTANCE(handle as *mut core::ffi::c_void))
}

unsafe extern "system" fn surface_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        // 鼠标穿透：和 C# helper 的 WndProc 一致。
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        // WM_ERASEBKGND / WM_PAINT 交给 DefWindowProc：它用窗口类的 hbrBackground
        // （魔数绿）填背景，DWM 色键再把绿色像素抠掉。
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// 窗口类只注册一次；重复调用时 `RegisterClassW` 返回 0 + `ERROR_CLASS_ALREADY_EXISTS`，
/// 视为成功（同一个进程，第一次注册的 brush 仍然有效）。
fn ensure_window_class(hinstance: HINSTANCE) -> Result<(), String> {
    static CLASS_LOCK: Mutex<()> = Mutex::new(());
    let _guard = CLASS_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let class_name = wide(SURFACE_CLASS_NAME);
    let brush: HBRUSH = unsafe { CreateSolidBrush(COLORREF(KEY_COLOR)) };
    if brush.0.is_null() {
        return Err("WALLPAPER_ENGINE_DWM_SURFACE_BRUSH_FAILED".to_string());
    }
    let wndclass = WNDCLASSW {
        style: WNDCLASS_STYLES(0),
        lpfnWndProc: Some(surface_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: HICON::default(),
        hCursor: HCURSOR::default(),
        hbrBackground: brush,
        lpszMenuName: PCWSTR::null(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
    };
    let atom = unsafe { RegisterClassW(&wndclass) };
    if atom == 0 {
        let code = unsafe { GetLastError() }.0;
        // 1410 = ERROR_CLASS_ALREADY_EXISTS
        if code != 1410 {
            return Err(format!(
                "WALLPAPER_ENGINE_DWM_SURFACE_CLASS_FAILED: RegisterClassW 0x{code:04X}"
            ));
        }
    }
    Ok(())
}

fn surface_thread(
    inner: Arc<Inner>,
    host: isize,
    source: isize,
    ready: mpsc::Sender<Result<(isize, u32), String>>,
) {
    let created = create_surface(&inner, host, source);
    let (hwnd, thumbnail) = match created {
        Ok(created) => created,
        Err(error) => {
            inner.mark_failed(&error);
            let _ = ready.send(Err(error));
            return;
        }
    };
    let thread_id = unsafe { GetCurrentThreadId() };
    let _ = ready.send(Ok((hwnd.0 as isize, thread_id)));
    follow_loop(&inner, host, source, hwnd, thumbnail);
    let _ = thumbnail.unregister();
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    inner.mark_stopped();
}

fn create_surface(inner: &Inner, host: isize, source: isize) -> Result<(HWND, Thumbnail), String> {
    let hinstance = module_handle()?;
    ensure_window_class(hinstance)?;
    let host_rect = window_rect(host).ok_or_else(|| {
        "WALLPAPER_ENGINE_HOST_WINDOW_GONE: GetWindowRect(host) failed".to_string()
    })?;

    let class_name = wide(SURFACE_CLASS_NAME);
    let window_name = wide("Mineradio WPE surface");
    let (width, height) = (host_rect.width(), host_rect.height());
    let surface = unsafe {
        CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(surface_ex_style()),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(window_name.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(surface_window_style()),
            host_rect.left,
            host_rect.top,
            width,
            height,
            None,
            None,
            Some(hinstance),
            None,
        )
    }
    .map_err(|error| {
        format!(
            "WALLPAPER_ENGINE_DWM_SURFACE_CREATE_FAILED: CreateWindowExW 0x{:08X}",
            error.code().0 as u32
        )
    })?;

    // 色键透明：绿色像素被 DWM 抠掉，其余（缩略图）保留。
    if let Err(error) =
        unsafe { SetLayeredWindowAttributes(surface, COLORREF(KEY_COLOR), 255, LWA_COLORKEY) }
    {
        unsafe {
            let _ = DestroyWindow(surface);
        }
        return Err(format!(
            "WALLPAPER_ENGINE_DWM_SURFACE_LAYER_FAILED: SetLayeredWindowAttributes 0x{:08X}",
            error.code().0 as u32
        ));
    }

    // 注册缩略图；HRESULT 存进 info，真机验证时直接看日志/状态。
    let thumbnail = Thumbnail::register_checked(surface.0 as isize, source).map_err(|error| {
        unsafe {
            let _ = DestroyWindow(surface);
        }
        format!("WALLPAPER_ENGINE_DWM_SURFACE_REGISTER_FAILED: {error}")
    })?;
    let thumbnail_id = format!("{thumbnail:?}");
    println!(
        "{} wpe-surface: DwmRegisterThumbnail S_OK (surface={:#x}, source={:#x}, {:?})",
        crate::LOG_PREFIX,
        surface.0 as isize,
        source,
        thumbnail
    );

    // 先插到宿主后面（此时还没 ShowWindow，不会有闪烁），再把源窗口压到 surface 后面，
    // 最后才显示 surface。自底向上：WE 源 → surface → 宿主。
    if let Err(error) = unsafe {
        SetWindowPos(
            surface,
            Some(raw_hwnd(host)),
            host_rect.left,
            host_rect.top,
            width,
            height,
            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(surface_move_flags()),
        )
    } {
        let _ = thumbnail.unregister();
        unsafe {
            let _ = DestroyWindow(surface);
        }
        return Err(format!(
            "WALLPAPER_ENGINE_DWM_SURFACE_PLACE_FAILED: SetWindowPos(surface) 0x{:08X}",
            error.code().0 as u32
        ));
    }
    let _ = unsafe {
        SetWindowPos(
            raw_hwnd(source),
            Some(surface),
            host_rect.left,
            host_rect.top,
            width,
            height,
            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(source_move_flags()),
        )
    };

    let visual = inner.visual();
    let destination = visual.destination(width, height);
    // 显式传源矩形：不传时 DWM 会把「源窗口客户区」按调用时刻的大小缓存下来，
    // 源窗口随后变尺寸不会自动跟随（全屏→窗口快速往返时缩略图会按旧尺寸缩放）。
    let source_client = (0, 0, width, height);
    if !thumbnail.update(
        Some(destination),
        Some(source_client),
        Some(visual.opacity_u8()),
        Some(true),
    ) {
        let _ = thumbnail.unregister();
        unsafe {
            let _ = DestroyWindow(surface);
        }
        return Err(
            "WALLPAPER_ENGINE_DWM_SURFACE_UPDATE_FAILED: DwmUpdateThumbnailProperties failed"
                .to_string(),
        );
    }
    unsafe {
        let _ = ShowWindow(surface, SW_SHOWNOACTIVATE);
    }
    inner.set_ready(
        surface.0 as isize,
        host,
        source,
        format!("S_OK {thumbnail_id}"),
    );
    inner.set_frame(host_rect, destination, visual.opacity_u8(), true, 0);
    println!(
        "{} wpe-surface: ready (surface={:#x}, host={:#x}, rect={}x{}@{},{} dest={:?})",
        crate::LOG_PREFIX,
        surface.0 as isize,
        host,
        width,
        height,
        host_rect.left,
        host_rect.top,
        destination
    );
    Ok((surface, thumbnail))
}

fn pump_messages() {
    unsafe {
        let mut message = MSG::default();
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            let _ = DispatchMessageW(&message);
        }
    }
}

/// DWM 缩略图属性缓存。
///
/// 只在「目标矩形 / 源窗口尺寸 / 透明度」变化时调用 `DwmUpdateThumbnailProperties`；
/// 旧实现每 tick 都调（60ms 空闲 / 16ms 跟随），即使宿主与视觉参数完全没变；隐藏时
/// 清空缓存，重新显示后的第一帧必定重新下发。
///
/// 源窗口尺寸必须进入缓存签名：`DwmUpdateThumbnailProperties` 省略 `TNP_RECTSOURCE`
/// 时，DWM 会沿用上一次（或注册时）的源矩形；若签名漏掉尺寸，全屏↔窗口往返后目标
/// 矩形虽已更新，源矩形仍停留在旧尺寸，画面会被缩到窗口左上角（WPE 壁纸重影/只显示
/// 2/3 的回归）。`follow_loop` 下发时已显式带源矩形 `(0, 0, w, h)`，这里再保证尺寸
/// 变化一定触发重新下发。
#[derive(Default)]
struct ThumbnailCache {
    destination: Option<(i32, i32, i32, i32)>,
    size: Option<(i32, i32)>,
    opacity: Option<u8>,
}

impl ThumbnailCache {
    fn needs_update(
        &self,
        destination: (i32, i32, i32, i32),
        width: i32,
        height: i32,
        opacity: u8,
    ) -> bool {
        self.destination != Some(destination)
            || self.size != Some((width, height))
            || self.opacity != Some(opacity)
    }

    fn remember(
        &mut self,
        destination: (i32, i32, i32, i32),
        width: i32,
        height: i32,
        opacity: u8,
    ) {
        self.destination = Some(destination);
        self.size = Some((width, height));
        self.opacity = Some(opacity);
    }

    fn clear(&mut self) {
        self.destination = None;
        self.size = None;
        self.opacity = None;
    }
}

fn follow_loop(inner: &Inner, host: isize, source: isize, surface: HWND, thumbnail: Thumbnail) {
    let host_hwnd = raw_hwnd(host);
    let source_hwnd = raw_hwnd(source);
    let mut park_source: bool;
    let mut last_rect: Option<Rect> = None;
    let mut shown = true;
    let mut parked = false;
    let mut ticks: u64 = 0u64;
    let mut last_radius: u32 = u32::MAX;
    let mut thumbnail_cache = ThumbnailCache::default();
    loop {
        pump_messages();
        if inner.stop.load(Ordering::SeqCst) {
            break;
        }
        unsafe {
            if !IsWindow(Some(host_hwnd)).as_bool() {
                break;
            }
        }
        let Some(rect) = window_rect(host) else {
            break;
        };
        let size_changed = last_rect != Some(rect);
        let minimized = unsafe { IsIconic(host_hwnd).as_bool() };
        let host_visible = unsafe { IsWindowVisible(host_hwnd).as_bool() };
        let want_visible = inner.visible.load(Ordering::SeqCst) && !minimized && host_visible;
        park_source = inner.park_source.load(Ordering::SeqCst);
        let visual = inner.visual();
        let opacity = visual.opacity_u8();
        let destination = visual.destination(rect.width(), rect.height());
        let width = rect.width();
        let height = rect.height();
        let flags = windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS;
        let mut updated = false;
        if want_visible {
            if size_changed {
                unsafe {
                    let _ = SetWindowPos(
                        surface,
                        Some(host_hwnd),
                        rect.left,
                        rect.top,
                        width,
                        height,
                        flags(surface_move_flags()),
                    );
                }
            } else if ticks.is_multiple_of(ZORDER_REASSERT_TICKS) {
                // 宿主没动，但 WE 可能把自己抬起来；定期重新压回宿主后面。
                unsafe {
                    let _ = SetWindowPos(
                        surface,
                        Some(host_hwnd),
                        0,
                        0,
                        0,
                        0,
                        flags(surface_zorder_flags()),
                    );
                }
            }
            if park_source {
                // 捕获渲染：源窗口留在屏幕外并按宿主尺寸重排，WE 在离屏窗口里按新尺寸
                // 重渲染，抓帧拿到的就是原生分辨率（不随窗口变化拉伸糊掉）。
                if size_changed || parked || ticks.is_multiple_of(ZORDER_REASSERT_TICKS) {
                    let _ = park_source_window_sized(source, width, height);
                }
            } else if size_changed || parked || ticks.is_multiple_of(ZORDER_REASSERT_TICKS) {
                // DWM 模式：源窗口跟着宿主矩形和尺寸走（Electron `FollowHost` 同款），
                // 缩略图按 1:1 裁出来，不放大不裁切；源窗口压在 surface 下方不可见。
                // 先移源窗口再更新缩略图（同 Electron 的 FollowHost 顺序），避免源窗口
                // 还是旧尺寸时下发新的目标矩形。
                unsafe {
                    let _ = SetWindowPos(
                        source_hwnd,
                        Some(surface),
                        rect.left,
                        rect.top,
                        width,
                        height,
                        flags(source_move_flags()),
                    );
                }
            }
            let updated_now = if thumbnail_cache.needs_update(destination, width, height, opacity) {
                let ok = thumbnail.update(
                    Some(destination),
                    Some((0, 0, width, height)),
                    Some(opacity),
                    Some(true),
                );
                if ok {
                    thumbnail_cache.remember(destination, width, height, opacity);
                }
                ok
            } else {
                // 属性未变：跳过 DWM 调用，视为本 tick 更新成功（不触发 mark_failed）。
                true
            };
            updated = updated_now;
            if parked != park_source {
                inner.set_source_parked(park_source);
                parked = park_source;
            }
            if !shown {
                unsafe {
                    let _ = ShowWindow(surface, SW_SHOWNOACTIVATE);
                }
                shown = true;
            }
            inner.set_frame(rect, destination, opacity, true, ticks + 1);
        } else {
            if shown {
                let _ = thumbnail.hide();
                // 隐藏期间不保留 thumbnail 属性缓存；下次显示第一帧必须重新 update。
                thumbnail_cache.clear();
                unsafe {
                    let _ = ShowWindow(surface, SW_HIDE);
                }
                shown = false;
            }
            if !parked || ticks.is_multiple_of(ZORDER_REASSERT_TICKS) {
                // 隐藏/最小化时也停泊（并同步尺寸），防止 WE 窗口本体留在桌面上。
                if park_source {
                    let _ = park_source_window_sized(source, width, height);
                } else {
                    let _ = park_source_window(source);
                }
                if !parked {
                    inner.set_source_parked(true);
                    parked = true;
                }
            }
            inner.set_frame(rect, destination, opacity, false, ticks + 1);
        }
        // 圆角裁切：窗口尺寸变了或者半径变了才重设 region（SetWindowRgn 会触发重绘）。
        // 顺序放在 SetWindowPos 之后，region 用的是最新窗口尺寸。
        // **两种可见性都要做**：捕获渲染（want_visible=false、源窗口停泊在屏外）时仍在
        // 抓源窗口内容，region 若不跟随新尺寸，全屏/缩放后源窗口会被旧尺寸的圆角 region
        // 裁掉，抓到的帧只剩左上角一块（表现为捕获渲染全屏后画面缩在角落）。
        let radius = inner.corner_radius.load(Ordering::SeqCst);
        if size_changed || radius != last_radius {
            let surface_ok = apply_corner_region(surface, width, height, radius);
            // Electron 版对源窗口也裁圆角（DwmSurfaceHost.ApplyCornerRegion(sourceWindow,…)）：
            // DWM 缩略图按源窗口内容合成，只裁 surface 时方形壁纸会从宿主圆角外漏出来；
            // 捕获渲染时帧本身也带同半径圆角，页面 `<img>` 的圆角裁切与之一致。
            let _ = apply_corner_region(raw_hwnd(source), width, height, radius);
            if surface_ok {
                last_radius = radius;
                inner.set_corner_applied(radius);
            }
        }
        if !updated {
            inner.mark_failed("DwmUpdateThumbnailProperties failed");
        }
        last_rect = Some(rect);
        ticks = ticks.wrapping_add(1);
        thread::sleep(if size_changed {
            FOLLOW_ACTIVE_INTERVAL
        } else {
            FOLLOW_IDLE_INTERVAL
        });
    }
    if shown {
        let _ = thumbnail.hide();
        unsafe {
            let _ = ShowWindow(surface, SW_HIDE);
        }
    }
}

/// 把 surface 窗口裁成圆角矩形（单位物理像素，0 = 直角）。`SetWindowRgn` 成功后会接管
/// region 所有权，失败时自己删掉。返回是否真的应用成功；失败只影响观感，不影响缩略图。
fn apply_corner_region(hwnd: HWND, width: i32, height: i32, radius: u32) -> bool {
    unsafe {
        if radius == 0 {
            return SetWindowRgn(hwnd, None, true) != 0;
        }
        let diameter = corner_diameter(radius, width, height);
        if diameter <= 0 {
            return SetWindowRgn(hwnd, None, true) != 0;
        }
        let region_width = width.max(1) + 1;
        let region_height = height.max(1) + 1;
        let region = CreateRoundRectRgn(0, 0, region_width, region_height, diameter, diameter);
        if region.is_invalid() {
            return false;
        }
        if SetWindowRgn(hwnd, Some(region), true) == 0 {
            let _ = DeleteObject(HGDIOBJ(region.0));
            return false;
        }
        // SetWindowRgn 成功后 region 归系统所有，不能再 DeleteObject。
        true
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ex_style_has_layered_keyed_transparent_flags() {
        let style = surface_ex_style();
        assert_eq!(style & WS_EX_LAYERED.0, WS_EX_LAYERED.0);
        assert_eq!(style & WS_EX_TOOLWINDOW.0, WS_EX_TOOLWINDOW.0);
        assert_eq!(style & WS_EX_NOACTIVATE.0, WS_EX_NOACTIVATE.0);
        assert_eq!(style & WS_EX_TRANSPARENT.0, WS_EX_TRANSPARENT.0);
        // 不能带 APPWINDOW（否则进任务栏），也不能是输入法/无重定向样式。
        assert_eq!(style & 0x0004_0000, 0); // WS_EX_APPWINDOW
        assert_eq!(style & 0x0000_0001, 0); // WS_EX_DLGMODALFRAME
        assert_eq!(surface_window_style() & WS_POPUP.0, WS_POPUP.0);
        assert_eq!(surface_window_style() & 0x8000_0000, 0x8000_0000); // WS_POPUP
    }

    #[test]
    fn scene_source_style_hides_taskbar_button_but_keeps_other_bits() {
        // 引擎源窗口默认 exstyle 实测是 0：应补 TOOLWINDOW。
        let styled = scene_source_ex_style(0) as u32;
        assert_eq!(styled & WS_EX_TOOLWINDOW.0, WS_EX_TOOLWINDOW.0);
        assert_eq!(styled & WS_EX_APPWINDOW.0, 0);
        // 不碰其它位（例如引擎自己可能带的 WS_EX_TOPMOST/LAYERED 等）。
        let existing: isize = (0x0000_0008 | 0x0000_0100 | 0x0004_0000) as isize; // TOPMOST|WINDOWEDGE|APPWINDOW
        let kept = scene_source_ex_style(existing) as u32;
        assert_eq!(kept & 0x0000_0008, 0x0000_0008);
        assert_eq!(kept & 0x0000_0100, 0x0000_0100);
        assert_eq!(kept & WS_EX_APPWINDOW.0, 0);
        assert_eq!(kept & WS_EX_TOOLWINDOW.0, WS_EX_TOOLWINDOW.0);
    }

    #[test]
    fn placement_flags_keep_zorder_and_resize_semantics() {
        let move_flags = surface_move_flags();
        assert_eq!(move_flags & 0x0000_0004, 0); // SWP_NOZORDER 必须不设 → hWndInsertAfter 生效
        assert_ne!(move_flags & 0x0000_0010, 0); // SWP_NOACTIVATE
        assert_ne!(move_flags & 0x0000_0400, 0); // SWP_NOSENDCHANGING
        assert_eq!(move_flags & 0x0000_0001, 0); // 允许改尺寸
        assert_eq!(move_flags & 0x0000_0002, 0); // 允许移动

        let zorder_flags = surface_zorder_flags();
        assert_ne!(zorder_flags & 0x0000_0001, 0); // NOSIZE
        assert_ne!(zorder_flags & 0x0000_0002, 0); // NOMOVE
        assert_ne!(zorder_flags & 0x0000_0010, 0); // NOACTIVATE

        let source_flags = source_move_flags();
        assert_ne!(source_flags & 0x0000_0400, 0); // NOSENDCHANGING
        assert_ne!(source_flags & 0x0000_0200, 0); // NOOWNERZORDER
    }

    #[test]
    fn parked_source_keeps_size_and_hides_off_screen() {
        // 停泊只移位置：SWP_NOSIZE 必须不设，否则源窗保持启动尺寸，全屏/小窗后 DWM 缩略图只能拉伸。
        let flags = park_sized_move_flags();
        assert_eq!(flags & 0x0000_0001, 0); // SWP_NOSIZE 不设
        assert_eq!(flags & 0x0000_0002, 0); // SWP_NOMOVE 不设
        assert_eq!(flags & 0x0000_0004, 0); // SWP_NOZORDER 不设（停泊窗也要压到底）
        assert_ne!(flags & 0x0000_0010, 0); // SWP_NOACTIVATE
        let pos = parked_position(0, 0, 1920, 1080);
        assert_eq!((pos.0, pos.1), (1919, 1079));
        // 负起点/零尺寸按至少 1px 处理，不越过桌面边界。
        assert_eq!(parked_position(-1920, -1080, 1920, 1080), (-1, -1));
        assert_eq!(parked_position(0, 0, 0, 0), (0, 0));
    }

    #[test]
    fn rect_normalizes_and_never_has_zero_size() {
        let rect = Rect::from_size(10, 20, 800, 600);
        assert_eq!(rect, Rect::new(10, 20, 810, 620));
        assert_eq!(rect.width(), 800);
        assert_eq!(rect.height(), 600);
        // 退化矩形（GetWindowRect 在最小化时可能给出奇怪值）至少保证 1px。
        let degenerate = Rect::new(5, 5, 5, 5);
        assert_eq!(degenerate.width(), 1);
        assert_eq!(degenerate.height(), 1);
        // 负数宽高（右<左）也不能返回负尺寸。
        let inverted = Rect::new(100, 100, 40, 30);
        assert_eq!(inverted.width(), 1);
        assert_eq!(inverted.height(), 1);
    }

    #[test]
    fn default_visual_maps_thumbnail_exactly_onto_window() {
        let visual = Visual::default();
        assert_eq!(visual.destination(1280, 800), (0, 0, 1280, 800));
        assert_eq!(visual.opacity_u8(), 255);
    }

    #[test]
    fn zoom_centers_and_clamps_scale() {
        let visual = Visual {
            scale: 1.6,
            ..Visual::default()
        };
        let (left, top, right, bottom) = visual.destination(1000, 500);
        assert_eq!(right - left, 1600);
        assert_eq!(bottom - top, 800);
        assert_eq!((left, top), (-300, -150));

        // 超过上限/非有限值都夹回 1.0-1.6。
        let too_big = Visual {
            scale: 9.0,
            ..Visual::default()
        };
        assert_eq!(too_big.clamped().scale, 1.6);
        let nan = Visual {
            scale: f64::NAN,
            opacity: f64::NAN,
            position_x: f64::INFINITY,
            position_y: f64::NEG_INFINITY,
        };
        let clamped = nan.clamped();
        assert_eq!(clamped.scale, 1.0);
        assert_eq!(clamped.opacity, 1.0);
        assert_eq!(clamped.position_x, 0.0);
        assert_eq!(clamped.position_y, 0.0);
    }

    #[test]
    fn pan_shifts_destination_and_keeps_overscan() {
        let visual = Visual {
            position_x: 0.5,
            position_y: -0.5,
            ..Visual::default()
        };
        let (left, top, right, bottom) = visual.destination(1000, 500);
        // overscan = 1 + 0.5*0.18 = 1.09 → dest 1090x545，travel=(45,22.5)
        assert_eq!(right - left, 1090);
        assert_eq!(bottom - top, 545);
        // left = -45 + round(45*0.5) = -22；top = -22.5 + round(22.5*-0.5) = -33
        assert_eq!(left, -22);
        assert_eq!(top, -33);
    }

    #[test]
    fn opacity_clamps_to_dwm_range() {
        assert_eq!(
            Visual {
                opacity: 0.0,
                ..Visual::default()
            }
            .opacity_u8(),
            38
        );
        assert_eq!(
            Visual {
                opacity: 0.15,
                ..Visual::default()
            }
            .opacity_u8(),
            38
        );
        assert_eq!(
            Visual {
                opacity: 0.5,
                ..Visual::default()
            }
            .opacity_u8(),
            128
        );
        assert_eq!(Visual::default().opacity_u8(), 255);
    }

    #[test]
    fn composition_probe_never_panics() {
        // 无 DWM / 无桌面会话的 CI 上应返回 false 而不是崩。
        let _ = composition_available();
    }

    /// 真机 smoke（默认忽略）：在交互式桌面会话里跑，验证 CreateWindowExW +
    /// SetLayeredWindowAttributes + DwmRegisterThumbnail + 跟随线程 + 清理。
    /// `cargo test -p mineradio-native real_machine_surface_smoke -- --ignored --nocapture`
    ///
    /// 注意：DWM 不接受 `GetDesktopWindow()` 作为缩略图源（返回 `0x80070057 E_INVALIDARG`），
    /// 所以这里自建一个可见的顶层源窗口来模拟 Wallpaper Engine 的顶层场景窗口。
    #[test]
    #[ignore = "需要交互式 Windows 桌面会话（真实 DWM 合成）"]
    fn real_machine_surface_smoke() {
        // 宿主/源窗口必须由「自己会泵消息」的线程创建：合成线程会同步
        // SetWindowPos(source/host)，跨线程窗口消息一旦没人泵就会死锁。
        // 真机上宿主是 Tauri 主线程窗口、源是 wallpaper64.exe 自己的窗口，都会泵消息。
        let (windows_tx, windows_rx) = mpsc::channel::<(isize, isize)>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let ui_thread = thread::Builder::new()
            .name("mineradio-wpe-smoke-ui".to_string())
            .spawn(move || {
                let hinstance = module_handle().expect("GetModuleHandleW");
                ensure_window_class(hinstance).expect("RegisterClassW");
                let class_name = wide(SURFACE_CLASS_NAME);
                let host_name = wide("Mineradio WPE smoke host");
                let source_name = wide("Mineradio WPE smoke source");
                let make = |name: &[u16], x: i32, y: i32, width: i32, height: i32| unsafe {
                    CreateWindowExW(
                        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(
                            WS_EX_TOOLWINDOW.0,
                        ),
                        PCWSTR(class_name.as_ptr()),
                        PCWSTR(name.as_ptr()),
                        windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                            WS_POPUP.0 | 0x1000_0000, // WS_VISIBLE
                        ),
                        x,
                        y,
                        width,
                        height,
                        None,
                        None,
                        Some(hinstance),
                        None,
                    )
                    .expect("CreateWindowExW(smoke window)")
                };
                let host = make(&host_name, 200, 200, 800, 600);
                let source = make(&source_name, 120, 120, 640, 360);
                unsafe {
                    let _ = ShowWindow(host, SW_SHOWNOACTIVATE);
                    let _ = ShowWindow(source, SW_SHOWNOACTIVATE);
                }
                let _ = windows_tx.send((host.0 as isize, source.0 as isize));
                loop {
                    pump_messages();
                    if stop_rx.try_recv().is_ok() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                unsafe {
                    let _ = DestroyWindow(source);
                    let _ = DestroyWindow(host);
                }
            })
            .expect("smoke ui thread");
        let (host_raw, source_raw) = windows_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("smoke 窗口线程没有就绪");

        let surface = WpeSurface::create(host_raw, source_raw).expect("真机创建 DWM 合成层失败");
        let info = surface.info();
        assert!(surface.is_ready());
        assert_ne!(info.hwnd, 0);
        assert!(
            info.register_result.contains("S_OK"),
            "{}",
            info.register_result
        );
        assert_eq!(info.host_hwnd, host_raw);
        assert_eq!(info.source_hwnd, source_raw);
        thread::sleep(Duration::from_millis(250));
        let followed = surface.info();
        assert!(followed.follow_ticks > 0);
        assert!(followed.visible);
        assert_eq!(followed.width, 800);
        assert_eq!(followed.height, 600);
        surface.destroy();
        assert!(!surface.is_ready());
        assert_eq!(surface.hwnd(), 0);
        let _ = stop_tx.send(());
        let _ = ui_thread.join();
    }

    #[test]
    fn corner_diameter_doubles_radius_and_clamps_to_window() {
        assert_eq!(corner_diameter(0, 1280, 800), 0);
        assert_eq!(corner_diameter(20, 1280, 800), 40);
        assert_eq!(corner_diameter(999, 1280, 800), 800); // 512 上限 ×2 后再被短边夹住
        assert_eq!(corner_diameter(40, 30, 800), 30); // 短边夹住
        assert_eq!(corner_diameter(40, 1280, 10), 10);
        assert_eq!(corner_diameter(40, -5, 0), 1);
    }

    #[test]
    fn corner_radius_setter_clamps_and_reports() {
        // set_corner_radius 只改原子变量；真实 region 需要窗口，这里只验钳位与回读。
        let inner = Arc::new(Inner {
            hwnd: AtomicIsize::new(0),
            ready: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            visible: AtomicBool::new(true),
            corner_radius: AtomicU32::new(0),
            park_source: AtomicBool::new(true),
            visual: Mutex::new(Visual::default()),
            info: Mutex::new(SurfaceInfo::default()),
        });
        let surface = WpeSurface {
            inner,
            thread: Mutex::new(None),
        };
        surface.set_corner_radius(34);
        assert_eq!(surface.corner_radius(), 34);
        surface.set_corner_radius(999);
        assert_eq!(surface.corner_radius(), MAX_CORNER_RADIUS);
        surface.set_corner_radius(0);
        assert_eq!(surface.corner_radius(), 0);
    }

    #[test]
    fn parked_position_sits_outside_virtual_desktop() {
        assert_eq!(parked_position(0, 0, 1920, 1080), (1919, 1079));
        assert_eq!(parked_position(-1920, 0, 3840, 1080), (1919, 1079));
        assert_eq!(parked_position(0, 0, 0, 0), (0, 0));
    }

    #[test]
    fn park_move_flags_keep_size_and_zorder() {
        use windows::Win32::UI::WindowsAndMessaging::{SWP_NOSIZE as WANT_NOSIZE, SWP_NOZORDER};
        let flags = park_move_flags();
        assert_ne!(flags & WANT_NOSIZE.0, 0);
        assert_eq!(flags & SWP_NOZORDER.0, 0);
    }

    #[test]
    fn thumbnail_cache_invalidates_when_source_window_resizes() {
        let mut cache = ThumbnailCache::default();
        // 首次必然下发。
        assert!(cache.needs_update((0, 0, 1920, 1080), 1920, 1080, 255));
        cache.remember((0, 0, 1920, 1080), 1920, 1080, 255);
        // 同一参数重复 tick 不调 DWM（空闲时零调用）。
        assert!(!cache.needs_update((0, 0, 1920, 1080), 1920, 1080, 255));
        // 回归：全屏 1920x1080 退出到窗口 1280x800。即使目标矩形恰好碰巧相同，
        // 源窗口尺寸变化也必须重新下发，否则 DWM 沿用旧的 1920x1080 源矩形，
        // 缩略图会把画面缩到窗口左上角（WPE 壁纸重影 / 只显示 2/3）。
        assert!(cache.needs_update((0, 0, 1920, 1080), 1280, 800, 255));
        cache.remember((0, 0, 1280, 800), 1280, 800, 255);
        assert!(!cache.needs_update((0, 0, 1280, 800), 1280, 800, 255));
        // 窗口移动或视觉平移改变目标矩形：要更新。
        assert!(cache.needs_update((10, 20, 1290, 820), 1280, 800, 255));
        cache.remember((0, 0, 1280, 800), 1280, 800, 255);
        // 透明度变化：要更新。
        assert!(cache.needs_update((0, 0, 1280, 800), 1280, 800, 200));
        // 隐藏后清空缓存：重新显示的第一帧必定重新下发。
        cache.clear();
        assert!(cache.needs_update((0, 0, 1280, 800), 1280, 800, 255));
    }
}
