//! P0-2：主窗口遮挡采样。
//!
//! 问题：WebView2 在窗口被别的窗口完全盖住时不会自动降载（实测全遮挡 CPU 仍 ~81%、
//! rAF 仍 60fps）；最小化时 Chromium 会节流 rAF，但 GPU/renderer 仍忙。降载必须靠
//! 显式状态：Rust 后台线程按 1.2s 节拍用 `WindowFromPoint` 在窗口矩形内取 5×5 网格点，
//! 判断每个点命中的窗口是不是「自己 / 桌面壳 / 本应用的 WE 场景窗口」；只有**几乎全遮挡**
//! （有效点 ≥ 9 且可见比例 ≤ 0.20，连续 2 次采样一致）才把 `OCCLUDED` 置 true。
//! 前端通过 `window_get_state.isOccluded` 读到它，复用既有的深睡机制（`08-desktop-render-power.js`
//! 的 `isDeepBackgroundMode` → `render-deep-sleep` → 4×4 画布 + 停渲染循环）。
//!
//! 设计取舍（见《内存与性能优化调研.md》§7.3）：
//! - 部分遮挡（例如别的窗口只盖住 1/3～1/2）**不降载**，保持 60fps（保守，避免误伤可见动画）；
//! - 最小化/隐藏由前端状态（P0-0 的 `isMinimized` / `isVisible` + 1s 轮询）负责，这里遇到
//!   最小化/隐藏直接跳过采样，避免两套状态打架；
//! - 前台快路径：主窗口就是前台窗口（或被前台窗口的根祖先包含）时直接判可见，省掉 25 次采样；
//! - 整桌模式：主窗被 `SetParent` 到 `SHELLDLL_DefView` 并压在图标之下，采样点通常命中
//!   `SysListView32` / `Progman` / `WorkerW` 等桌面壳 → 视为可见（不深睡）；普通窗口盖上来
//!   则命中那个进程的窗口 → 计为遮挡；
//! - WPE 桌面壁纸：场景源窗口是 wallpaper64.exe 的顶层窗（标题 `Mineradio Wallpaper <session>`），
//!   命中它按「本应用可见」处理，不误判成遮挡；合成层/桌面歌词/悬浮窗等自家窗口按同 pid 处理；
//! - 不新增 Tauri 事件通道：采样结果只进 `window_get_state`（多一个 `isOccluded` 字段），
//!   前端靠 P0-0 的 1s 轮询 / `resize|focus|blur` 刷新读到；现有调用方按具名字段读取不受影响。
//!
//! 单测只覆盖纯逻辑（网格、白名单、阈值、去抖状态机）；Win32 采样需要真实桌面环境，靠真机验证。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mineradio_log::Fields;

/// 采样节拍（毫秒）。与前端 1s 状态轮询同量级：遮挡 → 深睡最慢约 2.4s 落定。
const SAMPLE_INTERVAL_MS: u64 = 1200;
/// 启动宽限期：主窗口刚出现时桌面/壳层可能尚未稳定，先不判定遮挡。
const STARTUP_GRACE: Duration = Duration::from_secs(20);
/// 网格边长（N×N 点）。
const GRID: i32 = 5;
/// 有效采样点下限（太少说明窗口太小/在屏幕外，保守按可见处理）。
const MIN_VALID_POINTS: usize = 9;
/// 可见比例阈值：≤ 该值视为「几乎完全遮挡」。0.20 × 25 = 5 个点；部分遮挡（≥ 6 点）不降。
const MAX_OCCLUDED_VISIBLE_RATIO: f64 = 0.20;
/// 连续多少次采样一致才切换状态（防抖）。
const CONFIRM_SAMPLES: u8 = 2;
/// 网格点离窗口边缘的最小/最大内缩（像素）。边缘 24px 内常是窗口阴影/边框或屏幕边缘，不采样。
const MIN_EDGE_INSET: i32 = 8;
const MAX_EDGE_INSET: i32 = 24;

/// 桌面壳/任务栏类名：整桌模式下采样点命中的这些窗口说明桌面（或任务栏）仍可见，按可见处理。
const DESKTOP_SHELL_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "SHELLDLL_DefView",
    "SysListView32",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];

/// 当前是否判定为「几乎完全被遮挡」。
static OCCLUDED: AtomicBool = AtomicBool::new(false);
/// 采样线程只启动一次（测试里可以重复调用 start 不重复起线程）。
static STARTED: AtomicBool = AtomicBool::new(false);

/// 前端 `window_get_state` 读取的遮挡状态。
pub(crate) fn is_occluded() -> bool {
    OCCLUDED.load(Ordering::Relaxed)
}

/// 启动遮挡采样后台线程（由 `main.rs` 的 `setup()` 在窗口就绪后调用一次）。
pub fn start() {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("mineradio-occlusion".to_string())
        .spawn(run_sampler);
}

// ===========================================================================
// 纯逻辑（可单测）
// ===========================================================================

/// 一次采样结果：`valid` 为落在屏幕内/可命中的点数，`visible` 为其中命中自己/桌面壳的点数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GridSample {
    visible: usize,
    valid: usize,
}

impl GridSample {
    fn foreground() -> Self {
        // 前台快路径：主窗口在前台（或被前台窗口包含）时必然可见；不必拿 25 点采样凑比例。
        Self {
            visible: 1,
            valid: 1,
        }
    }

    fn ratio(self) -> f64 {
        if self.valid == 0 {
            0.0
        } else {
            self.visible as f64 / self.valid as f64
        }
    }

    fn is_occluded(self) -> bool {
        self.valid >= MIN_VALID_POINTS && self.ratio() <= MAX_OCCLUDED_VISIBLE_RATIO
    }

    /// 纯逻辑上的「可见」输入；`sample_once` 里按 5×5 逐点产出。
    fn from_points<I>(own_pid: u32, points: I) -> Self
    where
        I: IntoIterator<Item = Option<PointHit>>,
    {
        let mut visible = 0usize;
        let mut valid = 0usize;
        for hit in points {
            let Some(hit) = hit else { continue };
            valid += 1;
            if hit.counts_as_visible(own_pid) {
                visible += 1;
            }
        }
        Self { visible, valid }
    }
}

/// 单个采样点命中的窗口信息。
#[derive(Debug, Clone)]
struct PointHit {
    pid: u32,
    class: String,
    title: String,
}

impl PointHit {
    fn counts_as_visible(&self, own_pid: u32) -> bool {
        self.pid == own_pid
            || is_desktop_shell_class(&self.class)
            || is_scene_window_title(&self.title)
    }
}

/// 窗口矩形内的 5×5 采样点（相对于窗口左上角的偏移）。
fn grid_points(width: i32, height: i32) -> Vec<(i32, i32)> {
    if width < 2 || height < 2 {
        return Vec::new();
    }
    let inset_x = ((width / 10).clamp(MIN_EDGE_INSET, MAX_EDGE_INSET)).min((width - 1) / 2);
    let inset_y = ((height / 10).clamp(MIN_EDGE_INSET, MAX_EDGE_INSET)).min((height - 1) / 2);
    let min_x = inset_x;
    let max_x = width - 1 - inset_x;
    let min_y = inset_y;
    let max_y = height - 1 - inset_y;
    let mut points = Vec::with_capacity((GRID * GRID) as usize);
    for row in 0..GRID {
        let y = min_y + (max_y - min_y) * row / (GRID - 1);
        for col in 0..GRID {
            let x = min_x + (max_x - min_x) * col / (GRID - 1);
            points.push((x, y));
        }
    }
    points
}

fn is_desktop_shell_class(class: &str) -> bool {
    DESKTOP_SHELL_CLASSES
        .iter()
        .any(|item| item.eq_ignore_ascii_case(class))
}

fn is_scene_window_title(title: &str) -> bool {
    super::wpe::is_scene_window_title(title)
}

// ===========================================================================
// Win32 采样
// ===========================================================================

struct Win32Probe;

impl Win32Probe {
    /// 读取主窗口的遮挡采样结果。`None` 表示本轮不参与判定（无主窗/最小化/隐藏/取 rect 失败）。
    fn sample() -> Option<GridSample> {
        use windows::Win32::Foundation::{HWND, POINT, RECT};
        use windows::Win32::System::Threading::GetCurrentProcessId;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetAncestor, GetForegroundWindow, GetWindowRect, IsIconic, IsWindowVisible,
            WindowFromPoint, GA_ROOT,
        };

        let main_raw = super::window::main_hwnd()?;
        let main = HWND(main_raw as *mut core::ffi::c_void);
        unsafe {
            // 最小化/隐藏由前端 `isMinimized` / `isVisible` 负责；这里跳过采样，别让两套状态打架。
            if IsIconic(main).as_bool() || !IsWindowVisible(main).as_bool() {
                return None;
            }
            let foreground = GetForegroundWindow();
            if !foreground.0.is_null() && same_root_window(foreground, main) {
                return Some(GridSample::foreground());
            }
            let mut rect = RECT::default();
            if GetWindowRect(main, &mut rect).is_err() {
                return None;
            }
            let width = rect.right.saturating_sub(rect.left);
            let height = rect.bottom.saturating_sub(rect.top);
            if width <= 0 || height <= 0 {
                return None;
            }
            let own_pid = GetCurrentProcessId();
            let points = grid_points(width, height);
            if points.is_empty() {
                return None;
            }
            let hits = points.into_iter().map(|(dx, dy)| {
                let point = POINT {
                    x: rect.left + dx,
                    y: rect.top + dy,
                };
                let hit = WindowFromPoint(point);
                if hit.0.is_null() {
                    return None;
                }
                // 命中子窗口（WebView2 子窗、桌面图标列表等）时取根祖先的进程/类名；
                // 整桌模式下主窗是 DefView 的子窗，根祖先会落到 Progman/WorkerW。
                let root = {
                    let ancestor = GetAncestor(hit, GA_ROOT);
                    if ancestor.0.is_null() {
                        hit
                    } else {
                        ancestor
                    }
                };
                Some(read_point_hit(root))
            });
            Some(GridSample::from_points(own_pid, hits))
        }
    }
}

unsafe fn same_root_window(
    a: windows::Win32::Foundation::HWND,
    b: windows::Win32::Foundation::HWND,
) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GA_ROOT};
    if a == b {
        return true;
    }
    let root_a = GetAncestor(a, GA_ROOT);
    let root_b = GetAncestor(b, GA_ROOT);
    let root_for = |fallback: windows::Win32::Foundation::HWND,
                    root: windows::Win32::Foundation::HWND| {
        if root.0.is_null() {
            fallback
        } else {
            root
        }
    };
    root_for(a, root_a) == root_for(b, root_b)
}

unsafe fn read_point_hit(hwnd: windows::Win32::Foundation::HWND) -> PointHit {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let class = read_window_class(hwnd);
    let title = read_window_title(hwnd);
    PointHit { pid, class, title }
}

unsafe fn read_window_class(hwnd: windows::Win32::Foundation::HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
    let mut buffer = [0u16; 128];
    let length = GetClassNameW(hwnd, &mut buffer);
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

unsafe fn read_window_title(hwnd: windows::Win32::Foundation::HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let mut buffer = [0u16; 512];
    let length = GetWindowTextW(hwnd, &mut buffer);
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

/// 采样循环：宽限期后每 1.2s 采一次；连续 2 次一致才切换 `OCCLUDED`，变化时记一条日志。
fn run_sampler() {
    let started = Instant::now();
    let mut candidate = false;
    let mut streak: u8 = 0;
    loop {
        std::thread::sleep(Duration::from_millis(SAMPLE_INTERVAL_MS));
        if started.elapsed() < STARTUP_GRACE {
            continue;
        }
        let Some(sample) = Win32Probe::sample() else {
            candidate = false;
            streak = 0;
            continue;
        };
        let now_occluded = sample.is_occluded();
        if now_occluded == candidate {
            streak = streak.saturating_add(1);
        } else {
            candidate = now_occluded;
            streak = 1;
        }
        if streak < CONFIRM_SAMPLES {
            continue;
        }
        let previous = OCCLUDED.swap(now_occluded, Ordering::Relaxed);
        if previous != now_occluded {
            crate::log_app(
                "occlusion",
                Fields::new()
                    .bool("occluded", now_occluded)
                    .num("visible", sample.visible as i64)
                    .num("valid", sample.valid as i64),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(pid: u32, class: &str, title: &str) -> Option<PointHit> {
        Some(PointHit {
            pid,
            class: class.to_string(),
            title: title.to_string(),
        })
    }

    #[test]
    fn grid_points_are_inset_and_complete() {
        let points = grid_points(1280, 800);
        assert_eq!(points.len(), 25);
        let (first_x, first_y) = points[0];
        let (last_x, last_y) = points[24];
        assert_eq!((first_x, first_y), (24, 24));
        assert_eq!((last_x, last_y), (1280 - 25, 800 - 25));
        assert!(points
            .iter()
            .all(|(x, y)| *x >= 24 && *x <= 1255 && *y >= 24 && *y <= 775));
        // 4 个角点 + 中心点（1280-49=1231、800-49=751 各四等分取整；中心是 639,399）
        assert!(points.contains(&(24, 24)));
        assert!(points.contains(&(639, 399)));
        assert!(points.contains(&(1255, 775)));
    }

    #[test]
    fn grid_points_handle_small_and_degenerate_rects() {
        assert!(grid_points(1, 1).is_empty());
        assert!(grid_points(0, 800).is_empty());
        let small = grid_points(40, 30);
        assert_eq!(small.len(), 25);
        assert!(small
            .iter()
            .all(|(x, y)| *x >= 8 && *x <= 31 && *y >= 8 && *y <= 21));
    }

    #[test]
    fn decision_requires_enough_points_and_low_ratio() {
        // 25 点：5 点可见（20%）→ 遮挡；6 点可见（24%）→ 不遮挡。
        assert!(GridSample {
            visible: 5,
            valid: 25
        }
        .is_occluded());
        assert!(!GridSample {
            visible: 6,
            valid: 25
        }
        .is_occluded());
        // 全遮挡
        assert!(GridSample {
            visible: 0,
            valid: 25
        }
        .is_occluded());
        // 有效点不足：保守按可见处理
        assert!(!GridSample {
            visible: 0,
            valid: 8
        }
        .is_occluded());
        // 前台快路径：1/1 → 不遮挡
        assert!(!GridSample::foreground().is_occluded());
    }

    #[test]
    fn desktop_shell_and_scene_windows_count_as_visible() {
        assert!(is_desktop_shell_class("Progman"));
        assert!(is_desktop_shell_class("WorkerW"));
        assert!(is_desktop_shell_class("SHELLDLL_DefView"));
        assert!(is_desktop_shell_class("SysListView32"));
        assert!(is_desktop_shell_class("Shell_TrayWnd"));
        assert!(!is_desktop_shell_class("Chrome_WidgetWin_1"));
        assert!(!is_desktop_shell_class("Tauri Window"));

        let own = 100u32;
        assert!(hit(100, "Tauri Window", "Mineradio")
            .unwrap()
            .counts_as_visible(own));
        assert!(hit(200, "Progman", "").unwrap().counts_as_visible(own));
        assert!(!hit(300, "Chrome_WidgetWin_1", "DeepSeek Harness")
            .unwrap()
            .counts_as_visible(own));
        // WPE 场景源窗口是 wallpaper64.exe 的进程，但标题是 `Mineradio Wallpaper <session>` → 视为可见。
        assert!(hit(400, "Chrome_WidgetWin_1", "Mineradio Wallpaper abc123")
            .unwrap()
            .counts_as_visible(own));
        assert!(!hit(400, "Chrome_WidgetWin_1", "Mineradio Wallpaper ")
            .unwrap()
            .counts_as_visible(own));
    }

    #[test]
    fn point_mix_partial_occlusion_stays_awake_and_full_cover_sleeps() {
        let own = 100u32;
        // 9/25 可见（36%）→ 部分遮挡，不深睡。
        let mut points: Vec<Option<PointHit>> = Vec::new();
        for index in 0..25 {
            if index < 9 {
                points.push(hit(own, "Tauri Window", "Mineradio"));
            } else {
                points.push(hit(200, "Chrome_WidgetWin_1", "DeepSeek Harness"));
            }
        }
        let partial = GridSample::from_points(own, points);
        assert_eq!((partial.visible, partial.valid), (9, 25));
        assert!(!partial.is_occluded());

        // 全部被别的窗口盖住 → 深睡。
        let covered = GridSample::from_points(
            own,
            (0..25).map(|_| hit(200, "Chrome_WidgetWin_1", "DeepSeek Harness")),
        );
        assert_eq!((covered.visible, covered.valid), (0, 25));
        assert!(covered.is_occluded());

        // 屏幕外/不可命中的点不计入 valid；若只剩 8 个有效点，即使全遮挡也保守不深睡。
        let mostly_offscreen = GridSample::from_points(
            own,
            (0..8)
                .map(|_| hit(200, "Chrome_WidgetWin_1", "DeepSeek Harness"))
                .chain((0..17).map(|_| None)),
        );
        assert_eq!((mostly_offscreen.visible, mostly_offscreen.valid), (0, 8));
        assert!(!mostly_offscreen.is_occluded());
    }
}
