//! 汽水音乐官方 PC 客户端签名桥的**纯逻辑层**（`server/qishui-client-bridge.js`）。
//!
//! # 这个模块在干什么
//!
//! `/luna/pc/track_v2` 会校验字节系签名头（`X-Helios` / `X-Medusa`），签名必须由官方
//! 客户端自带的 `bdms.node` 现算，纯 JS 复刻不了。所以桥接要做的是：**在本机找到那个
//! 客户端 → 把它的原生库复制到用户缓存目录 → 用户显式授权后调它签名**。
//!
//! 这里搬的是前半段里**不碰真实文件系统**的部分：
//!
//! * 签名头的编解码（[`build_header_line_payload`] / [`parse_header_line_payload`]）；
//! * 在候选目录里找 `bdms.node`（[`find_native_module_dir`]）；
//! * 挑出要复制的原生库（[`native_files_in`]）；
//! * 从安装目录里挑主程序（[`find_client_executable`]）；
//! * 设备身份的校验（[`is_usable_device_id`]）与缓存目录名（[`cache_dir_for`]）。
//!
//! # 分层：为什么这里没有 `std::fs`
//!
//! 上面这些函数全都只在回答一个问题——「**给定这个目录里有什么，结果是什么**」。
//! 所以它们统一接收 [`DirLister`]，而不是自己去 `readdir`。好处有两个：回放测试可以
//! 完全脱离磁盘（fixture 里带着一棵目录树的快照），并且路径分隔符的方言（Windows 的
//! `\` 与 POSIX 的 `/`）留在宿主，不需要在这里猜。
//!
//! 留在宿主的：`require()` 加载 `.node`、`childProcess.spawn` 起客户端、真实的
//! `fs.statSync` / `copyFileSync`、以及「导出形状探测」（[`normalize_binding`] 要调
//! `loaded()`，属于动态代码）。
//!
//! # JS 语义陷阱（改这个文件前必读）
//!
//! 1. **`String.prototype.trim()` 不是 `str::trim()`**。Rust 按 Unicode `White_Space`
//!    判空白，那个集合含 `U+0085`（NEL）而 JS 的 `WhiteSpace` 生产式不含；反过来
//!    `U+FEFF` 只在 JS 侧算空白。所以 `"\u{85}abc"` 在 JS 里**原样保留** NEL。
//!    统一走 [`crate::js::js_trim`]。
//! 2. **`Object.keys` 的枚举序与插入序无关**：`"0"` / `"42"` 这类数组下标键永远排在
//!    前面且按数值升序。`build_header_line_payload` 的输出字节序依赖这个，
//!    `parse_header_line_payload` 的返回对象也依赖它，比较时必须用
//!    [`crate::js::js_stringify`]（它会重排）。
//! 3. **`String(headers[name]) !== ''` 只看字符串化后是否为空**：`0` 与 `false`
//!    是「有值」，会输出 `"0"` / `"false"`；只有 `null` / `undefined` / `''` 被丢掉。
//! 4. **`text == null ? '' : String(text)`**（不是 `||`）：`parse_header_line_payload`
//!    传 `0` 会变成 `"0"` 而不是空串。
//! 5. **`findNativeModuleDir` 的 `visited` 在深度检查之前递增**，所以超深的目录也
//!    占扫描配额；内层的 `break` 只跳出 `for`，靠外层的 `visited < MAX` 收尾。
//! 6. **`nativeFilesIn` 先判限额再累加**：第 25 个文件时不入列，但也不会因为「放不下」
//!    而影响已经收下的 24 个。
//! 7. **`.exe` 过滤是「包含即排除」**：`unins` / `uninstall` / `setup` / `crashpad` /
//!    `elevate` 任一出现即排除，所以 `Setup.exe` 与 `unins000.exe` 都不会被当成主程序。

use std::collections::{HashMap, VecDeque};

use serde_json::{Map, Value};

use crate::js::{is_js_whitespace, js_object_keys, js_string, js_trim, js_truthy};

/// 签名模块的文件名 / the native module we look for.
pub const NATIVE_MODULE_NAME: &str = "bdms.node";

/// 依赖库扩展名（`/\.(dll|dylib|so|node)$/i` 的等价形式）。
const NATIVE_LIBRARY_SUFFIXES: [&str; 4] = [".dll", ".dylib", ".so", ".node"];

/// 一次最多复制多少个原生库。
const MAX_NATIVE_FILES: usize = 24;
/// 一次最多复制多少字节（64 MiB）。
const MAX_NATIVE_BYTES: u64 = 64 * 1024 * 1024;
/// BFS 最多看多少个目录条目。
const MAX_SCAN_ENTRIES: usize = 4000;
/// BFS 最大深度（根算 0）。
const MAX_SCAN_DEPTH: usize = 8;

// ── 目录快照 ──────────────────────────────────────────────────────────────

/// 一条 `fs.Dirent` + 它指向对象的 `stat` 结果。
///
/// `path` 由宿主拼好（JS 里是 `path.join(dir, name)`）—— 这一层只把它当成不透明字符串
/// 往下传，从不自己拼路径，所以 Windows 与 POSIX 的分隔符差异不会漏进来。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub path: String,
    pub is_file: bool,
    pub is_dir: bool,
    /// `statSync(path).size`；读不到时是 `None`（JS 侧 `catch (_) { continue; }`）。
    pub size: Option<u64>,
    /// `statSync(path).mode & 0o111 != 0`。只有 `.app` 分支用得到。
    pub executable: bool,
}

/// 「这个目录里有什么」。
///
/// 实现方要复刻 `listDirectorySafe` 的容错：读不到（不存在 / 没权限 / 不是目录）
/// 一律返回空表，不抛错。
pub trait DirLister {
    fn list(&self, dir: &str) -> Vec<DirEntry>;
}

/// 基于内存快照的 [`DirLister`]，供回放与单测使用。
#[derive(Default)]
pub struct SnapshotLister {
    dirs: HashMap<String, Vec<DirEntry>>,
}

impl SnapshotLister {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个目录的内容。键用绝对路径（与回放里 `{{ROOT}}` 展开后的值一致）。
    pub fn insert(&mut self, dir: impl Into<String>, entries: Vec<DirEntry>) {
        self.dirs.insert(dir.into(), entries);
    }
}

impl DirLister for SnapshotLister {
    fn list(&self, dir: &str) -> Vec<DirEntry> {
        self.dirs.get(dir).cloned().unwrap_or_default()
    }
}

/// 要被复制到缓存目录的一个文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeFile {
    pub name: String,
    /// 源文件的绝对路径（JS 里的 `full`）。
    pub path: String,
    pub size: u64,
}

// ── 签名头编解码 ──────────────────────────────────────────────────────────

/// SDK 期望的请求头参数：`key\r\nvalue` 逐条拼接，条目之间用 `\n`。
///
/// `headers` 为 `None` 时等价于 JS 的 `headers || {}`；为对象或数组时按
/// [`js_object_keys`] 的枚举序输出（整数键在前）。
///
/// 过滤规则：`null` / `undefined` 跳过，`String(v) === ''` 跳过。注意 `0` 与 `false`
/// 都会被保留（`"0"` / `"false"`）。
pub fn build_header_line_payload(headers: Option<&Value>) -> String {
    let fallback = Value::Object(Map::new());
    // `headers || {}`：假值（null / undefined / 0 / '' / false）全部换成空对象。
    let source = match headers {
        Some(value) if js_truthy(value) => value,
        _ => &fallback,
    };

    let mut lines: Vec<String> = Vec::new();
    for name in js_object_keys(source) {
        let Some(value) = lookup(source, &name) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let text = js_string(value);
        if text.is_empty() {
            continue;
        }
        lines.push(format!("{name}\r\n{text}"));
    }
    lines.join("\n")
}

/// 解析 SDK 返回的签名头，兼容两种形状：
///
/// ```text
/// X-Helios: value          ← 单行 `Name: value`
/// X-Helios                 ← 交替行 `Name` / `Value`
/// value
/// ```
///
/// 名字必须匹配 `^[A-Za-z0-9-]{2,64}$`。交替行里的值**不做** trim，单行形状里的值会。
pub fn parse_header_line_payload(text: Option<&Value>) -> Value {
    // `String(text == null ? '' : text)`：注意这里不是 `||`，所以 `0` 会变成 `"0"`。
    let raw = match text {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_string(value),
    };

    let mut out = Map::new();
    let mut pending = String::new();

    for line in raw.split('\n') {
        // `line.replace(/\r/g, '')`：全局删掉所有回车，不只是行尾。
        let line = line.replace('\r', "");
        if line.is_empty() {
            continue;
        }
        // 「Name: value」：冒号必须在名字之后（`separator > 0`），名字还要过正则。
        if let Some(separator) = line.find(':') {
            if separator > 0 && is_header_name(&line[..separator]) {
                let value = js_trim(&line[separator + 1..]);
                out.insert(
                    line[..separator].to_string(),
                    Value::String(value.to_string()),
                );
                pending.clear();
                continue;
            }
        }
        // 交替行：上一行认成了名字，这一行就是它的值。
        if !pending.is_empty() {
            out.insert(std::mem::take(&mut pending), Value::String(line));
            continue;
        }
        // 孤立的名字，等下一行。
        if is_header_name(&line) {
            pending = line;
        }
    }

    Value::Object(out)
}

/// `^[A-Za-z0-9-]{2,64}$`。字符类只含 ASCII，所以字节长度就是字符数。
fn is_header_name(text: &str) -> bool {
    (2..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

// ── 目录扫描 ──────────────────────────────────────────────────────────────

/// 在 `root` 下做**有界广度优先遍历**，返回第一个含 `bdms.node` 的目录（不含则空串）。
///
/// 顺序是广度优先：同一层里先被列出来的目录先进队列，所以 `a/b/c/bdms.node` 与
/// `top/bdms.node` 同时存在时命中 `top`。`root` 本身命中时直接返回 `root`。
pub fn find_native_module_dir<L: DirLister>(root: &str, lister: &L) -> String {
    if root.is_empty() {
        return String::new();
    }
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    queue.push_back((root.to_string(), 0));
    let mut visited = 0usize;

    while !queue.is_empty() && visited < MAX_SCAN_ENTRIES {
        let (dir, depth) = queue.pop_front().expect("队列非空");
        // 注意：深度超限的目录**也**占一个配额（JS 里 `visited += 1` 在深度检查之前）。
        visited += 1;
        if depth > MAX_SCAN_DEPTH {
            continue;
        }
        for entry in lister.list(&dir) {
            if visited >= MAX_SCAN_ENTRIES {
                break;
            }
            if entry.is_file {
                if entry.name.to_lowercase() == NATIVE_MODULE_NAME {
                    return dir;
                }
            } else if entry.is_dir {
                queue.push_back((entry.path, depth + 1));
            }
        }
    }
    String::new()
}

/// 列出 `dir` 下要复制的原生库，按限额截断。
///
/// 顺序就是目录顺序（JS 侧 `readdirSync` 的顺序，Windows 上是字典序、ext4 上是哈希序）。
/// 第 25 个文件、或者再收一个就超过 64 MiB 时停下 —— 已经收下的不回退。
pub fn native_files_in<L: DirLister>(dir: &str, lister: &L) -> Vec<NativeFile> {
    let mut files: Vec<NativeFile> = Vec::new();
    let mut bytes: u64 = 0;

    for entry in lister.list(dir) {
        if !entry.is_file || !is_native_library(&entry.name) {
            continue;
        }
        // `statSync` 失败时 JS 是 `continue`（跳过这个文件，不是停止扫描）。
        let Some(size) = entry.size else {
            continue;
        };
        if files.len() >= MAX_NATIVE_FILES || bytes.saturating_add(size) > MAX_NATIVE_BYTES {
            break;
        }
        bytes += size;
        files.push(NativeFile {
            name: entry.name,
            path: entry.path,
            size,
        });
    }

    files
}

/// `/\.(dll|dylib|so|node)$/i`。
///
/// JS 的 `$`（不带 `m`）严格匹配字符串末尾，`"a.dll\n"` **不**算 —— `ends_with` 同理。
fn is_native_library(name: &str) -> bool {
    let lower = name.to_lowercase();
    NATIVE_LIBRARY_SUFFIXES
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

/// 从安装目录里挑出要拉起的客户端主程序。
///
/// * `.app`（macOS 包）：到 `Contents/MacOS` 下找第一个有可执行位的普通文件；
/// * 其余（Windows / Linux）：挑 `.exe`，排除卸载器、安装器、崩溃上报与提权助手；
///   名字里带客户端名的优先（`汽水` / `soda music` / `qishui`），否则退回第一个。
///
/// `client_dir` 应该是宿主用 `existingDirectory` 过滤过的结果（不是目录就给空串）。
pub fn find_client_executable<L: DirLister>(client_dir: &str, lister: &L) -> String {
    if client_dir.is_empty() {
        return String::new();
    }

    if client_dir.to_lowercase().ends_with(".app") {
        let macos = join_path(&join_path(client_dir, "Contents"), "MacOS");
        for entry in lister.list(&macos) {
            if !entry.is_file {
                continue;
            }
            if entry.executable {
                return entry.path;
            }
        }
        return String::new();
    }

    let executables: Vec<DirEntry> = lister
        .list(client_dir)
        .into_iter()
        .filter(|entry| {
            entry.is_file
                && entry.name.to_lowercase().ends_with(".exe")
                && !is_excluded_executable(&entry.name)
        })
        .collect();

    if executables.is_empty() {
        return String::new();
    }

    executables
        .iter()
        .find(|entry| is_client_dir_name(basename(&entry.path)))
        .or_else(|| executables.first())
        .map(|entry| entry.path.clone())
        .unwrap_or_default()
}

/// `!/unins|uninstall|setup|crashpad|elevate/i`。
fn is_excluded_executable(name: &str) -> bool {
    let lower = name.to_lowercase();
    ["unins", "uninstall", "setup", "crashpad", "elevate"]
        .iter()
        .any(|needle| lower.contains(needle))
}

/// `/汽水|soda\s?music|qishui|qishuimusic/i`。
fn is_client_dir_name(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("汽水") || lower.contains("qishui") {
        return true;
    }
    // `soda\s?music`：`soda` 后面可以跟**一个** JS 空白，然后是 `music`。
    if let Some(index) = lower.find("soda") {
        let rest = &lower[index + "soda".len()..];
        if rest.starts_with("music") {
            return true;
        }
        let mut chars = rest.char_indices();
        if let Some((_, ch)) = chars.next() {
            if is_js_whitespace(ch) && rest[ch.len_utf8()..].starts_with("music") {
                return true;
            }
        }
    }
    false
}

// ── 设备身份与缓存目录 ────────────────────────────────────────────────────

/// JS 的 `String(v == null ? '' : v).trim()`。
///
/// `None` 与 `null` 都给空串；其余走 [`js_string`]（所以 `{}` → `"[object Object]"`）。
pub fn normalize_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(other) => js_trim(&js_string(other)).to_string(),
    }
}

/// `/^\d{6,24}$/`：6 到 24 位**ASCII** 数字（`\d` 不带 `u` flag 时不认全角）。
pub fn is_usable_device_id(value: Option<&Value>) -> bool {
    let text = normalize_text(value);
    (6..=24).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `path.join(CACHE_ROOT, sha1(installDir).slice(0, 12))`。
///
/// 同一个安装路径永远落到同一个缓存目录，换客户端版本不会重复复制；不同安装不会串。
pub fn cache_dir_for(source_dir: &str, cache_root: &str) -> String {
    use sha1::{Digest, Sha1};

    let mut hasher = Sha1::new();
    hasher.update(source_dir.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    join_path(cache_root, &hex[..12])
}

// ── 路径小工具 ────────────────────────────────────────────────────────────

/// 拼一层路径。
///
/// 分隔符跟 `base` 走（含 `\` 就用 `\`，含 `/` 就用 `/`），都没有时退回平台默认。
/// 这一层不追求 `path.join` 的全部规范化（`..`、重复分隔符），因为它的输入只有
/// 「平台给的安装目录 + 一个固定名」。
pub fn join_path(base: &str, name: &str) -> String {
    if base.is_empty() {
        return name.to_string();
    }
    let sep = if base.contains('\\') {
        '\\'
    } else if base.contains('/') {
        '/'
    } else {
        std::path::MAIN_SEPARATOR
    };
    if base.ends_with(sep) {
        format!("{base}{name}")
    } else {
        format!("{base}{sep}{name}")
    }
}

/// `path.basename()`：取最后一段。
pub(crate) fn basename(path: &str) -> &str {
    match path.rfind(['\\', '/']) {
        Some(index) => &path[index + 1..],
        None => path,
    }
}

/// `obj[key]`：对象按键取，数组认 `"0"` / `"1"` 这样的下标（`Object.keys` 会给数组下标）。
fn lookup<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map.get(key),
        Value::Array(items) => key.parse::<usize>().ok().and_then(|index| items.get(index)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 路径本身就是身份：lister 用绝对路径当键，条目里的 `path` 必须与之一致。
    fn file_at(path: &str, size: u64) -> DirEntry {
        DirEntry {
            name: basename(path).to_string(),
            path: path.to_string(),
            is_file: true,
            is_dir: false,
            size: Some(size),
            executable: false,
        }
    }

    fn dir_at(path: &str) -> DirEntry {
        DirEntry {
            name: basename(path).to_string(),
            path: path.to_string(),
            is_file: false,
            is_dir: true,
            size: None,
            executable: false,
        }
    }

    #[test]
    fn header_payload_keeps_zero_and_false_but_drops_empty() {
        let built = build_header_line_payload(Some(&json!({
            "zero": 0, "no": false, "empty": "", "nil": null, "yes": true
        })));
        assert_eq!(built, "zero\r\n0\nno\r\nfalse\nyes\r\ntrue");
    }

    #[test]
    fn header_payload_puts_integer_keys_first() {
        // `{ beta: 1, 10: 2, alpha: 3 }` 在 JS 里枚举成 `['10', 'beta', 'alpha']`。
        let built =
            build_header_line_payload(Some(&json!({ "beta": "1", "10": "2", "alpha": "3" })));
        assert_eq!(built, "10\r\n2\nbeta\r\n1\nalpha\r\n3");
    }

    #[test]
    fn header_payload_treats_falsy_headers_as_empty_object() {
        for headers in [Value::Null, json!(""), json!(0), json!(false)] {
            assert_eq!(build_header_line_payload(Some(&headers)), "", "{headers}");
        }
        assert_eq!(build_header_line_payload(None), "", "缺参");
    }

    #[test]
    fn parse_accepts_both_shapes() {
        let inline = parse_header_line_payload(Some(&json!("X-Helios: abc\nX-Medusa: def")));
        assert_eq!(inline, json!({ "X-Helios": "abc", "X-Medusa": "def" }));

        let alternating = parse_header_line_payload(Some(&json!("X-Helios\nabc\nX-Medusa\ndef")));
        assert_eq!(alternating, json!({ "X-Helios": "abc", "X-Medusa": "def" }));
    }

    #[test]
    fn parse_trims_only_the_inline_value() {
        let inline = parse_header_line_payload(Some(&json!("X-A:    spaced   ")));
        assert_eq!(inline["X-A"], json!("spaced"));

        // 交替行的值原样保留（JS 里那条分支不 trim）。
        let alternating = parse_header_line_payload(Some(&json!("X-A\n   spaced   ")));
        assert_eq!(alternating["X-A"], json!("   spaced   "));
    }

    #[test]
    fn parse_rejects_names_that_do_not_match_the_header_shape() {
        // 单字符名字、带下划线、超长、行首冒号 —— 全都不能当名字。
        for text in [
            "A: 1",
            "X_Helios: abc",
            &format!("{}: v", "A".repeat(65)),
            ": value",
        ] {
            assert_eq!(
                parse_header_line_payload(Some(&json!(text))),
                json!({}),
                "{text} 不该被认成头"
            );
        }
    }

    #[test]
    fn parse_keeps_a_colon_inside_the_value() {
        let parsed = parse_header_line_payload(Some(&json!(
            "X-Date: Mon, 01 Jan 2026 00:00:00 GMT: trailing"
        )));
        assert_eq!(
            parsed["X-Date"],
            json!("Mon, 01 Jan 2026 00:00:00 GMT: trailing")
        );
    }

    #[test]
    fn parse_drops_the_dangling_pending_name() {
        let parsed = parse_header_line_payload(Some(&json!("X-A\nabc\nX-Dangling")));
        assert_eq!(parsed, json!({ "X-A": "abc" }));
    }

    #[test]
    fn parse_handles_non_string_input_like_js() {
        assert_eq!(parse_header_line_payload(None), json!({}));
        assert_eq!(parse_header_line_payload(Some(&Value::Null)), json!({}));
        // `String(0)` 是 "0"，会走交替行（"0" 只有 1 个字符，不算名字）→ 空对象。
        assert_eq!(parse_header_line_payload(Some(&json!(0))), json!({}));
    }

    #[test]
    fn device_id_is_ascii_digits_between_six_and_twenty_four() {
        assert!(is_usable_device_id(Some(&json!("123456"))));
        assert!(!is_usable_device_id(Some(&json!("12345"))));
        assert!(is_usable_device_id(Some(&json!("1".repeat(24)))));
        assert!(!is_usable_device_id(Some(&json!("1".repeat(25)))));
        assert!(is_usable_device_id(Some(&json!("  123456  "))), "先 trim");
        assert!(
            !is_usable_device_id(Some(&json!("１２３４５６"))),
            "全角不算 \\d"
        );
        assert!(!is_usable_device_id(Some(&json!("-123456"))));
        assert!(is_usable_device_id(Some(&json!(123456))), "数字先 String()");
        assert!(!is_usable_device_id(None));
    }

    #[test]
    fn normalize_text_keeps_nel_which_rust_trim_would_eat() {
        // U+0085 在 Unicode 的 White_Space 里、不在 JS 的 WhiteSpace 里。
        assert_eq!(normalize_text(Some(&json!("\u{85}abc"))), "\u{85}abc");
        // U+FEFF 反过来：只在 JS 侧算空白。
        assert_eq!(normalize_text(Some(&json!("\u{FEFF}abc\u{FEFF}"))), "abc");
        assert_eq!(normalize_text(Some(&json!({}))), "[object Object]");
        assert_eq!(normalize_text(None), "");
        assert_eq!(normalize_text(Some(&Value::Null)), "");
    }

    #[test]
    fn scan_is_breadth_first() {
        let mut lister = SnapshotLister::new();
        lister.insert(
            "X:\\root",
            vec![dir_at("X:\\root\\top"), dir_at("X:\\root\\a")],
        );
        lister.insert(
            "X:\\root\\top",
            vec![file_at("X:\\root\\top\\bdms.node", 1)],
        );
        lister.insert("X:\\root\\a", vec![dir_at("X:\\root\\a\\b")]);
        lister.insert("X:\\root\\a\\b", vec![dir_at("X:\\root\\a\\b\\c")]);
        lister.insert(
            "X:\\root\\a\\b\\c",
            vec![file_at("X:\\root\\a\\b\\c\\bdms.node", 1)],
        );

        // 两者都在，广度优先先出队 `top`。
        assert_eq!(find_native_module_dir("X:\\root", &lister), "X:\\root\\top");
    }

    #[test]
    fn scan_reports_the_directory_not_the_file() {
        let mut lister = SnapshotLister::new();
        lister.insert("X:\\root", vec![dir_at("X:\\root\\bin")]);
        lister.insert(
            "X:\\root\\bin",
            vec![file_at("X:\\root\\bin\\BDMS.NODE", 1)],
        );
        assert_eq!(find_native_module_dir("X:\\root", &lister), "X:\\root\\bin");
    }

    /// 沿 `root\l1\l2\...` 一路建下去，返回最深那层。
    fn chain(lister: &mut SnapshotLister, root: &str, levels: usize) -> String {
        let mut path = root.to_string();
        for level in 1..=levels {
            let next = format!("{path}\\l{level}");
            lister.insert(path.clone(), vec![dir_at(&next)]);
            path = next;
        }
        path
    }

    #[test]
    fn scan_stops_at_the_depth_limit() {
        // 根算 depth 0，所以 `\l1` 是 1；`MAX_SCAN_DEPTH` 是 8。
        let mut deep = SnapshotLister::new();
        let deepest = chain(&mut deep, "X:\\deep", 9);
        deep.insert(
            deepest.clone(),
            vec![file_at(&format!("{deepest}\\bdms.node"), 1)],
        );
        assert_eq!(
            find_native_module_dir("X:\\deep", &deep),
            "",
            "第 9 层不该被扫到"
        );

        // 对照：正好 8 层能找到 —— 证明这条用例失败是因为深度，不是因为树建错了。
        let mut edge = SnapshotLister::new();
        let boundary = chain(&mut edge, "X:\\edge", 8);
        edge.insert(
            boundary.clone(),
            vec![file_at(&format!("{boundary}\\bdms.node"), 1)],
        );
        assert_eq!(find_native_module_dir("X:\\edge", &edge), boundary);
    }

    #[test]
    fn scan_ignores_empty_and_missing_roots() {
        let lister = SnapshotLister::new();
        assert_eq!(find_native_module_dir("X:\\nope", &lister), "");
        assert_eq!(find_native_module_dir("", &lister), "");
    }

    #[test]
    fn native_files_skip_non_library_names() {
        let mut lister = SnapshotLister::new();
        lister.insert(
            "X:\\libs",
            vec![
                file_at("X:\\libs\\a.dll", 4),
                file_at("X:\\libs\\b.NODE", 6),
                file_at("X:\\libs\\readme.txt", 100),
                file_at("X:\\libs\\c.so", 2),
                file_at("X:\\libs\\d.dylib", 1),
            ],
        );
        let found = native_files_in("X:\\libs", &lister);
        let names: Vec<&str> = found.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, vec!["a.dll", "b.NODE", "c.so", "d.dylib"]);
    }

    #[test]
    fn native_files_stop_at_the_byte_budget() {
        let mut lister = SnapshotLister::new();
        lister.insert(
            "X:\\big",
            vec![
                file_at("X:\\big\\a.dll", 4),
                file_at("X:\\big\\huge.dll", MAX_NATIVE_BYTES),
                file_at("X:\\big\\z.dll", 2),
            ],
        );
        let found = native_files_in("X:\\big", &lister);
        // 第二个就顶到上限之外，第三个也不会被"补"进来。
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "a.dll");
    }

    #[test]
    fn native_files_skip_entries_without_a_size() {
        let mut lister = SnapshotLister::new();
        let mut broken = file_at("X:\\libs\\ghost.dll", 0);
        broken.size = None;
        lister.insert("X:\\libs", vec![broken, file_at("X:\\libs\\real.dll", 3)]);
        let found = native_files_in("X:\\libs", &lister);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "real.dll");
    }

    #[test]
    fn executable_prefers_the_client_name_and_skips_installers() {
        let mut lister = SnapshotLister::new();
        lister.insert(
            "X:\\client",
            vec![
                file_at("X:\\client\\unins000.exe", 1),
                file_at("X:\\client\\setup.exe", 1),
                file_at("X:\\client\\crashpad_handler.exe", 1),
                file_at("X:\\client\\elevate.exe", 1),
                file_at("X:\\client\\汽水音乐.exe", 1),
                file_at("X:\\client\\SodaMusicHelper.exe", 1),
            ],
        );

        // 两个都匹配客户端名，取目录序里先出现的那个（这里是"汽水音乐.exe"）。
        assert_eq!(
            find_client_executable("X:\\client", &lister),
            "X:\\client\\汽水音乐.exe"
        );
    }

    #[test]
    fn executable_falls_back_to_the_first_non_installer() {
        let mut lister = SnapshotLister::new();
        lister.insert(
            "X:\\client2",
            vec![
                file_at("X:\\client2\\unins000.exe", 1),
                file_at("X:\\client2\\alpha.exe", 1),
                file_at("X:\\client2\\beta.exe", 1),
            ],
        );
        assert_eq!(
            find_client_executable("X:\\client2", &lister),
            "X:\\client2\\alpha.exe"
        );
    }

    #[test]
    fn executable_is_empty_when_only_installers_remain() {
        let mut lister = SnapshotLister::new();
        lister.insert(
            "X:\\client3",
            vec![
                file_at("X:\\client3\\unins000.exe", 1),
                file_at("X:\\client3\\Setup.exe", 1),
            ],
        );
        assert_eq!(find_client_executable("X:\\client3", &lister), "");
    }

    #[test]
    fn executable_mac_branch_requires_the_exec_bit() {
        let mut lister = SnapshotLister::new();
        let mut binary = file_at("X:\\Soda.app\\Contents\\MacOS\\SodaMusic", 10);
        binary.executable = true;
        let credits = file_at("X:\\Soda.app\\Contents\\MacOS\\credits.rtf", 10);
        lister.insert("X:\\Soda.app\\Contents\\MacOS", vec![credits, binary]);

        assert_eq!(
            find_client_executable("X:\\Soda.app", &lister),
            "X:\\Soda.app\\Contents\\MacOS\\SodaMusic"
        );

        // 没有可执行位时不该选中任何东西。
        let mut plain = SnapshotLister::new();
        let only = file_at("X:\\Soda.app\\Contents\\MacOS\\SodaMusic", 10);
        plain.insert("X:\\Soda.app\\Contents\\MacOS", vec![only]);
        assert_eq!(find_client_executable("X:\\Soda.app", &plain), "");
    }

    #[test]
    fn cache_dir_is_sha1_hex_prefix() {
        // `sha1("")` = da39a3ee5e6b4b0d3255bfef95601890afd80709
        assert_eq!(cache_dir_for("", "X:\\cache"), "X:\\cache\\da39a3ee5e6b");
        // 前缀 12 位足够区分不同安装，也短到能当目录名。
        let first = cache_dir_for("C:\\Program Files\\汽水音乐", "X:\\cache");
        let second = cache_dir_for("C:\\Program Files\\汽水音乐", "X:\\cache");
        assert_eq!(first, second);
        assert_eq!(basename(&first).len(), 12);
    }

    #[test]
    fn join_and_basename_follow_the_base_separator() {
        assert_eq!(join_path("X:\\a", "b"), "X:\\a\\b");
        assert_eq!(join_path("X:\\a\\", "b"), "X:\\a\\b");
        assert_eq!(join_path("/a", "b"), "/a/b");
        assert_eq!(basename("X:\\a\\b.exe"), "b.exe");
        assert_eq!(basename("/a/b.exe"), "b.exe");
        assert_eq!(basename("b.exe"), "b.exe");
    }
}
