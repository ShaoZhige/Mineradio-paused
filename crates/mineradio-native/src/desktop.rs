//! 桌面原生层：把主窗口嫁接到资源管理器桌面、桌面图标显隐、图标位置读写。
//!
//! 对照 Electron（`desktop/full-desktop-mode-runtime.js` + `desktop-native-icon-layer-runtime.js`
//! + 内嵌 C#）：Electron 版通过 `SetParent` 把窗口挂到 WorkerW / Progman、用
//! `SendMessageTimeout + LVM_GETITEMPOSITION + ReadProcessMemory` 读写桌面图标位置，再用
//! 自绘图标层覆盖桌面。本模块只提供 Win32 原语；图标层绘制仍由前端负责。
//!
//! 约定：
//! - 所有函数在找不到桌面窗口时返回 `None` / `false`，不 panic；
//! - 跨进程消息统一 `SMTO_ABORTIFHUNG` + 1s 超时，防止 explorer 挂起时拖死宿主；
//! - 图标位置的远程缓冲区用完必须 `VirtualFreeEx`，本模块内闭环。

#![allow(dead_code)]

use serde_json::{json, Value};
use windows::core::{w, BOOL};
use windows::Win32::Foundation::RECT;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetSystemMetrics, GetWindow,
    GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, SendMessageTimeoutW, SendMessageW,
    SetParent, SetWindowPos, ShowWindow, GW_HWNDNEXT, HWND_TOP, SMTO_ABORTIFHUNG,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE,
    SW_HIDE, SW_SHOW,
};

const LVM_GETITEMCOUNT: u32 = 0x1000 + 4;
const LVM_GETITEMPOSITION: u32 = 0x1000 + 16;
const LVM_SETITEMPOSITION: u32 = 0x1000 + 15;
const SMTO_TIMEOUT_MS: u32 = 1000;

/// `MAKELPARAM(x, y)`：LVM_SETITEMPOSITION 用低 16 位 x、高 16 位 y。
pub fn make_item_lparam(x: i32, y: i32) -> isize {
    let low = (x as u16) as u32;
    let high = (y as u16) as u32;
    ((high << 16) | low) as isize
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

/// 桌面图标视图 `SHELLDLL_DefView`（可能挂在 Progman 下，也可能挂在某个 WorkerW 下）。
pub fn shell_view() -> Option<HWND> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).ok()?;
        if let Ok(view) = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None) {
            return Some(view);
        }
        // 资源管理器切过桌面后，SHELLDLL_DefView 会挂在某个 WorkerW 下面：逐个顶层窗口找。
        let mut found: Option<HWND> = None;
        let state = &mut found as *mut Option<HWND>;
        let _ = EnumWindows(Some(find_shell_view), LPARAM(state as isize));
        found
    }
}

extern "system" fn find_shell_view(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam 是 `shell_view` 里 `found` 的指针，枚举在函数返回前结束。
    unsafe {
        let slot = &mut *(lparam.0 as *mut Option<HWND>);
        if let Ok(view) = FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None) {
            *slot = Some(view);
            return BOOL(0); // 停止枚举
        }
        BOOL(1)
    }
}

/// 桌面图标 ListView（`SysListView32`，`SHELLDLL_DefView` 的子窗）。
pub fn icon_listview() -> Option<HWND> {
    let view = shell_view()?;
    unsafe { FindWindowExW(Some(view), None, w!("SysListView32"), None).ok() }
}

pub fn icon_count() -> i32 {
    match icon_listview() {
        Some(list) => unsafe {
            SendMessageW(list, LVM_GETITEMCOUNT, Some(WPARAM(0)), Some(LPARAM(0))).0 as i32
        },
        None => 0,
    }
}

pub fn icons_visible() -> bool {
    match shell_view() {
        Some(view) => unsafe { IsWindowVisible(view).as_bool() },
        None => true,
    }
}

/// 隐藏/恢复系统桌面图标（Electron 版在桌面模式里用自绘图标层替代系统图标）。
pub fn set_icons_visible(visible: bool) -> bool {
    let Some(view) = shell_view() else {
        return false;
    };
    let command = if visible { SW_SHOW } else { SW_HIDE };
    unsafe { ShowWindow(view, command).as_bool() || !visible }
}

/// 桌面壁纸宿主：图标视图所在 WorkerW 的**下一个** WorkerW（z 序更靠后，位于图标之下、
/// 壁纸之上）。找不到时退回 Progman —— 至少保证窗口在图标后面。
pub fn wallpaper_host() -> Option<HWND> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).ok()?;
        // 让 Explorer 生成 WorkerW（0x052C 是未公开消息，Explorer 收到后会创建/复用）。
        let _ = SendMessageTimeoutW(
            progman,
            0x052C,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            SMTO_TIMEOUT_MS,
            None,
        );
        let view = shell_view();
        let Some(view) = view else {
            return Some(progman);
        };
        // 从图标视图的父窗口开始沿 z 序往下找 WorkerW：第一个 WorkerW 且不含图标视图。
        let mut cursor = GetWindow(view, GW_HWNDNEXT);
        for _ in 0..64 {
            let Ok(hwnd) = cursor else { break };
            if hwnd.0.is_null() {
                break;
            }
            if class_name(hwnd) == "WorkerW"
                && FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None).is_err()
            {
                return Some(hwnd);
            }
            cursor = GetWindow(hwnd, GW_HWNDNEXT);
        }
        Some(progman)
    }
}

/// 把窗口挂到桌面壁纸宿主下（整桌模式：窗口成为桌面背景表面）。
pub fn pin_to_desktop(hwnd: isize) -> bool {
    let Some(host) = wallpaper_host() else {
        return false;
    };
    let window = HWND(hwnd as *mut std::ffi::c_void);
    unsafe { SetParent(window, Some(host)).is_ok() }
}

/// 解除整桌模式，把窗口重新挂回顶层（`SetParent(hwnd, None)`）。
pub fn unpin_from_desktop(hwnd: isize) -> bool {
    let window = HWND(hwnd as *mut std::ffi::c_void);
    unsafe { SetParent(window, None).is_ok() }
}

/// 读图标位置：跨进程 `LVM_GETITEMPOSITION`（远端缓冲区 + `ReadProcessMemory`）。
/// 返回 `(x, y)` 列表；explorer 不可写或没有桌面时返回空表。
pub fn read_icon_positions() -> Vec<(i32, i32)> {
    let Some(list) = icon_listview() else {
        return Vec::new();
    };
    let count = icon_count();
    if count <= 0 {
        return Vec::new();
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(list, Some(&mut pid));
    }
    if pid == 0 {
        return Vec::new();
    }
    let access =
        PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_QUERY_INFORMATION;
    let Ok(process) = (unsafe { OpenProcess(access, false, pid) }) else {
        return Vec::new();
    };
    let remote = unsafe {
        VirtualAllocEx(
            process,
            None,
            std::mem::size_of::<POINT>(),
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote.is_null() {
        unsafe {
            let _ = CloseHandle(process);
        }
        return Vec::new();
    }
    let mut positions = Vec::with_capacity(count as usize);
    for index in 0..count {
        let result = unsafe {
            SendMessageTimeoutW(
                list,
                LVM_GETITEMPOSITION,
                WPARAM(index as usize),
                LPARAM(remote as isize),
                SMTO_ABORTIFHUNG,
                SMTO_TIMEOUT_MS,
                None,
            )
        };
        if result.0 == 0 {
            continue;
        }
        let mut point = POINT { x: 0, y: 0 };
        let mut read = 0usize;
        let read_ok = unsafe {
            ReadProcessMemory(
                process,
                remote.cast(),
                (&mut point as *mut POINT).cast(),
                std::mem::size_of::<POINT>(),
                Some(&mut read),
            )
        };
        if read_ok.is_ok() && read == std::mem::size_of::<POINT>() {
            positions.push((point.x, point.y));
        }
    }
    unsafe {
        let _ = VirtualFreeEx(process, remote, 0, MEM_RELEASE);
        let _ = CloseHandle(process);
    }
    positions
}

/// 设置单个图标位置：`LVM_SETITEMPOSITION` 的 lParam 是坐标本身，无需远端内存。
pub fn set_icon_position(index: i32, x: i32, y: i32) -> bool {
    let Some(list) = icon_listview() else {
        return false;
    };
    if index < 0 || index >= icon_count() {
        return false;
    }
    let result = unsafe {
        SendMessageTimeoutW(
            list,
            LVM_SETITEMPOSITION,
            WPARAM(index as usize),
            LPARAM(make_item_lparam(x, y)),
            SMTO_ABORTIFHUNG,
            SMTO_TIMEOUT_MS,
            None,
        )
    };
    result.0 != 0
}

/// 窗口矩形（虚拟屏坐标，像素）。
#[derive(Clone, Copy, Default)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// 把窗口拉到整个虚拟屏（多显示器全拼），返回原矩形供退出时恢复。
pub fn fill_virtual_screen(hwnd: isize) -> Option<WindowRect> {
    let window = HWND(hwnd as *mut std::ffi::c_void);
    unsafe {
        let mut current = RECT::default();
        GetWindowRect(window, &mut current).ok()?;
        let previous = WindowRect {
            x: current.left,
            y: current.top,
            width: current.right - current.left,
            height: current.bottom - current.top,
        };
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        SetWindowPos(window, Some(HWND_TOP), x, y, width, height, SWP_NOACTIVATE).ok()?;
        Some(previous)
    }
}

pub fn restore_window_rect(hwnd: isize, rect: WindowRect) -> bool {
    let window = HWND(hwnd as *mut std::ffi::c_void);
    unsafe {
        SetWindowPos(
            window,
            Some(HWND_TOP),
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

/// 一次把当前桌面状态打包（诊断/状态回报用）。
pub fn desktop_status() -> Value {
    let host = wallpaper_host();
    json!({
        "shellView": shell_view().map(|h| h.0 as isize).unwrap_or(0),
        "iconListView": icon_listview().map(|h| h.0 as isize).unwrap_or(0),
        "iconCount": icon_count(),
        "iconsVisible": icons_visible(),
        "wallpaperHost": host.map(|h| h.0 as isize).unwrap_or(0),
        "wallpaperHostClass": host.map(class_name).unwrap_or_default(),
    })
}

#[repr(C)]
#[derive(Default)]
struct POINT {
    x: i32,
    y: i32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_lparam_layout_is_makelparam() {
        // x 低 16 位、y 高 16 位；负坐标按 16 位截断（Win32 MAKELPARAM 同语义）。
        assert_eq!(make_item_lparam(0x1234, 0x5678), 0x5678_1234);
        assert_eq!(make_item_lparam(320, 480), 480 * 65536 + 320);
    }

    #[test]
    fn shell_view_never_panics() {
        // 无桌面会话时返回 None；有桌面时返回有效句柄。这里只断言不 panic。
        let _ = shell_view();
        let _ = icon_listview();
        let _ = icon_count();
        let _ = icons_visible();
    }

    #[test]
    #[ignore = "需要真实桌面会话，CI/无头环境跳过"]
    fn probe_real_desktop() {
        let status = desktop_status();
        eprintln!("desktop status: {status}");
        assert!(
            status["shellView"].as_i64().unwrap_or(0) != 0,
            "no SHELLDLL_DefView"
        );
    }

    #[test]
    fn status_json_has_expected_shape() {
        let status = desktop_status();
        for key in [
            "shellView",
            "iconListView",
            "iconCount",
            "iconsVisible",
            "wallpaperHost",
        ] {
            assert!(status.get(key).is_some(), "missing {key}");
        }
    }
}
