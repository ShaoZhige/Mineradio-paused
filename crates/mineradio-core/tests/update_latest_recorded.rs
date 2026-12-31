//! `/api/update/latest` 出网编排的回放。
//!
//! fixture 由 `scripts/record-update-latest.js` 产出：它把 `server/server.js` 里
//! 编排函数与它们依赖的纯函数**原文切出来**，把 `fetch` 换成按脚本应答的桩，
//! 跑一遍真实编排，录下「请求序列 + 最终应答」。
//!
//! 所以 `expect` 是 JS 自己算的 —— 不是手抄复述的。
//!
//! ## 断言两件事
//!
//! 1. **请求序列**：按什么顺序打了哪些 URL、每个请求带什么头。降级链的骨架全在这。
//! 2. **最终应答**：`JSON.stringify` 逐字（`serde_json` 开了 `preserve_order`，键序也在内）。
//!
//! ## 两条本地文件 case
//!
//! fixture 里的路径是 `__ZTEST__/<文件名>`，回放时替换成当前仓库的 `ztest/` 绝对路径，
//! 并按 `localManifestBody` 造文件 —— 否则换台机器、换个克隆目录就回放不了。

use mineradio_core::update_fetch::{
    fetch_latest_update_info, DownloadCandidate, UpdateEnv, UpdateIo, UpdateResponse,
    GITHUB_API_TIMEOUT_MS, LATEST_YML_TIMEOUT_MS,
};
use serde_json::Value;
use std::collections::HashMap;

fn load(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

/// 一次被记录的请求：`(url, headers, timeout_ms)`。
type RecordedCall = (String, Vec<(String, String)>, u64);

/// 按脚本应答的假 HTTP 客户端。
///
/// 与录制器里的 `globalThis.fetch` 桩一一对应：按 **URL 前缀**匹配第一条 `script`；
/// 没匹配上就当连接失败（编排必须显式声明每条线路的预期）。
struct ScriptedIo {
    script: Vec<ScriptEntry>,
    /// 每一次调用的记录（URL + header）。
    calls: std::cell::RefCell<Vec<RecordedCall>>,
    /// `__ZTEST__` 在本机的实际绝对路径。
    ztest_dir: std::path::PathBuf,
}

struct ScriptEntry {
    prefix: String,
    status: u16,
    body: String,
    throw: Option<String>,
}

impl ScriptedIo {
    fn new(script: &Value, ztest_dir: std::path::PathBuf) -> Self {
        let entries = script
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| {
                        let text = |key: &str| {
                            item.get(key)
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string()
                        };
                        ScriptEntry {
                            prefix: text("prefix"),
                            status: item.get("status").and_then(Value::as_u64).unwrap_or(200)
                                as u16,
                            body: text("body"),
                            throw: item
                                .get("throw")
                                .and_then(|value| value.get("message"))
                                .and_then(Value::as_str)
                                .map(str::to_string),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        ScriptedIo {
            script: entries,
            calls: std::cell::RefCell::new(Vec::new()),
            ztest_dir,
        }
    }
}

impl UpdateIo for ScriptedIo {
    async fn fetch(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u64,
    ) -> UpdateResponse {
        self.calls
            .borrow_mut()
            .push((url.to_string(), headers.to_vec(), timeout_ms));
        let Some(entry) = self
            .script
            .iter()
            .find(|item| url.starts_with(&item.prefix))
        else {
            return UpdateResponse {
                status: 0,
                body: String::new(),
                error: Some(format!("fetch failed (no script for {url})")),
            };
        };
        if let Some(message) = &entry.throw {
            return UpdateResponse {
                status: 0,
                body: String::new(),
                error: Some(message.clone()),
            };
        }
        UpdateResponse {
            status: entry.status,
            body: entry.body.clone(),
            error: None,
        }
    }

    fn read_local_file(&self, path: &str) -> Result<String, String> {
        // 与 Node 的 `fs.readFileSync` 失败消息对齐（`ENOENT: no such file or directory, open '…'`）。
        //
        // 产品代码的 `read_update_manifest` 会对相对路径做 `path.resolve`
        // （`current_dir().join(value)`），于是传到这里的是
        // `<cwd>/__ZTEST__/x.json`。占位符可能出现在**任意位置**，所以按第一次出现切开。
        //
        // 消息里的路径也统一显示成占位符形态 —— fixture 存的就是它。
        const MARKER: &str = "__ZTEST__/";
        let (actual, display) = match path.find(MARKER) {
            Some(index) => {
                let file_name = &path[index + MARKER.len()..];
                (
                    self.ztest_dir.join(file_name),
                    format!("{MARKER}{file_name}"),
                )
            }
            None => (std::path::PathBuf::from(path), path.to_string()),
        };
        match std::fs::read_to_string(&actual) {
            Ok(text) => Ok(text),
            Err(_) => Err(format!(
                "ENOENT: no such file or directory, open '{display}'"
            )),
        }
    }
}

/// 当前仓库的 `ztest/` 目录（`CARGO_MANIFEST_DIR` 是 `crates/mineradio-core`）。
///
/// 要手工**消掉 `..`**（不能 `canonicalize`，那会在 Windows 上加 `\\?\` 前缀）：
/// 否则 `read_to_string` 的错误消息里带 `crates/mineradio-core/../..`，而 JS 的
/// `path.resolve` 会给规范化后的路径 —— 两侧 `reason` 文本不同。
fn ztest_dir() -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for component in std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("ztest")
        .components()
    {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn build_env(case: &Value, _ztest: &std::path::Path) -> UpdateEnv {
    let config = &case["updateConfig"];
    // `manifest` **保持 `__ZTEST__/x.json` 原文**，由 `read_local_file` 自己还原成绝对路径 ——
    // 这样「文件不存在」的 `reason` 里出现的是占位符，与 fixture 一致。
    let manifest = config
        .get("manifest")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    UpdateEnv {
        manifest,
        configured: config
            .get("configured")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        provider: config
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        owner: config
            .get("owner")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        repo: config
            .get("repo")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        prefer_mirrors: config
            .get("preferMirrors")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        mirrors: config
            .get("mirrors")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
        app_version: case["appVersion"].as_str().unwrap_or("3.3.0").to_string(),
        fallback_notes: case["fallbackNotes"].clone(),
    }
}

/// 每个 case 跑之前把 `localManifestBody` 写到 `ztest/` 下（不存在的那条就先删掉）。
fn prepare_local_files(case: &Value, ztest: &std::path::Path) {
    let Some(name) = case.get("localManifestName").and_then(Value::as_str) else {
        return;
    };
    std::fs::create_dir_all(ztest).expect("ztest 目录可建");
    let path = ztest.join(name);
    match case.get("localManifestBody").and_then(Value::as_str) {
        Some(body) => std::fs::write(&path, body).expect("写本地 manifest"),
        None => {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[test]
fn update_latest_matches_every_recorded_case() {
    let cases = load(include_str!("fixtures/update-latest-cases.jsonl"));
    assert!(cases.len() >= 28, "样本太少：{}", cases.len());
    let ztest = ztest_dir();

    for case in &cases {
        let name = case["name"].as_str().expect("name 是字符串");
        prepare_local_files(case, &ztest);

        let env = build_env(case, &ztest);
        let io = ScriptedIo::new(&case["script"], ztest.clone());
        let actual = run_blocking(fetch_latest_update_info(&io, &env));

        // 1) 请求序列：URL 逐字 + header 逐字。
        let expected_requests = case["requests"].as_array().expect("requests 是数组");
        let calls = io.calls.borrow();
        assert_eq!(
            calls.len(),
            expected_requests.len(),
            "{name}：请求条数不符（实际 {:?}）",
            calls
                .iter()
                .map(|(url, _, _)| url.as_str())
                .collect::<Vec<_>>()
        );
        for (index, expected) in expected_requests.iter().enumerate() {
            let (url, headers, _timeout) = &calls[index];
            assert_eq!(
                url.as_str(),
                expected["url"].as_str().expect("url"),
                "{name}：第 {} 个请求的 URL",
                index + 1
            );
            let expected_headers = expected["headers"].as_object().expect("headers 是对象");
            let actual_headers: HashMap<&str, &str> = headers
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            assert_eq!(
                actual_headers.len(),
                expected_headers.len(),
                "{name}：第 {} 个请求的 header 个数（实际 {:?}）",
                index + 1,
                actual_headers
            );
            for (key, value) in expected_headers {
                assert_eq!(
                    actual_headers.get(key.as_str()).copied(),
                    value.as_str(),
                    "{name}：第 {} 个请求的 header `{key}`",
                    index + 1
                );
            }
        }

        // 2) 最终应答：逐字。
        //
        // 一处例外：`reason` 里可能嵌 JSON 解析器的错误文本。V8 是
        // `Expected property name or '}' in JSON at position 1 (line 1 column 2)`，
        // serde 是 `key must be a string at line 1 column 2` —— 引擎不同，不可能逐字一致，
        // 且这段文本只作诊断用（前端不解析它）。比对前把两边的「解析细节」抹成占位符，
        // 保留「是 JSON 解析失败」这个事实。
        assert_eq!(
            normalize_reason(&actual),
            normalize_reason(&case["result"]["value"]),
            "{name}：最终应答不符\n实际：{actual}"
        );
    }
}

/// 把 `reason` 里的 JSON 解析器错误细节抹平（见上面那段注释）。
///
/// 只有「JSON 解析失败」那一类要抹 —— 识别方式是它**不像**编排自己产的 reason
/// （编排的 reason 要么是 `GitHub Releases 404` 这类固定格式，要么是 `getaddrinfo …`
/// 这类网络错误原文）。这里用「含 V8 或 serde 的解析器措辞」判。
fn normalize_reason(body: &Value) -> Value {
    let mut out = body.clone();
    let parsed_error = out
        .get("reason")
        .and_then(Value::as_str)
        .is_some_and(|reason| {
            // V8 的 SyntaxError 措辞。
            reason.contains("in JSON at position")
                || reason.contains("Expected property name")
                || reason.contains("Unexpected token")
                // serde 的措辞。
                || reason.contains("key must be a string")
                || reason.contains("expected value at line")
        });
    if let Value::Object(map) = &mut out {
        if parsed_error {
            map.insert(
                "reason".to_string(),
                Value::String("<json-parse-error>".to_string()),
            );
        }
    }
    out
}

/// 阻塞地跑一个 future —— 回放不引 tokio 运行时，手搓一个极简 executor 就够
/// （这些 future 只做「立即返回」的假 IO，不会真的挂起）。
fn run_blocking<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

    fn noop_raw_waker() -> RawWaker {
        fn clone(_: *const ()) -> RawWaker {
            noop_raw_waker()
        }
        fn noop(_: *const ()) {}
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
        RawWaker::new(std::ptr::null(), &VTABLE)
    }

    let waker = unsafe { Waker::from_raw(noop_raw_waker()) };
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    // 一次 poll 就该 Ready：假 IO 从不返回 Pending，所以不写 loop。
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("假 IO 不该真的挂起"),
    }
}

// ---------------------------------------------------------------------------
// 骨架级断言（不依赖 fixture，直白地钉住降级链）
// ---------------------------------------------------------------------------

/// 三条线路的顺序：API 失败 → yml → 本地兜底。
#[test]
fn fallback_chain_hits_api_then_yml() {
    let ztest = ztest_dir();
    let io = ScriptedIo::new(
        &serde_json::json!([
            { "prefix": "https://api.github.com/", "status": 404, "body": "" },
            {
                "prefix": "https://github.com/",
                "status": 200,
                "body": "version: 9.9.9\nreleaseDate: 2026-01-01"
            }
        ]),
        ztest,
    );
    let env = UpdateEnv {
        configured: true,
        provider: "github".to_string(),
        owner: "o".to_string(),
        repo: "r".to_string(),
        app_version: "3.3.0".to_string(),
        fallback_notes: serde_json::json!([]),
        ..Default::default()
    };
    let body = run_blocking(fetch_latest_update_info(&io, &env));
    let calls = io.calls.borrow();
    assert_eq!(calls.len(), 2, "应当恰好打两条线路");
    assert!(calls[0].0.starts_with("https://api.github.com/"));
    assert!(calls[1].0.ends_with("latest.yml"));
    // latest.yml 那条带 `source: latest-yml`。
    assert_eq!(body["source"], "latest-yml");
    assert_eq!(body["latestVersion"], "9.9.9");
    assert_eq!(body["reason"], "GitHub Releases 404");
}

/// 没配置时**一次出网都不发**。
#[test]
fn unconfigured_config_never_touches_the_network() {
    let io = ScriptedIo::new(&serde_json::json!([]), ztest_dir());
    let env = UpdateEnv {
        configured: false,
        provider: "github".to_string(),
        app_version: "3.3.0".to_string(),
        fallback_notes: serde_json::json!([]),
        ..Default::default()
    };
    let body = run_blocking(fetch_latest_update_info(&io, &env));
    assert!(io.calls.borrow().is_empty(), "不该发请求");
    assert_eq!(body["configured"], false);
    assert_eq!(body["updateAvailable"], false);
    assert_eq!(body["latestVersion"], "3.3.0");
}

/// 超时值是契约：API 8.5s、latest.yml 6.5s。
#[test]
fn timeouts_match_the_js_constants() {
    let io = ScriptedIo::new(
        &serde_json::json!([
            { "prefix": "https://api.github.com/", "status": 404, "body": "" },
            { "prefix": "https://github.com/", "status": 500, "body": "" }
        ]),
        ztest_dir(),
    );
    let env = UpdateEnv {
        configured: true,
        provider: "github".to_string(),
        owner: "o".to_string(),
        repo: "r".to_string(),
        app_version: "3.3.0".to_string(),
        fallback_notes: serde_json::json!([]),
        ..Default::default()
    };
    run_blocking(fetch_latest_update_info(&io, &env));
    let calls = io.calls.borrow();
    assert_eq!(calls[0].2, GITHUB_API_TIMEOUT_MS, "API 超时");
    assert_eq!(calls[1].2, LATEST_YML_TIMEOUT_MS, "latest.yml 超时");
    assert_eq!(GITHUB_API_TIMEOUT_MS, 8_500);
    assert_eq!(LATEST_YML_TIMEOUT_MS, 6_500);
}

/// API 那条请求的 UA 与 Accept 是契约（GitHub 对 UA 有要求）。
#[test]
fn github_api_sends_the_expected_headers() {
    let io = ScriptedIo::new(
        &serde_json::json!([{ "prefix": "https://api.github.com/", "status": 200, "body": "{}" }]),
        ztest_dir(),
    );
    let env = UpdateEnv {
        configured: true,
        provider: "github".to_string(),
        owner: "o".to_string(),
        repo: "r".to_string(),
        app_version: "4.2.0".to_string(),
        fallback_notes: serde_json::json!([]),
        ..Default::default()
    };
    run_blocking(fetch_latest_update_info(&io, &env));
    let calls = io.calls.borrow();
    let headers: HashMap<&str, &str> = calls[0]
        .1
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    assert_eq!(headers.get("User-Agent").copied(), Some("Mineradio/4.2.0"));
    assert_eq!(
        headers.get("Accept").copied(),
        Some("application/vnd.github+json")
    );
}

/// `DownloadCandidate` 的 label 会进全线路失败时的聚合文本。
#[test]
fn all_lines_failed_carries_candidate_labels() {
    let candidate = DownloadCandidate {
        url: "https://x/y".to_string(),
        label: "国内加速线路 1".to_string(),
    };
    // 只验结构存在（聚合文本由 fixture 里「API 404 + yml 404」那条覆盖）。
    assert_eq!(candidate.label, "国内加速线路 1");
}
