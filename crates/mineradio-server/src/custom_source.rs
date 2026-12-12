//! `/api/custom-source/resolve` 的解析器注入点。
//!
//! 自定义音源的脚本宿主属于**桌面运行时**：Electron 版由主进程
//! `setCustomSourceResolver` 注入（`desktop/main.js` 的 `CustomSourceManager`），
//! `server.js` 只做转发。Tauri 版沿用同一形状——壳层在 `setup` 里调
//! [`set_custom_source_resolver`] 注册实现，路由本身不碰脚本、文件或网络。
//!
//! JS 里 `customSourceResolver` 是 `server.js` 的模块级变量，所以这里也用进程级
//! 单例（而不是 `AppState` 字段）：没有注入时路由如实回
//! `{active:false,handled:false}`，与浏览器直接访问时的 JS 行为逐字一致。

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};

/// 传给解析器的一次请求。
pub struct CustomSourceRequest<'a> {
    /// `body.song`；不是对象时按 JS 的 `{}` 处理。
    pub song: &'a Value,
    /// `body.quality` 的 `String(...)` 结果，缺省 `"hires"`。
    pub quality: &'a str,
}

/// 解析器返回的 future。用 boxed future 是为了让 trait 能进 `dyn`（`AppState` 不放它，
/// 但壳层注入的可能是任意实现）。
pub type ResolveFuture<'a> = Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>>;

/// 桌面壳实现的自定义音源解析器。
///
/// 成功返回 `result || {active:false,handled:false}` 里的那个对象；失败返回错误消息，
/// 路由会转成 502 `{active:true,handled:true,url:"",error}`（与 JS catch 分支一致）。
pub trait CustomSourceResolver: Send + Sync {
    fn resolve<'a>(&'a self, request: CustomSourceRequest<'a>) -> ResolveFuture<'a>;
}

fn slot() -> &'static Mutex<Option<Arc<dyn CustomSourceResolver>>> {
    static SLOT: OnceLock<Mutex<Option<Arc<dyn CustomSourceResolver>>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 注册（或摘掉）解析器。桌面壳启动时调用，退出时传 `None`。
pub fn set_custom_source_resolver(resolver: Option<Arc<dyn CustomSourceResolver>>) {
    if let Ok(mut slot) = slot().lock() {
        *slot = resolver;
    }
}

/// 当前解析器（没注入时为 `None`）。
pub fn custom_source_resolver() -> Option<Arc<dyn CustomSourceResolver>> {
    slot().lock().ok().and_then(|slot| slot.clone())
}

/// 没有解析器时的应答，也是 `result` 为假值时的兜底。
pub fn inactive() -> Value {
    json!({ "active": false, "handled": false })
}

/// 解析器抛错时的 502 体。
pub fn failure(message: &str) -> Value {
    json!({ "active": true, "handled": true, "url": "", "error": message })
}

/// `String(body?.quality || 'hires')` 的直译：假值落 `hires`，其余转成字符串。
pub fn quality_value(raw: Option<&Value>) -> String {
    match raw {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        // JS 里 0 与 NaN 是假值（落默认）；其余数字照 String(n) 输出。
        Some(Value::Number(number)) => match number.as_f64() {
            Some(value) if value != 0.0 && !value.is_nan() => number.to_string(),
            _ => "hires".to_string(),
        },
        Some(Value::Bool(true)) => "true".to_string(),
        // `String([])` 是空串、`String([1,2])` 是 `1,2`、`String({})` 是 `[object Object]`
        // —— 与 V8 的数组/对象转字符串一致。
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
        _ => "hires".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_falls_back_to_hires_on_falsy_input() {
        assert_eq!(quality_value(None), "hires");
        assert_eq!(quality_value(Some(&json!(""))), "hires");
        assert_eq!(quality_value(Some(&json!(0))), "hires");
        assert_eq!(quality_value(Some(&json!(false))), "hires");
        assert_eq!(quality_value(Some(&json!(null))), "hires");
        assert_eq!(quality_value(Some(&json!("lossless"))), "lossless");
        assert_eq!(quality_value(Some(&json!(320))), "320");
    }

    #[test]
    fn inactive_and_failure_shapes_match_the_js_bodies() {
        assert_eq!(inactive(), json!({ "active": false, "handled": false }));
        assert_eq!(
            failure("boom"),
            json!({ "active": true, "handled": true, "url": "", "error": "boom" })
        );
    }
}
