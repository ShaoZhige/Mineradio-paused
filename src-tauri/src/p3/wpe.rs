//! P3 WPE 桥项：Wallpaper Engine 项目库、原生场景运行时与壁纸模式（Tauri 版）。
//!
//! 唯一真相是 Electron 侧实现：
//!   * `desktop/wallpaper-engine-library.js`（Steam 发现 / 项目索引 / 详情 / 手动导入 / 静音属性分析）
//!   * `desktop/wallpaper-engine-runtime.js`（启动器、找窗、SetParent 嵌入、DWM 表面、warmup）
//!   * `desktop/main.js` 的 `mineradio-wallpaper-engine-*` 与 `mineradio-wallpaper-*` 处理器
//!   * `desktop/preload.js` 的 `window.desktopWindow.*` 通道签名（channel 由
//!     `bridge/commands_p3_wpe.js` 负责映射）
//!
//! 本模块逐字段照抄返回结构。原生合成层已移植 v1（窗口模式 DWM 缩略图，见
//! `mineradio_native::wpe_surface`）；仍未移植的是玻璃表面（`dwm-glass-svg-sampler`），
//! 它只影响玻璃 GUI 采样，不影响壁纸主路径：
//!
//! 1. 原生场景合成层。`capture_host_ready()` 现在做真实探测（DWM 合成可用即 true）。
//!    `start_native_scene` 找到 WE 顶层场景窗口后**不再 SetParent**，而是创建
//!    `WpeSurface`：一个插在主窗口后面的分层窗口，用 `DwmRegisterThumbnail` 把 WE 画面
//!    缩略上去，并把 WE 窗口压到 surface 底下；宿主页面在壁纸区域整页透明（WebView2 不
//!    画底），所以壁纸能从宿主窗口后面透出来，UI 仍画在宿主上。渲染端
//!    `captureMode === 'dwm-thumbnail'` 后发 `reportWallpaperEngineCaptureResult(true)`，
//!    只有 surface 就绪时才 ACK `captureReady:true`，否则照旧回退封面图
//!    （`wpe_start_scene` 在 `capture_host_ready()` 为 false 时返回
//!    `{ok:false,error:'WALLPAPER_ENGINE_CAPTURE_UNAVAILABLE',...}`）。
//!    调试逃生门：`MINERADIO_WPE_NATIVE_EMBED=1` 会让合成层创建失败时退回旧的 SetParent
//!    嵌入路径（会遮住 WebView，仅供验证/对比）。
//! 2. 整桌模式（壁纸模式 3 条 IPC）。`fullDesktopModeRuntime` 依赖主窗与桌面图标层窗口的
//!    DWM 合成，Tauri 侧没有对应窗口族，状态机返回 `supported:false`；渲染端
//!    `public/js/modules/07-fx/03-wallpaper-engine-library.js` 会据此置灰开关。
//!
//! 默认静音、切场景清场、圆角裁切三条已按 Electron 语义补齐（v4.0.0 后）：
//!   * 静音走 `-control applyProperties -properties RAW~(...)~END -location <窗口标题>`，
//!     启动后并发重试（0/120/320/700/1300/2200ms，截止 8s），成功后按
//!     80/220/650/1500/3200/6500/10000ms 重发覆盖场景重建；`audioMuted` 只在控制进程
//!     真退出后才置 true。与 Electron v3.3.0（`ENGINE_MUTE_VIA_INTERFACE = true`）一致，
//!     只压当前场景的属性，**不修改 Windows 音频会话**；否则会连桌面 Wallpaper Engine
//!     壁纸一起静音，导致其音频响应失效（见 GitHub issue #10）。
//!   * 切场景/停止/退出都走 `close_scene_session_and_wait`：销毁合成层 → closeWallpaper →
//!     轮询窗口消失（≤6s）→ 对 wallpaper64/32 强杀兜底；不再 fire-and-forget。
//!   * 圆角裁切在合成层窗口上做 WindowRgn（`CreateRoundRectRgn` + `SetWindowRgn`），
//!     半径跟随外壳圆角（DIP×DPI 缩放，最大化/全屏/整桌模式归零），尺寸或半径变化时重算。
//!
//! 其它与 JS 的偏差都标了「偏差」：
//!   * Authenticode 签名校验（JS 用 PowerShell 的 `Get-AuthenticodeSignature`）未做；
//!     找到的 `wallpaper64.exe`/`wallpaper32.exe` 直接视为可用。
//!   * `_prepareSilentLaunchFile` 在 Electron v3.3.0 因 `ENGINE_MUTE_VIA_INTERFACE = true`
//!     直接返回原 projectFile；这里同样不复制工程、不改 project.json / scene.pkg。
//!   * 场景标题排序用大小写不敏感字符串比较代替 `localeCompare('zh-CN')`。
//!   * 文件选择框无法设置扩展名过滤（`Win32_UI_Shell_Common` feature 未开，
//!     `IFileDialog::SetFileTypes` 被 cfg 掉），与 `p3/files.rs` 相同的降级：
//!     选完后再校验扩展名。
//!   * 启动器使用 `std::process::Command`（`CREATE_NO_WINDOW`，分离子进程），
//!     参数照抄 `wallpaper-engine-runtime.js` 的 `_openControlArgs`
//!     （`-control openWallpaper -file ... -playInWindow ... -borderless`）；
//!     Electron 版没有 `--remote-debugging-port`，这里也不加。

use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde_json::{json, Value};

use tauri::http::{header, Request, Response, StatusCode, Uri};

use crate::util::now_ms_u64;
use windows::core::HSTRING;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileDialog, IFileOpenDialog, IModalWindow, IShellItem, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::IsZoomed;

use mineradio_native::wpe_capture::{CaptureOptions, CaptureSession, DEFAULT_PRINT_FLAGS};
use mineradio_native::wpe_surface::{self, Visual, WpeSurface};

mod embed;
mod library;
mod properties;
mod state;

pub(crate) use embed::refresh_host_corner_radius;
use embed::*;
use library::*;
use properties::*;
use state::*;

// ---------------------------------------------------------------------------
// 常量（与 JS 同名常量一一对应）
// ---------------------------------------------------------------------------

const WALLPAPER_ENGINE_APP_ID: &str = "431960";
const CONFIG_FILE: &str = "wallpaper-engine-library.json";
const CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_PROJECT_JSON_BYTES: u64 = 1_048_576;
const MAX_MANUAL_ROOTS: usize = 32;
const MAX_MANUAL_FILES: usize = 64;
const MAX_MANUAL_SCAN_DIRS: usize = 4000;
const MAX_SCENE_PROPERTIES: usize = 256;
const MAX_PROPERTY_OPTIONS: usize = 64;
const MAX_TEXT_CHARS: usize = 160;
const MAX_VALUE_CHARS: usize = 512;
const SESSION_ID_HEX_CHARS: usize = 24;
const ENGINE_WINDOW_TIMEOUT: Duration = Duration::from_secs(15);
/// 关窗等待：先等 WE 自己收窗（closeWallpaper 是异步投递），超时才强杀进程。
const ENGINE_CLOSE_WAIT: Duration = Duration::from_millis(1400);
const ENGINE_KILL_WAIT: Duration = Duration::from_millis(800);

/// 启动静音的首次下发重试节奏（与 Electron `INITIAL_MUTE_RETRY_DELAYS_MS` 一致）。
const MUTE_RETRY_DELAYS_MS: [u64; 6] = [0, 120, 320, 700, 1300, 2200];
/// 场景重建后 WE 会把属性重置回默认，必须定时重发（Electron `MUTE_REASSERT_DELAYS_MS`）。
const MUTE_REASSERT_DELAYS_MS: [u64; 7] = [80, 220, 650, 1500, 3200, 6500, 10000];
/// `applyProperties` 密集重申结束后的稳态补发间隔（原 2s）。稳态里属性已被压实多轮，
/// 5s 一次足够覆盖 WE 偶发的场景重建；每次补发仍是一个 `wallpaper64 -control` 子进程。
const MUTE_REASSERT_STEADY_INTERVAL: Duration = Duration::from_millis(5000);
/// 引擎窗口的初始创建位置：虚拟桌面外（与 Electron `MIN_POSITION` 一致）。
const OFFSCREEN_LAUNCH_POSITION: i64 = -32_000;

const ERR_CANCELLED_HRESULT: u32 = 0x8007_04C7;
const RPC_E_CHANGED_MODE: u32 = 0x8001_0106;
const S_FALSE: i32 = 1;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 允许直接播放的图片/视频扩展名（`SAFE_MIME` 的 Rust 版）。
const IMAGE_EXTENSIONS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "gif"];
const VIDEO_EXTENSIONS: [&str; 4] = ["mp4", "webm", "m4v", "mov"];

// ---------------------------------------------------------------------------
// 通用小工具
// ---------------------------------------------------------------------------

fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    if getrandom::fill(&mut buffer).is_err() {
        let seed = now_ms_u64();
        for (index, byte) in buffer.iter_mut().enumerate() {
            *byte = (seed.wrapping_mul(index as u64 + 31) & 0xff) as u8;
        }
    }
    let mut out = String::with_capacity(bytes * 2);
    for byte in buffer {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn value_str(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn number_field(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

fn ext_lower(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn parent_dir(path: &str) -> String {
    Path::new(path)
        .parent()
        .map(|parent| parent.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn is_directory(path: &str) -> bool {
    !path.trim().is_empty()
        && fs::metadata(path)
            .map(|meta| meta.is_dir())
            .unwrap_or(false)
}

fn is_file(path: &str) -> bool {
    !path.trim().is_empty()
        && fs::metadata(path)
            .map(|meta| meta.is_file())
            .unwrap_or(false)
}

fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn read_text_file(path: &str, max_bytes: u64) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    Some(strip_bom(&text).to_string())
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn normalize_absolute_path(value: &str) -> String {
    let trimmed = value.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match std::path::absolute(trimmed) {
        Ok(path) => path.to_string_lossy().to_string(),
        Err(_) => String::new(),
    }
}

fn path_key(value: &str) -> String {
    let normalized = normalize_absolute_path(value);
    let trimmed = normalized.trim_end_matches(['\\', '/']);
    trimmed.to_ascii_lowercase()
}

fn opaque_id(value: &str) -> String {
    sha256_hex(&path_key(value)).chars().take(24).collect()
}

fn is_opaque_id(value: &str) -> bool {
    value.len() == 24 && value.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn is_workshop_id(value: &str) -> bool {
    (5..=32).contains(&value.len()) && value.chars().all(|ch| ch.is_ascii_digit())
}

/// JS `sanitizeText`：控制字符/连续空白折成单空格，trim，截断 160 字符，空则用 fallback。
fn sanitize_text(value: Option<&str>, fallback: &str) -> String {
    let raw = value.unwrap_or("");
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        let code = ch as u32;
        if code < 0x20 || code == 0x7f || ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    let limited: String = out.trim().chars().take(MAX_TEXT_CHARS).collect();
    let limited = limited.trim().to_string();
    if !limited.is_empty() {
        return limited;
    }
    let fallback_text: String = fallback.trim().chars().take(MAX_TEXT_CHARS).collect();
    if fallback_text.trim().is_empty() {
        "Wallpaper Engine".to_string()
    } else {
        fallback_text.trim().to_string()
    }
}

/// JS `normalizeScenePropertyValue`：只保留 bool/number/string，字符串去控制字符并截断。
fn normalize_scene_value(value: &Value, max_chars: usize) -> Value {
    match value {
        Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(text) => {
            let cleaned: String = text
                .chars()
                .map(|ch| {
                    if (ch as u32) < 0x20 || ch == '\u{7f}' {
                        ' '
                    } else {
                        ch
                    }
                })
                .collect();
            let truncated: String = cleaned.trim().chars().take(max_chars).collect();
            json!(truncated)
        }
        _ => Value::Null,
    }
}

/// JS `sanitizePropertyLabel`：剥掉 `<...>` 标签、`&nbsp;`/`&#160;`、零宽字符，再 sanitizeText。
fn sanitize_property_label(value: Option<&str>, fallback: &str) -> String {
    let mut text = String::new();
    if let Some(raw) = value {
        let mut rest = raw;
        while let Some(start) = rest.find('<') {
            let after = &rest[start + 1..];
            match after.find('>') {
                Some(end) if end <= 512 => {
                    text.push_str(&rest[..start]);
                    text.push(' ');
                    rest = &after[end + 1..];
                }
                _ => break,
            }
        }
        text.push_str(rest);
    }
    let text = text.replace("&nbsp;", " ").replace("&#160;", " ");
    let cleaned: String = text
        .chars()
        .filter(|ch| {
            !matches!(
                ch,
                '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}'
            )
        })
        .collect();
    sanitize_text(Some(&cleaned), fallback)
}

fn is_path_inside(parent: &str, child: &Path) -> bool {
    let parent_abs = match std::path::absolute(parent) {
        Ok(path) => path,
        Err(_) => return false,
    };
    let parent_real = fs::canonicalize(&parent_abs).unwrap_or(parent_abs);
    let child_real = fs::canonicalize(child).unwrap_or_else(|_| child.to_path_buf());
    let parent_key = parent_real
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase();
    let child_key = child_real.to_string_lossy().to_ascii_lowercase();
    child_key == parent_key
        || child_key.starts_with(&format!("{parent_key}\\"))
        || child_key.starts_with(&format!("{parent_key}/"))
}

// ---------------------------------------------------------------------------
// Steam 发现
// ---------------------------------------------------------------------------

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn hidden_command(program: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(not(windows))]
fn hidden_command(program: &str) -> Command {
    Command::new(program)
}

/// `reg query` 一行输出解析：`    SteamPath    REG_SZ    C:\Program Files (x86)\Steam`。
fn parse_reg_value_line(line: &str, value_name: &str) -> Option<String> {
    let trimmed = line.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with(&value_name.to_ascii_lowercase()) {
        return None;
    }
    let mut parts = trimmed.split_whitespace();
    let _name = parts.next()?;
    let kind = parts.next()?;
    if !kind.to_ascii_uppercase().starts_with("REG_") {
        return None;
    }
    let data = parts.collect::<Vec<_>>().join(" ");
    let data = data.trim();
    if data.is_empty() {
        return None;
    }
    let mut path = data.to_string();
    if path.to_ascii_lowercase().ends_with("steam.exe") {
        path = parent_dir(&path);
    }
    Some(path)
}

fn windows_steam_registry_roots() -> Vec<String> {
    let queries = [
        ("HKCU\\Software\\Valve\\Steam", "SteamPath"),
        ("HKCU\\Software\\Valve\\Steam", "SteamExe"),
        ("HKLM\\SOFTWARE\\WOW6432Node\\Valve\\Steam", "InstallPath"),
        ("HKLM\\SOFTWARE\\Valve\\Steam", "InstallPath"),
    ];
    let mut roots = Vec::new();
    for (key, value) in queries {
        let output = hidden_command("reg")
            .args(["query", key, "/v", value])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let Ok(output) = output else { continue };
        let text = String::from_utf8_lossy(&output.stdout).to_string();
        for line in text.lines() {
            if let Some(root) = parse_reg_value_line(line, value) {
                roots.push(root);
            }
        }
    }
    roots
}

fn candidate_steam_dirs() -> Vec<String> {
    let mut out = Vec::new();
    for name in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Ok(base) = std::env::var(name) {
            if !base.trim().is_empty() {
                out.push(format!("{base}\\Steam"));
            }
        }
    }
    for path in [
        "C:\\Program Files (x86)\\Steam",
        "C:\\Program Files\\Steam",
        "D:\\Steam",
        "D:\\SteamLibrary",
        "E:\\Steam",
        "E:\\SteamLibrary",
        "F:\\Steam",
        "F:\\SteamLibrary",
    ] {
        out.push(path.to_string());
    }
    out
}

/// 取一行里的所有引号内容（VDF 的 `"key" "value"` 语法）。
fn quoted_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '"' {
            continue;
        }
        let mut token = String::new();
        for next in chars.by_ref() {
            if next == '"' {
                break;
            }
            token.push(next);
        }
        tokens.push(token);
    }
    tokens
}

fn unescape_vdf(value: &str) -> String {
    value.replace("\\\\", "\\")
}

fn is_drive_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// 解析 `libraryfolders.vdf`：`"path" "..."`（新格式）与 `"0" "C:\\..."`（旧格式）。
fn parse_library_folders(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let tokens = quoted_tokens(line);
        let mut index = 0usize;
        while index + 1 < tokens.len() {
            let key = tokens[index].to_ascii_lowercase();
            let value = tokens[index + 1].clone();
            if key == "path" {
                out.push(unescape_vdf(&value));
                index += 2;
                continue;
            }
            if key.chars().all(|ch| ch.is_ascii_digit()) && !key.is_empty() && is_drive_path(&value)
            {
                out.push(unescape_vdf(&value));
            }
            index += 1;
        }
    }
    out
}

fn discover_steam_libraries() -> Vec<String> {
    let mut candidates = windows_steam_registry_roots();
    candidates.extend(candidate_steam_dirs());
    let mut seen = HashSet::new();
    let mut libraries = Vec::new();
    for candidate in candidates {
        let root = normalize_absolute_path(&candidate);
        if root.is_empty() || !is_directory(&root) {
            continue;
        }
        let mut parsed = Vec::new();
        for vdf in [
            format!("{root}\\steamapps\\libraryfolders.vdf"),
            format!("{root}\\config\\libraryfolders.vdf"),
        ] {
            if let Some(text) = read_text_file(&vdf, 4 * 1024 * 1024) {
                parsed.extend(parse_library_folders(&text));
            }
        }
        parsed.push(root.clone());
        for library in parsed {
            let normalized = normalize_absolute_path(&library);
            if normalized.is_empty() || !is_directory(&normalized) {
                continue;
            }
            if seen.insert(path_key(&normalized)) {
                libraries.push(normalized);
            }
        }
    }
    libraries
}

fn known_wallpaper_containers(root: &str) -> Vec<String> {
    vec![
        format!("{root}\\steamapps\\workshop\\content\\{WALLPAPER_ENGINE_APP_ID}"),
        format!("{root}\\steamapps\\common\\wallpaper_engine\\projects\\myprojects"),
    ]
}

// ---------------------------------------------------------------------------
// 项目发现 / 索引
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 自定义协议：mineradio-wallpaper://<kind>/<id>?v=<updatedAt>&token=<mediaToken>
// ---------------------------------------------------------------------------
//
// 渲染端 `public/js/modules/07-fx/03-wallpaper-engine-library.js` 的
// `wallpaperEngineMediaUrl()` 把壁纸引擎项目的预览图/媒体文件拼成上面这种 URL，
// Electron 侧由 `desktop/wallpaper-engine-library.js` 的 `mediaResponse()`
// （888-941 行）处理。这里逐行为照抄，偏差集中在「取快照时机」与「不流式」两处。
//
// URL 示例：
//   mineradio-wallpaper://preview/0123456789abcdef01234567?v=1730000000000&token=<24hex>
//   mineradio-wallpaper://media/0123456789abcdef01234567?v=1730000000000&token=<24hex>
// `v` 只是渲染端的缓存破坏参数，服务端不读。
//
// scheme 特权：Electron 用 `protocol.registerSchemesAsPrivileged` 把该 scheme 注册为
// `standard/secure/supportFetchAPI/corsEnabled/stream`；Tauri 2 的
// `register_uri_scheme_protocol` 没有等价的特权列表，也不需要 —— 自定义协议请求由 wry
// 交给 `WebResourceRequested`，本模块在每个 200/206 响应上自带
// `Cross-Origin-Resource-Policy: cross-origin`，`<img src>`/`<video src>` 即可跨源加载。
// 注意 scheme 必须带连字符（`mineradio-wallpaper`），Tauri 2 对不含连字符的自定义
// scheme 会 panic。
//
// Windows 注意：WebView2 只拦截 http(s) 请求，wry 的 `custom_protocol_workaround` 把
// 自定义协议 URL 换成 `http(s)://mineradio-wallpaper.<host>/...` 来拦截，并在交给
// handler 前用 `revert_uri_work_around()` 还原。所以 handler 正常收到的是还原后的
// `mineradio-wallpaper://<kind>/...`；解析器同时容忍未还原的
// `http(s)://mineradio-wallpaper.<kind>/...` 形式。若运行时发现渲染端发出的字面
// scheme URL 没有被 WebView2 拦截（字面 scheme 的子资源请求不走 wry 的改写，只有
// 导航类调用会改写），把渲染端里的 URL 换成上面那种 http 形式即可 —— 解析逻辑无需再动。
//
// 解析规则（与 `mediaResponse` 对齐）：
//   1. 只接受 GET/HEAD，其它 405 + `Allow: GET, HEAD`；
//   2. host 必须是 `preview`/`media`（其它 404）；`token` 必须等于当前快照的
//      `mediaToken`（没有快照时先复用 `ensure_snapshot` 触发一次扫描）；
//   3. id 必须是 24 位 hex（大小写不敏感，统一转小写），否则 404；
//   4. kind=media 用 `record.media`，kind=preview 用 `record.preview`（索引时已按
//      Electron 同款 `first_project_file` 找过 preview/cover/poster 与
//      preview/cover.{jpg,jpeg,png,webp,gif}）；解析出的绝对路径必须仍在
//      `record.project_root` 内，扩展名必须在 SAFE_MIME 里，文件不存在也 404；
//   5. 单区间 Range 语义照抄 JS `parseByteRange`（568-584 行）：格式不认识 →
//      忽略 Range 返回 200 全量；语义非法（空区间、start>end、start>=size）→ 416 +
//      `Content-Range: bytes */size`；合法 → 206 + `Content-Range: bytes start-end/size`。
//      HEAD 返回空 body，但保留 `Content-Length`/`Content-Range`。
//
// 与 Electron 的偏差：
//   * 取快照：Electron 只在「完全没有快照」时 `await this.list({force:false})`，这里
//     相同；不会因 `CACHE_TTL` 到期而提前重扫（重扫会换掉 `mediaToken`，让渲染端手里
//     的 URL 立刻 404）。扫描之后写入的媒体文件需要等下一次显式刷新索引。
//   * 不流式：`Response<Cow<'static, [u8]>>` 只能带完整 body，200 会把文件整读进内存；
//     206 只读请求区间，`<video>` 通常会走 Range，实际影响小。
//   * 预览图不做「请求时再扫目录」的回退：`record.preview` 与 Electron 的
//     `record.preview` 一样是索引时算好的，索引后新增的预览图要等重扫。

const WALLPAPER_ENGINE_SCHEME: &str = "mineradio-wallpaper";
/// 与 JS `mediaResponse` 的 `Cache-Control: private, max-age=300` 一致。
const WALLPAPER_PROTOCOL_CACHE_CONTROL: &str = "private, max-age=300";
const WALLPAPER_PROTOCOL_NOT_FOUND_BODY: &[u8] = b"Not found";
const WALLPAPER_PROTOCOL_METHOD_NOT_ALLOWED_BODY: &[u8] = b"Method not allowed";

/// 与 JS `mimeForPath` / `SAFE_MIME`（`IMAGE_MIME` ∪ `VIDEO_MIME`）一致的扩展名映射。
fn wallpaper_mime(path: &Path) -> &'static str {
    match ext_lower(path.to_string_lossy().as_ref()).as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        _ => "application/octet-stream",
    }
}

fn wallpaper_is_safe_mime(path: &Path) -> bool {
    matches!(
        ext_lower(path.to_string_lossy().as_ref()).as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "mp4" | "webm" | "m4v" | "mov"
    )
}

fn wallpaper_hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `decodeURIComponent` 的严格版本：畸形 `%` 序列或非 UTF-8 返回 `None`
/// （JS 里 `decodeURIComponent` 抛 URIError，`mediaResponse` 捕获后 404）。
fn wallpaper_percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = wallpaper_hex_value(*bytes.get(index + 1)?)?;
            let low = wallpaper_hex_value(*bytes.get(index + 2)?)?;
            decoded.push(high * 16 + low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// `URLSearchParams#get` 的近似：返回第一个同名参数的解码值。
fn wallpaper_query_parameter(query: &str, name: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if wallpaper_percent_decode(key).as_deref() != Some(name) {
            continue;
        }
        return wallpaper_percent_decode(value);
    }
    None
}

struct WallpaperTarget {
    kind: String,
    id: String,
    token: String,
}

/// 拆 `mineradio-wallpaper://<kind>/<id>?...`，只做语法拆解；语义校验（token/id/
/// 索引/路径）都在 [`resolve_media`] 里，便于单测逐条覆盖。
fn parse_wallpaper_target(uri: &Uri) -> Option<WallpaperTarget> {
    let scheme = uri.scheme_str()?.to_ascii_lowercase();
    let host = uri.authority()?.host().to_ascii_lowercase();
    let kind = if scheme == WALLPAPER_ENGINE_SCHEME {
        host
    } else if scheme == "http" || scheme == "https" {
        // wry 在 Windows 上没还原 URI 时的形式：http://mineradio-wallpaper.<kind>/...
        host.strip_prefix(WALLPAPER_ENGINE_SCHEME)
            .and_then(|rest| rest.strip_prefix('.'))
            .map(str::to_string)?
    } else {
        return None;
    };
    if kind.is_empty() {
        return None;
    }
    let id = wallpaper_percent_decode(uri.path().trim_start_matches('/'))?.to_ascii_lowercase();
    let token = wallpaper_query_parameter(uri.query().unwrap_or(""), "token")?;
    Some(WallpaperTarget { kind, id, token })
}

/// 协议语义解析：token/kind/id 校验 + 索引查找 + 文件安全校验，返回可读的绝对路径。
/// 等价于 JS `mediaResponse` 里的 token 判断 + `validatedRecordFile()`。
fn resolve_media(id: &str, kind: &str, token: &str, book: &LibraryBook) -> Option<PathBuf> {
    let expected_token = book.snapshot.get("mediaToken").and_then(Value::as_str)?;
    if expected_token.is_empty() || token != expected_token {
        return None;
    }
    if !is_opaque_id(id) {
        return None;
    }
    let record = book
        .by_id
        .get(id)
        .and_then(|index| book.records.get(*index))?;
    let relative = match kind {
        "media" => record.media.as_str(),
        "preview" => record.preview.as_str(),
        _ => return None,
    };
    if relative.is_empty() {
        return None;
    }
    let candidate = if Path::new(relative).is_absolute() {
        PathBuf::from(relative)
    } else {
        Path::new(&record.project_root).join(relative)
    };
    if !is_path_inside(&record.project_root, &candidate) {
        return None;
    }
    if !is_file(candidate.to_string_lossy().as_ref()) || !wallpaper_is_safe_mime(&candidate) {
        return None;
    }
    Some(candidate)
}

#[derive(Debug, PartialEq, Eq)]
enum WallpaperByteRange {
    /// 没有 Range 头，或格式不认识：照 JS 行为整文件 200。
    Ignored,
    /// 语法合法但语义无效：416。
    Invalid,
    Valid(u64, u64),
}

/// JS `Number(...)` 的近似：非数字/溢出按 `u64::MAX`（最终都会落进 `start >= size`
/// 的无效分支，等价于 JS 里的大数）。
fn wallpaper_parse_number(value: &str) -> u64 {
    value.parse::<u64>().unwrap_or(u64::MAX)
}

/// 逐行照抄 JS `parseByteRange`（`desktop/wallpaper-engine-library.js` 568-584 行）。
fn parse_wallpaper_byte_range(header_value: &str, size: u64) -> WallpaperByteRange {
    let trimmed = header_value.trim();
    if trimmed.len() < 6 || !trimmed[..6].eq_ignore_ascii_case("bytes=") {
        return WallpaperByteRange::Ignored;
    }
    let rest = &trimmed[6..];
    let mut parts = rest.split('-');
    let start_raw = parts.next().unwrap_or("");
    let end_raw = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return WallpaperByteRange::Ignored;
    }
    if !start_raw.bytes().all(|byte| byte.is_ascii_digit())
        || !end_raw.bytes().all(|byte| byte.is_ascii_digit())
    {
        return WallpaperByteRange::Ignored;
    }
    let last = size.saturating_sub(1);
    if start_raw.is_empty() {
        if end_raw.is_empty() {
            return WallpaperByteRange::Invalid;
        }
        // `-suffix` 形式：从尾部取 suffix 字节。
        let start = size.saturating_sub(wallpaper_parse_number(end_raw));
        if size == 0 || start > last || start >= size {
            return WallpaperByteRange::Invalid;
        }
        return WallpaperByteRange::Valid(start, last);
    }
    let start = wallpaper_parse_number(start_raw);
    let end = if end_raw.is_empty() {
        last
    } else {
        wallpaper_parse_number(end_raw).min(last)
    };
    if size == 0 || start > end || start >= size {
        return WallpaperByteRange::Invalid;
    }
    WallpaperByteRange::Valid(start, end)
}

fn wallpaper_error_response(
    status: StatusCode,
    body: &'static [u8],
    allow: Option<&'static str>,
) -> Response<Cow<'static, [u8]>> {
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CONTENT_LENGTH, body.len().to_string())
        .header("X-Content-Type-Options", "nosniff");
    if let Some(allow) = allow {
        builder = builder.header(header::ALLOW, allow);
    }
    builder
        .body(Cow::Borrowed(body))
        .unwrap_or_else(|_| Response::new(Cow::Owned(Vec::new())))
}

fn wallpaper_not_found_response() -> Response<Cow<'static, [u8]>> {
    wallpaper_error_response(
        StatusCode::NOT_FOUND,
        WALLPAPER_PROTOCOL_NOT_FOUND_BODY,
        None,
    )
}

fn wallpaper_invalid_range_response(size: u64) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(StatusCode::RANGE_NOT_SATISFIABLE)
        .header(header::CONTENT_RANGE, format!("bytes */{size}"))
        .header(header::CONTENT_LENGTH, "0")
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .body(Cow::Owned(Vec::new()))
        .unwrap_or_else(|_| Response::new(Cow::Owned(Vec::new())))
}

fn wallpaper_file_response(
    request: &Request<Vec<u8>>,
    path: &Path,
    file: &mut fs::File,
    size: u64,
) -> Response<Cow<'static, [u8]>> {
    let head = request.method().as_str().eq_ignore_ascii_case("HEAD");
    let range = match request
        .headers()
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
    {
        Some(value) => parse_wallpaper_byte_range(value, size),
        None => WallpaperByteRange::Ignored,
    };
    let (status, start, end, content_range) = match range {
        WallpaperByteRange::Invalid => return wallpaper_invalid_range_response(size),
        WallpaperByteRange::Ignored => {
            let end = size.saturating_sub(1);
            (StatusCode::OK, 0, end, None)
        }
        WallpaperByteRange::Valid(start, end) => (
            StatusCode::PARTIAL_CONTENT,
            start,
            end,
            Some(format!("bytes {start}-{end}/{size}")),
        ),
    };
    let length = if size == 0 { 0 } else { end - start + 1 };
    let body = if head || length == 0 {
        Vec::new()
    } else {
        if file.seek(SeekFrom::Start(start)).is_err() {
            return wallpaper_not_found_response();
        }
        let mut buffer = Vec::with_capacity(length as usize);
        if file.by_ref().take(length).read_to_end(&mut buffer).is_err()
            || buffer.len() as u64 != length
        {
            return wallpaper_not_found_response();
        }
        buffer
    };
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, wallpaper_mime(path))
        .header(header::CONTENT_LENGTH, length.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, WALLPAPER_PROTOCOL_CACHE_CONTROL)
        .header("Cross-Origin-Resource-Policy", "cross-origin")
        .header("X-Content-Type-Options", "nosniff");
    if let Some(content_range) = content_range {
        builder = builder.header(header::CONTENT_RANGE, content_range);
    }
    builder
        .body(Cow::Owned(body))
        .unwrap_or_else(|_| Response::new(Cow::Owned(Vec::new())))
}

/// 协议实现本体。`resolve` 负责把（已语法解析的）目标解析成磁盘路径 ——
/// 生产路径查全局快照，单测直接注入构造好的 `LibraryBook`。
fn protocol_response(
    request: &Request<Vec<u8>>,
    resolve: impl FnOnce(&WallpaperTarget) -> Option<PathBuf>,
) -> Response<Cow<'static, [u8]>> {
    let method = request.method().as_str();
    if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") {
        return wallpaper_error_response(
            StatusCode::METHOD_NOT_ALLOWED,
            WALLPAPER_PROTOCOL_METHOD_NOT_ALLOWED_BODY,
            Some("GET, HEAD"),
        );
    }
    let Some(target) = parse_wallpaper_target(request.uri()) else {
        return wallpaper_not_found_response();
    };
    let Some(path) = resolve(&target) else {
        return wallpaper_not_found_response();
    };
    let Ok(mut file) = fs::File::open(&path) else {
        return wallpaper_not_found_response();
    };
    let Ok(size) = file.metadata().map(|metadata| metadata.len()) else {
        return wallpaper_not_found_response();
    };
    wallpaper_file_response(request, &path, &mut file, size)
}

/// 单测用入口：直接注入快照，避开全局缓存与并行测试互踩。
#[cfg(test)]
fn protocol_response_for_book(
    request: &Request<Vec<u8>>,
    book: &LibraryBook,
) -> Response<Cow<'static, [u8]>> {
    protocol_response(request, |target| {
        resolve_media(&target.id, &target.kind, &target.token, book)
    })
}

/// 生产入口（main.rs 在 `tauri::Builder` 上注册后转发进来）。
///
/// 只有当全局缓存里**完全没有快照**时才触发一次扫描，且沿用 `ensure_snapshot(false)`
/// 的缓存/配置逻辑；已有快照时直接用，避免重扫换掉 `mediaToken`。
pub(crate) fn wallpaper_protocol_response(
    request: &Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    protocol_response(request, |target| {
        {
            let store = lock_library();
            if let Some(book) = store.snapshot.as_ref() {
                return resolve_media(&target.id, &target.kind, &target.token, book);
            }
        }
        let _ = ensure_snapshot(false);
        let store = lock_library();
        store
            .snapshot
            .as_ref()
            .and_then(|book| resolve_media(&target.id, &target.kind, &target.token, book))
    })
}

/// 「上一张壁纸」缓存：把上次成功启动的原生目标存进软件缓存目录
/// （`<data>/cache/wallpaper-engine/last-wallpaper.json`）。下次启动/恢复时优先读它：
/// 命中且源文件指纹没变就直接返回，跳过库扫描和属性分析；用户更新了壁纸工程（manifest /
/// 场景包 / 视频 的修改时间或大小变了）时自动失效，回退到正常扫描。
/// Last-wallpaper cache: the native target of the last successfully started wallpaper lives in
/// the app cache. A restore can reuse it without rescanning the library; any change to the
/// project's manifest / scene package / media invalidates it automatically.
const LAST_WALLPAPER_CACHE_VERSION: u32 = 1;

fn last_wallpaper_cache_path() -> PathBuf {
    crate::storage::data_root_or_temp()
        .join("cache")
        .join("wallpaper-engine")
        .join("last-wallpaper.json")
}

/// 源文件指纹：manifest / 场景包 / 视频的修改时间与大小（FNV-1a 混合）。
fn cached_source_fingerprint(target: &Value) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for key in ["projectFile", "scenePackage", "media"] {
        let path = value_str(target, key);
        if path.is_empty() {
            continue;
        }
        let (modified, len) = fs::metadata(&path)
            .map(|meta| {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|duration| duration.as_nanos() as u64)
                    .unwrap_or(0);
                (modified, meta.len())
            })
            .unwrap_or((0, 0));
        hash ^= modified;
        hash = hash.wrapping_mul(0x100_0000_01b3);
        hash ^= len;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn cached_target_is_usable(target: &Value) -> bool {
    let id = value_str(target, "id");
    if !is_opaque_id(&id) {
        return false;
    }
    match target.get("nativeKind").and_then(Value::as_str) {
        Some("scene") => {
            let scene_package = value_str(target, "scenePackage");
            !scene_package.is_empty() && !validate_scene_package(&scene_package).is_empty()
        }
        Some("video") => {
            let media = value_str(target, "media");
            !media.is_empty() && Path::new(&media).is_file()
        }
        _ => false,
    }
}

fn read_last_wallpaper_target_at(cache_path: &Path, id: &str) -> Option<Value> {
    let bytes = fs::read(cache_path).ok()?;
    let cache: Value = serde_json::from_slice(&bytes).ok()?;
    if cache.get("version").and_then(Value::as_u64) != Some(LAST_WALLPAPER_CACHE_VERSION as u64)
        || cache.get("id").and_then(Value::as_str) != Some(id)
    {
        return None;
    }
    let target = cache.get("target")?.clone();
    if value_str(&target, "id") != id || !cached_target_is_usable(&target) {
        return None;
    }
    if cache.get("fingerprint").and_then(Value::as_u64) != Some(cached_source_fingerprint(&target))
    {
        return None;
    }
    Some(target)
}

fn write_last_wallpaper_cache_at(cache_path: &Path, id: &str, target: &Value) -> bool {
    if value_str(target, "id") != id || !cached_target_is_usable(target) {
        return false;
    }
    if let Some(parent) = cache_path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let body = json!({
        "version": LAST_WALLPAPER_CACHE_VERSION,
        "id": id,
        "fingerprint": cached_source_fingerprint(target),
        "savedAt": now_ms_u64(),
        "target": target,
    });
    let Ok(text) = serde_json::to_vec_pretty(&body) else {
        return false;
    };
    let tmp_path = cache_path.with_extension("json.tmp");
    if fs::write(&tmp_path, &text).is_err() {
        return false;
    }
    if fs::rename(&tmp_path, cache_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return false;
    }
    true
}

fn read_last_wallpaper_target(id: &str) -> Option<Value> {
    read_last_wallpaper_target_at(&last_wallpaper_cache_path(), id)
}

fn write_last_wallpaper_cache(id: &str, target: &Value) {
    let saved = write_last_wallpaper_cache_at(&last_wallpaper_cache_path(), id, target);
    crate::log_app(
        "wpe-last-wallpaper",
        mineradio_log::Fields::new()
            .str("event", "cache-write")
            .str("id", id.to_string())
            .str("kind", value_str(target, "nativeKind"))
            .num("saved", if saved { 1 } else { 0 }),
    );
}

/// JS `getNativeSceneTarget`：详情 + 场景包/视频目标（原生启动路径使用）。
fn native_scene_target(id: &str) -> Result<Value, String> {
    if !is_opaque_id(id) {
        return Err("WALLPAPER_SCENE_ID_INVALID".to_string());
    }
    if let Some(cached) = read_last_wallpaper_target(id) {
        crate::log_app(
            "wpe-last-wallpaper",
            mineradio_log::Fields::new()
                .str("event", "cache-hit")
                .str("id", id.to_string())
                .str("kind", value_str(&cached, "nativeKind")),
        );
        return Ok(cached);
    }
    let record = find_record(id).ok_or_else(|| "WALLPAPER_SCENE_NOT_FOUND".to_string())?;
    let manifest = read_project_manifest(&record.project_root)
        .ok_or_else(|| "WALLPAPER_SCENE_MANIFEST_INVALID".to_string())?;
    let declared = manifest
        .value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let analysis = analyze_scene_properties(&manifest.value);
    if record.scene_package.is_empty() {
        if declared == "video" {
            if record.media.is_empty() {
                return Err("WALLPAPER_SCENE_PACKAGE_INVALID".to_string());
            }
            return Ok(json!({
                "id": id,
                "nativeKind": "video",
                "projectFile": manifest.file,
                "scenePackage": "",
                "media": record.media,
                "properties": analysis.properties,
                "propertyCount": analysis.property_count,
                "audioPropertyCount": analysis.audio_count,
                "mutedAudioPropertyCount": analysis.muted_count,
            }));
        }
        return Err("WALLPAPER_SCENE_PACKAGE_INVALID".to_string());
    }
    let validated = validate_scene_package(&record.scene_package);
    if validated.is_empty() {
        return Err("WALLPAPER_SCENE_PACKAGE_INVALID".to_string());
    }
    if declared != "scene" {
        return Err("WALLPAPER_SCENE_MANIFEST_INVALID".to_string());
    }
    Ok(json!({
        "id": id,
        "nativeKind": "scene",
        "projectFile": manifest.file,
        "scenePackage": validated,
        "properties": analysis.properties,
        "propertyCount": analysis.property_count,
        "audioPropertyCount": analysis.audio_count,
        "mutedAudioPropertyCount": analysis.muted_count,
    }))
}

// ---------------------------------------------------------------------------
// 手动导入
// ---------------------------------------------------------------------------

fn api_error(message: &str) -> String {
    message.to_string()
}

fn truncate_tail<T>(items: &mut Vec<T>, limit: usize) {
    if items.len() > limit {
        let excess = items.len() - limit;
        items.drain(0..excess);
    }
}

fn add_manual_root(path: &str) -> Result<Value, String> {
    let root = normalize_absolute_path(path);
    if root.is_empty() || !is_directory(&root) {
        return Err(api_error("请选择存在的 Wallpaper Engine 项目目录"));
    }
    if manual_project_directories(&root).is_empty() {
        return Err(api_error("所选目录中没有识别到 project.json"));
    }
    {
        let mut store = lock_library();
        let duplicate = store
            .config
            .manual_roots
            .iter()
            .any(|existing| path_key(existing) == path_key(&root));
        if !duplicate {
            store.config.manual_roots.push(root);
            truncate_tail(&mut store.config.manual_roots, MAX_MANUAL_ROOTS);
            save_library_config(&library_config_path(), &store.config);
            store.snapshot = None;
        }
    }
    Ok(list_projects_json(true))
}

fn add_manual_project_file(path: &str) -> Result<Value, String> {
    let file = normalize_absolute_path(path);
    if file.is_empty() || !is_file(&file) {
        return Err(api_error("请选择存在的 Wallpaper Engine 项目文件"));
    }
    if file_name(&file).eq_ignore_ascii_case("project.json") {
        return add_manual_root(&parent_dir(&file));
    }
    if !is_scene_package_path(&file) {
        return Err(api_error(
            "请选择 project.json 或 Wallpaper Engine 场景包（.pkg/.pak）",
        ));
    }
    if validate_scene_package(&file).is_empty() {
        return Err(api_error(
            "所选文件不是有效的 Wallpaper Engine PKGV 场景包；普通游戏或 Chromium .pak 无法运行",
        ));
    }
    let root = normalize_absolute_path(&parent_dir(&file));
    let Some(manifest) = read_project_manifest(&root) else {
        return Err(api_error("场景包同目录缺少有效的 Scene project.json"));
    };
    let declared = manifest
        .value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if declared != "scene" {
        return Err(api_error("场景包同目录缺少有效的 Scene project.json"));
    }
    {
        let mut store = lock_library();
        let mut changed = false;
        let root_duplicate = store
            .config
            .manual_roots
            .iter()
            .any(|existing| path_key(existing) == path_key(&root));
        if !root_duplicate {
            store.config.manual_roots.push(root);
            truncate_tail(&mut store.config.manual_roots, MAX_MANUAL_ROOTS);
            changed = true;
        }
        let file_duplicate = store
            .config
            .manual_files
            .iter()
            .any(|existing| path_key(existing) == path_key(&file));
        if !file_duplicate {
            store.config.manual_files.push(file);
            truncate_tail(&mut store.config.manual_files, MAX_MANUAL_FILES);
            changed = true;
        }
        if changed {
            save_library_config(&library_config_path(), &store.config);
            store.snapshot = None;
        }
    }
    Ok(list_projects_json(true))
}

fn remove_manual_root(root_id: &str) -> Value {
    {
        let mut store = lock_library();
        let mut removed_keys: Vec<String> = Vec::new();
        store.config.manual_roots.retain(|root| {
            if opaque_id(root) == root_id {
                removed_keys.push(path_key(root));
                false
            } else {
                true
            }
        });
        if !removed_keys.is_empty() {
            store.config.manual_files.retain(|file| {
                let key = path_key(file);
                !removed_keys
                    .iter()
                    .any(|root_key| key == *root_key || key.starts_with(&format!("{root_key}\\")))
            });
            save_library_config(&library_config_path(), &store.config);
            store.snapshot = None;
        }
    }
    list_projects_json(false)
}

// ---------------------------------------------------------------------------
// 运行时：可执行文件发现 / 探测 / 启动器 / 找窗 / 嵌入
// ---------------------------------------------------------------------------

fn runtime_arch() -> &'static str {
    if std::env::consts::ARCH == "x86_64" {
        "x64"
    } else {
        "ia32"
    }
}

fn candidate_engine_executables(libraries: &[String]) -> Vec<String> {
    let names: &[&str] = if runtime_arch() == "x64" {
        &["wallpaper64.exe", "wallpaper32.exe"]
    } else {
        &["wallpaper32.exe", "wallpaper64.exe"]
    };
    let mut out = Vec::new();
    for library in libraries {
        for name in names {
            out.push(format!(
                "{library}\\steamapps\\common\\wallpaper_engine\\{name}"
            ));
        }
    }
    out
}

/// 偏差：JS 会用 PowerShell `Get-AuthenticodeSignature` 校验签名；这里直接认为存在的 exe 可用
/// （等价于 JS 在签名校验器不可用时的 `WALLPAPER_ENGINE_SIGNATURE_INVALID` 之外的宽松分支）。
fn discover_engine_executable() -> Result<String, String> {
    let libraries = discover_steam_libraries();
    for candidate in candidate_engine_executables(&libraries) {
        if is_file(&candidate) {
            return Ok(candidate);
        }
    }
    Err("WALLPAPER_ENGINE_NOT_INSTALLED".to_string())
}

fn runtime_probe_json() -> Value {
    match discover_engine_executable() {
        Ok(executable) => json!({
            "ok": true,
            "available": true,
            "executable": file_name(&executable),
        }),
        Err(reason) => json!({ "ok": true, "available": false, "reason": reason }),
    }
}

fn spawn_control(executable: &str, args: &[String]) -> Result<(), String> {
    let mut command = hidden_command(executable);
    append_control_args(&mut command, args);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .spawn()
        .map(|_child| ())
        .map_err(|error| format!("WALLPAPER_ENGINE_LAUNCH_FAILED: {}", error))
}

fn open_control_args(
    location_title: &str,
    launch_file: &str,
    width: i64,
    height: i64,
    x: i64,
    y: i64,
) -> Vec<String> {
    vec![
        "-control".to_string(),
        "openWallpaper".to_string(),
        "-file".to_string(),
        launch_file.to_string(),
        "-playInWindow".to_string(),
        location_title.to_string(),
        "-width".to_string(),
        width.to_string(),
        "-height".to_string(),
        height.to_string(),
        "-x".to_string(),
        x.to_string(),
        "-y".to_string(),
        y.to_string(),
        "-borderless".to_string(),
    ]
}

fn close_control_args(location_title: &str) -> Vec<String> {
    vec![
        "-control".to_string(),
        "closeWallpaper".to_string(),
        "-location".to_string(),
        location_title.to_string(),
    ]
}

// ---------------------------------------------------------------------------
// 静音：Electron 用 WE 的 `applyProperties` 接口（`ENGINE_MUTE_VIA_INTERFACE = true`），
// 把场景属性分析里标成 `autoMuted` 的音频属性（volume → 0）一次性写回去，并在场景重建后
// 定时重发。这里逐字复刻这条链路；不再走「复制 project.json / 改 scene.pkg」的旧路径，
// 也不碰 Windows 音频会话（WASAPI 进程族静音会误伤同进程的桌面 WPE 壁纸）。
// ---------------------------------------------------------------------------

/// 一条静音属性下发命令：`wallpaper64.exe -control applyProperties -properties "RAW~({...})~END" -location <title>`。
fn apply_properties_args(location_title: &str, properties: &Value) -> Vec<String> {
    let payload = serde_json::to_string(properties).unwrap_or_else(|_| "{}".to_string());
    vec![
        "-control".to_string(),
        "applyProperties".to_string(),
        "-properties".to_string(),
        format!("RAW~({payload})~END"),
        "-location".to_string(),
        location_title.to_string(),
    ]
}

/// `quoteWindowsArgument` 的 Rust 版：不含空白/引号原样输出；否则双引号包裹，引号前的反斜杠
/// 加倍、末尾反斜杠加倍。与 Electron `quoteWindowsArgument` 等价。
fn quote_windows_argument(value: &str) -> String {
    if !value.is_empty() && !value.chars().any(|ch| ch.is_whitespace() || ch == '"') {
        return value.to_string();
    }
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    let mut backslashes = 0usize;
    for ch in value.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..backslashes * 2 + 1 {
                    quoted.push('\\');
                }
                quoted.push('"');
                backslashes = 0;
            }
            other => {
                for _ in 0..backslashes {
                    quoted.push('\\');
                }
                quoted.push(other);
                backslashes = 0;
            }
        }
    }
    for _ in 0..backslashes * 2 {
        quoted.push('\\');
    }
    quoted.push('"');
    quoted
}

/// 找到 `-properties` 后面的 `RAW~({...})~END` 所在下标。WE 的 CLI 自己解析这串裸文本；
/// 如果按普通参数转义，JSON 里的引号会变成 `\"`，WE 解析失败后静默忽略（exit 0）—— 这正是
/// 用户配置/静音属性曾「命令成功但画面没变」的根因。对应 Electron `wallpaperRawPropertiesIndex`。
fn wallpaper_raw_properties_index(args: &[String]) -> Option<usize> {
    let option_index = args.iter().position(|arg| arg == "-properties")?;
    let raw_index = option_index + 1;
    let raw = args.get(raw_index)?;
    if !raw.starts_with("RAW~(") || !raw.ends_with(")~END") {
        return None;
    }
    if raw.contains('\0') || raw.contains('\r') || raw.contains('\n') {
        return None;
    }
    let inner = &raw[5..raw.len() - 5];
    match serde_json::from_str::<Value>(inner) {
        Ok(value) if value.is_object() => Some(raw_index),
        _ => None,
    }
}

/// 按 Electron `verbatimWallpaperControlArguments` 的方式给 `Command` 挂参数：
/// 普通参数用 `quote_windows_argument`，`RAW~(...)~END` 原样透传（不转义引号）。
#[cfg(windows)]
fn append_control_args(command: &mut Command, args: &[String]) {
    use std::os::windows::process::CommandExt;
    let raw_index = wallpaper_raw_properties_index(args);
    for (index, argument) in args.iter().enumerate() {
        if Some(index) == raw_index {
            command.raw_arg(argument);
        } else {
            command.raw_arg(quote_windows_argument(argument));
        }
    }
}

#[cfg(not(windows))]
fn append_control_args(command: &mut Command, args: &[String]) {
    command.args(args);
}

/// 从项目 manifest 重新分析静音属性：volume 恒为 0，其余取每个 `autoMuted` 属性的
/// `muteValue`（bool 属性填 true、slider 填最小值、combo 填 off/mute 选项…）。
fn mute_properties_for_id(id: &str) -> Value {
    let Some(record) = find_record(id) else {
        return mute_properties_from_manifest(&json!({}));
    };
    let Some(manifest) = read_project_manifest(&record.project_root) else {
        return mute_properties_from_manifest(&json!({}));
    };
    mute_properties_from_manifest(&manifest.value)
}

/// 从项目 manifest 重新分析「重新允许出声」时的属性：与静音表覆盖同一组 `autoMuted`
/// 属性，但取静音值之外的有效值（优先 manifest 原值；原值恰好是静音值时取 max/另一个
/// option；bool 取反）。这样应用关闭静音后，之前被 mute 的 `muteaudio`、音量、
/// combo 都会被真正还原，而不是只把 volume 抬回来。
fn unmuted_properties_for_id(id: &str) -> Value {
    let Some(record) = find_record(id) else {
        return unmuted_properties_from_manifest(&json!({}));
    };
    let Some(manifest) = read_project_manifest(&record.project_root) else {
        return unmuted_properties_from_manifest(&json!({}));
    };
    unmuted_properties_from_manifest(&manifest.value)
}

fn unmuted_properties_from_manifest(manifest: &Value) -> Value {
    let mut map = serde_json::Map::new();
    let analysis = analyze_scene_properties(manifest);
    for descriptor in &analysis.properties {
        let auto_muted = descriptor
            .get("autoMuted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !auto_muted {
            continue;
        }
        let Some(key) = descriptor.get("key").and_then(Value::as_str) else {
            continue;
        };
        let value = if key.eq_ignore_ascii_case("volume") {
            let original = descriptor
                .get("value")
                .and_then(Value::as_f64)
                .filter(|value| *value > 0.0);
            let maximum = descriptor
                .get("max")
                .and_then(Value::as_f64)
                .filter(|value| *value > 0.0);
            json!(original.or(maximum).unwrap_or(100.0))
        } else {
            let Some(value) = unmuted_property_value(descriptor) else {
                continue;
            };
            value
        };
        map.insert(key.to_string(), value);
    }
    map.entry("volume".to_string())
        .or_insert_with(|| json!(100));
    Value::Object(map)
}

fn unmuted_property_value(descriptor: &Value) -> Option<Value> {
    let mute = descriptor.get("muteValue")?;
    let original = descriptor.get("value").cloned().unwrap_or(Value::Null);
    let kind = descriptor.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "bool" || mute.is_boolean() {
        return mute.as_bool().map(|muted| json!(!muted));
    }
    if kind == "combo" {
        if original != Value::Null && &original != mute {
            return Some(original);
        }
        let options = descriptor.get("options").and_then(Value::as_array)?;
        return options
            .iter()
            .filter_map(|option| option.get("value"))
            .find(|value| *value != mute && !value.is_null())
            .cloned();
    }
    if kind == "slider" || kind == "number" || mute.is_number() {
        // JSON 会把 manifest 的 -60 解析成整数、把 min 解析成 -60.0；按数值比较，
        // 否则原值与静音值在数值上相同仍会被误判为「可用的原值」。
        if original.is_number() && original.as_f64() != mute.as_f64() {
            return Some(original);
        }
        let minimum = descriptor.get("min").and_then(Value::as_f64);
        let maximum = descriptor.get("max").and_then(Value::as_f64);
        for candidate in [maximum, minimum].into_iter().flatten() {
            if mute.as_f64() != Some(candidate) {
                return Some(json!(candidate));
            }
        }
        return None;
    }
    if !original.is_null() && &original != mute {
        return Some(original);
    }
    None
}

/// 从项目 manifest 构建静音属性表（纯函数，方便单测）。
fn mute_properties_from_manifest(manifest: &Value) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("volume".to_string(), json!(0));
    let analysis = analyze_scene_properties(manifest);
    for descriptor in &analysis.properties {
        let auto_muted = descriptor
            .get("autoMuted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !auto_muted {
            continue;
        }
        let Some(key) = descriptor.get("key").and_then(Value::as_str) else {
            continue;
        };
        if key.eq_ignore_ascii_case("volume") {
            continue;
        }
        let Some(value) = descriptor.get("muteValue") else {
            continue;
        };
        map.insert(key.to_string(), value.clone());
    }
    Value::Object(map)
}

fn session_is_current(session_id: &str) -> bool {
    lock_state()
        .session
        .as_ref()
        .map(|session| session.session_id == session_id)
        .unwrap_or(false)
}

fn audio_mute_target(session_id: &str) -> Option<(bool, u64)> {
    let state = lock_state();
    let session = state.session.as_ref()?;
    if session.session_id != session_id {
        return None;
    }
    Some((session.audio_mute_enabled, session.audio_mute_revision))
}

fn mark_audio_applied(session_id: &str, properties: &Value, muted: bool, revision: u64) -> bool {
    let mut state = lock_state();
    let Some(session) = state.session.as_mut() else {
        return false;
    };
    if session.session_id != session_id || session.audio_mute_revision != revision {
        return false;
    }
    session.audio_muted = muted;
    session.audio_mute_command_count = session.audio_mute_command_count.saturating_add(1);
    session.mute_payload_key = properties.to_string();
    true
}

/// 起一个后台线程下发当前会话的音频属性：等待/应用期间持续读 `audio_mute_enabled` 与
/// `audio_mute_revision`，用户切换「静音壁纸」后立即改用另一套属性下发。
///
/// 静音是默认行为：首次失败按短间隔重试到成功；成功后仍按 Electron 的
/// `MUTE_REASSERT_DELAYS_MS` 密集重申，再以 `MUTE_REASSERT_STEADY_INTERVAL` 常驻补发，
/// 覆盖 WE 场景重建/切模式把属性重置回默认的情况。允许出声时同样重申 unmute 属性，
/// 否则 WE 重建场景后可能又被默认静音。
fn start_audio_mute_worker(
    session_id: String,
    location_title: String,
    executable: String,
    mute_properties: Value,
    unmute_properties: Value,
) {
    let _ = std::thread::Builder::new()
        .name("mineradio-wpe-mute".to_string())
        .spawn(move || {
            let mut active_revision: Option<u64> = None;
            let mut retry_index = 0usize;
            let mut reassert_index = 0usize;
            let mut committed = false;
            let mut next_attempt = Instant::now();
            loop {
                if !session_is_current(&session_id) {
                    return;
                }
                let Some((desired_muted, revision)) = audio_mute_target(&session_id) else {
                    return;
                };
                if active_revision != Some(revision) {
                    active_revision = Some(revision);
                    retry_index = 0;
                    reassert_index = 0;
                    committed = false;
                    next_attempt = Instant::now();
                }
                let now = Instant::now();
                if now < next_attempt {
                    let remaining = next_attempt
                        .duration_since(now)
                        .min(Duration::from_millis(20));
                    std::thread::sleep(remaining);
                    continue;
                }
                let properties = if desired_muted {
                    &mute_properties
                } else {
                    &unmute_properties
                };
                let args = apply_properties_args(&location_title, properties);
                let applied = spawn_control_wait(&executable, &args, Duration::from_millis(2500));
                if !session_is_current(&session_id) {
                    return;
                }
                let still_same_revision =
                    audio_mute_target(&session_id).map(|(_, value)| value) == Some(revision);
                if applied && mark_audio_applied(&session_id, properties, desired_muted, revision) {
                    if !still_same_revision {
                        // 命令执行期间用户又切了开关：不要用旧结果覆盖新期望，立即重发。
                        next_attempt = Instant::now();
                        continue;
                    }
                    committed = true;
                    retry_index = 0;
                    let delay = if reassert_index < MUTE_REASSERT_DELAYS_MS.len() {
                        let delay = MUTE_REASSERT_DELAYS_MS[reassert_index];
                        reassert_index += 1;
                        Duration::from_millis(delay)
                    } else {
                        MUTE_REASSERT_STEADY_INTERVAL
                    };
                    next_attempt = Instant::now() + delay;
                } else {
                    next_attempt = if committed {
                        Instant::now() + Duration::from_millis(500)
                    } else {
                        let delay = MUTE_RETRY_DELAYS_MS
                            .get(retry_index)
                            .copied()
                            .unwrap_or(2200)
                            .max(80);
                        retry_index = retry_index.saturating_add(1);
                        Instant::now() + Duration::from_millis(delay)
                    };
                }
            }
        });
}

/// 跑一次 WE 控制命令并等它退出（applyProperties 是独立控制进程，退出即命令结束）。
/// 超时就杀掉控制进程；返回是否以 0 退出。
fn spawn_control_wait(executable: &str, args: &[String], timeout: Duration) -> bool {
    let mut command = hidden_command(executable);
    append_control_args(&mut command, args);
    let spawn = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = spawn else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {}
            Err(_) => return false,
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

// ---------------------------------------------------------------------------
// 关窗 / 切换清理：先等 WE 自己收窗，超时才强杀 wallpaper64.exe。
// ---------------------------------------------------------------------------

fn find_scene_window(title: &str) -> Option<isize> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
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
    (search.found != 0).then_some(search.found)
}

fn wait_for_scene_window_gone(title: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if find_scene_window(title).is_none() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

/// 只对 Wallpaper Engine 的进程做兜底终止（按窗口归属判断，绝不误杀其它进程）。
fn kill_engine_window_process(child_raw: isize) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    if child_raw == 0 {
        return;
    }
    let hwnd = HWND(child_raw as *mut core::ffi::c_void);
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return;
    }
    let image = process_image_name(pid).to_ascii_lowercase();
    if !image.ends_with("wallpaper64.exe") && !image.ends_with("wallpaper32.exe") {
        return;
    }
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(handle, 1);
            let _ = CloseHandle(handle);
        }
    }
}

/// 完整关闭一个会话：销毁合成层 → 解嵌（仅旧路径）→ closeWallpaper → 等窗消失 →
/// 还活着就强杀。`start_native_scene` 在开新壁纸前必须调它，否则旧壁纸会留在桌面上。
fn close_scene_session_and_wait(session: &Session) {
    // 捕获渲染会话先停：停掉抓帧/推流线程并关闭本地端口（不阻塞后续关窗流程）。
    let capture = session
        .capture
        .lock()
        .ok()
        .and_then(|mut guard| guard.take());
    if let Some(mut capture) = capture {
        capture.stop();
    }
    if let Some(surface) = session.surface.as_ref() {
        surface.destroy();
    }
    if session.child_hwnd != 0 && session.embedded {
        unembed_scene_window(session.child_hwnd);
    }
    if let Ok(executable) = discover_engine_executable() {
        let _ = spawn_control(&executable, &close_control_args(&session.location_title));
    }
    if session.child_hwnd != 0
        && !wait_for_scene_window_gone(&session.location_title, ENGINE_CLOSE_WAIT)
    {
        kill_engine_window_process(session.child_hwnd);
        let _ = wait_for_scene_window_gone(&session.location_title, ENGINE_KILL_WAIT);
    }
}

/// 开新壁纸前先把当前会话清干净（含旧进程/旧窗口/旧合成层）。
fn stop_previous_session() {
    let previous = lock_state().session.take();
    if let Some(session) = previous {
        close_scene_session_and_wait(&session);
    }
}

// ---------------------------------------------------------------------------
// 启动清扫：上次进程崩溃/被强杀时，WE 场景窗口可能还留在桌面上。
// ---------------------------------------------------------------------------

/// WE 场景窗口标题前缀（`start_native_scene` 里用 `Mineradio Wallpaper <sessionId>`）。
pub const SCENE_TITLE_PREFIX: &str = "Mineradio Wallpaper ";

/// 一次启动最多清扫的旧窗口数（防止异常场景下无限循环）。
const STALE_SWEEP_MAX: usize = 8;

/// 单个旧窗口的 `closeWallpaper` 等待上限。
const STALE_SWEEP_WAIT: Duration = Duration::from_millis(1500);

/// 标题是否是本应用的 WE 场景窗口。
pub fn is_scene_window_title(text: &str) -> bool {
    text.starts_with(SCENE_TITLE_PREFIX)
        && text[SCENE_TITLE_PREFIX.len()..]
            .chars()
            .any(|ch| ch.is_ascii_hexdigit())
}

struct StaleSweep {
    titles: Vec<String>,
}

unsafe extern "system" fn enum_stale_scene_proc(
    hwnd: HWND,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::core::BOOL {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    };
    let sweep = &mut *(lparam.0 as *mut StaleSweep);
    if sweep.titles.len() >= STALE_SWEEP_MAX {
        return windows::core::BOOL(0);
    }
    if !IsWindowVisible(hwnd).as_bool() {
        return windows::core::BOOL(1);
    }
    let mut buffer = [0u16; 512];
    let length = GetWindowTextW(hwnd, &mut buffer);
    if length <= 0 {
        return windows::core::BOOL(1);
    }
    let text = String::from_utf16_lossy(&buffer[..length as usize]);
    if !is_scene_window_title(&text) {
        return windows::core::BOOL(1);
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let image = process_image_name(pid).to_ascii_lowercase();
    if !image.ends_with("wallpaper64.exe") && !image.ends_with("wallpaper32.exe") {
        return windows::core::BOOL(1);
    }
    if sweep.titles.iter().all(|title| title != &text) {
        sweep.titles.push(text);
    }
    windows::core::BOOL(1)
}

/// 当前仍存在的旧场景窗口标题（去重）。
fn stale_scene_titles() -> Vec<String> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    let mut sweep = StaleSweep { titles: Vec::new() };
    unsafe {
        let _ = EnumWindows(
            Some(enum_stale_scene_proc),
            LPARAM(&mut sweep as *mut StaleSweep as isize),
        );
    }
    sweep.titles
}

/// 启动时清理上一次没关干净的壁纸会话：逐个 `closeWallpaper`，仍残留的按窗口归属强杀。
/// 幂等、可重复调用；找不到引擎或没有旧窗口时直接返回。
pub fn sweep_stale_scenes() {
    let titles = stale_scene_titles();
    if titles.is_empty() {
        return;
    }
    crate::log_app(
        "wpe-sweep-start",
        mineradio_log::Fields::new().str("titles", titles.join("|")),
    );
    if let Ok(executable) = discover_engine_executable() {
        for title in &titles {
            let closed =
                spawn_control_wait(&executable, &close_control_args(title), STALE_SWEEP_WAIT);
            crate::log_app(
                "wpe-sweep-close",
                mineradio_log::Fields::new()
                    .str("title", title)
                    .bool("closed", closed),
            );
        }
    }
    for title in stale_scene_titles() {
        if let Some(hwnd) = find_scene_window(&title) {
            kill_engine_window_process(hwnd);
            crate::log_app(
                "wpe-sweep-kill",
                mineradio_log::Fields::new().str("title", &title),
            );
        }
    }
    crate::log_app(
        "wpe-sweep-done",
        mineradio_log::Fields::new().num("remaining", stale_scene_titles().len() as i64),
    );
}

// ---------------------------------------------------------------------------
// 会话状态 / 壁纸模式状态
// ---------------------------------------------------------------------------

fn session_json(session: &Session) -> Value {
    // 合成层的真实状态：surface 存在且 ready 才算「DWM 表面可用」。
    let surface_snapshot = session
        .surface
        .as_ref()
        .filter(|surface| surface.is_ready())
        .map(|surface| surface.info());
    let surface_ready = surface_snapshot.is_some();
    let surface_active = surface_ready && session.dwm_active;
    let surface_window_id = surface_snapshot.as_ref().map(|info| info.hwnd).unwrap_or(0);
    let surface_rect = surface_snapshot.as_ref().map(|info| {
        json!({
            "x": info.left,
            "y": info.top,
            "width": info.width,
            "height": info.height,
        })
    });
    let surface_destination = surface_snapshot.as_ref().map(|info| {
        let (left, top, right, bottom) = info.destination;
        json!({ "left": left, "top": top, "right": right, "bottom": bottom })
    });
    let register_result = surface_snapshot
        .as_ref()
        .map(|info| info.register_result.clone())
        .unwrap_or_default();
    let last_error = surface_snapshot
        .as_ref()
        .map(|info| info.last_error.clone())
        .unwrap_or_default();
    let follow_ticks = surface_snapshot
        .as_ref()
        .map(|info| info.follow_ticks)
        .unwrap_or(0);
    let helper_pid = if surface_ready {
        std::process::id() as i64
    } else {
        0
    };
    // 注：整对象一次 `json!` 展开会触发宏递归上限（128），这里先拼基础字段，其余用索引补。
    let capture_stream_url = session
        .capture
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|capture| capture.stream_url.clone()));
    let capture_mode = if capture_stream_url.is_some() {
        "capture-worker"
    } else {
        "dwm-thumbnail"
    };
    let capture_stats = session
        .capture
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|capture| capture.stats()));
    let mut value = json!({
        "ok": true,
        "active": true,
        "id": session.id,
        "sessionId": session.session_id,
        "sourceId": session.source_id,
        "width": session.width,
        "height": session.height,
        "fps": session.fps,
        "embeddedBackend": true,
        "captureMode": capture_mode,
        "sourceWindowEmbedded": session.embedded,
        "sourceWindowAligned": session.aligned,
        "sourceWindowRounded": session.rounded,
        "sourceWindowParked": false,
        "sourceWindowVisibleWidth": session.width,
        "sourceWindowVisibleHeight": session.height,
        "dwmSurfaceActive": surface_active,
        "dwmSurfaceReady": surface_ready,
        "dwmSurfaceHelperPid": helper_pid,
        "dwmSurfaceWindowId": surface_window_id,
    });
    value["sourceWindowRect"] = surface_rect.clone().unwrap_or(Value::Null);
    value["hostWindowRect"] = surface_rect.unwrap_or(Value::Null);
    value["sourceWindowParkingRect"] = Value::Null;
    value["dwmDesktopIconLayering"] = json!(false);
    value["dwmSurfaceHwnd"] = json!(surface_window_id);
    value["dwmSurfaceRegisterResult"] = json!(register_result);
    value["dwmSurfaceLastError"] = json!(last_error);
    value["captureStats"] = match capture_stats {
        Some(stats) => json!({
            "framesPublished": stats.frames_published,
            "framesSkipped": stats.frames_skipped,
            "clientConnections": stats.client_connections,
            "framesSent": stats.frames_sent,
            "lastWidth": stats.last_width,
            "lastHeight": stats.last_height,
            "lastJpegBytes": stats.last_jpeg_bytes,
            "lastGrabUs": stats.last_grab_us,
            "lastEncodeUs": stats.last_encode_us,
        }),
        None => Value::Null,
    };
    value["dwmSurfaceFollowTicks"] = json!(follow_ticks);
    value["dwmSurfaceDestination"] = surface_destination.unwrap_or(Value::Null);
    value["captureStreamUrl"] = json!(capture_stream_url.clone().unwrap_or_default());
    value["dwmVisualOpacity"] = json!(session.visual.opacity);
    value["dwmVisualPositionX"] = json!(session.visual.position_x);
    value["dwmVisualPositionY"] = json!(session.visual.position_y);
    value["dwmVisualScale"] = json!(session.visual.scale);
    value["dwmGlassSurfaceReady"] = json!(session.glass_ready);
    value["dwmGlassSurfaceActive"] = json!(session.glass_active);
    value["dwmGlassSurfaceWindowId"] = json!(0);
    value["dwmGlassSurfaceSampleMode"] = json!("single-dwm-svg-sampler");
    value["dwmGlassSurfaceGeometry"] = Value::Null;
    value["audioMuted"] = json!(session.audio_muted);
    value["audioPropertySuppressed"] = json!(session.audio_muted);
    value["audioMuteEnabled"] = json!(session.audio_mute_enabled);
    value["audioMuteCommandCount"] = json!(session.audio_mute_command_count);
    value["userPropertyCount"] = json!(session.user_properties.len());
    value["silentStageApplied"] = json!(false);
    value["stagedAudioPropertyCount"] = json!(0);
    value["sceneAudioPatched"] = json!(false);
    value["patchedSceneAudioObjectCount"] = json!(0);
    value["cornerRadius"] = json!(session.corner_radius);
    value
}

fn runtime_status_json() -> Value {
    let state = lock_state();
    match state.session.as_ref() {
        Some(session) => session_json(session),
        None => json!({ "ok": true, "active": false, "id": "", "sessionId": "", "sourceId": "" }),
    }
}

fn wallpaper_mode_status_json(phase: &str) -> Value {
    let state = lock_state();
    let enabled = state.wallpaper_mode_enabled;
    let pinned = state.desktop_mode_pinned;
    // 注：整对象用 json! 一次展开会触发宏递归上限（128），这里分两段拼。
    let mut status = json!({
        "supported": pinned,
        "enabled": enabled,
        "active": pinned,
        "embedded": false,
        "coexisting": false,
        "interactive": false,
        "nativeStateKnown": true,
        "busy": false,
        "attaching": false,
        "phase": phase,
    });
    status["generation"] = json!(0);
    status["windowId"] = json!(0);
    status["nativeWindowId"] = json!(0);
    status["parentWindowId"] = json!(0);
    status["parentClassName"] = json!("WebviewWindow");
    status["displayId"] = json!(0);
    status["bounds"] = Value::Null;
    status["physicalBounds"] = Value::Null;
    status["workArea"] = Value::Null;
    status["safeInsets"] = Value::Null;
    status["desktopViewWindowId"] = json!(0);
    status["desktopListWindowId"] = json!(0);
    status["iconLayerMode"] = json!(if pinned { "native" } else { "disabled" });
    status["overlayMode"] = json!(if pinned { "native" } else { "disabled" });
    status["iconShieldWindowId"] = json!(0);
    status["iconShapeActive"] = json!(false);
    status["iconCount"] = json!(if pinned {
        mineradio_native::desktop::icon_count()
    } else {
        0
    });
    status["iconShapeRectCount"] = json!(0);
    status["iconShapeError"] = json!("");
    status["iconLayerRestoreUnconfirmed"] = json!(false);
    status["softwareInteractionLocked"] = json!(false);
    status["iconInteractionLocked"] = json!(false);
    status["iconInteractionLockError"] = json!("");
    status["softwareInteractionLockError"] = json!("");
    status["desktopIconsVisible"] = json!(if pinned {
        mineradio_native::desktop::icons_visible()
    } else {
        true
    });
    status["ignoreMouseEvents"] = json!(false);
    status["pointerRoute"] = json!("none");
    status["iconRevealRects"] = json!([]);
    status["lastError"] = json!("WALLPAPER_PLATFORM_UNSUPPORTED");
    status["reason"] = json!("unsupported");
    status["recoveryTrayAvailable"] = json!(false);
    status["escapeShortcutRegistered"] = json!(false);
    status["backdrop"] = json!({ "kind": "system-desktop", "weOwnsBackground": false });
    status
}

fn clear_session(session_id: &str) -> Option<Session> {
    let mut state = lock_state();
    let matches = state
        .session
        .as_ref()
        .map(|session| session.session_id == session_id || session_id.is_empty())
        .unwrap_or(false);
    if matches {
        state.session.take()
    } else {
        None
    }
}

fn close_scene_session(session: &Session) {
    // 先拆合成层（注销缩略图 + 销毁 surface），再让 WE 自己收窗，等不到就强杀。
    close_scene_session_and_wait(session);
}

/// 进程退出兜底：销毁合成层并解嵌（不拉起 `wallpaper64.exe -control closeWallpaper`，
/// 退出路径只做本地清理，避免关停时再起子进程）。幂等。
pub fn shutdown_surface() {
    let session = lock_state().session.take();
    if let Some(session) = session {
        // 退出路径同样要走完整关窗（有界等待 + 强杀兜底）：只投递 closeWallpaper 就退出进程
        // 会让 WE 窗口留在桌面上（用户可复现「点了关闭，壁纸还挂在屏幕上」）。
        close_scene_session_and_wait(&session);
    }
}

fn start_native_scene(payload: &Value, host_hwnd: isize) -> Value {
    let id = value_str(payload, "id");
    let capture_render = payload
        .get("captureRender")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // 默认静音；DIY 卡片里的「静音壁纸」关闭时，本次启动的壁纸从第一帧起就允许出声。
    let mute_audio = payload
        .get("muteAudio")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let native = match native_scene_target(&id) {
        Ok(target) => target,
        Err(error) => return json!({ "ok": false, "error": error, "sessionId": "" }),
    };
    let executable = match discover_engine_executable() {
        Ok(executable) => executable,
        Err(error) => return json!({ "ok": false, "error": error, "sessionId": "" }),
    };
    // 用户在 Wallpaper Engine 界面里调过的属性保存在引擎目录的 config.json 里，命令行启动
    // 不会读它们；这里按项目 manifest 的属性描述符过滤后，随静音属性一起下发。读取失败只
    // 影响观感，不阻断启动（与 Electron 版 `_loadUserProperties` 一致）。
    let descriptors = native
        .get("properties")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let user_props = mineradio_native::wpe_user_props::load_scene_user_properties(
        &executable,
        &value_str(&native, "scenePackage"),
        &value_str(&native, "projectFile"),
        &descriptors,
    );
    crate::log_app(
        "wpe-user-properties",
        mineradio_log::Fields::new()
            .str("for", id.clone())
            .str("configFile", user_props.config_file.clone())
            .str("matchedPath", user_props.matched_path.clone())
            .str("monitor", user_props.monitor.clone())
            .str("user", user_props.user.clone())
            .num("saved", user_props.saved_count as i64)
            .num("applied", user_props.properties.len() as i64)
            .opt_str("error", user_props.error.clone()),
    );
    let session_id = random_hex(SESSION_ID_HEX_CHARS / 2);
    let location_title = format!("Mineradio Wallpaper {session_id}");

    // 合成层按物理像素对齐：宿主 `GetWindowRect` 既是 surface 的矩形，也是 WE 场景窗口
    // 应该待的矩形（Electron 版 C# helper 的 `FollowHost` 也是这么做的；主窗无边框，
    // 所以窗口矩形 == 客户区矩形，不需要 DIP→物理换算）。
    let host_rect = wpe_surface::window_rect(host_hwnd);
    let fallback_width = number_field(payload, "width")
        .unwrap_or(1920.0)
        .clamp(640.0, 7680.0)
        .round() as i64;
    let fallback_height = number_field(payload, "height")
        .unwrap_or(1080.0)
        .clamp(360.0, 4320.0)
        .round() as i64;
    let (width, height) = match host_rect {
        Some(rect) => (rect.width() as i64, rect.height() as i64),
        None => (fallback_width, fallback_height),
    };
    // 引擎窗口先建在虚拟桌面外：`openWallpaper` 返回时窗口已经可见，而对齐/停泊要等
    // 合成层线程接管，中间会闪一下「软件上方多出来的窗口界面」（用户可复现）。
    // DWM 缩略图不要求源窗口在屏幕内，离屏创建后再停泊，视觉上就没有这一段。
    let (x, y) = (OFFSCREEN_LAUNCH_POSITION, OFFSCREEN_LAUNCH_POSITION);
    // fps：JS 传运行期捕获帧率（vsync→刷新率，固定档 45/60/75/90/120）；0/缺省回落 60。
    // 存进会话供状态与抓帧上限共用；抓帧实际吞吐由本地 PrintWindow 决定（见下）。
    let requested_fps = number_field(payload, "fps").unwrap_or(0.0);
    let fps = if requested_fps > 0.0 {
        requested_fps.clamp(24.0, 240.0).round() as i64
    } else {
        60
    };
    let launch_file = if native.get("nativeKind").and_then(Value::as_str) == Some("video") {
        value_str(&native, "projectFile")
    } else {
        value_str(&native, "scenePackage")
    };
    if launch_file.is_empty() {
        return json!({
            "ok": false,
            "error": "WALLPAPER_SCENE_PACKAGE_INVALID",
            "sessionId": "",
        });
    }
    // 开新壁纸前先把旧会话清干净：旧 WE 进程/旧场景窗口/旧 DWM 合成层都必须回收，
    // 否则切壁纸会留下一张「软件窗口后面的旧壁纸」（用户可复现的老问题）。
    stop_previous_session();
    let session = Session {
        id: id.clone(),
        session_id: session_id.clone(),
        source_id: id.clone(),
        host_hwnd,
        width,
        height,
        fps,
        location_title: location_title.clone(),
        child_hwnd: 0,
        embedded: false,
        aligned: false,
        rounded: false,
        capture_ready: false,
        dwm_active: false,
        glass_ready: false,
        glass_active: false,
        audio_muted: false,
        audio_mute_command_count: 0,
        audio_mute_enabled: mute_audio,
        audio_mute_revision: 0,
        mute_payload_key: String::new(),
        user_properties: user_props.properties.clone(),
        corner_radius: 0,
        visual: VisualState::default(),
        pointer: None,
        surface: None,
        capture: Arc::new(Mutex::new(None)),
    };
    {
        let mut state = lock_state();
        state.session = Some(session.clone());
    }
    let args = open_control_args(&location_title, &launch_file, width, height, x, y);
    if let Err(error) = spawn_control(&executable, &args) {
        clear_session(&session_id);
        return json!({ "ok": false, "error": error, "sessionId": session_id });
    }
    // 引擎首次开窗会忽略 -x/-y/尺寸（实测落在 0,0 且比请求大一圈），在合成层接管之前
    // 会先出现在宿主窗口上方——用户看到的就是「切换壁纸瞬间闪出一个窗口界面」。
    // 开窗命令发出后立刻用 5ms 轮询把新窗口停泊到虚拟桌面外，抢在它第一次可见前挪走。
    {
        let guard_session = session_id.clone();
        let guard_title = location_title.clone();
        let _ = std::thread::Builder::new()
            .name("mineradio-wpe-pre-park".to_string())
            .spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(8);
                while Instant::now() < deadline {
                    if !session_is_current(&guard_session) {
                        return;
                    }
                    if let Some(raw) = find_scene_window(&guard_title) {
                        // 抢在第一次可见前就把源窗口从任务栏摘掉，避免任务栏闪出一个壁纸图标。
                        let _ = wpe_surface::hide_source_window_from_taskbar(raw);
                        let _ = wpe_surface::park_source_window(raw);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
    }
    let Some(child_hwnd) = wait_for_scene_window(&location_title, ENGINE_WINDOW_TIMEOUT) else {
        close_scene_session(&session);
        clear_session(&session_id);
        return json!({
            "ok": false,
            "error": "WALLPAPER_ENGINE_SCENE_WINDOW_TIMEOUT",
            "errorStage": "wait-window",
            "sessionId": session_id,
        });
    };
    // 源窗口是 wallpaper64.exe 的顶层弹出窗，引擎不设 `WS_EX_TOOLWINDOW` 时任务栏会多出
    // 一个「Mineradio Wallpaper …」图标；pre-park 已提前设过一次，这里兜底（窗口刚出现或
    // 引擎重建时样式可能被重置）。只改 exstyle，不动几何/z-order/可见性。
    let _ = wpe_surface::hide_source_window_from_taskbar(child_hwnd);

    // 主路径：DWM 缩略图合成层。**不是** `SetParent` —— WE 场景窗口保持顶层、移到宿主矩形，
    // 再压到 surface 底下；surface 插在宿主后面，用 `DwmRegisterThumbnail` 把 WE 画面铺上去。
    // 层级（自底向上）：WE 场景窗口 → surface（缩略图 + 绿色色键透明）→ Tauri 主窗口。
    match WpeSurface::create(host_hwnd, child_hwnd) {
        Ok(surface) => {
            // 圆角裁切：半径跟应用外壳一致（窗口最大化/全屏/整桌模式时归零）。
            let (wallpaper_mode, desktop_mode_pinned) = {
                let state = lock_state();
                (state.wallpaper_mode_enabled, state.desktop_mode_pinned)
            };
            let radius = host_corner_radius(host_hwnd, wallpaper_mode, desktop_mode_pinned);
            surface.set_corner_radius(radius);
            // DWM 模式：源窗口跟宿主跟随（1:1 缩略图）；捕获模式：源窗口离屏但按宿主
            // 尺寸重排（抓帧保持原生分辨率）。
            surface.set_park_source(capture_render);
            let mut ready_session = session;
            ready_session.child_hwnd = child_hwnd;
            ready_session.embedded = false;
            ready_session.aligned = true;
            ready_session.rounded = radius > 0;
            ready_session.corner_radius = radius;
            ready_session.capture_ready = true;
            ready_session.dwm_active = true;
            ready_session.surface = Some(Arc::new(surface));
            {
                let mut state = lock_state();
                state.session = Some(ready_session.clone());
            }
            // 捕获渲染（capture-worker）：页面自己用 MJPEG 呈现壁纸，隐藏 DWM 合成层。
            // 抓帧必须成功，否则按 Electron 语义报 `WALLPAPER_CAPTURE_WORKER_FAILED`，
            // 渲染端会 `fallbackWallpaperEngineCaptureRender` 重试（不带 captureRender）。
            if capture_render {
                // 捕获渲染默认抓帧上限=会话 fps（不再恒 40），自动按目标帧率开 1~3 个抓帧线程；
                // `MINERADIO_WPE_CAPTURE_WORKERS` 仅供本地诊断覆盖线程数（0=自动）。
                let grab_workers = std::env::var("MINERADIO_WPE_CAPTURE_WORKERS")
                    .ok()
                    .and_then(|value| value.trim().parse::<u32>().ok())
                    .unwrap_or(0);
                let capture_options = CaptureOptions {
                    fps: fps.clamp(15, 240) as u32,
                    quality: 70,
                    print_flags: DEFAULT_PRINT_FLAGS,
                    grab_workers,
                };
                match CaptureSession::start_with_options(child_hwnd, capture_options) {
                    Ok(capture) => {
                        if let Ok(mut slot) = ready_session.capture.lock() {
                            *slot = Some(capture);
                        }
                        if let Some(surface) = ready_session.surface.as_ref() {
                            surface.set_visible(false);
                        }
                        ready_session.dwm_active = false;
                        {
                            let mut state = lock_state();
                            state.session = Some(ready_session.clone());
                        }
                    }
                    Err(error) => {
                        close_scene_session(&ready_session);
                        clear_session(&session_id);
                        return json!({
                            "ok": false,
                            "error": "WALLPAPER_CAPTURE_WORKER_FAILED",
                            "errorDetail": error,
                            "errorStage": "capture-worker",
                            "sessionId": session_id,
                        });
                    }
                }
            }
            // 默认静音：所有引擎壁纸启动后立刻把音频属性压成静音（Electron 的默认行为）。
            // 用户属性先放、音频覆盖表后放：同名键（尤其 volume）永远以覆盖表为准。
            // 关闭「静音壁纸」时改下发 unmute 表，它覆盖的是同一组自动静音属性。
            let mute_map = mute_properties_for_id(&id);
            let mute_map = mute_map.as_object().cloned().unwrap_or_default();
            let merged_properties = mineradio_native::wpe_user_props::build_scene_property_payload(
                &mute_map,
                &ready_session.user_properties,
            );
            let unmute_map = unmuted_properties_for_id(&id);
            let unmute_map = unmute_map.as_object().cloned().unwrap_or_default();
            let merged_unmuted_properties =
                mineradio_native::wpe_user_props::build_scene_property_payload(
                    &unmute_map,
                    &ready_session.user_properties,
                );
            start_audio_mute_worker(
                session_id.clone(),
                location_title.clone(),
                executable.clone(),
                merged_properties,
                merged_unmuted_properties,
            );
            // 成功拉起之后才记「上一张壁纸」：失败/被回滚的启动不会污染缓存。
            write_last_wallpaper_cache(&id, &native);
            let mut result = session_json(&ready_session);
            result["capturePrepared"] = json!(true);
            result["embedded"] = json!(false);
            result["sourceWindowEmbedded"] = json!(false);
            result
        }
        Err(error) => {
            let forced_legacy = std::env::var("MINERADIO_WPE_NATIVE_EMBED")
                .map(|value| value == "1")
                .unwrap_or(false);
            if forced_legacy && host_hwnd != 0 {
                // 调试逃生门：退回旧的 SetParent 嵌入（会遮住 WebView，仅供对比/验证）。
                if let Err(embed_error) = embed_scene_window(
                    child_hwnd,
                    host_hwnd,
                    x as i32,
                    y as i32,
                    width as i32,
                    height as i32,
                    0,
                ) {
                    let mut closing = session.clone();
                    closing.child_hwnd = child_hwnd;
                    close_scene_session(&closing);
                    clear_session(&session_id);
                    return json!({
                        "ok": false,
                        "error": embed_error,
                        "errorDetail": error,
                        "errorStage": "embed-window",
                        "sessionId": session_id,
                    });
                }
                let mut legacy_session = session;
                legacy_session.child_hwnd = child_hwnd;
                legacy_session.embedded = true;
                legacy_session.aligned = true;
                legacy_session.capture_ready = false;
                legacy_session.dwm_active = false;
                {
                    let mut state = lock_state();
                    state.session = Some(legacy_session.clone());
                }
                write_last_wallpaper_cache(&id, &native);
                let mut result = session_json(&legacy_session);
                result["capturePrepared"] = json!(false);
                result["embedded"] = json!(true);
                return result;
            }
            // 合成层建不起来就把 WE 场景窗口收掉，并如实报告失败阶段；渲染端会回退封面图。
            let mut closing = session;
            closing.child_hwnd = child_hwnd;
            close_scene_session(&closing);
            clear_session(&session_id);
            json!({
                "ok": false,
                "error": "WALLPAPER_ENGINE_DWM_SURFACE_FAILED",
                "errorDetail": error,
                "errorStage": "dwm-surface",
                "sessionId": session_id,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// 文件选择框（IFileOpenDialog，STA；COM 每线程初始化，与 p3/files.rs 同款降级）
// ---------------------------------------------------------------------------

enum DialogOutcome {
    Picked(Vec<PathBuf>),
    Canceled,
    Failed(String),
}

fn com_error_text(error: &windows::core::Error) -> String {
    let message = error.message();
    if message.is_empty() {
        format!("COM_ERROR_0x{:08X}", error.code().0 as u32)
    } else {
        message
    }
}

fn is_cancelled(error: &windows::core::Error) -> bool {
    error.code().0 as u32 == ERR_CANCELLED_HRESULT
}

unsafe fn shell_item_path(item: &IShellItem) -> Result<PathBuf, String> {
    let wide_path = item
        .GetDisplayName(SIGDN_FILESYSPATH)
        .map_err(|error| com_error_text(&error))?;
    let text = wide_path.to_string().map_err(|error| error.to_string());
    CoTaskMemFree(Some(wide_path.as_ptr() as *const core::ffi::c_void));
    text.map(PathBuf::from)
}

fn pick_one_path(owner: Option<usize>, folder: bool, title: &str) -> DialogOutcome {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let initialized = init.0 == 0 || init.0 == S_FALSE;
        if !initialized && init.0 as u32 != RPC_E_CHANGED_MODE {
            return DialogOutcome::Failed(format!("COM_INIT_FAILED_0x{:08X}", init.0 as u32));
        }
        let owner_hwnd = owner.map(|raw| HWND(raw as *mut core::ffi::c_void));
        let outcome = (|| {
            let dialog: IFileOpenDialog = match CoCreateInstance(
                &FileOpenDialog,
                None::<&windows::core::IUnknown>,
                CLSCTX_INPROC_SERVER,
            ) {
                Ok(dialog) => dialog,
                Err(error) => return DialogOutcome::Failed(com_error_text(&error)),
            };
            let file_dialog: &IFileDialog = (&dialog).into();
            let _ = file_dialog.SetTitle(&HSTRING::from(title));
            let options = if folder {
                FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR
            } else {
                FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR
            };
            let _ = file_dialog.SetOptions(options);
            let modal: &IModalWindow = (&dialog).into();
            match modal.Show(owner_hwnd) {
                Ok(()) => match file_dialog.GetResult() {
                    Ok(item) => match shell_item_path(&item) {
                        Ok(path) => DialogOutcome::Picked(vec![path]),
                        Err(error) => DialogOutcome::Failed(error),
                    },
                    Err(error) => DialogOutcome::Failed(com_error_text(&error)),
                },
                Err(error) if is_cancelled(&error) => DialogOutcome::Canceled,
                Err(error) => DialogOutcome::Failed(com_error_text(&error)),
            }
        })();
        if initialized {
            CoUninitialize();
        }
        outcome
    }
}

fn owner_raw(window: &tauri::WebviewWindow) -> Option<usize> {
    window.hwnd().ok().map(|handle| handle.0 as usize)
}

// ---------------------------------------------------------------------------
// 纯逻辑小函数（命令与单测共用）
// ---------------------------------------------------------------------------

fn pointer_units(x: f64, y: f64) -> (u32, u32) {
    let clamp = |value: f64| -> u32 {
        let rounded = value.round();
        let bounded = rounded.clamp(0.0, 65535.0);
        bounded as u32
    };
    (clamp(x), clamp(y))
}

fn clamp_visual(opacity: f64, position_x: f64, position_y: f64, scale: f64) -> VisualState {
    VisualState {
        opacity: opacity.clamp(0.15, 1.0),
        position_x: position_x.clamp(-0.5, 0.5),
        position_y: position_y.clamp(-0.5, 0.5),
        scale: scale.clamp(1.0, 1.6),
    }
}

fn shell_open(target: &str) -> bool {
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> isize;
    }
    let operation = wide("open");
    let file = wide(target);
    let result = unsafe {
        ShellExecuteW(
            0,
            operation.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    result > 32
}

fn open_external_details(payload: &Value) -> Value {
    let id = value_str(payload, "id");
    let details = project_details_json(&id);
    if details.get("ok").and_then(Value::as_bool) != Some(true) {
        return details;
    }
    let workshop_id = value_str(&details, "workshopId");
    if !is_workshop_id(&workshop_id) {
        return json!({ "ok": false, "error": "WALLPAPER_ENGINE_WORKSHOP_DETAILS_UNAVAILABLE" });
    }
    let target = if value_str(payload, "target") == "workshop" {
        "workshop"
    } else {
        "we"
    };
    let mut reveal_error = String::new();
    if target == "we" {
        match discover_engine_executable() {
            Ok(executable) => {
                let args = vec![
                    "-control".to_string(),
                    "revealWallpaper".to_string(),
                    "-id".to_string(),
                    workshop_id.clone(),
                ];
                if spawn_control(&executable, &args).is_ok() {
                    return json!({
                        "ok": true,
                        "opened": "wallpaper-engine",
                        "workshopId": workshop_id,
                    });
                }
                reveal_error = "WALLPAPER_ENGINE_REVEAL_FAILED".to_string();
            }
            Err(reason) => reveal_error = reason,
        }
    }
    let steam_uri = format!("steam://url/CommunityFilePage/{workshop_id}");
    if shell_open(&steam_uri) {
        return json!({
            "ok": true,
            "opened": "steam-workshop",
            "workshopId": workshop_id,
            "fallback": target == "we",
            "revealError": reveal_error,
        });
    }
    let web_url = format!("https://steamcommunity.com/sharedfiles/filedetails/?id={workshop_id}");
    if shell_open(&web_url) {
        return json!({
            "ok": true,
            "opened": "web-workshop",
            "workshopId": workshop_id,
            "fallback": target == "we",
            "revealError": reveal_error,
        });
    }
    json!({ "ok": false, "error": "WALLPAPER_ENGINE_OPEN_PROJECT_DETAILS_FAILED" })
}

async fn run_blocking_value<F>(work: F) -> Value
where
    F: FnOnce() -> Value + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(value) => value,
        Err(error) => json!({
            "ok": false,
            "error": "WALLPAPER_ENGINE_TASK_FAILED",
            "errorDetail": error.to_string(),
        }),
    }
}

fn choose_directory_json(owner: Option<usize>) -> Value {
    match pick_one_path(owner, true, "选择 Wallpaper Engine 项目目录") {
        DialogOutcome::Picked(paths) => {
            let Some(path) = paths.first() else {
                return json!({ "ok": true, "canceled": true });
            };
            match add_manual_root(&path.to_string_lossy()) {
                Ok(mut listed) => {
                    listed["canceled"] = json!(false);
                    listed
                }
                Err(error) => json!({
                    "ok": false,
                    "canceled": false,
                    "projects": [],
                    "count": 0,
                    "error": error,
                }),
            }
        }
        DialogOutcome::Canceled => json!({ "ok": true, "canceled": true }),
        DialogOutcome::Failed(error) => json!({
            "ok": false,
            "canceled": false,
            "projects": [],
            "count": 0,
            "error": error,
        }),
    }
}

fn choose_project_file_json(owner: Option<usize>) -> Value {
    match pick_one_path(owner, false, "选择 Wallpaper Engine 项目文件 / 场景包") {
        DialogOutcome::Picked(paths) => {
            let Some(path) = paths.first() else {
                return json!({ "ok": true, "canceled": true });
            };
            match add_manual_project_file(&path.to_string_lossy()) {
                Ok(mut listed) => {
                    listed["canceled"] = json!(false);
                    listed
                }
                Err(error) => json!({
                    "ok": false,
                    "canceled": false,
                    "projects": [],
                    "count": 0,
                    "error": error,
                }),
            }
        }
        DialogOutcome::Canceled => json!({ "ok": true, "canceled": true }),
        DialogOutcome::Failed(error) => json!({
            "ok": false,
            "canceled": false,
            "projects": [],
            "count": 0,
            "error": error,
        }),
    }
}

// ---------------------------------------------------------------------------
// Tauri 命令（channel 见 bridge/commands_p3_wpe.js）
// ---------------------------------------------------------------------------

/// channel: mineradio-wallpaper-engine-list（preload: listWallpaperEngineProjects）
#[tauri::command]
pub async fn wpe_list(payload: Option<Value>) -> Value {
    run_blocking_value(move || {
        let force = payload
            .as_ref()
            .and_then(|value| value.get("force"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        list_projects_json(force)
    })
    .await
}

/// channel: mineradio-wallpaper-engine-project-details（preload: getWallpaperEngineProjectDetails）
#[tauri::command]
pub async fn wpe_project_details(id: String) -> Value {
    run_blocking_value(move || project_details_json(&id)).await
}

/// channel: mineradio-wallpaper-engine-open-project-details（preload: openWallpaperEngineProjectDetails）
#[tauri::command]
pub async fn wpe_open_project_details(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    run_blocking_value(move || open_external_details(&payload)).await
}

/// channel: mineradio-wallpaper-engine-choose-directory（preload: chooseWallpaperEngineDirectory）
#[tauri::command]
pub async fn wpe_choose_directory(window: tauri::WebviewWindow) -> Value {
    let owner = owner_raw(&window);
    run_blocking_value(move || choose_directory_json(owner)).await
}

/// channel: mineradio-wallpaper-engine-choose-project-file（preload: chooseWallpaperEngineProjectFile）
#[tauri::command]
pub async fn wpe_choose_project_file(window: tauri::WebviewWindow) -> Value {
    let owner = owner_raw(&window);
    run_blocking_value(move || choose_project_file_json(owner)).await
}

/// channel: mineradio-wallpaper-engine-remove-directory（preload: removeWallpaperEngineDirectory）
#[tauri::command]
pub async fn wpe_remove_directory(root_id: String) -> Value {
    run_blocking_value(move || remove_manual_root(&root_id)).await
}

/// channel: mineradio-wallpaper-engine-runtime-status（preload: getWallpaperEngineRuntimeStatus）
#[tauri::command]
pub async fn wpe_runtime_status(payload: Option<Value>) -> Value {
    let _ = payload;
    run_blocking_value(|| {
        let probe = runtime_probe_json();
        let status = runtime_status_json();
        let mut result = probe;
        if let (Some(target), Some(source)) = (result.as_object_mut(), status.as_object()) {
            for (key, value) in source {
                target.insert(key.clone(), value.clone());
            }
        }
        result["pending"] = json!(false);
        result
    })
    .await
}

/// channel: mineradio-wallpaper-engine-warmup（preload: warmupWallpaperEngineRuntime）
#[tauri::command]
pub async fn wpe_warmup(window: tauri::WebviewWindow, payload: Option<Value>) -> Value {
    let _ = payload;
    if window.is_minimized().unwrap_or(false)
        || window.is_visible().map(|visible| !visible).unwrap_or(false)
    {
        return json!({ "ok": false, "error": "WALLPAPER_ENGINE_HOST_HIDDEN" });
    }
    run_blocking_value(|| match discover_engine_executable() {
        Ok(executable) => json!({
            "ok": true,
            "available": true,
            "executable": file_name(&executable),
            "warmed": false,
            "reason": "WALLPAPER_ENGINE_WARMUP_SKIPPED",
        }),
        Err(reason) => json!({ "ok": false, "error": reason }),
    })
    .await
}

/// channel: mineradio-wallpaper-engine-start-scene（preload: startWallpaperEngineScene）
#[tauri::command]
pub async fn wpe_start_scene(window: tauri::WebviewWindow, payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    if window.is_minimized().unwrap_or(false) || lock_state().desktop_backdrop_suspended {
        return json!({ "ok": false, "error": "WALLPAPER_ENGINE_HOST_SUSPENDED" });
    }
    let host_hwnd = window
        .hwnd()
        .ok()
        .map(|handle| handle.0 as isize)
        .unwrap_or(0);
    run_blocking_value(move || {
        let id = value_str(&payload, "id");
        if !is_opaque_id(&id) {
            return json!({ "ok": false, "error": "WALLPAPER_SCENE_ID_INVALID", "sessionId": "" });
        }
        if !capture_host_ready() {
            // 诚实降级：DWM 合成不可用（极少见）。渲染端拿到 ok:false 会清理会话并回退封面图。
            let native_kind = native_scene_target(&id)
                .ok()
                .and_then(|target| target.get("nativeKind").cloned())
                .unwrap_or(Value::Null);
            return json!({
                "ok": false,
                "error": "WALLPAPER_ENGINE_CAPTURE_UNAVAILABLE",
                "errorDetail": "DWM 合成不可用（DwmIsCompositionEnabled=false），Tauri 宿主无法创建缩略图合成层，原生壁纸窗口无法在不遮挡界面的前提下显示",
                "sessionId": "",
                "nativeKind": native_kind,
            });
        }
        start_native_scene(&payload, host_hwnd)
    })
    .await
}

/// channel: mineradio-wallpaper-engine-capture-result（preload: reportWallpaperEngineCaptureResult）
#[tauri::command]
pub async fn wpe_capture_result(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    let session_id = value_str(&payload, "sessionId");
    if !is_opaque_id(&session_id) {
        return json!({ "ok": false, "error": "WALLPAPER_ENGINE_SESSION_INVALID" });
    }
    let state = lock_state();
    let Some(session) = state.session.as_ref() else {
        return json!({
            "ok": false,
            "accepted": false,
            "captureReady": false,
            "error": "WALLPAPER_ENGINE_SESSION_NOT_FOUND",
        });
    };
    if session.session_id != session_id {
        return json!({
            "ok": false,
            "accepted": false,
            "captureReady": false,
            "error": "WALLPAPER_ENGINE_SESSION_NOT_FOUND",
        });
    }
    // 捕获渲染会话：不依赖 DWM surface 是否可见，直接 ACK（渲染端随后显示 MJPEG 流）。
    let capture_stream_url = session
        .capture
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|capture| capture.stream_url.clone()));
    if let Some(stream_url) = capture_stream_url {
        return json!({
            "ok": true,
            "matched": true,
            "accepted": true,
            "captureReady": true,
            "captureMode": "capture-worker",
            "captureStreamUrl": stream_url,
            "sessionId": &session.session_id,
            "dwmSurfaceReady": false,
            "dwmSurfaceActive": false,
        });
    }
    // 只有 surface 真的就绪才 ACK captureReady:true；渲染端据此决定显示还是回退封面图。
    match session
        .surface
        .as_ref()
        .filter(|surface| surface.is_ready())
    {
        Some(surface) => {
            let info = surface.info();
            json!({
                "ok": true,
                "matched": true,
                "accepted": true,
                "captureReady": true,
                "captureMode": "dwm-thumbnail",
                "sessionId": &session.session_id,
                "dwmSurfaceReady": true,
                "dwmSurfaceActive": session.dwm_active,
                "dwmSurfaceWindowId": info.hwnd,
                "dwmSurfaceHelperPid": std::process::id() as i64,
                "dwmSurfaceRegisterResult": info.register_result,
                "dwmSurfaceFollowTicks": info.follow_ticks,
            })
        }
        None => json!({
            "ok": false,
            "matched": true,
            "accepted": true,
            "captureReady": false,
            "error": "WALLPAPER_ENGINE_DWM_SURFACE_FAILED",
        }),
    }
}

/// channel: mineradio-wallpaper-engine-prepare-glass-capture（preload: prepareWallpaperEngineGlassCapture）
#[tauri::command]
pub async fn wpe_prepare_glass_capture(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    let session_id = value_str(&payload, "sessionId");
    if !is_opaque_id(&session_id) {
        return json!({ "ok": false, "error": "WALLPAPER_ENGINE_SESSION_INVALID" });
    }
    json!({
        "ok": false,
        "sessionId": session_id,
        "capturePrepared": false,
        "captureMode": "dwm-glass-svg-sampler",
        "error": "WALLPAPER_ENGINE_DWM_GLASS_SURFACE_UNAVAILABLE",
    })
}

/// channel: mineradio-wallpaper-engine-activate-dwm-surface（preload: activateWallpaperEngineDwmSurface）
#[tauri::command]
pub async fn wpe_activate_dwm_surface(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    let session_id = value_str(&payload, "sessionId");
    if !is_opaque_id(&session_id) {
        return json!({ "ok": false, "error": "WALLPAPER_ENGINE_SESSION_INVALID" });
    }
    let state = lock_state();
    let Some(session) = state.session.as_ref() else {
        return json!({
            "ok": false,
            "active": false,
            "captureMode": "dwm-thumbnail",
            "error": "WALLPAPER_ENGINE_SESSION_NOT_FOUND",
        });
    };
    if !session_id.is_empty() && session.session_id != session_id {
        return json!({
            "ok": false,
            "active": false,
            "captureMode": "dwm-thumbnail",
            "error": "WALLPAPER_ENGINE_SESSION_NOT_FOUND",
        });
    }
    // 捕获模式不显示 DWM 面：激活请求只回会话信息，避免把隐藏的合成层又显示出来。
    let capture_stream_url = session
        .capture
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|capture| capture.stream_url.clone()));
    if let Some(stream_url) = capture_stream_url {
        let sid = session.session_id.clone();
        drop(state);
        return json!({
            "ok": true,
            "active": true,
            "captureMode": "capture-worker",
            "captureStreamUrl": stream_url,
            "sessionId": sid,
            "dwmSurfaceActive": false,
            "dwmSurfaceReady": false,
        });
    }
    let Some(surface) = session
        .surface
        .as_ref()
        .filter(|surface| surface.is_ready())
        .cloned()
    else {
        return json!({
            "ok": false,
            "active": false,
            "captureMode": "dwm-thumbnail",
            "error": "WALLPAPER_ENGINE_DWM_SURFACE_FAILED",
        });
    };
    let sid = session.session_id.clone();
    drop(state);
    surface.set_visible(true);
    {
        let mut state = lock_state();
        if let Some(session) = state.session.as_mut() {
            session.dwm_active = true;
        }
    }
    let info = surface.info();
    json!({
        "ok": true,
        "active": true,
        "captureMode": "dwm-thumbnail",
        "sessionId": sid,
        "dwmSurfaceActive": true,
        "dwmSurfaceReady": true,
        "dwmSurfaceWindowId": info.hwnd,
        "dwmSurfaceHelperPid": std::process::id() as i64,
    })
}

/// channel: mineradio-wallpaper-engine-hide-dwm-surface（preload: hideWallpaperEngineDwmSurface，send）
#[tauri::command]
pub async fn wpe_hide_dwm_surface(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    let session_id = value_str(&payload, "sessionId");
    let surface = {
        let state = lock_state();
        state.session.as_ref().and_then(|session| {
            if session_id.is_empty() || session.session_id == session_id {
                session.surface.clone()
            } else {
                None
            }
        })
    };
    if let Some(surface) = surface.as_ref() {
        surface.set_visible(false);
    }
    let mut state = lock_state();
    if let Some(session) = state.session.as_mut() {
        if session_id.is_empty() || session.session_id == session_id {
            // 只收起画面，不销毁合成层：再次 activate 可以立刻恢复。
            session.dwm_active = false;
        }
    }
    Value::Null
}

/// channel: mineradio-wallpaper-engine-glass-surface（preload: updateWallpaperEngineGlassSurface，send）
#[tauri::command]
pub async fn wpe_glass_surface(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    let session_id = value_str(&payload, "sessionId");
    let active = payload
        .get("active")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut state = lock_state();
    if let Some(session) = state.session.as_mut() {
        if session_id.is_empty() || session.session_id == session_id {
            session.glass_active = active;
        }
    }
    Value::Null
}

/// channel: mineradio-wallpaper-engine-visual-settings（preload: updateWallpaperEngineVisualSettings，send）
#[tauri::command]
pub async fn wpe_visual_settings(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    let (Some(opacity), Some(position_x), Some(position_y), Some(scale)) = (
        number_field(&payload, "opacity"),
        number_field(&payload, "positionX"),
        number_field(&payload, "positionY"),
        number_field(&payload, "scale"),
    ) else {
        return Value::Null;
    };
    let visual = clamp_visual(opacity, position_x, position_y, scale);
    let surface_visual = Visual {
        opacity: visual.opacity,
        position_x: visual.position_x,
        position_y: visual.position_y,
        scale: visual.scale,
    };
    let surface = {
        let mut state = lock_state();
        let mut surface = None;
        if let Some(session) = state.session.as_mut() {
            session.visual = visual;
            surface = session.surface.clone();
        }
        surface
    };
    if let Some(surface) = surface {
        surface.update_visual(surface_visual);
    }
    Value::Null
}

/// channel: mineradio-wallpaper-engine-set-audio-muted（preload: setWallpaperEngineAudioMuted）
///
/// 按当前会话切换「静音壁纸」：只改期望值与 revision，后台 worker 会立即下发对应的
/// hide/show 音频属性；成功前 `audioMuted` 保持上一次实际确认的值。
#[tauri::command]
pub async fn wpe_set_audio_muted(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    let session_id = value_str(&payload, "sessionId");
    if !is_opaque_id(&session_id) {
        return json!({ "ok": false, "error": "WALLPAPER_ENGINE_SESSION_INVALID" });
    }
    let Some(muted) = payload.get("muted").and_then(Value::as_bool) else {
        return json!({
            "ok": false,
            "error": "WALLPAPER_ENGINE_AUDIO_MUTE_INVALID",
            "sessionId": session_id,
        });
    };
    let mut state = lock_state();
    let Some(session) = state.session.as_mut() else {
        return json!({
            "ok": false,
            "error": "WALLPAPER_ENGINE_SESSION_NOT_FOUND",
            "sessionId": session_id,
        });
    };
    if session.session_id != session_id {
        return json!({
            "ok": false,
            "error": "WALLPAPER_ENGINE_SESSION_NOT_FOUND",
            "sessionId": session_id,
        });
    }
    if session.audio_mute_enabled != muted {
        session.audio_mute_enabled = muted;
        session.audio_mute_revision = session.audio_mute_revision.saturating_add(1);
    }
    json!({
        "ok": true,
        "sessionId": session.session_id.clone(),
        "muted": session.audio_mute_enabled,
        "audioMuted": session.audio_muted,
        "audioMuteRevision": session.audio_mute_revision,
        "audioMuteCommandCount": session.audio_mute_command_count,
    })
}

/// channel: mineradio-wallpaper-engine-pointer-activity（preload: reportWallpaperEnginePointerActivity，send）
#[tauri::command]
pub async fn wpe_pointer_activity(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    let session_id = value_str(&payload, "sessionId");
    let (Some(x_unit), Some(y_unit)) = (
        number_field(&payload, "xUnit"),
        number_field(&payload, "yUnit"),
    ) else {
        return Value::Null;
    };
    let units = pointer_units(x_unit, y_unit);
    let mut state = lock_state();
    if let Some(session) = state.session.as_mut() {
        if session_id.is_empty() || session.session_id == session_id {
            session.pointer = Some(units);
        }
    }
    Value::Null
}

/// channel: mineradio-wallpaper-engine-stop-scene（preload: stopWallpaperEngineScene）
#[tauri::command]
pub async fn wpe_stop_scene(payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    let session_id = value_str(&payload, "sessionId");
    let stop_all =
        payload.get("all").and_then(Value::as_bool).unwrap_or(false) || session_id.is_empty();
    run_blocking_value(move || {
        if !stop_all && !is_opaque_id(&session_id) {
            return json!({
                "ok": false,
                "error": "WALLPAPER_ENGINE_SESSION_INVALID",
            });
        }
        let target = {
            let state = lock_state();
            state.session.as_ref().and_then(|session| {
                if stop_all || session.session_id == session_id {
                    Some(session.clone())
                } else {
                    None
                }
            })
        };
        let Some(session) = target else {
            let active = lock_state().session.is_some();
            return json!({
                "ok": true,
                "stopped": false,
                "active": active,
                "sessionId": session_id,
            });
        };
        close_scene_session(&session);
        clear_session(&session.session_id);
        json!({
            "ok": true,
            "stopped": true,
            "active": false,
            "sessionId": session.session_id,
        })
    })
    .await
}

/// 完整桌面模式接管背景前停掉应用内 WE 会话，并在整个桌面模式期间用挂起位阻止
/// 窗口尺寸变化等路径把它重新拉起。对应 Electron 的
/// `suspendWallpaperEngineForDesktopBackdrop`；退出时由
/// `clear_desktop_backdrop_suspension` 解除，渲染层随后按恢复后的尺寸重开会话。
pub(crate) async fn suspend_wallpaper_engine_for_desktop_backdrop() -> Result<bool, String> {
    let had_session = {
        let mut state = lock_state();
        state.desktop_backdrop_suspended = true;
        state.session.is_some()
    };
    if !had_session {
        return Ok(false);
    }
    let result = wpe_stop_scene(Some(json!({ "all": true }))).await;
    let active = lock_state().session.is_some();
    if result.get("ok").and_then(Value::as_bool) != Some(true) || active {
        let detail = result
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("WALLPAPER_ENGINE_SUSPEND_FAILED");
        crate::log_app(
            "wpe-desktop-backdrop",
            mineradio_log::Fields::new()
                .str("phase", "suspend-failed")
                .str("error", detail)
                .bool("active", active),
        );
        lock_state().desktop_backdrop_suspended = false;
        return Err("FULL_DESKTOP_WALLPAPER_ENGINE_SUSPEND_FAILED".to_string());
    }
    crate::log_app(
        "wpe-desktop-backdrop",
        mineradio_log::Fields::new().str("phase", "suspended"),
    );
    Ok(true)
}

/// 退出完整桌面模式后解除 WE 挂起，让渲染层可以按新的窗口尺寸重新拉起应用内会话。
pub(crate) fn clear_desktop_backdrop_suspension() {
    let mut state = lock_state();
    state.desktop_backdrop_suspended = false;
}

/// channel: mineradio-wallpaper-engine-host-bounds-changed（preload: onWallpaperEngineHostBoundsChanged，
/// 轮询命令；JS 侧首帧只建基线，之后按 revision/窗口状态 diff 出 prepare/hold/resident/restart）
#[tauri::command]
pub fn wpe_host_bounds(window: tauri::WebviewWindow) -> Value {
    // 顺便把「宿主圆角是否还成立」推给合成层：最大化/全屏/整桌模式切换、用户拖滑块
    // 都会改变它，而这条轮询本来就是前端检测窗口几何变化的既有通道。
    refresh_host_corner_radius();
    let position = window.outer_position().ok();
    let size = window.inner_size().ok();
    let minimized = window.is_minimized().unwrap_or(false);
    let mut state = lock_state();
    if let (Some(position), Some(size)) = (position, size) {
        let bounds = (
            position.x,
            position.y,
            size.width as i32,
            size.height as i32,
        );
        let changed = state.last_bounds != Some(bounds);
        let had_baseline = state.last_bounds.is_some();
        state.last_bounds = Some(bounds);
        if changed && had_baseline {
            state.bounds_revision += 1;
            let revision = state.bounds_revision;
            let session_id = state
                .session
                .as_ref()
                .map(|session| session.session_id.clone())
                .unwrap_or_default();
            return json!({
                "ok": true,
                "revision": revision,
                "payload": {
                    "phase": "restart",
                    "reason": "bounds-change",
                    "forceVisibleHost": true,
                    "sessionId": session_id,
                },
            });
        }
    }
    let was_minimized = state.minimized;
    state.minimized = Some(minimized);
    let session_id = state
        .session
        .as_ref()
        .map(|session| session.session_id.clone())
        .unwrap_or_default();
    if minimized && was_minimized != Some(true) {
        if session_id.is_empty() {
            return json!({ "ok": true, "payload": { "phase": "prepare", "reason": "minimize" } });
        }
        return json!({
            "ok": true,
            "payload": {
                "phase": "hold",
                "reason": "minimize",
                "sessionId": session_id,
                "forceVisibleHost": true,
            },
        });
    }
    if !minimized && was_minimized == Some(true) {
        return json!({
            "ok": true,
            "payload": {
                "phase": "resident",
                "reason": "restore",
                "sessionId": session_id,
                "forceVisibleHost": true,
            },
        });
    }
    json!({ "ok": true, "payload": null })
}

/// channel: mineradio-wallpaper-set-enabled（preload: setWallpaperMode）
///
/// 整桌模式已经整体搬到 `p3::desktop`（见 `commands_p3_desktop.js` 的覆写）：那里用
/// Explorer 图标层（ListView 背景色键透明）+ 主窗置底 + 崩溃恢复，而不是隐藏系统图标。
/// 这条命令只保留 `backdrop: "mineradio"` 的拒绝语义（Tauri 壳没有独立壁纸窗口），
/// 以及把 `backdrop: "desktop"` 转交给 `desktop_mode_set`（兼容老 shim 直接调的情况）。
#[tauri::command]
pub async fn wallpaper_mode_set(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    enabled: bool,
    payload: Option<Value>,
) -> Value {
    let payload = payload.unwrap_or(Value::Null);
    let backdrop = payload
        .get("backdrop")
        .and_then(Value::as_str)
        .unwrap_or("desktop");
    if backdrop == "mineradio" {
        return json!({
            "ok": false,
            "enabled": false,
            "error": "WALLPAPER_INAPP_BACKDROP_UNSUPPORTED",
            "status": wallpaper_mode_status_json("in-app-backdrop-unsupported"),
        });
    }
    crate::p3::desktop::desktop_mode_set(app, window, enabled, Some(payload)).await
}

/// channel: mineradio-wallpaper-update（preload: updateWallpaperMode）
#[tauri::command]
pub async fn wallpaper_mode_update(payload: Option<Value>) -> Value {
    let _ = payload;
    let status = wallpaper_mode_status_json("renderer-update");
    json!({
        "ok": true,
        "enabled": false,
        "interactive": false,
        "status": status,
    })
}

/// channel: mineradio-wallpaper-get-status（preload: getWallpaperModeStatus）
#[tauri::command]
pub async fn wallpaper_mode_status() -> Value {
    json!({
        "ok": true,
        "status": wallpaper_mode_status_json("renderer-query"),
    })
}

// ---------------------------------------------------------------------------
// 单测：纯逻辑（临时目录 / 固定字节，不启动进程、不碰真实注册表）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::HashMap;

    use serde_json::Map;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mineradio-wpe-{}-{}", name, random_hex(6)));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write file");
    }

    fn write_project_json(dir: &Path, value: &Value) {
        write_file(
            &dir.join("project.json"),
            serde_json::to_string(value).expect("serialize").as_bytes(),
        );
    }

    #[test]
    fn parse_library_folders_reads_new_and_old_formats() {
        let text = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"apps\"\n\t\t{\n\t\t}\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}\n";
        let paths = parse_library_folders(text);
        assert!(paths.contains(&"C:\\Program Files (x86)\\Steam".to_string()));
        assert!(paths.contains(&"D:\\SteamLibrary".to_string()));
        let old = "\"libraryfolders\"\n{\n\t\"0\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\"1\"\t\t\"E:\\\\Games\"\n}\n";
        let paths = parse_library_folders(old);
        assert!(paths.contains(&"C:\\Program Files (x86)\\Steam".to_string()));
        assert!(paths.contains(&"E:\\Games".to_string()));
    }

    #[test]
    fn parse_reg_value_line_handles_steam_executable() {
        let line = "    SteamExe    REG_SZ    D:\\Steam\\steam.exe";
        assert_eq!(
            parse_reg_value_line(line, "SteamExe").as_deref(),
            Some("D:\\Steam")
        );
        let line = "    InstallPath    REG_SZ    C:\\Program Files (x86)\\Steam";
        assert_eq!(
            parse_reg_value_line(line, "InstallPath").as_deref(),
            Some("C:\\Program Files (x86)\\Steam")
        );
        assert!(parse_reg_value_line("    SteamPath    REG_SZ", "SteamPath").is_none());
    }

    #[test]
    fn path_key_and_opaque_id_are_stable() {
        let a = path_key("C:\\Steam\\steamapps\\workshop\\content\\431960");
        let b = path_key("c:/steam/steamapps/workshop/content/431960/");
        assert_eq!(a, b);
        let id = opaque_id("C:\\Steam\\steamapps\\workshop\\content\\431960");
        assert_eq!(id.len(), 24);
        assert!(id.chars().all(|ch| ch.is_ascii_hexdigit()));
        assert_eq!(
            id,
            opaque_id("c:\\steam\\steamapps\\workshop\\content\\431960\\")
        );
        assert!(is_opaque_id(&id));
        assert!(!is_opaque_id("xyz"));
    }

    #[test]
    fn validate_scene_package_accepts_pkgv_header_only() {
        let dir = test_dir("pkg");
        let valid = dir.join("scene.pkg");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"PKGV0001");
        bytes.extend_from_slice(&[0u8; 16]);
        write_file(&valid, &bytes);
        assert_eq!(
            validate_scene_package(&valid.to_string_lossy()),
            valid.to_string_lossy().to_string()
        );
        let offset = dir.join("offset.pkg");
        let mut offset_bytes = vec![0u8; 4];
        offset_bytes.extend_from_slice(b"PKGV0012");
        offset_bytes.extend_from_slice(&[0u8; 8]);
        write_file(&offset, &offset_bytes);
        assert_eq!(
            validate_scene_package(&offset.to_string_lossy()),
            offset.to_string_lossy().to_string()
        );
        let invalid = dir.join("bogus.pkg");
        write_file(&invalid, b"NOTPKGV-anything");
        assert!(validate_scene_package(&invalid.to_string_lossy()).is_empty());
        let wrong_ext = dir.join("scene.zip");
        write_file(&wrong_ext, &bytes);
        assert!(validate_scene_package(&wrong_ext.to_string_lossy()).is_empty());
    }

    #[test]
    fn sanitize_helpers_strip_markup_and_entities() {
        assert_eq!(
            sanitize_property_label(Some("<b>音量</b>&nbsp;调节"), "fallback"),
            "音量 调节"
        );
        assert_eq!(
            sanitize_text(Some("  hello \n world  "), "fb"),
            "hello world"
        );
        assert_eq!(sanitize_text(Some(""), ""), "Wallpaper Engine");
        let long = "a".repeat(300);
        assert_eq!(sanitize_text(Some(&long), "fb").chars().count(), 160);
    }

    #[test]
    fn normalize_scene_value_keeps_scalars_only() {
        assert_eq!(normalize_scene_value(&json!(true), 10), json!(true));
        assert_eq!(normalize_scene_value(&json!(1.5), 10), json!(1.5));
        assert_eq!(normalize_scene_value(&json!("  x  "), 10), json!("x"));
        assert_eq!(normalize_scene_value(&json!(null), 10), Value::Null);
        assert_eq!(normalize_scene_value(&json!([1, 2]), 10), Value::Null);
    }

    #[test]
    fn resolve_project_file_rejects_escape_and_absolute_paths() {
        let dir = test_dir("resolve");
        write_file(&dir.join("preview.png"), b"png");
        let root = dir.to_string_lossy().to_string();
        assert_eq!(
            resolve_project_file(&root, "preview.png", MediaKind::Image),
            dir.join("preview.png").to_string_lossy().to_string()
        );
        assert!(resolve_project_file(&root, "..\\secret.png", MediaKind::Image).is_empty());
        assert!(resolve_project_file(&root, "C:\\Windows\\x.png", MediaKind::Image).is_empty());
        assert!(resolve_project_file(&root, "missing.png", MediaKind::Image).is_empty());
        assert!(resolve_project_file(&root, "preview.png", MediaKind::Package).is_empty());
    }

    #[test]
    fn analyze_scene_properties_auto_mutes_audio_controls() {
        let manifest = json!({
            "type": "scene",
            "title": "Test",
            "general": {
                "properties": {
                    "volume": { "type": "slider", "value": 50, "min": 0, "max": 100, "text": "Volume" },
                    "muteaudio": { "type": "bool", "value": true, "text": "Mute audio" },
                    "dbvolume": { "type": "slider", "value": -10, "min": -60, "max": 0, "text": "Music volume (dB)" },
                    "music": { "type": "combo", "value": "auto", "text": "Music",
                        "options": [ { "label": "Off", "value": "off" }, { "label": "Auto", "value": "auto" } ] },
                    "bars": { "type": "slider", "value": 3, "min": 1, "max": 10, "text": "Audio bars" },
                    "schemecolor": { "type": "color", "value": "0 0 0", "text": "Color" }
                }
            }
        });
        let analysis = analyze_scene_properties(&manifest);
        assert_eq!(analysis.property_count, 6);
        assert!(analysis.audio_count >= 4);
        assert!(analysis.muted_count >= 4);
        let by_key = |key: &str| {
            analysis
                .properties
                .iter()
                .find(|property| property.get("key").and_then(Value::as_str) == Some(key))
                .cloned()
                .unwrap()
        };
        assert_eq!(by_key("volume").get("autoMuted"), Some(&json!(true)));
        assert_eq!(by_key("muteaudio").get("muteValue"), Some(&json!(true)));
        assert_eq!(by_key("dbvolume").get("muteValue"), Some(&json!(-60.0)));
        assert_eq!(by_key("music").get("muteValue"), Some(&json!("off")));
        assert_eq!(by_key("bars").get("audio"), Some(&json!(false)));
    }

    #[test]
    fn index_project_supports_media_and_scene_projects() {
        let media_dir = test_dir("media-project");
        write_file(
            &media_dir.join("project.json"),
            serde_json::to_string(&json!({
                "type": "video",
                "title": "My Video",
                "file": "wallpaper.mp4",
                "preview": "preview.jpg"
            }))
            .unwrap()
            .as_bytes(),
        );
        write_file(&media_dir.join("wallpaper.mp4"), b"mp4");
        write_file(&media_dir.join("preview.jpg"), b"jpg");
        let source = Source {
            root: media_dir.to_string_lossy().to_string(),
            kind: "local",
            label: "Wallpaper Engine 本地项目",
            direct: true,
        };
        let record = index_project(&source.root, &source, "").expect("index media project");
        assert_eq!(record.item["title"], json!("My Video"));
        assert_eq!(record.item["mediaType"], json!("video"));
        assert_eq!(record.item["playable"], json!(true));
        assert_eq!(record.item["safetyMode"], json!("direct-media"));

        let scene_dir = test_dir("scene-project");
        write_file(
            &scene_dir.join("project.json"),
            serde_json::to_string(&json!({
                "type": "Scene",
                "title": "My Scene",
                "file": "scene.pkg"
            }))
            .unwrap()
            .as_bytes(),
        );
        let mut pkg = Vec::new();
        pkg.extend_from_slice(b"PKGV0001");
        pkg.extend_from_slice(&[0u8; 32]);
        write_file(&scene_dir.join("scene.pkg"), &pkg);
        let scene_source = Source {
            root: scene_dir.to_string_lossy().to_string(),
            kind: "workshop",
            label: "Steam 创意工坊",
            direct: true,
        };
        let record =
            index_project(&scene_source.root, &scene_source, "").expect("index scene project");
        assert_eq!(record.item["enginePlayable"], json!(true));
        assert_eq!(record.item["safetyMode"], json!("native-engine"));
        assert_eq!(record.item["projectType"], json!("scene"));
    }

    #[test]
    fn workshop_id_derivation_prefers_manifest_keys() {
        let manifest = json!({ "workshopid": "123456789" });
        assert_eq!(
            derive_workshop_id(&manifest, "C:\\x\\999999", "local"),
            "123456789"
        );
        let manifest = json!({ "workshopurl": "https://steamcommunity.com/sharedfiles/filedetails/?id=987654321" });
        assert_eq!(derive_workshop_id(&manifest, "C:\\x", "local"), "987654321");
        let manifest = json!({});
        assert_eq!(
            derive_workshop_id(
                &manifest,
                "C:\\program files\\steam\\steamapps\\workshop\\content\\431960\\123456789",
                "workshop"
            ),
            "123456789"
        );
        assert_eq!(derive_workshop_id(&json!({}), "C:\\x\\abc", "workshop"), "");
        assert!(is_workshop_id("12345"));
        assert!(!is_workshop_id("1234"));
    }

    #[test]
    fn manual_project_directories_finds_nested_projects() {
        let root = test_dir("manual-root");
        let projects = root
            .join("steamapps")
            .join("common")
            .join("wallpaper_engine")
            .join("projects");
        assert_eq!(known_wallpaper_containers("x").len(), 2);
        // 根是 projects 目录时 BFS 从它开始：myprojects(depth1) → sub(depth2) → project-a 命中。
        let nested = projects.join("myprojects").join("sub").join("project-a");
        write_project_json(
            &nested,
            &json!({ "type": "video", "file": "a.mp4", "preview": "p.jpg" }),
        );
        let dirs = manual_project_directories(&projects.to_string_lossy());
        assert!(dirs
            .iter()
            .any(|dir| dir.to_lowercase().ends_with("project-a")));
    }

    #[test]
    fn manual_project_directories_scans_root_when_no_known_container() {
        let root = test_dir("manual-plain");
        let nested = root.join("group").join("project-b");
        write_project_json(&nested, &json!({ "type": "scene", "file": "scene.pkg" }));
        let dirs = manual_project_directories(&root.to_string_lossy());
        assert_eq!(dirs.len(), 1);
        assert!(dirs[0].to_lowercase().ends_with("project-b"));
    }

    #[test]
    fn mute_properties_follow_scene_audio_analysis() {
        let manifest = json!({
            "type": "scene",
            "title": "Test",
            "general": {
                "properties": {
                    "volume": { "type": "slider", "value": 50, "min": 0, "max": 100, "text": "Volume" },
                    "muteaudio": { "type": "bool", "value": true, "text": "Mute audio" },
                    "dbvolume": { "type": "slider", "value": -10, "min": -60, "max": 0, "text": "Music volume (dB)" },
                    "music": { "type": "combo", "value": "auto", "text": "Music",
                        "options": [ { "label": "Off", "value": "off" }, { "label": "Auto", "value": "auto" } ] },
                    "bars": { "type": "slider", "value": 3, "min": 1, "max": 10, "text": "Audio bars" },
                    "schemecolor": { "type": "color", "value": "0 0 0", "text": "Color" }
                }
            }
        });
        let mute = mute_properties_from_manifest(&manifest);
        assert_eq!(mute["volume"], json!(0));
        assert_eq!(mute["muteaudio"], json!(true));
        assert_eq!(mute["dbvolume"], json!(-60.0));
        assert_eq!(mute["music"], json!("off"));
        // 非音频属性不能出现在静音表里（否则 applyProperties 可能整条被拒）。
        assert!(mute.get("bars").is_none());
        assert!(mute.get("schemecolor").is_none());

        // 空/坏 manifest 也至少下发 volume=0，保证「默认静音」不会因为解析失败放弃。
        let empty = mute_properties_from_manifest(&json!({}));
        assert_eq!(empty["volume"], json!(0));
        assert_eq!(empty.as_object().map(|map| map.len()), Some(1));
    }

    #[test]
    fn unmute_properties_restore_non_muted_audio_values() {
        let manifest = json!({
            "type": "scene",
            "title": "Test",
            "general": {
                "properties": {
                    "volume": { "type": "slider", "value": 50, "min": 0, "max": 100, "text": "Volume" },
                    "muteaudio": { "type": "bool", "value": true, "text": "Mute audio" },
                    "audioenabled": { "type": "bool", "value": false, "text": "Enable audio" },
                    "dbvolume": { "type": "slider", "value": -10, "min": -60, "max": 0, "text": "Music volume (dB)" },
                    "music": { "type": "combo", "value": "auto", "text": "Music",
                        "options": [ { "label": "Off", "value": "off" }, { "label": "Auto", "value": "auto" } ] },
                    "bars": { "type": "slider", "value": 3, "min": 1, "max": 10, "text": "Audio bars" },
                    "schemecolor": { "type": "color", "value": "0 0 0", "text": "Color" }
                }
            }
        });
        let unmute = unmuted_properties_from_manifest(&manifest);
        assert_eq!(unmute["volume"], json!(50.0));
        assert_eq!(unmute["muteaudio"], json!(false));
        // 只恢复被自动静音覆盖的那组属性；audioenabled=false 是场景自己的默认值，
        // 不是静音表写入的，因此取消静音时不能擅自把它改成 true。
        assert!(unmute.get("audioenabled").is_none());
        assert_eq!(unmute["dbvolume"], json!(-10));
        assert_eq!(unmute["music"], json!("auto"));
        assert!(unmute.get("bars").is_none());
        assert!(unmute.get("schemecolor").is_none());

        // manifest 原值恰好就是静音值时，要挑一个非静音的有效值。
        let muted_defaults = json!({
            "general": { "properties": {
                "volume": { "type": "slider", "value": 0, "min": 0, "max": 80, "text": "Volume" },
                "muteaudio": { "type": "bool", "value": true, "text": "Mute audio" },
                "dbvolume": { "type": "slider", "value": -60, "min": -60, "max": 0, "text": "Music volume (dB)" },
                "music": { "type": "combo", "value": "off", "text": "Music",
                    "options": [ { "label": "Off", "value": "off" }, { "label": "Auto", "value": "auto" } ] }
            }}
        });
        let unmute = unmuted_properties_from_manifest(&muted_defaults);
        assert_eq!(unmute["volume"], json!(80.0));
        assert_eq!(unmute["muteaudio"], json!(false));
        assert_eq!(unmute["dbvolume"], json!(0.0));
        assert_eq!(unmute["music"], json!("auto"));

        // 坏/空 manifest 至少恢复 volume=100，避免音量永远停在 0。
        let empty = unmuted_properties_from_manifest(&json!({}));
        assert_eq!(empty["volume"], json!(100));
        assert_eq!(empty.as_object().map(|map| map.len()), Some(1));
    }

    #[test]
    fn apply_properties_command_line_matches_electron_shape() {
        let args = apply_properties_args(
            "Mineradio Wallpaper abc",
            &json!({ "volume": 0, "muteaudio": true }),
        );
        assert_eq!(args[0], "-control");
        assert_eq!(args[1], "applyProperties");
        assert_eq!(args[2], "-properties");
        assert_eq!(args[3], "RAW~({\"volume\":0,\"muteaudio\":true})~END");
        assert_eq!(args[4], "-location");
        assert_eq!(args[5], "Mineradio Wallpaper abc");
    }

    #[test]
    fn stale_sweep_matches_only_our_scene_titles() {
        assert!(is_scene_window_title(
            "Mineradio Wallpaper 0123456789abcdef01234567"
        ));
        assert!(is_scene_window_title("Mineradio Wallpaper abc"));
        assert!(!is_scene_window_title("Mineradio"));
        assert!(!is_scene_window_title("Mineradio Wallpaper "));
        assert!(!is_scene_window_title("Wallpaper Engine"));
        assert!(!is_scene_window_title("Mineradio Wallpaper 其它应用"));
    }

    #[test]
    fn pointer_and_visual_clamps_match_renderer_limits() {
        assert_eq!(pointer_units(-10.0, 70000.0), (0, 65535));
        assert_eq!(pointer_units(12.6, 0.4), (13, 0));
        let visual = clamp_visual(0.0, -2.0, 2.0, 9.0);
        assert_eq!(visual.opacity, 0.15);
        assert_eq!(visual.position_x, -0.5);
        assert_eq!(visual.position_y, 0.5);
        assert_eq!(visual.scale, 1.6);
        let visual = clamp_visual(1.4, -0.2, 0.3, 1.2);
        assert_eq!(visual.opacity, 1.0);
        assert_eq!(visual.scale, 1.2);
    }

    #[test]
    fn session_and_wallpaper_mode_shapes_are_electron_compatible() {
        let session = Session {
            id: "0123456789abcdef01234567".to_string(),
            session_id: "abcdef0123456789abcdef01".to_string(),
            source_id: "0123456789abcdef01234567".to_string(),
            host_hwnd: 0,
            width: 1280,
            height: 720,
            fps: 60,
            location_title: "Mineradio Wallpaper abc".to_string(),
            child_hwnd: 0,
            embedded: false,
            aligned: false,
            rounded: false,
            capture_ready: false,
            dwm_active: false,
            glass_ready: false,
            glass_active: false,
            audio_muted: false,
            audio_mute_command_count: 0,
            audio_mute_enabled: true,
            audio_mute_revision: 0,
            mute_payload_key: String::new(),
            user_properties: Map::new(),
            corner_radius: 0,
            visual: VisualState::default(),
            pointer: None,
            surface: None,
            capture: Arc::new(Mutex::new(None)),
        };
        let value = session_json(&session);
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["active"], json!(true));
        assert_eq!(value["captureMode"], json!("dwm-thumbnail"));
        assert_eq!(value["sessionId"], json!("abcdef0123456789abcdef01"));
        let status = wallpaper_mode_status_json("renderer-query");
        assert_eq!(status["supported"], json!(false));
        assert_eq!(status["enabled"], json!(false));
        assert_eq!(status["backdrop"]["kind"], json!("system-desktop"));
        assert_eq!(status["recoveryTrayAvailable"], json!(false));
        assert_eq!(status["escapeShortcutRegistered"], json!(false));
        assert_eq!(wallpaper_mode_status_json("x")["phase"], json!("x"));
    }

    #[test]
    fn engine_executable_candidates_prefer_matching_arch_first() {
        let libraries = vec!["C:\\Steam".to_string(), "D:\\SteamLibrary".to_string()];
        let candidates = candidate_engine_executables(&libraries);
        assert_eq!(candidates.len(), 4);
        let first = file_name(&candidates[0]);
        if runtime_arch() == "x64" {
            assert_eq!(first, "wallpaper64.exe");
        } else {
            assert_eq!(first, "wallpaper32.exe");
        }
        assert!(candidates[0].contains("\\steamapps\\common\\wallpaper_engine\\"));
        assert!(close_control_args("loc").contains(&"closeWallpaper".to_string()));
        let args = open_control_args("loc", "C:\\x\\scene.pkg", 1280, 720, 0, 0);
        assert!(args.contains(&"-playInWindow".to_string()));
        assert!(args.contains(&"-borderless".to_string()));
        assert!(args.contains(&"C:\\x\\scene.pkg".to_string()));
    }

    #[test]
    fn config_roundtrip_and_manual_root_remove() {
        let dir = test_dir("config");
        let path = dir.join(CONFIG_FILE);
        let config = LibraryConfig {
            manual_roots: vec!["C:\\Wallpapers".to_string()],
            manual_files: vec!["C:\\Wallpapers\\scene.pkg".to_string()],
        };
        save_library_config(&path, &config);
        let loaded = load_library_config(&path);
        assert_eq!(loaded.manual_roots.len(), 1);
        assert_eq!(loaded.manual_files.len(), 1);
        // 配置里的路径会被 normalizeAbsolutePath 规范化，前缀可能变成 `\\?\`；按 pathKey 比较。
        assert_eq!(
            path_key(&loaded.manual_roots[0]),
            path_key("C:\\Wallpapers")
        );
    }

    // ------------------------------------------------------------------
    // 自定义协议 mineradio-wallpaper://（对照 Electron mediaResponse）
    // ------------------------------------------------------------------

    const PROTOCOL_ID: &str = "0123456789abcdef01234567";
    const PROTOCOL_TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn protocol_book(root: &Path, preview: &str, media: &str) -> LibraryBook {
        let record = Record {
            item: json!({ "id": PROTOCOL_ID, "hasPreview": !preview.is_empty() }),
            id: PROTOCOL_ID.to_string(),
            title: "协议测试".to_string(),
            project_root: root.to_string_lossy().to_string(),
            media: media.to_string(),
            preview: preview.to_string(),
            mime: "image",
            scene_package: String::new(),
            workshop_id: String::new(),
        };
        let mut by_id = HashMap::new();
        by_id.insert(PROTOCOL_ID.to_string(), 0usize);
        LibraryBook {
            records: vec![record],
            by_id,
            snapshot: json!({ "ok": true, "mediaToken": PROTOCOL_TOKEN }),
            scanned_at: Instant::now(),
        }
    }

    fn protocol_request(method: &str, url: &str, range: Option<&str>) -> Request<Vec<u8>> {
        let mut builder = Request::builder().method(method).uri(url);
        if let Some(range) = range {
            builder = builder.header(header::RANGE, range);
        }
        builder.body(Vec::new()).expect("构造协议测试请求")
    }

    fn protocol_url(kind: &str) -> String {
        format!("mineradio-wallpaper://{kind}/{PROTOCOL_ID}?v=1&token={PROTOCOL_TOKEN}")
    }

    fn response_header(
        response: &Response<Cow<'static, [u8]>>,
        name: header::HeaderName,
    ) -> String {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string()
    }

    fn assert_not_found(response: &Response<Cow<'static, [u8]>>) {
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response_header(
                response,
                header::HeaderName::from_static("x-content-type-options")
            ),
            "nosniff"
        );
        assert_eq!(response.body().as_ref(), WALLPAPER_PROTOCOL_NOT_FOUND_BODY);
    }

    #[test]
    fn wallpaper_protocol_rejects_unknown_method() {
        let book = protocol_book(Path::new("C:\\wallpaper-test"), "", "");
        let request = protocol_request("POST", &protocol_url("preview"), None);
        let response = protocol_response_for_book(&request, &book);
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response_header(&response, header::ALLOW), "GET, HEAD");
        assert_eq!(
            response_header(
                &response,
                header::HeaderName::from_static("x-content-type-options")
            ),
            "nosniff"
        );
        assert_eq!(
            response.body().as_ref(),
            WALLPAPER_PROTOCOL_METHOD_NOT_ALLOWED_BODY
        );
    }

    #[test]
    fn wallpaper_protocol_rejects_bad_token() {
        let dir = test_dir("proto-token");
        let preview = dir.join("preview.png");
        write_file(&preview, b"png-bytes");
        let book = protocol_book(&dir, preview.to_string_lossy().as_ref(), "");
        let urls = [
            format!("mineradio-wallpaper://preview/{PROTOCOL_ID}?v=1"),
            format!("mineradio-wallpaper://preview/{PROTOCOL_ID}?token=deadbeef"),
            format!("mineradio-wallpaper://media/{PROTOCOL_ID}?token=deadbeef"),
        ];
        for url in urls {
            let response = protocol_response_for_book(&protocol_request("GET", &url, None), &book);
            assert_not_found(&response);
        }
    }

    #[test]
    fn wallpaper_protocol_rejects_bad_id_and_kind() {
        let dir = test_dir("proto-id");
        let preview = dir.join("preview.png");
        write_file(&preview, b"png-bytes");
        let book = protocol_book(&dir, preview.to_string_lossy().as_ref(), "");
        let urls = [
            // id 不是 24 位 hex
            format!("mineradio-wallpaper://preview/abc?token={PROTOCOL_TOKEN}"),
            format!("mineradio-wallpaper://preview/0123456789abcdef0123456?token={PROTOCOL_TOKEN}"),
            format!(
                "mineradio-wallpaper://preview/zzzzzzzzzzzzzzzzzzzzzzzz?token={PROTOCOL_TOKEN}"
            ),
            // host 不认识
            format!("mineradio-wallpaper://other/{PROTOCOL_ID}?token={PROTOCOL_TOKEN}"),
            format!(
                "mineradio-wallpaper://preview/ffffffffffffffffffffffff?token={PROTOCOL_TOKEN}"
            ),
            // wry Windows 未还原 URI 的 http 形式：host 不是 kind
            format!("http://mineradio-wallpaper.localhost/{PROTOCOL_ID}?token={PROTOCOL_TOKEN}"),
            format!("http://example.com/{PROTOCOL_ID}?token={PROTOCOL_TOKEN}"),
        ];
        for url in urls {
            let response = protocol_response_for_book(&protocol_request("GET", &url, None), &book);
            assert_not_found(&response);
        }
    }

    #[test]
    fn wallpaper_protocol_serves_preview_with_headers() {
        let dir = test_dir("proto-preview");
        let root = dir.join("root");
        let preview = root.join("preview.png");
        let bytes = b"preview-bytes";
        write_file(&preview, bytes);
        let book = protocol_book(&root, preview.to_string_lossy().as_ref(), "");
        let response = protocol_response_for_book(
            &protocol_request("GET", &protocol_url("preview"), None),
            &book,
        );
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_ref(), bytes);
        assert_eq!(
            response_header(&response, header::CONTENT_TYPE),
            "image/png"
        );
        assert_eq!(
            response_header(&response, header::CONTENT_LENGTH),
            bytes.len().to_string()
        );
        assert_eq!(response_header(&response, header::ACCEPT_RANGES), "bytes");
        assert_eq!(
            response_header(&response, header::CACHE_CONTROL),
            WALLPAPER_PROTOCOL_CACHE_CONTROL
        );
        assert_eq!(
            response_header(
                &response,
                header::HeaderName::from_static("cross-origin-resource-policy")
            ),
            "cross-origin"
        );
        assert_eq!(
            response_header(
                &response,
                header::HeaderName::from_static("x-content-type-options")
            ),
            "nosniff"
        );
        assert!(response.headers().get(header::CONTENT_RANGE).is_none());

        // id 大小写不敏感：索引键是归一小写后的 id。
        let upper = format!(
            "mineradio-wallpaper://preview/{}?token={PROTOCOL_TOKEN}",
            PROTOCOL_ID.to_ascii_uppercase()
        );
        let response = protocol_response_for_book(&protocol_request("GET", &upper, None), &book);
        assert_eq!(response.status(), StatusCode::OK);

        // wry 在 Windows 上未还原 URI 时会是 http://mineradio-wallpaper.<kind>/...
        let workaround =
            format!("http://mineradio-wallpaper.preview/{PROTOCOL_ID}?token={PROTOCOL_TOKEN}");
        let response =
            protocol_response_for_book(&protocol_request("GET", &workaround, None), &book);
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_ref(), bytes);
    }

    #[test]
    fn wallpaper_protocol_serves_media_video() {
        let dir = test_dir("proto-media");
        let root = dir.join("root");
        let media = root.join("video.mp4");
        write_file(&media, b"video-bytes");
        let book = protocol_book(&root, "", media.to_string_lossy().as_ref());
        let response = protocol_response_for_book(
            &protocol_request("GET", &protocol_url("media"), None),
            &book,
        );
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_ref(), b"video-bytes");
        assert_eq!(
            response_header(&response, header::CONTENT_TYPE),
            "video/mp4"
        );
    }

    #[test]
    fn wallpaper_protocol_range_requests() {
        let dir = test_dir("proto-range");
        let root = dir.join("root");
        let preview = root.join("preview.jpg");
        write_file(&preview, b"0123456789");
        let book = protocol_book(&root, preview.to_string_lossy().as_ref(), "");
        let url = protocol_url("preview");

        let partial = [
            ("bytes=0-3", &b"0123"[..], "bytes 0-3/10"),
            ("bytes=2-", &b"23456789"[..], "bytes 2-9/10"),
            ("bytes=-3", &b"789"[..], "bytes 7-9/10"),
            ("bytes=8-100", &b"89"[..], "bytes 8-9/10"),
        ];
        for (range, body, content_range) in partial {
            let response =
                protocol_response_for_book(&protocol_request("GET", &url, Some(range)), &book);
            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT, "{range}");
            assert_eq!(response.body().as_ref(), body, "{range}");
            assert_eq!(
                response_header(&response, header::CONTENT_LENGTH),
                body.len().to_string(),
                "{range}"
            );
            assert_eq!(
                response_header(&response, header::CONTENT_RANGE),
                content_range,
                "{range}"
            );
        }

        // 语义非法 → 416 + `Content-Range: bytes */size`，空 body。
        for range in ["bytes=10-", "bytes=5-3", "bytes=-", "bytes=-0"] {
            let response =
                protocol_response_for_book(&protocol_request("GET", &url, Some(range)), &book);
            assert_eq!(
                response.status(),
                StatusCode::RANGE_NOT_SATISFIABLE,
                "{range}"
            );
            assert!(response.body().is_empty(), "{range}");
            assert_eq!(
                response_header(&response, header::CONTENT_RANGE),
                "bytes */10",
                "{range}"
            );
            assert_eq!(
                response_header(
                    &response,
                    header::HeaderName::from_static("x-content-type-options")
                ),
                "nosniff",
                "{range}"
            );
        }

        // 格式不认识 → 忽略 Range，整文件 200（JS `parseByteRange` 返回 null）。
        for range in ["items=0-1", "bytes=abc", "bytes=0-1,3-4"] {
            let response =
                protocol_response_for_book(&protocol_request("GET", &url, Some(range)), &book);
            assert_eq!(response.status(), StatusCode::OK, "{range}");
            assert_eq!(response.body().as_ref(), b"0123456789", "{range}");
        }
    }

    #[test]
    fn wallpaper_protocol_handles_empty_files() {
        let dir = test_dir("proto-empty");
        let root = dir.join("root");
        let preview = root.join("preview.gif");
        write_file(&preview, b"");
        let book = protocol_book(&root, preview.to_string_lossy().as_ref(), "");
        let url = protocol_url("preview");
        let response = protocol_response_for_book(&protocol_request("GET", &url, None), &book);
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.body().is_empty());
        assert_eq!(response_header(&response, header::CONTENT_LENGTH), "0");
        assert_eq!(
            response_header(&response, header::CONTENT_TYPE),
            "image/gif"
        );
        let response =
            protocol_response_for_book(&protocol_request("GET", &url, Some("bytes=0-")), &book);
        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            response_header(&response, header::CONTENT_RANGE),
            "bytes */0"
        );
    }

    #[test]
    fn wallpaper_protocol_head_returns_empty_body() {
        let dir = test_dir("proto-head");
        let root = dir.join("root");
        let preview = root.join("preview.webp");
        write_file(&preview, b"0123456789");
        let book = protocol_book(&root, preview.to_string_lossy().as_ref(), "");
        let url = protocol_url("preview");
        let response = protocol_response_for_book(&protocol_request("HEAD", &url, None), &book);
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.body().is_empty());
        assert_eq!(response_header(&response, header::CONTENT_LENGTH), "10");
        assert_eq!(
            response_header(&response, header::CONTENT_TYPE),
            "image/webp"
        );

        let response =
            protocol_response_for_book(&protocol_request("HEAD", &url, Some("bytes=2-4")), &book);
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert!(response.body().is_empty());
        assert_eq!(response_header(&response, header::CONTENT_LENGTH), "3");
        assert_eq!(
            response_header(&response, header::CONTENT_RANGE),
            "bytes 2-4/10"
        );
    }

    #[test]
    fn wallpaper_protocol_blocks_directory_traversal_and_missing_files() {
        let dir = test_dir("proto-traversal");
        let root = dir.join("root");
        fs::create_dir_all(&root).expect("create root");
        let outside = dir.join("outside.mp4");
        write_file(&outside, b"outside-bytes");

        // record 的路径指到 project_root 外：必须 404。
        let book = protocol_book(
            &root,
            outside.to_string_lossy().as_ref(),
            outside.to_string_lossy().as_ref(),
        );
        for kind in ["preview", "media"] {
            let response = protocol_response_for_book(
                &protocol_request("GET", &protocol_url(kind), None),
                &book,
            );
            assert_not_found(&response);
        }

        // `..` 相对路径同理。
        let book = protocol_book(&root, "../outside.mp4", "../outside.mp4");
        for kind in ["preview", "media"] {
            let response = protocol_response_for_book(
                &protocol_request("GET", &protocol_url(kind), None),
                &book,
            );
            assert_not_found(&response);
        }

        // project_root 内但文件不存在 / 没有预览图。
        let missing = root.join("missing.png");
        let book = protocol_book(&root, missing.to_string_lossy().as_ref(), "");
        assert_not_found(&protocol_response_for_book(
            &protocol_request("GET", &protocol_url("preview"), None),
            &book,
        ));
        let empty = protocol_book(&root, "", "");
        assert_not_found(&protocol_response_for_book(
            &protocol_request("GET", &protocol_url("preview"), None),
            &empty,
        ));
        assert_not_found(&protocol_response_for_book(
            &protocol_request("GET", &protocol_url("media"), None),
            &empty,
        ));
    }

    #[test]
    fn wallpaper_byte_range_matches_electron_semantics() {
        use WallpaperByteRange::{Ignored, Invalid, Valid};
        assert_eq!(parse_wallpaper_byte_range("bytes=0-1", 10), Valid(0, 1));
        assert_eq!(parse_wallpaper_byte_range("BYTES=5-", 10), Valid(5, 9));
        assert_eq!(parse_wallpaper_byte_range(" bytes=-3 ", 10), Valid(7, 9));
        assert_eq!(parse_wallpaper_byte_range("bytes=0-", 10), Valid(0, 9));
        assert_eq!(
            parse_wallpaper_byte_range("bytes=0-999999999999999999999", 10),
            Valid(0, 9)
        );
        assert_eq!(
            parse_wallpaper_byte_range("bytes=-999999999999999999999", 10),
            Valid(0, 9)
        );
        assert_eq!(parse_wallpaper_byte_range("bytes=10-", 10), Invalid);
        assert_eq!(parse_wallpaper_byte_range("bytes=10-20", 10), Invalid);
        assert_eq!(parse_wallpaper_byte_range("bytes=5-3", 10), Invalid);
        assert_eq!(parse_wallpaper_byte_range("bytes=-", 10), Invalid);
        assert_eq!(parse_wallpaper_byte_range("bytes=-0", 10), Invalid);
        assert_eq!(parse_wallpaper_byte_range("bytes=0-", 0), Invalid);
        assert_eq!(parse_wallpaper_byte_range("bytes=-0", 0), Invalid);
        assert_eq!(parse_wallpaper_byte_range("items=0-1", 10), Ignored);
        assert_eq!(parse_wallpaper_byte_range("bytes=0-1,3-4", 10), Ignored);
        assert_eq!(parse_wallpaper_byte_range("bytes=0 -1", 10), Ignored);
        assert_eq!(parse_wallpaper_byte_range("bytes=abc-def", 10), Ignored);
    }

    #[test]
    fn wallpaper_mime_matches_electron_mime_map() {
        assert_eq!(wallpaper_mime(Path::new("a.JPG")), "image/jpeg");
        assert_eq!(wallpaper_mime(Path::new("a.jpeg")), "image/jpeg");
        assert_eq!(wallpaper_mime(Path::new("a.png")), "image/png");
        assert_eq!(wallpaper_mime(Path::new("a.webp")), "image/webp");
        assert_eq!(wallpaper_mime(Path::new("a.gif")), "image/gif");
        assert_eq!(wallpaper_mime(Path::new("a.mp4")), "video/mp4");
        assert_eq!(wallpaper_mime(Path::new("a.m4v")), "video/mp4");
        assert_eq!(wallpaper_mime(Path::new("a.webm")), "video/webm");
        assert_eq!(wallpaper_mime(Path::new("a.mov")), "video/quicktime");
        assert_eq!(
            wallpaper_mime(Path::new("a.txt")),
            "application/octet-stream"
        );
        assert!(!wallpaper_is_safe_mime(Path::new("a.txt")));
        assert!(!wallpaper_is_safe_mime(Path::new("no-extension")));
        assert!(wallpaper_is_safe_mime(Path::new("a.MP4")));
    }

    #[test]
    fn control_arguments_quote_like_electron_and_keep_raw_properties_verbatim() {
        assert_eq!(quote_windows_argument("plain"), "plain");
        assert_eq!(quote_windows_argument("a b"), "\"a b\"");
        assert_eq!(quote_windows_argument("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_windows_argument("a b\\"), "\"a b\\\\\"");
        assert_eq!(quote_windows_argument("a\\\"b"), "\"a\\\\\\\"b\"");

        let args = apply_properties_args(
            "Mineradio Wallpaper abc",
            &json!({ "volume": 0, "hrbigb3": false, "newproperty55": "Bilibili/抖音 夜莺Night" }),
        );
        assert_eq!(wallpaper_raw_properties_index(&args), Some(3));
        assert_eq!(args[1], "applyProperties");
        assert!(args[3].starts_with("RAW~(") && args[3].ends_with(")~END"));

        let no_properties = vec![
            "-control".to_string(),
            "closeWallpaper".to_string(),
            "-location".to_string(),
            "a b".to_string(),
        ];
        assert_eq!(wallpaper_raw_properties_index(&no_properties), None);
        let malformed = vec![
            "-properties".to_string(),
            "RAW~({bad json})~END".to_string(),
        ];
        assert_eq!(wallpaper_raw_properties_index(&malformed), None);
        let non_object = vec!["-properties".to_string(), "RAW~([1,2])~END".to_string()];
        assert_eq!(wallpaper_raw_properties_index(&non_object), None);
    }

    #[test]
    fn mute_reassert_steady_interval_stays_five_seconds() {
        // 密集重申结束后的稳态补发：5s（原 2s）。
        assert_eq!(MUTE_REASSERT_STEADY_INTERVAL, Duration::from_millis(5000));
    }

    #[test]
    fn last_wallpaper_cache_roundtrips_video_target_and_invalidates_on_change() {
        let dir = test_dir("last-wallpaper-video");
        let media = dir.join("clip.mp4");
        write_file(&media, b"video-bytes");
        let project_file = dir.join("project.json");
        write_file(&project_file, b"{\"type\":\"video\"}");
        let id = "0123456789abcdef01234567";
        let target = json!({
            "id": id,
            "nativeKind": "video",
            "projectFile": project_file.to_string_lossy(),
            "scenePackage": "",
            "media": media.to_string_lossy(),
            "properties": [],
            "propertyCount": 0,
            "audioPropertyCount": 0,
            "mutedAudioPropertyCount": 0,
        });
        let cache = dir.join("cache").join("last-wallpaper.json");
        assert!(write_last_wallpaper_cache_at(&cache, id, &target));
        let hit = read_last_wallpaper_target_at(&cache, id).expect("cache hit");
        assert_eq!(hit["nativeKind"], "video");
        assert_eq!(hit["id"], id);
        // 别的壁纸 id 不能误用这份缓存。
        assert!(read_last_wallpaper_target_at(&cache, "fedcba9876543210fedcba98").is_none());

        // 用户更新了视频文件：指纹变化 → 缓存失效，回退到正常扫描。
        write_file(&media, b"video-bytes-changed");
        assert!(read_last_wallpaper_target_at(&cache, id).is_none());
        assert!(write_last_wallpaper_cache_at(&cache, id, &target));
        assert!(read_last_wallpaper_target_at(&cache, id).is_some());

        // 源文件被删掉：即使文件指纹没变也不可用。
        fs::remove_file(&media).expect("remove media");
        assert!(read_last_wallpaper_target_at(&cache, id).is_none());
    }

    #[test]
    fn last_wallpaper_cache_accepts_pkgv_scene_target_and_rejects_bad_package() {
        let dir = test_dir("last-wallpaper-scene");
        let project_file = dir.join("project.json");
        write_file(&project_file, b"{\"type\":\"scene\"}");
        let mut header = Vec::new();
        header.extend_from_slice(b"PKGV0001");
        header.extend_from_slice(&[0u8; 16]);
        let pkg = dir.join("scene.pkg");
        write_file(&pkg, &header);
        let id = "aaaaaaaaaaaaaaaaaaaaaaaa";
        let target = json!({
            "id": id,
            "nativeKind": "scene",
            "projectFile": project_file.to_string_lossy(),
            "scenePackage": pkg.to_string_lossy(),
            "properties": [{"key": "volume"}],
            "propertyCount": 1,
            "audioPropertyCount": 1,
            "mutedAudioPropertyCount": 1,
        });
        let cache = dir.join("cache").join("last-wallpaper.json");
        assert!(write_last_wallpaper_cache_at(&cache, id, &target));
        let hit = read_last_wallpaper_target_at(&cache, id).expect("cache hit");
        assert_eq!(hit["nativeKind"], "scene");
        assert_eq!(hit["scenePackage"], target["scenePackage"]);

        // 坏掉的场景包（没有 PKGV 头）→ 缓存判为不可用。
        write_file(&pkg, b"not-a-pkgv-file");
        assert!(read_last_wallpaper_target_at(&cache, id).is_none());
        assert!(!write_last_wallpaper_cache_at(&cache, id, &target));
    }

    #[test]
    fn last_wallpaper_cache_rejects_unknown_kind_and_mismatched_id() {
        let dir = test_dir("last-wallpaper-mismatch");
        let id = "bbbbbbbbbbbbbbbbbbbbbbbb";
        let target = json!({ "id": id, "nativeKind": "application" });
        let cache = dir.join("last-wallpaper.json");
        assert!(!write_last_wallpaper_cache_at(&cache, id, &target));
        let other_id = "cccccccccccccccccccccccc";
        let video = dir.join("m.mp4");
        write_file(&video, b"x");
        let video_target = json!({
            "id": other_id,
            "nativeKind": "video",
            "projectFile": "",
            "scenePackage": "",
            "media": video.to_string_lossy(),
        });
        assert!(write_last_wallpaper_cache_at(
            &cache,
            other_id,
            &video_target
        ));
        assert!(!write_last_wallpaper_cache_at(&cache, id, &video_target));
    }
}
