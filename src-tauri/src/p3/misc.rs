//! P3 杂项桥项：托盘图标/菜单、单实例锁、全局热键、苹果音乐探测、桌面模式降级。
//!
//! 对照 Electron（`desktop/preload.js` + `desktop/main.js`）：
//!
//! | Electron 通道 / 行为 | 本模块命令 | 备注 |
//! | --- | --- | --- |
//! | `mineradio-hotkeys-configure-global` | `p3_misc_configure_global_hotkeys` | Win32 `RegisterHotKey` |
//! | `mineradio-global-hotkey`（事件） | 宿主窗口 `WM_HOTKEY` → emit | 载荷 `{ action }` |
//! | `apple-music-request` | `p3_misc_apple_music_request` | C# companion 保留外部进程，见下 |
//! | `mineradio-full-desktop-set-icons-visible` | `p3_misc_set_desktop_icons_visible` | 桌面模式归 P3-7 |
//! | `mineradio-full-desktop-icon-shields` | `p3_misc_update_icon_shields` | 同上 |
//! | `desktop-window-set-close-behavior` | 复用 `set_close_behavior` + `p3_misc_tray_sync` | 托盘与关闭行为联动 |
//! | `requestSingleInstanceLock` / `second-instance` | `acquire_single_instance` + `init` | named mutex + named event |
//! | 托盘（`desktop/tray.js`） | `p3_misc_tray_sync` / `p3_misc_tray_destroy` | Win32 `Shell_NotifyIconW` |
//!
//! 为什么不用 Tauri 自带的托盘 / 热键 / 单实例：
//! - `Cargo.toml` 的 `tauri = { version = "2", features = [] }` 没有 `tray-icon` feature，
//!   也没有 `tauri-plugin-global-shortcut` / `tauri-plugin-single-instance` 依赖，本批次
//!   不许改 `Cargo.toml`，所以三者都用 Win32 原生 API 实现（`docs/REMAINING-PLAN.md:281-283`
//!   建议的官方插件方案在此记作偏差）。
//! - 全局热键的 `RegisterHotKey` 位于 `Win32_UI_Input_KeyboardAndMouse`，本 crate 的
//!   `windows` features 里没有它；这里用 `GetProcAddress` 动态解析（`p3/system.rs` 的
//!   `NtSetSystemInformation` 同一套写法），不依赖依赖树里别家 crate 的 feature 统一。
//!   托盘/消息循环只用到 `Win32_UI_WindowsAndMessaging`、`Win32_UI_Shell`、
//!   `Win32_System_Threading`、`Win32_Foundation`，都在 `Cargo.toml` 里显式开启。
//!
//! 苹果音乐：`desktop/main.js:244-272` 走 C# companion 外部进程（parent-owned 私有通道），
//! `docs/REMAINING-PLAN.md:177` 明确 companion「保留外部进程，不在 P4 重写」。本模块只做
//! 宿主探测（`nativePaths.cjs` 的候选路径），请求一律返回 Electron 同形的
//! `{ ok: false, error: 'runtime-unavailable' }` 降级值，原因见 `APPLE_MUSIC_UNAVAILABLE_REASON`。
//!
//! 真实系统调用只发生在 `native` 子模块的薄壳里；上面所有纯逻辑函数都有单测，
//! 测试不依赖桌面会话，也不创建任何窗口/热键。

#![allow(dead_code)]

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

// Windows 修饰键位（与 Win32 `MOD_*` 同值；纯逻辑里不引 windows crate，便于跨平台单测）。
const MOD_ALT_BIT: u32 = 0x0001;
const MOD_CONTROL_BIT: u32 = 0x0002;
const MOD_SHIFT_BIT: u32 = 0x0004;
const MOD_WIN_BIT: u32 = 0x0008;
/// `MOD_NOREPEAT`：按住不放时不重复触发。Electron `globalShortcut` 没有这个抑制，
/// 这里加上是为了避免一次长按刷出一串播放/暂停；记作与 Electron 的有意偏差。
const MOD_NOREPEAT_BIT: u32 = 0x4000;

/// 苹果音乐 companion 不可用时的固定原因字符串（与 Electron `main.js:271` 一致）。
pub const APPLE_MUSIC_UNAVAILABLE_REASON: &str = "runtime-unavailable";
/// 单实例 mutex 名：`Local\` 作用域 = 当前登录会话，语义与 Electron 的单实例锁一致。
const SINGLE_INSTANCE_MUTEX: &str = "Local\\Mineradio.SingleInstance";
/// 第二个实例通知第一个实例“聚焦主窗口”的 named event。
const SINGLE_INSTANCE_ACTIVATE_EVENT: &str = "Local\\Mineradio.SingleInstance.Activate";

// ===================================================================================
// A. 纯逻辑：全局热键
// ===================================================================================

/// 解析后的 accelerator（Win32 形态）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accelerator {
    pub modifiers: u32,
    pub vk: u32,
}

/// 把 Electron accelerator 字符串（`public/js/modules/07-fx/06-hotkeys.js` 的
/// `hotkeyToAccelerator` 产物）解析成 Win32 的修饰键 + 虚拟键。
///
/// 渲染层产出的形态：`Control+Alt+Space`、`Control+Shift+M`、`Super+F1`、`Control+Alt+Left`、
/// `Alt+Digit0` 等。大小写不敏感；未知键返回 `None`（调用方按 Electron
/// `globalShortcut.register` 失败处理 —— 结果里给 `ok:false` + conflict）。
pub fn parse_accelerator(text: &str) -> Option<Accelerator> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut modifiers = 0u32;
    let mut vk: Option<u32> = None;
    for raw in trimmed.split('+') {
        let token = raw.trim();
        if token.is_empty() {
            return None;
        }
        match token.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL_BIT,
            "alt" => modifiers |= MOD_ALT_BIT,
            "shift" => modifiers |= MOD_SHIFT_BIT,
            "super" | "meta" | "win" | "windows" | "cmd" | "command" => modifiers |= MOD_WIN_BIT,
            _ => {
                if vk.is_some() {
                    // 一个 accelerator 里不允许出现两个主键。
                    return None;
                }
                vk = Some(named_key_vk(token)?);
            }
        }
    }
    Some(Accelerator { modifiers, vk: vk? })
}

fn named_key_vk(token: &str) -> Option<u32> {
    let lower = token.to_ascii_lowercase();
    if lower.len() == 1 {
        let ch = lower.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some((ch.to_ascii_uppercase() as u32) & 0xFF);
        }
        if ch.is_ascii_digit() {
            return Some(ch as u32);
        }
        return None;
    }
    if let Some(number) = lower.strip_prefix('f') {
        if let Ok(index) = number.parse::<u32>() {
            if (1..=24).contains(&index) {
                return Some(0x6F + index); // VK_F1 = 0x70
            }
        }
    }
    // Electron 的 "Digit0".."Digit9"（主键盘数字键）。
    if let Some(digit) = lower.strip_prefix("digit") {
        if digit.len() == 1 {
            if let Some(ch) = digit.chars().next() {
                if ch.is_ascii_digit() {
                    return Some(0x30 + ch as u32 - '0' as u32);
                }
            }
        }
    }
    // Electron 的 "num0".."num9" / "numdec" / "numadd" / "numsub" / "nummult" / "numdiv"。
    if let Some(digit) = lower.strip_prefix("num") {
        if digit.len() == 1 {
            if let Some(ch) = digit.chars().next() {
                if ch.is_ascii_digit() {
                    return Some(0x60 + ch as u32 - '0' as u32);
                }
            }
        }
    }
    match lower.as_str() {
        "numdec" => return Some(0x6E),
        "numadd" => return Some(0x6B),
        "numsub" => return Some(0x6D),
        "nummult" => return Some(0x6A),
        "numdiv" => return Some(0x6F),
        _ => {}
    }
    let vk = match lower.as_str() {
        "space" => 0x20,
        "tab" => 0x09,
        "enter" | "return" => 0x0D,
        "escape" | "esc" => 0x1B,
        "backspace" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" | "ins" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "printscreen" => 0x2C,
        "equal" | "plus" => 0xBB,
        "minus" => 0xBD,
        "comma" => 0xBC,
        "period" => 0xBE,
        "slash" => 0xBF,
        "semicolon" => 0xBA,
        "quote" => 0xDE,
        "backquote" | "grave" => 0xC0,
        "backslash" => 0xDC,
        "bracketleft" => 0xDB,
        "bracketright" => 0xDD,
        "volumeup" => 0xAF,
        "volumedown" => 0xAE,
        "volumemute" => 0xAD,
        "medianexttrack" => 0xB0,
        "mediaprevioustrack" => 0xB1,
        "mediastop" => 0xB2,
        "mediaplaypause" => 0xB3,
        _ => return None,
    };
    Some(vk)
}

/// 一条待注册的全局热键。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeySpec {
    pub action: String,
    pub accelerator: String,
}

/// 复刻 Electron `configureMineradioGlobalHotkeys`（`desktop/main.js:2239-2266`）的入参清洗：
/// `String(...).trim()`、空 action/accelerator 跳过、按 accelerator 原串去重（保序）。
pub fn hotkey_plan(bindings: &Value) -> Vec<HotkeySpec> {
    let mut plan: Vec<HotkeySpec> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let Some(items) = bindings.as_array() else {
        return plan;
    };
    for item in items {
        let action = item
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let accelerator = item
            .get("accelerator")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if action.is_empty() || accelerator.is_empty() || seen.contains(&accelerator) {
            continue;
        }
        seen.push(accelerator.clone());
        plan.push(HotkeySpec {
            action,
            accelerator,
        });
    }
    plan
}

/// 结果项的冲突占位，字符串与 `desktop/main.js:2257-2261` 完全一致。
fn hotkey_conflict_payload() -> Value {
    json!({
        "sourceName": "系统 / 其他软件",
        "sourceIcon": "warning",
        "reason": "该组合键已被占用或被系统保留",
    })
}

/// 用「每条热键是否注册成功」的标志拼出 Electron 同形的返回值。
/// `register` 只接收 accelerator 字符串（保持结果里的原串，与 Electron 一致）。
pub fn build_results<F: FnMut(&str) -> bool>(bindings: &Value, mut register: F) -> Value {
    let plan = hotkey_plan(bindings);
    let mut results: Vec<Value> = Vec::with_capacity(plan.len());
    for spec in plan {
        if register(&spec.accelerator) {
            results.push(json!({
                "action": spec.action,
                "accelerator": spec.accelerator,
                "ok": true,
            }));
        } else {
            results.push(json!({
                "action": spec.action,
                "accelerator": spec.accelerator,
                "ok": false,
                "conflict": hotkey_conflict_payload(),
            }));
        }
    }
    json!({ "ok": true, "results": results })
}

// ===================================================================================
// B. 纯逻辑：托盘状态 / 菜单
// ===================================================================================

/// 托盘是否存在只取决于这两项（`desktop/main.js:2549-2558`）：
/// 完整桌面模式需要托盘作为恢复入口；否则只有关闭行为是 `tray` 时才常驻。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayState {
    pub close_behavior: String,
    pub desktop_mode_enabled: bool,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            close_behavior: "exit".to_string(),
            desktop_mode_enabled: false,
        }
    }
}

/// `desktop/window-behavior.js:5` `normalizeCloseBehavior`：除 `"tray"` 外一律 `"exit"`。
pub fn normalize_close_behavior(value: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("tray") => "tray",
        _ => "exit",
    }
}

pub fn tray_state_from(
    close_behavior: Option<&Value>,
    desktop_mode_enabled: Option<&Value>,
) -> TrayState {
    TrayState {
        close_behavior: normalize_close_behavior(close_behavior).to_string(),
        desktop_mode_enabled: desktop_mode_enabled
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

pub fn should_tray_exist(state: &TrayState) -> bool {
    state.desktop_mode_enabled || state.close_behavior == "tray"
}

/// 托盘右键菜单项。`id` 是 Win32 菜单命令号（0 = 不可选的分隔符）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenuItem {
    pub id: u32,
    pub label: String,
    pub separator: bool,
}

pub const TRAY_MENU_SHOW: u32 = 1;
pub const TRAY_MENU_EXIT_DESKTOP: u32 = 2;
pub const TRAY_MENU_QUIT: u32 = 3;

/// 复刻 `desktop/window-behavior.js:8-26` `buildTrayMenuTemplate`：
/// 「显示 Mineradio」→（桌面模式时）「退出完整桌面模式」→ 分隔线 →「退出」。
/// Electron 里 `appName` 为 `Mineradio`（`package.json` 的 productName）。
pub fn tray_menu_items(state: &TrayState) -> Vec<TrayMenuItem> {
    let mut items = vec![TrayMenuItem {
        id: TRAY_MENU_SHOW,
        label: "显示 Mineradio".to_string(),
        separator: false,
    }];
    if state.desktop_mode_enabled {
        items.push(TrayMenuItem {
            id: TRAY_MENU_EXIT_DESKTOP,
            label: "退出完整桌面模式".to_string(),
            separator: false,
        });
    }
    items.push(TrayMenuItem {
        id: 0,
        label: String::new(),
        separator: true,
    });
    items.push(TrayMenuItem {
        id: TRAY_MENU_QUIT,
        label: "退出".to_string(),
        separator: false,
    });
    items
}

// ===================================================================================
// C. 纯逻辑：苹果音乐 companion 探测
// ===================================================================================

/// companion 探测结果（诊断用；请求本身仍走降级值）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompanionDetection {
    pub available: bool,
    pub executable: String,
    pub candidates: Vec<String>,
}

/// 精确复刻 `desktop/apple-music/nativePaths.cjs`：
/// - 非 `win32` → 空候选；
/// - 开发态且有 `override` → 只认绝对路径（相对路径被 Electron 直接丢弃）；
/// - 打包态 → `<resources>/apple-music/windows`；开发态 → `<projectRoot>/build/apple-music-native/windows`；
/// - 候选顺序：`MineradioAppleMusicCompanion.exe` 优先，其次 `bin/Release/net48/...`。
pub fn companion_candidates(
    platform: &str,
    is_packaged: bool,
    resources_path: &Path,
    project_root: &Path,
    override_path: &str,
) -> Vec<PathBuf> {
    if platform != "win32" {
        return Vec::new();
    }
    if !is_packaged && !override_path.trim().is_empty() {
        let candidate = Path::new(override_path);
        return if candidate.is_absolute() {
            vec![candidate.to_path_buf()]
        } else {
            Vec::new()
        };
    }
    let windows = if is_packaged {
        resources_path.join("apple-music").join("windows")
    } else {
        project_root
            .join("build")
            .join("apple-music-native")
            .join("windows")
    };
    vec![
        windows.join("MineradioAppleMusicCompanion.exe"),
        windows
            .join("bin")
            .join("Release")
            .join("net48")
            .join("MineradioAppleMusicCompanion.exe"),
    ]
}

pub fn detect_companion(
    platform: &str,
    is_packaged: bool,
    resources_path: &Path,
    project_root: &Path,
    override_path: &str,
) -> CompanionDetection {
    let candidates = companion_candidates(
        platform,
        is_packaged,
        resources_path,
        project_root,
        override_path,
    );
    let executable = candidates
        .iter()
        .find(|candidate| candidate.is_file())
        .or_else(|| candidates.first())
        .map(|candidate| candidate.display().to_string())
        .unwrap_or_default();
    CompanionDetection {
        available: candidates.iter().any(|candidate| candidate.is_file()),
        executable,
        candidates: candidates
            .iter()
            .map(|candidate| candidate.display().to_string())
            .collect(),
    }
}

/// Electron 在 companion 拉起失败 / 未安装时的返回值（`desktop/main.js:271`）。
pub fn apple_music_result() -> Value {
    json!({ "ok": false, "error": APPLE_MUSIC_UNAVAILABLE_REASON })
}

// ===================================================================================
// D. 纯逻辑：完整桌面模式降级形状
// ===================================================================================
//
// 完整桌面模式 / 图标层归 P3-7（`src-tauri/src/p3/wpe.rs` 之外的尺寸），本批次只保证 IPC
// 通道存在且返回与 `desktop/full-desktop-mode-runtime.js:598-647` 同形的 JSON，
// 这样渲染层不会因为 `setDesktopIconsVisible` 缺失而把「桌面图标」按钮藏掉。

fn desktop_mode_status(reason: &str) -> Value {
    json!({
        "ok": true,
        "supported": false,
        "enabled": false,
        "active": false,
        "embedded": false,
        "coexisting": false,
        "interactive": false,
        "nativeStateKnown": true,
        "busy": false,
        "attaching": false,
        "phase": "disabled",
        "generation": 0,
        "windowId": null,
        "nativeWindowId": "",
        "parentWindowId": "",
        "parentClassName": "",
        "displayId": "",
        "bounds": null,
        "physicalBounds": null,
        "workArea": null,
        "safeInsets": null,
        "desktopViewWindowId": "",
        "desktopListWindowId": "",
        "iconLayerMode": "",
        "overlayMode": false,
        "iconShieldWindowId": "0",
        "iconShapeActive": false,
        "iconCount": 0,
        "iconShapeRectCount": 0,
        "iconShapeError": "",
        "iconLayerRestoreUnconfirmed": false,
        "softwareInteractionLocked": false,
        "iconInteractionLocked": false,
        "iconInteractionLockError": "",
        "softwareInteractionLockError": "",
        "desktopIconsVisible": true,
        "ignoreMouseEvents": false,
        "pointerRoute": {
            "overSoftwareUi": false,
            "overDesktopControls": false,
        },
        "iconRevealRects": [],
        "lastError": "",
        "reason": reason,
    })
}

/// `ipcMain.handle('mineradio-full-desktop-set-icons-visible')` 的降级返回：
/// 桌面模式未启用分支（`desktop/full-desktop-mode-runtime.js` 的 `DESKTOP_ICON_VISIBILITY_INACTIVE`）。
pub fn set_desktop_icons_visible_result(reason: &str) -> Value {
    json!({
        "ok": false,
        "enabled": false,
        "interactive": false,
        "desktopIconsVisible": true,
        "error": "DESKTOP_ICON_VISIBILITY_INACTIVE",
        "status": desktop_mode_status(reason),
    })
}

/// `ipcMain.on('mineradio-full-desktop-icon-shields')` 的降级返回：
/// 图标盾层未生效但通道成功（`{ ok: true, applied: false, status }`）。
pub fn update_icon_shields_result(reason: &str) -> Value {
    json!({
        "ok": true,
        "applied": false,
        "status": desktop_mode_status(reason),
    })
}

// ===================================================================================
// E. 原生薄壳：宿主窗口 / 托盘 / 热键 / 单实例
// ===================================================================================

#[cfg(windows)]
mod native {
    use super::*;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::Mutex;
    use std::time::Duration;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::{
        GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM,
    };
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, SetEvent, WaitForSingleObject,
    };
    use windows::Win32::UI::Shell::{
        ExtractIconExW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
        NIM_MODIFY, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
        DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW, LoadImageW, PostMessageW,
        SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu, TranslateMessage, GWLP_WNDPROC,
        IDI_APPLICATION, IMAGE_ICON, LR_LOADFROMFILE, MF_SEPARATOR, MF_STRING, MSG, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, WM_APP, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
        WS_EX_TOOLWINDOW, WS_POPUP,
    };

    /// 宿主线程唤醒消息（`PostMessage` 后线程去收命令队列）。
    const WAKE_MESSAGE: u32 = WM_APP + 1;
    /// 托盘回调消息（`NOTIFYICONDATAW::uCallbackMessage`）。
    const TRAY_MESSAGE: u32 = WM_APP + 2;

    /// 宿主窗口命令：热键同步 / 托盘同步 / 托盘销毁。
    enum HostCommand {
        SyncHotkeys {
            specs: Vec<HotkeySpec>,
            resp: Sender<Vec<bool>>,
        },
        SyncTray {
            state: TrayState,
            resp: Sender<bool>,
        },
        DestroyTray {
            resp: Sender<bool>,
        },
    }

    struct Host {
        hwnd: isize,
        tx: Sender<HostCommand>,
    }

    static APP: Mutex<Option<tauri::AppHandle>> = Mutex::new(None);
    static HOST: Mutex<Option<Host>> = Mutex::new(None);
    static HOST_LOCK: Mutex<()> = Mutex::new(());
    static TRAY_STATE: Mutex<Option<TrayState>> = Mutex::new(None);
    static TRAY_ICON: Mutex<Option<isize>> = Mutex::new(None);
    static HOTKEYS: Mutex<Vec<(i32, String)>> = Mutex::new(Vec::new());
    static CLOSE_BEHAVIOR: Mutex<&'static str> = Mutex::new("exit");
    static TRAY_VISIBLE: AtomicBool = AtomicBool::new(false);
    static APP_QUITTING: AtomicBool = AtomicBool::new(false);
    static ACTIVATION_EVENT: AtomicIsize = AtomicIsize::new(0);
    static INSTANCE_MUTEX: AtomicIsize = AtomicIsize::new(0);
    static INSTANCE_ATTEMPT: Mutex<Option<bool>> = Mutex::new(None);
    static INIT_DONE: AtomicBool = AtomicBool::new(false);
    static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

    // -------------------------------------------------------------------------
    // 单实例
    // -------------------------------------------------------------------------

    /// 拿单实例锁：
    /// - 首个实例：创建 mutex（一直持有到进程退出）并创建一个 named event 等待二次启动通知；
    /// - 第二个实例：打开同名 event 并 `SetEvent`，让首个实例聚焦主窗口，自己返回 `false`。
    pub fn acquire_single_instance() -> bool {
        if let Some(owned) = *INSTANCE_ATTEMPT.lock().unwrap() {
            return owned;
        }
        let mutex_name = wide(SINGLE_INSTANCE_MUTEX);
        let mutex = unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) };
        let owned = match mutex {
            Ok(handle) => {
                let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
                if already_exists {
                    false
                } else {
                    INSTANCE_MUTEX.store(handle.0 as isize, Ordering::SeqCst);
                    true
                }
            }
            Err(_) => false,
        };
        let event_name = wide(SINGLE_INSTANCE_ACTIVATE_EVENT);
        if owned {
            if let Ok(event) =
                unsafe { CreateEventW(None, false, false, PCWSTR(event_name.as_ptr())) }
            {
                ACTIVATION_EVENT.store(event.0 as isize, Ordering::SeqCst);
            }
        } else if let Ok(event) =
            unsafe { CreateEventW(None, false, false, PCWSTR(event_name.as_ptr())) }
        {
            // 通知首个实例聚焦，然后关掉自己这份句柄。
            let _ = unsafe { SetEvent(event) };
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(event) };
        }
        *INSTANCE_ATTEMPT.lock().unwrap() = Some(owned);
        owned
    }

    /// 首个实例的等待线程：第二个实例 SetEvent 后聚焦主窗口。
    pub fn spawn_activation_watcher(app: &tauri::AppHandle) {
        if WATCHER_STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        let app = app.clone();
        std::thread::Builder::new()
            .name("mineradio-p3-misc-single-instance".to_string())
            .spawn(move || loop {
                let address = ACTIVATION_EVENT.load(Ordering::SeqCst);
                if address == 0 {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                let event = HANDLE(address as *mut c_void);
                if unsafe { WaitForSingleObject(event, 1000) }
                    == windows::Win32::Foundation::WAIT_OBJECT_0
                {
                    focus_main_window(&app);
                }
            })
            .ok();
    }

    // -------------------------------------------------------------------------
    // 宿主窗口 / 消息循环
    // -------------------------------------------------------------------------

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn raw_hwnd(hwnd: isize) -> HWND {
        HWND(hwnd as *mut c_void)
    }

    fn app_handle() -> Option<tauri::AppHandle> {
        APP.lock().unwrap().clone()
    }

    pub fn focus_main_window(app: &tauri::AppHandle) {
        focus_app(app);
    }

    fn focus_app(app: &tauri::AppHandle) {
        use tauri::Manager;
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.show();
            if window.is_minimized().unwrap_or(false) {
                let _ = window.unminimize();
            }
            let _ = window.set_focus();
        }
    }

    fn quit_app(app: &tauri::AppHandle) {
        APP_QUITTING.store(true, Ordering::SeqCst);
        app.exit(0);
    }

    pub fn is_quitting() -> bool {
        APP_QUITTING.load(Ordering::SeqCst)
    }

    pub fn current_close_behavior() -> &'static str {
        *CLOSE_BEHAVIOR.lock().unwrap()
    }

    pub fn set_close_behavior(behavior: &'static str) {
        *CLOSE_BEHAVIOR.lock().unwrap() = behavior;
    }

    pub fn tray_registered() -> bool {
        TRAY_VISIBLE.load(Ordering::SeqCst)
    }

    fn ensure_host(app: &tauri::AppHandle) -> Option<(isize, Sender<HostCommand>)> {
        if let Some(host) = HOST.lock().unwrap().as_ref() {
            return Some((host.hwnd, host.tx.clone()));
        }
        let _init = HOST_LOCK.lock().unwrap();
        if let Some(host) = HOST.lock().unwrap().as_ref() {
            return Some((host.hwnd, host.tx.clone()));
        }
        *APP.lock().unwrap() = Some(app.clone());
        let (cmd_tx, cmd_rx) = mpsc::channel::<HostCommand>();
        let (ready_tx, ready_rx) = mpsc::channel::<isize>();
        let app_for_thread = app.clone();
        let spawned = std::thread::Builder::new()
            .name("mineradio-p3-misc-host".to_string())
            .spawn(move || match unsafe { create_host_window() } {
                Some(hwnd) => {
                    let _ = ready_tx.send(hwnd.0 as isize);
                    unsafe { host_loop(hwnd, cmd_rx, app_for_thread) };
                }
                None => {
                    let _ = ready_tx.send(0);
                }
            });
        if spawned.is_err() {
            return None;
        }
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(hwnd) if hwnd != 0 => {
                let tx = cmd_tx.clone();
                *HOST.lock().unwrap() = Some(Host { hwnd, tx: cmd_tx });
                Some((hwnd, tx))
            }
            _ => None,
        }
    }

    unsafe fn create_host_window() -> Option<HWND> {
        // 用系统内置的 STATIC 类 + `SetWindowLongPtrW` 接管窗口过程：不依赖
        // `WNDCLASSEXW`（那个类型需要 `Win32_Graphics_Gdi` feature），也不用注册自己的类。
        let class_name = wide("STATIC");
        let window_name = wide("");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(window_name.as_ptr()),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
        }
        .ok()?;
        unsafe {
            SetWindowLongPtrW(
                hwnd,
                GWLP_WNDPROC,
                host_wndproc as *const () as usize as isize,
            )
        };
        Some(hwnd)
    }

    unsafe fn host_loop(hwnd: HWND, rx: Receiver<HostCommand>, app: tauri::AppHandle) {
        *APP.lock().unwrap() = Some(app);
        let mut message = MSG::default();
        loop {
            let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
            if result.0 <= 0 {
                break;
            }
            if message.message == WAKE_MESSAGE && message.hwnd == hwnd {
                drain_commands(hwnd, &rx);
                continue;
            }
            let _ = unsafe { TranslateMessage(&message) };
            unsafe { DispatchMessageW(&message) };
        }
    }

    unsafe fn drain_commands(hwnd: HWND, rx: &Receiver<HostCommand>) {
        while let Ok(command) = rx.try_recv() {
            match command {
                HostCommand::SyncHotkeys { specs, resp } => {
                    let results = unsafe { apply_hotkeys(hwnd, specs) };
                    let _ = resp.send(results);
                }
                HostCommand::SyncTray { state, resp } => {
                    let visible = unsafe { apply_tray(hwnd, state) };
                    let _ = resp.send(visible);
                }
                HostCommand::DestroyTray { resp } => {
                    let removed = unsafe { remove_tray(hwnd) };
                    let _ = resp.send(removed);
                }
            }
        }
    }

    unsafe fn host_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_HOTKEY => {
                let id = wparam.0 as i32;
                if let Some(action) = hotkey_action(id) {
                    emit_hotkey(&action);
                }
                LRESULT(0)
            }
            TRAY_MESSAGE => {
                let mouse_message = lparam.0 as u32;
                if mouse_message == WM_LBUTTONUP || mouse_message == WM_LBUTTONDBLCLK {
                    focus_primary();
                } else if mouse_message == WM_RBUTTONUP {
                    unsafe { show_tray_menu(hwnd) };
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                focus_primary();
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                unsafe { show_tray_menu(hwnd) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn hotkey_action(id: i32) -> Option<String> {
        HOTKEYS
            .lock()
            .unwrap()
            .iter()
            .find(|(registered, _)| *registered == id)
            .map(|(_, action)| action.clone())
    }

    fn emit_hotkey(action: &str) {
        use tauri::Emitter;
        if let Some(app) = app_handle() {
            let _ = app.emit_to(
                "main",
                "mineradio-global-hotkey",
                json!({ "action": action }),
            );
        }
    }

    fn focus_primary() {
        if let Some(app) = app_handle() {
            focus_app(&app);
        }
    }

    // -------------------------------------------------------------------------
    // 热键（动态解析 user32!RegisterHotKey，避免依赖依赖树里的 feature 统一）
    // -------------------------------------------------------------------------

    type RegisterHotKeyFn = unsafe extern "system" fn(HWND, i32, u32, u32) -> i32;
    type UnregisterHotKeyFn = unsafe extern "system" fn(HWND, i32) -> i32;

    static REGISTER_HOT_KEY: Mutex<Option<isize>> = Mutex::new(None);
    static UNREGISTER_HOT_KEY: Mutex<Option<isize>> = Mutex::new(None);

    fn resolve_hotkey_functions() -> Option<(RegisterHotKeyFn, UnregisterHotKeyFn)> {
        {
            let register = *REGISTER_HOT_KEY.lock().unwrap();
            let unregister = *UNREGISTER_HOT_KEY.lock().unwrap();
            if let (Some(register), Some(unregister)) = (register, unregister) {
                // SAFETY: 地址来自本模块前面解析好的 user32 导出。
                return Some(unsafe {
                    (
                        std::mem::transmute::<isize, RegisterHotKeyFn>(register),
                        std::mem::transmute::<isize, UnregisterHotKeyFn>(unregister),
                    )
                });
            }
        }
        let module = unsafe { LoadLibraryW(PCWSTR(wide("user32.dll").as_ptr())) }.ok()?;
        let register =
            unsafe { GetProcAddress(module, PCSTR::from_raw(b"RegisterHotKey\0".as_ptr())) }
                .map(|function| function as usize as isize)?;
        let unregister =
            unsafe { GetProcAddress(module, PCSTR::from_raw(b"UnregisterHotKey\0".as_ptr())) }
                .map(|function| function as usize as isize)?;
        *REGISTER_HOT_KEY.lock().unwrap() = Some(register);
        *UNREGISTER_HOT_KEY.lock().unwrap() = Some(unregister);
        // SAFETY: user32!RegisterHotKey / user32!UnregisterHotKey 的真实签名与这两个别名一致。
        Some(unsafe {
            (
                std::mem::transmute::<isize, RegisterHotKeyFn>(register),
                std::mem::transmute::<isize, UnregisterHotKeyFn>(unregister),
            )
        })
    }

    unsafe fn apply_hotkeys(hwnd: HWND, specs: Vec<HotkeySpec>) -> Vec<bool> {
        let mut results = vec![false; specs.len()];
        {
            let mut registered = HOTKEYS.lock().unwrap();
            if let Some((_, unregister)) = resolve_hotkey_functions() {
                for (id, _) in registered.iter() {
                    unsafe { unregister(hwnd, *id) };
                }
            }
            registered.clear();
        }
        let Some((register, _)) = resolve_hotkey_functions() else {
            return results;
        };
        let mut next_id = 1i32;
        let mut hotkeys = Vec::with_capacity(specs.len());
        for (index, spec) in specs.into_iter().enumerate() {
            let Some(accelerator) = parse_accelerator(&spec.accelerator) else {
                continue;
            };
            let modifiers = accelerator.modifiers | MOD_NOREPEAT_BIT;
            let registered = unsafe { register(hwnd, next_id, modifiers, accelerator.vk) };
            if registered != 0 {
                results[index] = true;
                hotkeys.push((next_id, spec.action));
                next_id += 1;
            }
        }
        *HOTKEYS.lock().unwrap() = hotkeys;
        results
    }

    // -------------------------------------------------------------------------
    // 托盘
    // -------------------------------------------------------------------------

    fn tray_icon(app: &tauri::AppHandle) -> isize {
        if let Some(icon) = *TRAY_ICON.lock().unwrap() {
            return icon;
        }
        let icon = load_tray_icon(app);
        *TRAY_ICON.lock().unwrap() = Some(icon);
        icon
    }

    fn load_tray_icon(app: &tauri::AppHandle) -> isize {
        use tauri::Manager;
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(resources) = app.path().resource_dir() {
            candidates.push(resources.join("icons").join("icon.ico"));
        }
        candidates
            .push(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/icons/icon.ico")).to_path_buf());
        let mut large = windows::Win32::UI::WindowsAndMessaging::HICON::default();
        for candidate in candidates {
            if !candidate.is_file() {
                continue;
            }
            let wide_path = wide(&candidate.display().to_string());
            let handle = unsafe {
                LoadImageW(
                    None,
                    PCWSTR(wide_path.as_ptr()),
                    IMAGE_ICON,
                    32,
                    32,
                    LR_LOADFROMFILE,
                )
            };
            if let Ok(handle) = handle {
                return handle.0 as isize;
            }
            let count =
                unsafe { ExtractIconExW(PCWSTR(wide_path.as_ptr()), 0, Some(&mut large), None, 1) };
            if count >= 1 && !large.0.is_null() {
                return large.0 as isize;
            }
        }
        let fallback = unsafe { LoadIconW(None, IDI_APPLICATION) };
        fallback.map(|icon| icon.0 as isize).unwrap_or(0)
    }

    fn build_notify_icon(hwnd: HWND, icon: isize) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW::default();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = TRAY_MESSAGE;
        data.hIcon = windows::Win32::UI::WindowsAndMessaging::HICON(icon as *mut c_void);
        let tip = "Mineradio";
        for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
            *slot = unit;
        }
        data
    }

    unsafe fn apply_tray(hwnd: HWND, state: TrayState) -> bool {
        *TRAY_STATE.lock().unwrap() = Some(state.clone());
        let Some(app) = app_handle() else {
            return TRAY_VISIBLE.load(Ordering::SeqCst);
        };
        let icon = tray_icon(&app);
        let data = build_notify_icon(hwnd, icon);
        if should_tray_exist(&state) {
            let message = if TRAY_VISIBLE.load(Ordering::SeqCst) {
                NIM_MODIFY
            } else {
                NIM_ADD
            };
            let ok = unsafe { Shell_NotifyIconW(message, &data) };
            if ok.as_bool() {
                TRAY_VISIBLE.store(true, Ordering::SeqCst);
            }
        } else if TRAY_VISIBLE.load(Ordering::SeqCst) {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            };
            TRAY_VISIBLE.store(false, Ordering::SeqCst);
        }
        TRAY_VISIBLE.load(Ordering::SeqCst)
    }

    unsafe fn remove_tray(hwnd: HWND) -> bool {
        if !TRAY_VISIBLE.load(Ordering::SeqCst) {
            return false;
        }
        let icon = TRAY_ICON.lock().unwrap().unwrap_or(0);
        let data = build_notify_icon(hwnd, icon);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        };
        TRAY_VISIBLE.store(false, Ordering::SeqCst);
        true
    }

    unsafe fn show_tray_menu(hwnd: HWND) {
        let state = TRAY_STATE.lock().unwrap().clone().unwrap_or_default();
        let items = tray_menu_items(&state);
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        let mut labels: Vec<Vec<u16>> = Vec::with_capacity(items.len());
        for item in &items {
            if item.separator {
                let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
            } else {
                let label = wide(&item.label);
                let _ = unsafe {
                    AppendMenuW(menu, MF_STRING, item.id as usize, PCWSTR(label.as_ptr()))
                };
                labels.push(label);
            }
        }
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        };
        let mut point = POINT { x: 0, y: 0 };
        let _ = unsafe { GetCursorPos(&mut point) };
        let command = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                None,
                hwnd,
                None,
            )
        };
        let _ = unsafe { DestroyMenu(menu) };
        let _ = unsafe { PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0)) };
        match command.0 as u32 {
            TRAY_MENU_SHOW => focus_primary(),
            // 「退出完整桌面模式」归 P3-7 的桌面模式宿主，这里没有可退出的模式，菜单项也
            // 只在 `desktop_mode_enabled` 为真时出现（本批次恒为 false），留作后续接线。
            TRAY_MENU_EXIT_DESKTOP => {}
            TRAY_MENU_QUIT => {
                if let Some(app) = app_handle() {
                    quit_app(&app);
                }
            }
            _ => {}
        }
    }

    // -------------------------------------------------------------------------
    // 对外（命令层调用）
    // -------------------------------------------------------------------------

    pub fn sync_hotkeys(app: &tauri::AppHandle, specs: &[HotkeySpec]) -> Vec<bool> {
        let expected = specs.len();
        let Some((hwnd, tx)) = ensure_host(app) else {
            return vec![false; expected];
        };
        let (resp_tx, resp_rx) = mpsc::channel();
        if tx
            .send(HostCommand::SyncHotkeys {
                specs: specs.to_vec(),
                resp: resp_tx,
            })
            .is_err()
        {
            return vec![false; expected];
        }
        unsafe { PostMessageW(Some(raw_hwnd(hwnd)), WAKE_MESSAGE, WPARAM(0), LPARAM(0)) }.ok();
        match resp_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(results) if results.len() == expected => results,
            _ => vec![false; expected],
        }
    }

    pub fn sync_tray(app: &tauri::AppHandle, state: &TrayState) -> bool {
        *TRAY_STATE.lock().unwrap() = Some(state.clone());
        let Some((hwnd, tx)) = ensure_host(app) else {
            return false;
        };
        let (resp_tx, resp_rx) = mpsc::channel();
        if tx
            .send(HostCommand::SyncTray {
                state: state.clone(),
                resp: resp_tx,
            })
            .is_err()
        {
            return false;
        }
        unsafe { PostMessageW(Some(raw_hwnd(hwnd)), WAKE_MESSAGE, WPARAM(0), LPARAM(0)) }.ok();
        resp_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or(false)
    }

    pub fn destroy_tray(app: &tauri::AppHandle) -> bool {
        let Some((hwnd, tx)) = ensure_host(app) else {
            return false;
        };
        let (resp_tx, resp_rx) = mpsc::channel();
        if tx.send(HostCommand::DestroyTray { resp: resp_tx }).is_err() {
            return false;
        }
        unsafe { PostMessageW(Some(raw_hwnd(hwnd)), WAKE_MESSAGE, WPARAM(0), LPARAM(0)) }.ok();
        resp_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or(false)
    }

    pub fn mark_init_done() -> bool {
        !INIT_DONE.swap(true, Ordering::SeqCst)
    }

    pub fn first_instance_owned() -> bool {
        INSTANCE_ATTEMPT.lock().unwrap().unwrap_or(true)
    }

    /// 关闭行为拦截：`tray` 模式下隐藏窗口，`exit` 模式放行（由 main.rs / RunEvent 退出）。
    pub fn register_close_handler(app: &tauri::AppHandle) {
        use tauri::Manager;
        static CLOSE_HANDLER: AtomicBool = AtomicBool::new(false);
        if CLOSE_HANDLER.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        let window_for_handler = window.clone();
        window.on_window_event(move |event| {
            let tauri::WindowEvent::CloseRequested { api, .. } = event else {
                return;
            };
            if is_quitting() {
                return;
            }
            if current_close_behavior() != "tray" || !tray_registered() {
                return;
            }
            api.prevent_close();
            let _ = window_for_handler.hide();
        });
    }
}

#[cfg(not(windows))]
mod native {
    use super::*;

    pub fn acquire_single_instance() -> bool {
        true
    }
    pub fn spawn_activation_watcher(_app: &tauri::AppHandle) {}
    pub fn is_quitting() -> bool {
        true
    }
    pub fn current_close_behavior() -> &'static str {
        "exit"
    }
    pub fn set_close_behavior(_behavior: &'static str) {}
    pub fn tray_registered() -> bool {
        false
    }
    pub fn sync_hotkeys(_app: &tauri::AppHandle, specs: &[HotkeySpec]) -> Vec<bool> {
        vec![false; specs.len()]
    }
    pub fn sync_tray(_app: &tauri::AppHandle, _state: &TrayState) -> bool {
        false
    }
    pub fn destroy_tray(_app: &tauri::AppHandle) -> bool {
        false
    }
    pub fn mark_init_done() -> bool {
        true
    }
    pub fn first_instance_owned() -> bool {
        true
    }
    pub fn register_close_handler(_app: &tauri::AppHandle) {}
    pub fn focus_main_window(_app: &tauri::AppHandle) {}
}

// ===================================================================================
// F. 生命周期入口（main.rs setup 调用；不是 tauri command）
// ===================================================================================

/// P3 杂项初始化。`main.rs` 的 `setup` 末尾调用一次：
///
/// ```ignore
/// p3::misc::init(app.handle());
/// ```
///
/// 做的事（按顺序）：
/// 1. 单实例锁：拿不到锁（已有实例）→ 通知首个实例聚焦 → `app.exit(0)` 并返回
///    `{ ok: false, reason: "secondary-instance" }`；
/// 2. 起二次启动监听线程（named event → 聚焦主窗口）；
/// 3. 起 Win32 宿主窗口线程（托盘 / 热键的消息循环）；
/// 4. 给主窗口挂关闭拦截（`tray` 行为时隐藏而不是退出）。
pub fn init(app: &tauri::AppHandle) -> Value {
    if !native::mark_init_done() {
        return json!({ "ok": true, "alreadyInitialized": true });
    }
    if !native::acquire_single_instance() {
        app.exit(0);
        return json!({ "ok": false, "reason": "secondary-instance" });
    }
    native::spawn_activation_watcher(app);
    native::register_close_handler(app);
    json!({ "ok": true, "singleInstance": true })
}

// ===================================================================================
// G. tauri commands（需在 main.rs generate_handler! 注册）
// ===================================================================================

/// channel: `mineradio-hotkeys-configure-global`（Electron `preload.js:142`）。
///
/// 返回与 Electron `configureMineradioGlobalHotkeys` 同形：外层永远 `{ ok: true }`，
/// 每条已注册 / 冲突的热键在 `results` 里（冲突带 `conflict` 对象）。
#[tauri::command]
pub fn p3_misc_configure_global_hotkeys(app: tauri::AppHandle, bindings: Option<Value>) -> Value {
    let bindings = bindings.unwrap_or_else(|| json!([]));
    let plan = hotkey_plan(&bindings);
    let specs: Vec<HotkeySpec> = plan.clone();
    let flags = native::sync_hotkeys(&app, &specs);
    let mut index = 0usize;
    build_results(&bindings, |_accelerator| {
        let registered = flags.get(index).copied().unwrap_or(false);
        index += 1;
        registered
    })
}

/// channel: `apple-music-request`（Electron `preload.js:136`）。
///
/// companion 外部进程不在 P4 重写范围内，这里只返回 Electron 同形降级值
/// `{ ok: false, error: "runtime-unavailable" }`；宿主探测见 `p3_misc_apple_music_detect`。
#[tauri::command]
pub fn p3_misc_apple_music_request(_operation: Option<Value>, _params: Option<Value>) -> Value {
    apple_music_result()
}

/// 诊断命令（Electron 没有对应通道）：报告 companion 候选路径与是否找到可执行文件，
/// 方便渲染层 / 日志解释 `runtime-unavailable` 的原因。
#[tauri::command]
pub fn p3_misc_apple_music_detect(app: tauri::AppHandle) -> Value {
    use tauri::Manager;
    let resources = app
        .path()
        .resource_dir()
        .unwrap_or_else(|_| PathBuf::from(""));
    // Electron 的 projectRoot 是仓库根（`path.join(__dirname, '..')`），而 CARGO_MANIFEST_DIR
    // 指向 `src-tauri`，退一级才是 `<repo>/build/apple-music-native/windows`。
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let project_root = manifest_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| manifest_dir.clone());
    let override_path = std::env::var("MINERADIO_APPLE_MUSIC_NATIVE").unwrap_or_default();
    let is_packaged = cfg!(not(debug_assertions));
    let detection = detect_companion(
        "win32",
        is_packaged,
        &resources,
        &project_root,
        &override_path,
    );
    json!({
        "ok": true,
        "platform": "win32",
        "available": detection.available,
        "executable": detection.executable,
        "candidates": detection.candidates,
        "reason": if detection.available { Value::Null } else { json!(APPLE_MUSIC_UNAVAILABLE_REASON) },
        "hooksImplemented": false,
        "note": "Apple Music companion 保留外部进程，本批次只探测宿主；请求返回 runtime-unavailable。",
    })
}

/// channel: `mineradio-full-desktop-set-icons-visible`（Electron `preload.js:236`，桌面模式归 P3-7）。
#[tauri::command]
pub fn p3_misc_set_desktop_icons_visible(visible: Option<Value>) -> Value {
    let want = visible.as_ref().and_then(Value::as_bool).unwrap_or(true);
    let applied = mineradio_native::desktop::set_icons_visible(want);
    let actual = mineradio_native::desktop::icons_visible();
    let mut result = set_desktop_icons_visible_result("renderer-icons-visible");
    result["desktopIconsVisible"] = json!(actual);
    result["nativeApplied"] = json!(applied);
    result["icons"] = mineradio_native::desktop::desktop_status();
    result
}

/// channel: `mineradio-gesture-camera-request-permission`（Electron `preload.js:233`）。
///
/// Electron 在 PermissionRequestHandler 里校验这次授权；WebView2 自己弹权限提示，
/// 这里只回一份带到期时间的授权回执（前端只检查 `ok`/`expiresAt`，见
/// `public/js/modules/10-shell/00-gesture-control.js:443`）。相机本身还要外网拉
/// MediaPipe，没网时前端会自行降级。
#[tauri::command]
pub fn p3_misc_gesture_camera_request_permission() -> Value {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    json!({ "ok": true, "expiresAt": now + 60_000 })
}

/// channel: `mineradio-full-desktop-icon-shields`（Electron `preload.js:234`，渲染层单向发送）。
#[tauri::command]
pub fn p3_misc_update_icon_shields(_payload: Option<Value>) -> Value {
    update_icon_shields_result("icon-shields-inactive")
}

/// 托盘与关闭行为同步（Electron 无独立通道，由 `desktop-window-set-close-behavior` 与
/// 桌面模式广播触发）。返回 `{ ok, available, trayVisible, closeBehavior, desktopModeEnabled }`。
#[tauri::command]
pub fn p3_misc_tray_sync(
    app: tauri::AppHandle,
    close_behavior: Option<Value>,
    desktop_mode_enabled: Option<Value>,
) -> Value {
    let state = tray_state_from(close_behavior.as_ref(), desktop_mode_enabled.as_ref());
    native::set_close_behavior(if state.close_behavior == "tray" {
        "tray"
    } else {
        "exit"
    });
    let tray_visible = native::sync_tray(&app, &state);
    json!({
        "ok": true,
        "available": tray_visible,
        "trayVisible": tray_visible,
        "closeBehavior": state.close_behavior,
        "desktopModeEnabled": state.desktop_mode_enabled,
    })
}

/// 销毁托盘（Electron `tray.destroy()`；关闭行为切回 `exit` 或桌面模式恢复入口释放时调用）。
#[tauri::command]
pub fn p3_misc_tray_destroy(app: tauri::AppHandle) -> Value {
    let destroyed = native::destroy_tray(&app);
    json!({ "ok": true, "destroyed": destroyed })
}

/// 诊断命令（Electron 没有对应通道）：单实例 / 托盘 / 热键的当前状态。
#[tauri::command]
pub fn p3_misc_status() -> Value {
    json!({
        "ok": true,
        "singleInstance": native::first_instance_owned(),
        "trayVisible": native::tray_registered(),
        "closeBehavior": native::current_close_behavior(),
        "quitting": native::is_quitting(),
    })
}

// ===================================================================================
// H. 单测（纯逻辑；不创建窗口 / 不注册热键）
// ===================================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "mineradio-p3-misc-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    // ---- accelerator 解析 ----

    #[test]
    fn parses_control_alt_space() {
        let accelerator = parse_accelerator("Control+Alt+Space").unwrap();
        assert_eq!(accelerator.modifiers, MOD_CONTROL_BIT | MOD_ALT_BIT);
        assert_eq!(accelerator.vk, 0x20);
    }

    #[test]
    fn parses_control_alt_left_arrow() {
        let accelerator = parse_accelerator("Control+Alt+Left").unwrap();
        assert_eq!(accelerator.modifiers, MOD_CONTROL_BIT | MOD_ALT_BIT);
        assert_eq!(accelerator.vk, 0x25);
    }

    #[test]
    fn parses_control_shift_letter() {
        let accelerator = parse_accelerator("Control+Shift+M").unwrap();
        assert_eq!(accelerator.modifiers, MOD_CONTROL_BIT | MOD_SHIFT_BIT);
        assert_eq!(accelerator.vk, 0x4D);
    }

    #[test]
    fn parses_super_f1() {
        let accelerator = parse_accelerator("Super+F1").unwrap();
        assert_eq!(accelerator.modifiers, MOD_WIN_BIT);
        assert_eq!(accelerator.vk, 0x70);
    }

    #[test]
    fn parses_f24_as_last_function_key() {
        assert_eq!(parse_accelerator("Alt+F24").unwrap().vk, 0x87);
        assert_eq!(parse_accelerator("Alt+F25"), None);
    }

    #[test]
    fn letter_is_case_insensitive() {
        assert_eq!(parse_accelerator("Control+a").unwrap().vk, 0x41);
        assert_eq!(parse_accelerator("Control+A").unwrap().vk, 0x41);
    }

    #[test]
    fn rejects_empty_modifier_only_and_unknown() {
        assert_eq!(parse_accelerator(""), None);
        assert_eq!(parse_accelerator("   "), None);
        assert_eq!(parse_accelerator("Control+Alt"), None);
        assert_eq!(parse_accelerator("Control+Alt+Nope"), None);
        assert_eq!(parse_accelerator("Control+"), None);
        assert_eq!(parse_accelerator("+M"), None);
    }

    #[test]
    fn rejects_two_primary_keys() {
        assert_eq!(parse_accelerator("Control+M+N"), None);
    }

    #[test]
    fn handles_media_and_digit_keys() {
        assert_eq!(parse_accelerator("Shift+Digit0").unwrap().vk, 0x30);
        assert_eq!(
            parse_accelerator("Control+MediaPlayPause").unwrap().vk,
            0xB3
        );
        assert_eq!(parse_accelerator("Alt+Equal").unwrap().vk, 0xBB);
    }

    // ---- 热键计划 / 结果 ----

    #[test]
    fn hotkey_plan_skips_empty_and_dedupes() {
        let bindings = json!([
            { "action": "togglePlay", "accelerator": "Control+Alt+Space" },
            { "action": "  ", "accelerator": "Control+Alt+P" },
            { "action": "prev", "accelerator": "  " },
            { "action": "next", "accelerator": "Control+Alt+Space " },
            { "action": "next2", "accelerator": "Control+Alt+Right" },
        ]);
        let plan = hotkey_plan(&bindings);
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].action, "togglePlay");
        assert_eq!(plan[0].accelerator, "Control+Alt+Space");
        assert_eq!(plan[1].action, "next2");
        assert_eq!(plan[1].accelerator, "Control+Alt+Right");
    }

    #[test]
    fn hotkey_plan_handles_non_array() {
        assert!(hotkey_plan(&json!({})).is_empty());
        assert!(hotkey_plan(&Value::Null).is_empty());
    }

    #[test]
    fn build_results_matches_electron_shape() {
        let bindings = json!([
            { "action": "togglePlay", "accelerator": "Control+Alt+Space" },
            { "action": "prev", "accelerator": "Control+Alt+Left" },
        ]);
        let mut calls = 0;
        let result = build_results(&bindings, |accelerator| {
            calls += 1;
            accelerator == "Control+Alt+Space"
        });
        assert_eq!(calls, 2);
        assert_eq!(result["ok"], json!(true));
        let results = result["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["ok"], json!(true));
        assert_eq!(results[0]["action"], json!("togglePlay"));
        assert_eq!(results[1]["ok"], json!(false));
        assert_eq!(
            results[1]["conflict"]["sourceName"],
            json!("系统 / 其他软件")
        );
        assert_eq!(
            results[1]["conflict"]["reason"],
            json!("该组合键已被占用或被系统保留")
        );
    }

    #[test]
    fn build_results_always_ok_with_empty_bindings() {
        let result = build_results(&json!([]), |_| false);
        assert_eq!(result, json!({ "ok": true, "results": [] }));
    }

    #[test]
    fn build_results_does_not_duplicate_failed_accelerators() {
        let bindings = json!([
            { "action": "a", "accelerator": "Control+Alt+K" },
            { "action": "b", "accelerator": "Control+Alt+K" },
        ]);
        let result = build_results(&bindings, |_| false);
        assert_eq!(result["results"].as_array().unwrap().len(), 1);
    }

    // ---- 托盘 ----

    #[test]
    fn tray_exists_for_tray_behavior_or_desktop_mode() {
        let mut state = TrayState::default();
        assert!(!should_tray_exist(&state));
        state.close_behavior = "tray".to_string();
        assert!(should_tray_exist(&state));
        state.close_behavior = "exit".to_string();
        state.desktop_mode_enabled = true;
        assert!(should_tray_exist(&state));
    }

    #[test]
    fn tray_menu_matches_electron_template() {
        let exit_state = TrayState {
            close_behavior: "tray".to_string(),
            desktop_mode_enabled: false,
        };
        let items = tray_menu_items(&exit_state);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].label, "显示 Mineradio");
        assert_eq!(items[0].id, TRAY_MENU_SHOW);
        assert!(items[1].separator);
        assert_eq!(items[2].label, "退出");
        assert_eq!(items[2].id, TRAY_MENU_QUIT);

        let desktop_state = TrayState {
            close_behavior: "exit".to_string(),
            desktop_mode_enabled: true,
        };
        let items = tray_menu_items(&desktop_state);
        assert_eq!(items.len(), 4);
        assert_eq!(items[1].label, "退出完整桌面模式");
        assert_eq!(items[1].id, TRAY_MENU_EXIT_DESKTOP);
    }

    #[test]
    fn close_behavior_normalization() {
        assert_eq!(normalize_close_behavior(Some(&json!("tray"))), "tray");
        assert_eq!(normalize_close_behavior(Some(&json!("TRAY"))), "exit");
        assert_eq!(normalize_close_behavior(Some(&json!("exit"))), "exit");
        assert_eq!(normalize_close_behavior(None), "exit");
        let state = tray_state_from(Some(&json!("tray")), Some(&json!(true)));
        assert_eq!(state.close_behavior, "tray");
        assert!(state.desktop_mode_enabled);
    }

    // ---- 苹果音乐 ----

    #[test]
    fn apple_music_fallback_matches_electron() {
        assert_eq!(
            apple_music_result(),
            json!({ "ok": false, "error": "runtime-unavailable" })
        );
    }

    #[test]
    fn companion_candidates_empty_on_non_windows() {
        let project = PathBuf::from("C:\\repo");
        let resources = PathBuf::from("C:\\app\\resources");
        assert!(companion_candidates("darwin", true, &resources, &project, "").is_empty());
    }

    #[test]
    fn companion_candidates_dev_layout() {
        let project = PathBuf::from("C:\\repo");
        let resources = PathBuf::from("C:\\app\\resources");
        let candidates = companion_candidates("win32", false, &resources, &project, "");
        assert_eq!(candidates.len(), 2);
        assert!(candidates[0].ends_with("windows\\MineradioAppleMusicCompanion.exe"));
        assert!(candidates[0].starts_with(project.join("build").join("apple-music-native")));
        assert!(candidates[1].ends_with(
            Path::new("bin")
                .join("Release")
                .join("net48")
                .join("MineradioAppleMusicCompanion.exe")
        ));
    }

    #[test]
    fn companion_candidates_packaged_layout() {
        let project = PathBuf::from("C:\\repo");
        let resources = PathBuf::from("C:\\app\\resources");
        let candidates = companion_candidates("win32", true, &resources, &project, "");
        assert!(candidates[0].starts_with(resources.join("apple-music").join("windows")));
    }

    #[test]
    fn companion_candidates_override_rules() {
        let project = PathBuf::from("C:\\repo");
        let resources = PathBuf::from("C:\\app\\resources");
        let absolute = if cfg!(windows) {
            "C:\\tools\\MineradioAppleMusicCompanion.exe"
        } else {
            "/tools/MineradioAppleMusicCompanion.exe"
        };
        let candidates = companion_candidates("win32", false, &resources, &project, absolute);
        assert_eq!(candidates, vec![PathBuf::from(absolute)]);

        let relative =
            companion_candidates("win32", false, &resources, &project, "tools\\companion.exe");
        assert!(relative.is_empty());

        // 打包态忽略 override（与 nativePaths.cjs 一致）。
        let packaged = companion_candidates("win32", true, &resources, &project, absolute);
        assert_eq!(packaged.len(), 2);
    }

    #[test]
    fn detect_companion_finds_first_existing_candidate() {
        let root = temp_dir("companion");
        let windows = root
            .join("build")
            .join("apple-music-native")
            .join("windows");
        std::fs::create_dir_all(windows.join("bin").join("Release").join("net48"))
            .expect("create nested dirs");
        let second = windows
            .join("bin")
            .join("Release")
            .join("net48")
            .join("MineradioAppleMusicCompanion.exe");
        std::fs::write(&second, b"stub").expect("write stub exe");

        let detection = detect_companion("win32", false, &root, &root, "");
        assert!(detection.available);
        assert_eq!(detection.executable, second.display().to_string());
        assert_eq!(detection.candidates.len(), 2);

        let first = windows.join("MineradioAppleMusicCompanion.exe");
        std::fs::write(&first, b"stub").expect("write first stub");
        let detection = detect_companion("win32", false, &root, &root, "");
        assert_eq!(detection.executable, first.display().to_string());

        let missing = detect_companion("win32", true, &root.join("nope"), &root, "");
        assert!(!missing.available);
        assert!(!missing.candidates.is_empty());
        assert_eq!(missing.executable, missing.candidates[0]);

        std::fs::remove_dir_all(&root).ok();
    }

    // ---- 桌面模式降级 ----

    #[test]
    fn desktop_mode_status_has_full_runtime_shape() {
        let status = desktop_mode_status("icon-shields-inactive");
        assert_eq!(status["ok"], json!(true));
        assert_eq!(status["supported"], json!(false));
        assert_eq!(status["enabled"], json!(false));
        assert_eq!(status["active"], json!(false));
        assert_eq!(status["phase"], json!("disabled"));
        assert_eq!(status["nativeStateKnown"], json!(true));
        assert_eq!(status["desktopIconsVisible"], json!(true));
        assert_eq!(status["iconShieldWindowId"], json!("0"));
        assert_eq!(status["pointerRoute"]["overSoftwareUi"], json!(false));
        assert_eq!(status["reason"], json!("icon-shields-inactive"));
        // 渲染层会读取的 40 个字段一个都不能少。
        let object = status.as_object().expect("status object");
        assert_eq!(object.len(), 41);
    }

    #[test]
    fn set_desktop_icons_visible_fallback_shape() {
        let result = set_desktop_icons_visible_result("renderer-icons-visible");
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["enabled"], json!(false));
        assert_eq!(result["interactive"], json!(false));
        assert_eq!(result["desktopIconsVisible"], json!(true));
        assert_eq!(result["error"], json!("DESKTOP_ICON_VISIBILITY_INACTIVE"));
        assert_eq!(result["status"]["reason"], json!("renderer-icons-visible"));
    }

    #[test]
    fn update_icon_shields_fallback_shape() {
        let result = update_icon_shields_result("icon-shields-inactive");
        assert_eq!(result["ok"], json!(true));
        assert_eq!(result["applied"], json!(false));
        assert_eq!(result["status"]["reason"], json!("icon-shields-inactive"));
    }
}
