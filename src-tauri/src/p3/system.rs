//! P3 系统 / 内存 / 缓存 / 剪贴板桥项。
//!
//! 语义对齐 Electron 外壳（`desktop/main.js`、`desktop/ipc-memory-cache.js`、
//! `desktop/cache-settings.js`、`desktop/system-memory.js`、`desktop/app-memory.js`、
//! `desktop/windows-game-mode.js`、`desktop/logging.cjs`）。
//!
//! 每个命令由 `main.rs` 的 `generate_handler!` 注册，前端覆写在
//! `src-tauri/src/bridge/commands_p3_system.js` 里（channel 名以 Electron 的
//! `ipcMain.handle('<channel>')` 为准，命令名用 snake_case）。
//!
//! 系统调用全部用 `windows` 0.62（内存：`GlobalMemoryStatusEx` /
//! `GetProcessMemoryInfo` / `EmptyWorkingSet`；剪贴板：`CF_UNICODETEXT`；
//! 游戏模式：HKCU 注册表）。纯逻辑（归一化、格式化、游戏模式映射、日志清洗）
//! 放在下面并带单测。

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::storage::cache_settings_root;
use crate::util::{js_number, js_string_or, js_string_or_empty, now_ms};

use windows::core::{s, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GlobalFree, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS,
    ERROR_SUCCESS, HANDLE, HGLOBAL, LUID,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LookupPrivilegeValueW, TokenElevation,
    LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION,
    TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::ProcessStatus::{
    EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD,
    REG_EXPAND_SZ, REG_MULTI_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
};

// `OpenProcessToken` 的绑定不在已启用的 windows feature 里（它位于
// Win32_Security_Authorization），这里直接用 advapi32 的导入库声明。
#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(processhandle: HANDLE, desiredaccess: u32, tokenhandle: *mut HANDLE)
        -> i32;
}

const CF_UNICODETEXT: u32 = 13;
const MB: u64 = 1_048_576;
const LOG_MAX_BYTES: u64 = 512 * 1024;
const CACHE_SETTINGS_FILE: &str = "cache-settings.json";
const APP_NAME: &str = "Mineradio";
const GAME_STORE_ROOT: &str = "System\\GameConfigStore";
const GAME_BACKUP_FILE: &str = "windows-game-registration-backup.json";
const WALLPAPER_ENGINE_CACHE_DIR: &str = "wallpaper-engine-muted-package-cache";

const MEMORY_MASK_DEFAULT: u32 = 29;
const MEMORY_CMD_EMPTY_WORKING_SETS: i32 = 2;
const MEMORY_CMD_FLUSH_MODIFIED_LIST: i32 = 3;
const MEMORY_CMD_PURGE_STANDBY_LIST: i32 = 4;
const MEMORY_CMD_PURGE_STANDBY_LOW: i32 = 5;
const SYSTEM_MEMORY_LIST_INFORMATION: u32 = 0x50;
const SYSTEM_FILE_CACHE_INFORMATION_EX: u32 = 0x51;

// STATUS_ACCESS_DENIED / STATUS_PRIVILEGE_NOT_HELD（NTSTATUS，按 i32 存）。
const STATUS_ACCESS_DENIED: i32 = -1_073_741_790; // 0xC0000022
const STATUS_PRIVILEGE_NOT_HELD: i32 = -1_073_741_727; // 0xC0000061

// ===========================================================================
// 通用小工具
// ===========================================================================

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn mb_round(bytes: u64) -> u64 {
    ((bytes as f64) / MB as f64).round() as u64
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

fn resolve_path(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn option_or<'a>(value: Option<&'a Value>, fallback: &'a Value) -> &'a Value {
    match value {
        Some(inner) => inner,
        None => fallback,
    }
}

// ===========================================================================
// 缓存设置（对齐 desktop/cache-settings.js）
// ===========================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheSettings {
    root_path: PathBuf,
    lyrics_path: PathBuf,
    chromium_path: PathBuf,
    beatmaps_path: PathBuf,
    native_path: PathBuf,
}

impl CacheSettings {
    fn from_root(root: PathBuf) -> Self {
        Self {
            lyrics_path: root.join("lyrics"),
            chromium_path: root.join("chromium"),
            beatmaps_path: root.join("beatmaps"),
            native_path: root.join("native-helper-temp"),
            root_path: root,
        }
    }
}

#[derive(Clone, Debug)]
struct CachePaths {
    /// Electron 的 `app.getPath('sessionData')` 默认就是 userData。
    chromium_session: PathBuf,
    /// `INITIAL_CACHE_SETTINGS.nativePath`：进程启动时确定的原生助手临时目录。
    initial_native: PathBuf,
}

/// 首次观察到的「进程启动时生效」的缓存路径，用于计算 `restartRequired`。
///
/// 生产环境只有一个 `userData`；按 `user_data` 建表是为了让单测里多个互不相关的临时
/// `userData` 并行运行时各自保留自己的初始快照，互不污染（原先单个 `OnceLock` 会被
/// 先跑的测试占住，导致后跑测试的 `restartRequired` 误判为 false）。
static CACHE_PATHS: OnceLock<Mutex<HashMap<PathBuf, CachePaths>>> = OnceLock::new();

fn cache_fallback_root(user_data: &Path) -> PathBuf {
    user_data.join("cache-fallback")
}

fn default_cache_root(user_data: &Path) -> PathBuf {
    user_data.join("cache")
}

fn normalize_cache_root(candidate: &str, fallback: &Path) -> PathBuf {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return fallback.to_path_buf();
    }
    match std::path::absolute(trimmed) {
        Ok(resolved) => resolved,
        Err(_) => fallback.to_path_buf(),
    }
}

fn chromium_session_path(settings: &CacheSettings) -> PathBuf {
    settings.chromium_path.join(APP_NAME)
}

fn read_cache_settings(user_data: &Path) -> CacheSettings {
    CacheSettings::from_root(cache_settings_root(user_data))
}

fn ensure_cache_dirs(settings: CacheSettings, user_data: &Path) -> CacheSettings {
    let mut ok = true;
    for directory in [
        settings.lyrics_path.clone(),
        settings.chromium_path.clone(),
        chromium_session_path(&settings),
        settings.beatmaps_path.clone(),
        settings.native_path.clone(),
    ] {
        if fs::create_dir_all(&directory).is_err() {
            ok = false;
            break;
        }
    }
    if ok {
        return settings;
    }
    // 对齐 Electron：目录不可创建时退回 userData/cache-fallback（设置值本身不变）。
    let fallback = CacheSettings::from_root(cache_fallback_root(user_data));
    for directory in [
        fallback.lyrics_path.clone(),
        fallback.chromium_path.clone(),
        chromium_session_path(&fallback),
        fallback.beatmaps_path.clone(),
        fallback.native_path.clone(),
    ] {
        let _ = fs::create_dir_all(&directory);
    }
    fallback
}

fn write_cache_settings(user_data: &Path, root: &Path) -> Result<(), String> {
    let file = user_data.join(CACHE_SETTINGS_FILE);
    let payload = json!({
        "version": 1,
        "rootPath": path_text(root),
    });
    crate::storage::write_json_atomic(&file, &payload).map_err(|error| error.to_string())
}

fn cache_paths_for(user_data: &Path) -> CachePaths {
    let cache = CACHE_PATHS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(existing) = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(user_data)
        .cloned()
    {
        return existing;
    }
    let settings = ensure_cache_dirs(read_cache_settings(user_data), user_data);
    let paths = CachePaths {
        chromium_session: chromium_session_path(&settings),
        initial_native: settings.native_path.clone(),
    };
    cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(user_data.to_path_buf(), paths.clone());
    paths
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn dir_usage_bytes(directory: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![directory.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = match fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if metadata.is_dir() {
                stack.push(path);
            } else {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}

fn cache_snapshot(user_data: &Path) -> Value {
    let initial = cache_paths_for(user_data);
    let current = ensure_cache_dirs(read_cache_settings(user_data), user_data);
    let desired_chromium = chromium_session_path(&current);
    let active_chromium = initial.chromium_session.clone();
    let active_beatmaps =
        env_path("MINERADIO_BEAT_CACHE_DIR").unwrap_or_else(|| current.beatmaps_path.clone());
    let active_native = initial.initial_native.clone();
    let wallpaper_engine = current.native_path.join(WALLPAPER_ENGINE_CACHE_DIR);
    let active_wallpaper_engine = active_native.join(WALLPAPER_ENGINE_CACHE_DIR);

    let restart_required = resolve_path(&desired_chromium) != resolve_path(&active_chromium)
        || resolve_path(&current.beatmaps_path) != resolve_path(&active_beatmaps)
        || resolve_path(&current.native_path) != resolve_path(&active_native);

    let lyrics_bytes = dir_usage_bytes(&current.lyrics_path);
    let chromium_bytes = dir_usage_bytes(&active_chromium);
    let beatmaps_bytes = dir_usage_bytes(&active_beatmaps);
    let wallpaper_engine_bytes = dir_usage_bytes(&active_wallpaper_engine);
    let user_data_bytes = dir_usage_bytes(user_data);
    let total_managed_bytes = lyrics_bytes
        .saturating_add(chromium_bytes)
        .saturating_add(beatmaps_bytes)
        .saturating_add(wallpaper_engine_bytes);

    json!({
        "ok": true,
        "settings": {
            "rootPath": path_text(&current.root_path),
            "lyricsPath": path_text(&current.lyrics_path),
            "chromiumPath": path_text(&current.chromium_path),
            "activeChromiumPath": path_text(&active_chromium),
            "beatmapsPath": path_text(&current.beatmaps_path),
            "activeBeatmapsPath": path_text(&active_beatmaps),
            "nativePath": path_text(&current.native_path),
            "activeNativePath": path_text(&active_native),
            "wallpaperEnginePath": path_text(&wallpaper_engine),
            "activeWallpaperEnginePath": path_text(&active_wallpaper_engine),
            "userDataPath": path_text(user_data),
            "restartRequired": restart_required,
        },
        "usage": {
            "lyricsBytes": lyrics_bytes,
            "chromiumBytes": chromium_bytes,
            "beatmapsBytes": beatmaps_bytes,
            "wallpaperEngineBytes": wallpaper_engine_bytes,
            "userDataBytes": user_data_bytes,
            "totalManagedBytes": total_managed_bytes,
        },
    })
}

/// `get_cache_settings` 目录占用统计的缓存时长：递归遍历 lyrics/chromium/beatmaps/WPE/
/// 整个 userData 五棵树（userData 还把它们再算一遍）在缓存目录很大时会明显卡设置页。
/// 2.5s 内重复调用直接返回上次快照；设置文件指纹变化或 `set_cache_settings` 成功后立即失效。
const CACHE_SNAPSHOT_TTL: Duration = Duration::from_millis(2500);

#[derive(Clone, PartialEq, Eq)]
struct CacheSnapshotKey {
    user_data: PathBuf,
    beat_cache_dir: Option<PathBuf>,
    settings_fingerprint: Option<(u64, u128)>,
}

struct CachedCacheSnapshot {
    key: CacheSnapshotKey,
    built_at: Instant,
    value: Value,
}

static CACHE_SNAPSHOT_CACHE: OnceLock<Mutex<Option<CachedCacheSnapshot>>> = OnceLock::new();

fn cache_snapshot_key(user_data: &Path) -> CacheSnapshotKey {
    let settings_fingerprint = fs::metadata(user_data.join(CACHE_SETTINGS_FILE))
        .ok()
        .and_then(|metadata| {
            let modified = metadata.modified().ok()?;
            let since_epoch = modified
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            Some((metadata.len(), since_epoch.as_nanos()))
        });
    CacheSnapshotKey {
        user_data: user_data.to_path_buf(),
        beat_cache_dir: env_path("MINERADIO_BEAT_CACHE_DIR"),
        settings_fingerprint,
    }
}

fn invalidate_cache_snapshot_cache() {
    if let Some(cache) = CACHE_SNAPSHOT_CACHE.get() {
        *cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

/// 带 TTL 的 `get_cache_settings` 快照：同一 key（userData + beat 缓存环境变量 + 设置文件
/// 大小/mtime 指纹）在 [`CACHE_SNAPSHOT_TTL`] 内复用上次结果；过期/变更则重新统计。
fn cached_cache_snapshot(user_data: &Path) -> Value {
    let key = cache_snapshot_key(user_data);
    let now = Instant::now();
    if let Some(cache) = CACHE_SNAPSHOT_CACHE.get() {
        let guard = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = guard.as_ref() {
            if entry.key == key && now.duration_since(entry.built_at) < CACHE_SNAPSHOT_TTL {
                return entry.value.clone();
            }
        }
    }
    let value = cache_snapshot(user_data);
    let cache = CACHE_SNAPSHOT_CACHE.get_or_init(|| Mutex::new(None));
    *cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(CachedCacheSnapshot {
        key,
        built_at: now,
        value: value.clone(),
    });
    value
}

fn set_cache_root(user_data: &Path, root_value: &str) -> Result<Value, String> {
    let fallback = default_cache_root(user_data);
    let root = normalize_cache_root(root_value, &fallback);
    fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    let settings = ensure_cache_dirs(CacheSettings::from_root(root), user_data);
    write_cache_settings(user_data, &settings.root_path)?;
    let mut snapshot = cache_snapshot(user_data);
    let restart_required = snapshot
        .get("settings")
        .and_then(|settings| settings.get("restartRequired"))
        .cloned()
        .unwrap_or(Value::Bool(false));
    if let Some(object) = snapshot.as_object_mut() {
        object.insert("restartRequired".to_string(), restart_required);
    }
    Ok(snapshot)
}

// ===========================================================================
// 内存（对齐 desktop/system-memory.js + desktop/app-memory.js）
// ===========================================================================

#[derive(Clone, Debug, PartialEq)]
struct MemoryAutoState {
    app_trim_enabled: bool,
    background_trim_enabled: bool,
    enabled: bool,
    mask: u32,
    interval_min: u32,
    threshold_percent: u32,
    auto_elevate: bool,
    last_run_at: i64,
    last_reason: String,
    last_result: Value,
    last_error: String,
}

impl Default for MemoryAutoState {
    fn default() -> Self {
        Self {
            app_trim_enabled: true,
            background_trim_enabled: true,
            enabled: false,
            mask: MEMORY_MASK_DEFAULT,
            interval_min: 30,
            threshold_percent: 78,
            auto_elevate: false,
            last_run_at: 0,
            last_reason: String::new(),
            last_result: Value::Null,
            last_error: String::new(),
        }
    }
}

impl MemoryAutoState {
    fn to_json(&self) -> Value {
        json!({
            "appTrimEnabled": self.app_trim_enabled,
            "backgroundTrimEnabled": self.background_trim_enabled,
            "enabled": self.enabled,
            "mask": self.mask,
            "intervalMin": self.interval_min,
            "thresholdPercent": self.threshold_percent,
            "autoElevate": self.auto_elevate,
            "lastRunAt": self.last_run_at,
            "lastReason": self.last_reason,
            "lastResult": self.last_result,
            "lastError": self.last_error,
        })
    }
}

static MEMORY_AUTO: OnceLock<Mutex<MemoryAutoState>> = OnceLock::new();
static LAST_TRIM: OnceLock<Mutex<(i64, String)>> = OnceLock::new();

/// 对齐 app-memory.js 的 `trimInFlight`：并发 trim 直接 skipped。
static TRIM_IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn memory_auto() -> &'static Mutex<MemoryAutoState> {
    MEMORY_AUTO.get_or_init(|| Mutex::new(MemoryAutoState::default()))
}

fn last_trim() -> &'static Mutex<(i64, String)> {
    LAST_TRIM.get_or_init(|| Mutex::new((0, String::new())))
}

fn system_purge_available() -> bool {
    std::env::var("MINERADIO_DISABLE_SYSTEM_MEMORY_PURGE")
        .ok()
        .as_deref()
        != Some("1")
}

fn system_purge_enabled() -> bool {
    system_purge_available()
        && std::env::var("MINERADIO_DISABLE_AUTOMATIC_SYSTEM_MEMORY_PURGE")
            .ok()
            .as_deref()
            != Some("1")
}

fn normalize_mask(mask: Option<&Value>) -> u32 {
    let Some(value) = mask else {
        return MEMORY_MASK_DEFAULT;
    };
    let number = js_number(Some(value));
    if !number.is_finite() || number <= 0.0 {
        return MEMORY_MASK_DEFAULT;
    }
    let bits = (number as i64) & (MEMORY_MASK_DEFAULT as i64);
    bits as u32
}

fn mask_needs_admin(mask: u32) -> bool {
    (mask & MEMORY_MASK_DEFAULT) != 0
}

fn bool_not_false(value: Option<&Value>) -> bool {
    !matches!(value, Some(Value::Bool(false)))
}

fn bool_strict_true(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
}

fn normalize_memory_state(
    payload: &Value,
    previous: &MemoryAutoState,
    system_enabled: bool,
) -> MemoryAutoState {
    let mask = match payload.get("mask") {
        Some(value) if !value.is_null() => normalize_mask(Some(value)),
        _ => previous.mask,
    };

    let interval_raw = match payload.get("intervalMin") {
        Some(value) if !value.is_null() => js_number(Some(value)),
        _ => previous.interval_min as f64,
    };
    let interval_base = if !interval_raw.is_finite() || interval_raw == 0.0 {
        30.0
    } else {
        interval_raw
    };
    let interval_min = (interval_base.round() as i64).clamp(5, 180) as u32;

    let threshold_raw = match payload.get("thresholdPercent") {
        Some(value) if !value.is_null() => js_number(Some(value)),
        _ => previous.threshold_percent as f64,
    };
    let threshold_base = if !threshold_raw.is_finite() || threshold_raw == 0.0 {
        0.0
    } else {
        threshold_raw
    };
    let threshold_percent = (threshold_base.round() as i64).clamp(0, 100) as u32;

    MemoryAutoState {
        app_trim_enabled: bool_not_false(payload.get("appTrimEnabled")),
        background_trim_enabled: bool_not_false(payload.get("backgroundTrimEnabled")),
        enabled: system_enabled && bool_strict_true(payload.get("enabled")),
        mask,
        interval_min,
        threshold_percent,
        auto_elevate: bool_strict_true(payload.get("autoElevate")),
        last_run_at: previous.last_run_at,
        last_reason: previous.last_reason.clone(),
        last_result: previous.last_result.clone(),
        last_error: String::new(),
    }
}

fn memory_status() -> Option<(u64, u64, u32)> {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some((
        status.ullTotalPhys as u64,
        status.ullAvailPhys as u64,
        status.dwMemoryLoad,
    ))
}

fn current_process_counters() -> Option<(u64, u64, u64)> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    let process = unsafe { GetCurrentProcess() };
    unsafe {
        GetProcessMemoryInfo(
            process,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            counters.cb,
        )
    }
    .ok()?;
    Some((
        counters.WorkingSetSize as u64,
        counters.PeakWorkingSetSize as u64,
        counters.PrivateUsage as u64,
    ))
}

fn base_memory_snapshot() -> Value {
    let (total, free, _load) = memory_status().unwrap_or((0, 0, 0));
    let used = total.saturating_sub(free);
    let (working_set, _peak, private) = current_process_counters().unwrap_or((0, 0, 0));
    let used_percent = if total > 0 {
        ((used as f64) * 100.0 / (total as f64)).round() as u64
    } else {
        0
    };
    json!({
        "platform": "win32",
        "totalBytes": total,
        "freeBytes": free,
        "usedBytes": used,
        "totalMB": mb_round(total),
        "freeMB": mb_round(free),
        "usedMB": mb_round(used),
        "usedPercent": used_percent,
        "process": {
            // heapMB 在 Electron 里是 heapUsed；Tauri 侧拿不到 V8 堆，用私有提交量近似。
            "rssMB": mb_round(working_set),
            "heapMB": mb_round(private),
        },
    })
}

fn extended_memory_snapshot() -> Value {
    let base = base_memory_snapshot();
    // Electron 在 MINERADIO_DISABLE_SYSTEM_MEMORY_PURGE=1 时也只返回基础快照。
    if !system_purge_available() {
        return base;
    }
    let Some((total, free, load)) = memory_status() else {
        return base;
    };
    let used = total.saturating_sub(free);
    let mut object = match base {
        Value::Object(object) => object,
        other => return other,
    };
    object.insert("totalBytes".to_string(), json!(total));
    object.insert("freeBytes".to_string(), json!(free));
    object.insert("usedBytes".to_string(), json!(used));
    object.insert("totalMB".to_string(), json!(mb_round(total)));
    object.insert("freeMB".to_string(), json!(mb_round(free)));
    object.insert("usedMB".to_string(), json!(mb_round(used)));
    let used_percent = if load > 0 {
        load as u64
    } else if total > 0 {
        ((used as f64) * 100.0 / (total as f64)).round() as u64
    } else {
        0
    };
    object.insert("usedPercent".to_string(), json!(used_percent));
    object.insert("source".to_string(), json!("GlobalMemoryStatusEx"));
    Value::Object(object)
}

fn trim_current_working_set() -> Value {
    let pid = std::process::id();
    let handle = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, false, pid) };
    match handle {
        Ok(process) => {
            let trimmed = unsafe { EmptyWorkingSet(process) }.is_ok();
            let _ = unsafe { CloseHandle(process) };
            if trimmed {
                json!({ "ok": true, "trimmed": 1, "scope": "app", "pids": [pid] })
            } else {
                json!({ "ok": false, "error": "APP_MEMORY_TRIM_FAILED", "scope": "app" })
            }
        }
        Err(_) => json!({ "ok": false, "error": "APP_MEMORY_TRIM_FAILED", "scope": "app" }),
    }
}

fn is_foreground_visible(window: &tauri::WebviewWindow) -> bool {
    window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false)
}

fn enable_privilege(name: &str) -> bool {
    let mut token = HANDLE::default();
    let process = unsafe { GetCurrentProcess() };
    let opened = unsafe {
        OpenProcessToken(
            process,
            TOKEN_ADJUST_PRIVILEGES.0 | TOKEN_QUERY.0,
            &mut token,
        )
    };
    if opened == 0 {
        return false;
    }
    let name_wide = wide(name);
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    let looked_up =
        unsafe { LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(name_wide.as_ptr()), &mut luid) }
            .is_ok();
    if !looked_up {
        let _ = unsafe { CloseHandle(token) };
        return false;
    }
    let privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    let adjusted =
        unsafe { AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None) }.is_ok();
    let _ = unsafe { CloseHandle(token) };
    adjusted
}

fn is_process_elevated() -> bool {
    let mut token = HANDLE::default();
    let process = unsafe { GetCurrentProcess() };
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY.0, &mut token) };
    if opened == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0u32;
    let queried = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    }
    .is_ok();
    let _ = unsafe { CloseHandle(token) };
    queried && elevation.TokenIsElevated != 0
}

static NT_SET_SYSTEM_INFORMATION: OnceLock<isize> = OnceLock::new();

fn nt_set_system_information(class: u32, info: *mut c_void, length: u32) -> i32 {
    let address = *NT_SET_SYSTEM_INFORMATION.get_or_init(|| {
        let name = wide("ntdll.dll");
        let module = match unsafe { LoadLibraryW(PCWSTR(name.as_ptr())) } {
            Ok(module) => module,
            Err(_) => return 0,
        };
        let proc = unsafe { GetProcAddress(module, s!("NtSetSystemInformation")) };
        match proc {
            Some(function) => function as usize as isize,
            None => 0,
        }
    });
    if address == 0 {
        return -1;
    }
    let function: unsafe extern "system" fn(u32, *mut c_void, u32) -> i32 =
        unsafe { std::mem::transmute(address) };
    unsafe { function(class, info, length) }
}

/// `SYSTEM_FILECACHE_INFORMATION`（`SystemFileCacheInformationEx` 的入参）。
/// MinimumWorkingSet / MaximumWorkingSet 置 `usize::MAX`（-1）即触发系统文件缓存刷新。
#[repr(C)]
#[derive(Default)]
struct SystemFileCacheInformation {
    current_size: usize,
    peak_size: usize,
    page_fault_count: u32,
    minimum_working_set: usize,
    maximum_working_set: usize,
    current_working_set: usize,
    peak_working_set: usize,
}

fn flush_system_file_cache() -> i32 {
    let mut information = SystemFileCacheInformation {
        minimum_working_set: usize::MAX,
        maximum_working_set: usize::MAX,
        ..Default::default()
    };
    nt_set_system_information(
        SYSTEM_FILE_CACHE_INFORMATION_EX,
        &mut information as *mut SystemFileCacheInformation as *mut c_void,
        std::mem::size_of::<SystemFileCacheInformation>() as u32,
    )
}

fn purge_step_for_command(command: i32) -> i32 {
    let mut value = command;
    nt_set_system_information(
        SYSTEM_MEMORY_LIST_INFORMATION,
        &mut value as *mut i32 as *mut c_void,
        std::mem::size_of::<i32>() as u32,
    )
}

fn step_needs_admin(name: &str) -> bool {
    !name.starts_with("Flush") || name == "FlushSystemFileCache"
}

fn parse_purge_result(
    before: u64,
    after: u64,
    load_before: u32,
    load_after: u32,
    steps: &[(&'static str, i32)],
) -> Value {
    let before_mb = mb_round(before);
    let after_mb = mb_round(after);
    let freed = before.saturating_sub(after);
    let freed_mb = mb_round(freed);
    let steps_json: Vec<Value> = steps
        .iter()
        .map(|(name, status)| json!({ "step": name, "status": status }))
        .collect();
    let failed: Vec<&(&'static str, i32)> =
        steps.iter().filter(|(_, status)| *status != 0).collect();
    let denied = steps
        .iter()
        .any(|(_, status)| *status == STATUS_ACCESS_DENIED || *status == STATUS_PRIVILEGE_NOT_HELD);
    let succeeded = steps.iter().any(|(_, status)| *status == 0);

    if denied && !succeeded && freed == 0 {
        return json!({
            "ok": false,
            "needAdmin": true,
            "message": "Need administrator permission for full system memory purge.",
            "steps": steps_json,
        });
    }

    if freed > 0 || succeeded {
        let partial = !failed.is_empty();
        let need_admin = partial && failed.iter().any(|(name, _)| step_needs_admin(name));
        let message = if partial {
            "Partial purge completed; full result requires administrator permission."
        } else {
            ""
        };
        return json!({
            "ok": true,
            "beforeMB": before_mb,
            "afterMB": after_mb,
            "freedMB": freed_mb,
            "loadBefore": load_before,
            "loadAfter": load_after,
            "steps": steps_json,
            "partial": partial,
            "needAdmin": need_admin,
            "message": message,
        });
    }

    if steps.is_empty() {
        return json!({
            "ok": false,
            "message": "No system memory purge result was returned.",
        });
    }

    let codes = failed
        .iter()
        .map(|(_, status)| status.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    json!({
        "ok": false,
        "needAdmin": true,
        "message": format!("System memory API failed: {codes}"),
        "steps": steps_json,
    })
}

fn purge_native(mask: u32) -> Value {
    let (before_total, before_free, load_before) = memory_status().unwrap_or((0, 0, 0));
    let before = before_total.saturating_sub(before_free);
    let _ = enable_privilege("SeProfileSingleProcessPrivilege");
    let _ = enable_privilege("SeIncreaseQuotaPrivilege");

    let mut steps: Vec<(&'static str, i32)> = Vec::new();
    if mask & 1 != 0 {
        steps.push((
            "EmptyWorkingSets",
            purge_step_for_command(MEMORY_CMD_EMPTY_WORKING_SETS),
        ));
        steps.push(("FlushSystemFileCache", flush_system_file_cache()));
    }
    if mask & 4 != 0 {
        steps.push((
            "FlushModifiedList",
            purge_step_for_command(MEMORY_CMD_FLUSH_MODIFIED_LIST),
        ));
    }
    if mask & 8 != 0 {
        steps.push((
            "PurgeStandbyList",
            purge_step_for_command(MEMORY_CMD_PURGE_STANDBY_LIST),
        ));
    }
    if mask & 16 != 0 {
        steps.push((
            "PurgeStandbyLow",
            purge_step_for_command(MEMORY_CMD_PURGE_STANDBY_LOW),
        ));
    }

    let (after_total, after_free, load_after) = memory_status().unwrap_or((0, 0, 0));
    let after = after_total.saturating_sub(after_free);
    parse_purge_result(before, after, load_before, load_after, &steps)
}

fn purge_system_memory_smart(mask: u32, auto_elevate: bool, manual: bool) -> Value {
    if !system_purge_available() {
        return json!({
            "ok": false,
            "disabled": true,
            "message": "System memory purge is unavailable on this machine or disabled by environment.",
        });
    }
    if !system_purge_enabled() && !manual {
        return json!({
            "ok": false,
            "disabled": true,
            "message": "Automatic system memory purge is disabled by default to avoid foreground CPU spikes.",
        });
    }
    // 对齐 Electron 的 manual+autoElevate 组合；这里不做 UAC 提权：
    // 未提权时 NtSetSystemInformation 会返回 ACCESS_DENIED，自然落到 needAdmin。
    let _ = auto_elevate;
    if !mask_needs_admin(mask) {
        return json!({
            "ok": false,
            "disabled": true,
            "message": "No system memory purge steps requested.",
        });
    }
    purge_native(mask)
}

fn trim_app_memory_now(
    reason: &str,
    window: &tauri::WebviewWindow,
) -> (Value, Option<(i64, String)>) {
    use std::sync::atomic::Ordering;
    if TRIM_IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return (
            json!({ "ok": false, "skipped": true, "reason": "in-flight" }),
            None,
        );
    }
    if is_foreground_visible(window) && reason != "manual-force" {
        TRIM_IN_FLIGHT.store(false, Ordering::SeqCst);
        return (
            json!({ "ok": false, "skipped": true, "reason": "foreground-visible" }),
            None,
        );
    }
    // JS 在真正清理前就写 lastTrimAt/lastTrimReason（即便 EmptyWorkingSet 失败）。
    let record = Some((now_ms(), reason.to_string()));
    let before = base_memory_snapshot();
    let trim = trim_current_working_set();
    let after = base_memory_snapshot();
    TRIM_IN_FLIGHT.store(false, Ordering::SeqCst);
    (
        json!({
            "ok": true,
            "reason": reason,
            "before": before,
            "trim": trim,
            "after": after,
        }),
        record,
    )
}

fn run_memory_auto_tick(reason: &str, window: &tauri::WebviewWindow) -> Value {
    let current = memory_auto()
        .lock()
        .map(|state| state.clone())
        .unwrap_or_default();
    if !current.enabled {
        return json!({
            "ok": false,
            "skipped": true,
            "reason": "disabled",
            "state": current.to_json(),
        });
    }
    if is_foreground_visible(window) {
        let mut state = memory_auto()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.last_run_at = now_ms();
        state.last_reason = format!("{reason}:foreground-visible");
        state.last_result = json!({ "ok": true, "skipped": true, "reason": "foreground-visible" });
        return json!({
            "ok": true,
            "skipped": true,
            "reason": "foreground-visible",
            "state": state.to_json(),
        });
    }
    let snapshot = extended_memory_snapshot();
    let used_percent = snapshot
        .get("usedPercent")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    if current.threshold_percent > 0 && used_percent < current.threshold_percent {
        let mut state = memory_auto()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.last_run_at = now_ms();
        state.last_reason = format!("{reason}:below-threshold");
        state.last_result = json!({
            "ok": true,
            "skipped": true,
            "usedPercent": used_percent,
            "thresholdPercent": current.threshold_percent,
        });
        return json!({
            "ok": true,
            "skipped": true,
            "snapshot": snapshot,
            "state": state.to_json(),
        });
    }
    let result = purge_system_memory_smart(current.mask, current.auto_elevate, false);
    let mut state = memory_auto()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    state.last_run_at = now_ms();
    state.last_reason = reason.to_string();
    state.last_result = result.clone();
    state.last_error = String::new();
    json!({
        "ok": true,
        "result": result,
        "snapshot": extended_memory_snapshot(),
        "state": state.to_json(),
    })
}

// ===========================================================================
// GPU 诊断（Tauri 侧拿不到 Chromium 的 GPU 状态，按 Electron 失败分支降级）
// ===========================================================================

fn env_flag(name: &str) -> bool {
    std::env::var(name).ok().as_deref() == Some("1")
}

fn gpu_diagnostics_value() -> Value {
    let error = "GPU diagnostics are unavailable in the Tauri shell.";
    json!({
        "status": { "error": error },
        "basicInfo": { "error": error },
        "switches": {
            "safeGpuRasterization": true,
            "ignoreGpuBlocklist": env_flag("MINERADIO_IGNORE_GPU_BLOCKLIST"),
            "forceHighPerformanceGpu": env_flag("MINERADIO_FORCE_HIGH_PERFORMANCE_GPU"),
            "keepBackgroundRendering": env_flag("MINERADIO_KEEP_BACKGROUND_RENDERING"),
            "angle": "d3d11",
        },
    })
}

// ===========================================================================
// 剪贴板（CF_UNICODETEXT）
// ===========================================================================

fn clipboard_write(text: &str) -> Result<(), String> {
    unsafe { OpenClipboard(None) }.map_err(|error| error.to_string())?;
    let result = clipboard_write_locked(text);
    let _ = unsafe { CloseClipboard() };
    result
}

fn clipboard_write_locked(text: &str) -> Result<(), String> {
    unsafe { EmptyClipboard() }.map_err(|error| error.to_string())?;
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    let bytes = units.len() * std::mem::size_of::<u16>();
    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }.map_err(|error| error.to_string())?;
    let pointer = unsafe { GlobalLock(memory) };
    if pointer.is_null() {
        let _ = unsafe { GlobalFree(Some(memory)) };
        return Err("Failed to lock clipboard memory.".to_string());
    }
    unsafe {
        std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, pointer as *mut u8, bytes);
        let _ = GlobalUnlock(memory);
    }
    match unsafe { SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0))) } {
        Ok(_) => Ok(()),
        Err(error) => {
            let _ = unsafe { GlobalFree(Some(memory)) };
            Err(error.to_string())
        }
    }
}

fn clipboard_read() -> Result<String, String> {
    unsafe { OpenClipboard(None) }.map_err(|error| error.to_string())?;
    let result = clipboard_read_locked();
    let _ = unsafe { CloseClipboard() };
    result
}

fn clipboard_read_locked() -> Result<String, String> {
    // Electron 的 clipboard.readText() 在没有文本时返回 ''（不是错误），这里对齐。
    let handle = match unsafe { GetClipboardData(CF_UNICODETEXT) } {
        Ok(handle) => handle,
        Err(_) => return Ok(String::new()),
    };
    let memory = HGLOBAL(handle.0);
    let pointer = unsafe { GlobalLock(memory) };
    if pointer.is_null() {
        return Err("Failed to lock clipboard data.".to_string());
    }
    let mut length = 0usize;
    let wide_pointer = pointer as *const u16;
    unsafe {
        while length < 1_048_576 && *wide_pointer.add(length) != 0 {
            length += 1;
        }
        let slice = std::slice::from_raw_parts(wide_pointer, length);
        let text = String::from_utf16_lossy(slice);
        let _ = GlobalUnlock(memory);
        Ok(text)
    }
}

// ===========================================================================
// 渲染层日志（对齐 desktop/logging.cjs）
// ===========================================================================

fn iso_timestamp(milliseconds: i64) -> String {
    let seconds = milliseconds.div_euclid(1000);
    let millis = milliseconds.rem_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);

    // Howard Hinnant 的 civil_from_days，epoch 1970-01-01。
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year,
        month,
        day,
        seconds_of_day / 3_600,
        (seconds_of_day % 3_600) / 60,
        seconds_of_day % 60,
        millis
    )
}

fn truncate_utf16_units(text: &str, limit: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= limit {
        return text.to_string();
    }
    String::from_utf16_lossy(&units[..limit])
}

fn sanitize_log_value(value: &Value, depth: usize) -> Value {
    match value {
        Value::Null => Value::Null,
        Value::Bool(_) => value.clone(),
        Value::Number(_) => value.clone(),
        Value::String(text) => {
            if text.encode_utf16().count() > 400 {
                Value::String(format!("{}…", truncate_utf16_units(text, 400)))
            } else {
                Value::String(text.clone())
            }
        }
        Value::Array(items) => {
            if depth >= 2 {
                return Value::String("[object]".to_string());
            }
            Value::Array(
                items
                    .iter()
                    .take(12)
                    .map(|item| sanitize_log_value(item, depth + 1))
                    .collect(),
            )
        }
        Value::Object(object) => {
            if depth >= 2 {
                return Value::String("[object]".to_string());
            }
            let mut sanitized = Map::new();
            let mut kept = 0usize;
            for (key, item) in object {
                if kept >= 20 {
                    break;
                }
                let valid = !key.is_empty()
                    && key.len() <= 48
                    && key.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-')
                    });
                if !valid {
                    continue;
                }
                sanitized.insert(key.clone(), sanitize_log_value(item, depth + 1));
                kept += 1;
            }
            Value::Object(sanitized)
        }
    }
}

fn renderer_log_path() -> PathBuf {
    crate::storage::data_root_or_temp().join("renderer.log")
}

fn append_renderer_log(line: &str) {
    let path = renderer_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(metadata) = fs::metadata(&path) {
        if metadata.len() > LOG_MAX_BYTES {
            let rotated = PathBuf::from(format!("{}.1", path.to_string_lossy()));
            if fs::rename(&path, &rotated).is_err() {
                let _ = fs::remove_file(&path);
            }
        }
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
}

fn log_event_value(scope: &Value, event_type: &Value, fields: &Value, level: &Value) -> Value {
    let scope_text = js_string_or(scope, "renderer");
    let event_text = js_string_or(event_type, "event");
    let level_text = match js_string_or(level, "info").as_str() {
        "error" => "error",
        "warn" => "warn",
        _ => "info",
    };

    let mut entry = Map::new();
    entry.insert("event".to_string(), Value::String(event_text));
    entry.insert("scope".to_string(), Value::String(scope_text));
    if let Value::Object(object) = fields {
        for (key, value) in object {
            entry.insert(key.clone(), value.clone());
        }
    }
    let sanitized_entry = sanitize_log_value(&Value::Object(entry), 0);
    let mut line = Map::new();
    line.insert("at".to_string(), Value::String(iso_timestamp(now_ms())));
    line.insert("level".to_string(), Value::String(level_text.to_string()));
    line.insert("scope".to_string(), Value::String("renderer".to_string()));
    if let Value::Object(object) = sanitized_entry {
        for (key, value) in object {
            line.insert(key, value);
        }
    }
    let text = format!("{}\n", Value::Object(line));
    append_renderer_log(&text);
    json!({ "ok": true })
}

// ===========================================================================
// 游戏模式注册表（对齐 desktop/windows-game-mode.js）
// ===========================================================================

fn sha1_hex(input: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_length = (input.len() as u64).wrapping_mul(8);
    let mut message = input.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_length.to_be_bytes());

    for chunk in message.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for index in 0..16 {
            words[index] = u32::from_be_bytes([
                chunk[index * 4],
                chunk[index * 4 + 1],
                chunk[index * 4 + 2],
                chunk[index * 4 + 3],
            ]);
        }
        for index in 16..80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (index, word) in words.iter().enumerate() {
            let (function, constant) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(function)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    h.iter().map(|value| format!("{value:08x}")).collect()
}

fn parent_key_name(exec_path: &str) -> String {
    let normalized = exec_path.to_lowercase();
    let digest = sha1_hex(normalized.as_bytes());
    format!("mineradio-{}", &digest[..24])
}

fn current_exec_path() -> String {
    std::env::current_exe()
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn reg_create_path(full_subkey: &str) -> Option<HKEY> {
    let parts: Vec<&str> = full_subkey
        .split('\\')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    let mut current = HKEY::default();
    for index in 0..parts.len() {
        let subkey = parts[..=index].join("\\");
        let subkey_wide = wide(&subkey);
        let mut created = HKEY::default();
        let result = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_wide.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                None,
                &mut created,
                None,
            )
        };
        if result != ERROR_SUCCESS {
            if index > 0 {
                let _ = unsafe { RegCloseKey(current) };
            }
            return None;
        }
        if index > 0 {
            let _ = unsafe { RegCloseKey(current) };
        }
        current = created;
    }
    Some(current)
}

fn reg_open_path(
    full_subkey: &str,
    access: windows::Win32::System::Registry::REG_SAM_FLAGS,
) -> Option<HKEY> {
    let subkey_wide = wide(full_subkey);
    let mut key = HKEY::default();
    let result = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_wide.as_ptr()),
            None,
            access,
            &mut key,
        )
    };
    (result == ERROR_SUCCESS).then_some(key)
}

fn reg_set_string(key: HKEY, name: &str, value: &str) -> bool {
    let name_wide = wide(name);
    let mut bytes: Vec<u8> = Vec::with_capacity((value.len() + 1) * 2);
    for unit in value.encode_utf16().chain(std::iter::once(0)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    (unsafe { RegSetValueExW(key, PCWSTR(name_wide.as_ptr()), None, REG_SZ, Some(&bytes)) })
        == ERROR_SUCCESS
}

fn reg_set_dword(key: HKEY, name: &str, value: u32) -> bool {
    let name_wide = wide(name);
    (unsafe {
        RegSetValueExW(
            key,
            PCWSTR(name_wide.as_ptr()),
            None,
            REG_DWORD,
            Some(&value.to_le_bytes()),
        )
    }) == ERROR_SUCCESS
}

fn reg_set_multi_string(key: HKEY, name: &str, values: &[String]) -> bool {
    let name_wide = wide(name);
    let mut bytes: Vec<u8> = Vec::new();
    for value in values {
        for unit in value.encode_utf16().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&[0, 0]);
    (unsafe {
        RegSetValueExW(
            key,
            PCWSTR(name_wide.as_ptr()),
            None,
            REG_MULTI_SZ,
            Some(&bytes),
        )
    }) == ERROR_SUCCESS
}

fn reg_read_value(key: HKEY, name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
    let name_wide = wide(name);
    let mut value_type = REG_VALUE_TYPE(0);
    let mut size = 0u32;
    let first = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name_wide.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut size),
        )
    };
    if first != ERROR_SUCCESS && first != ERROR_MORE_DATA {
        return None;
    }
    if size == 0 {
        return Some((value_type, Vec::new()));
    }
    let mut data = vec![0u8; size as usize];
    let mut read = size;
    let second = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name_wide.as_ptr()),
            None,
            Some(&mut value_type),
            Some(data.as_mut_ptr()),
            Some(&mut read),
        )
    };
    if second != ERROR_SUCCESS {
        return None;
    }
    data.truncate(read as usize);
    Some((value_type, data))
}

fn utf16_units(data: &[u8]) -> Vec<u16> {
    data.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect()
}

fn registry_value_to_json(value_type: REG_VALUE_TYPE, data: &[u8]) -> Value {
    if value_type == REG_MULTI_SZ {
        let units = utf16_units(data);
        let mut values = Vec::new();
        let mut start = 0usize;
        for index in 0..units.len() {
            if units[index] == 0 {
                if index > start {
                    values.push(Value::String(String::from_utf16_lossy(
                        &units[start..index],
                    )));
                }
                start = index + 1;
            }
        }
        if start < units.len() {
            values.push(Value::String(String::from_utf16_lossy(&units[start..])));
        }
        return Value::Array(values);
    }
    if value_type == REG_SZ || value_type == REG_EXPAND_SZ {
        let units = utf16_units(data);
        let mut end = units.len();
        while end > 0 && units[end - 1] == 0 {
            end -= 1;
        }
        return Value::String(String::from_utf16_lossy(&units[..end]));
    }
    if value_type == REG_DWORD && data.len() >= 4 {
        return Value::String(u32::from_le_bytes([data[0], data[1], data[2], data[3]]).to_string());
    }
    if data.len() >= 4 {
        return Value::String(u32::from_le_bytes([data[0], data[1], data[2], data[3]]).to_string());
    }
    Value::String(String::new())
}

fn enum_subkeys(key: HKEY) -> Vec<String> {
    let mut names = Vec::new();
    let mut index = 0u32;
    loop {
        let mut buffer = [0u16; 512];
        let mut length = buffer.len() as u32;
        let result = unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(PWSTR(buffer.as_mut_ptr())),
                &mut length,
                None,
                None,
                None,
                None,
            )
        };
        if result == ERROR_NO_MORE_ITEMS {
            break;
        }
        if result != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&buffer[..length as usize]));
        index += 1;
    }
    names
}

fn read_key_values(key: HKEY) -> Map<String, Value> {
    let mut values = Map::new();
    let mut index = 0u32;
    loop {
        let mut name_buffer = [0u16; 256];
        let mut name_length = name_buffer.len() as u32;
        let mut value_type = 0u32;
        let mut data_length = 0u32;
        let result = unsafe {
            RegEnumValueW(
                key,
                index,
                Some(PWSTR(name_buffer.as_mut_ptr())),
                &mut name_length,
                None,
                Some(&mut value_type),
                None,
                Some(&mut data_length),
            )
        };
        if result == ERROR_NO_MORE_ITEMS || result == ERROR_FILE_NOT_FOUND {
            break;
        }
        if result != ERROR_SUCCESS && result != ERROR_MORE_DATA {
            break;
        }
        let name = String::from_utf16_lossy(&name_buffer[..name_length as usize]);
        // 第一次枚举只取名字；数据统一走 RegQueryValueExW，避免枚举第二遍
        // 在「数据刚好放得下」时仍返回 ERROR_MORE_DATA 的平台怪癖。
        let value = match reg_read_value(key, &name) {
            Some((value_type, data)) => registry_value_to_json(value_type, &data),
            None => Value::Null,
        };
        values.insert(name, value);
        index += 1;
    }
    values
}

fn gm_read_subtree(root_subkey: &str) -> Option<Value> {
    let root = match reg_open_path(root_subkey, KEY_READ) {
        Some(root) => root,
        None => return Some(json!({ "rootMissing": true })),
    };
    let children_key = format!("{root_subkey}\\Children");
    let parents_key = format!("{root_subkey}\\Parents");

    let mut children = Map::new();
    if let Some(key) = reg_open_path(&children_key, KEY_READ) {
        for name in enum_subkeys(key) {
            if let Some(child) = reg_open_path(&format!("{children_key}\\{name}"), KEY_READ) {
                children.insert(name, Value::Object(read_key_values(child)));
                let _ = unsafe { RegCloseKey(child) };
            }
        }
        let _ = unsafe { RegCloseKey(key) };
    }

    let mut parents = Map::new();
    if let Some(key) = reg_open_path(&parents_key, KEY_READ) {
        for name in enum_subkeys(key) {
            if let Some(parent) = reg_open_path(&format!("{parents_key}\\{name}"), KEY_READ) {
                parents.insert(name, Value::Object(read_key_values(parent)));
                let _ = unsafe { RegCloseKey(parent) };
            }
        }
        let _ = unsafe { RegCloseKey(key) };
    }

    let _ = unsafe { RegCloseKey(root) };
    Some(json!({
        "rootMissing": false,
        "children": children,
        "parents": parents,
    }))
}

fn gm_status(root_subkey: &str, exec_path: &str) -> Value {
    let mut registered = false;
    let children_key = format!("{root_subkey}\\Children");
    if let Some(key) = reg_open_path(&children_key, KEY_READ) {
        for name in enum_subkeys(key) {
            if let Some(child) = reg_open_path(&format!("{children_key}\\{name}"), KEY_READ) {
                if let Some((value_type, data)) = reg_read_value(child, "MatchedExeFullPath") {
                    if let Value::String(text) = registry_value_to_json(value_type, &data) {
                        if text.eq_ignore_ascii_case(exec_path) {
                            registered = true;
                        }
                    }
                }
                let _ = unsafe { RegCloseKey(child) };
            }
        }
        let _ = unsafe { RegCloseKey(key) };
    }
    json!({
        "supported": true,
        "registered": registered,
        "exePath": exec_path,
    })
}

fn gm_write_backup(user_data: &Path, backup: &Value) -> bool {
    if fs::create_dir_all(user_data).is_err() {
        return false;
    }
    let file = user_data.join(GAME_BACKUP_FILE);
    let text = match serde_json::to_string_pretty(backup) {
        Ok(text) => text,
        Err(_) => return false,
    };
    fs::write(file, text.as_bytes()).is_ok()
}

fn gm_read_backup(user_data: &Path) -> Option<Value> {
    let file = user_data.join(GAME_BACKUP_FILE);
    let text = fs::read_to_string(file).ok()?;
    serde_json::from_str(&text).ok()
}

fn gm_self_clean(root_subkey: &str, exec_path: &str, parent_name: &str) -> Value {
    let children_key = format!("{root_subkey}\\Children");
    let mut removed: Vec<String> = Vec::new();
    if let Some(key) = reg_open_path(&children_key, KEY_READ | KEY_WRITE) {
        for name in enum_subkeys(key) {
            let child_key = format!("{children_key}\\{name}");
            let mut matches = false;
            if let Some(child) = reg_open_path(&child_key, KEY_READ) {
                if let Some((value_type, data)) = reg_read_value(child, "MatchedExeFullPath") {
                    if let Value::String(text) = registry_value_to_json(value_type, &data) {
                        matches = text.eq_ignore_ascii_case(exec_path);
                    }
                }
                let _ = unsafe { RegCloseKey(child) };
            }
            if matches {
                let name_wide = wide(&name);
                let _ = unsafe { RegDeleteKeyW(key, PCWSTR(name_wide.as_ptr())) };
                removed.push(name);
            }
        }
        let _ = unsafe { RegCloseKey(key) };
    }
    let parents_key = format!("{root_subkey}\\Parents");
    if let Some(key) = reg_open_path(&parents_key, KEY_READ | KEY_WRITE) {
        let name_wide = wide(parent_name);
        let _ = unsafe { RegDeleteKeyW(key, PCWSTR(name_wide.as_ptr())) };
        let _ = unsafe { RegCloseKey(key) };
    }
    json!({ "removed": removed, "parentName": parent_name })
}

fn gm_restore_backup(root_subkey: &str, backup: &Value) -> bool {
    let children_key = format!("{root_subkey}\\Children");
    let parents_key = format!("{root_subkey}\\Parents");
    let mut ok = true;
    if let Some(children) = backup.get("children").and_then(Value::as_object) {
        for (guid, values) in children {
            let path = format!("{children_key}\\{guid}");
            match reg_create_path(&path) {
                Some(key) => {
                    if let Some(values) = values.as_object() {
                        for (name, value) in values {
                            let text = js_string_or_empty(value);
                            ok &= reg_set_string(key, name, &text);
                        }
                    }
                    let _ = unsafe { RegCloseKey(key) };
                }
                None => ok = false,
            }
        }
    }
    if let Some(parents) = backup.get("parents").and_then(Value::as_object) {
        for (name, values) in parents {
            let path = format!("{parents_key}\\{name}");
            match reg_create_path(&path) {
                Some(key) => {
                    if let Some(values) = values.as_object() {
                        for (value_name, value) in values {
                            let list: Vec<String> = match value {
                                Value::Array(items) => {
                                    items.iter().map(js_string_or_empty).collect()
                                }
                                other => vec![js_string_or_empty(other)],
                            };
                            ok &= reg_set_multi_string(key, value_name, &list);
                        }
                    }
                    let _ = unsafe { RegCloseKey(key) };
                }
                None => ok = false,
            }
        }
    }
    ok
}

fn gm_enable(root_subkey: &str, exec_path: &str, user_data: &Path) -> Value {
    if exec_path.is_empty() {
        return json!({ "ok": false, "supported": true, "reason": "NO_EXE_PATH" });
    }
    let Some(backup) = gm_read_subtree(root_subkey) else {
        return json!({ "ok": false, "supported": true, "reason": "BACKUP_FAILED" });
    };
    if !gm_write_backup(user_data, &backup) {
        return json!({ "ok": false, "supported": true, "reason": "BACKUP_WRITE_FAILED" });
    }

    let guid = uuid::Uuid::new_v4().to_string();
    let parent_name = parent_key_name(exec_path);
    let child_path = format!("{root_subkey}\\Children\\{guid}");
    let parent_path = format!("{root_subkey}\\Parents\\{parent_name}");

    let mut ok = true;
    match reg_create_path(&child_path) {
        Some(key) => {
            ok &= reg_set_dword(key, "Type", 1);
            ok &= reg_set_dword(key, "Flags", 17);
            ok &= reg_set_dword(key, "Revision", 2639);
            ok &= reg_set_string(key, "GameDVR_GameGUID", &guid);
            ok &= reg_set_string(key, "MatchedExeFullPath", exec_path);
            let _ = unsafe { RegCloseKey(key) };
        }
        None => ok = false,
    }
    match reg_create_path(&parent_path) {
        Some(key) => {
            ok &= reg_set_multi_string(key, "Children", std::slice::from_ref(&guid));
            let _ = unsafe { RegCloseKey(key) };
        }
        None => ok = false,
    }
    if !ok {
        return json!({
            "ok": false,
            "supported": true,
            "reason": "REGISTRY_WRITE_FAILED",
            "detail": "",
        });
    }
    json!({
        "ok": true,
        "supported": true,
        "guid": guid,
        "parentName": parent_name,
        "exePath": exec_path,
    })
}

fn gm_disable(root_subkey: &str, exec_path: &str, user_data: &Path) -> Value {
    let backup = gm_read_backup(user_data);
    let parent_name = parent_key_name(exec_path);
    let _self_cleaned = gm_self_clean(root_subkey, exec_path, &parent_name);
    let Some(backup) = backup else {
        return json!({ "ok": true, "supported": true, "restored": false });
    };
    if backup
        .get("rootMissing")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return json!({ "ok": true, "supported": true, "restored": false });
    }
    let restored = gm_restore_backup(root_subkey, &backup);
    json!({
        "ok": true,
        "supported": true,
        "restored": restored,
        "detail": "",
    })
}

#[cfg(test)]
fn gm_delete_root(root_subkey: &str) {
    let root_wide = wide(root_subkey);
    let _ = unsafe {
        windows::Win32::System::Registry::RegDeleteTreeW(
            HKEY_CURRENT_USER,
            PCWSTR(root_wide.as_ptr()),
        )
    };
}

// ===========================================================================
// #[tauri::command] 入口
// ===========================================================================

/// channel: mineradio-cache-get-settings
#[tauri::command]
pub fn get_cache_settings() -> Value {
    let user_data = crate::storage::data_root_or_temp();
    cached_cache_snapshot(&user_data)
}

/// channel: mineradio-cache-set-settings（JS 传入 `{rootPath}`）
#[tauri::command]
pub fn set_cache_settings(root_path: Option<Value>) -> Value {
    let user_data = crate::storage::data_root_or_temp();
    let root = root_path
        .as_ref()
        .map(js_string_or_empty)
        .unwrap_or_default();
    match set_cache_root(&user_data, &root) {
        Ok(snapshot) => {
            invalidate_cache_snapshot_cache();
            snapshot
        }
        Err(_) => json!({ "ok": false, "error": "CACHE_SETTINGS_WRITE_FAILED" }),
    }
}

/// channel: mineradio-memory-get-snapshot
#[tauri::command]
pub fn get_memory_snapshot() -> Value {
    let snapshot = extended_memory_snapshot();
    let auto = memory_auto()
        .lock()
        .map(|state| state.to_json())
        .unwrap_or_else(|poison| poison.into_inner().to_json());
    let process = snapshot.get("process").cloned().unwrap_or(Value::Null);
    let (last_trim_at, last_trim_reason) = last_trim()
        .lock()
        .map(|trim| trim.clone())
        .unwrap_or_else(|poison| poison.into_inner().clone());
    json!({
        "ok": true,
        "snapshot": snapshot,
        "elevated": false,
        "systemPurgeAvailable": system_purge_available(),
        "systemPurgeEnabled": system_purge_enabled(),
        "appMetrics": process,
        "auto": auto,
        "lastTrimAt": last_trim_at,
        "lastTrimReason": last_trim_reason,
    })
}

/// channel: mineradio-app-memory-metrics
///
/// 降级：Electron 用 `app.getAppMetrics()` 汇总 browser/renderer/gpu/utility 各进程；
/// Tauri 无法枚举 WebView2 子进程（未启用 ToolHelp，且子进程归属不可靠），
/// 因此只报告宿主进程一行（browser）。
#[tauri::command]
pub fn get_app_memory_metrics() -> Value {
    let pid = std::process::id();
    let (working_set, peak, _private) = current_process_counters().unwrap_or((0, 0, 0));
    let working_set_mb = mb_round(working_set);
    let peak_mb = mb_round(peak);
    let name = std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| "mineradio-desktop.exe".to_string());
    json!({
        "ok": true,
        "sampledAt": now_ms(),
        "processCount": 1,
        "processes": [{
            "pid": pid,
            "type": "browser",
            "name": name,
            "workingSetMB": working_set_mb,
            "peakWorkingSetMB": peak_mb,
        }],
        "browserMB": working_set_mb,
        "rendererMB": 0,
        "gpuMB": 0,
        "utilityMB": 0,
        "otherMB": 0,
        "totalMB": working_set_mb,
    })
}

/// channel: mineradio-memory-trim-app（JS 传入 `{reason}`）
#[tauri::command]
pub fn trim_app_memory(window: tauri::WebviewWindow, reason: Option<Value>) -> Value {
    let reason = reason
        .as_ref()
        .map(js_string_or_empty)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "renderer".to_string());
    let (result, record) = trim_app_memory_now(&reason, &window);
    if let Some((at, label)) = record {
        if let Ok(mut trim) = last_trim().lock() {
            *trim = (at, label);
        }
    }
    result
}

/// channel: mineradio-memory-purge-system（JS 传入 `{mask, autoElevate}`）
#[tauri::command]
pub fn purge_system_memory(
    window: tauri::WebviewWindow,
    mask: Option<Value>,
    auto_elevate: Option<bool>,
) -> Value {
    let normalized_mask = normalize_mask(mask.as_ref());
    let auto_elevate = auto_elevate.unwrap_or(false);
    if is_foreground_visible(&window) {
        return json!({
            "ok": true,
            "result": {
                "ok": false,
                "skipped": true,
                "reason": "foreground-visible",
                "message": "System memory purge is skipped while Mineradio is visible.",
            },
            "snapshot": base_memory_snapshot(),
            "elevated": false,
            "systemPurgeAvailable": system_purge_available(),
            "systemPurgeEnabled": system_purge_enabled(),
        });
    }
    let elevated_before = is_process_elevated();
    let result = purge_system_memory_smart(normalized_mask, auto_elevate, true);
    let elevated_after = is_process_elevated();
    json!({
        "ok": true,
        "result": result,
        "snapshot": extended_memory_snapshot(),
        "elevated": elevated_before || elevated_after,
        "systemPurgeAvailable": system_purge_available(),
        "systemPurgeEnabled": system_purge_enabled(),
    })
}

/// channel: mineradio-memory-configure-auto
#[tauri::command]
pub fn configure_memory_reduct(window: tauri::WebviewWindow, payload: Option<Value>) -> Value {
    let payload = payload.unwrap_or_else(|| json!({}));
    let system_enabled = system_purge_available() && system_purge_enabled();
    let mut state = memory_auto()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let next = normalize_memory_state(&payload, &state, system_enabled);
    *state = next.clone();
    drop(state);

    let run_now = matches!(payload.get("runNow"), Some(Value::Bool(true)));
    if next.enabled && run_now && !is_foreground_visible(&window) {
        let _ = run_memory_auto_tick("configure", &window);
    }

    let state = memory_auto()
        .lock()
        .map(|state| state.to_json())
        .unwrap_or_else(|poison| poison.into_inner().to_json());
    json!({
        "ok": true,
        "state": state,
        "systemPurgeAvailable": system_purge_available(),
        "systemPurgeEnabled": system_purge_enabled(),
    })
}

/// channel: mineradio-get-gpu-diagnostics
#[tauri::command]
pub fn get_gpu_diagnostics() -> Value {
    gpu_diagnostics_value()
}

/// channel: mineradio-log（preload 拆成 4 个位置参数）
#[tauri::command]
pub fn log_event(
    scope: Option<Value>,
    event_type: Option<Value>,
    fields: Option<Value>,
    level: Option<Value>,
) -> Value {
    let scope = option_or(scope.as_ref(), &json!("renderer")).clone();
    let event_type = option_or(event_type.as_ref(), &json!("event")).clone();
    let fields = fields.clone().unwrap_or_else(|| json!({}));
    let level = option_or(level.as_ref(), &json!("info")).clone();
    log_event_value(&scope, &event_type, &fields, &level)
}

/// channel: 剪贴板写入（Electron 里由 preload 直接调用 clipboard.writeText）
#[tauri::command]
pub fn copy_text(text: Option<Value>) -> Value {
    let value = text.as_ref().map(js_string_or_empty).unwrap_or_default();
    match clipboard_write(&value) {
        Ok(()) => json!({ "ok": true }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// channel: 剪贴板读取（Electron 里由 preload 直接调用 clipboard.readText）
#[tauri::command]
pub fn read_text() -> Value {
    match clipboard_read() {
        Ok(text) => json!({ "ok": true, "text": text }),
        Err(error) => json!({ "ok": false, "text": "", "error": error }),
    }
}

// ===========================================================================
// 游戏模式命令
// ===========================================================================

/// channel: minerado-windows-game-mode-status（注意 Electron 的拼写是 minerado）
#[tauri::command]
pub fn get_windows_game_mode_status() -> Value {
    let exec_path = current_exec_path();
    gm_status(GAME_STORE_ROOT, &exec_path)
}

/// channel: minerado-windows-game-mode-enable
#[tauri::command]
pub fn enable_windows_game_mode() -> Value {
    let exec_path = current_exec_path();
    let user_data = crate::storage::data_root_or_temp();
    gm_enable(GAME_STORE_ROOT, &exec_path, &user_data)
}

/// channel: minerado-windows-game-mode-disable
#[tauri::command]
pub fn disable_windows_game_mode() -> Value {
    let exec_path = current_exec_path();
    let user_data = crate::storage::data_root_or_temp();
    gm_disable(GAME_STORE_ROOT, &exec_path, &user_data)
}

// ===========================================================================
// 单测
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_user_data(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mineradio-p3-system-{}-{}-{}",
            label,
            std::process::id(),
            now_ms()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn sha1_matches_known_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"The quick brown fox jumps over the lazy dog"),
            "2fd4e1c67a2d28fced849ee1bb76e7391b93eb12"
        );
    }

    #[test]
    fn parent_key_name_is_stable_and_case_insensitive() {
        let name = parent_key_name("C:\\Program Files\\Mineradio\\Mineradio.exe");
        assert!(name.starts_with("mineradio-"));
        assert_eq!(name.len(), "mineradio-".len() + 24);
        let again = parent_key_name("c:\\program files\\mineradio\\mineradio.exe");
        assert_eq!(name, again);
    }

    #[test]
    fn normalize_mask_matches_electron() {
        assert_eq!(normalize_mask(None), 29);
        assert_eq!(normalize_mask(Some(&json!(0))), 29);
        assert_eq!(normalize_mask(Some(&json!(-3))), 29);
        assert_eq!(normalize_mask(Some(&json!(5))), 5);
        assert_eq!(normalize_mask(Some(&json!(31))), 29);
        assert_eq!(normalize_mask(Some(&Value::Null)), 29);
        assert_eq!(normalize_mask(Some(&json!("8"))), 8);
    }

    #[test]
    fn memory_state_normalizes_like_app_memory() {
        let previous = MemoryAutoState::default();
        let payload = json!({
            "appTrimEnabled": false,
            "backgroundTrimEnabled": true,
            "enabled": true,
            "mask": 5,
            "intervalMin": 1,
            "thresholdPercent": 200,
            "autoElevate": true,
        });
        let state = normalize_memory_state(&payload, &previous, true);
        assert!(!state.app_trim_enabled);
        assert!(state.background_trim_enabled);
        assert!(state.enabled);
        assert_eq!(state.mask, 5);
        assert_eq!(state.interval_min, 5);
        assert_eq!(state.threshold_percent, 100);
        assert!(state.auto_elevate);

        let disabled = normalize_memory_state(&json!({ "enabled": true }), &previous, false);
        assert!(!disabled.enabled);
        assert_eq!(disabled.interval_min, 30);
        assert_eq!(disabled.threshold_percent, 78);
        assert_eq!(disabled.mask, 29);
        assert!(disabled.last_error.is_empty());
    }

    #[test]
    fn memory_state_json_uses_electron_field_names() {
        let json = MemoryAutoState::default().to_json();
        for key in [
            "appTrimEnabled",
            "backgroundTrimEnabled",
            "enabled",
            "mask",
            "intervalMin",
            "thresholdPercent",
            "autoElevate",
            "lastRunAt",
            "lastReason",
            "lastResult",
            "lastError",
        ] {
            assert!(json.get(key).is_some(), "missing field {key}");
        }
        assert_eq!(json["mask"], json!(29));
        assert_eq!(json["intervalMin"], json!(30));
        assert_eq!(json["thresholdPercent"], json!(78));
        assert_eq!(json["lastResult"], Value::Null);
    }

    #[test]
    fn purge_result_parsing_matches_electron() {
        let denied = parse_purge_result(
            1000 * MB,
            1000 * MB,
            40,
            40,
            &[("EmptyWorkingSets", STATUS_ACCESS_DENIED)],
        );
        assert_eq!(denied["ok"], json!(false));
        assert_eq!(denied["needAdmin"], json!(true));
        assert_eq!(
            denied["message"],
            json!("Need administrator permission for full system memory purge.")
        );

        let success = parse_purge_result(
            2000 * MB,
            1500 * MB,
            50,
            40,
            &[("EmptyWorkingSets", 0), ("PurgeStandbyList", 0)],
        );
        assert_eq!(success["ok"], json!(true));
        assert_eq!(success["freedMB"], json!(500));
        assert_eq!(success["beforeMB"], json!(2000));
        assert_eq!(success["afterMB"], json!(1500));
        assert_eq!(success["partial"], json!(false));
        assert_eq!(success["needAdmin"], json!(false));

        let partial = parse_purge_result(
            2000 * MB,
            1900 * MB,
            50,
            45,
            &[
                ("EmptyWorkingSets", STATUS_ACCESS_DENIED),
                ("PurgeStandbyList", 0),
            ],
        );
        assert_eq!(partial["ok"], json!(true));
        assert_eq!(partial["freedMB"], json!(100));
        assert_eq!(partial["partial"], json!(true));

        let failed = parse_purge_result(1000 * MB, 1000 * MB, 40, 40, &[("EmptyWorkingSets", -5)]);
        assert_eq!(failed["ok"], json!(false));
        assert_eq!(failed["needAdmin"], json!(true));
        assert!(failed["message"]
            .as_str()
            .unwrap()
            .starts_with("System memory API failed: "));

        let empty = parse_purge_result(1, 1, 0, 0, &[]);
        assert_eq!(empty["ok"], json!(false));
        assert_eq!(
            empty["message"],
            json!("No system memory purge result was returned.")
        );
    }

    #[test]
    fn log_sanitize_matches_logging_cjs() {
        let long = "x".repeat(500);
        let sanitized = sanitize_log_value(
            &json!({ "long": long, "ok": true, "nil": null, "bad key!": 1 }),
            0,
        );
        assert_eq!(sanitized["long"].as_str().unwrap().chars().count(), 401);
        assert!(sanitized["long"].as_str().unwrap().ends_with('…'));
        assert!(sanitized.get("bad key!").is_none());
        assert_eq!(sanitized["nil"], Value::Null);

        let deep = sanitize_log_value(&json!({ "a": { "b": { "c": 1 } } }), 0);
        assert_eq!(deep["a"]["b"], json!("[object]"));

        let items: Vec<u32> = (0..20).collect();
        let sanitized_items = sanitize_log_value(&json!({ "items": items }), 0);
        assert_eq!(sanitized_items["items"].as_array().unwrap().len(), 12);

        let nested = sanitize_log_value(&json!({ "outer": { "inner": { "deep": true } } }), 0);
        assert_eq!(nested["outer"]["inner"], json!("[object]"));
    }

    #[test]
    fn iso_timestamp_formats_utc() {
        assert_eq!(iso_timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_timestamp(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
        assert_eq!(iso_timestamp(-1), "1969-12-31T23:59:59.999Z");
    }

    #[test]
    fn cached_cache_settings_reuses_snapshot_and_invalidates_on_settings_change() {
        let user_data = temp_user_data("cache-ttl");
        let first = cached_cache_snapshot(&user_data);
        assert_eq!(first["ok"], json!(true));
        let initial_lyrics = first["usage"]["lyricsBytes"].as_u64().expect("lyricsBytes");
        let lyrics_dir = user_data.join("cache").join("lyrics");
        fs::create_dir_all(&lyrics_dir).expect("建 lyrics 目录");
        fs::write(lyrics_dir.join("cached.bin"), vec![7u8; 4096]).expect("写入缓存文件");
        let cached = cached_cache_snapshot(&user_data);
        assert_eq!(
            cached["usage"]["lyricsBytes"].as_u64(),
            Some(initial_lyrics),
            "TTL 内应命中缓存，不重新遍历目录"
        );
        invalidate_cache_snapshot_cache();
        let refreshed = cached_cache_snapshot(&user_data);
        let refreshed_lyrics = refreshed["usage"]["lyricsBytes"]
            .as_u64()
            .expect("lyricsBytes");
        assert!(refreshed_lyrics >= initial_lyrics + 4096);

        // 设置文件变化（大小或 mtime 指纹变化）无需手动失效也会在下次调用重算。
        let custom_root = user_data.join("custom-cache-root");
        fs::create_dir_all(&custom_root).expect("建自定义缓存根");
        fs::write(
            user_data.join(CACHE_SETTINGS_FILE),
            json!({ "version": 1, "rootPath": custom_root }).to_string(),
        )
        .expect("写设置");
        let changed = cached_cache_snapshot(&user_data);
        assert_eq!(
            changed["settings"]["rootPath"].as_str(),
            Some(custom_root.to_string_lossy().as_ref())
        );
        let _ = fs::remove_dir_all(&user_data);
    }

    #[test]
    fn cache_settings_round_trip_and_usage() {
        let user_data = temp_user_data("cache");
        let snapshot = cache_snapshot(&user_data);
        assert_eq!(snapshot["ok"], json!(true));
        let settings = &snapshot["settings"];
        for key in [
            "rootPath",
            "lyricsPath",
            "chromiumPath",
            "activeChromiumPath",
            "beatmapsPath",
            "activeBeatmapsPath",
            "nativePath",
            "activeNativePath",
            "wallpaperEnginePath",
            "activeWallpaperEnginePath",
            "userDataPath",
            "restartRequired",
        ] {
            assert!(settings.get(key).is_some(), "missing settings field {key}");
        }
        for key in [
            "lyricsBytes",
            "chromiumBytes",
            "beatmapsBytes",
            "wallpaperEngineBytes",
            "userDataBytes",
            "totalManagedBytes",
        ] {
            assert!(
                snapshot["usage"].get(key).is_some(),
                "missing usage field {key}"
            );
        }

        let lyrics = PathBuf::from(settings["lyricsPath"].as_str().unwrap());
        fs::write(lyrics.join("entry.txt"), vec![0u8; 128]).expect("写歌词缓存样本");
        let with_file = cache_snapshot(&user_data);
        assert!(with_file["usage"]["lyricsBytes"].as_u64().unwrap() >= 128);

        let custom_root = user_data.join("custom-cache");
        let custom_text = path_text(&custom_root);
        let updated = set_cache_root(&user_data, &custom_text).expect("设置缓存根目录");
        assert_eq!(
            updated["settings"]["rootPath"].as_str().unwrap(),
            custom_text
        );
        assert_eq!(updated["restartRequired"], json!(true));
        assert!(custom_root.join("lyrics").is_dir());
        assert!(custom_root.join("beatmaps").is_dir());
        assert!(custom_root.join("native-helper-temp").is_dir());

        let raw = fs::read_to_string(user_data.join(CACHE_SETTINGS_FILE)).expect("读设置文件");
        let parsed: Value = serde_json::from_str(&raw).expect("解析设置文件");
        assert_eq!(parsed["rootPath"].as_str().unwrap(), custom_text);
        assert_eq!(parsed["version"], json!(1));

        let _ = fs::remove_dir_all(&user_data);
    }

    #[test]
    fn cache_settings_fall_back_on_bad_json() {
        let user_data = temp_user_data("cache-bad");
        fs::write(user_data.join(CACHE_SETTINGS_FILE), "{not valid json").expect("写坏 JSON");
        let settings = read_cache_settings(&user_data);
        assert_eq!(settings.root_path, default_cache_root(&user_data));
        assert_eq!(settings.lyrics_path, user_data.join("cache").join("lyrics"));
        let _ = fs::remove_dir_all(&user_data);
    }

    #[test]
    fn cache_settings_blank_root_uses_default() {
        let user_data = temp_user_data("cache-blank");
        fs::write(
            user_data.join(CACHE_SETTINGS_FILE),
            json!({ "rootPath": "   " }).to_string(),
        )
        .expect("写设置文件");
        let settings = read_cache_settings(&user_data);
        assert_eq!(settings.root_path, default_cache_root(&user_data));
        let _ = fs::remove_dir_all(&user_data);
    }

    #[test]
    fn windows_game_mode_registry_round_trip() {
        let root = format!(
            "Software\\Mineradio\\P3Test-{}-{}",
            std::process::id(),
            now_ms()
        );
        let user_data = temp_user_data("game-mode");
        let exec_path = "C:\\Program Files\\Mineradio\\Mineradio.exe";

        let initial = gm_status(&root, exec_path);
        assert_eq!(initial["supported"], json!(true));
        assert_eq!(initial["registered"], json!(false));

        let enabled = gm_enable(&root, exec_path, &user_data);
        assert_eq!(enabled["ok"], json!(true), "enable failed: {enabled}");
        assert_eq!(enabled["supported"], json!(true));
        assert_eq!(enabled["exePath"].as_str(), Some(exec_path));
        let guid = enabled["guid"].as_str().unwrap().to_string();
        let parent_name = enabled["parentName"].as_str().unwrap().to_string();
        assert!(guid.len() >= 32);
        assert_eq!(parent_name, parent_key_name(exec_path));
        // 独立核对：Node `sha1(execPath.toLowerCase()).slice(0,24)` 的结果。
        assert_eq!(parent_name, "mineradio-5be2551405bdcbf217cb9d3e");

        let backup_path = user_data.join(GAME_BACKUP_FILE);
        assert!(backup_path.is_file(), "备份文件应已写入");
        let backup: Value =
            serde_json::from_str(&fs::read_to_string(&backup_path).unwrap()).unwrap();
        assert_eq!(backup["rootMissing"], json!(true));

        let registered = gm_status(&root, exec_path);
        assert_eq!(registered["registered"], json!(true));

        // 另一个 exe 不应命中。
        let other = gm_status(&root, "C:\\Other\\Other.exe");
        assert_eq!(other["registered"], json!(false));

        // 子键值逐字段核对（与 Electron 写注册表的内容一致）。
        let substatus = gm_read_subtree(&root).expect("读回注册表子树");
        let child = &substatus["children"][&guid];
        assert_eq!(child["Type"], json!("1"));
        assert_eq!(child["Flags"], json!("17"));
        assert_eq!(child["Revision"], json!("2639"));
        assert_eq!(child["GameDVR_GameGUID"].as_str(), Some(guid.as_str()));
        assert_eq!(child["MatchedExeFullPath"].as_str(), Some(exec_path));
        assert_eq!(
            substatus["parents"][&parent_name]["Children"][0],
            json!(guid)
        );

        let disabled = gm_disable(&root, exec_path, &user_data);
        assert_eq!(disabled["ok"], json!(true));
        assert_eq!(disabled["supported"], json!(true));
        // 备份里 rootMissing=true，所以不需要回写。
        assert_eq!(disabled["restored"], json!(false));
        let after = gm_status(&root, exec_path);
        assert_eq!(after["registered"], json!(false));

        gm_delete_root(&root);
        let _ = fs::remove_dir_all(&user_data);
    }

    #[test]
    fn windows_game_mode_reports_missing_parent_exe_arg() {
        let user_data = temp_user_data("game-mode-no-exe");
        let root = format!(
            "Software\\Mineradio\\P3TestEmpty-{}-{}",
            std::process::id(),
            now_ms()
        );
        let no_path = gm_enable(&root, "", &user_data);
        assert_eq!(no_path["ok"], json!(false));
        assert_eq!(no_path["reason"], json!("NO_EXE_PATH"));
        // 没有 exe 时不会写备份。
        assert!(!user_data.join(GAME_BACKUP_FILE).is_file());
        let _ = fs::remove_dir_all(&user_data);
    }

    #[test]
    fn gpu_diagnostics_degrades_like_electron() {
        let value = get_gpu_diagnostics();
        assert!(value.get("ok").is_none());
        assert!(!value["status"]["error"].as_str().unwrap().is_empty());
        assert!(!value["basicInfo"]["error"].as_str().unwrap().is_empty());
        assert_eq!(value["switches"]["angle"], json!("d3d11"));
        assert_eq!(value["switches"]["safeGpuRasterization"], json!(true));
        assert!(value["switches"]["ignoreGpuBlocklist"].is_boolean());
    }

    #[test]
    fn memory_snapshot_reports_integers() {
        let snapshot = base_memory_snapshot();
        assert!(snapshot["totalMB"].as_u64().unwrap() > 0);
        assert!(snapshot["usedPercent"].as_u64().unwrap() <= 100);
        assert!(snapshot["process"]["rssMB"].is_u64());

        let extended = extended_memory_snapshot();
        assert_eq!(extended["source"], json!("GlobalMemoryStatusEx"));
        assert!(extended["totalBytes"].as_u64().unwrap() > 0);
        assert!(
            extended["freeBytes"].as_u64().unwrap() <= extended["totalBytes"].as_u64().unwrap()
        );
    }

    #[test]
    fn memory_snapshot_command_shape_matches_electron() {
        let value = get_memory_snapshot();
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["elevated"], json!(false));
        for key in [
            "snapshot",
            "appMetrics",
            "auto",
            "lastTrimAt",
            "lastTrimReason",
            "systemPurgeAvailable",
            "systemPurgeEnabled",
        ] {
            assert!(value.get(key).is_some(), "missing field {key}");
        }
        assert_eq!(value["auto"]["mask"], json!(29));
    }

    #[test]
    fn app_memory_metrics_degrades_to_host_process() {
        let value = get_app_memory_metrics();
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["processCount"], json!(1));
        assert_eq!(value["processes"][0]["type"], json!("browser"));
        assert_eq!(value["browserMB"], value["totalMB"]);
        assert_eq!(value["rendererMB"], json!(0));
        assert!(value["sampledAt"].as_i64().unwrap() > 0);
    }

    #[test]
    fn trim_app_memory_records_reason_when_trimmed() {
        // 不走 Tauri 窗口：直接调用底层 trim 结果结构。
        let trim = trim_current_working_set();
        assert_eq!(trim["ok"], json!(true));
        assert_eq!(trim["scope"], json!("app"));
        assert_eq!(trim["trimmed"], json!(1));
        assert!(trim["pids"]
            .as_array()
            .unwrap()
            .contains(&json!(std::process::id())));
    }
}
