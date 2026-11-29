//! `spotify-cdp` 编排层的回放测试：整条路径按 fixture 重跑，逐步比对。
//!
//! fixture 第一行是表达式池（注入源码与几段选择器源码），后续每行一条用例。
//! 每条记录：调用序列、每次 `sleep` 的毫秒、日志事件、会话里的每一步（求值/发送/关闭）、
//! 以及所有调用的返回值。
//!
//! 比对强度：
//! - 返回值按 `js_stringify` **逐字节**比（含键序）；
//! - 每次求值的表达式与池里的原文比 —— 表达式生成漂了会立刻红；
//! - `sleep` 的参数按顺序比 —— 四个阶段的预算错一个就红；
//! - 会话步骤必须正好用完 —— Rust 侧少问或多问一步都红。

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use serde_json::{json, Value};

use mineradio_core::js::js_stringify;
use mineradio_core::spotify_cdp_session::{CdpHost, CdpSession, CdpTransport, SpotifyCdp};

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("spotify-cdp-session-cases.jsonl")
}

// ── 脚本化的宿主 ──────────────────────────────────────────────────────────

struct HostState {
    now: Cell<i64>,
    nonces: RefCell<Vec<String>>,
    nonce_cursor: Cell<usize>,
    logs: RefCell<Vec<Value>>,
    sleeps: RefCell<Vec<i64>>,
    note: String,
}

#[derive(Clone)]
struct ScriptedHost(Rc<HostState>);

impl ScriptedHost {
    fn new(case: &Value, base_ms: i64) -> Self {
        let nonces = case["nonces"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| item.as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();
        Self(Rc::new(HostState {
            now: Cell::new(base_ms),
            nonces: RefCell::new(nonces),
            nonce_cursor: Cell::new(0),
            logs: RefCell::new(Vec::new()),
            sleeps: RefCell::new(Vec::new()),
            note: case["note"].as_str().unwrap_or("").to_string(),
        }))
    }

    fn advance(&self, ms: i64) {
        self.0.now.set(self.0.now.get() + ms.max(0));
    }
}

impl CdpHost for ScriptedHost {
    fn now_ms(&self) -> i64 {
        self.0.now.get()
    }

    fn nonce(&self) -> String {
        let cursor = self.0.nonce_cursor.get();
        let list = self.0.nonces.borrow();
        let value = list
            .get(cursor)
            .unwrap_or_else(|| {
                panic!(
                    "{}：nonce 要得比录制的多（第 {} 次）",
                    self.0.note,
                    cursor + 1
                )
            })
            .clone();
        self.0.nonce_cursor.set(cursor + 1);
        value
    }

    fn log(&self, event: &str, fields: Value) {
        let mut map = serde_json::Map::new();
        map.insert("event".to_string(), json!(event));
        map.insert("fields".to_string(), fields);
        self.0.logs.borrow_mut().push(Value::Object(map));
    }

    async fn sleep_ms(&self, ms: i64) {
        let value = ms.max(0);
        self.0.sleeps.borrow_mut().push(value);
        self.0.now.set(self.0.now.get() + value);
    }
}

// ── 脚本化的传输 ──────────────────────────────────────────────────────────

type Steps = Rc<RefCell<VecDeque<Value>>>;

struct TransportState {
    sessions: RefCell<VecDeque<Value>>,
    opened: RefCell<Vec<Steps>>,
    exprs: Rc<Vec<String>>,
    note: String,
}

#[derive(Clone)]
struct ScriptedTransport(Rc<TransportState>);

impl ScriptedTransport {
    fn new(case: &Value, exprs: Rc<Vec<String>>) -> Self {
        let list = case["sessions"]
            .as_array()
            .map(|items| items.iter().cloned().collect())
            .unwrap_or_default();
        Self(Rc::new(TransportState {
            sessions: RefCell::new(list),
            opened: RefCell::new(Vec::new()),
            exprs,
            note: case["note"].as_str().unwrap_or("").to_string(),
        }))
    }

    /// 所有会话的步骤都必须正好用完：Rust 侧少问一步时这里会发现。
    fn assert_drained(&self) {
        for (index, steps) in self.0.opened.borrow().iter().enumerate() {
            let left = steps.borrow().len();
            assert_eq!(
                left, 0,
                "{}：第 {} 个会话还剩 {} 步没走（Rust 侧漏了调用）",
                self.0.note, index, left
            );
        }
        let unused = self.0.sessions.borrow().len();
        assert_eq!(
            unused, 0,
            "{}：fixture 里还有 {} 个会话没被打开",
            self.0.note, unused
        );
    }
}

struct ScriptedSession {
    steps: Steps,
    exprs: Rc<Vec<String>>,
    note: String,
}

fn take_step(steps: &Steps, note: &str) -> Value {
    steps
        .borrow_mut()
        .pop_front()
        .unwrap_or_else(|| panic!("{note}：会话步骤用完了（Rust 侧比 JS 多调了一步）"))
}

impl CdpSession for ScriptedSession {
    async fn send(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let step = take_step(&self.steps, &self.note);
        assert_eq!(
            step["kind"], "send",
            "{}：这一步该是发送，实际是 {}",
            self.note, step["kind"]
        );
        assert_eq!(step["method"], method, "{}：发送的方法不一致", self.note);
        assert_eq!(
            js_stringify(&step["params"]),
            js_stringify(&params),
            "{}：{} 的参数不一致",
            self.note,
            method
        );
        Ok(step["result"].clone())
    }

    async fn evaluate(&mut self, expression: &str) -> Result<Value, String> {
        let step = take_step(&self.steps, &self.note);
        assert_eq!(
            step["kind"], "eval",
            "{}：这一步该是求值，实际是 {}",
            self.note, step["kind"]
        );
        let index = step["expr"].as_u64().expect("expr 必须是池下标") as usize;
        let expected = self.exprs.get(index).expect("表达式池下标越界");
        assert_eq!(
            expression, expected,
            "{}：第 {} 个表达式不一致",
            self.note, index
        );
        if let Some(message) = step.get("throws").and_then(|value| value.as_str()) {
            return Err(message.to_string());
        }
        Ok(step["result"].clone())
    }

    fn close(&mut self) {
        let step = take_step(&self.steps, &self.note);
        assert_eq!(step["kind"], "close", "{}：这一步该是关闭", self.note);
    }
}

impl CdpTransport for ScriptedTransport {
    type Session = ScriptedSession;

    async fn open(&self, port: u16, timeout_ms: i64) -> Result<Self::Session, String> {
        let session = self
            .0
            .sessions
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| panic!("{}：Rust 侧多开了一个会话", self.0.note));
        assert_eq!(
            session["port"].as_u64().unwrap_or(0) as u16,
            port,
            "{}：端口不一致",
            self.0.note
        );
        assert_eq!(
            session["timeoutMs"].as_i64().unwrap_or(0),
            timeout_ms,
            "{}：超时不一致",
            self.0.note
        );
        let steps: VecDeque<Value> = session["steps"]
            .as_array()
            .map(|items| items.iter().cloned().collect())
            .unwrap_or_default();
        let steps: Steps = Rc::new(RefCell::new(steps));
        self.0.opened.borrow_mut().push(Rc::clone(&steps));
        Ok(ScriptedSession {
            steps,
            exprs: Rc::clone(&self.0.exprs),
            note: self.0.note.clone(),
        })
    }
}

// ── 用例执行 ──────────────────────────────────────────────────────────────

async fn run_case(case: &Value, exprs: Rc<Vec<String>>, base_ms: i64) {
    let note = case["note"].as_str().unwrap_or("");
    let port = case["port"].as_u64().unwrap_or(9222) as u16;
    let host = ScriptedHost::new(case, base_ms);
    let transport = ScriptedTransport::new(case, Rc::clone(&exprs));
    let cdp = SpotifyCdp::new(host.clone(), transport.clone(), Some(port));

    let mut outcomes: Vec<Value> = Vec::new();
    for call in case["calls"].as_array().expect("calls") {
        let method = call["m"].as_str().expect("m");
        let args = call["args"].as_array().cloned().unwrap_or_default();
        match method {
            "@advance" => host.advance(args[0].as_i64().expect("advance 的毫秒")),
            "readState" => {
                let force = args.first() == Some(&json!(true));
                outcomes.push(cdp.read_state(force).await);
            }
            "command" => {
                let name = args.first().and_then(|value| value.as_str()).unwrap_or("");
                let payload = args.get(1);
                outcomes.push(cdp.command(name, payload).await);
            }
            "playTrack" => outcomes.push(cdp.play_track(args.first()).await),
            "status" => outcomes.push(cdp.status()),
            "setPort" => outcomes.push(json!(cdp.set_port(args.first().unwrap_or(&Value::Null)))),
            "resetPort" => outcomes.push(json!(cdp.reset_port())),
            "@port" => outcomes.push(json!(cdp.port())),
            other => panic!("{note}：fixture 里有未知方法 {other}"),
        }
    }

    assert_eq!(
        js_stringify(&Value::Array(outcomes)),
        js_stringify(&case["outcomes"]),
        "{note}：返回值不一致"
    );

    let sleeps: Vec<i64> = host.0.sleeps.borrow().clone();
    let expected_sleeps: Vec<i64> = case["sleeps"]
        .as_array()
        .expect("sleeps")
        .iter()
        .map(|value| value.as_i64().unwrap_or(0))
        .collect();
    assert_eq!(sleeps, expected_sleeps, "{note}：睡眠序列不一致");

    assert_eq!(
        js_stringify(&Value::Array(host.0.logs.borrow().clone())),
        js_stringify(&case["logs"]),
        "{note}：日志不一致"
    );

    transport.assert_drained();
}

#[tokio::test]
async fn replayed_cases_match_the_recorded_js_output() {
    let text = fs::read_to_string(fixture_path()).expect("读不到 fixture");
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());

    let head: Value = serde_json::from_str(lines.next().expect("fixture 是空的")).expect("表头");
    assert_eq!(head["kind"], "exprs", "第一行必须是表达式池");
    let exprs: Vec<String> = head["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item.as_str().expect("表达式必须是字符串").to_string())
        .collect();
    let exprs = Rc::new(exprs);
    let base_ms = head["baseMs"].as_i64().expect("表头要有 baseMs");

    let mut seen = 0usize;
    for line in lines {
        let case: Value = serde_json::from_str(line).expect("用例行不是 JSON");
        run_case(&case, Rc::clone(&exprs), base_ms).await;
        seen += 1;
    }
    assert_eq!(seen, 30, "fixture 里的用例数量变了？");
}
