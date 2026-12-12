//! 整桌模式（full desktop mode）的原生层。
//!
//! 对照 Electron：
//!
//! - `desktop/full-desktop-mode-runtime.js`：进入/退出编排、图标层托管、锁定指针、
//!   hover 排斥、恢复快照；
//! - `desktop/desktop-native-icon-layer-runtime.js`（内嵌 C# guard）：快照
//!   `SysListView32` 的可见性 / `GWL_EXSTYLE` / layered 属性 / 背景色，给图标层做
//!   `SetLayeredWindowAttributes(colorKey=0, 255, LWA_COLORKEY)` 透明，并把主窗
//!   `SetParent` 到 `SHELLDLL_DefView`、用 `SetWindowPos(HWND_BOTTOM)` 压在图标 ListView 之下；
//! - `desktop/desktop-icons.js`：崩溃遗留图标的修复脚本（清 `WS_EX_LAYERED`、背景还原
//!   `CLR_NONE`、按需 `ShowWindow`）。
//!
//! 本文件只放 Win32 薄封装 + 可单测的纯逻辑，不依赖 tauri、不持有锁、不 spawn 线程；
//! 句柄一律用 `isize` 传，方便放进 `Mutex<State>`（`HWND` 不是 `Send`）。
//!
//! 约定：
//! - 跨进程消息统一 `SendMessageTimeoutW(SMTO_ABORTIFHUNG)`，图标层 guard 用 500ms
//!   （与 C# guard 的 `SMTO_ABORTIFHUNG, 500` 对齐），普通查询用 1000ms；
//! - 任何 Win32 失败都降级成 `NativeError` / `false`，绝不 panic；
//! - 与 `desktop.rs` 的分工：那个模块是「无状态原语」（找窗口、图标位置读写），
//!   本模块是「有状态的图标层 guard」（快照 + 应用 + 还原 + 控制协议）。

#![allow(dead_code)]

use serde_json::{json, Value};
use std::ffi::c_void;
use windows::core::{w, BOOL};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GetAncestor, GetClassNameW, GetLayeredWindowAttributes, GetParent,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    SendMessageTimeoutW, SetLayeredWindowAttributes, SetParent, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, HWND_BOTTOM, HWND_TOP,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_COLORKEY, SMTO_ABORTIFHUNG, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, WS_CHILD,
    WS_EX_LAYERED, WS_EX_TRANSPARENT, WS_POPUP,
};

// ---------------------------------------------------------------------------
// 常量（与 desktop-native-icon-layer-runtime.js 里 C# guard 对齐）
// ---------------------------------------------------------------------------

/// `LVM_GETBKCOLOR`：`SysListView32` 的图标区背景色。
pub const LVM_GETBKCOLOR: u32 = 0x1000;
/// `LVM_SETBKCOLOR`：改图标区背景色（wParam=0，lParam=颜色）。
pub const LVM_SETBKCOLOR: u32 = 0x1001;
/// 图标层透明用的 color key。C# guard：`DESKTOP_LAYER_COLOR_KEY = 0x00000000`。
pub const DESKTOP_LAYER_COLOR_KEY: u32 = 0x0000_0000;
/// `LVM_GETITEMPOSITION` / `LVM_GETITEMCOUNT`：读图标位置/数量（跨进程）。
pub const LVM_GETITEMCOUNT: u32 = 0x1004;
pub const LVM_GETITEMPOSITION: u32 = 0x1010;
/// 图标层 guard 的跨进程超时（与 C# 的 `SMTO_ABORTIFHUNG, 500` 对齐）。
pub const ICON_LAYER_TIMEOUT_MS: u32 = 500;
/// 普通跨进程查询超时（与 `desktop.rs` 的 1s 约定对齐）。
pub const DESKTOP_QUERY_TIMEOUT_MS: u32 = 1000;
/// `CLR_NONE`：`LVM_SETBKCOLOR` 的「透明」背景值（desktop-icons.js 的修复脚本用 -1）。
pub const CLR_NONE: u32 = 0xFFFF_FFFF;
/// 图标盾形（hover 排斥矩形）一次最多 64 个，与渲染端 `collectDesktopIconShieldRects` 一致。
pub const MAX_ICON_SHIELDS: usize = 64;
/// `SMTO_ABORTIFHUNG`：explorer 挂起时不要拖死宿主。
pub const SMTO: u32 = 2;

// InvalidateRect / UpdateWindow 在 windows-rs 里被归到 Win32_Graphics_Gdi，
// 而 mineradio-native 目前没启用那个 feature（不改 Cargo.toml 的约束），
// 这里直接声明 user32 的两个导出；失败也只是「重绘晚一帧」，用返回值忽略即可。
#[link(name = "user32")]
unsafe extern "system" {
    fn InvalidateRect(hwnd: *mut c_void, rect: *const RECT, erase: i32) -> i32;
    fn UpdateWindow(hwnd: *mut c_void) -> i32;
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

fn raw(hwnd: HWND) -> isize {
    hwnd.0 as isize
}

fn is_valid(window: HWND) -> bool {
    // 0 句柄 / 已销毁窗口都返回 false。
    raw(window) != 0 && unsafe { IsWindow(Some(window)).as_bool() }
}

// ---------------------------------------------------------------------------
// 错误
// ---------------------------------------------------------------------------

/// Win32 失败。`code` 是 Electron 侧的错误码字符串（渲染端按前缀显示文案）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeError {
    pub code: String,
    pub detail: String,
}

impl NativeError {
    pub fn new(code: &str, detail: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            detail: detail.into(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "ok": false, "error": self.code, "errorDetail": self.detail })
    }
}

/// 与 JS 侧 `{ ok:false, error, errorDetail }` 一致的错误对象。
pub fn error_json(code: &str, detail: impl Into<String>) -> Value {
    NativeError::new(code, detail).to_json()
}

// ---------------------------------------------------------------------------
// 矩形与纯逻辑
// ---------------------------------------------------------------------------

/// 屏幕/窗口矩形（物理像素或 DIP，由调用方约定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn contains(&self, px: i32, py: i32) -> bool {
        !self.is_empty() && px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    /// 交集；不相交或本身为空时返回 `None`。
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        if self.is_empty() || other.is_empty() {
            return None;
        }
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            return None;
        }
        Some(Rect::new(left, top, right - left, bottom - top))
    }

    /// 与 Electron 的 `normalizeBounds` 同语义：坐标四舍五入、宽高至少 1。
    pub fn normalize_bounds(x: f64, y: f64, width: f64, height: f64) -> Rect {
        let round = |value: f64| -> i32 {
            if !value.is_finite() {
                0
            } else {
                value.round() as i32
            }
        };
        Rect::new(
            round(x),
            round(y),
            round(width).max(1),
            round(height).max(1),
        )
    }

    /// 从 JS 数值对象取矩形；缺失/非数按 0 处理（与 `Number(x) || 0` 一致，不做 clamp）。
    pub fn from_value(value: Option<&Value>) -> Rect {
        let number = |key: &str| -> f64 {
            value
                .and_then(|object| object.get(key))
                .and_then(Value::as_f64)
                .filter(|number| number.is_finite())
                .unwrap_or(0.0)
        };
        Rect::new(
            number("x") as i32,
            number("y") as i32,
            number("width") as i32,
            number("height") as i32,
        )
    }

    pub fn to_json(&self) -> Value {
        json!({ "x": self.x, "y": self.y, "width": self.width, "height": self.height })
    }
}

/// DIP 矩形 → 物理矩形（向外取整，保证覆盖）。供图标盾形/图标层定位用。
pub fn dip_rect_to_physical(rect: &Rect, dip_bounds: &Rect, physical_bounds: &Rect) -> Rect {
    let scale_x = if dip_bounds.width > 0 {
        physical_bounds.width as f64 / dip_bounds.width as f64
    } else {
        1.0
    };
    let scale_y = if dip_bounds.height > 0 {
        physical_bounds.height as f64 / dip_bounds.height as f64
    } else {
        1.0
    };
    let left = (physical_bounds.x as f64 + (rect.x - dip_bounds.x) as f64 * scale_x).floor();
    let top = (physical_bounds.y as f64 + (rect.y - dip_bounds.y) as f64 * scale_y).floor();
    let right = (physical_bounds.x as f64 + (rect.right() - dip_bounds.x) as f64 * scale_x).ceil();
    let bottom =
        (physical_bounds.y as f64 + (rect.bottom() - dip_bounds.y) as f64 * scale_y).ceil();
    Rect::new(
        left as i32,
        top as i32,
        (right - left) as i32,
        (bottom - top) as i32,
    )
}

/// 物理矩形 → DIP 矩形（向内取整，和 `physicalIconRectsToDisplayDip` 的
/// `rounding:'inward'` 一致：图标揭示区不能盖到邻居）。
pub fn physical_rect_to_dip(rect: &Rect, dip_bounds: &Rect, physical_bounds: &Rect) -> Rect {
    let scale_x = if physical_bounds.width > 0 {
        physical_bounds.width as f64 / dip_bounds.width.max(1) as f64
    } else {
        1.0
    };
    let scale_y = if physical_bounds.height > 0 {
        physical_bounds.height as f64 / dip_bounds.height.max(1) as f64
    } else {
        1.0
    };
    let left = (dip_bounds.x as f64 + (rect.x - physical_bounds.x) as f64 / scale_x).ceil();
    let top = (dip_bounds.y as f64 + (rect.y - physical_bounds.y) as f64 / scale_y).ceil();
    let right = (dip_bounds.x as f64 + (rect.right() - physical_bounds.x) as f64 / scale_x).floor();
    let bottom =
        (dip_bounds.y as f64 + (rect.bottom() - physical_bounds.y) as f64 / scale_y).floor();
    let width = (right - left).max(0.0);
    let height = (bottom - top).max(0.0);
    Rect::new(left as i32, top as i32, width as i32, height as i32)
}

/// 把渲染端上报的图标盾形矩形清洗成可用列表：丢掉非法/空矩形，裁到视口内，最多 64 个。
pub fn sanitize_shields(rects: &[Rect], viewport: &Rect) -> Vec<Rect> {
    let mut shields = Vec::new();
    for rect in rects {
        if rect.is_empty() {
            continue;
        }
        let clipped = if viewport.is_empty() {
            if rect.is_empty() {
                continue;
            }
            *rect
        } else {
            match rect.intersect(viewport) {
                Some(clipped) => clipped,
                None => continue,
            }
        };
        if clipped.is_empty() {
            continue;
        }
        shields.push(clipped);
        if shields.len() >= MAX_ICON_SHIELDS {
            break;
        }
    }
    shields
}

/// 命中测试：从最后画的那个往前找（列表尾 = 最上层），与渲染端「后画的先命中」一致。
pub fn icon_hit_test(icons: &[Rect], x: i32, y: i32) -> Option<usize> {
    icons.iter().rposition(|rect| rect.contains(x, y))
}

/// 图标排序：先按行（y），同一行再按 x。用于稳定地比对/回放图标层布局。
pub fn sort_icons_row_major(icons: &mut [Rect]) {
    icons.sort_by(|left, right| left.y.cmp(&right.y).then(left.x.cmp(&right.x)));
}

/// 指针路由（`updatePointerRoute` 的两个布尔）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PointerRoute {
    pub over_software_ui: bool,
    pub over_desktop_controls: bool,
}

impl PointerRoute {
    pub fn from_value(value: Option<&Value>) -> Self {
        Self {
            over_software_ui: value
                .and_then(|object| object.get("overSoftwareUi"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            over_desktop_controls: value
                .and_then(|object| object.get("overDesktopControls"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "overSoftwareUi": self.over_software_ui,
            "overDesktopControls": self.over_desktop_controls,
        })
    }

    /// Electron `applyInteractivePointerRoute`：
    /// `ignore = softwareInteractionLocked && pointerRoute.overDesktopControls !== true`。
    pub fn ignore_mouse_events(&self, software_locked: bool) -> bool {
        software_locked && !self.over_desktop_controls
    }
}

/// 软件锁 / 图标锁。退出桌面模式或解锁时两者一起放开。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LockState {
    pub software_locked: bool,
    pub icon_locked: bool,
}

impl LockState {
    /// 返回是否发生变化。`None` 表示本次不改该项。
    pub fn update(&mut self, software: Option<bool>, icon: Option<bool>) -> bool {
        let before = *self;
        if let Some(software) = software {
            self.software_locked = software;
        }
        if let Some(icon) = icon {
            self.icon_locked = icon;
        }
        *self != before
    }
}

// ---------------------------------------------------------------------------
// 控制协议（对应 C# guard 的 stdin 行协议）
// ---------------------------------------------------------------------------

/// 图标层 watcher 的控制命令。
///
/// 协议与 C# guard 一致：
/// `L|seq|0/1` 锁、`V|seq|0/1` 图标可见、`Z|seq` 保序、`Q` 停止；
/// 每行回一个 ACK JSON。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlCommand {
    Lock { seq: u64, locked: bool },
    Visible { seq: u64, visible: bool },
    EnsureOrder { seq: u64 },
    Shutdown,
}

/// 解析一行控制命令；非法行返回 `None`（Electron 侧也是「坏行忽略」）。
pub fn parse_control_line(line: &str) -> Option<ControlCommand> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut parts = line.split('|');
    let verb = parts.next()?;
    match verb {
        "Q" => {
            // `Q` 后面不允许再跟东西。
            if parts.next().is_some() {
                return None;
            }
            Some(ControlCommand::Shutdown)
        }
        "L" | "V" => {
            let seq = parse_seq(parts.next()?)?;
            let flag = parts.next()?;
            if parts.next().is_some() {
                return None;
            }
            let flag = match flag {
                "0" => false,
                "1" => true,
                _ => return None,
            };
            Some(if verb == "L" {
                ControlCommand::Lock { seq, locked: flag }
            } else {
                ControlCommand::Visible { seq, visible: flag }
            })
        }
        "Z" => {
            let seq = parse_seq(parts.next()?)?;
            if parts.next().is_some() {
                return None;
            }
            Some(ControlCommand::EnsureOrder { seq })
        }
        _ => None,
    }
}

fn parse_seq(token: &str) -> Option<u64> {
    if token.len() > 19 {
        return None;
    }
    token.parse::<u64>().ok()
}

/// Electron 的 `safeReason`：非 `[a-z0-9_-]` 的连续片段折叠成一个 `-`，再截断 64。
/// 与 `desktop::make_item_lparam` 互逆：低 16 位是 x、高 16 位是 y（各自按 `i16` 符号扩展）。
///
/// 桌面图标坐标是「有符号 16 位打包」的 lParam（见 C# guard 里的
/// `(y << 16) | (x & 0xFFFF)` 与 `unchecked((short)(lParam & 0xFFFF))`），
/// 多显示器负坐标靠这个规则还原。抽出来单测，避免跨进程读位置时符号错一半。
pub fn parse_item_lparam(lparam: isize) -> (i32, i32) {
    let low = (lparam & 0xFFFF) as u16 as i16 as i32;
    let high = ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32;
    (low, high)
}

pub fn sanitize_reason(reason: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for ch in reason.chars() {
        let keep = ch.is_ascii_alphanumeric() || ch == '-' || ch == '_';
        if keep {
            out.push(ch);
            in_run = false;
        } else if !in_run {
            out.push('-');
            in_run = true;
        }
        if out.chars().count() >= 64 {
            break;
        }
    }
    out.chars().take(64).collect()
}

/// 渲染端 `setDesktopControllerZone` 的归一化：`{x,y,width,height}` 里的数按 `Number(x)||0`。
pub fn normalize_controller_zone(zone: Option<&Value>) -> Rect {
    Rect::from_value(zone)
}

// ---------------------------------------------------------------------------
// 桌面图标宿主（Progman/WorkerW → SHELLDLL_DefView → SysListView32）
// ---------------------------------------------------------------------------

/// 桌面图标宿主身份。对应 C# guard 的 `_topLevelHost / _iconHost / _listView`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IconHost {
    /// Progman 或某个 WorkerW。
    pub top_level: isize,
    /// `SHELLDLL_DefView`（图标层宿主）。
    pub shell_view: isize,
    /// `SysListView32`（Explorer 的桌面图标列表）。
    pub list_view: isize,
    pub process_id: u32,
    pub thread_id: u32,
    pub top_level_class: [u16; 32],
}

impl IconHost {
    fn set_class(&mut self, class: &str) {
        let mut buf = [0u16; 32];
        for (slot, unit) in buf.iter_mut().zip(class.encode_utf16()) {
            *slot = unit;
        }
        self.top_level_class = buf;
    }

    /// 顶层窗口类名（Progman / WorkerW），用于 ACK 与日志。
    pub fn top_level_class_name(&self) -> String {
        let end = self
            .top_level_class
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(self.top_level_class.len());
        String::from_utf16_lossy(&self.top_level_class[..end])
    }
}

fn class_name(window: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(window, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn pid_tid(window: HWND) -> (u32, u32) {
    let mut pid = 0u32;
    let tid = unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    (pid, tid)
}

extern "system" fn find_icon_host_proc(window: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam 是 `find_icon_host` 里 `found` 的指针，EnumWindows 在函数返回前结束。
    unsafe {
        let slot = &mut *(lparam.0 as *mut Option<IconHost>);
        let class = class_name(window);
        if class != "Progman" && class != "WorkerW" {
            return BOOL(1);
        }
        let Ok(view) = FindWindowExW(Some(window), None, w!("SHELLDLL_DefView"), None) else {
            return BOOL(1);
        };
        // 少数 shell 版本把 SysListView32 放在 DefView 的某个子层；两级别名都试。
        let list = FindWindowExW(Some(view), None, w!("SysListView32"), None)
            .or_else(|_| FindWindowExW(Some(view), None, w!("SysListView32"), w!("FolderView")))
            .ok();
        let Some(list) = list else {
            return BOOL(1);
        };
        let (pid, tid) = pid_tid(list);
        let mut host = IconHost {
            top_level: raw(window),
            shell_view: raw(view),
            list_view: raw(list),
            process_id: pid,
            thread_id: tid,
            top_level_class: [0u16; 32],
        };
        host.set_class(&class);
        *slot = Some(host);
        BOOL(0) // 停止枚举
    }
}

/// 找到 Explorer 桌面图标宿主；找不到返回 `None`。
pub fn find_icon_host() -> Option<IconHost> {
    let mut found: Option<IconHost> = None;
    let state = &mut found as *mut Option<IconHost>;
    unsafe {
        let _ = EnumWindows(Some(find_icon_host_proc), LPARAM(state as isize));
    }
    found
}

/// 顶层窗口（Progman/WorkerW）下直接找 DefView；找不到再按顶层枚举找。
pub fn shell_view() -> Option<HWND> {
    if let Some(host) = find_icon_host() {
        return Some(hwnd(host.shell_view));
    }
    None
}

/// 图标 ListView 是否可见（overlay 模式的图标开关只看它）。
pub fn list_view_visible() -> bool {
    match find_icon_host() {
        Some(host) => {
            is_valid(hwnd(host.list_view))
                && unsafe { IsWindowVisible(hwnd(host.list_view)).as_bool() }
        }
        None => true,
    }
}

/// 只做 `ShowWindow` 的图标显隐（overlay 模式语义：不碰样式/背景/合成）。
pub fn set_icons_visible(visible: bool) -> Option<bool> {
    let host = find_icon_host()?;
    let list = hwnd(host.list_view);
    if !is_valid(list) {
        return None;
    }
    unsafe {
        let _ = ShowWindow(list, if visible { SW_SHOW } else { SW_HIDE });
        Some(IsWindowVisible(list).as_bool())
    }
}

/// 崩溃遗留图标层修复（desktop-icons.js 的 `buildDesktopIconRepairScript`）。
///
/// - 去掉 ListView 上的 `WS_EX_LAYERED` / `WS_EX_TRANSPARENT`；
/// - 背景色不是 0 时还原成 `CLR_NONE`（对应脚本里的 `LVM_SETBKCOLOR -1`）；
/// - `force_show` 时 `ShowWindow(SW_SHOW)`，然后失效重绘。
pub fn repair_icon_layer_leak(force_show: bool) -> Value {
    let Some(host) = find_icon_host() else {
        return json!({ "ok": false, "found": false, "error": "DESKTOP_ICON_LAYER_NOT_FOUND" });
    };
    let list = hwnd(host.list_view);
    if !is_valid(list) {
        return json!({ "ok": false, "found": false, "error": "DESKTOP_ICON_LAYER_NOT_FOUND" });
    }
    unsafe {
        let ex_style = GetWindowLongPtrW(list, GWL_EXSTYLE);
        let layered = (ex_style as u32 & WS_EX_LAYERED.0) != 0;
        let transparent = (ex_style as u32 & WS_EX_TRANSPARENT.0) != 0;
        let repaired_style = layered || transparent;
        if repaired_style {
            let cleaned = ex_style & !(WS_EX_LAYERED.0 as isize) & !(WS_EX_TRANSPARENT.0 as isize);
            SetWindowLongPtrW(list, GWL_EXSTYLE, cleaned);
        }
        let previous_background = query_list_view_background(list);
        let mut background_repaired = false;
        if previous_background != Some(DESKTOP_LAYER_COLOR_KEY) {
            set_list_view_background(list, CLR_NONE);
            background_repaired = query_list_view_background(list) == Some(CLR_NONE);
        }
        if force_show {
            let _ = ShowWindow(list, SW_SHOW);
        }
        repaint(list);
        json!({
            "ok": true,
            "found": true,
            "repairedStyle": repaired_style,
            "repairedBackground": background_repaired,
            "previousBackground": previous_background,
            "visible": IsWindowVisible(list).as_bool(),
            "layered": layered,
            "transparent": transparent,
            "topLevelWindowId": host.top_level,
            "iconHostWindowId": host.shell_view,
            "listViewWindowId": host.list_view,
        })
    }
}

// ---------------------------------------------------------------------------
// ListView 快照 / 应用 / 还原
// ---------------------------------------------------------------------------

/// layered 窗口属性（`GetLayeredWindowAttributes` 的三个出参）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LayeredAttrs {
    pub color_key: u32,
    pub alpha: u8,
    pub flags: u32,
}

/// `SysListView32` 的原始状态。退出时按 背景 → 透明 → 可见性 的顺序还原。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListViewSnapshot {
    pub visible: bool,
    pub ex_style: isize,
    pub layered: Option<LayeredAttrs>,
    pub background_color: Option<u32>,
}

impl Default for ListViewSnapshot {
    fn default() -> Self {
        Self {
            visible: true,
            ex_style: 0,
            layered: None,
            background_color: None,
        }
    }
}

fn get_layered_attrs(window: HWND) -> Option<LayeredAttrs> {
    let mut color_key = COLORREF(0);
    let mut alpha = 0u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    unsafe {
        GetLayeredWindowAttributes(
            window,
            Some(&mut color_key),
            Some(&mut alpha),
            Some(&mut flags),
        )
        .ok()?;
    }
    Some(LayeredAttrs {
        color_key: color_key.0,
        alpha,
        flags: flags.0,
    })
}

fn query_list_view_background(list: HWND) -> Option<u32> {
    if !is_valid(list) {
        return None;
    }
    // LVM_GETBKCOLOR 的返回值走 lpdwresult：SendMessageTimeoutW 自己的返回值只是
    // 「是否成功」的布尔（0 表示失败/超时）。早先版本把它当颜色用，于是黑色背景色键
    // 被读成 1，`apply_list_view_background` 永远回读失败。
    let mut result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            list,
            LVM_GETBKCOLOR,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            ICON_LAYER_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    if ok.0 == 0 {
        return None;
    }
    Some(result as u32)
}

fn set_list_view_background(list: HWND, color: u32) -> bool {
    let mut result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            list,
            LVM_SETBKCOLOR,
            WPARAM(0),
            LPARAM(color as i32 as isize),
            SMTO_ABORTIFHUNG,
            ICON_LAYER_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    ok.0 != 0 || query_list_view_background(list) == Some(color)
}

fn repaint(list: HWND) {
    let raw_list = list.0;
    unsafe {
        let _ = InvalidateRect(raw_list, std::ptr::null(), 1);
        let _ = UpdateWindow(raw_list);
    }
}

/// 快照 ListView 的可见性 / 扩展样式 / layered 属性 / 背景色。
pub fn capture_list_view_snapshot(host: &IconHost) -> Result<ListViewSnapshot, NativeError> {
    let list = hwnd(host.list_view);
    if !is_valid(list) {
        return Err(NativeError::new(
            "DESKTOP_ICON_LAYER_ACK_INVALID",
            "SysListView32 不存在或已销毁",
        ));
    }
    Ok(ListViewSnapshot {
        visible: unsafe { IsWindowVisible(list).as_bool() },
        ex_style: unsafe { GetWindowLongPtrW(list, GWL_EXSTYLE) },
        layered: get_layered_attrs(list),
        background_color: query_list_view_background(list),
    })
}

/// 给 ListView 加 `WS_EX_LAYERED` 并设置 color key 透明，失败返回错误码。
pub fn apply_list_view_transparency(host: &IconHost) -> Result<LayeredAttrs, NativeError> {
    let list = hwnd(host.list_view);
    if !is_valid(list) {
        return Err(NativeError::new(
            "DESKTOP_ICON_LAYER_ATTRS_UNCERTAIN",
            "SysListView32 不存在",
        ));
    }
    let ex_style = unsafe { GetWindowLongPtrW(list, GWL_EXSTYLE) } as u32;
    if ex_style & WS_EX_LAYERED.0 == 0 {
        unsafe {
            SetWindowLongPtrW(list, GWL_EXSTYLE, (ex_style | WS_EX_LAYERED.0) as isize);
        }
    }
    unsafe {
        SetLayeredWindowAttributes(list, COLORREF(DESKTOP_LAYER_COLOR_KEY), 255, LWA_COLORKEY)
            .map_err(|error| {
                NativeError::new(
                    "DESKTOP_ICON_LAYER_COLORKEY_APPLY_FAILED",
                    format!("SetLayeredWindowAttributes: {error}"),
                )
            })?;
    }
    let attrs = get_layered_attrs(list).ok_or_else(|| {
        NativeError::new(
            "DESKTOP_ICON_LAYER_COLORKEY_VERIFY_FAILED",
            "GetLayeredWindowAttributes 读不到",
        )
    })?;
    if attrs.color_key != DESKTOP_LAYER_COLOR_KEY || attrs.flags & LWA_COLORKEY.0 == 0 {
        return Err(NativeError::new(
            "DESKTOP_ICON_LAYER_COLORKEY_VERIFY_FAILED",
            format!("colorKey={:#x} flags={:#x}", attrs.color_key, attrs.flags),
        ));
    }
    Ok(attrs)
}

/// 把 ListView 背景色设成 color key（`LVM_SETBKCOLOR 0`），并回读校验。
pub fn apply_list_view_background(host: &IconHost) -> Result<(), NativeError> {
    let list = hwnd(host.list_view);
    if !is_valid(list) {
        return Err(NativeError::new(
            "DESKTOP_ICON_LAYER_BACKGROUND_APPLY_FAILED",
            "SysListView32 不存在",
        ));
    }
    if query_list_view_background(list) != Some(DESKTOP_LAYER_COLOR_KEY) {
        set_list_view_background(list, DESKTOP_LAYER_COLOR_KEY);
        if query_list_view_background(list) != Some(DESKTOP_LAYER_COLOR_KEY) {
            return Err(NativeError::new(
                "DESKTOP_ICON_LAYER_BACKGROUND_APPLY_FAILED",
                "LVM_SETBKCOLOR 后背景色仍不是 color key",
            ));
        }
    }
    Ok(())
}

/// 按快照还原背景 → 透明 → 可见性（顺序与 C# guard 的 finally 一致）。
pub fn restore_list_view(host: &IconHost, snapshot: &ListViewSnapshot) -> Result<(), NativeError> {
    let list = hwnd(host.list_view);
    if !is_valid(list) {
        // 窗口没了就没什么可还原的：这是降级而不是失败。
        return Ok(());
    }
    if let Some(color) = snapshot.background_color {
        if query_list_view_background(list) != Some(color) {
            set_list_view_background(list, color);
            if query_list_view_background(list) != Some(color) {
                return Err(NativeError::new(
                    "DESKTOP_ICON_LAYER_BACKGROUND_RESTORE_FAILED",
                    "背景色还原失败",
                ));
            }
        }
    }
    unsafe {
        let mut ex_style = GetWindowLongPtrW(list, GWL_EXSTYLE);
        match snapshot.layered {
            Some(attrs) => {
                ex_style |= WS_EX_LAYERED.0 as isize;
                SetWindowLongPtrW(list, GWL_EXSTYLE, ex_style);
                SetLayeredWindowAttributes(
                    list,
                    COLORREF(attrs.color_key),
                    attrs.alpha,
                    LAYERED_WINDOW_ATTRIBUTES_FLAGS(attrs.flags),
                )
                .map_err(|error| {
                    NativeError::new(
                        "DESKTOP_ICON_LAYER_ATTRS_RESTORE_FAILED",
                        format!("SetLayeredWindowAttributes: {error}"),
                    )
                })?;
            }
            None => {
                ex_style &= !(WS_EX_LAYERED.0 as isize);
                SetWindowLongPtrW(list, GWL_EXSTYLE, ex_style);
            }
        }
        let _ = ShowWindow(list, if snapshot.visible { SW_SHOW } else { SW_HIDE });
        repaint(list);
    }
    Ok(())
}

/// 只保证 ListView 可见/隐藏（不改样式），返回当前可见性。
pub fn show_list_view(host: &IconHost, visible: bool) -> Result<bool, NativeError> {
    let list = hwnd(host.list_view);
    if !is_valid(list) {
        return Err(NativeError::new(
            "DESKTOP_ICON_LAYER_ACK_INVALID",
            "SysListView32 不存在",
        ));
    }
    unsafe {
        let _ = ShowWindow(list, if visible { SW_SHOW } else { SW_HIDE });
        repaint(list);
        Ok(IsWindowVisible(list).as_bool())
    }
}

// ---------------------------------------------------------------------------
// 主窗 ↔ 图标宿主（coexist 语义，对应 C# guard 的 SetParent + HWND_BOTTOM）
// ---------------------------------------------------------------------------

/// `SetParent(main, DefView)` + `SetWindowPos(HWND_BOTTOM)` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AttachAck {
    pub parent_window_id: isize,
    pub parent_class_name: &'static str,
    pub style: u32,
    pub child: bool,
    pub popup: bool,
    pub bounds: Rect,
}

/// 把主窗挂到 `SHELLDLL_DefView` 下并压到最底（图标 ListView 在它上面）。
pub fn attach_main_to_icon_host(
    main: isize,
    host: &IconHost,
    physical_bounds: Rect,
) -> Result<AttachAck, NativeError> {
    let window = hwnd(main);
    let parent = hwnd(host.shell_view);
    if !is_valid(window) || !is_valid(parent) {
        return Err(NativeError::new(
            "FULL_DESKTOP_ICON_HOST_NOT_FOUND",
            "主窗或 DefView 句柄无效",
        ));
    }
    unsafe {
        let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
        let new_style = (style & !WS_POPUP.0) | WS_CHILD.0;
        SetWindowLongPtrW(window, GWL_STYLE, new_style as isize);
        SetParent(window, Some(parent)).map_err(|error| {
            NativeError::new(
                "FULL_DESKTOP_ICON_HOST_ATTACH_FAILED",
                format!("SetParent: {error}"),
            )
        })?;
        let mut parent_rect = RECT::default();
        let _ = GetWindowRect(parent, &mut parent_rect);
        let local_x = physical_bounds.x - parent_rect.left;
        let local_y = physical_bounds.y - parent_rect.top;
        SetWindowPos(
            window,
            Some(HWND_BOTTOM),
            local_x,
            local_y,
            physical_bounds.width,
            physical_bounds.height,
            SWP_FRAMECHANGED | SWP_NOACTIVATE,
        )
        .map_err(|error| {
            NativeError::new(
                "FULL_DESKTOP_ICON_HOST_POSITION_FAILED",
                format!("SetWindowPos: {error}"),
            )
        })?;
        if GetParent(window).ok() != Some(parent) {
            return Err(NativeError::new(
                "FULL_DESKTOP_ICON_HOST_ATTACH_FAILED",
                "SetParent 后 GetParent 不是 DefView",
            ));
        }
        let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
        let child = style & WS_CHILD.0 != 0;
        let popup = style & WS_POPUP.0 != 0;
        if !child || popup {
            return Err(NativeError::new(
                "FULL_DESKTOP_ICON_HOST_STYLE_FAILED",
                format!("style={style:#x} child={child} popup={popup}"),
            ));
        }
        let mut actual = RECT::default();
        let _ = GetWindowRect(window, &mut actual);
        Ok(AttachAck {
            parent_window_id: host.shell_view,
            parent_class_name: "SHELLDLL_DefView",
            style,
            child,
            popup,
            bounds: Rect::new(
                actual.left,
                actual.top,
                actual.right - actual.left,
                actual.bottom - actual.top,
            ),
        })
    }
}

/// 解除 `SetParent`，恢复 `WS_POPUP`，并放到指定物理矩形。
pub fn detach_main_from_icon_host(main: isize, physical_bounds: Rect) -> Result<(), NativeError> {
    let window = hwnd(main);
    if !is_valid(window) {
        return Ok(());
    }
    unsafe {
        SetParent(window, None).map_err(|error| {
            NativeError::new(
                "FULL_DESKTOP_DETACH_FAILED",
                format!("SetParent(NULL): {error}"),
            )
        })?;
        let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
        let new_style = (style & !WS_CHILD.0) | WS_POPUP.0;
        SetWindowLongPtrW(window, GWL_STYLE, new_style as isize);
        if let Ok(parent) = GetParent(window) {
            if raw(parent) != 0 {
                return Err(NativeError::new(
                    "FULL_DESKTOP_DETACH_FAILED",
                    "SetParent(NULL) 后 GetParent 仍非空",
                ));
            }
        }
        SetWindowPos(
            window,
            Some(HWND_TOP),
            physical_bounds.x,
            physical_bounds.y,
            physical_bounds.width,
            physical_bounds.height,
            SWP_FRAMECHANGED | SWP_NOACTIVATE,
        )
        .map_err(|error| {
            NativeError::new(
                "FULL_DESKTOP_POSITION_FAILED",
                format!("SetWindowPos: {error}"),
            )
        })?;
    }
    Ok(())
}

/// 把主窗压到 z 序最底（`SetWindowPos(HWND_BOTTOM)`，不动位置/大小）。
pub fn keep_main_at_bottom(main: isize) -> bool {
    let window = hwnd(main);
    if !is_valid(window) {
        return false;
    }
    unsafe {
        SetWindowPos(
            window,
            Some(HWND_BOTTOM),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

/// 激活但不抢焦点（overlay 模式下把窗口显示出来）。
pub fn show_no_activate(window: isize) -> bool {
    let window = hwnd(window);
    if !is_valid(window) {
        return false;
    }
    unsafe { ShowWindow(window, SW_SHOWNOACTIVATE).as_bool() }
}

/// 桌面图标宿主的身份/父子关系是否还成立（对应 `BoundTargetIdentityMatches`）。
pub fn host_is_current(host: &IconHost) -> bool {
    let top = hwnd(host.top_level);
    let view = hwnd(host.shell_view);
    let list = hwnd(host.list_view);
    if !is_valid(top) || !is_valid(view) || !is_valid(list) {
        return false;
    }
    unsafe {
        if GetParent(list).ok() != Some(view) {
            return false;
        }
        if GetAncestor(list, GA_ROOT) != top {
            return false;
        }
        let (pid, tid) = pid_tid(list);
        pid == host.process_id && tid == host.thread_id
    }
}

// ---------------------------------------------------------------------------
// 图标层 guard（有状态：快照 + 应用 + 控制命令 + 还原）
// ---------------------------------------------------------------------------

/// 图标层 guard：对应内嵌 C# 的静态状态 + 控制循环。
#[derive(Debug, Clone)]
pub struct IconLayerGuard {
    pub host: IconHost,
    pub snapshot: ListViewSnapshot,
    /// 当前桌面的物理矩形（ACK 里的 `physicalPixels`）。
    pub physical: Rect,
    pub control_sequence: u64,
    pub native_locked: bool,
    pub desktop_icons_visible: bool,
    pub transparency_applied: bool,
    pub background_keyed: bool,
    pub main_window_id: isize,
}

impl IconLayerGuard {
    /// 先快照、再应用透明 + 背景，最后保证图标可见（图标仍由 Explorer 画在主窗之上）。
    pub fn attach(host: IconHost, physical: Rect) -> Result<Self, NativeError> {
        if !host_is_current(&host) {
            return Err(NativeError::new(
                "DESKTOP_ICON_LAYER_IDENTITY_UNCERTAIN",
                "宿主句柄已失效",
            ));
        }
        let snapshot = capture_list_view_snapshot(&host)?;
        let mut guard = Self {
            host,
            snapshot,
            physical,
            control_sequence: 0,
            native_locked: false,
            desktop_icons_visible: snapshot.visible,
            transparency_applied: false,
            background_keyed: false,
            main_window_id: 0,
        };
        if let Err(error) = guard.apply_layer() {
            // 透明样式可能已经挂上；失败时立刻按快照回滚，否则图标 ListView 会带着
            // WS_EX_LAYERED 留在桌面上（会连带影响后续桌面绘制）。
            let _ = restore_list_view(&guard.host, &guard.snapshot);
            return Err(error);
        }
        Ok(guard)
    }

    /// 应用「分层 + 背景色键」；两个条件都成立才置位。
    pub fn apply_layer(&mut self) -> Result<(), NativeError> {
        apply_list_view_transparency(&self.host)?;
        self.transparency_applied = true;
        apply_list_view_background(&self.host)?;
        self.background_keyed = true;
        Ok(())
    }

    /// 重新确认顺序（等价 `Z` 命令）：压底 + 透明 + 背景。
    pub fn ensure_order(&mut self, main: isize) -> Result<(), NativeError> {
        keep_main_at_bottom(main);
        self.apply_layer()?;
        Ok(())
    }

    /// 可见性控制（等价 `V` 命令）。overlay 模式只 `ShowWindow`。
    pub fn set_icons_visible(&mut self, visible: bool) -> Result<bool, NativeError> {
        let actual = show_list_view(&self.host, visible)?;
        self.desktop_icons_visible = actual;
        Ok(actual)
    }

    /// 处理一条控制命令并返回 ACK（`Q` 由调用方在还原后再回包）。
    pub fn apply_command(&mut self, command: ControlCommand, main: isize) -> Value {
        self.main_window_id = main;
        match command {
            ControlCommand::Lock { seq, locked } => {
                self.control_sequence = seq;
                self.native_locked = locked;
                self.ack_json(true)
            }
            ControlCommand::Visible { seq, visible } => {
                self.control_sequence = seq;
                match self.set_icons_visible(visible) {
                    Ok(_) => self.ack_json(true),
                    Err(error) => error.to_json(),
                }
            }
            ControlCommand::EnsureOrder { seq } => {
                self.control_sequence = seq;
                match self.ensure_order(main) {
                    Ok(()) => self.ack_json(true),
                    Err(error) => error.to_json(),
                }
            }
            ControlCommand::Shutdown => self.ack_json(true),
        }
    }

    /// 还原快照（进程退出/桌面模式退出）。
    pub fn restore(&mut self) -> Result<(), NativeError> {
        restore_list_view(&self.host, &self.snapshot)?;
        self.transparency_applied = false;
        self.background_keyed = false;
        self.desktop_icons_visible = self.snapshot.visible;
        Ok(())
    }

    /// ACK / 布局 JSON。字段名与 `parseNativeIconLayerLayout` / `parseDesktopNativeAck` 对齐。
    pub fn ack_json(&self, ok: bool) -> Value {
        let icons: Vec<Value> = crate::desktop::read_icon_positions()
            .into_iter()
            .map(|(x, y)| json!({ "x": x, "y": y, "width": 0, "height": 0 }))
            .collect();
        json!({
            "ok": ok,
            "watcher": true,
            "nativeLayerApplied": self.transparency_applied,
            "nativeBackgroundKeyApplied": self.background_keyed,
            "compositionMode": "layered-color-key",
            "nativeLayerLocked": self.native_locked,
            "desktopIconsVisible": self.desktop_icons_visible,
            "controlSequence": self.control_sequence,
            "shieldWindowId": "0",
            "iconHostWindowId": self.host.shell_view.to_string(),
            "listViewWindowId": self.host.list_view.to_string(),
            "mainWindowId": self.main_window_id.to_string(),
            "topLevelHostWindowId": self.host.top_level.to_string(),
            "topLevelHostClass": self.host.top_level_class_name(),
            "processId": self.host.process_id,
            "physicalPixels": self.physical.to_json(),
            "icons": icons,
            "iconCount": icons.len(),
        })
    }
}

// ---------------------------------------------------------------------------
// 单测：只测纯逻辑，不碰真实桌面（真机探针另用 #[ignore]）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    // lParam 编码复用 `desktop.rs` 里的打包函数；解码在 `super` 里（parse_item_lparam）。
    use crate::desktop::make_item_lparam;

    #[test]
    fn item_lparam_roundtrip_positive_and_negative() {
        // 与 desktop.rs 的 make_item_lparam 同语义：x 低 16 位、y 高 16 位。
        assert_eq!(make_item_lparam(320, 480), (480 << 16) | 320);
        // isize 是 64 位：(-1,-1) 打包后是 0x0000_0000_FFFF_FFFF，不是 -1；
        // 解码侧只看低 32 位，所以符号扩展交给 parse_item_lparam 做。
        assert_eq!(make_item_lparam(-1, -1), 0xFFFF_FFFFisize);
        let packed = make_item_lparam(123, 456);
        assert_eq!(parse_item_lparam(packed), (123, 456));
        let packed = make_item_lparam(-40, 900);
        assert_eq!(parse_item_lparam(packed), (-40, 900));
    }

    #[test]
    fn parse_item_lparam_sign_extends() {
        // 0xFFFF 作为 x 必须还原成 -1，而不是 65535。
        assert_eq!(parse_item_lparam(0x0000_FFFF), (-1, 0));
        // y 的最高位是符号位：0x8000 << 16 要还原成 -32768。
        assert_eq!(parse_item_lparam(0x8000isize << 16), (0, -32768));
    }

    #[test]
    fn sanitize_reason_follows_electron_regex() {
        assert_eq!(
            sanitize_reason("renderer-pointerdown"),
            "renderer-pointerdown"
        );
        assert_eq!(sanitize_reason("a b  c!"), "a-b-c-");
        assert_eq!(sanitize_reason("中文reason"), "-reason");
        let long = "x".repeat(100);
        assert_eq!(sanitize_reason(&long).len(), 64);
    }

    #[test]
    fn normalize_controller_zone_treats_missing_as_zero() {
        assert_eq!(normalize_controller_zone(None), Rect::default());
        let zone = json!({ "x": 10.6, "y": 20.2, "width": 300.4, "height": 40.5 });
        assert_eq!(
            normalize_controller_zone(Some(&zone)),
            Rect::new(10, 20, 300, 40)
        );
        let partial = json!({ "x": "bad", "width": 5 });
        assert_eq!(
            normalize_controller_zone(Some(&partial)),
            Rect::new(0, 0, 5, 0)
        );
    }

    #[test]
    fn sanitize_shields_drops_invalid_and_clamps_to_viewport() {
        let viewport = Rect::new(0, 0, 100, 100);
        let rects = [
            Rect::new(-10, -10, 30, 30), // 裁到 20x20
            Rect::new(200, 200, 10, 10), // 完全在视口外
            Rect::new(10, 10, 0, 10),    // 空矩形
            Rect::new(90, 90, 30, 30),   // 裁到 10x10
        ];
        let shields = sanitize_shields(&rects, &viewport);
        assert_eq!(shields.len(), 2);
        assert_eq!(shields[0], Rect::new(0, 0, 20, 20));
        assert_eq!(shields[1], Rect::new(90, 90, 10, 10));
    }

    #[test]
    fn sanitize_shields_caps_at_64() {
        let viewport = Rect::new(0, 0, 100, 100);
        let rects: Vec<Rect> = (0..100).map(|i| Rect::new(i % 10, i / 10, 5, 5)).collect();
        assert_eq!(sanitize_shields(&rects, &viewport).len(), MAX_ICON_SHIELDS);
    }

    #[test]
    fn dip_to_physical_rounds_outward() {
        let dip = Rect::new(0, 0, 100, 100);
        let physical = Rect::new(0, 0, 200, 200);
        let rect = Rect::new(10, 10, 31, 31);
        let mapped = dip_rect_to_physical(&rect, &dip, &physical);
        assert_eq!(mapped, Rect::new(20, 20, 62, 62));
        // 偏移的显示器：物理原点不是 0。
        let physical = Rect::new(1920, 0, 200, 200);
        let mapped = dip_rect_to_physical(&rect, &dip, &physical);
        assert_eq!(mapped, Rect::new(1920 + 20, 20, 62, 62));
    }

    #[test]
    fn physical_to_dip_rounds_inward() {
        let dip = Rect::new(0, 0, 100, 100);
        let physical = Rect::new(0, 0, 200, 200); // scale = 2
                                                  // 物理 21..81 → DIP 10.5..40.5；向内取整后是 11..40（宽 29），
                                                  // 保证图标揭示区不会盖到左右邻居。
        let rect = Rect::new(21, 21, 60, 60);
        let mapped = physical_rect_to_dip(&rect, &dip, &physical);
        assert_eq!(mapped, Rect::new(11, 11, 29, 29));
    }

    #[test]
    fn icon_hit_test_prefers_topmost() {
        let icons = [
            Rect::new(0, 0, 50, 50),
            Rect::new(10, 10, 50, 50),
            Rect::new(200, 200, 10, 10),
        ];
        assert_eq!(icon_hit_test(&icons, 20, 20), Some(1));
        assert_eq!(icon_hit_test(&icons, 5, 5), Some(0));
        assert_eq!(icon_hit_test(&icons, 100, 100), None);
    }

    #[test]
    fn sort_icons_is_row_major() {
        let mut icons = [
            Rect::new(50, 20, 10, 10),
            Rect::new(10, 20, 10, 10),
            Rect::new(10, 5, 10, 10),
        ];
        sort_icons_row_major(&mut icons);
        assert_eq!(icons[0].y, 5);
        assert_eq!((icons[1].x, icons[1].y), (10, 20));
        assert_eq!((icons[2].x, icons[2].y), (50, 20));
    }

    #[test]
    fn pointer_route_decides_mouse_passthrough() {
        let mut route = PointerRoute::default();
        assert!(!route.ignore_mouse_events(false));
        assert!(route.ignore_mouse_events(true));
        route.over_desktop_controls = true;
        assert!(!route.ignore_mouse_events(true));
        route.over_software_ui = true;
        assert!(!route.ignore_mouse_events(true));
    }

    #[test]
    fn lock_state_updates_both_locks() {
        let mut lock = LockState::default();
        assert!(lock.update(Some(true), Some(true)));
        assert_eq!(
            lock,
            LockState {
                software_locked: true,
                icon_locked: true
            }
        );
        assert!(!lock.update(Some(true), None));
        assert!(lock.update(Some(false), Some(false)));
        assert_eq!(lock, LockState::default());
    }

    #[test]
    fn rect_intersection_and_contains() {
        let rect = Rect::new(0, 0, 10, 10);
        assert!(rect.contains(0, 0));
        assert!(!rect.contains(10, 10)); // 右/下开区间
        assert_eq!(
            rect.intersect(&Rect::new(5, 5, 10, 10)),
            Some(Rect::new(5, 5, 5, 5))
        );
        assert_eq!(rect.intersect(&Rect::new(20, 20, 1, 1)), None);
    }

    #[test]
    fn parse_control_line_all_variants() {
        assert_eq!(
            parse_control_line("L|7|1"),
            Some(ControlCommand::Lock {
                seq: 7,
                locked: true
            })
        );
        assert_eq!(
            parse_control_line(" V|8|0 "),
            Some(ControlCommand::Visible {
                seq: 8,
                visible: false
            })
        );
        assert_eq!(
            parse_control_line("Z|9"),
            Some(ControlCommand::EnsureOrder { seq: 9 })
        );
        assert_eq!(parse_control_line("Q"), Some(ControlCommand::Shutdown));
    }

    #[test]
    fn parse_control_line_rejects_bad_input() {
        for bad in [
            "", "  ", "X|1", "L|1", "L|1|2|3", "L|abc|1", "L|1|yes", "Z|", "Z|1|x", "Q|1",
        ] {
            assert_eq!(parse_control_line(bad), None, "应拒绝 {bad:?}");
        }
    }

    #[test]
    fn native_constants_match_the_csharp_guard() {
        assert_eq!(DESKTOP_LAYER_COLOR_KEY, 0);
        assert_eq!(LVM_SETBKCOLOR, 0x1001);
        assert_eq!(LVM_GETBKCOLOR, 0x1000);
        assert_eq!(ICON_LAYER_TIMEOUT_MS, 500);
        assert_eq!(DESKTOP_QUERY_TIMEOUT_MS, 1000);
        assert_eq!(CLR_NONE, 0xFFFF_FFFF);
        assert_eq!(SMTO, 2);
    }

    #[test]
    fn ack_json_has_native_layout_shape() {
        let guard = IconLayerGuard {
            host: IconHost {
                top_level: 8100,
                shell_view: 8200,
                list_view: 8300,
                process_id: 1234,
                thread_id: 5678,
                top_level_class: [0u16; 32],
            },
            snapshot: ListViewSnapshot::default(),
            physical: Rect::new(0, 0, 1920, 1080),
            control_sequence: 3,
            native_locked: true,
            desktop_icons_visible: true,
            transparency_applied: true,
            background_keyed: true,
            main_window_id: 424242,
        };
        let ack = guard.ack_json(true);
        for key in [
            "ok",
            "watcher",
            "nativeLayerApplied",
            "nativeBackgroundKeyApplied",
            "compositionMode",
            "nativeLayerLocked",
            "desktopIconsVisible",
            "controlSequence",
            "shieldWindowId",
            "iconHostWindowId",
            "listViewWindowId",
            "mainWindowId",
            "topLevelHostWindowId",
            "processId",
            "physicalPixels",
            "icons",
        ] {
            assert!(ack.get(key).is_some(), "ACK 缺少 {key}");
        }
        assert_eq!(ack["compositionMode"], json!("layered-color-key"));
        assert_eq!(ack["iconHostWindowId"], json!("8200"));
        assert_eq!(ack["listViewWindowId"], json!("8300"));
        assert_eq!(ack["topLevelHostWindowId"], json!("8100"));
        assert_eq!(ack["mainWindowId"], json!("424242"));
        assert_eq!(ack["physicalPixels"]["width"], json!(1920));
        assert!(ack["icons"].is_array());
    }

    #[test]
    fn keep_main_at_bottom_rejects_invalid_handles() {
        assert!(!keep_main_at_bottom(0));
        assert!(!keep_main_at_bottom(-1));
        assert!(!show_no_activate(0));
    }

    #[test]
    fn host_is_current_is_false_for_fake_hosts() {
        let host = IconHost {
            top_level: 1,
            shell_view: 2,
            list_view: 3,
            process_id: 0,
            thread_id: 0,
            top_level_class: [0u16; 32],
        };
        assert!(!host_is_current(&host));
    }

    #[test]
    fn find_icon_host_never_panics() {
        // 无桌面会话（CI）返回 None；有桌面返回有效句柄。这里只要求不 panic。
        let _ = find_icon_host();
        let _ = list_view_visible();
        let _ = shell_view();
        let _ = repair_icon_layer_leak(false);
    }
}
