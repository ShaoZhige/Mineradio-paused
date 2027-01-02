//! Apple Music companion（WebView2 宿主）的进程客户端与页内调度。
//!
//! JS 侧这一层是三个文件合起来的：`desktop/apple-music/nativeSpawn.cjs`（私有管道、
//! 文档代数、超时换页）、`companionClient.cjs`（进程复用、预算与重试）、
//! `companionRequests.cjs`（参数校验与页内表达式）。三者缺一就不是一个 `requester`。
//!
//! # 协议
//!
//! 宿主是 `build/apple-music-native/windows/` 编出来的 .NET WebView2 程序，父进程用
//! stdin/stdout 逐行 JSON 控制它（`nativeCompanion.cs` / `jsonLineProtocol.cs`）：
//!
//! - 父 → 宿主：`{ id, operation, url | expression | active }`，`operation` 只有六个 ——
//!   `show` / `hide` / `keepVisible` / `navigate` / `evaluate` / `clear`。**页内数据请求
//!   不直接发过去**，它们是 `evaluate` 里的一条表达式（见 [`request_expression`]）。
//! - 宿主 → 父：`{ id, ok, data | error }`，以及 `{ event: "document", generation, ready,
//!   url }`、`{ event: "diagnostic", code }`、`{ event: "started" | "runtime-unavailable" }`。
//!
//! 🔴 **父进程绝不能主动 `navigate` 去"把页面拉起来"**：宿主自己启动时就会
//! `Core.Navigate("https://music.apple.com/")`，而 `navigate` 是宿主给换地区/换文档用的；
//! 在页面还没起来时先发一条 `navigate`，宿主会在 `NavigationCompleted` 里判失败并
//! **整个退掉**（实测 745ms 就走 `navigation-failed` → `Stop()`）。
//!
//! # 这一层做「读」，也做「播放/账号/登录窗口」
//!
//! `/api/apple-music/*` 六条路由走五个读操作（`search` / `playlists` /
//! `playlistTracks` / `playlistTrackCount` / `lyrics`）。播放、账号、电台、收藏、
//! 登录窗口是渲染层 `appleMusicRequest` 桥的活，在 Rust 里由
//! [`Companion::request_op`] 承担（与 JS 的 `nativeSpawn.cjs` + `companionClient.cjs`
//! 同构）：起播可见性（`keepVisible`）、播放串行链、`prepareNext` 的代次淘汰、
//! 登录窗口显隐、登出清页、账号区域对齐都在这一层。
//!
//! 页内表达式仍然只有一份：`request_expression()` 把 `apple_music_page` 里生成的
//! 六个函数源码塞进 `evaluate`，所以页面里跑的就是 `desktop/apple-music/*.cjs` 的
//! 同一份逻辑。
//!
//! # 与页面脚本的两处有意偏差
//!
//! 1. **超时直接换进程，不先换文档**。JS 读超时先 `navigate(about:blank)` + 回首页把
//!    页面救回来（`recover()`），救不回才断开。这里直接断开通道、下次请求重新 spawn ——
//!    profile 在磁盘上，重 spawn 不丢会话，只是页面重载；也少一条「导航失败会让宿主
//!    整个退出」的路径。
//! 2. **不做 `READ_TIMEOUT_STRIKES` 计数**。JS 连读超时到第 3 次才换文档；这里只要
//!    登录窗口可见就**从不**断开（用户正在页里填 Apple ID，重载会把表单冲掉），
//!    窗口不可见时超时一次就断开换新进程。

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::apple_music_api::{Op, Requester};
use crate::apple_music_page::{
    ADD_PLAYLIST_TRACKS, ALIGN_STOREFRONT, CONTROL_QUEUE, READ_FROM_PAGE, READ_PERSONAL_STATION,
    UPDATE_FAVORITE,
};

/// 一次请求的默认预算（`companionClient` 的 `timeoutMs`）。
pub const DEFAULT_TIMEOUT_MS: u64 = 25_000;
/// 冷启动预算（`companionClient` 的 `coldStartTimeoutMs`）：第一次起播要等页面加载完。
pub const COLD_START_TIMEOUT_MS: u64 = 70_000;
/// 页内求值的上限（`createRequestDispatcher(contents, 20000)`）。
pub const EVALUATE_TIMEOUT_MS: u64 = 20_000;
/// 同时在飞的请求上限（`companionClient.request` 的 `pending.size >= 16`）。
const MAX_PENDING: usize = 16;
/// 重试间隔（`Math.min(250, deadline - now)`）。
const RETRY_INTERVAL_MS: u64 = 250;
/// 等宿主自己退的兜底（`setTimeout(() => native.kill('SIGKILL'), 1500)`）。
const KILL_AFTER_MS: u64 = 1_500;
/// 宿主对单条表达式的大小限制：100 KB（`webViewHost.cs` 的 `Evaluate`）。
const MAX_EXPRESSION_BYTES: usize = 100 * 1024;
/// `RESOURCE_ID`：`^[a-zA-Z0-9._-]{1,200}$`。
const RESOURCE_ID_MAX: usize = 200;
/// `keepVisible` 单条命令的预算（`PIN_BUDGET_MS`）。
const PIN_BUDGET_MS: u64 = 3_000;
/// 一次起播最多把页面钉住多久（`PIN_LIMIT_MS`）。
const PIN_LIMIT_MS: u64 = 65_000;
/// 会起播的操作：页面隐藏时 Chromium 会延后媒体加载，起播期间宿主得把页面显出来。
pub const STARTS: [&str; 3] = ["playSong", "playStation", "resume"];
/// 冷启动预算更宽的操作（`COLD_START_OPERATIONS`）。
const COLD_START_OPERATIONS: [&str; 4] = ["playSong", "playStation", "resume", "warm"];
/// 会改变播放状态的命令：串行执行，`prepareNext` 会被新的起播淘汰。
const PLAYBACK_COMMANDS: [&str; 7] = [
    "playStation",
    "playSong",
    "pause",
    "resume",
    "seek",
    "setVolume",
    "prepareNext",
];

// ── 路径 ──────────────────────────────────────────────────────────────────

/// 宿主可执行文件与 profile 目录。
///
/// 两版**共用同一个 profile** 才有意义（用户换版本不必重登），所以默认位置照抄
/// Electron 的 `path.join(app.getPath('userData'), 'apple-music-companion')`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPaths {
    pub executable: PathBuf,
    pub profile: PathBuf,
}

impl HostPaths {
    /// 开发树与打包产物各自的候选位置（`nativePaths.cjs` 的同一条链 + Tauri resources 布局）。
    ///
    /// - `MINERADIO_APPLE_MUSIC_NATIVE` 覆盖可执行文件（必须是绝对路径）；
    /// - `MINERADIO_APPLE_MUSIC_PROFILE` 覆盖 profile（同样是绝对路径）；
    /// - 开发树：`<project_root>/build/apple-music-native/windows/{,bin/Release/net48/}*.exe`；
    /// - 运行目录旁（Tauri resources 拷贝目标：`target/<profile>/` 或安装目录）：
    ///   `<exe 目录>/apple-music/windows/*.exe`，以及旧的 `<exe 目录>/resources/apple-music/windows/*.exe`。
    ///
    /// 注意 `project_root` 在开发态可能是 `target/debug`（`locate_public_dir()` 优先命中
    /// Tauri 拷过去的 `target/debug/public`，其父目录不是仓库根），所以必须有 exe 旁的候选。
    pub fn resolve(project_root: &Path, user_data_dir: &Path) -> Self {
        let exe_name = "MineradioAppleMusicCompanion.exe";
        let windows = project_root
            .join("build")
            .join("apple-music-native")
            .join("windows");
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(over) = std::env::var_os("MINERADIO_APPLE_MUSIC_NATIVE")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
        {
            candidates.push(over);
        }
        candidates.push(windows.join(exe_name));
        candidates.push(
            windows
                .join("bin")
                .join("Release")
                .join("net48")
                .join(exe_name),
        );
        if let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
        {
            candidates.push(dir.join("apple-music").join("windows").join(exe_name));
            candidates.push(
                dir.join("resources")
                    .join("apple-music")
                    .join("windows")
                    .join(exe_name),
            );
        }
        let executable = candidates
            .into_iter()
            .find(|candidate| candidate.is_file())
            .unwrap_or_else(|| windows.join(exe_name));

        let profile = std::env::var_os("MINERADIO_APPLE_MUSIC_PROFILE")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| user_data_dir.join("apple-music-companion"));

        Self {
            executable,
            profile,
        }
    }

    /// 「找不到就不启动」：只有可执行文件真的在盘上才算有。
    pub fn executable_ready(&self) -> bool {
        self.executable.is_file()
    }

    /// `nativeSpawn.cjs` 用 profile 路径的 sha256 前 32 位做 WebView2 的 named store
    /// （8-4-4-4-12 分组）。
    pub fn store_id(&self) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(self.profile.to_string_lossy().as_bytes());
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let head = &hex[..32];
        format!(
            "{}-{}-{}-{}-{}",
            &head[0..8],
            &head[8..12],
            &head[12..16],
            &head[16..20],
            &head[20..32]
        )
    }
}

// ── 状态 ──────────────────────────────────────────────────────────────────

/// 宿主最近一次 `document` 事件报告的内容。
#[derive(Debug, Clone, Default)]
pub struct DocumentState {
    pub generation: u64,
    pub ready: bool,
    pub url: String,
}

#[derive(Debug)]
struct Status {
    document: DocumentState,
    connected: bool,
    /// 宿主最后一次诊断码（只用于排障，不参与任何判断）。
    last_diagnostic: Option<String>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            document: DocumentState {
                generation: 0,
                ready: false,
                url: "about:blank".to_string(),
            },
            connected: false,
            last_diagnostic: None,
        }
    }
}

/// 一条宿主应答：`{ id, ok, data | error }` 里的两支。
type Reply = Result<Value, String>;

pub(crate) struct Inner {
    paths: HostPaths,
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    pending: Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Reply>>>,
    status: Mutex<Status>,
    sequence: AtomicU64,
    /// 登录窗口当前可见（`nativeSpawn.cjs` 的 `windowsVisible`）。
    windows_visible: AtomicBool,
    /// 正在登出：这段时间内页面操作一律回 `busy`。
    session_busy: AtomicBool,
    /// 本进程里 Apple 把页面留在别的区域、因此不再尝试跳转的区域码。
    kept_away: Mutex<HashSet<String>>,
    /// 起播代次：`prepareNext` 只允许在它入队时的代次里执行。
    play_revision: AtomicU64,
    /// 页内正在执行的操作数（`createRequestDispatcher` 的 `running`）。
    running: AtomicU32,
    /// 播放命令的串行链。
    chain: tokio::sync::Mutex<()>,
    /// 起播可见性 pin（`createVisibilityPin`）。
    pin: Mutex<PinState>,
}

#[derive(Debug, Default)]
struct PinState {
    /// 最近一次起播的票据。
    latest: u64,
    /// 已经到达页面并结算过的最新起播票据。
    settled: u64,
    /// 宿主可能还按"保持可见"在显示页面。
    pinned: bool,
    /// 宿主是否认识 `keepVisible`（不认识时一次 `invalid-request` 之后不再问）。
    supported: bool,
    /// 最近一次起播以来最近一条播放状态的位置（毫秒），用于判断"真的在走"。
    previous: Option<f64>,
}

impl PinState {
    fn new() -> Self {
        Self {
            supported: true,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PinArrival {
    ticket: u64,
    latest: u64,
    settled: u64,
}

/// 宿主客户端。克隆是**共享同一进程**（`Arc<Inner>`）。
pub struct Companion {
    inner: Arc<Inner>,
}

impl Clone for Companion {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl std::fmt::Debug for Companion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let status = self.inner.status();
        formatter
            .debug_struct("Companion")
            .field("executable", &self.inner.paths.executable)
            .field("connected", &status.connected)
            .field("ready", &status.document.ready)
            .field("url", &status.document.url)
            .finish()
    }
}

impl Companion {
    pub fn new(paths: HostPaths) -> Self {
        Self {
            inner: Arc::new(Inner {
                paths,
                child: Mutex::new(None),
                stdin: Mutex::new(None),
                pending: Mutex::new(HashMap::new()),
                status: Mutex::new(Status::default()),
                sequence: AtomicU64::new(0),
                windows_visible: AtomicBool::new(false),
                session_busy: AtomicBool::new(false),
                kept_away: Mutex::new(HashSet::new()),
                play_revision: AtomicU64::new(0),
                running: AtomicU32::new(0),
                chain: tokio::sync::Mutex::new(()),
                pin: Mutex::new(PinState::new()),
            }),
        }
    }

    /// 最近一次 `document` 事件（测试与诊断用）。
    pub fn document(&self) -> DocumentState {
        self.inner.status().document.clone()
    }

    /// 宿主是否拿得到（只看盘上有没有 exe，不看进程在不在）。
    pub fn executable_ready(&self) -> bool {
        self.inner.paths.executable_ready()
    }

    /// 宿主最后一条诊断码（`environment-ready` / `navigation-failed` / `spawn-failed: …`）。
    /// 只用于排障：行为判断一律看应答，不看这个。
    pub fn last_diagnostic(&self) -> Option<String> {
        self.inner.status().last_diagnostic.clone()
    }

    /// 主动关停：关 stdin 让宿主自己退（它读到 EOF 就 `Stop()`），1.5s 后还在就强杀。
    pub fn shutdown(&self) {
        self.inner.disconnect();
    }

    /// 发一条宿主控制并等应答（`nativeSpawn.cjs` 的 `command()`）。
    ///
    /// `budget` 是这条命令自己的上限；到点回 `Err("timeout")`，并且**不**断开通道 ——
    /// 断开由上层按错误码决定（`companionClient` 只对超时做）。
    async fn command(&self, operation: &str, fields: Value, budget: Duration) -> Reply {
        self.command_with(operation, move |_| fields, budget).await
    }

    /// 同上，但字段可以由分配到的 id 决定 —— 页内表达式里的 `request.id` 与宿主那一行的
    /// `id` 必须是同一个（JS 的 `requestExpression` 就是这么拿的），否则排查时对不上。
    async fn command_with<F>(&self, operation: &str, fields: F, budget: Duration) -> Reply
    where
        F: FnOnce(&str) -> Value,
    {
        // 单条命令也能把宿主拉起来 —— 否则 `evaluate` 这种裸调用会静默回 disconnected，
        // 与「没有宿主」长得分不清。`request_with_budget` 里那次是给 `is_connected` 用的。
        if !self.inner.ensure_started() {
            return Err("runtime-unavailable".to_string());
        }
        let Some((id, receiver)) = self.inner.dispatch_with(operation, fields) else {
            return Err("disconnected".to_string());
        };
        match tokio::time::timeout(budget, receiver).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => Err("disconnected".to_string()),
            Err(_) => {
                self.inner.forget(id);
                Err("timeout".to_string())
            }
        }
    }

    /// 页内求值。表达式由 [`request_expression`] 生成。
    pub async fn evaluate(&self, expression: &str, budget: Duration) -> Reply {
        if expression.len() > MAX_EXPRESSION_BYTES {
            return Err("invalid-request".to_string());
        }
        self.command("evaluate", json!({ "expression": expression }), budget)
            .await
    }

    /// 完整的一次 requester 调用（`companionClient.request` 的同构实现）。
    ///
    /// 返回值语义与 trait 一致：
    /// - `Ok(Some(v))`：宿主答了（`{ok, data|error}` 原样）；
    /// - `Ok(None)`：本次预算内没等到（JS 的 `Promise.race` 给 `null`）；
    /// - `Err(text)`：不该发生（[`crate::apple_music_api::NoRequester`] 用它表达"没有运行时"）。
    ///
    /// 预算耗尽与"宿主一直 not-ready"都落成 `Ok(None)` / `Ok(Some(error))`，**不抛** ——
    /// JS 的 requester 从不抛异常。
    pub async fn request_with_budget(
        &self,
        op: Op,
        args: Value,
        budget_ms: Option<u64>,
    ) -> Result<Option<Value>, String> {
        let operation = op.js_name();
        let Some(params) = params_for(operation, &args) else {
            return Ok(Some(json!({ "ok": false, "error": "invalid-request" })));
        };
        let deadline =
            Instant::now() + Duration::from_millis(budget_ms.unwrap_or(DEFAULT_TIMEOUT_MS));
        let mut last = json!({ "ok": false, "error": "runtime-unavailable" });

        // JS 是 `for (attempt = 1; attempt <= 2000; attempt++)`：实际上限由 deadline 决定。
        loop {
            if Instant::now() >= deadline {
                return Ok(Some(last));
            }
            if !self.inner.ensure_started() {
                return Ok(Some(json!({ "ok": false, "error": "runtime-unavailable" })));
            }
            if !self.inner.is_connected() {
                // 冷启动：宿主刚 spawn，`started` 还没到。等它，别直接判失败 ——
                // 否则「启动后第一个请求就是 Apple Music」必然失败。
                tokio::time::sleep(Duration::from_millis(60)).await;
                continue;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let evaluate_budget = remaining.min(Duration::from_millis(EVALUATE_TIMEOUT_MS));
            last = match self
                .command_with(
                    "evaluate",
                    |id| json!({ "expression": request_expression(id, operation, &params) }),
                    evaluate_budget,
                )
                .await
            {
                Ok(data) => data,
                Err(error) => json!({ "ok": false, "error": error }),
            };
            let retryable = last.get("ok").and_then(Value::as_bool) == Some(false)
                && matches!(
                    last.get("error").and_then(Value::as_str),
                    Some("not-ready") | Some("busy")
                );
            if !retryable || Instant::now() >= deadline {
                // 超时说明页面卡死或宿主被堵住：通道留着只会让后面的请求继续排队到超时。
                // 明确的拒绝（auth-required / upstream-error）不重建 —— 那是这首歌/这个账号的问题。
                if last.get("error").and_then(Value::as_str) == Some("timeout") {
                    self.inner.disconnect();
                }
                return Ok(Some(last));
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(RETRY_INTERVAL_MS));
            tokio::time::sleep(wait).await;
        }
    }
}

impl Requester for Companion {
    /// `typeof requester === 'function'`：客户端本身总是存在，**有没有宿主**是请求级的事。
    /// 这里用「exe 在盘上」表示"这台机器装了宿主" —— 没有时上层直接回
    /// `APPLE_MUSIC_RUNTIME_UNAVAILABLE`，与 JS 里 `runtime-unavailable` 的形状一致。
    fn available(&self) -> bool {
        self.inner.paths.executable_ready()
    }

    async fn request(
        &self,
        op: Op,
        args: Value,
        budget_ms: Option<u64>,
    ) -> Result<Option<Value>, String> {
        self.request_with_budget(op, args, budget_ms).await
    }
}

// ── 渲染层请求（`nativeSpawn.cjs` + `companionClient.cjs` 的同构实现）────────

impl Companion {
    /// 渲染层 `appleMusicRequest(operation, params)` 的一条请求。
    ///
    /// 返回页面/宿主给的那个对象（`{ ok, data | error, playbackStage? }`），形状与
    /// Electron 主进程 `requestAppleMusic()` 的返回值逐字段一致。
    pub async fn request_op(&self, operation: &str, args: &Value) -> Value {
        let Some(params) = params_for(operation, args) else {
            return json!({ "ok": false, "error": "invalid-request" });
        };
        // 宿主没起来时的 `hideWindow` 是空操作（`companionClient.request` 的特例）。
        if operation == "hideWindow" && !self.inner.is_connected() {
            return json!({ "ok": true, "data": {} });
        }
        // 宽预算只给「起播」：它要等页面加载完 + 队列解析。数据类请求必须快速失败。
        let cold = COLD_START_OPERATIONS.contains(&operation) && !self.inner.is_connected();
        let budget = Duration::from_millis(if cold {
            COLD_START_TIMEOUT_MS
        } else {
            DEFAULT_TIMEOUT_MS
        });
        let deadline = Instant::now() + budget;
        let mut last = json!({ "ok": false, "error": "runtime-unavailable" });
        loop {
            if Instant::now() >= deadline {
                return last;
            }
            if !self.inner.ensure_started() {
                return json!({ "ok": false, "error": "runtime-unavailable" });
            }
            if !self.inner.is_connected() {
                // 冷启动：宿主刚 spawn，父通道还没握手完，等它连上。
                tokio::time::sleep(Duration::from_millis(60)).await;
                continue;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            last = self
                .session_request(
                    operation,
                    &params,
                    remaining.min(Duration::from_millis(EVALUATE_TIMEOUT_MS)),
                )
                .await;
            let retryable = last.get("ok").and_then(Value::as_bool) == Some(false)
                && matches!(
                    last.get("error").and_then(Value::as_str),
                    Some("not-ready") | Some("busy")
                );
            if !retryable || Instant::now() >= deadline {
                // 页内超时说明宿主可能被堵死：断掉通道，下次请求换一个干净宿主。
                // 但登录窗口可见时用户正在页里填 Apple ID，重开宿主会把表单冲掉 —— 只报超时。
                if matches!(
                    last.get("error").and_then(Value::as_str),
                    Some("timeout") | Some("playback-timeout")
                ) && !self.inner.windows_visible()
                {
                    self.inner.disconnect();
                }
                return last;
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(RETRY_INTERVAL_MS));
            tokio::time::sleep(wait).await;
        }
    }

    async fn session_request(&self, operation: &str, params: &Value, budget: Duration) -> Value {
        if self.inner.session_busy() && operation != "logout" {
            return json!({ "ok": false, "error": "busy" });
        }
        match operation {
            "showWindow" => {
                let reply = self.command("show", json!({}), budget).await;
                if reply.is_ok() {
                    self.inner.set_windows_visible(true);
                }
                reply_to_value(reply)
            }
            "hideWindow" => {
                let reply = self.command("hide", json!({}), budget).await;
                if reply.is_ok() {
                    self.inner.set_windows_visible(false);
                }
                reply_to_value(reply)
            }
            "logout" => self.logout(budget).await,
            _ => {
                let arrival = self.pin_before(operation);
                let result = self.dispatch_operation(operation, params, budget).await;
                self.pin_after(operation, &result, arrival);
                if operation == "accountStatus"
                    && result.get("ok").and_then(Value::as_bool) == Some(true)
                {
                    self.align_storefront(&result, budget).await
                } else {
                    result
                }
            }
        }
    }

    async fn dispatch_operation(&self, operation: &str, params: &Value, budget: Duration) -> Value {
        let playback = PLAYBACK_COMMANDS.contains(&operation);
        let foreground = operation == "playbackStatus" || (playback && operation != "prepareNext");
        if !self.inner.try_enter_running(foreground) {
            return json!({ "ok": false, "error": "busy" });
        }
        let revision = if operation == "playSong" || operation == "playStation" {
            self.inner.bump_play_revision()
        } else {
            self.inner.play_revision()
        };
        let result = if playback {
            // 播放命令串行执行：后来的起播不能被上一条 `play` 的半截覆盖。
            let _guard = self.inner.chain.lock().await;
            if operation == "prepareNext" && self.inner.play_revision() != revision {
                json!({ "ok": false, "error": "stale-request" })
            } else {
                self.evaluate_operation(operation, params, budget).await
            }
        } else {
            self.evaluate_operation(operation, params, budget).await
        };
        self.inner.leave_running();
        result
    }

    async fn evaluate_operation(&self, operation: &str, params: &Value, budget: Duration) -> Value {
        match self
            .command_with(
                "evaluate",
                |id| json!({ "expression": request_expression(id, operation, params) }),
                budget,
            )
            .await
        {
            // `evaluate` 的 `data` 就是页面返回的那个 `{ok,data|error}` 对象。
            Ok(data) => data,
            Err(error) => json!({ "ok": false, "error": error }),
        }
    }

    /// `companionClient` 里的登出序列：停页 → 清会话 → 回首页。
    async fn logout(&self, budget: Duration) -> Value {
        self.inner.set_session_busy(true);
        self.pin_release();
        let stopped = self.navigate("about:blank", budget).await.is_ok();
        let cleared = stopped && self.command("clear", json!({}), budget).await.is_ok();
        let loaded = cleared
            && self
                .navigate("https://music.apple.com/", budget)
                .await
                .is_ok();
        self.inner.set_session_busy(false);
        if loaded {
            json!({ "ok": true, "data": {} })
        } else {
            self.inner.disconnect();
            json!({ "ok": false, "error": "request-failed" })
        }
    }

    /// `accountStatus` 成功后把页面挪到账号所在的区域。
    ///
    /// 登录窗口可见时不动：那一刻换页会把 Apple 的收尾页面和刚建立的会话一起扔掉。
    async fn align_storefront(&self, result: &Value, budget: Duration) -> Value {
        let Some(store) = result
            .get("data")
            .and_then(|data| data.get("storefront"))
            .and_then(Value::as_str)
        else {
            return result.clone();
        };
        if !is_store_id(store) || self.inner.windows_visible() || self.inner.is_kept_away(store) {
            return result.clone();
        }
        let current = self.inner.document_url();
        let Some(target) = storefront_target(&current, store) else {
            return result.clone();
        };
        if self.navigate(&target, budget).await.is_err() {
            return json!({ "ok": false, "error": "not-ready" });
        }
        let landed = self.inner.document_url();
        if let Some(page) = page_storefront(&landed) {
            // Apple 从大陆地址把页面判回 /cn：再跳一次只会重载并打断播放，记下来不再试。
            if page != store {
                self.inner.keep_away(store);
            }
        }
        result.clone()
    }

    async fn navigate(&self, url: &str, budget: Duration) -> Reply {
        self.command("navigate", json!({ "url": url }), budget)
            .await
    }

    // ── 起播可见性 pin（`createVisibilityPin`）────────────────────────────

    fn pin_before(&self, operation: &str) -> PinArrival {
        let mut pin = self.inner.pin();
        let arrival = PinArrival {
            ticket: 0,
            latest: pin.latest,
            settled: pin.settled,
        };
        if !STARTS.contains(&operation) {
            return arrival;
        }
        pin.latest += 1;
        pin.previous = None;
        let ticket = pin.latest;
        if !pin.supported {
            return PinArrival {
                ticket,
                latest: pin.latest,
                settled: pin.settled,
            };
        }
        pin.pinned = true;
        let latest = pin.latest;
        let settled = pin.settled;
        drop(pin);
        // 先发 keepVisible 再发页内求值：宿主按顺序处理，页面在起播前就已经可见。
        self.pin_command(true);
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(PIN_LIMIT_MS)).await;
            release_pin_ticket(&inner, ticket);
        });
        PinArrival {
            ticket,
            latest,
            settled,
        }
    }

    fn pin_after(&self, operation: &str, result: &Value, arrival: PinArrival) {
        if STARTS.contains(&operation) {
            let mut pin = self.inner.pin();
            if arrival.ticket > pin.settled {
                pin.settled = arrival.ticket;
            }
            let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
            let retried = matches!(
                result.get("error").and_then(Value::as_str),
                Some("not-ready") | Some("busy")
            );
            let release = !ok && !retried && arrival.ticket == pin.latest;
            drop(pin);
            if release {
                self.pin_release();
            }
            return;
        }
        match operation {
            "pause" => {
                let latest = self.inner.pin().latest;
                if arrival.latest == latest {
                    self.pin_release();
                }
            }
            "playbackStatus" => {
                let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
                let latest = self.inner.pin().latest;
                if !ok {
                    // 页面把最新一次起播报成播放失败：不必再钉着页面。
                    if result.get("error").and_then(Value::as_str) == Some("playback-failed")
                        && arrival.latest == latest
                        && arrival.settled == latest
                    {
                        self.pin_release();
                    }
                    return;
                }
                let data = result.get("data").cloned().unwrap_or(Value::Null);
                let playing = data.get("isPlaying").and_then(Value::as_bool) == Some(true);
                let live = data.get("live").and_then(Value::as_bool) == Some(true);
                let position = data
                    .get("positionMs")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let mut pin = self.inner.pin();
                if !playing {
                    pin.previous = None;
                    return;
                }
                // 连续两次 playing 且位置在走才算"真的出声"：一次可能是 MusicKit 的假启动。
                let moving = pin
                    .previous
                    .is_some_and(|previous| live || position > previous);
                pin.previous = Some(if live { 0.0 } else { position });
                drop(pin);
                if moving {
                    self.pin_release();
                }
            }
            _ => {}
        }
    }

    fn pin_release(&self) {
        let release = {
            let mut pin = self.inner.pin();
            if pin.pinned {
                pin.pinned = false;
                true
            } else {
                false
            }
        };
        if release {
            self.pin_command(false);
        }
    }

    fn pin_command(&self, active: bool) {
        let Some((_id, receiver)) = self
            .inner
            .dispatch_with("keepVisible", |_| json!({ "active": active }))
        else {
            return;
        };
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            let Ok(Ok(Err(error))) =
                tokio::time::timeout(Duration::from_millis(PIN_BUDGET_MS), receiver).await
            else {
                return;
            };
            // 宿主不认识这个控制：不再问，也不假装页面被钉住。
            if error == "invalid-request" {
                let mut pin = inner.pin();
                pin.supported = false;
                pin.pinned = false;
            }
        });
    }
}

fn release_pin_ticket(inner: &Arc<Inner>, ticket: u64) {
    let release = {
        let mut pin = inner.pin();
        if pin.latest == ticket && pin.pinned {
            pin.pinned = false;
            true
        } else {
            false
        }
    };
    if release {
        let _ = inner.dispatch_with("keepVisible", |_| json!({ "active": false }));
    }
}

fn reply_to_value(reply: Reply) -> Value {
    match reply {
        Ok(data) => json!({
            "ok": true,
            "data": if data.is_null() { json!({}) } else { data },
        }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// 页面地址所在的区域码（`companionStorefront.pageStorefront`）。
pub fn page_storefront(address: &str) -> Option<&str> {
    let rest = address.strip_prefix("https://music.apple.com/")?;
    let region = rest.split('/').next().unwrap_or("");
    if is_store_id(region) {
        Some(region)
    } else {
        None
    }
}

/// `companionStorefront.storefrontTarget`：页面要不要挪、挪到哪。
pub fn storefront_target(current_url: &str, storefront: &str) -> Option<String> {
    if !is_store_id(storefront) {
        return None;
    }
    let current = page_storefront(current_url)?;
    if current == storefront {
        return None;
    }
    Some(format!("https://music.apple.com/{storefront}/"))
}

fn is_store_id(value: &str) -> bool {
    value.len() == 2 && value.bytes().all(|byte| byte.is_ascii_lowercase())
}

// ── 进程与管道 ────────────────────────────────────────────────────────────

impl Inner {
    fn status(&self) -> MutexGuard<'_, Status> {
        self.status
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn pin(&self) -> MutexGuard<'_, PinState> {
        self.pin.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn document_url(&self) -> String {
        self.status().document.url.clone()
    }

    fn windows_visible(&self) -> bool {
        self.windows_visible.load(Ordering::SeqCst)
    }

    fn set_windows_visible(&self, visible: bool) {
        self.windows_visible.store(visible, Ordering::SeqCst);
    }

    fn session_busy(&self) -> bool {
        self.session_busy.load(Ordering::SeqCst)
    }

    fn set_session_busy(&self, busy: bool) {
        self.session_busy.store(busy, Ordering::SeqCst);
    }

    fn is_kept_away(&self, storefront: &str) -> bool {
        self.kept_away
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .contains(storefront)
    }

    fn keep_away(&self, storefront: &str) {
        self.kept_away
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(storefront.to_string());
    }

    fn play_revision(&self) -> u64 {
        self.play_revision.load(Ordering::SeqCst)
    }

    fn bump_play_revision(&self) -> u64 {
        self.play_revision.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// `createRequestDispatcher` 的 `running` 上限：前台 4、后台 2。
    fn try_enter_running(&self, foreground: bool) -> bool {
        let limit = if foreground { 4 } else { 2 };
        if self.running.load(Ordering::SeqCst) >= limit {
            return false;
        }
        self.running.fetch_add(1, Ordering::SeqCst);
        true
    }

    fn leave_running(&self) {
        self.running.fetch_sub(1, Ordering::SeqCst);
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<u64, tokio::sync::oneshot::Sender<Reply>>> {
        self.pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn stdin(&self) -> MutexGuard<'_, Option<ChildStdin>> {
        self.stdin
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn is_connected(&self) -> bool {
        self.status().connected
    }

    /// 起一次宿主（`companionClient.start()`）。已连上的直接复用；进程死了的换新的。
    fn ensure_started(self: &Arc<Self>) -> bool {
        if self.is_connected() {
            return true;
        }
        let mut slot = self
            .child
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        // 进程还活着就复用（`connected` 还没置的那种刚 spawn 完的，让调用方再等一轮）。
        if matches!(slot.as_mut().map(|child| child.try_wait()), Some(Ok(None))) {
            return true;
        }
        *slot = None;
        if !self.paths.executable_ready() {
            return false;
        }
        if let Err(error) = std::fs::create_dir_all(&self.paths.profile) {
            // 建不出 profile 就是起不来；原因留在诊断位，行为与"没有 exe"一致。
            self.status().last_diagnostic = Some(format!("profile-create-failed: {error}"));
            return false;
        }
        let spawned = Command::new(&self.paths.executable)
            .arg(format!("--profile={}", self.paths.profile.display()))
            .arg(format!("--store={}", self.paths.store_id()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                self.status().last_diagnostic = Some(format!("spawn-failed: {error}"));
                return false;
            }
        };
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        *slot = Some(child);
        *self.stdin() = stdin;
        {
            let mut status = self.status();
            status.connected = true;
            status.document = DocumentState {
                generation: 0,
                ready: false,
                url: "about:blank".to_string(),
            };
        }
        drop(slot);
        if let Some(stdout) = stdout {
            spawn_reader(Arc::clone(self), stdout);
        }
        true
    }

    /// 写一行并挂上等待（`nativeSpawn.cjs` 的 `command()` 前半段）。
    ///
    /// 返回 `None` 的三种情况与 JS 相同：通道已断、在飞请求 ≥ 16、写管道失败。
    /// 写一行并挂上等待（`nativeSpawn.cjs` 的 `command()` 前半段）。
    ///
    /// 字段可以由分配到的 id 决定 —— 页内表达式里的 `request.id` 与宿主那一行的 `id`
    /// 必须是同一个（JS 的 `requestExpression` 就是这么拿的），否则排查时对不上。
    ///
    /// 返回 `None` 的三种情况与 JS 相同：通道已断、在飞请求 ≥ 16、写管道失败。
    fn dispatch_with<F>(
        &self,
        operation: &str,
        fields: F,
    ) -> Option<(u64, tokio::sync::oneshot::Receiver<Reply>)>
    where
        F: FnOnce(&str) -> Value,
    {
        if self.pending().len() >= MAX_PENDING {
            return None;
        }
        let id = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let name = format!("native_{id}");
        let mut payload = match fields(&name) {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        payload.insert("id".to_string(), json!(name));
        payload.insert("operation".to_string(), json!(operation));
        let Ok(text) = serde_json::to_string(&Value::Object(payload)) else {
            return None;
        };
        // 🔴 换行是协议的一部分：宿主按 `\n` 切行（`jsonLineProtocol.cs` 的 `Read`），
        // 少了它宿主会一直等下一段字符，父进程只能等到超时 —— 而且没有任何错误可看。
        let line = format!("{text}\n");
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.pending().insert(id, sender);
        let written = {
            let mut slot = self.stdin();
            match slot.as_mut() {
                Some(stdin) => stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.flush())
                    .is_ok(),
                None => false,
            }
        };
        if !written {
            self.forget(id);
            return None;
        }
        Some((id, receiver))
    }

    /// 放弃一条等待（超时后调用）。已经在 `on_message` 里取走的不会重复移除。
    fn forget(&self, id: u64) {
        self.pending().remove(&id);
    }

    /// 处理宿主的一行输出（读线程调用）。
    fn on_line(&self, line: &str) {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let Some(event) = message.get("event").and_then(Value::as_str) {
            match event {
                "document" => {
                    let mut status = self.status();
                    if let Some(generation) = message.get("generation").and_then(Value::as_u64) {
                        status.document.generation = generation;
                    }
                    if let Some(ready) = message.get("ready").and_then(Value::as_bool) {
                        status.document.ready = ready;
                    }
                    if let Some(url) = message.get("url").and_then(Value::as_str) {
                        status.document.url = url.to_string();
                    }
                }
                "diagnostic" => {
                    self.status().last_diagnostic = message
                        .get("code")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                _ => {}
            }
            return;
        }
        let Some(id) = message.get("id").and_then(Value::as_str) else {
            return;
        };
        let Ok(numeric) = id.trim_start_matches("native_").parse::<u64>() else {
            return;
        };
        let Some(sender) = self.pending().remove(&numeric) else {
            return;
        };
        let reply = if message.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(message.get("data").cloned().unwrap_or(Value::Null))
        } else {
            Err(message
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("request-failed")
                .to_string())
        };
        let _ = sender.send(reply);
    }

    /// 读线程见到 EOF / 出错（宿主退出）——所有在飞的请求都算断线。
    fn on_eof(&self) {
        self.status().connected = false;
        let senders: Vec<_> = self.pending().drain().map(|(_, sender)| sender).collect();
        for sender in senders {
            let _ = sender.send(Err("disconnected".to_string()));
        }
    }

    /// 断开通道（`nativeSpawn.cjs` 的 `bridge.disconnect()`）。
    ///
    /// 先关 stdin —— 宿主读到 EOF 会自己 `Stop()`；1.5s 后还没退就强杀。
    fn disconnect(&self) {
        self.status().connected = false;
        // 关 stdin 触发宿主的 EOF 退出。
        let _ = self.stdin().take();
        if let Some(mut child) = self
            .child
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
        {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(KILL_AFTER_MS));
                let _ = child.kill();
                let _ = child.wait();
            });
        }
        let senders: Vec<_> = self.pending().drain().map(|(_, sender)| sender).collect();
        for sender in senders {
            let _ = sender.send(Err("disconnected".to_string()));
        }
    }
}

fn spawn_reader(inner: Arc<Inner>, stdout: ChildStdout) {
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(text) if !text.is_empty() => inner.on_line(&text),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        inner.on_eof();
    });
}

// ── 页内表达式 ────────────────────────────────────────────────────────────

/// `companionRequests.cjs` 的 `requestExpression(request)` 的逐字节等价物。
///
/// 六个函数源码来自 `apple_music_page`（生成物），所以页面里跑的就是 JS 写的同一份逻辑。
pub fn request_expression(id: &str, operation: &str, params: &Value) -> String {
    let request = Value::Object({
        let mut map = Map::new();
        map.insert("id".to_string(), json!(id));
        map.insert("operation".to_string(), json!(operation));
        map.insert("params".to_string(), params.clone());
        map
    });
    let payload = serde_json::to_string(&request).unwrap_or_else(|_| "{}".to_string());
    format!(
        "({READ_FROM_PAGE})({payload}, ({CONTROL_QUEUE}), ({UPDATE_FAVORITE}), ({ADD_PLAYLIST_TRACKS}), ({READ_PERSONAL_STATION}), ({ALIGN_STOREFRONT}))"
    )
}

// ── 参数校验（`validateRequest` 的全部分支）───────────────────────────────

/// 把渲染层传的 `args` 规整成页面要的 `params`；不合法回 `None`
/// （JS 里是 `validateRequest` 返回 `null` → `{ok:false,error:"invalid-request"}`）。
pub fn params_for(operation: &str, args: &Value) -> Option<Value> {
    let empty = json!({});
    let args = if args.is_object() { args } else { &empty };
    let field = |name: &str| args.get(name);
    // 分页参数：缺省 0/25，上限 100000/100（`Number.isSafeInteger` + 区间）。
    let grid = || -> Option<Value> {
        let offset = js_safe_integer(field("offset")).unwrap_or(0);
        let limit = js_safe_integer(field("limit")).unwrap_or(25);
        if !(0..=100_000).contains(&offset) || !(1..=100).contains(&limit) {
            return None;
        }
        Some(json!({ "offset": offset, "limit": limit }))
    };
    match operation {
        "showWindow" | "hideWindow" | "warm" | "logout" | "accountStatus" | "pause" | "resume"
        | "playbackStatus" => Some(json!({})),
        "stations" => Some(json!({ "limit": 20, "offset": 0 })),
        "station" | "playStation" => {
            let station_id = field("stationId")?.as_str()?;
            if !prefixed_id(station_id, "ra.", 196) {
                return None;
            }
            Some(json!({ "stationId": station_id, "limit": 1, "offset": 0 }))
        }
        "personalFm" => Some(json!({ "limit": 2, "offset": 0 })),
        "seek" => {
            let seconds = seconds_value(field("seconds"))?;
            Some(json!({ "seconds": seconds }))
        }
        "setVolume" => {
            let volume = field("volume")?.as_f64()?;
            if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
                return None;
            }
            Some(json!({ "volume": json_number(volume) }))
        }
        "addPlaylistTracks" => {
            let playlist_id = field("playlistId")?.as_str()?;
            if !prefixed_id(playlist_id, "p.", 198) {
                return None;
            }
            let ids = field("catalogIds")?.as_array()?;
            if ids.is_empty() || ids.len() > 100 {
                return None;
            }
            let mut catalog_ids: Vec<&str> = Vec::new();
            for id in ids {
                let id = id.as_str()?;
                if !is_digits(id, 40) {
                    return None;
                }
                if !catalog_ids.contains(&id) {
                    catalog_ids.push(id);
                }
            }
            Some(json!({ "playlistId": playlist_id, "catalogIds": catalog_ids }))
        }
        "resolveSong" => {
            let song_id = field("songId")?.as_str()?;
            if !prefixed_id(song_id, "i.", 198) {
                return None;
            }
            Some(json!({ "songId": song_id }))
        }
        "likeSong" => {
            let catalog_id = field("catalogId")?.as_str()?;
            if !is_digits(catalog_id, 40) {
                return None;
            }
            let liked = field("liked")?.as_bool()?;
            Some(json!({ "catalogId": catalog_id, "liked": liked }))
        }
        "prepareNext" => {
            let catalog_id = field("catalogId")?.as_str()?;
            if !is_digits(catalog_id, 40) {
                return None;
            }
            let next = field("nextIds")?.as_array()?;
            if next.len() > 2 {
                return None;
            }
            let mut next_ids: Vec<&str> = Vec::new();
            for id in next {
                let id = id.as_str()?;
                if !is_digits(id, 40) || id == catalog_id || next_ids.contains(&id) {
                    return None;
                }
                next_ids.push(id);
            }
            Some(json!({ "catalogId": catalog_id, "nextIds": next_ids }))
        }
        "playSong" => {
            let catalog_id = field("catalogId")?.as_str()?;
            if !is_digits(catalog_id, 40) {
                return None;
            }
            let start_sec = match field("startSec") {
                None => json!(0),
                Some(value) => seconds_value(Some(value))?,
            };
            let mut params = Map::new();
            params.insert("catalogId".to_string(), json!(catalog_id));
            params.insert("startSec".to_string(), start_sec);
            if let Some(key) = field("requestKey") {
                let key = key.as_str()?;
                if !is_request_key(key) {
                    return None;
                }
                params.insert("requestKey".to_string(), json!(key));
            }
            if let Some(adopt) = field("adoptCurrent") {
                let adopt = adopt.as_bool()?;
                if adopt {
                    params.insert("adoptCurrent".to_string(), json!(true));
                }
            }
            Some(Value::Object(params))
        }
        "lyrics" => {
            let song_id = field("songId")?.as_str()?;
            if !is_resource_id(song_id) {
                return None;
            }
            Some(json!({ "songId": song_id }))
        }
        "search" => {
            let query = field("query")?.as_str()?.trim().to_string();
            // JS 用 `query.length`（UTF-16 码元）算上限，emoji 与 200 的边界差一位。
            if query.is_empty() || query.encode_utf16().count() > 200 {
                return None;
            }
            let mut value = grid()?;
            value["query"] = json!(query);
            Some(value)
        }
        "playlists" | "libraryAlbums" | "librarySongs" => grid(),
        "playlistTracks" | "playlistTrackCount" | "libraryAlbumTracks" => {
            let key = if operation == "libraryAlbumTracks" {
                "albumId"
            } else {
                "playlistId"
            };
            let prefix = if operation == "libraryAlbumTracks" {
                "l."
            } else {
                "p."
            };
            let id = field(key)?.as_str()?;
            if !prefixed_id(id, prefix, 198) {
                return None;
            }
            let mut value = grid()?;
            value[key] = json!(id);
            Some(value)
        }
        "songOriginal" | "catalogSong" | "catalogAlbum" | "catalogArtist" => {
            let catalog_id = field("catalogId")?.as_str()?;
            if !is_digits(catalog_id, 40) {
                return None;
            }
            Some(json!({ "catalogId": catalog_id }))
        }
        "catalogAlbumTracks" | "catalogArtistSongs" | "catalogArtistAlbums" => {
            let catalog_id = field("catalogId")?.as_str()?;
            if !is_digits(catalog_id, 40) {
                return None;
            }
            let mut value = grid()?;
            value["catalogId"] = json!(catalog_id);
            Some(value)
        }
        _ => None,
    }
}

fn json_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn seconds_value(value: Option<&Value>) -> Option<Value> {
    let number = value?.as_f64()?;
    if !number.is_finite() || !(0.0..=604_800.0).contains(&number) {
        return None;
    }
    Some(json_number(number))
}

fn is_digits(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn prefixed_id(value: &str, prefix: &str, max: usize) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|rest| is_resource_id_rest(rest, max))
}

fn is_resource_id_rest(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn is_request_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn js_safe_integer(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_f64()?;
    if !number.is_finite() || number.fract() != 0.0 {
        return None;
    }
    // Number.isSafeInteger 的上界；超出后 JS 也不认（这里退化成 None → 走默认值）。
    if number.abs() > 9_007_199_254_740_991.0 {
        return None;
    }
    Some(number as i64)
}

/// `RESOURCE_ID`：`^[a-zA-Z0-9._-]{1,200}$`。
fn is_resource_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= RESOURCE_ID_MAX
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> HostPaths {
        HostPaths {
            executable: PathBuf::from(r"C:\nonexistent\MineradioAppleMusicCompanion.exe"),
            profile: PathBuf::from(r"C:\data\apple-music-companion"),
        }
    }

    fn inner() -> Inner {
        Inner {
            paths: paths(),
            child: Mutex::new(None),
            stdin: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            status: Mutex::new(Status::default()),
            sequence: AtomicU64::new(0),
            windows_visible: AtomicBool::new(false),
            session_busy: AtomicBool::new(false),
            kept_away: Mutex::new(HashSet::new()),
            play_revision: AtomicU64::new(0),
            running: AtomicU32::new(0),
            chain: tokio::sync::Mutex::new(()),
            pin: Mutex::new(PinState::new()),
        }
    }

    #[test]
    fn store_id_matches_the_js_uuid_shape() {
        // `nativeSpawn.cjs` 把 sha256 前 32 位按 8-4-4-4-12 分组，宿主拿它当 named store。
        let id = paths().store_id();
        assert_eq!(id.len(), 36);
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(
            parts.iter().map(|part| part.len()).collect::<Vec<_>>(),
            vec![8, 4, 4, 4, 12]
        );
        assert!(id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-'));
        // 同一个 profile 必须稳定（两版共享会话靠它）。
        assert_eq!(id, paths().store_id());
    }

    #[test]
    fn params_default_offset_and_limit_like_validate_request() {
        let params = params_for("search", &json!({ "query": "  周杰伦  " })).unwrap();
        assert_eq!(
            params,
            json!({ "query": "周杰伦", "offset": 0, "limit": 25 })
        );
        // 页面用它拼 `limit=...&offset=...`，缺省值错了就是拉到另一页。
        let params = params_for("playlists", &json!({ "limit": 50, "offset": 100 })).unwrap();
        assert_eq!(params, json!({ "offset": 100, "limit": 50 }));
        let params = params_for(
            "playlistTracks",
            &json!({ "playlistId": "p.abc_1-2", "limit": 10 }),
        )
        .unwrap();
        assert_eq!(
            params,
            json!({ "playlistId": "p.abc_1-2", "offset": 0, "limit": 10 })
        );
        let params = params_for("lyrics", &json!({ "songId": "1440857781" })).unwrap();
        assert_eq!(params, json!({ "songId": "1440857781" }));
        let params = params_for(
            "playlistTrackCount",
            &json!({ "playlistId": "p.x", "limit": 1, "offset": 0 }),
        )
        .unwrap();
        assert_eq!(
            params,
            json!({ "playlistId": "p.x", "offset": 0, "limit": 1 })
        );
    }

    #[test]
    fn params_reject_the_shapes_validate_request_rejects() {
        // `limit` 区间是 1..100（搜索与歌单同一套 clamp）。
        assert!(params_for("playlists", &json!({ "limit": 101 })).is_none());
        assert!(params_for("playlists", &json!({ "limit": 0 })).is_none());
        assert!(params_for("search", &json!({ "query": "   " })).is_none());
        // 201 个字符：JS 的 `query.length > 200` 也是按 UTF-16 码元算，中文各占 1。
        assert!(params_for("search", &json!({ "query": "字".repeat(201) })).is_none());
        // `Resources` 只收 `[A-Za-z0-9._-]`，`i.eoD8V5gfMbAPzJG` 是它的典型形状。
        assert!(params_for("lyrics", &json!({ "songId": "i.eo D8" })).is_none());
        assert!(params_for("lyrics", &json!({ "songId": "" })).is_none());
        // 播放类命令现在也受理，但参数形状不对照样拒绝。
        assert!(params_for("playSong", &json!({ "catalogId": "12a" })).is_none());
        assert!(params_for(
            "playSong",
            &json!({ "catalogId": "1", "startSec": 604_801 })
        )
        .is_none());
        assert!(params_for(
            "playSong",
            &json!({ "catalogId": "1", "requestKey": "bad key" })
        )
        .is_none());
        assert!(params_for(
            "prepareNext",
            &json!({ "catalogId": "1", "nextIds": ["1"] })
        )
        .is_none());
        assert!(params_for(
            "prepareNext",
            &json!({ "catalogId": "1", "nextIds": ["2", "2"] })
        )
        .is_none());
        assert!(params_for("setVolume", &json!({ "volume": 1.01 })).is_none());
        assert!(params_for("seek", &json!({ "seconds": -1 })).is_none());
        assert!(params_for("station", &json!({ "stationId": "ra." })).is_none());
        assert!(params_for(
            "addPlaylistTracks",
            &json!({ "playlistId": "p.x", "catalogIds": [] })
        )
        .is_none());
        // 不认识的操作仍然拒绝。
        assert!(params_for("definitely-not-an-operation", &json!({})).is_none());
    }

    #[test]
    fn params_cover_the_playback_and_library_operations() {
        assert_eq!(
            params_for("playSong", &json!({ "catalogId": "6784560665" })).unwrap(),
            json!({ "catalogId": "6784560665", "startSec": 0 })
        );
        let play = params_for(
            "playSong",
            &json!({ "catalogId": "1", "startSec": 12.5, "requestKey": "abc-1", "adoptCurrent": true }),
        )
        .unwrap();
        assert_eq!(play["startSec"], json!(12.5));
        assert_eq!(play["requestKey"], json!("abc-1"));
        assert_eq!(play["adoptCurrent"], json!(true));
        assert_eq!(
            params_for(
                "prepareNext",
                &json!({ "catalogId": "1", "nextIds": ["2", "3"] })
            )
            .unwrap(),
            json!({ "catalogId": "1", "nextIds": ["2", "3"] })
        );
        assert_eq!(
            params_for(
                "addPlaylistTracks",
                &json!({ "playlistId": "p.a", "catalogIds": ["1", "1", "2"] })
            )
            .unwrap(),
            json!({ "playlistId": "p.a", "catalogIds": ["1", "2"] })
        );
        assert_eq!(
            params_for("station", &json!({ "stationId": "ra.123" })).unwrap(),
            json!({ "stationId": "ra.123", "limit": 1, "offset": 0 })
        );
        assert_eq!(
            params_for("personalFm", &json!({})).unwrap(),
            json!({ "limit": 2, "offset": 0 })
        );
        assert_eq!(params_for("showWindow", &json!({})).unwrap(), json!({}));
        assert_eq!(
            params_for(
                "libraryAlbumTracks",
                &json!({ "albumId": "l.abc", "limit": 7 })
            )
            .unwrap(),
            json!({ "albumId": "l.abc", "offset": 0, "limit": 7 })
        );
        assert_eq!(
            params_for("likeSong", &json!({ "catalogId": "42", "liked": true })).unwrap(),
            json!({ "catalogId": "42", "liked": true })
        );
        assert_eq!(
            params_for("seek", &json!({ "seconds": 90 })).unwrap(),
            json!({ "seconds": 90 })
        );
        assert_eq!(
            params_for("setVolume", &json!({ "volume": 0.35 })).unwrap(),
            json!({ "volume": 0.35 })
        );
        assert_eq!(
            params_for("search", &json!({ "query": " a " })).unwrap(),
            json!({ "offset": 0, "limit": 25, "query": "a" })
        );
    }

    #[test]
    fn storefront_navigation_matches_companion_storefront() {
        // 已在该区：不动。
        assert_eq!(
            storefront_target("https://music.apple.com/cn/browse", "cn"),
            None
        );
        assert_eq!(
            storefront_target("https://music.apple.com/cn/browse", "jp"),
            Some("https://music.apple.com/jp/".to_string())
        );
        // 不在 Apple Music 页面（比如刚启动的 about:blank）就不猜。
        assert_eq!(storefront_target("about:blank", "jp"), None);
        assert_eq!(storefront_target("https://example.com/jp/", "jp"), None);
        // 区域码只认两位小写。
        assert_eq!(storefront_target("https://music.apple.com/cn/", "CN"), None);
        assert_eq!(
            page_storefront("https://music.apple.com/jp/browse"),
            Some("jp")
        );
        assert_eq!(page_storefront("https://music.apple.com/"), None);
    }

    #[test]
    fn request_expression_embeds_the_generated_function_sources() {
        let expression = request_expression(
            "native_7",
            "search",
            &json!({ "query": "a", "offset": 0, "limit": 3 }),
        );
        // 六个函数一个都不能少：页面里少一个就是 ReferenceError，表现是"点歌没反应"。
        for source in [
            READ_FROM_PAGE,
            CONTROL_QUEUE,
            UPDATE_FAVORITE,
            ADD_PLAYLIST_TRACKS,
            READ_PERSONAL_STATION,
            ALIGN_STOREFRONT,
        ] {
            assert!(expression.contains(source), "表达式里缺一段函数源码");
        }
        assert!(expression.starts_with("(async function readFromPage("));
        assert!(
            expression.contains(r#""id":"native_7""#),
            "id 必须是宿主认的那个形状"
        );
        assert!(expression.contains(r#""operation":"search""#));
        // 键序不重要（页内按名取），逐个字段断言即可 —— `serde_json` 的 `Map` 会不会
        // 排序取决于 workspace 有没有开 `preserve_order`，这里不赌那个。
        for fragment in [r#""limit":3"#, r#""offset":0"#, r#""query":"a""#] {
            assert!(expression.contains(fragment), "params 里缺 {fragment}");
        }
        // 宿主对单条表达式有 100 KB 上限，超了会直接回 not-ready 且看不出原因。
        assert!(
            expression.len() < MAX_EXPRESSION_BYTES,
            "表达式 {} 字节超过宿主的 100 KB 上限",
            expression.len()
        );
    }

    #[test]
    fn replies_resolve_only_their_own_request() {
        let inner = inner();
        let (first, first_rx) = tokio::sync::oneshot::channel();
        let (second, second_rx) = tokio::sync::oneshot::channel();
        inner.pending().insert(1, first);
        inner.pending().insert(2, second);
        inner.on_line(r#"{"id":"native_2","ok":true,"data":{"items":[]}}"#);
        assert_eq!(
            second_rx.blocking_recv().unwrap(),
            Ok(json!({ "items": [] }))
        );
        assert!(inner.pending().contains_key(&1), "别把别人的等待一起解掉");
        inner.on_line(r#"{"id":"native_1","ok":false,"error":"auth-required"}"#);
        assert_eq!(
            first_rx.blocking_recv().unwrap(),
            Err("auth-required".to_string())
        );
        assert!(inner.pending().is_empty());
    }

    #[test]
    fn document_events_move_the_generation_and_url() {
        let inner = inner();
        inner.on_line(r#"{"event":"document","generation":3,"ready":true,"url":"https://music.apple.com/cn/browse"}"#);
        let document = inner.status().document.clone();
        assert_eq!(document.generation, 3);
        assert!(document.ready);
        assert_eq!(document.url, "https://music.apple.com/cn/browse");
        // 诊断码只记最后一个，不参与判定。
        inner.on_line(r#"{"event":"diagnostic","code":"environment-ready"}"#);
        assert_eq!(
            inner.status().last_diagnostic.as_deref(),
            Some("environment-ready")
        );
    }

    #[test]
    fn eof_fails_every_pending_request_as_disconnected() {
        let inner = inner();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        inner.pending().insert(9, sender);
        inner.on_eof();
        assert_eq!(
            receiver.blocking_recv().unwrap(),
            Err("disconnected".to_string())
        );
        assert!(inner.pending().is_empty());
        assert!(!inner.is_connected());
    }

    #[test]
    fn dispatch_without_a_channel_is_reported_as_disconnected() {
        let inner = inner();
        assert!(inner
            .dispatch_with("evaluate", |_| json!({ "expression": "1" }))
            .is_none());
        assert!(inner.pending().is_empty(), "写不出去就不能留等待");
    }
}
