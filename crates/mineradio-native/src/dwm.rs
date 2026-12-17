//! DWM 薄封装：圆角偏好、边框色、live thumbnail。
//!
//! 对应 Electron 版里散在 `desktop/main.js`、`wallpaper-engine-runtime.js`、
//! `full-desktop-mode-runtime.js` 的几处 `DwmSetWindowAttribute` / DWM 缩略图调用。
//! 全部按「失败降级」处理：拿不到 DWM 时返回 `false`，调用方回到 CSS 圆角 / 封面图。
//!
//! ## 属性编号
//!
//! `DWMWA_WINDOW_CORNER_PREFERENCE = 33`（Windows 11 起）与
//! `DWMWA_BORDER_COLOR = 34` 在 SDK 的 `dwmapi.h` 里是枚举；windows crate 0.62 的
//! `DWMWINDOWATTRIBUTE` 是新类型，这里直接用数值，避免依赖枚举变体的名字。
//!
//! - 圆角偏好：`DWMWCP_DEFAULT=0`、`DWMWCP_DONOTROUND=1`、`DWMWCP_ROUND=2`、
//!   `DWMWCP_ROUNDSMALL=3`；Electron 版的窗口圆角是前端 CSS 自绘，这里只在
//!   「无边框窗口 + 用户开了圆角」时把系统合成层也切成圆角，避免直角外框露出来。
//! - 边框色：`0xFFFFFFFE` 是「不画边框」（Windows 11 的 `DWMWA_COLOR_NONE`）。

use core::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmRegisterThumbnail, DwmSetWindowAttribute,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWMNCRP_DISABLED,
    DWMWA_NCRENDERING_POLICY, DWMWINDOWATTRIBUTE, DWM_THUMBNAIL_PROPERTIES,
};
use windows::Win32::Graphics::Gdi::{RedrawWindow, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GetWindowLongPtrW, SetWindowLongPtrW, GWLP_WNDPROC,
    WM_NCACTIVATE, WM_NCPAINT,
};

/// `DWMWA_WINDOW_CORNER_PREFERENCE`
const ATTR_CORNER_PREFERENCE: u32 = 33;
/// `DWMWA_BORDER_COLOR`
const ATTR_BORDER_COLOR: u32 = 34;
/// `DWMWA_COLOR_NONE`：让 DWM 不画 1px 边框。
pub const BORDER_COLOR_NONE: u32 = 0xFFFF_FFFE;
/// `DWMWCP_ROUND`
const CORNER_ROUND: u32 = 2;
/// `DWMWCP_DONOTROUND`
const CORNER_DONOTROUND: u32 = 1;

/// 判断当前窗口是否还残留「DWM 扩展边框标题栏」需要重剥。
///
/// 焦点切换时 DWM 可能按缓存的 frame 重画非客户区；但如果窗口样式位和客户区
/// 几何都还是剥过的状态，就没必要再走 `strip_caption`（它会 `SetWindowPos
/// FRAMECHANGED` + 强制重绘，用户会看到整窗闪一下）。只在真的需要时付这个代价。
pub fn caption_strip_needed(raw: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowLongPtrW, GetWindowRect, GWL_STYLE, WS_CAPTION, WS_MAXIMIZEBOX,
        WS_MINIMIZEBOX, WS_SYSMENU,
    };
    if raw == 0 {
        return false;
    }
    let hwnd = hwnd(raw);
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let caption_bits =
            (WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0) as isize;
        if style & caption_bits != 0 {
            return true;
        }
        let mut window_rect = RECT::default();
        let mut client_rect = RECT::default();
        if GetWindowRect(hwnd, &mut window_rect).is_err()
            || GetClientRect(hwnd, &mut client_rect).is_err()
        {
            return true;
        }
        let extra_width =
            (window_rect.right - window_rect.left) - (client_rect.right - client_rect.left);
        let extra_height =
            (window_rect.bottom - window_rect.top) - (client_rect.bottom - client_rect.top);
        extra_width > 2 || extra_height > 2
    }
}

/// `WM_NCUAHDRAWCAPTION` / `WM_NCUAHDRAWFRAME`：Windows 8+ 的 UAH 非客户区绘制通道，
/// SDK 头文件没有公开这两个常量名，这里按 `winuser.h` 的实际取值写死。
const WM_NCUAHDRAWCAPTION: u32 = 0x00AE;
const WM_NCUAHDRAWFRAME: u32 = 0x00AF;

/// 判断一条消息是否属于「系统会重画原生边框/标题栏」的消息，需要直接吞掉。
///
/// - `WM_NCACTIVATE`：窗口激活/失活时，`DefWindowProc` 会按缓存的 frame 重画
///   非客户区（原生标题栏 + 1px 边框）。返回 `TRUE(1)` 且不转发，等于告诉系统
///   「客户区状态没变，别重画」。
/// - `WM_NCPAINT`：非客户区由前端自绘，系统不需要画（返回 0）。
/// - `WM_NCUAHDRAWCAPTION` / `WM_NCUAHDRAWFRAME`：UAH 标题栏/边框绘制请求，
///   返回 0 即拒绝绘制。
///
/// 失焦的触发源有很多（点桌面/点别的窗口/Alt+Tab/任务栏/右键桌面/弹窗/锁屏…），
/// 它们最终都汇成 `WM_NCACTIVATE` 这一条消息；在这里统一吞掉，不需要针对每种
/// 失焦场景做特例守卫。
fn frameless_message_result(msg: u32) -> Option<isize> {
    match msg {
        WM_NCACTIVATE => Some(1),
        WM_NCPAINT | WM_NCUAHDRAWCAPTION | WM_NCUAHDRAWFRAME => Some(0),
        _ => None,
    }
}

/// 安装钩子前的原始 WndProc（Tauri/tao 的窗口过程）。
static ORIGINAL_WNDPROC: AtomicIsize = AtomicIsize::new(0);

/// 无边框窗口的 WndProc 钩子：吞掉会让系统重画非客户区的消息，其余全部转发给
/// 原始窗口过程（保留 tao 的输入/尺寸/焦点处理）。
unsafe extern "system" fn frameless_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(result) = frameless_message_result(msg) {
        return LRESULT(result);
    }
    let original = ORIGINAL_WNDPROC.load(Ordering::Relaxed);
    if original == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    // 只做「取回原 WndProc 指针 → 转发」的用途：装入的是上面 SetWindowLongPtrW
    // 存进去的同一个函数指针。
    let original: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
        core::mem::transmute(original);
    CallWindowProcW(Some(original), hwnd, msg, wparam, lparam)
}

/// 给无边框窗口装一个进程内的 WndProc 钩子，从根本上阻止系统在失焦/激活时
/// 重画原生标题栏和边框。
///
/// 背景：Tauri/tao 的无边框窗口（`decorations(false)`）在 Windows 上仍会在
/// 失焦瞬间由 DWM 重画一次非客户区（`WM_NCACTIVATE` 走 `DefWindowProc`），
/// 透明页面（整桌模式 / 壁纸引擎 DWM 合成）下就会露出浅灰蓝的原生标题栏
/// 「Mineradio」和 1px 边框。之前靠 `strip_caption` 在每次焦点变化时重剥，
/// 会触发 `SWP_FRAMECHANGED` + `RedrawWindow`，用户会看到整窗闪一下；而且
/// 只要某条失焦路径没有触发窗口事件（例如右键桌面菜单、模态弹窗、锁屏），
/// 边框就会稳定出现。这里在消息入口处直接截断，覆盖所有失焦来源。
///
/// 返回 `false` 表示句柄无效或取不到原始 WndProc（调用方退回旧的重剥逻辑即可）。
pub fn install_frameless_proc(raw: isize) -> bool {
    if raw == 0 {
        return false;
    }
    let hwnd = hwnd(raw);
    unsafe {
        if ORIGINAL_WNDPROC.load(Ordering::Relaxed) != 0 {
            // 已经装过：重复调用幂等。
            return true;
        }
        let original = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        if original == 0 {
            return false;
        }
        ORIGINAL_WNDPROC.store(original, Ordering::Relaxed);
        let hook: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
            frameless_wnd_proc;
        let previous = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, hook as usize as isize);
        if previous == 0 {
            ORIGINAL_WNDPROC.store(0, Ordering::Relaxed);
            return false;
        }
        true
    }
}

/// `DWM_TNP_*` 标志（`dwmapi.h`）。
const TNP_RECTDESTINATION: u32 = 0x0000_0001;
const TNP_RECTSOURCE: u32 = 0x0000_0002;
const TNP_OPACITY: u32 = 0x0000_0004;
const TNP_VISIBLE: u32 = 0x0000_0008;
const TNP_SOURCECLIENTAREAONLY: u32 = 0x0000_0010;

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

/// 设置窗口圆角偏好。`rounded=false` 时切成直角（全屏 / 最大化 / 用户关圆角）。
///
/// 返回 `false` 表示系统不支持（Windows 10 上 `DwmSetWindowAttribute` 对 33 号属性
/// 返回 `E_INVALIDARG`），调用方应继续用 CSS 圆角，不要当成错误。
pub fn set_corner_preference(raw: isize, rounded: bool) -> bool {
    if raw == 0 {
        return false;
    }
    let preference: u32 = if rounded {
        CORNER_ROUND
    } else {
        CORNER_DONOTROUND
    };
    unsafe {
        DwmSetWindowAttribute(
            hwnd(raw),
            DWMWINDOWATTRIBUTE(ATTR_CORNER_PREFERENCE as i32),
            &preference as *const u32 as *const core::ffi::c_void,
            core::mem::size_of::<u32>() as u32,
        )
        .is_ok()
    }
}

/// 设置 DWM 边框颜色。`0xFFFFFFFE` = 不画边框。
///
/// Windows 11 的无边框窗口在失去焦点时会由 DWM 画一条 1px 边框；Electron 版靠
/// `frame:false` + CSS 边框解决，这里把系统边框一并关掉，避免两套边框叠在一起。
pub fn set_border_color(raw: isize, color: u32) -> bool {
    if raw == 0 {
        return false;
    }
    unsafe {
        DwmSetWindowAttribute(
            hwnd(raw),
            DWMWINDOWATTRIBUTE(ATTR_BORDER_COLOR as i32),
            &color as *const u32 as *const core::ffi::c_void,
            core::mem::size_of::<u32>() as u32,
        )
        .is_ok()
    }
}

/// 一次把「圆角 + 无边框色」设好，返回两项里是否有任意一项成功。
pub fn apply_borderless_look(raw: isize, rounded: bool) -> bool {
    let corner = set_corner_preference(raw, rounded);
    let border = set_border_color(raw, BORDER_COLOR_NONE);
    corner || border
}

/// 去掉窗口的标题栏样式（`WS_CAPTION` / 系统菜单 / 最小化 / 最大化按钮）。
///
/// 背景：Tauri 2 在 Windows 上即使 `decorations(false)`，窗口样式里仍保留
/// `WS_CAPTION`（靠 `WM_NCCALCSIZE` 把非客户区压成 0 来实现无边框）。普通
/// 窗口形态下页面内容盖住标题栏区域，看不出问题；整桌模式的透明覆盖层在
/// 某些尺寸/状态切换（`set_fullscreen(false)` + 全屏 `set_size`）之后
/// `WM_NCCALCSIZE` 会重新留出非客户区，DWM 就把灰色标题栏 + 「Mineradio」
/// 画在壁纸上方（用户反馈：顶部一条灰蓝色横线，时有时无）。
///
/// 这里把标题栏相关样式位直接去掉并 `SWP_FRAMECHANGED`，让系统不再绘制标题
/// 栏；应用自己的窗口按钮全是前端 DOM 自绘，不依赖这些样式位。
///
/// 返回 `false` 仅表示句柄无效。
pub fn strip_caption(raw: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_CAPTION, WS_MAXIMIZEBOX,
        WS_MINIMIZEBOX, WS_SYSMENU,
    };

    if raw == 0 {
        return false;
    }
    let hwnd = hwnd(raw);
    unsafe {
        // 关键：Tauri/wry 在 Windows 上会做 `DwmExtendFrameIntoClientArea(-1)`，
        // 让客户区覆盖整个窗口。DWM 因此在客户区顶部再画一遍标题栏文字
        // （「Mineradio」灰蓝色横线），页面在该处是透明的，所以壁纸/桌面图标
        // 之上会夹着这条标题栏。实测 `NCRENDERING_POLICY` 与去 `WS_CAPTION`
        // 都不足以让 DWM 停止绘制，必须把扩展边框本身收回：
        // `DwmExtendFrameIntoClientArea(hwnd, {0,0,0,0})`。收回后逐像素透明
        // 仍然有效（wry 的透明走 DWM 合成，不依赖这段扩展边框）。
        let nc_policy: i32 = DWMNCRP_DISABLED.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            &nc_policy as *const i32 as *const core::ffi::c_void,
            core::mem::size_of::<i32>() as u32,
        );
        let no_frame = MARGINS::default();
        let _ = DwmExtendFrameIntoClientArea(hwnd, &no_frame);
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let remove = (WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0) as isize;
        let stripped = style & !remove;
        if stripped != style {
            SetWindowLongPtrW(hwnd, GWL_STYLE, stripped);
        }
        // 注意：`SWP_FRAMECHANGED` 必须每次都发，不能只在样式位变化时发。
        // DWM 会在窗口 resize/全屏切换后按缓存的 frame 重画一次标题栏；
        // 只改样式位而不强制重算 frame，DWM 就会继续画那条「Mineradio」灰条。
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        // 让 DWM 立刻重画非客户区（实测只发 SWP_FRAMECHANGED 不够，
        // 不主动 invalidate 时上一次缓存的标题栏还会被合成上来）。
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_FRAME | RDW_UPDATENOW,
        );
        true
    }
}

// ===========================================================================
// DWM live thumbnail
// ===========================================================================

/// 一个已注册的 DWM 缩略图。`unregister` 前不能重复注册同一对窗口（DWM 返回
/// `DWM_E_COMPOSITIONDISABLED` / 已存在），句柄用 `isize` 保存，和 windows crate 的
/// `DwmRegisterThumbnail` 返回值一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thumbnail(isize);

impl Thumbnail {
    /// 把 `source` 的实时画面缩略到 `destination` 里。
    ///
    /// 注意：调用方必须在同一桌面会话里，且目标窗口不能最小化；桌面模式把
    /// explorer 的桌面窗口当 destination 时，源窗口（壁纸引擎）即使被挡住也能继续
    /// 输出，这是 DWM 缩略图相对「抓帧」的优势。
    pub fn register(destination: isize, source: isize) -> Option<Self> {
        if destination == 0 || source == 0 {
            return None;
        }
        unsafe {
            DwmRegisterThumbnail(hwnd(destination), hwnd(source))
                .ok()
                .filter(|id| *id != 0)
                .map(Self)
        }
    }

    /// 同 [`Thumbnail::register`]，但把 DWM 的 HRESULT 带出来，供合成层把失败原因写进
    /// 状态/日志（`DwmRegisterThumbnail` 成功时 HRESULT 是 `S_OK`）。
    pub fn register_checked(destination: isize, source: isize) -> Result<Self, String> {
        if destination == 0 || source == 0 {
            return Err("DwmRegisterThumbnail skipped: null window handle".to_string());
        }
        unsafe {
            match DwmRegisterThumbnail(hwnd(destination), hwnd(source)) {
                Ok(id) if id != 0 => Ok(Self(id)),
                Ok(_) => Err("DwmRegisterThumbnail returned a zero thumbnail id".to_string()),
                Err(error) => Err(format!(
                    "DwmRegisterThumbnail failed: 0x{:08X}",
                    error.code().0 as u32
                )),
            }
        }
    }

    /// 更新缩略图属性：目标矩形、源矩形、不透明度与可见性。
    ///
    /// `destination`/`source` 用 `None` 表示不改（不设对应 `DWM_TNP_*` 标志），
    /// 与 Electron 版里「只挪位置不动内容」的调用形态一致。
    pub fn update(
        &self,
        destination: Option<(i32, i32, i32, i32)>,
        source: Option<(i32, i32, i32, i32)>,
        opacity: Option<u8>,
        visible: Option<bool>,
    ) -> bool {
        if self.0 == 0 {
            return false;
        }
        let mut flags = TNP_SOURCECLIENTAREAONLY;
        let mut properties = DWM_THUMBNAIL_PROPERTIES::default();
        if let Some((left, top, right, bottom)) = destination {
            flags |= TNP_RECTDESTINATION;
            properties.rcDestination = RECT {
                left,
                top,
                right,
                bottom,
            };
        }
        if let Some((left, top, right, bottom)) = source {
            flags |= TNP_RECTSOURCE;
            properties.rcSource = RECT {
                left,
                top,
                right,
                bottom,
            };
        }
        if let Some(value) = opacity {
            flags |= TNP_OPACITY;
            properties.opacity = value;
        }
        if let Some(value) = visible {
            flags |= TNP_VISIBLE;
            properties.fVisible = windows::core::BOOL::from(value);
        }
        properties.dwFlags = flags;
        unsafe { DwmUpdateThumbnailProperties(self.0, &properties).is_ok() }
    }

    /// 注册后在目标窗口里立刻显示（默认属性是隐藏的）。
    pub fn show(&self, destination: (i32, i32, i32, i32)) -> bool {
        self.update(Some(destination), None, Some(255), Some(true))
    }

    pub fn hide(&self) -> bool {
        self.update(None, None, None, Some(false))
    }

    pub fn unregister(self) -> bool {
        if self.0 == 0 {
            return false;
        }
        unsafe { DwmUnregisterThumbnail(self.0).is_ok() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_handles_are_rejected_without_panicking() {
        assert!(!set_corner_preference(0, true));
        assert!(!set_border_color(0, BORDER_COLOR_NONE));
        assert!(Thumbnail::register(0, 0).is_none());
    }

    #[test]
    fn borderless_look_never_panics_on_bogus_window() {
        // 传一个不存在的句柄：DWM 返回错误，函数应返回 false 而不是崩。
        assert!(!apply_borderless_look(0x1234, true));
    }

    #[test]
    fn frameless_frame_messages_are_swallowed() {
        // 失焦/激活会走 WM_NCACTIVATE；NCPAINT / UAH 绘制请求同样被拦掉。
        assert_eq!(frameless_message_result(WM_NCACTIVATE), Some(1));
        assert_eq!(frameless_message_result(WM_NCPAINT), Some(0));
        assert_eq!(frameless_message_result(WM_NCUAHDRAWCAPTION), Some(0));
        assert_eq!(frameless_message_result(WM_NCUAHDRAWFRAME), Some(0));
        // 其它消息必须原样放行给 tao 的窗口过程。
        assert_eq!(frameless_message_result(0x0201), None); // WM_LBUTTONDOWN
        assert_eq!(frameless_message_result(0x0005), None); // WM_SIZE
    }

    #[test]
    fn install_frameless_proc_rejects_invalid_handles() {
        assert!(!install_frameless_proc(0));
        assert!(!install_frameless_proc(0x1234));
    }
}
