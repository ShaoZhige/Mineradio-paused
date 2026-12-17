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
//!     真退出后才置 true。
//!   * 切场景/停止/退出都走 `close_scene_session_and_wait`：销毁合成层 → closeWallpaper →
//!     轮询窗口消失（≤6s）→ 对 wallpaper64/32 强杀兜底；不再 fire-and-forget。
//!   * 圆角裁切在合成层窗口上做 WindowRgn（`CreateRoundRectRgn` + `SetWindowRgn`），
//!     半径跟随外壳圆角（DIP×DPI 缩放，最大化/全屏/整桌模式归零），尺寸或半径变化时重算。
//!
//! 其它与 JS 的偏差都标了「偏差」：
//!   * Authenticode 签名校验（JS 用 PowerShell 的 `Get-AuthenticodeSignature`）未做；
//!     找到的 `wallpaper64.exe`/`wallpaper32.exe` 直接视为可用。
//!   * 静音属性改写（`_prepareSilentLaunchFile` 复制工程并改 project.json）未做：
//!     启动时直接用原 project.json。
//!   * 场景标题排序用大小写不敏感字符串比较代替 `localeCompare('zh-CN')`。
//!   * 文件选择框无法设置扩展名过滤（`Win32_UI_Shell_Common` feature 未开，
//!     `IFileDialog::SetFileTypes` 被 cfg 掉），与 `p3/files.rs` 相同的降级：
//!     选完后再校验扩展名。
//!   * 启动器使用 `std::process::Command`（`CREATE_NO_WINDOW`，分离子进程），
//!     参数照抄 `wallpaper-engine-runtime.js` 的 `_openControlArgs`
//!     （`-control openWallpaper -file ... -playInWindow ... -borderless`）；
//!     Electron 版没有 `--remote-debugging-port`，这里也不加。

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use tauri::http::{header, Request, Response, StatusCode, Uri};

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

use mineradio_native::wpe_capture::CaptureSession;
use mineradio_native::wpe_surface::{self, Visual, WpeSurface};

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
const MUTE_RETRY_DEADLINE: Duration = Duration::from_secs(8);
/// 场景重建后 WE 会把属性重置回默认，必须定时重发（Electron `MUTE_REASSERT_DELAYS_MS`）。
const MUTE_REASSERT_DELAYS_MS: [u64; 7] = [80, 220, 650, 1500, 3200, 6500, 10000];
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    if getrandom::fill(&mut buffer).is_err() {
        let seed = now_ms();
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

#[derive(Clone)]
struct Source {
    root: String,
    kind: &'static str,
    label: &'static str,
    direct: bool,
}

fn direct_project_directories(container: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(container) else {
        return out;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if fs::metadata(&path)
                .map(|meta| meta.is_dir())
                .unwrap_or(false)
            {
                Some(path.to_string_lossy().to_string())
            } else {
                None
            }
        })
        .collect();
    names.sort();
    for dir in names {
        if is_file(&format!("{dir}\\project.json")) {
            out.push(dir);
        }
    }
    out
}

fn scan_skip_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with('.') || matches!(lower.as_str(), "node_modules" | "cache" | "temp" | "tmp")
}

/// 手动导入目录：自身有 project.json 就当项目；否则在已知容器里找；再否则从 root
/// 起深度 ≤2 的 BFS（`wallpaper-engine-library.js` 的 `manualProjectDirectories`）。
fn manual_project_directories(root: &str) -> Vec<String> {
    let normalized = normalize_absolute_path(root);
    if normalized.is_empty() || !is_directory(&normalized) {
        return Vec::new();
    }
    if is_file(&format!("{normalized}\\project.json")) {
        return vec![normalized];
    }
    let mut known = Vec::new();
    for container in known_wallpaper_containers(&normalized) {
        if is_directory(&container) {
            known.extend(direct_project_directories(&container));
        }
    }
    if !known.is_empty() {
        return known;
    }
    let mut output = Vec::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    queue.push_back((normalized, 0));
    let mut visited = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        if visited >= MAX_MANUAL_SCAN_DIRS {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<(String, bool)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let is_dir = fs::metadata(entry.path())
                .map(|meta| meta.is_dir())
                .unwrap_or(false);
            children.push((name, is_dir));
        }
        // JS 的 MAX_MANUAL_SCAN_DIRS 砍的是“读到的目录项总数”，不是入队次数。
        visited += children.len();
        for (name, is_dir) in children {
            if !is_dir || scan_skip_name(&name) {
                continue;
            }
            let child = format!("{dir}\\{name}");
            if is_file(&format!("{child}\\project.json")) {
                output.push(child);
            } else if depth < 2 {
                queue.push_back((child, depth + 1));
            }
            if visited >= MAX_MANUAL_SCAN_DIRS {
                break;
            }
        }
    }
    output
}

fn discover_sources(config: &LibraryConfig) -> Vec<Source> {
    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    for root in discover_steam_libraries() {
        for container in known_wallpaper_containers(&root) {
            if !is_directory(&container) {
                continue;
            }
            if !seen.insert(path_key(&container)) {
                continue;
            }
            let workshop = container
                .to_ascii_lowercase()
                .contains("\\workshop\\content");
            sources.push(Source {
                root: container,
                kind: if workshop { "workshop" } else { "local" },
                label: if workshop {
                    "Steam 创意工坊"
                } else {
                    "Wallpaper Engine 本地项目"
                },
                direct: true,
            });
        }
    }
    for root in &config.manual_roots {
        let normalized = normalize_absolute_path(root);
        if normalized.is_empty() || !is_directory(&normalized) {
            continue;
        }
        if !seen.insert(path_key(&normalized)) {
            continue;
        }
        sources.push(Source {
            root: normalized,
            kind: "imported",
            label: "手动导入",
            direct: false,
        });
    }
    sources
}

struct ProjectManifest {
    value: Value,
    file: String,
    updated_at: u64,
    root_real: String,
}

fn read_project_manifest(root: &str) -> Option<ProjectManifest> {
    let root_real = fs::canonicalize(root).ok()?.to_string_lossy().to_string();
    let file = Path::new(&root_real).join("project.json");
    let meta = fs::metadata(&file).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_PROJECT_JSON_BYTES {
        return None;
    }
    let bytes = fs::read(&file).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let value: Value = serde_json::from_str(strip_bom(&text)).ok()?;
    if !value.is_object() {
        return None;
    }
    let updated_at = mtime_ms(&meta);
    Some(ProjectManifest {
        value,
        file: file.to_string_lossy().to_string(),
        updated_at,
        root_real,
    })
}

fn is_image_ext(ext: &str) -> bool {
    IMAGE_EXTENSIONS.contains(&ext)
}

fn is_video_ext(ext: &str) -> bool {
    VIDEO_EXTENSIONS.contains(&ext)
}

fn is_scene_ext(ext: &str) -> bool {
    ext == "pkg" || ext == "pak"
}

/// 场景包扩展名允许集合（`SCENE_PACKAGE_EXTENSIONS`）。
fn is_scene_package_path(path: &str) -> bool {
    is_scene_ext(&ext_lower(path))
}

#[derive(Clone, Copy)]
enum MediaKind {
    Any,
    Image,
    Package,
}

impl MediaKind {
    fn allows(&self, ext: &str) -> bool {
        match self {
            MediaKind::Image => is_image_ext(ext),
            MediaKind::Any => is_image_ext(ext) || is_video_ext(ext),
            MediaKind::Package => is_scene_ext(ext),
        }
    }
}

/// JS `resolveProjectFile`：禁止绝对路径/盘符/上行，扩展名白名单，realpath 必须仍在项目内。
fn resolve_project_file(root: &str, relative: &str, kind: MediaKind) -> String {
    let rel = relative.trim().replace('/', "\\");
    if rel.is_empty() || rel.contains('\0') {
        return String::new();
    }
    let path = Path::new(&rel);
    if path.is_absolute() || rel.contains(':') {
        return String::new();
    }
    let joined = Path::new(root).join(&rel);
    let absolute = match std::path::absolute(&joined) {
        Ok(path) => path,
        Err(_) => return String::new(),
    };
    if !is_path_inside(root, &absolute) {
        return String::new();
    }
    let ext = ext_lower(&absolute.to_string_lossy());
    if !kind.allows(&ext) {
        return String::new();
    }
    if !is_file(&absolute.to_string_lossy()) {
        return String::new();
    }
    if !is_path_inside(root, &absolute) {
        return String::new();
    }
    absolute.to_string_lossy().to_string()
}

fn first_project_file(root: &str, candidates: &[String], kind: MediaKind) -> String {
    for candidate in candidates {
        let resolved = resolve_project_file(root, candidate, kind);
        if !resolved.is_empty() {
            return resolved;
        }
    }
    String::new()
}

fn is_pkgv(header: &[u8]) -> bool {
    header.len() >= 8
        && &header[..4] == b"PKGV"
        && header[4..8].iter().all(|byte| byte.is_ascii_digit())
}

/// JS `validateScenePackage`：扩展名 + 12 字节头里 `PKGV` + 4 位版本号（偏移 0 或 4）。
fn validate_scene_package(path: &str) -> String {
    if !is_file(path) || !is_scene_package_path(path) {
        return String::new();
    }
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let mut header = [0u8; 12];
    if file.read_exact(&mut header).is_err() {
        return String::new();
    }
    if is_pkgv(&header[0..8]) || is_pkgv(&header[4..12]) {
        path.to_string()
    } else {
        String::new()
    }
}

fn media_type_of(path: &str) -> &'static str {
    let ext = ext_lower(path);
    if is_video_ext(&ext) {
        "video"
    } else if is_image_ext(&ext) {
        "image"
    } else {
        ""
    }
}

fn derive_workshop_id(manifest: &Value, root: &str, source_kind: &str) -> String {
    for key in [
        "workshopid",
        "workshopId",
        "publishedfileid",
        "publishedFileId",
    ] {
        if let Some(value) = manifest.get(key).and_then(Value::as_str) {
            let trimmed = value.trim();
            if is_workshop_id(trimmed) {
                return trimmed.to_string();
            }
        }
    }
    for key in ["workshopurl", "workshopUrl", "url"] {
        if let Some(value) = manifest.get(key).and_then(Value::as_str) {
            if let Some(id) = extract_workshop_id_from_url(value) {
                return id;
            }
        }
    }
    if source_kind == "workshop" {
        let name = file_name(root);
        if is_workshop_id(&name) {
            return name;
        }
    }
    String::new()
}

/// `(?:[?&]id=|\/filedetails\/?)(\d{5,32})` 的简单版。
fn extract_workshop_id_from_url(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    for marker in ["/filedetails/", "&id=", "?id="] {
        if let Some(position) = lower.find(marker) {
            let rest = &url[position + marker.len()..];
            let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
            if is_workshop_id(&digits) {
                return Some(digits);
            }
        }
    }
    None
}

fn safe_project_type(value: &str) -> String {
    let cleaned: String = value
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

// ---------------------------------------------------------------------------
// 静音属性分析（wallpaper-engine-library.js 的 analyzeSceneProperties 移植）
// ---------------------------------------------------------------------------

const AUDIO_PROPERTY_KEYS: [&str; 15] = [
    "volume",
    "dbvolume",
    "musicvolume",
    "music_volume",
    "audiovolume",
    "audio_volume",
    "soundvolume",
    "sound_volume",
    "bgmvolume",
    "bgm_volume",
    "muteaudio",
    "audiomute",
    "mutemusic",
    "musicmute",
    "bgm",
];
const AUDIO_MUTE_KEYS: [&str; 4] = ["muteaudio", "audiomute", "mutemusic", "musicmute"];
const AUDIO_ENABLE_KEYS: [&str; 8] = [
    "audioenable",
    "audioenabled",
    "musicenable",
    "musicenabled",
    "soundenable",
    "soundenabled",
    "bgmenable",
    "bgmenabled",
];

fn tokenize_lower(text: &str) -> Vec<String> {
    text.to_ascii_lowercase()
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(|token| token.to_string())
        .collect()
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

fn audio_property_hint(hint: &str) -> bool {
    // AUDIO_PROPERTY_HINT：volume|mute(?:d)?|silent|
    // (audio|music|sound)\s*(volume|level|gain|enable|enabled|toggle)（music 另有 size）|
    // 音量|静音|无声|音乐(大小|音量|开关)|声音(大小|音量|开关)|音效(大小|音量|开关)
    let lower = hint.to_ascii_lowercase();
    let tokens = tokenize_lower(&lower);
    let has_token = |name: &str| tokens.iter().any(|token| token == name);
    if has_token("volume") || has_token("mute") || has_token("muted") || has_token("silent") {
        return true;
    }
    for window in tokens.windows(2) {
        let head = window[0].as_str();
        let tail = window[1].as_str();
        if matches!(head, "audio" | "music" | "sound")
            && matches!(
                tail,
                "volume" | "level" | "gain" | "enable" | "enabled" | "toggle"
            )
        {
            return true;
        }
        if head == "music" && tail == "size" {
            return true;
        }
    }
    let compact: String = lower.chars().filter(|ch| !ch.is_whitespace()).collect();
    contains_any(
        &compact,
        &[
            "音量",
            "静音",
            "无声",
            "音乐大小",
            "音乐音量",
            "音乐开关",
            "声音大小",
            "声音音量",
            "声音开关",
            "音效大小",
            "音效音量",
            "音效开关",
        ],
    )
}

fn audio_visual_hint(hint: &str) -> bool {
    let lower = hint.to_ascii_lowercase();
    contains_any(
        &lower,
        &[
            "visualizer",
            "visualiser",
            "bars",
            "ring",
            "pulse",
            "threshold",
            "sensitivity",
            "intensity",
            "color",
            "colour",
            "opacity",
            "transparency",
            "transparent",
            "bounce",
            "flicker",
            "album",
            "information",
            "response",
            "reactive",
            "frequency",
            "spectrum",
            "wave",
            "note",
            "可视",
            "频谱",
            "跳动",
            "闪烁",
            "响应",
            "颜色",
            "透明",
            "专辑",
            "封面",
            "信息",
        ],
    )
}

fn audio_decibel_hint(hint: &str) -> bool {
    let lower = hint.to_ascii_lowercase();
    if lower.contains("分贝") || lower.contains("decibel") {
        return true;
    }
    tokenize_lower(&lower).iter().any(|token| token == "db")
}

fn audio_mute_hint(hint: &str) -> bool {
    let lower = hint.to_ascii_lowercase();
    if lower.contains("静音") || lower.contains("无声") {
        return true;
    }
    tokenize_lower(&lower)
        .iter()
        .any(|token| matches!(token.as_str(), "mute" | "muted" | "silent"))
}

fn audio_off_option_hint(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    if contains_any(&lower, &["关闭", "静音", "无声", "不要音乐", "无音乐"]) {
        return true;
    }
    tokenize_lower(&lower).iter().any(|token| {
        matches!(
            token.as_str(),
            "none" | "off" | "mute" | "muted" | "silent" | "disable" | "disabled"
        )
    })
}

fn standalone_audio_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    let trimmed = lower.trim();
    contains_any(
        trimmed,
        &["background audio", "背景音频", "背景音乐", "背景音效"],
    ) || matches!(trimmed, "music" | "sound" | "audio" | "音乐" | "声音")
}

fn is_safe_property_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 128 {
        return false;
    }
    if !key
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'))
    {
        return false;
    }
    !matches!(
        key.to_ascii_lowercase().as_str(),
        "__proto__" | "prototype" | "constructor"
    )
}

#[derive(Default)]
struct PropertyAnalysis {
    properties: Vec<Value>,
    property_count: usize,
    audio_count: usize,
    muted_count: usize,
}

fn analyze_scene_properties(manifest: &Value) -> PropertyAnalysis {
    let mut properties = Vec::new();
    let mut audio_count = 0usize;
    let mut muted_count = 0usize;
    let Some(properties_map) = manifest
        .get("general")
        .and_then(|general| general.get("properties"))
        .and_then(Value::as_object)
    else {
        return PropertyAnalysis {
            properties,
            property_count: 0,
            audio_count: 0,
            muted_count: 0,
        };
    };
    for (index, (key, property)) in properties_map.iter().enumerate() {
        if index >= MAX_SCENE_PROPERTIES {
            break;
        }
        let Some(object) = property.as_object() else {
            continue;
        };
        let key = key.trim().to_string();
        if !is_safe_property_key(&key) {
            continue;
        }
        let type_name = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let label = sanitize_property_label(object.get("text").and_then(Value::as_str), &key);
        let hint = format!("{key} {label}");
        let normalized: String = key
            .chars()
            .filter(|ch| !matches!(ch, '_' | '.' | '-'))
            .collect::<String>()
            .to_ascii_lowercase();
        let exact_audio = AUDIO_PROPERTY_KEYS
            .iter()
            .any(|name| key.eq_ignore_ascii_case(name));
        let explicit_audio = audio_property_hint(&hint)
            || AUDIO_MUTE_KEYS.contains(&normalized.as_str())
            || normalized == "dbvolume"
            || AUDIO_ENABLE_KEYS.contains(&normalized.as_str());
        let visual_only = audio_visual_hint(&hint) && !explicit_audio;
        let audio =
            !visual_only && (exact_audio || explicit_audio || standalone_audio_label(&label));

        let value = object
            .get("value")
            .map(|value| normalize_scene_value(value, MAX_VALUE_CHARS))
            .unwrap_or(Value::Null);
        let safe_type: String = type_name
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
            .take(32)
            .collect();
        let mut descriptor = json!({
            "key": key,
            "label": label,
            "type": if safe_type.is_empty() { "unknown".to_string() } else { safe_type },
            "value": value,
            "audio": audio,
            "autoMuted": false,
        });
        let minimum = object.get("min").and_then(Value::as_f64);
        let maximum = object.get("max").and_then(Value::as_f64);
        if let Some(minimum) = minimum {
            descriptor["min"] = json!(minimum);
        }
        if let Some(maximum) = maximum {
            descriptor["max"] = json!(maximum);
        }
        if let Some(step) = object.get("step").and_then(Value::as_f64) {
            if step.is_finite() && step > 0.0 {
                descriptor["step"] = json!(step);
            }
        }
        let mut options = Vec::new();
        if let Some(raw_options) = object.get("options").and_then(Value::as_array) {
            for (option_index, option) in raw_options.iter().take(MAX_PROPERTY_OPTIONS).enumerate()
            {
                let Some(option_object) = option.as_object() else {
                    continue;
                };
                let option_label = sanitize_property_label(
                    option_object.get("label").and_then(Value::as_str),
                    &format!("选项 {}", option_index + 1),
                );
                let option_value = option_object
                    .get("value")
                    .map(|value| normalize_scene_value(value, 256))
                    .unwrap_or(Value::Null);
                if option_value.is_null() {
                    continue;
                }
                options.push(json!({ "label": option_label, "value": option_value }));
            }
        }
        if !options.is_empty() {
            descriptor["options"] = Value::Array(options.clone());
        }

        let mut mute_value: Option<Value> = None;
        let value_is_boolean = object.get("value").map(Value::is_boolean).unwrap_or(false);
        if audio {
            if type_name == "bool" || value_is_boolean {
                if AUDIO_MUTE_KEYS.contains(&normalized.as_str()) || audio_mute_hint(&hint) {
                    mute_value = Some(json!(true));
                }
            } else if type_name == "slider"
                || type_name == "number"
                || object.get("value").map(Value::is_number).unwrap_or(false)
            {
                if audio_decibel_hint(&hint)
                    || normalized == "dbvolume"
                    || (minimum.unwrap_or(0.0) < 0.0 && maximum.unwrap_or(0.0) <= 0.0)
                {
                    mute_value = Some(json!(minimum.unwrap_or(-60.0)));
                } else if minimum.unwrap_or(0.0) <= 0.0 && maximum.unwrap_or(0.0) >= 0.0 {
                    mute_value = Some(json!(0.0));
                } else {
                    mute_value = Some(json!(minimum.unwrap_or(0.0)));
                }
            } else if type_name == "combo" && !options.is_empty() {
                let mut selected = options
                    .iter()
                    .find(|option| {
                        audio_off_option_hint(
                            option.get("label").and_then(Value::as_str).unwrap_or(""),
                        )
                    })
                    .map(|option| option.get("value").cloned().unwrap_or(Value::Null));
                if selected.is_none() && exact_audio {
                    selected = options
                        .iter()
                        .find(|option| option.get("value").and_then(Value::as_str) == Some("0"))
                        .map(|option| option.get("value").cloned().unwrap_or(Value::Null));
                }
                mute_value = selected;
            }
        }
        if let Some(mute_value) = mute_value {
            descriptor["muteValue"] = mute_value;
            descriptor["autoMuted"] = json!(true);
            muted_count += 1;
        }
        if audio {
            audio_count += 1;
        }
        properties.push(descriptor);
    }
    let property_count = properties.len();
    PropertyAnalysis {
        properties,
        property_count,
        audio_count,
        muted_count,
    }
}

// ---------------------------------------------------------------------------
// 索引记录 / 快照
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Record {
    item: Value,
    id: String,
    title: String,
    project_root: String,
    media: String,
    /// 预览图相对绝对路径（与 JS `record.preview` 对齐；协议 `preview` 用它）
    preview: String,
    mime: &'static str,
    scene_package: String,
    workshop_id: String,
}

#[derive(Default)]
struct LibraryConfig {
    manual_roots: Vec<String>,
    manual_files: Vec<String>,
}

fn library_config_path() -> PathBuf {
    crate::locate_user_data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(CONFIG_FILE)
}

fn load_library_config(path: &Path) -> LibraryConfig {
    let Some(text) = read_text_file(&path.to_string_lossy(), 4 * 1024 * 1024) else {
        return LibraryConfig::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return LibraryConfig::default();
    };
    let roots = value
        .get("manualRoots")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(normalize_absolute_path)
                .filter(|entry| !entry.is_empty())
                .take(MAX_MANUAL_ROOTS)
                .collect()
        })
        .unwrap_or_default();
    let files = value
        .get("manualProjectFiles")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(normalize_absolute_path)
                .filter(|entry| !entry.is_empty())
                .take(MAX_MANUAL_FILES)
                .collect()
        })
        .unwrap_or_default();
    LibraryConfig {
        manual_roots: roots,
        manual_files: files,
    }
}

fn save_library_config(path: &Path, config: &LibraryConfig) {
    let value = json!({
        "version": 2,
        "manualRoots": config.manual_roots,
        "manualProjectFiles": config.manual_files,
    });
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string());
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let temporary = path.with_extension("json.tmp");
    if fs::write(&temporary, text.as_bytes()).is_ok() && fs::rename(&temporary, path).is_ok() {
        return;
    }
    let _ = fs::write(path, text.as_bytes());
    let _ = fs::remove_file(&temporary);
}

struct LibraryBook {
    records: Vec<Record>,
    by_id: HashMap<String, usize>,
    snapshot: Value,
    scanned_at: Instant,
}

struct LibraryStore {
    config: LibraryConfig,
    snapshot: Option<LibraryBook>,
}

static LIBRARY_STORE: OnceLock<Mutex<LibraryStore>> = OnceLock::new();

fn library_store() -> &'static Mutex<LibraryStore> {
    LIBRARY_STORE.get_or_init(|| {
        Mutex::new(LibraryStore {
            config: load_library_config(&library_config_path()),
            snapshot: None,
        })
    })
}

fn lock_library() -> MutexGuard<'static, LibraryStore> {
    library_store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn manual_roots_json(config: &LibraryConfig) -> Vec<Value> {
    config
        .manual_roots
        .iter()
        .map(|root| {
            let name = file_name(root);
            let name = if name.is_empty() {
                if root.is_empty() {
                    "导入目录".to_string()
                } else {
                    root.clone()
                }
            } else {
                name
            };
            json!({ "id": opaque_id(root), "name": name })
        })
        .collect()
}

fn index_project(root: &str, source: &Source, scene_package_override: &str) -> Option<Record> {
    let manifest = read_project_manifest(root)?;
    let project_root = manifest.root_real.clone();
    let declared_file = value_str(&manifest.value, "file");
    let direct_ext = ext_lower(&declared_file);
    let declared_type = manifest
        .value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let mut project_type = if !declared_type.is_empty() {
        declared_type.clone()
    } else if is_scene_ext(&direct_ext) {
        "scene".to_string()
    } else {
        String::new()
    };
    let inferred_media = if is_video_ext(&direct_ext) {
        "video"
    } else if is_image_ext(&direct_ext) {
        "image"
    } else {
        ""
    };
    let allow_direct_media = project_type == "video"
        || project_type == "image"
        || (project_type.is_empty() && !inferred_media.is_empty());
    let mut media = String::new();
    if allow_direct_media {
        media = first_project_file(
            &project_root,
            std::slice::from_ref(&declared_file),
            MediaKind::Any,
        );
    }
    let mut scene_package = String::new();
    if !allow_direct_media {
        let mut candidates = Vec::new();
        if !scene_package_override.trim().is_empty() {
            let relative_override = Path::new(scene_package_override)
                .strip_prefix(Path::new(&project_root))
                .map(|rest| rest.to_string_lossy().to_string())
                .unwrap_or_else(|_| scene_package_override.to_string());
            candidates.push(relative_override);
        }
        if is_scene_ext(&direct_ext) {
            candidates.push(declared_file.clone());
        }
        candidates.push("scene.pkg".to_string());
        candidates.push("scene.pak".to_string());
        for candidate in candidates {
            let resolved = resolve_project_file(&project_root, &candidate, MediaKind::Package);
            if resolved.is_empty() {
                continue;
            }
            let validated = validate_scene_package(&resolved);
            if !validated.is_empty() {
                scene_package = validated;
                break;
            }
        }
        if !scene_package.is_empty() && project_type != "scene" {
            project_type = "scene".to_string();
        }
    }
    let preview = first_project_file(
        &project_root,
        &[
            "preview".to_string(),
            "cover".to_string(),
            "poster".to_string(),
            "preview.jpg".to_string(),
            "preview.jpeg".to_string(),
            "preview.png".to_string(),
            "preview.webp".to_string(),
            "preview.gif".to_string(),
            "cover.jpg".to_string(),
            "cover.png".to_string(),
            "cover.webp".to_string(),
            "cover.gif".to_string(),
        ],
        MediaKind::Image,
    );
    if media.is_empty() && preview.is_empty() && scene_package.is_empty() {
        return None;
    }
    let analysis = if project_type == "scene" {
        analyze_scene_properties(&manifest.value)
    } else {
        PropertyAnalysis::default()
    };
    let workshop_id = derive_workshop_id(&manifest.value, &project_root, source.kind);
    let title = sanitize_text(
        manifest.value.get("title").and_then(Value::as_str),
        &file_name(&project_root),
    );
    let media_type = media_type_of(&media);
    let media_animated = ext_lower(&media) == "gif";
    let preview_animated = ext_lower(&preview) == "gif";
    let playable = !media.is_empty();
    let engine_playable = !scene_package.is_empty();
    let native_video_playable = media_type == "video" && declared_type == "video";
    let preview_only = !playable && !engine_playable;
    let id = opaque_id(&project_root);
    let safety_mode = if playable {
        "direct-media"
    } else if engine_playable {
        "native-engine"
    } else {
        "preview-only"
    };
    let item = json!({
        "id": id,
        "title": title,
        "projectType": match project_type.as_str() {
            "scene" => "scene",
            "video" => "video",
            "image" => "image",
            _ if !media_type.is_empty() => media_type,
            _ => "unknown",
        },
        "mediaType": media_type,
        "mediaAnimated": media_animated,
        "playable": playable,
        "enginePlayable": engine_playable,
        "nativeVideoPlayable": native_video_playable,
        "previewOnly": preview_only,
        "hasPreview": !preview.is_empty(),
        "previewAnimated": preview_animated,
        "source": source.kind,
        "sourceLabel": source.label,
        "workshopId": workshop_id,
        "propertyCount": analysis.property_count,
        "audioPropertyCount": analysis.audio_count,
        "mutedAudioPropertyCount": analysis.muted_count,
        "updatedAt": manifest.updated_at,
        "safetyMode": safety_mode,
    });
    Some(Record {
        item,
        id,
        title,
        project_root,
        media,
        preview,
        mime: media_type,
        scene_package,
        workshop_id,
    })
}

fn scan_library(config: &LibraryConfig) -> LibraryBook {
    let started = Instant::now();
    let sources = discover_sources(config);
    let mut package_by_root: HashMap<String, String> = HashMap::new();
    for file in &config.manual_files {
        let parent = parent_dir(file);
        if !parent.is_empty() {
            package_by_root.insert(path_key(&parent), file.clone());
        }
    }
    let mut records: Vec<Record> = Vec::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    for source in &sources {
        let directories = if source.direct {
            direct_project_directories(&source.root)
        } else {
            manual_project_directories(&source.root)
        };
        for directory in directories {
            if !seen_dirs.insert(path_key(&directory)) {
                continue;
            }
            let override_package = package_by_root
                .get(&path_key(&directory))
                .cloned()
                .unwrap_or_default();
            if let Some(record) = index_project(&directory, source, &override_package) {
                if !records.iter().any(|existing| existing.id == record.id) {
                    records.push(record);
                }
            }
        }
    }
    records.sort_by(|left, right| {
        let left_playable = left
            .item
            .get("playable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let right_playable = right
            .item
            .get("playable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let left_engine = left
            .item
            .get("enginePlayable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let right_engine = right
            .item
            .get("enginePlayable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        right_playable
            .cmp(&left_playable)
            .then_with(|| right_engine.cmp(&left_engine))
            .then_with(|| left.title.to_lowercase().cmp(&right.title.to_lowercase()))
    });
    let mut by_id = HashMap::new();
    let mut projects = Vec::new();
    for (index, record) in records.iter().enumerate() {
        by_id.insert(record.id.clone(), index);
        projects.push(record.item.clone());
    }
    let dynamic_count = records
        .iter()
        .filter(|record| {
            record.item.get("playable").and_then(Value::as_bool) == Some(true)
                && record.mime == "video"
        })
        .count();
    let engine_playable_count = records
        .iter()
        .filter(|record| record.item.get("enginePlayable").and_then(Value::as_bool) == Some(true))
        .count();
    let preview_only_count = records
        .iter()
        .filter(|record| record.item.get("previewOnly").and_then(Value::as_bool) == Some(true))
        .count();
    let media_token = random_hex(24);
    let snapshot = json!({
        "ok": true,
        "projects": projects,
        "count": records.len(),
        "dynamicCount": dynamic_count,
        "enginePlayableCount": engine_playable_count,
        "previewOnlyCount": preview_only_count,
        "sourceCount": sources.len(),
        "manualRoots": manual_roots_json(config),
        "scannedAt": now_ms(),
        "elapsedMs": started.elapsed().as_millis() as u64,
        "mediaToken": media_token,
    });
    LibraryBook {
        records,
        by_id,
        snapshot,
        scanned_at: Instant::now(),
    }
}

fn ensure_snapshot(force: bool) -> Value {
    if !force {
        let store = lock_library();
        if let Some(book) = &store.snapshot {
            if book.scanned_at.elapsed() < CACHE_TTL {
                return book.snapshot.clone();
            }
        }
    }
    let config = {
        let store = lock_library();
        LibraryConfig {
            manual_roots: store.config.manual_roots.clone(),
            manual_files: store.config.manual_files.clone(),
        }
    };
    let book = scan_library(&config);
    let snapshot = book.snapshot.clone();
    let mut store = lock_library();
    store.snapshot = Some(book);
    snapshot
}

fn find_record(id: &str) -> Option<Record> {
    let _ = ensure_snapshot(false);
    let store = lock_library();
    store
        .snapshot
        .as_ref()
        .and_then(|book| book.by_id.get(id).map(|index| book.records[*index].clone()))
}

fn list_projects_json(force: bool) -> Value {
    let snapshot = ensure_snapshot(force);
    if snapshot.get("ok").and_then(Value::as_bool) != Some(true) {
        return snapshot;
    }
    let mut result = snapshot;
    result["runtime"] = runtime_probe_json();
    result
}

fn project_details_json(id: &str) -> Value {
    if !is_opaque_id(id) {
        return json!({ "ok": false, "error": "WALLPAPER_PROJECT_ID_INVALID" });
    }
    let Some(record) = find_record(id) else {
        return json!({ "ok": false, "error": "WALLPAPER_PROJECT_NOT_FOUND" });
    };
    let Some(manifest) = read_project_manifest(&record.project_root) else {
        return json!({ "ok": false, "error": "WALLPAPER_PROJECT_MANIFEST_INVALID" });
    };
    let analysis = analyze_scene_properties(&manifest.value);
    let project_type = safe_project_type(
        manifest
            .value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    json!({
        "ok": true,
        "id": id,
        "title": record.title,
        "projectType": project_type,
        "workshopId": record.workshop_id,
        "propertyCount": analysis.property_count,
        "audioPropertyCount": analysis.audio_count,
        "mutedAudioPropertyCount": analysis.muted_count,
        "properties": analysis.properties,
    })
}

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

/// JS `getNativeSceneTarget`：详情 + 场景包/视频目标（原生启动路径使用）。
fn native_scene_target(id: &str) -> Result<Value, String> {
    if !is_opaque_id(id) {
        return Err("WALLPAPER_SCENE_ID_INVALID".to_string());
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
// 定时重发。这里逐字复刻这条链路；不再走「复制 project.json / 改 scene.pkg」的旧路径。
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

fn mark_audio_muted(session_id: &str, properties: &Value) -> bool {
    let mut state = lock_state();
    let Some(session) = state.session.as_mut() else {
        return false;
    };
    if session.session_id != session_id {
        return false;
    }
    session.audio_muted = true;
    session.audio_mute_command_count = session.audio_mute_command_count.saturating_add(1);
    session.mute_payload_key = properties.to_string();
    true
}

/// 原生（WASAPI 进程级）静音成功后只更新状态位，不计入 WE 属性命令次数。
fn mark_audio_muted_native(session_id: &str) {
    let mut state = lock_state();
    if let Some(session) = state.session.as_mut() {
        if session.session_id == session_id {
            session.audio_muted = true;
        }
    }
}

/// 起一个后台线程下发静音属性：按 Electron 的节奏重试到成功（最多 8 秒），
/// 成功后再按 `MUTE_REASSERT_DELAYS_MS` 定时重发，**并持续到会话结束**。
///
/// Electron 只在启动后 10 秒内重发 7 次；真机用户反馈「过一会儿没声又恢复」，说明 WE 在
/// 之后的场景重建/切模式时还会把属性重置回默认，所以这里把重发做成常驻循环（每轮之间
/// 再补一次 ~2s 间隔的下发），直到 `session_is_current` 变 false。
fn start_audio_mute_worker(
    session_id: String,
    location_title: String,
    executable: String,
    properties: Value,
) {
    let _ = std::thread::Builder::new()
        .name("mineradio-wpe-mute".to_string())
        .spawn(move || {
            let mut applied = false;
            let deadline = Instant::now() + MUTE_RETRY_DEADLINE;
            for delay in MUTE_RETRY_DELAYS_MS {
                if delay > 0 {
                    std::thread::sleep(Duration::from_millis(delay));
                }
                if !session_is_current(&session_id) || Instant::now() > deadline {
                    return;
                }
                let args = apply_properties_args(&location_title, &properties);
                if spawn_control_wait(&executable, &args, Duration::from_millis(2500)) {
                    applied = true;
                    break;
                }
            }
            if !applied || !mark_audio_muted(&session_id, &properties) {
                return;
            }
            // 常驻重申：先按 Electron 的密集节奏铺一遍，之后每 ~2s 补发一次，直到会话被替换/停止。
            loop {
                for delay in MUTE_REASSERT_DELAYS_MS {
                    std::thread::sleep(Duration::from_millis(delay));
                    if !session_is_current(&session_id) {
                        return;
                    }
                    let args = apply_properties_args(&location_title, &properties);
                    let _ = spawn_control_wait(&executable, &args, Duration::from_millis(2500));
                }
                std::thread::sleep(Duration::from_millis(2000));
                if !session_is_current(&session_id) {
                    return;
                }
                let args = apply_properties_args(&location_title, &properties);
                let _ = spawn_control_wait(&executable, &args, Duration::from_millis(2500));
            }
        });
}

/// 原生（WASAPI）静音巡逻：**从 `spawn_control` 之后立刻开始**，不等待场景窗口/合成层就绪。
///
/// 覆盖整个 Wallpaper Engine 进程族（scene/web/video 与 32/64 位进程及后代），前 12 秒按
/// 20ms 高频压制「刚召唤出来那一下漏音」，之后 200ms 重申（新音频会话不继承旧 mute）。
/// 会话被替换/停止后线程退出；解除静音由停止路径统一做。
fn start_native_mute_watcher(session_id: String) {
    let _ = std::thread::Builder::new()
        .name("mineradio-wpe-mute-wasapi".to_string())
        .spawn(move || {
            let started = Instant::now();
            loop {
                if !session_is_current(&session_id) {
                    return;
                }
                if mineradio_native::audio_mute::mute_wallpaper_audio()
                    .map(|muted| muted > 0)
                    .unwrap_or(false)
                {
                    mark_audio_muted_native(&session_id);
                }
                let interval_ms = if started.elapsed() < Duration::from_secs(12) {
                    20
                } else {
                    200
                };
                std::thread::sleep(Duration::from_millis(interval_ms));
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
    // 本会话壁纸进程族的 WASAPI mute 在停完后统一还回去（只解除被 mute 的会话；见函数末尾）。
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
    // 静音巡逻线程会在 `session_is_current` 变 false 后自行退出；这里把仍处于 mute 的
    // WE 音频会话恢复（只碰被 mute 的，不动用户自己静音的）。
    let _ = mineradio_native::audio_mute::unmute_wallpaper_audio();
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
// Win32：找窗 / 嵌入 / 解嵌 / 圆角
// ---------------------------------------------------------------------------

struct WindowSearch {
    title: String,
    found: isize,
}

fn process_image_name(pid: u32) -> String {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(handle);
        if result.is_ok() {
            String::from_utf16_lossy(&buffer[..length as usize])
        } else {
            String::new()
        }
    }
}

unsafe extern "system" fn enum_window_proc(
    hwnd: HWND,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::core::BOOL {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextW, GetWindowThreadProcessId};
    let search = &mut *(lparam.0 as *mut WindowSearch);
    let mut buffer = [0u16; 512];
    let length = GetWindowTextW(hwnd, &mut buffer);
    if length > 0 {
        let text = String::from_utf16_lossy(&buffer[..length as usize]);
        if text == search.title {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let image = process_image_name(pid).to_ascii_lowercase();
            if image.ends_with("wallpaper64.exe") || image.ends_with("wallpaper32.exe") {
                search.found = hwnd.0 as isize;
                return windows::core::BOOL(0);
            }
        }
    }
    windows::core::BOOL(1)
}

fn wait_for_scene_window(title: &str, timeout: Duration) -> Option<isize> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    let deadline = Instant::now() + timeout;
    loop {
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
        if search.found != 0 {
            return Some(search.found);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

fn embed_scene_window(
    child_raw: isize,
    host_raw: isize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    corner_radius: i32,
) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, IsWindow, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow,
        GWL_EXSTYLE, GWL_STYLE, HWND_TOP, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW,
        SW_SHOW, WS_CAPTION, WS_CHILD, WS_EX_APPWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP,
        WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
    };
    let child = HWND(child_raw as *mut core::ffi::c_void);
    let host = HWND(host_raw as *mut core::ffi::c_void);
    unsafe {
        if !IsWindow(Some(child)).as_bool() {
            return Err("WALLPAPER_ENGINE_WINDOW_GONE".to_string());
        }
        if !IsWindow(Some(host)).as_bool() {
            return Err("WALLPAPER_ENGINE_HOST_WINDOW_GONE".to_string());
        }
        let style = GetWindowLongPtrW(child, GWL_STYLE);
        let ex_style = GetWindowLongPtrW(child, GWL_EXSTYLE);
        let remove = (WS_POPUP.0
            | WS_CAPTION.0
            | WS_THICKFRAME.0
            | WS_SYSMENU.0
            | WS_MINIMIZEBOX.0
            | WS_MAXIMIZEBOX.0) as isize;
        let mut new_style = style & !remove;
        new_style |= (WS_CHILD.0 | WS_VISIBLE.0) as isize;
        SetWindowLongPtrW(child, GWL_STYLE, new_style);
        SetWindowLongPtrW(child, GWL_EXSTYLE, ex_style & !(WS_EX_APPWINDOW.0 as isize));
        let _ = SetParent(child, Some(host));
        let result = SetWindowPos(
            child,
            Some(HWND_TOP),
            x,
            y,
            width,
            height,
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        if result.is_err() {
            return Err("WALLPAPER_ENGINE_EMBED_FAILED".to_string());
        }
        let _ = ShowWindow(child, SW_SHOW);
    }
    apply_window_corner_radius(child_raw, corner_radius);
    Ok(())
}

fn apply_window_corner_radius(child_raw: isize, corner_radius: i32) {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
    let child = HWND(child_raw as *mut core::ffi::c_void);
    let preference: u32 = if corner_radius > 0 { 2 } else { 1 };
    unsafe {
        let _ = DwmSetWindowAttribute(
            child,
            DWMWINDOWATTRIBUTE(33),
            &preference as *const u32 as *const core::ffi::c_void,
            4,
        );
    }
    let border_color: u32 = 0xFFFF_FFFE;
    unsafe {
        let _ = DwmSetWindowAttribute(
            child,
            DWMWINDOWATTRIBUTE(34),
            &border_color as *const u32 as *const core::ffi::c_void,
            4,
        );
    }
}

fn unembed_scene_window(child_raw: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetParent, SetWindowLongPtrW, ShowWindow, GWL_STYLE, SW_HIDE,
        WS_CAPTION, WS_CHILD, WS_POPUP, WS_THICKFRAME, WS_VISIBLE,
    };
    let child = HWND(child_raw as *mut core::ffi::c_void);
    unsafe {
        let style = GetWindowLongPtrW(child, GWL_STYLE);
        let mut new_style = style & !((WS_CHILD.0 | WS_VISIBLE.0) as isize);
        new_style |= (WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0) as isize;
        SetWindowLongPtrW(child, GWL_STYLE, new_style);
        let _ = SetParent(child, None);
        let _ = ShowWindow(child, SW_HIDE);
    }
}

// ---------------------------------------------------------------------------
// 圆角裁切：半径跟应用外壳一致（0..120 DIP × DPI 缩放），在最大化/全屏/整桌模式下归零。
// ---------------------------------------------------------------------------

fn window_fills_monitor(host: HWND) -> bool {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(host, &mut rect).is_err() {
            return false;
        }
        let monitor = MonitorFromWindow(host, MONITOR_DEFAULTTONEAREST);
        if monitor.is_invalid() {
            return false;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        let monitor_rect = info.rcMonitor;
        rect.left <= monitor_rect.left
            && rect.top <= monitor_rect.top
            && rect.right >= monitor_rect.right
            && rect.bottom >= monitor_rect.bottom
    }
}

/// 计算宿主窗口此刻该用的壁纸合成层圆角（物理像素）。最大化为全屏/整桌模式时是 0。
fn host_corner_radius(host_hwnd: isize, wallpaper_mode: bool, desktop_mode_pinned: bool) -> u32 {
    let dip = crate::p3::window::current_corner_radius();
    // 整桌模式窗口铺满桌面，没有「窗口圆角」可言；壁纸模式窗口仍是普通浮窗，
    // 必须保留圆角——否则合成层退化成方角，页面透明时壁纸方角会露在圆角外面。
    if dip == 0 || host_hwnd == 0 || desktop_mode_pinned {
        return 0;
    }
    let host = HWND(host_hwnd as *mut core::ffi::c_void);
    unsafe {
        if !wallpaper_mode && (IsZoomed(host).as_bool() || window_fills_monitor(host)) {
            return 0;
        }
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(host);
        let scale = if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 };
        (f64::from(dip) * scale).round().clamp(0.0, 512.0) as u32
    }
}

/// 把「当前宿主圆角」推给活着的合成层（窗口在最大化/全屏/整桌模式之间切换、
/// 或用户拖圆角滑块时调用）。幂等，没有会话时什么都不做。
pub(crate) fn refresh_host_corner_radius() {
    let (host_hwnd, wallpaper_mode, desktop_mode_pinned) = {
        let state = lock_state();
        let host_hwnd = state
            .session
            .as_ref()
            .map(|session| session.host_hwnd)
            .unwrap_or(0);
        (
            host_hwnd,
            state.wallpaper_mode_enabled,
            state.desktop_mode_pinned,
        )
    };
    if host_hwnd == 0 {
        return;
    }
    let radius = host_corner_radius(host_hwnd, wallpaper_mode, desktop_mode_pinned);
    let mut state = lock_state();
    let Some(session) = state.session.as_mut() else {
        return;
    };
    if session.corner_radius == radius {
        return;
    }
    if let Some(surface) = session.surface.as_ref() {
        surface.set_corner_radius(radius);
    }
    session.corner_radius = radius;
    session.rounded = radius > 0;
}

/// 合成层探测：DWM 合成可用即说明 `wpe_surface` 能建分层窗口 + 注册缩略图。
///
/// 保留 `MINERADIO_WPE_NATIVE_EMBED=1` 作为调试强制开关（跳过探测直接走原生路径；
/// 若合成层仍创建失败，`start_native_scene` 会退回旧的 SetParent 嵌入）。
fn capture_host_ready() -> bool {
    if std::env::var("MINERADIO_WPE_NATIVE_EMBED")
        .map(|value| value == "1")
        .unwrap_or(false)
    {
        return true;
    }
    wpe_surface::composition_available()
}

// ---------------------------------------------------------------------------
// 会话状态 / 壁纸模式状态
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct VisualState {
    opacity: f64,
    position_x: f64,
    position_y: f64,
    scale: f64,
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
struct Session {
    id: String,
    session_id: String,
    source_id: String,
    host_hwnd: isize,
    width: i64,
    height: i64,
    fps: i64,
    location_title: String,
    child_hwnd: isize,
    embedded: bool,
    aligned: bool,
    rounded: bool,
    capture_ready: bool,
    dwm_active: bool,
    glass_ready: bool,
    glass_active: bool,
    /// 静音属性是否已被 WE 确认（`applyProperties` 成功返回）。
    audio_muted: bool,
    audio_mute_command_count: u32,
    /// 最近一次成功下发的静音属性 JSON（用于去重/日志）。
    mute_payload_key: String,
    /// 从 Wallpaper Engine `config.json` 读到的用户属性（已按 manifest 描述符过滤）。
    /// 与静音属性合并后由同一条 `applyProperties` 下发；空表示没有可回放的配置。
    user_properties: Map<String, Value>,
    /// 当前应用在合成层上的圆角半径（物理像素，0 = 直角）。
    corner_radius: u32,
    visual: VisualState,
    pointer: Option<(u32, u32)>,
    /// DWM 缩略图合成层（窗口模式）。`None` = 没有合成层（走 SetParent 调试路径或已销毁）。
    surface: Option<Arc<WpeSurface>>,
    /// 捕获渲染（capture-worker）会话：GDI 抓帧 + 本地 MJPEG 推流。`Some` 时走屏幕捕获模式，
    /// 不显示 DWM 缩略图（页面用 `<img src=stream_url>` 呈现壁纸画面）。
    capture: Arc<Mutex<Option<CaptureSession>>>,
}

struct WpeState {
    session: Option<Session>,
    bounds_revision: u64,
    last_bounds: Option<(i32, i32, i32, i32)>,
    minimized: Option<bool>,
    wallpaper_mode_enabled: bool,
    /// 整桌模式：窗口已挂到桌面壁纸宿主（WorkerW）下。
    desktop_mode_pinned: bool,
}

static WPE_STATE: OnceLock<Mutex<WpeState>> = OnceLock::new();

fn lock_state() -> MutexGuard<'static, WpeState> {
    WPE_STATE
        .get_or_init(|| {
            Mutex::new(WpeState {
                session: None,
                bounds_revision: 0,
                last_bounds: None,
                minimized: None,
                wallpaper_mode_enabled: false,
                desktop_mode_pinned: false,
            })
        })
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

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
    let fps = number_field(payload, "fps")
        .unwrap_or(60.0)
        .clamp(24.0, 240.0)
        .round() as i64;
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
    // 先压住现存的 WE 进程族音频（引擎核心进程常驻；上一张壁纸的残留音频会话/新会话都不
    // 继承 mute），再发开窗命令——用户要求「从刚召唤出来的那一刻就没有声音」。
    let _ = mineradio_native::audio_mute::mute_wallpaper_audio();
    if let Err(error) = spawn_control(&executable, &args) {
        clear_session(&session_id);
        return json!({ "ok": false, "error": error, "sessionId": session_id });
    }
    // 开窗命令发出后立刻起 WASAPI 巡逻（不等窗口/合成层）：新引擎进程一出现就压住。
    start_native_mute_watcher(session_id.clone());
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
                match CaptureSession::start(child_hwnd, 40, 70) {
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
            // 用户属性先放、静音属性后放：同名键（尤其 volume）永远以静音为准。
            let mute_map = mute_properties_for_id(&id);
            let mute_map = mute_map.as_object().cloned().unwrap_or_default();
            let merged_properties = mineradio_native::wpe_user_props::build_scene_property_payload(
                &mute_map,
                &ready_session.user_properties,
            );
            start_audio_mute_worker(
                session_id.clone(),
                location_title.clone(),
                executable.clone(),
                merged_properties,
            );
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
    if window.is_minimized().unwrap_or(false) {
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
    crate::p3::desktop::desktop_mode_set(app, window, enabled, Some(payload))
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
}
