//! `server/dj-worker.js` 的协议层：消息解析、fn 名映射、URL 校验、串行链、reply 包装。
//!
//! **不搬的部分**：`utilityProcess`。fork / exit / kill / 超时杀进程在 Tauri 里没有
//! 对应物 —— 分析任务直接跑在 tokio runtime 上，进程隔离由应用本身提供。所以这里
//! 只保留三样在别处仍然成立的东西：
//!
//! 1. **线协议**。主进程发 `{id, fn, audioUrl, opts}`，回 `{id, ok, result}` 或
//!    `{id, ok: false, error}`。P3 的桥接层要按这个形状收发，字段名不能改。
//! 2. **校验顺序**。`fn` 不认识先抛，`audioUrl` 不合法再抛 —— 顺序错了会让
//!    `analyzer` 在非法 URL 上被真的调用一次（回放用例钉住了 `calls: []`）。
//! 3. **串行语义**。同一时刻只跑一首，后来的排队。并发实例化多个解码器会互相抢
//!    CPU，实测比串行还慢，峰值内存还翻倍。
//!
//! 三处 JS 边角（都有回放用例）：
//!
//! - `String(msg && msg.fn)` 把「键缺失」和「显式 null」分别写成 `undefined` 与
//!   `null`，两者不是同一个文案。
//! - `(msg.opts && typeof msg.opts === 'object') ? msg.opts : {}` —— 数组是 object
//!   所以**原样透传**，而 `null` / `0` / `''` 是 falsy，换成 `{}`。
//! - `String(err)` 之于非 Error 的抛出物：字符串原样、对象是 `[object Object]`、
//!   `null` 是 `"null"`、`42` 是 `"42"`。

use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::sync::Mutex;

use crate::dj_pipeline::{analyze_intro, analyze_stream, AudioIo, DecoderProvider, DjOptions};
use crate::js::{js_string, js_truthy};

/// 连续 fork 失败这么多次之后永久放弃隔离（JS 侧 `MAX_START_FAILURES`）。
pub const MAX_START_FAILURES: u32 = 2;

/// 单次请求的超时（JS 侧 5 分钟）。超时视为子进程卡死，丢弃它并重建。
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// 子进程在请求未完成时退出。
pub const ERR_WORKER_EXITED: &str = "DJ_ANALYZE_WORKER_EXITED";

/// 单次请求超时。
pub const ERR_TIMEOUT: &str = "DJ_ANALYZE_TIMEOUT";

/// 子进程回了 `ok: false` 但没带 error 文案。
pub const ERR_FAILED: &str = "DJ_ANALYZE_FAILED";

/// 两个可用的分析入口。JS 侧是 `ANALYZE_FNS` 这张表。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalyzeFn {
    /// `stream` → `analyzePodcastDjStream`
    Stream,
    /// `intro` → `analyzePodcastDjIntro`
    Intro,
}

impl AnalyzeFn {
    pub const ALL: [AnalyzeFn; 2] = [AnalyzeFn::Stream, AnalyzeFn::Intro];

    /// 线协议里的名字。不认识的返回 `None`（调用方负责拼错误文案）。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "stream" => Some(AnalyzeFn::Stream),
            "intro" => Some(AnalyzeFn::Intro),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            AnalyzeFn::Stream => "stream",
            AnalyzeFn::Intro => "intro",
        }
    }

    /// JS 侧被调用的函数名。错误文案里用不到，日志与追踪用。
    pub fn js_symbol(self) -> &'static str {
        match self {
            AnalyzeFn::Stream => "analyzePodcastDjStream",
            AnalyzeFn::Intro => "analyzePodcastDjIntro",
        }
    }
}

/// `String(msg && msg.fn)`。
///
/// 三种输入要分开：`msg` 是 `null` 时整个表达式短路成 `null`；`msg` 是对象但
/// 没有 `fn` 键时是 `undefined`；其余情况是属性访问的结果（非对象的属性访问
/// 一律 `undefined`，除非 `msg` 自己是 falsy，那时短路成它自身）。
pub fn fn_display(msg: &Value) -> String {
    match msg {
        Value::Null => "null".to_string(),
        Value::Object(map) => map
            .get("fn")
            .map(js_string)
            .unwrap_or_else(|| "undefined".to_string()),
        other => {
            if js_truthy(other) {
                "undefined".to_string()
            } else {
                js_string(other)
            }
        }
    }
}

/// `msg && msg.id`。`None` 表示 JS 的 `undefined`。
///
/// JS 里 `undefined` 是「键存在但值是 undefined」，postMessage 的结构化克隆会
/// 保留它；到了 JSON 里这个键就消失了。两种表示在收端等价（`pending.get(undefined)`
/// 一样找不到），所以这里用 `None` 表示「不必写这个键」。
pub fn message_id(msg: &Value) -> Option<Value> {
    match msg {
        Value::Null => Some(Value::Null),
        Value::Object(map) => map.get("id").cloned(),
        other => {
            if js_truthy(other) {
                None
            } else {
                Some(other.clone())
            }
        }
    }
}

/// `(msg.opts && typeof msg.opts === 'object') ? msg.opts : {}`。
///
/// 数组也是 object，所以 `opts: [1,2]` 会被**原样**交下去 —— 这是 JS 的
/// `typeof` 语义，不是笔误。
pub fn normalize_opts(msg: &Value) -> Value {
    match msg {
        Value::Object(map) => match map.get("opts") {
            // 用 `inner @` 绑住，别写 map["opts"] —— 那个 Index 在键缺失时会 panic。
            Some(inner @ (Value::Object(_) | Value::Array(_))) => inner.clone(),
            _ => Value::Object(Map::new()),
        },
        _ => Value::Object(Map::new()),
    }
}

/// `/^https?:\/\//i`。与 `dj_pipeline` 里的那条同义，但这里必须先判 ——
/// 非法 URL 时 `analyzer` 不该被调用。
fn is_http_url(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// 一次分析任务的失败。文案就是回给主进程的 `error`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskError {
    pub message: String,
}

impl TaskError {
    fn new(message: impl Into<String>) -> Self {
        TaskError {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for TaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// 真正跑分析的那一层。JS 是 `impl = analyzer || loadAnalyzer()` —— 录制与测试都
/// 靠注入它，[`PipelineAnalyzer`] 是生产实现。
#[allow(async_fn_in_trait)]
pub trait Analyzer {
    /// `opts` 是已经过 [`normalize_opts`] 的原始 JSON —— 与 JS 交给
    /// `analyzePodcastDj*` 的是同一个东西，怎么解释由实现决定。
    async fn call(
        &self,
        kind: AnalyzeFn,
        url: &str,
        opts: &Value,
        analyzed_at: i64,
    ) -> Result<Value, String>;
}

/// 生产实现：把活转给 [`crate::dj_pipeline`]。`warn` 由宿主决定怎么落地
/// （Tauri 侧是写日志，JS 侧是 `console.warn`）。
pub struct PipelineAnalyzer<'a, I: ?Sized, P: ?Sized, W: Fn(&str)> {
    pub io: &'a I,
    pub decoders: &'a P,
    pub warn: &'a W,
}

impl<I, P, W> Analyzer for PipelineAnalyzer<'_, I, P, W>
where
    I: AudioIo + Sync + ?Sized,
    P: DecoderProvider + Sync + ?Sized,
    W: Fn(&str) + Sync,
{
    async fn call(
        &self,
        kind: AnalyzeFn,
        url: &str,
        opts: &Value,
        analyzed_at: i64,
    ) -> Result<Value, String> {
        let parsed = DjOptions::from_json(opts);
        let mut sink = |text: &str| (self.warn)(text);
        let result = match kind {
            AnalyzeFn::Stream => {
                analyze_stream(self.io, self.decoders, url, &parsed, analyzed_at, &mut sink).await
            }
            AnalyzeFn::Intro => {
                analyze_intro(self.io, self.decoders, url, &parsed, analyzed_at).await
            }
        };
        result.map(|map| map.to_json())
    }
}

/// `runAnalyzeTask`：解析一条消息、跑分析、包成成功回复。
///
/// 注意返回值是**完整 reply** 而不是裸结果 —— JS 里 `runAnalyzeTask` 结尾就是
/// `return { id, ok: true, result }`，失败才抛给 `startWorker` 去包 `ok: false`。
///
/// 与 JS 一致，**校验先于调用**：`fn` 不认识就直接抛，不碰 HTTP 也不碰解码器。
pub async fn run_analyze_task<A>(
    msg: &Value,
    analyzer: &A,
    analyzed_at: i64,
) -> Result<Value, TaskError>
where
    A: Analyzer + ?Sized,
{
    let raw_fn = fn_display(msg);
    let kind = AnalyzeFn::parse(&raw_fn)
        .ok_or_else(|| TaskError::new(format!("Unknown analyze fn: {raw_fn}")))?;

    // 属性访问在非对象上是 undefined，于是 `!audioUrl` 成立 → 同一条文案。
    let audio_url = match msg {
        Value::Object(map) => map.get("audioUrl").map(js_string),
        _ => None,
    };
    let audio_url = match audio_url {
        Some(url) if is_http_url(&url) => url,
        _ => return Err(TaskError::new("Invalid audio url")),
    };

    let opts = normalize_opts(msg);
    let result = analyzer
        .call(kind, &audio_url, &opts, analyzed_at)
        .await
        .map_err(TaskError::new)?;
    Ok(reply_ok(message_id(msg), result))
}

/// 成功回复。键序与 JS 字面量 `{ id, ok, result }` 一致。
pub fn reply_ok(id: Option<Value>, result: Value) -> Value {
    let mut map = Map::new();
    if let Some(id) = id {
        map.insert("id".into(), id);
    }
    map.insert("ok".into(), json!(true));
    map.insert("result".into(), result);
    Value::Object(map)
}

/// 失败回复。键序与 JS 字面量 `{ id, ok, error }` 一致。
pub fn reply_err(id: Option<Value>, error: impl Into<String>) -> Value {
    let mut map = Map::new();
    if let Some(id) = id {
        map.insert("id".into(), id);
    }
    map.insert("ok".into(), json!(false));
    map.insert("error".into(), json!(error.into()));
    Value::Object(map)
}

/// `startWorker` 里那个 `try { reply = await runAnalyzeTask(...) } catch {...}`：
/// 一条消息进来，一条回复出去，**不抛**。
pub async fn handle_message<A>(msg: &Value, analyzer: &A, analyzed_at: i64) -> Value
where
    A: Analyzer + ?Sized,
{
    match run_analyze_task(msg, analyzer, analyzed_at).await {
        Ok(reply) => reply,
        Err(err) => reply_err(message_id(msg), err.message),
    }
}

/// 串行闸。JS 侧是一条 `chain = chain.then(...)`：后一条等前一条跑完。
///
/// 用 `tokio::sync::Mutex` 而不是 semaphore，因为它的等待队列是 FIFO 的 ——
/// 「先 submit 的先开跑」与 JS 的链式顺序一致。`std::sync::Mutex` 不行，
/// 持锁跨 await 会死锁。
#[derive(Debug, Default)]
pub struct SerialGate {
    inner: Mutex<()>,
}

impl SerialGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// 排队执行。返回顺序 = 调用顺序。
    pub async fn run<F, Fut, T>(&self, task: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let _guard = self.inner.lock().await;
        task().await
    }

    /// 等价于 `startWorker` 的一次 `port.on('message')` 处理：排队 + 必回一条。
    pub async fn submit<A>(&self, msg: &Value, analyzer: &A, analyzed_at: i64) -> Value
    where
        A: Analyzer + ?Sized,
    {
        self.run(|| handle_message(msg, analyzer, analyzed_at))
            .await
    }
}

/// 降级链的状态。JS 侧在 `dj-analyzer-host.js`，这里只留决策部分。
///
/// 三条规则：拿不到 `utilityProcess` 就永久降级；fork 抛错累计到
/// [`MAX_START_FAILURES`] 次也永久降级；一旦降级就不再尝试。
#[derive(Debug, Default)]
pub struct FallbackState {
    start_failures: u32,
    isolated_disabled: bool,
}

impl FallbackState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 现在还能不能走隔离路径。
    pub fn is_isolated(&self) -> bool {
        !self.isolated_disabled
    }

    pub fn start_failures(&self) -> u32 {
        self.start_failures
    }

    /// 环境里根本没有 `utilityProcess`（纯 Node、旧版本 Electron）—— 直接永久降级。
    pub fn disable(&mut self) {
        self.isolated_disabled = true;
    }

    /// fork 失败一次。返回**下一次**还能不能试隔离。
    pub fn note_start_failure(&mut self) -> bool {
        self.start_failures += 1;
        if self.start_failures >= MAX_START_FAILURES {
            self.isolated_disabled = true;
        }
        self.is_isolated()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(text: &str) -> Value {
        serde_json::from_str(text).expect("测试用的 JSON")
    }

    /// 校验失败时永远不该被调用。
    struct NeverCalled;

    impl Analyzer for NeverCalled {
        async fn call(
            &self,
            _kind: AnalyzeFn,
            _url: &str,
            _opts: &Value,
            _analyzed_at: i64,
        ) -> Result<Value, String> {
            panic!("校验没拦住，analyzer 被调用了");
        }
    }

    #[test]
    fn fn_display_separates_missing_from_null() {
        assert_eq!(fn_display(&Value::Null), "null");
        assert_eq!(fn_display(&obj(r#"{"id":1}"#)), "undefined");
        assert_eq!(fn_display(&obj(r#"{"fn":null}"#)), "null");
        assert_eq!(fn_display(&obj(r#"{"fn":"stream"}"#)), "stream");
        // 非对象：属性访问是 undefined，但 falsy 时整个表达式短路成它自身。
        assert_eq!(fn_display(&json!(0)), "0");
        assert_eq!(fn_display(&json!("x")), "undefined");
    }

    #[test]
    fn message_id_keeps_falsy_ids_and_drops_undefined() {
        assert_eq!(message_id(&obj(r#"{"id":0}"#)), Some(json!(0)));
        assert_eq!(message_id(&obj(r#"{"id":""}"#)), Some(json!("")));
        assert_eq!(message_id(&obj(r#"{}"#)), None);
        assert_eq!(message_id(&Value::Null), Some(Value::Null));
    }

    #[test]
    fn normalize_opts_keeps_arrays_but_replaces_falsy() {
        assert_eq!(normalize_opts(&obj(r#"{"opts":[1,2]}"#)), json!([1, 2]));
        assert_eq!(
            normalize_opts(&obj(r#"{"opts":{"a":1}}"#)),
            json!({ "a": 1 })
        );
        assert_eq!(normalize_opts(&obj(r#"{"opts":null}"#)), json!({}));
        assert_eq!(normalize_opts(&obj(r#"{"opts":0}"#)), json!({}));
        assert_eq!(normalize_opts(&obj(r#"{}"#)), json!({}));
    }

    #[test]
    fn dj_options_read_like_js_coercion_not_strict_parsing() {
        // "600" 是字符串，JS 的 Number() 认；as_f64() 不认。
        let opts = DjOptions::from_json(&obj(
            r#"{"durationSec":"600","introSec":"120","userAgent":"","preferQualityFullStream":1}"#,
        ));
        assert_eq!(opts.duration_sec, Some(600.0));
        assert_eq!(opts.intro_sec, Some(120.0));
        assert_eq!(opts.user_agent, None, "空串要让 AudioIo 回退默认 UA");
        assert!(opts.prefer_quality_full_stream, "!!1 为真");
    }

    #[tokio::test]
    async fn unknown_fn_is_reported_before_url_is_looked_at() {
        // 两个字段都错时先报 fn —— analyzer 一次都不该被碰。
        let msg = obj(r#"{"id":1,"fn":"nope","audioUrl":"ftp://x"}"#);
        let err = run_analyze_task(&msg, &NeverCalled, 0)
            .await
            .expect_err("应该在 fn 这一步就失败");
        assert_eq!(err.message, "Unknown analyze fn: nope");
    }

    #[tokio::test]
    async fn bad_url_never_reaches_the_analyzer() {
        let msg = obj(r#"{"id":2,"fn":"stream","audioUrl":"ftp://x/y.mp3"}"#);
        let err = run_analyze_task(&msg, &NeverCalled, 0)
            .await
            .expect_err("非 http(s) 一律拒");
        assert_eq!(err.message, "Invalid audio url");
    }

    #[tokio::test]
    async fn handle_message_always_replies_and_carries_the_id() {
        let msg = obj(r#"{"id":{"seq":1},"fn":"intro","audioUrl":""}"#);
        let reply = handle_message(&msg, &NeverCalled, 0).await;
        assert_eq!(reply["id"], json!({ "seq": 1 }));
        assert_eq!(reply["ok"], json!(false));
        assert_eq!(reply["error"], json!("Invalid audio url"));
    }

    #[test]
    fn reply_key_order_matches_the_js_literals() {
        let reply = reply_ok(message_id(&Value::Null), json!({}));
        assert_eq!(
            serde_json::to_string(&reply).expect("可序列化"),
            r#"{"id":null,"ok":true,"result":{}}"#
        );
        let reply = reply_err(message_id(&obj(r#"{}"#)), "x");
        assert!(
            reply.get("id").is_none(),
            "undefined 的 id 在 JSON 里应该整个消失"
        );
        assert_eq!(
            serde_json::to_string(&reply).expect("可序列化"),
            r#"{"ok":false,"error":"x"}"#
        );
    }

    #[tokio::test]
    async fn serial_gate_keeps_three_submissions_in_order() {
        let gate = SerialGate::new();
        let msgs: Vec<Value> = (1..=3)
            .map(|id| json!({ "id": id, "fn": "nope", "audioUrl": "https://x/y.mp3" }))
            .collect();
        let (a, b, c) = tokio::join!(
            gate.submit(&msgs[0], &NeverCalled, 0),
            gate.submit(&msgs[1], &NeverCalled, 0),
            gate.submit(&msgs[2], &NeverCalled, 0),
        );
        for (index, reply) in [a, b, c].iter().enumerate() {
            assert_eq!(reply["id"], json!(index + 1));
            assert_eq!(reply["ok"], json!(false));
        }
    }

    #[test]
    fn fallback_needs_two_failures_then_stays_disabled() {
        let mut state = FallbackState::new();
        assert!(state.is_isolated());
        assert!(state.note_start_failure(), "第一次失败还该再试");
        assert!(!state.note_start_failure(), "第二次失败后永久降级");
        assert!(!state.is_isolated());
        assert!(!state.note_start_failure(), "降级之后不再回头");
    }

    #[test]
    fn disable_is_sticky() {
        let mut state = FallbackState::new();
        state.disable();
        assert!(!state.is_isolated());
        assert_eq!(state.start_failures(), 0, "环境缺失不算 fork 失败");
    }
}
