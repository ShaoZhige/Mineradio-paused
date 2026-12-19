//! 启动期配置与路径解析：彩蛋门、数据根、favicon、`package.json`、监听账本落点。
//!
//! 这些值在 [`crate::start`] 系列里**启动时读一次**，之后请求路径不再碰环境变量
//! （与 `server.js` 的模块级 const 一致）；测试用 `start_with_*` 显式注入，避免并行
//! 测试互改进程环境。

use std::path::{Path, PathBuf};

use crate::api;

/// 登录彩蛋门的启动时配置。
///
/// 与 `server.js` 一样在**启动时**定下来（那边是模块级 `const`）；`file` 为 `None`
/// 表示未配置 → 门恒放行（浏览器里跑服务时的正常状态）。
#[derive(Clone, Debug, Default)]
pub(crate) struct GateConfig {
    pub(crate) file: Option<PathBuf>,
    pub(crate) version: String,
}

impl GateConfig {
    pub(crate) fn from_env() -> Self {
        Self {
            file: api::gate_file_from_env(|key| std::env::var(key).ok()),
            version: api::gate_version_from_env(|key| std::env::var(key).ok()),
        }
    }

    pub(crate) fn unlocked(&self) -> bool {
        api::gate_unlocked(self.file.as_deref(), &self.version)
    }
}

/// 宿主（Tauri 侧）通过 `MINERADIO_DATA_DIR` 指定的用户数据根 —— 安装目录下的 `data/`。
///
/// 返回 `None` 表示没设置：裸跑服务/测试沿用历史布局（cookie 与 Spotify 凭据在
/// `<项目根>`、Apple Music profile 在 `%APPDATA%\Mineradio`），保证 `cargo test`
/// 与 JS 版回放都不受影响。桌面壳在启动服务**之前**一定设好这个变量，所以生产路径
/// 永远不会落到 C 盘。
pub(crate) fn configured_data_root() -> Option<PathBuf> {
    let value = std::env::var_os("MINERADIO_DATA_DIR")?;
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() {
        None
    } else {
        Some(path)
    }
}

/// favicon 的位置：与 Electron 版一致取 `<repo>/build/icon.ico`（`public/` 的兄弟目录）。
pub(crate) fn default_favicon(public_dir: &Path) -> Option<PathBuf> {
    let candidate = public_dir.parent()?.join("build").join("icon.ico");
    candidate.is_file().then_some(candidate)
}

/// 读 `public/` 上一级的 `package.json`。
///
/// 与 `server.js` 的 `readPackageInfo()` 同语义：**任何失败都返回 `{}`**，
/// 由 `app_info::app_version_body` 走兜底值 —— 不要在这里报错，
/// 裸跑服务（没有仓库根）本来就该给出 `2.2.0`。
pub(crate) fn read_package_json(public_dir: &Path) -> serde_json::Value {
    public_dir
        .parent()
        .map(|root| root.join("package.json"))
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()))
}

/// 监听上报账本的落点。
///
/// 依次是：测试注入的文件 → `MINERADIO_LISTEN_SYNC_FILE` → `<项目根>/data/listen-sync-journal.json`。
/// 与 `server.js` 的 `LISTEN_SYNC_JOURNAL_FILE` 同一套优先级，否则两版会各写一份账本，
/// 同一首歌能重复上报两次。
pub(crate) fn resolve_listen_sync_file(
    public_dir: &Path,
    override_file: Option<PathBuf>,
) -> PathBuf {
    if let Some(file) = override_file {
        return file;
    }
    if let Ok(custom) = std::env::var("MINERADIO_LISTEN_SYNC_FILE") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    public_dir
        .parent()
        .map(|root| root.join("data").join("listen-sync-journal.json"))
        .unwrap_or_else(|| PathBuf::from("data").join("listen-sync-journal.json"))
}
