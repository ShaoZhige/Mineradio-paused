//! 汽水扫码登录在桌面壳里的**装配**：会话卡 + 签名编排 + 宿主，接到服务端的后端槽上。
//!
//! 三层各管一段，别在这里做业务判断：
//!
//! ```text
//! QrLogin   (core) —— 活动令牌、二维码代次、确认结果缓存、会话卡落盘
//!   └── Runtime (core) —— 设备身份、查询串、a_bogus/msToken 校验、2046 二次验证
//!         └── QishuiAuthHost (本 crate) —— 隐藏窗口、页面里发请求、读 cookie 罐
//! ```
//!
//! 这里只做两件事：**把三层串起来**，以及把 [`QrLogin`] 适配成服务端认识的
//! [`QishuiQrBackend`]（`QrLogin` 是外部类型，trait 也是外部的 —— 孤儿规则要求中间
//! 必须有一个本地类型）。
//!
//! # 为什么要「专用线程」
//!
//! `qishui_qr_login` 的 `BoxFuture` 刻意**不带 `Send`**（那边的注释写得很清楚：真正需要
//! 跨线程时，在调用侧把整段包进专用线程，而不是逼每个宿主实现都满足 `Send`）。
//! 现在 axum 的 handler future 必须 `Send`，就是那一刻：这里用
//! `spawn_blocking` 把整段丢到一条阻塞线程上，**在那条线程里**建一个单线程运行时把
//! non-`Send` 的 future 跑完，只把 `Result<Value, QrLoginError>`（纯数据）带回来。
//!
//! 代价是每次扫码请求多一个阻塞线程 + 一个临时运行时。扫码流程本来就是"一个人、几秒
//! 一次"的节奏（轮询 2s），这个开销可以忽略；换来的是 core 里三份 `AuthHost` 实现
//! 一行都不用改。
//!
//! # 配置文件只有一份
//!
//! `QrLogin` 与 [`QishuiAuthHost`] 各拿一个 [`QishuiAuthConfig`]，但两者指向**同一个
//! 文件**，而且都"按需读、改后写回"。JS 侧也是这个模型：`qishui-qr-login.js` 的闭包
//! 变量 `config` 通过 `configure({ getConfig, updateConfig })` 借给 auth 运行时用。
//! 所以别把配置缓存在内存里当作真相 —— 那样两边的 `msToken` / `cookie` 会各走各的。

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;
use tauri::AppHandle;

use mineradio_core::qishui_auth::{LogSink, Runtime};
use mineradio_core::qishui_qr_login::{QrLogin, QrLoginError, WarnSink};
use mineradio_server::{QishuiQrBackend, QrFuture};

use crate::qishui_auth_host::{QishuiAuthConfig, QishuiAuthHost, SystemRng};

/// 会话卡 + 编排器 + 宿主。
pub type QishuiLogin = QrLogin<Runtime<QishuiAuthHost, SystemRng>, QishuiAuthConfig>;

/// 把三层拼起来。
///
/// `config_path` 是 `.qishui-qr-login.json` 的绝对路径，`profile_dir` 是汽水登录窗口
/// 独占的 WebView2 user data 目录（**不能**与主窗口共用，见 `qishui_auth_host` 文件头）。
///
/// 构造期就读一次配置文件 —— 与 JS 一致（`qishui-qr-login.js` 在 require 时就
/// `createQishuiQrLoginBridge()`，`readConfig` 在构造里跑）。
pub fn build(app: AppHandle, config_path: PathBuf, profile_dir: PathBuf) -> QishuiLogin {
    let store = QishuiAuthConfig::new(config_path);
    let host = QishuiAuthHost::new(app, store.clone(), profile_dir);
    // JS 侧这些行都走 `console.log` / `console.warn`；本机是控制台，直接打。
    let log: LogSink = Arc::new(|line: &str| println!("{line}"));
    let warn: WarnSink = Arc::new(|line: &str| println!("[qishui-qr] {line}"));
    QrLogin::new(
        Runtime::new(host, SystemRng).with_log(log),
        store,
        None,
        Some(warn),
    )
}

/// 服务端看到的那个后端。
pub struct QishuiQrHandler {
    /// `Arc` 不是为了共享，是为了**能移进阻塞线程**：会话卡本身不是 `Clone`
    /// （里面有 `Mutex<State>`），而每条扫码请求都要把它借给那条线程。
    login: Arc<QishuiLogin>,
}

impl QishuiQrHandler {
    pub fn new(login: QishuiLogin) -> Self {
        Self {
            login: Arc::new(login),
        }
    }
}

type JobFuture<'a> = Pin<Box<dyn std::future::Future<Output = Result<Value, QrLoginError>> + 'a>>;

/// 把一段 non-`Send` 的扫码活丢到专用线程上跑完，只把纯数据带回来。
///
/// `job` 拿到的是**那条线程里**的 `&QishuiLogin`，所以闭包里造出来的 future 借的是
/// 线程本地的引用 —— 不需要 `'static`，也不需要 `Send`。
#[allow(clippy::type_complexity)]
fn blocking_job<F>(
    login: Arc<QishuiLogin>,
    job: F,
) -> QrFuture<'static, Result<Value, QrLoginError>>
where
    F: for<'a> FnOnce(&'a QishuiLogin) -> JobFuture<'a> + Send + 'static,
{
    Box::pin(async move {
        let result = tokio::task::spawn_blocking(move || {
            // 这条线程上没有 tokio 上下文（`await_reply` 的 `timeout`、`tokio::sync::Mutex`
            // 都要一个 reactor），所以自建一个单线程运行时来驱动。
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    return Err(QrLoginError {
                        code: "QISHUI_QR_WORKER_UNAVAILABLE".to_string(),
                        message: format!("汽水扫码线程的运行时建不起来：{error}"),
                    })
                }
            };
            runtime.block_on(job(&login))
        })
        .await;
        match result {
            Ok(result) => result,
            // 扫码线程 panic 了。不能吞掉：前端要看到"这次扫码挂了"，而不是一直转圈。
            Err(error) => Err(QrLoginError {
                code: "QISHUI_QR_WORKER_CRASHED".to_string(),
                message: format!("汽水扫码线程异常退出：{error}"),
            }),
        }
    })
}

impl QishuiQrBackend for QishuiQrHandler {
    fn create_qr_code(&self) -> QrFuture<'_, Result<Value, QrLoginError>> {
        blocking_job(Arc::clone(&self.login), |login| {
            Box::pin(login.create_qr_code())
        })
    }

    fn check_qr_connect<'a>(&'a self, token: &'a str) -> QrFuture<'a, Result<Value, QrLoginError>> {
        let token = token.to_string();
        blocking_job(Arc::clone(&self.login), move |login| {
            Box::pin(async move { login.check_qr_connect(&token).await })
        })
    }

    fn clear(&self) -> QrFuture<'_, Result<Value, QrLoginError>> {
        blocking_job(Arc::clone(&self.login), |login| Box::pin(login.clear()))
    }

    /// 纯本地读（只摸 `State` 的配置文件镜像），不需要开线程。
    fn status(&self) -> Value {
        self.login.get_status()
    }

    fn cookie(&self) -> String {
        self.login.get_cookie()
    }
}
