//! 用户数据目录（data root）：解析、首次布局、旧数据迁移。
//!
//! 背景：Electron 时代所有用户数据都在 `%APPDATA%\Mineradio`（+ WebView2 profile 在
//! `%LOCALAPPDATA%\com.shaozhige.mineradio.dev`），也就是 C 盘。Tauri 版改成**安装目录
//! 下的 `data/`**，安装覆盖/升级不动它，卸载时由用户勾选是否一起删。
//!
//! 解析优先级（见 [`resolve_data_root`]）：
//!
//! 1. 环境变量 `MINERADIO_DATA_DIR`（测试/开发隔离用；桌面壳启动后会把最终值写回这里，
//!    让 `mineradio-server` 与桌面壳用同一个根）；
//! 2. `<exe 所在目录>\data`（安装目录内）；
//! 3. 该目录不可写（例如装进只读的 Program Files）时回退 `%APPDATA%\Mineradio`，
//!    并在 `app.log` 里记一条 warning —— 可用性优先，绝不因为不能建目录就起不来。
//!
//! 布局（`<data>` 就是 data root）：
//!
//! ```text
//! <data>/.cookie / .qq-cookie / .kugou-cookie / .qishui-*   登录凭据（沿用旧文件名）
//! <data>/user-prefs.json / current-fx-autosave.json / cache-settings.json
//! <data>/app.log
//! <data>/cache/...                    歌词/节拍图/汽水音频等缓存（cache-settings 默认根）
//! <data>/webview/main/                主窗口 WebView2
//! <data>/webview/login/<provider>/    官方登录窗口 WebView2（按 provider 隔离 cookie jar）
//! <data>/webview/qishui-auth-v6/      汽水扫码登录窗口的 WebView2
//! <data>/userdata/...                 服务端沿用 `userdata/` 子布局（节拍图缓存等）
//! <data>/.layout-v1                   布局 marker：迁移只跑一次
//! <data>/.mineradio-data-root         安装根归属 marker：NSIS 升级/重装时认得出 data
//! ```
//!
//! 迁移（[`prepare_layout`]）：首次创建布局时（没有 `.layout-v1`），若旧
//! `%APPDATA%\Mineradio` 存在，把里面的普通文件与目录（跳过 WebView2 profile / 缓存）
//! 复制过来，**不覆盖已有文件**、**不删除旧文件**；旧 WebView2 profile 里排掉
//! `Cache` / `GPUCache` 等缓存子目录后也尽量搬一份。迁移失败只记 warning，不阻塞启动。

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 覆盖 data root 的环境变量（测试/开发隔离用）。
pub(crate) const DATA_DIR_ENV: &str = "MINERADIO_DATA_DIR";

/// 布局版本 marker。存在就表示「新布局已就绪、迁移已跑过」，之后不再回灌旧目录
/// （否则用户删掉的旧数据会被复活）。
pub(crate) const LAYOUT_MARKER: &str = ".layout-v1";

/// 安装根归属 marker（`<data>\.mineradio-data-root`）。
///
/// 安装器写 `<安装目录>\.mineradio-install-root`；卸载器在「不删数据」时会把程序文件
/// 删光、只留 `data/`，此时安装目录里已经没有 install marker —— 没有这个 data marker，
/// 再次安装会被 NSIS 当成「陌生非空目录」拒绝。两个 marker 任一存在都算我们的目录。
pub(crate) const OWNER_MARKER: &str = ".mineradio-data-root";

/// 旧版 `%APPDATA%` 下的目录名（Electron `app.getPath('userData')`）。
pub(crate) const LEGACY_DIR_NAME: &str = "Mineradio";

/// 安装目录下的 data 文件夹名。NSIS 模板里的 `MINERADIO_DATA_DIR_NAME` 必须一致。
pub(crate) const DATA_DIR_NAME: &str = "data";

/// WebView2 profile 根：`<data>\webview`。
pub(crate) const WEBVIEW_DIR: &str = "webview";
/// 主窗口 profile：`<data>\webview\main`。
pub(crate) const MAIN_WEBVIEW_DIR: &str = "main";
/// 登录窗口 profile 的父目录：`<data>\webview\login`。
pub(crate) const LOGIN_WEBVIEW_DIR: &str = "login";

/// 进程内唯一的 data root。`None` = 一个可用目录都没有（极端环境，此时不落盘）。
static DATA_ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();

/// 启动期准备结果（给 `main.rs` 打日志用）。
#[derive(Debug, Default)]
pub(crate) struct Bootstrap {
    /// 最终采用的 data root；`None` 表示没有任何可写目录。
    pub root: Option<PathBuf>,
    /// 旧 `%APPDATA%\Mineradio` 是否搬了东西过来（首次启动且旧目录存在时为 true）。
    pub migrated: bool,
    /// 需要写进 `app.log` 的 warning（不可写回退、迁移失败等）。
    pub warnings: Vec<String>,
}

/// 解析 + 建目录 + 首次迁移。**只能调用一次**（结果缓存到 static）。
///
/// `main.rs` 必须在初始化 logger 之前调用：logger 要把 `app.log` 写进 data root。
pub(crate) fn bootstrap() -> Bootstrap {
    if let Some(cached) = DATA_ROOT.get() {
        return Bootstrap {
            root: cached.clone(),
            ..Bootstrap::default()
        };
    }

    let env_value = std::env::var_os(DATA_DIR_ENV).filter(|value| !value.is_empty());
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let legacy = legacy_appdata_dir();

    let resolved = resolve_and_prepare(
        env_value.as_deref(),
        exe_dir.as_deref(),
        legacy.as_deref(),
        &dir_is_writable,
    );

    if let Some(root) = &resolved.root {
        // 写回环境变量：`mineradio-server` 与其它子进程/后续调用都从它拿根，
        // 不必再靠 exe 位置猜一遍（猜错就会和桌面壳分成两套数据）。
        std::env::set_var(DATA_DIR_ENV, root);
    }
    let _ = DATA_ROOT.set(resolved.root.clone());
    Bootstrap {
        root: resolved.root,
        migrated: resolved.migrated,
        warnings: resolved.warnings,
    }
}

/// 已缓存的 data root；第一次调用会触发 [`bootstrap`]。
pub(crate) fn resolve_data_root() -> Option<PathBuf> {
    DATA_ROOT.get().cloned().unwrap_or_else(|| bootstrap().root)
}

/// 旧版 `%APPDATA%\Mineradio`（迁移来源；也可能作为不可写时的回退目标）。
pub(crate) fn legacy_appdata_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .filter(|value| !value.is_empty())
        .map(|base| PathBuf::from(base).join(LEGACY_DIR_NAME))
}

/// 主窗口 WebView2 profile。
pub(crate) fn main_webview_dir(root: &Path) -> PathBuf {
    root.join(WEBVIEW_DIR).join(MAIN_WEBVIEW_DIR)
}

/// 登录窗口 WebView2 profile 的父目录。
pub(crate) fn login_webview_dir(root: &Path) -> PathBuf {
    root.join(WEBVIEW_DIR).join(LOGIN_WEBVIEW_DIR)
}

/// 汽水扫码登录窗口的 WebView2 profile（目录名被 `QishuiAuthHost::clear_storage` 校验）。
pub(crate) fn qishui_webview_dir(root: &Path) -> PathBuf {
    root.join(WEBVIEW_DIR).join("qishui-auth-v6")
}

#[derive(Debug)]
struct Resolved {
    root: Option<PathBuf>,
    migrated: bool,
    warnings: Vec<String>,
}

/// 纯逻辑版解析（可单测）：`writable` 注入「目录是否可建可写」，避免真去动 ACL。
fn resolve_and_prepare(
    env_value: Option<&OsStr>,
    exe_dir: Option<&Path>,
    legacy: Option<&Path>,
    writable: &dyn Fn(&Path) -> bool,
) -> Resolved {
    let mut warnings = Vec::new();
    let mut attempted: Vec<PathBuf> = Vec::new();

    // 候选顺序：显式 env > 安装目录\data > %APPDATA%\Mineradio（仅当没设 env 时兜底）。
    let mut candidates: Vec<(PathBuf, bool)> = Vec::new();
    if let Some(value) = env_value {
        let path = PathBuf::from(value);
        let path = if path.is_absolute() {
            path
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&path))
                .unwrap_or(path)
        };
        candidates.push((path, false));
    } else {
        if let Some(exe) = exe_dir {
            candidates.push((exe.join(DATA_DIR_NAME), false));
        }
        if let Some(legacy) = legacy {
            candidates.push((legacy.to_path_buf(), true));
        }
    }

    let mut chosen: Option<(PathBuf, bool)> = None;
    for (dir, is_fallback) in candidates {
        attempted.push(dir.clone());
        if writable(&dir) {
            chosen = Some((dir, is_fallback));
            break;
        }
        warnings.push(format!("数据目录不可写：{}", dir.display()));
    }

    let Some((root, is_fallback)) = chosen else {
        let message = if attempted.is_empty() {
            "找不到可用的数据目录：既没有 MINERADIO_DATA_DIR，也没有可用的 exe 目录或 %APPDATA%"
                .to_string()
        } else {
            format!(
                "找不到可用的数据目录：{} 都不可写",
                attempted
                    .iter()
                    .map(|dir| dir.display().to_string())
                    .collect::<Vec<_>>()
                    .join("、")
            )
        };
        warnings.push(message);
        return Resolved {
            root: None,
            migrated: false,
            warnings,
        };
    };

    let migration_source = if is_fallback { None } else { legacy };
    let outcome = prepare_layout(&root, migration_source);
    warnings.extend(outcome.warnings);
    Resolved {
        root: Some(root),
        migrated: outcome.migrated,
        warnings,
    }
}

/// 建布局 + （首次）迁移。可重复调用，迁移只跑一次。
pub(crate) fn prepare_layout(root: &Path, legacy: Option<&Path>) -> PrepareOutcome {
    let profile = legacy_webview_profile();
    prepare_layout_with(root, legacy, profile.as_deref())
}

/// 旧主窗 WebView2 profile：`%LOCALAPPDATA%\com.shaozhige.mineradio.dev\EBWebView`。
fn legacy_webview_profile() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty())?;
    let profile = PathBuf::from(local)
        .join("com.shaozhige.mineradio.dev")
        .join("EBWebView");
    profile.is_dir().then_some(profile)
}

/// [`prepare_layout`] 的内部实现；`webview_profile` 由外部传入，测试可关掉（不碰真实机器）。
fn prepare_layout_with(
    root: &Path,
    legacy: Option<&Path>,
    webview_profile: Option<&Path>,
) -> PrepareOutcome {
    let mut warnings = Vec::new();
    let mut dirs = vec![
        root.to_path_buf(),
        root.join(WEBVIEW_DIR),
        main_webview_dir(root),
        login_webview_dir(root),
        root.join("cache"),
        root.join("userdata").join("cache"),
    ];
    dirs.dedup();
    for dir in dirs {
        if let Err(error) = fs::create_dir_all(&dir) {
            warnings.push(format!("创建目录失败（{}）：{error}", dir.display()));
        }
    }

    let marker = root.join(LAYOUT_MARKER);
    let mut migrated = false;
    if !marker.is_file() {
        migrated = migrate_from_legacy(root, legacy, webview_profile, &mut warnings);
        if let Err(error) = fs::write(&marker, b"layout-v1\n") {
            warnings.push(format!(
                "写布局 marker 失败（{}）：{error}",
                marker.display()
            ));
        }
    }

    // 归属 marker 每次补齐（卸载时若保留 data，重装靠它认领安装目录）。
    let owner = root.join(OWNER_MARKER);
    if !owner.is_file() {
        let body = format!(
            "Mineradio data root\r\nlayout={}\r\n",
            env!("MINERADIO_APP_VERSION")
        );
        if let Err(error) = fs::write(&owner, body) {
            warnings.push(format!(
                "写数据归属 marker 失败（{}）：{error}",
                owner.display()
            ));
        }
    }

    PrepareOutcome { migrated, warnings }
}

/// [`prepare_layout`] 的返回值。
#[derive(Debug, Default)]
pub(crate) struct PrepareOutcome {
    pub migrated: bool,
    pub warnings: Vec<String>,
}

/// 目录能否创建并写入（探针文件写完即删）。
fn dir_is_writable(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(
        ".mineradio-write-probe-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|span| span.as_nanos())
            .unwrap_or(0)
    ));
    match fs::write(&probe, b"") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 旧目录里这些顶层子目录不搬：
///
/// - `cache*` / `lyric-cache`：缓存可以在新位置重建，搬过来又大又没意义；
///   旧 `cache-settings.json` 里的 `rootPath` 会被 [`rewrite_cache_settings`] 改指新位置。
/// - WebView2 / Electron profile（`qishui-auth-v6`、`login-window-*`、`EBWebView` 等）：
///   登录态主要由 `.cookie` 等凭据文件保证，旧 profile 的缓存搬了容易出问题。
/// - 旧 Electron 版写在 `%APPDATA%\Mineradio` 里的整套 Chromium profile 目录
///   （`Cache`、`Code Cache`、`Network`、`Local Storage`、`Partitions` 等）：新版本
///   不用这些目录，搬过来只是几百 MB 垃圾。例外是 `apple-music-companion`，
///   它的 WebView2 profile 仍被 Apple Music 伴生进程使用，会单独搬（见
///   [`migrate_from_legacy`]）。
fn skip_legacy_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("login-window") || lower.starts_with("dawn") {
        return true;
    }
    matches!(
        lower.as_str(),
        "cache"
            | "lyric-cache"
            | "qishui-auth-v6"
            | "ebwebview"
            | "crashpad"
            | "gpucache"
            | "shadercache"
            | "graphitedawncache"
            | "code cache"
            | "component_crx_cache"
            | "extensions_crx_cache"
            | "dips"
            | "network"
            | "partitions"
            | "local storage"
            | "session storage"
            | "shared dictionary"
            | "sharedstorage"
            | "dictionaries"
            | "blob_storage"
            | "service worker"
    )
}

/// 旧 Electron profile 的杂项文件：复制进 data 根只会碍事（新版本不读它们）。
fn skip_legacy_file(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "local state" | "preferences" | "dips" | "renderer.log" | "sharedstorage" | "app.log.1"
    )
}

/// 把旧 `%APPDATA%\Mineradio` 搬进新 data root。返回是否真的复制了东西。
///
/// 幂等：目标已存在就跳过（不覆盖）；任何单个文件失败只记 warning。
fn migrate_from_legacy(
    root: &Path,
    legacy: Option<&Path>,
    webview_profile: Option<&Path>,
    warnings: &mut Vec<String>,
) -> bool {
    let Some(legacy) = legacy else {
        return false;
    };
    if !legacy.is_dir() {
        return false;
    }
    if same_path(legacy, root) {
        // 回退到旧目录本身就是 data root：已经在位，不需要搬。
        return false;
    }

    let mut copied_any = false;

    // 1) 普通文件与目录（跳过缓存/WebView2 profile）。
    match fs::read_dir(legacy) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_text = name.to_string_lossy();
                let from = entry.path();
                let to = root.join(&name);
                let Ok(metadata) = entry.metadata() else {
                    warnings.push(format!("读取旧数据失败（{}）", from.display()));
                    continue;
                };
                if metadata.is_dir() {
                    // Apple Music 伴生进程的 WebView2 profile：新版本仍用
                    // `<data>/apple-music-companion`，缓存排掉后搬一份（登录态在里面）。
                    if name_text.eq_ignore_ascii_case("apple-music-companion") {
                        if !dir_has_entries(&to) {
                            copied_any |= copy_webview_profile(&from, &to, warnings);
                            // 旧进程可能留着锁文件，搬过去只会误导伴生进程。
                            let _ = fs::remove_file(to.join("native.lock"));
                        }
                        continue;
                    }
                    if skip_legacy_dir(&name_text) {
                        continue;
                    }
                    copied_any |= copy_tree(&from, &to, warnings);
                } else if metadata.is_file() {
                    if skip_legacy_file(&name_text) {
                        continue;
                    }
                    copied_any |= copy_file(&from, &to, warnings);
                }
            }
        }
        Err(error) => warnings.push(format!(
            "读取旧数据目录失败（{}）：{error}",
            legacy.display()
        )),
    }

    // 2) 旧版写在**安装目录根**的几个文件：安装语言标记，以及 Spotify / 汽水的
    //    凭据/会话卡（旧 `spotify_root`、`locate_qishui_config` 都取 `public/` 的上一级，
    //    装好之后就是安装目录）。不迁的话这些登录态会丢。
    if let Some(install_root) = root.parent() {
        let old = install_root.join("userdata").join(".installer-language");
        if old.is_file() {
            copied_any |= copy_file(&old, &root.join(".installer-language"), warnings);
        }
        for name in [
            ".spotify-credentials.json",
            ".spotify-token.json",
            ".qishui-qr-login.json",
        ] {
            let old = install_root.join(name);
            if old.is_file() {
                copied_any |= copy_file(&old, &root.join(name), warnings);
            }
        }
    }

    // 3) 旧 WebView2 主 profile（`%LOCALAPPDATA%\com.shaozhige.mineradio.dev\EBWebView`）。
    if !dir_has_entries(&main_webview_dir(root)) {
        if let Some(old_profile) = webview_profile {
            copied_any |= copy_webview_profile(old_profile, &main_webview_dir(root), warnings);
        }
    }

    // 4) 旧缓存根在 C:；新版本会按 cache-settings.json 往根下写，必须把 rootPath 改到 data。
    rewrite_cache_settings(root, legacy, warnings);

    copied_any
}

/// 把缓存设置里的 `rootPath` 从旧位置改指 `<data>\cache`（只改「指向旧目录」的那种）。
fn rewrite_cache_settings(root: &Path, legacy: &Path, warnings: &mut Vec<String>) {
    let file = root.join("cache-settings.json");
    let Ok(text) = fs::read_to_string(&file) else {
        return;
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let Some(root_path) = value.get("rootPath").and_then(|item| item.as_str()) else {
        return;
    };
    let configured = PathBuf::from(root_path);
    if !path_is_inside(&configured, legacy) {
        return;
    }
    let new_root = root.join("cache");
    let serialized = match serde_json::to_string_pretty(&{
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "rootPath".to_string(),
                serde_json::Value::String(new_root.to_string_lossy().to_string()),
            );
        }
        value
    }) {
        Ok(text) => text,
        Err(error) => {
            warnings.push(format!("改写 cache-settings.json 失败：{error}"));
            return;
        }
    };
    if let Err(error) = fs::write(&file, serialized) {
        warnings.push(format!(
            "写 cache-settings.json 失败（{}）：{error}",
            file.display()
        ));
    }
}

/// 复制文件（目标已存在则跳过）。
fn copy_file(from: &Path, to: &Path, warnings: &mut Vec<String>) -> bool {
    if to.exists() {
        return false;
    }
    if let Some(parent) = to.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            warnings.push(format!("创建目录失败（{}）：{error}", parent.display()));
            return false;
        }
    }
    match fs::copy(from, to) {
        Ok(_) => true,
        Err(error) => {
            warnings.push(format!(
                "复制旧数据失败（{} -> {}）：{error}",
                from.display(),
                to.display()
            ));
            false
        }
    }
}

/// 递归复制目录（不覆盖已有文件，不跟符号链接）。
fn copy_tree(from: &Path, to: &Path, warnings: &mut Vec<String>) -> bool {
    let mut copied = false;
    let Ok(entries) = fs::read_dir(from) else {
        warnings.push(format!("读取旧目录失败（{}）", from.display()));
        return false;
    };
    if let Err(error) = fs::create_dir_all(to) {
        warnings.push(format!("创建目录失败（{}）：{error}", to.display()));
        return false;
    }
    for entry in entries.flatten() {
        let from_child = entry.path();
        let to_child = to.join(entry.file_name());
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            copied |= copy_tree(&from_child, &to_child, warnings);
        } else if metadata.is_file() {
            copied |= copy_file(&from_child, &to_child, warnings);
        }
    }
    copied
}

/// WebView2 profile 里不搬的缓存子目录名（任意层级）。
fn is_webview_cache_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "cache"
            | "code cache"
            | "gpucache"
            | "shadercache"
            | "graphitedawncache"
            | "dawncache"
            | "dawnwebgpucache"
            | "grshadercache"
            | "crashpad"
            | "component_crx_cache"
            | "extensions_crx_cache"
    )
}

/// 单个文件超过这个大小就放弃（profile 里的大文件基本都是缓存/日志，没必要搬）。
const WEBVIEW_COPY_MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// 复制旧 WebView2 profile（排除缓存子目录与大文件），用于尽量保留登录态。
fn copy_webview_profile(from: &Path, to: &Path, warnings: &mut Vec<String>) -> bool {
    copy_webview_tree(from, to, 0, warnings)
}

fn copy_webview_tree(from: &Path, to: &Path, depth: usize, warnings: &mut Vec<String>) -> bool {
    // 防御：WebView2 profile 目录层级不深，超过 8 层说明路径不对。
    if depth > 8 {
        return false;
    }
    let mut copied = false;
    let Ok(entries) = fs::read_dir(from) else {
        warnings.push(format!(
            "读取旧 WebView2 profile 失败（{}）",
            from.display()
        ));
        return false;
    };
    if let Err(error) = fs::create_dir_all(to) {
        warnings.push(format!("创建目录失败（{}）：{error}", to.display()));
        return false;
    }
    for entry in entries.flatten() {
        let from_child = entry.path();
        let to_child = to.join(entry.file_name());
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            if is_webview_cache_dir(&entry.file_name().to_string_lossy()) {
                continue;
            }
            copied |= copy_webview_tree(&from_child, &to_child, depth + 1, warnings);
        } else if metadata.is_file() {
            if metadata.len() > WEBVIEW_COPY_MAX_FILE_BYTES {
                continue;
            }
            copied |= copy_file(&from_child, &to_child, warnings);
        }
    }
    copied
}

fn dir_has_entries(dir: &Path) -> bool {
    fs::read_dir(dir)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

fn same_path(left: &Path, right: &Path) -> bool {
    let normalize = |path: &Path| {
        let text = path.to_string_lossy().to_ascii_lowercase();
        text.trim_end_matches(['\\', '/']).to_string()
    };
    normalize(left) == normalize(right)
}

/// `child` 是否在 `parent` 内（或等于）；用于判断缓存设置是否还指向旧目录。
fn path_is_inside(child: &Path, parent: &Path) -> bool {
    let child = child.to_string_lossy().to_ascii_lowercase();
    let parent = parent.to_string_lossy().to_ascii_lowercase();
    let parent = parent.trim_end_matches(['\\', '/']);
    if parent.is_empty() {
        return false;
    }
    child == parent
        || child.starts_with(&format!("{parent}\\"))
        || child.starts_with(&format!("{parent}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|span| span.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "mineradio-data-{tag}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("建临时目录");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn always_writable(_: &Path) -> bool {
        true
    }

    #[test]
    fn env_var_wins_over_install_dir() {
        let temp = TempDir::new("env");
        let env_root = temp.path().join("custom-data");
        let exe_dir = temp.path().join("app");
        let legacy = temp.path().join("legacy");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(&legacy).unwrap();

        let resolved = resolve_and_prepare(
            Some(OsStr::new(env_root.to_str().unwrap())),
            Some(&exe_dir),
            Some(&legacy),
            &always_writable,
        );

        assert_eq!(resolved.root.as_deref(), Some(env_root.as_path()));
        assert!(env_root.join(LAYOUT_MARKER).is_file());
        assert!(env_root.join(OWNER_MARKER).is_file());
        assert!(main_webview_dir(&env_root).is_dir());
        assert!(login_webview_dir(&env_root).is_dir());
        // 安装目录下不应该出现 data/（env 优先）。
        assert!(!exe_dir.join(DATA_DIR_NAME).exists());
    }

    #[test]
    fn install_dir_unwritable_falls_back_to_appdata() {
        let temp = TempDir::new("fallback");
        let data_dir = temp.path().join("app").join(DATA_DIR_NAME);
        let legacy = temp.path().join("legacy");
        fs::create_dir_all(&legacy).unwrap();
        let only_legacy = |dir: &Path| dir == legacy;

        let resolved = resolve_and_prepare(None, data_dir.parent(), Some(&legacy), &only_legacy);

        assert_eq!(resolved.root.as_deref(), Some(legacy.as_path()));
        assert!(
            !resolved.migrated,
            "回退到旧目录本身就是 data root，不该再迁移"
        );
        assert!(
            resolved.warnings.iter().any(|line| line.contains("不可写")),
            "应记一条不可写 warning：{:?}",
            resolved.warnings
        );
        assert!(legacy.join(LAYOUT_MARKER).is_file());
    }

    #[test]
    fn migration_copies_files_and_is_idempotent() {
        let temp = TempDir::new("migrate");
        let root = temp.path().join("install").join(DATA_DIR_NAME);
        let legacy = temp.path().join("legacy");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join(".cookie"), "MUSIC_U=old").unwrap();
        fs::write(legacy.join("user-prefs.json"), r#"{"a":1}"#).unwrap();
        fs::create_dir_all(legacy.join("lyric-cache")).unwrap();
        fs::write(legacy.join("lyric-cache").join("a.json"), "{}").unwrap();

        // 关掉真实机器上的旧 WebView2 profile 迁移，保证断言只依赖本测试造的数据。
        let first = prepare_layout_with(&root, Some(&legacy), None);
        assert!(first.migrated);
        assert_eq!(
            fs::read_to_string(root.join(".cookie")).unwrap(),
            "MUSIC_U=old"
        );
        assert!(root.join("user-prefs.json").is_file());
        // 缓存目录按设计不搬。
        assert!(!root.join("lyric-cache").exists());

        // 目标已存在的内容不能被第二次迁移覆盖。
        fs::write(root.join(".cookie"), "MUSIC_U=new").unwrap();
        let second = prepare_layout_with(&root, Some(&legacy), None);
        assert!(!second.migrated, "marker 已存在，不应重复迁移");
        assert_eq!(
            fs::read_to_string(root.join(".cookie")).unwrap(),
            "MUSIC_U=new"
        );
    }

    #[test]
    fn migration_does_not_overwrite_existing_targets() {
        let temp = TempDir::new("nooverwrite");
        let root = temp.path().join("install").join(DATA_DIR_NAME);
        let legacy = temp.path().join("legacy");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&legacy).unwrap();
        fs::write(root.join(".cookie"), "existing").unwrap();
        fs::write(legacy.join(".cookie"), "legacy").unwrap();

        let outcome = prepare_layout_with(&root, Some(&legacy), None);
        assert!(!outcome.migrated, "一个文件都没复制");
        assert_eq!(
            fs::read_to_string(root.join(".cookie")).unwrap(),
            "existing"
        );
    }

    #[test]
    fn electron_profile_dirs_are_skipped_but_apple_music_profile_migrates() {
        let temp = TempDir::new("electronlayout");
        let root = temp.path().join("install").join(DATA_DIR_NAME);
        let legacy = temp.path().join("legacy");
        for dir in [
            "Code Cache/scripts",
            "Network",
            "Local Storage/leveldb",
            "login-window-qq/EBWebView",
            "qishui-auth-v6/EBWebView",
            "apple-music-companion/WebView2/Default",
            "apple-music-companion/WebView2/Cache/Cache_Data",
            "custom-sources",
        ] {
            fs::create_dir_all(legacy.join(dir)).unwrap();
        }
        fs::write(legacy.join("Code Cache/scripts/a.js"), "x").unwrap();
        fs::write(legacy.join("login-window-qq/EBWebView/Cookies"), "qq").unwrap();
        fs::write(legacy.join("qishui-auth-v6/EBWebView/Cookies"), "qishui").unwrap();
        fs::write(
            legacy.join("apple-music-companion/WebView2/Default/Cookies"),
            "am",
        )
        .unwrap();
        fs::write(
            legacy.join("apple-music-companion/WebView2/Cache/Cache_Data/d_0"),
            "cache",
        )
        .unwrap();
        fs::write(legacy.join("apple-music-companion/native.lock"), "lock").unwrap();
        fs::write(legacy.join("custom-sources/a.json"), "{}").unwrap();
        fs::write(legacy.join("Local State"), "{}").unwrap();
        fs::write(legacy.join("renderer.log"), "log").unwrap();
        fs::write(legacy.join("app.log.1"), "old log").unwrap();
        fs::write(legacy.join("app.log"), "log").unwrap();

        prepare_layout_with(&root, Some(&legacy), None);

        // 用户数据照常搬。
        assert!(root.join("custom-sources").join("a.json").is_file());
        assert!(root.join("app.log").is_file());
        // profile 杂项文件不搬。
        for file in ["Local State", "renderer.log", "app.log.1"] {
            assert!(!root.join(file).exists(), "{file} 不该被搬过来");
        }
        // Chromium / Electron profile 垃圾不搬。
        for dir in [
            "Code Cache",
            "Network",
            "Local Storage",
            "login-window-qq",
            "qishui-auth-v6",
        ] {
            assert!(!root.join(dir).exists(), "{dir} 不该被搬过来");
        }
        // Apple Music 伴生 profile 搬，但排掉缓存与锁文件。
        assert!(root
            .join("apple-music-companion")
            .join("WebView2")
            .join("Default")
            .join("Cookies")
            .is_file());
        assert!(!root
            .join("apple-music-companion")
            .join("WebView2")
            .join("Cache")
            .exists());
        assert!(!root
            .join("apple-music-companion")
            .join("native.lock")
            .exists());
    }

    #[test]
    fn install_root_credentials_are_migrated() {
        let temp = TempDir::new("installcreds");
        let install = temp.path().join("install");
        let root = install.join(DATA_DIR_NAME);
        let legacy = temp.path().join("legacy");
        fs::create_dir_all(&legacy).unwrap();
        fs::create_dir_all(install.join("userdata")).unwrap();
        fs::write(install.join(".spotify-token.json"), "{\"t\":1}").unwrap();
        fs::write(install.join(".qishui-qr-login.json"), "{\"q\":1}").unwrap();
        fs::write(
            install.join("userdata").join(".installer-language"),
            "zh-CN",
        )
        .unwrap();

        let outcome = prepare_layout_with(&root, Some(&legacy), None);

        assert!(outcome.migrated);
        assert_eq!(
            fs::read_to_string(root.join(".spotify-token.json")).unwrap(),
            "{\"t\":1}"
        );
        assert_eq!(
            fs::read_to_string(root.join(".qishui-qr-login.json")).unwrap(),
            "{\"q\":1}"
        );
        assert_eq!(
            fs::read_to_string(root.join(".installer-language")).unwrap(),
            "zh-CN"
        );
    }

    #[test]
    fn webview_profile_migration_excludes_caches() {
        let temp = TempDir::new("webview");
        let root = temp.path().join("install").join(DATA_DIR_NAME);
        let profile = temp.path().join("legacy-profile");
        fs::create_dir_all(profile.join("Cache").join("Cache_Data")).unwrap();
        fs::write(
            profile.join("Cache").join("Cache_Data").join("d_0"),
            "cache",
        )
        .unwrap();
        fs::create_dir_all(profile.join("Local Storage").join("leveldb")).unwrap();
        fs::write(
            profile
                .join("Local Storage")
                .join("leveldb")
                .join("000003.log"),
            "ls",
        )
        .unwrap();
        fs::write(profile.join("Cookies"), "sqlite").unwrap();

        let mut warnings = Vec::new();
        let copied = copy_webview_profile(&profile, &main_webview_dir(&root), &mut warnings);

        assert!(copied);
        assert!(main_webview_dir(&root).join("Cookies").is_file());
        assert!(main_webview_dir(&root)
            .join("Local Storage")
            .join("leveldb")
            .join("000003.log")
            .is_file());
        assert!(!main_webview_dir(&root).join("Cache").exists());
        assert!(warnings.is_empty(), "正常复制不该有 warning：{warnings:?}");
    }

    #[test]
    fn cache_settings_root_path_is_rewritten_to_data() {
        let temp = TempDir::new("cachesettings");
        let root = temp.path().join("install").join(DATA_DIR_NAME);
        let legacy = temp.path().join("legacy");
        fs::create_dir_all(&legacy).unwrap();
        let legacy_cache = legacy.join("cache");
        fs::create_dir_all(&legacy_cache).unwrap();
        fs::write(
            legacy.join("cache-settings.json"),
            serde_json::json!({
                "version": 1,
                "rootPath": legacy_cache.to_string_lossy(),
                "maxBytes": 1024,
            })
            .to_string(),
        )
        .unwrap();

        prepare_layout_with(&root, Some(&legacy), None);

        let text = fs::read_to_string(root.join("cache-settings.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let root_path = parsed.get("rootPath").and_then(|v| v.as_str()).unwrap();
        assert_eq!(Path::new(root_path), root.join("cache"));
        // 用户自定义的其它字段保持原样。
        assert_eq!(parsed.get("maxBytes").and_then(|v| v.as_u64()), Some(1024));
    }

    #[test]
    fn custom_cache_root_outside_legacy_is_kept() {
        let temp = TempDir::new("customcache");
        let root = temp.path().join("install").join(DATA_DIR_NAME);
        let legacy = temp.path().join("legacy");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(
            legacy.join("cache-settings.json"),
            serde_json::json!({ "version": 1, "rootPath": "D:\\MyCache" }).to_string(),
        )
        .unwrap();

        prepare_layout_with(&root, Some(&legacy), None);

        let text = fs::read_to_string(root.join("cache-settings.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            parsed.get("rootPath").and_then(|v| v.as_str()),
            Some("D:\\MyCache")
        );
    }

    #[test]
    fn all_candidates_unwritable_reports_warning() {
        let temp = TempDir::new("nowritable");
        let data_dir = temp.path().join("app").join(DATA_DIR_NAME);
        let legacy = temp.path().join("legacy");

        let resolved = resolve_and_prepare(None, data_dir.parent(), Some(&legacy), &|_| false);

        assert!(resolved.root.is_none());
        assert!(!resolved.warnings.is_empty());
    }
}
