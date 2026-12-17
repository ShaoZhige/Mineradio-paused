//! Wallpaper Engine 用户属性（引擎 `config.json` 的 `wproperties`）读取、过滤与合并。
//!
//! 背景：用户在 Wallpaper Engine 界面里调过的属性（开关 / 滑块 / 下拉 / 颜色 / 文本）保存在
//! 引擎目录的 `config.json` 里；用命令行 `-control openWallpaper` 启动时引擎**不会**读它们，
//! 所以 Mineradio 召唤出来的壁纸永远是「从没设置过」的默认样子。
//!
//! 本模块逐条移植 Electron 版 `desktop/wallpaper-engine-user-properties.js` 的语义：
//! 按「场景包路径 / project.json 路径」在 `wproperties` 里精确匹配配置项（规范化后比较），
//! 只保留项目 manifest 里声明过的属性，并按描述符类型校验/夹紧；返回值与静音属性一起由
//! 同一条 `applyProperties` 下发（静音值排在后，用户音量永远盖不过静音）。
//!
//! 约定：读不到 / 格式不对 / 没有配置项一律返回空集，**绝不影响壁纸启动**（与 Electron 的
//! 「失败只影响观感」一致）。

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// `config.json` 大小上限（与 Electron 的 `MAX_CONFIG_BYTES` 一致）。
pub const MAX_CONFIG_BYTES: u64 = 8 * 1024 * 1024;
/// 单个壁纸最多回放的属性条数（与 Electron 的 `MAX_USER_PROPERTIES` 一致，防止异常配置
/// 生成超长 `applyProperties` 命令行）。
pub const MAX_USER_PROPERTIES: usize = 256;
/// 文本属性长度上限（UTF-16 码元，对齐 JS `String.length`）。
pub const MAX_PROPERTY_STRING: usize = 512;

/// 读取 + 过滤后的用户属性，以及定位信息（只用于本地日志，不含敏感内容）。
#[derive(Debug, Default, Clone)]
pub struct LoadedUserProperties {
    /// 已按 manifest 描述符过滤、可直接与静音属性合并的用户属性。
    pub properties: Map<String, Value>,
    /// 实际读取的 `config.json` 路径。
    pub config_file: String,
    /// 命中的 `wproperties` 键（原样，规范化前）。
    pub matched_path: String,
    /// 命中的显示器分区（通常 `Monitor0`；扁平结构为空）。
    pub monitor: String,
    /// 命中的 WE 用户段名（`config.json` 顶层键）。
    pub user: String,
    /// config 里该壁纸保存的原始条数。
    pub saved_count: usize,
    /// 读取/解析失败原因（仅诊断；调用方不会因此中断启动）。
    pub error: Option<String>,
}

/// 从 `config.json` 里读到的「某张壁纸保存的属性」，尚未按 manifest 过滤。
#[derive(Debug, Default, Clone)]
pub struct SavedUserProperties {
    pub properties: Map<String, Value>,
    pub matched_path: String,
    pub monitor: String,
    pub user: String,
}

// ---------------------------------------------------------------------------
// 基础工具
// ---------------------------------------------------------------------------

/// 与 JS `Number(value)` 输出一致的字符串形式（`combo` 的 options 值比较用）。
fn js_number_to_string(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        return format!("{}", value as i64);
    }
    serde_json::Number::from_f64(value)
        .map(|number| number.to_string())
        .unwrap_or_else(|| format!("{value}"))
}

/// JS `String(value)` 对 JSON 标量的结果：布尔 → `true`/`false`；数字 → JS 数字格式；字符串原样。
fn js_scalar_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(if *flag { "true" } else { "false" }.to_string()),
        Value::Number(number) => number.as_f64().map(js_number_to_string),
        _ => None,
    }
}

/// 与 JS `JSON.stringify` 一致的数值归一：整数（含 -0）落回整数，浮点保留。
fn json_number(value: f64) -> Value {
    if value == 0.0 {
        return Value::Number(serde_json::Number::from(0));
    }
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        return Value::Number(serde_json::Number::from(value as i64));
    }
    serde_json::Number::from_f64(value)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

/// 切掉字符串里的 JS 控制字符（`\u0000-\u0008\u000b\u000c\u000e-\u001f`，保留 `\t`/`\n`/`\r`）。
fn strip_js_control_chars(text: &str) -> String {
    text.chars()
        .filter(|ch| {
            let code = *ch as u32;
            !(code <= 0x08 || code == 0x0B || code == 0x0C || (0x0E..=0x1F).contains(&code))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 纯函数（与 Electron 模块一一对应，便于单测）
// ---------------------------------------------------------------------------

/// 规范化配置里记录的壁纸路径：反斜杠转 `/`、去 `//?/` 长路径前缀、合并斜杠、小写。
///
/// 对应 Electron `normalizeConfigPath`，但把「反斜杠转 `/`」放在去前缀之前：Windows 侧拿到
/// 的 `scenePackage`/`projectFile` 常带 `\\?\` 长路径前缀，先转换再剥前缀才能得到和 WE 配置
/// 一致的 `e:/...` 形式；`//?/...` 前向斜杠前缀同样支持。
pub fn normalize_config_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let slashed = trimmed.replace('\\', "/");
    let stripped = if let Some(rest) = slashed.strip_prefix("//?/") {
        rest
    } else if let Some(rest) = slashed.strip_prefix("//?") {
        rest
    } else {
        slashed.as_str()
    };
    let mut collapsed = String::with_capacity(stripped.len());
    let mut previous_slash = false;
    for ch in stripped.chars() {
        if ch == '/' {
            if previous_slash {
                continue;
            }
            previous_slash = true;
            collapsed.push('/');
        } else {
            previous_slash = false;
            collapsed.push(ch);
        }
    }
    collapsed.to_lowercase()
}

/// 属性键合法性：1..=96 个 ASCII 字母/数字/`_`/`.`/`-`。
fn is_safe_property_key(key: &str) -> bool {
    let length = key.encode_utf16().count();
    if length == 0 || length > 96 {
        return false;
    }
    key.chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'))
}

/// 清洗单个属性值；不认识的类型返回 `None`（对应 JS 的 undefined）。
fn sanitize_property_value(value: &Value) -> Option<Value> {
    match value {
        Value::Bool(flag) => Some(Value::Bool(*flag)),
        Value::Number(number) => {
            let numeric = number.as_f64()?;
            if !numeric.is_finite() {
                return None;
            }
            Some(json_number(numeric))
        }
        Value::String(text) => {
            let cleaned = strip_js_control_chars(text);
            if cleaned.encode_utf16().count() > MAX_PROPERTY_STRING {
                return None;
            }
            Some(Value::String(cleaned))
        }
        _ => None,
    }
}

/// 清洗 `wproperties` 里某张壁纸的全部值：过滤非法键、丢弃 `volume`（静音独占），
/// 最多 `MAX_USER_PROPERTIES` 条。对应 Electron `sanitizeUserPropertyValues`。
pub fn sanitize_user_property_values(values: &Map<String, Value>) -> Map<String, Value> {
    let mut output = Map::new();
    for (raw_key, raw_value) in values {
        if output.len() >= MAX_USER_PROPERTIES {
            break;
        }
        let key = raw_key.trim();
        if !is_safe_property_key(key) {
            continue;
        }
        if key.to_lowercase() == "volume" {
            continue;
        }
        let Some(value) = sanitize_property_value(raw_value) else {
            continue;
        };
        output.insert(key.to_string(), value);
    }
    output
}

/// 解析单个配置项的显示器分区：优先 `Monitor0`（不区分大小写）；否则若顶层是扁平
/// 标量集合就用顶层；否则取第一个嵌套对象。对应 Electron `pickMonitorValues`。
fn pick_monitor_values(entry: &Value) -> Option<(String, Map<String, Value>)> {
    let object = entry.as_object()?;
    if let Some((monitor_key, monitor_value)) = object
        .iter()
        .find(|(key, _)| key.to_lowercase() == "monitor0")
    {
        if let Some(monitor) = monitor_value.as_object() {
            return Some((monitor_key.clone(), monitor.clone()));
        }
    }
    let mut flat = Map::new();
    for (key, value) in object {
        if matches!(value, Value::Bool(_) | Value::Number(_) | Value::String(_)) {
            flat.insert(key.clone(), value.clone());
        }
    }
    if !flat.is_empty() {
        return Some((String::new(), flat));
    }
    for (key, value) in object {
        if let Some(monitor) = value.as_object() {
            return Some((key.clone(), monitor.clone()));
        }
    }
    None
}

/// 收集 `config.json` 里所有用户段的 `wproperties`（跳过 `?` 开头的内部键与 `version`）。
fn collect_user_wproperties(config: &Value) -> Vec<(String, Map<String, Value>)> {
    let Some(root) = config.as_object() else {
        return Vec::new();
    };
    let mut users = Vec::new();
    for (user, section) in root {
        if user.starts_with('?') || user.to_lowercase() == "version" {
            continue;
        }
        let Some(section) = section.as_object() else {
            continue;
        };
        let Some(wproperties) = section.get("wproperties").and_then(Value::as_object) else {
            continue;
        };
        users.push((user.clone(), wproperties.clone()));
    }
    users
}

/// 在一份 `wproperties` 里按 `packageFile` / `projectFile` 顺序找对应配置项。
/// 返回 `(matched_path, monitor, values)`（values 已做基础清洗，未按 descriptor 过滤）。
fn match_wallpaper_entry(
    wproperties: &Map<String, Value>,
    candidates: &[String],
) -> Option<(String, String, Map<String, Value>)> {
    let mut normalized: HashMap<String, String> = HashMap::new();
    for key in wproperties.keys() {
        normalized.insert(normalize_config_path(key), key.clone());
    }
    for candidate in candidates {
        let wanted = normalize_config_path(candidate);
        if wanted.is_empty() {
            continue;
        }
        let Some(entry_key) = normalized.get(&wanted) else {
            continue;
        };
        let Some(entry) = wproperties.get(entry_key) else {
            continue;
        };
        let Some((monitor, values)) = pick_monitor_values(entry) else {
            continue;
        };
        let sanitized = sanitize_user_property_values(&values);
        if sanitized.is_empty() {
            // 配置项存在但清洗后为空：按 JS 语义这仍然算命中（后续过滤自然为空）。
            return Some((candidate.clone(), monitor, Map::new()));
        }
        return Some((candidate.clone(), monitor, sanitized));
    }
    None
}

/// 从已解析的 `config.json` 值里取某张壁纸保存的用户属性（尚未按 manifest 过滤）。
pub fn resolve_saved_user_properties(
    config: &Value,
    candidates: &[String],
) -> Option<SavedUserProperties> {
    for (user, wproperties) in collect_user_wproperties(config) {
        if let Some((matched_path, monitor, properties)) =
            match_wallpaper_entry(&wproperties, candidates)
        {
            return Some(SavedUserProperties {
                properties,
                matched_path,
                monitor,
                user,
            });
        }
    }
    None
}

fn finite_descriptor_number(descriptor: &Value, field: &str) -> Option<f64> {
    descriptor
        .get(field)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
}

/// 按项目 manifest 的属性描述符过滤用户值：只保留声明过的 key，类型按 descriptor 校验，
/// slider 夹紧到 `[min, max]`，combo 把值对齐到既有 option（否则丢弃），
/// 其余 text/color/texture 只收字符串。对应 Electron `filterSceneUserProperties`。
pub fn filter_scene_user_properties(
    values: &Map<String, Value>,
    descriptors: &[Value],
) -> Map<String, Value> {
    let mut output = Map::new();
    if values.is_empty() || descriptors.is_empty() {
        return output;
    }
    let mut by_key: HashMap<String, &Value> = HashMap::new();
    for descriptor in descriptors {
        let Some(object) = descriptor.as_object() else {
            continue;
        };
        let key = match object.get("key") {
            Some(Value::String(key)) => key.clone(),
            Some(other) => js_scalar_to_string(other).unwrap_or_default(),
            None => continue,
        };
        if key.is_empty() {
            continue;
        }
        by_key.insert(key, descriptor);
    }
    for (key, value) in values {
        let Some(descriptor) = by_key.get(key) else {
            continue;
        };
        let kind = descriptor
            .get("type")
            .and_then(Value::as_str)
            .map(|kind| kind.trim().to_lowercase())
            .unwrap_or_default();
        match kind.as_str() {
            "bool" => {
                if value.is_boolean() {
                    output.insert(key.clone(), value.clone());
                }
            }
            "slider" => {
                let Some(numeric) = value.as_f64().filter(|number| number.is_finite()) else {
                    continue;
                };
                let mut next = numeric;
                if let Some(min) = finite_descriptor_number(descriptor, "min") {
                    if next < min {
                        next = min;
                    }
                }
                if let Some(max) = finite_descriptor_number(descriptor, "max") {
                    if next > max {
                        next = max;
                    }
                }
                output.insert(key.clone(), json_number(next));
            }
            "combo" => {
                let Some(text) = js_scalar_to_string(value) else {
                    continue;
                };
                let options = descriptor
                    .get("options")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if options.is_empty() {
                    output.insert(key.clone(), Value::String(text));
                    continue;
                }
                for option in options {
                    let Some(option_value) = option.get("value") else {
                        continue;
                    };
                    let Some(option_text) = js_scalar_to_string(option_value) else {
                        continue;
                    };
                    if option_text == text {
                        output.insert(key.clone(), option_value.clone());
                        break;
                    }
                }
            }
            "color" | "textinput" | "text" | "texture" => {
                if let Value::String(text) = value {
                    output.insert(key.clone(), Value::String(text.clone()));
                }
            }
            _ => {}
        }
    }
    output
}

/// 构造 `applyProperties` 的载荷：先放（清洗过的）用户属性，再放静音属性覆盖，最后固定
/// `volume` 为静音音量（缺省 0）。这样用户配置里即使有同名键或 `volume`，也永远压不过静音。
/// 对应 Electron `buildScenePropertyPayload`。
pub fn build_scene_property_payload(mute: &Map<String, Value>, user: &Map<String, Value>) -> Value {
    let mut payload = sanitize_user_property_values(user);
    for (key, value) in mute {
        payload.insert(key.clone(), value.clone());
    }
    let volume = mute
        .get("volume")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .unwrap_or(0.0);
    payload.insert("volume".to_string(), json_number(volume));
    Value::Object(payload)
}

// ---------------------------------------------------------------------------
// 文件读取
// ---------------------------------------------------------------------------

/// 读 `config.json` 并解析出 `wproperties`（不按 manifest 过滤）。失败返回 `Err` 文本，
/// 不 panic；调用方按「没有用户属性」继续。
pub fn read_saved_user_properties(
    config_file: &Path,
    candidates: &[String],
) -> Result<Option<SavedUserProperties>, String> {
    let metadata =
        fs::metadata(config_file).map_err(|error| format!("CONFIG_STAT_FAILED: {error}"))?;
    if !metadata.is_file() {
        return Err("CONFIG_NOT_FILE".to_string());
    }
    let size = metadata.len();
    if size == 0 {
        return Err("CONFIG_EMPTY".to_string());
    }
    if size > MAX_CONFIG_BYTES {
        return Err(format!("CONFIG_TOO_LARGE: {size}"));
    }
    let bytes = fs::read(config_file).map_err(|error| format!("CONFIG_READ_FAILED: {error}"))?;
    let text = String::from_utf8_lossy(&bytes);
    let trimmed = text.trim_start_matches('\u{feff}');
    let config: Value =
        serde_json::from_str(trimmed).map_err(|error| format!("CONFIG_PARSE_FAILED: {error}"))?;
    Ok(resolve_saved_user_properties(&config, candidates))
}

/// 启动场景前读取并过滤用户属性；任何失败都只返回空集 + `error` 诊断，不阻断启动。
///
/// `executable` 是引擎可执行文件路径（`config.json` 与它同目录）；`scene_package` 为空
/// （视频壁纸等非场景目标）时直接返回空——与 Electron `_loadUserProperties` 的守卫一致。
pub fn load_scene_user_properties(
    executable: &str,
    scene_package: &str,
    project_file: &str,
    descriptors: &[Value],
) -> LoadedUserProperties {
    let mut loaded = LoadedUserProperties::default();
    let executable = executable.trim();
    if executable.is_empty() || scene_package.trim().is_empty() {
        return loaded;
    }
    let config_file = Path::new(executable)
        .parent()
        .map(|directory| directory.join("config.json"))
        .unwrap_or_else(|| Path::new("config.json").to_path_buf());
    loaded.config_file = config_file.to_string_lossy().to_string();
    let candidates = [scene_package.to_string(), project_file.to_string()];
    match read_saved_user_properties(&config_file, &candidates) {
        Ok(Some(saved)) => {
            loaded.saved_count = saved.properties.len();
            loaded.matched_path = saved.matched_path;
            loaded.monitor = saved.monitor;
            loaded.user = saved.user;
            loaded.properties = filter_scene_user_properties(&saved.properties, descriptors);
        }
        Ok(None) => {}
        Err(error) => {
            loaded.error = Some(error);
        }
    }
    loaded
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest_descriptors() -> Vec<Value> {
        vec![
            json!({"key": "hrbigb3", "type": "bool"}),
            json!({"key": "newproperty50", "type": "bool"}),
            json!({"key": "volume", "type": "slider", "min": 0, "max": 100}),
            json!({"key": "newproperty55", "type": "textinput"}),
            json!({"key": "newproperty45", "type": "slider", "min": 0, "max": 10}),
            json!({"key": "color1", "type": "color"}),
            json!({"key": "mode", "type": "combo", "options": [
                {"label": "A", "value": "a"}, {"label": "B", "value": 1}, {"label": "C", "value": true}
            ]}),
            json!({"key": "group1", "type": "group"}),
        ]
    }

    #[test]
    fn normalize_config_path_strips_long_prefix_and_collapses_slashes() {
        assert_eq!(
            normalize_config_path(
                r"\\?\E:\steam\steamapps\workshop\content\431960\3379048027\scene.pkg"
            ),
            "e:/steam/steamapps/workshop/content/431960/3379048027/scene.pkg"
        );
        assert_eq!(
            normalize_config_path("  //?/E:/a//b/scene.pkg "),
            "e:/a/b/scene.pkg"
        );
        assert_eq!(normalize_config_path("E:\\a/b\\c"), "e:/a/b/c");
    }

    #[test]
    fn saved_values_sanitize_skips_volume_and_unsafe_keys() {
        let mut raw = Map::new();
        raw.insert("hrbigb3".to_string(), json!(false));
        raw.insert("volume".to_string(), json!(80));
        raw.insert("VOLUME".to_string(), json!(80));
        raw.insert("bad key".to_string(), json!(1));
        raw.insert("long".to_string(), json!("x".repeat(600)));
        raw.insert("ctl".to_string(), json!("a\u{0001}b\u{0009}c"));
        raw.insert("nested".to_string(), json!({"a": 1}));
        raw.insert("num".to_string(), json!(12));
        let sanitized = sanitize_user_property_values(&raw);
        assert_eq!(sanitized.get("hrbigb3"), Some(&json!(false)));
        assert!(sanitized.get("volume").is_none());
        assert!(sanitized.get("VOLUME").is_none());
        assert!(sanitized.get("bad key").is_none());
        assert!(sanitized.get("long").is_none());
        assert!(sanitized.get("nested").is_none());
        assert_eq!(sanitized.get("ctl"), Some(&json!("ab\tc")));
        assert_eq!(sanitized.get("num"), Some(&json!(12)));
    }

    #[test]
    fn config_entry_matches_by_package_or_project_path_and_monitor() {
        let config = json!({
            "?installdirectory": "E:/steam/steamapps/common/wallpaper_engine",
            "version": "2.8.42",
            "shao": {
                "wproperties": {
                    "E:/steam/steamapps/workshop/content/431960/3379048027/scene.pkg": {
                        "Monitor0": {
                            "hrbigb3": false,
                            "newproperty50": true,
                            "volume": 0,
                            "unknownKey": 1
                        }
                    },
                    "E:/steam/steamapps/workshop/content/431960/111/project.json": {
                        "hrbigb3": true,
                        "volume": 10
                    }
                }
            }
        });
        let candidates = vec![
            r"E:\steam\steamapps\workshop\content\431960\3379048027\scene.pkg".to_string(),
            r"E:\steam\steamapps\workshop\content\431960\3379048027\project.json".to_string(),
        ];
        let saved = resolve_saved_user_properties(&config, &candidates).expect("should match");
        assert_eq!(saved.user, "shao");
        assert_eq!(saved.monitor, "Monitor0");
        assert!(saved.matched_path.ends_with("3379048027\\scene.pkg"));
        let filtered = filter_scene_user_properties(&saved.properties, &manifest_descriptors());
        assert_eq!(filtered.get("hrbigb3"), Some(&json!(false)));
        assert_eq!(filtered.get("newproperty50"), Some(&json!(true)));
        // volume 不进用户属性（静音独占）；未在 manifest 声明的键丢弃。
        assert!(filtered.get("volume").is_none());
        assert!(filtered.get("unknownKey").is_none());

        // project.json 路径也能命中，扁平结构同样支持。
        let candidates = vec![
            r"E:\steam\steamapps\workshop\content\431960\999\scene.pkg".to_string(),
            r"E:\steam\steamapps\workshop\content\431960\111\project.json".to_string(),
        ];
        let saved = resolve_saved_user_properties(&config, &candidates).expect("project hit");
        assert_eq!(saved.monitor, ""); // 该条是扁平结构，monitor 为空
        assert_eq!(saved.properties.get("hrbigb3"), Some(&json!(true)));
    }

    #[test]
    fn filter_matches_electron_type_rules_and_slider_clamps() {
        let mut values = Map::new();
        values.insert("hrbigb3".to_string(), json!(false));
        values.insert("newproperty50".to_string(), json!("yes")); // 类型不对 → 丢
        values.insert("newproperty45".to_string(), json!(99)); // slider 夹到 max=10
        values.insert("newproperty55".to_string(), json!("hello")); // textinput 收字符串
        values.insert("color1".to_string(), json!("#ff0000")); // color 收字符串
        values.insert("mode".to_string(), json!(1)); // combo 数值转字符串匹配 option 1
        let filtered = filter_scene_user_properties(&values, &manifest_descriptors());
        assert_eq!(filtered.get("hrbigb3"), Some(&json!(false)));
        assert!(filtered.get("newproperty50").is_none());
        assert_eq!(filtered.get("newproperty45"), Some(&json!(10)));
        assert_eq!(filtered.get("newproperty55"), Some(&json!("hello")));
        assert_eq!(filtered.get("color1"), Some(&json!("#ff0000")));

        // combo：字符串/布尔值都按 String(value) 对齐到 options 的原始值。
        let mut values = Map::new();
        values.insert("mode".to_string(), json!("a"));
        assert_eq!(
            filter_scene_user_properties(&values, &manifest_descriptors()).get("mode"),
            Some(&json!("a"))
        );
        values.insert("mode".to_string(), json!(true));
        assert_eq!(
            filter_scene_user_properties(&values, &manifest_descriptors()).get("mode"),
            Some(&json!(true))
        );
        // combo 值不在 options 内 → 丢弃。
        values.insert("mode".to_string(), json!("zzz"));
        assert!(
            filter_scene_user_properties(&values, &manifest_descriptors())
                .get("mode")
                .is_none()
        );
        // 未声明的属性、group 类型一律丢弃。
        values.insert("undeclared".to_string(), json!(true));
        values.insert("group1".to_string(), json!("whatever"));
        let filtered = filter_scene_user_properties(&values, &manifest_descriptors());
        assert!(filtered.is_empty());
    }

    #[test]
    fn payload_puts_mute_after_user_and_forces_volume_zero() {
        let mut user = Map::new();
        user.insert("hrbigb3".to_string(), json!(false));
        user.insert("newproperty45".to_string(), json!(5));
        user.insert("volume".to_string(), json!(80)); // 即使混进来也不能盖掉静音
        let mute = json!({"volume": 0, "autoMutedA": true, "hrbigb3": true});
        let payload = build_scene_property_payload(mute.as_object().unwrap(), &user);
        let object = payload.as_object().expect("payload object");
        assert_eq!(object.get("hrbigb3"), Some(&json!(true))); // 静音覆盖同名用户键
        assert_eq!(object.get("autoMutedA"), Some(&json!(true)));
        assert_eq!(object.get("newproperty45"), Some(&json!(5)));
        assert_eq!(object.get("volume"), Some(&json!(0)));

        // mute 缺 volume 时也强制 0；为负/小数时按原值（规范化数值）。
        let empty = Map::new();
        let payload = build_scene_property_payload(&empty, &user);
        assert_eq!(payload.get("volume"), Some(&json!(0)));
        assert_eq!(payload.get("hrbigb3"), Some(&json!(false)));
        assert!(payload.get("autoMutedA").is_none());
    }

    #[test]
    fn load_skips_non_scene_targets_and_reports_read_errors_without_panicking() {
        // 视频壁纸（scene_package 为空）按 Electron 语义不读用户属性。
        let loaded = load_scene_user_properties(
            r"C:\none\wallpaper64.exe",
            "",
            r"C:\x\project.json",
            &manifest_descriptors(),
        );
        assert!(loaded.properties.is_empty());
        assert!(loaded.error.is_none());

        // config.json 不存在：返回空属性 + 诊断，不 panic。
        let loaded = load_scene_user_properties(
            r"C:\none\wallpaper64.exe",
            r"C:\x\scene.pkg",
            r"C:\x\project.json",
            &manifest_descriptors(),
        );
        assert!(loaded.properties.is_empty());
        assert!(loaded.error.is_some());
        assert_eq!(loaded.config_file, r"C:\none\config.json");
    }

    #[test]
    fn load_reads_real_config_file_shaped_json() {
        let dir =
            std::env::temp_dir().join(format!("mineradio-wpe-user-props-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let scene_pkg = r"E:\steam\steamapps\workshop\content\431960\3379048027\scene.pkg";
        let config = json!({
            "version": "2.8.42",
            "shao": {
                "wproperties": {
                    "E:/steam/steamapps/workshop/content/431960/3379048027/scene.pkg": {
                        "Monitor0": {"hrbigb3": false, "newproperty50": false, "volume": 0}
                    }
                }
            }
        });
        // 带 BOM 写盘，验证 BOM 处理。
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(config.to_string().as_bytes());
        fs::write(dir.join("config.json"), &bytes).expect("write config");
        let executable = dir.join("wallpaper64.exe");
        let loaded = load_scene_user_properties(
            &executable.to_string_lossy(),
            scene_pkg,
            r"E:\steam\steamapps\workshop\content\431960\3379048027\project.json",
            &manifest_descriptors(),
        );
        assert!(loaded.error.is_none(), "error: {:?}", loaded.error);
        assert_eq!(loaded.user, "shao");
        assert_eq!(loaded.matched_path, scene_pkg);
        assert_eq!(loaded.saved_count, 2); // volume 在清洗阶段被剔除 → 2 条
        assert_eq!(loaded.properties.len(), 2);
        assert_eq!(loaded.properties.get("hrbigb3"), Some(&json!(false)));
        assert_eq!(loaded.properties.get("newproperty50"), Some(&json!(false)));
        let _ = fs::remove_dir_all(&dir);
    }
}
