//! 少数几条真正接进 Rust 的桥接命令（P3 起点）。
//!
//! `bridge/shim.js` 里 116 个方法原先全是 `NOT_IMPLEMENTED` 占位。这里只挑出
//! **没有它就拿不到可用窗口**的那几条先接上：
//!
//! - 窗口：`decorations(false)` 之后系统标题栏没了，最小化 / 全屏 / 关闭只剩前端
//!   自绘的三个按钮，它们调的就是这三条命令。
//! - 登录彩蛋：账号登录的前置门，状态住在 `userdata/login-easter-egg.dev.json`
//!   （**开发期专用文件**，理由见 `LOGIN_EASTER_EGG_DEV_STATE_FILE` 的注释），
//!   判断逻辑在 `mineradio_core::login_easter_egg`。
//!
//! 接法（前端）在 `bridge/commands.js`：它把 `window.desktopWindow` 上对应的方法
//! 覆写成 `__TAURI_INTERNALS__.invoke`。shim 本身仍由 `gen-shim.js` 生成，不手改。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use mineradio_core::login_easter_egg as gate;

/// 毫秒时间戳，与 JS 的 `Date.now()` 同一个基准。
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_millis() as i64)
        .unwrap_or(0)
}

/// 彩蛋状态文件的绝对路径。
///
/// 放在 data 根（`<安装目录>\data`，不可写时回退 `%APPDATA%\Mineradio`）下，文件名沿用
/// Electron 时代的 `login-easter-egg.json`；旧版 `%APPDATA%\Mineradio` 里的同名文件会在
/// 首次启动时被迁移进来，所以升级不会让人重新解一遍锁。
pub fn easter_egg_state_file() -> Option<PathBuf> {
    crate::locate_user_data_dir().map(|dir| dir.join(gate::LOGIN_EASTER_EGG_DEV_STATE_FILE))
}

fn read_state_text(file: &Path) -> Option<String> {
    std::fs::read_to_string(file).ok()
}

/// `writeJsonAtomic`：先写临时文件再 rename，断电不会留下半个 JSON。
fn write_state_atomic(file: &Path, state: &Map<String, Value>) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let body = serde_json::to_string_pretty(state).map_err(std::io::Error::other)?;
    let mut temp = file.as_os_str().to_os_string();
    temp.push(format!(".{}.{}.tmp", std::process::id(), now_ms()));
    let temp = PathBuf::from(temp);
    std::fs::write(&temp, body)?;
    std::fs::rename(&temp, file)
}

fn write_failure(error: std::io::Error) -> Value {
    let mut out = Map::new();
    out.insert("ok".to_string(), Value::Bool(false));
    out.insert("unlocked".to_string(), Value::Bool(false));
    out.insert(
        "error".to_string(),
        Value::String("LOGIN_EASTER_EGG_STATE_WRITE_FAILED".to_string()),
    );
    out.insert("message".to_string(), Value::String(error.to_string()));
    Value::Object(out)
}

/// 启动时做一次「轻量初始化」：文件不存在、版本对不上、或上次初始化没写完，
/// 就补一份可解锁的基线。
///
/// **刻意不删任何凭据文件。** JS 版 `initialize()` 会在这个位置把 `.cookie`、
/// `.spotify-token.json` 等一并清掉；这些凭据现在住在安装目录的 `data/` 里，是用户
/// 唯一的登录态，让开发版动手删生产凭据是红线。少清一次凭据的代价是
/// 「解锁动作本身不再具有清空登录态的效果」，这个偏差记在 `docs/STATUS.md`。
///
/// 已经 `unlocked: true` 且版本匹配的文件一律不动 —— 用户在正式版里解过锁，
/// 换到这边不该被要求再解一遍。
pub fn initialize_easter_egg_state() {
    let Some(file) = easter_egg_state_file() else {
        return;
    };
    let text = read_state_text(&file);
    let state = gate::read_state(text.as_deref());
    let version = gate::LOGIN_EASTER_EGG_GATE_VERSION;
    let gate_matches = state.get("gateVersion") == Some(&Value::String(version.to_string()));
    let reset_complete = state.get("resetComplete") == Some(&Value::Bool(true));
    if gate_matches && reset_complete {
        return;
    }
    let fresh = gate::reset_for_replay_state(version, now_ms());
    if let Err(error) = write_state_atomic(&file, &fresh) {
        eprintln!(
            "[mineradio] 彩蛋状态初始化失败（{}）：{error}",
            file.display()
        );
    }
}

// ---------------------------------------------------------------- 登录彩蛋门

#[tauri::command]
pub fn login_easter_egg_status() -> Value {
    let Some(file) = easter_egg_state_file() else {
        return gate::public_status(&Map::new(), gate::LOGIN_EASTER_EGG_GATE_VERSION);
    };
    let text = read_state_text(&file);
    let state = gate::read_state(text.as_deref());
    gate::public_status(&state, gate::LOGIN_EASTER_EGG_GATE_VERSION)
}

#[tauri::command]
pub fn login_easter_egg_unlock(value: String) -> Value {
    let Some(file) = easter_egg_state_file() else {
        return Value::Object({
            let mut out = Map::new();
            out.insert("ok".to_string(), Value::Bool(false));
            out.insert("unlocked".to_string(), Value::Bool(false));
            out.insert(
                "error".to_string(),
                Value::String("LOGIN_EASTER_EGG_STATE_WRITE_FAILED".to_string()),
            );
            out.insert(
                "message".to_string(),
                Value::String("找不到可写的数据目录（安装目录 data/），状态无处可写".to_string()),
            );
            out
        });
    };
    let text = read_state_text(&file);
    let version = gate::LOGIN_EASTER_EGG_GATE_VERSION;
    let patch = match gate::plan_unlock(text.as_deref(), &value, version, now_ms()) {
        Ok(patch) => patch,
        Err(reply) => return reply,
    };
    let state = gate::read_state(text.as_deref());
    let merged = gate::merge_state(&state, &patch);
    if let Err(error) = write_state_atomic(&file, &merged) {
        return write_failure(error);
    }
    gate::public_status(&merged, version)
}

/// 重放重置：把解锁标记清掉，让前端可以再看一遍动画。
///
/// 与 JS 版的差别同 [`initialize_easter_egg_state`]：不清凭据文件。
#[tauri::command]
pub fn login_easter_egg_reset() -> Value {
    let Some(file) = easter_egg_state_file() else {
        return gate::reset_for_replay_result(gate::LOGIN_EASTER_EGG_GATE_VERSION);
    };
    let version = gate::LOGIN_EASTER_EGG_GATE_VERSION;
    let state = gate::reset_for_replay_state(version, now_ms());
    if let Err(error) = write_state_atomic(&file, &state) {
        return write_failure(error);
    }
    gate::reset_for_replay_result(version)
}

// ---------------------------------------------------------------- 窗口控制

/// 最小化。Electron 的 `win.minimize()`。
#[tauri::command]
pub fn window_minimize(window: tauri::WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|error| error.to_string())
}

/// 全屏 / 退出全屏。对应前端 `data-window-action="maximize"` 按钮
/// （Electron 那边它的标题也是「全屏」，走的是 `setFullScreen`，不是最大化）。
#[tauri::command]
pub fn window_toggle_fullscreen(window: tauri::WebviewWindow) -> Result<(), String> {
    let fullscreen = window.is_fullscreen().map_err(|error| error.to_string())?;
    window
        .set_fullscreen(!fullscreen)
        .map_err(|error| error.to_string())
}

/// 关闭。Electron 版在这里还要按 `close-behavior` 决定「最小化到托盘」还是真退出；
/// Tauri 还没有托盘（P3），所以先直关。
#[tauri::command]
pub fn window_close(window: tauri::WebviewWindow) -> Result<(), String> {
    window.close().map_err(|error| error.to_string())
}

/// 当前窗口状态。字段名与 `desktop/main.js` 的 `getWindowState()` 一字不差 ——
/// 前端的 `applyState()` 直接读这些键决定 `body` 上的
/// `desktop-fullscreen` / `desktop-maximized` 两个类，而**圆角就是靠这两个类收掉的**。
///
/// 缺了这条命令时的现场：窗口真的进了全屏（内尺寸 1920×1080 == 屏幕），但页面毫不知情，
/// `body` 上没有 `desktop-fullscreen`，`#desktop-window-shell` 仍按 `inset(0 round 20px)`
/// 裁圆角 —— 四角露出窗口后面的底色。这类"全屏了但还有圆角"的问题只有状态上报能解。
///
/// 没搬过来的几项给固定值而不是省略：`applyState` 用 `Object.assign` 合并，
/// 键不在会让上一份状态残留（例如桌面壁纸模式的开/关）。
#[tauri::command]
pub fn window_get_state(window: tauri::WebviewWindow) -> Value {
    let fullscreen = window.is_fullscreen().unwrap_or(false);
    let mut out = Map::new();
    out.insert(
        "isMaximized".to_string(),
        Value::Bool(window.is_maximized().unwrap_or(false)),
    );
    out.insert("isNativeFullScreen".to_string(), Value::Bool(fullscreen));
    out.insert("isHtmlFullScreen".to_string(), Value::Bool(false));
    out.insert("isWindowFullScreen".to_string(), Value::Bool(fullscreen));
    out.insert("isFullScreen".to_string(), Value::Bool(fullscreen));
    out.insert(
        "isMinimized".to_string(),
        Value::Bool(window.is_minimized().unwrap_or(false)),
    );
    out.insert(
        "isVisible".to_string(),
        Value::Bool(window.is_visible().unwrap_or(true)),
    );
    out.insert(
        "isFocused".to_string(),
        Value::Bool(window.is_focused().unwrap_or(false)),
    );
    // 全桌面壁纸模式（P4）与图标共存都还没搬，先固定 false。
    out.insert("isDesktopEmbedded".to_string(), Value::Bool(false));
    out.insert("isDesktopInteractive".to_string(), Value::Bool(false));
    out.insert("isDesktopIconCoexisting".to_string(), Value::Bool(false));
    // 多屏判断前端只读不写，给一份单屏基线，免得 `displayBounds` 为 undefined 时算越界。
    out.insert("isPrimaryDisplay".to_string(), Value::Bool(true));
    out.insert("hasDisplayOnLeft".to_string(), Value::Bool(false));
    out.insert("hasDisplayOnRight".to_string(), Value::Bool(false));
    out.insert("displayBounds".to_string(), Value::Null);
    Value::Object(out)
}

// ---- 内置歌单库（P3：契约里 `listBuiltInPlaylists` 等 9 个方法） ----
//
// 逻辑在 `crate::playlists`，读写 data 根下的 `built-in-playlists.json`
// （旧版在 `%APPDATA%\Mineradio`，首次启动会迁移过来）。前端调用点是
// `public/js/modules/06-lyrics/00-built-in-playlists.js` 等处的
// `window.desktopWindow.*`，覆写在 `bridge/commands.js`。

/// 内置歌单库单例：第一次调用时才读盘（测试不会碰真用户目录）。
static BUILT_IN_PLAYLISTS: std::sync::OnceLock<crate::playlists::BuiltInPlaylistLibrary> =
    std::sync::OnceLock::new();

fn built_in_playlists() -> &'static crate::playlists::BuiltInPlaylistLibrary {
    BUILT_IN_PLAYLISTS.get_or_init(|| {
        crate::playlists::BuiltInPlaylistLibrary::new(
            crate::locate_user_data_dir().unwrap_or_else(std::env::temp_dir),
        )
    })
}

/// JS 的 `undefined` 与 `null` 在这里都折成 `null`：两端对「没有值」的语义一致。
fn null_if_missing(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
}

#[tauri::command]
pub fn builtin_playlists_list() -> Value {
    built_in_playlists().list_sync()
}

#[tauri::command]
pub fn builtin_playlist_page(id: Option<Value>, options: Option<Value>) -> Value {
    built_in_playlists().page(&null_if_missing(id), &null_if_missing(options))
}

#[tauri::command]
pub fn builtin_playlist_create(name: Option<Value>) -> Result<Value, String> {
    built_in_playlists().create(&null_if_missing(name))
}

#[tauri::command]
pub fn builtin_playlist_rename(id: Option<Value>, name: Option<Value>) -> Result<Value, String> {
    built_in_playlists().rename(&null_if_missing(id), &null_if_missing(name))
}

#[tauri::command]
pub fn builtin_playlist_delete(id: Option<Value>) -> Result<Value, String> {
    built_in_playlists().delete(&null_if_missing(id))
}

#[tauri::command]
pub fn builtin_playlist_add_track(
    id: Option<Value>,
    track: Option<Value>,
) -> Result<Value, String> {
    built_in_playlists().add_track(&null_if_missing(id), &null_if_missing(track))
}

#[tauri::command]
pub fn builtin_playlist_add_tracks(
    id: Option<Value>,
    tracks: Option<Value>,
) -> Result<Value, String> {
    built_in_playlists().add_tracks(&null_if_missing(id), &null_if_missing(tracks))
}

#[tauri::command]
pub fn builtin_playlist_remove_track(
    id: Option<Value>,
    index: Option<Value>,
) -> Result<Value, String> {
    built_in_playlists().remove_track(&null_if_missing(id), &null_if_missing(index))
}

#[tauri::command]
pub fn builtin_playlist_reorder_track(
    id: Option<Value>,
    from: Option<Value>,
    to: Option<Value>,
) -> Result<Value, String> {
    built_in_playlists().reorder_track(
        &null_if_missing(id),
        &null_if_missing(from),
        &null_if_missing(to),
    )
}

// ---- 关闭行为 / 语言 / 安装器语言 / 更新页 / 重启（P3 第二批） ----
//
// Electron 侧对应 `desktop/main.js` 的
// `desktop-window-get/set-close-behavior`、`mineradio-set-locale`、
// `mineradio-installer-language`、`mineradio-open-update-page`、
// `mineradio-restart-app`，覆写在 `bridge/commands.js`。

/// 界面语言白名单，顺序与 `desktop/main.js:3366` 的 `SUPPORTED_LOCALES` 一致。
pub const SUPPORTED_LOCALES: [&str; 7] = [
    "zh_cn", "zh_tw", "zh_hk", "en_us", "es_es", "ja_jp", "ru_ru",
];
pub const FALLBACK_LOCALE: &str = "zh_cn";
pub const INSTALLER_LANGUAGE_FILE: &str = ".installer-language";

/// 关闭按钮行为：`exit` 直接退出，`tray` 收进托盘。
///
/// Electron 的默认值是 `tray`（`desktop/main.js:80`），但 Tauri 版**还没有托盘**，
/// 真按 `tray` 处理只会让窗口消失后无处唤回，所以这里默认 `exit`。等 P4 把托盘
/// 接上后再改回 `tray` —— 这条偏差已记进 `docs/STATUS.md`。
fn close_behavior_state() -> &'static std::sync::Mutex<&'static str> {
    static STATE: std::sync::OnceLock<std::sync::Mutex<&'static str>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| std::sync::Mutex::new("exit"))
}

/// 与 JS 的 `normalizeCloseBehavior` 一字不差：只有恰好 `"tray"` 才是托盘，其余一律退出。
fn normalize_close_behavior(value: &Value) -> &'static str {
    if value.as_str() == Some("tray") {
        "tray"
    } else {
        "exit"
    }
}

/// 与 JS 的 `normalizeDesktopLocale` 同一套规则：先精确命中白名单，再按语言前缀回落，
/// 中文按地区分流（`zh-tw`/`zh-hant` → `zh_tw`，`zh-hk`/`zh-mo` → `zh_hk`）。
fn normalize_locale(value: &Value) -> String {
    let raw = value.as_str().unwrap_or("").trim();
    if SUPPORTED_LOCALES.contains(&raw) {
        return raw.to_string();
    }
    let lower = raw.to_lowercase();
    let base = lower.split(['-', '_']).next().unwrap_or("");
    if base == "zh" {
        let region = lower.replace('_', "-");
        let region = region.split('-').nth(1).unwrap_or("");
        return match region {
            "tw" | "hant" => "zh_tw",
            "hk" | "mo" => "zh_hk",
            _ => FALLBACK_LOCALE,
        }
        .to_string();
    }
    SUPPORTED_LOCALES
        .iter()
        .find(|code| code.to_lowercase().split(['-', '_']).next() == Some(base))
        .copied()
        .unwrap_or(FALLBACK_LOCALE)
        .to_string()
}

/// 读掉 `.installer-language` 并删文件；值不在白名单里就归空。
///
/// 目录参数只给测试用；生产路径是 data 根（安装目录 `data/`，不可写时回退
/// `%APPDATA%\Mineradio`）。安装器会同时写 data 根和 `%APPDATA%\Mineradio` 两份。
fn take_installer_language_from(dir: &Path) -> String {
    let file = dir.join(INSTALLER_LANGUAGE_FILE);
    let Ok(raw) = std::fs::read_to_string(&file) else {
        return String::new();
    };
    let _ = std::fs::remove_file(&file);
    let code = raw.lines().next().unwrap_or("").trim();
    if SUPPORTED_LOCALES.contains(&code) {
        code.to_string()
    } else {
        String::new()
    }
}

fn take_installer_language() -> String {
    match crate::locate_user_data_dir() {
        Some(dir) => take_installer_language_from(&dir),
        None => String::new(),
    }
}

/// 进程内只读一次安装器语言：Electron 用 `let installerLanguage = null` 缓存同一语义。
fn installer_language_cached() -> String {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = match cache.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(language) = guard.as_ref() {
        return language.clone();
    }
    let language = take_installer_language();
    *guard = Some(language.clone());
    language
}

/// 更新页地址只允许 `https`：Electron 用 `new URL()` + `protocol === 'https:'` 校验。
fn validate_update_url(value: &Value) -> Result<String, String> {
    let target = value.as_str().unwrap_or("").trim();
    if target.is_empty() || target.len() > 2048 {
        return Err("INVALID_UPDATE_URL".to_string());
    }
    let Some(rest) = target.strip_prefix("https://") else {
        return Err("INVALID_UPDATE_URL".to_string());
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err("INVALID_UPDATE_URL".to_string());
    }
    Ok(target.to_string())
}

#[tauri::command]
pub fn get_close_behavior() -> Value {
    let behavior = match close_behavior_state().lock() {
        Ok(guard) => *guard,
        Err(poisoned) => *poisoned.into_inner(),
    };
    serde_json::json!({ "behavior": behavior })
}

#[tauri::command]
pub fn set_close_behavior(behavior: Option<Value>) -> Value {
    let normalized = normalize_close_behavior(&null_if_missing(behavior));
    if let Ok(mut guard) = close_behavior_state().lock() {
        *guard = normalized;
    }
    serde_json::json!({ "ok": true, "behavior": normalized })
}

#[tauri::command]
pub fn set_locale(lang: Option<Value>) -> String {
    normalize_locale(&null_if_missing(lang))
}

#[tauri::command]
pub fn installer_language() -> String {
    installer_language_cached()
}

#[tauri::command]
pub fn open_update_page(url: Option<Value>) -> Value {
    match validate_update_url(&null_if_missing(url)) {
        Ok(target) => crate::spotify_login::open_external_url(target),
        Err(error) => serde_json::json!({ "ok": false, "error": error }),
    }
}

#[tauri::command]
pub fn lyric_cache_read(key: Option<Value>) -> Value {
    crate::lyric_cache::read_lyric_cache(&null_if_missing(key))
}

#[tauri::command]
pub fn lyric_cache_write(key: Option<Value>, payload: Option<Value>) -> Value {
    crate::lyric_cache::write_lyric_cache(&null_if_missing(key), &null_if_missing(payload))
}

/// 重启应用：模仿 Electron 的 `app.relaunch(); app.quit(); return {ok:true}` ——
/// 先让 invoke 的 Promise 有机会回包，再在后台线程里重启。
#[tauri::command]
pub fn restart_app(app: tauri::AppHandle) -> Value {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(60));
        app.restart();
    });
    serde_json::json!({ "ok": true })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_leaves_no_temp_behind() {
        let dir = std::env::temp_dir().join(format!(
            "mineradio-easter-egg-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let file = dir.join(gate::LOGIN_EASTER_EGG_DEV_STATE_FILE);
        let state = gate::reset_for_replay_state(gate::LOGIN_EASTER_EGG_GATE_VERSION, 1);
        write_state_atomic(&file, &state).expect("写状态");
        let text = std::fs::read_to_string(&file).expect("读回来");
        let reread = gate::read_state(Some(&text));
        assert_eq!(
            reread.get("resetComplete"),
            Some(&Value::Bool(true)),
            "写回来的状态应可解锁"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("列目录")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "临时文件没被 rename 掉");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalize_locale_matches_electron_rules() {
        for (input, expected) in [
            ("zh_cn", "zh_cn"),
            ("zh-TW", "zh_tw"),
            ("zh_Hant", "zh_tw"),
            ("zh-hk", "zh_hk"),
            ("zh-mo", "zh_hk"),
            ("zh", "zh_cn"),
            ("en-US", "en_us"),
            ("ja_JP", "ja_jp"),
            ("pt-BR", "zh_cn"),
            ("", "zh_cn"),
        ] {
            assert_eq!(
                normalize_locale(&Value::String(input.to_string())),
                expected,
                "输入 {input}"
            );
        }
        assert_eq!(normalize_locale(&Value::Null), "zh_cn");
    }

    #[test]
    fn close_behavior_normalizes_tray_and_exit() {
        assert_eq!(
            normalize_close_behavior(&Value::String("tray".to_string())),
            "tray"
        );
        assert_eq!(
            normalize_close_behavior(&Value::String("exit".to_string())),
            "exit"
        );
        assert_eq!(normalize_close_behavior(&Value::Null), "exit");

        let set = set_close_behavior(Some(Value::String("tray".to_string())));
        assert_eq!(set["behavior"], Value::String("tray".to_string()));
        assert_eq!(
            get_close_behavior()["behavior"],
            Value::String("tray".to_string())
        );
        // 复位，别让状态漏给其它测试。
        let _ = set_close_behavior(Some(Value::String("exit".to_string())));
        assert_eq!(
            get_close_behavior()["behavior"],
            Value::String("exit".to_string())
        );
    }

    #[test]
    fn installer_language_is_read_once_then_removed() {
        let dir = installer_language_test_dir();
        let file = dir.join(INSTALLER_LANGUAGE_FILE);
        std::fs::write(&file, "zh_tw\r\nignored").expect("写标记文件");
        assert_eq!(take_installer_language_from(&dir), "zh_tw");
        assert!(!file.exists(), "读完应删掉标记文件");
        assert_eq!(take_installer_language_from(&dir), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installer_language_drops_unknown_codes() {
        let dir = installer_language_test_dir();
        let file = dir.join(INSTALLER_LANGUAGE_FILE);
        std::fs::write(&file, "xx_yy\n").expect("写标记文件");
        assert_eq!(take_installer_language_from(&dir), "");
        assert!(!file.exists(), "未知语言也要删掉标记文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 同进程里并发跑的测试会共用 pid，用计数器保证目录不撞。
    fn installer_language_test_dir() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mineradio-installer-lang-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    #[test]
    fn update_url_requires_https_and_host() {
        assert_eq!(
            validate_update_url(&Value::String(
                "https://github.com/a/b/releases".to_string()
            ))
            .expect("https 地址应通过"),
            "https://github.com/a/b/releases"
        );
        assert!(validate_update_url(&Value::String("http://example.com".to_string())).is_err());
        assert!(validate_update_url(&Value::String("https://".to_string())).is_err());
        assert!(validate_update_url(&Value::String("   ".to_string())).is_err());
        assert!(validate_update_url(&Value::Null).is_err());
        let too_long = format!("https://example.com/{}", "a".repeat(2100));
        assert!(validate_update_url(&Value::String(too_long)).is_err());
    }
}
