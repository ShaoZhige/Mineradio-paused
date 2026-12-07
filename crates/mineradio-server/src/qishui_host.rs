//! 汽水签名桥的**宿主实现**：把 `qishui_client_state::BridgeHost` 接到真实文件系统。
//!
//! 纯逻辑早在 `mineradio-core` 里（`qishui_client_state` / `qishui_client_bridge`），
//! 这里只做两件事：
//!
//! 1. 把 21 个系统调用翻成 `std::fs` / `std::process`（对照物是 `server/qishui-client-bridge.js`）；
//! 2. **明确标出还没移植的那一块**：原生签名模块（`load_binding` / `init_binding` /
//!    `generate_signature`）。JS 通过 `require` 一个随官方客户端下发的 `.node` 模块来算
//!    HTTP 签名；Rust 侧没有对应物，所以这三条一律返回失败 ——
//!    影响面是 `signatureBridge.ready` 恒为假，也就是「VIP 曲目不能完整播放」，
//!    与「没装客户端」时的 JS 行为相同。
//!
//! 每次请求新造一个 `QishuiClientBridge`：它内部用 `RefCell` / `Cell`（照抄 JS 的模块级
//! 可变状态），不是 `Sync`，放进 axum 的共享状态里会编不过。`status()` 只做一次探测、
//! 不写盘，所以一请求一实例是安全的。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mineradio_core::qishui_client_bridge::DirEntry;
use mineradio_core::qishui_client_state::{BindingLoad, BridgeHost, Platform, QishuiClientBridge};
use serde_json::Value;

/// 读环境变量；空串当成没设（JS 侧 `normalizeText` 也是 `'' → ''`）。
fn env_value(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn home_dir() -> String {
    env_value("USERPROFILE")
        .or_else(|| env_value("HOME"))
        .unwrap_or_default()
}

fn to_platform() -> Platform {
    if cfg!(target_os = "windows") {
        Platform::Win32
    } else if cfg!(target_os = "macos") {
        Platform::MacOs
    } else if cfg!(target_os = "linux") {
        Platform::Linux
    } else {
        Platform::Other
    }
}

/// 真实文件系统上的宿主。
pub struct FsBridgeHost {
    home: String,
    cache_root: String,
}

impl FsBridgeHost {
    pub fn new() -> Self {
        let home = home_dir();
        // `QISHUI_NATIVE_CACHE_DIR` 或 `~/.mineradio/qishui-native`。
        let cache_root = env_value("QISHUI_NATIVE_CACHE_DIR").unwrap_or_else(|| {
            let mut path = PathBuf::from(&home);
            path.push(".mineradio");
            path.push("qishui-native");
            path.display().to_string()
        });
        Self { home, cache_root }
    }

    /// 一请求一个探针。`status()` 不缓存跨请求的东西，所以不必复用实例。
    pub fn probe_status(&self) -> Value {
        build_bridge().status()
    }
}

impl Default for FsBridgeHost {
    fn default() -> Self {
        Self::new()
    }
}

fn build_bridge() -> QishuiClientBridge<FsBridgeHost> {
    QishuiClientBridge::new(FsBridgeHost::new())
}

impl mineradio_core::qishui_client_bridge::DirLister for FsBridgeHost {
    fn list(&self, dir: &str) -> Vec<DirEntry> {
        // `listDirectorySafe`：读不到一律空表，不抛。
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let path = Path::new(dir).join(&name);
            let metadata = std::fs::metadata(&path).ok();
            let is_dir = metadata.as_ref().map(|meta| meta.is_dir()).unwrap_or(false);
            let is_file = metadata
                .as_ref()
                .map(|meta| meta.is_file())
                .unwrap_or(false);
            out.push(DirEntry {
                name,
                path: path.display().to_string(),
                is_file: is_file && !is_dir,
                is_dir,
                size: metadata
                    .as_ref()
                    .filter(|meta| meta.is_file())
                    .map(|meta| meta.len()),
                executable: metadata.as_ref().map(is_executable).unwrap_or(false),
            });
        }
        // Node 在 Windows 上按名字字典序返回，这里对齐。
        out.sort_by(|left, right| left.name.cmp(&right.name));
        out
    }
}

#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_metadata: &std::fs::Metadata) -> bool {
    // Windows 上 `mode & 0o111` 恒为 0（Node 也这样），`.app` 分支在 win32 不走。
    false
}

impl BridgeHost for FsBridgeHost {
    fn platform(&self) -> Platform {
        to_platform()
    }

    fn bridge_enabled(&self) -> bool {
        // JS 是 `process.env.QISHUI_CLIENT_BRIDGE !== '0'`：只有字面量 `'0'` 才关。
        std::env::var("QISHUI_CLIENT_BRIDGE")
            .map(|value| value != "0")
            .unwrap_or(true)
    }

    fn env(&self, key: &str) -> Option<String> {
        env_value(key)
    }

    fn home_dir(&self) -> String {
        self.home.clone()
    }

    fn cache_root(&self) -> String {
        self.cache_root.clone()
    }

    fn resolve_dir(&self, candidate: &str) -> Option<String> {
        let value = candidate.trim();
        if value.is_empty() {
            return None;
        }
        if !Path::new(value).is_dir() {
            return None;
        }
        // `path.resolve`：不解析符号链接，只把相对段折叠成绝对路径。
        std::path::absolute(value)
            .ok()
            .map(|path| path.display().to_string())
    }

    fn ensure_private_dir(&self, dir: &str) -> bool {
        let created = std::fs::create_dir_all(dir).is_ok();
        if created {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
        }
        created
    }

    fn read_text(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn write_text_private(&self, path: &str, contents: &str) -> bool {
        let parent_ready = Path::new(path)
            .parent()
            .map(|parent| parent.as_os_str().is_empty() || std::fs::create_dir_all(parent).is_ok())
            .unwrap_or(true);
        if !parent_ready {
            return false;
        }
        let written = std::fs::write(path, contents).is_ok();
        if written {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
        }
        written
    }

    fn stat_size(&self, path: &str) -> Option<i64> {
        std::fs::metadata(path)
            .ok()
            .filter(|meta| meta.is_file())
            .map(|meta| meta.len() as i64)
    }

    fn is_file(&self, path: &str) -> bool {
        Path::new(path).is_file()
    }

    fn copy_file(&self, from: &str, to: &str) -> bool {
        if let Some(parent) = Path::new(to).parent() {
            if !parent.as_os_str().is_empty() && std::fs::create_dir_all(parent).is_err() {
                return false;
            }
        }
        std::fs::copy(from, to).is_ok()
    }

    fn chmod_private(&self, _path: &str) -> bool {
        // JS 也是吞掉失败的；Windows 上没有对应动作。
        true
    }

    fn remove_file(&self, path: &str) -> bool {
        // `rmSync(path, { force: true })`：不存在也算成功，是目录就整个删。
        if Path::new(path).is_dir() {
            let _ = std::fs::remove_dir_all(path);
        } else {
            let _ = std::fs::remove_file(path);
        }
        true
    }

    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|span| span.as_millis() as i64)
            .unwrap_or(0)
    }

    fn random_int(&self, min: i64, max: i64) -> i64 {
        // `crypto.randomInt(min, max)` 是左闭右开。这里只需要"够随机、不重复得太规律"，
        // 不做密码学保证 —— 与 JS 用它挑目录名/端口候选的用途一致。
        if max <= min {
            return min;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|span| span.subsec_nanos() as i64)
            .unwrap_or(0);
        let spread = max - min;
        min + (nanos.wrapping_mul(1_103_515_245).wrapping_add(12_345).abs() % spread)
    }

    fn launch(&self, executable: &str) -> Result<(), String> {
        std::process::Command::new(executable)
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn load_binding(&self, _module_path: &str) -> BindingLoad {
        // 原生签名模块随官方客户端下发（`.node`），Rust 侧没有对应物。
        // 返回 `Failed` 而不是 `Unsupported`：语义是"这台机器理论上支持，但这一版没接"，
        // 与 `supported: false`（freebsd 之类）区分开。
        BindingLoad::Failed(String::new())
    }

    fn init_binding(&self, _device_id: &str) -> Result<(), String> {
        Err("QISHUI_NATIVE_NOT_PORTED".to_string())
    }

    fn generate_signature(&self, _url: &str, _payload: &str) -> Result<String, String> {
        Err("QISHUI_NATIVE_NOT_PORTED".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_enabled_follows_the_literal_zero_rule() {
        let host = FsBridgeHost::new();
        // 不设或设非 '0' 都是开；`'0'` 才关。这条在 CI 上可能被环境变量影响，
        // 所以只在"没设"时断言，其余情形交给 `qishui_state_recorded` 的回放。
        if std::env::var("QISHUI_CLIENT_BRIDGE").is_err() {
            assert!(host.bridge_enabled());
        }
    }

    #[test]
    fn resolve_dir_rejects_missing_paths() {
        let host = FsBridgeHost::new();
        assert!(host.resolve_dir("").is_none());
        assert!(host
            .resolve_dir("Z:/definitely-not-here/mineradio-probe")
            .is_none());
        // 仓库根一定存在。
        let repo = env!("CARGO_MANIFEST_DIR");
        let resolved = host.resolve_dir(repo).expect("仓库根应该能解析");
        assert!(Path::new(&resolved).is_absolute());
    }

    #[test]
    fn native_signing_is_explicitly_not_ported() {
        let host = FsBridgeHost::new();
        assert!(matches!(
            host.load_binding("x.node"),
            BindingLoad::Failed(_)
        ));
        assert!(host
            .generate_signature("https://example.test", "{}")
            .is_err());
    }
}
