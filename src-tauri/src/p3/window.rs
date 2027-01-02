//! window 桥项（P3）：窗口 UX + 桌面歌词多窗口。
//!
//! 唯一真相是 Electron 版：`desktop/preload.js` 的 `desktopWindow` 方法映射、
//! `desktop/ipc-window-controls.js` 的三条窗口命令、`desktop/ipc-desktop-mode.js` 的
//! 桌面控制器/软件锁命令，以及 `desktop/desktop-lyrics.js`（桌面歌词窗口）。
//!
//! 这里只做两件事：
//! 1. 用 `#[tauri::command]` 复刻 Electron 的 IPC 通道（名字全 snake_case，前端补丁
//!    在 `src-tauri/src/bridge/commands_p3_window.js`）；
//! 2. 桌面歌词：Tauri 没有 Electron 的 `BrowserWindow`，用 `WebviewWindowBuilder` 新开
//!    一个透明/无边框/置顶的小窗，URL 取主窗 origin + `/desktop-lyrics.html`（与
//!    `desktop/main.js` 的 `overlayUrl('desktop-lyrics.html')` 同一个页面）。
//!
//! 与 Electron 的已知差异都写在对应函数注释里。
//!
//! ## 为什么状态放在 Rust
//!
//! Electron 版的状态在**主进程**的 `desktopLyricsController` / `fullDesktopModeRuntime` 里，
//! 渲染进程通过 IPC 读写。Tauri 没有常驻主进程状态，这里用一张 `OnceLock<Mutex<_>>` 的
//! 全局表顶替：命令写它，`desktop_bridge_state` 读它，前端补丁用轮询做事件广播
//! （`__TAURI_INTERNALS__` 没有 listen/emit，event 插件还要额外的 ACL，见 JS 补丁头部说明）。

use std::sync::{Mutex, MutexGuard, OnceLock};

/// 主窗口的 HWND。`setup()` 里窗口建好后写入；命令线程与测试里可能还没值，
/// 没值就跳过 DWM 调用（测试进程里没有真窗口）。
static MAIN_HWND: OnceLock<isize> = OnceLock::new();

/// 由 `main.rs` 的 `setup()` 在窗口建好后调用，把 HWND 存进 P3 状态。
pub fn set_main_hwnd(raw: isize) {
    let _ = MAIN_HWND.set(raw);
}

pub(crate) fn main_hwnd() -> Option<isize> {
    MAIN_HWND.get().copied().filter(|raw| *raw != 0)
}

/// 把 DWM 圆角/边框色同步到当前窗口。`rounded=false`（全屏/圆角 0）时切成直角。
/// Windows 10 上 DWM 不支持 33 号属性，函数内部返回 false，前端 CSS 圆角照常工作。
fn apply_native_corner(rounded: bool) {
    if let Some(raw) = main_hwnd() {
        mineradio_native::dwm::apply_borderless_look(raw, rounded);
    }
}

use serde_json::{json, Map, Value};
use tauri::webview::PageLoadEvent;
use tauri::{
    AppHandle, LogicalPosition, LogicalSize, Manager, Monitor, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

use crate::bridge;

/// 桌面歌词窗口的 label。capabilities 里也要有同名条目，否则那个窗口的 invoke 会被 ACL 挡。
const LYRICS_LABEL: &str = "desktop-lyrics";
/// 与 `desktop/main.js` 的 `overlayUrl('desktop-lyrics.html')` 完全一致的页面名。
const LYRICS_PAGE: &str = "desktop-lyrics.html";
/// Electron 的 `rendererWindowCornerRadius` 默认值（`desktop/main.js:3039` 一带）。
const DEFAULT_CORNER_RADIUS: u32 = 20;
/// Electron 对圆角的上限钳制（`mineradio-window-corner-radius` 的 `Math.min(120, ...)`）。
const MAX_CORNER_RADIUS: f64 = 120.0;
/// 桌面歌词窗口的标题（`desktop/desktop-lyrics.js` 的 `desktop_lyrics_window_title`）。
const LYRICS_TITLE: &str = "Mineradio 桌面歌词";

// ===========================================================================
// 纯逻辑：区域归一化 / 指针命中 / 歌词窗口 bounds（都能脱离 Tauri 单测）
// ===========================================================================

/// 桌面控制器 dock 的屏幕矩形（DIP，屏幕坐标系）。
///
/// 来源是 `desktop/main.js` 的 `normalizeDesktopControllerZone()`：既不是对象、
/// 或有任一维非有限、或宽高 <= 0 时整个区域作废（返回 null）。
#[derive(Debug, Clone, Copy, PartialEq)]
struct ControllerZone {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl ControllerZone {
    fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let x = finite_number(object.get("x"))?;
        let y = finite_number(object.get("y"))?;
        let width = finite_number(object.get("width"))?;
        let height = finite_number(object.get("height"))?;
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        Some(Self {
            x,
            y,
            width,
            height,
        })
    }

    /// 闭区间命中：Electron 的 `point.x >= zone.x && point.x <= zone.x + width`。
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.x + self.width && y >= self.y && y <= self.y + self.height
    }
}

/// 歌词窗口的「热区」（相对窗口的 DIP 矩形，允许负偏移）。
///
/// 对应 `desktop/desktop-lyrics.js` 的 `setHotBounds()`：left/top 允许 -2000..4000，
/// right/bottom 至少比 left/top 大 1。Tauri 的 `set_ignore_cursor_events` 没有
/// Electron 的 `{forward: true}`，所以这里只记录（见 `desktop_lyrics_set_hot_bounds`）。
#[derive(Debug, Clone, Copy, PartialEq)]
struct HotBounds {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl HotBounds {
    fn from_value(value: &Value) -> Self {
        let object = value.as_object();
        let left = clamp_from_json(object.and_then(|map| map.get("left")), -2000.0, 4000.0, 0.0);
        let top = clamp_from_json(object.and_then(|map| map.get("top")), -2000.0, 4000.0, 0.0);
        let right = clamp_from_json(
            object.and_then(|map| map.get("right")),
            left + 1.0,
            6000.0,
            left + 1.0,
        );
        let bottom = clamp_from_json(
            object.and_then(|map| map.get("bottom")),
            top + 1.0,
            6000.0,
            top + 1.0,
        );
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

/// 屏幕矩形（DIP）。桌面歌词窗口的初始 bounds 计算用它。
#[derive(Debug, Clone, Copy, PartialEq)]
struct WindowRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// 复刻 `desktop/desktop-lyrics-bounds.js` 的 `defaultBounds()`。
///
/// 注意 `width/height` 的公式对顺序敏感：`min(max(880, w*0.72), w-96)`，
/// 在小屏上 `w-96` 可能比 880 还小。
fn default_lyrics_bounds(area: WindowRect, state: &Value) -> WindowRect {
    let y_ratio = clamp_from_json(state.get("y"), 0.08, 0.92, 0.76);
    let width = (880.0f64.max(area.width * 0.72))
        .min(area.width - 96.0)
        .round();
    let height = (340.0f64.max(area.height * 0.38))
        .min(560.0)
        .min(area.height - 96.0)
        .round();
    let x = (area.x + (area.width - width) / 2.0).round();
    // Electron 以 y 为「窗口中心的高度比例」，所以这里减掉半高。
    let y = (area.y + area.height * y_ratio - height / 2.0).round();
    WindowRect {
        x,
        y,
        width,
        height,
    }
}

/// Electron 的 `clamp(value, min, max, fallback)`：非有限数走 fallback，否则钳制。
fn clamp_from_json(value: Option<&Value>, min: f64, max: f64, fallback: f64) -> f64 {
    match value.and_then(Value::as_f64) {
        Some(number) if number.is_finite() => number.clamp(min, max),
        _ => fallback,
    }
}

fn finite_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// 圆角钳制：`Math.round` 后钳到 0..120；非有限值返回 None（Electron 直接忽略这次调用）。
fn normalize_corner_radius(value: f64) -> Option<u32> {
    if !value.is_finite() {
        return None;
    }
    Some(value.round().clamp(0.0, MAX_CORNER_RADIUS) as u32)
}

/// 当前应用外壳圆角（0..120 DIP）。WPE 壁纸合成层按它裁圆角，保证原生壁纸和
/// 前端 `clip-path` 的外壳圆角一致（Electron `wallpaperEngineHostCornerRadius`）。
pub(crate) fn current_corner_radius() -> u32 {
    with_state(|state| state.corner_radius)
}

/// 拖动步长：`desktop/desktop-lyrics.js` 的 `moveBy()` 把 dx/dy 钳在 ±160 再取整。
fn clamp_drag_step(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    value.round().clamp(-160.0, 160.0)
}

// ===========================================================================
// 全局状态（顶替 Electron 主进程里的 controller）
// ===========================================================================

#[derive(Debug)]
struct LyricsState {
    enabled: bool,
    /// `state.clickThrough`：true = 鼠标穿透 = 锁定。Electron 的 `isLocked()` 等价。
    click_through: bool,
    pointer_capture: bool,
    /// `updateDesktopLyrics` 的 payload 合并结果，原样转给歌词窗口。
    payload: Map<String, Value>,
    hot_bounds: Option<HotBounds>,
    /// 上次采用的 y 比例，用来复刻 Electron `create()` 的 `yChanged` 检测。
    y_ratio: f64,
}

impl Default for LyricsState {
    fn default() -> Self {
        Self {
            enabled: false,
            // Electron 默认 clickThrough: true —— 桌面歌词一开始就是锁定的。
            click_through: true,
            pointer_capture: false,
            payload: Map::new(),
            hot_bounds: None,
            y_ratio: 0.76,
        }
    }
}

impl LyricsState {
    fn is_locked(&self) -> bool {
        self.click_through
    }

    /// `{...state, ...payload}` 的浅合并；同时按 payload 里的 clickThrough 更新锁定态。
    fn merge_payload(&mut self, payload: Option<&Value>) {
        if let Some(Value::Object(object)) = payload {
            for (key, value) in object {
                self.payload.insert(key.clone(), value.clone());
            }
        }
        if let Some(click_through) = self.payload.get("clickThrough").and_then(Value::as_bool) {
            self.click_through = click_through;
        }
    }

    /// 下发给歌词窗口的完整状态：payload + 由 Rust 权威的 enabled/clickThrough。
    fn effective_payload(&self) -> Value {
        let mut payload = self.payload.clone();
        payload.insert("enabled".to_string(), Value::Bool(self.enabled));
        payload.insert("clickThrough".to_string(), Value::Bool(self.click_through));
        Value::Object(payload)
    }

    /// `desktop-lyrics.js` 的 `setLockState(locked)`。
    fn set_lock_state(&mut self, locked: bool) {
        self.click_through = locked;
        if locked {
            self.pointer_capture = false;
        }
    }
}

#[derive(Debug)]
struct BridgeState {
    corner_radius: u32,
    software_locked: bool,
    zone: Option<ControllerZone>,
    controller_hover: bool,
    pointer_route: Value,
    lyrics: LyricsState,
}

impl Default for BridgeState {
    fn default() -> Self {
        Self {
            corner_radius: DEFAULT_CORNER_RADIUS,
            software_locked: false,
            zone: None,
            controller_hover: false,
            pointer_route: json!({ "overSoftwareUi": false, "overDesktopControls": false }),
            lyrics: LyricsState::default(),
        }
    }
}

fn state() -> &'static Mutex<BridgeState> {
    static STATE: OnceLock<Mutex<BridgeState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(BridgeState::default()))
}

/// 取锁并执行。中毒（某个命令 panic）时降级为「继续用最后状态」，不让后续命令全挂。
fn with_state<T>(update: impl FnOnce(&mut BridgeState) -> T) -> T {
    let mut guard: MutexGuard<'_, BridgeState> = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    update(&mut guard)
}

// ===========================================================================
// 窗口命令（对应 desktop/ipc-window-controls.js）
// ===========================================================================

#[tauri::command]
pub fn toggle_maximize(window: WebviewWindow) -> Value {
    // 名字叫切换最大化，但 Electron 的 `desktop-window-toggle-maximize` 实际调的是
    // `toggleFullscreen(win)`（desktop/ipc-window-controls.js:49-56），这里照抄：
    // 进全屏前先锁住子窗缩放，退出时再放开（Electron 的 resize guard）。
    let fullscreen = window.is_fullscreen().unwrap_or(false);
    if fullscreen {
        let _ = window.set_resizable(true);
        let _ = window.set_fullscreen(false);
    } else {
        let _ = window.set_resizable(false);
        let _ = window.set_fullscreen(true);
    }
    let fullscreen = window.is_fullscreen().unwrap_or(false);
    apply_native_corner(!fullscreen);
    crate::p3::desktop::strip_now("toggle-maximize");
    crate::commands::window_get_state(window)
}

#[tauri::command]
pub fn exit_fullscreen_windowed(window: WebviewWindow) -> Value {
    // `desktop-window-exit-fullscreen-windowed` → exitFullscreenToWindow(win)：
    // 只在确实全屏时退出，并恢复可缩放。
    if window.is_fullscreen().unwrap_or(false) {
        let _ = window.set_resizable(true);
        let _ = window.set_fullscreen(false);
    }
    apply_native_corner(true);
    crate::p3::desktop::strip_now("exit-fullscreen-windowed");
    crate::commands::window_get_state(window)
}

#[tauri::command]
/// `desktop-window-restore`：Electron 的 `win.restore()`（从最小化恢复；全屏态由
/// exitFullscreenWindowed 处理，这里只 unminimize）。
pub fn restore_window(window: WebviewWindow) -> Value {
    let _ = window.unminimize();
    // 从最小化恢复会让 DWM 重新画一遍窗框（用户复现路径之一）。
    let raw = crate::p3::window::main_hwnd();
    if let Some(raw) = raw {
        let _ = mineradio_native::dwm::strip_caption(raw);
    }
    crate::commands::window_get_state(window)
}

#[tauri::command]
pub fn set_window_corner_radius(radius: Option<f64>) -> Value {
    // Electron 只做「校验 + 记录 + 交给自绘前端」：`mineradio-window-corner-radius` 把
    // 0..120 的圆角存进 `rendererWindowCornerRadius`，页面用 `#desktop-window-shell` 的
    // clip-path 画出来（`public/js/modules/06-waveform/..` 那条 setWindowCornerRadius）。
    // Tauri 窗口没有 per-window 圆角，硬塞 DWM 反而会和前端 clip-path 打架，所以这里
    // 只记录状态（与 JS 一致），返回值里带当前生效值方便排查。
    let effective = with_state(|state| {
        if let Some(clamped) = radius.and_then(normalize_corner_radius) {
            state.corner_radius = clamped;
        }
        state.corner_radius
    });
    apply_native_corner(effective > 0);
    crate::p3::desktop::strip_now("corner-radius");
    // 把新半径同步给活着的 WPE 合成层（Electron 的 updateDwmCornerRadius 语义）。
    crate::p3::wpe::refresh_host_corner_radius();
    json!({ "ok": true, "radius": effective })
}

// ===========================================================================
// 桌面控制器 / 软件锁命令（对应 desktop/ipc-desktop-mode.js）
// ===========================================================================

#[tauri::command]
pub fn set_desktop_software_locked(locked: bool) -> Value {
    let value = set_desktop_software_locked_inner(locked);
    crate::p3::desktop::strip_now("software-lock");
    value
}

fn set_desktop_software_locked_inner(locked: bool) -> Value {
    // 前端消费形状（04-desktop-overlay-fullscreen.js:582-590）：result 是对象且
    // `result.ok === true` 才认，且**不能**带 `status` 字段（那是别的命令的运行时状态）。
    with_state(|state| {
        state.software_locked = locked;
        if !locked {
            state.controller_hover = false;
        }
    });
    json!({ "ok": true, "softwareInteractionLocked": locked })
}

#[tauri::command]
pub fn set_desktop_controller_zone(zone: Option<Value>) -> Value {
    // Electron 的 `mineradio-full-desktop-controller-zone` 只做归一化 + 存起来；
    // 真正的命中检测在 60ms 轮询里（这里搬进 `desktop_bridge_state`）。
    with_state(|state| {
        state.zone = zone.as_ref().and_then(ControllerZone::from_value);
        if state.zone.is_none() {
            state.controller_hover = false;
        }
    });
    crate::p3::desktop::strip_now("controller-zone");
    json!({ "ok": true })
}

#[tauri::command]
pub fn update_desktop_pointer_route(route: Option<Value>) -> Value {
    // `desktop/preload.js` 只透传两个布尔；Electron 的
    // `fullDesktopModeRuntime.updatePointerRoute()` 也只关心这两个，别存整包。
    let object = route.as_ref().and_then(Value::as_object);
    let over_software_ui = object
        .and_then(|map| map.get("overSoftwareUi"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let over_desktop_controls = object
        .and_then(|map| map.get("overDesktopControls"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    with_state(|state| {
        state.pointer_route = json!({
            "overSoftwareUi": over_software_ui,
            "overDesktopControls": over_desktop_controls,
        });
    });
    crate::p3::desktop::strip_now("pointer-route");
    json!({ "ok": true })
}

#[tauri::command]
pub fn request_desktop_keyboard_focus(window: WebviewWindow, reason: Option<String>) -> Value {
    // `desktop/ipc-desktop-mode.js` 的兜底分支：拿不到 runtime 时直接 focus 窗口并回报
    // `{ok, focused}`。reason 在 preload 里已经 `String(reason||'renderer-pointerdown').slice(0,80)`。
    let reason: String = reason
        .unwrap_or_else(|| "renderer-pointerdown".to_string())
        .chars()
        .take(80)
        .collect();
    let focused = window.set_focus().is_ok() && window.is_focused().unwrap_or(false);
    json!({ "ok": true, "focused": focused, "reason": reason })
}

/// 主窗轮询入口：把 Rust 侧状态一次性交给前端补丁做 diff。
///
/// 为什么是轮询而不是事件：`window.__TAURI_INTERNALS__` 没有暴露 listen/emit，
/// 走 `plugin:event|listen` 又需要额外的 ACL 和 callback transform（见 commands.js 里的
/// Spotify 实现）。三条订阅（控制器 hover / 歌词 enabled / 歌词 locked）共用一个
/// 80ms 采样，比每条命令单独开事件通道更简单，也不会漏掉状态。
#[tauri::command]
pub fn desktop_bridge_state(app: AppHandle) -> Value {
    // 光标是**物理**屏幕坐标；zone 是渲染进程给的 CSS 像素（DIP）屏幕坐标。
    // 主窗口 scale_factor 换算在单屏 / 单一 DPI 下是准的；混合 DPI 下会有偏差（见报告）。
    let cursor = app.get_webview_window("main").and_then(|window| {
        let position = window.cursor_position().ok()?;
        let scale = window.scale_factor().ok()?;
        if scale <= 0.0 {
            return None;
        }
        Some(LogicalPosition::new(position.x / scale, position.y / scale))
    });
    with_state(|state| {
        // 与 Electron 的 60ms 轮询同一套条件：只有「软件锁 + 区域存在」才做命中检测。
        let hover = match (state.zone.as_ref(), cursor.as_ref()) {
            (Some(zone), Some(point)) => state.software_locked && zone.contains(point.x, point.y),
            _ => false,
        };
        state.controller_hover = hover;
        json!({
            "cornerRadius": state.corner_radius,
            "softwareLocked": state.software_locked,
            "controller": { "active": state.zone.is_some(), "hover": hover },
            "pointerRoute": state.pointer_route.clone(),
            "lyrics": {
                "enabled": state.lyrics.enabled,
                "locked": state.lyrics.is_locked(),
                // pointerCapture/hotBounds 在 Tauri 里只记录、不驱动鼠标穿透（见
                // desktop_lyrics_set_pointer_capture 的注释），但放进快照方便排查
                // 「为什么窗口没反应」——JS 侧不做 diff。
                "pointerCapture": state.lyrics.pointer_capture,
                "hotBounds": match state.lyrics.hot_bounds {
                    Some(bounds) => json!({
                        "left": bounds.left,
                        "top": bounds.top,
                        "right": bounds.right,
                        "bottom": bounds.bottom,
                    }),
                    None => Value::Null,
                },
            },
        })
    })
}

// ===========================================================================
// 桌面歌词（对应 desktop/main.js:4832-4887 + desktop/desktop-lyrics.js）
// ===========================================================================

fn set_desktop_lyrics_enabled_on_main(
    app: &AppHandle,
    enabled: bool,
    payload: Option<Value>,
) -> Value {
    // Electron：enabled ? create(payload||{}) + broadcastEnabled(true) : close()。
    // `create()` 的 `state = {...state, ...payload, enabled: true}` —— enabled 被强制为 true。
    let result = if enabled {
        with_state(|state| {
            state.lyrics.merge_payload(payload.as_ref());
            state.lyrics.enabled = true;
        });
        sync_lyrics_window(app)
    } else {
        close_lyrics_window(app);
        Ok(())
    };
    lyrics_result(result)
}

/// 桌面歌词开/关。命令必须 `async` + 派发主线程：`create_lyrics_window` 里的
/// `WebviewWindowBuilder::build` 不能在同步命令（主线程）里直接调，否则会死锁整个主线程
/// —— 实测连 `getState` 都会一起超时。做法与 `login_window.rs` 一致。
#[tauri::command]
pub async fn set_desktop_lyrics_enabled(
    app: AppHandle,
    enabled: bool,
    payload: Option<Value>,
) -> Value {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app_for_call = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        let result = set_desktop_lyrics_enabled_on_main(&app_for_call, enabled, payload);
        let _ = tx.send(result);
    }) {
        return lyrics_result(Err(format!("MAIN_THREAD_DISPATCH_FAILED: {error}")));
    }
    match rx.await {
        Ok(result) => result,
        Err(_) => lyrics_result(Err("MAIN_THREAD_TASK_DROPPED".to_string())),
    }
}

fn update_desktop_lyrics_on_main(app: &AppHandle, payload: Option<Value>) -> Value {
    // Electron 的 update()：`state={...state,...payload}`；enabled 还是 true 就走 create()
    // （会重建已经关掉的窗口、按 y 变化重排），否则只存状态不碰窗口。
    with_state(|state| state.lyrics.merge_payload(payload.as_ref()));
    let enabled = with_state(|state| state.lyrics.enabled);
    let result = if enabled {
        sync_lyrics_window(app)
    } else {
        Ok(())
    };
    lyrics_result(result)
}

/// 桌面歌词状态推送。与 `set_desktop_lyrics_enabled` 同因：窗口不存在时这里也会建窗，
/// 所以同样 async + 派发主线程。
#[tauri::command]
pub async fn update_desktop_lyrics(app: AppHandle, payload: Option<Value>) -> Value {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app_for_call = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        let result = update_desktop_lyrics_on_main(&app_for_call, payload);
        let _ = tx.send(result);
    }) {
        return lyrics_result(Err(format!("MAIN_THREAD_DISPATCH_FAILED: {error}")));
    }
    match rx.await {
        Ok(result) => result,
        Err(_) => lyrics_result(Err("MAIN_THREAD_TASK_DROPPED".to_string())),
    }
}

// ---- 歌词窗口自己 invoke 的 overlay 命令（desktop/overlay-preload.js 的等价物）----

#[tauri::command]
pub fn desktop_lyrics_set_pointer_capture(active: bool) -> Value {
    with_state(|state| state.lyrics.pointer_capture = active);
    // 偏差：Electron 的 `shouldIgnore = locked || !pointerCapture` 配合
    // `setIgnoreMouseEvents(..., {forward:true})` 实现「悬停在歌词上才可交互」。
    // Tauri 2 的 `set_ignore_cursor_events` 没有 forward 选项，指针捕获一开穿透，
    // 页面就再也收不到 pointerleave 去关它 —— 会永久吃鼠标。所以这里只记录，
    // 是否穿透**只**由锁定态决定（见 `apply_lyrics_mouse_behavior`）。
    json!({ "ok": true })
}

#[tauri::command]
pub fn desktop_lyrics_set_hot_bounds(bounds: Option<Value>) -> Value {
    with_state(|state| {
        state.lyrics.hot_bounds = bounds.as_ref().map(HotBounds::from_value);
    });
    json!({ "ok": true })
}

#[tauri::command]
pub fn desktop_lyrics_set_lock_state(app: AppHandle, locked: bool) -> Value {
    // `desktop-lyrics.js` 的 setLockState()：写 clickThrough、锁定时清指针捕获、
    // 重算鼠标行为、给主窗广播 lock-state、返回 {ok:true, locked}。
    with_state(|state| state.lyrics.set_lock_state(locked));
    apply_lyrics_mouse_behavior(&app);
    push_lyrics_state(&app);
    let locked = with_state(|state| state.lyrics.is_locked());
    json!({ "ok": true, "locked": locked })
}

#[tauri::command]
pub fn desktop_lyrics_move_by(app: AppHandle, dx: Option<f64>, dy: Option<f64>) -> Value {
    // `desktop-lyrics.js` 的 moveBy()：没有窗口 → NO_DESKTOP_LYRICS_WINDOW；
    // 锁定 → DESKTOP_LYRICS_LOCKED；否则按 ±160 的步长移动并返回 {ok:true}。
    let Some(window) = app.get_webview_window(LYRICS_LABEL) else {
        return json!({ "ok": false, "error": "NO_DESKTOP_LYRICS_WINDOW" });
    };
    if with_state(|state| state.lyrics.is_locked()) {
        return json!({ "ok": false, "error": "DESKTOP_LYRICS_LOCKED" });
    }
    let step_x = clamp_drag_step(dx.unwrap_or(0.0));
    let step_y = clamp_drag_step(dy.unwrap_or(0.0));
    let Ok(scale) = window.scale_factor() else {
        return json!({ "ok": false, "error": "DESKTOP_LYRICS_MOVE_FAILED" });
    };
    let Ok(position) = window.outer_position() else {
        return json!({ "ok": false, "error": "DESKTOP_LYRICS_MOVE_FAILED" });
    };
    let target = LogicalPosition::new(
        position.x as f64 / scale + step_x,
        position.y as f64 / scale + step_y,
    );
    match window.set_position(target) {
        Ok(()) => json!({ "ok": true }),
        Err(_) => json!({ "ok": false, "error": "DESKTOP_LYRICS_MOVE_FAILED" }),
    }
}

// ---- 内部实现 ----

fn lyrics_result(result: Result<(), String>) -> Value {
    match result {
        Ok(()) => json!({ "ok": true }),
        Err(detail) => json!({ "ok": false, "error": "DESKTOP_LYRICS_FAILED", "detail": detail }),
    }
}

/// 合并后的状态同步到窗口：没有就建，有就按需重排/改穿透/推状态。
fn sync_lyrics_window(app: &AppHandle) -> Result<(), String> {
    let (enabled, reposition, click_through) = with_state(|state| {
        let before = state.lyrics.y_ratio;
        let after = clamp_from_json(state.lyrics.payload.get("y"), 0.08, 0.92, 0.76);
        state.lyrics.y_ratio = after;
        (
            state.lyrics.enabled,
            (after - before).abs() > 0.001,
            state.lyrics.click_through,
        )
    });
    if !enabled {
        return Ok(());
    }
    let created = ensure_lyrics_window(app, reposition)?;
    if created {
        // 新窗口的 bounds 在 create 里已经设好，这里只需要补穿透 + 首帧状态。
        if let Some(window) = app.get_webview_window(LYRICS_LABEL) {
            let _ = window.set_ignore_cursor_events(click_through);
        }
    } else if reposition {
        position_lyrics_window(app)?;
    } else if let Some(window) = app.get_webview_window(LYRICS_LABEL) {
        let _ = window.set_ignore_cursor_events(click_through);
    }
    push_lyrics_state(app);
    Ok(())
}

fn ensure_lyrics_window(app: &AppHandle, reposition: bool) -> Result<bool, String> {
    if let Some(window) = app.get_webview_window(LYRICS_LABEL) {
        // 单实例复用：已存在就 show（关掉后又被 update 拉起时用得上），不重建。
        if !window.is_visible().unwrap_or(true) {
            let _ = window.show();
        }
        if reposition {
            position_lyrics_window(app)?;
        }
        return Ok(false);
    }
    create_lyrics_window(app)
}

fn create_lyrics_window(app: &AppHandle) -> Result<bool, String> {
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "NO_MAIN_WINDOW".to_string())?;
    let main_url = main
        .url()
        .map_err(|error| format!("MAIN_URL_UNAVAILABLE: {error}"))?;

    // 与 Electron 的 overlayUrl('desktop-lyrics.html') 同源：主窗 origin + 同一路径。
    // 初始状态用 `?state=<json>` 传（public/desktop-lyrics.html 末尾会 JSON.parse 后 applyState），
    // 之后每次更新走 eval 推送。beatMap/customFont 可能很大，URL 里剥掉，等页面加载完再推全量。
    let payload = with_state(|state| state.lyrics.effective_payload());
    let mut lyrics_url = main_url.clone();
    lyrics_url.set_path(&format!("/{LYRICS_PAGE}"));
    lyrics_url.set_query(None);
    lyrics_url
        .query_pairs_mut()
        .append_pair("state", &compact_lyrics_state(&payload));

    // 初始化脚本必须是同一份 shim：桌面歌词页要走我们补的 window.desktopOverlay。
    let shim = bridge::shim_for(
        main_url.port().unwrap_or(80),
        &crate::sysinfo::system_release(),
        crate::bridge::session_token(),
    );
    let bounds = lyrics_bounds(&main, &payload);

    let mut builder =
        WebviewWindowBuilder::new(app, LYRICS_LABEL, WebviewUrl::External(lyrics_url))
            .title(LYRICS_TITLE)
            .inner_size(bounds.width, bounds.height)
            .position(bounds.x, bounds.y)
            // 参数照 `desktop/desktop-lyrics.js` 的 BrowserWindow：frame:false、
            // transparent:true、hasShadow:false、resizable:false、skipTaskbar:true、
            // focusable:false（Tauri 只能先 focused(false) 再 set_focusable(false)）、
            // show:false（页面加载完再 show，见 on_page_load）。
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .resizable(false)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .focused(false)
            .visible(false)
            // 导航白名单：桌面歌词窗只能停在本地服务的 desktop-lyrics.html。
            .on_navigation(crate::nav_guard::allow_local_page(
                main_url.port().unwrap_or(80),
                "/desktop-lyrics.html",
            ))
            .initialization_script(&shim);
    // 必须复用主窗的 WebView2 环境：同一 user data folder 不能配两套 browser args。
    if let Some(environment) = app.try_state::<crate::WebviewEnv>() {
        if let Some(args) = environment.args.as_deref() {
            builder = builder.additional_browser_args(args);
        }
        if let Some(directory) = environment.data_dir.as_ref() {
            builder = builder.data_directory(directory.clone());
        }
    }
    // 页面加载完成后补推一次完整状态并显示（Electron 是 ready-to-show → showInactive；
    // Tauri 没有 ready-to-show，did-finish-load 是最近的一帧）。
    let app_for_load = app.clone();
    builder = builder.on_page_load(move |window, payload| {
        if matches!(payload.event(), PageLoadEvent::Finished) {
            push_lyrics_state(&app_for_load);
            let _ = window.show();
        }
    });

    let window = builder
        .build()
        .map_err(|error| format!("DESKTOP_LYRICS_WINDOW_FAILED: {error}"))?;

    // focusable:false 的等价物：不让这个窗口抢键盘焦点（Electron 的 showInactive 语义）。
    let _ = window.set_focusable(false);
    let click_through = with_state(|state| state.lyrics.click_through);
    let _ = window.set_ignore_cursor_events(click_through);
    // 用户如果从任务栏/系统把它关掉，状态要跟着回到 enabled:false，否则下一次 update
    // 会在主窗不知情的情况下把窗口又拉起来。
    let window_for_events = window.clone();
    window_for_events.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            with_state(|state| {
                state.lyrics.enabled = false;
                state.lyrics.pointer_capture = false;
                state.lyrics.hot_bounds = None;
            });
        }
    });
    // 窗口透明，先 show 不会有 Electron 那种白色 flash；页面一生效就直接可见。
    let _ = window.show();
    Ok(true)
}

fn position_lyrics_window(app: &AppHandle) -> Result<(), String> {
    let Some(window) = app.get_webview_window(LYRICS_LABEL) else {
        return Ok(());
    };
    let Some(main) = app.get_webview_window("main") else {
        return Ok(());
    };
    let payload = with_state(|state| state.lyrics.effective_payload());
    let bounds = lyrics_bounds(&main, &payload);
    window
        .set_position(LogicalPosition::new(bounds.x, bounds.y))
        .map_err(|error| format!("DESKTOP_LYRICS_MOVE_FAILED: {error}"))?;
    window
        .set_size(LogicalSize::new(bounds.width, bounds.height))
        .map_err(|error| format!("DESKTOP_LYRICS_MOVE_FAILED: {error}"))?;
    Ok(())
}

/// 主窗所在**主显示器**的可用区域（DIP）。Electron 的 `defaultBounds` 用
/// `screen.getPrimaryDisplay().bounds`（不是 workArea），这里保持一致。
fn lyrics_bounds(main: &WebviewWindow, state: &Value) -> WindowRect {
    let monitor: Option<Monitor> = main
        .primary_monitor()
        .ok()
        .flatten()
        .or_else(|| main.current_monitor().ok().flatten());
    let area = match monitor {
        Some(monitor) => {
            let scale = monitor.scale_factor();
            let scale = if scale > 0.0 { scale } else { 1.0 };
            let position = monitor.position();
            let size = monitor.size();
            WindowRect {
                x: position.x as f64 / scale,
                y: position.y as f64 / scale,
                width: size.width as f64 / scale,
                height: size.height as f64 / scale,
            }
        }
        // 拿不到显示器时退一份保守的 1280x720 逻辑屏，至少窗口在屏幕内。
        None => WindowRect {
            x: 0.0,
            y: 0.0,
            width: 1280.0,
            height: 720.0,
        },
    };
    default_lyrics_bounds(area, state)
}

fn apply_lyrics_mouse_behavior(app: &AppHandle) {
    let Some(window) = app.get_webview_window(LYRICS_LABEL) else {
        return;
    };
    let click_through = with_state(|state| state.lyrics.click_through);
    let _ = window.set_ignore_cursor_events(click_through);
}

fn close_lyrics_window(app: &AppHandle) {
    // `desktop-lyrics.js` 的 close()：先落状态再关窗（窗口 Destroyed 事件里还会再清一次）。
    with_state(|state| {
        state.lyrics.enabled = false;
        state.lyrics.pointer_capture = false;
        state.lyrics.hot_bounds = None;
    });
    if let Some(window) = app.get_webview_window(LYRICS_LABEL) {
        if window.close().is_err() {
            let _ = window.destroy();
        }
    }
}

/// 把当前状态用 eval 推给歌词窗口的 `window.__mineradioDesktopLyricsPushState`。
///
/// 页面在 `?state=` 里拿过一份初始状态，这里推送的是之后每次更新（进度/文本/锁定/颜色）。
fn push_lyrics_state(app: &AppHandle) {
    let Some(window) = app.get_webview_window(LYRICS_LABEL) else {
        return;
    };
    let payload = with_state(|state| state.lyrics.effective_payload());
    // payload 是 serde_json 生成的合法 JSON，也就是合法 JS 字面量。
    let script = format!(
        "window.__mineradioDesktopLyricsPushState && window.__mineradioDesktopLyricsPushState({payload});"
    );
    let _ = window.eval(script);
}

/// 去掉可能撑爆 URL 的大字段（页面加载完 `push_lyrics_state` 会补全量）。
fn compact_lyrics_state(payload: &Value) -> String {
    let mut object = payload.as_object().cloned().unwrap_or_default();
    object.remove("beatMap");
    object.remove("customFont");
    serde_json::to_string(&Value::Object(object)).unwrap_or_else(|_| "{}".to_string())
}

// ===========================================================================
// 纯逻辑单测（不依赖 Tauri runtime）
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn area(width: f64, height: f64) -> WindowRect {
        WindowRect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        }
    }

    #[test]
    fn corner_radius_rounds_and_clamps_like_electron() {
        assert_eq!(normalize_corner_radius(20.4), Some(20));
        assert_eq!(normalize_corner_radius(20.5), Some(21));
        assert_eq!(normalize_corner_radius(999.0), Some(120));
        assert_eq!(normalize_corner_radius(-5.0), Some(0));
        assert_eq!(normalize_corner_radius(f64::NAN), None);
        assert_eq!(normalize_corner_radius(f64::INFINITY), None);
    }

    #[test]
    fn controller_zone_requires_finite_positive_rect() {
        let valid = json!({ "x": 10, "y": 20, "width": 300, "height": 40 });
        let zone = ControllerZone::from_value(&valid).expect("合法区域应通过");
        assert!(zone.contains(10.0, 20.0), "左/上边界是闭区间");
        assert!(zone.contains(310.0, 60.0), "右/下边界是闭区间");
        assert!(!zone.contains(309.5, 61.0));

        for invalid in [
            json!({ "x": 0, "y": 0, "width": 0, "height": 10 }),
            json!({ "x": 0, "y": 0, "width": 10, "height": -1 }),
            json!({ "x": "10", "y": 0, "width": 10, "height": 10 }),
            json!({ "x": 0, "y": 0, "width": 10 }),
            json!(null),
        ] {
            assert!(
                ControllerZone::from_value(&invalid).is_none(),
                "非法区域应作废：{invalid}"
            );
        }
    }

    #[test]
    fn hot_bounds_clamp_like_desktop_lyrics() {
        let bounds = HotBounds::from_value(&json!({
            "left": -5000, "top": 9000, "right": -20, "bottom": 10
        }));
        assert_eq!(bounds.left, -2000.0);
        assert_eq!(bounds.top, 4000.0);
        // Electron：right = clamp(value, left+1, 6000, left+1)。left=-2000 时下界是
        // -1999，所以 -20 原样保留（不会被抬到 1）。下面再补一个低于下界的用例。
        assert_eq!(bounds.right, -20.0);
        // top 被抬到 4000，bottom 的下界随之变成 4001（Electron 同款联动）。
        assert_eq!(bounds.bottom, 4001.0);

        let below_floor =
            HotBounds::from_value(&json!({ "left": 100, "right": -50, "bottom": -50 }));
        assert_eq!(below_floor.right, 101.0, "right 下界 = left + 1");
        assert_eq!(below_floor.bottom, 1.0, "bottom 下界 = top + 1");

        let defaults = HotBounds::from_value(&json!({}));
        assert_eq!(defaults.left, 0.0);
        assert_eq!(defaults.top, 0.0);
        assert_eq!(defaults.right, 1.0);
        assert_eq!(defaults.bottom, 1.0);
    }

    #[test]
    fn default_lyrics_bounds_matches_electron_formula_on_1080p() {
        let bounds = default_lyrics_bounds(area(1920.0, 1080.0), &json!({ "y": 0.76 }));
        assert_eq!(bounds.width, 1382.0);
        assert_eq!(bounds.height, 410.0);
        assert_eq!(bounds.x, 269.0);
        assert_eq!(bounds.y, 616.0);
    }

    #[test]
    fn default_lyrics_bounds_uses_min_before_max_on_small_screen() {
        let bounds = default_lyrics_bounds(area(1366.0, 768.0), &json!({}));
        assert_eq!(bounds.width, 984.0);
        assert_eq!(bounds.height, 340.0);
        assert_eq!(bounds.x, 191.0);
        assert_eq!(bounds.y, 414.0, "默认 y=0.76，窗口中心对齐");
    }

    #[test]
    fn payload_merge_keeps_previous_fields_and_tracks_click_through() {
        let mut lyrics = LyricsState::default();
        assert!(lyrics.is_locked(), "默认 clickThrough:true 即锁定");

        lyrics.merge_payload(Some(&json!({ "text": "第一行", "clickThrough": true })));
        assert_eq!(lyrics.payload.get("text"), Some(&json!("第一行")));
        assert!(lyrics.is_locked());

        lyrics.merge_payload(Some(&json!({ "text": "第二行", "progress": 0.5 })));
        assert_eq!(lyrics.payload.get("progress"), Some(&json!(0.5)));
        assert!(
            lyrics.is_locked(),
            "payload 没带 clickThrough 时保持原锁定态"
        );

        lyrics.merge_payload(Some(&json!({ "clickThrough": false })));
        assert!(!lyrics.is_locked(), "clickThrough:false 即解锁");

        let effective = lyrics.effective_payload();
        assert_eq!(effective.get("text"), Some(&json!("第二行")));
        assert_eq!(effective.get("clickThrough"), Some(&json!(false)));
    }

    #[test]
    fn lock_state_clears_pointer_capture_only_when_locking() {
        let mut lyrics = LyricsState {
            pointer_capture: true,
            ..Default::default()
        };

        lyrics.set_lock_state(true);
        assert!(lyrics.is_locked());
        assert!(!lyrics.pointer_capture, "锁定时要清掉指针捕获");

        lyrics.pointer_capture = true;
        lyrics.set_lock_state(false);
        assert!(!lyrics.is_locked());
        assert!(lyrics.pointer_capture, "解锁不该动指针捕获");
    }

    #[test]
    fn drag_steps_are_clamped_to_electron_limits() {
        assert_eq!(clamp_drag_step(500.0), 160.0);
        assert_eq!(clamp_drag_step(-500.0), -160.0);
        assert_eq!(clamp_drag_step(12.4), 12.0);
        assert_eq!(clamp_drag_step(f64::NAN), 0.0);
    }

    #[test]
    fn compact_state_drops_large_fields_for_url() {
        let compact = compact_lyrics_state(&json!({
            "text": "abc", "beatMap": { "huge": [1, 2, 3] }, "customFont": "base64...", "progress": 0.1
        }));
        assert!(!compact.contains("beatMap"));
        assert!(!compact.contains("customFont"));
        assert!(compact.contains("\"text\":\"abc\""));
    }

    #[test]
    fn pointer_route_state_shape_matches_preload() {
        let state = BridgeState::default();
        assert_eq!(
            state.pointer_route,
            json!({ "overSoftwareUi": false, "overDesktopControls": false })
        );
        assert_eq!(state.corner_radius, DEFAULT_CORNER_RADIUS);
        assert!(!state.software_locked);
        assert!(state.lyrics.is_locked());
    }
}
