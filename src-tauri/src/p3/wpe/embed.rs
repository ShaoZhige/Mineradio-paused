//! Win32：找窗 / 嵌入 / 解嵌 / 合成层圆角与就绪探测（从 `p3/wpe.rs` 拆出，行为不变）。

use super::*;

// ---------------------------------------------------------------------------
// Win32：找窗 / 嵌入 / 解嵌 / 圆角
// ---------------------------------------------------------------------------

pub(super) struct WindowSearch {
    pub(super) title: String,
    pub(super) found: isize,
}

pub(super) fn process_image_name(pid: u32) -> String {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(handle);
        if result.is_ok() {
            String::from_utf16_lossy(&buffer[..length as usize])
        } else {
            String::new()
        }
    }
}

pub(super) unsafe extern "system" fn enum_window_proc(
    hwnd: HWND,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::core::BOOL {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextW, GetWindowThreadProcessId};
    let search = &mut *(lparam.0 as *mut WindowSearch);
    let mut buffer = [0u16; 512];
    let length = GetWindowTextW(hwnd, &mut buffer);
    if length > 0 {
        let text = String::from_utf16_lossy(&buffer[..length as usize]);
        if text == search.title {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let image = process_image_name(pid).to_ascii_lowercase();
            if image.ends_with("wallpaper64.exe") || image.ends_with("wallpaper32.exe") {
                search.found = hwnd.0 as isize;
                return windows::core::BOOL(0);
            }
        }
    }
    windows::core::BOOL(1)
}

pub(super) fn wait_for_scene_window(title: &str, timeout: Duration) -> Option<isize> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    let deadline = Instant::now() + timeout;
    loop {
        let mut search = WindowSearch {
            title: title.to_string(),
            found: 0,
        };
        unsafe {
            let _ = EnumWindows(
                Some(enum_window_proc),
                LPARAM(&mut search as *mut WindowSearch as isize),
            );
        }
        if search.found != 0 {
            return Some(search.found);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

pub(super) fn embed_scene_window(
    child_raw: isize,
    host_raw: isize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    corner_radius: i32,
) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, IsWindow, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow,
        GWL_EXSTYLE, GWL_STYLE, HWND_TOP, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW,
        SW_SHOW, WS_CAPTION, WS_CHILD, WS_EX_APPWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP,
        WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
    };
    let child = HWND(child_raw as *mut core::ffi::c_void);
    let host = HWND(host_raw as *mut core::ffi::c_void);
    unsafe {
        if !IsWindow(Some(child)).as_bool() {
            return Err("WALLPAPER_ENGINE_WINDOW_GONE".to_string());
        }
        if !IsWindow(Some(host)).as_bool() {
            return Err("WALLPAPER_ENGINE_HOST_WINDOW_GONE".to_string());
        }
        let style = GetWindowLongPtrW(child, GWL_STYLE);
        let ex_style = GetWindowLongPtrW(child, GWL_EXSTYLE);
        let remove = (WS_POPUP.0
            | WS_CAPTION.0
            | WS_THICKFRAME.0
            | WS_SYSMENU.0
            | WS_MINIMIZEBOX.0
            | WS_MAXIMIZEBOX.0) as isize;
        let mut new_style = style & !remove;
        new_style |= (WS_CHILD.0 | WS_VISIBLE.0) as isize;
        SetWindowLongPtrW(child, GWL_STYLE, new_style);
        SetWindowLongPtrW(child, GWL_EXSTYLE, ex_style & !(WS_EX_APPWINDOW.0 as isize));
        let _ = SetParent(child, Some(host));
        let result = SetWindowPos(
            child,
            Some(HWND_TOP),
            x,
            y,
            width,
            height,
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        if result.is_err() {
            return Err("WALLPAPER_ENGINE_EMBED_FAILED".to_string());
        }
        let _ = ShowWindow(child, SW_SHOW);
    }
    apply_window_corner_radius(child_raw, corner_radius);
    Ok(())
}

pub(super) fn apply_window_corner_radius(child_raw: isize, corner_radius: i32) {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
    let child = HWND(child_raw as *mut core::ffi::c_void);
    let preference: u32 = if corner_radius > 0 { 2 } else { 1 };
    unsafe {
        let _ = DwmSetWindowAttribute(
            child,
            DWMWINDOWATTRIBUTE(33),
            &preference as *const u32 as *const core::ffi::c_void,
            4,
        );
    }
    let border_color: u32 = 0xFFFF_FFFE;
    unsafe {
        let _ = DwmSetWindowAttribute(
            child,
            DWMWINDOWATTRIBUTE(34),
            &border_color as *const u32 as *const core::ffi::c_void,
            4,
        );
    }
}

pub(super) fn unembed_scene_window(child_raw: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetParent, SetWindowLongPtrW, ShowWindow, GWL_STYLE, SW_HIDE,
        WS_CAPTION, WS_CHILD, WS_POPUP, WS_THICKFRAME, WS_VISIBLE,
    };
    let child = HWND(child_raw as *mut core::ffi::c_void);
    unsafe {
        let style = GetWindowLongPtrW(child, GWL_STYLE);
        let mut new_style = style & !((WS_CHILD.0 | WS_VISIBLE.0) as isize);
        new_style |= (WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0) as isize;
        SetWindowLongPtrW(child, GWL_STYLE, new_style);
        let _ = SetParent(child, None);
        let _ = ShowWindow(child, SW_HIDE);
    }
}

// ---------------------------------------------------------------------------
// 圆角裁切：半径跟应用外壳一致（0..120 DIP × DPI 缩放），在最大化/全屏/整桌模式下归零。
// ---------------------------------------------------------------------------

pub(super) fn window_fills_monitor(host: HWND) -> bool {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(host, &mut rect).is_err() {
            return false;
        }
        let monitor = MonitorFromWindow(host, MONITOR_DEFAULTTONEAREST);
        if monitor.is_invalid() {
            return false;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        let monitor_rect = info.rcMonitor;
        rect.left <= monitor_rect.left
            && rect.top <= monitor_rect.top
            && rect.right >= monitor_rect.right
            && rect.bottom >= monitor_rect.bottom
    }
}

/// 计算宿主窗口此刻该用的壁纸合成层圆角（物理像素）。最大化为全屏/整桌模式时是 0。
pub(super) fn host_corner_radius(
    host_hwnd: isize,
    wallpaper_mode: bool,
    desktop_mode_pinned: bool,
) -> u32 {
    let dip = crate::p3::window::current_corner_radius();
    // 整桌模式窗口铺满桌面，没有「窗口圆角」可言；壁纸模式窗口仍是普通浮窗，
    // 必须保留圆角——否则合成层退化成方角，页面透明时壁纸方角会露在圆角外面。
    if dip == 0 || host_hwnd == 0 || desktop_mode_pinned {
        return 0;
    }
    let host = HWND(host_hwnd as *mut core::ffi::c_void);
    unsafe {
        if !wallpaper_mode && (IsZoomed(host).as_bool() || window_fills_monitor(host)) {
            return 0;
        }
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(host);
        let scale = if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 };
        (f64::from(dip) * scale).round().clamp(0.0, 512.0) as u32
    }
}

/// 把「当前宿主圆角」推给活着的合成层（窗口在最大化/全屏/整桌模式之间切换、
/// 或用户拖圆角滑块时调用）。幂等，没有会话时什么都不做。
pub(crate) fn refresh_host_corner_radius() {
    let (host_hwnd, wallpaper_mode, desktop_mode_pinned) = {
        let state = lock_state();
        let host_hwnd = state
            .session
            .as_ref()
            .map(|session| session.host_hwnd)
            .unwrap_or(0);
        (
            host_hwnd,
            state.wallpaper_mode_enabled,
            state.desktop_mode_pinned,
        )
    };
    if host_hwnd == 0 {
        return;
    }
    let radius = host_corner_radius(host_hwnd, wallpaper_mode, desktop_mode_pinned);
    let mut state = lock_state();
    let Some(session) = state.session.as_mut() else {
        return;
    };
    if session.corner_radius == radius {
        return;
    }
    if let Some(surface) = session.surface.as_ref() {
        surface.set_corner_radius(radius);
    }
    session.corner_radius = radius;
    session.rounded = radius > 0;
}

/// 合成层探测：DWM 合成可用即说明 `wpe_surface` 能建分层窗口 + 注册缩略图。
///
/// 保留 `MINERADIO_WPE_NATIVE_EMBED=1` 作为调试强制开关（跳过探测直接走原生路径；
/// 若合成层仍创建失败，`start_native_scene` 会退回旧的 SetParent 嵌入）。
pub(super) fn capture_host_ready() -> bool {
    if std::env::var("MINERADIO_WPE_NATIVE_EMBED")
        .map(|value| value == "1")
        .unwrap_or(false)
    {
        return true;
    }
    wpe_surface::composition_available()
}
