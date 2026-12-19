//! 关闭行为 / 语言 / 安装器语言 / 更新页 / 重启（P3 第二批）。
//!
//! Electron 侧对应 `desktop/main.js` 的
//! `desktop-window-get/set-close-behavior`、`mineradio-set-locale`、
//! `mineradio-installer-language`、`mineradio-open-update-page`、
//! `mineradio-restart-app`，覆写在 `bridge/commands.js`。

use std::path::Path;

use serde_json::Value;

/// 界面语言白名单，顺序与 `desktop/main.js:3366` 的 `SUPPORTED_LOCALES` 一致。
pub const SUPPORTED_LOCALES: [&str; 7] = [
    "zh_cn", "zh_tw", "zh_hk", "en_us", "es_es", "ja_jp", "ru_ru",
];
pub const FALLBACK_LOCALE: &str = "zh_cn";
pub const INSTALLER_LANGUAGE_FILE: &str = ".installer-language";

/// 关闭按钮行为：`exit` 直接退出，`tray` 收进托盘。
///
/// 默认 `exit`；用户可在设置里选 `tray`（托盘由 `p3::misc` 提供，可在托盘唤回）。
fn close_behavior_state() -> &'static std::sync::Mutex<&'static str> {
    static STATE: std::sync::OnceLock<std::sync::Mutex<&'static str>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| std::sync::Mutex::new("exit"))
}

/// JS 的 `undefined` 与 `null` 在这里都折成 `null`：两端对「没有值」的语义一致。
fn null_if_missing(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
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
    match crate::storage::data_root() {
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
