//! `server/spotify-cdp.js` 的传输与编排层：`readState` / `command` / `playTrack` / `status`。
//!
//! 表达式与曲名比对在 [`crate::spotify_cdp`]，注源码在 [`crate::spotify_cdp_bridge`]。
//! 这里只做「什么时候连、连上问什么、失败退到哪」—— 以及那几处只有读代码才看得见的时序。
//!
//! # 与 JS 的逐点对齐（改之前先读这一节）
//!
//! 1. **时钟是虚拟的**。JS 里有二十几处 `Date.now()`，逐处复刻没有意义；真正有语义的是
//!    「等了多久」。所以 [`CdpHost`] 只要求 `now_ms` 与 `sleep_ms`，回放时由脚本推进时钟。
//!    唯一要小心的是 **`sleep` 的参数与顺序**：`playTrack` 的四个阶段各有一套预算
//!    （页面就绪 12s / 搜索 9s / 确认 7s / 轮询 350ms），错一个就会提前放弃。
//! 2. **`readState` 是三档兜底**：桥 → DOM → 缓存（10 秒内仍给旧状态）。失败文案取**最后**
//!    一个失败（DOM 失败会盖掉桥的），而且只在**变化时**写一条 `channel-miss`。
//! 3. **`command` 与 `playTrack` 的兜底顺序不同**。`command` 是「桥失败 → 试 DOM」；
//!    `playTrack` 是「ready → already → URI 点播 → DOM 搜索点击」，
//!    其中 URI 点播失败**不写回任何状态**，只在结果里留 `apiError`。
//! 4. **`fast` 只在「有 URI + 桥已经成功过一次」时生效**。首次接入仍要等页面就绪，
//!    否则「还没起来」会被误判成「点播被拒」。
//! 5. **`setPort` 会连 nonce 一起作废**。端口换了就是另一个客户端实例，旧的桥可能挂在
//!    上一轮进程上（`E_TOKEN`），必须重新注入。
//! 6. **返回值键序是比对的依据**。JS 里 `Object.assign` 改值不改位置，这里用
//!    `serde_json::Map`（`preserve_order`）逐个 `insert` 复刻同一语义，测试按
//!    `js_stringify` 逐字节比。

use std::cell::{Cell, RefCell};

use serde_json::{json, Map, Value};

use crate::js::{js_number, js_string, js_stringify, js_truthy, num};
use crate::spotify_cdp::{
    bridge_call_expression, command_expression, command_payload, pick_row_expression,
    state_expression, track_matches,
};
use crate::spotify_cdp_bridge::build_bridge_source;

// ── 常量：全部照抄 JS，改之前先确认那边没动 ──────────────────────────────────

/// 兜底端口：客户端如果是用户自己用 9222 启动的（或端口记忆文件被清理过），还能连上。
pub const DEFAULT_PORT: u16 = 9222;
/// 一次求值/建连的超时。
const REQUEST_TIMEOUT_MS: i64 = 3500;
/// 状态缓存窗口。轮询每 600ms 一次，700ms 内直接复用上一次结果。
const STATE_CACHE_MS: i64 = 700;

/// 探测失败后的冷却期。
///
/// CDP 端口没人监听时（本机 9222 还可能被防火墙丢弃 SYN，连接要等满超时），
/// 每次轮询都要烧掉两次 `REQUEST_TIMEOUT_MS`。前端 1s 一轮，请求很快就把浏览器
/// 的 6 条连接池占满，别的请求（包括用户点退出时的 `/api/logout`）全排队。
/// 失败后 2.5s 内直接回「不可用」，把轮询成本压到微秒级；真客户端随时可再探。
const MISS_BACKOFF_MS: i64 = 2_500;
/// 点播的搜索预算（敲字 + 等结果）。
const PLAY_SEARCH_TIMEOUT_MS: i64 = 9000;
/// 点播后的确认预算。
const PLAY_CONFIRM_TIMEOUT_MS: i64 = 7000;
/// 轮询间隔。
const PLAY_POLL_MS: i64 = 350;
/// 刚拉起的客户端要先渲染 xpui，这段时间 DOM 是空的。
const PLAY_READY_TIMEOUT_MS: i64 = 12000;
/// 断连后还能拿旧状态顶多久。
const STALE_WINDOW_MS: i64 = 10_000;
/// `status.available` 的窗口。
const AVAILABLE_WINDOW_MS: i64 = 15_000;

/// 「页面起来了吗」的探测表达式。
///
/// 注意结尾是 `}))()` 而不是 `})()` —— 这里包了两层（IIFE + JSON.stringify）。
const READY_EXPRESSION: &str = "(() => JSON.stringify({\n  ok: !!document.querySelector(\"[data-testid=\\\"search-input\\\"]\")\n}))()";

/// 搜索框的坐标。点它必须用真实鼠标事件（React 的受控输入只认真事件）。
const SEARCH_BOX_EXPRESSION: &str = "(() => {\n  const el = document.querySelector(\"[data-testid=\\\"search-input\\\"]\");\n  if (!el) return JSON.stringify({ ok: false });\n  const r = el.getBoundingClientRect();\n  return JSON.stringify({ ok: true, x: r.left + r.width / 2, y: r.top + r.height / 2 });\n})()";

// ── 注入点 ────────────────────────────────────────────────────────────────

/// 一次 CDP 会话。方法都是 `&mut self` —— CDP 的 pending 表本来就是有状态的。
#[allow(async_fn_in_trait)]
pub trait CdpSession {
    /// `Input.dispatchMouseEvent` / `Runtime.evaluate` 这类原始命令。
    async fn send(&mut self, method: &str, params: Value) -> Result<Value, String>;
    /// 求值并解析成 JSON。JS 侧 `evaluate` 已经把 `result.value` 解过一遍。
    async fn evaluate(&mut self, expression: &str) -> Result<Value, String>;
    /// 关闭。JS 是 `finally { session.close() }`，失败路径也会走到。
    fn close(&mut self);
}

/// 打开会话（JS 的 `openSession`：`/json/list` → WebSocket → 等 onopen）。
#[allow(async_fn_in_trait)]
pub trait CdpTransport {
    type Session: CdpSession;
    async fn open(&self, port: u16, timeout_ms: i64) -> Result<Self::Session, String>;
}

/// 时钟 / 睡眠 / 日志 / nonce。四样都不碰网络，回放时全部换成脚本。
#[allow(async_fn_in_trait)]
pub trait CdpHost {
    fn now_ms(&self) -> i64;
    /// 16 字节随机数的十六进制（32 字符）。进程内只取一次，之后复用。
    fn nonce(&self) -> String;
    /// `spotifyClientLog(event, fields)`。
    fn log(&self, event: &str, fields: Value);
    /// `setTimeout(resolve, Math.max(0, ms))`。
    async fn sleep_ms(&self, ms: i64);
}

// ── 主体 ──────────────────────────────────────────────────────────────────

/// `createSpotifyCdp()` 的等价物。
///
/// 所有可变字段都用内部可变性：方法签名一律 `&self`，这样 `transport.open()` 与
/// `host.now_ms()` 可以同时被借用（JS 那边本来就没有借用检查这一层）。
pub struct SpotifyCdp<H: CdpHost, T: CdpTransport> {
    host: H,
    transport: T,
    port: Cell<u16>,
    timeout_ms: i64,
    cached_state: RefCell<Option<Value>>,
    cached_at: Cell<i64>,
    last_success_at: Cell<i64>,
    last_error: RefCell<String>,
    last_command: RefCell<String>,
    last_command_at: Cell<i64>,
    last_play: RefCell<Option<Value>>,
    logged_channel_miss: RefCell<String>,
    logged_command_failure: RefCell<String>,
    bridge_nonce: RefCell<String>,
    bridge_mode: RefCell<&'static str>,
    last_bridge_inject_at: Cell<i64>,
    /// 探测失败后的冷却截止时刻；`read_state` 在冷却期内不再出网。
    backoff_until: Cell<i64>,
}

impl<H: CdpHost, T: CdpTransport> SpotifyCdp<H, T> {
    /// `initialPort` 非法时回落到 [`DEFAULT_PORT`]（JS 同样做一次范围检查）。
    pub fn new(host: H, transport: T, initial_port: Option<u16>) -> Self {
        let port = initial_port
            .filter(|value| *value >= 1)
            .unwrap_or(DEFAULT_PORT);
        Self {
            host,
            transport,
            port: Cell::new(port),
            timeout_ms: REQUEST_TIMEOUT_MS,
            cached_state: RefCell::new(None),
            cached_at: Cell::new(0),
            last_success_at: Cell::new(0),
            last_error: RefCell::new(String::new()),
            last_command: RefCell::new(String::new()),
            last_command_at: Cell::new(0),
            last_play: RefCell::new(None),
            logged_channel_miss: RefCell::new(String::new()),
            logged_command_failure: RefCell::new(String::new()),
            bridge_nonce: RefCell::new(String::new()),
            bridge_mode: RefCell::new("unknown"),
            last_bridge_inject_at: Cell::new(0),
            backoff_until: Cell::new(0),
        }
    }

    pub fn port(&self) -> u16 {
        self.port.get()
    }

    /// `setPort(next)`。`Number(next)` 的语义由 [`js_number`] 负责 ——
    /// 注意 `Number(true) === 1`，JS 会把它当成合法端口。
    pub fn set_port(&self, next: &Value) -> bool {
        let value = js_number(next);
        if !value.is_finite() || value.fract() != 0.0 || value < 1.0 || value > 65535.0 {
            return false;
        }
        let value = value as u16;
        if value == self.port.get() {
            return true;
        }
        self.port.set(value);
        // 端口换了 = 另一个客户端实例：旧状态、旧通道、旧 nonce 一起作废。
        *self.cached_state.borrow_mut() = None;
        self.cached_at.set(0);
        self.last_success_at.set(0);
        *self.last_error.borrow_mut() = String::new();
        *self.bridge_mode.borrow_mut() = "unknown";
        *self.bridge_nonce.borrow_mut() = String::new();
        self.backoff_until.set(0);
        true
    }

    /// `resetPort()`：回到兜底端口，兼容「用户自己用 9222 启动」的老实例。
    pub fn reset_port(&self) -> bool {
        if self.port.get() == DEFAULT_PORT {
            return false;
        }
        self.set_port(&json!(DEFAULT_PORT))
    }

    // ── 内部 ──────────────────────────────────────────────────────────

    fn ensure_bridge_nonce(&self) -> String {
        let mut nonce = self.bridge_nonce.borrow_mut();
        if nonce.is_empty() {
            *nonce = self.host.nonce();
        }
        nonce.clone()
    }

    fn note_channel_back(&self, mode: &str) {
        let missed = self.logged_channel_miss.borrow().clone();
        if missed.is_empty() {
            return;
        }
        self.host.log(
            "channel-ok",
            object(vec![
                ("port", json!(self.port.get())),
                ("mode", json!(mode)),
                ("after", json!(missed)),
            ]),
        );
        *self.logged_channel_miss.borrow_mut() = String::new();
    }

    fn remember_state(&self, state: &Value) -> Value {
        // `Object.assign({}, state, { receivedAt })`：原键序不变，receivedAt 追加。
        let mut map = match state {
            Value::Object(inner) => inner.clone(),
            _ => Map::new(),
        };
        map.insert("receivedAt".to_string(), num(self.host.now_ms() as f64));
        let merged = Value::Object(map);
        self.cached_at.set(self.host.now_ms());
        self.last_success_at.set(self.cached_at.get());
        self.backoff_until.set(0);
        *self.last_error.borrow_mut() = String::new();
        *self.cached_state.borrow_mut() = Some(merged.clone());
        merged
    }

    /// 一次 `withSession`：打开、执行、**无论成败都关**。
    async fn evaluate(&self, expression: &str) -> Result<Value, String> {
        let mut session = self
            .transport
            .open(self.port.get(), self.timeout_ms)
            .await?;
        let outcome = session.evaluate(expression).await;
        session.close();
        outcome
    }

    /// 桥调用：`NO_BRIDGE` / `E_TOKEN` 时重注入一次再试。
    async fn call_bridge(&self, method: &str, arg_json: Option<&str>) -> Result<Value, String> {
        let mut answer = self
            .evaluate(&bridge_call_expression(
                method,
                arg_json,
                &self.ensure_bridge_nonce(),
            ))
            .await?;
        let error = answer.get("error").map(js_string).unwrap_or_default();
        if error == "NO_BRIDGE" || error == "E_TOKEN" {
            let injected = self
                .evaluate(&build_bridge_source(&self.ensure_bridge_nonce()))
                .await?;
            self.last_bridge_inject_at.set(self.host.now_ms());
            if !is_true(injected.get("ok")) {
                let text = injected
                    .get("error")
                    .map(js_string)
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "SPOTIFY_CDP_NO_BRIDGE".to_string());
                return Err(text);
            }
            answer = self
                .evaluate(&bridge_call_expression(
                    method,
                    arg_json,
                    &self.ensure_bridge_nonce(),
                ))
                .await?;
        }
        Ok(answer)
    }

    // ── 对外 ──────────────────────────────────────────────────────────

    /// 只走桥的读取，不兜底。JS 把它单独导出了，`server.js` 有地方直接用。
    pub async fn read_state_via_api(&self) -> Result<Value, String> {
        let answer = self.call_bridge("read", None).await?;
        if !is_true(answer.get("ok")) {
            let text = answer
                .get("error")
                .map(js_string)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "SPOTIFY_CDP_BAD_STATE".to_string());
            return Err(text);
        }
        Ok(answer.get("state").cloned().unwrap_or(Value::Null))
    }

    /// 读状态：缓存 → 桥 → DOM → 旧缓存（10 秒内）。
    pub async fn read_state(&self, force: bool) -> Value {
        let now = self.host.now_ms();
        if !force
            && self.cached_state.borrow().is_some()
            && now - self.cached_at.get() < STATE_CACHE_MS
        {
            return object(vec![
                ("ok", json!(true)),
                ("available", json!(true)),
                ("cached", json!(true)),
                ("mode", json!(self.bridge_mode.borrow().to_string())),
                (
                    "state",
                    self.cached_state.borrow().clone().unwrap_or(Value::Null),
                ),
            ]);
        }

        // 冷却期内直连答案：不出网，避免把浏览器的连接池占满（见 `MISS_BACKOFF_MS`）。
        if !force && self.backoff_until.get() > now {
            let last_error = self.last_error.borrow().clone();
            if self.cached_state.borrow().is_some() && now - self.cached_at.get() < STALE_WINDOW_MS
            {
                return object(vec![
                    ("ok", json!(true)),
                    ("available", json!(true)),
                    ("cached", json!(true)),
                    ("stale", json!(true)),
                    ("error", json!(last_error)),
                    (
                        "state",
                        self.cached_state.borrow().clone().unwrap_or(Value::Null),
                    ),
                ]);
            }
            return object(vec![
                ("ok", json!(false)),
                ("available", json!(false)),
                ("error", json!(last_error)),
                ("state", Value::Null),
            ]);
        }

        // ① API 级：真值，毫秒级进度。
        //
        // 失败时丢掉这个错误：JS 里 `failure` 会被 DOM 那次覆盖，最终报的总是最后一个。
        let _api_failure = match self.read_state_via_api().await {
            Ok(state) => {
                *self.bridge_mode.borrow_mut() = "api";
                self.note_channel_back("api");
                let remembered = self.remember_state(&state);
                return object(vec![
                    ("ok", json!(true)),
                    ("available", json!(true)),
                    ("cached", json!(false)),
                    ("mode", json!("api")),
                    ("state", remembered),
                ]);
            }
            Err(error) => error,
        };

        // ② DOM 级：桥注入不了（页面结构变了 / 客户端版本不兼容）时的退路。
        let last_error = match self.evaluate(state_expression()).await {
            Ok(state) => {
                // 页面刚起来（或正在重载）时 DOM 是空的：这不是「读到一首空歌」。
                let has_progress = js_truthy(state.get("hasProgress").unwrap_or(&Value::Null));
                let title = js_string(state.get("title").unwrap_or(&Value::Null));
                if !has_progress && title.trim().is_empty() {
                    "SPOTIFY_CDP_BOOTING".to_string()
                } else {
                    *self.bridge_mode.borrow_mut() = "dom";
                    self.note_channel_back("dom");
                    let remembered = self.remember_state(&state);
                    return object(vec![
                        ("ok", json!(true)),
                        ("available", json!(true)),
                        ("cached", json!(false)),
                        ("mode", json!("dom")),
                        ("state", remembered),
                    ]);
                }
            }
            Err(error) => error,
        };
        *self.last_error.borrow_mut() = last_error.clone();
        if last_error != *self.logged_channel_miss.borrow() {
            *self.logged_channel_miss.borrow_mut() = last_error.clone();
            self.host.log(
                "channel-miss",
                object(vec![
                    ("port", json!(self.port.get())),
                    ("error", json!(last_error)),
                ]),
            );
        }

        // 短暂的断连不该让 UI 立刻闪成「未接入」；缓存还能用就继续给旧状态。
        if self.cached_state.borrow().is_some()
            && self.host.now_ms() - self.cached_at.get() < STALE_WINDOW_MS
        {
            return object(vec![
                ("ok", json!(true)),
                ("available", json!(true)),
                ("cached", json!(true)),
                ("stale", json!(true)),
                ("error", json!(last_error)),
                (
                    "state",
                    self.cached_state.borrow().clone().unwrap_or(Value::Null),
                ),
            ]);
        }
        self.backoff_until.set(self.host.now_ms() + MISS_BACKOFF_MS);
        object(vec![
            ("ok", json!(false)),
            ("available", json!(false)),
            ("error", json!(last_error)),
            ("state", Value::Null),
        ])
    }

    /// 执行一条播放指令：桥 → DOM。
    pub async fn command(&self, name: &str, payload: Option<&Value>) -> Value {
        let data = command_payload(name, payload);
        // ① API 级：直接调 PlayerAPI，不依赖 DOM 结构、不受界面语言影响。
        // 参数一律走 JSON 字面量，不拼字符串到脚本里。
        let arg_json = format!(
            "{}, {}",
            js_stringify(&Value::String(name.to_string())),
            js_stringify(&object_or_empty(payload))
        );
        let bridge_error = match self.call_bridge("cmd", Some(&arg_json)).await {
            Ok(answer) if is_true(answer.get("ok")) => {
                *self.bridge_mode.borrow_mut() = "api";
                *self.last_command.borrow_mut() = name.to_string();
                self.last_command_at.set(self.host.now_ms());
                self.cached_at.set(0);
                *self.logged_command_failure.borrow_mut() = String::new();
                return object(vec![
                    ("ok", json!(true)),
                    ("name", json!(name)),
                    ("mode", json!("api")),
                ]);
            }
            Ok(answer) => answer
                .get("error")
                .map(js_string)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "SPOTIFY_CDP_COMMAND_REJECTED".to_string()),
            Err(error) => error,
        };

        // ② DOM 级：桥不可用时的退路。
        let dom = match self.evaluate(&command_expression(&data)).await {
            Ok(answer) => {
                if is_true(answer.get("ok")) {
                    Ok(())
                } else {
                    let text = answer
                        .get("error")
                        .map(js_string)
                        .filter(|value| !value.is_empty())
                        .or_else(|| Some(bridge_error.clone()).filter(|value| !value.is_empty()))
                        .unwrap_or_else(|| "SPOTIFY_CDP_COMMAND_REJECTED".to_string());
                    Err(text)
                }
            }
            Err(error) => Err(error),
        };

        match dom {
            Ok(()) => {
                *self.bridge_mode.borrow_mut() = "dom";
                *self.last_command.borrow_mut() = name.to_string();
                self.last_command_at.set(self.host.now_ms());
                self.cached_at.set(0);
                *self.logged_command_failure.borrow_mut() = String::new();
                object(vec![
                    ("ok", json!(true)),
                    ("name", json!(name)),
                    ("mode", json!("dom")),
                ])
            }
            Err(error) => {
                *self.last_error.borrow_mut() = error.clone();
                // 同一条命令 + 同一个错误只记一次：断连状态下连点暂停不该刷出几十行。
                let failure_key = format!("{name}|{error}");
                if failure_key != *self.logged_command_failure.borrow() {
                    *self.logged_command_failure.borrow_mut() = failure_key;
                    self.host.log(
                        "command-failed",
                        object(vec![
                            ("name", json!(name)),
                            ("port", json!(self.port.get())),
                            ("error", json!(error)),
                        ]),
                    );
                }
                object(vec![
                    ("ok", json!(false)),
                    ("name", json!(name)),
                    ("error", json!(error)),
                ])
            }
        }
    }

    /// 让本机客户端播放指定曲目。
    pub async fn play_track(&self, payload: Option<&Value>) -> Value {
        let song = object_or_empty(payload);
        let title = trim(&pick(&song, &["title", "name"]));
        let artist = trim(&pick(&song, &["artist"]));
        let uri = trim(&pick(&song, &["uri", "spotifyUri"]));
        let started = self.host.now_ms();
        // fast 需要「有 URI」（精确点播）与「桥已经成功过一次」；
        // 首次接入仍要等页面就绪，否则「还没起来」会被误判成「被拒」。
        let fast =
            is_true(song.get("fast")) && !uri.is_empty() && *self.bridge_mode.borrow() == "api";

        let mut result = object(vec![
            ("ok", json!(false)),
            ("already", json!(false)),
            ("title", json!(title)),
            ("artist", json!(artist)),
            ("uri", json!(uri)),
            ("elapsedMs", json!(0)),
            ("fast", json!(fast)),
        ]);

        if title.is_empty() && uri.is_empty() {
            result.put("error", json!("SPOTIFY_CDP_NO_TITLE"));
            *self.last_play.borrow_mut() = Some(with_at(started, &result));
            return result;
        }

        if !fast && !self.wait_for_page_ready().await {
            result.put("error", json!("SPOTIFY_CDP_PAGE_NOT_READY"));
            result.put("elapsedMs", num((self.host.now_ms() - started) as f64));
            *self.last_play.borrow_mut() = Some(with_at(started, &result));
            return result;
        }

        // 客户端本来就在放这一首，别多此一举去搜索（还会把歌词页顶掉）。
        let current = self.read_state(true).await;
        if is_true(current.get("available"))
            && track_is_target(&song, &uri, current.get("state").unwrap_or(&Value::Null))
        {
            let state = current.get("state").cloned().unwrap_or(Value::Null);
            if !is_true(state.get("isPlaying")) {
                self.command("Play", None).await;
            }
            result.put("ok", json!(true));
            result.put("already", json!(true));
            result.put(
                "mode",
                current.get("mode").cloned().unwrap_or(json!("unknown")),
            );
            result.put("state", state);
            result.put("elapsedMs", num((self.host.now_ms() - started) as f64));
            return result;
        }

        // 有 URI 就先走精确点播；走不通且手上有曲名时，再退回搜索点击。
        if !uri.is_empty() {
            let via_api = self.play_track_via_uri(&song, &uri, started, fast).await;
            if is_true(via_api.get("ok")) {
                return via_api;
            }
            let api_error = via_api.get("error").cloned().unwrap_or(Value::Null);
            result.put("apiError", api_error);
            if title.is_empty() || fast {
                return via_api;
            }
        }

        let query = format!("{title} {artist}").trim().to_string();

        match self.transport.open(self.port.get(), self.timeout_ms).await {
            Err(error) => {
                result.put("error", json!(error));
                *self.last_error.borrow_mut() = error;
            }
            Ok(mut session) => {
                let outcome = self
                    .search_and_click(&mut session, &title, &artist, &query, &song, &mut result)
                    .await;
                session.close();
                match outcome {
                    Ok(_) => {}
                    Err(error) => {
                        result.put("error", json!(error));
                        *self.last_error.borrow_mut() = error;
                    }
                }
            }
        }

        result.put("elapsedMs", num((self.host.now_ms() - started) as f64));
        if !is_true(result.get("ok")) {
            result.put("state", Value::Null);
            *self.last_play.borrow_mut() = Some(with_at(started, &result));
            return result;
        }
        *self.last_play.borrow_mut() = Some(with_at(started, &result));
        *self.last_command.borrow_mut() = "PlayTrack".to_string();
        self.last_command_at.set(self.host.now_ms());
        result
    }

    /// `status()`。
    pub fn status(&self) -> Value {
        let now = self.host.now_ms();
        let last_success = self.last_success_at.get();
        object(vec![
            ("ok", json!(true)),
            ("port", json!(self.port.get())),
            ("mode", json!(self.bridge_mode.borrow().to_string())),
            (
                "available",
                json!(last_success != 0 && now - last_success < AVAILABLE_WINDOW_MS),
            ),
            ("lastSuccessAt", num(last_success as f64)),
            ("lastError", json!(self.last_error.borrow().to_string())),
            ("lastCommand", json!(self.last_command.borrow().to_string())),
            ("lastCommandAt", num(self.last_command_at.get() as f64)),
            (
                "lastBridgeInjectAt",
                num(self.last_bridge_inject_at.get() as f64),
            ),
            ("hasState", json!(self.cached_state.borrow().is_some())),
            (
                "state",
                self.cached_state.borrow().clone().unwrap_or(Value::Null),
            ),
            (
                "lastPlay",
                self.last_play.borrow().clone().unwrap_or(Value::Null),
            ),
        ])
    }

    // ── 点播的内部步骤 ────────────────────────────────────────────────

    /// 页面就绪探测：每 500ms 一次，最多 12 秒。
    async fn wait_for_page_ready(&self) -> bool {
        let deadline = self.host.now_ms() + PLAY_READY_TIMEOUT_MS;
        while self.host.now_ms() < deadline {
            if let Ok(answer) = self.evaluate(READY_EXPRESSION).await {
                if is_true(answer.get("ok")) {
                    return true;
                }
            }
            self.host.sleep_ms(500).await;
        }
        false
    }

    /// ① API 级点播：给出 URI 直接播，不搜索、不点 DOM。
    ///
    /// 失败时**不改动**任何状态，调用方照旧走换源 —— 绝不假装播上了。
    async fn play_track_via_uri(&self, song: &Value, uri: &str, started: i64, fast: bool) -> Value {
        let title = trim(&pick(song, &["title", "name"]));
        let artist = trim(&pick(song, &["artist"]));
        let mut result = object(vec![
            ("ok", json!(false)),
            ("already", json!(false)),
            ("mode", json!("api")),
            ("uri", json!(uri)),
            ("title", json!(title)),
            ("artist", json!(artist)),
            ("elapsedMs", json!(0)),
        ]);

        let answer = match self
            .call_bridge("play", Some(&js_stringify(&Value::String(uri.to_string()))))
            .await
        {
            Ok(answer) => answer,
            Err(error) => {
                result.put("error", json!(error));
                result.put("elapsedMs", num((self.host.now_ms() - started) as f64));
                *self.last_play.borrow_mut() = Some(with_at(started, &result));
                return result;
            }
        };

        if !is_true(answer.get("ok")) {
            let text = answer
                .get("error")
                .map(js_string)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "SPOTIFY_CDP_PLAY_REJECTED".to_string());
            result.put("error", json!(text));
            result.put("elapsedMs", num((self.host.now_ms() - started) as f64));
            *self.last_play.borrow_mut() = Some(with_at(started, &result));
            return result;
        }

        if fast {
            *self.bridge_mode.borrow_mut() = "api";
            result.put("ok", json!(true));
            result.put("pending", json!(true));
            result.put("elapsedMs", num((self.host.now_ms() - started) as f64));
            *self.last_play.borrow_mut() = Some(with_at(started, &result));
            *self.last_command.borrow_mut() = "PlayTrack".to_string();
            self.last_command_at.set(self.host.now_ms());
            return result;
        }

        // play() 是异步的：必须等客户端真的换过去，不能「发出去了就当成功」。
        let deadline = self.host.now_ms() + PLAY_CONFIRM_TIMEOUT_MS;
        while self.host.now_ms() < deadline {
            self.host.sleep_ms(PLAY_POLL_MS).await;
            let state = self.read_state(true).await;
            if is_true(state.get("available"))
                && track_is_target(song, uri, state.get("state").unwrap_or(&Value::Null))
            {
                *self.bridge_mode.borrow_mut() = "api";
                result.put("ok", json!(true));
                result.put("state", state.get("state").cloned().unwrap_or(Value::Null));
                result.put("elapsedMs", num((self.host.now_ms() - started) as f64));
                *self.last_play.borrow_mut() = Some(with_at(started, &result));
                *self.last_command.borrow_mut() = "PlayTrack".to_string();
                self.last_command_at.set(self.host.now_ms());
                return result;
            }
        }

        result.put("error", json!("SPOTIFY_CDP_PLAY_UNCONFIRMED"));
        result.put("elapsedMs", num((self.host.now_ms() - started) as f64));
        *self.last_play.borrow_mut() = Some(with_at(started, &result));
        result
    }

    /// ② DOM 级点播：点搜索框 → 清空 → 敲字 → 回车 → 点结果行 → 等确认。
    ///
    /// 返回 `Ok(true)` 表示「搜不到结果，调用方应直接收尾」；`Ok(false)` 表示成功。
    async fn search_and_click(
        &self,
        session: &mut T::Session,
        title: &str,
        artist: &str,
        query: &str,
        song: &Value,
        result: &mut Value,
    ) -> Result<bool, String> {
        self.click_search_input(session).await?;
        self.host.sleep_ms(220).await;
        // 清空上一次的搜索词，否则会拼成「旧的新的」。
        self.press_key(session, "a", "KeyA", 65, Some(2)).await?;
        self.host.sleep_ms(80).await;
        session
            .send("Input.insertText", object(vec![("text", json!(query))]))
            .await?;
        self.host.sleep_ms(240).await;
        self.press_key(session, "Enter", "Enter", 13, None).await?;

        let deadline = self.host.now_ms() + PLAY_SEARCH_TIMEOUT_MS;
        let mut picked: Option<Value> = None;
        while self.host.now_ms() < deadline && picked.is_none() {
            self.host.sleep_ms(PLAY_POLL_MS).await;
            let answer = session
                .evaluate(&pick_row_expression(
                    Some(&json!(title)),
                    Some(&json!(artist)),
                ))
                .await?;
            if is_true(answer.get("ok")) {
                picked = Some(answer);
            }
        }

        let picked = match picked {
            Some(answer) => answer,
            None => {
                result.put("error", json!("SPOTIFY_CDP_SEARCH_NO_RESULT"));
                result.put("query", json!(query));
                return Ok(true);
            }
        };

        result.put("label", picked.get("label").cloned().unwrap_or(Value::Null));
        result.put(
            "candidates",
            picked.get("count").cloned().unwrap_or(Value::Null),
        );

        let confirm_by = self.host.now_ms() + PLAY_CONFIRM_TIMEOUT_MS;
        while self.host.now_ms() < confirm_by {
            self.host.sleep_ms(PLAY_POLL_MS).await;
            let state = session.evaluate(state_expression()).await?;
            if track_matches(Some(song), Some(&state)) {
                result.put("ok", json!(true));
                result.put("mode", json!("dom"));
                result.put("state", self.remember_state(&state));
                return Ok(false);
            }
        }
        result.put("error", json!("SPOTIFY_CDP_PLAY_UNCONFIRMED"));
        Ok(false)
    }

    /// 点搜索框：坐标点击（trusted），不是 `dispatchEvent` —— React 的受控输入只认真事件。
    async fn click_search_input(&self, session: &mut T::Session) -> Result<(), String> {
        let box_value = session.evaluate(SEARCH_BOX_EXPRESSION).await?;
        if !is_true(box_value.get("ok")) {
            return Err("SPOTIFY_CDP_NO_SEARCH_INPUT".to_string());
        }
        let x = js_number(box_value.get("x").unwrap_or(&Value::Null));
        let y = js_number(box_value.get("y").unwrap_or(&Value::Null));
        session
            .send(
                "Input.dispatchMouseEvent",
                object(vec![
                    ("type", json!("mouseMoved")),
                    ("x", num(x)),
                    ("y", num(y)),
                ]),
            )
            .await?;
        session
            .send(
                "Input.dispatchMouseEvent",
                object(vec![
                    ("type", json!("mousePressed")),
                    ("x", num(x)),
                    ("y", num(y)),
                    ("button", json!("left")),
                    ("clickCount", json!(1)),
                    ("buttons", json!(1)),
                ]),
            )
            .await?;
        session
            .send(
                "Input.dispatchMouseEvent",
                object(vec![
                    ("type", json!("mouseReleased")),
                    ("x", num(x)),
                    ("y", num(y)),
                    ("button", json!("left")),
                    ("clickCount", json!(1)),
                    ("buttons", json!(0)),
                ]),
            )
            .await?;
        Ok(())
    }

    async fn press_key(
        &self,
        session: &mut T::Session,
        key: &str,
        code: &str,
        key_code: i64,
        modifiers: Option<i64>,
    ) -> Result<(), String> {
        let mut base = object(vec![
            ("key", json!(key)),
            ("code", json!(code)),
            ("windowsVirtualKeyCode", json!(key_code)),
            ("nativeVirtualKeyCode", json!(key_code)),
        ]);
        if let Some(value) = modifiers {
            base.put("modifiers", json!(value));
        }
        for kind in ["keyDown", "keyUp"] {
            let mut event = object(vec![("type", json!(kind))]);
            if let Value::Object(inner) = &base {
                for (key_name, value) in inner {
                    event.put(key_name, value.clone());
                }
            }
            session.send("Input.dispatchKeyEvent", event).await?;
        }
        Ok(())
    }
}

// ── 小工具 ────────────────────────────────────────────────────────────────

/// `obj[key] = value`。`serde_json::Value` 没有就地插入，套一层。
trait PutExt {
    fn put(&mut self, key: &str, value: Value);
}

impl PutExt for Value {
    fn put(&mut self, key: &str, value: Value) {
        if let Value::Object(map) = self {
            map.insert(key.to_string(), value);
        }
    }
}

/// 保序构造对象（等价于 JS 的对象字面量）。
fn object(entries: Vec<(&str, Value)>) -> Value {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    Value::Object(map)
}

/// JS 的 `obj.key || obj.name || ''`：假值跳过。
fn pick(source: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(value) = source.get(*key) {
            if js_truthy(value) {
                return js_string(value);
            }
        }
    }
    String::new()
}

fn trim(text: &str) -> String {
    text.trim().to_string()
}

/// 严格 `=== true`。`js_truthy` 会把 `1` / `"x"` 也算真，这里不能那么宽。
fn is_true(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
}

/// `payload && typeof payload === 'object' ? payload : {}`。
fn object_or_empty(value: Option<&Value>) -> Value {
    match value {
        Some(Value::Object(_)) | Some(Value::Array(_)) => value.unwrap().clone(),
        _ => Value::Object(Map::new()),
    }
}

/// `Object.assign({ at: started }, result)`。
fn with_at(started: i64, result: &Value) -> Value {
    let mut map = Map::new();
    map.insert("at".to_string(), num(started as f64));
    if let Value::Object(inner) = result {
        for (key, value) in inner {
            map.insert(key.clone(), value.clone());
        }
    }
    Value::Object(map)
}

/// 「客户端现在放的是不是我要的这一首」。
///
/// 有 URI 就比 URI —— 那是唯一无歧义的判据；只有 URI 缺失（DOM 模式读不到）
/// 时才退回标题比对。
fn track_is_target(song: &Value, uri: &str, state: &Value) -> bool {
    if state.is_null() {
        return false;
    }
    let want = uri.trim();
    let actual = js_string(state.get("uri").unwrap_or(&Value::Null))
        .trim()
        .to_string();
    if !want.is_empty() && !actual.is_empty() {
        return want == actual;
    }
    track_matches(Some(song), Some(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_keeps_insertion_order_and_assign_semantics() {
        let mut map = object(vec![("ok", json!(false)), ("name", json!("Play"))]);
        // JS 的 Object.assign 对已有键是赋值，不改变位置。
        map["ok"] = json!(true);
        assert_eq!(js_stringify(&map), r#"{"ok":true,"name":"Play"}"#);
    }

    #[test]
    fn pick_skips_falsy_like_the_javascript_or_chain() {
        let song = json!({ "title": "", "name": "晴天", "artist": 0 });
        assert_eq!(pick(&song, &["title", "name"]), "晴天");
        assert_eq!(pick(&song, &["artist"]), "");
        assert_eq!(pick(&json!({}), &["title"]), "");
    }

    #[test]
    fn is_true_is_strict_not_truthy() {
        assert!(is_true(Some(&json!(true))));
        assert!(!is_true(Some(&json!(1))));
        assert!(!is_true(Some(&json!("true"))));
        assert!(!is_true(None));
    }

    #[test]
    fn object_or_empty_passes_arrays_through_like_typeof_object() {
        assert_eq!(object_or_empty(Some(&json!([1, 2]))), json!([1, 2]));
        assert_eq!(object_or_empty(Some(&json!(null))), json!({}));
        assert_eq!(object_or_empty(Some(&json!("Play"))), json!({}));
    }

    #[test]
    fn track_is_target_prefers_uri_and_falls_back_to_title() {
        let song = json!({ "title": "晴天" });
        let state = json!({ "uri": "spotify:track:a", "title": "别的" });
        assert!(track_is_target(&song, "spotify:track:a", &state));
        assert!(!track_is_target(&song, "spotify:track:b", &state));
        // URI 缺失时退回标题比对。
        let drifty = json!({ "uri": "", "title": "晴天 - Live" });
        assert!(track_is_target(&song, "spotify:track:a", &drifty));
        assert!(!track_is_target(&song, "", &Value::Null));
    }

    #[test]
    fn with_at_puts_at_first_and_keeps_the_result_keys() {
        let result = object(vec![("ok", json!(true)), ("title", json!("晴天"))]);
        let merged = with_at(1700000000000, &result);
        assert_eq!(
            js_stringify(&merged),
            r#"{"at":1700000000000,"ok":true,"title":"晴天"}"#
        );
    }

    #[test]
    fn set_port_rejects_non_integers_but_accepts_booleans_like_number() {
        let host = StubHost::default();
        let cdp = SpotifyCdp::new(host, StubTransport, Some(9222));
        assert!(!cdp.set_port(&json!(0)));
        assert!(!cdp.set_port(&json!(70000)));
        assert!(!cdp.set_port(&json!("abc")));
        assert!(!cdp.set_port(&json!(3.5)));
        assert!(!cdp.set_port(&json!(null)));
        // `Number(true) === 1`，JS 会把它当合法端口。
        assert!(cdp.set_port(&json!(true)));
        assert_eq!(cdp.port(), 1);
    }

    #[test]
    fn reset_port_only_works_when_it_differs() {
        let cdp = SpotifyCdp::new(StubHost::default(), StubTransport, Some(9411));
        assert!(cdp.reset_port());
        assert_eq!(cdp.port(), DEFAULT_PORT);
        assert!(!cdp.reset_port());
    }

    #[derive(Default)]
    struct StubHost {
        now: Cell<i64>,
    }

    impl CdpHost for StubHost {
        fn now_ms(&self) -> i64 {
            self.now.get()
        }
        fn nonce(&self) -> String {
            "0".repeat(32)
        }
        fn log(&self, _event: &str, _fields: Value) {}
        async fn sleep_ms(&self, ms: i64) {
            self.now.set(self.now.get() + ms.max(0));
        }
    }

    struct StubTransport;

    struct StubSession;

    impl CdpSession for StubSession {
        async fn send(&mut self, _method: &str, _params: Value) -> Result<Value, String> {
            Ok(json!({}))
        }
        async fn evaluate(&mut self, _expression: &str) -> Result<Value, String> {
            Ok(json!({ "ok": true }))
        }
        fn close(&mut self) {}
    }

    impl CdpTransport for StubTransport {
        type Session = StubSession;
        async fn open(&self, _port: u16, _timeout_ms: i64) -> Result<Self::Session, String> {
            Ok(StubSession)
        }
    }
}
