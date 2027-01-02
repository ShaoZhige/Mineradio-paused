//! 桥接脚本的拼装：`shim.js` 是 `window.desktopWindow` 的基础实现（未接的方法返回
//! `NOT_IMPLEMENTED`），`commands.js` 与 `commands_p3_*` 是手写补丁，拼在后面把已实现的
//! 方法接到真通道。

use std::sync::OnceLock;

/// 基础桥：116 个顶层键、130 个桥项，未接的一律返回 `NOT_IMPLEMENTED`。
pub const SHIM_JS: &str = include_str!("shim.js");

/// 手写补丁：覆写已注册 `#[tauri::command]` 的那几条（窗口控制 + 登录彩蛋门）+ 拖拽区标记。
pub const COMMANDS_JS: &str = include_str!("commands.js");

/// P3 三批桥项的补丁：系统/缓存/内存、窗口与桌面歌词、文件与本地曲库。
pub const COMMANDS_P3_SYSTEM_JS: &str = include_str!("commands_p3_system.js");
pub const COMMANDS_P3_WINDOW_JS: &str = include_str!("commands_p3_window.js");
pub const COMMANDS_P3_FILES_JS: &str = include_str!("commands_p3_files.js");
/// P2-1 本地歌单（M3U/M3U8/PLS 导入、队列导出 M3U）：只新增 importLocalPlaylistFiles /
/// exportLocalQueueAsM3u 两个桥项，不覆写既有方法；排在 files 之后即可。
pub const COMMANDS_P3_PLAYLISTS_JS: &str = include_str!("commands_p3_playlists.js");
pub const COMMANDS_P3_HALO_JS: &str = include_str!("commands_p3_halo.js");
pub const COMMANDS_P3_WPE_JS: &str = include_str!("commands_p3_wpe.js");
pub const COMMANDS_P3_MISC_JS: &str = include_str!("commands_p3_misc.js");
// 自定义音源必须排在 files 之后：它覆写 importLocalMusicFiles（拖放路径 → 文件导入）。
pub const COMMANDS_P3_CUSTOM_SOURCE_JS: &str = include_str!("commands_p3_custom_source.js");
// 整桌模式：覆写 setWallpaperMode/setDesktopIconsVisible/updateDesktopIconShields 等，
// 必须排在 wpe/misc 之后，避免被它们的降级实现盖回去。
pub const COMMANDS_P3_DESKTOP_JS: &str = include_str!("commands_p3_desktop.js");
/// 桌面悬浮窗（P2-2）：主窗侧开关/状态推送/事件轮询 + 悬浮窗页的 window.desktopWindow 方法。
pub const COMMANDS_P3_MUSIC_WIDGET_JS: &str = include_str!("commands_p3_music_widget.js");
/// WPE 燃烧过渡（P3-2）：主窗侧 wpeBurnPrepare/wpeBurnReveal/wpeBurnCancel/wpeBurnStatus 四个桥接方法。
/// 覆盖页 /wpe-burn.html 自己在脚本里跳过，不依赖这份补丁。
pub const COMMANDS_P3_WPE_BURN_JS: &str = include_str!("commands_p3_wpe_burn.js");
/// 系统媒体键开关（SMTC）+ 任务栏缩略图按钮（P3-3）：configureMediaKeys /
/// setThumbarPlaying / mediaKeysStatus 三个桥接方法；按钮点击复用 `mineradio-global-hotkey` 事件。
pub const COMMANDS_P3_MEDIA_KEYS_JS: &str = include_str!("commands_p3_media_keys.js");

const PORT_TOKEN: &str = "__MINERADIO_PORT__";
const RELEASE_TOKEN: &str = "__MINERADIO_SYSTEM_RELEASE__";
/// 本地服务 `/api` 写路径会话头（`x-mineradio-session`）的值，见 `shim.js` 顶部说明。
const SESSION_TOKEN_TOKEN: &str = "__MINERADIO_SESSION_TOKEN__";

/// 组合根（main.rs）起完本地服务后存一份会话 token，覆盖层窗口（桌面歌词/悬浮窗）
/// 生成 shim 时从这里取 —— 它们拿不到 `ServerHandle`。
static SESSION_TOKEN: OnceLock<String> = OnceLock::new();

pub(crate) fn store_session_token(token: &str) {
    let _ = SESSION_TOKEN.set(token.to_string());
}

pub(crate) fn session_token() -> &'static str {
    // 没存（单测/极早期）：shim 里写空串，页面读到的 token 为空，写请求会被 403，
    // 与"服务还没起来"的表现一致。
    SESSION_TOKEN.get().map(String::as_str).unwrap_or("")
}

/// 把占位符换成真实值，再拼上手写补丁。`system_release` 由 `sysinfo::system_release()` 提供。
pub fn shim_for(port: u16, system_release: &str, session_token: &str) -> String {
    let header = SHIM_JS
        .replace(PORT_TOKEN, &port.to_string())
        .replace(RELEASE_TOKEN, &js_escape(system_release))
        .replace(SESSION_TOKEN_TOKEN, &js_escape(session_token));
    debug_assert!(
        !header.contains(PORT_TOKEN)
            && !header.contains(RELEASE_TOKEN)
            && !header.contains(SESSION_TOKEN_TOKEN),
        "shim 里还有没替换掉的占位符" // 不能检查 "__MINERADIO_" 前缀：注入后的运行时全局名
                                      // `window.__MINERADIO_SESSION__` 本身就带这个前缀。
    );
    // 补丁必须排在后面：它覆写的是上一段刚定义的 `window.desktopWindow` 上的方法。
    format!(
        "{header}\n{COMMANDS_JS}\n{COMMANDS_P3_SYSTEM_JS}\n{COMMANDS_P3_WINDOW_JS}\n{COMMANDS_P3_FILES_JS}
{COMMANDS_P3_PLAYLISTS_JS}
{COMMANDS_P3_HALO_JS}
{COMMANDS_P3_WPE_JS}
{COMMANDS_P3_MISC_JS}
{COMMANDS_P3_CUSTOM_SOURCE_JS}
{COMMANDS_P3_DESKTOP_JS}
{COMMANDS_P3_MUSIC_WIDGET_JS}
{COMMANDS_P3_WPE_BURN_JS}
{COMMANDS_P3_MEDIA_KEYS_JS}"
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
        let shim = shim_for(18765, "10.0.19045", "session-tok");
        assert!(!shim.contains(PORT_TOKEN));
        assert!(!shim.contains(RELEASE_TOKEN));
        assert!(!shim.contains(SESSION_TOKEN_TOKEN));
        assert!(shim.contains("var PORT = 18765;"), "端口没写进去");
        assert!(shim.contains("\"10.0.19045\""), "版本号没写进去");
        // 会话 token 写在提前 return 之前，重载后也必须更新。
        let write_at = shim
            .find("window.__MINERADIO_SESSION__")
            .expect("shim 没写会话 token");
        let early_return_at = shim.find("if (window.desktopWindow) return;").unwrap();
        assert!(write_at < early_return_at, "token 必须写在提前 return 之前");
        assert!(
            shim.contains("window.__MINERADIO_SESSION__ = \"session-tok\""),
            "token 没替换进模板"
        );
    }

    #[test]
    fn shim_declares_every_top_level_method() {
        // 关键回归点：shim 漏一个方法不会报错，只会让前端静默变成 undefined。
        // 这里锁住几个"入口级"方法，其余数量由 npm run shim:check 对契约兜底。
        let shim = shim_for(1, "10.0.0.1", "session-tok");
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
        let shim = shim_for(1, "10.0.0.1", "session-tok");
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
            "import_local_playlist_files",
            "export_local_queue_as_m3u",
        ] {
            assert!(shim.contains(command), "补丁缺少命令 {command}");
        }
    }

    #[test]
    fn escapes_quotes_in_release_string() {
        assert_eq!(js_escape("a\"b"), "a\\\"b");
        assert_eq!(js_escape("10.0.1"), "10.0.1");
    }

    #[test]
    fn media_keys_patch_is_wired_to_registered_commands() {
        let shim = shim_for(1, "10.0.0.1", "session-tok");
        for required in [
            "api.configureMediaKeys = function",
            "api.setThumbarPlaying = function",
            "api.mediaKeysStatus = function",
            "'p3_media_keys_configure'",
            "'p3_media_keys_set_thumbar_playing'",
            "'p3_media_keys_status'",
        ] {
            assert!(shim.contains(required), "媒体键补丁缺少 {required}");
        }
        // 必须拼在 wpe_burn 补丁之后（最后一个补丁），不能影响前面的覆写顺序。
        let media_at = shim
            .find("api.configureMediaKeys = function")
            .expect("媒体键补丁没拼上");
        let burn_at = shim.find("wpeBurnPrepare").expect("wpe_burn 补丁没拼上");
        assert!(media_at > burn_at, "媒体键补丁应排在 wpe_burn 之后");
    }
}
