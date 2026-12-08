//! 可切换的 TLS 栈。
//!
//! # 为什么要有这一层
//!
//! 2026-12-08 搬 `/api/kugou/search` 时撞上一个**静默失败**：同样的 URL 和请求头，
//! 有时回 `total: 480`，有时回 `{"status":1,"data":{"total":0}}` —— HTTP 200、
//! 没有错误码，业务层看起来就是「这首歌没搜到」。当时的判断是「腾讯 KWS 按 TLS
//! ClientHello 指纹挡掉了非白名单客户端」。
//!
//! **18:50 复核把这个判断证伪了**：同一份 `mineradio-http`，schannel 与 rustls 的
//! 命中率完全一样（都约 1/5），而 **Node 的 `https.get` 也是 1/4** —— 换客户端不改变
//! 任何东西。真因是酷狗的部分边缘实例返回空结果，属服务端行为。复核表见
//! `docs/STATUS.md` §0.15。
//!
//! 那这一层还留着做什么？三件事：
//!
//! 1. **可观测**。没有它，上面那个结论根本得不出 —— 你无法用同一个 `HttpClient`
//!    分别跑 schannel 和 rustls 再对比。
//! 2. **可诊断**。`examples/tls_probe` 能同时钉后端与目标 IP，是「上游说这不是我的
//!    问题」时唯一能拿出的证据（`--resolve` 把 DNS 这个变量也控住）。
//! 3. **可替换**。真要伪造浏览器指纹（Chrome 的 JA3/JA4）只有 BoringSSL 一条路，
//!    它需要 cmake + NASM/Go（本机 2026-12-08 实测三者皆无）。把出口留在这里，
//!    将来加一个 [`TlsBackend`] 变体、在 [`TlsConfig::apply_to`] 里多一个分支即可，
//!    业务层一行都不用动。
//!
//! # 两条腿
//!
//! | 后端 | 实现 | ClientHello 特征 | 用在哪 |
//! |---|---|---|---|
//! | [`TlsBackend::System`] | Windows schannel（`native-tls`） | 系统栈，扩展较少 | **默认**，与 Electron 版行为对齐的那条 |
//! | [`TlsBackend::Rustls`] | rustls + ring | 纯 Rust，扩展/曲线顺序都与 schannel 不同 | A/B 对照、指纹敏感的站点 |
//!
//! 两个后端是**同时编译**的（见 workspace `Cargo.toml` 的 `reqwest` feature），
//! 运行期由 [`TlsConfig`] 选。这不是编译期二选一：`reqwest::ClientBuilder` 有
//! `tls_backend_native()` / `tls_backend_rustls()` 两个方法，正好对上。
//!
//! # 怎么切
//!
//! [`TlsConfig::from_env`] 读四个环境变量，**非法值一律报错而不是忽略** ——
//! 「以为切了栈其实没切」正是上面那种故障最容易长的样子：
//!
//! ```text
//! MINERADIO_TLS_BACKEND=rustls          # system（默认）| rustls
//! MINERADIO_TLS_MIN_VERSION=1.2         # 1.2 | 1.3
//! MINERADIO_TLS_MAX_VERSION=1.3
//! MINERADIO_TLS_ACCEPT_INVALID_CERTS=0  # 1 只给本机抓包/自签调试用
//! ```
//!
//! # 还没做的
//!
//! 真正能伪造浏览器指纹（Chrome 的 JA3/JA4）的是 BoringSSL（`boring` crate 的
//! `set_permute_extensions` / `set_grease_enabled`）。**本机装不了**：`boring-sys`
//! 要 cmake + NASM/Go，而 `command -v cmake nasm go` 三个都空（2026-12-08 实测）。
//! 所以这里只留到「换实现」为止。**注意**：酷狗那个 case 已经证明不是指纹问题，
//! 别为了解决它去折腾 BoringSSL。

use std::sync::OnceLock;

use crate::client::HttpError;

/// 走哪套 TLS 实现。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TlsBackend {
    /// 系统栈：Windows 上由 schannel 承担（`native-tls` crate）。
    ///
    /// **这是默认值**：Electron 版靠 Node 的 OpenSSL，Tauri 版靠 schannel，两者指纹
    /// 本来就不同；已搬完的十几个平台（网易云 / QQ / Spotify / Apple Music）在
    /// schannel 下全部实测可用，没有理由换。
    #[default]
    System,
    /// 纯 Rust 的 rustls（密码学由 ring 提供）。
    ///
    /// 与 schannel 的 ClientHello 差别明显（扩展集合、曲线顺序、是否带
    /// `session_ticket` 等），是排查「上游按指纹返回空结果」时唯一能立刻试的第二条腿。
    Rustls,
}

impl TlsBackend {
    /// 环境变量与日志里用的名字。
    pub fn as_str(self) -> &'static str {
        match self {
            TlsBackend::System => "system",
            TlsBackend::Rustls => "rustls",
        }
    }

    /// 解析 [`Self::as_str`] 的逆操作。大小写不敏感。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" | "native" | "schannel" | "" => Some(TlsBackend::System),
            "rustls" => Some(TlsBackend::Rustls),
            _ => None,
        }
    }
}

/// TLS 协议版本。只开放 1.2 / 1.3 —— 更老的版本不该再出现在出网请求里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TlsVersion {
    /// TLS 1.2
    V1_2,
    /// TLS 1.3
    V1_3,
}

impl TlsVersion {
    /// 环境变量与日志里用的名字。
    pub fn as_str(self) -> &'static str {
        match self {
            TlsVersion::V1_2 => "1.2",
            TlsVersion::V1_3 => "1.3",
        }
    }

    /// 解析 `"1.2"` / `"TLS1.2"` / `"tlsv1.2"` 这几种写法。
    pub fn parse(raw: &str) -> Option<Self> {
        let normalized = raw
            .trim()
            .to_ascii_lowercase()
            .replace("tlsv", "")
            .replace("tls", "");
        match normalized.as_str() {
            "1.2" => Some(TlsVersion::V1_2),
            "1.3" => Some(TlsVersion::V1_3),
            _ => None,
        }
    }

    /// 映射到 reqwest 的版本常量。
    pub(crate) fn to_reqwest(self) -> reqwest::tls::Version {
        match self {
            TlsVersion::V1_2 => reqwest::tls::Version::TLS_1_2,
            TlsVersion::V1_3 => reqwest::tls::Version::TLS_1_3,
        }
    }
}

/// 一份 TLS 配置。字段全是「进程级」的，不按请求变 —— `reqwest` 的这些选项本来
/// 也只能在 `Client` 上设。[`crate::HttpClient`] 因此按 (超时, 这份配置) 分桶缓存。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TlsConfig {
    backend: TlsBackend,
    min_version: Option<TlsVersion>,
    max_version: Option<TlsVersion>,
    accept_invalid_certs: bool,
}

impl Default for TlsConfig {
    /// 与 [`TlsConfig::system`] 相同 —— 保持 `HttpClient::new()` 的历史行为。
    fn default() -> Self {
        Self::system()
    }
}

impl TlsConfig {
    /// 系统栈，版本交给系统协商。**这是所有已搬 handler 的现状**。
    pub fn system() -> Self {
        TlsConfig {
            backend: TlsBackend::System,
            min_version: None,
            max_version: None,
            accept_invalid_certs: false,
        }
    }

    /// rustls，版本交给 rustls 协商（默认只允许 1.2/1.3）。
    pub fn rustls() -> Self {
        TlsConfig {
            backend: TlsBackend::Rustls,
            ..TlsConfig::system()
        }
    }

    /// 换后端，其余配置保留。
    pub fn with_backend(mut self, backend: TlsBackend) -> Self {
        self.backend = backend;
        self
    }

    /// 限制协议版本区间（含两端）。`min > max` 会在 [`Self::validate`] 里被拒。
    pub fn with_version_range(mut self, min: Option<TlsVersion>, max: Option<TlsVersion>) -> Self {
        self.min_version = min;
        self.max_version = max;
        self
    }

    /// 不校验证书链。**只给本机抓包与自签服务器用**，生产路径一律 false。
    pub fn with_invalid_certs_allowed(mut self, allow: bool) -> Self {
        self.accept_invalid_certs = allow;
        self
    }

    /// 当前后端。
    pub fn backend(&self) -> TlsBackend {
        self.backend
    }

    /// 版本下限。
    pub fn min_version(&self) -> Option<TlsVersion> {
        self.min_version
    }

    /// 版本上限。
    pub fn max_version(&self) -> Option<TlsVersion> {
        self.max_version
    }

    /// 是否跳过证书校验。
    pub fn accepts_invalid_certs(&self) -> bool {
        self.accept_invalid_certs
    }

    /// 把这份配置应用到任意 `reqwest::ClientBuilder` 上。
    ///
    /// 抽出来是为了让 `examples/tls_probe.rs` 这种诊断工具能和正式路径用**同一段**
    /// 选后端的代码 —— 否则「探针能过、服务不能过」会变成一个纯靠肉眼比对的分支。
    pub fn apply_to(
        &self,
        mut builder: reqwest::ClientBuilder,
    ) -> Result<reqwest::ClientBuilder, HttpError> {
        self.validate()?;
        // 两条腿都是编译进来的，这里只是挑一条。`rustls` 那条要先确保进程级
        // provider 已装（编的是 `rustls-no-provider`），否则 `build()` 会 panic。
        builder = match self.backend {
            TlsBackend::System => builder.tls_backend_native(),
            TlsBackend::Rustls => {
                ensure_rustls_provider()?;
                builder.tls_backend_rustls()
            }
        };
        if let Some(version) = self.min_version {
            builder = builder.min_tls_version(version.to_reqwest());
        }
        if let Some(version) = self.max_version {
            builder = builder.max_tls_version(version.to_reqwest());
        }
        if self.accept_invalid_certs {
            // 只该出现在抓包 / 自签调试里。生产路径默认 false。
            builder = builder.danger_accept_invalid_certs(true);
        }
        Ok(builder)
    }

    /// 日志/探针里用的一行摘要，例如 `rustls (tls1.2..=1.3, insecure)`。
    pub fn describe(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        match (self.min_version, self.max_version) {
            (None, None) => {}
            (Some(min), None) => parts.push(format!("tls{}..", min.as_str())),
            (None, Some(max)) => parts.push(format!("..=tls{}", max.as_str())),
            (Some(min), Some(max)) if min == max => parts.push(format!("tls{}", min.as_str())),
            (Some(min), Some(max)) => {
                parts.push(format!("tls{}..=tls{}", min.as_str(), max.as_str()))
            }
        }
        if self.accept_invalid_certs {
            parts.push("insecure".to_string());
        }
        if parts.is_empty() {
            self.backend.as_str().to_string()
        } else {
            format!("{} ({})", self.backend.as_str(), parts.join(", "))
        }
    }

    /// 区间与时序一致性校验。
    pub fn validate(&self) -> Result<(), HttpError> {
        if let (Some(min), Some(max)) = (self.min_version, self.max_version) {
            if min > max {
                return Err(HttpError::Client {
                    detail: format!(
                        "TLS 版本区间反了：min=tls{} > max=tls{}",
                        min.as_str(),
                        max.as_str()
                    ),
                });
            }
        }
        Ok(())
    }

    /// 从环境变量读配置。**任何非法值都报错**，不静默回退 —— 否则「切了栈但没生效」
    /// 会伪装成「换了后端也一样被挡」，把排查引向完全错误的方向。
    pub fn from_env() -> Result<Self, HttpError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// [`Self::from_env`] 的可测试内核：把「读环境」换成任意查表函数。
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, HttpError> {
        let backend = match lookup("MINERADIO_TLS_BACKEND") {
            Some(raw) => TlsBackend::parse(&raw).ok_or_else(|| HttpError::Client {
                detail: format!("MINERADIO_TLS_BACKEND={raw:?} 不认识（只接受 system / rustls）"),
            })?,
            None => TlsBackend::System,
        };

        let mut min_version = None;
        if let Some(raw) = lookup("MINERADIO_TLS_MIN_VERSION") {
            min_version = Some(TlsVersion::parse(&raw).ok_or_else(|| HttpError::Client {
                detail: format!("MINERADIO_TLS_MIN_VERSION={raw:?} 不认识（只接受 1.2 / 1.3）"),
            })?);
        }

        let mut max_version = None;
        if let Some(raw) = lookup("MINERADIO_TLS_MAX_VERSION") {
            max_version = Some(TlsVersion::parse(&raw).ok_or_else(|| HttpError::Client {
                detail: format!("MINERADIO_TLS_MAX_VERSION={raw:?} 不认识（只接受 1.2 / 1.3）"),
            })?);
        }

        let accept_invalid_certs = match lookup("MINERADIO_TLS_ACCEPT_INVALID_CERTS") {
            None => false,
            Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "" | "0" | "false" | "no" => false,
                "1" | "true" | "yes" => true,
                other => {
                    return Err(HttpError::Client {
                        detail: format!(
                            "MINERADIO_TLS_ACCEPT_INVALID_CERTS={other:?} 不认识（用 0 / 1）"
                        ),
                    })
                }
            },
        };

        let config = TlsConfig {
            backend,
            min_version,
            max_version,
            accept_invalid_certs,
        };
        config.validate()?;
        Ok(config)
    }
}

/// 装一次 rustls 的 crypto provider（ring）。
///
/// `reqwest` 编的是 `rustls-no-provider`：它不打包 aws-lc-rs，建 `Client` 时要读
/// **进程级** provider，没人装就会 panic。`install_default` 在「已经装过」时返回
/// `Err(现有 provider)` —— 那不是失败，说明进程里已经有人装好了，照常用。
pub(crate) fn ensure_rustls_provider() -> Result<(), HttpError> {
    static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
    match INSTALLED.get_or_init(|| {
        // `ring::default_provider()` 在 rustls 0.23.48 被标了 deprecated，理由只有一条：
        // 它不带后量子密钥交换（X25519MLKEM768）。这里**故意**用旧行为 —— 加 PQ 会让
        // ClientHello 的 supported_groups 变长、握手多几毫秒，而我们要的只是「换一条
        // 与 schannel 不同的栈」。将来真要 PQ 再换 aws-lc-rs（代价是 cmake + NASM）。
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        // `Err` 表示进程里已经有人装过（它把现有 provider 还回来），照常用。
        let _ = provider.install_default();
        Ok::<(), String>(())
    }) {
        Ok(()) => Ok(()),
        Err(detail) => Err(HttpError::Client {
            detail: format!("rustls provider 初始化失败：{detail}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_the_system_stack() {
        assert_eq!(TlsConfig::default(), TlsConfig::system());
        assert_eq!(TlsConfig::default().backend(), TlsBackend::System);
        assert_eq!(TlsConfig::default().describe(), "system");
    }

    #[test]
    fn backend_names_round_trip() {
        for backend in [TlsBackend::System, TlsBackend::Rustls] {
            assert_eq!(TlsBackend::parse(backend.as_str()), Some(backend));
        }
        // 大小写与空白都容忍；空串按默认（system）算，方便 `MINERADIO_TLS_BACKEND=` 这种写法。
        assert_eq!(TlsBackend::parse("  RUSTLS "), Some(TlsBackend::Rustls));
        assert_eq!(TlsBackend::parse(""), Some(TlsBackend::System));
        assert_eq!(TlsBackend::parse("openssl"), None);
    }

    #[test]
    fn version_names_round_trip() {
        for version in [TlsVersion::V1_2, TlsVersion::V1_3] {
            assert_eq!(TlsVersion::parse(version.as_str()), Some(version));
        }
        assert_eq!(TlsVersion::parse("TLSv1.2"), Some(TlsVersion::V1_2));
        assert_eq!(TlsVersion::parse("TLS1.3"), Some(TlsVersion::V1_3));
        assert_eq!(TlsVersion::parse("1.1"), None);
    }

    #[test]
    fn describe_shows_the_effective_shape() {
        assert_eq!(TlsConfig::rustls().describe(), "rustls");
        assert_eq!(
            TlsConfig::rustls()
                .with_version_range(Some(TlsVersion::V1_2), Some(TlsVersion::V1_3))
                .describe(),
            "rustls (tls1.2..=tls1.3)"
        );
        assert_eq!(
            TlsConfig::system()
                .with_version_range(Some(TlsVersion::V1_3), None)
                .with_invalid_certs_allowed(true)
                .describe(),
            "system (tls1.3.., insecure)"
        );
    }

    #[test]
    fn reversed_version_range_is_rejected() {
        let config =
            TlsConfig::system().with_version_range(Some(TlsVersion::V1_3), Some(TlsVersion::V1_2));
        assert!(config.validate().is_err());
    }

    /// 环境变量解析的四种输入：缺省、正常、垃圾值、区间反了。
    /// **垃圾值必须报错** —— 见模块头部「怎么切」那节。
    #[test]
    fn from_lookup_rejects_garbage_instead_of_falling_back() {
        let empty = TlsConfig::from_lookup(|_| None).expect("全缺省应当成立");
        assert_eq!(empty, TlsConfig::system());

        let full = TlsConfig::from_lookup(|name| match name {
            "MINERADIO_TLS_BACKEND" => Some("rustls".into()),
            "MINERADIO_TLS_MIN_VERSION" => Some("1.2".into()),
            "MINERADIO_TLS_MAX_VERSION" => Some("1.3".into()),
            "MINERADIO_TLS_ACCEPT_INVALID_CERTS" => Some("1".into()),
            _ => None,
        })
        .expect("四个都合法");
        assert_eq!(full.backend(), TlsBackend::Rustls);
        assert_eq!(full.min_version(), Some(TlsVersion::V1_2));
        assert_eq!(full.max_version(), Some(TlsVersion::V1_3));
        assert!(full.accepts_invalid_certs());

        for (key, value) in [
            ("MINERADIO_TLS_BACKEND", "openssl"),
            ("MINERADIO_TLS_MIN_VERSION", "1.1"),
            ("MINERADIO_TLS_MAX_VERSION", "ssl3"),
            ("MINERADIO_TLS_ACCEPT_INVALID_CERTS", "maybe"),
        ] {
            let result = TlsConfig::from_lookup(|name| (name == key).then(|| value.to_string()));
            assert!(result.is_err(), "{key}={value} 应当被拒");
        }

        let reversed = TlsConfig::from_lookup(|name| match name {
            "MINERADIO_TLS_MIN_VERSION" => Some("1.3".into()),
            "MINERADIO_TLS_MAX_VERSION" => Some("1.2".into()),
            _ => None,
        });
        assert!(reversed.is_err());
    }

    #[test]
    fn rustls_provider_installs_once() {
        ensure_rustls_provider().expect("第一次安装");
        ensure_rustls_provider().expect("重复调用不算失败");
    }
}
