//! 自定义音源脚本的嵌入式 QuickJS 宿主。
//!
//! 脚本在独立 native 线程的 QuickJS 运行时里执行，不经过隐藏 WebView 或回环 HTTP。
//! 网络与磁盘仍由 Rust 侧完成；`quickjs_host.js` 只提供 lx / Buffer / 计时器等
//! 兼容 API，并通过 `__host` 对象把工作回调到本模块的 Rust 闭包。
use super::*;
use rquickjs::convert::Coerced;
use rquickjs::{Context, Ctx, Exception, Function, Object, Runtime, Value as JsValue};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

const QUICKJS_MEMORY_LIMIT: usize = 256 * 1024 * 1024;
const QUICKJS_STACK_LIMIT: usize = 2 * 1024 * 1024;
const QUICKJS_WORKER_STACK: usize = 8 * 1024 * 1024;
const QUICKJS_MAX_JOBS: usize = 1024;
const QUICKJS_MAX_PUMP_ROUNDS: usize = 64;
const QUICKJS_HOST_SHIM: &str = include_str!("quickjs_host.js");

fn now_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

struct Watchdog {
    stop: AtomicBool,
    deadline_ms: AtomicU64,
}

impl Watchdog {
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            deadline_ms: AtomicU64::new(0),
        }
    }

    fn interrupted(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || {
            let deadline = self.deadline_ms.load(Ordering::SeqCst);
            deadline != 0 && now_ms_u64() >= deadline
        }
    }

    fn arm(&self, timeout: Duration) {
        let millis = (timeout.as_millis().min(u64::MAX as u128) as u64).max(1);
        self.deadline_ms
            .store(now_ms_u64().saturating_add(millis), Ordering::SeqCst);
    }

    fn disarm(&self) {
        self.deadline_ms.store(0, Ordering::SeqCst);
    }
}

enum WorkerCommand {
    Stop,
    Action {
        request_key: String,
        data: Value,
    },
    HttpDone {
        request_id: u32,
        result: Result<Value, String>,
    },
}

pub(super) struct QuickJsWorker {
    tx: Sender<WorkerCommand>,
    watchdog: Arc<Watchdog>,
}

impl QuickJsWorker {
    pub(super) fn spawn(
        runtime_id: &str,
        script: &str,
        script_info: Value,
    ) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let watchdog = Arc::new(Watchdog::new());
        let worker_tx = tx.clone();
        let worker_watchdog = watchdog.clone();
        let worker_id = runtime_id.to_string();
        let source = script.to_string();
        thread::Builder::new()
            .name(format!("custom-source-{runtime_id}"))
            .stack_size(QUICKJS_WORKER_STACK)
            .spawn(move || {
                worker_main(
                    rx,
                    worker_tx,
                    worker_id,
                    source,
                    script_info,
                    worker_watchdog,
                );
            })
            .map_err(|error| {
                format!("CUSTOM_SOURCE_HOST_FAILED: failed to start script worker: {error}")
            })?;
        Ok(Self { tx, watchdog })
    }

    pub(super) fn dispatch(&self, request_key: String, data: Value) -> bool {
        self.tx
            .send(WorkerCommand::Action { request_key, data })
            .is_ok()
    }

    pub(super) fn stop(&self) {
        self.watchdog.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.send(WorkerCommand::Stop);
    }
}

impl Drop for QuickJsWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn js_error_text<'js>(ctx: &Ctx<'js>, value: JsValue<'js>) -> String {
    if let Ok(exception) = Exception::from_value(value.clone()) {
        let message = exception
            .message()
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        let stack = exception
            .stack()
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        if let Some(message) = message {
            return match stack {
                Some(stack) if !stack.contains(&message) => format!("{message}\n{stack}"),
                Some(stack) => stack,
                None => message,
            };
        }
        if let Some(stack) = stack {
            return stack;
        }
    }
    if let Ok(text) = value.get::<Coerced<String>>() {
        if !text.0.trim().is_empty() {
            return text.0;
        }
    }
    if let Ok(Some(text)) = ctx.json_stringify(value) {
        if let Ok(text) = text.to_string() {
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    "Unknown JavaScript error".to_string()
}

fn take_exception_text(ctx: &Ctx<'_>, error: rquickjs::Error) -> String {
    match error {
        rquickjs::Error::Exception => {
            let value = ctx.catch();
            js_error_text(ctx, value)
        }
        other => other.to_string(),
    }
}

fn json_host_result(result: Result<Value, String>) -> String {
    match result {
        Ok(value) => json!({ "ok": true, "result": value }).to_string(),
        Err(error) => json!({ "ok": false, "error": error }).to_string(),
    }
}

fn operation_result(kind: &str, operation: &str, args_json: &str) -> String {
    let args: Value = match serde_json::from_str(args_json) {
        Ok(args) => args,
        Err(_) => return json_host_result(Err(format!("{kind}_FAILED: Invalid arguments"))),
    };
    let result = match kind {
        "CRYPTO" => crypto_operation(operation, &args),
        "BUFFER" => buffer_operation(operation, &args),
        "ZLIB" => zlib_operation(operation, &args),
        _ => Err(format!("{kind}_FAILED: Unsupported operation")),
    };
    json_host_result(result)
}

fn build_host<'js>(
    ctx: Ctx<'js>,
    runtime_id: &str,
    tx: &Sender<WorkerCommand>,
) -> rquickjs::Result<Object<'js>> {
    let host = Object::new(ctx.clone())?;

    host.set(
        "crypto",
        Function::new(ctx.clone(), |operation: String, args: String| -> String {
            operation_result("CRYPTO", &operation, &args)
        })?,
    )?;
    host.set(
        "buffer",
        Function::new(ctx.clone(), |operation: String, args: String| -> String {
            operation_result("BUFFER", &operation, &args)
        })?,
    )?;
    host.set(
        "zlib",
        Function::new(ctx.clone(), |operation: String, args: String| -> String {
            operation_result("ZLIB", &operation, &args)
        })?,
    )?;

    let inited_id = runtime_id.to_string();
    host.set(
        "inited",
        Function::new(ctx.clone(), move |payload: String| -> String {
            let value: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
            match handle_inited(&inited_id, &value) {
                Ok(()) => json!({ "ok": true }).to_string(),
                Err(error) => json!({ "ok": false, "error": error }).to_string(),
            }
        })?,
    )?;

    let alert_id = runtime_id.to_string();
    host.set(
        "updateAlert",
        Function::new(ctx.clone(), move |payload: String| -> String {
            let value: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
            match handle_update_alert(&alert_id, &value) {
                Ok(()) => json!({ "ok": true }).to_string(),
                Err(error) => json!({ "ok": false, "error": error }).to_string(),
            }
        })?,
    )?;

    let action_id = runtime_id.to_string();
    host.set(
        "action",
        Function::new(ctx.clone(), move |payload: String| -> String {
            let value: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
            match handle_action_response(&action_id, &value) {
                Ok(()) => json!({ "ok": true }).to_string(),
                Err(error) => json!({ "ok": false, "error": error }).to_string(),
            }
        })?,
    )?;

    let error_id = runtime_id.to_string();
    host.set(
        "reportError",
        Function::new(ctx.clone(), move |message: String| {
            handle_init_error(&error_id, &message);
        })?,
    )?;

    let http_tx = tx.clone();
    host.set(
        "httpStart",
        Function::new(
            ctx.clone(),
            move |request_id: u32, url: String, options_json: String| {
                let options: Value = serde_json::from_str(&options_json).unwrap_or(Value::Null);
                let http_tx = http_tx.clone();
                http_runtime().spawn(async move {
                    let result = lx_http(&url, &options).await;
                    let _ = http_tx.send(WorkerCommand::HttpDone { request_id, result });
                });
            },
        )?,
    )?;

    host.set(
        "now",
        Function::new(ctx.clone(), || -> f64 { now_ms_u64() as f64 })?,
    )?;
    host.set(
        "utf8ToBase64",
        Function::new(ctx.clone(), |text: String| -> String {
            b64_encode(text.as_bytes())
        })?,
    )?;
    host.set(
        "utf8FromBase64",
        Function::new(ctx.clone(), |text: String| -> String {
            String::from_utf8_lossy(&base64_value(&text)).into_owned()
        })?,
    )?;

    Ok(host)
}

struct JsState {
    context: Context,
    runtime_id: String,
    watchdog: Arc<Watchdog>,
    pending_rejections: Rc<RefCell<HashMap<usize, String>>>,
}

impl JsState {
    fn stopping(&self) -> bool {
        self.watchdog.stop.load(Ordering::SeqCst)
    }

    fn call_error(&self, error: rquickjs::Error) -> String {
        self.context.with(|ctx| take_exception_text(&ctx, error))
    }

    fn drain_jobs(&mut self) {
        for _ in 0..QUICKJS_MAX_JOBS {
            self.watchdog.arm(ACTION_TIMEOUT);
            let outcome = self.context.with(|ctx| match ctx.drain_jobs() {
                Ok(()) => (Ok(()), None),
                Err(error) => match error.into_value(&ctx) {
                    Ok(value) => (Err(()), Some(js_error_text(&ctx, value))),
                    Err(error) => (Err(()), Some(error.to_string())),
                },
            });
            self.watchdog.disarm();
            match outcome {
                (Ok(()), _) => return,
                (Err(()), Some(message)) => handle_init_error(&self.runtime_id, &message),
                (Err(()), None) => {}
            }
        }
    }

    fn run_timers(&self) -> Result<(i64, f64), rquickjs::Error> {
        self.watchdog.arm(ACTION_TIMEOUT);
        let result = self.context.with(|ctx| -> rquickjs::Result<String> {
            let function: Function = ctx.globals().get("__mineradio_run_timers")?;
            function.call::<_, String>(())
        });
        self.watchdog.disarm();
        match result {
            Ok(raw) => Ok(serde_json::from_str::<(i64, f64)>(&raw).unwrap_or((0, -1.0))),
            Err(error) => Err(error),
        }
    }

    fn report_unhandled(&self) {
        let mut pending = self.pending_rejections.borrow_mut();
        if pending.is_empty() {
            return;
        }
        let errors: Vec<String> = pending.drain().map(|(_, text)| text).collect();
        drop(pending);
        for error in errors {
            handle_init_error(&self.runtime_id, &error);
        }
    }

    fn pump(&mut self) -> f64 {
        if self.stopping() {
            return -1.0;
        }
        let mut next_wait = -1.0;
        for _ in 0..QUICKJS_MAX_PUMP_ROUNDS {
            self.drain_jobs();
            match self.run_timers() {
                Ok((ran, wait)) => {
                    next_wait = wait;
                    if ran == 0 {
                        break;
                    }
                }
                Err(error) => {
                    let text = self.call_error(error);
                    handle_init_error(&self.runtime_id, &text);
                    next_wait = -1.0;
                    break;
                }
            }
        }
        self.report_unhandled();
        next_wait
    }

    fn dispatch_request(&self, request_key: &str, data: &Value) {
        if self.stopping() {
            return;
        }
        self.watchdog.arm(ACTION_TIMEOUT);
        let result = self.context.with(|ctx| -> rquickjs::Result<()> {
            let function: Function = ctx.globals().get("__mineradio_dispatch_request")?;
            function.call::<_, JsValue>((request_key.to_string(), data.to_string()))?;
            Ok(())
        });
        self.watchdog.disarm();
        if let Err(error) = result {
            let text = self.call_error(error);
            handle_init_error(&self.runtime_id, &text);
        }
    }

    fn deliver_http(&self, request_id: u32, result: Result<Value, String>) {
        if self.stopping() {
            return;
        }
        let (ok, payload) = match result {
            Ok(value) => (true, value.to_string()),
            Err(error) => (false, json!({ "error": error }).to_string()),
        };
        self.watchdog.arm(ACTION_TIMEOUT);
        let outcome = self.context.with(|ctx| -> rquickjs::Result<()> {
            let function: Function = ctx.globals().get("__mineradio_deliver_http")?;
            function.call::<_, JsValue>((request_id, ok, payload))?;
            Ok(())
        });
        self.watchdog.disarm();
        if let Err(error) = outcome {
            let text = self.call_error(error);
            handle_init_error(&self.runtime_id, &text);
        }
    }
}

fn worker_main(
    rx: Receiver<WorkerCommand>,
    tx: Sender<WorkerCommand>,
    runtime_id: String,
    script: String,
    script_info: Value,
    watchdog: Arc<Watchdog>,
) {
    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            handle_init_error(&runtime_id, &format!("INIT_FAILED: QuickJS: {error}"));
            return;
        }
    };
    runtime.set_memory_limit(QUICKJS_MEMORY_LIMIT);
    runtime.set_max_stack_size(QUICKJS_STACK_LIMIT);
    let interrupt_watchdog = watchdog.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || interrupt_watchdog.interrupted())));

    let pending_rejections: Rc<RefCell<HashMap<usize, String>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let tracker_rejections = pending_rejections.clone();
    runtime.set_host_promise_rejection_tracker(Some(Box::new(
        move |ctx: Ctx<'_>, promise: JsValue<'_>, reason: JsValue<'_>, handled: bool| {
            // The promise is alive for the duration of this callback; its raw
            // pointer is only used as an identity key for handled tracking.
            let key = unsafe { promise.as_raw().u.ptr as usize };
            if handled {
                tracker_rejections.borrow_mut().remove(&key);
            } else {
                let text = js_error_text(&ctx, reason);
                tracker_rejections.borrow_mut().insert(key, text);
            }
        },
    )));

    let context = match Context::full(&runtime) {
        Ok(context) => context,
        Err(error) => {
            handle_init_error(&runtime_id, &format!("INIT_FAILED: QuickJS: {error}"));
            return;
        }
    };

    watchdog.arm(INIT_TIMEOUT);
    let bootstrap = context.with(|ctx| -> std::result::Result<(), String> {
        let setup = (|| -> rquickjs::Result<()> {
            let host = build_host(ctx.clone(), &runtime_id, &tx)?;
            ctx.globals().set("__host", host)?;
            ctx.eval::<JsValue, _>(QUICKJS_HOST_SHIM)?;
            let setter: Function = ctx.globals().get("__mineradio_set_script_info")?;
            setter.call::<_, ()>((script_info.to_string(),))?;
            ctx.eval::<JsValue, _>(script.as_str())?;
            Ok(())
        })();
        setup.map_err(|error| take_exception_text(&ctx, error))
    });
    watchdog.disarm();
    if let Err(message) = bootstrap {
        handle_init_error(&runtime_id, &message);
        return;
    }

    let mut state = JsState {
        context,
        runtime_id: runtime_id.clone(),
        watchdog: watchdog.clone(),
        pending_rejections,
    };
    let mut next_wait = state.pump();

    loop {
        let timeout = if next_wait.is_finite() && next_wait >= 0.0 {
            Duration::from_millis((next_wait.ceil() as u64).clamp(1, 60_000))
        } else {
            Duration::from_millis(60_000)
        };
        let command = match rx.recv_timeout(timeout) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => {
                next_wait = state.pump();
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        match command {
            WorkerCommand::Stop => break,
            WorkerCommand::Action { request_key, data } => {
                state.dispatch_request(&request_key, &data);
                next_wait = state.pump();
            }
            WorkerCommand::HttpDone { request_id, result } => {
                state.deliver_http(request_id, result);
                next_wait = state.pump();
            }
        }
    }
    watchdog.stop.store(true, Ordering::SeqCst);
}
