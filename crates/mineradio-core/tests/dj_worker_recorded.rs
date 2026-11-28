//! `scripts/record-dj-worker.js` 录下来的协议行为，逐条在 Rust 侧重放。
//!
//! 只比**协议层可观测的东西**：`analyzer` 被调了几次、每次的 `(fn, url, opts)`、
//! 最终回复的 JSON（含键序）。分析结果本身是 `dj_pipeline` 的事，那边有自己的回放，
//! 这里录到的 `result` 都是录制器伪造的小对象。
//!
//! 数值比较用严格相等：这一层不碰浮点，任何差异都是真的错了。

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use mineradio_core::dj_worker::{run_analyze_task, AnalyzeFn, Analyzer, SerialGate};
use serde_json::{json, Value};

fn fixture_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("dj-worker-cases.jsonl")
}

fn cases() -> Vec<Value> {
    let text = std::fs::read_to_string(fixture_path()).expect("dj-worker fixture 存在");
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("每行都是 JSON"))
        .collect()
}

/// 按 `behavior` 脚本行事，并把每次调用记下来 —— 对应录制器里的 `createFakeAnalyzer`。
///
/// `in_flight` / `overlaps` 是给串行闸用的探针：`call` 里先 `yield_now()` 让出执行权，
/// 如果闸漏了，后面的任务会趁这个空档挤进来，`overlaps` 就不是 0。
struct ScriptedAnalyzer {
    queue: RefCell<VecDeque<Value>>,
    /// analyzer 抛错时用的文案（fixture 顶层的 `error`）。
    fail_text: String,
    calls: RefCell<Vec<Value>>,
    in_flight: Cell<usize>,
    overlaps: Cell<usize>,
}

impl ScriptedAnalyzer {
    fn new(case: &Value) -> Self {
        let queue = case["behavior"]
            .as_array()
            .map(|items| items.iter().cloned().collect())
            .unwrap_or_default();
        ScriptedAnalyzer {
            queue: RefCell::new(queue),
            fail_text: case["error"].as_str().unwrap_or("").to_string(),
            calls: RefCell::new(Vec::new()),
            in_flight: Cell::new(0),
            overlaps: Cell::new(0),
        }
    }

    fn calls(&self) -> Value {
        Value::Array(self.calls.borrow().clone())
    }
}

impl Analyzer for ScriptedAnalyzer {
    async fn call(
        &self,
        kind: AnalyzeFn,
        url: &str,
        opts: &Value,
        _analyzed_at: i64,
    ) -> Result<Value, String> {
        if self.in_flight.get() > 0 {
            self.overlaps.set(self.overlaps.get() + 1);
        }
        self.in_flight.set(self.in_flight.get() + 1);
        tokio::task::yield_now().await;
        self.in_flight.set(self.in_flight.get() - 1);

        self.calls.borrow_mut().push(json!({
            "fn": kind.js_symbol(),
            "url": url,
            "opts": opts,
            "optsType": if opts.is_array() { "array" } else { "object" },
        }));
        let step = self
            .queue
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| json!({ "value": { "empty": true } }));
        if step.get("error").is_some() || step.get("throwRaw").is_some() {
            return Err(self.fail_text.clone());
        }
        Ok(step.get("value").cloned().unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn task_cases_match_js() {
    let mut seen = 0usize;

    for (index, case) in cases().iter().enumerate() {
        if case["fn"] != "runAnalyzeTask" {
            continue;
        }
        seen += 1;
        let note = case["note"].as_str().unwrap_or("");
        let analyzer = ScriptedAnalyzer::new(case);
        let outcome = run_analyze_task(&case["msg"], &analyzer, 0).await;

        // 先比结果/错误文案，再比 analyzer 被调用的记录 —— 两者分开报错更好定位。
        let expected_error = case["error"].as_str();
        match (expected_error, outcome) {
            (Some(expected), Err(err)) => {
                assert_eq!(err.message, expected, "#{} {note}", index + 1)
            }
            (Some(expected), Ok(value)) => panic!(
                "#{} {note}：JS 抛「{expected}」，Rust 却返回 {value}",
                index + 1
            ),
            (None, Ok(value)) => assert_eq!(value, case["result"], "#{} {note}", index + 1),
            (None, Err(err)) => panic!(
                "#{} {note}：JS 返回 {}，Rust 却抛「{}」",
                index + 1,
                case["result"],
                err.message
            ),
        }

        assert_eq!(
            analyzer.calls(),
            case["calls"],
            "#{} {note}：analyzer 的调用记录不一致",
            index + 1
        );
    }

    assert_eq!(seen, 26, "fixture 里的 runAnalyzeTask 用例数量变了？");
}

#[tokio::test]
async fn worker_cases_match_js() {
    let mut seen = 0usize;

    for (index, case) in cases().iter().enumerate() {
        if case["fn"] != "startWorker" {
            continue;
        }
        seen += 1;
        let note = case["note"].as_str().unwrap_or("");
        let analyzer = ScriptedAnalyzer::new(case);
        let gate = SerialGate::new();
        let msgs = case["msgs"].as_array().expect("msgs 是数组");

        // 一起提交 —— 这正是 JS 里「几条消息同时涌进 port」的形状。
        // 串行闸保证回复顺序等于提交顺序；test 失败时说明闸漏了。
        let futures: Vec<_> = msgs
            .iter()
            .map(|msg| gate.submit(msg, &analyzer, 0))
            .collect();
        let replies = futures_util::future::join_all(futures).await;

        // `throwAt` 是「回复发送失败」的下标：那条 reply 被主进程丢弃，队列照跑。
        let dropped = case["throwAt"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|n| n as usize)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let kept: Vec<Value> = replies
            .into_iter()
            .enumerate()
            .filter(|(position, _)| !dropped.contains(position))
            .map(|(_, reply)| reply)
            .collect();

        assert_eq!(
            Value::Array(kept),
            case["replies"],
            "#{} {note}：回复序列不一致",
            index + 1
        );
        assert_eq!(
            analyzer.calls(),
            case["calls"],
            "#{} {note}：analyzer 的调用记录不一致",
            index + 1
        );
        assert_eq!(
            analyzer.overlaps.get(),
            0,
            "#{} {note}：有两条分析同时在跑 —— 串行闸漏了",
            index + 1
        );
    }

    assert_eq!(seen, 6, "fixture 里的 startWorker 用例数量变了？");
}
