//! 整桌模式（P4-6）的 main-process 移植：`#[tauri::command]` 集合 + 状态机。
//!
//! 对照 Electron `desktop/full-desktop-mode-runtime.js`（编排/状态/恢复）+ `main.js` 的
//! IPC 注册（`desktop/ipc-desktop-mode.js`）+ `desktop/desktop-icons.js`（遗留图标层修复）。
//!
//! ## 两种运行模式
//!
//! - `overlay`（默认，忠于 `desktop/main.js:555` 的 `overlayMode: true`）：
//!   窗口就是一块全屏透明覆盖层（`set_position` 到显示器原点 + `set_size` 到显示器
//!   **物理**尺寸），**不** `SetParent`、**不**改 Explorer 图标 ListView 的样式；
//!   桌面壁纸与图标透过它可见。图标显隐用 `ShowWindow(SysListView32)`。
//! - `coexist`（`payload.mode === 'coexist'`，对齐 Electron 的非 overlay 分支与内嵌
//!   C# guard）：主窗 `SetParent` 到 `SHELLDLL_DefView` + `SetWindowPos(HWND_BOTTOM)`，
//!   图标 ListView 快照 → `WS_EX_LAYERED` + `LWA_COLORKEY` + `LVM_SETBKCOLOR 0`
//!   （背景键透明、图标仍由 Explorer 绘制），退出时按快照还原。
//!
//! ## 与 p3 其它模块的分工
//!
//! - `p3::window` 已经拥有并注册了 `set_desktop_software_locked`、
//!   `set_desktop_controller_zone`、`update_desktop_pointer_route`、
//!   `request_desktop_keyboard_focus`、`desktop_bridge_state`。本模块**不重复实现**
//!   这些命令：指针路由每 60ms 读一次 `desktop_bridge_state`（软件锁 + 控制器 hover），
//!   据此调 `set_ignore_cursor_events`，等价于 Electron 的 `applyInteractivePointerRoute`。
//! - `p3::wpe` 的 `wallpaper_mode_*` 仍保留（非桌面 backdrop 走它）；`commands_p3_desktop.js`
//!   把 `backdrop:'desktop'` 的调用来这里，两者状态不会再互相踩（wpe 的旧桌面分支需要
//!   按报告里的清单删掉）。
//!
//! ## 失败降级
//!
//! 一切 Win32/窗口 API 失败都不 panic：状态机落到 `error*` 相位，`status.lastError`
//! 报 `FULL_DESKTOP_*` / `DESKTOP_ICON_*` / `WALLPAPER_*` 错误码（与 JS 同名）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

use mineradio_native::desktop_mode as native;
use mineradio_native::desktop_mode::{IconHost, IconLayerGuard, PointerRoute, Rect};

const MAIN_WINDOW_LABEL: &str = "main";
/// 渲染端 `syncDesktopControllerPointerPoll()` 的采样周期。
const POINTER_POLL_MS: u64 = 60;
/// 图标层 guard 的保序周期（压底 + 身份校验）。
const GUARD_POLL_MS: u64 = 250;
/// 崩溃遗留标记（desktop-icons.js 的 `mineradio-desktop-icons-hidden.flag`）。
const ICONS_HIDDEN_MARKER: &str = "mineradio-desktop-icons-hidden.flag";

static POINTER_POLL_RUNNING: AtomicBool = AtomicBool::new(false);
static GUARD_POLL_RUNNING: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
// 状态
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DesktopMode {
    #[default]
    Disabled,
    Overlay,
    Coexist,
}

impl DesktopMode {
    fn icon_layer_mode(self) -> &'static str {
        match self {
            DesktopMode::Overlay => "transparent-overlay",
            DesktopMode::Coexist => "explorer-layered-colorkey",
            DesktopMode::Disabled => "disabled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct DisplayState {
    display_id: u32,
    scale: f64,
    /// DIP 下的显示器矩形（`status.bounds`）。
    dip_bounds: Rect,
    /// 物理像素下的显示器矩形（`set_position`/`set_size`、图标层定位都用它）。
    physical_bounds: Rect,
    /// 工作区（DIP）。Tauri 的 `Monitor` 不暴露 work_area，暂时 = bounds。
    work_area: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowSnapshot {
    bounds: Rect,
    resizable: bool,
    maximized: bool,
    fullscreen: bool,
    minimized: bool,
}

impl Default for WindowSnapshot {
    fn default() -> Self {
        Self {
            bounds: Rect::default(),
            resizable: true,
            maximized: false,
            fullscreen: false,
            minimized: false,
        }
    }
}

#[derive(Debug)]
struct ModeRuntime {
    enabled: bool,
    interactive: bool,
    phase: &'static str,
    generation: u64,
    last_error: String,
    mode: DesktopMode,
    window_id: String,
    native_window_id: isize,
    display: DisplayState,
    snapshot: WindowSnapshot,
    /// coexist 模式下的图标层 guard（含 ListView 快照）。
    guard: Option<IconLayerGuard>,
    desktop_icons_visible: bool,
    icons_explicit: bool,
    icons_hidden_by_us: bool,
    software_locked: bool,
    pointer: PointerRoute,
    shields: Vec<Rect>,
    shield_viewport: Rect,
    restore_unconfirmed: bool,
    ignore_mouse_events: Option<bool>,
}

impl Default for ModeRuntime {
    fn default() -> Self {
        Self {
            enabled: false,
            interactive: false,
            phase: "disabled",
            generation: 0,
            last_error: String::new(),
            mode: DesktopMode::Disabled,
            window_id: MAIN_WINDOW_LABEL.to_string(),
            native_window_id: 0,
            display: DisplayState::default(),
            snapshot: WindowSnapshot::default(),
            guard: None,
            desktop_icons_visible: true,
            icons_explicit: false,
            icons_hidden_by_us: false,
            software_locked: false,
            pointer: PointerRoute::default(),
            shields: Vec::new(),
            shield_viewport: Rect::default(),
            restore_unconfirmed: false,
            ignore_mouse_events: None,
        }
    }
}

fn runtime() -> &'static Mutex<ModeRuntime> {
    static RUNTIME: OnceLock<Mutex<ModeRuntime>> = OnceLock::new();
    RUNTIME.get_or_init(|| Mutex::new(ModeRuntime::default()))
}

/// 中毒也不 panic：`ModeRuntime` 只有普通数据，恢复后继续用。
fn lock_runtime() -> MutexGuard<'static, ModeRuntime> {
    runtime()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn with_runtime<R>(work: impl FnOnce(&mut ModeRuntime) -> R) -> R {
    let mut guard = lock_runtime();
    work(&mut guard)
}

// ---------------------------------------------------------------------------
// 状态 JSON
// ---------------------------------------------------------------------------

fn safe_insets(bounds: &Rect, work_area: &Rect) -> Value {
    if bounds.is_empty() || work_area.is_empty() {
        return json!({ "top": 0, "right": 0, "bottom": 0, "left": 0 });
    }
    json!({
        "top": (work_area.y - bounds.y).max(0),
        "right": (bounds.right() - work_area.right()).max(0),
        "bottom": (bounds.bottom() - work_area.bottom()).max(0),
        "left": (work_area.x - bounds.x).max(0),
    })
}

fn build_status(rt: &ModeRuntime, reason: &str) -> Value {
    let (parent_id, parent_class) = match (rt.mode, rt.guard.as_ref()) {
        (DesktopMode::Coexist, Some(guard)) => (guard.host.shell_view, "SHELLDLL_DefView"),
        (DesktopMode::Overlay, _) => (0, "WebviewWindow"),
        _ => (0, ""),
    };
    let (view_id, list_id) = match rt.guard.as_ref() {
        Some(guard) => (guard.host.shell_view, guard.host.list_view),
        None => (0, 0),
    };
    let layer_active = rt
        .guard
        .as_ref()
        .map(|guard| guard.transparency_applied)
        .unwrap_or(false);
    let icon_reveal: Vec<Value> = rt.shields.iter().map(Rect::to_json).collect();
    // 字段多，`json!` 一次展开会撞默认 recursion_limit；拆两段再合并。
    let mut status = json!({
        "ok": rt.last_error.is_empty(),
        "supported": true,
        "enabled": rt.enabled,
        "active": rt.enabled,
        "embedded": rt.enabled && !rt.interactive && rt.mode == DesktopMode::Coexist,
        "coexisting": rt.enabled && rt.interactive && rt.mode == DesktopMode::Coexist,
        "interactive": rt.interactive,
        "nativeStateKnown": !rt.restore_unconfirmed,
        "busy": false,
        "attaching": rt.phase == "enabling" || rt.phase == "disabling",
        "phase": rt.phase,
        "generation": rt.generation,
        "windowId": rt.window_id,
        "nativeWindowId": rt.native_window_id.to_string(),
        "parentWindowId": parent_id.to_string(),
        "parentClassName": parent_class,
        "displayId": rt.display.display_id,
        "bounds": rt.display.dip_bounds.to_json(),
        "physicalBounds": rt.display.physical_bounds.to_json(),
        "workArea": rt.display.work_area.to_json(),
        "safeInsets": safe_insets(&rt.display.dip_bounds, &rt.display.work_area),
        "desktopViewWindowId": view_id.to_string(),
        "desktopListWindowId": list_id.to_string(),
    });
    let tail = json!({
        "iconLayerMode": rt.mode.icon_layer_mode(),
        "overlayMode": rt.mode == DesktopMode::Overlay,
        "iconShieldWindowId": "0",
        "iconShapeActive": layer_active || (rt.enabled && rt.mode == DesktopMode::Overlay),
        "iconCount": mineradio_native::desktop::icon_count(),
        "iconShapeRectCount": rt.shields.len(),
        "iconShapeError": "",
        "iconLayerRestoreUnconfirmed": rt.restore_unconfirmed,
        "softwareInteractionLocked": rt.software_locked,
        "iconInteractionLocked": rt.icons_explicit && !rt.desktop_icons_visible,
        "iconInteractionLockError": "",
        "softwareInteractionLockError": "",
        "desktopIconsVisible": rt.desktop_icons_visible,
        "ignoreMouseEvents": rt.ignore_mouse_events.unwrap_or(false),
        "pointerRoute": rt.pointer.to_json(),
        "iconRevealRects": icon_reveal,
        "lastError": rt.last_error,
        "reason": reason,
        "backdrop": { "kind": "system-desktop", "weOwnsBackground": false },
        "recoveryTrayAvailable": true,
        "escapeShortcutRegistered": false,
    });
    if let (Some(object), Some(tail)) = (status.as_object_mut(), tail.as_object()) {
        for (key, value) in tail {
            object.insert(key.clone(), value.clone());
        }
    }
    status
}

/// 用 `p3::window` 的实时桥状态修正软件锁 / hover / 鼠标穿透 / 指针路由。
fn status_with_bridge(app: &AppHandle, reason: &str) -> Value {
    let mut status = with_runtime(|rt| build_status(rt, reason));
    let bridge = crate::p3::window::desktop_bridge_state(app.clone());
    let software_locked = bridge
        .get("softwareLocked")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let hover = bridge
        .pointer("/controller/hover")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let route = bridge.get("pointerRoute").cloned();
    let ignore = software_locked && !hover;
    if let Some(object) = status.as_object_mut() {
        object.insert(
            "softwareInteractionLocked".to_string(),
            json!(software_locked),
        );
        object.insert("controllerHover".to_string(), json!(hover));
        object.insert("ignoreMouseEvents".to_string(), json!(ignore));
        if let Some(route) = route {
            object.insert("pointerRoute".to_string(), route);
        }
    }
    status
}

fn flags() -> (bool, bool) {
    with_runtime(|rt| (rt.enabled, rt.interactive))
}

// ---------------------------------------------------------------------------
// 遗留标记 / 泄漏修复（desktop-icons.js）
// ---------------------------------------------------------------------------

fn marker_path() -> std::path::PathBuf {
    std::env::temp_dir().join(ICONS_HIDDEN_MARKER)
}

fn write_icons_marker(hidden: bool) {
    let path = marker_path();
    if hidden {
        let _ = std::fs::write(&path, b"hidden\n");
    } else {
        let _ = std::fs::remove_file(&path);
    }
}

/// 上次进程崩在「图标被我藏起来」的状态：把 Explorer 图标放回来并清掉 layered 泄漏。
fn repair_leaked_icon_layer() {
    if !marker_path().exists() {
        return;
    }
    let _ = native::set_icons_visible(true);
    let _ = native::repair_icon_layer_leak(false);
    write_icons_marker(false);
}

fn repair_leaked_icon_layer_if_disabled() {
    if !with_runtime(|rt| rt.enabled) {
        repair_leaked_icon_layer();
    }
}

// ---------------------------------------------------------------------------
// 显示器 / 窗口快照
// ---------------------------------------------------------------------------

fn physical_to_dip(physical: &Rect, scale: f64) -> Rect {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    Rect::new(
        (physical.x as f64 / scale).round() as i32,
        (physical.y as f64 / scale).round() as i32,
        (physical.width as f64 / scale).round().max(1.0) as i32,
        (physical.height as f64 / scale).round().max(1.0) as i32,
    )
}

fn display_state(window: &WebviewWindow) -> DisplayState {
    let scale = window.scale_factor().unwrap_or(1.0).max(0.1);
    if let Ok(Some(monitor)) = window.current_monitor() {
        let position = *monitor.position();
        let size = *monitor.size();
        let physical = Rect::new(
            position.x,
            position.y,
            size.width.max(1) as i32,
            size.height.max(1) as i32,
        );
        return DisplayState {
            display_id: 0,
            scale,
            dip_bounds: physical_to_dip(&physical, scale),
            physical_bounds: physical,
            work_area: physical_to_dip(&physical, scale),
        };
    }
    // 降级：拿不到显示器就用窗口当前物理矩形（不 panic，状态里如实反映）。
    let bounds = match (window.outer_position(), window.outer_size()) {
        (Ok(position), Ok(size)) => Rect::new(
            position.x,
            position.y,
            size.width.max(1) as i32,
            size.height.max(1) as i32,
        ),
        _ => Rect::default(),
    };
    DisplayState {
        display_id: 0,
        scale,
        dip_bounds: physical_to_dip(&bounds, scale),
        work_area: physical_to_dip(&bounds, scale),
        physical_bounds: bounds,
    }
}

fn window_outer_bounds(window: &WebviewWindow) -> Rect {
    match (window.outer_position(), window.outer_size()) {
        (Ok(position), Ok(size)) => Rect::new(
            position.x,
            position.y,
            size.width.max(1) as i32,
            size.height.max(1) as i32,
        ),
        _ => Rect::default(),
    }
}

fn capture_window_snapshot(window: &WebviewWindow) -> WindowSnapshot {
    let bounds = window_outer_bounds(window);
    WindowSnapshot {
        bounds,
        resizable: window.is_resizable().unwrap_or(true),
        maximized: window.is_maximized().unwrap_or(false),
        fullscreen: window.is_fullscreen().unwrap_or(false),
        minimized: window.is_minimized().unwrap_or(false),
    }
}

/// 窗口矩形是否已覆盖整块显示器（视作「全屏化窗口」，不该作为窗口态恢复）。
/// 留 2% 容差：Windows 全屏时外框偶尔会比显示器物理尺寸大/小几个像素。
fn bounds_cover_display(bounds: &Rect, display: &Rect) -> bool {
    if bounds.is_empty() || display.is_empty() {
        return false;
    }
    bounds.width * 100 >= display.width * 98 && bounds.height * 100 >= display.height * 98
}

/// 退出桌面模式时的兜底窗口态：主窗默认 1280×800（与 `main.rs` 的 `inner_size` 一致），
/// 居中放在显示器里；显示器比默认窗口还小时按显示器尺寸收窄。
fn default_windowed_bounds(display: &Rect) -> Rect {
    if display.is_empty() {
        return Rect::default();
    }
    let width = 1280.min(display.width).max(1);
    let height = 800.min(display.height).max(1);
    Rect::new(
        display.x + (display.width - width) / 2,
        display.y + (display.height - height) / 2,
        width,
        height,
    )
}

/// 进入桌面模式时若窗口正处于全屏，先退回窗口态再取快照。
/// 用户反馈：全屏下进桌面模式、退出后窗口变成一块 1920×1080 的「全屏化窗口」，
/// 带圆角、既不是全屏也不是正常小窗。先 `set_fullscreen(false)` 让 Windows 把窗口
/// 还原到进全屏前的窗口矩形，再取快照，退出桌面模式时就恢复成平常的小窗口。
fn leave_fullscreen_for_snapshot(window: &WebviewWindow, display: &Rect) -> bool {
    if !window.is_fullscreen().unwrap_or(false) {
        return false;
    }
    let _ = window.set_resizable(true);
    let _ = window.set_fullscreen(false);
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let fullscreen = window.is_fullscreen().unwrap_or(false);
        let bounds = window_outer_bounds(window);
        if !fullscreen && !bounds_cover_display(&bounds, display) {
            return true;
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(16));
    }
    false
}

/// 清洗窗口快照：`fullscreen` 永远不记成要恢复的形态；若快照矩形仍是整屏（例如退出全屏
/// 还没生效/窗口原本就是无边框整屏），就换成默认小窗口矩形，保证退出桌面模式后
/// 一定是正常窗口化。最大化态原样保留（由 `restore_window` 的 `maximize()` 恢复）。
fn sanitize_windowed_snapshot(snapshot: &mut WindowSnapshot, display: &Rect) {
    if snapshot.maximized {
        snapshot.fullscreen = false;
        return;
    }
    if snapshot.fullscreen || bounds_cover_display(&snapshot.bounds, display) {
        snapshot.fullscreen = false;
        snapshot.bounds = default_windowed_bounds(display);
    } else {
        snapshot.fullscreen = false;
    }
}

/// 恢复普通窗口形态（对应 Electron `restoreWindow`）。
fn restore_window(window: &WebviewWindow, snapshot: &WindowSnapshot) {
    let _ = window.set_ignore_cursor_events(false);
    let _ = window.set_fullscreen(false);
    let _ = window.set_resizable(snapshot.resizable);
    if snapshot.maximized {
        let _ = window.maximize();
    } else if !snapshot.bounds.is_empty() {
        let _ = window.set_position(PhysicalPosition::new(snapshot.bounds.x, snapshot.bounds.y));
        let _ = window.set_size(PhysicalSize::new(
            snapshot.bounds.width.max(1) as u32,
            snapshot.bounds.height.max(1) as u32,
        ));
    }
    let _ = window.show();
    if snapshot.minimized {
        let _ = window.minimize();
    } else {
        let _ = window.set_focus();
    }
}

// ---------------------------------------------------------------------------
// 进入 / 退出
// ---------------------------------------------------------------------------

/// 任何可能让 DWM 重画非客户区的窗口操作之后都补一刀。
/// 用户复现：锁定软件操作开关、焦点转移、重新显示窗口都会让「Mineradio」
/// 窗框回来 —— 与其逐条追事件，不如在这些命令返回前统一剥一次（幂等）。
pub(crate) fn strip_now(tag: &str) {
    let Some(raw) = crate::p3::window::main_hwnd() else {
        return;
    };
    let applied = mineradio_native::dwm::strip_caption(raw);
    // 这条日志是排查「灰条复现」用的证据，但 pointer-route / controller-zone 这类
    // 高频路径每帧都会调，直接打会把 app.log 刷满、把真正的事件淹掉 —— 限流到 2s 一条。
    static LAST_LOG_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default();
    let last_ms = LAST_LOG_MS.swap(now_ms, std::sync::atomic::Ordering::Relaxed);
    if now_ms.saturating_sub(last_ms) < 2000 {
        return;
    }
    crate::log_app(
        "desktop-mode-strip",
        mineradio_log::Fields::new()
            .num("hwnd", raw as i64)
            .bool("applied", applied)
            .str("when", tag),
    );
}

async fn enable_mode(app: &AppHandle, window: &WebviewWindow, payload: Option<Value>) -> Value {
    // 完整桌面模式使用真实桌面壁纸作背景：进入前必须停掉应用内 WE 会话，
    // 否则它会继续盖在桌面覆盖层上（表现成整屏只有 WE 壁纸）。只对会真正进入
    // 桌面模式的调用挂起；已经启用时只是 setInteractive，不再动 WE。
    let can_suspend = if with_runtime(|rt| rt.enabled) {
        false
    } else {
        let backdrop = payload
            .as_ref()
            .and_then(|value| value.get("backdrop"))
            .and_then(Value::as_str)
            .unwrap_or("desktop");
        backdrop != "mineradio"
            && !display_state(window).physical_bounds.is_empty()
            && crate::p3::window::main_hwnd().unwrap_or(0) != 0
    };
    if can_suspend {
        if let Err(error) = crate::p3::wpe::suspend_wallpaper_engine_for_desktop_backdrop().await {
            let status = status_with_bridge(app, "renderer-enable-failed");
            return json!({
                "ok": false,
                "enabled": false,
                "interactive": false,
                "error": error,
                "status": status,
            });
        }
    }
    match enable_mode_inner(window, payload) {
        Ok(()) => {
            let status = status_with_bridge(app, "renderer-enabled");
            let (enabled, interactive) = flags();
            json!({ "ok": true, "enabled": enabled, "interactive": interactive, "status": status })
        }
        Err(error) => {
            if can_suspend {
                // 进入失败时不能把应用内 WE 永远留在暂停态；解除挂起后渲染层会按
                // 当前窗口尺寸重新拉起会话。
                crate::p3::wpe::clear_desktop_backdrop_suspension();
            }
            let status = status_with_bridge(app, "renderer-enable-failed");
            json!({
                "ok": false,
                "enabled": false,
                "interactive": false,
                "error": error,
                "status": status,
            })
        }
    }
}

fn enable_mode_inner(window: &WebviewWindow, payload: Option<Value>) -> Result<(), String> {
    let payload = payload.unwrap_or(Value::Null);
    let backdrop = payload
        .get("backdrop")
        .and_then(Value::as_str)
        .unwrap_or("desktop");
    if backdrop == "mineradio" {
        return Err("WALLPAPER_INAPP_BACKDROP_UNSUPPORTED".to_string());
    }
    let passive = payload.get("interactive").and_then(Value::as_bool) == Some(false);
    let mode = if payload.get("mode").and_then(Value::as_str) == Some("coexist") {
        DesktopMode::Coexist
    } else {
        DesktopMode::Overlay
    };
    let display = display_state(window);
    if display.physical_bounds.is_empty() {
        with_runtime(|rt| {
            rt.phase = "error";
            rt.last_error = "FULL_DESKTOP_DISPLAY_UNAVAILABLE".to_string();
        });
        return Err("FULL_DESKTOP_DISPLAY_UNAVAILABLE".to_string());
    }
    // 从全屏进入桌面模式时，先把窗口退回普通窗口形态再取快照，退出桌面模式时
    // 才会恢复成平常的小窗口，而不是一块带圆角的 1920×1080「全屏化窗口」。
    leave_fullscreen_for_snapshot(window, &display.physical_bounds);
    let mut snapshot = capture_window_snapshot(window);
    sanitize_windowed_snapshot(&mut snapshot, &display.physical_bounds);
    let hwnd = crate::p3::window::main_hwnd().unwrap_or(0);
    if hwnd == 0 {
        with_runtime(|rt| {
            rt.phase = "error";
            rt.last_error = "FULL_DESKTOP_WINDOW_UNAVAILABLE".to_string();
        });
        return Err("FULL_DESKTOP_WINDOW_UNAVAILABLE".to_string());
    }

    repair_leaked_icon_layer_if_disabled();

    let already_enabled = with_runtime(|rt| rt.enabled);
    if already_enabled {
        // 重复 enable 只切换 interactive（对齐 Electron：同窗口 enable 视作 setInteractive）。
        let mut guard = lock_runtime();
        guard.interactive = !passive;
        guard.phase = if passive { "passive" } else { "interactive" };
        guard.generation = guard.generation.wrapping_add(1);
        guard.last_error.clear();
        drop(guard);
        if !passive {
            start_pointer_poll(window.app_handle().clone());
        }
        return Ok(());
    }

    let mut runtime_guard = lock_runtime();
    runtime_guard.display = display;
    runtime_guard.snapshot = snapshot;
    runtime_guard.native_window_id = hwnd;
    runtime_guard.window_id = MAIN_WINDOW_LABEL.to_string();
    runtime_guard.mode = mode;
    runtime_guard.phase = "enabling";
    runtime_guard.last_error.clear();
    runtime_guard.restore_unconfirmed = false;
    runtime_guard.generation = runtime_guard.generation.wrapping_add(1);

    if mode == DesktopMode::Coexist {
        let host: IconHost = match native::find_icon_host() {
            Some(host) => host,
            None => {
                runtime_guard.phase = "error";
                runtime_guard.last_error = "FULL_DESKTOP_ICON_HOST_NOT_FOUND".to_string();
                return Err("FULL_DESKTOP_ICON_HOST_NOT_FOUND".to_string());
            }
        };
        let guard = match IconLayerGuard::attach(host, display.physical_bounds) {
            Ok(guard) => guard,
            Err(error) => {
                runtime_guard.phase = "error";
                runtime_guard.last_error = error.code.clone();
                return Err(error.code);
            }
        };
        if let Err(error) = native::attach_main_to_icon_host(hwnd, &host, display.physical_bounds) {
            // 图标层已应用，先回滚再去报错。
            let mut guard = guard;
            let _ = guard.restore();
            runtime_guard.phase = "error";
            runtime_guard.last_error = error.code.clone();
            return Err(error.code);
        }
        // coexist 挂在图标宿主下，理论上没有 DWM frame；用户仍偶发看到顶部
        // 「Mineradio」小灰条，所以这里也剥一次（幂等）。
        let stripped = mineradio_native::dwm::strip_caption(hwnd);
        crate::log_app(
            "desktop-mode-strip",
            mineradio_log::Fields::new()
                .num("hwnd", hwnd as i64)
                .bool("applied", stripped)
                .str("when", "coexist"),
        );
        runtime_guard.desktop_icons_visible = guard.desktop_icons_visible;
        runtime_guard.guard = Some(guard);
    } else {
        // overlay：全屏透明覆盖层。窗口操作失败只降级（状态里能看到启用但 bounds 不对）。
        let _ = window.set_fullscreen(false);
        let _ = window.set_position(PhysicalPosition::new(
            display.physical_bounds.x,
            display.physical_bounds.y,
        ));
        let _ = window.set_size(PhysicalSize::new(
            display.physical_bounds.width.max(1) as u32,
            display.physical_bounds.height.max(1) as u32,
        ));
        let _ = window.set_resizable(false);
        // 透明覆盖层 resize 之后系统可能重算出非客户区，DWM 会把标题栏画成
        // 「Mineradio」灰条（用户反馈：整桌模式顶部时有时无）。这里剥一次，
        // 再延迟剥一次：DWM 的 frame 重画是异步的，resize 之后还会再画一遍。
        let stripped = mineradio_native::dwm::strip_caption(hwnd);
        crate::log_app(
            "desktop-mode-strip",
            mineradio_log::Fields::new()
                .num("hwnd", hwnd as i64)
                .bool("applied", stripped)
                .str("when", "enter"),
        );
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(350));
            let again = mineradio_native::dwm::strip_caption(hwnd);
            crate::log_app(
                "desktop-mode-strip",
                mineradio_log::Fields::new()
                    .num("hwnd", hwnd as i64)
                    .bool("applied", again)
                    .str("when", "delayed"),
            );
        });
        let _ = window.show();
        runtime_guard.desktop_icons_visible = native::list_view_visible();
    }

    crate::log_app(
        "desktop-mode",
        mineradio_log::Fields::new()
            .str("phase", "enabled")
            .str(
                "mode",
                if mode == DesktopMode::Coexist {
                    "coexist"
                } else {
                    "overlay"
                },
            )
            .bool("passive", passive)
            .num("hwnd", hwnd as i64),
    );
    runtime_guard.enabled = true;
    runtime_guard.interactive = !passive;
    runtime_guard.phase = if passive { "passive" } else { "interactive" };
    if passive {
        let _ = window.set_ignore_cursor_events(true);
        runtime_guard.ignore_mouse_events = Some(true);
    }
    drop(runtime_guard);

    let app = window.app_handle().clone();
    if !passive {
        start_pointer_poll(app.clone());
    }
    if mode == DesktopMode::Coexist {
        start_guard_poll(app);
    }
    Ok(())
}

fn disable_mode(app: &AppHandle, window: &WebviewWindow, reason: &str) -> Value {
    let result = disable_mode_inner(window);
    let status = status_with_bridge(app, reason);
    match result {
        Ok(restored) => json!({
            "ok": true,
            "enabled": false,
            "interactive": false,
            "restored": restored,
            "status": status,
        }),
        Err(error) => json!({
            "ok": false,
            "enabled": false,
            "interactive": false,
            "error": error,
            "status": status,
        }),
    }
}

fn disable_mode_inner(window: &WebviewWindow) -> Result<bool, String> {
    let mut guard = lock_runtime();
    if !guard.enabled && guard.mode == DesktopMode::Disabled && guard.guard.is_none() {
        guard.phase = "disabled";
        guard.last_error.clear();
        return Ok(false);
    }
    guard.phase = "disabling";
    let mode = guard.mode;
    let snapshot = guard.snapshot;
    let hwnd = crate::p3::window::main_hwnd().unwrap_or(guard.native_window_id);
    let mut restored = false;
    let mut error: Option<String> = None;

    if let Some(mut layer_guard) = guard.guard.take() {
        if let Err(restore_error) = layer_guard.restore() {
            error = Some(restore_error.code);
        }
        if mode == DesktopMode::Coexist {
            if let Err(detach_error) = native::detach_main_from_icon_host(hwnd, snapshot.bounds) {
                error = Some(detach_error.code);
            }
        }
        restored = true;
    }
    if mode == DesktopMode::Overlay && guard.icons_hidden_by_us {
        let _ = native::set_icons_visible(true);
        restored = true;
    }
    write_icons_marker(false);

    restore_window(window, &snapshot);

    crate::log_app(
        "desktop-mode",
        mineradio_log::Fields::new()
            .str("phase", "disabled")
            .bool("restored", restored)
            .str("error", error.clone().unwrap_or_default())
            .num("hwnd", hwnd as i64),
    );
    guard.enabled = false;
    guard.interactive = false;
    guard.mode = DesktopMode::Disabled;
    guard.phase = "disabled";
    guard.generation = guard.generation.wrapping_add(1);
    guard.icons_explicit = false;
    guard.icons_hidden_by_us = false;
    guard.restore_unconfirmed = false;
    guard.shields.clear();
    guard.ignore_mouse_events = None;
    guard.software_locked = false;
    guard.desktop_icons_visible = native::list_view_visible();
    guard.last_error = error.clone().unwrap_or_default();

    match error {
        Some(error) => Err(error),
        None => Ok(restored),
    }
}

// ---------------------------------------------------------------------------
// 轮询线程
// ---------------------------------------------------------------------------

/// 60ms：软件锁住时轮询真实光标是否落在控制器上，决定窗口是否鼠标穿透。
/// 等价 Electron `syncDesktopControllerPointerPoll()` 的重放逻辑。
fn start_pointer_poll(app: AppHandle) {
    if POINTER_POLL_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(POINTER_POLL_MS));
            let (enabled, interactive) = with_runtime(|rt| (rt.enabled, rt.interactive));
            if !enabled || !interactive {
                break;
            }
            let bridge = crate::p3::window::desktop_bridge_state(app.clone());
            let software_locked = bridge
                .get("softwareLocked")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let hover = bridge
                .pointer("/controller/hover")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let ignore = software_locked && !hover;
            let changed = with_runtime(|rt| {
                rt.software_locked = software_locked;
                let changed = rt.ignore_mouse_events != Some(ignore);
                rt.ignore_mouse_events = Some(ignore);
                changed
            });
            if changed {
                if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                    let _ = window.set_ignore_cursor_events(ignore);
                }
            }
        }
        POINTER_POLL_RUNNING.store(false, Ordering::SeqCst);
    });
}

/// 250ms：coexist 模式下保持主窗在 z 序最底；Explorer 重启（身份失效）时重绑或进错误态。
fn start_guard_poll(app: AppHandle) {
    if GUARD_POLL_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(GUARD_POLL_MS));
            let keep_going = with_runtime(|rt| {
                if !rt.enabled || rt.mode != DesktopMode::Coexist {
                    return false;
                }
                let main = crate::p3::window::main_hwnd().unwrap_or(rt.native_window_id);
                let _ = native::keep_main_at_bottom(main);
                let Some(current) = rt.guard.as_ref() else {
                    return false;
                };
                if !native::host_is_current(&current.host) {
                    let physical = current.physical;
                    match native::find_icon_host() {
                        Some(host) => match IconLayerGuard::attach(host, physical) {
                            Ok(new_guard) => {
                                if native::attach_main_to_icon_host(main, &new_guard.host, physical)
                                    .is_ok()
                                {
                                    rt.guard = Some(new_guard);
                                    rt.generation = rt.generation.wrapping_add(1);
                                    rt.last_error.clear();
                                    rt.phase = if rt.interactive {
                                        "interactive"
                                    } else {
                                        "passive"
                                    };
                                } else {
                                    rt.restore_unconfirmed = true;
                                    rt.phase = "error-unknown-native-state";
                                    rt.last_error = "FULL_DESKTOP_ICON_HOST_CHANGED".to_string();
                                }
                            }
                            Err(error) => {
                                rt.restore_unconfirmed = true;
                                rt.phase = "error-unknown-native-state";
                                rt.last_error = error.code;
                            }
                        },
                        None => {
                            rt.restore_unconfirmed = true;
                            rt.phase = "error-unknown-native-state";
                            rt.last_error = "DESKTOP_ICON_HOST_CHANGED".to_string();
                        }
                    }
                }
                rt.enabled && rt.mode == DesktopMode::Coexist && !rt.restore_unconfirmed
            });
            if !keep_going {
                break;
            }
        }
        let _ = app;
        GUARD_POLL_RUNNING.store(false, Ordering::SeqCst);
    });
}

// ---------------------------------------------------------------------------
// Tauri 命令（名字 / 参数 / 返回结构与 desktop/preload.js 对齐）
// ---------------------------------------------------------------------------

/// `mineradio-wallpaper-set-enabled`（backdrop:'desktop' 时）→ 进入/退出整桌模式。
///
/// 返回与 Electron `setWallpaperMode` 同形：`{ok, enabled, interactive, error?, restored?, status}`。
#[tauri::command]
pub async fn desktop_mode_set(
    app: AppHandle,
    window: WebviewWindow,
    enabled: bool,
    payload: Option<Value>,
) -> Value {
    if enabled {
        enable_mode(&app, &window, payload).await
    } else {
        crate::p3::wpe::clear_desktop_backdrop_suspension();
        repair_leaked_icon_layer_if_disabled();
        disable_mode(&app, &window, "renderer-disabled")
    }
}

/// `mineradio-wallpaper-update`（backdrop:'desktop' 时）→ 只刷新状态（Electron 也不改层）。
#[tauri::command]
pub fn desktop_mode_update(app: AppHandle, _payload: Option<Value>) -> Value {
    let status = status_with_bridge(&app, "renderer-update");
    let (enabled, interactive) = flags();
    json!({ "ok": true, "enabled": enabled, "interactive": interactive, "status": status })
}

/// `mineradio-wallpaper-get-status`（backdrop:'desktop' 时）→ `{ok:true, status}`。
#[tauri::command]
pub fn desktop_mode_status(app: AppHandle) -> Value {
    repair_leaked_icon_layer_if_disabled();
    json!({ "ok": true, "status": status_with_bridge(&app, "renderer-status") })
}

/// `mineradio-full-desktop-set-icons-visible`：桌面图标显隐（独立开关，默认 true）。
///
/// 返回 `{ok, enabled, interactive, desktopIconsVisible, error?, status}`。
#[tauri::command]
pub fn desktop_mode_set_icons_visible(app: AppHandle, visible: bool) -> Value {
    let desired = visible;
    let mut error = String::new();
    let mut applied: Option<bool> = None;
    {
        let mut rt = lock_runtime();
        if !rt.enabled || !rt.interactive || rt.restore_unconfirmed {
            error = "DESKTOP_ICON_VISIBILITY_INACTIVE".to_string();
            rt.last_error = error.clone();
        } else if rt.mode == DesktopMode::Overlay {
            match native::set_icons_visible(desired) {
                Some(actual) => {
                    rt.desktop_icons_visible = actual;
                    rt.icons_explicit = true;
                    rt.icons_hidden_by_us = !actual;
                    rt.last_error.clear();
                    write_icons_marker(!actual);
                    applied = Some(actual);
                }
                None => {
                    error = "DESKTOP_ICON_VISIBILITY_CONTROL_UNAVAILABLE".to_string();
                    rt.last_error = error.clone();
                }
            }
        } else if let Some(layer_guard) = rt.guard.as_mut() {
            match layer_guard.set_icons_visible(desired) {
                Ok(actual) => {
                    rt.desktop_icons_visible = actual;
                    rt.icons_explicit = true;
                    rt.last_error.clear();
                    applied = Some(actual);
                }
                Err(apply_error) => {
                    error = apply_error.code;
                    rt.last_error = error.clone();
                }
            }
        } else {
            error = "DESKTOP_ICON_VISIBILITY_INACTIVE".to_string();
            rt.last_error = error.clone();
        }
    }
    let status = status_with_bridge(&app, "renderer-icons-visible");
    if error.is_empty() {
        json!({
            "ok": true,
            "enabled": true,
            "interactive": true,
            "desktopIconsVisible": applied.unwrap_or(desired),
            "status": status,
        })
    } else {
        json!({
            "ok": false,
            "enabled": false,
            "interactive": false,
            "desktopIconsVisible": false,
            "error": error,
            "status": status,
        })
    }
}

/// `mineradio-full-desktop-icon-shields`：渲染端上报 hover 排斥矩形（DIP），清洗后存档。
#[tauri::command]
pub fn desktop_mode_update_icon_shields(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or(Value::Null);
    let active = payload.get("enabled").and_then(Value::as_bool) == Some(true)
        && payload.get("interactive").and_then(Value::as_bool) == Some(true);
    let viewport = Rect::from_value(payload.get("viewport"));
    let rects: Vec<Rect> = payload
        .get("rects")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| Rect::from_value(Some(item)))
                .collect()
        })
        .unwrap_or_default();
    let shields = if active {
        native::sanitize_shields(&rects, &viewport)
    } else {
        Vec::new()
    };
    let count = shields.len();
    with_runtime(|rt| {
        rt.shields = shields;
        rt.shield_viewport = viewport;
    });
    json!({ "ok": true, "count": count })
}

// ---------------------------------------------------------------------------
// 单测：只测本模块的纯逻辑（不创建 Tauri 窗口）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_to_dip_respects_scale() {
        let physical = Rect::new(0, 0, 2560, 1440);
        assert_eq!(physical_to_dip(&physical, 2.0), Rect::new(0, 0, 1280, 720));
        assert_eq!(physical_to_dip(&physical, 1.5), Rect::new(0, 0, 1707, 960));
        // 缩放异常时按 1.0 处理，绝不除零。
        assert_eq!(physical_to_dip(&physical, 0.0), physical);
    }

    #[test]
    fn display_offsets_keep_physical_origin() {
        let physical = Rect::new(1920, 0, 2560, 1440);
        let dip = physical_to_dip(&physical, 2.0);
        assert_eq!(dip, Rect::new(960, 0, 1280, 720));
        assert_eq!(dip.right(), 2240);
    }

    #[test]
    fn safe_insets_zero_when_work_area_equals_bounds() {
        let bounds = Rect::new(0, 0, 1920, 1080);
        let insets = safe_insets(&bounds, &bounds);
        assert_eq!(insets["top"], json!(0));
        assert_eq!(insets["bottom"], json!(0));
        // 有任务栏时底部 inset 非零。
        let work = Rect::new(0, 0, 1920, 1040);
        let insets = safe_insets(&bounds, &work);
        assert_eq!(insets["bottom"], json!(40));
    }

    #[test]
    fn icon_layer_mode_names_match_electron() {
        assert_eq!(
            DesktopMode::Overlay.icon_layer_mode(),
            "transparent-overlay"
        );
        assert_eq!(
            DesktopMode::Coexist.icon_layer_mode(),
            "explorer-layered-colorkey"
        );
        assert_eq!(DesktopMode::Disabled.icon_layer_mode(), "disabled");
    }

    #[test]
    fn window_snapshot_default_is_restorable() {
        let snapshot = WindowSnapshot::default();
        assert!(snapshot.resizable);
        assert!(!snapshot.maximized);
        assert!(!snapshot.fullscreen);
        assert!(!snapshot.minimized);
        assert!(snapshot.bounds.is_empty());
    }

    #[test]
    fn fullscreen_snapshot_falls_back_to_default_windowed_bounds() {
        let display = Rect::new(0, 0, 1920, 1080);
        let mut snapshot = WindowSnapshot {
            bounds: Rect::new(0, 0, 1920, 1080),
            resizable: true,
            maximized: false,
            fullscreen: true,
            minimized: false,
        };
        sanitize_windowed_snapshot(&mut snapshot, &display);
        assert!(!snapshot.fullscreen);
        assert!(!snapshot.maximized);
        assert_eq!(snapshot.bounds, Rect::new(320, 140, 1280, 800));
    }

    #[test]
    fn fullscreen_rect_without_flag_is_also_sanitized() {
        let display = Rect::new(0, 0, 1920, 1080);
        let mut snapshot = WindowSnapshot {
            bounds: Rect::new(0, 0, 1920, 1080),
            resizable: true,
            maximized: false,
            fullscreen: false,
            minimized: false,
        };
        sanitize_windowed_snapshot(&mut snapshot, &display);
        assert_eq!(snapshot.bounds, default_windowed_bounds(&display));
        assert_eq!(snapshot.bounds, Rect::new(320, 140, 1280, 800));
    }

    #[test]
    fn normal_window_snapshot_is_preserved() {
        let display = Rect::new(0, 0, 1920, 1080);
        let mut snapshot = WindowSnapshot {
            bounds: Rect::new(52, 52, 1280, 800),
            resizable: true,
            maximized: false,
            fullscreen: false,
            minimized: false,
        };
        sanitize_windowed_snapshot(&mut snapshot, &display);
        assert_eq!(snapshot.bounds, Rect::new(52, 52, 1280, 800));
        assert!(!snapshot.fullscreen);
    }

    #[test]
    fn maximized_snapshot_stays_maximized() {
        let display = Rect::new(0, 0, 1920, 1080);
        let mut snapshot = WindowSnapshot {
            bounds: Rect::new(0, 0, 1920, 1040),
            resizable: true,
            maximized: true,
            fullscreen: false,
            minimized: false,
        };
        sanitize_windowed_snapshot(&mut snapshot, &display);
        assert!(snapshot.maximized);
        assert!(!snapshot.fullscreen);
        assert_eq!(snapshot.bounds, Rect::new(0, 0, 1920, 1040));
    }

    #[test]
    fn default_windowed_bounds_center_and_clamp() {
        assert_eq!(
            default_windowed_bounds(&Rect::new(0, 0, 1920, 1080)),
            Rect::new(320, 140, 1280, 800)
        );
        // 第二显示器/负坐标原点同样居中。
        assert_eq!(
            default_windowed_bounds(&Rect::new(1920, 0, 2560, 1440)),
            Rect::new(1920 + 640, 320, 1280, 800)
        );
        // 显示器比默认窗口还小时按显示器尺寸收窄。
        assert_eq!(
            default_windowed_bounds(&Rect::new(0, 0, 1024, 600)),
            Rect::new(0, 0, 1024, 600)
        );
        assert_eq!(default_windowed_bounds(&Rect::default()), Rect::default());
    }

    #[test]
    fn bounds_cover_display_tolerance() {
        let display = Rect::new(0, 0, 1920, 1080);
        assert!(bounds_cover_display(&Rect::new(0, 0, 1920, 1080), &display));
        assert!(bounds_cover_display(&Rect::new(0, 0, 1900, 1070), &display));
        assert!(!bounds_cover_display(
            &Rect::new(52, 52, 1280, 800),
            &display
        ));
        // 最大化的任务栏可用区（高 1040）不算整屏，避免误判。
        assert!(!bounds_cover_display(
            &Rect::new(0, 0, 1920, 1040),
            &display
        ));
        assert!(!bounds_cover_display(
            &Rect::new(0, 0, 1920, 1080),
            &Rect::default()
        ));
    }

    #[test]
    fn disabled_status_shape_matches_full_desktop_get_status() {
        let runtime = ModeRuntime::default();
        let status = build_status(&runtime, "renderer-status");
        for key in [
            "supported",
            "enabled",
            "active",
            "embedded",
            "coexisting",
            "interactive",
            "nativeStateKnown",
            "busy",
            "attaching",
            "phase",
            "generation",
            "windowId",
            "nativeWindowId",
            "parentWindowId",
            "parentClassName",
            "displayId",
            "bounds",
            "physicalBounds",
            "workArea",
            "safeInsets",
            "iconLayerMode",
            "overlayMode",
            "iconShapeActive",
            "iconCount",
            "iconShapeRectCount",
            "iconLayerRestoreUnconfirmed",
            "softwareInteractionLocked",
            "desktopIconsVisible",
            "ignoreMouseEvents",
            "pointerRoute",
            "iconRevealRects",
            "lastError",
            "reason",
        ] {
            assert!(status.get(key).is_some(), "status 缺少 {key}");
        }
        assert_eq!(status["enabled"], json!(false));
        assert_eq!(status["phase"], json!("disabled"));
        assert_eq!(status["iconLayerMode"], json!("disabled"));
        assert_eq!(status["desktopIconsVisible"], json!(true));
        assert_eq!(status["pointerRoute"]["overSoftwareUi"], json!(false));
        assert_eq!(status["bounds"]["width"], json!(0));
    }

    #[test]
    fn overlay_status_reports_overlay_flags() {
        let display = DisplayState {
            display_id: 0,
            scale: 2.0,
            dip_bounds: Rect::new(0, 0, 1280, 720),
            physical_bounds: Rect::new(0, 0, 2560, 1440),
            work_area: Rect::new(0, 0, 1280, 680),
        };
        let runtime = ModeRuntime {
            enabled: true,
            interactive: true,
            mode: DesktopMode::Overlay,
            phase: "interactive",
            display,
            ..Default::default()
        };
        let status = build_status(&runtime, "renderer-enabled");
        assert_eq!(status["enabled"], json!(true));
        assert_eq!(status["active"], json!(true));
        assert_eq!(status["overlayMode"], json!(true));
        assert_eq!(status["embedded"], json!(false));
        assert_eq!(status["coexisting"], json!(false));
        assert_eq!(status["parentClassName"], json!("WebviewWindow"));
        assert_eq!(status["physicalBounds"]["width"], json!(2560));
        assert_eq!(status["bounds"]["width"], json!(1280));
        assert_eq!(status["safeInsets"]["bottom"], json!(40));
        assert_eq!(status["lastError"], json!(""));
    }

    #[test]
    fn marker_roundtrip_in_temp_dir() {
        let _ = std::fs::remove_file(marker_path());
        write_icons_marker(true);
        assert!(marker_path().exists());
        write_icons_marker(false);
        assert!(!marker_path().exists());
    }

    #[test]
    fn runtime_starts_disabled() {
        let runtime = ModeRuntime::default();
        assert!(!runtime.enabled);
        assert!(!runtime.interactive);
        assert_eq!(runtime.mode, DesktopMode::Disabled);
        assert_eq!(runtime.phase, "disabled");
        assert!(runtime.last_error.is_empty());
        assert!(runtime.guard.is_none());
    }
}
