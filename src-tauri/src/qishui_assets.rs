//! 汽水签名登录的**资产服务器**与**页面回传通道**。
//!
//! 对照物是 `server/qishui-auth-v6.js` 里的 `_startAssetServer()` —— Electron 侧用一个
//! `http.createServer` 把六个本地文件（`React` / `sdk-glue` / `bdms` / 两个 html）挂在
//! `http://127.0.0.1:<随机端口>/<随机 token>/` 下，然后让隐藏窗口去加载它。
//!
//! 这里做同一件事，但多一个职责：**回传通道**。
//!
//! # 为什么需要回传通道
//!
//! 签名要在页面里算（`bdms` 只在真实 Chromium 里工作），而 Tauri 的 `eval` **不返回结果**。
//! Electron 用 `webContents.executeJavaScript(script, true)` 拿返回值；Tauri 没有等价物。
//! 三条备选通道里只有一条能用：
//!
//! 1. `__TAURI_INTERNALS__.invoke(...)` —— 远程页面（`http://127.0.0.1` 也算 remote）
//!    的 IPC 默认被 capability 挡住，不可靠。
//! 2. `location.href = '...'` —— 会真的触发导航，页面状态（`window.bdms`）就没了。
//! 3. **`fetch('__reply', {method:'POST'})`** —— 不导航、不限长度（body 里塞 JSON）、
//!    并且天然走本服务器。选这条。
//!
//! # 六个资产与一个例外
//!
//! `security_host.html` 是**唯一**会在传输时被改写的文件：在 `<head>` 后插一段脚本，
//! 把 `sdk-glue` 注入的 `bdms.js` 地址换成本地相对路径。原因写在 `BDMS_REDIRECT_PATCH`
//! 的注释里 —— 线上那份 `bdms` 会校验来源，签名会不对。仓库里的 html 保持原样，
//! 这样它还能和官方资产做 diff。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::oneshot;

/// 资产目录里允许被取的文件与它们的 `Content-Type`（与 JS 的 `ASSETS` 表逐条一致）。
const ASSETS: &[(&str, &str)] = &[
    ("security_seed.html", "text/html; charset=utf-8"),
    ("security_host.html", "text/html; charset=utf-8"),
    ("react.js", "text/javascript; charset=utf-8"),
    ("react-dom.js", "text/javascript; charset=utf-8"),
    ("sdk-glue.js", "text/javascript; charset=utf-8"),
    ("bdms.js", "text/javascript; charset=utf-8"),
];

/// 相对路径取 bdms —— 文档 URL 就是 `<base>/security_host.html`，所以它落到 `<base>/bdms.js`。
const BDMS_REDIRECT_PATCH: &str = r#"<script>
/* Mineradio：bdms 必须用本地副本。线上那份会校验来源，算出来的 a_bogus 会被上游拒。
   sdk-glue 用 document.createElement('script') + setAttribute('src', 线上地址) 注入，
   所以拦 Element.prototype.setAttribute 就够 —— 不需要 WebView2 的 webRequest 重定向
   （Tauri 也没有那个 API）。 */
(function () {
  var RE = /\/obj\/rc-client-security\/web\/stable\/[^/]+\/bdms\.js$/;
  var original = Element.prototype.setAttribute;
  Element.prototype.setAttribute = function (name, value) {
    if (this instanceof HTMLScriptElement
        && String(name).toLowerCase() === 'src'
        && RE.test(String(value))) {
      value = 'bdms.js';
    }
    return original.call(this, name, value);
  };
})();
</script>"#;

/// 页面回传的一条结果。
#[derive(Debug, Clone)]
pub enum Reply {
    /// 脚本正常返回，`Value::Null` 对应 JS 的 `undefined`。
    Ok(Value),
    /// 脚本抛错，消息来自 `err.message`。
    Fail(String),
}

/// 从页面回到 Rust 的通道。`id` 由 [`AuthBridge::next_id`] 发，页面原样带回。
#[derive(Default)]
pub struct AuthBridge {
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    seq: AtomicU64,
}

impl AuthBridge {
    pub fn next_id(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// **先**登记一个待回传的 id，再往页面里发脚本。
    ///
    /// 顺序不能反：脚本可能在 `eval` 返回之前就跑完并 POST 回来。先发后登记的话，
    /// `deliver` 找不到接收端，那条回复会被静默丢弃，然后调用方一直等到超时 ——
    /// 表现是"偶尔有一条请求必超时"，且只在页面快的时候出现。
    pub fn expect(&self, id: u64) -> oneshot::Receiver<Reply> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        rx
    }

    /// 页面 POST 回来时调用。没人等这个 id（超时已经放弃）就静默丢弃。
    pub fn deliver(&self, id: u64, reply: Reply) {
        if let Some(tx) = self.pending.lock().unwrap().remove(&id) {
            let _ = tx.send(reply);
        }
    }

    /// 超时放弃时要记得把登记摘掉，否则 map 会一直长。
    pub fn forget(&self, id: u64) {
        self.pending.lock().unwrap().remove(&id);
    }
}

/// 等一次回传。`timeout` 到了返回 `None`（调用方自己决定报什么错）。
pub async fn await_reply(rx: oneshot::Receiver<Reply>, timeout: Duration) -> Option<Reply> {
    match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(reply)) => Some(reply),
        _ => None,
    }
}

/// 起好的资产服务器。
pub struct AssetServer {
    pub base_url: String,
    pub bridge: Arc<AuthBridge>,
    addr: std::net::SocketAddr,
    token: String,
}

impl AssetServer {
    /// 起服务：随机端口 + 随机 token 前缀。失败给出人话原因（多半是找不到资产目录）。
    pub fn start(asset_dir: std::path::PathBuf) -> Result<Self, String> {
        if !asset_dir.is_dir() {
            return Err(format!("汽水登录资产目录不存在：{}", asset_dir.display()));
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|error| format!("资产服务器绑定失败：{error}"))?;
        let addr = listener
            .local_addr()
            .map_err(|error| format!("资产服务器取端口失败：{error}"))?;
        let token = random_token();
        let bridge = Arc::new(AuthBridge::default());

        let prefix = format!("/{token}/");
        let bridge_for_thread = Arc::clone(&bridge);
        std::thread::Builder::new()
            .name("mineradio-qishui-auth-assets".to_string())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    // 每条连接一个短任务：只服务静态文件与回传，没有长连接。
                    let dir = asset_dir.clone();
                    let prefix = prefix.clone();
                    let bridge = Arc::clone(&bridge_for_thread);
                    std::thread::spawn(move || handle_connection(stream, &dir, &prefix, &bridge));
                }
            })
            .map_err(|error| format!("资产服务器线程起不来：{error}"))?;

        Ok(Self {
            base_url: format!("http://127.0.0.1:{}/{}", addr.port(), token),
            bridge,
            addr,
            token,
        })
    }

    /// 交给隐藏窗口的入口页。
    pub fn seed_url(&self) -> String {
        format!("{}/security_seed.html", self.base_url)
    }

    pub fn host_url(&self) -> String {
        format!("{}/security_host.html", self.base_url)
    }

    /// 诊断用：`127.0.0.1:端口/前缀`（日志里只出现在本机，不外发）。
    pub fn describe(&self) -> String {
        format!("{} /{}…", self.addr, &self.token[..8.min(self.token.len())])
    }
}

fn random_token() -> String {
    // 18 字节 hex（36 字符），与 JS 的 `crypto.randomBytes(18).toString('hex')` 同长。
    // 只要不可猜、本次进程内唯一即可，不做密码学保证也行 —— 这里仍用系统时间 + 计数混合。
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|span| span.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    let mut out = String::with_capacity(36);
    let mut state = nanos ^ (pid << 24) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for _ in 0..3 {
        // 每轮吐 12 个 hex 字符，三轮正好 36。
        let mut chunk = state;
        for _ in 0..12 {
            out.push(char::from_digit((chunk & 0xF) as u32, 16).unwrap_or('0'));
            chunk >>= 4;
        }
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
    }
    out
}

fn handle_connection(
    mut stream: TcpStream,
    asset_dir: &std::path::Path,
    prefix: &str,
    bridge: &AuthBridge,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    });

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default().to_string();

    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }

    // 路径里带查询串（`?t=…` 之类）时只取 path 部分。
    let path = target.split('?').next().unwrap_or_default().to_string();
    let Some(rest) = path.strip_prefix(prefix) else {
        respond(&mut stream, 404, "text/plain; charset=utf-8", b"not found");
        return;
    };

    if rest == "__reply" {
        let mut body = vec![0u8; content_length.min(8 * 1024 * 1024)];
        if content_length > 0 && reader.read_exact(&mut body).is_ok() {
            if let Ok(value) = serde_json::from_slice::<Value>(&body) {
                let id = value.get("id").and_then(Value::as_u64).unwrap_or(0);
                let reply = match value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                    true => Reply::Ok(value.get("value").cloned().unwrap_or(Value::Null)),
                    false => Reply::Fail(
                        value
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("页面脚本抛错")
                            .to_string(),
                    ),
                };
                bridge.deliver(id, reply);
            }
        }
        respond(&mut stream, 204, "text/plain; charset=utf-8", b"");
        return;
    }

    let Some((name, content_type)) = ASSETS.iter().find(|(name, _)| *name == rest) else {
        respond(&mut stream, 404, "text/plain; charset=utf-8", b"not found");
        return;
    };
    let file = asset_dir.join(name);
    let Ok(bytes) = std::fs::read(&file) else {
        respond(
            &mut stream,
            500,
            "text/plain; charset=utf-8",
            b"missing auth asset",
        );
        return;
    };

    // 只有 host 页要改写：把线上 bdms 换成本地副本（见 BDMS_REDIRECT_PATCH）。
    let body = if *name == "security_host.html" {
        let html = String::from_utf8_lossy(&bytes).to_string();
        html.replacen("<head>", &format!("<head>\n{BDMS_REDIRECT_PATCH}"), 1)
            .into_bytes()
    } else {
        bytes
    };

    respond(&mut stream, 200, content_type, &body);
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// 资产目录的解析顺序：环境变量 → 可执行文件同级的 `server/` → 仓库开发目录。
///
/// `server/qishui-auth-v6/` 里是六个录制资产（`bdms.js` 238 KB 等）；打包后它们要作为
/// resources 一起发出去（P5 的事），这一版先保证从仓库里跑得起来。
pub fn resolve_asset_dir() -> std::path::PathBuf {
    if let Ok(custom) = std::env::var("MINERADIO_QISHUI_AUTH_ASSETS") {
        if !custom.trim().is_empty() {
            return std::path::PathBuf::from(custom);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("server").join("qishui-auth-v6");
            if candidate.is_dir() {
                return candidate;
            }
            // 安装版：Tauri 的 resources 落在 `<exe>/resources/` 下。
            let candidate = dir.join("resources").join("server").join("qishui-auth-v6");
            if candidate.is_dir() {
                return candidate;
            }
            // `npm run desktop:build` 把产物放在 `E:\mr-target\debug\`，与仓库不同级。
            let candidate = dir
                .join("..")
                .join("..")
                .join("server")
                .join("qishui-auth-v6");
            if candidate.is_dir() {
                return candidate;
            }
        }
    }
    // 开发态：`CARGO_MANIFEST_DIR` 是 `src-tauri/`，上跳一级就是仓库根。
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("server")
        .join("qishui-auth-v6")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_table_covers_the_seven_recorded_files() {
        // 六个 + 回传通道；顺序与 JS 的 ASSETS 表一致。
        assert_eq!(ASSETS.len(), 6);
        for (name, content_type) in ASSETS {
            assert!(content_type.contains("charset=utf-8"), "{name}");
        }
    }

    #[test]
    fn token_is_36_hex_chars() {
        let first = random_token();
        let second = random_token();
        assert_eq!(first.len(), 36);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(first, second, "两次调用不该相同");
    }

    #[test]
    fn host_page_patch_only_touches_the_head() {
        let html = "<!doctype html>\n<html>\n  <head>\n    <meta charset=\"utf-8\">\n";
        let patched = html.replacen("<head>", &format!("<head>\n{BDMS_REDIRECT_PATCH}"), 1);
        assert!(patched.contains("Element.prototype.setAttribute"));
        assert!(patched.contains("<meta charset"));
        // 只替换第一处。
        assert_eq!(
            patched.matches("BDMS").count(),
            0,
            "注释里不该出现 BDMS 字面量"
        );
        assert_eq!(patched.matches("bdms.js").count(), 1);
    }

    #[test]
    fn resolve_picks_the_dev_directory_when_nothing_else_exists() {
        // 清掉环境变量时会落到 `src-tauri/../server/qishui-auth-v6`。
        let dir = resolve_asset_dir();
        assert!(dir.ends_with("qishui-auth-v6"), "{}", dir.display());
    }
}
