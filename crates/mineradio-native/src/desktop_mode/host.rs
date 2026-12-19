//! 桌面图标宿主（Progman/WorkerW → SHELLDLL_DefView → SysListView32）的 Win32 薄封装：
//! 宿主发现、ListView 快照/透明/背景/还原、主窗 attach/detach 与 z 序。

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

use super::pure::Rect;
use super::{
    NativeError, CLR_NONE, DESKTOP_LAYER_COLOR_KEY, ICON_LAYER_TIMEOUT_MS, LVM_GETBKCOLOR,
    LVM_SETBKCOLOR,
};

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
    // 「是否成功」的布尔（0 表示失败/超时）。把布尔当颜色用会把黑色背景色键读成 1，
    // `apply_list_view_background` 的回读校验就永远失败。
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
