//! `/api/app/version` 的响应体。
//!
//! 这条路由是 `/api` 里最"纯"的一条：不读凭据、不出网、只把 `package.json` 与
//! 环境变量折叠成一个对象。`server.js` 里它是内联在 `if (pn === '/api/app/version')`
//! 分支里的一段对象字面量，取值依赖三个模块级常量：
//!
//! ```text
//! APP_PACKAGE = readPackageInfo()            // 项目根的 package.json，读失败 → {}
//! APP_VERSION = env.MINERADIO_VERSION || APP_PACKAGE.version || '2.2.0'
//! UPDATE_CONFIG = readUpdateConfig(APP_PACKAGE)
//! ```
//!
//! 所以这里拆成三层：宿主读文件（失败给 `{}`）、[`app_version_body`] 折叠、handler 发字节。
//! `readUpdateConfig` 已经搬在 [`crate::update_check::read_update_config`]，直接复用。
//!
//! ## 两个按直觉会写错的地方
//!
//! 1. **`name` / `productName` / `version` 走 JS 真值，不是"缺失才兜底"**：
//!    `''`、`0`、`false` 都会落到默认值，而且**保留原类型**（`name: 42` 输出 `42` 而不是 `"42"`）。
//! 2. **`manifestOverride` 是 `!!manifest`，不是 `manifest !== ''`**：
//!    `manifest: '0'` 是 `true`，`manifest: 0` 也是 `false` —— 真值表与字符串比较不同。
//!    另外 `manifest` **只读环境变量**：`package.json` 的 `mineradio.update.manifest`
//!    写了也不认（`readUpdateConfig` 里没有读它），别"顺手补上"。

use serde_json::{json, Map, Value};

use crate::js::js_truthy;
use crate::update_check::read_update_config;

/// `package.json` 缺 `name` 时的兜底。
pub const DEFAULT_NAME: &str = "mineradio";
/// `package.json` 缺 `productName` 时的兜底。
pub const DEFAULT_PRODUCT_NAME: &str = "Mineradio";
/// `package.json` 与 `MINERADIO_VERSION` 都缺时的兜底（沿用上游 2.2.0）。
pub const DEFAULT_VERSION: &str = "2.2.0";

/// `/api/app/version` 的应答体。
///
/// `pkg` 是解析后的 `package.json`（读失败传 `{}`，与 JS 的 `catch => ({})` 一致）；
/// `env` 是环境变量快照，只用到 `MINERADIO_VERSION` 与 `update_check` 那批
/// `MINERADIO_UPDATE_*` 键。
pub fn app_version_body(pkg: &Value, env: &Value) -> Value {
    let update = read_update_config(pkg, env);
    let manifest = update.get("manifest").cloned().unwrap_or(Value::Null);

    json!({
        "name": first_truthy([pkg.get("name")], DEFAULT_NAME),
        "productName": first_truthy([pkg.get("productName")], DEFAULT_PRODUCT_NAME),
        "version": first_truthy(
            [env.get("MINERADIO_VERSION"), pkg.get("version")],
            DEFAULT_VERSION,
        ),
        "update": {
            "provider": update.get("provider").cloned().unwrap_or(Value::Null),
            "configured": update.get("configured").cloned().unwrap_or(Value::Null),
            "owner": update.get("owner").cloned().unwrap_or(Value::Null),
            "repo": update.get("repo").cloned().unwrap_or(Value::Null),
            "preview": update.get("preview").cloned().unwrap_or(Value::Null),
            "manifestOverride": js_truthy(&manifest),
        },
    })
}

/// `a || b || fallback`：取第一个 JS 真值，取不到就用默认值（字符串）。
///
/// 保留原值的类型 —— `name: 42` 在 JS 里就是 `42`，转成字符串会改变输出。
fn first_truthy<const N: usize>(candidates: [Option<&Value>; N], fallback: &str) -> Value {
    for candidate in candidates.into_iter().flatten() {
        if js_truthy(candidate) {
            return candidate.clone();
        }
    }
    Value::from(fallback)
}

/// 空对象，等价 JS 里 `readPackageInfo()` 读失败的结果。
pub fn empty_package() -> Value {
    Value::Object(Map::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_when_package_is_empty() {
        let body = app_version_body(&empty_package(), &json!({}));
        assert_eq!(body["name"], json!("mineradio"));
        assert_eq!(body["productName"], json!("Mineradio"));
        assert_eq!(body["version"], json!("2.2.0"));
        assert_eq!(body["update"]["configured"], json!(false));
        assert_eq!(body["update"]["manifestOverride"], json!(false));
    }

    #[test]
    fn env_version_wins_over_package_version() {
        let pkg = json!({ "version": "3.3.0" });
        let body = app_version_body(&pkg, &json!({ "MINERADIO_VERSION": "9.9.9" }));
        assert_eq!(body["version"], json!("9.9.9"));

        let body = app_version_body(&pkg, &json!({ "MINERADIO_VERSION": "" }));
        assert_eq!(body["version"], json!("3.3.0"));
    }

    #[test]
    fn keeps_original_type_of_truthy_fields() {
        let pkg = json!({ "name": 42, "productName": true, "version": 7 });
        let body = app_version_body(&pkg, &json!({}));
        assert_eq!(body["name"], json!(42));
        assert_eq!(body["productName"], json!(true));
        assert_eq!(body["version"], json!(7));
    }

    #[test]
    fn manifest_override_is_js_truthiness() {
        let pkg = json!({});
        let env = json!({ "MINERADIO_UPDATE_MANIFEST": "https://x/y.yml" });
        let body = app_version_body(&pkg, &env);
        assert_eq!(body["update"]["manifestOverride"], json!(true));

        let env = json!({ "MINERADIO_UPDATE_MANIFEST_FILE": "" });
        let body = app_version_body(&pkg, &env);
        assert_eq!(body["update"]["manifestOverride"], json!(false));
    }

    #[test]
    fn package_level_manifest_is_ignored() {
        // `readUpdateConfig` 的 `manifest` 只读环境变量，`mineradio.update.manifest`
        // 写了也不认 —— 照抄源码，别"顺手补上"。
        let pkg = json!({ "mineradio": { "update": { "manifest": "https://x/y.yml" } } });
        let body = app_version_body(&pkg, &json!({}));
        assert_eq!(body["update"]["manifestOverride"], json!(false));
    }

    #[test]
    fn disabled_provider_reports_zeroed_update_block() {
        let pkg = json!({
            "mineradio": { "update": { "provider": "none", "owner": "a", "repo": "b" } }
        });
        let body = app_version_body(&pkg, &json!({}));
        assert_eq!(body["update"]["provider"], json!("none"));
        assert_eq!(body["update"]["configured"], json!(false));
        assert_eq!(body["update"]["preview"], json!(false));
    }
}
