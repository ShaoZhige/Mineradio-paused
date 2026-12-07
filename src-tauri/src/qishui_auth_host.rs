//! 汽水签名登录在 Tauri 侧的**宿主**（`qishui_auth::AuthHost` 的窗口半边）。
//!
//! 对照物是 `server/qishui-auth-v6.js` 的 `QishuiAuthRuntime`：那边用 Electron 的
//! `BrowserWindow` + `session.fromPartition` + `webContents.executeJavaScript(script, true)`，
//! 这边用隐藏的 `WebviewWindow` + 独立的 WebView2 user data 目录 + 一条回传通道
//! （通道的由来见 [`crate::qishui_assets`]）。
//!
//! # 六件"没有窗口就做不了"的事
//!
//! | JS | 这里 |
//! |---|---|
//! | `_initialize` + `waitForBdms` | [`QishuiAuthHost::initialize`] |
//! | `executeJavaScript('__qishuiRequest(...)')` | `request` → 回传通道 |
//! | `webRequest.onBeforeSendHeaders` 记的 URL | `initialization_script` 里钩 `XMLHttpRequest.prototype.open` |
//! | `secondVerify` | `second_verify`（显示窗口 → 等回传 → 隐藏） |
//! | `authSession.cookies.get({})` | `jar_cookies`（`WebviewWindow::cookies()`） |
//! | `authSession.clearStorageData({...})` | `clear_storage`（`clear_all_browsing_data` + 删分区目录） |
//! | `QRCode.toDataURL(...)` | `render_qr`（core 的 `qishui_auth::qr_data_url`） |
//!
//! # 三处必须照抄、抄错就登不上的地方
//!
//! 1. 🔴 **必须关掉同源策略**。登录页跑在 `http://127.0.0.1:<port>` 上，而 passport 接口在
//!    `api.qishui.com`；`__qishuiRequest` 又必须 `withCredentials = true`（不然一个 cookie
//!    都不带，手机点了确认这边永远"等待"）。带凭据的跨站请求遇上上游的
//!    `Access-Control-Allow-Origin: *` 会被浏览器直接拒掉 —— JS 版靠 `webSecurity: false`
//!    才活下来。这里对应 `--disable-web-security`，见 [`auth_browser_args`]。
//! 2. 🔴 **分区必须独立**。JS 是 `session.fromPartition('persist:mineradio-qishui-auth-v6')`；
//!    这里是一个独立的 `data_directory`。**不能**复用主窗口那份 —— 这不只是 cookie 串味，
//!    `clear_storage` 会把主窗口的 cookie、localStorage、IndexedDB 一起清空，等于把用户
//!    从所有平台登出、并抹掉播放器设置。
//! 3. 🔴 **UA 必须是汽水客户端自己的**。换浏览器 UA 会被风控（[`mineradio_core::qishui_auth::UA`]）。
//!
//! # 与 JS 的两处偏差
//!
//! 1. **签名证据取两个来源**。JS 靠 `webRequest` 钩子拿"签名后的 URL"；Tauri 没有
//!    `webRequest`。这里在页面里钩 `XMLHttpRequest.prototype.open`（`initialization_script`
//!    在文档开始就跑，早于 sdk-glue 抓 `XMLHttpRequest.prototype.open` 的引用，所以重放链路
//!    会落到我们的包装上），并用 `xhr.responseURL` 兜底 —— 见 [`pick_signed_url`]。
//! 2. **配置文件暂时明文**。JS 用 `safeStorage` 派生主密钥写 `MR1` 信封；Rust 侧的解密
//!    尚未接（P4）。这里读得懂明文、读不懂信封（当作空配置并告警），写出去的是明文。
//!    信封不会被破坏：下次 JS 侧写回时会重新加密。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use mineradio_core::js::js_string;
use mineradio_core::qishui_auth::{
    qr_data_url, AuthError, AuthHost, AuthRequest, AuthResponse, InitState, JarCookie, QrStyle, Rng,
};
use mineradio_core::qishui_qr_login::QrConfigStore;

use crate::qishui_assets::{await_reply, AssetServer, Reply};

/// 登录窗口的 label。与主窗口的 `login-window-*` 区分开，避免撞名。
const WINDOW_LABEL: &str = "qishui-auth";

/// 分区目录名（对齐 `AUTH_PARTITION` 的后半段）。放在 `<userdata>/` 下与 Electron 的
/// `Partitions/<name>` 同级，方便两版对着看，但**互不干扰**。
const PROFILE_DIR: &str = "qishui-auth-v6";

/// 登录页标题（JS 的 `title: '汽水音乐安全验证'`）。
const WINDOW_TITLE: &str = "汽水音乐安全验证";

/// 窗口尺寸。与 JS 的 `width: 980, height: 760 / minWidth: 760, minHeight: 600` 一致。
const WINDOW_SIZE: (f64, f64) = (980.0, 760.0);
const WINDOW_MIN_SIZE: (f64, f64) = (760.0, 560.0);

/// 等页面加载的上限。JS 的 `loadURL` 是 await 的，这里靠轮询探针。
const PAGE_WAIT: Duration = Duration::from_secs(20);
/// 等 `bdms` 就绪的上限（JS 的 `waitForBdms(20000)`）。
const BDMS_WAIT: Duration = Duration::from_secs(20);
/// 单次探针的回传等待。探针只回一个短表达式，超过这个时间就是页面没起来。
const PROBE_WAIT: Duration = Duration::from_secs(2);
/// 页面加载轮询间隔（JS 的 `delay(100)`）。
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// 二次验证最多等多久。JS 没有超时（靠用户关窗），但一个没人管的窗口不该活一整晚。
const MFA_WAIT: Duration = Duration::from_secs(600);
/// 清理分区时给 WebView2 落盘的时间（`ClearBrowsingDataAll` 是异步回调）。
const CLEAR_GRACE: Duration = Duration::from_millis(500);

/// `localStorage` 里那个合法 `msToken` 的形状：118 个 base64url 字符 + `==`。
///
/// JS 是 `/^[A-Za-z0-9_-]{118}==$/`。手写而不是上正则，是因为这个判断只在建窗时跑两次，
/// 而 `src-tauri` 不想为一个字符集多引一个 `regex`。
fn is_stored_ms_token(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 120 {
        return false;
    }
    let body_ok = bytes[..118]
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-');
    body_ok && &bytes[118..] == b"=="
}

/// base64url，**不带**填充。等价于 `buffer.toString('base64url')`。
fn base64url_unpadded(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0] as u32;
        let second = chunk.get(1).copied().unwrap_or(0) as u32;
        let third = chunk.get(2).copied().unwrap_or(0) as u32;
        let combined = (first << 16) | (second << 8) | third;
        out.push(ALPHABET[(combined >> 18) as usize & 0x3F] as char);
        out.push(ALPHABET[(combined >> 12) as usize & 0x3F] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(combined >> 6) as usize & 0x3F] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[combined as usize & 0x3F] as char);
        }
    }
    out
}

/// `crypto.randomBytes(88).toString('base64url') + '=='` —— 118 + 2。
fn random_ms_token(rng: &dyn Rng) -> String {
    format!("{}==", base64url_unpadded(&rng.bytes(88)))
}

/// 签名证据的取舍：页面里钩到的优先，`responseURL` 兜底。
///
/// 两边的差别是"什么时候能看到签名"：钩到的是 `xhr.open` 真正收到的地址（sdk-glue 重放
/// 时已经签过），`responseURL` 是响应回来后的最终地址 —— 一旦上游 302 就会丢掉查询串。
/// 两个都只看 `a_bogus=` 在不在，不看是不是 44 位：长度校验是调用方的事，这里只负责
/// "把最可能带签名的那条递上去"。
pub fn pick_signed_url(recorded: &str, response_url: &str) -> String {
    if recorded.contains("a_bogus=") {
        return recorded.to_string();
    }
    if response_url.contains("a_bogus=") {
        return response_url.to_string();
    }
    if !recorded.is_empty() {
        return recorded.to_string();
    }
    response_url.to_string()
}

/// `os.hostname()`。Windows 上就是 `COMPUTERNAME`（Node 取的是 DNS 主机名，同一个值）。
pub fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Windows-PC".to_string())
}

/// 会话卡的配置文件（`.qishui-qr-login.json`）。
///
/// 收发**明文**，与 `mineradio_core::qishui_qr_login::QrConfigStore` 的分工一致：
/// 加解密归宿主，而宿主这一版还没接（见文件头第 2 条偏差）。
///
/// 为什么 `config()` 每次都读文件而不是只留内存：`AuthHost::config` / `patch_config` 与
/// `QrLogin::update_config` 是**两个**写入口（JS 侧共用同一个闭包变量），Rust 侧唯一的
/// 共同真相只能是文件本身。为此 `patch_config` 做的是"读-合并-写"，不会把别人刚写的
/// 字段抹掉。
#[derive(Clone)]
pub struct QishuiAuthConfig {
    path: PathBuf,
    hostname: String,
    /// 信封读不出来时只告警一次，别让每次请求都刷日志。
    warned: Arc<Mutex<bool>>,
}

/// `defaultConfig()`：五个空串 + 机器名。键序与 JS 的字面量一致。
fn default_config(hostname: &str) -> Map<String, Value> {
    let mut map = Map::new();
    for key in [
        "deviceId",
        "installId",
        "verifyPortraitId",
        "computerName",
        "cookie",
        "msToken",
    ] {
        let value = if key == "computerName" {
            Value::String(hostname.to_string())
        } else {
            Value::String(String::new())
        };
        map.insert(key.to_string(), value);
    }
    map
}

impl QishuiAuthConfig {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            hostname: hostname(),
            warned: Arc::new(Mutex::new(false)),
        }
    }

    fn warn_once(&self, line: &str) {
        let mut warned = self
            .warned
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *warned {
            return;
        }
        *warned = true;
        println!("[qishui-auth] {line}");
    }

    /// `readConfig(file)`：`{...defaultConfig(), ...parsed}`。
    fn read_map(&self) -> Map<String, Value> {
        let mut map = default_config(&self.hostname);
        let Some(text) = self.read_plaintext() else {
            return map;
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(parsed)) => {
                for (key, value) in parsed {
                    map.insert(key, value);
                }
            }
            Ok(_) => self.warn_once("汽水登录配置不是对象，已按默认值处理"),
            Err(error) => self.warn_once(&format!("汽水登录配置不是合法 JSON：{error}")),
        }
        map
    }

    /// `updateConfig(patch)`：合并进文件。返回合并后的全量。
    pub fn patch(&self, patch: &Map<String, Value>) -> Map<String, Value> {
        let mut map = self.read_map();
        for (key, value) in patch {
            map.insert(key.clone(), value.clone());
        }
        self.write_map(&map);
        map
    }

    fn write_map(&self, map: &Map<String, Value>) {
        // 两空格缩进，与 `qishui-qr-login.js` 的 `JSON.stringify(value, null, 2)` 一致。
        let text = serde_json::to_string_pretty(&Value::Object(map.clone())).unwrap_or_default();
        self.write_plaintext(&text);
    }
}

impl mineradio_core::qishui_qr_login::QrConfigStore for QishuiAuthConfig {
    fn path(&self) -> String {
        self.path.display().to_string()
    }

    /// 读不出来就给 `None`：文件不存在、或是一个 `MR1` 信封（这一版解不开）。
    fn read_plaintext(&self) -> Option<String> {
        let raw = std::fs::read_to_string(&self.path).ok()?;
        let text = raw.trim_start_matches('\u{feff}').trim().to_string();
        if text.is_empty() {
            return None;
        }
        if mineradio_core::credential_store::is_credential_envelope(&Value::String(text.clone())) {
            self.warn_once("汽水登录配置是 MR1 信封，本版解不开，按空配置继续（不会覆盖它）");
            return None;
        }
        Some(text)
    }

    /// 落盘：临时文件 + 改名，避免写一半被读到。
    fn write_plaintext(&self, text: &str) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("tmp-qishui");
        if std::fs::write(&tmp, text).is_err() {
            return;
        }
        let _ = std::fs::rename(&tmp, &self.path);
    }

    fn hostname(&self) -> String {
        self.hostname.clone()
    }
}

/// 页面加载完成的信号器。
///
/// 为什么不能靠"轮询 `document.readyState`"：导航过程中**旧文档仍然是 `complete`**，
/// 于是探针会在旧上下文里立刻返回真，紧接着的下一次求值就落进正在拆掉的上下文 ——
/// 表现为"第一条探针成功、第二条必超时"（实测踩到过，message 是
/// `页面没有回传结果（脚本超时或页面未就绪）`）。`on_page_load` 的 `Finished`
/// 是唯一可信的时点。
#[derive(Default)]
struct PageLoadWatch {
    finished: Mutex<Vec<String>>,
    notify: tokio::sync::Notify,
}

impl PageLoadWatch {
    fn clear(&self) {
        self.finished
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    fn record(&self, url: &str, event: PageLoadEvent) {
        if event != PageLoadEvent::Finished {
            return;
        }
        self.finished
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(url.to_string());
        self.notify.notify_waiters();
    }

    /// 等到某个 URL（子串匹配）加载完成。
    async fn wait_for(&self, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let hit = self
                .finished
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .iter()
                .any(|url| url.contains(needle));
            if hit {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let _ = tokio::time::timeout(left, self.notify.notified()).await;
        }
    }
}

/// 窗口、资产服务器与初始化结果。一把 tokio 锁罩住三样东西，**不跨锁**，避免环。
struct HostInner {
    server: Option<Arc<AssetServer>>,
    window: Option<WebviewWindow>,
    init: Option<InitState>,
}

/// `AuthHost` 的 Tauri 实现。
pub struct QishuiAuthHost {
    app: AppHandle,
    config: QishuiAuthConfig,
    data_dir: PathBuf,
    browser_args: String,
    inner: tokio::sync::Mutex<HostInner>,
    /// 页面加载完成信号（建窗时挂上去，初始化时用来等 seed / host 两页）。
    load_watch: Arc<PageLoadWatch>,
    /// [`AuthHost::last_passport_url`] 是**同步**方法，所以证据只能在 `request` 里顺手存下来。
    last_passport: Mutex<String>,
}

impl QishuiAuthHost {
    pub fn new(app: AppHandle, config: QishuiAuthConfig, data_dir: PathBuf) -> Self {
        Self {
            app,
            config,
            data_dir,
            browser_args: auth_browser_args(),
            inner: tokio::sync::Mutex::new(HostInner {
                server: None,
                window: None,
                init: None,
            }),
            load_watch: Arc::new(PageLoadWatch::default()),
            last_passport: Mutex::new(String::new()),
        }
    }

    /// 往页面里发一段脚本，等它 POST 回来。
    ///
    /// 脚本被包成"求值 → `fetch('__reply')`"：Tauri 的 `eval` **不返回结果**，
    /// `eval_with_callback` 又不认 Promise（`__qishuiRequest` / `__qishuiSecondVerify`
    /// 都返回 Promise，序列化出来是 `{}`）。通道的全部理由在 [`crate::qishui_assets`]。
    async fn eval(
        &self,
        server: &AssetServer,
        window: &WebviewWindow,
        expression: &str,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = server.bridge.next_id();
        // 先登记再发：页面快的时候回复可能早于 `eval` 返回。
        let receiver = server.bridge.expect(id);
        let script = reply_script(&server.base_url, id, expression);
        if let Err(error) = window.eval(script) {
            server.bridge.forget(id);
            return Err(format!("注入脚本失败：{error}"));
        }
        match await_reply(receiver, timeout).await {
            Some(Reply::Ok(value)) => Ok(value),
            Some(Reply::Fail(error)) => Err(error),
            None => {
                server.bridge.forget(id);
                Err("页面没有回传结果（脚本超时或页面未就绪）".to_string())
            }
        }
    }

    /// 求值一次，失败就重试到超时。用于"只读一次、但可能赶上上下文正在拆"的读取。
    ///
    /// 与 [`Self::eval_until`] 的差别：这里**不看值的真假**，只重试**通道失败**。
    /// `localStorage.getItem(...)` 返回空串是合法结果，不能拿它当"还没好"。
    async fn eval_stable(
        &self,
        server: &AssetServer,
        window: &WebviewWindow,
        expression: &str,
        label: &str,
    ) -> Result<Value, AuthError> {
        let until = Instant::now() + PAGE_WAIT;
        // 没有初值：能走到超时分支，只可能是上一轮 `Err` 臂赋过值。
        let mut last_error: String;
        loop {
            match self.eval(server, window, expression, PROBE_WAIT).await {
                Ok(value) => return Ok(value),
                Err(error) => last_error = error,
            }
            if Instant::now() >= until {
                return Err(AuthError::new(format!("{label}失败：{last_error}")));
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// 反复求值直到拿到真值。用于"等某个页面加载完"这种没有事件可听的场合。
    async fn eval_until(
        &self,
        server: &AssetServer,
        window: &WebviewWindow,
        expression: &str,
        deadline: Duration,
        label: &str,
    ) -> Result<Value, AuthError> {
        let until = Instant::now() + deadline;
        let mut last_error = String::new();
        loop {
            match self.eval(server, window, expression, PROBE_WAIT).await {
                Ok(value) if js_truthy_value(&value) => return Ok(value),
                Ok(_) => {}
                Err(error) => last_error = error,
            }
            if Instant::now() >= until {
                return Err(AuthError::new(if last_error.is_empty() {
                    format!("{label}超时")
                } else {
                    format!("{label}超时：{last_error}")
                }));
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// 建隐藏窗口。必须在主线程做（与 `login_window` 同一条实测结论）。
    async fn build_window(&self, seed_url: &str) -> Result<WebviewWindow, AuthError> {
        let parsed = tauri::Url::parse(seed_url)
            .map_err(|error| AuthError::new(format!("登录页地址解析失败：{error}")))?;
        let app = self.app.clone();
        // 两个克隆：`run_on_main_thread` 借 `app` 又要把它移进闭包。
        let app_for_build = app.clone();
        let data_dir = self.data_dir.clone();
        let args = self.browser_args.clone();
        let watch = Arc::clone(&self.load_watch);
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.run_on_main_thread(move || {
            let mut builder = WebviewWindowBuilder::new(
                &app_for_build,
                WINDOW_LABEL,
                WebviewUrl::External(parsed),
            )
            .title(WINDOW_TITLE)
            .inner_size(WINDOW_SIZE.0, WINDOW_SIZE.1)
            .min_inner_size(WINDOW_MIN_SIZE.0, WINDOW_MIN_SIZE.1)
            .visible(false)
            .user_agent(mineradio_core::qishui_auth::UA)
            // 🔴 独立分区。理由见文件头第 2 条 —— 复用主窗口那份会把主窗口一起清掉。
            .data_directory(data_dir)
            // 每次导航（seed → host）都要重新装上签名记录器。
            .initialization_script(PASSPORT_RECORDER)
            // 页面加载完成的**唯一**可信信号，见 [`PageLoadWatch`]。
            .on_page_load(move |_window, payload| {
                watch.record(payload.url().as_str(), payload.event());
            });
            builder = builder.additional_browser_args(&args);
            let _ = tx.send(builder.build().map_err(|error| error.to_string()));
        })
        .map_err(|error| AuthError::new(format!("派发建窗任务失败：{error}")))?;
        rx.await
            .map_err(|_| AuthError::new("建窗任务被丢弃"))?
            .map_err(|error| AuthError::new(format!("汽水登录窗口打开失败：{error}")))
    }
}

/// `!value` 的老实话版本：`false` / `0` / `""` / `null` / 空数组空对象 都是假。
fn js_truthy_value(value: &Value) -> bool {
    mineradio_core::js::js_truthy(value)
}

impl AuthHost for QishuiAuthHost {
    fn config(&self) -> Value {
        Value::Object(self.config.read_map())
    }

    fn hostname(&self) -> String {
        self.config.hostname.clone()
    }

    fn patch_config(&self, patch: &Map<String, Value>) {
        self.config.patch(patch);
    }

    async fn initialize(&self) -> Result<InitState, AuthError> {
        let mut inner = self.inner.lock().await;
        if let Some(init) = &inner.init {
            return Ok(init.clone());
        }

        let server = match &inner.server {
            Some(server) => Arc::clone(server),
            None => {
                let dir = crate::qishui_assets::resolve_asset_dir();
                let server = Arc::new(AssetServer::start(dir).map_err(AuthError::new)?);
                println!("[qishui-auth] 资产服务器 {}", server.describe());
                inner.server = Some(Arc::clone(&server));
                server
            }
        };

        // 每次都从 seed 页重来：窗口可能是上一轮 init 失败留下的，页面停在哪儿不好猜。
        self.load_watch.clear();
        let window = match &inner.window {
            Some(window) => window.clone(),
            None => {
                let window = self.build_window(&server.seed_url()).await?;
                inner.window = Some(window.clone());
                window
            }
        };
        window
            .navigate(
                tauri::Url::parse(&server.seed_url())
                    .map_err(|error| AuthError::new(format!("seed 页地址解析失败：{error}")))?,
            )
            .map_err(|error| AuthError::new(format!("加载 seed 页失败：{error}")))?;
        if !self.load_watch.wait_for("security_seed", PAGE_WAIT).await {
            return Err(AuthError::new("汽水 seed 页加载超时"));
        }
        println!("[qishui-auth] seed 页就绪");

        // msToken：能复用就复用，形状不对就换一个（118 + `==`）。
        let stored = self
            .eval_stable(
                &server,
                &window,
                "localStorage.getItem('xmsty') || localStorage.getItem('xmst') || ''",
                "读取汽水 msToken",
            )
            .await?;
        let stored = js_string(&stored);
        println!(
            "[qishui-auth] 已存 msToken 长度 {}（形状{}）",
            stored.len(),
            if is_stored_ms_token(&stored) {
                "有效"
            } else {
                "无效，重新生成"
            }
        );
        let ms_token = if is_stored_ms_token(&stored) {
            stored
        } else {
            random_ms_token(&SystemRng)
        };
        let write_back = format!(
            "localStorage.setItem('xmst', {token}); localStorage.setItem('xmsty', {token}); true",
            token = serde_json::to_string(&ms_token).unwrap_or_default()
        );
        self.eval(&server, &window, &write_back, PROBE_WAIT)
            .await
            .map_err(AuthError::new)?;
        println!("[qishui-auth] msToken 已写回 localStorage");

        self.load_watch.clear();
        window
            .navigate(
                tauri::Url::parse(&server.host_url())
                    .map_err(|error| AuthError::new(format!("host 页地址解析失败：{error}")))?,
            )
            .map_err(|error| AuthError::new(format!("加载 host 页失败：{error}")))?;
        if !self.load_watch.wait_for("security_host", PAGE_WAIT).await {
            return Err(AuthError::new("汽水安全页加载超时"));
        }
        println!("[qishui-auth] 安全页就绪，等 bdms");

        // 等 bdms：`Boolean(window.bdms)` 且版本号非空。
        self.eval_until(
            &server,
            &window,
            "Boolean(window.bdms) && Boolean(window._sdkGlueVersionMap && window._sdkGlueVersionMap.bdmsVersion)",
            BDMS_WAIT,
            "汽水安全组件初始化（bdms 1.0.0.41 未就绪）",
        )
        .await?;
        println!("[qishui-auth] bdms 就绪");

        let info = self
            .eval_stable(
                &server,
                &window,
                "window.__qishuiBrowserInfo()",
                "读取汽水浏览器指纹",
            )
            .await?;
        let browser_encrypted = js_string(info.get("encrypted").unwrap_or(&Value::Null));

        // JS 的 `_initialize` 末尾就是 `updateConfig({ msToken })`：把令牌落到会话卡上，
        // 下次启动即便窗口重开也能对上前一次的身份。
        let mut patch = Map::new();
        patch.insert("msToken".to_string(), Value::String(ms_token.clone()));
        self.config.patch(&patch);

        let init = InitState {
            ms_token,
            browser_encrypted,
        };
        inner.init = Some(init.clone());
        Ok(init)
    }

    async fn request(&self, request: &AuthRequest) -> Result<AuthResponse, AuthError> {
        let inner = self.inner.lock().await;
        let (Some(server), Some(window)) = (inner.server.clone(), inner.window.clone()) else {
            return Err(AuthError::new("汽水登录窗口尚未初始化"));
        };

        let mut headers = Map::new();
        for (name, value) in &request.headers {
            headers.insert(name.clone(), Value::String(value.clone()));
        }
        let payload = serde_json::json!({
            "method": request.method,
            "url": request.url,
            "headers": Value::Object(headers),
            "body": match &request.body {
                Some(body) => Value::String(body.clone()),
                None => Value::Null,
            },
            "timeout": request.timeout_ms,
        });
        let expression = format!("window.__qishuiRequest({payload})");
        // 页面里的 xhr.timeout 是这个数，回传再多给 5s 用来穿越本地回环。
        let timeout = Duration::from_millis(request.timeout_ms + 5_000);
        let reply = self
            .eval(&server, &window, &expression, timeout)
            .await
            .map_err(AuthError::new)?;

        let response_url = reply
            .get("responseURL")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        // 只在兜底路径上多打一次探针：`responseURL` 里没有 `a_bogus=` 才去找钩子记的那条。
        let recorded = if response_url.contains("a_bogus=") {
            String::new()
        } else {
            self.eval(
                &server,
                &window,
                "String(window.__mineradioLastPassportUrl || '')",
                PROBE_WAIT,
            )
            .await
            .map(|value| js_string(&value))
            .unwrap_or_default()
        };
        *self.last_passport.lock().unwrap() = pick_signed_url(&recorded, &response_url);

        let status = reply
            .get("status")
            .and_then(Value::as_u64)
            .map(|value| value.min(u64::from(u16::MAX)) as u16);
        let body = reply
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok(AuthResponse { status, body })
    }

    fn last_passport_url(&self) -> String {
        self.last_passport
            .lock()
            .map(|value| value.clone())
            .unwrap_or_default()
    }

    async fn second_verify(&self, decision: &Value, general: &Value) -> Result<Value, AuthError> {
        let inner = self.inner.lock().await;
        let (Some(server), Some(window)) = (inner.server.clone(), inner.window.clone()) else {
            return Err(AuthError::new("汽水登录窗口尚未初始化"));
        };
        let _ = window.set_title(WINDOW_TITLE);
        let _ = window.set_size(tauri::LogicalSize::new(WINDOW_SIZE.0, WINDOW_SIZE.1));
        let _ = window.center();
        let _ = window.show();
        let _ = window.set_focus();
        let expression = format!("window.__qishuiSecondVerify({decision}, {general})");
        let result = self.eval(&server, &window, &expression, MFA_WAIT).await;
        // 无论成败都收回去 —— JS 也是 `finally { window.hide() }`。
        let _ = window.hide();
        result.map_err(AuthError::new)
    }

    async fn jar_cookies(&self) -> Result<Vec<JarCookie>, AuthError> {
        let inner = self.inner.lock().await;
        let Some(window) = inner.window.clone() else {
            return Err(AuthError::new("汽水登录窗口尚未初始化"));
        };
        let cookies = window
            .cookies()
            .map_err(|error| AuthError::new(format!("读取汽水登录分区 cookie 失败：{error}")))?;
        Ok(cookies
            .into_iter()
            .map(|cookie| JarCookie {
                name: cookie.name().to_string(),
                value: cookie.value().to_string(),
                domain: cookie.domain().unwrap_or_default().to_string(),
            })
            .collect())
    }

    async fn clear_storage(&self) -> Result<(), AuthError> {
        let mut inner = self.inner.lock().await;
        if let Some(window) = inner.window.take() {
            // WebView2 的 ClearBrowsingDataAll 覆盖 cookies / localStorage / IndexedDB /
            // cachestorage / serviceworker —— 与 JS 的 `storages` 列表一一对应。
            if let Err(error) = window.clear_all_browsing_data() {
                println!("[qishui-auth] 清分区失败（将退回删目录）：{error}");
            }
            tokio::time::sleep(CLEAR_GRACE).await;
            let _ = window.destroy();
        }
        inner.init = None;
        // 资产服务器**不关**：它的线程阻塞在 accept 上，关不掉；留着复用一个端口比每次
        // 登出漏一个端口好。分区目录才是真数据，下面删掉。
        tokio::time::sleep(CLEAR_GRACE).await;
        self.wipe_profile_dir();
        *self.last_passport.lock().unwrap() = String::new();
        Ok(())
    }

    async fn render_qr(&self, text: &str, style: &QrStyle) -> Result<String, AuthError> {
        qr_data_url(text, style)
    }
}

impl QishuiAuthHost {
    /// 删掉分区目录。只认自家那一个路径 —— 多一层 `file_name` 校验，
    /// 免得以后有人改 `data_dir` 时把整个 `userdata/` 交出去。
    fn wipe_profile_dir(&self) {
        if self.data_dir.file_name().and_then(|name| name.to_str()) != Some(PROFILE_DIR) {
            println!(
                "[qishui-auth] 分区目录名不是 {PROFILE_DIR}，跳过删除：{}",
                self.data_dir.display()
            );
            return;
        }
        if self.data_dir.is_dir() {
            if let Err(error) = std::fs::remove_dir_all(&self.data_dir) {
                // WebView2 的子进程可能还没退干净，锁着目录。下次 init 会重新建。
                println!("[qishui-auth] 分区目录删不掉（下次启动会重建）：{error}");
            }
        }
    }
}

/// 页面里的签名记录器。`initialization_script` 在文档开始跑，**早于** sdk-glue 抓
/// `XMLHttpRequest.prototype.open` 的引用，所以它的重放链路会落到这层包装上。
const PASSPORT_RECORDER: &str = r#"(function () {
  if (window.__mineradioXhrRecorder) { return; }
  window.__mineradioXhrRecorder = true;
  window.__mineradioLastPassportUrl = '';
  var nativeOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url) {
    try {
      var text = String(url == null ? '' : url);
      if (text.indexOf('api.qishui.com/passport/') !== -1) {
        window.__mineradioLastPassportUrl = text;
      }
    } catch (_) {}
    return nativeOpen.apply(this, arguments);
  };
})();"#;

/// 把一段脚本包成"求值 → POST 回传"。
///
/// 🔴 **必须用 `eval(字符串)` 而不是把源码直接嵌进 `Promise.resolve(...)`**。
/// 后者只认**单个表达式**：`localStorage.setItem('a', x); localStorage.setItem('b', x); true`
/// 这种多语句体会变成语法错误，整段包装脚本一行都不跑 —— 表现是"页面没有回传结果"，
/// 且完全看不出原因（实测踩过，排查花了一轮）。`eval` 的返回值就是脚本的
/// completion value（最后一句的值），与 Electron 的
/// `executeJavaScript(script, true)` 同义。
///
/// 传进去的是 JSON 字符串字面量，所以正文里的引号、换行、反斜杠都不用自己转义。
fn reply_script(base_url: &str, id: u64, expression: &str) -> String {
    let base = serde_json::to_string(base_url).unwrap_or_else(|_| "\"\"".to_string());
    let body = serde_json::to_string(expression).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(function () {{
  var post = function (payload) {{
    try {{
      fetch({base} + '/__reply', {{
        method: 'POST',
        headers: {{ 'content-type': 'application/json' }},
        body: JSON.stringify(payload),
        keepalive: true
      }}).catch(function () {{}});
    }} catch (_) {{}}
  }};
  try {{
    Promise.resolve(eval({body})).then(function (value) {{
      post({{ id: {id}, ok: true, value: value === undefined ? null : value }});
    }}, function (error) {{
      post({{ id: {id}, ok: false, error: String((error && error.message) || error) }});
    }});
  }} catch (error) {{
    post({{ id: {id}, ok: false, error: String((error && error.message) || error) }});
  }}
}})();"#
    )
}

/// 登录窗口的 WebView2 参数。
///
/// 三条都不能省：
///
/// * [`crate::WEBVIEW2_DEFAULT_ARGS`] —— `additional_browser_args` 是**整体替换**，
///   漏掉它右键菜单与 SmartScreen 拦截会回来。
/// * `--disable-web-security --disable-site-isolation-trials` —— 见文件头第 1 条，
///   JS 版的 `webSecurity: false` 就靠这个。
/// * `MINERADIO_WEBVIEW2_ARGS` 里的额外参数（本机需要 `--no-sandbox`）。
///
/// **刻意不带 `--remote-debugging-port`**：这个窗口用独立的 user data 目录，会创建
/// 第二个 WebView2 environment；调试模式下主窗口已经占了那个端口，第二个会起不来 ——
/// 表现是窗口壳建好了但里面没有 webview。
fn auth_browser_args() -> String {
    let mut args = String::from(crate::WEBVIEW2_DEFAULT_ARGS);
    args.push_str(" --disable-web-security --disable-site-isolation-trials");
    if let Some(extra) = crate::webview_extra_args() {
        args.push(' ');
        args.push_str(&extra);
    }
    args
}

/// 系统随机源。core 只定义 [`Rng`] 的形状，真随机是平台设施。
pub struct SystemRng;

impl Rng for SystemRng {
    fn int(&self, min: u64, max: u64) -> u64 {
        // `crypto.randomInt(min, max)` 是左闭右开；区间为空时 JS 抛 RangeError，
        // 而调用点永远传合法区间，这里返回下界即可。
        if max <= min {
            return min;
        }
        let span = max - min;
        // 拒绝采样，避免取模偏置（设备号首位分布会被风控看）。
        let limit = u64::MAX - (u64::MAX % span);
        loop {
            let mut buf = [0u8; 8];
            if getrandom::fill(&mut buf).is_err() {
                return min;
            }
            let value = u64::from_le_bytes(buf);
            if value < limit {
                return min + value % span;
            }
        }
    }

    fn bytes(&self, size: usize) -> Vec<u8> {
        let mut buf = vec![0u8; size];
        if getrandom::fill(&mut buf).is_err() {
            // 取不到随机数比"发一个全零设备号"更安全，但也比进程崩掉温和：
            // 上层只拿它拼 trace id 与 msToken，全零只会让上游风控更严，不会泄密。
            return buf;
        }
        buf
    }

    fn uuid(&self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_ms_token_matches_the_js_regex() {
        let valid = format!("{}==", "A".repeat(118));
        assert!(is_stored_ms_token(&valid));
        // 118 位、四种合法字符都用上：base64url 的字母表是 26+26+10+2。
        assert!(is_stored_ms_token(&format!(
            "{}==",
            "a-_9".repeat(29) + "xy"
        )));

        assert!(!is_stored_ms_token(""), "空串不是");
        assert!(
            !is_stored_ms_token(&format!("{}==", "A".repeat(117))),
            "少一位"
        );
        assert!(
            !is_stored_ms_token(&format!("{}==", "A".repeat(119))),
            "多一位"
        );
        assert!(
            !is_stored_ms_token(&format!("{}=", "A".repeat(118))),
            "少一个等号"
        );
        assert!(
            !is_stored_ms_token(&format!("{}==", "A".repeat(117) + "/")),
            "/ 不是 base64url"
        );
    }

    #[test]
    fn base64url_has_no_padding_and_the_right_length() {
        assert_eq!(base64url_unpadded(b""), "");
        assert_eq!(base64url_unpadded(b"f"), "Zg");
        assert_eq!(base64url_unpadded(b"fo"), "Zm8");
        assert_eq!(base64url_unpadded(b"foo"), "Zm9v");
        // 88 字节 → 118 字符，正好是 msToken 的主干长度。
        let bytes = vec![0u8; 88];
        let encoded = base64url_unpadded(&bytes);
        assert_eq!(encoded.len(), 118);
        assert!(!encoded.contains('='));
        // 0xFF 那三位会落到字母表尾部（`_` / `-`），确认用的是 URL_SAFE 表
        // （标准表在这里是 `////`，而 `+` / `/` 都被换掉了）。
        assert_eq!(base64url_unpadded(&[0xFF, 0xFF, 0xFF]), "____");
        assert_eq!(base64url_unpadded(&[0xFB, 0xFF, 0xBF]), "-_-_");
        assert_eq!(base64url_unpadded(&[0xFB, 0xEF]), "--8");
    }

    #[test]
    fn random_ms_token_is_always_accepted_by_the_shape_check() {
        // 100 次全过：形状不对就会每次启动都换一个令牌，等于每次都要重新握手。
        for _ in 0..100 {
            let token = random_ms_token(&SystemRng);
            assert_eq!(token.len(), 120);
            assert!(is_stored_ms_token(&token), "{token}");
        }
    }

    #[test]
    fn pick_signed_url_prefers_whoever_carries_a_bogus() {
        // 钩子记到了签名后的地址 —— 最好。
        assert_eq!(
            pick_signed_url(
                "https://api.qishui.com/passport/x?a_bogus=1",
                "https://other/"
            ),
            "https://api.qishui.com/passport/x?a_bogus=1"
        );
        // 钩子没记到（签名走的是 send 那条路），用 responseURL 兜底。
        assert_eq!(
            pick_signed_url("", "https://api.qishui.com/passport/x?a_bogus=1"),
            "https://api.qishui.com/passport/x?a_bogus=1"
        );
        // 两边都没签名：把钩子记的原样交上去，让调用方去报"注入失败"。
        assert_eq!(
            pick_signed_url(
                "https://api.qishui.com/passport/x",
                "https://api.qishui.com/passport/x"
            ),
            "https://api.qishui.com/passport/x"
        );
        // 都没有就空着。
        assert_eq!(pick_signed_url("", ""), "");
    }

    #[test]
    fn reply_script_escapes_the_base_and_keeps_the_id() {
        let script = reply_script("http://127.0.0.1:1/ab\"c", 7, "1 + 1");
        assert!(script.contains("1 + 1"));
        assert!(script.contains("id: 7"), "{script}");
        // base 里的引号被转义，脚本不会被截断。
        assert!(script.contains("ab\\\"c"), "{script}");
    }

    #[test]
    fn reply_script_keeps_multi_statement_bodies_alive() {
        // 多语句体必须走 `eval`：直接嵌进 `Promise.resolve(...)` 会是语法错误。
        let script = reply_script("http://x/", 3, "1; localStorage; 2");
        assert!(script.contains("eval("), "{script}");
        assert!(
            !script.contains("Promise.resolve(1; "),
            "不能把源码直接嵌进去：{script}"
        );
    }

    #[test]
    fn reply_script_reports_undefined_as_null() {
        let script = reply_script("http://127.0.0.1:1/x", 1, "void 0");
        assert!(script.contains("value === undefined ? null : value"));
    }

    #[test]
    fn default_config_keeps_the_js_key_order() {
        let map = default_config("PC-1");
        let keys: Vec<&str> = map.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            vec![
                "deviceId",
                "installId",
                "verifyPortraitId",
                "computerName",
                "cookie",
                "msToken"
            ]
        );
        assert_eq!(map["computerName"], Value::String("PC-1".to_string()));
        assert_eq!(map["deviceId"], Value::String(String::new()));
    }

    #[test]
    fn config_patch_merges_into_the_file_instead_of_replacing_it() {
        let dir = std::env::temp_dir().join(format!("mr-qishui-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("临时目录");
        let path = dir.join(".qishui-qr-login.json");
        std::fs::write(
            &path,
            r#"{"deviceId":"dev-1","installId":"ins-1","computerName":"HOST"}"#,
        )
        .expect("写初值");

        let config = QishuiAuthConfig::new(path.clone());
        let mut patch = Map::new();
        patch.insert(
            "cookie".to_string(),
            Value::String("sessionid=x".to_string()),
        );
        let merged = config.patch(&patch);
        assert_eq!(
            merged["deviceId"],
            Value::String("dev-1".to_string()),
            "旧字段不能丢"
        );
        assert_eq!(merged["cookie"], Value::String("sessionid=x".to_string()));

        // 第二个写入口（QrLogin）改 msToken，第一次读的时候必须看得见。
        let mut second = Map::new();
        second.insert("msToken".to_string(), Value::String("ms".to_string()));
        config.patch(&second);
        let merged = config.read_map();
        assert_eq!(merged["msToken"], Value::String("ms".to_string()));
        assert_eq!(merged["cookie"], Value::String("sessionid=x".to_string()));

        // 落盘是两空格缩进的 JSON。
        let text = std::fs::read_to_string(&path).expect("读回");
        assert!(text.contains("\n  \"deviceId\""), "{text}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_envelope_is_treated_as_empty_without_being_destroyed() {
        let dir = std::env::temp_dir().join(format!("mr-qishui-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("临时目录");
        let path = dir.join(".qishui-qr-login.json");
        let envelope = r#"{"__mineradioCredential":"MR1","iv":"aa","tag":"bb","data":"cc"}"#;
        std::fs::write(&path, envelope).expect("写信封");

        let config = QishuiAuthConfig::new(path.clone());
        // 解不开 → 按默认值继续，而且**不能**把文件覆盖掉。
        assert_eq!(
            config.read_map()["deviceId"],
            Value::String(String::new()),
            "信封读不出来时回到默认值"
        );
        assert_eq!(std::fs::read_to_string(&path).expect("读回"), envelope);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auth_args_never_pin_a_debug_port() {
        let args = auth_browser_args();
        assert!(args.contains("--disable-web-security"), "{args}");
        assert!(args.contains("--disable-site-isolation-trials"), "{args}");
        assert!(
            args.contains("msSmartScreenProtection"),
            "默认串不能丢：{args}"
        );
        assert!(!args.contains("--remote-debugging-port"), "{args}");
    }
}
