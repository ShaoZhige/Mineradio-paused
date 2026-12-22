//! WPE 会话状态与全局状态锁（从 `p3/wpe.rs` 拆出，行为/字段不变）。

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use serde_json::{Map, Value};

use mineradio_native::wpe_capture::CaptureSession;
use mineradio_native::wpe_surface::WpeSurface;

#[derive(Clone)]
pub(super) struct VisualState {
    pub(super) opacity: f64,
    pub(super) position_x: f64,
    pub(super) position_y: f64,
    pub(super) scale: f64,
}

impl Default for VisualState {
    fn default() -> Self {
        VisualState {
            opacity: 1.0,
            position_x: 0.0,
            position_y: 0.0,
            scale: 1.0,
        }
    }
}

#[derive(Clone)]
pub(super) struct Session {
    pub(super) id: String,
    pub(super) session_id: String,
    pub(super) source_id: String,
    pub(super) host_hwnd: isize,
    pub(super) width: i64,
    pub(super) height: i64,
    pub(super) fps: i64,
    pub(super) location_title: String,
    pub(super) child_hwnd: isize,
    pub(super) embedded: bool,
    pub(super) aligned: bool,
    pub(super) rounded: bool,
    pub(super) capture_ready: bool,
    pub(super) dwm_active: bool,
    pub(super) glass_ready: bool,
    pub(super) glass_active: bool,
    /// 静音属性是否已被 WE 确认（`applyProperties` 成功返回）。
    pub(super) audio_muted: bool,
    pub(super) audio_mute_command_count: u32,
    /// 用户对当前壁纸的期望：true=静音（默认），false=允许该壁纸出声。
    pub(super) audio_mute_enabled: bool,
    /// 期望每次切换自增，后台线程据此丢弃/覆盖旧命令的结果。
    pub(super) audio_mute_revision: u64,
    /// 最近一次成功下发的静音属性 JSON（用于去重/日志）。
    pub(super) mute_payload_key: String,
    /// 从 Wallpaper Engine `config.json` 读到的用户属性（已按 manifest 描述符过滤）。
    /// 与静音属性合并后由同一条 `applyProperties` 下发；空表示没有可回放的配置。
    pub(super) user_properties: Map<String, Value>,
    /// 当前应用在合成层上的圆角半径（物理像素，0 = 直角）。
    pub(super) corner_radius: u32,
    pub(super) visual: VisualState,
    pub(super) pointer: Option<(u32, u32)>,
    /// DWM 缩略图合成层（窗口模式）。`None` = 没有合成层（走 SetParent 调试路径或已销毁）。
    pub(super) surface: Option<Arc<WpeSurface>>,
    /// 捕获渲染（capture-worker）会话：GDI 抓帧 + 本地 MJPEG 推流。`Some` 时走屏幕捕获模式，
    /// 不显示 DWM 缩略图（页面用 `<img src=stream_url>` 呈现壁纸画面）。
    pub(super) capture: Arc<Mutex<Option<CaptureSession>>>,
}

pub(super) struct WpeState {
    pub(super) session: Option<Session>,
    pub(super) bounds_revision: u64,
    pub(super) last_bounds: Option<(i32, i32, i32, i32)>,
    pub(super) minimized: Option<bool>,
    pub(super) wallpaper_mode_enabled: bool,
    /// 整桌模式：窗口已挂到桌面壁纸宿主（WorkerW）下。
    pub(super) desktop_mode_pinned: bool,
    /// 完整桌面模式接管背景期间挂起应用内 WE，退出后由渲染层按新窗口尺寸重开。
    /// 对应 Electron 的 `wallpaperEngineDesktopBackdropSuspended`。
    pub(super) desktop_backdrop_suspended: bool,
}

pub(super) static WPE_STATE: OnceLock<Mutex<WpeState>> = OnceLock::new();

pub(super) fn lock_state() -> MutexGuard<'static, WpeState> {
    WPE_STATE
        .get_or_init(|| {
            Mutex::new(WpeState {
                session: None,
                bounds_revision: 0,
                last_bounds: None,
                minimized: None,
                wallpaper_mode_enabled: false,
                desktop_mode_pinned: false,
                desktop_backdrop_suspended: false,
            })
        })
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
