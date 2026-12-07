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
//! # 这一层只做「读」
//!
//! `/api/apple-music/*` 六条路由只走五个读操作（`search` / `playlists` /
//! `playlistTracks` / `playlistTrackCount` / `lyrics`）。播放、账号、电台、登录窗口都是
//! 渲染层的桥（`appleMusicRequest`），不走服务端。所以这里**刻意没搬**
//! `nativeSpawn.cjs` 的三件事：起播可见性（`keepVisible`）、播放串行链（只对
//! `PLAYBACK_COMMANDS` 排队）、`prepareNext` 的代次淘汰。接播放时得补回来。
//!
//! # 与 JS 的两处有意偏差（写进 `docs/STATUS.md`）
//!
//! 1. **超时直接换进程，不先换文档**。JS 读超时先 `navigate(about:blank)` + 回首页把
//!    页面救回来（`recover()`），救不回才断开。这里直接断开通道、下次请求重新 spawn ——
//!    profile 在磁盘上，重 spawn 不丢会话，只是页面重载；也少一条「导航失败会让宿主
//!    整个退出」的路径。
//! 2. **没有 `READ_TIMEOUT_STRIKES` 的计数**。JS 那个 3 次计数是给「窗口可见时别换掉
//!    用户正在填的登录表单」用的；服务端这一侧不驱动登录窗口，超时就从简。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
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
    /// 开发树与打包产物各自的候选位置（`nativePaths.cjs` 的同一条链）。
    ///
    /// - `MINERADIO_APPLE_MUSIC_NATIVE` 覆盖可执行文件（必须是绝对路径）；
    /// - `MINERADIO_APPLE_MUSIC_PROFILE` 覆盖 profile（同样是绝对路径）。
    pub fn resolve(project_root: &Path, user_data_dir: &Path) -> Self {
        let exe_name = "MineradioAppleMusicCompanion.exe";
        let executable = std::env::var_os("MINERADIO_APPLE_MUSIC_NATIVE")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
            .or_else(|| {
                let windows = project_root
                    .join("build")
                    .join("apple-music-native")
                    .join("windows");
                [
                    windows.join(exe_name),
                    windows
                        .join("bin")
                        .join("Release")
                        .join("net48")
                        .join(exe_name),
                ]
                .into_iter()
                .find(|candidate| candidate.is_file())
            })
            .or_else(|| {
                // 打包后：`<exe 同级>/resources/apple-music/windows/`（P5 的 beforePack 放进去）。
                let beside_exe = std::env::current_exe()
                    .ok()?
                    .parent()?
                    .join("resources")
                    .join("apple-music")
                    .join("windows");
                Some(beside_exe.join(exe_name))
            })
            .unwrap_or_else(|| {
                project_root
                    .join("build")
                    .join("apple-music-native")
                    .join("windows")
                    .join(exe_name)
            });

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

// ── 进程与管道 ────────────────────────────────────────────────────────────

impl Inner {
    fn status(&self) -> MutexGuard<'_, Status> {
        self.status
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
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

// ── 参数校验（`validateRequest` 的五个分支）───────────────────────────────

/// 把 `Requester` 收到的 `args` 规整成页面要的 `params`；不合法回 `None`
/// （JS 里是 `validateRequest` 返回 `null` → `{ok:false,error:"invalid-request"}`）。
///
/// 只搬这五个读操作的分支 —— 播放/收藏/歌单写入不在服务端这一层。
pub fn params_for(operation: &str, args: &Value) -> Option<Value> {
    let field = |name: &str| args.get(name);
    let offset = js_safe_integer(field("offset")).unwrap_or(0);
    let limit = js_safe_integer(field("limit")).unwrap_or(25);
    if !(0..=100_000).contains(&offset) || !(1..=100).contains(&limit) {
        return None;
    }
    match operation {
        "search" => {
            let query = field("query")?.as_str()?.trim().to_string();
            if query.is_empty() || query.chars().count() > 200 {
                return None;
            }
            Some(json!({ "query": query, "offset": offset, "limit": limit }))
        }
        "playlists" => Some(json!({ "offset": offset, "limit": limit })),
        "playlistTracks" | "playlistTrackCount" => {
            let playlist_id = field("playlistId")?.as_str()?;
            if !is_resource_id(playlist_id) {
                return None;
            }
            Some(json!({ "playlistId": playlist_id, "offset": offset, "limit": limit }))
        }
        "lyrics" => {
            let song_id = field("songId")?.as_str()?;
            if !is_resource_id(song_id) {
                return None;
            }
            Some(json!({ "songId": song_id }))
        }
        _ => None,
    }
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
        // 不是这几个读操作的一律不受理（播放命令不在服务端）。
        assert!(params_for("playSong", &json!({ "catalogId": "123" })).is_none());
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
