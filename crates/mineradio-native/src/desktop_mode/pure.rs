//! 纯函数：矩形/坐标缩放/命中/排序/指针路由/锁状态与旧协议的无状态辅助。
//!
//! 不碰 Win32、不持锁；全部可在普通 `cargo test` 里直接断言。

use serde_json::{json, Value};

use super::MAX_ICON_SHIELDS;

// ---------------------------------------------------------------------------
// 矩形与纯逻辑
// ---------------------------------------------------------------------------

/// 屏幕/窗口矩形（物理像素或 DIP，由调用方约定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn contains(&self, px: i32, py: i32) -> bool {
        !self.is_empty() && px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    /// 交集；不相交或本身为空时返回 `None`。
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        if self.is_empty() || other.is_empty() {
            return None;
        }
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            return None;
        }
        Some(Rect::new(left, top, right - left, bottom - top))
    }

    /// 与 Electron 的 `normalizeBounds` 同语义：坐标四舍五入、宽高至少 1。
    pub fn normalize_bounds(x: f64, y: f64, width: f64, height: f64) -> Rect {
        let round = |value: f64| -> i32 {
            if !value.is_finite() {
                0
            } else {
                value.round() as i32
            }
        };
        Rect::new(
            round(x),
            round(y),
            round(width).max(1),
            round(height).max(1),
        )
    }

    /// 从 JS 数值对象取矩形；缺失/非数按 0 处理（与 `Number(x) || 0` 一致，不做 clamp）。
    pub fn from_value(value: Option<&Value>) -> Rect {
        let number = |key: &str| -> f64 {
            value
                .and_then(|object| object.get(key))
                .and_then(Value::as_f64)
                .filter(|number| number.is_finite())
                .unwrap_or(0.0)
        };
        Rect::new(
            number("x") as i32,
            number("y") as i32,
            number("width") as i32,
            number("height") as i32,
        )
    }

    pub fn to_json(&self) -> Value {
        json!({ "x": self.x, "y": self.y, "width": self.width, "height": self.height })
    }
}

/// DIP 矩形 → 物理矩形（向外取整，保证覆盖）。供图标盾形/图标层定位用。
pub fn dip_rect_to_physical(rect: &Rect, dip_bounds: &Rect, physical_bounds: &Rect) -> Rect {
    let scale_x = if dip_bounds.width > 0 {
        physical_bounds.width as f64 / dip_bounds.width as f64
    } else {
        1.0
    };
    let scale_y = if dip_bounds.height > 0 {
        physical_bounds.height as f64 / dip_bounds.height as f64
    } else {
        1.0
    };
    let left = (physical_bounds.x as f64 + (rect.x - dip_bounds.x) as f64 * scale_x).floor();
    let top = (physical_bounds.y as f64 + (rect.y - dip_bounds.y) as f64 * scale_y).floor();
    let right = (physical_bounds.x as f64 + (rect.right() - dip_bounds.x) as f64 * scale_x).ceil();
    let bottom =
        (physical_bounds.y as f64 + (rect.bottom() - dip_bounds.y) as f64 * scale_y).ceil();
    Rect::new(
        left as i32,
        top as i32,
        (right - left) as i32,
        (bottom - top) as i32,
    )
}

/// 物理矩形 → DIP 矩形（向内取整，和 `physicalIconRectsToDisplayDip` 的
/// `rounding:'inward'` 一致：图标揭示区不能盖到邻居）。
pub fn physical_rect_to_dip(rect: &Rect, dip_bounds: &Rect, physical_bounds: &Rect) -> Rect {
    let scale_x = if physical_bounds.width > 0 {
        physical_bounds.width as f64 / dip_bounds.width.max(1) as f64
    } else {
        1.0
    };
    let scale_y = if physical_bounds.height > 0 {
        physical_bounds.height as f64 / dip_bounds.height.max(1) as f64
    } else {
        1.0
    };
    let left = (dip_bounds.x as f64 + (rect.x - physical_bounds.x) as f64 / scale_x).ceil();
    let top = (dip_bounds.y as f64 + (rect.y - physical_bounds.y) as f64 / scale_y).ceil();
    let right = (dip_bounds.x as f64 + (rect.right() - physical_bounds.x) as f64 / scale_x).floor();
    let bottom =
        (dip_bounds.y as f64 + (rect.bottom() - physical_bounds.y) as f64 / scale_y).floor();
    let width = (right - left).max(0.0);
    let height = (bottom - top).max(0.0);
    Rect::new(left as i32, top as i32, width as i32, height as i32)
}

/// 把渲染端上报的图标盾形矩形清洗成可用列表：丢掉非法/空矩形，裁到视口内，最多 64 个。
pub fn sanitize_shields(rects: &[Rect], viewport: &Rect) -> Vec<Rect> {
    let mut shields = Vec::new();
    for rect in rects {
        if rect.is_empty() {
            continue;
        }
        let clipped = if viewport.is_empty() {
            if rect.is_empty() {
                continue;
            }
            *rect
        } else {
            match rect.intersect(viewport) {
                Some(clipped) => clipped,
                None => continue,
            }
        };
        if clipped.is_empty() {
            continue;
        }
        shields.push(clipped);
        if shields.len() >= MAX_ICON_SHIELDS {
            break;
        }
    }
    shields
}

/// 命中测试：从最后画的那个往前找（列表尾 = 最上层），与渲染端「后画的先命中」一致。
pub fn icon_hit_test(icons: &[Rect], x: i32, y: i32) -> Option<usize> {
    icons.iter().rposition(|rect| rect.contains(x, y))
}

/// 图标排序：先按行（y），同一行再按 x。用于稳定地比对/回放图标层布局。
pub fn sort_icons_row_major(icons: &mut [Rect]) {
    icons.sort_by(|left, right| left.y.cmp(&right.y).then(left.x.cmp(&right.x)));
}

/// 指针路由（`updatePointerRoute` 的两个布尔）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PointerRoute {
    pub over_software_ui: bool,
    pub over_desktop_controls: bool,
}

impl PointerRoute {
    pub fn from_value(value: Option<&Value>) -> Self {
        Self {
            over_software_ui: value
                .and_then(|object| object.get("overSoftwareUi"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            over_desktop_controls: value
                .and_then(|object| object.get("overDesktopControls"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "overSoftwareUi": self.over_software_ui,
            "overDesktopControls": self.over_desktop_controls,
        })
    }

    /// Electron `applyInteractivePointerRoute`：
    /// `ignore = softwareInteractionLocked && pointerRoute.overDesktopControls !== true`。
    pub fn ignore_mouse_events(&self, software_locked: bool) -> bool {
        software_locked && !self.over_desktop_controls
    }
}

/// 软件锁 / 图标锁。退出桌面模式或解锁时两者一起放开。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LockState {
    pub software_locked: bool,
    pub icon_locked: bool,
}

impl LockState {
    /// 返回是否发生变化。`None` 表示本次不改该项。
    pub fn update(&mut self, software: Option<bool>, icon: Option<bool>) -> bool {
        let before = *self;
        if let Some(software) = software {
            self.software_locked = software;
        }
        if let Some(icon) = icon {
            self.icon_locked = icon;
        }
        *self != before
    }
}

/// Electron 的 `safeReason`：非 `[a-z0-9_-]` 的连续片段折叠成一个 `-`，再截断 64。
/// 与 `desktop::make_item_lparam` 互逆：低 16 位是 x、高 16 位是 y（各自按 `i16` 符号扩展）。
///
/// 桌面图标坐标是「有符号 16 位打包」的 lParam（见 C# guard 里的
/// `(y << 16) | (x & 0xFFFF)` 与 `unchecked((short)(lParam & 0xFFFF))`），
/// 多显示器负坐标靠这个规则还原。抽出来单测，避免跨进程读位置时符号错一半。
pub fn parse_item_lparam(lparam: isize) -> (i32, i32) {
    let low = (lparam & 0xFFFF) as u16 as i16 as i32;
    let high = ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32;
    (low, high)
}

pub fn sanitize_reason(reason: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for ch in reason.chars() {
        let keep = ch.is_ascii_alphanumeric() || ch == '-' || ch == '_';
        if keep {
            out.push(ch);
            in_run = false;
        } else if !in_run {
            out.push('-');
            in_run = true;
        }
        if out.chars().count() >= 64 {
            break;
        }
    }
    out.chars().take(64).collect()
}

/// 渲染端 `setDesktopControllerZone` 的归一化：`{x,y,width,height}` 里的数按 `Number(x)||0`。
pub fn normalize_controller_zone(zone: Option<&Value>) -> Rect {
    Rect::from_value(zone)
}
