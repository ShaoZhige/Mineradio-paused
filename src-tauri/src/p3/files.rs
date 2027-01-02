//! P3 桥项：文件选择/登录清理/本地曲库/FX 自动存档。
//!
//! Electron 原实现是唯一真相：`desktop/main.js` 里的 `mineradio-*` IPC 处理器、`desktop/login-windows.js`
//! 的 session 清理、`desktop/local-music-library.js` 的曲库索引与协议、`desktop/fx-autosave.js` 的
//! 自动存档、`desktop/playlist-transfer.js` 的歌单文件格式。本模块逐字段照抄那些返回结构，再补上
//! 三处 Tauri 侧无法一比一复刻的替代实现（都在注释里标了「偏差」）：
//!
//! 1. 文件选择框：Tauri 没有 rfd / tauri-plugin-dialog，用 `windows` 0.62 的
//!    `IFileOpenDialog`/`IFileSaveDialog`（COM，STA）。COM 初始化失败时降级返回与 JS 同形的
//!    `{ok:false,error}`。
//! 2. 本地曲库协议：Electron 注册了 `mineradio-local://` 特权协议；Tauri 的协议注册无法跨进程
//!    共享 Rust 内存状态，因此改用本机回环 HTTP（`http://127.0.0.1:<port>/p3/media/...`）提供同样的
//!    Range/206/CORS 行为。
//! 3. 同步 IPC：Tauri 没有同步 invoke，而桥上的 `readCurrentFxAutosaveSync` /
//!    `saveCurrentFxAutosaveSync` 是同步语义（Electron 用 `ipcRenderer.sendSync`）。这里同样用回环
//!    HTTP，由 `bridge/commands_p3_files.js` 用同步 XHR 访问；同步 XHR 在 WebView2 里是允许的
//!    （页面 origin 就是 127.0.0.1，属于同地址空间）。
//!
//! 本地曲库的标签解析不引第三方依赖，自己写最小解析器：MP3 ID3v2.3/2.4
//! （TIT2/TPE1/TALB/TLEN/USLT/APIC）与 FLAC（STREAMINFO + Vorbis comment 的 TITLE/ARTIST/ALBUM）。
//! m4a/ogg/aac/opus 只有文件名兜底；WAV 能算时长。GB18030 歌词没有解码器（无 encoding_rs 依赖），
//! 只能按 UTF-8/UTF-16 尽力解码并记一条降级（JS 用 TextDecoder('gb18030') 兜底）。
//!
//! 监听器没有 `notify` 依赖（Cargo.toml 禁改），用轮询：见 `LOCAL_LIBRARY_WATCH_POLL_INTERVAL`。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::util::{clean_text_scalar as clean_text, now_ms_u64, truncate_chars};
use tauri::{Emitter, Manager};
use windows::core::HSTRING;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, IModalWindow,
    IShellItem, IShellItemArray, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};

// ---------------------------------------------------------------------------
// 常量（逐个对应 Electron 侧的同名常量）
// ---------------------------------------------------------------------------

const LOCAL_LIBRARY_VERSION: u64 = 1;
const LOCAL_LIBRARY_FILE: &str = "local-music-library.json";
const LOCAL_LIBRARY_DIRECTORY: &str = "local-music-library";
const LOCAL_COVER_DIRECTORY: &str = "covers";
const MAX_LIBRARY_INDEX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LYRIC_BYTES: usize = 512 * 1024;
const MAX_COVER_BYTES: usize = 6 * 1024 * 1024;
const MAX_UNKNOWN_DIMENSION_COVER_BYTES: usize = 1024 * 1024;
const MAX_COVER_DIMENSION: u64 = 4096;
const MAX_COVER_PIXELS: u64 = 12 * 1024 * 1024;
const MAX_IMPORT_FILES: usize = 50_000;
const LOCAL_LIBRARY_MAX_WATCHED_DIRECTORIES: usize = 200;
const LOCAL_LIBRARY_WATCH_MAX_DEPTH: usize = 6;
/// 轮询间隔。Electron 用 chokidar；本 crate 不能新增 `notify` 依赖，所以用
/// std::thread + mtime/size 快照轮询。5 秒与 JS 侧的防抖常量（LOCAL_LIBRARY_WATCH_DEBOUNCE_MS）
/// 对齐：批量落盘的事件本来就要合并成一次同步，再快也不会让曲库更早出现新歌，只会多烧 CPU。
const LOCAL_LIBRARY_WATCH_POLL_INTERVAL: Duration = Duration::from_secs(5);
const FX_AUTOSAVE_FILE: &str = "current-fx-autosave.json";
const FX_AUTOSAVE_MAX_BYTES: usize = 12 * 1024 * 1024;
/// 用户配置汇总文件。渲染进程的 `localStorage` 里散着 close-behavior / provider-vip-audit /
/// user-fx-archives 等偏好；WebView2 的存储目录被清、或换了数据目录时这些会一起丢。这里把
/// `mineradio-` 前缀的键镜像成一份 JSON（用户配置收拢到一处），启动时再回填缺失键。
const USER_PREFS_FILE: &str = "user-prefs.json";
const USER_PREFS_MAX_BYTES: usize = 4 * 1024 * 1024;
const PLAYLIST_TRANSFER_FORMAT: &str = "mineradio-playlist";
const PLAYLIST_TRANSFER_VERSION: u64 = 1;
const PLAYLIST_TRANSFER_EXTENSION: &str = ".mineradio.json";
const PLAYLIST_TRANSFER_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const PLAYLIST_TRANSFER_MAX_TRACKS: usize = 5_000;
const EVENT_LOCAL_LIBRARY_CHANGED: &str = "p3-local-music-library-changed";
const LOOPBACK_PORT_START: u16 = 47_840;
const LOOPBACK_PORT_COUNT: u16 = 8;

/// 曲库允许入库的扩展名（与 `local-music-library.js` 的 AUDIO_MIME 一致）。
const AUDIO_EXTENSIONS: [&str; 7] = ["mp3", "flac", "wav", "ogg", "m4a", "aac", "opus"];
/// 目录监视认为「这是音乐目录」的扩展名（与 `local-library-watcher.js` 的 isSupportedAudioFile
/// 一致，比 AUDIO_MIME 多 3 个；多出来的 3 个能触发监视，但入库时会被 supportedAudioPath 丢掉，
/// 与 JS 行为一致）。
const WATCH_AUDIO_EXTENSIONS: [&str; 9] = [
    "mp3", "m4a", "flac", "wav", "aac", "ogg", "m4b", "aiff", "alac",
];

const ERR_CANCELLED_HRESULT: u32 = 0x8007_04C7;
const RPC_E_CHANGED_MODE: u32 = 0x8001_0106;
const S_FALSE: i32 = 1;

// ---------------------------------------------------------------------------
// 通用小工具
// ---------------------------------------------------------------------------

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn sha256_hex_bounded(text: &str, keep: usize) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    hex_encode(&digest)[..keep].to_string()
}

fn random_token() -> String {
    let mut buffer = [0u8; 24];
    if getrandom::fill(&mut buffer).is_err() {
        // 极端情况下（系统 RNG 不可用）退化成时间 + 进程内计数，至少保证本次运行内唯一。
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let entropy = now_ms_u64()
            ^ (std::process::id() as u64) << 32
            ^ COUNTER.fetch_add(1, Ordering::Relaxed);
        for (index, byte) in buffer.iter_mut().enumerate() {
            *byte = (entropy >> ((index % 8) * 8)) as u8;
        }
    }
    hex_encode(&buffer)
}

fn is_valid_token(value: &str) -> bool {
    value.len() == 48 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn map_str<'a>(map: &'a Map<String, Value>, key: &str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or("")
}

fn map_number(map: &Map<String, Value>, key: &str) -> f64 {
    map.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn ext_lower(path: &Path) -> String {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_supported_audio_path(path: &Path) -> bool {
    AUDIO_EXTENSIONS.contains(&ext_lower(path).as_str())
}

fn is_watch_audio_name(name: &str) -> bool {
    let extension = Path::new(name)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    WATCH_AUDIO_EXTENSIONS.contains(&extension.as_str())
}

fn is_watch_audio_path(path: &Path) -> bool {
    is_watch_audio_name(&path.to_string_lossy())
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// 与 Electron `path.resolve` 等价的绝对路径；存在的文件再走 canonicalize，让 `..`/软链
/// 归一，保证 `localFileId` 稳定。canonicalize 的 `\\?\` 前缀会去掉，输出与 JS 的路径形态一致。
fn absolute_path(path: &Path) -> PathBuf {
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let canonical = fs::canonicalize(&resolved).unwrap_or(resolved);
    strip_verbatim(canonical)
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        // 保留 UNC 形态：\\?\UNC\server\share -> \\server\share
        if let Some(unc) = rest.strip_prefix("UNC\\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        return PathBuf::from(rest);
    }
    path
}

fn path_identity(path: &Path) -> String {
    let absolute = absolute_path(path);
    if cfg!(windows) {
        absolute.to_string_lossy().to_ascii_lowercase()
    } else {
        absolute.to_string_lossy().to_string()
    }
}

fn is_path_inside(parent: &Path, child: &Path) -> bool {
    let parent_text = absolute_path(parent).to_string_lossy().to_ascii_lowercase();
    let child_text = absolute_path(child).to_string_lossy().to_ascii_lowercase();
    if parent_text.is_empty() || child_text.is_empty() || parent_text == child_text {
        return false;
    }
    let prefix = if parent_text.ends_with('\\') || parent_text.ends_with('/') {
        parent_text
    } else {
        format!("{parent_text}\\")
    };
    child_text.starts_with(&prefix)
}

fn project_root() -> PathBuf {
    // main.rs 的 locate_public_dir() 是私有的；这里只复刻「项目根」这一层：public 的父目录，
    // 用于找服务端写下的 `.qishui-cookie` / `.qishui-token`。
    if let Ok(exe) = std::env::current_exe() {
        if let Some(directory) = exe.parent() {
            for candidate in [
                directory.join("public"),
                directory.join("resources").join("public"),
            ] {
                if candidate.is_dir() {
                    if let Some(parent) = candidate.parent() {
                        return parent.to_path_buf();
                    }
                }
            }
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

/// JS 的 `${n.toString(36)}`（本地曲库 revision 的第二段就是 size.toString(36)）。
fn base36(mut value: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_string();
    }
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_else(|_| "0".to_string())
}

fn local_file_id(path: &Path) -> String {
    let identity = path_identity(path);
    sha256_hex_bounded(&identity, 24)
}

fn audio_revision(file_size: u64, mtime_ms: f64) -> String {
    let rounded = if mtime_ms.is_finite() && mtime_ms > 0.0 {
        mtime_ms.round() as u64
    } else {
        0
    };
    format!("{}-{}", base36(rounded), base36(file_size))
}

fn file_identity(path: &Path) -> (u64, f64) {
    match fs::metadata(path) {
        Ok(metadata) => {
            let size = metadata.len();
            let mtime_ms = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as f64)
                .unwrap_or(0.0);
            (size, mtime_ms)
        }
        Err(_) => (0, 0.0),
    }
}

fn sanitize_file_name(value: &str, fallback: &str) -> String {
    let mut text = String::with_capacity(value.len());
    for character in value.chars() {
        let invalid = matches!(
            character,
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
        ) || (character as u32) < 0x20;
        text.push(if invalid { ' ' } else { character });
    }
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim().trim_end_matches(['.', ' ']).to_string();
    let fallback = if fallback.is_empty() {
        "playlist"
    } else {
        fallback
    };
    let chosen = if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed
    };
    truncate_chars(&chosen, 80)
}

fn default_export_file_name(name: &str) -> String {
    format!(
        "{}{}",
        sanitize_file_name(name, "playlist"),
        PLAYLIST_TRANSFER_EXTENSION
    )
}

// ---------------------------------------------------------------------------
// Win32 文件选择框（COM STA）
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) enum DialogMode {
    OpenFile { multiple: bool },
    OpenDirectory,
    SaveFile,
}

pub(crate) enum DialogOutcome {
    Picked(Vec<PathBuf>),
    Canceled,
    Failed(String),
}

pub(crate) fn window_owner(window: &tauri::WebviewWindow) -> Option<usize> {
    window.hwnd().ok().map(|handle| handle.0 as usize)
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

/// 运行一个原生文件选择框。必须从没有 COM 公寓的线程调用（我们一律丢进
/// spawn_blocking 的阻塞线程里），`owner` 是主窗口的 HWND 裸值，避免把 tauri 的窗口句柄
/// 跨 crate 版本（tauri 用 windows 0.61，本 crate 用 0.62）传递。
pub(crate) fn pick_paths(
    owner: Option<usize>,
    mode: DialogMode,
    title: &str,
    default_name: Option<&str>,
) -> DialogOutcome {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let initialized = init.0 == 0 || init.0 == S_FALSE;
        if !initialized && init.0 as u32 != RPC_E_CHANGED_MODE {
            return DialogOutcome::Failed(format!("COM_INIT_FAILED_0x{:08X}", init.0 as u32));
        }
        let owner_hwnd = owner.map(|raw| HWND(raw as *mut core::ffi::c_void));
        let outcome = match mode {
            DialogMode::OpenFile { multiple } => {
                pick_open_file(owner_hwnd, multiple, title, default_name)
            }
            DialogMode::OpenDirectory => pick_directory(owner_hwnd, title),
            DialogMode::SaveFile => pick_save_file(owner_hwnd, title, default_name),
        };
        if initialized {
            CoUninitialize();
        }
        outcome
    }
}

unsafe fn shell_item_path(item: &IShellItem) -> Result<PathBuf, String> {
    let wide = item
        .GetDisplayName(SIGDN_FILESYSPATH)
        .map_err(|error| com_error_text(&error))?;
    let text = wide.to_string().map_err(|error| error.to_string());
    CoTaskMemFree(Some(wide.as_ptr() as *const core::ffi::c_void));
    text.map(PathBuf::from)
}

unsafe fn collect_single(dialog: &IFileDialog) -> DialogOutcome {
    match dialog.GetResult() {
        Ok(item) => match shell_item_path(&item) {
            Ok(path) => DialogOutcome::Picked(vec![path]),
            Err(error) => DialogOutcome::Failed(error),
        },
        Err(error) => DialogOutcome::Failed(com_error_text(&error)),
    }
}

unsafe fn collect_multiple(dialog: &IFileOpenDialog) -> DialogOutcome {
    let items: IShellItemArray = match dialog.GetResults() {
        Ok(items) => items,
        Err(error) => return DialogOutcome::Failed(com_error_text(&error)),
    };
    let count = match items.GetCount() {
        Ok(count) => count,
        Err(error) => return DialogOutcome::Failed(com_error_text(&error)),
    };
    let mut paths = Vec::new();
    for index in 0..count {
        match items.GetItemAt(index) {
            Ok(item) => match shell_item_path(&item) {
                Ok(path) => paths.push(path),
                Err(error) => return DialogOutcome::Failed(error),
            },
            Err(error) => return DialogOutcome::Failed(com_error_text(&error)),
        }
    }
    DialogOutcome::Picked(paths)
}

unsafe fn pick_open_file(
    owner: Option<HWND>,
    multiple: bool,
    title: &str,
    default_name: Option<&str>,
) -> DialogOutcome {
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
    let mut options = FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR;
    if multiple {
        options |= FOS_ALLOWMULTISELECT;
    }
    // 偏差：本 crate 的 windows feature 集里没有 Win32_UI_Shell_Common，IFileDialog::SetFileTypes
    // 被 cfg 掉，无法按扩展名过滤文件类型；调用方靠返回后自己校验扩展名兜底。
    let _ = file_dialog.SetOptions(options);
    if let Some(name) = default_name.filter(|name| !name.is_empty()) {
        let _ = file_dialog.SetFileName(&HSTRING::from(name));
    }
    let modal: &IModalWindow = (&dialog).into();
    match modal.Show(owner) {
        Ok(()) => {
            if multiple {
                collect_multiple(&dialog)
            } else {
                collect_single(file_dialog)
            }
        }
        Err(error) if is_cancelled(&error) => DialogOutcome::Canceled,
        Err(error) => DialogOutcome::Failed(com_error_text(&error)),
    }
}

unsafe fn pick_save_file(
    owner: Option<HWND>,
    title: &str,
    default_name: Option<&str>,
) -> DialogOutcome {
    let dialog: IFileSaveDialog = match CoCreateInstance(
        &FileSaveDialog,
        None::<&windows::core::IUnknown>,
        CLSCTX_INPROC_SERVER,
    ) {
        Ok(dialog) => dialog,
        Err(error) => return DialogOutcome::Failed(com_error_text(&error)),
    };
    let file_dialog: &IFileDialog = (&dialog).into();
    let _ = file_dialog.SetTitle(&HSTRING::from(title));
    let _ = file_dialog.SetOptions(
        FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR | FOS_OVERWRITEPROMPT,
    );
    if let Some(name) = default_name.filter(|name| !name.is_empty()) {
        let _ = file_dialog.SetFileName(&HSTRING::from(name));
    }
    let modal: &IModalWindow = (&dialog).into();
    match modal.Show(owner) {
        Ok(()) => collect_single(file_dialog),
        Err(error) if is_cancelled(&error) => DialogOutcome::Canceled,
        Err(error) => DialogOutcome::Failed(com_error_text(&error)),
    }
}

unsafe fn pick_directory(owner: Option<HWND>, title: &str) -> DialogOutcome {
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
    let _ = file_dialog
        .SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR);
    let modal: &IModalWindow = (&dialog).into();
    match modal.Show(owner) {
        Ok(()) => collect_single(file_dialog),
        Err(error) if is_cancelled(&error) => DialogOutcome::Canceled,
        Err(error) => DialogOutcome::Failed(com_error_text(&error)),
    }
}

pub(crate) async fn run_blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())
}

fn dialog_canceled() -> Value {
    json!({ "ok": false, "canceled": true })
}

fn dialog_failed(message: String) -> Value {
    json!({ "ok": false, "error": message })
}

// ---------------------------------------------------------------------------
// 登录清理
// ---------------------------------------------------------------------------

fn provider_domains(provider: &str) -> Option<&'static [&'static str]> {
    match provider {
        "netease" => Some(&["163.com", "music.163.com", "netease.com"]),
        "qq" => Some(&["qq.com", "qqmusic.qq.com"]),
        "kugou" => Some(&["kugou.com"]),
        _ => None,
    }
}

fn domain_matches(domain: &str, suffixes: &[&str]) -> bool {
    let host = domain.trim_start_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    suffixes
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

/// 对应 Electron `login-windows.js` 的 `clear*MusicLoginSession()`：清掉该 provider 域下的
/// cookie。JS 还会清 partition 的 localstorage/indexdb/cachestorage；Tauri 只有单一 WebView2
/// profile，无法按 provider 分区清理（偏差，见模块注释），能清的是 cookie。
fn clear_provider_cookies(window: &tauri::WebviewWindow, provider: &str) -> Value {
    let Some(domains) = provider_domains(provider) else {
        return json!({ "ok": false, "error": "UNKNOWN_PROVIDER" });
    };
    let cookies = match window.cookies() {
        Ok(cookies) => cookies,
        Err(error) => return json!({ "ok": false, "error": error.to_string() }),
    };
    for cookie in cookies {
        if domain_matches(cookie.domain().unwrap_or(""), domains) {
            let _ = window.delete_cookie(cookie);
        }
    }
    // 官方登录窗口现在每个 provider 一份独立 WebView2 目录（见 `login_window.rs`），
    // 主窗口的 jar 清不到那里：把目录整个删掉，下次开窗就是干净状态。窗口当前没开时
    // 才删得掉；删不掉（目录被占用）不算失败，JS 那边的语义本来也是 best-effort。
    if let Some(login_provider) = mineradio_core::login_window::LoginProvider::from_key(provider) {
        // 新位置：`<data>\webview\login\<provider>`。
        if let Some(base) = window
            .app_handle()
            .try_state::<crate::WebviewEnv>()
            .and_then(|env| env.login_base.clone())
        {
            let _ = fs::remove_dir_all(base.join(login_provider.data_dir_name()));
        }
        // 旧位置（data 目录启用之前）：`%LOCALAPPDATA%\<identifier>\EBWebView\<provider>`。
        // 顺手清掉残留，免得旧登录态在切换版本时阴魂不散。
        if let Ok(local) = window.app_handle().path().app_local_data_dir() {
            let dir = local.join("EBWebView").join(login_provider.data_dir_name());
            let _ = fs::remove_dir_all(&dir);
        }
    }
    json!({ "ok": true })
}

fn qishui_file_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = env_path("QISHUI_COOKIE_FILE") {
        paths.push(path);
    }
    if let Some(path) = env_path("QISHUI_TOKEN_FILE") {
        paths.push(path);
    }
    let root = project_root();
    paths.push(root.join(".qishui-cookie"));
    paths.push(root.join(".qishui-token"));
    let user_data = crate::storage::data_root_or_temp();
    paths.push(user_data.join(".qishui-cookie"));
    paths.push(user_data.join(".qishui-token"));
    paths
}

/// 对应 Electron `clearQishuiMusicLoginSession()` 的文件部分：把 cookie/token 文件截断成空文件
/// （保留文件本身）。QR 登录的内存槽在服务端进程里，Tauri 侧拿不到句柄；桥接补丁会先尝试服务端
/// 同源的 `/api/qishui/logout`（它同时清槽 + 截断文件），失败才回退到这里。
fn truncate_qishui_files(paths: &[PathBuf]) -> Value {
    for path in paths {
        if path.is_file() {
            let _ = fs::write(path, b"");
        }
    }
    json!({ "ok": true })
}

fn login_cookie_meta(provider: &str) -> Option<(&'static str, Vec<PathBuf>)> {
    let user_data = crate::storage::data_root_or_temp();
    let cookie_file = |env_name: &str, file_name: &str| {
        let mut files = Vec::new();
        if let Some(path) = env_path(env_name) {
            files.push(path);
        }
        files.push(user_data.join(file_name));
        files
    };
    match provider {
        "netease" => Some(("网易云音乐", cookie_file("COOKIE_FILE", ".cookie"))),
        "qq" => Some(("QQ音乐", cookie_file("QQ_COOKIE_FILE", ".qq-cookie"))),
        "kugou" => Some((
            "酷狗音乐",
            cookie_file("KUGOU_COOKIE_FILE", ".kugou-cookie"),
        )),
        "qishui" => {
            let mut files = cookie_file("QISHUI_COOKIE_FILE", ".qishui-cookie");
            files.extend(cookie_file("QISHUI_TOKEN_FILE", ".qishui-token"));
            Some(("汽水音乐", files))
        }
        "spotify" => Some((
            "Spotify",
            cookie_file("SPOTIFY_TOKEN_FILE", ".spotify-token.json"),
        )),
        _ => None,
    }
}

#[derive(Debug)]
enum CookieExportError {
    NotFound,
    Encrypted,
    Io(String),
}

fn read_exportable_cookie(files: &[PathBuf]) -> Result<String, CookieExportError> {
    for path in files {
        if !path.is_file() {
            continue;
        }
        let text =
            fs::read_to_string(path).map_err(|error| CookieExportError::Io(error.to_string()))?;
        if text.trim().is_empty() {
            continue;
        }
        let trimmed = text.trim_start();
        // desktop/credential-store.js：加密 envelope 是 `MR1` + base64(iv|tag|ciphertext)
        // （AES-256-GCM）或 `MRK1:` + base64（DPAPI）。本 crate 没有这两个依赖，解不开，
        // 与 JS 不同不能导出明文（偏差）。
        if trimmed.starts_with("MR1") || trimmed.starts_with("MRK1:") {
            return Err(CookieExportError::Encrypted);
        }
        return Ok(text);
    }
    Err(CookieExportError::NotFound)
}

fn export_login_cookie_value(provider: &str) -> Value {
    let Some((label, files)) = login_cookie_meta(provider) else {
        return json!({ "ok": false, "error": "UNKNOWN_PROVIDER" });
    };
    let cookie = match read_exportable_cookie(&files) {
        Ok(cookie) => cookie,
        Err(CookieExportError::NotFound) => {
            return json!({ "ok": false, "error": "COOKIE_NOT_FOUND" })
        }
        Err(CookieExportError::Encrypted) => {
            return json!({
                "ok": false,
                "error": "COOKIE_EXPORT_ENCRYPTED_UNSUPPORTED",
                "message": "登录凭据是加密存储的，Tauri 外壳无法解密导出",
            })
        }
        Err(CookieExportError::Io(message)) => return json!({ "ok": false, "error": message }),
    };
    let export_directory = crate::storage::data_root_or_temp().join("exports");
    if let Err(error) = fs::create_dir_all(&export_directory) {
        return json!({ "ok": false, "error": error.to_string() });
    }
    let unsafe_name = format!("{label}_登录cookie.txt");
    let mut safe_name = String::with_capacity(unsafe_name.len());
    for character in unsafe_name.chars() {
        if matches!(
            character,
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
        ) {
            safe_name.push('-');
        } else {
            safe_name.push(character);
        }
    }
    let file_path = export_directory.join(safe_name);
    match fs::write(&file_path, cookie.as_bytes()) {
        Ok(()) => json!({ "ok": true, "filePath": file_path.to_string_lossy() }),
        Err(error) => json!({ "ok": false, "error": error.to_string() }),
    }
}

// ---------------------------------------------------------------------------
// JSON 文件 / 歌单文件
// ---------------------------------------------------------------------------

fn sanitize_export_default_name(name: &str) -> String {
    let trimmed = name.trim();
    let base = if trimmed.is_empty() {
        "mineradio-export.json"
    } else {
        trimmed
    };
    let mut sanitized: String = base
        .chars()
        .map(|character| {
            if matches!(
                character,
                '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            ) || (character as u32) < 0x20
            {
                '-'
            } else {
                character
            }
        })
        .collect();
    sanitized = sanitized.trim_matches(['.', ' ']).to_string();
    if sanitized.is_empty() {
        "mineradio-export.json".to_string()
    } else {
        truncate_chars(&sanitized, 120)
    }
}

fn normalize_root_path(path: &Path) -> String {
    let raw = path.to_string_lossy().trim().to_string();
    let resolved = if raw.is_empty() {
        crate::storage::data_root_or_temp().join("cache")
    } else {
        absolute_path(Path::new(&raw))
    };
    resolved.to_string_lossy().to_string()
}

/// 歌单导出 payload（对应 `desktop/playlist-transfer.js` 的 buildTransferPayload）。
fn build_transfer_payload(name: &str, tracks: &[Value]) -> Value {
    let mut cleaned: Vec<Value> = Vec::new();
    let mut identities: BTreeSet<String> = BTreeSet::new();
    let mut skipped_invalid = 0u64;
    let mut skipped_duplicate = 0u64;
    for track in tracks.iter().take(PLAYLIST_TRANSFER_MAX_TRACKS) {
        match crate::playlists::sanitize_track(track) {
            None => skipped_invalid += 1,
            Some(sanitized) => {
                let identity = crate::playlists::track_identity(&sanitized);
                if !identity.is_empty() && !identities.insert(identity) {
                    skipped_duplicate += 1;
                    continue;
                }
                cleaned.push(sanitized);
            }
        }
    }
    json!({
        "format": PLAYLIST_TRANSFER_FORMAT,
        "version": PLAYLIST_TRANSFER_VERSION,
        "name": truncate_chars(name.trim(), 80),
        "exportedAt": now_ms_u64(),
        "count": cleaned.len(),
        "tracks": cleaned,
        "total": cleaned.len(),
        "skippedInvalid": skipped_invalid,
        "skippedDuplicate": skipped_duplicate,
    })
}

/// 解析歌单文件（对应 `parseTransferPayload`）。
fn parse_transfer_payload(text: &str) -> Value {
    let parsed: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => {
            return json!({
                "ok": false,
                "error": "PLAYLIST_TRANSFER_INVALID_JSON",
                "tracks": [],
            })
        }
    };
    if !parsed.is_object() {
        return json!({
            "ok": false,
            "error": "PLAYLIST_TRANSFER_INVALID_JSON",
            "tracks": [],
        });
    }
    if let Some(format) = parsed.get("format").and_then(Value::as_str) {
        if format != PLAYLIST_TRANSFER_FORMAT {
            return json!({
                "ok": false,
                "error": "PLAYLIST_TRANSFER_FOREIGN_FORMAT",
                "tracks": [],
            });
        }
    }
    let sources = match parsed.get("tracks").and_then(Value::as_array) {
        Some(tracks) => tracks,
        None => {
            return json!({
                "ok": false,
                "error": "PLAYLIST_TRANSFER_NO_TRACKS",
                "tracks": [],
            })
        }
    };
    let mut tracks: Vec<Value> = Vec::new();
    let mut identities: BTreeSet<String> = BTreeSet::new();
    let mut skipped_invalid = 0u64;
    let mut skipped_local = 0u64;
    let mut skipped_duplicate = 0u64;
    for source in sources.iter().take(PLAYLIST_TRANSFER_MAX_TRACKS) {
        let Some(track) = crate::playlists::sanitize_track(source) else {
            skipped_invalid += 1;
            continue;
        };
        let provider = track.get("provider").and_then(Value::as_str).unwrap_or("");
        if provider == "local" {
            skipped_local += 1;
            continue;
        }
        let identity = crate::playlists::track_identity(&track);
        if !identity.is_empty() && !identities.insert(identity) {
            skipped_duplicate += 1;
            continue;
        }
        tracks.push(track);
    }
    let name = clean_text(parsed.get("name"), "", 80);
    json!({
        "ok": true,
        "name": name,
        "tracks": tracks,
        "total": tracks.len(),
        "skippedInvalid": skipped_invalid,
        "skippedLocal": skipped_local,
        "skippedDuplicate": skipped_duplicate,
        "truncated": sources.len() > PLAYLIST_TRANSFER_MAX_TRACKS,
    })
}

fn transfer_file_name_from_path(path: &Path) -> String {
    let mut name = file_name_of(path);
    for suffix in [PLAYLIST_TRANSFER_EXTENSION, ".json"] {
        if name.to_ascii_lowercase().ends_with(suffix) {
            name.truncate(name.len() - suffix.len());
            break;
        }
    }
    name
}

fn read_transfer_file(path: &Path) -> Result<String, String> {
    let metadata = fs::metadata(path).map_err(|_| "PLAYLIST_TRANSFER_NOT_A_FILE".to_string())?;
    if !metadata.is_file() {
        return Err("PLAYLIST_TRANSFER_NOT_A_FILE".to_string());
    }
    if metadata.len() > PLAYLIST_TRANSFER_MAX_FILE_BYTES {
        return Err("PLAYLIST_TRANSFER_TOO_LARGE".to_string());
    }
    fs::read_to_string(path).map_err(|_| "PLAYLIST_TRANSFER_NOT_A_FILE".to_string())
}

// ---------------------------------------------------------------------------
// 媒体标签解析：MP3 ID3v2 / FLAC（无第三方依赖）
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct ParsedTags {
    title: String,
    artist: String,
    album: String,
    duration: f64,
    lyric: String,
    cover: Option<(Vec<u8>, String)>,
}

fn decode_lyric_buffer(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).to_string();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16(&bytes[2..], true);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16(&bytes[2..], false);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        // 偏差：JS 用 TextDecoder('gb18030') 兜底，本 crate 没有该解码器，只能用 lossy UTF-8。
        Err(_) => String::from_utf8_lossy(bytes).to_string(),
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn trim_text(text: &str) -> String {
    let at_nul = text.split('\0').next().unwrap_or(text);
    at_nul.trim().to_string()
}

fn decode_id3_text(encoding: u8, bytes: &[u8]) -> Option<String> {
    let text = match encoding {
        0 => bytes.iter().map(|byte| *byte as char).collect::<String>(),
        1 => {
            if bytes.starts_with(&[0xFF, 0xFE]) {
                decode_utf16(&bytes[2..], true)
            } else if bytes.starts_with(&[0xFE, 0xFF]) {
                decode_utf16(&bytes[2..], false)
            } else {
                decode_utf16(bytes, true)
            }
        }
        2 => decode_utf16(bytes, false),
        3 => String::from_utf8_lossy(bytes).to_string(),
        _ => return None,
    };
    Some(trim_text(&text))
}

/// 跳过 ID3 文本里的终止符，返回正文起始位置。encoding 1 用 2 字节终止符。
fn skip_terminated(bytes: &[u8], encoding: u8) -> usize {
    if encoding == 1 || encoding == 2 {
        let mut index = 0;
        while index + 1 < bytes.len() {
            if bytes[index] == 0 && bytes[index + 1] == 0 {
                return index + 2;
            }
            index += 2;
        }
        bytes.len()
    } else {
        match bytes.iter().position(|byte| *byte == 0) {
            Some(index) => index + 1,
            None => bytes.len(),
        }
    }
}

fn syncsafe_to_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < 4 {
        return None;
    }
    Some(
        ((bytes[0] as u32 & 0x7F) << 21)
            | ((bytes[1] as u32 & 0x7F) << 14)
            | ((bytes[2] as u32 & 0x7F) << 7)
            | (bytes[3] as u32 & 0x7F),
    )
}

fn read_mp3_tags(bytes: &[u8]) -> Option<ParsedTags> {
    let mut tags = ParsedTags::default();
    let mut id3: Option<(u8, usize, usize)> = None;
    if bytes.len() >= 10 && &bytes[0..3] == b"ID3" {
        let major = bytes[3];
        let flags = bytes[5];
        let size = syncsafe_to_u32(&bytes[6..10])? as usize;
        let mut offset = 10usize;
        if flags & 0x40 != 0 {
            // ID3v2.4 的扩展头（扩展头本身是 syncsafe 尺寸）。
            if major >= 4 {
                let ext_size = syncsafe_to_u32(bytes.get(offset..offset + 4)?)? as usize;
                offset += ext_size.max(4);
            } else {
                let ext_size = bytes.get(offset..offset + 4).map(|slice| {
                    u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize
                })?;
                offset += ext_size + 4;
            }
        }
        let end = (offset + size).min(bytes.len());
        id3 = Some((major, offset, end));
    }
    if let Some((major, mut offset, end)) = id3 {
        while offset + 10 <= end {
            let frame_id = &bytes[offset..offset + 4];
            if frame_id[0] == 0 {
                break;
            }
            let frame_size = if major >= 4 {
                syncsafe_to_u32(&bytes[offset + 4..offset + 8])? as usize
            } else {
                u32::from_be_bytes([
                    bytes[offset + 4],
                    bytes[offset + 5],
                    bytes[offset + 6],
                    bytes[offset + 7],
                ]) as usize
            };
            let body_start = offset + 10;
            if frame_size == 0 || body_start + frame_size > end {
                break;
            }
            let body = &bytes[body_start..body_start + frame_size];
            match frame_id {
                b"TIT2" => {
                    if !body.is_empty() {
                        if let Some(text) = decode_id3_text(body[0], &body[1..]) {
                            tags.title = text;
                        }
                    }
                }
                b"TPE1" => {
                    if !body.is_empty() {
                        if let Some(text) = decode_id3_text(body[0], &body[1..]) {
                            tags.artist = text;
                        }
                    }
                }
                b"TALB" => {
                    if !body.is_empty() {
                        if let Some(text) = decode_id3_text(body[0], &body[1..]) {
                            tags.album = text;
                        }
                    }
                }
                b"TLEN" => {
                    if !body.is_empty() {
                        if let Some(text) = decode_id3_text(body[0], &body[1..]) {
                            if let Ok(milliseconds) = text.trim().parse::<f64>() {
                                tags.duration = milliseconds / 1000.0;
                            }
                        }
                    }
                }
                b"USLT" => {
                    if body.len() > 4 {
                        let encoding = body[0];
                        let body_rest = &body[4..];
                        let skip = skip_terminated(body_rest, encoding);
                        if skip < body_rest.len() {
                            if let Some(text) = decode_id3_text(encoding, &body_rest[skip..]) {
                                if !text.is_empty() {
                                    tags.lyric = text;
                                }
                            }
                        }
                    }
                }
                b"APIC" if body.len() > 4 => {
                    let encoding = body[0];
                    let rest = &body[1..];
                    let mime_end = rest.iter().position(|byte| *byte == 0).unwrap_or(0);
                    let mime = String::from_utf8_lossy(&rest[..mime_end]).to_lowercase();
                    let after_mime = if mime_end + 1 < rest.len() {
                        &rest[mime_end + 1..]
                    } else {
                        &[]
                    };
                    let picture = if after_mime.len() > 1 {
                        &after_mime[1..]
                    } else {
                        &[]
                    };
                    let skip = skip_terminated(picture, encoding);
                    if skip < picture.len() {
                        tags.cover = Some((picture[skip..].to_vec(), normalize_image_mime(&mime)));
                    }
                }
                _ => {}
            }
            offset = body_start + frame_size;
        }
    }
    if tags.title.is_empty()
        && tags.artist.is_empty()
        && tags.album.is_empty()
        && tags.duration == 0.0
        && tags.lyric.is_empty()
    {
        None
    } else {
        Some(tags)
    }
}

fn normalize_image_mime(mime: &str) -> String {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/jpg" | "image/jpeg" => "image/jpeg".to_string(),
        "image/png" => "image/png".to_string(),
        "image/webp" => "image/webp".to_string(),
        "image/gif" => "image/gif".to_string(),
        "image/bmp" => "image/bmp".to_string(),
        other => other.to_string(),
    }
}

fn read_flac_tags(bytes: &[u8]) -> Option<ParsedTags> {
    if bytes.len() < 4 || &bytes[0..4] != b"fLaC" {
        return None;
    }
    let mut tags = ParsedTags::default();
    let mut offset = 4usize;
    let mut saw_block = false;
    loop {
        if offset + 4 > bytes.len() {
            break;
        }
        let header = bytes[offset];
        let last = header & 0x80 != 0;
        let kind = header & 0x7F;
        let length =
            u32::from_be_bytes([0, bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
                as usize;
        let body_start = offset + 4;
        if body_start + length > bytes.len() {
            break;
        }
        let body = &bytes[body_start..body_start + length];
        match kind {
            0 => {
                // STREAMINFO：采样率/声道/位深/总样本数打包在 8 字节里（见 FLAC 规范）。
                if body.len() >= 18 {
                    let packed = u64::from_be_bytes([
                        body[10], body[11], body[12], body[13], body[14], body[15], body[16],
                        body[17],
                    ]);
                    let sample_rate = (packed >> 44) & 0xF_FFFF;
                    let total_samples = packed & 0xF_FFFF_FFFF;
                    if sample_rate > 0 {
                        tags.duration = total_samples as f64 / sample_rate as f64;
                        saw_block = true;
                    }
                }
            }
            4 if parse_vorbis_comment(body, &mut tags) => {
                saw_block = true;
            }
            _ => {}
        }
        offset = body_start + length;
        if last {
            break;
        }
    }
    if saw_block {
        Some(tags)
    } else {
        None
    }
}

fn parse_vorbis_comment(body: &[u8], tags: &mut ParsedTags) -> bool {
    let mut offset = 0usize;
    if body.len() < 4 {
        return false;
    }
    let vendor_length = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
    offset += 4;
    if offset + vendor_length + 4 > body.len() {
        return false;
    }
    offset += vendor_length;
    let count = u32::from_le_bytes([
        body[offset],
        body[offset + 1],
        body[offset + 2],
        body[offset + 3],
    ]) as usize;
    offset += 4;
    let mut parsed_any = false;
    for _ in 0..count {
        if offset + 4 > body.len() {
            break;
        }
        let length = u32::from_le_bytes([
            body[offset],
            body[offset + 1],
            body[offset + 2],
            body[offset + 3],
        ]) as usize;
        offset += 4;
        if offset + length > body.len() {
            break;
        }
        let entry = String::from_utf8_lossy(&body[offset..offset + length]).to_string();
        offset += length;
        if let Some((key, value)) = entry.split_once('=') {
            match key.trim().to_ascii_uppercase().as_str() {
                "TITLE" => tags.title = value.trim().to_string(),
                "ARTIST" => tags.artist = value.trim().to_string(),
                "ALBUM" => tags.album = value.trim().to_string(),
                _ => {}
            }
            parsed_any = true;
        }
    }
    parsed_any
}

fn read_wav_duration(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut byte_rate = 0u32;
    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let body_start = offset + 8;
        if chunk_id == b"fmt " && chunk_size >= 16 && body_start + 16 <= bytes.len() {
            byte_rate = u32::from_le_bytes([
                bytes[body_start + 8],
                bytes[body_start + 9],
                bytes[body_start + 10],
                bytes[body_start + 11],
            ]);
        } else if chunk_id == b"data" {
            let data_size = chunk_size as u32;
            if byte_rate > 0 {
                return Some(data_size as f64 / byte_rate as f64);
            }
        }
        offset = body_start + chunk_size + (chunk_size % 2);
    }
    None
}

fn parse_audio_tags(path: &Path) -> Result<ParsedTags, String> {
    let extension = ext_lower(path);
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    let tags = match extension.as_str() {
        "mp3" => read_mp3_tags(&bytes),
        "flac" => read_flac_tags(&bytes),
        "wav" => read_wav_duration(&bytes).map(|duration| ParsedTags {
            duration,
            ..ParsedTags::default()
        }),
        _ => None,
    };
    tags.ok_or_else(|| "METADATA_UNSUPPORTED_FORMAT".to_string())
}

// ---------------------------------------------------------------------------
// 封面预算/尺寸（对应 local-music-library.js 的 coverWithinBudget / embeddedImageDimensions）
// ---------------------------------------------------------------------------

fn cover_extension(mime: &str) -> Option<&'static str> {
    match mime {
        "image/jpeg" => Some(".jpg"),
        "image/png" => Some(".png"),
        "image/webp" => Some(".webp"),
        "image/gif" => Some(".gif"),
        "image/bmp" => Some(".bmp"),
        _ => None,
    }
}

fn cover_mime_for_extension(extension: &str) -> Option<&'static str> {
    match extension.to_ascii_lowercase().as_str() {
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".png" => Some("image/png"),
        ".webp" => Some("image/webp"),
        ".gif" => Some("image/gif"),
        ".bmp" => Some("image/bmp"),
        _ => None,
    }
}

fn image_dimensions(data: &[u8]) -> Option<(u64, u64)> {
    // PNG
    if data.len() >= 24 && data.starts_with(&[0x89, b'P', b'N', b'G']) {
        let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]) as u64;
        let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]) as u64;
        return Some((width, height));
    }
    // GIF
    if data.len() >= 10 && (data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")) {
        let width = u16::from_le_bytes([data[6], data[7]]) as u64;
        let height = u16::from_le_bytes([data[8], data[9]]) as u64;
        return Some((width, height));
    }
    // BMP
    if data.len() >= 26 && data.starts_with(b"BM") {
        let width =
            i32::from_le_bytes([data[18], data[19], data[20], data[21]]).unsigned_abs() as u64;
        let height =
            i32::from_le_bytes([data[22], data[23], data[24], data[25]]).unsigned_abs() as u64;
        return Some((width, height));
    }
    // JPEG：扫 SOFn 标记。
    if data.len() >= 4 && data.starts_with(&[0xFF, 0xD8]) {
        let mut offset = 2usize;
        while offset + 9 < data.len() {
            if data[offset] != 0xFF {
                offset += 1;
                continue;
            }
            let marker = data[offset + 1];
            let is_sof = (0xC0..=0xC3).contains(&marker)
                || (0xC5..=0xC7).contains(&marker)
                || (0xC9..=0xCB).contains(&marker)
                || (0xCD..=0xCF).contains(&marker);
            if is_sof {
                let height = u16::from_be_bytes([data[offset + 5], data[offset + 6]]) as u64;
                let width = u16::from_be_bytes([data[offset + 7], data[offset + 8]]) as u64;
                return Some((width, height));
            }
            let segment_length = u16::from_be_bytes([data[offset + 2], data[offset + 3]]) as usize;
            offset += 2 + segment_length;
        }
        return None;
    }
    // WebP（VP8/VP8L/VP8X）
    if data.len() >= 30 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        if &data[12..16] == b"VP8 " {
            let width = u16::from_le_bytes([data[26], data[27]]) as u64 & 0x3FFF;
            let height = u16::from_le_bytes([data[28], data[29]]) as u64 & 0x3FFF;
            return Some((width, height));
        }
        if &data[12..16] == b"VP8L" {
            let bits = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
            let width = (bits & 0x3FFF) as u64 + 1;
            let height = ((bits >> 14) & 0x3FFF) as u64 + 1;
            return Some((width, height));
        }
        if &data[12..16] == b"VP8X" {
            let width = u32::from_le_bytes([data[24], data[25], data[26], data[27]]) as u64 + 1;
            let height = u32::from_le_bytes([data[28], data[29], data[30], data[31]]) as u64 + 1;
            return Some((width, height));
        }
    }
    None
}

fn cover_within_budget(data: &[u8], mime: &str) -> bool {
    if data.is_empty() || data.len() > MAX_COVER_BYTES || cover_extension(mime).is_none() {
        return false;
    }
    match image_dimensions(data) {
        Some((width, height)) => {
            width > 0
                && height > 0
                && width <= MAX_COVER_DIMENSION
                && height <= MAX_COVER_DIMENSION
                && width.saturating_mul(height) <= MAX_COVER_PIXELS
        }
        None => data.len() <= MAX_UNKNOWN_DIMENSION_COVER_BYTES,
    }
}

// ---------------------------------------------------------------------------
// 本地曲库索引
// ---------------------------------------------------------------------------

fn library_directory(base: &Path) -> PathBuf {
    base.join(LOCAL_LIBRARY_DIRECTORY)
}

fn cover_directory(base: &Path) -> PathBuf {
    library_directory(base).join(LOCAL_COVER_DIRECTORY)
}

fn index_path(base: &Path) -> PathBuf {
    base.join(LOCAL_LIBRARY_FILE)
}

#[derive(Clone)]
struct Library {
    media_token: String,
    records: Vec<Map<String, Value>>,
}

fn new_library(media_token: Option<String>) -> Library {
    Library {
        media_token: media_token
            .filter(|token| is_valid_token(token))
            .unwrap_or_else(random_token),
        records: Vec::new(),
    }
}

fn record_from_source(source: &Value, covers_directory: &Path) -> Option<Map<String, Value>> {
    let audio_path = source
        .get("audioPath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if audio_path.is_empty() {
        return None;
    }
    let audio_path = PathBuf::from(audio_path);
    if !audio_path.is_absolute() || !is_supported_audio_path(&audio_path) {
        return None;
    }
    let audio_path = absolute_path(&audio_path);
    let id = clean_text(source.get("id"), "", 64).to_ascii_lowercase();
    if id.len() != 24
        || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
        || id != local_file_id(&audio_path)
    {
        return None;
    }
    let cover_path_text = source
        .get("coverPath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let cover_path = if cover_path_text.is_empty() {
        String::new()
    } else {
        let candidate = absolute_path(Path::new(cover_path_text));
        if is_path_inside(covers_directory, &candidate)
            && cover_mime_for_extension(&format!(".{}", ext_lower(&candidate))).is_some()
        {
            candidate.to_string_lossy().to_string()
        } else {
            String::new()
        }
    };
    let mut record = Map::new();
    let _ = record.insert("id".to_string(), Value::String(id));
    let _ = record.insert(
        "audioPath".to_string(),
        Value::String(audio_path.to_string_lossy().to_string()),
    );
    let _ = record.insert(
        "relativePath".to_string(),
        Value::String(clean_text(
            source.get("relativePath"),
            &file_name_of(&audio_path),
            2000,
        )),
    );
    let _ = record.insert(
        "name".to_string(),
        Value::String(clean_text(
            source.get("name"),
            &Path::new(&file_name_of(&audio_path))
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_default(),
            1000,
        )),
    );
    let _ = record.insert(
        "artist".to_string(),
        Value::String(clean_text(source.get("artist"), "本地文件", 1000)),
    );
    let _ = record.insert(
        "album".to_string(),
        Value::String(clean_text(source.get("album"), "", 1000)),
    );
    let _ = record.insert(
        "duration".to_string(),
        json!(source
            .get("duration")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0)),
    );
    let _ = record.insert(
        "size".to_string(),
        json!(source
            .get("size")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0)),
    );
    let _ = record.insert(
        "mtimeMs".to_string(),
        json!(source
            .get("mtimeMs")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0)),
    );
    let _ = record.insert(
        "revision".to_string(),
        Value::String(clean_text(source.get("revision"), "", 100)),
    );
    let _ = record.insert("coverPath".to_string(), Value::String(cover_path));
    let _ = record.insert(
        "coverMime".to_string(),
        Value::String(clean_text(source.get("coverMime"), "", 100)),
    );
    let _ = record.insert(
        "lyric".to_string(),
        Value::String(clean_text(source.get("lyric"), "", MAX_LYRIC_BYTES)),
    );
    let _ = record.insert(
        "lyricSource".to_string(),
        Value::String(match source.get("lyricSource").and_then(Value::as_str) {
            Some("sidecar") => "sidecar".to_string(),
            Some("embedded") => "embedded".to_string(),
            _ => String::new(),
        }),
    );
    let _ = record.insert(
        "importedAt".to_string(),
        json!(source
            .get("importedAt")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0)),
    );
    Some(record)
}

// ---------------------------------------------------------------------------
// 曲库索引缓存（性能优化，语义与每次从磁盘重读完全一致）
// ---------------------------------------------------------------------------
//
// 旧实现每次 list / media / lyric / watcher tick / import / remove 都把整份索引
// （1 万首约 4.5MB）重新读盘、serde 解析、逐条 record_from_source（每条还要 canonicalize）。
// 曲库播放列表可能每秒都调 listLocalMusicLibrary，media 请求更是每个音频 Range 请求一次，
// 这样每个请求都要几百毫秒到一秒。
//
// 这里按索引文件的 (exists, len, mtime) 指纹缓存解析好的内存库；指纹一变（外部改写、其他
// 实例写入、原子替换）就重读。写路径 `save_library_owned` 成功后直接把刚写的库装回缓存。
// 命中时 `load_library_cached` 只是一次 metadata + 一次哈希表查找。

/// 曲库索引缓存条目上限（正常只有一个 data root；测试会为每个用例建不同 base）。
const LIBRARY_CACHE_CAPACITY: usize = 16;
/// 目录存在性缓存：目录 mtime 变化（增删/改名）立即失效；TTL 只是给不维护目录 mtime 的
/// 文件系统兜底，保证最坏情况下 5 秒内可见（与 watcher 轮询间隔一致）。
const EXISTENCE_CACHE_TTL: Duration = Duration::from_secs(5);
const EXISTENCE_CACHE_CAPACITY: usize = 1024;
/// 目录缓存只对「mtime 已至少 2 秒没动」的目录启用（原因见 `directory_mtime_state`）。
const STABLE_DIRECTORY_AGE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IndexFingerprint {
    exists: bool,
    len: u64,
    modified_ns: u128,
}

fn index_fingerprint(path: &Path) -> IndexFingerprint {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => IndexFingerprint {
            exists: true,
            len: metadata.len(),
            modified_ns: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0),
        },
        _ => IndexFingerprint {
            exists: false,
            len: 0,
            modified_ns: 0,
        },
    }
}

struct CachedLibrary {
    fingerprint: IndexFingerprint,
    library: Library,
    by_id: HashMap<String, usize>,
}

impl CachedLibrary {
    fn find(&self, id: &str) -> Option<&Map<String, Value>> {
        self.by_id
            .get(id)
            .and_then(|index| self.library.records.get(*index))
    }
}

fn build_id_index(records: &[Map<String, Value>]) -> HashMap<String, usize> {
    let mut by_id: HashMap<String, usize> = HashMap::with_capacity(records.len());
    for (index, record) in records.iter().enumerate() {
        by_id
            .entry(map_str(record, "id").to_string())
            .or_insert(index);
    }
    by_id
}

struct CachedLibrarySlot {
    cached: Arc<CachedLibrary>,
    last_used: u64,
}

#[derive(Default)]
struct LibraryCache {
    slots: HashMap<String, CachedLibrarySlot>,
    clock: u64,
}

static LIBRARY_CACHE: OnceLock<Mutex<LibraryCache>> = OnceLock::new();

fn library_cache() -> &'static Mutex<LibraryCache> {
    LIBRARY_CACHE.get_or_init(|| Mutex::new(LibraryCache::default()))
}

fn lock_library_cache() -> std::sync::MutexGuard<'static, LibraryCache> {
    library_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn install_cached_library(
    cache: &mut LibraryCache,
    key: String,
    cached: Arc<CachedLibrary>,
    clock: u64,
) {
    if cache.slots.len() >= LIBRARY_CACHE_CAPACITY && !cache.slots.contains_key(&key) {
        if let Some(oldest) = cache
            .slots
            .iter()
            .min_by_key(|(_, slot)| slot.last_used)
            .map(|(slot_key, _)| slot_key.clone())
        {
            cache.slots.remove(&oldest);
        }
    }
    cache.slots.insert(
        key,
        CachedLibrarySlot {
            cached,
            last_used: clock,
        },
    );
}

fn parse_library_text(text: &str, base: &Path) -> Library {
    let Ok(parsed) = serde_json::from_str::<Value>(text) else {
        return new_library(None);
    };
    if parsed.get("version").and_then(Value::as_u64) != Some(LOCAL_LIBRARY_VERSION) {
        return new_library(None);
    }
    let Some(records) = parsed.get("records").and_then(Value::as_array) else {
        return new_library(None);
    };
    let media_token = parsed
        .get("mediaToken")
        .and_then(Value::as_str)
        .map(|token| token.to_ascii_lowercase())
        .filter(|token| is_valid_token(token));
    let covers = cover_directory(base);
    let mut library = new_library(media_token);
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for source in records.iter().take(MAX_IMPORT_FILES) {
        if let Some(record) = record_from_source(source, &covers) {
            let id = map_str(&record, "id").to_string();
            if seen.insert(id) {
                library.records.push(record);
            }
        }
    }
    library
}

fn read_library_from_disk(path: &Path, base: &Path) -> Library {
    let Ok(metadata) = fs::metadata(path) else {
        return new_library(None);
    };
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_LIBRARY_INDEX_BYTES {
        return new_library(None);
    }
    let Ok(text) = fs::read_to_string(path) else {
        return new_library(None);
    };
    parse_library_text(&text, base)
}

fn load_library_cached(base: &Path) -> Arc<CachedLibrary> {
    let path = index_path(base);
    let key = path_identity(base);
    let mut cache = lock_library_cache();
    cache.clock += 1;
    let clock = cache.clock;
    let fingerprint = index_fingerprint(&path);
    if let Some(slot) = cache.slots.get_mut(&key) {
        if slot.cached.fingerprint == fingerprint {
            slot.last_used = clock;
            return Arc::clone(&slot.cached);
        }
    }
    // 缓存未命中（首次/外部改动）：重读；只有「读前/读后指纹一致」的版本才入缓存，
    // 避免把读到一半的旧内容挂在新指纹上。最多重试 3 次，仍不稳定就返回未缓存的版本。
    let mut built: Option<(Library, IndexFingerprint)> = None;
    let mut latest_fingerprint = fingerprint;
    for _ in 0..3 {
        let before = index_fingerprint(&path);
        let library = read_library_from_disk(&path, base);
        let after = index_fingerprint(&path);
        latest_fingerprint = after;
        if before == after {
            built = Some((library, after));
            break;
        }
    }
    let (library, stable_fingerprint, cacheable) = match built {
        Some((library, stable)) => (library, stable, true),
        None => (
            read_library_from_disk(&path, base),
            latest_fingerprint,
            false,
        ),
    };
    let cached = Arc::new(CachedLibrary {
        fingerprint: stable_fingerprint,
        by_id: build_id_index(&library.records),
        library,
    });
    if cacheable {
        install_cached_library(&mut cache, key, Arc::clone(&cached), clock);
    }
    cached
}

fn load_library(base: &Path) -> Library {
    load_library_cached(base).library.clone()
}

fn save_library_owned(
    base: &Path,
    library: Library,
) -> Result<Arc<CachedLibrary>, (String, Library)> {
    if let Err(error) = fs::create_dir_all(base) {
        return Err((error.to_string(), library));
    }
    // 直接序列化 records，不再先 to_value 成一棵 Value 树再 stringify（旧实现对大曲库会
    // 额外分配一整份 JSON 树）。字段顺序与旧 json! 输出保持一致：version, updatedAt,
    // mediaToken, records（preserve_order 打开，Map 保持插入顺序）。
    let records = match serde_json::to_string(&library.records) {
        Ok(records) => records,
        Err(error) => return Err((error.to_string(), library)),
    };
    let token = match serde_json::to_string(&library.media_token) {
        Ok(token) => token,
        Err(error) => return Err((error.to_string(), library)),
    };
    let text = format!(
        "{{\"version\":{LOCAL_LIBRARY_VERSION},\"updatedAt\":{},\"mediaToken\":{token},\"records\":{records}}}",
        now_ms_u64()
    );
    if text.len() as u64 > MAX_LIBRARY_INDEX_BYTES {
        return Err(("LOCAL_LIBRARY_INDEX_TOO_LARGE".to_string(), library));
    }
    let path = index_path(base);
    let temporary = base.join(format!("{LOCAL_LIBRARY_FILE}.tmp"));
    if let Err(error) = fs::write(&temporary, text.as_bytes()) {
        return Err((error.to_string(), library));
    }
    if let Err(error) = fs::rename(&temporary, &path) {
        let _ = fs::remove_file(&temporary);
        return Err((error.to_string(), library));
    }
    // 写成功后直接把内存里的这份库装回索引缓存（指纹取磁盘上的新文件），省掉下一次
    // list/media 的整文件重读；失败则保持旧缓存，下一次调用会因指纹不符自动重读。
    let fingerprint = index_fingerprint(&path);
    let cached = Arc::new(CachedLibrary {
        fingerprint,
        by_id: build_id_index(&library.records),
        library,
    });
    let mut cache = lock_library_cache();
    cache.clock += 1;
    let clock = cache.clock;
    install_cached_library(&mut cache, path_identity(base), Arc::clone(&cached), clock);
    Ok(cached)
}

#[cfg(test)]
fn save_library(base: &Path, library: &Library) -> Result<(), String> {
    save_library_owned(base, library.clone())
        .map(|_| ())
        .map_err(|(error, _)| error)
}

fn local_record_file_exists(record: &Map<String, Value>) -> bool {
    let audio_path = map_str(record, "audioPath");
    !audio_path.is_empty() && Path::new(audio_path).is_file()
}

fn cover_url(port: u16, id: &str, revision: &str, token: &str) -> String {
    format!("http://127.0.0.1:{port}/p3/media/cover/{id}?v={revision}&cap={token}")
}

fn audio_url(port: u16, id: &str, revision: &str, token: &str) -> String {
    format!("http://127.0.0.1:{port}/p3/media/audio/{id}?v={revision}&cap={token}")
}

fn serialize_record(
    record: &Map<String, Value>,
    file_exists: bool,
    port: u16,
    token: &str,
) -> Value {
    let id = map_str(record, "id");
    let available = file_exists;
    let revision = map_str(record, "revision");
    let cover_path = map_str(record, "coverPath");
    let cover_available = available && !cover_path.is_empty();
    let relative = map_str(record, "relativePath");
    let relative = if relative.is_empty() {
        file_name_of(Path::new(map_str(record, "audioPath")))
    } else {
        relative.to_string()
    };
    let lyric = map_str(record, "lyric");
    json!({
        "type": "local",
        "source": "local",
        "provider": "local",
        "id": format!("local:{id}"),
        "localFileId": id,
        "localKey": id,
        "localUrl": if available && port > 0 { audio_url(port, id, revision, token) } else { String::new() },
        "localPath": relative,
        "localMissing": !available,
        "name": map_str(record, "name"),
        "title": map_str(record, "name"),
        "artist": map_str(record, "artist"),
        "album": map_str(record, "album"),
        "duration": map_number(record, "duration"),
        "cover": if cover_available && port > 0 { cover_url(port, id, revision, token) } else { String::new() },
        "hasLyric": !lyric.is_empty(),
        "lyricSource": map_str(record, "lyricSource"),
    })
}

// ---------------------------------------------------------------------------
// 目录存在性缓存（性能优化：snapshot / watcher 同步用）
// ---------------------------------------------------------------------------
//
// 旧实现 snapshot_of 对每条记录（1 万首）都 `Path::is_file()` 一次，每次 listLocalMusicLibrary
// 或 watcher tick（每 5 秒）都要 1 万次文件系统调用；media 请求虽不 snapshot，但 watcher 的
// 同步逻辑同样逐条 stat。这里按目录缓存「目录 mtime + 目录内文件名集合」：目录 mtime 变了
// （NTFS 上增/删/改名都会更新父目录 mtime）立即重列；目录 mtime 没变就只做一次 stat 拿 mtime。
// 文件名集合用 read_dir 一次列出（与逐条 is_file 等价，且同目录上千首只读一次目录）。

struct DirectoryFiles {
    alive: bool,
    files: Arc<HashMap<String, bool>>,
}

struct DirectoryListing {
    mtime_ns: Option<u128>,
    /// 刷新该列表时目录 mtime 已老于 `STABLE_DIRECTORY_AGE`；只有稳定目录才允许按 mtime 复用。
    stable: bool,
    files: Arc<HashMap<String, bool>>,
    refreshed_at: Instant,
    last_used: u64,
}

#[derive(Default)]
struct ExistenceCache {
    directories: HashMap<String, DirectoryListing>,
    clock: u64,
}

static EXISTENCE_CACHE: OnceLock<Mutex<ExistenceCache>> = OnceLock::new();

fn existence_cache() -> &'static Mutex<ExistenceCache> {
    EXISTENCE_CACHE.get_or_init(|| Mutex::new(ExistenceCache::default()))
}

/// 目录的 (mtime_ns, 是否「稳定」)。
///
/// Windows 的目录 mtime 来自系统时钟 tick（约 15.6ms 精度）：同一 tick 内先删后加（或先加
/// 后删）可能得到完全相同的 mtime，单凭「mtime 相等」会误判目录没变。这里只在刷新缓存时
/// 目录 mtime 已经老于 `STABLE_DIRECTORY_AGE`（2 秒）才把 `stable` 置真：此后发生的任何增删
/// 都会把 mtime 推到一个更大的值（至少大 1.9 秒），因此 mtime 相等即可安全复用；刚变动过
/// 的目录每次都重新 read_dir，直到它安静满 2 秒。
fn directory_mtime_state(directory: &Path) -> Option<(u128, bool)> {
    let metadata = fs::metadata(directory).ok()?;
    if !metadata.is_dir() {
        return None;
    }
    let modified = metadata.modified().ok()?;
    let nanos = modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let stable = SystemTime::now()
        .duration_since(modified)
        .map(|age| age >= STABLE_DIRECTORY_AGE)
        .unwrap_or(false);
    Some((nanos, stable))
}

fn list_directory_files(directory: &Path) -> Arc<HashMap<String, bool>> {
    let mut files: HashMap<String, bool> = HashMap::new();
    if let Ok(entries) = fs::read_dir(directory) {
        for entry in entries.flatten() {
            let is_file = match entry.file_type() {
                Ok(kind) if kind.is_symlink() => fs::metadata(entry.path())
                    .map(|metadata| metadata.is_file())
                    .unwrap_or(false),
                Ok(kind) => kind.is_file(),
                Err(_) => false,
            };
            files.insert(entry.file_name().to_string_lossy().to_lowercase(), is_file);
        }
    }
    Arc::new(files)
}

/// 一批目录的「当前有哪些文件」。返回与入参 `directories` 同序的 `(alive, 小写文件名→是否文件)`。
/// 只有「上次刷新时目录已稳定、mtime 未变、缓存未过 TTL」时才复用上次 read_dir 的结果；
/// 刚变动过（mtime 还新）或 mtime 变了的目录一律重列。
fn directory_file_sets(directories: &[(String, PathBuf)]) -> Vec<DirectoryFiles> {
    let mut resolved: Vec<DirectoryFiles> = Vec::with_capacity(directories.len());
    let mut cache = existence_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = Instant::now();
    for (key, path) in directories {
        cache.clock += 1;
        let clock = cache.clock;
        let state = directory_mtime_state(path);
        let mtime_ns = state.map(|(nanos, _)| nanos);
        let reusable = cache
            .directories
            .get(key)
            .filter(|listing| {
                listing.stable
                    && listing.mtime_ns == mtime_ns
                    && now.duration_since(listing.refreshed_at) < EXISTENCE_CACHE_TTL
            })
            .map(|listing| Arc::clone(&listing.files));
        let files = match reusable {
            Some(files) => {
                if let Some(listing) = cache.directories.get_mut(key) {
                    listing.last_used = clock;
                }
                files
            }
            None => {
                let files = if mtime_ns.is_some() {
                    list_directory_files(path)
                } else {
                    Arc::new(HashMap::new())
                };
                cache.directories.insert(
                    key.clone(),
                    DirectoryListing {
                        mtime_ns,
                        stable: state.map(|(_, stable)| stable).unwrap_or(false),
                        files: Arc::clone(&files),
                        refreshed_at: now,
                        last_used: clock,
                    },
                );
                files
            }
        };
        resolved.push(DirectoryFiles {
            alive: mtime_ns.is_some(),
            files,
        });
    }
    if cache.directories.len() > EXISTENCE_CACHE_CAPACITY {
        let mut by_age: Vec<(u64, String)> = cache
            .directories
            .iter()
            .map(|(key, listing)| (listing.last_used, key.clone()))
            .collect();
        by_age.sort_unstable_by_key(|(tick, _)| *tick);
        let excess = cache.directories.len() - EXISTENCE_CACHE_CAPACITY;
        for (_, key) in by_age.into_iter().take(excess) {
            cache.directories.remove(&key);
        }
    }
    resolved
}

/// 每条记录所在目录（去重、首次出现顺序）与 (目录下标, 小写文件名)。
/// 返回 `None` 表示该记录没有可检查的 audioPath（缺失判定里直接跳过）。
type RecordLocations = (Vec<(String, PathBuf)>, Vec<Option<(usize, String)>>);

fn record_locations(records: &[Map<String, Value>]) -> RecordLocations {
    let mut directories: Vec<(String, PathBuf)> = Vec::new();
    let mut directory_index: HashMap<String, usize> = HashMap::new();
    let mut locations: Vec<Option<(usize, String)>> = Vec::with_capacity(records.len());
    for record in records {
        let audio_path = map_str(record, "audioPath");
        if audio_path.is_empty() {
            locations.push(None);
            continue;
        }
        let path = Path::new(audio_path);
        let Some(file_name) = path.file_name() else {
            locations.push(None);
            continue;
        };
        let file_key = file_name.to_string_lossy().to_lowercase();
        let parent = path.parent().unwrap_or_else(|| Path::new(""));
        let parent_text = parent.to_string_lossy().to_ascii_lowercase();
        let index = match directory_index.get(&parent_text) {
            Some(existing) => *existing,
            None => {
                let index = directories.len();
                directory_index.insert(parent_text.clone(), index);
                directories.push((parent_text, parent.to_path_buf()));
                index
            }
        };
        locations.push(Some((index, file_key)));
    }
    (directories, locations)
}

fn snapshot_of(library: &Library, port: u16) -> Value {
    let (directories, locations) = record_locations(&library.records);
    let file_sets = directory_file_sets(&directories);
    let mut tracks = Vec::with_capacity(library.records.len());
    let mut missing = 0u64;
    for (record, location) in library.records.iter().zip(locations.iter()) {
        let file_exists = match location {
            Some((index, file_key)) => match file_sets.get(*index) {
                Some(set) => set.alive && set.files.get(file_key) == Some(&true),
                None => false,
            },
            None => false,
        };
        if !file_exists {
            // JS 的 listTracksSync 只把存在的文件放进 tracks；失效记录只计 missing。
            missing += 1;
            continue;
        }
        tracks.push(serialize_record(
            record,
            file_exists,
            port,
            &library.media_token,
        ));
    }
    json!({
        "ok": true,
        "version": LOCAL_LIBRARY_VERSION,
        "count": tracks.len(),
        "missing": missing,
        "tracks": tracks,
    })
}

pub(crate) fn list_tracks_with_port(base: &Path, port: u16) -> Value {
    let cached = load_library_cached(base);
    snapshot_of(&cached.library, port)
}

pub(crate) fn port_or_zero() -> u16 {
    ensure_loopback().map(|info| info.port).unwrap_or(0)
}

fn resolve_track_value(base: &Path, value: &str) -> Value {
    let id = clean_text(Some(&Value::String(value.to_string())), "", 64)
        .trim_start_matches("local:")
        .to_ascii_lowercase();
    if id.len() != 24 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Value::Null;
    }
    let cached = load_library_cached(base);
    let Some(record) = cached.find(&id) else {
        return Value::Null;
    };
    serialize_record(
        record,
        local_record_file_exists(record),
        port_or_zero(),
        &cached.library.media_token,
    )
}

// ---------------------------------------------------------------------------
// 本地歌单（M3U/M3U8/PLS）复用的小工具。解析器在 `mineradio-core::local_playlists`，
// 这里只提供「按曲库 id 取绝对路径」与「校验磁盘上确实存在的音频文件」两件 I/O 事。
// ---------------------------------------------------------------------------

/// 本地歌单导出用：按 id（`local:<24hex>`、裸 24hex 或曲库记录的 `localKey`）取记录的
/// 绝对音频路径 `audioPath`；id 不合法或曲库里没有这条记录返回 `None`。文件当前是否
/// 存在不影响返回值（失效记录也会把原路径写进歌单，由下次导入时报告缺失）。
pub(crate) fn audio_path_for_id(base: &Path, value: &str) -> Option<String> {
    let id = value
        .trim()
        .trim_start_matches("local:")
        .to_ascii_lowercase();
    if id.len() != 24 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let cached = load_library_cached(base);
    let record = cached.find(&id)?;
    let path = map_str(record, "audioPath").trim();
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

/// 本地歌单导入用：把解析器给出的绝对路径校验为「磁盘上确实存在的受支持音频文件」，
/// 返回与曲库记录一致的 canonical 绝对路径（已去 Windows verbatim 前缀）。不存在、
/// 不是普通文件、扩展名不受支持或 canonicalize 失败都返回 `None`。
pub(crate) fn resolve_existing_audio_file(raw: &str) -> Option<String> {
    let path = Path::new(raw.trim());
    if !path.is_absolute() || !is_supported_audio_path(path) {
        return None;
    }
    let canonical = fs::canonicalize(path).ok()?;
    let canonical = strip_verbatim(canonical);
    if !canonical.is_file() {
        return None;
    }
    Some(canonical.to_string_lossy().into_owned())
}

/// 本地歌单导入用：已校验存在的音频绝对路径 → 与本地曲库 `localFileId` 一致的 24hex。
pub(crate) fn local_file_id_for_path(path: &Path) -> String {
    local_file_id(path)
}

fn lyric_for_track(base: &Path, value: &str) -> Value {
    let id = clean_text(Some(&Value::String(value.to_string())), "", 64)
        .trim_start_matches("local:")
        .to_ascii_lowercase();
    if id.len() != 24 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return json!({ "ok": false, "localFileId": "", "lyric": "", "lyricSource": "", "error": "LOCAL_TRACK_INVALID" });
    }
    let cached = load_library_cached(base);
    let Some(record) = cached.find(&id) else {
        return json!({
            "ok": false,
            "localFileId": id,
            "lyric": "",
            "lyricSource": "",
            "missing": true,
            "error": "LOCAL_TRACK_MISSING",
        });
    };
    json!({
        "ok": true,
        "localFileId": id,
        "lyric": map_str(record, "lyric"),
        "lyricSource": map_str(record, "lyricSource"),
    })
}

fn sidecar_index_for_directories(
    entries: &[(PathBuf, String)],
) -> BTreeMap<String, BTreeMap<String, PathBuf>> {
    let mut index: BTreeMap<String, BTreeMap<String, PathBuf>> = BTreeMap::new();
    let mut directories: BTreeSet<String> = BTreeSet::new();
    for (path, _) in entries {
        if let Some(parent) = path.parent() {
            directories.insert(path_identity(parent));
        }
    }
    for directory in directories {
        let directory_path = PathBuf::from(&directory);
        let mut lookup: BTreeMap<String, PathBuf> = BTreeMap::new();
        if let Ok(entries) = fs::read_dir(&directory_path) {
            for entry in entries.flatten() {
                let path = entry.path();
                if ext_lower(&path) != "lrc" {
                    continue;
                }
                if let Some(stem) = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
                {
                    lookup.insert(stem, path);
                }
            }
        }
        index.insert(directory, lookup);
    }
    index
}

fn stage_cover(
    base: &Path,
    id: &str,
    tags: &ParsedTags,
    previous_cover_path: &str,
) -> (String, String, bool) {
    let Some((data, mime)) = tags.cover.as_ref() else {
        return (previous_cover_path.to_string(), String::new(), false);
    };
    let Some(extension) = cover_extension(mime) else {
        return (previous_cover_path.to_string(), String::new(), false);
    };
    if !cover_within_budget(data, mime) {
        return (previous_cover_path.to_string(), String::new(), true);
    }
    let digest = {
        let mut hasher = Sha256::new();
        hasher.update(data);
        hex_encode(&hasher.finalize())[..16].to_string()
    };
    let covers = cover_directory(base);
    let _ = fs::create_dir_all(&covers);
    let target = covers.join(format!("{id}-{digest}{extension}"));
    if !target.is_file() && fs::write(&target, data).is_err() {
        return (previous_cover_path.to_string(), String::new(), false);
    }
    (target.to_string_lossy().to_string(), mime.clone(), false)
}

fn metadata_warning_name(path: &Path) -> String {
    file_name_of(path)
}

type LocalAudioRecord = (Map<String, Value>, Option<(String, String)>);

fn build_record(
    base: &Path,
    path: &Path,
    relative_path: &str,
    sidecar: &BTreeMap<String, BTreeMap<String, PathBuf>>,
    previous: Option<&Map<String, Value>>,
) -> Result<LocalAudioRecord, String> {
    if !path.is_file() {
        return Err("LOCAL_AUDIO_NOT_FILE".to_string());
    }
    let absolute = absolute_path(path);
    let id = local_file_id(&absolute);
    let (size, mtime_ms) = file_identity(&absolute);
    let fallback_title = Path::new(&file_name_of(&absolute))
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut metadata_error = String::new();
    let parsed = match parse_audio_tags(&absolute) {
        Ok(tags) => tags,
        Err(error) => {
            metadata_error = error.clone();
            ParsedTags::default()
        }
    };
    let previous_name = previous
        .map(|record| map_str(record, "name").to_string())
        .unwrap_or_default();
    let previous_artist = previous
        .map(|record| map_str(record, "artist").to_string())
        .unwrap_or_default();
    let previous_album = previous
        .map(|record| map_str(record, "album").to_string())
        .unwrap_or_default();
    let previous_duration = previous
        .map(|record| map_number(record, "duration"))
        .unwrap_or(0.0);
    let previous_cover_path = previous
        .map(|record| map_str(record, "coverPath").to_string())
        .unwrap_or_default();
    let previous_lyric = previous
        .map(|record| map_str(record, "lyric").to_string())
        .unwrap_or_default();
    let previous_lyric_source = previous
        .map(|record| map_str(record, "lyricSource").to_string())
        .unwrap_or_default();
    let metadata_failed = !metadata_error.is_empty();

    let relative_directory = Path::new(relative_path)
        .parent()
        .map(|parent| parent.to_string_lossy().to_string())
        .filter(|parent| !parent.is_empty() && parent != ".")
        .unwrap_or_default();
    let fallback_album = if relative_directory.is_empty() {
        String::new()
    } else {
        relative_directory.replace(['\\', '/'], " / ")
    };

    let name = match parsed.title.as_str() {
        "" => {
            if metadata_failed && !previous_name.is_empty() {
                previous_name.clone()
            } else {
                fallback_title.clone()
            }
        }
        title => truncate_chars(title, 1000),
    };
    let artist = if parsed.artist.is_empty() {
        if metadata_failed && !previous_artist.is_empty() {
            previous_artist.clone()
        } else {
            "本地文件".to_string()
        }
    } else {
        truncate_chars(&parsed.artist, 1000)
    };
    let album = if parsed.album.is_empty() {
        if metadata_failed && !previous_album.is_empty() {
            previous_album.clone()
        } else {
            fallback_album
        }
    } else {
        truncate_chars(&parsed.album, 1000)
    };
    let duration = if parsed.duration > 0.0 {
        parsed.duration
    } else if metadata_failed && previous_duration > 0.0 {
        previous_duration
    } else {
        0.0
    };

    let (cover_path, cover_mime, cover_rejected) = if metadata_failed {
        (previous_cover_path.clone(), String::new(), false)
    } else {
        stage_cover(base, &id, &parsed, &previous_cover_path)
    };

    let directory_lookup = sidecar.get(&path_identity(absolute.parent().unwrap_or(Path::new(""))));
    let sidecar_path =
        directory_lookup.and_then(|lookup| lookup.get(&fallback_title.to_ascii_lowercase()));
    let mut lyric = String::new();
    let mut lyric_source = String::new();
    if let Some(sidecar_path) = sidecar_path {
        if let Ok(metadata) = fs::metadata(sidecar_path) {
            if metadata.is_file() && metadata.len() > 0 && metadata.len() <= MAX_LYRIC_BYTES as u64
            {
                if let Ok(bytes) = fs::read(sidecar_path) {
                    lyric = decode_lyric_buffer(&bytes);
                    if !lyric.is_empty() {
                        lyric_source = "sidecar".to_string();
                    }
                }
            }
        }
    }
    if lyric.is_empty() && !parsed.lyric.is_empty() {
        lyric = parsed.lyric.clone();
        lyric_source = "embedded".to_string();
    }
    if lyric.is_empty() && metadata_failed && !previous_lyric.is_empty() {
        lyric = previous_lyric.clone();
        lyric_source = previous_lyric_source.clone();
    }

    let mut warnings: Vec<(String, String)> = Vec::new();
    if !metadata_error.is_empty() {
        warnings.push((metadata_warning_name(&absolute), metadata_error));
    }
    if cover_rejected {
        warnings.push((
            metadata_warning_name(&absolute),
            "LOCAL_COVER_REJECTED_BY_BUDGET".to_string(),
        ));
    }

    let mut record = Map::new();
    let _ = record.insert("id".to_string(), Value::String(id));
    let _ = record.insert(
        "audioPath".to_string(),
        Value::String(absolute.to_string_lossy().to_string()),
    );
    let _ = record.insert(
        "relativePath".to_string(),
        Value::String(if relative_path.is_empty() {
            file_name_of(&absolute)
        } else {
            truncate_chars(relative_path, 2000)
        }),
    );
    let _ = record.insert("name".to_string(), Value::String(name));
    let _ = record.insert("artist".to_string(), Value::String(artist));
    let _ = record.insert("album".to_string(), Value::String(album));
    let _ = record.insert("duration".to_string(), json!(duration.max(0.0)));
    let _ = record.insert("size".to_string(), json!(size));
    let _ = record.insert("mtimeMs".to_string(), json!(mtime_ms));
    let _ = record.insert(
        "revision".to_string(),
        Value::String(audio_revision(size, mtime_ms)),
    );
    let _ = record.insert("coverPath".to_string(), Value::String(cover_path));
    let _ = record.insert("coverMime".to_string(), Value::String(cover_mime));
    let _ = record.insert(
        "lyric".to_string(),
        Value::String(truncate_chars(&lyric, MAX_LYRIC_BYTES)),
    );
    let _ = record.insert("lyricSource".to_string(), Value::String(lyric_source));
    let _ = record.insert("importedAt".to_string(), json!(now_ms_u64()));
    Ok((record, None))
}

fn normalize_import_entries(paths: &[String]) -> Vec<(PathBuf, String)> {
    let mut entries: Vec<(PathBuf, String)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for raw in paths.iter().take(MAX_IMPORT_FILES) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        if !path.is_absolute() || !is_supported_audio_path(&path) {
            continue;
        }
        let identity = path_identity(&path);
        if identity.is_empty() || !seen.insert(identity) {
            continue;
        }
        entries.push((absolute_path(&path), file_name_of(&path)));
    }
    entries
}

fn cleanup_orphan_covers(base: &Path, library: &Library) {
    let covers = cover_directory(base);
    let Ok(entries) = fs::read_dir(&covers) else {
        return;
    };
    let used: BTreeSet<String> = library
        .records
        .iter()
        .map(|record| map_str(record, "coverPath").to_string())
        .filter(|path| !path.is_empty())
        .collect();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && !used.contains(&path.to_string_lossy().to_string()) {
            let _ = fs::remove_file(path);
        }
    }
}

pub(crate) fn import_files_at(base: &Path, paths: &[String], replace: bool, port: u16) -> Value {
    let entries = normalize_import_entries(paths);
    if entries.is_empty() {
        return json!({
            "ok": false,
            "count": 0,
            "tracks": [],
            "failures": [],
            "error": "NO_SUPPORTED_LOCAL_AUDIO",
        });
    }
    let mut library = if replace {
        let media_token = load_library_cached(base).library.media_token.clone();
        new_library(Some(media_token))
    } else {
        load_library(base)
    };
    let sidecar = sidecar_index_for_directories(&entries);
    let mut failures: Vec<Value> = Vec::new();
    let mut warnings: Vec<Value> = Vec::new();
    let mut staged: Vec<Map<String, Value>> = Vec::new();
    // 旧实现对每个待导入文件做一次线性 `find` 并整条 clone 旧记录；这里建一次 id→位置
    // 索引，build_record 直接借用旧记录（只读 previous 字段），不 clone。
    let previous_index: HashMap<&str, usize> = library
        .records
        .iter()
        .enumerate()
        .map(|(index, record)| (map_str(record, "id"), index))
        .collect();
    for (path, relative) in &entries {
        let id = local_file_id(path);
        let previous = previous_index
            .get(id.as_str())
            .and_then(|index| library.records.get(*index));
        match build_record(base, path, relative, &sidecar, previous) {
            Ok((record, warning)) => {
                if let Some((name, error)) = warning {
                    warnings.push(json!({ "name": name, "error": error }));
                }
                staged.push(record);
            }
            Err(error) => failures.push(json!({ "name": file_name_of(path), "error": error })),
        }
    }
    if library.records.is_empty() && staged.is_empty() {
        return json!({
            "ok": false,
            "count": 0,
            "tracks": [],
            "failures": failures,
            "metadataWarnings": warnings,
            "error": "LOCAL_IMPORT_FAILED",
        });
    }
    // JS 的 nextOrder 语义：已有的 id 先移除再 push 到末尾；replace 时整库替换。
    // 优化：不再把全部旧记录 clone 进 BTreeMap 再重建，而是把旧记录「移动」进哈希表后按 order
    // 取出，只有 staged 是被覆盖/新增的少数记录。重复 id 的覆盖/末位语义与旧 BTreeMap 算法一致。
    let mut staged_map: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut staged_order: Vec<String> = Vec::new();
    for record in staged {
        let id = map_str(&record, "id").to_string();
        staged_map.insert(id.clone(), record);
        staged_order.retain(|existing| existing != &id);
        staged_order.push(id);
    }
    let staged_ids: BTreeSet<String> = staged_order.iter().cloned().collect();
    let order: Vec<String> = if replace {
        Vec::new()
    } else {
        library
            .records
            .iter()
            .map(|record| map_str(record, "id").to_string())
            .filter(|id| !staged_ids.contains(id))
            .collect()
    };
    let mut old_by_id: HashMap<String, Map<String, Value>> = library
        .records
        .drain(..)
        .map(|record| (map_str(&record, "id").to_string(), record))
        .collect();
    let mut next_records: Vec<Map<String, Value>> =
        Vec::with_capacity(order.len() + staged_order.len());
    for id in order {
        if let Some(record) = old_by_id.remove(&id) {
            next_records.push(record);
        }
    }
    for id in &staged_order {
        if let Some(record) = staged_map.remove(id) {
            next_records.push(record);
        }
    }
    library.records = next_records;
    let saved = match save_library_owned(base, library) {
        Ok(saved) => saved,
        Err((error, _library)) => {
            return json!({
                "ok": false,
                "count": 0,
                "tracks": [],
                "failures": failures,
                "metadataWarnings": warnings,
                "error": error,
            });
        }
    };
    cleanup_orphan_covers(base, &saved.library);
    let mut snapshot = snapshot_of(&saved.library, port);
    if let Some(object) = snapshot.as_object_mut() {
        object.remove("_base");
        let _ = object.insert("failures".to_string(), Value::Array(failures));
        let _ = object.insert("metadataWarnings".to_string(), Value::Array(warnings));
    }
    snapshot
}

fn remove_tracks_at(base: &Path, ids: &[String], port: u16) -> Value {
    let requested: BTreeSet<String> = ids
        .iter()
        .map(|id| {
            clean_text(Some(&Value::String(id.clone())), "", 64)
                .trim_start_matches("local:")
                .to_ascii_lowercase()
        })
        .filter(|id| id.len() == 24 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .collect();
    let mut library = load_library(base);
    if requested.is_empty() {
        return snapshot_of(&library, port);
    }
    let mut removed_covers: Vec<String> = Vec::new();
    library.records.retain(|record| {
        let id = map_str(record, "id");
        if requested.contains(id) {
            let cover = map_str(record, "coverPath");
            if !cover.is_empty() {
                removed_covers.push(cover.to_string());
            }
            false
        } else {
            true
        }
    });
    // 写盘失败时旧实现仍用内存里已删除的库算 snapshot；owned 写失败会把 library 还回来，
    // 保持同一语义。
    match save_library_owned(base, library) {
        Ok(saved) => {
            for cover in removed_covers {
                let _ = fs::remove_file(cover);
            }
            snapshot_of(&saved.library, port)
        }
        Err((_error, library)) => {
            for cover in removed_covers {
                let _ = fs::remove_file(cover);
            }
            snapshot_of(&library, port)
        }
    }
}

fn watched_roots(base: &Path) -> Vec<PathBuf> {
    let cached = load_library_cached(base);
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for record in &cached.library.records {
        let audio_path = PathBuf::from(map_str(record, "audioPath"));
        if !is_watch_audio_path(&audio_path) {
            continue;
        }
        let Some(directory) = audio_path.parent() else {
            continue;
        };
        let identity = path_identity(directory);
        if identity.is_empty() || !seen.insert(identity) {
            continue;
        }
        roots.push(directory.to_path_buf());
    }
    roots
}

// ---------------------------------------------------------------------------
// watcher 目录扫描缓存（性能优化；BFS 注册/上限/深度语义与旧实现一致）
// ---------------------------------------------------------------------------
//
// 旧实现每个 tick 对全部受监视目录递归 read_dir 两遍（一次收集目录+音频标记、一次
// snapshot_dirs 全量文件），每个文件还 path_identity → canonicalize。这里：
// - 目录成员（子目录列表、是否有音频、音频文件列表）按「目录 mtime」缓存；目录 mtime 未变
//   时不 read_dir，只逐个刷新音频文件的 (mtime, size)（NTFS 原地改写文件内容不会更新父目录
//   mtime，所以音频文件本身的状态必须每次 stat）。
// - snapshot 只需要音频文件的 (mtime, size)，不再对目录里所有文件（封面、歌词、txt…）做
//   canonicalize + 建 BTreeMap；比较时用普通小写路径（不 canonicalize），排序后逐项比较。
// - BFS 去重键用 `to_string_lossy().to_ascii_lowercase()` 取代 path_identity（省 canonicalize）。
//   对普通目录（含 junction/symlink 环）不再做真实路径去重，极端符号链接布局下可能重复
//   计入同一目录——对曲库监听结果无影响。

#[derive(Default)]
struct DirectoryScan {
    dir_mtime_ns: Option<u128>,
    /// 扫描该目录时 mtime 已老于 `STABLE_DIRECTORY_AGE`；不稳定目录每 tick 都重新 read_dir。
    dir_stable: bool,
    readable: bool,
    has_audio: bool,
    subdirs: Vec<PathBuf>,
    /// 目录内直接包含的 watch 音频文件：(路径, mtime_ns, size)。
    audio_files: Vec<(PathBuf, u64, u64)>,
}

#[derive(Default)]
struct WatchScanner {
    directories: HashMap<String, DirectoryScan>,
}

fn scan_key(directory: &Path) -> String {
    directory.to_string_lossy().to_ascii_lowercase()
}

/// 文件 (mtime_ns, size)；必须存在且是普通文件。mtime 取不到时记 0（旧实现同样用 0 兜底）。
fn file_mtime_size(path: &Path) -> Option<(u64, u64)> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    Some((mtime, metadata.len()))
}

impl WatchScanner {
    /// 取目录扫描结果；只有「目录 mtime 已稳定且没变」才复用成员并刷新音频文件的
    /// (mtime, size)，其余情况（首次、mtime 变了、目录刚变动过还不稳定）一律重新 read_dir。
    /// 返回的引用在下一次 `probe` 之前有效。
    fn probe(&mut self, directory: &Path) -> &DirectoryScan {
        let key = scan_key(directory);
        let state = directory_mtime_state(directory);
        let mtime_ns = state.map(|(nanos, _)| nanos);
        let stable = state.map(|(_, stable)| stable).unwrap_or(false);
        let mut reusable = false;
        let mut refreshed: Option<Vec<(u64, u64)>> = None;
        if mtime_ns.is_some() {
            if let Some(scan) = self.directories.get(&key) {
                if scan.dir_stable && scan.dir_mtime_ns == mtime_ns {
                    let mut stamps: Vec<(u64, u64)> = Vec::with_capacity(scan.audio_files.len());
                    let mut all_alive = true;
                    for (path, _, _) in &scan.audio_files {
                        match file_mtime_size(path) {
                            Some(stamp) => stamps.push(stamp),
                            None => {
                                // 两次 tick 之间文件被删：重建本目录（下面的 read_dir 会把它剔除）。
                                all_alive = false;
                                break;
                            }
                        }
                    }
                    if all_alive {
                        refreshed = Some(stamps);
                        reusable = true;
                    }
                }
            }
        }
        if let Some(stamps) = refreshed {
            if let Some(scan) = self.directories.get_mut(&key) {
                for ((_, mtime, size), (new_mtime, new_size)) in
                    scan.audio_files.iter_mut().zip(stamps)
                {
                    *mtime = new_mtime;
                    *size = new_size;
                }
            }
        }
        if !reusable {
            let mut scan = DirectoryScan {
                dir_mtime_ns: mtime_ns,
                dir_stable: stable,
                ..DirectoryScan::default()
            };
            if mtime_ns.is_some() {
                if let Ok(entries) = fs::read_dir(directory) {
                    scan.readable = true;
                    for entry in entries.flatten() {
                        let Ok(kind) = entry.file_type() else {
                            continue;
                        };
                        let name = entry.file_name().to_string_lossy().to_string();
                        if kind.is_file() {
                            if is_watch_audio_name(&name) {
                                scan.has_audio = true;
                                let path = entry.path();
                                if let Some((mtime, size)) = file_mtime_size(&path) {
                                    scan.audio_files.push((path, mtime, size));
                                }
                            }
                        } else if kind.is_dir() && !name.starts_with('.') {
                            scan.subdirs.push(entry.path());
                        }
                    }
                }
            }
            self.directories.insert(key.clone(), scan);
        }
        self.directories
            .get(&key)
            .expect("directory scan was inserted above")
    }

    fn cached(&self, directory: &Path) -> Option<&DirectoryScan> {
        self.directories.get(&scan_key(directory))
    }

    /// 等价于旧 `collect_watchable_directories(root, cap)`，只是目录列表/音频探测走 `probe` 缓存。
    fn collect_root(&mut self, root: &Path, cap: usize) -> (Vec<PathBuf>, usize) {
        let mut registered: Vec<PathBuf> = Vec::new();
        let mut skipped = 0usize;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut queue: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
        let mut cursor = 0usize;
        while cursor < queue.len() {
            let (directory, depth) = queue[cursor].clone();
            cursor += 1;
            let identity = scan_key(&directory);
            if identity.is_empty() || !seen.insert(identity) {
                continue;
            }
            let scan = self.probe(&directory);
            if !scan.readable {
                // 与旧实现一致：不可读目录直接跳过（不计 skipped、不注册、不展开）。
                continue;
            }
            let has_audio = scan.has_audio;
            let enters = has_audio || depth == 0;
            let subdirs: Vec<PathBuf> = if depth < LOCAL_LIBRARY_WATCH_MAX_DEPTH {
                scan.subdirs.clone()
            } else {
                Vec::new()
            };
            if enters {
                if registered.len() >= cap {
                    skipped += 1;
                    continue;
                }
                registered.push(directory);
            }
            for subdir in subdirs {
                queue.push((subdir, depth + 1));
            }
        }
        (registered, skipped)
    }
}

#[cfg(test)]
fn collect_watchable_directories(root: &Path, cap: usize) -> (Vec<PathBuf>, usize) {
    let mut scanner = WatchScanner::default();
    scanner.collect_root(root, cap)
}

/// 对一组 roots 做 BFS 注册并生成音频文件状态快照。
/// 返回 `(注册目录, skipped, 排序后的 (小写路径, mtime_ns, size) 列表)`。
fn scan_watch_directories(
    scanner: &mut WatchScanner,
    roots: &[PathBuf],
) -> (Vec<PathBuf>, usize, Vec<(String, u64, u64)>) {
    let mut directories: Vec<PathBuf> = Vec::new();
    let mut skipped = 0usize;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for root in roots {
        let (registered, root_skipped) =
            scanner.collect_root(root, LOCAL_LIBRARY_MAX_WATCHED_DIRECTORIES);
        skipped += root_skipped;
        for directory in registered {
            let identity = scan_key(&directory);
            if identity.is_empty() || !seen.insert(identity) {
                continue;
            }
            directories.push(directory);
        }
    }
    let mut snapshot: Vec<(String, u64, u64)> = Vec::new();
    for directory in &directories {
        // 所有已注册目录都在上面的 collect_root → probe 里刚刷新过音频文件 (mtime, size)，
        // 这里直接读缓存，不再二次 stat。
        if let Some(scan) = scanner.cached(directory) {
            for (path, mtime, size) in &scan.audio_files {
                snapshot.push((scan_key(path), *mtime, *size));
            }
        }
    }
    snapshot.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    (directories, skipped, snapshot)
}

fn sync_watched_folders_at(base: &Path, directories: &[PathBuf], port: u16) -> Value {
    let cached = load_library_cached(base);
    let mut known: BTreeSet<String> = BTreeSet::new();
    for record in &cached.library.records {
        let audio_path = map_str(record, "audioPath");
        if !audio_path.is_empty() {
            // 索引里的 audioPath 已经是 canonical 绝对路径（record_from_source 的 absolute_path），
            // 小写后与 path_identity 的结果一致；省掉每条记录一次 canonicalize。
            known.insert(audio_path.to_ascii_lowercase());
        }
    }
    let mut discovered: Vec<String> = Vec::new();
    for directory in directories {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !entry
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false)
            {
                continue;
            }
            if !is_supported_audio_path(&path)
                || !is_watch_audio_name(&entry.file_name().to_string_lossy())
            {
                continue;
            }
            let identity = path_identity(&path);
            if identity.is_empty() || !known.insert(identity) {
                continue;
            }
            discovered.push(path.to_string_lossy().to_string());
        }
    }
    let before = cached.library.records.len();
    drop(cached);
    let mut failures: Vec<Value> = Vec::new();
    if !discovered.is_empty() {
        let imported = import_files_at(base, &discovered, false, port);
        if let Some(items) = imported.get("failures").and_then(Value::as_array) {
            failures = items.clone();
        }
    }
    let cached = load_library_cached(base);
    let added = cached.library.records.len().saturating_sub(before);
    // 失效判定：旧实现逐条 `path.is_file()`；这里用目录存在性缓存（目录 mtime 一变即重列），
    // 父目录仍在但文件名不在清单里 → vanished；父目录不在了 → 只算 missing，保留记录。
    let (parent_dirs, locations) = record_locations(&cached.library.records);
    let file_sets = directory_file_sets(&parent_dirs);
    let mut vanished: Vec<String> = Vec::new();
    for (record, location) in cached.library.records.iter().zip(locations.iter()) {
        let Some((index, file_key)) = location else {
            continue;
        };
        let Some(set) = file_sets.get(*index) else {
            continue;
        };
        if !set.alive {
            continue;
        }
        if set.files.get(file_key) == Some(&true) {
            continue;
        }
        vanished.push(map_str(record, "id").to_string());
    }
    drop(cached);
    if !vanished.is_empty() {
        let _ = remove_tracks_at(base, &vanished, port);
    }
    json!({
        "ok": true,
        "added": added,
        "removed": vanished.len(),
        "discovered": discovered.len(),
        "failures": failures,
    })
}

// ---------------------------------------------------------------------------
// 回环 HTTP：媒体 Range 服务 + 同步 FX 自动存档
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct LoopbackInfo {
    port: u16,
}

static LOOPBACK: OnceLock<Result<LoopbackInfo, String>> = OnceLock::new();

fn ensure_loopback() -> Result<LoopbackInfo, String> {
    LOOPBACK
        .get_or_init(|| {
            let base = crate::storage::data_root_or_temp();
            for offset in 0..LOOPBACK_PORT_COUNT {
                let port = LOOPBACK_PORT_START + offset;
                match TcpListener::bind(("127.0.0.1", port)) {
                    Ok(listener) => {
                        std::thread::spawn(move || {
                            for stream in listener.incoming() {
                                let Ok(stream) = stream else {
                                    continue;
                                };
                                let base = base.clone();
                                std::thread::spawn(move || handle_connection(stream, &base));
                            }
                        });
                        return Ok(LoopbackInfo { port });
                    }
                    Err(_) => continue,
                }
            }
            Err("P3_LOOPBACK_UNAVAILABLE".to_string())
        })
        .clone()
}

#[derive(Debug)]
struct HttpRequest {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

enum Body {
    Empty,
    Bytes(Vec<u8>),
    File {
        path: PathBuf,
        offset: u64,
        length: u64,
    },
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Body,
}

impl HttpResponse {
    fn json(status: u16, value: &Value, cors: Vec<(String, String)>) -> HttpResponse {
        let text = value.to_string();
        let mut headers = cors;
        headers.push((
            "Content-Type".to_string(),
            "application/json; charset=utf-8".to_string(),
        ));
        headers.push(("Content-Length".to_string(), text.len().to_string()));
        headers.push(("X-Content-Type-Options".to_string(), "nosniff".to_string()));
        HttpResponse {
            status,
            headers,
            body: Body::Bytes(text.into_bytes()),
        }
    }

    fn empty(status: u16, cors: Vec<(String, String)>) -> HttpResponse {
        HttpResponse {
            status,
            headers: cors,
            body: Body::Empty,
        }
    }

    #[cfg(test)]
    fn header_value(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    #[cfg(test)]
    fn body_bytes(&self) -> Vec<u8> {
        match &self.body {
            Body::Empty => Vec::new(),
            Body::Bytes(bytes) => bytes.clone(),
            Body::File {
                path,
                offset,
                length,
            } => {
                let Ok(mut file) = fs::File::open(path) else {
                    return Vec::new();
                };
                if file.seek(SeekFrom::Start(*offset)).is_err() {
                    return Vec::new();
                }
                let mut buffer = vec![0u8; *length as usize];
                if file.read_exact(&mut buffer).is_err() {
                    return Vec::new();
                }
                buffer
            }
        }
    }
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        206 => "Partial Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        416 => "Range Not Satisfiable",
        _ => "OK",
    }
}

fn cors_headers(origin: &str) -> Vec<(String, String)> {
    let mut headers = Vec::new();
    if is_loopback_origin(origin) && origin_port_allowed(origin) {
        headers.push((
            "Access-Control-Allow-Origin".to_string(),
            origin.to_string(),
        ));
        headers.push(("Vary".to_string(), "Origin".to_string()));
        headers.push((
            "Access-Control-Allow-Methods".to_string(),
            "GET, POST, OPTIONS".to_string(),
        ));
        headers.push((
            "Access-Control-Allow-Headers".to_string(),
            "Content-Type, Range".to_string(),
        ));
        headers.push((
            "Access-Control-Expose-Headers".to_string(),
            "Content-Range, Content-Length, Accept-Ranges".to_string(),
        ));
    }
    headers
}

/// 主页面源端口：`main.rs` 起完本地服务立刻写入（方案 04 §3.4 第 4 条）。
/// CORS 只回显这个源（+ 本回环服务自身，供同端口访问）；`0` 表示尚未写入
/// （单元测试直接调 `handle_request` 的场景），此时退回"任意回环源反射"。
static MAIN_PAGE_PORT: AtomicU16 = AtomicU16::new(0);

pub(crate) fn set_main_page_port(port: u16) {
    MAIN_PAGE_PORT.store(port, Ordering::Relaxed);
}

fn origin_port_allowed(origin: &str) -> bool {
    let Ok(port) = origin
        .strip_prefix("http://127.0.0.1:")
        .unwrap_or("")
        .parse::<u16>()
    else {
        return false;
    };
    let main = MAIN_PAGE_PORT.load(Ordering::Relaxed);
    let loopback_port = LOOPBACK
        .get()
        .and_then(|info| info.as_ref().ok())
        .map(|info| info.port);
    origin_port_allowed_with(main, loopback_port, port)
}

/// 纯函数版判定（便于表驱动单测，不碰全局状态）。
fn origin_port_allowed_with(main: u16, loopback_port: Option<u16>, port: u16) -> bool {
    // 尚未写入主端口（单测直接调 handle_request）：退回旧行为，反射任意回环源。
    if main == 0 {
        return true;
    }
    if port == main {
        return true;
    }
    // 本回环服务自己的端口（`<audio>`/`<img>` 的 src 导航不带 Origin，不会走到这；
    // 列上只是让"从媒体服务自己发起的同源请求"也成立）。
    loopback_port == Some(port)
}

fn is_loopback_origin(origin: &str) -> bool {
    let Some(rest) = origin.strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit())
}

fn parse_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (name, value) = match pair.split_once('=') {
            Some(parts) => parts,
            None => (pair, ""),
        };
        if name == key {
            return Some(percent_decode(value));
        }
    }
    None
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = &value[index + 1..index + 3];
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_range_header(value: &str, size: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = value.trim();
    let rest = spec.strip_prefix("bytes=")?;
    let first = rest.split(',').next().unwrap_or("");
    let (start_text, end_text) = match first.split_once('-') {
        Some(parts) => parts,
        None => return Some(Err(())),
    };
    let start_text = start_text.trim();
    let end_text = end_text.trim();
    if start_text.is_empty() {
        // suffix range：bytes=-N
        let Ok(suffix) = end_text.parse::<u64>() else {
            return Some(Err(()));
        };
        if suffix == 0 || size == 0 {
            return Some(Err(()));
        }
        let start = size.saturating_sub(suffix);
        return Some(Ok((start, size - 1)));
    }
    let Ok(start) = start_text.parse::<u64>() else {
        return Some(Err(()));
    };
    if size == 0 || start >= size {
        return Some(Err(()));
    }
    let end = if end_text.is_empty() {
        size - 1
    } else {
        match end_text.parse::<u64>() {
            Ok(end) => end.min(size - 1),
            Err(_) => return Some(Err(())),
        }
    };
    if end < start {
        return Some(Err(()));
    }
    Some(Ok((start, end)))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn read_http_request(stream: &mut TcpStream) -> Option<HttpRequest> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
            break position;
        }
        if buffer.len() > 256 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (target, String::new()),
    };
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            headers.push((key.trim().to_string(), value.trim().to_string()));
        }
    }
    let content_length = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    Some(HttpRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn write_response(stream: &mut TcpStream, response: &HttpResponse) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n",
        response.status,
        status_text(response.status)
    );
    for (key, value) in &response.headers {
        head.push_str(&format!("{key}: {value}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    match &response.body {
        Body::Empty => {}
        Body::Bytes(bytes) => {
            let _ = stream.write_all(bytes);
        }
        Body::File {
            path,
            offset,
            length,
        } => {
            if let Ok(mut file) = fs::File::open(path) {
                if file.seek(SeekFrom::Start(*offset)).is_ok() {
                    let mut remaining = *length;
                    let mut buffer = [0u8; 64 * 1024];
                    while remaining > 0 {
                        let take = remaining.min(buffer.len() as u64) as usize;
                        match file.read(&mut buffer[..take]) {
                            Ok(0) | Err(_) => break,
                            Ok(read) => {
                                if stream.write_all(&buffer[..read]).is_err() {
                                    break;
                                }
                                remaining -= read as u64;
                            }
                        }
                    }
                }
            }
        }
    }
    let _ = stream.flush();
}

fn handle_connection(mut stream: TcpStream, base: &Path) {
    let Some(request) = read_http_request(&mut stream) else {
        return;
    };
    let response = handle_request(&request, base);
    write_response(&mut stream, &response);
}

fn media_response(
    base: &Path,
    kind: &str,
    id: &str,
    query: &str,
    range_header: Option<&str>,
    cors: Vec<(String, String)>,
) -> HttpResponse {
    let mut headers = cors;
    let not_found = || {
        let mut missing = headers.clone();
        missing.push(("X-Content-Type-Options".to_string(), "nosniff".to_string()));
        HttpResponse {
            status: 404,
            headers: missing,
            body: Body::Bytes(b"Not found".to_vec()),
        }
    };
    let token = parse_query_param(query, "cap").unwrap_or_default();
    // 每个音频 Range 请求都会走这里：旧实现每次重读并解析整份索引（大曲库数百毫秒），
    // 现在命中内存里的索引缓存，只剩一次 metadata + 哈希查找。
    let cached = load_library_cached(base);
    let library = &cached.library;
    if !is_valid_token(&token) || token != library.media_token {
        return not_found();
    }
    let Some(record) = cached.find(id) else {
        return not_found();
    };
    let file_path = if kind == "audio" {
        let path = PathBuf::from(map_str(record, "audioPath"));
        if !is_supported_audio_path(&path) {
            return not_found();
        }
        path
    } else {
        let path = PathBuf::from(map_str(record, "coverPath"));
        if path.as_os_str().is_empty()
            || !is_path_inside(&cover_directory(base), &path)
            || cover_mime_for_extension(&format!(".{}", ext_lower(&path))).is_none()
        {
            return not_found();
        }
        path
    };
    let Ok(metadata) = fs::metadata(&file_path) else {
        return not_found();
    };
    if !metadata.is_file() {
        return not_found();
    }
    let size = metadata.len();
    let range = range_header.and_then(|header| parse_range_header(header, size));
    if let Some(Err(())) = range {
        headers.push(("Content-Range".to_string(), format!("bytes */{size}")));
        headers.push(("X-Content-Type-Options".to_string(), "nosniff".to_string()));
        return HttpResponse {
            status: 416,
            headers,
            body: Body::Empty,
        };
    }
    let (start, end) = match range {
        Some(Ok((start, end))) => (start, end),
        _ => (0, size.saturating_sub(1)),
    };
    let content_type = if kind == "audio" {
        match ext_lower(&file_path).as_str() {
            "mp3" => "audio/mpeg",
            "flac" => "audio/flac",
            "wav" => "audio/wav",
            "ogg" => "audio/ogg",
            "m4a" => "audio/mp4",
            "aac" => "audio/aac",
            "opus" => "audio/ogg",
            _ => "application/octet-stream",
        }
        .to_string()
    } else {
        match cover_mime_for_extension(&format!(".{}", ext_lower(&file_path))) {
            Some(mime) => mime.to_string(),
            None => "application/octet-stream".to_string(),
        }
    };
    let length = if size == 0 { 0 } else { end - start + 1 };
    headers.push(("Content-Type".to_string(), content_type));
    headers.push(("Content-Length".to_string(), length.to_string()));
    headers.push(("Accept-Ranges".to_string(), "bytes".to_string()));
    headers.push((
        "Cross-Origin-Resource-Policy".to_string(),
        "cross-origin".to_string(),
    ));
    headers.push((
        "Cache-Control".to_string(),
        "private, max-age=300".to_string(),
    ));
    headers.push(("X-Content-Type-Options".to_string(), "nosniff".to_string()));
    if range.is_some() {
        headers.push((
            "Content-Range".to_string(),
            format!("bytes {start}-{end}/{size}"),
        ));
    }
    HttpResponse {
        status: if range.is_some() { 206 } else { 200 },
        headers,
        body: if length == 0 {
            Body::Empty
        } else {
            Body::File {
                path: file_path,
                offset: start,
                length,
            }
        },
    }
}

fn fx_autosave_path(base: &Path) -> PathBuf {
    base.join(FX_AUTOSAVE_FILE)
}

fn read_fx_autosave_at(base: &Path) -> Option<Value> {
    let path = fx_autosave_path(base);
    let metadata = fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > FX_AUTOSAVE_MAX_BYTES as u64 {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    if value.is_object() {
        Some(value)
    } else {
        None
    }
}

fn write_fx_autosave_at(base: &Path, payload: &Value) -> Value {
    if !payload.is_object() {
        return json!({ "ok": false, "error": "INVALID_AUTOSAVE_PAYLOAD" });
    }
    let text = payload.to_string();
    if text.len() > FX_AUTOSAVE_MAX_BYTES {
        return json!({ "ok": false, "error": "AUTOSAVE_PAYLOAD_TOO_LARGE" });
    }
    if let Err(error) = fs::create_dir_all(base) {
        return json!({ "ok": false, "error": error.to_string() });
    }
    let path = fx_autosave_path(base);
    let temporary = base.join(format!("{FX_AUTOSAVE_FILE}.tmp"));
    if let Err(error) = fs::write(&temporary, text.as_bytes()) {
        return json!({ "ok": false, "error": error.to_string() });
    }
    if let Err(error) = fs::rename(&temporary, &path) {
        let _ = fs::remove_file(&temporary);
        return json!({ "ok": false, "error": error.to_string() });
    }
    json!({ "ok": true })
}

fn user_prefs_path(base: &Path) -> PathBuf {
    base.join(USER_PREFS_FILE)
}

/// 读回用户配置镜像。文件不存在 / 损坏都只返回 `{}`，绝不阻塞启动。
fn read_user_prefs_at(base: &Path) -> Value {
    let path = user_prefs_path(base);
    let Ok(metadata) = fs::metadata(&path) else {
        return json!({ "ok": true, "prefs": {} });
    };
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > USER_PREFS_MAX_BYTES as u64 {
        return json!({ "ok": true, "prefs": {} });
    }
    match fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    {
        Some(Value::Object(map)) => json!({ "ok": true, "prefs": map }),
        _ => json!({ "ok": true, "prefs": {} }),
    }
}

fn write_user_prefs_at(base: &Path, prefs: &Value) -> Value {
    let Some(object) = prefs.as_object() else {
        return json!({ "ok": false, "error": "INVALID_USER_PREFS_PAYLOAD" });
    };
    // 只接受 `mineradio-` 前缀、字符串值的条目，避免把这文件当成任意 KV 存储。
    let mut clean = serde_json::Map::new();
    for (key, value) in object {
        if !key.starts_with("mineradio-") {
            continue;
        }
        let Some(text) = value.as_str() else {
            continue;
        };
        clean.insert(key.clone(), Value::String(text.to_string()));
    }
    let payload = Value::Object(clean);
    let text = payload.to_string();
    if text.len() > USER_PREFS_MAX_BYTES {
        return json!({ "ok": false, "error": "USER_PREFS_PAYLOAD_TOO_LARGE" });
    }
    if let Err(error) = fs::create_dir_all(base) {
        return json!({ "ok": false, "error": error.to_string() });
    }
    let path = user_prefs_path(base);
    let temporary = base.join(format!("{USER_PREFS_FILE}.tmp"));
    if let Err(error) = fs::write(&temporary, text.as_bytes()) {
        return json!({ "ok": false, "error": error.to_string() });
    }
    if let Err(error) = fs::rename(&temporary, &path) {
        let _ = fs::remove_file(&temporary);
        return json!({ "ok": false, "error": error.to_string() });
    }
    json!({ "ok": true, "count": payload.as_object().map(|map| map.len()).unwrap_or(0) })
}

fn handle_request(request: &HttpRequest, base: &Path) -> HttpResponse {
    let origin = request.header("origin").unwrap_or("");
    let cors = cors_headers(origin);
    let method = request.method.to_ascii_uppercase();
    if method == "OPTIONS" {
        return HttpResponse::empty(204, cors);
    }
    if method == "GET" && request.path == "/p3/ping" {
        return HttpResponse::json(200, &json!({ "ok": true, "service": "p3-files" }), cors);
    }
    if method == "GET" && request.path == "/p3/fx-autosave/read" {
        return HttpResponse::json(
            200,
            &json!({ "ok": true, "payload": read_fx_autosave_at(base) }),
            cors,
        );
    }
    if method == "POST" && request.path == "/p3/fx-autosave/save" {
        let payload: Value = match serde_json::from_slice(&request.body) {
            Ok(value) => value,
            Err(_) => {
                return HttpResponse::json(
                    200,
                    &json!({ "ok": false, "error": "INVALID_AUTOSAVE_PAYLOAD" }),
                    cors,
                )
            }
        };
        return HttpResponse::json(200, &write_fx_autosave_at(base, &payload), cors);
    }
    if method == "GET" && request.path == "/p3/user-prefs/read" {
        return HttpResponse::json(200, &read_user_prefs_at(base), cors);
    }
    if method == "POST" && request.path == "/p3/user-prefs/save" {
        let payload: Value = match serde_json::from_slice(&request.body) {
            Ok(value) => value,
            Err(_) => {
                return HttpResponse::json(
                    200,
                    &json!({ "ok": false, "error": "INVALID_USER_PREFS_PAYLOAD" }),
                    cors,
                )
            }
        };
        return HttpResponse::json(200, &write_user_prefs_at(base, &payload), cors);
    }
    if let Some(rest) = request.path.strip_prefix("/p3/media/") {
        let mut segments = rest.splitn(2, '/');
        let kind = segments.next().unwrap_or("");
        let id = percent_decode(segments.next().unwrap_or("")).to_ascii_lowercase();
        if (kind == "audio" || kind == "cover")
            && id.len() == 24
            && id.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return media_response(
                base,
                kind,
                &id,
                &request.query,
                request.header("range"),
                cors,
            );
        }
    }
    HttpResponse::json(404, &json!({ "ok": false, "error": "NOT_FOUND" }), cors)
}

// ---------------------------------------------------------------------------
// 监听器（轮询实现）
// ---------------------------------------------------------------------------

type WatcherStop = mpsc::Sender<()>;
static WATCHER: OnceLock<Mutex<Option<WatcherStop>>> = OnceLock::new();

fn watcher_slot() -> &'static Mutex<Option<WatcherStop>> {
    WATCHER.get_or_init(|| Mutex::new(None))
}

fn start_watcher(app: tauri::AppHandle) -> Value {
    let base = crate::storage::data_root_or_temp();
    // 跨 tick 复用同一个 `WatchScanner`：目录 mtime 没变的目录不再 read_dir，只刷新音频文件
    // 的 (mtime, size)；状态变化后仍走原来的 sync_watched_folders_at 导入/清理。
    let roots = watched_roots(&base);
    let mut scanner = WatchScanner::default();
    let (directories, skipped, snapshot) = scan_watch_directories(&mut scanner, &roots);
    let directory_count = directories.len();
    let guard = match watcher_slot().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if guard.is_some() {
        return json!({ "ok": true, "watching": true, "alreadyWatching": true, "directories": directory_count });
    }
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let base_for_thread = base.clone();
    let mut previous_directories = directories;
    let mut previous = snapshot;
    std::thread::spawn(move || {
        // 每个 tick 重新算目录集合：JS 的 chokidar 在导入新根目录后会 add 新路径，
        // 这里没有 watcher 依赖，改成"每轮从曲库记录重算 roots"，导入后自动生效。
        loop {
            match stop_rx.recv_timeout(LOCAL_LIBRARY_WATCH_POLL_INTERVAL) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            let roots = watched_roots(&base_for_thread);
            let (next_directories, _skipped, next) = scan_watch_directories(&mut scanner, &roots);
            if next == previous && next_directories.len() == previous_directories.len() {
                // 只有非音频文件变动（封面/歌词/txt）时旧实现会做一次必然 no-op 的同步；
                // 这里直接跳过，没有任何外部可观察差异。
                continue;
            }
            previous_directories = next_directories;
            previous = next;
            let result =
                sync_watched_folders_at(&base_for_thread, &previous_directories, port_or_zero());
            let added = result.get("added").and_then(Value::as_u64).unwrap_or(0);
            let removed = result.get("removed").and_then(Value::as_u64).unwrap_or(0);
            if added > 0 || removed > 0 {
                let _ = app.emit(
                    EVENT_LOCAL_LIBRARY_CHANGED,
                    json!({ "added": added, "removed": removed }),
                );
            }
        }
    });
    drop(guard);
    let mut guard = match watcher_slot().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard = Some(stop_tx);
    json!({ "ok": true, "watching": true, "directories": directory_count, "skipped": skipped })
}

fn stop_watcher() -> Value {
    let guard = match watcher_slot().lock() {
        Ok(mut guard) => guard.take(),
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            guard.take()
        }
    };
    if let Some(stop) = guard {
        let _ = stop.send(());
        json!({ "ok": true, "watching": false })
    } else {
        json!({ "ok": true, "watching": false, "alreadyStopped": true })
    }
}

// ---------------------------------------------------------------------------
// Tauri 命令
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn p3_files_ensure_loopback() -> Value {
    match ensure_loopback() {
        Ok(info) => json!({ "ok": true, "port": info.port }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

#[tauri::command]
pub async fn clear_netease_music_login(window: tauri::WebviewWindow) -> Value {
    clear_provider_cookies(&window, "netease")
}

#[tauri::command]
pub async fn clear_qq_music_login(window: tauri::WebviewWindow) -> Value {
    clear_provider_cookies(&window, "qq")
}

#[tauri::command]
pub async fn clear_kugou_music_login(window: tauri::WebviewWindow) -> Value {
    clear_provider_cookies(&window, "kugou")
}

#[tauri::command]
pub fn clear_qishui_music_login() -> Value {
    truncate_qishui_files(&qishui_file_paths())
}

#[tauri::command]
pub fn export_login_cookie(provider: String) -> Value {
    export_login_cookie_value(&provider)
}

#[tauri::command]
pub async fn export_json_file(default_name: Option<String>, text: Option<String>) -> Value {
    let mut name = sanitize_export_default_name(default_name.as_deref().unwrap_or(""));
    if !name.to_ascii_lowercase().ends_with(".json") {
        name.push_str(".json");
    }
    let text = text.unwrap_or_default();
    match run_blocking(move || {
        match pick_paths(
            None,
            DialogMode::SaveFile,
            "导出 Mineradio 存档",
            Some(&name),
        ) {
            DialogOutcome::Picked(paths) => {
                let target = &paths[0];
                match fs::write(target, text.as_bytes()) {
                    Ok(()) => json!({ "ok": true, "filePath": target.to_string_lossy() }),
                    Err(error) => json!({ "ok": false, "error": error.to_string() }),
                }
            }
            DialogOutcome::Canceled => dialog_canceled(),
            DialogOutcome::Failed(message) => dialog_failed(message),
        }
    })
    .await
    {
        Ok(value) => value,
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

#[tauri::command]
pub async fn import_json_file() -> Value {
    match run_blocking(|| {
        match pick_paths(
            None,
            DialogMode::OpenFile { multiple: false },
            "导入 Mineradio 存档",
            None,
        ) {
            DialogOutcome::Picked(paths) => {
                let path = &paths[0];
                match fs::read_to_string(path) {
                    Ok(text) => {
                        json!({ "ok": true, "text": text, "filePath": path.to_string_lossy() })
                    }
                    Err(error) => json!({ "ok": false, "error": error.to_string() }),
                }
            }
            DialogOutcome::Canceled => dialog_canceled(),
            DialogOutcome::Failed(message) => dialog_failed(message),
        }
    })
    .await
    {
        Ok(value) => value,
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

#[tauri::command]
pub async fn choose_cache_directory(window: tauri::WebviewWindow) -> Value {
    let owner = window_owner(&window);
    match run_blocking(move || {
        match pick_paths(
            owner,
            DialogMode::OpenDirectory,
            "选择 Mineradio 缓存目录",
            None,
        ) {
            DialogOutcome::Picked(paths) => json!({
                "ok": true,
                "canceled": false,
                "rootPath": normalize_root_path(&paths[0]),
            }),
            DialogOutcome::Canceled => json!({ "ok": true, "canceled": true }),
            DialogOutcome::Failed(message) => json!({ "ok": false, "error": message }),
        }
    })
    .await
    {
        Ok(value) => value,
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

#[tauri::command]
pub async fn export_playlist_file(name: Option<String>, tracks: Option<Value>) -> Value {
    let list = match tracks {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    let export = build_transfer_payload(name.as_deref().unwrap_or(""), &list);
    if export.get("count").and_then(Value::as_u64) == Some(0) {
        return json!({
            "ok": false,
            "error": "PLAYLIST_TRANSFER_EMPTY",
            "skippedInvalid": export.get("skippedInvalid").cloned().unwrap_or(json!(0)),
        });
    }
    let file_name = default_export_file_name(name.as_deref().unwrap_or(""));
    match run_blocking(move || {
        match pick_paths(None, DialogMode::SaveFile, "导出歌单文件", Some(&file_name)) {
            DialogOutcome::Picked(paths) => {
                let target = &paths[0];
                let text =
                    serde_json::to_string_pretty(&export).unwrap_or_else(|_| "{}".to_string());
                match fs::write(target, text.as_bytes()) {
                    Ok(()) => json!({
                        "ok": true,
                        "filePath": target.to_string_lossy(),
                        "count": export.get("count").cloned().unwrap_or(json!(0)),
                    }),
                    Err(error) => json!({ "ok": false, "error": error.to_string() }),
                }
            }
            DialogOutcome::Canceled => dialog_canceled(),
            DialogOutcome::Failed(message) => dialog_failed(message),
        }
    })
    .await
    {
        Ok(value) => value,
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

#[tauri::command]
pub async fn import_playlist_file() -> Value {
    match run_blocking(|| {
        match pick_paths(
            None,
            DialogMode::OpenFile { multiple: false },
            "导入歌单文件",
            None,
        ) {
            DialogOutcome::Picked(paths) => {
                let path = paths[0].clone();
                let file_path = path.to_string_lossy().to_string();
                match read_transfer_file(&path) {
                    Ok(text) => {
                        let parsed = parse_transfer_payload(&text);
                        let ok = parsed.get("ok").and_then(Value::as_bool).unwrap_or(false);
                        let empty = parsed
                            .get("tracks")
                            .and_then(Value::as_array)
                            .map(|tracks| tracks.is_empty())
                            .unwrap_or(true);
                        let mut object = match parsed {
                            Value::Object(object) => object,
                            _ => Map::new(),
                        };
                        let _ = object.insert("filePath".to_string(), Value::String(file_path));
                        if !ok || empty {
                            if !object.contains_key("error") {
                                let _ = object.insert(
                                    "error".to_string(),
                                    Value::String("PLAYLIST_TRANSFER_EMPTY".to_string()),
                                );
                            }
                            return Value::Object(object);
                        }
                        let fallback_name = transfer_file_name_from_path(&path);
                        if object
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::is_empty)
                            .unwrap_or(true)
                        {
                            let _ = object.insert(
                                "name".to_string(),
                                Value::String(truncate_chars(&fallback_name, 80)),
                            );
                        }
                        Value::Object(object)
                    }
                    Err(error) => json!({ "ok": false, "error": error, "filePath": file_path }),
                }
            }
            DialogOutcome::Canceled => dialog_canceled(),
            DialogOutcome::Failed(message) => dialog_failed(message),
        }
    })
    .await
    {
        Ok(value) => value,
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

#[tauri::command]
pub fn list_local_music_library() -> Value {
    list_tracks_with_port(&crate::storage::data_root_or_temp(), port_or_zero())
}

#[tauri::command]
pub fn read_local_music_lyric(local_file_id: String) -> Value {
    lyric_for_track(&crate::storage::data_root_or_temp(), &local_file_id)
}

#[tauri::command]
pub fn resolve_local_music_track(local_file_id: String) -> Value {
    resolve_track_value(&crate::storage::data_root_or_temp(), &local_file_id)
}

#[tauri::command]
pub async fn import_local_music_files(
    window: tauri::WebviewWindow,
    paths: Option<Value>,
    replace: Option<bool>,
) -> Value {
    let base = crate::storage::data_root_or_temp();
    let replace = replace.unwrap_or(false);
    let port = port_or_zero();
    let provided: Vec<String> = match paths {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| item.as_str().map(ToString::to_string))
            .collect(),
        _ => Vec::new(),
    };
    if !provided.is_empty() {
        return run_blocking(move || import_files_at(&base, &provided, replace, port))
            .await
            .unwrap_or_else(
                |error| json!({ "ok": false, "count": 0, "tracks": [], "error": error }),
            );
    }
    // 偏差：Electron 用 `webUtils.getPathForFile(File)` 从 <input type=file> 拿到真实路径，
    // WebView2/Tauri 没有等价 API，拿不到 File 的路径 → 退化成原生多选对话框。
    let owner = window_owner(&window);
    let base_for_dialog = base.clone();
    match run_blocking(move || {
        match pick_paths(
            owner,
            DialogMode::OpenFile { multiple: true },
            "导入本地音乐",
            None,
        ) {
            DialogOutcome::Picked(paths) => {
                let paths: Vec<String> = paths
                    .into_iter()
                    .map(|path| path.to_string_lossy().to_string())
                    .collect();
                import_files_at(&base_for_dialog, &paths, replace, port)
            }
            DialogOutcome::Canceled => json!({
                "ok": true,
                "canceled": true,
                "count": 0,
                "tracks": [],
                "failures": [],
            }),
            DialogOutcome::Failed(message) => {
                json!({ "ok": false, "count": 0, "tracks": [], "error": message })
            }
        }
    })
    .await
    {
        Ok(value) => value,
        Err(error) => json!({ "ok": false, "count": 0, "tracks": [], "error": error }),
    }
}

#[tauri::command]
pub fn remove_local_music_tracks(ids: Option<Value>) -> Value {
    let ids: Vec<String> = match ids {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| item.as_str().map(ToString::to_string))
            .collect(),
        Some(Value::String(id)) => vec![id],
        _ => Vec::new(),
    };
    remove_tracks_at(&crate::storage::data_root_or_temp(), &ids, port_or_zero())
}

#[tauri::command]
pub fn start_local_music_library_watching(app: tauri::AppHandle) -> Value {
    start_watcher(app)
}

#[tauri::command]
pub fn stop_local_music_library_watching() -> Value {
    stop_watcher()
}

#[tauri::command]
pub fn read_current_fx_autosave_sync() -> Value {
    json!({ "ok": true, "payload": read_fx_autosave_at(&crate::storage::data_root_or_temp()) })
}

#[tauri::command]
pub fn read_current_fx_autosave() -> Value {
    json!({ "ok": true, "payload": read_fx_autosave_at(&crate::storage::data_root_or_temp()) })
}

#[tauri::command]
pub fn save_current_fx_autosave(payload: Value) -> Value {
    write_fx_autosave_at(&crate::storage::data_root_or_temp(), &payload)
}

#[tauri::command]
pub fn save_current_fx_autosave_sync(payload: Value) -> Value {
    write_fx_autosave_at(&crate::storage::data_root_or_temp(), &payload)
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        // `std::env::temp_dir()` 读的是 TEMP 环境变量：GitHub Windows runner 上它是 8.3
        // 短路径（`C:\Users\RUNNER~1\...`），而库里记录的 audioPath 走 absolute_path →
        // canonicalize 成长路径（`C:\Users\runneradmin\...`）。watcher 根目录来自 audioPath，
        // 两者直接比较会在 CI 上假失败。先把临时根 canonicalize 成与库一致的形态。
        let temp_root = strip_verbatim(
            fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir()),
        );
        let directory = temp_root.join(format!(
            "mineradio-p3-files-{tag}-{}-{unique}-{}",
            std::process::id(),
            now_ms_u64()
        ));
        fs::create_dir_all(&directory).expect("create temp dir");
        directory
    }

    fn syncsafe(value: u32) -> [u8; 4] {
        [
            ((value >> 21) & 0x7F) as u8,
            ((value >> 14) & 0x7F) as u8,
            ((value >> 7) & 0x7F) as u8,
            (value & 0x7F) as u8,
        ]
    }

    fn id3_text_frame(frame_id: &str, text: &str, version: u8) -> Vec<u8> {
        let mut body = vec![3u8];
        body.extend_from_slice(text.as_bytes());
        body.push(0);
        let mut frame = Vec::new();
        frame.extend_from_slice(frame_id.as_bytes());
        if version >= 4 {
            frame.extend_from_slice(&syncsafe(body.len() as u32));
        } else {
            frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        }
        frame.extend_from_slice(&[0u8, 0u8]);
        frame.extend_from_slice(&body);
        frame
    }

    fn id3_sample(version: u8) -> Vec<u8> {
        let mut frames = Vec::new();
        frames.extend_from_slice(&id3_text_frame("TIT2", "Test Song", version));
        frames.extend_from_slice(&id3_text_frame("TPE1", "Test Artist", version));
        frames.extend_from_slice(&id3_text_frame("TALB", "Test Album", version));
        // USLT：encoding + 3 字节语言 + descriptor + 歌词
        let mut body = vec![3u8];
        body.extend_from_slice(b"eng");
        body.push(0);
        body.extend_from_slice("[00:01.00]hello".as_bytes());
        let mut frame = Vec::new();
        frame.extend_from_slice(b"USLT");
        if version >= 4 {
            frame.extend_from_slice(&syncsafe(body.len() as u32));
        } else {
            frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        }
        frame.extend_from_slice(&[0u8, 0u8]);
        frame.extend_from_slice(&body);
        frames.extend_from_slice(&frame);
        let mut output = b"ID3".to_vec();
        output.push(version);
        output.push(0);
        output.push(0);
        output.extend_from_slice(&syncsafe(frames.len() as u32));
        output.extend_from_slice(&frames);
        output
    }

    fn flac_sample() -> Vec<u8> {
        let mut streaminfo = vec![0u8; 34];
        let sample_rate: u64 = 44_100;
        let total_samples: u64 = 88_200; // 2 秒
        let packed = (sample_rate << 44) | ((2u64 - 1) << 41) | ((16u64 - 1) << 36) | total_samples;
        streaminfo[10..18].copy_from_slice(&packed.to_be_bytes());
        let vendor = b"mineradio-test";
        let comments = ["TITLE=Flac Song", "ARTIST=Flac Artist", "ALBUM=Flac Album"];
        let mut vorbis = Vec::new();
        vorbis.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        vorbis.extend_from_slice(vendor);
        vorbis.extend_from_slice(&(comments.len() as u32).to_le_bytes());
        for comment in comments {
            vorbis.extend_from_slice(&(comment.len() as u32).to_le_bytes());
            vorbis.extend_from_slice(comment.as_bytes());
        }
        let mut output = b"fLaC".to_vec();
        output.push(0);
        output.extend_from_slice(&(34u32).to_be_bytes()[1..]);
        output.extend_from_slice(&streaminfo);
        output.push(0x84);
        output.extend_from_slice(&(vorbis.len() as u32).to_be_bytes()[1..]);
        output.extend_from_slice(&vorbis);
        output
    }

    fn wav_sample(seconds: u32) -> Vec<u8> {
        let byte_rate = 44_100u32 * 2 * 2;
        let data_size = byte_rate * seconds;
        let mut output = b"RIFF".to_vec();
        output.extend_from_slice(&(36 + data_size).to_le_bytes());
        output.extend_from_slice(b"WAVE");
        output.extend_from_slice(b"fmt ");
        output.extend_from_slice(&16u32.to_le_bytes());
        output.extend_from_slice(&1u16.to_le_bytes());
        output.extend_from_slice(&2u16.to_le_bytes());
        output.extend_from_slice(&44_100u32.to_le_bytes());
        output.extend_from_slice(&byte_rate.to_le_bytes());
        output.extend_from_slice(&4u16.to_le_bytes());
        output.extend_from_slice(&16u16.to_le_bytes());
        output.extend_from_slice(b"data");
        output.extend_from_slice(&data_size.to_le_bytes());
        output
    }

    fn write_sample(directory: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = directory.join(name);
        fs::write(&path, bytes).expect("write sample");
        path
    }

    #[test]
    fn parses_id3v23_tags() {
        let directory = temp_dir("id3v23");
        let path = write_sample(&directory, "song.mp3", &id3_sample(3));
        let tags = read_mp3_tags(&fs::read(&path).unwrap()).expect("id3v2.3 tags");
        assert_eq!(tags.title, "Test Song");
        assert_eq!(tags.artist, "Test Artist");
        assert_eq!(tags.album, "Test Album");
        assert!(tags.lyric.contains("hello"));
    }

    #[test]
    fn parses_id3v24_tags() {
        let directory = temp_dir("id3v24");
        let path = write_sample(&directory, "song.mp3", &id3_sample(4));
        let tags = read_mp3_tags(&fs::read(&path).unwrap()).expect("id3v2.4 tags");
        assert_eq!(tags.title, "Test Song");
        assert_eq!(tags.album, "Test Album");
    }

    #[test]
    fn parses_flac_streaminfo_and_vorbis_comment() {
        let directory = temp_dir("flac");
        let path = write_sample(&directory, "song.flac", &flac_sample());
        let tags = read_flac_tags(&fs::read(&path).unwrap()).expect("flac tags");
        assert_eq!(tags.title, "Flac Song");
        assert_eq!(tags.artist, "Flac Artist");
        assert_eq!(tags.album, "Flac Album");
        assert!(
            (tags.duration - 2.0).abs() < 0.001,
            "duration was {}",
            tags.duration
        );
    }

    #[test]
    fn parses_wav_duration() {
        let directory = temp_dir("wav");
        let path = write_sample(&directory, "song.wav", &wav_sample(3));
        let duration = read_wav_duration(&fs::read(&path).unwrap()).expect("wav duration");
        assert!((duration - 3.0).abs() < 0.001, "duration was {duration}");
    }

    #[test]
    fn decodes_utf16_le_lyrics_with_bom() {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "[00:01.00]你好".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_lyric_buffer(&bytes), "[00:01.00]你好");
    }

    #[test]
    fn local_file_id_is_24_hex_and_stable() {
        let directory = temp_dir("id");
        let path = write_sample(&directory, "song.mp3", &id3_sample(3));
        let first = local_file_id(&path);
        let second = local_file_id(&path);
        assert_eq!(first, second);
        assert_eq!(first.len(), 24);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn audio_revision_matches_js_base36_layout() {
        assert_eq!(audio_revision(0, 0.0), "0-0");
        assert_eq!(audio_revision(255, 1000.0), "rs-73");
    }

    #[test]
    fn parse_byte_range_cases() {
        assert_eq!(parse_range_header("bytes=0-9", 100), Some(Ok((0, 9))));
        assert_eq!(parse_range_header("bytes=90-", 100), Some(Ok((90, 99))));
        assert_eq!(parse_range_header("bytes=-10", 100), Some(Ok((90, 99))));
        assert_eq!(parse_range_header("bytes=100-", 100), Some(Err(())));
        assert_eq!(parse_range_header("bytes=0-200", 100), Some(Ok((0, 99))));
        assert_eq!(parse_range_header("not-bytes", 100), None);
    }

    #[test]
    fn builds_and_parses_transfer_payload() {
        let track = json!({
            "id": "netease:1",
            "provider": "netease",
            "source": "netease",
            "name": "Song",
            "artist": "Artist",
            "duration": 200,
        });
        let payload = build_transfer_payload("我的歌单", &[track.clone(), track.clone()]);
        assert_eq!(
            payload.get("format").and_then(Value::as_str),
            Some(PLAYLIST_TRANSFER_FORMAT)
        );
        assert_eq!(payload.get("count").and_then(Value::as_u64), Some(1));
        assert_eq!(
            payload.get("skippedDuplicate").and_then(Value::as_u64),
            Some(1)
        );
        let text = payload.to_string();
        let parsed = parse_transfer_payload(&text);
        assert_eq!(parsed.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(parsed.get("name").and_then(Value::as_str), Some("我的歌单"));
        assert_eq!(
            parsed.get("tracks").and_then(Value::as_array).map(Vec::len),
            Some(1)
        );
    }

    #[test]
    fn transfer_parser_rejects_invalid_payloads() {
        let invalid = parse_transfer_payload("not json");
        assert_eq!(
            invalid.get("error").and_then(Value::as_str),
            Some("PLAYLIST_TRANSFER_INVALID_JSON")
        );
        let foreign = parse_transfer_payload(r#"{"format":"other","tracks":[]}"#);
        assert_eq!(
            foreign.get("error").and_then(Value::as_str),
            Some("PLAYLIST_TRANSFER_FOREIGN_FORMAT")
        );
        let no_tracks = parse_transfer_payload(r#"{"format":"mineradio-playlist","tracks":"x"}"#);
        assert_eq!(
            no_tracks.get("error").and_then(Value::as_str),
            Some("PLAYLIST_TRANSFER_NO_TRACKS")
        );
    }

    #[test]
    fn import_list_lyric_remove_roundtrip() {
        let base = temp_dir("library");
        let media = temp_dir("media");
        let audio = write_sample(&media, "song.mp3", &id3_sample(3));
        fs::write(media.join("song.lrc"), "[00:01.00]同名单曲").unwrap();
        let id = local_file_id(&audio);
        let imported = import_files_at(&base, &[audio.to_string_lossy().to_string()], false, 0);
        assert_eq!(imported.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(imported.get("count").and_then(Value::as_u64), Some(1));
        let tracks = imported.get("tracks").and_then(Value::as_array).unwrap();
        assert_eq!(
            tracks[0].get("localFileId").and_then(Value::as_str),
            Some(id.as_str())
        );
        assert_eq!(
            tracks[0].get("name").and_then(Value::as_str),
            Some("Test Song")
        );
        assert_eq!(
            tracks[0].get("hasLyric").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            tracks[0].get("lyricSource").and_then(Value::as_str),
            Some("sidecar")
        );

        let listed = list_tracks_with_port(&base, 0);
        assert_eq!(listed.get("count").and_then(Value::as_u64), Some(1));
        assert_eq!(listed.get("missing").and_then(Value::as_u64), Some(0));

        let lyric = lyric_for_track(&base, &id);
        assert_eq!(
            lyric.get("lyric").and_then(Value::as_str),
            Some("[00:01.00]同名单曲")
        );

        let removed = remove_tracks_at(&base, &[format!("local:{id}")], 0);
        assert_eq!(removed.get("count").and_then(Value::as_u64), Some(0));

        let invalid = lyric_for_track(&base, "nope");
        assert_eq!(
            invalid.get("error").and_then(Value::as_str),
            Some("LOCAL_TRACK_INVALID")
        );
    }

    #[test]
    fn import_rejects_unsupported_empty_input() {
        let base = temp_dir("library-empty");
        let result = import_files_at(&base, &[], false, 0);
        assert_eq!(result.get("ok").and_then(Value::as_bool), Some(false));
        assert_eq!(
            result.get("error").and_then(Value::as_str),
            Some("NO_SUPPORTED_LOCAL_AUDIO")
        );
    }

    #[test]
    fn watcher_sync_discovers_and_prunes() {
        let base = temp_dir("watch-base");
        let media = temp_dir("watch-media");
        let first = write_sample(&media, "first.mp3", &id3_sample(3));
        let imported = import_files_at(&base, &[first.to_string_lossy().to_string()], false, 0);
        assert_eq!(imported.get("count").and_then(Value::as_u64), Some(1));
        let directories = vec![media.clone()];
        let second = write_sample(&media, "second.mp3", &id3_sample(3));
        let synced = sync_watched_folders_at(&base, &directories, 0);
        assert_eq!(synced.get("added").and_then(Value::as_u64), Some(1));
        assert_eq!(synced.get("removed").and_then(Value::as_u64), Some(0));
        fs::remove_file(&second).unwrap();
        let pruned = sync_watched_folders_at(&base, &directories, 0);
        assert_eq!(pruned.get("removed").and_then(Value::as_u64), Some(1));
    }

    #[test]
    fn watch_directory_collection_respects_cap_and_depth() {
        let root = temp_dir("watch-collect");
        let nested = root.join("album");
        fs::create_dir_all(&nested).unwrap();
        write_sample(&root, "root.mp3", &id3_sample(3));
        write_sample(&nested, "nested.mp3", &id3_sample(3));
        let (directories, skipped) = collect_watchable_directories(&root, 10);
        assert!(skipped == 0);
        assert_eq!(directories.len(), 2);
        let (capped, skipped) = collect_watchable_directories(&root, 1);
        assert_eq!(capped.len(), 1);
        assert_eq!(skipped, 1);
    }

    #[test]
    fn fx_autosave_read_write_roundtrip() {
        let base = temp_dir("fx");
        assert_eq!(read_fx_autosave_at(&base), None);
        let written = write_fx_autosave_at(&base, &json!({"eq": "flat", "volume": 0.5}));
        assert_eq!(written.get("ok").and_then(Value::as_bool), Some(true));
        let payload = read_fx_autosave_at(&base).expect("payload");
        assert_eq!(payload.get("eq").and_then(Value::as_str), Some("flat"));
        let invalid = write_fx_autosave_at(&base, &json!([1, 2, 3]));
        assert_eq!(
            invalid.get("error").and_then(Value::as_str),
            Some("INVALID_AUTOSAVE_PAYLOAD")
        );
        // 非对象内容不能覆盖已有存档。
        assert!(read_fx_autosave_at(&base).is_some());
    }

    #[test]
    fn cors_origin_allowing_follows_the_main_page_port() {
        // 未注入主端口：退回旧反射行为（单测直接调 handle_request 的兼容面）。
        assert!(origin_port_allowed_with(0, Some(47840), 51234));
        // 注入后：只放行主页面源与回环服务自身端口。
        assert!(origin_port_allowed_with(41234, Some(47840), 41234));
        assert!(origin_port_allowed_with(41234, Some(47840), 47840));
        assert!(!origin_port_allowed_with(41234, Some(47840), 51234));
        assert!(!origin_port_allowed_with(41234, None, 9999));
    }

    #[test]
    fn http_ping_and_fx_endpoints_work() {
        let base = temp_dir("http");
        let ping = handle_request(
            &HttpRequest {
                method: "GET".to_string(),
                path: "/p3/ping".to_string(),
                query: String::new(),
                headers: vec![("Origin".to_string(), "http://127.0.0.1:51234".to_string())],
                body: Vec::new(),
            },
            &base,
        );
        assert_eq!(ping.status, 200);
        assert_eq!(
            ping.header_value("Access-Control-Allow-Origin"),
            Some("http://127.0.0.1:51234")
        );
        assert_eq!(
            ping.body_bytes(),
            br#"{"ok":true,"service":"p3-files"}"#.to_vec()
        );

        let read = handle_request(
            &HttpRequest {
                method: "GET".to_string(),
                path: "/p3/fx-autosave/read".to_string(),
                query: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
            &base,
        );
        assert_eq!(read.status, 200);
        let parsed: Value = serde_json::from_slice(&read.body_bytes()).unwrap();
        assert_eq!(parsed.get("ok").and_then(Value::as_bool), Some(true));
        assert!(parsed.get("payload").map(Value::is_null).unwrap_or(false));

        let save = handle_request(
            &HttpRequest {
                method: "POST".to_string(),
                path: "/p3/fx-autosave/save".to_string(),
                query: String::new(),
                headers: vec![("Content-Type".to_string(), "text/plain".to_string())],
                body: br#"{"a":1}"#.to_vec(),
            },
            &base,
        );
        let parsed: Value = serde_json::from_slice(&save.body_bytes()).unwrap();
        assert_eq!(parsed.get("ok").and_then(Value::as_bool), Some(true));
        assert!(read_fx_autosave_at(&base).is_some());
    }

    #[test]
    fn http_media_serves_ranges_and_caps() {
        let base = temp_dir("http-media");
        let audio = write_sample(&base, "song.mp3", &id3_sample(3));
        let id = local_file_id(&audio);
        let (size, mtime_ms) = file_identity(&audio);
        let mut record = Map::new();
        let _ = record.insert("id".to_string(), Value::String(id.clone()));
        let _ = record.insert(
            "audioPath".to_string(),
            Value::String(audio.to_string_lossy().to_string()),
        );
        let _ = record.insert(
            "relativePath".to_string(),
            Value::String("song.mp3".to_string()),
        );
        let _ = record.insert("name".to_string(), Value::String("Test Song".to_string()));
        let _ = record.insert(
            "artist".to_string(),
            Value::String("Test Artist".to_string()),
        );
        let _ = record.insert("album".to_string(), Value::String(String::new()));
        let _ = record.insert("duration".to_string(), json!(0));
        let _ = record.insert("size".to_string(), json!(size));
        let _ = record.insert("mtimeMs".to_string(), json!(mtime_ms));
        let _ = record.insert(
            "revision".to_string(),
            Value::String(audio_revision(size, mtime_ms)),
        );
        let mut library = new_library(None);
        library.records.push(record);
        save_library(&base, &library).unwrap();

        let url = format!("/p3/media/audio/{id}");
        let missing_cap = handle_request(
            &HttpRequest {
                method: "GET".to_string(),
                path: url.clone(),
                query: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
            &base,
        );
        assert_eq!(missing_cap.status, 404);

        let query = format!("cap={}", library.media_token);
        let full = handle_request(
            &HttpRequest {
                method: "GET".to_string(),
                path: url.clone(),
                query: query.clone(),
                headers: Vec::new(),
                body: Vec::new(),
            },
            &base,
        );
        assert_eq!(full.status, 200);
        assert_eq!(full.header_value("Accept-Ranges"), Some("bytes"));

        let ranged = handle_request(
            &HttpRequest {
                method: "GET".to_string(),
                path: url.clone(),
                query: query.clone(),
                headers: vec![("Range".to_string(), "bytes=0-9".to_string())],
                body: Vec::new(),
            },
            &base,
        );
        assert_eq!(ranged.status, 206);
        assert_eq!(ranged.header_value("Content-Length"), Some("10"));
        assert!(ranged
            .header_value("Content-Range")
            .unwrap()
            .starts_with("bytes 0-9/"));

        let invalid = handle_request(
            &HttpRequest {
                method: "GET".to_string(),
                path: url,
                query,
                headers: vec![("Range".to_string(), "bytes=999999-".to_string())],
                body: Vec::new(),
            },
            &base,
        );
        assert_eq!(invalid.status, 416);
    }

    #[test]
    fn choose_cache_directory_normalization() {
        let normalized = normalize_root_path(Path::new(""));
        assert!(normalized.to_ascii_lowercase().contains("cache"));
        let directory = temp_dir("cache-choice");
        assert_eq!(
            normalize_root_path(&directory),
            absolute_path(&directory).to_string_lossy()
        );
    }

    #[test]
    fn sanitize_file_name_and_default_export_name() {
        assert_eq!(sanitize_file_name("a/b:c*?", "playlist"), "a b c");
        assert_eq!(sanitize_file_name("", "playlist"), "playlist");
        assert_eq!(
            default_export_file_name("我的歌单"),
            "我的歌单.mineradio.json"
        );
        assert_eq!(default_export_file_name(""), "playlist.mineradio.json");
    }

    #[test]
    fn clear_qishui_truncates_existing_files() {
        let base = temp_dir("qishui");
        let cookie = base.join(".qishui-cookie");
        let token = base.join(".qishui-token");
        fs::write(&cookie, "cookie=value").unwrap();
        fs::write(&token, "token-value").unwrap();
        let result = truncate_qishui_files(&[cookie.clone(), token.clone()]);
        assert_eq!(result.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(fs::read_to_string(&cookie).unwrap(), "");
        assert_eq!(fs::read_to_string(&token).unwrap(), "");
    }

    #[test]
    fn export_login_cookie_respects_encrypted_envelopes() {
        let directory = temp_dir("cookie");
        let encrypted = directory.join(".qq-cookie");
        fs::write(&encrypted, "MR1AAAAAAAA").unwrap();
        assert!(matches!(
            read_exportable_cookie(std::slice::from_ref(&encrypted)),
            Err(CookieExportError::Encrypted)
        ));
        let plain = directory.join(".netease-cookie");
        fs::write(&plain, "MUSIC_U=abc").unwrap();
        assert_eq!(
            read_exportable_cookie(std::slice::from_ref(&plain)).unwrap(),
            "MUSIC_U=abc"
        );
        assert!(matches!(
            read_exportable_cookie(&[directory.join("nope")]),
            Err(CookieExportError::NotFound)
        ));
    }

    #[test]
    fn provider_domain_matching_follows_js_predicates() {
        assert!(domain_matches(".qq.com", provider_domains("qq").unwrap()));
        assert!(domain_matches(
            "music.163.com",
            provider_domains("netease").unwrap()
        ));
        assert!(!domain_matches(
            "example.com",
            provider_domains("kugou").unwrap()
        ));
        assert!(provider_domains("unknown").is_none());
    }

    // -----------------------------------------------------------------------
    // 性能优化的正确性测试：索引缓存失效、目录存在性缓存、watcher 扫描缓存。
    // -----------------------------------------------------------------------

    #[test]
    fn library_cache_reuses_and_invalidates_on_external_edit() {
        let base = temp_dir("cache-base");
        let media = temp_dir("cache-media");
        let audio = write_sample(&media, "cached.mp3", &id3_sample(3));
        let imported = import_files_at(&base, &[audio.to_string_lossy().to_string()], false, 0);
        assert_eq!(imported.get("ok").and_then(Value::as_bool), Some(true));

        // save_library_owned 写盘后直接把新库装进缓存，随后两次读取应拿到同一个 Arc。
        let first = load_library_cached(&base);
        let second = load_library_cached(&base);
        assert!(Arc::ptr_eq(&first, &second), "未改动的索引必须命中内存缓存");

        // 外部改写索引（绕过 save_library_owned）：指纹变化 → 缓存失效并重新解析。
        let path = index_path(&base);
        let mut document: Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        document["records"][0]["name"] = Value::String("Renamed Outside".to_string());
        fs::write(&path, serde_json::to_string(&document).unwrap()).unwrap();
        let third = load_library_cached(&base);
        assert!(!Arc::ptr_eq(&first, &third), "外部改写后不得复用旧缓存");
        assert_eq!(
            map_str(&third.library.records[0], "name"),
            "Renamed Outside"
        );
        let listed = list_tracks_with_port(&base, 0);
        assert_eq!(
            listed["tracks"][0]["name"].as_str(),
            Some("Renamed Outside")
        );

        // 删除索引 → 缓存失效，不再返回旧记录（与旧实现读盘得到空库一致）。
        fs::remove_file(&path).unwrap();
        let fourth = load_library_cached(&base);
        assert!(!Arc::ptr_eq(&third, &fourth));
        assert!(fourth.library.records.is_empty());
        assert_eq!(list_tracks_with_port(&base, 0)["count"].as_u64(), Some(0));
    }

    #[test]
    fn list_reflects_file_deletion_through_existence_cache() {
        let base = temp_dir("exist-base");
        let media = temp_dir("exist-media");
        let first = write_sample(&media, "first.mp3", &id3_sample(3));
        let second = write_sample(&media, "second.mp3", &id3_sample(4));
        let imported = import_files_at(
            &base,
            &[
                first.to_string_lossy().to_string(),
                second.to_string_lossy().to_string(),
            ],
            false,
            0,
        );
        assert_eq!(imported.get("count").and_then(Value::as_u64), Some(2));
        assert_eq!(list_tracks_with_port(&base, 0)["count"].as_u64(), Some(2));
        let cached = load_library_cached(&base);

        // 同一目录内立刻删除一首：目录 mtime 变化 → 存在性缓存重列 → 立即反映（无需等 TTL）。
        fs::remove_file(&first).unwrap();
        let listed = list_tracks_with_port(&base, 0);
        assert_eq!(listed["count"].as_u64(), Some(1));
        assert_eq!(listed["missing"].as_u64(), Some(1));
        assert_eq!(
            listed["tracks"][0]["localFileId"].as_str(),
            Some(local_file_id(&second).as_str())
        );
        // 列表只查存在性，不应因为文件变化而重读/重建索引缓存。
        assert!(Arc::ptr_eq(&cached, &load_library_cached(&base)));

        // 把文件放回来：目录再次变化 → 列表恢复，索引缓存仍然有效。
        fs::write(&first, id3_sample(3)).unwrap();
        let restored = list_tracks_with_port(&base, 0);
        assert_eq!(restored["count"].as_u64(), Some(2));
        assert_eq!(restored["missing"].as_u64(), Some(0));
        assert!(Arc::ptr_eq(&cached, &load_library_cached(&base)));
    }

    #[test]
    fn media_lookup_reuses_cache_and_sees_external_token_rotation() {
        let base = temp_dir("media-cache");
        let media = temp_dir("media-cache-files");
        let audio = write_sample(&media, "track.mp3", &id3_sample(3));
        let imported = import_files_at(&base, &[audio.to_string_lossy().to_string()], false, 0);
        assert_eq!(imported.get("count").and_then(Value::as_u64), Some(1));
        let token = load_library_cached(&base).library.media_token.clone();
        let id = local_file_id(&audio);
        let request = |query: String| HttpRequest {
            method: "GET".to_string(),
            path: format!("/p3/media/audio/{id}"),
            query,
            headers: vec![("Range".to_string(), "bytes=0-9".to_string())],
            body: Vec::new(),
        };
        let warm = handle_request(&request(format!("cap={token}")), &base);
        assert_eq!(warm.status, 206);
        let again = handle_request(&request(format!("cap={token}")), &base);
        assert_eq!(again.status, 206);

        // 外部轮换 mediaToken：索引指纹变化 → 缓存立即失效，旧令牌 404、新令牌 206。
        // 真实的外部写入（JS `writeLibrary`/旧版 Electron）会隔开至少一个系统时钟 tick 并
        // 改写 updatedAt；这里睡过 Windows 粗粒度 mtime 的 tick（约 15.6ms）再重写，模拟它。
        std::thread::sleep(Duration::from_millis(40));
        let path = index_path(&base);
        let mut document: Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let rotated = "fedcba9876543210fedcba9876543210fedcba9876543210".to_string();
        document["mediaToken"] = Value::String(rotated.clone());
        document["updatedAt"] = json!(now_ms_u64().saturating_add(1));
        fs::write(&path, serde_json::to_string(&document).unwrap()).unwrap();
        let stale = handle_request(&request(format!("cap={token}")), &base);
        assert_eq!(stale.status, 404);
        let fresh = handle_request(&request(format!("cap={rotated}")), &base);
        assert_eq!(fresh.status, 206);
    }

    #[test]
    fn watch_scanner_detects_size_change_and_new_subtrees() {
        let base = temp_dir("scan-base");
        let media = temp_dir("scan-media");
        let album = media.join("album");
        fs::create_dir_all(&album).unwrap();
        let track = write_sample(&album, "track.mp3", &id3_sample(3));
        let imported = import_files_at(&base, &[track.to_string_lossy().to_string()], false, 0);
        assert_eq!(imported.get("count").and_then(Value::as_u64), Some(1));

        let roots = watched_roots(&base);
        assert_eq!(roots, vec![album.clone()]);
        let mut scanner = WatchScanner::default();
        let (directories, skipped, snapshot) = scan_watch_directories(&mut scanner, &roots);
        assert_eq!((directories.len(), skipped), (1, 0));
        assert_eq!(snapshot.len(), 1);

        // 原地改写音频文件（大小变化）：NTFS 不会更新父目录 mtime，但扫描必须看到变化。
        let before = snapshot.clone();
        fs::write(&track, [0u8; 128]).unwrap();
        let (_, _, resized) = scan_watch_directories(&mut scanner, &roots);
        assert_ne!(resized, before, "大小变化必须被 watcher 快照发现");
        assert_eq!(resized.len(), 1);

        // 非音频文件变化不进入音频快照（旧实现会触发一次必然 no-op 的同步，无可观察差异）。
        let before_cover = resized.clone();
        write_sample(&album, "cover.jpg", b"not-really-a-jpeg");
        let (_, _, after_cover) = scan_watch_directories(&mut scanner, &roots);
        assert_eq!(after_cover, before_cover);

        // 新增子目录（含音频）：目录 mtime 变化 → 重新 read_dir → 子目录被发现并注册。
        let sub = album.join("sub");
        fs::create_dir_all(&sub).unwrap();
        write_sample(&sub, "new.mp3", &id3_sample(4));
        let (directories, _, added) = scan_watch_directories(&mut scanner, &roots);
        assert_eq!(directories.len(), 2);
        assert!(directories.contains(&sub));
        assert_eq!(added.len(), 2);

        // 删除子目录里的音频：该子目录不再含音频 → 不再注册，快照同步缩减。
        fs::remove_file(sub.join("new.mp3")).unwrap();
        let (directories, _, removed) = scan_watch_directories(&mut scanner, &roots);
        assert_eq!(directories, vec![album.clone()]);
        assert_eq!(removed.len(), 1);

        // 删除根目录的音频：根目录 depth 0 仍注册，但快照为空。
        fs::remove_file(&track).unwrap();
        let (directories, _, empty) = scan_watch_directories(&mut scanner, &roots);
        assert_eq!(directories, vec![album]);
        assert!(empty.is_empty());
    }

    // -----------------------------------------------------------------------
    // 性能基准（手动运行，不参与常规测试）：
    //   ztest\cargo.bat test -p mineradio-desktop bench_local_library_hot_paths -- --ignored --nocapture
    // -----------------------------------------------------------------------

    /// 优化后的 watcher 状态：与 `start_watcher` 线程一样跨 tick 复用同一个 `WatchScanner`。
    struct BenchWatchState {
        scanner: WatchScanner,
        previous_directories: Vec<PathBuf>,
        previous: Vec<(String, u64, u64)>,
    }

    fn bench_watch_state(base: &Path) -> BenchWatchState {
        let roots = watched_roots(base);
        let mut scanner = WatchScanner::default();
        let (directories, _skipped, snapshot) = scan_watch_directories(&mut scanner, &roots);
        BenchWatchState {
            scanner,
            previous_directories: directories,
            previous: snapshot,
        }
    }

    fn bench_watcher_idle_tick(base: &Path, state: &mut BenchWatchState) -> usize {
        let roots = watched_roots(base);
        let (directories, _skipped, snapshot) = scan_watch_directories(&mut state.scanner, &roots);
        let unchanged =
            snapshot == state.previous && directories.len() == state.previous_directories.len();
        state.previous_directories = directories;
        state.previous = snapshot;
        assert!(unchanged, "idle tick must not see changes");
        state.previous.len()
    }

    fn bench_watcher_changed_tick(base: &Path, state: &mut BenchWatchState, port: u16) -> Value {
        let roots = watched_roots(base);
        let (directories, _skipped, snapshot) = scan_watch_directories(&mut state.scanner, &roots);
        assert!(
            snapshot != state.previous,
            "changed tick must see the new file"
        );
        state.previous_directories = directories;
        state.previous = snapshot;
        assert!(state.previous.len() >= 10_000);
        sync_watched_folders_at(base, &state.previous_directories, port)
    }

    fn millis(elapsed: Duration) -> f64 {
        elapsed.as_secs_f64() * 1000.0
    }

    fn bench_report(label: &str, samples: &[f64]) -> f64 {
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        let min = samples.iter().cloned().fold(f64::INFINITY, f64::min);
        let max = samples.iter().cloned().fold(0.0_f64, f64::max);
        println!(
            "  [bench] {label:<46} n={} mean={mean:.2}ms min={min:.2}ms max={max:.2}ms",
            samples.len()
        );
        mean
    }

    #[test]
    #[ignore = "性能基准：构造 1 万首曲库较慢，手动运行"]
    fn bench_local_library_hot_paths() {
        const TRACK_COUNT: usize = 10_000;
        const DIR_COUNT: usize = 10;
        let base = temp_dir("bench-base");
        let media = temp_dir("bench-media");
        let mut library = new_library(Some("0123456789abcdef0123456789abcdef".to_string()));
        let mut ids: Vec<String> = Vec::with_capacity(TRACK_COUNT);
        let setup_started = std::time::Instant::now();
        for dir_index in 0..DIR_COUNT {
            let directory = media.join(format!("disc-{dir_index:02}"));
            fs::create_dir_all(&directory).unwrap();
            for file_index in 0..(TRACK_COUNT / DIR_COUNT) {
                let n = dir_index * (TRACK_COUNT / DIR_COUNT) + file_index;
                let file = directory.join(format!("Track {n:05}.mp3"));
                fs::write(&file, [0u8; 32]).unwrap();
                let relative = format!("disc-{dir_index:02}/Track {n:05}.mp3");
                let (mut record, _) =
                    build_record(&base, &file, &relative, &BTreeMap::new(), None).expect("record");
                let id = map_str(&record, "id").to_string();
                let _ = record.insert(
                    "lyric".to_string(),
                    Value::String(format!("[00:01.00]bench lyric {n} ....................")),
                );
                let _ = record.insert(
                    "lyricSource".to_string(),
                    Value::String("embedded".to_string()),
                );
                ids.push(id);
                library.records.push(record);
            }
        }
        save_library(&base, &library).expect("save bench library");
        println!(
            "[bench] setup {TRACK_COUNT} tracks in {:.1}ms, index {} bytes",
            millis(setup_started.elapsed()),
            fs::metadata(index_path(&base)).unwrap().len()
        );
        // 目录缓存只对 mtime 已稳定（≥ STABLE_DIRECTORY_AGE=2s）的目录启用；刚造完的测试
        // 目录都是「刚变动过」，先等到真实稳态再测，否则测的是退化路径。
        std::thread::sleep(Duration::from_millis(2_200));
        let port: u16 = 49152;
        let token = library.media_token.clone();

        // 1) list_local_music_library
        let mut samples = Vec::new();
        let mut listed_count = 0u64;
        for _ in 0..6 {
            let started = std::time::Instant::now();
            let listed = list_tracks_with_port(&base, port);
            let elapsed = millis(started.elapsed());
            listed_count = listed.get("count").and_then(Value::as_u64).unwrap_or(0);
            samples.push(elapsed);
        }
        assert_eq!(listed_count as usize, TRACK_COUNT);
        bench_report("list_local_music_library (cold=first)", &samples[..1]);
        bench_report("list_local_music_library (warm)", &samples[1..]);

        // 2) media_response（Range 请求，走 handle_request）
        let mut samples = Vec::new();
        for i in 0..50 {
            let id = &ids[(i * 173) % ids.len()];
            let request = HttpRequest {
                method: "GET".to_string(),
                path: format!("/p3/media/audio/{id}"),
                query: format!("cap={token}"),
                headers: vec![("Range".to_string(), "bytes=0-15".to_string())],
                body: Vec::new(),
            };
            let started = std::time::Instant::now();
            let response = handle_request(&request, &base);
            let elapsed = millis(started.elapsed());
            assert_eq!(response.status, 206);
            samples.push(elapsed);
        }
        bench_report("media_response Range x50", &samples);

        // 3) watcher 空闲 tick
        let mut watch_state = bench_watch_state(&base);
        let mut samples = Vec::new();
        for _ in 0..4 {
            let started = std::time::Instant::now();
            let count = bench_watcher_idle_tick(&base, &mut watch_state);
            let elapsed = millis(started.elapsed());
            assert!(count >= TRACK_COUNT);
            samples.push(elapsed);
        }
        bench_report("watcher idle tick (dirs+snapshot)", &samples[1..]);

        // 4) watcher 变更 tick：新增 1 首
        let mut samples = Vec::new();
        for round in 0..2 {
            let extra = media.join("disc-03").join(format!("Extra {round}.mp3"));
            fs::write(&extra, [0u8; 32]).unwrap();
            let started = std::time::Instant::now();
            let result = bench_watcher_changed_tick(&base, &mut watch_state, port);
            let elapsed = millis(started.elapsed());
            assert_eq!(
                result.get("added").and_then(Value::as_u64),
                Some(1),
                "round {round}: {result}"
            );
            samples.push(elapsed);
        }
        bench_report("watcher changed tick (+1 file, scan+sync)", &samples);

        // 5) import 1 首到 1 万首库
        let mut samples = Vec::new();
        for round in 0..2 {
            let extra = media.join("disc-04").join(format!("Import {round}.mp3"));
            fs::write(&extra, [0u8; 32]).unwrap();
            let started = std::time::Instant::now();
            let imported =
                import_files_at(&base, &[extra.to_string_lossy().to_string()], false, port);
            let elapsed = millis(started.elapsed());
            assert_eq!(
                imported.get("ok").and_then(Value::as_bool),
                Some(true),
                "{imported}"
            );
            samples.push(elapsed);
        }
        bench_report("import 1 new file into 10k library", &samples);

        // 6) remove 1 首（不碰把后面 lyric 基准要用的前 20 个 id）
        let mut samples = Vec::new();
        for round in 0..2 {
            let target = format!("local:{}", ids[9000 + round * 500]);
            let started = std::time::Instant::now();
            let removed = remove_tracks_at(&base, &[target], port);
            let elapsed = millis(started.elapsed());
            assert!(
                removed.get("ok").and_then(Value::as_bool).unwrap_or(false),
                "{removed}"
            );
            samples.push(elapsed);
        }
        bench_report("remove 1 track from 10k library", &samples);

        // 7) lyric 读取
        let mut samples = Vec::new();
        for id in ids.iter().take(20) {
            let started = std::time::Instant::now();
            let lyric = lyric_for_track(&base, id);
            let elapsed = millis(started.elapsed());
            assert_eq!(lyric.get("ok").and_then(Value::as_bool), Some(true));
            samples.push(elapsed);
        }
        bench_report("read_local_music_lyric x20", &samples);

        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&media);
    }
}
