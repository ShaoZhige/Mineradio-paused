//! `qishui_client_state` 的回放测试。
//!
//! fixture 由 `scripts/record-qishui-state.js` 生成：录制器用 `new Function` 把
//! `server/qishui-client-bridge.js` 包起来，注入一套**内存文件系统**与假
//! `process` / `os` / `crypto` / `child_process` / `Date` / `setTimeout`，然后按场景
//! 调真实函数。所以这里回放的不是「我以为的行为」，是那份源码的原始行为。
//!
//! 这里要做的是把同一份场景在 Rust 侧重建一遍：用 fixture 表头建一台等价的内存
//! 文件系统，实现 [`BridgeHost`]，跑同样的 op 序列，逐条比 JSON。
//!
//! 路径约定：fixture 里的路径一律是 `path.resolve()` 的结果（全反斜杠、带虚构盘符
//! `X:`）。回放只做字符串比较与哈希表查找，不碰真盘，所以在 Linux 上也是这套值。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use mineradio_core::js::js_stringify;
use mineradio_core::qishui_client_bridge::{join_path, DirEntry, DirLister};
use mineradio_core::qishui_client_state::{
    candidate_client_roots, matches_client_dir_name, BindingLoad, BridgeHost, Platform,
    QishuiClientBridge,
};
use serde_json::{json, Map, Value};

// ── 内存文件系统 ──────────────────────────────────────────────────────────

fn norm(input: &str) -> String {
    let mut text = input.replace('\\', "/");
    while text.contains("//") {
        text = text.replace("//", "/");
    }
    if text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    text
}

fn parent_of(key: &str) -> String {
    match key.rfind('/') {
        Some(0) | None => String::new(),
        Some(index) => key[..index].to_string(),
    }
}

fn base_of(key: &str) -> String {
    match key.rfind('/') {
        Some(index) => key[index + 1..].to_string(),
        None => key.to_string(),
    }
}

#[derive(Clone, Debug)]
struct FileBody {
    text: Option<String>,
    size: i64,
    exec: bool,
}

impl FileBody {
    fn byte_size(&self) -> i64 {
        match &self.text {
            Some(text) => text.len() as i64,
            None => self.size,
        }
    }
}

#[derive(Default)]
struct Disk {
    /// 归一化路径 → fixture 里的原始形式（`resolve_dir` 要原样返回它）。
    dirs: BTreeMap<String, String>,
    files: BTreeMap<String, FileBody>,
}

/// 一台照着 fixture 表头工作的宿主。
struct ReplayHost {
    platform: Platform,
    env: BTreeMap<String, String>,
    home: String,
    cache_root: String,
    disk: RefCell<Disk>,
    random: RefCell<Vec<i64>>,
    now: i64,
    binding: String,
    binding_error: String,
    init_error: String,
    spawn: String,
    spawn_error: String,
    sign_mode: String,
    sign_error: String,
}

impl ReplayHost {
    fn from_head(head: &Value) -> Self {
        let platform = match head["platform"].as_str().unwrap_or("") {
            "win32" => Platform::Win32,
            "darwin" => Platform::MacOs,
            "linux" => Platform::Linux,
            _ => Platform::Other,
        };
        let mut env = BTreeMap::new();
        if let Some(map) = head["env"].as_object() {
            for (key, value) in map {
                env.insert(key.clone(), value.as_str().unwrap_or("").to_string());
            }
        }
        let mut disk = Disk::default();
        if let Some(dirs) = head["dirs"].as_array() {
            for item in dirs {
                let display = item.as_str().unwrap_or("").to_string();
                disk.dirs.insert(norm(&display), display);
            }
        }
        if let Some(files) = head["files"].as_object() {
            for (path, body) in files {
                disk.files.insert(
                    norm(path),
                    FileBody {
                        text: body
                            .get("text")
                            .and_then(|item| item.as_str())
                            .map(str::to_string),
                        size: body.get("size").and_then(Value::as_i64).unwrap_or(0),
                        exec: body.get("exec").and_then(Value::as_bool).unwrap_or(false),
                    },
                );
            }
        }
        let random = head["random"]
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        let text = |key: &str| head[key].as_str().unwrap_or("").to_string();
        Self {
            platform,
            env,
            home: text("home"),
            cache_root: text("cacheRoot"),
            disk: RefCell::new(disk),
            random: RefCell::new(random),
            now: head["now"].as_i64().unwrap_or(0),
            binding: text("binding"),
            binding_error: text("bindingError"),
            init_error: text("initError"),
            spawn: text("spawn"),
            spawn_error: text("spawnError"),
            sign_mode: text("signMode"),
            sign_error: text("signError"),
        }
    }

    fn snapshot(&self) -> Value {
        let mut out = Map::new();
        for (key, body) in &self.disk.borrow().files {
            let mut item = Map::new();
            match &body.text {
                Some(text) => {
                    item.insert("text".into(), Value::String(text.clone()));
                }
                None => {
                    item.insert("size".into(), json!(body.size));
                }
            }
            if body.exec {
                item.insert("exec".into(), Value::Bool(true));
            }
            out.insert(key.clone(), Value::Object(item));
        }
        Value::Object(out)
    }

    /// 测试用：事后往盘里塞一个文件（证明「失败被缓存」时需要）。
    fn add_file(&self, path: &str, text: &str) {
        let key = norm(path);
        let parent = parent_of(&key);
        if !parent.is_empty() {
            self.ensure_private_dir(&parent);
        }
        self.disk.borrow_mut().files.insert(
            key,
            FileBody {
                text: Some(text.to_string()),
                size: 0,
                exec: false,
            },
        );
    }
}

impl DirLister for ReplayHost {
    fn list(&self, dir: &str) -> Vec<DirEntry> {
        let key = norm(dir);
        let disk = self.disk.borrow();
        let mut out = Vec::new();
        for child in disk.dirs.keys() {
            if *child != key && parent_of(child) == key {
                let name = base_of(child);
                out.push(DirEntry {
                    path: join_path(dir, &name),
                    name,
                    is_file: false,
                    is_dir: true,
                    size: None,
                    executable: false,
                });
            }
        }
        for (child, body) in &disk.files {
            if parent_of(child) == key {
                let name = base_of(child);
                out.push(DirEntry {
                    path: join_path(dir, &name),
                    name,
                    is_file: true,
                    is_dir: false,
                    size: Some(body.byte_size() as u64),
                    executable: body.exec,
                });
            }
        }
        // 与录制器的假 fs 同样按名字排序（Node 在 Windows 上就是字典序）。
        out.sort_by(|left, right| left.name.cmp(&right.name));
        out
    }
}

impl BridgeHost for ReplayHost {
    fn platform(&self) -> Platform {
        self.platform
    }
    fn bridge_enabled(&self) -> bool {
        // JS 是 `process.env.QISHUI_CLIENT_BRIDGE !== '0'`：只有字面量 `'0'` 才关。
        self.env
            .get("QISHUI_CLIENT_BRIDGE")
            .map(|value| value != "0")
            .unwrap_or(true)
    }
    fn env(&self, key: &str) -> Option<String> {
        self.env.get(key).cloned()
    }
    fn home_dir(&self) -> String {
        self.home.clone()
    }
    fn cache_root(&self) -> String {
        self.cache_root.clone()
    }
    fn resolve_dir(&self, candidate: &str) -> Option<String> {
        if candidate.trim().is_empty() {
            return None;
        }
        self.disk.borrow().dirs.get(&norm(candidate)).cloned()
    }
    fn ensure_private_dir(&self, dir: &str) -> bool {
        let key = norm(dir);
        let mut disk = self.disk.borrow_mut();
        if !disk.dirs.contains_key(&key) {
            // display 用调用方给的原样字符串：`stageNativeFiles` 的 target 是
            // `join_path(cache_root, hash)`，它必须是反斜杠形式，否则 `nativeDir` 会
            // 与 JS 的输出差一个分隔符。
            disk.dirs.insert(key.clone(), dir.to_string());
        }
        let mut parent = parent_of(&key);
        while !parent.is_empty() && !disk.dirs.contains_key(&parent) {
            disk.dirs.insert(parent.clone(), parent.clone());
            parent = parent_of(&parent);
        }
        true
    }
    fn read_text(&self, path: &str) -> Option<String> {
        let disk = self.disk.borrow();
        let body = disk.files.get(&norm(path))?;
        // 二进制在 fixture 里只有大小；JS 的 `readFileSync(p, 'utf8')` 对它们给出空串。
        Some(body.text.clone().unwrap_or_default())
    }
    fn write_text_private(&self, path: &str, contents: &str) -> bool {
        let key = norm(path);
        let parent = parent_of(&key);
        let mut disk = self.disk.borrow_mut();
        if !parent.is_empty() && !disk.dirs.contains_key(&parent) {
            return false;
        }
        disk.files.insert(
            key,
            FileBody {
                text: Some(contents.to_string()),
                size: 0,
                exec: false,
            },
        );
        true
    }
    fn stat_size(&self, path: &str) -> Option<i64> {
        self.disk
            .borrow()
            .files
            .get(&norm(path))
            .map(FileBody::byte_size)
    }
    fn is_file(&self, path: &str) -> bool {
        self.disk.borrow().files.contains_key(&norm(path))
    }
    fn copy_file(&self, from: &str, to: &str) -> bool {
        let body = self.disk.borrow().files.get(&norm(from)).cloned();
        let Some(body) = body else {
            return false;
        };
        let key = norm(to);
        let parent = parent_of(&key);
        let mut disk = self.disk.borrow_mut();
        if !parent.is_empty() && !disk.dirs.contains_key(&parent) {
            return false;
        }
        disk.files.insert(key, body);
        true
    }
    fn chmod_private(&self, _path: &str) -> bool {
        true
    }
    fn remove_file(&self, path: &str) -> bool {
        let key = norm(path);
        let mut disk = self.disk.borrow_mut();
        disk.files.remove(&key);
        disk.dirs.remove(&key);
        // `rmSync({ force: true })`：不存在也算成功。
        true
    }
    fn now_ms(&self) -> i64 {
        self.now
    }
    fn random_int(&self, min: i64, max: i64) -> i64 {
        let value = {
            let mut queue = self.random.borrow_mut();
            assert!(!queue.is_empty(), "fixture 的随机数序列不够用");
            queue.remove(0)
        };
        assert!(
            value >= min && value < max,
            "fixture 的随机数 {value} 不在 [{min}, {max})"
        );
        value
    }
    fn launch(&self, executable: &str) -> Result<(), String> {
        if self.spawn == "error" {
            return Err(if self.spawn_error.is_empty() {
                format!("spawn {executable} ENOENT")
            } else {
                self.spawn_error.clone()
            });
        }
        Ok(())
    }
    fn load_binding(&self, module_path: &str) -> BindingLoad {
        match self.binding.as_str() {
            "load_failed" => BindingLoad::Failed(if self.binding_error.is_empty() {
                format!("dlopen failed: {module_path}")
            } else {
                self.binding_error.clone()
            }),
            "unsupported" => BindingLoad::Unsupported,
            // `callable`（工厂函数）在 JS 侧被调一次就变成可用对象，结果一致。
            _ => BindingLoad::Ready,
        }
    }
    fn init_binding(&self, _device_id: &str) -> Result<(), String> {
        if self.binding == "init_failed" {
            return Err(if self.init_error.is_empty() {
                "init rejected device id".to_string()
            } else {
                self.init_error.clone()
            });
        }
        Ok(())
    }
    fn generate_signature(&self, url: &str, payload: &str) -> Result<String, String> {
        match self.sign_mode.as_str() {
            "throw" => Err(if self.sign_error.is_empty() {
                "signature engine crashed".to_string()
            } else {
                self.sign_error.clone()
            }),
            "empty" => Ok(String::new()),
            _ => Ok(format!(
                "X-Helios: {}\r\nX-Medusa: {}",
                digest12(url),
                digest12(payload)
            )),
        }
    }
}

/// 录制器里的 `sha1(x).slice(0, 12)`。
fn digest12(text: &str) -> String {
    use sha1::{Digest, Sha1};

    let mut hasher = Sha1::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    hex[..12].to_string()
}

// ── 回放 ──────────────────────────────────────────────────────────────────

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("qishui-state-cases.jsonl")
}

#[test]
fn replayed_scenarios_match_the_recorded_js_output() {
    let raw = fs::read_to_string(fixture_path())
        .expect("读不到 fixture，先跑 npm run qishuistate:record");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert!(lines.len() > 1, "fixture 至少要有表头 + 一个场景");

    let head: Value = serde_json::from_str(lines[0]).expect("表头不是合法 JSON");
    assert_eq!(
        head["shape"].as_str(),
        Some("qishui-state/1"),
        "fixture 形状版本变了，录制器与回放要一起改"
    );

    let mut seen = 0usize;
    for line in &lines[1..] {
        let case: Value = serde_json::from_str(line).expect("场景不是合法 JSON");
        let note = case["note"].as_str().unwrap_or("");
        let bridge = QishuiClientBridge::new(ReplayHost::from_head(&case["head"]));
        let mut actual: Vec<Value> = Vec::new();

        for op in case["ops"].as_array().expect("场景要有 ops") {
            let args: Vec<Value> = op["args"].as_array().cloned().unwrap_or_default();
            let value = match op["op"].as_str().expect("op 要有名字") {
                "roots" => json!(candidate_client_roots(bridge.host())),
                "status" => bridge.status(),
                "deviceId" => Value::String(bridge.device_id(args.first())),
                "authorize" => bridge.authorize(args.first()),
                "revoke" => Value::Bool(bridge.revoke()),
                "sign" => bridge.sign(args.first(), args.get(1)),
                "reset" => {
                    bridge.reset();
                    Value::Null
                }
                "files" => bridge.host().snapshot(),
                other => panic!("未知 op {other}（{note}）"),
            };
            actual.push(value);
        }

        let expected = case["expected"].as_array().expect("场景要有 expected");
        assert_eq!(
            actual.len(),
            expected.len(),
            "{note}：op 数量与期望数量不一致"
        );
        for (index, (left, right)) in actual.iter().zip(expected.iter()).enumerate() {
            assert_eq!(
                js_stringify(left),
                js_stringify(right),
                "{note}：第 {} 步（{}）结果不一致",
                index + 1,
                case["ops"][index]["op"].as_str().unwrap_or("?")
            );
        }
        assert_eq!(
            js_stringify(&bridge.host().snapshot()),
            js_stringify(&case["finalFiles"]),
            "{note}：最终文件树不一致"
        );

        seen += 1;
    }

    assert_eq!(seen, 28, "fixture 里的场景数量变了？");
}

// ── 单测：几条 fixture 里不好摆出来的判断 ────────────────────────────────────

#[test]
fn client_directory_names_follow_the_js_regex() {
    for name in [
        "汽水音乐",
        "汽水音乐-2.1.0",
        "SodaMusic",
        "Soda Music",
        "QISHUI",
        "qishuimusic",
    ] {
        assert!(matches_client_dir_name(name), "{name} 应该命中");
    }
    // `soda\s?music` 只允许**一个**空白。
    assert!(!matches_client_dir_name("soda  music"));
    for name in ["Other App", "Soda", "music", "qishu"] {
        assert!(!matches_client_dir_name(name), "{name} 不该命中");
    }
}

/// 失败也会被缓存：装客户端的动作发生在进程启动之后，重试没有意义。
/// 只有 `reset` 才会重新扫盘。
#[test]
fn a_failed_probe_is_cached_until_reset() {
    let host = ReplayHost::from_head(&json!({
        "platform": "win32",
        "enabled": true,
        "home": "X:\\home",
        "cacheRoot": "X:\\home\\cache",
        "env": {
            "QISHUI_NATIVE_CACHE_DIR": "X:\\home\\cache",
            "QISHUI_CLIENT_DIR": "X:\\Soda",
        },
        "dirs": ["X:\\home", "X:\\home\\cache"],
        "files": {},
        "random": [1],
        "now": 1,
    }));
    let bridge = QishuiClientBridge::new(host);
    let probe = |bridge: &QishuiClientBridge<ReplayHost>| {
        bridge.status()["reason"].as_str().unwrap_or("").to_string()
    };
    // 目录还不存在 → 候选根为空。
    assert_eq!(probe(&bridge), "client_not_found");

    // 把客户端「装上」：如果探测没被缓存，这一次就该变成 ready。
    let install = "X:\\Soda";
    bridge.host().ensure_private_dir(install);
    bridge
        .host()
        .add_file(&join_path(install, "bdms.node"), "fake");
    assert_eq!(probe(&bridge), "client_not_found", "失败必须被缓存");

    bridge.reset();
    assert_eq!(probe(&bridge), "", "reset 之后应该重新扫到 ready");
}

/// 授权记录里 `at` 必须是「Number 为真」：`0` / 缺失 / 非数字都作废。
#[test]
fn authorization_needs_a_truthy_timestamp() {
    let base = json!({
        "platform": "win32",
        "enabled": true,
        "home": "X:\\home",
        "cacheRoot": "X:\\home\\cache",
        "env": { "QISHUI_NATIVE_CACHE_DIR": "X:\\home\\cache" },
        "dirs": ["X:\\home", "X:\\home\\cache"],
        "files": {},
        "random": [1],
        "now": 1,
    });
    let install = "X:\\Users\\u\\AppData\\Local\\Programs\\汽水音乐";
    let native = format!("{install}\\native");

    for (label, at, expect_authorized) in [
        ("正常时间戳", json!(1749990000000i64), true),
        ("字符串时间戳", json!("1749990000000"), true),
        ("零", json!(0), false),
        ("字符串零", json!("0"), false),
        ("缺失", Value::Null, false),
        ("非数字", json!("yesterday"), false),
    ] {
        let record = if at.is_null() {
            json!({ "deviceId": "1234567890123456", "nativeDir": native })
        } else {
            json!({ "at": at, "deviceId": "1234567890123456", "nativeDir": native })
        };
        let host = ReplayHost::from_head(&base);
        host.ensure_private_dir(&native);
        host.add_file(&join_path(&native, "bdms.node"), "fake");
        host.add_file(
            &join_path(&host.cache_root(), "authorization.json"),
            &serde_json::to_string(&record).unwrap(),
        );
        let bridge = QishuiClientBridge::new(host);
        let status = bridge.status();
        assert_eq!(
            status["authorized"].as_bool(),
            Some(expect_authorized),
            "{label}：authorized 判断错了"
        );
        if !expect_authorized {
            // 未授权时签名必须立刻降级，不能去碰原生模块。
            assert_eq!(
                bridge.sign(Some(&Value::String("https://x/y".into())), None)["reason"],
                json!("client_not_authorized"),
                "{label}"
            );
        }
    }
}

#[test]
fn candidate_roots_put_the_explicit_override_first() {
    let host = ReplayHost::from_head(&json!({
        "platform": "win32",
        "enabled": true,
        "home": "X:\\home",
        "cacheRoot": "X:\\home\\cache",
        "env": {
            "LOCALAPPDATA": "X:\\Users\\u\\AppData\\Local",
            "APPDATA": "X:\\Users\\u\\AppData\\Roaming",
            "ProgramFiles": "X:\\Program Files",
            "QISHUI_CLIENT_DIR": "D:\\Soda",
        },
        "dirs": [
            "X:\\Users\\u",
            "X:\\Users\\u\\AppData",
            "X:\\Users\\u\\AppData\\Local",
            "X:\\Users\\u\\AppData\\Local\\Programs",
            "X:\\Users\\u\\AppData\\Local\\Programs\\汽水音乐",
            "X:\\Users\\u\\AppData\\Roaming",
            "D:\\Soda",
        ],
        "files": {},
    }));
    let roots = candidate_client_roots(&host);
    assert_eq!(roots.first().map(String::as_str), Some("D:\\Soda"));
    assert!(roots
        .iter()
        .any(|item| item.ends_with("\\Programs\\汽水音乐")));
    // 去重靠 resolve 后的路径，所以同一个目录不会出现两次。
    let unique: BTreeSet<&String> = roots.iter().collect();
    assert_eq!(unique.len(), roots.len());
}
