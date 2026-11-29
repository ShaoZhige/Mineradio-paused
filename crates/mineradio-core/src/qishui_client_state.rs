//! `server/qishui-client-bridge.js` 的宿主 IO 与状态机层。
//!
//! 纯逻辑原语（目录遍历、请求头拼接、文件清单、设备号校验）在
//! [`crate::qishui_client_bridge`]；这里搬的是**会碰系统和会记状态**的那一半：
//! 候选安装目录、原生模块探测与暂存、设备身份落盘、授权记录的读写与失效判定、
//! 以及「签名降级链」的每一次分支。
//!
//! # 为什么这一层也要搬
//!
//! 它看起来只是薄壳，但用户真正会撞上的问题全在这里：
//! 1. [`candidate_client_roots`] 的**候选顺序与去重**——错一处就是「找不到客户端」；
//! 2. [`QishuiClientBridge::resolve_native`] 的 **7 种 reason**——用户报的
//!    「为什么不能签名」只能靠它区分；
//! 3. **失败也会被缓存**（`attempted && !available` 直接返回），只有 `reset` 才清；
//! 4. 授权记录会**自己失效**：`nativeDir` 下的 `bdms.node` 被移走就当作未授权；
//! 5. `sign` 的降级顺序：`client_not_authorized` 与 `signer_unavailable` 是两条不同的路，
//!    前者表示用户没授权，后者表示授权了但模块坏了——文案与排查方向完全不同。
//!
//! # 与 JS 的逐点对齐（改之前先读这一节）
//!
//! 1. **副作用全部走 [`BridgeHost`]**。没有 `dyn`，泛型单态化，回放时换一个内存实现。
//! 2. **`readOrCreateDeviceId` 的 try 范围是个坑**：`readFileSync` 抛错（文件不存在）
//!    会让整个 `try` 中断，**不会顺手把 preferred 写进文件**。只有「读到了但内容不同」
//!    才写。这里逐字复刻，见 [`QishuiClientBridge::read_or_create_device_id`]。
//! 3. **`launchClient` 的 400ms 是假的**。JS 里 `spawn` 成功后挂一个 400ms 定时器就当作
//!    成功（客户端是否真起来由用户判断）。所以 [`BridgeHost::launch`] 同步返回
//!    「spawn 有没有抛错」即可，不必真的等——差别只在「Spawn 后立刻 error 事件」这种
//!    情况：JS 要等事件，同步实现当场返回失败，更严格且不影响成功路径。
//! 4. **`status` 对象是共享引用的**。`ensureSigner` 里 init 失败会**改**缓存里的那个
//!    status（`available=false` / `ready=false` / `reason='native_init_failed'`），
//!    之后 `getStatus()` 必须能看到改后的值。这里用 `RefCell<Option<Probe>>` 复刻。
//! 5. **`path.join` 的中间值不必逐字一致**。所有候选路径都要先过 `existingDirectory`
//!    （[`BridgeHost::resolve_dir`]）才可能进结果，而结果里存的是 resolve 之后的规范值。
//!    所以 [`join_path`] 拼出来的分隔符与 Node 在 win32 上的不完全相同也无妨——
//!    回放侧的 `resolve_dir` 按归一化后的键查表，输出的是录制时的规范值。
//! 6. **`Object.keys(parsed).length`**：签名头解析结果为空对象才算 `empty_signature`。

use std::cell::{Cell, RefCell};

use serde_json::{Map, Value};

use crate::js::{js_trim, num};
use crate::qishui_client_bridge::{
    build_header_line_payload, cache_dir_for, find_client_executable, find_native_module_dir,
    is_usable_device_id, join_path, native_files_in, normalize_text, parse_header_line_payload,
    DirLister, NativeFile, NATIVE_MODULE_NAME,
};

// ── 常量：全部照抄 JS，改之前先确认那边没动 ──────────────────────────────────

/// 缓存目录里的设备身份文件名。
pub const DEVICE_ID_FILE: &str = "device-id.txt";
/// 缓存目录里的授权记录文件名。
pub const AUTHORIZATION_FILE: &str = "authorization.json";
/// 覆盖客户端安装目录的环境变量。
pub const CLIENT_DIR_ENV_KEY: &str = "QISHUI_CLIENT_DIR";
/// 授权自检用的 URL（JS 里写死的常量，改它等于改自检的覆盖面）。
pub const SELF_TEST_URL: &str =
    "https://api.qishui.com/luna/pc/track_v2?aid=386088&app_name=luna_pc";

// ── 注入点 ────────────────────────────────────────────────────────────────

/// 宿主平台。`Other` 对应 JS 里 `supported === false` 的那一支（freebsd 等）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Win32,
    MacOs,
    Linux,
    Other,
}

/// 加载原生签名模块的结果。
///
/// 三者对应 JS 里的三条路：`require` 抛错（`native_load_failed`）、
/// `normalizeBinding` 返回 null（`binding_unsupported`）、可用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingLoad {
    Ready,
    Unsupported,
    Failed(String),
}

/// 这一层需要的全部系统能力。
///
/// 每个方法都对着 JS 里一个具体调用，注释里写了它的 JS 原型。实现方要复刻的是
/// **容错语义**：读不到一律 `None`，不抛错。
pub trait BridgeHost: DirLister {
    fn platform(&self) -> Platform;
    /// `BRIDGE_ENABLED`（`process.env.QISHUI_CLIENT_BRIDGE !== '0'`）。
    fn bridge_enabled(&self) -> bool;
    fn env(&self, key: &str) -> Option<String>;
    fn home_dir(&self) -> String;
    /// `CACHE_ROOT`（`QISHUI_NATIVE_CACHE_DIR` 或 `~/.mineradio/qishui-native`）。
    fn cache_root(&self) -> String;
    /// `existingDirectory()`：不是目录就给 `None`，是目录给 `path.resolve()` 的结果。
    fn resolve_dir(&self, candidate: &str) -> Option<String>;
    /// `fs.mkdirSync(dir, { recursive: true, mode: 0o700 })`：成不成。
    fn ensure_private_dir(&self, dir: &str) -> bool;
    /// `fs.readFileSync(path, 'utf8')`：读不到（不存在 / 是目录 / 没权限）给 `None`。
    fn read_text(&self, path: &str) -> Option<String>;
    /// `mkdir(parent) + fs.writeFileSync(path, contents, { mode: 0o600 })`。
    fn write_text_private(&self, path: &str, contents: &str) -> bool;
    /// `fs.statSync(path).size`：不存在给 `None`。
    fn stat_size(&self, path: &str) -> Option<i64>;
    /// `fs.statSync(path).isFile()`：不存在给 `false`。
    fn is_file(&self, path: &str) -> bool;
    /// `fs.copyFileSync(from, to)`。
    fn copy_file(&self, from: &str, to: &str) -> bool;
    /// `fs.chmodSync(path, 0o600)`：失败无所谓，JS 也吞掉。
    fn chmod_private(&self, path: &str) -> bool;
    /// `fs.rmSync(path, { force: true })`。
    fn remove_file(&self, path: &str) -> bool;
    /// `Date.now()`。
    fn now_ms(&self) -> i64;
    /// `crypto.randomInt(min, max)`：**左闭右开**。
    fn random_int(&self, min: i64, max: i64) -> i64;
    /// `spawn(exe, [], { detached: true, stdio: 'ignore' })`：抛错返回 `Err(message)`。
    fn launch(&self, executable: &str) -> Result<(), String>;
    /// `require(modulePath)` + `normalizeBinding()`。
    fn load_binding(&self, module_path: &str) -> BindingLoad;
    /// `binding.init({ deviceId })`。
    fn init_binding(&self, device_id: &str) -> Result<(), String>;
    /// `binding.generateHttpSignatureHeaders(url, payload)`，返回原始字符串。
    fn generate_signature(&self, url: &str, payload: &str) -> Result<String, String>;
}

// ── 候选安装目录 ──────────────────────────────────────────────────────────

/// JS 的 `/汽水|soda\s?music|qishui|qishuimusic/i`。
///
/// `\s` 用的是 JS 的空白集合（比 Rust 的 `char::is_whitespace` 多 `U+FEFF`、少 `U+0085`）。
pub fn matches_client_dir_name(name: &str) -> bool {
    let lower: Vec<char> = name.to_lowercase().chars().collect();
    if contains_chars(&lower, "汽水") || contains_chars(&lower, "qishui") {
        return true;
    }
    // `soda\s?music`：soda + 可选一个 JS 空白 + music。
    let mut index = 0;
    while index + 4 <= lower.len() {
        if starts_with_chars(&lower[index..], "soda") {
            let mut cursor = index + 4;
            if cursor < lower.len() && is_js_space(lower[cursor]) {
                cursor += 1;
            }
            if starts_with_chars(&lower[cursor..], "music") {
                return true;
            }
        }
        index += 1;
    }
    false
}

/// JS `\s` 的字符集。注意**含 `U+FEFF`、不含 `U+0085`**。
///
/// `U+2000`–`U+200A` 是一个区间，单独判；其余是离散的。
const JS_SPACES: [char; 14] = [
    '\t', '\n', '\u{0b}', '\u{0c}', '\r', ' ', '\u{a0}', '\u{1680}', '\u{2028}', '\u{2029}',
    '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
];

fn is_js_space(ch: char) -> bool {
    JS_SPACES.contains(&ch) || ('\u{2000}'..='\u{200a}').contains(&ch)
}

fn starts_with_chars(haystack: &[char], needle: &str) -> bool {
    let mut cursor = haystack.iter();
    for expected in needle.chars() {
        if cursor.next() != Some(&expected) {
            return false;
        }
    }
    true
}

fn contains_chars(haystack: &[char], needle: &str) -> bool {
    let width = needle.chars().count();
    if width == 0 {
        return true;
    }
    if haystack.len() < width {
        return false;
    }
    (0..=haystack.len() - width).any(|index| starts_with_chars(&haystack[index..], needle))
}

/// 官方客户端的候选安装位置，**按 JS 的顺序**（顺序决定哪一份被选中）。
///
/// 去重的键是 `existingDirectory` 的返回值（已 resolve），所以 `LOCALAPPDATA` 与
/// `APPDATA` 指向同一处时只留第一次出现的那个。
pub fn candidate_client_roots<H: BridgeHost>(host: &H) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();

    // 用一个内部函数而不是闭包：要同时改 roots 与 seen，闭包会自借。
    fn push<H: BridgeHost>(host: &H, value: &str, roots: &mut Vec<String>, seen: &mut Vec<String>) {
        let Some(resolved) = host.resolve_dir(value) else {
            return;
        };
        if resolved.is_empty() || seen.iter().any(|item| item == &resolved) {
            return;
        }
        seen.push(resolved.clone());
        roots.push(resolved);
    }

    // 显式覆盖优先。
    if let Some(value) = host.env(CLIENT_DIR_ENV_KEY) {
        push(host, &value, &mut roots, &mut seen);
    }

    let home = host.home_dir();
    match host.platform() {
        Platform::Win32 => {
            let local_app_data = non_empty(host.env("LOCALAPPDATA"));
            let app_data = non_empty(host.env("APPDATA"));
            let bases: Vec<String> = [
                local_app_data
                    .as_ref()
                    .map(|base| join_path(base, "Programs")),
                local_app_data.clone(),
                app_data.clone(),
                non_empty(host.env("ProgramFiles")).or_else(|| non_empty(host.env("PROGRAMFILES"))),
                non_empty(host.env("ProgramFiles(x86)")),
            ]
            .into_iter()
            .flatten()
            .collect();
            let names = ["汽水音乐", "SodaMusic", "Soda Music", "qishui"];
            for base in &bases {
                for name in names {
                    push(host, &join_path(base, name), &mut roots, &mut seen);
                }
            }
            // 官网安装器偶尔用带版本或公司前缀的目录名，浅扫一层兜底。
            let scan_roots: Vec<String> = [
                local_app_data
                    .as_ref()
                    .map(|base| join_path(base, "Programs")),
                local_app_data,
                app_data,
            ]
            .into_iter()
            .flatten()
            .collect();
            for scan_root in &scan_roots {
                for entry in host.list(scan_root) {
                    if entry.is_dir && matches_client_dir_name(&entry.name) {
                        push(host, &entry.path, &mut roots, &mut seen);
                    }
                }
            }
        }
        Platform::MacOs => {
            let names = ["汽水音乐", "SodaMusic", "Soda Music"];
            for name in names {
                let bundle = format!("{name}.app");
                push(
                    host,
                    &join_path("/Applications", &bundle),
                    &mut roots,
                    &mut seen,
                );
                push(
                    host,
                    &join_path(&join_path(&home, "Applications"), &bundle),
                    &mut roots,
                    &mut seen,
                );
            }
            for entry in host.list("/Applications") {
                if entry.is_dir && matches_client_dir_name(&entry.name) {
                    push(host, &entry.path, &mut roots, &mut seen);
                }
            }
        }
        Platform::Linux | Platform::Other => {
            let names = ["汽水音乐", "SodaMusic", "soda-music"];
            for name in names {
                push(
                    host,
                    &join_path(&join_path(&home, ".local/share"), name),
                    &mut roots,
                    &mut seen,
                );
                push(host, &join_path("/opt", name), &mut roots, &mut seen);
                push(
                    host,
                    &join_path(&join_path(&home, "Applications"), name),
                    &mut roots,
                    &mut seen,
                );
            }
        }
    }

    // Wine：官方客户端在 Linux/macOS 下的常见安装痕迹（issue #452）。
    if host.platform() != Platform::Win32 {
        let wine_users = join_path(&home, ".wine/drive_c/users");
        for user_entry in host.list(&wine_users) {
            if !user_entry.is_dir {
                continue;
            }
            let programs = join_path(&user_entry.path, "AppData/Local/Programs");
            for nested in host.list(&programs) {
                if nested.is_dir && matches_client_dir_name(&nested.name) {
                    push(host, &nested.path, &mut roots, &mut seen);
                }
            }
        }
    }

    roots
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|item| !item.is_empty())
}

// ── 主体 ──────────────────────────────────────────────────────────────────

/// 一次原生模块探测的结果（`resolveNative()` 的 `status` 对象）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Probe {
    supported: bool,
    enabled: bool,
    installed: bool,
    available: bool,
    ready: bool,
    client_dir: String,
    executable: String,
    native_dir: String,
    reason: String,
    error: String,
}

/// `createQishuiClientBridge()` 的等价物：状态全在 `RefCell` / `Cell` 里，
/// 方法一律 `&self`（JS 那边本来就没有借用检查这一层）。
pub struct QishuiClientBridge<H: BridgeHost> {
    host: H,
    cached_status: RefCell<Option<Probe>>,
    /// `cachedBinding !== null`
    binding_loaded: Cell<bool>,
    /// `cachedSigner` 里的 deviceId（`None` 表示未签名）。
    signer_device_id: RefCell<Option<String>>,
    cached_device_id: RefCell<String>,
    signer_failed: Cell<bool>,
}

impl<H: BridgeHost> QishuiClientBridge<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            cached_status: RefCell::new(None),
            binding_loaded: Cell::new(false),
            signer_device_id: RefCell::new(None),
            cached_device_id: RefCell::new(String::new()),
            signer_failed: Cell::new(false),
        }
    }

    /// 宿主本身（诊断、回放与测试需要戳它）。
    pub fn host(&self) -> &H {
        &self.host
    }

    /// `resetQishuiClientBridge()`：只清内存，不动磁盘。
    pub fn reset(&self) {
        *self.cached_status.borrow_mut() = None;
        self.binding_loaded.set(false);
        *self.signer_device_id.borrow_mut() = None;
        *self.cached_device_id.borrow_mut() = String::new();
        self.signer_failed.set(false);
    }

    /// `getQishuiClientBridgeStatus()`：不抛错、不发网络请求，只回答「现在能不能签」。
    pub fn status(&self) -> Value {
        let probe = self.resolve_native();
        let authorization = self.current_authorization();
        let mut out = Map::new();
        out.insert("enabled".into(), Value::Bool(probe.enabled));
        out.insert("supported".into(), Value::Bool(probe.supported));
        out.insert("installed".into(), Value::Bool(probe.installed));
        out.insert("ready".into(), Value::Bool(probe.ready));
        out.insert("authorized".into(), Value::Bool(authorization.is_some()));
        out.insert(
            "signing".into(),
            Value::Bool(probe.ready && authorization.is_some()),
        );
        out.insert("reason".into(), Value::String(probe.reason));
        out.insert("error".into(), Value::String(probe.error));
        out.insert("authorizedAt".into(), num(0.0));
        out.insert("authorizedDeviceId".into(), Value::String(String::new()));
        if let Some(record) = &authorization {
            let at = record.get("at").cloned().unwrap_or(Value::Null);
            out.insert("authorizedAt".into(), number_value(&at));
            out.insert(
                "authorizedDeviceId".into(),
                Value::String(normalize_text(record.get("deviceId"))),
            );
        }
        out.insert("clientDir".into(), Value::String(probe.client_dir));
        out.insert("executable".into(), Value::String(probe.executable));
        out.insert("nativeDir".into(), Value::String(probe.native_dir));
        Value::Object(out)
    }

    /// `getQishuiClientDeviceId(preferred)`：不加载原生模块，所以没装客户端也能拿到同一个身份。
    pub fn device_id(&self, preferred: Option<&Value>) -> String {
        self.read_or_create_device_id(preferred)
    }

    /// `revokeQishuiClientAuthorization()`：只删本地记录，不动客户端任何文件。
    pub fn revoke(&self) -> bool {
        *self.signer_device_id.borrow_mut() = None;
        self.signer_failed.set(false);
        let file = self.authorization_file();
        self.host.remove_file(&file)
    }

    /// `authorizeQishuiClientBridge(options)`：打开客户端 → 记设备身份 → 自检一次签名。
    ///
    /// JS 是 `async` 只因为 `await launchClient()`；这里的 [`BridgeHost::launch`] 同步，
    /// 所以本函数同步（见模块头第 3 条）。
    pub fn authorize(&self, options: Option<&Value>) -> Value {
        let empty = Map::new();
        let opts: &Map<String, Value> = match options {
            Some(Value::Object(map)) => map,
            _ => &empty,
        };
        let probe = self.resolve_native();
        if !probe.enabled {
            return simple_result("disabled");
        }
        if !probe.installed {
            return simple_result("client_not_found");
        }
        if !probe.ready {
            let reason = if probe.reason.is_empty() {
                "native_unavailable".to_string()
            } else {
                probe.reason.clone()
            };
            return native_unavailable_result(&reason, &probe.error);
        }

        let mut launched = false;
        let mut launch_error = String::new();
        let wants_launch =
            !probe.executable.is_empty() && !matches!(opts.get("launch"), Some(Value::Bool(false)));
        if wants_launch {
            match self.host.launch(&probe.executable) {
                Ok(()) => launched = true,
                Err(message) => launch_error = message,
            }
        }

        let device_id = self.read_or_create_device_id(opts.get("deviceId"));
        let mut record = Map::new();
        record.insert("at".into(), num(self.host.now_ms() as f64));
        record.insert("deviceId".into(), Value::String(device_id.clone()));
        record.insert("clientDir".into(), Value::String(probe.client_dir.clone()));
        record.insert("nativeDir".into(), Value::String(probe.native_dir.clone()));
        record.insert("launched".into(), Value::Bool(launched));
        if !self.write_authorization(&Value::Object(record)) {
            let mut out = Map::new();
            out.insert("ok".into(), Value::Bool(false));
            out.insert(
                "reason".into(),
                Value::String("authorization_not_persisted".into()),
            );
            out.insert("launched".into(), Value::Bool(launched));
            out.insert("error".into(), Value::String(String::new()));
            return Value::Object(out);
        }
        *self.signer_device_id.borrow_mut() = None;
        self.signer_failed.set(false);

        let headers = serde_json::json!({ "Accept": "application/json,text/plain,*/*" });
        let probe_sign =
            self.sign_result(Some(&Value::String(SELF_TEST_URL.into())), Some(&headers));
        if !probe_sign.ok {
            let reason = if probe_sign.reason.is_empty() {
                "signature_self_test_failed".to_string()
            } else {
                probe_sign.reason.clone()
            };
            let error = if !probe_sign.error.is_empty() {
                probe_sign.error.clone()
            } else if !launch_error.is_empty() {
                launch_error.clone()
            } else {
                String::new()
            };
            let mut out = Map::new();
            out.insert("ok".into(), Value::Bool(false));
            out.insert("reason".into(), Value::String(reason));
            out.insert("launched".into(), Value::Bool(launched));
            out.insert("error".into(), Value::String(error));
            out.insert("deviceId".into(), Value::String(device_id));
            return Value::Object(out);
        }
        let mut out = Map::new();
        out.insert("ok".into(), Value::Bool(true));
        out.insert("reason".into(), Value::String(String::new()));
        out.insert("launched".into(), Value::Bool(launched));
        out.insert("error".into(), Value::String(launch_error));
        out.insert("deviceId".into(), Value::String(device_id));
        Value::Object(out)
    }

    /// `signQishuiClientRequest(targetUrl, headers)`。
    pub fn sign(&self, target_url: Option<&Value>, headers: Option<&Value>) -> Value {
        let result = self.sign_result(target_url, headers);
        let mut out = Map::new();
        out.insert("ok".into(), Value::Bool(result.ok));
        out.insert("headers".into(), result.headers);
        out.insert("reason".into(), Value::String(result.reason));
        out.insert("deviceId".into(), Value::String(result.device_id));
        if !result.error.is_empty() {
            out.insert("error".into(), Value::String(result.error));
        }
        Value::Object(out)
    }

    // ── 内部 ──────────────────────────────────────────────────────────────

    fn authorization_file(&self) -> String {
        join_path(&self.host.cache_root(), AUTHORIZATION_FILE)
    }

    fn device_id_file(&self) -> String {
        join_path(&self.host.cache_root(), DEVICE_ID_FILE)
    }

    /// `resolveNative()`。
    ///
    /// **成功与失败都会被缓存**，只有 [`Self::reset`] 能清掉。这是 JS 的原始行为：
    /// 失败重试没有意义（装没装客户端不会在进程内变化），而且每次 `status` 都做一遍
    /// BFS 会在启动路径上白花几十毫秒。
    fn resolve_native(&self) -> Probe {
        if let Some(cached) = self.cached_status.borrow().as_ref() {
            if cached.ready || !cached.available {
                return cached.clone();
            }
        }
        let mut status = Probe {
            supported: self.host.platform() != Platform::Other,
            enabled: self.host.bridge_enabled(),
            installed: false,
            available: false,
            ready: false,
            ..Probe::default()
        };
        if !status.enabled {
            status.reason = "disabled".into();
            *self.cached_status.borrow_mut() = Some(status.clone());
            return status;
        }

        let mut root = String::new();
        let mut native_source = String::new();
        for candidate in candidate_client_roots(&self.host) {
            let found = find_native_module_dir(&candidate, &self.host);
            if !found.is_empty() {
                root = candidate;
                native_source = found;
                break;
            }
        }
        if native_source.is_empty() {
            status.reason = "client_not_found".into();
            *self.cached_status.borrow_mut() = Some(status.clone());
            return status;
        }

        status.installed = true;
        status.client_dir = root.clone();
        status.executable = find_client_executable(&root, &self.host);

        let files = native_files_in(&native_source, &self.host);
        let has_module = files
            .iter()
            .any(|file| file.name.to_lowercase() == NATIVE_MODULE_NAME);
        if !has_module {
            status.reason = "native_module_missing".into();
            *self.cached_status.borrow_mut() = Some(status.clone());
            return status;
        }

        match self.stage_native_files(&native_source, &files) {
            Err(message) => {
                status.reason = "native_load_failed".into();
                status.error = message;
            }
            Ok(staged) => {
                status.native_dir = staged.clone();
                let module_path = join_path(&staged, NATIVE_MODULE_NAME);
                match self.host.load_binding(&module_path) {
                    BindingLoad::Failed(message) => {
                        status.reason = "native_load_failed".into();
                        status.error = message;
                    }
                    BindingLoad::Unsupported => {
                        status.reason = "binding_unsupported".into();
                    }
                    BindingLoad::Ready => {
                        status.available = true;
                        status.ready = true;
                        self.binding_loaded.set(true);
                    }
                }
            }
        }
        *self.cached_status.borrow_mut() = Some(status.clone());
        status
    }

    /// `stageNativeFiles()`：复制到缓存目录，**大小相同就跳过**（秒开第二次）。
    ///
    /// 返回目标目录；任一复制失败按 JS 的「抛错」处理（→ `native_load_failed`）。
    fn stage_native_files(&self, source_dir: &str, files: &[NativeFile]) -> Result<String, String> {
        let target = cache_dir_for(source_dir, &self.host.cache_root());
        if !self.host.ensure_private_dir(&target) {
            return Err(format!("cannot create cache directory: {target}"));
        }
        for file in files {
            let destination = join_path(&target, &file.name);
            let current = self.host.stat_size(&destination).unwrap_or(-1);
            if current == file.size as i64 {
                continue;
            }
            if !self.host.copy_file(&file.path, &destination) {
                return Err(format!("cannot copy {} to {destination}", file.name));
            }
            self.host.chmod_private(&destination);
        }
        Ok(target)
    }

    /// `ensureSigner()`：没授权就不签——授权的语义就是「打开客户端 + 绑定设备身份」。
    fn ensure_signer(&self) -> Option<String> {
        if self.signer_device_id.borrow().is_some() || self.signer_failed.get() {
            return self.signer_device_id.borrow().clone();
        }
        let authorization = self.current_authorization()?;
        let status = self.resolve_native();
        if !status.ready || !self.binding_loaded.get() {
            return None;
        }
        let preferred = authorization.get("deviceId").cloned();
        let device_id = self.read_or_create_device_id(preferred.as_ref());
        if let Err(message) = self.host.init_binding(&device_id) {
            self.signer_failed.set(true);
            // 改的是缓存里的那个 status（JS 里是同一个对象引用）。
            if let Some(cached) = self.cached_status.borrow_mut().as_mut() {
                cached.available = false;
                cached.ready = false;
                cached.reason = "native_init_failed".into();
                cached.error = message;
            }
            return None;
        }
        *self.signer_device_id.borrow_mut() = Some(device_id.clone());
        Some(device_id)
    }

    fn sign_result(&self, target_url: Option<&Value>, headers: Option<&Value>) -> SignResult {
        let url = normalize_text(target_url);
        if url.is_empty() {
            return SignResult::failed("missing_url");
        }
        if !self.host.bridge_enabled() {
            return SignResult::failed("disabled");
        }
        let Some(device_id) = self.ensure_signer() else {
            if self.current_authorization().is_none() {
                return SignResult::failed("client_not_authorized");
            }
            let reason = self
                .cached_status
                .borrow()
                .as_ref()
                .map(|status| status.reason.clone())
                .unwrap_or_default();
            let reason = if reason.is_empty() {
                "signer_unavailable".to_string()
            } else {
                reason
            };
            return SignResult::failed(&reason);
        };
        let payload = build_header_line_payload(headers);
        let raw = match self.host.generate_signature(&url, &payload) {
            Ok(text) => text,
            Err(message) => {
                let mut result = SignResult::failed("sign_failed");
                result.device_id = device_id;
                result.error = message;
                return result;
            }
        };
        let parsed = parse_header_line_payload(Some(&Value::String(raw)));
        // `Object.keys(parsed).length === 0`
        let empty = match &parsed {
            Value::Object(map) => map.is_empty(),
            _ => true,
        };
        if empty {
            let mut result = SignResult::failed("empty_signature");
            result.device_id = device_id;
            return result;
        }
        SignResult {
            ok: true,
            headers: parsed,
            reason: String::new(),
            device_id,
            error: String::new(),
        }
    }

    /// `readAuthorization()`：解析失败 / 不是对象都当「没有」。
    ///
    /// 注意 JS 的 `typeof parsed !== 'object'` 对**数组**也放行（`typeof [] === 'object'`），
    /// 所以数组会原样返回、然后在 [`Self::current_authorization`] 里按缺字段失效。
    fn read_authorization(&self) -> Option<Value> {
        let text = self.host.read_text(&self.authorization_file())?;
        let parsed: Value = serde_json::from_str(&text).ok()?;
        match parsed {
            Value::Object(_) | Value::Array(_) => Some(parsed),
            _ => None,
        }
    }

    fn write_authorization(&self, record: &Value) -> bool {
        let text = match serde_json::to_string_pretty(record) {
            Ok(text) => text,
            Err(_) => return false,
        };
        let cache_root = self.host.cache_root();
        self.host.ensure_private_dir(&cache_root);
        self.host
            .write_text_private(&self.authorization_file(), &text)
    }

    /// `currentAuthorization()`：原生模块被移走 / 删除后授权**自动失效**。
    fn current_authorization(&self) -> Option<Value> {
        if !self.host.bridge_enabled() {
            return None;
        }
        let record = self.read_authorization()?;
        if !number_is_truthy(record.get("at")) {
            return None;
        }
        if !is_usable_device_id(record.get("deviceId")) {
            return None;
        }
        let native_dir = normalize_text(record.get("nativeDir"));
        if native_dir.is_empty() {
            return None;
        }
        if !self
            .host
            .is_file(&join_path(&native_dir, NATIVE_MODULE_NAME))
        {
            return None;
        }
        Some(record)
    }

    /// `readOrCreateDeviceId(preferred)`。
    ///
    /// 优先用「扫码登录时的设备身份」，让签名用的 deviceId 与 query 里的完全一致；
    /// 拿不到才生成一个 16 位数字并持久化。
    ///
    /// ⚠️ try 的范围：JS 里 `readFileSync` 抛错会中断整个 `try`，所以**文件不存在时
    /// 不会补写** preferred。只有「读到了但内容不同」才写。这条差别在真实使用中看不出来
    /// （下次还会走到同一分支），但回放能看见，所以照抄。
    fn read_or_create_device_id(&self, preferred: Option<&Value>) -> String {
        let candidate = normalize_text(preferred);
        if is_usable_device_id(Some(&Value::String(candidate.clone()))) {
            *self.cached_device_id.borrow_mut() = candidate.clone();
            let file = self.device_id_file();
            if let Some(existing) = self.host.read_text(&file) {
                if js_trim(&existing) != candidate {
                    let cache_root = self.host.cache_root();
                    self.host.ensure_private_dir(&cache_root);
                    self.host.write_text_private(&file, &candidate);
                }
            }
            return candidate;
        }
        let cached = self.cached_device_id.borrow().clone();
        if is_usable_device_id(Some(&Value::String(cached.clone()))) {
            return cached;
        }
        let file = self.device_id_file();
        if let Some(stored) = self.host.read_text(&file) {
            let stored = js_trim(&stored).to_string();
            if is_usable_device_id(Some(&Value::String(stored.clone()))) {
                *self.cached_device_id.borrow_mut() = stored.clone();
                return stored;
            }
        }
        // 首位 1~9（不出现前导 0），后面补到 16 位。
        let mut value = self.host.random_int(1, 10).to_string();
        while value.len() < 16 {
            value.push_str(&self.host.random_int(0, 10).to_string());
        }
        *self.cached_device_id.borrow_mut() = value.clone();
        let cache_root = self.host.cache_root();
        self.host.ensure_private_dir(&cache_root);
        self.host.write_text_private(&file, &value);
        value
    }
}

/// `sign` 的结构化结果（[`QishuiClientBridge::sign`] 再按 JS 的键序转 JSON）。
struct SignResult {
    ok: bool,
    headers: Value,
    reason: String,
    device_id: String,
    error: String,
}

impl SignResult {
    fn failed(reason: &str) -> Self {
        Self {
            ok: false,
            headers: Value::Object(Map::new()),
            reason: reason.to_string(),
            device_id: String::new(),
            error: String::new(),
        }
    }
}

fn simple_result(reason: &str) -> Value {
    let mut out = Map::new();
    out.insert("ok".into(), Value::Bool(false));
    out.insert("reason".into(), Value::String(reason.to_string()));
    out.insert("launched".into(), Value::Bool(false));
    Value::Object(out)
}

fn native_unavailable_result(reason: &str, error: &str) -> Value {
    let mut out = Map::new();
    out.insert("ok".into(), Value::Bool(false));
    out.insert("reason".into(), Value::String(reason.to_string()));
    out.insert("launched".into(), Value::Bool(false));
    out.insert("error".into(), Value::String(error.to_string()));
    Value::Object(out)
}

/// `Number(value)` 的真假。`record.at` 只可能是整数或数字字符串，所以不实现
/// 十六进制 / 无穷大那些边角。
fn number_is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().map(|item| item != 0.0).unwrap_or(false),
        Some(Value::String(text)) => {
            let text = js_trim(text);
            if text.is_empty() {
                return false;
            }
            match text.parse::<f64>() {
                Ok(number) => number != 0.0 && !number.is_nan(),
                Err(_) => false,
            }
        }
        // Number({}) / Number([]) → NaN（空数组是 0，但这里只关心真假，都假）。
        Some(_) => false,
    }
}

/// `authorizedAt`：JS 里是 `Number(authorization.at)`，所以原样取数值；
/// 非数字时 `Number(...)` 会给 NaN，`JSON.stringify` 输出 `null`。
fn number_value(value: &Value) -> Value {
    match value {
        Value::Number(_) => value.clone(),
        Value::Bool(flag) => num(if *flag { 1.0 } else { 0.0 }),
        Value::String(text) => {
            let text = js_trim(text);
            if text.is_empty() {
                return num(0.0);
            }
            match text.parse::<f64>() {
                Ok(number) if number.is_finite() => num(number),
                _ => Value::Null,
            }
        }
        _ => Value::Null,
    }
}
