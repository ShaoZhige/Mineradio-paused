//! 桌面悬浮窗（P2-2）：`music-widget` 透明置顶小窗的主进程实现。
//!
//! 对照二改版：
//! - `desktop/main.js` 的 `musicWidgetWindow` / `musicWidgetState` / `musicWidgetUserBounds`、
//!   `createMusicWidgetWindow` / `closeMusicWidgetWindow` / `sendMusicWidgetState` /
//!   `rememberMusicWidgetBounds`（默认 340x210、右上角、screen-saver 置顶）；
//! - IPC：主窗 `mineradio-music-widget-toggle` / `-update` / `-close`，widget
//!   `mineradio-music-widget-seek` / `-control`，广播 `-state` / `-seek` / `-control` / `-closed`。
//!
//! 与 Electron 的差异（都是 Tauri 侧的等价实现，不改变对外行为）：
//! 1. 窗口用 `WebviewWindowBuilder` 创建，页面取主窗同源 origin + `/music-widget.html`，
//!    **同一份 bridge shim** 注入（`bridge::shim_for`），前端补丁在
//!    `src-tauri/src/bridge/commands_p3_music_widget.js`；
//! 2. 主窗 → widget 状态推送用 `window.eval("__mineradioMusicWidgetPushState(...)")`
//!    （与桌面歌词同款）；widget → 主窗的点播/控制/关闭事件进一个 64 条封顶的队列，
//!    主窗桥以 100ms 轮询 `music_widget_poll_events` 取走（Tauri 2 的 event 插件
//!    需要额外 ACL + 监听 id 生命周期，对这三条低频小事件不划算）；
//! 3. 位置记忆：Electron 只在主进程内存里记 `musicWidgetUserBounds`；这里按方案书写到
//!    `<data root>/music-widget-bounds.json`（物理左上角 + 逻辑尺寸 + 当时的缩放），
//!    下次开窗 clamp 到当前显示器工作区（屏幕被拔掉/分辨率变了也能回到可见范围）。
//!    拖动用 350ms 防抖落盘（`Moved` 事件），关闭/退出前同步补写一次；
//! 4. Electron 的 `focusable:false` + `showInactive()`：Tauri 侧 `focused(false)` +
//!    `set_focusable(false)` + `visible(false)`，页面加载完再 `show()`（不抢焦点、不闪黑）；
//! 5. Electron 的 `setAlwaysOnTop(true, 'screen-saver')` 在 Tauri 没有对应 API，
//!    用 `always_on_top(true)`（普通置顶级，不覆盖独占全屏应用）；`visibleOnAllWorkspaces`
//!    在 Windows 上等价于 `visible_on_all_workspaces(true)`。
//!
//! 没有实现媒体键 / thumbar（不属于本任务）；悬浮窗的控制按钮只走本文件的事件队列，
//! 由主窗的 `public/js/features/playback/music-widget-sync.js` 执行现有的
//! `prevTrack` / `nextTrack` / `togglePlay` / `commitProgressSeek`。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Map, Value};
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::webview::PageLoadEvent;
use tauri::{
    AppHandle, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

use crate::bridge;

/// 悬浮窗的窗口 label。`capabilities/music-widget.json` 的 `windows` 按这个值匹配
/// （`remote.urls` 按 origin 放行），否则那个窗口的 `invoke` 会被 ACL 挡掉。
pub const MUSIC_WIDGET_LABEL: &str = "music-widget";
/// 悬浮窗页面（与主窗同源静态页面，public/music-widget.html）。
pub const MUSIC_WIDGET_PAGE: &str = "music-widget.html";
/// 窗口标题（与二改版 `createMusicWidgetWindow` 的 title 一致）。
pub const MUSIC_WIDGET_TITLE: &str = "Mineradio 桌面小组件";
/// 位置记忆文件（相对 data root，与方案书 §4.9 一致）。
pub const BOUNDS_FILE_NAME: &str = "music-widget-bounds.json";

/// 二改版 `musicWidgetDefaultBounds`：340x210，右上角，y = max(48, 屏高 * 12%)。
const WIDGET_WIDTH: f64 = 340.0;
const WIDGET_HEIGHT: f64 = 210.0;
const EDGE_MARGIN_X: f64 = 24.0;
const EDGE_MARGIN_X_MIN: f64 = 12.0;
const TOP_MARGIN_MIN: f64 = 48.0;
const TOP_MARGIN_RATIO: f64 = 0.12;
/// 位置文件里允许的最小逻辑尺寸（防坏数据把窗口缩成一条线）。
const MIN_WIDTH: f64 = 120.0;
const MIN_HEIGHT: f64 = 80.0;
/// 事件队列上限：主窗不轮询（页面重载/退出）时不至于无限增长。
const MAX_EVENTS: usize = 64;
/// 拖动落盘防抖（Electron 只在内存里更新，这里延后写盘避免每个 Moved 都写文件）。
const SAVE_DEBOUNCE_MS: u64 = 350;

// ===========================================================================
// 纯逻辑：显示器区域 / 位置记忆 / clamp（可脱离 Tauri 单测）
// ===========================================================================

/// 一块显示器工作区（物理像素）与它的缩放。纯数据，方便单测。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenArea {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub primary: bool,
}

/// `music-widget-bounds.json` 的形状：物理左上角 + 逻辑（DIP）尺寸 + 记录时的缩放。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

/// 解析后的窗口矩形：x/y 是物理像素，width/height 是逻辑尺寸（DIP）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WidgetRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

fn valid_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

impl SavedBounds {
    /// 从磁盘 JSON 解析；缺字段 / 非数字 / 越界 / 负尺寸一律视为没有记录。
    pub fn from_json(value: &Value) -> Option<Self> {
        let number = |key: &str| value.get(key).and_then(Value::as_f64);
        let (x, y, width, height, scale) = (
            number("x")?,
            number("y")?,
            number("width")?,
            number("height")?,
            number("scale")?,
        );
        if !x.is_finite() || !y.is_finite() || x.abs() > 1.0e7 || y.abs() > 1.0e7 {
            return None;
        }
        if !width.is_finite() || !height.is_finite() || width < MIN_WIDTH || height < MIN_HEIGHT {
            return None;
        }
        if width > 1.0e5 || height > 1.0e5 {
            return None;
        }
        if !scale.is_finite() || !(0.1..=10.0).contains(&scale) {
            return None;
        }
        Some(Self {
            x,
            y,
            width,
            height,
            scale,
        })
    }

    pub fn to_json(self) -> Value {
        let round = |value: f64| (value * 1000.0).round() / 1000.0;
        json!({
            "x": round(self.x),
            "y": round(self.y),
            "width": round(self.width),
            "height": round(self.height),
            "scale": round(self.scale),
        })
    }
}

fn round_pixel(value: f64) -> f64 {
    value.round()
}

/// 默认位置：照二改版 `musicWidgetDefaultBounds()`（右上角，x 距右边 24、y 取屏高 12%
/// 且至少 48，最小 12 的内边距），但以**工作区**为基准并做 clamp（任务栏/小屏安全）。
fn default_rect(area: &ScreenArea) -> WidgetRect {
    let scale = valid_scale(area.scale);
    let wa_x = area.x / scale;
    let wa_y = area.y / scale;
    let wa_w = (area.width / scale).max(1.0);
    let wa_h = (area.height / scale).max(1.0);
    let width = WIDGET_WIDTH.min(wa_w);
    let height = WIDGET_HEIGHT.min(wa_h);
    let max_x = (wa_x + wa_w - width).max(wa_x);
    let max_y = (wa_y + wa_h - height).max(wa_y);
    let preferred_x = wa_x + (wa_w - width - EDGE_MARGIN_X).max(EDGE_MARGIN_X_MIN);
    let preferred_y = wa_y + (wa_h * TOP_MARGIN_RATIO).max(TOP_MARGIN_MIN);
    WidgetRect {
        x: round_pixel(preferred_x.clamp(wa_x, max_x) * scale),
        y: round_pixel(preferred_y.clamp(wa_y, max_y) * scale),
        width,
        height,
    }
}

/// 把记住的位置落到**当前**显示器集合里：
/// - 重叠面积最大的显示器优先（并列时主屏优先、再比中心距离）；
///   完全不与任何显示器重叠时，选中心最近的那块（拔掉副屏后拉回主屏）；
/// - 按目标显示器当前缩放换算物理尺寸，宽度/高度不超过工作区；
/// - 左上角 clamp 进工作区，保证整个窗口可见。
/// - 没有记录时走 [`default_rect`]（主屏，无主屏标记时用第一块）。
///
/// 返回 `None` 只在显示器列表为空时出现（调用方退一份保守几何）。
pub fn resolve_widget_rect(
    saved: Option<&SavedBounds>,
    screens: &[ScreenArea],
) -> Option<WidgetRect> {
    if screens.is_empty() {
        return None;
    }
    let Some(saved) = saved else {
        let primary = screens
            .iter()
            .find(|area| area.primary)
            .unwrap_or(&screens[0]);
        return Some(default_rect(primary));
    };

    let saved_scale = valid_scale(saved.scale);
    let phys_w = saved.width * saved_scale;
    let phys_h = saved.height * saved_scale;
    let center_x = saved.x + phys_w / 2.0;
    let center_y = saved.y + phys_h / 2.0;

    // 先找重叠面积最大的屏；全部无重叠时找中心最近的屏。
    let mut best_overlap: Option<(&ScreenArea, f64)> = None;
    for area in screens {
        let overlap_w = (saved.x + phys_w).min(area.x + area.width) - saved.x.max(area.x);
        let overlap_h = (saved.y + phys_h).min(area.y + area.height) - saved.y.max(area.y);
        let overlap = overlap_w.max(0.0) * overlap_h.max(0.0);
        if overlap <= 0.0 {
            continue;
        }
        let better = match best_overlap {
            None => true,
            Some((best, best_area)) => {
                if overlap > best_area {
                    true
                } else if (overlap - best_area).abs() < 0.5 {
                    (area.primary && !best.primary) || (area.primary == best.primary && false)
                } else {
                    false
                }
            }
        };
        if better {
            best_overlap = Some((area, overlap));
        }
    }

    let target: &ScreenArea = match best_overlap {
        Some((area, _)) => area,
        None => {
            let mut best: Option<(&ScreenArea, f64)> = None;
            for area in screens {
                let ax = area.x + area.width / 2.0;
                let ay = area.y + area.height / 2.0;
                let dx = ax - center_x;
                let dy = ay - center_y;
                let dist = dx * dx + dy * dy;
                let better = match best {
                    None => true,
                    Some((best_area, best_dist)) => {
                        if dist < best_dist {
                            true
                        } else if (dist - best_dist).abs() < 0.5 {
                            area.primary && !best_area.primary
                        } else {
                            false
                        }
                    }
                };
                if better {
                    best = Some((area, dist));
                }
            }
            best.map(|(area, _)| area).unwrap_or(&screens[0])
        }
    };

    let target_scale = valid_scale(target.scale);
    let wa_w_logical = (target.width / target_scale).max(1.0);
    let wa_h_logical = (target.height / target_scale).max(1.0);
    let width = saved.width.clamp(MIN_WIDTH.min(wa_w_logical), wa_w_logical);
    let height = saved
        .height
        .clamp(MIN_HEIGHT.min(wa_h_logical), wa_h_logical);
    let target_phys_w = width * target_scale;
    let target_phys_h = height * target_scale;
    let min_x = target.x;
    let min_y = target.y;
    let max_x = (target.x + target.width - target_phys_w).max(min_x);
    let max_y = (target.y + target.height - target_phys_h).max(min_y);
    Some(WidgetRect {
        x: round_pixel(saved.x.clamp(min_x, max_x)),
        y: round_pixel(saved.y.clamp(min_y, max_y)),
        width,
        height,
    })
}

/// widget 过来的 seek 比例：有限数 clamp 到 0..1，其余一律 0（对齐
/// `clampNumber(ratio, 0, 1, 0)` 的兜底）。
pub fn clamp_seek_ratio(ratio: Option<f64>) -> f64 {
    match ratio {
        Some(value) if value.is_finite() => value.clamp(0.0, 1.0),
        _ => 0.0,
    }
}

/// widget 控制事件只认这三个（对齐 main.js 的 `['prev','toggle','next'].includes(action)`）。
pub fn normalize_control_action(action: Option<&str>) -> Option<&'static str> {
    match action {
        Some("prev") => Some("prev"),
        Some("toggle") => Some("toggle"),
        Some("next") => Some("next"),
        _ => None,
    }
}

/// 与 JS 的对象展开 `{...old, ...patch}` 等价：只接受对象，逐键覆盖（浅合并）。
fn merge_payload(target: &mut Value, patch: &Value) {
    let Some(patch_map) = patch.as_object() else {
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Map::new());
    }
    if let Some(map) = target.as_object_mut() {
        for (key, value) in patch_map {
            map.insert(key.clone(), value.clone());
        }
    }
}

// ===========================================================================
// 进程内状态：payload / 事件队列 / 最近位置
// ===========================================================================

#[derive(Default)]
struct WidgetStore {
    /// 最近一次主窗推来的 payload（`update_music_widget` 只更新它，不建窗）。
    payload: Value,
    /// widget → 主窗 的事件队列：`{type:"seek"|"control"|"closed", payload?}`。
    events: VecDeque<Value>,
    /// 最近已知的窗口位置（内存）。
    bounds: Option<SavedBounds>,
    /// 本轮「关闭」事件是否已经入队（命令关闭入队后，Destroyed 事件不再重复入队）。
    closed_announced: bool,
    /// 建窗代数：每次 `open_widget` 自增。旧窗口迟到的 Destroyed 事件带着旧代数，
    /// 在「命令关闭后立刻重开」的竞态里不会把新一轮误判成已关闭。
    generation: u64,
}

fn store() -> &'static Mutex<WidgetStore> {
    static STORE: OnceLock<Mutex<WidgetStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(WidgetStore::default()))
}

/// 锁中毒时继续用里面的数据：单个命令 panic 不该让整个悬浮窗状态永久不可用。
fn with_store<R>(f: impl FnOnce(&mut WidgetStore) -> R) -> R {
    let mut guard = store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut guard)
}

/// 入口/退出互斥：避免连点两次 toggle 并发建出两个同 label 窗口。
fn toggle_guard() -> std::sync::MutexGuard<'static, ()> {
    static GUARD: OnceLock<Mutex<()>> = OnceLock::new();
    GUARD
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn bounds_path() -> std::path::PathBuf {
    crate::storage::data_root_or_temp().join(BOUNDS_FILE_NAME)
}

fn read_saved_bounds() -> Option<SavedBounds> {
    let raw = crate::storage::read_json(&bounds_path()).ok()?;
    SavedBounds::from_json(&raw)
}

fn write_saved_bounds(bounds: &SavedBounds) {
    let _ = crate::storage::write_json_atomic(&bounds_path(), &bounds.to_json());
}

fn load_saved_bounds() -> Option<SavedBounds> {
    with_store(|state| {
        if state.bounds.is_none() {
            state.bounds = read_saved_bounds();
        }
        state.bounds
    })
}

static SAVE_GEN: AtomicU64 = AtomicU64::new(0);
static SAVE_SCHEDULED: AtomicBool = AtomicBool::new(false);

// ===========================================================================
// 钉住（鼠标穿透）：只在图钉/关闭按钮的物理矩形内恢复交互
// ===========================================================================

/// 悬浮窗页传来的按钮矩形（物理像素，相对窗口内容区左上角）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct PinRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl PinRect {
    fn from_json(value: &Value) -> Option<Self> {
        let number = |key: &str| value.get(key).and_then(Value::as_f64);
        let (x, y, width, height) = (number("x")?, number("y")?, number("w")?, number("h")?);
        if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
            return None;
        }
        // 按钮不可能有 4000px 大；明显坏数据直接丢弃，别让命中区覆盖整窗。
        if x.abs() > 4000.0 || y.abs() > 4000.0 || width <= 0.0 || height <= 0.0 {
            return None;
        }
        if width > 4000.0 || height > 4000.0 {
            return None;
        }
        Some(Self {
            x,
            y,
            width,
            height,
        })
    }
}

fn parse_pin_rects(rects: Option<&[Value]>) -> Vec<PinRect> {
    rects
        .unwrap_or(&[])
        .iter()
        .filter_map(PinRect::from_json)
        .take(8)
        .collect()
}

fn pin_hit(rects: &[PinRect], window_x: f64, window_y: f64, cursor_x: f64, cursor_y: f64) -> bool {
    rects.iter().any(|rect| {
        let left = window_x + rect.x;
        let top = window_y + rect.y;
        cursor_x >= left
            && cursor_x <= left + rect.width
            && cursor_y >= top
            && cursor_y <= top + rect.height
    })
}

static PIN_GEN: AtomicU64 = AtomicU64::new(0);

/// 取消当前轮询（任何关闭/取消钉住/重开都会调用）。旧线程看到代数变化后自行退出。
fn cancel_pin_watch() {
    PIN_GEN.fetch_add(1, Ordering::SeqCst);
}

fn set_payload_pinned(pinned: bool) {
    with_store(|state| {
        if !state.payload.is_object() {
            state.payload = Value::Object(Map::new());
        }
        if let Some(map) = state.payload.as_object_mut() {
            map.insert("pinned".to_string(), Value::Bool(pinned));
        }
    });
}

/// 钉住后立即把窗口设为鼠标穿透，然后每 30ms 看一次光标是否落在按钮上。
/// 在按钮上时暂时恢复交互；离开后再次穿透。窗口销毁/取消钉住会换代退出。
fn start_pin_watch(window: WebviewWindow, rects: Vec<PinRect>) {
    let generation = PIN_GEN.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
    let _ = window.set_ignore_cursor_events(true);
    std::thread::spawn(move || {
        let mut ignoring = true;
        loop {
            if PIN_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            let (Ok(position), Ok(cursor)) = (window.outer_position(), window.cursor_position())
            else {
                break;
            };
            let over = pin_hit(
                &rects,
                f64::from(position.x),
                f64::from(position.y),
                cursor.x,
                cursor.y,
            );
            let next_ignore = !over;
            if next_ignore != ignoring {
                if window.set_ignore_cursor_events(next_ignore).is_err() {
                    break;
                }
                ignoring = next_ignore;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        // 因窗口失效/API 失败退出时恢复可交互；若是被 unpin/close 换代，则交给调用方
        // （避免旧线程把新一轮钉住刚设好的穿透状态覆盖掉）。
        if PIN_GEN.load(Ordering::SeqCst) == generation {
            let _ = window.set_ignore_cursor_events(false);
        }
    });
}

/// 记下位置并安排一次防抖落盘（350ms 内的多次 Moved 合并成一次写文件）。
fn remember_bounds(bounds: SavedBounds) {
    with_store(|state| state.bounds = Some(bounds));
    schedule_bounds_save();
}

fn schedule_bounds_save() {
    SAVE_GEN.fetch_add(1, Ordering::SeqCst);
    if SAVE_SCHEDULED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| loop {
        let start = SAVE_GEN.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(SAVE_DEBOUNCE_MS));
        let bounds = with_store(|state| state.bounds);
        if let Some(bounds) = bounds {
            write_saved_bounds(&bounds);
        }
        if SAVE_GEN.load(Ordering::SeqCst) == start {
            SAVE_SCHEDULED.store(false, Ordering::SeqCst);
            // 清标记和上面的比较之间可能又来了新位置：再抢一次，抢到就继续等下一轮。
            if SAVE_GEN.load(Ordering::SeqCst) == start {
                break;
            }
            if SAVE_SCHEDULED.swap(true, Ordering::SeqCst) {
                break;
            }
        }
    });
}

/// 立即把内存里最近的位置落盘（关闭窗口 / 主窗销毁前调用）。
fn flush_bounds() {
    let bounds = with_store(|state| state.bounds);
    if let Some(bounds) = bounds {
        write_saved_bounds(&bounds);
    }
}

fn capture_bounds_at(window: &WebviewWindow, x: f64, y: f64) -> SavedBounds {
    let scale = valid_scale(window.scale_factor().unwrap_or(1.0));
    let size = window
        .inner_size()
        .ok()
        .filter(|size| size.width > 0 && size.height > 0);
    let (width, height) = match size {
        Some(size) => (size.width as f64 / scale, size.height as f64 / scale),
        None => with_store(|state| state.bounds)
            .map(|bounds| (bounds.width, bounds.height))
            .unwrap_or((WIDGET_WIDTH, WIDGET_HEIGHT)),
    };
    SavedBounds {
        x,
        y,
        width,
        height,
        scale,
    }
}

fn capture_bounds(window: &WebviewWindow) -> Option<SavedBounds> {
    let position = window.outer_position().ok()?;
    Some(capture_bounds_at(
        window,
        position.x as f64,
        position.y as f64,
    ))
}

fn collect_screens(app: &AppHandle) -> Vec<ScreenArea> {
    let primary = app.primary_monitor().ok().flatten();
    let primary_key = primary.as_ref().map(|monitor| {
        let area = monitor.work_area();
        (
            area.position.x,
            area.position.y,
            area.size.width,
            area.size.height,
        )
    });
    let mut screens: Vec<ScreenArea> = Vec::new();
    if let Ok(monitors) = app.available_monitors() {
        for monitor in monitors {
            let area = monitor.work_area();
            let key = (
                area.position.x,
                area.position.y,
                area.size.width,
                area.size.height,
            );
            screens.push(ScreenArea {
                x: area.position.x as f64,
                y: area.position.y as f64,
                width: area.size.width.max(1) as f64,
                height: area.size.height.max(1) as f64,
                scale: valid_scale(monitor.scale_factor()),
                primary: primary_key == Some(key),
            });
        }
    }
    // `primary_monitor()` 偶尔不在 `available_monitors()` 里（热插拔瞬间）：补进去。
    if let Some(primary) = primary.as_ref() {
        let marked = screens.iter().any(|area| area.primary);
        if !marked {
            let area = primary.work_area();
            screens.push(ScreenArea {
                x: area.position.x as f64,
                y: area.position.y as f64,
                width: area.size.width.max(1) as f64,
                height: area.size.height.max(1) as f64,
                scale: valid_scale(primary.scale_factor()),
                primary: true,
            });
        }
    }
    if !screens.is_empty() && !screens.iter().any(|area| area.primary) {
        screens[0].primary = true;
    }
    screens
}

/// 显示器列表拿不到时的保守几何：1280x720 逻辑屏右上角。
fn fallback_rect() -> WidgetRect {
    let area = ScreenArea {
        x: 0.0,
        y: 0.0,
        width: 1280.0,
        height: 720.0,
        scale: 1.0,
        primary: true,
    };
    default_rect(&area)
}

// ===========================================================================
// 推状态 / 事件
// ===========================================================================

fn push_state_to_widget(window: &WebviewWindow, state: &Value) {
    if state.is_null() {
        return;
    }
    let payload = serde_json::to_string(state).unwrap_or_else(|_| "{}".to_string());
    let script = format!(
        "window.__mineradioMusicWidgetPushState && window.__mineradioMusicWidgetPushState({payload});"
    );
    let _ = window.eval(&script);
}

fn enqueue_event(event: Value) {
    with_store(|state| {
        if state.events.len() >= MAX_EVENTS {
            state.events.pop_front();
        }
        state.events.push_back(event);
    });
}

fn announce_closed() {
    with_store(|state| {
        if !state.closed_announced {
            state.closed_announced = true;
            if state.events.len() >= MAX_EVENTS {
                state.events.pop_front();
            }
            state.events.push_back(json!({ "type": "closed" }));
        }
    });
}

/// 只有「当前这一轮窗口」的 Destroyed 才广播 closed：toggle 关窗后马上重开时，
/// 旧窗口的 Destroyed 可能晚于新窗口创建才到达，不能让它触发新一轮的 closed。
fn announce_closed_for(generation: u64) {
    with_store(|state| {
        if state.generation == generation && !state.closed_announced {
            state.closed_announced = true;
            if state.events.len() >= MAX_EVENTS {
                state.events.pop_front();
            }
            state.events.push_back(json!({ "type": "closed" }));
        }
    });
}

fn forbidden() -> Value {
    json!({ "ok": false, "error": "MUSIC_WIDGET_FORBIDDEN" })
}

// ===========================================================================
// 建窗 / 关窗 / 生命周期
// ===========================================================================

fn build_widget_window(app: &AppHandle, generation: u64) -> Result<WebviewWindow, String> {
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "NO_MAIN_WINDOW".to_string())?;
    let main_url = main
        .url()
        .map_err(|error| format!("MAIN_URL_UNAVAILABLE: {error}"))?;

    // 与桌面歌词同源：主窗 origin + 同一路径，不依赖任何外网资源。
    let mut url = main_url.clone();
    url.set_path(&format!("/{MUSIC_WIDGET_PAGE}"));
    url.set_query(None);
    url.set_fragment(None);

    let shim = bridge::shim_for(
        main_url.port().unwrap_or(80),
        &crate::sysinfo::system_release(),
        crate::bridge::session_token(),
    );

    let screens = collect_screens(app);
    let saved = load_saved_bounds();
    let rect = resolve_widget_rect(saved.as_ref(), &screens).unwrap_or_else(fallback_rect);

    let mut builder = WebviewWindowBuilder::new(app, MUSIC_WIDGET_LABEL, WebviewUrl::External(url))
        .title(MUSIC_WIDGET_TITLE)
        // 逻辑尺寸；位置在 build 之后用物理坐标 set_position，避免跨 DPI 屏换算偏差。
        .inner_size(rect.width, rect.height)
        // 对齐 Electron：frame:false / transparent:true / hasShadow:false / resizable:false /
        // focusable:false（只能先 focused(false) 再 set_focusable(false)）/ show:false。
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .closable(true)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .visible(false)
        // 时钟/进度每 250ms 在本地刷新；页面即使被遮挡也保持满速（对齐
        // Electron 的 backgroundThrottling:false）。
        .background_throttling(BackgroundThrottlingPolicy::Disabled)
        // 导航白名单：悬浮窗只能停在本地服务的 music-widget.html。
        .on_navigation(crate::nav_guard::allow_local_page(
            main_url.port().unwrap_or(80),
            "/music-widget.html",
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

    // 页面加载完成后补推一次完整状态并显示（Electron 是 ready-to-show → showInactive）。
    builder = builder.on_page_load(move |window, payload| {
        if matches!(payload.event(), PageLoadEvent::Finished) {
            let state = with_store(|state| state.payload.clone());
            push_state_to_widget(&window, &state);
            let _ = window.show();
        }
    });

    let window = builder
        .build()
        .map_err(|error| format!("MUSIC_WIDGET_WINDOW_FAILED: {error}"))?;

    // 物理坐标定位（右上角默认位或上次记住的位置，已 clamp 到当前工作区）。
    let _ = window.set_position(PhysicalPosition::new(rect.x as i32, rect.y as i32));
    // focusable:false 的等价物：不抢键盘焦点（Electron 的 showInactive 语义）。
    let _ = window.set_focusable(false);

    // 位置记忆：Moved 记内存 + 防抖落盘；CloseRequested 同步落盘；Destroyed 通知主窗。
    let window_for_events = window.clone();
    let event_target = window.clone();
    window_for_events.on_window_event(move |event| match event {
        tauri::WindowEvent::Moved(position) => {
            let bounds = capture_bounds_at(&event_target, position.x as f64, position.y as f64);
            remember_bounds(bounds);
        }
        tauri::WindowEvent::CloseRequested { .. } => {
            if let Some(bounds) = capture_bounds(&event_target) {
                with_store(|state| state.bounds = Some(bounds));
            }
            flush_bounds();
        }
        tauri::WindowEvent::Destroyed => {
            // 只处理当前这一轮；旧窗口迟到的 Destroyed 不能停掉新一轮的钉住轮询。
            let current = with_store(|state| state.generation == generation);
            if current {
                cancel_pin_watch();
                set_payload_pinned(false);
            }
            announce_closed_for(generation);
        }
        _ => {}
    });

    // 透明窗口先 show 不会有白闪；页面 body 初始 opacity:0，收到状态后淡入。
    let _ = window.show();
    println!(
        "[mineradio] music-widget：窗口已创建（x={} y={} w={} h={}）",
        rect.x, rect.y, rect.width, rect.height
    );
    Ok(window)
}

fn close_widget(app: &AppHandle, window: Option<WebviewWindow>) {
    let window = window.or_else(|| app.get_webview_window(MUSIC_WIDGET_LABEL));
    let Some(window) = window else {
        return;
    };
    cancel_pin_watch();
    set_payload_pinned(false);
    let _ = window.set_ignore_cursor_events(false);
    if let Some(bounds) = capture_bounds(&window) {
        with_store(|state| state.bounds = Some(bounds));
    }
    flush_bounds();
    announce_closed();
    if let Err(error) = window.close() {
        println!("[mineradio] music-widget：关闭窗口失败：{error}");
        let _ = window.destroy();
    }
}

/// 主窗销毁时调用（`main.rs` 在主窗的 `on_window_event` 里接 `Destroyed`）：
/// 对齐二改版的 `mainWindow.on('closed', closeMusicWidgetWindow)`，避免主窗关了
/// 悬浮窗还挂着、进程不退出。保存位置后直接关窗（主窗都没了，不用再入队 closed）。
pub fn close_on_main_window_closed(app: &AppHandle) {
    let _guard = toggle_guard();
    let Some(window) = app.get_webview_window(MUSIC_WIDGET_LABEL) else {
        return;
    };
    cancel_pin_watch();
    set_payload_pinned(false);
    let _ = window.set_ignore_cursor_events(false);
    if let Some(bounds) = capture_bounds(&window) {
        with_store(|state| state.bounds = Some(bounds));
    }
    flush_bounds();
    let _ = window.close();
}

fn open_widget(app: &AppHandle, payload: Option<Value>) -> Result<(), String> {
    cancel_pin_watch();
    let generation = with_store(|state| {
        if let Some(patch) = payload.as_ref().filter(|value| value.is_object()) {
            merge_payload(&mut state.payload, patch);
        }
        if !state.payload.is_object() {
            state.payload = Value::Object(Map::new());
        }
        if let Some(map) = state.payload.as_object_mut() {
            map.insert("enabled".to_string(), Value::Bool(true));
            // 每次重新打开都从「未钉住」开始；上一轮的钉住状态不跨开窗保留。
            map.insert("pinned".to_string(), Value::Bool(false));
        }
        // 新一轮开启：上一轮留下的事件（尤其是 closed）全部作废。
        state.events.clear();
        state.closed_announced = false;
        state.generation = state.generation.wrapping_add(1);
        state.generation
    });
    match build_widget_window(app, generation) {
        Ok(_) => Ok(()),
        Err(error) => {
            // 极端竞态（同 label 已存在）：有窗口就算开成功，把状态再推一次。
            if let Some(window) = app.get_webview_window(MUSIC_WIDGET_LABEL) {
                let state = with_store(|state| state.payload.clone());
                push_state_to_widget(&window, &state);
                let _ = window.show();
                Ok(())
            } else {
                Err(error)
            }
        }
    }
}

// ===========================================================================
// #[tauri::command]：主窗 → 悬浮窗
// ===========================================================================

/// 主窗 `toggleMusicWidget(payload)` 的实现体：必须在主线程跑（`WebviewWindowBuilder::build`
/// 会阻塞等待主线程消息泵，在同步命令里直接调会死锁，见 `login_window.rs` 的同款注释）。
fn toggle_music_widget_on_main(app: &AppHandle, payload: Option<Value>) -> Value {
    let _guard = toggle_guard();
    if let Some(existing) = app.get_webview_window(MUSIC_WIDGET_LABEL) {
        close_widget(app, Some(existing));
        return json!({ "ok": true, "enabled": false });
    }
    match open_widget(app, payload) {
        Ok(()) => json!({ "ok": true, "enabled": true }),
        Err(error) => {
            println!("[mineradio] music-widget：创建失败：{error}");
            json!({
                "ok": false,
                "enabled": false,
                "error": "MUSIC_WIDGET_TOGGLE_FAILED",
                "detail": error,
            })
        }
    }
}

/// 主窗 `toggleMusicWidget(payload)`：没有窗口就建并显示，有窗口就关闭（对齐二改版：
/// Electron 的 toggle 是「开/关」，不是「已存在就聚焦」；单实例由同 label 保证）。
///
/// 命令必须是 `async`：同步命令在 Windows 上跑在主线程，建 WebView2 窗口会等主线程消息泵
/// → 永久卡死（所有后续命令一起超时）。这里把建窗/关窗整段派发到主线程，再用 oneshot
/// 把结果接回来（与 `login_window.rs` / `qishui_auth_host.rs` 同一套做法）。
#[tauri::command]
pub async fn toggle_music_widget(
    app: AppHandle,
    window: WebviewWindow,
    payload: Option<Value>,
) -> Value {
    if window.label() != "main" {
        return forbidden();
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app_for_toggle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        let result = toggle_music_widget_on_main(&app_for_toggle, payload);
        let _ = tx.send(result);
    }) {
        return json!({
            "ok": false,
            "enabled": false,
            "error": "MUSIC_WIDGET_TOGGLE_FAILED",
            "detail": format!("MAIN_THREAD_DISPATCH_FAILED: {error}"),
        });
    }
    match rx.await {
        Ok(result) => result,
        Err(_) => json!({
            "ok": false,
            "enabled": false,
            "error": "MUSIC_WIDGET_TOGGLE_FAILED",
            "detail": "MAIN_THREAD_TASK_DROPPED",
        }),
    }
}

/// 主窗 `updateMusicWidget(payload)`：只更新状态并推给已存在的悬浮窗；窗口不存在时
/// 只记状态、绝不自动创建（与 Electron `updateMusicWidgetWindow` 一致）。
#[tauri::command]
pub fn update_music_widget(app: AppHandle, window: WebviewWindow, payload: Option<Value>) -> Value {
    if window.label() != "main" {
        return forbidden();
    }
    let updated = payload.filter(|value| value.is_object());
    let Some(patch) = updated else {
        return json!({ "ok": true });
    };
    let state = with_store(|state| {
        merge_payload(&mut state.payload, &patch);
        state.payload.clone()
    });
    if let Some(widget) = app.get_webview_window(MUSIC_WIDGET_LABEL) {
        push_state_to_widget(&widget, &state);
    }
    json!({ "ok": true })
}

/// 关闭悬浮窗。主窗（toggle 兜底）和悬浮窗（关闭按钮）都能调。
#[tauri::command]
pub fn close_music_widget(app: AppHandle) -> Value {
    let _guard = toggle_guard();
    close_widget(&app, None);
    json!({ "ok": true, "enabled": false })
}

/// 主窗桥的轮询：取走 widget → 主窗 的全部待处理事件并清空队列。
#[tauri::command]
pub fn music_widget_poll_events(window: WebviewWindow) -> Value {
    if window.label() != "main" {
        return forbidden();
    }
    let events: Vec<Value> = with_store(|state| state.events.drain(..).collect());
    json!({ "ok": true, "events": events })
}

// ===========================================================================
// #[tauri::command]：悬浮窗 → 主窗
// ===========================================================================

/// 悬浮窗播放控制：只接受 prev / toggle / next（对齐二改版 IPC 里的白名单）。
#[tauri::command]
pub fn music_widget_control(window: WebviewWindow, action: Option<String>) -> Value {
    if window.label() != MUSIC_WIDGET_LABEL {
        return forbidden();
    }
    let Some(action) = normalize_control_action(action.as_deref()) else {
        return json!({ "ok": false, "error": "MUSIC_WIDGET_INVALID_ACTION" });
    };
    enqueue_event(json!({ "type": "control", "payload": { "action": action } }));
    json!({ "ok": true })
}

/// 悬浮窗进度条 seek：ratio clamp 到 0..1 后入队，由主窗 `commitProgressSeek` 执行。
#[tauri::command]
pub fn music_widget_seek(window: WebviewWindow, ratio: Option<f64>) -> Value {
    if window.label() != MUSIC_WIDGET_LABEL {
        return forbidden();
    }
    let ratio = clamp_seek_ratio(ratio);
    enqueue_event(json!({ "type": "seek", "payload": { "ratio": ratio } }));
    json!({ "ok": true })
}

/// 悬浮窗空白区按住拖动：走 Tauri 的原生 `start_dragging()`（等价
/// `data-tauri-drag-region`，但不用给页面开 `core:window:allow-start-dragging`）。
#[tauri::command]
pub fn music_widget_start_dragging(window: WebviewWindow) -> Value {
    if window.label() != MUSIC_WIDGET_LABEL {
        return forbidden();
    }
    match window.start_dragging() {
        Ok(()) => json!({ "ok": true }),
        Err(error) => json!({
            "ok": false,
            "error": "MUSIC_WIDGET_DRAG_FAILED",
            "detail": error.to_string(),
        }),
    }
}

/// 悬浮窗钉住/取消钉住。`rects` 是页面算好的物理按钮矩形（x/y/w/h，相对窗口）。
/// 钉住后整窗鼠标穿透，Rust 侧轮询光标并只在按钮内临时恢复交互。
#[tauri::command]
pub fn music_widget_set_pinned(
    window: WebviewWindow,
    pinned: Option<bool>,
    rects: Option<Vec<Value>>,
) -> Value {
    if window.label() != MUSIC_WIDGET_LABEL {
        return forbidden();
    }
    let pinned = pinned.unwrap_or(false);
    if !pinned {
        cancel_pin_watch();
        set_payload_pinned(false);
        let _ = window.set_ignore_cursor_events(false);
        return json!({ "ok": true, "pinned": false });
    }
    let rects = parse_pin_rects(rects.as_deref());
    if rects.is_empty() {
        return json!({ "ok": false, "error": "MUSIC_WIDGET_PIN_RECTS_EMPTY" });
    }
    set_payload_pinned(true);
    start_pin_watch(window, rects);
    json!({ "ok": true, "pinned": true })
}

// ===========================================================================
// 单测（纯逻辑）
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: f64, y: f64, width: f64, height: f64, scale: f64, primary: bool) -> ScreenArea {
        ScreenArea {
            x,
            y,
            width,
            height,
            scale,
            primary,
        }
    }

    fn saved(x: f64, y: f64, width: f64, height: f64, scale: f64) -> SavedBounds {
        SavedBounds {
            x,
            y,
            width,
            height,
            scale,
        }
    }

    #[test]
    fn default_rect_matches_fork_on_1080p() {
        let screens = [screen(0.0, 0.0, 1920.0, 1040.0, 1.0, true)];
        let rect = resolve_widget_rect(None, &screens).expect("有屏");
        assert_eq!(rect.width, 340.0);
        assert_eq!(rect.height, 210.0);
        assert_eq!(rect.x, 1556.0);
        assert_eq!(rect.y, 125.0);
    }

    #[test]
    fn default_rect_respects_dpi_scale() {
        // 2560x1440 @ 150%：工作区 DIP = 1706.67 x 960。
        let screens = [screen(0.0, 0.0, 2560.0, 1440.0, 1.5, true)];
        let rect = resolve_widget_rect(None, &screens).expect("有屏");
        assert_eq!(rect.width, 340.0);
        assert_eq!(rect.height, 210.0);
        assert_eq!(rect.x, 2014.0);
        assert_eq!(rect.y, 173.0);
    }

    #[test]
    fn default_rect_prefers_primary_screen_and_uses_its_origin() {
        let screens = [
            screen(-1920.0, 0.0, 1920.0, 1040.0, 1.0, false),
            screen(0.0, 0.0, 1920.0, 1040.0, 1.0, true),
        ];
        let rect = resolve_widget_rect(None, &screens).expect("有屏");
        assert_eq!((rect.x, rect.y), (1556.0, 125.0));
        // 主屏在右侧：原点也要带上。
        let screens = [
            screen(0.0, 0.0, 1920.0, 1040.0, 1.0, false),
            screen(1920.0, 0.0, 1920.0, 1040.0, 1.0, true),
        ];
        let rect = resolve_widget_rect(None, &screens).expect("有屏");
        assert_eq!((rect.x, rect.y), (1920.0 + 1556.0, 125.0));
    }

    #[test]
    fn default_rect_shrinks_on_tiny_work_area() {
        let screens = [screen(0.0, 0.0, 320.0, 180.0, 1.0, true)];
        let rect = resolve_widget_rect(None, &screens).expect("有屏");
        assert_eq!(rect.width, 320.0);
        assert_eq!(rect.height, 180.0);
        assert_eq!((rect.x, rect.y), (0.0, 0.0));
    }

    #[test]
    fn default_rect_handles_negative_origin_screen() {
        // 主屏原点为负（左侧副屏被设成主屏）：默认位置要落在负坐标那块屏上。
        let screens = [screen(-1920.0, -200.0, 1920.0, 1040.0, 1.0, true)];
        let rect = resolve_widget_rect(None, &screens).expect("有屏");
        assert_eq!(rect.x, -1920.0 + 1556.0);
        assert_eq!(rect.y, -200.0 + 125.0);
    }

    #[test]
    fn saved_position_inside_screen_is_kept() {
        let screens = [screen(0.0, 0.0, 1920.0, 1040.0, 1.0, true)];
        let rect = resolve_widget_rect(Some(&saved(210.0, 160.0, 340.0, 210.0, 1.0)), &screens)
            .expect("有屏");
        assert_eq!((rect.x, rect.y), (210.0, 160.0));
        assert_eq!((rect.width, rect.height), (340.0, 210.0));
    }

    #[test]
    fn saved_position_offscreen_is_clamped_into_work_area() {
        let screens = [screen(0.0, 0.0, 1920.0, 1040.0, 1.0, true)];
        let rect = resolve_widget_rect(Some(&saved(5000.0, 4000.0, 340.0, 210.0, 1.0)), &screens)
            .expect("有屏");
        assert_eq!((rect.x, rect.y), (1580.0, 830.0));
        let rect = resolve_widget_rect(Some(&saved(-50.0, -30.0, 340.0, 210.0, 1.0)), &screens)
            .expect("有屏");
        assert_eq!((rect.x, rect.y), (0.0, 0.0));
    }

    #[test]
    fn saved_position_on_secondary_screen_is_kept() {
        let screens = [
            screen(0.0, 0.0, 1920.0, 1040.0, 1.0, true),
            screen(1920.0, 0.0, 1920.0, 1040.0, 1.0, false),
        ];
        let rect = resolve_widget_rect(Some(&saved(2100.0, 100.0, 340.0, 210.0, 1.0)), &screens)
            .expect("有屏");
        assert_eq!((rect.x, rect.y), (2100.0, 100.0));
    }

    #[test]
    fn saved_position_on_left_secondary_with_negative_coords_is_kept() {
        let screens = [
            screen(0.0, 0.0, 1920.0, 1040.0, 1.0, true),
            screen(-1920.0, 0.0, 1920.0, 1040.0, 1.0, false),
        ];
        let rect = resolve_widget_rect(Some(&saved(-1820.0, 50.0, 340.0, 210.0, 1.0)), &screens)
            .expect("有屏");
        assert_eq!((rect.x, rect.y), (-1820.0, 50.0));
    }

    #[test]
    fn saved_position_of_unplugged_secondary_returns_to_primary() {
        let screens = [screen(0.0, 0.0, 1920.0, 1040.0, 1.0, true)];
        let rect = resolve_widget_rect(Some(&saved(2500.0, 100.0, 340.0, 210.0, 1.0)), &screens)
            .expect("有屏");
        // 回主屏并 clamp 到右边缘，y 保留（仍在范围内）。
        assert_eq!((rect.x, rect.y), (1580.0, 100.0));
    }

    #[test]
    fn saved_position_keeps_high_dpi_physical_size() {
        let screens = [
            screen(0.0, 0.0, 1920.0, 1040.0, 1.0, true),
            screen(1920.0, 0.0, 3840.0, 2160.0, 2.0, false),
        ];
        // 副屏 @200%：物理尺寸 680x420，右下角极限 (5080, 1740)。
        let rect = resolve_widget_rect(Some(&saved(2200.0, 200.0, 340.0, 210.0, 2.0)), &screens)
            .expect("有屏");
        assert_eq!((rect.x, rect.y), (2200.0, 200.0));
        assert_eq!((rect.width, rect.height), (340.0, 210.0));
        let rect = resolve_widget_rect(Some(&saved(9000.0, 9000.0, 340.0, 210.0, 2.0)), &screens)
            .expect("有屏");
        assert_eq!((rect.x, rect.y), (5080.0, 1740.0));
    }

    #[test]
    fn saved_position_picks_screen_with_larger_overlap_then_clamps() {
        let screens = [
            screen(0.0, 0.0, 1920.0, 1040.0, 1.0, true),
            screen(1920.0, 0.0, 1920.0, 1040.0, 1.0, false),
        ];
        // x=1850：与主屏重叠 70、与右屏重叠 270 → 选右屏，clamp 到右屏左缘 1920。
        let rect = resolve_widget_rect(Some(&saved(1850.0, 100.0, 340.0, 210.0, 1.0)), &screens)
            .expect("有屏");
        assert_eq!((rect.x, rect.y), (1920.0, 100.0));
    }

    #[test]
    fn saved_oversized_window_shrinks_to_work_area() {
        let screens = [screen(0.0, 0.0, 300.0, 150.0, 1.0, true)];
        let rect =
            resolve_widget_rect(Some(&saved(0.0, 0.0, 340.0, 210.0, 1.0)), &screens).expect("有屏");
        assert_eq!((rect.width, rect.height), (300.0, 150.0));
        assert_eq!((rect.x, rect.y), (0.0, 0.0));
    }

    #[test]
    fn resolve_without_screens_returns_none() {
        assert!(resolve_widget_rect(None, &[]).is_none());
        assert!(resolve_widget_rect(Some(&saved(0.0, 0.0, 340.0, 210.0, 1.0)), &[]).is_none());
    }

    #[test]
    fn saved_bounds_json_roundtrip() {
        let bounds = saved(1556.0, 125.0, 340.0, 210.0, 1.25);
        let parsed = SavedBounds::from_json(&bounds.to_json()).expect("往返可解析");
        assert_eq!(parsed, bounds);
    }

    #[test]
    fn saved_bounds_rejects_garbage() {
        assert!(SavedBounds::from_json(&json!({})).is_none());
        assert!(SavedBounds::from_json(&json!({
            "x": "1", "y": 2, "width": 340, "height": 210, "scale": 1
        }))
        .is_none());
        // 负尺寸 / 零缩放 / 过小尺寸都当没记录处理，走默认位置。
        assert!(SavedBounds::from_json(&json!({
            "x": 0, "y": 0, "width": -340, "height": 210, "scale": 1
        }))
        .is_none());
        assert!(SavedBounds::from_json(&json!({
            "x": 0, "y": 0, "width": 340, "height": 210, "scale": 0
        }))
        .is_none());
        assert!(SavedBounds::from_json(&json!({
            "x": 0, "y": 0, "width": 10, "height": 10, "scale": 1
        }))
        .is_none());
    }

    #[test]
    fn seek_ratio_is_clamped_and_sanitized() {
        assert_eq!(clamp_seek_ratio(Some(0.25)), 0.25);
        assert_eq!(clamp_seek_ratio(Some(2.0)), 1.0);
        assert_eq!(clamp_seek_ratio(Some(-1.0)), 0.0);
        assert_eq!(clamp_seek_ratio(Some(f64::NAN)), 0.0);
        assert_eq!(clamp_seek_ratio(Some(f64::INFINITY)), 0.0);
        assert_eq!(clamp_seek_ratio(None), 0.0);
    }

    #[test]
    fn control_actions_are_whitelisted() {
        assert_eq!(normalize_control_action(Some("prev")), Some("prev"));
        assert_eq!(normalize_control_action(Some("toggle")), Some("toggle"));
        assert_eq!(normalize_control_action(Some("next")), Some("next"));
        assert_eq!(normalize_control_action(Some("close")), None);
        assert_eq!(normalize_control_action(Some("")), None);
        assert_eq!(normalize_control_action(None), None);
    }

    #[test]
    fn merge_payload_is_shallow_spread() {
        let mut state = json!({ "title": "A", "playing": false, "extra": 1 });
        merge_payload(&mut state, &json!({ "playing": true, "lyric": "x" }));
        assert_eq!(
            state,
            json!({ "title": "A", "playing": true, "extra": 1, "lyric": "x" })
        );
        // 非对象 patch 不破坏原值；非对象 state 先变成空对象再合并。
        merge_payload(&mut state, &json!("junk"));
        assert_eq!(state["title"], "A");
        let mut fresh = Value::Null;
        merge_payload(&mut fresh, &json!({ "a": 1 }));
        assert_eq!(fresh, json!({ "a": 1 }));
    }

    #[test]
    fn pin_rects_hit_only_inside_buttons() {
        let rects = parse_pin_rects(Some(&[
            json!({ "x": 284, "y": 12, "w": 26, "h": 26 }),
            json!({ "x": "bad", "y": 0, "w": 10, "h": 10 }),
            json!({ "x": 0, "y": 0, "w": -1, "h": 10 }),
        ]));
        assert_eq!(rects.len(), 1);
        // 窗口在 (900,150)：图钉中心应命中，左侧时钟区不应命中。
        assert!(pin_hit(&rects, 900.0, 150.0, 900.0 + 297.0, 150.0 + 25.0));
        assert!(!pin_hit(&rects, 900.0, 150.0, 900.0 + 120.0, 150.0 + 40.0));
        // 关掉钉住时没有矩形，任何点都不命中。
        assert!(!pin_hit(&[], 900.0, 150.0, 900.0 + 297.0, 150.0 + 25.0));
    }
}
