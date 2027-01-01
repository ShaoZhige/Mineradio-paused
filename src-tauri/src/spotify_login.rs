//! Spotify 的浏览器 OAuth（PKCE）+ 本机 5588 回调。
//!
//! 对位 `desktop/spotify-login.js`：那边是 Electron 主进程做的事，这边是 Tauri 主进程
//! 做的事。**流程一模一样** —— 起一次本机监听、把授权地址交给系统浏览器、等回调带
//! `code` 回来、在宿主里换令牌、落盘。三处差别都是平台强制的：
//!
//! - **没有 `shell.openExternal`**：Windows 走系统 URL 处理器，macOS 用 `open`，
//!   其余 `xdg-open`。都不经过 shell，避免 URL 里的 `&` 被解释。
//! - **没有 `webContents.send`**：改用 Tauri 事件 `spotify-oauth-url`。前端在浏览器
//!   没被拉到前台时靠它拿到一条可点、可复制的链接 —— 这是那一页唯一的出路。
//! - **没有 `persist:` 分区可清**：JS 版的 `clearSpotifyMusicLoginSession` 清的是旧
//!   WebView 登录窗口留下的分区。这一版授权全程在**系统浏览器**里，没有本地分区，
//!   所以登出只删令牌文件。
//!
//! 三件必须照搬的细节：
//!
//! - 🔴 **`state` 不对的回调绝不能终结当前这次**。5588 对整台机器开放：浏览器的预连接、
//!   一个存过的旧书签、别的程序都会打进来。只回一句话，继续等。
//! - 🔴 **同一时刻只允许一次授权**。Windows 的 `SO_REUSEADDR` 允许重复 bind，两次授权
//!   同时监听时，回调会落到先绑定的那个（上一次的），新的那次永远等不到 —— 表现是
//!   "一直显示等待浏览器授权"。所以新的一次先 `cancel` 旧的，再排队等它真正释放端口。
//! - 🔴 **未知状态码也是错误**。Spotify 的令牌端点回 400 时正文里有 `error` /
//!   `error_description`，要原样抬给界面，不能只说"换令牌失败"。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{watch, Mutex as AsyncMutex};

use mineradio_core::spotify_auth::{
    authorize_url, oauth_config, oauth_state, pkce_pair, token_body, DEFAULT_REDIRECT_URI,
};
use mineradio_core::spotify_mapping::{error_details, normalize_text};
use mineradio_server::spotify_store;

use crate::qishui_auth_host::SystemRng;

/// 十分钟等不到回调就放弃 —— 与 JS 的 `DEFAULT_TIMEOUT_MS` 一致。
const OAUTH_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// 换令牌的超时，对应 `requestSpotifyToken` 的 `timeoutMs: 9000`。
const TOKEN_TIMEOUT: Duration = Duration::from_secs(9);
/// 请求头的读取上限。一个回调请求只有几百字节，8 KB 足够且能挡住垃圾连接。
const MAX_HEAD_BYTES: usize = 8 * 1024;
/// 事件名，与桥的 `onSpotifyOAuthUrl` 对上。
const OAUTH_URL_EVENT: &str = "spotify-oauth-url";

/// 一次进行中的授权。
struct Active {
    /// 让那一次自己收尾（它会回 `SPOTIFY_OAUTH_SUPERSEDED`）。
    stop: watch::Sender<bool>,
    id: u64,
}

/// Spotify 登录的宿主状态。放进 `app.manage(...)`。
pub struct SpotifyLogin {
    /// 项目根：`.spotify-credentials.json` 与 `.spotify-token.json` 都在这儿。
    root: PathBuf,
    /// 串行化整段授权：新的开始前要等旧的**真正**释放端口。
    serial: AsyncMutex<()>,
    /// 当前那一次。std Mutex：临界区里没有 await。
    active: Mutex<Option<Active>>,
    /// 自增 id：退出时只摘自己那一条，别把后来者的记录删掉。
    seq: AtomicU64,
    /// 换令牌用的客户端。
    http: mineradio_http::HttpClient,
}

impl SpotifyLogin {
    pub fn new(root: PathBuf) -> Result<Self, String> {
        let http = mineradio_http::HttpClient::with_default_timeout(TOKEN_TIMEOUT)
            .map_err(|error| format!("Spotify 出网客户端初始化失败：{error}"))?;
        Ok(Self {
            root,
            serial: AsyncMutex::new(()),
            active: Mutex::new(None),
            seq: AtomicU64::new(0),
            http,
        })
    }

    /// 取消当前那次授权（如果有）。不等待它退出 —— 调用方要拿 `serial` 才算等。
    fn cancel_active(&self) {
        let taken = {
            let mut slot = self
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            slot.take()
        };
        if let Some(active) = taken {
            let _ = active.stop.send(true);
        }
    }

    fn register(&self) -> (u64, watch::Receiver<bool>) {
        let id = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = watch::channel(false);
        let mut slot = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *slot = Some(Active { stop: tx, id });
        (id, rx)
    }

    fn release(&self, id: u64) {
        let mut slot = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if slot.as_ref().map(|active| active.id) == Some(id) {
            *slot = None;
        }
    }

    fn is_listening(&self) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_some()
    }
}

/// `spotifyOAuthResultHtml(ok, message)`：给浏览器看的那一页。
///
/// 文案与样式逐字照 JS。转义只覆盖 `& < > "` —— 与 JS 的替换表一致（单引号在正文里
/// 不构成风险，因为插值只在文本节点）。
fn result_html(ok: bool, message: &str) -> String {
    let escaped: String = message
        .chars()
        .map(|ch| match ch {
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '&' => "&amp;".to_string(),
            '"' => "&quot;".to_string(),
            other => other.to_string(),
        })
        .collect();
    [
        "<!doctype html><meta charset=\"utf-8\">",
        "<title>Spotify Login</title>",
        "<style>",
        "html,body{margin:0;height:100%;background:#101414;color:#f3fff6;font-family:system-ui,-apple-system,BlinkMacSystemFont,\"Segoe UI\",sans-serif;}",
        "body{display:grid;place-items:center;}",
        "main{max-width:520px;padding:30px;text-align:center;}",
        ".brand{font-size:12px;letter-spacing:.24em;color:#1ed760;font-weight:900;margin-bottom:14px;}",
        "h1{font-size:26px;margin:0 0 12px;font-weight:850;}",
        "p{margin:0 auto;color:rgba(243,255,246,.72);line-height:1.7;font-size:14px;}",
        "</style>",
        &format!(
            "<main><div class=\"brand\">SPOTIFY</div><h1>{}</h1><p>{}</p></main>",
            if ok { "授权完成" } else { "授权失败" },
            escaped
        ),
    ]
    .join("")
}

/// 回一页 HTML，然后关连接。
async fn respond(
    socket: &mut tokio::net::TcpStream,
    status: u16,
    body: &str,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        400 => "Bad Request",
        _ => "Internal Server Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n",
        len = body.len()
    );
    socket.write_all(head.as_bytes()).await?;
    socket.write_all(body.as_bytes()).await?;
    socket.flush().await?;
    Ok(())
}

/// 读到一个完整请求头为止。返回请求行（第一行）。
async fn read_request_line(socket: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        if buffer.len() >= MAX_HEAD_BYTES {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buffer);
    text.lines().next().map(|line| line.trim().to_string())
}

/// 从请求行里取 `(path, query)`。
fn split_request_line(line: &str) -> (String, String) {
    // `GET /login?code=... HTTP/1.1`
    let mut parts = line.split_whitespace();
    let _method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or("/");
    match target.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (target.to_string(), String::new()),
    }
}

/// `new URL(...).searchParams.get(key)`，但只在已经 `form_urlencoded` 解码过的查询串上。
fn query_param(query: &str, key: &str) -> String {
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if name == key {
            return value.into_owned();
        }
    }
    String::new()
}

/// `normalizePath`：去掉尾部斜杠，空串归 `/`。
fn normalize_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 回调拿到的结果。
enum Callback {
    /// 拿到 `code`。
    Code(String),
    /// 上游明确拒绝（`error=access_denied` 之类）。
    Denied { error: String, description: String },
    /// 这一次被新的授权取代。
    Superseded,
    /// 十分钟到了。
    TimedOut,
}

/// 等回调。
///
/// 陌生请求（路径不对 / `state` 不对）只回一句就继续等 —— 见文件头的红线。
async fn wait_for_callback(
    listener: TcpListener,
    expected_path: String,
    expected_state: String,
    cancelled: watch::Receiver<bool>,
) -> Result<Callback, String> {
    let mut cancelled = cancelled;
    let deadline = tokio::time::Instant::now() + OAUTH_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(Callback::TimedOut);
        }
        let accepted = tokio::select! {
            biased;
            _ = cancelled.changed() => return Ok(Callback::Superseded),
            result = tokio::time::timeout(remaining, listener.accept()) => result,
        };
        let (mut socket, _peer) = match accepted {
            Ok(Ok(pair)) => pair,
            // 超时或 accept 失败：超时算正常收尾，其它错误抬出去。
            Ok(Err(error)) => return Err(format!("回调端口 accept 失败：{error}")),
            Err(_) => return Ok(Callback::TimedOut),
        };
        let Some(line) = read_request_line(&mut socket).await else {
            continue;
        };
        let (path, query) = split_request_line(&line);
        if normalize_path(&path) != expected_path {
            let _ = respond(
                &mut socket,
                404,
                "<!doctype html><meta charset=\"utf-8\">Not Found",
            )
            .await;
            continue;
        }
        if query_param(&query, "state") != expected_state {
            // 这**不是**当前这次的答案：回一句话，继续等。
            let _ = respond(
                &mut socket,
                200,
                &result_html(false, "这不是当前这次授权的回调，请回到浏览器完成授权。"),
            )
            .await;
            continue;
        }
        let oauth_error = query_param(&query, "error");
        if !oauth_error.is_empty() {
            let description = query_param(&query, "error_description");
            let text = if description.is_empty() {
                "Spotify 授权已取消或失败。".to_string()
            } else {
                description.clone()
            };
            let _ = respond(&mut socket, 500, &result_html(false, &text)).await;
            return Ok(Callback::Denied {
                error: oauth_error,
                description: text,
            });
        }
        let code = query_param(&query, "code");
        if code.is_empty() {
            let _ = respond(
                &mut socket,
                500,
                &result_html(false, "Spotify 回调没有返回 code。"),
            )
            .await;
            return Ok(Callback::Denied {
                error: "SPOTIFY_OAUTH_CODE_MISSING".to_string(),
                description: "Spotify 回调没有返回 code。".to_string(),
            });
        }
        let _ = respond(
            &mut socket,
            200,
            &result_html(
                true,
                "Spotify 登录成功，会员状态、歌单和 Liked Songs 已可同步。",
            ),
        )
        .await;
        return Ok(Callback::Code(code));
    }
}

/// `startSpotifyOAuthCallbackServer`：绑到重定向地址声明的端口与路径上。
async fn bind_callback(redirect: &str) -> Result<(TcpListener, String), String> {
    let parsed = url::Url::parse(redirect)
        .map_err(|_| json_error("SPOTIFY_REDIRECT_URI_INVALID", "回调地址无法解析"))?;
    if parsed.scheme() != "http" {
        return Err(json_error(
            "SPOTIFY_REDIRECT_URI_MUST_BE_HTTP_LOCALHOST",
            "回调地址必须是本机 http",
        ));
    }
    let host = parsed.host_str().unwrap_or_default().to_lowercase();
    let loopback = host == "127.0.0.1" || host == "::1" || host == "[::1]" || host == "localhost";
    if !loopback {
        return Err(json_error(
            "SPOTIFY_REDIRECT_URI_MUST_BE_HTTP_LOCALHOST",
            "回调地址必须指向本机",
        ));
    }
    let port = parsed.port().unwrap_or(80);
    let path = normalize_path(parsed.path());
    let bind_addr = if host == "localhost" {
        "127.0.0.1".to_string()
    } else {
        host.clone()
    };
    let listener = TcpListener::bind((bind_addr.as_str(), port))
        .await
        .map_err(|error| {
            // `EADDRINUSE` 的判定在 Rust 里是 `ErrorKind::AddrInUse`。
            if error.kind() == std::io::ErrorKind::AddrInUse {
                json_error("SPOTIFY_CALLBACK_PORT_BUSY", "本机回调端口被占用")
            } else {
                json_error("SPOTIFY_CALLBACK_SERVER_FAILED", &error.to_string())
            }
        })?;
    Ok((listener, path))
}

/// 造一个"只有 code 和 message"的错误（内部用，不是给前端的形状）。
fn json_error(code: &str, message: &str) -> String {
    format!("{code}: {message}")
}

/// 从内部错误串里取 code。
fn code_of(error: &str) -> String {
    error.split(':').next().unwrap_or(error).trim().to_string()
}

/// 用 `code` 换令牌。
async fn exchange_code(
    http: &mineradio_http::HttpClient,
    accounts_base: &str,
    config: &Value,
    code: &str,
    verifier: &str,
    redirect: &str,
) -> Result<Value, Value> {
    let params = json!({
        "grant_type": "authorization_code",
        "code": code,
        "redirect_uri": redirect,
        "code_verifier": verifier,
    });
    let body = token_body(config, &params)?;
    let url = format!("{}/api/token", accounts_base.trim_end_matches('/'));
    let request = mineradio_http::Request::default()
        .method("POST")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(body.into_bytes())
        .timeout(TOKEN_TIMEOUT);
    let response = http.request_bytes(&url, &request).await.map_err(|error| {
        json!({
            "code": "SPOTIFY_OAUTH_EXCHANGE_FAILED",
            "message": error.to_string(),
            "reauthRequired": false,
        })
    })?;
    let text = String::from_utf8_lossy(&response.body).to_string();
    let json_body = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({}));
    if response.status >= 400 {
        // `spotifyErrorDetails` 认得 400/401/403 与 429，也要保留纯文本正文。
        let mut detail = error_details(&json!({
            "statusCode": response.status,
            "body": text,
            "message": text,
        }));
        if detail
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .is_empty()
        {
            detail["message"] = json!(format!("Spotify 令牌端点返回 {}", response.status));
        }
        return Err(detail);
    }
    Ok(json_body)
}

/// 外链白名单：只允许 http/https；拒绝凭据、控制字符、空白和过长地址。
///
/// 返回值是去掉首尾空白后的原地址。这里不重写 URL，避免改变 OAuth/更新页的实际链接。
fn validate_external_url(url: &str) -> Result<&str, &'static str> {
    let target = url.trim();
    if target.is_empty() {
        return Err("URL_REQUIRED");
    }
    if target.len() > 2048 {
        return Err("URL_TOO_LONG");
    }
    if target.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("URL_INVALID");
    }
    let parsed = url::Url::parse(target).map_err(|_| "URL_INVALID")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("URL_SCHEME_NOT_ALLOWED");
    }
    if parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("URL_INVALID");
    }
    Ok(target)
}

/// 打开系统浏览器。不经过 shell —— URL 里的 `&` 不能被解释成命令分隔符。
fn open_external(url: &str) -> Result<(), String> {
    let url = validate_external_url(url).map_err(str::to_string)?;
    #[cfg(target_os = "windows")]
    {
        // `url.dll,FileProtocolHandler` 是 Windows 上最稳的一条：不弹控制台、不依赖
        // `cmd /c start` 那套空标题的怪癖。
        std::process::Command::new("rundll32.exe")
            .arg("url.dll,FileProtocolHandler")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

/// `SPOTIFY_ACCOUNTS_BASE`（可被环境覆盖，测试要能指向本地假上游）。
fn accounts_base(env: &Value) -> String {
    let configured = normalize_text(env.get("SPOTIFY_ACCOUNTS_BASE").unwrap_or(&Value::Null));
    if configured.is_empty() {
        "https://accounts.spotify.com".to_string()
    } else {
        configured.trim_end_matches('/').to_string()
    }
}

/// 一次完整授权的产物。
struct AuthorizeOutcome {
    result: Value,
}

impl SpotifyLogin {
    /// 开始一次授权。返回给前端的形状与 JS 的 `openSpotifyMusicLoginWindow` 一致。
    pub async fn open(&self, app: &tauri::AppHandle) -> Value {
        use tauri::Emitter as _;

        let env = spotify_store::env_snapshot();
        let file_config = spotify_store::read_file_config(&env, &self.root);
        let config = oauth_config(&env, &file_config);
        let redirect = normalize_text(config.get("redirectUri").unwrap_or(&Value::Null));
        let redirect = if redirect.is_empty() {
            DEFAULT_REDIRECT_URI.to_string()
        } else {
            redirect
        };

        if config.get("configured") != Some(&Value::Bool(true)) {
            let client_valid = config
                .get("clientIdValid")
                .map(mineradio_core::js::js_truthy)
                .unwrap_or(false);
            return json!({
                "ok": false,
                "provider": "spotify",
                "error": "SPOTIFY_OAUTH_NOT_CONFIGURED",
                "missing": config.get("missing").cloned().unwrap_or_else(|| json!([])),
                "redirectUri": redirect,
                "message": if client_valid {
                    format!("Spotify 登录配置不可用。请确认回调地址是 {redirect}，或清除高级设置里的 Client ID 覆盖。")
                } else {
                    "Spotify Client ID 格式不正确，请检查高级设置中的覆盖值。".to_string()
                },
            });
        }

        // 新的一次取代上一次：先让它收尾，再排队等端口真正释放。
        self.cancel_active();
        let _serial = self.serial.lock().await;
        let (id, cancelled) = self.register();

        let rng = SystemRng;
        let state = oauth_state(&rng);
        let pkce = pkce_pair(&rng);
        let verifier = pkce
            .get("codeVerifier")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let auth_url = match authorize_url(
            &accounts_base(&env),
            &config,
            &json!({
                "state": state,
                "codeChallenge": pkce.get("codeChallenge").cloned().unwrap_or(Value::Null),
                "redirectUri": redirect,
                "scope": config.get("scope").cloned().unwrap_or(Value::Null),
            }),
        ) {
            Ok(url) => url,
            Err(error) => {
                self.release(id);
                return json!({
                    "ok": false,
                    "provider": "spotify",
                    "error": error.get("code").cloned().unwrap_or_else(|| json!("SPOTIFY_OAUTH_URL_FAILED")),
                    "missing": error.get("missing").cloned().unwrap_or_else(|| json!([])),
                    "message": "Spotify 授权地址生成失败",
                });
            }
        };

        let (listener, expected_path) = match bind_callback(&redirect).await {
            Ok(pair) => pair,
            Err(error) => {
                self.release(id);
                let code = code_of(&error);
                let port = url::Url::parse(&redirect)
                    .ok()
                    .and_then(|parsed| parsed.port())
                    .unwrap_or(80);
                return json!({
                    "ok": false,
                    "provider": "spotify",
                    "error": code,
                    "redirectUri": redirect,
                    "message": if code == "SPOTIFY_CALLBACK_PORT_BUSY" {
                        format!("Spotify 本地回调端口 {port} 被占用，请关闭占用该端口的程序后重试。")
                    } else {
                        format!("Spotify 本地回调端口启动失败：{error}")
                    },
                });
            }
        };

        // 先把地址推给界面，再拉浏览器：浏览器可能只被丢到后台窗口，用户眼前什么都没有。
        let _ = app.emit(OAUTH_URL_EVENT, auth_url.clone());
        if let Err(error) = open_external(&auth_url) {
            self.release(id);
            return json!({
                "ok": false,
                "provider": "spotify",
                "error": "SPOTIFY_AUTH_BROWSER_OPEN_FAILED",
                "redirectUri": redirect,
                "authUrl": auth_url,
                "message": format!("无法打开系统浏览器，请检查 Windows 默认浏览器设置（{error}）。"),
            });
        }

        // `wait_for_callback` 拿走 `listener`，返回时它已经 drop —— 端口随之释放。
        let callback = wait_for_callback(listener, expected_path, state, cancelled).await;
        self.release(id);

        let AuthorizeOutcome { result } = match callback {
            Ok(Callback::Code(code)) => {
                match exchange_code(
                    &self.http,
                    &accounts_base(&env),
                    &config,
                    &code,
                    &verifier,
                    &redirect,
                )
                .await
                {
                    Ok(token) => {
                        let mut payload = token.clone();
                        if let Value::Object(map) = &mut payload {
                            map.insert("newAuthorization".to_string(), Value::Bool(true));
                        }
                        match spotify_store::save_oauth_token(&env, &self.root, &payload) {
                            Ok(saved) => {
                                let mut body = json!({
                                    "ok": true,
                                    "provider": "spotify",
                                    "opened": true,
                                    "redirectUri": redirect,
                                    "message": "Spotify 登录成功，会员状态、歌单和 Liked Songs 已可同步。",
                                });
                                if let Value::Object(map) = &mut body {
                                    mineradio_core::js::js_assign_into(map, &saved);
                                }
                                AuthorizeOutcome { result: body }
                            }
                            Err(error) => AuthorizeOutcome {
                                result: json!({
                                    "ok": false,
                                    "provider": "spotify",
                                    "error": error.get("code").cloned().unwrap_or_else(|| json!("SPOTIFY_TOKEN_WRITE_FAILED")),
                                    "message": error.get("message").cloned().unwrap_or_else(|| json!("Spotify 令牌写入失败")),
                                }),
                            },
                        }
                    }
                    Err(error) => AuthorizeOutcome {
                        result: json!({
                            "ok": false,
                            "provider": "spotify",
                            "error": error.get("code").cloned().unwrap_or_else(|| json!("SPOTIFY_OAUTH_EXCHANGE_FAILED")),
                            "message": error.get("message").cloned().unwrap_or_else(|| json!("Spotify token 换取失败。")),
                            "missing": error.get("missing").cloned().unwrap_or_else(|| json!([])),
                        }),
                    },
                }
            }
            Ok(Callback::Denied { error, description }) => AuthorizeOutcome {
                result: json!({
                    "ok": false,
                    "provider": "spotify",
                    "error": error,
                    "message": description,
                }),
            },
            Ok(Callback::Superseded) => AuthorizeOutcome {
                result: json!({
                    "ok": false,
                    "provider": "spotify",
                    "error": "SPOTIFY_OAUTH_SUPERSEDED",
                    "message": "这次授权已被新的一次取代，请在当前窗口重新完成授权。",
                }),
            },
            Ok(Callback::TimedOut) => AuthorizeOutcome {
                result: json!({
                    "ok": false,
                    "provider": "spotify",
                    "error": "SPOTIFY_OAUTH_TIMEOUT",
                    "redirectUri": redirect,
                    "message": "十分钟内没有收到 Spotify 回调。请确认浏览器已完成授权，且本机回调地址没有被其他程序占用。",
                }),
            },
            Err(error) => AuthorizeOutcome {
                result: json!({
                    "ok": false,
                    "provider": "spotify",
                    "error": "SPOTIFY_CALLBACK_SERVER_FAILED",
                    "redirectUri": redirect,
                    "message": error,
                }),
            },
        };

        let mut result = result;
        // 失败时也把授权地址带上：界面还能显示一条可点、可复制的链接。
        if result.get("ok") != Some(&Value::Bool(true)) && result.get("authUrl").is_none() {
            result["authUrl"] = json!(auth_url);
        }
        result
    }

    /// `verifySpotifyOAuthCallbackEndpoint()`：探一次端口，不真的授权。
    pub async fn verify(&self) -> Value {
        let env = spotify_store::env_snapshot();
        let file_config = spotify_store::read_file_config(&env, &self.root);
        let config = oauth_config(&env, &file_config);
        let redirect = normalize_text(config.get("redirectUri").unwrap_or(&Value::Null));
        let redirect = if redirect.is_empty() {
            DEFAULT_REDIRECT_URI.to_string()
        } else {
            redirect
        };
        if config.get("configured") != Some(&Value::Bool(true)) {
            let client_valid = config
                .get("clientIdValid")
                .map(mineradio_core::js::js_truthy)
                .unwrap_or(false);
            return json!({
                "ok": false,
                "provider": "spotify",
                "error": "SPOTIFY_OAUTH_NOT_CONFIGURED",
                "missing": config.get("missing").cloned().unwrap_or_else(|| json!([])),
                "redirectUri": redirect,
                "message": if client_valid {
                    "Spotify 内置客户端配置不可用，请检查回调地址。".to_string()
                } else {
                    "Spotify Client ID 格式不正确，请检查高级设置中的覆盖值。".to_string()
                },
            });
        }
        if self.is_listening() {
            // 正在监听时不要再起第二个 server 去测同一个端口 —— 那正是"两次 bind"的来源。
            return json!({
                "ok": true,
                "provider": "spotify",
                "redirectUri": redirect,
                "callbackReady": true,
                "message": "本机回调端口正为这次授权监听，可以直接回到浏览器继续。",
            });
        }
        match bind_callback(&redirect).await {
            Ok((listener, _path)) => {
                drop(listener);
                json!({
                    "ok": true,
                    "provider": "spotify",
                    "redirectUri": redirect,
                    "callbackReady": true,
                    "message": "本机回调端口可用。请确认 Spotify Dashboard 中保存了完全相同的地址。",
                })
            }
            Err(error) => {
                let code = code_of(&error);
                let port = url::Url::parse(&redirect)
                    .ok()
                    .and_then(|parsed| parsed.port())
                    .unwrap_or(80);
                json!({
                    "ok": false,
                    "provider": "spotify",
                    "error": code,
                    "redirectUri": redirect,
                    "callbackReady": false,
                    "message": if code == "SPOTIFY_CALLBACK_PORT_BUSY" {
                        format!("本机 {port} 端口被其他程序占用，请关闭占用程序后重试。")
                    } else {
                        format!("本机回调检测失败：{error}")
                    },
                })
            }
        }
    }

    /// `clearSpotifyMusicLoginSession()`：删令牌。这一版没有本地分区可清。
    pub async fn clear(&self) -> Value {
        let env = spotify_store::env_snapshot();
        spotify_store::clear_token(&env, &self.root)
    }
}

/// `spotify-music-open-login`：起回调、生成地址、拉浏览器、等结果。
///
/// 这个命令会等到授权的最终结果（最长十分钟），与 JS 的 `ipcRenderer.invoke`
/// 一样阻塞在调用方 —— 前端本来就 await 它，提前返回反而是错的。
#[tauri::command]
pub async fn spotify_open_login(
    app: tauri::AppHandle,
    state: tauri::State<'_, SpotifyLogin>,
) -> Result<Value, String> {
    Ok(state.open(&app).await)
}

/// `spotify-music-verify-setup`：只探端口，不真的授权。
#[tauri::command]
pub async fn spotify_verify_setup(state: tauri::State<'_, SpotifyLogin>) -> Result<Value, String> {
    Ok(state.verify().await)
}

/// `spotify-music-clear-login`：删令牌。
#[tauri::command]
pub async fn spotify_clear_login(state: tauri::State<'_, SpotifyLogin>) -> Result<Value, String> {
    Ok(state.clear().await)
}

/// `spotify-music-open-auth-url`：用户在界面上点那条备用链接时走到这里。
///
/// 只接受 http/https；不校验具体域名。
#[tauri::command]
pub fn open_external_url(url: String) -> Value {
    let target = match validate_external_url(&url) {
        Ok(target) => target,
        Err(code) => return json!({ "ok": false, "error": code }),
    };
    match open_external(target) {
        Ok(()) => json!({ "ok": true }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mineradio_core::spotify_auth::DEFAULT_CLIENT_ID;

    #[test]
    fn result_html_escapes_the_four_characters_js_escapes() {
        let html = result_html(false, "<script>&\"x");
        assert!(html.contains("&lt;script&gt;&amp;&quot;x"), "{html}");
        assert!(!html.contains("<script>"), "不能把正文当标签：{html}");
    }

    #[test]
    fn request_line_splits_path_and_query_and_decodes_state() {
        let (path, query) = split_request_line("GET /login?code=a%20b&state=zz HTTP/1.1");
        assert_eq!(path, "/login");
        assert_eq!(query_param(&query, "code"), "a b");
        assert_eq!(query_param(&query, "state"), "zz");
        assert_eq!(query_param(&query, "missing"), "");
    }

    #[test]
    fn normalize_path_collapses_trailing_slashes_but_keeps_root() {
        assert_eq!(normalize_path("/login"), "/login");
        assert_eq!(normalize_path("/login//"), "/login");
        assert_eq!(normalize_path(""), "/");
        assert_eq!(normalize_path("/"), "/");
    }

    #[test]
    fn a_non_loopback_redirect_is_rejected_before_binding() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("运行时");
        let error = runtime
            .block_on(bind_callback("http://example.com:5588/login"))
            .expect_err("非本机地址不该被接受");
        assert_eq!(
            code_of(&error),
            "SPOTIFY_REDIRECT_URI_MUST_BE_HTTP_LOCALHOST"
        );
    }

    #[test]
    fn an_https_redirect_is_rejected_before_binding() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("运行时");
        let error = runtime
            .block_on(bind_callback("https://127.0.0.1:5588/login"))
            .expect_err("https 不该被接受");
        assert_eq!(
            code_of(&error),
            "SPOTIFY_REDIRECT_URI_MUST_BE_HTTP_LOCALHOST"
        );
    }

    #[test]
    fn code_of_keeps_only_the_prefix() {
        assert_eq!(
            code_of("SPOTIFY_CALLBACK_PORT_BUSY: 端口被占用"),
            "SPOTIFY_CALLBACK_PORT_BUSY"
        );
        assert_eq!(code_of("PLAIN"), "PLAIN");
    }

    #[test]
    fn accounts_base_falls_back_to_the_live_host() {
        assert_eq!(accounts_base(&json!({})), "https://accounts.spotify.com");
        assert_eq!(
            accounts_base(&json!({ "SPOTIFY_ACCOUNTS_BASE": "http://127.0.0.1:9/" })),
            "http://127.0.0.1:9"
        );
    }

    #[test]
    fn the_bundled_client_id_is_never_empty() {
        // 提醒：这个常量与 `server/spotify-api.js` 是一对，漂了就会 401。
        assert_eq!(DEFAULT_CLIENT_ID.len(), 32);
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mineradio-spotify-login-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 读到"请求头 + 按 Content-Length 完整的正文"为止。
    async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = socket.read(&mut chunk).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(head_end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
                let length = head
                    .lines()
                    .find(|line| line.to_ascii_lowercase().starts_with("content-length:"))
                    .and_then(|line| line.split(':').nth(1))
                    .and_then(|text| text.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if buffer.len() >= head_end + 4 + length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buffer).to_string()
    }

    /// 起一个只会回固定 JSON 的假 accounts 服务，返回 `(base_url, 收到的请求体)`。
    async fn fake_accounts(
        body: String,
        status: u16,
    ) -> (String, tokio::sync::oneshot::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("绑假上游");
        let port = listener.local_addr().expect("端口").port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let request = read_request(&mut socket).await;
            let _ = tx.send(request);
            let response = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}",
                len = body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        });
        (format!("http://127.0.0.1:{port}"), rx)
    }

    /// 一次完整授权：回调带 code → 换令牌 → 落盘。
    #[tokio::test]
    async fn a_full_round_trip_exchanges_the_code_and_stores_the_token() {
        let root = temp_root("roundtrip");
        let (base, request_rx) = fake_accounts(
            r#"{"access_token":"new-access","refresh_token":"new-refresh","expires_in":3600,"scope":"user-read-private"}"#.to_string(),
            200,
        )
        .await;

        // 监听器绑在随机端口上，`wait_for_callback` 只负责收。
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("绑回调端口");
        let port = listener.local_addr().expect("端口").port();
        let (_stop_tx, stop_rx) = watch::channel(false);

        let browser = tokio::spawn(async move {
            // 稍等一拍，保证 `wait_for_callback` 已经进入 accept。
            tokio::time::sleep(Duration::from_millis(60)).await;
            let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("连回调端口");
            let request = "GET /login?code=auth-code-1&state=match-it HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
            socket.write_all(request.as_bytes()).await.expect("写请求");
            let mut response = String::new();
            let _ = socket.read_to_string(&mut response).await;
            response
        });

        let callback = wait_for_callback(
            listener,
            "/login".to_string(),
            "match-it".to_string(),
            stop_rx,
        )
        .await
        .expect("回调应当成功");
        let code = match callback {
            Callback::Code(code) => code,
            _ => panic!("应当拿到 code"),
        };
        assert_eq!(code, "auth-code-1");
        let page = browser.await.expect("浏览器任务");
        assert!(page.contains("授权完成"), "回给浏览器的那一页不对：{page}");

        let env = json!({ "SPOTIFY_ACCOUNTS_BASE": base });
        let file_config = norm_empty_config();
        let config = oauth_config(&env, &file_config);
        let http = mineradio_http::HttpClient::with_default_timeout(TOKEN_TIMEOUT).expect("客户端");
        let token = exchange_code(
            &http,
            &accounts_base(&env),
            &config,
            &code,
            "verifier-1",
            "http://127.0.0.1:5588/login",
        )
        .await
        .expect("换令牌应当成功");
        assert_eq!(token["access_token"], json!("new-access"));

        // 请求体必须是 form-urlencoded 且带齐四个参数。
        let request = request_rx.await.expect("假上游没收到请求");
        assert!(request.starts_with("POST /api/token HTTP/1.1"), "{request}");
        assert!(
            request
                .to_ascii_lowercase()
                .contains("content-type: application/x-www-form-urlencoded"),
            "{request}"
        );
        assert!(
            request.contains("grant_type=authorization_code"),
            "{request}"
        );
        assert!(request.contains("code_verifier=verifier-1"), "{request}");

        let mut payload = token.clone();
        payload["newAuthorization"] = json!(true);
        let saved = spotify_store::save_oauth_token(&env, &root, &payload).expect("落盘");
        assert_eq!(saved["loggedIn"], json!(true));
        let stored = spotify_store::read_stored_token(&env, &root);
        assert_eq!(stored["accessToken"], json!("new-access"));
        assert_eq!(stored["refreshToken"], json!("new-refresh"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 陌生 `state` 的回调**不能**终结当前这次。
    #[tokio::test]
    async fn a_callback_with_a_foreign_state_is_answered_without_ending_the_wait() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("绑回调端口");
        let port = listener.local_addr().expect("端口").port();
        let (_stop_tx, stop_rx) = watch::channel(false);

        let browser = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            // 第一个：state 不对。第二个：state 对。
            for query in ["code=intruder&state=wrong", "code=real-one&state=expected"] {
                let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .expect("连回调端口");
                let request = format!(
                    "GET /login?{query} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
                );
                socket.write_all(request.as_bytes()).await.expect("写请求");
                let mut response = String::new();
                let _ = socket.read_to_string(&mut response).await;
            }
        });

        let callback = wait_for_callback(
            listener,
            "/login".to_string(),
            "expected".to_string(),
            stop_rx,
        )
        .await
        .expect("回调应当成功");
        match callback {
            Callback::Code(code) => assert_eq!(code, "real-one"),
            _ => panic!("陌生 state 不该终结等待"),
        }
        browser.await.expect("浏览器任务");
    }

    /// 被取消时回 `Superseded`，而不是一直挂着。
    #[tokio::test]
    async fn cancelling_the_wait_reports_superseded() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("绑回调端口");
        let (stop_tx, stop_rx) = watch::channel(false);
        let sender = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let _ = stop_tx.send(true);
        });
        let callback = wait_for_callback(listener, "/login".to_string(), "s".to_string(), stop_rx)
            .await
            .expect("取消不算错误");
        assert!(matches!(callback, Callback::Superseded));
        sender.await.expect("取消任务");
    }

    fn norm_empty_config() -> Value {
        mineradio_core::spotify_mapping::normalize_file_config(&Value::Null, "")
    }

    #[test]
    fn external_url_allows_only_http_and_https() {
        for allowed in [
            "https://example.com/",
            "http://127.0.0.1:8080/path?q=1",
            "HTTPS://EXAMPLE.COM/Path",
            "  https://example.com/no-space  ",
        ] {
            assert!(validate_external_url(allowed).is_ok(), "应允许 {allowed:?}");
        }
        for rejected in [
            "",
            "   ",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "data:text/html,<b>x</b>",
            "ms-settings:privacy",
            "ftp://example.com/file",
            "mailto:a@example.com",
            "https://",
            "https:////",
            "https://user:pass@example.com/",
            "https://example.com/a b",
            "https://example.com/\nfile:///C:/x",
        ] {
            assert!(
                validate_external_url(rejected).is_err(),
                "应拒绝 {rejected:?}"
            );
        }
    }

    #[test]
    fn external_url_rejects_overlong_addresses() {
        let long = format!("https://example.com/{}", "a".repeat(2048));
        assert_eq!(validate_external_url(&long), Err("URL_TOO_LONG"));
    }
}
