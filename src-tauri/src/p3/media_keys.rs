//! P3-3 系统媒体键 + 任务栏缩略图按钮（移植 Electron `desktop/main.js` 的
//! `configureMineradioMediaKeys` / `unregisterMineradioMediaKeys` / `updateThumbarButtons` /
//! `bindThumbarInteractions`）。
//!
//! ## 媒体键：由渲染层 `navigator.mediaSession`（WebView2 → SMTC）处理
//!
//! Electron 版用 `globalShortcut.register('MediaPlayPause' | 'MediaPreviousTrack' |
//! 'MediaNextTrack')`。Tauri 版渲染层已有完整的 Media Session 集成
//! （`public/js/modules/05-playback/19-media-session.js`：metadata / playbackState /
//! positionState / 7 个 action handler），WebView2 会把硬件媒体键（以及任务栏播放条、
//! 锁屏媒体控件）投递给**正在播放音频的页面**的 media session → Windows SMTC。因此这里
//! **默认不再用 `RegisterHotKey` 注册媒体键**：Windows 对多媒体键的优先投递对象就是
//! SMTC 活动会话，`RegisterHotKey(VK_MEDIA_*)` 在已有 SMTC 会话时经常注册失败或抢不到
//! 按键；就算注册成功也会和 SMTC 的自动处理重复触发（下一首跳两首）。`configure` 只记录
//! 渲染层的开关状态并返回 `mode: "smtc"` / `nativeRegistered: false`；真正的"清理/恢复"
//! 是渲染层 `setMediaSessionEnabled()` 清空 action handlers 与元数据（见 06-hotkeys.js）。
//! 如果真机验证发现 WebView2 没有把媒体键交给 SMTC，可改用 `p3_misc_configure_global_hotkeys`
//! 注册 `MediaPlayPause` 等 accelerator（Rust 解析器已支持 VK 0xB0-0xB3），但那需要
//! 真机确认不会双触发 —— 详见 `reports/media-keys.md` 风险一节。
//!
//! ## 任务栏缩略图按钮：Rust 原生 `ITaskbarList3`
//!
//! - `init()` 在主窗口 HWND 上通过 `SetWindowSubclass` 挂一个子类过程（与 DWM 的无边框
//!   子类不冲突，可叠加），截获 `WM_COMMAND` 且通知码为 `THBN_CLICKED`、控件 ID 为三个
//!   自定按钮 ID 的消息 → `emit_to("main", "mineradio-global-hotkey", { action })`，
//!   复用渲染层既有的全局热键事件监听（`06-hotkeys.js` 的 `bindHotkeySettings`），
//!   动作名与 Electron 版一致：`prevTrack` / `togglePlay` / `nextTrack`。
//! - 图标：按 Electron `makeThumbarIcon(kind)` 的 32×32 BGRA 形状（上一首 / 播放 / 暂停 /
//!   下一首）在纯 Rust 里生成 RT_ICON 位图（BITMAPINFOHEADER + BGRA 像素 + AND mask），
//!   再用 `CreateIconFromResourceEx` 变成 HICON；不新增任何依赖、不读外部资源文件。
//! - `set_thumbar_playing(playing)`（对应 Electron 通道 `mineradio-thumbar-playback`）
//!   用 `ThumbBarAddButtons` 首次添加三个按钮，之后用 `ThumbBarUpdateButtons` 只切换
//!   中间按钮的播放/暂停图标与提示文字。提示文字默认中文，可由前端传本地化 labels
//!   （`{prev, play, pause, next}`）。
//! - 主窗创建早于任务栏按钮可用，`init()` 起一个短命重试线程（最多 ~20s，每 250ms），
//!   失败/Explorer 重启后下一次 `set_thumbar_playing` 也会重新 `ThumbBarAddButtons`。
//! - `shutdown()` 在 `RunEvent::Exit` 调用：移除子类 + `DestroyIcon` 释放四个 HICON。
//!
//! 纯逻辑（图标生成、wParam 解析、提示文字处理）都有单测，不依赖桌面会话；
//! Win32 调用全部集中在 `native` 子模块里。
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// 任务栏缩略图按钮图标的标准边长（与 Electron `THUMBAR_ICON_SIZE = 32` 一致）。
pub const THUMBAR_ICON_SIZE: usize = 32;
/// 三个缩略图按钮的控件 ID（必须落在 `LOWORD(wParam)` 内，且不与主窗其它 `WM_COMMAND` 冲突）。
pub const THUMBAR_BUTTON_PREV: u32 = 0x4D50;
pub const THUMBAR_BUTTON_TOGGLE: u32 = 0x4D51;
pub const THUMBAR_BUTTON_NEXT: u32 = 0x4D52;
/// `SetWindowSubclass` 的 subclass id（`'MRK1'`）。
pub const THUMBAR_SUBCLASS_ID: usize = 0x4D52_4B31;
/// `THBN_CLICKED`（`HIWORD(wParam)`，winuser.h 里是 `THBN_CLICKED + 0x1800` 的按钮通知码）。
const THUMB_NOTIFY_CLICKED: u32 = 0x1800;
/// 媒体键实际由 WebView2 的 Media Session（SMTC）处理。
pub const MEDIA_KEYS_MODE: &str = "smtc";
/// 图标种类顺序：0 上一首、1 播放、2 暂停、3 下一首。
pub const ICON_KINDS: [&str; 4] = ["prev", "play", "pause", "next"];
/// 提示文字顺序同 `ICON_KINDS`，中文 fallback 与前端 `media_keys_thumbar_*` 一致。
pub const DEFAULT_TIPS: [&str; 4] = ["上一首", "播放", "暂停", "下一首"];
const TIP_UNITS: usize = 260; // THUMBBUTTON.szTip: [u16; 260]
const TIP_MAX_UNITS: usize = TIP_UNITS - 1; // 留 NUL 结尾
const RETRY_ATTEMPTS: u32 = 80;
const RETRY_INTERVAL_MS: u64 = 250;

// ===================================================================================
// A. 纯逻辑：图标
// ===================================================================================

/// 点是否落在三角形内（含边界；与 Electron `thumbarIconShapeInTriangle` 同一判定）。
fn point_in_triangle(px: f64, py: f64, a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> bool {
    let d1 = (px - b.0) * (a.1 - b.1) - (a.0 - b.0) * (py - b.1);
    let d2 = (px - c.0) * (b.1 - c.1) - (b.0 - c.0) * (py - c.1);
    let d3 = (px - a.0) * (c.1 - a.1) - (c.0 - a.0) * (py - a.1);
    let has_negative = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_positive = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_negative && has_positive)
}

/// 32 基准坐标系里某像素是否属于指定图标（逐点移植 Electron `thumbarShapeAlpha`）。
pub fn shape_alpha(kind: &str, x: i32, y: i32) -> bool {
    let in_rect = |x0: i32, x1: i32, y0: i32, y1: i32| x >= x0 && x <= x1 && y >= y0 && y <= y1;
    let px = f64::from(x) + 0.5;
    let py = f64::from(y) + 0.5;
    match kind {
        // ◀◀：左竖条 + 两个向左的三角
        "prev" => {
            in_rect(6, 8, 6, 26)
                || point_in_triangle(px, py, (26.0, 6.0), (11.0, 16.0), (26.0, 26.0))
                || point_in_triangle(px, py, (15.0, 6.0), (2.0, 16.0), (15.0, 26.0))
        }
        // ▶▶：右竖条 + 两个向右的三角
        "next" => {
            in_rect(24, 26, 6, 26)
                || point_in_triangle(px, py, (6.0, 6.0), (21.0, 16.0), (6.0, 26.0))
                || point_in_triangle(px, py, (17.0, 6.0), (30.0, 16.0), (17.0, 26.0))
        }
        // ▶
        "play" => point_in_triangle(px, py, (11.0, 6.0), (26.0, 16.0), (11.0, 26.0)),
        // ❚❚
        "pause" => in_rect(10, 14, 6, 26) || in_rect(18, 22, 6, 26),
        _ => false,
    }
}

/// 目标尺寸下某像素是否属于图标。非 32 尺寸用最近邻采样 32×32 基准图形（taskbar 的
/// 按钮图标推荐为 `SM_CXSMICON`，高 DPI 时是 20/24/32）。
fn shape_alpha_scaled(kind: &str, x: i32, y: i32, size: usize) -> bool {
    if size == THUMBAR_ICON_SIZE {
        return shape_alpha(kind, x, y);
    }
    let s = size as i32;
    let base = THUMBAR_ICON_SIZE as i32;
    let bx = ((2 * x + 1) * base / (2 * s)).clamp(0, base - 1);
    let by = ((2 * y + 1) * base / (2 * s)).clamp(0, base - 1);
    shape_alpha(kind, bx, by)
}

fn push_u16(buf: &mut Vec<u8>, value: u16) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_i32(buf: &mut Vec<u8>, value: i32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

/// RT_ICON 资源字节数（32×32 基准）。
pub fn icon_resource_len(size: usize) -> usize {
    let xor_bytes = size * size * 4;
    let and_stride = size.div_ceil(32) * 4; // 1bpp 行按 4 字节对齐
    40 + xor_bytes + and_stride * size
}

/// 生成 `CreateIconFromResourceEx` 可直接消费的 RT_ICON 数据（不含 ICO 文件头）：
/// `BITMAPINFOHEADER`（biHeight 为 XOR+AND 两倍高、32bpp BI_RGB）+ 自底向上的 BGRA
/// 像素（形状内白色不透明、其余全透明）+ 自底向上的 1bpp AND mask（透明位为 1）。
pub fn make_icon_resource_sized(kind: &str, size: usize) -> Vec<u8> {
    let size = size.max(1);
    let and_stride = size.div_ceil(32) * 4;
    let mut buf = Vec::with_capacity(icon_resource_len(size));
    // BITMAPINFOHEADER
    push_u32(&mut buf, 40); // biSize
    push_i32(&mut buf, size as i32); // biWidth
    push_i32(&mut buf, (size * 2) as i32); // biHeight（XOR + AND）
    push_u16(&mut buf, 1); // biPlanes
    push_u16(&mut buf, 32); // biBitCount
    push_u32(&mut buf, 0); // biCompression = BI_RGB
    push_u32(&mut buf, (size * size * 4) as u32); // biSizeImage
    push_i32(&mut buf, 0); // biXPelsPerMeter
    push_i32(&mut buf, 0); // biYPelsPerMeter
    push_u32(&mut buf, 0); // biClrUsed
    push_u32(&mut buf, 0); // biClrImportant

    // XOR 位图：自底向上、BGRA、非预乘（形状处 A=255 时两等价，透明处全 0）
    let mut opaque_rows = vec![vec![false; size]; size];
    for y in (0..size).rev() {
        for (x, cell) in opaque_rows[y].iter_mut().enumerate() {
            let opaque = shape_alpha_scaled(kind, x as i32, y as i32, size);
            *cell = opaque;
            if opaque {
                buf.extend_from_slice(&[255, 255, 255, 255]); // B,G,R,A
            } else {
                buf.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    // AND mask：自底向上、1bpp、行按 4 字节对齐；1 = 透明（保留桌面），0 = 用 XOR 像素
    for y in (0..size).rev() {
        let mut row = vec![0u8; and_stride];
        for x in 0..size {
            if !opaque_rows[y][x] {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        buf.extend_from_slice(&row);
    }
    debug_assert_eq!(buf.len(), icon_resource_len(size));
    buf
}

/// 32×32 基准 RT_ICON 数据（单测与默认路径用）。
#[cfg(test)]
pub fn make_icon_resource(kind: &str) -> Vec<u8> {
    make_icon_resource_sized(kind, THUMBAR_ICON_SIZE)
}

// ===================================================================================
// B. 纯逻辑：按钮点击 → 热键动作、提示文字
// ===================================================================================

/// 任务栏缩略图按钮点击映射出的热键动作（与 Electron `clickThumbarButton` 一致）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbarAction {
    Previous,
    TogglePlay,
    Next,
}

impl ThumbarAction {
    pub fn button_id(self) -> u32 {
        match self {
            Self::Previous => THUMBAR_BUTTON_PREV,
            Self::TogglePlay => THUMBAR_BUTTON_TOGGLE,
            Self::Next => THUMBAR_BUTTON_NEXT,
        }
    }

    pub fn from_button_id(id: u32) -> Option<Self> {
        match id {
            THUMBAR_BUTTON_PREV => Some(Self::Previous),
            THUMBAR_BUTTON_TOGGLE => Some(Self::TogglePlay),
            THUMBAR_BUTTON_NEXT => Some(Self::Next),
            _ => None,
        }
    }

    /// 发给渲染层的动作名：`mineradio-global-hotkey` 的 `{ action }`。
    pub fn hotkey_action(self) -> &'static str {
        match self {
            Self::Previous => "prevTrack",
            Self::TogglePlay => "togglePlay",
            Self::Next => "nextTrack",
        }
    }

    /// 从 `WM_COMMAND` 的 `wParam` 解析：`HIWORD` 必须是 `THBN_CLICKED`，`LOWORD` 是按钮 ID。
    pub fn from_wparam(wparam: usize) -> Option<Self> {
        let notify = ((wparam >> 16) & 0xFFFF) as u32;
        if notify != THUMB_NOTIFY_CLICKED {
            return None;
        }
        let id = (wparam & 0xFFFF) as u32;
        Self::from_button_id(id)
    }
}

/// 把提示文字编码为 `szTip: [u16; 260]`：去控制字符、按 UTF-16 码元截断到 259 并 NUL 结尾，
/// 不会把一个代理对切成两半。
pub fn encode_tip(text: &str) -> [u16; TIP_UNITS] {
    let mut units: Vec<u16> = Vec::new();
    for ch in text.chars() {
        if ch.is_control() {
            continue;
        }
        let mut encoded = [0u16; 2];
        let slice = ch.encode_utf16(&mut encoded);
        if units.len() + slice.len() > TIP_MAX_UNITS {
            break;
        }
        units.extend_from_slice(slice);
    }
    let mut out = [0u16; TIP_UNITS];
    out[..units.len()].copy_from_slice(&units);
    out
}

/// 规范化单个提示文字：去首尾空白与控制字符；空串/纯空白返回 `None`（保留默认文案）。
pub fn sanitize_tip_text(text: &str) -> Option<String> {
    let cleaned: String = text
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut units = 0usize;
    for ch in cleaned.chars() {
        let len = ch.len_utf16();
        if units + len > TIP_MAX_UNITS {
            break;
        }
        out.push(ch);
        units += len;
    }
    if out.trim().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 用前端传入的 labels（`{prev, play, pause, next}`）更新提示文字；返回是否有变化。
/// 缺失/非法字段保留旧值。
pub fn apply_tip_labels(tips: &mut [String; 4], labels: &Value) -> bool {
    let Some(object) = labels.as_object() else {
        return false;
    };
    let mut changed = false;
    for (index, key) in ["prev", "play", "pause", "next"].iter().enumerate() {
        if let Some(text) = object.get(*key).and_then(Value::as_str) {
            if let Some(clean) = sanitize_tip_text(text) {
                if tips[index] != clean {
                    tips[index] = clean;
                    changed = true;
                }
            }
        }
    }
    changed
}

// ===================================================================================
// C. 运行时状态（跨平台纯状态，Win32 资源只是 isize 句柄）
// ===================================================================================

struct RuntimeState {
    /// 渲染层媒体键开关（仅记录；真正生效在 19-media-session.js 的 setMediaSessionEnabled）。
    enabled: bool,
    playing: bool,
    hwnd: isize,
    subclass_installed: bool,
    buttons_added: bool,
    attempts: u32,
    clicks: u64,
    icons: [isize; 4],
    tips: [String; 4],
    last_error: Option<String>,
}

impl RuntimeState {
    fn new() -> Self {
        Self {
            enabled: true,
            playing: false,
            hwnd: 0,
            subclass_installed: false,
            buttons_added: false,
            attempts: 0,
            clicks: 0,
            icons: [0; 4],
            tips: [
                DEFAULT_TIPS[0].to_string(),
                DEFAULT_TIPS[1].to_string(),
                DEFAULT_TIPS[2].to_string(),
                DEFAULT_TIPS[3].to_string(),
            ],
            last_error: None,
        }
    }
}

fn runtime() -> &'static Mutex<RuntimeState> {
    static RUNTIME: OnceLock<Mutex<RuntimeState>> = OnceLock::new();
    RUNTIME.get_or_init(|| Mutex::new(RuntimeState::new()))
}

fn lock_state() -> MutexGuard<'static, RuntimeState> {
    // 某个线程 panic 不应让后续热键/任务栏调用永久失效：毒化锁也继续取内部值。
    runtime()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `AppHandle` 单独存放：点击回调只读它，避免和运行时状态锁互相等待。
fn app_slot() -> &'static Mutex<Option<tauri::AppHandle>> {
    static APP: OnceLock<Mutex<Option<tauri::AppHandle>>> = OnceLock::new();
    APP.get_or_init(|| Mutex::new(None))
}

/// `shutdown()` 后置 true，阻止重试线程在退出过程中继续操作已销毁的 HWND。
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

// ===================================================================================
// D. Windows 原生实现（全部 Win32 调用集中在这里）
// ===================================================================================

#[cfg(windows)]
mod native {
    use super::*;
    use core::ffi::c_void;
    use windows::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, TaskbarList,
        THBF_ENABLED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON, THUMBBUTTONMASK,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, DestroyIcon, GetSystemMetrics, HICON, LR_DEFAULTCOLOR,
        SM_CXSMICON, WM_COMMAND,
    };

    fn hwnd_of(raw: isize) -> HWND {
        HWND(raw as *mut c_void)
    }

    /// `WM_COMMAND` 子类过程：只截获三个缩略图按钮的 `THBN_CLICKED`，其余交还默认子类链。
    unsafe extern "system" fn thumbar_subclass_proc(
        hwnd: HWND,
        umsg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uidsubclass: usize,
        _dwrefdata: usize,
    ) -> LRESULT {
        if umsg == WM_COMMAND {
            if let Some(action) = ThumbarAction::from_wparam(wparam.0) {
                super::on_thumbar_click(action);
                return LRESULT(0);
            }
        }
        unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
    }

    pub fn install_subclass(hwnd_raw: isize) -> Result<(), String> {
        let ok = unsafe {
            SetWindowSubclass(
                hwnd_of(hwnd_raw),
                Some(thumbar_subclass_proc),
                THUMBAR_SUBCLASS_ID,
                0,
            )
        };
        if ok.as_bool() {
            Ok(())
        } else {
            let code = unsafe { GetLastError() }.0;
            Err(format!("SetWindowSubclass failed (win32 error {code})"))
        }
    }

    pub fn remove_subclass(hwnd_raw: isize) {
        unsafe {
            let _ = RemoveWindowSubclass(
                hwnd_of(hwnd_raw),
                Some(thumbar_subclass_proc),
                THUMBAR_SUBCLASS_ID,
            );
        }
    }

    /// 按 `SM_CXSMICON`（高 DPI 自适应）生成 RT_ICON 数据并转成 HICON，返回句柄裸值。
    pub fn create_icon(kind: &str) -> Result<isize, String> {
        let metric = unsafe { GetSystemMetrics(SM_CXSMICON) };
        let size = if (16..=64).contains(&metric) {
            metric as usize
        } else {
            THUMBAR_ICON_SIZE
        };
        let data = super::make_icon_resource_sized(kind, size);
        let icon = unsafe {
            CreateIconFromResourceEx(
                &data,
                true,
                0x0003_0000,
                size as i32,
                size as i32,
                LR_DEFAULTCOLOR,
            )
        }
        .map_err(|error| format!("CreateIconFromResourceEx({kind}) failed: {error}"))?;
        let raw = icon.0 as isize;
        if raw == 0 {
            return Err(format!("CreateIconFromResourceEx({kind}) returned null"));
        }
        Ok(raw)
    }

    pub fn destroy_icon(raw: isize) {
        if raw != 0 {
            unsafe {
                let _ = DestroyIcon(HICON(raw as *mut c_void));
            }
        }
    }

    fn build_button(id: u32, icon: isize, tip: &str) -> THUMBBUTTON {
        THUMBBUTTON {
            dwMask: THUMBBUTTONMASK(THB_ICON.0 | THB_TOOLTIP.0 | THB_FLAGS.0),
            iId: id,
            iBitmap: 0,
            hIcon: HICON(icon as *mut c_void),
            szTip: super::encode_tip(tip),
            dwFlags: THBF_ENABLED,
        }
    }

    /// 创建 `ITaskbarList3` → `HrInit` → 添加或更新三个按钮。
    /// 每次调用自建 COM 对象并在当前线程配对 `CoInitializeEx/CoUninitialize`。
    pub fn apply_buttons(
        hwnd_raw: isize,
        playing: bool,
        icons: [isize; 4],
        tips: &[String; 4],
        update_only: bool,
    ) -> Result<(), String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // S_OK / S_FALSE 都需要配对 CoUninitialize；RPC_E_CHANGED_MODE 表示线程已以其它
        // 公寓模型初始化（如 Tauri 的 MTA 线程），无需也不能再 Uninitialize，但对象仍可创建。
        let initialized = hr.is_ok();
        let result = (|| -> Result<(), String> {
            let taskbar: ITaskbarList3 =
                unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_ALL) }
                    .map_err(|error| format!("CoCreateInstance(TaskbarList) failed: {error}"))?;
            unsafe { taskbar.HrInit() }
                .map_err(|error| format!("ITaskbarList3::HrInit failed: {error}"))?;
            let toggle_icon = if playing { icons[2] } else { icons[1] };
            let toggle_tip = if playing { &tips[2] } else { &tips[1] };
            let buttons = [
                build_button(ThumbarAction::Previous.button_id(), icons[0], &tips[0]),
                build_button(
                    ThumbarAction::TogglePlay.button_id(),
                    toggle_icon,
                    toggle_tip,
                ),
                build_button(ThumbarAction::Next.button_id(), icons[3], &tips[3]),
            ];
            let hwnd = hwnd_of(hwnd_raw);
            if update_only {
                unsafe { taskbar.ThumbBarUpdateButtons(hwnd, &buttons) }
                    .map_err(|error| format!("ThumbBarUpdateButtons failed: {error}"))
            } else {
                unsafe { taskbar.ThumbBarAddButtons(hwnd, &buttons) }
                    .map_err(|error| format!("ThumbBarAddButtons failed: {error}"))
            }
        })();
        if initialized {
            unsafe { CoUninitialize() };
        }
        result
    }

    /// 短命后台重试线程：主窗任务栏按钮在 setup 时往往还没建好，最多尝试 ~20s。
    pub fn spawn_retry_thread() {
        let _ = std::thread::Builder::new()
            .name("mineradio-thumbar-retry".to_string())
            .spawn(|| {
                for _ in 0..RETRY_ATTEMPTS {
                    std::thread::sleep(std::time::Duration::from_millis(RETRY_INTERVAL_MS));
                    if !super::background_add_needed() {
                        break;
                    }
                    if super::apply_thumbar_current() {
                        break;
                    }
                }
            });
    }
}

#[cfg(not(windows))]
mod native {
    pub fn install_subclass(_hwnd_raw: isize) -> Result<(), String> {
        Err("unsupported-platform".to_string())
    }
    pub fn remove_subclass(_hwnd_raw: isize) {}
    pub fn create_icon(_kind: &str) -> Result<isize, String> {
        Err("unsupported-platform".to_string())
    }
    pub fn destroy_icon(_raw: isize) {}
    pub fn apply_buttons(
        _hwnd_raw: isize,
        _playing: bool,
        _icons: [isize; 4],
        _tips: &[String; 4],
        _update_only: bool,
    ) -> Result<(), String> {
        Err("unsupported-platform".to_string())
    }
    pub fn spawn_retry_thread() {}
}

// ===================================================================================
// E. 生命周期与共享动作
// ===================================================================================

/// 缩略图按钮被点击：计数 + 通过 `mineradio-global-hotkey` 事件通知渲染层
/// （与 `p3::misc` 的全局热键事件同名同形：`{ action }`）。
pub fn on_thumbar_click(action: ThumbarAction) {
    if let Ok(mut state) = runtime().lock() {
        state.clicks = state.clicks.saturating_add(1);
    }
    let app = app_slot().lock().ok().and_then(|slot| slot.clone());
    if let Some(app) = app {
        use tauri::Emitter;
        let _ = app.emit_to(
            "main",
            "mineradio-global-hotkey",
            json!({ "action": action.hotkey_action() }),
        );
    }
}

/// 把当前播放状态应用到任务栏按钮（更新或首次添加）。
/// 不持状态锁跨 Win32 调用，避免与窗口消息回调重入。
pub fn apply_thumbar_current() -> bool {
    let (hwnd, playing, icons, tips, was_added) = {
        let state = lock_state();
        if state.hwnd == 0 || !state.subclass_installed || state.icons[0] == 0 {
            return false;
        }
        (
            state.hwnd,
            state.playing,
            state.icons,
            state.tips.clone(),
            state.buttons_added,
        )
    };
    let result = native::apply_buttons(hwnd, playing, icons, &tips, was_added);
    let mut state = lock_state();
    state.attempts = state.attempts.saturating_add(1);
    match result {
        Ok(()) => {
            state.buttons_added = true;
            state.last_error = None;
            true
        }
        Err(error) => {
            // 更新失败（常见于 Explorer 重启 / 任务栏按钮失效）→ 下次重新 Add。
            if was_added {
                state.buttons_added = false;
            }
            state.last_error = Some(error);
            false
        }
    }
}

fn background_add_needed() -> bool {
    if SHUTTING_DOWN.load(Ordering::SeqCst) {
        return false;
    }
    let state = lock_state();
    state.hwnd != 0 && state.subclass_installed && !state.buttons_added && state.icons[0] != 0
}

/// 主窗创建后由 `main.rs` 调用一次（`raw_hwnd` 来自 `window.hwnd()`）。
///
/// 安装子类、创建 4 个 HICON、起任务栏按钮添加重试线程。返回是否初始化成功；
/// 失败只记录 `lastError`，不影响主流程启动。
pub fn init(app: &tauri::AppHandle, raw_hwnd: isize) -> bool {
    if raw_hwnd == 0 {
        return false;
    }
    {
        let state = lock_state();
        if state.hwnd != 0 {
            return false; // 已初始化
        }
    }
    SHUTTING_DOWN.store(false, Ordering::SeqCst);
    if let Ok(mut slot) = app_slot().lock() {
        *slot = Some(app.clone());
    }
    let mut icons = [0isize; 4];
    for (index, kind) in ICON_KINDS.iter().enumerate() {
        match native::create_icon(kind) {
            Ok(raw) => icons[index] = raw,
            Err(error) => {
                for raw in icons.iter().filter(|raw| **raw != 0) {
                    native::destroy_icon(*raw);
                }
                let mut state = lock_state();
                state.last_error = Some(error);
                return false;
            }
        }
    }
    if let Err(error) = native::install_subclass(raw_hwnd) {
        for raw in icons {
            native::destroy_icon(raw);
        }
        let mut state = lock_state();
        state.last_error = Some(error);
        return false;
    }
    {
        let mut state = lock_state();
        state.hwnd = raw_hwnd;
        state.subclass_installed = true;
        state.buttons_added = false;
        state.playing = false;
        state.icons = icons;
        state.attempts = 0;
        state.clicks = 0;
        state.last_error = None;
        state.tips = [
            DEFAULT_TIPS[0].to_string(),
            DEFAULT_TIPS[1].to_string(),
            DEFAULT_TIPS[2].to_string(),
            DEFAULT_TIPS[3].to_string(),
        ];
    }
    native::spawn_retry_thread();
    true
}

/// 退出清理（`RunEvent::Exit`）：移除子类、销毁四个 HICON、清空状态。
/// 媒体键由 SMTC 托管，没有需要 `UnregisterHotKey` 的原生注册。
pub fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
    let (hwnd, installed, icons) = {
        let mut state = lock_state();
        let hwnd = state.hwnd;
        let installed = state.subclass_installed;
        let icons = state.icons;
        state.hwnd = 0;
        state.subclass_installed = false;
        state.buttons_added = false;
        state.icons = [0; 4];
        state.playing = false;
        (hwnd, installed, icons)
    };
    if installed && hwnd != 0 {
        native::remove_subclass(hwnd);
    }
    for raw in icons {
        native::destroy_icon(raw);
    }
    if let Ok(mut slot) = app_slot().lock() {
        *slot = None;
    }
}

fn status_json() -> Value {
    let state = lock_state();
    json!({
        "enabled": state.enabled,
        "playing": state.playing,
        "mode": MEDIA_KEYS_MODE,
        "nativeRegistered": false,
        "registered": [],
        "subclassInstalled": state.subclass_installed,
        "buttonsAdded": state.buttons_added,
        "clicks": state.clicks,
        "attempts": state.attempts,
        "lastError": state.last_error,
        "tips": {
            "prev": state.tips[0],
            "play": state.tips[1],
            "pause": state.tips[2],
            "next": state.tips[3],
        },
    })
}

// ===================================================================================
// F. tauri commands（需在 main.rs generate_handler! 注册 + capabilities + build.rs）
// ===================================================================================

/// channel: `mineradio-media-keys-configure`（Electron `preload.js` 的
/// `configureMediaKeys(enabled)` → `ipcRenderer.invoke('mineradio-media-keys-configure')`）。
///
/// 只记录开关并报告媒体键由 SMTC 处理；不会调用 `RegisterHotKey`。渲染层收到后自行
/// `setMediaSessionEnabled(enabled)`（见 `06-hotkeys.js` 的 `registerMediaKeys`）。
#[tauri::command]
pub fn p3_media_keys_configure(enabled: Option<bool>) -> Value {
    let enabled = enabled.unwrap_or(true);
    {
        let mut state = lock_state();
        state.enabled = enabled;
    }
    // 故意不注册/反注册任何原生热键：Windows 媒体键由活动 SMTC 会话（WebView2 mediaSession）消费。
    json!({
        "ok": true,
        "enabled": enabled,
        "mode": MEDIA_KEYS_MODE,
        "nativeRegistered": false,
        "registered": [],
    })
}

/// channel: `mineradio-thumbar-playback`（Electron `ipcRenderer.send` → 主进程
/// `updateThumbarButtons(playing)`）。`playing` 为播放中（显示暂停图标）；`labels` 可选，
/// 为当前语言的四个提示文字 `{prev, play, pause, next}`。永不 panic：未初始化/失败时
/// 返回 `ok:false` 与 `error`，前端忽略即可。
#[tauri::command]
pub fn p3_media_keys_set_thumbar_playing(playing: Option<bool>, labels: Option<Value>) -> Value {
    let playing = playing.unwrap_or(false);
    {
        let mut state = lock_state();
        state.playing = playing;
        if let Some(labels) = labels.as_ref() {
            apply_tip_labels(&mut state.tips, labels);
        }
    }
    let before = lock_state();
    let initialized = before.hwnd != 0 && before.subclass_installed;
    drop(before);
    if !initialized {
        return json!({
            "ok": false,
            "playing": playing,
            "buttonsAdded": false,
            "error": "not-initialized",
        });
    }
    let ok = apply_thumbar_current();
    let state = lock_state();
    let mut value = json!({
        "ok": ok,
        "playing": playing,
        "buttonsAdded": state.buttons_added,
    });
    if !ok {
        if let Some(error) = state.last_error.as_ref() {
            value["error"] = json!(error);
        }
    }
    value
}

/// 诊断命令（Electron 没有对应通道）：报告媒体键模式、thumbar 子类/按钮状态、
/// 点击计数、最近错误、当前提示文字。供报告/真机验证排查。
#[tauri::command]
pub fn p3_media_keys_status() -> Value {
    status_json()
}

// ===================================================================================
// G. 单测（纯逻辑；不触碰 Win32 / 桌面会话）
// ===================================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_keys_icon_resource_layout_is_valid_rt_icon() {
        for kind in ICON_KINDS {
            let data = make_icon_resource(kind);
            assert_eq!(data.len(), 4264, "{kind}: 40 + 32*32*4 + 32*4");
            assert_eq!(icon_resource_len(32), 4264);
            let u32_at =
                |offset: usize| u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
            let i32_at =
                |offset: usize| i32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
            let u16_at =
                |offset: usize| u16::from_le_bytes(data[offset..offset + 2].try_into().unwrap());
            assert_eq!(u32_at(0), 40, "biSize");
            assert_eq!(i32_at(4), 32, "biWidth");
            assert_eq!(i32_at(8), 64, "biHeight = XOR + AND");
            assert_eq!(u16_at(12), 1, "biPlanes");
            assert_eq!(u16_at(14), 32, "biBitCount");
            assert_eq!(u32_at(16), 0, "BI_RGB");
            assert_eq!(u32_at(20), 32 * 32 * 4, "biSizeImage");
        }
    }

    #[test]
    fn media_keys_icon_shape_matches_electron_reference() {
        // 参考源码 32×32 形状的若干代表点
        assert!(shape_alpha("prev", 7, 6), "prev 左竖条");
        assert!(!shape_alpha("prev", 5, 6));
        assert!(shape_alpha("prev", 15, 16), "prev 左三角尖");
        assert!(!shape_alpha("prev", 1, 2));
        assert!(shape_alpha("next", 25, 6), "next 右竖条");
        assert!(shape_alpha("next", 21, 16), "next 右三角尖");
        assert!(shape_alpha("next", 23, 16), "next 右三角中段");
        assert!(!shape_alpha("next", 23, 8), "next 右三角上方空白");
        assert!(shape_alpha("play", 20, 16), "play 三角内部");
        assert!(!shape_alpha("play", 12, 5), "play 三角上方空白");
        assert!(!shape_alpha("play", 28, 16));
        assert!(shape_alpha("pause", 12, 6) && shape_alpha("pause", 20, 26));
        assert!(!shape_alpha("pause", 16, 16), "pause 两竖条之间为空");
        assert!(!shape_alpha("unknown", 16, 16));
    }

    #[test]
    fn media_keys_icon_pixels_and_mask_are_bottom_up() {
        let data = make_icon_resource("pause");
        // 像素区从 40 开始；第 0 行是图像最底部 y=31（空），最后一行是 y=0。
        let top_pixel_offset = 40 + 31 * 32 * 4; // 存储的最后一行 = 图像顶部 y=0
                                                 // y=0 时 pause 两个竖条都不在范围（y 从 6 开始）→ 透明
        assert_eq!(&data[top_pixel_offset..top_pixel_offset + 4], &[0, 0, 0, 0]);
        // 存储的第 6 行（y = 31-6 = 25）→ 图像 y=25，x=10..14 与 18..22 不透明
        let row25 = 40 + (31 - 25) * 32 * 4;
        assert_eq!(
            &data[row25 + 10 * 4..row25 + 10 * 4 + 4],
            &[255, 255, 255, 255]
        );
        assert_eq!(&data[row25 + 16 * 4..row25 + 16 * 4 + 4], &[0, 0, 0, 0]);
        // AND mask：32 行 × 4 字节，最后一行（存储底部 = y=31 空行）全为透明位 1
        let mask = &data[40 + 32 * 32 * 4..];
        assert_eq!(mask.len(), 128);
        let bottom_row = &mask[..4];
        assert_eq!(bottom_row, &[0xFF, 0xFF, 0xFF, 0xFF]);
        // y=16 行：x=16 透明 → 第 3 字节（x 16..23）最高位为 1
        let row16 = 40 + (31 - 16) * 32 * 4;
        // x=12 opaque, x=16 transparent
        assert_eq!(
            &data[row16 + 12 * 4..row16 + 12 * 4 + 4],
            &[255, 255, 255, 255]
        );
        let mask_y16 = &mask[(31 - 16) * 4..(31 - 16) * 4 + 4];
        // x=0..7 全透明 → byte0 全 1；x=8,9 透明(+bit7,bit6)、x=10..14 不透明、x=15 透明(bit0)
        assert_eq!(mask_y16[0], 0xFF, "x=0..7 透明");
        assert_eq!(mask_y16[1], 0b1100_0001, "x=8,9,15 透明；x=10..14 不透明");
        // x=16..23：仅 x=18..22 不透明 → bit7(x16),bit6(x17),bit0(x23) 为 1
        assert_eq!(mask_y16[2], 0b1100_0001, "x=16,17,23 透明；x=18..22 不透明");
        assert_eq!(mask_y16[3], 0xFF, "x=24..31 透明");
    }

    #[test]
    fn media_keys_icon_scaled_sizes_have_expected_layout() {
        for size in [16usize, 20, 24, 32, 48] {
            let data = make_icon_resource_sized("play", size);
            assert_eq!(data.len(), icon_resource_len(size), "size {size}");
            let image_size = u32::from_le_bytes(data[20..24].try_into().unwrap());
            assert_eq!(image_size as usize, size * size * 4);
            // 中心像素（存储行 = 图像中心）应属于 play 三角（白色不透明）
            let center_y_stored = size / 2;
            let center_x = (size as f64 * 0.6) as usize;
            let offset = 40 + center_y_stored * size * 4 + center_x * 4;
            assert_eq!(
                &data[offset..offset + 4],
                &[255, 255, 255, 255],
                "size {size} 中心"
            );
        }
    }

    #[test]
    fn media_keys_buttons_from_wparam_only_accepts_own_thbn_clicked() {
        let wparam = |id: u32, notify: u32| ((notify as usize) << 16) | id as usize;
        assert_eq!(
            ThumbarAction::from_wparam(wparam(THUMBAR_BUTTON_PREV, THUMB_NOTIFY_CLICKED)),
            Some(ThumbarAction::Previous)
        );
        assert_eq!(
            ThumbarAction::from_wparam(wparam(THUMBAR_BUTTON_TOGGLE, THUMB_NOTIFY_CLICKED)),
            Some(ThumbarAction::TogglePlay)
        );
        assert_eq!(
            ThumbarAction::from_wparam(wparam(THUMBAR_BUTTON_NEXT, THUMB_NOTIFY_CLICKED)),
            Some(ThumbarAction::Next)
        );
        // 通知码不对（例如按钮其它通知）不处理
        assert_eq!(
            ThumbarAction::from_wparam(wparam(THUMBAR_BUTTON_TOGGLE, 0)),
            None
        );
        // 不是我们的按钮 ID（主窗菜单/其它子控件）不处理
        assert_eq!(
            ThumbarAction::from_wparam(wparam(0x1001, THUMB_NOTIFY_CLICKED)),
            None
        );
        // 高字带其它标志位不影响（HIWORD 仍是 THBN_CLICKED）
        let with_high_bits =
            wparam(THUMBAR_BUTTON_NEXT, THUMB_NOTIFY_CLICKED) | (0xFFFFusize << 48);
        assert_eq!(
            ThumbarAction::from_wparam(with_high_bits),
            Some(ThumbarAction::Next)
        );
        // 动作名与 Electron clickThumbarButton 一致
        assert_eq!(ThumbarAction::Previous.hotkey_action(), "prevTrack");
        assert_eq!(ThumbarAction::TogglePlay.hotkey_action(), "togglePlay");
        assert_eq!(ThumbarAction::Next.hotkey_action(), "nextTrack");
        assert_eq!(ThumbarAction::Previous.button_id(), THUMBAR_BUTTON_PREV);
    }

    #[test]
    fn media_keys_tips_defaults_labels_and_encoding() {
        let mut tips = [
            DEFAULT_TIPS[0].to_string(),
            DEFAULT_TIPS[1].to_string(),
            DEFAULT_TIPS[2].to_string(),
            DEFAULT_TIPS[3].to_string(),
        ];
        assert_eq!(tips, ["上一首", "播放", "暂停", "下一首"]);
        assert_eq!(encode_tip("暂停")[..2], [0x6682, 0x505C]);
        assert_eq!(encode_tip("暂停")[2], 0, "NUL 结尾");
        // labels 更新；空串/纯空白/非字符串忽略并保留旧值
        let changed = apply_tip_labels(
            &mut tips,
            &json!({"prev": "Previous", "play": "  Play  ", "pause": "\u{0007}", "next": 42}),
        );
        assert!(changed);
        assert_eq!(tips, ["Previous", "Play", "暂停", "下一首"]);
        assert!(!apply_tip_labels(&mut tips, &json!({"prev": "Previous"})));
        assert!(!apply_tip_labels(&mut tips, &json!("not-an-object")));
        // 去掉控制字符
        assert_eq!(sanitize_tip_text("  Pa\tuse\n "), Some("Pause".to_string()));
        assert_eq!(sanitize_tip_text(" \t\n "), None);
        // 截断到 259 个 UTF-16 码元，且不拆代理对
        let long = "播".repeat(300);
        let encoded = encode_tip(&long);
        assert_eq!(encoded[258], 0x64AD);
        assert_eq!(encoded[259], 0);
        let with_emoji = format!("{}😀", "a".repeat(258));
        let encoded = encode_tip(&with_emoji);
        assert_eq!(encoded[257], b'a' as u16);
        assert_eq!(
            encoded[258], 0,
            "emoji 两个码元放不下就整体不写，避免半个代理对"
        );
        let clean = sanitize_tip_text(&format!("{}😀", "a".repeat(258))).unwrap();
        assert_eq!(clean.chars().count(), 258);
    }

    #[test]
    fn media_keys_commands_without_window_are_safe_and_report_smtc() {
        let result = p3_media_keys_configure(Some(false));
        assert_eq!(result["ok"], true);
        assert_eq!(result["enabled"], false);
        assert_eq!(result["mode"], "smtc");
        assert_eq!(result["nativeRegistered"], false);
        assert_eq!(result["registered"], json!([]));
        let status = p3_media_keys_status();
        assert_eq!(status["enabled"], false);
        assert_eq!(status["mode"], "smtc");
        assert_eq!(status["nativeRegistered"], false);
        assert_eq!(status["buttonsAdded"], false);
        assert_eq!(status["subclassInstalled"], false);

        let result = p3_media_keys_configure(Some(true));
        assert_eq!(result["ok"], true);
        assert_eq!(result["enabled"], true);
        // 默认 enabled=true（Option 缺省）
        let result = p3_media_keys_configure(None);
        assert_eq!(result["enabled"], true);

        // 未初始化主窗时 set_thumbar_playing 不 panic，返回 not-initialized 且仍记录状态
        let value = p3_media_keys_set_thumbar_playing(
            Some(true),
            Some(json!({"prev": "上一曲", "play": "播放", "pause": "暂停", "next": "下一曲"})),
        );
        assert_eq!(value["ok"], false);
        assert_eq!(value["playing"], true);
        assert_eq!(value["buttonsAdded"], false);
        assert_eq!(value["error"], "not-initialized");
        let status = p3_media_keys_status();
        assert_eq!(status["playing"], true);
        assert_eq!(status["tips"]["prev"], "上一曲");
        // 恢复默认状态，避免影响其它测试对全局状态的假设
        let _ = p3_media_keys_set_thumbar_playing(Some(false), None);
        shutdown();
        let status = p3_media_keys_status();
        assert_eq!(status["subclassInstalled"], false);
        assert_eq!(status["buttonsAdded"], false);
    }
}
