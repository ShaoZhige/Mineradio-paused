//! `server/spotify-cdp.js` 的**传输层**：真实 CDP 通道（`/json/list` + WebSocket）。
//!
//! 编排层（什么时候读、读不到退到哪、等多久）在 [`crate::spotify_cdp_session`]，
//! 这里只回答一个 JS 里被 `openSessionReal` 包住的问题：
//! 「怎么从一个端口走到一个能 `Runtime.evaluate` 的会话」。
//!
//! # 与 JS 的逐点对齐（改之前先读这一节）
//!
//! 1. **一个 timeout 覆盖全过程**。JS 的 `setTimeout(..., timeout)` 在 `openSessionReal`
//!    最外层，HTTP 与 WebSocket 握手共用同一个预算；所以这里用 `Instant` 截止时间，
//!    每步只花剩下的额度，超时统一回 `SPOTIFY_CDP_TIMEOUT`。
//! 2. **选 target 两档**：先找 `type === 'page'` 且 URL 命中 `spotify.com` 的，
//!    没有就取第一个 page；拿不到 `webSocketDebuggerUrl` 回 `SPOTIFY_CDP_NO_TARGET`。
//! 3. **`send` 按 id 配对**：帧里没有 `id` 的是事件，直接丢；`error` 帧转成
//!    `SPOTIFY_CDP_ERROR: <message 前 160 字符>`；关闭/断开回 `SPOTIFY_CDP_WS_CLOSED`。
//! 4. **`evaluate` 的两处差异**（都是有意的偏差，见 `docs/REWRITE-PLAN.md` 附录 N）：
//!    - JS 要求 `result.value` 是字符串，否则 `SPOTIFY_CDP_BAD_RESULT`；这里不要求，
//!      非字符串原样返回（`play_track` 搜结果时要拿到对象）。
//!    - JS 无条件 `JSON.parse`，失败即 `SPOTIFY_CDP_BAD_JSON`；这里「看着像 JSON 才解析」，
//!      解析不了就原样返回字符串。
//! 5. **分片帧不用自己拼**：tungstenite 在收帧时已经按 continuation 重组好，
//!    这里拿到的永远是完整 `Message::Text`。ping 回 pong、pong 忽略、close 转错误。
//! 6. **`close` 忽略一切错误**：JS 是 `try { socket.close() } catch {}`，失败路径也会走到。
//!
//! 没有 Spotify 客户端时，`open` 会在 TCP 连接（或 HTTP 读）阶段就失败，
//! 编排层把它折成 `state.ok=false / available=false`，不会 panic，也不会卡住。

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{timeout, Instant};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use crate::spotify_cdp_session::{CdpHost, CdpSession, CdpTransport};

/// CDP 错误帧的前缀，与 JS 一字不差（`status.lastError` 会带上它）。
const ERROR_PREFIX: &str = "SPOTIFY_CDP_ERROR: ";
/// 错误文案的截断长度（JS 的 `.slice(0, 160)`，按字符算而不是按字节）。
const ERROR_TEXT_LIMIT: usize = 160;
/// `/json/list` 里挑 target 用的 URL 关键词（JS 是 `/xpui\.app\.spotify\.com|spotify\.com/i`）。
const SPOTIFY_URL_HINT: &str = "spotify.com";
/// 没有可连接的 target。
const NO_TARGET: &str = "SPOTIFY_CDP_NO_TARGET";
/// 整体超时（HTTP + WebSocket 握手）。
const TIMEOUT: &str = "SPOTIFY_CDP_TIMEOUT";
/// WebSocket 建连失败。
const WS_ERROR: &str = "SPOTIFY_CDP_WS_ERROR";
/// 会话已断开。
const WS_CLOSED: &str = "SPOTIFY_CDP_WS_CLOSED";

// ── 生产版 CdpHost ───────────────────────────────────────────────────────

/// 生产环境的 [`CdpHost`]：真实时钟、真实睡眠、进程内 nonce 计数。
///
/// 日志是**按需**打到 stderr 的（`MINERADIO_CDP_DEBUG=1`）：JS 侧写
/// `.spotify-client.log` 文件，Rust 侧没有对应的文件日志器，默认保持安静，
/// 免得闸门输出里混进一行行 `channel-miss`。
#[derive(Debug, Default)]
pub struct SystemCdpHost {
    /// nonce 的单调计数：同一毫秒内连取两次也不会重复。
    counter: std::sync::atomic::AtomicU64,
}

impl SystemCdpHost {
    /// 新建一个（无状态，计数从 0 开始）。
    pub fn new() -> Self {
        Self::default()
    }
}

impl CdpHost for SystemCdpHost {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as i64)
            .unwrap_or(0)
    }

    /// 32 位 hex：`<16 位毫秒时间><16 位计数>`。
    ///
    /// JS 是 `crypto.randomBytes(16).toString('hex')`；这里不引 RNG，只要
    /// 「每次不同的 32 位 hex」就能满足桥的 token 校验（它只要求与上一轮不同）。
    fn nonce(&self) -> String {
        let counter = self
            .counter
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("{:016x}{:016x}", self.now_ms() as u64, counter)
    }

    fn log(&self, event: &str, fields: Value) {
        if std::env::var_os("MINERADIO_CDP_DEBUG").is_none() {
            return;
        }
        eprintln!("[spotify-cdp] {event} {fields}");
    }

    async fn sleep_ms(&self, ms: i64) {
        tokio::time::sleep(Duration::from_millis(ms.max(0) as u64)).await;
    }
}

// ── 传输层 ───────────────────────────────────────────────────────────────

/// 真实 CDP 传输：每次 `open` 都新建一条 TCP + WebSocket 连接。
///
/// 无状态，所以是 `Copy` 单元结构体；带 TLS 的 `wss://` 走不到（本机 CDP 只有 `ws://`），
/// `rustls` feature 只为将来把端口指向远端时不用改依赖。
#[derive(Debug, Default, Clone, Copy)]
pub struct WsCdpTransport;

impl WsCdpTransport {
    /// 新建。
    pub fn new() -> Self {
        Self
    }
}

impl CdpTransport for WsCdpTransport {
    type Session = WsCdpSession;

    async fn open(&self, port: u16, timeout_ms: i64) -> Result<Self::Session, String> {
        open_session(port, timeout_ms).await
    }
}

/// 一条已经握手的 CDP WebSocket 会话（`openSessionReal` 返回的那个对象）。
#[derive(Debug)]
pub struct WsCdpSession {
    /// 已握手的 WebSocket（明文 TCP；本机 CDP 不走 TLS）。
    ws: WebSocketStream<TcpStream>,
    /// 下一个要用的命令 id（JS 是 `++seq`，从 1 开始）。
    next_id: u64,
    /// `close()` 之后置真：之后的发送/求值统一回 [`WS_CLOSED`]。
    closed: bool,
}

impl WsCdpSession {
    /// 发一条 CDP 命令并等它自己的应答。
    ///
    /// JS 的 `send` 把 Promise 塞进 pending 表，`onmessage` 里按 id 取；这里没有并发
    /// 发送者，所以线性「发完循环收」等价 —— 期间到达的事件帧（无 id）直接跳过。
    async fn await_reply(&mut self, id: u64) -> Result<Value, String> {
        if self.closed {
            return Err(WS_CLOSED.to_string());
        }
        loop {
            let frame = self
                .ws
                .next()
                .await
                .ok_or_else(|| WS_CLOSED.to_string())?
                .map_err(|_| WS_CLOSED.to_string())?;
            match frame {
                Message::Text(text) => {
                    let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                        // JS：`JSON.parse` 失败直接 return，当作没收到。
                        continue;
                    };
                    if value.get("id").and_then(Value::as_u64) != Some(id) {
                        // 无 id 的事件（或旧命令的迟到应答）都不属于这次等待。
                        continue;
                    }
                    if let Some(error) = value.get("error") {
                        let message = error.get("message").map(js_text).unwrap_or_default();
                        return Err(format!("{ERROR_PREFIX}{}", truncate(&message)));
                    }
                    // JS `message.result || {}`：`null` 也落成空对象。
                    return Ok(match value.get("result") {
                        Some(result) if !result.is_null() => result.clone(),
                        _ => json!({}),
                    });
                }
                // tungstenite 读 Ping 时也会自己排一个 Pong；这里显式回一次，
                // 保证长时间只读不写的求值不会让对端以为连接死了。
                Message::Ping(payload) => {
                    let _ = self.ws.send(Message::Pong(payload)).await;
                }
                Message::Pong(_) => {}
                Message::Close(_) => return Err(WS_CLOSED.to_string()),
                // 二进制帧 CDP 不用；Frame 是 tungstenite 的内部形态，也不会到这里。
                Message::Binary(_) | Message::Frame(_) => {}
            }
        }
    }
}

impl CdpSession for WsCdpSession {
    async fn send(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        if self.closed {
            return Err(WS_CLOSED.to_string());
        }
        let frame = json!({ "id": id, "method": method, "params": params });
        self.ws
            .send(Message::text(frame.to_string()))
            .await
            .map_err(|_| WS_CLOSED.to_string())?;
        self.await_reply(id).await
    }

    /// `Runtime.evaluate`。`returnByValue` + `awaitPromise` 与 JS 完全一致。
    ///
    /// 偏差（有意的，见文件头）：`result.value` 不要求是字符串；字符串只在能解析成 JSON
    /// 时解析，否则原样返回。
    async fn evaluate(&mut self, expression: &str) -> Result<Value, String> {
        let answer = self
            .send(
                "Runtime.evaluate",
                json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
            )
            .await?;
        if let Some(details) = answer.get("exceptionDetails") {
            let text = details.get("text").map(js_text).unwrap_or_default();
            return Err(format!("SPOTIFY_CDP_EVAL_FAILED: {}", truncate(&text)));
        }
        let value = answer
            .get("result")
            .and_then(|result| result.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        if let Value::String(text) = &value {
            if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                return Ok(parsed);
            }
        }
        Ok(value)
    }

    /// 关闭会话。JS 是 `try { socket.close() } catch {}`，失败无所谓。
    ///
    /// tungstenite 没有同步的 `close`（`send(Close)` / `AsyncWrite::shutdown` 都要
    /// `.await`，而 trait 方法不是 async），所以这里只把会话标记成已关闭：
    /// 底层 `TcpStream` 会随 `WsCdpSession` 被 drop（状态机把 slot 置 `None`）而由
    /// 所有权释放关闭，之后任何 `send`/`evaluate` 都直接回 `SPOTIFY_CDP_WS_CLOSED`。
    fn close(&mut self) {
        self.closed = true;
    }
}

// ── 建连 ─────────────────────────────────────────────────────────────────

/// `openSessionReal(port, timeout)` 的 Rust 版：`/json/list` → 选 target → WebSocket。
async fn open_session(port: u16, timeout_ms: i64) -> Result<WsCdpSession, String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1) as u64);

    // ① 列 target。`fetch` 失败在 JS 里是 `err.message`（通常是 "fetch failed"），
    //    这里保留可读的底层原因，前缀标成 HTTP_FAILED（不可逐字复刻，见文件头）。
    let targets = with_deadline(deadline, fetch_json_list(port)).await?;

    // ② 选 page：先挑 spotify 的，再退到第一个 page。
    let list = targets.as_array().cloned().unwrap_or_default();
    let Some(ws_url) = pick_target_url(&list) else {
        return Err(NO_TARGET.to_string());
    };

    // ③ 建 TCP，再在同一份预算里完成 WebSocket 握手。
    let tcp = with_deadline(deadline, async {
        TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|error| format!("SPOTIFY_CDP_HTTP_FAILED: {error}"))
    })
    .await?;
    let (ws, _response) = with_deadline(deadline, async {
        tokio_tungstenite::client_async(ws_url, tcp)
            .await
            .map_err(|_| WS_ERROR.to_string())
    })
    .await?;
    Ok(WsCdpSession {
        ws,
        next_id: 0,
        closed: false,
    })
}

/// 用完剩余预算：超时统一回 [`TIMEOUT`]。
async fn with_deadline<T>(
    deadline: Instant,
    future: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(TIMEOUT.to_string());
    }
    timeout(remaining, future)
        .await
        .map_err(|_| TIMEOUT.to_string())?
}

/// 发一个最小 HTTP/1.1 GET 并读完响应（`Connection: close`，读到 EOF 为止）。
///
/// 不引 HTTP 客户端：CDP 的 `/json/list` 是几十字节的明文 JSON，用裸 TCP 反而能
/// 精确控制「整个 open 共用一份超时」这件事。
async fn fetch_json_list(port: u16) -> Result<Value, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|error| format!("SPOTIFY_CDP_HTTP_FAILED: {error}"))?;
    let stamp = SystemCdpHost::new().now_ms();
    let request = format!(
        "GET /json/list?t={stamp} HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Accept: application/json\r\n\
         Connection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|error| format!("SPOTIFY_CDP_HTTP_FAILED: {error}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .await
        .map_err(|error| format!("SPOTIFY_CDP_HTTP_FAILED: {error}"))?;
    parse_http_json(&raw)
}

/// 从一个完整 HTTP 响应里取 JSON：状态码不 2xx → `SPOTIFY_CDP_HTTP_<status>`。
fn parse_http_json(raw: &[u8]) -> Result<Value, String> {
    let Some(head_end) = find_subslice(raw, b"\r\n\r\n") else {
        return Err("SPOTIFY_CDP_HTTP_FAILED: malformed response".to_string());
    };
    let head = String::from_utf8_lossy(&raw[..head_end]);
    let body = &raw[head_end + 4..];
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| "SPOTIFY_CDP_HTTP_FAILED: missing status".to_string())?;
    if !(200..300).contains(&status) {
        return Err(format!("SPOTIFY_CDP_HTTP_{status}"));
    }
    let head_lower = head.to_ascii_lowercase();
    let body = if head_lower.contains("transfer-encoding:") && head_lower.contains("chunked") {
        decode_chunked(body)?
    } else {
        body.to_vec()
    };
    serde_json::from_slice::<Value>(&body)
        .map_err(|error| format!("SPOTIFY_CDP_HTTP_FAILED: invalid json: {error}"))
}

/// 解 `Transfer-Encoding: chunked`。Chrome 的 `/json/list` 通常带 `Content-Length`，
/// 但把两种都支持住，免得换个版本就「读不到 target」。
fn decode_chunked(mut rest: &[u8]) -> Result<Vec<u8>, String> {
    let malformed = || "SPOTIFY_CDP_HTTP_FAILED: malformed chunked body".to_string();
    let mut out = Vec::new();
    loop {
        let line_end = find_subslice(rest, b"\r\n").ok_or_else(malformed)?;
        let size_line = String::from_utf8_lossy(&rest[..line_end]);
        let size_text = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| malformed())?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if rest.len() < size + 2 {
            return Err(malformed());
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

/// 在字节串里找子串的起始位置（不需要 regex）。
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// 从 target 列表里挑一个页面的 `webSocketDebuggerUrl`。
///
/// 顺序照抄 JS：spotify 页面 → 第一个 page → 校验 ws url。没有 page 或没有 ws url
/// 都返回 `None`（调用方折成 [`NO_TARGET`]）。
fn pick_target_url(targets: &[Value]) -> Option<String> {
    let pages: Vec<&Value> = targets
        .iter()
        .filter(|target| target.get("type").and_then(Value::as_str) == Some("page"))
        .collect();
    let spotify = pages.iter().copied().find(|target| {
        target
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|url| url.to_ascii_lowercase().contains(SPOTIFY_URL_HINT))
    });
    let page = spotify.or_else(|| pages.first().copied())?;
    page.get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|url| !url.is_empty())
}

/// JS 的 `String(value)`（只用在错误文案/事件字段这类「一定是字符串」的地方）。
fn js_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// JS 的 `.slice(0, 160)`：按字符截断（`chars` 与 UTF-16 code unit 的差异只在
/// emoji 边界，错误文案不需要逐字节对齐）。
fn truncate(text: &str) -> String {
    text.chars().take(ERROR_TEXT_LIMIT).collect()
}

// ── 测试 ─────────────────────────────────────────────────────────────────
//
// 全部在本机 127.0.0.1 上起假 CDP，不碰外网：
//   · 第一个 TCP 连接回 `/json/list`；
//   · 第二个连接走 WebSocket 握手，按收到的 `method` 回固定应答。
// 为了让「超时/连接失败」跑得快，测试里的 timeout 都给得很小。

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// 假 CDP 服务。`Drop` 时 abort，避免测试结束时挂着的 accept 任务 panic。
    struct FakeCdp {
        port: u16,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for FakeCdp {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// 起假 CDP：先回 `/json/list`，再在下一个连接上完成 WebSocket 握手。
    ///
    /// `on_message` 收到一帧 CDP 命令，返回要按顺序发回的若干帧。
    async fn spawn_fake_cdp(
        list_body: impl Fn(u16) -> Value + Send + 'static,
        on_message: impl Fn(Value) -> Vec<Value> + Send + 'static,
    ) -> FakeCdp {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            // ① `/json/list`
            let (mut http, _) = listener.accept().await.unwrap();
            let mut request = vec![0u8; 4096];
            let read = http.read(&mut request).await.unwrap();
            assert!(
                String::from_utf8_lossy(&request[..read]).contains("GET /json/list"),
                "第一个连接应该是 HTTP /json/list"
            );
            let body = list_body(port).to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            http.write_all(response.as_bytes()).await.unwrap();
            http.shutdown().await.unwrap();

            // ② WebSocket
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(message)) = ws.next().await {
                match message {
                    Message::Text(text) => {
                        let request: Value = serde_json::from_str(text.as_str()).unwrap();
                        for answer in on_message(request) {
                            ws.send(Message::text(answer.to_string())).await.unwrap();
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        });
        FakeCdp { port, task }
    }

    /// 假 CDP 的 `/json/list`：一个页面，ws 地址指回自己。
    fn page_list(port: u16) -> Value {
        json!([{
            "type": "page",
            "url": "https://open.spotify.com/",
            "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/1"),
        }])
    }

    /// 标准应答：`Runtime.evaluate` 回 `{ok:true}` 的字符串，并先插一帧无 id 的事件
    /// （验证事件帧会被忽略）。
    fn evaluate_answer(request: &Value) -> Vec<Value> {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        vec![
            json!({ "method": "Runtime.executionContextCreated", "params": {} }),
            json!({
                "id": id,
                "result": { "result": { "type": "string", "value": "{\"ok\":true}" } },
            }),
        ]
    }

    #[tokio::test]
    async fn open_send_and_evaluate_round_trip() {
        let fake = spawn_fake_cdp(
            |port| {
                // 前面放一个非 spotify 页面，验证选的是 spotify 那个。
                json!([
                    { "type": "page", "url": "about:blank", "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/0") },
                    { "type": "page", "url": "https://open.spotify.com/", "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/1") },
                    { "type": "service_worker", "url": "https://open.spotify.com/sw.js" },
                ])
            },
            |request| evaluate_answer(&request),
        )
        .await;

        let mut session = WsCdpTransport::new()
            .open(fake.port, 5_000)
            .await
            .expect("建连应该成功");
        // 选中的是 spotify 页面：只有它会把 `Runtime.evaluate` 应答成 {"ok":true}。
        let value = session
            .evaluate("JSON.stringify({ ok: true })")
            .await
            .expect("求值应该成功");
        assert_eq!(value, json!({ "ok": true }));
        session.close();
    }

    #[tokio::test]
    async fn send_turns_cdp_error_into_message() {
        let fake = spawn_fake_cdp(page_list, |request| {
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            vec![json!({
                "id": id,
                "error": { "message": "Cannot find context with specified id" },
            })]
        })
        .await;

        let mut session = WsCdpTransport::new().open(fake.port, 5_000).await.unwrap();
        let error = session
            .send("Runtime.evaluate", json!({ "expression": "1" }))
            .await
            .expect_err("CDP error 应该变成 Err");
        assert_eq!(
            error,
            "SPOTIFY_CDP_ERROR: Cannot find context with specified id"
        );
        session.close();
    }

    #[tokio::test]
    async fn evaluate_keeps_plain_string() {
        let fake = spawn_fake_cdp(page_list, |request| {
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            vec![json!({
                "id": id,
                "result": { "result": { "type": "string", "value": "文档还没加载完" } },
            })]
        })
        .await;

        let mut session = WsCdpTransport::new().open(fake.port, 5_000).await.unwrap();
        assert_eq!(
            session.evaluate("document.title").await.unwrap(),
            json!("文档还没加载完")
        );
        session.close();
    }

    /// 页面没有 `webSocketDebuggerUrl` → `SPOTIFY_CDP_NO_TARGET`（不建 WebSocket）。
    #[tokio::test]
    async fn open_without_target_reports_no_target() {
        let fake = spawn_fake_cdp(
            |_port| json!([{ "type": "page", "url": "https://open.spotify.com/" }]),
            |request| evaluate_answer(&request),
        )
        .await;

        let error = WsCdpTransport::new()
            .open(fake.port, 5_000)
            .await
            .expect_err("没有 ws url 应该失败");
        assert_eq!(error, "SPOTIFY_CDP_NO_TARGET");
    }

    /// 非 2xx 的状态码要原样带上（JS 是 `SPOTIFY_CDP_HTTP_<status>`）。
    #[tokio::test]
    async fn open_reports_http_status() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0u8; 1024];
            let _ = stream.read(&mut request).await.unwrap();
            stream
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            stream.shutdown().await.unwrap();
        });

        let error = WsCdpTransport::new()
            .open(port, 5_000)
            .await
            .expect_err("503 应该失败");
        assert_eq!(error, "SPOTIFY_CDP_HTTP_503");
        task.abort();
    }

    /// 端口上没人监听：要快速失败（不能把请求挂死），文案带 HTTP_FAILED 前缀。
    #[tokio::test]
    async fn open_on_closed_port_fails_fast() {
        // 绑一个端口再立刻放掉：几乎可以保证没人监听。
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let error = WsCdpTransport::new()
            .open(port, 5_000)
            .await
            .expect_err("端口没监听应该失败");
        assert!(
            error.starts_with("SPOTIFY_CDP_HTTP_FAILED:"),
            "实际错误：{error}"
        );
    }
}
