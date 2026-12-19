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

mod commands;
mod host;
mod pure;

use serde_json::{json, Value};

pub use commands::{parse_control_line, ControlCommand};
pub use host::{
    apply_list_view_background, apply_list_view_transparency, attach_main_to_icon_host,
    capture_list_view_snapshot, detach_main_from_icon_host, find_icon_host, host_is_current,
    keep_main_at_bottom, list_view_visible, repair_icon_layer_leak, restore_list_view,
    set_icons_visible, shell_view, show_list_view, show_no_activate, AttachAck, IconHost,
    LayeredAttrs, ListViewSnapshot,
};
pub use pure::{
    dip_rect_to_physical, icon_hit_test, normalize_controller_zone, parse_item_lparam,
    physical_rect_to_dip, sanitize_reason, sanitize_shields, sort_icons_row_major, LockState,
    PointerRoute, Rect,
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

    /// 还原快照（进程退出/桌面模式退出）。
    pub fn restore(&mut self) -> Result<(), NativeError> {
        restore_list_view(&self.host, &self.snapshot)?;
        self.transparency_applied = false;
        self.background_keyed = false;
        self.desktop_icons_visible = self.snapshot.visible;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
