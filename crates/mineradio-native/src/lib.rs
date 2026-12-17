//! Mineradio 的 P4 原生层。
//!
//! 只做 Win32 的薄封装与可单测的纯逻辑，不依赖 tauri：
//!
//! - [`dwm`]：无边框窗口的 DWM 圆角 / 边框色 / live thumbnail（桌面模式、WPE 预览用）；
//! - [`hid`]：Halo PixelBar 的 HID 枚举、打开与写入（SetupAPI + HidD_*/WriteFile）。
//!
//! 约定：所有入口都接受裸 `isize` 的窗口句柄 / 设备路径，方便壳层与测试传值；
//! 失败一律返回 `Result` / `bool` 而不是 panic —— 这些调用都发生在窗口线程或后台线程，
//! 失败只应降级（例如拿不到 DWM 就回到 CSS 圆角），绝不能把应用带崩。

pub mod audio_mute;
pub mod desktop;
pub mod desktop_mode;
pub mod dwm;
pub mod hid;
pub mod spotify_probe;
pub mod wpe_capture;
pub mod wpe_surface;
pub mod wpe_user_props;

/// P3 留下的所有 Win32 调用都走「失败降级」语义；这里给一个统一的日志前缀，
/// 壳层可以按前缀过滤（P4 的原生层日志统一打印到 stderr，不污染 JSON 响应）。
pub const LOG_PREFIX: &str = "[native]";

#[cfg(test)]
mod tests {
    #[test]
    fn crate_compiles_and_exports_expected_surface() {
        // 只是把「这个 crate 能被单元测试进程加载」钉住；
        // 真正的 Win32 行为测试在各模块里（可用时真机跑）。
        assert_eq!(super::LOG_PREFIX, "[native]");
    }
}
