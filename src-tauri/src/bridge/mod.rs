//! 桥接脚本的拼装：`shim.js` 是 `window.desktopWindow` 的基础实现（未接的方法返回
//! `NOT_IMPLEMENTED`），`commands.js` 与 `commands_p3_*` 是手写补丁，拼在后面把已实现的
//! 方法接到真通道。

/// 基础桥：116 个顶层键、130 个桥项，未接的一律返回 `NOT_IMPLEMENTED`。
pub const SHIM_JS: &str = include_str!("shim.js");

/// 手写补丁：覆写已注册 `#[tauri::command]` 的那几条（窗口控制 + 登录彩蛋门）+ 拖拽区标记。
pub const COMMANDS_JS: &str = include_str!("commands.js");

/// P3 三批桥项的补丁：系统/缓存/内存、窗口与桌面歌词、文件与本地曲库。
pub const COMMANDS_P3_SYSTEM_JS: &str = include_str!("commands_p3_system.js");
pub const COMMANDS_P3_WINDOW_JS: &str = include_str!("commands_p3_window.js");
pub const COMMANDS_P3_FILES_JS: &str = include_str!("commands_p3_files.js");
pub const COMMANDS_P3_HALO_JS: &str = include_str!("commands_p3_halo.js");
pub const COMMANDS_P3_WPE_JS: &str = include_str!("commands_p3_wpe.js");
pub const COMMANDS_P3_MISC_JS: &str = include_str!("commands_p3_misc.js");
// 自定义音源必须排在 files 之后：它覆写 importLocalMusicFiles（拖放路径 → 文件导入）。
pub const COMMANDS_P3_CUSTOM_SOURCE_JS: &str = include_str!("commands_p3_custom_source.js");
// 整桌模式：覆写 setWallpaperMode/setDesktopIconsVisible/updateDesktopIconShields 等，
// 必须排在 wpe/misc 之后，避免被它们的降级实现盖回去。
pub const COMMANDS_P3_DESKTOP_JS: &str = include_str!("commands_p3_desktop.js");

const PORT_TOKEN: &str = "__MINERADIO_PORT__";
const RELEASE_TOKEN: &str = "__MINERADIO_SYSTEM_RELEASE__";

/// 把占位符换成真实值，再拼上手写补丁。`system_release` 由 `sysinfo::system_release()` 提供。
pub fn shim_for(port: u16, system_release: &str) -> String {
    let header = SHIM_JS
        .replace(PORT_TOKEN, &port.to_string())
        .replace(RELEASE_TOKEN, &js_escape(system_release));
    debug_assert!(
        !header.contains("__MINERADIO_"),
        "shim 里还有没替换掉的占位符"
    );
    // 补丁必须排在后面：它覆写的是上一段刚定义的 `window.desktopWindow` 上的方法。
    format!(
        "{header}\n{COMMANDS_JS}\n{COMMANDS_P3_SYSTEM_JS}\n{COMMANDS_P3_WINDOW_JS}\n{COMMANDS_P3_FILES_JS}
{COMMANDS_P3_HALO_JS}
{COMMANDS_P3_WPE_JS}
{COMMANDS_P3_MISC_JS}
{COMMANDS_P3_CUSTOM_SOURCE_JS}
{COMMANDS_P3_DESKTOP_JS}"
    )
}

/// 版本串只会是 `10.0.19045` 这种，但仍然转义一次：它会被塞进 JS 字符串字面量。
fn js_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_every_placeholder() {
        let shim = shim_for(18765, "10.0.19045");
        assert!(!shim.contains(PORT_TOKEN));
        assert!(!shim.contains(RELEASE_TOKEN));
        assert!(shim.contains("var PORT = 18765;"), "端口没写进去");
        assert!(shim.contains("\"10.0.19045\""), "版本号没写进去");
    }

    #[test]
    fn shim_declares_every_top_level_method() {
        // 关键回归点：shim 漏一个方法不会报错，只会让前端静默变成 undefined。
        // 这里锁住几个"入口级"方法，其余数量由 npm run shim:check 对契约兜底。
        let shim = shim_for(1, "10.0.0.1");
        for required in [
            "isDesktop: true",
            "systemRelease: SYSTEM_RELEASE",
            "getState: function",
            "setLocale: function",
            "copyText: function",
            "onStateChange: function",
            "readCurrentFxAutosaveSync: function",
            "halo: {",
        ] {
            assert!(shim.contains(required), "shim 缺少 {required}");
        }
    }

    #[test]
    fn hand_written_patch_follows_the_generated_shim() {
        let shim = shim_for(1, "10.0.0.1");
        // 补丁必须在生成脚本**之后**：它覆写的是上一段定义的 desktopWindow 方法。
        let shim_at = shim
            .find("Object.defineProperty(window, 'desktopWindow'")
            .expect("生成脚本没定义 desktopWindow");
        let patch_at = shim.find("api.minimize = function").expect("补丁没拼上");
        assert!(patch_at > shim_at, "补丁跑到生成脚本前面去了");
        // 补丁只在拿到 Tauri 内部通道时才动手，浏览器预览 / 回放必须照旧看占位应答。
        assert!(shim.contains("__TAURI_INTERNALS__"));
        assert!(shim.contains("if (!api || !internals"));
        // 覆写的命令名必须和 commands.rs 里的 #[tauri::command] 对得上。
        for command in [
            "window_minimize",
            "window_toggle_fullscreen",
            "window_close",
            "window_get_state",
            "login_easter_egg_status",
            "login_easter_egg_unlock",
            "login_easter_egg_reset",
            "spotify_open_login",
            "spotify_verify_setup",
            "spotify_clear_login",
            "open_external_url",
            "builtin_playlists_list",
            "builtin_playlist_page",
            "builtin_playlist_create",
            "builtin_playlist_rename",
            "builtin_playlist_delete",
            "builtin_playlist_add_track",
            "builtin_playlist_add_tracks",
            "builtin_playlist_remove_track",
            "builtin_playlist_reorder_track",
            "get_close_behavior",
            "set_close_behavior",
            "set_locale",
            "installer_language",
            "open_update_page",
            "restart_app",
            "lyric_cache_read",
            "lyric_cache_write",
        ] {
            assert!(shim.contains(command), "补丁缺少命令 {command}");
        }
    }

    #[test]
    fn escapes_quotes_in_release_string() {
        assert_eq!(js_escape("a\"b"), "a\\\"b");
        assert_eq!(js_escape("10.0.1"), "10.0.1");
    }
}
