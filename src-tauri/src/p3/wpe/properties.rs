//! 静音/音频属性分析（从 `p3/wpe/library.rs` 拆出，行为不变）。

use serde_json::{json, Value};

use super::*;

// ---------------------------------------------------------------------------
// 静音属性分析（wallpaper-engine-library.js 的 analyzeSceneProperties 移植）
// ---------------------------------------------------------------------------

pub(super) const AUDIO_PROPERTY_KEYS: [&str; 15] = [
    "volume",
    "dbvolume",
    "musicvolume",
    "music_volume",
    "audiovolume",
    "audio_volume",
    "soundvolume",
    "sound_volume",
    "bgmvolume",
    "bgm_volume",
    "muteaudio",
    "audiomute",
    "mutemusic",
    "musicmute",
    "bgm",
];
pub(super) const AUDIO_MUTE_KEYS: [&str; 4] = ["muteaudio", "audiomute", "mutemusic", "musicmute"];
pub(super) const AUDIO_ENABLE_KEYS: [&str; 8] = [
    "audioenable",
    "audioenabled",
    "musicenable",
    "musicenabled",
    "soundenable",
    "soundenabled",
    "bgmenable",
    "bgmenabled",
];

pub(super) fn tokenize_lower(text: &str) -> Vec<String> {
    text.to_ascii_lowercase()
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(|token| token.to_string())
        .collect()
}

pub(super) fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

pub(super) fn audio_property_hint(hint: &str) -> bool {
    // AUDIO_PROPERTY_HINT：volume|mute(?:d)?|silent|
    // (audio|music|sound)\s*(volume|level|gain|enable|enabled|toggle)（music 另有 size）|
    // 音量|静音|无声|音乐(大小|音量|开关)|声音(大小|音量|开关)|音效(大小|音量|开关)
    let lower = hint.to_ascii_lowercase();
    let tokens = tokenize_lower(&lower);
    let has_token = |name: &str| tokens.iter().any(|token| token == name);
    if has_token("volume") || has_token("mute") || has_token("muted") || has_token("silent") {
        return true;
    }
    for window in tokens.windows(2) {
        let head = window[0].as_str();
        let tail = window[1].as_str();
        if matches!(head, "audio" | "music" | "sound")
            && matches!(
                tail,
                "volume" | "level" | "gain" | "enable" | "enabled" | "toggle"
            )
        {
            return true;
        }
        if head == "music" && tail == "size" {
            return true;
        }
    }
    let compact: String = lower.chars().filter(|ch| !ch.is_whitespace()).collect();
    contains_any(
        &compact,
        &[
            "音量",
            "静音",
            "无声",
            "音乐大小",
            "音乐音量",
            "音乐开关",
            "声音大小",
            "声音音量",
            "声音开关",
            "音效大小",
            "音效音量",
            "音效开关",
        ],
    )
}

pub(super) fn audio_visual_hint(hint: &str) -> bool {
    let lower = hint.to_ascii_lowercase();
    contains_any(
        &lower,
        &[
            "visualizer",
            "visualiser",
            "bars",
            "ring",
            "pulse",
            "threshold",
            "sensitivity",
            "intensity",
            "color",
            "colour",
            "opacity",
            "transparency",
            "transparent",
            "bounce",
            "flicker",
            "album",
            "information",
            "response",
            "reactive",
            "frequency",
            "spectrum",
            "wave",
            "note",
            "可视",
            "频谱",
            "跳动",
            "闪烁",
            "响应",
            "颜色",
            "透明",
            "专辑",
            "封面",
            "信息",
        ],
    )
}

pub(super) fn audio_decibel_hint(hint: &str) -> bool {
    let lower = hint.to_ascii_lowercase();
    if lower.contains("分贝") || lower.contains("decibel") {
        return true;
    }
    tokenize_lower(&lower).iter().any(|token| token == "db")
}

pub(super) fn audio_mute_hint(hint: &str) -> bool {
    let lower = hint.to_ascii_lowercase();
    if lower.contains("静音") || lower.contains("无声") {
        return true;
    }
    tokenize_lower(&lower)
        .iter()
        .any(|token| matches!(token.as_str(), "mute" | "muted" | "silent"))
}

pub(super) fn audio_off_option_hint(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    if contains_any(&lower, &["关闭", "静音", "无声", "不要音乐", "无音乐"]) {
        return true;
    }
    tokenize_lower(&lower).iter().any(|token| {
        matches!(
            token.as_str(),
            "none" | "off" | "mute" | "muted" | "silent" | "disable" | "disabled"
        )
    })
}

pub(super) fn standalone_audio_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    let trimmed = lower.trim();
    contains_any(
        trimmed,
        &["background audio", "背景音频", "背景音乐", "背景音效"],
    ) || matches!(trimmed, "music" | "sound" | "audio" | "音乐" | "声音")
}

pub(super) fn is_safe_property_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 128 {
        return false;
    }
    if !key
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'))
    {
        return false;
    }
    !matches!(
        key.to_ascii_lowercase().as_str(),
        "__proto__" | "prototype" | "constructor"
    )
}

#[derive(Default)]
pub(super) struct PropertyAnalysis {
    pub(super) properties: Vec<Value>,
    pub(super) property_count: usize,
    pub(super) audio_count: usize,
    pub(super) muted_count: usize,
}

pub(super) fn analyze_scene_properties(manifest: &Value) -> PropertyAnalysis {
    let mut properties = Vec::new();
    let mut audio_count = 0usize;
    let mut muted_count = 0usize;
    let Some(properties_map) = manifest
        .get("general")
        .and_then(|general| general.get("properties"))
        .and_then(Value::as_object)
    else {
        return PropertyAnalysis {
            properties,
            property_count: 0,
            audio_count: 0,
            muted_count: 0,
        };
    };
    for (index, (key, property)) in properties_map.iter().enumerate() {
        if index >= MAX_SCENE_PROPERTIES {
            break;
        }
        let Some(object) = property.as_object() else {
            continue;
        };
        let key = key.trim().to_string();
        if !is_safe_property_key(&key) {
            continue;
        }
        let type_name = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let label = sanitize_property_label(object.get("text").and_then(Value::as_str), &key);
        let hint = format!("{key} {label}");
        let normalized: String = key
            .chars()
            .filter(|ch| !matches!(ch, '_' | '.' | '-'))
            .collect::<String>()
            .to_ascii_lowercase();
        let exact_audio = AUDIO_PROPERTY_KEYS
            .iter()
            .any(|name| key.eq_ignore_ascii_case(name));
        let explicit_audio = audio_property_hint(&hint)
            || AUDIO_MUTE_KEYS.contains(&normalized.as_str())
            || normalized == "dbvolume"
            || AUDIO_ENABLE_KEYS.contains(&normalized.as_str());
        let visual_only = audio_visual_hint(&hint) && !explicit_audio;
        let audio =
            !visual_only && (exact_audio || explicit_audio || standalone_audio_label(&label));

        let value = object
            .get("value")
            .map(|value| normalize_scene_value(value, MAX_VALUE_CHARS))
            .unwrap_or(Value::Null);
        let safe_type: String = type_name
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
            .take(32)
            .collect();
        let mut descriptor = json!({
            "key": key,
            "label": label,
            "type": if safe_type.is_empty() { "unknown".to_string() } else { safe_type },
            "value": value,
            "audio": audio,
            "autoMuted": false,
        });
        let minimum = object.get("min").and_then(Value::as_f64);
        let maximum = object.get("max").and_then(Value::as_f64);
        if let Some(minimum) = minimum {
            descriptor["min"] = json!(minimum);
        }
        if let Some(maximum) = maximum {
            descriptor["max"] = json!(maximum);
        }
        if let Some(step) = object.get("step").and_then(Value::as_f64) {
            if step.is_finite() && step > 0.0 {
                descriptor["step"] = json!(step);
            }
        }
        let mut options = Vec::new();
        if let Some(raw_options) = object.get("options").and_then(Value::as_array) {
            for (option_index, option) in raw_options.iter().take(MAX_PROPERTY_OPTIONS).enumerate()
            {
                let Some(option_object) = option.as_object() else {
                    continue;
                };
                let option_label = sanitize_property_label(
                    option_object.get("label").and_then(Value::as_str),
                    &format!("选项 {}", option_index + 1),
                );
                let option_value = option_object
                    .get("value")
                    .map(|value| normalize_scene_value(value, 256))
                    .unwrap_or(Value::Null);
                if option_value.is_null() {
                    continue;
                }
                options.push(json!({ "label": option_label, "value": option_value }));
            }
        }
        if !options.is_empty() {
            descriptor["options"] = Value::Array(options.clone());
        }

        let mut mute_value: Option<Value> = None;
        let value_is_boolean = object.get("value").map(Value::is_boolean).unwrap_or(false);
        if audio {
            if type_name == "bool" || value_is_boolean {
                if AUDIO_MUTE_KEYS.contains(&normalized.as_str()) || audio_mute_hint(&hint) {
                    mute_value = Some(json!(true));
                }
            } else if type_name == "slider"
                || type_name == "number"
                || object.get("value").map(Value::is_number).unwrap_or(false)
            {
                if audio_decibel_hint(&hint)
                    || normalized == "dbvolume"
                    || (minimum.unwrap_or(0.0) < 0.0 && maximum.unwrap_or(0.0) <= 0.0)
                {
                    mute_value = Some(json!(minimum.unwrap_or(-60.0)));
                } else if minimum.unwrap_or(0.0) <= 0.0 && maximum.unwrap_or(0.0) >= 0.0 {
                    mute_value = Some(json!(0.0));
                } else {
                    mute_value = Some(json!(minimum.unwrap_or(0.0)));
                }
            } else if type_name == "combo" && !options.is_empty() {
                let mut selected = options
                    .iter()
                    .find(|option| {
                        audio_off_option_hint(
                            option.get("label").and_then(Value::as_str).unwrap_or(""),
                        )
                    })
                    .map(|option| option.get("value").cloned().unwrap_or(Value::Null));
                if selected.is_none() && exact_audio {
                    selected = options
                        .iter()
                        .find(|option| option.get("value").and_then(Value::as_str) == Some("0"))
                        .map(|option| option.get("value").cloned().unwrap_or(Value::Null));
                }
                mute_value = selected;
            }
        }
        if let Some(mute_value) = mute_value {
            descriptor["muteValue"] = mute_value;
            descriptor["autoMuted"] = json!(true);
            muted_count += 1;
        }
        if audio {
            audio_count += 1;
        }
        properties.push(descriptor);
    }
    let property_count = properties.len();
    PropertyAnalysis {
        properties,
        property_count,
        audio_count,
        muted_count,
    }
}
